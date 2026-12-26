//! The example app end to end: a real server on a loopback port for what a socket proves
//! (HTTP/1.1 and HTTP/2, the start of a stream on the wire before the loader finishes,
//! graceful shutdown), and the router called directly for status and header rules.
//!
//! The frame audience is played by the protocol crate's decoder: a document page's stream is
//! its route header and its data; an interactive page's stream announces its guest module
//! first and carries the page's input.

// The guest modules (every server with interactive pages has them); the rest serves the other
// client tests.
#[allow(dead_code)]
mod support;

use std::time::Instant;

use axum::body::Body;
use bytes::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rweb::data::{DataKind, PageData};
use rweb::doc::{DocBlock, Document, InlineSpan};
use rweb::meta::{BoxFuture, LoadError, Loaded, PageMeta, Wants};
use rweb::rpc::RpcError;
use rweb_example_orders::models::{Order, OrderStatus};
use rweb_protocol::frame::{Compressed, Frame, FrameDecoder, FrameKind, FrameLimits};
use rweb_protocol::http::{RpcName, guest_path};
use rweb_protocol::route::RouteParams;
use rweb_server::AppBundle;
use rweb_server::http::{Server, ServerConfig};
use tower::ServiceExt;

const FRAMES: &str = "application/x-rweb-frame";
const BROWSER: &str = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";
const MARKDOWN: &str = "text/markdown";
const VARY: &str = "Accept, X-Rweb-Mode, X-Rweb-Purpose, X-Rweb-Guests";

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

/// The server of `bundle`'s app with `config` and the example's guest modules.
fn serve(bundle: AppBundle, config: ServerConfig) -> Server {
    let config = support::with_modules(config, &bundle);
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

fn schema_of(server: &Server, name: &str) -> String {
    server
        .schema(&RpcName::parse(name).unwrap())
        .unwrap()
        .to_string()
}

// ----- the frame audience -----

fn frames(bytes: &[u8]) -> Vec<Frame> {
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    let mut input = bytes;
    let mut out = Vec::new();
    while let Some(frame) = dec.feed(&mut input).unwrap() {
        out.push(frame);
    }
    dec.finish().unwrap();
    out
}

fn kinds(frames: &[Frame]) -> Vec<FrameKind> {
    frames.iter().map(Frame::kind).collect()
}

/// The document a stream of a document page carries.
fn document(frames: &[Frame]) -> Document {
    let Some(Frame::Document(Compressed {
        uncompressed_len,
        bytes,
    })) = frames.last()
    else {
        panic!("{frames:?}")
    };
    let raw = zstd::bulk::decompress(bytes, *uncompressed_len as usize).unwrap();
    match PageData::decode(DataKind::Document, &raw).unwrap() {
        PageData::Document(doc) => doc,
        other => panic!("{other:?}"),
    }
}

/// The text of `spans` when they are plain text with nothing HTML escapes, else `None`.
fn plain(spans: &[InlineSpan]) -> Option<String> {
    spans
        .iter()
        .map(|s| match s {
            InlineSpan::Text(t) if !t.contains(['<', '>', '&', '"', '\'']) => Some(t.as_str()),
            _ => None,
        })
        .collect()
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
    assert_eq!(parts.headers["vary"], VARY);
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
    // A document page runs nothing: no script, no boot data.
    assert!(!html.contains("<script"), "{html}");

    // The connection takes the next request only once it has seen the end of the answer itself.
    h1.ready().await.unwrap();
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
    let frames = frames(&stream);
    assert_eq!(
        kinds(&frames),
        [FrameKind::RouteHeader, FrameKind::Document]
    );
    let Frame::RouteHeader(header) = &frames[0] else {
        panic!()
    };
    assert_eq!(header.target, "/orders/{id}");
    let doc = document(&frames);
    assert_eq!(doc.title.as_deref(), Some("Order #1"));
    assert!(
        doc.blocks.iter().any(
            |b| matches!(b, DocBlock::Paragraph(s) if plain(s).as_deref() == Some("Total: $12.50"))
        ),
        "{doc:?}"
    );

    running.shut_down().await;
    for (what, took) in timings {
        eprintln!("{what}: {took:?}");
    }
}

// ----- frames -----

/// Hold the actions page's loader until the test lets it go.
static RELEASE: tokio::sync::Notify = tokio::sync::Notify::const_new();
static STARTED: tokio::sync::Notify = tokio::sync::Notify::const_new();

fn page(function: &str) -> PageMeta {
    *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.function == function)
        .unwrap()
}

fn held_load(params: RouteParams, wants: Wants) -> BoxFuture<Result<Loaded, LoadError>> {
    Box::pin(async move {
        STARTED.notify_one();
        RELEASE.notified().await;
        (page("order_actions").load)(params, wants).await
    })
}

fn failing_load(_: RouteParams, _: Wants) -> BoxFuture<Result<Loaded, LoadError>> {
    Box::pin(async { Err(LoadError::Encode("the database said: pw_9f3Kq1z".into())) })
}

fn panicking_load(_: RouteParams, _: Wants) -> BoxFuture<Result<Loaded, LoadError>> {
    Box::pin(async { panic!("loader panic at db.internal") })
}

#[tokio::test(flavor = "multi_thread")]
async fn the_module_and_route_are_on_the_wire_before_the_loader_finishes_and_shutdown_waits() {
    let held = PageMeta {
        load: held_load,
        ..page("order_actions")
    };
    let running = start(serve(bundle().with_page(held), ServerConfig::default())).await;
    let mut h1 = http1(running.addr).await;
    let res = h1
        .send_request(socket_get("/orders/2/actions", FRAMES))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let mut body = res.into_body();
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    let mut seen = Vec::new();
    // Read until the route header has arrived; the loader is still held.
    while seen.len() < 2 {
        let chunk = body.frame().await.unwrap().unwrap().into_data().unwrap();
        let mut input = &chunk[..];
        while let Some(frame) = dec.feed(&mut input).unwrap() {
            seen.push(frame.kind());
        }
    }
    STARTED.notified().await;
    assert_eq!(
        seen,
        [FrameKind::GuestModule, FrameKind::RouteHeader],
        "the module's announcement and the route header arrive while the loader waits"
    );
    // Shutting down now must still let this response finish.
    running.stop.send(()).unwrap();
    RELEASE.notify_one();
    while let Some(chunk) = body.frame().await {
        let chunk = chunk.unwrap().into_data().unwrap();
        let mut input = &chunk[..];
        while let Some(frame) = dec.feed(&mut input).unwrap() {
            seen.push(frame.kind());
        }
    }
    dec.finish().unwrap();
    assert_eq!(seen[..2], [FrameKind::GuestModule, FrameKind::RouteHeader]);
    assert!(seen.contains(&FrameKind::GuestInput), "{seen:?}");
    drop(h1);
    running.task.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_failing_loader_is_a_server_error_frame() {
    let server = server();
    // A loader's own 404 is the reader's to see.
    let reply = call(&server, get("/orders/99", FRAMES)).await;
    let frames_ = frames(&reply.body);
    assert!(
        matches!(&frames_[..], [Frame::ServerError(e)] if e.status == 404 && e.message == "there is no order 99"),
        "{frames_:?}"
    );

    // A server failure or a panic is generic: no detail leaks.
    for load in [failing_load as rweb::meta::LoadFn, panicking_load] {
        for (function, path) in [
            ("order_detail", "/orders/1"),
            ("order_actions", "/orders/1/actions"),
        ] {
            let page = PageMeta {
                load,
                ..page(function)
            };
            let server = serve(bundle().with_page(page), ServerConfig::default());
            let reply = call(&server, get(path, FRAMES)).await;
            let frames = frames(&reply.body);
            let Some(Frame::ServerError(e)) = frames.last() else {
                panic!("{frames:?}")
            };
            assert_eq!(
                (e.status, e.message.as_str()),
                (500, "the server could not load this page"),
                "{path}"
            );
            for repr in [BROWSER, MARKDOWN] {
                let reply = call(&server, get(path, repr)).await;
                assert_eq!(reply.status, StatusCode::INTERNAL_SERVER_ERROR, "{path}");
                assert!(reply.text().contains("the server could not load this page"));
                assert_no_secrets("an error page", reply.text());
            }
        }
    }
}

#[tokio::test]
async fn head_requests_and_the_retired_code_mode() {
    let server = server();
    // The mode that asked for a page's code alone is gone with the code.
    let reply = call(
        &server,
        Request::get("/orders/1/actions")
            .header("accept", FRAMES)
            .header("x-rweb-mode", "code")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);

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
        assert_eq!(reply.header("vary"), VARY);
    }
}

#[tokio::test]
async fn the_symbol_endpoint_is_gone() {
    let server = server();
    let hash = "0".repeat(64);
    for path in [
        format!("/_rweb/sym/{hash}"),
        "/_rweb/sym/".to_owned(),
        "/_rweb/other".to_owned(),
        "/_rweb".to_owned(),
    ] {
        assert_eq!(
            call(&server, get(&path, "*/*")).await.status,
            StatusCode::NOT_FOUND,
            "{path}"
        );
    }
}

#[tokio::test]
async fn page_requests_are_checked() {
    let server = server();
    let not_acceptable = call(&server, get("/orders", "image/png")).await;
    assert_eq!(not_acceptable.status, StatusCode::NOT_ACCEPTABLE);
    assert_eq!(not_acceptable.header("vary"), VARY);

    for accept in [BROWSER, MARKDOWN] {
        for path in ["/nowhere", "/orders/1/2", "/orders/abc", "/orders/99"] {
            let reply = call(&server, get(path, accept)).await;
            assert_eq!(reply.status, StatusCode::NOT_FOUND, "{path} {accept}");
            assert_eq!(reply.header("vary"), VARY);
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
    let frames_ = frames(&reply.body);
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

    for value in ["everything", "code"] {
        let req = Request::get("/orders")
            .header("accept", FRAMES)
            .header("x-rweb-mode", value)
            .body(Body::empty())
            .unwrap();
        let reply = call(&server, req).await;
        assert_eq!(
            reply.status,
            StatusCode::BAD_REQUEST,
            "x-rweb-mode: {value}"
        );
    }
}

#[tokio::test]
async fn documents_and_frames_come_from_one_load() {
    let server = server();
    // Order 2: no other test changes it.
    let html = call(&server, get("/orders/2", BROWSER)).await;
    let stream = call(&server, get("/orders/2", FRAMES)).await;
    // The HTML is written from the document the stream carries.
    let doc = document(&frames(&stream.body));
    let paragraphs: Vec<String> = doc
        .blocks
        .iter()
        .filter_map(|b| match b {
            DocBlock::Paragraph(spans) => plain(spans),
            _ => None,
        })
        .collect();
    assert!(!paragraphs.is_empty(), "{doc:?}");
    for p in &paragraphs {
        assert!(
            html.text().contains(&format!("<p>{p}</p>")),
            "{p}\n{}",
            html.text()
        );
    }
}

// ----- server functions -----

#[tokio::test]
async fn server_functions_answer_and_check_their_requests() {
    let server = server();
    let load = schema_of(&server, "orders::load_order");
    let cancel = schema_of(&server, "orders::cancel_order");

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
    let load = schema_of(&server, "orders::load_order");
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
async fn a_stale_schema_gets_a_short_409() {
    let v1 = server();
    let v1_schema = schema_of(&v1, "orders::load_order");
    // The same app with the same modules keeps its schemas: a restart makes nothing stale.
    assert_eq!(schema_of(&server(), "orders::load_order"), v1_schema);
    // The next version of the app: `Order` gained a field, and its modules were built again.
    let v2 = support::v2_server(support::load_order_v2);
    let v2_schema = schema_of(&v2, "orders::load_order");
    assert_ne!(v1_schema, v2_schema);

    let reply = call(
        &v2,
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
    // No code: the client loads the page again.
    assert_eq!(reply.header("content-type"), "text/plain; charset=utf-8");
    assert_eq!(
        reply.text(),
        "the server function changed; load the page again\n"
    );

    // The non-idempotent one says so: the client must not repeat it on its own.
    let cancel_v1 = schema_of(&v1, "orders::cancel_order");
    let reply = call(
        &v2,
        rpc_request("orders::cancel_order", &cancel_v1, Vec::new()),
    )
    .await;
    assert_eq!(reply.status, StatusCode::CONFLICT);
    assert_eq!(reply.header("x-rweb-idempotent"), "false");
}

// ----- nothing secret reaches a client -----

#[tokio::test]
async fn canary_over_real_responses() {
    let server = server();
    let mut seen = Vec::new();
    let mut modules = std::collections::BTreeSet::new();
    for path in [
        "/orders",
        "/orders/1",
        "/orders/2",
        "/orders/99",
        "/orders/1/actions",
        "/orders/1/delivery",
        "/handbook",
        "/nowhere",
    ] {
        for accept in [BROWSER, MARKDOWN, FRAMES] {
            let reply = call(&server, get(path, accept)).await;
            let what = format!("{accept} {path}");
            seen.push((what.clone(), format!("{:?}", reply.headers)));
            if accept == FRAMES {
                for frame in frames(&reply.body) {
                    if let Frame::GuestModule(m) = &frame {
                        modules.insert(m.module);
                    }
                }
            }
            seen.push((what, String::from_utf8_lossy(&reply.body).into_owned()));
        }
    }
    // The guest modules: everything a browser runs.
    assert_eq!(modules.len(), 2, "each interactive page announces its own");
    for module in modules {
        let path = guest_path(&module);
        let reply = call(&server, get(&path, "*/*")).await;
        assert_eq!(reply.status, StatusCode::OK);
        let text = String::from_utf8_lossy(&reply.body).into_owned();
        seen.push((format!("the guest module {path}"), text));
    }
    for name in ["orders::load_order", "orders::cancel_order"] {
        let reply = call(&server, rpc_request(name, "0x0000000000000001", Vec::new())).await;
        seen.push((format!("409 {name}"), format!("{:?}", reply.headers)));
        seen.push((format!("409 {name}"), reply.text().to_owned()));
    }
    for (what, text) in &seen {
        assert_no_secrets(what, text);
    }
    assert!(seen.len() > 40);
}
