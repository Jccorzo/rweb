//! The HTTP server: pages in three representations, the guest modules and server functions.
//!
//! One [`Server`] value holds everything a request needs (the [`AppBundle`] and the
//! [`ServerConfig`]); there is no other state. An interactive page runs only as a guest, from
//! the one module that serves it, so [`Server::new`] refuses an app with an interactive page
//! that no guest module given serves or that two serve, and a module built from other source
//! than the app ([`StartError`]). Every request goes through [`Server::router`],
//! whose single handler classifies the path:
//!
//! - `/_rweb/guest/<hash>`: one of the app's guest modules, immutable, when the server has any
//!   ([`ServerConfig::with_guest`]);
//! - `/_rweb/shell/<hash>/<name>`: a file of the wasm shell, when the server has one;
//! - `/_rweb/rpc/<name>`: a server function;
//! - `/_rweb/page`: the events of a server-driven page ([`crate::pages`]);
//! - anything else under `/_rweb/`: `404`;
//! - anything else: a page, negotiated from `Accept` (`Vary` always set).
//!
//! A frame stream (protocol major 2) is a response body with explicit states: the stream
//! header, the `GUEST_MODULE` frame announcing the guest module serving the page's route, and
//! the route header are ready as soon as the request is checked, and are sent while the loader
//! is still running. Once it has finished come the page's first frame, rendered natively
//! ([`crate::first_frame`]), and the `GUEST_INPUT` frame (the page's input: the loader's output
//! and the schema hashes of the server functions the page may call), or a `SERVER_ERROR`
//! frame if the loader fails or the input cannot be sent. Dropping the response (the client
//! went away) aborts the loader. A `frame` mode request (`X-Rweb-Mode: frame`) gets the route
//! header and that frame only (a document or scene page's data instead, for such a page).
//!
//! A client that runs guest modules lists those of the origin it holds (`X-Rweb-Guests`). When
//! it lacks the module a page's stream announces, the announcement says the module's bytes
//! follow, and they do, as the stream's last frame (`GUEST_BYTES_ZSTD`, after the input): the
//! server compressed them once, at startup, and sends them this way only when they are at most
//! [`ServerConfig::module_in_stream_limit`]. A client without the header, one that holds the
//! module, and every frame-only and page-data stream get no bytes.
//!
//! A request for a document or scene page waits for the loader, and the page rendered natively
//! from the loader's props: the stream is the route header and the page's data
//! (`DOCUMENT_ZSTD` or `SCENE_ZSTD`, or the forms any language can write, `CONTENT_ZSTD` and
//! `SCENE_DESC_ZSTD`, to a client that reads them). A loader that fails gives a stream of its
//! `SERVER_ERROR` alone, and so does a render that fails (`500`).
//! A page that runs on the server ([`Server::runs`]) gets no module: its stream is the route
//! header, then, once the loader has finished and the page's instance started, its first frame
//! and the `SERVER_PAGE` frame naming the instance ([`crate::pages`]). Its HTML starts no
//! instance and names none: with a shell configured it loads the shell, which asks for that
//! stream.
//!
//! `stream_shape` is the one place that decides which stream a request gets.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use bytes::Bytes;
use rweb::data::DataKind;
use rweb::data::PageData;
use rweb::doc::{DocBlock, Document};
use rweb::meta::{BuildIdentity, Runs, ServerFnMeta};
use rweb::meta::{HandlerError, LoadError, Loaded, RenderError, Rendered, Wants};
use rweb::request::RequestContext;
use rweb::rpc::DecodeLimits;
use rweb_protocol::frame::{Compressed, Frame, FrameEncoder, StreamFlags};
use rweb_protocol::hash::SchemaHash;
use rweb_protocol::http::{
    CACHE_IMMUTABLE, GUEST_PATH_PREFIX, HEADER_GUESTS, HEADER_IDEMPOTENT, HEADER_MODE,
    HEADER_PURPOSE, HEADER_SCHEMA, HeldGuests, MEDIA_FRAME, MEDIA_RPC, MEDIA_WASM, PATH_PREFIX,
    PURPOSE_AHEAD, Payloads, RPC_PATH_PREFIX, Representation, RequestMode, RpcName,
    SHELL_PATH_PREFIX, STATUS_AHEAD_DECLINED, VARY_PAGE, asked_level, parse_guest_path,
    parse_schema_header,
};
use rweb_protocol::payload::{
    GuestBytes, GuestInput, GuestModule as GuestModuleFrame, RouteHeader, ServerError,
};
use rweb_protocol::route::RouteParams;
use tokio::task::JoinHandle;

use crate::build::{AppBundle, BoundRoute, schema_hash};
use crate::content::{Parts as ContentParts, Takes};
use crate::first_frame::{FirstFrameOutcome, FirstFrames, SceneForm};
use crate::guest::GuestModule;
use crate::html_body;
use crate::pages::{ClockHandle, PageClock, PageLimits, Pages};
use crate::render::{self, Boot, BootGuest, BootRuns, HtmlPage, ShellPage};
use crate::shell::ShellAssets;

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
    /// The zstd level of the frames a stream compresses for each request (first frames, page
    /// data). Default: 3.
    pub zstd_level: i32,
    /// The wasm shell: served under `/_rweb/shell/<hash>/`, and loaded by every page's HTML.
    /// Without it (the default) pages have no script but their boot data.
    pub shell: Option<ShellAssets>,
    /// The app's guest modules: each served under `/_rweb/guest/<hash>`, and announced in the
    /// frame streams of the pages it serves. Most apps have one; a large one splits its pages
    /// over several, each page in exactly one of them. Without any (the default) no page is
    /// announced.
    pub guests: Vec<GuestModule>,
    /// What the server does with a page request a client makes ahead of a navigation
    /// (`X-Rweb-Purpose: ahead`). Default: [`FetchAhead::Serve`].
    pub fetch_ahead: FetchAhead,
    /// The most bytes of a guest module, compressed, that go in a page's own stream for a
    /// client that lacks the module (`X-Rweb-Guests`). A module that compresses to more is
    /// announced only, and the client fetches it from its address. `0` never sends it this
    /// way. Default: [`DEFAULT_MODULE_IN_STREAM_LIMIT`].
    pub module_in_stream_limit: usize,
    /// Where the logic of the interactive pages at these route patterns runs, over what their
    /// `#[page]` says ([`ServerConfig::with_page_runs`]).
    pub page_runs: Vec<(String, Runs)>,
    /// The bounds of the instances of pages that run on the server.
    pub page_limits: PageLimits,
    /// The clock of those instances (the system's by default).
    pub page_clock: ClockHandle,
}

/// The default [`ServerConfig::module_in_stream_limit`]: 256 KiB. On a first visit the module
/// crosses the network either way, so its bytes in the page's stream cost nothing the client
/// would not fetch, and save it the round trip of asking. What they can cost is the client
/// that held the module and could not say so (its list is bounded): these bytes for nothing.
/// At 256 KiB that is about the time of one round trip on a slow link (some 200 ms at 10 Mbit/s),
/// about what sending them saves.
pub const DEFAULT_MODULE_IN_STREAM_LIMIT: usize = 256 * 1024;

/// The zstd level each guest module is compressed at, once, when the server starts: the
/// highest of the usual levels, since it is paid once and every first visit gains from it.
pub const GUEST_MODULE_ZSTD_LEVEL: i32 = 19;

/// What a server does with a frame-only page request a client makes ahead of a navigation the
/// user may start (`X-Rweb-Purpose: ahead`; see `docs/PROTOCOL.md`). Either way the request
/// is counted ([`Server::fetch_ahead`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum FetchAhead {
    /// Answered as any frame-only request: the route header and the page's first frame (or
    /// its data), after running its loader.
    #[default]
    Serve,
    /// Declined with `503`, before anything of the page runs: the client drops the attempt
    /// without a word, and loads the page when the user follows the link.
    Decline,
}

/// How many fetches ahead of a navigation a [`Server`] answered and declined since it
/// started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FetchAheadCount {
    /// Answered as frame-only requests.
    pub served: u64,
    /// Declined ([`FetchAhead::Decline`]).
    pub declined: u64,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            rpc_body_limit: 1 << 20,
            decode_limits: DecodeLimits::DEFAULT,
            public_origin: None,
            zstd_level: 3,
            shell: None,
            guests: Vec::new(),
            fetch_ahead: FetchAhead::Serve,
            module_in_stream_limit: DEFAULT_MODULE_IN_STREAM_LIMIT,
            page_runs: Vec::new(),
            page_limits: PageLimits::DEFAULT,
            page_clock: ClockHandle::default(),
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

    /// With a guest module of the app (loaded and checked once, at startup:
    /// [`GuestModule::from_path`]), besides those it already has. An app whose pages are all in
    /// one module gives that one; an app that splits them gives each of its modules.
    #[must_use]
    pub fn with_guest(self, guest: GuestModule) -> Self {
        self.with_guests([guest])
    }

    /// With several guest modules of the app, besides those it already has. Their order does
    /// not matter to a page: each page is served by the one module that lists it.
    #[must_use]
    pub fn with_guests(mut self, guests: impl IntoIterator<Item = GuestModule>) -> Self {
        self.guests.extend(guests);
        self
    }

    /// With a different answer to fetches ahead of a navigation.
    #[must_use]
    pub fn with_fetch_ahead(mut self, fetch_ahead: FetchAhead) -> Self {
        self.fetch_ahead = fetch_ahead;
        self
    }

    /// With a different bound on a guest module's bytes in a page's stream.
    #[must_use]
    pub fn with_module_in_stream_limit(mut self, bytes: usize) -> Self {
        self.module_in_stream_limit = bytes;
        self
    }

    /// With the logic of the interactive page at route pattern `route` (`/orders/{id}`)
    /// running as `runs` says, whatever its `#[page]` says: one page source, either place.
    #[must_use]
    pub fn with_page_runs(mut self, route: impl Into<String>, runs: Runs) -> Self {
        let route = route.into();
        self.page_runs.retain(|(r, _)| *r != route);
        self.page_runs.push((route, runs));
        self
    }

    /// With other bounds on the instances of pages that run on the server.
    #[must_use]
    pub fn with_page_limits(mut self, limits: PageLimits) -> Self {
        self.page_limits = limits;
        self
    }

    /// With another clock for the instances of pages that run on the server (a test's
    /// [`crate::pages::ManualClock`]).
    #[must_use]
    pub fn with_page_clock(mut self, clock: std::sync::Arc<dyn PageClock>) -> Self {
        self.page_clock = ClockHandle(clock);
        self
    }
}

/// A guest module as the server offers it: the module, and what was made of its bytes once, at
/// startup.
#[derive(Debug)]
struct Offered {
    module: GuestModule,
    /// Whether it runs a page of the app: only then was it checked against the app's build, and
    /// only then do calls come with its hash.
    runs_a_page: bool,
    /// Its bytes as they go in a stream (`None` when they could not be compressed).
    stream: Option<Compressed>,
    /// The same bytes as the module's `zstd` form at its address.
    zstd: Option<Bytes>,
}

impl Offered {
    fn new(module: GuestModule, runs_a_page: bool) -> Self {
        let stream = compress_module(&module);
        Self {
            zstd: stream.as_ref().map(|c| Bytes::from(c.bytes.clone())),
            stream,
            module,
            runs_a_page,
        }
    }

    /// How large its bytes are in a stream, if they can go in one.
    fn stream_size(&self) -> Option<usize> {
        self.stream.as_ref().map(|c| c.bytes.len())
    }
}

/// The application state: the one value every request reads.
#[derive(Debug)]
struct App {
    bundle: AppBundle,
    /// Its configuration, without the guest modules: those are [`App::modules`].
    config: ServerConfig,
    /// What the server knows about its pages' first frames (their last outcome, what was said
    /// of them once): the only state requests write, with the fetch-ahead counters.
    frames: FirstFrames,
    /// Fetches ahead of a navigation answered.
    ahead_served: AtomicU64,
    /// Fetches ahead of a navigation declined.
    ahead_declined: AtomicU64,
    /// The app's guest modules, in the configuration's order.
    modules: Vec<Arc<Offered>>,
    /// The `zstd` form of each shell file it saves bytes for, by name: compressed once, at
    /// startup.
    shell_zstd: Vec<(String, Bytes)>,
    /// Streams that carried a guest module's bytes.
    modules_in_stream: AtomicU64,
    /// The instances of the pages that run on the server (`None` when none does).
    pages: Option<Pages>,
}

impl App {
    /// Where the logic of the page at `route` runs: the configuration's word, else its
    /// `#[page]`'s. A document or scene page has none; it is [`Runs::Guest`] then.
    fn runs(&self, route: &BoundRoute) -> Runs {
        runs_under(&self.config, route)
    }

    /// Whether a guest runs the page at `route`: an interactive page (one without data, whether
    /// or not the server can render its first frame) that does not run on the server.
    fn guest_runs(&self, route: &BoundRoute) -> bool {
        route.meta.data.is_none() && self.runs(route) == Runs::Guest
    }

    /// The guest module that runs the page at `route`: the one that lists it, when a guest runs
    /// it. The one place that says which module is a page's.
    fn guest_for(&self, route: &BoundRoute) -> Option<&Arc<Offered>> {
        self.modules
            .iter()
            .find(|m| m.module.serves(route.pattern.as_str()))
            .filter(|_| self.guest_runs(route))
    }

    /// The current schema hashes of server function `name`, one for each guest module that runs
    /// a page, in the configuration's order: the pages of a module call with the module's own.
    /// A module that runs none may be of any build (the server's start checks those that run
    /// pages), so a call from a page of it is stale. Without a module that runs a page there is
    /// one hash, of the name alone. Never empty.
    fn schemas(&self, name: &RpcName) -> impl Iterator<Item = SchemaHash> {
        let mut running = self.modules.iter().filter(|m| m.runs_a_page).peekable();
        let bare = running.peek().is_none().then(|| schema_hash(name, None));
        running
            .map(|m| schema_hash(name, Some(m.module.hash())))
            .chain(bare)
    }
}

/// An rweb server for one app.
#[derive(Clone, Debug)]
pub struct Server {
    app: Arc<App>,
}

/// The command that builds an app's guest module, as a start-up error names it.
pub const GUEST_BUILD_COMMAND: &str = "cargo run -p rweb-guest-build -- <the app's guest crate>";

/// Why a [`Server`] does not start.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StartError {
    /// Interactive pages that no guest module serves: such a page runs only as a guest, so the
    /// server would have nothing to offer for them. Either the server has no module, or none of
    /// its modules lists these routes.
    UnservedPages {
        /// The route patterns, in the app's order.
        routes: Vec<String>,
        /// Whether the server was given a module at all.
        has_module: bool,
    },
    /// Interactive pages that more than one of the guest modules given serve: a page runs from
    /// one module, and nothing says which. Two guest crates list the page, or the same module
    /// was given twice.
    DuplicatePages {
        /// Each such page, in the app's order: its route pattern, and the hashes of the modules
        /// that list it (as `rweb-guest-build` prints them), in the configuration's order.
        pages: Vec<(String, Vec<String>)>,
    },
    /// The thread of the instances of pages that run on the server could not start.
    PageThread(String),
    /// A guest module was built from other source than the app: the interactive pages it
    /// serves carry a build identity (`rweb::meta::BuildIdentity`) and the module carries
    /// none, or another one. Its page code is not the server's, so the server does not offer
    /// it. When several modules carry the same wrong identity (or none), this names the pages of
    /// all of them.
    ///
    /// Building the module again from the server's source clears it. When both were already
    /// built from the same source, one of them was compiled before a file no source names was
    /// added under the app crate's `src/`: touching any of the crate's source files and
    /// building both again clears that (`docs/SERVER.md`, section 2, also says how an app
    /// avoids it).
    OtherSource {
        /// The routes whose identity their module does not carry, in the app's order.
        routes: Vec<String>,
        /// The identity those pages carry (the first one's, should they differ).
        app: BuildIdentity,
        /// The identity the module carries, as its self-description has it; `None` when it
        /// carries none.
        module: Option<Vec<u8>>,
    },
}

/// Route patterns as an error names them: `` `/a`, `/b` ``.
fn listed(routes: &[String]) -> String {
    let quoted: Vec<String> = routes.iter().map(|r| format!("`{r}`")).collect();
    quoted.join(", ")
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnservedPages {
                routes,
                has_module: true,
            } => write!(
                f,
                "no guest module given serves the interactive pages {}; list each in the \
                 `rweb::guest_pages!` of one guest crate, build it again (`{GUEST_BUILD_COMMAND}`) \
                 and give it to the server (`ServerConfig::with_guest`)",
                listed(routes)
            ),
            Self::UnservedPages {
                routes,
                has_module: false,
            } => write!(
                f,
                "the interactive pages {} run only as a guest module, and the server has none; \
                 build it (`{GUEST_BUILD_COMMAND}`) and give it to the server \
                 (`ServerConfig::with_guest`)",
                listed(routes)
            ),
            Self::DuplicatePages { pages } => {
                let pages: Vec<String> = pages
                    .iter()
                    .map(|(route, modules)| format!("`{route}` ({})", modules.join(", ")))
                    .collect();
                write!(
                    f,
                    "more than one of the guest modules given serve the interactive pages {}, \
                     and a page runs from one; leave each in the `rweb::guest_pages!` of one \
                     guest crate, build the others again (`{GUEST_BUILD_COMMAND}`) and give the \
                     server each module once",
                    pages.join(", ")
                )
            }
            Self::PageThread(e) => {
                write!(f, "the thread of the pages that run on the server: {e}")
            }
            Self::OtherSource {
                routes,
                app,
                module,
            } => {
                let module = match module {
                    Some(bytes) => format!(
                        "it belongs to build {}",
                        bytes
                            .iter()
                            .take(8)
                            .map(|b| format!("{b:02x}"))
                            .collect::<String>()
                    ),
                    None => "it says no build it belongs to".to_owned(),
                };
                write!(
                    f,
                    "the guest module of the pages {} was built from other source than this \
                     server: {module}, and the pages to build {app}; build it again from the \
                     server's source (`{GUEST_BUILD_COMMAND}`) and give it to the server",
                    listed(routes)
                )
            }
        }
    }
}

impl std::error::Error for StartError {}

/// Where the interactive page at `route` runs, under `config`.
fn runs_under(config: &ServerConfig, route: &BoundRoute) -> Runs {
    if route.meta.first_frame.is_none() {
        return Runs::Guest;
    }
    config
        .page_runs
        .iter()
        .find(|(r, _)| r == route.pattern.as_str())
        .map_or(route.meta.runs, |(_, runs)| *runs)
}

/// The interactive pages of `bundle` that run as guests under `config`, each with the modules of
/// `config` that list it. A page that runs on the server needs no module, and is not here: its
/// code is the server's own.
fn guest_pages<'a>(
    bundle: &'a AppBundle,
    config: &'a ServerConfig,
) -> impl Iterator<Item = (&'a BoundRoute, Vec<&'a GuestModule>)> {
    bundle
        .routes
        .iter()
        .filter(|r| r.meta.data.is_none() && runs_under(config, r) == Runs::Guest)
        .map(|r| {
            let serve = |m: &&GuestModule| m.serves(r.pattern.as_str());
            (r, config.guests.iter().filter(serve).collect())
        })
}

/// Whether the modules of `config` are the ones `bundle`'s pages need: every page that runs as a
/// guest is in exactly one of them, and that one carries the page's build identity (a page
/// without one accepts any module). What is missing is said first, then what is there twice,
/// then what was built from other source.
fn check_guests(bundle: &AppBundle, config: &ServerConfig) -> Result<(), StartError> {
    let mut unserved = Vec::new();
    let mut twice = Vec::new();
    // The pages whose module carries another identity than they do, with that module.
    let mut other = Vec::new();
    for (page, modules) in guest_pages(bundle, config) {
        let route = page.pattern.as_str().to_owned();
        match modules[..] {
            [] => unserved.push(route),
            [module] => {
                let carried = module.description().build.as_deref();
                if let Some(app) = page.meta.build
                    && carried != Some(&app.as_bytes()[..])
                {
                    other.push((route, app, carried));
                }
            }
            _ => {
                let hashes = modules.iter().map(|m| m.hash_hex().to_owned());
                twice.push((route, hashes.collect()));
            }
        }
    }
    if !unserved.is_empty() {
        return Err(StartError::UnservedPages {
            routes: unserved,
            has_module: !config.guests.is_empty(),
        });
    }
    if !twice.is_empty() {
        return Err(StartError::DuplicatePages { pages: twice });
    }
    let Some(&(_, app, module)) = other.first() else {
        return Ok(());
    };
    // One error is about one other source: the pages of every module built from it.
    let of_it = other.into_iter().filter(|(_, _, m)| *m == module);
    Err(StartError::OtherSource {
        routes: of_it.map(|(route, ..)| route).collect(),
        app,
        module: module.map(<[u8]>::to_vec),
    })
}

impl Server {
    /// A server for `bundle`. Every interactive page of the app that runs as a guest needs
    /// exactly one of the config's guest modules to serve it ([`ServerConfig::with_guest`]); an
    /// app without such pages needs none. That module must also belong to the same build of the
    /// app as the page: it carries the build identity the page carries
    /// (`rweb::meta::BuildIdentity`), unless the page carries none. Otherwise the server does
    /// not start: [`StartError::UnservedPages`], [`StartError::DuplicatePages`] or
    /// [`StartError::OtherSource`] names the pages and the command that builds a module. No
    /// check applies to a page that runs on the server: its code is the server's own.
    pub fn new(bundle: AppBundle, mut config: ServerConfig) -> Result<Self, StartError> {
        check_guests(&bundle, &config)?;
        let shell_zstd = config.shell.as_ref().map_or_else(Vec::new, compress_shell);
        let pages = if bundle
            .routes
            .iter()
            .any(|r| runs_under(&config, r) == Runs::Server)
        {
            Some(
                Pages::start(config.page_limits, config.page_clock.0.clone())
                    .map_err(|e| StartError::PageThread(e.to_string()))?,
            )
        } else {
            None
        };
        let runs_a_page = |m: &GuestModule| {
            guest_pages(&bundle, &config).any(|(page, _)| m.serves(page.pattern.as_str()))
        };
        let modules = config.guests.iter();
        let modules = modules
            .map(|m| Arc::new(Offered::new(m.clone(), runs_a_page(m))))
            .collect();
        config.guests.clear();
        Ok(Self {
            app: Arc::new(App {
                bundle,
                config,
                frames: FirstFrames::default(),
                ahead_served: AtomicU64::new(0),
                ahead_declined: AtomicU64::new(0),
                modules,
                shell_zstd,
                modules_in_stream: AtomicU64::new(0),
                pages,
            }),
        })
    }

    /// Where the logic of the interactive page at route pattern `route` runs (its `#[page]`'s
    /// word, or the configuration's); `None` for a route the app does not have.
    pub fn runs(&self, route: &str) -> Option<Runs> {
        let r = self
            .app
            .bundle
            .routes
            .iter()
            .find(|r| r.pattern.as_str() == route)?;
        Some(self.app.runs(r))
    }

    /// How many instances of pages that run on the server are alive.
    pub async fn live_pages(&self) -> usize {
        match &self.app.pages {
            Some(p) => p.count().await,
            None => 0,
        }
    }

    /// The app it serves.
    pub fn bundle(&self) -> &AppBundle {
        &self.app.bundle
    }

    /// The current schema hash of server function `name`, which a guest's call must carry
    /// ([`crate::build::schema_hash`] for this server's guest module); `None` for a name the
    /// app has no function of. With several modules the hash is each module's own
    /// ([`Server::page_schema`]), and this is that of the first one that runs a page: the one the
    /// answer to a stale call names.
    pub fn schema(&self, name: &RpcName) -> Option<SchemaHash> {
        let (name, _) = self.app.bundle.rpcs.get_key_value(name)?;
        self.app.schemas(name).next()
    }

    /// The current schema hash of server function `name` in a call of the page at route pattern
    /// `route` (`/orders/{id}`), as the page's input carries it: the one of the guest module that
    /// runs the page. `None` for a name the app has no function of, and for a page that no
    /// module runs (it calls nothing: a document or scene page, a page that runs on the server,
    /// a route the app does not have).
    pub fn page_schema(&self, route: &str, name: &RpcName) -> Option<SchemaHash> {
        let (name, _) = self.app.bundle.rpcs.get_key_value(name)?;
        let mut routes = self.app.bundle.routes.iter();
        let page = routes.find(|r| r.pattern.as_str() == route)?;
        let module = &self.app.guest_for(page)?.module;
        Some(schema_hash(name, Some(module.hash())))
    }

    /// What the latest first frame of the page at route pattern `route` (`/orders/{id}`) came
    /// to (sent, with its size, or failed), if the server rendered one since it started.
    pub fn first_frame(&self, route: &str) -> Option<FirstFrameOutcome> {
        self.app.frames.outcome(route)
    }

    /// How many fetches ahead of a navigation it answered and declined since it started.
    pub fn fetch_ahead(&self) -> FetchAheadCount {
        FetchAheadCount {
            served: self.app.ahead_served.load(Ordering::Relaxed),
            declined: self.app.ahead_declined.load(Ordering::Relaxed),
        }
    }

    /// How many page streams carried a guest module's bytes since it started.
    pub fn modules_in_stream(&self) -> u64 {
        self.app.modules_in_stream.load(Ordering::Relaxed)
    }

    /// The guest module's size compressed, as it goes in a page's stream (`None` without a
    /// module, or when it could not be compressed); of several modules, the largest one's.
    pub fn module_in_stream_size(&self) -> Option<usize> {
        let sizes = self.app.modules.iter().filter_map(|m| m.stream_size());
        sizes.max()
    }

    /// The router: every path goes to one handler.
    pub fn router(&self) -> axum::Router {
        axum::Router::new()
            .fallback(handle)
            .with_state(self.app.clone())
    }

    /// Says that the server is about to stop and waits for its open requests: the ones that
    /// clients left here until a page changes (`docs/PROTOCOL.md`, section 11.9) are answered now,
    /// and later ones at once. [`Server::serve`] does it; an app that serves
    /// [`router`](Server::router) by itself calls this when its own shutdown begins, which would
    /// wait for them otherwise.
    pub fn stopping(&self) {
        if let Some(pages) = &self.app.pages {
            pages.stopping();
        }
    }

    /// Serves HTTP/1.1 and HTTP/2 (cleartext, with prior knowledge) on `listener` until
    /// `shutdown` resolves, then stops accepting and waits for open requests to finish. The ones
    /// that clients left here until a page changes are answered then ([`Server::stopping`]).
    pub async fn serve(
        &self,
        listener: tokio::net::TcpListener,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> std::io::Result<()> {
        let server = self.clone();
        let stopping = async move {
            shutdown.await;
            server.stopping();
        };
        axum::serve(listener, self.router())
            .with_graceful_shutdown(stopping)
            .await
    }
}

async fn handle(State(app): State<Arc<App>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let path = parts.uri.path().to_owned();
    if path == rweb_protocol::server_page::PAGE_PATH {
        crate::pages::exchange(app.pages.as_ref(), &app.config.page_limits, &parts, body).await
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

/// `module`'s bytes compressed at [`GUEST_MODULE_ZSTD_LEVEL`], as they go in a stream; `None`
/// (logged) when that fails: the module is then announced only.
fn compress_module(module: &GuestModule) -> Option<Compressed> {
    let raw = module.bytes();
    let uncompressed_len = u32::try_from(raw.len()).ok()?;
    match zstd::bulk::compress(raw, GUEST_MODULE_ZSTD_LEVEL) {
        Ok(bytes) => Some(Compressed {
            uncompressed_len,
            bytes,
        }),
        Err(e) => {
            tracing::error!(error = %e, "cannot compress the guest module; it is fetched only");
            None
        }
    }
}

/// The `zstd` form, at [`GUEST_MODULE_ZSTD_LEVEL`], of each of `shell`'s files it makes
/// smaller; a file it does not (or that fails, logged) goes as it is to every client.
fn compress_shell(shell: &ShellAssets) -> Vec<(String, Bytes)> {
    shell
        .files()
        .iter()
        .filter_map(
            |file| match zstd::bulk::compress(file.bytes(), GUEST_MODULE_ZSTD_LEVEL) {
                Ok(z) if z.len() < file.bytes().len() => {
                    Some((file.name().to_owned(), Bytes::from(z)))
                }
                Ok(_) => None,
                Err(e) => {
                    tracing::error!(error = %e, file = file.name(), "cannot compress a shell file");
                    None
                }
            },
        )
        .collect()
}

pub(crate) fn plain(status: StatusCode, message: &str) -> Response {
    let mut res = Response::new(Body::from(format!("{message}\n")));
    *res.status_mut() = status;
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    res
}

pub(crate) fn set(headers: &mut HeaderMap, name: &'static str, value: &str) {
    if let Ok(v) = HeaderValue::from_str(value) {
        headers.insert(name, v);
    }
}

/// One header's text: `None` when absent, an error when repeated or not text.
pub(crate) fn header_str<'a>(req: &'a Parts, name: &str) -> Result<Option<&'a str>, ()> {
    let mut values = req.headers.get_all(name).iter();
    let Some(first) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(());
    }
    first.to_str().map(Some).map_err(|_| ())
}

// ----- the wasm shell -----

/// A file of the configured shell: immutable (its path names the set's hash), with its own
/// entity tag, compressed as [`immutable`] says. No shell, another hash or another name is
/// `404`.
fn shell(app: &App, req: &Parts, path: &str) -> Response {
    if req.method != Method::GET && req.method != Method::HEAD {
        let mut res = plain(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        set(res.headers_mut(), "allow", "GET, HEAD");
        return res;
    }
    let Some(file) = app.config.shell.as_ref().and_then(|s| s.lookup(path)) else {
        return plain(StatusCode::NOT_FOUND, "not found");
    };
    let zstd = app
        .shell_zstd
        .iter()
        .find(|(name, _)| name == file.name())
        .map(|(_, z)| z);
    immutable(
        req,
        Bytes::from_owner(file.bytes().clone()),
        zstd,
        file.etag(),
        file.content_type(),
    )
}

/// An immutable body at a content address, `raw` with entity tag `etag`: to a client whose
/// `Accept-Encoding` takes `zstd`, its `zstd` form when it has one (`Content-Encoding: zstd`,
/// its own entity tag); to any other, as it is. `Vary: Accept-Encoding` either way. A request
/// whose `If-None-Match` lists the tag of the form it would get is `304`. The guest module and
/// the shell's files go through here.
fn immutable(
    req: &Parts,
    raw: Bytes,
    zstd: Option<&Bytes>,
    etag: &str,
    content_type: &'static str,
) -> Response {
    let zstd = zstd
        .filter(|_| accepts_zstd(req))
        .map(|z| (z, zstd_etag(etag)));
    let etag = zstd.as_ref().map_or(etag, |(_, tag)| tag.as_str());
    let mut res = if if_none_match(req, etag) {
        let mut res = Response::new(Body::empty());
        *res.status_mut() = StatusCode::NOT_MODIFIED;
        res
    } else {
        let body = match &zstd {
            Some((compressed, _)) => (*compressed).clone(),
            None => raw,
        };
        let mut res = Response::new(Body::from(body));
        set(res.headers_mut(), "content-type", content_type);
        if zstd.is_some() {
            set(res.headers_mut(), "content-encoding", "zstd");
        }
        res
    };
    set(res.headers_mut(), "cache-control", CACHE_IMMUTABLE);
    set(res.headers_mut(), "etag", etag);
    set(res.headers_mut(), "vary", "accept-encoding");
    set(res.headers_mut(), "x-content-type-options", "nosniff");
    res
}

// ----- the guest module -----

/// The app's guest module that the path names by its hash: immutable, with the hash as its
/// entity tag. To a client whose `Accept-Encoding` takes `zstd` it goes as the zstd form the
/// server made at startup (`Content-Encoding: zstd`, its own entity tag); to any other, as it
/// is. No module, another hash or a path that is not canonical is `404`.
fn guest_module(app: &App, req: &Parts, path: &str) -> Response {
    if req.method != Method::GET && req.method != Method::HEAD {
        let mut res = plain(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        set(res.headers_mut(), "allow", "GET, HEAD");
        return res;
    }
    let named = parse_guest_path(path);
    let named = named.and_then(|hash| app.modules.iter().find(|m| m.module.hash() == &hash));
    let Some(offered) = named else {
        return plain(StatusCode::NOT_FOUND, "not found");
    };
    immutable(
        req,
        Bytes::from_owner(offered.module.bytes().clone()),
        offered.zstd.as_ref(),
        offered.module.etag(),
        MEDIA_WASM,
    )
}

/// The entity tag of a body's zstd form: its own (`"<hash>.zst"`), as a strong tag must
/// differ between encodings.
fn zstd_etag(etag: &str) -> String {
    format!("\"{}.zst\"", etag.trim_matches('"'))
}

/// Whether the request's `Accept-Encoding` takes `zstd`: listed (or `*`), with a quality that
/// is not zero. Read whole, every header line, ignoring case.
fn accepts_zstd(req: &Parts) -> bool {
    let mut zstd = None;
    let mut any = None;
    for value in req.headers.get_all(header::ACCEPT_ENCODING) {
        let Ok(value) = value.to_str() else {
            continue;
        };
        for item in value.split(',') {
            let mut parts = item.split(';');
            let coding = parts.next().unwrap_or("").trim().to_ascii_lowercase();
            let mut q = true;
            for param in parts {
                if let Some((k, v)) = param.split_once('=')
                    && k.trim().eq_ignore_ascii_case("q")
                {
                    // `q=0`, `q=0.0`, `q=0.000`: not acceptable; any other value is.
                    let v = v.trim();
                    q = !(v.starts_with('0') && v.bytes().all(|b| b == b'0' || b == b'.'));
                }
            }
            match coding.as_str() {
                "zstd" => zstd = Some(q),
                "*" => any = Some(q),
                _ => {}
            }
        }
    }
    zstd.or(any).unwrap_or(false)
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

    /// A render error as an HTML or Markdown reader sees it: the answer a load that failed
    /// the same way gives (a route value that does not parse names nothing; a panic is the
    /// server's).
    fn from_render(route: &str, error: &RenderError) -> Self {
        match error {
            RenderError::BadParam { .. } => Self::new(StatusCode::NOT_FOUND, "not found"),
            RenderError::Panicked(message) => {
                tracing::error!(route, %message, "page render panicked");
                Self::panicked(route)
            }
        }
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
                        shell: None,
                        frame: None,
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
            let digit = |at: usize| Some(char::from(*bytes.get(at)?).to_digit(16)? as u8);
            out.push(digit(i + 1)? << 4 | digit(i + 2)?);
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
    let Some((index, route, params)) = app
        .bundle
        .routes
        .iter()
        .enumerate()
        .find_map(|(i, r)| r.pattern.matches(path).map(|p| (i, r, p)))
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
        Representation::Frame => {
            let carried = Carried::asked(req, accept.as_deref());
            let reads = Reads::asked(accept.as_deref());
            frame_page(app, req, path, index, (params, raw), carried, reads, head)
        }
        Representation::Html | Representation::Markdown => {
            document_page(app, repr, path, route, (params, raw), &request_context(req)).await
        }
    }
}

fn spawn_load(
    route: &BoundRoute,
    params: RouteParams,
    wants: Wants,
    ctx: &Arc<RequestContext>,
) -> JoinHandle<Result<Loaded, LoadError>> {
    tokio::spawn(rweb::request::scope(
        ctx.clone(),
        (route.meta.load)(params, wants),
    ))
}

/// The context a request's work runs in ([`rweb::request`]): its headers.
fn request_context(req: &Parts) -> Arc<RequestContext> {
    Arc::new(RequestContext::new(
        req.headers
            .iter()
            .filter_map(|(n, v)| Some((n.as_str(), v.to_str().ok()?))),
    ))
}

async fn document_page(
    app: &App,
    repr: Representation,
    path: &str,
    route: &BoundRoute,
    (params, raw): (RouteParams, Vec<(String, String)>),
    ctx: &Arc<RequestContext>,
) -> Response {
    let pattern = route.pattern.as_str();
    let loaded = match spawn_load(route, params, Wants::PropsAndRender, ctx).await {
        // The loader refused the user.
        Ok(_) if ctx.refused().is_some() => {
            let message = ctx.refused().unwrap_or_default();
            return failure(
                repr,
                path,
                &PageFailure::new(StatusCode::FORBIDDEN, message),
            );
        }
        Ok(Ok(loaded)) => loaded,
        Ok(Err(e)) => return failure(repr, path, &PageFailure::from_load(pattern, &e)),
        Err(_) => return failure(repr, path, &PageFailure::panicked(pattern)),
    };
    let rendered = match loaded.rendered {
        Some(Ok(rendered)) => rendered,
        Some(Err(e)) => return failure(repr, path, &PageFailure::from_render(pattern, &e)),
        None => {
            tracing::error!(route = pattern, "the page load rendered nothing");
            return failure(
                repr,
                path,
                &PageFailure::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "the server could not render this page",
                ),
            );
        }
    };
    let document = rendered.into_document();
    let body = if repr == Representation::Html {
        // An interactive page's body is its first frame; one whose render fails is the
        // document HTML it always was.
        let frame = route
            .meta
            .first_frame
            .and_then(|render| first_frame(app, pattern, render, raw, &loaded.props));
        // It loads the shell when the server has one and something runs the page.
        let assets = app.config.shell.as_ref();
        let runner = assets.and_then(|_| page_runner(app, route, &loaded.props));
        let shell = match (assets, &runner) {
            (Some(assets), Some(runner)) => Some(ShellPage {
                assets,
                boot: Boot {
                    route: pattern,
                    capabilities: route.meta.capabilities,
                    frame: frame.as_ref().map(|(bytes, _)| bytes.as_slice()),
                    runs: runner.boot(),
                },
            }),
            _ => None,
        };
        let page = HtmlPage {
            path,
            origin: app.config.public_origin.as_deref(),
            shell,
            frame: frame.as_ref().map(|(_, tree)| tree),
        };
        html_body::body(document, &page)
    } else {
        Body::from(render::markdown(&document))
    };
    let mut res = Response::new(body);
    set(res.headers_mut(), "content-type", repr.content_type());
    with_vary(res)
}

/// What runs an interactive page in an ordinary browser, as its HTML tells the shell.
enum PageRunner {
    /// The server's guest module.
    Guest {
        /// The module's hash in hex.
        module: String,
        /// The module, as a stream announces it.
        offer: GuestModuleFrame,
        /// The page's input.
        input: Vec<u8>,
    },
    /// The server: the shell asks for the page's frame stream, which starts its instance.
    Server,
}

impl PageRunner {
    /// What the boot data says of it.
    fn boot(&self) -> BootRuns<'_> {
        match self {
            Self::Guest {
                module,
                offer,
                input,
            } => BootRuns::Guest(BootGuest {
                module,
                size: offer.size,
                contract: offer.contract,
                level: offer.level,
                input,
            }),
            Self::Server => BootRuns::Server,
        }
    }
}

/// What runs the page at `route`, whose loader produced `props`: the server, when it is an
/// interactive page that runs there; the guest module serving it; nothing for a document or
/// scene page, or an interactive page without a module. Nothing of the page is started here:
/// HTML is read by programs that never run it.
fn page_runner(app: &App, route: &BoundRoute, props: &[u8]) -> Option<PageRunner> {
    if app.runs(route) == Runs::Server {
        return Some(PageRunner::Server);
    }
    let offer = guest_offer(app, route, GuestBytes::Address)?;
    match page_input(&offer, props) {
        Ok(input) => Some(PageRunner::Guest {
            module: offer.offered.module.hash_hex().to_owned(),
            offer: offer.frame,
            input,
        }),
        Err(e) => {
            tracing::error!(route = route.pattern.as_str(), error = %e, "cannot encode the guest's input");
            None
        }
    }
}

/// The first frame of the interactive page at `route`, rendered with `render` from its route
/// values as the path has them and its loader's `props`: its snapshot bytes and the view tree
/// they build, which `<main>` is written from and the shell adopts. Who asks for HTML names no
/// level of the view vocabulary, so the bytes are what any reader takes. `None` when it cannot be
/// rendered (recorded, and logged once per route) or read back.
fn first_frame(
    app: &App,
    route: &str,
    render: rweb::guest::RenderFn,
    raw: Vec<(String, String)>,
    props: &[u8],
) -> Option<(Vec<u8>, rweb_view::Tree)> {
    let bytes = app.frames.render(route, render, raw, props.to_vec(), 0)?;
    let mut tree = rweb_view::Tree::new();
    match tree.apply_snapshot(&bytes, &rweb_view::Limits::DEFAULT) {
        Ok(_) => Some((bytes, tree)),
        Err(e) => {
            tracing::error!(route, error = %e, "the first frame does not read back as a tree");
            None
        }
    }
}

/// The route header of a stream of `route`.
fn route_header(route: &BoundRoute) -> RouteHeader {
    RouteHeader {
        target: route.pattern.as_str().to_owned(),
        capabilities: route.meta.capabilities,
    }
}

/// Which stream a frame request gets: the one place that decides it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StreamShape {
    /// An interactive page: the guest module that runs it, the route header, its first frame,
    /// the module's input, and the module's bytes last when the client lacks them; without a
    /// module, the route header and the first frame.
    Full(GuestPart),
    /// Route header and the page's first frame (or, for a document or scene page, its data).
    FrameOnly,
    /// Route header and the page's data: a document or scene page.
    PageData(DataKind),
    /// A page that runs on the server: the route header, then its first frame and the
    /// `SERVER_PAGE` frame naming its instance.
    Server,
}

/// What a full stream carries of the page's guest module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GuestPart {
    /// Nothing: no module serves the page, and a client cannot run it.
    None,
    /// Its announcement and its input: the client finds the bytes at the module's address, or
    /// among those it holds.
    Announced,
    /// Its announcement, saying the bytes follow, and the bytes as the stream's last frame.
    WithBytes,
}

/// What [`stream_shape`] weighs about the guest module serving a page.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GuestFacts<'a> {
    /// The module's hash.
    pub hash: &'a [u8; 32],
    /// Its size compressed, as it would go in the stream (`None`: it cannot).
    pub compressed: Option<usize>,
    /// The bound on that size ([`ServerConfig::module_in_stream_limit`]).
    pub limit: usize,
    /// The modules the client says it holds (`None`: it did not say).
    pub held: Option<&'a HeldGuests>,
}

/// The stream a request in `mode` gets for a page whose output is data of kind `page`
/// (`None`: it is not a document or scene page) and that the guest module `guest` serves, if
/// any.
pub(crate) fn stream_shape(
    mode: RequestMode,
    page: Option<DataKind>,
    runs: Runs,
    guest: Option<GuestFacts<'_>>,
) -> StreamShape {
    match (mode, page) {
        (RequestMode::FrameOnly, _) => StreamShape::FrameOnly,
        (RequestMode::Full, Some(kind)) => StreamShape::PageData(kind),
        (RequestMode::Full, None) if runs == Runs::Server => StreamShape::Server,
        (RequestMode::Full, None) => StreamShape::Full(match guest {
            None => GuestPart::None,
            // Only for a client that said what it holds and did not list this module.
            Some(g)
                if g.held.is_some_and(|h| !h.contains(g.hash))
                    && g.compressed.is_some_and(|size| size <= g.limit) =>
            {
                GuestPart::WithBytes
            }
            Some(_) => GuestPart::Announced,
        }),
    }
}

/// How an answer carries a page's stream, as its request asked (`docs/PROTOCOL.md`, section
/// 4.11).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Carried {
    /// Its payloads compressed one by one, in an answer HTTP does not code.
    Zstd,
    /// Its frames plain, in an answer whose content coding compresses it.
    PlainCoded,
    /// Its frames plain and the answer as it is: the client takes no coding this server has.
    Plain,
}

/// The most bytes of a stream one zstd frame of its content coding holds: a browser takes a
/// window of 8 MiB at most, and a frame's window is never over what it holds.
const CODED_PIECE: usize = 4 << 20;

impl Carried {
    /// What request `req`, whose `Accept` value is `accept`, asked for.
    fn asked(req: &Parts, accept: Option<&str>) -> Self {
        match Payloads::asked(accept) {
            Payloads::Zstd => Self::Zstd,
            Payloads::Plain if accepts_zstd(req) => Self::PlainCoded,
            Payloads::Plain => Self::Plain,
        }
    }

    /// The kinds the stream's frames come in.
    fn payloads(self) -> Payloads {
        match self {
            Self::Zstd => Payloads::Zstd,
            Self::PlainCoded | Self::Plain => Payloads::Plain,
        }
    }

    /// Says it in the answer's headers.
    fn describe(self, res: &mut Response) {
        if self == Self::Zstd {
            return;
        }
        let vary = format!("{VARY_PAGE}, Accept-Encoding");
        set(res.headers_mut(), "vary", &vary);
        if self == Self::PlainCoded {
            set(res.headers_mut(), "content-encoding", "zstd");
        }
    }

    /// A part of the stream as the answer's body has it: coded, in whole zstd frames of its own,
    /// so the client can decode all of it before the next part comes, and nothing of the stream
    /// is kept to code it with.
    fn code(self, part: Bytes, level: i32) -> std::io::Result<Bytes> {
        if self != Self::PlainCoded {
            return Ok(part);
        }
        let mut coded = Vec::new();
        for piece in part.chunks(CODED_PIECE) {
            coded.extend_from_slice(&zstd::bulk::compress(piece, level)?);
        }
        Ok(coded.into())
    }
}

/// What the client of a frame stream reads, as its request said (`docs/PROTOCOL.md`, section 1):
/// nothing that is sent to it is of a later level, or in a form it does not take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Reads {
    /// The level of the view vocabulary, 0 when it said none.
    level: u32,
    /// The form of a scene.
    scene: SceneForm,
}

impl Reads {
    /// What a request whose `Accept` value is `accept` said.
    fn asked(accept: Option<&str>) -> Self {
        Self {
            level: asked_level(accept).unwrap_or(0),
            scene: SceneForm::asked(accept),
        }
    }

    /// The form of a document.
    fn document(self) -> Takes {
        Takes::at(self.level)
    }
}

/// A page's frame stream. `params` are its route values decoded (the loader's) and as the
/// path has them (the first frame's), and `reads` what its client said it reads.
#[allow(clippy::too_many_arguments)]
fn frame_page(
    app: &Arc<App>,
    req: &Parts,
    path: &str,
    route_index: usize,
    params: (RouteParams, Vec<(String, String)>),
    carried: Carried,
    reads: Reads,
    head: bool,
) -> Response {
    let (params, raw) = params;
    let route = &app.bundle.routes[route_index];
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
    // A fetch ahead of a navigation is a frame-only request marked as such: counted, then
    // answered as any other or declined before anything of the page runs.
    match header_str(req, HEADER_PURPOSE) {
        Ok(None) => {}
        Ok(Some(value)) if value.trim() == PURPOSE_AHEAD && mode == RequestMode::FrameOnly => {
            if app.config.fetch_ahead == FetchAhead::Decline {
                app.ahead_declined.fetch_add(1, Ordering::Relaxed);
                let mut res = plain(
                    StatusCode::from_u16(STATUS_AHEAD_DECLINED)
                        .unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
                    "this server does not answer fetches ahead of a navigation",
                );
                set(res.headers_mut(), "cache-control", "no-store");
                return with_vary(res);
            }
            app.ahead_served.fetch_add(1, Ordering::Relaxed);
        }
        Ok(Some(_)) => {
            return bad(format!(
                "X-Rweb-Purpose must be `{PURPOSE_AHEAD}`, on a frame-only request"
            ));
        }
        Err(()) => return bad("X-Rweb-Purpose must be one header of text".into()),
    }
    let held = match header_str(req, HEADER_GUESTS) {
        Ok(value) => HeldGuests::from_header(value),
        Err(()) => return bad("X-Rweb-Guests must be one header of text".into()),
    };
    // A module's bytes come compressed: never in a stream of plain frames.
    let held = held.filter(|_| carried == Carried::Zstd);
    let pattern = route.pattern.as_str();
    let facts = app.guest_for(route).map(|m| GuestFacts {
        hash: m.module.hash(),
        compressed: m.stream_size(),
        limit: app.config.module_in_stream_limit,
        held: held.as_ref(),
    });
    let shape = stream_shape(mode, route.meta.data, app.runs(route), facts);
    let mut res = Response::new(Body::new(FrameBody::empty()));
    set(res.headers_mut(), "content-type", MEDIA_FRAME);
    if shape == StreamShape::Server {
        // It carries the token of an instance, which is one client's alone.
        set(res.headers_mut(), "cache-control", "no-store");
    }
    let mut res = with_vary(res);
    carried.describe(&mut res);
    if head {
        return res;
    }
    let ctx = request_context(req);
    let state = match shape {
        StreamShape::PageData(kind) => {
            // Nothing is sent before the loader and the render have finished: whether the
            // stream carries the page's data or the render's failure depends on the render.
            let task = spawn_load(route, params, Wants::PropsAndRender, &ctx);
            BodyState::Loading(Loading {
                task,
                ctx,
                route: pattern.to_owned(),
                next: AfterLoad::Data(DataJob {
                    app: app.clone(),
                    kind,
                    route_index,
                    reads,
                }),
            })
        }
        shape => {
            // A frame-only request for a document or scene page gets its data: the load
            // renders it.
            let wants = match (shape, route.meta.data) {
                (StreamShape::FrameOnly, Some(_)) => Wants::PropsAndRender,
                _ => Wants::Props,
            };
            // Start the loader first, so it runs while the start of the stream is sent.
            let loading = Some(spawn_load(route, params, wants, &ctx));
            let start = stream_start(app, route, shape, raw, req, &ctx, path, reads);
            match (start.next, loading) {
                (Some(next), Some(task)) => BodyState::Ready {
                    bytes: start.bytes,
                    then: Some(Loading {
                        task,
                        ctx: ctx.clone(),
                        route: pattern.to_owned(),
                        next,
                    }),
                },
                (_, loading) => {
                    if let Some(task) = loading {
                        task.abort();
                    }
                    BodyState::Ready {
                        bytes: start.bytes,
                        then: None,
                    }
                }
            }
        }
    };
    let (parts, _) = res.into_parts();
    Response::from_parts(
        parts,
        Body::new(FrameBody {
            state,
            carried,
            level: app.config.zstd_level,
        }),
    )
}

/// The start of a stream whose shape is not [`StreamShape::PageData`]: the bytes ready before
/// the loader finishes (stream header, guest module, route header), and what follows the
/// loader (`None` when nothing follows: one that failed already).
struct StreamStart {
    bytes: Bytes,
    next: Option<AfterLoad>,
}

/// The start of a `shape` stream of `route`, for request `req` (of `path`, in context `ctx`),
/// whose client reads what `reads` says.
#[allow(clippy::too_many_arguments)]
fn stream_start(
    app: &Arc<App>,
    route: &BoundRoute,
    shape: StreamShape,
    raw: Vec<(String, String)>,
    req: &Parts,
    ctx: &Arc<RequestContext>,
    path: &str,
    reads: Reads,
) -> StreamStart {
    let frame_only = shape == StreamShape::FrameOnly;
    let part = match shape {
        StreamShape::Full(part) => part,
        _ => GuestPart::None,
    };
    let flags = if frame_only {
        StreamFlags::FRAME_ONLY
    } else {
        StreamFlags::NONE
    };
    let mut encoder = FrameEncoder::new(flags);
    let pattern = route.pattern.as_str();
    // The guest module first, so a client starts fetching and compiling it while the rest is
    // on its way; its input goes after the page's first frame, and its bytes, when the client
    // lacks them, after the input. Frame-only streams announce none.
    let guest = match part {
        GuestPart::None => None,
        GuestPart::Announced => guest_offer(app, route, GuestBytes::Address),
        GuestPart::WithBytes => guest_offer(app, route, GuestBytes::Stream),
    };
    // An interactive page's first frame.
    let first_frame = route.meta.first_frame.map(|render| FirstFrameJob {
        app: app.clone(),
        render,
        params: raw,
        level: reads.level,
    });
    let pushed = guest
        .as_ref()
        .map_or(Ok(()), |offer| {
            encoder.push(&Frame::GuestModule(offer.frame.clone()))
        })
        .and_then(|()| encoder.push(&Frame::RouteHeader(route_header(route))));
    if let Err(e) = pushed {
        tracing::error!(route = pattern, error = %e, "cannot encode the start of the stream");
        let _ = encoder.push(&Frame::ServerError(ServerError {
            status: 500,
            message: "the server could not send this page".into(),
        }));
        return StreamStart {
            bytes: Bytes::from(encoder.take_bytes()),
            next: None,
        };
    }
    let bytes = Bytes::from(encoder.take_bytes());
    let next = match shape {
        StreamShape::Server => match (first_frame, crate::pages::site_of(req)) {
            (Some(job), Some(site)) => Some(AfterLoad::Server(ServerJob {
                encoder,
                route_index: app
                    .bundle
                    .routes
                    .iter()
                    .position(|r| r.pattern.as_str() == pattern)
                    .unwrap_or_default(),
                params: job.params,
                level: job.level,
                path: path.to_owned(),
                site,
                ctx: ctx.clone(),
                app: job.app,
            })),
            _ => {
                let mut encoder = encoder;
                let _ = encoder.push(&Frame::ServerError(ServerError {
                    status: 400,
                    message: "a page that runs on the server needs the request's host".into(),
                }));
                return StreamStart {
                    bytes: [bytes, Bytes::from(encoder.take_bytes())].concat().into(),
                    next: None,
                };
            }
        },
        StreamShape::FrameOnly => Some(AfterLoad::FrameOnly {
            encoder,
            frame: match (first_frame, route.meta.data) {
                (Some(job), _) => FrameJob::First(job),
                (None, Some(_)) => FrameJob::Data(app.clone(), reads),
                (None, None) => FrameJob::Nothing,
            },
        }),
        StreamShape::Full(_) | StreamShape::PageData(_) => Some(AfterLoad::Full {
            bytes: guest
                .as_ref()
                .is_some_and(|g| g.frame.bytes == GuestBytes::Stream)
                .then(|| app.clone()),
            encoder,
            guest,
            first_frame,
        }),
    };
    StreamStart { bytes, next }
}

/// A stream waiting for its loader.
struct Loading {
    task: JoinHandle<Result<Loaded, LoadError>>,
    /// The context the loader runs in: whether it refused the user.
    ctx: Arc<RequestContext>,
    route: String,
    /// What the stream sends once the loader has finished.
    next: AfterLoad,
}

/// What a stream sends once its loader has finished: one variant per stream shape that waits
/// for it.
enum AfterLoad {
    /// A full stream: the first frame (if the page has one) and the guest input (if it
    /// announced a module), or the loader's failure; then the module's bytes, if they follow.
    Full {
        encoder: FrameEncoder,
        /// The guest module the stream announced, whose input ends what the page shows.
        guest: Option<GuestOffer>,
        /// The page's first frame, rendered once the loader has finished, if it gets one.
        first_frame: Option<FirstFrameJob>,
        /// The app whose guest module's bytes go last, when the announcement said they follow.
        bytes: Option<Arc<App>>,
    },
    /// A frame-only stream: its one frame (or the loader's failure), then the end.
    FrameOnly {
        encoder: FrameEncoder,
        frame: FrameJob,
    },
    /// A page-data stream, nothing of it sent yet: the route header and the page's data, or,
    /// when the page rendered none, the failure.
    Data(DataJob),
    /// A page that runs on the server: its instance starts, then its first frame and its
    /// `SERVER_PAGE` frame go (or the failure).
    Server(ServerJob),
}

/// What starting a server-driven page's instance needs once its loader has finished.
struct ServerJob {
    encoder: FrameEncoder,
    app: Arc<App>,
    route_index: usize,
    /// Its route values as the path has them.
    params: Vec<(String, String)>,
    /// The level of the view vocabulary its client reads: the instance's, as long as it lives.
    level: u32,
    path: String,
    /// The `Host` it was loaded from.
    site: String,
    ctx: Arc<RequestContext>,
}

/// A part of a stream, not yet handed to the connection.
struct Served {
    bytes: Bytes,
    /// The page its last frame names, in the rest of a server-driven page's stream; `None` in
    /// any other part, and for a failure.
    page: Option<crate::pages::Undelivered>,
}

impl From<Vec<u8>> for Served {
    fn from(bytes: Vec<u8>) -> Self {
        Self {
            bytes: bytes.into(),
            page: None,
        }
    }
}

/// The rest of a server-driven page's stream: its instance started, then its first frame and
/// its token; or the failure.
async fn server_rest(
    job: ServerJob,
    outcome: Result<Loaded, ServerError>,
    payloads: Payloads,
) -> Served {
    let ServerJob {
        mut encoder,
        app,
        route_index,
        params,
        level,
        path,
        site,
        ctx,
    } = job;
    let route = &app.bundle.routes[route_index];
    let pattern = route.pattern.as_str();
    let fail = |mut encoder: FrameEncoder, status: u16, message: String| {
        let _ = encoder.push(&Frame::ServerError(ServerError { status, message }));
        Served::from(encoder.take_bytes())
    };
    let loaded = match outcome {
        Ok(loaded) => loaded,
        Err(e) => return fail(encoder, e.status, e.message),
    };
    let (Some(pages), Some(render)) = (app.pages.as_ref(), route.meta.first_frame) else {
        return fail(encoder, 500, "the server could not start this page".into());
    };
    let input = match postcard::to_allocvec(&rweb::guest::PageInput {
        props: loaded.props,
        schemas: Vec::new(),
    }) {
        Ok(i) => i,
        Err(e) => {
            tracing::error!(route = pattern, error = %e, "cannot write the page's input");
            return fail(encoder, 500, "the server could not start this page".into());
        }
    };
    let start = rweb_view::guest::encode_input(&[rweb_view::guest::Input::Start(
        rweb_view::guest::Start {
            contract: rweb_view::guest::CONTRACT,
            // Not what this server writes, but what the page's reader reads.
            level: Some(level),
            origin: Some(
                app.config
                    .public_origin
                    .clone()
                    .unwrap_or_else(|| format!("http://{site}")),
            ),
            route: Some(pattern.to_owned()),
            path: Some(path),
            params: Some(params),
            // Every capability the route asks for: the browser grants them, and carries out
            // only the requests it granted.
            grants: Some(
                route
                    .meta
                    .capabilities
                    .iter()
                    .map(|c| u32::from(c.bit()))
                    .collect(),
            ),
            input: Some(input),
        },
    )]);
    let def = rweb::guest::GuestPageDef {
        route: route.meta.route,
        render,
        build: route.meta.build,
    };
    match pages.create(def, start, site, ctx).await {
        Ok(created) => {
            let zstd_level = app.config.zstd_level;
            let frame = app
                .frames
                .first_frame(pattern, created.frame, payloads, zstd_level);
            let Some(frame) = frame else {
                return fail(encoder, 500, "the server could not send this page".into());
            };
            let pushed = encoder.push(&frame).and_then(|()| {
                encoder.push(&Frame::ServerPage(rweb_protocol::payload::ServerPage {
                    token: created.page.token().clone(),
                    busy: created.busy,
                }))
            });
            let page = match pushed {
                Ok(()) => Some(created.page),
                Err(e) => {
                    tracing::error!(route = pattern, error = %e, "cannot send the page");
                    None
                }
            };
            Served {
                bytes: encoder.take_bytes().into(),
                page,
            }
        }
        Err(crate::pages::NotCreated::Failed(ending)) => {
            let status = if ending.is_refusal() { 403 } else { 500 };
            fail(encoder, status, ending.message().to_owned())
        }
        Err(crate::pages::NotCreated::Full) => fail(
            encoder,
            503,
            "too many pages are live on this server; try again".into(),
        ),
        Err(crate::pages::NotCreated::Gone) => {
            fail(encoder, 500, "the server could not start this page".into())
        }
    }
}

/// The one frame of a frame-only stream.
enum FrameJob {
    /// An interactive page's first frame.
    First(FirstFrameJob),
    /// A document or scene page's data (its load rendered it), in the form the client reads.
    Data(Arc<App>, Reads),
    /// None: the page has neither.
    Nothing,
}

/// What rendering a page's first frame needs once its loader has finished.
struct FirstFrameJob {
    app: Arc<App>,
    /// The page's render (`#[page]`'s adapter).
    render: rweb::guest::RenderFn,
    /// Its route values as the path has them.
    params: Vec<(String, String)>,
    /// The level of the view vocabulary its client reads.
    level: u32,
}

/// What a page-data stream needs once its loader has finished.
struct DataJob {
    app: Arc<App>,
    /// The kind of data the page renders.
    kind: DataKind,
    /// The page's route (in `app.bundle.routes`).
    route_index: usize,
    /// What the client reads.
    reads: Reads,
}

/// The guest module a page's stream announces, and what its input needs besides the loader's
/// output.
struct GuestOffer {
    /// The module: what the stream sends of its bytes is this one's.
    offered: Arc<Offered>,
    /// The `GUEST_MODULE` frame's payload.
    frame: GuestModuleFrame,
    /// The app's server functions, with their schema hashes for this module.
    schemas: Vec<(String, u64)>,
}

/// The guest module offered for `route`, if the server has one that runs it, its bytes being
/// where `bytes` says.
fn guest_offer(app: &App, route: &BoundRoute, bytes: GuestBytes) -> Option<GuestOffer> {
    let offered = app.guest_for(route)?.clone();
    let module = &offered.module;
    let d = module.description();
    Some(GuestOffer {
        frame: GuestModuleFrame {
            module: *module.hash(),
            size: u32::try_from(module.bytes().len()).ok()?,
            contract: d.contract,
            level: d.level?,
            bytes,
        },
        schemas: app
            .bundle
            .server_fns()
            .map(|name| {
                let schema = schema_hash(name, Some(module.hash()));
                (name.as_str().to_owned(), schema.as_u64())
            })
            .collect(),
        offered,
    })
}

/// The `GUEST_INPUT` frame of a page whose loader produced `props` ([`page_input`]).
fn guest_input(offer: &GuestOffer, props: &[u8]) -> Result<Frame, String> {
    Ok(Frame::GuestInput(GuestInput {
        input: page_input(offer, props)?,
    }))
}

/// The input bytes an rweb guest expects ([`rweb::guest::PageInput`]) of a page whose loader
/// produced `props`: the props, and the schema hash of each server function, which its calls
/// carry. What a stream's `GUEST_INPUT` frame and a page's boot data carry.
fn page_input(offer: &GuestOffer, props: &[u8]) -> Result<Vec<u8>, String> {
    postcard::to_allocvec(&rweb::guest::PageInput {
        props: props.to_vec(),
        schemas: offer.schemas.clone(),
    })
    .map_err(|e| e.to_string())
}

/// Where a frame stream response body is.
enum BodyState {
    /// These bytes are ready (the stream header, guest module and route header); then maybe
    /// what follows the loader.
    Ready { bytes: Bytes, then: Option<Loading> },
    /// Waiting for the loader.
    Loading(Loading),
    /// Waiting for a server-driven page's instance to start: the rest of the stream.
    Serving(JoinHandle<Served>),
    /// What was handed over is written to the connection before anything after it is made.
    Flushing(Box<BodyState>),
    /// The parts of a content page after its first, made one at a time.
    Growing(Growing),
    /// Everything was sent.
    Done,
}

/// A frame stream response body: the only place that decides what is sent next.
struct FrameBody {
    state: BodyState,
    carried: Carried,
    /// The zstd level of its content coding.
    level: i32,
}

impl FrameBody {
    /// A body with nothing in it (the answer to `HEAD`): its size is unknown, as a `GET`'s
    /// would be.
    fn empty() -> Self {
        Self {
            state: BodyState::Done,
            carried: Carried::Zstd,
            level: 0,
        }
    }
}

impl Drop for FrameBody {
    fn drop(&mut self) {
        // The client went away before the loader finished: stop it.
        match &self.state {
            BodyState::Loading(l) | BodyState::Ready { then: Some(l), .. } => l.task.abort(),
            BodyState::Serving(task) => task.abort(),
            _ => {}
        }
    }
}

/// A load's outcome: what the loader produced, or the failure as the reader sees it.
fn load_outcome(
    route: &str,
    outcome: Result<Result<Loaded, LoadError>, tokio::task::JoinError>,
    ctx: &RequestContext,
) -> Result<Loaded, ServerError> {
    if let Some(message) = ctx.refused() {
        return Err(ServerError {
            status: 403,
            message,
        });
    }
    let failure = match outcome {
        Ok(Ok(loaded)) => return Ok(loaded),
        Ok(Err(e)) => PageFailure::from_load(route, &e),
        Err(_) => PageFailure::panicked(route),
    };
    Err(ServerError {
        status: failure.status.as_u16(),
        message: failure.message,
    })
}

/// The rest of a stream once its loader has finished: what goes at once, and what goes after it,
/// as chunks of their own.
struct Rest {
    now: Vec<u8>,
    then: Then,
}

/// What goes after the first of a stream's rest.
enum Then {
    /// Nothing.
    Nothing,
    /// The guest module's bytes.
    Module(Vec<u8>),
    /// The other parts of a content page.
    Parts(Growing),
}

impl From<Vec<u8>> for Rest {
    fn from(now: Vec<u8>) -> Self {
        Self {
            now,
            then: Then::Nothing,
        }
    }
}

/// A content page whose stream goes on.
struct Growing {
    route: String,
    encoder: FrameEncoder,
    parts: ContentParts,
}

impl Growing {
    /// Encodes the next part; the last one says that it is. A part that cannot be sent ends the
    /// stream with the failure. Whether more of them follow.
    fn part(&mut self) -> (Vec<u8>, bool) {
        let mut pushed = self.push_next();
        if pushed.is_ok() && self.parts.at_end() {
            pushed = self.push_next();
        }
        let more = match pushed {
            Ok(more) => more,
            Err(e) => {
                tracing::error!(route = self.route, error = %e, "cannot send the rest of the page");
                let _ = self.encoder.push(&Frame::ServerError(ServerError {
                    status: 500,
                    message: "the server could not send the rest of this page".into(),
                }));
                false
            }
        };
        (self.encoder.take_bytes(), more)
    }

    /// Whether more follows what it pushed.
    fn push_next(&mut self) -> Result<bool, String> {
        match self.parts.next()? {
            Some(frame) => {
                self.encoder.push(&frame).map_err(|e| e.to_string())?;
                Ok(frame != Frame::ContentEnd)
            }
            None => Ok(false),
        }
    }
}

/// The rest of a stream once its loader has finished with `outcome`, its payloads as `payloads`
/// says.
fn after_load(
    route: &str,
    next: AfterLoad,
    outcome: Result<Loaded, ServerError>,
    payloads: Payloads,
) -> Rest {
    match next {
        AfterLoad::Full {
            mut encoder,
            guest,
            first_frame,
            bytes,
        } => {
            let loaded = match outcome {
                Ok(loaded) => loaded,
                Err(e) => {
                    let _ = encoder.push(&Frame::ServerError(e));
                    return encoder.take_bytes().into();
                }
            };
            if let Some(job) = first_frame {
                // A page whose render fails sends no frame (logged once per route).
                let sent = job
                    .app
                    .frames
                    .render(
                        route,
                        job.render,
                        job.params,
                        loaded.props.clone(),
                        job.level,
                    )
                    .and_then(|raw| {
                        let level = job.app.config.zstd_level;
                        job.app.frames.first_frame(route, raw, payloads, level)
                    });
                if let Some(Err(e)) = sent.map(|f| encoder.push(&f)) {
                    tracing::error!(route, error = %e, "cannot send the first frame");
                }
            }
            // A stream that announced a module needs its input: without it the page cannot
            // start, so the stream ends with the failure, and the module's bytes stay home.
            let input_sent = match &guest {
                None => false,
                Some(offer) => {
                    let pushed = guest_input(offer, &loaded.props)
                        .and_then(|f| encoder.push(&f).map_err(|e| e.to_string()));
                    match pushed {
                        Ok(()) => true,
                        Err(e) => {
                            tracing::error!(route, error = %e, "cannot send the guest module's input");
                            let _ = encoder.push(&Frame::ServerError(ServerError {
                                status: 500,
                                message: "the server could not send this page's input".into(),
                            }));
                            false
                        }
                    }
                }
            };
            let now = encoder.take_bytes();
            // The module's bytes last, once everything the page shows first went.
            let last = bytes.filter(|_| input_sent).and_then(|app| {
                let compressed = guest?.offered.stream.clone()?;
                match encoder.push(&Frame::GuestBytes(compressed)) {
                    Ok(()) => {
                        app.modules_in_stream.fetch_add(1, Ordering::Relaxed);
                        Some(encoder.take_bytes())
                    }
                    Err(e) => {
                        tracing::error!(route, error = %e, "cannot send the guest module's bytes");
                        None
                    }
                }
            });
            Rest {
                now,
                then: last.map_or(Then::Nothing, Then::Module),
            }
        }
        AfterLoad::FrameOnly { mut encoder, frame } => {
            let loaded = match outcome {
                Ok(loaded) => loaded,
                Err(e) => {
                    // Nothing else but the loader's failure.
                    let _ = encoder.push(&Frame::ServerError(e));
                    return encoder.take_bytes().into();
                }
            };
            let mut whole = false;
            let frame = match frame {
                FrameJob::First(job) => job
                    .app
                    .frames
                    .render(route, job.render, job.params, loaded.props, job.level)
                    .and_then(|raw| {
                        let level = job.app.config.zstd_level;
                        job.app.frames.first_frame(route, raw, payloads, level)
                    }),
                FrameJob::Data(app, reads) => {
                    page_data(&app, route, loaded.rendered, payloads, reads).map(|sent| {
                        whole = sent.parts.is_some_and(|p| p.at_end());
                        sent.frame
                    })
                }
                FrameJob::Nothing => None,
            };
            // A page whose render fails sends no frame (logged once per route).
            if let Some(Err(e)) = frame.map(|f| encoder.push(&f)) {
                tracing::error!(route, error = %e, "cannot send the page's frame");
            } else if whole && let Err(e) = encoder.push(&Frame::ContentEnd) {
                tracing::error!(route, error = %e, "cannot say that the page is whole");
            }
            encoder.take_bytes().into()
        }
        AfterLoad::Data(job) => {
            let failed = |e: ServerError| {
                let mut encoder = FrameEncoder::new(StreamFlags::NONE);
                let _ = encoder.push(&Frame::ServerError(e));
                Rest::from(encoder.take_bytes())
            };
            let loaded = match outcome {
                Ok(loaded) => loaded,
                // The loader failed: there is no page to send.
                Err(e) => return failed(e),
            };
            let bound = &job.app.bundle.routes[job.route_index];
            let not_rendered = || ServerError {
                status: 500,
                message: "the server could not render this page".into(),
            };
            let Some(sent) = page_data(&job.app, route, loaded.rendered, payloads, job.reads)
                .filter(|sent| sent.kind == job.kind)
            else {
                // The page rendered no data (recorded, and logged once per route).
                return failed(not_rendered());
            };
            let mut encoder = FrameEncoder::new(StreamFlags::PAGE_DATA);
            let pushed = encoder
                .push(&Frame::RouteHeader(route_header(bound)))
                .and_then(|()| encoder.push(&sent.frame));
            if let Err(e) = pushed {
                tracing::error!(route, error = %e, "cannot encode the page's data");
                return failed(not_rendered());
            }
            let Some(parts) = sent.parts else {
                return encoder.take_bytes().into();
            };
            let mut growing = Growing {
                route: route.to_owned(),
                encoder,
                parts,
            };
            // A page that is whole in its first part says so with it.
            if growing.parts.at_end() {
                return growing.part().0.into();
            }
            Rest {
                now: growing.encoder.take_bytes(),
                then: Then::Parts(growing),
            }
        }
        // Taken before this, in the body: its instance starts asynchronously.
        AfterLoad::Server(mut job) => {
            let _ = job.encoder.push(&Frame::ServerError(ServerError {
                status: 500,
                message: "the server could not start this page".into(),
            }));
            job.encoder.take_bytes().into()
        }
    }
}

/// A document or scene page's data, ready to send.
struct PageDataFrames {
    /// What the page rendered.
    kind: DataKind,
    /// The value, or a scene in its written form, or the first part of a document as a view.
    frame: Frame,
    /// The parts after that one.
    parts: Option<ContentParts>,
}

/// The data of a document or scene page whose load rendered `rendered`, in the form `reads` says of
/// it, or as its value when it has no such form; `None` when it rendered none, or its frame cannot
/// be made (recorded, and logged once per route).
fn page_data(
    app: &App,
    route: &str,
    rendered: Option<Result<Rendered, RenderError>>,
    payloads: Payloads,
    reads: Reads,
) -> Option<PageDataFrames> {
    let data = match rendered {
        Some(Ok(rendered)) => rendered.into_data(),
        Some(Err(e)) => {
            app.frames
                .no_data(route, format!("its render on the server failed: {e}"));
            return None;
        }
        None => None,
    };
    let Some(data) = data else {
        app.frames
            .no_data(route, "its load rendered no document or scene".into());
        return None;
    };
    let level = app.config.zstd_level;
    let asked = match &data {
        PageData::Document(doc) if reads.document() == Takes::View => app
            .frames
            .content(route, doc, payloads, level)
            .map(|(frame, parts)| (frame, Some(parts))),
        PageData::Scene(scene) if reads.scene == SceneForm::Written => app
            .frames
            .scene(route, scene, payloads, level)
            .map(|frame| (frame, None)),
        _ => None,
    };
    let (frame, parts) = match asked {
        Some(asked) => asked,
        None => (app.frames.data(route, &data, payloads, level)?, None),
    };
    Some(PageDataFrames {
        kind: data.kind(),
        frame,
        parts,
    })
}

impl FrameBody {
    /// The next part of the stream, as soon as it is there.
    fn poll_part(&mut self, cx: &mut Context<'_>) -> Poll<Option<Served>> {
        let payloads = self.carried.payloads();
        match std::mem::replace(&mut self.state, BodyState::Done) {
            BodyState::Ready { bytes, then } => {
                if let Some(loading) = then {
                    self.state = BodyState::Loading(loading);
                }
                Poll::Ready(Some(Served { bytes, page: None }))
            }
            BodyState::Loading(mut loading) => match Pin::new(&mut loading.task).poll(cx) {
                Poll::Pending => {
                    self.state = BodyState::Loading(loading);
                    Poll::Pending
                }
                Poll::Ready(outcome) => {
                    let outcome = load_outcome(&loading.route, outcome, &loading.ctx);
                    if let AfterLoad::Server(job) = loading.next {
                        let rest = server_rest(job, outcome, payloads);
                        self.state = BodyState::Serving(tokio::spawn(rest));
                        return self.poll_part(cx);
                    }
                    let rest = after_load(&loading.route, loading.next, outcome, payloads);
                    self.state = match rest.then {
                        Then::Nothing => BodyState::Done,
                        // A chunk of their own, sent after this one.
                        Then::Module(bytes) => BodyState::Ready {
                            bytes: Bytes::from(bytes),
                            then: None,
                        },
                        Then::Parts(growing) => {
                            BodyState::Flushing(Box::new(BodyState::Growing(growing)))
                        }
                    };
                    Poll::Ready(Some(rest.now.into()))
                }
            },
            BodyState::Flushing(next) => {
                self.state = *next;
                cx.waker().wake_by_ref();
                Poll::Pending
            }
            BodyState::Growing(mut growing) => {
                let (bytes, more) = growing.part();
                if more {
                    self.state = BodyState::Growing(growing);
                }
                Poll::Ready(Some(bytes.into()))
            }
            BodyState::Serving(mut task) => match Pin::new(&mut task).poll(cx) {
                Poll::Pending => {
                    self.state = BodyState::Serving(task);
                    Poll::Pending
                }
                Poll::Ready(Ok(served)) => Poll::Ready(Some(served)),
                Poll::Ready(Err(_)) => {
                    let mut encoder = FrameEncoder::new(StreamFlags::NONE);
                    let _ = encoder.push(&Frame::ServerError(ServerError {
                        status: 500,
                        message: "the server could not start this page".into(),
                    }));
                    // Past the stream header the other half already sent.
                    let rest = encoder
                        .take_bytes()
                        .split_off(rweb_protocol::frame::STREAM_HEADER_LEN);
                    Poll::Ready(Some(rest.into()))
                }
            },
            BodyState::Done => Poll::Ready(None),
        }
    }
}

impl http_body::Body for FrameBody {
    type Data = Bytes;
    /// A part that could not be coded: the answer breaks off, as the client must see it.
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<std::io::Result<http_body::Frame<Bytes>>>> {
        let part = std::task::ready!(self.poll_part(cx));
        Poll::Ready(part.map(|Served { bytes, page }| {
            let bytes = self.carried.code(bytes, self.level)?;
            // These are the last bytes, and they name the page: whoever reads them has it,
            // whether or not they read on to the end.
            if let Some(page) = page {
                page.delivered();
            }
            Ok(http_body::Frame::data(bytes))
        }))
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
    /// The caller was built against another schema (the response names the current one).
    Conflict,
    TooLarge,
    Failed,
    /// The function refused the user ([`rweb::request::refuse`]).
    Refused(String),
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
        RpcOutcome::Conflict => plain(
            StatusCode::CONFLICT,
            "the server function changed; load the page again",
        ),
        RpcOutcome::Refused(message) => plain(StatusCode::FORBIDDEN, &message),
        RpcOutcome::Ok(bytes) => {
            let mut res = Response::new(Body::from(bytes));
            set(res.headers_mut(), "content-type", MEDIA_RPC);
            res
        }
    };
    if let Some((schema, rpc)) = known {
        set(res.headers_mut(), HEADER_SCHEMA, &schema.to_string());
        set(
            res.headers_mut(),
            HEADER_IDEMPOTENT,
            if rpc.idempotent { "true" } else { "false" },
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
) -> (RpcOutcome, Option<(SchemaHash, &'a ServerFnMeta)>) {
    if req.method != Method::POST {
        return (RpcOutcome::MethodNotAllowed, None);
    }
    let Some((name, rpc)) =
        RpcName::from_rpc_path(path).and_then(|n| app.bundle.rpcs.get_key_value(&n))
    else {
        return (RpcOutcome::NotFound, None);
    };
    // The hash the answer names: the caller's own when it is current, below.
    let known = app.schemas(name).next().map(|current| (current, rpc));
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
    // Each page calls with the hash of the module that runs it.
    if !app.schemas(name).any(|current| current == schema) {
        return (RpcOutcome::Conflict, known);
    }
    let known = Some((schema, rpc));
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
    let name = name.to_string();
    let ctx = request_context(req);
    let call = rweb::request::scope(
        ctx.clone(),
        (rpc.handler)(body.to_vec(), app.config.decode_limits),
    );
    let ran = tokio::spawn(call).await;
    if let Some(message) = ctx.refused() {
        return (RpcOutcome::Refused(message), known);
    }
    match ran {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_decoding() {
        assert_eq!(percent_decode("a%20b").as_deref(), Some("a b"));
        assert_eq!(percent_decode("%C3%A9").as_deref(), Some("é"));
        assert_eq!(percent_decode("%zz"), None);
        assert_eq!(percent_decode("%4"), None);
        // Two hex digits, and nothing else a number may be written with.
        assert_eq!(percent_decode("%+f"), None);
        assert_eq!(percent_decode("%-1"), None);
        assert_eq!(percent_decode("%FF"), None, "not UTF-8");
        assert_eq!(percent_decode("plain").as_deref(), Some("plain"));
    }

    #[test]
    fn a_large_part_is_coded_in_frames_no_client_needs_a_large_window_for() {
        let part: Bytes = (0..CODED_PIECE * 2 + 5)
            .map(|i| (i / 1000) as u8)
            .collect::<Vec<u8>>()
            .into();
        for level in [3, 19, 22] {
            let coded = Carried::PlainCoded.code(part.clone(), level).unwrap();
            let mut rest = &coded[..];
            let mut out = Vec::new();
            while !rest.is_empty() {
                let len = zstd::zstd_safe::find_frame_compressed_size(rest).unwrap();
                let (frame, after) = rest.split_at(len);
                let held = zstd::bulk::decompress(frame, CODED_PIECE).unwrap();
                assert!(!held.is_empty());
                out.extend_from_slice(&held);
                rest = after;
            }
            assert!(out == part, "level {level}");
        }
        for carried in [Carried::Plain, Carried::Zstd] {
            assert_eq!(carried.code(part.clone(), 3).unwrap(), part);
        }
        assert!(
            Carried::PlainCoded
                .code(Bytes::new(), 3)
                .unwrap()
                .is_empty()
        );
    }
}
