//! The browser's keys: its actions, what binds them and the application's menus; and what a key, or a
//! press of the pointer, does in the interactive page in front.

use std::rc::Rc;

use gpui_kit::{
    App, Context, KeyBinding, KeyBindingContextPredicate, KeyDownEvent, Keystroke, Menu, MenuItem,
    OsAction, Window, actions,
};
use rweb_flow::gpui::{
    ScrollLineDown, ScrollLineUp, ScrollPageDown, ScrollPageUp, ScrollToBottom, ScrollToTop,
};
use rweb_view::behaviour;
use rweb_view::overlay::{OverlayKey, OverlayKind};

use super::{BrowserWindow, TabUi, page};
use crate::page::PageFrame;
use crate::scroll::Key;
use crate::tab::{PageOutput, PageView};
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
        /// Closes find, or leaves the URL bar.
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
/// view included). Its titles are what [`NativeWebViews::edit`] names.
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
pub(super) fn edit_command(keystroke: &Keystroke, cx: &App) -> Option<&'static str> {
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

impl BrowserWindow {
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
        let id = self.active_id();
        let moved = self.ui.get(&id).is_some_and(|ui| {
            let Some(page) = &ui.scrolls else {
                return false;
            };
            let here = self.focus.is_focused(window) || ui.page_focus.contains_focused(window, cx);
            let pressed = space && ui.focus.takes_space(window, cx);
            here && !pressed && ui.inputs.focused(window, cx).is_none() && page.key(key)
        });
        if moved {
            self.page_scrolled(id, cx);
        } else {
            cx.propagate();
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
        // or a button of the browser's, or what the browser shows lies over the page.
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

    /// Whether the page of tab `id` has the keys: the tab is the active one, the focus is in the
    /// page, or nowhere, and nothing the browser shows lies over it.
    fn has_keys(&self, id: TabKey, window: &Window, cx: &App) -> bool {
        let Some(ui) = self.ui.get(&id).filter(|_| id == self.active_id()) else {
            return false;
        };
        let on_page = ui.page_focus.contains_focused(window, cx) || self.focus.is_focused(window);
        on_page && self.engine_info.is_none()
    }

    // --- Dialogs, popovers and menus of the page ---------------------------------------------

    /// The page of tab `id`, when it is interactive and has a dialog, popover or menu open.
    fn page_with_open(&mut self, id: TabKey) -> Option<PageFrame> {
        // Nothing is open in what is not drawn as one.
        self.ui.get(&id)?.scrolls.as_ref()?;
        match self.tabs.tab_mut(id)?.render() {
            PageView::Page {
                output: PageOutput::Element(frame),
                ..
            } if frame.controls().open_overlays().next().is_some() => Some(frame),
            _ => None,
        }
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
        let (tree, controls) = (frame.tree(), frame.controls());
        let has_keys = self.has_keys(id, window, cx);
        let Some(ui) = self.ui.get_mut(&id) else {
            return;
        };
        let moves = controls.focus_moves();
        let follow = std::mem::take(&mut ui.follow.asked) || ui.follow.moves != moves;
        ui.follow.moves = moves;
        let node = ui.inputs.focused(window, cx);
        let node = node.or_else(|| ui.focus.node(window, cx));
        let outside = node.is_some_and(|node| controls.is_inert(tree, node));
        if has_keys && (follow || outside) {
            let to = controls.focus().node();
            let to = to.filter(|to| controls.can_focus(tree, *to));
            if let Some(to) = to.or(controls.modal(tree)) {
                self.focus_node(id, to, window, cx);
            }
            return;
        }
        if controls.open_overlays().next().is_some()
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
