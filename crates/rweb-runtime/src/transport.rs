//! The network side: one trait an embedder implements to make HTTP requests, and everything the
//! runtime does over it, treating every byte that comes back as hostile.
//!
//! - [`Fetcher`]: request in, status, headers and a stream of body chunks out. Embedders bring
//!   their own (the browser's `fetch`, a native HTTP client; see the `native` feature).
//! - [`PageStream`]: a page response decoded frame by frame as its chunks arrive, so the code
//!   frame is compiled while the props frame is still on its way.
//! - [`fetch_symbols`]: items a manifest names that neither the stream nor the cache has, from
//!   the symbol endpoint, deduplicated, bounded in count and size, each verified by its hash.
//! - [`rpc_exchange`]: one server function call over HTTP, with typed failures and the `409`
//!   code stream decoded.
//!
//! A wrong hash, a malformed stream or an oversized body is an error value; nothing from a
//! failed exchange reaches the symbol cache.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::fmt;
use std::pin::Pin;
use std::rc::Rc;

use futures_core::Stream;
use rweb::data::PageData;
use rweb::rpc::RpcError;
use rweb_protocol::cookie::SiteContext;
use rweb_protocol::frame::{Compressed, StreamFlags};
use rweb_protocol::http::{self, DataKind, DataKinds, RequestMode};
use rweb_protocol::payload::{CodeBundle, GuestInput, GuestModule, RouteHeader, ServerError};
use rweb_protocol::{
    CacheDigest, Frame, FrameDecoder, FrameLimits, RpcName, SchemaHash, SymbolHash,
};

use crate::limits::RuntimeLimits;

/// A boxed future that need not be `Send` (the runtime is single-threaded per tab).
pub use rweb_host::LocalFuture;

/// A response body: chunks as they arrive.
pub type Body = Pin<Box<dyn Stream<Item = Result<Vec<u8>, FetchError>>>>;

/// A request method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// `GET`.
    Get,
    /// `POST`.
    Post,
}

/// Whether a request carries cookies. A fetcher with a cookie jar (the native fetcher given one,
/// feature `native`) follows it; the browser's `fetch` (feature `web`) leaves cookies to the
/// host browser, whose default sends them to the page's own origin only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Credentials {
    /// The jar's cookies for the URL go with it, matched for this kind of request, and the
    /// response's `Set-Cookie` headers are stored. Every request to the page's own origin other
    /// than a navigation: symbol and asset fetches, server function calls and `OriginHttp`
    /// requests.
    Include(SiteContext),
    /// A navigation's request for a page: the jar's cookies go as with `Include`, and the
    /// `Set-Cookie` headers of the redirects it passes and of a frame stream answer are
    /// stored; a final answer that is not a frame stream (an HTML page, say) stores nothing,
    /// because the runtime does not show it: whatever shows that page asks for it again with
    /// cookies of its own. The context says who started the navigation (see
    /// [`SiteContext`]).
    Navigation(SiteContext),
    /// A request for a page fetched ahead of a navigation the user may start (see
    /// [`crate::ahead`]): the jar's cookies go exactly as with the navigation's `Navigation`,
    /// and none of the answer's `Set-Cookie` headers are stored: a page the user did not open
    /// sets nothing; the navigation's own request, if it comes, stores what it gets.
    Ahead(SiteContext),
    /// No cookies go, and none are stored from the response: `CrossOriginHttp` requests.
    Omit,
}

/// An HTTP request the runtime asks its [`Fetcher`] to make.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// The method.
    pub method: Method,
    /// The absolute URL: the origin followed by the path and query.
    pub url: String,
    /// Header names (lowercase) and values.
    pub headers: Vec<(String, String)>,
    /// The body (empty for `GET`).
    pub body: Vec<u8>,
    /// Whether cookies go with it.
    pub credentials: Credentials,
    /// Whether sending it twice has the effect of sending it once, beyond what its method
    /// says: a server function call marked `#[server(idempotent)]`. A fetcher that keeps
    /// connections sends a `GET` or such a request once more when a kept connection failed it
    /// before any byte of the answer arrived, and no other.
    pub idempotent: bool,
}

impl Request {
    /// The value of header `name` (case-insensitive), if present.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// An HTTP response: status and headers at once, the body as a stream.
pub struct Response {
    /// The URL it answers: the request's, or where the redirects the fetcher followed ended
    /// (see [`Fetcher`]).
    pub url: String,
    /// The status code.
    pub status: u16,
    /// Header names and values.
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: Body,
    /// Whether it came on a connection kept from an earlier request (`Some(true)`) or on a
    /// new one (`Some(false)`); `None` from a fetcher that cannot tell (the browser's
    /// `fetch`). When redirects were followed, it is the last hop's.
    pub reused: Option<bool>,
}

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Response")
            .field("url", &self.url)
            .field("status", &self.status)
            .field("headers", &self.headers)
            .field("reused", &self.reused)
            .finish_non_exhaustive()
    }
}

impl Response {
    /// The value of header `name` (case-insensitive), if present.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// A request that did not complete: no connection, a reset, a body cut short.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchError(pub String);

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FetchError {}

/// What the runtime makes HTTP requests with. Implementations need not be `Send`; the runtime
/// polls the futures on the thread that owns the tab.
///
/// A fetcher may follow redirects to the request's own origin (the native one does, for
/// `GET`); the [`Response::url`] it returns then names where they ended, which must be on the
/// request's origin. A redirect to another origin comes back as the `3xx` it is, with its
/// `location`, for the embedder to decide.
pub trait Fetcher {
    /// Sends `request`; resolves when the status and headers are in.
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>>;
}

/// A clock the embedder gives the runtime ([`crate::Runtime::with_clock`]): the time since a
/// fixed point. The core has none of its own; without one, logged events carry no time.
pub type Clock = Rc<dyn Fn() -> std::time::Duration>;

/// The most entries a tab's transfer log keeps (older ones go first).
pub const MAX_TRANSFER_LOG: usize = 256;

/// One entry of a tab's transfer log ([`TransferStats::log`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferEvent {
    /// When it happened, by the runtime's clock (none without one).
    pub at: Option<std::time::Duration>,
    /// What happened.
    pub kind: TransferKind,
}

/// What a [`TransferEvent`] records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransferKind {
    /// A request was sent.
    Request {
        /// Its URL.
        url: String,
    },
    /// A request's answer began: its status and headers arrived.
    Answer {
        /// The URL that answered (after the redirects the fetcher followed).
        url: String,
        /// Its status.
        status: u16,
        /// Whether it came on a connection kept from an earlier request (see
        /// [`Response::reused`]; `None` when the fetcher cannot tell).
        reused: Option<bool>,
    },
    /// A frame of a page or conflict stream arrived whole.
    Frame {
        /// The frame's kind (`route header`, `code`, `props`, `deferred code`, `delta`,
        /// `guest module`, `guest input`, `first frame`, `document`, `scene`, `guest bytes`,
        /// `server error`).
        kind: &'static str,
        /// The bytes it took on the wire (the stream's header included, for the first).
        bytes: usize,
    },
    /// A page's guest module was had, verified: where its bytes came from.
    Module {
        /// Where.
        from: crate::guest::ModuleFrom,
        /// Its size, in bytes (uncompressed).
        bytes: usize,
    },
}

/// Bytes received and requests made, for one tab (shared by every exchange it makes), and a
/// bounded log of its requests and frames.
#[derive(Clone, Default)]
pub struct TransferStats {
    received: Rc<Cell<u64>>,
    requests: Rc<Cell<u64>>,
    log: Rc<std::cell::RefCell<std::collections::VecDeque<TransferEvent>>>,
    clock: Option<Clock>,
}

impl fmt::Debug for TransferStats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TransferStats")
            .field("received", &self.received.get())
            .field("requests", &self.requests.get())
            .field("clock", &self.clock.is_some())
            .finish_non_exhaustive()
    }
}

impl TransferStats {
    /// Empty counters whose log entries are timed by `clock`.
    pub fn with_clock(clock: Option<Clock>) -> Self {
        Self {
            clock,
            ..Self::default()
        }
    }

    /// Body bytes received so far.
    pub fn bytes_received(&self) -> u64 {
        self.received.get()
    }

    /// Requests made so far.
    pub fn requests(&self) -> u64 {
        self.requests.get()
    }

    /// The latest requests and frames, oldest first (at most [`MAX_TRANSFER_LOG`]).
    pub fn log(&self) -> Vec<TransferEvent> {
        self.log.borrow().iter().cloned().collect()
    }

    fn add_bytes(&self, n: usize) {
        self.received.set(self.received.get() + n as u64);
    }

    pub(crate) fn add_request(&self, url: &str) {
        self.requests.set(self.requests.get() + 1);
        self.record(TransferKind::Request {
            url: url.to_owned(),
        });
    }

    pub(crate) fn add_answer(&self, response: &Response) {
        self.record(TransferKind::Answer {
            url: response.url.clone(),
            status: response.status,
            reused: response.reused,
        });
    }

    pub(crate) fn add_module(&self, from: crate::guest::ModuleFrom, bytes: usize) {
        self.record(TransferKind::Module { from, bytes });
    }

    fn record(&self, kind: TransferKind) {
        let at = self.clock.as_ref().map(|now| now());
        let mut log = self.log.borrow_mut();
        if log.len() >= MAX_TRANSFER_LOG {
            log.pop_front();
        }
        log.push_back(TransferEvent { at, kind });
    }
}

/// Why loading code or data failed. Every variant says what came back; none is a panic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadError {
    /// The request did not complete.
    Fetch(String),
    /// The server answered with an unexpected status.
    Status {
        /// The status.
        status: u16,
        /// What was requested.
        url: String,
    },
    /// The response is not a frame stream (wrong `Content-Type`).
    NotFrames {
        /// The URL that answered (after the redirects the fetcher followed).
        url: String,
        /// Its `Content-Type`, as sent.
        content_type: String,
    },
    /// A page request was redirected to another origin, which the fetcher does not follow.
    Redirect {
        /// The URL that answered with the redirect.
        url: String,
        /// The status (`301`, `302`, `303`, `307` or `308`).
        status: u16,
        /// The `Location` header, as sent (it may be relative to `url`).
        location: String,
    },
    /// The frame stream is malformed or breaks a limit.
    Frames(String),
    /// A compressed payload does not decompress to its declared length.
    Decompress(String),
    /// An item's source does not hash to the hash it was requested or sent under.
    HashMismatch(SymbolHash),
    /// More items are missing than one load may fetch.
    TooManySymbols {
        /// How many are missing.
        missing: usize,
        /// The bound.
        limit: usize,
    },
    /// A body is larger than its bound.
    TooLarge {
        /// What was being read.
        what: &'static str,
        /// The bound in bytes.
        limit: usize,
    },
    /// An item source is not UTF-8.
    NotUtf8(SymbolHash),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fetch(m) => write!(f, "the request failed: {m}"),
            Self::Status { status, url } => write!(f, "{url} answered {status}"),
            Self::NotFrames { content_type, .. } => {
                write!(f, "the response is `{content_type}`, not a frame stream")
            }
            Self::Redirect {
                status, location, ..
            } => write!(f, "it redirects ({status}) to `{location}`, another origin"),
            Self::Frames(m) => write!(f, "the frame stream is malformed: {m}"),
            Self::Decompress(m) => write!(f, "a code frame does not decompress: {m}"),
            Self::HashMismatch(h) => write!(f, "the source sent for item {h} does not hash to it"),
            Self::TooManySymbols { missing, limit } => write!(
                f,
                "{missing} items are missing, more than the {limit} one load may fetch"
            ),
            Self::TooLarge { what, limit } => write!(f, "{what} is larger than {limit} bytes"),
            Self::NotUtf8(h) => write!(f, "the source sent for item {h} is not UTF-8"),
        }
    }
}

impl std::error::Error for LoadError {}

/// Reads the next chunk of `body`.
pub async fn next_chunk(body: &mut Body) -> Option<Result<Vec<u8>, FetchError>> {
    std::future::poll_fn(|cx| body.as_mut().poll_next(cx)).await
}

/// Reads all of `body`, failing past `limit` bytes.
pub async fn read_body(
    body: &mut Body,
    limit: usize,
    what: &'static str,
    stats: &TransferStats,
) -> Result<Vec<u8>, LoadError> {
    let mut out = Vec::new();
    while let Some(chunk) = next_chunk(body).await {
        let chunk = chunk.map_err(|e| LoadError::Fetch(e.0))?;
        stats.add_bytes(chunk.len());
        if out.len() + chunk.len() > limit {
            return Err(LoadError::TooLarge { what, limit });
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Decompresses a zstd payload to exactly its declared length.
pub fn decompress(c: &Compressed, limits: &FrameLimits) -> Result<Vec<u8>, LoadError> {
    use std::io::Read;
    let declared = c.uncompressed_len as usize;
    if declared > limits.max_uncompressed_bytes as usize {
        return Err(LoadError::TooLarge {
            what: "a compressed frame's declared length",
            limit: limits.max_uncompressed_bytes as usize,
        });
    }
    // The window is bounded too, so a hostile frame header cannot make the decoder reserve
    // more than the declared payload (plus the format's minimum window).
    let window = (declared as u64).max(1 << 20);
    let mut decoder =
        ruzstd::decoding::StreamingDecoder::new_with_max_window_size(&c.bytes[..], window)
            .map_err(|e| LoadError::Decompress(e.to_string()))?;
    let mut out = Vec::with_capacity(declared.min(1 << 20));
    let read = (&mut decoder)
        .take(declared as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|e| LoadError::Decompress(e.to_string()))?;
    if read != declared {
        return Err(LoadError::Decompress(format!(
            "it decompressed to {}{read} bytes, not the {declared} it declared",
            if read > declared { "more than " } else { "" }
        )));
    }
    Ok(out)
}

/// The request for a page: `GET` with the frame media type, the cache digest, the mode, the
/// kinds of page the client draws from data (`drawn`; no header when none) and, for a client
/// that runs guest modules, those of the origin it holds (`held`, on a full request only; no
/// header without it), as a navigation started in cookie context `site`.
#[allow(clippy::too_many_arguments)]
pub fn page_request(
    origin: &str,
    path: &str,
    digest: &CacheDigest,
    mode: RequestMode,
    drawn: DataKinds,
    held: Option<&http::HeldGuests>,
    site: SiteContext,
) -> Request {
    let mut headers = vec![
        ("accept".into(), http::MEDIA_FRAME.into()),
        (http::HEADER_CACHE.into(), digest.to_header()),
        (http::HEADER_MODE.into(), mode.as_str().into()),
    ];
    if let Some(value) = drawn.to_header() {
        headers.push((http::HEADER_DATA.into(), value));
    }
    if let Some(held) = held.filter(|_| mode == RequestMode::Full) {
        headers.push((http::HEADER_GUESTS.into(), held.to_header()));
    }
    Request {
        method: Method::Get,
        url: format!("{origin}{path}"),
        headers,
        body: Vec::new(),
        credentials: Credentials::Navigation(site),
        idempotent: false,
    }
}

/// One decoded unit of a page or conflict stream.
#[derive(Clone, Debug, PartialEq)]
pub enum StreamItem {
    /// The route header: what the page needs.
    Header(RouteHeader),
    /// The code bundle, decompressed and with every item verified.
    Code(CodeBundle),
    /// The postcard bytes of the props.
    Props(Vec<u8>),
    /// Deferred code, decompressed and verified.
    DeferredCode(CodeBundle),
    /// The postcard bytes of a stream update.
    Delta(Vec<u8>),
    /// The guest module the server offers for the page (`GUEST_MODULE`), first.
    GuestModule(GuestModule),
    /// That module's input for the page (`GUEST_INPUT`), right before the props.
    GuestInput(GuestInput),
    /// The page's first frame, rendered by the server (`FIRST_FRAME_ZSTD`): the bytes of a
    /// view snapshot batch, decompressed but not yet applied to a tree.
    FirstFrame(Vec<u8>),
    /// The announced guest module's bytes (`GUEST_BYTES_ZSTD`), the stream's last frame, as
    /// they came: still compressed, and not checked against the announcement yet (see
    /// [`crate::Runtime::accept_streamed_module`]).
    GuestBytes(Compressed),
    /// A document or scene page's data (`DOCUMENT_ZSTD`, `SCENE_ZSTD`), decompressed and
    /// decoded: the value the page renders, drawn without its code.
    Data {
        /// The value.
        data: PageData,
        /// Its encoded size (the frame's payload decompressed).
        bytes: usize,
    },
    /// The server failed after the header (the stream ends here).
    ServerError(ServerError),
    /// A code bundle or deferred code, dropped as it came ([`PageStream::drop_code`]): never
    /// decompressed or decoded.
    CodeDropped {
        /// Its compressed size.
        bytes: usize,
    },
}

/// A frame stream decoded as its chunks arrive. See the module documentation.
pub struct PageStream {
    url: String,
    body: Body,
    decoder: FrameDecoder,
    pending: Vec<u8>,
    limits: FrameLimits,
    stats: TransferStats,
    ended: bool,
    /// Wire bytes of the frame being decoded so far.
    frame_bytes: usize,
    /// Whether code frames are dropped unread ([`PageStream::drop_code`]).
    drop_code: bool,
}

impl fmt::Debug for PageStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PageStream")
            .field("pending", &self.pending.len())
            .field("ended", &self.ended)
            .finish_non_exhaustive()
    }
}

impl PageStream {
    /// Decodes `response`, which must be a frame stream.
    pub fn new(
        response: Response,
        limits: FrameLimits,
        stats: TransferStats,
    ) -> Result<Self, LoadError> {
        let content_type = response.header("content-type").unwrap_or("").to_owned();
        let media = content_type.split(';').next().unwrap_or("").trim();
        if !media.eq_ignore_ascii_case(http::MEDIA_FRAME) {
            return Err(LoadError::NotFrames {
                url: response.url,
                content_type,
            });
        }
        Ok(Self {
            url: response.url,
            body: response.body,
            decoder: FrameDecoder::new(limits),
            pending: Vec::new(),
            limits,
            stats,
            ended: false,
            frame_bytes: 0,
            drop_code: false,
        })
    }

    /// From now on, gives a code bundle or deferred code as [`StreamItem::CodeDropped`]:
    /// for a reader that runs no interpreted code, which then never decompresses or keeps it.
    pub fn drop_code(&mut self) {
        self.drop_code = true;
    }

    /// The URL that answered with it.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The stream's flags, once its header is in.
    pub fn flags(&self) -> StreamFlags {
        self.decoder.flags()
    }

    /// The next item, `Ok(None)` at a well-formed end.
    pub async fn next(&mut self) -> Result<Option<StreamItem>, LoadError> {
        loop {
            if !self.pending.is_empty() {
                let mut input = &self.pending[..];
                let frame = self
                    .decoder
                    .feed(&mut input)
                    .map_err(|e| LoadError::Frames(e.to_string()))?;
                let used = self.pending.len() - input.len();
                self.pending.drain(..used);
                self.frame_bytes += used;
                if let Some(frame) = frame {
                    self.stats.record(TransferKind::Frame {
                        kind: frame_kind(&frame),
                        bytes: std::mem::take(&mut self.frame_bytes),
                    });
                    return self.item(frame).map(Some);
                }
            }
            if self.ended {
                if !self.pending.is_empty() {
                    return Err(LoadError::Frames("bytes after the last frame".into()));
                }
                self.decoder
                    .finish()
                    .map_err(|e| LoadError::Frames(e.to_string()))?;
                return Ok(None);
            }
            match next_chunk(&mut self.body).await {
                Some(Ok(chunk)) => {
                    self.stats.add_bytes(chunk.len());
                    self.pending.extend_from_slice(&chunk);
                }
                Some(Err(e)) => return Err(LoadError::Fetch(e.0)),
                None => self.ended = true,
            }
        }
    }

    fn item(&self, frame: Frame) -> Result<StreamItem, LoadError> {
        Ok(match frame {
            Frame::CodeBundle(c) | Frame::DeferredCode(c) if self.drop_code => {
                StreamItem::CodeDropped {
                    bytes: c.bytes.len(),
                }
            }
            Frame::RouteHeader(h) => StreamItem::Header(h),
            Frame::CodeBundle(c) => StreamItem::Code(self.bundle(&c)?),
            Frame::InitialProps(p) => StreamItem::Props(p),
            Frame::DeferredCode(c) => StreamItem::DeferredCode(self.bundle(&c)?),
            Frame::StreamDelta(d) => StreamItem::Delta(d),
            Frame::GuestModule(g) => StreamItem::GuestModule(g),
            Frame::GuestInput(i) => StreamItem::GuestInput(i),
            Frame::FirstFrame(c) => StreamItem::FirstFrame(decompress(&c, &self.limits)?),
            Frame::Document(c) => self.data(DataKind::Document, &c)?,
            Frame::Scene(c) => self.data(DataKind::Scene, &c)?,
            Frame::GuestBytes(c) => StreamItem::GuestBytes(c),
            Frame::ServerError(e) => StreamItem::ServerError(e),
        })
    }

    fn data(&self, kind: DataKind, c: &Compressed) -> Result<StreamItem, LoadError> {
        let bytes = decompress(c, &self.limits)?;
        let data = PageData::decode(kind, &bytes).map_err(|e| LoadError::Frames(e.to_string()))?;
        Ok(StreamItem::Data {
            data,
            bytes: bytes.len(),
        })
    }

    fn bundle(&self, c: &Compressed) -> Result<CodeBundle, LoadError> {
        let bytes = decompress(c, &self.limits)?;
        CodeBundle::decode(&bytes, &self.limits).map_err(|e| LoadError::Frames(e.to_string()))
    }
}

/// The name a frame has in the transfer log.
fn frame_kind(frame: &Frame) -> &'static str {
    match frame {
        Frame::RouteHeader(_) => "route header",
        Frame::CodeBundle(_) => "code",
        Frame::InitialProps(_) => "props",
        Frame::DeferredCode(_) => "deferred code",
        Frame::StreamDelta(_) => "delta",
        Frame::GuestModule(_) => "guest module",
        Frame::GuestInput(_) => "guest input",
        Frame::FirstFrame(_) => "first frame",
        Frame::Document(_) => "document",
        Frame::Scene(_) => "scene",
        Frame::GuestBytes(_) => "guest bytes",
        Frame::ServerError(_) => "server error",
    }
}

/// Opens the page at `path` on `origin`, as a navigation started in cookie context `site`.
/// A non-`200` status is an error unless the body is a frame stream (a loader failure after
/// the code is a `SERVER_ERROR` frame in a `200`); a redirect the fetcher did not follow (to
/// another origin) is [`LoadError::Redirect`]. The stream's [`PageStream::url`] says where
/// the redirects the fetcher followed ended; one that ended on another origin is an error.
#[allow(clippy::too_many_arguments)]
pub async fn open_page(
    fetcher: &dyn Fetcher,
    origin: &str,
    path: &str,
    digest: &CacheDigest,
    mode: RequestMode,
    drawn: DataKinds,
    held: Option<&http::HeldGuests>,
    site: SiteContext,
    limits: &RuntimeLimits,
    stats: &TransferStats,
) -> Result<PageStream, LoadError> {
    let request = page_request(origin, path, digest, mode, drawn, held, site);
    open_request(fetcher, origin, request, limits, stats).await
}

/// The request for the frame-only answer of `path` on `origin` that a tab makes ahead of a
/// navigation the user may start (see [`crate::ahead`]), as a navigation started in cookie
/// context `site`: marked with [`http::HEADER_PURPOSE`], carrying the cookies that navigation
/// would carry and storing none ([`Credentials::Ahead`]), and no other header than a page
/// request carries (no cache digest, no data kinds: a frame-only answer does not depend on
/// them).
pub fn ahead_request(origin: &str, path: &str, site: SiteContext) -> Request {
    Request {
        method: Method::Get,
        url: format!("{origin}{path}"),
        headers: vec![
            ("accept".into(), http::MEDIA_FRAME.into()),
            (
                http::HEADER_MODE.into(),
                RequestMode::FrameOnly.as_str().into(),
            ),
            (http::HEADER_PURPOSE.into(), http::PURPOSE_AHEAD.into()),
        ],
        body: Vec::new(),
        credentials: Credentials::Ahead(site),
        idempotent: false,
    }
}

/// Sends `request` (a page request of `origin`) and opens its answer as [`open_page`] does.
pub(crate) async fn open_request(
    fetcher: &dyn Fetcher,
    origin: &str,
    request: Request,
    limits: &RuntimeLimits,
    stats: &TransferStats,
) -> Result<PageStream, LoadError> {
    let url = request.url.clone();
    stats.add_request(&url);
    let response = fetcher
        .fetch(request)
        .await
        .map_err(|e| LoadError::Fetch(e.0))?;
    stats.add_answer(&response);
    let answered = rweb_protocol::url::parse_url(&response.url).map(|u| u.origin());
    if !answered
        .as_ref()
        .is_ok_and(|o| o.eq_ignore_ascii_case(origin))
    {
        return Err(LoadError::Fetch(format!(
            "`{url}` was answered from `{}`, which is not on its origin",
            response.url.chars().take(200).collect::<String>()
        )));
    }
    if matches!(response.status, 301 | 302 | 303 | 307 | 308)
        && let Some(location) = response.header("location")
    {
        return Err(LoadError::Redirect {
            url: response.url.clone(),
            status: response.status,
            location: location.to_owned(),
        });
    }
    if response.status != 200 {
        return Err(LoadError::Status {
            status: response.status,
            url: response.url,
        });
    }
    PageStream::new(response, limits.frames, stats.clone())
}

/// The URL of asset `src` (a 3D model, say) on `origin`: `src` must be an absolute path on
/// the page's own origin (`/models/a.glb`). Anything else (another origin, a scheme, a
/// relative path, control characters) is refused: a page reaches other origins only through
/// capabilities.
pub fn asset_url(origin: &str, src: &str) -> Result<String, String> {
    let ok = src.starts_with('/')
        && !src.starts_with("//")
        && src.len() <= 2048
        && !src
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\');
    if ok {
        Ok(format!("{origin}{src}"))
    } else {
        Err(format!(
            "`{src}` is not a path on the page's origin (models load from `/...` paths only)"
        ))
    }
}

/// Fetches asset `src` from `origin` (see [`asset_url`]): a `GET`, `200` only, at most
/// `limit` bytes.
pub async fn fetch_asset(
    fetcher: &dyn Fetcher,
    origin: &str,
    src: &str,
    limit: usize,
    stats: &TransferStats,
) -> Result<Vec<u8>, LoadError> {
    let url = asset_url(origin, src).map_err(LoadError::Fetch)?;
    stats.add_request(&url);
    let mut response = fetcher
        .fetch(Request {
            method: Method::Get,
            url: url.clone(),
            headers: Vec::new(),
            body: Vec::new(),
            credentials: Credentials::Include(SiteContext::SameSite),
            idempotent: false,
        })
        .await
        .map_err(|e| LoadError::Fetch(e.0))?;
    stats.add_answer(&response);
    if response.status != 200 {
        return Err(LoadError::Status {
            status: response.status,
            url,
        });
    }
    read_body(&mut response.body, limit, "a model", stats).await
}

/// Fetches the sources of `hashes` from the symbol endpoint of `origin`: deduplicated, at most
/// `limits.max_symbol_fetches` of them, each at most `limits.max_symbol_bytes`, each verified.
/// One failure fails the whole set (nothing is returned to be cached).
pub async fn fetch_symbols(
    fetcher: &dyn Fetcher,
    origin: &str,
    hashes: &[SymbolHash],
    limits: &RuntimeLimits,
    stats: &TransferStats,
) -> Result<Vec<(SymbolHash, String)>, LoadError> {
    let unique: BTreeSet<SymbolHash> = hashes.iter().copied().collect();
    if unique.len() > limits.max_symbol_fetches {
        return Err(LoadError::TooManySymbols {
            missing: unique.len(),
            limit: limits.max_symbol_fetches,
        });
    }
    let mut out = Vec::with_capacity(unique.len());
    for hash in unique {
        let url = format!("{origin}{}", http::symbol_path(&hash));
        stats.add_request(&url);
        let mut response = fetcher
            .fetch(Request {
                method: Method::Get,
                url: url.clone(),
                headers: Vec::new(),
                body: Vec::new(),
                credentials: Credentials::Include(SiteContext::SameSite),
                idempotent: false,
            })
            .await
            .map_err(|e| LoadError::Fetch(e.0))?;
        stats.add_answer(&response);
        if response.status != 200 {
            return Err(LoadError::Status {
                status: response.status,
                url,
            });
        }
        let bytes = read_body(
            &mut response.body,
            limits.max_symbol_bytes,
            "an item source",
            stats,
        )
        .await?;
        if !hash.verifies(&bytes) {
            return Err(LoadError::HashMismatch(hash));
        }
        let source = String::from_utf8(bytes).map_err(|_| LoadError::NotUtf8(hash))?;
        out.push((hash, source));
    }
    Ok(out)
}

/// The code a `409` carried: the conflict stream's header and bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictCode {
    /// The route header (target: the function's name; no entry).
    pub header: RouteHeader,
    /// The bundled items (may be empty when the digest claimed them all).
    pub bundle: CodeBundle,
    /// The server's current schema hash, from `X-Rweb-Schema`.
    pub current: Option<SchemaHash>,
}

/// The SDK's [`RpcTransport`](rweb::rpc::RpcTransport) over a [`Fetcher`], for compiled
/// (native) client code: [`rweb::rpc::call`] and compiled stubs reach the server through it once
/// it is installed for the thread with [`ServerRpc::install`].
///
/// Compiled code cannot take new code, so a `409` is the error
/// [`RpcError::SchemaConflict`] with the server's current schema, which the transport also
/// records for [`schema_of`](rweb::rpc::RpcTransport::schema_of). Interpreted pages do not use
/// this: their calls go through their tab, which upgrades them.
pub struct ServerRpc {
    fetcher: Rc<dyn Fetcher>,
    origin: String,
    limits: RuntimeLimits,
    stats: TransferStats,
    schemas: Rc<std::cell::RefCell<std::collections::HashMap<String, SchemaHash>>>,
}

impl ServerRpc {
    /// Calls to `origin` through `fetcher`, within `limits`.
    pub fn new(fetcher: Rc<dyn Fetcher>, origin: impl Into<String>, limits: RuntimeLimits) -> Self {
        ServerRpc {
            fetcher,
            origin: origin.into(),
            limits,
            stats: TransferStats::default(),
            schemas: Default::default(),
        }
    }

    /// Records the schema hash of server function `name`, as the build step knows it.
    pub fn with_schema(self, name: &RpcName, schema: SchemaHash) -> Self {
        self.schemas.borrow_mut().insert(name.to_string(), schema);
        self
    }

    /// What the calls received.
    pub fn stats(&self) -> &TransferStats {
        &self.stats
    }

    /// Installs `this` as the thread's transport; returns the one it replaced.
    pub fn install(this: Rc<ServerRpc>) -> Option<Rc<dyn rweb::rpc::RpcTransport>> {
        rweb::rpc::__runtime_only_set_transport(Some(this))
    }
}

impl rweb::rpc::RpcTransport for ServerRpc {
    fn schema_of(&self, name: &RpcName) -> Option<SchemaHash> {
        self.schemas.borrow().get(&name.to_string()).copied()
    }

    fn send(&self, request: rweb::rpc::RpcRequest) -> rweb::rpc::RpcFuture {
        let fetcher = self.fetcher.clone();
        let origin = self.origin.clone();
        let limits = self.limits;
        let stats = self.stats.clone();
        let schemas = self.schemas.clone();
        Box::pin(async move {
            let outcome = rpc_exchange(
                &*fetcher,
                &origin,
                &request.name,
                request.schema,
                request.body,
                request.idempotent,
                None,
                &limits,
                &stats,
            )
            .await?;
            match outcome {
                RpcOutcome::Reply(bytes) => Ok(bytes),
                RpcOutcome::Conflict(code) => {
                    if let Some(current) = code.current {
                        schemas
                            .borrow_mut()
                            .insert(request.name.to_string(), current);
                    }
                    Err(RpcError::SchemaConflict {
                        current: code.current,
                    })
                }
            }
        })
    }
}

/// How a server function exchange ended, when it ended with an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RpcOutcome {
    /// `200`: the postcard bytes of the function's `Result`.
    Reply(Vec<u8>),
    /// `409`: the client's code is stale; this is the new code.
    Conflict(ConflictCode),
}

/// One server function exchange: `POST` the argument bytes with the schema hash and the cache
/// digest, and read the answer within the response bound. `idempotent` says the function was
/// declared `#[server(idempotent)]` ([`Request::idempotent`]). Failures are typed
/// [`RpcError`]s.
#[allow(clippy::too_many_arguments)]
pub async fn rpc_exchange(
    fetcher: &dyn Fetcher,
    origin: &str,
    name: &RpcName,
    schema: SchemaHash,
    body: Vec<u8>,
    idempotent: bool,
    digest: Option<&CacheDigest>,
    limits: &RuntimeLimits,
    stats: &TransferStats,
) -> Result<RpcOutcome, RpcError> {
    let mut headers = vec![
        ("content-type".to_owned(), http::MEDIA_RPC.to_owned()),
        (http::HEADER_SCHEMA.to_owned(), schema.to_string()),
    ];
    if let Some(d) = digest {
        headers.push((http::HEADER_CACHE.to_owned(), d.to_header()));
    }
    let url = format!("{origin}{}", name.rpc_path());
    stats.add_request(&url);
    let response = fetcher
        .fetch(Request {
            method: Method::Post,
            url,
            headers,
            body,
            credentials: Credentials::Include(SiteContext::SameSite),
            idempotent,
        })
        .await
        .map_err(|e| RpcError::Transport(e.0))?;
    stats.add_answer(&response);
    let current = response
        .header(http::HEADER_SCHEMA)
        .and_then(|v| http::parse_schema_header(v).ok());
    match response.status {
        200 => {
            let mut body = response.body;
            let bytes = read_body(
                &mut body,
                limits.max_rpc_response_bytes,
                "a server function response",
                stats,
            )
            .await
            .map_err(|e| RpcError::Transport(e.to_string()))?;
            Ok(RpcOutcome::Reply(bytes))
        }
        http::STATUS_SCHEMA_CONFLICT => {
            let mut stream = PageStream::new(response, limits.frames, stats.clone())
                .map_err(|e| RpcError::Transport(e.to_string()))?;
            let mut header = None;
            let mut bundle = CodeBundle::default();
            loop {
                match stream.next().await {
                    Ok(Some(StreamItem::Header(h))) => header = Some(h),
                    Ok(Some(StreamItem::Code(b))) => bundle = b,
                    Ok(Some(StreamItem::ServerError(e))) => {
                        return Err(RpcError::Server {
                            status: e.status,
                            message: e.message,
                        });
                    }
                    Ok(Some(_)) => {
                        return Err(RpcError::Transport(
                            "a conflict stream carried more than code".into(),
                        ));
                    }
                    Ok(None) => break,
                    Err(e) => return Err(RpcError::Transport(e.to_string())),
                }
            }
            let header = header
                .ok_or_else(|| RpcError::Transport("a conflict stream had no header".into()))?;
            if header.target != name.as_str() || header.entry.is_some() {
                return Err(RpcError::Transport(format!(
                    "the conflict stream is for `{}`, not `{name}`",
                    header.target
                )));
            }
            Ok(RpcOutcome::Conflict(ConflictCode {
                header,
                bundle,
                current,
            }))
        }
        status => {
            let mut body = response.body;
            // Error bodies are short plain text; anything longer is cut, not trusted.
            let bytes = read_body(&mut body, 4096, "an error body", stats)
                .await
                .unwrap_or_default();
            Err(RpcError::Server {
                status,
                message: String::from_utf8_lossy(&bytes).into_owned(),
            })
        }
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    //! A [`Fetcher`] made of canned responses, with gates a test opens by hand.

    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::task::{Poll, Waker};

    /// A body whose chunks a test pushes in by hand.
    #[derive(Clone, Default)]
    pub struct Pipe(Rc<RefCell<PipeState>>);

    #[derive(Default)]
    pub struct PipeState {
        chunks: VecDeque<Vec<u8>>,
        closed: bool,
        waker: Option<Waker>,
    }

    impl Pipe {
        pub fn push(&self, bytes: &[u8]) {
            let mut s = self.0.borrow_mut();
            s.chunks.push_back(bytes.to_vec());
            if let Some(w) = s.waker.take() {
                w.wake();
            }
        }

        pub fn close(&self) {
            let mut s = self.0.borrow_mut();
            s.closed = true;
            if let Some(w) = s.waker.take() {
                w.wake();
            }
        }

        pub fn body(&self) -> Body {
            let me = self.clone();
            Box::pin(PipeBody(me))
        }
    }

    struct PipeBody(Pipe);

    impl Stream for PipeBody {
        type Item = Result<Vec<u8>, FetchError>;
        fn poll_next(
            self: Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> Poll<Option<Self::Item>> {
            let mut s = self.0.0.borrow_mut();
            if let Some(c) = s.chunks.pop_front() {
                return Poll::Ready(Some(Ok(c)));
            }
            if s.closed {
                return Poll::Ready(None);
            }
            s.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }

    /// A canned response.
    pub struct Canned {
        pub status: u16,
        pub headers: Vec<(String, String)>,
        pub body: Pipe,
    }

    impl Canned {
        pub fn full(status: u16, content_type: &str, bytes: &[u8]) -> Self {
            let body = Pipe::default();
            body.push(bytes);
            body.close();
            Self {
                status,
                headers: vec![("content-type".into(), content_type.into())],
                body,
            }
        }
    }

    /// Each URL with its queue of answers.
    pub type Routes = Vec<(String, VecDeque<Canned>)>;

    /// Answers each URL from a queue of canned responses; records every request.
    #[derive(Clone, Default)]
    pub struct CannedFetcher {
        pub routes: Rc<RefCell<Routes>>,
        pub requests: Rc<RefCell<Vec<Request>>>,
    }

    impl CannedFetcher {
        pub fn answer(&self, url: &str, response: Canned) {
            let mut routes = self.routes.borrow_mut();
            match routes.iter_mut().find(|(u, _)| u == url) {
                Some((_, q)) => q.push_back(response),
                None => routes.push((url.to_owned(), VecDeque::from([response]))),
            }
        }
    }

    impl Fetcher for CannedFetcher {
        fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
            self.requests.borrow_mut().push(request.clone());
            let found = self
                .routes
                .borrow_mut()
                .iter_mut()
                .find(|(u, _)| *u == request.url)
                .and_then(|(_, q)| q.pop_front());
            Box::pin(async move {
                let c =
                    found.ok_or_else(|| FetchError(format!("no answer for {}", request.url)))?;
                Ok(Response {
                    reused: None,
                    url: request.url.clone(),
                    status: c.status,
                    headers: c.headers,
                    body: c.body.body(),
                })
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use rweb_protocol::FrameEncoder;
    use rweb_protocol::payload::{BundleItem, ManifestItem, ModuleManifest};

    fn block_on<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(f)
    }

    fn compress(bytes: &[u8]) -> Compressed {
        Compressed {
            uncompressed_len: bytes.len() as u32,
            bytes: zstd::encode_all(bytes, 3).unwrap(),
        }
    }

    fn stream_bytes(items: &[&str], props: &[u8]) -> Vec<u8> {
        let bundle = CodeBundle {
            items: items.iter().map(|s| BundleItem::new(*s)).collect(),
        };
        let header = RouteHeader {
            target: "/x".into(),
            entry: None,
            capabilities: Default::default(),
            modules: vec![ModuleManifest {
                name: "m".into(),
                items: bundle
                    .items
                    .iter()
                    .map(|i| ManifestItem {
                        hash: i.hash,
                        bundled: true,
                    })
                    .collect(),
            }],
        };
        let mut enc = FrameEncoder::new(StreamFlags::NONE);
        enc.push(&Frame::RouteHeader(header)).unwrap();
        enc.push(&Frame::CodeBundle(compress(&bundle.encode())))
            .unwrap();
        enc.push(&Frame::InitialProps(props.to_vec())).unwrap();
        enc.finish().unwrap()
    }

    #[test]
    fn a_stream_decodes_byte_by_byte() {
        let bytes = stream_bytes(&["fn a() {}"], &[1, 2, 3]);
        let pipe = Pipe::default();
        for b in &bytes {
            pipe.push(&[*b]);
        }
        pipe.close();
        let response = Response {
            reused: None,
            url: "http://o/p".into(),
            status: 200,
            headers: vec![("content-type".into(), http::MEDIA_FRAME.into())],
            body: pipe.body(),
        };
        let stats = TransferStats::default();
        let mut s = PageStream::new(response, FrameLimits::DEFAULT, stats.clone()).unwrap();
        let items = block_on(async {
            let mut out = Vec::new();
            while let Some(i) = s.next().await.unwrap() {
                out.push(i);
            }
            out
        });
        assert_eq!(items.len(), 3);
        assert!(matches!(&items[1], StreamItem::Code(b) if b.items[0].source == "fn a() {}"));
        assert_eq!(items[2], StreamItem::Props(vec![1, 2, 3]));
        assert_eq!(stats.bytes_received(), bytes.len() as u64);
    }

    #[test]
    fn the_log_records_each_frame_with_its_wire_bytes_and_time() {
        let bytes = stream_bytes(&["fn a() {}"], &[1, 2, 3]);
        let pipe = Pipe::default();
        for chunk in bytes.chunks(7) {
            pipe.push(chunk);
        }
        pipe.close();
        let response = Response {
            reused: None,
            url: "http://o/p".into(),
            status: 200,
            headers: vec![("content-type".into(), http::MEDIA_FRAME.into())],
            body: pipe.body(),
        };
        let ticks = Rc::new(Cell::new(0u64));
        let t = ticks.clone();
        let clock: Clock = Rc::new(move || {
            t.set(t.get() + 1);
            std::time::Duration::from_millis(t.get())
        });
        let stats = TransferStats::with_clock(Some(clock));
        stats.add_request("http://o/p");
        let mut s = PageStream::new(response, FrameLimits::DEFAULT, stats.clone()).unwrap();
        block_on(async { while s.next().await.unwrap().is_some() {} });
        let log = stats.log();
        assert_eq!(
            log[0].kind,
            TransferKind::Request {
                url: "http://o/p".into()
            }
        );
        let frames: Vec<(&str, usize)> = log[1..]
            .iter()
            .map(|e| match e.kind {
                TransferKind::Frame { kind, bytes } => (kind, bytes),
                _ => panic!("{e:?}"),
            })
            .collect();
        assert_eq!(
            frames.iter().map(|f| f.0).collect::<Vec<_>>(),
            ["route header", "code", "props"]
        );
        assert!(frames.iter().all(|f| f.1 > 0));
        let total: usize = frames.iter().map(|f| f.1).sum();
        assert!(total <= bytes.len(), "{total} of {}", bytes.len());
        let times: Vec<_> = log.iter().map(|e| e.at.unwrap()).collect();
        assert!(times.windows(2).all(|w| w[0] < w[1]), "{times:?}");

        // Bounded, oldest first out; without a clock, no times.
        let stats = TransferStats::default();
        for i in 0..MAX_TRANSFER_LOG + 3 {
            stats.add_request(&format!("http://o/{i}"));
        }
        let log = stats.log();
        assert_eq!(log.len(), MAX_TRANSFER_LOG);
        assert_eq!(
            log[0].kind,
            TransferKind::Request {
                url: "http://o/3".into()
            }
        );
        assert!(log.iter().all(|e| e.at.is_none()));
    }

    #[test]
    fn a_truncated_or_garbled_stream_is_an_error() {
        let bytes = stream_bytes(&["fn a() {}"], &[1]);
        for cut in [3, bytes.len() - 1] {
            let r = Response {
                reused: None,
                url: "http://o/p".into(),
                status: 200,
                headers: vec![("content-type".into(), http::MEDIA_FRAME.into())],
                body: Canned::full(200, "", &bytes[..cut]).body.body(),
            };
            let mut s = PageStream::new(r, FrameLimits::DEFAULT, Default::default()).unwrap();
            let err = block_on(async {
                loop {
                    match s.next().await {
                        Ok(Some(_)) => {}
                        Ok(None) => return None,
                        Err(e) => return Some(e),
                    }
                }
            });
            assert!(matches!(err, Some(LoadError::Frames(_))), "cut at {cut}");
        }
        let mut garbled = bytes.clone();
        garbled[0] = b'X';
        let r = Response {
            reused: None,
            url: "http://o/p".into(),
            status: 200,
            headers: vec![("content-type".into(), http::MEDIA_FRAME.into())],
            body: Canned::full(200, "", &garbled).body.body(),
        };
        let mut s = PageStream::new(r, FrameLimits::DEFAULT, Default::default()).unwrap();
        assert!(matches!(block_on(s.next()), Err(LoadError::Frames(_))));
    }

    #[test]
    fn a_zstd_bomb_or_a_lying_length_is_refused() {
        let big = vec![0u8; 4 << 20];
        let mut c = compress(&big);
        c.uncompressed_len = 1000;
        assert!(matches!(
            decompress(&c, &FrameLimits::DEFAULT),
            Err(LoadError::Decompress(_))
        ));
        let mut c = compress(b"short");
        c.uncompressed_len = 10;
        assert!(matches!(
            decompress(&c, &FrameLimits::DEFAULT),
            Err(LoadError::Decompress(_))
        ));
        let c = compress(&big);
        let small = FrameLimits::DEFAULT.with_max_uncompressed_bytes(1024);
        assert!(matches!(
            decompress(&c, &small),
            Err(LoadError::TooLarge { .. })
        ));
        assert!(matches!(
            decompress(
                &Compressed {
                    uncompressed_len: 4,
                    bytes: b"nope".to_vec()
                },
                &FrameLimits::DEFAULT
            ),
            Err(LoadError::Decompress(_))
        ));
    }

    #[test]
    fn symbol_fetches_are_deduplicated_bounded_and_verified() {
        let fetcher = CannedFetcher::default();
        let good = "fn a() {}";
        let h = SymbolHash::of(good.as_bytes());
        let url = format!("http://o{}", http::symbol_path(&h));
        fetcher.answer(&url, Canned::full(200, http::MEDIA_SYMBOL, good.as_bytes()));
        let limits = RuntimeLimits::DEFAULT;
        let stats = TransferStats::default();
        let got = block_on(fetch_symbols(
            &fetcher,
            "http://o",
            &[h, h],
            &limits,
            &stats,
        ))
        .unwrap();
        assert_eq!(got, vec![(h, good.to_owned())]);
        assert_eq!(fetcher.requests.borrow().len(), 1);

        fetcher.answer(&url, Canned::full(200, http::MEDIA_SYMBOL, b"fn evil() {}"));
        assert_eq!(
            block_on(fetch_symbols(&fetcher, "http://o", &[h], &limits, &stats)),
            Err(LoadError::HashMismatch(h))
        );

        let many: Vec<_> = (0..3)
            .map(|i| SymbolHash::of(format!("{i}").as_bytes()))
            .collect();
        assert!(matches!(
            block_on(fetch_symbols(
                &fetcher,
                "http://o",
                &many,
                &limits.with_max_symbol_fetches(2),
                &stats
            )),
            Err(LoadError::TooManySymbols {
                missing: 3,
                limit: 2
            })
        ));

        fetcher.answer(&url, Canned::full(200, http::MEDIA_SYMBOL, good.as_bytes()));
        assert!(matches!(
            block_on(fetch_symbols(
                &fetcher,
                "http://o",
                &[h],
                &limits.with_max_symbol_bytes(4),
                &stats
            )),
            Err(LoadError::TooLarge { .. })
        ));
    }

    #[test]
    fn every_request_to_the_page_origin_carries_its_cookies() {
        let fetcher = CannedFetcher::default();
        let stats = TransferStats::default();
        let limits = RuntimeLimits::DEFAULT;
        let source = "fn a() {}";
        let h = SymbolHash::of(source.as_bytes());
        let name = RpcName::parse("orders::load_order").unwrap();
        fetcher.answer(
            &format!("http://o{}", http::symbol_path(&h)),
            Canned::full(200, http::MEDIA_SYMBOL, source.as_bytes()),
        );
        fetcher.answer(
            "http://o/m.glb",
            Canned::full(200, "model/gltf-binary", b"m"),
        );
        fetcher.answer(
            &format!("http://o{}", name.rpc_path()),
            Canned::full(200, http::MEDIA_RPC, &[0]),
        );
        fetcher.answer("http://o/p", Canned::full(200, http::MEDIA_FRAME, b""));
        block_on(async {
            fetch_symbols(&fetcher, "http://o", &[h], &limits, &stats)
                .await
                .unwrap();
            fetch_asset(&fetcher, "http://o", "/m.glb", 16, &stats)
                .await
                .unwrap();
            rpc_exchange(
                &fetcher,
                "http://o",
                &name,
                SchemaHash::from_u64(1),
                vec![],
                false,
                None,
                &limits,
                &stats,
            )
            .await
            .unwrap();
            let digest = CacheDigest::default();
            open_page(
                &fetcher,
                "http://o",
                "/p",
                &digest,
                RequestMode::Full,
                DataKinds::NONE,
                None,
                SiteContext::SameSite,
                &limits,
                &stats,
            )
            .await
            .unwrap();
        });
        let requests = fetcher.requests.borrow();
        assert_eq!(requests.len(), 4);
        for r in &requests[..3] {
            assert_eq!(
                r.credentials,
                Credentials::Include(SiteContext::SameSite),
                "{}",
                r.url
            );
        }
        // The page request is a navigation, in the context it was started in.
        assert_eq!(
            requests[3].credentials,
            Credentials::Navigation(SiteContext::SameSite)
        );
    }

    #[test]
    fn a_page_request_says_who_started_it_and_where_it_ended() {
        let fetcher = CannedFetcher::default();
        let stats = TransferStats::default();
        let limits = RuntimeLimits::DEFAULT;
        let digest = CacheDigest::default();
        let open = |path: &str, site| {
            block_on(open_page(
                &fetcher,
                "http://o",
                path,
                &digest,
                RequestMode::Full,
                DataKinds::NONE,
                None,
                site,
                &limits,
                &stats,
            ))
        };
        fetcher.answer(
            "http://o/html",
            Canned::full(200, "text/html; charset=utf-8", b"<p>"),
        );
        let err = open("/html", SiteContext::CrossSiteNavigation).unwrap_err();
        assert_eq!(
            err,
            LoadError::NotFrames {
                url: "http://o/html".into(),
                content_type: "text/html; charset=utf-8".into()
            }
        );
        assert_eq!(
            fetcher.requests.borrow()[0].credentials,
            Credentials::Navigation(SiteContext::CrossSiteNavigation)
        );
        let mut moved = Canned::full(302, "text/plain", b"");
        moved
            .headers
            .push(("location".into(), "https://x.test/a".into()));
        fetcher.answer("http://o/moved", moved);
        assert_eq!(
            open("/moved", SiteContext::SameSite).unwrap_err(),
            LoadError::Redirect {
                url: "http://o/moved".into(),
                status: 302,
                location: "https://x.test/a".into()
            }
        );
        // A redirect without a location is a status like any other.
        fetcher.answer("http://o/nowhere", Canned::full(302, "text/plain", b""));
        assert!(matches!(
            open("/nowhere", SiteContext::SameSite),
            Err(LoadError::Status { status: 302, .. })
        ));
        fetcher.answer("http://o/p", Canned::full(200, http::MEDIA_FRAME, b""));
        assert_eq!(
            open("/p", SiteContext::SameSite).unwrap().url(),
            "http://o/p"
        );
    }

    #[test]
    fn rpc_failures_are_typed() {
        let fetcher = CannedFetcher::default();
        let name = RpcName::parse("orders::load_order").unwrap();
        let url = format!("http://o{}", name.rpc_path());
        let limits = RuntimeLimits::DEFAULT;
        let stats = TransferStats::default();
        let call = |f: &CannedFetcher| {
            block_on(rpc_exchange(
                f,
                "http://o",
                &name,
                SchemaHash::from_u64(1),
                vec![1],
                false,
                None,
                &limits,
                &stats,
            ))
        };
        fetcher.answer(&url, Canned::full(200, http::MEDIA_RPC, &[0, 1]));
        assert_eq!(call(&fetcher), Ok(RpcOutcome::Reply(vec![0, 1])));
        let req = fetcher.requests.borrow().last().cloned().unwrap();
        assert_eq!(req.header(http::HEADER_SCHEMA), Some("0x0000000000000001"));
        assert_eq!(req.header("content-type"), Some(http::MEDIA_RPC));

        fetcher.answer(&url, Canned::full(500, "text/plain", b"failed"));
        assert_eq!(
            call(&fetcher),
            Err(RpcError::Server {
                status: 500,
                message: "failed".into()
            })
        );
        assert!(matches!(call(&fetcher), Err(RpcError::Transport(_))));

        let big = vec![0u8; 64];
        fetcher.answer(&url, Canned::full(200, http::MEDIA_RPC, &big));
        let small = limits.with_max_rpc_response_bytes(16);
        assert!(matches!(
            block_on(rpc_exchange(
                &fetcher,
                "http://o",
                &name,
                SchemaHash::from_u64(1),
                vec![],
                false,
                None,
                &small,
                &stats
            )),
            Err(RpcError::Transport(_))
        ));

        // A 409 whose stream is for another function is refused.
        let bytes = stream_bytes(&["fn a() {}"], &[]);
        fetcher.answer(&url, Canned::full(409, http::MEDIA_FRAME, &bytes));
        assert!(matches!(call(&fetcher), Err(RpcError::Transport(_))));
    }
}
