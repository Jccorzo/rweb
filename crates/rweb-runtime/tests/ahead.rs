//! Fetching a page ahead of a navigation: a link's frame-only answer, marked, fetched once and
//! held; never for another origin, the page shown, a tab that loads, or with the switch off;
//! sending nothing a click on the link would not; a declined or late answer dropped quietly;
//! held answers in the tab's memory account and dropped first; never compiling, running or
//! prompting; and handed out once, only from the page it was fetched from.

mod support;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use rweb::data::PageData;
use rweb::doc::{DocBlock, Document};
use rweb_protocol::cookie::SiteContext;
use rweb_protocol::frame::{Compressed, StreamFlags};
use rweb_protocol::http::{self, DataKinds};
use rweb_protocol::payload::{EntryPoint, RouteHeader};
use rweb_protocol::{CapabilityMask, Frame, FrameEncoder};
use rweb_runtime::ahead::{AheadLimits, AheadPhase, DropReason, HeldPage, NotFetched};
use rweb_runtime::transport::Credentials;
use rweb_runtime::tree::TreeTab;
use rweb_runtime::{DefaultEmbedder, MemoryLimits, Runtime, RuntimeLimits};
use support::*;

fn doc(title: &str) -> Document {
    Document::new()
        .title(title)
        .block(DocBlock::heading(1, title))
}

fn header(target: &str) -> Frame {
    Frame::RouteHeader(RouteHeader {
        target: target.to_owned(),
        entry: Some(EntryPoint {
            module: "pages".into(),
            function: "page".into(),
        }),
        capabilities: CapabilityMask::EMPTY,
        modules: Vec::new(),
    })
}

fn compressed(raw: &[u8]) -> Compressed {
    Compressed {
        uncompressed_len: raw.len() as u32,
        bytes: zstd::encode_all(raw, 3).unwrap(),
    }
}

/// A page-data stream (what a navigation to a document page gets).
fn data_page(target: &str, title: &str) -> Vec<u8> {
    let mut enc = FrameEncoder::new(StreamFlags::PAGE_DATA);
    enc.push(&header(target)).unwrap();
    let raw = PageData::Document(doc(title)).encode().unwrap();
    enc.push(&Frame::Document(compressed(&raw))).unwrap();
    enc.finish().unwrap()
}

/// A frame-only answer: the route header and `frame`.
fn frame_only(target: &str, frame: Option<Frame>) -> Vec<u8> {
    let mut enc = FrameEncoder::new(StreamFlags::FRAME_ONLY);
    enc.push(&header(target)).unwrap();
    if let Some(frame) = frame {
        enc.push(&frame).unwrap();
    }
    enc.finish().unwrap()
}

fn document_frame(title: &str) -> Frame {
    Frame::Document(compressed(
        &PageData::Document(doc(title)).encode().unwrap(),
    ))
}

const BATCH: &[u8] = b"a first frame's snapshot batch";

fn first_frame() -> Frame {
    Frame::FirstFrame(compressed(BATCH))
}

struct Setup {
    server: Server,
    clock: Rc<Cell<Duration>>,
    rt: Runtime,
    tab: TreeTab,
}

/// A runtime with a clock the test moves, whose tab shows the document page at `/`.
fn setup(limits: RuntimeLimits) -> Setup {
    let server = Server::default();
    server.answer("/", Answer::frames(&data_page("/", "Home")));
    let clock = Rc::new(Cell::new(Duration::ZERO));
    let now = clock.clone();
    let rt = Runtime::new(Rc::new(server.clone()), Rc::new(DefaultEmbedder), limits)
        .with_page_data(DataKinds::ALL)
        .with_clock(Rc::new(move || now.get()));
    let tab = rt.open_tree_tab(ORIGIN).unwrap();
    run(tab.handle().navigate("/"));
    assert_eq!(tab.handle().state_name(), "ready");
    Setup {
        server,
        clock,
        rt,
        tab,
    }
}

fn phase(t: &TreeTab, path: &str) -> Option<AheadPhase> {
    t.handle()
        .ahead()
        .into_iter()
        .find(|e| e.path == path)
        .map(|e| e.phase)
}

#[test]
fn a_link_is_fetched_ahead_once_marked_and_held_until_it_is_followed() {
    let s = setup(RuntimeLimits::DEFAULT);
    s.server.answer(
        "/orders/7",
        Answer::frames(&frame_only(
            "/orders/{id}",
            Some(document_frame("Order #7")),
        )),
    );
    let fetch = s.tab.handle().fetch_ahead("orders/7").unwrap();
    // Nothing goes until the future is polled.
    assert_eq!(s.server.requests_to("/orders/7"), 0);
    assert_eq!(
        run(fetch),
        AheadPhase::Held {
            bytes: held_bytes("Order #7")
        }
    );
    assert_eq!(s.server.requests_to("/orders/7"), 1);
    // Again: held already, nothing sent.
    assert_eq!(
        s.tab.handle().fetch_ahead("/orders/7").err(),
        Some(NotFetched::AlreadyHeld)
    );
    assert_eq!(s.server.requests_to("/orders/7"), 1);

    let ahead = s.server.requests.borrow().last().cloned().unwrap();
    assert_eq!(ahead.header(http::HEADER_MODE), Some("frame"));
    assert_eq!(
        ahead.header(http::HEADER_PURPOSE),
        Some(http::PURPOSE_AHEAD)
    );
    assert_eq!(ahead.credentials, Credentials::Ahead(SiteContext::SameSite));
    assert!(ahead.body.is_empty());

    // What a click on the link sends: the fetch ahead sent nothing more (its marker aside),
    // with the same cookie context.
    s.server.answer(
        "/orders/7",
        Answer::frames(&data_page("/orders/{id}", "Order #7")),
    );
    let held = s.tab.handle().take_ahead("/orders/7").unwrap();
    assert_eq!(held.path, "/orders/7");
    assert_eq!(
        held.page,
        HeldPage::Data(Rc::new(PageData::Document(doc("Order #7"))))
    );
    assert_eq!(
        s.tab.handle().take_ahead("/orders/7"),
        None,
        "handed out once"
    );
    run(s
        .tab
        .handle()
        .navigate_as("/orders/7", SiteContext::SameSite));
    let click = s.server.requests.borrow().last().cloned().unwrap();
    for (name, _) in &ahead.headers {
        assert!(
            name == http::HEADER_PURPOSE || click.header(name).is_some(),
            "{name} goes only with the fetch ahead"
        );
    }
    assert_eq!(
        click.credentials,
        Credentials::Navigation(SiteContext::SameSite)
    );
    // Leaving the page dropped what was fetched from it.
    assert!(s.tab.handle().ahead().is_empty());
}

fn held_bytes(title: &str) -> usize {
    PageData::Document(doc(title)).encode().unwrap().len()
}

#[test]
fn an_interactive_page_s_first_frame_is_held_as_its_batch() {
    let s = setup(RuntimeLimits::DEFAULT);
    s.server.answer(
        "/orders/7/actions",
        Answer::frames(&frame_only("/orders/{id}/actions", Some(first_frame()))),
    );
    let fetch = s.tab.handle().fetch_ahead("/orders/7/actions").unwrap();
    assert_eq!(run(fetch), AheadPhase::Held { bytes: BATCH.len() });
    let held = s.tab.handle().take_ahead("/orders/7/actions").unwrap();
    assert_eq!(held.page, HeldPage::Frame(BATCH.into()));
}

#[test]
fn nothing_is_fetched_ahead_off_the_origin_for_the_page_shown_or_when_it_may_not() {
    let s = setup(RuntimeLimits::DEFAULT);
    let h = s.tab.handle();
    assert_eq!(
        h.fetch_ahead("https://elsewhere.example/a").err(),
        Some(NotFetched::OtherOrigin)
    );
    assert_eq!(h.fetch_ahead("/").err(), Some(NotFetched::CurrentPage));
    assert_eq!(h.fetch_ahead("#top").err(), Some(NotFetched::CurrentPage));
    assert!(matches!(
        h.fetch_ahead("javascript:alert(1)"),
        Err(NotFetched::BadLink(_))
    ));
    // While a page loads.
    let (answer, pipe) = Answer::fed();
    s.server.answer("/slow", answer);
    let h2 = h.clone();
    let mut nav = Box::pin(async move { h2.navigate("/slow").await });
    assert!(poll_once(&mut nav).is_none());
    assert_eq!(h.fetch_ahead("/b").err(), Some(NotFetched::NotShowing));
    pipe.push(&data_page("/slow", "Slow"));
    pipe.close();
    assert!(poll_once(&mut nav).is_some());
    // With the switch off.
    s.rt.set_fetch_ahead(false);
    assert_eq!(h.fetch_ahead("/b").err(), Some(NotFetched::Off));
    // Without a clock.
    let server = Server::default();
    server.answer("/", Answer::frames(&data_page("/", "Home")));
    let rt = Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    )
    .with_page_data(DataKinds::ALL);
    let tab = rt.open_tree_tab(ORIGIN).unwrap();
    run(tab.handle().navigate("/"));
    assert_eq!(
        tab.handle().fetch_ahead("/b").err(),
        Some(NotFetched::NoClock)
    );
    // None of these sent anything.
    let sent: Vec<String> = s
        .server
        .requests
        .borrow()
        .iter()
        .chain(server.requests.borrow().iter())
        .map(|r| r.url.clone())
        .collect();
    assert_eq!(
        sent,
        [
            format!("{ORIGIN}/"),
            format!("{ORIGIN}/slow"),
            format!("{ORIGIN}/")
        ]
    );
}

#[test]
fn turning_the_switch_off_drops_what_is_held() {
    let s = setup(RuntimeLimits::DEFAULT);
    s.server.answer(
        "/a",
        Answer::frames(&frame_only("/a", Some(document_frame("A")))),
    );
    run(s.tab.handle().fetch_ahead("/a").unwrap());
    s.rt.set_fetch_ahead(false);
    assert_eq!(s.tab.handle().take_ahead("/a"), None);
    assert_eq!(s.tab.handle().borrow().memory().ahead, 0);
}

#[test]
fn a_declined_or_failed_fetch_is_dropped_quietly() {
    let s = setup(RuntimeLimits::DEFAULT);
    s.server.answer(
        "/declined",
        Answer::full(http::STATUS_AHEAD_DECLINED, "text/plain", b"no"),
    );
    s.server
        .answer("/html", Answer::full(200, "text/html", b"<p>"));
    s.server
        .answer("/nothing", Answer::frames(&frame_only("/nothing", None)));
    // A frame-only answer must be flagged so: a full stream is not held.
    s.server
        .answer("/full", Answer::frames(&data_page("/full", "Full")));
    for (path, phase) in [
        ("/declined", "declined"),
        ("/html", "declined"),
        ("/nothing", "dropped"),
        ("/full", "dropped"),
        ("/unanswered", "dropped"),
    ] {
        let fetch = s.tab.handle().fetch_ahead(path).unwrap();
        assert_eq!(run(fetch).name(), phase, "{path}");
        assert_eq!(s.tab.handle().take_ahead(path), None);
    }
    // Quietly: the page, its history and its console are as they were.
    let h = s.tab.handle();
    assert_eq!(h.state_name(), "ready");
    assert_eq!(h.borrow().history().0.len(), 1);
    assert_eq!(h.context().console.borrow().lines().count(), 0);
    // Not asked again before the refetch interval is over.
    assert_eq!(h.fetch_ahead("/declined").err(), Some(NotFetched::TooSoon));
    s.clock.set(AheadLimits::DEFAULT.refetch_after);
    s.server.answer(
        "/declined",
        Answer::full(http::STATUS_AHEAD_DECLINED, "text/plain", b"no"),
    );
    assert!(h.fetch_ahead("/declined").is_ok());
}

#[test]
fn an_answer_that_arrives_after_the_page_was_left_lands_nowhere() {
    let s = setup(RuntimeLimits::DEFAULT);
    let (answer, pipe) = Answer::fed();
    s.server.answer("/a", answer);
    let mut fetch = s.tab.handle().fetch_ahead("/a").unwrap();
    assert!(poll_once(&mut fetch).is_none());
    assert_eq!(phase(&s.tab, "/a"), Some(AheadPhase::Fetching));
    s.server.answer("/b", Answer::frames(&data_page("/b", "B")));
    run(s.tab.handle().navigate("/b"));
    pipe.push(&frame_only("/a", Some(document_frame("A"))));
    pipe.close();
    assert_eq!(
        poll_once(&mut fetch),
        Some(AheadPhase::Dropped(DropReason::Abandoned))
    );
    assert_eq!(s.tab.handle().take_ahead("/a"), None);
    assert!(s.tab.handle().ahead().is_empty());
    assert_eq!(s.tab.handle().borrow().memory().ahead, 0);

    // A fetch dropped before it ended frees its place.
    let (answer, _pipe) = Answer::fed();
    s.server.answer("/c", answer);
    let mut fetch = s.tab.handle().fetch_ahead("/c").unwrap();
    assert!(poll_once(&mut fetch).is_none());
    drop(fetch);
    assert_eq!(
        phase(&s.tab, "/c"),
        Some(AheadPhase::Dropped(DropReason::Abandoned))
    );
}

#[test]
fn in_flight_and_lifetime_bounds_hold() {
    let s = setup(RuntimeLimits::DEFAULT);
    let h = s.tab.handle();
    let mut pipes = Vec::new();
    let mut fetches = Vec::new();
    for path in ["/a", "/b"] {
        let (answer, pipe) = Answer::fed();
        s.server.answer(path, answer);
        let mut f = h.fetch_ahead(path).unwrap();
        assert!(poll_once(&mut f).is_none());
        pipes.push(pipe);
        fetches.push(f);
    }
    assert_eq!(h.fetch_ahead("/c").err(), Some(NotFetched::Busy));
    for ((pipe, mut f), title) in pipes.into_iter().zip(fetches).zip(["A", "B"]) {
        pipe.push(&frame_only("/x", Some(document_frame(title))));
        pipe.close();
        assert!(matches!(poll_once(&mut f), Some(AheadPhase::Held { .. })));
    }
    // Held past its lifetime: never handed out.
    s.clock.set(AheadLimits::DEFAULT.lifetime);
    assert_eq!(h.take_ahead("/a"), None);
    assert_eq!(
        phase(&s.tab, "/b"),
        Some(AheadPhase::Dropped(DropReason::Expired))
    );
}

#[test]
fn held_answers_count_in_the_tab_s_memory_and_are_dropped_first() {
    let s = setup(RuntimeLimits::DEFAULT);
    s.server.answer(
        "/a",
        Answer::frames(&frame_only("/a", Some(document_frame("A")))),
    );
    run(s.tab.handle().fetch_ahead("/a").unwrap());
    let bytes = held_bytes("A");
    let used = s.tab.handle().borrow().memory();
    assert_eq!(used.ahead, bytes);
    assert_eq!(used.total(), used.props + used.cache + bytes);

    // Over the soft bound by less than what is held: the held answer goes, nothing else.
    let total = used.total();
    let soft = total - 1;
    let limits = RuntimeLimits::DEFAULT.with_memory(MemoryLimits::new(soft, total * 4));
    let s2 = setup(limits);
    s2.server.answer(
        "/a",
        Answer::frames(&frame_only("/a", Some(document_frame("A")))),
    );
    run(s2.tab.handle().fetch_ahead("/a").unwrap());
    assert!(s2.tab.handle().borrow_mut().enforce_memory());
    assert_eq!(
        phase(&s2.tab, "/a"),
        Some(AheadPhase::Dropped(DropReason::Memory))
    );
    assert_eq!(
        s2.tab.handle().borrow().trim_count(),
        0,
        "no page was dropped"
    );
}

#[test]
fn a_fetch_ahead_never_compiles_runs_or_stores_anything() {
    let s = setup(RuntimeLimits::DEFAULT);
    // An answer that carries code (a full stream) is not held, and its code is never
    // compiled. (A frame-only stream cannot carry code: its decoder refuses it.)
    let bytes = PageSpec::page(
        "/p",
        ("pages", "page"),
        &[(
            "pages",
            "use rweb::prelude::*;\n// item\npub fn page() -> Document { Document::new() }",
        )],
    )
    .props(Vec::new())
    .encode()
    .all();
    s.server.answer("/p", Answer::frames(&bytes));
    let phase = run(s.tab.handle().fetch_ahead("/p").unwrap());
    assert_eq!(phase.name(), "dropped");
    let h = s.tab.handle();
    let tab = h.borrow();
    assert_eq!(tab.cache().borrow().len(), 0, "no item cached");
    assert_eq!(tab.history().0.len(), 1);
    assert_eq!(h.context().console.borrow().lines().count(), 0);
    assert_eq!(s.server.requests.borrow().len(), 2, "no symbol fetch");
}

#[test]
fn nothing_fetched_ahead_is_written_to_disk() {
    let dir = std::env::temp_dir().join(format!("rweb-ahead-disk-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let server = Server::default();
    for _ in 0..2 {
        server.answer("/", Answer::frames(&data_page("/", "Home")));
    }
    server.answer(
        "/next",
        Answer::frames(&frame_only("/next", Some(document_frame("Next")))),
    );
    let code = PageSpec::page(
        "/code",
        ("pages", "page"),
        &[(
            "pages",
            "use rweb::prelude::*;\n// item\npub fn page() -> Document { Document::new() }",
        )],
    )
    .props(Vec::new())
    .encode()
    .all();
    server.answer("/code", Answer::frames(&code));
    let rt = Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    )
    .with_page_data(DataKinds::ALL)
    .with_clock(Rc::new(|| Duration::ZERO))
    .with_cache_dir(&dir);
    let tab = rt.open_tree_tab(ORIGIN).unwrap();
    run(tab.handle().navigate("/"));
    let files = |dir: &std::path::Path| {
        let mut n = 0;
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                if e.path().is_dir() {
                    stack.push(e.path());
                } else {
                    n += 1;
                }
            }
        }
        n
    };
    let before = files(&dir);
    assert!(matches!(
        run(tab.handle().fetch_ahead("/next").unwrap()),
        AheadPhase::Held { .. }
    ));
    assert_eq!(
        run(tab.handle().fetch_ahead("/code").unwrap()).name(),
        "dropped"
    );
    // Leaving the page (and closing the tab) flushes whatever the tab writes: still nothing
    // of what was fetched ahead.
    run(tab.handle().navigate("/"));
    assert_eq!(tab.handle().state_name(), "ready");
    drop(tab);
    drop(rt);
    assert_eq!(files(&dir), before);
    let _ = std::fs::remove_dir_all(&dir);
}
