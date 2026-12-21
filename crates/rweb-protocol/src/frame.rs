//! The streaming frame format (`application/x-rweb-frame`).
//!
//! A stream is a 6-byte stream header followed by frames:
//!
//! ```text
//! stream header   [u8; 4] magic = "RWEB"
//!                 u8      protocol major = 1
//!                 u8      stream flags (StreamFlags; bits 6..7 must be 0)
//! frame header    u8      kind (FrameKind)
//!                 u32 LE  uncompressed payload length
//!                 u32 LE  payload length on the wire
//! payload         [u8; wire length]
//! ```
//!
//! Both lengths are at most [`MAX_FRAME_BYTES`] (16 MiB). For a frame kind that is not
//! compressed the two lengths must be equal.
//!
//! # Frame order
//!
//! The order is decided by [`StreamPhase::advance`], used by both the [`FrameEncoder`] and the
//! [`FrameDecoder`], so a stream one writes the other reads:
//!
//! 1. `ROUTE_HEADER`, exactly once, first.
//! 2. `CODE_BUNDLE_ZSTD`, exactly once if the route header marks any item as bundled, never
//!    otherwise.
//! 3. `INITIAL_PROPS_POSTCARD`, exactly once, unless the stream is code-only
//!    ([`StreamFlags::CODE_ONLY`]), where it never appears.
//! 4. Then any number of `DEFERRED_CODE_ZSTD` (only with [`StreamFlags::HAS_DEFERRED_CODE`])
//!    and `STREAM_DELTA_POSTCARD` (only with [`StreamFlags::LIVE_STREAM`]).
//!
//! `SERVER_ERROR` may replace any frame and ends the stream: nothing may follow it. A stream
//! that ends before step 3 is complete (or before step 2 in a code-only stream) is truncated.
//!
//! Two extensions this crate knows announce a guest module the page can run instead of its
//! code (never in a code-only stream):
//!
//! - `GUEST_MODULE` (`0x40`, [`GuestModule`]): at most once, the stream's first frame (before
//!   the route header), so a client can fetch and compile the module while the rest arrives.
//! - `GUEST_INPUT` (`0x41`, [`GuestInput`]): at most once, only after a `GUEST_MODULE`, right
//!   before `INITIAL_PROPS_POSTCARD`: what the module starts the page with. A stream may
//!   announce a module and send no input (the server could not make it); the client then
//!   cannot run the module.
//!
//! A third extension carries the page's first frame, rendered by the server:
//!
//! - `FIRST_FRAME_ZSTD` (`0x42`, [`Frame::FirstFrame`]): at most once, zstd-compressed, the
//!   bytes of a view snapshot batch (`docs/VIEW.md`) of the page's first render. In a full
//!   stream it comes right before `GUEST_INPUT` (or, without one, before
//!   `INITIAL_PROPS_POSTCARD`), so a client can draw the page while the rest of the stream and
//!   the module arrive.
//!
//! A fourth carries the announced module's own bytes, for a client that does not hold them:
//!
//! - `GUEST_BYTES_ZSTD` (`0x45`, [`Frame::GuestBytes`]): exactly once when the `GUEST_MODULE`
//!   frame says its bytes follow ([`GuestBytes::Stream`]), never otherwise, and as the stream's
//!   last frame: after `INITIAL_PROPS_POSTCARD`, so everything the page shows first comes
//!   before it. Its payload is the module's bytes, zstd-compressed. A stream whose
//!   announcement promised them is truncated without it.
//!
//! Being in the extension range, all four are skipped by a decoder that predates them, which
//! then reads the stream exactly as without them.
//!
//! Two more carry what a document page or a 3D scene page renders, for a client that draws
//! such pages from data:
//!
//! - `DOCUMENT_ZSTD` (`0x43`, [`Frame::Document`]): zstd-compressed postcard bytes of the
//!   page's `Document` (the SDK's value).
//! - `SCENE_ZSTD` (`0x44`, [`Frame::Scene`]): zstd-compressed postcard bytes of the page's
//!   `Scene3dDesc`.
//!
//! Their payloads are opaque to this crate; they are versioned with the protocol. Each comes
//! at most once, as the last frame of a page-data stream or of a frame-only stream.
//!
//! # Page-data streams
//!
//! A stream flagged [`StreamFlags::PAGE_DATA`] (the answer to a client that said it draws
//! document or scene pages from data, for such a page) holds the route header, with no item
//! bundled, then exactly one `DOCUMENT_ZSTD` or `SCENE_ZSTD`, and nothing else: no code, no
//! guest module, no props. A server sends it only to a client that asked, so a decoder that
//! predates the flag never sees one (and would refuse its reserved bit).
//!
//! # Frame-only streams
//!
//! A stream flagged [`StreamFlags::FRAME_ONLY`] (the answer to an `X-Rweb-Mode: frame`
//! request) holds the route header, with no item bundled, then at most one `FIRST_FRAME_ZSTD`,
//! and nothing else: no code, no guest module, no input, no props. It may end right after the
//! route header (the page has no first frame). For a document or scene page, the frame is
//! its `DOCUMENT_ZSTD` or `SCENE_ZSTD` instead of a first frame. A stream is at most one of
//! code-only, frame-only and page-data.
//!
//! # Unknown frame kinds
//!
//! Kinds `0x40..=0x7E` are reserved for optional extensions: a decoder that does not know one
//! skips its payload without buffering it (the size limits still apply) and the frame does not
//! affect the order above. Any other unknown kind (`0x00`, `0x06..=0x3F`, `0x80..=0xFF`) is an
//! error, since its meaning might change how the rest of the stream must be read. Changes that
//! old decoders must not misread bump the protocol major.

use core::fmt;

use crate::payload::{GuestBytes, GuestInput, GuestModule, PayloadError, RouteHeader, ServerError};

/// The first four bytes of every stream.
pub const MAGIC: [u8; 4] = *b"RWEB";
/// The protocol major version this crate reads and writes.
pub const PROTOCOL_MAJOR: u8 = 1;
/// Length of the stream header.
pub const STREAM_HEADER_LEN: usize = 6;
/// Length of every frame header.
pub const FRAME_HEADER_LEN: usize = 9;
/// Largest payload length, wire or uncompressed, the protocol allows (16 MiB).
pub const MAX_FRAME_BYTES: u32 = 16 * 1024 * 1024;

/// The stream flags byte.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct StreamFlags(u8);

impl StreamFlags {
    /// Bit 0: the code bundle leaves out items the client's cache digest claims.
    pub const SYMBOL_SLICED: Self = Self(1 << 0);
    /// Bit 1: the stream may carry `DEFERRED_CODE_ZSTD` frames after the props.
    pub const HAS_DEFERRED_CODE: Self = Self(1 << 1);
    /// Bit 2: the stream may carry `STREAM_DELTA_POSTCARD` frames after the props.
    pub const LIVE_STREAM: Self = Self(1 << 2);
    /// Bit 3: the stream carries no props (a `code` mode request, or an RPC conflict response).
    pub const CODE_ONLY: Self = Self(1 << 3);
    /// Bit 4: the stream carries the route header and the page's first frame only (a `frame`
    /// mode request): no code, no guest module, no props.
    pub const FRAME_ONLY: Self = Self(1 << 4);
    /// Bit 5: the stream carries the route header and the page's data only (a document page's
    /// `DOCUMENT_ZSTD` or a scene page's `SCENE_ZSTD`): no code, no guest module, no props.
    pub const PAGE_DATA: Self = Self(1 << 5);
    /// No flags.
    pub const NONE: Self = Self(0);

    const KNOWN: u8 = 0b11_1111;

    /// Reads the flags byte, refusing reserved bits and flags that exclude each other
    /// (at most one of code-only, frame-only and page-data).
    pub const fn from_bits(bits: u8) -> Result<Self, FrameError> {
        let exclusive = bits & (Self::CODE_ONLY.0 | Self::FRAME_ONLY.0 | Self::PAGE_DATA.0);
        if bits & !Self::KNOWN != 0 {
            Err(FrameError::ReservedFlags(bits))
        } else if exclusive.count_ones() > 1 {
            Err(FrameError::ConflictingFlags(bits))
        } else {
            Ok(Self(bits))
        }
    }

    /// The flags byte.
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Whether every flag of `other` is set.
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Both sets of flags.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl core::ops::BitOr for StreamFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        self.union(rhs)
    }
}

impl fmt::Debug for StreamFlags {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = [
            (Self::SYMBOL_SLICED, "SYMBOL_SLICED"),
            (Self::HAS_DEFERRED_CODE, "HAS_DEFERRED_CODE"),
            (Self::LIVE_STREAM, "LIVE_STREAM"),
            (Self::CODE_ONLY, "CODE_ONLY"),
            (Self::FRAME_ONLY, "FRAME_ONLY"),
            (Self::PAGE_DATA, "PAGE_DATA"),
        ];
        f.debug_set()
            .entries(
                names
                    .iter()
                    .filter(|(flag, _)| self.contains(*flag))
                    .map(|(_, name)| name),
            )
            .finish()
    }
}

/// The kind of a frame. The numbers are the protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FrameKind {
    /// `0x01`: the route header with the route manifest ([`RouteHeader`]).
    RouteHeader = 0x01,
    /// `0x02`: zstd-compressed [`CodeBundle`](crate::payload::CodeBundle) of the items the
    /// client lacks.
    CodeBundle = 0x02,
    /// `0x03`: the page's props, postcard-encoded.
    InitialProps = 0x03,
    /// `0x04`: zstd-compressed code bundle not needed for the first render.
    DeferredCode = 0x04,
    /// `0x05`: a postcard-encoded update of a live stream.
    StreamDelta = 0x05,
    /// `0x40`: an optional extension announcing a guest module ([`GuestModule`]).
    GuestModule = 0x40,
    /// `0x41`: an optional extension with the announced guest module's input ([`GuestInput`]).
    GuestInput = 0x41,
    /// `0x42`: an optional extension with the page's first frame, rendered by the server: a
    /// zstd-compressed view snapshot batch.
    FirstFrame = 0x42,
    /// `0x43`: a document page's data: zstd-compressed postcard bytes of its `Document`.
    Document = 0x43,
    /// `0x44`: a 3D scene page's data: zstd-compressed postcard bytes of its `Scene3dDesc`.
    Scene = 0x44,
    /// `0x45`: an optional extension with the bytes of the guest module the stream announced,
    /// zstd-compressed, after the props.
    GuestBytes = 0x45,
    /// `0x7F`: the server failed ([`ServerError`]); the stream ends.
    ServerError = 0x7F,
}

/// How a decoder treats a kind byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KindClass {
    /// A kind this crate knows.
    Known(FrameKind),
    /// An unknown kind in `0x40..=0x7E`: skipped.
    Ignorable,
    /// Any other unknown kind: an error.
    Unknown,
}

impl FrameKind {
    /// Every known kind.
    pub const ALL: [FrameKind; 12] = [
        Self::RouteHeader,
        Self::CodeBundle,
        Self::InitialProps,
        Self::DeferredCode,
        Self::StreamDelta,
        Self::GuestModule,
        Self::GuestInput,
        Self::FirstFrame,
        Self::Document,
        Self::Scene,
        Self::GuestBytes,
        Self::ServerError,
    ];

    /// The kind byte.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Classifies a kind byte.
    pub fn classify(byte: u8) -> KindClass {
        match Self::ALL.into_iter().find(|k| k.as_u8() == byte) {
            Some(kind) => KindClass::Known(kind),
            None if (0x40..=0x7E).contains(&byte) => KindClass::Ignorable,
            None => KindClass::Unknown,
        }
    }

    /// Whether the payload is compressed (so the two lengths may differ).
    pub const fn is_compressed(self) -> bool {
        matches!(
            self,
            Self::CodeBundle
                | Self::DeferredCode
                | Self::FirstFrame
                | Self::Document
                | Self::Scene
                | Self::GuestBytes
        )
    }
}

/// A compressed payload and the length it must decompress to.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Compressed {
    /// The declared decompressed length, at most the decoder's limit. A decompressor must
    /// produce exactly this many bytes and stop there.
    pub uncompressed_len: u32,
    /// The compressed bytes.
    pub bytes: Vec<u8>,
}

/// One decoded frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Frame {
    /// `ROUTE_HEADER`.
    RouteHeader(RouteHeader),
    /// `CODE_BUNDLE_ZSTD`.
    CodeBundle(Compressed),
    /// `INITIAL_PROPS_POSTCARD`: postcard bytes of the props.
    InitialProps(Vec<u8>),
    /// `DEFERRED_CODE_ZSTD`.
    DeferredCode(Compressed),
    /// `STREAM_DELTA_POSTCARD`: postcard bytes of an update.
    StreamDelta(Vec<u8>),
    /// `GUEST_MODULE`: the guest module the page may run.
    GuestModule(GuestModule),
    /// `GUEST_INPUT`: what that module starts the page with.
    GuestInput(GuestInput),
    /// `FIRST_FRAME_ZSTD`: the page's first frame, a compressed view snapshot batch.
    FirstFrame(Compressed),
    /// `DOCUMENT_ZSTD`: a document page's data, compressed.
    Document(Compressed),
    /// `SCENE_ZSTD`: a scene page's data, compressed.
    Scene(Compressed),
    /// `GUEST_BYTES_ZSTD`: the announced guest module's bytes, compressed.
    GuestBytes(Compressed),
    /// `SERVER_ERROR`.
    ServerError(ServerError),
}

impl Frame {
    /// The frame's kind.
    pub fn kind(&self) -> FrameKind {
        match self {
            Self::RouteHeader(_) => FrameKind::RouteHeader,
            Self::CodeBundle(_) => FrameKind::CodeBundle,
            Self::InitialProps(_) => FrameKind::InitialProps,
            Self::DeferredCode(_) => FrameKind::DeferredCode,
            Self::StreamDelta(_) => FrameKind::StreamDelta,
            Self::GuestModule(_) => FrameKind::GuestModule,
            Self::GuestInput(_) => FrameKind::GuestInput,
            Self::FirstFrame(_) => FrameKind::FirstFrame,
            Self::Document(_) => FrameKind::Document,
            Self::Scene(_) => FrameKind::Scene,
            Self::GuestBytes(_) => FrameKind::GuestBytes,
            Self::ServerError(_) => FrameKind::ServerError,
        }
    }
}

/// Bounds a [`FrameDecoder`] enforces on untrusted input. Values above the protocol caps are
/// clamped to them. Start from [`FrameLimits::DEFAULT`] and adjust with the `with_*` methods;
/// limits may be added in later versions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct FrameLimits {
    /// Largest payload on the wire (capped at [`MAX_FRAME_BYTES`]).
    pub max_frame_bytes: u32,
    /// Largest declared uncompressed length (capped at [`MAX_FRAME_BYTES`]).
    pub max_uncompressed_bytes: u32,
    /// Largest stream, headers included.
    pub max_stream_bytes: u64,
    /// Most modules in one route header.
    pub max_modules: u32,
    /// Most items in one route header (all modules together) or one code bundle.
    pub max_items: u32,
    /// Longest name in a route header (target, entry, module names).
    pub max_name_bytes: u32,
}

impl FrameLimits {
    /// 16 MiB frames, 64 MiB streams, 1,024 modules, 65,536 items, 4 KiB names.
    pub const DEFAULT: Self = Self {
        max_frame_bytes: MAX_FRAME_BYTES,
        max_uncompressed_bytes: MAX_FRAME_BYTES,
        max_stream_bytes: 64 * 1024 * 1024,
        max_modules: 1024,
        max_items: 65_536,
        max_name_bytes: 4096,
    };

    /// With a different `max_frame_bytes`.
    #[must_use]
    pub const fn with_max_frame_bytes(mut self, value: u32) -> Self {
        self.max_frame_bytes = value;
        self
    }

    /// With a different `max_uncompressed_bytes`.
    #[must_use]
    pub const fn with_max_uncompressed_bytes(mut self, value: u32) -> Self {
        self.max_uncompressed_bytes = value;
        self
    }

    /// With a different `max_stream_bytes`.
    #[must_use]
    pub const fn with_max_stream_bytes(mut self, value: u64) -> Self {
        self.max_stream_bytes = value;
        self
    }

    /// With a different `max_modules`.
    #[must_use]
    pub const fn with_max_modules(mut self, value: u32) -> Self {
        self.max_modules = value;
        self
    }

    /// With a different `max_items`.
    #[must_use]
    pub const fn with_max_items(mut self, value: u32) -> Self {
        self.max_items = value;
        self
    }

    /// With a different `max_name_bytes`.
    #[must_use]
    pub const fn with_max_name_bytes(mut self, value: u32) -> Self {
        self.max_name_bytes = value;
        self
    }

    fn frame_cap(&self) -> u32 {
        self.max_frame_bytes.min(MAX_FRAME_BYTES)
    }

    fn uncompressed_cap(&self) -> u32 {
        self.max_uncompressed_bytes.min(MAX_FRAME_BYTES)
    }
}

impl Default for FrameLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Where a stream is in the frame order. One value per stream; [`StreamPhase::advance`] is the
/// only place that decides the next one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StreamPhase {
    /// Nothing read yet: the route header comes next.
    AwaitingRouteHeader,
    /// The route header announced bundled items: the code bundle comes next.
    AwaitingCode,
    /// The props come next.
    AwaitingProps,
    /// A `GUEST_MODULE` came first: the route header comes next. Each guest phase carries
    /// where the announcement said the module's bytes are.
    AwaitingGuestHeader(GuestBytes),
    /// A guest stream's route header announced bundled items: the code bundle comes next.
    AwaitingGuestCode(GuestBytes),
    /// A guest stream's `GUEST_INPUT` (or, without one, the props) comes next.
    AwaitingGuestInput(GuestBytes),
    /// A guest stream's input arrived: the props come next.
    AwaitingGuestProps(GuestBytes),
    /// A stream's first frame arrived where the props were next: the props come next.
    FramedProps,
    /// A guest stream's first frame arrived: its `GUEST_INPUT` (or, without one, the props)
    /// comes next.
    GuestFramed(GuestBytes),
    /// A guest stream whose announcement said the module's bytes follow sent its props: the
    /// `GUEST_BYTES_ZSTD` comes next, and last.
    AwaitingGuestBytes,
    /// A frame-only stream's route header arrived: its first frame (or, for a document or
    /// scene page, its data) comes next, or the stream ends.
    AwaitingFrame,
    /// A page-data stream's route header arrived: the page's data comes next.
    AwaitingData,
    /// Everything the first render needs has arrived; only optional frames may follow.
    Tail,
    /// A `SERVER_ERROR` arrived: the stream is over.
    Failed,
}

/// A frame in the wrong place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SequenceError {
    /// This kind is not allowed in this phase.
    Unexpected {
        /// The frame's kind.
        kind: FrameKind,
        /// The phase it arrived in.
        phase: StreamPhase,
    },
    /// A deferred-code or delta frame in a stream whose flags do not allow it.
    NotFlagged(FrameKind),
    /// The stream ended in this phase, before the frames it needs.
    Truncated(StreamPhase),
    /// A frame-only stream's route header bundles code.
    CodeInFrameOnly,
    /// A page-data stream's route header bundles code.
    CodeInPageData,
}

impl fmt::Display for SequenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unexpected { kind, phase } => {
                write!(f, "{kind:?} frame not allowed while {phase:?}")
            }
            Self::NotFlagged(kind) => {
                write!(f, "{kind:?} frame in a stream whose flags do not allow it")
            }
            Self::Truncated(phase) => write!(f, "stream ended while {phase:?}"),
            Self::CodeInFrameOnly => {
                f.write_str("the route header of a frame-only stream bundles code")
            }
            Self::CodeInPageData => {
                f.write_str("the route header of a page-data stream bundles code")
            }
        }
    }
}

impl std::error::Error for SequenceError {}

impl StreamPhase {
    /// Whether a frame of `kind` may come next. The route header's content decides the phase
    /// after it, so this is the check that can run on a frame header alone.
    pub fn expects(self, kind: FrameKind, flags: StreamFlags) -> Result<(), SequenceError> {
        let allowed = match (self, kind) {
            (Self::Failed, _) => false,
            (_, FrameKind::ServerError) => true,
            (Self::AwaitingRouteHeader | Self::AwaitingGuestHeader(_), FrameKind::RouteHeader) => {
                true
            }
            // A guest module is for a page's first render, so never in a code-only stream, and
            // frame-only and page-data streams carry no code to run.
            (Self::AwaitingRouteHeader, FrameKind::GuestModule) => {
                !flags.contains(StreamFlags::CODE_ONLY)
                    && !flags.contains(StreamFlags::FRAME_ONLY)
                    && !flags.contains(StreamFlags::PAGE_DATA)
            }
            (Self::AwaitingFrame | Self::AwaitingData, FrameKind::Document | FrameKind::Scene) => {
                true
            }
            (Self::AwaitingCode | Self::AwaitingGuestCode(_), FrameKind::CodeBundle) => true,
            (Self::AwaitingGuestInput(_) | Self::GuestFramed(_), FrameKind::GuestInput) => true,
            (
                Self::AwaitingProps | Self::AwaitingGuestInput(_) | Self::AwaitingFrame,
                FrameKind::FirstFrame,
            ) => true,
            (
                Self::AwaitingProps
                | Self::AwaitingGuestInput(_)
                | Self::AwaitingGuestProps(_)
                | Self::FramedProps
                | Self::GuestFramed(_),
                FrameKind::InitialProps,
            ) => true,
            (Self::AwaitingGuestBytes, FrameKind::GuestBytes) => true,
            (Self::Tail, FrameKind::DeferredCode) => {
                return if flags.contains(StreamFlags::HAS_DEFERRED_CODE) {
                    Ok(())
                } else {
                    Err(SequenceError::NotFlagged(kind))
                };
            }
            (Self::Tail, FrameKind::StreamDelta) => {
                return if flags.contains(StreamFlags::LIVE_STREAM) {
                    Ok(())
                } else {
                    Err(SequenceError::NotFlagged(kind))
                };
            }
            _ => false,
        };
        if allowed {
            Ok(())
        } else {
            Err(SequenceError::Unexpected { kind, phase: self })
        }
    }

    /// The phase after `frame`, or why `frame` cannot come now.
    pub fn advance(self, frame: &Frame, flags: StreamFlags) -> Result<Self, SequenceError> {
        self.expects(frame.kind(), flags)?;
        let code_only = flags.contains(StreamFlags::CODE_ONLY);
        let after_code = if code_only {
            Self::Tail
        } else {
            Self::AwaitingProps
        };
        // Where the announced module's bytes are, in a guest stream (`None` in any other).
        let guest = match self {
            Self::AwaitingGuestHeader(b)
            | Self::AwaitingGuestCode(b)
            | Self::AwaitingGuestInput(b)
            | Self::AwaitingGuestProps(b)
            | Self::GuestFramed(b) => Some(b),
            _ => None,
        };
        Ok(match frame {
            Frame::ServerError(_) => Self::Failed,
            Frame::RouteHeader(header) if flags.contains(StreamFlags::FRAME_ONLY) => {
                if header.bundles_code() {
                    return Err(SequenceError::CodeInFrameOnly);
                }
                Self::AwaitingFrame
            }
            Frame::RouteHeader(header) if flags.contains(StreamFlags::PAGE_DATA) => {
                if header.bundles_code() {
                    return Err(SequenceError::CodeInPageData);
                }
                Self::AwaitingData
            }
            Frame::Document(_) | Frame::Scene(_) => Self::Tail,
            Frame::FirstFrame(_) => match (self, guest) {
                (Self::AwaitingFrame, _) => Self::Tail,
                (_, Some(b)) => Self::GuestFramed(b),
                (_, None) => Self::FramedProps,
            },
            Frame::GuestModule(g) => Self::AwaitingGuestHeader(g.bytes),
            Frame::RouteHeader(header) => match (header.bundles_code(), guest) {
                (true, Some(b)) => Self::AwaitingGuestCode(b),
                (true, None) => Self::AwaitingCode,
                (false, Some(b)) => Self::AwaitingGuestInput(b),
                (false, None) => after_code,
            },
            Frame::CodeBundle(_) => match guest {
                Some(b) => Self::AwaitingGuestInput(b),
                None => after_code,
            },
            Frame::GuestInput(_) => Self::AwaitingGuestProps(guest.unwrap_or_default()),
            // The module's bytes, when they follow, are the stream's last frame.
            Frame::InitialProps(_) if guest == Some(GuestBytes::Stream) => Self::AwaitingGuestBytes,
            Frame::InitialProps(_)
            | Frame::DeferredCode(_)
            | Frame::StreamDelta(_)
            | Frame::GuestBytes(_) => Self::Tail,
        })
    }

    /// Whether a stream may end in this phase.
    pub fn finish(self) -> Result<(), SequenceError> {
        match self {
            // A frame-only stream of a page that has no first frame ends after its header.
            Self::Tail | Self::Failed | Self::AwaitingFrame => Ok(()),
            phase => Err(SequenceError::Truncated(phase)),
        }
    }
}

/// Why a stream could not be read or written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameError {
    /// The stream does not start with `RWEB`.
    BadMagic,
    /// A protocol major this crate does not read.
    UnsupportedVersion(u8),
    /// Reserved stream flag bits were set.
    ReservedFlags(u8),
    /// Stream flags that exclude each other were set together (more than one of code-only,
    /// frame-only and page-data).
    ConflictingFlags(u8),
    /// An unknown frame kind outside the ignorable range.
    UnknownKind(u8),
    /// A payload longer than the limit.
    FrameTooLarge {
        /// The kind byte.
        kind: u8,
        /// The declared length.
        len: u32,
        /// The limit.
        limit: u32,
    },
    /// A declared uncompressed length over the limit.
    UncompressedTooLarge {
        /// The kind byte.
        kind: u8,
        /// The declared length.
        len: u32,
        /// The limit.
        limit: u32,
    },
    /// An uncompressed frame whose two lengths differ.
    LengthMismatch {
        /// The frame's kind.
        kind: FrameKind,
        /// The declared uncompressed length.
        uncompressed: u32,
        /// The wire length.
        wire: u32,
    },
    /// The stream grew past `max_stream_bytes`.
    StreamTooLarge(u64),
    /// A frame in the wrong place, or the stream ended early.
    Sequence(SequenceError),
    /// A structured payload could not be read.
    Payload {
        /// The frame's kind.
        kind: FrameKind,
        /// What was wrong.
        error: PayloadError,
    },
    /// The input ended in the middle of a header or payload.
    Incomplete,
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadMagic => f.write_str("not an rweb frame stream (bad magic)"),
            Self::UnsupportedVersion(v) => write!(
                f,
                "frame stream protocol {v} is not supported (this side reads {PROTOCOL_MAJOR})"
            ),
            Self::ReservedFlags(bits) => write!(f, "reserved stream flags set: {bits:#04x}"),
            Self::ConflictingFlags(bits) => write!(
                f,
                "stream flags {bits:#04x} set more than one of code-only, frame-only and page-data"
            ),
            Self::UnknownKind(kind) => write!(f, "unknown frame kind {kind:#04x}"),
            Self::FrameTooLarge { kind, len, limit } => write!(
                f,
                "frame {kind:#04x} payload of {len} bytes is over the limit of {limit}"
            ),
            Self::UncompressedTooLarge { kind, len, limit } => write!(
                f,
                "frame {kind:#04x} declares {len} uncompressed bytes, over the limit of {limit}"
            ),
            Self::LengthMismatch {
                kind,
                uncompressed,
                wire,
            } => write!(
                f,
                "{kind:?} frame is not compressed but declares {uncompressed} uncompressed bytes for {wire} on the wire"
            ),
            Self::StreamTooLarge(limit) => write!(f, "stream is over the limit of {limit} bytes"),
            Self::Sequence(e) => e.fmt(f),
            Self::Payload { kind, error } => write!(f, "{kind:?} frame: {error}"),
            Self::Incomplete => f.write_str("stream ends in the middle of a frame"),
        }
    }
}

impl std::error::Error for FrameError {}

impl From<SequenceError> for FrameError {
    fn from(e: SequenceError) -> Self {
        Self::Sequence(e)
    }
}

/// What the decoder is reading. One value per decoder; [`FrameDecoder::feed`] is the only
/// place that moves it.
#[derive(Clone, Debug)]
enum ReadState {
    StreamHeader {
        buf: [u8; STREAM_HEADER_LEN],
        filled: usize,
    },
    FrameHeader {
        buf: [u8; FRAME_HEADER_LEN],
        filled: usize,
    },
    Payload {
        kind: FrameKind,
        uncompressed_len: u32,
        wire_len: u32,
        buf: Vec<u8>,
    },
    Skipping {
        remaining: u32,
    },
    /// An error happened; every later call returns it again.
    Failed(FrameError),
}

/// An incremental decoder: feed it bytes in chunks of any size, get frames out.
///
/// It holds at most one frame's payload (never more than the limits allow, and never more than
/// has actually arrived: a declared length is checked against the limits, but memory grows
/// only with the bytes received). It checks the frame order as it goes. After an error it
/// returns that error from every call.
///
/// ```
/// use rweb_protocol::frame::{Frame, FrameDecoder, FrameEncoder, FrameLimits, StreamFlags};
/// use rweb_protocol::payload::RouteHeader;
/// use rweb_protocol::caps::CapabilityMask;
///
/// let mut enc = FrameEncoder::new(StreamFlags::NONE);
/// enc.push(&Frame::RouteHeader(RouteHeader {
///     target: "/".into(),
///     entry: None,
///     capabilities: CapabilityMask::EMPTY,
///     modules: vec![],
/// }))?;
/// enc.push(&Frame::InitialProps(vec![1, 2, 3]))?;
/// let bytes = enc.finish()?;
///
/// let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
/// let mut frames = Vec::new();
/// for chunk in bytes.chunks(5) {
///     let mut input = chunk;
///     while let Some(frame) = dec.feed(&mut input)? {
///         frames.push(frame);
///     }
/// }
/// dec.finish()?;
/// assert_eq!(frames.len(), 2);
/// # Ok::<(), rweb_protocol::frame::FrameError>(())
/// ```
#[derive(Clone, Debug)]
pub struct FrameDecoder {
    limits: FrameLimits,
    read: ReadState,
    phase: StreamPhase,
    flags: StreamFlags,
    stream_bytes: u64,
}

impl FrameDecoder {
    /// A decoder for one stream.
    pub fn new(limits: FrameLimits) -> Self {
        Self {
            limits,
            read: ReadState::StreamHeader {
                buf: [0; STREAM_HEADER_LEN],
                filled: 0,
            },
            phase: StreamPhase::AwaitingRouteHeader,
            flags: StreamFlags::NONE,
            stream_bytes: 0,
        }
    }

    /// The stream flags (all clear until the stream header has been read).
    pub fn flags(&self) -> StreamFlags {
        self.flags
    }

    /// Where the stream is in the frame order.
    pub fn phase(&self) -> StreamPhase {
        self.phase
    }

    /// Bytes of memory held for a frame whose payload is still arriving. It is never more
    /// than the frame's declared length, and never more than twice the payload bytes received
    /// so far.
    pub fn buffered_capacity(&self) -> usize {
        match &self.read {
            ReadState::Payload { buf, .. } => buf.capacity(),
            _ => 0,
        }
    }

    /// Consumes bytes from the front of `input` until one frame is complete (returned, with
    /// the rest of the bytes left in `input`) or `input` is empty (`Ok(None)`). Call it again
    /// with the same slice until it returns `Ok(None)`.
    pub fn feed(&mut self, input: &mut &[u8]) -> Result<Option<Frame>, FrameError> {
        loop {
            if let ReadState::Failed(e) = &self.read {
                return Err(e.clone());
            }
            match self.step(input) {
                Ok(Step::Frame(frame)) => return Ok(Some(frame)),
                Ok(Step::NeedInput) => return Ok(None),
                Ok(Step::Continue) => {}
                Err(e) => {
                    self.read = ReadState::Failed(e.clone());
                    return Err(e);
                }
            }
        }
    }

    /// Call at the end of the input: fails if it ended inside a frame, or before the frames the
    /// stream needs.
    pub fn finish(&self) -> Result<(), FrameError> {
        match &self.read {
            ReadState::Failed(e) => Err(e.clone()),
            ReadState::FrameHeader { filled: 0, .. } => Ok(self.phase.finish()?),
            ReadState::StreamHeader { .. }
            | ReadState::FrameHeader { .. }
            | ReadState::Payload { .. }
            | ReadState::Skipping { .. } => Err(FrameError::Incomplete),
        }
    }

    fn step(&mut self, input: &mut &[u8]) -> Result<Step, FrameError> {
        match &mut self.read {
            ReadState::Failed(e) => Err(e.clone()),
            ReadState::StreamHeader { buf, filled } => {
                if !fill(buf, filled, input) {
                    return Ok(Step::NeedInput);
                }
                if buf[..4] != MAGIC {
                    return Err(FrameError::BadMagic);
                }
                if buf[4] != PROTOCOL_MAJOR {
                    return Err(FrameError::UnsupportedVersion(buf[4]));
                }
                self.flags = StreamFlags::from_bits(buf[5])?;
                self.count_bytes(STREAM_HEADER_LEN as u64)?;
                self.read = ReadState::FrameHeader {
                    buf: [0; FRAME_HEADER_LEN],
                    filled: 0,
                };
                Ok(Step::Continue)
            }
            ReadState::FrameHeader { buf, filled } => {
                if !fill(buf, filled, input) {
                    return Ok(Step::NeedInput);
                }
                let buf = *buf;
                let kind_byte = buf[0];
                let uncompressed_len = u32::from_le_bytes([buf[1], buf[2], buf[3], buf[4]]);
                let wire_len = u32::from_le_bytes([buf[5], buf[6], buf[7], buf[8]]);
                self.read = self.start_frame(kind_byte, uncompressed_len, wire_len)?;
                Ok(Step::Continue)
            }
            ReadState::Skipping { remaining } => {
                let take = (*remaining as usize).min(input.len());
                *input = &input[take..];
                *remaining -= take as u32;
                if *remaining > 0 {
                    return Ok(Step::NeedInput);
                }
                self.read = ReadState::FrameHeader {
                    buf: [0; FRAME_HEADER_LEN],
                    filled: 0,
                };
                Ok(Step::Continue)
            }
            ReadState::Payload {
                kind,
                uncompressed_len,
                wire_len,
                buf,
            } => {
                let missing = *wire_len as usize - buf.len();
                let take = missing.min(input.len());
                // Grow geometrically, but never past the declared length nor past twice what
                // has arrived: a header alone allocates nothing.
                let wanted = (buf.len() + take)
                    .max(buf.capacity().saturating_mul(2))
                    .min(*wire_len as usize);
                buf.reserve_exact(wanted.saturating_sub(buf.len()));
                buf.extend_from_slice(&input[..take]);
                *input = &input[take..];
                if buf.len() < *wire_len as usize {
                    return Ok(Step::NeedInput);
                }
                let (kind, uncompressed_len) = (*kind, *uncompressed_len);
                let payload = core::mem::take(buf);
                self.read = ReadState::FrameHeader {
                    buf: [0; FRAME_HEADER_LEN],
                    filled: 0,
                };
                let frame = self.build_frame(kind, uncompressed_len, payload)?;
                self.phase = self.phase.advance(&frame, self.flags)?;
                Ok(Step::Frame(frame))
            }
        }
    }

    fn count_bytes(&mut self, n: u64) -> Result<(), FrameError> {
        self.stream_bytes = self.stream_bytes.saturating_add(n);
        if self.stream_bytes > self.limits.max_stream_bytes {
            Err(FrameError::StreamTooLarge(self.limits.max_stream_bytes))
        } else {
            Ok(())
        }
    }

    /// Validates a complete frame header and decides what to read next.
    fn start_frame(
        &mut self,
        kind_byte: u8,
        uncompressed_len: u32,
        wire_len: u32,
    ) -> Result<ReadState, FrameError> {
        let class = FrameKind::classify(kind_byte);
        if class == KindClass::Unknown {
            return Err(FrameError::UnknownKind(kind_byte));
        }
        let limit = self.limits.frame_cap();
        if wire_len > limit {
            return Err(FrameError::FrameTooLarge {
                kind: kind_byte,
                len: wire_len,
                limit,
            });
        }
        let uncompressed_limit = self.limits.uncompressed_cap();
        if uncompressed_len > uncompressed_limit {
            return Err(FrameError::UncompressedTooLarge {
                kind: kind_byte,
                len: uncompressed_len,
                limit: uncompressed_limit,
            });
        }
        self.count_bytes(FRAME_HEADER_LEN as u64 + u64::from(wire_len))?;
        let KindClass::Known(kind) = class else {
            return Ok(ReadState::Skipping {
                remaining: wire_len,
            });
        };
        if !kind.is_compressed() && uncompressed_len != wire_len {
            return Err(FrameError::LengthMismatch {
                kind,
                uncompressed: uncompressed_len,
                wire: wire_len,
            });
        }
        self.phase.expects(kind, self.flags)?;
        Ok(ReadState::Payload {
            kind,
            uncompressed_len,
            wire_len,
            buf: Vec::new(),
        })
    }

    fn build_frame(
        &self,
        kind: FrameKind,
        uncompressed_len: u32,
        payload: Vec<u8>,
    ) -> Result<Frame, FrameError> {
        let payload_error = |error| FrameError::Payload { kind, error };
        Ok(match kind {
            FrameKind::RouteHeader => Frame::RouteHeader(
                RouteHeader::decode(&payload, &self.limits).map_err(payload_error)?,
            ),
            FrameKind::CodeBundle => Frame::CodeBundle(Compressed {
                uncompressed_len,
                bytes: payload,
            }),
            FrameKind::InitialProps => Frame::InitialProps(payload),
            FrameKind::DeferredCode => Frame::DeferredCode(Compressed {
                uncompressed_len,
                bytes: payload,
            }),
            FrameKind::StreamDelta => Frame::StreamDelta(payload),
            FrameKind::GuestModule => {
                Frame::GuestModule(GuestModule::decode(&payload).map_err(payload_error)?)
            }
            FrameKind::GuestInput => {
                Frame::GuestInput(GuestInput::decode(&payload).map_err(payload_error)?)
            }
            FrameKind::FirstFrame => Frame::FirstFrame(Compressed {
                uncompressed_len,
                bytes: payload,
            }),
            FrameKind::Document => Frame::Document(Compressed {
                uncompressed_len,
                bytes: payload,
            }),
            FrameKind::Scene => Frame::Scene(Compressed {
                uncompressed_len,
                bytes: payload,
            }),
            FrameKind::GuestBytes => Frame::GuestBytes(Compressed {
                uncompressed_len,
                bytes: payload,
            }),
            FrameKind::ServerError => {
                Frame::ServerError(ServerError::decode(&payload).map_err(payload_error)?)
            }
        })
    }
}

enum Step {
    Frame(Frame),
    NeedInput,
    Continue,
}

/// Copies bytes from `input` into `buf[*filled..]`; true when `buf` is full.
fn fill(buf: &mut [u8], filled: &mut usize, input: &mut &[u8]) -> bool {
    let take = (buf.len() - *filled).min(input.len());
    buf[*filled..*filled + take].copy_from_slice(&input[..take]);
    *filled += take;
    *input = &input[take..];
    *filled == buf.len()
}

/// Writes a stream, checking frame order and sizes with the same rules the decoder applies.
///
/// Bytes can be taken out as they are produced ([`FrameEncoder::take_bytes`]) to flush each
/// frame as soon as it is ready, for example the code bundle while the props are still being
/// loaded.
#[derive(Clone, Debug)]
pub struct FrameEncoder {
    out: Vec<u8>,
    phase: StreamPhase,
    flags: StreamFlags,
}

impl FrameEncoder {
    /// Starts a stream with these flags; the stream header is the first bytes written.
    pub fn new(flags: StreamFlags) -> Self {
        let mut out = Vec::with_capacity(64);
        out.extend_from_slice(&MAGIC);
        out.push(PROTOCOL_MAJOR);
        out.push(flags.bits());
        Self {
            out,
            phase: StreamPhase::AwaitingRouteHeader,
            flags,
        }
    }

    /// Where the stream is in the frame order.
    pub fn phase(&self) -> StreamPhase {
        self.phase
    }

    /// Appends a frame, or refuses it (writing nothing) if it is out of order or too large.
    pub fn push(&mut self, frame: &Frame) -> Result<(), FrameError> {
        StreamFlags::from_bits(self.flags.bits())?;
        let next = self.phase.advance(frame, self.flags)?;
        let kind = frame.kind();
        let encoded;
        let (uncompressed_len, payload): (usize, &[u8]) = match frame {
            Frame::RouteHeader(header) => {
                encoded = header.encode();
                (encoded.len(), &encoded)
            }
            Frame::ServerError(error) => {
                encoded = error.encode();
                (encoded.len(), &encoded)
            }
            Frame::GuestModule(guest) => {
                encoded = guest.encode();
                (encoded.len(), &encoded)
            }
            Frame::GuestInput(input) => {
                encoded = input.encode();
                (encoded.len(), &encoded)
            }
            Frame::CodeBundle(c)
            | Frame::DeferredCode(c)
            | Frame::FirstFrame(c)
            | Frame::Document(c)
            | Frame::Scene(c)
            | Frame::GuestBytes(c) => (c.uncompressed_len as usize, &c.bytes),
            Frame::InitialProps(bytes) | Frame::StreamDelta(bytes) => (bytes.len(), bytes),
        };
        let too_large = |len: usize| u32::try_from(len).ok().filter(|l| *l <= MAX_FRAME_BYTES);
        let wire_len = too_large(payload.len()).ok_or(FrameError::FrameTooLarge {
            kind: kind.as_u8(),
            len: u32::try_from(payload.len()).unwrap_or(u32::MAX),
            limit: MAX_FRAME_BYTES,
        })?;
        let uncompressed_len =
            too_large(uncompressed_len).ok_or(FrameError::UncompressedTooLarge {
                kind: kind.as_u8(),
                len: u32::try_from(uncompressed_len).unwrap_or(u32::MAX),
                limit: MAX_FRAME_BYTES,
            })?;
        self.out.push(kind.as_u8());
        self.out.extend_from_slice(&uncompressed_len.to_le_bytes());
        self.out.extend_from_slice(&wire_len.to_le_bytes());
        self.out.extend_from_slice(payload);
        self.phase = next;
        Ok(())
    }

    /// Takes the bytes written so far (the encoder keeps going from there).
    pub fn take_bytes(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.out)
    }

    /// Ends the stream: fails if frames it needs are missing, else returns the bytes not yet
    /// taken.
    pub fn finish(self) -> Result<Vec<u8>, FrameError> {
        self.phase.finish()?;
        Ok(self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::CapabilityMask;
    use crate::hash::SymbolHash;
    use crate::payload::{CodeBundle, ManifestItem, ModuleManifest};

    fn route(bundled: bool) -> Frame {
        Frame::RouteHeader(RouteHeader {
            target: "/orders/{id}".into(),
            entry: None,
            capabilities: CapabilityMask::EMPTY,
            modules: vec![ModuleManifest {
                name: "orders".into(),
                items: vec![ManifestItem {
                    hash: SymbolHash::of(b"fn a() {}"),
                    bundled,
                }],
            }],
        })
    }

    fn code() -> Frame {
        Frame::CodeBundle(Compressed {
            uncompressed_len: 100,
            bytes: vec![9; 10],
        })
    }

    fn decode_all(bytes: &[u8], limits: FrameLimits) -> Result<Vec<Frame>, FrameError> {
        let mut dec = FrameDecoder::new(limits);
        let mut input = bytes;
        let mut frames = Vec::new();
        while let Some(frame) = dec.feed(&mut input)? {
            frames.push(frame);
        }
        dec.finish()?;
        Ok(frames)
    }

    #[test]
    fn stream_header_bytes() {
        let enc = FrameEncoder::new(StreamFlags::SYMBOL_SLICED | StreamFlags::LIVE_STREAM);
        let bytes = enc.take_bytes_for_test();
        assert_eq!(bytes, [b'R', b'W', b'E', b'B', 1, 0b101]);
    }

    impl FrameEncoder {
        fn take_bytes_for_test(mut self) -> Vec<u8> {
            self.take_bytes()
        }
    }

    #[test]
    fn frame_header_layout() {
        let mut enc = FrameEncoder::new(StreamFlags::NONE);
        enc.push(&route(true)).unwrap();
        enc.take_bytes();
        enc.push(&code()).unwrap();
        let bytes = enc.take_bytes();
        assert_eq!(bytes[0], 0x02);
        assert_eq!(&bytes[1..5], &100u32.to_le_bytes());
        assert_eq!(&bytes[5..9], &10u32.to_le_bytes());
        assert_eq!(&bytes[9..], &[9; 10]);
    }

    #[test]
    fn full_stream_round_trip() {
        let flags = StreamFlags::HAS_DEFERRED_CODE | StreamFlags::LIVE_STREAM;
        let frames = vec![
            route(true),
            code(),
            Frame::InitialProps(vec![1, 2, 3]),
            Frame::DeferredCode(Compressed {
                uncompressed_len: 3,
                bytes: vec![0; 2],
            }),
            Frame::StreamDelta(vec![]),
            Frame::ServerError(ServerError {
                status: 500,
                message: "boom".into(),
            }),
        ];
        let mut enc = FrameEncoder::new(flags);
        for f in &frames {
            enc.push(f).unwrap();
        }
        let bytes = enc.finish().unwrap();
        assert_eq!(decode_all(&bytes, FrameLimits::DEFAULT).unwrap(), frames);
    }

    #[test]
    fn order_rules() {
        use SequenceError::*;
        use StreamPhase::*;
        let none = StreamFlags::NONE;
        let props = Frame::InitialProps(vec![]);
        // Route header first.
        assert_eq!(
            AwaitingRouteHeader.advance(&props, none),
            Err(Unexpected {
                kind: FrameKind::InitialProps,
                phase: AwaitingRouteHeader
            })
        );
        // Announced code must come before props, unannounced code never.
        assert_eq!(
            AwaitingRouteHeader.advance(&route(true), none),
            Ok(AwaitingCode)
        );
        assert!(AwaitingCode.advance(&props, none).is_err());
        assert_eq!(
            AwaitingRouteHeader.advance(&route(false), none),
            Ok(AwaitingProps)
        );
        assert!(AwaitingProps.advance(&code(), none).is_err());
        // One route header, one bundle, one props.
        assert!(AwaitingProps.advance(&route(false), none).is_err());
        assert!(Tail.advance(&props, none).is_err());
        assert!(Tail.advance(&code(), none).is_err());
        // Optional frames need their flags.
        let delta = Frame::StreamDelta(vec![]);
        assert_eq!(
            Tail.advance(&delta, none),
            Err(NotFlagged(FrameKind::StreamDelta))
        );
        assert_eq!(Tail.advance(&delta, StreamFlags::LIVE_STREAM), Ok(Tail));
        // Code-only streams end after the code and refuse props.
        let code_only = StreamFlags::CODE_ONLY;
        assert_eq!(AwaitingCode.advance(&code(), code_only), Ok(Tail));
        assert_eq!(
            AwaitingRouteHeader.advance(&route(false), code_only),
            Ok(Tail)
        );
        assert!(Tail.advance(&props, code_only).is_err());
        // Nothing after an error.
        let error = Frame::ServerError(ServerError {
            status: 500,
            message: String::new(),
        });
        assert_eq!(AwaitingCode.advance(&error, none), Ok(Failed));
        assert!(Failed.advance(&error, none).is_err());
        // Endings.
        assert_eq!(AwaitingProps.finish(), Err(Truncated(AwaitingProps)));
        assert_eq!(Tail.finish(), Ok(()));
        assert_eq!(Failed.finish(), Ok(()));
    }

    #[test]
    fn encoder_refuses_out_of_order_without_writing() {
        let mut enc = FrameEncoder::new(StreamFlags::NONE);
        let before = enc.out.len();
        assert!(enc.push(&Frame::InitialProps(vec![1])).is_err());
        assert_eq!(enc.out.len(), before);
        enc.push(&route(false)).unwrap();
        assert!(matches!(
            enc.clone().finish(),
            Err(FrameError::Sequence(SequenceError::Truncated(
                StreamPhase::AwaitingProps
            )))
        ));
    }

    fn header_then(kind: u8, uncompressed: u32, wire: u32) -> Vec<u8> {
        let mut bytes = FrameEncoder::new(StreamFlags::NONE).take_bytes_for_test();
        bytes.push(kind);
        bytes.extend_from_slice(&uncompressed.to_le_bytes());
        bytes.extend_from_slice(&wire.to_le_bytes());
        bytes
    }

    #[test]
    fn decoder_rejects_bad_headers_before_reading_payloads() {
        let limits = FrameLimits::DEFAULT;
        assert_eq!(
            decode_all(b"RWEX\x01\x00", limits),
            Err(FrameError::BadMagic)
        );
        assert_eq!(
            decode_all(b"RWEB\x02\x00", limits),
            Err(FrameError::UnsupportedVersion(2))
        );
        assert_eq!(
            decode_all(b"RWEB\x01\x40", limits),
            Err(FrameError::ReservedFlags(0x40))
        );
        assert_eq!(
            decode_all(&header_then(0x06, 0, 0), limits),
            Err(FrameError::UnknownKind(0x06))
        );
        assert_eq!(
            decode_all(&header_then(0x80, 0, 0), limits),
            Err(FrameError::UnknownKind(0x80))
        );
        // A huge declared length fails at the header, with no payload bytes present.
        assert_eq!(
            decode_all(&header_then(0x01, u32::MAX, u32::MAX), limits),
            Err(FrameError::FrameTooLarge {
                kind: 1,
                len: u32::MAX,
                limit: MAX_FRAME_BYTES
            })
        );
        let small = limits.with_max_frame_bytes(8);
        assert!(matches!(
            decode_all(&header_then(0x01, 9, 9), small),
            Err(FrameError::FrameTooLarge { limit: 8, .. })
        ));
        assert!(matches!(
            decode_all(&header_then(0x01, 3, 4), limits),
            Err(FrameError::LengthMismatch { .. })
        ));
        assert!(matches!(
            decode_all(&header_then(0x02, MAX_FRAME_BYTES + 1, 4), limits),
            Err(FrameError::UncompressedTooLarge { .. })
        ));
        // Order is checked on the header too.
        assert!(matches!(
            decode_all(&header_then(0x03, 1_000_000, 1_000_000), limits),
            Err(FrameError::Sequence(SequenceError::Unexpected { .. }))
        ));
        let tiny_stream = limits.with_max_stream_bytes(100);
        assert_eq!(
            decode_all(&header_then(0x01, 200, 200), tiny_stream),
            Err(FrameError::StreamTooLarge(100))
        );
    }

    #[test]
    fn ignorable_kinds_are_skipped() {
        let mut enc = FrameEncoder::new(StreamFlags::NONE);
        enc.push(&route(false)).unwrap();
        let mut bytes = enc.take_bytes();
        bytes.push(0x7E);
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(b"xyz");
        bytes.extend(
            {
                let mut e = FrameEncoder {
                    out: Vec::new(),
                    phase: StreamPhase::AwaitingProps,
                    flags: StreamFlags::NONE,
                };
                e.push(&Frame::InitialProps(vec![7])).unwrap();
                e
            }
            .finish()
            .unwrap(),
        );
        let frames = decode_all(&bytes, FrameLimits::DEFAULT).unwrap();
        assert_eq!(frames, [route(false), Frame::InitialProps(vec![7])]);
    }

    fn module() -> Frame {
        Frame::GuestModule(GuestModule {
            module: [9; 32],
            size: 100,
            contract: 1,
            level: 2,
            bytes: GuestBytes::Address,
        })
    }

    /// The announcement of a module whose bytes follow in the stream.
    fn module_with_bytes() -> Frame {
        Frame::GuestModule(GuestModule {
            module: [9; 32],
            size: 100,
            contract: 1,
            level: 2,
            bytes: GuestBytes::Stream,
        })
    }

    fn guest_bytes() -> Frame {
        Frame::GuestBytes(Compressed {
            uncompressed_len: 100,
            bytes: vec![6; 30],
        })
    }

    fn input() -> Frame {
        Frame::GuestInput(GuestInput { input: vec![1, 2] })
    }

    fn stream(flags: StreamFlags, frames: &[Frame]) -> Result<Vec<u8>, FrameError> {
        let mut enc = FrameEncoder::new(flags);
        for f in frames {
            enc.push(f)?;
        }
        enc.finish()
    }

    #[test]
    fn a_guest_module_comes_first_and_its_input_right_before_the_props() {
        let props = Frame::InitialProps(vec![7]);
        let code = Frame::CodeBundle(Compressed {
            uncompressed_len: 0,
            bytes: Vec::new(),
        });
        for frames in [
            vec![module(), route(false), input(), props.clone()],
            vec![module(), route(true), code.clone(), input(), props.clone()],
            // A module whose input the server could not make: the props follow at once.
            vec![module(), route(false), props.clone()],
            vec![module(), route(true), code.clone(), props.clone()],
        ] {
            let with = stream(StreamFlags::NONE, &frames).unwrap();
            assert_eq!(decode_all(&with, FrameLimits::DEFAULT).unwrap(), frames);
            // Without the two frames, the stream is the one a server without a module sends:
            // a reader that skips the extensions reads the same frames from both.
            let plain: Vec<Frame> = frames
                .iter()
                .filter(|f| !matches!(f, Frame::GuestModule(_) | Frame::GuestInput(_)))
                .cloned()
                .collect();
            let plain = stream(StreamFlags::NONE, &plain).unwrap();
            let mut stripped = with[..STREAM_HEADER_LEN].to_vec();
            let mut at = STREAM_HEADER_LEN;
            while at < with.len() {
                let len = u32::from_le_bytes(with[at + 5..at + 9].try_into().unwrap()) as usize;
                let end = at + FRAME_HEADER_LEN + len;
                if !matches!(with[at], 0x40 | 0x41) {
                    stripped.extend_from_slice(&with[at..end]);
                }
                at = end;
            }
            assert_eq!(stripped, plain);
        }
        assert_eq!(with_first_byte(module()), 0x40);
        assert_eq!(with_first_byte(input()), 0x41);
        assert_eq!(
            FrameKind::classify(0x40),
            KindClass::Known(FrameKind::GuestModule)
        );
        assert_eq!(
            FrameKind::classify(0x41),
            KindClass::Known(FrameKind::GuestInput)
        );

        let refused = |flags, frames: &[Frame]| stream(flags, frames).is_err();
        // Only first, only once, never in a code-only stream.
        assert!(refused(
            StreamFlags::NONE,
            &[route(false), module(), props.clone()]
        ));
        assert!(refused(
            StreamFlags::NONE,
            &[module(), module(), route(false), props.clone()]
        ));
        assert!(refused(
            StreamFlags::CODE_ONLY,
            &[module(), route(true), code.clone()]
        ));
        // The input only after a module, only right before the props, only once.
        assert!(refused(
            StreamFlags::NONE,
            &[route(false), input(), props.clone()]
        ));
        assert!(refused(
            StreamFlags::NONE,
            &[module(), input(), route(false), props.clone()]
        ));
        assert!(refused(
            StreamFlags::NONE,
            &[module(), route(true), input(), code.clone()]
        ));
        assert!(refused(
            StreamFlags::NONE,
            &[module(), route(false), input(), input(), props.clone()]
        ));
        assert!(refused(
            StreamFlags::NONE,
            &[module(), route(false), props.clone(), input()]
        ));
        // A stream that ends before the props is truncated.
        assert!(refused(
            StreamFlags::NONE,
            &[module(), route(false), input()]
        ));
        assert!(refused(StreamFlags::NONE, &[module()]));
    }

    fn first_frame() -> Frame {
        Frame::FirstFrame(Compressed {
            uncompressed_len: 40,
            bytes: vec![5; 12],
        })
    }

    /// `with`'s bytes without the frames whose kind byte is in `kinds`: what a decoder that
    /// skips those kinds reads.
    fn strip(with: &[u8], kinds: &[u8]) -> Vec<u8> {
        let mut stripped = with[..STREAM_HEADER_LEN].to_vec();
        let mut at = STREAM_HEADER_LEN;
        while at < with.len() {
            let len = u32::from_le_bytes(with[at + 5..at + 9].try_into().unwrap()) as usize;
            let end = at + FRAME_HEADER_LEN + len;
            if !kinds.contains(&with[at]) {
                stripped.extend_from_slice(&with[at..end]);
            }
            at = end;
        }
        stripped
    }

    #[test]
    fn a_first_frame_comes_before_the_guest_input_or_the_props() {
        let props = Frame::InitialProps(vec![7]);
        let code = Frame::CodeBundle(Compressed {
            uncompressed_len: 0,
            bytes: Vec::new(),
        });
        for frames in [
            vec![
                module(),
                route(false),
                first_frame(),
                input(),
                props.clone(),
            ],
            vec![
                module(),
                route(true),
                code.clone(),
                first_frame(),
                input(),
                props.clone(),
            ],
            // A module the server could make no input for.
            vec![module(), route(false), first_frame(), props.clone()],
            // No module: a plain stream may carry it too.
            vec![route(false), first_frame(), props.clone()],
            vec![route(true), code.clone(), first_frame(), props.clone()],
        ] {
            let with = stream(StreamFlags::NONE, &frames).unwrap();
            assert_eq!(decode_all(&with, FrameLimits::DEFAULT).unwrap(), frames);
            // A decoder that predates it skips it and reads the rest as before.
            let plain: Vec<Frame> = frames
                .iter()
                .filter(|f| !matches!(f, Frame::FirstFrame(_)))
                .cloned()
                .collect();
            let plain = stream(StreamFlags::NONE, &plain).unwrap();
            assert_eq!(strip(&with, &[0x42]), plain);
            // And one that knows none of the extensions reads the stream without them.
            let bare: Vec<Frame> = frames
                .iter()
                .filter(|f| {
                    !matches!(
                        f,
                        Frame::FirstFrame(_) | Frame::GuestModule(_) | Frame::GuestInput(_)
                    )
                })
                .cloned()
                .collect();
            let bare = stream(StreamFlags::NONE, &bare).unwrap();
            assert_eq!(strip(&with, &[0x40, 0x41, 0x42]), bare);
        }
        assert_eq!(
            FrameKind::classify(0x42),
            KindClass::Known(FrameKind::FirstFrame)
        );
        assert!(FrameKind::FirstFrame.is_compressed());

        let refused = |flags, frames: &[Frame]| stream(flags, frames).is_err();
        // Never before the code, never after the input or the props, never twice.
        assert!(refused(
            StreamFlags::NONE,
            &[first_frame(), route(false), props.clone()]
        ));
        assert!(refused(
            StreamFlags::NONE,
            &[route(true), first_frame(), code.clone(), props.clone()]
        ));
        assert!(refused(
            StreamFlags::NONE,
            &[
                module(),
                route(false),
                input(),
                first_frame(),
                props.clone()
            ]
        ));
        assert!(refused(
            StreamFlags::NONE,
            &[route(false), props.clone(), first_frame()]
        ));
        assert!(refused(
            StreamFlags::NONE,
            &[route(false), first_frame(), first_frame(), props.clone()]
        ));
        assert!(refused(
            StreamFlags::NONE,
            &[
                module(),
                route(false),
                first_frame(),
                first_frame(),
                props.clone()
            ]
        ));
        // Never in a code-only stream, and the props still have to come.
        assert!(refused(
            StreamFlags::CODE_ONLY,
            &[route(true), code.clone(), first_frame()]
        ));
        assert!(refused(StreamFlags::NONE, &[route(false), first_frame()]));
    }

    #[test]
    fn a_frame_only_stream_is_the_route_header_and_at_most_the_first_frame() {
        let only = StreamFlags::FRAME_ONLY;
        for frames in [
            vec![route(false), first_frame()],
            // The page has no first frame.
            vec![route(false)],
            // Its loader failed.
            vec![
                route(false),
                Frame::ServerError(ServerError {
                    status: 500,
                    message: "boom".into(),
                }),
            ],
        ] {
            let bytes = stream(only, &frames).unwrap();
            assert_eq!(bytes[5], 0b1_0000);
            assert_eq!(decode_all(&bytes, FrameLimits::DEFAULT).unwrap(), frames);
        }
        let refused = |frames: &[Frame]| stream(only, frames).is_err();
        let code = Frame::CodeBundle(Compressed {
            uncompressed_len: 0,
            bytes: Vec::new(),
        });
        // No code, no module, no input, no props.
        assert_eq!(
            stream(only, &[route(true), code.clone()]),
            Err(FrameError::Sequence(SequenceError::CodeInFrameOnly))
        );
        assert!(refused(&[module(), route(false), first_frame()]));
        assert!(refused(&[route(false), input(), first_frame()]));
        assert!(refused(&[route(false), Frame::InitialProps(vec![1])]));
        assert!(refused(&[
            route(false),
            first_frame(),
            Frame::InitialProps(vec![1])
        ]));
        assert!(refused(&[route(false), first_frame(), first_frame()]));
        // Not both code-only and frame-only, on either side.
        let both = StreamFlags::CODE_ONLY | StreamFlags::FRAME_ONLY;
        assert_eq!(
            stream(both, &[route(false)]),
            Err(FrameError::ConflictingFlags(0b1_1000))
        );
        assert_eq!(
            StreamFlags::from_bits(0b1_1000),
            Err(FrameError::ConflictingFlags(0b1_1000))
        );
        assert_eq!(
            decode_all(b"RWEB\x01\x18", FrameLimits::DEFAULT),
            Err(FrameError::ConflictingFlags(0b1_1000))
        );
        // Bit 6 is still reserved.
        assert_eq!(
            StreamFlags::from_bits(0b100_0000),
            Err(FrameError::ReservedFlags(0b100_0000))
        );
    }

    fn document() -> Frame {
        Frame::Document(Compressed {
            uncompressed_len: 30,
            bytes: vec![3; 9],
        })
    }

    fn scene() -> Frame {
        Frame::Scene(Compressed {
            uncompressed_len: 20,
            bytes: vec![4; 7],
        })
    }

    #[test]
    fn a_page_data_stream_is_the_route_header_and_the_page_s_data() {
        let data = StreamFlags::PAGE_DATA;
        for frames in [
            vec![route(false), document()],
            vec![route(false), scene()],
            // The loader failed after all.
            vec![
                route(false),
                Frame::ServerError(ServerError {
                    status: 404,
                    message: "no such order".into(),
                }),
            ],
        ] {
            let bytes = stream(data, &frames).unwrap();
            assert_eq!(bytes[5], 0b10_0000);
            assert_eq!(decode_all(&bytes, FrameLimits::DEFAULT).unwrap(), frames);
        }
        assert_eq!(with_kind_byte(document(), data), 0x43);
        assert_eq!(with_kind_byte(scene(), data), 0x44);
        assert!(FrameKind::Document.is_compressed() && FrameKind::Scene.is_compressed());
        assert_eq!(
            FrameKind::classify(0x43),
            KindClass::Known(FrameKind::Document)
        );
        assert_eq!(
            FrameKind::classify(0x44),
            KindClass::Known(FrameKind::Scene)
        );

        let refused = |frames: &[Frame]| stream(data, frames).is_err();
        let code = Frame::CodeBundle(Compressed {
            uncompressed_len: 0,
            bytes: Vec::new(),
        });
        // No code, no module, no input, no props, no first frame, and the data must come.
        assert_eq!(
            stream(data, &[route(true), code.clone()]),
            Err(FrameError::Sequence(SequenceError::CodeInPageData))
        );
        assert!(refused(&[module(), route(false), document()]));
        assert!(refused(&[route(false), input(), document()]));
        assert!(refused(&[route(false), Frame::InitialProps(vec![1])]));
        assert!(refused(&[route(false), first_frame()]));
        assert!(refused(&[route(false), document(), document()]));
        assert!(refused(&[route(false), document(), scene()]));
        assert!(refused(&[
            route(false),
            document(),
            Frame::InitialProps(vec![1])
        ]));
        assert!(refused(&[document(), route(false)]));
        assert_eq!(
            stream(data, &[route(false)]),
            Err(FrameError::Sequence(SequenceError::Truncated(
                StreamPhase::AwaitingData
            )))
        );
        // At most one of code-only, frame-only and page-data, on either side.
        for other in [StreamFlags::CODE_ONLY, StreamFlags::FRAME_ONLY] {
            let both = (data | other).bits();
            assert_eq!(
                StreamFlags::from_bits(both),
                Err(FrameError::ConflictingFlags(both))
            );
            assert_eq!(
                decode_all(&[b'R', b'W', b'E', b'B', 1, both], FrameLimits::DEFAULT),
                Err(FrameError::ConflictingFlags(both))
            );
        }
        // The data frames belong to page-data and frame-only streams only.
        assert!(stream(StreamFlags::NONE, &[route(false), document()]).is_err());
        assert!(
            stream(
                StreamFlags::NONE,
                &[route(false), Frame::InitialProps(vec![1]), scene()]
            )
            .is_err()
        );
    }

    #[test]
    fn a_frame_only_stream_answers_a_document_or_scene_page_with_its_data() {
        let only = StreamFlags::FRAME_ONLY;
        for frames in [vec![route(false), document()], vec![route(false), scene()]] {
            let bytes = stream(only, &frames).unwrap();
            assert_eq!(decode_all(&bytes, FrameLimits::DEFAULT).unwrap(), frames);
            // A decoder that predates the data frames skips them: the stream it reads is a
            // frame-only stream of a page with no first frame.
            assert_eq!(
                strip(&bytes, &[0x43, 0x44]),
                stream(only, &[route(false)]).unwrap()
            );
        }
        let refused = |frames: &[Frame]| stream(only, frames).is_err();
        assert!(refused(&[route(false), first_frame(), document()]));
        assert!(refused(&[route(false), document(), first_frame()]));
        assert!(refused(&[route(false), scene(), scene()]));
    }

    fn with_kind_byte(frame: Frame, flags: StreamFlags) -> u8 {
        let mut enc = FrameEncoder::new(flags);
        enc.push(&route(false)).unwrap();
        enc.take_bytes();
        enc.push(&frame).unwrap();
        enc.take_bytes()[0]
    }

    fn with_first_byte(frame: Frame) -> u8 {
        let mut enc = FrameEncoder::new(StreamFlags::NONE);
        enc.phase = match frame {
            Frame::GuestInput(_) => StreamPhase::AwaitingGuestInput(GuestBytes::Address),
            _ => StreamPhase::AwaitingRouteHeader,
        };
        enc.push(&frame).unwrap();
        enc.take_bytes()[STREAM_HEADER_LEN]
    }

    #[test]
    fn a_module_s_bytes_come_last_and_only_when_its_announcement_says_they_follow() {
        let props = Frame::InitialProps(vec![7]);
        let code = Frame::CodeBundle(Compressed {
            uncompressed_len: 0,
            bytes: Vec::new(),
        });
        for frames in [
            vec![
                module_with_bytes(),
                route(false),
                first_frame(),
                input(),
                props.clone(),
                guest_bytes(),
            ],
            vec![
                module_with_bytes(),
                route(true),
                code.clone(),
                first_frame(),
                input(),
                props.clone(),
                guest_bytes(),
            ],
            // No first frame, no input: the bytes still come last.
            vec![
                module_with_bytes(),
                route(false),
                props.clone(),
                guest_bytes(),
            ],
        ] {
            let with = stream(StreamFlags::NONE, &frames).unwrap();
            assert_eq!(decode_all(&with, FrameLimits::DEFAULT).unwrap(), frames);
            // A decoder that predates the frame skips it, and reads the announcement (its
            // flags are bytes after the fields it knows) and the rest as they were.
            let plain: Vec<Frame> = frames
                .iter()
                .filter(|f| !matches!(f, Frame::GuestBytes(_)))
                .map(|f| match f {
                    Frame::GuestModule(_) => module(),
                    f => f.clone(),
                })
                .collect();
            let plain = stream(StreamFlags::NONE, &plain).unwrap();
            let stripped = strip(&with, &[0x45]);
            assert_eq!(stripped.len(), plain.len() + 4, "the announcement's flags");
            assert_eq!(strip(&stripped, &[0x40]), strip(&plain, &[0x40]));
            // And the bytes frame is the stream's last.
            let last = with.len() - FRAME_HEADER_LEN - 30;
            assert_eq!(with[last], 0x45);
        }
        assert_eq!(
            FrameKind::classify(0x45),
            KindClass::Known(FrameKind::GuestBytes)
        );
        assert!(FrameKind::GuestBytes.is_compressed());

        let refused = |flags, frames: &[Frame]| stream(flags, frames).is_err();
        // Promised and not sent: truncated.
        assert_eq!(
            stream(
                StreamFlags::NONE,
                &[module_with_bytes(), route(false), input(), props.clone()]
            ),
            Err(FrameError::Sequence(SequenceError::Truncated(
                StreamPhase::AwaitingGuestBytes
            )))
        );
        // Not promised, not before the props, not twice, nothing after them but an error.
        assert!(refused(
            StreamFlags::NONE,
            &[
                module(),
                route(false),
                input(),
                props.clone(),
                guest_bytes()
            ]
        ));
        assert!(refused(
            StreamFlags::NONE,
            &[route(false), props.clone(), guest_bytes()]
        ));
        assert!(refused(
            StreamFlags::NONE,
            &[
                module_with_bytes(),
                route(false),
                guest_bytes(),
                props.clone()
            ]
        ));
        assert!(refused(
            StreamFlags::NONE,
            &[
                module_with_bytes(),
                route(false),
                input(),
                guest_bytes(),
                props.clone()
            ]
        ));
        assert!(refused(
            StreamFlags::NONE,
            &[
                module_with_bytes(),
                route(false),
                props.clone(),
                guest_bytes(),
                guest_bytes()
            ]
        ));
        assert!(refused(
            StreamFlags::LIVE_STREAM,
            &[
                module_with_bytes(),
                route(false),
                props.clone(),
                Frame::StreamDelta(vec![]),
                guest_bytes()
            ]
        ));
        let failed = stream(
            StreamFlags::NONE,
            &[
                module_with_bytes(),
                route(false),
                props.clone(),
                Frame::ServerError(ServerError {
                    status: 500,
                    message: String::new(),
                }),
            ],
        );
        assert!(failed.is_ok());
        // Never in a code-only, frame-only or page-data stream (they announce no module).
        for flags in [
            StreamFlags::CODE_ONLY,
            StreamFlags::FRAME_ONLY,
            StreamFlags::PAGE_DATA,
        ] {
            assert!(refused(flags, &[module_with_bytes(), route(false)]));
            assert!(refused(flags, &[route(false), guest_bytes()]));
        }
        assert!(refused(
            StreamFlags::FRAME_ONLY,
            &[route(false), first_frame(), guest_bytes()]
        ));
    }

    #[test]
    fn errors_are_sticky_and_truncation_is_reported() {
        let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
        let mut input: &[u8] = b"XXXXXX";
        assert_eq!(dec.feed(&mut input), Err(FrameError::BadMagic));
        let mut more: &[u8] = b"RWEB\x01\x00";
        assert_eq!(dec.feed(&mut more), Err(FrameError::BadMagic));
        assert_eq!(dec.finish(), Err(FrameError::BadMagic));

        let mut enc = FrameEncoder::new(StreamFlags::NONE);
        enc.push(&route(false)).unwrap();
        enc.push(&Frame::InitialProps(vec![1, 2, 3])).unwrap();
        let bytes = enc.finish().unwrap();
        for cut in 0..bytes.len() {
            assert!(
                decode_all(&bytes[..cut], FrameLimits::DEFAULT).is_err(),
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn route_header_payload_errors_name_the_frame() {
        let mut bytes = header_then(0x01, 2, 2);
        bytes.extend_from_slice(&[0, 0]);
        assert_eq!(
            decode_all(&bytes, FrameLimits::DEFAULT),
            Err(FrameError::Payload {
                kind: FrameKind::RouteHeader,
                error: PayloadError::Truncated
            })
        );
    }

    #[test]
    fn bundle_inside_a_code_frame() {
        // The code frame carries compressed bytes; uncompressed it is a CodeBundle. This crate
        // does not compress: here the "compressed" bytes are the plain bundle.
        let bundle = CodeBundle {
            items: vec![crate::payload::BundleItem::new("fn a() {}")],
        };
        let plain = bundle.encode();
        let frame = Frame::CodeBundle(Compressed {
            uncompressed_len: plain.len() as u32,
            bytes: plain.clone(),
        });
        let mut enc = FrameEncoder::new(StreamFlags::CODE_ONLY);
        enc.push(&route(true)).unwrap();
        enc.push(&frame).unwrap();
        let frames = decode_all(&enc.finish().unwrap(), FrameLimits::DEFAULT).unwrap();
        let Frame::CodeBundle(c) = &frames[1] else {
            panic!("expected a code bundle")
        };
        let back = CodeBundle::decode(&c.bytes, &FrameLimits::DEFAULT).unwrap();
        let Frame::RouteHeader(h) = &frames[0] else {
            panic!("expected a route header")
        };
        h.check_bundle(&back).unwrap();
    }
}
