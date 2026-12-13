//! A browser tab without a window, against the runtime's scripted server: navigation by
//! address, link and `Navigator`, across origins, back and forward with scroll positions,
//! reload, failures and retry, the navigation generation, permission prompts and pills, local
//! code edits, crashes, and what closing a tab releases.

#[path = "../../../crates/rweb-runtime/tests/support/mod.rs"]
mod support;

use std::cell::Cell;
use std::rc::Rc;

use rweb_browser::address::Address;
use rweb_browser::embedder::{BrowserEmbedder, ServiceRequest};
use rweb_browser::tab::{BrowserTab, LoadState, Nav, PageView, Slot};
use rweb_browser::tabs::Tabs;
use rweb_browser::urlbar::{Progress, TypingEvent, UrlBar};
use rweb_flow::fenwick::ScrollAnchor;
use rweb_flow::units::Lu;
use rweb_protocol::{Capability, CapabilityMask};
use rweb_runtime::caps::{Answer as Choice, Ask, GrantScope};
use rweb_runtime::tab::{PageOutput, TabError};
use rweb_runtime::transport::{FetchError, Fetcher, LocalFuture, Request, Response};
use rweb_runtime::{Runtime, RuntimeLimits};
use support::*;

const OTHER: &str = "http://localhost:4000";

fn doc_source(title: &str, links: &[&str]) -> String {
    let spans: Vec<String> = links
        .iter()
        .map(|l| format!("InlineSpan::link(\"{l}\", \"{l}\")"))
        .collect();
    format!(
        "use rweb::prelude::*;
pub fn page() -> Document {{
    Document::new()
        .title(\"{title}\")
        .block(DocBlock::heading(1, \"{title}\"))
        .block(DocBlock::paragraph([InlineSpan::text(\"see \"), {}]))
}}",
        if spans.is_empty() {
            "InlineSpan::text(\"nothing\")".to_owned()
        } else {
            spans.join(", ")
        }
    )
}

fn doc_bytes(path: &str, title: &str, links: &[&str]) -> Vec<u8> {
    let source = doc_source(title, links);
    PageSpec::page(path, ("m", "page"), &[("m", &source)])
        .props(vec![])
        .encode()
        .all()
}

fn serve_doc(server: &Server, path: &str, title: &str, links: &[&str]) {
    server.answer(path, Answer::frames(&doc_bytes(path, title, links)));
}

/// A page with one capability parameter `c: <cap>`, a `status` line, and one button per
/// `(id, body)`: the body runs in a task with `c` in scope and returns the status text.
fn cap_page(cap: &str, buttons: &[(&str, &str)]) -> String {
    let mut out = format!(
        "\
use rweb::prelude::*;
pub struct Status {{ pub text: String }}
pub fn f(c: {cap}, window: &mut Window, cx: &mut App) -> Div {{
    let state = window.use_keyed_state(\"status\", cx, |_, _| Status {{ text: \"idle\".to_string() }});
    let mut root = div().id(\"root\").child(div().id(\"status\").child(state.read(cx).text.clone()));
"
    );
    for (id, body) in buttons {
        out.push_str(&format!(
            "\
    let st = state.clone();
    let cap = c.clone();
    root = root.child(div().id(\"{id}\").child(\"{id}\").on_click(move |_, _, cx| {{
        let st = st.clone();
        let c = cap.clone();
        cx.spawn(async move |cx| {{
            let text: String = {{ {body} }};
            st.update(cx, |v, cx| {{ v.text = text; cx.notify(); }});
        }}).detach();
    }}));
"
        ));
    }
    out.push_str("    root\n}");
    out
}

fn serve_cap_page(server: &Server, path: &str, cap: Capability, source: &str) {
    server.answer(
        path,
        Answer::frames(
            &PageSpec::page(path, ("m", "f"), &[("m", source)])
                .caps(CapabilityMask::EMPTY.with(cap))
                .props(vec![])
                .encode()
                .all(),
        ),
    );
}

struct Setup {
    server: Server,
    embedder: Rc<BrowserEmbedder>,
    runtime: Rc<Runtime>,
    tab: BrowserTab,
}

fn setup() -> Setup {
    let server = Server::default();
    let embedder = Rc::new(BrowserEmbedder::new());
    let runtime = Rc::new(rweb_browser::runtime(
        Rc::new(server.clone()),
        embedder.clone(),
        RuntimeLimits::DEFAULT,
        None,
    ));
    let tab = BrowserTab::new(runtime.clone());
    Setup {
        server,
        embedder,
        runtime,
        tab,
    }
}

fn at(origin: &str, path: &str) -> Address {
    Address {
        origin: origin.into(),
        path: path.into(),
    }
}

/// Starts a navigation with `f` and runs it to its end.
fn step(tab: &mut BrowserTab, f: impl FnOnce(&mut BrowserTab) -> Nav) {
    let nav = f(tab);
    drive(tab, nav);
}

/// Runs `nav` to its end and reports it to the tab, which must take it.
fn drive(tab: &mut BrowserTab, nav: Nav) {
    let result = run(nav.future);
    assert!(
        tab.finished(nav.generation, result).taken(),
        "an overtaken navigation"
    );
}

fn title(tab: &mut BrowserTab) -> String {
    match tab.render() {
        PageView::Page {
            output: PageOutput::Document(d),
            banner: None,
            ..
        } => d.title.unwrap_or_default(),
        other => panic!("not a clean document page: {other:?}"),
    }
}

fn status(tab: &mut BrowserTab) -> String {
    match tab.render() {
        PageView::Page {
            output: PageOutput::Element(root),
            ..
        } => root.find("status").expect("status").children[0]
            .clone()
            .into_text(),
        other => panic!("not an element page: {other:?}"),
    }
}

trait IntoText {
    fn into_text(self) -> String;
}

impl IntoText for rweb_browser::page::PageNode {
    fn into_text(self) -> String {
        self.text()
    }
}

/// Clicks `id` and runs the tasks it spawned; the navigation the page asked for, if any.
fn click(tab: &mut BrowserTab, id: &str) -> Option<Nav> {
    tab.render();
    let tasks = tab.click(id).unwrap();
    let result = run(tasks.future);
    tab.tasks_done(tasks.tab, result)
}

fn requests(server: &Server) -> usize {
    server.requests.borrow().len()
}

#[test]
fn open_an_address_and_see_the_page() {
    let mut s = setup();
    assert_eq!(s.tab.load_state(), LoadState::Blank);
    assert_eq!(s.tab.title(), "New tab");
    serve_doc(&s.server, "/a", "Page A", &[]);
    let nav = s.tab.open(at(ORIGIN, "/a"));
    assert!(
        matches!(
            s.tab.load_state(),
            LoadState::Ready { .. } | LoadState::Loading { .. }
        ),
        "the load starts at once, before the window runs it: {:?}",
        s.tab.load_state()
    );
    drive(&mut s.tab, nav);
    assert_eq!(
        s.tab.load_state(),
        LoadState::Ready {
            address: at(ORIGIN, "/a")
        }
    );
    assert_eq!(s.tab.url_bar(), UrlBar::Idle);
    assert_eq!(title(&mut s.tab), "Page A");
    assert_eq!(s.tab.title(), "app.test/a");

    // A refused address changes nothing but the bar.
    assert!(s.tab.submit("http://example.com/").is_none());
    assert!(matches!(s.tab.url_bar(), UrlBar::Failed { error } if error.contains("plain HTTP")));
    assert_eq!(title(&mut s.tab), "Page A");
    s.tab.type_event(TypingEvent::Escape);
    assert_eq!(s.tab.url_bar(), UrlBar::Idle);
}

#[test]
fn the_bar_follows_the_load_through_its_stages() {
    let mut s = setup();
    let (answer, pipe) = Answer::fed();
    s.server.answer("/slow", answer);
    let bytes = PageSpec::page("/slow", ("m", "page"), &[("m", &doc_source("Slow", &[]))])
        .props(vec![])
        .encode();
    let nav = s.tab.open(at(ORIGIN, "/slow"));
    let generation = nav.generation;
    let mut changed = Box::pin(nav.changed());
    let mut future = nav.future;
    assert!(poll_once(&mut future).is_none());
    assert_eq!(
        s.tab.url_bar(),
        UrlBar::Loading {
            progress: Progress::Fetching
        }
    );
    pipe.push(&bytes.head);
    assert!(poll_once(&mut future).is_none());
    assert!(
        poll_once(&mut changed).is_some(),
        "the window is told to redraw"
    );
    assert_eq!(
        s.tab.url_bar(),
        UrlBar::Loading {
            progress: Progress::Code
        }
    );
    pipe.push(&bytes.code);
    assert!(poll_once(&mut future).is_none());
    assert_eq!(
        s.tab.url_bar(),
        UrlBar::Loading {
            progress: Progress::Props
        }
    );
    pipe.push(&bytes.props);
    pipe.close();
    let result = run(future);
    assert!(s.tab.finished(generation, result).taken());
    assert_eq!(s.tab.url_bar(), UrlBar::Idle);
    assert_eq!(title(&mut s.tab), "Slow");
}

#[test]
fn links_and_navigator_go_across_origins_with_one_history() {
    let mut s = setup();
    serve_doc(
        &s.server,
        "/a",
        "A",
        &["/b", "https://evil.test/x", "javascript:alert(1)"],
    );
    serve_doc(&s.server, "/b", "B", &[]);
    step(&mut s.tab, |t| t.open(at(ORIGIN, "/a")));
    let first_runtime_tab = s.tab.runtime_tab().unwrap().handle().context().tab;

    // A document link.
    let nav = s.tab.follow_link("/b").unwrap();
    drive(&mut s.tab, nav);
    assert_eq!(title(&mut s.tab), "B");
    assert!(s.tab.follow_link("javascript:alert(1)").is_err());

    // A page's `Navigator.go` to another origin: the runtime tab is replaced.
    let go =
        "match c.go(\"http://localhost:4000/c\") { Ok(_) => \"asked\".to_string(), Err(e) => e }";
    serve_cap_page(
        &s.server,
        "/nav",
        Capability::Navigator,
        &cap_page("Navigator", &[("go", go)]),
    );
    step(&mut s.tab, |t| t.open(at(ORIGIN, "/nav")));
    s.server.answer_url(
        "http://localhost:4000/c",
        Answer::frames(&doc_bytes("/c", "C on the other origin", &[])),
    );
    let nav = click(&mut s.tab, "go").expect("the page asked to navigate");
    drive(&mut s.tab, nav);
    assert_eq!(title(&mut s.tab), "C on the other origin");
    let second = s.tab.runtime_tab().unwrap().handle().context();
    assert_eq!(second.origin, OTHER);
    assert_ne!(second.tab, first_runtime_tab);
    assert_eq!(
        s.tab
            .history()
            .entries()
            .iter()
            .map(|e| e.address.url())
            .collect::<Vec<_>>(),
        [
            "http://app.test/a",
            "http://app.test/b",
            "http://app.test/nav",
            "http://localhost:4000/c"
        ]
    );

    // Back across the origin switch: a fresh runtime tab for app.test loads the page again.
    serve_cap_page(
        &s.server,
        "/nav",
        Capability::Navigator,
        &cap_page("Navigator", &[("go", go)]),
    );
    let before = requests(&s.server);
    step(&mut s.tab, |t| t.back().unwrap());
    assert_eq!(s.tab.address(), Some(&at(ORIGIN, "/nav")));
    assert_eq!(requests(&s.server), before + 1);
    assert_eq!(status(&mut s.tab), "idle");
}

#[test]
fn back_and_forward_restore_the_page_and_its_scroll_position() {
    let mut s = setup();
    serve_doc(&s.server, "/a", "A", &["/b"]);
    serve_doc(&s.server, "/b", "B", &[]);
    step(&mut s.tab, |t| t.open(at(ORIGIN, "/a")));
    let PageView::Page { page: a_page, .. } = s.tab.render() else {
        panic!()
    };
    let anchor = ScrollAnchor {
        block: 1,
        offset: Lu::whole_px(30),
    };
    // The window records the scroll before it leaves the page.
    s.tab.note_scroll(a_page, anchor);
    step(&mut s.tab, |t| t.follow_link("/b").unwrap());
    assert_eq!(
        s.tab.take_scroll_restore(),
        None,
        "a new page starts at the top"
    );
    assert!(s.tab.history().can_go_back());

    // Same origin: the runtime's own back, without the network.
    let before = requests(&s.server);
    step(&mut s.tab, |t| t.back().unwrap());
    assert_eq!(requests(&s.server), before);
    assert_eq!(title(&mut s.tab), "A");
    assert_eq!(s.tab.take_scroll_restore(), Some(anchor));
    assert_eq!(s.tab.take_scroll_restore(), None, "taken once");
    let PageView::Page { page, .. } = s.tab.render() else {
        panic!()
    };
    assert_eq!(page, a_page, "the same page, kept for back");

    step(&mut s.tab, |t| t.forward().unwrap());
    assert_eq!(title(&mut s.tab), "B");
    assert_eq!(requests(&s.server), before);
    assert!(s.tab.forward().is_none());

    // Reload loads the entry again from the server.
    serve_doc(&s.server, "/b", "B again", &[]);
    step(&mut s.tab, |t| t.reload().unwrap());
    assert_eq!(title(&mut s.tab), "B again");
    assert_eq!(requests(&s.server), before + 1);
}

#[test]
fn a_failed_load_shows_why_and_retry_recovers() {
    let mut s = setup();
    s.server
        .answer("/x", Answer::full(500, "text/plain", b"down"));
    step(&mut s.tab, |t| t.open(at(ORIGIN, "/x")));
    let state = s.tab.load_state();
    assert!(
        matches!(
            &state,
            LoadState::Failed {
                last_good: false,
                ..
            }
        ),
        "{state:?}"
    );
    let bar = s.tab.url_bar();
    assert!(bar.offers_retry(s.tab.typing()), "{bar:?}");
    assert!(matches!(s.tab.render(), PageView::Error(_)));

    serve_doc(&s.server, "/x", "Back up", &[]);
    step(&mut s.tab, |t| t.reload().unwrap());
    assert_eq!(title(&mut s.tab), "Back up");
    assert_eq!(s.tab.url_bar(), UrlBar::Idle);
}

#[test]
fn a_late_response_of_an_overtaken_navigation_is_dropped() {
    let mut s = setup();
    let (answer, pipe) = Answer::fed();
    s.server.answer("/slow", answer);
    serve_doc(&s.server, "/fast", "Fast", &[]);
    let slow = s.tab.open(at(ORIGIN, "/slow"));
    let mut slow_future = slow.future;
    assert!(poll_once(&mut slow_future).is_none());
    let fast = s.tab.open(at(ORIGIN, "/fast"));
    drive(&mut s.tab, fast);
    assert_eq!(title(&mut s.tab), "Fast");

    // The slow page arrives after all.
    pipe.push(&doc_bytes("/slow", "Slow", &[]));
    pipe.close();
    let result = run(slow_future);
    assert!(!s.tab.finished(slow.generation, result).taken(), "dropped");
    assert_eq!(title(&mut s.tab), "Fast");
    assert_eq!(s.tab.address(), Some(&at(ORIGIN, "/fast")));
    assert_eq!(s.tab.url_bar(), UrlBar::Idle);

    // The same across origins: the slow page's runtime tab is closed by the switch.
    let (answer, pipe) = Answer::fed();
    s.server.answer("/slow2", answer);
    let slow = s.tab.open(at(ORIGIN, "/slow2"));
    let mut slow_future = slow.future;
    assert!(poll_once(&mut slow_future).is_none());
    s.server.answer_url(
        "http://localhost:4000/o",
        Answer::frames(&doc_bytes("/o", "O", &[])),
    );
    step(&mut s.tab, |t| t.open(at(OTHER, "/o")));
    pipe.push(&doc_bytes("/slow2", "Slow", &[]));
    pipe.close();
    let result = run(slow_future);
    assert!(!s.tab.finished(slow.generation, result).taken());
    assert_eq!(title(&mut s.tab), "O");

    // Stop abandons the load in flight and keeps the page.
    let (answer, _pipe) = Answer::fed();
    s.server.answer_url("http://localhost:4000/never", answer);
    let nav = s.tab.open(at(OTHER, "/never"));
    let mut f = nav.future;
    assert!(poll_once(&mut f).is_none());
    assert!(matches!(s.tab.url_bar(), UrlBar::Loading { .. }));
    s.tab.stop();
    drop(f);
    assert_eq!(title(&mut s.tab), "O");
    assert!(!s.tab.finished(nav.generation, Ok(())).taken());
}

#[test]
fn prompts_are_answered_and_a_revoked_pill_stops_a_capability_in_hand() {
    let mut s = setup();
    let read = "match c.read().await { Ok(t) => t, Err(e) => format!(\"err: {}\", e) }";
    serve_cap_page(
        &s.server,
        "/p",
        Capability::ClipboardRead,
        &cap_page("ClipboardRead", &[("read", read)]),
    );
    let signal = s.embedder.signal();
    step(&mut s.tab, |t| t.open(at(ORIGIN, "/p")));

    // The prompt is the tab's, from the runtime's grant table.
    let prompt = s.tab.prompt().expect("a prompt");
    assert_eq!(
        prompt.to_string(),
        "http://app.test wants to read your clipboard"
    );
    assert!(signal.is_fired(), "the window was woken to draw it");
    assert!(s.tab.grants().is_empty());

    // Denied: the page gets an error and the clipboard is not read.
    assert!(s.runtime.answer_prompt(prompt.id, Choice::Deny));
    assert!(s.tab.prompt().is_none());
    assert!(click(&mut s.tab, "read").is_none());
    assert_eq!(
        status(&mut s.tab),
        "err: the `ClipboardRead` capability was not granted"
    );
    assert!(s.embedder.take_requests().is_empty());

    // Another page of the origin asks again; allowed for the session, the read goes to the
    // window, which answers it.
    serve_cap_page(
        &s.server,
        "/p",
        Capability::ClipboardRead,
        &cap_page("ClipboardRead", &[("read", read)]),
    );
    step(&mut s.tab, |t| t.reload().unwrap());
    let prompt = s.tab.prompt().expect("asked again");
    assert!(s.runtime.answer_prompt(prompt.id, Choice::AllowSession));
    assert!(!s.runtime.answer_prompt(prompt.id, Choice::Deny), "stale");
    s.tab.render();
    let tasks = s.tab.click("read").unwrap();
    let mut future = tasks.future;
    assert!(poll_once(&mut future).is_none(), "waits for the window");
    for r in s.embedder.take_requests() {
        match r {
            ServiceRequest::ClipboardRead(tx) => tx.send(Ok("copied".into())).unwrap(),
            other => panic!("{other:?}"),
        }
    }
    let result = run(future);
    assert!(s.tab.tasks_done(tasks.tab, result).is_none());
    assert_eq!(status(&mut s.tab), "copied");
    let ask = Ask {
        cap: Capability::ClipboardRead,
        target: None,
    };
    assert_eq!(s.tab.grants(), vec![(ask.clone(), GrantScope::Session)]);

    // Revoked from the pill: the token the page holds stops working.
    assert!(s.tab.revoke(&ask));
    assert!(s.tab.grants().is_empty());
    assert!(click(&mut s.tab, "read").is_none());
    assert_eq!(
        status(&mut s.tab),
        "err: the `ClipboardRead` capability was revoked"
    );
    assert!(s.embedder.take_requests().is_empty());
}

#[test]
fn a_local_edit_changes_the_page_until_reload() {
    let mut s = setup();
    serve_doc(&s.server, "/a", "Original", &[]);
    step(&mut s.tab, |t| t.open(at(ORIGIN, "/a")));
    let requests_before = requests(&s.server);
    let snapshot = rweb_browser::devtools::Snapshot::of(&s.tab);
    assert_eq!(snapshot.modules.len(), 1);
    assert!(snapshot.modules[0].source.contains("Original"));
    assert!(!snapshot.locally_modified);
    assert!(
        snapshot
            .transfer_lines()
            .iter()
            .any(|l| l.contains("request  http://app.test/a")),
        "{:?}",
        snapshot.transfer_lines()
    );
    assert!(snapshot.transfer_lines().iter().any(|l| l.contains("code")));

    let edited = snapshot.modules[0]
        .source
        .replace("Original", "Edited here");
    s.tab
        .edit_locally(&snapshot.modules[0].name, &edited)
        .unwrap();
    assert_eq!(title(&mut s.tab), "Edited here");
    assert!(rweb_browser::devtools::Snapshot::of(&s.tab).locally_modified);
    assert_eq!(requests(&s.server), requests_before, "nothing was sent");
    let err = s
        .tab
        .edit_locally(&snapshot.modules[0].name, "pub fn page( {")
        .unwrap_err();
    assert!(matches!(err, TabError::Compile(_)), "{err:?}");
    assert_eq!(title(&mut s.tab), "Edited here");

    serve_doc(&s.server, "/a", "Original", &[]);
    step(&mut s.tab, |t| t.reload().unwrap());
    assert_eq!(title(&mut s.tab), "Original");
    assert!(!rweb_browser::devtools::Snapshot::of(&s.tab).locally_modified);
}

#[test]
fn devtools_show_what_the_page_printed() {
    let mut s = setup();
    let source = "use rweb::prelude::*;\npub fn page() -> Document { println!(\"rendered\"); eprint!(\"careful\"); Document::new().title(\"Printed\") }";
    s.server.answer(
        "/p",
        Answer::frames(
            &PageSpec::page("/p", ("m", "page"), &[("m", source)])
                .props(vec![])
                .encode()
                .all(),
        ),
    );
    step(&mut s.tab, |t| t.open(at(ORIGIN, "/p")));
    assert_eq!(title(&mut s.tab), "Printed");
    let snapshot = rweb_browser::devtools::Snapshot::of(&s.tab);
    assert_eq!(
        snapshot.console_lines(),
        vec!["out  rendered".to_owned(), "err  careful".to_owned()]
    );
}

/// A fetcher that panics on one URL and asks `inner` otherwise.
struct Panicky {
    inner: Server,
    armed: Cell<bool>,
}

impl Fetcher for Panicky {
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
        assert!(
            !(self.armed.get() && request.url.ends_with("/boom")),
            "the network stack fell over"
        );
        self.inner.fetch(request)
    }
}

#[test]
fn a_crash_closes_the_runtime_tab_and_reload_recovers() {
    let server = Server::default();
    let fetcher = Rc::new(Panicky {
        inner: server.clone(),
        armed: Cell::new(true),
    });
    let runtime = Rc::new(Runtime::new(
        fetcher.clone(),
        Rc::new(BrowserEmbedder::new()),
        RuntimeLimits::DEFAULT,
    ));
    let mut tab = BrowserTab::new(runtime.clone());
    let mut other = BrowserTab::new(runtime);
    serve_doc(&server, "/fine", "Fine", &[]);
    step(&mut other, |t| t.open(at(ORIGIN, "/fine")));

    serve_doc(&server, "/boom", "Boom", &[]);
    let nav = tab.open(at(ORIGIN, "/boom"));
    let result = run(nav.future);
    assert!(result.is_err());
    assert!(tab.finished(nav.generation, result).taken());
    assert!(matches!(tab.slot(), Slot::Crashed { .. }));
    let state = tab.load_state();
    assert!(
        matches!(&state, LoadState::Crashed { reason, .. } if reason.contains("fell over")),
        "{state:?}"
    );
    assert!(matches!(tab.render(), PageView::Crashed(_)));
    assert!(tab.url_bar().offers_retry(tab.typing()));
    // The other tab is untouched.
    assert_eq!(title(&mut other), "Fine");

    fetcher.armed.set(false);
    step(&mut tab, |t| t.reload().unwrap());
    assert_eq!(title(&mut tab), "Boom");
}

#[test]
fn closing_a_tab_releases_its_memory_and_gpu_account() {
    let mut s = setup();
    serve_doc(&s.server, "/a", "A", &[]);
    let mut tabs = Tabs::new(s.runtime.clone());
    let nav = tabs.active_mut().open(at(ORIGIN, "/a"));
    drive(tabs.active_mut(), nav);
    let handle = tabs.active().runtime_tab().unwrap().handle().clone();
    // What a scene view charges the tab's account.
    let reservation = handle
        .context()
        .gpu
        .reserve(rweb_3d::quota::GpuAlloc::Buffer {
            kind: rweb_3d::quota::BufferKind::Vertex,
            bytes: 4096,
        })
        .unwrap();
    let ledger = s.runtime.gpu_ledger(ORIGIN);
    assert_eq!(ledger.borrow().used(), 4096);
    assert!(handle.borrow().memory().code > 0);

    assert!(tabs.close(0));
    assert_eq!(handle.state_name(), "closed");
    let memory = handle.borrow().memory();
    assert_eq!(memory.code + memory.props + memory.history, 0, "{memory:?}");
    // The account is closed: nothing more is granted, and what the view held goes with the
    // view (the window drops it with the tab).
    assert!(
        handle
            .context()
            .gpu
            .reserve(rweb_3d::quota::GpuAlloc::Buffer {
                kind: rweb_3d::quota::BufferKind::Vertex,
                bytes: 1,
            })
            .is_err()
    );
    drop(reservation);
    assert_eq!(ledger.borrow().used(), 0);
    // A fresh empty tab replaced it.
    assert_eq!(tabs.len(), 1);
    assert_eq!(tabs.active().load_state(), LoadState::Blank);
    let _ = &mut s.tab;
}
