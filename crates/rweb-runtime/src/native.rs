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
//! An HTTP/2 connection is kept per origin and multiplexes every request to it. The pool is one
//! map whose entries change only in `Pool::apply`: a new HTTP/2 connection becomes its origin's
//! entry; a connection whose driver ended, or that failed or timed out a request, leaves it and
//! is never handed out again. A `GET` that fails on a pooled connection (not by a timeout) is
//! sent once more on a fresh connection; any request the pooled connection refused before
//! sending it is too. HTTP/1.1 uses one connection per request.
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
//! The futures need a tokio runtime with IO and time enabled (current-thread is enough):
//! connections are driven on it with `tokio::spawn`.

use std::collections::HashMap;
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
use tokio::time::{Instant, Sleep};

use rweb_protocol::cookie::CookieUrl;

use crate::cookies::CookieJar;
use crate::transport::{
    Body, Credentials, FetchError, Fetcher, LocalFuture, Method, Request, Response,
};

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
}

impl NativeLimits {
    /// The defaults: 64 MiB bodies, 64 KiB heads of at most 100 header fields, 5 redirects;
    /// 15 s to connect, 10 s for the TLS handshake, 60 s for the response head and 60 s between
    /// body chunks.
    pub const DEFAULT: Self = Self {
        max_body_bytes: 64 * 1024 * 1024,
        max_header_bytes: 64 * 1024,
        max_headers: 100,
        max_redirects: 5,
        connect_timeout: Duration::from_secs(15),
        tls_timeout: Duration::from_secs(10),
        head_timeout: Duration::from_secs(60),
        body_idle_timeout: Duration::from_secs(60),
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

/// The native fetcher. See the module documentation. Clones share the connection pool and the
/// cookie jar.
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
                next_id: AtomicU64::new(0),
            }),
            cookies: None,
        }
    }

    /// The same fetcher applying `jar` (see the module documentation). Clones made from it
    /// share the jar.
    #[must_use]
    pub fn with_cookies(mut self, jar: CookieJar) -> Self {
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
            .field("pooled", &lock(&self.shared.pool).open.len())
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
}

/// What clones of one fetcher share.
struct Shared {
    config: NativeConfig,
    tls: OnceLock<Result<Arc<rustls::ClientConfig>, String>>,
    pool: Arc<Mutex<Pool>>,
    next_id: AtomicU64,
}

impl Shared {
    fn tls(&self, url: &Target) -> Result<Arc<rustls::ClientConfig>, FetchError> {
        self.tls
            .get_or_init(|| tls_config(&self.config.roots))
            .clone()
            .map_err(|e| FetchError(format!("`{url}`: TLS is not available: {e}")))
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
    /// Parses `url` and applies the scheme rule: `https`, or `http` to a loopback host.
    fn parse(url: &str) -> Result<Target, FetchError> {
        let target = Self::parse_syntax(url)
            .map_err(|why| FetchError(format!("`{}` is not a valid URL: {why}", shown(url))))?;
        if target.origin.scheme == Scheme::Http && !target.origin.is_loopback() {
            return Err(FetchError(format!(
                "`{target}`: plain http is allowed only to localhost, 127.0.0.0/8 and [::1]; \
                 use https"
            )));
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
    fn join(&self, location: &str) -> Result<Target, FetchError> {
        let bad = |why: String| {
            FetchError(format!(
                "`{self}`: the redirect location `{}` is not a valid URL: {why}",
                shown(location)
            ))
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

type H2Sender = http2::SendRequest<Full<Bytes>>;

/// An HTTP/2 connection in hand: its pool id and a handle to send on it.
struct H2Conn {
    id: u64,
    sender: H2Sender,
}

/// The HTTP/2 connections kept open, at most one per origin. An origin's connection is open
/// (in the map) or gone; [`Pool::apply`] is the only place that changes.
#[derive(Default)]
struct Pool {
    open: HashMap<Origin, H2Conn>,
}

/// A move of a pooled connection.
enum PoolMove {
    /// A new HTTP/2 connection is up: it becomes its origin's connection (the one it replaces
    /// finishes the requests it carries, then closes).
    Opened(Origin, H2Conn),
    /// Connection `id` closed, failed or timed out a request: it leaves the pool, if it is still
    /// there.
    Broken(Origin, u64),
}

impl Pool {
    fn apply(&mut self, change: PoolMove) {
        match change {
            PoolMove::Opened(origin, conn) => {
                self.open.insert(origin, conn);
            }
            PoolMove::Broken(origin, id) => {
                if self.open.get(&origin).is_some_and(|c| c.id == id) {
                    self.open.remove(&origin);
                }
            }
        }
    }

    /// The origin's connection, unless it has closed (then it leaves the pool).
    fn checkout(&mut self, origin: &Origin) -> Option<H2Conn> {
        let conn = self.open.get(origin)?;
        if conn.sender.is_closed() {
            let id = conn.id;
            self.apply(PoolMove::Broken(origin.clone(), id));
            return None;
        }
        Some(H2Conn {
            id: conn.id,
            sender: conn.sender.clone(),
        })
    }
}

// --- Fetching -------------------------------------------------------------------------------

async fn fetch(
    shared: &Shared,
    cookies: Option<&CookieJar>,
    mut request: Request,
) -> Result<Response, FetchError> {
    let limits = shared.config.limits;
    let mut target = Target::parse(&request.url)?;
    let mut seen = vec![target.to_string()];
    if cookies.is_some() {
        request
            .headers
            .retain(|(name, _)| !name.eq_ignore_ascii_case("cookie"));
    }
    loop {
        // The jar, the hop's URL as cookies see it and the kind of request, when cookies apply.
        let jar = match (cookies, request.credentials) {
            (Some(jar), Credentials::Include(site) | Credentials::Navigation(site)) => {
                Some((jar, cookie_url(&target)?, site))
            }
            _ => None,
        };
        let cookie = jar
            .as_ref()
            .and_then(|(jar, url, site)| jar.header(url, *site));
        let head = exchange(shared, &target, &request, cookie.as_deref()).await?;
        let mut response = into_response(&target, &limits, head)?;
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
            return Err(FetchError(format!(
                "`{}`: redirect loop (`{next_url}` again)",
                request.url
            )));
        }
        if seen.len() > limits.max_redirects {
            return Err(FetchError(format!(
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
        Credentials::Omit => false,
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
        .map_err(|e| FetchError(format!("`{target}`: cookies cannot apply: {e}")))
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
    let next = target.join(location)?;
    Ok((next.origin == target.origin).then_some(next))
}

/// One request and its response head: on the origin's pooled HTTP/2 connection if there is
/// one, else on a new connection.
async fn exchange(
    shared: &Shared,
    target: &Target,
    request: &Request,
    cookie: Option<&str>,
) -> Result<hyper::Response<Incoming>, FetchError> {
    let limits = &shared.config.limits;
    if target.origin.scheme == Scheme::Https {
        let pooled = lock(&shared.pool).checkout(&target.origin);
        if let Some(mut conn) = pooled {
            match send_h2(shared, &mut conn, target, request, cookie).await {
                Ok(response) => return Ok(response),
                Err(failure) if !failure.send_again => return Err(failure.error),
                Err(_) => {}
            }
        }
    }
    match connect(shared, target).await? {
        Conn::Http1(sender) => send_h1(sender, target, request, cookie, limits).await,
        Conn::Http2(mut conn) => send_h2(shared, &mut conn, target, request, cookie)
            .await
            .map_err(|f| f.error),
    }
}

/// A request that failed on an HTTP/2 connection.
struct Failure {
    error: FetchError,
    /// Whether it may be sent again on a new connection: the connection refused it before
    /// sending it, or it is a `GET` that failed other than by timing out.
    send_again: bool,
}

async fn send_h2(
    shared: &Shared,
    conn: &mut H2Conn,
    target: &Target,
    request: &Request,
    cookie: Option<&str>,
) -> Result<hyper::Response<Incoming>, Failure> {
    let limits = &shared.config.limits;
    let outcome = match build(target, request, cookie, Version::Http2) {
        Ok(req) => {
            let sender = &mut conn.sender;
            let send = async move {
                sender.ready().await.map_err(|e| (e, None))?;
                sender.try_send_request(req).await.map_err(|mut e| {
                    let unsent = e.take_message();
                    (e.into_error(), unsent)
                })
            };
            match tokio::time::timeout(limits.head_timeout, send).await {
                Ok(Ok(response)) => return Ok(response),
                Ok(Err((e, unsent))) => Failure {
                    error: request_failed(target, limits, &e),
                    send_again: unsent.is_some() || request.method == Method::Get,
                },
                Err(_) => Failure {
                    error: timed_out(target, Phase::Head, limits.head_timeout),
                    send_again: false,
                },
            }
        }
        // Nothing was sent; the connection is as good as it was.
        Err(error) => {
            return Err(Failure {
                error,
                send_again: false,
            });
        }
    };
    lock(&shared.pool).apply(PoolMove::Broken(target.origin.clone(), conn.id));
    Err(outcome)
}

async fn send_h1(
    mut sender: http1::SendRequest<Full<Bytes>>,
    target: &Target,
    request: &Request,
    cookie: Option<&str>,
    limits: &NativeLimits,
) -> Result<hyper::Response<Incoming>, FetchError> {
    let req = build(target, request, cookie, Version::Http1)?;
    let send = sender.send_request(req);
    // The connection serves this one request: it closes once the response is read.
    drop(sender);
    match tokio::time::timeout(limits.head_timeout, send).await {
        Ok(result) => result.map_err(|e| request_failed(target, limits, &e)),
        Err(_) => Err(timed_out(target, Phase::Head, limits.head_timeout)),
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
        .map_err(|e| FetchError(format!("`{target}`: the request is malformed: {e}")))
}

/// Checks the head against the limits and wraps the body.
fn into_response(
    target: &Target,
    limits: &NativeLimits,
    response: hyper::Response<Incoming>,
) -> Result<Response, FetchError> {
    let (parts, incoming) = response.into_parts();
    if parts.headers.len() > limits.max_headers {
        return Err(FetchError(format!(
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
        return Err(FetchError(format!(
            "`{target}`: the response head is larger than {} bytes",
            limits.max_header_bytes
        )));
    }
    let headers = parts
        .headers
        .iter()
        .filter_map(|(n, v)| Some((n.as_str().to_owned(), v.to_str().ok()?.to_owned())))
        .collect();
    let body: Body = Box::pin(LimitedBody {
        state: BodyState::Reading {
            incoming,
            received: 0,
            idle: Box::pin(tokio::time::sleep(limits.body_idle_timeout)),
        },
        url: target.to_string(),
        max_bytes: limits.max_body_bytes,
        idle_timeout: limits.body_idle_timeout,
    });
    Ok(Response {
        url: target.to_string(),
        status: parts.status.as_u16(),
        headers,
        body,
    })
}

// --- Connecting -----------------------------------------------------------------------------

/// A new connection, ready for a request.
enum Conn {
    Http1(http1::SendRequest<Full<Bytes>>),
    Http2(H2Conn),
}

async fn connect(shared: &Shared, target: &Target) -> Result<Conn, FetchError> {
    let limits = &shared.config.limits;
    let tls = match target.origin.scheme {
        Scheme::Http => None,
        Scheme::Https => Some(shared.tls(target)?),
    };
    let tcp = match tokio::time::timeout(limits.connect_timeout, tcp_connect(&target.origin)).await
    {
        Ok(Ok(tcp)) => tcp,
        Ok(Err(e)) => return Err(failed(target, "could not connect", &e)),
        Err(_) => return Err(timed_out(target, Phase::Connect, limits.connect_timeout)),
    };
    // Small requests and responses go out at once.
    let _ = tcp.set_nodelay(true);
    let Some(config) = tls else {
        return h1_handshake(tcp, target, limits).await.map(Conn::Http1);
    };
    let name = match &target.origin.host {
        Host::Domain(d) => {
            ServerName::try_from(d.clone()).map_err(|e| FetchError(format!("`{target}`: {e}")))?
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
            return h1_handshake(tls, target, limits).await.map(Conn::Http1);
        }
        let (sender, connection) = http2::Builder::new(TokioExecutor::new())
            .max_header_list_size(u32::try_from(limits.max_header_bytes).unwrap_or(u32::MAX))
            .handshake(TokioIo::new(tls))
            .await
            .map_err(|e| failed(target, "the HTTP/2 handshake failed", &e))?;
        let id = shared.next_id.fetch_add(1, Ordering::Relaxed);
        let pool: Weak<Mutex<Pool>> = Arc::downgrade(&shared.pool);
        let origin = target.origin.clone();
        tokio::spawn(async move {
            let _ = connection.await;
            if let Some(pool) = pool.upgrade() {
                lock(&pool).apply(PoolMove::Broken(origin, id));
            }
        });
        let conn = H2Conn { id, sender };
        lock(&shared.pool).apply(PoolMove::Opened(
            target.origin.clone(),
            H2Conn {
                id,
                sender: conn.sender.clone(),
            },
        ));
        Ok(Conn::Http2(conn))
    };
    match tokio::time::timeout(limits.tls_timeout, handshake).await {
        Ok(result) => result,
        Err(_) => Err(timed_out(target, Phase::Tls, limits.tls_timeout)),
    }
}

async fn h1_handshake<T>(
    io: T,
    target: &Target,
    limits: &NativeLimits,
) -> Result<http1::SendRequest<Full<Bytes>>, FetchError>
where
    T: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (sender, connection) = http1::Builder::new()
        .max_headers(limits.max_headers)
        .max_header_size(limits.max_header_bytes)
        .handshake(TokioIo::new(io))
        .await
        .map_err(|e| failed(target, "the HTTP/1.1 handshake failed", &e))?;
    tokio::spawn(async move {
        // The connection ends with its request; an error here surfaces on the response.
        let _ = connection.await;
    });
    Ok(sender)
}

#[cfg(test)]
thread_local! {
    /// Makes every TCP connect on this thread wait forever: the connect timeout's test.
    static STALL_CONNECT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Opens a TCP connection to the origin's host: an address as given; `localhost` as
/// `127.0.0.1`, then `[::1]` (never through DNS); a domain through the system resolver, its
/// addresses tried in order.
async fn tcp_connect(origin: &Origin) -> std::io::Result<TcpStream> {
    #[cfg(test)]
    if STALL_CONNECT.with(std::cell::Cell::get) {
        std::future::pending::<()>().await;
    }
    let port = origin.port;
    let addrs: Vec<SocketAddr> = match &origin.host {
        Host::V4(ip) => vec![SocketAddr::new(IpAddr::V4(*ip), port)],
        Host::V6(ip) => vec![SocketAddr::new(IpAddr::V6(*ip), port)],
        Host::Domain(d) if d == "localhost" => vec![
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port),
        ],
        Host::Domain(d) => tokio::net::lookup_host((d.as_str(), port)).await?.collect(),
    };
    let mut last = None;
    for addr in addrs {
        match TcpStream::connect(addr).await {
            Ok(stream) => return Ok(stream),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "the host has no addresses")
    }))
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
    FetchError(format!("`{url}`: timed out {phase} (after {after:?})"))
}

/// A request that failed after it was handed to hyper.
fn request_failed(url: &Target, limits: &NativeLimits, e: &hyper::Error) -> FetchError {
    // `hyper::Error::is_parse_too_large` exists only with hyper's `server` feature, which
    // this crate does not need; its message is stable ("message head is too large").
    if e.is_parse() && e.to_string().contains("too large") {
        return FetchError(format!(
            "`{url}`: the response head is larger than {} bytes or has more than {} header \
             fields",
            limits.max_header_bytes, limits.max_headers
        ));
    }
    failed(url, "the request failed", e)
}

/// `what` with the error and its sources.
fn failed(url: &Target, what: &str, e: &dyn std::error::Error) -> FetchError {
    let mut message = format!("`{url}`: {what}: {e}");
    let mut source = e.source();
    while let Some(s) = source {
        message.push_str(": ");
        message.push_str(&s.to_string());
        source = s.source();
    }
    FetchError(message)
}

// --- The body -------------------------------------------------------------------------------

/// A response body under the body bound and the idle timeout.
struct LimitedBody {
    state: BodyState,
    url: String,
    max_bytes: u64,
    idle_timeout: Duration,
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
    fn fail(&mut self, message: String) -> Poll<Option<Result<Vec<u8>, FetchError>>> {
        self.state = BodyState::Done;
        Poll::Ready(Some(Err(FetchError(message))))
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
            match Pin::new(incoming).poll_frame(cx) {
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
                        return this.fail(message);
                    }
                    if !data.is_empty() {
                        return Poll::Ready(Some(Ok(data.to_vec())));
                    }
                }
                Poll::Ready(Some(Err(e))) => {
                    let message = format!("`{}`: the response body failed: {e}", this.url);
                    return this.fail(message);
                }
                Poll::Ready(None) => {
                    this.state = BodyState::Done;
                    return Poll::Ready(None);
                }
                Poll::Pending => {
                    if idle.as_mut().poll(cx).is_ready() {
                        let message = timed_out(&this.url, Phase::Body, this.idle_timeout).0;
                        return this.fail(message);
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
        Target::parse(url).map(|t| t.to_string()).map_err(|e| e.0)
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
        let join = |l: &str| base.join(l).map(|t| t.to_string()).map_err(|e| e.0);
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
            };
            let err = tokio::time::timeout(Duration::from_secs(3600), fetcher.fetch(request))
                .await
                .expect("the connect timeout never fired")
                .unwrap_err();
            assert!(err.0.contains("timed out connecting (after 3s)"), "{err}");
            assert!(err.0.contains(url), "{err}");
        }
        STALL_CONNECT.with(|s| s.set(false));
    }
}
