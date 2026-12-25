//! The native fetcher against local servers: TLS with a test CA made at run time, HTTP/2 when
//! the server offers it and HTTP/1.1 when not, one HTTP/2 connection per origin and a broken one
//! dropped, untrusted certificates refused, plain HTTP to loopback only, the body and head
//! bounds, redirects, cookies at every hop, each timeout in virtual time, hostile URLs, and what
//! kind of failure each of them is.

use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::Full;
use hyper::body::Incoming;
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rweb_protocol::cookie::SiteContext;
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::native::{NativeConfig, NativeFetcher, NativeLimits, TrustRoots};
use rweb_runtime::transport::{
    Body, Credentials, FetchError, FetchErrorKind, Fetcher, Method, NotConnected, Request,
    Response, next_chunk,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, Semaphore, oneshot};

// --- Certificates ---------------------------------------------------------------------------

/// A CA and a server certificate for `localhost` and `127.0.0.1` it signed, all DER.
struct Pki {
    ca: Vec<u8>,
    cert: Vec<u8>,
    key: Vec<u8>,
}

fn pki() -> Pki {
    pki_for(&["localhost", "127.0.0.1"])
}

/// The same, with a server certificate for `names`.
fn pki_for(names: &[&str]) -> Pki {
    use rcgen::{
        BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer,
        KeyPair, KeyUsagePurpose,
    };
    let ca_key = KeyPair::generate().unwrap();
    let mut ca = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca.distinguished_name
        .push(DnType::CommonName, "rweb test CA");
    ca.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    let ca_cert = ca.self_signed(&ca_key).unwrap();
    let issuer = Issuer::new(ca, ca_key);
    let key = KeyPair::generate().unwrap();
    let names: Vec<String> = names.iter().map(|&n| n.to_owned()).collect();
    let mut params = CertificateParams::new(names).unwrap();
    params
        .distinguished_name
        .push(DnType::CommonName, "localhost");
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let cert = params.signed_by(&key, &issuer).unwrap();
    Pki {
        ca: ca_cert.der().to_vec(),
        cert: cert.der().to_vec(),
        key: key.serialize_der(),
    }
}

fn server_tls(pki: &Pki, alpn: &[&[u8]]) -> Arc<rustls::ServerConfig> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(pki.cert.clone())],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(pki.key.clone())),
        )
        .unwrap();
    config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
    Arc::new(config)
}

/// A fetcher that trusts only `pki`'s CA.
fn trusting(pki: &Pki, limits: NativeLimits) -> NativeFetcher {
    NativeFetcher::new(
        NativeConfig::default()
            .with_limits(limits)
            .with_roots(TrustRoots::Only(vec![pki.ca.clone()])),
    )
}

// --- Servers --------------------------------------------------------------------------------

type Handler = Arc<dyn Fn(&hyper::Request<Incoming>) -> hyper::Response<Full<Bytes>> + Send + Sync>;

/// Echoes the HTTP version the server negotiated in `x-http-version` and the path in the body.
fn echo() -> Handler {
    Arc::new(|req| {
        hyper::Response::builder()
            .header("x-http-version", format!("{:?}", req.version()))
            .body(Full::new(Bytes::from(req.uri().path().to_owned())))
            .unwrap()
    })
}

struct Served {
    addr: SocketAddr,
    accepts: Arc<AtomicUsize>,
    /// One permit for each connection an [`https_server`] is done with.
    ended: Arc<tokio::sync::Semaphore>,
}

impl Served {
    fn port(&self) -> u16 {
        self.addr.port()
    }

    fn accepts(&self) -> usize {
        self.accepts.load(Ordering::SeqCst)
    }

    /// Waits until the server is done with one more connection (an [`https_server`] only).
    async fn connection_ended(&self) {
        self.ended.acquire().await.unwrap().forget();
    }
}

/// How an HTTPS test server treats its HTTP/2 connections.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Serves every request.
    Normal,
    /// Answers one request, then shuts the connection down gracefully (`GOAWAY`).
    GoAwayAfterOne,
    /// Answers the first request; at the second, drops the connection without answering.
    DropAtSecond,
}

/// An HTTPS server on an ephemeral loopback port: HTTP/2 when the client and `tls` agree on
/// `h2`, else HTTP/1.1.
async fn https_server(tls: Arc<rustls::ServerConfig>, handler: Handler, mode: Mode) -> Served {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let accepts = Arc::new(AtomicUsize::new(0));
    let counter = accepts.clone();
    let ended = Arc::new(tokio::sync::Semaphore::new(0));
    let end = ended.clone();
    let acceptor = tokio_rustls::TlsAcceptor::from(tls);
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            counter.fetch_add(1, Ordering::SeqCst);
            let acceptor = acceptor.clone();
            let handler = handler.clone();
            let end = end.clone();
            let connection = async move {
                let Ok(tls) = acceptor.accept(tcp).await else {
                    return;
                };
                // Fired at each request after the first answer is made.
                let event = Arc::new(tokio::sync::Notify::new());
                let signal = event.clone();
                let requests = Arc::new(AtomicUsize::new(0));
                let service = hyper::service::service_fn(move |req| {
                    let n = requests.fetch_add(1, Ordering::SeqCst) + 1;
                    let response = handler(&req);
                    let hold = mode == Mode::DropAtSecond && n == 2;
                    if mode == Mode::GoAwayAfterOne || hold {
                        signal.notify_one();
                    }
                    async move {
                        if hold {
                            std::future::pending::<()>().await;
                        }
                        Ok::<_, Infallible>(response)
                    }
                });
                if tls.get_ref().1.alpn_protocol() == Some(b"h2") {
                    let conn = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                        .serve_connection(TokioIo::new(tls), service);
                    let mut conn = std::pin::pin!(conn);
                    if mode != Mode::Normal {
                        tokio::select! {
                            _ = conn.as_mut() => return,
                            _ = event.notified() => {}
                        }
                        if mode == Mode::DropAtSecond {
                            // The connection (and its socket) is dropped mid-request.
                            return;
                        }
                        conn.as_mut().graceful_shutdown();
                    }
                    let _ = conn.await;
                } else {
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(tls), service)
                        .await;
                }
            };
            tokio::spawn(async move {
                connection.await;
                end.add_permits(1);
            });
        }
    });
    Served {
        addr,
        accepts,
        ended,
    }
}

/// A request as a raw HTTP/1.1 server sees it.
struct Seen {
    method: String,
    path: String,
}

/// Reads a request head and its `content-length` body.
async fn read_request(tcp: &mut TcpStream) -> Option<Seen> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        let n = tcp.read(&mut chunk).await.ok()?;
        if n == 0 || buf.len() > 65536 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..end]).into_owned();
    let mut words = head.split_whitespace();
    let method = words.next()?.to_owned();
    let path = words.next()?.to_owned();
    let length: usize = head
        .lines()
        .find_map(|l| {
            let (n, v) = l.split_once(':')?;
            n.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse().ok())?
        })
        .unwrap_or(0);
    let mut have = buf.len() - end;
    while have < length {
        let n = tcp.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        have += n;
    }
    Some(Seen { method, path })
}

fn http_response(status: u16, headers: &[(&str, String)], body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {status} X\r\nconnection: close\r\ncontent-length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str("\r\n");
    let mut out = out.into_bytes();
    out.extend_from_slice(body);
    out
}

/// A plain HTTP/1.1 server on an ephemeral loopback port: one request per connection, answered
/// with the bytes `respond(method, path, port)` returns.
async fn raw_server<F>(respond: F) -> Served
where
    F: Fn(&str, &str, u16) -> Vec<u8> + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let accepts = Arc::new(AtomicUsize::new(0));
    let counter = accepts.clone();
    let respond = Arc::new(respond);
    tokio::spawn(async move {
        while let Ok((mut tcp, _)) = listener.accept().await {
            counter.fetch_add(1, Ordering::SeqCst);
            let respond = respond.clone();
            tokio::spawn(async move {
                let Some(seen) = read_request(&mut tcp).await else {
                    return;
                };
                let bytes = respond(&seen.method, &seen.path, addr.port());
                let _ = tcp.write_all(&bytes).await;
                let _ = tcp.shutdown().await;
            });
        }
    });
    Served {
        addr,
        accepts,
        ended: Arc::new(tokio::sync::Semaphore::new(0)),
    }
}

/// What a stalled server does before it stops answering.
#[derive(Clone, Copy)]
enum Stall {
    /// Reads the first bytes (a TLS `ClientHello`), then nothing.
    ClientHello,
    /// Reads the request head, then nothing.
    RequestHead,
    /// Reads the request head, sends a head promising 100 bytes and 5 of them, then nothing.
    PartialBody,
}

/// A server that stalls as `stall` says, holding the connection open; the receiver fires once
/// it has reached the stall.
async fn stalled_server(stall: Stall) -> (SocketAddr, oneshot::Receiver<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (reached, rx) = oneshot::channel();
    tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.unwrap();
        match stall {
            Stall::ClientHello => {
                let mut b = [0u8; 1];
                tcp.read_exact(&mut b).await.unwrap();
            }
            Stall::RequestHead => {
                read_request(&mut tcp).await.unwrap();
            }
            Stall::PartialBody => {
                read_request(&mut tcp).await.unwrap();
                tcp.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\nfirst")
                    .await
                    .unwrap();
            }
        }
        let _ = reached.send(());
        // Hold the connection without answering.
        std::future::pending::<()>().await;
        drop(tcp);
    });
    (addr, rx)
}

// --- Helpers --------------------------------------------------------------------------------

fn get(url: impl Into<String>) -> Request {
    Request {
        method: Method::Get,
        url: url.into(),
        headers: vec![("accept".into(), "*/*".into())],
        body: Vec::new(),
        credentials: Credentials::Include(SiteContext::SameSite),
        idempotent: false,
    }
}

async fn read_all(body: &mut Body) -> Result<Vec<u8>, FetchError> {
    let mut out = Vec::new();
    while let Some(chunk) = next_chunk(body).await {
        out.extend_from_slice(&chunk?);
    }
    Ok(out)
}

async fn text(response: &mut Response) -> String {
    String::from_utf8(read_all(&mut response.body).await.unwrap()).unwrap()
}

/// Drives `fut` in real time until `reached` fires (a stalled server got where it stalls), then
/// pauses the clock and lets the fetcher's own timer end it. Both waits are bounded: a
/// regression fails with a message rather than hanging.
async fn in_virtual_time<T>(
    fut: impl Future<Output = Result<T, FetchError>>,
    reached: oneshot::Receiver<()>,
) -> FetchError {
    let mut fut = std::pin::pin!(fut);
    tokio::select! {
        _ = &mut fut => panic!("the fetch ended before the server stalled"),
        r = tokio::time::timeout(Duration::from_secs(60), reached) => {
            r.expect("the fetch never reached the stalled server").unwrap();
        }
    }
    tokio::time::pause();
    match tokio::time::timeout(Duration::from_secs(3600), fut).await {
        Ok(Err(e)) => e,
        Ok(Ok(_)) => panic!("the fetch succeeded against a stalled server"),
        Err(_) => panic!("no timeout fired within an hour of virtual time"),
    }
}

// --- TLS and HTTP versions ------------------------------------------------------------------

#[tokio::test]
async fn https_speaks_http2_when_offered_and_keeps_one_connection_per_origin() {
    let pki = pki();
    let server = https_server(
        server_tls(&pki, &[b"h2", b"http/1.1"]),
        echo(),
        Mode::Normal,
    )
    .await;
    let fetcher = trusting(&pki, NativeLimits::DEFAULT);
    for (host, path) in [
        ("localhost", "/a"),
        ("127.0.0.1", "/b"),
        ("localhost", "/c"),
        ("127.0.0.1", "/d"),
    ] {
        let mut r = fetcher
            .fetch(get(format!("https://{host}:{}{path}", server.port())))
            .await
            .unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.header("x-http-version"), Some("HTTP/2.0"));
        assert_eq!(text(&mut r).await, path);
    }
    // `localhost` and `127.0.0.1` are two origins: one connection each, each reused.
    assert_eq!(server.accepts(), 2);

    // Requests in flight together share the connection too (it multiplexes).
    let clone = fetcher.clone();
    let url = format!("https://localhost:{}/e", server.port());
    let (a, b) = tokio::join!(clone.fetch(get(&url)), fetcher.fetch(get(&url)));
    assert_eq!(a.unwrap().status, 200);
    assert_eq!(b.unwrap().status, 200);
    assert_eq!(server.accepts(), 2);

    // A request that cannot be sent leaves the pooled connection as it was.
    let mut bad = get(&url);
    bad.headers.push(("x-bad".into(), "a\r\nb".into()));
    let err = fetcher.fetch(bad).await.unwrap_err();
    assert!(err.to_string().contains("malformed"), "{err}");
    assert_eq!(fetcher.fetch(get(&url)).await.unwrap().status, 200);
    assert_eq!(server.accepts(), 2);

    // A POST carries its body and headers.
    let handler: Handler = Arc::new(|req| {
        hyper::Response::builder()
            .header(
                "x-seen",
                format!(
                    "{} {} {}",
                    req.method(),
                    req.headers()["x-custom"].to_str().unwrap(),
                    req.headers()["content-length"].to_str().unwrap()
                ),
            )
            .body(Full::new(Bytes::new()))
            .unwrap()
    });
    let server = https_server(server_tls(&pki, &[b"h2"]), handler, Mode::Normal).await;
    let r = fetcher
        .fetch(Request {
            method: Method::Post,
            url: format!("https://localhost:{}/rpc", server.port()),
            headers: vec![
                ("x-custom".into(), "yes".into()),
                // Set by the fetcher, or forbidden in HTTP/2: dropped.
                ("connection".into(), "keep-alive".into()),
                ("content-length".into(), "999".into()),
                ("host".into(), "elsewhere.example".into()),
            ],
            body: b"hello".to_vec(),
            credentials: Credentials::Include(SiteContext::SameSite),
            idempotent: false,
        })
        .await
        .unwrap();
    assert_eq!(r.header("x-seen"), Some("POST yes 5"));
}

#[tokio::test]
async fn https_speaks_http1_when_the_server_offers_only_http1() {
    let pki = pki();
    let fetcher = trusting(&pki, NativeLimits::DEFAULT);
    for alpn in [&[b"http/1.1".as_slice()][..], &[]] {
        let server = https_server(server_tls(&pki, alpn), echo(), Mode::Normal).await;
        for path in ["/one", "/two"] {
            let mut r = fetcher
                .fetch(get(format!("https://localhost:{}{path}", server.port())))
                .await
                .unwrap();
            assert_eq!(r.header("x-http-version"), Some("HTTP/1.1"));
            assert_eq!(text(&mut r).await, path);
        }
        // The HTTP/1.1 connection is kept and reused.
        assert_eq!(server.accepts(), 1);
    }
}

#[tokio::test]
async fn a_closed_pooled_connection_is_dropped_and_never_reused() {
    let pki = pki();
    // Each connection answers one request, then sends GOAWAY and closes.
    let server = https_server(server_tls(&pki, &[b"h2"]), echo(), Mode::GoAwayAfterOne).await;
    let fetcher = trusting(&pki, NativeLimits::DEFAULT);
    for path in ["/1", "/2", "/3"] {
        let mut r = fetcher
            .fetch(get(format!("https://localhost:{}{path}", server.port())))
            .await
            .unwrap();
        assert_eq!(text(&mut r).await, path);
        // A graceful shutdown still serves a request that reaches the server before the
        // client has read the GOAWAY, so the next one waits for the connection to be closed.
        server.connection_ended().await;
    }
    assert_eq!(server.accepts(), 3);
}

#[tokio::test]
async fn a_get_that_breaks_a_pooled_connection_is_sent_again_and_a_post_is_not() {
    let pki = pki();
    // Each connection answers its first request and dies at its second.
    let server = https_server(server_tls(&pki, &[b"h2"]), echo(), Mode::DropAtSecond).await;
    let fetcher = trusting(&pki, NativeLimits::DEFAULT);
    let url = |path: &str| format!("https://localhost:{}{path}", server.port());
    let mut r = fetcher.fetch(get(url("/1"))).await.unwrap();
    assert_eq!(text(&mut r).await, "/1");
    // Sent on the pooled connection, which dies: sent again on a new one.
    let mut r = fetcher.fetch(get(url("/2"))).await.unwrap();
    assert_eq!(text(&mut r).await, "/2");
    assert_eq!(server.accepts(), 2);
    // The new connection is pooled; a POST that it dies on is not sent again.
    let err = fetcher
        .fetch(Request {
            method: Method::Post,
            url: url("/3"),
            headers: Vec::new(),
            body: b"once".to_vec(),
            credentials: Credentials::Include(SiteContext::SameSite),
            idempotent: false,
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("the request failed"), "{err}");
    assert_eq!(server.accepts(), 2);
    // The dead connection left the pool: the next request opens a new one.
    let mut r = fetcher.fetch(get(url("/4"))).await.unwrap();
    assert_eq!(text(&mut r).await, "/4");
    assert_eq!(server.accepts(), 3);
}

#[tokio::test]
async fn an_untrusted_certificate_is_refused() {
    let pki = pki();
    let server = https_server(server_tls(&pki, &[b"h2"]), echo(), Mode::Normal).await;
    let url = format!("https://localhost:{}/", server.port());
    // The OS trust store does not have the test CA; another CA is not this one.
    for fetcher in [
        NativeFetcher::default(),
        trusting(&self::pki(), NativeLimits::DEFAULT),
    ] {
        let err = fetcher.fetch(get(&url)).await.unwrap_err();
        assert_eq!(err.kind(), FetchErrorKind::Certificate);
        assert!(
            err.to_string().contains("the TLS handshake failed"),
            "{err}"
        );
        assert!(err.to_string().contains("certificate"), "{err}");
        assert!(err.to_string().contains(&url), "{err}");
    }
    // A root that is not a certificate is an error on every https request, not a panic.
    let fetcher = NativeFetcher::new(
        NativeConfig::default().with_roots(TrustRoots::Only(vec![b"not DER".to_vec()])),
    );
    let err = fetcher.fetch(get(&url)).await.unwrap_err();
    assert_eq!(err.kind(), FetchErrorKind::Other);
    assert!(err.to_string().contains("TLS is not available"), "{err}");
}

#[tokio::test]
async fn nothing_of_a_request_reaches_who_does_not_prove_to_be_the_host() {
    let (ours, theirs, elsewhere) = (pki(), pki(), pki_for(&["elsewhere.test"]));
    for version in [&rustls::version::TLS13, &rustls::version::TLS12] {
        for alpn in [&[b"h2".as_slice()][..], &[b"http/1.1".as_slice()][..]] {
            // One is signed by nobody the fetcher trusts; the other is for another name.
            for (server, trusted) in [(&theirs, &ours), (&elsewhere, &elsewhere)] {
                let server = LogServer::start(only(server, alpn, version)).await;
                let jar = CookieJar::default();
                let from = rweb_protocol::cookie::CookieUrl::parse(&server.url("/")).unwrap();
                jar.store(&from, "sid=secret").unwrap();
                let fetcher = trusting(trusted, NativeLimits::DEFAULT).with_cookies(jar);
                let err = fetcher.fetch(get(server.url("/a"))).await.unwrap_err();
                assert_eq!(err.kind(), FetchErrorKind::Certificate, "{err}");
                // The connection ended, so this is all that was sent on it, and it was the only one.
                server.ended(1).await;
                let log = server.log();
                assert_eq!(log.len(), 1);
                assert_eq!((log[0].handshake, &log[0].inside[..]), (None, &b""[..]));
                assert_eq!(fetcher.pool(), Default::default());
            }
        }
    }
}

// --- What kind of failure it is -------------------------------------------------------------

#[tokio::test]
async fn an_address_that_nothing_listens_at_refuses() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let fetcher = NativeFetcher::default();
    // `localhost` is two addresses, and this computer may have no way to the second.
    for url in ["http://127.0.0.1", "http://localhost", "https://localhost"] {
        let err = fetcher
            .fetch(get(format!("{url}:{port}/")))
            .await
            .unwrap_err();
        assert_eq!(err.kind(), FetchErrorKind::Refused, "{err}");
        assert!(err.to_string().contains("could not connect"), "{err}");
    }
}

#[tokio::test]
async fn a_name_without_an_address_is_unknown() {
    // No name ends in `.invalid`. However long the resolver takes to say so, or to give up on it, the
    // fetcher waits.
    let limits = NativeLimits::DEFAULT.with_connect_timeout(DAY);
    let fetcher = NativeFetcher::new(NativeConfig::default().with_limits(limits));
    let err = fetcher.fetch(get("https://nobody.invalid/")).await;
    let err = err.unwrap_err();
    assert_eq!(err.kind(), FetchErrorKind::NameUnknown, "{err}");
    assert!(err.to_string().contains("could not connect"), "{err}");
}

#[tokio::test]
async fn an_answer_that_cannot_be_read_is_told_from_a_connection_that_broke() {
    let server = raw_server(|_, path, _| match path {
        "/no-http" => b"220 mail ready\r\n\r\n".to_vec(),
        "/half-a-head" => b"HTTP/1.1 200 OK\r\ncontent-le".to_vec(),
        "/half-a-body" => b"HTTP/1.1 200 OK\r\ncontent-length: 10\r\n\r\nhalf".to_vec(),
        "/no-chunks" => b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\nmail\r\n".to_vec(),
        _ => Vec::new(),
    })
    .await;
    let pki = pki();
    let fetcher = trusting(&pki, NativeLimits::DEFAULT);
    for (path, kind) in [
        ("/no-http", FetchErrorKind::Unreadable),
        ("/no-chunks", FetchErrorKind::Unreadable),
        ("/nothing", FetchErrorKind::Other),
        ("/half-a-head", FetchErrorKind::Other),
        ("/half-a-body", FetchErrorKind::Other),
    ] {
        let url = format!("http://127.0.0.1:{}{path}", server.port());
        let err = match fetcher.fetch(get(url)).await {
            Err(e) => e,
            Ok(mut r) => read_all(&mut r.body).await.unwrap_err(),
        };
        assert_eq!(err.kind(), kind, "{err}");
    }

    // A server that speaks plain HTTP where TLS is asked for.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.unwrap();
        let mut hello = [0; 1];
        tcp.read_exact(&mut hello).await.unwrap();
        tcp.write_all(&http_response(400, &[], b"")).await.unwrap();
        // It goes on until the client had enough.
        let _ = tcp.read_to_end(&mut Vec::new()).await;
    });
    let url = format!("https://localhost:{port}/");
    let err = fetcher.fetch(get(url)).await.unwrap_err();
    assert_eq!(err.kind(), FetchErrorKind::Unreadable, "{err}");
}

#[tokio::test]
async fn an_extra_root_is_trusted_alongside_the_os_store() {
    let pki = pki();
    let server = https_server(server_tls(&pki, &[b"h2"]), echo(), Mode::Normal).await;
    let fetcher = NativeFetcher::new(
        NativeConfig::default().with_roots(TrustRoots::PlatformAnd(vec![pki.ca.clone()])),
    );
    let r = fetcher
        .fetch(get(format!("https://localhost:{}/", server.port())))
        .await
        .unwrap();
    assert_eq!(r.header("x-http-version"), Some("HTTP/2.0"));
}

// --- Kept connections -----------------------------------------------------------------------

/// What a keep-alive test server does with one request.
enum Reply {
    /// Answers it and keeps the connection open.
    Answer(Vec<u8>),
    /// Closes the connection without answering.
    Close,
    /// Sends these bytes (part of an answer), then closes the connection.
    Partial(Vec<u8>),
}

/// An HTTP/1.1 answer that keeps the connection open.
fn kept_answer(body: &str) -> Reply {
    Reply::Answer(
        format!(
            "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes(),
    )
}

/// A plain HTTP/1.1 keep-alive server on an ephemeral loopback port, answering each request as
/// `reply(connection, request, seen)` says (both counted from 0), and logging what it saw.
struct KeptServer {
    served: Served,
    /// Each request seen: its connection, method and path.
    seen: Arc<std::sync::Mutex<Vec<(usize, String, String)>>>,
    /// Fires each time the server sees a connection end (the client closed it, or the server
    /// did as told).
    ended: Arc<tokio::sync::Semaphore>,
}

impl KeptServer {
    fn url(&self, host: &str, path: &str) -> String {
        format!("http://{host}:{}{path}", self.served.port())
    }

    fn accepts(&self) -> usize {
        self.served.accepts()
    }

    fn seen(&self) -> Vec<(usize, String, String)> {
        self.seen.lock().unwrap().clone()
    }

    /// Waits (bounded, so a regression fails rather than hangs) until `n` connections ended.
    async fn ended(&self, n: u32) {
        let wait = self.ended.acquire_many(n);
        let permit = tokio::time::timeout(Duration::from_secs(60), wait)
            .await
            .expect("the connections never ended")
            .unwrap();
        permit.forget();
    }
}

async fn kept_server<F>(reply: F) -> KeptServer
where
    F: Fn(usize, usize, &Seen) -> Reply + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let accepts = Arc::new(AtomicUsize::new(0));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let ended = Arc::new(tokio::sync::Semaphore::new(0));
    let (counter, log, end) = (accepts.clone(), seen.clone(), ended.clone());
    let reply = Arc::new(reply);
    tokio::spawn(async move {
        while let Ok((mut tcp, _)) = listener.accept().await {
            let connection = counter.fetch_add(1, Ordering::SeqCst);
            let (reply, log, end) = (reply.clone(), log.clone(), end.clone());
            tokio::spawn(async move {
                let mut request = 0;
                while let Some(s) = read_request(&mut tcp).await {
                    log.lock()
                        .unwrap()
                        .push((connection, s.method.clone(), s.path.clone()));
                    match reply(connection, request, &s) {
                        Reply::Answer(bytes) => {
                            if tcp.write_all(&bytes).await.is_err() {
                                break;
                            }
                        }
                        Reply::Close => break,
                        Reply::Partial(bytes) => {
                            let _ = tcp.write_all(&bytes).await;
                            break;
                        }
                    }
                    request += 1;
                }
                drop(tcp);
                end.add_permits(1);
            });
        }
    });
    KeptServer {
        served: Served {
            addr,
            accepts,
            ended: Arc::new(tokio::sync::Semaphore::new(0)),
        },
        seen,
        ended,
    }
}

fn post(url: impl Into<String>) -> Request {
    Request {
        method: Method::Post,
        url: url.into(),
        headers: Vec::new(),
        body: b"args".to_vec(),
        credentials: Credentials::Include(SiteContext::SameSite),
        idempotent: false,
    }
}

/// A fetcher whose kept connections never expire during a test.
fn keeping(limits: NativeLimits) -> NativeFetcher {
    NativeFetcher::new(
        NativeConfig::default().with_limits(limits.with_idle_timeout(Duration::from_secs(86_400))),
    )
}

#[tokio::test]
async fn http1_connections_are_kept_and_reused_by_every_kind_of_request() {
    let server = kept_server(|_, _, s| kept_answer(&s.path)).await;
    let fetcher = keeping(NativeLimits::DEFAULT);
    let mut first = fetcher
        .fetch(get(server.url("127.0.0.1", "/a")))
        .await
        .unwrap();
    assert_eq!(first.reused, Some(false));
    assert_eq!(text(&mut first).await, "/a");
    assert_eq!(fetcher.pool().idle, 1);

    // A page's frame-only answer, a guest module and a server function call: all on the
    // connection the first request opened.
    let mut frame = get(server.url("127.0.0.1", "/orders/2"));
    frame.headers.push(("x-rweb-mode".into(), "frame".into()));
    frame.credentials = Credentials::Navigation(SiteContext::SameSite);
    let mut call = post(server.url("127.0.0.1", "/_rweb/rpc/get_order"));
    call.idempotent = true;
    for request in [frame, get(server.url("127.0.0.1", "/_rweb/guest/ab")), call] {
        let mut r = fetcher.fetch(request).await.unwrap();
        assert_eq!(r.reused, Some(true));
        read_all(&mut r.body).await.unwrap();
    }
    assert_eq!(server.accepts(), 1);
    assert_eq!(server.seen().len(), 4);
    assert!(server.seen().iter().all(|(c, _, _)| *c == 0));

    // Over TLS too, when the server offers only HTTP/1.1.
    let pki = pki();
    let tls = https_server(server_tls(&pki, &[b"http/1.1"]), echo(), Mode::Normal).await;
    let fetcher = trusting(&pki, NativeLimits::DEFAULT);
    for (path, reused) in [("/one", false), ("/two", true)] {
        let mut r = fetcher
            .fetch(get(format!("https://localhost:{}{path}", tls.port())))
            .await
            .unwrap();
        assert_eq!(r.header("x-http-version"), Some("HTTP/1.1"));
        assert_eq!(r.reused, Some(reused));
        assert_eq!(text(&mut r).await, path);
    }
    assert_eq!(tls.accepts(), 1);
}

#[tokio::test]
async fn a_connection_is_free_again_once_the_last_byte_of_its_answer_is_read() {
    let server = kept_server(|_, _, s| kept_answer(&s.path)).await;
    let fetcher = keeping(NativeLimits::DEFAULT);
    let mut first = fetcher
        .fetch(get(server.url("127.0.0.1", "/a")))
        .await
        .unwrap();
    // The answer said how long it is, so whoever has its last byte has all of it: they need
    // not ask the body for more, and may keep it.
    let mut read = Vec::new();
    while read.len() < "/a".len() {
        let chunk = next_chunk(&mut first.body).await;
        read.extend(chunk.expect("more of the answer").unwrap());
    }
    assert_eq!(read, b"/a");
    assert_eq!(fetcher.pool().idle, 1);

    let mut second = fetcher
        .fetch(get(server.url("127.0.0.1", "/b")))
        .await
        .unwrap();
    assert_eq!(second.reused, Some(true));
    assert_eq!(text(&mut second).await, "/b");
    assert_eq!(server.accepts(), 1);
    // The first body's own end, reached late, takes nothing from the connection it was on.
    assert_eq!(read_all(&mut first.body).await.unwrap(), b"");
    assert_eq!(fetcher.pool().idle, 1);
}

#[tokio::test]
async fn no_connection_crosses_origins_or_carries_a_request_without_credentials() {
    let server = kept_server(|_, _, s| kept_answer(&s.path)).await;
    let other = kept_server(|_, _, s| kept_answer(&s.path)).await;
    let fetcher = keeping(NativeLimits::DEFAULT);
    let fetch = |request: Request| {
        let fetcher = fetcher.clone();
        async move {
            let mut r = fetcher.fetch(request).await.unwrap();
            read_all(&mut r.body).await.unwrap();
            r.reused
        }
    };
    assert_eq!(fetch(get(server.url("127.0.0.1", "/a"))).await, Some(false));
    // Another port, and another name for the same address, are other origins.
    assert_eq!(fetch(get(other.url("127.0.0.1", "/b"))).await, Some(false));
    assert_eq!(fetch(get(server.url("localhost", "/c"))).await, Some(false));
    assert_eq!(server.accepts(), 2);
    assert_eq!(other.accepts(), 1);

    // A request without credentials (a page's fetch of another origin) gets a connection of
    // its own, which is not kept: the next one opens another.
    let mut omit = get(server.url("127.0.0.1", "/d"));
    omit.credentials = Credentials::Omit;
    assert_eq!(fetch(omit.clone()).await, Some(false));
    assert_eq!(fetch(omit).await, Some(false));
    assert_eq!(server.accepts(), 4);
    // Both of them closed; the kept ones are still there and still reused.
    server.ended(2).await;
    assert_eq!(fetch(get(server.url("127.0.0.1", "/e"))).await, Some(true));
    assert_eq!(server.accepts(), 4);
    assert_eq!(fetcher.pool().idle, 3);
}

#[tokio::test]
async fn the_pool_bounds_hold_per_origin_and_in_all() {
    let server = kept_server(|_, _, s| kept_answer(&s.path)).await;
    let other = kept_server(|_, _, s| kept_answer(&s.path)).await;
    let limits = NativeLimits::DEFAULT
        .with_max_connections_per_origin(1)
        .with_max_connections(1);
    let fetcher = keeping(limits);
    // Two answers open at once: the second request finds the one kept connection in use and
    // gets one that is not kept.
    let mut a = fetcher
        .fetch(get(server.url("127.0.0.1", "/a")))
        .await
        .unwrap();
    let mut b = fetcher
        .fetch(get(server.url("127.0.0.1", "/b")))
        .await
        .unwrap();
    assert_eq!(server.accepts(), 2);
    assert_eq!(fetcher.pool().in_use, 1);
    read_all(&mut a.body).await.unwrap();
    read_all(&mut b.body).await.unwrap();
    server.ended(1).await;
    assert_eq!(fetcher.pool().idle, 1);
    let mut c = fetcher
        .fetch(get(server.url("127.0.0.1", "/c")))
        .await
        .unwrap();
    assert_eq!(c.reused, Some(true));
    read_all(&mut c.body).await.unwrap();

    // The total bound: the other origin's connection is not kept while this one is.
    for _ in 0..2 {
        let mut r = fetcher
            .fetch(get(other.url("127.0.0.1", "/x")))
            .await
            .unwrap();
        assert_eq!(r.reused, Some(false));
        read_all(&mut r.body).await.unwrap();
    }
    assert_eq!(other.accepts(), 2);
    assert_eq!(server.accepts(), 2);

    // No connection is kept at all with a bound of 0.
    let fetcher = keeping(NativeLimits::DEFAULT.with_max_connections_per_origin(0));
    for _ in 0..2 {
        let mut r = fetcher
            .fetch(get(other.url("127.0.0.1", "/y")))
            .await
            .unwrap();
        assert_eq!(r.reused, Some(false));
        read_all(&mut r.body).await.unwrap();
    }
    assert_eq!(other.accepts(), 4);
    assert_eq!(fetcher.pool(), Default::default());
}

#[tokio::test]
async fn a_kept_connection_closes_once_idle_past_the_idle_timeout() {
    let server = kept_server(|_, _, s| kept_answer(&s.path)).await;
    let limits = NativeLimits::DEFAULT.with_idle_timeout(Duration::from_millis(1));
    let fetcher = NativeFetcher::new(NativeConfig::default().with_limits(limits));
    let mut r = fetcher
        .fetch(get(server.url("127.0.0.1", "/a")))
        .await
        .unwrap();
    read_all(&mut r.body).await.unwrap();
    // The fetcher closes it: the server sees it end, and the pool no longer has it.
    server.ended(1).await;
    assert_eq!(fetcher.pool(), Default::default());
    let mut r = fetcher
        .fetch(get(server.url("127.0.0.1", "/b")))
        .await
        .unwrap();
    assert_eq!(r.reused, Some(false));
    read_all(&mut r.body).await.unwrap();
    assert_eq!(server.accepts(), 2);
}

#[tokio::test]
async fn an_answer_dropped_before_its_end_closes_its_connection() {
    let server = kept_server(|_, _, s| kept_answer(&s.path)).await;
    let fetcher = keeping(NativeLimits::DEFAULT);
    let r = fetcher
        .fetch(get(server.url("127.0.0.1", "/long")))
        .await
        .unwrap();
    drop(r);
    server.ended(1).await;
    assert_eq!(fetcher.pool(), Default::default());
}

#[tokio::test]
async fn a_kept_connection_closed_without_an_answer_is_retried_once_only_if_repeatable() {
    // Each connection answers its first request and closes at its second, unanswered: the
    // second request on a kept connection gets no byte back.
    let closing = || {
        kept_server(|_, n, s| {
            if n == 0 {
                kept_answer(&s.path)
            } else {
                Reply::Close
            }
        })
    };
    for (request, retried) in [
        (get as fn(String) -> Request, true),
        (post, false),
        (
            |url| {
                let mut call = post(url);
                call.idempotent = true;
                call
            },
            true,
        ),
    ] {
        let server = closing().await;
        let fetcher = keeping(NativeLimits::DEFAULT);
        let mut r = fetcher
            .fetch(get(server.url("127.0.0.1", "/a")))
            .await
            .unwrap();
        read_all(&mut r.body).await.unwrap();
        let outcome = fetcher.fetch(request(server.url("127.0.0.1", "/b"))).await;
        let to_b = server.seen().iter().filter(|(_, _, p)| p == "/b").count();
        if retried {
            let mut r = outcome.unwrap();
            assert_eq!(r.reused, Some(false));
            assert_eq!(text(&mut r).await, "/b");
            assert_eq!((server.accepts(), to_b), (2, 2));
        } else {
            let err = outcome.unwrap_err();
            assert!(err.to_string().contains("/b"), "{err}");
            assert_eq!((server.accepts(), to_b), (1, 1));
        }
    }
}

#[tokio::test]
async fn a_half_received_answer_is_never_retried() {
    for part in [
        &b"HTTP/1.1 200 OK\r\ncontent-le"[..],
        &b"HTTP/1.1 200 OK\r\ncontent-length: 10\r\n\r\nhalf"[..],
    ] {
        let server = kept_server(move |_, n, s| {
            if n == 0 {
                kept_answer(&s.path)
            } else {
                Reply::Partial(part.to_vec())
            }
        })
        .await;
        let fetcher = keeping(NativeLimits::DEFAULT);
        let mut r = fetcher
            .fetch(get(server.url("127.0.0.1", "/a")))
            .await
            .unwrap();
        read_all(&mut r.body).await.unwrap();
        let failed = match fetcher.fetch(get(server.url("127.0.0.1", "/b"))).await {
            Err(e) => e,
            Ok(mut r) => read_all(&mut r.body).await.unwrap_err(),
        };
        assert!(failed.to_string().contains("/b"), "{failed}");
        assert_eq!(server.accepts(), 1);
        assert_eq!(server.seen().len(), 2);
    }
}

// --- TLS sessions ---------------------------------------------------------------------------

/// What a [`LogServer`] recorded of one connection: the witness of what the fetcher sent.
#[derive(Clone, Debug, Default)]
struct Logged {
    /// Every byte the client sent, as it was on the wire.
    wire: Vec<u8>,
    /// Which handshake was made, once it was done.
    handshake: Option<rustls::HandshakeKind>,
    /// Every byte the client sent inside TLS, the handshake's own apart.
    inside: Vec<u8>,
    /// Each request's path.
    requests: Vec<String>,
}

impl Logged {
    /// The extensions the client's hello carried, by number.
    fn offered(&self) -> Vec<u16> {
        // The hello may be cut into several records.
        let mut hello = Vec::new();
        let mut rest = &self.wire[..];
        while let [22, _, _, a, b, tail @ ..] = rest {
            let n = usize::from(u16::from_be_bytes([*a, *b]));
            hello.extend_from_slice(&tail[..n]);
            rest = &tail[n..];
        }
        let short = |b: &[u8]| usize::from(u16::from_be_bytes([b[0], b[1]]));
        assert_eq!(hello[0], 1, "a client hello");
        // The message's header, the version and the random; then the session id, the cipher
        // suites and the compression methods.
        let mut at = 4 + 2 + 32;
        at += 1 + usize::from(hello[at]);
        at += 2 + short(&hello[at..]);
        at += 1 + usize::from(hello[at]);
        let end = at + 2 + short(&hello[at..]);
        at += 2;
        let mut out = Vec::new();
        while at < end {
            out.push(u16::from_be_bytes([hello[at], hello[at + 1]]));
            at += 4 + short(&hello[at + 2..]);
        }
        out
    }
}

/// The TLS extension that offers a session to resume (TLS 1.3).
const PRE_SHARED_KEY: u16 = 41;
/// The TLS extension that announces early data.
const EARLY_DATA: u16 = 42;

/// An IO whose reads are logged.
struct Tee<T> {
    io: T,
    log: Arc<std::sync::Mutex<Vec<Logged>>>,
    connection: usize,
    to: fn(&mut Logged) -> &mut Vec<u8>,
}

impl<T: AsyncRead + Unpin> AsyncRead for Tee<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let polled = Pin::new(&mut self.io).poll_read(cx, buf);
        let mut log = self.log.lock().unwrap();
        (self.to)(&mut log[self.connection]).extend_from_slice(&buf.filled()[before..]);
        drop(log);
        polled
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Tee<T> {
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
}

/// An HTTPS server on an ephemeral loopback port that logs, connection by connection, what it
/// was sent and which handshake it made, and answers each request with its path.
struct LogServer {
    addr: SocketAddr,
    log: Arc<std::sync::Mutex<Vec<Logged>>>,
    /// One permit for each connection accepted.
    accepted: Arc<Semaphore>,
    /// One permit for each connection the server is done with.
    ended: Arc<Semaphore>,
    /// Closes the open connections.
    close: Arc<Notify>,
}

impl LogServer {
    async fn start(tls: Arc<rustls::ServerConfig>) -> Self {
        Self::gated(tls, Arc::new(Semaphore::new(Semaphore::MAX_PERMITS))).await
    }

    /// The same, each handshake waiting for a permit of `gate` before the server answers it.
    async fn gated(tls: Arc<rustls::ServerConfig>, gate: Arc<Semaphore>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let log = Arc::new(std::sync::Mutex::new(Vec::<Logged>::new()));
        let accepted = Arc::new(Semaphore::new(0));
        let ended = Arc::new(Semaphore::new(0));
        let close = Arc::new(Notify::new());
        let server = Self {
            addr,
            log: log.clone(),
            accepted: accepted.clone(),
            ended: ended.clone(),
            close: close.clone(),
        };
        let acceptor = tokio_rustls::TlsAcceptor::from(tls);
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let connection = {
                    let mut log = log.lock().unwrap();
                    log.push(Logged::default());
                    log.len() - 1
                };
                accepted.add_permits(1);
                let (acceptor, log, gate, ended, close) = (
                    acceptor.clone(),
                    log.clone(),
                    gate.clone(),
                    ended.clone(),
                    close.clone(),
                );
                tokio::spawn(async move {
                    gate.acquire().await.unwrap().forget();
                    tokio::select! {
                        () = Self::serve(acceptor, tcp, log, connection) => {}
                        () = close.notified() => {}
                    }
                    ended.add_permits(1);
                });
            }
        });
        server
    }

    async fn serve(
        acceptor: tokio_rustls::TlsAcceptor,
        tcp: TcpStream,
        log: Arc<std::sync::Mutex<Vec<Logged>>>,
        connection: usize,
    ) {
        let tcp = Tee {
            io: tcp,
            log: log.clone(),
            connection,
            to: |l| &mut l.wire,
        };
        let Ok(tls) = acceptor.accept(tcp).await else {
            return;
        };
        log.lock().unwrap()[connection].handshake = tls.get_ref().1.handshake_kind();
        let h2 = tls.get_ref().1.alpn_protocol() == Some(b"h2");
        let io = TokioIo::new(Tee {
            io: tls,
            log: log.clone(),
            connection,
            to: |l| &mut l.inside,
        });
        let service = hyper::service::service_fn(move |req: hyper::Request<Incoming>| {
            let path = req.uri().path().to_owned();
            log.lock().unwrap()[connection].requests.push(path.clone());
            async move { Ok::<_, Infallible>(hyper::Response::new(Full::new(Bytes::from(path)))) }
        });
        if h2 {
            let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                .serve_connection(io, service)
                .await;
        } else {
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(io, service)
                .await;
        }
    }

    fn url(&self, path: &str) -> String {
        format!("https://localhost:{}{path}", self.addr.port())
    }

    fn log(&self) -> Vec<Logged> {
        self.log.lock().unwrap().clone()
    }

    /// Which handshake each connection made (`None`: none finished).
    fn handshakes(&self) -> Vec<Option<rustls::HandshakeKind>> {
        self.log().iter().map(|l| l.handshake).collect()
    }

    /// Waits (bounded) for `n` more connections to arrive.
    async fn accepted(&self, n: u32) {
        permits(&self.accepted, n, "no connection arrived").await;
    }

    /// Waits (bounded) until the server is done with `n` more connections.
    async fn ended(&self, n: u32) {
        permits(&self.ended, n, "the connections never ended").await;
    }
}

async fn permits(of: &Semaphore, n: u32, missing: &str) {
    tokio::time::timeout(Duration::from_secs(60), of.acquire_many(n))
        .await
        .expect(missing)
        .unwrap()
        .forget();
}

const FULL: Option<rustls::HandshakeKind> = Some(rustls::HandshakeKind::Full);
const RESUMED: Option<rustls::HandshakeKind> = Some(rustls::HandshakeKind::Resumed);

/// The limits of a fetcher that keeps no connection, so every request makes a handshake.
fn unpooled() -> NativeLimits {
    NativeLimits::DEFAULT.with_max_connections_per_origin(0)
}

/// A day: long past the time any test takes.
const DAY: Duration = Duration::from_secs(86_400);
/// An hour, likewise.
const HOUR: Duration = Duration::from_secs(3_600);

/// The limits of a fetcher whose waiting connections wait for a day of its clock.
fn lasting() -> NativeLimits {
    NativeLimits::DEFAULT.with_idle_timeout(DAY)
}

/// `request`'s answer, read to its end.
async fn fetched(fetcher: &NativeFetcher, request: Request) -> Response {
    let mut r = fetcher.fetch(request).await.unwrap();
    read_all(&mut r.body).await.unwrap();
    r
}

/// `url` asked for without credentials, as a page's request to another origin is.
fn anonymous(url: impl Into<String>) -> Request {
    let mut request = get(url);
    request.credentials = Credentials::Omit;
    request
}

/// `server_tls`, speaking only `version`.
fn only(
    pki: &Pki,
    alpn: &[&[u8]],
    version: &'static rustls::SupportedProtocolVersion,
) -> Arc<rustls::ServerConfig> {
    let base = server_tls(pki, alpn);
    let mut config = rustls::ServerConfig::builder_with_provider(base.crypto_provider().clone())
        .with_protocol_versions(&[version])
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(base.cert_resolver.clone());
    config.alpn_protocols = base.alpn_protocols.clone();
    Arc::new(config)
}

#[tokio::test]
async fn a_later_connection_to_an_origin_resumes_its_tls_session() {
    let pki = pki();
    for version in [&rustls::version::TLS13, &rustls::version::TLS12] {
        for alpn in [&[b"h2".as_slice()][..], &[b"http/1.1".as_slice()][..]] {
            let server = LogServer::start(only(&pki, alpn, version)).await;
            let fetcher = trusting(&pki, unpooled());
            for path in ["/a", "/b", "/c"] {
                fetched(&fetcher, get(server.url(path))).await;
            }
            assert_eq!(server.handshakes(), [FULL, RESUMED, RESUMED], "{version:?}");
        }
    }
}

#[tokio::test]
async fn a_tls_session_crosses_neither_origins_nor_credentials() {
    let pki = pki();
    // Two origins, one server behind both: it would take the sessions of either at the other.
    let tls = server_tls(&pki, &[b"http/1.1"]);
    let server = LogServer::start(tls.clone()).await;
    let other = LogServer::start(tls).await;
    let fetcher = trusting(&pki, unpooled());
    fetched(&fetcher, get(server.url("/a"))).await;
    fetched(&fetcher, get(other.url("/b"))).await;
    assert_eq!(other.handshakes(), [FULL]);
    assert!(!other.log()[0].offered().contains(&PRE_SHARED_KEY));

    // A page's request to another origin says nothing the user's own visits left there.
    fetched(&fetcher, anonymous(server.url("/c"))).await;
    assert_eq!(server.handshakes(), [FULL, FULL]);
    assert!(!server.log()[1].offered().contains(&PRE_SHARED_KEY));
    // And leaves nothing there: neither the next one nor the user's own visit resumes it.
    let fetcher = trusting(&pki, unpooled());
    for request in [
        anonymous(server.url("/d")),
        anonymous(server.url("/e")),
        get(server.url("/f")),
    ] {
        fetched(&fetcher, request).await;
    }
    assert_eq!(server.handshakes(), [FULL; 5]);
    // The user's own visits resume their own.
    fetched(&fetcher, get(server.url("/g"))).await;
    assert_eq!(server.handshakes()[5], RESUMED);
}

#[tokio::test]
async fn the_group_an_origin_chose_starts_its_next_handshake() {
    let pki = pki();
    // A group the client supports, but not one it starts with.
    let base = server_tls(&pki, &[b"http/1.1"]);
    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    provider.kx_groups = vec![rustls::crypto::aws_lc_rs::kx_group::SECP256R1];
    let mut tls = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(base.cert_resolver.clone());
    // No ticket: every handshake is a full one.
    tls.send_tls13_tickets = 0;
    let tls = Arc::new(tls);
    let server = LogServer::start(tls.clone()).await;
    let other = LogServer::start(tls).await;
    let fetcher = trusting(&pki, unpooled());
    let retried = Some(rustls::HandshakeKind::FullWithHelloRetryRequest);
    for path in ["/a", "/b"] {
        fetched(&fetcher, get(server.url(path))).await;
    }
    fetched(&fetcher, anonymous(server.url("/c"))).await;
    fetched(&fetcher, get(other.url("/d"))).await;
    // The origin's own later requests know the group; nobody else's do.
    assert_eq!(server.handshakes(), [retried, FULL, retried]);
    assert_eq!(other.handshakes(), [retried]);
}

/// Tickets the test numbers, in the order the server made them, each `pad` bytes longer than
/// its number: `offered` says which came back.
#[derive(Debug)]
struct Tickets {
    pad: usize,
    issued: std::sync::Mutex<Vec<Vec<u8>>>,
    offered: std::sync::Mutex<Vec<usize>>,
}

impl rustls::server::ProducesTickets for Tickets {
    fn enabled(&self) -> bool {
        true
    }

    fn lifetime(&self) -> u32 {
        86_400
    }

    fn encrypt(&self, plain: &[u8]) -> Option<Vec<u8>> {
        let mut issued = self.issued.lock().unwrap();
        let mut ticket = u32::try_from(issued.len()).unwrap().to_be_bytes().to_vec();
        ticket.resize(4 + self.pad, 0);
        issued.push(plain.to_vec());
        Some(ticket)
    }

    fn decrypt(&self, cipher: &[u8]) -> Option<Vec<u8>> {
        let n = usize::try_from(u32::from_be_bytes(cipher[..4].try_into().unwrap())).unwrap();
        self.offered.lock().unwrap().push(n);
        self.issued.lock().unwrap().get(n).cloned()
    }
}

/// A server that leaves `count` tickets, padded with `pad` bytes, at each handshake.
async fn ticketing(pki: &Pki, count: usize, pad: usize) -> (LogServer, Arc<Tickets>) {
    let tickets = Arc::new(Tickets {
        pad,
        issued: Default::default(),
        offered: Default::default(),
    });
    let mut tls = rustls::ServerConfig::clone(&server_tls(pki, &[b"http/1.1"]));
    tls.send_tls13_tickets = count;
    tls.ticketer = tickets.clone();
    (LogServer::start(Arc::new(tls)).await, tickets)
}

#[tokio::test]
async fn the_session_store_is_bounded_and_its_oldest_go_first() {
    let pki = pki();
    // One origin: two tickets kept of the three each handshake leaves, the newest offered
    // first, and never twice.
    let (server, tickets) = ticketing(&pki, 3, 0).await;
    let fetcher = trusting(&pki, unpooled().with_max_sessions_per_origin(2));
    for _ in 0..3 {
        fetched(&fetcher, get(server.url("/"))).await;
        assert_eq!(fetcher.sessions().sessions, 2);
    }
    assert_eq!(*tickets.offered.lock().unwrap(), [2, 5]);

    // In all: each origin leaves a ticket and its group, so four entries are two origins'.
    let mut servers = Vec::new();
    for _ in 0..3 {
        servers.push(ticketing(&pki, 1, 0).await.0);
    }
    let fetcher = trusting(&pki, unpooled().with_max_sessions(4));
    for n in [0, 1, 2, 1, 2, 0] {
        fetched(&fetcher, get(servers[n].url("/"))).await;
        assert!(fetcher.sessions().sessions <= 2);
    }
    assert_eq!(servers[0].handshakes(), [FULL, FULL]);
    assert_eq!(servers[1].handshakes(), [FULL, RESUMED]);
    assert_eq!(servers[2].handshakes(), [FULL, RESUMED]);

    // In bytes, as many as the server puts into them.
    let (server, tickets) = ticketing(&pki, 4, 10_000).await;
    let fetcher = trusting(&pki, unpooled().with_max_session_bytes(25_000));
    for _ in 0..2 {
        fetched(&fetcher, get(server.url("/"))).await;
        let held = fetcher.sessions();
        assert_eq!(held.sessions, 2);
        assert!((20_000..=25_000).contains(&held.bytes), "{held:?}");
    }
    assert_eq!(*tickets.offered.lock().unwrap(), [3]);

    // One too large to keep pushes nothing out.
    let (small, _) = ticketing(&pki, 1, 0).await;
    let (large, _) = ticketing(&pki, 1, 40_000).await;
    let fetcher = trusting(&pki, unpooled());
    for server in [&small, &large, &large, &small] {
        fetched(&fetcher, get(server.url("/"))).await;
    }
    assert_eq!(large.handshakes(), [FULL, FULL]);
    assert_eq!(small.handshakes(), [FULL, RESUMED]);

    // None at all.
    let fetcher = trusting(&pki, unpooled().with_max_sessions_per_origin(0));
    for _ in 0..2 {
        fetched(&fetcher, get(small.url("/"))).await;
    }
    assert_eq!(small.handshakes()[2..], [FULL, FULL]);
    assert_eq!(fetcher.sessions(), Default::default());
}

/// Moves tokio's clock, the pool's and the session store's, forward by `by`.
async fn pass(by: Duration) {
    tokio::time::pause();
    tokio::time::advance(by).await;
    tokio::time::resume();
}

#[tokio::test]
async fn a_tls_session_is_forgotten_once_over_its_lifetime() {
    let pki = pki();
    for version in [&rustls::version::TLS13, &rustls::version::TLS12] {
        let server = LogServer::start(only(&pki, &[b"http/1.1"], version)).await;
        let fetcher = trusting(&pki, unpooled().with_session_lifetime(DAY));
        fetched(&fetcher, get(server.url("/a"))).await;
        pass(DAY - HOUR).await;
        fetched(&fetcher, get(server.url("/b"))).await;
        // What the resumed connection left goes back to the same check of the certificate, so
        // it lasts no longer than the first.
        pass(HOUR * 2).await;
        fetched(&fetcher, get(server.url("/c"))).await;
        pass(HOUR).await;
        fetched(&fetcher, get(server.url("/d"))).await;
        assert_eq!(server.handshakes(), [FULL, RESUMED, FULL, RESUMED]);
    }
}

/// A way to clear a site's data, given its origin.
type Clears = fn(&NativeFetcher, &str);

const CLEARS: [Clears; 4] = [
    |fetcher, origin| {
        fetcher.cookies().unwrap().clear_origin(origin).unwrap();
    },
    |fetcher, _| fetcher.cookies().unwrap().clear(),
    |fetcher, origin| fetcher.clear_origin(origin).unwrap(),
    |fetcher, _| fetcher.clear(),
];

#[tokio::test]
async fn clearing_a_sites_data_forgets_its_tls_sessions() {
    let pki = pki();
    for clear in CLEARS {
        let gate = Arc::new(Semaphore::new(2));
        let server = LogServer::gated(server_tls(&pki, &[b"http/1.1"]), gate.clone()).await;
        let fetcher = trusting(&pki, unpooled()).with_cookies(CookieJar::default());
        let origin = server.url("");
        fetched(&fetcher, get(server.url("/a"))).await;
        clear(&fetcher, &origin);
        assert_eq!(fetcher.sessions(), Default::default());
        fetched(&fetcher, get(server.url("/b"))).await;
        assert_eq!(server.handshakes(), [FULL, FULL]);

        // What a connection made before the clearing brings after it is not kept either. Its
        // handshake waits at the gate meanwhile.
        server.accepted(2).await;
        clear(&fetcher, &origin);
        let early = fetched(&fetcher, get(server.url("/c")));
        let mut early = std::pin::pin!(early);
        tokio::select! {
            _ = early.as_mut() => panic!("the handshake is held at the gate"),
            () = server.accepted(1) => {}
        }
        clear(&fetcher, &origin);
        gate.add_permits(2);
        early.await;
        assert_eq!(fetcher.sessions(), Default::default());
        fetched(&fetcher, get(server.url("/d"))).await;
        assert_eq!(server.handshakes(), [FULL; 4]);
    }

    // A fetcher without a jar clears what it has.
    let server = LogServer::start(server_tls(&pki, &[b"http/1.1"])).await;
    let fetcher = trusting(&pki, unpooled());
    fetched(&fetcher, get(server.url("/a"))).await;
    fetcher.clear_origin(&server.url("")).unwrap();
    fetched(&fetcher, get(server.url("/b"))).await;
    fetcher.clear();
    fetched(&fetcher, get(server.url("/c"))).await;
    assert_eq!(server.handshakes(), [FULL; 3]);
    assert_eq!(fetcher.clear_origin("not an origin"), None);

    // Another host's stay.
    let ip = format!("https://127.0.0.1:{}/", server.addr.port());
    fetched(&fetcher, get(&ip)).await;
    fetcher.clear_origin(&server.url("")).unwrap();
    fetched(&fetcher, get(&ip)).await;
    assert_eq!(server.handshakes()[3..], [FULL, RESUMED]);
}

#[tokio::test]
async fn clearing_a_sites_data_closes_its_connections() {
    let pki = pki();
    for alpn in [&[b"h2".as_slice()][..], &[b"http/1.1".as_slice()][..]] {
        for clear in CLEARS {
            let server = LogServer::start(server_tls(&pki, alpn)).await;
            let fetcher = trusting(&pki, lasting()).with_cookies(CookieJar::default());
            fetched(&fetcher, get(server.url("/a"))).await;
            clear(&fetcher, &server.url(""));
            server.ended(1).await;
            assert_eq!(fetcher.pool(), Default::default());

            // One that carries a request closes after its answer.
            let mut answer = fetcher.fetch(get(server.url("/b"))).await.unwrap();
            clear(&fetcher, &server.url(""));
            assert_eq!(text(&mut answer).await, "/b");
            server.ended(1).await;
            assert_eq!(fetcher.pool(), Default::default());

            // And one opened ahead.
            fetcher.connect_ahead(&server.url("/")).await.unwrap();
            clear(&fetcher, &server.url(""));
            server.ended(1).await;
            assert_eq!(fetcher.pool(), Default::default());
            assert_eq!(server.log().len(), 3);
        }
    }
}

// --- Connections opened ahead ---------------------------------------------------------------

/// Polls `fut` once: it is held at a gate, so it is not done.
fn waits<F: Future>(fut: Pin<&mut F>) {
    let mut cx = Context::from_waker(std::task::Waker::noop());
    assert!(fut.poll(&mut cx).is_pending(), "it is held at a gate");
}

#[tokio::test]
async fn a_connection_opened_ahead_carries_the_request_that_follows() {
    let pki = pki();
    for version in [&rustls::version::TLS13, &rustls::version::TLS12] {
        for alpn in [&[b"h2".as_slice()][..], &[b"http/1.1".as_slice()][..]] {
            let server = LogServer::start(only(&pki, alpn, version)).await;
            let fetcher = trusting(&pki, lasting());
            fetcher.connect_ahead(&server.url("/a")).await.unwrap();
            assert_eq!(fetcher.pool().ahead, 1);
            for path in ["/a", "/b"] {
                let r = fetched(&fetcher, get(server.url(path))).await;
                assert_eq!(r.reused, Some(true));
                assert_eq!(fetcher.pool().ahead, 0);
            }
            let [connection] = &server.log()[..] else {
                panic!("one connection, not {}", server.log().len());
            };
            assert_eq!(connection.handshake, FULL);
            assert_eq!(connection.requests, ["/a", "/b"]);
        }
    }
    // Over plain HTTP to loopback, where there is only TCP.
    let server = kept_server(|_, _, s| kept_answer(&s.path)).await;
    let fetcher = keeping(NativeLimits::DEFAULT);
    let url = server.url("127.0.0.1", "/a");
    fetcher.connect_ahead(&url).await.unwrap();
    assert_eq!(fetched(&fetcher, get(url)).await.reused, Some(true));
    assert_eq!(server.accepts(), 1);
}

#[tokio::test]
async fn nothing_but_the_handshake_is_sent_ahead() {
    let pki = pki();
    for version in [&rustls::version::TLS13, &rustls::version::TLS12] {
        for alpn in [&[b"h2".as_slice()][..], &[b"http/1.1".as_slice()][..]] {
            let server = LogServer::start(only(&pki, alpn, version)).await;
            // The user was there: the server left a cookie and a session.
            let jar = CookieJar::default();
            let from = rweb_protocol::cookie::CookieUrl::parse(&server.url("/")).unwrap();
            jar.store(&from, "sid=secret").unwrap();
            let fetcher = trusting(
                &pki,
                NativeLimits::DEFAULT.with_idle_timeout(Duration::from_millis(1)),
            )
            .with_cookies(jar);
            fetched(&fetcher, get(server.url("/before"))).await;
            server.ended(1).await;
            assert!(fetcher.sessions().sessions > 0);

            // No request takes the connection, so its end is the end of all it was sent.
            fetcher.connect_ahead(&server.url("/ahead")).await.unwrap();
            server.ended(1).await;
            let ahead = &server.log()[1];
            assert_eq!(ahead.inside, b"", "{version:?}");
            assert!(ahead.requests.is_empty());
            assert_eq!(ahead.handshake, FULL);
            assert!(!ahead.offered().contains(&PRE_SHARED_KEY));
            assert!(!ahead.offered().contains(&EARLY_DATA));
            assert_eq!(fetcher.pool(), Default::default());
        }
    }
}

#[tokio::test]
async fn no_early_data_is_ever_offered() {
    let pki = pki();
    let mut tls = rustls::ServerConfig::clone(&server_tls(&pki, &[b"http/1.1"]));
    // The server would take it.
    tls.max_early_data_size = 16_384;
    let server = LogServer::start(Arc::new(tls)).await;
    let fetcher = trusting(&pki, unpooled());
    for request in [
        get(server.url("/a")),
        get(server.url("/b")),
        post(server.url("/c")),
        anonymous(server.url("/d")),
    ] {
        fetched(&fetcher, request).await;
    }
    let fetcher = trusting(&pki, lasting());
    fetcher.connect_ahead(&server.url("/e")).await.unwrap();
    fetched(&fetcher, get(server.url("/e"))).await;
    assert_eq!(server.handshakes(), [FULL, RESUMED, RESUMED, FULL, FULL]);
    for connection in server.log() {
        assert!(!connection.offered().contains(&EARLY_DATA));
    }
}

#[tokio::test]
async fn a_request_waits_for_the_connection_being_opened_ahead() {
    let pki = pki();
    for alpn in [&[b"h2".as_slice()][..], &[b"http/1.1".as_slice()][..]] {
        // The one handshake the gate lets through is the one opened ahead.
        let gate = Arc::new(Semaphore::new(0));
        let server = LogServer::gated(server_tls(&pki, alpn), gate.clone()).await;
        let fetcher = trusting(&pki, lasting());
        let mut ahead = fetcher.connect_ahead(&server.url("/"));
        tokio::select! {
            _ = &mut ahead => panic!("the handshake is held at the gate"),
            () = server.accepted(1) => {}
        }
        let mut request = std::pin::pin!(fetched(&fetcher, get(server.url("/a"))));
        waits(request.as_mut());
        gate.add_permits(1);
        let (opened, answer) = tokio::join!(ahead, request);
        opened.unwrap();
        assert_eq!(answer.reused, Some(true));
        assert_eq!(server.log().len(), 1);
        assert_eq!(server.log()[0].requests, ["/a"]);
    }
}

#[tokio::test]
async fn a_request_opens_its_own_connection_when_the_one_ahead_is_given_up() {
    let pki = pki();
    let gate = Arc::new(Semaphore::new(0));
    let server = LogServer::gated(server_tls(&pki, &[b"h2"]), gate.clone()).await;
    let fetcher = trusting(&pki, lasting());
    let mut ahead = fetcher.connect_ahead(&server.url("/"));
    tokio::select! {
        _ = &mut ahead => panic!("the handshake is held at the gate"),
        () = server.accepted(1) => {}
    }
    let mut request = std::pin::pin!(fetched(&fetcher, get(server.url("/a"))));
    waits(request.as_mut());
    drop(ahead);
    assert_eq!(fetcher.pool(), Default::default());
    gate.add_permits(2);
    assert_eq!(request.await.reused, Some(false));
    assert_eq!(server.log().len(), 2);
}

#[tokio::test]
async fn a_request_given_up_while_connecting_leaves_the_pool() {
    let pki = pki();
    let gate = Arc::new(Semaphore::new(0));
    let server = LogServer::gated(server_tls(&pki, &[b"h2"]), gate).await;
    let fetcher = trusting(&pki, lasting());
    let mut request = fetcher.fetch(get(server.url("/a")));
    tokio::select! {
        _ = &mut request => panic!("the handshake is held at the gate"),
        () = server.accepted(1) => {}
    }
    assert_eq!(fetcher.pool().in_use, 1);
    drop(request);
    assert_eq!(fetcher.pool(), Default::default());
}

#[tokio::test]
async fn a_failed_connection_ahead_is_not_tried_again() {
    // It takes each connection and closes it, before any handshake.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "https://localhost:{}/",
        listener.local_addr().unwrap().port()
    );
    let accepts = Arc::new(AtomicUsize::new(0));
    let counter = accepts.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            counter.fetch_add(1, Ordering::SeqCst);
            drop(tcp);
        }
    });
    let fetcher = trusting(&pki(), lasting());
    let failed = fetcher.connect_ahead(&url).await.unwrap_err();
    assert!(
        matches!(&failed, NotConnected::Failed(e) if e.to_string().contains("TLS")),
        "{failed}"
    );
    // It left the pool, and the user still pointing there makes no other attempt.
    assert_eq!(fetcher.pool(), Default::default());
    let soon = Err(NotConnected::TooSoon);
    assert_eq!(fetcher.connect_ahead(&url).await, soon);
    // The request that follows makes the next one, its own.
    assert!(fetcher.fetch(get(&url)).await.is_err());
    assert_eq!(accepts.load(Ordering::SeqCst), 2);
    assert_eq!(fetcher.connect_ahead(&url).await, soon);
    pass(Duration::from_secs(61)).await;
    let failed = fetcher.connect_ahead(&url).await.unwrap_err();
    assert!(matches!(failed, NotConnected::Failed(_)), "{failed}");
    assert_eq!(accepts.load(Ordering::SeqCst), 3);
    for url in [
        "http://example.com/",
        "file:///etc/passwd",
        "",
        "https://a b/",
    ] {
        let refused = fetcher.connect_ahead(url).await.unwrap_err();
        assert!(
            matches!(&refused, NotConnected::Failed(e) if e.kind() == FetchErrorKind::Other),
            "{url:?}: {refused}"
        );
    }
}

#[tokio::test]
async fn an_unused_connection_opened_ahead_closes_as_an_idle_one_does() {
    let pki = pki();
    for alpn in [&[b"h2".as_slice()][..], &[b"http/1.1".as_slice()][..]] {
        let server = LogServer::start(server_tls(&pki, alpn)).await;
        let fetcher = trusting(&pki, lasting());
        fetcher.connect_ahead(&server.url("/")).await.unwrap();
        pass(DAY - HOUR).await;
        assert_eq!(fetcher.pool().ahead, 1);
        pass(HOUR * 2).await;
        server.ended(1).await;
        assert_eq!(fetcher.pool(), Default::default());

        // One a request took starts a new idle time with it.
        fetcher.connect_ahead(&server.url("/")).await.unwrap();
        pass(DAY - HOUR).await;
        fetched(&fetcher, get(server.url("/a"))).await;
        pass(HOUR * 2).await;
        let r = fetched(&fetcher, get(server.url("/b"))).await;
        assert_eq!(r.reused, Some(true));
        assert_eq!(server.log().len(), 2);
    }
}

#[tokio::test]
async fn a_connection_ahead_the_server_closes_leaves_the_pool() {
    let pki = pki();
    for alpn in [&[b"h2".as_slice()][..], &[b"http/1.1".as_slice()][..]] {
        let server = LogServer::start(server_tls(&pki, alpn)).await;
        let fetcher = trusting(&pki, lasting());
        fetcher.connect_ahead(&server.url("/")).await.unwrap();
        server.close.notify_waiters();
        server.ended(1).await;
        let gone = async {
            while fetcher.pool().ahead > 0 {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(Duration::from_secs(60), gone)
            .await
            .expect("the pool kept a closed connection");
        let r = fetched(&fetcher, get(server.url("/a"))).await;
        assert_eq!(r.reused, Some(false));
    }
}

#[tokio::test]
async fn connections_opened_ahead_are_bounded() {
    let mut servers = Vec::new();
    for _ in 0..4 {
        servers.push(kept_server(|_, _, s| kept_answer(&s.path)).await);
    }
    let url = |n: usize| servers[n].url("127.0.0.1", "/");

    // Unused at once: one that a request takes makes room for another.
    let fetcher = keeping(NativeLimits::DEFAULT.with_max_ahead(2));
    assert_eq!(fetcher.connect_ahead(&url(0)).await, Ok(()));
    assert_eq!(fetcher.connect_ahead(&url(1)).await, Ok(()));
    let connected = Err(NotConnected::Connected);
    assert_eq!(fetcher.connect_ahead(&url(0)).await, connected);
    assert_eq!(
        fetcher.connect_ahead(&url(2)).await,
        Err(NotConnected::Busy)
    );
    fetched(&fetcher, get(url(0))).await;
    assert_eq!(fetcher.connect_ahead(&url(0)).await, connected);
    assert_eq!(fetcher.connect_ahead(&url(2)).await, Ok(()));

    // In a minute, used or not.
    let fetcher = keeping(NativeLimits::DEFAULT.with_max_ahead_per_minute(2));
    for n in 0..2 {
        assert_eq!(fetcher.connect_ahead(&url(n)).await, Ok(()));
        fetched(&fetcher, get(url(n))).await;
    }
    let too_many = Err(NotConnected::TooMany);
    assert_eq!(fetcher.connect_ahead(&url(2)).await, too_many);
    pass(Duration::from_secs(61)).await;
    assert_eq!(fetcher.connect_ahead(&url(2)).await, Ok(()));

    // Within the pool's own bounds.
    let fetcher = keeping(NativeLimits::DEFAULT.with_max_connections(1));
    fetched(&fetcher, get(url(0))).await;
    let full = Err(NotConnected::PoolFull);
    assert_eq!(fetcher.connect_ahead(&url(3)).await, full);
    let fetcher = keeping(NativeLimits::DEFAULT.with_max_ahead(0));
    assert_eq!(
        fetcher.connect_ahead(&url(3)).await,
        Err(NotConnected::Busy)
    );

    // What was refused was not opened: a server takes connections in the order they came, so
    // when it has this one it has had every other.
    for (n, connections) in [(0, 4), (1, 3), (2, 3), (3, 1)] {
        fetched(&keeping(NativeLimits::DEFAULT), get(url(n))).await;
        assert_eq!(servers[n].accepts(), connections, "{n}");
    }
}

#[tokio::test]
async fn a_request_without_credentials_never_takes_a_connection_opened_ahead() {
    let pki = pki();
    let server = LogServer::start(server_tls(&pki, &[b"h2"])).await;
    let fetcher = trusting(&pki, lasting());
    fetcher.connect_ahead(&server.url("/")).await.unwrap();
    let r = fetched(&fetcher, anonymous(server.url("/a"))).await;
    assert_eq!(r.reused, Some(false));
    assert_eq!(fetcher.pool().ahead, 1);
    let log = server.log();
    assert_eq!((log.len(), log[0].requests.len()), (2, 0));
}

#[tokio::test]
async fn a_runtime_told_not_to_connects_to_nothing_ahead() {
    let server = kept_server(|_, _, s| kept_answer(&s.path)).await;
    let url = server.url("127.0.0.1", "/");
    let fetcher = keeping(NativeLimits::DEFAULT);
    let runtime = rweb_runtime::Runtime::new(
        std::rc::Rc::new(fetcher.clone()),
        std::rc::Rc::new(rweb_runtime::DefaultEmbedder),
        rweb_runtime::RuntimeLimits::DEFAULT,
    );
    assert!(runtime.connects_ahead(), "it is on by default");
    runtime.set_connect_ahead(false);
    assert_eq!(runtime.connect_ahead(&url).await, Err(NotConnected::Off));
    assert_eq!(fetcher.pool(), Default::default());
    // The one connection is the request's own.
    assert_eq!(fetched(&fetcher, get(&url)).await.reused, Some(false));
    assert_eq!(server.accepts(), 1);
    // A fetcher without connections of its own opens none.
    struct Web;
    impl Fetcher for Web {
        fn fetch(
            &self,
            _: Request,
        ) -> rweb_runtime::transport::LocalFuture<Result<Response, FetchError>> {
            unreachable!("nothing is fetched")
        }
    }
    let web = Web.connect_ahead(&url).await;
    assert_eq!(web, Err(NotConnected::Unsupported));
}

// --- Plain HTTP -----------------------------------------------------------------------------

#[tokio::test]
async fn plain_http_works_on_loopback_and_is_refused_elsewhere_before_connecting() {
    let server = raw_server(|_, path, _| http_response(200, &[], path.as_bytes())).await;
    let fetcher = NativeFetcher::default();
    for host in ["127.0.0.1", "localhost", "LOCALHOST"] {
        let mut r = fetcher
            .fetch(get(format!("http://{host}:{}/x?y", server.port())))
            .await
            .unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(text(&mut r).await, "/x?y");
    }
    assert_eq!(server.accepts(), 3);

    // Nothing listens on these (TEST-NET and documentation names); a connect attempt would
    // fail differently, after a while.
    for url in [
        "http://example.com/",
        "http://192.0.2.1:9/",
        "http://10.0.0.1/",
        "http://[2001:db8::1]/",
        "http://localhost.example/",
    ] {
        let err = fetcher.fetch(get(url)).await.unwrap_err();
        assert!(
            err.to_string().contains("plain http is allowed only"),
            "{url}: {err}"
        );
    }
}

#[tokio::test]
async fn hostile_urls_are_errors() {
    let fetcher = NativeFetcher::default();
    for url in [
        "",
        "/relative",
        "https://",
        "https://user:pass@localhost/",
        "https://localhost:99999/",
        "https://localhost:0/",
        "https://localhost:/",
        "http://::1/",
        "http://[::1/",
        "https://[fe80::1%25lo0]/",
        "https://local host/",
        "https://localhost/\r\nx-injected: 1",
        "https://l\u{f6}calhost/",
        "https://127.1/",
        "https://0x7f000001/",
        "file:///etc/passwd",
        "data:text/plain,hi",
        "javascript:alert(1)",
        "gopher://localhost/",
    ] {
        let err = fetcher.fetch(get(url)).await.unwrap_err();
        assert!(!err.to_string().is_empty(), "{url:?}");
        assert_eq!(err.kind(), FetchErrorKind::Other);
    }
    let long = format!("https://localhost/{}", "a".repeat(100_000));
    assert!(fetcher.fetch(get(long)).await.is_err());
    // A header that cannot be sent is an error too.
    let server = raw_server(|_, _, _| http_response(200, &[], b"")).await;
    let mut request = get(format!("http://127.0.0.1:{}/", server.port()));
    request.headers.push(("x-bad".into(), "a\r\nb".into()));
    let err = fetcher.fetch(request).await.unwrap_err();
    assert!(err.to_string().contains("malformed"), "{err}");
}

// --- Limits ---------------------------------------------------------------------------------

#[tokio::test]
async fn the_body_bound_is_enforced_while_streaming() {
    let server = raw_server(|_, _, _| http_response(200, &[], &[7u8; 10_000])).await;
    let url = format!("http://127.0.0.1:{}/", server.port());
    let small = NativeFetcher::new(
        NativeConfig::default().with_limits(NativeLimits::DEFAULT.with_max_body_bytes(4096)),
    );
    let mut r = small.fetch(get(&url)).await.unwrap();
    let err = read_all(&mut r.body).await.unwrap_err();
    assert_eq!(err.kind(), FetchErrorKind::Unreadable);
    assert!(err.to_string().contains("larger than 4096 bytes"), "{err}");
    assert!(err.to_string().contains(&url), "{err}");
    // After the error the body ends.
    assert!(next_chunk(&mut r.body).await.is_none());

    let exact = NativeFetcher::new(
        NativeConfig::default().with_limits(NativeLimits::DEFAULT.with_max_body_bytes(10_000)),
    );
    let mut r = exact.fetch(get(&url)).await.unwrap();
    assert_eq!(read_all(&mut r.body).await.unwrap().len(), 10_000);
}

#[tokio::test]
async fn the_head_bounds_are_enforced_on_http1_and_http2() {
    let many: Vec<(&str, String)> = (0..30).map(|_| ("x-many", "v".to_owned())).collect();
    let big = vec![("x-big", "b".repeat(4000))];
    let few_headers = NativeLimits::DEFAULT.with_max_headers(10);
    let small_head = NativeLimits::DEFAULT.with_max_header_bytes(1024);

    let server = raw_server(move |_, path, _| match path {
        "/many" => http_response(200, &many, b""),
        _ => http_response(200, &big, b""),
    })
    .await;
    let base = format!("http://127.0.0.1:{}", server.port());
    for (path, limits) in [("/many", few_headers), ("/big", small_head)] {
        let fetcher = NativeFetcher::new(NativeConfig::default().with_limits(limits));
        let err = fetcher
            .fetch(get(format!("{base}{path}")))
            .await
            .unwrap_err();
        assert!(err.to_string().contains(&format!("{base}{path}")), "{err}");
        assert!(
            err.to_string().contains("the response head is larger than"),
            "{err}"
        );
        assert_eq!(err.kind(), FetchErrorKind::Unreadable);
        // Within the defaults, both are fine.
        let r = NativeFetcher::default()
            .fetch(get(format!("{base}{path}")))
            .await
            .unwrap();
        assert_eq!(r.status, 200);
    }

    let pki = pki();
    let handler: Handler = Arc::new(|req| {
        let mut r = hyper::Response::builder();
        if req.uri().path() == "/many" {
            for i in 0..30 {
                r = r.header(format!("x-many-{i}"), "v");
            }
        } else {
            r = r.header("x-big", "b".repeat(4000));
        }
        r.body(Full::new(Bytes::new())).unwrap()
    });
    let server = https_server(server_tls(&pki, &[b"h2"]), handler, Mode::Normal).await;
    let base = format!("https://localhost:{}", server.port());
    for (path, limits, kind) in [
        ("/many", few_headers, FetchErrorKind::Unreadable),
        // HTTP/2 refuses it before the fetcher sees it, and does not say more than that it failed.
        ("/big", small_head, FetchErrorKind::Other),
    ] {
        let err = trusting(&pki, limits)
            .fetch(get(format!("{base}{path}")))
            .await
            .unwrap_err();
        assert!(err.to_string().contains(&format!("{base}{path}")), "{err}");
        assert_eq!(err.kind(), kind, "{err}");
        let r = trusting(&pki, NativeLimits::DEFAULT)
            .fetch(get(format!("{base}{path}")))
            .await
            .unwrap();
        assert_eq!(r.status, 200);
    }
}

// --- Redirects ------------------------------------------------------------------------------

async fn redirect_server() -> Served {
    raw_server(|method, path, port| {
        let to = |status: u16, location: String| {
            http_response(status, &[("location", location)], b"moved")
        };
        match path {
            "/start" => to(302, "/middle".into()),
            "/middle" => to(301, "deeper/../end?x=1".into()),
            "/s303" => to(303, "/s307".into()),
            "/s307" => to(307, "/s308".into()),
            "/s308" => to(308, "/end".into()),
            // `localhost` is another origin than `127.0.0.1`.
            "/cross" => to(302, format!("http://localhost:{port}/end")),
            "/loop-a" => to(302, "/loop-b".into()),
            "/loop-b" => to(302, "/loop-a".into()),
            "/self" => to(302, "#again".into()),
            "/to-ftp" => to(302, "ftp://127.0.0.1/".into()),
            "/to-plain" => to(302, "http://example.com/".into()),
            "/to-bad" => to(302, "http://127.0.0.1:99999/".into()),
            "/no-location" => http_response(302, &[], b""),
            p if p.starts_with("/chain/") => {
                let mut parts = p["/chain/".len()..].split('/');
                let n: u32 = parts.next().unwrap().parse().unwrap();
                let end: u32 = parts.next().unwrap().parse().unwrap();
                if n == end {
                    http_response(200, &[], p.as_bytes())
                } else {
                    to(302, format!("/chain/{}/{end}", n + 1))
                }
            }
            p => http_response(200, &[("x-method", method.to_owned())], p.as_bytes()),
        }
    })
    .await
}

#[tokio::test]
async fn same_origin_redirects_are_followed_for_get() {
    let server = redirect_server().await;
    let base = format!("http://127.0.0.1:{}", server.port());
    let fetcher = NativeFetcher::default();
    for (path, end) in [
        ("/start", "/end?x=1"),
        ("/s303", "/end"),
        ("/chain/0/5", "/chain/5/5"),
    ] {
        let mut r = fetcher.fetch(get(format!("{base}{path}"))).await.unwrap();
        assert_eq!(r.status, 200, "{path}");
        // The response says where the redirects ended.
        assert_eq!(r.url, format!("{base}{end}"), "{path}");
        assert_eq!(text(&mut r).await, end, "{path}");
    }
    let r = fetcher.fetch(get(format!("{base}/plain"))).await.unwrap();
    assert_eq!(r.url, format!("{base}/plain"));
    // A POST's redirect comes back as it is.
    let r = fetcher
        .fetch(Request {
            method: Method::Post,
            url: format!("{base}/start"),
            headers: Vec::new(),
            body: b"x".to_vec(),
            credentials: Credentials::Include(SiteContext::SameSite),
            idempotent: false,
        })
        .await
        .unwrap();
    assert_eq!((r.status, r.header("location")), (302, Some("/middle")));
    // A 3xx without a location is an answer too.
    let r = fetcher
        .fetch(get(format!("{base}/no-location")))
        .await
        .unwrap();
    assert_eq!(r.status, 302);
}

#[tokio::test]
async fn a_cross_origin_redirect_is_returned_unchanged() {
    let server = redirect_server().await;
    let fetcher = NativeFetcher::default();
    let mut r = fetcher
        .fetch(get(format!("http://127.0.0.1:{}/cross", server.port())))
        .await
        .unwrap();
    assert_eq!(r.status, 302);
    assert_eq!(r.url, format!("http://127.0.0.1:{}/cross", server.port()));
    let location = format!("http://localhost:{}/end", server.port());
    assert_eq!(r.header("location"), Some(location.as_str()));
    assert_eq!(text(&mut r).await, "moved");
    assert_eq!(server.accepts(), 1);
}

#[tokio::test]
async fn redirect_loops_the_cap_and_refused_targets_are_errors() {
    let server = redirect_server().await;
    let base = format!("http://127.0.0.1:{}", server.port());
    let fetcher = NativeFetcher::default();
    let err = |path: &str| {
        let f = fetcher.clone();
        let url = format!("{base}{path}");
        async move {
            let e = f.fetch(get(url)).await.unwrap_err();
            assert_eq!(e.kind(), FetchErrorKind::Redirect, "{e}");
            e.to_string()
        }
    };
    let e = err("/loop-a").await;
    assert!(e.contains("redirect loop"), "{e}");
    let e = err("/self").await;
    assert!(e.contains("redirect loop"), "{e}");
    let e = err("/chain/0/6").await;
    assert!(e.contains("more than 5 redirects"), "{e}");
    let e = err("/to-ftp").await;
    assert!(e.contains("scheme `ftp`"), "{e}");
    let e = err("/to-plain").await;
    assert!(e.contains("plain http is allowed only"), "{e}");
    let e = err("/to-bad").await;
    assert!(e.contains("not a port"), "{e}");

    let two = NativeFetcher::new(
        NativeConfig::default().with_limits(NativeLimits::DEFAULT.with_max_redirects(2)),
    );
    let e = two
        .fetch(get(format!("{base}/chain/0/3")))
        .await
        .unwrap_err();
    assert!(e.to_string().contains("more than 2 redirects"), "{e}");
    assert!(two.fetch(get(format!("{base}/chain/0/2"))).await.is_ok());
}

// --- Cookies --------------------------------------------------------------------------------

/// Sets cookies and echoes the `Cookie` header it receives (`none` without one) in the body:
/// `/login` sets `sid` and redirects to `/echo`; `/away` sets `left` and redirects to the same
/// port on `localhost` (another origin); `/set` sets `other`; `/clear` deletes `sid`.
fn cookie_handler(port: Arc<AtomicU16>) -> Handler {
    Arc::new(move |req| {
        let seen: Vec<&str> = req
            .headers()
            .get_all("cookie")
            .iter()
            .map(|v| v.to_str().unwrap())
            .collect();
        let echo = if seen.is_empty() {
            "none".to_owned()
        } else {
            seen.join("; ")
        };
        let response = hyper::Response::builder();
        let response = match req.uri().path() {
            "/login" => response
                .status(302)
                .header("set-cookie", "sid=abc; HttpOnly; SameSite=Lax; Path=/")
                .header("set-cookie", "bad=1; Domain=example.com")
                .header("location", "/echo"),
            "/away" => response
                .status(302)
                .header("set-cookie", "left=1; Path=/")
                .header(
                    "location",
                    format!("https://localhost:{}/echo", port.load(Ordering::SeqCst)),
                ),
            "/set" => response.header("set-cookie", "other=1; Path=/"),
            "/html" => response
                .header("content-type", "text/html")
                .header("set-cookie", "html=1; Path=/"),
            "/frames" => response
                .header("content-type", rweb_protocol::http::MEDIA_FRAME)
                .header("set-cookie", "frames=1; Path=/"),
            "/to-html" => response
                .status(303)
                .header("set-cookie", "hop=1; Path=/")
                .header("location", "/html"),
            "/clear" => response.header("set-cookie", "sid=; Max-Age=0; Path=/"),
            _ => response,
        };
        response.body(Full::new(Bytes::from(echo))).unwrap()
    })
}

#[tokio::test]
async fn the_jar_applies_at_every_hop_and_to_no_other_origin() {
    let pki = pki();
    for alpn in [&[b"h2".as_slice()][..], &[b"http/1.1".as_slice()][..]] {
        let port = Arc::new(AtomicU16::new(0));
        let server = https_server(
            server_tls(&pki, alpn),
            cookie_handler(port.clone()),
            Mode::Normal,
        )
        .await;
        port.store(server.port(), Ordering::SeqCst);
        let jar = CookieJar::default();
        let fetcher = trusting(&pki, NativeLimits::DEFAULT).with_cookies(jar.clone());
        let base = format!("https://127.0.0.1:{}", server.port());
        let other = format!("https://localhost:{}", server.port());

        // A same-origin redirect hop sets a cookie that the next hop sends; the response
        // handed back carries no `Set-Cookie` (the refused one is dropped too).
        let mut r = fetcher.fetch(get(format!("{base}/login"))).await.unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.header("set-cookie"), None);
        assert_eq!(text(&mut r).await, "sid=abc", "{alpn:?}");
        assert_eq!(jar.len(), 1);

        // A cross-origin 3xx comes back unfollowed, its cookie already stored.
        let mut r = fetcher.fetch(get(format!("{base}/away"))).await.unwrap();
        assert_eq!(r.status, 302);
        assert_eq!(r.header("location"), Some(format!("{other}/echo").as_str()));
        assert_eq!(r.header("set-cookie"), None);
        assert_eq!(text(&mut r).await, "sid=abc");
        let mut r = fetcher.fetch(get(format!("{base}/echo"))).await.unwrap();
        assert_eq!(text(&mut r).await, "sid=abc; left=1");

        // The other origin sees none of them.
        let mut r = fetcher.fetch(get(format!("{other}/echo"))).await.unwrap();
        assert_eq!(text(&mut r).await, "none");

        // With `Omit`, no cookie goes (not even one the request brings) and none is stored.
        let mut omit = get(format!("{base}/set"));
        omit.credentials = Credentials::Omit;
        omit.headers.push(("cookie".into(), "forged=1".into()));
        let mut r = fetcher.fetch(omit).await.unwrap();
        assert_eq!(r.header("set-cookie"), None);
        assert_eq!(text(&mut r).await, "none");
        assert!(
            jar.cookies_for_host("127.0.0.1")
                .iter()
                .all(|c| c.name() != "other")
        );

        // With `Include`, the jar owns the header: a forged one is replaced.
        let mut forged = get(format!("{base}/echo"));
        forged.headers.push(("cookie".into(), "forged=1".into()));
        let mut r = fetcher.fetch(forged).await.unwrap();
        assert_eq!(text(&mut r).await, "sid=abc; left=1");

        // A cross-site request carries only `SameSite=None` cookies; a deletion deletes.
        let mut cross = get(format!("{base}/echo"));
        cross.credentials = Credentials::Include(SiteContext::CrossSite);
        let mut r = fetcher.fetch(cross).await.unwrap();
        assert_eq!(text(&mut r).await, "none");
        fetcher.fetch(get(format!("{base}/clear"))).await.unwrap();
        let mut r = fetcher.fetch(get(format!("{base}/echo"))).await.unwrap();
        assert_eq!(text(&mut r).await, "left=1");
    }
}

#[tokio::test]
async fn a_navigation_stores_cookies_from_redirects_and_frames_only() {
    let pki = pki();
    let port = Arc::new(AtomicU16::new(0));
    let server = https_server(
        server_tls(&pki, &[b"h2"]),
        cookie_handler(port.clone()),
        Mode::Normal,
    )
    .await;
    port.store(server.port(), Ordering::SeqCst);
    let jar = CookieJar::default();
    let fetcher = trusting(&pki, NativeLimits::DEFAULT).with_cookies(jar.clone());
    let base = format!("https://127.0.0.1:{}", server.port());
    let navigate = |path: &str, site| {
        let mut r = get(format!("{base}{path}"));
        r.credentials = Credentials::Navigation(site);
        fetcher.fetch(r)
    };
    let names = || {
        let mut n: Vec<String> = jar
            .cookies_for_host("127.0.0.1")
            .iter()
            .map(|c| c.name().to_owned())
            .collect();
        n.sort();
        n
    };
    // An HTML answer is not the runtime's: its cookie stays out of the jar (whatever shows
    // the page asks for it with its own cookies).
    let r = navigate("/html", SiteContext::SameSite).await.unwrap();
    assert_eq!(r.header("set-cookie"), None);
    assert!(names().is_empty());
    // A redirect hop's cookie is stored and goes with the next hop; the HTML page it ends
    // at still stores nothing.
    let mut r = navigate("/to-html", SiteContext::SameSite).await.unwrap();
    assert_eq!(r.url, format!("{base}/html"));
    assert_eq!(text(&mut r).await, "hop=1");
    assert_eq!(names(), ["hop"]);
    // A fetch ahead of a navigation sends the cookies the navigation would, and stores none
    // of what it gets, a frame stream's included.
    let mut ahead = get(format!("{base}/frames"));
    ahead.credentials = Credentials::Ahead(SiteContext::SameSite);
    let mut r = fetcher.fetch(ahead).await.unwrap();
    assert_eq!(text(&mut r).await, "hop=1");
    assert_eq!(names(), ["hop"]);
    // A frame stream's cookie is stored, and the jar's cookies went with the request.
    let mut r = navigate("/frames", SiteContext::CrossSiteNavigation)
        .await
        .unwrap();
    assert_eq!(text(&mut r).await, "hop=1");
    assert_eq!(names(), ["frames", "hop"]);
}

#[tokio::test]
async fn without_a_jar_headers_pass_as_they_are() {
    let pki = pki();
    let port = Arc::new(AtomicU16::new(0));
    let server = https_server(
        server_tls(&pki, &[b"h2"]),
        cookie_handler(port),
        Mode::Normal,
    )
    .await;
    let fetcher = trusting(&pki, NativeLimits::DEFAULT);
    let mut request = get(format!("https://127.0.0.1:{}/set", server.port()));
    request.headers.push(("cookie".into(), "mine=1".into()));
    let mut r = fetcher.fetch(request).await.unwrap();
    assert_eq!(r.header("set-cookie"), Some("other=1; Path=/"));
    assert_eq!(text(&mut r).await, "mine=1");
}

// --- Timeouts -------------------------------------------------------------------------------

/// Three timeouts told apart by their length. Each runs in real time until its server got where
/// it stalls and in virtual time from there ([`in_virtual_time`]), so each is longer than the
/// guard on the real part.
fn told_apart() -> NativeLimits {
    NativeLimits::DEFAULT
        .with_tls_timeout(Duration::from_secs(700))
        .with_head_timeout(Duration::from_secs(800))
        .with_body_idle_timeout(Duration::from_secs(900))
}

#[tokio::test]
async fn a_stalled_tls_handshake_times_out() {
    let pki = pki();
    let (addr, reached) = stalled_server(Stall::ClientHello).await;
    let fetcher = trusting(&pki, told_apart());
    let url = format!("https://127.0.0.1:{}/page", addr.port());
    let err = in_virtual_time(fetcher.fetch(get(&url)), reached).await;
    assert_eq!(err.kind(), FetchErrorKind::TimedOut);
    assert!(
        err.to_string()
            .contains("timed out in the TLS handshake (after 700s)"),
        "{err}"
    );
    assert!(err.to_string().contains(&url), "{err}");
}

#[tokio::test]
async fn a_stalled_response_head_times_out() {
    let (addr, reached) = stalled_server(Stall::RequestHead).await;
    let fetcher = NativeFetcher::new(NativeConfig::default().with_limits(told_apart()));
    let url = format!("http://127.0.0.1:{}/page", addr.port());
    let err = in_virtual_time(fetcher.fetch(get(&url)), reached).await;
    assert_eq!(err.kind(), FetchErrorKind::TimedOut);
    assert!(
        err.to_string()
            .contains("timed out waiting for the response head (after 800s)"),
        "{err}"
    );
    assert!(err.to_string().contains(&url), "{err}");
}

#[tokio::test]
async fn a_stalled_body_times_out_between_chunks() {
    let (addr, reached) = stalled_server(Stall::PartialBody).await;
    let fetcher = NativeFetcher::new(NativeConfig::default().with_limits(told_apart()));
    let url = format!("http://127.0.0.1:{}/page", addr.port());
    let mut r = tokio::time::timeout(Duration::from_secs(60), fetcher.fetch(get(&url)))
        .await
        .expect("no response head")
        .unwrap();
    reached.await.unwrap();
    let first = tokio::time::timeout(Duration::from_secs(60), next_chunk(&mut r.body))
        .await
        .expect("no first chunk");
    assert_eq!(first.unwrap().unwrap(), b"first");
    tokio::time::pause();
    let err = tokio::time::timeout(Duration::from_secs(3600), next_chunk(&mut r.body))
        .await
        .expect("no timeout fired within an hour of virtual time")
        .unwrap()
        .unwrap_err();
    assert_eq!(err.kind(), FetchErrorKind::TimedOut);
    assert!(
        err.to_string()
            .contains("timed out waiting for the next body chunk (after 900s)"),
        "{err}"
    );
    assert!(err.to_string().contains(&url), "{err}");
}
