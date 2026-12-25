//! Find through the squares on the stage: it marks each of them and goes from one to the next, goes on
//! through whatever comes on the stage, and all it marked goes when the user closes it.

use rweb_browser::ahead::MayGo;
use rweb_browser::find::StageFind;
use rweb_flow::units::Lu;

use super::*;

/// A document of the scripted server, much longer than a square, with `order` in the paragraphs
/// `at` and in no other.
fn orders(path: &str, at: &[usize]) -> Vec<u8> {
    use rweb::data::PageData;
    use rweb::doc::{DocBlock, Document, InlineSpan};
    let doc = (0..200).fold(Document::new().title(path), |doc, n| {
        let what = if at.contains(&n) { "Order" } else { "Row" };
        let text = InlineSpan::text(format!("{what} {n} of {path}"));
        doc.block(DocBlock::paragraph([text]))
    });
    scripted::data_page(path, &PageData::Document(doc))
}

const ONE: [usize; 3] = [2, 90, 150];
const TWO: [usize; 5] = [5, 60, 100, 140, 180];

/// A window with a document in each of two squares, with `order` in the paragraphs `ONE` of the first
/// and `TWO` of the second, the first active; and their tabs.
async fn articles(cx: &mut TestAppContext, server: &scripted::Server) -> (Harness, [TabKey; 2]) {
    let h = open(cx, Rc::new(server.clone()));
    for (path, at) in [("/one", &ONE[..]), ("/two", &TWO)] {
        server.answer(path, scripted::Answer::frames(&orders(path, at)));
    }
    go(&h, cx, "/one");
    h.ready(cx).await;
    drawn(&h, cx);
    let one = active(&h, cx);
    let two = beside(&h, cx, "/two").await;
    stage(&h, cx, StageMove::Focus(one));
    (h, [one, two])
}

/// What the document of `tab` has marked, on whatever desk: how many matches, and the current one.
fn marks(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> (usize, Option<usize>) {
    drawn(h, cx);
    h.update(cx, |w, cx| {
        let found = w.document_of(tab).unwrap().read(cx).flow().find_summary();
        (found.matches, found.current)
    })
}

/// What find knows of square `tab`, if it was searched and can be.
fn known(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Option<(usize, Option<usize>)> {
    let found = h.update(cx, |w, _| w.tabs().found_in(tab))?;
    Some((found.matches, found.current))
}

/// What is searched for, while find is open.
pub(super) fn query(h: &Harness, cx: &mut TestAppContext) -> Option<String> {
    h.update(cx, |w, _| w.tabs().stage_find().query().map(str::to_owned))
}

/// What the find row says was found, if there is a row.
fn row(h: &Harness, cx: &mut TestAppContext) -> Option<String> {
    drawn(h, cx);
    h.frame(cx, |w, _| {
        w.try_find("find-bar")?;
        w.find("find-count").label().map(str::to_owned)
    })
}

/// What the row of square `tab` says was found in it.
fn said(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Option<String> {
    in_square(h, cx, tab, |s, _| {
        let hits = s.try_find("hits")?;
        hits.label().map(str::to_owned)
    })
}

/// The paragraphs of the document of `tab` that are in view.
fn in_view(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Vec<usize> {
    drawn(h, cx);
    h.update(cx, |w, cx| {
        let flow = w.document_of(tab).unwrap().read(cx).flow();
        flow.visible_text().iter().map(|(n, _)| *n).collect()
    })
}

/// Scrolls the document of `tab` to paragraph `n`.
fn read_at(h: &Harness, cx: &mut TestAppContext, tab: TabKey, n: usize) {
    use rweb_flow::fenwick::ScrollAlign;
    h.update(cx, |w, cx| {
        w.document_of(tab).cloned().unwrap().update(cx, |d, cx| {
            let top = ScrollAlign::Top;
            d.flow_mut().reveal(n, Lu::ZERO, Lu::ZERO, top);
            cx.notify();
        })
    });
}

fn pull(h: &Harness, cx: &mut TestAppContext, tab: TabKey) {
    let mv = StageMove::PullToStage {
        tab,
        drop: None,
        ratio: None,
    };
    stage(h, cx, mv);
}

#[gpui_kit::test]
async fn what_find_marked_goes_with_its_bar(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = articles(cx, &server).await;
    server.answer(
        "/docked",
        scripted::Answer::frames(&orders("/docked", &[7])),
    );
    let docked = beside(&h, cx, "/docked").await;
    let all = |h: &Harness, cx: &mut TestAppContext| [one, two, docked].map(|t| marks(h, cx, t).0);
    for close in ["escape", "find-close"] {
        h.press(cx, "secondary-f", 1);
        h.types(cx, "order");
        assert_eq!(all(&h, cx), [3, 5, 1]);
        // It stays while a square goes to the bar, and while another desk is in front.
        stage(&h, cx, StageMove::DockToBar(docked));
        stage(&h, cx, StageMove::AddDesk);
        assert_eq!(all(&h, cx), [3, 5, 1]);
        assert_eq!(query(&h, cx).as_deref(), Some("order"));
        if close == "escape" {
            h.press(cx, close, 1);
        } else {
            h.frame(cx, |w, cx| w.click(close, cx));
        }
        assert_eq!((query(&h, cx), row(&h, cx)), (None, None), "{close}");
        assert_eq!(all(&h, cx), [0, 0, 0], "{close}");
        // Nor is there anything when they are back.
        stage(&h, cx, StageMove::SwitchDesk(0));
        pull(&h, cx, docked);
        assert_eq!(all(&h, cx), [0, 0, 0]);
        assert_eq!(said(&h, cx, docked), None);
    }
    // Nothing is marked for an empty query either, and find stays open.
    h.update(cx, |w, cx| w.find_text("order", cx));
    stage(&h, cx, StageMove::DockToBar(docked));
    assert_eq!(all(&h, cx), [3, 5, 1]);
    h.update(cx, |w, cx| w.find_text("", cx));
    assert_eq!(all(&h, cx), [0, 0, 0]);
    assert_eq!(row(&h, cx).as_deref(), Some(""));
    assert_eq!(said(&h, cx, one), None);
}

#[gpui_kit::test]
async fn find_marks_every_square_and_steps_through_them(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = articles(cx, &server).await;
    // The reader is somewhere in each.
    read_at(&h, cx, one, 70);
    read_at(&h, cx, two, 20);
    h.press(cx, "secondary-f", 1);
    let there = in_view(&h, cx, two);
    assert_eq!(there[0], 20);
    for letter in ["o", "r", "d", "e", "r"] {
        h.types(cx, letter);
        assert_eq!(in_view(&h, cx, two), there, "only the active one scrolls");
    }
    // The active one is at its first match from there, whatever the case, and the other is marked.
    let mut current = (one, 1);
    let check = |h: &Harness, cx: &mut TestAppContext, (tab, n): (TabKey, usize)| {
        for (id, at) in [(one, &ONE[..]), (two, &TWO)] {
            let expected = (at.len(), (id == tab).then_some(n));
            assert_eq!(marks(h, cx, id), expected, "{id} at {tab} {n}");
            assert_eq!(known(h, cx, id), Some(expected));
            if id == tab {
                assert!(in_view(h, cx, id).contains(&at[n]), "{tab} {n}");
            }
        }
        assert_eq!(row(h, cx).as_deref(), Some("8 hits · 2 squares"));
        assert_eq!(said(h, cx, one).as_deref(), Some("3 hits"));
        assert_eq!(said(h, cx, two).as_deref(), Some("5 hits"));
        assert_eq!(active(h, cx), one, "the user types there");
    };
    check(&h, cx, current);
    // Enter goes on from the field, which keeps the focus: through the first, the second and round.
    let mut order: Vec<_> = (0..3).map(|n| (one, n)).collect();
    order.extend((0..5).map(|n| (two, n)));
    for _ in 0..8 {
        let next = order.iter().position(|m| *m == current).unwrap() + 1;
        let (from, was) = (current.0, in_view(&h, cx, current.0));
        current = order[next % 8];
        h.press(cx, "enter", 1);
        check(&h, cx, current);
        if current.0 != from {
            assert_eq!(in_view(&h, cx, from), was, "that one stays");
        }
    }
    h.press(cx, "shift-enter", 2);
    check(&h, cx, (two, 4));
    h.frame(cx, |w, cx| w.click("find-next", cx));
    check(&h, cx, (one, 0));
    h.frame(cx, |w, cx| w.click("find-previous", cx));
    check(&h, cx, (two, 4));
}

/// The document a match was gone to in is not the only one that can have the current match: there are its
/// keys, and squares that come and go.
#[gpui_kit::test]
async fn one_match_is_the_current_one_whoever_goes_to_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = articles(cx, &server).await;
    h.update(cx, |w, cx| w.find_text("order", cx));
    assert_eq!(marks(&h, cx, one), (3, Some(0)));
    // The next match with the document's own key, in the other square.
    let there = in_square(&h, cx, two, |s, _| s.find("page").bounds()).center();
    press_at(&h, cx, there);
    h.press(cx, "secondary-g", 2);
    assert_eq!(marks(&h, cx, two), (5, Some(1)));
    assert_eq!(marks(&h, cx, one), (3, None));
    assert_eq!(known(&h, cx, two), Some((5, Some(1))));
    assert_eq!(known(&h, cx, one), Some((3, None)));
    // Find goes on from there.
    let next = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, cx| w.find_step(true, cx));
        [marks(h, cx, one).1, marks(h, cx, two).1]
    };
    assert_eq!(next(&h, cx), [None, Some(2)]);
    // With a square alone the row says which it is.
    stage(&h, cx, StageMove::Solo(two));
    assert_eq!(row(&h, cx).as_deref(), Some("3 of 5"));
    // It is in the bar while the user goes to one elsewhere, and has none when it is back.
    stage(&h, cx, StageMove::Solo(one));
    assert_eq!(row(&h, cx).as_deref(), Some("3 matches"));
    assert_eq!(marks(&h, cx, two), (5, Some(2)));
    assert_eq!(next(&h, cx), [Some(0), None]);
    assert_eq!(row(&h, cx).as_deref(), Some("1 of 3"));
    stage(&h, cx, StageMove::Solo(two));
    assert_eq!(row(&h, cx).as_deref(), Some("5 matches"));
    // Nor one on another desk.
    assert_eq!(next(&h, cx), [None, Some(0)]);
    stage(&h, cx, StageMove::AddDesk);
    server.answer("/three", scripted::Answer::frames(&orders("/three", &[9])));
    go(&h, cx, "/three");
    h.ready(cx).await;
    assert_eq!(row(&h, cx).as_deref(), Some("1 match"));
    assert_eq!(next(&h, cx), [None, None]);
    assert_eq!(row(&h, cx).as_deref(), Some("1 of 1"));
    // A document that is searched for something else by itself is none of find's.
    stage(&h, cx, StageMove::SwitchDesk(0));
    let other = h.update(cx, |w, _| w.document_of(two).cloned()).unwrap();
    other.update(cx, |d, cx| d.find("Row", Default::default(), cx));
    cx.run_until_parked();
    assert_eq!(known(&h, cx, two), Some((5, None)));
}

#[gpui_kit::test]
async fn find_goes_on_when_a_page_is_left(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = articles(cx, &server).await;
    h.update(cx, |w, cx| w.find_text("order", cx));
    read_at(&h, cx, one, 100);
    // Another page of the tab: at its top, with what is there marked and none gone to.
    server.answer(
        "/next",
        scripted::Answer::frames(&orders("/next", &[50, 60])),
    );
    h.update(cx, |w, cx| w.click_link("/next", cx));
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "/next");
    assert_eq!(marks(&h, cx, one), (2, None));
    assert_eq!(in_view(&h, cx, one)[0], 0);
    assert_eq!(row(&h, cx).as_deref(), Some("7 hits · 2 squares"));
    // What is typed before the frame that shows the load is about the page still there.
    let (answer, body) = scripted::Answer::fed();
    server.answer("/one", answer);
    h.update(cx, |w, cx| {
        w.click_link("/one", cx);
        w.find_text("ORDER", cx)
    });
    assert_eq!(marks(&h, cx, one), (2, Some(0)));
    assert_eq!(known(&h, cx, one), Some((2, Some(0))));
    body.push(&orders("/one", &ONE));
    body.close();
    h.ready(cx).await;
    assert_eq!(marks(&h, cx, one), (3, None));
    // An interactive one, which says how much is in it.
    fixture::serve(&server, "/links", "/links", CapabilityMask::EMPTY);
    h.update(cx, |w, cx| w.find_text("next page", cx));
    assert_eq!(row(&h, cx).as_deref(), Some("no matches"));
    h.update(cx, |w, cx| w.click_link("/links", cx));
    h.ready(cx).await;
    assert_eq!(row(&h, cx).as_deref(), Some("1 hit · 1 square"));
    assert_eq!(said(&h, cx, one).as_deref(), Some("1 hit"));
    assert_eq!(said(&h, cx, two).as_deref(), Some("0 hits"));
    // An empty tab, in which nothing can be searched, and the tab before again.
    h.update(cx, |w, cx| w.find_text("order", cx));
    stage(&h, cx, StageMove::Focus(two));
    h.press(cx, "secondary-t", 1);
    let empty = active(&h, cx);
    assert_eq!(query(&h, cx).as_deref(), Some("order"));
    assert_eq!(row(&h, cx).as_deref(), Some(""));
    assert_eq!(said(&h, cx, empty), None);
    let index = h.update(cx, |w, _| w.tabs().index_of(two)).unwrap();
    h.update(cx, |w, cx| w.select_tab(index, cx));
    assert_eq!(row(&h, cx).as_deref(), Some("5 matches"));
    // Another desk.
    stage(&h, cx, StageMove::AddDesk);
    assert_eq!(row(&h, cx).as_deref(), Some(""));
    server.answer("/there", scripted::Answer::frames(&orders("/there", &[1])));
    go(&h, cx, "/there");
    h.ready(cx).await;
    assert_eq!(row(&h, cx).as_deref(), Some("1 match"));
    // One that is searched for something else meanwhile is searched for that when it is back.
    h.update(cx, |w, cx| w.find_text("row 1", cx));
    stage(&h, cx, StageMove::SwitchDesk(0));
    let rows = (0..200).filter(|n| n.to_string().starts_with('1')).count();
    let rows = rows
        - TWO
            .iter()
            .filter(|n| n.to_string().starts_with('1'))
            .count();
    assert_eq!(marks(&h, cx, two), (rows, None));
    // Closing the tab beside leaves find open too.
    h.update(cx, |w, cx| w.find_text("order", cx));
    let index = h.update(cx, |w, _| w.tabs().index_of(empty)).unwrap();
    let view = h.view.clone();
    h.frame(cx, |w, cx| {
        view.update(cx, |b, cx| b.close_tab(index, w, cx))
    });
    assert_eq!(marks(&h, cx, two).0, 5);
    assert_eq!(query(&h, cx).as_deref(), Some("order"));
}

/// The frame that shows what the load brought in place of the page fetched ahead changes what the tab
/// shows by itself, and nothing draws after it.
#[gpui_kit::test]
async fn a_page_fetched_ahead_is_searched_again_as_its_load_takes_over(cx: &mut TestAppContext) {
    use rweb_browser::guest::FramePhase;
    use rweb_protocol::frame::StreamFlags;
    use rweb_runtime::ahead::AheadLimits;
    // The same page, and one that changed meanwhile.
    for (loaded, matches) in [("An order", 1), ("An order of orders", 2)] {
        let server = scripted::Server::default();
        let page = |flags, title| data_stream(flags, "/b", title, None);
        let first = data_stream(StreamFlags::PAGE_DATA, "/a", "A", Some("/b"));
        server.answer("/a", scripted::Answer::frames(&first));
        let ahead = page(StreamFlags::FRAME_ONLY, "An order");
        server.answer("/b", scripted::Answer::frames(&ahead));
        let (load, body) = scripted::Answer::fed();
        server.answer("/b", load);
        // Nothing held here expires by time.
        let limits = RuntimeLimits::DEFAULT
            .with_ahead(AheadLimits::DEFAULT.with_lifetime(Duration::from_secs(86_400)));
        let h = open_limited(cx, Rc::new(server.clone()), limits);
        go(&h, cx, "/a");
        h.ready(cx).await;
        let one = active(&h, cx);
        h.update(cx, |w, cx| w.find_text("order", cx));
        let fetch = h.update(cx, |w, _| {
            let link = MayGo::InView {
                tab: one,
                href: "/b",
            };
            w.tabs().may_go(link).expect("it is fetched ahead")
        });
        fetch.done().await;
        h.update(cx, |w, cx| w.click_link("/b", cx));
        assert_eq!(marks(&h, cx, one), (1, None));
        assert_eq!(known(&h, cx, one), Some((1, None)));

        body.push(&page(StreamFlags::PAGE_DATA, loaded));
        body.close();
        // Only what the window draws by itself.
        cx.run_until_parked();
        let taken_over = h.update(cx, |w, _| {
            matches!(w.active().frame_phase(), Some(FramePhase::TakenOver(_)))
        });
        assert!(taken_over);
        assert_eq!(known(&h, cx, one), Some((matches, None)));
        let said = cx.update_window(h.window, |_, w, _| {
            w.find("hits").label().map(str::to_owned)
        });
        assert_eq!(said.unwrap(), Some(rweb_browser::find::hits(matches)));
    }
}

#[gpui_kit::test]
async fn the_find_field_keeps_the_focus_when_the_stage_moves(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    click(&h, cx, one, "draft");
    h.press(cx, "secondary-f", 1);
    // Another square, another desk, the only one of that closed.
    h.types(cx, "a");
    stage(&h, cx, StageMove::Focus(two));
    h.types(cx, "b");
    stage(&h, cx, StageMove::AddDesk);
    h.types(cx, "c");
    stage(&h, cx, StageMove::SwitchDesk(0));
    h.types(cx, "d");
    // Nothing on the stage at all.
    stage(&h, cx, StageMove::DockToBar(two));
    stage(&h, cx, StageMove::DockToBar(one));
    h.types(cx, "e");
    pull(&h, cx, two);
    pull(&h, cx, one);
    h.types(cx, "f");
    assert_eq!(query(&h, cx).as_deref(), Some("abcdef"));
    assert_eq!(active(&h, cx), one);

    // Closed, what had the focus in the active square has it again: also where the window looks for
    // the focus once more after the frame before.
    h.press(cx, "escape", 1);
    assert_eq!(query(&h, cx), None);
    assert!(focused(&h, cx, one, "draft"));
    h.press(cx, "secondary-f", 1);
    let view = h.view.clone();
    let closed = cx.update_window(h.window, |_, w, cx| {
        view.update(cx, |b, cx| b.close_find(cx));
        w.simulate_next_frame(cx);
    });
    closed.expect("the window is open");
    assert!(focused(&h, cx, one, "draft"));
    // Closing it while the focus is elsewhere moves nothing.
    h.press(cx, "secondary-f", 1);
    click(&h, cx, one, "draft");
    h.frame(cx, |w, cx| w.click("find-close", cx));
    assert!(focused(&h, cx, one, "draft"));

    // A press in a square takes the focus there.
    h.press(cx, "secondary-f", 1);
    h.types(cx, "x");
    let there = in_square(&h, cx, two, |s, _| s.find("page").bounds()).center();
    press_at(&h, cx, there);
    h.types(cx, "y");
    assert_eq!(query(&h, cx).as_deref(), Some("x"));
    assert_eq!(active(&h, cx), two);
}

#[gpui_kit::test]
async fn escape_in_the_find_field_leaves_an_address_half_typed(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    let typing = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, _| match w.tabs().tab(two).unwrap().typing() {
            rweb_browser::urlbar::Typing::Text { text } => Some(text.clone()),
            _ => None,
        })
    };
    h.press(cx, "secondary-l", 1);
    h.types(cx, "half");
    // Its square goes and comes back while the user types in the find field.
    stage(&h, cx, StageMove::DockToBar(two));
    assert_eq!(active(&h, cx), one);
    h.press(cx, "secondary-f", 1);
    pull(&h, cx, two);
    h.types(cx, "x");
    assert_eq!(query(&h, cx).as_deref(), Some("x"));
    assert!(typing(&h, cx).is_some());
    h.press(cx, "escape", 1);
    assert_eq!(query(&h, cx), None);
    let half = typing(&h, cx).expect("it is still being typed");
    // And has the focus again.
    drawn(&h, cx);
    h.types(cx, "z");
    let more = typing(&h, cx).unwrap();
    assert_eq!(more.replacen('z', "", 1), half);
}

#[gpui_kit::test]
async fn find_opened_again_searches_for_what_its_field_holds(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = articles(cx, &server).await;
    h.press(cx, "secondary-f", 1);
    assert_eq!(row(&h, cx).as_deref(), Some(""));
    h.types(cx, "order");
    h.press(cx, "escape", 1);
    assert_eq!(
        h.update(cx, |w, _| w.tabs().stage_find().clone()),
        StageFind::Closed
    );
    read_at(&h, cx, one, 70);
    h.press(cx, "secondary-f", 1);
    assert_eq!(marks(&h, cx, one), (3, Some(1)));
    assert_eq!(marks(&h, cx, two), (5, None));
    // The shortcut while it is open gives the field the focus, and leaves the place.
    h.press(cx, "enter", 1);
    let there = in_square(&h, cx, one, |s, _| s.find("page").bounds()).center();
    press_at(&h, cx, there);
    read_at(&h, cx, one, 0);
    h.press(cx, "secondary-f", 1);
    assert_eq!(marks(&h, cx, one), (3, Some(2)));
    // What is typed takes the place of what the field held.
    h.types(cx, "row 15");
    assert_eq!(query(&h, cx).as_deref(), Some("row 15"));
}

/// Searching asks for no frame of its own: a page that loads while find is open draws the window as often
/// as one that loads while there is nothing to find.
#[gpui_kit::test]
async fn a_page_that_is_searched_draws_the_window_no_more_often(cx: &mut TestAppContext) {
    let mut drawn = Vec::new();
    for query in ["", "order"] {
        let server = scripted::Server::default();
        let (h, [one, _]) = articles(cx, &server).await;
        h.update(cx, |w, cx| w.find_text(query, cx));
        cx.run_until_parked();
        server.answer("/next", scripted::Answer::frames(&orders("/next", &[50])));
        let mut notes = pin!(cx.notifications(&h.view));
        h.update(cx, |w, cx| w.click_link("/next", cx));
        h.ready(cx).await;
        for _ in 0..5 {
            h.frame(cx, |_, _| ());
            cx.run_until_parked();
        }
        assert_eq!(h.document_title(cx), "/next");
        let found = (query == "order").then_some((1, None));
        assert_eq!(known(&h, cx, one), found);
        let mut asked = 0;
        while std::future::poll_fn(|c| Poll::Ready(notes.as_mut().poll_next(c).is_ready())).await {
            asked += 1;
        }
        drawn.push(asked);
    }
    assert!(drawn[0] > 0);
    assert_eq!(drawn[0], drawn[1]);
}
