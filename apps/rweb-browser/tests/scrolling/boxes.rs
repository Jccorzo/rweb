//! Scroll containers: each scrolls what is in it, and at its end what is around it goes on.

use super::*;

/// How far container `area` is scrolled, by where `first`, what it begins with, is drawn: along
/// both axes.
fn scrolled(
    h: &Harness,
    cx: &mut TestAppContext,
    area: &'static str,
    first: &'static str,
) -> (Pixels, Pixels) {
    h.frame(cx, |w, _| {
        let page = w.within("page");
        let (area, first) = (page.find(area).bounds(), page.find(first).bounds());
        (area.left() - first.left(), area.top() - first.top())
    })
}

/// Turns the wheel over the middle of the page's element `id`, to the right and down.
fn turn(h: &Harness, cx: &mut TestAppContext, id: &'static str, by: (f32, f32)) {
    h.frame(cx, |w, cx| {
        let by = ScrollDelta::Pixels(point(px(-by.0), px(-by.1)));
        w.within("page").scroll(id, by, cx);
    });
    h.frame(cx, |_, _| ());
}

/// Whether element `id` is all inside element `area`.
fn seen_in(h: &Harness, cx: &mut TestAppContext, id: &'static str, area: &'static str) -> bool {
    h.frame(cx, |w, _| {
        let page = w.within("page");
        let (at, area) = (page.find(id).bounds(), page.find(area).bounds());
        let across = at.left() >= area.left() && at.right() <= area.right();
        across && at.top() >= area.top() && at.bottom() <= area.bottom()
    })
}

#[gpui_kit::test]
async fn the_innermost_container_under_the_pointer_scrolls_and_then_what_is_around_it(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let h = open_page(cx, &server, "/panels").await;
    let plain = |cx: &mut TestAppContext| scrolled(&h, cx, "plain", "picture").1;
    let inner = |cx: &mut TestAppContext| scrolled(&h, cx, "inner", "top").1;
    let outer = |cx: &mut TestAppContext| scrolled(&h, cx, "outer", "a").1;

    // It is as high as it says it is at most, or as what is in it.
    h.frame(cx, |w, _| {
        let page = w.within("page");
        assert_eq!(page.find("plain").bounds().size.height, px(100.));
        assert!(page.find("small").bounds().size.height < px(100.));
    });
    turn(&h, cx, "plain", (0., 120.));
    assert_eq!((plain(cx), at(&h, cx)), (px(120.), 0));
    // The turn that brings it to its end moves nothing else, and the next one does.
    turn(&h, cx, "plain", (0., 10_000.));
    assert_eq!((plain(cx), at(&h, cx)), (px(400.), 0));
    turn(&h, cx, "plain", (0., 20.));
    assert_eq!((plain(cx), at(&h, cx)), (px(400.), 20));
    turn(&h, cx, "plain", (0., -50.));
    assert_eq!((plain(cx), at(&h, cx)), (px(350.), 20));

    // One in another: the inner one, the one around it, the page.
    turn(&h, cx, "inner", (0., 100.));
    assert_eq!((inner(cx), outer(cx)), (px(100.), px(0.)));
    turn(&h, cx, "inner", (0., 10_000.));
    let end = inner(cx);
    assert!(end > px(200.) && end < px(300.), "{end}");
    turn(&h, cx, "inner", (0., 30.));
    assert_eq!((inner(cx), outer(cx)), (end, px(30.)));
    turn(&h, cx, "inner", (0., 10_000.));
    assert_eq!(inner(cx), end);
    assert!(outer(cx) > px(100.));
    assert_eq!(at(&h, cx), 20);

    // Each turns only the way it scrolls.
    turn(&h, cx, "small", (0., -20.));
    assert_eq!(at(&h, cx), 0);
    turn(&h, cx, "wide", (200., 0.));
    assert_eq!(scrolled(&h, cx, "wide", "strip"), (px(200.), px(0.)));
    assert_eq!(at(&h, cx), 0);
    turn(&h, cx, "wide", (0., 30.));
    assert_eq!(scrolled(&h, cx, "wide", "strip"), (px(200.), px(0.)));
    assert_eq!(at(&h, cx), 30);
}

#[gpui_kit::test]
async fn the_keys_scroll_the_container_with_the_focus_and_the_focus_scrolls_every_one_around_it(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let h = open_page(cx, &server, "/panels").await;
    let plain = |cx: &mut TestAppContext| scrolled(&h, cx, "plain", "picture").1;

    // Nothing in it takes the focus, so it does, and its keys scroll it.
    h.press(cx, "tab", 1);
    h.press(cx, "pagedown", 1);
    assert_eq!((plain(cx), at(&h, cx)), (px(52.), 0));
    h.press(cx, "down", 1);
    assert_eq!(plain(cx), px(76.));
    h.press(cx, "end", 1);
    assert_eq!((plain(cx), at(&h, cx)), (px(400.), 0));
    // At its end the page goes on.
    h.press(cx, "down", 1);
    assert_eq!((plain(cx), at(&h, cx)), (px(400.), 24));
    h.press(cx, "home", 2);
    assert_eq!((plain(cx), at(&h, cx)), (px(0.), 0));

    // One with something in it that takes the focus is not a stop of its own.
    h.press(cx, "tab", 1);
    assert!(seen_in(&h, cx, "a", "outer"));
    assert!(!seen_in(&h, cx, "deep", "inner"));
    h.press(cx, "tab", 1);
    assert!(seen_in(&h, cx, "deep", "inner") && seen_in(&h, cx, "deep", "outer"));
    let inner = scrolled(&h, cx, "inner", "top").1;
    h.press(cx, "up", 1);
    assert_eq!(scrolled(&h, cx, "inner", "top").1, inner - px(24.));
    h.press(cx, "tab", 1);
    assert!(seen_in(&h, cx, "b", "outer"));
    h.press(cx, "tab", 1);
    assert!(seen_in(&h, cx, "side", "wide"));
    assert_eq!(at(&h, cx), 0);
    // One that shows all it holds is no stop: next come the buttons of the browser, from which no key
    // scrolls the page, and after those the page's first again.
    let mut buttons = 0;
    loop {
        h.press(cx, "tab", 1);
        h.press(cx, "pagedown", 1);
        if plain(cx) != px(0.) {
            break;
        }
        assert_eq!(at(&h, cx), 0);
        buttons += 1;
        assert!(buttons < 50, "Tab does not come round");
    }
    assert!(buttons > 3, "{buttons}");
    assert_eq!((plain(cx), at(&h, cx)), (px(52.), 0));
}

#[gpui_kit::test]
async fn a_container_is_reached_with_tab_once_it_holds_more_than_it_shows(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open_page(cx, &server, "/panels").await;
    h.press(cx, "tab", 5);
    assert!(seen_in(&h, cx, "side", "wide"));
    // In a narrower window the text in the last container is higher than it.
    cx.simulate_window_resize(h.window, size(px(240.), px(700.)));
    cx.run_until_parked();
    // The window drew what it was told to, and Tab goes by that: this key draws no frame, as
    // `Harness::press` would before it.
    let tab = gpui_kit::Keystroke::parse("tab").unwrap();
    cx.update_window(h.window, |_, w, cx| w.dispatch_keystroke(tab, cx))
        .unwrap();
    h.press(cx, "pagedown", 1);
    assert!(scrolled(&h, cx, "small", "words").1 > px(10.));
    assert_eq!(at(&h, cx), 0);
}

#[gpui_kit::test]
async fn a_link_a_container_does_not_show_is_not_in_view(cx: &mut TestAppContext) {
    use rweb_protocol::frame::StreamFlags;
    let server = scripted::Server::default();
    let ahead = data_stream(StreamFlags::FRAME_ONLY, "/b", "/b", None);
    server.answer("/b", scripted::Answer::frames(&ahead));
    let h = open_page(cx, &server, "/panels").await;
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(asked_ahead(&server), Vec::<String>::new());
    turn(&h, cx, "wide", (10_000., 0.));
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(asked_ahead(&server), ["/b"]);
}

// --- What the user opens and closes in them -------------------------------------------------------

/// Whether disclosure `id` is open.
fn is_open(h: &Harness, cx: &mut TestAppContext, id: &str) -> bool {
    h.update(cx, |w, _| {
        shown(w, id) == Some(rweb_view::ControlValue::Checked(true))
    })
}

#[gpui_kit::test]
async fn a_key_activates_what_has_the_focus_or_names_it_and_scrolls_nothing(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let h = open_page(cx, &server, "/folds").await;
    let around = |cx: &mut TestAppContext| scrolled(&h, cx, "around", "open").1;
    let counts = async |cx: &mut TestAppContext, n: &str| {
        h.until(cx, "the count", |w, _| button(w, "n") == n).await;
    };

    // A disclosure keeps Space and Enter, and leaves the other keys that scroll to what it is in.
    h.press(cx, "tab", 1);
    for (key, open) in [("space", true), ("enter", false)] {
        h.press(cx, key, 1);
        assert_eq!(is_open(&h, cx, "open"), open, "{key}");
        assert_eq!((around(cx), at(&h, cx)), (px(0.), 0), "{key}");
    }
    h.press(cx, "down", 1);
    assert_eq!((around(cx), at(&h, cx)), (px(24.), 0));

    // A key the page binds activates its node though that is out of sight, and brings nothing
    // into view.
    assert!(!seen_in(&h, cx, "far", "around"));
    h.press(cx, "g", 1);
    counts(cx, "1").await;
    assert_eq!((around(cx), at(&h, cx)), (px(24.), 0));
    // With the focus on it, Space and Enter do too.
    h.press(cx, "tab", 1);
    assert!(seen_in(&h, cx, "far", "around"));
    let end = around(cx);
    for (key, n) in [("space", "2"), ("enter", "3"), ("g", "4")] {
        h.press(cx, key, 1);
        counts(cx, n).await;
        assert_eq!((around(cx), at(&h, cx)), (end, 0), "{key}");
    }
    h.press(cx, "up", 1);
    assert_eq!(around(cx), end - px(24.));
}

#[gpui_kit::test]
async fn a_container_takes_the_focus_while_nothing_that_shows_in_it_does(cx: &mut TestAppContext) {
    const HOVERED: u32 = 0xffee_ddff;
    const FOCUSED: u32 = 0xeeff_ddff;
    let server = scripted::Server::default();
    let h = open_page(cx, &server, "/folds").await;
    let plain = |cx: &mut TestAppContext| scrolled(&h, cx, "plain", "picture").1;

    // The button in it is hidden. The focus shows as the page says, and Space scrolls.
    h.press(cx, "tab", 3);
    h.frame(cx, |w, _| {
        assert!(w.within("page").try_find("inside").is_none());
        assert!(has_background(w, "plain", FOCUSED));
    });
    h.press(cx, "space", 1);
    assert_eq!((plain(cx), at(&h, cx)), (px(52.), 0));
    h.press(cx, "shift-space", 1);
    assert_eq!((plain(cx), at(&h, cx)), (px(0.), 0));
    h.frame(cx, |w, cx| w.within("page").hover("plain", cx));
    h.frame(cx, |w, _| assert!(has_background(w, "plain", HOVERED)));

    // The button shows: the focus goes to it, and the container is no stop.
    h.click(cx, "show");
    assert!(is_open(&h, cx, "show"));
    h.press(cx, "shift-tab", 1);
    assert!(seen_in(&h, cx, "inside", "plain"));
    h.frame(cx, |w, _| assert!(!has_background(w, "plain", FOCUSED)));
    h.press(cx, "shift-tab", 1);
    assert!(seen_in(&h, cx, "far", "around"));
}

#[gpui_kit::test]
async fn the_focus_of_what_gets_hidden_is_nowhere_and_the_keys_scroll_the_page(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let h = open_page(cx, &server, "/folds").await;
    h.press(cx, "tab", 1);
    h.press(cx, "space", 1);
    h.press(cx, "tab", 1);
    // In the first row of the list: Space opens what more it has.
    h.press(cx, "space", 1);
    assert!(is_open(&h, cx, "open-0"));
    // Its key closes the list, with the focus in it.
    h.press(cx, "o", 1);
    assert!(!is_open(&h, cx, "open"));
    h.press(cx, "space", 1);
    let down = at(&h, cx);
    assert!(down > 0);
    assert_eq!(scrolled(&h, cx, "around", "open").1, px(0.));
    // When it shows again the focus does not come back.
    h.press(cx, "o", 1);
    assert!(is_open(&h, cx, "open"));
    h.press(cx, "space", 1);
    assert!(is_open(&h, cx, "open-0"));
    assert!(at(&h, cx) > down);
}
