//! The browser's commands, by their keys, in its menu and in the sheet of its shortcuts: what each does,
//! where it finds the focus, and which are offered.

use gpui_kit::base::active_focus_trap;
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _};
use gpui_kit::{
    Action, KeyBinding, KeyBindingContextPredicate, KeyUpEvent, Keystroke, MenuItem, OsAction,
    SharedString, VisualTestContext,
};
use rweb_browser::desks::{Desks, DockEdge, MobileStageMode};
use rweb_browser::gpui::{
    COMMANDS, Command, Look, NewTab, OnStage, PLAIN_KEYS, ToggleMenu, ToggleShortcuts, init, menus,
    shortcut, shortcuts,
};
use rweb_runtime::caps::GrantScope;

use super::bar::{ANSWERS, pull, tab_on_to};
use super::find::query;
use super::gestures::{finds, in_overlay, popover, press_at_once, toggle, typing};
use super::web_views::{generation, html_squares, native};
use super::*;

/// An overlay of the browser's that is made of its commands: what opens and closes it, and its id.
type List = (fn() -> Box<dyn Action>, &'static str);

const LISTS: [List; 2] = [
    (|| Box::new(ToggleMenu), "menu"),
    (|| Box::new(ToggleShortcuts), "shortcuts"),
];

/// Has the window do `action`, as an item of the application's menus does.
pub(super) fn act(h: &Harness, cx: &mut TestAppContext, action: Box<dyn Action>) {
    let done = cx.update_window(h.window, |_, w, cx| w.dispatch_action(action, cx));
    done.expect("the window is open");
    drawn(h, cx);
}

/// The command that is called `title`.
pub(super) fn called(title: &str) -> &'static Command {
    let mut all = COMMANDS.iter();
    all.find(|c| c.title == title)
        .unwrap_or_else(|| panic!("no command {title}"))
}

/// Opens or closes a list, and says whether it is open.
fn toggle_list(h: &Harness, cx: &mut TestAppContext, (action, id): List) -> bool {
    act(h, cx, action());
    is_drawn(h, cx, id)
}

pub(super) fn is_drawn(h: &Harness, cx: &mut TestAppContext, id: &str) -> bool {
    drawn(h, cx);
    let id = SharedString::from(id.to_owned());
    h.frame(cx, |w, _| w.try_find(id).is_some())
}

/// The id of the row of the command that is called `title`.
fn row(title: &str) -> SharedString {
    format!("command-{}", title.to_lowercase().replace(' ', "-")).into()
}

/// What the label of a row ends with that cannot be done now.
const NOT_NOW: &str = ", not available now";

/// A row of a menu or of the sheet: what it says, where it is, and whether it has the focus.
pub(super) struct Row {
    pub(super) says: String,
    pub(super) at: Bounds<Pixels>,
    pub(super) focused: bool,
}

/// The rows of commands that are drawn, or of what was pressed, whether they can be done now or not, from
/// the top of the first column on.
pub(super) fn drawn_rows(h: &Harness, cx: &mut TestAppContext) -> Vec<Row> {
    drawn(h, cx);
    h.frame(cx, |w, _| {
        let is_row = |id: &ElementId| {
            let id = id.to_string();
            id.starts_with("command-") || id.starts_with("about-")
        };
        let all = w.elements().into_iter();
        let rows = all.filter(|e| e.path().last().is_some_and(is_row));
        let mut rows: Vec<Row> = rows
            .map(|e| Row {
                says: e.label().unwrap_or_default().to_owned(),
                at: e.bounds(),
                focused: e.focused() == Some(true),
            })
            .collect();
        // Several can be beside each other in one line of a column.
        let whole = rows.iter().filter(|row| row.at.size.width > px(100.));
        let mut columns: Vec<f32> = whole.map(|row| row.at.left().into()).collect();
        columns.sort_by(f32::total_cmp);
        let place = |row: &Row| {
            let (left, top) = (f32::from(row.at.left()), f32::from(row.at.top()));
            let column = columns.iter().rev().find(|x| **x <= left);
            [column.copied().unwrap_or_default(), top, left]
        };
        rows.sort_by(|a, b| place(a).partial_cmp(&place(b)).expect("numbers"));
        rows
    })
}

/// What they say.
pub(super) fn all_rows(h: &Harness, cx: &mut TestAppContext) -> Vec<String> {
    let rows = drawn_rows(h, cx).into_iter();
    rows.map(|row| row.says).collect()
}

/// What those say that can be done now.
pub(super) fn rows(h: &Harness, cx: &mut TestAppContext) -> Vec<String> {
    let mut rows = all_rows(h, cx);
    rows.retain(|says| !says.ends_with(NOT_NOW));
    rows
}

/// What the row with the focus says.
pub(super) fn row_with_focus(h: &Harness, cx: &mut TestAppContext) -> Option<String> {
    let mut rows = drawn_rows(h, cx).into_iter();
    rows.find(|row| row.focused).map(|row| row.says)
}

/// Clicks the row of the command that is called `title`.
pub(super) fn click_row(h: &Harness, cx: &mut TestAppContext, title: &str) {
    drawn(h, cx);
    h.frame(cx, |w, cx| w.click(row(title), cx));
    drawn(h, cx);
}

/// What the row of `command` says: with its keys as this platform writes them.
fn says(command: &Command, cx: &mut TestAppContext) -> String {
    use gpui_kit::component::kbd::Kbd;
    let os = cx.update(|cx| cx.platform_info().os);
    let written = |keys: &&str| Kbd::format(&Keystroke::parse_with_os(keys, os).unwrap());
    let keys: Vec<String> = command.keys.iter().map(written).collect();
    match keys.is_empty() {
        true => command.title.to_owned(),
        false => format!("{} ({})", command.title, keys.join(" or ")),
    }
}

/// The commands that are offered now.
pub(super) fn offered(h: &Harness, cx: &mut TestAppContext) -> Vec<&'static Command> {
    let mut all: Vec<&Command> = COMMANDS.iter().collect();
    let view = h.view.clone();
    h.frame(cx, |w, cx| {
        all.retain(|c| (c.offered)(view.read(cx), w, cx))
    });
    all
}

fn desks(h: &Harness, cx: &mut TestAppContext) -> Desks {
    h.update(cx, |w, _| w.tabs().desks().clone())
}

/// Makes the window `width` by `height`.
pub(super) fn resize(h: &Harness, cx: &mut TestAppContext, width: f32, height: f32) {
    cx.simulate_window_resize(h.window, size(px(width), px(height)));
    cx.run_until_parked();
    drawn(h, cx);
}

#[test]
fn each_command_is_said_once_and_its_key_does_it() {
    for (i, command) in COMMANDS.iter().enumerate() {
        let action = (command.action)();
        let same = Command::of(&*action).expect("a command");
        assert_eq!(same.title, command.title, "one command for each action");
        assert!(COMMANDS[..i].iter().all(|c| c.title != command.title));
        for keys in command.keys {
            let does = shortcut(keys).expect(keys);
            assert!(does.partial_eq(&*action), "{keys} is {}", command.title);
        }
    }
    for key in PLAIN_KEYS {
        let does = shortcut(key.keys).expect(key.keys);
        assert!(does.partial_eq(&*(key.action)()), "{}", key.keys);
    }
    let all: Vec<&str> = shortcuts().map(|(keys, _)| keys).collect();
    for (i, keys) in all.iter().enumerate() {
        assert!(!all[..i].contains(keys), "{keys} twice");
        assert!(shortcut(keys).is_some());
    }
    let of_commands = COMMANDS.iter().map(|c| c.keys.len()).sum::<usize>();
    assert_eq!(all.len(), of_commands + PLAIN_KEYS.len());
}

#[test]
fn the_application_s_menus_are_every_command() {
    let menus = menus();
    // The program's own menu is the first there, and the last group elsewhere.
    let (quit, others) = COMMANDS.split_last().expect("commands");
    let mut commands = std::iter::once(quit).chain(others);
    let mut titles = Vec::new();
    for menu in &menus {
        let mut items = Vec::new();
        for item in &menu.items {
            let MenuItem::Action {
                name,
                action,
                os_action,
                ..
            } = item
            else {
                items.push("-".to_owned());
                continue;
            };
            let command = commands.next().expect("no item but the commands");
            assert_eq!(*name, command.title);
            assert_eq!(menu.name, command.group.menu());
            assert!(action.partial_eq(&*(command.action)()), "{name}");
            // The platform sends these to a web view that has the keyboard.
            let edit = match command.title {
                "Cut" => Some(OsAction::Cut),
                "Copy" => Some(OsAction::Copy),
                "Paste" => Some(OsAction::Paste),
                "Select All" => Some(OsAction::SelectAll),
                _ => None,
            };
            assert!(*os_action == edit, "{name}");
            items.push(name.to_string());
        }
        titles.push((menu.name.to_string(), items.join(", ")));
    }
    assert!(commands.next().is_none(), "each command is in one");
    let titles: Vec<(&str, &str)> = titles.iter().map(|(a, b)| (&**a, &**b)).collect();
    assert_eq!(
        titles[..5],
        [
            ("rweb", "Quit rweb"),
            (
                "File",
                "Search or Ask, New Tab, Close Tab, Reopen Closed Tab, Next Tab, Previous Tab, -, \
                 Open Address"
            ),
            (
                "Edit",
                "Cut, Copy, Paste, Select All, -, \
                 Ask About the Selection…, Search for the Selection, -, Find"
            ),
            (
                "View",
                "Reload, Stop, -, Larger Text, Smaller Text, Normal Size, -, \
                 Go to the Permission Prompt, About This Page, Developer Tools, -, \
                 Compare the Answers, -, Keyboard Shortcuts, Light Look, Dark Look, -, \
                 Bar at Top, Bar at Left, Bar at Bottom, Bar at Right"
            ),
            ("History", "Back, Forward"),
        ]
    );
    let after: Vec<&str> = titles[5..].iter().map(|(name, _)| *name).collect();
    assert_eq!(after, ["Squares", "Desks"]);
}

/// What the row of `command` says, which can be done now or not.
fn says_now(command: &Command, offered: &[&Command], cx: &mut TestAppContext) -> String {
    let can = offered.iter().any(|c| c.title == command.title);
    says(command, cx) + if can { "" } else { NOT_NOW }
}

/// Adds desks until there are `n`, each with a tab in use: one with nothing on it goes when it is left.
fn add_desks(h: &Harness, cx: &mut TestAppContext, n: usize) {
    while desks(h, cx).all().len() < n {
        stage(h, cx, StageMove::AddDesk);
        stage(h, cx, StageMove::OpenGroup(1));
    }
}

/// The menu has the same rows in the same places, whatever can be done now.
#[gpui_kit::test]
async fn the_menu_is_a_short_list_with_fixed_places(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let has = |h: &Harness, cx: &mut TestAppContext, look: &str, first: &[&str]| {
        let offered = offered(h, cx);
        let mut expected = Vec::new();
        for title in first.iter().chain(&[
            "Reopen Closed Tab",
            "Find",
            "Developer Tools",
            "Larger Text",
            "Smaller Text",
            "Normal Size",
            "Make Squares Equal",
            "Compare the Answers",
            look,
            "Bar at Top",
            "Bar at Left",
            "Bar at Bottom",
            "Bar at Right",
            "New Desk",
            "Keyboard Shortcuts",
            "Quit rweb",
        ]) {
            expected.push(match *title {
                // Nothing does it yet.
                "Compare the Answers" => format!("{title}{NOT_NOW}"),
                // Where it is: a button all the same, that is marked.
                "Bar at Top" if !h.update(cx, |w, _| w.tabs().desks().bar_edge().is_side()) => {
                    (*title).to_owned()
                }
                "Bar at Left" if h.update(cx, |w, _| w.tabs().desks().bar_edge().is_side()) => {
                    (*title).to_owned()
                }
                title => says_now(called(title), &offered, cx),
            });
        }
        assert!(toggle_list(h, cx, LISTS[0]));
        let rows = drawn_rows(h, cx);
        let said: Vec<&str> = rows.iter().map(|row| row.says.as_str()).collect();
        assert_eq!(said, expected);
        let top = rows[0].at.top();
        let places: Vec<Pixels> = rows.iter().map(|row| row.at.top() - top).collect();
        assert!(!toggle_list(h, cx, LISTS[0]));
        places
    };
    let places = has(&h, cx, "Light Look", &[]);
    // Everything that can change what can be done.
    act(&h, cx, (called("Make Square Wider").action)());
    act(&h, cx, (called("Light Look").action)());
    assert_eq!(has(&h, cx, "Dark Look", &[]), places);
    act(&h, cx, (called("Bar at Left").action)());
    stage(&h, cx, StageMove::Close(tabs[1]));
    assert_eq!(has(&h, cx, "Dark Look", &[]), places);
    add_desks(&h, cx, 9);
    assert_eq!(has(&h, cx, "Dark Look", &[]), places);
    let marks = |h: &Harness, cx: &mut TestAppContext| {
        assert!(toggle_list(h, cx, LISTS[0]));
        let marked = h.frame(cx, |w, _| {
            ["top", "left", "bottom", "right"].map(|edge| {
                let sign = w.find(SharedString::from(format!("command-bar-at-{edge}")));
                assert_eq!(sign.bounds().size, size(px(24.), px(24.)));
                sign.checked() == Some(true)
            })
        });
        assert!(!toggle_list(h, cx, LISTS[0]));
        marked
    };
    assert_eq!(marks(&h, cx), [false, true, false, false]);
    // A narrow window has no room beside the stage, and the bar is above that.
    resize(&h, cx, 500., 700.);
    assert_eq!(has(&h, cx, "Dark Look", &[]), places);
    assert_eq!(marks(&h, cx), [true, false, false, false]);
    resize(&h, cx, 1000., 700.);
    // One row stands above them, while the page of the active square asks for something.
    let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    fixture::serve_page(&server, "/tall", "/tall", clipboard);
    stage(&h, cx, StageMove::Open { beside: None });
    go(&h, cx, "/tall");
    h.ready(cx).await;
    let asks = ["Go to the Permission Prompt"];
    has(&h, cx, "Dark Look", &asks);
    h.press(cx, "secondary-alt-left", 1);
    has(&h, cx, "Dark Look", &[]);
}

/// The sheet has a row for every command, but for the desks there are none of: those are one line.
#[gpui_kit::test]
async fn the_sheet_has_every_command_in_its_place(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    click(&h, cx, tabs[0], "draft");
    let shows = |h: &Harness, cx: &mut TestAppContext| {
        let offered = offered(h, cx);
        let there = desks(h, cx).all().len();
        let desk = |c: &&Command| c.title.strip_prefix("Desk ")?.parse::<usize>().ok();
        let shown = COMMANDS
            .iter()
            .filter(|c| desk(c).is_none_or(|n| n <= there));
        let shown: Vec<String> = shown.map(|c| says_now(c, &offered, cx)).collect();
        assert!(toggle_list(h, cx, LISTS[1]));
        assert_eq!(all_rows(h, cx), shown);
        let more = h.frame(cx, |w, _| {
            let line = w.try_find("more-desks");
            line.map(|line| line.label().unwrap_or_default().to_owned())
        });
        assert!(!toggle_list(h, cx, LISTS[1]));
        more.map(|more| more.replace("⌘", "Ctrl+"))
    };
    let some_more = Some("Ctrl+4 to Ctrl+9: more desks".to_owned());
    assert_eq!(shows(&h, cx), some_more);
    act(&h, cx, (called("Lock Square").action)());
    act(&h, cx, (called("Make Square Wider").action)());
    assert_eq!(shows(&h, cx), some_more);
    stage(&h, cx, StageMove::Solo(tabs[1]));
    assert_eq!(shows(&h, cx), some_more);
    stage(&h, cx, StageMove::DockToBar(tabs[1]));
    assert_eq!(shows(&h, cx), some_more);
    for more in ["Ctrl+9: one more desk", ""] {
        add_desks(&h, cx, if more.is_empty() { 9 } else { 8 });
        assert_eq!(shows(&h, cx).unwrap_or_default(), more);
    }
    stage(&h, cx, StageMove::SwitchDesk(0));
    stage(&h, cx, StageMove::Spread);
    // Every key of a command is there to read, and those that are no commands.
    assert!(toggle_list(&h, cx, LISTS[1]));
    let mac = cfg!(target_os = "macos");
    for (id, title, keys) in [
        (
            "key-open-a-menu",
            "Open a menu",
            if mac { "⇧F10" } else { "Shift+F10" },
        ),
        (
            "pointer-show-a-tab-beside-the-others",
            "Show a tab beside the others",
            if mac { "⌘click it" } else { "Ctrl+click it" },
        ),
        (
            "key-go-to-the-next-part-of-the-window",
            "Go to the next part of the window",
            "F6",
        ),
        (
            "key-go-to-the-part-before-it",
            "Go to the part before it",
            if mac { "⇧F6" } else { "Shift+F6" },
        ),
        (
            "bar-go-along-the-tabs,-or-the-desks",
            "Go along the tabs, or the desks",
            "an arrow",
        ),
        (
            "bar-go-to-the-first-or-the-last-one",
            "Go to the first or the last one",
            "Home or End",
        ),
        (
            "bar-show-the-tab-beside-the-others",
            "Show the tab beside the others",
            if mac { "⌘⏎" } else { "Ctrl+Enter" },
        ),
        (
            "bar-close-the-tab",
            "Close the tab",
            if mac { "⌫" } else { "Delete" },
        ),
        // Two keys that do the same are one line.
        (
            "key-scroll-up-by-a-page",
            "Scroll up by a page",
            if mac {
                "⇞ or ⇧␣"
            } else {
                "Page Up or Shift+Space"
            },
        ),
        (
            "command-reload",
            "Reload",
            if mac { "⌘R or F5" } else { "Ctrl+R or F5" },
        ),
        (
            "command-this-square-alone,-and-back",
            "This Square Alone, and Back",
            if mac { "⌥⌘⏎" } else { "Ctrl+Alt+Enter" },
        ),
        (
            "command-next-tab",
            "Next Tab",
            if mac {
                "⌃⇥ or ⌃⇟"
            } else {
                "Ctrl+Tab or Ctrl+Page Down"
            },
        ),
    ] {
        let label = h.frame(cx, |w, _| w.find(id).label().map(str::to_owned));
        assert_eq!(label, Some(format!("{title} ({keys})")));
    }
    // A row shows its keys whole and cuts what they do where there is no room for both. So many letters have
    // it in the wide font of a Linux without another.
    let labels = h.frame(cx, |w, _| {
        let is_row = |id: &ElementId| {
            let kinds = ["command-", "key-", "bar-", "pointer-"];
            kinds.iter().any(|kind| id.to_string().starts_with(kind))
        };
        let all = w.elements().into_iter();
        let rows = all.filter(|e| e.path().last().is_some_and(is_row));
        let labels = rows.filter_map(|e| e.label().map(str::to_owned));
        labels.collect::<Vec<_>>()
    });
    assert!(labels.len() > COMMANDS.len(), "{labels:?}");
    for label in labels {
        let shown = label
            .trim_end_matches(NOT_NOW)
            .replace([')'], "")
            .replace(" (", "");
        assert!(shown.chars().count() <= 44, "{label}");
    }
}

/// A platform that draws the application's menus shows the first key that is bound to what an item does.
#[gpui_kit::test]
fn the_first_key_of_a_command_is_the_one_its_item_shows(cx: &mut TestAppContext) {
    cx.update(|cx| {
        init(cx);
        let os = cx.platform_info().os;
        let bound = cx.key_bindings();
        let bound = bound.borrow();
        for command in COMMANDS {
            let action = (command.action)();
            let mut keys = bound.bindings_for_action(&*action);
            let shown = keys.next().map(|b| b.keystrokes()[0].inner().clone());
            let first = command.keys.first();
            let first = first.map(|keys| Keystroke::parse_with_os(keys, os).unwrap());
            assert_eq!(shown, first, "{}", command.title);
        }
    });
}

#[gpui_kit::test]
async fn the_keys_go_through_the_rows_and_back_to_where_they_were(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    click(&h, cx, tabs[0], "draft");
    h.press(cx, "home", 1);
    h.press(cx, "right", 2);
    let field = field_with_focus(&h, cx);
    for (action, id) in LISTS {
        let opened = cx.update_window(h.window, |_, w, cx| w.dispatch_action(action(), cx));
        opened.expect("the window is open");
        press_at_once(&h, cx, "down");
        assert!(in_overlay(&h, cx), "from its first frame");
        let rows = rows(&h, cx);
        let first = rows.first().cloned();
        assert_eq!(row_with_focus(&h, cx), first, "from the top");
        h.press(cx, "down", 1);
        assert_eq!(row_with_focus(&h, cx).as_ref(), Some(&rows[1]));
        h.press(cx, "up", 2);
        assert_eq!(row_with_focus(&h, cx).as_ref(), rows.last(), "round");
        h.press(cx, "tab", 1);
        assert_eq!(row_with_focus(&h, cx), first);
        h.press(cx, "shift-tab", 1);
        assert_eq!(row_with_focus(&h, cx).as_ref(), rows.last());
        // Nothing of it was for the page.
        h.types(cx, "x");
        assert_eq!(in_field(&h, cx, &field), ("first".to_owned(), None, 2..2));
        h.press(cx, "escape", 1);
        assert!(!is_drawn(&h, cx, id) && !in_overlay(&h, cx));
        assert_eq!(field_with_focus(&h, cx), field);
        assert_eq!(in_field(&h, cx, &field), ("first".to_owned(), None, 2..2));
    }
}

#[gpui_kit::test]
async fn a_row_acts_on_the_field_the_caret_was_in(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let one = tabs[0];
    click(&h, cx, one, "draft");
    let field = field_with_focus(&h, cx);
    let mut text = "first".to_owned();
    let list = LISTS[1];
    for n in 0..2 {
        // With the pointer, and with the keyboard.
        cx.write_to_clipboard(ClipboardItem::new_string(format!("<{n}>")));
        h.press(cx, "home", 1);
        h.press(cx, "right", 1);
        assert!(toggle_list(&h, cx, list));
        click_row(&h, cx, "Paste");
        assert!(!in_overlay(&h, cx));
        text.insert_str(1, &format!("<{n}>"));
        assert_eq!(in_field(&h, cx, &field), (text.clone(), None, 4..4));

        assert!(toggle_list(&h, cx, list));
        let select = says(called("Select All"), cx);
        while row_with_focus(&h, cx).as_ref() != Some(&select) {
            h.press(cx, "down", 1);
        }
        h.press(cx, "enter", 1);
        assert_eq!(in_field(&h, cx, &field).2, 0..text.len());
        assert_eq!(field_with_focus(&h, cx), field);
        // Its key does the same while one is open.
        h.press(cx, "end", 1);
        assert!(toggle_list(&h, cx, list));
        h.press(cx, "secondary-a", 1);
        assert!(!in_overlay(&h, cx));
        assert_eq!(in_field(&h, cx, &field).2, 0..text.len());
        h.press(cx, "secondary-c", 1);
        let copied = cx.read_from_clipboard().and_then(|c| c.text());
        assert_eq!(copied.as_ref(), Some(&text));
    }
    h.until(cx, "the page to hear of it", |w, _| {
        text_in(w, one, "held") == text
    })
    .await;

    // What an action itself gives the focus to keeps it.
    let sheet = LISTS[1];
    assert!(toggle_list(&h, cx, sheet));
    click_row(&h, cx, "Find");
    assert!(finds(&h, cx) && !in_overlay(&h, cx));
    h.types(cx, "ab");
    assert_eq!(query(&h, cx).as_deref(), Some("ab"));
    h.press(cx, "escape", 1);
    assert!(toggle_list(&h, cx, sheet));
    click_row(&h, cx, "Open Address");
    assert!(typing(&h, cx, one));
    h.types(cx, "c");
    let address = field_with_focus(&h, cx);
    let typed = in_field(&h, cx, &address).0;
    assert_eq!(typed, "c");
    // The address being typed is what is edited then.
    assert!(toggle_list(&h, cx, sheet));
    click_row(&h, cx, "Select All");
    assert_eq!(in_field(&h, cx, &address).2, 0..typed.len());
    assert_eq!(in_field(&h, cx, &field).0, text);
}

/// An item of the application's menus comes with no key, and a text field has actions of its own for these.
#[gpui_kit::test]
async fn an_edit_item_is_for_the_field_with_the_focus(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let one = tabs[0];
    let item = |h: &Harness, cx: &mut TestAppContext, title: &str| {
        act(h, cx, (called(title).action)());
    };
    let copied = |cx: &mut TestAppContext| cx.read_from_clipboard().and_then(|c| c.text());
    click(&h, cx, one, "draft");
    let in_page = field_with_focus(&h, cx);
    let edited = |h: &Harness, cx: &mut TestAppContext, field: &Entity<InputState>| {
        let was = in_field(h, cx, field).0;
        cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
        // Nothing is selected: the field passes it on, and there it ends.
        h.press(cx, "end", 1);
        item(h, cx, "Copy");
        assert_eq!(copied(cx).as_deref(), Some("before"));
        item(h, cx, "Select All");
        assert_eq!(in_field(h, cx, field).2, 0..was.len());
        item(h, cx, "Copy");
        assert_eq!(copied(cx).as_ref(), Some(&was));
        item(h, cx, "Cut");
        assert_eq!(in_field(h, cx, field).0, "");
        for _ in 0..2 {
            item(h, cx, "Paste");
        }
        assert_eq!(in_field(h, cx, field).0, format!("{was}{was}"));
    };
    edited(&h, cx, &in_page);
    h.until(cx, "the page to hear of it", |w, _| {
        text_in(w, one, "held") == "firstfirst"
    })
    .await;
    h.press(cx, "secondary-l", 1);
    let address = field_with_focus(&h, cx);
    edited(&h, cx, &address);
    h.press(cx, "escape", 1);
    h.press(cx, "secondary-f", 1);
    cx.write_to_clipboard(ClipboardItem::new_string("ab".into()));
    item(&h, cx, "Paste");
    assert_eq!(query(&h, cx).as_deref(), Some("ab"));
    h.press(cx, "escape", 1);
    assert_eq!(in_field(&h, cx, &in_page).0, "firstfirst");

    // A document has a selection too.
    server.answer("/long", scripted::Answer::frames(&long_document("/long")));
    beside(&h, cx, "/long").await;
    item(&h, cx, "Select All");
    item(&h, cx, "Copy");
    assert!(copied(cx).unwrap().contains("number 299"));
    for title in ["Cut", "Paste"] {
        item(&h, cx, title);
    }
    assert!(copied(cx).unwrap().contains("number 299"));
}

#[gpui_kit::test]
async fn only_what_can_be_edited_offers_the_edit_commands(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let edits = |h: &Harness, cx: &mut TestAppContext| {
        let offered = offered(h, cx);
        let edits = ["Cut", "Copy", "Paste", "Select All"];
        edits.map(|title| offered.iter().any(|c| c.title == title))
    };
    assert_eq!(edits(&h, cx), [false; 4], "nowhere in the page");
    click(&h, cx, tabs[0], "draft");
    assert_eq!(edits(&h, cx), [true; 4]);
    server.answer("/long", scripted::Answer::frames(&long_document("/long")));
    let article = beside(&h, cx, "/long").await;
    assert_eq!(edits(&h, cx), [false, true, false, true]);
    // A row copies what is selected in it.
    let view = h
        .update(cx, |w, _| w.document_of(article).cloned())
        .unwrap();
    cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
    for title in ["Select All", "Copy"] {
        assert!(toggle_list(&h, cx, LISTS[1]));
        click_row(&h, cx, title);
    }
    assert!(
        view.read_with(cx, |d, _| d.selected_text())
            .contains("number 299")
    );
    let copied = cx.read_from_clipboard().and_then(|c| c.text());
    assert!(copied.unwrap().contains("number 299"));
    stage(&h, cx, StageMove::Solo(article));
    stage(&h, cx, StageMove::DockToBar(article));
    assert_eq!(edits(&h, cx), [false; 4], "nobody sees it");
}

/// Shows the sheet and closes it, and goes to another desk and back, all with keys.
fn sheet_and_desk(h: &Harness, cx: &mut TestAppContext, what: &str) {
    let from = active(h, cx);
    h.press(cx, "secondary-?", 1);
    assert!(is_drawn(h, cx, "shortcuts"), "{what}");
    h.press(cx, "secondary-?", 1);
    assert!(!is_drawn(h, cx, "shortcuts"), "{what}");
    h.press(cx, "secondary-2", 1);
    assert_eq!(desks(h, cx).current_index(), 1, "{what}");
    h.press(cx, "secondary-1", 1);
    assert_eq!(active(h, cx), from, "{what}");
}

/// Goes to the square on the left of the active one, which is that of `left`, and back.
fn left_and_back(h: &Harness, cx: &mut TestAppContext, left: TabKey, what: &str) {
    let from = active(h, cx);
    h.press(cx, "secondary-alt-left", 1);
    assert_eq!(active(h, cx), left, "{what}");
    h.press(cx, "secondary-alt-right", 1);
    assert_eq!(active(h, cx), from, "{what}");
}

#[gpui_kit::test]
async fn the_shortcuts_reach_the_browser_from_a_field_a_dialog_and_a_web_view(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft", "/layers"]).await;
    let [one, field, dialog] = tabs[..] else {
        panic!()
    };
    // Three beside each other, from the left.
    let beside = |tab, at| StageMove::PullToStage {
        tab,
        drop: Some((at, DropAction::Split(SplitSide::Right))),
        ratio: None,
    };
    stage(&h, cx, beside(dialog, field));

    click(&h, cx, field, "draft");
    h.press(cx, "end", 1);
    let in_page = field_with_focus(&h, cx);
    sheet_and_desk(&h, cx, "a text field");
    left_and_back(&h, cx, one, "a text field");
    assert_eq!(field_with_focus(&h, cx), in_page);
    assert_eq!(in_field(&h, cx, &in_page), ("first".to_owned(), None, 5..5));

    h.press(cx, "secondary-l", 1);
    h.types(cx, "x");
    sheet_and_desk(&h, cx, "an address");
    assert!(typing(&h, cx, field));
    let address = field_with_focus(&h, cx);
    assert_eq!(in_field(&h, cx, &address).0, "x");
    left_and_back(&h, cx, one, "an address");

    h.press(cx, "secondary-f", 1);
    h.types(cx, "first");
    left_and_back(&h, cx, one, "find");
    h.press(cx, "secondary-f", 1);
    h.types(cx, "first");
    sheet_and_desk(&h, cx, "find");

    click(&h, cx, dialog, "ask");
    assert!(focused(&h, cx, dialog, "name"));
    sheet_and_desk(&h, cx, "a dialog");
    left_and_back(&h, cx, field, "a dialog");
    assert!(draws(&h, cx, dialog, "sheet") && focused(&h, cx, dialog, "name"));
    h.press(cx, "secondary-d", 1);
    assert!(!desks(&h, cx).is_on_screen(dialog));

    let (h, views) = html_squares(cx).await;
    let [(one, _), (two, _)] = views;
    let native = native(&h, cx);
    let second = generation(&h, cx, two);
    // Alone, and with the focus of the window left in a field of its own.
    for types in [false, true] {
        if types {
            h.press(cx, "secondary-l", 1);
        }
        for (keys, there) in [("secondary-?", true), ("secondary-?", false)] {
            native.generation.set(second);
            h.press(cx, keys, 1);
            assert_eq!(is_drawn(&h, cx, "shortcuts"), there);
        }
        native.generation.set(second);
        h.press(cx, "secondary-2", 1);
        assert_eq!(desks(&h, cx).current_index(), 1);
        assert_eq!(native.generation.get(), None);
        h.press(cx, "secondary-1", 1);
        native.generation.set(second);
        h.press(cx, "secondary-alt-left", 1);
        assert_eq!(active(&h, cx), one);
        assert_eq!(native.generation.get(), None);
        stage(&h, cx, StageMove::Focus(two));
    }
}

/// An item of the application's menus is chosen with no key, and the window is not told of a click in a
/// web view: the command is for the square the user clicked in all the same.
#[gpui_kit::test]
async fn an_item_of_the_menus_is_for_the_web_view_with_the_keyboard(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let [(one, _), (two, _)] = views;
    let native = native(&h, cx);
    let first = generation(&h, cx, one);
    for title in [
        "Make Square Wider",
        "Developer Tools",
        "About This Page",
        "Keyboard Shortcuts",
        "Put Square in Bar",
    ] {
        assert_eq!(active(&h, cx), two, "{title}");
        native.generation.set(first);
        act(&h, cx, (called(title).action)());
        match title {
            "Put Square in Bar" => assert_eq!(desks(&h, cx).on_screen(), [two]),
            _ => assert_eq!(active(&h, cx), one, "{title}"),
        }
        h.press(cx, "escape", 1);
        stage(&h, cx, StageMove::Focus(two));
    }
}

/// Whether the window took `keys` before anything else could.
fn is_taken(h: &Harness, cx: &mut TestAppContext, keys: &str) -> bool {
    h.frame(cx, |w, cx| {
        let keystroke = Keystroke::parse_with_os(keys, cx.platform_info().os).unwrap();
        let taken = w.dispatch_keystroke(keystroke.clone(), cx);
        w.dispatch_event(KeyUpEvent { keystroke }.to_platform_input(), cx);
        taken
    })
}

#[gpui_kit::test]
async fn a_key_of_the_browser_s_does_nothing_in_a_page(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    click(&h, cx, tabs[0], "draft");
    let field = field_with_focus(&h, cx);
    let was = in_field(&h, cx, &field);
    // There are three desks, and no square beside this one.
    let before = desks(&h, cx);
    let nowhere = [
        "secondary-4",
        "secondary-9",
        "secondary-alt-left",
        "secondary-alt-up",
    ];
    for keys in nowhere {
        assert!(is_taken(&h, cx, keys), "{keys}");
        assert_eq!(desks(&h, cx), before, "{keys}");
        assert_eq!(in_field(&h, cx, &field), was, "{keys}");
        assert_eq!(field_with_focus(&h, cx), field, "{keys}");
    }
    for keys in [
        "secondary-?",
        "secondary-?",
        "secondary-d",
        "secondary-d",
        "secondary-2",
        "secondary-1",
    ] {
        h.press(cx, keys, 1);
    }
    assert_eq!(field_with_focus(&h, cx), field);
    assert_eq!(in_field(&h, cx, &field), was);
    assert_eq!(text(&h, cx, tabs[0], "held"), "first");
    // Of a page that has keys of its own no more.
    fixture::serve_page(&server, "/keys", "/keys", CapabilityMask::EMPTY);
    let keys = beside(&h, cx, "/keys").await;
    h.press(cx, "b", 1);
    h.until(cx, "its own key", |w, _| text_in(w, keys, "told") == "box ")
        .await;
    for key in [
        "secondary-4",
        "secondary-alt-up",
        "secondary-?",
        "escape",
        "secondary-d",
        "secondary-d",
    ] {
        h.press(cx, key, 1);
    }
    h.press(cx, "x", 1);
    h.until(cx, "the next one", |w, _| {
        let told = text_in(w, keys, "told");
        assert!(told == "box " || told == "box mark ", "{told}");
        told == "box mark "
    })
    .await;
}

#[gpui_kit::test]
async fn the_arrows_go_to_the_square_on_that_side(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let paths = ["/draft", "/tall", "/layers", "/links"];
    let (h, _) = squares(cx, &server, &paths).await;
    stage(&h, cx, StageMove::ResetBalancedGrid);
    let [a, b, c, d] = desks(&h, cx).on_screen()[..] else {
        panic!()
    };
    // Two rows of two.
    let sides = ["left", "right", "up", "down"];
    for (from, around) in [
        (a, [a, b, a, c]),
        (b, [a, b, b, d]),
        (c, [c, d, a, c]),
        (d, [c, d, b, d]),
    ] {
        for (side, to) in sides.into_iter().zip(around) {
            stage(&h, cx, StageMove::Focus(from));
            let keys = format!("secondary-alt-{side}");
            assert!(is_taken(&h, cx, &keys), "{keys} from {from}");
            drawn(&h, cx);
            assert_eq!(active(&h, cx), to, "{keys} from {from}");
        }
    }
    // From one to the next with no frame between.
    stage(&h, cx, StageMove::Focus(a));
    press_at_once(&h, cx, "secondary-alt-right");
    press_at_once(&h, cx, "secondary-alt-down");
    press_at_once(&h, cx, "secondary-alt-left");
    assert_eq!(active(&h, cx), c);
    // The other keys an arrow has are not the stage's.
    for keys in ["alt-up", "secondary-shift-alt-up", "secondary-up"] {
        h.press(cx, keys, 1);
        assert_eq!(active(&h, cx), c, "{keys}");
    }
}

/// Where the focus can be that has a use for keys: a text field of a page, a dialog that keeps Tab, a
/// document, the find field and the address. A window with a square for each of the first three, a tab in
/// the bar after them, and what brings the focus there.
pub(super) struct Places {
    pub(super) h: Harness,
    pub(super) server: scripted::Server,
    pub(super) tabs: Vec<TabKey>,
}

/// Each of them, with the path of its page and the square it is in.
pub(super) const PLACES: [(&str, &str, usize); 5] = [
    ("a field", "/draft", 0),
    ("a dialog", "/layers", 1),
    ("a document", "/long", 2),
    ("find", "/long", 2),
    ("an address", "/draft", 0),
];

impl Places {
    pub(super) async fn new(cx: &mut TestAppContext) -> Self {
        let server = scripted::Server::default();
        let (h, mut tabs) = squares(cx, &server, &["/draft", "/layers"]).await;
        server.answer("/long", scripted::Answer::frames(&long_document("/long")));
        tabs.push(beside(&h, cx, "/long").await);
        fixture::serve_page(&server, "/tall", "/tall", CapabilityMask::EMPTY);
        tabs.push(beside(&h, cx, "/tall").await);
        stage(&h, cx, StageMove::DockToBar(tabs[3]));
        click(&h, cx, tabs[1], "ask");
        Self { h, server, tabs }
    }

    /// Brings the focus to `place`, which has it in its tab: that.
    pub(super) fn go(&self, cx: &mut TestAppContext, (what, _, at): (&str, &str, usize)) -> TabKey {
        let (h, tab) = (&self.h, self.tabs[at]);
        stage(h, cx, StageMove::Focus(tab));
        match what {
            "a field" => {
                click(h, cx, tab, "draft");
                h.press(cx, "end", 1);
            }
            "a dialog" => {}
            "a document" => {
                let words = in_square(h, cx, tab, |s, _| s.find("page").bounds()).center();
                press_at(h, cx, words);
            }
            "find" => {
                h.press(cx, "secondary-f", 1);
                h.types(cx, "number");
            }
            // It may be half typed from the last time.
            _ => {
                h.press(cx, "escape", 1);
                h.press(cx, "secondary-l", 1);
                h.types(cx, "x");
            }
        }
        assert!(self.is_there(cx, what), "{what}");
        tab
    }

    /// Whether it still has the focus and holds what it held.
    fn is_there(&self, cx: &mut TestAppContext, what: &str) -> bool {
        let (h, tabs) = (&self.h, &self.tabs);
        rest(h, cx);
        let holds = |cx: &mut TestAppContext, text: &str| {
            let field = field_with_focus(h, cx);
            in_field(h, cx, &field).0 == text
        };
        match what {
            "a field" => holds(cx, "first") && focused(h, cx, tabs[0], "draft"),
            "a dialog" => focused(h, cx, tabs[1], "name"),
            "a document" => {
                let view = h.update(cx, |w, _| w.document_of(tabs[2]).cloned());
                h.frame(cx, |w, cx| {
                    use gpui_kit::Focusable as _;
                    view.unwrap().focus_handle(cx).is_focused(w)
                })
            }
            "find" => finds(h, cx),
            // All of it was selected as its field opened.
            _ => typing(h, cx, tabs[0]) && holds(cx, "x"),
        }
    }
}

/// Where the squares are and the gutters between them, whichever tab each is of.
fn arranged(h: &Harness, cx: &mut TestAppContext) -> String {
    drawn(h, cx);
    let layout = h.update(cx, |w, _| w.stage_layout().clone());
    let mut squares: Vec<String> = layout.rects.values().map(|r| format!("{r:?}")).collect();
    squares.sort();
    format!("{squares:?} {:?}", layout.gutters)
}

#[gpui_kit::test]
async fn control_and_tab_go_along_the_bar_wherever_the_focus_is(cx: &mut TestAppContext) {
    let places = Places::new(cx).await;
    let (h, tabs) = (&places.h, &places.tabs);
    let ways = [
        ("ctrl-tab", "ctrl-shift-tab"),
        ("ctrl-pagedown", "ctrl-pageup"),
    ];
    for place in PLACES {
        for (next, previous) in ways {
            for (there, back, to) in [(next, previous, 1), (previous, next, 3)] {
                let (what, _, at) = place;
                let from = places.go(cx, place);
                let to = tabs[(at + to) % tabs.len()];
                let was = desks(h, cx);
                let lies = arranged(h, cx);
                assert!(is_taken(h, cx, there), "{there} from {what}");
                drawn(h, cx);
                assert_eq!(active(h, cx), to, "{there} from {what}");
                assert_eq!(arranged(h, cx), lies);
                // A docked one is where that one was, and that one is in the bar.
                let on_screen = desks(h, cx).on_screen();
                let docked = !was.is_on_screen(to);
                let expected = was.on_screen().into_iter();
                let expected = expected.map(|t| if docked && t == from { to } else { t });
                assert!(expected.eq(on_screen), "{there} from {what}");
                h.press(cx, back, 1);
                assert_eq!(desks(h, cx).on_screen(), was.on_screen());
                assert_eq!(active(h, cx), from, "{back} to {what}");
                if what != "an address" || docked {
                    assert!(places.is_there(cx, what), "{what}");
                }
            }
        }
        let is_open = ["an address", "find"].contains(&place.0);
        h.press(cx, "escape", usize::from(is_open));
    }
    assert_eq!(text(h, cx, tabs[0], "held"), "first");
}

/// A text field binds some of these on some platforms. What it would do with one here is to open a tab.
#[gpui_kit::test]
async fn no_field_has_a_key_that_is_the_browser_s_and_no_page_can_name(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    let press = |cx: &mut TestAppContext, keys: &str| {
        stage(&h, cx, StageMove::Focus(one));
        assert!(focused(&h, cx, one, "draft"));
        h.press(cx, keys, 1);
        active(&h, cx)
    };
    click(&h, cx, one, "draft");
    let all = [
        "ctrl-tab",
        "ctrl-pageup",
        "secondary-alt-right",
        "f12",
        "secondary-alt-enter",
    ];
    cx.update(|cx| {
        let field = KeyBindingContextPredicate::parse("Input").ok().map(Rc::new);
        let own = |keys: &str, cx: &App| {
            let binding = KeyBinding::load(keys, Box::new(NewTab), field.clone(), false, None, cx);
            binding.expect("a key")
        };
        let all: Vec<KeyBinding> = all.iter().map(|keys| own(keys, cx)).collect();
        cx.bind_keys(all);
        cx.bind_keys([own("ctrl-shift-1", cx)]);
    });
    for (keys, to) in all.into_iter().zip([two, two, two, one, one]) {
        assert_eq!(press(cx, keys), to, "{keys}");
        assert_eq!(desks(&h, cx).current().len(), 2, "{keys}");
    }
    let new = press(cx, "ctrl-shift-1");
    assert!(new != one && new != two, "it has the keys that are not");
}

/// A key held down comes again and again, with a frame between or without.
#[gpui_kit::test]
async fn a_key_held_down_goes_on_along_the_bar(cx: &mut TestAppContext) {
    use gpui_kit::KeyDownEvent;
    let server = scripted::Server::default();
    let paths = ["/draft", "/tall", "/layers", "/links", "/counter"];
    let (h, tabs) = squares(cx, &server, &paths).await;
    // The fifth square took the place of the first.
    assert_eq!(desks(&h, cx).on_screen().len(), 4);
    stage(&h, cx, StageMove::Focus(tabs[1]));
    let lies = arranged(&h, cx);
    let hold = |h: &Harness, cx: &mut TestAppContext, times: usize| {
        let held = cx.update_window(h.window, |_, w, cx| {
            for n in 0..times {
                let event = KeyDownEvent {
                    keystroke: Keystroke::parse("ctrl-tab").unwrap(),
                    is_held: n > 0,
                    prefer_character_input: false,
                };
                w.dispatch_event(event.to_platform_input(), cx);
            }
        });
        held.expect("the window is open");
        drawn(h, cx);
    };
    let mut at = 1;
    for times in [1, 4, 7] {
        hold(&h, cx, times);
        at = (at + times) % tabs.len();
        assert_eq!(active(&h, cx), tabs[at], "after {times}");
        assert_eq!(arranged(&h, cx), lies);
    }
    // With an empty stage the next one comes alone; in a narrow window it is the one that shows.
    while let Some(tab) = desks(&h, cx).on_screen().first() {
        stage(&h, cx, StageMove::DockToBar(*tab));
    }
    let next = (tabs.iter().position(|t| *t == active(&h, cx)).unwrap() + 1) % tabs.len();
    hold(&h, cx, 1);
    assert_eq!(desks(&h, cx).on_screen(), [tabs[next]]);
    stage(&h, cx, StageMove::Spread);
    resize(&h, cx, 500., 700.);
    for n in 1..=tabs.len() {
        hold(&h, cx, 1);
        assert_eq!(desks(&h, cx).on_screen(), [tabs[(next + n) % tabs.len()]]);
    }
}

/// What a key does that a second press of it undoes is done once, however long it is held down.
#[gpui_kit::test]
async fn a_key_that_goes_there_and_back_does_so_once_while_it_is_held(cx: &mut TestAppContext) {
    use gpui_kit::KeyDownEvent;
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/draft", "/tall"]).await;
    let mut last = String::new();
    for keys in [
        "secondary-d",
        "secondary-?",
        "secondary-alt-i",
        "f12",
        "secondary-alt-enter",
    ] {
        let os = cx.update(|cx| cx.platform_info().os);
        let keystroke = Keystroke::parse_with_os(keys, os).unwrap();
        let down = |h: &Harness, cx: &mut TestAppContext, is_held: bool| {
            let event = KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held,
                prefer_character_input: false,
            };
            let result = cx.update_window(h.window, |_, w, cx| {
                w.dispatch_event(event.to_platform_input(), cx)
            });
            assert!(!result.expect("the window is open").propagate, "{keys}");
            drawn(h, cx);
            let open = [is_drawn(h, cx, "shortcuts"), is_drawn(h, cx, "devtools")];
            format!("{:?} {open:?}", desks(h, cx).on_screen())
        };
        let up = |h: &Harness, cx: &mut TestAppContext| {
            let keystroke = keystroke.clone();
            h.frame(cx, |w, cx| {
                w.dispatch_event(KeyUpEvent { keystroke }.to_platform_input(), cx);
            });
        };
        let there = down(&h, cx, false);
        assert_ne!(there, last, "{keys}");
        // A platform says of a repetition that it is one, or tells no release before it.
        for is_held in [
            true,
            true,
            cfg!(target_os = "macos"),
            cfg!(target_os = "macos"),
        ] {
            assert_eq!(down(&h, cx, is_held), there, "{keys}");
        }
        up(&h, cx);
        assert_eq!(down(&h, cx, true), there, "{keys}: it says so itself");
        up(&h, cx);
        let back = down(&h, cx, false);
        assert_ne!(back, there, "{keys}");
        up(&h, cx);
        last = back;
    }
}

/// A key that a page has for itself does what it is for once for each press, and so does the one that opens a
/// link of a page beside it.
#[gpui_kit::test]
async fn a_key_of_a_page_counts_once_while_it_is_held(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/keys", "/links"]).await;
    let [keys, links] = tabs[..] else { panic!() };
    let holds = |h: &Harness, cx: &mut TestAppContext, key: &str| {
        // A platform says of a repetition that it is one, or tells no release before it.
        for is_held in [
            false,
            true,
            cfg!(target_os = "macos"),
            cfg!(target_os = "macos"),
        ] {
            h.frame(cx, |w, cx| w.key_down(key, is_held, cx));
            drawn(h, cx);
        }
        h.frame(cx, |w, cx| w.key_up(key, cx));
    };
    // It hears of one key after the other: once it was told of the last one, it was told all there was.
    for (key, does, flies) in [
        ("b", "box ", false),
        ("secondary-enter", "send ", false),
        ("b", "box ", true),
    ] {
        stage(&h, cx, StageMove::Focus(keys));
        if flies {
            // It has the square land first.
            stage(&h, cx, StageMove::DockToBar(keys));
            begin(&h, cx, pull(keys));
            turn(&h, cx, 100);
        }
        let was = text(&h, cx, keys, "told");
        holds(&h, cx, key);
        h.press(cx, "x", 1);
        h.until(cx, "the last one", |w, _| {
            let told = text_in(w, keys, "told");
            told.len() > was.len() && told.ends_with("mark ")
        })
        .await;
        let now = text(&h, cx, keys, "told");
        assert_eq!(now, format!("{was}{does}mark "), "{key}, {flies}");
    }
    server.answer("/b", scripted::Answer::frames(&long_document("/b")));
    stage(&h, cx, StageMove::Focus(links));
    while !focused(&h, cx, links, "next") {
        h.press(cx, "tab", 1);
    }
    holds(&h, cx, "secondary-enter");
    assert_eq!(desks(&h, cx).current().tabs().count(), 3);
}

/// Its release goes to nobody where the page left out what had the focus: then it does not come any more.
#[gpui_kit::test]
async fn a_key_counts_again_that_was_let_go_of_unheard(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/keys"]).await;
    let keys = tabs[0];
    let goes_down = |h: &Harness, cx: &mut TestAppContext, after: u64, is_held: bool| {
        turn(h, cx, after);
        // A platform says of a repetition that it is one, or tells no release before it.
        let is_held = is_held && cfg!(target_os = "macos");
        h.frame(cx, |w, cx| w.key_down("b", is_held, cx));
        drawn(h, cx);
    };
    // Held for longer than that, and slow to begin. Then let go of, and pressed again.
    goes_down(&h, cx, 0, false);
    for after in [1900, 500, 30, 30, 1900] {
        goes_down(&h, cx, after, true);
    }
    goes_down(&h, cx, 2100, false);
    h.frame(cx, |w, cx| w.key_up("b", cx));
    h.press(cx, "x", 1);
    h.until(cx, "the last one", |w, _| {
        text_in(w, keys, "told").ends_with("mark ")
    })
    .await;
    assert_eq!(text(&h, cx, keys, "told"), "box box mark ");
}

/// Its release is another window's when the user left this one with the key down.
#[gpui_kit::test]
async fn a_key_counts_again_after_the_window_was_left_with_it_down(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/keys"]).await;
    let goes_down = |h: &Harness, cx: &mut TestAppContext, key: &str| {
        h.frame(cx, |w, cx| w.key_down(key, false, cx));
        drawn(h, cx);
    };
    let leaves_and_comes_back = |h: &Harness, cx: &mut TestAppContext| {
        VisualTestContext::from_window(h.window, cx).deactivate_window();
        let back = cx.update_window(h.window, |_, w, _| w.activate_window());
        back.expect("the window is open");
        cx.run_until_parked();
    };
    for shown in [true, false] {
        goes_down(&h, cx, "f12");
        assert_eq!(is_drawn(&h, cx, "devtools"), shown);
        leaves_and_comes_back(&h, cx);
    }
    // One of a page's too.
    goes_down(&h, cx, "b");
    leaves_and_comes_back(&h, cx);
    goes_down(&h, cx, "b");
    h.until(cx, "both", |w, _| text_in(w, tabs[0], "told") == "box box ")
        .await;
}

#[gpui_kit::test]
async fn a_step_along_the_bar_closes_an_overlay_as_every_command_does(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    for list in LISTS {
        // There is no other tab: nothing comes of it.
        assert!(toggle_list(&h, cx, list));
        for keys in [
            "ctrl-tab",
            "ctrl-pageup",
            "secondary-shift-t",
            "secondary-alt-enter",
        ] {
            h.press(cx, keys, 1);
            assert!(in_overlay(&h, cx), "{keys}");
        }
        h.press(cx, "escape", 1);
    }
    fixture::serve_page(&server, "/tall", "/tall", CapabilityMask::EMPTY);
    let two = beside(&h, cx, "/tall").await;
    for list in LISTS {
        for (keys, to) in [("ctrl-tab", tabs[0]), ("ctrl-pagedown", two)] {
            assert!(toggle_list(&h, cx, list));
            h.press(cx, keys, 1);
            assert!(!in_overlay(&h, cx), "{keys}");
            assert_eq!(active(&h, cx), to, "{keys}");
        }
    }
    assert!(toggle_list(&h, cx, LISTS[1]));
    let row = says(called("Previous Tab"), cx);
    assert!(rows(&h, cx).contains(&row));
    click_row(&h, cx, "Previous Tab");
    assert_eq!(active(&h, cx), tabs[0]);
}

#[gpui_kit::test]
async fn the_keys_that_have_a_function_work_wherever_the_focus_is(cx: &mut TestAppContext) {
    let places = Places::new(cx).await;
    let h = &places.h;
    let devtools = |cx: &mut TestAppContext| h.update(cx, |w, _| w.devtools().is_open());
    for place in PLACES {
        let (what, path, _) = place;
        let tab = places.go(cx, place);
        for there in [true, false] {
            assert!(is_taken(h, cx, "f12"), "{what}");
            assert_eq!(devtools(cx), there, "{what}");
            assert!(places.is_there(cx, what), "{what}");
        }
        match path {
            "/long" => {
                let page = scripted::Answer::frames(&long_document(path));
                places.server.answer(path, page);
            }
            _ => fixture::serve_page(&places.server, path, path, CapabilityMask::EMPTY),
        }
        let asked = places.server.requests_to(path);
        assert!(is_taken(h, cx, "f5"), "{what}");
        assert_eq!(places.server.requests_to(path), asked + 1, "{what}");
        h.ready(cx).await;
        assert_eq!(active(h, cx), tab);
        if what == "a dialog" {
            // It was the page's.
            assert!(!draws(h, cx, tab, "sheet"));
        }
    }
    // A key that none of them has a use for goes on.
    assert!(!is_taken(h, cx, "f7") && !is_taken(h, cx, "shift-f5"));
}

#[gpui_kit::test]
async fn control_alt_and_enter_is_for_one_square_alone_and_all_of_them(cx: &mut TestAppContext) {
    let places = Places::new(cx).await;
    let (h, tabs) = (&places.h, &places.tabs);
    for place in PLACES {
        let (what, _, _) = place;
        let tab = places.go(cx, place);
        let was = desks(h, cx).current().tree().cloned();
        assert!(is_taken(h, cx, "secondary-alt-enter"), "{what}");
        drawn(h, cx);
        assert_eq!(desks(h, cx).on_screen(), [tab], "{what}");
        assert!(places.is_there(cx, what), "{what}");
        h.press(cx, "secondary-alt-enter", 1);
        // As they were, and not the one that is in the bar.
        assert_eq!(desks(h, cx).current().tree(), was.as_ref(), "{what}");
        assert!(!desks(h, cx).is_on_screen(tabs[3]), "{what}");
        assert_eq!(active(h, cx), tab, "{what}");
        assert!(places.is_there(cx, what), "{what}");
        h.press(
            cx,
            "escape",
            usize::from(what == "an address" || what == "find"),
        );
    }
    assert_eq!(
        text(h, cx, tabs[0], "held"),
        "first",
        "no Enter was the field's"
    );
    // Of a page that has the key without `alt` for itself.
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/keys"]).await;
    let told = text(&h, cx, tabs[1], "told");
    h.press(cx, "secondary-alt-enter", 1);
    assert_eq!(desks(&h, cx).on_screen(), [tabs[1]]);
    h.press(cx, "secondary-enter", 1);
    h.until(cx, "its own key", |w, _| {
        text_in(w, tabs[1], "told") != told
    })
    .await;
    assert_eq!(desks(&h, cx).on_screen(), [tabs[1]]);
    // An empty stage has no active square.
    stage(&h, cx, StageMove::DockToBar(tabs[1]));
    h.press(cx, "secondary-alt-enter", 1);
    assert!(desks(&h, cx).on_screen().is_empty());
}

/// A web view has the keyboard, and the window has its own focus in a field of its own or in none: the
/// key is for the page the user sees and types to.
#[gpui_kit::test]
async fn the_keys_everybody_knows_work_from_a_web_view(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let [(one, first), (two, _)] = views;
    let native = native(&h, cx);
    let of_first = generation(&h, cx, one);
    for types in [false, true] {
        stage(&h, cx, StageMove::Focus(two));
        if types {
            h.press(cx, "secondary-l", 1);
        }
        for (keys, to) in [("ctrl-tab", two), ("ctrl-pageup", two)] {
            native.generation.set(of_first);
            h.press(cx, keys, 1);
            assert_eq!(active(&h, cx), to, "{keys}: from the one with the keyboard");
            assert_eq!(native.generation.get(), None);
        }
        native.generation.set(of_first);
        h.press(cx, "f12", 1);
        assert_eq!(active(&h, cx), one);
        assert!(h.update(cx, |w, _| w.devtools().is_open()));
        h.press(cx, "f12", 1);
        native.generation.set(of_first);
        h.press(cx, "secondary-alt-enter", 1);
        assert_eq!(desks(&h, cx).on_screen(), [one]);
        h.press(cx, "secondary-alt-enter", 1);
    }
    assert!(!first.is_closed());
}

/// A window whose stage is empty, and the tab that is in its bar: a page that was gone to from another
/// one, and back.
async fn emptied(cx: &mut TestAppContext, server: &scripted::Server) -> (Harness, TabKey) {
    let (h, tabs) = squares(cx, server, &["/draft"]).await;
    for path in ["/tall", "/layers"] {
        fixture::serve_page(server, path, path, CapabilityMask::EMPTY);
        go(&h, cx, path);
        h.ready(cx).await;
    }
    fixture::serve_page(server, "/tall", "/tall", CapabilityMask::EMPTY);
    h.press(cx, "secondary-[", 1);
    h.ready(cx).await;
    empty_stage(&h, cx, tabs[0]);
    (h, tabs[0])
}

#[gpui_kit::test]
async fn a_command_for_a_page_brings_the_tab_of_an_empty_stage_on_it_first(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let (h, one) = emptied(cx, &server).await;
    let empties = |h: &Harness, cx: &mut TestAppContext| {
        empty_stage(h, cx, one);
    };
    let shows = |h: &Harness, cx: &mut TestAppContext, what: &str| {
        drawn(h, cx);
        assert_eq!(desks(h, cx).on_screen(), [one], "{what}");
    };
    let path = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, _| w.active().address().map(|a| a.path.clone()))
    };
    for (title, to) in [
        ("Back", "/draft"),
        ("Forward", "/tall"),
        ("Reload", "/tall"),
    ] {
        fixture::serve_page(&server, to, to, CapabilityMask::EMPTY);
        h.press(cx, called(title).keys[0], 1);
        shows(&h, cx, title);
        h.ready(cx).await;
        assert_eq!(path(&h, cx).as_deref(), Some(to), "{title}");
        empties(&h, cx);
    }
    h.press(cx, "secondary-l", 1);
    shows(&h, cx, "Open Address");
    assert!(typing(&h, cx, one));
    h.types(cx, "x");
    let field = field_with_focus(&h, cx);
    assert_eq!(in_field(&h, cx, &field).0, "x");
    h.press(cx, "escape", 1);
    empties(&h, cx);
    h.press(cx, "secondary-f", 1);
    shows(&h, cx, "Find");
    assert!(finds(&h, cx));
    h.types(cx, "x");
    assert_eq!(
        query(&h, cx).as_deref(),
        Some("x"),
        "its field has the focus"
    );
    empties(&h, cx);
    act(&h, cx, (called("About This Page").action)());
    shows(&h, cx, "About This Page");
    assert!(popover(&h, cx));
    // From the sheet too.
    h.press(cx, "escape", 1);
    empties(&h, cx);
    assert!(toggle_list(&h, cx, LISTS[1]));
    click_row(&h, cx, "Open Address");
    shows(&h, cx, "its row");
    assert!(typing(&h, cx, one) && !in_overlay(&h, cx));
}

#[gpui_kit::test]
async fn nothing_is_closed_or_stopped_that_nobody_sees(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, one) = emptied(cx, &server).await;
    let (answer, _body) = scripted::Answer::fed();
    server.answer("/next", answer);
    h.update(cx, |w, cx| w.open_address(ORIGIN, "/next", cx));
    let loads = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, _| {
            let tab = w.tabs().tab(one).expect("it is there");
            matches!(tab.load_state(), LoadState::Loading { .. })
        })
    };
    assert!(loads(&h, cx));
    for title in ["Close Tab", "Stop"] {
        assert!(!offered(&h, cx).iter().any(|c| c.title == title));
        h.press(cx, called(title).keys[0], 1);
        act(&h, cx, (called(title).action)());
        assert!(loads(&h, cx), "{title}");
    }
    assert!(desks(&h, cx).on_screen().is_empty());
    // On the stage they are for it.
    h.press(cx, "secondary-d", 1);
    assert_eq!(desks(&h, cx).on_screen(), [one]);
    h.press(cx, "secondary-.", 1);
    assert!(!loads(&h, cx));
    h.press(cx, "secondary-w", 1);
    assert!(h.update(cx, |w, _| w.tabs().tab(one).is_none()));
}

/// Has the window do each command that changes the desks, from its row in the sheet while that is in sight:
/// the desks change exactly when it was offered. But for the one whose key brings a square back where none is
/// to be put away.
fn walk(h: &Harness, cx: &mut TestAppContext, from: &str) {
    for command in COMMANDS {
        let action = (command.action)();
        let of_stage = action.as_any().is::<OnStage>();
        if !of_stage && !["New Tab", "Close Tab"].contains(&command.title) {
            continue;
        }
        let was = desks(h, cx);
        let is_offered = offered(h, cx).iter().any(|c| c.title == command.title);
        assert!(toggle_list(h, cx, LISTS[1]));
        let in_sight = h.frame(cx, |w, _| {
            let list = w.find(LISTS[1].1).bounds();
            let row = w.try_find(row(command.title));
            row.is_some_and(|row| row.visible() && list.contains(&row.bounds().center()))
        });
        let brings_back = !in_sight
            && command.title == "Put Square in Bar"
            && was.current().squares().len() < 2
            && was.bring_back_last().is_some();
        let does = is_offered || brings_back;
        if in_sight {
            click_row(h, cx, command.title);
        } else {
            act(h, cx, action);
        }
        if h.update(cx, |w, _| w.composer_open()) {
            // It is left on a desk that was empty.
            leave_composer(h, cx);
        } else {
            assert_eq!(in_overlay(h, cx), !does, "{} from {from}", command.title);
            h.press(cx, "escape", 1);
        }
        let done = desks(h, cx) != was;
        assert_eq!(done, does, "{} from {from}", command.title);
        assert!(!(is_offered && brings_back));
    }
}

#[gpui_kit::test]
async fn what_is_offered_is_done_and_what_is_not_does_nothing(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall", "/layers", "/links"]).await;
    walk(&h, cx, "four squares");
    stage(&h, cx, StageMove::SwitchDesk(0));
    stage(&h, cx, StageMove::Solo(tabs[0]));
    walk(&h, cx, "one square");
    stage(&h, cx, StageMove::SwitchDesk(0));
    while let Some(tab) = desks(&h, cx).on_screen().first() {
        stage(&h, cx, StageMove::DockToBar(*tab));
    }
    walk(&h, cx, "an empty stage");
    for mode in [MobileStageMode::OneUp, MobileStageMode::TwoUpSplit] {
        stage(&h, cx, StageMove::SwitchDesk(0));
        stage(&h, cx, StageMove::SetMobileMode(mode));
        resize(&h, cx, 500., 700.);
        walk(&h, cx, "a narrow window");
        resize(&h, cx, 1000., 700.);
    }
    add_desks(&h, cx, 9);
    walk(&h, cx, "nine desks");
}

/// Back, forward and reload are offered where there is somewhere to go. Their keys leave what is open, and
/// the tab of an empty stage in the bar, where there is not.
#[gpui_kit::test]
async fn a_page_is_gone_to_only_where_there_is_one(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    fixture::serve_module(&server);
    let titles = ["Back", "Forward", "Reload"];
    let check = |h: &Harness, cx: &mut TestAppContext, expected: [bool; 3], what: &str| {
        let offered = offered(h, cx);
        let is_offered = titles.map(|title| offered.iter().any(|c| c.title == title));
        assert_eq!(is_offered, expected, "{what}");
        let tab = active(h, cx);
        for (title, _) in titles.iter().zip(expected).filter(|(_, offered)| !offered) {
            for keys in called(title).keys {
                assert!(toggle_list(h, cx, LISTS[1]));
                h.press(cx, keys, 1);
                assert!(in_overlay(h, cx), "{keys}, {what}");
                h.press(cx, "escape", 1);
                empty_stage(h, cx, tab);
                h.press(cx, keys, 1);
                assert!(desks(h, cx).on_screen().is_empty(), "{keys}, {what}");
                stage(h, cx, StageMove::Spread);
            }
        }
    };
    let goes = async |h: &Harness, cx: &mut TestAppContext, path: &str| {
        fixture::serve_page(&server, path, path, CapabilityMask::EMPTY);
        go(h, cx, path);
        h.ready(cx).await;
        drawn(h, cx);
    };
    check(&h, cx, [false; 3], "a blank tab");
    goes(&h, cx, "/draft").await;
    check(&h, cx, [false, false, true], "its first page");
    goes(&h, cx, "/tall").await;
    check(&h, cx, [true, false, true], "its second page");
    fixture::serve_page(&server, "/draft", "/draft", CapabilityMask::EMPTY);
    h.press(cx, "secondary-[", 1);
    h.ready(cx).await;
    check(&h, cx, [false, true, true], "back on the first");
}

/// A command closes what lies over the squares and does what it does without it; one that cannot be done
/// leaves it.
#[gpui_kit::test]
async fn a_command_closes_the_overlay_that_is_open(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    let open = |h: &Harness, cx: &mut TestAppContext, n: usize| {
        match LISTS.get(n) {
            Some(list) => assert!(toggle_list(h, cx, *list)),
            None => {
                toggle(h, cx);
                assert!(popover(h, cx));
            }
        }
        assert!(in_overlay(h, cx));
    };
    for n in 0..3 {
        for keys in [
            "secondary-4",
            "secondary-.",
            "secondary-1",
            "secondary-alt-up",
        ] {
            open(&h, cx, n);
            let was = desks(&h, cx);
            h.press(cx, keys, 1);
            assert!(in_overlay(&h, cx), "{keys}");
            assert_eq!(desks(&h, cx), was);
            h.press(cx, "escape", 1);
        }
        // Where the focus was has it, and what the command does is seen.
        click(&h, cx, two, "field");
        open(&h, cx, n);
        h.press(cx, "secondary-alt-left", 1);
        assert_eq!(active(&h, cx), one);
        open(&h, cx, n);
        h.press(cx, "secondary-alt-right", 1);
        assert_eq!(active(&h, cx), two);
        assert!(!in_overlay(&h, cx) && focused(&h, cx, two, "field"));
        open(&h, cx, n);
        h.press(cx, "secondary-2", 1);
        assert_eq!(desks(&h, cx).current_index(), 1);
        // It is empty, and the composer is there in its place.
        leave_composer(&h, cx);
        assert!(!in_overlay(&h, cx));
        open(&h, cx, n);
        h.press(cx, "secondary-1", 1);
        assert!(!in_overlay(&h, cx) && focused(&h, cx, two, "field"));
        open(&h, cx, n);
        act(&h, cx, (called("Developer Tools").action)());
        assert!(h.update(cx, |w, _| w.devtools().is_open()));
        assert!(!in_overlay(&h, cx));
        h.press(cx, "secondary-alt-i", 1);
        // Another overlay takes the place of this one.
        open(&h, cx, n);
        h.press(cx, "secondary-?", 1);
        assert_eq!(is_drawn(&h, cx, "shortcuts"), n != 1);
        assert_eq!(in_overlay(&h, cx), n != 1);
        assert!(!is_drawn(&h, cx, "menu") && !popover_is(&h, cx));
        h.press(cx, "escape", 1);
    }
    // The focus is back before the command does anything, for what that gives it to comes after.
    let back_at_once = |h: &Harness, cx: &mut TestAppContext| {
        let back = cx.update_window(h.window, |_, w, cx| {
            let key = Keystroke::parse_with_os("secondary-r", cx.platform_info().os);
            w.dispatch_keystroke(key.unwrap(), cx);
            active_focus_trap(w, cx).is_none()
        });
        assert!(back.expect("the window is open"));
    };
    open(&h, cx, 0);
    back_at_once(&h, cx);
    stage(&h, cx, StageMove::DockToBar(one));
    stage(&h, cx, StageMove::DockToBar(two));
    open(&h, cx, 0);
    back_at_once(&h, cx);
    stage(&h, cx, StageMove::Spread);
    // The row of the sheet closes it, as its key does.
    open(&h, cx, 1);
    click_row(&h, cx, "Keyboard Shortcuts");
    assert!(!is_drawn(&h, cx, "shortcuts"));
    open(&h, cx, 0);
    click_row(&h, cx, "Keyboard Shortcuts");
    assert!(is_drawn(&h, cx, "shortcuts") && in_overlay(&h, cx));
    click_row(&h, cx, "About This Page");
    assert!(popover(&h, cx) && in_overlay(&h, cx));
}

/// Whether the engine popover is drawn.
fn popover_is(h: &Harness, cx: &mut TestAppContext) -> bool {
    is_drawn(h, cx, "engine-info")
}

#[gpui_kit::test]
async fn a_command_turns_the_look_round(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/draft"]).await;
    for (keyboard, title, look) in [
        (false, "Light Look", Look::Light),
        (true, "Dark Look", Look::Dark),
    ] {
        assert!(toggle_list(&h, cx, LISTS[0]));
        if keyboard {
            while row_with_focus(&h, cx).as_deref() != Some(title) {
                h.press(cx, "down", 1);
            }
            h.press(cx, "space", 1);
        } else {
            click_row(&h, cx, title);
        }
        assert_eq!(h.update(cx, |w, _| w.look()), look);
        assert!(!in_overlay(&h, cx));
    }
}

/// Where the element `id` is, and whether all of it is in the window.
fn whole(h: &Harness, cx: &mut TestAppContext, id: &'static str) -> Bounds<Pixels> {
    drawn(h, cx);
    h.frame(cx, |w, _| {
        let window = Bounds::new(Point::default(), w.bounds().size);
        let at = w.find(id).bounds();
        assert_eq!(at, at.intersect(&window), "{id}");
        at
    })
}

#[gpui_kit::test]
async fn every_row_can_be_reached_in_a_short_window(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    for (action, id) in LISTS {
        // The menu has fewer rows, and less of the window.
        resize(&h, cx, 500., if id == "menu" { 200. } else { 300. });
        assert!(toggle_list(&h, cx, (action, id)));
        let panel = whole(&h, cx, id);
        assert!(panel.size.height > px(120.), "{id}: {panel:?}");
        let rows = rows(&h, cx);
        // Each in turn, there and back, is all in sight.
        let in_sight = |h: &Harness, cx: &mut TestAppContext, says: &String| {
            let mut rows = drawn_rows(h, cx).into_iter();
            let row = rows.find(|row| row.focused).expect("one has the focus");
            assert_eq!(&row.says, says);
            assert!(
                row.at.top() >= panel.top() && row.at.bottom() <= panel.bottom(),
                "{says}"
            );
        };
        for row in &rows {
            h.press(cx, "down", 1);
            in_sight(&h, cx, row);
        }
        for row in rows.iter().rev().skip(1) {
            h.press(cx, "shift-tab", 1);
            in_sight(&h, cx, row);
        }
        // The wheel takes them by, and the row with the focus stays out of sight then.
        h.frame(cx, |w, cx| {
            let delta = gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-2000.)));
            w.scroll(id, delta, cx);
        });
        let now = drawn_rows(&h, cx);
        let focused = now.iter().find(|row| row.focused);
        assert_eq!(focused.map(|row| &row.says), rows.first());
        assert!(focused.unwrap().at.top() < panel.top());
        // As the keys do that scroll a page, for there are lines that cannot have the focus.
        let top = |h: &Harness, cx: &mut TestAppContext| drawn_rows(h, cx)[0].at.top();
        let end = top(&h, cx);
        h.press(cx, "secondary-up", 1);
        let start = top(&h, cx);
        assert!(start > panel.top() && start > end);
        h.press(cx, "pagedown", 1);
        assert!(top(&h, cx) < start);
        h.press(cx, "pageup", 1);
        assert_eq!(top(&h, cx), start);
        // These two go to the first and to the last row of a menu, and leave the focus in the sheet.
        for (keys, to, row) in [
            ("secondary-down", end, rows.first()),
            ("secondary-up", start, rows.first()),
            ("end", end, rows.last()),
            ("home", start, rows.first()),
        ] {
            h.press(cx, keys, 1);
            assert_eq!(top(&h, cx), to, "{keys}");
            let row = if id == "menu" { row } else { rows.first() };
            assert_eq!(row_with_focus(&h, cx).as_ref(), row, "{keys}");
        }
        h.press(cx, "pagedown", 1);
        let on = top(&h, cx);
        h.press(cx, "shift-space", 1);
        assert_eq!(top(&h, cx), start);
        // With more held they are other keys, and neither the lines nor the focus go anywhere.
        let row = row_with_focus(&h, cx);
        assert!(row.is_some());
        for keys in [
            "shift-pagedown",
            "secondary-end",
            "secondary-shift-down",
            "shift-down",
            "alt-down",
            "shift-up",
        ] {
            h.press(cx, keys, 1);
            assert_eq!(top(&h, cx), start, "{keys}");
            assert_eq!(row_with_focus(&h, cx), row, "{keys}");
        }
        h.press(cx, "end", 1);
        if id == "shortcuts" {
            let last = h.frame(cx, |w, _| w.find("pointer-open-a-menu").bounds());
            assert!(
                last.top() > panel.top() && last.bottom() < panel.bottom(),
                "{last:?}"
            );
        }
        h.press(cx, "escape", 1);
        // It begins at the top each time. No row has the focus yet, for Space to press.
        assert!(toggle_list(&h, cx, (action, id)));
        assert_eq!(top(&h, cx), start);
        h.press(cx, "space", 1);
        assert_eq!(top(&h, cx), on);
        assert!(in_overlay(&h, cx));
        assert!(!toggle_list(&h, cx, (action, id)));
    }
    // One far down does what it is for.
    assert!(toggle_list(&h, cx, LISTS[1]));
    h.press(cx, "up", 2);
    let one = row_with_focus(&h, cx);
    assert_eq!(one.as_deref(), Some("New Desk"));
    h.press(cx, "enter", 1);
    assert_eq!(desks(&h, cx).all().len(), 4);
    assert!(!desks(&h, cx).is_on_screen(tabs[0]));
}

/// What cannot be done now stays where it is, and is no button: it is faint, the keys pass it by, the
/// pointer changes nothing on it, and a click does nothing, not even close what it is in.
#[gpui_kit::test]
async fn a_row_of_what_cannot_be_done_is_no_button(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/draft"]).await;
    // All of the sheet is in sight.
    resize(&h, cx, 1000., 900.);
    for (list, of_none) in LISTS.into_iter().zip([
        &["Make Squares Equal", "Compare the Answers"][..],
        &[
            "Forward",
            "Go to the Square Above",
            "Desk 1",
            "Unlock Square",
        ],
    ]) {
        assert!(toggle_list(&h, cx, list));
        let (all, can) = (all_rows(&h, cx), rows(&h, cx));
        for title in of_none {
            let says = |says: &String| says.starts_with(title) && says.ends_with(NOT_NOW);
            assert!(all.iter().any(says), "{title}");
        }
        // With Tab as with an arrow, once round.
        for keys in ["down", "tab"] {
            for says in &can {
                h.press(cx, keys, 1);
                assert_eq!(row_with_focus(&h, cx).as_ref(), Some(says), "{keys}");
            }
        }
        // Whether there is a ground under it with the pointer on it.
        let lights = |h: &Harness, cx: &mut TestAppContext, title: &str| {
            let id = row(title);
            h.frame(cx, |w, cx| w.hover(id.clone(), cx));
            drawn(h, cx);
            h.frame(cx, |w, _| {
                let at = w.find(id).bounds().scale(w.scale_factor());
                let quads = w.painted_quads().into_iter().filter(|q| q.bounds == at);
                let mut grounds = quads.filter_map(|q| q.background.as_solid());
                grounds.any(|ground| ground.a > 0.)
            })
        };
        assert!(lights(&h, cx, "Keyboard Shortcuts"));
        let was = desks(&h, cx);
        for title in of_none {
            assert!(!lights(&h, cx, title), "{title}");
            click_row(&h, cx, title);
            assert!(is_drawn(&h, cx, list.1) && in_overlay(&h, cx), "{title}");
        }
        assert_eq!(desks(&h, cx), was);
        h.press(cx, "escape", 1);
    }
}

/// The menu is opened and closed by the last button of the bar, and stands beside that: neither lies over
/// the other, and nothing of them is outside of the window.
#[gpui_kit::test]
async fn the_button_of_the_menu_has_it_beside_it_at_every_edge(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/draft", "/tall"]).await;
    for edge in [
        DockEdge::Bottom,
        DockEdge::Left,
        DockEdge::Right,
        DockEdge::Top,
    ] {
        stage(&h, cx, StageMove::SetDockEdge(edge));
        // The last is too low for all of it.
        for (width, height) in [(1000., 700.), (500., 400.), (1000., 220.)] {
            let case = format!("{edge:?}, {width} by {height}");
            resize(&h, cx, width, height);
            let button = whole(&h, cx, "menu-button");
            let (bar, others) = h.frame(cx, |w, _| {
                let bar = w.within("bar");
                let others = ["new-tab", "spread", "mobile-mode"];
                let others = others.map(|id| bar.try_find(id).map(|e| e.bounds()));
                (w.find("bar").bounds(), others)
            });
            let is_rail = bar.size.height > bar.size.width;
            for other in others.into_iter().flatten() {
                match is_rail {
                    true => assert!(other.bottom() <= button.top(), "{case}"),
                    false => assert!(other.right() <= button.left(), "{case}"),
                }
            }
            // By the pointer: where the button is a click closes the menu too.
            for opens in [true, false] {
                press_at(&h, cx, button.center());
                assert_eq!(is_drawn(&h, cx, "menu"), opens, "{case}");
                assert_eq!(in_overlay(&h, cx), opens, "{case}");
            }
            // And with the keyboard.
            tab_on_to(&h, cx, "menu-button");
            h.press(cx, "enter", 1);
            let menu = whole(&h, cx, "menu");
            assert_eq!(whole(&h, cx, "menu-button"), button, "{case}");
            let apart = match button.center().y < px(height / 2.) {
                true => menu.top() - button.bottom(),
                false => button.top() - menu.bottom(),
            };
            assert!(apart >= px(0.) && apart <= px(9.), "{case}: {apart:?}");
            assert!(menu.left() <= button.left() && menu.right() >= button.right());
            h.press(cx, "down", 1);
            assert!(row_with_focus(&h, cx).is_some(), "{case}");
            h.press(cx, "escape", 1);
            assert!(!is_drawn(&h, cx, "menu"), "{case}");
            assert!(!in_overlay(&h, cx), "{case}");
        }
    }
}

#[gpui_kit::test]
async fn the_sheet_is_in_the_middle_with_the_columns_there_is_room_for(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/draft", "/tall"]).await;
    assert!(toggle_list(&h, cx, LISTS[1]));
    let columns = |h: &Harness, cx: &mut TestAppContext| {
        let mut left: Vec<Pixels> = drawn_rows(h, cx).iter().map(|row| row.at.left()).collect();
        left.dedup();
        left.len()
    };
    for (width, height, count) in [
        (1000., 700., 3),
        (660., 700., 2),
        (500., 400., 1),
        (200., 120., 1),
    ] {
        resize(&h, cx, width, height);
        let at = whole(&h, cx, "shortcuts");
        let middle = at.center();
        assert!(
            (middle.x - px(width / 2.)).abs() <= px(1.),
            "{width}: {at:?}"
        );
        assert!(
            (middle.y - px(height / 2.)).abs() <= px(1.),
            "{height}: {at:?}"
        );
        assert_eq!(columns(&h, cx), count, "{width}");
    }
}

/// Two commands can come before there is a frame, as from a program that sends keys: the second is
/// about where the first one put the squares.
#[gpui_kit::test]
async fn a_command_knows_what_the_one_before_it_did(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    assert_eq!(desks(&h, cx).on_screen(), [one, two]);
    let left = called("Move Square Left").action;
    let done = cx.update_window(h.window, |_, w, cx| {
        for _ in 0..2 {
            w.dispatch_action(left(), cx);
        }
    });
    done.expect("the window is open");
    drawn(&h, cx);
    // There it stays: it has nothing on its left any more.
    assert_eq!(desks(&h, cx).on_screen(), [two, one]);
}

/// A dialog keeps Tab to itself, and what its page asks for is beside the page: a command goes there.
#[gpui_kit::test]
async fn the_prompt_is_reached_while_a_page_keeps_tab(cx: &mut TestAppContext) {
    let title = "Go to the Permission Prompt";
    let is_offered = |h: &Harness, cx: &mut TestAppContext| {
        let offered = offered(h, cx);
        offered.iter().any(|c| c.title == title)
    };
    for (answers, granted) in [
        (0, None),
        (1, Some(GrantScope::Page)),
        (2, Some(GrantScope::Session)),
    ] {
        let server = scripted::Server::default();
        let h = open(cx, Rc::new(server.clone()));
        let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
        fixture::serve(&server, "/layers", "/layers", clipboard);
        go(&h, cx, "/layers");
        h.ready(cx).await;
        let page = active(&h, cx);
        click(&h, cx, page, "ask");
        assert!(focused(&h, cx, page, "name"));
        for _ in 0..12 {
            h.press(cx, "tab", 1);
            assert!(focused(&h, cx, page, "sheet"), "Tab stays in the dialog");
        }
        assert!(is_offered(&h, cx));
        h.press(cx, "secondary-?", 1);
        while row_with_focus(&h, cx).as_deref() != Some(title) {
            h.press(cx, "down", 1);
        }
        h.press(cx, "enter", 1);
        assert!(!in_overlay(&h, cx));
        let answer_with_focus = |h: &Harness, cx: &mut TestAppContext| {
            in_square(h, cx, page, |s, _| {
                ANSWERS.map(|id| s.find(id).focused() == Some(true))
            })
        };
        for i in 0..=answers {
            if i > 0 {
                h.press(cx, "tab", 1);
            }
            let mut only = [false; 3];
            only[i] = true;
            assert_eq!(answer_with_focus(&h, cx), only);
        }
        h.read_prompts(cx);
        h.press(cx, "enter", 1);
        assert!(!is_drawn(&h, cx, "prompt") && !is_offered(&h, cx));
        let grants = h.update(cx, |w, _| w.tabs().tab(page).unwrap().grants());
        let scopes: Vec<_> = grants.iter().map(|(_, scope)| *scope).collect();
        assert_eq!(scopes, Vec::from_iter(granted));
        let stop = in_square(&h, cx, page, |s, _| s.try_find("pill-0").is_some());
        assert_eq!(stop, granted.is_some());
        assert!(focused(&h, cx, page, "sheet"), "the dialog has it again");
    }
    // Nobody sees what a tab in the bar asks for.
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    fixture::serve_page(&server, "/tall", "/tall", clipboard);
    let asks = beside(&h, cx, "/tall").await;
    assert!(is_offered(&h, cx));
    stage(&h, cx, StageMove::Focus(tabs[0]));
    assert!(!is_offered(&h, cx), "another square does");
    stage(&h, cx, StageMove::Close(tabs[0]));
    empty_stage(&h, cx, asks);
    assert!(!is_offered(&h, cx));
}
