//! The shell against a scripted server: what it shows for each kind of page, clicks and tasks
//! on a mounted page, and boot data it must not start from.

#[path = "../../../crates/rweb-runtime/tests/support/mod.rs"]
mod support;

use std::rc::Rc;

use rweb_protocol::caps::{Capability, CapabilityMask};
use rweb_protocol::frame::StreamFlags;
use rweb_protocol::http;
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use rweb_wasm_shell::boot::BootError;
use rweb_wasm_shell::dom::DomNode;
use rweb_wasm_shell::{Kept, Mount, Shell, ShellState};
use support::*;

/// What the shell asked the page to show, in order.
#[derive(Debug, Default)]
struct Recorded {
    pages: Vec<DomNode>,
    errors: Vec<String>,
    notice: Option<String>,
}

impl Mount for Recorded {
    fn show_page(&mut self, page: &DomNode) {
        self.pages.push(page.clone());
    }

    fn show_error(&mut self, message: &str) {
        self.errors.push(message.to_owned());
    }

    fn show_notice(&mut self, notice: Option<&str>) {
        self.notice = notice.map(str::to_owned);
    }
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

fn last_page(shell: &Shell<Recorded>) -> DomNode {
    shell
        .mount()
        .pages
        .last()
        .cloned()
        .expect("a page was shown")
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

    let page = last_page(&s);
    assert_eq!(
        page.find("n").unwrap().children,
        [DomNode::Text("0".into())]
    );
    let inc = page.find("inc").unwrap();
    assert_eq!(inc.attr("role"), Some("button"));
    assert_eq!(inc.attr("tabindex"), Some("0"));
    assert_eq!(inc.attr("aria-label"), Some("Add one"));
    assert_eq!(inc.attr("style"), Some("cursor:pointer;"));
    assert_eq!(page.find("n").unwrap().attr("role"), None, "no handler");

    // A click runs the handler and shows the new render.
    let next = s.click("inc");
    assert!(next.tasks.is_none() && next.navigate.is_none());
    assert_eq!(
        last_page(&s).find("n").unwrap().children,
        [DomNode::Text("1".into())]
    );
    assert_eq!(s.mount().pages.len(), 2);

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
        last_page(&s).find("note").unwrap().children,
        [DomNode::Text("idle".into())],
        "not run yet"
    );
    // The shell takes clicks while the tasks wait.
    let _ = s.click("inc");
    let diagnostics = run(tasks);
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let next = s.tasks_finished(diagnostics);
    assert!(next.tasks.is_none());
    let page = last_page(&s);
    assert_eq!(
        page.find("note").unwrap().children,
        [DomNode::Text("done".into())]
    );
    assert_eq!(
        page.find("n").unwrap().children,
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
    assert!(s.mount().pages.is_empty());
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
    assert!(s.mount().pages.is_empty());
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
    assert!(s.mount().pages.is_empty());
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
    assert_eq!(s.mount().pages.len(), 1);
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
    assert!(s.mount().pages.is_empty());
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
    let _ = s.click("bump");
    assert_eq!(s.mount().errors.len(), 1);
    assert_eq!(s.mount().pages.len(), 1);
}
