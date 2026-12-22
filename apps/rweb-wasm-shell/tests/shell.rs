//! The shell, natively: the example's server writes the page (its HTML, its boot data), a
//! recording stands in for the DOM (built from that HTML as a browser's parser builds it, so
//! node identity can be watched), and the guest runs on the native engine, the real example
//! guest built once per test process or a hostile one written as WebAssembly text. Only the
//! browser glue (`src/web.rs`, the worker) is not run here; `tools/rweb-bench --shell-check`
//! runs it in Chrome.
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
use rweb_view::vocab::Report;
use rweb_view::{
    Action, BatchKind, ControlValue, Desc, DescContent, Element, Limits, NodeId, NodeKind,
    Producer, Prop, Props, Tree, Value, html,
};
use rweb_wasm_shell::dom::{DomItem, DomRead, adoption, fill};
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

/// The example's server, with the shell and `module` as its guest.
fn server(module: Vec<u8>) -> Server {
    let bundle = rweb_example_orders::bundle().unwrap();
    let config = ServerConfig::default()
        .with_shell(shell_files())
        .with_guest(GuestModule::from_bytes(module, &bundle).unwrap());
    Server::new(bundle, config).unwrap()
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
    SetLead(u32),
    SetValue(u32, ControlValue),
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
const TAGS: [&str; 20] = [
    "div", "form", "button", "input", "textarea", "select", "option", "label", "p", "h1", "h2",
    "h3", "h4", "h5", "h6", "strong", "em", "code", "a", "img",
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
}

impl Doc {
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
        self.calls
            .iter()
            .filter(|c| !matches!(c, Call::Adopt(_) | Call::Notice(_) | Call::SetValue(..)))
            .cloned()
            .collect()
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

async fn setup(module: Vec<u8>, path: &str) -> Setup {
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
        let s = setup(example_guest(), PATH).await;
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
        let s = setup(example_guest(), PATH).await;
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
        let s = setup(example_guest(), PATH).await;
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
        let s = setup(example_guest(), PATH).await;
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
        let with = server(example_guest()).router();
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
            let s = setup(example_guest(), PATH).await;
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
        let s = setup(example_guest(), PATH).await;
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
        let s = setup(hostile("(loop (br 0))", &[], "", &[], MEMORY), PATH).await;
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
        let s = setup(example_guest(), PATH).await;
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
        let s = setup(example_guest(), PATH).await;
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
        let s = setup(example_guest(), PATH).await;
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

// ---- controls -------------------------------------------------------------------------------

const FORM: &str = "/orders/1/delivery";
const SAVE: &str = "/_rweb/rpc/orders/save_delivery";

impl Setup {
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

// ---- text, links and images -----------------------------------------------------------------

const ABOUT: &str = "/orders/1/about";

#[test]
fn a_page_of_text_links_and_an_image_is_the_same_elements_in_the_html_the_dom_and_the_tree() {
    run(async {
        let s = setup(example_guest(), ABOUT).await;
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
                ShellState::Running(Takeover::Matched { .. })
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

/// Runs what the shell handed out, if it did.
async fn work(w: Option<LocalFuture<()>>) {
    if let Some(w) = w {
        w.await;
    }
}

#[test]
fn a_form_page_is_the_platform_s_form_in_the_html_the_dom_and_the_tree() {
    run(async {
        let s = setup(example_guest(), FORM).await;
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
                ShellState::Running(Takeover::Matched { .. })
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
        let s = setup(example_guest(), FORM).await;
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
        let s = setup(example_guest(), FORM).await;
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
        let s = setup(example_guest(), FORM).await;
        s.shell.boot(s.page.boot.as_deref(), FORM).unwrap().await;
        let (recipient, save) = (s.id("recipient"), s.id("save"));
        work(s.act(Action::Focus(recipient))).await;
        work(s.types("recipient", "A")).await;
        let answer = s.platform.hold(SAVE);
        let drive = s.act(Action::Enter(recipient)).expect("the guest runs");
        let drive = tokio::task::spawn_local(drive);
        // Until the guest asked the server, and drew that it did.
        while s.platform.calls_to(SAVE) == 0 {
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

/// The page of a guest that draws a form of `children` and answers every input with the patch
/// `ops` (the form is node 1, its children and theirs follow, depth first), its first frame
/// written by the server and taken over.
async fn form_page(children: Vec<Desc>, ops: &str) -> Setup {
    let s = form_setup(children.clone(), children, ops).await;
    s.shell.boot(s.page.boot.as_deref(), PATH).unwrap().await;
    assert!(
        matches!(
            s.shell.state(),
            ShellState::Running(Takeover::Matched { .. })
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
        let s = setup(example_guest(), FORM).await;
        s.shell.boot(s.page.boot.as_deref(), FORM).unwrap().await;
        work(s.types("recipient", "Ada")).await;
        work(s.types("recipient", &"x".repeat(81))).await;
        assert_eq!(s.value("recipient"), "Ada");
    });
}

#[test]
fn a_change_the_guest_s_full_queue_cannot_take_goes_back() {
    run(async {
        let s = setup(example_guest(), FORM).await;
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
                ShellState::Running(Takeover::Replaced { .. })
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
        let s = setup(example_guest(), FORM).await;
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
