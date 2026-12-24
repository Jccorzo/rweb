//! The end-to-end gate: the example app's real server (with its guest modules) on a loopback
//! port, and the real client runtime as the browser makes it (`NativeFetcher`, plain HTTP to
//! loopback; pages with data drawn from their data, the interactive page run only as its guest
//! module on the Wasmtime engine) as the client.
//!
//! 1. Frame streams: a document page's (`/orders/42`) is its route header and its document,
//!    and a runtime tab's first rendered tree is the order's page, from one request (the time
//!    to it is measured and printed); the interactive page's (`/orders/42/actions`) announces
//!    its module first and carries the page's first frame before the module's bytes, and a
//!    runtime tab holds the page with that frame while the module is still to come.
//! 2. Markdown: a Markdown document with the order in it.
//! 3. HTML: semantic HTML that varies on `Accept`, written from the same document as the frame
//!    stream carries, and which loads no script for a document page.
//! 4. No server-only token in anything a client receives: no page's stream, no answer of a
//!    server function, and not the guest modules' bytes.
//! 5. Schema skew: a server updated under a running guest page answers its next call with a
//!    short `409` and no code; the call ends `stale` and is never sent again; following the
//!    host core's rule, the page is loaded once again, and when it is stale again for the same
//!    module the rule says it is out of date instead of loading it again.
//!
//! Every wait is on an event (a future, a notify); each await that could hang on a regression
//! is wrapped in [`guard`], which fails with the step's name after 30 s. Times are printed,
//! never asserted.

// What the example's client tests share; not every part of it serves this test.
#[allow(dead_code)]
#[path = "../../../examples/orders/tests/support/mod.rs"]
mod support;

use std::cell::RefCell;
use std::collections::HashSet;
use std::future::Future;
use std::rc::Rc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper::StatusCode;
use hyper_util::rt::TokioIo;
use rweb::data::{DataKind, PageData};
use rweb::doc::Document;
use rweb_example_orders::models::{Order, OrderLine, OrderStatus, money};
use rweb_example_orders::orders;
use rweb_protocol::frame::{Frame, FrameDecoder, FrameKind, FrameLimits};
use rweb_protocol::http::{
    ACCEPT_PLAIN_FRAMES, HEADER_GUESTS, MEDIA_FRAME, MEDIA_HTML, MEDIA_MARKDOWN, RpcName,
    STATUS_SCHEMA_CONFLICT, guest_path,
};
use rweb_protocol::payload::RouteHeader;
use rweb_protocol::route::RoutePattern;
use rweb_runtime::View;
use rweb_runtime::guest::{
    GuestPage, GuestPageInfo, GuestState, ModuleHash, OUTDATED, StaleStep, VerifiedModule,
    stale_step,
};
use rweb_runtime::native::NativeFetcher;
use rweb_runtime::tab::TabState;
use rweb_runtime::transport::{FetchError, Fetcher, LocalFuture, Request, Response};
use rweb_server::http::{Server, ServerConfig};
use rweb_server::shell::ShellAssets;
use support::{
    Running, fulfillment_module, guest_click, guest_text, keyed, load_order_v2, orders_module,
    runtime, server, v2_server, with_modules,
};

/// The document page under test.
const PATH: &str = "/orders/42";

/// The interactive page under test.
const ACTIONS: &str = "/orders/42/actions";

/// An interactive page of the example's other guest module.
const DELIVERY: &str = "/orders/42/delivery";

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
    get_with(running, path, accept, &[]).await
}

/// `GET path` with `Accept: accept` and `headers` on a new HTTP/1.1 connection to `running`.
async fn get_with(running: &Running, path: &str, accept: &str, headers: &[(&str, &str)]) -> Reply {
    let stream = tokio::net::TcpStream::connect(running.addr).await.unwrap();
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(conn);
    let mut req = hyper::Request::get(path)
        .header("host", running.addr.to_string())
        .header("accept", accept);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let req = req.body(Empty::<Bytes>::new()).unwrap();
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
    /// Every frame's kind, in the order the bytes carried them.
    kinds: Vec<FrameKind>,
    header: RouteHeader,
    /// The guest module the stream announced, if any.
    guest: Option<rweb_protocol::payload::GuestModule>,
    /// The page's data, for a document page.
    data: Option<PageData>,
}

/// Decodes a stream chunk by chunk.
fn decode(chunks: &[Bytes]) -> Stream {
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    let mut frames = Vec::new();
    for chunk in chunks {
        let mut input = &chunk[..];
        while let Some(frame) = dec.feed(&mut input).unwrap() {
            frames.push(frame);
        }
    }
    dec.finish().unwrap();
    let kinds = frames.iter().map(Frame::kind).collect();
    let mut frames = frames.into_iter().peekable();
    // A page a guest runs announces its module first.
    let guest = match frames.next_if(|f| matches!(f, Frame::GuestModule(_))) {
        Some(Frame::GuestModule(g)) => Some(g),
        _ => None,
    };
    let Some(Frame::RouteHeader(header)) = frames.next() else {
        panic!("a stream starts with its route header")
    };
    let mut stream = Stream {
        kinds,
        header,
        guest,
        data: None,
    };
    for frame in frames {
        match frame {
            Frame::Document(c) => {
                let raw = zstd::bulk::decompress(&c.bytes, c.uncompressed_len as usize).unwrap();
                stream.data = Some(PageData::decode(DataKind::Document, &raw).unwrap());
            }
            // What the guest starts from: its first frame, its input and its bytes.
            Frame::FirstFrame(_) | Frame::GuestInput(_) | Frame::GuestBytes(_) => {}
            other => panic!("unexpected frame {other:?}"),
        }
    }
    stream
}

// ----- the runtime -----

fn document(view: &View) -> Document {
    match view {
        View::Page {
            data: PageData::Document(d),
            banner: None,
            ..
        } => d.clone(),
        other => panic!("not a clean document page: {other:?}"),
    }
}

/// Navigates a new tab of `rt` to [`PATH`] and renders it: the tree, and the time from the
/// request to the rendered tree.
async fn first_tree(rt: &rweb_runtime::Runtime, origin: &str) -> (Document, Duration) {
    let t = rt.open_tab(origin).unwrap();
    let start = Instant::now();
    guard("loading the page in a tab", t.navigate(PATH)).await;
    let view = t.view();
    let took = start.elapsed();
    assert_eq!(t.state_name(), "ready");
    // One request, for the page's data.
    assert_eq!(t.context().stats.requests(), 1);
    (document(&view), took)
}

/// The runtime for these tests: as the browser makes it, running guests on Wasmtime.
fn guest_runtime(fetcher: Rc<dyn Fetcher>) -> rweb_runtime::Runtime {
    runtime(fetcher).with_guest_engine(Rc::new(
        rweb_guest::WasmtimeEngine::with_time_held().unwrap(),
    ))
}

/// Loads the interactive page in a new tab of `rt` as an embedder does: the tab holds the
/// page with its input, the module comes from its address, and the guest starts on it.
async fn load_actions(rt: &rweb_runtime::Runtime, running: &Running) -> (GuestPage, ModuleHash) {
    let origin = running.origin();
    let t = rt.open_tab(&origin).unwrap();
    guard("loading the interactive page", t.navigate(ACTIONS)).await;
    let held = match t.borrow().state() {
        TabState::Held { held, .. } => (**held).clone(),
        other => panic!("the page is not held for its guest: {other:?}"),
    };
    let hash = ModuleHash(held.module().unwrap().module);
    let reply = guard(
        "the guest module",
        get(running, &guest_path(&held.module().unwrap().module), "*/*"),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    let module = VerifiedModule::verify(hash, reply.body(), 16 << 20).unwrap();
    let page = rt
        .open_guest_page(
            &origin,
            rt.guest_engine().unwrap().clone(),
            module,
            GuestPageInfo {
                route: held.header.target.clone(),
                path: held.path.clone(),
                params: held.route.clone(),
                capabilities: held.header.capabilities.iter().collect(),
                input: held.input().unwrap().to_vec(),
            },
        )
        .unwrap();
    guard("starting the guest", page.settle()).await;
    assert_eq!(page.state(), GuestState::Idle, "{:?}", page.banner());
    (page, hash)
}

// ----- 1. frame streams -----

#[tokio::test]
async fn frame_streams_and_the_first_rendered_tree() {
    let running = Running::start(server()).await;

    // The document page: its route header and its document.
    let reply = guard("the page's data", get(&running, PATH, MEDIA_FRAME)).await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.header("content-type"), MEDIA_FRAME);
    assert!(reply.varies_on("accept"));
    let stream = decode(&reply.chunks);
    assert_eq!(stream.kinds, [FrameKind::RouteHeader, FrameKind::Document]);
    assert!(stream.guest.is_none());
    assert_eq!(stream.header.target, "/orders/{id}");
    assert_eq!(
        stream.data,
        Some(PageData::Document(orders::order_detail(&order_42())))
    );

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

    // Again in a new tab of the same runtime: the same one request.
    let (again_doc, again) = first_tree(&rt, &running.origin()).await;
    assert_eq!(again_doc, doc);
    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    eprintln!(
        "time to first rendered tree for {PATH} ({profile}): first tab {cold:?}, second tab {again:?}"
    );

    // The interactive page, for a client that runs guests and holds none of the origin's
    // modules: the module announced first, then the route header, the first frame, the
    // guest's input, and the module's bytes last.
    let reply = guard(
        "the interactive page",
        get_with(&running, ACTIONS, MEDIA_FRAME, &[(HEADER_GUESTS, "")]),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    let stream = decode(&reply.chunks);
    let at = |kind| stream.kinds.iter().position(|k| *k == kind);
    assert_eq!(
        stream.kinds[..2],
        [FrameKind::GuestModule, FrameKind::RouteHeader]
    );
    let (frame, input, bytes) = (
        at(FrameKind::FirstFrame).expect("a first frame"),
        at(FrameKind::GuestInput).expect("the guest's input"),
        at(FrameKind::GuestBytes).expect("the module's bytes"),
    );
    assert!(frame < input && input < bytes, "{:?}", stream.kinds);
    assert_eq!(stream.guest.unwrap().size as usize, orders_module().len());

    // A runtime tab holds the page with its first frame to draw; the module's bytes are the
    // embedder's to take after it.
    let rt = guest_runtime(Rc::new(NativeFetcher::default()));
    let t = rt.open_tab(&running.origin()).unwrap();
    guard("holding the interactive page", t.navigate(ACTIONS)).await;
    let held = match t.borrow().state() {
        TabState::Held { held, .. } => (**held).clone(),
        other => panic!("not held: {other:?}"),
    };
    assert!(
        held.frame.is_some(),
        "the page is held with its first frame"
    );
    let streamed = guard(
        "the module's bytes",
        t.streamed_module(&held.module().unwrap().module),
    )
    .await;
    assert!(streamed.is_some(), "the module's bytes follow the page");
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
async fn html_is_semantic_varies_on_accept_and_loads_no_script() {
    let shell = shell();
    let bundle = rweb_example_orders::bundle().unwrap();
    let config = with_modules(ServerConfig::default().with_shell(shell.clone()), &bundle);
    let with_shell = Running::start(Server::new(bundle, config).unwrap()).await;
    let without_shell = Running::start(server()).await;
    let shell_script = format!(
        "<script type=\"module\" src=\"/_rweb/shell/{}/boot.js\"></script>",
        shell.hash()
    );

    for running in [&with_shell, &without_shell] {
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
        // Nothing is script-only, and a document page runs nothing: no script or noscript,
        // no boot data and no shell, whether the server has a shell or not.
        assert!(
            !html.contains("<script") && !html.contains("<noscript"),
            "{html}"
        );
        assert!(!html.contains("rweb-boot"), "{html}");
        assert!(!html.contains(&shell_script), "{html}");
        assert!(!html.contains("/_rweb/shell/"), "{html}");

        // The frame stream carries the document the page was written from.
        let stream = guard("the frame stream", get(running, PATH, MEDIA_FRAME)).await;
        assert_eq!(
            decode(&stream.chunks).data,
            Some(PageData::Document(orders::order_detail(&order_42())))
        );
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
    " is not open",
];

/// The example's server code, as written.
const SERVER_CODE: &[&str] = &[
    include_str!("../../../examples/orders/src/lib.rs"),
    include_str!("../../../examples/orders/src/orders.rs"),
    include_str!("../../../examples/orders/src/db.rs"),
    include_str!("../../../examples/orders/src/main.rs"),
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
    let running = Running::start(server()).await;
    let orders_rs = include_str!("../../../examples/orders/src/orders.rs");
    let mut tokens: Vec<String> = SERVER_ONLY.iter().map(|s| (*s).to_owned()).collect();
    for function in ["load_order", "cancel_order", "save_delivery"] {
        let lines = body_lines(orders_rs, function);
        assert!(!lines.is_empty(), "{function} has distinctive lines");
        tokens.extend(lines);
    }
    // The check has teeth: each token is in the example's server code.
    let server_text: String = SERVER_CODE.concat();
    for token in &tokens {
        assert!(
            server_text.contains(token.as_str()),
            "`{token}` is not in the example's server code"
        );
    }

    // Everything a client receives: every page's stream, a stale call's `409`, and the guest
    // modules' bytes.
    let mut received: Vec<(String, String)> = Vec::new();
    let paths = [
        "/orders",
        PATH,
        ACTIONS,
        DELIVERY,
        "/orders/42/about",
        "/orders/42/items",
        "/orders/42/shipping",
        "/orders/42/parcel",
        "/archive",
        "/archive/7",
        "/archive/pages/1",
        "/handbook",
        "/showroom",
    ];
    // Every page the example has is among them.
    for page in rweb_example_orders::manifest().pages() {
        let route = RoutePattern::parse(page.route).unwrap();
        let asked = paths.iter().any(|path| route.matches(path).is_some());
        assert!(asked, "no path is of {}", page.route);
    }
    // As a client asks for it, and with frames that are not compressed, whose text can be read: as
    // the values of the Rust SDK, and in the forms any language can write.
    let written = format!(
        "{ACCEPT_PLAIN_FRAMES};level={};scene={}",
        rweb_view::vocab::LEVEL,
        rweb::scene::wire::FORMAT_VERSION,
    );
    for path in paths {
        for accept in [MEDIA_FRAME, ACCEPT_PLAIN_FRAMES, &written] {
            let reply = guard("a page's frame stream", get(&running, path, accept)).await;
            assert_eq!(reply.status, StatusCode::OK, "{path}");
            received.push((
                format!("{path} stream ({accept})"),
                String::from_utf8_lossy(&reply.body()).into_owned(),
            ));
        }
    }
    // The check reads what a page shows.
    for (path, shows) in [
        ("/orders", "Customer"),
        (DELIVERY, "Recipient"),
        ("/showroom", "/models/"),
    ] {
        for accept in [ACCEPT_PLAIN_FRAMES, &written] {
            let what = format!("{path} stream ({accept})");
            let (_, text) = received.iter().find(|(w, _)| *w == what).unwrap();
            assert!(text.contains(shows), "{what} does not say `{shows}`");
        }
    }
    for name in [
        "orders::load_order",
        "orders::cancel_order",
        "orders::save_delivery",
    ] {
        let stale = rpc_post(&running, name, "0x0000000000000001").await;
        assert_eq!(stale.status, StatusCode::CONFLICT, "{name}");
        received.push((format!("409 {name}"), stale.text()));
    }
    // Each guest module, as the stream of a page of it announces it and its address serves it,
    // and the server functions its pages call by name.
    let modules: [(&str, Vec<u8>, &[&str]); 2] = [
        (ACTIONS, orders_module(), &["load_order", "cancel_order"]),
        (DELIVERY, fulfillment_module(), &["save_delivery"]),
    ];
    for (page, built, called) in modules {
        let reply = guard("the page's stream", get(&running, page, MEDIA_FRAME)).await;
        let announced = decode(&reply.chunks)
            .guest
            .unwrap_or_else(|| panic!("{page} has a module"));
        let path = guest_path(&announced.module);
        let module = guard("the guest module", get(&running, &path, "*/*")).await;
        assert_eq!(module.status, StatusCode::OK, "{path}");
        assert!(module.body() == built, "{path} is not the module of {page}");
        let module_text = String::from_utf8_lossy(&module.body()).into_owned();
        // The check reads the right bytes: the module calls the server functions by name.
        for name in called {
            assert!(module_text.contains(name), "the module names `{name}`");
        }
        received.push((format!("guest module {path}"), module_text));
    }

    for (what, text) in &received {
        for token in &tokens {
            assert!(
                !text.contains(token.as_str()),
                "{what} contains the server-only `{token}`"
            );
        }
    }
    let bytes: usize = received.iter().map(|(_, t)| t.len()).sum();
    eprintln!(
        "checked {} texts ({bytes} bytes) against {} server-only tokens",
        received.len(),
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
            let res = response.await?;
            log.borrow_mut().push(Exchange {
                url,
                request_headers,
                status: res.status,
                headers: res.headers.clone(),
            });
            Ok(res)
        })
    }
}

#[tokio::test]
async fn schema_skew_reloads_the_page_once_and_then_says_it_is_out_of_date() {
    let running = Running::start(server()).await;
    let log = Rc::new(RefCell::new(Vec::new()));
    let rt = guest_runtime(Rc::new(Recording {
        inner: NativeFetcher::default(),
        log: log.clone(),
    }));
    let rpc_log = || -> Vec<u16> {
        log.borrow()
            .iter()
            .filter(|e| e.url.contains("/_rweb/rpc/"))
            .map(|e| e.status)
            .collect()
    };
    // The embedder's reload marks, one per module (the browser's and the wasm shell's).
    let mut marks: HashSet<ModuleHash> = HashSet::new();

    // The interactive page as its guest, on the first version, with a call made.
    let (page, first) = load_actions(&rt, &running).await;
    let refresh = keyed(&page.tree(), "refresh");
    guard("the first refresh", guest_click(&page, refresh)).await;
    let loaded = format!("Barbara: 2 for {}", money(order_42().total_cents()));
    assert_eq!(guest_text(&page, "status"), loaded);
    assert_eq!(rpc_log(), [200]);
    assert_eq!(page.stale_answers(), 0);

    // The server is updated; the next call finds out.
    running.swap(v2_server(load_order_v2));
    guard(
        "the call to the updated server",
        guest_click(&page, refresh),
    )
    .await;
    assert_eq!(
        rpc_log(),
        [200, 409],
        "answered stale, and never sent again"
    );
    assert_eq!(page.stale_answers(), 1);
    {
        let log = log.borrow();
        let conflict = log.last().unwrap();
        assert_eq!(conflict.status, STATUS_SCHEMA_CONFLICT);
        let header = |n| header_in(&conflict.headers, n);
        assert_eq!(
            header("content-type").as_deref(),
            Some("text/plain; charset=utf-8"),
            "no code: the page is loaded again instead"
        );
        assert_eq!(header("x-rweb-idempotent").as_deref(), Some("true"));
        let new_schema = header("x-rweb-schema").unwrap();
        let old_schema = header_in(&conflict.request_headers, "x-rweb-schema").unwrap();
        assert_ne!(new_schema, old_schema);
    }
    // The guest is still running the first version: it shows the call's failure.
    assert_eq!(page.state(), GuestState::Idle, "{:?}", page.banner());
    let text = guest_text(&page, "status");
    assert!(text.contains("SchemaConflict"), "{text}");

    // The host core's rule: the first stale answer for this module loads the page again.
    assert_eq!(stale_step(marks.insert(first)), StaleStep::Reload);
    let (page, second) = load_actions(&rt, &running).await;
    assert_ne!(second, first, "the new version's module");
    let refresh = keyed(&page.tree(), "refresh");
    guard("a refresh on the new version", guest_click(&page, refresh)).await;
    assert_eq!(guest_text(&page, "status"), loaded);
    assert_eq!(page.stale_answers(), 0);

    // A deployment half done: the page loads from a server still on the first version, and
    // its call reaches one on the next.
    running.swap(server());
    let (page, again) = load_actions(&rt, &running).await;
    assert_eq!(again, first);
    running.swap(v2_server(load_order_v2));
    let refresh = keyed(&page.tree(), "refresh");
    guard("a stale call again", guest_click(&page, refresh)).await;
    assert_eq!(page.stale_answers(), 1);
    // This module was loaded again once already: the page says it is out of date, and
    // nothing loads it again by itself.
    assert_eq!(stale_step(marks.insert(again)), StaleStep::Outdated);
    assert!(OUTDATED.contains("load the page again"));
    assert_eq!(rpc_log().iter().filter(|s| **s == 409).count(), 2);
}
