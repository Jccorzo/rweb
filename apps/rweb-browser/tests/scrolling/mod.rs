//! Interactive pages taller than the window: the browser scrolls them, with the keyboard, the
//! wheel and the focus, and the page is told of none of it.

mod boxes;
mod lists;

use gpui_kit::{Pixels, ScrollDelta, point, size};

use super::*;

/// The page `route` of the fixture, open in a window.
async fn open_page(cx: &mut TestAppContext, server: &scripted::Server, route: &str) -> Harness {
    use rweb_runtime::ahead::AheadLimits;
    fixture::serve(server, route, route, CapabilityMask::EMPTY);
    // Nothing held here expires by time.
    let limits = RuntimeLimits::DEFAULT
        .with_ahead(AheadLimits::DEFAULT.with_lifetime(Duration::from_secs(86_400)));
    let h = open_limited(cx, Rc::new(server.clone()), limits);
    go(&h, cx, route);
    h.ready(cx).await;
    h.frame(cx, |_, _| ());
    h
}

/// How far the page is scrolled, in pixels.
fn at(h: &Harness, cx: &mut TestAppContext) -> i64 {
    let anchor = h.update(cx, |w, _| w.page_scroll()).expect("a page shows");
    assert_eq!(anchor.block, 0);
    anchor.offset.floor_px()
}

/// Whether two lengths are the same but for the rounding to the display's pixels.
fn near(a: Pixels, b: Pixels) -> bool {
    (a - b).abs() <= px(1.)
}

/// Where the page's element `id` begins and ends, and the page area, from top to bottom.
fn place(h: &Harness, cx: &mut TestAppContext, id: impl Into<gpui_kit::ElementId>) -> [Pixels; 4] {
    h.frame(cx, |w, _| {
        let b = w.within("page").find(id).bounds();
        let page = w.find("page").bounds();
        [b.top(), b.bottom(), page.top(), page.bottom()]
    })
}

/// Turns the wheel over the middle of the page area.
fn wheel(h: &Harness, cx: &mut TestAppContext, down: f32) {
    h.frame(cx, |w, cx| {
        w.scroll("page", ScrollDelta::Pixels(point(px(0.), px(-down))), cx);
    });
    h.frame(cx, |_, _| ());
}

#[gpui_kit::test]
async fn a_page_taller_than_the_window_scrolls_with_the_keys_and_the_wheel(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let h = open_page(cx, &server, "/tall").await;
    let guest = h.update(cx, |w, _| w.active().guest_page().unwrap());
    let [first, _, top, bottom] = place(&h, cx, "first");
    assert!(first > top && first < bottom, "it begins at its top");
    assert_eq!(at(&h, cx), 0);
    let page = i64::from(f32::from(bottom - top) as i32);

    // A press moves what is drawn by as much as it scrolled.
    h.press(cx, "down", 1);
    assert_eq!(at(&h, cx), 24);
    assert_eq!(place(&h, cx, "first")[0], first - px(24.));
    h.press(cx, "up", 1);
    assert_eq!(at(&h, cx), 0);
    for (key, back) in [("pagedown", "pageup"), ("space", "shift-space")] {
        h.press(cx, key, 1);
        assert_eq!(at(&h, cx), page - 48, "{key}");
        h.press(cx, key, 1);
        assert_eq!(at(&h, cx), 2 * (page - 48), "{key}");
        h.press(cx, back, 2);
        assert_eq!(at(&h, cx), 0, "{back}");
    }
    for (key, back) in [("end", "home"), ("secondary-down", "secondary-up")] {
        h.press(cx, key, 1);
        let [_, last, _, bottom] = place(&h, cx, "last");
        // The end, and the page's own margin.
        assert!(near(last, bottom - px(8.)), "{key}: {last} of {bottom}");
        let end = at(&h, cx);
        h.press(cx, "down", 1);
        assert_eq!(at(&h, cx), end, "there is no more");
        h.press(cx, back, 1);
        assert_eq!(at(&h, cx), 0, "{back}");
    }

    wheel(&h, cx, 300.);
    assert_eq!(at(&h, cx), 300);
    wheel(&h, cx, -1000.);
    assert_eq!(at(&h, cx), 0);

    // What is below the window is not clicked where it is not seen, and is once it is.
    wheel(&h, cx, 100_000.);
    h.click(cx, "last");
    h.until(cx, "the count", |w, _| button(w, "n") == "1").await;
    // Its answer moved nothing, and the page was told of nothing but the click.
    let [_, last, _, bottom] = place(&h, cx, "last");
    assert!(near(last, bottom - px(8.)), "{last} of {bottom}");
    h.press(cx, "home", 1);
    wheel(&h, cx, 500.);
    assert!(!guest.has_work(), "the page is told nothing");
}

#[gpui_kit::test]
async fn the_keys_belong_to_what_has_the_focus_first(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open_page(cx, &server, "/tall").await;

    // A focused button is pressed with Space; the other keys still scroll.
    h.press(cx, "tab", 1);
    h.frame(cx, |w, cx| w.press("space", cx));
    h.until(cx, "the count", |w, _| button(w, "n") == "1").await;
    assert_eq!(at(&h, cx), 0);
    h.press(cx, "pagedown", 1);
    assert!(at(&h, cx) > 0);
    h.press(cx, "home", 1);
    assert_eq!(at(&h, cx), 0);

    // A text field keeps all of its keys.
    h.click(cx, "field");
    h.types(cx, "a b");
    for key in ["space", "pagedown", "down", "end", "secondary-down"] {
        h.press(cx, key, 1);
        assert_eq!(at(&h, cx), 0, "{key}");
    }
    let typed = h.update(cx, |w, _| {
        let guest = w.active().guest_page().unwrap();
        let tree = guest.tree();
        let field = tree
            .walk()
            .find(|(_, n, _)| n.props().key() == Some("field"));
        w.active().control_text(field.unwrap().0)
    });
    assert_eq!(typed.as_deref(), Some("a b "));

    // So does the address bar.
    h.press(cx, "secondary-l", 1);
    h.press(cx, "pagedown", 1);
    assert_eq!(at(&h, cx), 0);
}

#[gpui_kit::test]
async fn the_focus_is_brought_into_view_when_the_keyboard_moves_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open_page(cx, &server, "/tall").await;
    let seen = |cx: &mut TestAppContext, id| {
        let [from, to, top, bottom] = place(&h, cx, id);
        from >= top && to <= bottom
    };
    // The button and the field are in view: nothing moves.
    h.press(cx, "tab", 2);
    assert_eq!(at(&h, cx), 0);
    // The link in the text, then the button at the end, each by the least it takes.
    assert!(!seen(cx, "middle"));
    h.press(cx, "tab", 1);
    let [_, to, _, bottom] = place(&h, cx, "middle");
    assert!(near(to, bottom - px(8.)), "{to} of {bottom}");
    h.press(cx, "tab", 1);
    let [_, to, _, bottom] = place(&h, cx, "last");
    assert!(near(to, bottom - px(8.)), "{to} of {bottom}");
    // The user goes away from it, and it is left where it is: it is brought back by the next
    // move of the focus, not by a frame.
    h.press(cx, "home", 1);
    assert_eq!(at(&h, cx), 0);
    h.frame(cx, |_, _| ());
    assert_eq!(at(&h, cx), 0);
    h.press(cx, "shift-tab", 1);
    assert!(seen(cx, "middle"));
    h.press(cx, "shift-tab", 1);
    let [from, _, top, _] = place(&h, cx, "field");
    assert!(near(from, top + px(8.)), "{from} of {top}");

    // Typing in a field that was scrolled away brings it back.
    h.types(cx, "a");
    wheel(&h, cx, 1000.);
    assert!(!seen(cx, "field"));
    h.types(cx, "b");
    h.frame(cx, |_, _| ());
    assert!(seen(cx, "field"));

    // The pointer moves nothing: what it pressed stays under it.
    let [from, _, _, bottom] = place(&h, cx, "last");
    wheel(&h, cx, f32::from(from - bottom) + 10.);
    let before = at(&h, cx);
    let [from, to, _, bottom] = place(&h, cx, "last");
    assert!(from < bottom && to > bottom, "a part of it shows");
    h.frame(cx, |w, cx| {
        w.within("page").click_at("last", point(px(2.), px(2.)), cx)
    });
    h.until(cx, "the count", |w, _| button(w, "n") == "1").await;
    assert_eq!(at(&h, cx), before);
}

#[gpui_kit::test]
async fn a_page_gone_back_to_is_where_it_was_and_another_begins_at_its_top(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let h = open_page(cx, &server, "/tall").await;
    h.press(cx, "pagedown", 2);
    let kept = at(&h, cx);
    assert!(kept > 0);

    // Another page of the same engine, then a document, begin at their tops.
    fixture::serve_page(&server, "/links", "/links", CapabilityMask::EMPTY);
    h.update(cx, |w, cx| w.click_link("/links", cx));
    h.ready(cx).await;
    h.frame(cx, |_, _| ());
    assert_eq!(at(&h, cx), 0);
    h.press(cx, "down", 1);
    server.answer("/b", scripted::Answer::frames(&doc_bytes("/b", "B")));
    h.update(cx, |w, cx| w.click_link("/b", cx));
    h.ready(cx).await;
    assert_eq!(h.update(cx, |w, _| w.page_scroll()), None);

    for (path, place) in [("/links", 24), ("/tall", kept)] {
        // The page before it shows while the server has not answered: the place is not its.
        let (answer, body) = scripted::Answer::fed();
        server.answer(path, answer);
        h.update(cx, |w, cx| w.back(cx));
        h.frame(cx, |_, _| ());
        body.push(&fixture::page_stream(path, CapabilityMask::EMPTY));
        body.close();
        h.ready(cx).await;
        h.frame(cx, |_, _| ());
        assert_eq!(at(&h, cx), place, "{path}");
    }
    // Loaded again by its address, it is another visit.
    fixture::serve_page(&server, "/tall", "/tall", CapabilityMask::EMPTY);
    go(&h, cx, "/tall");
    h.ready(cx).await;
    h.frame(cx, |_, _| ());
    assert_eq!(at(&h, cx), 0);
}

#[gpui_kit::test]
async fn a_link_scrolled_into_view_is_fetched_ahead_once_the_page_rests(cx: &mut TestAppContext) {
    use rweb_protocol::frame::StreamFlags;
    let server = scripted::Server::default();
    let ahead = data_stream(StreamFlags::FRAME_ONLY, "/b", "/b", None);
    server.answer("/b", scripted::Answer::frames(&ahead));
    let h = open_page(cx, &server, "/tall").await;
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    assert_eq!(asked_ahead(&server), Vec::<String>::new());

    // The link is in view: not fetched while the user goes on scrolling.
    wheel(&h, cx, 1700.);
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();
    wheel(&h, cx, 10.);
    cx.executor().advance_clock(Duration::from_millis(400));
    cx.run_until_parked();
    assert_eq!(asked_ahead(&server), Vec::<String>::new());
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    assert_eq!(asked_ahead(&server), ["/b"]);
}
