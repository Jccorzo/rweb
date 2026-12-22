//! What every client does with a compressed frame of a page's stream (`docs/PROTOCOL.md`,
//! "Compressed frames"): decompress it to exactly its declared length, within bounds a hostile
//! frame cannot widen.

use std::fmt;
use std::io::Read;

use rweb_protocol::FrameLimits;
use rweb_protocol::frame::Compressed;

/// Why a compressed frame was not decompressed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DecompressError {
    /// Its declared length is over the limit
    /// ([`FrameLimits::max_uncompressed_bytes`]).
    TooLarge {
        /// The limit in bytes.
        limit: usize,
    },
    /// It is not zstd, needs a larger window than it may, or does not give the length it
    /// declared (why).
    Broken(String),
}

impl fmt::Display for DecompressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { limit } => {
                write!(
                    f,
                    "a compressed frame's declared length is larger than {limit} bytes"
                )
            }
            Self::Broken(m) => write!(f, "a compressed frame does not decompress: {m}"),
        }
    }
}

impl std::error::Error for DecompressError {}

/// Decompresses a zstd payload to exactly its declared length.
pub fn decompress(c: &Compressed, limits: &FrameLimits) -> Result<Vec<u8>, DecompressError> {
    let broken = |m: String| DecompressError::Broken(m);
    let declared = c.uncompressed_len as usize;
    if declared > limits.max_uncompressed_bytes as usize {
        return Err(DecompressError::TooLarge {
            limit: limits.max_uncompressed_bytes as usize,
        });
    }
    // The window is bounded too, so a hostile frame header cannot make the decoder reserve
    // more than the declared payload (plus the format's minimum window).
    let window = (declared as u64).max(1 << 20);
    let mut decoder =
        ruzstd::decoding::StreamingDecoder::new_with_max_window_size(&c.bytes[..], window)
            .map_err(|e| broken(e.to_string()))?;
    let mut out = Vec::with_capacity(declared.min(1 << 20));
    let read = (&mut decoder)
        .take(declared as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|e| broken(e.to_string()))?;
    if read != declared {
        return Err(broken(format!(
            "it decompressed to {}{read} bytes, not the {declared} it declared",
            if read > declared { "more than " } else { "" }
        )));
    }
    Ok(out)
}
