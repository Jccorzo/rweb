//! A [`Fetcher`] over hyper, tokio and rustls, for native embedders, tools and tests (feature
//! `native`; not for wasm32).
//!
//! # What it speaks
//!
//! - **HTTPS** with rustls, TLS 1.2 and 1.3, on the aws-lc-rs provider: it has the hybrid
//!   post-quantum key exchange browsers offer first (X25519MLKEM768), which the `ring` provider
//!   lacks (rustls deprecated it for that). ALPN offers `h2`, then `http/1.1`: HTTP/2 when the
//!   server picks it, HTTP/1.1 when it picks `http/1.1` or nothing.
//! - **Plain HTTP only for loopback development**: an `http://` URL is fetched only when its
//!   host is `localhost`, an address in `127.0.0.0/8` or `[::1]`, and `localhost` is connected
//!   to as `127.0.0.1` then `[::1]` without asking DNS. Any other `http://` URL, and every other
//!   scheme, is refused before connecting.
//!
//! URLs are parsed strictly: userinfo, an empty host, a bad or zero port, an IPv6 address without
//! brackets or with a zone, a numeric host that is not a dotted quad (`127.1`, `0x7f.0.0.1`,
//! which other parsers read as IPv4), whitespace, control or non-ASCII characters are errors.
//! Nothing a URL or a response contains panics.
//!
//! # Trust roots
//!
//! By default, server certificates are checked by the operating system's verifier against its
//! trust store ([`TrustRoots::Platform`], through `rustls-platform-verifier`), as browsers do:
//! roots a user or an administrator installed (a company's TLS-inspecting proxy, a local
//! development CA) are trusted, and the OS's distrust decisions and revocation handling apply.
//! A bundled root list (`webpki-roots`) would be identical everywhere but would ignore both, and
//! would only change when the browser ships. [`TrustRoots::PlatformAnd`] adds roots to the OS
//! store; [`TrustRoots::Only`] trusts exactly the given roots (tests, pinned deployments),
//! verified by webpki.
//!
//! # Connections
//!
//! Connections are kept open and used again, per origin. The pool is one map whose entries
//! change only in `Pool::apply`; each entry is in one state:
//!
//! ```text
//!   (reserved) ──connected, HTTP/1.1──▶ InUse ──answer read to its end──▶ Idle
//!   Idle ──checked out──▶ InUse                Idle ──past the idle timeout──▶ (closed)
//!   (reserved) ──connected, HTTP/2──▶ Shared   Shared ──idle timeout, unused──▶ (closed)
//!   (none) ──the user may go there──▶ Ahead, opening ──open──▶ Ahead, open
//!   Ahead, open ──a request takes it──▶ InUse (HTTP/1.1) or Shared (HTTP/2)
//!   Ahead, open ──past the idle timeout──▶ (closed)
//!   any ──driver ended, request failed, timed out or given up, answer dropped early,
//!         its site's data cleared──▶ (closed)
//! ```
//!
//! - **HTTP/1.1** (plain loopback HTTP, or HTTPS when the server picks it): a connection
//!   carries one request at a time. It goes back to the pool when its answer's body was read to
//!   the end, and is closed when the answer is dropped before that (what is left of the body
//!   would have to be read first). An idle connection is closed after
//!   [`idle_timeout`](NativeLimits::idle_timeout).
//! - **HTTP/2** (HTTPS when the server picks `h2`): one connection per origin multiplexes
//!   every request to it, and is closed once unused for the idle timeout.
//! - **Bounds**: at most [`max_connections_per_origin`](NativeLimits::max_connections_per_origin)
//!   and [`max_connections`](NativeLimits::max_connections) in all, open or being opened. A
//!   request past a bound gets a connection of its own that is closed after its answer.
//! - **What shares a connection**: only requests to the same origin with credentials (page
//!   loads, fetches ahead, module and asset fetches, server calls). A request with
//!   `Credentials::Omit` always gets a connection of its own, so nothing a credentialed
//!   request opened, or that was opened ahead of one, carries it.
//! - **Sending again**: a request that fails on a kept connection is sent once more, on a new
//!   one, only when no byte of its answer had come and either nothing of it was sent (the
//!   connection was found closed) or it is repeatable: a `GET`, or a server call marked
//!   [`idempotent`](Request::idempotent). A timeout is never sent again, nor is a request
//!   whose answer had begun.
//!
//! Each response says whether it came on a kept connection ([`Response::reused`]); the
//! transfer log and devtools show it. [`NativeFetcher::pool`] counts the connections.
//!
//! # Connections opened ahead
//!
//! [`Fetcher::connect_ahead`] opens a connection to an origin the user may go to, so that the
//! request that follows finds it open: name resolution, TCP and TLS, and nothing else. No
//! request, no cookie and no byte of HTTP goes with it (what HTTP/2 says unasked is held back
//! until a request takes the connection), and no TLS session is offered, for a session names
//! the user as a cookie does. The connection is an entry of the pool from its start: a request
//! that comes while it opens waits for it, and opens its own if it fails; one that no request
//! takes closes after the idle timeout. One that failed is not tried again: an origin gets at
//! most one in a minute. At most [`max_ahead`](NativeLimits::max_ahead) wait at once, at most
//! [`max_ahead_per_minute`](NativeLimits::max_ahead_per_minute) are opened in a minute, and
//! only within the pool's own bounds ([`NotConnected`] says what refused one).
//!
//! # TLS sessions
//!
//! What a server leaves for resumption is kept in memory, so that a later connection to it
//! resumes the session instead of negotiating in full: each origin's apart, offered to that
//! origin only and never by a request with `Credentials::Omit`, within
//! [`max_sessions_per_origin`](NativeLimits::max_sessions_per_origin),
//! [`max_sessions`](NativeLimits::max_sessions) and
//! [`max_session_bytes`](NativeLimits::max_session_bytes) (the oldest goes first), for
//! [`session_lifetime`](NativeLimits::session_lifetime). A resumed handshake does not check the
//! server's certificate again: that lifetime counts from the last check, however often the
//! session was resumed since, and so bounds how old the check can be. No request is sent as
//! early data.
//!
//! Clearing a site's data ([`NativeFetcher::clear_origin`], or in the jar the fetcher applies)
//! forgets its host's sessions and closes its connections; [`NativeFetcher::sessions`] counts
//! what is kept.
//!
//! # Limits, timeouts and redirects
//!
//! [`NativeLimits`] bounds the response body (enforced while streaming: the body yields an
//! error once over the bound), the response head (bytes and header fields; hyper's HTTP/1 and
//! HTTP/2 settings bound the parser too) and redirects, and sets four timeouts. Each timeout is
//! an error naming the phase and the URL:
//!
//! - *connecting*: name resolution and the TCP connection;
//! - *the TLS handshake* (with the HTTP/2 preface);
//! - *waiting for the response head*, from sending the request;
//! - *waiting for the next body chunk*: the idle time between chunks, from the head on.
//!
//! Redirects (`301`, `302`, `303`, `307`, `308` with a `Location`) are followed only for `GET`
//! and only to the same origin (scheme, host and port), at most
//! [`max_redirects`](NativeLimits::max_redirects) times, a URL seen twice being a loop error. A
//! relative `Location` resolves against the request URL. A redirect to another origin is not
//! followed: the `3xx` response comes back unchanged, `location` header included, for the
//! embedder to decide (a top-level navigation may follow it by switching the tab to the other
//! origin; nothing else may). A redirect to a URL this fetcher refuses (another scheme, plain
//! HTTP to a non-loopback host, a malformed URL) is an error. The response's
//! [`url`](Response::url) is the URL that answered it: the request's, or the last redirect
//! followed.
//!
//! # Cookies
//!
//! A fetcher given a jar ([`NativeFetcher::with_cookies`]) applies it at every hop, the
//! redirects it follows included, as the request's [`Credentials`] say: with
//! `Credentials::Include`, the jar's `Cookie` header for the hop's URL goes with the hop and
//! the hop's `Set-Cookie` headers are stored before the redirect is looked at, so a cookie set
//! by one hop goes with the next, and a cross-origin `3xx` comes back with its cookies already
//! stored. `Credentials::Navigation` (a page request) is the same, except that a final answer
//! that is neither a redirect nor a frame stream stores nothing: an HTML page is not the
//! runtime's to show, and whatever shows it asks for it with its own cookies. With
//! `Credentials::Omit`, no cookie goes and none is stored. With a jar the fetcher
//! owns the `Cookie` header (one the request carries is dropped), and the responses it returns
//! have no `Set-Cookie` header: what a server sets reaches the jar and nothing else. Without a
//! jar, headers pass as they are.
//!
//! # Errors
//!
//! The text of an error names the URL and says what happened, with what caused it. Its
//! [`kind`](FetchError::kind) is of the type of that cause (an [`std::io::ErrorKind`], TLS's own
//! error, HTTP's, or which bound or timeout above was passed) and never read from a text. Of a host
//! with several addresses the error is that of the last one tried, but for one that this computer has
//! no way to.
//!
//! The futures need a tokio runtime with IO and time enabled (current-thread is enough):
//! connections are driven on it with `tokio::spawn`.

mod cork;
mod sessions;

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_core::Stream;
use http_body_util::Full;
use hyper::body::{Body as _, Incoming};
use hyper::client::conn::{http1, http2};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::pki_types::{CertificateDer, ServerName};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::{Instant, Sleep};

use rweb_protocol::cookie::CookieUrl;

use crate::cookies::{CookieJar, SiteData};
use crate::transport::{
    Body, Credentials, FetchError, FetchErrorKind, Fetcher, LocalFuture, Method, NotConnected,
    Request, Response,
};

use cork::{Cork, Corked};
pub use sessions::SessionCounts;
use sessions::{Offers, SessionStore};

/// The native fetcher's bounds and timeouts. Start from [`NativeLimits::DEFAULT`] and change
/// fields with the `with_*` methods; fields may be added in later versions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct NativeLimits {
    /// Largest response body, in bytes. The body stream yields an error once past it.
    pub max_body_bytes: u64,
    /// Largest response head: the bytes of the header names and values (hyper's HTTP/1 head
    /// size and HTTP/2 header list size are set to it as well).
    pub max_header_bytes: usize,
    /// Most header fields in a response.
    pub max_headers: usize,
    /// Most same-origin redirects one `GET` follows.
    pub max_redirects: usize,
    /// Time to resolve the host and open the TCP connection.
    pub connect_timeout: Duration,
    /// Time for the TLS handshake.
    pub tls_timeout: Duration,
    /// Time from sending the request to the response's status and headers.
    pub head_timeout: Duration,
    /// Longest wait for the next body chunk (or for the first, from the head on).
    pub body_idle_timeout: Duration,
    /// Most connections kept open to one origin: HTTP/1.1 connections in use or idle, and its
    /// HTTP/2 connection. A request past it gets a connection of its own that closes after it.
    pub max_connections_per_origin: usize,
    /// Most connections kept open in all.
    pub max_connections: usize,
    /// How long a kept connection may go unused before it is closed; one opened ahead of a
    /// request too.
    pub idle_timeout: Duration,
    /// Most connections opened ahead of a request that no request has taken yet, open or being
    /// opened (0 opens none).
    pub max_ahead: usize,
    /// Most connections opened ahead of a request in any minute.
    pub max_ahead_per_minute: usize,
    /// Most TLS 1.3 tickets kept for one origin; the oldest goes first. (0 keeps nothing to
    /// resume.)
    pub max_sessions_per_origin: usize,
    /// Most entries of the TLS session store in all (each ticket, each TLS 1.2 session and
    /// each origin's key exchange group is one); the oldest goes first.
    pub max_sessions: usize,
    /// Most bytes those entries count for in all.
    pub max_session_bytes: usize,
    /// How long an entry is kept, whatever longer life its server gives it: from the full
    /// handshake it goes back to, where the server's certificate was checked.
    pub session_lifetime: Duration,
}

impl NativeLimits {
    /// The defaults: 64 MiB bodies, 64 KiB heads of at most 100 header fields, 5 redirects;
    /// 15 s to connect, 10 s for the TLS handshake, 60 s for the response head and 60 s between
    /// body chunks; 6 kept connections per origin and 32 in all, each closed after 30 s
    /// unused; 4 connections opened ahead and not used yet, 12 opened ahead in a minute; 4 TLS
    /// tickets per origin, 256 session entries and 1 MiB of them in all, each kept for an hour.
    pub const DEFAULT: Self = Self {
        max_body_bytes: 64 * 1024 * 1024,
        max_header_bytes: 64 * 1024,
        max_headers: 100,
        max_redirects: 5,
        connect_timeout: Duration::from_secs(15),
        tls_timeout: Duration::from_secs(10),
        head_timeout: Duration::from_secs(60),
        body_idle_timeout: Duration::from_secs(60),
        max_connections_per_origin: 6,
        max_connections: 32,
        idle_timeout: Duration::from_secs(30),
        max_ahead: 4,
        max_ahead_per_minute: 12,
        max_sessions_per_origin: 4,
        max_sessions: 256,
        max_session_bytes: 1024 * 1024,
        session_lifetime: Duration::from_secs(60 * 60),
    };

    /// With a different body bound.
    #[must_use]
    pub const fn with_max_body_bytes(mut self, n: u64) -> Self {
        self.max_body_bytes = n;
        self
    }

    /// With a different head size bound.
    #[must_use]
    pub const fn with_max_header_bytes(mut self, n: usize) -> Self {
        self.max_header_bytes = n;
        self
    }

    /// With a different bound on header fields.
    #[must_use]
    pub const fn with_max_headers(mut self, n: usize) -> Self {
        self.max_headers = n;
        self
    }

    /// With a different redirect bound.
    #[must_use]
    pub const fn with_max_redirects(mut self, n: usize) -> Self {
        self.max_redirects = n;
        self
    }

    /// With a different connect timeout.
    #[must_use]
    pub const fn with_connect_timeout(mut self, d: Duration) -> Self {
        self.connect_timeout = d;
        self
    }

    /// With a different TLS handshake timeout.
    #[must_use]
    pub const fn with_tls_timeout(mut self, d: Duration) -> Self {
        self.tls_timeout = d;
        self
    }

    /// With a different response head timeout.
    #[must_use]
    pub const fn with_head_timeout(mut self, d: Duration) -> Self {
        self.head_timeout = d;
        self
    }

    /// With a different idle timeout between body chunks.
    #[must_use]
    pub const fn with_body_idle_timeout(mut self, d: Duration) -> Self {
        self.body_idle_timeout = d;
        self
    }

    /// With a different `max_connections_per_origin` (0 keeps no connection).
    #[must_use]
    pub const fn with_max_connections_per_origin(mut self, n: usize) -> Self {
        self.max_connections_per_origin = n;
        self
    }

    /// With a different `max_connections` (0 keeps no connection).
    #[must_use]
    pub const fn with_max_connections(mut self, n: usize) -> Self {
        self.max_connections = n;
        self
    }

    /// With a different `idle_timeout`.
    #[must_use]
    pub const fn with_idle_timeout(mut self, d: Duration) -> Self {
        self.idle_timeout = d;
        self
    }

    /// With a different `max_ahead` (0 opens no connection ahead of a request).
    #[must_use]
    pub const fn with_max_ahead(mut self, n: usize) -> Self {
        self.max_ahead = n;
        self
    }

    /// With a different `max_ahead_per_minute`.
    #[must_use]
    pub const fn with_max_ahead_per_minute(mut self, n: usize) -> Self {
        self.max_ahead_per_minute = n;
        self
    }

    /// With a different `max_sessions_per_origin` (0 resumes no TLS session).
    #[must_use]
    pub const fn with_max_sessions_per_origin(mut self, n: usize) -> Self {
        self.max_sessions_per_origin = n;
        self
    }

    /// With a different `max_sessions`.
    #[must_use]
    pub const fn with_max_sessions(mut self, n: usize) -> Self {
        self.max_sessions = n;
        self
    }

    /// With a different `max_session_bytes`.
    #[must_use]
    pub const fn with_max_session_bytes(mut self, n: usize) -> Self {
        self.max_session_bytes = n;
        self
    }

    /// With a different `session_lifetime`.
    #[must_use]
    pub const fn with_session_lifetime(mut self, d: Duration) -> Self {
        self.session_lifetime = d;
        self
    }
}

impl Default for NativeLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Which certificate authorities the fetcher trusts. Certificates are DER-encoded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TrustRoots {
    /// The operating system's verifier and trust store (the default; see the module
    /// documentation).
    #[default]
    Platform,
    /// The operating system's, and these roots too.
    PlatformAnd(Vec<Vec<u8>>),
    /// Only these roots, checked by webpki (tests, pinned deployments).
    Only(Vec<Vec<u8>>),
}

/// How a [`NativeFetcher`] is set up.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct NativeConfig {
    /// Bounds and timeouts.
    pub limits: NativeLimits,
    /// The trusted roots.
    pub roots: TrustRoots,
}

impl NativeConfig {
    /// With these bounds and timeouts.
    #[must_use]
    pub fn with_limits(mut self, limits: NativeLimits) -> Self {
        self.limits = limits;
        self
    }

    /// With these trusted roots.
    #[must_use]
    pub fn with_roots(mut self, roots: TrustRoots) -> Self {
        self.roots = roots;
        self
    }
}

/// The native fetcher. See the module documentation. Clones share the connection pool, the TLS
/// sessions and the cookie jar.
#[derive(Clone)]
pub struct NativeFetcher {
    shared: Arc<Shared>,
    cookies: Option<CookieJar>,
}

impl NativeFetcher {
    /// A fetcher with `config`. The TLS setup is built at the first `https` request; if it
    /// fails (a root that is not a certificate, an OS verifier that cannot start), every
    /// `https` request fails with that error.
    pub fn new(config: NativeConfig) -> Self {
        NativeFetcher {
            shared: Arc::new(Shared {
                config,
                tls: OnceLock::new(),
                pool: Arc::new(Mutex::new(Pool::default())),
                sessions: SessionStore::default(),
            }),
            cookies: None,
        }
    }

    /// The same fetcher applying `jar` (see the module documentation). Clones made from it
    /// share the jar. Clearing a site's cookies in it ([`CookieJar::clear_origin`],
    /// [`CookieJar::clear`]) clears what this fetcher keeps for the site too: its TLS sessions
    /// and its open connections.
    #[must_use]
    pub fn with_cookies(mut self, jar: CookieJar) -> Self {
        let shared: Weak<Shared> = Arc::downgrade(&self.shared);
        jar.attach(shared);
        self.cookies = Some(jar);
        self
    }

    /// The configuration it was made with.
    pub fn config(&self) -> &NativeConfig {
        &self.shared.config
    }

    /// The cookie jar it applies, if any.
    pub fn cookies(&self) -> Option<&CookieJar> {
        self.cookies.as_ref()
    }

    /// How many connections it keeps open, by state (see the module documentation).
    pub fn pool(&self) -> PoolCounts {
        lock(&self.shared.pool).counts()
    }

    /// How many TLS sessions it keeps for later connections (see the module documentation).
    pub fn sessions(&self) -> SessionCounts {
        self.shared.sessions.counts()
    }

    /// Forgets what it keeps for `origin`'s host, whatever the scheme and the port, as
    /// [`CookieJar::clear_origin`] does for its jar: the cookies, the TLS sessions and the
    /// open connections. A connection carrying a request closes after its answer. `None` when
    /// `origin` is not an `http(s)` origin.
    pub fn clear_origin(&self, origin: &str) -> Option<()> {
        let url = CookieUrl::parse(origin).ok()?;
        match &self.cookies {
            Some(jar) => jar.clear_origin(origin).map(|_| ()),
            None => {
                self.shared.forget(Some(url.host()));
                Some(())
            }
        }
    }

    /// Forgets what it keeps for every site: its jar's cookies, the TLS sessions and the open
    /// connections.
    pub fn clear(&self) {
        match &self.cookies {
            Some(jar) => jar.clear(),
            None => self.shared.forget(None),
        }
    }
}

impl Default for NativeFetcher {
    /// [`NativeConfig::default`]: the default limits and the OS trust store.
    fn default() -> Self {
        Self::new(NativeConfig::default())
    }
}

impl fmt::Debug for NativeFetcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeFetcher")
            .field("config", &self.shared.config)
            .field("pool", &self.pool())
            .field("sessions", &self.sessions())
            .field("cookies", &self.cookies)
            .finish()
    }
}

impl Fetcher for NativeFetcher {
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
        let shared = self.shared.clone();
        let cookies = self.cookies.clone();
        Box::pin(async move { fetch(&shared, cookies.as_ref(), request).await })
    }

    fn connect_ahead(&self, url: &str) -> LocalFuture<Result<(), NotConnected>> {
        let shared = self.shared.clone();
        let url = url.to_owned();
        Box::pin(async move { connect_ahead(&shared, &url).await })
    }
}

/// What clones of one fetcher share.
struct Shared {
    config: NativeConfig,
    /// The setup every connection's is made from. It resumes nothing.
    tls: OnceLock<Result<Arc<rustls::ClientConfig>, String>>,
    pool: Arc<Mutex<Pool>>,
    sessions: SessionStore,
}

impl Shared {
    /// The TLS setup of a connection to `url`'s origin for `purpose`: the fetcher's, and the
    /// origin's own part of the session store where the purpose has one.
    fn tls(&self, url: &Target, purpose: Purpose) -> Result<Arc<rustls::ClientConfig>, FetchError> {
        let base = self
            .tls
            .get_or_init(|| tls_config(&self.config.roots))
            .clone()
            .map_err(|e| other(format!("`{url}`: TLS is not available: {e}")))?;
        let offers = match purpose {
            Purpose::Anonymous => return Ok(base),
            Purpose::Request(_) => Offers::Sessions,
            Purpose::Ahead(_) => Offers::Nothing,
        };
        // A session is resumed only under the certificate verifier it was made with: the copy
        // shares it.
        let mut config = rustls::ClientConfig::clone(&base);
        config.resumption = self
            .sessions
            .resumption(&url.origin, offers, &self.config.limits);
        Ok(Arc::new(config))
    }
}

impl SiteData for Shared {
    /// The sessions go before the connections: nothing they bring from here on is kept.
    fn forget(&self, host: Option<&str>) {
        let limits = &self.config.limits;
        self.sessions.forget(host, limits);
        pool_apply(&self.pool, PoolMove::Forget(host), limits);
    }
}

fn lock(pool: &Mutex<Pool>) -> MutexGuard<'_, Pool> {
    pool.lock().unwrap_or_else(PoisonError::into_inner)
}

fn tls_config(roots: &TrustRoots) -> Result<Arc<rustls::ClientConfig>, String> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?;
    let ders = |certs: &[Vec<u8>]| -> Vec<CertificateDer<'static>> {
        certs
            .iter()
            .map(|c| CertificateDer::from(c.clone()))
            .collect()
    };
    let builder = match roots {
        TrustRoots::Platform => {
            let verifier = rustls_platform_verifier::Verifier::new(provider)
                .map_err(|e| format!("the OS certificate verifier: {e}"))?;
            builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(verifier))
        }
        TrustRoots::PlatformAnd(extra) => {
            let verifier =
                rustls_platform_verifier::Verifier::new_with_extra_roots(ders(extra), provider)
                    .map_err(|e| format!("the OS certificate verifier: {e}"))?;
            builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(verifier))
        }
        TrustRoots::Only(certs) => {
            let mut store = rustls::RootCertStore::empty();
            for cert in ders(certs) {
                store
                    .add(cert)
                    .map_err(|e| format!("a configured root: {e}"))?;
            }
            builder.with_root_certificates(store)
        }
    };
    let mut config = builder.with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    // Nothing is resumed but through an origin's own sessions (`Shared::tls`), and no request
    // is ever sent as early data: whoever recorded it could send it to the server again.
    config.resumption = rustls::client::Resumption::disabled();
    config.enable_early_data = false;
    Ok(Arc::new(config))
}

// --- URLs -----------------------------------------------------------------------------------

/// Longest URL accepted, in bytes.
const MAX_URL_BYTES: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Scheme {
    Http,
    Https,
}

impl Scheme {
    fn default_port(self) -> u16 {
        match self {
            Scheme::Http => 80,
            Scheme::Https => 443,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Host {
    /// A lowercase domain name.
    Domain(String),
    V4(Ipv4Addr),
    V6(Ipv6Addr),
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Host::Domain(d) => f.write_str(d),
            Host::V4(ip) => write!(f, "{ip}"),
            Host::V6(ip) => write!(f, "[{ip}]"),
        }
    }
}

/// Scheme, host and port: what "same origin" compares.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Origin {
    scheme: Scheme,
    host: Host,
    port: u16,
}

impl Origin {
    /// `host` or `host:port` when the port is not the scheme's default.
    fn authority(&self) -> String {
        if self.port == self.scheme.default_port() {
            self.host.to_string()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// Whether `host` (as [`CookieUrl::host`] writes it) is its host.
    fn has_host(&self, host: &str) -> bool {
        self.host.to_string() == host
    }

    fn is_loopback(&self) -> bool {
        match &self.host {
            Host::Domain(d) => d == "localhost",
            Host::V4(ip) => ip.is_loopback(),
            Host::V6(ip) => *ip == Ipv6Addr::LOCALHOST,
        }
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scheme = match self.scheme {
            Scheme::Http => "http",
            Scheme::Https => "https",
        };
        write!(f, "{scheme}://{}", self.authority())
    }
}

/// A URL this fetcher may request: the origin, and the path with its query (the fragment is
/// dropped).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    origin: Origin,
    /// Starts with `/`.
    path: String,
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.origin, self.path)
    }
}

/// Visible ASCII only: no whitespace, control or non-ASCII characters.
fn check_chars(s: &str) -> Result<(), String> {
    if s.len() > MAX_URL_BYTES {
        return Err(format!("it is longer than {MAX_URL_BYTES} bytes"));
    }
    if s.bytes().any(|b| !(0x21..=0x7e).contains(&b) || b == b'\\') {
        return Err("it contains whitespace, control, non-ASCII or `\\` characters".into());
    }
    Ok(())
}

impl Target {
    /// Parses `url` and applies the scheme rule: `https`, or `http` to a loopback host. The error is
    /// why it is refused.
    fn parse(url: &str) -> Result<Target, String> {
        let target = Self::parse_syntax(url)
            .map_err(|why| format!("`{}` is not a valid URL: {why}", shown(url)))?;
        if target.origin.scheme == Scheme::Http && !target.origin.is_loopback() {
            return Err(format!(
                "`{target}`: plain http is allowed only to localhost, 127.0.0.0/8 and [::1]; \
                 use https"
            ));
        }
        Ok(target)
    }

    fn parse_syntax(url: &str) -> Result<Target, String> {
        check_chars(url)?;
        let (scheme, rest) = url
            .split_once("://")
            .ok_or("it is not an absolute http(s) URL")?;
        let scheme = match scheme.to_ascii_lowercase().as_str() {
            "https" => Scheme::Https,
            "http" => Scheme::Http,
            other => {
                return Err(format!(
                    "the scheme `{other}` is not supported (https, or http to loopback)"
                ));
            }
        };
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, tail) = rest.split_at(end);
        let tail = tail.split('#').next().unwrap_or("");
        let path = if tail.starts_with('/') {
            tail.to_owned()
        } else {
            format!("/{tail}")
        };
        Ok(Target {
            origin: parse_authority(scheme, authority)?,
            path,
        })
    }

    /// Resolves a `Location` value against this URL (RFC 3986, section 5.2), and applies the
    /// scheme rule to the result.
    fn join(&self, location: &str) -> Result<Target, String> {
        let bad = |why: String| {
            format!(
                "`{self}`: the redirect location `{}` is not a valid URL: {why}",
                shown(location)
            )
        };
        check_chars(location).map_err(bad)?;
        if has_scheme(location) {
            return Target::parse(location);
        }
        if let Some(rest) = location.strip_prefix("//") {
            let scheme = match self.origin.scheme {
                Scheme::Http => "http",
                Scheme::Https => "https",
            };
            return Target::parse(&format!("{scheme}://{rest}"));
        }
        let reference = location.split('#').next().unwrap_or("");
        let (ref_path, ref_query) = match reference.split_once('?') {
            Some((p, q)) => (p, Some(q)),
            None => (reference, None),
        };
        let (base_path, base_query) = match self.path.split_once('?') {
            Some((p, q)) => (p, Some(q)),
            None => (self.path.as_str(), None),
        };
        let (path, query) = if ref_path.is_empty() {
            (base_path.to_owned(), ref_query.or(base_query))
        } else if ref_path.starts_with('/') {
            (remove_dot_segments(ref_path), ref_query)
        } else {
            let dir = &base_path[..base_path.rfind('/').map_or(0, |i| i + 1)];
            (remove_dot_segments(&format!("{dir}{ref_path}")), ref_query)
        };
        let path = match query {
            Some(q) => format!("{path}?{q}"),
            None => path,
        };
        Ok(Target {
            origin: self.origin.clone(),
            path,
        })
    }
}

/// `url` cut short for an error message.
fn shown(url: &str) -> String {
    let mut s: String = url
        .chars()
        .take(200)
        .map(|c| if c.is_control() { '\u{fffd}' } else { c })
        .collect();
    if url.chars().count() > 200 {
        s.push('…');
    }
    s
}

fn has_scheme(s: &str) -> bool {
    let Some(colon) = s.find(':') else {
        return false;
    };
    let scheme = &s[..colon];
    scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn remove_dot_segments(path: &str) -> String {
    let segments: Vec<&str> = path.split('/').skip(1).collect();
    let mut out: Vec<&str> = Vec::new();
    for (i, segment) in segments.iter().enumerate() {
        let last = i + 1 == segments.len();
        match *segment {
            "." => {}
            ".." => {
                out.pop();
            }
            s => {
                out.push(s);
                continue;
            }
        }
        if last {
            out.push("");
        }
    }
    format!("/{}", out.join("/"))
}

fn parse_authority(scheme: Scheme, authority: &str) -> Result<Origin, String> {
    if authority.is_empty() {
        return Err("it has no host".into());
    }
    if authority.contains('@') {
        return Err("user information (`user@`) is not supported".into());
    }
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (inside, after) = rest
            .split_once(']')
            .ok_or("an IPv6 address is missing its closing `]`")?;
        let ip: Ipv6Addr = inside
            .parse()
            .map_err(|_| format!("`[{inside}]` is not an IPv6 address"))?;
        let port = match after {
            "" => None,
            p => Some(
                p.strip_prefix(':')
                    .ok_or("only a port may follow an IPv6 address")?,
            ),
        };
        (Host::V6(ip), port)
    } else {
        let (host, port) = match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        };
        if port.is_some_and(|p| p.contains(':')) {
            return Err("an IPv6 address must be in brackets (`[::1]`)".into());
        }
        (parse_host(host)?, port)
    };
    let port = match port {
        None => scheme.default_port(),
        Some(p) => parse_port(p)?,
    };
    Ok(Origin { scheme, host, port })
}

fn parse_port(p: &str) -> Result<u16, String> {
    if p.is_empty() {
        return Err("the port is empty".into());
    }
    if !p.bytes().all(|b| b.is_ascii_digit()) || p.len() > 5 {
        return Err(format!("`{p}` is not a port"));
    }
    match p.parse::<u16>() {
        Ok(0) | Err(_) => Err(format!("`{p}` is not a port (1 to 65535)")),
        Ok(n) => Ok(n),
    }
}

fn parse_host(host: &str) -> Result<Host, String> {
    if host.is_empty() {
        return Err("it has no host".into());
    }
    if host.len() > 253 {
        return Err("the host is longer than 253 bytes".into());
    }
    let host = host.to_ascii_lowercase();
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
    {
        return Err(format!("`{host}` is not a host name"));
    }
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Ok(Host::V4(ip));
    }
    let name = host.strip_suffix('.').unwrap_or(&host);
    let labels: Vec<&str> = name.split('.').collect();
    if labels.iter().any(|l| l.is_empty() || l.len() > 63) {
        return Err(format!("`{host}` has an empty or overlong label"));
    }
    let last = labels.last().copied().unwrap_or("");
    if last.bytes().all(|b| b.is_ascii_digit()) || last.starts_with("0x") {
        return Err(format!(
            "`{host}` is neither a dotted-quad IPv4 address nor a domain name"
        ));
    }
    Ok(Host::Domain(host))
}

// --- The connection pool --------------------------------------------------------------------

type H1Sender = http1::SendRequest<Full<Bytes>>;
type H2Sender = http2::SendRequest<Full<Bytes>>;

/// A pooled connection's id: unique in its fetcher's life.
type ConnId = u64;

/// How a pooled connection stands. A connection that closed (by either side), failed a
/// request, timed out one, or sat idle past [`NativeLimits::idle_timeout`] is no longer in the
/// pool: closed is the absence of an entry.
enum ConnState {
    /// Opened ahead of a request, which has not come yet.
    Ahead(Ahead),
    /// HTTP/1.1 between two requests: the next request to its origin takes it, newest first.
    Idle {
        /// What sends on it.
        sender: H1Sender,
        /// Since when it waits (the pool's clock, tokio's).
        since: Instant,
        /// Bytes read from its socket so far.
        read: Arc<AtomicU64>,
    },
    /// HTTP/1.1 carrying a request: its sender is with that request until the answer is read
    /// to its end. Also a connection being opened.
    InUse,
    /// HTTP/2: every request to its origin is multiplexed on it.
    Shared {
        /// What sends on it.
        sender: H2Sender,
        /// When the last request started on it.
        last_used: Instant,
    },
}

/// How a connection opened ahead of a request stands, until one takes it.
enum Ahead {
    /// DNS, TCP and TLS are under way. A request to its origin waits for the end of it: the
    /// sender goes when this state does, whichever way it ends, and that wakes them.
    Opening(watch::Sender<()>),
    /// Open, with nothing but the handshake sent on it: the first request to its origin takes
    /// it, and it expires as an idle connection does.
    Open {
        /// The connection.
        conn: NewConn,
        /// Since when it waits.
        since: Instant,
    },
}

/// One pooled connection.
struct Pooled {
    origin: Origin,
    state: ConnState,
}

/// The connections the fetcher keeps open, for requests that carry their origin's
/// credentials (see the module documentation). [`Pool::apply`] is the only place an entry
/// changes.
#[derive(Default)]
struct Pool {
    conns: BTreeMap<ConnId, Pooled>,
    next_id: ConnId,
    /// The connections opened ahead within the last minute, whatever became of them: when each
    /// was started, oldest first, and to where.
    ahead: VecDeque<(Instant, Origin)>,
}

/// What [`NativeLimits::max_ahead_per_minute`] counts over, and how long no other connection is
/// opened ahead to the same origin.
const MINUTE: Duration = Duration::from_secs(60);

/// A move of the pool.
enum PoolMove<'a> {
    /// A request to `origin` wants a kept connection: the origin's HTTP/2 connection, or its
    /// newest waiting one (an HTTP/1.1 one becomes in use; an HTTP/2 one opened ahead becomes
    /// the origin's shared one). When there is none but one is being opened ahead, the request
    /// waits for it. Expired and closed entries go first.
    Checkout(Origin),
    /// The user may go to `origin`: a connection to it is opened ahead, unless it has one a
    /// request could take, had one lately, or a bound says no.
    OpenAhead(Origin),
    /// The connection `id` opened ahead is open.
    Opened(ConnId, NewConn),
    /// A request to `origin` opens a new connection: it is pooled (in use) when the bounds
    /// allow, else it carries that one request and closes.
    Reserve(Origin),
    /// The reserved connection `id` turned out to be HTTP/2: it becomes its origin's shared
    /// connection (one it replaces finishes the requests it carries, then closes).
    Shared(ConnId, H2Sender),
    /// Connection `id`'s answer was read to its end and it can carry another request.
    Returned {
        /// The connection.
        id: ConnId,
        /// What sends on it.
        sender: H1Sender,
        /// Bytes read from its socket so far.
        read: Arc<AtomicU64>,
    },
    /// Connection `id` closed, failed a request or timed one out.
    Closed(ConnId),
    /// Connection `id`'s idle time may be over: it closes if it is (evaluated now). An
    /// HTTP/1.1 connection only while it is still idle since the given instant (a request that
    /// took it and gave it back started a new idle time); one opened ahead likewise.
    Expire(ConnId, Option<Instant>),
    /// The data of this host was cleared (of every host, for `None`): its connections leave.
    /// Those carrying a request close after its answer.
    Forget(Option<&'a str>),
}

/// What [`Pool::apply`] hands back.
enum PoolOutcome {
    /// Nothing to hand back.
    None,
    /// A kept connection for the request.
    Kept(Kept),
    /// The id of the connection to open (`None`: open one that is not pooled).
    Reserved(Option<ConnId>),
    /// The connection is still in the pool: check its idle time again at this instant.
    Recheck(Instant),
    /// A connection to the request's origin is being opened ahead: this is woken (its sender
    /// goes) once that ended.
    Wait(watch::Receiver<()>),
    /// No connection is opened ahead.
    Refused(NotConnected),
}

/// A kept connection handed to a request.
enum Kept {
    Http1 {
        id: ConnId,
        sender: H1Sender,
        read: Arc<AtomicU64>,
    },
    Http2 {
        id: ConnId,
        sender: H2Sender,
    },
}

impl Pool {
    /// The one place the pool changes. `now` is the pool's clock (tokio's `Instant`).
    fn apply(&mut self, mv: PoolMove, now: Instant, limits: &NativeLimits) -> PoolOutcome {
        match mv {
            PoolMove::Checkout(origin) => {
                self.sweep(now, limits);
                let shared = self.conns.iter_mut().find(|(_, c)| {
                    c.origin == origin && matches!(c.state, ConnState::Shared { .. })
                });
                if let Some((id, c)) = shared
                    && let ConnState::Shared { sender, last_used } = &mut c.state
                {
                    *last_used = now;
                    return PoolOutcome::Kept(Kept::Http2 {
                        id: *id,
                        sender: sender.clone(),
                    });
                }
                let newest = self
                    .conns
                    .iter()
                    .filter_map(|(id, c)| match &c.state {
                        ConnState::Idle { since, .. }
                        | ConnState::Ahead(Ahead::Open { since, .. })
                            if c.origin == origin =>
                        {
                            Some((*since, *id))
                        }
                        _ => None,
                    })
                    .max();
                let Some((_, id)) = newest else {
                    let opening = self.conns.values().find_map(|c| match &c.state {
                        ConnState::Ahead(Ahead::Opening(end)) if c.origin == origin => Some(end),
                        _ => None,
                    });
                    return match opening {
                        Some(end) => PoolOutcome::Wait(end.subscribe()),
                        None => PoolOutcome::None,
                    };
                };
                let Some(c) = self.conns.get_mut(&id) else {
                    return PoolOutcome::None;
                };
                match std::mem::replace(&mut c.state, ConnState::InUse) {
                    ConnState::Idle { sender, read, .. }
                    | ConnState::Ahead(Ahead::Open {
                        conn: NewConn::Http1 { sender, read },
                        ..
                    }) => PoolOutcome::Kept(Kept::Http1 { id, sender, read }),
                    ConnState::Ahead(Ahead::Open {
                        conn: NewConn::Http2 { sender, cork },
                        ..
                    }) => {
                        if let Some(cork) = cork {
                            cork.pull();
                        }
                        c.state = ConnState::Shared {
                            sender: sender.clone(),
                            last_used: now,
                        };
                        PoolOutcome::Kept(Kept::Http2 { id, sender })
                    }
                    _ => PoolOutcome::None,
                }
            }
            PoolMove::OpenAhead(origin) => {
                self.sweep(now, limits);
                while self
                    .ahead
                    .front()
                    .is_some_and(|(at, _)| now.duration_since(*at) >= MINUTE)
                {
                    self.ahead.pop_front();
                }
                let connected = self
                    .conns
                    .values()
                    .any(|c| c.origin == origin && !matches!(c.state, ConnState::InUse));
                let unused = self
                    .conns
                    .values()
                    .filter(|c| matches!(c.state, ConnState::Ahead(_)))
                    .count();
                let refused = if connected {
                    Some(NotConnected::Connected)
                } else if self.ahead.iter().any(|(_, to)| *to == origin) {
                    Some(NotConnected::TooSoon)
                } else if unused >= limits.max_ahead {
                    Some(NotConnected::Busy)
                } else if self.ahead.len() >= limits.max_ahead_per_minute {
                    Some(NotConnected::TooMany)
                } else if !self.has_room(&origin, limits) {
                    Some(NotConnected::PoolFull)
                } else {
                    None
                };
                if let Some(why) = refused {
                    return PoolOutcome::Refused(why);
                }
                self.ahead.push_back((now, origin.clone()));
                let (end, _) = watch::channel(());
                let id = self.insert(origin, ConnState::Ahead(Ahead::Opening(end)));
                PoolOutcome::Reserved(Some(id))
            }
            PoolMove::Opened(id, conn) => match self.conns.get_mut(&id) {
                Some(c) if matches!(c.state, ConnState::Ahead(Ahead::Opening(_))) => {
                    c.state = ConnState::Ahead(Ahead::Open { conn, since: now });
                    PoolOutcome::Recheck(now + limits.idle_timeout)
                }
                _ => PoolOutcome::None,
            },
            PoolMove::Reserve(origin) => {
                self.sweep(now, limits);
                if !self.has_room(&origin, limits) {
                    return PoolOutcome::Reserved(None);
                }
                PoolOutcome::Reserved(Some(self.insert(origin, ConnState::InUse)))
            }
            PoolMove::Shared(id, sender) => {
                let Some(origin) = self.conns.get(&id).map(|c| c.origin.clone()) else {
                    return PoolOutcome::None;
                };
                self.conns.retain(|other, c| {
                    *other == id
                        || c.origin != origin
                        || !matches!(c.state, ConnState::Shared { .. })
                });
                if let Some(c) = self.conns.get_mut(&id) {
                    c.state = ConnState::Shared {
                        sender,
                        last_used: now,
                    };
                }
                PoolOutcome::None
            }
            PoolMove::Returned { id, sender, read } => {
                if let Some(c) = self.conns.get_mut(&id)
                    && matches!(c.state, ConnState::InUse)
                {
                    c.state = ConnState::Idle {
                        sender,
                        since: now,
                        read,
                    };
                }
                PoolOutcome::None
            }
            PoolMove::Closed(id) => {
                self.conns.remove(&id);
                PoolOutcome::None
            }
            PoolMove::Expire(id, stamp) => {
                let deadline = match self.conns.get(&id).map(|c| &c.state) {
                    Some(
                        ConnState::Idle { since, .. } | ConnState::Ahead(Ahead::Open { since, .. }),
                    ) if Some(*since) == stamp => *since + limits.idle_timeout,
                    Some(ConnState::Shared { last_used, .. }) => *last_used + limits.idle_timeout,
                    _ => return PoolOutcome::None,
                };
                if deadline <= now {
                    self.conns.remove(&id);
                    PoolOutcome::None
                } else {
                    PoolOutcome::Recheck(deadline)
                }
            }
            PoolMove::Forget(host) => {
                self.conns
                    .retain(|_, c| host.is_some_and(|host| !c.origin.has_host(host)));
                PoolOutcome::None
            }
        }
    }

    /// Whether the bounds allow `origin` one more connection.
    fn has_room(&self, origin: &Origin, limits: &NativeLimits) -> bool {
        let of_origin = self.conns.values().filter(|c| c.origin == *origin).count();
        of_origin < limits.max_connections_per_origin && self.conns.len() < limits.max_connections
    }

    fn insert(&mut self, origin: Origin, state: ConnState) -> ConnId {
        self.next_id += 1;
        self.conns.insert(self.next_id, Pooled { origin, state });
        self.next_id
    }

    /// Drops the entries whose idle time is over or whose connection closed.
    fn sweep(&mut self, now: Instant, limits: &NativeLimits) {
        self.conns.retain(|_, c| match &c.state {
            ConnState::Ahead(Ahead::Opening(_)) => true,
            ConnState::Ahead(Ahead::Open { conn, since }) => {
                !conn.is_closed() && *since + limits.idle_timeout > now
            }
            ConnState::Idle { sender, since, .. } => {
                !sender.is_closed() && *since + limits.idle_timeout > now
            }
            ConnState::Shared { sender, last_used } => {
                !sender.is_closed() && *last_used + limits.idle_timeout > now
            }
            ConnState::InUse => true,
        });
    }

    /// How many connections stand in each state.
    fn counts(&self) -> PoolCounts {
        let mut counts = PoolCounts::default();
        for c in self.conns.values() {
            match c.state {
                ConnState::Ahead(_) => counts.ahead += 1,
                ConnState::Idle { .. } => counts.idle += 1,
                ConnState::InUse => counts.in_use += 1,
                ConnState::Shared { .. } => counts.shared += 1,
            }
        }
        counts
    }
}

/// How many connections a [`NativeFetcher`] keeps, by state ([`NativeFetcher::pool`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoolCounts {
    /// Connections opened (or being opened) ahead of a request that has not come yet.
    pub ahead: usize,
    /// HTTP/1.1 connections waiting for their origin's next request.
    pub idle: usize,
    /// HTTP/1.1 connections carrying a request (or being opened).
    pub in_use: usize,
    /// HTTP/2 connections, one per origin at most.
    pub shared: usize,
}

/// A socket that counts the bytes read from it, so a failed request on a kept connection
/// knows whether any byte of its answer arrived.
struct Counted<T> {
    io: T,
    read: Arc<AtomicU64>,
}

impl<T: AsyncRead + Unpin> AsyncRead for Counted<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let polled = Pin::new(&mut self.io).poll_read(cx, buf);
        let n = buf.filled().len().saturating_sub(before);
        self.read.fetch_add(n as u64, Ordering::Relaxed);
        polled
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Counted<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.io).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[std::io::IoSlice<'_>],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.io).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }
}

// --- Fetching -------------------------------------------------------------------------------

async fn fetch(
    shared: &Shared,
    cookies: Option<&CookieJar>,
    mut request: Request,
) -> Result<Response, FetchError> {
    let limits = shared.config.limits;
    let mut target = Target::parse(&request.url).map_err(other)?;
    let mut seen = vec![target.to_string()];
    if cookies.is_some() {
        request
            .headers
            .retain(|(name, _)| !name.eq_ignore_ascii_case("cookie"));
    }
    loop {
        // The jar, the hop's URL as cookies see it and the kind of request, when cookies apply.
        let jar = match (cookies, request.credentials) {
            (
                Some(jar),
                Credentials::Include(site)
                | Credentials::Navigation(site)
                | Credentials::Ahead(site),
            ) => Some((jar, cookie_url(&target)?, site)),
            _ => None,
        };
        let cookie = jar
            .as_ref()
            .and_then(|(jar, url, site)| jar.header(url, *site));
        let (head, reused, lease) = exchange(shared, &target, &request, cookie.as_deref()).await?;
        let mut response = into_response(&target, &limits, head, lease)?;
        response.reused = Some(reused);
        if let Some((jar, url, _)) = &jar
            && stores_cookies(&request, &response)
        {
            // A refused cookie is dropped, as the RFC says; nothing else depends on it.
            let _refused = jar.store_response(url, &response.headers);
        }
        if cookies.is_some() {
            response
                .headers
                .retain(|(name, _)| !name.eq_ignore_ascii_case("set-cookie"));
        }
        let Some(next) = redirect(&request, &target, &response)? else {
            return Ok(response);
        };
        let next_url = next.to_string();
        if seen.contains(&next_url) {
            return Err(sent_astray(format!(
                "`{}`: redirect loop (`{next_url}` again)",
                request.url
            )));
        }
        if seen.len() > limits.max_redirects {
            return Err(sent_astray(format!(
                "`{}`: more than {} redirects",
                request.url, limits.max_redirects
            )));
        }
        seen.push(next_url);
        target = next;
    }
}

/// Whether the `Set-Cookie` headers of `response` go into the jar: always for
/// `Credentials::Include`; for a navigation's request, only from a redirect or a frame stream
/// (see [`Credentials::Navigation`]).
fn stores_cookies(request: &Request, response: &Response) -> bool {
    match request.credentials {
        Credentials::Include(_) => true,
        Credentials::Omit | Credentials::Ahead(_) => false,
        Credentials::Navigation(_) => {
            let redirect = matches!(response.status, 301 | 302 | 303 | 307 | 308)
                && response.header("location").is_some();
            let media = response
                .header("content-type")
                .and_then(|ct| ct.split(';').next())
                .unwrap_or("")
                .trim();
            redirect || media.eq_ignore_ascii_case(rweb_protocol::http::MEDIA_FRAME)
        }
    }
}

/// `target` as cookies see it. Every URL this fetcher accepts is one; anything else is an error
/// rather than a request sent without its cookies.
fn cookie_url(target: &Target) -> Result<CookieUrl, FetchError> {
    CookieUrl::parse(&target.to_string())
        .map_err(|e| other(format!("`{target}`: cookies cannot apply: {e}")))
}

/// Where a response redirects to, if this fetcher follows it (see the module documentation).
fn redirect(
    request: &Request,
    target: &Target,
    response: &Response,
) -> Result<Option<Target>, FetchError> {
    if request.method != Method::Get || !matches!(response.status, 301 | 302 | 303 | 307 | 308) {
        return Ok(None);
    }
    let Some(location) = response.header("location") else {
        return Ok(None);
    };
    let next = target.join(location).map_err(sent_astray)?;
    Ok((next.origin == target.origin).then_some(next))
}

/// Applies `mv` to `pool`, at tokio's `now`.
fn pool_apply(pool: &Mutex<Pool>, mv: PoolMove<'_>, limits: &NativeLimits) -> PoolOutcome {
    lock(pool).apply(mv, Instant::now(), limits)
}

/// The place in the pool of a connection being opened. Dropped before the connection is open
/// (it failed, or whoever wanted it went away), it leaves the pool; once open, the
/// connection's driver sees to that.
struct Place<'a> {
    shared: &'a Shared,
    id: Option<ConnId>,
}

impl Place<'_> {
    /// The connection is open.
    fn filled(mut self) {
        self.id = None;
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            let limits = &self.shared.config.limits;
            pool_apply(&self.shared.pool, PoolMove::Closed(id), limits);
        }
    }
}

/// Opens a connection to `url`'s origin ahead of a request, into the pool (see
/// [`Fetcher::connect_ahead`] and the module documentation).
async fn connect_ahead(shared: &Shared, url: &str) -> Result<(), NotConnected> {
    let limits = &shared.config.limits;
    let target = Target::parse(url).map_err(|why| NotConnected::Failed(other(why)))?;
    let open = PoolMove::OpenAhead(target.origin.clone());
    let id = match pool_apply(&shared.pool, open, limits) {
        PoolOutcome::Reserved(Some(id)) => id,
        PoolOutcome::Refused(why) => return Err(why),
        _ => return Err(NotConnected::PoolFull),
    };
    let place = Place {
        shared,
        id: Some(id),
    };
    let conn = connect(shared, &target, Purpose::Ahead(id))
        .await
        .map_err(NotConnected::Failed)?;
    place.filled();
    let since = Instant::now();
    let opened = lock(&shared.pool).apply(PoolMove::Opened(id, conn), since, limits);
    match opened {
        PoolOutcome::Recheck(deadline) => {
            let pool = Arc::downgrade(&shared.pool);
            tokio::spawn(expire_later(pool, id, Some(since), deadline, *limits));
            Ok(())
        }
        // The server closed it at once, or the site's data was cleared meanwhile.
        _ => Err(NotConnected::Failed(other(format!(
            "`{target}`: the connection closed"
        )))),
    }
}

/// Whether `request` may be sent again after a kept connection failed it before any byte of
/// its answer arrived: a `GET`, or a call its sender marked idempotent.
fn repeatable(request: &Request) -> bool {
    request.method == Method::Get || request.idempotent
}

/// One request and its response head, and whether it went on a connection that was open
/// already: on the origin's kept connection if there is one (and the request carries the
/// origin's credentials), on the one being opened ahead if that is under way, else on a new
/// one.
async fn exchange(
    shared: &Shared,
    target: &Target,
    request: &Request,
    cookie: Option<&str>,
) -> Result<(hyper::Response<Incoming>, bool, Option<Lease>), FetchError> {
    let limits = &shared.config.limits;
    // A request without credentials (a page's fetch of another origin) never shares a
    // connection with anything: it is not the origin's own traffic.
    let pooled = request.credentials != Credentials::Omit;
    if pooled {
        let checkout = || {
            let checkout = PoolMove::Checkout(target.origin.clone());
            pool_apply(&shared.pool, checkout, limits)
        };
        let mut kept = checkout();
        if let PoolOutcome::Wait(mut opening) = kept {
            // Resolves when its sender goes. Waited for once: if that connection failed, or
            // another request took it, this one opens its own.
            let _ = opening.changed().await;
            kept = checkout();
        }
        let failure = match kept {
            PoolOutcome::Kept(Kept::Http2 { id, mut sender }) => {
                match send_h2(&mut sender, target, request, cookie, limits).await {
                    Ok(response) => return Ok((response, true, None)),
                    Err(f) => {
                        if f.broke {
                            pool_apply(&shared.pool, PoolMove::Closed(id), limits);
                        }
                        Some(f)
                    }
                }
            }
            PoolOutcome::Kept(Kept::Http1 { id, sender, read }) => {
                match send_h1(shared, sender, read, Some(id), target, request, cookie).await {
                    Ok((response, lease)) => return Ok((response, true, lease)),
                    Err(f) => Some(f),
                }
            }
            _ => None,
        };
        // Sent once more, on a new connection, only as `Failure::send_again` says.
        if let Some(f) = failure
            && !f.send_again
        {
            return Err(f.error);
        }
    }
    let id = match pooled.then(|| {
        pool_apply(
            &shared.pool,
            PoolMove::Reserve(target.origin.clone()),
            limits,
        )
    }) {
        Some(PoolOutcome::Reserved(id)) => id,
        _ => None,
    };
    let place = Place { shared, id };
    let purpose = if pooled {
        Purpose::Request(id)
    } else {
        Purpose::Anonymous
    };
    let conn = connect(shared, target, purpose).await?;
    place.filled();
    let sent = match conn {
        NewConn::Http1 { sender, read } => {
            send_h1(shared, sender, read, id, target, request, cookie).await
        }
        NewConn::Http2 { mut sender, .. } => {
            if let Some(id) = id {
                let shares = PoolMove::Shared(id, sender.clone());
                pool_apply(&shared.pool, shares, limits);
                let pool = Arc::downgrade(&shared.pool);
                let deadline = Instant::now() + limits.idle_timeout;
                tokio::spawn(expire_later(pool, id, None, deadline, *limits));
            }
            let sent = send_h2(&mut sender, target, request, cookie, limits).await;
            if let (Err(f), Some(id)) = (&sent, id)
                && f.broke
            {
                pool_apply(&shared.pool, PoolMove::Closed(id), limits);
            }
            sent.map(|r| (r, None))
        }
    };
    sent.map(|(r, lease)| (r, false, lease))
        .map_err(|f| f.error)
}

/// A request that failed on a connection.
struct Failure {
    error: FetchError,
    /// Whether it may be sent again on a new connection: the connection refused it before
    /// sending any of it, or it is repeatable and no byte of its answer arrived (not after a
    /// timeout).
    send_again: bool,
    /// Whether the connection is done for (it leaves the pool).
    broke: bool,
}

async fn send_h2(
    sender: &mut H2Sender,
    target: &Target,
    request: &Request,
    cookie: Option<&str>,
    limits: &NativeLimits,
) -> Result<hyper::Response<Incoming>, Failure> {
    let req = match build(target, request, cookie, Version::Http2) {
        Ok(req) => req,
        // Nothing was sent; the connection is as good as it was.
        Err(error) => {
            return Err(Failure {
                error,
                send_again: false,
                broke: false,
            });
        }
    };
    let send = async move {
        sender.ready().await.map_err(|e| (e, None))?;
        sender.try_send_request(req).await.map_err(|mut e| {
            let unsent = e.take_message();
            (e.into_error(), unsent)
        })
    };
    match tokio::time::timeout(limits.head_timeout, send).await {
        Ok(Ok(response)) => Ok(response),
        // HTTP/2 sends a response head whole, in one frame: a failure before it means no part
        // of the answer arrived.
        Ok(Err((e, unsent))) => Err(Failure {
            error: request_failed(target, limits, &e),
            send_again: unsent.is_some() || repeatable(request),
            broke: true,
        }),
        Err(_) => Err(Failure {
            error: timed_out(target, Phase::Head, limits.head_timeout),
            send_again: false,
            broke: true,
        }),
    }
}

/// Sends `request` on an HTTP/1.1 connection. A pooled one (`id`) comes back with the answer
/// as a [`Lease`], which returns it to the pool once the answer was read to its end; it leaves
/// the pool on any failure. One that is not pooled carries this request only and closes after
/// its answer.
async fn send_h1(
    shared: &Shared,
    mut sender: H1Sender,
    read: Arc<AtomicU64>,
    id: Option<ConnId>,
    target: &Target,
    request: &Request,
    cookie: Option<&str>,
) -> Result<(hyper::Response<Incoming>, Option<Lease>), Failure> {
    let limits = &shared.config.limits;
    let lease = |sender: H1Sender, read: Arc<AtomicU64>| {
        id.map(|id| Lease {
            pool: Arc::downgrade(&shared.pool),
            id,
            limits: *limits,
            kept: Some((sender, read)),
        })
    };
    let req = match build(target, request, cookie, Version::Http1) {
        Ok(req) => req,
        Err(error) => {
            // Nothing was sent: a pooled connection goes back as it was.
            if let Some(lease) = lease(sender, read) {
                lease.give_back();
            }
            return Err(Failure {
                error,
                send_again: false,
                broke: false,
            });
        }
    };
    let close = || {
        if let Some(id) = id {
            pool_apply(&shared.pool, PoolMove::Closed(id), limits);
        }
    };
    // A kept connection is ready once its previous answer has been taken in; one the server
    // closed meanwhile is not, and the request was not sent.
    let ready = tokio::time::timeout(limits.head_timeout, sender.ready()).await;
    if !matches!(ready, Ok(Ok(()))) {
        close();
        return Err(Failure {
            error: other(format!("`{target}`: the connection closed")),
            send_again: true,
            broke: true,
        });
    }
    let before = read.load(Ordering::Relaxed);
    let send = sender.try_send_request(req);
    match tokio::time::timeout(limits.head_timeout, send).await {
        Ok(Ok(response)) => {
            // A connection that is not pooled closes once the answer is read (its sender is
            // dropped here).
            let lease = lease(sender, read);
            Ok((response, lease))
        }
        Ok(Err(mut e)) => {
            close();
            let unsent = e.take_message().is_some();
            let answered = read.load(Ordering::Relaxed) != before;
            Err(Failure {
                error: request_failed(target, limits, &e.into_error()),
                send_again: unsent || (repeatable(request) && !answered),
                broke: true,
            })
        }
        Err(_) => {
            close();
            Err(Failure {
                error: timed_out(target, Phase::Head, limits.head_timeout),
                send_again: false,
                broke: true,
            })
        }
    }
}

/// A pooled HTTP/1.1 connection lent to one answer: [`Lease::give_back`] when the answer was
/// read to its end puts it back in the pool, idle; dropped before that (the answer failed, or
/// was dropped unread), it leaves the pool and closes.
struct Lease {
    pool: Weak<Mutex<Pool>>,
    id: ConnId,
    limits: NativeLimits,
    /// The connection, until it is given back.
    kept: Option<(H1Sender, Arc<AtomicU64>)>,
}

impl Lease {
    /// The answer was read to its end: the connection is idle in the pool from now, and is
    /// closed once it has been idle for [`NativeLimits::idle_timeout`] unless a request takes
    /// it first (that is also checked whenever the pool is used, so a fetcher polled outside a
    /// tokio runtime still never hands out an expired connection).
    fn give_back(mut self) {
        let Some((sender, read)) = self.kept.take() else {
            return;
        };
        let Some(pool) = self.pool.upgrade() else {
            return;
        };
        let since = Instant::now();
        let limits = self.limits;
        let id = self.id;
        lock(&pool).apply(PoolMove::Returned { id, sender, read }, since, &limits);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let deadline = since + limits.idle_timeout;
            runtime.spawn(expire_later(
                self.pool.clone(),
                id,
                Some(since),
                deadline,
                limits,
            ));
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if self.kept.take().is_some()
            && let Some(pool) = self.pool.upgrade()
        {
            pool_apply(&pool, PoolMove::Closed(self.id), &self.limits);
        }
    }
}

/// Waits until `deadline`, then asks the pool whether connection `id` (idle or opened ahead
/// since `since`, or an HTTP/2 one) has been idle long enough to close; again at the later
/// deadline the pool gives, until it closed or a request took it.
async fn expire_later(
    pool: Weak<Mutex<Pool>>,
    id: ConnId,
    since: Option<Instant>,
    mut deadline: Instant,
    limits: NativeLimits,
) {
    loop {
        tokio::time::sleep_until(deadline).await;
        let Some(pool) = pool.upgrade() else { return };
        match pool_apply(&pool, PoolMove::Expire(id, since), &limits) {
            PoolOutcome::Recheck(next) => deadline = next,
            _ => return,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Version {
    Http1,
    Http2,
}

/// Headers the fetcher sets itself, or that HTTP/2 forbids.
fn skipped(name: &str, version: Version) -> bool {
    const OWN: [&str; 3] = ["host", "content-length", "transfer-encoding"];
    const CONNECTION: [&str; 5] = [
        "connection",
        "keep-alive",
        "proxy-connection",
        "upgrade",
        "te",
    ];
    OWN.iter().any(|h| name.eq_ignore_ascii_case(h))
        || (version == Version::Http2 && CONNECTION.iter().any(|h| name.eq_ignore_ascii_case(h)))
}

/// The hyper request for `request` to `target`, with `cookie` as its `Cookie` header.
fn build(
    target: &Target,
    request: &Request,
    cookie: Option<&str>,
    version: Version,
) -> Result<hyper::Request<Full<Bytes>>, FetchError> {
    let mut builder = hyper::Request::builder().method(match request.method {
        Method::Get => hyper::Method::GET,
        Method::Post => hyper::Method::POST,
    });
    builder = match version {
        // Origin-form with a `Host` header.
        Version::Http1 => builder
            .uri(target.path.as_str())
            .header(hyper::header::HOST, target.origin.authority()),
        // Absolute form: hyper takes `:scheme` and `:authority` from it.
        Version::Http2 => builder.uri(target.to_string()),
    };
    for (name, value) in &request.headers {
        if !skipped(name, version) {
            builder = builder.header(name.as_str(), value.as_str());
        }
    }
    if let Some(cookie) = cookie {
        builder = builder.header(hyper::header::COOKIE, cookie);
    }
    builder
        .body(Full::new(Bytes::from(request.body.clone())))
        .map_err(|e| other(format!("`{target}`: the request is malformed: {e}")))
}

/// Checks the head against the limits and wraps the body.
fn into_response(
    target: &Target,
    limits: &NativeLimits,
    response: hyper::Response<Incoming>,
    lease: Option<Lease>,
) -> Result<Response, FetchError> {
    let (parts, incoming) = response.into_parts();
    if parts.headers.len() > limits.max_headers {
        return Err(unreadable(format!(
            "`{target}`: the response head has {} header fields, more than {}",
            parts.headers.len(),
            limits.max_headers
        )));
    }
    let bytes: usize = parts
        .headers
        .iter()
        .map(|(n, v)| n.as_str().len() + v.len())
        .sum();
    if bytes > limits.max_header_bytes {
        return Err(unreadable(format!(
            "`{target}`: the response head is larger than {} bytes",
            limits.max_header_bytes
        )));
    }
    let headers = parts
        .headers
        .iter()
        .filter_map(|(n, v)| Some((n.as_str().to_owned(), v.to_str().ok()?.to_owned())))
        .collect();
    // An answer with no body (a redirect's, often) gives its connection back at once.
    let lease = match lease {
        Some(lease) if incoming.is_end_stream() => {
            lease.give_back();
            None
        }
        lease => lease,
    };
    let body: Body = Box::pin(LimitedBody {
        state: BodyState::Reading {
            incoming,
            received: 0,
            idle: Box::pin(tokio::time::sleep(limits.body_idle_timeout)),
        },
        url: target.to_string(),
        max_bytes: limits.max_body_bytes,
        idle_timeout: limits.body_idle_timeout,
        lease,
    });
    Ok(Response {
        reused: None,
        url: target.to_string(),
        status: parts.status.as_u16(),
        headers,
        body,
    })
}

// --- Connecting -----------------------------------------------------------------------------

/// What a connection is opened for, with its place in the pool if it has one.
#[derive(Clone, Copy)]
enum Purpose {
    /// A request with its origin's credentials.
    Request(Option<ConnId>),
    /// A request without credentials: a connection of its own that resumes no TLS session and
    /// leaves none.
    Anonymous,
    /// No request yet: nothing but the handshake is sent on it, and that says nothing the
    /// origin left at an earlier visit.
    Ahead(ConnId),
}

impl Purpose {
    fn id(self) -> Option<ConnId> {
        match self {
            Purpose::Request(id) => id,
            Purpose::Anonymous => None,
            Purpose::Ahead(id) => Some(id),
        }
    }
}

/// A new connection, ready for a request.
enum NewConn {
    Http1 {
        sender: H1Sender,
        /// Bytes read from its socket so far.
        read: Arc<AtomicU64>,
    },
    Http2 {
        sender: H2Sender,
        /// What holds back its first words until a request takes it, when it was opened ahead.
        cork: Option<Arc<Cork>>,
    },
}

impl NewConn {
    fn is_closed(&self) -> bool {
        match self {
            NewConn::Http1 { sender, .. } => sender.is_closed(),
            NewConn::Http2 { sender, .. } => sender.is_closed(),
        }
    }
}

/// Opens a connection to `target`'s origin for `purpose`.
async fn connect(
    shared: &Shared,
    target: &Target,
    purpose: Purpose,
) -> Result<NewConn, FetchError> {
    let limits = &shared.config.limits;
    let id = purpose.id();
    let tls = match target.origin.scheme {
        Scheme::Http => None,
        Scheme::Https => Some(shared.tls(target, purpose)?),
    };
    let tcp = match tokio::time::timeout(limits.connect_timeout, tcp_connect(target)).await {
        Ok(connected) => connected?,
        Err(_) => return Err(timed_out(target, Phase::Connect, limits.connect_timeout)),
    };
    // Small requests and responses go out at once.
    let _ = tcp.set_nodelay(true);
    let Some(config) = tls else {
        return h1_handshake(shared, tcp, target, id).await;
    };
    let name = match &target.origin.host {
        Host::Domain(d) => {
            ServerName::try_from(d.clone()).map_err(|e| other(format!("`{target}`: {e}")))?
        }
        Host::V4(ip) => ServerName::IpAddress(IpAddr::V4(*ip).into()),
        Host::V6(ip) => ServerName::IpAddress(IpAddr::V6(*ip).into()),
    };
    let handshake = async {
        let tls = tokio_rustls::TlsConnector::from(config)
            .connect(name, tcp)
            .await
            .map_err(|e| failed(target, "the TLS handshake failed", &e))?;
        if tls.get_ref().1.alpn_protocol() != Some(b"h2") {
            return h1_handshake(shared, tls, target, id).await;
        }
        let cork = matches!(purpose, Purpose::Ahead(_)).then(Arc::<Cork>::default);
        let (sender, connection) = http2::Builder::new(TokioExecutor::new())
            .max_header_list_size(u32::try_from(limits.max_header_bytes).unwrap_or(u32::MAX))
            .handshake(TokioIo::new(Corked::new(tls, cork.clone())))
            .await
            .map_err(|e| failed(target, "the HTTP/2 handshake failed", &e))?;
        let pool: Weak<Mutex<Pool>> = Arc::downgrade(&shared.pool);
        let limits = *limits;
        tokio::spawn(async move {
            let _ = connection.await;
            if let (Some(id), Some(pool)) = (id, pool.upgrade()) {
                pool_apply(&pool, PoolMove::Closed(id), &limits);
            }
        });
        Ok(NewConn::Http2 { sender, cork })
    };
    match tokio::time::timeout(limits.tls_timeout, handshake).await {
        Ok(result) => result,
        Err(_) => Err(timed_out(target, Phase::Tls, limits.tls_timeout)),
    }
}

async fn h1_handshake<T>(
    shared: &Shared,
    io: T,
    target: &Target,
    id: Option<ConnId>,
) -> Result<NewConn, FetchError>
where
    T: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let limits = shared.config.limits;
    let read = Arc::new(AtomicU64::new(0));
    let io = Counted {
        io,
        read: read.clone(),
    };
    let (sender, connection) = http1::Builder::new()
        .max_headers(limits.max_headers)
        .max_header_size(limits.max_header_bytes)
        .handshake(TokioIo::new(io))
        .await
        .map_err(|e| failed(target, "the HTTP/1.1 handshake failed", &e))?;
    let pool: Weak<Mutex<Pool>> = Arc::downgrade(&shared.pool);
    tokio::spawn(async move {
        // An error here surfaces on the response it was carrying.
        let _ = connection.await;
        if let (Some(id), Some(pool)) = (id, pool.upgrade()) {
            pool_apply(&pool, PoolMove::Closed(id), &limits);
        }
    });
    Ok(NewConn::Http1 { sender, read })
}

#[cfg(test)]
thread_local! {
    /// Makes every TCP connect on this thread wait forever: the connect timeout's test.
    static STALL_CONNECT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Opens a TCP connection to the host of `target`'s origin: an address as given; `localhost` as
/// `127.0.0.1`, then `[::1]` (never through DNS); a domain through the system resolver, its
/// addresses tried in order.
async fn tcp_connect(target: &Target) -> Result<TcpStream, FetchError> {
    const WHAT: &str = "could not connect";
    // The resolver's errors have no kinds of their own: whatever it says, there is no address.
    let unknown = |e: std::io::Error| {
        let message = told(target, WHAT, &e);
        FetchError::new(FetchErrorKind::NameUnknown, message)
    };
    #[cfg(test)]
    if STALL_CONNECT.with(std::cell::Cell::get) {
        std::future::pending::<()>().await;
    }
    let port = target.origin.port;
    let addrs: Vec<SocketAddr> = match &target.origin.host {
        Host::V4(ip) => vec![SocketAddr::new(IpAddr::V4(*ip), port)],
        Host::V6(ip) => vec![SocketAddr::new(IpAddr::V6(*ip), port)],
        Host::Domain(d) if d == "localhost" => vec![
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port),
        ],
        Host::Domain(d) => tokio::net::lookup_host((d.as_str(), port))
            .await
            .map_err(unknown)?
            .collect(),
    };
    let mut why = None;
    for addr in addrs {
        match TcpStream::connect(addr).await {
            Ok(stream) => return Ok(stream),
            Err(e) => {
                why = Some(match why {
                    Some(before) => more_telling(before, e),
                    None => e,
                })
            }
        }
    }
    Err(match why {
        Some(e) => failed(target, WHAT, &e),
        None => unknown(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "the host has no addresses",
        )),
    })
}

/// Which of two failures to connect, to one address of a host and then to another, says more of the
/// host: the later one, unless it only says that this computer has no way to that address, as to every
/// IPv6 address where it has no IPv6. A server that is not running at `localhost` is refused then, and
/// not out of reach.
fn more_telling(before: std::io::Error, after: std::io::Error) -> std::io::Error {
    let says_nothing = |e| kind_of(e) == FetchErrorKind::Other;
    if says_nothing(&after) && !says_nothing(&before) {
        before
    } else {
        after
    }
}

// --- Errors ---------------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Phase {
    Connect,
    Tls,
    Head,
    Body,
}

fn timed_out(url: impl fmt::Display, phase: Phase, after: Duration) -> FetchError {
    let phase = match phase {
        Phase::Connect => "connecting",
        Phase::Tls => "in the TLS handshake",
        Phase::Head => "waiting for the response head",
        Phase::Body => "waiting for the next body chunk",
    };
    let message = format!("`{url}`: timed out {phase} (after {after:?})");
    FetchError::new(FetchErrorKind::TimedOut, message)
}

fn unreadable(message: String) -> FetchError {
    FetchError::new(FetchErrorKind::Unreadable, message)
}

/// The server sent the request on to where it does not go.
fn sent_astray(message: String) -> FetchError {
    FetchError::new(FetchErrorKind::Redirect, message)
}

fn other(message: String) -> FetchError {
    FetchError::new(FetchErrorKind::Other, message)
}

/// A request that failed after it was handed to hyper.
fn request_failed(url: &Target, limits: &NativeLimits, e: &hyper::Error) -> FetchError {
    // `hyper::Error::is_parse_too_large` exists only with hyper's `server` feature, which
    // this crate does not need; its message is stable ("message head is too large").
    if e.is_parse() && e.to_string().contains("too large") {
        return unreadable(format!(
            "`{url}`: the response head is larger than {} bytes or has more than {} header \
             fields",
            limits.max_header_bytes, limits.max_headers
        ));
    }
    failed(url, "the request failed", e)
}

/// `what` with the error and its sources.
fn failed(url: &Target, what: &str, e: &(dyn std::error::Error + 'static)) -> FetchError {
    FetchError::new(kind_of(e), told(url, what, e))
}

/// What kind of failure `e` is: by its type and those of its sources, never by their text.
fn kind_of(e: &(dyn std::error::Error + 'static)) -> FetchErrorKind {
    use std::io::ErrorKind as Io;
    if let Some(e) = e.downcast_ref::<std::io::Error>() {
        return match (e.kind(), e.get_ref()) {
            (Io::ConnectionRefused, _) => FetchErrorKind::Refused,
            (Io::TimedOut, _) => FetchErrorKind::TimedOut,
            // HTTP's own, of a body that says it comes in chunks and does not. (The system's has nothing
            // in it.)
            (Io::InvalidInput, Some(_)) => FetchErrorKind::Unreadable,
            // One that another library's error is in, as TLS hands them on.
            (_, Some(inner)) => kind_of(inner),
            (_, None) => FetchErrorKind::Other,
        };
    }
    if let Some(e) = e.downcast_ref::<rustls::Error>() {
        return match e {
            // The chain, the name, the time, or the signature that shows that it holds the key. rustls
            // checks them before it ends the handshake, and nothing else is sent before that end.
            rustls::Error::InvalidCertificate(_) | rustls::Error::NoCertificatesPresented => {
                FetchErrorKind::Certificate
            }
            // No TLS at all: a server that speaks plain HTTP on this port, for one.
            rustls::Error::InvalidMessage(_) => FetchErrorKind::Unreadable,
            _ => FetchErrorKind::Other,
        };
    }
    if e.downcast_ref::<hyper::Error>()
        .is_some_and(hyper::Error::is_parse)
    {
        return FetchErrorKind::Unreadable;
    }
    e.source().map_or(FetchErrorKind::Other, kind_of)
}

/// The text of `what` with the error and its sources.
fn told(url: &Target, what: &str, e: &dyn std::error::Error) -> String {
    let mut message = format!("`{url}`: {what}: {e}");
    let mut source = e.source();
    while let Some(s) = source {
        message.push_str(": ");
        message.push_str(&s.to_string());
        source = s.source();
    }
    message
}

// --- The body -------------------------------------------------------------------------------

/// A response body under the body bound and the idle timeout.
struct LimitedBody {
    state: BodyState,
    url: String,
    max_bytes: u64,
    idle_timeout: Duration,
    /// The pooled connection it comes on, given back with its last byte where its length is
    /// known, else at its end (dropped, so closed, on a failure).
    lease: Option<Lease>,
}

enum BodyState {
    /// Chunks are coming: the bytes so far and the idle timer, reset at each frame.
    Reading {
        incoming: Incoming,
        received: u64,
        idle: Pin<Box<Sleep>>,
    },
    /// Ended, cleanly or with the error already yielded.
    Done,
}

impl LimitedBody {
    fn fail(&mut self, error: FetchError) -> Poll<Option<Result<Vec<u8>, FetchError>>> {
        self.state = BodyState::Done;
        self.lease = None;
        Poll::Ready(Some(Err(error)))
    }
}

impl Stream for LimitedBody {
    type Item = Result<Vec<u8>, FetchError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            let BodyState::Reading {
                incoming,
                received,
                idle,
            } = &mut this.state
            else {
                return Poll::Ready(None);
            };
            match Pin::new(&mut *incoming).poll_frame(cx) {
                Poll::Ready(Some(Ok(frame))) => {
                    if let Some(deadline) = Instant::now().checked_add(this.idle_timeout) {
                        idle.as_mut().reset(deadline);
                    }
                    // Trailers are not part of the body.
                    let Ok(data) = frame.into_data() else {
                        continue;
                    };
                    *received = received.saturating_add(data.len() as u64);
                    if *received > this.max_bytes {
                        let message = format!(
                            "`{}`: the response body is larger than {} bytes",
                            this.url, this.max_bytes
                        );
                        return this.fail(unreadable(message));
                    }
                    // The last byte of an answer that said how long it is: the connection is free
                    // before the caller has it, who may send the next request at once.
                    if incoming.is_end_stream()
                        && let Some(lease) = this.lease.take()
                    {
                        lease.give_back();
                    }
                    if !data.is_empty() {
                        return Poll::Ready(Some(Ok(data.to_vec())));
                    }
                }
                Poll::Ready(Some(Err(e))) => {
                    let message = format!("`{}`: the response body failed: {e}", this.url);
                    return this.fail(FetchError::new(kind_of(&e), message));
                }
                Poll::Ready(None) => {
                    this.state = BodyState::Done;
                    if let Some(lease) = this.lease.take() {
                        lease.give_back();
                    }
                    return Poll::Ready(None);
                }
                Poll::Pending => {
                    if idle.as_mut().poll(cx).is_ready() {
                        let error = timed_out(&this.url, Phase::Body, this.idle_timeout);
                        return this.fail(error);
                    }
                    return Poll::Pending;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(url: &str) -> Result<String, String> {
        Target::parse(url).map(|t| t.to_string())
    }

    #[test]
    fn urls_parse_strictly() {
        assert_eq!(
            parse("https://Example.COM").unwrap(),
            "https://example.com/"
        );
        assert_eq!(parse("HTTPS://a.b:443/x?y#z").unwrap(), "https://a.b/x?y");
        assert_eq!(parse("https://a.b:8443?q").unwrap(), "https://a.b:8443/?q");
        assert_eq!(
            parse("http://127.0.0.1:3000/a").unwrap(),
            "http://127.0.0.1:3000/a"
        );
        assert_eq!(parse("http://127.9.9.9/").unwrap(), "http://127.9.9.9/");
        assert_eq!(parse("http://localhost:1/").unwrap(), "http://localhost:1/");
        assert_eq!(parse("http://[::1]:8080/").unwrap(), "http://[::1]:8080/");
        assert_eq!(
            parse("https://[2001:db8::1]/").unwrap(),
            "https://[2001:db8::1]/"
        );
        for (url, why) in [
            ("", "not an absolute"),
            ("localhost:3000", "not an absolute"),
            ("https://", "no host"),
            ("https://:443/", "no host"),
            ("https://user:pw@host/", "user information"),
            ("https://@host/", "user information"),
            ("https://host:99999/", "not a port"),
            ("https://host:65536/", "not a port"),
            ("https://host:0/", "not a port"),
            ("https://host:-1/", "not a port"),
            ("https://host:/", "port is empty"),
            ("https://host:8a/", "not a port"),
            ("https://host:+80/", "not a port"),
            ("http://[::1/", "closing"),
            ("http://[::1]x/", "only a port"),
            ("http://::1/", "brackets"),
            ("https://fe80::1:443/", "brackets"),
            ("https://[fe80::1%25en0]/", "not an IPv6"),
            ("https://[127.0.0.1]/", "not an IPv6"),
            ("https://ho st/", "whitespace"),
            ("https://host/pa th", "whitespace"),
            ("https://host/\0", "control"),
            ("https://host\r\n/", "control"),
            ("https://h\u{e9}.com/", "non-ASCII"),
            ("https://host\\evil/", "`\\`"),
            ("https://ho%73t/", "not a host name"),
            ("https://127.1/", "dotted-quad"),
            ("https://0x7f.0.0.1/", "dotted-quad"),
            ("https://1.2.3.4.5/", "dotted-quad"),
            ("https://127.000.0.1/", "dotted-quad"),
            ("https://a..b/", "empty or overlong label"),
            ("https://.a/", "empty or overlong label"),
            ("file:///etc/passwd", "scheme `file`"),
            ("ftp://host/", "scheme `ftp`"),
            ("javascript:alert(1)", "not an absolute"),
            ("ws://localhost/", "scheme `ws`"),
            ("http://example.com/", "plain http"),
            ("http://10.0.0.1/", "plain http"),
            ("http://localhost.example/", "plain http"),
            ("http://[::2]/", "plain http"),
            ("http://[::ffff:127.0.0.1]/", "plain http"),
        ] {
            let err = parse(url).expect_err(url);
            assert!(err.contains(why), "{url:?}: {err}");
        }
        let long = format!("https://a.b/{}", "x".repeat(MAX_URL_BYTES));
        assert!(parse(&long).unwrap_err().contains("longer than"));
        let label = format!("https://{}.com/", "a".repeat(64));
        assert!(parse(&label).is_err());
    }

    #[test]
    fn locations_resolve_against_the_request_url() {
        let base = Target::parse("https://a.b:8443/d/e/f?q").unwrap();
        let join = |l: &str| base.join(l).map(|t| t.to_string());
        assert_eq!(join("/x").unwrap(), "https://a.b:8443/x");
        assert_eq!(join("g").unwrap(), "https://a.b:8443/d/e/g");
        assert_eq!(join("../g?h#i").unwrap(), "https://a.b:8443/d/g?h");
        assert_eq!(join("../../../../g").unwrap(), "https://a.b:8443/g");
        assert_eq!(join("./").unwrap(), "https://a.b:8443/d/e/");
        assert_eq!(join("..").unwrap(), "https://a.b:8443/d/");
        assert_eq!(join("?r").unwrap(), "https://a.b:8443/d/e/f?r");
        assert_eq!(join("#frag").unwrap(), "https://a.b:8443/d/e/f?q");
        assert_eq!(join("").unwrap(), "https://a.b:8443/d/e/f?q");
        assert_eq!(join("/a/./b/../c").unwrap(), "https://a.b:8443/a/c");
        assert_eq!(join("//c.d/x").unwrap(), "https://c.d/x");
        assert_eq!(join("https://c.d/y").unwrap(), "https://c.d/y");
        assert!(join("http://c.d/").unwrap_err().contains("plain http"));
        assert!(join("ftp://c.d/").unwrap_err().contains("scheme `ftp`"));
        assert!(
            join("javascript:alert(1)")
                .unwrap_err()
                .contains("not a valid URL")
        );
        assert!(join("/a b").unwrap_err().contains("whitespace"));
        assert!(
            join("//user@c.d/")
                .unwrap_err()
                .contains("user information")
        );
        let plain = Target::parse("http://127.0.0.1:9/a").unwrap();
        assert_eq!(
            plain.join("//localhost:9/b").unwrap().to_string(),
            "http://localhost:9/b"
        );
    }

    #[test]
    fn a_failure_is_told_by_its_type_and_not_by_its_text() {
        use std::io::{Error, ErrorKind as Io};
        let tls = |e: rustls::Error| Error::new(Io::InvalidData, e);
        let expired = rustls::CertificateError::Expired;
        let bad_name = rustls::CertificateError::NotValidForName;
        let bad_key = rustls::CertificateError::BadSignature;
        let not_tls = rustls::InvalidMessage::InvalidContentType;
        for (e, kind) in [
            (Io::ConnectionRefused.into(), FetchErrorKind::Refused),
            (Io::TimedOut.into(), FetchErrorKind::TimedOut),
            (Io::ConnectionReset.into(), FetchErrorKind::Other),
            (Io::NetworkUnreachable.into(), FetchErrorKind::Other),
            (Io::InvalidInput.into(), FetchErrorKind::Other),
            (
                Error::new(Io::InvalidInput, "no chunk"),
                FetchErrorKind::Unreadable,
            ),
            (tls(expired.into()), FetchErrorKind::Certificate),
            (tls(bad_name.into()), FetchErrorKind::Certificate),
            (tls(bad_key.into()), FetchErrorKind::Certificate),
            (
                tls(rustls::Error::NoCertificatesPresented),
                FetchErrorKind::Certificate,
            ),
            (tls(not_tls.into()), FetchErrorKind::Unreadable),
            // It may come at any time, so it does not say that nothing was sent.
            (tls(rustls::Error::DecryptError), FetchErrorKind::Other),
            (
                Error::other("connection refused: invalid peer certificate"),
                FetchErrorKind::Other,
            ),
        ] {
            assert_eq!(kind_of(&e), kind, "{e}");
            // So it is where it is the source of another.
            assert_eq!(kind_of(&Around(e)), kind);
        }
    }

    /// An error another one led to.
    #[derive(Debug)]
    struct Around(std::io::Error);

    impl fmt::Display for Around {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("the request failed")
        }
    }

    impl std::error::Error for Around {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&self.0)
        }
    }

    #[test]
    fn no_way_to_one_address_does_not_hide_what_another_said() {
        use std::io::ErrorKind as Io;
        for (before, after, says) in [
            (Io::ConnectionRefused, Io::AddrNotAvailable, 0),
            (Io::TimedOut, Io::NetworkUnreachable, 0),
            (Io::NetworkUnreachable, Io::ConnectionRefused, 1),
            (Io::ConnectionRefused, Io::TimedOut, 1),
            (Io::HostUnreachable, Io::AddrNotAvailable, 1),
        ] {
            let said = more_telling(before.into(), after.into());
            assert_eq!(said.kind(), [before, after][says]);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_connect_times_out_naming_the_phase_and_the_url() {
        STALL_CONNECT.with(|s| s.set(true));
        let fetcher = NativeFetcher::new(
            NativeConfig::default()
                .with_limits(NativeLimits::DEFAULT.with_connect_timeout(Duration::from_secs(3))),
        );
        for url in ["https://127.0.0.1:9/x", "http://localhost:9/y"] {
            let request = Request {
                method: Method::Get,
                url: url.into(),
                headers: Vec::new(),
                body: Vec::new(),
                credentials: Credentials::Omit,
                idempotent: false,
            };
            let err = tokio::time::timeout(Duration::from_secs(3600), fetcher.fetch(request))
                .await
                .expect("the connect timeout never fired")
                .unwrap_err();
            assert_eq!(err.kind(), FetchErrorKind::TimedOut);
            let text = err.to_string();
            assert!(text.contains("timed out connecting (after 3s)"), "{err}");
            assert!(text.contains(url), "{err}");
        }
        STALL_CONNECT.with(|s| s.set(false));
    }
}
