//! The answer to a server-driven page's events request (`docs/PROTOCOL.md`, "Server-driven
//! pages"): what the page's instance on its server handed back while it handled the request,
//! as it happened.
//!
//! An answer is a sequence of records of the view format's form (`tag, length, payload`,
//! every integer unsigned LEB128 with one accepted encoding):
//!
//! - [`OUTPUT`]: one call's output, exactly as a guest hands it over (`docs/GUEST.md`): at
//!   most one batch, requests, log lines. Zero or more, in order.
//! - [`END`], last: the answer is over and the page lives on. Its payload is an integer: [`QUIET`]
//!   (nothing of the page runs) or [`BUSY`] (work goes on after the answer's time bound: the
//!   client sends an events request with no events at once to collect what it draws).
//! - [`WATCHING`], just before [`END`]: the page draws by itself when something changes on the
//!   server, and the client may leave a request there for it. It has no payload.
//! - [`ENDED`], last: the page's instance ended. Its payload is an integer ([`ended`]), then
//!   a message in UTF-8 to the end. The page takes no more input.
//!
//! A record whose tag this reader does not know is skipped when the tag is odd and refused when
//! it is even. Nothing may follow the last record; an answer that stops before one was cut
//! short (the client retries it once). [`AnswerReader`] reads an answer as its bytes arrive,
//! bounded: no record is larger than its limit, no answer holds more outputs than its limit.

use super::{GuestError, GuestErrorKind, put_record};
use crate::error::ErrorKind;
use crate::wire::{Reader, put_uleb, skippable};

/// `output`: one call's output.
pub const OUTPUT: u32 = 2;
/// `end`: the answer is over; the page lives on.
pub const END: u32 = 4;
/// `watching`: the page draws by itself when something changes on the server.
pub const WATCHING: u32 = 5;
/// `ended`: the page's instance ended.
pub const ENDED: u32 = 6;

/// [`END`]'s value when nothing of the page runs.
pub const QUIET: u32 = 0;
/// [`END`]'s value when the page's work goes on after the answer.
pub const BUSY: u32 = 1;

/// The kinds of [`ENDED`]. A client shows a kind it does not know as [`ended::FAILED`].
pub mod ended {
    /// The page failed on its server (its code gave up, or its output broke the contract).
    pub const FAILED: u32 = 0;
    /// The server refuses the user now (a loader or server function said so).
    pub const REFUSED: u32 = 1;
    /// The request broke the exchange's rules (a sequence number ahead, a body over its
    /// limit, input that does not decode).
    pub const BROKEN: u32 = 2;
    /// The server ended it to stay within its bounds (too many pages, too much output
    /// waiting).
    pub const EVICTED: u32 = 3;
}

/// One record of an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnswerRecord {
    /// One call's output, as a guest hands it over.
    Output(Vec<u8>),
    /// The page draws by itself when something changes on the server. An answer without it is one
    /// of a page that does not.
    Watching,
    /// The answer is over; whether the page's work goes on.
    End {
        /// Work goes on: collect its output with another request.
        busy: bool,
    },
    /// The page's instance ended.
    Ended {
        /// Why ([`ended`]).
        kind: u32,
        /// What to tell the user.
        message: String,
    },
}

impl AnswerRecord {
    /// Whether it is the answer's last.
    pub fn is_last(&self) -> bool {
        !matches!(self, Self::Output(_) | Self::Watching)
    }

    /// Appends its bytes to `out`.
    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Self::Output(bytes) => put_record(out, OUTPUT, bytes),
            Self::Watching => put_record(out, WATCHING, &[]),
            Self::End { busy } => {
                let mut p = Vec::with_capacity(1);
                put_uleb(&mut p, if *busy { BUSY } else { QUIET });
                put_record(out, END, &p);
            }
            Self::Ended { kind, message } => {
                let mut p = Vec::with_capacity(1 + message.len());
                put_uleb(&mut p, *kind);
                p.extend_from_slice(message.as_bytes());
                put_record(out, ENDED, &p);
            }
        }
    }

    /// Its bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.encode(&mut out);
        out
    }
}

/// The bounds an [`AnswerReader`] keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnswerLimits {
    /// The largest record's payload (an output as large as a guest's largest).
    pub max_record_bytes: usize,
    /// The most outputs in one answer.
    pub max_outputs: usize,
}

impl AnswerLimits {
    /// The defaults: records as large as a guest's largest output (16 MiB and 64 KiB), and
    /// 64 outputs in one answer.
    pub const DEFAULT: Self = Self {
        max_record_bytes: (16 << 20) + (64 << 10),
        max_outputs: 64,
    };
}

impl Default for AnswerLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// An answer read as its bytes arrive: see the module documentation.
#[derive(Debug)]
pub struct AnswerReader {
    limits: AnswerLimits,
    buffer: Vec<u8>,
    /// How far `buffer` was read. What was read is let go when more comes, and not record by
    /// record: that would move the rest each time, and the records may be tiny and very many.
    read: usize,
    /// Bytes read since the answer's start, for error offsets.
    consumed: usize,
    outputs: usize,
    /// Its last record was read: nothing may follow.
    over: bool,
}

impl AnswerReader {
    /// A reader keeping `limits`.
    pub fn new(limits: AnswerLimits) -> Self {
        Self {
            limits,
            buffer: Vec::new(),
            read: 0,
            consumed: 0,
            outputs: 0,
            over: false,
        }
    }

    /// Adds bytes that arrived. Refused once the last record was read: nothing may follow it.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<(), GuestError> {
        if bytes.is_empty() {
            return Ok(());
        }
        if self.over {
            return Err(self.fault(0, ErrorKind::TrailingBytes));
        }
        self.buffer.drain(..self.read);
        self.read = 0;
        self.buffer.extend_from_slice(bytes);
        Ok(())
    }

    /// The next whole record, if its bytes are in; `Ok(None)` when more must arrive.
    pub fn next_record(&mut self) -> Result<Option<AnswerRecord>, GuestError> {
        loop {
            let rest = &self.buffer[self.read..];
            if self.over {
                if !rest.is_empty() {
                    return Err(self.fault(0, ErrorKind::TrailingBytes));
                }
                return Ok(None);
            }
            let mut r = Reader::new(rest, self.consumed);
            let (tag, len) = match (r.uleb(), r.uleb()) {
                (Ok(tag), Ok(len)) => (tag, len as usize),
                (Err(e), _) | (_, Err(e)) if e.kind == ErrorKind::UnexpectedEnd => {
                    return Ok(None);
                }
                (Err(e), _) | (_, Err(e)) => return Err(e.into()),
            };
            if len > self.limits.max_record_bytes {
                return Err(self.fault(
                    0,
                    ErrorKind::LengthPastEnd {
                        length: u32::try_from(len).unwrap_or(u32::MAX),
                    },
                ));
            }
            let head = r.offset() - self.consumed;
            if rest.len() < head + len {
                return Ok(None);
            }
            let at = self.consumed;
            let payload: Vec<u8> = rest[head..head + len].to_vec();
            self.read += head + len;
            self.consumed += head + len;
            let base = at + head;
            let record = match tag {
                OUTPUT => {
                    if self.outputs >= self.limits.max_outputs {
                        return Err(GuestError {
                            offset: at,
                            kind: GuestErrorKind::TooManyOutputs {
                                limit: self.limits.max_outputs,
                            },
                        });
                    }
                    self.outputs += 1;
                    AnswerRecord::Output(payload)
                }
                END => {
                    let mut p = Reader::new(&payload, base);
                    let value = p.uleb()?;
                    if !p.is_empty() {
                        return Err(p.error(ErrorKind::TrailingBytes).into());
                    }
                    let busy = match value {
                        QUIET => false,
                        BUSY => true,
                        _ => {
                            return Err(GuestError {
                                offset: base,
                                kind: GuestErrorKind::BadEnd { value },
                            });
                        }
                    };
                    AnswerRecord::End { busy }
                }
                // (What a later version puts in it is skipped, as the record is by who does not
                // know it.)
                WATCHING => AnswerRecord::Watching,
                ENDED => {
                    let mut p = Reader::new(&payload, base);
                    let kind = p.uleb()?;
                    let at = p.offset();
                    let message = super::utf8(at, p.rest())?;
                    AnswerRecord::Ended { kind, message }
                }
                tag if skippable(tag) => continue,
                tag => {
                    return Err(GuestError {
                        offset: at,
                        kind: GuestErrorKind::View(ErrorKind::UnknownRecord { tag }),
                    });
                }
            };
            self.over = record.is_last();
            return Ok(Some(record));
        }
    }

    /// Whether its last record was read.
    pub fn is_over(&self) -> bool {
        self.over
    }

    fn fault(&self, at: usize, kind: ErrorKind) -> GuestError {
        GuestError {
            offset: self.consumed + at,
            kind: GuestErrorKind::View(kind),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: AnswerLimits = AnswerLimits {
        max_record_bytes: 64,
        max_outputs: 3,
    };

    fn read_all(bytes: &[u8], chunk: usize) -> Result<Vec<AnswerRecord>, GuestError> {
        let mut r = AnswerReader::new(LIMITS);
        let mut out = Vec::new();
        for c in bytes.chunks(chunk.max(1)) {
            r.feed(c)?;
            while let Some(rec) = r.next_record()? {
                out.push(rec);
            }
        }
        Ok(out)
    }

    #[test]
    fn an_answer_reads_record_by_record_in_chunks_of_any_size() {
        let records = vec![
            AnswerRecord::Output(vec![2, 1, 9]),
            AnswerRecord::Output(Vec::new()),
            AnswerRecord::Watching,
            AnswerRecord::End { busy: true },
        ];
        let mut bytes = Vec::new();
        for r in &records {
            r.encode(&mut bytes);
        }
        // A skippable record in the middle is skipped.
        let mut with_unknown = records[0].to_bytes();
        with_unknown.extend_from_slice(&[7, 1, 0]);
        with_unknown.extend(records[1].to_bytes());
        with_unknown.extend(records[2].to_bytes());
        with_unknown.extend(records[3].to_bytes());
        for chunk in [1, 2, 5, 100] {
            assert_eq!(read_all(&bytes, chunk).unwrap(), records);
            assert_eq!(read_all(&with_unknown, chunk).unwrap(), records);
        }
        // So are very many, in one piece.
        let mut many = [7, 0].repeat(1 << 20);
        many.extend(&bytes);
        assert_eq!(read_all(&many, many.len()).unwrap(), records);
        let ended = AnswerRecord::Ended {
            kind: ended::REFUSED,
            message: "signed out".into(),
        };
        assert_eq!(read_all(&ended.to_bytes(), 3).unwrap(), [ended]);
        assert_eq!(
            AnswerRecord::End { busy: false }.to_bytes(),
            [END as u8, 1, QUIET as u8]
        );
        assert_eq!(AnswerRecord::Watching.to_bytes(), [WATCHING as u8, 0]);
        // It is not the answer's last record, and says nothing in what it may hold one day.
        assert_eq!(
            read_all(&[WATCHING as u8, 1, 9, END as u8, 1, 0], 100).unwrap(),
            [AnswerRecord::Watching, AnswerRecord::End { busy: false }]
        );
        assert!(!AnswerRecord::Watching.is_last());
    }

    #[test]
    fn a_hostile_answer_is_refused_with_an_offset_never_a_panic() {
        let end = AnswerRecord::End { busy: false }.to_bytes();
        // Something after the last record.
        let mut after = end.clone();
        after.push(2);
        assert!(read_all(&after, 1).is_err());
        assert!(read_all(&after, 100).is_err());
        // A record over the limit is refused from its header, before its payload arrives.
        let mut r = AnswerReader::new(LIMITS);
        r.feed(&[OUTPUT as u8, 65]).unwrap();
        assert!(r.next_record().is_err());
        // Too many outputs.
        let mut many = Vec::new();
        for _ in 0..4 {
            AnswerRecord::Output(vec![]).encode(&mut many);
        }
        assert!(matches!(
            read_all(&many, 100).unwrap_err().kind,
            GuestErrorKind::TooManyOutputs { limit: 3 }
        ));
        // An unknown even record, a bad end value, an overlong integer, bad UTF-8.
        for bad in [
            vec![8, 0],
            vec![END as u8, 1, 2],
            vec![END as u8, 2, 0, 0],
            vec![0x82, 0x00, 0],
            vec![ENDED as u8, 2, 0, 0xff],
        ] {
            assert!(read_all(&bad, 100).is_err(), "{bad:?}");
        }
        // Bytes that stop in the middle are not an error: more may come.
        let mut r = AnswerReader::new(LIMITS);
        r.feed(&[OUTPUT as u8, 3, 1]).unwrap();
        assert_eq!(r.next_record().unwrap(), None);
        assert!(!r.is_over());
    }
}
