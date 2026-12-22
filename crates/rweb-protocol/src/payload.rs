//! Payload formats of the structured frames: the route header, the guest module announcement,
//! the guest input, the server-driven page and the server error. All integers are little-endian; every length is checked against the bytes that
//! remain and against [`FrameLimits`] before anything is allocated for it.

use core::fmt;

use crate::caps::{CapabilityMask, UnknownCapabilityBits};
use crate::frame::FrameLimits;

/// Why a frame payload could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PayloadError {
    /// The payload ended before a field it announced.
    Truncated,
    /// Bytes were left after the last field.
    TrailingBytes(usize),
    /// A string was not UTF-8.
    NotUtf8,
    /// A count or length was over its limit.
    OverLimit {
        /// What was counted.
        what: &'static str,
        /// The value read.
        found: u64,
        /// The limit it broke.
        limit: u64,
    },
    /// A flag byte or flag field had a bit the protocol does not define.
    ReservedBits(&'static str),
    /// The capability mask had bits this side does not know.
    Capabilities(UnknownCapabilityBits),
}

impl fmt::Display for PayloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("payload ends early"),
            Self::TrailingBytes(n) => write!(f, "{n} unexpected bytes after the payload"),
            Self::NotUtf8 => f.write_str("string is not UTF-8"),
            Self::OverLimit { what, found, limit } => {
                write!(f, "{what} is {found}, over the limit of {limit}")
            }
            Self::ReservedBits(what) => write!(f, "reserved bits set in {what}"),
            Self::Capabilities(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for PayloadError {}

/// A cursor over untrusted payload bytes.
pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self { bytes }
    }

    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], PayloadError> {
        if n > self.bytes.len() {
            return Err(PayloadError::Truncated);
        }
        let (head, tail) = self.bytes.split_at(n);
        self.bytes = tail;
        Ok(head)
    }

    pub(crate) fn u16(&mut self) -> Result<u16, PayloadError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, PayloadError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub(crate) fn rest_str(&mut self) -> Result<&'a str, PayloadError> {
        let rest = self.take(self.bytes.len())?;
        core::str::from_utf8(rest).map_err(|_| PayloadError::NotUtf8)
    }

    /// A `u32` length then that many UTF-8 bytes, at most `limit` bytes.
    fn string(&mut self, what: &'static str, limit: u32) -> Result<&'a str, PayloadError> {
        let len = self.u32()?;
        check(what, u64::from(len), u64::from(limit))?;
        let bytes = self.take(len as usize)?;
        core::str::from_utf8(bytes).map_err(|_| PayloadError::NotUtf8)
    }

    pub(crate) fn end(self) -> Result<(), PayloadError> {
        match self.bytes.len() {
            0 => Ok(()),
            n => Err(PayloadError::TrailingBytes(n)),
        }
    }
}

fn check(what: &'static str, found: u64, limit: u64) -> Result<(), PayloadError> {
    if found > limit {
        Err(PayloadError::OverLimit { what, found, limit })
    } else {
        Ok(())
    }
}

fn put_u32(out: &mut Vec<u8>, value: usize) {
    let value = u32::try_from(value).expect("lengths are bounded by the frame size cap");
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_u32(out, s.len());
    out.extend_from_slice(s.as_bytes());
}

/// The payload of a `ROUTE_HEADER` frame.
///
/// ```text
/// u32 len, UTF-8           target: the route pattern the request matched
/// u32                      capability mask (unknown bits are an error)
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RouteHeader {
    /// The route pattern the request matched (`/orders/{id}`).
    pub target: String,
    /// The capabilities the page asks for.
    pub capabilities: CapabilityMask,
}

impl RouteHeader {
    /// The payload bytes.
    ///
    /// # Panics
    ///
    /// If the target is longer than `u32::MAX`, which no frame can carry anyway.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + self.target.len());
        put_str(&mut out, &self.target);
        out.extend_from_slice(&self.capabilities.bits().to_le_bytes());
        out
    }

    /// Reads the payload under `limits` (`max_name_bytes` for the target).
    pub fn decode(bytes: &[u8], limits: &FrameLimits) -> Result<Self, PayloadError> {
        let mut r = Reader::new(bytes);
        let target = r
            .string("route target length", limits.max_name_bytes)?
            .to_owned();
        let capabilities =
            CapabilityMask::from_bits(r.u32()?).map_err(PayloadError::Capabilities)?;
        r.end()?;
        Ok(Self {
            target,
            capabilities,
        })
    }
}

/// The payload of a `GUEST_MODULE` frame: the guest module (`docs/GUEST.md`) that runs this
/// page. It is the stream's first frame, so a client can fetch
/// and compile the module while the rest of the stream arrives; the input to start it with
/// comes later, in [`GuestInput`].
///
/// ```text
/// [u8; 32]  module: the BLAKE3 hash of the module's bytes (served at /_rweb/guest/<hex>)
/// u32 LE    size: the module's length in bytes
/// u32 LE    contract: the guest contract level the module speaks
/// u32 LE    level: the view vocabulary level the module needs
/// u32 LE    flags (optional): bit 0 set = the module's bytes follow in this stream
///           (`GUEST_BYTES_ZSTD`); other bits are written 0 and ignored when read
/// ...       later versions may append fields; a reader ignores bytes after the last it knows
/// ```
///
/// The flags are written only when a bit is set, so an announcement whose bytes do not follow
/// is the 44 bytes it always was.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GuestModule {
    /// The BLAKE3 hash of the module's bytes.
    pub module: [u8; 32],
    /// The module's length in bytes.
    pub size: u32,
    /// The guest contract level the module speaks.
    pub contract: u32,
    /// The view vocabulary level the module needs.
    pub level: u32,
    /// Where the client finds the module's bytes.
    pub bytes: GuestBytes,
}

/// Where a client finds the bytes of a module a `GUEST_MODULE` frame announces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GuestBytes {
    /// At its address (`/_rweb/guest/<hash>`), or among those the client kept: the stream
    /// does not carry them.
    #[default]
    Address,
    /// In this stream: its last frame is a `GUEST_BYTES_ZSTD` holding them, after the input.
    Stream,
}

impl GuestModule {
    /// The payload's length without its flags.
    pub const LEN: usize = 32 + 12;

    /// Flags bit 0: the module's bytes follow in this stream.
    const BYTES_FOLLOW: u32 = 1;

    /// The payload bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN + 4);
        out.extend_from_slice(&self.module);
        out.extend_from_slice(&self.size.to_le_bytes());
        out.extend_from_slice(&self.contract.to_le_bytes());
        out.extend_from_slice(&self.level.to_le_bytes());
        if self.bytes == GuestBytes::Stream {
            out.extend_from_slice(&Self::BYTES_FOLLOW.to_le_bytes());
        }
        out
    }

    /// Reads the payload; without flags (fewer than 4 bytes after the level) the bytes are at
    /// the module's address, and bytes after the flags are ignored.
    pub fn decode(bytes: &[u8]) -> Result<Self, PayloadError> {
        let mut r = Reader::new(bytes);
        let mut module = [0u8; 32];
        module.copy_from_slice(r.take(32)?);
        let size = r.u32()?;
        let contract = r.u32()?;
        let level = r.u32()?;
        let flags = r.u32().unwrap_or(0);
        Ok(Self {
            module,
            size,
            contract,
            level,
            bytes: if flags & Self::BYTES_FOLLOW != 0 {
                GuestBytes::Stream
            } else {
                GuestBytes::Address
            },
        })
    }
}

/// The payload of a `GUEST_INPUT` frame: the input the module a `GUEST_MODULE` frame announced
/// starts this page with (the start record's `input` field), after the page's first frame.
///
/// ```text
/// u32 LE    input length, then the input bytes, opaque to the client
/// ...       later versions may append fields; a reader ignores bytes after the input
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GuestInput {
    /// The page's input bytes.
    pub input: Vec<u8>,
}

impl GuestInput {
    /// The payload bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(4 + self.input.len());
        put_u32(&mut out, self.input.len());
        out.extend_from_slice(&self.input);
        out
    }

    /// Reads the payload (bounded by the frame it came in); bytes after the input are ignored.
    pub fn decode(bytes: &[u8]) -> Result<Self, PayloadError> {
        let mut r = Reader::new(bytes);
        let len = r.u32()? as usize;
        let input = r.take(len)?.to_vec();
        Ok(Self { input })
    }
}

/// The payload of a `SERVER_PAGE` frame: the page's logic stays on its server, and this is
/// what the client needs to send the page's events there (`docs/PROTOCOL.md`, "Server-driven
/// pages").
///
/// ```text
/// u32 LE    token length, 1 to PageToken::MAX_LEN
/// [u8]      the page token (PageToken's alphabet)
/// u8        flags: bit 0 `busy` (the page has work running: send an events request at once);
///           the other bits are reserved and refused
/// ...       later versions may append fields; a reader ignores bytes after the flags
/// ```
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ServerPage {
    /// The name of the page's instance on its server.
    pub token: crate::server_page::PageToken,
    /// Whether the page had work running when its first frame was drawn: the client sends an
    /// events request at once (with no events), and its answer carries what that work draws.
    pub busy: bool,
}

impl fmt::Debug for ServerPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerPage")
            .field("token", &self.token)
            .field("busy", &self.busy)
            .finish()
    }
}

impl ServerPage {
    /// The `busy` flag bit.
    const BUSY: u8 = 1;

    /// The payload bytes.
    pub fn encode(&self) -> Vec<u8> {
        let token = self.token.as_str().as_bytes();
        let mut out = Vec::with_capacity(5 + token.len());
        put_u32(&mut out, token.len());
        out.extend_from_slice(token);
        out.push(if self.busy { Self::BUSY } else { 0 });
        out
    }

    /// Reads the payload (bounded by the frame it came in); bytes after the flags are
    /// ignored.
    pub fn decode(bytes: &[u8]) -> Result<Self, PayloadError> {
        let mut r = Reader::new(bytes);
        let len = r.u32()?;
        check(
            "page token length",
            u64::from(len),
            crate::server_page::PageToken::MAX_LEN as u64,
        )?;
        let raw = r.take(len as usize)?;
        let token = core::str::from_utf8(raw)
            .ok()
            .and_then(crate::server_page::PageToken::parse)
            .ok_or(PayloadError::ReservedBits("page token"))?;
        let flags = r.take(1)?[0];
        if flags & !Self::BUSY != 0 {
            return Err(PayloadError::ReservedBits("server page flags"));
        }
        Ok(Self {
            token,
            busy: flags & Self::BUSY != 0,
        })
    }
}

/// The payload of a `SERVER_ERROR` frame: `u16` HTTP-like status, then the rest of the payload
/// is a UTF-8 message. Nothing may follow this frame in the stream.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ServerError {
    /// Status, with HTTP meanings (`500` the server failed, `404` the data is gone, ...).
    pub status: u16,
    /// A message for the developer console. Not shown to users as is.
    pub message: String,
}

impl ServerError {
    /// The payload bytes.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(2 + self.message.len());
        out.extend_from_slice(&self.status.to_le_bytes());
        out.extend_from_slice(self.message.as_bytes());
        out
    }

    /// Reads the payload.
    pub fn decode(bytes: &[u8]) -> Result<Self, PayloadError> {
        let mut r = Reader::new(bytes);
        let status = r.u16()?;
        let message = r.rest_str()?.to_owned();
        Ok(Self { status, message })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::Capability;

    #[test]
    fn guest_frames_round_trip_and_ignore_later_fields() {
        let g = GuestModule {
            module: [7; 32],
            size: 1234,
            contract: 1,
            level: 2,
            bytes: GuestBytes::Address,
        };
        let mut bytes = g.encode();
        assert_eq!(bytes.len(), GuestModule::LEN);
        assert_eq!(GuestModule::decode(&bytes).unwrap(), g);
        // Too few bytes for the flags: there are none.
        bytes.extend_from_slice(b"lat");
        assert_eq!(GuestModule::decode(&bytes).unwrap(), g);
        assert_eq!(
            GuestModule::decode(&bytes[..40]).unwrap_err(),
            PayloadError::Truncated
        );

        // Bytes that follow: the flags are written, and read back; other bits are ignored.
        let streamed = GuestModule {
            bytes: GuestBytes::Stream,
            ..g.clone()
        };
        let mut bytes = streamed.encode();
        assert_eq!(bytes.len(), GuestModule::LEN + 4);
        assert_eq!(&bytes[..GuestModule::LEN], &g.encode()[..]);
        assert_eq!(&bytes[GuestModule::LEN..], &1u32.to_le_bytes());
        assert_eq!(GuestModule::decode(&bytes).unwrap(), streamed);
        bytes.extend_from_slice(b"later");
        assert_eq!(GuestModule::decode(&bytes).unwrap(), streamed);
        let mut other_bits = g.encode();
        other_bits.extend_from_slice(&0xFFFF_FFFEu32.to_le_bytes());
        assert_eq!(GuestModule::decode(&other_bits).unwrap(), g);

        let i = GuestInput {
            input: vec![1, 2, 3],
        };
        let mut bytes = i.encode();
        assert_eq!(bytes.len(), 4 + 3);
        assert_eq!(GuestInput::decode(&bytes).unwrap(), i);
        bytes.extend_from_slice(b"later");
        assert_eq!(GuestInput::decode(&bytes).unwrap(), i);
        let mut long = i.encode();
        long[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            GuestInput::decode(&long).unwrap_err(),
            PayloadError::Truncated
        );
    }

    fn header() -> RouteHeader {
        RouteHeader {
            target: "/orders/{id}".into(),
            capabilities: CapabilityMask::EMPTY.with(Capability::OriginHttp),
        }
    }

    #[test]
    fn route_header_round_trip_and_layout() {
        let h = header();
        let bytes = h.encode();
        assert_eq!(bytes.len(), 4 + 12 + 4);
        assert_eq!(&bytes[..4], &12u32.to_le_bytes());
        assert_eq!(&bytes[4..16], b"/orders/{id}");
        assert_eq!(&bytes[16..], &h.capabilities.bits().to_le_bytes());
        assert_eq!(
            RouteHeader::decode(&bytes, &FrameLimits::DEFAULT).unwrap(),
            h
        );
    }

    #[test]
    fn route_header_rejects_bad_input() {
        let bytes = header().encode();
        let limits = FrameLimits::DEFAULT;
        for cut in 0..bytes.len() {
            assert!(
                RouteHeader::decode(&bytes[..cut], &limits).is_err(),
                "cut at {cut}"
            );
        }
        let mut extra = bytes.clone();
        extra.push(0);
        assert_eq!(
            RouteHeader::decode(&extra, &limits),
            Err(PayloadError::TrailingBytes(1))
        );
        let tight = FrameLimits::DEFAULT.with_max_name_bytes(4);
        assert!(matches!(
            RouteHeader::decode(&bytes, &tight),
            Err(PayloadError::OverLimit { .. })
        ));
        let mut unknown_caps = bytes.clone();
        let at = unknown_caps.len() - 1;
        unknown_caps[at] = 0x80;
        assert!(matches!(
            RouteHeader::decode(&unknown_caps, &limits),
            Err(PayloadError::Capabilities(_))
        ));
    }

    #[test]
    fn server_error_round_trip() {
        let e = ServerError {
            status: 503,
            message: "database unavailable".into(),
        };
        assert_eq!(ServerError::decode(&e.encode()).unwrap(), e);
        assert_eq!(ServerError::decode(&[1]), Err(PayloadError::Truncated));
        assert_eq!(
            ServerError::decode(&[0, 0, 0xff]),
            Err(PayloadError::NotUtf8)
        );
    }
}
