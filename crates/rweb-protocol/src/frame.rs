//! The streaming frame format (`application/x-rweb-frame`), protocol major 2.
//!
//! A stream is a 6-byte stream header followed by frames:
//!
//! ```text
//! stream header   [u8; 4] magic = "RWEB"
//!                 u8      protocol major = 2
//!                 u8      stream flags (StreamFlags; bits 0..3 and 6..7 must be 0)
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
//! [`FrameDecoder`], so a stream one writes the other reads. A stream with no flag is an
//! interactive page's:
//!
//! 1. `GUEST_MODULE` (`0x40`, [`GuestModule`]), at most once, first: the guest module that runs
//!    the page, announced before anything else so a client fetches and compiles it while the
//!    rest arrives.
//! 2. `ROUTE_HEADER` (`0x01`, [`RouteHeader`]), exactly once.
//! 3. `FIRST_FRAME_ZSTD` (`0x42`, [`Frame::FirstFrame`]), at most once: the bytes of a view
//!    snapshot batch (`docs/VIEW.md`) of the page's first render, zstd-compressed, so a client
//!    draws the page before its module runs.
//! 4. `GUEST_INPUT` (`0x41`, [`GuestInput`]), exactly once after a `GUEST_MODULE`, never
//!    without one: what the module starts the page with.
//! 5. `GUEST_BYTES_ZSTD` (`0x45`, [`Frame::GuestBytes`]), exactly once when the
//!    `GUEST_MODULE` frame says the module's bytes follow ([`GuestBytes::Stream`]), never
//!    otherwise, and last: the module's bytes, zstd-compressed, after everything the page
//!    shows first.
//!
//! A stream without a `GUEST_MODULE` is the route header and at most a first frame: the
//! server has no module for the page, and a client cannot run it. After that first frame, a
//! page whose logic stays on its server sends one more:
//!
//! 6. `SERVER_PAGE` (`0x46`, [`Frame::ServerPage`]), at most once, last, only after a first
//!    frame and never in a stream with a `GUEST_MODULE`: the page token and what the client
//!    needs to send the page's events to its server (`docs/PROTOCOL.md`, "Server-driven
//!    pages"). It is in the extension range, so a client that does not know it skips it and
//!    shows the first frame as a page without logic.
//!
//! `SERVER_ERROR` (`0x7F`, [`ServerError`]) may replace any frame and ends the stream: nothing
//! may follow it. A stream that ends before the frames its phase needs is truncated.
//!
//! # Frame-only streams
//!
//! A stream flagged [`StreamFlags::FRAME_ONLY`] (the answer to an `X-Rweb-Mode: frame`
//! request) holds the route header, then at most one `FIRST_FRAME_ZSTD`, and nothing else: no
//! guest module and no input. It may end right after the route header (the page has no first
//! frame). For a document or scene page, the frame is its `DOCUMENT_ZSTD`, `SCENE_ZSTD` or
//! `SCENE_DESC_ZSTD` instead of a first frame, or the first `CONTENT_ZSTD` of its content, with a
//! `CONTENT_END` after it when that is all of it.
//!
//! # Page-data streams
//!
//! A stream flagged [`StreamFlags::PAGE_DATA`] (a document or scene page) holds the route
//! header, then exactly one of:
//!
//! - `DOCUMENT_ZSTD` (`0x43`, [`Frame::Document`]): zstd-compressed postcard bytes of the
//!   page's `Document` (the SDK's value);
//! - `SCENE_ZSTD` (`0x44`, [`Frame::Scene`]): zstd-compressed postcard bytes of the page's
//!   `Scene3dDesc`;
//! - `SCENE_DESC_ZSTD` (`0x4D`, [`Frame::SceneDesc`]): the page's scene in the form any language
//!   can write (`docs/SCENE.md`), zstd-compressed. It is sent to a client that said it reads that
//!   form ([`asked_scene`](crate::http::asked_scene));
//! - `CONTENT_ZSTD` (`0x4A`, [`Frame::Content`]), any number of them, and then one `CONTENT_END`
//!   (`0x4C`, [`Frame::ContentEnd`]): a document page as view trees, a screen at a time. Each
//!   holds view snapshot batches, each after its length, zstd-compressed together: articles whose
//!   blocks follow those of the one before (`docs/PROTOCOL.md`, section 4.12). It is sent to a
//!   client that said it reads it ([`asked_level`](crate::http::asked_level)).
//!
//! Their payloads are opaque to this crate; they are versioned with the protocol. A stream is
//! at most one of frame-only and page-data.
//!
//! # Plain frames
//!
//! A client that asked for plain frames ([`Payloads::Plain`](crate::http::Payloads::Plain))
//! gets no compressed kind: `FIRST_FRAME` (`0x47`), `DOCUMENT` (`0x48`), `SCENE` (`0x49`),
//! `CONTENT` (`0x4B`) and `SCENE_DESC` (`0x4E`) carry what their compressed twins do as it is, in
//! the same places ([`FrameKind::plain`]), and a module's bytes stay at its address.
//!
//! # Unknown frame kinds
//!
//! Kinds `0x40..=0x7E` are reserved for optional extensions: a decoder that does not know one
//! skips its payload without buffering it (the size limits still apply) and the frame does not
//! affect the order above. Any other unknown kind (`0x00`, `0x02..=0x3F`, `0x80..=0xFF`) is an
//! error, since its meaning might change how the rest of the stream must be read. Changes that
//! a decoder must not misread bump the protocol major.
//!
//! # Retired numbers
//!
//! Protocol major 1 had page code in its streams. These numbers are retired with it, and never
//! given another meaning: kinds `0x02` (`CODE_BUNDLE_ZSTD`), `0x03` (`INITIAL_PROPS_POSTCARD`),
//! `0x04` (`DEFERRED_CODE_ZSTD`) and `0x05` (`STREAM_DELTA_POSTCARD`), which a decoder refuses
//! as unknown; stream flag bits 0 (`SYMBOL_SLICED`), 1 (`HAS_DEFERRED_CODE`), 2
//! (`LIVE_STREAM`) and 3 (`CODE_ONLY`), which it refuses as reserved.
//!
//! # Another major
//!
//! A decoder refuses a stream of another major at its header
//! ([`FrameError::UnsupportedVersion`]), before any frame, so a client never shows part of one.
//! [`VersionSkew::of`] says which side is out of date; a client shows that and nothing else. A
//! client of major 1 refuses a major 2 stream the same way.

use core::fmt;

use crate::payload::{
    GuestBytes, GuestInput, GuestModule, PayloadError, RouteHeader, ServerError, ServerPage,
};

/// The first four bytes of every stream.
pub const MAGIC: [u8; 4] = *b"RWEB";
/// The protocol major version this crate reads and writes.
pub const PROTOCOL_MAJOR: u8 = 2;
/// Length of the stream header.
pub const STREAM_HEADER_LEN: usize = 6;
/// Length of every frame header.
pub const FRAME_HEADER_LEN: usize = 9;
/// Largest payload length, wire or uncompressed, the protocol allows (16 MiB).
pub const MAX_FRAME_BYTES: u32 = 16 * 1024 * 1024;

/// Which side is out of date when a stream's protocol major is not [`PROTOCOL_MAJOR`]: the one
/// outcome a client shows for [`FrameError::UnsupportedVersion`], in place of the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VersionSkew {
    /// The stream is of an older major: the site's server is older than this client.
    SiteOutOfDate,
    /// The stream is of a newer major: this client is older than the site's server.
    ClientOutOfDate,
}

impl VersionSkew {
    /// The skew of a stream of protocol major `major`; `None` for this crate's own.
    pub const fn of(major: u8) -> Option<Self> {
        if major < PROTOCOL_MAJOR {
            Some(Self::SiteOutOfDate)
        } else if major > PROTOCOL_MAJOR {
            Some(Self::ClientOutOfDate)
        } else {
            None
        }
    }

    /// What a client tells its reader.
    pub const fn message(self) -> &'static str {
        match self {
            Self::SiteOutOfDate => {
                "This site is out of date: its server speaks an older version of the rweb protocol than this browser."
            }
            Self::ClientOutOfDate => {
                "This browser is out of date: the site speaks a newer version of the rweb protocol. Update the browser to open it."
            }
        }
    }
}

impl fmt::Display for VersionSkew {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

/// The stream flags byte.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct StreamFlags(u8);

impl StreamFlags {
    /// Bit 4: the stream carries the route header and the page's first frame only (a `frame`
    /// mode request): no guest module, no input.
    pub const FRAME_ONLY: Self = Self(1 << 4);
    /// Bit 5: the stream carries the route header and the page's data only (a document page's
    /// `DOCUMENT_ZSTD` or content, or a scene page's `SCENE_ZSTD` or `SCENE_DESC_ZSTD`).
    pub const PAGE_DATA: Self = Self(1 << 5);
    /// No flags.
    pub const NONE: Self = Self(0);

    /// Bits 0 to 3 are retired (see the module documentation); 6 and 7 are reserved.
    const KNOWN: u8 = 0b11_0000;

    /// Reads the flags byte, refusing retired and reserved bits and flags that exclude each
    /// other (at most one of frame-only and page-data).
    pub const fn from_bits(bits: u8) -> Result<Self, FrameError> {
        let exclusive = bits & (Self::FRAME_ONLY.0 | Self::PAGE_DATA.0);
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

/// The kind of a frame. The numbers are the protocol; `0x02` to `0x05` are retired.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FrameKind {
    /// `0x01`: the route header ([`RouteHeader`]).
    RouteHeader = 0x01,
    /// `0x40`: the guest module that runs the page ([`GuestModule`]).
    GuestModule = 0x40,
    /// `0x41`: the announced guest module's input ([`GuestInput`]).
    GuestInput = 0x41,
    /// `0x42`: the page's first frame, rendered by the server: a zstd-compressed view snapshot
    /// batch.
    FirstFrame = 0x42,
    /// `0x43`: a document page's data: zstd-compressed postcard bytes of its `Document`.
    Document = 0x43,
    /// `0x44`: a 3D scene page's data: zstd-compressed postcard bytes of its `Scene3dDesc`.
    Scene = 0x44,
    /// `0x45`: the bytes of the guest module the stream announced, zstd-compressed, last.
    GuestBytes = 0x45,
    /// `0x46`: the page's logic stays on its server: its token ([`ServerPage`]), last.
    ServerPage = 0x46,
    /// `0x47`: what a [`FrameKind::FirstFrame`] carries, not compressed.
    FirstFramePlain = 0x47,
    /// `0x48`: what a [`FrameKind::Document`] carries, not compressed.
    DocumentPlain = 0x48,
    /// `0x49`: what a [`FrameKind::Scene`] carries, not compressed.
    ScenePlain = 0x49,
    /// `0x4A`: some of a document page's content: zstd-compressed view snapshots.
    Content = 0x4A,
    /// `0x4B`: what a [`FrameKind::Content`] carries, not compressed.
    ContentPlain = 0x4B,
    /// `0x4C`: the content frames before it are all of the page. It carries nothing.
    ContentEnd = 0x4C,
    /// `0x4D`: a 3D scene page's scene, in the form `docs/SCENE.md` describes, zstd-compressed.
    SceneDesc = 0x4D,
    /// `0x4E`: what a [`FrameKind::SceneDesc`] carries, not compressed.
    SceneDescPlain = 0x4E,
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
    /// Any other unknown kind, the retired ones included: an error.
    Unknown,
}

impl FrameKind {
    /// Every known kind.
    pub const ALL: [FrameKind; 17] = [
        Self::RouteHeader,
        Self::GuestModule,
        Self::GuestInput,
        Self::FirstFrame,
        Self::Document,
        Self::Scene,
        Self::GuestBytes,
        Self::ServerPage,
        Self::FirstFramePlain,
        Self::DocumentPlain,
        Self::ScenePlain,
        Self::Content,
        Self::ContentPlain,
        Self::ContentEnd,
        Self::SceneDesc,
        Self::SceneDescPlain,
        Self::ServerError,
    ];

    /// The kind bytes of protocol major 1 that major 2 retired: never known again.
    pub const RETIRED: [u8; 4] = [0x02, 0x03, 0x04, 0x05];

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
            Self::FirstFrame
                | Self::Document
                | Self::Scene
                | Self::GuestBytes
                | Self::Content
                | Self::SceneDesc
        )
    }

    /// The kind that carries what this compressed one does as it is, for a client that asked
    /// for plain frames ([`Payloads::Plain`](crate::http::Payloads::Plain)). A module's bytes
    /// have none: such a client fetches them from their address.
    pub const fn plain(self) -> Option<Self> {
        match self {
            Self::FirstFrame => Some(Self::FirstFramePlain),
            Self::Document => Some(Self::DocumentPlain),
            Self::Scene => Some(Self::ScenePlain),
            Self::Content => Some(Self::ContentPlain),
            Self::SceneDesc => Some(Self::SceneDescPlain),
            _ => None,
        }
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
    /// `GUEST_MODULE`: the guest module that runs the page.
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
    /// `SERVER_PAGE`: the page's logic stays on its server.
    ServerPage(ServerPage),
    /// `FIRST_FRAME`: the page's first frame, a view snapshot batch as it is.
    FirstFramePlain(Vec<u8>),
    /// `DOCUMENT`: a document page's data as it is.
    DocumentPlain(Vec<u8>),
    /// `SCENE`: a scene page's data as it is.
    ScenePlain(Vec<u8>),
    /// `CONTENT_ZSTD`: some of a document page's content, compressed view snapshots.
    Content(Compressed),
    /// `CONTENT`: some of a document page's content, view snapshots as they are.
    ContentPlain(Vec<u8>),
    /// `CONTENT_END`: the content frames before it are all of the page.
    ContentEnd,
    /// `SCENE_DESC_ZSTD`: a scene page's scene in the form any language can write, compressed.
    SceneDesc(Compressed),
    /// `SCENE_DESC`: a scene page's scene in that form, as it is.
    SceneDescPlain(Vec<u8>),
    /// `SERVER_ERROR`.
    ServerError(ServerError),
}

impl Frame {
    /// The frame's kind.
    pub fn kind(&self) -> FrameKind {
        match self {
            Self::RouteHeader(_) => FrameKind::RouteHeader,
            Self::GuestModule(_) => FrameKind::GuestModule,
            Self::GuestInput(_) => FrameKind::GuestInput,
            Self::FirstFrame(_) => FrameKind::FirstFrame,
            Self::Document(_) => FrameKind::Document,
            Self::Scene(_) => FrameKind::Scene,
            Self::GuestBytes(_) => FrameKind::GuestBytes,
            Self::ServerPage(_) => FrameKind::ServerPage,
            Self::FirstFramePlain(_) => FrameKind::FirstFramePlain,
            Self::DocumentPlain(_) => FrameKind::DocumentPlain,
            Self::ScenePlain(_) => FrameKind::ScenePlain,
            Self::Content(_) => FrameKind::Content,
            Self::ContentPlain(_) => FrameKind::ContentPlain,
            Self::ContentEnd => FrameKind::ContentEnd,
            Self::SceneDesc(_) => FrameKind::SceneDesc,
            Self::SceneDescPlain(_) => FrameKind::SceneDescPlain,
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
    /// Longest name in a route header (its target).
    pub max_name_bytes: u32,
}

impl FrameLimits {
    /// 16 MiB frames, 64 MiB streams, 4 KiB names.
    pub const DEFAULT: Self = Self {
        max_frame_bytes: MAX_FRAME_BYTES,
        max_uncompressed_bytes: MAX_FRAME_BYTES,
        max_stream_bytes: 64 * 1024 * 1024,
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
    /// Nothing read yet: the route header (or, first, a guest module) comes next.
    AwaitingRouteHeader,
    /// A `GUEST_MODULE` came first: the route header comes next. Each guest phase carries
    /// where the announcement said the module's bytes are.
    AwaitingGuestHeader(GuestBytes),
    /// A guest stream's route header arrived: its first frame or its `GUEST_INPUT` comes next.
    AwaitingGuestInput(GuestBytes),
    /// A guest stream's first frame arrived: its `GUEST_INPUT` comes next.
    GuestFramed(GuestBytes),
    /// A guest stream whose announcement said the module's bytes follow sent its input: the
    /// `GUEST_BYTES_ZSTD` comes next, and last.
    AwaitingGuestBytes,
    /// The route header of a stream with no guest module arrived: at most its first frame
    /// comes next, or the stream ends.
    Unannounced,
    /// A stream with no guest module sent its first frame: its `SERVER_PAGE` may come next,
    /// or the stream ends.
    Framed,
    /// A frame-only stream's route header arrived: its first frame (or, for a document or
    /// scene page, its data) comes next, or the stream ends.
    AwaitingFrame,
    /// A page-data stream's route header arrived: the page's data comes next.
    AwaitingData,
    /// A page-data stream sent content of its page: more of it comes next, or the
    /// `CONTENT_END` that says it is all.
    Growing,
    /// A frame-only stream sent the first content of its page: a `CONTENT_END` comes next when
    /// that is all of it, or the stream ends.
    Begun,
    /// Everything the stream carries has arrived; only ignorable frames may follow.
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
    /// The stream ended in this phase, before the frames it needs.
    Truncated(StreamPhase),
}

impl fmt::Display for SequenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unexpected { kind, phase } => {
                write!(f, "{kind:?} frame not allowed while {phase:?}")
            }
            Self::Truncated(phase) => write!(f, "stream ended while {phase:?}"),
        }
    }
}

impl std::error::Error for SequenceError {}

impl StreamPhase {
    /// Whether a frame of `kind` may come next. Its payload decides nothing that this check
    /// needs, so it runs on a frame header alone.
    pub fn expects(self, kind: FrameKind, flags: StreamFlags) -> Result<(), SequenceError> {
        let plain =
            !flags.contains(StreamFlags::FRAME_ONLY) && !flags.contains(StreamFlags::PAGE_DATA);
        let allowed = match (self, kind) {
            (Self::Failed, _) => false,
            (_, FrameKind::ServerError) => true,
            (Self::AwaitingRouteHeader | Self::AwaitingGuestHeader(_), FrameKind::RouteHeader) => {
                true
            }
            // Only a page a guest runs announces one: frame-only and page-data streams do not.
            (Self::AwaitingRouteHeader, FrameKind::GuestModule) => plain,
            (
                Self::AwaitingGuestInput(_) | Self::Unannounced | Self::AwaitingFrame,
                FrameKind::FirstFrame | FrameKind::FirstFramePlain,
            ) => true,
            (Self::AwaitingGuestInput(_) | Self::GuestFramed(_), FrameKind::GuestInput) => true,
            (Self::AwaitingGuestBytes, FrameKind::GuestBytes) => true,
            // Only after a first frame of a stream without a module (never frame-only or
            // page-data: those never reach `Framed`).
            (Self::Framed, FrameKind::ServerPage) => true,
            (
                Self::AwaitingFrame | Self::AwaitingData,
                FrameKind::Document
                | FrameKind::Scene
                | FrameKind::DocumentPlain
                | FrameKind::ScenePlain
                | FrameKind::SceneDesc
                | FrameKind::SceneDescPlain,
            ) => true,
            (
                Self::AwaitingFrame | Self::AwaitingData | Self::Growing,
                FrameKind::Content | FrameKind::ContentPlain,
            ) => true,
            (Self::Growing | Self::Begun, FrameKind::ContentEnd) => true,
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
        Ok(match (frame, self) {
            (Frame::ServerError(_), _) => Self::Failed,
            (Frame::GuestModule(g), _) => Self::AwaitingGuestHeader(g.bytes),
            (Frame::RouteHeader(_), Self::AwaitingGuestHeader(b)) => Self::AwaitingGuestInput(b),
            (Frame::RouteHeader(_), _) if flags.contains(StreamFlags::FRAME_ONLY) => {
                Self::AwaitingFrame
            }
            (Frame::RouteHeader(_), _) if flags.contains(StreamFlags::PAGE_DATA) => {
                Self::AwaitingData
            }
            (Frame::RouteHeader(_), _) => Self::Unannounced,
            (Frame::FirstFrame(_) | Frame::FirstFramePlain(_), Self::AwaitingGuestInput(b)) => {
                Self::GuestFramed(b)
            }
            (Frame::FirstFrame(_) | Frame::FirstFramePlain(_), Self::Unannounced) => Self::Framed,
            // The module's bytes, when they follow, are the stream's last frame.
            (Frame::GuestInput(_), Self::AwaitingGuestInput(b) | Self::GuestFramed(b)) => match b {
                GuestBytes::Stream => Self::AwaitingGuestBytes,
                GuestBytes::Address => Self::Tail,
            },
            (Frame::Content(_) | Frame::ContentPlain(_), Self::AwaitingFrame) => Self::Begun,
            (Frame::Content(_) | Frame::ContentPlain(_), _) => Self::Growing,
            (
                Frame::FirstFrame(_)
                | Frame::FirstFramePlain(_)
                | Frame::GuestInput(_)
                | Frame::Document(_)
                | Frame::DocumentPlain(_)
                | Frame::Scene(_)
                | Frame::ScenePlain(_)
                | Frame::SceneDesc(_)
                | Frame::SceneDescPlain(_)
                | Frame::GuestBytes(_)
                | Frame::ServerPage(_)
                | Frame::ContentEnd,
                _,
            ) => Self::Tail,
        })
    }

    /// Whether a stream may end in this phase.
    pub fn finish(self) -> Result<(), SequenceError> {
        match self {
            // A page with no first frame ends after its header.
            Self::Tail
            | Self::Failed
            | Self::AwaitingFrame
            | Self::Begun
            | Self::Unannounced
            | Self::Framed => Ok(()),
            phase => Err(SequenceError::Truncated(phase)),
        }
    }
}

/// Why a stream could not be read or written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameError {
    /// The stream does not start with `RWEB`.
    BadMagic,
    /// A protocol major this crate does not read ([`VersionSkew::of`] says which side is out
    /// of date).
    UnsupportedVersion(u8),
    /// Retired or reserved stream flag bits were set.
    ReservedFlags(u8),
    /// Stream flags that exclude each other were set together (frame-only and page-data).
    ConflictingFlags(u8),
    /// An unknown frame kind outside the ignorable range, or a retired one.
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
            Self::ReservedFlags(bits) => {
                write!(f, "retired or reserved stream flags set: {bits:#04x}")
            }
            Self::ConflictingFlags(bits) => write!(
                f,
                "stream flags {bits:#04x} set both frame-only and page-data"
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

impl FrameError {
    /// For a stream of another protocol major, which side is out of date.
    pub fn version_skew(&self) -> Option<VersionSkew> {
        match self {
            Self::UnsupportedVersion(major) => VersionSkew::of(*major),
            _ => None,
        }
    }
}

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
/// use rweb_protocol::frame::{Compressed, Frame, FrameDecoder, FrameEncoder, FrameLimits, StreamFlags};
/// use rweb_protocol::payload::RouteHeader;
/// use rweb_protocol::caps::CapabilityMask;
///
/// let mut enc = FrameEncoder::new(StreamFlags::FRAME_ONLY);
/// enc.push(&Frame::RouteHeader(RouteHeader {
///     target: "/".into(),
///     capabilities: CapabilityMask::EMPTY,
/// }))?;
/// enc.push(&Frame::FirstFrame(Compressed {
///     uncompressed_len: 3,
///     bytes: vec![1, 2, 3],
/// }))?;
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
            FrameKind::ServerPage => {
                Frame::ServerPage(ServerPage::decode(&payload).map_err(payload_error)?)
            }
            FrameKind::FirstFramePlain => Frame::FirstFramePlain(payload),
            FrameKind::DocumentPlain => Frame::DocumentPlain(payload),
            FrameKind::ScenePlain => Frame::ScenePlain(payload),
            FrameKind::Content => Frame::Content(Compressed {
                uncompressed_len,
                bytes: payload,
            }),
            FrameKind::ContentPlain => Frame::ContentPlain(payload),
            FrameKind::SceneDesc => Frame::SceneDesc(Compressed {
                uncompressed_len,
                bytes: payload,
            }),
            FrameKind::SceneDescPlain => Frame::SceneDescPlain(payload),
            FrameKind::ContentEnd if payload.is_empty() => Frame::ContentEnd,
            FrameKind::ContentEnd => {
                return Err(payload_error(PayloadError::TrailingBytes(payload.len())));
            }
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
/// frame as soon as it is ready, for example the route header while the page is still being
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
            Frame::ServerPage(page) => {
                encoded = page.encode();
                (encoded.len(), &encoded)
            }
            Frame::FirstFrame(c)
            | Frame::Document(c)
            | Frame::Scene(c)
            | Frame::GuestBytes(c)
            | Frame::Content(c)
            | Frame::SceneDesc(c) => (c.uncompressed_len as usize, &c.bytes),
            Frame::FirstFramePlain(raw)
            | Frame::DocumentPlain(raw)
            | Frame::ScenePlain(raw)
            | Frame::ContentPlain(raw)
            | Frame::SceneDescPlain(raw) => (raw.len(), raw),
            Frame::ContentEnd => (0, &[]),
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

    fn route() -> Frame {
        Frame::RouteHeader(RouteHeader {
            target: "/orders/{id}".into(),
            capabilities: CapabilityMask::EMPTY,
        })
    }

    fn compressed(uncompressed_len: u32, byte: u8, n: usize) -> Compressed {
        Compressed {
            uncompressed_len,
            bytes: vec![byte; n],
        }
    }

    fn module_at(bytes: GuestBytes) -> Frame {
        Frame::GuestModule(GuestModule {
            module: [9; 32],
            size: 100,
            contract: 1,
            level: 2,
            bytes,
        })
    }

    /// The announcement of a module whose bytes are at its address.
    fn module() -> Frame {
        module_at(GuestBytes::Address)
    }

    /// The announcement of a module whose bytes follow in the stream.
    fn module_with_bytes() -> Frame {
        module_at(GuestBytes::Stream)
    }

    fn first_frame() -> Frame {
        Frame::FirstFrame(compressed(40, 5, 12))
    }

    fn input() -> Frame {
        Frame::GuestInput(GuestInput { input: vec![1, 2] })
    }

    fn guest_bytes() -> Frame {
        Frame::GuestBytes(compressed(100, 6, 30))
    }

    fn document() -> Frame {
        Frame::Document(compressed(30, 3, 9))
    }

    fn scene() -> Frame {
        Frame::Scene(compressed(20, 4, 7))
    }

    fn error() -> Frame {
        Frame::ServerError(ServerError {
            status: 500,
            message: "boom".into(),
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

    fn stream(flags: StreamFlags, frames: &[Frame]) -> Result<Vec<u8>, FrameError> {
        let mut enc = FrameEncoder::new(flags);
        for f in frames {
            enc.push(f)?;
        }
        enc.finish()
    }

    /// The frames written raw, one after the other, after a stream header with `flags`: what
    /// a writer that ignores the order rules sends.
    fn raw(flags: StreamFlags, frames: &[Frame]) -> Vec<u8> {
        let mut out = FrameEncoder::new(flags).take_bytes();
        for f in frames {
            let mut one = FrameEncoder {
                out: Vec::new(),
                phase: phase_for(f),
                flags: StreamFlags::NONE,
            };
            one.push(f).unwrap();
            out.extend(one.take_bytes());
        }
        out
    }

    /// A phase in which `frame` may be written, for [`raw`].
    fn phase_for(frame: &Frame) -> StreamPhase {
        match frame {
            Frame::RouteHeader(_) | Frame::GuestModule(_) | Frame::ServerError(_) => {
                StreamPhase::AwaitingRouteHeader
            }
            Frame::FirstFrame(_) | Frame::FirstFramePlain(_) | Frame::GuestInput(_) => {
                StreamPhase::AwaitingGuestInput(GuestBytes::Address)
            }
            Frame::Document(_)
            | Frame::Scene(_)
            | Frame::DocumentPlain(_)
            | Frame::ScenePlain(_)
            | Frame::Content(_)
            | Frame::ContentPlain(_)
            | Frame::SceneDesc(_)
            | Frame::SceneDescPlain(_) => StreamPhase::AwaitingData,
            Frame::ContentEnd => StreamPhase::Growing,
            Frame::GuestBytes(_) => StreamPhase::AwaitingGuestBytes,
            Frame::ServerPage(_) => StreamPhase::Framed,
        }
    }

    fn server_page(busy: bool) -> Frame {
        Frame::ServerPage(ServerPage {
            token: crate::server_page::PageToken::parse("tok-EN_1").unwrap(),
            busy,
        })
    }

    #[test]
    fn a_server_driven_page_s_stream_is_the_header_the_frame_and_its_token_last() {
        for busy in [false, true] {
            let frames = [route(), first_frame(), server_page(busy)];
            let bytes = stream(StreamFlags::NONE, &frames).unwrap();
            assert_eq!(decode_all(&bytes, FrameLimits::DEFAULT).unwrap(), frames);
        }
        // The payload: the token's length and bytes, then the flags.
        let Frame::ServerPage(p) = server_page(true) else {
            unreachable!()
        };
        assert_eq!(
            p.encode(),
            [
                8, 0, 0, 0, b't', b'o', b'k', b'-', b'E', b'N', b'_', b'1', 1
            ]
        );
        // Later fields are ignored; reserved flag bits, a bad token or a long one are refused.
        let mut later = p.encode();
        later.push(7);
        assert_eq!(ServerPage::decode(&later).unwrap(), p);
        let mut reserved = p.encode();
        reserved[12] = 2;
        assert!(ServerPage::decode(&reserved).is_err());
        assert!(ServerPage::decode(&[1, 0, 0, 0, b' ', 0]).is_err());
        assert!(ServerPage::decode(&[0, 0, 0, 0, 0]).is_err());
        assert!(ServerPage::decode(&[200, 0, 0, 0]).is_err());
        // Only after a first frame, never with a module, never twice, never in a frame-only
        // or page-data stream.
        let refused: [(StreamFlags, &[Frame]); 6] = [
            (StreamFlags::NONE, &[route(), server_page(false)]),
            (
                StreamFlags::NONE,
                &[module(), route(), first_frame(), server_page(false)],
            ),
            (
                StreamFlags::NONE,
                &[
                    module(),
                    route(),
                    first_frame(),
                    input(),
                    server_page(false),
                ],
            ),
            (
                StreamFlags::NONE,
                &[
                    route(),
                    first_frame(),
                    server_page(false),
                    server_page(false),
                ],
            ),
            (
                StreamFlags::FRAME_ONLY,
                &[route(), first_frame(), server_page(false)],
            ),
            (StreamFlags::PAGE_DATA, &[route(), server_page(false)]),
        ];
        for (flags, frames) in refused {
            assert!(stream(flags, frames).is_err(), "{flags:?} {frames:?}");
            assert!(
                decode_all(&raw(flags, frames), FrameLimits::DEFAULT).is_err(),
                "{flags:?} {frames:?}"
            );
        }
    }

    impl FrameEncoder {
        fn take_bytes_for_test(mut self) -> Vec<u8> {
            self.take_bytes()
        }
    }

    #[test]
    fn stream_header_bytes() {
        let bytes = FrameEncoder::new(StreamFlags::FRAME_ONLY).take_bytes_for_test();
        assert_eq!(bytes, [b'R', b'W', b'E', b'B', 2, 0b1_0000]);
        assert_eq!(
            FrameEncoder::new(StreamFlags::PAGE_DATA).take_bytes_for_test()[5],
            0b10_0000
        );
    }

    #[test]
    fn frame_header_layout() {
        let mut enc = FrameEncoder::new(StreamFlags::FRAME_ONLY);
        enc.push(&route()).unwrap();
        enc.take_bytes();
        enc.push(&Frame::FirstFrame(compressed(100, 9, 10)))
            .unwrap();
        let bytes = enc.take_bytes();
        assert_eq!(bytes[0], 0x42);
        assert_eq!(&bytes[1..5], &100u32.to_le_bytes());
        assert_eq!(&bytes[5..9], &10u32.to_le_bytes());
        assert_eq!(&bytes[9..], &[9; 10]);
    }

    #[test]
    fn an_interactive_page_s_stream_is_the_module_the_header_the_frame_and_the_input() {
        let streams: [&[Frame]; 6] = [
            &[module(), route(), first_frame(), input()],
            &[module(), route(), input()],
            &[
                module_with_bytes(),
                route(),
                first_frame(),
                input(),
                guest_bytes(),
            ],
            &[module_with_bytes(), route(), input(), guest_bytes()],
            // No module: the header, and at most a first frame.
            &[route()],
            &[route(), first_frame()],
        ];
        for frames in streams {
            let bytes = stream(StreamFlags::NONE, frames).unwrap();
            assert_eq!(decode_all(&bytes, FrameLimits::DEFAULT).unwrap(), frames);
            // In chunks of any size.
            for size in [1, 2, 7] {
                let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
                let mut got = Vec::new();
                for chunk in bytes.chunks(size) {
                    let mut input = chunk;
                    while let Some(f) = dec.feed(&mut input).unwrap() {
                        got.push(f);
                    }
                }
                dec.finish().unwrap();
                assert_eq!(got, frames);
            }
        }
    }

    #[test]
    fn frames_out_of_order_are_refused_by_both_sides() {
        let out_of_order: [&[Frame]; 13] = [
            &[input()],
            &[first_frame()],
            &[route(), input()],
            &[route(), module()],
            &[module(), module()],
            &[module(), input()],
            &[module(), route(), input(), first_frame()],
            &[module(), route(), input(), input()],
            &[module(), route(), first_frame(), first_frame()],
            &[module(), route(), input(), guest_bytes()],
            &[module_with_bytes(), route(), guest_bytes()],
            &[route(), first_frame(), first_frame()],
            &[route(), document()],
        ];
        for frames in out_of_order {
            let (last, before) = frames.split_last().unwrap();
            let mut enc = FrameEncoder::new(StreamFlags::NONE);
            for f in before {
                enc.push(f).unwrap();
            }
            let written = enc.out.len();
            assert!(
                matches!(
                    enc.push(last),
                    Err(FrameError::Sequence(SequenceError::Unexpected { .. }))
                ),
                "{frames:?}"
            );
            assert_eq!(enc.out.len(), written, "nothing written: {frames:?}");
            assert!(
                matches!(
                    decode_all(&raw(StreamFlags::NONE, frames), FrameLimits::DEFAULT),
                    Err(FrameError::Sequence(SequenceError::Unexpected { .. }))
                ),
                "{frames:?}"
            );
        }
        // Nothing follows a server error.
        assert!(stream(StreamFlags::NONE, &[error(), route()]).is_err());
    }

    #[test]
    fn a_stream_that_ends_early_is_truncated() {
        let truncated: [(&[Frame], StreamPhase); 5] = [
            (&[], StreamPhase::AwaitingRouteHeader),
            (
                &[module()],
                StreamPhase::AwaitingGuestHeader(GuestBytes::Address),
            ),
            (
                &[module(), route()],
                StreamPhase::AwaitingGuestInput(GuestBytes::Address),
            ),
            (
                &[module(), route(), first_frame()],
                StreamPhase::GuestFramed(GuestBytes::Address),
            ),
            (
                &[module_with_bytes(), route(), input()],
                StreamPhase::AwaitingGuestBytes,
            ),
        ];
        for (frames, phase) in truncated {
            let expected = FrameError::Sequence(SequenceError::Truncated(phase));
            assert_eq!(stream(StreamFlags::NONE, frames), Err(expected.clone()));
            assert_eq!(
                decode_all(&raw(StreamFlags::NONE, frames), FrameLimits::DEFAULT),
                Err(expected),
                "{frames:?}"
            );
        }
    }

    #[test]
    fn a_server_error_may_replace_any_frame() {
        let failed: [&[Frame]; 6] = [
            &[error()],
            &[route(), error()],
            &[module(), error()],
            &[module(), route(), error()],
            &[module(), route(), first_frame(), error()],
            &[module_with_bytes(), route(), input(), error()],
        ];
        for frames in failed {
            let bytes = stream(StreamFlags::NONE, frames).unwrap();
            assert_eq!(decode_all(&bytes, FrameLimits::DEFAULT).unwrap(), frames);
        }
    }

    #[test]
    fn a_frame_only_stream_is_the_route_header_and_at_most_one_frame() {
        for frames in [
            &[route()][..],
            &[route(), first_frame()],
            &[route(), document()],
            &[route(), scene()],
            &[route(), error()],
        ] {
            let bytes = stream(StreamFlags::FRAME_ONLY, frames).unwrap();
            assert_eq!(decode_all(&bytes, FrameLimits::DEFAULT).unwrap(), frames);
        }
        for frames in [
            &[module(), route()][..],
            &[route(), input()],
            &[route(), first_frame(), first_frame()],
            &[route(), first_frame(), document()],
            &[route(), guest_bytes()],
        ] {
            assert!(
                stream(StreamFlags::FRAME_ONLY, frames).is_err(),
                "{frames:?}"
            );
            assert!(
                decode_all(&raw(StreamFlags::FRAME_ONLY, frames), FrameLimits::DEFAULT).is_err(),
                "{frames:?}"
            );
        }
    }

    #[test]
    fn a_page_data_stream_is_the_route_header_and_the_page_s_data() {
        for frames in [&[route(), document()][..], &[route(), scene()], &[error()]] {
            let bytes = stream(StreamFlags::PAGE_DATA, frames).unwrap();
            assert_eq!(decode_all(&bytes, FrameLimits::DEFAULT).unwrap(), frames);
        }
        assert_eq!(
            stream(StreamFlags::PAGE_DATA, &[route()]),
            Err(FrameError::Sequence(SequenceError::Truncated(
                StreamPhase::AwaitingData
            )))
        );
        for frames in [
            &[module(), route()][..],
            &[route(), first_frame()],
            &[route(), document(), scene()],
            &[route(), input()],
        ] {
            assert!(
                stream(StreamFlags::PAGE_DATA, frames).is_err(),
                "{frames:?}"
            );
        }
    }

    fn content(byte: u8) -> Frame {
        Frame::Content(compressed(50, byte, 11))
    }

    #[test]
    fn a_content_page_s_stream_grows_until_it_says_that_it_is_all() {
        let plain = Frame::ContentPlain(vec![1, 2]);
        let end = Frame::ContentEnd;
        for frames in [
            &[route(), content(1), end.clone()][..],
            &[route(), content(1), content(2), content(3), end.clone()],
            &[route(), plain.clone(), plain.clone(), end.clone()],
            // The server may still fail, and says so.
            &[route(), content(1), error()],
        ] {
            let bytes = stream(StreamFlags::PAGE_DATA, frames).unwrap();
            assert_eq!(decode_all(&bytes, FrameLimits::DEFAULT).unwrap(), frames);
        }
        // Without its end it is cut short, however whole its last frame is.
        for frames in [
            &[route(), content(1)][..],
            &[route(), content(1), content(2)],
        ] {
            let cut = FrameError::Sequence(SequenceError::Truncated(StreamPhase::Growing));
            assert_eq!(stream(StreamFlags::PAGE_DATA, frames), Err(cut.clone()));
            let bytes = raw(StreamFlags::PAGE_DATA, frames);
            assert_eq!(decode_all(&bytes, FrameLimits::DEFAULT), Err(cut));
        }
        for frames in [
            &[route(), end.clone()][..],
            &[route(), content(1), end.clone(), content(2)],
            &[route(), content(1), end.clone(), end.clone()],
            &[route(), content(1), document()],
            &[route(), document(), content(1)],
            &[route(), document(), end.clone()],
            &[route(), scene(), content(1), end.clone()],
            &[content(1), end.clone()],
        ] {
            let bytes = raw(StreamFlags::PAGE_DATA, frames);
            assert!(
                stream(StreamFlags::PAGE_DATA, frames).is_err(),
                "{frames:?}"
            );
            assert!(
                decode_all(&bytes, FrameLimits::DEFAULT).is_err(),
                "{frames:?}"
            );
        }
        // It is no part of a page that runs.
        for frames in [
            &[route(), content(1)][..],
            &[route(), first_frame(), content(1)],
            &[route(), first_frame(), end],
        ] {
            assert!(stream(StreamFlags::NONE, frames).is_err(), "{frames:?}");
        }
    }

    #[test]
    fn a_frame_only_stream_holds_the_first_content_and_whether_it_is_all() {
        for frames in [
            &[route(), content(1)][..],
            &[route(), content(1), Frame::ContentEnd],
            &[route(), Frame::ContentPlain(vec![1])],
        ] {
            let bytes = stream(StreamFlags::FRAME_ONLY, frames).unwrap();
            assert_eq!(decode_all(&bytes, FrameLimits::DEFAULT).unwrap(), frames);
        }
        for frames in [
            &[route(), content(1), content(2)][..],
            &[route(), Frame::ContentEnd],
            &[route(), first_frame(), Frame::ContentEnd],
        ] {
            assert!(
                stream(StreamFlags::FRAME_ONLY, frames).is_err(),
                "{frames:?}"
            );
            assert!(
                decode_all(&raw(StreamFlags::FRAME_ONLY, frames), FrameLimits::DEFAULT).is_err(),
                "{frames:?}"
            );
        }
    }

    #[test]
    fn a_scene_described_for_any_reader_goes_where_a_scene_does() {
        let forms = [
            Frame::SceneDesc(compressed(20, 4, 7)),
            Frame::SceneDescPlain(vec![1, 2, 0]),
        ];
        for desc in &forms {
            for flags in [StreamFlags::PAGE_DATA, StreamFlags::FRAME_ONLY] {
                let frames = [route(), desc.clone()];
                let bytes = stream(flags, &frames).unwrap();
                assert_eq!(decode_all(&bytes, FrameLimits::DEFAULT).unwrap(), frames);
            }
            // It is all of the page's data, so nothing comes with it; and it is no part of a page
            // that runs.
            let refused: [(StreamFlags, &[Frame]); 8] = [
                (StreamFlags::PAGE_DATA, &[route(), desc.clone(), scene()]),
                (StreamFlags::PAGE_DATA, &[route(), scene(), desc.clone()]),
                (
                    StreamFlags::PAGE_DATA,
                    &[route(), desc.clone(), desc.clone()],
                ),
                (
                    StreamFlags::PAGE_DATA,
                    &[route(), desc.clone(), Frame::ContentEnd],
                ),
                (
                    StreamFlags::PAGE_DATA,
                    &[route(), content(1), desc.clone(), Frame::ContentEnd],
                ),
                (StreamFlags::PAGE_DATA, std::slice::from_ref(desc)),
                (
                    StreamFlags::FRAME_ONLY,
                    &[route(), first_frame(), desc.clone()],
                ),
                (StreamFlags::NONE, &[route(), desc.clone()]),
            ];
            for (flags, frames) in refused {
                assert!(stream(flags, frames).is_err(), "{flags:?} {frames:?}");
                assert!(
                    decode_all(&raw(flags, frames), FrameLimits::DEFAULT).is_err(),
                    "{flags:?} {frames:?}"
                );
            }
        }
        // The bytes: the kind, then both lengths, which are the same for the plain one.
        let mut enc = FrameEncoder::new(StreamFlags::PAGE_DATA);
        enc.push(&route()).unwrap();
        enc.take_bytes();
        let mut packed = enc.clone();
        packed.push(&forms[0]).unwrap();
        assert_eq!(packed.take_bytes()[..9], [0x4D, 20, 0, 0, 0, 7, 0, 0, 0]);
        enc.push(&forms[1]).unwrap();
        assert_eq!(enc.take_bytes(), [0x4E, 3, 0, 0, 0, 3, 0, 0, 0, 1, 2, 0]);
    }

    #[test]
    fn the_end_of_a_content_page_carries_nothing() {
        let mut bytes = raw(StreamFlags::PAGE_DATA, &[route(), content(1)]);
        bytes.push(FrameKind::ContentEnd.as_u8());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.push(0);
        assert_eq!(
            decode_all(&bytes, FrameLimits::DEFAULT),
            Err(FrameError::Payload {
                kind: FrameKind::ContentEnd,
                error: PayloadError::TrailingBytes(1)
            })
        );
    }

    #[test]
    fn the_retired_kinds_and_flags_are_refused() {
        for kind in FrameKind::RETIRED {
            assert_eq!(FrameKind::classify(kind), KindClass::Unknown);
            assert_eq!(
                decode_all(&header_then(kind, 0, 0), FrameLimits::DEFAULT),
                Err(FrameError::UnknownKind(kind))
            );
        }
        for bit in 0..4 {
            let flags = 1u8 << bit;
            assert_eq!(
                StreamFlags::from_bits(flags),
                Err(FrameError::ReservedFlags(flags))
            );
            assert_eq!(
                decode_all(&[b'R', b'W', b'E', b'B', 2, flags], FrameLimits::DEFAULT),
                Err(FrameError::ReservedFlags(flags))
            );
        }
        for flags in [0x40, 0x80] {
            assert_eq!(
                StreamFlags::from_bits(flags),
                Err(FrameError::ReservedFlags(flags))
            );
        }
        let both = (StreamFlags::FRAME_ONLY | StreamFlags::PAGE_DATA).bits();
        assert_eq!(
            StreamFlags::from_bits(both),
            Err(FrameError::ConflictingFlags(both))
        );
    }

    #[test]
    fn another_major_is_refused_at_the_header_and_says_which_side_is_out_of_date() {
        // An older site: a major 1 stream (it would go on with a route header and code).
        let mut older = b"RWEB\x01\x00".to_vec();
        older.extend(raw(StreamFlags::NONE, &[route()])[STREAM_HEADER_LEN..].iter());
        let e = decode_all(&older, FrameLimits::DEFAULT).unwrap_err();
        assert_eq!(e, FrameError::UnsupportedVersion(1));
        assert_eq!(e.version_skew(), Some(VersionSkew::SiteOutOfDate));
        // A newer site.
        let e = decode_all(b"RWEB\x03\x00", FrameLimits::DEFAULT).unwrap_err();
        assert_eq!(e, FrameError::UnsupportedVersion(3));
        assert_eq!(e.version_skew(), Some(VersionSkew::ClientOutOfDate));
        // Refused before any frame: a decoder fed the whole stream gives nothing out.
        let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
        let mut input = &older[..];
        assert_eq!(dec.feed(&mut input), Err(FrameError::UnsupportedVersion(1)));
        assert_eq!(VersionSkew::of(PROTOCOL_MAJOR), None);
        assert_eq!(VersionSkew::of(0), Some(VersionSkew::SiteOutOfDate));
        assert_eq!(VersionSkew::of(255), Some(VersionSkew::ClientOutOfDate));
        assert!(
            VersionSkew::SiteOutOfDate
                .message()
                .contains("site is out of date")
        );
        assert!(
            VersionSkew::ClientOutOfDate
                .message()
                .contains("browser is out of date")
        );
        assert_eq!(FrameError::BadMagic.version_skew(), None);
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
            decode_all(b"RWEX\x02\x00", limits),
            Err(FrameError::BadMagic)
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
            decode_all(&header_then(0x42, MAX_FRAME_BYTES + 1, 4), limits),
            Err(FrameError::UncompressedTooLarge { .. })
        ));
        // Order is checked on the header too.
        assert!(matches!(
            decode_all(&header_then(0x41, 1_000_000, 1_000_000), limits),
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
        let mut bytes = raw(StreamFlags::NONE, &[module(), route()]);
        bytes.push(0x7E);
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(b"xyz");
        bytes.extend(&raw(StreamFlags::NONE, &[input()])[STREAM_HEADER_LEN..]);
        let frames = decode_all(&bytes, FrameLimits::DEFAULT).unwrap();
        assert_eq!(frames, [module(), route(), input()]);
    }

    #[test]
    fn errors_are_sticky_and_truncation_is_reported() {
        let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
        let mut input: &[u8] = b"XXXXXX";
        assert_eq!(dec.feed(&mut input), Err(FrameError::BadMagic));
        let mut more: &[u8] = b"RWEB\x02\x00";
        assert_eq!(dec.feed(&mut more), Err(FrameError::BadMagic));
        assert_eq!(dec.finish(), Err(FrameError::BadMagic));

        let bytes = stream(StreamFlags::NONE, &[module(), route(), self::input()]).unwrap();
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
}
