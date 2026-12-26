//! The browser's overlays over the squares: who has the keys while one is open, what closes it, and what
//! the pages do meanwhile.

use gpui_kit::base::active_focus_trap;
use gpui_kit::{Keystroke, ScrollDelta, point};
use rweb_webview::scripted::Call;

use super::find::query;
use super::web_views::{generation, html_squares, native};
use super::*;

/// Opens or closes the engine popover of the active square, as its command does.
pub(super) fn toggle(h: &Harness, cx: &mut TestAppContext) {
    h.update(cx, |w, cx| w.toggle_engine_info(cx));
}

/// Whether the engine popover is open. The window's own count of what covers the stage says the same,
/// and the last frame drew one if it is.
pub(super) fn popover(h: &Harness, cx: &mut TestAppContext) -> bool {
    drawn(h, cx);
    let open = h.update(cx, |w, _| (w.engine_info_open(), w.overlays()));
    let shown = h.frame(cx, |w, _| w.try_find("engine-info").is_some());
    assert_eq!(open, (shown, usize::from(shown)));
    shown
}

/// Whether the focus is in an overlay of the browser's now, with no further frame to bring it there.
pub(super) fn in_overlay(h: &Harness, cx: &mut TestAppContext) -> bool {
    let held = cx.update_window(h.window, |_, w, cx| active_focus_trap(w, cx).is_some());
    held.expect("the window is open")
}

/// Whether the address of `tab` is being typed.
pub(super) fn typing(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> bool {
    h.update(cx, |w, _| w.tabs().tab(tab).unwrap().typing().is_text())
}

/// Whether find is open.
pub(super) fn finds(h: &Harness, cx: &mut TestAppContext) -> bool {
    query(h, cx).is_some()
}

/// Presses `key` with no frame but the one that was due anyway before it.
pub(super) fn press_at_once(h: &Harness, cx: &mut TestAppContext, name: &str) {
    use gpui_kit::test::TestEventExt as _;
    let pressed = cx.update_window(h.window, |_, w, cx| {
        let key = Keystroke::parse_with_os(name, cx.platform_info().os);
        w.dispatch_keystroke(key.expect("a key"), cx);
        w.key_up(name, cx);
    });
    pressed.expect("the window is open");
}

#[gpui_kit::test]
async fn an_overlay_has_the_keys_from_its_first_frame_and_gives_them_back(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    click(&h, cx, one, "draft");
    h.press(cx, "home", 1);
    h.press(cx, "right", 2);
    let field = field_with_focus(&h, cx);
    // Any other place than its own ends in the page or in the next square. It has five buttons, "Close"
    // the first.
    for keys in [
        &["tab"][..],
        &["tab", "tab", "shift-tab"],
        &["shift-tab"; 5],
        &["down"; 6],
        &["up"; 5],
    ] {
        toggle(&h, cx);
        assert!(in_overlay(&h, cx));
        for key in keys {
            press_at_once(&h, cx, key);
            assert!(in_overlay(&h, cx), "{key}");
        }
        h.types(cx, "x");
        assert_eq!(in_field(&h, cx, &field), ("first".to_owned(), None, 2..2));
        assert_eq!(active(&h, cx), one);
        h.press(cx, "enter", 1);
        assert!(!popover(&h, cx) && !in_overlay(&h, cx));
        assert_eq!(field_with_focus(&h, cx), field);
    }
    // Escape closes it, and a click beside it: the caret is where it was, and what is typed next is
    // the page's.
    let beside = place(&h, cx, two, "first").center();
    let mut typed = "first".to_owned();
    for (n, how) in ["escape", "click"].into_iter().enumerate() {
        toggle(&h, cx);
        assert!(popover(&h, cx) && in_overlay(&h, cx));
        h.press(cx, "space", 1);
        assert!(popover(&h, cx), "it is no button as a whole");
        match how {
            "escape" => h.press(cx, "escape", 1),
            _ => press_at(&h, cx, beside),
        }
        assert!(!popover(&h, cx), "{how}");
        h.types(cx, "!");
        typed.insert(2 + n, '!');
        let caret = 3 + n;
        assert_eq!(
            in_field(&h, cx, &field),
            (typed.clone(), None, caret..caret)
        );
    }
    h.until(cx, "it is held", |w, _| text_in(w, one, "held") == typed)
        .await;
    assert_eq!(text(&h, cx, two, "n"), "0", "nothing behind it was clicked");
    // A shortcut works right after it.
    toggle(&h, cx);
    drawn(&h, cx);
    press_at_once(&h, cx, "escape");
    press_at_once(&h, cx, "secondary-l");
    assert!(typing(&h, cx, one));
}

#[gpui_kit::test]
async fn escape_closes_one_thing_at_a_time(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/layers", "/draft"]).await;
    let [one, two] = tabs[..] else { panic!() };
    // Find, a dialog of the page that has the focus, and an overlay over both.
    h.update(cx, |w, cx| w.apply_stage(StageMove::Focus(one), cx))
        .unwrap();
    h.press(cx, "secondary-f", 1);
    click(&h, cx, one, "ask");
    toggle(&h, cx);
    let open = |h: &Harness, cx: &mut TestAppContext| {
        let dialog = draws(h, cx, one, "sheet");
        (popover(h, cx), dialog, finds(h, cx))
    };
    assert_eq!(open(&h, cx), (true, true, true));
    h.press(cx, "escape", 1);
    assert_eq!(open(&h, cx), (false, true, true));
    assert!(focused(&h, cx, one, "name"), "the dialog has the keys");
    h.press(cx, "escape", 1);
    assert_eq!(open(&h, cx), (false, false, true));
    h.press(cx, "escape", 1);
    assert_eq!(open(&h, cx), (false, false, false));

    // Find closed from its own field leaves the focus where it was before.
    click(&h, cx, two, "draft");
    let field = field_with_focus(&h, cx);
    h.press(cx, "secondary-f", 1);
    h.types(cx, "a");
    h.press(cx, "escape", 1);
    assert!(!finds(&h, cx));
    assert_eq!(field_with_focus(&h, cx), field);

    // An address goes last, and with it the caret in its field.
    h.press(cx, "secondary-f", 1);
    h.press(cx, "secondary-l", 1);
    toggle(&h, cx);
    let open = |h: &Harness, cx: &mut TestAppContext| {
        let find = finds(h, cx);
        (popover(h, cx), find, typing(h, cx, two))
    };
    assert_eq!(open(&h, cx), (true, true, true));
    h.press(cx, "escape", 1);
    assert_eq!(open(&h, cx), (false, true, true));
    h.press(cx, "escape", 1);
    assert_eq!(open(&h, cx), (false, false, true));
    h.types(cx, "x");
    h.press(cx, "escape", 1);
    assert_eq!(open(&h, cx), (false, false, false));
    // With nothing open it goes on, to whatever else hears it.
    let taken = |h: &Harness, cx: &mut TestAppContext| {
        h.frame(cx, |w, cx| {
            w.dispatch_keystroke(Keystroke::parse("escape").unwrap(), cx)
        })
    };
    assert!(!taken(&h, cx));
    toggle(&h, cx);
    assert!(taken(&h, cx) && !popover(&h, cx));
}

/// A document binds escape itself, to clear what is selected in it.
#[gpui_kit::test]
async fn escape_in_a_document_closes_what_is_open_first(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    server.answer("/long", scripted::Answer::frames(&long_document("/long")));
    go(&h, cx, "/long");
    h.ready(cx).await;
    drawn(&h, cx);
    let article = active(&h, cx);
    let view = h.update(cx, |w, _| w.document_view().cloned()).unwrap();
    let words = in_square(&h, cx, article, |s, _| s.find("page").bounds()).center();
    h.press(cx, "secondary-f", 1);
    press_at(&h, cx, words);
    view.update(cx, |d, cx| d.select_all(cx));
    let selects =
        |cx: &mut TestAppContext| view.read_with(cx, |d, _| !d.selected_text().is_empty());
    toggle(&h, cx);
    assert!(popover(&h, cx));
    h.press(cx, "escape", 1);
    assert!(!popover(&h, cx) && finds(&h, cx) && selects(cx));
    h.press(cx, "escape", 1);
    assert!(!finds(&h, cx) && selects(cx));
    h.press(cx, "escape", 1);
    assert!(!selects(cx));
}

#[gpui_kit::test]
async fn no_page_takes_the_keys_from_an_overlay(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/layers", "/draft", "/tall"]).await;
    let [one, two, three] = tabs[..] else {
        panic!()
    };
    let holds = |h: &Harness, cx: &mut TestAppContext, what: &str| {
        assert!(in_overlay(h, cx) && popover(h, cx), "{what}");
        h.press(cx, "tab", 1);
        assert!(in_overlay(h, cx), "{what}");
    };
    // A page that opens a dialog has the focus once the overlay is closed.
    stage(&h, cx, StageMove::Focus(one));
    toggle(&h, cx);
    drawn(&h, cx);
    h.update(cx, |w, cx| w.click_active_page("ask", cx));
    assert!(draws(&h, cx, one, "sheet") && !focused(&h, cx, one, "name"));
    holds(&h, cx, "a dialog");
    h.press(cx, "escape", 1);
    assert!(focused(&h, cx, one, "name"));
    h.press(cx, "escape", 1);
    assert!(!draws(&h, cx, one, "sheet"));

    // A page that takes the place of the one with the focus.
    click(&h, cx, one, "inc");
    toggle(&h, cx);
    drawn(&h, cx);
    fixture::serve_page(&server, "/links", "/links", CapabilityMask::EMPTY);
    go(&h, cx, "/links");
    h.ready(cx).await;
    holds(&h, cx, "a load");

    // Squares that go: another one, and the active one, for which another is.
    for mv in [
        StageMove::Close(three),
        StageMove::Focus(two),
        StageMove::Close(two),
    ] {
        let what = format!("{mv:?}");
        h.update(cx, |w, cx| w.apply_stage(mv, cx)).unwrap();
        holds(&h, cx, &what);
    }
    assert_eq!(active(&h, cx), one);
    h.press(cx, "escape", 1);
    h.press(cx, "tab", 1);
    assert!(focused(&h, cx, one, "box"));
}

#[gpui_kit::test]
async fn an_overlay_hides_every_web_view_and_takes_the_keyboard_from_them(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let native = native(&h, cx);
    let shown = || [views[0].1.is_visible(), views[1].1.is_visible()];
    assert_eq!(shown(), [true; 2]);
    native.generation.set(generation(&h, cx, views[1].0));
    h.update(cx, |w, cx| {
        w.toggle_engine_info(cx);
        assert_eq!(shown(), [false; 2], "at once: a frame is drawn under them");
    });
    assert_eq!(native.generation.get(), None);
    assert!(popover(&h, cx));
    assert_eq!(shown(), [false; 2]);
    h.press(cx, "escape", 1);
    assert!(!popover(&h, cx));
    assert_eq!(shown(), [true; 2]);
}

#[gpui_kit::test]
async fn up_and_down_go_through_the_buttons_of_an_overlay(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let _native = native(&h, cx);
    // "Close", the page's web inspector after it and four services: which one has the focus is told by what
    // Enter does.
    for (keys, inspects) in [
        (&["down"][..], false),
        (&["down", "down"], true),
        (&["down"; 8], true),
        (&["up"; 5], true),
        (&["up"; 6], false),
        (&["tab", "down", "down", "up"], true),
    ] {
        toggle(&h, cx);
        drawn(&h, cx);
        for key in keys {
            h.press(cx, key, 1);
            assert!(in_overlay(&h, cx), "{keys:?}");
        }
        views[1].1.take_calls();
        h.press(cx, "enter", 1);
        assert!(!popover(&h, cx), "{keys:?}");
        let inspected = views[1].1.take_calls().contains(&Call::OpenDevtools);
        assert_eq!(inspected, inspects, "{keys:?}");
    }
}

#[gpui_kit::test]
async fn an_overlay_in_the_place_of_another_has_the_focus_anew(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let left = |h: &Harness, cx: &mut TestAppContext| {
        h.frame(cx, |w, _| w.find("engine-info").bounds().left())
    };
    toggle(&h, cx);
    h.press(cx, "tab", 1);
    let was = left(&h, cx);
    stage(&h, cx, StageMove::Focus(tabs[0]));
    toggle(&h, cx);
    assert!(popover(&h, cx) && in_overlay(&h, cx));
    assert!(left(&h, cx) < was, "it is of the other square now");
    h.press(cx, "enter", 1);
    assert!(popover(&h, cx), "its button does not have it");
    h.press(cx, "tab", 1);
    h.press(cx, "enter", 1);
    assert!(!popover(&h, cx));
}

/// A button of an overlay may go while it has the focus, as the one for the web inspector does when
/// another page comes.
#[gpui_kit::test]
async fn tab_works_right_after_what_had_the_focus_in_an_overlay_is_gone(cx: &mut TestAppContext) {
    let (h, _views) = html_squares(cx).await;
    let _native = native(&h, cx);
    toggle(&h, cx);
    h.press(cx, "down", 1);
    let inspector = |h: &Harness, cx: &mut TestAppContext| {
        h.frame(cx, |w, _| w.try_find("open-web-inspector").is_some())
    };
    assert!(inspector(&h, cx));
    go(&h, cx, "/none");
    let held = cx.update_window(h.window, |_, w, cx| {
        assert!(w.try_find("open-web-inspector").is_none());
        // The frame that leaves it out is the last one before the key.
        w.simulate_next_frame(cx);
        active_focus_trap(w, cx).is_some()
    });
    assert!(held.unwrap());
    press_at_once(&h, cx, "tab");
    h.press(cx, "enter", 1);
    assert!(!popover(&h, cx), "it went to the other one");
}

/// The component library draws the menu of a text field where the platform has none of its own.
#[cfg(target_os = "linux")]
#[gpui_kit::test]
async fn an_overlay_leaves_the_menu_of_a_text_field_its_keys(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let at = place(&h, cx, tabs[0], "draft").center();
    let menu = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.frame(cx, |w, _| w.try_find("popup-menu").is_some())
    };
    // Both open at once, before either was drawn.
    mouse(&h, cx, at, MouseButton::Right, true);
    let view = h.view.clone();
    h.frame(cx, |w, cx| {
        let release = MouseUpEvent {
            button: MouseButton::Right,
            position: at,
            click_count: 1,
            ..Default::default()
        };
        w.dispatch_event(release.to_platform_input(), cx);
        view.update(cx, |w, cx| w.toggle_engine_info(cx));
    });
    assert!(menu(&h, cx) && popover(&h, cx));
    h.press(cx, "down", 1);
    assert!(menu(&h, cx) && !in_overlay(&h, cx));
    h.press(cx, "escape", 1);
    assert!(!menu(&h, cx) && popover(&h, cx));
    assert!(in_overlay(&h, cx), "it has them next");
    h.press(cx, "escape", 1);
    assert!(!popover(&h, cx));
}

#[gpui_kit::test]
async fn a_tooltip_goes_when_an_overlay_opens(cx: &mut TestAppContext) {
    use rweb_browser::tip::REST;
    let (h, tabs, _server) = example_squares(cx, &["/orders/1/shipping"]).await;
    in_square(&h, cx, tabs[0], |s, cx| {
        s.within("page").hover("follow", cx)
    });
    cx.executor().advance_clock(REST);
    cx.run_until_parked();
    assert!(draws(&h, cx, tabs[0], "rweb-tooltip"));
    toggle(&h, cx);
    assert!(popover(&h, cx) && !draws(&h, cx, tabs[0], "rweb-tooltip"));
}

#[gpui_kit::test]
async fn nothing_of_the_pointer_goes_through_an_overlay(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/menu", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    let press = place(&h, cx, two, "first").center();
    // The page has a menu open, which a press beside it closes.
    click(&h, cx, one, "more");
    assert!(draws(&h, cx, one, "choices"));
    toggle(&h, cx);
    drawn(&h, cx);
    let down = |h: &Harness, cx: &mut TestAppContext| {
        let anchor = h.update(cx, |w, _| w.page_scroll_of(two)).unwrap();
        (anchor.block, anchor.offset.floor_px())
    };
    let was = down(&h, cx);
    in_square(&h, cx, two, |s, cx| {
        s.scroll("page", ScrollDelta::Pixels(point(px(0.), px(-300.))), cx)
    });
    assert_eq!(down(&h, cx), was);
    // A press on what is in it does nothing, and a click beside it closes it, with any button.
    let words = h.frame(cx, |w, _| w.find("engine-info").bounds()).origin;
    press_at(&h, cx, words + point(px(4.), px(4.)));
    assert!(popover(&h, cx) && in_overlay(&h, cx));
    for button in [MouseButton::Right, MouseButton::Left] {
        for down in [true, false] {
            assert!(popover(&h, cx), "{button:?}");
            mouse(&h, cx, press, button, down);
        }
        assert!(!popover(&h, cx) && !in_overlay(&h, cx), "{button:?}");
        toggle(&h, cx);
    }
    toggle(&h, cx);
    assert_eq!(active(&h, cx), one);
    assert_eq!(text(&h, cx, two, "n"), "0");
    assert!(draws(&h, cx, one, "choices"), "it was not pressed beside");
    // The next one is the page's again.
    press_at(&h, cx, press);
    assert_eq!(active(&h, cx), two);
    h.until(cx, "the count", |w, _| text_in(w, two, "n") == "1")
        .await;
    assert!(!draws(&h, cx, one, "choices"));
}

#[gpui_kit::test]
async fn the_engine_popover_goes_with_its_square(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    // Another one's coming and going leaves it.
    stage(&h, cx, StageMove::Focus(one));
    toggle(&h, cx);
    stage(&h, cx, StageMove::DockToBar(two));
    assert!(popover(&h, cx));
    stage(&h, cx, StageMove::DockToBar(one));
    assert!(!popover(&h, cx));
    // Nothing is on the stage: its command brings the active tab there, for it to be drawn.
    assert!(h.update(cx, |w, _| w.tabs().desks().on_screen().is_empty()));
    toggle(&h, cx);
    assert!(popover(&h, cx) && in_overlay(&h, cx));
    assert_eq!(
        h.update(cx, |w, _| w.tabs().desks().on_screen()),
        [active(&h, cx)]
    );
    for mv in [StageMove::AddDesk, StageMove::SwitchDesk(0)] {
        stage(&h, cx, mv);
        assert!(!popover(&h, cx));
        toggle(&h, cx);
        assert!(popover(&h, cx));
    }
}

#[gpui_kit::test]
async fn a_command_that_goes_to_a_field_or_another_tab_closes_the_overlay(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    click(&h, cx, tabs[0], "draft");
    let closed_by = |h: &Harness, cx: &mut TestAppContext, key: &str| {
        toggle(h, cx);
        assert!(popover(h, cx));
        h.press(cx, key, 1);
        assert!(!popover(h, cx), "{key}");
        // The field it goes to has the focus, and not what had it in the page.
        h.types(cx, "a");
    };
    closed_by(&h, cx, "secondary-f");
    assert_eq!(query(&h, cx).as_deref(), Some("a"));
    closed_by(&h, cx, "secondary-l");
    let typed = |h: &Harness, cx: &mut TestAppContext| {
        let field = field_with_focus(h, cx);
        in_field(h, cx, &field).0
    };
    assert_eq!(typed(&h, cx), "a");
    h.new_tab(cx);
    closed_by(&h, cx, "secondary-w");
    assert_eq!(active(&h, cx), tabs[0]);
    // The composer takes its place.
    toggle(&h, cx);
    assert!(popover(&h, cx));
    h.press(cx, "secondary-t", 1);
    h.types(cx, "a");
    assert!(!h.update(cx, |w, _| w.engine_info_open()));
    assert_eq!(super::composer::typed(&h, cx), "a");
    leave_composer(&h, cx);
}

#[gpui_kit::test]
async fn an_address_goes_on_where_an_overlay_came_between(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let [one, two] = tabs[..] else { panic!() };
    h.press(cx, "secondary-l", 1);
    h.types(cx, "example");
    let field = field_with_focus(&h, cx);
    let typed = in_field(&h, cx, &field).0;
    for how in ["escape", "enter"] {
        toggle(&h, cx);
        drawn(&h, cx);
        assert!(in_overlay(&h, cx) && typing(&h, cx, two));
        h.press(cx, "tab", 1);
        h.press(cx, how, 1);
        assert!(!popover(&h, cx) && typing(&h, cx, two));
        assert_eq!(field_with_focus(&h, cx), field);
    }
    h.types(cx, ".com");
    assert_eq!(in_field(&h, cx, &field).0, format!("{typed}.com"));
    // A press elsewhere ends it, as ever.
    click(&h, cx, one, "first");
    assert!(!typing(&h, cx, two));
}

/// Makes the window `width` by `height`, and says where that leaves the engine popover: inside of it,
/// whatever its size.
fn popover_in(h: &Harness, cx: &mut TestAppContext, width: f32, height: f32) -> Bounds<Pixels> {
    cx.simulate_window_resize(h.window, size(px(width), px(height)));
    cx.run_until_parked();
    assert!(popover(h, cx), "{width} by {height}");
    h.frame(cx, |w, _| {
        let found = w.find("engine-info");
        let (at, window) = (
            found.bounds(),
            Bounds::new(Point::default(), w.bounds().size),
        );
        assert!(found.visible() && at == at.intersect(&window), "{at:?}");
        at
    })
}

#[gpui_kit::test]
async fn the_engine_popover_is_below_the_header_of_its_square(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let near = |a: Pixels, b: Pixels| (a - b).abs() <= px(1.);
    let below = |h: &Harness, cx: &mut TestAppContext, tab: TabKey| {
        in_square(h, cx, tab, |s, cx| s.click("engine-badge", cx));
        assert_eq!(active(h, cx), tab);
        let at = popover_in(h, cx, 1000., 700.);
        let badge = in_square(h, cx, tab, |s, _| {
            let below = at.top() - s.find("page").bounds().top();
            assert!(below >= px(0.) && below < px(24.), "{at:?}");
            s.find("engine-badge").bounds()
        });
        assert!(badge.bottom() < at.top());
        let square = h.frame(cx, |w, _| w.find(("square", tab)).bounds());
        assert!(
            near(at.left(), square.left() + px(8.)),
            "{at:?} in {square:?}"
        );
        // The badge is behind it, as all else is.
        press_at(h, cx, badge.center());
        assert!(!popover(h, cx));
    };
    for tab in &tabs {
        below(&h, cx, *tab);
    }
    stage(&h, cx, StageMove::Solo(tabs[0]));
    below(&h, cx, tabs[0]);
}

#[gpui_kit::test]
async fn the_engine_popover_stays_in_the_window_however_small_that_is(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/draft", "/tall"]).await;
    // Beside the edge of the window it is wider than its square.
    let resize = StageMove::Resize {
        path: Vec::new(),
        ratio: 0.82,
    };
    stage(&h, cx, resize);
    toggle(&h, cx);
    let at = popover_in(&h, cx, 800., 700.);
    assert!(at.size.width > px(200.), "{at:?}");
    assert_eq!(at.right(), px(792.));
    popover_in(&h, cx, 1000., 90.);
    popover_in(&h, cx, 260., 200.);
    popover_in(&h, cx, 120., 60.);
    // What does not fit is reached with the wheel.
    popover_in(&h, cx, 260., 140.);
    let last =
        |h: &Harness, cx: &mut TestAppContext| h.frame(cx, |w, _| w.find("beside-local").visible());
    assert!(!last(&h, cx));
    h.frame(cx, |w, cx| {
        w.scroll(
            "engine-info",
            ScrollDelta::Pixels(point(px(0.), px(-900.))),
            cx,
        )
    });
    assert!(last(&h, cx));
    h.frame(cx, |w, cx| w.click("beside-local", cx));
    assert!(!popover(&h, cx));
}
