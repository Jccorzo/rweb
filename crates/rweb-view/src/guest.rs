//! The records a guest page and its host exchange (`docs/GUEST.md`): what the host writes into
//! a guest's memory before a call (input records), and what the guest hands back during it
//! (output records). Both ends use this module: the runtime's host side, and the SDK's guest
//! side compiled to WebAssembly.
//!
//! Both are sequences of records of the view format's form (`tag, length, payload`, every
//! integer unsigned LEB128 with one accepted encoding), with the same rule for tags this end
//! does not know: odd, skipped; even, refused.
//!
//! - Input: [`Input::Start`] (once, first), [`Input::Events`] (the view format's event
//!   records), [`Input::Response`] (the answer to a request) and [`Input::Resync`] (the reader
//!   refused a batch: send a whole snapshot).
//! - Output: at most one batch, [`Output::batch`] (a snapshot or a patch, the bytes a reader
//!   applies), and [`Output::requests`]: [`Command`]s, the vocabulary's commands, each with the
//!   guest's request number.
//!
//! Decoding is bounded: every length is checked against the bytes left before anything is
//! allocated, and the output decoder stops at a limit on requests. Malformed bytes are a
//! [`GuestError`] with a byte offset, never a panic.

use std::fmt;
use std::num::NonZeroU32;

use crate::error::{Error, ErrorKind};
use crate::produce::BatchKind;
use crate::vocab::{Outcome, command};
use crate::wire::{Reader, len_u32, put_uleb, skippable};

/// The contract level this module reads and writes. A host says which it speaks in the start
/// record ([`Start::contract`]).
pub const CONTRACT: u32 = 1;

/// The record tags of a guest's input.
pub mod input {
    /// `start`: the page to run (once, the first record of the first call).
    pub const START: u32 = 2;
    /// `events`: view format event records, in order.
    pub const EVENTS: u32 = 4;
    /// `response`: the answer to a request.
    pub const RESPONSE: u32 = 6;
    /// `resync`: the reader refused a batch; this call's output must hold a snapshot.
    pub const RESYNC: u32 = 8;
}

/// The record tags of a guest's output.
pub mod output {
    /// `snapshot`: a view batch applied to an empty tree.
    pub const SNAPSHOT: u32 = 2;
    /// `patch`: a view batch applied to the tree the earlier batches left.
    pub const PATCH: u32 = 4;
    /// `request`: a request number, then one command.
    pub const REQUEST: u32 = 6;
}

/// What a guest is started with: the page, where it runs, and what it was granted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Start {
    /// The contract level the host speaks ([`CONTRACT`]).
    pub contract: u32,
    /// The view vocabulary level the reader understands.
    pub level: u32,
    /// The page's origin (`https://example.com`).
    pub origin: String,
    /// The page's route pattern (`/orders/{id}/actions`).
    pub route: String,
    /// The path that matched it (`/orders/7/actions`).
    pub path: String,
    /// The route parameters, by name, in route order.
    pub params: Vec<(String, String)>,
    /// The capabilities the page was granted, by their protocol bit numbers.
    pub grants: Vec<u32>,
    /// The page's input bytes: opaque to the host, as the page's own server produced them.
    pub input: Vec<u8>,
}

/// The answer to a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    /// The request number it answers.
    pub request: NonZeroU32,
    /// How it ended: an [`Outcome`], or a number this reader does not know.
    pub outcome: u32,
    /// The answer's body: what it holds depends on the command and the outcome.
    pub body: Vec<u8>,
}

impl Response {
    /// The answer `outcome` with body `body`.
    pub fn new(request: NonZeroU32, outcome: Outcome, body: Vec<u8>) -> Self {
        Self {
            request,
            outcome: outcome.value(),
            body,
        }
    }

    /// An `error` (or `refused`) answer with message `message`.
    pub fn message(request: NonZeroU32, outcome: Outcome, message: &str) -> Self {
        Self::new(request, outcome, message.as_bytes().to_vec())
    }

    /// A `status` answer: the status, then the message.
    pub fn status(request: NonZeroU32, status: u16, message: &str) -> Self {
        let mut body = Vec::new();
        put_uleb(&mut body, u32::from(status));
        body.extend_from_slice(message.as_bytes());
        Self::new(request, Outcome::Status, body)
    }

    /// Its outcome, if this reader knows it.
    pub fn known_outcome(&self) -> Option<Outcome> {
        Outcome::from_value(self.outcome)
    }

    /// The body as text (a message), with any bytes that are not UTF-8 replaced.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// The status and message of a `status` answer.
    pub fn status_parts(&self) -> Option<(u32, String)> {
        let mut r = Reader::new(&self.body, 0);
        let status = r.uleb().ok()?;
        Some((status, String::from_utf8_lossy(r.rest()).into_owned()))
    }
}

/// One input record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    /// The page to run.
    Start(Start),
    /// View format event records (decode them with [`crate::decode_events`]).
    Events(Vec<u8>),
    /// The answer to a request.
    Response(Response),
    /// The reader refused a batch: this call's output must hold a snapshot.
    Resync,
    /// A record this reader does not know whose tag says it may be skipped.
    Unknown {
        /// Its tag (odd).
        tag: u32,
    },
}

/// A command: what a request asks the host to do. The vocabulary defines each
/// (`docs/VIEW.md`, commands).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// `call`: a server function of the page's app.
    Call {
        /// Its name (`orders::load_order`).
        name: String,
        /// The schema hash the guest was built with.
        schema: u64,
        /// The argument bytes.
        body: Vec<u8>,
    },
    /// `origin_get`: a `GET` of a path on the page's own origin.
    OriginGet {
        /// The path (`/api/orders`).
        path: String,
    },
    /// `store_get`: reads a key of the origin's store.
    StoreGet {
        /// The key.
        key: String,
    },
    /// `store_set`: sets a key of the origin's store.
    StoreSet {
        /// The key.
        key: String,
        /// The value.
        value: String,
    },
    /// `store_remove`: removes a key of the origin's store.
    StoreRemove {
        /// The key.
        key: String,
    },
    /// `navigate`: navigates the tab.
    Navigate {
        /// A path on the page's origin or an `https://` URL.
        target: String,
    },
    /// `clipboard_read`: reads the clipboard.
    ClipboardRead,
    /// `clipboard_write`: writes the clipboard.
    ClipboardWrite {
        /// The text.
        text: String,
    },
    /// `pick_file`: lets the user pick a file.
    PickFile,
    /// `cross_origin_get`: a `GET` of an URL on another origin.
    CrossOriginGet {
        /// The URL.
        url: String,
    },
    /// A command this reader does not know whose tag says it may be skipped: a host answers
    /// it as `unsupported`.
    Unknown {
        /// Its tag (odd).
        tag: u32,
        /// Its payload.
        payload: Vec<u8>,
    },
}

impl Command {
    /// Its tag.
    pub fn tag(&self) -> u32 {
        match self {
            Self::Call { .. } => command::CALL,
            Self::OriginGet { .. } => command::ORIGIN_GET,
            Self::StoreGet { .. } => command::STORE_GET,
            Self::StoreSet { .. } => command::STORE_SET,
            Self::StoreRemove { .. } => command::STORE_REMOVE,
            Self::Navigate { .. } => command::NAVIGATE,
            Self::ClipboardRead => command::CLIPBOARD_READ,
            Self::ClipboardWrite { .. } => command::CLIPBOARD_WRITE,
            Self::PickFile => command::PICK_FILE,
            Self::CrossOriginGet { .. } => command::CROSS_ORIGIN_GET,
            Self::Unknown { tag, .. } => *tag,
        }
    }

    /// Its name in the vocabulary (`?tag` for an unknown one).
    pub fn name(&self) -> String {
        match self {
            Self::Call { .. } => "call".into(),
            Self::OriginGet { .. } => "origin_get".into(),
            Self::StoreGet { .. } => "store_get".into(),
            Self::StoreSet { .. } => "store_set".into(),
            Self::StoreRemove { .. } => "store_remove".into(),
            Self::Navigate { .. } => "navigate".into(),
            Self::ClipboardRead => "clipboard_read".into(),
            Self::ClipboardWrite { .. } => "clipboard_write".into(),
            Self::PickFile => "pick_file".into(),
            Self::CrossOriginGet { .. } => "cross_origin_get".into(),
            Self::Unknown { tag, .. } => format!("?{tag}"),
        }
    }

    /// Its payload's bytes.
    pub fn payload(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Self::Call { name, schema, body } => {
                put_bytes(&mut out, name.as_bytes());
                out.extend_from_slice(&schema.to_le_bytes());
                out.extend_from_slice(body);
            }
            Self::OriginGet { path: s }
            | Self::StoreGet { key: s }
            | Self::StoreRemove { key: s }
            | Self::Navigate { target: s }
            | Self::ClipboardWrite { text: s }
            | Self::CrossOriginGet { url: s } => out.extend_from_slice(s.as_bytes()),
            Self::StoreSet { key, value } => {
                put_bytes(&mut out, key.as_bytes());
                out.extend_from_slice(value.as_bytes());
            }
            Self::ClipboardRead | Self::PickFile => {}
            Self::Unknown { payload, .. } => out.extend_from_slice(payload),
        }
        out
    }

    /// The command with tag `tag` and payload `payload` (whose first byte is at `base`).
    fn decode(tag: u32, payload: &[u8], base: usize) -> Result<Self, GuestError> {
        let mut r = Reader::new(payload, base);
        let rest =
            |r: &mut Reader<'_>| -> Result<String, GuestError> { utf8(r.offset(), r.rest()) };
        let none = |r: &mut Reader<'_>| -> Result<(), GuestError> {
            if r.is_empty() {
                Ok(())
            } else {
                Err(r.error(ErrorKind::TrailingBytes).into())
            }
        };
        Ok(match tag {
            command::CALL => {
                let name = string(&mut r)?;
                let schema = r.take(8).map_err(GuestError::from)?;
                let mut le = [0u8; 8];
                le.copy_from_slice(schema);
                Self::Call {
                    name,
                    schema: u64::from_le_bytes(le),
                    body: r.rest().to_vec(),
                }
            }
            command::ORIGIN_GET => Self::OriginGet {
                path: rest(&mut r)?,
            },
            command::STORE_GET => Self::StoreGet { key: rest(&mut r)? },
            command::STORE_SET => Self::StoreSet {
                key: string(&mut r)?,
                value: rest(&mut r)?,
            },
            command::STORE_REMOVE => Self::StoreRemove { key: rest(&mut r)? },
            command::NAVIGATE => Self::Navigate {
                target: rest(&mut r)?,
            },
            command::CLIPBOARD_READ => {
                none(&mut r)?;
                Self::ClipboardRead
            }
            command::CLIPBOARD_WRITE => Self::ClipboardWrite {
                text: rest(&mut r)?,
            },
            command::PICK_FILE => {
                none(&mut r)?;
                Self::PickFile
            }
            command::CROSS_ORIGIN_GET => Self::CrossOriginGet { url: rest(&mut r)? },
            tag if skippable(tag) => Self::Unknown {
                tag,
                payload: r.rest().to_vec(),
            },
            tag => {
                return Err(GuestError {
                    offset: base,
                    kind: GuestErrorKind::UnknownCommand { tag },
                });
            }
        })
    }
}

/// A request: the guest's number for it, and what it asks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// Its number, chosen by the guest: greater than every number the guest used before.
    pub number: NonZeroU32,
    /// What it asks.
    pub command: Command,
}

/// What a guest handed back during one call.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    /// The batch, if any: a snapshot or a patch, and its bytes (what a reader applies).
    pub batch: Option<(BatchKind, Vec<u8>)>,
    /// The requests, in order.
    pub requests: Vec<Request>,
}

impl Output {
    /// Its bytes: the batch's record first, then each request's.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        if let Some((kind, bytes)) = &self.batch {
            let tag = match kind {
                BatchKind::Snapshot => output::SNAPSHOT,
                BatchKind::Patch => output::PATCH,
            };
            put_record(&mut out, tag, bytes);
        }
        for r in &self.requests {
            encode_request(&mut out, r);
        }
        out
    }
}

/// Appends request `r`'s record to `out`.
pub fn encode_request(out: &mut Vec<u8>, r: &Request) {
    let payload = r.command.payload();
    let mut head = Vec::with_capacity(10);
    put_uleb(&mut head, r.number.get());
    put_uleb(&mut head, r.command.tag());
    put_uleb(out, output::REQUEST);
    put_uleb(out, len_u32(head.len() + payload.len()));
    out.extend_from_slice(&head);
    out.extend_from_slice(&payload);
}

/// Appends a batch record (`snapshot` or `patch`) holding `bytes` to `out`.
pub fn encode_batch(out: &mut Vec<u8>, kind: BatchKind, bytes: &[u8]) {
    let tag = match kind {
        BatchKind::Snapshot => output::SNAPSHOT,
        BatchKind::Patch => output::PATCH,
    };
    put_record(out, tag, bytes);
}

/// The output in `bytes`, with at most `max_requests` requests.
///
/// Refused: a record this reader does not know whose tag is even, a second batch, more than
/// `max_requests` requests, a request numbered 0, a command this reader does not know whose
/// tag is even, a command payload of the wrong shape. Records with unknown odd tags are
/// skipped without being kept.
pub fn decode_output(bytes: &[u8], max_requests: usize) -> Result<Output, GuestError> {
    let mut r = Reader::new(bytes, 0);
    let mut out = Output::default();
    while !r.is_empty() {
        let rec = r.record()?;
        let mut p = rec.payload;
        match rec.tag {
            output::SNAPSHOT | output::PATCH => {
                if out.batch.is_some() {
                    return Err(GuestError {
                        offset: rec.offset,
                        kind: GuestErrorKind::TwoBatches,
                    });
                }
                let kind = if rec.tag == output::SNAPSHOT {
                    BatchKind::Snapshot
                } else {
                    BatchKind::Patch
                };
                out.batch = Some((kind, p.rest().to_vec()));
            }
            output::REQUEST => {
                if out.requests.len() >= max_requests {
                    return Err(GuestError {
                        offset: rec.offset,
                        kind: GuestErrorKind::TooManyRequests {
                            limit: max_requests,
                        },
                    });
                }
                let at = p.offset();
                let number = NonZeroU32::new(p.uleb()?).ok_or(GuestError {
                    offset: at,
                    kind: GuestErrorKind::ZeroRequest,
                })?;
                let tag = p.uleb()?;
                let base = p.offset();
                let command = Command::decode(tag, p.rest(), base)?;
                out.requests.push(Request { number, command });
            }
            tag if skippable(tag) => {}
            tag => {
                return Err(GuestError {
                    offset: rec.offset,
                    kind: GuestErrorKind::View(ErrorKind::UnknownRecord { tag }),
                });
            }
        }
    }
    Ok(out)
}

/// The bytes of `inputs`, in order.
pub fn encode_input(inputs: &[Input]) -> Vec<u8> {
    let mut out = Vec::new();
    for i in inputs {
        match i {
            Input::Start(s) => {
                let mut p = Vec::new();
                put_uleb(&mut p, s.contract);
                put_uleb(&mut p, s.level);
                put_bytes(&mut p, s.origin.as_bytes());
                put_bytes(&mut p, s.route.as_bytes());
                put_bytes(&mut p, s.path.as_bytes());
                put_uleb(&mut p, len_u32(s.params.len()));
                for (k, v) in &s.params {
                    put_bytes(&mut p, k.as_bytes());
                    put_bytes(&mut p, v.as_bytes());
                }
                put_uleb(&mut p, len_u32(s.grants.len()));
                for g in &s.grants {
                    put_uleb(&mut p, *g);
                }
                p.extend_from_slice(&s.input);
                put_record(&mut out, input::START, &p);
            }
            Input::Events(e) => put_record(&mut out, input::EVENTS, e),
            Input::Response(r) => {
                let mut p = Vec::new();
                put_uleb(&mut p, r.request.get());
                put_uleb(&mut p, r.outcome);
                p.extend_from_slice(&r.body);
                put_record(&mut out, input::RESPONSE, &p);
            }
            Input::Resync => put_record(&mut out, input::RESYNC, &[]),
            Input::Unknown { tag } => put_record(&mut out, *tag, &[]),
        }
    }
    out
}

/// The input records in `bytes`. An unknown record with an odd tag is kept as
/// [`Input::Unknown`] (without its payload); one with an even tag is refused.
pub fn decode_input(bytes: &[u8]) -> Result<Vec<Input>, GuestError> {
    let mut r = Reader::new(bytes, 0);
    let mut out = Vec::new();
    while !r.is_empty() {
        let rec = r.record()?;
        let mut p = rec.payload;
        out.push(match rec.tag {
            input::START => {
                let contract = p.uleb()?;
                let level = p.uleb()?;
                let origin = string(&mut p)?;
                let route = string(&mut p)?;
                let path = string(&mut p)?;
                let n = p.uleb()?;
                let mut params = Vec::new();
                for _ in 0..n {
                    params.push((string(&mut p)?, string(&mut p)?));
                }
                let n = p.uleb()?;
                let mut grants = Vec::new();
                for _ in 0..n {
                    grants.push(p.uleb()?);
                }
                Input::Start(Start {
                    contract,
                    level,
                    origin,
                    route,
                    path,
                    params,
                    grants,
                    input: p.rest().to_vec(),
                })
            }
            input::EVENTS => Input::Events(p.rest().to_vec()),
            input::RESPONSE => {
                let at = p.offset();
                let request = NonZeroU32::new(p.uleb()?).ok_or(GuestError {
                    offset: at,
                    kind: GuestErrorKind::ZeroRequest,
                })?;
                let outcome = p.uleb()?;
                Input::Response(Response {
                    request,
                    outcome,
                    body: p.rest().to_vec(),
                })
            }
            input::RESYNC => {
                if !p.is_empty() {
                    return Err(p.error(ErrorKind::TrailingBytes).into());
                }
                Input::Resync
            }
            tag if skippable(tag) => Input::Unknown { tag },
            tag => {
                return Err(GuestError {
                    offset: rec.offset,
                    kind: GuestErrorKind::View(ErrorKind::UnknownRecord { tag }),
                });
            }
        });
    }
    Ok(out)
}

/// Why a guest's output (or input) does not decode: what was wrong, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuestError {
    /// The byte offset.
    pub offset: usize,
    /// What was wrong.
    pub kind: GuestErrorKind,
}

/// What was wrong with a guest's output or input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuestErrorKind {
    /// A fault at the byte level, as the view format names it (an integer, a record length,
    /// UTF-8, trailing bytes, an unknown record whose tag is even).
    View(ErrorKind),
    /// A second batch in one output.
    TwoBatches,
    /// More requests than the limit in one output.
    TooManyRequests {
        /// The limit.
        limit: usize,
    },
    /// A request numbered 0.
    ZeroRequest,
    /// A command this reader does not know whose tag is even.
    UnknownCommand {
        /// The tag.
        tag: u32,
    },
}

impl From<Error> for GuestError {
    fn from(e: Error) -> Self {
        Self {
            offset: e.offset,
            kind: GuestErrorKind::View(e.kind),
        }
    }
}

impl fmt::Display for GuestErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::View(k) => k.fmt(f),
            Self::TwoBatches => f.write_str("the output holds two batches"),
            Self::TooManyRequests { limit } => {
                write!(f, "the output holds more than {limit} requests")
            }
            Self::ZeroRequest => f.write_str("a request number is zero"),
            Self::UnknownCommand { tag } => write!(f, "command {tag} is unknown and not skippable"),
        }
    }
}

impl fmt::Display for GuestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "at byte {}: {}", self.offset, self.kind)
    }
}

impl std::error::Error for GuestError {}

/// Appends `bytes` with its length first.
pub fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    put_uleb(out, len_u32(bytes.len()));
    out.extend_from_slice(bytes);
}

/// Appends a record: `tag`, the payload's length, the payload.
fn put_record(out: &mut Vec<u8>, tag: u32, payload: &[u8]) {
    put_uleb(out, tag);
    put_uleb(out, len_u32(payload.len()));
    out.extend_from_slice(payload);
}

/// A length-prefixed UTF-8 string.
fn string(r: &mut Reader<'_>) -> Result<String, GuestError> {
    let len = r.uleb()?;
    let at = r.offset();
    let bytes = r.take(len as usize)?;
    utf8(at, bytes)
}

fn utf8(at: usize, bytes: &[u8]) -> Result<String, GuestError> {
    String::from_utf8(bytes.to_vec()).map_err(|_| GuestError {
        offset: at,
        kind: GuestErrorKind::View(ErrorKind::InvalidUtf8),
    })
}

/// Reads one length-prefixed string from the front of `bytes`: the string and the bytes after
/// it (for a response body such as `pick_file`'s).
pub fn split_string(bytes: &[u8]) -> Result<(String, &[u8]), GuestError> {
    let mut r = Reader::new(bytes, 0);
    let s = string(&mut r)?;
    Ok((s, r.rest()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(v: u32) -> NonZeroU32 {
        NonZeroU32::new(v).unwrap()
    }

    #[test]
    fn every_command_round_trips() {
        let commands = vec![
            Command::Call {
                name: "orders::load_order".into(),
                schema: 0x0102_0304_0506_0708,
                body: vec![1, 2, 3],
            },
            Command::OriginGet {
                path: "/api".into(),
            },
            Command::StoreGet { key: "k".into() },
            Command::StoreSet {
                key: "k".into(),
                value: "v é".into(),
            },
            Command::StoreRemove { key: "k".into() },
            Command::Navigate {
                target: "/orders".into(),
            },
            Command::ClipboardRead,
            Command::ClipboardWrite { text: "hi".into() },
            Command::PickFile,
            Command::CrossOriginGet {
                url: "https://api.test/x".into(),
            },
            Command::Unknown {
                tag: 99,
                payload: vec![7],
            },
        ];
        let out = Output {
            batch: Some((BatchKind::Patch, vec![0x0c, 0x01, 0x05])),
            requests: commands
                .into_iter()
                .enumerate()
                .map(|(i, command)| Request {
                    number: n(i as u32 + 1),
                    command,
                })
                .collect(),
        };
        let bytes = out.encode();
        assert_eq!(decode_output(&bytes, 64).unwrap(), out);
        let e = decode_output(&bytes, 3).unwrap_err();
        assert_eq!(e.kind, GuestErrorKind::TooManyRequests { limit: 3 });
    }

    #[test]
    fn output_rules_are_checked() {
        let mut two = Vec::new();
        encode_batch(&mut two, BatchKind::Snapshot, &[]);
        encode_batch(&mut two, BatchKind::Patch, &[]);
        assert_eq!(
            decode_output(&two, 8).unwrap_err(),
            GuestError {
                offset: 2,
                kind: GuestErrorKind::TwoBatches
            }
        );
        // An unknown even record, an unknown odd one (skipped), an unknown even command, a
        // request numbered 0.
        assert!(matches!(
            decode_output(&[0x08, 0x00], 8).unwrap_err().kind,
            GuestErrorKind::View(ErrorKind::UnknownRecord { tag: 8 })
        ));
        assert_eq!(
            decode_output(&[0x09, 0x01, 0xff], 8).unwrap(),
            Output::default()
        );
        assert_eq!(
            decode_output(&[0x06, 0x02, 0x01, 0x10], 8)
                .unwrap_err()
                .kind,
            GuestErrorKind::UnknownCommand { tag: 16 }
        );
        assert_eq!(
            decode_output(&[0x06, 0x02, 0x00, 0x11], 8)
                .unwrap_err()
                .kind,
            GuestErrorKind::ZeroRequest
        );
        // A clipboard read with a payload; a call too short for its schema.
        assert_eq!(
            decode_output(&[0x06, 0x03, 0x01, 0x1b, 0x00], 8)
                .unwrap_err()
                .kind,
            GuestErrorKind::View(ErrorKind::TrailingBytes)
        );
        assert_eq!(
            decode_output(&[0x06, 0x04, 0x01, 0x0f, 0x00, 0x01], 8)
                .unwrap_err()
                .kind,
            GuestErrorKind::View(ErrorKind::UnexpectedEnd)
        );
    }

    #[test]
    fn input_round_trips() {
        let inputs = vec![
            Input::Start(Start {
                contract: CONTRACT,
                level: crate::vocab::LEVEL,
                origin: "http://127.0.0.1:3000".into(),
                route: "/orders/{id}/actions".into(),
                path: "/orders/7/actions".into(),
                params: vec![("id".into(), "7".into())],
                grants: vec![0, 1],
                input: vec![9, 9],
            }),
            Input::Events(crate::encode_events(&[crate::Event::Click {
                node: crate::NodeId::new(3).unwrap(),
            }])),
            Input::Response(Response::status(n(4), 404, "missing")),
            Input::Resync,
            Input::Unknown { tag: 11 },
        ];
        let bytes = encode_input(&inputs);
        let back = decode_input(&bytes).unwrap();
        assert_eq!(back, inputs);
        let Input::Response(r) = &back[2] else {
            panic!()
        };
        assert_eq!(r.known_outcome(), Some(Outcome::Status));
        assert_eq!(r.status_parts(), Some((404, "missing".into())));
        assert!(
            decode_input(&[0x0a, 0x00]).is_err(),
            "an unknown even record"
        );
    }
}
