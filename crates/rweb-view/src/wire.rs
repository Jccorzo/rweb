//! The byte level: unsigned LEB128 integers with exactly one accepted encoding, and records
//! (`tag, length, payload`) read against the bytes left.

use crate::error::{Error, ErrorKind};

/// The most bytes an encoded `u32` takes.
const MAX_LEB_BYTES: usize = 5;

/// Appends `v` as unsigned LEB128 (the shortest form).
pub(crate) fn put_uleb(out: &mut Vec<u8>, mut v: u32) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// How many bytes `v` takes as unsigned LEB128.
pub(crate) const fn uleb_len(v: u32) -> usize {
    match v {
        0..=0x7f => 1,
        0x80..=0x3fff => 2,
        0x4000..=0x1f_ffff => 3,
        0x20_0000..=0xfff_ffff => 4,
        _ => 5,
    }
}

/// A length as the `u32` the format carries. Payloads are bounded by the batch limit long
/// before this saturates; a saturated length is refused by every reader.
pub(crate) fn len_u32(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

/// A cursor over bytes that reports errors at their offset in the whole batch.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
    /// The offset of `bytes[0]` in the batch.
    base: usize,
}

impl<'a> Reader<'a> {
    /// A reader over `bytes`, which start at offset `base` of the batch.
    pub(crate) const fn new(bytes: &'a [u8], base: usize) -> Self {
        Self {
            bytes,
            pos: 0,
            base,
        }
    }

    /// The batch offset of the next byte.
    pub(crate) const fn offset(&self) -> usize {
        self.base + self.pos
    }

    /// Whether every byte was read.
    pub(crate) const fn is_empty(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    /// How many bytes were not read yet.
    pub(crate) const fn left(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    /// The bytes not read yet.
    pub(crate) fn rest(&mut self) -> &'a [u8] {
        let rest = self.bytes.get(self.pos..).unwrap_or(&[]);
        self.pos = self.bytes.len();
        rest
    }

    pub(crate) fn error(&self, kind: ErrorKind) -> Error {
        Error {
            offset: self.offset(),
            kind,
        }
    }

    /// The next byte.
    pub(crate) fn byte(&mut self) -> Result<u8, Error> {
        let b = *self
            .bytes
            .get(self.pos)
            .ok_or_else(|| self.error(ErrorKind::UnexpectedEnd))?;
        self.pos += 1;
        Ok(b)
    }

    /// The next `n` bytes, checked against the bytes left before anything else happens.
    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let left = self.left();
        if n > left {
            return Err(self.error(ErrorKind::UnexpectedEnd));
        }
        let out = &self.bytes[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }

    /// An unsigned LEB128 `u32`: at most five bytes, no bits past 32, and the shortest form.
    pub(crate) fn uleb(&mut self) -> Result<u32, Error> {
        let start = self.offset();
        let mut value: u32 = 0;
        for i in 0..MAX_LEB_BYTES {
            let b = self.byte()?;
            let bits = u32::from(b & 0x7f);
            if i == MAX_LEB_BYTES - 1 && (b & 0xf0) != 0 {
                return Err(Error {
                    offset: start,
                    kind: ErrorKind::IntegerTooLarge,
                });
            }
            value |= bits << (7 * i);
            if b & 0x80 == 0 {
                if i > 0 && b == 0 {
                    return Err(Error {
                        offset: start,
                        kind: ErrorKind::OverlongInteger,
                    });
                }
                return Ok(value);
            }
        }
        // Unreachable: the fifth byte either ends the integer or is refused above.
        Err(Error {
            offset: start,
            kind: ErrorKind::IntegerTooLarge,
        })
    }

    /// A record: its offset, its tag and its payload. The length is checked against the bytes
    /// left before the payload is touched.
    pub(crate) fn record(&mut self) -> Result<Record<'a>, Error> {
        let offset = self.offset();
        let tag = self.uleb()?;
        Ok(Record {
            offset,
            tag,
            payload: self.sized()?,
        })
    }

    /// A length and that many bytes. The length is checked against the bytes left before they are
    /// touched.
    pub(crate) fn sized(&mut self) -> Result<Reader<'a>, Error> {
        let len_at = self.offset();
        let len = self.uleb()?;
        let left = self.left();
        if len as usize > left {
            return Err(Error {
                offset: len_at,
                kind: ErrorKind::LengthPastEnd { length: len },
            });
        }
        let at = self.offset();
        Ok(Reader::new(self.take(len as usize)?, at))
    }
}

/// One record read from a batch.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Record<'a> {
    /// The batch offset of its tag.
    pub(crate) offset: usize,
    /// Its tag.
    pub(crate) tag: u32,
    /// Its payload.
    pub(crate) payload: Reader<'a>,
}

/// Whether a reader that does not know record or property tag `tag` may skip it.
pub(crate) const fn skippable(tag: u32) -> bool {
    tag & 1 == 1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(bytes: &[u8]) -> Result<u32, ErrorKind> {
        let mut r = Reader::new(bytes, 0);
        let v = r.uleb().map_err(|e| e.kind)?;
        assert!(r.is_empty(), "{bytes:?} left bytes");
        Ok(v)
    }

    #[test]
    fn leb128_has_one_encoding_per_value() {
        for v in [
            0,
            1,
            127,
            128,
            300,
            16_383,
            16_384,
            0xfff_ffff,
            0x1000_0000,
            u32::MAX,
        ] {
            let mut out = Vec::new();
            put_uleb(&mut out, v);
            assert_eq!(out.len(), uleb_len(v), "{v}");
            assert_eq!(read(&out), Ok(v), "{v}");
        }
        assert_eq!(read(&[0x80, 0x00]), Err(ErrorKind::OverlongInteger));
        assert_eq!(read(&[0xff, 0x00]), Err(ErrorKind::OverlongInteger));
        assert_eq!(read(&[0x80, 0x80, 0x00]), Err(ErrorKind::OverlongInteger));
        assert_eq!(read(&[0xff, 0xff, 0xff, 0xff, 0x0f]), Ok(u32::MAX));
        assert_eq!(
            read(&[0xff, 0xff, 0xff, 0xff, 0x1f]),
            Err(ErrorKind::IntegerTooLarge)
        );
        assert_eq!(
            read(&[0x80, 0x80, 0x80, 0x80, 0x80]),
            Err(ErrorKind::IntegerTooLarge)
        );
        assert_eq!(read(&[0x80]), Err(ErrorKind::UnexpectedEnd));
        assert_eq!(read(&[]), Err(ErrorKind::UnexpectedEnd));
    }

    #[test]
    fn a_record_length_is_checked_against_the_bytes_left() {
        let mut r = Reader::new(&[0x02, 0x05, 1, 2, 3], 10);
        let e = r.record().unwrap_err();
        assert_eq!(e.kind, ErrorKind::LengthPastEnd { length: 5 });
        assert_eq!(e.offset, 11, "at the length, in batch offsets");
        let mut r = Reader::new(&[0x02, 0x02, 1, 2, 0x04], 0);
        let rec = r.record().unwrap();
        assert_eq!((rec.offset, rec.tag, rec.payload.offset()), (0, 2, 2));
        assert_eq!(r.record().unwrap_err().kind, ErrorKind::UnexpectedEnd);
    }
}
