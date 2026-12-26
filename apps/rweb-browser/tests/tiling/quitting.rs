//! How the browser quits: which ways ask first and when, what the question says, and what each answer
//! to it does.

use gpui_kit::test::TestQueryExt as _;
use gpui_kit::{Role, VisualTestContext, point};
use rweb_browser::cli::SmokeLoads;
use rweb_browser::gpui::{GoToPrompt, Look, Paste, Quit, ToggleMenu, ToggleShortcuts};

use super::bar::tab_on_to;
use super::commands::act;
use super::gestures::{finds, in_overlay, press_at_once};
use super::keeping::other_look;
use super::web_views::{generation, html_squares, native};
use super::*;

/// What is asked now, if anything.
pub(super) fn asked(h: &Harness, cx: &mut TestAppContext) -> Option<String> {
    drawn(h, cx);
    h.frame(cx, |w, _| {
        let says = w.try_find("quit")?.label().expect("a label").to_owned();
        Some(says)
    })
}

/// What it says becomes of the tabs, below what it asks.
pub(super) fn afterwards(h: &Harness, cx: &mut TestAppContext) -> Option<String> {
    drawn(h, cx);
    h.frame(cx, |w, _| {
        let says = w.try_find("quit")?.description()?.to_owned();
        Some(says)
    })
}

/// Whether the program was told to end.
fn quits(h: &Harness, cx: &mut TestAppContext) -> bool {
    h.update(cx, |w, _| w.is_quitting())
}

/// The frame around the window is told to close it: whether it does.
pub(super) fn close(h: &Harness, cx: &mut TestAppContext) -> bool {
    VisualTestContext::from_window(h.window, cx).simulate_close()
}

/// Whether element `id` has the focus.
fn has_focus(h: &Harness, cx: &mut TestAppContext, id: &'static str) -> bool {
    h.frame(cx, |w, _| w.find(id).focused() == Some(true))
}

/// Whether element `id` shows by its line that it has the focus.
fn is_marked(h: &Harness, cx: &mut TestAppContext, id: &'static str) -> bool {
    let at = at(h, cx, id);
    let lines = h.frame(cx, |w, _| boxes_at(w, at));
    lines.iter().any(|line| line.border_color.a > 0.99)
}

fn at(h: &Harness, cx: &mut TestAppContext, id: &'static str) -> Bounds<Pixels> {
    drawn(h, cx);
    h.frame(cx, |w, _| w.find(id).bounds())
}

/// A window in which each of `paths` is on its way in a tab of its own, one on each desk.
fn desks(cx: &mut TestAppContext, paths: &[&str]) -> Harness {
    let h = open(cx, Rc::new(scripted::Server::default()));
    for (i, path) in paths.iter().enumerate() {
        stage(&h, cx, StageMove::SwitchDesk(i));
        go(&h, cx, path);
        drawn(&h, cx);
    }
    h
}

/// The query in the find row.
fn query(h: &Harness, cx: &mut TestAppContext) -> String {
    super::find::query(h, cx).expect("find is open")
}

/// Presses `button` at `position` and lets it go, for the `click_count`th time one after another.
fn click_again(
    h: &Harness,
    cx: &mut TestAppContext,
    (button, click_count): (MouseButton, usize),
    position: Point<Pixels>,
) {
    h.frame(cx, |w, cx| {
        let press = MouseDownEvent {
            button,
            position,
            click_count,
            ..Default::default()
        };
        w.dispatch_event(press.to_platform_input(), cx);
        let release = MouseUpEvent {
            button,
            position,
            click_count,
            ..Default::default()
        };
        w.dispatch_event(release.to_platform_input(), cx);
    });
    drawn(h, cx);
}

/// Whether the command got past every window, to who heard of it before the first one opened: the program
/// ends there, whatever is asked meanwhile. While a window is in front only one hears of it there.
fn ended_by_the_command(cx: &mut TestAppContext) -> Rc<Cell<bool>> {
    let ended = Rc::new(Cell::new(false));
    let heard = ended.clone();
    cx.update(|cx| {
        cx.on_action(move |_: &Quit, _| heard.set(true));
    });
    ended
}

/// The command comes from a menu of the system, with window `h` not in front.
fn from_the_menu_of_the_system(h: &Harness, cx: &mut TestAppContext) {
    VisualTestContext::from_window(h.window, cx).deactivate_window();
    assert!(cx.update(|cx| cx.active_window()).is_none());
    cx.update(|cx| cx.dispatch_action(&Quit));
}

#[gpui_kit::test]
fn it_asks_only_if_more_than_one_tab_holds_something(cx: &mut TestAppContext) {
    // Blank ones do not count, however many there are.
    let blank = |h: &Harness, cx: &mut TestAppContext| {
        stage(h, cx, StageMove::SwitchDesk(2));
        stage(h, cx, StageMove::OpenGroup(3));
    };
    for (paths, asks) in [
        (&[][..], None),
        (&["/a"], None),
        (&["/a", "/b"], Some("Quit and close 2 tabs?")),
        (&["/a", "/b", "/c"], Some("Quit and close 3 tabs?")),
    ] {
        for blanks in [false, true] {
            for by_frame in [false, true] {
                let h = desks(cx, paths);
                if blanks {
                    blank(&h, cx);
                }
                match by_frame {
                    true => assert_eq!(close(&h, cx), asks.is_none(), "{paths:?}"),
                    false => {
                        h.press(cx, "secondary-q", 1);
                        assert_eq!(quits(&h, cx), asks.is_none(), "{paths:?}");
                    }
                }
                assert_eq!(asked(&h, cx).as_deref(), asks, "{paths:?}");
                assert_eq!(in_overlay(&h, cx), asks.is_some());
            }
        }
    }
}

#[gpui_kit::test]
fn every_way_to_quit_asks(cx: &mut TestAppContext) {
    let ended = ended_by_the_command(cx);
    let h = desks(cx, &["/a", "/b"]);
    let says = Some("Quit and close 2 tabs?".to_owned());
    let cancelled = |h: &Harness, cx: &mut TestAppContext| {
        assert_eq!(asked(h, cx), says);
        assert!(has_focus(h, cx, "quit-cancel"));
        h.press(cx, "escape", 1);
        assert_eq!(asked(h, cx), None);
        assert!(!quits(h, cx));
    };
    h.press(cx, "secondary-q", 1);
    cancelled(&h, cx);
    // An item of the application's menus.
    act(&h, cx, Box::new(Quit));
    cancelled(&h, cx);
    cx.dispatch_action(h.window, Quit);
    cancelled(&h, cx);
    // Such an item while no window is in front, as one that is put away.
    from_the_menu_of_the_system(&h, cx);
    let in_front = cx.update(|cx| cx.active_window());
    assert_eq!(in_front, Some(h.window), "it is seen");
    cancelled(&h, cx);
    // Its row in the browser's menu and in the sheet, which the question takes the place of.
    for list in [true, false] {
        match list {
            true => act(&h, cx, Box::new(ToggleMenu)),
            false => act(&h, cx, Box::new(ToggleShortcuts)),
        }
        h.frame(cx, |w, cx| w.click("command-quit-rweb", cx));
        drawn(&h, cx);
        let lists = h.frame(cx, |w, _| {
            w.try_find("menu").is_some() || w.try_find("shortcuts").is_some()
        });
        assert!(!lists);
        cancelled(&h, cx);
    }
    // The frame around the window, which stays.
    assert!(!close(&h, cx));
    cancelled(&h, cx);
    assert!(!ended.get());
}

#[gpui_kit::test]
fn what_brought_the_question_up_changes_nothing_when_it_comes_again(cx: &mut TestAppContext) {
    let h = desks(cx, &["/a", "/b"]);
    let says = Some("Quit and close 2 tabs?".to_owned());
    assert!(!close(&h, cx));
    for _ in 0..3 {
        h.press(cx, "secondary-q", 1);
        assert_eq!(asked(&h, cx), says);
        assert!(!close(&h, cx));
        assert_eq!(asked(&h, cx), says);
    }
    // Nor does it take the focus from the answer it is on.
    h.press(cx, "tab", 1);
    assert!(has_focus(&h, cx, "quit-now"));
    h.press(cx, "secondary-q", 1);
    assert!(has_focus(&h, cx, "quit-now") && !quits(&h, cx));

    // It is for the tabs there are now.
    let last = active(&h, cx);
    stage(&h, cx, StageMove::Close(last));
    assert_eq!(asked(&h, cx).as_deref(), Some("Quit and close 1 tab?"));
    h.press(cx, "secondary-q", 1);
    assert!(!close(&h, cx) && !quits(&h, cx), "it is still asked");
    h.press(cx, "enter", 1);
    assert!(quits(&h, cx));
}

#[gpui_kit::test]
async fn each_way_to_cancel_gives_the_focus_back(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    click(&h, cx, tabs[0], "draft");
    h.press(cx, "home", 1);
    h.press(cx, "right", 2);
    let field = field_with_focus(&h, cx);
    let mut text = "first".to_owned();
    let ways = [
        "escape",
        "enter",
        "space",
        "a click on it",
        "a click beside it",
    ];
    for (n, how) in ways.into_iter().enumerate() {
        match n % 2 == 0 {
            true => h.press(cx, "secondary-q", 1),
            false => assert!(!close(&h, cx)),
        }
        drawn(&h, cx);
        // Nothing is for the page meanwhile, and the focus goes round between the answers.
        h.types(cx, "y");
        for (key, id) in [
            ("tab", "quit-now"),
            ("tab", "quit-cancel"),
            ("shift-tab", "quit-now"),
            ("up", "quit-cancel"),
            ("down", "quit-now"),
            ("down", "quit-cancel"),
        ] {
            assert!(in_overlay(&h, cx));
            h.press(cx, key, 1);
            assert!(has_focus(&h, cx, id), "{key} to {id}");
        }
        // A press on it that is on no answer is none.
        let panel = at(&h, cx, "quit");
        press_at(&h, cx, panel.origin + point(px(4.), px(4.)));
        assert!(asked(&h, cx).is_some() && has_focus(&h, cx, "quit-cancel"));
        match how {
            "a click on it" => h.frame(cx, |w, cx| w.click("quit-cancel", cx)),
            // Where the field is, which has nothing of it.
            "a click beside it" => {
                let draft = place(&h, cx, tabs[0], "draft");
                assert!(!panel.contains(&draft.center()));
                press_at(&h, cx, draft.center());
            }
            key => h.press(cx, key, 1),
        }
        assert_eq!(asked(&h, cx), None, "{how}");
        assert!(!in_overlay(&h, cx) && !quits(&h, cx), "{how}");
        assert_eq!(field_with_focus(&h, cx), field, "{how}");
        h.types(cx, "x");
        text.insert(2 + n, 'x');
        let caret = 3 + n;
        assert_eq!(in_field(&h, cx, &field), (text.clone(), None, caret..caret));
    }
}

#[gpui_kit::test]
async fn a_page_stays_where_it_was_read_when_nothing_comes_of_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let down = |cx: &mut TestAppContext| {
        let at = h.update(cx, |w, _| w.page_scroll_of(tabs[1]));
        at.expect("a page shows").offset.floor_px()
    };
    click(&h, cx, tabs[1], "field");
    in_square(&h, cx, tabs[1], |s, cx| {
        let by = gpui_kit::ScrollDelta::Pixels(point(px(0.), px(-900.)));
        s.scroll("page", by, cx)
    });
    drawn(&h, cx);
    assert_eq!(down(cx), 900);
    h.press(cx, "secondary-q", 1);
    assert!(asked(&h, cx).is_some());
    h.press(cx, "escape", 1);
    drawn(&h, cx);
    assert!(focused(&h, cx, tabs[1], "field"));
    assert_eq!(down(cx), 900);
}

/// What a square does not know of has the focus again too, for what is typed next is meant for that.
#[gpui_kit::test]
async fn find_a_prompt_and_the_bar_have_the_focus_again(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    click(&h, cx, tabs[1], "draft");
    let field = field_with_focus(&h, cx);
    let draft = in_field(&h, cx, &field);
    h.press(cx, "secondary-f", 1);
    h.types(cx, "n");
    for (by_frame, letter) in [(false, "u"), (true, "m")] {
        match by_frame {
            true => assert!(!close(&h, cx)),
            false => h.press(cx, "secondary-q", 1),
        }
        assert!(asked(&h, cx).is_some());
        h.press(cx, "escape", 1);
        h.types(cx, letter);
    }
    assert_eq!(query(&h, cx), "num");
    // A command that closes the question finds it there too.
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("ber".into()));
    h.press(cx, "secondary-q", 1);
    assert!(asked(&h, cx).is_some());
    act(&h, cx, Box::new(Paste));
    drawn(&h, cx);
    assert_eq!((asked(&h, cx), query(&h, cx)), (None, "number".to_owned()));
    // One that went meanwhile does not: the page has it.
    h.press(cx, "secondary-q", 1);
    h.update(cx, |w, cx| w.close_find(cx));
    drawn(&h, cx);
    h.press(cx, "escape", 1);
    assert!(!finds(&h, cx) && field_with_focus(&h, cx) == field);
    assert_eq!(
        in_field(&h, cx, &field),
        draft,
        "nothing of that was for it"
    );

    let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    fixture::serve_page(&server, "/counter", "/counter", clipboard);
    beside(&h, cx, "/counter").await;
    act(&h, cx, Box::new(GoToPrompt));
    h.press(cx, "tab", 1);
    assert!(has_focus(&h, cx, "prompt-allow-page"));
    h.press(cx, "secondary-q", 1);
    assert!(has_focus(&h, cx, "quit-cancel"));
    h.press(cx, "enter", 1);
    assert!(has_focus(&h, cx, "prompt-allow-page"));

    tab_on_to(&h, cx, "menu-button");
    h.press(cx, "secondary-q", 1);
    assert!(has_focus(&h, cx, "quit-cancel"));
    h.press(cx, "escape", 1);
    assert!(is_marked(&h, cx, "menu-button"));
}

/// The component library draws the menu of a text field where the platform has none of its own.
#[cfg(target_os = "linux")]
#[gpui_kit::test]
async fn the_menu_of_a_text_field_gives_way_to_the_question(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    click(&h, cx, tabs[1], "draft");
    let field = field_with_focus(&h, cx);
    let draft = in_field(&h, cx, &field);
    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("pasted".into()));
    let menu = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.frame(cx, |w, _| w.try_find("popup-menu").is_some())
    };
    for by_frame in [false, true] {
        let at = place(&h, cx, tabs[1], "draft").center();
        click_again(&h, cx, (MouseButton::Right, 1), at);
        assert!(menu(&h, cx));
        match by_frame {
            true => assert!(!close(&h, cx)),
            false => h.press(cx, "secondary-q", 1),
        }
        assert!(asked(&h, cx).is_some() && !menu(&h, cx));
        assert!(has_focus(&h, cx, "quit-cancel"));
        h.press(cx, "down", 2);
        h.press(cx, "enter", 1);
        assert!(asked(&h, cx).is_none() && !quits(&h, cx));
        assert!(field_with_focus(&h, cx) == field && !menu(&h, cx));
        assert_eq!(in_field(&h, cx, &field), draft);
    }
}

#[gpui_kit::test]
async fn a_click_beside_it_cancels_with_any_button(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    click(&h, cx, tabs[1], "draft");
    let field = field_with_focus(&h, cx);
    let beside = point(px(5.), px(200.));
    for button in [MouseButton::Right, MouseButton::Middle, MouseButton::Left] {
        h.press(cx, "secondary-q", 1);
        assert!(asked(&h, cx).is_some());
        click_again(&h, cx, (button, 1), beside);
        assert!(asked(&h, cx).is_none() && !quits(&h, cx), "{button:?}");
        assert_eq!(field_with_focus(&h, cx), field, "{button:?}");
    }
    // A press there that is let go on the question is no click, and leaves the question the keys.
    h.press(cx, "secondary-q", 1);
    h.press(cx, "tab", 1);
    assert!(has_focus(&h, cx, "quit-now"));
    let panel = at(&h, cx, "quit");
    mouse(&h, cx, beside, MouseButton::Left, true);
    let on_it = panel.origin + point(px(4.), px(4.));
    mouse(&h, cx, on_it, MouseButton::Left, false);
    assert!(asked(&h, cx).is_some() && has_focus(&h, cx, "quit-cancel"));
    h.press(cx, "enter", 1);
    assert!(asked(&h, cx).is_none() && !quits(&h, cx));
}

/// Its row in the menu may be where the question is then, or beside that.
#[gpui_kit::test]
fn the_second_click_of_two_answers_nothing(cx: &mut TestAppContext) {
    let h = desks(cx, &["/a", "/b"]);
    act(&h, cx, Box::new(ToggleMenu));
    let row = at(&h, cx, "command-quit-rweb").center();
    for click_count in 1..=3 {
        click_again(&h, cx, (MouseButton::Left, click_count), row);
        assert!(asked(&h, cx).is_some(), "click {click_count}");
    }
    for answer in ["quit-now", "quit-cancel"] {
        let answer = at(&h, cx, answer).center();
        click_again(&h, cx, (MouseButton::Left, 2), answer);
        assert!(asked(&h, cx).is_some() && !quits(&h, cx));
    }
    click_again(&h, cx, (MouseButton::Left, 1), row);
    assert_eq!(asked(&h, cx), None);
}

/// Enter gives it.
#[gpui_kit::test]
fn the_answer_with_the_focus_is_seen_also_without_a_key(cx: &mut TestAppContext) {
    let h = desks(cx, &["/a", "/b"]);
    let mut looks = Vec::new();
    for _ in 0..2 {
        other_look(&h, cx);
        act(&h, cx, Box::new(ToggleMenu));
        let row = at(&h, cx, "command-quit-rweb").center();
        click_again(&h, cx, (MouseButton::Left, 1), row);
        assert!(is_marked(&h, cx, "quit-cancel") && !is_marked(&h, cx, "quit-now"));
        h.press(cx, "tab", 1);
        assert!(is_marked(&h, cx, "quit-now") && !is_marked(&h, cx, "quit-cancel"));
        h.press(cx, "escape", 1);
        looks.push(h.update(cx, |w, _| w.look()));
    }
    assert_eq!(looks, [Look::Light, Look::Dark]);
}

#[gpui_kit::test]
fn quit_quits_and_nothing_is_asked_after_that(cx: &mut TestAppContext) {
    let ended = ended_by_the_command(cx);
    for how in ["click", "enter", "space", "click"] {
        let h = desks(cx, &["/a", "/b"]);
        h.press(cx, "secondary-q", 1);
        drawn(&h, cx);
        assert!(!ended.take());
        // With none in front all hear of it who are let.
        VisualTestContext::from_window(h.window, cx).deactivate_window();
        match how {
            "click" => h.frame(cx, |w, cx| w.click("quit-now", cx)),
            key => {
                h.press(cx, "tab", 1);
                h.press(cx, key, 1);
            }
        }
        cx.run_until_parked();
        assert!(quits(&h, cx) && ended.take(), "{how}");
        assert!(close(&h, cx), "{how}: its window goes with it");
    }
}

/// The key is pressed again before there was a frame, or an answer is.
#[gpui_kit::test]
fn the_question_has_the_keys_from_its_first_frame_on(cx: &mut TestAppContext) {
    let h = desks(cx, &["/a", "/b"]);
    for key in ["enter", "escape", "space"] {
        press_at_once(&h, cx, "secondary-q");
        // An answer is given as the key is let go.
        let pressed = cx.update_window(h.window, |_, w, cx| w.press(key, cx));
        pressed.expect("the window is open");
        assert_eq!(asked(&h, cx), None, "{key}");
        assert!(!quits(&h, cx), "{key}");
    }
    press_at_once(&h, cx, "secondary-q");
    press_at_once(&h, cx, "secondary-q");
    assert!(asked(&h, cx).is_some() && !quits(&h, cx));
}

#[gpui_kit::test]
fn the_question_is_a_dialog_in_the_middle_of_any_window(cx: &mut TestAppContext) {
    let h = desks(cx, &["/a", "/b"]);
    h.press(cx, "secondary-q", 1);
    for (width, height) in [(1000., 700.), (400., 300.), (200., 160.)] {
        cx.simulate_window_resize(h.window, size(px(width), px(height)));
        cx.run_until_parked();
        let all = Bounds::new(Point::default(), size(px(width), px(height)));
        let panel = at(&h, cx, "quit");
        assert!((panel.center().x - all.center().x).abs() <= px(1.));
        assert!((panel.center().y - all.center().y).abs() <= px(1.));
        let inside = all.contains(&panel.origin) && all.contains(&panel.bottom_right());
        assert!(inside, "{panel:?} in {all:?}");
        let [cancel, quit] = ["quit-cancel", "quit-now"].map(|id| at(&h, cx, id));
        for button in [cancel, quit] {
            assert_eq!(button.size.height, px(24.));
            assert!(panel.contains(&button.origin) && panel.contains(&button.bottom_right()));
        }
        assert!(cancel.right() < quit.left(), "Cancel is the first");
        assert_eq!(cancel.top(), quit.top());
        // They are below what is said, which gives way to them where there is little room.
        let after = at(&h, cx, "quit-after");
        assert!(after.top() > panel.top() + px(15.) && after.top() < cancel.top());
        assert_eq!(panel.bottom() - cancel.bottom(), px(15.));
        assert!(panel.size.width <= px(400.));
    }
    let told = h.frame(cx, |w, _| {
        let dialogs = w.find_all_by_role(Role::Dialog);
        let owned = |says: Option<&str>| says.map(str::to_owned);
        let labels = dialogs
            .iter()
            .map(|d| (owned(d.label()), owned(d.description())));
        let answers = ["Cancel", "Quit"].map(|says| w.find_by_label(says).role());
        (labels.collect::<Vec<_>>(), answers)
    });
    let says = |says: &str| Some(says.to_owned());
    // This window keeps nothing.
    let says = (
        says("Quit and close 2 tabs?"),
        says("They are closed for good."),
    );
    assert_eq!(told, (vec![says], [Some(Role::Button); 2]));
}

/// The window is not told of a click in a web view, which has the keyboard by that.
#[gpui_kit::test]
async fn no_web_view_lies_over_the_question_or_has_its_keys(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let native = native(&h, cx);
    let shown = || views.iter().filter(|(_, view)| view.is_visible()).count();
    let [(one, _), (two, _)] = &views;
    let first = generation(&h, cx, *one);
    for by_frame in [true, false] {
        assert_eq!((shown(), active(&h, cx)), (2, *two));
        native.generation.set(first);
        match by_frame {
            true => assert!(!close(&h, cx)),
            false => act(&h, cx, Box::new(Quit)),
        }
        assert_eq!((shown(), native.generation.get()), (0, None));
        h.press(cx, "enter", 1);
        assert_eq!((shown(), active(&h, cx)), (2, *one), "the one it was in");
        stage(&h, cx, StageMove::Focus(*two));
    }
}

#[gpui_kit::test]
async fn a_smoke_run_is_never_asked(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/draft", "/tall"]).await;
    h.update(cx, |w, cx| {
        let addresses = vec!["localhost:4000/a".to_owned()];
        let guard = Duration::from_secs(30);
        w.smoke(
            addresses,
            SmokeLoads::Typed,
            None,
            guard,
            Box::new(|_| ()),
            cx,
        )
    });
    assert!(close(&h, cx));
    h.press(cx, "secondary-q", 1);
    assert!(quits(&h, cx));
    assert_eq!(asked(&h, cx), None);
}

/// The command is the application's: a window that is gone keeps it from nobody.
#[gpui_kit::test]
fn a_window_that_is_gone_is_not_asked(cx: &mut TestAppContext) {
    let ended = ended_by_the_command(cx);
    let gone = desks(cx, &["/a", "/b"]);
    let h = desks(cx, &["/a", "/b"]);
    let close = |h: &Harness, cx: &mut TestAppContext| {
        cx.update_window(h.window, |_, w, _| w.remove_window())
            .expect("the window is open");
    };
    close(&gone, cx);
    drop(gone);
    from_the_menu_of_the_system(&h, cx);
    assert!(asked(&h, cx).is_some() && !ended.get());
    // The question brought it to the front again, where this platform would leave it for good.
    VisualTestContext::from_window(h.window, cx).deactivate_window();
    close(&h, cx);
    // Whoever still has its view.
    cx.run_until_parked();
    cx.update(|cx| cx.dispatch_action(&Quit));
    assert!(ended.take());
    drop(h);
    cx.run_until_parked();
    cx.update(|cx| cx.dispatch_action(&Quit));
    assert!(ended.get());
}

/// Its frame closes it all the same.
#[gpui_kit::test]
fn a_window_that_shows_something_else_is_not_asked(cx: &mut TestAppContext) {
    struct Nothing;
    impl gpui_kit::Render for Nothing {
        fn render(
            &mut self,
            _: &mut gpui_kit::Window,
            _: &mut Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            gpui_kit::div()
        }
    }
    let h = desks(cx, &["/a", "/b"]);
    let window = h.window;
    cx.update_window(window, |_, w, cx| w.replace_root(cx, |_, _| Nothing))
        .expect("the window is open");
    let view = h.view.downgrade();
    drop(h);
    // What the last frames drew has it too, and what was to be done after them.
    for _ in 0..2 {
        let frame = cx.update_window(window, |_, w, cx| {
            w.render_frame(cx);
            w.simulate_next_frame(cx);
        });
        frame.expect("the window is open");
    }
    assert!(view.upgrade().is_none());
    assert!(VisualTestContext::from_window(window, cx).simulate_close());
}
