//! The browser's commands and its keys: its actions, the one list of its commands ([`COMMANDS`]), what
//! binds their keys and the application's menus; and what a key, or a press of the pointer, does in the
//! interactive page of the active tab. Which square has the keyboard focus, and what in it.
//!
//! What a command is called, its key and what it does are said once, in that list. The application's
//! menus, the browser's own menu, the sheet of shortcuts and [`shortcut`] are made from it, and one
//! that is new is an entry in it, with a listener for its action in the window's `render`. However a
//! command comes, one that cannot be done now does nothing, and one that can closes the overlay that is
//! open and gives the active square the focus before it does anything ([`BrowserWindow::command`]).

use std::rc::Rc;

use gpui_kit::{
    Action, App, Context, EntityInputHandler as _, FocusHandle, Focusable as _, KeyBinding,
    KeyBindingContextPredicate, KeyContext, KeyDownEvent, Keystroke, KeystrokeEvent, Menu,
    MenuItem, OsAction, Window, actions,
};
use rweb_flow::gpui::{
    ScrollLineDown, ScrollLineUp, ScrollPageDown, ScrollPageUp, ScrollToBottom, ScrollToTop,
};
use rweb_view::behaviour;
use rweb_view::overlay::{OverlayKey, OverlayKind};

use super::{BrowserWindow, Follow, NativeWebViews, TabUi, has_focus, page};
use crate::bsp::SplitSide;
use crate::commands::StageCommand;
use crate::desks::StageMove;
use crate::layers::{Layer, Open, Overlay};
use crate::page::PageFrame;
use crate::scroll::Key;
use crate::tab::{BrowserTab, PageOutput, PageView};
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
        /// Shows or hides the menu of the browser's commands.
        ToggleMenu,
        /// Shows or hides the sheet of the browser's keyboard shortcuts.
        ToggleShortcuts,
        /// Has the browser's own rows light on black, or black on light.
        InvertLook,
        /// Quits the browser.
        Quit,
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
    /// What the browser shows about a page.
    About,
    /// What several conversations answered.
    Answers,
    /// What the browser shows of itself.
    Browser,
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
            Self::Load | Self::About | Self::Answers | Self::Browser => "View",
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
    /// Whether a button on screen does it too. The browser's menu leaves it out then.
    pub button: bool,
    /// What does it.
    pub action: fn() -> Box<dyn Action>,
    /// Whether something would come of it now. It does nothing while nothing would.
    pub offered: fn(&BrowserWindow, &App) -> bool,
}

impl Command {
    /// The command that `action` does.
    pub fn of(action: &dyn Action) -> Option<&'static Self> {
        COMMANDS.iter().find(|c| (c.action)().partial_eq(action))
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

/// A command that is always offered, and that no button on screen does.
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
        button: false,
        action,
        offered: |_, _| true,
    }
}

impl Command {
    /// The same, with a button on screen.
    const fn with_button(mut self) -> Self {
        self.button = true;
        self
    }

    /// The same, offered only while `offered` says so.
    const fn when(mut self, offered: fn(&BrowserWindow, &App) -> bool) -> Self {
        self.offered = offered;
        self
    }
}

/// A command that has the stage do something: it is offered exactly while the stage would.
macro_rules! on_stage {
    ($group:expr, $title:expr, $keys:expr, $does:expr) => {
        command($group, $title, $keys, || Box::new(OnStage($does)))
            .when(|w, _| w.stage_move($does).is_some())
    };
}

/// Every command, in the order they are shown.
#[rustfmt::skip] // One line for each.
pub const COMMANDS: &[Command] = &{
    use Group::*;
    use StageCommand as Does;
    [
        command(Tabs, "Search or Ask", &["secondary-t", LEFT_TO_PAGES], || Box::new(SearchOrAsk)).with_button()
            .when(|w, _| !w.composer_open()),
        command(Tabs, "New Tab", &[], || Box::new(NewTab)),
        // The user closes what they see. A tab in the bar has a button of its own for it.
        command(Tabs, "Close Tab", &["secondary-w"], || Box::new(CloseTab)).with_button()
            .when(|w, _| w.front().is_some()),
        command(Address, "Open Address", &["secondary-l"], || Box::new(FocusUrl)).with_button(),
        command(Edit, "Cut", &["secondary-x"], || Box::new(Cut)).when(|w, cx| w.returns_to_field(cx)),
        command(Edit, "Copy", &["secondary-c"], || Box::new(CopySelection))
            .when(|w, cx| w.returns_to_text(cx)),
        command(Edit, "Paste", &["secondary-v"], || Box::new(Paste)).when(|w, cx| w.returns_to_field(cx)),
        command(Edit, "Select All", &["secondary-a"], || Box::new(SelectAll))
            .when(|w, cx| w.returns_to_text(cx)),
        // The buttons over a selection do these too, where there is a place for them.
        command(Selection, "Ask About the Selection…", &[], || Box::new(AskSelection))
            .when(BrowserWindow::can_ask_selection),
        command(Selection, "Search for the Selection", &[], || Box::new(SearchSelection))
            .when(BrowserWindow::can_search_selection),
        command(Find, "Find", &["secondary-f"], || Box::new(super::Find)).with_button(),
        command(Load, "Reload", &["secondary-r"], || Box::new(Reload)).with_button()
            .when(BrowserWindow::can_reload),
        command(Load, "Stop", &["secondary-."], || Box::new(Stop)).with_button()
            .when(BrowserWindow::is_loading),
        command(About, "Page Engine", &[], || Box::new(ToggleEngineInfo)).with_button(),
        command(About, "Developer Tools", &["secondary-alt-i"], || Box::new(ToggleDevtools)).with_button(),
        command(Answers, super::comparison::TITLE, &[], || Box::new(CompareAnswers)).with_button()
            .when(BrowserWindow::can_compare),
        command(Browser, "Keyboard Shortcuts", &["secondary-?"], || Box::new(ToggleShortcuts)),
        command(Browser, "Invert Light and Dark", &[], || Box::new(InvertLook)),
        command(History, "Back", &["secondary-[", "alt-left"], || Box::new(Back)).with_button()
            .when(|w, _| w.active().history().can_go_back()),
        command(History, "Forward", &["secondary-]", "alt-right"], || Box::new(Forward)).with_button()
            .when(|w, _| w.active().history().can_go_forward()),
        on_stage!(Squares, "Next Square", &[], Does::NextSquare),
        on_stage!(Squares, "Dock Square or Bring Back", &["secondary-d"], Does::DockOrPull),
        on_stage!(Squares, "This Square Alone", &[], Does::Alone),
        on_stage!(Squares, "Spread", &[], Does::Spread),
        on_stage!(Squares, "Balanced Grid", &[], Does::Balance),
        on_stage!(Place, "Move Square Left", &[], Does::Carry(SplitSide::Left)),
        on_stage!(Place, "Move Square Right", &[], Does::Carry(SplitSide::Right)),
        on_stage!(Place, "Move Square Up", &[], Does::Carry(SplitSide::Top)),
        on_stage!(Place, "Move Square Down", &[], Does::Carry(SplitSide::Bottom)),
        on_stage!(Size, "Wider", &[], Does::Wider),
        on_stage!(Size, "Narrower", &[], Does::Narrower),
        on_stage!(Size, "Taller", &[], Does::Taller),
        on_stage!(Size, "Shorter", &[], Does::Shorter),
        on_stage!(Lock, "Lock Square", &[], Does::Lock),
        on_stage!(Lock, "Unlock Square", &[], Does::Unlock),
        on_stage!(Narrow, "One Square", &[], Does::OneSquare),
        on_stage!(Narrow, "Two Squares", &[], Does::TwoSquares),
        on_stage!(Desks, "Desk 1", &["secondary-1"], Does::ShowDesk(0)),
        on_stage!(Desks, "Desk 2", &["secondary-2"], Does::ShowDesk(1)),
        on_stage!(Desks, "Desk 3", &["secondary-3"], Does::ShowDesk(2)),
        on_stage!(Desks, "Desk 4", &["secondary-4"], Does::ShowDesk(3)),
        on_stage!(Desks, "Desk 5", &["secondary-5"], Does::ShowDesk(4)),
        on_stage!(Desks, "Desk 6", &["secondary-6"], Does::ShowDesk(5)),
        on_stage!(Desks, "Desk 7", &["secondary-7"], Does::ShowDesk(6)),
        on_stage!(Desks, "Desk 8", &["secondary-8"], Does::ShowDesk(7)),
        on_stage!(Desks, "Desk 9", &["secondary-9"], Does::ShowDesk(8)),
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

fn go_to(side: SplitSide) -> Box<dyn Action> {
    Box::new(OnStage(StageCommand::GoTo(side)))
}

/// The keys that are no commands, in the order they are shown.
#[rustfmt::skip] // One line for each.
pub const PLAIN_KEYS: &[PlainKey] = &[
    plain("secondary-alt-left", "Go to the square on the left", || go_to(SplitSide::Left)),
    plain("secondary-alt-right", "Go to the square on the right", || go_to(SplitSide::Right)),
    plain("secondary-alt-up", "Go to the square above", || go_to(SplitSide::Top)),
    plain("secondary-alt-down", "Go to the square below", || go_to(SplitSide::Bottom)),
    plain("escape", "Close what is open", || Box::new(Dismiss)),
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

/// Whether the user pressed `keys`.
fn is_pressed(keys: &str, pressed: &Keystroke, cx: &App) -> bool {
    keystroke(keys, cx).is_some_and(|k| k.key == pressed.key && k.modifiers == pressed.modifiers)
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
    rweb_flow::gpui::init(cx);
    let context = KeyBindingContextPredicate::parse(KEY_CONTEXT)
        .ok()
        .map(Rc::new);
    let bindings: Vec<KeyBinding> = rweb_view::vocab::RESERVED_KEYS
        .iter()
        .filter_map(|(keys, _)| {
            let action = shortcut(keys)?;
            // Quitting is the application's, whatever window is open.
            let context = context.clone().filter(|_| *keys != QUIT);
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
        if Command::of(action).is_some_and(|c| (c.offered)(self, cx)) {
            self.leave_overlay(window, cx);
            act(self, window, cx);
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
        if let Some(mv) = self.stage_move(command) {
            self.leave_overlay(window, cx);
            let _ = self.apply_stage(mv, cx);
        }
    }

    /// The move of the stage that `command` is now, if anything would come of it.
    fn stage_move(&self, command: StageCommand) -> Option<StageMove> {
        let desks = self.tabs.desks();
        command.to_move(desks, &desks.layout(self.stage, false).rects)
    }

    /// The edit command of `action` came to the browser: whether that was because an overlay is open. If
    /// it can be done it closes that, as every command does, and its key is sent again: a text field
    /// does these by actions of its own.
    pub(super) fn edit_behind_overlay(
        &mut self,
        action: &dyn Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match self.overlay {
            None => return false,
            // The composer has a field of its own, which does these. What that has no use for, as a copy of
            // nothing, is for no page behind it.
            Some(Overlay::Composer) => return true,
            Some(_) => {}
        }
        self.command(action, window, cx, |_, window, cx| {
            let keys = Command::of(action).and_then(|c| c.keys.first());
            if let Some(key) = keys.and_then(|keys| keystroke(keys, cx)) {
                window.defer(cx, move |window, cx| {
                    window.dispatch_keystroke(key, cx);
                });
            }
        });
        true
    }

    /// Closes the overlay that is open and gives the focus back there and then, for what comes next to
    /// find it where it is without one.
    fn leave_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_none() {
            return;
        }
        self.set_overlay(None, cx);
        match self.front() {
            Some(id) => self.give_focus(id, window, cx),
            None => {
                self.refocus = false;
                self.take_focus(&self.focus.clone(), window, cx);
            }
        }
    }

    /// Opens the composer, as a command.
    pub(super) fn search_or_ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.command(&SearchOrAsk, window, cx, |this, _, cx| {
            this.open_composer(cx)
        });
    }

    /// Whether the page of the active square is on its way.
    fn is_loading(&self, _: &App) -> bool {
        let tab = self.front().and_then(|id| self.tabs.tab(id));
        tab.is_some_and(BrowserTab::is_busy)
    }

    /// Whether the page of the active tab can be loaded again, or its service asked again by that.
    fn can_reload(&self, _: &App) -> bool {
        let tab = self.active();
        match tab.conversation() {
            Some(_) => self.tabs.can_reload(self.active_id()),
            None => tab.address().is_some(),
        }
    }

    /// Whether what gets the focus in the active square when it comes back is a text field.
    fn returns_to_field(&self, cx: &App) -> bool {
        let is_question = |ui: &TabUi, to: &FocusHandle| {
            let question = ui.question.as_ref();
            question.is_some_and(|question| question.field.focus_handle(cx) == *to)
        };
        self.returns_to(cx, |ui, to| {
            ui.url.focus_handle(cx) == *to || ui.inputs.has(to, cx) || is_question(ui, to)
        })
    }

    /// Whether it is one, or a document: something that text can be copied from.
    fn returns_to_text(&self, cx: &App) -> bool {
        let to_document = |ui: &TabUi, to: &FocusHandle| ui.document.focus_handle(cx) == *to;
        self.returns_to_field(cx) || self.returns_to(cx, to_document)
    }

    fn returns_to(&self, cx: &App, is: impl Fn(&TabUi, &FocusHandle) -> bool) -> bool {
        let id = self.front();
        let to = id.and_then(|id| Some((self.ui.get(&id)?, self.place_of_focus(id, cx)?)));
        to.is_some_and(|(ui, to)| is(ui, &to))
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
        self.tip_sent_away(cx);
        self.note_told_links();
        if menu_has_focus(&event.context_stack) {
            return false;
        }
        let k = &event.keystroke;
        let escapes = k.key == "escape" && !k.modifiers.modified();
        self.key_of_web_view(k, window, cx)
            // While something is dragged there are its own way out and the commands, and nothing is typed.
            || (self.drag.is_moving() && !escapes && !k.modifiers.secondary(cx))
            || self.key_to_square(k, window, cx)
            || (escapes && self.close_first(window, cx))
            || self.key_in_overlay(k, window, cx)
            || self.overlay_key(k, window, cx)
    }

    /// Key `k` was pressed: whether it is one that goes to the square on a side of the active one. It is
    /// taken here, also where there is no square on that side, for a text field binds two of them on some
    /// platforms.
    fn key_to_square(
        &mut self,
        k: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(key) = PLAIN_KEYS.iter().find(|key| is_pressed(key.keys, k, cx)) else {
            return false;
        };
        let action = (key.action)();
        let Some(OnStage(command)) = action.as_any().downcast_ref() else {
            return false;
        };
        self.on_stage(*command, window, cx);
        true
    }

    /// What is open now, each thing asked of where it is kept.
    fn open_now(&mut self, window: &Window, cx: &App) -> Open {
        let id = self.active_id();
        Open {
            drag: self.drag.is_moving(),
            page: self.has_keys(id, window, cx) && self.page_with_open(id).is_some(),
            overlay: self.overlay,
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
            Some(Layer::Drag) => {
                if let Some(back) = self.drag.cancel() {
                    let _ = self.apply_stage(back, cx);
                }
            }
            Some(Layer::Overlay(Overlay::Composer)) => self.drop_composer(cx),
            Some(Layer::Overlay(_)) => self.set_overlay(None, cx),
            Some(Layer::Find) => self.close_find(cx),
            Some(Layer::Comparison) => self.compare_answers(cx),
            Some(Layer::Address) => {
                self.tabs.active_mut().type_event(TypingEvent::Escape);
                self.leave_address(self.active_id(), window, cx);
            }
        }
        cx.notify();
        true
    }

    /// Key `k` was pressed while an overlay may be open: whether it scrolled the lines of a menu or of the
    /// sheet, or moved the focus in the overlay, as Up and Down do from one of its stops of Tab to
    /// another. Left and Right do that between the buttons of the composer, which are beside each other.
    /// What they do in its field is its own ([`BrowserWindow::key_in_composer`]). Tab itself is left to the
    /// root of the window, which keeps it in the overlay ([`BrowserWindow::render_overlay`]).
    fn key_in_overlay(
        &mut self,
        k: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let has_lines = matches!(self.overlay, Some(Overlay::Menu | Overlay::Shortcuts));
        if has_lines && !k.modifiers.modified() && self.rows.scroll(&k.key) {
            window.refresh();
            return true;
        }
        let step: fn(&mut Window, &mut App) = match k.key.as_str() {
            "up" => Window::focus_prev,
            "down" => Window::focus_next,
            "left" if self.composer_open() => Window::focus_prev,
            "right" if self.composer_open() => Window::focus_next,
            _ => return false,
        };
        if self.overlay.is_none() || k.modifiers.modified() {
            return false;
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
    // counts as what had the focus in the page: that is what gets it back.

    /// What has the focus while nothing else does.
    fn free_focus(&self) -> FocusHandle {
        let several = self.tabs.desks().on_screen().len() > 1;
        let square = self.front().filter(|_| several);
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
            }
        }
        if self.is_in_menu(window) {
            return;
        }
        if self.overlay.is_some() {
            self.focus_overlay(window, cx);
            self.refocus = false;
            return;
        }
        if has_focus(&self.find_input, window, cx) {
            // No move of the stage takes the focus from who types there. Once find is closed the
            // active square has it.
            self.refocus = !self.find_is_open();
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
        if self.refocus && self.front().is_none() {
            self.take_focus(&self.focus.clone(), window, cx);
            self.refocus = false;
        }
        if !self.refocus {
            self.bring_focus_back(window, cx);
        }
    }

    /// Brings the focus back to the window when what had it is not drawn any more: its square went,
    /// or its page changed. The frame that leaves it out is the one being made, so this is done
    /// again after it.
    pub(super) fn bring_focus_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            self.focus_overlay(window, cx);
        } else if self.focus.is_focused(window) || self.focus_is_nowhere(window, cx) {
            self.take_focus(&self.free_focus(), window, cx);
        }
    }

    /// Has the overlay that is open have the focus, in its field if it has one. What of it has the focus
    /// keeps it, as does a menu of the component library. That takes it before it is drawn: where
    /// something else is that was given the focus since the last frame, the next one tells. Before the
    /// first frame only the window itself was.
    fn focus_overlay(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.composer_open() && self.composer.is_none() {
            // Its field is made with its first frame. What had the focus as a whole would keep it from that.
            return;
        }
        let focused = window.focused(cx);
        let is_other = self.seen.is_some() && focused.is_some() && focused != self.seen;
        let is_new = is_other && window.context_stack().is_empty();
        if is_new || self.is_in_menu(window) || self.overlay_focus.contains_focused(window, cx) {
            return;
        }
        let to = self.overlay_field(cx);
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
            // leaves it out gives the focus to the active square. What was typed for find goes into no
            // page when a page takes the row's room.
            return self.find_is_open() && !self.find_has_row(window);
        }
        // All that is in the window is in its key context, and what the last frame did not draw in
        // none. What was given the focus since is drawn by the next one.
        self.seen.as_ref() == Some(&focused) && window.context_stack().is_empty()
    }

    /// Whether a menu of the component library has the focus. A window that has drawn nothing has no
    /// contexts to ask for.
    fn is_in_menu(&self, window: &Window) -> bool {
        self.seen.is_some() && menu_has_focus(&window.context_stack())
    }

    /// The square on screen with the focus in its page area, its address field or the field of its next
    /// question.
    fn square_with_focus(&self, window: &Window, cx: &App) -> Option<TabKey> {
        let mut on_screen = self.tabs.desks().on_screen().into_iter();
        on_screen.find(|id| {
            self.ui.get(id).is_some_and(|ui| {
                ui.focused(window, cx).is_some()
                    || has_focus(&ui.url, window, cx)
                    || ui.question_focused(window, cx).is_some()
            })
        })
    }

    /// Gives the focus to the square of tab `id` if a move of the stage asked for that and it is the
    /// active one.
    pub(super) fn focus_asked(&mut self, id: TabKey, window: &mut Window, cx: &mut Context<Self>) {
        if self.refocus && id == self.active_id() && !self.is_in_menu(window) {
            self.give_focus(id, window, cx);
        }
    }

    /// Gives the focus to square `id`, the active one: to the field of its address while the user
    /// types in it, and in an empty tab, else to what had it there last, else to the field of the next question of a
    /// conversation, else to its document, else to what stands for the square.
    pub(super) fn give_focus(&mut self, id: TabKey, window: &mut Window, cx: &mut Context<Self>) {
        self.refocus = false;
        self.open_empty_address(id);
        self.fill_address(id, window, cx);
        let Some(to) = self.place_of_focus(id, cx) else {
            return;
        };
        self.take_focus(&to, window, cx);
        if let Some(ui) = self.ui.get_mut(&id) {
            ui.focus_returned(window, cx);
        }
    }

    /// What gets the focus in square `id` ([`BrowserWindow::give_focus`]).
    fn place_of_focus(&self, id: TabKey, cx: &App) -> Option<FocusHandle> {
        let (tab, ui) = (self.tabs.tab(id)?, self.ui.get(&id)?);
        let question = ui.question.as_ref().map(|q| q.field.focus_handle(cx));
        let had = ui.had_focus.as_ref().filter(|had| ui.holds(had, cx));
        Some(if tab.typing().is_text() || tab.is_blank() {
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

    /// The user asked for something that they go on typing at, in another place than where they look for
    /// something: find stays open, and does not keep the focus from it.
    pub(super) fn leave_find(&self, window: &mut Window, cx: &mut Context<Self>) {
        if has_focus(&self.find_input, window, cx) {
            self.take_focus(&self.focus.clone(), window, cx);
        }
    }

    /// Moves the focus to `to`: the one way the window itself does. A press moves it by itself.
    pub(super) fn take_focus(&self, to: &FocusHandle, window: &mut Window, cx: &mut Context<Self>) {
        if !to.is_focused(window) {
            self.end_composition(window, cx);
            window.focus(to, cx);
        }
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
        let moved = self.front().filter(|id| {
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
    pub(super) fn page_key(
        &mut self,
        event: &KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // The page has the keys while the focus is in it, or nowhere: not while it is in a field
        // or a button of the browser's.
        let id = self.active_id();
        if !self.has_keys(id, window, cx) {
            return false;
        }
        let tab = self.tabs.active_mut();
        let Some(node) = tab.shortcut(&stroke(&event.keystroke, cx)) else {
            return self.link_key(id, event, window, cx);
        };
        cx.stop_propagation();
        if event.is_held {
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
    pub(super) fn key_after_page(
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
        if !event.is_held {
            self.page_link_clicked(id, node, &href, true, cx);
        }
        true
    }

    /// Whether the page of tab `id` has the keys: its square is the active one and on screen, the
    /// focus is in the page, or nowhere, and no overlay of the browser's is open.
    fn has_keys(&self, id: TabKey, window: &Window, cx: &App) -> bool {
        let ui = self.ui.get(&id);
        let on_page = || ui.is_some_and(|ui| ui.focused(window, cx).is_some());
        self.front() == Some(id)
            && self.overlay.is_none()
            && (self.focus_is_free(window) || on_page())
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
    /// they were followed: not while the page does not have the keys.
    pub(super) fn follow_focus(
        &mut self,
        id: TabKey,
        frame: &PageFrame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (tree, controls) = (frame.tree(), frame.controls());
        let has_keys = self.has_keys(id, window, cx);
        let Some(ui) = self.ui.get_mut(&id) else {
            return false;
        };
        let moves = controls.focus_moves();
        let follow = std::mem::take(&mut ui.follow.asked) || ui.follow.moves != moves;
        ui.follow.moves = moves;
        let node = ui.inputs.focused(window, cx);
        let node = node.or_else(|| ui.focus.node(window, cx));
        let outside = node.is_some_and(|node| controls.is_inert(tree, node));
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
        if id != self.active_id() || self.overlay.is_some() {
            // What its page wants the focus for waits until the square is the active one, and until
            // the browser's overlay is closed.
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
    /// square it is.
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
        // Its only square is dragged about.
        view.update(cx, |w, _| {
            let layout = Default::default();
            let ground = Ground {
                window: TileRect::new(0., 0., 800., 600.),
                bar: TileRect::new(0., 0., 800., 40.),
                stage: TileRect::new(0., 40., 800., 560.),
                layout: &layout,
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
        for keys in ["a", "enter", "tab", "alt-left", "shift-escape"] {
            press(cx, keys);
            assert!(drags(cx), "{keys}");
            assert_eq!(typed(cx), "", "{keys}");
        }
        press(cx, "secondary-alt-i");
        assert!(view.update(cx, |w, _| w.devtools.is_open()));
        assert!(drags(cx));
        // The composer opens over it by the key that is the browser's own, and goes after it.
        let asks = |cx: &mut TestAppContext| view.update(cx, |w, _| w.composer_open());
        press(cx, "secondary-k");
        assert!(!asks(cx));
        press(cx, "secondary-t");
        assert!(asks(cx) && drags(cx));
        press(cx, "escape");
        assert!(asks(cx) && !drags(cx));
        press(cx, "escape");
        assert!(!asks(cx));
        press(cx, "a");
        assert_eq!(typed(cx), "a");
    }
}
