//! The shell against a scripted server: what it shows for each kind of page, clicks and tasks
//! on a mounted page changing it in place, refused batches, and boot data it must not start
//! from.

#[path = "../../../crates/rweb-runtime/tests/support/mod.rs"]
mod support;

use std::collections::HashMap;
use std::rc::Rc;

use rweb_protocol::caps::{Capability, CapabilityMask};
use rweb_protocol::frame::StreamFlags;
use rweb_protocol::http;
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use rweb_view::{Limits, NodeId, Tree};
use rweb_wasm_shell::boot::BootError;
use rweb_wasm_shell::dom::{self, DomElement, DomNode};
use rweb_wasm_shell::{Kept, Mount, Shell, ShellState};
use support::*;

/// One call the shell made on the mount.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Call {
    Reset,
    CreateElement(u32),
    CreateText(u32, String),
    Set(u32, &'static str, String),
    Unset(u32, &'static str),
    Text(u32, String),
    Insert(u32, usize, u32),
    Remove(u32),
    Forget(Vec<u32>),
    Root(u32),
}

/// A DOM node as the mount holds it.
#[derive(Debug, Default)]
struct Held {
    /// `Some` for a text node.
    text: Option<String>,
    attrs: Vec<(&'static str, String)>,
    children: Vec<NodeId>,
    parent: Option<NodeId>,
}

/// A DOM in memory, built only by the shell's calls, which it records in order. A call that a
/// real DOM could not make (an unknown node, an index past the children) panics.
#[derive(Debug, Default)]
struct Recorded {
    calls: Vec<Call>,
    nodes: HashMap<NodeId, Held>,
    root: Option<NodeId>,
    errors: Vec<String>,
    notice: Option<String>,
}

impl Recorded {
    fn held(&mut self, node: NodeId) -> &mut Held {
        self.nodes
            .get_mut(&node)
            .unwrap_or_else(|| panic!("node {node} is not in the mount"))
    }

    fn detach(&mut self, node: NodeId) {
        if let Some(parent) = self.held(node).parent.take() {
            self.held(parent).children.retain(|c| *c != node);
        }
        if self.root == Some(node) {
            self.root = None;
        }
    }

    /// What the page shows, as a DOM.
    fn page(&self) -> Option<DomNode> {
        self.root.map(|r| self.build(r))
    }

    fn build(&self, node: NodeId) -> DomNode {
        let h = &self.nodes[&node];
        match &h.text {
            Some(t) => DomNode::Text(t.clone()),
            None => DomNode::Element(DomElement {
                tag: "div",
                attrs: h.attrs.clone(),
                children: h.children.iter().map(|c| self.build(*c)).collect(),
            }),
        }
    }
}

impl Mount for Recorded {
    fn reset(&mut self) {
        self.calls.push(Call::Reset);
        self.nodes.clear();
        self.root = None;
    }

    fn create_element(&mut self, node: NodeId) {
        self.calls.push(Call::CreateElement(node.get()));
        let attrs = vec![("data-rweb-node", node.to_string())];
        assert!(
            self.nodes
                .insert(
                    node,
                    Held {
                        attrs,
                        ..Held::default()
                    }
                )
                .is_none()
        );
    }

    fn create_text(&mut self, node: NodeId, text: &str) {
        self.calls
            .push(Call::CreateText(node.get(), text.to_owned()));
        let text = Some(text.to_owned());
        assert!(
            self.nodes
                .insert(
                    node,
                    Held {
                        text,
                        ..Held::default()
                    }
                )
                .is_none()
        );
    }

    fn set_attribute(&mut self, node: NodeId, name: &'static str, value: &str) {
        self.calls
            .push(Call::Set(node.get(), name, value.to_owned()));
        let attrs = &mut self.held(node).attrs;
        match attrs.iter_mut().find(|(n, _)| *n == name) {
            Some((_, v)) => *v = value.to_owned(),
            None => attrs.push((name, value.to_owned())),
        }
    }

    fn remove_attribute(&mut self, node: NodeId, name: &'static str) {
        self.calls.push(Call::Unset(node.get(), name));
        self.held(node).attrs.retain(|(n, _)| *n != name);
    }

    fn set_text(&mut self, node: NodeId, text: &str) {
        self.calls.push(Call::Text(node.get(), text.to_owned()));
        let held = self.held(node);
        assert!(held.text.is_some(), "node {node} is not a text node");
        held.text = Some(text.to_owned());
    }

    fn insert(&mut self, parent: NodeId, index: usize, child: NodeId) {
        self.calls
            .push(Call::Insert(parent.get(), index, child.get()));
        self.detach(child);
        let p = self.held(parent);
        assert!(p.text.is_none() && index <= p.children.len());
        p.children.insert(index, child);
        self.held(child).parent = Some(parent);
    }

    fn remove(&mut self, node: NodeId) {
        self.calls.push(Call::Remove(node.get()));
        self.detach(node);
    }

    fn forget(&mut self, nodes: &[NodeId]) {
        self.calls
            .push(Call::Forget(nodes.iter().map(|n| n.get()).collect()));
        for n in nodes {
            assert!(
                self.nodes.remove(n).is_some(),
                "node {n} was not in the mount"
            );
        }
    }

    fn set_root(&mut self, node: NodeId) {
        self.calls.push(Call::Root(node.get()));
        self.held(node);
        self.root = Some(node);
    }

    fn show_error(&mut self, message: &str) {
        self.errors.push(message.to_owned());
    }

    fn show_notice(&mut self, notice: Option<&str>) {
        self.notice = notice.map(str::to_owned);
    }
}

/// The DOM the shell's tree should be, its attributes sorted.
fn expected(tree: &Tree, node: NodeId) -> DomNode {
    let n = tree.get(node).unwrap();
    match dom::attrs(n) {
        None => DomNode::Text(n.text().unwrap_or("").to_owned()),
        Some(mut attrs) => {
            attrs.push(("data-rweb-node", node.to_string()));
            attrs.sort();
            DomNode::Element(DomElement {
                tag: "div",
                attrs,
                children: n.children().iter().map(|c| expected(tree, *c)).collect(),
            })
        }
    }
}

fn sorted(node: DomNode) -> DomNode {
    match node {
        DomNode::Text(t) => DomNode::Text(t),
        DomNode::Element(mut e) => {
            e.attrs.sort();
            e.children = e.children.into_iter().map(sorted).collect();
            DomNode::Element(e)
        }
    }
}

/// What the page shows, checked to be exactly the shell's tree.
fn page(shell: &Shell<Recorded>) -> DomNode {
    let shown = shell.mount().page().expect("a page shows");
    let tree = shell.tree();
    assert_eq!(
        sorted(shown.clone()),
        expected(&tree, tree.root().unwrap()),
        "the DOM is not the tree"
    );
    let held: Vec<u32> = {
        let mut v: Vec<u32> = shell.mount().nodes.keys().map(|n| n.get()).collect();
        v.sort_unstable();
        v
    };
    let mut in_tree: Vec<u32> = tree.walk().map(|(n, _, _)| n.get()).collect();
    in_tree.sort_unstable();
    assert_eq!(held, in_tree, "the mount holds exactly the tree's nodes");
    shown
}

const COUNTER: &str = "\
use rweb::prelude::*;
// item
pub struct Count { pub n: u32, pub note: String }
// item
pub fn counter(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state(\"count\", cx, |_, _| Count { n: 0, note: \"idle\".to_string() });
    let s = state.read(cx);
    let inc = state.clone();
    let later = state.clone();
    v_flex()
        .id(\"root\")
        .gap_2()
        .child(div().id(\"n\").child(format!(\"{}\", s.n)))
        .child(div().id(\"note\").child(s.note.clone()))
        .child(div().id(\"inc\").aria_label(\"Add one\").cursor_pointer().child(\"+1\").on_click(move |_, _, cx| {
            inc.update(cx, |v, cx| { v.n += 1; cx.notify(); });
        }))
        .child(div().id(\"later\").child(\"Later\").on_click(move |_, _, cx| {
            let st = later.clone();
            cx.spawn(async move |cx| {
                st.update(cx, |v, cx| { v.note = \"done\".to_string(); cx.notify(); });
            }).detach();
        }))
}";

const DOC: &str = "\
use rweb::prelude::*;
// item
pub fn doc() -> Document { Document::new().title(\"Plain\") }";

fn shell(server: &Server) -> Shell<Recorded> {
    let rt = Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    );
    Shell::new(rt, ORIGIN, Recorded::default()).unwrap()
}

/// The boot element's text, as the server writes it.
fn boot_json(route: &str, module: &str, function: &str, caps: u32, props: &[u8]) -> String {
    format!(
        "{{\"route\":\"{route}\",\"entry\":{{\"module\":\"{module}\",\"function\":\"{function}\"}},\"capabilities\":{caps},\"props\":\"{}\"}}",
        rweb_protocol::base64::encode(props)
    )
}

fn code_only(route: &str, entry: (&'static str, &'static str), module: &'static str) -> Vec<u8> {
    let modules: &'static [(&'static str, &'static str)] = Box::leak(Box::new([(entry.0, module)]));
    let route: &'static str = Box::leak(route.to_owned().into_boxed_str());
    PageSpec {
        flags: StreamFlags::CODE_ONLY,
        ..PageSpec::page(route, entry, modules)
    }
    .encode()
    .all()
}

/// The node ids of the elements with an id, by id.
fn identities(shell: &Shell<Recorded>) -> Vec<(String, String)> {
    fn walk(node: &DomNode, out: &mut Vec<(String, String)>) {
        if let DomNode::Element(e) = node {
            if let (Some(id), Some(n)) = (e.attr("data-rweb-id"), e.attr("data-rweb-node")) {
                out.push((id.to_owned(), n.to_owned()));
            }
            e.children.iter().for_each(|c| walk(c, out));
        }
    }
    let mut out = Vec::new();
    walk(&page(shell), &mut out);
    out
}

#[test]
fn an_element_page_starts_from_its_boot_data_and_takes_clicks() {
    let server = Server::default();
    server.answer(
        "/counter",
        Answer::frames(&code_only("/counter", ("pages", "counter"), COUNTER)),
    );
    let s = shell(&server);
    let boot = boot_json("/counter", "pages", "counter", 0, &[]);
    run(s.boot(Some(&boot), "/counter"));
    assert_eq!(s.state(), ShellState::Interactive);
    // Only the code was asked for: the props were in the HTML.
    let requests = server.requests.borrow();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].header(http::HEADER_MODE), Some("code"));
    drop(requests);

    let shown = page(&s);
    assert_eq!(
        shown.find("n").unwrap().children,
        [DomNode::Text("0".into())]
    );
    let inc = shown.find("inc").unwrap();
    assert_eq!(inc.attr("role"), Some("button"));
    assert_eq!(inc.attr("tabindex"), Some("0"));
    assert_eq!(inc.attr("aria-label"), Some("Add one"));
    assert_eq!(inc.attr("style"), Some("cursor:pointer;"));
    assert_eq!(shown.find("n").unwrap().attr("role"), None, "no handler");

    // A click runs the handler and changes the page in place: one text, nothing else, and
    // every element keeps its identity.
    let before = identities(&s);
    let calls = s.mount().calls.len();
    let next = s.click("inc");
    assert!(next.tasks.is_none() && next.navigate.is_none());
    assert_eq!(
        page(&s).find("n").unwrap().children,
        [DomNode::Text("1".into())]
    );
    let text = s
        .tree()
        .get(
            s.tree()
                .walk()
                .find(|(_, n, _)| n.props().key() == Some("n"))
                .unwrap()
                .0,
        )
        .unwrap()
        .children()[0];
    assert_eq!(
        s.mount().calls[calls..],
        [Call::Text(text.get(), "1".into())]
    );
    assert_eq!(identities(&s), before);

    // A click on an id that is not there shows a notice and changes nothing else.
    let _ = s.click("nope");
    assert!(s.mount().notice.as_deref().unwrap().contains("nope"));
    assert_eq!(s.state(), ShellState::Interactive);
}

#[test]
fn tasks_run_detached_and_their_result_shows() {
    let server = Server::default();
    server.answer(
        "/counter",
        Answer::frames(&code_only("/counter", ("pages", "counter"), COUNTER)),
    );
    let s = shell(&server);
    run(s.boot(
        Some(&boot_json("/counter", "pages", "counter", 0, &[])),
        "/counter",
    ));
    let next = s.click("later");
    let tasks = next.tasks.expect("the click spawned a task");
    assert_eq!(
        page(&s).find("note").unwrap().children,
        [DomNode::Text("idle".into())],
        "not run yet"
    );
    // The shell takes clicks while the tasks wait.
    let _ = s.click("inc");
    let diagnostics = run(tasks);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let next = s.tasks_finished(diagnostics);
    assert!(next.tasks.is_none());
    let shown = page(&s);
    assert_eq!(
        shown.find("note").unwrap().children,
        [DomNode::Text("done".into())]
    );
    assert_eq!(
        shown.find("n").unwrap().children,
        [DomNode::Text("1".into())]
    );
}

#[test]
fn a_document_page_keeps_the_servers_html() {
    let server = Server::default();
    server.answer(
        "/doc",
        Answer::frames(&code_only("/doc", ("pages", "doc"), DOC)),
    );
    let s = shell(&server);
    run(s.boot(Some(&boot_json("/doc", "pages", "doc", 0, &[])), "/doc"));
    assert_eq!(s.state(), ShellState::Kept(Kept::Document));
    assert!(s.mount().calls.is_empty());
    assert!(s.mount().notice.is_none());
    // Clicks are not the shell's on a kept page.
    let next = s.click("anything");
    assert!(next.tasks.is_none() && next.navigate.is_none());
    assert!(s.mount().notice.is_none());
}

#[test]
fn boot_data_it_cannot_start_from_keeps_the_html_without_a_request() {
    let server = Server::default();
    let s = shell(&server);
    run(s.boot(None, "/counter"));
    assert_eq!(s.state(), ShellState::Kept(Kept::NoBootData));
    assert!(s.mount().notice.is_none(), "an error page has no boot data");

    let s = shell(&server);
    run(s.boot(Some("{\"route\":"), "/counter"));
    assert!(matches!(
        s.state(),
        ShellState::Kept(Kept::BadBootData(BootError::Json(_)))
    ));
    assert!(s.mount().notice.is_some());

    // Boot data for another path (the document was moved by `history.pushState`).
    let s = shell(&server);
    run(s.boot(
        Some(&boot_json("/orders/{id}", "pages", "counter", 0, &[])),
        "/elsewhere",
    ));
    assert!(matches!(
        s.state(),
        ShellState::Kept(Kept::BadBootData(BootError::Location { .. }))
    ));
    assert!(server.requests.borrow().is_empty());
    assert!(s.mount().calls.is_empty());
}

#[test]
fn a_page_that_does_not_load_keeps_the_html_with_a_notice() {
    let server = Server::default();
    server.answer("/counter", Answer::full(500, "text/plain", b"down"));
    let s = shell(&server);
    run(s.boot(
        Some(&boot_json("/counter", "pages", "counter", 0, &[])),
        "/counter",
    ));
    assert!(matches!(s.state(), ShellState::Kept(Kept::Failed(_))));
    assert!(s.mount().calls.is_empty());
    assert!(
        s.mount()
            .notice
            .as_deref()
            .unwrap()
            .starts_with("This page is not interactive")
    );
}

#[test]
fn clicks_while_loading_are_ignored_and_boot_runs_once() {
    let server = Server::default();
    let (answer, pipe) = Answer::fed();
    server.answer("/counter", answer);
    let s = shell(&server);
    let boot = boot_json("/counter", "pages", "counter", 0, &[]);
    let mut first = Box::pin(s.boot(Some(&boot), "/counter"));
    assert!(poll_once(&mut first).is_none());
    assert_eq!(s.state(), ShellState::Loading);
    let next = s.click("inc");
    assert!(next.tasks.is_none());
    // A second boot is a no-op.
    run(s.boot(Some(&boot), "/counter"));
    assert_eq!(server.requests.borrow().len(), 1);
    pipe.push(&code_only("/counter", ("pages", "counter"), COUNTER));
    pipe.close();
    run(first);
    assert_eq!(s.state(), ShellState::Interactive);
    assert_eq!(
        s.mount().calls.first(),
        Some(&Call::Reset),
        "one whole frame"
    );
    assert_eq!(
        s.mount()
            .calls
            .iter()
            .filter(|c| **c == Call::Reset)
            .count(),
        1
    );
}

const NAV: &str = "\
use rweb::prelude::*;
// item
pub fn nav(nav: Navigator, window: &mut Window, cx: &mut App) -> Div {
    div().id(\"go\").child(\"Go\").on_click(move |_, _, _| {
        let _ = nav.go(\"/orders/2\");
    })
}";

#[test]
fn a_navigation_page_code_asks_for_is_handed_to_the_browser() {
    let server = Server::default();
    let caps = CapabilityMask::EMPTY.with(Capability::Navigator);
    let modules: &'static [(&'static str, &'static str)] = &[("pages", NAV)];
    let bytes = PageSpec {
        flags: StreamFlags::CODE_ONLY,
        ..PageSpec::page("/nav", ("pages", "nav"), modules).caps(caps)
    }
    .encode()
    .all();
    server.answer("/nav", Answer::frames(&bytes));
    let s = shell(&server);
    run(s.boot(
        Some(&boot_json("/nav", "pages", "nav", caps.bits(), &[])),
        "/nav",
    ));
    assert_eq!(s.state(), ShellState::Interactive, "{:?}", s.mount());
    let next = s.click("go");
    assert_eq!(next.navigate.as_deref(), Some("/orders/2"));
    // Taken once.
    let next = s.click("inc");
    assert_eq!(next.navigate, None);
}

const SCENE: &str = "\
use rweb::prelude::*;
// item
pub fn spin() -> Scene3dDesc {
    Scene3dDesc::new(Camera3d::perspective(50.0).eye([0.0, 2.0, 6.0]))
}";

#[test]
fn a_scene_page_keeps_its_html_and_says_why() {
    let server = Server::default();
    server.answer(
        "/spin",
        Answer::frames(&code_only("/spin", ("pages", "spin"), SCENE)),
    );
    let s = shell(&server);
    run(s.boot(Some(&boot_json("/spin", "pages", "spin", 0, &[])), "/spin"));
    assert_eq!(s.state(), ShellState::Kept(Kept::Scene), "{:?}", s.mount());
    assert!(s.mount().calls.is_empty());
    assert!(s.mount().notice.as_deref().unwrap().contains("3D scene"));
}

const FRAGILE: &str = "\
use rweb::prelude::*;
// item
pub struct Step { pub n: u32 }
// item
pub fn fragile(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state(\"step\", cx, |_, _| Step { n: 0 });
    let n = state.read(cx).n;
    let bump = state.clone();
    let shown: Vec<u32> = vec![7];
    div()
        .id(\"root\")
        .child(format!(\"{}\", shown[n as usize]))
        .child(div().id(\"bump\").child(\"Bump\").on_click(move |_, _, cx| {
            bump.update(cx, |v, cx| { v.n += 1; cx.notify(); });
        }))
}";

#[test]
fn a_mounted_page_that_can_no_longer_render_shows_its_error() {
    let server = Server::default();
    server.answer(
        "/fragile",
        Answer::frames(&code_only("/fragile", ("pages", "fragile"), FRAGILE)),
    );
    let s = shell(&server);
    run(s.boot(
        Some(&boot_json("/fragile", "pages", "fragile", 0, &[])),
        "/fragile",
    ));
    assert_eq!(s.state(), ShellState::Interactive, "{:?}", s.mount());
    assert!(s.mount().notice.is_none());
    let _ = s.click("bump");
    let ShellState::Broken(message) = s.state() else {
        panic!("{:?}", s.state())
    };
    assert!(message.contains("out of bounds"), "{message}");
    assert_eq!(s.mount().errors, [message]);
    // A broken page takes no more clicks.
    let calls = s.mount().calls.len();
    let _ = s.click("bump");
    assert_eq!(s.mount().errors.len(), 1);
    assert_eq!(s.mount().calls.len(), calls);
}

/// A counter whose number grows by a thousand a click.
const GROWING: &str = "\
use rweb::prelude::*;
// item
pub struct Count { pub n: u32 }
// item
pub fn grow(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state(\"count\", cx, |_, _| Count { n: 1 });
    let n = state.read(cx).n;
    let inc = state.clone();
    div()
        .id(\"root\")
        .child(div().id(\"n\").child(format!(\"{}\", n)))
        .child(div().id(\"inc\").child(\"+\").on_click(move |_, _, cx| {
            inc.update(cx, |v, cx| { v.n += 1000; cx.notify(); });
        }))
}";

#[test]
fn a_refused_batch_reaches_the_mount_as_nothing() {
    let server = Server::default();
    server.answer(
        "/grow",
        Answer::frames(&code_only("/grow", ("pages", "grow"), GROWING)),
    );
    let s = shell(&server);
    s.set_view_limits(Limits {
        max_text_bytes: 3,
        ..Limits::DEFAULT
    });
    run(s.boot(Some(&boot_json("/grow", "pages", "grow", 0, &[])), "/grow"));
    assert_eq!(s.state(), ShellState::Interactive);
    let shown = page(&s);
    let calls = s.mount().calls.len();
    // The patch with a four-byte text is refused, then the whole frame that follows it.
    for _ in 0..2 {
        let _ = s.click("inc");
        assert_eq!(
            s.mount().calls.len(),
            calls,
            "{:?}",
            &s.mount().calls[calls..]
        );
        assert_eq!(page(&s), shown);
        assert_eq!(s.state(), ShellState::Interactive);
        let notice = s.mount().notice.clone().unwrap_or_default();
        assert!(notice.contains("cannot be drawn"), "{notice}");
    }
}

const HOSTILE: &str = "\
use rweb::prelude::*;
// item
pub fn hostile(window: &mut Window, cx: &mut App) -> Div {
    let evil = \"</div><script>alert(1)</script>\\\"' ` & <!--\";
    v_flex()
        .id(evil)
        .child(div().id(\"t\").aria_label(evil).child(evil).on_click(move |_, _, _| {}))
        .child(div().id(\"plain\").child(\"plain\"))
}";

/// The server writes an interactive page's first frame as HTML with the same definition the
/// shell builds the DOM from: what the mount holds, written out, is that HTML exactly, and
/// nothing the page wrote becomes markup.
#[test]
fn what_the_mount_builds_is_the_html_the_server_writes() {
    let server = Server::default();
    server.answer(
        "/counter",
        Answer::frames(&code_only("/counter", ("pages", "counter"), COUNTER)),
    );
    server.answer(
        "/hostile",
        Answer::frames(&code_only("/hostile", ("pages", "hostile"), HOSTILE)),
    );
    for (path, function) in [("/counter", "counter"), ("/hostile", "hostile")] {
        let s = shell(&server);
        let boot = boot_json(path, "pages", function, 0, &[]);
        run(s.boot(Some(&boot), path));
        assert_eq!(s.state(), ShellState::Interactive, "{path}");
        let built = page(&s).html();
        let tree = s.tree();
        assert_eq!(built, rweb_view::html::tree(&tree), "{path}");
        assert_eq!(
            built.matches("<div ").count(),
            if path == "/counter" { 5 } else { 3 }
        );
        assert!(!built.contains("<script"), "{built}");
        assert!(!built.contains("<!--"), "{built}");
    }
}
