//! Unpadded base64url (RFC 4648 §5): the header-safe text form of binary header values, and
//! the form of binary values embedded in text (the props in an HTML page's boot data, which
//! the wasm shell reads back with [`decode`]).

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Length of the unpadded encoding of `n` bytes.
pub(crate) const fn encoded_len(n: usize) -> usize {
    (n * 8).div_ceil(6)
}

/// The unpadded base64url text of `bytes`.
pub fn encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(encoded_len(bytes.len()));
    for chunk in bytes.chunks(3) {
        let mut buf = [0u8; 3];
        buf[..chunk.len()].copy_from_slice(chunk);
        let n = (u32::from(buf[0]) << 16) | (u32::from(buf[1]) << 8) | u32::from(buf[2]);
        let chars = chunk.len() + 1;
        for i in 0..chars {
            let index = (n >> (18 - 6 * i)) & 63;
            out.push(char::from(ALPHABET[index as usize]));
        }
    }
    out
}

fn value(c: u8) -> Option<u32> {
    let v = match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'-' => 62,
        b'_' => 63,
        _ => return None,
    };
    Some(u32::from(v))
}

/// Decodes exactly `out.len()` bytes. Refuses padding, other alphabets, a wrong length, and
/// non-zero trailing bits (so each byte string has exactly one accepted text form).
pub(crate) fn decode_exact(text: &str, out: &mut [u8]) -> Option<()> {
    let text = text.as_bytes();
    if text.len() != encoded_len(out.len()) {
        return None;
    }
    for (chunk, dest) in text.chunks(4).zip(out.chunks_mut(3)) {
        let mut n = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            n |= value(*c)? << (18 - 6 * i);
        }
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        if bytes[dest.len()..].iter().any(|b| *b != 0) {
            return None;
        }
        dest.copy_from_slice(&bytes[..dest.len()]);
    }
    Some(())
}

/// The bytes of unpadded base64url `text`, of any length, read strictly so each byte string
/// has exactly one accepted text form: `None` for a length no byte string encodes to
/// (`len % 4 == 1`), padding, another alphabet, or non-zero trailing bits.
pub fn decode(text: &str) -> Option<Vec<u8>> {
    if text.len() % 4 == 1 {
        return None;
    }
    let mut out = vec![0u8; text.len() / 4 * 3 + (text.len() % 4).saturating_sub(1)];
    decode_exact(text, &mut out)?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc4648_vectors_without_padding() {
        for (raw, text) in [
            (&b""[..], ""),
            (b"f", "Zg"),
            (b"fo", "Zm8"),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg"),
            (b"fooba", "Zm9vYmE"),
            (b"foobar", "Zm9vYmFy"),
            (&[0xfb, 0xff], "-_8"),
        ] {
            assert_eq!(encode(raw), text);
            assert_eq!(decode(text).as_deref(), Some(raw));
            let mut out = vec![0u8; raw.len()];
            decode_exact(text, &mut out).unwrap();
            assert_eq!(out, raw);
        }
    }

    #[test]
    fn decode_is_strict() {
        let mut out = [0u8; 1];
        assert!(decode_exact("Zg==", &mut out).is_none(), "padding");
        assert!(
            decode_exact("Zh", &mut out).is_none(),
            "non-zero trailing bits"
        );
        assert!(decode_exact("Z+", &mut out).is_none(), "standard alphabet");
        assert!(decode_exact("Zm8", &mut out).is_none(), "length");
        for bad in ["Z", "Zm9vY", "Zg==", "Zh", "Z+", "Zm9v Yg", "Zm9vYg\n"] {
            assert_eq!(decode(bad), None, "{bad:?}");
        }
    }
}
