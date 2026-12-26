//! Which square has the keyboard focus, and what has it there.

use gpui_kit::{Keystroke, ScrollDelta, point};

use super::*;

/// Shows the only square, or one that is in the bar, again as the user pulls it back.
fn pull(h: &Harness, cx: &mut TestAppContext, tab: TabKey) {
    let back = StageMove::PullToStage {
        tab,
        drop: None,
        ratio: None,
    };
    stage(h, cx, back);
}

/// Whether the address of `tab` is being typed.
fn typing(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> bool {
    h.update(cx, |w, _| w.tabs().tab(tab).unwrap().typing().is_text())
}

/// How far the page of `tab` is scrolled, in pixels.
pub(super) fn down(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> i64 {
    let anchor = h.update(cx, |w, _| w.page_scroll_of(tab));
    anchor.expect("a page shows").offset.floor_px()
}

/// Turns the wheel over the page of `tab`.
pub(super) fn read_on(h: &Harness, cx: &mut TestAppContext, tab: TabKey, by: f32) {
    in_square(h, cx, tab, |s, cx| {
        s.scroll("page", ScrollDelta::Pixels(point(px(0.), px(-by))), cx)
    });
    drawn(h, cx);
}

#[gpui_kit::test]
async fn what_had_the_focus_in_a_square_has_it_again_when_the_square_is_back(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let [one, two] = tabs[..] else { panic!() };
    for id in ["first", "field"] {
        click(&h, cx, one, id);
        assert!(focused(&h, cx, one, id));
        // Another square, the bar, another desk: a shortcut works while it is away.
        stage(&h, cx, StageMove::Focus(two));
        assert!(!focused(&h, cx, one, id));
        stage(&h, cx, StageMove::Focus(one));
        assert!(focused(&h, cx, one, id), "{id}");
        stage(&h, cx, StageMove::DockToBar(one));
        h.press(cx, "secondary-l", 1);
        assert!(h.update(cx, |w, _| w.active().typing().is_text()));
        h.press(cx, "escape", 1);
        stage(
            &h,
            cx,
            StageMove::PullToStage {
                tab: one,
                drop: None,
                ratio: None,
            },
        );
        assert!(focused(&h, cx, one, id), "{id}");
        stage(&h, cx, StageMove::AddDesk);
        h.press(cx, "secondary-l", 1);
        assert!(h.update(cx, |w, _| w.active().typing().is_text()));
        stage(&h, cx, StageMove::SwitchDesk(0));
        assert!(focused(&h, cx, one, id), "{id}");
    }
}

#[gpui_kit::test]
async fn an_address_being_typed_is_kept_when_its_square_is_docked(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let [one, two] = tabs[..] else { panic!() };
    h.press(cx, "secondary-l", 1);
    h.types(cx, "example");
    let field = field_with_focus(&h, cx);
    let typed = in_field(&h, cx, &field).0;
    assert!(typed.ends_with("example"), "{typed}");
    dock_and_pull(&h, cx, two, one);
    assert!(typing(&h, cx, two) && !typing(&h, cx, one));
    assert_eq!(field_with_focus(&h, cx), field);
    h.types(cx, ".com");
    assert_eq!(in_field(&h, cx, &field).0, format!("{typed}.com"));
    // Pressing another square leaves the field, as pressing the page beside it does.
    click(&h, cx, one, "first");
    assert!(!typing(&h, cx, two));
}

#[gpui_kit::test]
async fn a_dialog_stays_in_its_square_and_waits_for_the_focus(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/layers", "/draft"]).await;
    let [one, two] = tabs[..] else { panic!() };
    click(&h, cx, two, "draft");
    h.press(cx, "end", 1);
    // It opens while the user is in the other square.
    h.update(cx, |w, cx| {
        w.apply_stage(StageMove::Focus(one), cx).unwrap();
        w.click_active_page("ask", cx);
        w.apply_stage(StageMove::Focus(two), cx).unwrap();
    });
    assert!(draws(&h, cx, one, "sheet"));
    let (dialog, page) = (
        place(&h, cx, one, "sheet"),
        in_square(&h, cx, one, |s, _| s.find("page").bounds()),
    );
    assert!(dialog.left() >= page.left() && dialog.right() <= page.right());
    assert!(dialog.top() >= page.top() && dialog.bottom() <= page.bottom());
    assert!(focused(&h, cx, two, "draft"));
    h.types(cx, "!");
    h.until(cx, "it is held", |w, _| text_in(w, two, "held") == "first!")
        .await;
    h.press(cx, "escape", 1);
    assert!(draws(&h, cx, one, "sheet"), "the key is the other page's");
    // It gets the focus with its square.
    stage(&h, cx, StageMove::Focus(one));
    assert!(focused(&h, cx, one, "name"));
    h.press(cx, "escape", 1);
    assert!(!draws(&h, cx, one, "sheet"));
}

#[gpui_kit::test]
async fn the_square_with_the_focus_is_the_active_one(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    click(&h, cx, one, "draft");
    assert_eq!(active(&h, cx), one);
    // Tab goes from the last control of its page to the first one of the next.
    let mut presses = 0;
    while active(&h, cx) == one {
        assert!(!focused(&h, cx, two, "first"));
        h.press(cx, "tab", 1);
        presses += 1;
        assert!(presses < 6, "it never left the page");
    }
    assert!(presses > 1);
    assert_eq!(active(&h, cx), two);
    assert!(focused(&h, cx, two, "first"));
    h.press(cx, "shift-tab", 1);
    assert_eq!(active(&h, cx), one);
    // And a square made active has the focus.
    stage(&h, cx, StageMove::Focus(two));
    assert!(focused(&h, cx, two, "first"));
    h.press(cx, "enter", 1);
    h.until(cx, "the count", |w, _| text_in(w, two, "n") == "1")
        .await;
}

#[gpui_kit::test]
async fn tab_goes_into_the_active_square_when_nothing_has_the_focus(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall", "/draft"]).await;
    let two = tabs[1];
    stage(&h, cx, StageMove::Focus(two));
    // After a press on the ground of its page.
    let ground = place(&h, cx, two, "n").center();
    press_at(&h, cx, ground);
    h.press(cx, "tab", 1);
    assert!(focused(&h, cx, two, "first"));
    // After its address was left.
    h.press(cx, "secondary-l", 1);
    h.press(cx, "escape", 1);
    assert!(!focused(&h, cx, two, "first"));
    h.press(cx, "tab", 1);
    assert!(focused(&h, cx, two, "first"));
    // After what had it went with its page.
    fixture::serve_page(&server, "/links", "/links", CapabilityMask::EMPTY);
    go(&h, cx, "/links");
    h.ready(cx).await;
    drawn(&h, cx);
    h.press(cx, "tab", 1);
    assert_eq!(active(&h, cx), two);
    assert!(focused(&h, cx, two, "box"));
}

/// The component library draws the menu of a text field where the platform has none of its own.
#[cfg(target_os = "linux")]
#[gpui_kit::test]
async fn the_menu_of_a_text_field_keeps_its_keys(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/layers", "/draft"]).await;
    let [one, two] = tabs[..] else { panic!() };
    // In a dialog, whose page has the arrows, Tab and escape first.
    click(&h, cx, one, "ask");
    assert!(focused(&h, cx, one, "name"));
    h.types(cx, "abc");
    let field = field_with_focus(&h, cx);
    let open = |h: &Harness, cx: &mut TestAppContext| {
        let at = place(h, cx, one, "name").center();
        mouse(h, cx, at, MouseButton::Right, true);
        mouse(h, cx, at, MouseButton::Right, false);
        drawn(h, cx);
        h.frame(cx, |w, _| w.try_find("popup-menu").is_some())
    };
    let menu = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.frame(cx, |w, _| w.try_find("popup-menu").is_some())
    };
    assert!(open(&h, cx));
    h.press(cx, "down", 1);
    assert!(menu(&h, cx));
    h.press(cx, "escape", 1);
    assert!(!menu(&h, cx) && draws(&h, cx, one, "sheet"));
    assert_eq!(
        field_with_focus(&h, cx),
        field,
        "the field has the focus again"
    );
    // The first of it that can be chosen pastes, and the one before that, the last, selects all.
    assert!(open(&h, cx));
    h.press(cx, "down", 1);
    h.press(cx, "up", 1);
    h.press(cx, "enter", 1);
    assert!(!menu(&h, cx));
    h.types(cx, "x");
    assert_eq!(in_field(&h, cx, &field).0, "x");
    // A square that is made active meanwhile waits for it.
    assert!(open(&h, cx));
    stage(&h, cx, StageMove::Focus(two));
    assert!(menu(&h, cx));
    h.press(cx, "escape", 1);
    assert!(!menu(&h, cx));
    h.press(cx, "tab", 1);
    assert!(focused(&h, cx, two, "draft"));
}

#[gpui_kit::test]
async fn a_page_stays_where_it_was_read_when_the_focus_comes_back_to_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall"]).await;
    let one = tabs[0];
    // A field at the top, and on with the wheel. What is done next is done with a key.
    click(&h, cx, one, "field");
    read_on(&h, cx, one, 900.);
    h.press(cx, "secondary-l", 1);
    h.press(cx, "escape", 1);
    h.new_tab(cx);
    assert_ne!(active(&h, cx), one);
    h.press(cx, "secondary-w", 1);
    assert_eq!((active(&h, cx), down(&h, cx, one)), (one, 900));
    assert!(focused(&h, cx, one, "field"));
    // And with a press that is drawn before it is let go.
    let plus = h.frame(cx, |w, _| w.find("new-tab").bounds()).center();
    press_at(&h, cx, plus);
    leave_composer(&h, cx);
    assert_eq!((active(&h, cx), down(&h, cx, one)), (one, 900));

    // From another square, and typing brings the field into view again.
    fixture::serve_page(&server, "/draft", "/draft", CapabilityMask::EMPTY);
    let two = beside(&h, cx, "/draft").await;
    h.press(cx, "tab", 1);
    stage(&h, cx, StageMove::Focus(one));
    assert_eq!(down(&h, cx, one), 900);
    stage(&h, cx, StageMove::Focus(two));
    h.press(cx, "tab", 1);
    stage(&h, cx, StageMove::Focus(one));
    assert!(focused(&h, cx, one, "field"));
    h.types(cx, "a");
    drawn(&h, cx);
    assert!(down(&h, cx, one) < 100, "{}", down(&h, cx, one));
    // As does the user's going there.
    read_on(&h, cx, one, 900.);
    h.press(cx, "shift-tab", 1);
    assert!(down(&h, cx, one) < 100, "{}", down(&h, cx, one));
}

#[gpui_kit::test]
async fn no_tooltip_shows_where_the_focus_came_back(cx: &mut TestAppContext) {
    let paths = ["/orders/1/shipping"; 2];
    let (h, tabs, _server) = example_squares(cx, &paths).await;
    let [one, two] = tabs[..] else { panic!() };
    stage(&h, cx, StageMove::Focus(one));
    let mut presses = 0;
    while !focused(&h, cx, one, "follow") {
        h.press(cx, "tab", 1);
        presses += 1;
        assert!(presses < 20, "it is reached");
    }
    assert!(draws(&h, cx, one, "rweb-tooltip"), "the user went there");
    stage(&h, cx, StageMove::Focus(two));
    stage(&h, cx, StageMove::Focus(one));
    assert!(focused(&h, cx, one, "follow"));
    assert!(!draws(&h, cx, one, "rweb-tooltip"));
}

#[gpui_kit::test]
async fn the_only_square_has_its_focus_again_when_it_is_back_from_the_bar(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let one = tabs[0];
    click(&h, cx, one, "draft");
    h.press(cx, "end", 1);
    for back in [None, Some(StageMove::Spread), Some(StageMove::Solo(one))] {
        stage(&h, cx, StageMove::DockToBar(one));
        assert_eq!(active(&h, cx), one, "the first of the bar");
        match back {
            None => pull(&h, cx, one),
            Some(back) => stage(&h, cx, back),
        }
        assert!(focused(&h, cx, one, "draft"));
        h.types(cx, "!");
    }
    h.until(cx, "it is held", |w, _| {
        text_in(w, one, "held") == "first!!!"
    })
    .await;
    // An address that is being typed goes on.
    h.press(cx, "secondary-l", 1);
    h.types(cx, "example");
    stage(&h, cx, StageMove::DockToBar(one));
    pull(&h, cx, one);
    assert!(typing(&h, cx, one));
    let field = field_with_focus(&h, cx);
    h.types(cx, ".com");
    assert!(in_field(&h, cx, &field).0.ends_with("example.com"));
    // While the stage is empty the window has the keys.
    stage(&h, cx, StageMove::DockToBar(one));
    h.press(cx, "secondary-t", 1);
    leave_composer(&h, cx);
    h.new_tab(cx);
    assert_ne!(active(&h, cx), one);
}

#[gpui_kit::test]
async fn no_key_of_an_empty_stage_does_anything_in_the_tab_in_the_bar(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall"]).await;
    let one = tabs[0];
    stage(&h, cx, StageMove::DockToBar(one));
    assert_eq!(active(&h, cx), one);
    for key in ["pagedown", "space", "down", "end"] {
        h.press(cx, key, 1);
        assert_eq!(down(&h, cx, one), 0, "{key}");
    }
    pull(&h, cx, one);
    h.press(cx, "down", 1);
    assert_eq!(down(&h, cx, one), 24);
    // Escape does not end the typing of its address, and nothing of its document is copied.
    h.press(cx, "secondary-l", 1);
    stage(&h, cx, StageMove::DockToBar(one));
    h.press(cx, "escape", 1);
    assert!(typing(&h, cx, one));
    pull(&h, cx, one);
    server.answer("/long", scripted::Answer::frames(&long_document("/long")));
    go(&h, cx, "/long");
    h.ready(cx).await;
    drawn(&h, cx);
    let view = h.update(cx, |w, _| w.document_view().cloned()).unwrap();
    view.update(cx, |d, cx| d.select_all(cx));
    cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
    stage(&h, cx, StageMove::DockToBar(one));
    h.press(cx, "secondary-c", 1);
    let copied = |cx: &mut TestAppContext| cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied(cx).as_deref(), Some("before"));
    pull(&h, cx, one);
    h.press(cx, "secondary-c", 1);
    assert!(copied(cx).unwrap().contains("number 299"));
}

#[gpui_kit::test]
async fn where_the_focus_was_in_a_square_is_known_though_the_browser_had_it_since(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    let there_and_back = |h: &Harness, cx: &mut TestAppContext| {
        stage(h, cx, StageMove::Focus(two));
        stage(h, cx, StageMove::Focus(one));
    };
    // The address was entered and left.
    click(&h, cx, one, "draft");
    h.press(cx, "secondary-l", 1);
    h.press(cx, "escape", 1);
    assert!(!focused(&h, cx, one, "draft"));
    there_and_back(&h, cx);
    assert!(focused(&h, cx, one, "draft"));
    // The bar was pressed, which takes the focus from nothing.
    let bar = h.frame(cx, |w, _| w.find("new-tab").bounds());
    let bar = bar.center() + point(px(200.), px(0.));
    press_at(&h, cx, bar);
    assert!(focused(&h, cx, one, "draft"));
    there_and_back(&h, cx);
    assert!(focused(&h, cx, one, "draft"));
    // But a press on the ground of the page leaves the field.
    let ground = place(&h, cx, one, "root").bottom_left() + point(px(20.), px(60.));
    press_at(&h, cx, ground);
    assert!(!focused(&h, cx, one, "draft"));
    there_and_back(&h, cx);
    assert!(!focused(&h, cx, one, "draft"));
    h.press(cx, "tab", 1);
    assert!(focused(&h, cx, one, "draft"));
}

#[gpui_kit::test]
async fn what_the_user_does_last_has_the_focus_not_what_waited_for_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/layers", "/draft"]).await;
    let [one, two] = tabs[..] else { panic!() };
    // A dialog that opened while the user is in the other square: its first field waits.
    let open = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, cx| {
            w.apply_stage(StageMove::Focus(one), cx).unwrap();
            w.click_active_page("ask", cx);
            w.apply_stage(StageMove::Focus(two), cx).unwrap();
        });
        assert!(draws(h, cx, one, "sheet"));
    };
    click(&h, cx, two, "draft");
    open(&h, cx);
    let more = place(&h, cx, one, "more").center();
    mouse(&h, cx, more, MouseButton::Left, true);
    assert!(focused(&h, cx, one, "more"), "it was pressed");
    // Let go somewhere else, it opens nothing.
    let title = place(&h, cx, one, "title").center();
    mouse(&h, cx, title, MouseButton::Left, false);
    h.press(cx, "escape", 1);
    assert!(!draws(&h, cx, one, "sheet"));
    // Tab goes on from one square to the other, and what waited there is no more.
    click(&h, cx, two, "draft");
    open(&h, cx);
    h.press(cx, "shift-tab", 1);
    assert_eq!(active(&h, cx), one);
    assert!(focused(&h, cx, one, "more"), "the last in the dialog");

    // The button of a menu that a press in the other square closed.
    let paths = ["/orders/1/shipping"; 2];
    let (h, tabs, _server) = example_squares(cx, &paths).await;
    let [one, two] = tabs[..] else { panic!() };
    click(&h, cx, one, "more");
    assert!(draws(&h, cx, one, "choices"));
    click(&h, cx, two, "follow");
    assert!(!draws(&h, cx, one, "choices"));
    click(&h, cx, one, "follow");
    assert!(focused(&h, cx, one, "follow") && !focused(&h, cx, one, "more"));
}

#[gpui_kit::test]
async fn the_engine_popover_of_a_square_has_the_keys_of_the_others_too(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/layers"; 2]).await;
    let [one, two] = tabs[..] else { panic!() };
    stage(&h, cx, StageMove::Focus(one));
    h.update(cx, |w, cx| w.toggle_engine_info(cx));
    let popover = |h: &Harness, cx: &mut TestAppContext| h.update(cx, |w, _| w.engine_info_open());
    // The other square is made the active one, and its page opens a dialog.
    stage(&h, cx, StageMove::Focus(two));
    h.update(cx, |w, cx| w.click_active_page("ask", cx));
    assert!(draws(&h, cx, two, "sheet"));
    assert!(popover(&h, cx), "it is open in its own square");
    assert!(!focused(&h, cx, two, "name"));
    h.press(cx, "escape", 1);
    assert!(draws(&h, cx, two, "sheet") && !popover(&h, cx));
    assert!(focused(&h, cx, two, "name"), "the dialog has them next");
    h.press(cx, "escape", 1);
    assert!(!draws(&h, cx, two, "sheet"));
    // It goes when its square leaves the screen.
    h.update(cx, |w, cx| w.toggle_engine_info(cx));
    assert!(popover(&h, cx));
    stage(&h, cx, StageMove::DockToBar(two));
    assert!(!popover(&h, cx));
}

#[gpui_kit::test]
async fn a_shortcut_works_right_after_what_had_the_focus_is_gone(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let one = tabs[0];
    click(&h, cx, one, "draft");
    // GPUI draws again before the first key after the mouse, and that alone would do.
    h.press(cx, "end", 1);
    assert!(focused(&h, cx, one, "draft"));
    // The page goes, and its field with it; the next one is not there yet.
    let (answer, _body) = scripted::Answer::fed();
    server.answer("/next", answer);
    go(&h, cx, "/next");
    // The frame that leaves it out is the last one before the key.
    let pressed = cx.update_window(h.window, |_, w, cx| {
        w.simulate_next_frame(cx);
        let key = Keystroke::parse_with_os("secondary-l", cx.platform_info().os);
        w.dispatch_keystroke(key.expect("a key"), cx);
    });
    pressed.expect("the window is open");
    assert!(typing(&h, cx, one));
}

#[gpui_kit::test]
async fn a_click_on_an_address_is_that_of_its_square(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    let url = in_square(&h, cx, one, |s, _| s.find("url").bounds()).center();
    click_while_active_goes_to(&h, cx, url, two);
    assert_eq!(active(&h, cx), one);
    assert!(typing(&h, cx, one) && !typing(&h, cx, two));
    h.types(cx, "x");
    assert!(typing(&h, cx, one), "and it has the focus");
}

#[gpui_kit::test]
async fn find_takes_what_was_composed_as_it_stands(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    click(&h, cx, tabs[0], "draft");
    let field = field_with_focus(&h, cx);
    h.press(cx, "end", 1);
    h.frame(cx, |w, cx| {
        TestInput::new(handler(&field), w).compose_text(None, "ab", Some(1..1), cx);
    });
    assert!(in_field(&h, cx, &field).1.is_some());
    h.press(cx, "secondary-f", 1);
    drawn(&h, cx);
    assert_eq!(in_field(&h, cx, &field).0, "firstab");
    assert_eq!(in_field(&h, cx, &field).1, None);
}

#[gpui_kit::test]
async fn a_key_sends_the_tooltips_of_every_square_away(cx: &mut TestAppContext) {
    use rweb_browser::tip::REST;
    let paths = ["/orders/1/shipping"; 2];
    let (h, tabs, _server) = example_squares(cx, &paths).await;
    let [one, two] = tabs[..] else { panic!() };
    in_square(&h, cx, one, |s, cx| s.within("page").hover("follow", cx));
    cx.executor().advance_clock(REST);
    cx.run_until_parked();
    assert_eq!(active(&h, cx), two);
    assert!(draws(&h, cx, one, "rweb-tooltip"));
    h.press(cx, "escape", 1);
    assert!(!draws(&h, cx, one, "rweb-tooltip"));
}
