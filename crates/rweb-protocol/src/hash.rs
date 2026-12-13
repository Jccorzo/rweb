//! Content hashes: [`SymbolHash`] names one item of client source, [`SchemaHash`] names the wire
//! shape of one server function.

use core::fmt;
use core::str::FromStr;

use serde::de::{self, Visitor};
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
    /// A schema hash did not start with `0x`.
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

/// The BLAKE3 hash of one top-level item of projected client source.
///
/// The hash is `blake3(item_source_utf8)`, unkeyed, so anyone holding the item's text can check
/// it: a client verifies every item it receives (in a code bundle or from
/// [`symbol_path`](crate::http::symbol_path)) before using it.
///
/// Text form: 64 lowercase hex digits (parsing accepts either case). Serde: the hex string in
/// human-readable formats, 32 raw bytes otherwise.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SymbolHash([u8; 32]);

impl SymbolHash {
    /// Size of the hash in bytes.
    pub const LEN: usize = 32;

    /// Hashes the UTF-8 bytes of an item's source.
    pub fn of(source: &[u8]) -> Self {
        Self(*blake3::hash(source).as_bytes())
    }

    /// Wraps raw hash bytes (for example read from a frame).
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The raw hash bytes.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Whether `source` hashes to this value.
    pub fn verifies(&self, source: &[u8]) -> bool {
        Self::of(source) == *self
    }
}

impl fmt::Display for SymbolHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for SymbolHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SymbolHash({self})")
    }
}

impl FromStr for SymbolHash {
    type Err = HashParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut out = [0u8; 32];
        decode_hex(s, &mut out, 0)?;
        Ok(Self(out))
    }
}

impl Serialize for SymbolHash {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            serializer.collect_str(self)
        } else {
            serializer.serialize_bytes(&self.0)
        }
    }
}

impl<'de> Deserialize<'de> for SymbolHash {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct HashVisitor;

        impl<'de> Visitor<'de> for HashVisitor {
            type Value = SymbolHash;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a BLAKE3 hash as 64 hex digits or 32 bytes")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<SymbolHash, E> {
                v.parse().map_err(E::custom)
            }

            fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<SymbolHash, E> {
                let bytes: [u8; 32] = v
                    .try_into()
                    .map_err(|_| E::invalid_length(v.len(), &self))?;
                Ok(SymbolHash(bytes))
            }

            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<SymbolHash, A::Error> {
                let mut bytes = [0u8; 32];
                for (i, slot) in bytes.iter_mut().enumerate() {
                    *slot = seq
                        .next_element()?
                        .ok_or_else(|| de::Error::invalid_length(i, &self))?;
                }
                if seq.next_element::<u8>()?.is_some() {
                    return Err(de::Error::invalid_length(33, &self));
                }
                Ok(SymbolHash(bytes))
            }
        }

        if deserializer.is_human_readable() {
            deserializer.deserialize_str(HashVisitor)
        } else {
            deserializer.deserialize_bytes(HashVisitor)
        }
    }
}

/// The schema hash of one server function: 64 bits of a domain-separated BLAKE3 hash over the
/// canonical form of its name, argument types, return type and every declaration those reach.
///
/// It is computed in exactly one place, [`schema_hash`](crate::schema::schema_hash) (behind the
/// `syntax` feature), by the server's build step; client stubs carry the value the build step
/// wrote into them.
///
/// Text form (the `X-Rweb-Schema` header): `0x` followed by exactly 16 uppercase hex digits,
/// such as `0x8F2A19C04411B002`; parsing accepts either case but requires the prefix and all 16
/// digits. Serde: the text form in human-readable formats, a `u64` otherwise.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SchemaHash(u64);

impl SchemaHash {
    /// Wraps a raw value (for example the literal a client stub carries).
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
    fn symbol_hash_is_plain_blake3_and_round_trips_as_hex() {
        let hash = SymbolHash::of(b"pub fn a() {}");
        assert_eq!(hash.as_bytes(), blake3::hash(b"pub fn a() {}").as_bytes());
        let text = hash.to_string();
        assert_eq!(text.len(), 64);
        assert!(
            text.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        );
        assert_eq!(text.parse::<SymbolHash>().unwrap(), hash);
        assert_eq!(text.to_uppercase().parse::<SymbolHash>().unwrap(), hash);
        assert!(hash.verifies(b"pub fn a() {}"));
        assert!(!hash.verifies(b"pub fn a() { }"));
    }

    #[test]
    fn symbol_hash_rejects_bad_text() {
        assert_eq!(
            "abc".parse::<SymbolHash>(),
            Err(HashParseError::Length {
                expected: 64,
                found: 3
            })
        );
        let mut bad = "0".repeat(64);
        bad.replace_range(10..11, "g");
        assert_eq!(bad.parse::<SymbolHash>(), Err(HashParseError::NotHex(10)));
    }

    #[test]
    fn symbol_hash_serde_is_hex_for_json_and_bytes_for_postcard() {
        let hash = SymbolHash::of(b"x");
        let json = serde_json::to_string(&hash).unwrap();
        assert_eq!(json, format!("\"{hash}\""));
        assert_eq!(serde_json::from_str::<SymbolHash>(&json).unwrap(), hash);
        let bytes = postcard::to_allocvec(&hash).unwrap();
        assert_eq!(bytes.len(), 33);
        assert_eq!(bytes[0], 32);
        assert_eq!(postcard::from_bytes::<SymbolHash>(&bytes).unwrap(), hash);
        assert!(postcard::from_bytes::<SymbolHash>(&[3, 1, 2, 3]).is_err());
    }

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
