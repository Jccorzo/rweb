//! A page written in TypeScript (`examples/node-pages`) and served by Node's own `http`
//! module, against the same page served by the Rust server, both on loopback ports: the client
//! runtime loads the same route header and first frame from each and builds the same tree, the
//! window draws the same boxes and text, and an ordinary browser, an agent and a client get the
//! same answers (statuses, headers, HTML, Markdown and frames) to the same requests, failures
//! included. A browser tab opens the page Node serves: its first frame, not interactive.
//!
//! The TypeScript page has no guest module: it is served as its first frame. The Rust server
//! here serves the same page with a stand-in module (it starts only with a module for every
//! interactive page), so its full stream also announces the module and its input; the test
//! compares everything else in it.
//!
//! It needs Node and the built package, so it is ignored by default. With Node 20 or later
//! installed and `npm ci --ignore-scripts && npm run build` run in `sdk/typescript`:
//!
//! ```text
//! cargo test -p rweb-browser --test node_pages -- --ignored
//! ```
//!
//! Without them it fails and says what is missing. `RWEB_NODE` names another `node` to use.

use std::future::Future;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use rweb::doc::Document;
use rweb::guest::{PageArgs, PageError};
use rweb::meta::{
    AppManifest, BoxFuture, LoadError, Loaded, PageMeta, Rendered, RouteParams, Runs, Wants,
};
use rweb::ui::{App, Div, Window, div, v_flex};
use rweb_browser::embedder::BrowserEmbedder;
use rweb_browser::net::ThreadedFetcher;
use rweb_browser::page::draw;
use rweb_browser::tab::{BrowserTab, PageOutput, PageView};
use rweb_protocol::CapabilityMask;
use rweb_protocol::cookie::SiteContext;
use rweb_protocol::frame::{Frame, FrameDecoder, FrameKind, FrameLimits};
use rweb_protocol::http::{MEDIA_FRAME, RequestMode};
use rweb_protocol::payload::RouteHeader;
use rweb_runtime::RuntimeLimits;
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::guest::{GuestEngine, GuestModule as Compiled, StopReason, VerifiedModule};
use rweb_runtime::native::NativeConfig;
use rweb_runtime::transport::{LocalFuture, StreamItem, TransferStats, decompress, open_page};
use rweb_server::AppBundle;
use rweb_server::guest::GuestModule;
use rweb_server::http::{Server, ServerConfig};
use rweb_view::guest::section::{Description, NAME};
use rweb_view::{Limits, Tree};

const ROUTE: &str = "/hello/{name}";

/// What the page says besides the greeting: true of both servers' copies.
const NOTE: &str = "Nothing on this page responds to input.";

// ---- the Rust server's copy of the page ---------------------------------------------------

/// The page, as `examples/node-pages/src/page.ts` writes it.
fn hello(args: &PageArgs, _: &mut Window, _: &mut App) -> Result<Div, PageError> {
    let name: String = args.route_param("name")?;
    Ok(v_flex()
        .id("hello")
        .p_4()
        .gap_2()
        .child(div().text_xl().font_bold().child(format!("Hello, {name}")))
        .child(div().child(NOTE)))
}

/// A page without a loader: no props, and its document described from them.
fn load(_: RouteParams, wants: Wants) -> BoxFuture<Result<Loaded, LoadError>> {
    Box::pin(async move {
        Ok(Loaded {
            props: Vec::new(),
            rendered: match wants {
                Wants::Props => None,
                Wants::PropsAndRender => Some(Ok(Rendered::Described(Document::describe(&())))),
            },
        })
    })
}

fn bundle() -> AppBundle {
    AppBundle::new(AppManifest::new().page(PageMeta {
        route: ROUTE,
        module_path: module_path!(),
        function: "hello",
        capabilities: CapabilityMask::EMPTY,
        runs: Runs::Guest,
        has_loader: false,
        data: None,
        load,
        first_frame: Some(hello),
        build: None,
        file: file!(),
        line: line!(),
    }))
    .expect("the app builds")
}

/// A module that says it serves the page (the server never runs it; it only starts with one).
fn stand_in_module(bundle: &AppBundle) -> GuestModule {
    let payload = Description {
        contract: rweb_view::guest::CONTRACT,
        level: Some(rweb_view::vocab::LEVEL),
        routes: vec![ROUTE.into()],
        build: None,
    }
    .encode();
    let mut section = vec![NAME.len() as u8];
    section.extend_from_slice(NAME.as_bytes());
    section.extend_from_slice(&payload);
    let mut m = b"\0asm\x01\0\0\0".to_vec();
    m.push(0);
    m.push(section.len() as u8);
    m.extend_from_slice(&section);
    GuestModule::from_bytes(m, bundle).expect("a module")
}

/// The Rust server on a loopback port, stopped when dropped.
struct RustServer {
    rt: tokio::runtime::Runtime,
    addr: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
}

impl RustServer {
    fn start() -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("a runtime");
        let bundle = bundle();
        let module = stand_in_module(&bundle);
        let server = Server::new(bundle, ServerConfig::default().with_guest(module))
            .expect("the server starts");
        let listener = rt
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .expect("a loopback port");
        let addr = listener.local_addr().expect("an address").to_string();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        rt.spawn(async move {
            let _ = server
                .serve(listener, async move {
                    let _ = stopped.await;
                })
                .await;
        });
        Self {
            rt,
            addr,
            stop: Some(stop),
        }
    }
}

impl Drop for RustServer {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

// ---- the Node server ----------------------------------------------------------------------

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn node() -> String {
    std::env::var("RWEB_NODE").unwrap_or_else(|_| "node".to_owned())
}

/// The example's server under Node on a loopback port it picks, killed when dropped.
struct NodeServer {
    child: Child,
    addr: String,
    /// How it compresses first frames: `native` (Node's zstd) or `raw` (raw blocks).
    zstd: String,
}

impl NodeServer {
    /// Starts it; `raw` makes it write first frames as raw blocks even where Node has zstd.
    fn start(raw: bool) -> Self {
        let script = repo_root().join("examples/node-pages/dist/server.js");
        assert!(
            script.is_file(),
            "this test needs the built TypeScript package and example: no {}; run `npm ci --ignore-scripts && npm run build` in sdk/typescript",
            script.display()
        );
        let mut command = Command::new(node());
        command
            .arg(&script)
            .env("PORT", "0")
            .env("HOST", "127.0.0.1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if raw {
            command.env("RWEB_ZSTD", "raw");
        } else {
            command.env_remove("RWEB_ZSTD");
        }
        let child = command.spawn().unwrap_or_else(|e| {
            panic!(
                "this test needs Node: cannot run `{}` ({e}); install Node 20 or later, or name it in RWEB_NODE",
                node()
            )
        });
        // From here on, dropping `server` kills the process, whatever happens next.
        let mut server = Self {
            child,
            addr: String::new(),
            zstd: String::new(),
        };
        let stdout = server.child.stdout.take().expect("stdout is piped");
        let mut line = String::new();
        BufReader::new(stdout)
            .read_line(&mut line)
            .expect("the server writes a line");
        // `listening on http://127.0.0.1:PORT (zstd: native)`
        let rest = line
            .trim()
            .strip_prefix("listening on http://")
            .unwrap_or_else(|| panic!("the Node server did not start: {line:?}"));
        let (addr, zstd) = rest.split_once(" (zstd: ").expect("its zstd");
        server.addr = addr.to_owned();
        server.zstd = zstd.trim_end_matches(')').to_owned();
        server
    }
}

impl Drop for NodeServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ---- requests -----------------------------------------------------------------------------

/// An answer: status, the headers a page answer is about, and the body.
#[derive(Debug, PartialEq)]
struct Answer {
    status: u16,
    headers: Vec<(&'static str, Option<String>)>,
    body: Body,
}

/// A body: frames (each kind with its payload, compressed ones decompressed) or bytes.
#[derive(Debug, PartialEq)]
enum Body {
    Frames(u8, Vec<(u8, Vec<u8>)>),
    Bytes(String),
}

const HEADERS: [&str; 5] = [
    "content-type",
    "vary",
    "allow",
    "cache-control",
    "content-encoding",
];

/// Sends one request to `addr` over a fresh connection.
fn send(
    rt: &tokio::runtime::Runtime,
    addr: &str,
    method: &str,
    path: &str,
    headers: &[(&str, &[u8])],
) -> Answer {
    let (addr, method, path) = (addr.to_owned(), method.to_owned(), path.to_owned());
    let headers: Vec<(String, Vec<u8>)> = headers
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.to_vec()))
        .collect();
    rt.block_on(async move {
        let tcp = tokio::net::TcpStream::connect(&addr)
            .await
            .expect("connects");
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tcp))
            .await
            .expect("a handshake");
        tokio::spawn(conn);
        let mut req = hyper::Request::builder()
            .method(method.as_str())
            .uri(path.as_str())
            .header("host", addr.as_str());
        for (k, v) in &headers {
            req = req.header(
                k.as_str(),
                hyper::header::HeaderValue::from_bytes(v).expect("a header value"),
            );
        }
        let res = sender
            .send_request(req.body(Empty::<Bytes>::new()).expect("a request"))
            .await
            .expect("an answer");
        let status = res.status().as_u16();
        let picked = HEADERS
            .iter()
            .map(|h| {
                (
                    *h,
                    res.headers()
                        .get(*h)
                        .map(|v| v.to_str().expect("text").to_owned()),
                )
            })
            .collect::<Vec<_>>();
        let is_frame = res
            .headers()
            .get("content-type")
            .is_some_and(|v| v == MEDIA_FRAME);
        let bytes = res.into_body().collect().await.expect("a body").to_bytes();
        let body = if is_frame && !bytes.is_empty() {
            frames(&bytes)
        } else {
            Body::Bytes(String::from_utf8(bytes.to_vec()).expect("UTF-8"))
        };
        Answer {
            status,
            headers: picked,
            body,
        }
    })
}

/// A frame stream's flags and frames, compressed payloads decompressed by the runtime's own
/// decompressor (so the Node server's zstd frames are read as a client reads them).
fn frames(bytes: &[u8]) -> Body {
    let limits = FrameLimits::DEFAULT;
    let mut dec = FrameDecoder::new(limits);
    let mut input = bytes;
    let mut out = Vec::new();
    while let Some(f) = dec.feed(&mut input).expect("a valid stream") {
        let kind = f.kind().as_u8();
        let payload = match &f {
            Frame::RouteHeader(h) => h.encode(),
            Frame::ServerError(e) => e.encode(),
            Frame::GuestModule(g) => g.encode(),
            Frame::GuestInput(i) => i.encode(),
            Frame::ServerPage(_) => panic!("neither server drives this page"),
            Frame::FirstFrame(c) | Frame::Document(c) | Frame::Scene(c) | Frame::GuestBytes(c) => {
                decompress(c, &limits).expect("it decompresses")
            }
        };
        out.push((kind, payload));
    }
    dec.finish().expect("a whole stream");
    Body::Frames(dec.flags().bits(), out)
}

/// The frames of a full stream that are about a page's guest module.
const MODULE_KINDS: [u8; 3] = [
    FrameKind::GuestModule.as_u8(),
    FrameKind::GuestInput.as_u8(),
    FrameKind::GuestBytes.as_u8(),
];

/// Request headers as text, for a failure's message.
fn shown(headers: &[(&str, &[u8])]) -> String {
    headers
        .iter()
        .map(|(k, v)| format!("{k}: {}", String::from_utf8_lossy(v)))
        .collect::<Vec<_>>()
        .join("; ")
}

const HTML: &[u8] = b"text/html";
const MARKDOWN: &[u8] = b"text/markdown";
const FRAME: &[u8] = MEDIA_FRAME.as_bytes();

/// A request: method, path and headers.
type Asked = (
    &'static str,
    &'static str,
    Vec<(&'static str, &'static [u8])>,
);

/// The requests both servers answer the same.
fn requests() -> Vec<Asked> {
    let ahead = vec![
        ("accept", FRAME),
        ("x-rweb-mode", b"frame".as_slice()),
        ("x-rweb-purpose", b"ahead".as_slice()),
    ];
    vec![
        ("GET", "/hello/Ada", vec![("accept", HTML)]),
        ("GET", "/hello/Ada", vec![]),
        (
            "GET",
            "/hello/Ada?x=1",
            vec![(
                "accept",
                b"text/html,application/xhtml+xml,*/*;q=0.8".as_slice(),
            )],
        ),
        // A value with escapes and markup, rendered as the path has it.
        (
            "GET",
            "/hello/J%C3%BCrg%20%3Cb%3E%22'",
            vec![("accept", HTML)],
        ),
        ("GET", "/hello/Ada", vec![("accept", MARKDOWN)]),
        ("HEAD", "/hello/Ada", vec![("accept", HTML)]),
        (
            "GET",
            "/hello/Ada",
            vec![("accept", FRAME), ("x-rweb-mode", b"frame".as_slice())],
        ),
        ("GET", "/hello/Ada", ahead.clone()),
        ("HEAD", "/hello/Ada", vec![("accept", FRAME)]),
        ("GET", "/nowhere", vec![("accept", HTML)]),
        ("GET", "/nowhere", vec![("accept", MARKDOWN)]),
        ("GET", "/nowhere", vec![("accept", FRAME)]),
        ("GET", "/hello/Ada/", vec![("accept", HTML)]),
        ("GET", "/hello/%C3", vec![("accept", HTML)]),
        ("GET", "/hello/%C3", vec![("accept", FRAME)]),
        ("GET", "/hello/%zz", vec![("accept", MARKDOWN)]),
        ("GET", "/hello/%+f", vec![("accept", MARKDOWN)]),
        ("POST", "/hello/Ada", vec![("accept", HTML)]),
        ("DELETE", "/hello/Ada", vec![("accept", FRAME)]),
        (
            "GET",
            "/hello/Ada",
            vec![("accept", b"image/png".as_slice())],
        ),
        (
            "GET",
            "/hello/Ada",
            vec![("accept", FRAME), ("x-rweb-mode", b"code".as_slice())],
        ),
        (
            "GET",
            "/hello/Ada",
            vec![("accept", FRAME), ("x-rweb-mode", b"fr\xe9me".as_slice())],
        ),
        (
            "GET",
            "/hello/Ada",
            vec![("accept", FRAME), ("x-rweb-purpose", b"ahead".as_slice())],
        ),
        (
            "GET",
            "/hello/Ada",
            vec![
                ("accept", FRAME),
                ("x-rweb-guests", b"0123456789abcdef".as_slice()),
            ],
        ),
        ("GET", "/_rweb/nothing", vec![("accept", HTML)]),
        ("GET", "/_rweb", vec![]),
    ]
}

// ---- the client ---------------------------------------------------------------------------

struct Unpark(std::thread::Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Runs `f` on this thread to its end, parking between wakes (the deadline only guards
/// against a deadlock).
fn block_on<T>(f: impl Future<Output = T> + 'static) -> T {
    let mut f: LocalFuture<T> = Box::pin(f);
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        assert!(Instant::now() < deadline, "deadlock guard: nothing moved");
        std::thread::park_timeout(Duration::from_secs(1));
    }
}

/// What the client runtime reads of the page at `path` on `addr` in `mode`: the route header
/// and the first frame, and the kinds of anything else.
fn read_page(
    fetcher: &ThreadedFetcher,
    addr: &str,
    path: &str,
    mode: RequestMode,
) -> (RouteHeader, Vec<u8>, Vec<&'static str>) {
    let fetcher = fetcher.clone();
    let origin = format!("http://{addr}");
    let path = path.to_owned();
    block_on(async move {
        let stats = TransferStats::default();
        let limits = RuntimeLimits::DEFAULT;
        let mut stream = open_page(
            &fetcher,
            &origin,
            &path,
            mode,
            None,
            SiteContext::SameSite,
            &limits,
            &stats,
        )
        .await
        .expect("the page opens");
        let (mut header, mut frame, mut others) = (None, None, Vec::new());
        while let Some(item) = stream.next().await.expect("the stream reads") {
            match item {
                StreamItem::Header(h) => header = Some(h),
                StreamItem::FirstFrame(f) => frame = Some(f),
                StreamItem::GuestModule(_) => others.push("guest module"),
                StreamItem::GuestInput(_) => others.push("guest input"),
                other => panic!("not part of this page: {other:?}"),
            }
        }
        (
            header.expect("a route header"),
            frame.expect("a first frame"),
            others,
        )
    })
}

/// What the window draws of `tree`, node by node in document order.
fn drawn(tree: &Tree) -> Vec<String> {
    tree.walk()
        .map(|(id, node, depth)| format!("{}{id} {:?}", "  ".repeat(depth - 1), draw(node)))
        .collect()
}

fn tree_of(frame: &[u8]) -> Tree {
    let mut tree = Tree::new();
    tree.apply_snapshot(frame, &Limits::DEFAULT)
        .expect("the first frame builds a tree");
    tree
}

/// An engine for a browser that runs guests: a page without a module never asks it.
struct Untouched;

impl GuestEngine for Untouched {
    fn compile(&self, _: VerifiedModule) -> LocalFuture<Result<Rc<dyn Compiled>, StopReason>> {
        panic!("a module was compiled for a page that has none")
    }
}

/// What a browser tab shows of the page at `path` on `addr`: its text, the banner over it and
/// the notice line.
fn opened(fetcher: &ThreadedFetcher, addr: &str, path: &str) -> (String, String, String) {
    let runtime = rweb_browser::runtime(
        Rc::new(fetcher.clone()),
        Rc::new(BrowserEmbedder::new()),
        RuntimeLimits::DEFAULT,
        None,
    )
    .with_guest_engine(Rc::new(Untouched));
    let mut tab = BrowserTab::new(Rc::new(runtime));
    let mut next = tab.submit(&format!("http://{addr}{path}"));
    while let Some(nav) = next.take() {
        let result = block_on(nav.future);
        next = tab.finished(nav.generation, result).next();
    }
    let notice = tab.notice().unwrap_or_default().to_owned();
    match tab.render() {
        PageView::Page {
            output: PageOutput::Element(root),
            banner,
            ..
        } => {
            let banner = banner.map(|b| b.to_string()).unwrap_or_default();
            (root.text(), banner, notice)
        }
        other => panic!("not the page's first frame: {other:?}"),
    }
}

// ---- the test -----------------------------------------------------------------------------

#[test]
#[ignore = "needs Node and the built TypeScript package; see the module's documentation"]
fn a_page_served_by_node_is_the_page_served_by_rust() {
    let rust = RustServer::start();
    let fetcher =
        ThreadedFetcher::native(NativeConfig::default(), CookieJar::default()).expect("a fetcher");
    for raw in [false, true] {
        let node = NodeServer::start(raw);
        eprintln!("the Node server's first frames: zstd {}", node.zstd);
        assert!(!raw || node.zstd == "raw", "{}", node.zstd);

        // The client runtime: the frame a fetch ahead holds, and what a full load reads.
        for path in ["/hello/Ada", "/hello/J%C3%BCrg%20%3Cb%3E"] {
            let (rust_header, rust_frame, _) =
                read_page(&fetcher, &rust.addr, path, RequestMode::FrameOnly);
            let (node_header, node_frame, others) =
                read_page(&fetcher, &node.addr, path, RequestMode::FrameOnly);
            assert_eq!(node_header, rust_header, "{path}");
            assert_eq!(node_header.target, ROUTE);
            assert!(others.is_empty(), "{others:?}");
            assert_eq!(node_frame, rust_frame, "{path}: the first frame's bytes");
            let (rust_tree, node_tree) = (tree_of(&rust_frame), tree_of(&node_frame));
            assert_eq!(node_tree, rust_tree, "{path}");
            assert_eq!(drawn(&node_tree), drawn(&rust_tree), "{path}");
            assert!(rust_tree.dump().contains(NOTE), "{}", rust_tree.dump());

            let (rust_header, rust_full, rust_others) =
                read_page(&fetcher, &rust.addr, path, RequestMode::Full);
            let (node_header, node_full, node_others) =
                read_page(&fetcher, &node.addr, path, RequestMode::Full);
            assert_eq!(node_header, rust_header);
            assert_eq!(node_full, rust_full, "{path}: the full load's first frame");
            assert_eq!(rust_others, ["guest module", "guest input"]);
            assert!(node_others.is_empty(), "{node_others:?}");
        }

        // A tab opens the page: its first frame, and word that nothing runs it.
        let (text, banner, notice) = opened(&fetcher, &node.addr, "/hello/Ada");
        assert!(text.contains("Hello, Ada") && text.contains(NOTE), "{text}");
        assert!(banner.contains("not interactive"), "{banner}");
        assert!(notice.contains("does not respond to input"), "{notice}");

        // Every request: the same status, headers and body from both.
        for (method, path, headers) in requests() {
            let mut from_rust = send(&rust.rt, &rust.addr, method, path, &headers);
            let from_node = send(&rust.rt, &node.addr, method, path, &headers);
            let what = format!("{method} {path} {}", shown(&headers));
            // What a full stream says of the Rust server's module has no counterpart.
            if let Body::Frames(_, frames) = &mut from_rust.body {
                frames.retain(|(kind, _)| !MODULE_KINDS.contains(kind));
            }
            assert_eq!(from_node, from_rust, "{what}");
        }
        // The full stream, asked for as a client asks: route header and first frame.
        let full = send(
            &rust.rt,
            &node.addr,
            "GET",
            "/hello/Ada",
            &[("accept", FRAME)],
        );
        assert!(
            matches!(&full.body, Body::Frames(0, f) if f.len() == 2),
            "{full:?}"
        );
    }
}
