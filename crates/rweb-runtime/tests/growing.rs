//! A content page arrives in parts: it shows from its first part on, grows as the rest comes, and
//! what ends that early is said over what is there.

mod support;

use std::rc::Rc;

use rweb::data::PageData;
use rweb::doc::{DocBlock, Document};
use rweb_protocol::frame::StreamFlags;
use rweb_protocol::payload::{RouteHeader, ServerError};
use rweb_protocol::{CapabilityMask, Frame, FrameEncoder};
use rweb_runtime::limits::MemoryLimits;
use rweb_runtime::tab::{Growth, TabError, View};
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits, TabHandle};
use support::*;

/// An article of `n` numbered paragraphs.
fn article(n: usize) -> Document {
    (0..n).fold(Document::new().title("Long"), |doc, i| {
        doc.block(DocBlock::text(format!("Paragraph {i}.")))
    })
}

fn tab(server: &Server, limits: RuntimeLimits) -> TabHandle {
    Runtime::new(Rc::new(server.clone()), Rc::new(DefaultEmbedder), limits)
        .open_tab(ORIGIN)
        .unwrap()
}

/// The number of blocks `t` shows, and its banner.
fn shown(t: &TabHandle) -> (usize, Option<TabError>) {
    match t.view() {
        View::Page {
            data: PageData::Document(d),
            banner,
            ..
        } => (d.blocks.len(), banner),
        other => panic!("no document shows: {other:?}"),
    }
}

fn cut(why: &str) -> Option<TabError> {
    Some(TabError::Cut(why.to_owned()))
}

/// Polls `f` until it waits on something the test has not sent yet; whether it ended.
fn settle<F: Future<Output = ()> + Unpin>(f: &mut F) -> bool {
    (0..64).any(|_| poll_once(f).is_some())
}

#[test]
fn a_page_shows_from_its_first_part_and_grows_by_the_others() {
    let server = Server::default();
    let (answer, pipe) = Answer::fed();
    server.answer("/long", answer);
    let t = tab(&server, RuntimeLimits::DEFAULT);
    let parts = content_parts("/long", &article(9), &[2, 5]);
    let h = t.clone();
    let mut nav = Box::pin(async move { h.navigate("/long").await });
    assert!(!settle(&mut nav));
    // It says which elements it reads.
    let accept = server.requests.borrow()[0].headers[0].clone();
    assert_eq!(accept.0, "accept");
    assert_eq!(
        rweb_protocol::http::asked_level(Some(&accept.1)),
        Some(rweb_view::vocab::LEVEL)
    );
    pipe.push(&parts[0]);
    assert!(!settle(&mut nav));
    assert_eq!(t.state_name(), "awaiting-data");

    // The first part is on screen while the stream is held.
    let before = t.borrow().moves();
    pipe.push(&parts[1]);
    assert!(!settle(&mut nav));
    assert_eq!((t.state_name(), shown(&t)), ("ready", (2, None)));
    assert!(t.borrow().is_growing());
    let first = t.borrow().memory().page;
    let h = t.clone();
    let mut moved = Box::pin(async move { h.moved(before).await });
    assert!(poll_once(&mut moved).is_some(), "whoever draws it is told");

    let before = t.borrow().moves();
    let h = t.clone();
    let mut moved = Box::pin(async move { h.moved(before).await });
    assert!(poll_once(&mut moved).is_none());
    pipe.push(&parts[2]);
    assert!(!settle(&mut nav));
    assert_eq!(shown(&t), (5, None));
    assert!(poll_once(&mut moved).is_some());
    assert!(t.borrow().memory().page > first, "all of it is counted");

    pipe.push(&parts[3]);
    assert!(!settle(&mut nav));
    assert!(t.borrow().is_growing(), "until the server says it is all");
    pipe.push(&parts[4]);
    assert!(settle(&mut nav));
    assert_eq!(t.borrow().growth(), Some(&Growth::Whole));
    let View::Page {
        data: PageData::Document(d),
        banner: None,
        ..
    } = t.view()
    else {
        panic!("{:?}", t.view());
    };
    assert_eq!(d, article(9));
}

#[test]
fn each_part_can_be_drawn_before_the_next_is_read_when_all_are_there() {
    let server = Server::default();
    let parts = content_parts("/long", &article(9), &[2, 5]);
    server.answer("/long", Answer::frames(&parts.concat()));
    let t = tab(&server, RuntimeLimits::DEFAULT);
    let h = t.clone();
    let mut nav = Box::pin(async move { h.navigate("/long").await });
    let mut drawn = Vec::new();
    for _ in 0..64 {
        let done = poll_once(&mut nav).is_some();
        if t.state_name() == "ready" {
            drawn.push(shown(&t).0);
        }
        if done {
            break;
        }
    }
    drawn.dedup();
    assert_eq!(drawn, [2, 5, 9]);
}

#[test]
fn a_page_that_does_not_all_come_is_kept_with_why_and_is_loaded_again() {
    let bad_patch = {
        // A frame that says the first part again: not a patch that appends.
        let parts = content_parts("/a", &article(3), &[2]);
        [parts[0].clone(), parts[1].clone(), parts[1].clone()].concat()
    };
    let failed = {
        let mut enc = FrameEncoder::new(StreamFlags::PAGE_DATA);
        enc.push(&Frame::RouteHeader(RouteHeader {
            target: "/a".into(),
            capabilities: CapabilityMask::EMPTY,
        }))
        .unwrap();
        enc.take_bytes();
        let content = rweb::doc::content::Content::new(&article(3)).unwrap();
        enc.push(&Frame::Content(compress(content.first(2))))
            .unwrap();
        enc.take_bytes();
        enc.push(&Frame::ServerError(ServerError {
            status: 500,
            message: "the rest is gone".into(),
        }))
        .unwrap();
        let parts = content_parts("/a", &article(3), &[2]);
        [parts[0].clone(), parts[1].clone(), enc.take_bytes()].concat()
    };
    let ended = content_parts("/a", &article(3), &[2])[..2].concat();
    for (stream, why) in [
        (bad_patch, "does not append"),
        (failed, "the rest is gone"),
        (ended, "ended"),
    ] {
        let server = Server::default();
        server.answer("/a", Answer::frames(&stream));
        let t = tab(&server, RuntimeLimits::DEFAULT);
        run(t.navigate("/a"));
        let (blocks, banner) = shown(&t);
        assert_eq!((t.state_name(), blocks), ("ready", 2), "{why}");
        let Some(TabError::Cut(said)) = banner else {
            panic!("{why}: no banner");
        };
        assert!(said.contains(why), "{said}");

        // Another page, and back: it is asked for again, not taken for the page.
        server.answer(
            "/b",
            Answer::frames(&data_page("/b", &PageData::Document(article(1)))),
        );
        run(t.navigate("/b"));
        assert_eq!(shown(&t), (1, None));
        let whole = content_parts("/a", &article(3), &[2]).concat();
        server.answer("/a", Answer::frames(&whole));
        run(t.back());
        assert_eq!((server.requests_to("/a"), shown(&t)), (2, (3, None)));
        // Whole now: forward and back keep it.
        run(t.forward());
        run(t.back());
        assert_eq!((server.requests_to("/a"), shown(&t)), (2, (3, None)));
    }
}

#[test]
fn a_page_stopped_or_left_while_it_grows_takes_nothing_more() {
    let server = Server::default();
    let (answer, pipe) = Answer::fed();
    server.answer("/long", answer);
    let t = tab(&server, RuntimeLimits::DEFAULT);
    let parts = content_parts("/long", &article(9), &[2, 5]);
    let h = t.clone();
    let mut nav = Box::pin(async move { h.navigate("/long").await });
    pipe.push(&parts[0]);
    pipe.push(&parts[1]);
    assert!(!settle(&mut nav));
    t.cancel();
    assert_eq!(shown(&t), (2, cut("the load was stopped")));
    pipe.push(&parts[2]);
    assert!(settle(&mut nav), "its load ends");
    assert_eq!(shown(&t), (2, cut("the load was stopped")));

    // Left for another page while it grows: it shows until that page is here, and what still
    // comes of it goes nowhere.
    let (answer, pipe) = Answer::fed();
    server.answer("/long", answer);
    let (next, next_pipe) = Answer::fed();
    server.answer("/next", next);
    let h = t.clone();
    let mut nav = Box::pin(async move { h.navigate("/long").await });
    pipe.push(&parts[0]);
    pipe.push(&parts[1]);
    assert!(!settle(&mut nav));
    let h = t.clone();
    let mut second = Box::pin(async move { h.navigate("/next").await });
    assert!(!settle(&mut second));
    pipe.push(&parts[2]);
    assert!(settle(&mut nav));
    assert_eq!(shown(&t).0, 2);
    // That navigation is stopped: the page is still the part it was, and says so.
    t.cancel();
    let (blocks, banner) = shown(&t);
    assert_eq!(blocks, 2);
    assert!(matches!(banner, Some(TabError::Cut(_))), "{banner:?}");
    drop(next_pipe);
}

#[test]
fn a_page_that_grows_past_the_tab_s_memory_ends_it() {
    let doc = article(400);
    let parts = content_parts("/long", &doc, &[10]);
    let server = Server::default();
    server.answer("/long", Answer::frames(&parts.concat()));
    let limits = RuntimeLimits::DEFAULT.with_memory(MemoryLimits::new(2_000, 4_000));
    let t = tab(&server, limits);
    run(t.navigate("/long"));
    assert!(
        matches!(t.view(), View::Error(TabError::OutOfMemory { .. })),
        "{:?}",
        t.view()
    );
}

#[test]
fn a_content_page_fetched_ahead_is_its_first_part() {
    use rweb_runtime::ahead::HeldPage;
    let doc = article(5);
    let content = rweb::doc::content::Content::new(&doc).unwrap();
    for (blocks, all) in [(2, false), (5, true)] {
        let mut enc = FrameEncoder::new(StreamFlags::FRAME_ONLY);
        enc.push(&Frame::RouteHeader(RouteHeader {
            target: "/a".into(),
            capabilities: CapabilityMask::EMPTY,
        }))
        .unwrap();
        enc.push(&Frame::Content(compress(content.first(blocks))))
            .unwrap();
        if all {
            enc.push(&Frame::ContentEnd).unwrap();
        }
        let mut bytes = enc.take_bytes();
        bytes.extend(enc.finish().unwrap());

        let server = Server::default();
        let from = PageData::Document(article(1));
        server.answer("/from", Answer::frames(&data_page("/from", &from)));
        server.answer("/a", Answer::frames(&bytes));
        let rt = Runtime::new(
            Rc::new(server.clone()),
            Rc::new(DefaultEmbedder),
            RuntimeLimits::DEFAULT,
        )
        .with_clock(Rc::new(|| std::time::Duration::ZERO));
        rt.set_fetch_ahead(true);
        let t = rt.open_tab(ORIGIN).unwrap();
        run(t.navigate("/from"));
        run(t.fetch_ahead("/a").unwrap());
        let held = t.take_ahead("/a").expect("an answer is held");
        let HeldPage::Data(data) = &held.page else {
            panic!("{held:?}");
        };
        let PageData::Document(d) = &**data else {
            panic!("{data:?}");
        };
        assert_eq!(d.blocks, doc.blocks[..blocks]);
    }
}
