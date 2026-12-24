//! The shell, natively: the example's server writes the page (its HTML, its boot data), a
//! recording stands in for the DOM (built from that HTML as a browser's parser builds it, so
//! node identity can be watched), and the guest runs on the native engine, one of the example's real
//! guests built once per test process or a hostile one written as WebAssembly text. Only the
//! browser glue (`src/web.rs`, the worker) is not run here; `tools/rweb-bench --shell-check`
//! runs it in Chrome.
//!
//! Tests that wait for a guest's time budget assert only that and why it stopped, never how
//! long it took.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::num::NonZeroU32;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use axum::body::Body;
use http_body_util::BodyExt;
use rweb::guest::{PageArgs, PageError};
use rweb::meta::{PageMeta, Runs};
use rweb::prelude::*;
use rweb_example_orders::GUESTS;
use rweb_example_orders::archive::{ARCHIVED, Archived, FIRST_ROWS, ROW_HEIGHT};
use rweb_guest::WasmtimeEngine;
use rweb_host::LocalFuture;
use rweb_host::guest::TURN_BYTES;
use rweb_host::guest::{
    GuestEngine, GuestLimits, GuestState, ModuleHash, StopReason, VerifiedModule, not_started_again,
};
use rweb_host::server_page::{AnswerBody, ServerAnswer, ServerLink, ServerRequest, stream_headers};
use rweb_protocol::Capability;
use rweb_protocol::caps::CapabilityMask;
use rweb_protocol::frame::{Frame, FrameEncoder, FrameKind, StreamFlags};
use rweb_protocol::http::MEDIA_FRAME;
use rweb_protocol::payload::{RouteHeader, ServerError, ServerPage};
use rweb_protocol::server_page::{
    HEADER_LEAVE, HEADER_PAGE, HEADER_SEQ, HEADER_TAKEN, HEADER_WAIT, MEDIA_OUTPUT, PAGE_PATH,
    PageToken,
};
use rweb_server::guest::GuestModule;
use rweb_server::http::{Server, ServerConfig};
use rweb_server::pages::ManualClock;
use rweb_server::shell::ShellAssets;
use rweb_view::behaviour::Keystroke;
use rweb_view::guest::answer::{AnswerRecord, ended};
use rweb_view::guest::{Command, Request, encode_batch, encode_request};
use rweb_view::list::UNITS;
use rweb_view::overlay::{OverlayKind, Rect};
use rweb_view::vocab::Report;
use rweb_view::{
    Action, BatchKind, ControlKind, ControlValue, Controls, Desc, DescContent, Element, Event,
    Limits, NodeId, NodeKind, Producer, Prop, Props, Tree, Value, decode_events, html, template,
    vocab,
};
use rweb_wasm_shell::dom::{DomItem, DomRead, adoption, fill};
use rweb_wasm_shell::platform::{StreamAnswer, check_module};
use rweb_wasm_shell::shell::{NOT_LIVE, STARTED_AGAIN, UNKEPT};
use rweb_wasm_shell::{
    BootGuest, Handover, Kept, Layout, Method, Mount, Platform, Running, Shell, ShellState, Stage,
    Stopped, Takeover, Waiting, WebRequest, WebResponse,
};
use tower::ServiceExt;

const ACTIONS: &str = "/orders/{id}/actions";

// ---- the guests -----------------------------------------------------------------------------

/// The example's guest modules, in the order of its [`GUESTS`], built once per test process by the
/// build tool (what [`rweb_example_orders::GuestCrate::build_command`] runs).
fn example_modules() -> [Vec<u8>; 2] {
    static MODULES: std::sync::OnceLock<[Vec<u8>; 2]> = std::sync::OnceLock::new();
    MODULES
        .get_or_init(|| {
            let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            GUESTS.map(|guest| {
                rweb_guest_build::build(guest.package, &workspace)
                    .unwrap_or_else(|e| panic!("{e}"))
                    .bytes
            })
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

/// The build identity the example's pages carry: a module its server offers must carry it.
fn orders_build() -> Option<Vec<u8>> {
    rweb_example_orders::manifest()
        .pages()
        .iter()
        .find_map(|p| p.build)
        .map(|b| b.as_bytes().to_vec())
}

/// A guest written as text: its start call hands over `start_out` after running `start`, its
/// input call hands over `input_out` after running `input`; `memory` is its memory
/// declaration. Its module ends with the self-description the server reads (the example's
/// interactive pages).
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
        routes: vec![
            ACTIONS.to_owned(),
            "/orders/{id}/delivery".to_owned(),
            "/orders/{id}/about".to_owned(),
            "/orders/{id}/items".to_owned(),
            "/orders/{id}/shipping".to_owned(),
            ARCHIVE.to_owned(),
        ],
        build: orders_build(),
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
    ])
    .unwrap()
}

/// The example's server, with the shell and `modules` as its guests.
fn server<const N: usize>(modules: [Vec<u8>; N]) -> Server {
    let bundle = rweb_example_orders::bundle().unwrap();
    let modules = modules.map(|module| GuestModule::from_bytes(module, &bundle).unwrap());
    let config = ServerConfig::default()
        .with_shell(shell_files())
        .with_guests(modules);
    Server::new(bundle, config).unwrap()
}

/// A page's HTML, split: its boot element's text and what `<main>` holds.
struct Page {
    path: String,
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
        path: path.to_owned(),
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
    SetLead(u32),
    SetInner(u32),
    SetValue(u32, ControlValue),
    Disclosed(u32, u32, bool),
    Insert(u32, usize, u32),
    Remove(u32),
    SetRoot(u32),
    Notice(Option<String>),
}

#[derive(Clone, Debug)]
enum Kind {
    /// An element: its tag and attributes.
    Element(String, Vec<(String, String)>),
    Text(String),
}

/// The tags `rweb_view::html` writes.
const TAGS: [&str; 36] = [
    "div",
    "form",
    "button",
    "input",
    "textarea",
    "select",
    "option",
    "label",
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "strong",
    "em",
    "code",
    "a",
    "img",
    "dialog",
    "article",
    "ul",
    "ol",
    "li",
    "blockquote",
    "pre",
    "table",
    "tbody",
    "tr",
    "th",
    "td",
    "hr",
    "figure",
    "figcaption",
    "s",
];

#[derive(Clone, Debug)]
struct DNode {
    kind: Kind,
    children: Vec<usize>,
    parent: Option<usize>,
}

/// A DOM: an arena whose index is each node's identity; node 0 is `<main>`. `live` is the
/// elements' live state (`value`, `checked`), which the user changes and the shell sets; an
/// element without one shows its attributes' (its default).
#[derive(Debug)]
struct Doc {
    nodes: Vec<DNode>,
    bound: HashMap<NodeId, usize>,
    calls: Vec<Call>,
    notice: Option<String>,
    live: HashMap<usize, String>,
    focus: Option<NodeId>,
    laid: Laid,
    staged: Staged,
}

/// What is over the page, as the browser has it, and where what matters to that is.
#[derive(Debug, Default)]
struct Staged {
    /// The elements over the page, the last on top.
    over: Vec<(NodeId, usize)>,
    /// Where elements are in the window; one that is not here is at its top left corner.
    at: HashMap<NodeId, Rect>,
    /// Where the shell put them.
    put: HashMap<NodeId, (f64, f64)>,
}

impl Stage for Recorded {
    fn show_over(&mut self, open: &[(NodeId, OverlayKind)]) -> bool {
        let mut d = self.0.borrow_mut();
        let now: Vec<_> = open.iter().map(|(n, _)| (*n, d.bound[n])).collect();
        if now == d.staged.over {
            return false;
        }
        // The browser moves the focus by itself, to where it thinks best.
        d.focus = open
            .iter()
            .rev()
            .find(|(_, kind)| *kind == OverlayKind::Dialog)
            .map(|(n, _)| *n);
        d.staged.over = now;
        true
    }

    fn set_role(&mut self, node: NodeId, role: Option<&str>) {
        let mut d = self.0.borrow_mut();
        let n = d.bound[&node];
        let n = d.lead(n).unwrap_or(n);
        if let Kind::Element(_, attrs) = &mut d.nodes[n].kind {
            attrs.retain(|(k, _)| k != "role");
            attrs.extend(role.map(|v| ("role".to_owned(), v.to_owned())));
        }
    }

    fn rect(&self, node: NodeId) -> Option<Rect> {
        let mut d = self.0.borrow_mut();
        d.lay_out();
        d.bound.get(&node)?;
        Some(d.staged.at.get(&node).copied().unwrap_or_default())
    }

    fn window(&self) -> (f64, f64) {
        self.0.borrow_mut().lay_out();
        (800.0, 600.0)
    }

    fn put(&mut self, node: NodeId, x: f64, y: f64) {
        self.0.borrow_mut().staged.put.insert(node, (x, y));
    }

    fn set_focus(&mut self, node: Option<NodeId>) {
        let mut d = self.0.borrow_mut();
        d.lay_out();
        d.focus = node;
    }
}

/// How the DOM is laid out, as far as a long list asks: one below the top of the page, whose
/// rows are as high as they have paragraphs, in a window the user scrolls.
#[derive(Debug, Default)]
struct Laid {
    /// The room above each row, and below a list's last.
    room: HashMap<NodeId, i64>,
    /// What does not show.
    hidden: HashSet<NodeId>,
    /// How far the window is scrolled.
    scrolled: i64,
    /// The browser scrolls it still.
    scrolling: bool,
    /// The user did something before the shell started.
    touched: bool,
    /// How often the shell asked to look before the next frame.
    looks: usize,
}

/// Where the list begins below the top of the page, and how high the window is.
const LIST_TOP: i64 = 100 * UNITS;
const WINDOW: i64 = 600 * UNITS;

/// How high the notice is, which is above the page.
const NOTICE: i64 = 18 * UNITS;

impl Doc {
    /// Where the list begins below the top of the window.
    fn list_at(&self) -> i64 {
        let notice = if self.notice.is_some() { NOTICE } else { 0 };
        LIST_TOP + notice - self.laid.scrolled
    }

    /// Whether element `n` is in a dialog the browser does not show.
    fn is_unopened(&self, n: usize) -> bool {
        let mut around = std::iter::successors(Some(n), |n| self.nodes[*n].parent);
        let over = |n: usize| self.staged.over.iter().any(|(_, over)| *over == n);
        around.any(|n| self.tag(n) == "dialog" && !over(n))
    }

    /// How high row `n`'s element is.
    fn row_height(&self, n: usize) -> i64 {
        if self.is_away(n) || self.is_unopened(n) {
            return 0;
        }
        let paragraphs = self.nodes[n].children.len() as i64;
        (i64::from(ROW_HEIGHT) + 24 * (paragraphs - 1)) * UNITS
    }

    /// The browser lays the page out, as it does to say where anything of it is: then nothing stays
    /// scrolled further down than there is content.
    fn lay_out(&mut self) {
        let is_a = |n: &usize, role| self.attr(*n, "role") == Some(role);
        let mut lists = self.attached().into_iter().filter(|n| is_a(n, "list"));
        // What a dialog is scrolled to it is again when it shows.
        let Some(list) = lists.find(|n| !self.is_unopened(*n)) else {
            return;
        };
        // What is hidden has no box, and no room around it.
        let room = |n| match self.is_away(n) {
            true => 0,
            false => *self.laid.room.get(&self.node_id(n)).unwrap_or(&0),
        };
        let rows = self.nodes[list].children.iter().copied();
        let rows = rows.filter(|n| is_a(n, "listitem"));
        let high: i64 = rows.map(|n| room(n) + self.row_height(n)).sum();
        let ends = self.list_at() + self.laid.scrolled + high + room(list);
        self.laid.scrolled = self.laid.scrolled.min((ends - WINDOW).max(0));
    }
}

impl Layout for Recorded {
    fn height(&self, node: NodeId) -> Option<i64> {
        let mut d = self.0.borrow_mut();
        d.lay_out();
        let n = *d.bound.get(&node)?;
        Some(d.row_height(n))
    }

    fn scrolled(&self, _: Option<NodeId>) -> i64 {
        let mut d = self.0.borrow_mut();
        d.lay_out();
        d.laid.scrolled
    }

    fn scrolling(&self) -> bool {
        self.0.borrow().laid.scrolling
    }

    fn seen(&self, list: NodeId, _: Option<NodeId>) -> Option<(i64, i64)> {
        let mut d = self.0.borrow_mut();
        d.lay_out();
        if d.is_away(*d.bound.get(&list)?) {
            // What a browser says of an element that has no box.
            return Some((0, WINDOW));
        }
        let top = -d.list_at();
        Some((top, top + WINDOW))
    }

    fn set_room(&mut self, list: NodeId, rows: &[(NodeId, i64)], after: i64) {
        let laid = &mut self.0.borrow_mut().laid;
        laid.room = rows.iter().copied().chain([(list, after)]).collect();
    }

    fn show_rest(&mut self, node: NodeId, shown: bool) {
        let laid = &mut self.0.borrow_mut().laid;
        if shown {
            laid.hidden.remove(&node);
        } else {
            laid.hidden.insert(node);
        }
    }

    fn keep_place(&mut self, _: Option<NodeId>) {}

    fn scroll_by(&mut self, _: Option<NodeId>, by: i64) {
        self.0.borrow_mut().laid.scrolled += by;
    }

    fn scrolled_across(&self, _: NodeId) -> i64 {
        0
    }

    fn scroll_across(&mut self, _: NodeId, _: i64) {}

    fn touched(&self) -> bool {
        self.0.borrow().laid.touched
    }

    fn loading(&self) -> bool {
        false
    }

    fn look_soon(&mut self) {
        self.0.borrow_mut().laid.looks += 1;
    }
}

impl Doc {
    /// Whether element `n` is `hidden`, or something around it.
    fn is_away(&self, n: usize) -> bool {
        let mut around = std::iter::successors(Some(n), |n| self.nodes[*n].parent);
        around.any(|n| self.attr(n, "hidden").is_some())
    }

    /// The DOM a browser's parser builds from `html`, the inside of `<main>` as the server
    /// writes it (`rweb_view::html`): one text node per run of characters (so adjacent texts
    /// are one node and an empty text is none), `\r` and `\r\n` as `\n`, NUL as U+FFFD, and
    /// the references the writer uses.
    fn parse(html: &str) -> Self {
        let mut doc = Doc {
            nodes: vec![DNode {
                kind: Kind::Element("main".to_owned(), Vec::new()),
                children: Vec::new(),
                parent: None,
            }],
            bound: HashMap::new(),
            calls: Vec::new(),
            notice: None,
            live: HashMap::new(),
            focus: None,
            laid: Laid::default(),
            staged: Staged::default(),
        };
        let mut open = vec![0usize];
        let mut rest = html;
        // The parser drops a line break right after `<textarea>`.
        let mut after_textarea = false;
        while !rest.is_empty() {
            if let Some(tag) = TAGS.iter().find(|t| rest.starts_with(&format!("</{t}>"))) {
                open.pop();
                rest = &rest[tag.len() + 3..];
                after_textarea = false;
            } else if let Some(tag) = TAGS.iter().find(|t| {
                rest.strip_prefix('<')
                    .and_then(|r| r.strip_prefix(**t))
                    .is_some_and(|r| r.starts_with([' ', '>']))
            }) {
                let after = &rest[tag.len() + 1..];
                let end = after.find('>').unwrap();
                let id = doc.push(
                    Kind::Element((*tag).to_owned(), parse_attrs(&after[..end])),
                    *open.last().unwrap(),
                );
                if !html::is_void(tag) {
                    open.push(id);
                }
                after_textarea = *tag == "textarea";
                rest = &after[end + 1..];
            } else {
                let end = rest.find('<').unwrap_or(rest.len());
                assert!(end > 0, "no element of a page: {rest}");
                let mut text = unescape(&rest[..end])
                    .replace("\r\n", "\n")
                    .replace('\r', "\n")
                    .replace('\0', "\u{FFFD}");
                if std::mem::take(&mut after_textarea) && text.starts_with('\n') {
                    text.remove(0);
                }
                if !text.is_empty() {
                    doc.push(Kind::Text(text), *open.last().unwrap());
                }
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

    /// Takes a node out of where it is. What had the focus in it has it no more.
    fn detach(&mut self, n: usize) {
        let Some(p) = self.nodes[n].parent.take() else {
            return;
        };
        self.nodes[p].children.retain(|c| *c != n);
        let mut up = self.focus.and_then(|f| self.bound.get(&f).copied());
        while let Some(at) = up {
            if at == n {
                self.focus = None;
            }
            up = self.nodes[at].parent;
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
            Kind::Element(tag, attrs) => {
                html::start_tag_named(
                    out,
                    tag,
                    attrs.iter().map(|(k, v)| (k.as_str(), v.as_str())),
                );
                if html::is_void(tag) {
                    return;
                }
                if tag == "textarea"
                    && let Some(c) = self.nodes[n].children.first()
                    && matches!(&self.nodes[*c].kind, Kind::Text(t) if t.starts_with('\n'))
                {
                    out.push('\n');
                }
                for c in &self.nodes[n].children {
                    self.write(*c, out);
                }
                html::end_tag_named(out, tag);
            }
        }
    }

    /// Attribute `name` of element `n`.
    fn attr(&self, n: usize, name: &str) -> Option<&str> {
        match &self.nodes[n].kind {
            Kind::Element(_, a) => a.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str()),
            Kind::Text(_) => None,
        }
    }

    fn tag(&self, n: usize) -> &str {
        match &self.nodes[n].kind {
            Kind::Element(t, _) => t,
            Kind::Text(_) => "",
        }
    }

    /// The lead of element `n` (its first child, an `input` without a node id).
    fn lead(&self, n: usize) -> Option<usize> {
        let first = *self.nodes[n].children.first()?;
        (self.tag(first) == "input" && self.attr(first, html::NODE_ATTRIBUTE).is_none())
            .then_some(first)
    }

    /// The inner element of element `n`, if it is one that has one.
    fn inner(&self, n: usize) -> Option<usize> {
        let tag = html::inner_tag(self.tag(n))?;
        let held = *self.nodes[n].children.first()?;
        (self.tag(held) == tag && self.attr(held, html::NODE_ATTRIBUTE).is_none()).then_some(held)
    }

    /// The live `value` of element `n`: what the user typed, or its default.
    fn live_value(&self, n: usize) -> String {
        if let Some(v) = self.live.get(&n) {
            return v.clone();
        }
        match self.tag(n) {
            "textarea" => self.text(n),
            _ => self.attr(n, "value").unwrap_or("").to_owned(),
        }
    }

    /// The live `checked` of input `n`.
    fn live_checked(&self, n: usize) -> bool {
        match self.live.get(&n) {
            Some(v) => v == "true",
            None => self.attr(n, "checked").is_some(),
        }
    }

    /// Sets attribute `name` of node `node`'s element, which no HTML of the page has, or takes
    /// it off.
    fn set_live(&mut self, node: NodeId, name: &str, value: Option<&str>) {
        let n = self.bound[&node];
        if let Kind::Element(_, attrs) = &mut self.nodes[n].kind {
            attrs.retain(|(k, _)| k != name);
            attrs.extend(value.map(|v| (name.to_owned(), v.to_owned())));
        }
    }

    /// The user types `text` into the element of `key` (its live value; no attribute).
    fn type_into(&mut self, key: &str, text: &str) -> NodeId {
        let n = self.element(key);
        self.live.insert(n, text.to_owned());
        self.node_id(n)
    }

    /// Its HTML with each element's attributes sorted: what it is, however it was built.
    fn normal(&self) -> String {
        let mut nodes = self.nodes.clone();
        for n in &mut nodes {
            if let Kind::Element(_, attrs) = &mut n.kind {
                attrs.sort();
            }
        }
        Doc {
            nodes,
            bound: HashMap::new(),
            calls: Vec::new(),
            notice: None,
            live: HashMap::new(),
            focus: None,
            laid: Laid::default(),
            staged: Staged::default(),
        }
        .html()
    }

    /// The identity of the element in the page whose `data-rweb-id` is `key`.
    fn element(&self, key: &str) -> usize {
        self.attached()
            .into_iter()
            .find(|n| self.attr(*n, "data-rweb-id") == Some(key))
            .unwrap_or_else(|| panic!("no `{key}` in {}", self.html()))
    }

    /// Its node id.
    fn node_id(&self, n: usize) -> NodeId {
        match &self.nodes[n].kind {
            Kind::Element(_, a) => a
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
            Kind::Element(..) => self.nodes[n]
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

    /// The calls that changed the DOM's nodes (not adoption, the notice or live state).
    fn changes(&self) -> Vec<Call> {
        let live = |c: &&Call| {
            matches!(
                c,
                Call::Adopt(_) | Call::Notice(_) | Call::SetValue(..) | Call::Disclosed(..)
            )
        };
        self.calls.iter().filter(|c| !live(c)).cloned().collect()
    }
}

/// The attributes of a start tag, as written: `name="value"` or a boolean `name`.
fn parse_attrs(mut a: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    loop {
        a = a.trim_start();
        if a.is_empty() {
            return out;
        }
        let end = a.find([' ', '=']).unwrap_or(a.len());
        let name = a[..end].to_owned();
        a = &a[end..];
        if let Some(rest) = a.strip_prefix("=\"") {
            let close = rest.find('"').unwrap();
            out.push((name, unescape(&rest[..close])));
            a = &rest[close + 1..];
        } else {
            out.push((name, String::new()));
        }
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
            Kind::Element(_, a) => DomItem::Element(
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
        d.calls.push(Call::Adopt(adopted));
        let Some(found) = found else { return false };
        d.bound = found.bound.into_iter().collect();
        drop(d);
        fill(self, tree, &found.empty);
        true
    }

    fn reset(&mut self) {
        let mut d = self.0.borrow_mut();
        for c in d.nodes[0].children.clone() {
            d.detach(c);
        }
        d.bound.clear();
        d.calls.push(Call::Reset);
    }

    fn create_element(&mut self, node: NodeId, tag: &'static str) {
        let mut d = self.0.borrow_mut();
        let id = d.nodes.len();
        d.nodes.push(DNode {
            kind: Kind::Element(
                tag.to_owned(),
                vec![(html::NODE_ATTRIBUTE.to_owned(), node.to_string())],
            ),
            children: Vec::new(),
            parent: None,
        });
        d.bound.insert(node, id);
        d.calls.push(Call::Create(node.get()));
    }

    fn set_lead(&mut self, node: NodeId, attrs: &[(&'static str, String)]) {
        let mut d = self.0.borrow_mut();
        let n = d.bound[&node];
        let lead = match d.lead(n) {
            Some(l) => l,
            None => {
                let l = d.nodes.len();
                d.nodes.push(DNode {
                    kind: Kind::Element("input".to_owned(), Vec::new()),
                    children: Vec::new(),
                    parent: Some(n),
                });
                d.nodes[n].children.insert(0, l);
                l
            }
        };
        d.nodes[lead].kind = Kind::Element(
            "input".to_owned(),
            attrs
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect(),
        );
        d.calls.push(Call::SetLead(node.get()));
    }

    fn set_inner(&mut self, node: NodeId, inner: &html::Inner) {
        let mut d = self.0.borrow_mut();
        let n = d.bound[&node];
        let attrs = inner.attrs.iter();
        let kind = Kind::Element(
            inner.tag.to_owned(),
            attrs.map(|(k, v)| ((*k).to_owned(), v.clone())).collect(),
        );
        match d.inner(n) {
            Some(held) => d.nodes[held].kind = kind,
            None => {
                d.push(kind, n);
            }
        }
        d.calls.push(Call::SetInner(node.get()));
    }

    fn is_a(&self, node: NodeId, tag: &str) -> bool {
        let d = self.0.borrow();
        d.bound.get(&node).is_some_and(|n| d.tag(*n) == tag)
    }

    fn set_value(&mut self, node: NodeId, value: &ControlValue) {
        let mut d = self.0.borrow_mut();
        let n = d.bound[&node];
        match value {
            ControlValue::Text(t) => {
                d.live.insert(n, t.clone());
            }
            ControlValue::Checked(c) => {
                if let Some(l) = d.lead(n) {
                    d.live.insert(l, c.to_string());
                }
            }
            ControlValue::Chosen(chosen) => {
                if d.tag(n) == "select" {
                    d.live.insert(n, chosen.clone().unwrap_or_default());
                } else {
                    for o in d.nodes[n].children.clone() {
                        if let Some(l) = d.lead(o) {
                            let on = chosen.as_deref() == d.attr(l, "value");
                            d.live.insert(l, on.to_string());
                        }
                    }
                }
            }
        }
        d.calls.push(Call::SetValue(node.get(), value.clone()));
    }

    fn value(&self, node: NodeId, kind: rweb_view::ControlKind) -> Option<ControlValue> {
        use rweb_view::ControlKind;
        let d = self.0.borrow();
        let n = *d.bound.get(&node)?;
        Some(match kind {
            ControlKind::TextInput | ControlKind::TextArea => ControlValue::Text(d.live_value(n)),
            ControlKind::Checkbox | ControlKind::Switch => {
                ControlValue::Checked(d.live_checked(d.lead(n)?))
            }
            ControlKind::Disclosure => return None,
            ControlKind::Select => {
                let v = d.live.get(&n).cloned().or_else(|| {
                    let options = &d.nodes[n].children;
                    options
                        .iter()
                        .find(|o| d.attr(**o, "selected").is_some())
                        .or(options.first())
                        .and_then(|o| d.attr(*o, "value").map(str::to_owned))
                });
                ControlValue::Chosen(v.filter(|v| !v.is_empty()))
            }
            ControlKind::RadioGroup => ControlValue::Chosen(
                d.nodes[n]
                    .children
                    .iter()
                    .filter_map(|o| d.lead(*o))
                    .find(|l| d.live_checked(*l))
                    .and_then(|l| d.attr(l, "value").map(str::to_owned)),
            ),
        })
    }

    fn set_disclosed(
        &mut self,
        node: NodeId,
        target: NodeId,
        open: bool,
        over: Option<OverlayKind>,
    ) {
        let id = format!("rweb-node-{target}");
        let expanded = if open { "true" } else { "false" };
        let opens = over.and_then(|over| match over {
            OverlayKind::Dialog => Some("dialog"),
            OverlayKind::Menu => Some("menu"),
            OverlayKind::Popover => None,
        });
        self.0.borrow_mut().set_live(node, "aria-haspopup", opens);
        let mut d = self.0.borrow_mut();
        d.set_live(node, "aria-expanded", Some(expanded));
        d.set_live(node, "aria-controls", Some(&id));
        d.set_live(target, "id", Some(&id));
        d.set_live(target, "hidden", (!open).then_some(""));
        d.calls
            .push(Call::Disclosed(node.get(), target.get(), open));
    }

    fn clear_disclosed(&mut self, target: NodeId) {
        let mut d = self.0.borrow_mut();
        d.set_live(target, "id", None);
        d.set_live(target, "hidden", None);
    }

    fn focused(&self) -> Option<NodeId> {
        self.0.borrow().focus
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
        if let Kind::Element(_, attrs) = &mut d.nodes[n].kind {
            match attrs.iter_mut().find(|(k, _)| k == name) {
                Some(a) => a.1 = value.to_owned(),
                None => attrs.push((name.to_owned(), value.to_owned())),
            }
        }
        if name == "selected"
            && let (Some(select), Some(v)) = (d.nodes[n].parent, d.attr(n, "value"))
        {
            // As in a browser, an option nobody picked is selected with its attribute.
            let v = v.to_owned();
            d.live.insert(select, v);
        }
        d.calls.push(Call::SetAttribute(node.get(), name));
    }

    fn remove_attribute(&mut self, node: NodeId, name: &'static str) {
        let mut d = self.0.borrow_mut();
        let n = d.bound[&node];
        if let Kind::Element(_, attrs) = &mut d.nodes[n].kind {
            attrs.retain(|(k, _)| k != name);
        }
        d.calls.push(Call::RemoveAttribute(node.get(), name));
    }

    fn set_text(&mut self, node: NodeId, text: &str) {
        let mut d = self.0.borrow_mut();
        let n = d.bound[&node];
        match &d.nodes[n].kind {
            Kind::Text(_) => d.nodes[n].kind = Kind::Text(text.to_owned()),
            Kind::Element(..) => {
                let n = d.inner(n).unwrap_or(n);
                // The element's text child, after its lead: an empty text is none (as the
                // parser builds it).
                let last = d.nodes[n]
                    .children
                    .last()
                    .copied()
                    .filter(|c| matches!(d.nodes[*c].kind, Kind::Text(_)));
                match (last, text.is_empty()) {
                    (Some(t), false) => d.nodes[t].kind = Kind::Text(text.to_owned()),
                    (Some(t), true) => d.detach(t),
                    (None, false) => {
                        d.push(Kind::Text(text.to_owned()), n);
                    }
                    (None, true) => {}
                }
            }
        }
        d.calls.push(Call::SetText(node.get(), text.to_owned()));
    }

    fn insert(&mut self, parent: NodeId, index: usize, child: NodeId) {
        let mut d = self.0.borrow_mut();
        let (p, c) = (d.bound[&parent], d.bound[&child]);
        d.detach(c);
        let p = d.inner(p).unwrap_or(p);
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
    /// Holds each request to a path until the test lets it go.
    gates: RefCell<HashMap<String, tokio::sync::oneshot::Receiver<()>>>,
    /// What carries the exchange of a page that runs on its server.
    link: Rc<TestLink>,
    /// What the page before left for the next one.
    kept: RefCell<Option<String>>,
    /// The browser keeps nothing for the next document.
    keeps_nothing: Cell<bool>,
    /// The page's path and query.
    address: RefCell<String>,
    /// What its clock says, once the test sets it.
    now: Cell<Option<Duration>>,
    /// The later tasks of the browser that were asked for and did not begin, once the test has
    /// them wait ([`Setup::tasks_wait`]).
    tasks: RefCell<Option<VecDeque<tokio::sync::oneshot::Sender<()>>>>,
}

impl TestPlatform {
    fn new(router: axum::Router) -> Rc<Self> {
        Rc::new(Self {
            link: TestLink::new(router.clone()),
            kept: RefCell::default(),
            keeps_nothing: Cell::new(false),
            address: RefCell::new(PATH.to_owned()),
            now: Cell::new(None),
            tasks: RefCell::default(),
            router,
            engine: Rc::new(WasmtimeEngine::with_time_held().unwrap()),
            modules: RefCell::new(HashMap::new()),
            compiles: Cell::new(0),
            fetches: RefCell::new(Vec::new()),
            logs: RefCell::new(Vec::new()),
            navigations: RefCell::new(Vec::new()),
            reloads: Cell::new(0),
            marks: RefCell::new(HashSet::new()),
            interactive: Cell::new(0),
            gates: RefCell::new(HashMap::new()),
        })
    }

    /// The next request to `path` waits until the sender is used.
    fn hold(&self, path: &str) -> tokio::sync::oneshot::Sender<()> {
        let (open, gate) = tokio::sync::oneshot::channel();
        self.gates.borrow_mut().insert(path.to_owned(), gate);
        open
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
        let gate = self.gates.borrow_mut().remove(&request.path);
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.await.expect("the test opens the gate");
            }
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
        !self.keeps_nothing.get() && self.marks.borrow_mut().insert(key.to_owned())
    }

    fn address(&self) -> String {
        self.address.borrow().clone()
    }

    fn keep(&self, text: &str) -> bool {
        let keeps = !self.keeps_nothing.get();
        if keeps {
            *self.kept.borrow_mut() = Some(text.to_owned());
        }
        keeps
    }

    fn take_kept(&self) -> Option<String> {
        self.kept.borrow_mut().take()
    }

    fn open_page(
        &self,
        path: &str,
        headers: Vec<(String, String)>,
    ) -> LocalFuture<Result<ServerAnswer, String>> {
        self.link.carry(Sent {
            method: Method::Get,
            path: path.to_owned(),
            headers,
            body: Vec::new(),
        })
    }

    fn server(&self) -> Rc<dyn ServerLink> {
        self.link.clone()
    }

    fn next_task(&self) -> LocalFuture<()> {
        let Some(tasks) = &mut *self.tasks.borrow_mut() else {
            return Box::pin(std::future::ready(()));
        };
        let (begin, begun) = tokio::sync::oneshot::channel();
        tasks.push_back(begin);
        Box::pin(async move { begun.await.expect("the test begins the task") })
    }

    fn interactive(&self) {
        self.interactive.set(self.interactive.get() + 1);
    }

    fn log(&self, line: &str) {
        self.logs.borrow_mut().push(line.to_owned());
    }

    fn now(&self) -> Option<Duration> {
        self.now.get()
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

/// A page served by a server, read into a recording, and a shell on it.
struct Setup {
    page: Page,
    doc: Rc<RefCell<Doc>>,
    platform: Rc<TestPlatform>,
    shell: Shell,
}

/// The example's page at `path`, whose guest is `module` in place of its own.
async fn setup(module: Vec<u8>, path: &str) -> Setup {
    setup_from(server([module]), path).await
}

/// The example's page at `path`, with its own guest.
async fn example(path: &str) -> Setup {
    setup_from(server(example_modules()), path).await
}

async fn setup_from(server: Server, path: &str) -> Setup {
    let router = server.router();
    let page = page(&router, path).await;
    let doc = Rc::new(RefCell::new(Doc::parse(&page.main)));
    let platform = TestPlatform::new(router);
    *platform.address.borrow_mut() = path.to_owned();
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
        let s = example(PATH).await;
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
            ShellState::Running(Running::new(Takeover::Matched {
                delivered: 0,
                dropped: 0
            }))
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
        let s = example(PATH).await;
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
            ShellState::Running(Running::new(Takeover::Matched {
                delivered: 2,
                dropped: 0
            }))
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
        let s = setup(ok_guest(), PATH).await;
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
            ShellState::Running(Running::new(Takeover::Replaced { dropped: 70 }))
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
        let s = example(PATH).await;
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
            ShellState::Running(Running {
                takeover: Takeover::Matched { .. },
                ..
            })
        ));
        let d = s.doc.borrow();
        assert_eq!(d.calls.first(), Some(&Call::Adopt(false)));
        assert_eq!(d.changes().first(), Some(&Call::Reset));
        assert_eq!(d.html(), s.page.main.trim());
    });
}

#[test]
fn texts_the_parser_merges_or_changes_are_not_adopted() {
    for children in [
        vec![Desc::text("a"), Desc::text("b")],
        vec![Desc::text("a"), Desc::text(""), Desc::text("b")],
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
            Desc::text(""),
        ],
    ))
    .unwrap();
    let mut tree = Tree::new();
    tree.apply_snapshot_ops(&p.tree().snapshot_ops(), &Limits::DEFAULT)
        .unwrap();
    let doc = Doc::parse(&format!("\n{}\n", html::tree(&tree)));
    let found = adoption(&doc, &0, &tree).unwrap();
    assert_eq!(found.bound.len(), 4);
    // An empty text is in no parser's DOM: it is named, and made at its place.
    assert_eq!(found.empty.len(), 1);
    let doc = Rc::new(RefCell::new(doc));
    assert!(Recorded(doc.clone()).adopt(&tree));
    let d = doc.borrow();
    let last = *d.nodes[d.bound[&tree.root().unwrap()]]
        .children
        .last()
        .unwrap();
    assert!(matches!(&d.nodes[last].kind, Kind::Text(t) if t.is_empty()));
}

// ---- the boot data --------------------------------------------------------------------------

#[test]
fn without_valid_boot_data_the_page_stays_as_it_is_and_nothing_is_fetched() {
    run(async {
        let s = example(PATH).await;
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
        let with = server(example_modules()).router();
        let page = page(&with, PATH).await;
        let doc = Rc::new(RefCell::new(Doc::parse(&page.main)));
        // The module's address on a server without it answers 404.
        let platform = TestPlatform::new(axum::Router::new());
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
            let s = example(PATH).await;
            let module = s.module();
            // Served in place of the module, at its size.
            let size = example_modules()[0].len();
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
        let s = example(PATH).await;
        let module = s.module();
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
        let s = setup(hostile("(loop (br 0))", &[], "", &[], MEMORY), PATH).await;
        s.platform.engine.let_time_pass();
        let st = boot_to_stop(&s).await;
        assert_eq!(st.reason, StopReason::Budget);
    });
}

#[test]
fn an_endless_loop_in_a_click_is_stopped_for_time_and_the_last_frame_stays() {
    run(async {
        let s = setup(
            hostile("", &snapshot("ok"), "(loop (br 0))", &[], MEMORY),
            PATH,
        )
        .await;
        s.shell.boot(s.page.boot.as_deref(), PATH).unwrap().await;
        assert!(matches!(s.shell.state(), ShellState::Running(_)));
        let shown = s.doc.borrow().html();
        let root = s.shell.driver().unwrap().tree().root().unwrap();
        s.platform.engine.let_time_pass();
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
            hostile(
                "(drop (memory.grow (i32.const 2000)))",
                &snapshot("ok"),
                "",
                &[],
                MEMORY,
            ),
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
        let s = setup(hostile("", &[0xff, 0xff, 0xff], "", &[], MEMORY), PATH).await;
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
        let s = example(PATH).await;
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
        let s = example(PATH).await;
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

/// The boot data of `page`, its guest's input with schema hashes the server no longer has.
fn with_other_schemas(page: &Page) -> String {
    let mut v: serde_json::Value = serde_json::from_str(page.boot.as_ref().unwrap()).unwrap();
    let input = rweb_protocol::base64::decode(v["guest"]["input"].as_str().unwrap()).unwrap();
    let mut input: PageInput = postcard::from_bytes(&input).unwrap();
    for (_, schema) in &mut input.schemas {
        *schema ^= 1;
    }
    v["guest"]["input"] =
        rweb_protocol::base64::encode(&postcard::to_allocvec(&input).unwrap()).into();
    v.to_string()
}

#[test]
fn a_stale_answer_loads_the_page_again_once() {
    run(async {
        let s = example(PATH).await;
        let boot = with_other_schemas(&s.page);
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

// ---- a page that runs on its server ---------------------------------------------------------

/// A number the page shows, which `add` adds one to and `double` doubles: what it shows says
/// which clicks its server got, in which order.
struct Number(u32);

fn counting_page(_: &PageArgs, window: &mut Window, cx: &mut App) -> Result<Div, PageError> {
    let state = window.use_keyed_state("number", cx, |_, _| Number(1));
    let shown = state.read(cx).0.to_string();
    let (add, double) = (state.clone(), state.clone());
    Ok(v_flex()
        .id("root")
        .child(div().id("number").child(shown))
        .child(div().id("add").child("Add").on_click(move |_, _, cx| {
            add.update(cx, |s, cx| {
                s.0 += 1;
                cx.notify();
            });
        }))
        .child(
            div()
                .id("double")
                .child("Double")
                .on_click(move |_, _, cx| {
                    double.update(cx, |s, cx| {
                        s.0 *= 2;
                        cx.notify();
                    });
                }),
        ))
}

/// What draws a page.
type Draw = fn(&PageArgs, &mut Window, &mut App) -> Result<Div, PageError>;

/// The example's server with the shell, no guest module, its interactive pages run by it and
/// the actions page drawn by `draw`. The time of its pages is `clock`'s.
fn driving_server(draw: Draw, clock: &Arc<ManualClock>) -> Server {
    let actions = *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.route == ACTIONS)
        .unwrap();
    let bundle = rweb_example_orders::bundle().unwrap().with_page(PageMeta {
        first_frame: Some(draw),
        ..actions
    });
    let config = ServerConfig::default()
        .with_shell(shell_files())
        .with_page_runs(ACTIONS, Runs::Server)
        .with_page_runs("/orders/{id}/delivery", Runs::Server)
        .with_page_runs("/orders/{id}/about", Runs::Server)
        .with_page_runs("/orders/{id}/items", Runs::Server)
        .with_page_runs("/orders/{id}/shipping", Runs::Server)
        .with_page_runs(ARCHIVE, Runs::Server)
        .with_page_clock(clock.clone());
    Server::new(bundle, config).unwrap()
}

/// What becomes of the next request of a page that runs on its server.
enum Fate {
    /// The server gets it; its answer is on its way until the test lets it in.
    Held(tokio::sync::oneshot::Receiver<()>),
    /// The server gets it and answers, and the answer is lost on the way.
    Lost,
    /// The server never sees it: this comes back, and unless it `ends`, nothing after it.
    Instead {
        status: u16,
        media: &'static str,
        bytes: Vec<u8>,
        ends: bool,
    },
    /// The server never sees it: these pieces of an answer come back, each promised by the browser
    /// and there before the task that asked for it is over ([`TestLink::promises`]).
    Pieces(VecDeque<Vec<u8>>),
}

/// A request of a page that runs on its server, as it went.
#[derive(Clone, Debug)]
struct Sent {
    method: Method,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Sent {
    fn header(&self, name: &str) -> Option<&str> {
        let found = self.headers.iter().find(|(n, _)| n == name)?;
        Some(&found.1)
    }
}

/// What carries such a page's exchange: straight to the server that runs now, unless the test
/// gave the next requests another fate. Its timers pass when the test says so.
struct TestLink {
    router: RefCell<axum::Router>,
    fates: RefCell<VecDeque<Fate>>,
    sent: RefCell<Vec<Sent>>,
    /// How many events requests have an answer the shell is done with.
    answered: Rc<Cell<usize>>,
    /// Those handed out, each with how long it is.
    timers: RefCell<Vec<(Duration, tokio::sync::oneshot::Sender<()>)>>,
    /// The leaves on their way.
    leaving: RefCell<Vec<tokio::task::JoinHandle<()>>>,
    /// The server is one from before clients could ask for plain frames: it takes no notice of
    /// that.
    knows_no_plain_frames: Cell<bool>,
    /// The level of the view vocabulary the shell says it reads.
    level: Cell<u32>,
    /// How many bytes the answers brought.
    brought: Rc<Cell<usize>>,
    /// Who waits for a promise of the browser that is kept already: heard once the browser is done
    /// with what it does now, and still in the same task ([`Setup::one_task`]).
    promises: Rc<RefCell<Vec<Waker>>>,
}

impl TestLink {
    fn new(router: axum::Router) -> Rc<Self> {
        Rc::new(Self {
            router: RefCell::new(router),
            fates: RefCell::default(),
            sent: RefCell::default(),
            answered: Rc::default(),
            timers: RefCell::default(),
            leaving: RefCell::default(),
            knows_no_plain_frames: Cell::default(),
            level: Cell::new(vocab::LEVEL),
            brought: Rc::default(),
            promises: Rc::default(),
        })
    }

    fn next_is(&self, fate: Fate) {
        self.fates.borrow_mut().push_back(fate);
    }

    /// The next request's answer waits until the sender is used.
    fn hold(&self) -> tokio::sync::oneshot::Sender<()> {
        let (open, gate) = tokio::sync::oneshot::channel();
        self.next_is(Fate::Held(gate));
        open
    }

    /// The timers handed out pass.
    fn time_passes(&self) {
        for (_, timer) in self.timers.borrow_mut().drain(..) {
            let _ = timer.send(());
        }
    }

    /// The requests for the page's stream.
    fn opens(&self) -> usize {
        let sent = self.sent.borrow();
        sent.iter().filter(|r| r.method == Method::Get).count()
    }

    fn posts(&self, leaves: bool) -> Vec<Sent> {
        let sent = self.sent.borrow();
        sent.iter()
            .filter(|r| r.method == Method::Post && r.header(HEADER_LEAVE).is_some() == leaves)
            .cloned()
            .collect()
    }

    /// The events of the last events request.
    fn told(&self) -> Vec<Event> {
        let posts = self.posts(false);
        let mut events = posts.iter().filter(|r| r.header(HEADER_SEQ).is_some());
        let last = events.next_back().expect("an events request");
        let input = rweb_view::guest::decode_input(&last.body).unwrap();
        let events = input.iter().filter_map(|i| match i {
            rweb_view::guest::Input::Events(e) => Some(e),
            _ => None,
        });
        events
            .flat_map(|e| decode_events(e, &Limits::DEFAULT).unwrap())
            .collect()
    }

    /// The numbers of the events requests, and how many events each carried.
    fn exchange(&self) -> Vec<(String, usize)> {
        self.posts(false)
            .iter()
            .map(|r| {
                let input = rweb_view::guest::decode_input(&r.body).unwrap();
                let events = input
                    .iter()
                    .filter(|i| matches!(i, rweb_view::guest::Input::Events(_)))
                    .count();
                (r.header(HEADER_SEQ).unwrap().to_owned(), events)
            })
            .collect()
    }

    fn leaves(&self) -> usize {
        self.posts(true).len()
    }

    /// Sends `request` as the browser does: with its `Host` and `Origin`.
    fn carry(&self, request: Sent) -> LocalFuture<Result<ServerAnswer, String>> {
        self.sent.borrow_mut().push(request.clone());
        let fate = self.fates.borrow_mut().pop_front();
        let router = self.router.borrow().clone();
        let unheard = self.knows_no_plain_frames.get();
        let level = format!(";level={}", self.level.get());
        let brought = self.brought.clone();
        let numbered = request.header(HEADER_SEQ).is_some();
        let answered = numbered.then(|| self.answered.clone());
        let promises = self.promises.clone();
        Box::pin(async move {
            if let Some(Fate::Pieces(pieces)) = fate {
                return Ok(ServerAnswer {
                    status: 200,
                    content_type: Some(MEDIA_OUTPUT.to_owned()),
                    body: Box::new(Promised {
                        pieces,
                        asked: false,
                        promises,
                    }),
                });
            }
            if let Some(Fate::Instead {
                status,
                media,
                bytes,
                ends,
            }) = fate
            {
                return Ok(ServerAnswer {
                    status,
                    content_type: Some(media.to_owned()),
                    body: Box::new(Canned {
                        bytes: Some(bytes),
                        ends,
                    }),
                });
            }
            let mut req = axum::http::Request::builder()
                .method(match request.method {
                    Method::Get => "GET",
                    Method::Post => "POST",
                })
                .uri(&request.path)
                .header("host", "app.test");
            if request.method == Method::Post {
                req = req.header("origin", "http://app.test");
            }
            for (k, v) in &request.headers {
                let mut said = v.replace(&format!(";level={}", vocab::LEVEL), &level);
                if unheard {
                    said = said.replace(";frames=plain", "");
                }
                req = req.header(k, said);
            }
            let Ok(res) = router
                .oneshot(req.body(Body::from(request.body)).unwrap())
                .await;
            let status = res.status().as_u16();
            let content_type = res
                .headers()
                .get("content-type")
                .map(|v| v.to_str().unwrap().to_owned());
            let body = match fate {
                Some(Fate::Held(gate)) => {
                    // The server worked it all out; only then is it held.
                    let whole = res.into_body().collect().await.unwrap().to_bytes();
                    gate.await.expect("the test opens the gate");
                    Body::from(whole)
                }
                Some(Fate::Lost) => {
                    let _ = res.into_body().collect().await;
                    return Err("the connection failed".into());
                }
                _ => res.into_body(),
            };
            Ok(ServerAnswer {
                status,
                content_type,
                body: Box::new(Streamed {
                    body,
                    answered,
                    brought,
                }),
            })
        })
    }
}

/// A body the test wrote.
struct Canned {
    bytes: Option<Vec<u8>>,
    ends: bool,
}

impl AnswerBody for Canned {
    fn poll_next(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<Vec<u8>, String>>> {
        match self.bytes.take() {
            Some(bytes) => Poll::Ready(Some(Ok(bytes))),
            None if self.ends => Poll::Ready(None),
            None => Poll::Pending,
        }
    }
}

/// A body the test wrote, whose pieces the browser promises ([`Fate::Pieces`]).
struct Promised {
    pieces: VecDeque<Vec<u8>>,
    asked: bool,
    promises: Rc<RefCell<Vec<Waker>>>,
}

impl AnswerBody for Promised {
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Vec<u8>, String>>> {
        self.asked = !self.asked;
        if self.asked {
            self.promises.borrow_mut().push(cx.waker().clone());
            return Poll::Pending;
        }
        Poll::Ready(self.pieces.pop_front().map(Ok))
    }
}

/// A body of the server's, as it makes it.
struct Streamed {
    body: Body,
    /// Counted when the shell lets go of it ([`TestLink::answered`]).
    answered: Option<Rc<Cell<usize>>>,
    /// Where its bytes are counted ([`TestLink::brought`]).
    brought: Rc<Cell<usize>>,
}

impl Drop for Streamed {
    fn drop(&mut self) {
        if let Some(answered) = &self.answered {
            answered.set(answered.get() + 1);
        }
    }
}

impl AnswerBody for Streamed {
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Vec<u8>, String>>> {
        let mut next = std::pin::pin!(self.body.frame());
        next.as_mut().poll(cx).map(|frame| {
            frame.map(|f| match f {
                Ok(f) => {
                    let bytes = f.into_data().unwrap_or_default().to_vec();
                    self.brought.set(self.brought.get() + bytes.len());
                    Ok(bytes)
                }
                Err(e) => Err(e.to_string()),
            })
        })
    }
}

impl ServerLink for TestLink {
    fn send(&self, r: ServerRequest) -> LocalFuture<Result<ServerAnswer, String>> {
        self.carry(Sent {
            method: Method::Post,
            path: r.path.to_owned(),
            headers: r.headers,
            body: r.body,
        })
    }

    fn after(&self, time: Duration) -> Option<LocalFuture<()>> {
        let (passes, passed) = tokio::sync::oneshot::channel();
        self.timers.borrow_mut().push((time, passes));
        Some(Box::pin(async move {
            if passed.await.is_err() {
                std::future::pending::<()>().await;
            }
        }))
    }

    fn leave(&self, r: ServerRequest) {
        let sent = self.carry(Sent {
            method: Method::Post,
            path: r.path.to_owned(),
            headers: r.headers,
            body: r.body,
        });
        let leaving = tokio::task::spawn_local(async move {
            sent.await.expect("the server answers a leave");
        });
        self.leaving.borrow_mut().push(leaving);
    }
}

/// A page its server runs, in a browser's tab: each load of it is a document of its own, over
/// the same server, link and entry of the tab's history.
struct Tab {
    server: Server,
    platform: Rc<TestPlatform>,
    path: &'static str,
    draw: Draw,
    /// The time of the pages at the server.
    clock: Arc<ManualClock>,
}

impl Tab {
    /// At the counting page.
    fn new() -> Self {
        Self::at(PATH, counting_page)
    }

    /// At `path`, with the actions page drawn by `draw`.
    fn at(path: &'static str, draw: Draw) -> Self {
        let clock = ManualClock::new();
        let server = driving_server(draw, &clock);
        let platform = TestPlatform::new(server.router());
        *platform.address.borrow_mut() = path.to_owned();
        Self {
            server,
            platform,
            path,
            draw,
            clock,
        }
    }

    fn link(&self) -> &TestLink {
        &self.platform.link
    }

    /// The server restarts: it has none of its pages any more.
    fn restart(&mut self) {
        self.server = driving_server(self.draw, &self.clock);
        *self.link().router.borrow_mut() = self.server.router();
    }

    /// Loads the page: its HTML, and a shell on it that did not start yet.
    async fn load(&self) -> Setup {
        let page = page(&self.server.router(), self.path).await;
        let doc = Rc::new(RefCell::new(Doc::parse(&page.main)));
        let shell = Shell::new(Box::new(Recorded(doc.clone())), self.platform.clone());
        Setup {
            page,
            doc,
            platform: self.platform.clone(),
            shell,
        }
    }

    /// Loads the page and makes it live.
    async fn live(&self) -> Setup {
        let s = self.load().await;
        s.boot().await;
        let state = s.shell.state();
        assert!(matches!(state, ShellState::Running(_)), "{state:?}");
        s
    }
}

impl Setup {
    /// The work of starting the page, to its end.
    fn boot(&self) -> LocalFuture<()> {
        let boot = self.page.boot.as_deref();
        self.shell
            .boot(boot, &self.page.path)
            .expect("something runs it")
    }

    /// The user clicks button `key`; what the shell does about it, until it has nothing to do.
    async fn clicks(&self, key: &str) {
        work(self.shell.click(self.id(key))).await;
    }

    fn number(&self) -> String {
        let d = self.doc.borrow();
        d.text(d.element("number"))
    }

    fn notice(&self) -> Option<String> {
        self.doc.borrow().notice.clone()
    }
}

/// Lets what was spawned go on until `done`. A page its server runs has a thread of its own, so
/// how many turns of this one that takes says nothing. The deadline is a deadlock guard only.
async fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < deadline, "never: {what}");
        tokio::task::yield_now().await;
        std::thread::yield_now();
    }
}

fn one(seq: &str, events: usize) -> (String, usize) {
    (seq.to_owned(), events)
}

#[test]
fn a_page_its_server_runs_goes_live_with_no_module_and_its_clicks_change_it_in_place() {
    run(async {
        let tab = Tab::new();
        let s = tab.load().await;
        assert_eq!(tab.server.live_pages().await, 0, "HTML starts nothing");
        let attached = s.doc.borrow().attached();
        let boot = s.boot();
        assert!(matches!(
            s.shell.state(),
            ShellState::Waiting(Waiting { adopted: true, .. })
        ));
        boot.await;
        let matched = ShellState::Running(Running::new(Takeover::Matched {
            delivered: 0,
            dropped: 0,
        }));
        assert_eq!(s.shell.state(), matched);
        assert_eq!(s.platform.interactive.get(), 1);
        assert_eq!(tab.server.live_pages().await, 1);
        assert_eq!((tab.link().opens(), tab.link().exchange()), (1, vec![]));
        assert_eq!(s.doc.borrow().changes(), [], "nothing is drawn again");
        s.clicks("add").await;
        assert_eq!(s.number(), "2");
        assert_eq!(tab.link().exchange(), [one("1", 1)]);
        assert_eq!(s.doc.borrow().attached(), attached, "the same nodes");
        assert_eq!(s.notice(), None);
        // No module was compiled, and nothing but the exchange was fetched.
        assert_eq!(s.platform.compiles.get(), 0);
        assert!(s.platform.fetches.borrow().is_empty());
    });
}

/// A request for a page's stream made before the shell was in: its answer, and whether it was
/// given up (dropped before that was in).
struct AskedAhead {
    answer: Option<StreamAnswer>,
    given_up: Rc<Cell<bool>>,
}

impl AskedAhead {
    fn with(answer: StreamAnswer) -> (StreamAnswer, Rc<Cell<bool>>) {
        let given_up = Rc::new(Cell::new(false));
        let asked = Self {
            answer: Some(answer),
            given_up: given_up.clone(),
        };
        (Box::pin(asked), given_up)
    }
}

impl Future for AskedAhead {
    type Output = Result<ServerAnswer, String>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let answer = self.answer.as_mut().expect("polled once it is in");
        let answered = answer.as_mut().poll(cx);
        if answered.is_ready() {
            self.answer = None;
        }
        answered
    }
}

impl Drop for AskedAhead {
    fn drop(&mut self) {
        self.given_up.set(self.answer.is_some());
    }
}

#[test]
fn a_page_whose_stream_was_asked_for_before_the_shell_was_in_asks_for_no_other() {
    run(async {
        let tab = Tab::new();
        let s = tab.load().await;
        let ahead = tab.platform.open_page(PATH, stream_headers());
        let (ahead, given_up) = AskedAhead::with(ahead);
        let boot = s.page.boot.as_deref();
        let work = s.shell.boot_with_stream(boot, PATH, Some(ahead));
        work.expect("its server runs it").await;
        assert!(matches!(s.shell.state(), ShellState::Running(_)));
        assert_eq!((tab.link().opens(), tab.link().leaves()), (1, 0));
        assert_eq!(tab.server.live_pages().await, 1, "one view, one instance");
        assert!(!given_up.get());
        s.clicks("add").await;
        assert_eq!(s.number(), "2");
        // Loaded again by the shell or shown again, it asks for a stream of its own.
        let again = tab.live().await;
        again.clicks("add").await;
        assert_eq!(tab.link().opens(), 2);
    });
}

#[test]
fn a_stream_asked_for_ahead_is_given_up_by_a_page_with_no_use_for_it() {
    run(async {
        let tab = Tab::new();
        let ahead = || AskedAhead::with(tab.platform.open_page(PATH, stream_headers()));
        // The page stays as it is.
        for boot in [None, Some("{}")] {
            let s = tab.load().await;
            let (stream, given_up) = ahead();
            let work = s.shell.boot_with_stream(boot, PATH, Some(stream));
            assert!(work.is_none(), "{boot:?}");
            assert!(given_up.get(), "{boot:?}");
        }
        // A guest runs it.
        let s = example(PATH).await;
        let (stream, given_up) = ahead();
        let boot = s.page.boot.as_deref();
        let work = s.shell.boot_with_stream(boot, PATH, Some(stream)).unwrap();
        assert!(given_up.get());
        work.await;
        assert!(matches!(s.shell.state(), ShellState::Running(_)));
        // An answer that never comes is given up with the page.
        let s = tab.load().await;
        let (stream, given_up) = AskedAhead::with(Box::pin(std::future::pending()));
        let boot = s.page.boot.as_deref();
        let work = s.shell.boot_with_stream(boot, PATH, Some(stream)).unwrap();
        let work = tokio::task::spawn_local(work);
        until("it waits for the stream", || {
            !tab.link().timers.borrow().is_empty()
        })
        .await;
        assert!(!given_up.get());
        tab.link().time_passes();
        work.await.unwrap();
        assert!(given_up.get());
        assert!(matches!(s.shell.state(), ShellState::Stopped(_)));
    });
}

#[test]
fn the_loader_asks_for_a_page_s_stream_and_leaves_it_as_the_shell_does() {
    let loader = include_str!("../js/boot.js");
    let headers = stream_headers().into_iter();
    let mut said: Vec<String> = headers
        .map(|(name, value)| match name.as_str() {
            "accept" => format!("accept: \"{value}\""),
            _ => format!("\"{name}\": \"{value}\""),
        })
        .collect();
    said.extend([
        format!("new Request(\"{PAGE_PATH}\""),
        format!("\"{HEADER_PAGE}\": name"),
        format!("\"{HEADER_LEAVE}\": \"1\""),
        format!("SERVER_PAGE = {:#x};", FrameKind::ServerPage as u8),
    ]);
    for said in said {
        assert!(loader.contains(&said), "the loader does not say {said}");
    }
}

#[test]
fn clicks_before_such_a_page_is_live_wait_and_go_up_together_in_order() {
    run(async {
        let tab = Tab::new();
        let s = tab.load().await;
        let stream = tab.link().hold();
        let boot = tokio::task::spawn_local(s.boot());
        until("the page is asked for", || tab.link().opens() == 1).await;
        for key in ["add", "double", "add"] {
            assert!(s.shell.click(s.id(key)).is_none(), "it waits");
        }
        assert!(tab.link().exchange().is_empty());
        stream.send(()).unwrap();
        boot.await.unwrap();
        let matched = ShellState::Running(Running::new(Takeover::Matched {
            delivered: 3,
            dropped: 0,
        }));
        assert_eq!(s.shell.state(), matched);
        assert_eq!(tab.link().exchange(), [one("1", 3)]);
        assert_eq!(s.number(), "5", "(1 + 1) * 2 + 1");
    });
}

#[test]
fn another_first_frame_replaces_such_a_page_and_drops_the_waiting_clicks() {
    run(async {
        let tab = Tab::new();
        let mut s = tab.load().await;
        // The page's HTML is of before: its number was another.
        s.page.main = s.page.main.replace(">1<", ">7<");
        let boot = s.page.boot.as_ref().unwrap();
        let mut boot: serde_json::Value = serde_json::from_str(boot).unwrap();
        let was = rweb_protocol::base64::decode(boot["frame"].as_str().unwrap()).unwrap();
        let mut tree = Tree::new();
        tree.apply_snapshot(&was, &Limits::DEFAULT).unwrap();
        let mut ops = tree.snapshot_ops();
        for op in &mut ops {
            if let rweb_view::Op::Text { text, .. } = op
                && text == "1"
            {
                *text = "7".to_owned();
            }
        }
        let frame = rweb_view::encode(&ops);
        boot["frame"] = rweb_protocol::base64::encode(&frame).into();
        s.page.boot = Some(boot.to_string());
        *s.doc.borrow_mut() = Doc::parse(&s.page.main);
        let boot = s.boot();
        assert_eq!(s.number(), "7");
        s.shell.click(s.id("add"));
        boot.await;
        let replaced = ShellState::Running(Running::new(Takeover::Replaced { dropped: 1 }));
        assert_eq!(s.shell.state(), replaced);
        assert_eq!(s.number(), "1");
        assert!(tab.link().exchange().is_empty(), "no click was sent");
        s.clicks("add").await;
        assert_eq!(s.number(), "2");
    });
}

#[test]
fn clicks_while_an_answer_is_on_its_way_go_up_in_order_once_each() {
    run(async {
        let tab = Tab::new();
        let s = tab.live().await;
        let answer = tab.link().hold();
        let work = s.shell.click(s.id("add")).expect("the page runs");
        let work = tokio::task::spawn_local(work);
        until("the click went up", || tab.link().exchange().len() == 1).await;
        for key in ["double", "add", "double"] {
            assert!(s.shell.click(s.id(key)).is_none(), "one request at a time");
        }
        assert_eq!(tab.link().exchange(), [one("1", 1)]);
        assert_eq!(s.number(), "1");
        answer.send(()).unwrap();
        work.await.unwrap();
        assert_eq!(tab.link().exchange(), [one("1", 1), one("2", 3)]);
        assert_eq!(s.number(), "10", "((1 + 1) * 2 + 1) * 2");
    });
}

#[test]
fn a_lost_answer_is_asked_for_again_and_its_click_is_not_applied_twice() {
    run(async {
        let tab = Tab::new();
        let s = tab.live().await;
        tab.link().next_is(Fate::Lost);
        s.clicks("add").await;
        assert_eq!(s.number(), "2");
        assert_eq!(tab.link().exchange(), [one("1", 1), one("1", 1)]);
        s.clicks("double").await;
        assert_eq!(s.number(), "4");
        // Lost twice, the page stops at its last frame and says why.
        tab.link().next_is(Fate::Lost);
        tab.link().next_is(Fate::Lost);
        s.clicks("add").await;
        let st = stopped(&s);
        assert!(st.took_over);
        assert!(matches!(st.reason, StopReason::ServerSilent(_)));
        assert_eq!(s.number(), "4");
        let notice = s.notice().unwrap();
        assert!(notice.starts_with("This page stopped: "), "{notice}");
        assert!(s.shell.click(s.id("add")).is_none());
    });
}

#[test]
fn what_a_server_refuses_is_said_in_its_own_words() {
    run(async {
        for (message, said) in [
            ("sign in first", "sign in first."),
            ("Sign in to add one.", "Sign in to add one."),
            ("Who are you?", "Who are you?"),
        ] {
            let tab = Tab::new();
            let s = tab.live().await;
            let mut bytes = Vec::new();
            AnswerRecord::Ended {
                kind: ended::REFUSED,
                message: message.to_owned(),
            }
            .encode(&mut bytes);
            tab.link().next_is(Fate::Instead {
                status: 200,
                media: MEDIA_OUTPUT,
                bytes,
                ends: true,
            });
            s.clicks("add").await;
            assert_eq!(
                stopped(&s).reason,
                StopReason::ServerRefused(message.into())
            );
            let notice = format!("This page stopped: the page's server refused: {said}");
            assert_eq!(s.notice(), Some(notice));
            assert_eq!(s.number(), "1");
        }
    });
}

#[test]
fn a_page_its_server_no_longer_has_is_loaded_again_once_and_says_so() {
    run(async {
        let mut tab = Tab::new();
        let s = tab.live().await;
        tab.restart();
        s.clicks("add").await;
        assert_eq!(s.shell.state(), ShellState::Reloading);
        assert_eq!(s.platform.reloads.get(), 1);
        assert_eq!(s.number(), "1", "nothing says the click was taken");
        assert!(s.shell.click(s.id("add")).is_none());
        // The page that comes is live, and says what happened, as long as it is.
        let again = tab.live().await;
        assert_eq!(again.notice().as_deref(), Some(STARTED_AGAIN));
        again.clicks("add").await;
        assert_eq!(again.number(), "2");
        assert_eq!(again.notice().as_deref(), Some(STARTED_AGAIN));
        // Gone again: it stays as it is and takes no input.
        tab.restart();
        again.clicks("add").await;
        assert_eq!(stopped(&again).reason, StopReason::ServerGone);
        assert_eq!(again.notice().as_deref(), Some(NOT_LIVE));
        assert_eq!(s.platform.reloads.get(), 1, "it is not loaded again");
        assert!(again.shell.click(again.id("add")).is_none());
        // The user loads it: a navigation of its own, which may be started again once.
        let later = tab.live().await;
        assert_eq!(later.notice(), None);
        tab.restart();
        later.clicks("add").await;
        assert_eq!(later.shell.state(), ShellState::Reloading);
        assert_eq!(s.platform.reloads.get(), 2);
    });
}

#[test]
fn in_a_browser_that_keeps_nothing_a_page_its_server_lost_is_never_loaded_again() {
    run(async {
        let mut tab = Tab::new();
        tab.platform.keeps_nothing.set(true);
        let s = tab.live().await;
        tab.restart();
        s.clicks("add").await;
        assert_eq!(stopped(&s).reason, StopReason::ServerGone);
        assert_eq!(s.notice().as_deref(), Some(NOT_LIVE));
        assert_eq!(s.platform.reloads.get(), 0);
    });
}

#[test]
fn a_hostile_answer_stops_such_a_page_at_its_last_frame() {
    let records = |outputs: &[Vec<u8>]| {
        let mut bytes = Vec::new();
        for o in outputs {
            AnswerRecord::Output(o.clone()).encode(&mut bytes);
        }
        AnswerRecord::End { busy: false }.encode(&mut bytes);
        bytes
    };
    let mut patch = Vec::new();
    encode_batch(&mut patch, BatchKind::Patch, &[0xff; 7]);
    let mut nowhere = Vec::new();
    let ops = rweb_view::parse_ops("text 4000 \"x\"").unwrap();
    encode_batch(&mut nowhere, BatchKind::Patch, &rweb_view::encode(&ops));
    let mut oversized = Vec::new();
    AnswerRecord::Output(vec![0; 8]).encode(&mut oversized);
    // Its length says more than an output may be; the bytes need not come.
    let large = GuestLimits::DEFAULT.max_output_bytes as u64 + 1;
    let mut declared = vec![oversized[0]];
    leb64(&mut declared, large);
    let ask = Command::Navigate {
        target: "/orders/2".into(),
    };
    let ungranted = with_request(Vec::new(), 1, ask);
    type Expect = fn(&StopReason) -> bool;
    let malformed: Expect = |r| matches!(r, StopReason::MalformedOutput(_));
    let cases: [(&str, Vec<u8>, Expect); 4] = [
        ("bytes that are no records", vec![0xff; 32], malformed),
        (
            "an output that is none",
            records(&[vec![0xff; 9]]),
            malformed,
        ),
        ("an output over its bound", declared, malformed),
        ("a request it was not granted", records(&[ungranted]), |r| {
            matches!(r, StopReason::Ungranted(Capability::Navigator))
        }),
    ];
    run(async {
        for (what, bytes, expect) in cases {
            let tab = Tab::new();
            let s = tab.live().await;
            tab.link().next_is(Fate::Instead {
                status: 200,
                media: MEDIA_OUTPUT,
                bytes,
                ends: false,
            });
            s.clicks("add").await;
            let st = stopped(&s);
            assert!(st.took_over && expect(&st.reason), "{what}: {st:?}");
            assert_eq!(s.number(), "1", "{what}");
            assert_eq!(tab.link().exchange().len(), 1, "{what}: no second try");
            assert!(s.notice().is_some(), "{what}");
            assert!(s.platform.navigations.borrow().is_empty());
        }
        // A batch the view reader refuses is not drawn, and the page asks for a whole frame:
        // the rule of any guest's batch.
        for batch in [patch, nowhere] {
            let tab = Tab::new();
            let s = tab.live().await;
            tab.link().next_is(Fate::Instead {
                status: 200,
                media: MEDIA_OUTPUT,
                bytes: records(&[batch]),
                ends: true,
            });
            s.clicks("add").await;
            let input = tab.link().posts(false);
            let asked = rweb_view::guest::decode_input(&input[1].body).unwrap();
            assert!(
                matches!(asked[..], [rweb_view::guest::Input::Resync]),
                "{asked:?}"
            );
        }
    });
}

#[test]
fn an_answer_that_never_ends_is_given_up_on_at_its_time_bound() {
    run(async {
        let tab = Tab::new();
        let s = tab.live().await;
        for _ in 0..2 {
            tab.link().next_is(Fate::Instead {
                status: 200,
                media: MEDIA_OUTPUT,
                bytes: Vec::new(),
                ends: false,
            });
        }
        let work = s.shell.click(s.id("add")).unwrap();
        let work = tokio::task::spawn_local(work);
        for tries in 1..=2 {
            until("it is asked for", || tab.link().exchange().len() == tries).await;
            tab.link().time_passes();
        }
        work.await.unwrap();
        assert!(matches!(stopped(&s).reason, StopReason::ServerSilent(_)));
        assert_eq!(tab.link().exchange(), [one("1", 1), one("1", 1)]);
        assert_eq!(s.number(), "1");
    });
}

#[test]
fn a_stream_that_opens_no_page_leaves_the_server_s_html_with_a_notice() {
    let header = |route: &str| {
        Frame::RouteHeader(RouteHeader {
            target: route.into(),
            capabilities: CapabilityMask::EMPTY,
        })
    };
    let stream = |frames: &[Frame]| {
        let mut e = FrameEncoder::new(StreamFlags::NONE);
        for f in frames {
            e.push(f).unwrap();
        }
        e.take_bytes()
    };
    let failed = Frame::ServerError(ServerError {
        status: 500,
        message: "the loader failed".into(),
    });
    let whole = stream(&[
        header("/orders/{id}"),
        Frame::FirstFramePlain(snapshot_batch("other")),
        names("another-page"),
    ]);
    run(async {
        for (what, status, media, bytes, says) in [
            ("no answer", 503, "text/plain", vec![], "503"),
            ("HTML", 200, "text/html", b"<p>".to_vec(), "stream"),
            ("not frames", 200, MEDIA_FRAME, vec![b'<'; 64], "malformed"),
            ("nothing", 200, MEDIA_FRAME, vec![], "malformed"),
            (
                "a page that failed",
                200,
                MEDIA_FRAME,
                stream(&[header(ACTIONS), failed.clone()]),
                "the loader failed",
            ),
            (
                "a page nothing runs",
                200,
                MEDIA_FRAME,
                stream(&[header(ACTIONS)]),
                "no longer runs",
            ),
            (
                "another page",
                200,
                MEDIA_FRAME,
                whole.clone(),
                "another page",
            ),
        ] {
            let tab = Tab::new();
            let s = tab.load().await;
            tab.link().next_is(Fate::Instead {
                status,
                media,
                bytes,
                ends: true,
            });
            let boot = s.boot();
            s.shell.click(s.id("add"));
            boot.await;
            let st = stopped(&s);
            assert!(!st.took_over, "{what}");
            assert_eq!(st.dropped, 1, "{what}: the waiting click");
            assert_eq!(s.doc.borrow().html(), s.page.main, "{what}");
            let notice = s.notice().unwrap();
            assert!(notice.contains("could not start"), "{what}: {notice}");
            assert!(notice.contains(says), "{what}: {notice}");
            assert!(tab.link().exchange().is_empty(), "{what}");
            // One the server did make is not kept there for nobody.
            let made = usize::from(what == "another page");
            assert_eq!(tab.link().leaves(), made, "{what}");
        }
        // One that never comes is given up on at its time bound.
        let tab = Tab::new();
        let s = tab.load().await;
        tab.link().next_is(Fate::Instead {
            status: 200,
            media: MEDIA_FRAME,
            bytes: vec![],
            ends: false,
        });
        let boot = tokio::task::spawn_local(s.boot());
        until("it is asked for", || tab.link().opens() == 1).await;
        tab.link().time_passes();
        let stopped_now = || matches!(s.shell.state(), ShellState::Stopped(_));
        until("it is given up on", stopped_now).await;
        boot.await.unwrap();
        assert!(matches!(stopped(&s).reason, StopReason::ServerSilent(_)));
    });
}

#[test]
fn a_server_that_sends_compressed_frames_keeps_no_page_and_its_html_stays() {
    run(async {
        let tab = Tab::new();
        tab.link().knows_no_plain_frames.set(true);
        let s = tab.load().await;
        let boot = s.boot();
        s.shell.click(s.id("add"));
        boot.await;
        let st = stopped(&s);
        assert!(!st.took_over);
        assert_eq!(st.dropped, 1);
        assert_eq!(s.doc.borrow().html(), s.page.main);
        let notice = s.notice().unwrap();
        assert!(notice.contains("could not start"), "{notice}");
        assert!(notice.contains("compressed"), "{notice}");
        assert_eq!((tab.link().opens(), tab.link().leaves()), (1, 1));
        let leaving = tab.link().leaving.take();
        for leave in leaving {
            leave.await.unwrap();
        }
        assert_eq!(tab.server.live_pages().await, 0, "it was told");
        assert!(tab.link().exchange().is_empty());
    });
}

#[test]
fn what_such_a_page_asks_the_web_for_and_cannot_have_is_answered_unsupported() {
    run(async {
        let tab = Tab::new();
        let s = tab.load().await;
        // A server whose page may write the clipboard, which this shell cannot.
        let mut e = FrameEncoder::new(StreamFlags::NONE);
        for f in [
            Frame::RouteHeader(RouteHeader {
                target: ACTIONS.into(),
                capabilities: CapabilityMask::EMPTY.with(Capability::ClipboardWrite),
            }),
            Frame::FirstFramePlain(snapshot_batch("clipboard")),
            names("a-page"),
        ] {
            e.push(&f).unwrap();
        }
        tab.link().next_is(Fate::Instead {
            status: 200,
            media: MEDIA_FRAME,
            bytes: e.take_bytes(),
            ends: true,
        });
        let answer = |output: Option<Vec<u8>>| {
            let mut bytes = Vec::new();
            if let Some(o) = output {
                AnswerRecord::Output(o).encode(&mut bytes);
            }
            AnswerRecord::End { busy: false }.encode(&mut bytes);
            Fate::Instead {
                status: 200,
                media: MEDIA_OUTPUT,
                bytes,
                ends: true,
            }
        };
        let write = Command::ClipboardWrite { text: "x".into() };
        let ask = with_request(snapshot("asked"), 1, write);
        tab.link().next_is(answer(Some(ask)));
        tab.link().next_is(answer(None));
        s.boot().await;
        work(s.shell.click(NodeId::new(1).unwrap())).await;
        let sent = tab.link().posts(false);
        assert_eq!(sent.len(), 2);
        let up = rweb_view::guest::decode_input(&sent[1].body).unwrap();
        let [rweb_view::guest::Input::Response(r)] = &up[..] else {
            panic!("{up:?}")
        };
        assert_eq!(r.outcome, rweb_view::vocab::Outcome::Unsupported.value());
        assert!(matches!(s.shell.state(), ShellState::Running(_)));
    });
}

#[test]
fn a_page_left_tells_its_server_once_and_what_was_on_its_way_lands_nowhere() {
    run(async {
        let tab = Tab::new();
        let s = tab.live().await;
        let answer = tab.link().hold();
        let work = tokio::task::spawn_local(s.shell.click(s.id("add")).unwrap());
        until("the click went up", || tab.link().exchange().len() == 1).await;
        let calls = s.doc.borrow().calls.len();
        s.shell.hide();
        s.shell.hide();
        assert_eq!(s.shell.state(), ShellState::Left);
        answer.send(()).unwrap();
        work.await.unwrap();
        assert_eq!(s.number(), "1");
        assert_eq!(s.doc.borrow().calls.len(), calls, "the page is not touched");
        assert_eq!(tab.link().leaves(), 1);
        let leaving = tab.link().leaving.take();
        for leave in leaving {
            leave.await.unwrap();
        }
        assert_eq!(tab.server.live_pages().await, 0);
        assert!(s.shell.click(s.id("add")).is_none());
        assert_eq!(s.platform.reloads.get(), 0);
        // Shown again as it was, it is loaded again: nothing runs it.
        s.shell.show_again();
        assert_eq!(s.shell.state(), ShellState::Reloading);
        assert_eq!(s.platform.reloads.get(), 1);
        let again = tab.live().await;
        assert_eq!(again.notice(), None, "its server did not lose it");
    });
}

#[test]
fn a_page_left_before_it_is_live_is_not_kept_on_its_server() {
    run(async {
        let tab = Tab::new();
        let s = tab.load().await;
        let stream = tab.link().hold();
        let boot = tokio::task::spawn_local(s.boot());
        until("the page is asked for", || tab.link().opens() == 1).await;
        s.shell.click(s.id("add"));
        s.shell.hide();
        assert_eq!(tab.link().leaves(), 0, "it has no name yet");
        stream.send(()).unwrap();
        boot.await.unwrap();
        assert_eq!(s.shell.state(), ShellState::Left);
        assert_eq!(tab.link().leaves(), 1);
        assert!(tab.link().exchange().is_empty(), "no click was sent");
        assert_eq!(s.platform.interactive.get(), 0);
        assert_eq!(s.notice(), None);
    });
}

#[test]
fn leaving_a_page_a_guest_runs_changes_nothing() {
    run(async {
        let s = setup(ok_guest(), PATH).await;
        s.shell.boot(s.page.boot.as_deref(), PATH).unwrap().await;
        let state = s.shell.state();
        s.shell.hide();
        s.shell.show_again();
        assert_eq!(s.shell.state(), state);
        assert_eq!(s.platform.reloads.get(), 0);
        assert!(s.platform.link.sent.borrow().is_empty());
    });
}

/// The view batch of [`snapshot`].
fn snapshot_batch(text: &str) -> Vec<u8> {
    let bytes = snapshot(text);
    let output = rweb_view::guest::decode_output(&bytes, 1).unwrap();
    output.batch.unwrap().1
}

/// The frame that names a page's instance.
fn names(token: &str) -> Frame {
    Frame::ServerPage(ServerPage {
        token: PageToken::parse(token).unwrap(),
        busy: false,
    })
}

/// A number as a record's length is written.
fn leb64(out: &mut Vec<u8>, v: u64) {
    leb(out, usize::try_from(v).unwrap());
}

// ---- controls -------------------------------------------------------------------------------

const FORM: &str = "/orders/1/delivery";
const SAVE: &str = "/_rweb/rpc/orders/save_delivery";

impl Setup {
    /// The address of the module the page's boot data names.
    fn module(&self) -> String {
        let boot: serde_json::Value =
            serde_json::from_str(self.page.boot.as_ref().unwrap()).unwrap();
        format!("/_rweb/guest/{}", boot["guest"]["module"].as_str().unwrap())
    }

    fn id(&self, key: &str) -> NodeId {
        let d = self.doc.borrow();
        d.node_id(d.element(key))
    }

    /// The live value of the text input `key`: what the user sees in it.
    fn value(&self, key: &str) -> String {
        let d = self.doc.borrow();
        d.live_value(d.element(key))
    }

    fn act(&self, action: Action) -> Option<LocalFuture<()>> {
        self.shell.act(action)
    }

    /// The user's typing: the element holds `text`, and the shell hears of it.
    fn types(&self, key: &str, text: &str) -> Option<LocalFuture<()>> {
        let node = self.doc.borrow_mut().type_into(key, text);
        self.act(Action::Edit {
            node,
            text: text.to_owned(),
        })
    }

    /// What the guest last wrote for text input `key`.
    fn written(&self, key: &str) -> String {
        let tree = self.shell.driver().unwrap().tree();
        tree.get(self.id(key)).unwrap().text().unwrap().to_owned()
    }

    fn agrees(&self) {
        let tree = self.shell.driver().unwrap().tree();
        assert_eq!(
            self.doc.borrow().normal().trim(),
            Doc::parse(&html::tree(&tree)).normal(),
            "the DOM is what the tree is written as"
        );
    }
}

// ---- long lists -----------------------------------------------------------------------------

const ARCHIVE: &str = "/archive";

impl Setup {
    /// The rows the archive's list holds, in the DOM: which of how many each says it is.
    fn rows(&self) -> Vec<(u32, u32)> {
        let d = self.doc.borrow();
        let of = |n: usize, name| d.attr(n, name)?.parse::<u32>().ok();
        let rows = d.nodes[d.element("orders")].children.iter();
        rows.filter_map(|n| Some((of(*n, "aria-posinset")?, of(*n, "aria-setsize")?)))
            .collect()
    }

    /// Where row `row` (counted from 0) begins below the top of the window, by the rows and
    /// the room above it.
    fn row_at(&self, row: u32) -> i64 {
        let d = self.doc.borrow();
        let mut at = d.list_at();
        for n in &d.nodes[d.element("orders")].children {
            if !d.is_away(*n) {
                at += d.laid.room[&d.node_id(*n)];
            }
            if d.attr(*n, "aria-posinset") == Some(&(row + 1).to_string()) {
                return at;
            }
            at += d.row_height(*n);
        }
        panic!("row {row} is not there");
    }

    /// How high row `row` is.
    fn height(&self, row: u32) -> i64 {
        let key = format!("row-{}", Archived::at(row).number);
        Recorded(self.doc.clone()).height(self.id(&key)).unwrap()
    }

    /// How high the rows `rows` are together.
    fn heights(&self, rows: std::ops::Range<u32>) -> i64 {
        rows.map(|row| self.height(row)).sum()
    }

    /// The user scrolls so that `y` pixels of the page are above the window.
    fn scrolls_to(&self, y: i64) {
        self.doc.borrow_mut().laid.scrolled = y * UNITS;
    }
}

/// The archive's page as its HTML has it, and then live: `s` is live now.
fn the_archive_is_live(s: &Setup) {
    for part in [
        "role=\"list\"",
        "role=\"listitem\"",
        "aria-setsize=\"12000\" aria-posinset=\"1\"",
        "href=\"/archive/12000\"",
        "12000 in all. Not all of them are shown here.",
        "href=\"/archive/pages/1\"",
    ] {
        assert!(s.page.main.contains(part), "{part} in {}", s.page.main);
    }
    assert_eq!(s.rows().len(), FIRST_ROWS as usize);
    // The page leaves room for the others, and no longer says that they are missing.
    let d = s.doc.borrow();
    let list = d.node_id(d.element("orders"));
    let others = i64::from(ARCHIVED - FIRST_ROWS) * i64::from(ROW_HEIGHT);
    assert_eq!(d.laid.room[&list], others * UNITS);
    assert_eq!(d.laid.hidden.len(), 1);
    assert!(d.laid.looks > 0, "what shows is looked at");
}

/// The user scrolls the archive, whoever runs the page: `s` is live, and `looks` has the shell
/// look at what shows, until it has nothing to do.
async fn scroll_the_archive(s: &Setup) {
    the_archive_is_live(s);
    scroll_down(s).await;
}

/// The same of a page whatever its HTML was.
async fn scroll_down(s: &Setup) {
    let end = s.doc.borrow().element("end");
    // At the top the first rows are enough for a while.
    s.scrolls_to(300);
    assert!(s.shell.look().is_none());
    // Far down nothing is there: the page is asked once, and draws the rows of the place.
    // (The first rows are known to be higher than they were thought to be.)
    let higher = (0..FIRST_ROWS).filter(|r| Archived::at(*r).returned);
    let notice = s.notice().map_or(0, |_| NOTICE / UNITS);
    s.scrolls_to(notice + 100 + 6_000 * i64::from(ROW_HEIGHT) + 24 * higher.count() as i64);
    assert!(!s.rows().iter().any(|(row, _)| *row > FIRST_ROWS));
    let asked = s.shell.look().expect("the page is asked");
    assert!(s.shell.look().is_none(), "once");
    asked.await;
    let rows = s.rows();
    let (first, last) = (rows[0], rows[rows.len() - 1]);
    assert!(first.0 < 6_001 && last.0 > 6_020, "{first:?} to {last:?}");
    assert!(rows.iter().all(|(_, of)| *of == ARCHIVED));
    assert!(rows.len() < 120, "{} rows", rows.len());
    assert!(s.shell.look().is_none(), "it holds what is needed");
    // Rows above the window turned out higher than they were thought to be: what is at its top
    // is still there.
    assert_eq!(s.row_at(6_000), 0);
    // On a little: rows that stay are the same elements, and nothing moves.
    let kept = s.doc.borrow().element("row-5990");
    s.doc.borrow_mut().laid.scrolled += 900 * UNITS;
    let (row, before) = (6_030, s.row_at(6_030));
    work(s.shell.look()).await;
    assert_ne!(s.rows()[0], first);
    assert_eq!(s.row_at(row), before);
    assert_eq!(s.doc.borrow().element("row-5990"), kept);
    // What is below the list was never touched.
    assert_eq!(s.doc.borrow().element("end"), end);
    s.agrees();
}

#[test]
fn a_long_list_draws_the_rows_the_user_scrolls_to_in_a_guest() {
    run(async {
        let s = example(ARCHIVE).await;
        s.boot().await;
        assert_eq!(s.doc.borrow().changes(), [], "nothing was built or changed");
        scroll_the_archive(&s).await;
    });
}

#[test]
fn a_long_list_draws_the_rows_the_user_scrolls_to_from_its_server() {
    run(async {
        let tab = Tab::at(ARCHIVE, counting_page);
        let s = tab.live().await;
        scroll_the_archive(&s).await;
        let before = tab.link().exchange().len();

        // While an answer is on its way the user goes on: of the places passed only the last
        // is asked for next, and what the first answer brings moves nothing.
        let answer = tab.link().hold();
        s.scrolls_to(100_000);
        let asked = s.shell.look().expect("the page is asked");
        let asked = tokio::task::spawn_local(asked);
        until("it went up", || tab.link().exchange().len() == before + 1).await;
        for y in [200_000, 300_000, 400_000] {
            s.scrolls_to(y);
            assert!(s.shell.look().is_none(), "one request at a time");
        }
        // The row at the top of the window, in the room below the rows held, none of which was
        // measured yet; and how much of it is above the window.
        let last = s.rows().last().unwrap().0 - 1;
        let height = i64::from(ROW_HEIGHT) * UNITS;
        let below = -s.row_at(last) - s.height(last);
        let (row, above) = (last + 1 + (below / height) as u32, below % height);
        answer.send(()).unwrap();
        asked.await.unwrap();
        let sent = tab.link().exchange();
        assert_eq!(sent.len(), before + 2);
        let told = tab.link().told();
        assert!(
            matches!(&told[..], [Event::Viewport { rows, .. }]
                if (rows.first..=rows.last).contains(&row)),
            "{told:?}"
        );
        assert_eq!(s.row_at(row), -above);
        assert_eq!(s.row_at(row + 15), s.row_at(row) + s.heights(row..row + 15));
        s.agrees();
    });
}

#[test]
fn rows_that_come_while_the_browser_scrolls_leave_the_page_where_it_is() {
    run(async {
        let s = example(ARCHIVE).await;
        s.boot().await;
        // A key glides to the end of the page and back. Wherever it is, other rows come in the
        // place of all that were there, and it goes on from where it was.
        s.doc.borrow_mut().laid.scrolling = true;
        for y in [100_000, 300_000, 500_000, 200_000, 3_000] {
            let before = s.rows();
            s.scrolls_to(y);
            work(s.shell.look()).await;
            assert!(!s.rows().iter().any(|row| before.contains(row)));
            assert_eq!(s.doc.borrow().laid.scrolled, y * UNITS);
        }
        s.agrees();
    });
}

#[test]
fn the_dom_of_a_long_list_is_made_alike_whether_its_rows_come_as_templates_or_not() {
    run(async {
        let made = async |level| {
            let tab = Tab::at(ARCHIVE, counting_page);
            tab.link().level.set(level);
            let s = tab.live().await;
            scroll_the_archive(&s).await;
            (s.doc.borrow().calls.clone(), tab.link().brought.get())
        };
        let (plain, bytes) = made(template::LEVEL - 1).await;
        let (calls, fewer) = made(template::LEVEL).await;
        assert!(
            fewer < bytes,
            "the same rows came as {fewer} and {bytes} bytes"
        );
        let nodes = calls.iter().filter(|c| matches!(c, Call::Create(_)));
        assert!(nodes.count() > 240, "sixty rows and more were made");
        assert!(calls == plain, "by the same calls, one for one");
    });
}

#[test]
fn a_page_that_draws_its_first_frame_for_what_was_entered_before_scrolls_as_any_other() {
    run(async {
        let left = || handover(ARCHIVE, &[("name", "Ada")]);
        let scrolls = async |s: &Setup| {
            s.boot().await;
            assert!(matches!(s.shell.state(), ShellState::Running(_)));
            assert!(s.notice().unwrap().ends_with(": name: “Ada”."));
            let driver = s.shell.driver().unwrap();
            assert!(driver.tree().templates().len() > 0, "its rows are plain");
            let calls = driver.calls();
            scroll_down(s).await;
            // Each time new rows came, with nothing drawn again.
            assert_eq!(driver.calls(), calls + 2);
            assert_eq!(driver.banner(), None);
        };
        scrolls(&unframed(example(ARCHIVE).await, left())).await;
        let tab = Tab::at(ARCHIVE, counting_page);
        scrolls(&unframed(tab.load().await, left())).await;
        let sent = tab.link().exchange();
        assert_eq!(sent.len(), 2, "{sent:?}");
    });
}

#[test]
fn a_page_down_a_long_list_is_there_again_when_it_is_loaded_again() {
    run(async {
        // Far down, and where the rows in the page's HTML still reach.
        for (there, on) in [(100_010, 900), (0, 1_310)] {
            let mut tab = Tab::at(ARCHIVE, counting_page);
            let s = tab.live().await;
            s.scrolls_to(there);
            work(s.shell.look()).await;
            // Its server has it no more, which the user learns by scrolling on.
            tab.restart();
            s.doc.borrow_mut().laid.scrolled += on * UNITS;
            work(s.shell.look()).await;
            assert_eq!(s.shell.state(), ShellState::Reloading);
            let mut held = s.rows().into_iter().map(|(row, _)| row - 1);
            let row = held.find(|row| s.row_at(*row) > 0).expect("one that shows");
            let kept = tab.platform.kept.borrow().clone();

            for touched in [false, true] {
                tab.platform.kept.borrow_mut().clone_from(&kept);
                let again = tab.load().await;
                again.doc.borrow_mut().laid.touched = touched;
                again.boot().await;
                work(again.shell.look()).await;
                assert_eq!(again.notice().as_deref(), Some(STARTED_AGAIN));
                if touched {
                    assert_eq!(
                        again.doc.borrow().laid.scrolled,
                        0,
                        "the user went on in it"
                    );
                } else {
                    assert_eq!(again.row_at(row), s.row_at(row), "row {row}");
                }
                again.agrees();
            }
        }
    });
}

// ---- text, links and images -----------------------------------------------------------------

const ABOUT: &str = "/orders/1/about";

#[test]
fn a_page_of_text_links_and_an_image_is_the_same_elements_in_the_html_the_dom_and_the_tree() {
    run(async {
        let s = example(ABOUT).await;
        for part in [
            "<h1 ",
            "<p ",
            "<strong ",
            ">Keep the box</strong>",
            ">free of charge</em>",
            ">RW-0001</code>",
            "href=\"/handbook\"",
            "href=\"https://carrier.example/\"",
            "<img ",
            "width=\"240\" height=\"150\"",
            "alt=\"A cardboard parcel, taped along its middle\"",
            "href=\"/orders/1/delivery\"",
        ] {
            assert!(s.page.main.contains(part), "{part} in {}", s.page.main);
        }
        let attached = s.doc.borrow().attached();
        s.shell.boot(s.page.boot.as_deref(), ABOUT).unwrap().await;
        assert!(
            matches!(
                s.shell.state(),
                ShellState::Running(Running {
                    takeover: Takeover::Matched { .. },
                    ..
                })
            ),
            "{:?}",
            s.shell.state()
        );
        assert_eq!(s.doc.borrow().changes(), [], "nothing was built or changed");
        assert_eq!(s.doc.borrow().attached(), attached);
        assert_eq!(s.doc.borrow().html(), s.page.main);
        let tree = s.shell.driver().unwrap().tree();
        assert_eq!(s.page.main.trim(), html::tree(&tree));
        // Built from nothing, the DOM is the same elements.
        let empty = Rc::new(RefCell::new(Doc::parse("")));
        let mut fresh = Tree::new();
        let applied = fresh
            .apply_snapshot(&tree.snapshot(), &Limits::DEFAULT)
            .unwrap();
        rweb_wasm_shell::dom::replay(&mut Recorded(empty.clone()), &fresh, &applied, true);
        assert_eq!(empty.borrow().html(), s.page.main.trim());
        drop(tree);

        // A click on the box around a link changes one text in place.
        work(s.shell.click(s.id("note"))).await;
        let changes = s.doc.borrow().changes();
        assert!(
            matches!(changes.as_slice(), [Call::SetText(_, t)] if t == "Opened 1 times."),
            "{changes:?}"
        );
        assert_eq!(s.doc.borrow().attached(), attached);
        // A checkbox shows more text, between nodes that stay.
        work(s.act(Action::Toggle(s.id("details")))).await;
        let now = s.doc.borrow().attached();
        assert!(attached.iter().all(|n| now.contains(n)), "the same nodes");
        assert!(now.len() > attached.len());
        s.agrees();
    });
}

/// The page about an order links to its delivery form, a page of the example's other module: the
/// browser loads that page, which starts its own module and calls the server as a page of it.
#[test]
fn the_page_a_link_leads_to_starts_the_module_that_has_it() {
    run(async {
        let modules = example_modules()
            .map(|module| rweb_protocol::http::guest_path(&ModuleHash::of(&module).0));
        let about = example(ABOUT).await;
        assert_eq!(about.module(), modules[0]);
        about.boot().await;
        assert!(about.page.main.contains(&format!("href=\"{FORM}\"")));
        let form = example(FORM).await;
        assert_eq!(form.module(), modules[1]);
        form.boot().await;
        work(form.shell.click(form.id("save"))).await;
        assert_eq!(form.platform.calls_to(SAVE), 1);
        assert_eq!(form.platform.reloads.get(), 0, "its call is not stale");
        assert_eq!(
            form.outcome(),
            "Say who receives the order. Choose a delivery window."
        );
    });
}

#[test]
fn a_change_of_text_links_and_images_is_made_on_the_same_nodes() {
    let doc = Rc::new(RefCell::new(Doc::parse("")));
    let mut tree = Tree::new();
    let mut mount = Recorded(doc.clone());
    let mut apply = |snapshot: bool, ops: &str| {
        let bytes = rweb_view::encode(&rweb_view::parse_ops(ops).unwrap());
        let applied = if snapshot {
            tree.apply_snapshot(&bytes, &Limits::DEFAULT)
        } else {
            tree.apply_patch(&bytes, &Limits::DEFAULT)
        }
        .unwrap_or_else(|e| panic!("{ops}: {e}"));
        let before = doc.borrow().calls.len();
        rweb_wasm_shell::dom::replay(&mut mount, &tree, &applied, snapshot);
        let d = doc.borrow();
        assert_eq!(d.normal(), Doc::parse(&html::tree(&tree)).normal(), "{ops}");
        d.calls[before..].to_vec()
    };
    apply(
        true,
        "create 1 box
root 1
create 2 heading fallback=box
set 2 key=\"title\" heading_level=1
create 3 text
text 3 \"Orders\"
insert 2 0 3
create 4 link fallback=text
set 4 key=\"all\" href=\"/orders\"
text 4 \"all\"
insert 2 1 4
insert 1 0 2
create 5 image fallback=text
set 5 key=\"dot\" src=\"/dot.png\" image_width=4 image_height=3
text 5 \"a dot\"
insert 1 1 5",
    );
    let (title, words, link, dot) = {
        let d = doc.borrow();
        let title = d.element("title");
        (
            title,
            d.nodes[title].children[0],
            d.element("all"),
            d.element("dot"),
        )
    };
    // A link's place and words, and an image's text: attributes and a text, nothing built.
    assert_eq!(
        apply(
            false,
            "set 4 href=\"/orders?page=2\"\ntext 4 \"more\"\ntext 5 \"\""
        ),
        [
            Call::SetAttribute(4, "href"),
            Call::SetAttribute(5, "alt"),
            Call::SetText(4, "more".to_owned()),
        ]
    );
    assert_eq!(doc.borrow().attr(dot, "alt"), Some(""));
    // A heading of another level is another element, around the same children, in its place.
    let calls = apply(false, "set 2 heading_level=3\ntext 3 \"Your orders\"");
    assert_eq!(
        calls
            .iter()
            .filter(|c| matches!(c, Call::Create(_)))
            .count(),
        1
    );
    let d = doc.borrow();
    let now = d.element("title");
    assert_ne!(now, title);
    assert_eq!(d.tag(now), "h3");
    assert_eq!(d.nodes[now].children, [words, link]);
    assert_eq!(d.nodes[d.nodes[now].parent.unwrap()].children, [now, dot]);
}

/// Applies the batch `ops` to `tree`, whose DOM is `doc`, and replays it there: the calls it took.
/// The DOM is then what the tree is written as in HTML.
fn replayed(doc: &Rc<RefCell<Doc>>, tree: &mut Tree, snapshot: bool, ops: &str) -> Vec<Call> {
    let bytes = rweb_view::encode(&rweb_view::parse_ops(ops).unwrap());
    let applied = if snapshot {
        tree.apply_snapshot(&bytes, &Limits::DEFAULT)
    } else {
        tree.apply_patch(&bytes, &Limits::DEFAULT)
    }
    .unwrap_or_else(|e| panic!("{ops}: {e}"));
    let before = doc.borrow().calls.len();
    rweb_wasm_shell::dom::replay(&mut Recorded(doc.clone()), tree, &applied, snapshot);
    let d = doc.borrow();
    assert_eq!(d.normal(), Doc::parse(&html::tree(tree)).normal(), "{ops}");
    d.calls[before..].to_vec()
}

const TEXT: &str = "create 1 article
root 1
create 2 item_list
set 2 key=\"list\"
create 3 item
set 3 key=\"item\"
create 4 paragraph
create 5 struck
text 5 \"old\"
insert 4 0 5
insert 3 0 4
insert 2 0 3
insert 1 0 2
create 6 code_block
set 6 key=\"code\" language=\"rust\"
text 6 \"\\nfn a() {}\"
insert 1 1 6
create 7 table
set 7 key=\"table\"
create 8 table_row
set 8 key=\"row\"
create 9 table_cell
set 9 key=\"cell\"
insert 8 0 9
insert 7 0 8
insert 1 2 7
create 10 figure
set 10 key=\"figure\"
create 11 picture
set 11 src=\"/a.png\"
text 11 \"a\"
insert 10 0 11
create 12 paragraph
set 12 key=\"caption\"
create 13 text
text 13 \"A caption\"
insert 12 0 13
insert 10 1 12
insert 1 3 10
create 14 rule
insert 1 4 14";

#[test]
fn the_blocks_of_a_text_are_the_platform_s_elements_and_change_in_place() {
    // Built by the shell, and taken over from the server's HTML.
    for adopted in [false, true] {
        let mut tree = Tree::new();
        let doc = Rc::new(RefCell::new(Doc::parse("")));
        if adopted {
            let bytes = rweb_view::encode(&rweb_view::parse_ops(TEXT).unwrap());
            tree.apply_snapshot(&bytes, &Limits::DEFAULT).unwrap();
            *doc.borrow_mut() = Doc::parse(&html::tree(&tree));
            assert!(Recorded(doc.clone()).adopt(&tree));
        } else {
            replayed(&doc, &mut tree, true, TEXT);
        }
        let key = |k: &str| doc.borrow().element(k);
        let tag = |k: &str| doc.borrow().tag(key(k)).to_owned();
        assert_eq!(tag("list"), "ul");
        assert_eq!(tag("caption"), "figcaption");
        assert_eq!(doc.borrow().text(key("code")), "\nfn a() {}");
        let (item, code, row, table) = (key("item"), key("code"), key("row"), key("table"));

        // What its code is in, and the code: its inner element's.
        let calls = replayed(
            &doc,
            &mut tree,
            false,
            "set 6 language=\"toml\"\ntext 6 \"a = 1\"",
        );
        assert_eq!(
            calls,
            [
                Call::SetAttribute(6, "class"),
                Call::SetInner(6),
                Call::SetText(6, "a = 1".to_owned())
            ]
        );
        assert_eq!(key("code"), code);
        // A list that is numbered is another element, around the same items; where its numbers
        // start is only an attribute.
        replayed(&doc, &mut tree, false, "set 2 list_start=4");
        let list = key("list");
        assert_eq!((tag("list").as_str(), key("item")), ("ol", item));
        replayed(&doc, &mut tree, false, "set 2 list_start=9");
        assert_eq!(key("list"), list);
        // A row that heads its table has other cells, and it is the same row.
        replayed(&doc, &mut tree, false, "set 8 header_row=true");
        assert_eq!((tag("cell").as_str(), key("row")), ("th", row));
        replayed(&doc, &mut tree, false, "clear 8 header_row");
        assert_eq!(tag("cell"), "td");
        // Rows go where rows are.
        replayed(&doc, &mut tree, false, "create 15 table_row\ninsert 7 1 15");
        let rows = doc.borrow().nodes[row].parent.unwrap();
        assert_eq!(doc.borrow().tag(rows), "tbody");
        assert_eq!(doc.borrow().nodes[rows].children.len(), 2);
        assert_eq!(doc.borrow().nodes[table].children, [rows]);
        // A caption that leaves its figure is a paragraph; one that moves among paragraphs stays.
        replayed(&doc, &mut tree, false, "insert 1 0 12");
        assert_eq!(tag("caption"), "p");
        let caption = key("caption");
        replayed(&doc, &mut tree, false, "insert 1 2 12");
        assert_eq!(key("caption"), caption);
    }
}

#[test]
fn a_text_is_taken_over_only_with_the_elements_that_hold_its_blocks() {
    let mut tree = Tree::new();
    let bytes = rweb_view::encode(&rweb_view::parse_ops(TEXT).unwrap());
    tree.apply_snapshot(&bytes, &Limits::DEFAULT).unwrap();
    let html = html::tree(&tree);
    let as_written = Rc::new(RefCell::new(Doc::parse(&html)));
    assert!(Recorded(as_written).adopt(&tree), "{html}");
    for (from, to) in [
        ("<tbody>", ""),
        ("<code class=\"language-rust\">", ""),
        ("<tbody>", "<tbody data-rweb-node=\"99\">"),
        ("<tbody>", "<p></p><tbody>"),
    ] {
        let end = format!("</{}>", from[1..].split([' ', '>']).next().unwrap());
        let changed = html.replacen(from, to, 1);
        let changed = if to.is_empty() {
            changed.replacen(&end, "", 1)
        } else {
            changed
        };
        assert_ne!(changed, html);
        let doc = Rc::new(RefCell::new(Doc::parse(&changed)));
        assert!(!Recorded(doc).adopt(&tree), "{changed}");
    }
}

/// Runs what the shell handed out, if it did.
async fn work(w: Option<LocalFuture<()>>) {
    if let Some(w) = w {
        w.await;
    }
}

#[test]
fn a_form_page_is_the_platform_s_form_in_the_html_the_dom_and_the_tree() {
    run(async {
        let s = example(FORM).await;
        for part in [
            "<form ",
            "method=\"dialog\"",
            "<input ",
            "type=\"text\"",
            "<textarea ",
            "type=\"checkbox\"",
            "type=\"radio\"",
            "<button ",
            "type=\"submit\"",
        ] {
            assert!(s.page.main.contains(part), "{part} in {}", s.page.main);
        }
        assert!(!s.page.main.contains("action="), "{}", s.page.main);
        let attached = s.doc.borrow().attached();
        s.shell.boot(s.page.boot.as_deref(), FORM).unwrap().await;
        assert!(
            matches!(
                s.shell.state(),
                ShellState::Running(Running {
                    takeover: Takeover::Matched { .. },
                    ..
                })
            ),
            "{:?}",
            s.shell.state()
        );
        {
            let d = s.doc.borrow();
            // Nothing was built or changed, but for the empty text HTML cannot carry.
            let outcome = d.node_id(d.element("outcome"));
            match d.changes().as_slice() {
                [Call::Create(t), Call::Insert(parent, 0, child)] => {
                    assert_eq!((*parent, child), (outcome.get(), t));
                }
                other => panic!("{other:?}"),
            }
            let now = d.attached();
            assert!(attached.iter().all(|n| now.contains(n)), "the same nodes");
            assert_eq!(now.len(), attached.len() + 1);
            assert_eq!(d.html(), s.page.main);
        }
        assert_eq!(
            s.page.main.trim(),
            html::tree(&s.shell.driver().unwrap().tree()),
            "the server's HTML is the guest's tree"
        );
        let attached = s.doc.borrow().attached();
        // Built from nothing, the DOM is the same elements.
        let tree = s.shell.driver().unwrap().tree();
        let empty = Rc::new(RefCell::new(Doc::parse("")));
        let mut fresh = Tree::new();
        let applied = fresh
            .apply_snapshot(&tree.snapshot(), &Limits::DEFAULT)
            .unwrap();
        rweb_wasm_shell::dom::replay(&mut Recorded(empty.clone()), &fresh, &applied, true);
        assert_eq!(empty.borrow().html(), s.page.main.trim());
        // A change of a list's value reaches its options, in place.
        let window = s.id("window");
        work(s.act(Action::Choose {
            node: window,
            value: "evening".to_owned(),
        }))
        .await;
        assert_eq!(s.doc.borrow().attached(), attached);
        assert!(s.doc.borrow().html().contains(" checked"));
        s.agrees();
    });
}

#[test]
fn what_the_user_did_before_the_guest_ran_is_kept_and_reported_once() {
    run(async {
        let s = example(FORM).await;
        // Before the shell starts, the elements hold it.
        let recipient = s.doc.borrow_mut().type_into("recipient", "Ada");
        s.doc.borrow_mut().type_into("note", "ring twice");
        s.doc.borrow_mut().focus = Some(recipient);
        let boot = s.shell.boot(s.page.boot.as_deref(), FORM).unwrap();
        assert_eq!(
            s.shell.shown(recipient),
            Some(ControlValue::Text("Ada".to_owned()))
        );
        // Before the guest runs, the shell does.
        assert!(s.types("recipient", "Ada L").is_none(), "it waits");
        let gift = s.id("gift");
        assert!(s.act(Action::Toggle(gift)).is_none(), "it waits");
        boot.await;
        assert_eq!(
            s.value("recipient"),
            "Ada L",
            "the guest's frame wrote nothing over it"
        );
        assert_eq!(s.value("note"), "ring twice");
        let driver = s.shell.driver().unwrap();
        assert_eq!(
            driver.shown(recipient),
            Some(ControlValue::Text("Ada L".to_owned()))
        );
        assert_eq!(driver.edits(recipient), Some(2));
        // The guest heard of the recipient and the checkbox, not of the note (its form's
        // submit carries it), in one call after its start.
        assert_eq!(s.written("recipient"), "Ada L");
        assert_eq!(driver.shown(gift), Some(ControlValue::Checked(true)));
        let tree = driver.tree();
        assert_eq!(tree.get(gift).unwrap().props().checked(), Some(true));
        assert_eq!(s.written("note"), "");
        assert_eq!(driver.calls(), 2);
        // Once: leaving the field tells the guest nothing it does not know.
        work(s.act(Action::Blur)).await;
        assert_eq!(driver.calls(), 2);
        assert!(!driver.has_work());
    });
}

#[test]
fn a_submit_before_the_guest_runs_waits_and_carries_what_is_typed_by_then() {
    run(async {
        let s = example(FORM).await;
        let boot = s.shell.boot(s.page.boot.as_deref(), FORM).unwrap();
        s.types("recipient", "Ada");
        // Enter is a click on the form's button.
        assert!(s.act(Action::Enter(s.id("recipient"))).is_none());
        match s.shell.state() {
            ShellState::Waiting(w) => assert_eq!(w.clicks, [s.id("save")]),
            other => panic!("{other:?}"),
        }
        boot.await;
        assert_eq!(s.platform.calls_to(SAVE), 1);
        let d = s.doc.borrow();
        assert_eq!(d.text(d.element("outcome")), "Choose a delivery window.");
    });
}

#[test]
fn typing_while_the_server_s_answer_is_held_loses_nothing_and_the_button_is_busy() {
    run(async {
        let s = example(FORM).await;
        s.shell.boot(s.page.boot.as_deref(), FORM).unwrap().await;
        let (recipient, save) = (s.id("recipient"), s.id("save"));
        work(s.act(Action::Focus(recipient))).await;
        work(s.types("recipient", "A")).await;
        let answer = s.platform.hold(SAVE);
        let drive = s.act(Action::Enter(recipient)).expect("the guest runs");
        let drive = tokio::task::spawn_local(drive);
        // Until the guest asked the server, and drew that it did.
        while s.platform.calls_to(SAVE) == 0 {
            assert!(
                !drive.is_finished(),
                "it asked nothing: {:?}",
                s.shell.state()
            );
            tokio::task::yield_now().await;
        }
        let busy = |s: &Setup| {
            let d = s.doc.borrow();
            let b = d.element("save");
            (
                d.attr(b, "disabled").is_some(),
                d.attr(b, "aria-busy").is_some(),
            )
        };
        assert_eq!(busy(&s), (true, true));
        s.agrees();
        // A pending button does not submit, by a click or by Enter.
        assert!(s.shell.click(save).is_none());
        assert!(s.act(Action::Enter(recipient)).is_none());
        // The user goes on typing while the answer is held.
        let mut text = "A".to_owned();
        for c in "da Lovelace".chars() {
            text.push(c);
            s.types("recipient", &text);
            assert_eq!(s.value("recipient"), text);
        }
        answer.send(()).unwrap();
        drive.await.unwrap();
        assert_eq!(s.platform.calls_to(SAVE), 1);
        assert_eq!(busy(&s), (false, false));
        {
            let d = s.doc.borrow();
            assert_eq!(d.text(d.element("outcome")), "Choose a delivery window.");
        }
        assert_eq!(s.value("recipient"), "Ada Lovelace");
        assert_eq!(
            s.shell.shown(recipient),
            Some(ControlValue::Text("Ada Lovelace".to_owned()))
        );
        // Leaving the field reports all of it, and the page's answer is the same text.
        work(s.act(Action::Blur)).await;
        assert_eq!(s.written("recipient"), "Ada Lovelace");
        assert_eq!(s.value("recipient"), "Ada Lovelace");
        s.agrees();
    });
}

/// What a page that lists what it hears of its form keeps.
#[derive(Default)]
struct Heard {
    log: Vec<String>,
    name: String,
}

/// A form of an input that reports each edit, a text that goes with a submit and a button that
/// submits, and beside them a button that does not. It says what it heard, in order: of a text,
/// its first two characters and how long it is.
fn listening_page(_: &PageArgs, window: &mut Window, cx: &mut App) -> Result<Div, PageError> {
    let state = window.use_keyed_state("heard", cx, |_, _| Heard::default());
    let s = state.read(cx);
    let (on_name, on_submit, on_click) = (state.clone(), state.clone(), state.clone());
    Ok(form()
        .id("form")
        .on_submit(move |e, _, cx| {
            let note = e.text("note").unwrap_or_default();
            let heard = format!("submit {} of {}", &note[..2], note.len());
            on_submit.update(cx, |s, cx| {
                s.log.push(heard);
                cx.notify();
            });
        })
        .child(
            text_input(s.name.clone())
                .id("name")
                .name("name")
                .report(rweb::prelude::Report::Edit)
                .on_input(move |e, _, cx| {
                    let name = e.value.clone();
                    on_name.update(cx, |s, cx| {
                        s.log.push(format!("name {name}"));
                        s.name = name;
                        cx.notify();
                    });
                }),
        )
        .child(text_area(String::new()).id("note").name("note"))
        .child(button().id("send").submit().child("Send"))
        .child(div().id("add").child("Add").on_click(move |_, _, cx| {
            on_click.update(cx, |s, cx| {
                s.log.push("click".to_owned());
                cx.notify();
            });
        }))
        .child(div().id("log").child(s.log.join("; "))))
}

impl Setup {
    fn heard(&self) -> String {
        let d = self.doc.borrow();
        d.text(d.element("log"))
    }
}

#[test]
fn typing_while_such_a_page_s_answer_is_held_goes_up_once_in_its_first_report_s_place() {
    run(async {
        let tab = Tab::at(PATH, listening_page);
        let s = tab.live().await;
        let answer = tab.link().hold();
        let work = s.shell.click(s.id("add")).expect("the page runs");
        let work = tokio::task::spawn_local(work);
        until("the click went up", || tab.link().exchange().len() == 1).await;
        for text in ["A", "Ad", "Ada"] {
            assert!(s.types("name", text).is_none(), "one request at a time");
        }
        assert!(s.shell.click(s.id("add")).is_none());
        assert!(s.types("name", "Ada L").is_none());
        assert_eq!(tab.link().exchange(), [one("1", 1)]);
        answer.send(()).unwrap();
        work.await.unwrap();
        // Four edits are one report of the newest, and the click after the first comes after it.
        assert_eq!(tab.link().exchange(), [one("1", 1), one("2", 2)]);
        assert_eq!(s.heard(), "click; name Ada L; click");
        assert_eq!(s.value("name"), "Ada L");
        assert_eq!(s.shell.driver().unwrap().edits(s.id("name")), Some(4));
        s.agrees();
    });
}

#[test]
fn no_request_of_such_a_page_is_larger_than_its_server_takes_and_the_rest_goes_next() {
    run(async {
        let tab = Tab::at(PATH, listening_page);
        let s = tab.live().await;
        let answer = tab.link().hold();
        let work = s.shell.click(s.id("add")).expect("the page runs");
        let work = tokio::task::spawn_local(work);
        until("the click went up", || tab.link().exchange().len() == 1).await;
        // While that is answered: submits that together are larger than a request may be.
        let full = Limits::DEFAULT.max_input_bytes;
        let most = Limits::DEFAULT.max_events_bytes();
        let count = most / full + 2;
        for i in 0..count {
            let note = format!("{i:02}{}", "x".repeat(full - 2));
            assert!(s.types("note", &note).is_none());
            assert!(s.shell.click(s.id("send")).is_none(), "it waits");
        }
        answer.send(()).unwrap();
        work.await.unwrap();
        let sent = tab.link().posts(false);
        assert!(sent.iter().all(|r| r.body.len() <= most));
        let numbers: Vec<_> = sent.iter().map(|r| r.header(HEADER_SEQ).unwrap()).collect();
        assert_eq!(numbers, ["1", "2", "3"]);
        let every: Vec<_> = (0..count)
            .map(|i| format!("; submit {i:02} of {full}"))
            .collect();
        assert_eq!(s.heard(), format!("click{}", every.concat()));
        assert_eq!(s.notice(), None);
    });
}

#[test]
fn a_form_its_server_runs_keeps_what_is_typed_while_its_answer_is_held_and_saves() {
    run(async {
        let tab = Tab::at(FORM, counting_page);
        let s = tab.live().await;
        let recipient = s.id("recipient");
        work(s.act(Action::Focus(recipient))).await;
        work(s.types("recipient", "Ada")).await;
        assert_eq!(
            tab.link().exchange(),
            [],
            "it reports when the user is done"
        );
        let answer = tab.link().hold();
        let submit = s.act(Action::Enter(recipient)).expect("the page runs");
        let submit = tokio::task::spawn_local(submit);
        until("the submit went up", || tab.link().exchange().len() == 1).await;
        // The server has answered that the form lacks a window; the user goes on typing.
        let mut text = "Ada".to_owned();
        for c in " Lovelace".chars() {
            text.push(c);
            assert!(s.types("recipient", &text).is_none());
            assert_eq!(s.value("recipient"), text);
        }
        answer.send(()).unwrap();
        submit.await.unwrap();
        let outcome = |s: &Setup| {
            let d = s.doc.borrow();
            d.text(d.element("outcome"))
        };
        assert_eq!(outcome(&s), "Choose a delivery window.");
        assert_eq!(s.value("recipient"), "Ada Lovelace");
        assert_eq!(tab.link().exchange().len(), 1, "submitted once");
        // Filled in, it saves what the user sees.
        work(s.act(Action::Blur)).await;
        assert_eq!(s.written("recipient"), "Ada Lovelace");
        work(s.act(Action::Choose {
            node: s.id("window"),
            value: "evening".to_owned(),
        }))
        .await;
        s.clicks("save").await;
        assert_eq!(outcome(&s), "Saved.");
        assert_eq!(s.value("recipient"), "Ada Lovelace");
        assert_eq!(
            s.platform.calls_to(SAVE),
            0,
            "its server calls it, not the shell"
        );
        assert_eq!(s.notice(), None);
        s.agrees();
    });
}

impl Tab {
    /// Loads the page and makes it live, after the user filled in its form on the way: `early` is
    /// what they typed as the recipient before the shell was in.
    async fn live_after(&self, early: Option<&str>) -> Setup {
        let s = self.load().await;
        if let Some(text) = early {
            s.doc.borrow_mut().type_into("recipient", text);
        }
        s.boot().await;
        let state = s.shell.state();
        assert!(matches!(state, ShellState::Running(_)), "{state:?}");
        s
    }

    fn kept(&self) -> bool {
        self.platform.kept.borrow().is_some()
    }
}

impl Setup {
    /// The user fills in the delivery form.
    async fn fills_in(&self) {
        work(self.types("recipient", "Ada")).await;
        work(self.act(Action::Choose {
            node: self.id("window"),
            value: "evening".to_owned(),
        }))
        .await;
        work(self.act(Action::Toggle(self.id("gift")))).await;
        work(self.types("note", "Ring twice.\nThanks.")).await;
    }

    /// Every element of the form shows what was filled in.
    fn is_filled_in(&self) {
        assert_eq!(self.value("recipient"), "Ada");
        assert_eq!(self.value("note"), "Ring twice.\nThanks.");
        let live = |key, kind| Recorded(self.doc.clone()).value(self.id(key), kind);
        let chosen = ControlValue::Chosen(Some("evening".to_owned()));
        assert_eq!(live("window", ControlKind::RadioGroup), Some(chosen));
        let on = Some(ControlValue::Checked(true));
        assert_eq!(live("gift", ControlKind::Checkbox), on);
    }

    fn outcome(&self) -> String {
        let d = self.doc.borrow();
        d.text(d.element("outcome"))
    }
}

#[test]
fn a_form_started_again_keeps_what_was_entered_in_it() {
    run(async {
        let mut tab = Tab::at(FORM, counting_page);
        let s = tab.live().await;
        s.fills_in().await;
        assert!(!tab.kept(), "nothing is written before it has to be");
        tab.restart();
        s.clicks("save").await;
        assert_eq!(s.shell.state(), ShellState::Reloading);
        assert!(tab.kept());
        // The page that comes is a new document, whose form is empty.
        let again = tab.load().await;
        assert_eq!(again.value("recipient"), "");
        let boot = again.boot();
        assert!(!tab.kept(), "it is taken away at once");
        again.is_filled_in();
        boot.await;
        again.is_filled_in();
        assert_eq!(again.notice().as_deref(), Some(STARTED_AGAIN));
        assert_eq!(again.outcome(), "", "no click is sent again");
        // Its server knows what is in it.
        again.clicks("save").await;
        assert_eq!(again.outcome(), "Saved.");
        assert_eq!(again.notice().as_deref(), Some(STARTED_AGAIN));
        again.is_filled_in();
        again.agrees();
        // The one time of that navigation is used; what was entered stays on the screen.
        tab.restart();
        again.clicks("save").await;
        assert_eq!(again.notice().as_deref(), Some(NOT_LIVE));
        assert_eq!(s.platform.reloads.get(), 1);
        again.is_filled_in();
        // A load by the user finds nothing of it.
        assert!(!tab.kept());
        let later = tab.live().await;
        assert_eq!(
            (later.value("recipient").as_str(), later.notice()),
            ("", None)
        );
    });
}

#[test]
fn what_the_user_did_in_the_page_started_again_is_newer_than_what_they_had_entered() {
    run(async {
        // What they typed before the shell was in, what the form shows then, and what is said.
        let lost = format!(
            "{STARTED_AGAIN} It has no place for something you had entered: recipient: “Ada”."
        );
        for (early, shown, said) in [
            (None, "Ada", STARTED_AGAIN),
            // As a browser that fills a form in again by itself.
            (Some("Ada"), "Ada", STARTED_AGAIN),
            (Some("Grace"), "Grace", lost.as_str()),
        ] {
            let mut tab = Tab::at(FORM, counting_page);
            let s = tab.live().await;
            work(s.types("recipient", "Ada")).await;
            tab.restart();
            s.clicks("save").await;
            let again = tab.live_after(early).await;
            assert_eq!(again.value("recipient"), shown);
            assert_eq!(again.notice().as_deref(), Some(said));
            work(again.act(Action::Blur)).await;
            again.clicks("save").await;
            assert_eq!(again.written("recipient"), shown);
        }
    });
}

#[test]
fn a_form_left_and_shown_again_keeps_what_the_browser_kept() {
    run(async {
        let tab = Tab::at(FORM, counting_page);
        let s = tab.live().await;
        s.fills_in().await;
        s.shell.hide();
        assert!(!tab.kept(), "a page that is left writes nothing");
        // Another page of the tab in between finds nothing.
        assert_eq!(tab.live().await.value("recipient"), "");
        s.shell.show_again();
        assert_eq!(s.shell.state(), ShellState::Reloading);
        assert_eq!(s.platform.reloads.get(), 1);
        let again = tab.live().await;
        again.is_filled_in();
        assert_eq!(again.notice(), None, "nothing is lost, so nothing is said");
        again.clicks("save").await;
        assert_eq!(again.outcome(), "Saved.");
        assert!(!tab.kept());

        // Left before it was live, and with a text an input method still held.
        let s = tab.load().await;
        let stream = tab.link().hold();
        let boot = tokio::task::spawn_local(s.boot());
        s.act(Action::Focus(s.id("recipient")));
        s.act(Action::Compose {
            node: s.id("recipient"),
            active: true,
        });
        s.types("recipient", "愛");
        s.shell.hide();
        stream.send(()).unwrap();
        boot.await.unwrap();
        s.shell.show_again();
        assert_eq!(tab.live().await.value("recipient"), "愛");

        // With nothing entered, nothing is written.
        let s = tab.live().await;
        s.shell.hide();
        s.shell.show_again();
        assert_eq!(s.shell.state(), ShellState::Reloading);
        assert!(!tab.kept());
    });
}

#[test]
fn a_page_shown_again_while_it_was_being_loaded_again_is_loaded_again_then() {
    run(async {
        let tab = Tab::at(FORM, counting_page);
        let s = tab.live().await;
        s.fills_in().await;
        s.shell.hide();
        s.shell.show_again();
        // The user goes elsewhere before the load is there, and comes back to this document.
        s.shell.hide();
        tab.live().await;
        s.shell.show_again();
        assert_eq!(s.shell.state(), ShellState::Reloading);
        assert_eq!(s.platform.reloads.get(), 2);
        tab.live().await.is_filled_in();
    });
}

/// A page with a form of text inputs with these names, and a box to click, which does nothing.
fn fields(names: &[&'static str]) -> Div {
    let mut form = form().id("card");
    for name in names {
        form = form.child(text_input("").id(*name).name(*name));
    }
    let poke = div().id("poke").child("Poke").on_click(|_, _, _| {});
    v_flex().id("root").child(form).child(poke)
}

fn two_fields(_: &PageArgs, _: &mut Window, _: &mut App) -> Result<Div, PageError> {
    Ok(fields(&["note", "name"]))
}

/// [`two_fields`] in the version of the site that comes with the restart.
fn one_field(_: &PageArgs, _: &mut Window, _: &mut App) -> Result<Div, PageError> {
    Ok(fields(&["name"]))
}

#[test]
fn what_has_no_place_in_the_page_that_is_loaded_again_is_said() {
    run(async {
        for gone in [true, false] {
            let mut tab = Tab::at(PATH, two_fields);
            let s = tab.live().await;
            work(s.types("note", "Ring twice")).await;
            work(s.types("name", "Ada")).await;
            if !gone {
                s.shell.hide();
            }
            tab.draw = one_field;
            tab.restart();
            if gone {
                s.clicks("poke").await;
            } else {
                s.shell.show_again();
            }
            assert_eq!(s.shell.state(), ShellState::Reloading);
            let again = tab.live().await;
            assert_eq!(again.value("name"), "Ada");
            let what = if gone {
                STARTED_AGAIN
            } else {
                "This page was loaded again."
            };
            let said = format!(
                "{what} It has no place for something you had entered: note: “Ring twice”."
            );
            assert_eq!(again.notice().as_deref(), Some(said.as_str()));
            // It is not hidden by what comes later: here, the end of the page.
            tab.link().next_is(Fate::Lost);
            tab.link().next_is(Fate::Lost);
            again.clicks("poke").await;
            let notice = again.notice().unwrap();
            assert!(notice.starts_with("This page stopped: "), "{notice}");
            assert!(notice.ends_with(&said), "{notice}");
        }
    });
}

#[test]
fn a_page_that_cannot_keep_what_was_entered_stays_with_it_and_says_so() {
    run(async {
        // Left and shown again.
        let mut tab = Tab::at(FORM, counting_page);
        let s = tab.live().await;
        s.fills_in().await;
        s.shell.hide();
        tab.platform.keeps_nothing.set(true);
        s.shell.show_again();
        assert_eq!(s.shell.state(), ShellState::Unkept);
        assert_eq!(s.notice().as_deref(), Some(UNKEPT));
        s.is_filled_in();
        assert!(s.shell.click(s.id("save")).is_none(), "nothing runs it");
        // Its server lost it.
        let s = tab.live().await;
        s.fills_in().await;
        tab.restart();
        s.clicks("save").await;
        assert_eq!(stopped(&s).reason, StopReason::ServerGone);
        let said = not_started_again("this browser cannot keep what you entered");
        assert_eq!(s.notice(), Some(said));
        s.is_filled_in();
        assert_eq!(s.platform.reloads.get(), 0);
        // With nothing entered there is nothing to keep.
        let s = tab.live().await;
        s.shell.hide();
        s.shell.show_again();
        assert_eq!(s.shell.state(), ShellState::Reloading);
        assert_eq!(s.platform.reloads.get(), 1);
    });
}

#[test]
fn a_guest_s_page_loaded_again_for_a_stale_answer_keeps_what_was_entered() {
    run(async {
        let s = example(FORM).await;
        let boot = with_other_schemas(&s.page);
        let load = || {
            let doc = Rc::new(RefCell::new(Doc::parse(&s.page.main)));
            let shell = Shell::new(Box::new(Recorded(doc.clone())), s.platform.clone());
            Setup {
                page: Page {
                    path: s.page.path.clone(),
                    main: s.page.main.clone(),
                    boot: Some(boot.clone()),
                },
                doc,
                platform: s.platform.clone(),
                shell,
            }
        };
        let first = load();
        first.boot().await;
        first.fills_in().await;
        first.clicks("save").await;
        assert_eq!(first.shell.state(), ShellState::Reloading);
        assert_eq!(s.platform.reloads.get(), 1);
        let again = load();
        again.boot().await;
        again.is_filled_in();
        assert_eq!(again.notice(), None);
        // Still stale: it stays, with what was entered, and nothing is kept any more.
        again.clicks("save").await;
        assert_eq!(s.platform.reloads.get(), 1);
        let outdated = rweb_wasm_shell::shell::OUTDATED;
        assert_eq!(again.notice().as_deref(), Some(outdated));
        again.is_filled_in();
        assert!(s.platform.kept.borrow().is_none());
    });
}

/// What a page with `inputs`, each a text input's key and what was typed there, leaves the page
/// that is loaded again.
fn handover(address: &str, inputs: &[(&str, &str)]) -> String {
    let mut ops = "create 1 box\nroot 1\n".to_owned();
    for (i, (key, _)) in inputs.iter().enumerate() {
        let id = i + 2;
        ops += &format!(
            "create {id} text_input fallback=text\nset {id} key=\"{key}\"\ninsert 1 {i} {id}\n"
        );
    }
    let typed = inputs
        .iter()
        .enumerate()
        .map(|(i, (_, text))| Action::Edit {
            node: NodeId::new(i as u32 + 2).unwrap(),
            text: (*text).to_owned(),
        });
    left_by(address, &ops, typed)
}

/// What the page that `ops` make leaves the page that is loaded again, once the user did `actions`.
fn left_by(address: &str, ops: &str, actions: impl IntoIterator<Item = Action>) -> String {
    let bytes = rweb_view::encode(&rweb_view::parse_ops(ops).unwrap());
    let (mut tree, mut controls) = (Tree::new(), Controls::waiting());
    controls
        .apply(&mut tree, BatchKind::Snapshot, &bytes, &Limits::DEFAULT)
        .unwrap();
    for action in actions {
        controls.act(&tree, action, &Limits::DEFAULT).unwrap();
    }
    let left = Handover {
        address: address.to_owned(),
        gone: false,
        places: Vec::new(),
        entered: controls.entered(&tree),
    };
    left.write().unwrap()
}

/// `s` before it starts, its HTML without a frame, loaded again after a page that left `kept`.
fn unframed(mut s: Setup, kept: String) -> Setup {
    let mut boot: serde_json::Value = serde_json::from_str(s.page.boot.as_ref().unwrap()).unwrap();
    boot.as_object_mut().unwrap().remove("frame");
    s.page.boot = Some(boot.to_string());
    s.page.main = "<p>The page as text.</p>".to_owned();
    *s.doc.borrow_mut() = Doc::parse(&s.page.main);
    *s.platform.kept.borrow_mut() = Some(kept);
    s
}

#[test]
fn a_page_whose_html_has_no_frame_gets_what_was_entered_in_its_guest_s_first_one() {
    run(async {
        let input = |key: &str| {
            keyed(
                Element::TextInput,
                key,
                vec![],
                DescContent::Text(String::new()),
            )
        };
        let unframed = |s| {
            let kept = handover(PATH, &[("name", "Ada"), ("note", "Ring twice")]);
            unframed(s, kept)
        };
        let lost = |what: &str| {
            format!(
                "This page was loaded again. It has no place for something you had entered: {what}."
            )
        };
        let form = vec![input("name"), input("city")];
        // The form's own children, not a form's: the page before had them outside any.
        let s = unframed(form_setup(form.clone(), form, "text 3 \"Lima\"").await);
        s.shell.boot(s.page.boot.as_deref(), PATH).unwrap().await;
        assert!(matches!(s.shell.state(), ShellState::Running(_)));
        assert_eq!(s.notice(), Some(lost("name: “Ada”; note: “Ring twice”")));

        let s = unframed(setup(boxed_inputs(&["name", "city"]), PATH).await);
        s.shell.boot(s.page.boot.as_deref(), PATH).unwrap().await;
        assert!(matches!(s.shell.state(), ShellState::Running(_)));
        assert_eq!(
            (s.value("name"), s.value("city")),
            ("Ada".into(), "".into())
        );
        assert_eq!(s.notice(), Some(lost("note: “Ring twice”")));
        assert!(s.platform.kept.borrow().is_none());

        // One that never draws a frame has no place for any of it.
        let s = unframed(setup(hostile("unreachable", &[], "", &[], MEMORY), PATH).await);
        s.shell.boot(s.page.boot.as_deref(), PATH).unwrap().await;
        assert!(!stopped(&s).took_over);
        let notice = s.notice().unwrap();
        assert!(
            notice.starts_with("This page could not start: "),
            "{notice}"
        );
        let both = lost("name: “Ada”; note: “Ring twice”");
        assert!(notice.ends_with(&both), "{notice}");
    });
}

/// A guest whose page is a box of text inputs with these keys, and that answers nothing.
fn boxed_inputs(keys: &[&str]) -> Vec<u8> {
    let children = keys.iter().map(|key| {
        keyed(
            Element::TextInput,
            key,
            vec![],
            DescContent::Text(String::new()),
        )
    });
    let page = Desc {
        kind: NodeKind::Known(Element::Box),
        props: Props::new(),
        content: DescContent::Children(children.collect()),
    };
    let frame = Producer::new(Limits::DEFAULT).render(&page).unwrap();
    let mut start = Vec::new();
    encode_batch(&mut start, BatchKind::Snapshot, &frame.encode());
    hostile("", &start, "", &[], MEMORY)
}

#[test]
fn what_is_not_this_page_s_or_no_handover_is_taken_away_and_not_used() {
    run(async {
        let whole = handover(FORM, &[("recipient", "Ada")]);
        let elsewhere = handover("/orders/2/delivery", &[("recipient", "Ada")]);
        let logged = "what the page before left is not used";
        for (kept, logs) in [
            (elsewhere, false),
            ("1".to_owned(), true),
            ("gone\n/orders/1/delivery".to_owned(), true),
            (whole.replace("again", "often"), true),
            (whole.clone() + "=", true),
            ("x".repeat(4 << 20), true),
            (whole.replace("[]", "[7]"), true),
            // Written as one, with no snapshot in it.
            (format!("again\n{FORM}\n[]\nAAAA"), false),
        ] {
            let tab = Tab::at(FORM, counting_page);
            *tab.platform.kept.borrow_mut() = Some(kept.clone());
            let s = tab.live().await;
            let start = &kept[..kept.len().min(40)];
            assert!(!tab.kept(), "{start}");
            assert_eq!(
                (s.value("recipient").as_str(), s.notice()),
                ("", None),
                "{start}"
            );
            let said = s
                .platform
                .logs
                .borrow()
                .iter()
                .any(|l| l.starts_with(logged));
            assert_eq!(said, logs, "{start}");
        }
        // A page that stays the server's HTML has no control the shell knows.
        let tab = Tab::at(FORM, counting_page);
        *tab.platform.kept.borrow_mut() = Some(whole);
        let s = tab.load().await;
        assert!(s.shell.boot(Some("{"), FORM).is_none());
        assert!(!tab.kept());
        let notice = s.notice().unwrap();
        assert!(notice.ends_with(": recipient: “Ada”."), "{notice}");
    });
}

#[test]
fn a_form_too_large_to_submit_is_said_in_the_page_until_it_takes_something() {
    run(async {
        // Each input holds what an input may, and the form more than a submit may.
        let inputs = Limits::DEFAULT.max_submit_bytes / Limits::DEFAULT.max_input_bytes + 1;
        let long = "x".repeat(Limits::DEFAULT.max_input_bytes);
        let area = |i: usize| {
            keyed(
                Element::TextArea,
                &format!("part{i}"),
                vec![(Prop::Name, Value::String(format!("part{i}")))],
                DescContent::Text(String::new()),
            )
        };
        let line = keyed(
            Element::TextInput,
            "line",
            vec![],
            DescContent::Text(String::new()),
        );
        let send = keyed(
            Element::Button,
            "send",
            vec![(Prop::Submits, Value::Bool(true))],
            DescContent::Children(vec![Desc::text("Send")]),
        );
        let children: Vec<Desc> = (0..inputs).map(area).chain([line, send]).collect();
        let said = |s: &Setup| {
            let notice = s.notice().unwrap_or_default();
            let bytes = Limits::DEFAULT.max_submit_bytes;
            let end = format!(" bytes are more than the {bytes} a submit holds.");
            notice.starts_with("This form was not sent: the form's ") && notice.ends_with(&end)
        };
        let s = form_page(children.clone(), "text 2 \"\"").await;
        for i in 0..inputs {
            work(s.types(&format!("part{i}"), &long)).await;
        }
        let calls = s.shell.driver().unwrap().calls();
        work(s.shell.click(s.id("send"))).await;
        assert!(said(&s), "{:?}", s.notice());
        // Going elsewhere in the page changes nothing of it; a shorter text does.
        work(s.act(Action::Focus(s.id("line")))).await;
        assert!(said(&s));
        work(s.types("part0", "")).await;
        assert_eq!(s.notice(), None);
        work(s.types("part0", &long)).await;
        work(s.act(Action::Enter(s.id("line")))).await;
        assert!(said(&s), "{:?}", s.notice());
        assert_eq!(s.shell.driver().unwrap().calls(), calls, "nothing was sent");
        // Small enough, it goes.
        for i in 0..inputs {
            work(s.types(&format!("part{i}"), "")).await;
        }
        work(s.shell.click(s.id("send"))).await;
        assert_eq!(s.notice(), None);
        assert_eq!(s.shell.driver().unwrap().calls(), calls + 1);

        // A click made before the guest runs is refused when it is delivered.
        let s = form_setup(children.clone(), children, "text 2 \"\"").await;
        for i in 0..inputs {
            s.doc.borrow_mut().type_into(&format!("part{i}"), &long);
        }
        let boot = s.shell.boot(s.page.boot.as_deref(), PATH).unwrap();
        s.shell.click(s.id("send"));
        boot.await;
        assert!(said(&s), "{:?}", s.notice());

        // A text over what its input takes goes back, and is said too.
        let s = example(FORM).await;
        s.boot().await;
        work(s.types("recipient", &"x".repeat(81))).await;
        assert_eq!(s.value("recipient"), "");
        let too_long = "That text was not taken: 81 characters is more than the 80 allowed.";
        assert_eq!(s.notice().as_deref(), Some(too_long));
        work(s.types("recipient", "Ada")).await;
        assert_eq!(s.notice(), None);
    });
}

/// The page of a guest that draws a form of `children` and answers every input with the patch
/// `ops` (the form is node 1, its children and theirs follow, depth first), its first frame
/// written by the server and taken over.
async fn form_page(children: Vec<Desc>, ops: &str) -> Setup {
    let s = form_setup(children.clone(), children, ops).await;
    s.shell.boot(s.page.boot.as_deref(), PATH).unwrap().await;
    assert!(
        matches!(
            s.shell.state(),
            ShellState::Running(Running {
                takeover: Takeover::Matched { .. },
                ..
            })
        ),
        "{:?}",
        s.shell.state()
    );
    s
}

/// [`form_page`] before its shell starts, with `server`'s children in the server's frame and
/// `guest`'s in the guest's.
async fn form_setup(server: Vec<Desc>, guest: Vec<Desc>, ops: &str) -> Setup {
    let frame = |children| {
        Producer::new(Limits::DEFAULT)
            .render(&Desc {
                kind: NodeKind::Known(Element::Form),
                props: Props::new(),
                content: DescContent::Children(children),
            })
            .unwrap()
            .encode()
    };
    let mut start = Vec::new();
    encode_batch(&mut start, BatchKind::Snapshot, &frame(guest));
    let ops = rweb_view::parse_ops(ops).unwrap();
    let mut late = Vec::new();
    encode_batch(&mut late, BatchKind::Patch, &rweb_view::encode(&ops));
    let mut s = setup(hostile("", &start, "", &late, MEMORY), PATH).await;
    // The example's server draws another frame for this page: this one in its place.
    let frame = frame(server);
    let mut tree = Tree::new();
    tree.apply_snapshot(&frame, &Limits::DEFAULT).unwrap();
    let mut boot: serde_json::Value = serde_json::from_str(s.page.boot.as_ref().unwrap()).unwrap();
    boot["frame"] = rweb_protocol::base64::encode(&frame).into();
    s.page.boot = Some(boot.to_string());
    s.page.main = html::tree(&tree);
    *s.doc.borrow_mut() = Doc::parse(&s.page.main);
    s
}

/// A node of `kind` with key `key` and `more` properties.
fn keyed(kind: Element, key: &str, more: Vec<(Prop, Value)>, content: DescContent) -> Desc {
    let mut props = Props::new();
    for (p, v) in [vec![(Prop::Key, Value::String(key.to_owned()))], more].concat() {
        props.set(p, v).unwrap();
    }
    Desc {
        kind: NodeKind::Known(kind),
        props,
        content,
    }
}

/// The page of a guest that shows a text input that reports each edit, and a text; and that
/// answers every input with what its first report leads to: the input's text `A!`, based on `edits` edits,
/// and the text `heard`.
async fn late_page(edits: u32) -> Setup {
    form_page(
        vec![
            keyed(
                Element::TextInput,
                "name",
                vec![(Prop::Report, Value::Report(Report::Edit))],
                DescContent::Text(String::new()),
            ),
            keyed(
                Element::Box,
                "heard",
                vec![(Prop::Clickable, Value::Bool(true))],
                DescContent::Children(vec![Desc::text("-")]),
            ),
        ],
        &if edits == 0 {
            "text 2 \"A!\"\ntext 4 \"heard\"".to_owned()
        } else {
            format!("text 2 \"A!\"\nset 2 edits={edits}\ntext 4 \"heard\"")
        },
    )
    .await
}

#[test]
fn a_write_that_arrives_late_or_while_the_input_has_the_focus_is_dropped() {
    run(async {
        let heard = |s: &Setup| {
            let d = s.doc.borrow();
            d.text(d.element("heard"))
        };
        // Late: the user typed again before the guest's answer to the first edit, and left.
        let s = late_page(1).await;
        let name = s.id("name");
        work(s.act(Action::Focus(name))).await;
        let answer = s.types("name", "A").expect("the guest runs");
        assert!(s.types("name", "Ab").is_none(), "the answer is on its way");
        assert!(s.act(Action::Blur).is_none());
        answer.await;
        assert_eq!(heard(&s), "heard", "the rest of the batch applies");
        assert_eq!(s.value("name"), "Ab");
        assert_eq!(
            s.shell.shown(name),
            Some(ControlValue::Text("Ab".to_owned()))
        );

        // In time, but the user is in the input.
        let s = late_page(1).await;
        work(s.act(Action::Focus(s.id("name")))).await;
        work(s.types("name", "A")).await;
        assert_eq!(heard(&s), "heard");
        assert_eq!(s.value("name"), "A");

        // In time and nobody in it: the write is the input's.
        let s = late_page(1).await;
        work(s.types("name", "A")).await;
        assert_eq!(heard(&s), "heard");
        assert_eq!(s.value("name"), "A!");

        // The user is in the input and has typed nothing yet: what the page writes there, for
        // another reason, does not show either, though the element's attribute has it.
        let s = late_page(0).await;
        work(s.act(Action::Focus(s.id("name")))).await;
        work(s.shell.click(s.id("heard"))).await;
        assert_eq!(heard(&s), "heard");
        assert_eq!(s.written("name"), "A!");
        assert_eq!(
            s.shell.shown(s.id("name")),
            Some(ControlValue::Text(String::new()))
        );
        assert_eq!(s.value("name"), "");
    });
}

#[test]
fn a_late_write_to_a_list_does_not_move_the_user_s_choice() {
    run(async {
        let option = |v: &str| {
            keyed(
                Element::Option,
                v,
                vec![(Prop::Value, Value::String(v.to_owned()))],
                DescContent::Text(v.to_owned()),
            )
        };
        for kind in [Element::Select, Element::RadioGroup] {
            let s = form_page(
                vec![keyed(
                    kind,
                    "size",
                    vec![],
                    DescContent::Children(vec![option("s"), option("m"), option("l")]),
                )],
                "set 2 value=\"l\" edits=1",
            )
            .await;
            let size = s.id("size");
            let control = rweb_view::ControlKind::of(NodeKind::Known(kind)).unwrap();
            let live = || Recorded(s.doc.clone()).value(size, control);
            let chosen = |v: &str| Some(ControlValue::Chosen(Some(v.to_owned())));
            let choose = |v: &str| {
                // The element holds it first, as in a browser.
                Recorded(s.doc.clone()).set_value(size, &chosen(v).unwrap());
                s.act(Action::Choose {
                    node: size,
                    value: v.to_owned(),
                })
            };
            let answer = choose("m").expect("the guest runs");
            assert!(choose("s").is_none(), "the answer is on its way");
            answer.await;
            assert!(!s.shell.state().is_final(), "{:?}", s.shell.state());
            s.agrees();
            assert_eq!(s.shell.shown(size), chosen("s"), "{kind:?}");
            assert_eq!(live(), chosen("s"), "{kind:?}");
        }
    });
}

#[test]
fn a_composition_is_not_reported_and_what_the_rules_refuse_goes_back() {
    run(async {
        let s = late_page(1).await;
        let name = s.id("name");
        let driver = s.shell.driver().unwrap();
        work(s.act(Action::Focus(name))).await;
        s.act(Action::Compose {
            node: name,
            active: true,
        });
        assert!(s.types("name", "か").is_none());
        assert_eq!((driver.edits(name), driver.calls()), (Some(0), 1));
        s.act(Action::Compose {
            node: name,
            active: false,
        });
        work(s.types("name", "か")).await;
        assert_eq!((driver.edits(name), driver.calls()), (Some(1), 2));
        assert_eq!(s.value("name"), "か");

        // A write that arrives while one is composed leaves its text alone.
        let s = late_page(0).await;
        let name = s.id("name");
        work(s.act(Action::Focus(name))).await;
        s.act(Action::Compose {
            node: name,
            active: true,
        });
        s.types("name", "か");
        work(s.shell.click(s.id("heard"))).await;
        assert_eq!(s.written("name"), "A!");
        assert_eq!(s.value("name"), "か");

        // Longer than the page allows (the browser's own `maxlength` does not bind a script).
        let s = example(FORM).await;
        s.shell.boot(s.page.boot.as_deref(), FORM).unwrap().await;
        work(s.types("recipient", "Ada")).await;
        work(s.types("recipient", &"x".repeat(81))).await;
        assert_eq!(s.value("recipient"), "Ada");
    });
}

#[test]
fn a_change_the_guest_s_full_queue_cannot_take_goes_back() {
    run(async {
        let s = example(FORM).await;
        s.shell.boot(s.page.boot.as_deref(), FORM).unwrap().await;
        let gift = s.id("gift");
        let checked = || Recorded(s.doc.clone()).value(gift, rweb_view::ControlKind::Checkbox);
        // The element holds it first, as in a browser.
        let toggle = |on: bool| {
            Recorded(s.doc.clone()).set_value(gift, &ControlValue::Checked(on));
            s.act(Action::Toggle(gift))
        };
        // The guest does not run while its work is held here.
        let held = toggle(true).expect("the guest runs");
        let mut on = true;
        for _ in 0..rweb_host::guest::GuestLimits::DEFAULT.max_queued_events {
            on = !on;
            assert!(toggle(on).is_none());
        }
        let shown = s.shell.shown(gift);
        assert_eq!(
            shown,
            Some(ControlValue::Checked(!on)),
            "the last one did nothing"
        );
        assert_eq!(checked(), shown);
        held.await;
        assert_eq!(s.shell.shown(gift), shown);
        assert_eq!(checked(), shown);
        let tree = s.shell.driver().unwrap().tree();
        assert_eq!(tree.get(gift).unwrap().props().checked(), Some(!on));
    });
}

#[test]
fn another_first_frame_keeps_what_was_typed_in_a_control_it_keeps() {
    run(async {
        let input = |key: &str, text: &str| {
            keyed(
                Element::TextInput,
                key,
                vec![],
                DescContent::Text(text.to_owned()),
            )
        };
        let s = form_setup(
            vec![input("name", ""), input("city", "")],
            vec![input("name", "new"), input("city", "Lima")],
            "text 3 \"Lima\"",
        )
        .await;
        let name = s.doc.borrow_mut().type_into("name", "Ada");
        s.doc.borrow_mut().focus = Some(name);
        s.shell.boot(s.page.boot.as_deref(), PATH).unwrap().await;
        assert!(
            matches!(
                s.shell.state(),
                ShellState::Running(Running {
                    takeover: Takeover::Replaced { .. },
                    ..
                })
            ),
            "{:?}",
            s.shell.state()
        );
        assert_eq!(s.value("name"), "Ada", "typed: the user's");
        assert_eq!(s.value("city"), "Lima", "untouched: the page's");
        assert_eq!(s.shell.driver().unwrap().focus().node(), None);
    });
}

#[test]
fn a_form_filled_in_is_saved_by_its_button() {
    run(async {
        let s = example(FORM).await;
        s.shell.boot(s.page.boot.as_deref(), FORM).unwrap().await;
        work(s.act(Action::Focus(s.id("recipient")))).await;
        work(s.types("recipient", "Ada")).await;
        work(s.act(Action::Choose {
            node: s.id("window"),
            value: "morning".to_owned(),
        }))
        .await;
        work(s.act(Action::Toggle(s.id("gift")))).await;
        work(s.act(Action::Focus(s.id("note")))).await;
        work(s.types("note", "Ring twice.\nThanks.")).await;
        work(s.act(Action::Focus(s.id("save")))).await;
        work(s.shell.click(s.id("save"))).await;
        assert_eq!(s.platform.calls_to(SAVE), 1);
        {
            let d = s.doc.borrow();
            assert_eq!(d.text(d.element("outcome")), "Saved.");
        }
        assert_eq!(s.value("note"), "Ring twice.\nThanks.");
        s.agrees();
    });
}

// ---- disclosures ----------------------------------------------------------------------------

/// A page of a disclosure `toggle` (2, closed), the heading `panel` (4) it toggles, a box `other`
/// (6) with `more` in it, and a clickable box `act` (8). `report` is the disclosure's.
fn disclosed(report: Report) -> Vec<Desc> {
    let boxed = |key: &str, more: Vec<(Prop, Value)>, text: &str| {
        keyed(
            Element::Box,
            key,
            more,
            DescContent::Children(vec![Desc::text(text)]),
        )
    };
    vec![
        keyed(
            Element::Disclosure,
            "toggle",
            vec![
                (Prop::Report, Value::Report(report)),
                (Prop::Toggles, Value::String("panel".to_owned())),
            ],
            DescContent::Children(vec![Desc::text("Details")]),
        ),
        keyed(
            Element::Heading,
            "panel",
            vec![(Prop::HeadingLevel, Value::Count(2))],
            DescContent::Children(vec![Desc::text("Sent")]),
        ),
        boxed("other", vec![], "By road"),
        boxed("act", vec![(Prop::Clickable, Value::Bool(true))], "Act"),
    ]
}

impl Setup {
    /// Attribute `name` of the element of `key`.
    fn attr(&self, key: &str, name: &str) -> Option<String> {
        let d = self.doc.borrow();
        d.attr(d.element(key), name).map(str::to_owned)
    }

    /// Whether the element of `key` is hidden.
    fn hides(&self, key: &str) -> bool {
        self.attr(key, "hidden").is_some()
    }
}

#[test]
fn a_disclosure_needs_no_page_before_it_runs_while_it_runs_or_after_it_stopped() {
    run(async {
        let children = disclosed(Report::Submit);
        // What answers a click is a patch no reader takes, twice: the guest is stopped.
        let s = form_setup(children.clone(), children, "remove 99").await;
        // Without the shell all of it is in sight, and nothing says it could be hidden.
        assert!(!s.hides("panel"));
        assert_eq!(s.attr("toggle", "aria-expanded"), None);
        let boot = s.shell.boot(s.page.boot.as_deref(), PATH).unwrap();
        assert!(s.hides("panel"));
        assert_eq!(s.attr("toggle", "aria-expanded").as_deref(), Some("false"));
        assert_eq!(s.attr("toggle", "aria-controls"), s.attr("panel", "id"));
        let toggle = s.id("toggle");
        let click = |open: bool| {
            assert!(s.shell.click(toggle).is_none(), "nothing for the guest");
            assert_eq!(s.hides("panel"), !open);
            assert_eq!(
                s.attr("toggle", "aria-expanded"),
                Some(open.to_string()),
                "{open}"
            );
        };
        // The guest is not there yet, and the click is not one that waits for it.
        click(true);
        assert!(matches!(s.shell.state(), ShellState::Waiting(w) if w.clicks.is_empty()));
        boot.await;
        assert!(
            matches!(
                s.shell.state(),
                ShellState::Running(Running {
                    takeover: Takeover::Matched { delivered: 0, .. },
                    ..
                })
            ),
            "{:?}",
            s.shell.state()
        );
        // What the guest wrote (closed) is older than what the user did.
        assert!(!s.hides("panel"));
        click(false);
        click(true);
        assert_eq!(s.shell.driver().unwrap().calls(), 1, "the start");
        work(s.shell.click(s.id("act"))).await;
        assert!(matches!(s.shell.state(), ShellState::Stopped(_)));
        click(false);
        click(true);
    });
}

/// A page of a text input `note` that the user has to open with `toggle`.
fn fold(toggle: Div) -> Div {
    let panel = div()
        .id("panel")
        .child(text_input("").id("note").name("note"));
    v_flex()
        .id("root")
        .child(toggle.id("toggle").child("A note"))
        .child(panel)
        .child(div().id("poke").child("Poke").on_click(|_, _, _| {}))
}

fn folded(_: &PageArgs, _: &mut Window, _: &mut App) -> Result<Div, PageError> {
    Ok(fold(disclosure("panel", false)))
}

/// [`folded`], the page told each time.
fn folded_and_told(_: &PageArgs, _: &mut Window, _: &mut App) -> Result<Div, PageError> {
    let toggle = disclosure("panel", false).report(rweb::ui::Report::Edit);
    Ok(fold(toggle.on_change(|_, _, _| {})))
}

#[test]
fn what_is_open_stays_open_in_the_page_that_is_loaded_again() {
    run(async {
        for gone in [true, false] {
            for typed in ["", "Ring twice"] {
                let mut tab = Tab::at(PATH, folded);
                let s = tab.live().await;
                assert!(s.shell.click(s.id("toggle")).is_none());
                if !typed.is_empty() {
                    work(s.types("note", typed)).await;
                }
                if gone {
                    tab.restart();
                    s.clicks("poke").await;
                } else {
                    s.shell.hide();
                    s.shell.show_again();
                }
                assert_eq!(s.shell.state(), ShellState::Reloading);
                let again = tab.load().await;
                let boot = again.boot();
                for _ in 0..2 {
                    assert!(!again.hides("panel"));
                    let open = again.attr("toggle", "aria-expanded");
                    assert_eq!(open.as_deref(), Some("true"));
                    assert_eq!(again.value("note"), typed);
                }
                boot.await;
                assert!(!again.hides("panel"));
                assert_eq!(again.value("note"), typed);
                assert_eq!(again.notice().as_deref(), gone.then_some(STARTED_AGAIN));
                assert!(again.shell.click(again.id("toggle")).is_none());
                assert!(again.hides("panel"));
            }
        }
    });
}

#[test]
fn what_is_open_is_open_in_the_first_frame_a_guest_draws() {
    run(async {
        let children = disclosed(Report::Submit);
        let mut s = form_setup(children.clone(), children, "text 7 \"heard\"").await;
        let mut boot: serde_json::Value =
            serde_json::from_str(s.page.boot.as_ref().unwrap()).unwrap();
        boot.as_object_mut().unwrap().remove("frame");
        s.page.boot = Some(boot.to_string());
        *s.doc.borrow_mut() = Doc::parse("<p>The page as text.</p>");
        let before = "create 1 form fallback=box
                      root 1
                      create 2 disclosure fallback=box
                      set 2 toggles=\"panel\"
                      insert 1 0 2
                      create 3 box
                      set 3 key=\"panel\"
                      insert 1 1 3";
        let opened = Action::Toggle(NodeId::new(2).unwrap());
        *s.platform.kept.borrow_mut() = Some(left_by(PATH, before, [opened]));
        s.shell.boot(s.page.boot.as_deref(), PATH).unwrap().await;
        assert!(!s.hides("panel"));
        assert_eq!(s.attr("toggle", "aria-expanded").as_deref(), Some("true"));
        assert_eq!(s.notice(), None);
    });
}

#[test]
fn what_is_open_is_no_reason_to_keep_a_page_that_has_to_be_loaded_again() {
    run(async {
        let mut tab = Tab::at(PATH, folded_and_told);
        tab.platform.keeps_nothing.set(true);
        let s = tab.live().await;
        s.clicks("toggle").await;
        assert_eq!(tab.link().exchange().len(), 1, "the page is told");
        s.shell.hide();
        s.shell.show_again();
        assert_eq!(s.shell.state(), ShellState::Reloading);
        // What the user entered is one, and they can still open and close what it is in.
        let s = tab.live().await;
        s.clicks("toggle").await;
        work(s.types("note", "Ring twice")).await;
        s.clicks("toggle").await;
        s.shell.hide();
        s.shell.show_again();
        assert_eq!(s.shell.state(), ShellState::Unkept);
        assert!(s.hides("panel"));
        assert!(
            s.shell.click(s.id("toggle")).is_none(),
            "nobody is told of it any more"
        );
        assert!(!s.hides("panel"));
        // A page its server lost is not loaded again without a storage, and says that something
        // the user entered is why only when there is something.
        let s = tab.live().await;
        s.clicks("toggle").await;
        tab.restart();
        s.clicks("poke").await;
        assert_eq!(stopped(&s).reason, StopReason::ServerGone);
        assert_eq!(s.notice().as_deref(), Some(NOT_LIVE));
    });
}

/// The rows a page was asked for.
struct Asked(rweb::ui::ViewportEvent);

/// A page of a long list `rows` that the user has to open with `toggle`; each row has more to
/// open.
fn folded_rows(_: &PageArgs, window: &mut Window, cx: &mut App) -> Result<Div, PageError> {
    let state =
        window.use_keyed_state("asked", cx, |_, _| Asked(rweb::ui::ViewportEvent::start(5)));
    let asked = state.read(cx).0;
    let rows = list(1_000, ROW_HEIGHT)
        .id("rows")
        .on_viewport(move |e, _, cx| {
            let e = *e;
            state.update(cx, |v, cx| {
                v.0 = e;
                cx.notify();
            });
        })
        .children(asked.rows(1_000).map(|i| {
            let more = format!("more-{i}");
            row(i)
                .id(format!("row-{i}"))
                .child(disclosure(more.clone(), false).id(format!("open-{i}")))
                .child(div().id(more).child("More"))
        }))
        .child(list_rest().child("There are more."));
    Ok(v_flex()
        .id("root")
        .child(disclosure("rows", false).id("toggle").child("Rows"))
        .child(rows)
        .child(div().id("poke").child("Poke").on_click(|_, _, _| {})))
}

#[test]
fn a_long_list_that_is_hidden_asks_for_no_rows_until_it_shows() {
    run(async {
        let mut tab = Tab::at(PATH, folded_rows);
        let s = tab.live().await;
        assert!(s.hides("rows"));
        let looks = || s.doc.borrow().laid.looks;
        let sent = || tab.link().exchange().len();
        assert!(s.shell.look().is_none(), "nothing of it shows");
        s.scrolls_to(5_000);
        assert!(s.shell.look().is_none());
        assert_eq!(sent(), 0);

        // The page is not told that it opened; what shows of the list now is looked at.
        let before = looks();
        assert!(s.shell.click(s.id("toggle")).is_none());
        assert_eq!((looks(), sent()), (before + 1, 0));
        work(s.shell.look()).await;
        assert_eq!(sent(), 1);
        assert_eq!(s.notice(), None);

        // What is open in a row goes with the row, and is as the page writes it when that is back.
        s.scrolls_to(0);
        work(s.shell.look()).await;
        assert!(s.shell.click(s.id("open-3")).is_none());
        assert!(!s.hides("more-3") && s.hides("more-4"));
        for y in [15_000, 0] {
            s.scrolls_to(y);
            work(s.shell.look()).await;
        }
        assert!(s.hides("more-3"));
        assert_eq!(s.notice(), None);

        // Closed again it asks for nothing, wherever the page is scrolled to.
        assert!(s.shell.click(s.id("toggle")).is_none());
        let before = sent();
        s.scrolls_to(10_000);
        assert!(s.shell.look().is_none());
        assert_eq!(sent(), before);

        // A page loaded again has it open as the user left it, and asks for what shows.
        assert!(s.shell.click(s.id("toggle")).is_none());
        tab.restart();
        s.clicks("poke").await;
        assert_eq!(s.shell.state(), ShellState::Reloading);
        let s = tab.live().await;
        assert!(!s.hides("rows"));
        s.scrolls_to(10_000);
        assert!(s.shell.look().is_some());
    });
}

#[test]
fn a_disclosure_that_reports_tells_the_page_each_change() {
    run(async {
        let s = form_page(
            disclosed(Report::Edit),
            "set 2 checked=false edits=1\ntext 7 \"heard\"",
        )
        .await;
        let calls = || s.shell.driver().unwrap().calls();
        let click = s.shell.click(s.id("toggle"));
        assert!(!s.hides("panel"), "at once");
        work(click).await;
        assert_eq!(calls(), 2);
        // The page closed it, having heard of the user's change.
        assert!(s.hides("panel"));
        assert_eq!(s.attr("toggle", "aria-expanded").as_deref(), Some("false"));
    });
}

#[test]
fn what_is_hidden_is_set_again_after_each_batch() {
    run(async {
        // The hidden heading gets another element.
        let s = form_page(disclosed(Report::Submit), "set 4 heading_level=3").await;
        work(s.shell.click(s.id("act"))).await;
        {
            let d = s.doc.borrow();
            assert_eq!(d.tag(d.element("panel")), "h3");
        }
        assert!(s.hides("panel"));
        assert_eq!(s.attr("toggle", "aria-controls"), s.attr("panel", "id"));
        // Another node is the one it toggles.
        let s = form_page(
            disclosed(Report::Submit),
            "set 2 toggles=\"other\"\nset 7 key=\"text\"",
        )
        .await;
        work(s.shell.click(s.id("act"))).await;
        assert!(!s.hides("panel"));
        assert_eq!(s.attr("panel", "id"), None);
        assert!(s.hides("other"));
        assert_eq!(s.attr("toggle", "aria-controls"), s.attr("other", "id"));
    });
}

#[test]
fn a_disclosure_does_not_wait_for_room_in_the_guest_s_queue() {
    run(async {
        for (report, moves) in [(Report::Submit, true), (Report::Edit, false)] {
            let s = form_page(disclosed(report), "text 7 \"heard\"").await;
            // The guest does not run while its work is held here.
            let held = s.shell.click(s.id("act")).expect("the guest runs");
            for _ in 0..GuestLimits::DEFAULT.max_queued_events {
                assert!(s.shell.click(s.id("act")).is_none());
            }
            assert!(s.shell.click(s.id("toggle")).is_none());
            assert_eq!(!s.hides("panel"), moves, "{report:?}");
            held.await;
            assert_eq!(!s.hides("panel"), moves, "{report:?}");
        }
    });
}

// ---- dialogs, popovers and menus ------------------------------------------------------------

/// A page of a clickable box `poke`; a menu `actions` that `more` opens, of a button `copy`, a
/// checkbox `pin` and `asks`, which opens the dialog `ask`, of an input `why`, a button `no` that
/// closes it and one `yes` that the page hears of too; and a popover `tip` that `hint` opens. `ask`
/// has `more` properties.
fn overlaid(more: Vec<(Prop, Value)>) -> Vec<Desc> {
    let said = |text: &str| DescContent::Children(vec![Desc::text(text)]);
    let opens = |key: &str, target: &str| {
        let toggles = (Prop::Toggles, Value::String(target.to_owned()));
        keyed(Element::Disclosure, key, vec![toggles], said(key))
    };
    let is = |p: Prop| (p, Value::Bool(true));
    let over =
        |kind, key: &str, more, inside| keyed(kind, key, more, DescContent::Children(inside));
    vec![
        keyed(
            Element::Box,
            "poke",
            vec![is(Prop::Clickable)],
            said("Poke"),
        ),
        opens("more", "actions"),
        over(
            Element::Menu,
            "actions",
            vec![],
            vec![
                keyed(
                    Element::Button,
                    "copy",
                    vec![is(Prop::Clickable)],
                    said("Copy"),
                ),
                keyed(Element::Checkbox, "pin", vec![], said("Pin")),
                opens("asks", "ask"),
            ],
        ),
        over(
            Element::Dialog,
            "ask",
            more,
            vec![
                keyed(
                    Element::TextInput,
                    "why",
                    vec![],
                    DescContent::Text(String::new()),
                ),
                keyed(Element::Button, "no", vec![is(Prop::Closes)], said("No")),
                keyed(
                    Element::Button,
                    "yes",
                    vec![is(Prop::Closes), is(Prop::Clickable)],
                    said("Yes"),
                ),
            ],
        ),
        opens("hint", "tip"),
        over(Element::Popover, "tip", vec![], vec![Desc::text("A tip")]),
    ]
}

impl Setup {
    /// The keys of what the browser shows over the page, the last on top.
    fn over(&self) -> Vec<String> {
        let d = self.doc.borrow();
        let key = |(_, n): &(NodeId, usize)| d.attr(*n, "data-rweb-id").unwrap().to_owned();
        d.staged.over.iter().map(key).collect()
    }

    /// The key of what has the browser's focus.
    fn has_focus(&self) -> Option<String> {
        let d = self.doc.borrow();
        let n = d.bound[&d.focus?];
        d.attr(n, "data-rweb-id").map(str::to_owned)
    }

    /// Whether `key` did something in what is open.
    async fn presses(&self, key: &str) -> bool {
        let (taken, w) = self.shell.overlay_key(key);
        work(w).await;
        taken
    }

    fn put(&self, key: &str, at: (f64, f64), size: (f64, f64)) {
        let id = self.id(key);
        let rect = Rect {
            x: at.0,
            y: at.1,
            width: size.0,
            height: size.1,
        };
        self.doc.borrow_mut().staged.at.insert(id, rect);
    }
}

#[test]
fn a_dialog_needs_no_page_before_it_runs_while_it_runs_or_after_it_stopped() {
    run(async {
        let children = overlaid(vec![]);
        let s = form_setup(children.clone(), children, "remove 99").await;
        // Without the shell it is in the page, to be read.
        assert_eq!(s.attr("ask", "open").as_deref(), Some(""));
        assert!(!s.hides("ask") && s.attr("asks", "aria-haspopup").is_none());
        let boot = s.shell.boot(s.page.boot.as_deref(), PATH).unwrap();
        assert!(s.hides("ask") && s.hides("actions") && s.hides("tip"));
        assert_eq!(s.attr("asks", "aria-haspopup").as_deref(), Some("dialog"));
        assert_eq!(s.attr("more", "aria-haspopup").as_deref(), Some("menu"));
        assert_eq!(s.attr("hint", "aria-haspopup"), None);
        let opens_and_closes = async |when: &str| {
            assert!(s.shell.click(s.id("more")).is_none(), "{when}");
            assert_eq!(s.over(), ["actions"], "{when}");
            assert_eq!(s.has_focus().as_deref(), Some("copy"), "{when}");
            assert!(s.shell.click(s.id("asks")).is_none(), "{when}");
            assert_eq!(s.over(), ["ask"], "{when}: the menu closed");
            assert!(s.hides("actions") && !s.hides("ask"), "{when}");
            assert_eq!(s.has_focus().as_deref(), Some("why"), "{when}");
            // Where the focus was is hidden now; what opened that is not.
            assert!(s.shell.click(s.id("no")).is_none(), "{when}");
            assert!(s.over().is_empty() && s.hides("ask"), "{when}");
            assert_eq!(s.has_focus().as_deref(), Some("more"), "{when}");
        };
        opens_and_closes("before").await;
        boot.await;
        assert!(matches!(s.shell.state(), ShellState::Running(_)));
        opens_and_closes("while").await;
        assert_eq!(s.shell.driver().unwrap().calls(), 1, "the start");
        work(s.shell.click(s.id("poke"))).await;
        assert!(matches!(s.shell.state(), ShellState::Stopped(_)));
        opens_and_closes("after").await;
    });
}

#[test]
fn a_click_that_waits_is_the_page_s_whatever_opened_since_and_none_goes_past_a_dialog() {
    run(async {
        let children = overlaid(vec![]);
        let s = form_setup(children.clone(), children, "set 2 label=\"poked\"").await;
        let boot = s.shell.boot(s.page.boot.as_deref(), PATH).unwrap();
        let waits = || match s.shell.state() {
            ShellState::Waiting(w) => w.clicks.len(),
            state => panic!("{state:?}"),
        };
        assert!(s.shell.click(s.id("poke")).is_none());
        assert_eq!(waits(), 1);
        assert!(s.shell.click(s.id("asks")).is_none());
        assert!(s.shell.click(s.id("poke")).is_none());
        assert_eq!(waits(), 1, "the dialog is in front of it");
        boot.await;
        assert_eq!(s.over(), ["ask"]);
        assert_eq!(s.shell.driver().unwrap().calls(), 2, "it was told once");
        assert_eq!(s.attr("poke", "aria-label").as_deref(), Some("poked"));
        assert!(s.shell.click(s.id("poke")).is_none());
        assert_eq!(s.notice(), None);
    });
}

#[test]
fn a_menu_is_walked_with_the_keys_and_says_what_its_items_are() {
    run(async {
        let s = form_page(overlaid(vec![]), "set 2 label=\"heard\"").await;
        assert!(!s.presses("ArrowDown").await, "nothing is open");
        assert!(!s.presses("Escape").await);
        work(s.shell.click(s.id("more"))).await;
        assert_eq!(s.attr("actions", "role").as_deref(), Some("menu"));
        assert_eq!(s.attr("copy", "role").as_deref(), Some("menuitem"));
        assert_eq!(s.attr("asks", "role").as_deref(), Some("menuitem"));
        {
            let d = s.doc.borrow();
            let lead = d.lead(d.element("pin")).unwrap();
            assert_eq!(d.attr(lead, "role"), Some("menuitemcheckbox"));
        }
        for (key, to) in [
            ("ArrowDown", "pin"),
            ("End", "asks"),
            ("ArrowDown", "copy"),
            ("ArrowUp", "asks"),
            ("Home", "copy"),
            ("p", "pin"),
        ] {
            assert!(s.presses(key).await, "{key}");
            assert_eq!(s.has_focus().as_deref(), Some(to), "{key}");
        }
        assert!(
            !s.presses("Enter").await && !s.presses(" ").await,
            "the item's"
        );
        assert!(s.presses("Escape").await);
        assert!(s.over().is_empty());
        assert_eq!(s.has_focus().as_deref(), Some("more"));

        // An item that is chosen closes it, and the page hears of it as of any click.
        work(s.shell.click(s.id("more"))).await;
        let click = s.shell.click(s.id("copy"));
        assert!(s.over().is_empty(), "at once");
        work(click).await;
        assert_eq!(s.shell.driver().unwrap().calls(), 2);
        // The batch that came wrote none of the roles.
        assert_eq!(s.attr("copy", "role").as_deref(), Some("menuitem"));
    });
}

#[test]
fn what_leaves_a_menu_is_what_it_was_again() {
    run(async {
        let boxed = keyed(
            Element::Box,
            "go",
            vec![(Prop::Clickable, Value::Bool(true))],
            DescContent::Children(vec![]),
        );
        let toggles = (Prop::Toggles, Value::String("menu".to_owned()));
        let menu = DescContent::Children(vec![boxed]);
        let children = vec![
            keyed(
                Element::Disclosure,
                "open",
                vec![toggles],
                DescContent::Children(vec![]),
            ),
            keyed(Element::Menu, "menu", vec![], menu),
        ];
        let s = form_page(children, "insert 1 0 4").await;
        assert_eq!(s.attr("go", "role").as_deref(), Some("menuitem"));
        work(s.shell.click(s.id("go"))).await;
        assert_eq!(s.attr("go", "role").as_deref(), Some("button"));
    });
}

#[test]
fn a_popover_is_beside_its_anchor_and_closes_when_that_goes_out_of_sight() {
    run(async {
        let s = form_page(overlaid(vec![]), "set 2 label=\"heard\"").await;
        s.put("hint", (100.0, 50.0), (80.0, 20.0));
        s.put("tip", (0.0, 0.0), (200.0, 100.0));
        let tip = s.id("tip");
        let put = || s.doc.borrow().staged.put[&tip];
        work(s.shell.click(s.id("hint"))).await;
        assert_eq!((s.over(), put()), (vec!["tip".to_owned()], (100.0, 70.0)));
        assert_eq!(s.has_focus(), None, "a popover leaves it where it is");
        // It goes where the anchor goes, and to its other side where it has no room.
        s.put("hint", (100.0, 550.0), (80.0, 20.0));
        assert!(s.shell.look().is_none());
        assert_eq!(put(), (100.0, 450.0));
        // What it is in shows none of the anchor.
        s.put("hint", (100.0, -30.0), (80.0, 20.0));
        assert!(s.shell.look().is_none());
        assert!(s.over().is_empty() && s.hides("tip"));

        // A press outside closes it; one in it, or on what opened it, does not.
        s.put("hint", (100.0, 50.0), (80.0, 20.0));
        work(s.shell.click(s.id("hint"))).await;
        for inside in ["tip", "hint"] {
            work(s.shell.press(Some(s.id(inside)))).await;
            assert_eq!(s.over(), ["tip"], "{inside}");
        }
        work(s.shell.press(None)).await;
        assert!(s.over().is_empty());
        assert_eq!(s.shell.driver().unwrap().calls(), 1, "the start");
    });
}

#[test]
fn a_tooltip_is_the_title_of_its_element_as_long_as_the_page_says_it() {
    run(async {
        let mut children = disclosed(Report::Submit);
        let said = Value::String("What it does".to_owned());
        children[3].props.set(Prop::Tooltip, said).unwrap();
        let s = form_page(children, "clear 8 tooltip\nset 2 tooltip=\"Shows more\"").await;
        let titles = || ["act", "toggle"].map(|key| s.attr(key, "title"));
        assert_eq!(titles(), [Some("What it does".to_owned()), None]);
        work(s.shell.click(s.id("act"))).await;
        assert_eq!(titles(), [None, Some("Shows more".to_owned())]);
    });
}

/// The disclosure `more`, closed, which toggles `target`; a list `orders` that holds rows `held` of
/// `total`, each `row-` and its index, in `inside`; and a clickable box `poke`.
fn with_a_long_list(
    target: &str,
    total: u32,
    held: std::ops::Range<u32>,
    inside: impl FnOnce(Desc) -> Desc,
) -> Vec<Desc> {
    let said = |text: &str| DescContent::Children(vec![Desc::text(text)]);
    let count = |p: Prop, n| (p, Value::Count(n));
    let rest = (held.len() < total as usize)
        .then(|| keyed(Element::ListRest, "rest", vec![], said("There are more.")));
    let row = |n: u32| {
        let index = vec![count(Prop::RowIndex, n)];
        keyed(Element::Row, &format!("row-{n}"), index, said("A row"))
    };
    let rows = DescContent::Children(held.map(row).chain(rest).collect());
    let long = vec![
        count(Prop::TotalRows, total),
        count(Prop::RowHeight, ROW_HEIGHT),
    ];
    let toggles = vec![(Prop::Toggles, Value::String(target.to_owned()))];
    let clickable = vec![(Prop::Clickable, Value::Bool(true))];
    vec![
        keyed(Element::Disclosure, "more", toggles, said("More")),
        inside(keyed(Element::List, "orders", long, rows)),
        keyed(Element::Box, "poke", clickable, said("Poke")),
    ]
}

#[test]
fn a_list_in_a_dialog_that_opens_is_where_it_was() {
    let children = with_a_long_list("ask", 60, 0..60, |list| {
        let list = DescContent::Children(vec![list]);
        keyed(Element::Dialog, "ask", vec![], list)
    });
    run(async {
        let s = form_page(children, "set 2 checked=true edits=2").await;
        work(s.shell.click(s.id("more"))).await;
        work(s.shell.look()).await;
        s.scrolls_to(500);
        work(s.shell.look()).await;
        // Its rows have no height until the browser shows the dialog, and are not measured before:
        // when the page opens it, and when the user does while the browser scrolls something.
        for (opens, scrolling) in [("poke", false), ("more", true)] {
            assert!(s.presses("Escape").await && s.over().is_empty());
            work(s.shell.look()).await;
            s.doc.borrow_mut().laid.scrolling = scrolling;
            work(s.shell.click(s.id(opens))).await;
            assert_eq!(s.over(), ["ask"]);
            s.doc.borrow_mut().laid.scrolling = false;
            work(s.shell.look()).await;
            assert_eq!(s.doc.borrow().laid.scrolled, 500 * UNITS, "{opens}");
        }
    });
}

#[test]
fn the_user_shows_and_hides_the_first_row_held_and_the_others_stay_where_they_are() {
    let children = with_a_long_list("row-900", 1000, 900..960, |list| list);
    run(async {
        let s = form_page(children, "set 2 label=\"heard\"").await;
        s.scrolls_to(108 + 920 * i64::from(ROW_HEIGHT));
        work(s.shell.look()).await;
        // The room above all the rows is that row's margin, and goes with it.
        let at = s.row_at(925);
        for (hides, scrolling) in [(false, false), (true, false), (false, true), (true, true)] {
            s.doc.borrow_mut().laid.scrolling = scrolling;
            let scrolled = s.doc.borrow().laid.scrolled;
            work(s.shell.click(s.id("more"))).await;
            assert_eq!(s.hides("row-900"), hides);
            work(s.shell.look()).await;
            assert_eq!(s.row_at(925), at, "{hides} {scrolling}");
            // While the browser scrolls, nothing else takes the page anywhere.
            assert!(!scrolling || s.doc.borrow().laid.scrolled == scrolled);
        }
    });
}

#[test]
fn a_dialog_the_browser_closed_is_closed_or_there_again() {
    run(async {
        let s = form_page(overlaid(vec![]), "set 2 label=\"heard\"").await;
        let closed_by_itself = || s.doc.borrow_mut().staged.over.clear();
        work(s.shell.click(s.id("asks"))).await;
        closed_by_itself();
        work(s.shell.closed(s.id("ask"))).await;
        assert!(s.over().is_empty() && s.hides("ask"));
        // Told twice, as when the shell closed it.
        work(s.shell.closed(s.id("ask"))).await;
        assert!(s.hides("ask"));

        let must = vec![(Prop::MustAnswer, Value::Bool(true))];
        let s = form_page(overlaid(must), "set 2 label=\"heard\"").await;
        work(s.shell.click(s.id("asks"))).await;
        assert!(s.presses("Escape").await, "the browser is not to close it");
        assert_eq!(s.over(), ["ask"]);
        s.doc.borrow_mut().staged.over.clear();
        work(s.shell.closed(s.id("ask"))).await;
        assert_eq!(s.over(), ["ask"]);
        assert_eq!(s.has_focus().as_deref(), Some("why"));
        work(s.shell.click(s.id("yes"))).await;
        assert!(s.over().is_empty());
        assert_eq!(s.shell.driver().unwrap().calls(), 2);
    });
}

// ---- the quiet time of a text input ---------------------------------------------------------

/// A page of an input `find` (2) that reports each edit once the user paused for `quiet`
/// milliseconds, and a clickable box `act` (3).
fn paused(quiet: u32) -> Vec<Desc> {
    vec![
        keyed(
            Element::TextInput,
            "find",
            vec![
                (Prop::Report, Value::Report(Report::Edit)),
                (Prop::QuietTime, Value::Count(quiet)),
            ],
            DescContent::Text(String::new()),
        ),
        keyed(
            Element::Box,
            "act",
            vec![(Prop::Clickable, Value::Bool(true))],
            DescContent::Children(vec![]),
        ),
    ]
}

impl Setup {
    /// The clock says `ms`.
    fn at(&self, ms: u64) {
        self.platform.now.set(Some(Duration::from_millis(ms)));
    }

    /// How long each timer that runs was asked for, in milliseconds.
    fn timers(&self) -> Vec<u128> {
        let timers = self.platform.link.timers.borrow();
        let run = timers.iter().filter(|(_, timer)| !timer.is_closed());
        run.map(|(time, _)| time.as_millis()).collect()
    }

    /// How often the guest was called.
    fn calls(&self) -> u64 {
        self.shell.driver().unwrap().calls()
    }
}

#[test]
fn typing_has_one_timer_and_the_guest_hears_of_it_once_the_user_paused() {
    run(async {
        let s = form_page(paused(300), "set 2 label=\"heard\"").await;
        s.at(1000);
        assert!(s.shell.act(Action::Focus(s.id("find"))).is_none());
        let timer = s.types("find", "a").expect("a timer");
        let timer = tokio::task::spawn_local(timer);
        until("it runs", || s.timers() == [300]).await;
        s.at(1200);
        assert!(s.types("find", "ab").is_none(), "it runs already");
        // It passes: the user typed since, so it goes on for what is left.
        s.at(1300);
        s.platform.link.time_passes();
        until("it goes on", || s.timers() == [200]).await;
        assert_eq!(s.calls(), 1, "the start");
        s.at(1500);
        s.platform.link.time_passes();
        timer.await.unwrap();
        assert_eq!(s.calls(), 2);
        assert_eq!(s.attr("find", "aria-label").as_deref(), Some("heard"));
        // What is typed next has a timer of its own, and leaving the input needs none.
        let timer = s.types("find", "abc").expect("a timer");
        let timer = tokio::task::spawn_local(timer);
        until("it runs", || s.timers() == [300]).await;
        work(s.shell.act(Action::Blur)).await;
        assert_eq!(s.calls(), 3);
        s.at(1800);
        s.platform.link.time_passes();
        timer.await.unwrap();
        assert_eq!((s.calls(), s.timers()), (3, vec![]));
    });
}

#[test]
fn a_report_that_is_due_does_not_wait_for_the_guest_that_is_busy_with_another() {
    run(async {
        let s = form_page(paused(300), "set 2 label=\"heard\"").await;
        s.at(0);
        assert!(s.shell.act(Action::Focus(s.id("find"))).is_none());
        // Never asked for: the page's next edit finds the first one overdue.
        drop(s.types("find", "a").expect("a timer"));
        s.at(400);
        let all = s.types("find", "ab").expect("the guest runs, and a timer");
        let all = tokio::task::spawn_local(all);
        until("the first was sent", || s.calls() == 2).await;
        assert_eq!(s.timers(), [300]);
        s.at(700);
        s.platform.link.time_passes();
        all.await.unwrap();
        assert_eq!(s.calls(), 3);
    });
}

/// A page of an input `name` that waits for a quiet time, run by its server.
fn pausing_page(_: &PageArgs, _: &mut Window, _: &mut App) -> Result<Div, PageError> {
    Ok(div().child(
        text_input(String::new())
            .id("name")
            .report(rweb::prelude::Report::Edit)
            .quiet_time(Duration::from_millis(300))
            .on_input(|_, _, _| {}),
    ))
}

#[test]
fn a_page_left_while_its_timer_runs_sends_nothing() {
    run(async {
        let tab = Tab::at(PATH, pausing_page);
        let s = tab.live().await;
        s.at(0);
        assert!(s.shell.act(Action::Focus(s.id("name"))).is_none());
        let timer = s.types("name", "A").expect("a timer");
        let timer = tokio::task::spawn_local(timer);
        until("it runs", || s.timers() == [300]).await;
        s.shell.hide();
        s.at(300);
        tab.link().time_passes();
        timer.await.unwrap();
        assert_eq!(tab.link().exchange(), []);
    });
}

#[test]
fn a_page_that_goes_elsewhere_is_told_of_no_report_after() {
    run(async {
        let s = setup(ok_guest(), PATH).await;
        let start = Producer::new(Limits::DEFAULT)
            .render(&Desc::boxed(Props::new(), paused(300)))
            .unwrap()
            .encode();
        let mut out = Vec::new();
        encode_batch(&mut out, BatchKind::Snapshot, &start);
        let go = Command::Navigate {
            target: "/orders/2".into(),
        };
        // It asks once: the answer is an input too.
        let once = "(if (i32.load (i32.const 0)) (then (return (i32.const 0))))
                    (i32.store (i32.const 0) (i32.const 1))";
        let asks = with_request(Vec::new(), 1, go);
        let module = hostile("", &out, once, &asks, MEMORY);
        let boot = boot_with(&s, &[Capability::Navigator], &module);
        s.shell.boot(Some(&boot), PATH).unwrap().await;
        s.at(0);
        let (find, act) = (NodeId::new(2).unwrap(), NodeId::new(3).unwrap());
        assert!(s.shell.act(Action::Focus(find)).is_none());
        let clicked = s.shell.click(act).expect("the guest runs");
        let text = "a".to_owned();
        let timer = s.shell.act(Action::Edit { node: find, text });
        let timer = tokio::task::spawn_local(timer.expect("a timer"));
        until("it runs", || s.timers() == [300]).await;
        clicked.await;
        assert_eq!(s.shell.state(), ShellState::Leaving("/orders/2".into()));
        let calls = s.calls();
        s.at(300);
        s.platform.link.time_passes();
        timer.await.unwrap();
        assert_eq!(s.calls(), calls);
    });
}

// ---- a page that changes by itself ----------------------------------------------------------

/// What the watching pages of the tests show, by the id in their path.
static BOARDS: Mutex<BTreeMap<u64, tokio::sync::watch::Sender<u32>>> = Mutex::new(BTreeMap::new());

/// The board of page `id`.
fn board(id: u64) -> tokio::sync::watch::Sender<u32> {
    let mut boards = BOARDS.lock().unwrap();
    let new = || tokio::sync::watch::Sender::new(0);
    boards.entry(id).or_insert_with(new).clone()
}

/// What a watching page has of its board, and how often it was clicked.
struct Watched {
    shown: u32,
    clicks: u32,
    watching: bool,
}

/// Shows its board's number, its clicks, and an input that waits for a quiet time.
fn watching_page(args: &PageArgs, window: &mut Window, cx: &mut App) -> Result<Div, PageError> {
    let board = board(args.route_param("id")?);
    let state = window.use_keyed_state("shown", cx, |_, _| Watched {
        shown: 0,
        clicks: 0,
        watching: false,
    });
    if !state.update(cx, |s, _| std::mem::replace(&mut s.watching, true)) {
        let state = state.clone();
        cx.spawn(async move |cx| {
            let mut number = board.subscribe();
            while rweb::watch(number.changed()).await.is_ok() {
                let now = *number.borrow_and_update();
                state.update(cx, |s, cx| {
                    s.shown = now;
                    cx.notify();
                });
            }
        })
        .detach();
    }
    let (shown, clicks) = {
        let s = state.read(cx);
        (s.shown.to_string(), s.clicks.to_string())
    };
    Ok(v_flex()
        .id("root")
        .child(div().id("number").child(shown))
        .child(div().id("clicks").child(clicks))
        .child(
            text_input(String::new())
                .id("name")
                .report(rweb::prelude::Report::Edit)
                .quiet_time(Duration::from_millis(300))
                .on_input(|_, _, _| {}),
        )
        .child(div().id("add").child("Add").on_click(move |_, _, cx| {
            state.update(cx, |s, cx| {
                s.clicks += 1;
                cx.notify();
            });
        })))
}

impl TestLink {
    /// The place each held request said its client was at.
    fn held(&self) -> Vec<(String, String)> {
        let place = |r: &Sent| {
            let wait = r.header(HEADER_WAIT)?.to_owned();
            Some((wait, r.header(HEADER_TAKEN)?.to_owned()))
        };
        self.posts(false).iter().filter_map(place).collect()
    }

    /// The numbers of the events requests.
    fn numbers(&self) -> Vec<String> {
        let number = |r: &Sent| Some(r.header(HEADER_SEQ)?.to_owned());
        self.posts(false).iter().filter_map(number).collect()
    }
}

fn place(wait: &str, taken: &str) -> (String, String) {
    (wait.to_owned(), taken.to_owned())
}

#[test]
fn a_page_that_watches_its_server_changes_with_no_event() {
    run(async {
        let tab = Tab::at("/orders/901/actions", watching_page);
        let s = tab.load().await;
        // The work of a page that watches goes on for as long as the page does.
        let work = tokio::task::spawn_local(s.boot());
        until("it holds a request", || tab.link().held().len() == 1).await;
        assert_eq!(tab.link().held(), [place("1", "0")]);
        assert!(matches!(s.shell.state(), ShellState::Running(_)));
        let attached = s.doc.borrow().attached();
        board(901).send(5).unwrap();
        until("the number shows", || s.number() == "5").await;
        assert_eq!(s.doc.borrow().attached(), attached, "the same nodes");
        assert_eq!(tab.link().numbers(), ["1"], "nothing was sent for it");
        until("it holds the next", || tab.link().held().len() == 2).await;
        assert_eq!(tab.link().held()[1], place("1", "1"));
        // What the user does goes up beside it, and nothing else has to run the page for that.
        assert!(s.shell.click(s.id("add")).is_none());
        let clicks = || {
            let d = s.doc.borrow();
            d.text(d.element("clicks"))
        };
        until("the click shows", || clicks() == "1").await;
        assert_eq!(tab.link().numbers(), ["1", "2"]);
        until("it holds the next", || tab.link().held().len() == 3).await;
        assert_eq!(tab.link().held()[2], place("2", "1"));
        // A report that waited for its quiet time goes up too.
        s.at(0);
        assert!(s.shell.act(Action::Focus(s.id("name"))).is_none());
        let timer = s.types("name", "A").expect("a timer");
        let timer = tokio::task::spawn_local(timer);
        until("it runs", || s.timers().contains(&300)).await;
        s.at(300);
        tab.link().time_passes();
        timer.await.unwrap();
        until("it is told", || tab.link().numbers().len() == 3).await;
        // Left, the page is over at its server, and with it the work.
        s.shell.hide();
        work.await.unwrap();
        assert_eq!(s.shell.state(), ShellState::Left);
        for leave in tab.link().leaving.take() {
            leave.await.unwrap();
        }
        assert_eq!(tab.server.live_pages().await, 0);
    });
}

#[test]
fn a_page_that_does_not_show_holds_no_request_until_it_does() {
    run(async {
        let tab = Tab::at("/orders/902/actions", watching_page);
        let s = tab.load().await;
        // It is opened in a tab behind another.
        s.shell.set_shown(false);
        let work = tokio::task::spawn_local(s.boot());
        until("it runs", || tab.link().numbers() == ["1"]).await;
        // An answer that is still on its way would bring what changed meanwhile.
        until("it is answered", || tab.link().answered.get() == 1).await;
        board(902).send(7).unwrap();
        tab.server.live_pages().await;
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        assert!(tab.link().held().is_empty());
        assert_eq!(s.number(), "0");
        // Then its tab comes to the front.
        s.shell.set_shown(true);
        until("the number shows", || s.number() == "7").await;
        assert_eq!(tab.link().held()[0], place("1", "0"));
        s.shell.hide();
        work.await.unwrap();
    });
}

// ---- a long answer --------------------------------------------------------------------------

/// Whether what the work of a page waits for is there.
struct Woken(AtomicBool);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// The records of an answer: `outputs`, then its end.
fn answer(outputs: &[Vec<u8>]) -> VecDeque<Vec<u8>> {
    let outputs = outputs.iter().cloned().map(AnswerRecord::Output);
    let records = outputs.chain([AnswerRecord::End { busy: false }]);
    let encoded = records.map(|r| {
        let mut bytes = Vec::new();
        r.encode(&mut bytes);
        bytes
    });
    encoded.collect()
}

/// An answer that is there at once, in one piece.
fn whole(records: &VecDeque<Vec<u8>>) -> Fate {
    Fate::Instead {
        status: 200,
        media: MEDIA_OUTPUT,
        bytes: records.iter().flatten().copied().collect(),
        ends: true,
    }
}

/// An output that has the page of [`Tab::canned`] show `n`.
fn shows(n: u32) -> Vec<u8> {
    let ops = rweb_view::parse_ops(&format!("text 2 \"{n}\"")).unwrap();
    let mut out = Vec::new();
    encode_batch(&mut out, BatchKind::Patch, &rweb_view::encode(&ops));
    out
}

/// An output whose patch the page refuses at its last operation.
fn refused() -> Vec<u8> {
    let ops = rweb_view::parse_ops("text 2 \"refused\"\nremove 99").unwrap();
    let mut out = Vec::new();
    encode_batch(&mut out, BatchKind::Patch, &rweb_view::encode(&ops));
    out
}

impl Tab {
    /// Loads a page that shows `0` and may read its own origin. Its server is not asked for
    /// anything: every answer is one the test wrote, so nothing here waits for another thread.
    async fn canned(&self) -> Setup {
        let s = self.load().await;
        let mut stream = FrameEncoder::new(StreamFlags::NONE);
        for f in [
            Frame::RouteHeader(RouteHeader {
                target: ACTIONS.into(),
                capabilities: CapabilityMask::EMPTY.with(Capability::OriginHttp),
            }),
            Frame::FirstFramePlain(snapshot_batch("0")),
            names("a-page"),
        ] {
            stream.push(&f).unwrap();
        }
        self.link().next_is(Fate::Instead {
            status: 200,
            media: MEDIA_FRAME,
            bytes: stream.take_bytes(),
            ends: true,
        });
        s.tasks_wait();
        s
    }

    /// The same, live.
    async fn canned_live(&self) -> Setup {
        let s = self.canned().await;
        assert!(s.one_task(&mut s.boot()), "no other task is needed");
        s
    }
}

impl Setup {
    /// The browser's later tasks begin when the test says so.
    fn tasks_wait(&self) {
        self.platform.tasks.replace(Some(VecDeque::new()));
    }

    /// How many later tasks were asked for and did not begin.
    fn tasks(&self) -> usize {
        self.platform.tasks.borrow().as_ref().unwrap().len()
    }

    /// The next of them begins.
    fn next_begins(&self) {
        let next = self
            .platform
            .tasks
            .borrow_mut()
            .as_mut()
            .unwrap()
            .pop_front();
        let begun = next.expect("a task was asked for").send(());
        begun.expect("the page waits for it");
    }

    /// What the browser does with `work` of the page in one task: it goes on for as long as what
    /// that waits for is there, or comes with a promise that is kept already. Returns whether it is
    /// over. The browser draws, and hears the user, after it.
    fn one_task(&self, work: &mut LocalFuture<()>) -> bool {
        let woken = Arc::new(Woken(AtomicBool::new(true)));
        let waker = Waker::from(woken.clone());
        while woken.0.swap(false, Ordering::SeqCst) {
            let polled = work.as_mut().poll(&mut Context::from_waker(&waker));
            if polled.is_ready() {
                return true;
            }
            let kept = self.platform.link.promises.take();
            kept.into_iter().for_each(Waker::wake);
        }
        false
    }

    /// Its whole text.
    fn text(&self) -> String {
        let d = self.doc.borrow();
        d.nodes[0].children.iter().map(|n| d.text(*n)).collect()
    }

    /// What the page shows after each task `work` takes, until it is over or waits for something
    /// else.
    fn shown_by_task(&self, work: &mut LocalFuture<()>) -> Vec<String> {
        let mut shown = Vec::new();
        loop {
            let over = self.one_task(work);
            shown.push(self.text());
            assert!(self.tasks() <= usize::from(!over), "one at a time");
            if self.tasks() == 0 {
                return shown;
            }
            self.next_begins();
        }
    }

    /// The user clicks the page, which runs nothing yet.
    fn clicked(&self) -> LocalFuture<()> {
        self.shell.click(NodeId::new(1).unwrap()).expect("it runs")
    }
}

#[test]
fn the_browser_has_its_thread_between_two_outputs_of_a_long_answer() {
    run(async {
        let tab = Tab::new();
        let s = tab.canned_live().await;
        let records = answer(&[shows(1), shows(2), shows(3)]);
        tab.link().next_is(whole(&records));
        assert_eq!(s.shown_by_task(&mut s.clicked()), ["1", "2", "3"]);
        // In pieces that are there when they are asked for it is no other answer: to wait for a
        // promise that is kept already is not to give the thread back.
        tab.link().next_is(Fate::Pieces(records));
        assert_eq!(s.shown_by_task(&mut s.clicked()), ["1", "2", "3"]);
        assert_eq!(tab.link().numbers(), ["1", "2"]);
    });
}

#[test]
fn an_answer_of_one_turn_takes_no_other_task_of_the_browser() {
    run(async {
        let tab = Tab::new();
        // The first frame too: it is there, and the page takes input, in the task that began it.
        let s = tab.canned().await;
        assert!(s.one_task(&mut s.boot()));
        assert_eq!(s.text(), "0");
        assert_eq!(s.platform.interactive.get(), 1);
        for (n, records) in [
            (1, answer(&[shows(1)])),
            (1, answer(&[])),
            (2, answer(&[shows(2)])),
        ] {
            for fate in [whole(&records), Fate::Pieces(records.clone())] {
                tab.link().next_is(fate);
                assert!(s.one_task(&mut s.clicked()));
                assert_eq!(s.text(), n.to_string());
            }
        }
        assert_eq!(s.tasks(), 0);
    });
}

#[test]
fn an_answer_that_draws_nothing_for_long_leaves_the_browser_its_thread() {
    run(async {
        let tab = Tab::new();
        let s = tab.canned_live().await;
        // Records of no bytes, whose tag a later version may give a meaning.
        let mut records = VecDeque::from([[7, 0].repeat(TURN_BYTES / 2), [7, 0].repeat(8)]);
        records.extend(answer(&[shows(1)]));
        tab.link().next_is(Fate::Pieces(records));
        assert_eq!(s.shown_by_task(&mut s.clicked()), ["0", "1"]);
    });
}

#[test]
fn what_the_user_does_between_two_turns_of_an_answer_goes_up_in_order_with_the_next_request() {
    run(async {
        let tab = Tab::new();
        let s = tab.canned_live().await;
        tab.link().next_is(whole(&answer(&[shows(1), shows(2)])));
        tab.link().next_is(whole(&answer(&[shows(3)])));
        let mut work = s.clicked();
        assert!(!s.one_task(&mut work));
        assert_eq!(s.text(), "1");
        // The page runs already: nothing else has to run it for what the user does.
        let nodes = [2, 1, 2].map(|n| NodeId::new(n).unwrap());
        for node in nodes {
            assert!(s.shell.click(node).is_none());
        }
        assert!(!s.one_task(&mut work));
        assert_eq!(
            (s.text().as_str(), s.tasks()),
            ("1", 1),
            "the turn is not over"
        );
        assert_eq!(tab.link().numbers(), ["1"], "one request at a time");
        s.next_begins();
        assert!(s.one_task(&mut work));
        assert_eq!(s.text(), "3");
        assert_eq!(tab.link().exchange(), [one("1", 1), one("2", 3)]);
        assert_eq!(tab.link().told(), nodes.map(|node| Event::Click { node }));
    });
}

#[test]
fn a_page_left_between_two_turns_of_an_answer_takes_no_more_of_it() {
    run(async {
        for pieces in [false, true] {
            let tab = Tab::new();
            let s = tab.canned_live().await;
            let read = Command::OriginGet {
                path: "/orders/1".into(),
            };
            let records = answer(&[shows(1), with_request(shows(2), 1, read), shows(3)]);
            tab.link().next_is(match pieces {
                false => whole(&records),
                true => Fate::Pieces(records),
            });
            let mut work = s.clicked();
            assert!(!s.one_task(&mut work));
            assert_eq!(s.text(), "1");
            let calls = s.doc.borrow().calls.len();
            s.shell.hide();
            // The browser may begin the task in a page that is gone, or in one it keeps.
            s.next_begins();
            assert!(s.one_task(&mut work));
            assert_eq!(s.shell.state(), ShellState::Left);
            assert_eq!(s.doc.borrow().calls.len(), calls, "the page is not touched");
            assert!(
                s.platform.fetches.borrow().is_empty(),
                "nothing is asked for"
            );
            assert_eq!(
                (tab.link().leaves(), tab.link().numbers()),
                (1, vec!["1".into()])
            );
            assert_eq!(s.tasks(), 0);
        }
    });
}

#[test]
fn a_refused_patch_and_the_view_that_makes_it_good_show_in_one_task() {
    run(async {
        let tab = Tab::new();
        let s = tab.canned_live().await;
        let records = answer(&[refused(), snapshot("4"), refused(), shows(5), snapshot("6")]);
        tab.link().next_is(whole(&records));
        assert_eq!(s.shown_by_task(&mut s.clicked()), ["4", "6"]);
        tab.link().next_is(Fate::Pieces(records));
        assert_eq!(s.shown_by_task(&mut s.clicked()), ["4", "6"]);
        assert_eq!(
            tab.link().exchange(),
            [one("1", 1), one("2", 1)],
            "nothing is asked for again"
        );
        // Not so where more bytes than a turn has come before that view is whole: until then the
        // page stays as it was.
        let mut records = VecDeque::from([AnswerRecord::Output(refused()).to_bytes()]);
        records.push_back([7, 0].repeat(TURN_BYTES / 2));
        records.extend(answer(&[snapshot("7")]));
        tab.link().next_is(Fate::Pieces(records));
        assert_eq!(s.shown_by_task(&mut s.clicked()), ["6", "7"]);
    });
}

#[test]
fn an_answer_that_takes_long_to_show_is_shown_to_its_end() {
    run(async {
        let tab = Tab::new();
        let s = tab.canned_live().await;
        let records = answer(&[shows(1), shows(2), shows(3)]);
        tab.link().next_is(Fate::Pieces(records));
        let mut work = s.clicked();
        for n in ["1", "2"] {
            assert!(!s.one_task(&mut work));
            assert_eq!(s.text(), n);
            // Each turn takes the browser as long as an answer is waited for.
            tab.link().time_passes();
            s.next_begins();
        }
        assert!(s.one_task(&mut work));
        assert_eq!(s.text(), "3");
        assert_eq!(tab.link().numbers(), ["1"], "it is not asked for again");
        // So is what the page draws by itself.
        tab.link().next_is(whole(&watching(&[])));
        let held = watching(&[shows(4), shows(5), shows(6)]);
        tab.link().next_is(Fate::Pieces(held));
        tab.link().next_is(silence());
        let mut work = s.clicked();
        for n in ["4", "5"] {
            assert!(!s.one_task(&mut work));
            assert_eq!(s.text(), n);
            tab.link().time_passes();
            s.next_begins();
        }
        assert_eq!(s.shown_by_task(&mut work), ["6"]);
        assert_eq!(tab.link().held(), [place("2", "0"), place("2", "3")]);
    });
}

/// The records of an answer of a page that watches something on its server.
fn watching(outputs: &[Vec<u8>]) -> VecDeque<Vec<u8>> {
    let mut records = answer(outputs);
    let mut watches = Vec::new();
    AnswerRecord::Watching.encode(&mut watches);
    records.push_front(watches);
    records
}

/// An answer of which nothing comes.
fn silence() -> Fate {
    Fate::Instead {
        status: 200,
        media: MEDIA_OUTPUT,
        bytes: Vec::new(),
        ends: false,
    }
}

#[test]
fn what_a_page_draws_by_itself_is_shown_an_output_a_task() {
    run(async {
        let tab = Tab::new();
        let s = tab.canned_live().await;
        tab.link().next_is(whole(&watching(&[])));
        let held = watching(&[shows(1), shows(2), shows(3)]);
        tab.link().next_is(whole(&held));
        // The next is held in its turn, and nothing comes.
        tab.link().next_is(silence());
        let mut work = s.clicked();
        assert_eq!(s.shown_by_task(&mut work), ["1", "2", "3"]);
        assert_eq!(tab.link().held(), [place("1", "0"), place("1", "3")]);
        // What the user does goes up at once.
        tab.link().next_is(whole(&answer(&[shows(4)])));
        assert!(s.shell.click(NodeId::new(1).unwrap()).is_none());
        assert_eq!(s.shown_by_task(&mut work), ["4"]);
        assert_eq!(tab.link().numbers(), ["1", "2"]);
    });
}

#[test]
fn a_held_answer_of_one_turn_takes_no_other_task_of_the_browser() {
    run(async {
        let tab = Tab::new();
        let s = tab.canned_live().await;
        tab.link().next_is(whole(&watching(&[])));
        // One after the other, each shown and the next asked for in the task that brought it.
        for n in [1, 3] {
            tab.link().next_is(whole(&watching(&[shows(n)])));
            tab.link().next_is(Fate::Pieces(watching(&[shows(n + 1)])));
        }
        tab.link().next_is(silence());
        assert_eq!(s.shown_by_task(&mut s.clicked()), ["4"]);
        let places = ["0", "1", "2", "3", "4"].map(|taken| place("1", taken));
        assert_eq!(tab.link().held(), places);
    });
}

#[test]
fn a_click_between_two_turns_of_a_held_answer_goes_up_next_and_says_what_was_shown() {
    run(async {
        let tab = Tab::new();
        let s = tab.canned_live().await;
        tab.link().next_is(whole(&watching(&[])));
        tab.link().next_is(whole(&watching(&[shows(1), shows(2)])));
        // The server draws it again whole: the client is not where the server is.
        tab.link().next_is(whole(&answer(&[snapshot("3")])));
        let mut work = s.clicked();
        assert!(!s.one_task(&mut work));
        assert_eq!(s.text(), "1");
        assert!(s.shell.click(NodeId::new(1).unwrap()).is_none());
        s.next_begins();
        assert_eq!(s.shown_by_task(&mut work), ["3"]);
        let sent = tab.link().posts(false);
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[2].header(HEADER_SEQ), Some("2"));
        assert_eq!(sent[2].header(HEADER_TAKEN), Some("1"));
    });
}

// ---- a page's timers ------------------------------------------------------------------------

/// A count that goes up every second once `every` was clicked and until `stop` is, and by ten when
/// the ten seconds pass that a click on `late` starts.
#[derive(Default)]
struct Ticking {
    count: u32,
    every: Option<rweb::timer::Every>,
}

fn ticking_page(_: &PageArgs, window: &mut Window, cx: &mut App) -> Result<Div, PageError> {
    let state = window.use_keyed_state("ticking", cx, |_, _| Ticking::default());
    let shown = state.read(cx).count.to_string();
    let (every, late, stop) = (state.clone(), state.clone(), state);
    let add = |state: &Entity<Ticking>, cx: &mut rweb::prelude::AsyncApp, n: u32| {
        state.update(cx, |s, cx| {
            s.count += n;
            cx.notify();
        });
    };
    Ok(v_flex()
        .id("root")
        .child(div().id("number").child(shown))
        .child(div().id("every").on_click(move |_, _, cx| {
            let ticks = rweb::timer::every(Duration::from_secs(1));
            let state = every.clone();
            state.update(cx, |s, _| s.every = Some(ticks.clone()));
            cx.spawn(async move |cx| {
                while ticks.next().await.is_ok() {
                    add(&state, cx, 1);
                }
            })
            .detach();
        }))
        .child(div().id("late").on_click(move |_, _, cx| {
            let state = late.clone();
            cx.spawn(async move |cx| {
                if rweb::timer::after(Duration::from_secs(10)).await.is_ok() {
                    add(&state, cx, 10);
                }
            })
            .detach();
        }))
        .child(div().id("stop").on_click(move |_, _, cx| {
            stop.update(cx, |s, _| {
                if let Some(ticks) = s.every.take() {
                    ticks.stop();
                }
            });
        })))
}

impl Setup {
    /// The user clicks `key`, and what the shell does about it goes on by itself: the page's
    /// clock is part of it.
    fn clicks_on(&self, key: &str) {
        if let Some(work) = self.shell.click(self.id(key)) {
            tokio::task::spawn_local(work);
        }
    }

    /// The clock says `ms`, and what waited for that goes on.
    fn passes(&self, ms: u64) {
        self.at(ms);
        self.platform.link.time_passes();
    }
}

#[test]
fn a_page_its_server_runs_is_called_when_its_timer_comes_until_it_stops_it() {
    run(async {
        let tab = Tab::at(PATH, ticking_page);
        let s = tab.live().await;
        s.at(0);
        s.clicks_on("every");
        until("the clock runs", || s.timers() == [1000]).await;
        assert_eq!(tab.link().exchange(), [one("1", 1)]);
        for (ms, shown) in [(1000, "1"), (2000, "2")] {
            s.passes(ms);
            until("the page heard", || s.number() == shown).await;
            until("the clock goes on", || s.timers() == [1000]).await;
        }
        let timer = NonZeroU32::new(1).unwrap();
        assert_eq!(tab.link().told(), [Event::Timer { timer }]);
        // An ordinary events request each, and none in between.
        assert_eq!(tab.link().exchange().len(), 3);
        s.clicks_on("stop");
        until("its server heard", || tab.link().exchange().len() >= 4).await;
        s.passes(9000);
        until("the clock stops", || s.timers().is_empty()).await;
        assert_eq!(s.number(), "2");
    });
}

#[test]
fn a_page_out_of_sight_is_called_once_when_it_is_shown_again() {
    run(async {
        let tab = Tab::at(PATH, ticking_page);
        let s = tab.live().await;
        s.at(0);
        s.clicks_on("every");
        until("the clock runs", || s.timers() == [1000]).await;
        assert!(s.shell.set_shown(false).is_none(), "nothing to do");
        for ms in [1000, 2000, 9500] {
            s.passes(ms);
            tokio::task::yield_now().await;
        }
        until("the clock stops", || s.timers().is_empty()).await;
        assert_eq!((s.number().as_str(), tab.link().exchange().len()), ("0", 1));
        let back = s.shell.set_shown(true).expect("its time came meanwhile");
        tokio::task::spawn_local(back);
        until("the page heard", || s.number() == "1").await;
        assert_eq!(tab.link().exchange().len(), 2);
        // And from there it goes on.
        until("the clock goes on", || s.timers() == [1000]).await;
        s.passes(10_500);
        until("the page heard", || s.number() == "2").await;
    });
}

#[test]
fn a_page_loaded_out_of_sight_has_its_timers_wait() {
    run(async {
        let tab = Tab::at(PATH, ticking_page);
        let s = tab.load().await;
        assert!(s.shell.set_shown(false).is_none(), "no page runs yet");
        s.boot().await;
        s.at(0);
        // A script of the document may click there, and nobody sees it.
        s.clicks("every").await;
        assert_eq!(s.timers(), []);
        s.at(1000);
        let shown = s.shell.set_shown(true).expect("its time came");
        tokio::task::spawn_local(shown);
        until("the page heard", || s.number() == "1").await;
    });
}

#[test]
fn there_is_one_clock_which_looks_again_for_what_is_due_sooner() {
    run(async {
        let tab = Tab::at(PATH, ticking_page);
        let s = tab.live().await;
        s.at(0);
        s.clicks_on("late");
        until("the clock runs", || s.timers() == [10_000]).await;
        s.at(500);
        s.clicks_on("every");
        until("it waits for the sooner one", || s.timers() == [1000]).await;
        s.passes(1500);
        until("the page heard", || s.number() == "1").await;
        until("the clock goes on", || s.timers() == [1000]).await;
        // What is due together goes together.
        s.passes(10_500);
        until("the page heard of both", || s.number() == "12").await;
        assert_eq!(tab.link().told().len(), 2);
    });
}

#[test]
fn a_page_that_goes_has_no_clock_after() {
    run(async {
        let tab = Tab::at(PATH, ticking_page);
        let s = tab.live().await;
        s.at(0);
        s.clicks_on("every");
        until("the clock runs", || s.timers() == [1000]).await;
        s.shell.hide();
        s.passes(1000);
        until("the clock stops", || s.timers().is_empty()).await;
        assert_eq!(tab.link().exchange().len(), 1);
    });
}

// ---- keys -----------------------------------------------------------------------------------

/// The page of [`disclosed`], with a key for the clickable box `act` and one for the disclosure
/// `toggle`, and a text input `note` (10).
fn bound() -> Vec<Desc> {
    let mut children = disclosed(Report::Submit);
    for (child, key) in [(0, "?"), (3, "secondary-enter")] {
        let key = Value::String(key.to_owned());
        children[child].props.set(Prop::Shortcut, key).unwrap();
    }
    children.push(keyed(
        Element::TextInput,
        "note",
        vec![],
        DescContent::Text(String::new()),
    ));
    children
}

#[test]
fn a_key_the_page_bound_names_its_node_before_the_page_runs_and_after() {
    run(async {
        let s = form_setup(bound(), bound(), "text 9 \"heard\"").await;
        let key = |key: &str, secondary: bool| {
            s.shell.shortcut(&Keystroke {
                key,
                secondary,
                ..Keystroke::default()
            })
        };
        let (toggle, act) = (s.id("toggle"), s.id("act"));
        // Without the shell nothing takes a key, and the elements say which they are.
        assert_eq!(key("?", false), None);
        assert_eq!(
            s.attr("act", "aria-keyshortcuts").as_deref(),
            Some("Control+Enter Meta+Enter")
        );
        let boot = s.shell.boot(s.page.boot.as_deref(), PATH).unwrap();
        let bound = || {
            assert_eq!(key("?", false), Some(toggle));
            assert_eq!(key("Enter", true), Some(act));
            assert_eq!(key("Enter", false), None);
        };
        bound();
        boot.await;
        bound();
        // Where the user types, only a key that types nothing is one.
        assert!(s.shell.act(Action::Focus(s.id("note"))).is_none());
        assert_eq!(key("?", false), None);
        assert_eq!(key("Enter", true), Some(act));
        assert!(s.shell.act(Action::Blur).is_none());
        work(s.shell.click(act)).await;
        bound();
    });
}

#[test]
fn a_page_that_takes_its_key_away_has_it_no_more() {
    run(async {
        let s = form_page(
            bound(),
            "clear 8 shortcut\nset 2 shortcut=\"secondary-enter\"",
        )
        .await;
        let key = || {
            s.shell.shortcut(&Keystroke {
                key: "Enter",
                secondary: true,
                ..Keystroke::default()
            })
        };
        assert_eq!(key(), Some(s.id("act")));
        work(s.shell.click(s.id("act"))).await;
        assert_eq!(key(), Some(s.id("toggle")));
        assert_eq!(s.attr("act", "aria-keyshortcuts"), None);
        assert_eq!(
            s.attr("toggle", "aria-keyshortcuts").as_deref(),
            Some("Control+Enter Meta+Enter")
        );
    });
}

// ---- a page that changes by itself, what it shows over itself, and its timers ---------------

/// Shows its board's number, and one more each second since that changed; a dialog the user opens is
/// over it.
fn reminding_page(args: &PageArgs, window: &mut Window, cx: &mut App) -> Result<Div, PageError> {
    let board = board(args.route_param("id")?);
    let state = window.use_keyed_state("shown", cx, |_, _| (0, false));
    if !state.update(cx, |s, _| std::mem::replace(&mut s.1, true)) {
        let state = state.clone();
        cx.spawn(async move |cx| {
            let mut number = board.subscribe();
            if rweb::watch(number.changed()).await.is_err() {
                return;
            }
            let now = *number.borrow_and_update();
            let add = |cx: &mut rweb::prelude::AsyncApp, n: u32| {
                state.update(cx, |s, cx| {
                    s.0 += n;
                    cx.notify();
                });
            };
            add(cx, now);
            let ticks = rweb::timer::every(Duration::from_secs(1));
            let state = state.clone();
            cx.spawn(async move |cx| {
                while ticks.next().await.is_ok() {
                    state.update(cx, |s, cx| {
                        s.0 += 1;
                        cx.notify();
                    });
                }
            })
            .detach();
            // It goes on watching, and is never told again.
            let _ = rweb::watch(number.changed()).await;
        })
        .detach();
    }
    let shown = state.read(cx).0.to_string();
    Ok(v_flex()
        .id("root")
        .child(div().id("number").child(shown))
        .child(rweb::prelude::disclosure("sure", false).id("ask"))
        .child(
            rweb::prelude::dialog()
                .id("sure")
                .child(rweb::prelude::button().id("no").closes().child("No")),
        ))
}

#[test]
fn what_comes_by_itself_leaves_a_dialog_open_and_can_start_a_timer() {
    run(async {
        let tab = Tab::at("/orders/903/actions", reminding_page);
        let s = tab.load().await;
        s.at(0);
        let work = tokio::task::spawn_local(s.boot());
        until("it holds a request", || tab.link().held().len() == 1).await;
        // The user has a dialog open when the page changes.
        assert!(s.shell.click(s.id("ask")).is_none());
        let asked = || (s.over(), s.has_focus());
        let open = (vec!["sure".to_owned()], Some("no".to_owned()));
        assert_eq!(asked(), open);
        board(903).send(5).unwrap();
        until("the number shows", || s.number() == "5").await;
        assert_eq!(asked(), open, "it stays, and so does the focus");
        assert_eq!(tab.link().numbers(), ["1"], "nothing was sent for it");
        // The timer that change started comes, while a request is held.
        for (ms, shown) in [(1000, "6"), (2000, "7")] {
            until("it runs", || s.timers().contains(&1000)).await;
            s.passes(ms);
            until("the page heard", || s.number() == shown).await;
            assert_eq!(asked(), open);
        }
        let timer = NonZeroU32::new(1).unwrap();
        assert_eq!(tab.link().told(), [Event::Timer { timer }]);
        assert_eq!(tab.link().numbers(), ["1", "2", "3"], "one request each");
        // Out of sight it leaves no request and is not called; then it is, once.
        s.shell.set_shown(false);
        s.passes(9000);
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        assert_eq!(s.number(), "7");
        if let Some(back) = s.shell.set_shown(true) {
            tokio::task::spawn_local(back);
        }
        until("the page heard", || s.number() == "8").await;
        assert_eq!(tab.link().numbers(), ["1", "2", "3", "4"]);
        // Left, all of it is over.
        s.shell.hide();
        work.await.unwrap();
        assert_eq!(s.shell.state(), ShellState::Left);
    });
}
