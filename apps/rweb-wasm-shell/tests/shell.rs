//! The shell, natively: the example's server writes the page (its HTML, its boot data), a
//! recording stands in for the DOM (built from that HTML as a browser's parser builds it, so
//! node identity can be watched), and the guest runs on the native engine, the real example
//! guest built once per test process or a hostile one written as WebAssembly text. Only the
//! browser glue (`src/web.rs`, the worker) is not run here; `tools/rweb-bench --shell-check`
//! runs it in Chrome.
//!
//! Behaviours of the interpreted shell these tests no longer cover, because they are gone:
//! fetching a page's code (`X-Rweb-Mode: code`), document and scene pages started by the shell
//! (they load no script now), a page whose render fails shown as an error box (a guest that
//! stops keeps its last frame, with a notice), and tasks run by the runtime (the guest's
//! requests are carried out by the shell).
//!
//! Tests that wait for a guest's time budget assert only that and why it stopped, never how
//! long it took.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::num::NonZeroU32;
use std::rc::Rc;

use axum::body::Body;
use http_body_util::BodyExt;
use rweb_guest::WasmtimeEngine;
use rweb_host::LocalFuture;
use rweb_host::guest::{GuestEngine, GuestState, ModuleHash, StopReason, VerifiedModule};
use rweb_protocol::Capability;
use rweb_protocol::caps::CapabilityMask;
use rweb_server::guest::GuestModule;
use rweb_server::http::{Server, ServerConfig};
use rweb_server::shell::ShellAssets;
use rweb_view::guest::{Command, Request, encode_batch, encode_request};
use rweb_view::{BatchKind, Desc, Limits, NodeId, Producer, Props, Tree, html};
use rweb_wasm_shell::dom::{DomItem, DomRead, adoption};
use rweb_wasm_shell::platform::check_module;
use rweb_wasm_shell::{
    BootGuest, Kept, Method, Mount, Platform, Shell, ShellState, Stopped, Takeover, Waiting,
    WebRequest, WebResponse,
};
use tower::ServiceExt;

const ACTIONS: &str = "/orders/{id}/actions";

// ---- the guests -----------------------------------------------------------------------------

/// The example's guest module, built once per test process by the build tool (the command
/// `cargo run -p rweb-guest-build -- rweb-example-orders-guest` runs).
fn example_guest() -> Vec<u8> {
    static MODULE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    MODULE
        .get_or_init(|| {
            let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            rweb_guest_build::build("rweb-example-orders-guest", &workspace)
                .unwrap_or_else(|e| panic!("{e}"))
                .bytes
        })
        .clone()
}

/// The output records of a snapshot showing `text` in a box.
fn snapshot(text: &str) -> Vec<u8> {
    let bytes = Producer::new(Limits::DEFAULT)
        .render(&Desc::boxed(Props::new(), vec![Desc::text(text)]))
        .unwrap()
        .encode();
    let mut out = Vec::new();
    encode_batch(&mut out, BatchKind::Snapshot, &bytes);
    out
}

/// `records` followed by request `number` asking `command`.
fn with_request(mut records: Vec<u8>, number: u32, command: Command) -> Vec<u8> {
    encode_request(
        &mut records,
        &Request {
            number: NonZeroU32::new(number).unwrap(),
            command,
        },
    );
    records
}

/// Bytes as a WebAssembly text string.
fn wat_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("\\{b:02x}")).collect()
}

/// A guest written as text: its start call hands over `start_out` after running `start`, its
/// input call hands over `input_out` after running `input`; `memory` is its memory
/// declaration. Its module ends with the self-description the server reads (the actions page).
fn hostile(start: &str, start_out: &[u8], input: &str, input_out: &[u8], memory: &str) -> Vec<u8> {
    let wat = format!(
        r#"(module
  (import "rweb" "output" (func $output (param i32 i32)))
  {memory}
  (data (i32.const 32768) "{}")
  (data (i32.const 49152) "{}")
  (func (export "rweb_alloc") (param i32) (result i32) (i32.const 1024))
  (func (export "rweb_start") (param $ptr i32) (param $len i32) (result i32)
    {start}
    (call $output (i32.const 32768) (i32.const {}))
    (i32.const 0))
  (func (export "rweb_input") (param $ptr i32) (param $len i32) (result i32)
    {input}
    (call $output (i32.const 49152) (i32.const {}))
    (i32.const 0)))"#,
        wat_bytes(start_out),
        wat_bytes(input_out),
        start_out.len(),
        input_out.len(),
    );
    let mut bytes = wat::parse_str(&wat).unwrap_or_else(|e| panic!("{e}\n{wat}"));
    let description = rweb_view::guest::section::Description {
        contract: rweb_view::guest::CONTRACT,
        level: Some(rweb_view::vocab::LEVEL),
        routes: vec![ACTIONS.to_owned()],
    }
    .encode();
    let name = rweb_view::guest::section::NAME;
    let mut section = Vec::new();
    leb(&mut section, name.len());
    section.extend_from_slice(name.as_bytes());
    section.extend_from_slice(&description);
    bytes.push(0);
    leb(&mut bytes, section.len());
    bytes.extend_from_slice(&section);
    bytes
}

fn leb(out: &mut Vec<u8>, mut v: usize) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

const MEMORY: &str = r#"(memory (export "memory") 1)"#;

/// A guest that shows "ok" and answers every input with nothing more.
fn ok_guest() -> Vec<u8> {
    hostile("", &snapshot("ok"), "", &[], MEMORY)
}

// ---- the server and its page ----------------------------------------------------------------

/// A shell's files; their bytes do not matter here.
fn shell_files() -> ShellAssets {
    ShellAssets::from_files([
        (
            "boot.js".to_owned(),
            b"import './rweb_wasm_shell.js';".to_vec(),
        ),
        ("rweb_wasm_shell.js".to_owned(), b"export {}".to_vec()),
        (
            "rweb_wasm_shell_bg.wasm".to_owned(),
            b"\0asm\x01\0\0\0".to_vec(),
        ),
        ("worker.js".to_owned(), b"onmessage = null;".to_vec()),
    ])
    .unwrap()
}

/// The example's server, with the shell and `module` as its guest.
fn server(module: Option<Vec<u8>>) -> Server {
    let bundle = rweb_example_orders::bundle().unwrap();
    let mut config = ServerConfig::default().with_shell(shell_files());
    if let Some(bytes) = module {
        config = config.with_guest(GuestModule::from_bytes(bytes, &bundle).unwrap());
    }
    Server::new(bundle, config)
}

/// A page's HTML, split: its boot element's text and what `<main>` holds.
struct Page {
    boot: Option<String>,
    main: String,
}

async fn page(router: &axum::Router, path: &str) -> Page {
    let req = axum::http::Request::get(path)
        .header("accept", "text/html")
        .body(Body::empty())
        .unwrap();
    let res = router.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), 200, "{path}");
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let html = String::from_utf8(bytes.to_vec()).unwrap();
    let open = "<script type=\"application/json\" id=\"rweb-boot\">";
    let boot = html.find(open).map(|at| {
        let start = at + open.len();
        html[start..start + html[start..].find("</script>").unwrap()].to_owned()
    });
    let start = html.find("<main>").unwrap() + "<main>".len();
    let end = html.find("</main>").unwrap();
    Page {
        boot,
        main: html[start..end].to_owned(),
    }
}

// ---- a DOM that records what is done to it --------------------------------------------------

/// One DOM call.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Call {
    Adopt(bool),
    Reset,
    Create(u32),
    SetAttribute(u32, &'static str),
    RemoveAttribute(u32, &'static str),
    SetText(u32, String),
    Insert(u32, usize, u32),
    Remove(u32),
    SetRoot(u32),
    Notice(Option<String>),
}

#[derive(Clone, Debug)]
enum Kind {
    Element(Vec<(String, String)>),
    Text(String),
}

#[derive(Clone, Debug)]
struct DNode {
    kind: Kind,
    children: Vec<usize>,
    parent: Option<usize>,
}

/// A DOM: an arena whose index is each node's identity; node 0 is `<main>`.
#[derive(Debug)]
struct Doc {
    nodes: Vec<DNode>,
    bound: HashMap<NodeId, usize>,
    calls: Vec<Call>,
    notice: Option<String>,
}

impl Doc {
    /// The DOM a browser's parser builds from `html`, the inside of `<main>` as the server
    /// writes it (`rweb_view::html`): one text node per run of characters (so adjacent texts
    /// are one node and an empty text is none), `\r` and `\r\n` as `\n`, NUL as U+FFFD, and
    /// the references the writer uses.
    fn parse(html: &str) -> Self {
        let mut doc = Doc {
            nodes: vec![DNode {
                kind: Kind::Element(Vec::new()),
                children: Vec::new(),
                parent: None,
            }],
            bound: HashMap::new(),
            calls: Vec::new(),
            notice: None,
        };
        let mut open = vec![0usize];
        let mut rest = html;
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix("</div>") {
                open.pop();
                rest = after;
            } else if let Some(after) = rest.strip_prefix("<div") {
                let end = after.find('>').unwrap();
                let mut attrs = Vec::new();
                let mut a = &after[..end];
                while let Some(eq) = a.find("=\"") {
                    let name = a[..eq].trim().to_owned();
                    let close = a[eq + 2..].find('"').unwrap();
                    attrs.push((name, unescape(&a[eq + 2..eq + 2 + close])));
                    a = &a[eq + 2 + close + 1..];
                }
                let id = doc.push(Kind::Element(attrs), *open.last().unwrap());
                open.push(id);
                rest = &after[end + 1..];
            } else {
                let end = rest.find('<').unwrap_or(rest.len());
                let text = unescape(&rest[..end])
                    .replace("\r\n", "\n")
                    .replace('\r', "\n")
                    .replace('\0', "\u{FFFD}");
                doc.push(Kind::Text(text), *open.last().unwrap());
                rest = &rest[end..];
            }
        }
        doc
    }

    fn push(&mut self, kind: Kind, parent: usize) -> usize {
        let id = self.nodes.len();
        self.nodes.push(DNode {
            kind,
            children: Vec::new(),
            parent: Some(parent),
        });
        self.nodes[parent].children.push(id);
        id
    }

    fn detach(&mut self, n: usize) {
        if let Some(p) = self.nodes[n].parent.take() {
            self.nodes[p].children.retain(|c| *c != n);
        }
    }

    /// `<main>`'s content as HTML.
    fn html(&self) -> String {
        let mut out = String::new();
        for c in &self.nodes[0].children {
            self.write(*c, &mut out);
        }
        out
    }

    fn write(&self, n: usize, out: &mut String) {
        match &self.nodes[n].kind {
            Kind::Text(t) => html::text(out, t),
            Kind::Element(attrs) => {
                html::start_tag(out, attrs.iter().map(|(k, v)| (k.as_str(), v.as_str())));
                for c in &self.nodes[n].children {
                    self.write(*c, out);
                }
                html::end_tag(out);
            }
        }
    }

    /// The identity of the element whose `data-rweb-id` is `key`.
    fn element(&self, key: &str) -> usize {
        self.nodes
            .iter()
            .position(|n| match &n.kind {
                Kind::Element(a) => a.iter().any(|(k, v)| k == "data-rweb-id" && v == key),
                Kind::Text(_) => false,
            })
            .unwrap_or_else(|| panic!("no `{key}` in {}", self.html()))
    }

    /// Its node id.
    fn node_id(&self, n: usize) -> NodeId {
        match &self.nodes[n].kind {
            Kind::Element(a) => a
                .iter()
                .find(|(k, _)| k == html::NODE_ATTRIBUTE)
                .and_then(|(_, v)| v.parse().ok())
                .and_then(NodeId::new)
                .unwrap(),
            Kind::Text(_) => panic!("a text node"),
        }
    }

    /// The text under node `n`.
    fn text(&self, n: usize) -> String {
        match &self.nodes[n].kind {
            Kind::Text(t) => t.clone(),
            Kind::Element(_) => self.nodes[n]
                .children
                .iter()
                .map(|c| self.text(*c))
                .collect(),
        }
    }

    /// Every node under `<main>`, depth first.
    fn attached(&self) -> Vec<usize> {
        let mut out = Vec::new();
        let mut stack: Vec<usize> = self.nodes[0].children.iter().rev().copied().collect();
        while let Some(n) = stack.pop() {
            out.push(n);
            stack.extend(self.nodes[n].children.iter().rev());
        }
        out
    }

    /// The calls that changed the DOM (not adoption or the notice).
    fn changes(&self) -> Vec<Call> {
        self.calls
            .iter()
            .filter(|c| !matches!(c, Call::Adopt(_) | Call::Notice(_)))
            .cloned()
            .collect()
    }
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#96;", "`")
        .replace("&amp;", "&")
}

impl DomRead for Doc {
    type Node = usize;

    fn children(&self, node: &usize) -> Vec<usize> {
        self.nodes[*node].children.clone()
    }

    fn item(&self, node: &usize) -> DomItem {
        match &self.nodes[*node].kind {
            Kind::Text(t) => DomItem::Text(t.clone()),
            Kind::Element(a) => DomItem::Element(
                a.iter()
                    .find(|(k, _)| k == html::NODE_ATTRIBUTE)
                    .map(|(_, v)| v.clone()),
            ),
        }
    }
}

/// The recording as the shell's mount.
struct Recorded(Rc<RefCell<Doc>>);

impl Mount for Recorded {
    fn adopt(&mut self, tree: &Tree) -> bool {
        let mut d = self.0.borrow_mut();
        let found = adoption(&*d, &0, tree);
        let adopted = found.is_some();
        if let Some(pairs) = found {
            d.bound = pairs.into_iter().collect();
        }
        d.calls.push(Call::Adopt(adopted));
        adopted
    }

    fn reset(&mut self) {
        let mut d = self.0.borrow_mut();
        for c in d.nodes[0].children.clone() {
            d.detach(c);
        }
        d.bound.clear();
        d.calls.push(Call::Reset);
    }

    fn create_element(&mut self, node: NodeId) {
        let mut d = self.0.borrow_mut();
        let id = d.nodes.len();
        d.nodes.push(DNode {
            kind: Kind::Element(vec![(html::NODE_ATTRIBUTE.to_owned(), node.to_string())]),
            children: Vec::new(),
            parent: None,
        });
        d.bound.insert(node, id);
        d.calls.push(Call::Create(node.get()));
    }

    fn create_text(&mut self, node: NodeId, text: &str) {
        let mut d = self.0.borrow_mut();
        let id = d.nodes.len();
        d.nodes.push(DNode {
            kind: Kind::Text(text.to_owned()),
            children: Vec::new(),
            parent: None,
        });
        d.bound.insert(node, id);
        d.calls.push(Call::Create(node.get()));
    }

    fn set_attribute(&mut self, node: NodeId, name: &'static str, value: &str) {
        let mut d = self.0.borrow_mut();
        let n = d.bound[&node];
        if let Kind::Element(attrs) = &mut d.nodes[n].kind {
            match attrs.iter_mut().find(|(k, _)| k == name) {
                Some(a) => a.1 = value.to_owned(),
                None => attrs.push((name.to_owned(), value.to_owned())),
            }
        }
        d.calls.push(Call::SetAttribute(node.get(), name));
    }

    fn remove_attribute(&mut self, node: NodeId, name: &'static str) {
        let mut d = self.0.borrow_mut();
        let n = d.bound[&node];
        if let Kind::Element(attrs) = &mut d.nodes[n].kind {
            attrs.retain(|(k, _)| k != name);
        }
        d.calls.push(Call::RemoveAttribute(node.get(), name));
    }

    fn set_text(&mut self, node: NodeId, text: &str) {
        let mut d = self.0.borrow_mut();
        let n = d.bound[&node];
        d.nodes[n].kind = Kind::Text(text.to_owned());
        d.calls.push(Call::SetText(node.get(), text.to_owned()));
    }

    fn insert(&mut self, parent: NodeId, index: usize, child: NodeId) {
        let mut d = self.0.borrow_mut();
        let (p, c) = (d.bound[&parent], d.bound[&child]);
        d.detach(c);
        let at = index.min(d.nodes[p].children.len());
        d.nodes[p].children.insert(at, c);
        d.nodes[c].parent = Some(p);
        d.calls.push(Call::Insert(parent.get(), index, child.get()));
    }

    fn remove(&mut self, node: NodeId) {
        let mut d = self.0.borrow_mut();
        let n = d.bound[&node];
        d.detach(n);
        d.calls.push(Call::Remove(node.get()));
    }

    fn forget(&mut self, nodes: &[NodeId]) {
        let mut d = self.0.borrow_mut();
        for n in nodes {
            d.bound.remove(n);
        }
    }

    fn set_root(&mut self, node: NodeId) {
        let mut d = self.0.borrow_mut();
        for c in d.nodes[0].children.clone() {
            d.detach(c);
        }
        let n = d.bound[&node];
        d.detach(n);
        d.nodes[0].children.push(n);
        d.nodes[n].parent = Some(0);
        d.calls.push(Call::SetRoot(node.get()));
    }

    fn show_notice(&mut self, notice: Option<&str>) {
        let mut d = self.0.borrow_mut();
        d.notice = notice.map(str::to_owned);
        let shown = d.notice.clone();
        d.calls.push(Call::Notice(shown));
    }
}

// ---- the platform: the native engine and the example's server -------------------------------

struct TestPlatform {
    router: axum::Router,
    engine: Rc<WasmtimeEngine>,
    /// Bytes served at a module's address instead of the router's.
    modules: RefCell<HashMap<String, Vec<u8>>>,
    compiles: Cell<usize>,
    fetches: RefCell<Vec<(Method, String)>>,
    logs: RefCell<Vec<String>>,
    navigations: RefCell<Vec<String>>,
    reloads: Cell<usize>,
    marks: RefCell<HashSet<String>>,
    interactive: Cell<usize>,
}

impl TestPlatform {
    fn new(router: axum::Router) -> Rc<Self> {
        Rc::new(Self {
            router,
            engine: Rc::new(WasmtimeEngine::new().unwrap()),
            modules: RefCell::new(HashMap::new()),
            compiles: Cell::new(0),
            fetches: RefCell::new(Vec::new()),
            logs: RefCell::new(Vec::new()),
            navigations: RefCell::new(Vec::new()),
            reloads: Cell::new(0),
            marks: RefCell::new(HashSet::new()),
            interactive: Cell::new(0),
        })
    }

    fn calls_to(&self, path: &str) -> usize {
        self.fetches
            .borrow()
            .iter()
            .filter(|(_, p)| p == path)
            .count()
    }
}

impl Platform for TestPlatform {
    fn compile(
        &self,
        guest: &BootGuest,
    ) -> LocalFuture<Result<Rc<dyn rweb_host::guest::GuestModule>, StopReason>> {
        self.compiles.set(self.compiles.get() + 1);
        let path = guest.path();
        let size = guest.size;
        let held = self.modules.borrow().get(&path).cloned();
        let router = self.router.clone();
        let engine = self.engine.clone();
        Box::pin(async move {
            let bytes = match held {
                Some(b) => b,
                None => {
                    let req = axum::http::Request::get(&path).body(Body::empty()).unwrap();
                    let res = router.oneshot(req).await.unwrap();
                    if res.status() != 200 {
                        return Err(StopReason::Engine(format!(
                            "the module could not be fetched: {path} answered {}",
                            res.status().as_u16()
                        )));
                    }
                    res.into_body().collect().await.unwrap().to_bytes().to_vec()
                }
            };
            // What the web platform checks, then the native engine's own compile (which needs
            // verified bytes: the test hashes them, the shell does not).
            check_module(&bytes, size)?;
            let module = VerifiedModule::verify(ModuleHash::of(&bytes), bytes, 16 << 20)?;
            engine.compile(module).await
        })
    }

    fn fetch(
        &self,
        request: WebRequest,
        max_body: usize,
    ) -> LocalFuture<Result<WebResponse, String>> {
        self.fetches
            .borrow_mut()
            .push((request.method, request.path.clone()));
        let router = self.router.clone();
        Box::pin(async move {
            let mut req = axum::http::Request::builder()
                .method(match request.method {
                    Method::Get => "GET",
                    Method::Post => "POST",
                })
                .uri(&request.path);
            for (k, v) in &request.headers {
                req = req.header(*k, v);
            }
            let Ok(res) = router
                .oneshot(req.body(Body::from(request.body)).unwrap())
                .await;
            let status = res.status().as_u16();
            let schema = res
                .headers()
                .get(rweb_protocol::http::HEADER_SCHEMA)
                .map(|v| v.to_str().unwrap().to_owned());
            let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
            if body.len() > max_body {
                return Err(format!("the response is larger than {max_body} bytes"));
            }
            Ok(WebResponse {
                status,
                schema,
                body,
            })
        })
    }

    fn origin(&self) -> String {
        "http://app.test".to_owned()
    }

    fn navigate(&self, target: &str) {
        self.navigations.borrow_mut().push(target.to_owned());
    }

    fn reload(&self) {
        self.reloads.set(self.reloads.get() + 1);
    }

    fn mark_once(&self, key: &str) -> bool {
        self.marks.borrow_mut().insert(key.to_owned())
    }

    fn interactive(&self) {
        self.interactive.set(self.interactive.get() + 1);
    }

    fn log(&self, line: &str) {
        self.logs.borrow_mut().push(line.to_owned());
    }
}

/// Runs `f` on a single thread, with what the example's server needs.
fn run<F: Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(tokio::task::LocalSet::new().run_until(f))
}

/// A page served by a server with `module`, read into a recording, and a shell on it.
struct Setup {
    page: Page,
    doc: Rc<RefCell<Doc>>,
    platform: Rc<TestPlatform>,
    shell: Shell,
}

async fn setup(module: Option<Vec<u8>>, path: &str) -> Setup {
    let router = server(module).router();
    let page = page(&router, path).await;
    let doc = Rc::new(RefCell::new(Doc::parse(&page.main)));
    let platform = TestPlatform::new(router);
    let shell = Shell::new(Box::new(Recorded(doc.clone())), platform.clone());
    Setup {
        page,
        doc,
        platform,
        shell,
    }
}

const PATH: &str = "/orders/1/actions";
const LOAD: &str = "/_rweb/rpc/orders/load_order";

fn stopped(s: &Setup) -> Stopped {
    match s.shell.state() {
        ShellState::Stopped(st) => st,
        other => panic!("not stopped: {other:?}"),
    }
}

// ---- taking the page over -------------------------------------------------------------------

#[test]
fn the_first_frame_is_taken_over_as_it_is_and_a_click_changes_it_in_place() {
    run(async {
        let s = setup(Some(example_guest()), PATH).await;
        let attached = s.doc.borrow().attached();
        let work = s.shell.boot(s.page.boot.as_deref(), PATH).expect("a guest");
        assert!(
            matches!(
                s.shell.state(),
                ShellState::Waiting(Waiting { adopted: true, .. })
            ),
            "{:?}",
            s.shell.state()
        );
        work.await;
        assert_eq!(
            s.shell.state(),
            ShellState::Running(Takeover::Matched {
                delivered: 0,
                dropped: 0
            })
        );
        assert_eq!(s.platform.interactive.get(), 1);
        {
            let d = s.doc.borrow();
            // Nothing was built or changed: the server's nodes are the page's.
            assert_eq!(d.changes(), [], "{:?}", d.calls);
            assert_eq!(d.calls.first(), Some(&Call::Adopt(true)));
            assert_eq!(d.attached(), attached);
            assert_eq!(d.html(), s.page.main);
            assert_eq!(d.notice, None);
        }
        // A click calls the server function; its answer changes one text, in place.
        let (refresh, status) = {
            let d = s.doc.borrow();
            (d.node_id(d.element("refresh")), d.element("status"))
        };
        let status_text = s.doc.borrow().nodes[status].children[0];
        let before = s.doc.borrow().calls.len();
        let drive = s.shell.click(refresh).expect("the guest runs");
        drive.await;
        assert_eq!(s.platform.calls_to(LOAD), 1);
        let d = s.doc.borrow();
        let changed: Vec<&Call> = d.calls[before..]
            .iter()
            .filter(|c| !matches!(c, Call::Notice(None)))
            .collect();
        assert!(
            matches!(changed.as_slice(), [Call::SetText(_, t)] if t.starts_with("Ada: ")),
            "{changed:?}"
        );
        assert_eq!(d.attached(), attached, "the same nodes");
        assert!(d.text(status_text).starts_with("Ada: "));
        let driver = s.shell.driver().unwrap();
        assert_eq!(driver.state(), GuestState::Idle);
        assert_eq!(d.html().trim(), html::tree(&driver.tree()));
    });
}

#[test]
fn clicks_before_the_guest_is_ready_wait_and_are_delivered_once() {
    run(async {
        let s = setup(Some(example_guest()), PATH).await;
        let work = s.shell.boot(s.page.boot.as_deref(), PATH).unwrap();
        let refresh = {
            let d = s.doc.borrow();
            d.node_id(d.element("refresh"))
        };
        assert!(s.shell.click(refresh).is_none(), "it waits");
        assert!(s.shell.click(refresh).is_none(), "it waits");
        match s.shell.state() {
            ShellState::Waiting(w) => assert_eq!(w.clicks.len(), 2),
            other => panic!("{other:?}"),
        }
        work.await;
        assert_eq!(
            s.shell.state(),
            ShellState::Running(Takeover::Matched {
                delivered: 2,
                dropped: 0
            })
        );
        assert_eq!(s.platform.calls_to(LOAD), 2, "each click once");
        let d = s.doc.borrow();
        assert!(d.text(d.element("status")).starts_with("Ada: "));
        // Nothing else waits.
        let driver = s.shell.driver().unwrap();
        assert!(!driver.has_work());
        assert_eq!(driver.state(), GuestState::Idle);
    });
}

#[test]
fn a_guest_frame_that_differs_replaces_the_page_and_the_waiting_clicks_are_dropped() {
    run(async {
        let s = setup(Some(ok_guest()), PATH).await;
        let work = s.shell.boot(s.page.boot.as_deref(), PATH).unwrap();
        let refresh = {
            let d = s.doc.borrow();
            d.node_id(d.element("refresh"))
        };
        for _ in 0..70 {
            assert!(s.shell.click(refresh).is_none());
        }
        match s.shell.state() {
            ShellState::Waiting(w) => {
                assert_eq!(w.clicks.len(), rweb_wasm_shell::shell::MAX_QUEUED_CLICKS);
                assert_eq!(w.dropped, 70 - rweb_wasm_shell::shell::MAX_QUEUED_CLICKS);
            }
            other => panic!("{other:?}"),
        }
        work.await;
        assert_eq!(
            s.shell.state(),
            ShellState::Running(Takeover::Replaced { dropped: 70 })
        );
        let driver = s.shell.driver().unwrap();
        assert_eq!(driver.calls(), 1, "no click reached the guest");
        assert_eq!(s.platform.calls_to(LOAD), 0);
        let d = s.doc.borrow();
        assert_eq!(d.changes().first(), Some(&Call::Reset));
        assert_eq!(d.html(), html::tree(&driver.tree()));
        assert!(d.html().contains(">ok<"));
    });
}

#[test]
fn a_dom_that_is_not_the_frame_is_built_again_from_it() {
    run(async {
        let s = setup(Some(example_guest()), PATH).await;
        // A script added a node to the frame before the shell started.
        {
            let mut d = s.doc.borrow_mut();
            let root = d.nodes[0].children[1];
            d.push(Kind::Text("added".into()), root);
        }
        let work = s.shell.boot(s.page.boot.as_deref(), PATH).unwrap();
        assert!(matches!(
            s.shell.state(),
            ShellState::Waiting(Waiting { adopted: false, .. })
        ));
        work.await;
        // The frame it was built from is the guest's first: the takeover matched.
        assert!(matches!(
            s.shell.state(),
            ShellState::Running(Takeover::Matched { .. })
        ));
        let d = s.doc.borrow();
        assert_eq!(d.calls.first(), Some(&Call::Adopt(false)));
        assert_eq!(d.changes().first(), Some(&Call::Reset));
        assert_eq!(d.html(), s.page.main.trim());
    });
}

#[test]
fn texts_the_parser_merges_or_drops_are_not_adopted() {
    for children in [
        vec![Desc::text("a"), Desc::text("b")],
        vec![Desc::text(""), Desc::text("b")],
        vec![Desc::text("a\rb")],
        vec![Desc::text("nul \0")],
    ] {
        let mut p = Producer::new(Limits::DEFAULT);
        p.render(&Desc::boxed(Props::new(), children.clone()))
            .unwrap();
        let mut tree = Tree::new();
        tree.apply_snapshot_ops(&p.tree().snapshot_ops(), &Limits::DEFAULT)
            .unwrap();
        let doc = Doc::parse(&format!("\n{}\n", html::tree(&tree)));
        assert!(adoption(&doc, &0, &tree).is_none(), "{children:?}");
    }
    // What the parser keeps as written is adopted.
    let mut p = Producer::new(Limits::DEFAULT);
    p.render(&Desc::boxed(
        Props::new(),
        vec![
            Desc::text("a <b> & \"c\""),
            Desc::boxed(Props::new(), vec![]),
            Desc::text("d"),
        ],
    ))
    .unwrap();
    let mut tree = Tree::new();
    tree.apply_snapshot_ops(&p.tree().snapshot_ops(), &Limits::DEFAULT)
        .unwrap();
    let doc = Doc::parse(&format!("\n{}\n", html::tree(&tree)));
    let pairs = adoption(&doc, &0, &tree).unwrap();
    assert_eq!(pairs.len(), 4);
}

// ---- the boot data --------------------------------------------------------------------------

#[test]
fn without_valid_boot_data_the_page_stays_as_it_is_and_nothing_is_fetched() {
    run(async {
        let s = setup(Some(example_guest()), PATH).await;
        let boot = s.page.boot.clone().unwrap();
        type Case<'a> = (Option<String>, &'a str, fn(&Kept) -> bool);
        let cases: Vec<Case> = vec![
            (None, PATH, |k| *k == Kept::NoBootData),
            (Some("{".into()), PATH, |k| {
                matches!(k, Kept::BadBootData(_))
            }),
            (
                Some(boot.replace("\"contract\":1", "\"contract\":9")),
                PATH,
                |k| matches!(k, Kept::BadBootData(_)),
            ),
            (Some(boot.clone()), "/orders/1", |k| {
                matches!(
                    k,
                    Kept::BadBootData(rweb_wasm_shell::BootError::Location { .. })
                )
            }),
            (
                Some({
                    // A frame that is base64url but no snapshot.
                    let v: serde_json::Value = serde_json::from_str(&boot).unwrap();
                    let frame = v["frame"].as_str().unwrap();
                    boot.replace(frame, "AAAA")
                }),
                PATH,
                |k| *k == Kept::BadBootData(rweb_wasm_shell::BootError::Frame),
            ),
        ];
        for (text, path, expect) in cases {
            let doc = Rc::new(RefCell::new(Doc::parse(&s.page.main)));
            let shell = Shell::new(Box::new(Recorded(doc.clone())), s.platform.clone());
            assert!(shell.boot(text.as_deref(), path).is_none());
            match shell.state() {
                ShellState::Kept(k) => assert!(expect(&k), "{k:?}"),
                other => panic!("{other:?}"),
            }
            assert!(doc.borrow().calls.is_empty(), "the DOM is not touched");
            // A click on the server's HTML does nothing.
            assert!(shell.click(NodeId::new(2).unwrap()).is_none());
        }
        assert_eq!(s.platform.compiles.get(), 0);
        assert!(s.platform.fetches.borrow().is_empty());
    });
}

// ---- a module that cannot run ---------------------------------------------------------------

/// Boots `s` and runs its guest to the end; the page must be the server's, with a notice.
async fn boot_to_stop(s: &Setup) -> Stopped {
    let work = s.shell.boot(s.page.boot.as_deref(), PATH).unwrap();
    let refresh = {
        let d = s.doc.borrow();
        d.node_id(d.element("refresh"))
    };
    s.shell.click(refresh);
    work.await;
    let st = stopped(s);
    let d = s.doc.borrow();
    assert!(!st.took_over);
    assert_eq!(st.dropped, 1, "the waiting click");
    assert_eq!(d.changes(), [], "the server's HTML stays");
    assert_eq!(d.html(), s.page.main);
    let notice = d.notice.clone().unwrap();
    assert!(notice.contains("could not start"), "{notice}");
    // The page still answers: a click does nothing, and nothing panics.
    assert!(s.shell.click(refresh).is_none());
    st
}

#[test]
fn a_module_that_is_not_served_leaves_the_server_s_page_with_a_notice() {
    run(async {
        let with = server(Some(example_guest())).router();
        let page = page(&with, PATH).await;
        let doc = Rc::new(RefCell::new(Doc::parse(&page.main)));
        // The module's address on a server without it answers 404.
        let platform = TestPlatform::new(server(None).router());
        let shell = Shell::new(Box::new(Recorded(doc.clone())), platform.clone());
        let s = Setup {
            page,
            doc,
            platform,
            shell,
        };
        let st = boot_to_stop(&s).await;
        assert!(
            matches!(&st.reason, StopReason::Engine(m) if m.contains("404")),
            "{:?}",
            st.reason
        );
    });
}

#[test]
fn a_module_that_does_not_compile_or_keep_the_interface_leaves_the_server_s_page() {
    for (bytes, expect) in [
        (b"not wasm at all".to_vec(), "Invalid"),
        (
            // Compiles, but exports no `rweb_input`.
            {
                let mut m = hostile("", &snapshot("ok"), "", &[], MEMORY);
                // Rename the export: same length, another name.
                let at = m.windows(10).position(|w| w == b"rweb_input").unwrap();
                m[at..at + 10].copy_from_slice(b"rweb_inpux");
                m
            },
            "MissingExport",
        ),
    ] {
        run(async {
            let s = setup(Some(example_guest()), PATH).await;
            let module = {
                let v: serde_json::Value =
                    serde_json::from_str(s.page.boot.as_ref().unwrap()).unwrap();
                format!("/_rweb/guest/{}", v["guest"]["module"].as_str().unwrap())
            };
            // Served in place of the module, at its size.
            let size = example_guest().len();
            let mut served = bytes.clone();
            served.resize(size, 0);
            if expect == "MissingExport" {
                // A custom section pads it to the size the boot data says.
                served = bytes.clone();
                let pad = size - served.len() - 6;
                served.push(0);
                leb(&mut served, pad + 2);
                served.push(1);
                served.push(b'p');
                served.extend(std::iter::repeat_n(0u8, pad));
                assert_eq!(served.len(), size, "padded");
            }
            s.platform.modules.borrow_mut().insert(module, served);
            let st = boot_to_stop(&s).await;
            assert!(
                format!("{:?}", st.reason).starts_with(expect),
                "{:?}",
                st.reason
            );
        });
    }
}

#[test]
fn a_module_of_another_size_than_its_boot_data_says_is_refused() {
    run(async {
        let s = setup(Some(example_guest()), PATH).await;
        let module = {
            let v: serde_json::Value = serde_json::from_str(s.page.boot.as_ref().unwrap()).unwrap();
            format!("/_rweb/guest/{}", v["guest"]["module"].as_str().unwrap())
        };
        s.platform.modules.borrow_mut().insert(module, ok_guest());
        let st = boot_to_stop(&s).await;
        assert!(
            matches!(&st.reason, StopReason::Invalid(m) if m.contains("boot data says")),
            "{:?}",
            st.reason
        );
    });
}

// ---- a guest that misbehaves ----------------------------------------------------------------

#[test]
fn an_endless_loop_at_start_is_stopped_for_time_and_the_server_s_page_stays() {
    run(async {
        let s = setup(Some(hostile("(loop (br 0))", &[], "", &[], MEMORY)), PATH).await;
        let st = boot_to_stop(&s).await;
        assert_eq!(st.reason, StopReason::Budget);
    });
}

#[test]
fn an_endless_loop_in_a_click_is_stopped_for_time_and_the_last_frame_stays() {
    run(async {
        let s = setup(
            Some(hostile("", &snapshot("ok"), "(loop (br 0))", &[], MEMORY)),
            PATH,
        )
        .await;
        s.shell.boot(s.page.boot.as_deref(), PATH).unwrap().await;
        assert!(matches!(s.shell.state(), ShellState::Running(_)));
        let shown = s.doc.borrow().html();
        let root = s.shell.driver().unwrap().tree().root().unwrap();
        s.shell.click(root).expect("the guest runs").await;
        let st = stopped(&s);
        assert_eq!(st.reason, StopReason::Budget);
        assert!(st.took_over);
        let d = s.doc.borrow();
        assert_eq!(d.html(), shown, "the last frame stays");
        assert!(d.notice.as_deref().unwrap().contains("stopped"));
        drop(d);
        // The page still answers.
        assert!(s.shell.click(root).is_none());
        assert!(matches!(s.shell.state(), ShellState::Stopped(_)));
    });
}

#[test]
fn memory_over_the_limit_stops_the_guest() {
    run(async {
        // 2000 pages more: past 64 MiB.
        let s = setup(
            Some(hostile(
                "(drop (memory.grow (i32.const 2000)))",
                &snapshot("ok"),
                "",
                &[],
                MEMORY,
            )),
            PATH,
        )
        .await;
        let st = boot_to_stop(&s).await;
        assert_eq!(st.reason, StopReason::Memory);
    });
}

#[test]
fn malformed_output_stops_the_guest() {
    run(async {
        let s = setup(
            Some(hostile("", &[0xff, 0xff, 0xff], "", &[], MEMORY)),
            PATH,
        )
        .await;
        let st = boot_to_stop(&s).await;
        assert!(
            matches!(st.reason, StopReason::MalformedOutput(_)),
            "{:?}",
            st.reason
        );
    });
}

// ---- requests -------------------------------------------------------------------------------

/// The boot data of `s`'s page with `capabilities` and `module` (bytes the platform serves).
fn boot_with(s: &Setup, capabilities: &[Capability], module: &[u8]) -> String {
    let mut v: serde_json::Value = serde_json::from_str(s.page.boot.as_ref().unwrap()).unwrap();
    let mask = capabilities
        .iter()
        .fold(CapabilityMask::EMPTY, |m, c| m.with(*c));
    v["capabilities"] = mask.bits().into();
    let hash = ModuleHash::of(module).to_string();
    v["guest"]["module"] = hash.clone().into();
    v["guest"]["size"] = module.len().into();
    s.platform
        .modules
        .borrow_mut()
        .insert(format!("/_rweb/guest/{hash}"), module.to_vec());
    v.to_string()
}

#[test]
fn a_request_the_web_cannot_carry_out_is_answered_unsupported_and_the_guest_goes_on() {
    run(async {
        let s = setup(Some(example_guest()), PATH).await;
        for (cap, command) in [
            (
                Capability::CrossOriginHttp,
                Command::CrossOriginGet {
                    url: "https://other.test/x".into(),
                },
            ),
            (Capability::ClipboardRead, Command::ClipboardRead),
            (
                Capability::ClipboardWrite,
                Command::ClipboardWrite { text: "x".into() },
            ),
            (Capability::FilePickerRead, Command::PickFile),
        ] {
            let module = hostile(
                "",
                &with_request(snapshot("ok"), 1, command.clone()),
                "",
                &snapshot("answered"),
                MEMORY,
            );
            let boot = boot_with(&s, &[cap], &module);
            let doc = Rc::new(RefCell::new(Doc::parse(&s.page.main)));
            let shell = Shell::new(Box::new(Recorded(doc.clone())), s.platform.clone());
            shell.boot(Some(&boot), PATH).unwrap().await;
            assert!(
                matches!(shell.state(), ShellState::Running(_)),
                "{command:?}: {:?}",
                shell.state()
            );
            let driver = shell.driver().unwrap();
            assert_eq!(driver.calls(), 2, "{command:?}: the answer was delivered");
            assert!(doc.borrow().html().contains(">answered<"), "{command:?}");
        }
        assert!(s.platform.fetches.borrow().is_empty(), "nothing was sent");
    });
}

#[test]
fn a_navigation_is_a_full_page_load_once_the_call_returns() {
    run(async {
        let s = setup(Some(example_guest()), PATH).await;
        let module = hostile(
            "",
            &with_request(
                snapshot("ok"),
                1,
                Command::Navigate {
                    target: "/orders/2".into(),
                },
            ),
            "",
            &[],
            MEMORY,
        );
        let boot = boot_with(&s, &[Capability::Navigator], &module);
        let doc = Rc::new(RefCell::new(Doc::parse(&s.page.main)));
        let shell = Shell::new(Box::new(Recorded(doc)), s.platform.clone());
        shell.boot(Some(&boot), PATH).unwrap().await;
        assert_eq!(shell.state(), ShellState::Leaving("/orders/2".into()));
        assert_eq!(*s.platform.navigations.borrow(), ["/orders/2"]);
        // Asked without the capability, the guest is stopped.
        let boot = boot_with(&s, &[], &module);
        let shell = Shell::new(
            Box::new(Recorded(Rc::new(RefCell::new(Doc::parse(&s.page.main))))),
            s.platform.clone(),
        );
        shell.boot(Some(&boot), PATH).unwrap().await;
        assert!(matches!(
            shell.state(),
            ShellState::Stopped(Stopped {
                reason: StopReason::Ungranted(Capability::Navigator),
                ..
            })
        ));
        assert_eq!(s.platform.navigations.borrow().len(), 1);
    });
}

/// The example guest's start input, as the SDK reads it (postcard: fields in order).
#[derive(serde::Serialize, serde::Deserialize)]
struct PageInput {
    props: Vec<u8>,
    schemas: Vec<(String, u64)>,
}

#[test]
fn a_stale_answer_loads_the_page_again_once() {
    run(async {
        let s = setup(Some(example_guest()), PATH).await;
        // The guest's input with schema hashes the server no longer has.
        let mut v: serde_json::Value = serde_json::from_str(s.page.boot.as_ref().unwrap()).unwrap();
        let input = rweb_protocol::base64::decode(v["guest"]["input"].as_str().unwrap()).unwrap();
        let mut input: PageInput = postcard::from_bytes(&input).unwrap();
        for (_, schema) in &mut input.schemas {
            *schema ^= 1;
        }
        v["guest"]["input"] =
            rweb_protocol::base64::encode(&postcard::to_allocvec(&input).unwrap()).into();
        let boot = v.to_string();
        for (round, reloads) in [(0, 1), (1, 1)] {
            let doc = Rc::new(RefCell::new(Doc::parse(&s.page.main)));
            let shell = Shell::new(Box::new(Recorded(doc.clone())), s.platform.clone());
            shell.boot(Some(&boot), PATH).unwrap().await;
            let refresh = {
                let d = doc.borrow();
                d.node_id(d.element("refresh"))
            };
            shell.click(refresh).unwrap().await;
            assert_eq!(s.platform.reloads.get(), reloads, "round {round}");
            if round == 0 {
                assert_eq!(shell.state(), ShellState::Reloading);
            } else {
                // Loaded again once already: the page stays, and says why.
                assert!(matches!(shell.state(), ShellState::Running(_)));
                assert_eq!(
                    doc.borrow().notice.as_deref(),
                    Some(rweb_wasm_shell::shell::OUTDATED)
                );
            }
        }
    });
}
