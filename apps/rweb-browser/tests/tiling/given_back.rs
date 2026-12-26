//! What had the keyboard when an overlay of the browser's opened has it again once that is closed, and an
//! address is typed until the user is done with it.

use gpui_kit::{Action, point};
use rweb_browser::gpui::{ToggleEngineInfo, ToggleMenu, ToggleShortcuts};
use rweb_webview::scripted::Call;

use super::bar::{ANSWERS, pull};
use super::commands::{act, called, click_row, is_drawn, offered};
use super::gestures::{finds, in_overlay, press_at_once, typing};
use super::keyboard::ring;
use super::menu_keys::ring_now;
use super::web_views::{generation, html_squares, native};
use super::*;

/// What is looked for.
fn query(h: &Harness, cx: &mut TestAppContext) -> String {
    super::find::query(h, cx).expect("find is open")
}

/// Which of cut, copy, paste and select all are offered.
fn edits(h: &Harness, cx: &mut TestAppContext) -> [bool; 4] {
    let offered = offered(h, cx);
    ["Cut", "Copy", "Paste", "Select All"].map(|title| offered.iter().any(|c| c.title == title))
}

#[gpui_kit::test]
async fn find_has_the_keyboard_again_after_an_overlay(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let one = tabs[0];
    click(&h, cx, one, "draft");
    h.press(cx, "secondary-f", 1);
    h.types(cx, "ab");
    let overlays: [fn() -> Box<dyn Action>; 3] = [
        || Box::new(ToggleShortcuts),
        || Box::new(ToggleMenu),
        || Box::new(ToggleEngineInfo),
    ];
    for overlay in overlays {
        act(&h, cx, overlay());
        assert!(in_overlay(&h, cx));
        assert_eq!(edits(&h, cx), [true; 4], "in its field");
        h.press(cx, "escape", 1);
        h.types(cx, "c");
        assert_eq!(query(&h, cx), "abc");
        h.press(cx, "backspace", 1);
    }
    // One in the place of another, too; and what is chosen there is done in that field.
    cx.write_to_clipboard(ClipboardItem::new_string("d".into()));
    act(&h, cx, Box::new(ToggleMenu));
    act(&h, cx, Box::new(ToggleShortcuts));
    click_row(&h, cx, "Paste");
    assert_eq!(query(&h, cx), "abd");
    act(&h, cx, Box::new(ToggleShortcuts));
    h.press(cx, "secondary-v", 1);
    drawn(&h, cx);
    assert_eq!(query(&h, cx), "abdd");
    // Also with an address half typed in the square, which waits.
    h.press(cx, "secondary-l", 1);
    h.press(cx, "secondary-f", 1);
    act(&h, cx, Box::new(ToggleShortcuts));
    h.press(cx, "escape", 1);
    h.types(cx, "e");
    assert!(query(&h, cx).ends_with('e') && typing(&h, cx, one));
    // Once it is closed the page has the keyboard, under an overlay or not.
    press_at(&h, cx, Point::default());
    assert!(!typing(&h, cx, one));
    h.press(cx, "secondary-f", 1);
    act(&h, cx, Box::new(ToggleShortcuts));
    h.update(cx, |w, cx| w.close_find(cx));
    h.press(cx, "escape", 1);
    assert!(focused(&h, cx, one, "draft"));
    act(&h, cx, Box::new(ToggleShortcuts));
    h.press(cx, "escape", 1);
    assert!(focused(&h, cx, one, "draft"));
    assert_eq!(text(&h, cx, one, "held"), "first", "it heard nothing");
}

/// A key is for the page then, and for no field of it that the user left.
#[gpui_kit::test]
async fn nothing_has_the_keyboard_after_an_overlay_where_nothing_had_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/keys"]).await;
    let [other, page] = tabs[..] else { panic!() };
    let opens: [fn() -> Box<dyn Action>; 3] = [
        || Box::new(ToggleShortcuts),
        || Box::new(ToggleMenu),
        || Box::new(ToggleEngineInfo),
    ];
    for alone in [false, true] {
        if alone {
            stage(&h, cx, StageMove::Solo(page));
        }
        click(&h, cx, page, "words");
        // An address that is given up leaves the keys to the page.
        h.press(cx, "secondary-l", 1);
        h.press(cx, "escape", 1);
        for (n, open) in opens.iter().enumerate() {
            let told = text(&h, cx, page, "told");
            act(&h, cx, open());
            assert_eq!(edits(&h, cx), [false; 4], "{n}, alone: {alone}");
            if n == 1 {
                // One in the place of another.
                act(&h, cx, Box::new(ToggleShortcuts));
            }
            h.press(cx, "escape", 1);
            assert!(!in_overlay(&h, cx));
            assert!(!focused(&h, cx, page, "words"), "{n}, alone: {alone}");
            h.press(cx, "b", 1);
            h.until(cx, "its key", |w, _| {
                text_in(w, page, "told") == format!("{told}box ")
            })
            .await;
        }
        // Where its field was is known all the same.
        h.press(cx, "f6", 1);
        h.press(cx, "escape", 1);
        assert!(focused(&h, cx, page, "words"), "alone: {alone}");
    }
    // That holds for its square alone, and not for the one that is active by then.
    stage(&h, cx, StageMove::Spread);
    click(&h, cx, other, "field");
    stage(&h, cx, StageMove::Focus(page));
    h.press(cx, "secondary-l", 1);
    h.press(cx, "escape", 1);
    act(&h, cx, Box::new(ToggleShortcuts));
    stage(&h, cx, StageMove::Focus(other));
    h.press(cx, "escape", 1);
    assert!(focused(&h, cx, other, "field"));
    // A field has it again that would have had it with the next frame, or once its square landed.
    click(&h, cx, page, "words");
    stage(&h, cx, StageMove::Focus(other));
    h.press(cx, "secondary-l", 1);
    h.press(cx, "escape", 1);
    let done = cx.update_window(h.window, |_, w, cx| {
        w.dispatch_action((called("Next Square").action)(), cx);
        w.dispatch_action(Box::new(ToggleShortcuts), cx);
    });
    done.expect("the window is open");
    assert!(in_overlay(&h, cx));
    h.press(cx, "escape", 1);
    assert!(focused(&h, cx, page, "words"));
    stage(&h, cx, StageMove::DockToBar(page));
    begin(&h, cx, pull(page));
    turn(&h, cx, 100);
    act(&h, cx, Box::new(ToggleShortcuts));
    assert!(is_moving(&h, cx) && in_overlay(&h, cx));
    rest(&h, cx);
    h.press(cx, "escape", 1);
    assert!(focused(&h, cx, page, "words"));
}

#[gpui_kit::test]
async fn an_answer_has_the_keyboard_again_after_an_overlay(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    fixture::serve(&server, "/draft", "/draft", clipboard);
    go(&h, cx, "/draft");
    h.ready(cx).await;
    let page = active(&h, cx);
    click(&h, cx, page, "draft");
    act(&h, cx, (called("Go to the Permission Prompt").action)());
    h.press(cx, "tab", 1);
    let has_it = |h: &Harness, cx: &mut TestAppContext| {
        in_square(h, cx, page, |s, _| {
            ANSWERS.map(|id| s.try_find(id).is_some_and(|e| e.focused() == Some(true)))
        })
    };
    let second = [false, true, false];
    assert_eq!(has_it(&h, cx), second);
    for _ in 0..2 {
        act(&h, cx, Box::new(ToggleShortcuts));
        assert!(in_overlay(&h, cx));
        assert_eq!(edits(&h, cx), [false; 4], "it is no field");
        h.press(cx, "escape", 1);
        assert_eq!(has_it(&h, cx), second);
    }
    // One in the place of another.
    act(&h, cx, Box::new(ToggleMenu));
    act(&h, cx, Box::new(ToggleShortcuts));
    act(&h, cx, Box::new(ToggleMenu));
    h.press(cx, "escape", 1);
    assert_eq!(has_it(&h, cx), second);
    // Another question comes meanwhile: a key meant for the one before is not for it.
    act(&h, cx, Box::new(ToggleShortcuts));
    fixture::serve_page(&server, "/tall", "/tall", clipboard);
    go(&h, cx, "/tall");
    h.ready(cx).await;
    assert!(is_drawn(&h, cx, "prompt"));
    h.press(cx, "escape", 1);
    assert_eq!(has_it(&h, cx), [false; 3]);
    h.press(cx, "enter", 1);
    assert!(is_drawn(&h, cx, "prompt"));
}

/// What takes a permission back, or a notice away, goes with the press of it.
#[gpui_kit::test]
async fn the_page_has_the_keyboard_after_a_button_that_goes_with_its_press(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    fixture::serve(&server, "/draft", "/draft", clipboard);
    go(&h, cx, "/draft");
    h.ready(cx).await;
    let page = active(&h, cx);
    click(&h, cx, page, "draft");
    let field = field_with_focus(&h, cx);
    act(&h, cx, (called("Go to the Permission Prompt").action)());
    h.press(cx, "tab", 1);
    h.read_prompts(cx);
    h.press(cx, "enter", 1);
    for id in ["pill-0", "notice-dismiss"] {
        h.update(cx, |w, cx| {
            w.active_mut().set_notice("The site was updated.".into());
            cx.notify();
        });
        // Not through the page.
        h.press(cx, "f6", 1);
        for _ in 0..10 {
            if ring(&h, cx) == id {
                break;
            }
            h.press(cx, "tab", 1);
        }
        assert_eq!(ring(&h, cx), id);
        h.press(cx, "enter", 1);
        assert!(!is_drawn(&h, cx, id));
        assert_eq!(field_with_focus(&h, cx), field, "{id}");
    }
    // The pointer leaves the keyboard where it is.
    h.update(cx, |w, cx| {
        w.active_mut().set_notice("The site was updated.".into());
        cx.notify();
    });
    h.press(cx, "f6", 1);
    let at = in_square(&h, cx, page, |s, _| s.find("notice-dismiss").bounds());
    press_at(&h, cx, at.center());
    assert!(!is_drawn(&h, cx, "notice-dismiss"));
    assert_eq!(ring_now(&h, cx), "url");
    // But where that is on the button itself it goes with it, however it was pressed.
    h.update(cx, |w, cx| {
        w.active_mut().set_notice("The site was updated.".into());
        cx.notify();
    });
    for _ in 0..10 {
        if ring(&h, cx) == "notice-dismiss" {
            break;
        }
        h.press(cx, "tab", 1);
    }
    assert_eq!(ring(&h, cx), "notice-dismiss");
    let at = in_square(&h, cx, page, |s, _| s.find("notice-dismiss").bounds());
    press_at(&h, cx, at.center());
    assert!(!is_drawn(&h, cx, "notice-dismiss"));
    assert_eq!(field_with_focus(&h, cx), field);
}

/// And so has the web view of an HTML page.
#[gpui_kit::test]
async fn a_web_view_has_the_keyboard_after_a_notice_is_taken_away(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let (_, view) = &views[1];
    for key in ["enter", "space"] {
        h.update(cx, |w, cx| {
            w.active_mut().set_notice("It did not open.".into());
            cx.notify();
        });
        h.press(cx, "f6", 1);
        while ring(&h, cx) != "notice-dismiss" {
            h.press(cx, "tab", 1);
        }
        view.take_calls();
        h.press(cx, key, 1);
        assert!(!is_drawn(&h, cx, "notice-dismiss"));
        assert!(view.take_calls().contains(&Call::Focus), "{key}");
    }
    // An address that is half typed has it before that.
    h.update(cx, |w, cx| {
        w.active_mut().set_notice("It did not open.".into());
        cx.notify();
    });
    h.press(cx, "secondary-l", 1);
    h.types(cx, "x");
    while ring(&h, cx) != "notice-dismiss" {
        h.press(cx, "tab", 1);
    }
    let typed = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, _| w.active().typing().text().map(str::to_owned))
    };
    if typed(&h, cx).is_some() {
        view.take_calls();
        h.press(cx, "enter", 1);
        assert!(!view.take_calls().contains(&Call::Focus));
        assert_eq!(ring(&h, cx), "url-field");
        assert_eq!(typed(&h, cx).as_deref(), Some("x"));
    }
}

/// Its page is an HTML one, and the overlay takes the keyboard from its web view.
#[gpui_kit::test]
async fn a_web_view_has_the_keyboard_again_after_an_overlay(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let native = native(&h, cx);
    let [(_, first), (two, second)] = &views;
    let of_second = generation(&h, cx, *two);
    let button = h.frame(cx, |w, _| w.find("menu-button").bounds()).center();
    // In the corner, where neither of them reaches.
    let beside = h.frame(cx, |w, _| w.find("stage").bounds()).bottom_left();
    let beside = beside + point(px(2.), px(-2.));
    /// What was asked of a web view: whether to have the keyboard, and only once it showed.
    fn is_focused(view: &rweb_webview::scripted::ScriptedSurface) -> bool {
        let calls = view.take_calls();
        let at = calls.iter().position(|c| *c == Call::Focus);
        let shown = calls.iter().rposition(|c| *c == Call::SetVisible(true));
        assert!(at.is_none() || shown < at, "{calls:?}");
        at.is_some()
    }
    type Step = Box<dyn Fn(&Harness, &mut TestAppContext)>;
    let key = |key: &'static str| -> Step { Box::new(move |h, cx| h.press(cx, key, 1)) };
    let pressed = |at| -> Step { Box::new(move |h, cx| press_at(h, cx, at)) };
    let does = |title: &'static str| -> Step {
        Box::new(move |h, cx| act(h, cx, (called(title).action)()))
    };
    let opens = [
        ("its key", key("secondary-?")),
        ("the badge's command", does("About This Page")),
        ("the button", pressed(button)),
    ];
    let closes = [
        ("escape", key("escape"), true),
        ("a click beside it", pressed(beside), true),
        ("a command that leaves the focus", key("f12"), true),
        ("the address", key("secondary-l"), false),
        ("find", key("secondary-f"), false),
        ("another square", key("secondary-alt-left"), false),
    ];
    for (how, open) in &opens {
        for (what, close, again) in &closes {
            let case = format!("{how}, {what}");
            stage(&h, cx, StageMove::Focus(*two));
            native.generation.set(of_second);
            is_focused(second);
            open(&h, cx);
            assert!(
                in_overlay(&h, cx) && native.generation.get().is_none(),
                "{case}"
            );
            assert_eq!(
                edits(&h, cx),
                [true; 4],
                "{case}: nobody knows what is in it"
            );
            assert!(!is_focused(second), "{case}");
            close(&h, cx);
            assert!(!in_overlay(&h, cx), "{case}");
            assert_eq!(is_focused(second), *again, "{case}");
            assert!(!is_focused(first), "{case}");
            // Once, and not after the next overlay when a press took the keyboard from it before.
            stage(&h, cx, StageMove::Focus(*two));
            h.press(cx, "escape", 2);
            native.generation.set(of_second);
            press_at(&h, cx, button - point(px(60.), px(0.)));
            h.press(cx, "secondary-?", 2);
            assert!(!is_focused(second), "{case}");
        }
    }
}

/// The user went from the address to the page with the pointer, which the window is not told of.
#[gpui_kit::test]
async fn a_web_view_has_the_keyboard_again_and_not_the_address_half_typed(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let native = native(&h, cx);
    let (two, second) = &views[1];
    h.press(cx, "secondary-l", 1);
    h.types(cx, "x");
    native.generation.set(generation(&h, cx, *two));
    h.press(cx, "secondary-?", 1);
    assert!(in_overlay(&h, cx) && typing(&h, cx, *two));
    second.take_calls();
    h.press(cx, "escape", 1);
    assert!(second.take_calls().contains(&Call::Focus));
    // Nothing of the window's has it.
    assert_eq!(ring(&h, cx), format!("square-{two}"));
}

/// The edit commands are done by the platform, once the web view has the keyboard again.
#[gpui_kit::test]
async fn a_row_edits_in_the_web_view_that_had_the_keyboard(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let native = native(&h, cx);
    let [_, (two, second)] = &views;
    let of_second = generation(&h, cx, *two);
    for (n, title) in ["Cut", "Copy", "Paste", "Select All"]
        .into_iter()
        .enumerate()
    {
        native.generation.set(of_second);
        act(&h, cx, Box::new(ToggleShortcuts));
        second.take_calls();
        // By its row, or its key.
        match n % 2 {
            0 => click_row(&h, cx, title),
            _ => h.press(cx, called(title).keys[0], 1),
        }
        cx.run_until_parked();
        assert!(!in_overlay(&h, cx));
        assert!(second.take_calls().contains(&Call::Focus), "{title}");
        assert_eq!(native.edits.take(), [title]);
    }
    // Only for the one that had it: here the window did.
    native.generation.set(None);
    act(&h, cx, Box::new(ToggleMenu));
    assert_eq!(edits(&h, cx), [false; 4]);
    h.press(cx, "secondary-v", 1);
    cx.run_until_parked();
    assert!(native.edits.borrow().is_empty() && in_overlay(&h, cx));
}

/// Types an address in the square of `tab`, which is the active one.
fn types_an_address(h: &Harness, cx: &mut TestAppContext, tab: TabKey) {
    stage(h, cx, StageMove::Focus(tab));
    h.press(cx, "escape", 3);
    h.press(cx, "secondary-l", 1);
    h.types(cx, "example");
    assert!(typing(h, cx, tab));
}

#[gpui_kit::test]
async fn an_address_is_typed_on_wherever_a_key_or_a_command_went_meanwhile(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let two = tabs[1];
    let sheet: fn(&Harness, &mut TestAppContext) = |h, cx| h.press(cx, "secondary-?", 1);
    type Step = fn(&Harness, &mut TestAppContext);
    let ways: [(&str, Step, Step); 8] = [
        (
            "an arrow",
            |h, cx| h.press(cx, "secondary-alt-left", 1),
            |h, cx| h.press(cx, "secondary-alt-right", 1),
        ),
        (
            "an item of the application's menus",
            |h, cx| act(h, cx, (called("Next Square").action)()),
            |h, cx| act(h, cx, (called("Next Square").action)()),
        ),
        (
            "a row of the sheet",
            |h, cx| {
                act(h, cx, Box::new(ToggleShortcuts));
                click_row(h, cx, "Next Square");
            },
            |h, cx| h.press(cx, "ctrl-tab", 1),
        ),
        (
            "a desk",
            |h, cx| h.press(cx, "secondary-2", 1),
            |h, cx| h.press(cx, "secondary-1", 1),
        ),
        (
            "the bar",
            |h, cx| h.press(cx, "secondary-d", 1),
            |h, cx| h.press(cx, "secondary-d", 1),
        ),
        (
            "find",
            |h, cx| h.press(cx, "secondary-f", 1),
            |h, cx| h.press(cx, "escape", 1),
        ),
        (
            "devtools",
            |h, cx| h.press(cx, "f12", 1),
            |h, cx| h.press(cx, "f12", 1),
        ),
        ("the sheet", sheet, sheet),
    ];
    for (what, there, back) in ways {
        types_an_address(&h, cx, two);
        let field = field_with_focus(&h, cx);
        there(&h, cx);
        assert!(typing(&h, cx, two), "{what}");
        back(&h, cx);
        rest(&h, cx);
        assert_eq!(active(&h, cx), two, "{what}");
        assert_eq!(field_with_focus(&h, cx), field, "{what}");
        h.types(cx, "!");
        let typed = in_field(&h, cx, &field).0;
        assert!(typed.ends_with("example!"), "{what}: {typed}");
    }
    // Tab goes on over the buttons beside it into the page: there the user does something else.
    types_an_address(&h, cx, two);
    h.press(cx, "tab", 4);
    assert!(typing(&h, cx, two));
    h.press(cx, "tab", 1);
    assert!(focused(&h, cx, two, "first") && !typing(&h, cx, two));
}

#[gpui_kit::test]
async fn a_button_that_opens_an_overlay_leaves_what_is_typed(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    let menu = h.frame(cx, |w, _| w.find("menu-button").bounds()).center();
    let badge = |h: &Harness, cx: &mut TestAppContext, tab| {
        in_square(h, cx, tab, |s, _| s.find("engine-badge").bounds()).center()
    };
    cx.write_to_clipboard(ClipboardItem::new_string(".com".into()));
    for (what, of) in [
        ("the menu", None),
        ("its badge", Some(two)),
        ("another", Some(one)),
    ] {
        // With a frame between the press and the release, and with none.
        for slow in [true, false] {
            let case = format!("{what}, slow: {slow}");
            types_an_address(&h, cx, two);
            let field = field_with_focus(&h, cx);
            let at = match of {
                Some(tab) => badge(&h, cx, tab),
                None => menu,
            };
            mouse(&h, cx, at, MouseButton::Left, true);
            if slow {
                drawn(&h, cx);
            }
            mouse(&h, cx, at, MouseButton::Left, false);
            assert!(in_overlay(&h, cx) && typing(&h, cx, two), "{case}");
            assert_eq!(active(&h, cx), of.unwrap_or(two), "{case}");
            if of != Some(one) {
                assert_eq!(edits(&h, cx), [true; 4], "{case}");
            }
            if of.is_none() {
                click_row(&h, cx, "Keyboard Shortcuts");
                click_row(&h, cx, "Paste");
                assert!(
                    in_field(&h, cx, &field).0.ends_with("example.com"),
                    "{case}"
                );
            }
            h.press(cx, "escape", 1);
        }
    }
}

#[gpui_kit::test]
async fn a_press_beside_an_address_ends_the_typing(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    h.toggle_devtools(cx);
    let near = point(px(4.), px(4.));
    let (bar, gutter, stage_at, drawer) = h.frame(cx, |w, _| {
        let new_tab = w.find("new-tab").bounds().center();
        (
            new_tab + point(px(60.), px(0.)),
            w.find(("gutter", 0_usize)).bounds().center(),
            w.find("stage").bounds().origin + near,
            w.find("devtools").bounds().center(),
        )
    });
    let in_page = |h: &Harness, cx: &mut TestAppContext, tab, id| place(h, cx, tab, id).center();
    let lock = in_square(&h, cx, one, |s, _| s.find("lock").bounds()).center();
    let page = in_square(&h, cx, two, |s, _| s.find("page").bounds());
    let ground = page.bottom_right() - point(px(20.), px(20.));
    let places = [
        ("a field of its page", in_page(&h, cx, two, "field")),
        ("the ground of its page", ground),
        ("the other page", in_page(&h, cx, one, "draft")),
        ("a button of the other header", lock),
        ("the bar", bar),
        ("a gutter", gutter),
        ("the ground", stage_at),
        ("the drawer", drawer),
    ];
    for (what, at) in places {
        for button in [MouseButton::Left, MouseButton::Right] {
            // Typed in, or left by a key before.
            for left in [false, true] {
                types_an_address(&h, cx, two);
                if left {
                    h.press(cx, "secondary-alt-left", 1);
                    assert!(typing(&h, cx, two));
                }
                mouse(&h, cx, at, button, true);
                assert!(!typing(&h, cx, two), "{what}, {button:?}, left: {left}");
                mouse(&h, cx, at, button, false);
                h.press(cx, "escape", 2);
                // The keys go to what is drawn.
                press_at_once(&h, cx, "secondary-f");
                assert!(finds(&h, cx), "{what}");
            }
        }
    }
    // One in its field does not, wherever the field is.
    for tab in [one, two] {
        types_an_address(&h, cx, tab);
        let field = in_square(&h, cx, tab, |s, _| s.find("url-editing").bounds());
        for button in [MouseButton::Left, MouseButton::Right] {
            mouse(&h, cx, field.center(), button, true);
            mouse(&h, cx, field.center(), button, false);
            drawn(&h, cx);
            assert!(typing(&h, cx, tab), "{button:?}");
        }
        h.press(cx, "escape", 2);
        assert!(!typing(&h, cx, tab));
    }
    // An address that was refused is still typed, to be put right, and a press beside it ends that too.
    types_an_address(&h, cx, two);
    h.types(cx, &format!("{}.test/", "x".repeat(300)));
    h.press(cx, "enter", 1);
    assert!(typing(&h, cx, two));
    click(&h, cx, two, "field");
    assert!(!typing(&h, cx, two));
    // One of another desk is not what the user presses beside.
    types_an_address(&h, cx, two);
    h.press(cx, "secondary-2", 1);
    press_at(&h, cx, bar);
    assert!(typing(&h, cx, two));
}

/// The line below the header goes with the typing, and the page moves up. A press on something in the page
/// ends the typing at once, but the page stays where it is until the button is let go: that is a click on it.
#[gpui_kit::test]
async fn a_press_in_a_page_is_a_click_while_an_address_is_typed(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall"]).await;
    let tab = tabs[0];
    let rests = place(&h, cx, tab, "first").origin;
    for refused in [false, true] {
        h.press(cx, "secondary-l", 1);
        if refused {
            h.types(cx, "http://example.com/news");
            h.press(cx, "enter", 1);
        }
        let first = place(&h, cx, tab, "first");
        assert!(first.top() > rests.y, "the line is there");
        let before = text(&h, cx, tab, "n");
        mouse(&h, cx, first.center(), MouseButton::Left, true);
        drawn(&h, cx);
        assert!(!typing(&h, cx, tab));
        assert_eq!(place(&h, cx, tab, "first"), first);
        mouse(&h, cx, first.center(), MouseButton::Left, false);
        h.until(cx, "the click", |w, _| text_in(w, tab, "n") != before)
            .await;
        assert_eq!(place(&h, cx, tab, "first").origin, rests);
    }
}

/// What the user types of an address is theirs until they go somewhere: a load that is sent on to another
/// place, or a page that goes by itself, does not take it, nor the keys that come after.
#[gpui_kit::test]
async fn an_address_is_typed_on_while_the_load_goes_elsewhere(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let tab = tabs[0];
    let to = "http://localhost:4000/o";
    let moved = scripted::Answer::full(302, "text/plain", b"").header("location", to);
    server.answer("/moved", moved);
    server.answer_url(to, scripted::Answer::frames(&doc_bytes("/o", "O")));
    go(&h, cx, "/moved");
    let view = h.view.clone();
    cx.update_window(h.window, |_, w, cx| {
        view.update(cx, |browser, cx| browser.focus_url(w, cx));
    })
    .unwrap();
    h.ready(cx).await;
    drawn(&h, cx);
    assert_eq!(h.document_title(cx), "O");
    assert!(typing(&h, cx, tab));
    h.press(cx, "secondary-a", 1);
    h.types(cx, "shop");
    let text = h.update(cx, |w, _| w.active().typing().text().map(str::to_owned));
    assert_eq!(text.as_deref(), Some("shop"));
    // Their own way ends it.
    h.press(cx, "secondary-r", 1);
    assert!(!typing(&h, cx, tab));
}
