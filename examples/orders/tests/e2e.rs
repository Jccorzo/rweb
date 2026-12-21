//! The example app end to end: a real server on a loopback port for what a socket proves
//! (HTTP/1.1 and HTTP/2, code on the wire before the loader finishes, graceful shutdown), and
//! the router called directly for status and header rules.
//!
//! The frame audience is played by a client made of the protocol crate and a sandboxed
//! `HotEngine`: it decodes the stream, keeps a symbol cache, assembles each module in manifest
//! order, fetches what its cache digest wrongly claimed, compiles the modules and decodes the
//! props against the types in the projected source.

// The guest module (every server with an interactive page has one); the rest serves the other
// client tests.
#[allow(dead_code)]
mod support;

use std::collections::BTreeMap;
use std::time::Instant;

use axum::body::Body;
use bytes::Bytes;
use hot_ui_test::{CompileConfig, EvalLimits, HotEngine, HotVal, WireLimits, decode_postcard};
use http_body_util::{BodyExt, Empty};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rweb::meta::{BoxFuture, LoadError, Loaded, PageMeta, Wants};
use rweb::rpc::RpcError;
use rweb_example_orders::models::{Order, OrderStatus};
use rweb_protocol::cuckoo::CacheDigest;
use rweb_protocol::frame::{Frame, FrameDecoder, FrameLimits, StreamFlags};
use rweb_protocol::hash::SymbolHash;
use rweb_protocol::http::{RpcName, symbol_path};
use rweb_protocol::payload::{CodeBundle, RouteHeader};
use rweb_protocol::route::RouteParams;
use rweb_server::http::{Server, ServerConfig};
use rweb_server::{AppBundle, BuildConfig, SourceFile, SourceSet};
use tower::ServiceExt;

const FRAMES: &str = "application/x-rweb-frame";
const BROWSER: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";
const MARKDOWN: &str = "text/markdown";

/// What must never reach a client, in any response.
const SECRETS: &[&str] = &[
    "rk_live_7Hq2M9vXc4",
    "pw_9f3Kq1z",
    "db.internal",
    "RECEIPT_KEY",
    "receipt_signature",
    "DATABASE_URL",
    "record_receipt",
    "list_orders",
    "db::",
    "receipts are signed",
];

fn bundle() -> AppBundle {
    rweb_example_orders::bundle().unwrap_or_else(|e| panic!("{e}"))
}

fn server() -> Server {
    serve(bundle(), ServerConfig::default())
}

/// The server of `bundle`'s app with `config` and the example's guest module.
fn serve(bundle: AppBundle, config: ServerConfig) -> Server {
    let config = support::with_module(config, &bundle);
    Server::new(bundle, config).unwrap()
}

// ----- requests through the router -----

struct Reply {
    status: StatusCode,
    headers: hyper::HeaderMap,
    body: Bytes,
}

impl Reply {
    fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .map(|v| v.to_str().unwrap())
            .unwrap_or_else(|| panic!("no {name} header"))
    }

    fn text(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap()
    }
}

async fn call(server: &Server, req: Request<Body>) -> Reply {
    let res = server.router().oneshot(req).await.unwrap();
    let (parts, body) = res.into_parts();
    Reply {
        status: parts.status,
        headers: parts.headers,
        body: body.collect().await.unwrap().to_bytes(),
    }
}

fn get(path: &str, accept: &str) -> Request<Body> {
    Request::get(path)
        .header("accept", accept)
        .body(Body::empty())
        .unwrap()
}

fn rpc_request(name: &str, schema: &str, body: Vec<u8>) -> Request<Body> {
    Request::post(RpcName::parse(name).unwrap().rpc_path())
        .header("content-type", "application/x-rweb-rpc")
        .header("x-rweb-schema", schema)
        .body(Body::from(body))
        .unwrap()
}

fn schema_of(bundle: &AppBundle, name: &str) -> String {
    bundle
        .schema(&RpcName::parse(name).unwrap())
        .unwrap()
        .to_string()
}

// ----- the frame audience -----

fn frames(bytes: &[u8]) -> (StreamFlags, Vec<Frame>) {
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    let mut input = bytes;
    let mut out = Vec::new();
    while let Some(frame) = dec.feed(&mut input).unwrap() {
        out.push(frame);
    }
    dec.finish().unwrap();
    (dec.flags(), out)
}

/// A client's symbol cache and what it learned from streams.
#[derive(Default)]
struct Client {
    cache: BTreeMap<SymbolHash, String>,
    /// Hashes fetched from the symbol endpoint.
    fetched: Vec<SymbolHash>,
}

/// One stream as a client takes it in.
struct Taken {
    header: RouteHeader,
    /// Bytes of the code frame on the wire, and decompressed.
    code_bytes: Option<(usize, usize)>,
    props: Option<Vec<u8>>,
    error: Option<(u16, String)>,
    /// Module name to assembled source.
    modules: Vec<(String, String)>,
}

impl Client {
    fn digest(&self) -> CacheDigest {
        let mut d = CacheDigest::default();
        for hash in self.cache.keys() {
            d.insert(hash).unwrap();
        }
        d
    }

    /// Decodes a stream, checks its code against the header, fills the cache, fetches missing
    /// items from `server` and assembles every module.
    async fn take(&mut self, server: &Server, bytes: &[u8]) -> Taken {
        let (_, frames) = frames(bytes);
        let mut frames = frames.into_iter();
        let Some(Frame::RouteHeader(header)) = frames.next() else {
            panic!("a stream starts with its route header")
        };
        let mut taken = Taken {
            header,
            code_bytes: None,
            props: None,
            error: None,
            modules: Vec::new(),
        };
        for frame in frames {
            match frame {
                Frame::CodeBundle(code) => {
                    let raw = zstd::bulk::decompress(&code.bytes, code.uncompressed_len as usize)
                        .unwrap();
                    assert_eq!(raw.len(), code.uncompressed_len as usize, "exact length");
                    let bundle = CodeBundle::decode(&raw, &FrameLimits::DEFAULT).unwrap();
                    taken.header.check_bundle(&bundle).unwrap();
                    for item in bundle.items {
                        assert!(item.hash.verifies(item.source.as_bytes()));
                        self.cache.insert(item.hash, item.source);
                    }
                    taken.code_bytes = Some((code.bytes.len(), raw.len()));
                }
                Frame::InitialProps(props) => taken.props = Some(props),
                Frame::ServerError(e) => taken.error = Some((e.status, e.message)),
                other => panic!("unexpected frame {other:?}"),
            }
        }
        for module in &taken.header.modules {
            let source = loop {
                match module.assemble(|h| self.cache.get(h).map(String::as_str)) {
                    Ok(source) => break source,
                    Err(missing) => {
                        for hash in missing.0 {
                            let reply = call(server, get(&symbol_path(&hash), "text/plain")).await;
                            assert_eq!(reply.status, StatusCode::OK);
                            assert_eq!(
                                reply.header("cache-control"),
                                "public, max-age=31536000, immutable"
                            );
                            assert!(hash.verifies(&reply.body));
                            self.cache.insert(hash, reply.text().to_owned());
                            self.fetched.push(hash);
                        }
                    }
                }
            };
            taken.modules.push((module.name.clone(), source));
        }
        taken
    }
}

/// Compiles the modules on a sandboxed engine and decodes `props` as `module::ty`.
fn compile_and_decode(
    modules: &[(String, String)],
    props: &[u8],
    module: &str,
    ty: &str,
) -> HotVal {
    let mut engine = HotEngine::with_config(EvalLimits::DEFAULT, CompileConfig::sandboxed());
    for (name, source) in modules {
        engine
            .upsert_module(name, source)
            .unwrap_or_else(|e| panic!("module {name}: {e:?}\n{source}"));
    }
    for (name, source) in modules {
        engine
            .compile_all(name)
            .unwrap_or_else(|e| panic!("module {name}: {e:?}\n{source}"));
    }
    engine.with_types(|reg| {
        let id = reg
            .lookup(module, ty)
            .unwrap_or_else(|| panic!("no type {module}::{ty}"));
        decode_postcard(reg, id, props, &WireLimits::DEFAULT).unwrap()
    })
}

fn assert_no_secrets(what: &str, text: &str) {
    for secret in SECRETS {
        assert!(
            !text.contains(secret),
            "{what} contains `{secret}`:\n{text}"
        );
    }
}

// ----- over a real socket -----

type Sender = hyper::client::conn::http1::SendRequest<Empty<Bytes>>;

async fn http1(addr: std::net::SocketAddr) -> Sender {
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(conn);
    sender
}

async fn http2(
    addr: std::net::SocketAddr,
) -> hyper::client::conn::http2::SendRequest<Empty<Bytes>> {
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let (sender, conn) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(stream))
            .await
            .unwrap();
    tokio::spawn(conn);
    sender
}

fn socket_get(path: &str, accept: &str) -> Request<Empty<Bytes>> {
    Request::get(path)
        .header("host", "localhost")
        .header("accept", accept)
        .body(Empty::new())
        .unwrap()
}

async fn collect(res: Response<hyper::body::Incoming>) -> (hyper::http::response::Parts, Bytes) {
    let (parts, body) = res.into_parts();
    (parts, body.collect().await.unwrap().to_bytes())
}

/// A server on an ephemeral loopback port, and the way to stop it.
struct Running {
    addr: std::net::SocketAddr,
    stop: tokio::sync::oneshot::Sender<()>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

async fn start(server: Server) -> Running {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(async move {
        server
            .serve(listener, async {
                let _ = stopped.await;
            })
            .await
    });
    Running { addr, stop, task }
}

impl Running {
    async fn shut_down(self) {
        self.stop.send(()).unwrap();
        self.task.await.unwrap().unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn three_audiences_over_http1_and_http2() {
    let server = server();
    let running = start(server.clone()).await;
    let mut timings = Vec::new();

    let mut h1 = http1(running.addr).await;
    let t = Instant::now();
    let (parts, html) = collect(
        h1.send_request(socket_get("/orders/1", BROWSER))
            .await
            .unwrap(),
    )
    .await;
    timings.push(("HTML over HTTP/1.1", t.elapsed()));
    let html = std::str::from_utf8(&html).unwrap();
    assert_eq!(parts.status, StatusCode::OK);
    assert_eq!(parts.headers["content-type"], "text/html; charset=utf-8");
    assert_eq!(
        parts.headers["vary"],
        "Accept, X-Rweb-Mode, X-Rweb-Cache, X-Rweb-Data, X-Rweb-Purpose, X-Rweb-Guests"
    );
    assert!(html.starts_with("<!DOCTYPE html>"), "{html}");
    assert!(html.contains("<title>Order #1</title>"), "{html}");
    assert!(
        html.contains("<meta property=\"og:title\" content=\"Order #1\">"),
        "{html}"
    );
    assert!(html.contains("<h1>Order #1</h1>"), "{html}");
    assert!(
        html.contains("<td style=\"text-align:left\">Notebook</td>"),
        "{html}"
    );
    assert!(html.contains("<p>Total: $12.50</p>"), "{html}");
    // A document page runs no code: no script, no boot data.
    assert!(!html.contains("<script"), "{html}");

    let t = Instant::now();
    let (parts, md) = collect(
        h1.send_request(socket_get("/orders", MARKDOWN))
            .await
            .unwrap(),
    )
    .await;
    timings.push(("Markdown over HTTP/1.1", t.elapsed()));
    assert_eq!(parts.status, StatusCode::OK);
    assert_eq!(
        parts.headers["content-type"],
        "text/markdown; charset=utf-8"
    );
    let md = std::str::from_utf8(&md).unwrap();
    assert!(
        md.starts_with("# Orders\n\n4 orders.\n\n| Order | Customer | Total | Status |\n"),
        "{md}"
    );
    assert!(md.contains("| #2 | Grace | $39.99 | closed |"), "{md}");

    let mut h2 = http2(running.addr).await;
    let t = Instant::now();
    let res = h2
        .send_request(
            Request::get(format!("http://{}/orders/1", running.addr))
                .header("accept", FRAMES)
                .body(Empty::new())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.version(), hyper::Version::HTTP_2);
    let (parts, stream) = collect(res).await;
    timings.push(("frames over HTTP/2", t.elapsed()));
    assert_eq!(parts.status, StatusCode::OK);
    assert_eq!(parts.headers["content-type"], FRAMES);
    let mut client = Client::default();
    let taken = client.take(&server, &stream).await;
    assert_eq!(taken.header.target, "/orders/{id}");
    let entry = taken.header.entry.clone().unwrap();
    assert_eq!(
        (entry.module.as_str(), entry.function.as_str()),
        ("orders", "order_detail")
    );
    assert!(
        client.fetched.is_empty(),
        "a cold client gets every item in the stream"
    );
    let props = taken.props.clone().unwrap();
    let order = compile_and_decode(&taken.modules, &props, "models", "Order");
    assert_eq!(order.field("id").and_then(HotVal::as_int), Some(1));
    assert_eq!(
        order.field("customer").and_then(HotVal::as_str),
        Some("Ada")
    );
    let source: String = taken.modules.iter().map(|(_, s)| s.as_str()).collect();
    assert!(
        source.contains("pub fn order_detail(order: &Order) -> Document"),
        "{source}"
    );
    assert!(
        !source.contains("load_order"),
        "the page does not call its loader, so its client has no stub for it:\n{source}"
    );

    running.shut_down().await;
    for (what, took) in timings {
        eprintln!("{what}: {took:?}");
    }
}

// ----- frames -----

/// Hold the detail page's loader until the test lets it go.
static RELEASE: tokio::sync::Notify = tokio::sync::Notify::const_new();
static STARTED: tokio::sync::Notify = tokio::sync::Notify::const_new();

fn detail_page() -> PageMeta {
    *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.function == "order_detail")
        .unwrap()
}

fn held_load(params: RouteParams, wants: Wants) -> BoxFuture<Result<Loaded, LoadError>> {
    Box::pin(async move {
        STARTED.notify_one();
        RELEASE.notified().await;
        (detail_page().load)(params, wants).await
    })
}

fn failing_load(_: RouteParams, _: Wants) -> BoxFuture<Result<Loaded, LoadError>> {
    Box::pin(async { Err(LoadError::Encode("the database said: pw_9f3Kq1z".into())) })
}

fn panicking_load(_: RouteParams, _: Wants) -> BoxFuture<Result<Loaded, LoadError>> {
    Box::pin(async { panic!("loader panic at db.internal") })
}

#[tokio::test(flavor = "multi_thread")]
async fn code_is_on_the_wire_before_the_loader_finishes_and_shutdown_waits_for_it() {
    let held = PageMeta {
        load: held_load,
        ..detail_page()
    };
    let running = start(serve(bundle().with_page(held), ServerConfig::default())).await;
    let mut h1 = http1(running.addr).await;
    let res = h1
        .send_request(socket_get("/orders/2", FRAMES))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let mut body = res.into_body();
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    let mut kinds = Vec::new();
    // Read until the code frame has arrived; the loader is still held.
    while kinds.len() < 2 {
        let chunk = body.frame().await.unwrap().unwrap().into_data().unwrap();
        let mut input = &chunk[..];
        while let Some(frame) = dec.feed(&mut input).unwrap() {
            kinds.push(frame.kind());
        }
    }
    STARTED.notified().await;
    assert_eq!(
        format!("{kinds:?}"),
        "[RouteHeader, CodeBundle]",
        "route header and code arrive while the loader waits"
    );
    // Shutting down now must still let this response finish.
    running.stop.send(()).unwrap();
    RELEASE.notify_one();
    let mut props = None;
    while let Some(chunk) = body.frame().await {
        let chunk = chunk.unwrap().into_data().unwrap();
        let mut input = &chunk[..];
        while let Some(frame) = dec.feed(&mut input).unwrap() {
            kinds.push(frame.kind());
            if let Frame::InitialProps(p) = frame {
                props = Some(p);
            }
        }
    }
    dec.finish().unwrap();
    assert_eq!(
        format!("{kinds:?}"),
        "[RouteHeader, CodeBundle, InitialProps]"
    );
    let order: Order = postcard::from_bytes(&props.unwrap()).unwrap();
    assert_eq!(order.customer, "Grace");
    drop(h1);
    running.task.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_failing_loader_after_the_code_is_a_server_error_frame() {
    let server = server();
    let mut client = Client::default();
    // A loader's own 404 is the reader's to see.
    let reply = call(&server, get("/orders/99", FRAMES)).await;
    assert_eq!(
        reply.status,
        StatusCode::OK,
        "the status went out with the code"
    );
    let taken = client.take(&server, &reply.body).await;
    assert!(taken.code_bytes.is_some());
    assert_eq!(taken.props, None);
    assert_eq!(taken.error, Some((404, "there is no order 99".to_owned())));

    // A server failure or a panic is generic: no detail leaks.
    for load in [failing_load as rweb::meta::LoadFn, panicking_load] {
        let page = PageMeta {
            load,
            ..detail_page()
        };
        let server = serve(bundle().with_page(page), ServerConfig::default());
        let reply = call(&server, get("/orders/1", FRAMES)).await;
        let (_, frames) = frames(&reply.body);
        let Some(Frame::ServerError(e)) = frames.last() else {
            panic!("{frames:?}")
        };
        assert_eq!(
            (e.status, e.message.as_str()),
            (500, "the server could not load this page")
        );
        for repr in [BROWSER, MARKDOWN] {
            let reply = call(&server, get("/orders/1", repr)).await;
            assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR);
            assert!(reply.text().contains("the server could not load this page"));
            assert_no_secrets("an error page", reply.text());
        }
    }
}

#[tokio::test]
async fn code_only_mode_and_head() {
    let server = server();
    let reply = call(
        &server,
        Request::get("/orders/1")
            .header("accept", FRAMES)
            .header("x-rweb-mode", "code")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    let (flags, frames) = frames(&reply.body);
    assert!(flags.contains(StreamFlags::CODE_ONLY));
    assert_eq!(frames.len(), 2, "route header and code, no props");

    for accept in [FRAMES, BROWSER, MARKDOWN] {
        let reply = call(
            &server,
            Request::head("/orders/1")
                .header("accept", accept)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(reply.status, StatusCode::OK, "{accept}");
        assert!(reply.body.is_empty(), "{accept}");
        assert_eq!(
            reply.header("vary"),
            "Accept, X-Rweb-Mode, X-Rweb-Cache, X-Rweb-Data, X-Rweb-Purpose, X-Rweb-Guests"
        );
    }
}

#[tokio::test]
async fn the_cache_digest_reduces_the_bundle() {
    let server = server();
    let mut client = Client::default();
    let cold = call(&server, get("/orders/1", FRAMES)).await;
    let first = client.take(&server, &cold.body).await;
    let (cold_wire, cold_raw) = first.code_bytes.unwrap();

    // Warm: the client holds everything; the stream has no code frame and every item is
    // announced as not bundled.
    let warm = call(
        &server,
        Request::get("/orders/1")
            .header("accept", FRAMES)
            .header("x-rweb-cache", client.digest().to_header())
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let (flags, _) = frames(&warm.body);
    assert!(flags.contains(StreamFlags::SYMBOL_SLICED));
    let second = client.take(&server, &warm.body).await;
    assert_eq!(second.code_bytes, None);
    assert!(
        second
            .header
            .modules
            .iter()
            .flat_map(|m| &m.items)
            .all(|i| !i.bundled)
    );
    assert_eq!(second.modules, first.modules);
    assert!(client.fetched.is_empty());

    // The list page shares the models with the detail page: only what is new is sent.
    let list = call(
        &server,
        Request::get("/orders")
            .header("accept", FRAMES)
            .header("x-rweb-cache", client.digest().to_header())
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let partial = client.take(&server, &list.body).await;
    let (partial_wire, partial_raw) = partial.code_bytes.unwrap();
    assert!(partial_raw < cold_raw);
    let props = partial.props.clone().unwrap();
    let list_val = compile_and_decode(&partial.modules, &props, "models", "OrderList");
    assert!(list_val.field("orders").is_some());

    eprintln!(
        "/orders/1 stream: {} bytes, code {cold_raw} bytes raw, {cold_wire} zstd; warm: {} bytes of stream; \
         /orders after /orders/1: {partial_raw} raw, {partial_wire} zstd",
        cold.body.len(),
        warm.body.len()
    );
}

#[tokio::test]
async fn a_digest_false_positive_is_fetched_from_the_symbol_endpoint() {
    let server = server();
    // A digest that claims the first item of every module, which this client does not have:
    // what a false positive looks like from the client's side.
    let probe = call(&server, get("/orders/1", FRAMES)).await;
    let (_, frames) = frames(&probe.body);
    let Some(Frame::RouteHeader(header)) = frames.first() else {
        panic!()
    };
    let mut digest = CacheDigest::default();
    let claimed: Vec<SymbolHash> = header.modules.iter().map(|m| m.items[0].hash).collect();
    for hash in &claimed {
        digest.insert(hash).unwrap();
    }
    let reply = call(
        &server,
        Request::get("/orders/1")
            .header("accept", FRAMES)
            .header("x-rweb-cache", digest.to_header())
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let mut client = Client::default();
    let taken = client.take(&server, &reply.body).await;
    assert_eq!(client.fetched, claimed);
    let order = compile_and_decode(
        &taken.modules,
        taken.props.as_ref().unwrap(),
        "models",
        "Order",
    );
    assert_eq!(order.field("id").and_then(HotVal::as_int), Some(1));
}

#[tokio::test]
async fn the_symbol_endpoint() {
    let server = server();
    let (hash, source) = {
        let b = server.bundle();
        let (h, s) = b.client().symbols().next().unwrap();
        (*h, s.to_string())
    };
    let reply = call(&server, get(&symbol_path(&hash), "*/*")).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.text(), source);
    assert_eq!(
        reply.header("content-type"),
        rweb_protocol::http::MEDIA_SYMBOL
    );
    assert_eq!(
        reply.header("cache-control"),
        "public, max-age=31536000, immutable"
    );
    let etag = reply.header("etag").to_owned();

    let again = call(
        &server,
        Request::get(symbol_path(&hash))
            .header("if-none-match", &etag)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);
    assert!(again.body.is_empty());

    // Unknown, and server-only, hashes are not there.
    let unknown = SymbolHash::of(b"pub fn nowhere() {}");
    let secret = SymbolHash::of(b"const RECEIPT_KEY: &str = \"rk_live_7Hq2M9vXc4\";");
    for hash in [unknown, secret] {
        let reply = call(&server, get(&symbol_path(&hash), "*/*")).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
    }
    for path in ["/_rweb/sym/zz", "/_rweb/sym/", "/_rweb/other", "/_rweb"] {
        assert_eq!(
            call(&server, get(path, "*/*")).await.status,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
    let post = Request::post(symbol_path(&hash))
        .body(Body::empty())
        .unwrap();
    let reply = call(&server, post).await;
    assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(reply.header("allow"), "GET, HEAD");
}

#[tokio::test]
async fn page_requests_are_checked() {
    let server = server();
    let not_acceptable = call(&server, get("/orders", "image/png")).await;
    assert_eq!(not_acceptable.status, StatusCode::NOT_ACCEPTABLE);
    assert_eq!(
        not_acceptable.header("vary"),
        "Accept, X-Rweb-Mode, X-Rweb-Cache, X-Rweb-Data, X-Rweb-Purpose, X-Rweb-Guests"
    );

    for accept in [BROWSER, MARKDOWN] {
        for path in ["/nowhere", "/orders/1/2", "/orders/abc", "/orders/99"] {
            let reply = call(&server, get(path, accept)).await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND, "{path} {accept}");
            assert_eq!(
                reply.header("vary"),
                "Accept, X-Rweb-Mode, X-Rweb-Cache, X-Rweb-Data, X-Rweb-Purpose, X-Rweb-Guests"
            );
        }
    }
    let missing = call(&server, get("/orders/99", BROWSER)).await;
    assert!(
        missing.text().contains("there is no order 99"),
        "{}",
        missing.text()
    );
    let reply = call(&server, get("/nowhere", FRAMES)).await;
    assert_eq!(reply.status, StatusCode::NOT_FOUND);
    let (_, frames_) = frames(&reply.body);
    assert!(matches!(&frames_[..], [Frame::ServerError(e)] if e.status == 404));

    let bad_escape = call(&server, get("/orders/%FF", BROWSER)).await;
    assert_eq!(bad_escape.status, StatusCode::BAD_REQUEST);

    let post = Request::post("/orders")
        .header("accept", BROWSER)
        .body(Body::empty())
        .unwrap();
    let reply = call(&server, post).await;
    assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(reply.header("allow"), "GET, HEAD");

    for (name, value) in [
        ("x-rweb-mode", "everything"),
        ("x-rweb-cache", "not base64!"),
        ("x-rweb-cache", "AAAA"),
    ] {
        let req = Request::get("/orders")
            .header("accept", FRAMES)
            .header(name, value)
            .body(Body::empty())
            .unwrap();
        let reply = call(&server, req).await;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{name}: {value}");
    }
    let oversized = "A".repeat(64 * 1024);
    let req = Request::get("/orders")
        .header("accept", FRAMES)
        .header("x-rweb-cache", oversized)
        .body(Body::empty())
        .unwrap();
    assert_eq!(call(&server, req).await.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn documents_props_and_frames_come_from_one_load() {
    let server = server();
    // Order 2: no other test changes it.
    let html = call(&server, get("/orders/2", BROWSER)).await;
    let stream = call(&server, get("/orders/2", FRAMES)).await;
    let (_, frames) = frames(&stream.body);
    let Some(Frame::InitialProps(props)) = frames.last() else {
        panic!()
    };
    // The HTML is written from the props the stream carries.
    let order: Order = postcard::from_bytes(props).unwrap();
    assert!(
        html.text()
            .contains(&format!("{} ordered this.", order.customer))
    );
    assert!(
        html.text().contains(&format!(
            "Total: ${}.{:02}",
            order.total_cents() / 100,
            order.total_cents() % 100
        )),
        "{}",
        html.text()
    );
}

// ----- server functions -----

#[tokio::test]
async fn server_functions_answer_and_check_their_requests() {
    let server = server();
    let bundle = server.bundle();
    let load = schema_of(bundle, "orders::load_order");
    let cancel = schema_of(bundle, "orders::cancel_order");

    let reply = call(
        &server,
        rpc_request(
            "orders::load_order",
            &load,
            postcard::to_allocvec(&(2u64,)).unwrap(),
        ),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header("content-type"), "application/x-rweb-rpc");
    assert_eq!(reply.header("x-rweb-idempotent"), "true");
    assert_eq!(reply.header("x-rweb-schema"), load);
    let order: Result<Order, RpcError> = postcard::from_bytes(&reply.body).unwrap();
    assert!(matches!(order.unwrap().status, OrderStatus::Shipped { .. }));

    let reply = call(
        &server,
        rpc_request(
            "orders::cancel_order",
            &cancel,
            postcard::to_allocvec(&(3u64,)).unwrap(),
        ),
    )
    .await;
    assert_eq!(reply.header("x-rweb-idempotent"), "false");
    let order: Result<Order, RpcError> = postcard::from_bytes(&reply.body).unwrap();
    assert_eq!(order.unwrap().status, OrderStatus::Cancelled);
    assert_no_secrets(
        "a server function's answer",
        &String::from_utf8_lossy(&reply.body),
    );

    // The guard is in the write: a second cancel is refused by the function.
    let reply = call(
        &server,
        rpc_request(
            "orders::cancel_order",
            &cancel,
            postcard::to_allocvec(&(3u64,)).unwrap(),
        ),
    )
    .await;
    let order: Result<Order, RpcError> = postcard::from_bytes(&reply.body).unwrap();
    assert!(
        matches!(order, Err(RpcError::Server { status: 409, .. })),
        "{order:?}"
    );

    let get = Request::get(RpcName::parse("orders::load_order").unwrap().rpc_path())
        .body(Body::empty())
        .unwrap();
    let reply = call(&server, get).await;
    assert_eq!(reply.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(reply.header("allow"), "POST");

    let unknown = rpc_request("orders::delete_everything", &load, Vec::new());
    assert_eq!(call(&server, unknown).await.status, StatusCode::NOT_FOUND);
    let not_listed = rpc_request("orders::receipt_signature", &load, Vec::new());
    assert_eq!(
        call(&server, not_listed).await.status,
        StatusCode::NOT_FOUND
    );

    let wrong_type = Request::post(RpcName::parse("orders::load_order").unwrap().rpc_path())
        .header("content-type", "application/json")
        .header("x-rweb-schema", &load)
        .body(Body::from("{}"))
        .unwrap();
    assert_eq!(
        call(&server, wrong_type).await.status,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );

    let no_schema = Request::post(RpcName::parse("orders::load_order").unwrap().rpc_path())
        .header("content-type", "application/x-rweb-rpc")
        .body(Body::from(vec![2]))
        .unwrap();
    assert_eq!(
        call(&server, no_schema).await.status,
        StatusCode::BAD_REQUEST
    );
    let bad_schema = rpc_request("orders::load_order", "0xNOPE", vec![2]);
    assert_eq!(
        call(&server, bad_schema).await.status,
        StatusCode::BAD_REQUEST
    );

    // Arguments that do not decode: a generic 400, nothing about the decoder.
    let garbage = call(
        &server,
        rpc_request("orders::load_order", &load, vec![0xff; 12]),
    )
    .await;
    assert_eq!(garbage.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        garbage.text(),
        "the request body does not decode as this function's arguments\n"
    );
}

#[tokio::test]
async fn server_function_bodies_are_limited() {
    let server = serve(bundle(), ServerConfig::default().with_rpc_body_limit(16));
    let load = schema_of(server.bundle(), "orders::load_order");
    let declared = rpc_request("orders::load_order", &load, vec![1; 17]);
    assert_eq!(
        call(&server, declared).await.status,
        StatusCode::PAYLOAD_TOO_LARGE
    );

    // A body without a length is cut off at the limit as it streams.
    let chunks = Chunks([Bytes::from(vec![1u8; 10]), Bytes::from(vec![1u8; 10])].into());
    let streamed = Request::post(RpcName::parse("orders::load_order").unwrap().rpc_path())
        .header("content-type", "application/x-rweb-rpc")
        .header("x-rweb-schema", &load)
        .body(Body::new(chunks))
        .unwrap();
    assert_eq!(
        call(&server, streamed).await.status,
        StatusCode::PAYLOAD_TOO_LARGE
    );

    // The schema is checked before the body is read: a stale caller with a huge body gets 409.
    let stale = rpc_request("orders::load_order", "0x0000000000000001", vec![1; 1 << 20]);
    assert_eq!(call(&server, stale).await.status, StatusCode::CONFLICT);

    // Decode limits apply to the arguments.
    let tight = serve(
        bundle(),
        ServerConfig::default()
            .with_decode_limits(rweb::rpc::DecodeLimits::DEFAULT.with_max_values(0)),
    );
    let reply = call(
        &tight,
        rpc_request(
            "orders::load_order",
            &load,
            postcard::to_allocvec(&(1u64,)).unwrap(),
        ),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
}

/// A body of chunks with no declared length.
struct Chunks(std::collections::VecDeque<Bytes>);

impl http_body::Body for Chunks {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
        std::task::Poll::Ready(self.0.pop_front().map(|b| Ok(http_body::Frame::data(b))))
    }
}

#[tokio::test]
async fn a_stale_schema_gets_409_and_the_new_code() {
    let v1 = bundle();
    let v1_schema = schema_of(&v1, "orders::load_order");
    // The next version of the app: `Order` gained a field.
    let sources = rweb_example_orders::sources();
    let files = sources.files().map(|f| {
        if f.path == "src/models.rs" {
            let text = f.text.replace(
                "    /// What was ordered.\n    pub lines: Vec<OrderLine>,\n",
                "    /// What was ordered.\n    pub lines: Vec<OrderLine>,\n    /// A note for the courier.\n    pub note: String,\n",
            );
            assert_ne!(text, f.text);
            SourceFile::new(f.path.to_string(), text)
        } else {
            f.clone()
        }
    });
    let v2_sources = SourceSet::new(sources.root(), files.collect::<Vec<_>>());
    let v2 = AppBundle::new(
        &v2_sources,
        &BuildConfig::default(),
        rweb_example_orders::manifest(),
    )
    .unwrap();
    let v2_schema = schema_of(&v2, "orders::load_order");
    assert_ne!(v1_schema, v2_schema);
    let server = serve(v2, ServerConfig::default());

    let reply = call(
        &server,
        rpc_request(
            "orders::load_order",
            &v1_schema,
            postcard::to_allocvec(&(1u64,)).unwrap(),
        ),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert_eq!(reply.header("x-rweb-schema"), v2_schema);
    assert_eq!(
        reply.header("x-rweb-idempotent"),
        "true",
        "the client may retry this one"
    );
    assert_eq!(reply.header("content-type"), FRAMES);
    let (flags, _) = frames(&reply.body);
    assert!(flags.contains(StreamFlags::CODE_ONLY));
    let mut client = Client::default();
    let taken = client.take(&server, &reply.body).await;
    assert_eq!(taken.header.target, "orders::load_order");
    assert_eq!(taken.header.entry, None);
    assert_eq!(taken.props, None);
    let source: String = taken.modules.iter().map(|(_, s)| s.as_str()).collect();
    assert!(source.contains("pub note: String"), "{source}");
    assert!(
        source.contains(&format!("{v2_schema}u64")),
        "the stub carries the new schema:\n{source}"
    );
    assert!(
        !source.contains("order_detail"),
        "only what the stub needs:\n{source}"
    );
    let mut engine = HotEngine::with_config(EvalLimits::DEFAULT, CompileConfig::sandboxed());
    for (name, source) in &taken.modules {
        engine.upsert_module(name, source).unwrap();
    }
    for (name, _) in &taken.modules {
        engine.compile_all(name).unwrap();
    }

    // The non-idempotent one says so: the client must not repeat it on its own.
    let cancel_v1 = schema_of(&v1, "orders::cancel_order");
    let reply = call(
        &server,
        rpc_request("orders::cancel_order", &cancel_v1, Vec::new()),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert_eq!(reply.header("x-rweb-idempotent"), "false");

    // With the digest of what it holds, the upgrade sends only what changed.
    let mut warm = Client::default();
    let page = call(
        &serve(bundle(), ServerConfig::default()),
        get("/orders/1", FRAMES),
    )
    .await;
    warm.take(&server, &page.body).await;
    let req = Request::post(RpcName::parse("orders::load_order").unwrap().rpc_path())
        .header("content-type", "application/x-rweb-rpc")
        .header("x-rweb-schema", &v1_schema)
        .header("x-rweb-cache", warm.digest().to_header())
        .body(Body::from(postcard::to_allocvec(&(1u64,)).unwrap()))
        .unwrap();
    let reply = call(&server, req).await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    let upgrade = warm.take(&server, &reply.body).await;
    let bundled = upgrade.header.bundled().len();
    let total: usize = upgrade.header.modules.iter().map(|m| m.items.len()).sum();
    assert!(bundled < total, "{bundled} of {total} items sent");
}

// ----- nothing secret reaches a client -----

#[tokio::test]
async fn canary_over_real_responses() {
    let server = server();
    let mut seen = Vec::new();
    for path in [
        "/orders",
        "/orders/1",
        "/orders/2",
        "/orders/99",
        "/nowhere",
    ] {
        for accept in [BROWSER, MARKDOWN, FRAMES] {
            let reply = call(&server, get(path, accept)).await;
            let what = format!("{accept} {path}");
            seen.push((what.clone(), false, format!("{:?}", reply.headers)));
            if accept == FRAMES && path != "/nowhere" {
                let mut client = Client::default();
                let taken = client.take(&server, &reply.body).await;
                for (_, source) in taken.modules {
                    seen.push((what.clone(), true, source));
                }
                let props = String::from_utf8_lossy(&taken.props.unwrap_or_default()).into_owned();
                seen.push((what, false, props));
            } else if accept == FRAMES {
                seen.push((
                    what,
                    false,
                    String::from_utf8_lossy(&reply.body).into_owned(),
                ));
            } else {
                seen.push((what, false, reply.text().to_owned()));
            }
        }
    }
    for name in ["orders::load_order", "orders::cancel_order"] {
        let reply = call(&server, rpc_request(name, "0x0000000000000001", Vec::new())).await;
        let mut client = Client::default();
        let taken = client.take(&server, &reply.body).await;
        let text: String = taken.modules.into_iter().map(|(_, s)| s).collect();
        seen.push((format!("409 {name}"), false, format!("{:?}", reply.headers)));
        seen.push((format!("409 {name}"), true, text));
    }
    for (hash, _) in server.bundle().client().symbols() {
        let reply = call(&server, get(&symbol_path(hash), "*/*")).await;
        seen.push((symbol_path(hash), true, reply.text().to_owned()));
    }
    for (what, code, text) in &seen {
        assert_no_secrets(what, text);
        if *code {
            assert!(
                !text.contains("//"),
                "no comments reach clients: {what}\n{text}"
            );
        }
    }
    assert!(seen.len() > 20);
}
