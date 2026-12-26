//! The network side: one trait an embedder implements to make HTTP requests, and everything the
//! runtime does over it, treating every byte that comes back as hostile.
//!
//! - [`Fetcher`]: request in, status, headers and a stream of body chunks out. Embedders bring
//!   their own (the browser's `fetch`, a native HTTP client; see the `native` feature).
//! - [`PageStream`]: a page response decoded frame by frame as its chunks arrive, so the page's
//!   guest module is announced, and its first frame drawn, while the rest is on its way.
//! - [`rpc_exchange`]: one server function call over HTTP, with typed failures and the `409`
//!   (the caller's module is out of date) read as such.
//!
//! A malformed stream or an oversized body is an error value, never a panic.

use std::cell::Cell;
use std::fmt;
use std::future::Future;
use std::io::Read;
use std::pin::Pin;
use std::rc::Rc;
use std::task::Poll;
use std::time::Duration;

use futures_core::Stream;
use rweb::data::PageData;
use rweb::doc::content::ContentReader;
use rweb::doc::{DocBlock, Document};
use rweb::rpc::RpcError;
use rweb::scene::wire;
use rweb_protocol::cookie::SiteContext;
use rweb_protocol::frame::{Compressed, FrameError, StreamFlags, VersionSkew};
use rweb_protocol::http::{self, DataKind, RequestMode};
use rweb_protocol::payload::{GuestInput, GuestModule, RouteHeader, ServerError, ServerPage};
use rweb_protocol::{Frame, FrameDecoder, FrameLimits, RpcName, SchemaHash};

use crate::limits::RuntimeLimits;
use crate::server_page::Timer;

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
/// feature `native`) follows it; a fetcher without one sends none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Credentials {
    /// The jar's cookies for the URL go with it, matched for this kind of request, and the
    /// response's `Set-Cookie` headers are stored. Every request to the page's own origin other
    /// than a navigation: guest module fetches, server function calls and `OriginHttp`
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
    /// Whether it came on a connection that was open already, kept from an earlier request or
    /// opened ahead (`Some(true)`), or on a new one (`Some(false)`); `None` from a fetcher that
    /// cannot tell (the browser's `fetch`). When redirects were followed, it is the last hop's.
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

/// A request that did not complete: no connection, a reset, a body cut short. Its text says what
/// happened in full; whoever decides something by what happened, or says it in words of its own, goes
/// by its [`FetchErrorKind`] and never by that text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchError {
    kind: FetchErrorKind,
    message: String,
}

impl FetchError {
    /// The failure `message` tells of, which is one of `kind`: [`FetchErrorKind::Other`] where a
    /// fetcher cannot tell.
    pub fn new(kind: FetchErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// What kind of failure it is.
    pub fn kind(&self) -> FetchErrorKind {
        self.kind
    }
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for FetchError {}

/// What kept a request from completing ([`FetchError::kind`]). A status is none of these: it is an
/// answer, whatever it says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FetchErrorKind {
    /// The address refused the connection: nothing listens there.
    Refused,
    /// The host's name led to no address: there is no such name, or nobody to ask for it could be
    /// reached, which the systems' resolvers do not tell apart.
    NameUnknown,
    /// The connection, the answer or the next part of it did not come in time.
    TimedOut,
    /// Whoever answered did not prove to be the host that was asked for: it showed no certificate, or
    /// one that is not valid for that host or not trusted. The connection ended there, before anything
    /// of the request was sent on it.
    Certificate,
    /// What came back is no answer that can be used: it is not HTTP, or it is past a bound of the
    /// fetcher, as far as that can tell (over HTTP/2 the native one takes some of it for `Other`).
    Unreadable,
    /// The server sent the request on, and the fetcher does not go there: in a circle, once more than it
    /// follows, or to where no request may go.
    Redirect,
    /// Anything else: the connection was reset or closed too early, there is no way to the host, or the
    /// request cannot be sent.
    Other,
}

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

    /// Opens a connection to the origin of `url` ahead of a request the user may cause, so
    /// that the request finds it open: the name is resolved, TCP connects and TLS makes its
    /// handshake, and nothing else is sent; no request, no cookie, no session of an earlier
    /// visit. The first request to the origin with its credentials takes it (or waits for it,
    /// while it is being opened); one that nothing takes closes by itself. Resolves when the
    /// connection is open, or with why there is none; a failure is not tried again.
    ///
    /// Embedders go through [`Runtime::connect_ahead`](crate::Runtime::connect_ahead), which
    /// has the switch. A fetcher without connections of its own (the web's `fetch`) opens
    /// none.
    fn connect_ahead(&self, url: &str) -> LocalFuture<Result<(), NotConnected>> {
        let _ = url;
        Box::pin(std::future::ready(Err(NotConnected::Unsupported)))
    }
}

/// Why no connection was opened ahead of a request ([`Fetcher::connect_ahead`]).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum NotConnected {
    /// Connecting ahead is off
    /// ([`Runtime::set_connect_ahead`](crate::Runtime::set_connect_ahead)).
    Off,
    /// The fetcher opens no connections of its own.
    Unsupported,
    /// The origin has a connection a request could take, or one is being opened ahead.
    Connected,
    /// The origin had one opened ahead within the last minute, which failed or closed: it is
    /// not tried again so soon.
    TooSoon,
    /// As many as allowed were opened ahead and wait for a request.
    Busy,
    /// As many as allowed were opened ahead within the last minute.
    TooMany,
    /// The fetcher keeps as many connections as it may.
    PoolFull,
    /// It could not be opened, or closed at once; or `url` is not one the fetcher requests.
    Failed(FetchError),
}

impl fmt::Display for NotConnected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Off => "connecting ahead is off",
            Self::Unsupported => "the fetcher opens no connections of its own",
            Self::Connected => "the origin has a connection already",
            Self::TooSoon => "the origin was connected to ahead within a minute",
            Self::Busy => "too many connections opened ahead wait for a request",
            Self::TooMany => "too many connections were opened ahead within a minute",
            Self::PoolFull => "too many connections are open",
            Self::Failed(e) => return e.fmt(f),
        })
    }
}

impl std::error::Error for NotConnected {}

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
    /// A frame of a page stream arrived whole.
    Frame {
        /// The frame's kind (`route header`, `guest module`, `guest input`, `first frame`,
        /// `document`, `scene`, `content`, `content end`, `guest bytes`, `server page`,
        /// `server error`).
        kind: &'static str,
        /// The bytes it took on the wire (the stream's header included, for the first).
        bytes: usize,
    },
    /// An events exchange of a page driven by its server ended: the bytes it sent up and
    /// the answer's bytes that came down.
    Exchange {
        /// The events request's body.
        up: usize,
        /// The answer's body.
        down: usize,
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

    pub(crate) fn add_exchange(&self, up: usize, down: usize) {
        self.record(TransferKind::Exchange { up, down });
    }

    pub(crate) fn add_body_bytes(&self, n: usize) {
        self.add_bytes(n);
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

/// Why loading a page failed. Every variant says what came back; none is a panic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadError {
    /// The request did not complete.
    Fetch(FetchError),
    /// The server answered with an unexpected status.
    Status {
        /// The status.
        status: u16,
        /// What was requested.
        url: String,
        /// What the server says of it, where a tab had that in time: the message of the
        /// `SERVER_ERROR` a server answers a page that does not exist with. It is the server's text
        /// and not part of this error's.
        message: Option<String>,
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
    /// The frame stream is of another protocol major: the site's server or this client is out
    /// of date. Refused at the stream's header, before any frame.
    Version(VersionSkew),
    /// The frame stream is malformed or breaks a limit.
    Frames(String),
    /// A compressed payload does not decompress to its declared length.
    Decompress(String),
    /// A body is larger than its bound.
    TooLarge {
        /// What was being read.
        what: &'static str,
        /// The bound in bytes.
        limit: usize,
    },
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fetch(e) => write!(f, "the request failed: {e}"),
            Self::Status { status, url, .. } => write!(f, "{url} answered {status}"),
            Self::NotFrames { content_type, .. } => {
                write!(f, "the response is `{content_type}`, not a frame stream")
            }
            Self::Redirect {
                status, location, ..
            } => write!(f, "it redirects ({status}) to `{location}`, another origin"),
            Self::Version(skew) => skew.fmt(f),
            Self::Frames(m) => write!(f, "the frame stream is malformed: {m}"),
            Self::Decompress(m) => write!(f, "a compressed frame does not decompress: {m}"),
            Self::TooLarge { what, limit } => write!(f, "{what} is larger than {limit} bytes"),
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
        let chunk = chunk.map_err(LoadError::Fetch)?;
        stats.add_bytes(chunk.len());
        if out.len() + chunk.len() > limit {
            return Err(LoadError::TooLarge { what, limit });
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Decompresses a zstd payload to exactly its declared length (`docs/PROTOCOL.md`, section
/// 4.2), within bounds a hostile frame cannot widen.
pub fn decompress(c: &Compressed, limits: &FrameLimits) -> Result<Vec<u8>, LoadError> {
    let broken = |m: String| LoadError::Decompress(m);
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

/// The `Accept` value of a page request: a frame stream, for a client that reads this level of
/// the view vocabulary and this version of the written form of a scene (a server sends a content
/// page as a view, and a scene in that form, only to one that says so).
fn accept_frames() -> String {
    http::accept_frames(rweb_view::vocab::LEVEL, wire::FORMAT_VERSION)
}

/// The request for a page: `GET` with the frame media type, the mode and, for a client that
/// runs guest modules, those of the origin it holds (`held`, on a full request only; no
/// header without it), as a navigation started in cookie context `site`.
pub fn page_request(
    origin: &str,
    path: &str,
    mode: RequestMode,
    held: Option<&http::HeldGuests>,
    site: SiteContext,
) -> Request {
    let mut headers = vec![
        ("accept".into(), accept_frames()),
        (http::HEADER_MODE.into(), mode.as_str().into()),
    ];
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

/// One decoded unit of a page stream.
#[derive(Clone, Debug, PartialEq)]
pub enum StreamItem {
    /// The route header: the page's route and capabilities.
    Header(RouteHeader),
    /// The guest module that runs the page (`GUEST_MODULE`), first.
    GuestModule(GuestModule),
    /// That module's input for the page (`GUEST_INPUT`), after the page's first frame.
    GuestInput(GuestInput),
    /// The page's first frame, rendered by the server (`FIRST_FRAME_ZSTD`): the bytes of a
    /// view snapshot batch, decompressed but not yet applied to a tree.
    FirstFrame(Vec<u8>),
    /// The announced guest module's bytes (`GUEST_BYTES_ZSTD`), the stream's last frame, as
    /// they came: still compressed, and not checked against the announcement yet (see
    /// [`crate::Runtime::accept_streamed_module`]).
    GuestBytes(Compressed),
    /// A document or scene page's data (`DOCUMENT_ZSTD`, `SCENE_ZSTD`, `SCENE_DESC_ZSTD`),
    /// decompressed and decoded: the value the page renders.
    Data {
        /// The value.
        data: PageData,
        /// Its encoded size (the frame's payload decompressed).
        bytes: usize,
    },
    /// The first part of a content page (`CONTENT_ZSTD`): its title and first blocks, read from
    /// the view tree they came as.
    Content {
        /// The document so far.
        first: Document,
        /// The view snapshot's size.
        bytes: usize,
    },
    /// More of a content page: the blocks after those before.
    Blocks {
        /// The blocks.
        blocks: Vec<DocBlock>,
        /// The view patch's size.
        bytes: usize,
    },
    /// All of the content page came (`CONTENT_END`).
    ContentEnd,
    /// The page's logic stays on its server (`SERVER_PAGE`, after its first frame, last): its
    /// token, and whether it had work running when the first frame was drawn.
    ServerPage(ServerPage),
    /// The server failed (the stream ends here).
    ServerError(ServerError),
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
    /// What reads the rest of a content page, once its first part came.
    content: Option<ContentReader>,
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
            content: None,
        })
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
                let frame = self.decoder.feed(&mut input).map_err(frame_error)?;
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
                self.decoder.finish().map_err(frame_error)?;
                return Ok(None);
            }
            match next_chunk(&mut self.body).await {
                Some(Ok(chunk)) => {
                    self.stats.add_bytes(chunk.len());
                    self.pending.extend_from_slice(&chunk);
                }
                Some(Err(e)) => return Err(LoadError::Fetch(e)),
                None => self.ended = true,
            }
        }
    }

    fn item(&mut self, frame: Frame) -> Result<StreamItem, LoadError> {
        Ok(match frame {
            Frame::RouteHeader(h) => StreamItem::Header(h),
            Frame::GuestModule(g) => StreamItem::GuestModule(g),
            Frame::GuestInput(i) => StreamItem::GuestInput(i),
            Frame::FirstFrame(c) => StreamItem::FirstFrame(decompress(&c, &self.limits)?),
            Frame::Document(c) => self.data(DataKind::Document, &decompress(&c, &self.limits)?)?,
            Frame::Scene(c) => self.data(DataKind::Scene, &decompress(&c, &self.limits)?)?,
            Frame::SceneDesc(c) => scene(&decompress(&c, &self.scene_limits())?)?,
            Frame::Content(c) => self.content(&decompress(&c, &self.limits)?)?,
            Frame::ContentEnd => StreamItem::ContentEnd,
            Frame::GuestBytes(c) => StreamItem::GuestBytes(c),
            Frame::ServerPage(p) => StreamItem::ServerPage(p),
            Frame::ServerError(e) => StreamItem::ServerError(e),
            // Not asked for (`page_request`), but the same page.
            Frame::FirstFramePlain(raw) => StreamItem::FirstFrame(raw),
            Frame::DocumentPlain(raw) => self.data(DataKind::Document, &raw)?,
            Frame::ScenePlain(raw) => self.data(DataKind::Scene, &raw)?,
            Frame::SceneDescPlain(raw) => scene(&raw)?,
            Frame::ContentPlain(raw) => self.content(&raw)?,
        })
    }

    /// What a scene in its written form may decompress to: no more than one can be.
    fn scene_limits(&self) -> FrameLimits {
        let most = self
            .limits
            .max_uncompressed_bytes
            .min(wire::MAX_SCENE_BYTES as u32);
        self.limits.with_max_uncompressed_bytes(most)
    }

    fn data(&self, kind: DataKind, bytes: &[u8]) -> Result<StreamItem, LoadError> {
        let data = PageData::decode(kind, bytes).map_err(|e| LoadError::Frames(e.to_string()))?;
        Ok(StreamItem::Data {
            data,
            bytes: bytes.len(),
        })
    }

    /// A part of a content page: the first is a page of its own, and each after it goes on from
    /// those before.
    fn content(&mut self, bytes: &[u8]) -> Result<StreamItem, LoadError> {
        let bad = |e: rweb::doc::content::ContentError| LoadError::Frames(e.to_string());
        Ok(match &mut self.content {
            None => {
                let (reader, first) = ContentReader::first(bytes).map_err(bad)?;
                self.content = Some(reader);
                StreamItem::Content {
                    first,
                    bytes: bytes.len(),
                }
            }
            Some(reader) => StreamItem::Blocks {
                blocks: reader.more(bytes).map_err(bad)?,
                bytes: bytes.len(),
            },
        })
    }
}

/// A scene page's data, in the form any language can write (`docs/SCENE.md`).
fn scene(bytes: &[u8]) -> Result<StreamItem, LoadError> {
    let scene = wire::decode(bytes)
        .map_err(|e| LoadError::Frames(format!("the page's scene does not decode: {e}")))?;
    Ok(StreamItem::Data {
        data: PageData::Scene(Box::new(scene)),
        bytes: bytes.len(),
    })
}

/// A decoder's error as a load error: a stream of another major says which side is out of
/// date.
fn frame_error(e: FrameError) -> LoadError {
    match e.version_skew() {
        Some(skew) => LoadError::Version(skew),
        None => LoadError::Frames(e.to_string()),
    }
}

/// The name a frame has in the transfer log.
fn frame_kind(frame: &Frame) -> &'static str {
    match frame {
        Frame::RouteHeader(_) => "route header",
        Frame::GuestModule(_) => "guest module",
        Frame::GuestInput(_) => "guest input",
        Frame::FirstFrame(_) | Frame::FirstFramePlain(_) => "first frame",
        Frame::Document(_) | Frame::DocumentPlain(_) => "document",
        Frame::Scene(_) | Frame::ScenePlain(_) | Frame::SceneDesc(_) | Frame::SceneDescPlain(_) => {
            "scene"
        }
        Frame::Content(_) | Frame::ContentPlain(_) => "content",
        Frame::ContentEnd => "content end",
        Frame::GuestBytes(_) => "guest bytes",
        Frame::ServerPage(_) => "server page",
        Frame::ServerError(_) => "server error",
    }
}

/// Opens the page at `path` on `origin`, as a navigation started in cookie context `site`.
/// Any status but `200` fails as [`LoadError::Status`], whatever the body: the frame stream a
/// server answers a page that does not exist or a bad request with (its `SERVER_ERROR` frame
/// and that status) is not read. A loader that fails after the route header went out cannot
/// change the status: its `SERVER_ERROR` frame comes in the `200` stream, which is read. A
/// redirect the fetcher did not follow (to another origin) is [`LoadError::Redirect`]. The
/// stream's [`PageStream::url`] says where the redirects the fetcher followed ended; one that
/// ended on another origin is an error.
#[allow(clippy::too_many_arguments)]
pub async fn open_page(
    fetcher: &dyn Fetcher,
    origin: &str,
    path: &str,
    mode: RequestMode,
    held: Option<&http::HeldGuests>,
    site: SiteContext,
    limits: &RuntimeLimits,
    stats: &TransferStats,
) -> Result<PageStream, LoadError> {
    let request = page_request(origin, path, mode, held, site);
    open_request(fetcher, origin, request, limits, stats).await
}

/// The request for the frame-only answer of `path` on `origin` that a tab makes ahead of a
/// navigation the user may start (see [`crate::ahead`]), as a navigation started in cookie
/// context `site`: marked with [`http::HEADER_PURPOSE`], carrying the cookies that navigation
/// would carry and storing none ([`Credentials::Ahead`]), and no other header than a page
/// request carries (no modules held: a frame-only answer does not depend on them).
pub fn ahead_request(origin: &str, path: &str, site: SiteContext) -> Request {
    Request {
        method: Method::Get,
        url: format!("{origin}{path}"),
        headers: vec![
            ("accept".into(), accept_frames()),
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
    let response = answer_to(fetcher, origin, request, stats).await?;
    page_in(response, limits, stats).map_err(|no_page| no_page.error)
}

/// Sends `request` (a page request of `origin`): its answer, as soon as the head of it is here.
pub(crate) async fn answer_to(
    fetcher: &dyn Fetcher,
    origin: &str,
    request: Request,
    stats: &TransferStats,
) -> Result<Response, LoadError> {
    let url = request.url.clone();
    stats.add_request(&url);
    let response = fetcher.fetch(request).await.map_err(LoadError::Fetch)?;
    stats.add_answer(&response);
    let answered = rweb_protocol::url::parse_url(&response.url).map(|u| u.origin());
    if !answered
        .as_ref()
        .is_ok_and(|o| o.eq_ignore_ascii_case(origin))
    {
        return Err(LoadError::Fetch(FetchError::new(
            FetchErrorKind::Unreadable,
            format!(
                "`{url}` was answered from `{}`, which is not on its origin",
                response.url.chars().take(200).collect::<String>()
            ),
        )));
    }
    Ok(response)
}

/// The page `response` brings, by its head.
pub(crate) fn page_in(
    response: Response,
    limits: &RuntimeLimits,
    stats: &TransferStats,
) -> Result<PageStream, NoPage> {
    let (status, url) = (response.status, response.url.clone());
    if matches!(status, 301 | 302 | 303 | 307 | 308)
        && let Some(location) = response.header("location")
    {
        return Err(NoPage::from(LoadError::Redirect {
            url,
            status,
            location: location.to_owned(),
        }));
    }
    let stream = PageStream::new(response, limits.frames, stats.clone());
    if status != 200 {
        return Err(NoPage {
            error: LoadError::Status {
                status,
                url,
                message: None,
            },
            says: stream.ok().map(Box::new),
        });
    }
    stream.map_err(NoPage::from)
}

/// An answer that brings no page.
pub(crate) struct NoPage {
    /// What it is instead.
    error: LoadError,
    /// Its body, where the server may say more of its status there: a frame stream.
    says: Option<Box<PageStream>>,
}

impl From<LoadError> for NoPage {
    fn from(error: LoadError) -> Self {
        Self { error, says: None }
    }
}

/// How long a tab waits for what a server says with a status, once it has that: a page that is not
/// there is known by its status, and is not to look as if it were on its way for want of words.
pub(crate) const SAYS_WITHIN: Duration = Duration::from_secs(1);

impl NoPage {
    /// What it is, with what the server says of it, if that comes within [`SAYS_WITHIN`] by `timer`.
    /// Without a timer nothing is waited for: it is what is here already.
    pub(crate) async fn said(mut self, timer: Option<Timer>) -> LoadError {
        if let (LoadError::Status { message, .. }, Some(mut says)) = (&mut self.error, self.says) {
            let mut over = timer.map(|after| after(SAYS_WITHIN));
            let mut first = std::pin::pin!(says.next());
            *message = std::future::poll_fn(|cx| {
                if let Poll::Ready(first) = first.as_mut().poll(cx) {
                    return Poll::Ready(match first {
                        Ok(Some(StreamItem::ServerError(e))) => Some(e.message),
                        _ => None,
                    });
                }
                match &mut over {
                    Some(over) => over.as_mut().poll(cx).map(|()| None),
                    None => Poll::Ready(None),
                }
            })
            .await;
        }
        self.error
    }
}

/// The URL of asset `src` (a 3D model or an image) on `origin`: `src` must be an absolute path on
/// the page's own origin (`/models/a.glb`). Anything else (another origin, a scheme, a
/// relative path, control characters) is refused: a page reaches other origins only through
/// capabilities.
pub fn asset_url(origin: &str, src: &str) -> Result<String, String> {
    if rweb_protocol::url::is_origin_path(src) {
        Ok(format!("{origin}{src}"))
    } else {
        Err(format!(
            "`{src}` is not a path on the page's origin (assets load from `/...` paths only)"
        ))
    }
}

/// Fetches asset `src` from `origin` (see [`asset_url`]): a `GET`, `200` only, at most
/// `limit` bytes, with the cookies of the origin, as what a page of it shows is asked for.
pub async fn fetch_asset(
    fetcher: &dyn Fetcher,
    origin: &str,
    src: &str,
    limit: usize,
    stats: &TransferStats,
) -> Result<Vec<u8>, LoadError> {
    let cookies = Credentials::Include(SiteContext::SameSite);
    fetch_asset_with(cookies, fetcher, origin, src, limit, stats).await
}

/// [`fetch_asset`], with `credentials`: for an embedder that asks an origin for something where the
/// runtime shows no page of it.
pub async fn fetch_asset_with(
    credentials: Credentials,
    fetcher: &dyn Fetcher,
    origin: &str,
    src: &str,
    limit: usize,
    stats: &TransferStats,
) -> Result<Vec<u8>, LoadError> {
    let url = asset_url(origin, src)
        .map_err(|why| LoadError::Fetch(FetchError::new(FetchErrorKind::Other, why)))?;
    stats.add_request(&url);
    let mut response = fetcher
        .fetch(Request {
            method: Method::Get,
            url: url.clone(),
            headers: Vec::new(),
            body: Vec::new(),
            credentials,
            idempotent: false,
        })
        .await
        .map_err(LoadError::Fetch)?;
    stats.add_answer(&response);
    if response.status != 200 {
        return Err(LoadError::Status {
            status: response.status,
            url,
            message: None,
        });
    }
    read_body(&mut response.body, limit, "an asset", stats).await
}

/// The SDK's [`RpcTransport`](rweb::rpc::RpcTransport) over a [`Fetcher`], for client code
/// compiled into the embedder: [`rweb::rpc::call`] and the stubs `#[server]` makes reach the
/// server through it once it is installed for the thread with [`ServerRpc::install`].
///
/// A `409` is the error [`RpcError::SchemaConflict`] with the server's current schema, which
/// the transport also records for [`schema_of`](rweb::rpc::RpcTransport::schema_of). Guest
/// pages do not use this: their calls are their requests ([`crate::guest`]).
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
                &limits,
                &stats,
            )
            .await?;
            match outcome {
                RpcOutcome::Reply(bytes) => Ok(bytes),
                RpcOutcome::Stale { current } => {
                    if let Some(current) = current {
                        schemas
                            .borrow_mut()
                            .insert(request.name.to_string(), current);
                    }
                    Err(RpcError::SchemaConflict { current })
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
    /// `409`: the schema the call was made with is not the server's: the caller's module is
    /// out of date.
    Stale {
        /// The server's current schema hash, from `X-Rweb-Schema`.
        current: Option<SchemaHash>,
    },
}

/// One server function exchange: `POST` the argument bytes with the schema hash, and read the
/// answer within the response bound. `idempotent` says the function was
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
    limits: &RuntimeLimits,
    stats: &TransferStats,
) -> Result<RpcOutcome, RpcError> {
    let headers = vec![
        ("content-type".to_owned(), http::MEDIA_RPC.to_owned()),
        (http::HEADER_SCHEMA.to_owned(), schema.to_string()),
    ];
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
        .map_err(|e| RpcError::Transport(e.to_string()))?;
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
            // The body says nothing the status and the header do not: read a short one, so a
            // kept connection can carry the next request, and drop it.
            let mut body = response.body;
            let _ = read_body(&mut body, 4096, "a conflict body", stats).await;
            Ok(RpcOutcome::Stale { current })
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
                let c = found.ok_or_else(|| {
                    FetchError::new(
                        FetchErrorKind::Other,
                        format!("no answer for {}", request.url),
                    )
                })?;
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
    use rweb_protocol::payload::GuestBytes;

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

    /// A guest page's stream: its module, its route header, its first frame and its input.
    fn stream_bytes(input: &[u8]) -> Vec<u8> {
        let header = RouteHeader {
            target: "/x".into(),
            capabilities: Default::default(),
        };
        let mut enc = FrameEncoder::new(StreamFlags::NONE);
        enc.push(&Frame::GuestModule(GuestModule {
            module: [7; 32],
            size: 8,
            contract: 1,
            level: 1,
            bytes: GuestBytes::Address,
        }))
        .unwrap();
        enc.push(&Frame::RouteHeader(header)).unwrap();
        enc.push(&Frame::FirstFrame(compress(b"frame"))).unwrap();
        enc.push(&Frame::GuestInput(GuestInput {
            input: input.to_vec(),
        }))
        .unwrap();
        enc.finish().unwrap()
    }

    #[test]
    fn a_stream_decodes_byte_by_byte() {
        let bytes = stream_bytes(&[1, 2, 3]);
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
        assert_eq!(items.len(), 4);
        assert!(matches!(&items[0], StreamItem::GuestModule(g) if g.module == [7; 32]));
        assert!(matches!(&items[1], StreamItem::Header(h) if h.target == "/x"));
        assert_eq!(items[2], StreamItem::FirstFrame(b"frame".to_vec()));
        assert_eq!(
            items[3],
            StreamItem::GuestInput(GuestInput {
                input: vec![1, 2, 3]
            })
        );
        assert_eq!(stats.bytes_received(), bytes.len() as u64);
    }

    #[test]
    fn the_log_records_each_frame_with_its_wire_bytes_and_time() {
        let bytes = stream_bytes(&[1, 2, 3]);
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
            ["guest module", "route header", "first frame", "guest input",]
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
        let bytes = stream_bytes(&[1]);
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
    fn a_stream_of_another_major_says_which_side_is_out_of_date() {
        // What the frames after the header hold does not matter: the header is refused.
        let mut older = stream_bytes(&[1]);
        older[4] = 1;
        let mut newer = stream_bytes(&[1]);
        newer[4] = 3;
        for (bytes, skew) in [
            (older, VersionSkew::SiteOutOfDate),
            (newer, VersionSkew::ClientOutOfDate),
        ] {
            let r = Response {
                reused: None,
                url: "http://o/p".into(),
                status: 200,
                headers: vec![("content-type".into(), http::MEDIA_FRAME.into())],
                body: Canned::full(200, "", &bytes).body.body(),
            };
            let mut s = PageStream::new(r, FrameLimits::DEFAULT, Default::default()).unwrap();
            assert_eq!(block_on(s.next()), Err(LoadError::Version(skew)));
            assert_eq!(LoadError::Version(skew).to_string(), skew.message());
        }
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
    fn every_request_to_the_page_origin_carries_its_cookies() {
        let fetcher = CannedFetcher::default();
        let stats = TransferStats::default();
        let limits = RuntimeLimits::DEFAULT;
        let name = RpcName::parse("orders::load_order").unwrap();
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
                &limits,
                &stats,
            )
            .await
            .unwrap();
            open_page(
                &fetcher,
                "http://o",
                "/p",
                RequestMode::Full,
                None,
                SiteContext::SameSite,
                &limits,
                &stats,
            )
            .await
            .unwrap();
        });
        let requests = fetcher.requests.borrow();
        assert_eq!(requests.len(), 3);
        for r in &requests[..2] {
            assert_eq!(
                r.credentials,
                Credentials::Include(SiteContext::SameSite),
                "{}",
                r.url
            );
        }
        // The page request is a navigation, in the context it was started in.
        assert_eq!(
            requests[2].credentials,
            Credentials::Navigation(SiteContext::SameSite)
        );
    }

    #[test]
    fn an_asset_is_asked_for_without_cookies_when_the_embedder_says_so() {
        let fetcher = CannedFetcher::default();
        let stats = TransferStats::default();
        fetcher.answer("http://o/i.png", Canned::full(200, "image/png", b"i"));
        let (none, of) = (Credentials::Omit, "http://o");
        let asset = fetch_asset_with(none, &fetcher, of, "/i.png", 16, &stats);
        assert_eq!(block_on(asset).unwrap(), b"i");
        assert_eq!(fetcher.requests.borrow()[0].credentials, none);
    }

    #[test]
    fn a_page_request_says_who_started_it_and_where_it_ended() {
        let fetcher = CannedFetcher::default();
        let stats = TransferStats::default();
        let limits = RuntimeLimits::DEFAULT;
        let open = |path: &str, site| {
            block_on(open_page(
                &fetcher,
                "http://o",
                path,
                RequestMode::Full,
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
        // What a server says with a status is known to a tab where it says it in frames.
        let mut enc = FrameEncoder::new(StreamFlags::NONE);
        enc.push(&Frame::ServerError(ServerError {
            status: 404,
            message: "no order 7".into(),
        }))
        .unwrap();
        let says = enc.finish().unwrap();
        let cut = &says[..says.len() - 1];
        for (kind, body, message) in [
            (http::MEDIA_FRAME, &says[..], Some("no order 7")),
            (http::MEDIA_FRAME, cut, None),
            ("text/plain", b"no order 7", None),
        ] {
            let status = |message: Option<&str>| LoadError::Status {
                status: 404,
                url: "http://o/7".into(),
                message: message.map(str::to_owned),
            };
            let gone = || fetcher.answer("http://o/7", Canned::full(404, kind, body));
            gone();
            let error = open("/7", SiteContext::SameSite).unwrap_err();
            assert_eq!(error.to_string(), "http://o/7 answered 404");
            assert_eq!(error, status(None));
            gone();
            let site = SiteContext::SameSite;
            let request = page_request("http://o", "/7", RequestMode::Full, None, site);
            let error = block_on(async {
                let answer = answer_to(&fetcher, "http://o", request, &stats).await;
                let no_page = page_in(answer.unwrap(), &limits, &stats).err().unwrap();
                no_page.said(None).await
            });
            assert_eq!(error, status(message));
        }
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
                &small,
                &stats
            )),
            Err(RpcError::Transport(_))
        ));

        // A 409 is the call's module out of date, with the server's schema; its body is not
        // read past a short one.
        let mut stale = Canned::full(409, "text/plain", &[b'x'; 8192]);
        stale
            .headers
            .push((http::HEADER_SCHEMA.into(), "0x0000000000000002".into()));
        fetcher.answer(&url, stale);
        assert_eq!(
            call(&fetcher),
            Ok(RpcOutcome::Stale {
                current: Some(SchemaHash::from_u64(2))
            })
        );
        fetcher.answer(&url, Canned::full(409, "text/plain", b""));
        assert_eq!(call(&fetcher), Ok(RpcOutcome::Stale { current: None }));
    }
}
