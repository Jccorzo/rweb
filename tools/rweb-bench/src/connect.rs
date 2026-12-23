//! A page's request over TLS, on a connection of each kind: a new one, a new one that resumes
//! the session of an earlier one, and one opened ahead of the request.
//!
//! The rweb browser trusts only what the operating system does, so its binary cannot be sent to
//! a test server over TLS. This times its fetcher ([`NativeFetcher`]) instead, trusting the
//! certificate made here, through the delay proxy: from handing it the request to the last
//! byte of the answer. Nothing is decoded or drawn.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rweb_protocol::cookie::SiteContext;
use rweb_protocol::http::accept_level;
use rweb_runtime::native::{NativeConfig, NativeFetcher, NativeLimits, TrustRoots};
use rweb_runtime::transport::{Credentials, Fetcher, Method, Request, next_chunk};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio_rustls::rustls::version::TLS13;
use tokio_rustls::rustls::{HandshakeKind, ServerConfig};

use crate::error::{Error, Result};
use crate::report::Case;

/// The server under test behind TLS 1.3: every connection's handshake is made here, and its
/// bytes are then passed to the server and back as they are (HTTP/1.1). It notes how each
/// handshake went.
pub struct TlsFront {
    addr: SocketAddr,
    root: Vec<u8>,
    handshakes: Arc<Mutex<Vec<HandshakeKind>>>,
    _runtime: tokio::runtime::Runtime,
}

impl TlsFront {
    /// Starts one on an ephemeral loopback port, before `upstream`, with a certificate of its
    /// own for `localhost`.
    pub fn start(upstream: SocketAddr) -> Result<Self> {
        let failed = |e: &dyn std::fmt::Display| Error::new(format!("the TLS server: {e}"));
        let made =
            rcgen::generate_simple_self_signed(["localhost".to_owned()]).map_err(|e| failed(&e))?;
        let root = made.cert.der().to_vec();
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(made.signing_key.serialize_der()));
        let provider = Arc::new(aws_lc_rs::default_provider());
        let mut tls = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&TLS13])
            .map_err(|e| failed(&e))?
            .with_no_client_auth()
            .with_single_cert(vec![made.cert.der().clone()], key)
            .map_err(|e| failed(&e))?;
        tls.alpn_protocols = vec![b"http/1.1".to_vec()];
        let acceptor = TlsAcceptor::from(Arc::new(tls));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let listener = runtime.block_on(TcpListener::bind(("127.0.0.1", 0)))?;
        let addr = listener.local_addr()?;
        let handshakes = Arc::new(Mutex::new(Vec::new()));
        let kinds = handshakes.clone();
        runtime.spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                tokio::spawn(pass(acceptor.clone(), client, upstream, kinds.clone()));
            }
        });
        Ok(Self {
            addr,
            root,
            handshakes,
            _runtime: runtime,
        })
    }

    /// Where it listens.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    fn last_handshake(&self) -> Option<HandshakeKind> {
        let kinds = self.handshakes.lock();
        kinds
            .unwrap_or_else(PoisonError::into_inner)
            .last()
            .copied()
    }
}

/// Makes the handshake with `client`, then passes bytes between it and `upstream` until both
/// have ended.
async fn pass(
    acceptor: TlsAcceptor,
    client: TcpStream,
    upstream: SocketAddr,
    kinds: Arc<Mutex<Vec<HandshakeKind>>>,
) {
    let _ = client.set_nodelay(true);
    let (Ok(mut client), Ok(mut server)) = (
        acceptor.accept(client).await,
        TcpStream::connect(upstream).await,
    ) else {
        return;
    };
    let _ = server.set_nodelay(true);
    if let Some(kind) = client.get_ref().1.handshake_kind() {
        let mut kinds = kinds.lock().unwrap_or_else(PoisonError::into_inner);
        kinds.push(kind);
    }
    let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
}

/// The cases timed here, in order.
pub const CASES: [Case; 3] = [
    Case::NewConnection,
    Case::ResumedConnection,
    Case::ConnectionAhead,
];

/// Loads `path` once as `case` says, through the proxy at `proxy` in front of `front`: how long
/// the request took, to its answer's last byte. An error if the connection was not of the
/// case's kind, or it all took longer than `guard`.
pub fn load(
    front: &TlsFront,
    proxy: SocketAddr,
    path: &str,
    case: Case,
    guard: Duration,
) -> Result<Duration> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let url = format!("https://localhost:{}{path}", proxy.port());
    // Resuming needs a new connection, so the first is not kept.
    let limits = match case {
        Case::ResumedConnection => NativeLimits::DEFAULT.with_max_connections(0),
        _ => NativeLimits::DEFAULT,
    };
    let fetcher = NativeFetcher::new(
        NativeConfig::default()
            .with_limits(limits)
            .with_roots(TrustRoots::Only(vec![front.root.clone()])),
    );
    let timed = async {
        match case {
            Case::ResumedConnection => drop(get(&fetcher, &url).await?),
            Case::ConnectionAhead => {
                let opened = fetcher.connect_ahead(&url).await;
                opened.map_err(|e| Error::new(format!("no connection ahead: {e}")))?;
            }
            _ => {}
        }
        let (took, reused) = get(&fetcher, &url).await?;
        let kind = front.last_handshake();
        let resumed = kind == Some(HandshakeKind::Resumed);
        if (resumed, reused)
            != (
                case == Case::ResumedConnection,
                case == Case::ConnectionAhead,
            )
        {
            return Err(Error::new(format!(
                "not the connection meant: handshake {kind:?}, open already: {reused}"
            )));
        }
        Ok(took)
    };
    runtime.block_on(async {
        tokio::time::timeout(guard, timed)
            .await
            .unwrap_or_else(|_| Err(Error::new(format!("no answer within {}s", guard.as_secs()))))
    })
}

/// Gets `url` as a page's request does: how long it took, and whether it went on a connection
/// that was open already.
async fn get(fetcher: &NativeFetcher, url: &str) -> Result<(Duration, bool)> {
    let failed = |e: &dyn std::fmt::Display| Error::new(format!("{url}: {e}"));
    let request = Request {
        method: Method::Get,
        url: url.to_owned(),
        headers: vec![("accept".into(), accept_level(rweb_view::vocab::LEVEL))],
        body: Vec::new(),
        credentials: Credentials::Navigation(SiteContext::SameSite),
        idempotent: false,
    };
    let start = Instant::now();
    let mut answer = fetcher.fetch(request).await.map_err(|e| failed(&e))?;
    if answer.status != 200 {
        return Err(failed(&format!("status {}", answer.status)));
    }
    while let Some(chunk) = next_chunk(&mut answer.body).await {
        chunk.map_err(|e| failed(&e))?;
    }
    Ok((start.elapsed(), answer.reused == Some(true)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::{Delay, DelayProxy};
    use std::io::{BufRead, BufReader, Write};

    /// Answers every request on every connection with `status` and a short body.
    fn plain_server(status: &'static str) -> SocketAddr {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    for line in BufReader::new(stream).lines().map_while(|l| l.ok()) {
                        if line.is_empty() {
                            let head = format!("HTTP/1.1 {status}\r\ncontent-length: 2\r\n\r\n");
                            let _ = out.write_all(format!("{head}ok").as_bytes());
                        }
                    }
                });
            }
        });
        addr
    }

    #[test]
    fn each_case_loads_on_the_connection_it_means() {
        let front = TlsFront::start(plain_server("200 OK")).unwrap();
        let proxy = DelayProxy::start(front.addr(), Delay::new(Duration::ZERO)).unwrap();
        let guard = Duration::from_secs(60);
        for (case, connections) in CASES.into_iter().zip([1, 2, 1]) {
            let before = proxy.counts().connections;
            load(&front, proxy.addr(), "/orders", case, guard).unwrap();
            assert_eq!(proxy.counts().connections - before, connections, "{case:?}");
        }
        // A case it does not time is not taken for one that it does.
        let wrong = TlsFront::start(plain_server("404 Not Found")).unwrap();
        let e = load(&wrong, wrong.addr(), "/x", Case::NewConnection, guard).unwrap_err();
        assert!(e.to_string().contains("status 404"), "{e}");
    }
}
