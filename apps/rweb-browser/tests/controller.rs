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
use std::time::Duration;

use rweb::data::PageData;
use rweb::doc::{DocBlock, Document, InlineSpan};
use rweb::scene::{Camera3d, Model3d, Scene3dDesc, wire};
use rweb_browser::address::{Address, Security};
use rweb_browser::embedder::{BrowserEmbedder, ServiceRequest};
use rweb_browser::history::LeftAt;
use rweb_browser::site_icon::site_of;
use rweb_browser::tab::PageOutput;
use rweb_browser::tab::{BrowserTab, LoadState, Nav, PageView, Slot};
use rweb_browser::tabs::Tabs;
use rweb_browser::text_size::TextSize;
use rweb_browser::trouble::{Trouble, Wait, is_not_secure};
use rweb_browser::urlbar::{Label, Progress, Typing, TypingEvent, UrlBar};
use rweb_flow::fenwick::ScrollAnchor;
use rweb_flow::units::Lu;
use rweb_protocol::cookie::SiteContext;
use rweb_protocol::frame::{
    Compressed, FRAME_HEADER_LEN, STREAM_HEADER_LEN, StreamFlags, VersionSkew,
};
use rweb_protocol::payload::RouteHeader;
use rweb_protocol::{Capability, CapabilityMask, Frame, FrameEncoder};
use rweb_runtime::caps::{Answer as Choice, Ask, GrantScope};
use rweb_runtime::tab::TabError;
use rweb_runtime::transport::{
    FetchError, FetchErrorKind, Fetcher, LoadError, LocalFuture, Request, Response,
};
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

/// The stream's header and its route header; then the data.
fn head_and_data(stream: &[u8]) -> (&[u8], &[u8]) {
    let len = &stream[STREAM_HEADER_LEN + 5..STREAM_HEADER_LEN + 9];
    let len = u32::from_le_bytes(len.try_into().unwrap()) as usize;
    stream.split_at(STREAM_HEADER_LEN + FRAME_HEADER_LEN + len)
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

    // A refused address changes nothing but the bar, where it still is.
    assert!(s.tab.submit("http://example.com/").is_none());
    let text = "http://example.com/".to_owned();
    assert_eq!(s.tab.url_bar(), UrlBar::Editing { text });
    let why = "rweb opens http only from this computer. Try https://example.com/ instead.";
    assert!(matches!(s.tab.typing(), Typing::Refused { error, .. } if error == why));
    assert_eq!(title(&mut s.tab), "Page A");
    s.tab.type_event(TypingEvent::Escape);
    assert_eq!(s.tab.url_bar(), UrlBar::Idle);
}

#[test]
fn the_bar_follows_the_load_through_its_stages() {
    let mut s = setup();
    let (answer, pipe) = Answer::awaited();
    s.server.answer("/slow", answer);
    let bytes = doc_bytes("/slow", "Slow", &[]);
    let (head, data) = head_and_data(&bytes);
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
    // The server answers, and nothing of the page is here yet.
    pipe.push(b"");
    assert!(poll_once(&mut future).is_none());
    assert!(
        poll_once(&mut changed).is_some(),
        "the window is told to redraw"
    );
    assert_eq!(
        s.tab.url_bar(),
        UrlBar::Loading {
            progress: Progress::Answered
        }
    );
    pipe.push(head);
    assert!(poll_once(&mut future).is_none());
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

/// Where the reader of a page was.
fn left() -> LeftAt {
    LeftAt {
        anchor: ScrollAnchor {
            block: 1,
            offset: Lu::whole_px(30),
        },
        text_size: TextSize::NORMAL.larger(),
        spot: None,
    }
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
    // The window records the scroll before it leaves the page.
    let left = left();
    s.tab.note_scroll(a_page, left.clone());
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
    assert_eq!(s.tab.take_scroll_restore(a_page), Some(left));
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
    let left = left();
    s.tab.note_scroll(page, left.clone());
    step(&mut s.tab, |t| t.follow_link("/b").unwrap());
    step(&mut s.tab, |t| t.back().unwrap());
    assert_eq!(title(&mut s.tab), "A");
    assert_eq!(s.tab.take_scroll_restore(page), Some(left));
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
    // The header says that in two words, whatever the server had to say.
    assert_eq!(s.tab.label(), Some(Label::Failed("Not loaded")));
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
            assert_eq!(s.tab.label(), Some(Label::Failed("Not loaded")), "{case}");
        }
        assert_eq!(s.tab.address(), Some(&at(ORIGIN, "/c")), "{case}");
        // As often as it is asked for.
        s.server
            .answer("/c", Answer::full(500, "text/plain", b"down"));
        step(&mut s.tab, |t| t.reload().unwrap());
        let banner = match s.tab.render() {
            PageView::Page { banner, .. } => banner.expect("why it did not come"),
            other => panic!("{case}: {other:?}"),
        };
        assert!(s.tab.strip(Some(&banner)).unwrap().try_again, "{case}");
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
        assert!(matches!(error, TabError::Load { .. }), "{error:?}");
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
        let trouble = Trouble::failed(&at(ORIGIN, "/x"), &e);
        assert_eq!((&*trouble.title, trouble.try_again), (heading, retry));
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
    assert!(matches!(s.tab.load_state(), LoadState::Ready { .. }));
    assert!(!s.tab.finished(nav.generation, Ok(())).taken());
}

/// Begins to load `address`, whose answer does not come, and stops that.
fn stop_at(s: &mut Setup, address: &Address) {
    let (answer, _pipe) = Answer::fed();
    s.server.answer_url(&address.url(), answer);
    let nav = s.tab.open(address.clone());
    let mut f = nav.future;
    assert!(poll_once(&mut f).is_none());
    assert!(matches!(s.tab.load_state(), LoadState::Loading { .. }));
    s.tab.stop();
    drop(f);
    assert!(!s.tab.finished(nav.generation, Ok(())).taken());
}

/// The tab says that the load of `address` was stopped, and nothing of a page.
fn assert_stopped(tab: &mut BrowserTab, address: &Address) {
    let stopped = LoadState::Stopped {
        address: address.clone(),
    };
    assert_eq!(tab.load_state(), stopped);
    let view = tab.render();
    assert!(
        matches!(&view, PageView::Stopped { address: at } if at == address),
        "{view:?}"
    );
    // The bar shows the address, and nothing that went wrong.
    assert_eq!(tab.url_bar(), UrlBar::Idle);
    assert_eq!(tab.address(), Some(address));
    assert_eq!(tab.notice(), None);
}

#[test]
fn a_load_stopped_with_nothing_to_show_says_so_and_can_go_on() {
    let mut s = setup();
    // An empty tab has nothing to stop.
    s.tab.stop();
    assert_eq!(s.tab.load_state(), LoadState::Blank);
    assert!(matches!(s.tab.render(), PageView::Blank));

    // The first page of a tab: there is nowhere to go back to, and reload loads it.
    let slow = at(ORIGIN, "/slow");
    stop_at(&mut s, &slow);
    assert_stopped(&mut s.tab, &slow);
    assert!(!s.tab.history().can_go_back());
    assert_eq!(s.tab.wait(), None);
    // Stopped is stopped, however often.
    s.tab.stop();
    assert_stopped(&mut s.tab, &slow);
    serve_doc(&s.server, "/slow", "Slow", &[]);
    step(&mut s.tab, |t| t.reload().unwrap());
    assert_eq!(title(&mut s.tab), "Slow");
    assert!(matches!(s.tab.load_state(), LoadState::Ready { .. }));

    // Nor does a page come back that was left before the one that is left now.
    fixture::serve(&s.server, "/counter", "/counter", CapabilityMask::EMPTY);
    step(&mut s.tab, |t| t.open(at(ORIGIN, "/counter")));
    assert!(matches!(s.tab.load_state(), LoadState::Ready { .. }));
    let slower = at(ORIGIN, "/slower");
    stop_at(&mut s, &slower);
    assert_stopped(&mut s.tab, &slower);
    serve_doc(&s.server, "/slow", "Slow", &[]);
    step(&mut s.tab, |t| t.open(slow.clone()));

    // On another origin the page before is gone: back goes to it, and the history is as it was.
    let other = at(OTHER, "/never");
    stop_at(&mut s, &other);
    assert_stopped(&mut s.tab, &other);
    assert!(s.tab.history().can_go_back() && !s.tab.history().can_go_forward());
    serve_doc(&s.server, "/slow", "Slow", &[]);
    step(&mut s.tab, |t| t.back().unwrap());
    assert_eq!(title(&mut s.tab), "Slow");
    assert!(s.tab.history().can_go_forward());

    // Going elsewhere ends it as well.
    stop_at(&mut s, &other);
    assert_stopped(&mut s.tab, &other);
    let o = Answer::frames(&doc_bytes("/o", "O", &[]));
    s.server.answer_url("http://localhost:4000/o", o);
    step(&mut s.tab, |t| t.open(at(OTHER, "/o")));
    assert_eq!(title(&mut s.tab), "O");
    // What failed was not stopped, whether or not the user tries to stop it afterwards.
    s.server
        .answer("/x", Answer::full(500, "text/plain", b"down"));
    step(&mut s.tab, |t| t.open(at(ORIGIN, "/x")));
    s.tab.stop();
    assert!(matches!(s.tab.load_state(), LoadState::Failed { .. }));
    assert!(matches!(s.tab.render(), PageView::Error(_)));
}

#[test]
fn a_page_stopped_before_its_guest_ran_with_no_first_frame_was_not_loaded() {
    let mut s = setup();
    // The page came, and its module does not.
    fixture::serve_page(&s.server, "/counter", "/counter", CapabilityMask::EMPTY);
    let module = rweb_runtime::guest::ModuleHash::of(fixture::module());
    let (answer, _pipe) = Answer::fed();
    s.server
        .answer(&rweb_protocol::http::guest_path(&module.0), answer);
    let address = at(ORIGIN, "/counter");
    let nav = s.tab.open(address.clone());
    let mut f = nav.future;
    let held = |tab: &BrowserTab| tab.runtime_tab().unwrap().state_name() == "held";
    while !held(&s.tab) {
        assert!(poll_once(&mut f).is_none());
    }
    assert!(matches!(s.tab.render(), PageView::Blank));
    s.tab.stop();
    drop(f);
    assert_stopped(&mut s.tab, &address);
    fixture::serve(&s.server, "/counter", "/counter", CapabilityMask::EMPTY);
    step(&mut s.tab, |t| t.reload().unwrap());
    assert!(matches!(s.tab.load_state(), LoadState::Ready { .. }));
}

#[test]
fn how_long_a_load_runs_is_told_by_the_runtime_s_clock() {
    let server = Server::default();
    let now = Rc::new(Cell::new(Duration::from_secs(7)));
    let clock = now.clone();
    let embedder = Rc::new(BrowserEmbedder::new());
    let limits = RuntimeLimits::DEFAULT;
    let made = rweb_browser::runtime(Rc::new(server.clone()), embedder.clone(), limits, None);
    let clocked = made.with_clock(Rc::new(move || clock.get()));
    let mut tab = BrowserTab::new(Rc::new(clocked));
    let wait = |ms, answered| {
        let since = Duration::from_millis(ms);
        Some(Wait { since, answered })
    };
    let pass = |ms| now.set(now.get() + Duration::from_millis(ms));
    assert_eq!(tab.wait(), None);

    let bytes = doc_bytes("/slow", "Slow", &[]);
    let (answer, pipe) = Answer::awaited();
    server.answer("/slow", answer);
    let nav = tab.open(at(ORIGIN, "/slow"));
    let mut f = nav.future;
    assert_eq!(tab.wait(), wait(0, false));
    pass(1200);
    assert!(poll_once(&mut f).is_none());
    assert_eq!(tab.wait(), wait(1200, false));
    // The server has answered with its status and headers, before anything of the page.
    pipe.push(b"");
    assert!(poll_once(&mut f).is_none());
    assert_eq!(tab.wait(), wait(1200, true));
    pipe.push(&bytes);
    pipe.close();
    let result = fixture::block_on(f);
    assert!(tab.finished(nav.generation, result).taken());
    pass(500);
    assert_eq!(tab.wait(), None, "it has loaded");

    // The next one begins anew. A redirect to another origin goes on with it, and there is another
    // server to wait for then.
    let moved = Answer::full(302, "text/plain", b"");
    server.answer(
        "/moved",
        moved.header("location", "http://localhost:4000/o"),
    );
    let (answer, pipe) = Answer::awaited();
    server.answer_url("http://localhost:4000/o", answer);
    let nav = tab.open(at(ORIGIN, "/moved"));
    pass(800);
    let result = fixture::block_on(nav.future);
    assert_eq!(tab.wait(), wait(800, true));
    let hop = tab.finished(nav.generation, result).next().unwrap();
    pass(300);
    assert_eq!(tab.wait(), wait(1100, false));
    assert_eq!(tab.asked(), Some(&at(OTHER, "/o")));
    let mut f = hop.future;
    pipe.push(b"");
    assert!(poll_once(&mut f).is_none());
    assert_eq!(tab.wait(), wait(1100, true));
    tab.stop();
    drop(f);
    assert_eq!(tab.wait(), None);

    // Without a clock there is no telling.
    let runtime = Runtime::new(Rc::new(server.clone()), embedder, limits);
    let mut tab = BrowserTab::new(Rc::new(runtime));
    let (answer, _pipe) = Answer::fed();
    server.answer("/slow", answer);
    let _nav = tab.open(at(ORIGIN, "/slow"));
    assert!(matches!(tab.load_state(), LoadState::Loading { .. }));
    assert_eq!(tab.wait(), None);
}

/// An answer that is not the Rust engine's to show has not failed: until the tab says what becomes of
/// it, the load goes on.
#[test]
fn an_answer_the_tab_has_yet_to_decide_about_is_no_failure() {
    let mut s = setup();
    let answers = || {
        let moved = Answer::full(302, "text/plain", b"").header("location", "https://b.test/");
        let text = Answer::full(200, "text/plain", b"plain");
        [moved, text]
    };
    let loading = |tab: &BrowserTab| {
        let progress = Progress::Answered;
        matches!(tab.load_state(), LoadState::Loading { progress: p, .. } if p == progress)
    };
    let x = at(ORIGIN, "/x");
    for answer in answers() {
        s.server.answer("/x", answer);
        let nav = s.tab.open(x.clone());
        let result = fixture::block_on(nav.future);
        assert!(loading(&s.tab), "{:?}", s.tab.load_state());
        assert!(matches!(s.tab.render(), PageView::Blank));
        // It can be stopped like any other load.
        s.tab.stop();
        assert_stopped(&mut s.tab, &x);
        assert!(!s.tab.finished(nav.generation, result).taken());
    }

    // The page before shows as it does while a load runs.
    serve_doc(&s.server, "/a", "A", &[]);
    step(&mut s.tab, |t| t.open(at(ORIGIN, "/a")));
    let PageView::Page { page, .. } = s.tab.render() else {
        panic!()
    };
    let drawn = s.tab.loads_in().map(|t| (t, page, 1));
    let [moved, text] = answers();
    for (answer, goes_on) in [(text, false), (moved, true)] {
        s.server.answer("/x", answer);
        let nav = s.tab.open(x.clone());
        let result = fixture::block_on(nav.future);
        assert!(loading(&s.tab), "{:?}", s.tab.load_state());
        assert_eq!(title(&mut s.tab), "A");
        // Also to whoever drew the first of its two blocks.
        let new = s.tab.render_after(drawn);
        assert!(
            matches!(&new, PageView::Page { output: PageOutput::More(b), banner: None, .. } if b.len() == 1),
            "{new:?}"
        );
        // Then it goes on elsewhere, or it is nothing to show.
        let next = s.tab.finished(nav.generation, result).next();
        assert_eq!(next.is_some(), goes_on);
        let state = s.tab.load_state();
        let failed = |e: &TabError| matches!(e, TabError::NotFrames { .. });
        let failed = matches!(&state, LoadState::Failed { error, .. } if failed(error));
        assert_eq!(failed, !goes_on, "{state:?}");
    }
}

/// What was fetched ahead for a link stays until it is known that the load goes elsewhere.
#[test]
fn what_was_fetched_ahead_shows_until_the_answer_is_decided_about() {
    let server = Server::default();
    let embedder = Rc::new(BrowserEmbedder::new());
    let limits = RuntimeLimits::DEFAULT;
    let runtime = rweb_browser::runtime(Rc::new(server.clone()), embedder, limits, None);
    let runtime = runtime.with_clock(Rc::new(|| Duration::ZERO));
    runtime.set_fetch_ahead(true);
    let mut tab = BrowserTab::new(Rc::new(runtime));
    serve_doc(&server, "/a", "A", &["/next"]);
    step(&mut tab, |t| t.open(at(ORIGIN, "/a")));
    let mut ahead = FrameEncoder::new(StreamFlags::FRAME_ONLY);
    let next = PageData::Document(Document::new().title("Next")).encode();
    let next = compress(&next.unwrap());
    for frame in [
        Frame::RouteHeader(RouteHeader {
            target: "/next".into(),
            capabilities: CapabilityMask::EMPTY,
        }),
        Frame::Document(next),
    ] {
        ahead.push(&frame).unwrap();
    }
    server.answer("/next", Answer::frames(&ahead.finish().unwrap()));
    run(tab.fetch_ahead("/next").unwrap());
    let moved = Answer::full(302, "text/plain", b"").header("location", "https://b.test/");
    server.answer("/next", moved);
    let nav = tab.follow_link("/next").unwrap();
    assert_eq!(title(&mut tab), "Next");
    let result = run(nav.future);
    assert_eq!(title(&mut tab), "Next");
    assert!(tab.finished(nav.generation, result).next().is_some());
    assert_eq!(tab.asked().unwrap().host(), "b.test");
}

/// The words of why there is no page of a guest in `tab`, whose load must have failed.
fn trouble(tab: &mut BrowserTab) -> (Trouble, TabError) {
    let PageView::Error(error) = tab.render() else {
        panic!("{:?}", tab.render())
    };
    // The header has the same error.
    let state = tab.load_state();
    assert!(
        matches!(&state, LoadState::Failed { error: e, last_good: false, .. } if *e == error),
        "{state:?}"
    );
    (Trouble::failed(tab.asked().unwrap(), &error), error)
}

/// A page this browser refuses has not failed to start. Only another browser, or another page, can help.
#[test]
fn a_page_that_asks_for_what_this_browser_lacks_says_so() {
    let newer = "It is made for a newer browser. Update this one to open it.";
    let nothing = "app.test sent nothing that this browser can run.";
    // Of the module's announcement: after its hash its size, its contract and its vocabulary level.
    for (field, by, why, sentence, again) in [
        (40, 1, "needs vocabulary level", newer, false),
        (36, 1, "follows guest contract", newer, false),
        (36, -1, "follows guest contract", nothing, true),
        (35, 1, "-byte limit", nothing, true),
    ] {
        let mut s = setup();
        let mut stream = fixture::page_stream("/counter", CapabilityMask::EMPTY);
        let field = &mut stream[STREAM_HEADER_LEN + FRAME_HEADER_LEN + field];
        *field = field.wrapping_add_signed(by);
        s.server.answer("/counter", Answer::frames(&stream));
        step(&mut s.tab, |t| t.open(at(ORIGIN, "/counter")));
        let (says, _) = trouble(&mut s.tab);
        assert_eq!(says.title, "This page cannot run here");
        assert_eq!(
            (&*says.sentence, says.try_again),
            (sentence, again),
            "{why}"
        );
        let details = says.details.unwrap();
        assert!(details.contains(why), "{details}");
        // The notice line has it too.
        assert!(s.tab.notice().unwrap().contains(why));
    }
}

/// Answers all but the requests for guest modules: those fail so.
struct NoModules(Server, FetchErrorKind);

impl Fetcher for NoModules {
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
        if !request.url.contains("/_rweb/guest/") {
            return self.0.fetch(request);
        }
        let error = FetchError::new(self.1, "no module");
        Box::pin(std::future::ready(Err(error)))
    }
}

/// What kept the page's module from coming is told as if it had kept the page: it is the same site.
#[test]
fn a_module_that_cannot_be_asked_for_says_what_kept_it() {
    for kind in [
        FetchErrorKind::Refused,
        FetchErrorKind::TimedOut,
        FetchErrorKind::Certificate,
        FetchErrorKind::Other,
    ] {
        let server = Server::default();
        fixture::serve_page(&server, "/counter", "/counter", CapabilityMask::EMPTY);
        let net = Rc::new(NoModules(server, kind));
        let embedder = Rc::new(BrowserEmbedder::new());
        let engine = rweb_guest::WasmtimeEngine::with_time_held().unwrap();
        let runtime = rweb_browser::runtime(net, embedder, RuntimeLimits::DEFAULT, None);
        let runtime = runtime.with_guest_engine(Rc::new(engine));
        let mut tab = BrowserTab::new(Rc::new(runtime));
        step(&mut tab, |t| t.open(at(ORIGIN, "/counter")));
        let (says, error) = trouble(&mut tab);
        let page = TabError::Load {
            path: "/counter".into(),
            error: LoadError::Fetch(FetchError::new(kind, "no page")),
        };
        let of_page = Trouble::failed(&at(ORIGIN, "/counter"), &page);
        assert_eq!(says.spoken(), of_page.spoken(), "{kind:?}");
        assert_eq!(says.try_again, kind != FetchErrorKind::Certificate);
        let not_secure = kind == FetchErrorKind::Certificate;
        assert_eq!(is_not_secure(&error), not_secure, "{kind:?}");
        let details = says.details.unwrap();
        assert!(
            details.ends_with("could not be fetched: no module"),
            "{details}"
        );
    }

    // One that came and does not work is another matter.
    let mut s = setup();
    fixture::serve_page(&s.server, "/counter", "/counter", CapabilityMask::EMPTY);
    let module = rweb_runtime::guest::ModuleHash::of(fixture::module());
    let address = rweb_protocol::http::guest_path(&module.0);
    let wrong = Answer::full(200, "application/wasm", b"wrong");
    s.server.answer(&address, wrong);
    step(&mut s.tab, |t| t.open(at(ORIGIN, "/counter")));
    let (says, _) = trouble(&mut s.tab);
    assert_eq!(says.title, "This page did not start");
    assert!(says.try_again);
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
    assert_eq!(tab.label(), Some(Label::Failed("Crashed")));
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
    assert_eq!(s.tab.asked(), Some(&at(EVIL, "/login")));
    // It answered, and nothing of its page is here.
    assert_eq!((s.tab.label(), s.tab.is_reached()), (of(false), true));
    for part in &content_parts("/login", &doc, &[1])[..2] {
        body.push(part);
    }
    let mut load = next.future;
    assert!(poll_once(&mut load).is_none());
    assert_eq!(s.tab.title(), "Your bank");
    // Its links are that site's too: one to the first site is another site's, and has none of the cookies that
    // go only with its own.
    let back = s.tab.read_link(&format!("{BANK}/pay")).unwrap();
    assert_eq!(back.from, format!("{EVIL}/login"));
    assert_eq!(back.site, SiteContext::CrossSiteNavigation);
    assert_eq!(site_of(&s.tab), Some(EVIL));
    assert_eq!(s.tab.asked(), Some(&at(EVIL, "/login")));
    // That much of it came.
    assert_eq!(s.tab.label(), of(true));
    s.tab.stop();
    assert_eq!(s.tab.label(), Some(Label::Failed("Not complete")));
    assert_eq!(s.tab.asked(), Some(&at(EVIL, "/login")));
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
