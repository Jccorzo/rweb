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
//! An article (`/guide`) is a document page in the one and a content page in the other: both send
//! the same view tree, and a tab draws the same document from either. A long one
//! (`/handbook/{chapters}`) comes from Node in parts, and is whole in the end.
//!
//! A 3D scene (`/showroom`) is the orders example's in the one and written by hand in the other:
//! both send the same bytes, a tab hands the renderer the same scene, and an ordinary browser
//! and an agent get the same words. A client from before that form of a scene gets the scene
//! from Rust, in Rust's own encoding, and from Node the page in words.
//!
//! It needs Node and the built package, so it is ignored by default. With Node 20 or later
//! installed and `npm ci --ignore-scripts && npm run build` run in `sdk/typescript`:
//!
//! ```text
//! cargo test -p rweb-browser --test node_pages -- --ignored
//! ```
//!
//! Without them it fails and says what is missing. `RWEB_NODE` names another `node` to use.

mod node;

use std::rc::Rc;

use http_body_util::{BodyExt, Empty};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use node::{NodeServer, block_on};
use rweb::data::{DataKind, PageData};
use rweb::doc::content::{Content, ContentReader};
use rweb::doc::{
    Alignment, CodeBlock, DocBlock, Document, InlineSpan, ListBlock, TableBlock, TableCell,
};
use rweb::guest::{PageArgs, PageError};
use rweb::meta::{
    AppManifest, BoxFuture, LoadError, Loaded, PageMeta, Rendered, RouteParams, Runs, Wants,
};
use rweb::scene::{Scene3dDesc, wire};
use rweb::ui::{App, Div, Window, div, v_flex};
use rweb_3d::draw::CleanScene;
use rweb_3d::loader::{GltfLimits, ImageState, ModelData, load as load_model};
use rweb_3d::quota::GpuAccount;
use rweb_browser::embedder::BrowserEmbedder;
use rweb_browser::net::ThreadedFetcher;
use rweb_browser::page::draw;
use rweb_browser::tab::{BrowserTab, PageOutput, PageView};
use rweb_protocol::CapabilityMask;
use rweb_protocol::cookie::SiteContext;
use rweb_protocol::frame::{Frame, FrameDecoder, FrameKind, FrameLimits};
use rweb_protocol::http::{ACCEPT_PLAIN_FRAMES, MEDIA_FRAME, RequestMode};
use rweb_protocol::payload::RouteHeader;
use rweb_runtime::RuntimeLimits;
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::guest::{GuestEngine, GuestModule as Compiled, StopReason, VerifiedModule};
use rweb_runtime::native::NativeConfig;
use rweb_runtime::transport::{
    FetchError, Fetcher, LocalFuture, Request, Response, StreamItem, TransferStats, decompress,
    fetch_asset, open_page,
};
use rweb_server::AppBundle;
use rweb_server::guest::GuestModule;
use rweb_server::http::{Server, ServerConfig};
use rweb_view::guest::section::{Description, NAME};
use rweb_view::{Limits, Tree, decode, encode_sized};

const ROUTE: &str = "/hello/{name}";
const GUIDE: &str = "/guide";
const SHOWROOM: &str = "/showroom";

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

/// The article, as `examples/node-pages/src/guide.ts` writes it.
fn guide() -> Document {
    let t = |s: &str| InlineSpan::text(s);
    let line = |s: &str| vec![DocBlock::text(s)];
    let cells = |words: &[&str]| -> Vec<TableCell> { words.iter().map(|w| vec![t(w)]).collect() };
    let steps = ListBlock {
        start: Some(1),
        items: vec![
            line("measure the largest item,"),
            line("add a hand's width on each side."),
        ],
    };
    let list = ListBlock {
        start: None,
        items: vec![
            line("Check the address against the order."),
            vec![DocBlock::text("Pick a box:"), DocBlock::List(steps)],
            vec![DocBlock::Paragraph(vec![
                InlineSpan::Strikethrough(vec![t("Print two labels.")]),
                t(" One label is enough."),
            ])],
        ],
    };
    let table = TableBlock {
        header: cells(&["Box", "Holds", "Shelf"]),
        rows: vec![
            cells(&["Small", "2 kg", "A"]),
            cells(&["Large", "15 kg", "C"]),
            cells(&["Pallet"]),
        ],
        alignments: vec![Alignment::None, Alignment::Right, Alignment::Center],
    };
    Document {
        title: Some("How we pack an order".into()),
        blocks: vec![
            DocBlock::heading(1, "How we pack an order"),
            DocBlock::Paragraph(vec![
                t("Every parcel leaves with a "),
                InlineSpan::Strong(vec![t("packing slip")]),
                t(", a label and enough padding. What you put in "),
                InlineSpan::link("/basket", "your basket"),
                t(" is what we pack, "),
                InlineSpan::Emphasis(vec![t("in that order")]),
                t("."),
            ]),
            DocBlock::heading(2, "Before you start"),
            DocBlock::List(list),
            DocBlock::Quote(vec![
                DocBlock::text("If it rattles, it is not packed."),
                DocBlock::Paragraph(vec![InlineSpan::Emphasis(vec![t("The night shift")])]),
            ]),
            DocBlock::heading(2, "Boxes"),
            DocBlock::Table(table),
            DocBlock::heading(2, "The label"),
            DocBlock::Paragraph(vec![
                t("A label is one line of "),
                InlineSpan::code("key=value"),
                t(" pairs. "),
                InlineSpan::Link {
                    href: "/note".into(),
                    spans: vec![InlineSpan::Strong(vec![t("The order's own page")])],
                },
                t(" has a copy."),
            ]),
            DocBlock::Code(CodeBlock {
                language: Some("ini".into()),
                code: "to=Ada Lovelace\nbox=small\n  fragile=yes\n".into(),
            }),
            DocBlock::Rule,
            DocBlock::Paragraph(vec![
                t("The warehouse"),
                InlineSpan::LineBreak,
                t("Open from 6 to 22"),
            ]),
        ],
    }
}

fn load_guide(_: RouteParams, wants: Wants) -> BoxFuture<Result<Loaded, LoadError>> {
    Box::pin(async move {
        Ok(Loaded {
            props: Vec::new(),
            rendered: match wants {
                Wants::Props => None,
                Wants::PropsAndRender => Some(Ok(Rendered::Document(guide()))),
            },
        })
    })
}

/// The scene that `examples/node-pages/src/showroom.ts` describes.
fn showroom() -> Scene3dDesc {
    rweb_example_orders::showroom::showroom_page()
}

/// The same in words, as that file writes them.
fn showroom_in_words() -> Document {
    let edges = ["60", "70", "80", "90", "100"];
    let parcels = ListBlock {
        start: Some(1),
        items: edges
            .map(|edge| {
                vec![DocBlock::text(format!(
                    "a cardboard box with a strip of tape, {edge} cm on each side"
                ))]
            })
            .to_vec(),
    };
    Document {
        title: Some("The showroom".into()),
        blocks: vec![
            DocBlock::heading(1, "The showroom"),
            DocBlock::text(
                "The parcels of the day, side by side on a grey floor under a blue sky:",
            ),
            DocBlock::List(parcels),
            DocBlock::Paragraph(vec![InlineSpan::link(GUIDE, "How we pack an order")]),
        ],
    }
}

fn load_showroom(_: RouteParams, wants: Wants) -> BoxFuture<Result<Loaded, LoadError>> {
    Box::pin(async move {
        Ok(Loaded {
            props: Vec::new(),
            rendered: match wants {
                Wants::Props => None,
                Wants::PropsAndRender => Some(Ok(Rendered::Scene {
                    scene: Box::new(showroom()),
                    described: showroom_in_words(),
                })),
            },
        })
    })
}

fn bundle() -> AppBundle {
    let hello = PageMeta {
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
    };
    let guide = PageMeta {
        route: GUIDE,
        function: "guide",
        data: Some(DataKind::Document),
        load: load_guide,
        first_frame: None,
        ..hello
    };
    let showroom = PageMeta {
        route: SHOWROOM,
        function: "showroom",
        data: Some(DataKind::Scene),
        load: load_showroom,
        ..guide
    };
    let manifest = AppManifest::new().page(hello).page(guide).page(showroom);
    AppBundle::new(manifest).expect("the app builds")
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
            Frame::FirstFrame(c)
            | Frame::Document(c)
            | Frame::Scene(c)
            | Frame::GuestBytes(c)
            | Frame::Content(c)
            | Frame::SceneDesc(c) => decompress(c, &limits).expect("it decompresses"),
            Frame::FirstFramePlain(b)
            | Frame::DocumentPlain(b)
            | Frame::ScenePlain(b)
            | Frame::ContentPlain(b)
            | Frame::SceneDescPlain(b) => b.clone(),
            Frame::ContentEnd => Vec::new(),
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
const PLAIN: &[u8] = ACCEPT_PLAIN_FRAMES.as_bytes();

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
        (
            "GET",
            "/hello/Ada",
            vec![("accept", PLAIN), ("x-rweb-mode", b"frame".as_slice())],
        ),
        ("HEAD", "/hello/Ada", vec![("accept", PLAIN)]),
        ("GET", "/nowhere", vec![("accept", PLAIN)]),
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

/// A client from before scenes had a form any language writes: it does not say that it reads one.
#[derive(Clone)]
struct Older(ThreadedFetcher);

impl Fetcher for Older {
    fn fetch(&self, mut request: Request) -> LocalFuture<Result<Response, FetchError>> {
        for (name, value) in &mut request.headers {
            if name == "accept" {
                *value = value.replace(";scene=1", "");
            }
        }
        self.0.fetch(request)
    }
}

/// A browser tab with the page at `path` on `addr`, all of it.
fn tab(fetcher: &(impl Fetcher + Clone + 'static), addr: &str, path: &str) -> BrowserTab {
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
    tab
}

/// What a browser tab shows of the page at `path` on `addr`: its text, the banner over it and
/// the notice line.
fn opened(fetcher: &ThreadedFetcher, addr: &str, path: &str) -> (String, String, String) {
    let mut tab = tab(fetcher, addr, path);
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

/// The document a browser tab draws of the page at `path` on `addr`.
fn document(fetcher: &(impl Fetcher + Clone + 'static), addr: &str, path: &str) -> Document {
    let mut tab = tab(fetcher, addr, path);
    assert_eq!(tab.notice(), None, "{path}");
    match tab.render() {
        PageView::Page {
            output: PageOutput::Document(doc),
            banner: None,
            ..
        } => doc,
        other => panic!("not a document: {other:?}"),
    }
}

/// The scene a browser tab hands to the renderer of the page at `path` on `addr`.
fn scene(fetcher: &(impl Fetcher + Clone + 'static), addr: &str, path: &str) -> Box<Scene3dDesc> {
    let mut tab = tab(fetcher, addr, path);
    assert_eq!(tab.notice(), None, "{path}");
    match tab.render() {
        PageView::Page {
            output: PageOutput::Scene(scene),
            banner: None,
            ..
        } => scene,
        other => panic!("not a scene: {other:?}"),
    }
}

/// The title and the words of an HTML page, piece by piece between its tags.
fn words(answer: &Answer) -> (String, Vec<String>) {
    let Body::Bytes(html) = &answer.body else {
        panic!("not HTML: {answer:?}")
    };
    let within = |tag: &str| {
        let from = html.split_once(&format!("<{tag}>")).expect("its start").1;
        from.split_once(&format!("</{tag}>")).expect("its end").0
    };
    let pieces = within("main")
        .split('<')
        .filter_map(|piece| piece.split_once('>'));
    let words = pieces.map(|(_, text)| text.trim().to_owned());
    (
        within("title").to_owned(),
        words.filter(|text| !text.is_empty()).collect(),
    )
}

/// The model in `file`, with its pictures decoded.
fn model(file: &[u8]) -> ModelData {
    let account = GpuAccount::standalone(64 << 20);
    let mut model = load_model(file, &GltfLimits::DEFAULT, &account).expect("a model");
    while model.decode_next_image(&GltfLimits::DEFAULT, &account) {}
    model
}

/// What is drawn of `model`: each mesh's vertices and triangles, the materials, the pixels of
/// the pictures, and where the meshes are.
fn drawn_of(model: &ModelData) -> impl PartialEq + std::fmt::Debug + use<> {
    let primitives = model.meshes.iter().flat_map(|mesh| &mesh.primitives);
    let pictures = model.images.iter().map(|image| match image {
        ImageState::Decoded(d) => (d.width, d.height, d.rgba.clone()),
        other => panic!("not decoded: {other:?}"),
    });
    (
        primitives
            .map(|p| (p.vertices.clone(), p.indices.clone(), p.material))
            .collect::<Vec<_>>(),
        model.materials.clone(),
        pictures.collect::<Vec<_>>(),
        model.instances.clone(),
    )
}

/// The text the document view draws of `doc`, block by block: what is read, found and copied.
fn lines(doc: &Document) -> Vec<String> {
    let index = rweb_flow::flat::DocIndex::new(&doc.blocks);
    index.blocks.iter().map(|b| b.text.clone()).collect()
}

// ---- the tests ----------------------------------------------------------------------------

const VIEW: &[u8] = b"application/x-rweb-frame;level=6";
const VIEW_PLAIN: &[u8] = b"application/x-rweb-frame;level=6;frames=plain";

#[test]
#[ignore = "needs Node and the built TypeScript package; see the module's documentation"]
fn an_article_served_by_node_is_the_article_served_by_rust() {
    let rust = RustServer::start();
    let fetcher =
        ThreadedFetcher::native(NativeConfig::default(), CookieJar::default()).expect("a fetcher");
    let content = Content::new(&guide()).expect("a view");
    for raw in [false, true] {
        let node = NodeServer::start(if raw { &[("RWEB_ZSTD", "raw")] } else { &[] });
        // The same answers: the first content with all of the article, and its end.
        for (method, headers) in [
            ("GET", vec![("accept", VIEW)]),
            (
                "GET",
                vec![("accept", VIEW), ("x-rweb-mode", b"frame".as_slice())],
            ),
            ("GET", vec![("accept", VIEW_PLAIN)]),
            ("HEAD", vec![("accept", VIEW)]),
            ("GET", vec![("accept", MARKDOWN)]),
            ("HEAD", vec![("accept", HTML)]),
        ] {
            let from_rust = send(&rust.rt, &rust.addr, method, GUIDE, &headers);
            let from_node = send(&rust.rt, &node.addr, method, GUIDE, &headers);
            assert_eq!(from_node, from_rust, "{method} {}", shown(&headers));
            if let Body::Frames(_, frames) = &from_node.body {
                let kinds: Vec<u8> = frames.iter().map(|(k, _)| *k).collect();
                assert_eq!(kinds.len(), 3, "{kinds:?}");
                assert_eq!(kinds[2], FrameKind::ContentEnd.as_u8());
                assert_eq!(frames[1].1, content.first(usize::MAX), "the view tree");
            }
        }
        // The same document, drawn as the same lines.
        let drawn = document(&fetcher, &node.addr, GUIDE);
        assert_eq!(drawn, document(&fetcher, &rust.addr, GUIDE));
        assert_eq!(drawn, guide());
        assert_eq!(lines(&drawn), lines(&guide()));
        // Its HTML is a text's elements, and nothing that runs.
        let html = send(&rust.rt, &node.addr, "GET", GUIDE, &[("accept", HTML)]);
        let Body::Bytes(html) = html.body else {
            panic!("not HTML")
        };
        for tag in ["<ul ", "<ol ", "<blockquote ", "<pre ", "<table ", "<hr "] {
            assert!(html.contains(tag), "{tag}: {html}");
        }
        assert!(!html.contains("<script"), "{html}");
        // A client that does not say it reads these elements: one page without logic, whose
        // first frame is one tree with the same text.
        let old = send(&rust.rt, &node.addr, "GET", GUIDE, &[("accept", FRAME)]);
        let Body::Frames(0, frames) = old.body else {
            panic!("{old:?}")
        };
        assert_eq!(frames[1].0, FrameKind::FirstFrame.as_u8());
        let mut whole = Vec::new();
        let ops = decode(&frames[1].1, &Limits::DEFAULT).expect("operations");
        encode_sized(&ops, &mut whole);
        let (_, read) = ContentReader::first(&whole).expect("an article");
        assert_eq!(read, guide());
    }
}

const SCENE: &[u8] = b"application/x-rweb-frame;level=6;scene=1";
const SCENE_PLAIN: &[u8] = b"application/x-rweb-frame;level=6;scene=1;frames=plain";

#[test]
#[ignore = "needs Node and the built TypeScript package; see the module's documentation"]
fn a_scene_served_by_node_is_the_scene_served_by_rust() {
    let rust = RustServer::start();
    let fetcher =
        ThreadedFetcher::native(NativeConfig::default(), CookieJar::default()).expect("a fetcher");
    let written = wire::encode(&showroom()).expect("a scene");
    let frame = ("x-rweb-mode", b"frame".as_slice());
    let ahead = ("x-rweb-purpose", b"ahead".as_slice());
    for raw in [false, true] {
        let node = NodeServer::start(if raw { &[("RWEB_ZSTD", "raw")] } else { &[] });
        // The same answers: the route header and the scene, byte for byte.
        for (method, headers) in [
            ("GET", vec![("accept", SCENE)]),
            ("GET", vec![("accept", SCENE), frame]),
            ("GET", vec![("accept", SCENE), frame, ahead]),
            ("GET", vec![("accept", SCENE_PLAIN)]),
            ("GET", vec![("accept", SCENE_PLAIN), frame]),
            ("HEAD", vec![("accept", SCENE)]),
            ("HEAD", vec![("accept", SCENE_PLAIN)]),
            ("GET", vec![("accept", MARKDOWN)]),
            ("HEAD", vec![("accept", HTML)]),
        ] {
            let from_rust = send(&rust.rt, &rust.addr, method, SHOWROOM, &headers);
            let from_node = send(&rust.rt, &node.addr, method, SHOWROOM, &headers);
            let what = format!("{method} {}", shown(&headers));
            assert_eq!(from_node, from_rust, "{what}");
            assert_eq!(from_node.status, 200, "{what}");
            if let Body::Frames(_, frames) = &from_node.body {
                let kind = if headers[0].1 == SCENE {
                    FrameKind::SceneDesc
                } else {
                    FrameKind::SceneDescPlain
                };
                assert_eq!(frames.len(), 2, "{what}");
                assert_eq!(frames[1], (kind.as_u8(), written.clone()), "{what}");
            }
        }
        // The same scene in a tab, and in the renderer's hands with nothing of it mended.
        let from_node = scene(&fetcher, &node.addr, SHOWROOM);
        assert_eq!(from_node, scene(&fetcher, &rust.addr, SHOWROOM));
        assert_eq!(*from_node, showroom());
        let clean = CleanScene::new(&from_node);
        assert_eq!(clean, CleanScene::new(&showroom()));
        assert_eq!(clean.warnings, Vec::<String>::new());
        assert_eq!(clean.models.len(), 6);
        // The same words for an ordinary browser, and nothing that runs or draws.
        let html = |addr| send(&rust.rt, addr, "GET", SHOWROOM, &[("accept", HTML)]);
        let (from_rust, from_node) = (html(&rust.addr), html(&node.addr));
        assert_eq!(from_node.headers, from_rust.headers);
        assert_eq!(words(&from_node), words(&from_rust));
        let (title, said) = words(&from_node);
        assert_eq!(title, "The showroom");
        assert_eq!(said.len(), 8, "{said:?}");
        let Body::Bytes(html) = from_node.body else {
            panic!("not HTML")
        };
        for nothing in ["<script", "<canvas", ".glb"] {
            assert!(!html.contains(nothing), "{nothing}: {html}");
        }
    }
}

/// A client that names no version of the written form is one of this SDK's from before it: the
/// Rust server sends it the scene in the SDK's own encoding, which no other server writes. From
/// Node it gets the page in words.
#[test]
#[ignore = "needs Node and the built TypeScript package; see the module's documentation"]
fn an_older_client_gets_rusts_own_scene_from_rust_and_the_words_from_node() {
    let rust = RustServer::start();
    let fetcher =
        ThreadedFetcher::native(NativeConfig::default(), CookieJar::default()).expect("a fetcher");
    let older = Older(fetcher);
    let own = PageData::Scene(Box::new(showroom()))
        .encode()
        .expect("its encoding");
    let content = Content::new(&showroom_in_words()).expect("a view");
    let node = NodeServer::start(&[]);
    let asked = |addr: &str, accept| {
        let answer = send(&rust.rt, addr, "GET", SHOWROOM, &[("accept", accept)]);
        let Body::Frames(flags, frames) = answer.body else {
            panic!("not frames")
        };
        assert_eq!(answer.status, 200);
        (flags, frames)
    };
    let data = rweb_protocol::frame::StreamFlags::PAGE_DATA.bits();
    for (accept, scene, words) in [
        (VIEW, FrameKind::Scene, FrameKind::Content),
        (VIEW_PLAIN, FrameKind::ScenePlain, FrameKind::ContentPlain),
    ] {
        let (flags, frames) = asked(&rust.addr, accept);
        assert_eq!((flags, frames.len()), (data, 2));
        assert_eq!(frames[1], (scene.as_u8(), own.clone()));
        let (flags, frames) = asked(&node.addr, accept);
        assert_eq!((flags, frames.len()), (data, 3));
        assert_eq!(
            frames[1],
            (words.as_u8(), content.first(usize::MAX).to_vec())
        );
        assert_eq!(frames[2].0, FrameKind::ContentEnd.as_u8());
    }
    // One that says nothing at all gets the words as a first frame, as an article's.
    let (flags, frames) = asked(&node.addr, FRAME);
    assert_eq!((flags, frames.len()), (0, 2));
    assert_eq!(frames[1].0, FrameKind::FirstFrame.as_u8());
    // In the browser: the scene from the one, the words from the other.
    assert_eq!(*scene(&older, &rust.addr, SHOWROOM), showroom());
    assert_eq!(document(&older, &node.addr, SHOWROOM), showroom_in_words());
}

#[test]
#[ignore = "needs Node and the built TypeScript package; see the module's documentation"]
fn the_models_of_the_scene_node_serves_are_drawn_as_the_orders_examples_are() {
    let fetcher =
        ThreadedFetcher::native(NativeConfig::default(), CookieJar::default()).expect("a fetcher");
    let node = NodeServer::start(&[]);
    let files = rweb_example_orders::assets::files();
    for src in ["/models/floor.glb", "/models/parcel.glb"] {
        let (fetcher, origin) = (fetcher.clone(), format!("http://{}", node.addr));
        let file = block_on(async move {
            let limit = RuntimeLimits::DEFAULT.max_model_bytes;
            fetch_asset(&fetcher, &origin, src, limit, &TransferStats::default()).await
        })
        .expect("the file");
        let from_node = model(&file);
        assert_eq!(from_node.triangle_count(), 12, "{src}");
        let (_, _, file) = files.iter().find(|(path, ..)| *path == src).expect(src);
        let from_rust = model(file);
        assert_eq!(drawn_of(&from_node), drawn_of(&from_rust), "{src}");
    }
}

#[test]
#[ignore = "needs Node and the built TypeScript package; see the module's documentation"]
fn a_long_article_comes_from_node_in_parts_and_is_whole() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("a runtime");
    let fetcher =
        ThreadedFetcher::native(NativeConfig::default(), CookieJar::default()).expect("a fetcher");
    let node = NodeServer::start(&[]);
    let path = "/handbook/1500";
    let sent = send(&rt, &node.addr, "GET", path, &[("accept", VIEW)]);
    let Body::Frames(flags, frames) = sent.body else {
        panic!("not frames")
    };
    assert_eq!(
        flags,
        rweb_protocol::frame::StreamFlags::PAGE_DATA.bits(),
        "a page that is data"
    );
    assert!(frames.len() > 4, "{}", frames.len());
    let parts = &frames[1..frames.len() - 1];
    let (mut reader, mut read) = ContentReader::first(&parts[0].1).expect("the first part");
    for (_, part) in &parts[1..] {
        read.blocks.extend(reader.more(part).expect("a part"));
    }
    assert_eq!(read.blocks.len(), 1500 * 3 + 2);
    assert_eq!(
        read.blocks.last(),
        Some(&DocBlock::text("The end of the handbook."))
    );
    assert_eq!(document(&fetcher, &node.addr, path), read);
    // One the page refuses: why, and nothing else.
    match tab(&fetcher, &node.addr, "/handbook/0").render() {
        PageView::Error(e) => assert!(e.to_string().contains("1 to 2000 chapters"), "{e}"),
        other => panic!("{other:?}"),
    }
}

#[test]
#[ignore = "needs Node and the built TypeScript package; see the module's documentation"]
fn a_page_served_by_node_is_the_page_served_by_rust() {
    let rust = RustServer::start();
    let fetcher =
        ThreadedFetcher::native(NativeConfig::default(), CookieJar::default()).expect("a fetcher");
    for raw in [false, true] {
        let node = NodeServer::start(if raw { &[("RWEB_ZSTD", "raw")] } else { &[] });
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
