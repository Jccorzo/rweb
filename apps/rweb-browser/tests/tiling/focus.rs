//! Which square has the keyboard focus, and what has it there.

use super::*;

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
    let typing = |h: &Harness, cx: &mut TestAppContext, tab| {
        h.update(cx, |w, _| w.tabs().tab(tab).unwrap().typing().is_text())
    };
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
