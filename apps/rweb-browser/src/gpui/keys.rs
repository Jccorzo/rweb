//! The browser's keys: its actions, what binds them and the application's menus; and what a key, or a
//! press of the pointer, does in the interactive page of the active tab. Which square has the keyboard
//! focus, and what in it.

use std::rc::Rc;

use gpui_kit::{
    App, Context, EntityInputHandler as _, FocusHandle, Focusable as _, KeyBinding,
    KeyBindingContextPredicate, KeyContext, KeyDownEvent, Keystroke, KeystrokeEvent, Menu,
    MenuItem, OsAction, Window, actions,
};
use rweb_flow::gpui::{
    ScrollLineDown, ScrollLineUp, ScrollPageDown, ScrollPageUp, ScrollToBottom, ScrollToTop,
};
use rweb_view::behaviour;
use rweb_view::overlay::{OverlayKey, OverlayKind};

use super::{BrowserWindow, Follow, TabUi, has_focus, page};
use crate::desks::StageMove;
use crate::find::FindBar;
use crate::layers::{Layer, Open, Overlay};
use crate::page::PageFrame;
use crate::scroll::Key;
use crate::tab::{PageOutput, PageView};
use crate::urlbar::TypingEvent;
use crate::web::TabKey;

actions!(
    rweb_browser,
    [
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
        /// Closes one thing that is open: an overlay of the browser's, find, or an address being typed.
        Dismiss,
        /// Cuts the selection (an HTML page's, through the menu).
        Cut,
        /// Pastes (into an HTML page, through the menu).
        Paste,
        /// Selects all (an HTML page's, through the menu).
        SelectAll,
        /// Shows or hides what the URL bar's engine badge says.
        ToggleEngineInfo,
        /// Quits the browser.
        Quit,
        /// Scrolls an interactive page down by what is in view.
        ScrollOn,
        /// Scrolls an interactive page up by what is in view.
        ScrollBack,
    ]
);

/// The application menu: every browser action, with its shortcut. The edit items are the
/// platform's own (on macOS AppKit sends them to whichever view has the keyboard focus, a web
/// view included). Its titles are what [`super::NativeWebViews::edit`] names.
pub fn menus() -> Vec<Menu> {
    vec![
        Menu::new("rweb").items([MenuItem::action("Quit rweb", Quit)]),
        Menu::new("File").items([
            MenuItem::action("New Tab", NewTab),
            MenuItem::action("Close Tab", CloseTab),
            MenuItem::separator(),
            MenuItem::action("Open Location", FocusUrl),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", CopySelection, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
            MenuItem::separator(),
            MenuItem::action("Find", Find),
        ]),
        Menu::new("View").items([
            MenuItem::action("Reload", Reload),
            MenuItem::action("Stop", Stop),
            MenuItem::separator(),
            MenuItem::action("Page Engine", ToggleEngineInfo),
            MenuItem::action("Developer Tools", ToggleDevtools),
        ]),
        Menu::new("History").items([
            MenuItem::action("Back", Back),
            MenuItem::action("Forward", Forward),
        ]),
    ]
}

/// The edit command a keystroke names (the title of its item in the Edit menu), for keys
/// that must reach a web view.
fn edit_command(keystroke: &Keystroke, cx: &App) -> Option<&'static str> {
    let m = keystroke.modifiers;
    if !m.secondary(cx) || m.alt || m.shift || (m.control && m.platform) {
        return None;
    }
    match keystroke.key.as_str() {
        "x" => Some("Cut"),
        "c" => Some("Copy"),
        "v" => Some("Paste"),
        "a" => Some("Select All"),
        _ => None,
    }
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

/// What the browser binds key `keys` to: a shortcut of its own, or scrolling a page. `None` for a
/// key it leaves to what has the focus.
pub fn shortcut(keys: &str) -> Option<Box<dyn gpui_kit::Action>> {
    Some(match keys {
        "secondary-t" => Box::new(NewTab),
        "secondary-w" => Box::new(CloseTab),
        "secondary-r" => Box::new(Reload),
        "secondary-." => Box::new(Stop),
        "secondary-[" | "alt-left" => Box::new(Back),
        "secondary-]" | "alt-right" => Box::new(Forward),
        "secondary-l" => Box::new(FocusUrl),
        "secondary-f" => Box::new(Find),
        "secondary-alt-i" => Box::new(ToggleDevtools),
        "secondary-c" => Box::new(CopySelection),
        "secondary-x" => Box::new(Cut),
        "secondary-v" => Box::new(Paste),
        "secondary-a" => Box::new(SelectAll),
        "escape" => Box::new(Dismiss),
        QUIT => Box::new(Quit),
        // An interactive page's: a document has its own, bound to the same keys.
        "up" => Box::new(ScrollLineUp),
        "down" => Box::new(ScrollLineDown),
        "pageup" => Box::new(ScrollPageUp),
        "pagedown" => Box::new(ScrollPageDown),
        "space" => Box::new(ScrollOn),
        "shift-space" => Box::new(ScrollBack),
        "home" | "secondary-up" => Box::new(ScrollToTop),
        "end" | "secondary-down" => Box::new(ScrollToBottom),
        _ => return None,
    })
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
        if menu_has_focus(&event.context_stack) {
            return false;
        }
        let k = &event.keystroke;
        self.key_of_web_view(k, window, cx)
            || (k.key == "escape" && !k.modifiers.modified() && self.close_first(window, cx))
            || self.key_in_overlay(k, window, cx)
            || self.overlay_key(k, window, cx)
    }

    /// What is open now, each thing asked of where it is kept.
    fn open_now(&mut self, window: &Window, cx: &App) -> Open {
        let id = self.active_id();
        Open {
            drag: self.drag.is_moving(),
            page: self.has_keys(id, window, cx) && self.page_with_open(id).is_some(),
            overlay: self.overlay,
            find: matches!(self.find, FindBar::Open { .. }),
            comparison: false,
            address: self.front().is_some() && self.tabs.active().typing().is_text(),
        }
    }

    /// Closes the first of what is open ([`Open::first`]): whether it did. What a page has open the page
    /// closes, by its own rules ([`BrowserWindow::overlay_key`]).
    pub(super) fn close_first(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.open_now(window, cx).first() {
            None | Some(Layer::Page | Layer::Comparison) => return false,
            Some(Layer::Drag) => {
                if let Some(back) = self.drag.cancel() {
                    let _ = self.apply_stage(back, cx);
                }
            }
            Some(Layer::Overlay(_)) => self.set_overlay(None, cx),
            Some(Layer::Find) => self.close_find(cx),
            Some(Layer::Address) => {
                self.tabs.active_mut().type_event(TypingEvent::Escape);
                self.take_focus(&self.focus.clone(), window, cx);
            }
        }
        cx.notify();
        true
    }

    /// Key `k` was pressed while an overlay may be open: whether it moved the focus in it, as Up and Down
    /// do from one of its stops of Tab to another. Tab itself is left to the root of the window, which
    /// keeps it in the overlay ([`BrowserWindow::render_overlay`]).
    fn key_in_overlay(&self, k: &Keystroke, window: &mut Window, cx: &mut App) -> bool {
        let step: fn(&mut Window, &mut App) = match k.key.as_str() {
            "up" => Window::focus_prev,
            "down" => Window::focus_next,
            _ => return false,
        };
        // The composer's are its field's.
        let has_stops = self.overlay.is_some_and(|o| o != Overlay::Composer);
        if !has_stops || k.modifiers.modified() {
            return false;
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
        self.adopt_native_focus(cx);
        let ui = self.ui.get(&self.active_id());
        let in_no_field =
            self.focus_is_free(window) || ui.is_some_and(|ui| ui.page_focus.is_focused(window));
        if !k.modifiers.secondary(cx) || in_no_field {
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
    fn focus_is_free(&self, window: &Window) -> bool {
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
    /// something else is that was given the focus since the last frame, the next one tells.
    fn focus_overlay(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = window.focused(cx);
        let is_drawn = !window.context_stack().is_empty();
        let is_new = focused.is_some() && focused != self.seen && !is_drawn;
        if is_new || self.is_in_menu(window) || self.overlay_focus.contains_focused(window, cx) {
            return;
        }
        let to = self.overlay_field(cx);
        let to = to.unwrap_or_else(|| self.overlay_focus.clone());
        self.take_focus(&to, window, cx);
    }

    /// Whether the focus is in nothing that is drawn. The address field is drawn only while the user
    /// types in it, and the find field only while find is open.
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
            return !matches!(self.find, FindBar::Open { .. })
                || !self.tabs.desks().is_on_screen(self.active_id());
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
    /// types in it, else to what had it there last, else to the field of the next question of a
    /// conversation, else to its document, else to what stands for the square.
    pub(super) fn give_focus(&mut self, id: TabKey, window: &mut Window, cx: &mut Context<Self>) {
        self.refocus = false;
        let (Some(tab), Some(ui)) = (self.tabs.tab(id), self.ui.get(&id)) else {
            return;
        };
        let question = ui.question.as_ref().map(|q| q.field.focus_handle(cx));
        let had = ui.had_focus.as_ref().filter(|had| ui.holds(had, cx));
        let to = if tab.typing().is_text() {
            ui.url.focus_handle(cx)
        } else if let Some(had) = had {
            had.clone()
        } else if let Some(question) = question {
            question
        } else if ui.shows_document() {
            ui.document.focus_handle(cx)
        } else {
            self.free_focus()
        };
        self.take_focus(&to, window, cx);
        if let Some(ui) = self.ui.get(&id) {
            ui.focus_returned(window, cx);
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
        let questions = self.ui.values().filter_map(|ui| ui.question.as_ref());
        fields.extend(questions.map(|q| q.field.clone()));
        fields.push(self.find_input.clone());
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
    /// once.
    pub(super) fn page_key(
        &mut self,
        event: &KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        // The page has the keys while the focus is in it, or nowhere: not while it is in a field
        // or a button of the browser's.
        let id = self.active_id();
        if !self.has_keys(id, window, cx) {
            return;
        }
        let tab = self.tabs.active_mut();
        let Some(node) = tab.shortcut(&stroke(&event.keystroke, cx)) else {
            return;
        };
        cx.stop_propagation();
        if event.is_held {
            return;
        }
        match tab.link_at(node) {
            Some(href) => self.follow_page_link(id, node, &href, cx),
            None => self.click_page(id, node, cx),
        }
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
        if self.page_with_open(id).is_some() {
            self.act_page(id, rweb_view::Action::Activate(node), cx);
        }
        self.follow_link(id, href, cx);
    }
}
