//! What a browser's devtools use: the timed transfer log of a tab, and code edited locally
//! (`TabHandle::edit_locally`), against a scripted server.

mod support;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use rweb_runtime::tab::{PageOutput, TabError, TabState, View};
use rweb_runtime::transport::TransferKind;
use rweb_runtime::tree::TreeTab;
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use support::*;

const PAGE: &str = "\
pub struct Count { pub n: u64 }
// item
pub fn page(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state(\"count\", cx, |_, _| Count { n: 0 });
    let n = state.read(cx).n;
    let h = state.clone();
    div()
        .id(\"root\")
        .child(div().id(\"label\").child(format!(\"count {}\", n)))
        .child(div().id(\"bump\").child(\"+\").on_click(move |_, _, cx| {
            h.update(cx, |s, cx| {
                s.n += 1;
                cx.notify();
            });
        }))
}";

fn page_bytes() -> Vec<u8> {
    PageSpec::page("/count", ("m", "page"), &[("m", PAGE)])
        .props(vec![])
        .encode()
        .all()
}

fn runtime(server: &Server) -> Runtime {
    Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    )
}

fn label(t: &mut TreeTab) -> String {
    match t.render() {
        View::Page {
            output: PageOutput::Element(root),
            banner: None,
            ..
        } => root.find("label").expect("a label").text(),
        other => panic!("not a clean element page: {other:?}"),
    }
}

fn shown(t: &TreeTab) -> rweb_runtime::PageId {
    t.handle().borrow().state().shown().expect("a page")
}

fn module_source(t: &TreeTab) -> String {
    let tab = t.handle().borrow();
    let page = tab.current_page().unwrap();
    tab.page(page).unwrap().program.modules[0].source.clone()
}

#[test]
fn the_transfer_log_times_the_request_and_each_frame() {
    let server = Server::default();
    server.answer("/count", Answer::frames(&page_bytes()));
    let ticks = Rc::new(Cell::new(0u64));
    let t = ticks.clone();
    let rt = runtime(&server).with_clock(Rc::new(move || {
        t.set(t.get() + 1);
        Duration::from_millis(t.get())
    }));
    let tab = rt.open_tree_tab(ORIGIN).unwrap();
    run(tab.handle().navigate("/count"));
    let log = tab.handle().context().stats.log();
    let kinds: Vec<String> = log
        .iter()
        .map(|e| match &e.kind {
            TransferKind::Request { url } => format!("request {url}"),
            TransferKind::Answer { status, .. } => format!("answer {status}"),
            TransferKind::Frame { kind, .. } => (*kind).to_owned(),
            TransferKind::Module { from, .. } => format!("module {}", from.name()),
        })
        .collect();
    assert_eq!(
        kinds,
        [
            format!("request {ORIGIN}/count"),
            "answer 200".into(),
            "route header".into(),
            "code".into(),
            "props".into()
        ]
    );
    assert!(log.iter().all(|e| e.at.is_some()));
    let framed: usize = log
        .iter()
        .filter_map(|e| match e.kind {
            TransferKind::Frame { bytes, .. } => Some(bytes),
            _ => None,
        })
        .sum();
    assert!(framed as u64 <= tab.handle().context().stats.bytes_received());
}

#[test]
fn a_local_edit_rerenders_the_page_keeps_its_state_and_is_never_sent() {
    let server = Server::default();
    server.answer("/count", Answer::frames(&page_bytes()));
    let rt = runtime(&server);
    let mut tab = rt.open_tree_tab(ORIGIN).unwrap();
    run(tab.handle().navigate("/count"));
    assert_eq!(label(&mut tab), "count 0");
    let view = tab.render();
    tab.click(&view, "bump").unwrap();
    assert_eq!(label(&mut tab), "count 1");
    let page = shown(&tab);
    let requests = server.requests.borrow().len();

    let edited = module_source(&tab).replace("count {}", "clicks: {}");
    tab.handle().edit_locally(page, "m", &edited).unwrap();
    assert_eq!(
        label(&mut tab),
        "clicks: 1",
        "the new code, the same keyed state"
    );
    assert_eq!(shown(&tab), page, "the same page, not a new load");
    assert!(tab.handle().borrow().page(page).unwrap().locally_modified);
    assert_eq!(module_source(&tab), edited, "devtools show the edited text");
    assert_eq!(server.requests.borrow().len(), requests, "nothing was sent");

    // Code that does not compile changes nothing.
    let err = tab
        .handle()
        .edit_locally(page, "m", "pub fn page( -> Div {")
        .unwrap_err();
    assert!(matches!(err, TabError::Compile(_)), "{err:?}");
    assert_eq!(label(&mut tab), "clicks: 1");
    assert_eq!(module_source(&tab), edited);
    // An unknown module is refused.
    assert!(tab.handle().edit_locally(page, "other", &edited).is_err());

    // A reload is a new page from the server: the edit is gone.
    server.answer("/count", Answer::frames(&page_bytes()));
    run(tab.handle().reload());
    let reloaded = shown(&tab);
    assert_ne!(reloaded, page);
    assert!(
        !tab.handle()
            .borrow()
            .page(reloaded)
            .unwrap()
            .locally_modified
    );
    assert_eq!(label(&mut tab), "count 0");
}

#[test]
fn an_edit_that_breaks_the_render_can_be_repaired_by_another() {
    let server = Server::default();
    server.answer("/count", Answer::frames(&page_bytes()));
    let rt = runtime(&server);
    let mut tab = rt.open_tree_tab(ORIGIN).unwrap();
    run(tab.handle().navigate("/count"));
    assert_eq!(label(&mut tab), "count 0");
    let page = shown(&tab);
    let original = module_source(&tab);

    // Compiles, fails when it runs: the tab shows the error.
    let broken = original.replace("let n = state.read(cx).n;", "let n = state.read(cx).n / 0;");
    tab.handle().edit_locally(page, "m", &broken).unwrap();
    assert!(matches!(tab.render(), View::Error(TabError::Render(_))));
    assert!(matches!(
        tab.handle().borrow().state(),
        TabState::Failed { .. }
    ));

    // The failed page is still the current one, and an edit repairs it.
    tab.handle().edit_locally(page, "m", &original).unwrap();
    assert_eq!(label(&mut tab), "count 0");
    assert_eq!(tab.handle().state_name(), "ready");
}

#[test]
fn an_edit_is_refused_while_a_navigation_is_in_flight() {
    let server = Server::default();
    server.answer("/count", Answer::frames(&page_bytes()));
    let rt = runtime(&server);
    let mut tab = rt.open_tree_tab(ORIGIN).unwrap();
    run(tab.handle().navigate("/count"));
    let page = shown(&tab);
    let source = module_source(&tab);
    let (answer, pipe) = Answer::fed();
    server.answer("/count", answer);
    let handle = tab.handle().clone();
    let mut load = Box::pin(async move { handle.navigate("/count").await });
    assert!(poll_once(&mut load).is_none());
    assert_eq!(tab.handle().state_name(), "fetching");
    assert!(tab.handle().edit_locally(page, "m", &source).is_err());
    pipe.push(&page_bytes());
    pipe.close();
    run(load);
    assert_eq!(label(&mut tab), "count 0");
}
