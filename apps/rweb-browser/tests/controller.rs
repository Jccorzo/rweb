//! A browser tab without a window, against the runtime's scripted server: navigation by
//! address, link and `Navigator`, across origins, back and forward with scroll positions,
//! reload, failures and retry, the navigation generation, permission prompts and pills,
//! crashes, and what closing a tab releases. Document pages come as their data; interactive
//! pages are `tests/fixture-guest`'s, run as its guest module.

#[path = "../../../crates/rweb-runtime/tests/support/mod.rs"]
mod support;

mod fixture;

use std::cell::Cell;
use std::rc::Rc;

use rweb::data::PageData;
use rweb::doc::{DocBlock, Document, InlineSpan};
use rweb::scene::{Camera3d, Model3d, Scene3dDesc, wire};
use rweb_browser::address::{Address, Security};
use rweb_browser::embedder::{BrowserEmbedder, ServiceRequest};
use rweb_browser::tab::PageOutput;
use rweb_browser::tab::{BrowserTab, LoadState, Nav, PageView, Slot, error_heading};
use rweb_browser::tabs::Tabs;
use rweb_browser::urlbar::{Label, Progress, TypingEvent, UrlBar};
use rweb_flow::fenwick::ScrollAnchor;
use rweb_flow::units::Lu;
use rweb_protocol::frame::{
    Compressed, FRAME_HEADER_LEN, STREAM_HEADER_LEN, StreamFlags, VersionSkew,
};
use rweb_protocol::payload::RouteHeader;
use rweb_protocol::{Capability, CapabilityMask, Frame, FrameEncoder};
use rweb_runtime::caps::{Answer as Choice, Ask, GrantScope};
use rweb_runtime::tab::TabError;
use rweb_runtime::transport::{FetchError, Fetcher, LocalFuture, Request, Response};
use rweb_runtime::{Runtime, RuntimeLimits};
use support::*;

const OTHER: &str = "http://localhost:4000";

/// A document page titled `title`, linking to each of `links`, as its data.
fn doc_bytes(path: &str, title: &str, links: &[&str]) -> Vec<u8> {
    let mut spans = vec![InlineSpan::text("see ")];
    if links.is_empty() {
        spans.push(InlineSpan::text("nothing"));
    }
    spans.extend(links.iter().map(|l| InlineSpan::link(*l, *l)));
    let doc = Document::new()
        .title(title)
        .block(DocBlock::heading(1, title))
        .block(DocBlock::paragraph(spans));
    data_page(path, &PageData::Document(doc))
}

fn serve_doc(server: &Server, path: &str, title: &str, links: &[&str]) {
    server.answer(path, Answer::frames(&doc_bytes(path, title, links)));
}

/// Serves the fixture's page of route `route` at `path`, asking for `cap`.
fn serve_cap_page(server: &Server, path: &str, route: &str, cap: Capability) {
    fixture::serve(server, path, route, CapabilityMask::EMPTY.with(cap));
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
    let runtime = fixture::runtime(&server, embedder.clone());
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

/// Runs `nav` to its end and reports it to the tab, which must take it; then the page's tasks
/// (a guest's fetch, compile and start).
fn drive(tab: &mut BrowserTab, nav: Nav) {
    let result = fixture::block_on(nav.future);
    assert!(
        tab.finished(nav.generation, result).taken(),
        "an overtaken navigation"
    );
    assert!(fixture::run_tasks(tab).is_none());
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
        } => root.find("status").expect("status").text(),
        other => panic!("not an element page: {other:?}"),
    }
}

/// Clicks `id` and runs the tasks it spawned; the navigation the page asked for, if any.
fn click(tab: &mut BrowserTab, id: &str) -> Option<Nav> {
    fixture::click(tab, id)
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
    assert_eq!(s.tab.title(), "Page A");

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
    let bytes = doc_bytes("/slow", "Slow", &[]);
    // The stream's header and its route header; then the data.
    let header_end = STREAM_HEADER_LEN
        + FRAME_HEADER_LEN
        + u32::from_le_bytes(
            bytes[STREAM_HEADER_LEN + 5..STREAM_HEADER_LEN + 9]
                .try_into()
                .unwrap(),
        ) as usize;
    let (head, data) = bytes.split_at(header_end);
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
    assert!(!s.tab.is_reached(), "nothing was heard of the site yet");
    pipe.push(head);
    assert!(poll_once(&mut future).is_none());
    assert!(
        poll_once(&mut changed).is_some(),
        "the window is told to redraw"
    );
    // The page's data is on its way.
    assert_eq!(
        s.tab.url_bar(),
        UrlBar::Loading {
            progress: Progress::Page
        }
    );
    assert!(s.tab.is_reached());
    pipe.push(data);
    pipe.close();
    let result = run(future);
    assert!(s.tab.finished(generation, result).taken());
    assert_eq!(s.tab.url_bar(), UrlBar::Idle);
    assert_eq!(title(&mut s.tab), "Slow");
}

#[test]
fn a_site_is_reached_while_it_answers() {
    let mut s = setup();
    assert!(!s.tab.is_reached());
    serve_doc(&s.server, "/a", "A", &[]);
    step(&mut s.tab, |t| t.open(at(ORIGIN, "/a")));
    assert!(s.tab.is_reached());
    // Its next page is on its way; then there is none.
    let nav = s.tab.open(at(ORIGIN, "/missing"));
    assert!(s.tab.is_reached());
    drive(&mut s.tab, nav);
    assert!(matches!(
        s.tab.load_state(),
        LoadState::Failed {
            last_good: true,
            ..
        }
    ));
    assert!(s.tab.is_reached(), "its page before still shows");
    // A site that does not answer was not, though its address says how it would be protected.
    let nav = s.tab.open(at("https://nobody.test", "/"));
    assert!(!s.tab.is_reached());
    drive(&mut s.tab, nav);
    assert!(matches!(s.tab.load_state(), LoadState::Failed { .. }));
    assert!(!s.tab.is_reached());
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
    let first_runtime_tab = s.tab.runtime_tab().unwrap().context().tab;

    // A document link.
    let nav = s.tab.follow_link("/b").unwrap();
    drive(&mut s.tab, nav);
    assert_eq!(title(&mut s.tab), "B");
    assert!(s.tab.follow_link("javascript:alert(1)").is_err());

    // A page's `Navigator.go` to another origin: the runtime tab is replaced.
    serve_cap_page(&s.server, "/nav/c", "/nav/{place}", Capability::Navigator);
    step(&mut s.tab, |t| t.open(at(ORIGIN, "/nav/c")));
    s.server.answer_url(
        "http://localhost:4000/c",
        Answer::frames(&doc_bytes("/c", "C on the other origin", &[])),
    );
    let nav = click(&mut s.tab, "go").expect("the page asked to navigate");
    drive(&mut s.tab, nav);
    assert_eq!(title(&mut s.tab), "C on the other origin");
    let second = s.tab.runtime_tab().unwrap().context();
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
            "http://app.test/nav/c",
            "http://localhost:4000/c"
        ]
    );

    // Back across the origin switch: a fresh runtime tab for app.test loads the page again
    // (its module is held: only the page is asked for).
    fixture::serve_page(
        &s.server,
        "/nav/c",
        "/nav/{place}",
        CapabilityMask::EMPTY.with(Capability::Navigator),
    );
    let before = requests(&s.server);
    step(&mut s.tab, |t| t.back().unwrap());
    assert_eq!(s.tab.address(), Some(&at(ORIGIN, "/nav/c")));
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
    let PageView::Page { page: b_page, .. } = s.tab.render() else {
        panic!()
    };
    assert_eq!(
        s.tab.take_scroll_restore(b_page),
        None,
        "a new page starts at the top"
    );
    assert!(s.tab.history().can_go_back());

    // Same origin: the runtime's own back, without the network.
    let before = requests(&s.server);
    step(&mut s.tab, |t| t.back().unwrap());
    assert_eq!(requests(&s.server), before);
    assert_eq!(title(&mut s.tab), "A");
    assert_eq!(s.tab.take_scroll_restore(a_page), Some(anchor));
    assert_eq!(s.tab.take_scroll_restore(a_page), None, "taken once");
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
fn a_page_left_before_its_load_was_wound_up_keeps_its_scroll_position() {
    let mut s = setup();
    serve_doc(&s.server, "/a", "A", &["/b"]);
    serve_doc(&s.server, "/b", "B", &[]);
    // The page is there and drawn, and the window has not yet said its load finished.
    let nav = s.tab.open(at(ORIGIN, "/a"));
    fixture::block_on(nav.future).unwrap();
    let PageView::Page { page, .. } = s.tab.render() else {
        panic!()
    };
    let anchor = ScrollAnchor {
        block: 1,
        offset: Lu::whole_px(30),
    };
    s.tab.note_scroll(page, anchor);
    step(&mut s.tab, |t| t.follow_link("/b").unwrap());
    step(&mut s.tab, |t| t.back().unwrap());
    assert_eq!(title(&mut s.tab), "A");
    assert_eq!(s.tab.take_scroll_restore(page), Some(anchor));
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
fn what_did_not_load_over_an_older_page_is_what_reload_asks_for() {
    // It answered that there is no such page, it did not answer, and the user stopped it.
    for (case, answer) in [
        (
            "404",
            Some(Answer::full(404, "text/plain", b"no such page")),
        ),
        ("no answer", None),
        ("stopped", Some(Answer::fed().0)),
    ] {
        let mut s = setup();
        for (path, name) in [("/a", "A"), ("/b", "B")] {
            serve_doc(&s.server, path, name, &[]);
            step(&mut s.tab, |t| t.open(at(ORIGIN, path)));
        }
        let is_stopped = case == "stopped";
        if let Some(answer) = answer {
            s.server.answer("/c", answer);
        }
        let nav = s.tab.open(at(ORIGIN, "/c"));
        if is_stopped {
            let mut load = nav.future;
            assert!(poll_once(&mut load).is_none());
            s.tab.stop();
        } else {
            drive(&mut s.tab, nav);
            assert!(s.tab.url_bar().offers_retry(s.tab.typing()), "{case}");
        }
        assert_eq!(s.tab.address(), Some(&at(ORIGIN, "/c")), "{case}");
        // As often as it is asked for.
        s.server
            .answer("/c", Answer::full(500, "text/plain", b"down"));
        step(&mut s.tab, |t| t.reload().unwrap());
        assert!(s.tab.url_bar().offers_retry(s.tab.typing()), "{case}");
        serve_doc(&s.server, "/c", "C", &[]);
        step(&mut s.tab, |t| t.reload().unwrap());
        assert_eq!(title(&mut s.tab), "C", "{case}");
        assert_eq!(s.server.requests_to("/c"), 3, "{case}");
        assert_eq!(s.server.requests_to("/b"), 1, "{case}");
        // It is in the history as if it had come at first.
        let asked = requests(&s.server);
        for (step_to, name) in [(-1, "B"), (-1, "A"), (1, "B"), (1, "C")] {
            step(&mut s.tab, |t| match step_to {
                -1 => t.back().unwrap(),
                _ => t.forward().unwrap(),
            });
            assert_eq!(title(&mut s.tab), name, "{case}");
        }
        assert!(!s.tab.history().can_go_forward());
        assert_eq!(requests(&s.server), asked, "{case}: they were kept");
        // Of one that came, reload is of that one.
        serve_doc(&s.server, "/c", "C again", &[]);
        step(&mut s.tab, |t| t.reload().unwrap());
        assert_eq!(title(&mut s.tab), "C again", "{case}");
    }
}

/// What stands before the address is true at any time: how the connection of the page is protected that
/// shows, how that of one would be that is on its way, or that none came.
#[test]
fn the_label_says_how_the_page_came_or_that_none_did() {
    const SAFE: &str = "https://shop.test";
    let serve = |server: &Server| {
        let page = Answer::frames(&doc_bytes("/", "Hats", &[]));
        server.answer_url(&format!("{SAFE}/"), page);
    };
    let of = |security, came| Some(Label::Connection { security, came });
    let mut s = setup();
    assert_eq!(s.tab.label(), None, "a blank tab has no address");
    // On its way.
    let (answer, body) = Answer::fed();
    s.server.answer_url(&format!("{SAFE}/"), answer);
    let nav = s.tab.open(at(SAFE, "/"));
    assert_eq!(s.tab.label(), of(Security::Https, false));
    assert_eq!(s.tab.label().unwrap().says(), "https");
    // It came, and shows while it is loaded again.
    body.push(&doc_bytes("/", "Hats", &[]));
    body.close();
    drive(&mut s.tab, nav);
    assert_eq!(s.tab.label(), of(Security::Https, true));
    serve(&s.server);
    let nav = s.tab.reload().unwrap();
    assert_eq!(s.tab.label(), of(Security::Https, true));
    drive(&mut s.tab, nav);
    assert_eq!(s.tab.label(), of(Security::Https, true));
    // Another one, which does not come: not how the page came that still shows.
    let (answer, body) = Answer::fed();
    s.server.answer("/a", answer);
    let nav = s.tab.open(at(ORIGIN, "/a"));
    assert_eq!(s.tab.label(), of(Security::LoopbackHttp, false));
    assert_eq!(s.tab.label().unwrap().says(), "dev http");
    body.close();
    drive(&mut s.tab, nav);
    assert_eq!(s.tab.label(), Some(Label::Failed("Not loaded")));
    assert_eq!(s.tab.label().unwrap().says(), "Not loaded");
    // It says that no longer once it is asked for again, nor how one came.
    let (answer, _body) = Answer::fed();
    s.server.answer("/a", answer);
    let mut nav = s.tab.reload().unwrap().future;
    assert!(poll_once(&mut nav).is_none());
    assert_eq!(s.tab.label(), of(Security::LoopbackHttp, false));
    s.tab.stop();
    assert_eq!(s.tab.label(), of(Security::LoopbackHttp, false));
}

/// The stream of a scene page at `path`, its data in `frame`.
fn scene_bytes(path: &str, frame: &Frame) -> Vec<u8> {
    let mut enc = FrameEncoder::new(StreamFlags::PAGE_DATA);
    enc.push(&Frame::RouteHeader(RouteHeader {
        target: path.to_owned(),
        capabilities: CapabilityMask::EMPTY,
    }))
    .unwrap();
    enc.push(frame).unwrap();
    enc.finish().unwrap()
}

#[test]
fn a_scene_that_breaks_its_form_shows_what_is_wrong_with_it_and_retry_recovers() {
    let scene =
        Scene3dDesc::new(Camera3d::perspective(45.0)).model(Model3d::new("chair", "/chair.glb"));
    let written = |raw: &[u8]| {
        Frame::SceneDesc(Compressed {
            uncompressed_len: raw.len() as u32,
            bytes: zstd::encode_all(raw, 3).unwrap(),
        })
    };
    let good = wire::encode(&scene).unwrap();
    // A model of another host, a scene cut short, one of a later version, and one that says it is
    // larger than a scene may be.
    let mut elsewhere = good.clone();
    let src = good.windows(4).position(|w| w == b"/cha").unwrap();
    elsewhere[src + 1] = b'/';
    let mut later = good.clone();
    later[0] = 2;
    let huge = Frame::SceneDesc(Compressed {
        uncompressed_len: wire::MAX_SCENE_BYTES as u32 + 1,
        bytes: Vec::new(),
    });
    for (bad, says) in [
        (
            written(&elsewhere),
            "models[0]: `src` is not a path on the page's origin",
        ),
        (
            written(&good[..good.len() - 1]),
            "a length of 19 runs past the bytes left",
        ),
        (written(&later), "version"),
        (huge, "larger than 1048576 bytes"),
    ] {
        let mut s = setup();
        s.server
            .answer("/x", Answer::frames(&scene_bytes("/x", &bad)));
        step(&mut s.tab, |t| t.open(at(ORIGIN, "/x")));
        // No part of the scene, and the reason.
        let PageView::Error(error) = s.tab.render() else {
            panic!("{says}: {:?}", s.tab.render())
        };
        assert!(matches!(error, TabError::Load(_)), "{error:?}");
        assert!(error.to_string().contains(says), "{says}: {error}");
        assert!(matches!(s.tab.load_state(), LoadState::Failed { .. }));

        s.server
            .answer("/x", Answer::frames(&scene_bytes("/x", &written(&good))));
        step(&mut s.tab, |t| t.reload().unwrap());
        match s.tab.render() {
            PageView::Page {
                output: PageOutput::Scene(shown),
                banner: None,
                ..
            } => assert_eq!(*shown, scene),
            other => panic!("{says}: {other:?}"),
        }
    }
}

#[test]
fn a_stream_of_another_major_shows_only_the_page_saying_which_side_is_out_of_date() {
    for (major, skew, heading, retry) in [
        (
            1,
            VersionSkew::SiteOutOfDate,
            "This site is out of date",
            true,
        ),
        (
            3,
            VersionSkew::ClientOutOfDate,
            "This browser is out of date",
            false,
        ),
    ] {
        let mut s = setup();
        let mut bytes = doc_bytes("/x", "Never shown", &[]);
        bytes[4] = major;
        s.server.answer("/x", Answer::frames(&bytes));
        step(&mut s.tab, |t| t.open(at(ORIGIN, "/x")));
        let PageView::Error(e) = s.tab.render() else {
            panic!("major {major}: {:?}", s.tab.render())
        };
        assert_eq!(e, TabError::Version(skew));
        assert_eq!(error_heading(&e), (heading, retry));
        assert!(e.to_string().contains("out of date"), "{e}");
        assert!(
            matches!(
                s.tab.load_state(),
                LoadState::Failed {
                    last_good: false,
                    ..
                }
            ),
            "{:?}",
            s.tab.load_state()
        );
    }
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
    let result = fixture::block_on(slow_future);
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
    let result = fixture::block_on(slow_future);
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
    serve_cap_page(&s.server, "/p", "/clipboard", Capability::ClipboardRead);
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
    fixture::serve_page(
        &s.server,
        "/p",
        "/clipboard",
        CapabilityMask::EMPTY.with(Capability::ClipboardRead),
    );
    step(&mut s.tab, |t| t.reload().unwrap());
    let prompt = s.tab.prompt().expect("asked again");
    assert!(s.runtime.answer_prompt(prompt.id, Choice::AllowSession));
    assert!(!s.runtime.answer_prompt(prompt.id, Choice::Deny), "stale");
    s.tab.render();
    let tasks = s.tab.click("read").unwrap();
    // The read waits for the window, which answers it.
    let mut asked = 0;
    let result = fixture::block_on_serving(tasks.future, || {
        for r in s.embedder.take_requests() {
            match r {
                ServiceRequest::ClipboardRead(tx) => {
                    asked += 1;
                    tx.send(Ok("copied".into())).unwrap()
                }
                other => panic!("{other:?}"),
            }
        }
    });
    assert_eq!(asked, 1);
    assert!(s.tab.tasks_done(tasks.tab, result).is_none());
    assert!(fixture::run_tasks(&mut s.tab).is_none());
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
    let runtime = Rc::new(rweb_browser::runtime(
        fetcher.clone(),
        Rc::new(BrowserEmbedder::new()),
        RuntimeLimits::DEFAULT,
        None,
    ));
    let mut tab = BrowserTab::new(runtime.clone());
    let mut other = BrowserTab::new(runtime);
    serve_doc(&server, "/fine", "Fine", &[]);
    step(&mut other, |t| t.open(at(ORIGIN, "/fine")));

    serve_doc(&server, "/boom", "Boom", &[]);
    let nav = tab.open(at(ORIGIN, "/boom"));
    let result = fixture::block_on(nav.future);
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
    let handle = tabs.active().runtime_tab().unwrap().clone();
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
    // The page's data is held.
    let memory = handle.borrow().memory();
    assert!(memory.page > 0, "{memory:?}");

    assert!(tabs.close(0));
    assert_eq!(handle.state_name(), "closed");
    let memory = handle.borrow().memory();
    assert_eq!(memory.page + memory.history, 0, "{memory:?}");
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

/// What the row below the header says, if there is one.
fn row(tab: &mut BrowserTab) -> Option<String> {
    let banner = match tab.render() {
        PageView::Page { banner, .. } => banner,
        _ => None,
    };
    tab.strip(banner.as_ref()).map(|strip| strip.says)
}

/// Begins `nav` and stops it while nobody has answered.
fn begin_and_stop(tab: &mut BrowserTab, nav: Nav) {
    let mut load = nav.future;
    assert!(poll_once(&mut load).is_none());
    assert_eq!(row(tab), None, "it is still on its way");
    tab.stop();
}

#[test]
fn what_the_user_stopped_is_said_while_another_page_shows() {
    let mut s = setup();
    fixture::serve(&s.server, "/i", "/counter", CapabilityMask::EMPTY);
    step(&mut s.tab, |t| t.open(at(ORIGIN, "/i")));
    serve_doc(&s.server, "/b", "B", &[]);
    step(&mut s.tab, |t| t.open(at(ORIGIN, "/b")));
    assert_eq!(row(&mut s.tab), None);
    // An address that showed once before, and one that never did.
    let (answer, _body) = Answer::fed();
    s.server.answer("/i", answer);
    let nav = s.tab.back().unwrap();
    begin_and_stop(&mut s.tab, nav);
    let says = "Could not open /i: you stopped it. You still see /b.";
    assert_eq!(row(&mut s.tab).as_deref(), Some(says));
    let (answer, _body) = Answer::fed();
    s.server.answer("/c", answer);
    let nav = s.tab.open(at(ORIGIN, "/c"));
    begin_and_stop(&mut s.tab, nav);
    let says = "Could not open /c: you stopped it. You still see /b.";
    assert_eq!(row(&mut s.tab).as_deref(), Some(says));
    // Not once it came, nor over the page itself.
    serve_doc(&s.server, "/c", "C", &[]);
    step(&mut s.tab, |t| t.reload().unwrap());
    assert_eq!(row(&mut s.tab), None);
    let (answer, _body) = Answer::fed();
    s.server.answer("/c", answer);
    let nav = s.tab.reload().unwrap();
    begin_and_stop(&mut s.tab, nav);
    assert_eq!(row(&mut s.tab), None);
}

/// The first part of another site's page shows while it holds the rest back: that is not the first site's.
#[test]
fn a_page_that_a_redirect_led_to_shows_under_its_own_address_from_the_start() {
    let mut s = setup();
    const BANK: &str = "https://bank.test";
    const EVIL: &str = "https://evil.test";
    let to = Answer::full(302, "text/plain", b"").header("location", &format!("{EVIL}/login"));
    s.server.answer_url(&format!("{BANK}/out"), to);
    let doc = Document::new()
        .title("Your bank")
        .block(DocBlock::heading(1, "Sign in"))
        .block(DocBlock::text("more"));
    let (answer, body) = Answer::fed();
    s.server.answer_url(&format!("{EVIL}/login"), answer);
    let nav = s.tab.open(at(BANK, "/out"));
    let result = fixture::block_on(nav.future);
    let next = s.tab.finished(nav.generation, result).next();
    let next = next.expect("it goes on");
    let of = |came| {
        Some(Label::Connection {
            security: Security::Https,
            came,
        })
    };
    assert_eq!(s.tab.address(), Some(&at(EVIL, "/login")));
    assert_eq!((s.tab.label(), s.tab.is_reached()), (of(false), false));
    for part in &content_parts("/login", &doc, &[1])[..2] {
        body.push(part);
    }
    let mut load = next.future;
    assert!(poll_once(&mut load).is_none());
    assert_eq!(s.tab.title(), "Your bank");
    assert_eq!(s.tab.address(), Some(&at(EVIL, "/login")));
    // That much of it came.
    assert_eq!(s.tab.label(), of(true));
    s.tab.stop();
    assert_eq!(s.tab.label(), of(true));
    assert_eq!(s.tab.history().entries().len(), 1);
}

/// That a page of the address came once is not that it is here.
#[test]
fn a_connection_is_no_protected_one_before_a_page_came_over_it_again() {
    const SAFE: &str = "https://shop.test";
    let mut s = setup();
    let page = Answer::frames(&doc_bytes("/", "Hats", &[]));
    s.server.answer_url(&format!("{SAFE}/"), page);
    step(&mut s.tab, |t| t.open(at(SAFE, "/")));
    serve_doc(&s.server, "/a", "A", &[]);
    step(&mut s.tab, |t| t.open(at(ORIGIN, "/a")));
    let (answer, _body) = Answer::fed();
    s.server.answer_url(&format!("{SAFE}/"), answer);
    let mut load = s.tab.back().unwrap().future;
    assert!(poll_once(&mut load).is_none());
    let faint = Some(Label::Connection {
        security: Security::Https,
        came: false,
    });
    assert_eq!(s.tab.label(), faint);
    s.tab.stop();
    assert_eq!(s.tab.label(), faint);
}

/// An interactive page is loaded again by each of these, and a document that was kept by none.
#[test]
fn pages_that_were_kept_are_there_after_an_interactive_one_or_one_that_did_not_come() {
    let mut s = setup();
    for (path, name) in [("/a", "A"), ("/b", "B")] {
        serve_doc(&s.server, path, name, &[]);
        step(&mut s.tab, |t| t.open(at(ORIGIN, path)));
    }
    let interactive =
        |s: &Setup| fixture::serve(&s.server, "/i", "/counter", CapabilityMask::EMPTY);
    interactive(&s);
    step(&mut s.tab, |t| t.open(at(ORIGIN, "/i")));
    interactive(&s);
    step(&mut s.tab, |t| t.reload().unwrap());
    // Nobody answers for these.
    step(&mut s.tab, |t| t.open(at(ORIGIN, "/none")));
    interactive(&s);
    step(&mut s.tab, |t| t.back().unwrap());
    let is_interactive = |tab: &mut BrowserTab| match tab.render() {
        PageView::Page { output, banner, .. } => {
            matches!(output, PageOutput::Element(_)) && banner.is_none()
        }
        _ => false,
    };
    assert!(is_interactive(&mut s.tab));
    for name in ["B", "A"] {
        step(&mut s.tab, |t| t.back().unwrap());
        assert_eq!(title(&mut s.tab), name);
    }
    step(&mut s.tab, |t| t.forward().unwrap());
    assert_eq!(title(&mut s.tab), "B");
    interactive(&s);
    step(&mut s.tab, |t| t.forward().unwrap());
    step(&mut s.tab, |t| t.back().unwrap());
    assert_eq!(title(&mut s.tab), "B");
    // From a page that did not come it is the one that still shows, also while that is on its way.
    step(&mut s.tab, |t| t.open(at(ORIGIN, "/none")));
    step(&mut s.tab, |t| t.back().unwrap());
    assert_eq!((title(&mut s.tab), row(&mut s.tab)), ("B".into(), None));
    let (answer, _body) = Answer::fed();
    s.server.answer("/slow", answer);
    let mut slow = s.tab.open(at(ORIGIN, "/slow")).future;
    assert!(poll_once(&mut slow).is_none());
    step(&mut s.tab, |t| t.back().unwrap());
    assert_eq!(title(&mut s.tab), "B");
    assert!(matches!(s.tab.load_state(), LoadState::Ready { .. }));
    let asked = ["/a", "/b", "/i"].map(|path| s.server.requests_to(path));
    assert_eq!(asked, [1, 1, 4]);
}

/// Each alone: the document before an interactive page is there after that was loaded again, and after it was
/// gone back to.
#[test]
fn a_document_behind_an_interactive_page_is_asked_for_once() {
    for is_reloaded in [true, false] {
        let mut s = setup();
        let interactive =
            |s: &Setup| fixture::serve(&s.server, "/i", "/counter", CapabilityMask::EMPTY);
        serve_doc(&s.server, "/a", "A", &[]);
        step(&mut s.tab, |t| t.open(at(ORIGIN, "/a")));
        interactive(&s);
        step(&mut s.tab, |t| t.open(at(ORIGIN, "/i")));
        interactive(&s);
        if is_reloaded {
            step(&mut s.tab, |t| t.reload().unwrap());
        } else {
            serve_doc(&s.server, "/b", "B", &[]);
            step(&mut s.tab, |t| t.open(at(ORIGIN, "/b")));
            step(&mut s.tab, |t| t.back().unwrap());
        }
        assert_eq!(s.server.requests_to("/i"), 2);
        step(&mut s.tab, |t| t.back().unwrap());
        assert_eq!(title(&mut s.tab), "A");
        assert_eq!(s.server.requests_to("/a"), 1, "{is_reloaded}");
    }
}

#[test]
fn tabs_of_the_same_title_are_told_apart_in_as_plain_a_way() {
    const HERE: &str = "http://127.0.0.1:4000";
    let s = setup();
    let mut tabs = Tabs::new(s.runtime.clone());
    let odd = format!("/x/a\u{202e}gpj.exe{}", "z".repeat(4000));
    for (i, path) in ["/x/b", &odd].into_iter().enumerate() {
        if i > 0 {
            tabs.new_tab();
        }
        let page = Answer::frames(&doc_bytes(path, "Order", &[]));
        s.server.answer_url(&format!("{HERE}{path}"), page);
        let nav = tabs.active_mut().submit(&format!("{HERE}{path}"));
        drive(tabs.active_mut(), nav.expect("an address"));
        assert_eq!(tabs.active().title(), "Order");
    }
    let titles = tabs.titles();
    assert_eq!(titles[0].1, "Order · b");
    let title = &titles[1].1;
    assert!(title.starts_with("Order · agpj.exe") && title.len() < 200);
}
