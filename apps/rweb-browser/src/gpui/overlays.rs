//! The browser's own overlays: what it draws over all of the window, until it is closed. There is at
//! most one ([`Overlay`]), and while it is open it has the keyboard, whatever the pages do meanwhile.
//!
//! [`BrowserWindow::set_overlay`] is the one way one opens, gives way to another and closes, and
//! [`BrowserWindow::render_overlay`] draws it: a function for each says what is in it.
//!
//! The browser's menu and the sheet of its shortcuts are made of the same lines, from the one list of
//! commands ([`COMMANDS`]). The row of a command is a button that dispatches its action, and all else is
//! the action's ([`BrowserWindow::command`]).

use std::collections::HashMap;
use std::iter::once;

use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::kbd::Kbd;
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, App, Context, FocusHandle, Focusable as _, FontWeight, ScrollHandle,
    SharedString, TestSupportExt as _, Window, anchored, div, point, px,
};
use rweb_runtime::caps::PromptId;

use super::BrowserWindow;
use super::keys::{COMMANDS, Command, PLAIN_KEYS, PlainKey, keystroke};
use super::stage::window_rect;
use super::theme::{BAR_PX, HEADER_PX, of_chrome};
use crate::desks::DockEdge;
use crate::find::FindBar;
use crate::layers::Overlay;
use crate::scroll::Key;
use crate::tab::Slot;
use crate::web::TabKey;

/// How far an overlay is from the left edge and the header of its square, and from an edge of the window that it would
/// go over, in pixels.
const MARGIN_PX: f32 = 8.0;

/// How wide what an overlay says in words is at most, in pixels.
const MOST_PX: f32 = 520.0;

/// How wide it may be where its square is at the right edge of the window, in pixels: it begins before
/// its square then, rather than be narrower.
const LEAST_PX: f32 = 240.0;

/// How high the row of a command is, or that of a key, in pixels. Each kind of line has one height, so
/// where a row is follows from what is above it.
const LINE_PX: f32 = 24.0;

/// How high the title of a section of the sheet is, in pixels, with what keeps it from the one above.
const TITLE_PX: f32 = 30.0;

/// How much room the line between two groups of the menu takes, in pixels.
const RULE_PX: f32 = 9.0;

/// How wide a column of the menu or of the sheet is where there is room for it, in pixels.
const COLUMN_PX: f32 = 300.0;

/// How far the columns of the sheet are from each other, in pixels.
const GAP_PX: f32 = 20.0;

/// How far the lines are from the edge of what holds them, in pixels, with its border.
const INSET_PX: f32 = 10.0;

/// The most columns the sheet has.
const MOST_COLUMNS: usize = 3;

/// What had the keyboard when the first overlay opened, and has it again once none is open, where that is
/// nothing a page shows and no address: of those the square knows by itself ([`BrowserWindow::give_focus`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Held {
    /// The field of find.
    Find,
    /// One of the answers to what a page asks for.
    Answer {
        /// The tab of the page.
        tab: TabKey,
        /// What it asks for. Another question in its place was not read yet.
        prompt: PromptId,
        /// Which answer.
        button: usize,
    },
    /// The web view of a tab.
    Web {
        /// The tab.
        tab: TabKey,
        /// The item of the Edit menu it is sent once it has the keyboard.
        edit: Option<&'static str>,
    },
}

/// A line of the menu or of the sheet.
#[derive(Clone, Copy)]
enum Line {
    /// What the lines below it are about.
    Title(&'static str),
    /// The end of a group.
    Rule,
    /// The row of a command.
    Command(&'static Command),
    /// Keys that all do the same, which is no command.
    Keys(&'static [PlainKey]),
}

impl Line {
    fn height(self) -> f32 {
        match self {
            Self::Title(_) => TITLE_PX,
            Self::Rule => RULE_PX,
            Self::Command(_) | Self::Keys(_) => LINE_PX,
        }
    }
}

fn height(lines: &[Line]) -> f32 {
    lines.iter().map(|line| line.height()).sum()
}

/// Puts `sections` into at most `most` columns about as high as each other, in order and each of them
/// whole.
fn columns(sections: Vec<Vec<Line>>, most: usize) -> Vec<Vec<Line>> {
    let even = sections.iter().map(|s| height(s)).sum::<f32>() / most as f32;
    let mut columns = vec![Vec::new()];
    for section in sections {
        let here = columns.last().map_or(0.0, |lines| height(lines));
        // It goes where the middle of it is.
        if here + height(&section) / 2.0 > even && columns.len() < most {
            columns.push(Vec::new());
        }
        if let Some(column) = columns.last_mut() {
            column.extend(section);
        }
    }
    columns
}

/// The rows of the menu or of the sheet that is open: which of them has the focus, and how far they
/// are scrolled.
#[derive(Default)]
pub(super) struct Rows {
    scroll: ScrollHandle,
    /// What has the focus while the row of a command does, by its title.
    focus: HashMap<&'static str, FocusHandle>,
    /// The row that had it in the last frame.
    at: Option<&'static str>,
}

impl Rows {
    /// Scrolls the row that the focus came to since the last frame into sight, as little as that
    /// takes. Only a key brings it to one.
    fn follow_focus(&mut self, columns: &[Vec<Line>], window: &Window) {
        let mut rows = self.focus.iter();
        let at = rows.find(|(_, row)| row.is_focused(window));
        let at = at.map(|(title, _)| *title);
        if at == self.at {
            return;
        }
        self.at = at;
        let above = columns.iter().find_map(|lines| {
            let is = |line: &Line| matches!(line, Line::Command(c) if Some(c.title) == at);
            Some(height(&lines[..lines.iter().position(is)?]))
        });
        if let Some(above) = above {
            let room = f32::from(self.scroll.bounds().size.height);
            let down = -f32::from(self.scroll.offset().y);
            let least = above + LINE_PX + 2.0 * INSET_PX - room;
            let down = down.max(least).min(above);
            self.scroll.set_offset(point(px(0.), px(-down)));
        }
    }

    /// Scrolls the lines as `key` scrolls a page. Not all of them can have the focus.
    pub(super) fn scroll(&self, key: Key) {
        let page = self.scroll.bounds().size.height - px(2.0 * LINE_PX);
        let (at, end) = (self.scroll.offset().y, -self.scroll.max_offset().y);
        let to = match key {
            Key::LineUp => at + px(LINE_PX),
            Key::LineDown => at - px(LINE_PX),
            Key::PageUp => at + page,
            Key::PageDown => at - page,
            Key::Start => px(0.),
            Key::End => end,
        };
        self.scroll
            .set_offset(point(px(0.), to.max(end).min(px(0.))));
    }

    /// Whether one of them has the focus.
    pub(super) fn have_focus(&self, window: &Window) -> bool {
        self.focus.values().any(|row| row.is_focused(window))
    }
}

/// The id of a row that says `title`: `command-new-tab`, `key-go-to-the-square-above`.
fn line_id(kind: &str, title: &str) -> SharedString {
    format!("{kind}-{}", title.to_lowercase().replace(' ', "-")).into()
}

/// How the platform writes `keys`, each of which does.
fn written<'a>(keys: impl IntoIterator<Item = &'a str>, cx: &App) -> String {
    let keys = keys.into_iter().filter_map(|keys| keystroke(keys, cx));
    let keys: Vec<String> = keys.map(|key| Kbd::format(&key)).collect();
    keys.join(" or ")
}

impl BrowserWindow {
    /// Opens `overlay` in place of what is open, or closes it if that is what is.
    pub(super) fn toggle_overlay(&mut self, overlay: Overlay, cx: &mut Context<Self>) {
        let open = (self.overlay != Some(overlay)).then_some(overlay);
        self.set_overlay(open, cx);
    }

    /// Opens overlay `open` in place of what is open, or closes that. It needs no window: the next
    /// frame gives the overlay the focus, or gives it back to the active square
    /// ([`BrowserWindow::settle_focus`]).
    pub(super) fn set_overlay(&mut self, open: Option<Overlay>, cx: &mut Context<Self>) {
        if self.overlay != open {
            if self.overlay.is_none() {
                self.held = self.held.or_else(|| self.holds_keyboard(cx));
            }
            self.overlay = open;
            self.rows = Rows::default();
            self.sync_overlays();
            if open.is_some() {
                // What had the focus in the one before is in none any more.
                self.overlay_focus = cx.focus_handle();
                self.release_native_focus();
                self.tip_sent_away(cx);
                self.give_up_drag(cx);
            } else {
                self.refocus = true;
            }
        }
        cx.notify();
    }

    /// What has the keyboard now of what [`Held`] names. The press on the button that opens an overlay
    /// took it from a web view.
    fn holds_keyboard(&mut self, cx: &App) -> Option<Held> {
        let tab = self.front()?;
        let web = self.pointer.web.take();
        if self.native_focus().or(web) == Some(tab) {
            return Some(Held::Web { tab, edit: None });
        }
        let seen = self.seen.as_ref()?;
        if *seen == self.find_input.focus_handle(cx) {
            return Some(Held::Find);
        }
        let button = self
            .ui
            .get(&tab)?
            .prompt_focus
            .iter()
            .position(|f| f == seen)?;
        let prompt = self.tabs.tab(tab)?.prompt()?.id;
        Some(Held::Answer {
            tab,
            prompt,
            button,
        })
    }

    /// What gets the focus in the active square `id` for what an overlay took it from, while that is there.
    pub(super) fn held_in(&self, id: TabKey, cx: &App) -> Option<FocusHandle> {
        match self.held? {
            Held::Find if matches!(self.find, FindBar::Open { .. }) => {
                Some(self.find_input.focus_handle(cx))
            }
            Held::Answer {
                tab,
                prompt,
                button,
            } if tab == id => {
                let asks = self.tabs.tab(id)?.prompt().is_some_and(|p| p.id == prompt);
                let answers = &self.ui.get(&id)?.prompt_focus;
                asks.then(|| answers[button].clone())
            }
            // The window has no part in what that does with it.
            Held::Web { tab, .. } if tab == id => Some(self.free_focus()),
            _ => None,
        }
    }

    /// Whether the active square is an HTML page that an overlay took the keyboard from.
    pub(super) fn returns_to_web(&self) -> bool {
        let front = self.front();
        matches!(self.held, Some(Held::Web { tab, .. }) if Some(tab) == front)
    }

    /// The focus is where it is to be: nothing that waited for it, or had it before an overlay, gets it
    /// after this.
    pub(super) fn focus_is_placed(&mut self) {
        self.refocus = false;
        self.held = None;
    }

    /// Once no overlay is open and the web views show, the one that had the keyboard has it again, and what
    /// was chosen for it from the overlay is sent to it. Whatever else had it was given it before
    /// ([`BrowserWindow::held_in`]).
    pub(super) fn web_view_has_it_again(&mut self, cx: &mut Context<Self>) {
        if self.overlay.is_some() {
            return;
        }
        let is_there = self.returns_to_web();
        let Some(Held::Web { tab, edit }) = self.held.take().filter(|_| is_there) else {
            return;
        };
        let Some(Slot::Web(page)) = self.tabs.tab(tab).map(|tab| tab.slot()) else {
            return;
        };
        let focused = self.tabs.web().with_surface(page.surface, |s| s.focus());
        if let (Some(Ok(())), Some(edit), Some(native)) = (focused, edit, self.native.clone()) {
            // The platform sends it through the application's menu, which comes back to the window.
            cx.spawn(async move |_, _| {
                native.edit(edit);
            })
            .detach();
        }
    }

    /// The field of the open overlay, which has the focus first. One without has it as a whole.
    pub(super) fn overlay_field(&self, _: &App) -> Option<FocusHandle> {
        match self.overlay? {
            Overlay::Engine(_) | Overlay::Menu | Overlay::Shortcuts | Overlay::Composer => None,
        }
    }

    /// The open overlay: what is in it, and a backdrop over all of the window that keeps the pointer from
    /// what is behind and closes the overlay when it is clicked. The focus stays in it.
    pub(super) fn render_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let panel = match self.overlay? {
            Overlay::Engine(tab) => self.render_engine_info(tab, window, cx),
            Overlay::Menu => Some(self.render_menu(window, cx)),
            Overlay::Shortcuts => Some(self.render_shortcuts(window, cx)),
            // Nothing opens it.
            Overlay::Composer => None,
        };
        let held = div()
            .size_full()
            .children(panel)
            .focus_trap("overlay-focus", &self.overlay_focus);
        let backdrop = div()
            .id("overlay")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_click(cx.listener(|this, _, _, cx| this.set_overlay(None, cx)))
            .child(held);
        Some(backdrop.into_any_element())
    }

    /// `panel` below the header of the square of tab `id`, or as near to that as it can be: it stays
    /// inside the window, however small that is.
    pub(super) fn below_header(
        &self,
        id: TabKey,
        panel: impl IntoElement + Styled,
        window: &Window,
    ) -> Option<AnyElement> {
        let square = self.square_rect(id, window)?;
        let all = window_rect(window);
        let inside = |room: f32| (room - 2.0 * MARGIN_PX).max(0.0);
        let right_of_it = inside(all.x + all.w - square.x).clamp(LEAST_PX, MOST_PX);
        let panel = panel
            .max_w(px(right_of_it.min(inside(all.w))))
            .max_h(px(inside(all.h)));
        Some(
            anchored()
                .position(point(
                    px(square.x + MARGIN_PX),
                    px(square.y + HEADER_PX + MARGIN_PX),
                ))
                .snap_to_window_with_margin(px(MARGIN_PX))
                .child(panel)
                .into_any_element(),
        )
    }

    // --- The menu and the sheet of shortcuts -----------------------------------------------------

    /// The browser's menu: the commands that can be done now and have no button on screen.
    fn render_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut shown: Vec<&'static Command> = COMMANDS.iter().collect();
        shown.retain(|c| !c.button && (c.offered)(self, window, cx));
        let mut lines = Vec::new();
        for group in shown.chunk_by(|a, b| a.group == b.group) {
            if !lines.is_empty() {
                lines.push(Line::Rule);
            }
            lines.extend(group.iter().map(|c| Line::Command(c)));
        }
        let (corner, at, high) = self.menu_place(window);
        anchored()
            .position(point(px(at.0), px(at.1)))
            .anchor(corner)
            .snap_to_window_with_margin(px(MARGIN_PX))
            .child(self.render_lines("menu", "Menu", &[lines], high, window, cx))
            .into_any_element()
    }

    /// Which corner of the browser's menu is where in the window, and how high it can be there: right below
    /// or above the last button of the bar, which opens it and stays in sight.
    fn menu_place(&self, window: &Window) -> (Anchor, (f32, f32), f32) {
        let all = window_rect(window);
        let (bar, _) = self.bar_and_room(window);
        let (left, right) = (bar.x + MARGIN_PX, bar.x + bar.w - MARGIN_PX);
        // In a rail the button has as much of its end as of the end of a bar.
        let above = bar.y + bar.h - BAR_PX;
        let (corner, at) = match self.tabs.desks().bar_edge() {
            DockEdge::Top => (Anchor::TopRight, (right, bar.y + bar.h)),
            DockEdge::Bottom | DockEdge::Right => (Anchor::BottomRight, (right, above)),
            DockEdge::Left => (Anchor::BottomLeft, (left, above)),
        };
        let room = match corner {
            Anchor::TopRight => all.y + all.h - at.1,
            _ => at.1 - all.y,
        };
        (corner, at, (room - MARGIN_PX).max(0.0))
    }

    /// The sheet of shortcuts, in the middle of the window: the commands that have a key or can be done
    /// now, and the keys that are no commands.
    fn render_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut shown: Vec<&'static Command> = COMMANDS.iter().collect();
        shown.retain(|c| !c.keys.is_empty() || (c.offered)(self, window, cx));
        let by_menu = shown.chunk_by(|a, b| a.group.menu() == b.group.menu());
        let commands = by_menu.map(|commands| {
            let title = Line::Title(commands[0].group.menu());
            let rows = commands.iter().map(|c| Line::Command(c));
            once(title).chain(rows).collect()
        });
        let plain = PLAIN_KEYS.chunk_by(|a, b| a.does == b.does);
        let plain = once(Line::Title("Other Keys")).chain(plain.map(Line::Keys));
        let sections = commands.chain(once(plain.collect())).collect();
        let room = lines_room(window) + GAP_PX;
        let most = (room / (COLUMN_PX + GAP_PX)) as usize;
        let columns = columns(sections, most.clamp(1, MOST_COLUMNS));
        let high = (window_rect(window).h - 2.0 * MARGIN_PX).max(0.0);
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(self.render_lines(
                "shortcuts",
                "Keyboard shortcuts",
                &columns,
                high,
                window,
                cx,
            ))
            .into_any_element()
    }

    /// The panel `id`, called `label`, with `columns` of lines. It is at most `high` and scrolls where it
    /// would be more.
    fn render_lines(
        &mut self,
        id: &'static str,
        label: &'static str,
        columns: &[Vec<Line>],
        high: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        self.rows.follow_focus(columns, window);
        let colors = self.colors();
        let wide = COLUMN_PX.min(lines_room(window));
        let mut drawn = Vec::new();
        for lines in columns {
            let lines: Vec<AnyElement> = lines
                .iter()
                .map(|l| self.render_line(*l, window, cx))
                .collect();
            let column = div().flex_none().w(px(wide)).flex().flex_col();
            drawn.push(column.children(lines));
        }
        div()
            .id(id)
            .test_support()
            .aria_label(label)
            .flex()
            .flex_row()
            .items_start()
            .gap(px(GAP_PX))
            .p(px(INSET_PX - 1.0))
            .max_h(px(high))
            .rounded(px(8.))
            .border_1()
            .border_color(colors.line_strong)
            .bg(colors.raised)
            .text_color(colors.text)
            .text_size(px(12.))
            .overflow_y_scroll()
            .track_scroll(&self.rows.scroll)
            .occlude()
            .children(drawn)
    }

    fn render_line(&mut self, line: Line, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let colors = self.colors();
        let drawn = div().flex_none().h(px(line.height()));
        let (id, title, keys) = match line {
            Line::Title(title) => {
                let below = drawn.flex().items_end().px(px(8.)).pb(px(4.));
                let title = below.font_weight(FontWeight::BOLD).child(title);
                return title.into_any_element();
            }
            Line::Rule => {
                let rule = div().h(px(1.)).bg(colors.line);
                let middle = drawn.py(px((RULE_PX - 1.0) / 2.0));
                return middle.child(rule).into_any_element();
            }
            Line::Command(command) => {
                let keys = written(command.keys.iter().copied(), cx);
                (line_id("command", command.title), command.title, keys)
            }
            Line::Keys(keys) => {
                let written = written(keys.iter().map(|key| key.keys), cx);
                (line_id("key", keys[0].does), keys[0].does, written)
            }
        };
        let label = match keys.is_empty() {
            true => title.to_owned(),
            false => format!("{title} ({keys})"),
        };
        let row = drawn
            .id(id)
            .test_support()
            .aria_label(label)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .px(px(7.))
            .border_1()
            .whitespace_nowrap()
            .child(div().overflow_hidden().child(title))
            .child(div().flex_none().text_color(colors.faint).child(keys));
        let Line::Command(command) = line else {
            return row.into_any_element();
        };
        let offered = (command.offered)(self, window, cx);
        let focus = self.rows.focus.entry(title);
        let focus = focus.or_insert_with(|| cx.focus_handle().tab_index(1).tab_stop(true));
        of_chrome(row.track_focus(focus), colors)
            .rounded(px(4.))
            .hover(move |s| s.bg(colors.line))
            .when(!offered, |d| d.opacity(0.4))
            .on_click(move |_, window, cx| window.dispatch_action((command.action)(), cx))
            .into_any_element()
    }
}

/// How wide what is in the menu or in the sheet can be at most.
fn lines_room(window: &Window) -> f32 {
    (window_rect(window).w - 2.0 * (MARGIN_PX + INSET_PX)).max(0.0)
}
