//! The menus and the keyboard together: which menu the key opens on what is the browser's, whose the keys are
//! while one is open, and who has the keyboard after one and after what is done from it.

use gpui_kit::Action;
use rweb_browser::gpui::{NextPart, ToggleEngineInfo, ToggleMenu, ToggleShortcuts};
use rweb_webview::scripted::Call;

use super::bar::ANSWERS;
use super::commands::{act, all_rows, called, click_row, is_drawn, offered, row_with_focus};
use super::gestures::{in_overlay, popover, press_at_once};
use super::keyboard::{
    desk_id, pill_id, read_to, ring, ring_on_desk, ring_on_pill, rings, serve_long,
};
use super::menus::{article, choose, copied, is_open, link_of_article, on_page, on_pill, right};
use super::web_views::{generation, html_squares, native};
use super::*;

const KEY: &str = "shift-f10";

/// What the menu that is open says it is.
fn says(h: &Harness, cx: &mut TestAppContext) -> String {
    assert!(is_open(h, cx));
    let label = h.frame(cx, |w, _| w.find("about").label().map(str::to_owned));
    label.unwrap_or_default()
}

fn on_screen(h: &Harness, cx: &mut TestAppContext) -> Vec<TabKey> {
    h.update(cx, |w, _| w.tabs().desks().on_screen())
}

fn in_bar(h: &Harness, cx: &mut TestAppContext) -> Vec<TabKey> {
    h.update(cx, |w, _| w.tabs().desks().current().tabs().collect())
}

/// What has the ring, also after a press of the pointer: then a button shows it again with the next key. This
/// one does nothing.
pub(super) fn ring_now(h: &Harness, cx: &mut TestAppContext) -> String {
    h.press(cx, "f7", 1);
    ring(h, cx)
}

/// Goes on with Tab from what has the focus to button `id` of the browser's.
fn tab_to(h: &Harness, cx: &mut TestAppContext, id: &str) {
    for _ in 0..40 {
        if ring(h, cx) == id {
            return;
        }
        h.press(cx, "tab", 1);
    }
    panic!("Tab does not come to {id}, it is at {}", ring(h, cx));
}

/// Goes to button `id` of the header of the active square.
fn ring_in_header(h: &Harness, cx: &mut TestAppContext, id: &str) {
    for _ in 0..5 {
        if ring(h, cx) == "url" {
            break;
        }
        h.press(cx, "f6", 1);
    }
    match id {
        "engine-badge" => h.press(cx, "shift-tab", 1),
        _ => tab_to(h, cx, id),
    }
    assert_eq!(ring(h, cx), id);
}

/// A tab in the bar has the menu of that tab, and a button in a header that of its page. What else is in the
/// bar has none.
#[gpui_kit::test]
async fn the_key_opens_the_menu_of_what_the_ring_is_on(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall", "/counter"]).await;
    let [one, two, three] = tabs[..] else {
        panic!()
    };
    stage(&h, cx, StageMove::DockToBar(three));
    stage(&h, cx, StageMove::Focus(two));
    let has = |h: &Harness, cx: &mut TestAppContext, title: &str| {
        all_rows(h, cx).iter().any(|says| says == title)
    };
    for (tab, stage_row) in [(one, "Put in Bar"), (three, "Show Beside")] {
        ring_on_pill(&h, cx, tab);
        h.press(cx, KEY, 1);
        assert_eq!(says(&h, cx), "Menu of this tab");
        assert!(has(&h, cx, stage_row), "{stage_row}");
        h.press(cx, "escape", 1);
    }
    // Of the page that is seen in that square.
    for id in ["url", "lock", "dock", "engine-badge"] {
        ring_in_header(&h, cx, id);
        h.press(cx, KEY, 1);
        assert_eq!(says(&h, cx), "Menu of this page", "{id}");
        choose(&h, cx, "Copy Address");
        assert_eq!(copied(cx), Some(address("/tall")), "{id}");
        assert_eq!(ring_now(&h, cx), id);
    }
    for desk in [0, 2] {
        ring_on_desk(&h, cx, desk);
        h.press(cx, KEY, 1);
        assert!(!is_open(&h, cx), "desk {desk}");
        assert_eq!(ring(&h, cx), desk_id(desk));
    }
    for id in ["new-tab", "spread", "menu-button"] {
        ring_on_pill(&h, cx, one);
        tab_to(&h, cx, id);
        h.press(cx, KEY, 1);
        assert!(!is_open(&h, cx), "{id}");
        assert_eq!(ring(&h, cx), id);
    }
    assert_eq!(on_screen(&h, cx), [one, two]);
}

/// The keys that go along the tabs, and the one that closes one, are the menu's while it is open.
#[gpui_kit::test]
async fn a_menu_on_a_tab_has_the_keys_and_not_the_bar(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall", "/counter"]).await;
    let two = tabs[1];
    ring_on_pill(&h, cx, two);
    // Only what goes from row to row does something.
    for (key, at) in [
        ("delete", None),
        ("right", None),
        ("left", None),
        ("home", Some("Put in Bar")),
        ("end", Some("Close")),
        ("down", Some("Put in Bar")),
        ("up", Some("Close")),
        ("secondary-enter", None),
    ] {
        h.press(cx, KEY, 1);
        h.press(cx, key, 1);
        assert!(is_open(&h, cx), "{key}");
        assert_eq!(row_with_focus(&h, cx).as_deref(), at, "{key}");
        assert_eq!(in_bar(&h, cx), tabs, "{key}");
        h.press(cx, "escape", 1);
        assert!(!is_open(&h, cx), "{key}");
        assert_eq!(ring(&h, cx), pill_id(two), "{key}");
    }
    // They are the bar's again.
    assert_eq!(rings(&h, cx, ["right"]), [pill_id(tabs[2])]);
}

/// Whatever button of the browser's has the keyboard when an overlay opens has it again after that.
#[gpui_kit::test]
async fn a_button_has_the_keyboard_again_after_an_overlay(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall", "/counter"]).await;
    let [one, two, three] = tabs[..] else {
        panic!()
    };
    stage(&h, cx, StageMove::DockToBar(three));
    stage(&h, cx, StageMove::Focus(two));
    type Goes = fn(&Harness, &mut TestAppContext, TabKey);
    let places: [(&str, Goes); 8] = [
        ("pill", ring_on_pill),
        ("desk", |h, cx, _| ring_on_desk(h, cx, 1)),
        ("new-tab", |h, cx, tab| {
            ring_on_pill(h, cx, tab);
            tab_to(h, cx, "new-tab");
        }),
        ("menu-button", |h, cx, tab| {
            ring_on_pill(h, cx, tab);
            tab_to(h, cx, "menu-button");
        }),
        ("url", |h, cx, _| ring_in_header(h, cx, "url")),
        ("lock", |h, cx, _| ring_in_header(h, cx, "lock")),
        ("engine-badge", |h, cx, _| {
            ring_in_header(h, cx, "engine-badge")
        }),
        ("find-close", |h, cx, _| {
            h.press(cx, "secondary-f", 1);
            tab_to(h, cx, "find-close");
        }),
    ];
    type Step = fn(&Harness, &mut TestAppContext);
    let opens: [(&str, Step); 4] = [
        ("the sheet", |h, cx| h.press(cx, "secondary-?", 1)),
        ("the menu", |h, cx| act(h, cx, Box::new(ToggleMenu))),
        ("the badge's", |h, cx| {
            act(h, cx, Box::new(ToggleEngineInfo))
        }),
        ("one after another", |h, cx| {
            act(h, cx, Box::new(ToggleMenu));
            act(h, cx, Box::new(ToggleShortcuts));
        }),
    ];
    let closes: [(&str, Step); 3] = [
        ("escape", |h, cx| h.press(cx, "escape", 1)),
        ("a click beside it", |h, cx| {
            press_at(h, cx, Point::default())
        }),
        ("a command that leaves the focus", |h, cx| {
            h.press(cx, "f12", 1)
        }),
    ];
    for (what, goes) in places {
        for tab in [one, three] {
            goes(&h, cx, tab);
            let was = ring(&h, cx);
            for (how, open) in opens {
                for (by, close) in closes {
                    open(&h, cx);
                    assert!(in_overlay(&h, cx), "{what}, {how}");
                    close(&h, cx);
                    assert!(!in_overlay(&h, cx), "{what}, {how}, {by}");
                    assert_eq!(ring_now(&h, cx), was, "{what}, {how}, {by}");
                }
            }
            assert_eq!(active(&h, cx), two, "{what}");
        }
        h.press(cx, "escape", 1);
    }
    // The way round goes on from there.
    ring_in_header(&h, cx, "lock");
    assert_eq!(rings(&h, cx, ["secondary-?", "f6"])[1], pill_id(two));
    // By its own key: the menu's button, and the badge.
    ring_on_pill(&h, cx, one);
    tab_to(&h, cx, "menu-button");
    for _ in 0..2 {
        h.press(cx, "enter", 1);
        assert!(is_drawn(&h, cx, "menu"));
        h.press(cx, "escape", 1);
        assert_eq!(ring(&h, cx), "menu-button");
    }
    ring_in_header(&h, cx, "engine-badge");
    h.press(cx, "enter", 1);
    assert!(popover(&h, cx));
    h.press(cx, "escape", 1);
    assert_eq!(ring(&h, cx), "engine-badge");
    // What the page had is the page's all the same.
    h.press(cx, "escape", 1);
    click(&h, cx, one, "draft");
    act(&h, cx, Box::new(ToggleMenu));
    h.press(cx, "escape", 1);
    assert!(focused(&h, cx, one, "draft"));

    // With nothing on the stage.
    for tab in [one, two] {
        stage(&h, cx, StageMove::DockToBar(tab));
    }
    ring_on_pill(&h, cx, three);
    for (key, close) in [(KEY, "escape"), ("secondary-?", "f12")] {
        h.press(cx, key, 1);
        assert!(in_overlay(&h, cx), "{key}");
        h.press(cx, close, 1);
        assert_eq!(ring(&h, cx), pill_id(three), "{key}, {close}");
    }
}

/// Two keys can come before a frame is drawn. An overlay that opens with the second one gives the keyboard back
/// to what had it after the first, which closed the overlay before it or moved the keyboard.
#[gpui_kit::test]
async fn an_overlay_right_after_a_command_gives_the_keyboard_back(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    fixture::serve(&server, "/draft", "/draft", clipboard);
    go(&h, cx, "/draft");
    h.ready(cx).await;
    let page = active(&h, cx);
    let opens = |h: &Harness, cx: &mut TestAppContext, first: Box<dyn Action>| {
        let done = cx.update_window(h.window, |_, w, cx| {
            w.dispatch_action(first, cx);
            w.dispatch_action(Box::new(ToggleShortcuts), cx);
        });
        done.expect("the window is open");
        assert!(in_overlay(h, cx));
        assert!(!is_drawn(h, cx, "menu"));
    };
    type Goes = fn(&Harness, &mut TestAppContext, TabKey);
    let places: [(&str, Goes); 4] = [
        ("the field of find", |h, cx, _| {
            h.press(cx, "secondary-f", 1);
        }),
        ("a button of find", |h, cx, _| {
            h.press(cx, "secondary-f", 1);
            tab_to(h, cx, "find-close");
        }),
        ("a pill", ring_on_pill),
        ("an answer", |h, cx, _| {
            act(h, cx, (called("Go to the Permission Prompt").action)());
            h.press(cx, "tab", 1);
        }),
    ];
    for (what, goes) in places {
        goes(&h, cx, page);
        let was = ring(&h, cx);
        act(&h, cx, Box::new(ToggleMenu));
        opens(&h, cx, (called("Developer Tools").action)());
        h.press(cx, "escape", 1);
        assert_eq!(ring_now(&h, cx), was, "{what}");
    }
    // The first one moves the keyboard.
    ring_on_pill(&h, cx, page);
    opens(&h, cx, (called("Go to the Permission Prompt").action)());
    h.press(cx, "escape", 1);
    assert_eq!(ring_now(&h, cx), ANSWERS[0]);
    opens(&h, cx, Box::new(NextPart));
    h.press(cx, "escape", 1);
    assert_eq!(ring_now(&h, cx), "url");
    opens(&h, cx, (called("Find").action)());
    h.press(cx, "escape", 1);
    h.types(cx, "a");
    let query = super::find::query(&h, cx);
    assert!(query.is_some_and(|query| query.ends_with('a')));
}

/// One closes and the next one opens before a frame is drawn.
#[gpui_kit::test]
async fn an_overlay_right_after_another_gives_the_keyboard_back(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    ring_on_pill(&h, cx, tabs[0]);
    h.press(cx, "secondary-?", 1);
    let next = cx.update_window(h.window, |_, w, cx| {
        w.dispatch_action(Box::new(ToggleShortcuts), cx);
        w.dispatch_action(Box::new(ToggleMenu), cx);
    });
    next.expect("the window is open");
    assert!(is_drawn(&h, cx, "menu"));
    h.press(cx, "escape", 1);
    assert_eq!(ring_now(&h, cx), pill_id(tabs[0]));
}

/// A document that loads under an overlay has the keyboard with the frame that closes that: nothing had it
/// before.
#[gpui_kit::test]
async fn a_document_that_came_under_an_overlay_has_the_keyboard_after_it(cx: &mut TestAppContext) {
    for several in [false, true] {
        let server = scripted::Server::default();
        let routes: &[&str] = if several {
            &["/draft", "/tall"]
        } else {
            &["/tall"]
        };
        let (h, _) = squares(cx, &server, routes).await;
        h.press(cx, "secondary-?", 1);
        serve_long(&server, "/long");
        go(&h, cx, "/long");
        h.ready(cx).await;
        assert!(in_overlay(&h, cx));
        press_at_once(&h, cx, "escape");
        press_at_once(&h, cx, "pagedown");
        assert!(read_to(&h, cx) > 0, "several: {several}");
    }
}

/// The web view of the active square does not take it, for it did not have it.
#[gpui_kit::test]
async fn a_web_view_leaves_the_keyboard_to_a_button_that_had_it(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let native = native(&h, cx);
    let (two, view) = &views[1];
    native.generation.set(generation(&h, cx, *two));
    ring_on_pill(&h, cx, *two);
    view.take_calls();
    for key in [KEY, "secondary-?"] {
        h.press(cx, key, 1);
        assert!(in_overlay(&h, cx), "{key}");
        h.press(cx, "escape", 1);
        assert_eq!(ring(&h, cx), pill_id(*two), "{key}");
        assert!(!view.take_calls().contains(&Call::Focus), "{key}");
    }
}

/// It has it only while it is there, and while its square is the active one.
#[gpui_kit::test]
async fn a_button_that_went_does_not_have_it_again(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall", "/counter"]).await;
    let [one, two, three] = tabs[..] else {
        panic!()
    };
    click(&h, cx, one, "draft");
    let field = field_with_focus(&h, cx);
    stage(&h, cx, StageMove::DockToBar(three));
    // The tab whose pill it was closes under the sheet.
    ring_on_pill(&h, cx, three);
    h.press(cx, "secondary-?", 1);
    stage(&h, cx, StageMove::Close(three));
    h.press(cx, "escape", 1);
    assert_eq!(field_with_focus(&h, cx), field);
    // Another square is the active one by then.
    stage(&h, cx, StageMove::Focus(two));
    ring_in_header(&h, cx, "lock");
    h.press(cx, "secondary-?", 1);
    stage(&h, cx, StageMove::Focus(one));
    h.press(cx, "escape", 1);
    assert_eq!(active(&h, cx), one);
    assert_eq!(field_with_focus(&h, cx), field);
}

/// The commands for a text are offered, and do what they do, as they would by their keys with the ring there.
#[gpui_kit::test]
async fn a_row_edits_what_its_key_would_with_the_ring_on_a_button(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    server.answer("/article", scripted::Answer::frames(&article("/article")));
    go(&h, cx, "/article");
    h.ready(cx).await;
    h.press(cx, "secondary-a", 1);
    ring_in_header(&h, cx, "lock");
    for by_row in [false, true] {
        cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
        if by_row {
            h.press(cx, "secondary-?", 1);
            let offered = offered(&h, cx);
            let edits = ["Cut", "Copy", "Paste", "Select All"];
            let edits = edits.map(|title| offered.iter().any(|c| c.title == title));
            assert_eq!(edits, [false, true, false, false]);
            click_row(&h, cx, "Copy");
        } else {
            h.press(cx, called("Copy").keys[0], 1);
        }
        assert!(copied(cx).unwrap().contains("nothing after that"));
        assert_eq!(ring_now(&h, cx), "lock");
    }
}

/// From a tab in the bar the keyboard goes to its page when a row shows that, and stays in the bar else: at the
/// tab after it, where that is gone from there.
#[gpui_kit::test]
async fn a_row_of_a_tab_leaves_the_keyboard_in_the_bar_unless_it_shows_the_tab(
    cx: &mut TestAppContext,
) {
    // The row, the tab whose pill the ring is on, and the one whose pill has it after that.
    for (title, at, then) in [
        ("Lock", 0, Some(0)),
        ("Lock", 1, Some(1)),
        ("Lock", 2, Some(2)),
        ("Put in Bar", 0, Some(0)),
        ("Put in Bar", 1, Some(1)),
        ("Show Only This", 0, None),
        ("Show Only This", 2, None),
        ("Show Beside", 2, None),
        ("Move to Desk 2", 0, Some(1)),
        ("Move to Desk 2", 1, Some(2)),
        ("Move to Desk 3", 2, Some(1)),
        ("Close", 0, Some(1)),
        ("Close", 1, Some(2)),
        ("Close", 2, Some(1)),
    ] {
        let case = format!("{title} on {at}");
        let server = scripted::Server::default();
        let (h, tabs) = squares(cx, &server, &["/draft", "/tall", "/counter"]).await;
        stage(&h, cx, StageMove::DockToBar(tabs[2]));
        stage(&h, cx, StageMove::Focus(tabs[1]));
        ring_on_pill(&h, cx, tabs[at]);
        h.press(cx, KEY, 1);
        while row_with_focus(&h, cx).as_deref() != Some(title) {
            h.press(cx, "down", 1);
        }
        h.press(cx, "enter", 1);
        assert!(!is_open(&h, cx), "{case}");
        match then {
            Some(then) => assert_eq!(ring(&h, cx), pill_id(tabs[then]), "{case}"),
            None => {
                assert_eq!(active(&h, cx), tabs[at], "{case}");
                assert!(!ring(&h, cx).starts_with("pill-"), "{case}");
            }
        }
    }
    // It stays at one as well when the pointer opens the menu of another.
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    ring_on_pill(&h, cx, tabs[0]);
    on_pill(&h, cx, tabs[1]);
    choose(&h, cx, "Close");
    assert_eq!(
        (active(&h, cx), ring_now(&h, cx)),
        (tabs[0], pill_id(tabs[0]))
    );
    // The last one closes, and another takes its place.
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    ring_on_pill(&h, cx, tabs[0]);
    h.press(cx, KEY, 1);
    h.press(cx, "end", 1);
    h.press(cx, "enter", 1);
    let left = in_bar(&h, cx);
    assert!(left.len() == 1 && left != tabs);
    leave_composer(&h, cx);
    assert_eq!(ring(&h, cx), "url-field");
}

/// The keyboard is the document's again after all that is done with menus and with tabs beside it, and its keys
/// scroll it at once.
#[gpui_kit::test]
async fn a_document_has_the_keyboard_after_what_is_done_beside_it(cx: &mut TestAppContext) {
    /// A document with a link and one that scrolls, both on the stage, and a form in the bar.
    struct Tabs {
        article: TabKey,
        long: TabKey,
        form: TabKey,
    }
    type Does = fn(&Harness, &mut TestAppContext, &Tabs);
    /// Presses the left button at the first of `ways`, and goes to the others with it.
    fn drags<const N: usize>(h: &Harness, cx: &mut TestAppContext, ways: [Point<Pixels>; N]) {
        mouse(h, cx, ways[0], MouseButton::Left, true);
        let half = ways[0] + gpui_kit::point(px(20.), px(20.));
        for to in [half].into_iter().chain(ways.into_iter().skip(1)) {
            h.frame(cx, |w, cx| {
                let to = MouseMoveEvent {
                    position: to,
                    pressed_button: Some(MouseButton::Left),
                    ..Default::default()
                };
                w.dispatch_event(to.to_platform_input(), cx);
            });
            drawn(h, cx);
        }
        assert!(is_drawn(h, cx, "drag"));
    }
    fn place_of(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Bounds<Pixels> {
        in_square(h, cx, tab, |s, _| s.find("page").bounds())
    }
    fn pill_at(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Point<Pixels> {
        drawn(h, cx);
        h.frame(cx, |w, _| pill(w, tab).bounds()).center()
    }
    let ways: [(&str, Does); 15] = [
        ("its menu, closed", |h, cx, tabs| {
            on_page(h, cx, tabs.long);
            assert!(is_open(h, cx));
            h.press(cx, "escape", 1);
        }),
        ("the menu of the other one, closed", |h, cx, tabs| {
            on_page(h, cx, tabs.article);
            assert!(is_open(h, cx));
            h.press(cx, "escape", 1);
            assert_eq!((active(h, cx), &*ring(h, cx)), (tabs.article, "document"));
            stage(h, cx, StageMove::Focus(tabs.long));
        }),
        ("its menu by the key, closed", |h, cx, _| {
            h.press(cx, KEY, 1);
            assert!(is_open(h, cx));
            h.press(cx, "escape", 1);
        }),
        ("a row of it", |h, cx, tabs| {
            on_page(h, cx, tabs.long);
            choose(h, cx, "Copy Address");
        }),
        ("the menu of a tab, closed", |h, cx, tabs| {
            on_pill(h, cx, tabs.form);
            assert!(is_open(h, cx));
            h.press(cx, "escape", 1);
        }),
        ("a drag given up", |h, cx, tabs| {
            let from = pill_at(h, cx, tabs.form);
            let to = place_of(h, cx, tabs.long).center();
            drags(h, cx, [from, to]);
            h.press(cx, "escape", 1);
            assert!(!is_drawn(h, cx, "drag"));
            mouse(h, cx, to, MouseButton::Left, false);
        }),
        ("a drag to where it is", |h, cx, tabs| {
            let from = pill_at(h, cx, tabs.form);
            let over = place_of(h, cx, tabs.long).center();
            drags(h, cx, [from, over, from]);
            mouse(h, cx, from, MouseButton::Left, false);
        }),
        ("Move to Desk of a docked tab", |h, cx, tabs| {
            on_pill(h, cx, tabs.form);
            choose(h, cx, "Move to Desk 2");
        }),
        ("Move to Desk of the square beside it", |h, cx, tabs| {
            on_pill(h, cx, tabs.article);
            choose(h, cx, "Move to Desk 2");
        }),
        ("Close of the square beside it", |h, cx, tabs| {
            on_pill(h, cx, tabs.article);
            choose(h, cx, "Close");
        }),
        ("Move to Desk of itself, and there", |h, cx, tabs| {
            on_pill(h, cx, tabs.long);
            choose(h, cx, "Move to Desk 2");
            assert_eq!((active(h, cx), &*ring(h, cx)), (tabs.article, "document"));
            h.press(cx, "secondary-2", 1);
            // It is in the bar there.
            assert_eq!((active(h, cx), &*ring(h, cx)), (tabs.long, "nothing"));
            h.press(cx, "secondary-d", 1);
        }),
        ("Open in the Bar", |h, cx, tabs| {
            let link = link_of_article(h, cx, tabs.article);
            right(h, cx, link);
            choose(h, cx, "Open in the Bar");
            assert_eq!((active(h, cx), &*ring(h, cx)), (tabs.article, "document"));
            stage(h, cx, StageMove::Focus(tabs.long));
        }),
        ("the stage put back", |h, cx, tabs| {
            stage(h, cx, StageMove::Solo(tabs.article));
            assert_eq!(ring(h, cx), "document");
            stage(h, cx, StageMove::Spread);
        }),
        ("put in the bar, and brought back", |h, cx, _| {
            h.press(cx, "secondary-d", 1);
            assert_eq!(ring(h, cx), "document");
            h.press(cx, "secondary-shift-d", 1);
        }),
        ("closed, and opened again", |h, cx, _| {
            h.press(cx, "secondary-w", 1);
            assert_eq!(ring(h, cx), "document");
            h.press(cx, "secondary-shift-t", 1);
        }),
    ];
    for (what, does) in ways {
        let server = scripted::Server::default();
        let (h, tabs) = squares(cx, &server, &["/draft"]).await;
        for path in ["/article", "/next"] {
            server.answer(path, scripted::Answer::frames(&article(path)));
        }
        let article = beside(&h, cx, "/article").await;
        serve_long(&server, "/long");
        let long = beside(&h, cx, "/long").await;
        // For the tab that is opened again.
        serve_long(&server, "/long");
        let form = tabs[0];
        stage(&h, cx, StageMove::DockToBar(form));
        assert_eq!(ring(&h, cx), "document");
        let tabs = Tabs {
            article,
            long,
            form,
        };
        does(&h, cx, &tabs);
        h.until(cx, "what loads", |w, _| {
            let mut all = w.tabs().ids().map(|id| w.tabs().tab(id).unwrap());
            all.all(|tab| !matches!(tab.load_state(), LoadState::Loading { .. }))
        })
        .await;
        assert!(!in_overlay(&h, cx), "{what}");
        assert_eq!(ring(&h, cx), "document", "{what}");
        let was = read_to(&h, cx);
        h.press(cx, "pagedown", 1);
        assert!(read_to(&h, cx) > was, "{what}");
    }
}

/// And it takes the keyboard from nothing by any of that: from no field of the page the user is in, not from
/// find, and from no address that is being typed.
#[gpui_kit::test]
async fn a_document_that_comes_beside_a_field_leaves_it_the_keyboard(cx: &mut TestAppContext) {
    for place in ["a field", "find", "an address"] {
        let server = scripted::Server::default();
        let (h, tabs) = squares(cx, &server, &["/draft"]).await;
        let form = tabs[0];
        serve_long(&server, "/long");
        let long = beside(&h, cx, "/long").await;
        stage(&h, cx, StageMove::Focus(form));
        let goes = |h: &Harness, cx: &mut TestAppContext| match place {
            "a field" => click(h, cx, form, "draft"),
            "find" => h.press(cx, "secondary-f", 1),
            _ => h.press(cx, "secondary-l", 1),
        };
        goes(&h, cx);
        let was = ring(&h, cx);
        assert_ne!(was, "document");
        // To another desk and into the bar by the menu of its pill, and back on the stage beside the form.
        for (title, back) in [
            ("Put in Bar", StageMove::Spread),
            ("Lock", StageMove::Focus(form)),
            ("Move to Desk 2", StageMove::Focus(form)),
        ] {
            on_pill(&h, cx, long);
            choose(&h, cx, title);
            assert_eq!(ring(&h, cx), was, "{place}: {title}");
            stage(&h, cx, back);
            assert_eq!(ring(&h, cx), was, "{place}: after {title}");
        }
        assert_eq!(active(&h, cx), form, "{place}");
    }
}
