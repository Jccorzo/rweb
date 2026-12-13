//! The end-to-end gate: the example app's real server on a loopback port, and the real client
//! runtime (`NativeFetcher`, plain HTTP to loopback) as the client, for one URL, `/orders/42`.
//!
//! 1. The frame stream: route header and code are on the wire before the props, and a runtime
//!    tab's first rendered tree is the order's page (the time to it is measured and printed).
//! 2. Markdown: a Markdown document with the order in it.
//! 3. HTML: semantic HTML that varies on `Accept`, whose boot data holds the same props as the
//!    frame stream, and which loads the wasm shell only when the server has one.
//! 4. No server-only token in any source text a client receives.
//! 5. Schema skew: a server updated under a running interactive page answers its next call with
//!    `409` and code only; the tab upgrades in place, its keyed state migrates, and the call's
//!    result shows.
//!
//! Every wait is on an event (a future, a notify); each await that could hang on a regression
//! is wrapped in [`guard`], which fails with the step's name after 30 s. Times are printed,
//! never asserted.

#[path = "../../../examples/orders/tests/support/mod.rs"]
mod support;

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper::StatusCode;
use hyper_util::rt::TokioIo;
use rweb::doc::Document;
use rweb::meta::{BoxFuture, HandlerError};
use rweb::rpc::DecodeLimits;
use rweb_example_orders::models::{Order, OrderLine, OrderStatus, money};
use rweb_example_orders::orders;
use rweb_protocol::frame::{Frame, FrameDecoder, FrameKind, FrameLimits, StreamFlags};
use rweb_protocol::hash::SymbolHash;
use rweb_protocol::http::{
    MEDIA_FRAME, MEDIA_HTML, MEDIA_MARKDOWN, RpcName, STATUS_SCHEMA_CONFLICT, symbol_path,
};
use rweb_protocol::payload::{CodeBundle, RouteHeader};
use rweb_runtime::native::NativeFetcher;
use rweb_runtime::tab::{Notice, PageOutput, View};
use rweb_runtime::transport::{self, FetchError, Fetcher, LocalFuture, Request, Response};
use rweb_runtime::tree::{TreeElement, TreeTab};
use rweb_server::http::{Server, ServerConfig};
use rweb_server::shell::ShellAssets;
use support::{NOTE, Running, load_order_v2, runtime, server, v2_server};

/// The page under test.
const PATH: &str = "/orders/42";

/// How long a step may take before the test calls it hung. A deadlock guard, not a timing
/// assertion: every step finishes in milliseconds.
const HUNG: Duration = Duration::from_secs(30);

/// Awaits `fut`, failing the test with `step` if it has not finished after [`HUNG`].
async fn guard<T>(step: &str, fut: impl Future<Output = T>) -> T {
    tokio::time::timeout(HUNG, fut)
        .await
        .unwrap_or_else(|_| panic!("deadlock guard: `{step}` did not finish within {HUNG:?}"))
}

/// Order 42 as the example's store seeds it, written out here so the test does not read the
/// expectation from the system under test.
fn order_42() -> Order {
    let line = |sku: &str, quantity, unit_cents| OrderLine {
        sku: sku.to_owned(),
        quantity,
        unit_cents,
    };
    Order {
        id: 42,
        customer: "Barbara".to_owned(),
        status: OrderStatus::Open,
        lines: vec![line("Stapler", 1, 1250), line("Paper clips", 3, 199)],
    }
}

// ----- plain HTTP over the socket -----

/// One response, its body as the chunks it arrived in.
struct Reply {
    status: StatusCode,
    headers: hyper::HeaderMap,
    chunks: Vec<Bytes>,
}

impl Reply {
    fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .map(|v| v.to_str().unwrap())
            .unwrap_or_else(|| panic!("no {name} header"))
    }

    fn body(&self) -> Vec<u8> {
        self.chunks.concat()
    }

    fn text(&self) -> String {
        String::from_utf8(self.body()).unwrap()
    }

    /// Whether `Vary` lists `name`.
    fn varies_on(&self, name: &str) -> bool {
        self.header("vary")
            .split(',')
            .any(|v| v.trim().eq_ignore_ascii_case(name))
    }
}

/// `GET path` with `Accept: accept` on a new HTTP/1.1 connection to `running`.
async fn get(running: &Running, path: &str, accept: &str) -> Reply {
    let stream = tokio::net::TcpStream::connect(running.addr).await.unwrap();
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(conn);
    let req = hyper::Request::get(path)
        .header("host", running.addr.to_string())
        .header("accept", accept)
        .body(Empty::<Bytes>::new())
        .unwrap();
    let res = sender.send_request(req).await.unwrap();
    let (parts, mut body) = res.into_parts();
    let mut chunks = Vec::new();
    while let Some(frame) = body.frame().await {
        if let Ok(data) = frame.unwrap().into_data() {
            chunks.push(data);
        }
    }
    Reply {
        status: parts.status,
        headers: parts.headers,
        chunks,
    }
}

// ----- frame streams -----

/// A frame stream as a client takes it in.
struct Stream {
    flags: StreamFlags,
    /// Every frame's kind, in the order the bytes carried them, with the index of the chunk
    /// its last byte arrived in.
    kinds: Vec<(FrameKind, usize)>,
    header: RouteHeader,
    bundle: Option<CodeBundle>,
    props: Option<Vec<u8>>,
}

/// Decodes a stream chunk by chunk, checks its code bundle against the header and every item
/// against its hash.
fn decode(chunks: &[Bytes]) -> Stream {
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    let mut frames = Vec::new();
    for (i, chunk) in chunks.iter().enumerate() {
        let mut input = &chunk[..];
        while let Some(frame) = dec.feed(&mut input).unwrap() {
            frames.push((frame, i));
        }
    }
    dec.finish().unwrap();
    let kinds = frames.iter().map(|(f, i)| (f.kind(), *i)).collect();
    let mut frames = frames.into_iter().map(|(f, _)| f);
    let Some(Frame::RouteHeader(header)) = frames.next() else {
        panic!("a stream starts with its route header")
    };
    let mut stream = Stream {
        flags: dec.flags(),
        kinds,
        header,
        bundle: None,
        props: None,
    };
    for frame in frames {
        match frame {
            Frame::CodeBundle(code) => {
                let raw =
                    zstd::bulk::decompress(&code.bytes, code.uncompressed_len as usize).unwrap();
                assert_eq!(raw.len(), code.uncompressed_len as usize, "exact length");
                let bundle = CodeBundle::decode(&raw, &FrameLimits::DEFAULT).unwrap();
                stream.header.check_bundle(&bundle).unwrap();
                for item in &bundle.items {
                    assert!(item.hash.verifies(item.source.as_bytes()));
                }
                stream.bundle = Some(bundle);
            }
            Frame::InitialProps(props) => stream.props = Some(props),
            other => panic!("unexpected frame {other:?}"),
        }
    }
    stream
}

impl Stream {
    fn kinds(&self) -> Vec<FrameKind> {
        self.kinds.iter().map(|(k, _)| *k).collect()
    }

    /// Every item hash the header lists.
    fn listed(&self) -> Vec<SymbolHash> {
        self.header
            .modules
            .iter()
            .flat_map(|m| m.items.iter().map(|i| i.hash))
            .collect()
    }
}

// ----- the runtime -----

fn document(view: &View<TreeElement>) -> Document {
    match view {
        View::Page {
            output: PageOutput::Document(d),
            banner: None,
            ..
        } => d.clone(),
        other => panic!("not a clean document page: {other:?}"),
    }
}

fn element(view: &View<TreeElement>) -> &TreeElement {
    match view {
        View::Page {
            output: PageOutput::Element(e),
            banner: None,
            ..
        } => e,
        other => panic!("not a clean element page: {other:?}"),
    }
}

fn status(t: &mut TreeTab) -> String {
    element(&t.render()).find("status").unwrap().text()
}

fn click(t: &mut TreeTab, id: &str) {
    let view = t.render();
    t.click(&view, id).unwrap();
}

/// Navigates a new tab of `rt` to [`PATH`] and renders it: the tree, and the time from the
/// request to the rendered tree.
async fn first_tree(rt: &rweb_runtime::Runtime, origin: &str) -> (Document, Duration) {
    let mut t = rt.open_tree_tab(origin).unwrap();
    let start = Instant::now();
    guard("loading the page in a tab", t.handle().navigate(PATH)).await;
    let view = t.render();
    let took = start.elapsed();
    assert_eq!(t.handle().state_name(), "ready");
    (document(&view), took)
}

// ----- 1. the frame stream -----

#[tokio::test]
async fn frame_stream_code_before_props_and_the_first_rendered_tree() {
    let running = Running::start(server()).await;

    // On the wire: header, then code, then props.
    let reply = guard("the frame stream", get(&running, PATH, MEDIA_FRAME)).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header("content-type"), MEDIA_FRAME);
    assert!(reply.varies_on("accept"));
    let stream = decode(&reply.chunks);
    assert_eq!(
        stream.kinds(),
        vec![
            FrameKind::RouteHeader,
            FrameKind::CodeBundle,
            FrameKind::InitialProps
        ],
        "chunks: {:?}",
        stream.kinds
    );
    assert!(!stream.flags.contains(StreamFlags::CODE_ONLY));
    assert_eq!(stream.header.target, "/orders/{id}");
    let entry = stream.header.entry.clone().unwrap();
    assert_eq!(
        (entry.module.as_str(), entry.function.as_str()),
        ("orders", "order_detail")
    );
    let order: Order = postcard::from_bytes(stream.props.as_ref().unwrap()).unwrap();
    assert_eq!(order, order_42());

    // In a runtime tab: the first tree is the order's page.
    let rt = runtime(Rc::new(NativeFetcher::default()));
    let (doc, cold) = first_tree(&rt, &running.origin()).await;
    assert_eq!(doc, orders::order_detail(&order_42()));
    assert_eq!(doc.title.as_deref(), Some("Order #42"));
    let text = rweb::doc::markdown::markdown(&doc);
    for expected in [
        "# Order #42",
        "Barbara ordered this.",
        "Open",
        "Stapler",
        "Paper clips",
        &format!("Total: {}", money(order_42().total_cents())),
    ] {
        assert!(text.contains(expected), "`{expected}` in\n{text}");
    }

    // Again in a new tab of the same runtime: its symbol cache holds the code.
    let (warm_doc, warm) = first_tree(&rt, &running.origin()).await;
    assert_eq!(warm_doc, doc);
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    eprintln!(
        "time to first rendered tree for {PATH} ({profile}): cold cache {cold:?}, warm cache {warm:?}"
    );
}

// ----- 2. Markdown -----

#[tokio::test]
async fn markdown_is_a_document_with_the_order() {
    let running = Running::start(server()).await;
    let reply = guard("the Markdown page", get(&running, PATH, "text/markdown")).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header("content-type"), MEDIA_MARKDOWN);
    assert!(reply.varies_on("accept"));
    let md = reply.text();
    let total = money(order_42().total_cents());
    assert!(md.starts_with("# Order #42\n\n"), "{md}");
    assert!(md.contains("Barbara ordered this. **Open**"), "{md}");
    assert!(md.contains(&format!("Total: {total}")), "{md}");
    assert!(md.contains("[All orders](</orders>)"), "{md}");
    // No HTML: a `<` only opens a link destination (`](<...>)`).
    for (i, _) in md.match_indices('<') {
        assert!(
            md[..i].ends_with("]("),
            "HTML in the Markdown at {i}:\n{md}"
        );
    }

    // One well-formed table: a header, a delimiter row, a row per line, all as wide.
    let rows: Vec<Vec<String>> = md
        .lines()
        .filter(|l| l.starts_with('|'))
        .map(|l| {
            assert!(l.ends_with('|'), "{l}");
            l.trim_matches('|')
                .split('|')
                .map(|c| c.trim().to_owned())
                .collect()
        })
        .collect();
    assert_eq!(rows.len(), 2 + order_42().lines.len(), "{md}");
    assert!(rows.iter().all(|r| r.len() == 3), "{rows:?}");
    assert_eq!(rows[0], ["Item", "Quantity", "Price"]);
    assert!(
        rows[1]
            .iter()
            .all(|c| c.trim_matches(':').chars().all(|ch| ch == '-') && c.contains('-')),
        "{:?}",
        rows[1]
    );
    assert_eq!(rows[2], ["Stapler", "1", "$12.50"]);
    assert_eq!(rows[3], ["Paper clips", "3", "$1.99"]);
}

// ----- 3. HTML -----

/// Stand-in shell files: the server serves whatever bytes the shell build wrote.
fn shell() -> ShellAssets {
    ShellAssets::from_files([
        (
            "boot.js".to_owned(),
            b"import init from './rweb_wasm_shell.js'; init();".to_vec(),
        ),
        (
            "rweb_wasm_shell.js".to_owned(),
            b"export default async function init() {}".to_vec(),
        ),
        (
            "rweb_wasm_shell_bg.wasm".to_owned(),
            b"\0asm\x01\0\0\0".to_vec(),
        ),
    ])
    .unwrap()
}

/// The text between `open`'s end and the next `close`.
fn between<'a>(text: &'a str, open: &str, close: &str) -> &'a str {
    let start = text.find(open).unwrap_or_else(|| panic!("no `{open}`")) + open.len();
    let end = start + text[start..].find(close).unwrap();
    &text[start..end]
}

#[tokio::test]
async fn html_is_semantic_varies_on_accept_and_boots_from_the_same_props() {
    let shell = shell();
    let with_shell = Running::start(Server::new(
        rweb_example_orders::bundle().unwrap(),
        ServerConfig::default().with_shell(shell.clone()),
    ))
    .await;
    let without_shell = Running::start(server()).await;
    let shell_script = format!(
        "<script type=\"module\" src=\"/_rweb/shell/{}/boot.js\"></script>",
        shell.hash()
    );

    for (running, has_shell) in [(&with_shell, true), (&without_shell, false)] {
        let reply = guard("the HTML page", get(running, PATH, "text/html")).await;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.header("content-type"), MEDIA_HTML);
        assert!(reply.varies_on("accept"), "{}", reply.header("vary"));
        let html = reply.text();

        // Semantic: the content is in `<main>`, as headings, paragraphs and a table.
        assert!(
            html.starts_with("<!DOCTYPE html>\n<html lang=\"en\">"),
            "{html}"
        );
        assert!(html.contains("<title>Order #42</title>"), "{html}");
        let main = between(&html, "<main>", "</main>");
        assert!(main.contains("<h1>Order #42</h1>"), "{main}");
        assert!(main.contains("Barbara ordered this. "), "{main}");
        assert!(main.contains("<strong>Open</strong>"), "{main}");
        assert!(main.contains("<table>"), "{main}");
        assert!(main.contains(">Stapler</td>"), "{main}");
        assert!(
            main.contains(&format!("Total: {}", money(order_42().total_cents()))),
            "{main}"
        );
        // Nothing is script-only: no script or noscript in the content, and the only scripts
        // are the boot data and, with a shell, its module.
        assert!(
            !main.contains("<script") && !main.contains("<noscript"),
            "{main}"
        );
        let scripts = html.matches("<script").count();
        assert_eq!(scripts, if has_shell { 2 } else { 1 }, "{html}");
        assert_eq!(html.contains(&shell_script), has_shell, "{html}");
        assert_eq!(html.contains("/_rweb/shell/"), has_shell, "{html}");

        // The boot data holds the props the frame stream carries.
        let boot = between(
            &html,
            "<script type=\"application/json\" id=\"rweb-boot\">",
            "</script>",
        );
        let boot: serde_json::Value = serde_json::from_str(boot).unwrap();
        assert_eq!(boot["route"], "/orders/{id}");
        assert_eq!(boot["entry"]["module"], "orders");
        assert_eq!(boot["entry"]["function"], "order_detail");
        let boot_props =
            rweb_protocol::base64::decode(boot["props"].as_str().unwrap()).expect("base64url");
        let stream = guard("the frame stream", get(running, PATH, MEDIA_FRAME)).await;
        let frame_props = decode(&stream.chunks).props.unwrap();
        assert_eq!(boot_props, frame_props);
        let from_boot: Order = postcard::from_bytes(&boot_props).unwrap();
        let from_frames: Order = postcard::from_bytes(&frame_props).unwrap();
        assert_eq!(from_boot, from_frames);
        assert_eq!(from_boot, order_42());
    }
}

// ----- 4. nothing server-only reaches a client -----

/// What only the server has: the store's module and the server crates the server functions
/// and loaders use, the example's secrets and their names, and its server-only helpers.
const SERVER_ONLY: &[&str] = &[
    "db::",
    "ORDERS",
    "RECEIPTS",
    "rweb_server",
    "tokio",
    "axum",
    "RECEIPT_KEY",
    "rk_live_7Hq2M9vXc4",
    "DATABASE_URL",
    "pw_9f3Kq1z",
    "db.internal",
    "receipt_signature",
    "record_receipt",
    "list_orders",
];

/// The distinctive lines of a server function's body in the example's source: its statements,
/// as written (short lines such as `Ok(order)` are left out, as page code may say the same).
fn body_lines(source: &str, function: &str) -> Vec<String> {
    let start = source
        .find(&format!("pub async fn {function}("))
        .unwrap_or_else(|| panic!("no `{function}` in the source"));
    let body = &source[start..];
    let body = &body[body.find("{\n").unwrap() + 2..body.find("\n}\n").unwrap()];
    body.lines()
        .map(str::trim)
        .filter(|l| l.len() >= 20)
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn no_server_only_token_reaches_a_client() {
    let server = server();
    let running = Running::start(server.clone()).await;
    let sources = rweb_example_orders::sources();
    let orders_rs = &sources
        .files()
        .find(|f| f.path == "src/orders.rs")
        .unwrap()
        .text;
    let mut tokens: Vec<String> = SERVER_ONLY.iter().map(|s| (*s).to_owned()).collect();
    for function in ["load_order", "cancel_order"] {
        let lines = body_lines(orders_rs, function);
        assert!(!lines.is_empty(), "{function} has distinctive lines");
        tokens.extend(lines);
    }
    // The check has teeth: each token is in the example's server code.
    let server_text: String = sources
        .files()
        .map(|f| &*f.text)
        .chain([
            include_str!("../../../examples/orders/src/db.rs"),
            include_str!("../../../examples/orders/src/main.rs"),
        ])
        .collect();
    for token in &tokens {
        assert!(
            server_text.contains(token.as_str()),
            "`{token}` is not in the example's server code"
        );
    }

    // Every source text a client receives: the code of each page's stream (and the modules
    // the client assembles from it), the symbol endpoint's answer for every item a stream
    // lists, and the code a stale call's `409` carries.
    let mut received: Vec<(String, String)> = Vec::new();
    let mut listed = Vec::new();
    for path in [PATH, "/orders/42/actions", "/orders"] {
        let reply = guard("a page's frame stream", get(&running, path, MEDIA_FRAME)).await;
        assert_eq!(reply.status, StatusCode::OK, "{path}");
        let stream = decode(&reply.chunks);
        let bundle = stream.bundle.as_ref().unwrap();
        for item in &bundle.items {
            received.push((format!("{path} item {}", item.hash), item.source.clone()));
        }
        for module in &stream.header.modules {
            let text = module.assemble(|h| bundle.source_of(h)).unwrap();
            received.push((format!("{path} module {}", module.name), text));
        }
        listed.extend(stream.listed());
    }
    for name in ["orders::load_order", "orders::cancel_order"] {
        let stale = rpc_post(&running, name, "0x0000000000000001").await;
        assert_eq!(stale.status, StatusCode::CONFLICT, "{name}");
        let stream = decode(&stale.chunks);
        for item in &stream.bundle.as_ref().unwrap().items {
            received.push((
                format!("409 {name} item {}", item.hash),
                item.source.clone(),
            ));
        }
        listed.extend(stream.listed());
    }
    listed.sort();
    listed.dedup();
    for hash in &listed {
        let path = symbol_path(hash);
        let reply = guard("a symbol", get(&running, &path, "*/*")).await;
        assert_eq!(reply.status, StatusCode::OK, "{path}");
        assert!(hash.verifies(&reply.body()));
        received.push((path, reply.text()));
    }

    // The check reads the right texts: the client has the stubs, which name the functions.
    let everything: String = received.iter().map(|(_, t)| t.as_str()).collect();
    assert!(
        everything.contains("::rweb::rpc::call(\"orders::load_order\""),
        "{everything}"
    );
    assert!(everything.contains("::rweb::rpc::call(\"orders::cancel_order\""));
    for (what, text) in &received {
        for token in &tokens {
            assert!(
                !text.contains(token.as_str()),
                "{what} contains the server-only `{token}`:\n{text}"
            );
        }
    }
    eprintln!(
        "checked {} source texts ({} bytes, {} distinct items) against {} server-only tokens",
        received.len(),
        everything.len(),
        listed.len(),
        tokens.len()
    );
}

/// A call to `name` with schema `schema` and order 42 as its argument.
async fn rpc_post(running: &Running, name: &str, schema: &str) -> Reply {
    let stream = tokio::net::TcpStream::connect(running.addr).await.unwrap();
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(conn);
    let req = hyper::Request::post(RpcName::parse(name).unwrap().rpc_path())
        .header("host", running.addr.to_string())
        .header("content-type", "application/x-rweb-rpc")
        .header("x-rweb-schema", schema)
        .body(http_body_util::Full::new(Bytes::from(
            postcard::to_allocvec(&(42u64,)).unwrap(),
        )))
        .unwrap();
    let res = guard("a server function call", sender.send_request(req))
        .await
        .unwrap();
    let (parts, body) = res.into_parts();
    let body = guard("a server function's answer", body.collect())
        .await
        .unwrap()
        .to_bytes();
    Reply {
        status: parts.status,
        headers: parts.headers,
        chunks: vec![body],
    }
}

// ----- 5. schema skew -----

/// One exchange the runtime made, as it saw it.
struct Exchange {
    url: String,
    request_headers: Vec<(String, String)>,
    status: u16,
    headers: Vec<(String, String)>,
    /// The body, as far as the runtime has read it.
    body: Rc<RefCell<Vec<u8>>>,
}

/// The value of header `name` in `list`.
fn header_in(list: &[(String, String)], name: &str) -> Option<String> {
    list.iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.clone())
}

/// The native fetcher, recording every exchange.
struct Recording {
    inner: NativeFetcher,
    log: Rc<RefCell<Vec<Exchange>>>,
}

impl Fetcher for Recording {
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
        let url = request.url.clone();
        let request_headers = request.headers.clone();
        let log = self.log.clone();
        let response = self.inner.fetch(request);
        Box::pin(async move {
            let mut res = response.await?;
            let body = Rc::new(RefCell::new(Vec::new()));
            log.borrow_mut().push(Exchange {
                url,
                request_headers,
                status: res.status,
                headers: res.headers.clone(),
                body: body.clone(),
            });
            res.body = Box::pin(Tee {
                inner: res.body,
                copy: body,
            });
            Ok(res)
        })
    }
}

/// A body that keeps a copy of what is read from it.
struct Tee {
    inner: transport::Body,
    copy: Rc<RefCell<Vec<u8>>>,
}

impl futures_core::Stream for Tee {
    type Item = Result<Vec<u8>, FetchError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        let next = this.inner.as_mut().poll_next(cx);
        if let Poll::Ready(Some(Ok(chunk))) = &next {
            this.copy.borrow_mut().extend_from_slice(chunk);
        }
        next
    }
}

/// The updated server's `load_order` waits here until the test lets it answer.
static RETRY_STARTED: tokio::sync::Notify = tokio::sync::Notify::const_new();
static RETRY_RELEASE: tokio::sync::Notify = tokio::sync::Notify::const_new();

fn held_load_order_v2(
    body: Vec<u8>,
    limits: DecodeLimits,
) -> BoxFuture<Result<Vec<u8>, HandlerError>> {
    Box::pin(async move {
        RETRY_STARTED.notify_one();
        RETRY_RELEASE.notified().await;
        load_order_v2(body, limits).await
    })
}

#[tokio::test]
async fn schema_skew_upgrades_the_running_page_in_place() {
    let running = Running::start(server()).await;
    let log = Rc::new(RefCell::new(Vec::new()));
    let rt = runtime(Rc::new(Recording {
        inner: NativeFetcher::default(),
        log: log.clone(),
    }));
    let mut t = rt.open_tree_tab(&running.origin()).unwrap();
    let rpc_log = || -> Vec<u16> {
        log.borrow()
            .iter()
            .filter(|e| e.url.contains("/_rweb/rpc/"))
            .map(|e| e.status)
            .collect()
    };

    // The interactive page on the first version, with a call made.
    guard(
        "loading the actions page",
        t.handle().navigate("/orders/42/actions"),
    )
    .await;
    assert_eq!(status(&mut t), "Order #42");
    click(&mut t, "refresh");
    assert!(guard("the first refresh", t.run_tasks()).await.is_empty());
    let loaded = format!("Barbara: 2 for {}", money(order_42().total_cents()));
    assert_eq!(status(&mut t), loaded);
    assert_eq!(rpc_log(), [200]);
    let page = t.handle().borrow().state().shown().unwrap();
    let before = format!("{:?}", t.keyed_state(page, "actions").unwrap());
    assert!(!before.contains("note"), "{before}");

    // The server is updated; the next call finds out. Its retry is held at the new server so
    // the page can be looked at between the upgrade and the result.
    running.swap(v2_server(held_load_order_v2));
    click(&mut t, "refresh");
    let mut tasks = t.tasks_detached();
    guard("the retried call reaching the updated server", async {
        tokio::select! {
            biased;
            d = &mut tasks => panic!("the call finished before its retry was answered: {d:?}"),
            _ = RETRY_STARTED.notified() => {}
        }
    })
    .await;
    // The server answered 409 with code only, and the tab installed it in place.
    assert_eq!(rpc_log(), [200, 409]);
    {
        let log = log.borrow();
        let conflict = log.last().unwrap();
        assert_eq!(conflict.status, STATUS_SCHEMA_CONFLICT);
        let header = |n| header_in(&conflict.headers, n);
        assert_eq!(header("content-type").as_deref(), Some(MEDIA_FRAME));
        assert_eq!(header("x-rweb-idempotent").as_deref(), Some("true"));
        let new_schema = header("x-rweb-schema").unwrap();
        let old_schema = header_in(&conflict.request_headers, "x-rweb-schema").unwrap();
        assert_ne!(new_schema, old_schema);
        let stream = decode(&[Bytes::from(conflict.body.borrow().clone())]);
        assert!(stream.flags.contains(StreamFlags::CODE_ONLY));
        assert!(stream.props.is_none(), "code only");
        assert!(!stream.kinds().contains(&FrameKind::InitialProps));
        assert_eq!(stream.header.target, "orders::load_order");
        assert_eq!(stream.header.entry, None);
    }
    assert_eq!(t.handle().state_name(), "ready");
    assert_eq!(t.handle().borrow().state().shown(), Some(page), "same page");
    // The keyed state survived the upgrade: the page still shows what it showed, and its
    // value took the new type (the added field has its default) at the read.
    assert_eq!(status(&mut t), loaded);
    let migrated = format!("{:?}", t.keyed_state(page, "actions").unwrap());
    assert!(migrated.contains("note"), "{migrated}");
    assert!(!migrated.contains(NOTE), "{migrated}");

    // The retry's answer is the call's result.
    RETRY_RELEASE.notify_one();
    let diagnostics = guard("the retried call", tasks).await;
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    assert_eq!(rpc_log(), [200, 409, 200]);
    {
        let log = log.borrow();
        let conflict = &log[log.len() - 2];
        let retry = log.last().unwrap();
        assert_eq!(
            header_in(&retry.request_headers, "x-rweb-schema"),
            header_in(&conflict.headers, "x-rweb-schema"),
            "the retry carries the new schema"
        );
    }
    assert_eq!(status(&mut t), loaded);
    let after = format!("{:?}", t.keyed_state(page, "actions").unwrap());
    assert!(after.contains(NOTE), "{after}");
    assert_eq!(t.handle().state_name(), "ready");
    assert_eq!(t.handle().borrow().state().shown(), Some(page));
    assert_eq!(
        t.handle().borrow_mut().take_notices(),
        vec![Notice::Updated]
    );
    let models = t.handle().with_page(page, |tab| {
        tab.page(page)
            .unwrap()
            .program
            .modules
            .iter()
            .find(|m| m.name == "models")
            .unwrap()
            .source
            .clone()
    });
    assert!(models.contains("pub note: String"), "{models}");
}
