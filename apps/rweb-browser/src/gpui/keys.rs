//! The browser's commands and its keys: its actions, the one list of its commands ([`COMMANDS`]), what
//! binds their keys and the application's menus; and what a key, or a press of the pointer, does in the
//! interactive page of the active tab. Which square has the keyboard focus, and what in it.
//!
//! What a command is called, its key and what it does are said once, in that list. The application's
//! menus, the sheet of shortcuts and [`shortcut`] are made from it, the browser's own menu shows some of it,
//! and one that is new is an entry in it, with a listener for its action in the window's `render`. However a
//! command comes, one that cannot be done now does nothing, and one that can closes the overlay that is
//! open and gives the active square the focus before it does anything ([`BrowserWindow::command`]).
//!
//! Most of the keys are on the vocabulary's list of those a page may not have
//! ([`rweb_view::vocab::RESERVED_KEYS`]), from which they are bound. The others are ones a page cannot name
//! at all: with `alt`, a function key, plus, minus and equals, control with Tab or with a key that scrolls.
//! These are taken before anything else hears of a key ([`BrowserWindow::key_taken`]). They are bound too, for
//! a platform's menus show the first key that is bound to what an item does.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::input;
use gpui_kit::{
    Action, App, Context, Entity, EntityInputHandler as _, FocusHandle, Focusable as _, KeyBinding,
    KeyBindingContextPredicate, KeyContext, KeyDownEvent, KeybindingKeystroke, Keystroke,
    KeystrokeEvent, Menu, MenuItem, OsAction, Window, actions,
};
use rweb_flow::gpui::{
    DocumentFlow, ScrollLineDown, ScrollLineUp, ScrollPageDown, ScrollPageUp, ScrollToBottom,
    ScrollToTop,
};
use rweb_view::behaviour;
use rweb_view::overlay::{OverlayKey, OverlayKind};

use super::overlays::Held;
use super::{BrowserWindow, Follow, Look, NativeWebViews, TabUi, has_focus, page, theme};
use crate::bsp::SplitSide;
use crate::commands::StageCommand;
use crate::desks::{DockEdge, StageMove};
use crate::layers::{Layer, Open, Overlay};
use crate::page::PageFrame;
use crate::scroll::Key;
use crate::tab::{BrowserTab, PageOutput, PageView};
use crate::text_size::TextStep;
use crate::urlbar::TypingEvent;
use crate::web::TabKey;

actions!(
    rweb_browser,
    [
        /// Opens the composer: the field for a search, a question or an address.
        SearchOrAsk,
        /// Opens a new tab.
        NewTab,
        /// Closes the active tab.
        CloseTab,
        /// Opens the tab that was closed last again.
        ReopenTab,
        /// Reloads the page.
        Reload,
        /// Stops the load.
        Stop,
        /// Goes back.
        Back,
        /// Goes forward.
        Forward,
        /// Focuses the URL bar.
        FocusUrl,
        /// Opens find in page.
        Find,
        /// Shows or hides devtools.
        ToggleDevtools,
        /// Copies the page's selection.
        CopySelection,
        /// Closes one thing that is open: an overlay of the browser's, find, the comparison, or an address
        /// being typed.
        Dismiss,
        /// Cuts the selection (an HTML page's, through the menu).
        Cut,
        /// Pastes (into an HTML page, through the menu).
        Paste,
        /// Selects all (an HTML page's, through the menu).
        SelectAll,
        /// Has the passage that is selected wait for a question about it to an AI service.
        AskSelection,
        /// Looks for the passage that is selected.
        SearchSelection,
        /// Compares what several conversations on screen answered, or closes the comparison.
        CompareAnswers,
        /// Shows or hides what the URL bar's engine badge says.
        ToggleEngineInfo,
        /// Goes to what the page of the active square asks for.
        GoToPrompt,
        /// Shows or hides the menu of the browser's commands.
        ToggleMenu,
        /// Shows or hides the sheet of the browser's keyboard shortcuts.
        ToggleShortcuts,
        /// Opens the menu of what has the keyboard: a tab in the bar, else the page.
        AskAbout,
        /// Quits the browser.
        Quit,
        /// Gives the keyboard to the next part of the window.
        NextPart,
        /// Gives the keyboard to the part of the window before this one.
        PreviousPart,
        /// Scrolls an interactive page down by what is in view.
        ScrollOn,
        /// Scrolls an interactive page up by what is in view.
        ScrollBack,
    ]
);

/// Has the stage do this.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Action)]
#[action(namespace = rweb_browser, no_json)]
pub struct OnStage(pub StageCommand);

/// Has the browser's own rows look like this.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Action)]
#[action(namespace = rweb_browser, no_json)]
pub struct SetLook(pub Look);

/// Has the texts of a page be larger, smaller or as large as usual.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Action)]
#[action(namespace = rweb_browser, no_json)]
pub struct SizeText(pub TextStep);

/// What a command is about. Those of one group stand together, wherever commands are shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    /// Tabs.
    Tabs,
    /// The address of a page.
    Address,
    /// Text.
    Edit,
    /// What is selected, to be sent somewhere.
    Selection,
    /// What is looked for.
    Find,
    /// The load of a page.
    Load,
    /// How large its texts are.
    TextSize,
    /// What the browser shows about a page.
    About,
    /// What several conversations answered.
    Answers,
    /// What the browser shows of itself.
    Browser,
    /// Where the bar is.
    Bar,
    /// The pages before and after a page.
    History,
    /// Which squares are on the stage, and which is the active one.
    Squares,
    /// Where the active square is.
    Place,
    /// How large it is.
    Size,
    /// Who may read it.
    Lock,
    /// How many squares a narrow window shows.
    Narrow,
    /// The desks.
    Desks,
    /// The program.
    Program,
}

impl Group {
    /// The title of the application's menu it is in.
    pub fn menu(self) -> &'static str {
        match self {
            Self::Tabs | Self::Address => "File",
            Self::Edit | Self::Selection | Self::Find => "Edit",
            Self::Load
            | Self::TextSize
            | Self::About
            | Self::Answers
            | Self::Browser
            | Self::Bar => "View",
            Self::History => "History",
            Self::Squares | Self::Place | Self::Size | Self::Lock | Self::Narrow => "Squares",
            Self::Desks => "Desks",
            Self::Program => "rweb",
        }
    }
}

/// A command of the browser's: what the user can have it do with a key, or with a row of a menu.
#[derive(Clone, Copy, Debug)]
pub struct Command {
    /// What it is about.
    pub group: Group,
    /// What it is called.
    pub title: &'static str,
    /// Its keys, the one to show first. Few have several, and many have none.
    pub keys: &'static [&'static str],
    /// What does it.
    pub action: fn() -> Box<dyn Action>,
    /// Whether it would do now what it is called. It does nothing while nothing would come of it.
    pub offered: fn(&BrowserWindow, &Window, &App) -> bool,
}

impl Command {
    /// The command that `action` does.
    pub fn of(action: &dyn Action) -> Option<&'static Self> {
        COMMANDS.iter().find(|c| (c.action)().partial_eq(action))
    }

    /// The command of this title.
    pub fn called(title: &str) -> Option<&'static Self> {
        COMMANDS.iter().find(|c| c.title == title)
    }

    /// Which desk it brings to the front, if it is one of those: `0`, `1`, ...
    pub(super) fn desk(&self) -> Option<usize> {
        match (self.action)().as_any().downcast_ref() {
            Some(OnStage(StageCommand::ShowDesk(desk))) => Some(*desk),
            _ => None,
        }
    }

    /// Its item in the application's menus. An edit item is the platform's own: on macOS AppKit sends
    /// it to whichever view has the keyboard focus, a web view included.
    fn item(&self) -> MenuItem {
        let edits: [(&dyn Action, OsAction); 4] = [
            (&Cut, OsAction::Cut),
            (&CopySelection, OsAction::Copy),
            (&Paste, OsAction::Paste),
            (&SelectAll, OsAction::SelectAll),
        ];
        let action = (self.action)();
        let edit = edits.iter().find(|(edit, _)| edit.partial_eq(&*action));
        MenuItem::Action {
            name: self.title.into(),
            os_action: edit.map(|(_, edit)| *edit),
            action,
            checked: false,
            disabled: false,
        }
    }
}

/// A command that is always offered.
const fn command(
    group: Group,
    title: &'static str,
    keys: &'static [&'static str],
    action: fn() -> Box<dyn Action>,
) -> Command {
    Command {
        group,
        title,
        keys,
        action,
        offered: |_, _, _| true,
    }
}

impl Command {
    /// The same, offered only while `offered` says so.
    const fn when(mut self, offered: fn(&BrowserWindow, &Window, &App) -> bool) -> Self {
        self.offered = offered;
        self
    }
}

/// A command that has the stage do something: it is offered exactly while the stage would.
macro_rules! on_stage {
    ($group:expr, $title:expr, $keys:expr, $does:expr) => {
        command($group, $title, $keys, || Box::new(OnStage($does)))
            .when(|w, window, _| w.stage_move($does, window).is_some())
    };
}

/// A command that changes how large the texts of a page are: it is offered exactly while it would.
macro_rules! text_size {
    ($title:expr, $keys:expr, $step:expr) => {
        command(Group::TextSize, $title, $keys, || Box::new(SizeText($step)))
            .when(|w, _, _| w.text_size_after($step).is_some())
    };
}

/// Every command, in the order they are shown.
#[rustfmt::skip] // One line for each.
pub const COMMANDS: &[Command] = &{
    use Group::*;
    use StageCommand as Does;
    [
        command(Tabs, "Search or Ask", &["secondary-t", LEFT_TO_PAGES], || Box::new(SearchOrAsk))
            .when(|w, _, _| !w.composer_open()),
        command(Tabs, "New Tab", &[], || Box::new(NewTab)),
        // The user closes what they see. A tab in the bar has a button and a menu of its own for it.
        command(Tabs, "Close Tab", &["secondary-w"], || Box::new(CloseTab))
            .when(|w, _, _| w.front().is_some()),
        command(Tabs, "Reopen Closed Tab", &["secondary-shift-t"], || Box::new(ReopenTab))
            .when(|w, _, _| !w.tabs.closed().is_empty()),
        // Control on every platform, where web browsers have these.
        on_stage!(Tabs, "Next Tab", &["ctrl-tab", "ctrl-pagedown"], Does::NextTab),
        on_stage!(Tabs, "Previous Tab", &["ctrl-shift-tab", "ctrl-pageup"], Does::PreviousTab),
        command(Address, "Open Address", &["secondary-l"], || Box::new(FocusUrl)),
        command(Edit, "Cut", &["secondary-x"], || Box::new(Cut)).when(BrowserWindow::returns_to_field),
        // The document is asked for what is selected in it wherever the focus is.
        command(Edit, "Copy", &["secondary-c"], || Box::new(CopySelection))
            .when(|w, window, cx| w.returns_to_field(window, cx) || w.document_in_front().is_some()),
        command(Edit, "Paste", &["secondary-v"], || Box::new(Paste)).when(BrowserWindow::returns_to_field),
        command(Edit, "Select All", &["secondary-a"], || Box::new(SelectAll))
            .when(BrowserWindow::returns_to_text),
        // The buttons over a selection do these too, where there is a place for them.
        command(Selection, "Ask About the Selection…", &[], || Box::new(AskSelection))
            .when(|w, _, cx| w.can_ask_selection(cx)),
        command(Selection, "Search for the Selection", &[], || Box::new(SearchSelection))
            .when(|w, _, cx| w.can_search_selection(cx)),
        command(Find, "Find", &["secondary-f"], || Box::new(super::Find)),
        command(Load, "Reload", &["secondary-r", "f5"], || Box::new(Reload))
            .when(|w, _, _| w.can_reload()),
        command(Load, "Stop", &["secondary-."], || Box::new(Stop))
            .when(|w, _, _| w.is_loading()),
        // On many keyboards plus is the key of the equals sign with Shift: that does this without it too.
        text_size!("Larger Text", &["secondary-=", "secondary-+"], TextStep::Larger),
        text_size!("Smaller Text", &["secondary--"], TextStep::Smaller),
        text_size!("Normal Size", &["secondary-0"], TextStep::Normal),
        command(About, "Go to the Permission Prompt", &[], || Box::new(GoToPrompt))
            .when(|w, _, _| w.asks()),
        command(About, "About This Page", &[], || Box::new(ToggleEngineInfo)),
        command(About, "Developer Tools", &["secondary-alt-i", "f12"], || Box::new(ToggleDevtools)),
        command(Answers, super::comparison::TITLE, &[], || Box::new(CompareAnswers))
            .when(|w, _, cx| w.can_compare(cx)),
        command(Browser, "Keyboard Shortcuts", &["secondary-?"], || Box::new(ToggleShortcuts)),
        command(Browser, "Light Look", &[], || Box::new(SetLook(Look::Light))).when(|w, _, _| w.look != Look::Light),
        command(Browser, "Dark Look", &[], || Box::new(SetLook(Look::Dark))).when(|w, _, _| w.look != Look::Dark),
        on_stage!(Bar, "Bar at Top", &[], Does::BarAt(DockEdge::Top)),
        on_stage!(Bar, "Bar at Left", &[], Does::BarAt(DockEdge::Left)),
        on_stage!(Bar, "Bar at Bottom", &[], Does::BarAt(DockEdge::Bottom)),
        on_stage!(Bar, "Bar at Right", &[], Does::BarAt(DockEdge::Right)),
        command(History, "Back", &["secondary-[", "alt-left"], || Box::new(Back))
            .when(|w, _, _| w.active().history().can_go_back()),
        command(History, "Forward", &["secondary-]", "alt-right"], || Box::new(Forward))
            .when(|w, _, _| w.active().history().can_go_forward()),
        on_stage!(Squares, "Next Square", &[], Does::NextSquare),
        on_stage!(Squares, "Go to the Square on the Left", &["secondary-alt-left"], Does::GoTo(SplitSide::Left)),
        on_stage!(Squares, "Go to the Square on the Right", &["secondary-alt-right"], Does::GoTo(SplitSide::Right)),
        on_stage!(Squares, "Go to the Square Above", &["secondary-alt-up"], Does::GoTo(SplitSide::Top)),
        on_stage!(Squares, "Go to the Square Below", &["secondary-alt-down"], Does::GoTo(SplitSide::Bottom)),
        // Beside a square alone its key brings another back. A row does what it is called.
        on_stage!(Squares, "Put Square in Bar", &["secondary-d"], Does::DockOrPull)
            .when(|w, window, _| matches!(w.stage_move(Does::DockOrPull, window), Some(StageMove::DockToBar(_)))),
        on_stage!(Squares, "Bring Back Last Square", &["secondary-shift-d"], Does::BringBackLast),
        on_stage!(Squares, "Show Only This Square", &[], Does::Alone),
        on_stage!(Squares, "Show Tabs Side by Side", &[], Does::Spread),
        // A double click on a header.
        on_stage!(Squares, "This Square Alone, and Back", &["secondary-alt-enter"], Does::AloneOrSpread),
        on_stage!(Squares, "Make Squares Equal", &[], Does::Balance),
        on_stage!(Place, "Move Square Left", &[], Does::Carry(SplitSide::Left)),
        on_stage!(Place, "Move Square Right", &[], Does::Carry(SplitSide::Right)),
        on_stage!(Place, "Move Square Up", &[], Does::Carry(SplitSide::Top)),
        on_stage!(Place, "Move Square Down", &[], Does::Carry(SplitSide::Bottom)),
        on_stage!(Size, "Make Square Wider", &[], Does::Wider),
        on_stage!(Size, "Make Square Narrower", &[], Does::Narrower),
        on_stage!(Size, "Make Square Taller", &[], Does::Taller),
        on_stage!(Size, "Make Square Shorter", &[], Does::Shorter),
        on_stage!(Lock, "Lock Square", &[], Does::Lock),
        on_stage!(Lock, "Unlock Square", &[], Does::Unlock),
        on_stage!(Narrow, "1 Square", &[], Does::OneSquare),
        on_stage!(Narrow, "2 Squares", &[], Does::TwoSquares),
        on_stage!(Desks, "Desk 1", &["secondary-1"], Does::ShowDesk(0)),
        on_stage!(Desks, "Desk 2", &["secondary-2"], Does::ShowDesk(1)),
        on_stage!(Desks, "Desk 3", &["secondary-3"], Does::ShowDesk(2)),
        on_stage!(Desks, "Desk 4", &["secondary-4"], Does::ShowDesk(3)),
        on_stage!(Desks, "Desk 5", &["secondary-5"], Does::ShowDesk(4)),
        on_stage!(Desks, "Desk 6", &["secondary-6"], Does::ShowDesk(5)),
        on_stage!(Desks, "Desk 7", &["secondary-7"], Does::ShowDesk(6)),
        on_stage!(Desks, "Desk 8", &["secondary-8"], Does::ShowDesk(7)),
        on_stage!(Desks, "Desk 9", &["secondary-9"], Does::ShowDesk(8)),
        // The desks have a dot each, and there is none for one more.
        on_stage!(Desks, "New Desk", &[], Does::AddDesk),
        // Not the first row that a key goes to.
        command(Program, "Quit rweb", &[QUIT], || Box::new(Quit)),
    ]
};

/// A key that is no command: the pointer does the same by a press, or with its wheel.
#[derive(Clone, Copy, Debug)]
pub struct PlainKey {
    /// The key.
    pub keys: &'static str,
    /// What it does.
    pub does: &'static str,
    /// What does it.
    pub action: fn() -> Box<dyn Action>,
}

const fn plain(
    keys: &'static str,
    does: &'static str,
    action: fn() -> Box<dyn Action>,
) -> PlainKey {
    PlainKey { keys, does, action }
}

/// The keys that are no commands, in the order they are shown.
#[rustfmt::skip] // One line for each.
pub const PLAIN_KEYS: &[PlainKey] = &[
    plain("f6", "Go to the next part of the window", || Box::new(NextPart)),
    plain("shift-f6", "Go to the part before it", || Box::new(PreviousPart)),
    plain("escape", "Close what is open", || Box::new(Dismiss)),
    plain("shift-f10", "Open a menu", || Box::new(AskAbout)),
    // An interactive page's: a document has its own, bound to the same keys.
    plain("up", "Scroll up by a line", || Box::new(ScrollLineUp)),
    plain("down", "Scroll down by a line", || Box::new(ScrollLineDown)),
    plain("pageup", "Scroll up by a page", || Box::new(ScrollPageUp)),
    plain("shift-space", "Scroll up by a page", || Box::new(ScrollBack)),
    plain("pagedown", "Scroll down by a page", || Box::new(ScrollPageDown)),
    plain("space", "Scroll down by a page", || Box::new(ScrollOn)),
    plain("home", "Scroll to the beginning", || Box::new(ScrollToTop)),
    plain("secondary-up", "Scroll to the beginning", || Box::new(ScrollToTop)),
    plain("end", "Scroll to the end", || Box::new(ScrollToBottom)),
    plain("secondary-down", "Scroll to the end", || Box::new(ScrollToBottom)),
];

/// The keys that undo with a second press what they did with the first. One that is held down is pressed
/// once, or what it does would come and go with every repetition.
const THERE_AND_BACK: [&str; 5] = [
    "secondary-d",
    "secondary-?",
    "secondary-alt-i",
    "f12",
    "secondary-alt-enter",
];

/// Every key the browser takes, with what it does.
pub fn shortcuts() -> impl Iterator<Item = (&'static str, &'static str)> {
    let of_commands = COMMANDS
        .iter()
        .flat_map(|c| c.keys.iter().map(|keys| (*keys, c.title)));
    of_commands.chain(PLAIN_KEYS.iter().map(|key| (key.keys, key.does)))
}

/// The application's menus: every command, in the menu of its group. A platform that draws them asks
/// nothing first, so what cannot be done is there too. The titles of the edit items are what
/// [`super::NativeWebViews::edit`] names.
pub fn menus() -> Vec<Menu> {
    let menus = COMMANDS.chunk_by(|a, b| a.group.menu() == b.group.menu());
    let menu = |commands: &[Command]| {
        let mut items = Vec::new();
        for group in commands.chunk_by(|a, b| a.group == b.group) {
            if !items.is_empty() {
                items.push(MenuItem::separator());
            }
            items.extend(group.iter().map(Command::item));
        }
        Menu::new(commands[0].group.menu()).items(items)
    };
    let mut menus: Vec<Menu> = menus.map(menu).collect();
    // The first one is the program's own on every platform.
    menus.rotate_right(1);
    menus
}

/// The keystroke that `keys` is on this platform.
pub(super) fn keystroke(keys: &str, cx: &App) -> Option<Keystroke> {
    Keystroke::parse_with_os(keys, cx.platform_info().os).ok()
}

/// Whether `keys` are on the vocabulary's list of those a page may not have.
fn is_reserved(keys: &str) -> bool {
    let mut reserved = rweb_view::vocab::RESERVED_KEYS.iter();
    reserved.any(|(reserved, _)| *reserved == keys)
}

/// The keys of the browser's that are not, for a page cannot name them, in the order of [`shortcuts`]. The
/// one that a page can name and have is none of them ([`LEFT_TO_PAGES`]).
fn unnamed_keys() -> impl Iterator<Item = &'static str> {
    let all = shortcuts().map(|(keys, _)| keys);
    all.filter(|keys| !is_reserved(keys) && *keys != LEFT_TO_PAGES)
}

/// Whether the user pressed `keys`, by the rule GPUI finds a binding with. A key can be called otherwise than
/// what it types: the plus and the minus of the pad with the digits are.
pub(super) fn is_pressed(keys: &str, pressed: &Keystroke, cx: &App) -> bool {
    let bound = keystroke(keys, cx).map(KeybindingKeystroke::from_keystroke);
    bound.is_some_and(|bound| pressed.should_match(&bound))
}

/// Whether `pressed` is a key of a command.
fn is_of_command(pressed: &Keystroke, cx: &App) -> bool {
    let mut keys = COMMANDS.iter().flat_map(|c| c.keys);
    keys.any(|keys| is_pressed(keys, pressed, cx))
}

/// How `pressed` scrolls the lines of a menu or of the sheet, if it does: as it does a page, but for the
/// two keys that go from one row to the next there.
fn scrolls_lines(pressed: &Keystroke, cx: &App) -> Option<Key> {
    let mut plain = PLAIN_KEYS.iter();
    let action = plain.find(|key| is_pressed(key.keys, pressed, cx))?.action;
    let action = action();
    let scrolls: [(&dyn Action, Key); 6] = [
        (&ScrollPageUp, Key::PageUp),
        (&ScrollBack, Key::PageUp),
        (&ScrollPageDown, Key::PageDown),
        (&ScrollOn, Key::PageDown),
        (&ScrollToTop, Key::Start),
        (&ScrollToBottom, Key::End),
    ];
    let scrolls = scrolls
        .into_iter()
        .find(|(does, _)| does.partial_eq(&*action));
    scrolls.map(|(_, key)| key)
}

/// The edit command a keystroke names (the title of its item in the Edit menu), for keys
/// that must reach a web view.
fn edit_command(pressed: &Keystroke, cx: &App) -> Option<&'static str> {
    let mut edits = COMMANDS.iter().filter(|c| c.group == Group::Edit);
    let edit = edits.find(|c| c.keys.iter().any(|keys| is_pressed(keys, pressed, cx)));
    edit.map(|c| c.title)
}

/// The key context the window sets.
pub const KEY_CONTEXT: &str = "Browser";

/// Binds the browser's keys (and the document view's), and initializes GPUI Kit. `secondary`
/// is the command key on macOS and control elsewhere.
pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    theme::fields(cx);
    rweb_flow::gpui::init(cx);
    let context = KeyBindingContextPredicate::parse(KEY_CONTEXT)
        .ok()
        .map(Rc::new);
    let reserved = rweb_view::vocab::RESERVED_KEYS
        .iter()
        .map(|(keys, _)| *keys);
    let bindings: Vec<KeyBinding> = reserved
        .chain(unnamed_keys())
        .filter_map(|keys| {
            let action = shortcut(keys)?;
            // Quitting is the application's, whatever window is open.
            let context = context.clone().filter(|_| keys != QUIT);
            KeyBinding::load(keys, action, context, false, None, cx).ok()
        })
        .collect();
    cx.bind_keys(bindings);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.set_menus(menus());
}

const QUIT: &str = "secondary-q";

/// The one key of the browser's that a page may bind, and then it is the page's while that has the focus:
/// many have a field of their own to look for something, and this is its key. So it is not bound here,
/// for a binding is done before anything in the window hears of a key: the browser takes it after the
/// page did not ([`BrowserWindow::key_after_page`]).
const LEFT_TO_PAGES: &str = "secondary-k";

/// What key `keys` does in the browser: a command, or what one of [`PLAIN_KEYS`] does. `None` for a key it
/// leaves to what has the focus. [`init`] binds those that no page may bind.
pub fn shortcut(keys: &str) -> Option<Box<dyn Action>> {
    let command = COMMANDS.iter().find(|c| c.keys.contains(&keys));
    let plain = || PLAIN_KEYS.iter().find(|key| key.keys == keys);
    let action = command.map(|c| c.action).or_else(|| Some(plain()?.action));
    action.map(|action| action())
}

/// The key pressed as the view format names one: a letter or a named key is itself, and any
/// other key the character it types.
fn stroke<'a>(k: &'a Keystroke, cx: &App) -> behaviour::Keystroke<'a> {
    let m = &k.modifiers;
    let secondary = m.secondary(cx);
    let typed = k.key_char.as_deref().filter(|c| {
        c.chars()
            .all(|c| !c.is_alphanumeric() || c.is_ascii_digit())
    });
    behaviour::Keystroke {
        key: match typed {
            Some(c) if k.key.chars().count() == 1 => c,
            _ => &k.key,
        },
        secondary,
        shift: m.shift,
        // Control on macOS and the platform's key elsewhere are no `secondary`.
        other: m.alt
            || m.function
            || (m.control && m.platform)
            || m.control != m.platform && !secondary,
    }
}

/// Whether key `k` is a shortcut for something the browser itself does, and not for something that is done in
/// a page, where it edits, scrolls or closes. No page can have one of these for itself.
fn is_shortcut(k: &Keystroke, cx: &App) -> bool {
    let bindings = cx.key_bindings();
    let bound = bindings
        .borrow()
        .all_bindings_for_input(std::slice::from_ref(k));
    let in_page: [&dyn Action; 7] = [
        &CopySelection,
        &Cut,
        &Paste,
        &SelectAll,
        &Dismiss,
        &ScrollOn,
        &ScrollBack,
    ];
    let is_own = |action: &dyn Action| {
        let own = action.name().starts_with("rweb_browser::");
        own && !in_page.iter().any(|a| a.partial_eq(action))
    };
    bound.iter().any(|binding| is_own(binding.action()))
}

/// A key that is held down comes again within this time. One that did not was let go of, though nobody heard
/// of it: GPUI tells that only to what is around the focus, and what had it can have left the page.
const REPEATS_WITHIN: Duration = Duration::from_secs(2);

/// What one press of a key does, however long the key is held down.
pub(super) enum Once {
    /// Dispatches this, which another press undoes ([`THERE_AND_BACK`]).
    Does(Box<dyn Action>),
    /// Closes the tab whose pill has the keyboard.
    Closes(TabKey),
}

/// What is known of the key that goes through the window now.
#[derive(Default)]
pub(super) struct KeyNow {
    /// It was taken before any binding ([`BrowserWindow::key_first`]). GPUI has the first listener of the
    /// window hear of it all the same.
    taken: bool,
    /// It was held down since before, so nobody pressed it now. The first listener finds that out.
    held: bool,
    /// What it does if it was not, until that listener says ([`BrowserWindow::key_down`]).
    pub(super) waits: Option<Once>,
}

/// Whether a menu that the component library draws has the focus, as the context menu of a text field
/// on Linux: `stack` is of the key contexts around what has it. It lies beside all that is the
/// browser's, keeps its keys, and gives the focus back by itself.
fn menu_has_focus(stack: &[KeyContext]) -> bool {
    !stack.is_empty() && !stack.iter().any(|context| context.contains(KEY_CONTEXT))
}

// --- What a command does -------------------------------------------------------------------------

impl BrowserWindow {
    /// Does `act`, which is what the command of `action` does. If the command cannot be done now that is
    /// nothing. An overlay that is open closes first, whether the command was a key, a row of that overlay
    /// or an item of the application's menus: the command finds the focus where it is without one, and
    /// where it puts it itself is the last word.
    pub(super) fn command(
        &mut self,
        action: &dyn Action,
        window: &mut Window,
        cx: &mut Context<Self>,
        act: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>),
    ) {
        // An item of the application's menus comes with no key, by which that would be known.
        self.adopt_native_focus(cx);
        if Command::of(action).is_some_and(|c| (c.offered)(self, window, cx)) {
            self.uncover(|w| {
                w.leave_overlay(window, cx);
                act(w, window, cx);
            });
            self.seen_since = window.focused(cx);
        }
    }

    /// [`BrowserWindow::command`] for one that does something with a page: that comes on the stage first.
    pub(super) fn page_command(
        &mut self,
        action: &dyn Action,
        window: &mut Window,
        cx: &mut Context<Self>,
        act: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>),
    ) {
        self.command(action, window, cx, |w, window, cx| {
            w.show_active(cx);
            act(w, window, cx);
        });
    }

    /// The same for one that has the active tab go somewhere. It goes before it comes on the stage: a tab
    /// that waits would load where it is for that, and at once be told to go elsewhere.
    pub(super) fn travel_command(
        &mut self,
        action: &dyn Action,
        window: &mut Window,
        cx: &mut Context<Self>,
        go: impl FnOnce(&mut Self, &mut Context<Self>),
    ) {
        self.command(action, window, cx, |w, _, cx| {
            go(w, cx);
            w.show_active(cx);
        });
    }

    /// Brings the active tab on the stage when that is empty: it is one in the bar then, which nobody
    /// sees, and a command is for what the user sees.
    pub(super) fn show_active(&mut self, cx: &mut Context<Self>) {
        if self.front().is_none() {
            let _ = self.apply_stage(StageMove::Solo(self.active_id()), cx);
        }
    }

    /// Has the stage do `command`, as [`BrowserWindow::command`] does the others.
    pub(super) fn on_stage(
        &mut self,
        command: StageCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.adopt_native_focus(cx);
        if let Some(mv) = self.stage_move(command, window) {
            self.uncover(|w| {
                w.leave_overlay(window, cx);
                let _ = w.apply_stage(mv, cx);
            });
        }
    }

    /// The move of the stage that `command` is now, if anything would come of it. The squares are where
    /// the desks have them by now, which the last frame need not have drawn.
    pub(super) fn stage_move(&self, command: StageCommand, window: &Window) -> Option<StageMove> {
        command.to_move(self.tabs.desks(), &self.layout_now(window).rects)
    }

    /// The edit command of `action` came to the browser: from the application's menus, from a row of an
    /// overlay, or by its key when nothing with the focus took that. An overlay that is open closes first,
    /// as for every command, and what has the focus then is edited.
    pub(super) fn edit(
        &mut self,
        action: &dyn Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.composer_open() {
            // It has a field of its own. What that has no use for, as a copy of nothing, is for no page
            // behind it.
            self.edit_field(action, window, cx);
            return;
        }
        if self.overlay.is_none() {
            return self.edit_focused(action, window, cx);
        }
        self.command(action, window, cx, |w, window, cx| {
            w.edit_focused(action, window, cx)
        });
    }

    /// Does the edit command of `action` where the focus is: in a text field by an action of the component
    /// library's, which does not come back here when the field passes it on; in the document that has it; or
    /// in the web view that gets the keyboard back. For one that has the keyboard it is the platform's, as
    /// is what nobody here has a use for.
    fn edit_focused(&mut self, action: &dyn Action, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Held::Web { edit, .. }) = &mut self.held {
            *edit = Command::of(action).map(|c| c.title);
            return;
        }
        if self.edit_goes_to_web_view() {
            return cx.propagate();
        }
        if self.edit_field(action, window, cx) {
            return;
        }
        let action = action.as_any();
        if action.is::<CopySelection>() {
            return self.copy_selection(cx);
        }
        // With the focus nowhere it is for the document that the user sees, as copying is.
        let document = self.document_in_front().cloned();
        let document = document
            .filter(|d| self.focus_is_free(window) || d.focus_handle(cx).is_focused(window));
        match document.filter(|_| action.is::<SelectAll>()) {
            Some(document) => document.update(cx, |d, cx| d.select_all(cx)),
            None => cx.propagate(),
        }
    }

    /// Does the edit command of `action` in the text field that has the focus. Returns whether one has.
    fn edit_field(&self, action: &dyn Action, window: &mut Window, cx: &mut App) -> bool {
        let focused = window.focused(cx);
        if !focused.is_some_and(|focused| self.is_field(&focused, cx)) {
            return false;
        }
        let own: [(&dyn Action, Box<dyn Action>); 4] = [
            (&Cut, Box::new(input::Cut)),
            (&CopySelection, Box::new(input::Copy)),
            (&Paste, Box::new(input::Paste)),
            (&SelectAll, Box::new(input::SelectAll)),
        ];
        let own = own.into_iter().find(|(edit, _)| edit.partial_eq(action));
        if let Some((_, own)) = own {
            window.dispatch_action(own, cx);
        }
        true
    }

    /// Whether `handle` is that of a text field, of a page or of the browser's.
    fn is_field(&self, handle: &FocusHandle, cx: &App) -> bool {
        let in_tab = |ui: &TabUi| {
            let question = ui.question.as_ref().map(|q| q.field.focus_handle(cx));
            ui.url.focus_handle(cx) == *handle
                || question.as_ref() == Some(handle)
                || ui.inputs.has(handle, cx)
        };
        let composer = self.composer.as_ref();
        let composer = composer.map(|composer| composer.field().focus_handle(cx));
        self.find_input.focus_handle(cx) == *handle
            || composer.as_ref() == Some(handle)
            || self.ui.values().any(in_tab)
    }

    /// Closes the overlay that is open and gives the focus back there and then, for what comes next to
    /// find it where it is without one.
    pub(super) fn leave_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_none() {
            return;
        }
        self.set_overlay(None, cx);
        match self.front() {
            Some(id) => self.give_focus(id, window, cx),
            None => self.give_focus_beside(window, cx),
        }
    }

    /// Opens the composer, as a command.
    pub(super) fn search_or_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.command(&SearchOrAsk, window, cx, |this, _, cx| {
            this.open_composer(cx)
        });
    }

    /// Whether the page of the active square is on its way.
    fn is_loading(&self) -> bool {
        let tab = self.front().and_then(|id| self.tabs.tab(id));
        tab.is_some_and(BrowserTab::is_busy)
    }

    /// Whether the page of the active tab can be loaded again, or its service asked again by that.
    fn can_reload(&self) -> bool {
        self.tabs.can_reload(self.active_id())
    }

    /// Whether that page asks the user for something.
    pub(super) fn asks(&self) -> bool {
        let tab = self.front().and_then(|id| self.tabs.tab(id));
        tab.is_some_and(|tab| tab.prompt().is_some())
    }

    /// Whether what gets the focus in the active square when it comes back is a text field, or an HTML
    /// page: that may have one.
    fn returns_to_field(&self, window: &Window, cx: &App) -> bool {
        let to = self.returns_to(window, cx);
        self.returns_to_web() || to.is_some_and(|to| self.is_field(&to, cx))
    }

    /// Whether it is one of these, or a document: something with a text that can be selected.
    fn returns_to_text(&self, window: &Window, cx: &App) -> bool {
        let document = self.document_in_front().map(|d| d.focus_handle(cx));
        self.returns_to_field(window, cx)
            || document.is_some() && document == self.returns_to(window, cx)
    }

    /// The document that the active square shows, if it shows one.
    fn document_in_front(&self) -> Option<&Entity<DocumentFlow>> {
        let ui = self.front().and_then(|id| self.ui.get(&id));
        ui.filter(|ui| ui.shows_document()).map(|ui| &ui.document)
    }

    fn returns_to(&self, window: &Window, cx: &App) -> Option<FocusHandle> {
        self.place_of_focus(self.front()?, window, cx)
    }
}

impl BrowserWindow {
    /// A key was pressed in the window, before any binding or listener hears of it: whether it was
    /// taken. There is one such place, for every interceptor of the program hears every key, also
    /// one that another took.
    pub(super) fn key_first(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.key_now = KeyNow::default();
        self.tip_sent_away(cx);
        self.note_told_links();
        if menu_has_focus(&event.context_stack) {
            return false;
        }
        let k = &event.keystroke;
        let escapes = k.key == "escape" && !k.modifiers.modified();
        self.key_now.taken = self.key_there_and_back(k, cx)
            || self.key_of_web_view(k, window, cx)
            || self.key_taken(k, window, cx)
            // While something is dragged there are its own way out and the commands, and nothing is typed.
            || (self.drag.is_moving() && !escapes && !is_of_command(k, cx))
            || (escapes && (self.close_first(window, cx) || self.leave_chrome(window, cx)))
            || self.key_in_overlay(k, window, cx)
            || self.key_in_bar(k, window, cx)
            || self.key_calls_down(k, window, cx)
            || self.overlay_key(k, window, cx)
            || self.tab_to_prompt(k, window, cx);
        if !self.key_now.taken {
            self.go_past_fields(k, cx, window);
        }
        self.key_now.taken
    }

    /// Key `k` goes where it does. If that is Tab, and to a text field that its page has off, the focus goes on
    /// from there the same way: the toolkit stops at each field.
    fn go_past_fields(&self, k: &Keystroke, cx: &mut Context<Self>, window: &mut Window) {
        let m = k.modifiers;
        if k.key != "tab" || m.control || m.alt || m.platform || m.function {
            return;
        }
        let go = match m.shift {
            true => Window::focus_prev,
            false => Window::focus_next,
        };
        let view = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let Some(view) = view.upgrade() else { return };
            // Each at the most once, for there may be nothing else to go to.
            let fields = view.read(cx).ui.values().map(|ui| ui.inputs.count()).sum();
            for _ in 0..fields {
                let mut pages = view.read(cx).ui.values();
                if !pages.any(|ui| ui.inputs.is_in_one_off(window, cx)) {
                    return;
                }
                go(window, cx);
            }
        });
    }

    /// Key `k` was pressed. While the active square is on its way to the stage it is there at once, with
    /// what had the focus in it, and the key goes there: the user types to what they called, and Tab goes
    /// on from it. Whether that was so. A command of the browser's that is not for what is in a page
    /// ([`is_shortcut`]) leaves it in the air. A key held down since before is for what was there then, and
    /// does nothing.
    fn key_calls_down(
        &mut self,
        k: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let front = self.front().filter(|id| self.in_the_air(*id));
        let is_for_it = !k.is_modifier_key() && !(k.modifiers.secondary(cx) && is_shortcut(k, cx));
        let Some(id) = front.filter(|_| is_for_it) else {
            return false;
        };
        let (k, view) = (k.clone(), cx.weak_entity());
        // Not before the listeners heard of this one, or they would do in the page what it does there. And
        // what is to get it is drawn before it is dispatched again.
        window.defer(cx, move |window, cx| {
            let landed = view.update(cx, |w, cx| {
                let is_pressed = !w.key_now.held;
                if is_pressed {
                    // It is this press that comes again, and no repetition of it.
                    w.down = None;
                    w.call_down(id);
                    w.landed(id, window);
                    cx.notify();
                }
                is_pressed
            });
            if landed.is_ok_and(|landed| landed) {
                window.dispatch_keystroke(k, cx);
            }
        });
        true
    }

    /// Key `k` was pressed: whether it is one of [`THERE_AND_BACK`]. What it does waits for the event, which
    /// comes right after this and says whether the key is held ([`BrowserWindow::key_down`]).
    fn key_there_and_back(&mut self, k: &Keystroke, cx: &App) -> bool {
        let keys = THERE_AND_BACK.iter().find(|keys| is_pressed(keys, k, cx));
        let action = keys.and_then(|keys| shortcut(keys));
        self.key_now.waits = action.map(Once::Does);
        self.key_now.waits.is_some()
    }

    /// A key went down in the window: the first listener there hears of it, after what
    /// [`BrowserWindow::key_first`] made of it and before all others. It does what waited for it unless the
    /// key was down before, or else what the page bound it to, or what [`LEFT_TO_PAGES`] does. Not every
    /// platform says of a press that it is a repetition: there it is one until some key is released, or no
    /// longer came. On macOS, which says so, no release of a key is told while command is held.
    pub(super) fn key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke.key;
        let now = self.clock(cx);
        let was_down = self
            .down
            .as_ref()
            .is_some_and(|(down, came)| down == key && now.saturating_sub(*came) <= REPEATS_WITHIN);
        let is_new = !event.is_held && !was_down;
        if !cfg!(target_os = "macos") {
            self.down = Some((key.clone(), now));
        }
        self.key_now.held = !is_new;
        if !self.key_now.taken {
            if !self.page_key(event, window, cx) {
                self.key_after_page(event, window, cx);
            }
            return;
        }
        cx.stop_propagation();
        match self.key_now.waits.take().filter(|_| is_new) {
            Some(Once::Does(action)) => window.dispatch_action(action, cx),
            Some(Once::Closes(tab)) => self.close_from_bar(tab, window, cx),
            None => {}
        }
    }

    /// Key `k` was pressed: whether it is one of the browser's that no page can name, which does what it
    /// does. It is taken here, also where nothing comes of it, so that it means the same wherever the focus
    /// is: a text field binds two of the arrows with `alt` on some platforms.
    fn key_taken(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let keys = unnamed_keys().find(|keys| is_pressed(keys, k, cx));
        let Some(action) = keys.and_then(shortcut) else {
            return false;
        };
        if action.as_any().is::<AskAbout>() && self.edit_goes_to_web_view() {
            // An HTML page has menus of its own.
            return false;
        }
        match action.as_any().downcast_ref() {
            Some(OnStage(command)) => self.on_stage(*command, window, cx),
            None => window.dispatch_action(action, cx),
        }
        true
    }

    /// What is open now, each thing asked of where it is kept.
    fn open_now(&mut self, window: &Window, cx: &App) -> Open {
        let id = self.active_id();
        Open {
            drag: self.drag.is_moving(),
            page: self.has_keys(id, window, cx) && self.page_with_open(id).is_some(),
            overlay: self.overlay.clone(),
            find: self.find_is_open(),
            comparison: self.comparison.is_open(),
            address: self.front().is_some() && self.tabs.active().typing().is_text(),
        }
    }

    /// Closes the first of what is open ([`Open::first`]): whether it did. What a page has open the page
    /// closes, by its own rules ([`BrowserWindow::overlay_key`]).
    pub(super) fn close_first(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.open_now(window, cx).first() {
            None | Some(Layer::Page) => return false,
            Some(Layer::Drag) => self.give_up_drag(cx),
            Some(Layer::Overlay(Overlay::Composer)) => self.drop_composer(cx),
            Some(Layer::Overlay(_)) => self.set_overlay(None, cx),
            Some(Layer::Find) => self.close_find(cx),
            Some(Layer::Comparison) => self.compare_answers(cx),
            Some(Layer::Address) => {
                let id = self.active_id();
                let ui = self.ui.get(&id);
                let has_keys = ui.is_some_and(|ui| has_focus(&ui.url, window, cx));
                self.end_typing(id);
                // A button that they went to stays where they are.
                if has_keys {
                    self.leave_address(id, window, cx);
                }
            }
        }
        cx.notify();
        true
    }

    /// The user does not type the address of tab `id` any more. Its field is drawn no more, and if that had
    /// the focus the next frame gives it to something else ([`BrowserWindow::bring_focus_back`]).
    pub(super) fn end_typing(&mut self, id: TabKey) {
        let tab = self.tabs.tab_mut(id);
        if let Some(tab) = tab.filter(|tab| tab.typing().is_text()) {
            tab.type_event(TypingEvent::Escape);
        }
    }

    /// Key `k` was pressed while an overlay may be open: whether it moved the focus in the overlay, as Up and
    /// Down do from one of its stops of Tab to another, and Home and End in a menu to the first and the last;
    /// or scrolled the lines of a menu or of the sheet. Left and Right go between the buttons of the composer,
    /// which are beside each other. What they and the others do in its field is its own
    /// ([`BrowserWindow::key_in_composer`]). Tab itself is left to the root of the window, which keeps it in
    /// the overlay ([`BrowserWindow::render_overlay`]).
    fn key_in_overlay(
        &mut self,
        k: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(overlay) = &self.overlay else {
            return false;
        };
        let is_menu = matches!(overlay, Overlay::Menu | Overlay::Context { .. });
        let is_composer = *overlay == Overlay::Composer;
        // Space presses the row that has the focus.
        let presses = k.key == "space" && !k.modifiers.modified() && self.rows.have_focus(window);
        let is_bare = !k.modifiers.modified();
        let (step, from): (fn(&mut Window, &mut App), Option<Key>) = match k.key.as_str() {
            "up" if is_bare => (Window::focus_prev, None),
            "down" if is_bare => (Window::focus_next, None),
            "left" if is_bare && is_composer => (Window::focus_prev, None),
            "right" if is_bare && is_composer => (Window::focus_next, None),
            "home" if is_bare && is_menu => (Window::focus_next, Some(Key::Start)),
            "end" if is_bare && is_menu => (Window::focus_prev, Some(Key::End)),
            _ => {
                let has_lines = is_menu || *overlay == Overlay::Shortcuts;
                let scrolls = scrolls_lines(k, cx).filter(|_| has_lines && !presses);
                if let Some(key) = scrolls {
                    self.rows.scroll(key);
                    window.refresh();
                }
                return scrolls.is_some();
            }
        };
        if let Some(end) = from {
            // Round from what holds them all. What cannot have the focus there is seen too.
            window.focus(&self.overlay_focus, cx);
            self.rows.scroll(end);
        }
        if let Some(taken) = self.key_in_composer(&k.key, window, cx) {
            return taken;
        }
        let mut passed = Vec::new();
        loop {
            step(window, cx);
            if self.overlay_focus.contains_focused(window, cx) {
                return true;
            }
            let at = window.focused(cx);
            if passed.contains(&at) {
                // It has no stops.
                window.focus(&self.overlay_focus, cx);
                return true;
            }
            passed.push(at);
        }
    }

    /// Key `k` was pressed while a web view may have the keyboard focus. It took that focus from the
    /// window by itself (a click in its page), so that one of the window's text fields may have what
    /// GPUI calls the focus, and a shortcut would go there. It goes to the active square instead,
    /// which is that of the web view, and an edit key on to the web view.
    fn key_of_web_view(
        &mut self,
        k: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(native) = self.native.clone().filter(|n| n.has_focus()) else {
            return false;
        };
        if self.overlay.is_some() {
            // No web view shows under it, and it would have the focus again before the key came back.
            native.release_focus();
            return false;
        }
        self.adopt_native_focus(cx);
        let ui = self.ui.get(&self.active_id());
        let in_no_field =
            self.focus_is_free(window) || ui.is_some_and(|ui| ui.page_focus.is_focused(window));
        // Whether an HTML page has a use for this one is not known: it is left to it.
        let left_to_it = is_pressed(LEFT_TO_PAGES, k, cx);
        if !k.modifiers.secondary(cx) || in_no_field || left_to_it {
            return false;
        }
        self.take_focus(&self.focus.clone(), window, cx);
        match edit_command(k, cx) {
            Some(command) => cx
                .spawn(async move |_, _| {
                    native.edit(command);
                })
                .detach(),
            None => {
                let k = k.clone();
                window.defer(cx, move |window, cx| {
                    window.dispatch_keystroke(k, cx);
                });
            }
        }
        true
    }

    // --- The focus ---------------------------------------------------------------------------
    //
    // A key goes to what has the focus. From what the last frame did not draw it goes nowhere, and
    // no shortcut does anything: so the focus is always in something that is drawn. Where nothing
    // else can have it, the window's root has it, which stands for the active square while that is
    // the only one; with several, the active square itself does, for Tab goes on from there. Neither
    // counts as what had the focus in the page: that is what gets it back. A document takes it from
    // either, as soon as it is there.

    /// What has the focus while nothing else does.
    pub(super) fn free_focus(&self) -> FocusHandle {
        let several = self.tabs.desks().on_screen().len() > 1;
        let square = self.front().filter(|id| several && !self.in_the_air(*id));
        let square = square.and_then(|id| self.ui.get(&id));
        square.map_or(&self.focus, |ui| &ui.square_focus).clone()
    }

    /// Whether nothing has the focus.
    pub(super) fn focus_is_free(&self, window: &Window) -> bool {
        let square = self.front().and_then(|id| self.ui.get(&id));
        self.focus.is_focused(window) || square.is_some_and(|ui| ui.square_focus.is_focused(window))
    }

    /// Has the active square be the one with the focus, once per frame and before the pages are
    /// made. What it leaves for a page to be given ([`BrowserWindow::refocus`]) that page is given
    /// as it is made.
    pub(super) fn settle_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on_screen = self.tabs.desks().on_screen();
        for id in &on_screen {
            if let Some(ui) = self.ui.get_mut(id)
                && let Some(focused) =
                    (ui.focused(window, cx)).or_else(|| ui.question_focused(window, cx))
            {
                ui.had_focus = Some(focused);
                // Tab went on from its address into the page. In an empty tab there is none, only a button.
                if self.tabs.tab(*id).is_some_and(|tab| !tab.is_blank()) {
                    self.end_typing(*id);
                }
            }
        }
        if self.is_in_menu(window) {
            return;
        }
        if self.overlay.is_some() {
            self.focus_overlay(window, cx);
            (self.refocus, self.leaves_find) = (false, false);
            return;
        }
        if self.find_focus.is_focused(window) && self.find_has_row(window) {
            let field = self.find_input.focus_handle(cx);
            self.take_focus(&field, window, cx);
        }
        let leaves_find = std::mem::take(&mut self.leaves_find);
        if has_focus(&self.find_input, window, cx) || self.find_focus.is_focused(window) {
            // No move of the stage takes the focus from who types there. Once find is closed the
            // active square has it.
            self.refocus = leaves_find || !self.find_is_open();
        }
        if !self.refocus
            && let Some(id) = self.square_with_focus(window, cx)
            && id != self.active_id()
        {
            // Tab went on into another square. That is later than what its page wanted the focus for
            // meanwhile.
            let _ = self.apply_stage(StageMove::Focus(id), cx);
            self.refocus = false;
            if let Some(frame) = self.interactive_page(id)
                && let Some(ui) = self.ui.get_mut(&id)
            {
                ui.follow = Follow {
                    asked: false,
                    moves: frame.controls().focus_moves(),
                };
            }
        }
        if self.refocus && self.front().is_none_or(|id| self.in_the_air(id)) {
            self.give_focus_beside(window, cx);
        }
        if !self.refocus {
            self.bring_focus_back(window, cx);
        }
    }

    /// Brings the focus back to the window when what had it is not drawn any more: its square went,
    /// or its page changed. The frame that leaves it out is the one being made, so this is done
    /// again after it. Find keeps it while it has no row: nothing takes what is typed then, for it was
    /// meant for no page, and the field has it again with the row.
    pub(super) fn bring_focus_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            self.focus_overlay(window, cx);
        } else if self.focus.is_focused(window) || self.focus_is_nowhere(window, cx) {
            let typed_there = self.find_is_open() && has_focus(&self.find_input, window, cx);
            let to = match typed_there {
                true => self.find_focus.clone(),
                false => self.free_focus(),
            };
            self.take_focus(&to, window, cx);
        }
    }

    /// Has the overlay that is open have the focus, in its field if it has one. What of it has the focus
    /// keeps it, as does a menu of the component library. That takes it before it is drawn: where
    /// something else is that was given the focus since the last frame, the next one tells. Before the
    /// first frame only the window itself was.
    fn focus_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer_open() && self.composer.is_none() {
            // Its field is made with its first frame. What had the focus as a whole would keep it from that.
            return;
        }
        let focused = window.focused(cx);
        let is_other = self.seen.is_some() && focused.is_some() && focused != self.seen;
        let is_new = is_other && window.context_stack().is_empty();
        let to = self.overlay_field(cx);
        // A press beside its field leaves the focus on the overlay as a whole.
        let is_beside = to.is_some() && self.overlay_focus.is_focused(window);
        let has_it = self.overlay_focus.contains_focused(window, cx) && !is_beside;
        if is_new || self.is_in_menu(window) || has_it {
            return;
        }
        let to = to.unwrap_or_else(|| self.overlay_focus.clone());
        self.take_focus(&to, window, cx);
    }

    /// Whether the focus is in nothing that is drawn. The address field is drawn only while the user
    /// types in it.
    fn focus_is_nowhere(&self, window: &Window, cx: &App) -> bool {
        let Some(focused) = window.focused(cx) else {
            return true;
        };
        let mut fields = self.ui.iter();
        if let Some((id, _)) = fields.find(|(_, ui)| has_focus(&ui.url, window, cx)) {
            let typing = self.tabs.tab(*id).is_some_and(|t| t.typing().is_text());
            return !typing || !self.tabs.desks().is_on_screen(*id);
        }
        if has_focus(&self.find_input, window, cx) {
            // Drawn while find has a row, whatever is on the stage. When find closed, the frame that
            // leaves it out gives the focus to the active square.
            return self.find_is_open() && !self.find_has_row(window);
        }
        // All that is in the window is in its key context, and what the last frame did not draw in
        // none. What was given the focus since is drawn by the next one.
        self.seen.as_ref() == Some(&focused) && window.context_stack().is_empty()
    }

    /// Whether a menu of the component library has the focus. A window that has drawn nothing has no
    /// contexts to ask for.
    pub(super) fn is_in_menu(&self, window: &Window) -> bool {
        self.seen.is_some() && menu_has_focus(&window.context_stack())
    }

    /// The square on screen with the focus: in its page area, in its address field, in the field of its next
    /// question, or on anything of the browser's that is drawn in it.
    fn square_with_focus(&self, window: &Window, cx: &App) -> Option<TabKey> {
        let mut on_screen = self.tabs.desks().on_screen().into_iter();
        on_screen.find(|id| {
            self.ui.get(id).is_some_and(|ui| {
                ui.focused(window, cx).is_some()
                    || has_focus(&ui.url, window, cx)
                    || ui.question_focused(window, cx).is_some()
                    || ui.square_focus.contains_focused(window, cx)
            })
        })
    }

    /// The page of tab `id` was made for this frame. The active square gets the focus if a move of the stage
    /// asked for that. And a document has it as soon as it is there and nothing else has, for its keys scroll
    /// it and select in it; it gives it up with the frame that shows another page.
    pub(super) fn focus_asked(&mut self, id: TabKey, window: &mut Window, cx: &mut Context<Self>) {
        if id != self.active_id() || self.is_in_menu(window) {
            return;
        }
        if self.refocus {
            return self.give_focus(id, window, cx);
        }
        let Some(ui) = self.ui.get(&id) else { return };
        let document = ui.document.focus_handle(cx);
        if !ui.shows_document() {
            if document.is_focused(window) {
                self.take_focus(&self.free_focus(), window, cx);
            }
            return;
        }
        let is_free = self.focus_is_free(window)
            && !self.drag.is_moving()
            // The keyboard is not the window's then.
            && !self.edit_goes_to_web_view();
        if is_free {
            self.take_focus(&document, window, cx);
        }
    }

    /// Gives the focus to square `id`, the active one: to what an overlay took it from, else to the field of
    /// its address while the user types in it, and in an empty tab, else to what had it there last, unless
    /// nothing had it when the overlay opened, else to the field of the next question of a conversation, else
    /// to its document, else to what stands for the square.
    pub(super) fn give_focus(&mut self, id: TabKey, window: &mut Window, cx: &mut Context<Self>) {
        self.refocus = false;
        self.open_empty_address(id);
        self.fill_address(id, window, cx);
        let Some(to) = self.place_of_focus(id, window, cx) else {
            return;
        };
        self.take_focus(&to, window, cx);
        self.place_has_it();
        if let Some(ui) = self.ui.get_mut(&id) {
            ui.focus_returned(window, cx);
        }
    }

    /// The same with nothing on the stage: to what an overlay took it from, else to the window.
    fn give_focus_beside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refocus = false;
        let held = self.held_in(None, window, cx);
        let to = held.unwrap_or_else(|| self.focus.clone());
        self.take_focus(&to, window, cx);
        self.place_has_it();
    }

    /// The place that an overlay took the focus from has it again, and once: a command that has another
    /// square be the active one after that gives it to the page there.
    fn place_has_it(&mut self) {
        if matches!(self.held, Some(Held::Place(_))) {
            self.held = None;
        }
    }

    /// What gets the focus in square `id` ([`BrowserWindow::give_focus`]).
    fn place_of_focus(&self, id: TabKey, window: &Window, cx: &App) -> Option<FocusHandle> {
        let (tab, ui) = (self.tabs.tab(id)?, self.ui.get(&id)?);
        let question = ui.question.as_ref().map(|q| q.field.focus_handle(cx));
        let had_none = self.held == Some(Held::Nothing(id));
        let had = ui.had_focus.as_ref().filter(|_| !had_none);
        let had = had.filter(|had| ui.holds(had, cx));
        Some(if let Some(held) = self.held_in(Some(id), window, cx) {
            held
        } else if tab.typing().is_text() || tab.is_blank() {
            ui.url.focus_handle(cx)
        } else if let Some(had) = had {
            had.clone()
        } else if let Some(question) = question {
            question
        } else if ui.shows_document() {
            ui.document.focus_handle(cx)
        } else {
            self.free_focus()
        })
    }

    /// The address field of square `id` closes with nothing opened. In a conversation the user goes on with
    /// the question they were typing. Elsewhere nothing has the focus then.
    pub(super) fn leave_address(
        &mut self,
        id: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ui.get(&id).is_some_and(|ui| ui.question.is_some()) {
            self.refocus = true;
        } else {
            self.take_focus(&self.focus.clone(), window, cx);
        }
    }

    /// Moves the focus to `to`: the one way the window itself does. A press moves it by itself.
    pub(super) fn take_focus(
        &mut self,
        to: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !to.is_focused(window) {
            self.end_composition(window, cx);
            window.focus(to, cx);
        }
        self.seen_since = Some(to.clone());
    }

    /// The field with the focus keeps what an input method is composing in it, as it stands. A field
    /// that only loses the focus goes on composing: the next letter typed in it would take the
    /// place of what was.
    pub(super) fn end_composition(&self, window: &mut Window, cx: &mut Context<Self>) {
        let mut fields: Vec<_> = self.ui.values().map(|ui| ui.url.clone()).collect();
        fields.push(self.find_input.clone());
        if let Some(field) = fields.iter().find(|f| has_focus(f, window, cx)) {
            field.update(cx, |s, cx| s.unmark_text(window, cx));
        }
        // Those of several lines.
        let questions = self.ui.values().filter_map(|ui| ui.question.as_ref());
        let mut fields: Vec<_> = questions.map(|q| q.field.clone()).collect();
        fields.extend(self.composer.as_ref().map(|c| c.field().clone()));
        if let Some(field) = fields.iter().find(|f| has_focus(f, window, cx)) {
            field.update(cx, |s, cx| s.unmark_text(window, cx));
        }
        for ui in self.ui.values() {
            ui.inputs.end_composition(window, cx);
        }
    }

    // --- Scrolling an interactive page -------------------------------------------------------

    /// The user pressed a key that scrolls: the interactive page in front takes it, when the
    /// focus is on the window or in the page. One that scrolls nothing goes on, to whatever else
    /// it means where the focus is: a text field keeps every one of its keys, and Space presses
    /// what has the focus.
    pub(super) fn scroll_key(
        &mut self,
        key: Key,
        space: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let moved = self.front().filter(|id| self.is_drawn(*id)).filter(|id| {
            let Some((ui, page)) =
                (self.ui.get(id)).and_then(|ui| Some((ui, ui.scrolls.as_ref()?)))
            else {
                return false;
            };
            let here = self.focus_is_free(window) || ui.page_focus.contains_focused(window, cx);
            let pressed = space && ui.focus.takes_space(window, cx);
            here && !pressed && ui.inputs.focused(window, cx).is_none() && page.key(key)
        });
        match moved {
            Some(id) => self.page_scrolled(id, cx),
            None if self.scroll_said(key, space, window, cx) => {}
            None => cx.propagate(),
        }
    }

    /// The interactive page of tab `id` was scrolled: it is drawn again, and once it rests, the
    /// links in view are fetched ahead.
    pub(super) fn page_scrolled(&mut self, id: u64, cx: &mut Context<Self>) {
        self.schedule_idle(id, cx);
        cx.notify();
    }

    /// The page of tab `id` is asked for `rows` of its long list `list`, by where the last frame
    /// drew it. One that cannot be asked yet is asked after a later frame.
    pub(super) fn page_viewport(
        &mut self,
        id: u64,
        list: rweb_view::NodeId,
        rows: rweb_view::RowRange,
        cx: &mut Context<Self>,
    ) {
        let Some(tasks) = self.tabs.tab(id).and_then(|t| t.viewport(list, rows)) else {
            return;
        };
        if let Some(page) = self.ui.get(&id).and_then(|ui| ui.scrolls.as_ref()) {
            page.asked(list, rows);
        }
        self.run_tasks(id, tasks, cx);
        // Another list of it may need rows too: it is asked for after the next frame.
        cx.notify();
    }

    /// A key pressed in the window: when the page has the focus and bound it, its node is
    /// activated as a click activates it, and the key goes no further. One held down does so
    /// once. Returns whether the page took it.
    fn page_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // The page has the keys while the focus is in it, or nowhere: not while it is in a field
        // or a button of the browser's.
        let id = self.active_id();
        if !self.has_keys(id, window, cx) {
            return false;
        }
        let composes = |ui: &TabUi| ui.inputs.is_composing(window, cx);
        if event.keystroke.key == "enter" && self.ui.get(&id).is_some_and(composes) {
            // It ends that, and is no key of the page's.
            return false;
        }
        let tab = self.tabs.active_mut();
        let Some(node) = tab.shortcut(&stroke(&event.keystroke, cx)) else {
            return self.link_key(id, event, window, cx);
        };
        cx.stop_propagation();
        if self.key_now.held {
            return true;
        }
        match tab.link_at(node) {
            Some(href) => self.follow_page_link(id, node, &href, cx),
            None => self.click_page(id, node, cx),
        }
        true
    }

    /// A key was pressed that the page did not take: [`LEFT_TO_PAGES`] is the browser's now. It is not where
    /// the page bound it to what cannot be used now, where something that is open in the page or lies over
    /// it has the keys, and where a web view does.
    fn key_after_page(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !is_pressed(LEFT_TO_PAGES, &event.keystroke, cx) {
            return;
        }
        let in_web_view = |native: &Rc<dyn NativeWebViews>| native.has_focus();
        let bound = self.has_keys(self.active_id(), window, cx)
            && self.active().binds(&stroke(&event.keystroke, cx));
        if bound || self.native.as_ref().is_some_and(in_web_view) {
            return;
        }
        let first = self.open_now(window, cx).first();
        if !matches!(first, Some(Layer::Drag | Layer::Page | Layer::Overlay(_))) {
            cx.stop_propagation();
            self.search_or_ask(window, cx);
        }
    }

    /// The page of tab `id` has the keys and did not bind this one: Enter with the secondary key held, on a
    /// link of it, opens that beside its square, as a click with the key held does. Says whether it did.
    fn link_key(
        &mut self,
        id: TabKey,
        event: &KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !is_pressed("secondary-enter", &event.keystroke, cx) {
            return false;
        }
        let node = self.ui.get(&id).and_then(|ui| ui.focus.node(window, cx));
        let link = node.and_then(|node| Some((node, self.tabs.tab(id)?.link_at(node)?)));
        let Some((node, href)) = link else {
            return false;
        };
        cx.stop_propagation();
        if !self.key_now.held {
            self.page_link_clicked(id, node, &href, true, cx);
        }
        true
    }

    /// Whether the page of tab `id` has the keys: its square is the active one and on screen, the
    /// focus is in the page, or nowhere, no overlay of the browser's is open, and nothing is dragged.
    fn has_keys(&self, id: TabKey, window: &Window, cx: &App) -> bool {
        let ui = self.ui.get(&id);
        let on_page = || ui.is_some_and(|ui| ui.focused(window, cx).is_some());
        self.front() == Some(id)
            && !self.in_the_air(id)
            && self.overlay.is_none()
            && !self.drag.is_moving()
            && (self.focus_is_free(window) || on_page())
    }

    /// Whether a dialog that opens in the page of tab `id` takes the focus from outside of the page: from
    /// a button of the browser's. Not from an answer to what a page asks for, which is the user's to
    /// give, nor while an address is typed or what the browser shows lies over the page.
    fn gives_way_to_dialog(&self, id: TabKey, window: &Window, cx: &App) -> bool {
        let mut answers = self.ui.values().flat_map(|ui| &ui.prompt_focus);
        self.front() == Some(id)
            && !self.tabs.active().typing().is_text()
            && self.overlay.is_none()
            && !answers.any(|answer| answer.is_focused(window))
            && self.is_on_button(window, cx)
    }

    // --- Dialogs, popovers and menus of the page ---------------------------------------------

    /// The page of tab `id`, when it is drawn as an interactive one.
    pub(super) fn interactive_page(&mut self, id: TabKey) -> Option<PageFrame> {
        self.ui.get(&id)?.scrolls.as_ref()?;
        match self.tabs.tab_mut(id)?.render() {
            PageView::Page {
                output: PageOutput::Element(frame),
                ..
            } => Some(frame),
            _ => None,
        }
    }

    /// The same, when it has a dialog, popover or menu open.
    fn page_with_open(&mut self, id: TabKey) -> Option<PageFrame> {
        let frame = self.interactive_page(id)?;
        let open = frame.controls().open_overlays().next().is_some();
        open.then_some(frame)
    }

    /// Key `k` was pressed, before anything else is made of it: whether it did something in what
    /// the page has open. In a dialog, Tab goes round what can take the focus in it.
    pub(super) fn overlay_key(
        &mut self,
        k: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let m = &k.modifiers;
        let id = self.active_id();
        if m.control || m.alt || m.platform || m.function || !self.has_keys(id, window, cx) {
            return false;
        }
        let Some(frame) = self.page_with_open(id) else {
            return false;
        };
        // The controls hear where the focus is before they are asked what the key does with it.
        if let Some(action) = self.focus_to_tell(id, &frame, window, cx) {
            self.act_page(id, action, cx);
        }
        let Some(frame) = self.page_with_open(id) else {
            return false;
        };
        let (tree, controls) = (frame.tree(), frame.controls());
        let typed = k.key_char.as_deref();
        let typed = typed.filter(|_| k.key.chars().count() == 1);
        let action = OverlayKey::named(typed.unwrap_or(&k.key))
            .and_then(|key| controls.overlay_key(tree, key))
            .or_else(|| {
                let modal = controls.modal(tree).filter(|_| k.key == "tab")?;
                let ui = self.ui.get(&id)?;
                let stops = page::stops(&frame, modal, ui.scrolls.as_ref()?);
                let last = stops.len().checked_sub(1)?;
                let has_it = ui.inputs.focused(window, cx);
                let has_it = has_it.or_else(|| ui.focus.node(window, cx));
                let at = stops.iter().position(|n| Some(*n) == has_it);
                let to = match (at, m.shift) {
                    (Some(at), false) if at < last => at + 1,
                    (_, false) => 0,
                    (Some(at), true) if at > 0 => at - 1,
                    (_, true) => last,
                };
                // An option is not a control: the window alone knows which one has the focus.
                self.focus_node(id, stops[to], window, cx);
                None
            });
        let tabbed = k.key == "tab" && controls.modal(tree).is_some();
        let Some(action) = action else {
            return tabbed;
        };
        self.act_page(id, action, cx);
        if let Some(ui) = self.ui.get_mut(&id) {
            ui.follow.asked = true;
        }
        true
    }

    /// Gives the focus to node `node` of the page of tab `id`.
    fn focus_node(
        &self,
        id: u64,
        node: rweb_view::NodeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ui) = self.ui.get(&id) else { return };
        if !ui.inputs.focus(node, window, cx)
            && let Some(handle) = ui.focus.get(node).cloned()
        {
            window.focus(&handle, cx);
        }
    }

    /// What the controls of the page `frame` of tab `id` are to be told of the focus the window
    /// has, if it is not what they say. They need to know only while something is open: a text
    /// input says it by itself.
    fn focus_to_tell(
        &self,
        id: u64,
        frame: &PageFrame,
        window: &Window,
        cx: &App,
    ) -> Option<rweb_view::Action> {
        use rweb_view::Action;
        let ui = self.ui.get(&id)?;
        let (tree, controls) = (frame.tree(), frame.controls());
        let node = ui.inputs.focused(window, cx);
        let node = node.or_else(|| ui.focus.node(window, cx)).map(|node| {
            // An option's is its list's.
            match tree.get(node).map(|n| (n.kind(), n.parent())) {
                Some((rweb_view::NodeKind::Known(rweb_view::Element::Option), Some(list))) => list,
                _ => node,
            }
        });
        let node = node.filter(|node| controls.can_focus(tree, *node));
        if node == controls.focus().node() {
            return None;
        }
        Some(node.map_or(Action::Blur, Action::Focus))
    }

    /// Gives the focus to what the controls of the page `frame` of tab `id` have it on, when they moved
    /// it there since they were last followed, or the window has it outside of an open dialog. Whether
    /// they were followed, or will be: not while the page does not have the keys.
    pub(super) fn follow_focus(
        &mut self,
        id: TabKey,
        frame: &PageFrame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (tree, controls) = (frame.tree(), frame.controls());
        let is_modal = controls.modal(tree).is_some();
        let has_keys =
            self.has_keys(id, window, cx) || is_modal && self.gives_way_to_dialog(id, window, cx);
        let Some(ui) = self.ui.get_mut(&id) else {
            return false;
        };
        let moves = controls.focus_moves();
        let follow = std::mem::take(&mut ui.follow.asked) || ui.follow.moves != moves;
        ui.follow.moves = moves;
        let node = ui.inputs.focused(window, cx);
        let node = node.or_else(|| ui.focus.node(window, cx));
        let outside = node.is_some_and(|node| controls.is_inert(tree, node));
        if !has_keys && follow && is_modal {
            // A dialog waits for it, for nothing else of the page can have it until that closes.
            ui.follow.asked = true;
            return true;
        }
        if !has_keys || !(follow || outside) {
            return false;
        }
        let to = controls.focus().node();
        let to = to.filter(|to| controls.can_focus(tree, *to));
        if let Some(to) = to.or(controls.modal(tree)) {
            self.focus_node(id, to, window, cx);
        }
        true
    }

    /// Brings the window's focus and the one the controls of the page `frame` of tab `id` have in
    /// line, as the page is drawn. The controls move it when something opens or closes; else the
    /// window does, but not out of a dialog.
    pub(super) fn sync_focus(
        &mut self,
        id: u64,
        frame: &PageFrame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if id != self.active_id() || self.overlay.is_some() || self.drag.is_moving() {
            // What its page wants the focus for waits until the square is the active one, and until
            // the browser's overlay is closed and what is dragged is let go of.
            return;
        }
        if self.follow_focus(id, frame, window, cx) {
            return;
        }
        if frame.controls().open_overlays().next().is_some()
            && let Some(action) = self.focus_to_tell(id, frame, window, cx)
        {
            let window = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = window.update(cx, |w, cx| w.act_page(id, action, cx));
            });
        }
    }

    /// The pointer was pressed anywhere in the window, before what is under it hears of it: what
    /// a page on screen has open and it is outside of closes.
    pub(super) fn page_pressed(&mut self, window: &Window, cx: &mut Context<Self>) {
        for id in self.tabs.desks().on_screen() {
            let Some(frame) = self.page_with_open(id) else {
                continue;
            };
            let closes = frame.controls().open_overlays().any(|o| {
                let overlay = frame.tree().overlay(o);
                overlay.is_some_and(|o| o.kind != OverlayKind::Dialog)
            });
            if closes {
                let node = self.ui.get(&id).and_then(|ui| ui.overs.pressed(window));
                self.act_page(id, rweb_view::Action::Press(node), cx);
            }
        }
    }

    /// The pointer came onto a node with a tooltip of the page of tab `id`, or left one: another
    /// shows, now or once it rested there.
    pub(super) fn tip_moved(&mut self, id: u64, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let left = self.ui.get(&id).and_then(|ui| ui.tips.borrow().due(now));
        let Some(work) = self.work_of(id) else {
            return;
        };
        work.tip_wait = left.map(|left| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(left).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
        });
        cx.notify();
    }

    /// The user pressed a key or a button of the pointer: a tooltip is in the way, in whatever
    /// square it is, and so is the tip of a button.
    pub(super) fn tip_sent_away(&mut self, cx: &mut Context<Self>) {
        for id in self.tabs.desks().on_screen() {
            let away = |ui: &TabUi| ui.tips.borrow_mut().send_away();
            if self.ui.get(&id).is_some_and(away) {
                if let Some(work) = self.work.get_mut(&id) {
                    work.tip_wait = None;
                }
                cx.notify();
            }
        }
        self.button_tip_sent_away(cx);
    }

    /// Follows link `href`, which is node `node` of the page of tab `id`. In a menu it closes it.
    pub(super) fn follow_page_link(
        &mut self,
        id: u64,
        node: rweb_view::NodeId,
        href: &str,
        cx: &mut Context<Self>,
    ) {
        self.page_link_clicked(id, node, href, false, cx);
    }

    /// The same, beside its square with `split`.
    pub(super) fn page_link_clicked(
        &mut self,
        id: TabKey,
        node: rweb_view::NodeId,
        href: &str,
        split: bool,
        cx: &mut Context<Self>,
    ) {
        if self.page_with_open(id).is_some() {
            self.act_page(id, rweb_view::Action::Activate(node), cx);
        }
        self.follow(id, href, split, cx);
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    use std::rc::Rc;

    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, TestAppContext, WindowOptions};
    use rweb_runtime::transport::{FetchError, Fetcher, LocalFuture, Request, Response};
    use rweb_runtime::{Embedder, RuntimeLimits};

    use super::*;
    use crate::bsp::TileRect;
    use crate::drag::{Grab, Ground, Press};
    use crate::embedder::BrowserEmbedder;
    use crate::gpui::PlatformFilePicker;

    /// Answers nothing.
    struct Never;

    impl Fetcher for Never {
        fn fetch(&self, _: Request) -> LocalFuture<Result<Response, FetchError>> {
            Box::pin(std::future::pending())
        }
    }

    /// While something is dragged a key that types does nothing, Escape gives the drag up, and a command
    /// is done.
    #[gpui_kit::test]
    fn a_drag_leaves_the_keys_to_escape_and_the_commands(cx: &mut TestAppContext) {
        let embedder = Rc::new(BrowserEmbedder::new());
        let limits = RuntimeLimits::default();
        let shared: Rc<dyn Embedder> = embedder.clone();
        let runtime = Rc::new(crate::runtime(Rc::new(Never), shared, limits, None));
        let (window, view) = cx
            .update(|cx| {
                super::super::init(cx);
                gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
                    let picker = Rc::new(PlatformFilePicker);
                    cx.new(|cx| BrowserWindow::new(runtime, embedder, picker, window, cx))
                })
            })
            .expect("the window opens");
        let press = |cx: &mut TestAppContext, keys: &str| {
            let pressed = cx.update_window(window, |_, w, cx| w.press(keys, cx));
            pressed.expect("the window is open");
            cx.run_until_parked();
        };
        let drags = |cx: &mut TestAppContext| view.update(cx, |w, _| w.drag.is_moving());
        press(cx, "secondary-l");
        press(cx, "a");
        // Its only square is dragged about.
        view.update(cx, |w, _| {
            let desks = w.tabs.desks().clone();
            let ground = Ground {
                window: TileRect::new(0., 0., 800., 600.),
                bar: TileRect::new(0., 0., 800., 40.),
                stage: TileRect::new(0., 40., 800., 560.),
                desks: &desks,
            };
            w.drag.press(Press {
                grab: Grab::Square(w.active_id()),
                at: (400., 60.),
                clicks: 1,
                secondary: false,
            });
            w.drag.moved((400., 300.), &ground);
        });
        assert!(drags(cx));
        let typed = |cx: &mut TestAppContext| {
            view.update(cx, |w, cx| w.ui[&w.active_id()].url.read(cx).value())
        };
        for keys in [
            "a",
            "enter",
            "tab",
            "alt-left",
            "shift-escape",
            "backspace",
            "secondary-backspace",
            "secondary-z",
            "secondary-enter",
            "f6",
        ] {
            press(cx, keys);
            assert!(drags(cx), "{keys}");
            assert_eq!(typed(cx), "a", "{keys}");
        }
        for (keys, there) in [("secondary-alt-i", true), ("f12", false)] {
            press(cx, keys);
            assert_eq!(view.update(cx, |w, _| w.devtools.is_open()), there);
            assert!(drags(cx));
        }
        // The composer opens by the key that is the browser's own, and what was dragged is given up for it.
        let asks = |cx: &mut TestAppContext| view.update(cx, |w, _| w.composer_open());
        press(cx, "secondary-k");
        assert!(!asks(cx) && drags(cx));
        press(cx, "secondary-t");
        assert!(asks(cx) && !drags(cx));
        press(cx, "escape");
        assert!(!asks(cx));
        press(cx, "a");
        assert_eq!(typed(cx), "aa");
        press(cx, "secondary-z");
        assert_ne!(typed(cx), "aa");
    }
}
