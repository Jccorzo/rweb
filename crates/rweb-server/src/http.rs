//! The HTTP server: pages in three representations, the symbol endpoint and server functions.
//!
//! One [`Server`] value holds everything a request needs (the [`AppBundle`] and the
//! [`ServerConfig`]); there is no other state. Every request goes through [`Server::router`],
//! whose single handler classifies the path:
//!
//! - `/_rweb/sym/<hash>`: an item's source, immutable;
//! - `/_rweb/guest/<hash>`: the app's guest module, immutable, when the server has one
//!   ([`ServerConfig::with_guest`]);
//! - `/_rweb/rpc/<name>`: a server function;
//! - anything else under `/_rweb/`: `404`;
//! - anything else: a page, negotiated from `Accept` (`Vary` always set).
//!
//! A frame stream is a response body with explicit states: the stream header, route header
//! and code bundle are ready as soon as the request is checked, and are sent while the loader
//! (started before the code is compressed) is still running; then the props, or a
//! `SERVER_ERROR` frame if the loader fails. Dropping the response (the client went away)
//! aborts the loader. When the server has a guest module serving the page's route, a
//! `GUEST_MODULE` frame announcing it comes first, before the route header, and a
//! `GUEST_INPUT` frame (the page's input: the props and the schema hashes of the server
//! functions the page may call) goes right before the props. An interactive page with a guest
//! module also gets its first frame, rendered natively once the loader has finished
//! ([`crate::first_frame`]), right before the input. A `frame` mode request
//! (`X-Rweb-Mode: frame`) gets the route header, with no code, and that frame only.

use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use bytes::Bytes;
use rweb::doc::{DocBlock, Document};
use rweb::meta::{HandlerError, LoadError, Loaded, Wants};
use rweb::rpc::DecodeLimits;
use rweb_protocol::caps::CapabilityMask;
use rweb_protocol::cuckoo::CacheDigest;
use rweb_protocol::frame::{Compressed, Frame, FrameEncoder, MAX_FRAME_BYTES, StreamFlags};
use rweb_protocol::http::{
    CACHE_IMMUTABLE, GUEST_PATH_PREFIX, HEADER_CACHE, HEADER_IDEMPOTENT, HEADER_MODE,
    HEADER_SCHEMA, MEDIA_FRAME, MEDIA_RPC, MEDIA_SYMBOL, MEDIA_WASM, PATH_PREFIX, RPC_PATH_PREFIX,
    Representation, RequestMode, RpcName, SHELL_PATH_PREFIX, SYMBOL_PATH_PREFIX, VARY_PAGE,
    parse_guest_path, parse_schema_header, parse_symbol_path,
};
use rweb_protocol::payload::{
    BundleItem, CodeBundle, EntryPoint, GuestInput, GuestModule as GuestModuleFrame, ManifestItem,
    ModuleManifest, RouteHeader, ServerError,
};
use rweb_protocol::route::RouteParams;
use tokio::task::JoinHandle;

use crate::build::{AppBundle, BoundRoute, BoundRpc};
use crate::first_frame::{FirstFrameOutcome, FirstFrames};
use crate::guest::GuestModule;
use crate::render::{self, Boot, HtmlPage};
use crate::shell::ShellAssets;
use crate::slicer::Slice;

/// Limits and options of a [`Server`].
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct ServerConfig {
    /// Largest server function request body. Default: 1 MiB.
    pub rpc_body_limit: usize,
    /// Limits on decoding a server function's arguments.
    pub decode_limits: DecodeLimits,
    /// The public origin (`https://example.com`) for `og:url` and the canonical link. Without
    /// it, pages have neither (the `Host` header is the client's to choose).
    pub public_origin: Option<String>,
    /// The zstd level of code bundles. Default: 3.
    pub zstd_level: i32,
    /// The wasm shell: served under `/_rweb/shell/<hash>/`, and loaded by every page's HTML.
    /// Without it (the default) pages have no script but their boot data.
    pub shell: Option<ShellAssets>,
    /// The app's guest module: served under `/_rweb/guest/<hash>`, and announced in the frame
    /// streams of the pages it serves. Without it (the default) no page is announced.
    pub guest: Option<GuestModule>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            rpc_body_limit: 1 << 20,
            decode_limits: DecodeLimits::DEFAULT,
            public_origin: None,
            zstd_level: 3,
            shell: None,
            guest: None,
        }
    }
}

impl ServerConfig {
    /// With a different `rpc_body_limit`.
    #[must_use]
    pub fn with_rpc_body_limit(mut self, bytes: usize) -> Self {
        self.rpc_body_limit = bytes;
        self
    }

    /// With different decode limits.
    #[must_use]
    pub fn with_decode_limits(mut self, limits: DecodeLimits) -> Self {
        self.decode_limits = limits;
        self
    }

    /// With a public origin.
    #[must_use]
    pub fn with_public_origin(mut self, origin: impl Into<String>) -> Self {
        self.public_origin = Some(origin.into());
        self
    }

    /// With the wasm shell's files (read once, at startup: [`ShellAssets::from_dir`]).
    #[must_use]
    pub fn with_shell(mut self, shell: ShellAssets) -> Self {
        self.shell = Some(shell);
        self
    }

    /// With the app's guest module (loaded and checked once, at startup:
    /// [`GuestModule::from_path`]).
    #[must_use]
    pub fn with_guest(mut self, guest: GuestModule) -> Self {
        self.guest = Some(guest);
        self
    }
}

/// The application state: the one value every request reads.
#[derive(Debug)]
struct App {
    bundle: AppBundle,
    config: ServerConfig,
    /// What the server knows about its pages' first frames (their last outcome, whether a
    /// failure was logged): the only state requests write.
    frames: FirstFrames,
}

/// An rweb server for one app.
#[derive(Clone, Debug)]
pub struct Server {
    app: Arc<App>,
}

impl Server {
    /// A server for `bundle`.
    pub fn new(bundle: AppBundle, config: ServerConfig) -> Self {
        Self {
            app: Arc::new(App {
                bundle,
                config,
                frames: FirstFrames::default(),
            }),
        }
    }

    /// The app it serves.
    pub fn bundle(&self) -> &AppBundle {
        &self.app.bundle
    }

    /// What the latest first frame of the page at route pattern `route` (`/orders/{id}`) came
    /// to (sent, with its size, or failed), if the server rendered one since it started.
    pub fn first_frame(&self, route: &str) -> Option<FirstFrameOutcome> {
        self.app.frames.outcome(route)
    }

    /// The router: every path goes to one handler.
    pub fn router(&self) -> axum::Router {
        axum::Router::new()
            .fallback(handle)
            .with_state(self.app.clone())
    }

    /// Serves HTTP/1.1 and HTTP/2 (cleartext, with prior knowledge) on `listener` until
    /// `shutdown` resolves, then stops accepting and waits for open requests to finish.
    pub async fn serve(
        &self,
        listener: tokio::net::TcpListener,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> std::io::Result<()> {
        axum::serve(listener, self.router())
            .with_graceful_shutdown(shutdown)
            .await
    }
}

async fn handle(State(app): State<Arc<App>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let path = parts.uri.path().to_owned();
    if path.starts_with(SYMBOL_PATH_PREFIX) {
        symbol(&app, &parts, &path)
    } else if path.starts_with(RPC_PATH_PREFIX) {
        rpc(&app, &parts, body, &path).await
    } else if path.starts_with(SHELL_PATH_PREFIX) {
        shell(&app, &parts, &path)
    } else if path.starts_with(GUEST_PATH_PREFIX) {
        guest_module(&app, &parts, &path)
    } else if path.starts_with(PATH_PREFIX) || path == "/_rweb" {
        plain(StatusCode::NOT_FOUND, "not found")
    } else {
        page(&app, &parts, &path).await
    }
}

fn plain(status: StatusCode, message: &str) -> Response {
    let mut res = Response::new(Body::from(format!("{message}\n")));
    *res.status_mut() = status;
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    res
}

fn set(headers: &mut HeaderMap, name: &'static str, value: &str) {
    if let Ok(v) = HeaderValue::from_str(value) {
        headers.insert(name, v);
    }
}

/// One header's text: `None` when absent, an error when repeated or not text.
fn header_str<'a>(req: &'a Parts, name: &str) -> Result<Option<&'a str>, ()> {
    let mut values = req.headers.get_all(name).iter();
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(());
    }
    first.to_str().map(Some).map_err(|_| ())
}

// ----- the symbol endpoint -----

fn symbol(app: &App, req: &Parts, path: &str) -> Response {
    if req.method != Method::GET && req.method != Method::HEAD {
        let mut res = plain(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        set(res.headers_mut(), "allow", "GET, HEAD");
        return res;
    }
    let Some(hash) = parse_symbol_path(path) else {
        return plain(StatusCode::NOT_FOUND, "not found");
    };
    let Some(source) = app.bundle.client.symbol(&hash) else {
        return plain(StatusCode::NOT_FOUND, "not found");
    };
    let etag = format!("\"{hash}\"");
    let not_modified = req
        .headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag || t.trim() == "*"));
    let mut res = if not_modified {
        let mut res = Response::new(Body::empty());
        *res.status_mut() = StatusCode::NOT_MODIFIED;
        res
    } else {
        let mut res = Response::new(Body::from(source.to_string()));
        set(res.headers_mut(), "content-type", MEDIA_SYMBOL);
        res
    };
    set(res.headers_mut(), "cache-control", CACHE_IMMUTABLE);
    set(res.headers_mut(), "etag", &etag);
    res
}

// ----- the wasm shell -----

/// A file of the configured shell: immutable (its path names the set's hash), with its own
/// entity tag. No shell, another hash or another name is `404`.
fn shell(app: &App, req: &Parts, path: &str) -> Response {
    if req.method != Method::GET && req.method != Method::HEAD {
        let mut res = plain(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        set(res.headers_mut(), "allow", "GET, HEAD");
        return res;
    }
    let Some(file) = app.config.shell.as_ref().and_then(|s| s.lookup(path)) else {
        return plain(StatusCode::NOT_FOUND, "not found");
    };
    let mut res = if if_none_match(req, file.etag()) {
        let mut res = Response::new(Body::empty());
        *res.status_mut() = StatusCode::NOT_MODIFIED;
        res
    } else {
        let mut res = Response::new(Body::from(Bytes::from_owner(file.bytes().clone())));
        set(res.headers_mut(), "content-type", file.content_type());
        res
    };
    set(res.headers_mut(), "cache-control", CACHE_IMMUTABLE);
    set(res.headers_mut(), "etag", file.etag());
    set(res.headers_mut(), "x-content-type-options", "nosniff");
    res
}

// ----- the guest module -----

/// The app's guest module, at the path naming its hash: immutable, with the hash as its
/// entity tag, sent as it is (the server compresses no other response either). No module,
/// another hash or a path that is not canonical is `404`.
fn guest_module(app: &App, req: &Parts, path: &str) -> Response {
    if req.method != Method::GET && req.method != Method::HEAD {
        let mut res = plain(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        set(res.headers_mut(), "allow", "GET, HEAD");
        return res;
    }
    let Some(module) = app
        .config
        .guest
        .as_ref()
        .filter(|g| parse_guest_path(path).as_ref() == Some(g.hash()))
    else {
        return plain(StatusCode::NOT_FOUND, "not found");
    };
    let mut res = if if_none_match(req, module.etag()) {
        let mut res = Response::new(Body::empty());
        *res.status_mut() = StatusCode::NOT_MODIFIED;
        res
    } else {
        let mut res = Response::new(Body::from(Bytes::from_owner(module.bytes().clone())));
        set(res.headers_mut(), "content-type", MEDIA_WASM);
        res
    };
    set(res.headers_mut(), "cache-control", CACHE_IMMUTABLE);
    set(res.headers_mut(), "etag", module.etag());
    set(res.headers_mut(), "x-content-type-options", "nosniff");
    res
}

/// Whether the request's `If-None-Match` lists `etag` (or is `*`).
fn if_none_match(req: &Parts, etag: &str) -> bool {
    req.headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| v.split(',').any(|t| t.trim() == etag || t.trim() == "*"))
}

// ----- pages -----

/// Why a page request fails before its loader runs, or how its load failed.
struct PageFailure {
    status: StatusCode,
    /// The message the reader sees.
    message: String,
}

impl PageFailure {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    /// A load error as the reader sees it: a `4xx` loader message is the loader's own words
    /// for the reader; a `5xx` is generic (the detail goes to the log).
    fn from_load(route: &str, error: &LoadError) -> Self {
        let status =
            StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let message = match error {
            LoadError::BadParam { .. } => "not found".to_owned(),
            LoadError::Loader { message, .. } if status.is_client_error() => message.clone(),
            _ => {
                tracing::error!(route, %error, "page load failed");
                "the server could not load this page".to_owned()
            }
        };
        Self { status, message }
    }

    fn panicked(route: &str) -> Self {
        tracing::error!(route, "page load panicked");
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the server could not load this page",
        )
    }
}

fn with_vary(mut res: Response) -> Response {
    res.headers_mut()
        .insert(header::VARY, HeaderValue::from_static(VARY_PAGE));
    res
}

/// A failure in the negotiated representation.
fn failure(repr: Representation, path: &str, f: &PageFailure) -> Response {
    let body = match repr {
        Representation::Frame => {
            let mut enc = FrameEncoder::new(StreamFlags::NONE);
            let _ = enc.push(&Frame::ServerError(ServerError {
                status: f.status.as_u16(),
                message: f.message.clone(),
            }));
            Body::from(enc.finish().unwrap_or_default())
        }
        Representation::Html | Representation::Markdown => {
            let reason = f.status.canonical_reason().unwrap_or("Error");
            let doc = Document::new()
                .title(reason)
                .block(DocBlock::heading(1, reason))
                .block(DocBlock::text(f.message.clone()));
            if repr == Representation::Html {
                Body::from(render::html(
                    &doc,
                    &HtmlPage {
                        path,
                        origin: None,
                        boot: None,
                        shell: None,
                    },
                ))
            } else {
                Body::from(render::markdown(&doc))
            }
        }
    };
    let mut res = Response::new(body);
    *res.status_mut() = f.status;
    set(res.headers_mut(), "content-type", repr.content_type());
    with_vary(res)
}

/// `%XX` escapes in a path segment, decoded; `None` for a bad escape or invalid UTF-8.
fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

async fn page(app: &Arc<App>, req: &Parts, path: &str) -> Response {
    let accept = match header_str(req, "accept") {
        Ok(a) => a.map(str::to_owned),
        Err(()) => {
            // Several `Accept` headers are one list (RFC 9110); a value that is not text is
            // not acceptable.
            let joined: Option<Vec<&str>> = req
                .headers
                .get_all("accept")
                .iter()
                .map(|v| v.to_str().ok())
                .collect();
            joined.map(|v| v.join(", "))
        }
    };
    let Some(repr) = Representation::negotiate(accept.as_deref()) else {
        return with_vary(plain(
            StatusCode::NOT_ACCEPTABLE,
            "not acceptable: this page is available as text/html, text/markdown and application/x-rweb-frame",
        ));
    };
    if req.method != Method::GET && req.method != Method::HEAD {
        let mut res = failure(
            repr,
            path,
            &PageFailure::new(StatusCode::METHOD_NOT_ALLOWED, "method not allowed"),
        );
        set(res.headers_mut(), "allow", "GET, HEAD");
        return res;
    }
    let Some((route, params)) = app
        .bundle
        .routes
        .iter()
        .find_map(|r| r.pattern.matches(path).map(|p| (r, p)))
    else {
        return failure(
            repr,
            path,
            &PageFailure::new(StatusCode::NOT_FOUND, "not found"),
        );
    };
    // The route values as the browser's page gets them (the path's text): a first frame is
    // rendered from these, so it matches the guest's first render.
    let raw: Vec<(String, String)> = params
        .iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    let mut decoded = Vec::with_capacity(params.len());
    for (name, value) in params.iter() {
        match percent_decode(value) {
            Some(v) => decoded.push((name.to_owned(), v)),
            None => {
                return failure(
                    repr,
                    path,
                    &PageFailure::new(
                        StatusCode::BAD_REQUEST,
                        format!("route parameter `{name}` is not valid percent-encoded UTF-8"),
                    ),
                );
            }
        }
    }
    let params: RouteParams = decoded.into_iter().collect();
    let head = req.method == Method::HEAD;
    match repr {
        Representation::Frame => frame_page(app, req, path, route, (params, raw), head),
        Representation::Html | Representation::Markdown => {
            document_page(app, repr, path, route, params).await
        }
    }
}

fn spawn_load(
    route: &BoundRoute,
    params: RouteParams,
    wants: Wants,
) -> JoinHandle<Result<Loaded, LoadError>> {
    tokio::spawn((route.meta.load)(params, wants))
}

async fn document_page(
    app: &App,
    repr: Representation,
    path: &str,
    route: &BoundRoute,
    params: RouteParams,
) -> Response {
    let pattern = route.pattern.as_str();
    let loaded = match spawn_load(route, params, Wants::PropsAndDocument).await {
        Ok(Ok(loaded)) => loaded,
        Ok(Err(e)) => return failure(repr, path, &PageFailure::from_load(pattern, &e)),
        Err(_) => return failure(repr, path, &PageFailure::panicked(pattern)),
    };
    let Some(document) = loaded.document else {
        tracing::error!(route = pattern, "the page load returned no document");
        return failure(
            repr,
            path,
            &PageFailure::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the server could not render this page",
            ),
        );
    };
    let body = if repr == Representation::Html {
        let entry = &route.build.entry;
        render::html(
            &document,
            &HtmlPage {
                path,
                origin: app.config.public_origin.as_deref(),
                boot: Some(Boot {
                    route: pattern,
                    module: &entry.module,
                    function: &entry.function,
                    capabilities: route.meta.capabilities,
                    props: &loaded.props,
                }),
                shell: app.config.shell.as_ref(),
            },
        )
    } else {
        render::markdown(&document)
    };
    let mut res = Response::new(Body::from(body));
    set(res.headers_mut(), "content-type", repr.content_type());
    with_vary(res)
}

/// The route header and code bundle for `slice`, given what the client holds.
fn code_frames(
    app: &App,
    target: &str,
    entry: Option<EntryPoint>,
    capabilities: CapabilityMask,
    slice: &Slice,
    digest: Option<&CacheDigest>,
) -> Result<(RouteHeader, Option<Compressed>), String> {
    let mut bundle = CodeBundle::default();
    let mut bundled = std::collections::BTreeSet::new();
    let modules = slice
        .modules
        .iter()
        .map(|m| ModuleManifest {
            name: m.name.clone(),
            items: m
                .items
                .iter()
                .map(|hash| {
                    let cached = digest.is_some_and(|d| d.contains(hash));
                    if !cached && bundled.insert(*hash) {
                        bundle.items.push(BundleItem {
                            hash: *hash,
                            source: app
                                .bundle
                                .client
                                .symbol(hash)
                                .map(|s| s.to_string())
                                .unwrap_or_default(),
                        });
                    }
                    ManifestItem {
                        hash: *hash,
                        bundled: !cached,
                    }
                })
                .collect(),
        })
        .collect();
    let header = RouteHeader {
        target: target.to_owned(),
        entry,
        capabilities,
        modules,
    };
    if bundle.items.is_empty() {
        return Ok((header, None));
    }
    let raw = bundle.encode();
    let uncompressed_len = u32::try_from(raw.len())
        .ok()
        .filter(|l| *l <= MAX_FRAME_BYTES)
        .ok_or_else(|| {
            format!(
                "the code bundle is {} bytes, over the frame limit",
                raw.len()
            )
        })?;
    let bytes = zstd::bulk::compress(&raw, app.config.zstd_level)
        .map_err(|e| format!("zstd failed: {e}"))?;
    Ok((
        header,
        Some(Compressed {
            uncompressed_len,
            bytes,
        }),
    ))
}

/// Reads `X-Rweb-Cache`: absent is `None`; present and invalid is an error.
fn cache_digest(req: &Parts) -> Result<Option<CacheDigest>, String> {
    match header_str(req, HEADER_CACHE) {
        Ok(None) => Ok(None),
        Ok(Some(value)) => CacheDigest::from_header(value)
            .map(Some)
            .map_err(|e| format!("bad X-Rweb-Cache: {e}")),
        Err(()) => Err("X-Rweb-Cache must be one header of text".into()),
    }
}

/// A page's frame stream. `params` are its route values decoded (the loader's) and as the
/// path has them (the first frame's).
fn frame_page(
    app: &Arc<App>,
    req: &Parts,
    path: &str,
    route: &BoundRoute,
    params: (RouteParams, Vec<(String, String)>),
    head: bool,
) -> Response {
    let (params, raw) = params;
    let bad = |message: String| {
        failure(
            Representation::Frame,
            path,
            &PageFailure::new(StatusCode::BAD_REQUEST, message),
        )
    };
    let mode = match header_str(req, HEADER_MODE) {
        Ok(value) => match RequestMode::from_header(value) {
            Ok(mode) => mode,
            Err(e) => return bad(format!("bad X-Rweb-Mode: {e}")),
        },
        Err(()) => return bad("X-Rweb-Mode must be one header of text".into()),
    };
    let digest = match cache_digest(req) {
        Ok(d) => d,
        Err(message) => return bad(message),
    };
    let mut res = Response::new(Body::new(FrameBody::empty()));
    set(res.headers_mut(), "content-type", MEDIA_FRAME);
    let res = with_vary(res);
    if head {
        return res;
    }
    let code_only = mode == RequestMode::CodeOnly;
    let frame_only = mode == RequestMode::FrameOnly;
    // Start the loader first, so it runs while the code is compressed and sent.
    let loading = (!code_only).then(|| spawn_load(route, params, Wants::Props));
    let mut flags = StreamFlags::NONE;
    if digest.is_some() && !frame_only {
        flags = flags | StreamFlags::SYMBOL_SLICED;
    }
    if code_only {
        flags = flags | StreamFlags::CODE_ONLY;
    }
    if frame_only {
        flags = flags | StreamFlags::FRAME_ONLY;
    }
    let mut encoder = FrameEncoder::new(flags);
    let pattern = route.pattern.as_str();
    let frames = if frame_only {
        Ok((frame_only_header(pattern, route), None))
    } else {
        code_frames(
            app,
            pattern,
            Some(route.build.entry.clone()),
            route.meta.capabilities,
            &route.build.slice,
            digest.as_ref(),
        )
    };
    // The guest module first, so a client starts fetching and compiling it while the code and
    // the props are on their way; its input goes right before the props. A frame-only stream
    // announces none.
    let guest = loading
        .as_ref()
        .filter(|_| !frame_only)
        .and_then(|_| guest_offer(app, route));
    // An interactive page's first frame, for a client that runs its guest module, or that
    // asked for the frame only.
    let first_frame = route
        .meta
        .first_frame
        .filter(|_| frame_only || guest.is_some())
        .map(|render| FirstFrameJob {
            app: app.clone(),
            render,
            params: raw,
        });
    let pushed = frames.and_then(|(header, code)| {
        if let Some(offer) = &guest {
            encoder
                .push(&Frame::GuestModule(offer.frame.clone()))
                .map_err(|e| e.to_string())?;
        }
        encoder
            .push(&Frame::RouteHeader(header))
            .map_err(|e| e.to_string())?;
        if let Some(code) = code {
            encoder
                .push(&Frame::CodeBundle(code))
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    });
    let state = match (pushed, loading) {
        (Err(e), loading) => {
            if let Some(task) = loading {
                task.abort();
            }
            tracing::error!(route = pattern, error = %e, "cannot encode the code frames");
            let _ = encoder.push(&Frame::ServerError(ServerError {
                status: 500,
                message: "the server could not send this page's code".into(),
            }));
            BodyState::Ready {
                bytes: Bytes::from(encoder.take_bytes()),
                then: None,
            }
        }
        (Ok(()), loading) => {
            let bytes = Bytes::from(encoder.take_bytes());
            BodyState::Ready {
                bytes,
                then: loading.map(|task| Loading {
                    task,
                    encoder,
                    route: pattern.to_owned(),
                    guest,
                    first_frame,
                    frame_only,
                }),
            }
        }
    };
    let (parts, _) = res.into_parts();
    Response::from_parts(parts, Body::new(FrameBody { state }))
}

/// The props frame is still to come.
struct Loading {
    task: JoinHandle<Result<Loaded, LoadError>>,
    encoder: FrameEncoder,
    route: String,
    /// The guest module the stream announced, whose input goes before the props.
    guest: Option<GuestOffer>,
    /// The page's first frame, rendered once the loader has finished, if it gets one.
    first_frame: Option<FirstFrameJob>,
    /// The stream is frame-only: after the first frame (or the loader's failure) it ends.
    frame_only: bool,
}

/// What rendering a page's first frame needs once its loader has finished.
struct FirstFrameJob {
    app: Arc<App>,
    /// The page's render (`#[page]`'s adapter).
    render: rweb::guest::RenderFn,
    /// Its route values as the path has them.
    params: Vec<(String, String)>,
}

/// The route header of a frame-only stream: the page's route, entry and manifest, with no
/// item bundled.
fn frame_only_header(target: &str, route: &BoundRoute) -> RouteHeader {
    RouteHeader {
        target: target.to_owned(),
        entry: Some(route.build.entry.clone()),
        capabilities: route.meta.capabilities,
        modules: route
            .build
            .slice
            .modules
            .iter()
            .map(|m| ModuleManifest {
                name: m.name.clone(),
                items: m
                    .items
                    .iter()
                    .map(|hash| ManifestItem {
                        hash: *hash,
                        bundled: false,
                    })
                    .collect(),
            })
            .collect(),
    }
}

/// The guest module a page's stream announces, and what its input needs besides the props.
struct GuestOffer {
    /// The `GUEST_MODULE` frame's payload.
    frame: GuestModuleFrame,
    /// The server functions the page may call, with their schema hashes.
    schemas: Vec<(String, u64)>,
}

/// The guest module offered for `route`, if the server has one serving it.
fn guest_offer(app: &App, route: &BoundRoute) -> Option<GuestOffer> {
    let module = app.config.guest.as_ref()?;
    if !module.serves(route.pattern.as_str()) {
        return None;
    }
    let d = module.description();
    Some(GuestOffer {
        frame: GuestModuleFrame {
            module: *module.hash(),
            size: u32::try_from(module.bytes().len()).ok()?,
            contract: d.contract,
            level: d.level?,
        },
        schemas: route
            .build
            .calls
            .iter()
            .map(|(name, schema)| (name.as_str().to_owned(), schema.as_u64()))
            .collect(),
    })
}

/// The `GUEST_INPUT` frame of a page whose loader produced `props`: the bytes an rweb guest
/// expects ([`rweb::guest::PageInput`]): the props, as the interpreted page gets them, and the
/// schema hashes its stubs carry.
fn guest_input(offer: &GuestOffer, props: &[u8]) -> Result<Frame, String> {
    let input = postcard::to_allocvec(&rweb::guest::PageInput {
        props: props.to_vec(),
        schemas: offer.schemas.clone(),
    })
    .map_err(|e| e.to_string())?;
    Ok(Frame::GuestInput(GuestInput { input }))
}

/// Where a frame stream response body is.
enum BodyState {
    /// These bytes are ready (the stream header, route header and code); then maybe the props.
    Ready { bytes: Bytes, then: Option<Loading> },
    /// Waiting for the loader.
    Loading(Loading),
    /// Everything was sent.
    Done,
}

/// A frame stream response body: the only place that decides what is sent next.
struct FrameBody {
    state: BodyState,
}

impl FrameBody {
    /// A body with nothing in it (the answer to `HEAD`): its size is unknown, as a `GET`'s
    /// would be.
    fn empty() -> Self {
        Self {
            state: BodyState::Done,
        }
    }
}

impl Drop for FrameBody {
    fn drop(&mut self) {
        // The client went away before the props: stop loading them.
        match &self.state {
            BodyState::Loading(l) | BodyState::Ready { then: Some(l), .. } => l.task.abort(),
            _ => {}
        }
    }
}

/// The last frame of a stream from the load's outcome.
fn props_frame(
    route: &str,
    outcome: Result<Result<Loaded, LoadError>, tokio::task::JoinError>,
) -> Frame {
    let failure = match outcome {
        Ok(Ok(loaded)) => return Frame::InitialProps(loaded.props),
        Ok(Err(e)) => PageFailure::from_load(route, &e),
        Err(_) => PageFailure::panicked(route),
    };
    Frame::ServerError(ServerError {
        status: failure.status.as_u16(),
        message: failure.message,
    })
}

impl http_body::Body for FrameBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, Infallible>>> {
        match std::mem::replace(&mut self.state, BodyState::Done) {
            BodyState::Ready { bytes, then } => {
                if let Some(loading) = then {
                    self.state = BodyState::Loading(loading);
                }
                Poll::Ready(Some(Ok(http_body::Frame::data(bytes))))
            }
            BodyState::Loading(mut loading) => match Pin::new(&mut loading.task).poll(cx) {
                Poll::Pending => {
                    self.state = BodyState::Loading(loading);
                    Poll::Pending
                }
                Poll::Ready(outcome) => {
                    let frame = props_frame(&loading.route, outcome);
                    let mut encoder = loading.encoder;
                    if let (Some(job), Frame::InitialProps(props)) = (loading.first_frame, &frame) {
                        // A page whose render fails sends no frame (logged once per route).
                        let rendered = job.app.frames.render(
                            &loading.route,
                            job.render,
                            job.params,
                            props.clone(),
                            job.app.config.zstd_level,
                        );
                        if let Some(Err(e)) = rendered.map(|f| encoder.push(&Frame::FirstFrame(f)))
                        {
                            tracing::error!(route = loading.route, error = %e, "cannot send the first frame");
                        }
                    }
                    if loading.frame_only {
                        // Nothing else but the loader's failure.
                        if let Frame::ServerError(_) = &frame {
                            let _ = encoder.push(&frame);
                        }
                        return Poll::Ready(Some(Ok(http_body::Frame::data(Bytes::from(
                            encoder.take_bytes(),
                        )))));
                    }
                    if let (Some(offer), Frame::InitialProps(props)) = (&loading.guest, &frame) {
                        // Refused (too large, say): the props come without it, and a client
                        // shows the page interpreted.
                        let pushed = guest_input(offer, props)
                            .and_then(|f| encoder.push(&f).map_err(|e| e.to_string()));
                        if let Err(e) = pushed {
                            tracing::error!(route = loading.route, error = %e, "cannot send the guest module's input");
                        }
                    }
                    if let Err(e) = encoder.push(&frame) {
                        tracing::error!(route = loading.route, error = %e, "cannot encode the props");
                        let _ = encoder.push(&Frame::ServerError(ServerError {
                            status: 500,
                            message: "the server could not send this page's props".into(),
                        }));
                    }
                    Poll::Ready(Some(Ok(http_body::Frame::data(Bytes::from(
                        encoder.take_bytes(),
                    )))))
                }
            },
            BodyState::Done => Poll::Ready(None),
        }
    }

    fn is_end_stream(&self) -> bool {
        matches!(self.state, BodyState::Done)
    }
}

// ----- server functions -----

/// Where a server function request ended: the one place that maps outcomes to responses.
enum RpcOutcome {
    MethodNotAllowed,
    NotFound,
    UnsupportedMediaType,
    BadRequest(String),
    /// The caller was built against another schema: the current one, and the code to load.
    Conflict(Result<Vec<u8>, String>),
    TooLarge,
    Failed,
    Ok(Vec<u8>),
}

fn media_type(value: &str) -> String {
    value
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

async fn rpc(app: &App, req: &Parts, body: Body, path: &str) -> Response {
    let (outcome, known) = rpc_outcome(app, req, body, path).await;
    let mut res = match outcome {
        RpcOutcome::MethodNotAllowed => {
            let mut res = plain(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
            set(res.headers_mut(), "allow", "POST");
            res
        }
        RpcOutcome::NotFound => plain(StatusCode::NOT_FOUND, "no such server function"),
        RpcOutcome::UnsupportedMediaType => plain(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "a server function call is application/x-rweb-rpc",
        ),
        RpcOutcome::BadRequest(message) => plain(StatusCode::BAD_REQUEST, &message),
        RpcOutcome::TooLarge => plain(
            StatusCode::PAYLOAD_TOO_LARGE,
            "the request body is too large",
        ),
        RpcOutcome::Failed => plain(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the server function failed",
        ),
        RpcOutcome::Conflict(Ok(stream)) => {
            let mut res = Response::new(Body::from(stream));
            *res.status_mut() = StatusCode::CONFLICT;
            set(res.headers_mut(), "content-type", MEDIA_FRAME);
            res
        }
        RpcOutcome::Conflict(Err(e)) => {
            tracing::error!(path, error = %e, "cannot encode the upgrade stream");
            let mut res = plain(
                StatusCode::CONFLICT,
                "the server function changed; reload the page",
            );
            *res.status_mut() = StatusCode::CONFLICT;
            res
        }
        RpcOutcome::Ok(bytes) => {
            let mut res = Response::new(Body::from(bytes));
            set(res.headers_mut(), "content-type", MEDIA_RPC);
            res
        }
    };
    if let Some(rpc) = known {
        set(
            res.headers_mut(),
            HEADER_SCHEMA,
            &rpc.build.decl.schema.to_string(),
        );
        set(
            res.headers_mut(),
            HEADER_IDEMPOTENT,
            if rpc.build.decl.idempotent {
                "true"
            } else {
                "false"
            },
        );
    }
    res
}

/// Method, name, media type, schema (before the body is read), body limit, then decode, run
/// and encode, in that order.
async fn rpc_outcome<'a>(
    app: &'a App,
    req: &Parts,
    body: Body,
    path: &str,
) -> (RpcOutcome, Option<&'a BoundRpc>) {
    if req.method != Method::POST {
        return (RpcOutcome::MethodNotAllowed, None);
    }
    let Some(rpc) = RpcName::from_rpc_path(path).and_then(|n| app.bundle.rpcs.get(&n)) else {
        return (RpcOutcome::NotFound, None);
    };
    let known = Some(rpc);
    let content_type = req
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(media_type);
    if content_type.as_deref() != Some(MEDIA_RPC) {
        return (RpcOutcome::UnsupportedMediaType, known);
    }
    let schema = match header_str(req, HEADER_SCHEMA) {
        Ok(Some(value)) => match parse_schema_header(value) {
            Ok(s) => s,
            Err(e) => {
                return (
                    RpcOutcome::BadRequest(format!("bad X-Rweb-Schema: {e}")),
                    known,
                );
            }
        },
        Ok(None) => {
            return (
                RpcOutcome::BadRequest("X-Rweb-Schema is required".into()),
                known,
            );
        }
        Err(()) => {
            return (
                RpcOutcome::BadRequest("X-Rweb-Schema must be one header of text".into()),
                known,
            );
        }
    };
    if schema != rpc.build.decl.schema {
        let digest = match cache_digest(req) {
            Ok(d) => d,
            Err(message) => return (RpcOutcome::BadRequest(message), known),
        };
        return (
            RpcOutcome::Conflict(upgrade_stream(app, rpc, digest.as_ref())),
            known,
        );
    }
    let limit = app.config.rpc_body_limit;
    let declared = req
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|len| len > limit as u64) {
        return (RpcOutcome::TooLarge, known);
    }
    let body = match axum::body::to_bytes(body, limit).await {
        Ok(body) => body,
        Err(e) => {
            let too_large = std::error::Error::source(&e)
                .is_some_and(|s| s.is::<http_body_util::LengthLimitError>());
            return if too_large {
                (RpcOutcome::TooLarge, known)
            } else {
                (
                    RpcOutcome::BadRequest("the request body could not be read".into()),
                    known,
                )
            };
        }
    };
    let name = rpc.build.decl.name.to_string();
    match tokio::spawn((rpc.meta.handler)(body.to_vec(), app.config.decode_limits)).await {
        Ok(Ok(bytes)) => (RpcOutcome::Ok(bytes), known),
        Ok(Err(HandlerError::Decode(detail))) => {
            tracing::debug!(name, detail, "arguments do not decode");
            (
                RpcOutcome::BadRequest(
                    "the request body does not decode as this function's arguments".into(),
                ),
                known,
            )
        }
        Ok(Err(e @ HandlerError::Encode(_))) => {
            tracing::error!(name, error = %e, "server function failed");
            (RpcOutcome::Failed, known)
        }
        Err(_) => {
            tracing::error!(name, "server function panicked");
            (RpcOutcome::Failed, known)
        }
    }
}

/// The code-only stream a `409` carries: the modules the function's stub needs, the items the
/// client lacks bundled.
fn upgrade_stream(
    app: &App,
    rpc: &BoundRpc,
    digest: Option<&CacheDigest>,
) -> Result<Vec<u8>, String> {
    let mut flags = StreamFlags::CODE_ONLY;
    if digest.is_some() {
        flags = flags | StreamFlags::SYMBOL_SLICED;
    }
    let (header, code) = code_frames(
        app,
        rpc.build.decl.name.as_str(),
        None,
        CapabilityMask::EMPTY,
        &rpc.build.slice,
        digest,
    )?;
    let mut enc = FrameEncoder::new(flags);
    enc.push(&Frame::RouteHeader(header))
        .map_err(|e| e.to_string())?;
    if let Some(code) = code {
        enc.push(&Frame::CodeBundle(code))
            .map_err(|e| e.to_string())?;
    }
    enc.finish().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("a%20b").as_deref(), Some("a b"));
        assert_eq!(percent_decode("%C3%A9").as_deref(), Some("é"));
        assert_eq!(percent_decode("%zz"), None);
        assert_eq!(percent_decode("%4"), None);
        assert_eq!(percent_decode("%FF"), None, "not UTF-8");
        assert_eq!(percent_decode("plain").as_deref(), Some("plain"));
    }
}
