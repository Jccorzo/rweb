//! The schema hash: [`SchemaHash`] names one version of one server function.

use core::fmt;
use core::str::FromStr;

use serde::de;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Why a hash could not be read from text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HashParseError {
    /// The text had the wrong number of hex digits.
    Length {
        /// Hex digits expected.
        expected: usize,
        /// Hex digits found.
        found: usize,
    },
    /// A character that is not a hex digit, at this byte offset of the text.
    NotHex(usize),
    /// The text did not start with `0x`.
    MissingPrefix,
}

impl fmt::Display for HashParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Length { expected, found } => {
                write!(f, "expected {expected} hex digits, found {found}")
            }
            Self::NotHex(at) => write!(f, "not a hex digit at byte {at}"),
            Self::MissingPrefix => f.write_str("a schema hash starts with `0x`"),
        }
    }
}

impl std::error::Error for HashParseError {}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Reads exactly `out.len() * 2` hex digits (either case). `offset` is added to error positions.
fn decode_hex(text: &str, out: &mut [u8], offset: usize) -> Result<(), HashParseError> {
    let bytes = text.as_bytes();
    if bytes.len() != out.len() * 2 {
        return Err(HashParseError::Length {
            expected: out.len() * 2,
            found: bytes.len(),
        });
    }
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_value(bytes[2 * i]).ok_or(HashParseError::NotHex(offset + 2 * i))?;
        let lo = hex_value(bytes[2 * i + 1]).ok_or(HashParseError::NotHex(offset + 2 * i + 1))?;
        *slot = (hi << 4) | lo;
    }
    Ok(())
}

/// The schema hash of one server function: 64 bits that name the function as one server build
/// serves it. A client page gets the hash of each function it may call in its input, and sends
/// it with each call; a server that no longer has that hash answers `409` (see
/// [`STATUS_SCHEMA_CONFLICT`](crate::http::STATUS_SCHEMA_CONFLICT)).
///
/// This crate only carries the value. The server computes it, in one place, from the function's
/// name and the guest module that runs the calling page; a client never computes one.
///
/// Text form (the `X-Rweb-Schema` header): `0x` followed by exactly 16 uppercase hex digits,
/// such as `0x8F2A19C04411B002`; parsing accepts either case but requires the prefix and all 16
/// digits. Serde: the text form in human-readable formats, a `u64` otherwise.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SchemaHash(u64);

impl SchemaHash {
    /// Wraps a raw value (for example one read from a page's input).
    pub const fn from_u64(value: u64) -> Self {
        Self(value)
    }

    /// The raw value.
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

impl fmt::Display for SchemaHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{:016X}", self.0)
    }
}

impl fmt::Debug for SchemaHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SchemaHash({self})")
    }
}

impl FromStr for SchemaHash {
    type Err = HashParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let digits = s
            .strip_prefix("0x")
            .or_else(|| s.strip_prefix("0X"))
            .ok_or(HashParseError::MissingPrefix)?;
        let mut out = [0u8; 8];
        decode_hex(digits, &mut out, 2)?;
        Ok(Self(u64::from_be_bytes(out)))
    }
}

impl Serialize for SchemaHash {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            serializer.collect_str(self)
        } else {
            serializer.serialize_u64(self.0)
        }
    }
}

impl<'de> Deserialize<'de> for SchemaHash {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if deserializer.is_human_readable() {
            let text = <std::borrow::Cow<'de, str>>::deserialize(deserializer)?;
            text.parse().map_err(de::Error::custom)
        } else {
            u64::deserialize(deserializer).map(SchemaHash)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_hash_text_form() {
        let hash = SchemaHash::from_u64(0x8F2A_19C0_4411_B002);
        assert_eq!(hash.to_string(), "0x8F2A19C04411B002");
        assert_eq!("0x8f2a19c04411b002".parse::<SchemaHash>().unwrap(), hash);
        assert_eq!(
            "8F2A19C04411B002".parse::<SchemaHash>(),
            Err(HashParseError::MissingPrefix)
        );
        assert_eq!(
            "0x8F2A".parse::<SchemaHash>(),
            Err(HashParseError::Length {
                expected: 16,
                found: 4
            })
        );
        assert_eq!(
            "0x8F2A19C04411B00Z".parse::<SchemaHash>(),
            Err(HashParseError::NotHex(17))
        );
        assert_eq!(
            SchemaHash::from_u64(1).to_string(),
            "0x0000000000000001",
            "always 16 digits"
        );
    }

    #[test]
    fn schema_hash_serde() {
        let hash = SchemaHash::from_u64(42);
        let json = serde_json::to_string(&hash).unwrap();
        assert_eq!(json, "\"0x000000000000002A\"");
        assert_eq!(serde_json::from_str::<SchemaHash>(&json).unwrap(), hash);
        let bytes = postcard::to_allocvec(&hash).unwrap();
        assert_eq!(bytes, [42]);
        assert_eq!(postcard::from_bytes::<SchemaHash>(&bytes).unwrap(), hash);
    }
}
