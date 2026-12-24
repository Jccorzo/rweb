//! HTTP-level constants of the protocol: header names and their typed values, media types and
//! content negotiation, status codes, and the URL paths under `/_rweb/`.

use core::fmt;

use crate::hash::{HashParseError, SchemaHash};

/// Request header on `POST` to an RPC path: the [`SchemaHash`] the server gave the caller's
/// page in its input. Response header on a `409 Conflict` from an RPC path: the server's
/// current hash.
pub const HEADER_SCHEMA: &str = "x-rweb-schema";

/// Request header on a page `GET` that accepts frames: which frames to send ([`RequestMode`]).
pub const HEADER_MODE: &str = "x-rweb-mode";

/// Response header on every response from an RPC path that names a known function, `409`
/// included: `true` when the server's *current* version of the function is declared
/// `#[server(idempotent)]`, else `false`. After a `409` a client repeats a call by itself only
/// when this says `true`, so a function that stopped being idempotent is never repeated on the
/// strength of an older page.
pub const HEADER_IDEMPOTENT: &str = "x-rweb-idempotent";

/// Request header on a frame-only page `GET` ([`RequestMode::FrameOnly`]) that a client makes
/// ahead of a navigation the user may start (the pointer rests on a link, say), not for a page
/// it is showing: its value is [`PURPOSE_AHEAD`]. A server answers it as any frame-only
/// request, or declines it with [`STATUS_AHEAD_DECLINED`]; whatever it answers, the client
/// shows nothing of it until the user follows the link, and drops anything but a `200` frame
/// stream without a word. On any other request, or with any other value, it is an error
/// (`400`).
pub const HEADER_PURPOSE: &str = "x-rweb-purpose";

/// The [`HEADER_PURPOSE`] value of a fetch ahead of a navigation.
pub const PURPOSE_AHEAD: &str = "ahead";

/// The status a server answers a fetch ahead of a navigation with ([`HEADER_PURPOSE`]) when it
/// declines it: `503 Service Unavailable`. The client drops the attempt quietly; following the
/// link then loads the page as it would have anyway.
pub const STATUS_AHEAD_DECLINED: u16 = 503;

/// Request header on a full page `GET` that accepts frames (optional): the guest modules of the
/// page's origin the client already holds ([`HeldGuests`]), so a server can put the bytes of a
/// page's module in the page's own stream for a client that lacks them, and leave them out for
/// one that has them. A client sends it only if it runs guest modules; without it a client
/// gets no module bytes in the stream.
pub const HEADER_GUESTS: &str = "x-rweb-guests";

/// The `Vary` value of every page response. The body depends on the representation (`Accept`),
/// on the mode (`X-Rweb-Mode`), on whether the request is a fetch ahead (`X-Rweb-Purpose`: a
/// server may decline those), and on the guest modules the client holds (`X-Rweb-Guests`: a
/// module's bytes come in the stream only for a client that lacks it), so shared caches must
/// key on all four.
///
/// Protocol major 1 also had `X-Rweb-Cache` (a digest of the page code a client held) and
/// `X-Rweb-Data` (the kinds of page a client drew from data). Both are retired: a server
/// ignores them, and they are never given another meaning.
pub const VARY_PAGE: &str = "Accept, X-Rweb-Mode, X-Rweb-Purpose, X-Rweb-Guests";

/// The guest modules of one origin a client holds, as [`HEADER_GUESTS`] lists them: each named
/// by the first [`HeldGuests::PREFIX_BYTES`] bytes of its BLAKE3 hash, written as 16 lowercase
/// hex digits, the tokens separated by commas (`9f86d081884c7d65, 2c26b46b68ffc68f`); an empty
/// value is an empty list (the client holds none, and takes a module's bytes in the stream).
///
/// A prefix keeps the header a quarter of the size of whole hashes. Two modules whose hashes
/// share a prefix (one chance in 2^64 for a pair) only make the server leave the bytes out: the
/// client then finds it does not hold the module (it looks it up by the whole hash) and fetches
/// it from its address, as without the header.
///
/// Reading is lenient and bounded, so a hostile or newer value is never an error: a value
/// longer than [`HeldGuests::MAX_HEADER_BYTES`] is ignored whole (the request is answered as
/// one without the header); tokens are trimmed; a token that is not exactly 16 lowercase hex
/// digits is ignored; at most [`HeldGuests::MAX_MODULES`] tokens are read, and any after them
/// are ignored.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct HeldGuests {
    prefixes: Vec<[u8; HeldGuests::PREFIX_BYTES]>,
}

impl HeldGuests {
    /// How many bytes of a module's hash name it in the list.
    pub const PREFIX_BYTES: usize = 8;
    /// The most modules a list holds (and a reader reads).
    pub const MAX_MODULES: usize = 16;
    /// The longest header value a reader reads; a longer one is ignored whole.
    pub const MAX_HEADER_BYTES: usize = 1024;

    /// An empty list.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds the module whose BLAKE3 hash is `hash`, unless the list holds it or is full;
    /// returns whether it is in the list now.
    pub fn push(&mut self, hash: &[u8; 32]) -> bool {
        let prefix = Self::prefix(hash);
        if self.prefixes.contains(&prefix) {
            return true;
        }
        if self.prefixes.len() >= Self::MAX_MODULES {
            return false;
        }
        self.prefixes.push(prefix);
        true
    }

    /// Whether the list names the module whose BLAKE3 hash is `hash`.
    pub fn contains(&self, hash: &[u8; 32]) -> bool {
        self.prefixes.contains(&Self::prefix(hash))
    }

    /// How many modules it names.
    pub fn len(&self) -> usize {
        self.prefixes.len()
    }

    /// Whether it names none.
    pub fn is_empty(&self) -> bool {
        self.prefixes.is_empty()
    }

    /// The header value (empty for an empty list).
    pub fn to_header(&self) -> String {
        let mut out = String::with_capacity(self.prefixes.len() * 18);
        for (i, prefix) in self.prefixes.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            for b in prefix {
                out.push_str(&format!("{b:02x}"));
            }
        }
        out
    }

    /// Reads the header value: `None` when the header is absent or its value is too long (the
    /// client gets the stream it would get without the header), else the list. See the type's
    /// documentation for what is ignored.
    pub fn from_header(value: Option<&str>) -> Option<Self> {
        let value = value?;
        if value.len() > Self::MAX_HEADER_BYTES {
            return None;
        }
        let mut held = Self::new();
        for token in value.split(',').take(Self::MAX_MODULES) {
            if let Some(prefix) = parse_prefix(token.trim())
                && !held.prefixes.contains(&prefix)
            {
                held.prefixes.push(prefix);
            }
        }
        Some(held)
    }

    fn prefix(hash: &[u8; 32]) -> [u8; Self::PREFIX_BYTES] {
        let mut prefix = [0; Self::PREFIX_BYTES];
        prefix.copy_from_slice(&hash[..Self::PREFIX_BYTES]);
        prefix
    }
}

/// Exactly 16 lowercase hex digits, as bytes.
fn parse_prefix(token: &str) -> Option<[u8; HeldGuests::PREFIX_BYTES]> {
    let digits = token.as_bytes();
    if digits.len() != HeldGuests::PREFIX_BYTES * 2 {
        return None;
    }
    let nibble = |d: u8| match d {
        b'0'..=b'9' => Some(d - b'0'),
        b'a'..=b'f' => Some(d - b'a' + 10),
        _ => None,
    };
    let mut prefix = [0; HeldGuests::PREFIX_BYTES];
    for (i, [high, low]) in digits.as_chunks::<2>().0.iter().enumerate() {
        prefix[i] = (nibble(*high)? << 4) | nibble(*low)?;
    }
    Some(prefix)
}

/// A kind of page whose output a client draws from data: what its function returns, sent as
/// a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DataKind {
    /// A document page (it returns the SDK's `Document`): token `document`, frame
    /// `DOCUMENT_ZSTD`.
    Document,
    /// A 3D scene page (it returns the SDK's `Scene3dDesc`): token `scene`, frame
    /// `SCENE_ZSTD`, or `SCENE_DESC_ZSTD` for a client that reads that form ([`asked_scene`]).
    Scene,
}

impl DataKind {
    /// Every kind.
    pub const ALL: [DataKind; 2] = [Self::Document, Self::Scene];

    /// Its name in messages (`document`, `scene`).
    pub const fn token(self) -> &'static str {
        match self {
            Self::Document => "document",
            Self::Scene => "scene",
        }
    }

    /// The frame that carries such a page's data as the SDK's value.
    pub const fn frame_kind(self) -> crate::frame::FrameKind {
        match self {
            Self::Document => crate::frame::FrameKind::Document,
            Self::Scene => crate::frame::FrameKind::Scene,
        }
    }
}

/// Media type of a frame stream (see [`frame`](crate::frame)).
pub const MEDIA_FRAME: &str = "application/x-rweb-frame";
/// The `Accept` value of a client that wants a frame stream whose frames are not compressed
/// ([`Payloads::Plain`]).
pub const ACCEPT_PLAIN_FRAMES: &str = "application/x-rweb-frame;frames=plain";
/// `Content-Type` of the Markdown representation of a page.
pub const MEDIA_MARKDOWN: &str = "text/markdown; charset=utf-8";
/// `Content-Type` of the HTML representation of a page.
pub const MEDIA_HTML: &str = "text/html; charset=utf-8";
/// Media type of an RPC request or response body: the postcard encoding of the argument tuple,
/// or of the function's return value.
pub const MEDIA_RPC: &str = "application/x-rweb-rpc";

/// `Cache-Control` of a resource whose URL names its content (a guest module, the wasm
/// shell's files), so it never changes.
pub const CACHE_IMMUTABLE: &str = "public, max-age=31536000, immutable";

/// Status of an RPC response whose request carried a schema hash the server no longer has:
/// the page was loaded from an older build. Its body is a short plain text; [`HEADER_SCHEMA`]
/// names the current hash. The client loads the page again.
pub const STATUS_SCHEMA_CONFLICT: u16 = 409;

/// Every path the protocol itself serves starts with this prefix; routes of an app never do.
/// (`/_rweb/sym/`, protocol major 1's path of page code items, is retired: a server answers
/// it `404`.)
pub const PATH_PREFIX: &str = "/_rweb/";
/// Prefix of the RPC path: `/_rweb/rpc/<segment>/<segment>/...` (an [`RpcName`] with `::`
/// written as `/`).
pub const RPC_PATH_PREFIX: &str = "/_rweb/rpc/";
/// Prefix of the wasm shell's files: `/_rweb/shell/<64 lowercase hex digits>/<file name>`,
/// the hash naming the whole set of files, so they are immutable and can name each other by
/// relative URLs.
pub const SHELL_PATH_PREFIX: &str = "/_rweb/shell/";

/// Prefix of the guest module endpoint: `/_rweb/guest/<64 lowercase hex digits>`, the module
/// whose bytes have that BLAKE3 hash (immutable).
pub const GUEST_PATH_PREFIX: &str = "/_rweb/guest/";

/// The media type of a guest module.
pub const MEDIA_WASM: &str = "application/wasm";

/// The path of the guest module whose bytes hash to `hash` (BLAKE3).
pub fn guest_path(hash: &[u8; 32]) -> String {
    let mut path = String::with_capacity(GUEST_PATH_PREFIX.len() + 64);
    path.push_str(GUEST_PATH_PREFIX);
    for byte in hash {
        path.push_str(&format!("{byte:02x}"));
    }
    path
}

/// The module hash named by a guest path: only the canonical form (64 lowercase hex digits,
/// nothing after them).
pub fn parse_guest_path(path: &str) -> Option<[u8; 32]> {
    let hex = path.strip_prefix(GUEST_PATH_PREFIX)?;
    let (pairs, rest) = hex.as_bytes().as_chunks::<2>();
    if pairs.len() != 32 || !rest.is_empty() {
        return None;
    }
    let mut hash = [0u8; 32];
    for (slot, [hi, lo]) in hash.iter_mut().zip(pairs) {
        *slot = (lower_hex(*hi)? << 4) | lower_hex(*lo)?;
    }
    Some(hash)
}

/// The value of one lowercase hex digit.
fn lower_hex(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}

/// Which representation of a page a request gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Representation {
    /// A frame stream (`application/x-rweb-frame`), for the browser and the wasm shell.
    Frame,
    /// Markdown rendered from the page's data, for agents and command-line clients.
    Markdown,
    /// Semantic HTML, for everything else.
    Html,
}

impl Representation {
    /// In server preference order: when two are equally acceptable, matched by equally
    /// specific ranges, the earlier one wins. HTML comes first so that a client which accepts
    /// anything (`*/*`) gets the representation every client can read.
    pub const ALL: [Representation; 3] = [Self::Html, Self::Markdown, Self::Frame];

    /// The `Content-Type` of a response in this representation.
    pub const fn content_type(self) -> &'static str {
        match self {
            Self::Frame => MEDIA_FRAME,
            Self::Markdown => MEDIA_MARKDOWN,
            Self::Html => MEDIA_HTML,
        }
    }

    fn media_type(self) -> (&'static str, &'static str) {
        match self {
            Self::Frame => ("application", "x-rweb-frame"),
            Self::Markdown => ("text", "markdown"),
            Self::Html => ("text", "html"),
        }
    }

    /// Picks the representation for an `Accept` header value (`None` when the header is
    /// absent, which accepts anything).
    ///
    /// Each representation gets the quality of the most specific media range that matches it
    /// (`type/subtype` over `type/*` over `*/*`, as RFC 9110 says). The highest non-zero
    /// quality wins; between equal qualities, the representation matched by the more specific
    /// range wins (`text/markdown, */*` is Markdown), then the earlier one in
    /// [`Representation::ALL`] (`*/*` is HTML). A missing header is HTML. `None` means nothing
    /// offered is acceptable (a `406`).
    pub fn negotiate(accept: Option<&str>) -> Option<Self> {
        let Some(accept) = accept else {
            return Some(Self::Html);
        };
        let mut best: Option<(Self, (u16, u8))> = None;
        for rep in Self::ALL {
            let Some(score) = MediaRange::deciding(accept, rep)
                .map(|(specificity, range)| (range.quality, specificity))
            else {
                continue;
            };
            if score.0 > 0 && best.is_none_or(|(_, b)| score > b) {
                best = Some((rep, score));
            }
        }
        best.map(|(rep, _)| rep)
    }
}

/// How the payloads of a frame stream travel, as its client asked in its `Accept` header.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Payloads {
    /// Each on its own, in the kinds that are compressed
    /// ([`FrameKind::is_compressed`](crate::frame::FrameKind::is_compressed)): the client
    /// decompresses them.
    #[default]
    Zstd,
    /// As they are, in the plain kinds
    /// ([`FrameKind::plain`](crate::frame::FrameKind::plain)): the answer may be compressed as a
    /// whole by HTTP's content coding, which the client's HTTP undoes ([`ACCEPT_PLAIN_FRAMES`]).
    Plain,
}

impl Payloads {
    /// What the `Accept` value of a request that gets a frame stream asks for: `Plain` when the
    /// range that decided the frame stream's quality names its type in full, with the parameter
    /// `frames=plain`.
    pub fn asked(accept: Option<&str>) -> Self {
        match accept.and_then(|a| MediaRange::deciding(a, Representation::Frame)) {
            Some((2, range)) if range.plain => Self::Plain,
            _ => Self::Zstd,
        }
    }
}

/// The level of the view vocabulary (`docs/VIEW.md`, section 12) a request that gets a frame stream
/// says its client reads, if it says one: the number `6` of `application/x-rweb-frame;level=6`, read
/// where [`Payloads::asked`] reads `frames`. A client that says none reads no
/// [`FrameKind::Content`](crate::frame::FrameKind::Content), and no batch that only a reader of a
/// later level takes: an interactive page is sent to it as to a client of any level.
pub fn asked_level(accept: Option<&str>) -> Option<u32> {
    match MediaRange::deciding(accept?, Representation::Frame) {
        Some((2, range)) => range.level,
        _ => None,
    }
}

/// The version of the written form of a scene (`docs/SCENE.md`) a request that gets a frame stream
/// says its client reads, if it says one: the number `1` of `application/x-rweb-frame;scene=1`, read
/// where [`Payloads::asked`] reads `frames`. A client that says none, or 0, reads no
/// [`FrameKind::SceneDesc`](crate::frame::FrameKind::SceneDesc).
pub fn asked_scene(accept: Option<&str>) -> Option<u32> {
    match MediaRange::deciding(accept?, Representation::Frame) {
        Some((2, range)) => range.scene,
        _ => None,
    }
}

/// The `Accept` value of a client that takes frame streams and reads the view vocabulary up to
/// `level`: what [`asked_level`] reads back.
pub fn accept_level(level: u32) -> String {
    format!("{MEDIA_FRAME};level={level}")
}

/// [`accept_level`] of a client that takes the frames plain ([`ACCEPT_PLAIN_FRAMES`]).
pub fn accept_plain_level(level: u32) -> String {
    format!("{ACCEPT_PLAIN_FRAMES};level={level}")
}

/// The `Accept` value of a client that takes frame streams, reads the view vocabulary up to `level`
/// and the written form of a scene up to version `scene`: what [`asked_level`] and [`asked_scene`]
/// read back.
pub fn accept_frames(level: u32, scene: u32) -> String {
    format!("{MEDIA_FRAME};level={level};scene={scene}")
}

/// One `type/subtype;params` element of an `Accept` header, quality in thousandths.
struct MediaRange<'a> {
    ty: &'a str,
    sub: &'a str,
    quality: u16,
    /// Its last `frames` parameter is `plain`.
    plain: bool,
    /// Its last `level` parameter, when that is a number.
    level: Option<u32>,
    /// Its last `scene` parameter, when that is a number.
    scene: Option<u32>,
}

impl<'a> MediaRange<'a> {
    /// The range of `accept` that decides `rep`'s quality, with how specifically it matches:
    /// the most specific one, and of equally specific ones the last.
    fn deciding(accept: &'a str, rep: Representation) -> Option<(u8, Self)> {
        let (ty, sub) = rep.media_type();
        accept
            .split(',')
            .filter_map(Self::parse)
            .filter_map(|range| range.specificity(ty, sub).map(|s| (s, range)))
            .max_by_key(|(specificity, _)| *specificity)
    }

    fn parse(text: &'a str) -> Option<Self> {
        let mut parts = text.split(';');
        let (ty, sub) = parts.next()?.trim().split_once('/')?;
        let (ty, sub) = (ty.trim(), sub.trim());
        if ty.is_empty() || sub.is_empty() || (ty == "*" && sub != "*") {
            return None;
        }
        let mut quality = 1000;
        let mut plain = false;
        let mut level = None;
        let mut scene = None;
        for param in parts {
            let Some((name, value)) = param.split_once('=') else {
                continue;
            };
            let (name, value) = (name.trim(), value.trim());
            if name.eq_ignore_ascii_case("q") {
                quality = parse_quality(value)?;
            } else if name.eq_ignore_ascii_case("frames") {
                plain = value.eq_ignore_ascii_case("plain");
            } else if name.eq_ignore_ascii_case("level") {
                level = parse_number(value);
            } else if name.eq_ignore_ascii_case("scene") {
                scene = parse_number(value);
            }
        }
        Some(Self {
            ty,
            sub,
            quality,
            plain,
            level,
            scene,
        })
    }

    /// How specifically this range matches `ty/sub`: 2 exact, 1 `type/*`, 0 `*/*`.
    fn specificity(&self, ty: &str, sub: &str) -> Option<u8> {
        if self.ty == "*" {
            Some(0)
        } else if !self.ty.eq_ignore_ascii_case(ty) {
            None
        } else if self.sub == "*" {
            Some(1)
        } else if self.sub.eq_ignore_ascii_case(sub) {
            Some(2)
        } else {
            None
        }
    }
}

/// The number of a `level` or `scene` parameter: one to nine decimal digits.
fn parse_number(text: &str) -> Option<u32> {
    let number = (1..=9).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    number.then(|| text.parse().ok()).flatten()
}

/// RFC 9110 `qvalue`: `0`, `1`, or up to three decimals. Anything else is invalid.
fn parse_quality(text: &str) -> Option<u16> {
    let (int, frac) = text.split_once('.').unwrap_or((text, ""));
    if frac.len() > 3 || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut thousandths: u16 = 0;
    for (i, digit) in frac.bytes().enumerate() {
        thousandths += u16::from(digit - b'0') * [100, 10, 1][i];
    }
    match int {
        "0" => Some(thousandths),
        "1" if thousandths == 0 => Some(1000),
        _ => None,
    }
}

/// What a frame request asks for, read from [`HEADER_MODE`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RequestMode {
    /// The whole page (header value `full`, or no header).
    #[default]
    Full,
    /// Route header and the page's first frame only (header value `frame`): no guest module, no
    /// input. The answer is flagged
    /// [`StreamFlags::FRAME_ONLY`](crate::frame::StreamFlags::FRAME_ONLY), and the server runs
    /// nothing for it but the page's loader and its first render.
    FrameOnly,
}

impl RequestMode {
    /// The header value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::FrameOnly => "frame",
        }
    }

    /// Reads the header value (`None` when the header is absent).
    pub fn from_header(value: Option<&str>) -> Result<Self, HeaderValueError> {
        match value.map(str::trim) {
            None | Some("full") => Ok(Self::Full),
            Some("frame") => Ok(Self::FrameOnly),
            Some(_) => Err(HeaderValueError::Mode),
        }
    }
}

/// A protocol header whose value could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeaderValueError {
    /// `X-Rweb-Mode` was not `full` or `frame` (`code`, a mode of protocol 1, is not one).
    Mode,
    /// `X-Rweb-Schema` was not `0x` and 16 hex digits.
    Schema(HashParseError),
}

impl fmt::Display for HeaderValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Mode => write!(f, "{HEADER_MODE} must be `full` or `frame`"),
            Self::Schema(e) => write!(f, "{HEADER_SCHEMA}: {e}"),
        }
    }
}

impl std::error::Error for HeaderValueError {}

/// Reads an [`HEADER_SCHEMA`] value.
pub fn parse_schema_header(value: &str) -> Result<SchemaHash, HeaderValueError> {
    value.trim().parse().map_err(HeaderValueError::Schema)
}

/// Why a server function name is not valid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RpcNameError {
    /// The name, or one of its `::` segments, is empty.
    Empty,
    /// A segment is not a Rust identifier made of ASCII letters, digits and `_`.
    BadSegment(String),
    /// The name is longer than [`RpcName::MAX_LEN`] bytes.
    TooLong,
}

impl fmt::Display for RpcNameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("a server function name has an empty segment"),
            Self::BadSegment(s) => write!(f, "`{s}` is not an ASCII Rust identifier"),
            Self::TooLong => write!(f, "longer than {} bytes", RpcName::MAX_LEN),
        }
    }
}

impl std::error::Error for RpcNameError {}

/// The name of a server function: its module path inside the crate and its name, joined by
/// `::` (`orders::load_order`, or `ping` at the crate root). The crate's own name is not part
/// of it, so renaming the crate does not change any RPC path.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RpcName(String);

impl RpcName {
    /// Longest accepted name, in bytes.
    pub const MAX_LEN: usize = 1024;

    /// Reads `a::b::name`. `r#` prefixes of raw identifiers are dropped.
    pub fn parse(text: &str) -> Result<Self, RpcNameError> {
        Self::from_segments(text.split("::"))
    }

    /// The name of function `fn_name` declared in the module whose `module_path!()` is
    /// `module_path` (its first segment, the crate name, is dropped).
    pub fn from_module_path(module_path: &str, fn_name: &str) -> Result<Self, RpcNameError> {
        Self::from_segments(segments(module_path).skip(1).chain([fn_name]))
    }

    fn from_segments<'a>(segments: impl Iterator<Item = &'a str>) -> Result<Self, RpcNameError> {
        let mut out = String::new();
        for segment in segments {
            let segment = segment.strip_prefix("r#").unwrap_or(segment);
            if segment.is_empty() {
                return Err(RpcNameError::Empty);
            }
            if !is_ascii_ident(segment) {
                return Err(RpcNameError::BadSegment(segment.to_owned()));
            }
            if !out.is_empty() {
                out.push_str("::");
            }
            out.push_str(segment);
            if out.len() > Self::MAX_LEN {
                return Err(RpcNameError::TooLong);
            }
        }
        if out.is_empty() {
            return Err(RpcNameError::Empty);
        }
        Ok(Self(out))
    }

    /// The name as `a::b::name`.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The URL path of the function: [`RPC_PATH_PREFIX`] then the segments joined by `/`.
    pub fn rpc_path(&self) -> String {
        format!("{RPC_PATH_PREFIX}{}", self.0.replace("::", "/"))
    }

    /// The name an RPC path addresses (`None` for anything else).
    pub fn from_rpc_path(path: &str) -> Option<Self> {
        let rest = path.strip_prefix(RPC_PATH_PREFIX)?;
        if rest.contains("::") || rest.starts_with("r#") || rest.contains("/r#") {
            return None;
        }
        Self::from_segments(rest.split('/')).ok()
    }
}

/// What `::` stands between in `path`, as [`str::split`] gives it. Every guest that calls a server
/// function holds this, and what looks for a text in a text is far more code.
fn segments(path: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(path);
    std::iter::from_fn(move || {
        let here = rest?;
        let end = here.as_bytes().windows(2).position(|two| two == b"::");
        rest = end.and_then(|at| here.get(at + 2..));
        here.get(..end.unwrap_or(here.len()))
    })
}

fn is_ascii_ident(s: &str) -> bool {
    let mut bytes = s.bytes();
    match bytes.next() {
        Some(b) if b.is_ascii_alphabetic() || b == b'_' => {}
        _ => return false,
    }
    s != "_" && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

impl fmt::Display for RpcName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for RpcName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RpcName({})", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_paths_are_canonical() {
        let hash = *blake3::hash(b"\0asm").as_bytes();
        let path = guest_path(&hash);
        assert!(path.starts_with("/_rweb/guest/"));
        assert_eq!(path.len(), "/_rweb/guest/".len() + 64);
        assert_eq!(parse_guest_path(&path), Some(hash));
        assert_eq!(parse_guest_path(&path.to_uppercase()), None);
        assert_eq!(parse_guest_path(&format!("{path}/")), None);
        assert_eq!(parse_guest_path(&format!("{path}.wasm")), None);
        assert_eq!(parse_guest_path("/_rweb/guest/"), None);
        let mut not_hex = path.clone();
        not_hex.replace_range(path.len() - 1.., "g");
        assert_eq!(parse_guest_path(&not_hex), None);
    }

    #[test]
    fn rpc_names() {
        let name = RpcName::from_module_path("my_app::pages::orders", "load_order").unwrap();
        assert_eq!(name.as_str(), "pages::orders::load_order");
        assert_eq!(name.rpc_path(), "/_rweb/rpc/pages/orders/load_order");
        assert_eq!(RpcName::from_rpc_path(&name.rpc_path()), Some(name.clone()));
        assert_eq!(RpcName::parse("pages::orders::load_order").unwrap(), name);
        assert_eq!(
            RpcName::from_module_path("my_app", "ping")
                .unwrap()
                .as_str(),
            "ping"
        );
        assert_eq!(
            RpcName::from_module_path("my_app::r#type", "r#match")
                .unwrap()
                .as_str(),
            "type::match"
        );
        for path in [
            "", "a", "a::b", "::", "::a::", "a:::b", "a::::b", "a:b", ":", "é::ü",
        ] {
            let split: Vec<_> = path.split("::").collect();
            assert_eq!(segments(path).collect::<Vec<_>>(), split, "{path}");
        }
        assert_eq!(RpcName::parse(""), Err(RpcNameError::Empty));
        assert_eq!(RpcName::parse("a::::b"), Err(RpcNameError::Empty));
        assert_eq!(
            RpcName::parse("a::b-c"),
            Err(RpcNameError::BadSegment("b-c".into()))
        );
        assert_eq!(
            RpcName::parse("_"),
            Err(RpcNameError::BadSegment("_".into()))
        );
        assert_eq!(
            RpcName::parse(&"a".repeat(2000)),
            Err(RpcNameError::TooLong)
        );
        assert_eq!(RpcName::from_rpc_path("/_rweb/rpc/a/../b"), None);
        assert_eq!(RpcName::from_rpc_path("/_rweb/rpc/a::b"), None);
        assert_eq!(RpcName::from_rpc_path("/_rweb/rpc/"), None);
        assert_eq!(RpcName::from_rpc_path("/_rweb/rpc/r#a"), None);
    }

    #[test]
    fn negotiation_follows_specificity_and_quality() {
        use Representation::*;
        let browser = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";
        assert_eq!(Representation::negotiate(Some(browser)), Some(Html));
        assert_eq!(
            Representation::negotiate(Some("application/x-rweb-frame")),
            Some(Frame)
        );
        assert_eq!(
            Representation::negotiate(Some("text/markdown")),
            Some(Markdown)
        );
        assert_eq!(Representation::negotiate(Some("*/*")), Some(Html));
        assert_eq!(
            Representation::negotiate(Some("text/markdown, */*")),
            Some(Markdown)
        );
        assert_eq!(
            Representation::negotiate(Some("text/markdown, text/html")),
            Some(Html)
        );
        assert_eq!(Representation::negotiate(None), Some(Html));
        assert_eq!(
            Representation::negotiate(Some("text/markdown;q=0.5, text/html")),
            Some(Html)
        );
        assert_eq!(
            Representation::negotiate(Some("text/*, text/html;q=0")),
            Some(Markdown)
        );
        assert_eq!(Representation::negotiate(Some("application/json")), None);
        assert_eq!(
            Representation::negotiate(Some("text/html;q=2, text/markdown;q=0.1")),
            Some(Markdown),
            "an invalid q drops its range"
        );
        assert_eq!(
            Representation::negotiate(Some("Text/Markdown; charset=utf-8")),
            Some(Markdown)
        );
    }

    #[test]
    fn what_a_client_says_it_reads_is_read_back() {
        let accept = accept_frames(6, 1);
        assert_eq!(accept, "application/x-rweb-frame;level=6;scene=1");
        assert_eq!(
            Representation::negotiate(Some(&accept)),
            Some(Representation::Frame)
        );
        assert_eq!(asked_level(Some(&accept)), Some(6));
        assert_eq!(asked_scene(Some(&accept)), Some(1));
        assert_eq!(Payloads::asked(Some(&accept)), Payloads::Zstd);
        // One says nothing of the other.
        assert_eq!(asked_scene(Some(&accept_level(6))), None);
        assert_eq!(asked_level(Some("application/x-rweb-frame;scene=1")), None);
        assert_eq!(asked_scene(None), None);
    }

    #[test]
    fn quality_values() {
        assert_eq!(parse_quality("0"), Some(0));
        assert_eq!(parse_quality("1"), Some(1000));
        assert_eq!(parse_quality("1.000"), Some(1000));
        assert_eq!(parse_quality("0.85"), Some(850));
        assert_eq!(parse_quality("1.5"), None);
        assert_eq!(parse_quality("0.1234"), None);
        assert_eq!(parse_quality("x"), None);
    }

    #[test]
    fn mode_header() {
        assert_eq!(RequestMode::from_header(None), Ok(RequestMode::Full));
        assert_eq!(
            RequestMode::from_header(Some("code")),
            Err(HeaderValueError::Mode),
            "retired"
        );
        assert_eq!(
            RequestMode::from_header(Some("full")),
            Ok(RequestMode::Full)
        );
        assert_eq!(
            RequestMode::from_header(Some("props")),
            Err(HeaderValueError::Mode)
        );
        assert_eq!(
            RequestMode::from_header(Some("frame")),
            Ok(RequestMode::FrameOnly)
        );
        for mode in [RequestMode::Full, RequestMode::FrameOnly] {
            assert_eq!(RequestMode::from_header(Some(mode.as_str())), Ok(mode));
        }
    }

    #[test]
    fn data_kinds_and_the_vary_value() {
        assert_eq!(
            DataKind::Document.frame_kind(),
            crate::frame::FrameKind::Document
        );
        assert_eq!(DataKind::Scene.frame_kind(), crate::frame::FrameKind::Scene);
        assert_eq!(DataKind::Document.token(), "document");
        assert!(VARY_PAGE.contains("X-Rweb-Purpose"));
        // The retired headers change nothing, so caches do not key on them.
        assert!(!VARY_PAGE.contains("X-Rweb-Cache"));
        assert!(!VARY_PAGE.contains("X-Rweb-Data"));
    }

    #[test]
    fn guests_header_round_trips_and_ignores_what_it_cannot_read() {
        let hash = |n: u8| {
            let mut h = [n; 32];
            h[8] = 0xEE;
            h
        };
        let mut held = HeldGuests::new();
        assert_eq!(held.to_header(), "");
        assert!(held.push(&hash(0x9f)));
        assert!(held.push(&hash(0x01)));
        assert!(held.push(&hash(0x9f)), "already in it");
        assert_eq!(held.len(), 2);
        assert_eq!(held.to_header(), "9f9f9f9f9f9f9f9f, 0101010101010101");
        assert_eq!(
            HeldGuests::from_header(Some(&held.to_header())),
            Some(held.clone())
        );
        assert!(held.contains(&hash(0x9f)) && !held.contains(&hash(0x02)));
        // Only the prefix names a module: another hash with the same first 8 bytes matches.
        let mut same_prefix = hash(0x9f);
        same_prefix[31] = 0;
        assert!(held.contains(&same_prefix));

        // Absent is none; empty is an empty list.
        assert_eq!(HeldGuests::from_header(None), None);
        assert_eq!(HeldGuests::from_header(Some("")), Some(HeldGuests::new()));
        assert_eq!(
            HeldGuests::from_header(Some(" , ,")),
            Some(HeldGuests::new())
        );
        // Not hashes: ignored, the rest still read.
        let one = HeldGuests::from_header(Some("0101010101010101")).unwrap();
        for value in [
            "0101010101010101, 9F9F9F9F9F9F9F9F",
            "zz, 0101010101010101, 01010101010101",
            "0101010101010101,9f9f9f9f9f9f9f9f9f, \u{e9}",
            " 0101010101010101 ,0101010101010101",
        ] {
            assert_eq!(
                HeldGuests::from_header(Some(value)),
                Some(one.clone()),
                "{value}"
            );
        }
        // Too many: the first 16 tokens only.
        let many: Vec<String> = (0..40u8).map(|n| format!("{n:02x}").repeat(8)).collect();
        let read = HeldGuests::from_header(Some(&many.join(","))).unwrap();
        assert_eq!(read.len(), HeldGuests::MAX_MODULES);
        assert!(read.contains(&[0x0f; 32]) && !read.contains(&[0x10; 32]));
        let mut full = HeldGuests::new();
        for n in 0..16u8 {
            assert!(full.push(&[n; 32]));
        }
        assert!(!full.push(&[16; 32]), "a full list takes no more");
        assert!(full.to_header().len() <= HeldGuests::MAX_HEADER_BYTES);
        // Too long: ignored whole, as if absent.
        let long = format!(
            "0101010101010101,{}",
            " ".repeat(HeldGuests::MAX_HEADER_BYTES)
        );
        assert_eq!(HeldGuests::from_header(Some(&long)), None);
        assert!(VARY_PAGE.contains("X-Rweb-Guests"));
    }

    #[test]
    fn schema_header() {
        assert_eq!(
            parse_schema_header(" 0x8F2A19C04411B002 "),
            Ok(SchemaHash::from_u64(0x8F2A_19C0_4411_B002))
        );
        assert!(matches!(
            parse_schema_header("8F2A"),
            Err(HeaderValueError::Schema(_))
        ));
    }
}
