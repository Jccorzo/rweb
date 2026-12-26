//! The browser's own overlays: what it draws over all of the window, until it is closed. There is at
//! most one ([`Overlay`]), and while it is open it has the keyboard, whatever the pages do meanwhile.
//!
//! [`BrowserWindow::set_overlay`] is the one way one opens, gives way to another and closes, and
//! [`BrowserWindow::render_overlay`] draws it: a function for each says what is in it.
//!
//! The browser's menu and the sheet of its shortcuts are made of the same lines, from the one list of
//! commands ([`COMMANDS`]). The row of a command is a button that dispatches its action, and all else is
//! the action's ([`BrowserWindow::command`]). The menu has few rows and always the same ([`MENU`]), and the
//! sheet has all there is. The menu of something that was pressed is made of such lines too (`about.rs`).
//!
//! A row keeps its place whether it can be done now or not. One that cannot is no button: it is faint, and
//! its label says so.

use std::collections::HashMap;
use std::iter::once;

use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::kbd::Kbd;
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AnyElement, App, ClickEvent, Context, Div, FocusHandle, Focusable as _, FontWeight,
    Role, ScrollHandle, SharedString, TestSupportExt as _, Window, anchored, div, point, px,
};
use rweb_runtime::caps::PromptId;

use super::BrowserWindow;
use super::around::DELETE;
use super::keys::{COMMANDS, Command, OnStage, PLAIN_KEYS, keystroke};
use super::stage::window_rect;
use super::stops::Stops;
use super::theme::{BAR_PX, of_chrome, told};
use crate::about::Act;
use crate::commands::StageCommand;
use crate::desks::DockEdge;
use crate::layers::Overlay;
use crate::scroll::Key;
use crate::tab::Slot;
use crate::tips::Tip;
use crate::web::TabKey;

/// How far below the top of a square what is said of its page is shown, in pixels: below the badge in its
/// header. Of one with a frame that is within.
const BELOW_HEADER_PX: f32 = super::theme::HEADER_PX + 4.0;

/// How far an overlay is from the left edge of its square, and from an edge of the window that it would
/// go over, in pixels.
pub(super) const MARGIN_PX: f32 = 8.0;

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

/// What had the keyboard when the first overlay opened, and has it again once none is open
/// ([`BrowserWindow::give_focus`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Held {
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
    /// Anything else, while it is drawn: in a page or a header, in the row of find, or in the bar.
    Place(FocusHandle),
    /// Nothing, while the square of this tab was the active one: the keys were its page's.
    Nothing(TabKey),
}

/// A line of a menu or of the sheet.
#[derive(Clone)]
pub(super) enum Line {
    /// What the lines below it are about.
    Title(&'static str),
    /// The end of a group.
    Rule,
    /// The row of a command.
    Command(&'static Command),
    /// Where the bar is, and with a press where it goes.
    Edges,
    /// A row of the menu of something that was pressed.
    Act(Act),
    /// Nothing to press: what happens, and what the user does for it.
    Says {
        /// It is this one of the lines: `key-close-what-is-open`.
        id: SharedString,
        what: SharedString,
        by: SharedString,
    },
}

impl Line {
    fn height(&self) -> f32 {
        match self {
            Self::Title(_) => TITLE_PX,
            Self::Rule => RULE_PX,
            _ => LINE_PX,
        }
    }

    /// Whether the button of this title is in it.
    fn has(&self, title: &str) -> bool {
        match self {
            Self::Command(command) => command.title == title,
            Self::Edges => {
                let mut commands = EDGES.iter().filter_map(|(edge, _)| at_edge(*edge));
                commands.any(|command| command.title == title)
            }
            Self::Act(act) => act.title() == title,
            Self::Title(_) | Self::Rule | Self::Says { .. } => false,
        }
    }

    /// One that says that `by` does `what`.
    fn says(kind: &str, what: &str, by: impl Into<SharedString>) -> Self {
        Self::Says {
            id: line_id(kind, what),
            what: what.to_owned().into(),
            by: by.into(),
        }
    }
}

/// `groups` of lines, with a rule between them.
pub(super) fn grouped(groups: impl IntoIterator<Item = Vec<Line>>) -> Vec<Line> {
    let mut lines = Vec::new();
    for group in groups {
        if !lines.is_empty() && !group.is_empty() {
            lines.push(Line::Rule);
        }
        lines.extend(group);
    }
    lines
}

/// What stands in a place of the browser's menu.
enum Shown {
    /// The row of the command of this title.
    Command(&'static str),
    /// The same, only while it can be done: it is there for something that cannot wait.
    Now(&'static str),
    /// Of two commands that undo each other the one that can be done.
    Either([&'static str; 2]),
    /// [`Line::Edges`].
    Edges,
}

/// The browser's menu, in its groups. A hand finds every row where it was.
const MENU: &[&[Shown]] = &[
    &[Shown::Now("Go to the Permission Prompt")],
    &[
        Shown::Command("Reopen Closed Tab"),
        Shown::Command("Find"),
        Shown::Command("Developer Tools"),
    ],
    &[
        Shown::Command("Larger Text"),
        Shown::Command("Smaller Text"),
        Shown::Command("Normal Size"),
    ],
    &[
        Shown::Command("Make Squares Equal"),
        Shown::Command(super::comparison::TITLE),
    ],
    &[
        Shown::Either(["Light Look", "Dark Look"]),
        Shown::Edges,
        Shown::Command("New Desk"),
    ],
    &[
        Shown::Command("Keyboard Shortcuts"),
        Shown::Command("Quit rweb"),
    ],
];

/// The edges the bar goes to, each with its sign.
const EDGES: [(DockEdge, &str); 4] = [
    (DockEdge::Top, "↑"),
    (DockEdge::Left, "←"),
    (DockEdge::Bottom, "↓"),
    (DockEdge::Right, "→"),
];

/// The command that puts the bar at `edge`.
fn at_edge(edge: DockEdge) -> Option<&'static Command> {
    Command::of(&OnStage(StageCommand::BarAt(edge)))
}

/// What the keys of a tab in the bar do besides those that any button has, and those of a desk
/// ([`BrowserWindow::key_in_bar`]).
fn in_the_bar(cx: &App) -> Vec<Line> {
    let does = [
        ("Go along the tabs, or the desks", "an arrow".to_owned()),
        (
            "Go to the first or the last one",
            written(["home", "end"], cx),
        ),
        (
            "Show the tab beside the others",
            written(["secondary-enter"], cx),
        ),
        ("Close the tab", written([DELETE], cx)),
    ];
    let lines = does.map(|(what, by)| Line::says("bar", what, by));
    once(Line::Title("On a Tab in the Bar"))
        .chain(lines)
        .collect()
}

/// What the pointer does, and how. Each has a command, a key or a menu that does it too.
fn with_the_pointer(cx: &App) -> Vec<Line> {
    // The key of the modifier, as the platform writes it.
    let click = written(["secondary-x"], cx).replace('X', "click");
    let does = [
        ("Put a tab or a square elsewhere", "drag it"),
        ("Put a square in the bar", "drag its header there"),
        ("Make squares larger or smaller", "drag the gap"),
        ("Put the bar at another edge", "drag the bar"),
        ("Show a square alone", "double click its header"),
        ("Make squares equal", "double click beside them"),
        ("Show a tab beside the others", &format!("{click} it")),
        ("Open a menu", "right click"),
    ];
    let lines = does.map(|(what, by)| Line::says("pointer", what, by.to_owned()));
    once(Line::Title("With the Pointer")).chain(lines).collect()
}

/// A panel that holds lines ([`BrowserWindow::render_lines`]).
#[derive(Clone, Copy)]
pub(super) struct Panel {
    pub(super) id: &'static str,
    /// What it is, to who cannot see it.
    pub(super) label: &'static str,
    /// How wide each column is where there is room for it, in pixels.
    pub(super) wide: f32,
    /// How high it is at most, in pixels.
    pub(super) high: f32,
}

/// What a press on a row does.
type Press = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

fn height(lines: &[Line]) -> f32 {
    lines.iter().map(Line::height).sum()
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

/// The rows of the menu, or of the sheet, that is open: which of them has the focus, and how far they
/// are scrolled.
#[derive(Default)]
pub(super) struct Rows {
    scroll: ScrollHandle,
    /// What has the focus while the button of this title does.
    focus: HashMap<SharedString, FocusHandle>,
    /// The one that had it in the last frame.
    at: Option<SharedString>,
}

impl Rows {
    /// Scrolls the row that the focus came to since the last frame into sight, as little as that
    /// takes. Only a key brings it to one.
    fn follow_focus(&mut self, columns: &[Vec<Line>], window: &Window) {
        let mut rows = self.focus.iter();
        let at = rows.find(|(_, row)| row.is_focused(window));
        let at = at.map(|(title, _)| title.clone());
        if at == self.at {
            return;
        }
        self.at = at;
        let above = self.at.as_ref().and_then(|title| {
            columns.iter().find_map(|lines| {
                let at = lines.iter().position(|line| line.has(title))?;
                Some(height(&lines[..at]))
            })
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

    /// What gives the focus to the button of `title`.
    fn handle(&mut self, title: SharedString, cx: &App) -> &FocusHandle {
        let focus = self.focus.entry(title);
        focus.or_insert_with(|| cx.focus_handle().tab_index(1).tab_stop(true))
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
pub(super) fn written<'a>(keys: impl IntoIterator<Item = &'a str>, cx: &App) -> String {
    let keys = keys.into_iter().filter_map(|keys| keystroke(keys, cx));
    let keys: Vec<String> = keys.map(|key| Kbd::format(&key)).collect();
    keys.join(" or ")
}

impl BrowserWindow {
    /// Opens `overlay` in place of what is open, or closes it if that is what is.
    pub(super) fn toggle_overlay(&mut self, overlay: Overlay, cx: &mut Context<Self>) {
        let is_open = self.overlay.as_ref() == Some(&overlay);
        self.set_overlay((!is_open).then_some(overlay), cx);
    }

    /// Opens overlay `open` in place of what is open, or closes that. It needs no window: the next
    /// frame gives the overlay the focus, or gives it back to the active square
    /// ([`BrowserWindow::settle_focus`]).
    pub(super) fn set_overlay(&mut self, open: Option<Overlay>, cx: &mut Context<Self>) {
        if self.overlay != open {
            if self.overlay.is_none() {
                self.held = self.held.take().or_else(|| self.holds_keyboard());
            }
            let opens = open.is_some();
            self.overlay = open;
            self.rows = Rows::default();
            self.stops = Stops::default();
            self.leave_composer(cx);
            self.services.look_up_again();
            self.sync_overlays();
            if opens {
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
    fn holds_keyboard(&mut self) -> Option<Held> {
        let front = self.front();
        let web = self.pointer.web.take();
        if let Some(tab) = front
            && self.native_focus().or(web) == front
        {
            return Some(Held::Web { tab, edit: None });
        }
        let seen = self.seen_since.take().or_else(|| self.seen.clone())?;
        if let Some(tab) = front
            && let answers = &self.ui.get(&tab)?.prompt_focus
            && let Some(button) = answers.iter().position(|f| *f == seen)
        {
            let prompt = self.tabs.tab(tab)?.prompt()?.id;
            return Some(Held::Answer {
                tab,
                prompt,
                button,
            });
        }
        let is_free = seen == self.focus || self.ui.values().any(|ui| ui.square_focus == seen);
        if !is_free {
            return Some(Held::Place(seen));
        }
        // What waits for the active square to be given it, or to land, gets it after the overlay.
        let waits = |id: &TabKey| self.refocus || self.in_the_air(*id);
        front.filter(|id| !waits(id)).map(Held::Nothing)
    }

    /// What gets the focus for what an overlay took it from, while that is there. `front` is the active
    /// square, if one is on the stage. Find has it as it does with no overlay: in its field, or, while it
    /// has no row, where nothing hears of what is typed.
    pub(super) fn held_in(
        &self,
        front: Option<TabKey>,
        window: &Window,
        cx: &App,
    ) -> Option<FocusHandle> {
        let of_find = [self.find_input.focus_handle(cx), self.find_focus.clone()];
        match self.held.as_ref()? {
            Held::Answer {
                tab,
                prompt,
                button,
            } if Some(*tab) == front => {
                let asked = self.tabs.tab(*tab)?.prompt();
                let answers = &self.ui.get(tab)?.prompt_focus;
                asked
                    .is_some_and(|p| p.id == *prompt)
                    .then(|| answers[*button].clone())
            }
            // The window has no part in what that does with it.
            Held::Web { tab, .. } if Some(*tab) == front => Some(self.free_focus()),
            Held::Place(place) if self.find_is_open() && of_find.contains(place) => {
                let [field, row] = of_find;
                Some(if self.find_has_row(window) {
                    field
                } else {
                    row
                })
            }
            Held::Place(place) => {
                // One in another square would have that be the active one.
                let mut others = self.ui.iter().filter(|(tab, _)| Some(**tab) != front);
                let is_there = self.focus.contains(place, window)
                    && !others.any(|(_, ui)| ui.square_focus.contains(place, window));
                is_there.then(|| place.clone())
            }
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
    pub(super) fn overlay_field(&self, cx: &App) -> Option<FocusHandle> {
        match self.overlay.as_ref()? {
            Overlay::Engine(_) | Overlay::Menu | Overlay::Shortcuts | Overlay::Context { .. } => {
                None
            }
            Overlay::Composer => {
                let composer = self.composer.as_ref();
                composer.map(|composer| composer.field().focus_handle(cx))
            }
            Overlay::Quit => Some(self.quitting.cancel().clone()),
        }
    }

    /// The user clicked beside the open overlay, with any button: it closes. The second click of two is
    /// where the first was, which opened the overlay then.
    fn clicked_beside(&mut self, click: &ClickEvent, _: &mut Window, cx: &mut Context<Self>) {
        if click.click_count() == 1 {
            self.set_overlay(None, cx);
        }
    }

    /// The open overlay: what is in it, and a backdrop over all of the window that keeps the pointer from
    /// what is behind and closes the overlay when it is clicked, with any button. The focus stays in it.
    pub(super) fn render_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let panel = match self.overlay.clone()? {
            Overlay::Engine(tab) => self.render_engine_info(tab, window, cx),
            Overlay::Menu => Some(self.render_menu(window, cx)),
            Overlay::Shortcuts => Some(self.render_shortcuts(window, cx)),
            Overlay::Context { about, at } => Some(self.render_about(&about, at, window, cx)),
            Overlay::Composer => self.render_composer(window, cx),
            Overlay::Quit => Some(self.render_quit(window, cx)),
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
            .on_click(cx.listener(Self::clicked_beside))
            .on_aux_click(cx.listener(Self::clicked_beside))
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
        let frame = match self.has_frames() {
            true => crate::bsp::TILE_BORDER_PX,
            false => 0.0,
        };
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
                    px(square.y + frame + BELOW_HEADER_PX),
                ))
                .snap_to_window_with_margin(px(MARGIN_PX))
                .child(panel)
                .into_any_element(),
        )
    }

    // --- The menu and the sheet of shortcuts -----------------------------------------------------

    /// The browser's menu.
    fn render_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let offered = |c: &&Command| (c.offered)(self, window, cx);
        let line = |shown: &Shown| match shown {
            Shown::Command(title) => Command::called(title).map(Line::Command),
            Shown::Now(title) => {
                let command = Command::called(title).filter(offered);
                command.map(Line::Command)
            }
            Shown::Either(titles) => {
                let mut both = titles.iter().filter_map(|title| Command::called(title));
                both.find(offered).map(Line::Command)
            }
            Shown::Edges => Some(Line::Edges),
        };
        let groups = MENU
            .iter()
            .map(|group| group.iter().filter_map(line).collect());
        let lines = grouped(groups);
        let (corner, at, high) = self.menu_place(window);
        let panel = Panel {
            id: "menu",
            label: "Menu",
            wide: COLUMN_PX,
            high,
        };
        anchored()
            .position(point(px(at.0), px(at.1)))
            .anchor(corner)
            .snap_to_window_with_margin(px(MARGIN_PX))
            .child(self.render_lines(panel, &[lines], window, cx))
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

    /// The sheet of shortcuts, in the middle of the window: every command, the keys that are no commands,
    /// those of the bar, and what the pointer does.
    fn render_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let desks = self.tabs.desks().all().len();
        let by_menu = COMMANDS.chunk_by(|a, b| a.group.menu() == b.group.menu());
        let commands = by_menu.map(|commands| {
            let mut section = vec![Line::Title(commands[0].group.menu())];
            let is_there = |c: &&Command| c.desk().is_none_or(|desk| desk < desks);
            section.extend(commands.iter().filter(is_there).map(Line::Command));
            let mut others = commands.iter().filter(|c| !is_there(c));
            if let Some(first) = others.next() {
                let last = others.next_back();
                let keys = |c: &Command| written(c.keys.iter().copied(), cx);
                let what = match last {
                    Some(last) => format!("{} to {}: more desks", keys(first), keys(last)),
                    None => format!("{}: one more desk", keys(first)),
                };
                section.push(Line::Says {
                    id: "more-desks".into(),
                    what: what.into(),
                    by: "".into(),
                });
            }
            section
        });
        let plain = PLAIN_KEYS.chunk_by(|a, b| a.does == b.does).map(|keys| {
            let by = written(keys.iter().map(|key| key.keys), cx);
            Line::says("key", keys[0].does, by)
        });
        let plain = once(Line::Title("Other Keys")).chain(plain);
        let sections = commands.chain([plain.collect(), in_the_bar(cx), with_the_pointer(cx)]);
        let sections = sections.collect();
        let room = lines_room(window) + GAP_PX;
        let most = (room / (COLUMN_PX + GAP_PX)) as usize;
        let columns = columns(sections, most.clamp(1, MOST_COLUMNS));
        let panel = Panel {
            id: "shortcuts",
            label: "Keyboard Shortcuts",
            wide: COLUMN_PX,
            high: (window_rect(window).h - 2.0 * MARGIN_PX).max(0.0),
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(self.render_lines(panel, &columns, window, cx))
            .into_any_element()
    }

    /// `panel` with `columns` of lines. It scrolls where it would be higher than it can.
    pub(super) fn render_lines(
        &mut self,
        panel: Panel,
        columns: &[Vec<Line>],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        self.rows.follow_focus(columns, window);
        let colors = self.colors();
        let wide = panel.wide.min(lines_room(window));
        let mut drawn = Vec::new();
        for lines in columns {
            let lines: Vec<AnyElement> = lines
                .iter()
                .map(|l| self.render_line(l, window, cx))
                .collect();
            let column = div().flex_none().w(px(wide)).flex().flex_col();
            drawn.push(column.children(lines));
        }
        div()
            .id(panel.id)
            .test_support()
            .role(match self.overlay {
                Some(Overlay::Shortcuts) => Role::Dialog,
                _ => Role::Menu,
            })
            .aria_label(panel.label)
            .flex()
            .flex_row()
            .items_start()
            .gap(px(GAP_PX))
            .p(px(INSET_PX - 1.0))
            .max_h(px(panel.high))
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

    fn render_line(&mut self, line: &Line, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let colors = self.colors();
        let drawn = div().flex_none().h(px(line.height()));
        match line {
            Line::Title(title) => {
                let below = drawn.flex().items_end().px(px(8.)).pb(px(4.));
                let title = below.font_weight(FontWeight::BOLD).child(*title);
                title.into_any_element()
            }
            Line::Rule => {
                let rule = div().h(px(1.)).bg(colors.line);
                let middle = drawn.py(px((RULE_PX - 1.0) / 2.0));
                middle.child(rule).into_any_element()
            }
            Line::Command(command) => {
                let action = command.action;
                let press: Press =
                    Box::new(move |_, window, cx| window.dispatch_action(action(), cx));
                let press = (command.offered)(self, window, cx).then_some(press);
                let id = line_id("command", command.title);
                let by = written(command.keys.iter().copied(), cx);
                self.render_row(id, command.title.into(), by.into(), press, cx)
            }
            Line::Act(act) => {
                let (act, title) = (*act, act.title());
                let press =
                    cx.listener(move |this, _: &ClickEvent, window, cx| this.act(act, window, cx));
                let press = self.offers(act).then(|| Box::new(press) as Press);
                self.render_row(line_id("about", &title), title.into(), "".into(), press, cx)
            }
            Line::Edges => {
                let signs = EDGES.map(|(edge, sign)| self.render_edge(edge, sign, window, cx));
                let signs = div()
                    .flex()
                    .flex_row()
                    .children(signs.into_iter().flatten());
                let row = row("bar-at".into(), "Bar at".into(), "Bar at".into(), signs);
                row.role(Role::Group).into_any_element()
            }
            Line::Says { id, what, by } => {
                let label = labelled(what, by);
                let by = div().text_color(colors.faint).child(by.clone());
                told(row(id.clone(), label.clone(), what.clone(), by), label).into_any_element()
            }
        }
    }

    /// What a line of a menu is to who cannot see it that does something, and what it is in the sheet, which
    /// is no menu. `one` of several that go together shows which of them is so.
    fn role_of_line(&self, one: bool) -> Role {
        match (&self.overlay, one) {
            (Some(Overlay::Shortcuts), false) => Role::Button,
            (Some(Overlay::Shortcuts), true) => Role::RadioButton,
            (_, false) => Role::MenuItem,
            (_, true) => Role::MenuItemRadio,
        }
    }

    /// The row `id` that says `title`, and `by` which key that is done too. It is a button that does `press`;
    /// without one it cannot be done now.
    fn render_row(
        &mut self,
        id: SharedString,
        title: SharedString,
        by: SharedString,
        press: Option<Press>,
        cx: &App,
    ) -> AnyElement {
        let colors = self.colors();
        let label = labelled(&title, &by);
        let by = div().text_color(colors.faint).child(by);
        let role = self.role_of_line(false);
        let Some(press) = press else {
            let row = row(id, not_now(label), title, by).role(role);
            return row.text_color(colors.faint).into_any_element();
        };
        let focus = self.rows.handle(title.clone(), cx);
        let row = row(id, label, title, by).role(role);
        of_chrome(row.track_focus(focus), colors)
            .rounded(px(4.))
            .hover(move |s| s.bg(colors.line))
            .on_click(press)
            .into_any_element()
    }

    /// The button with `sign` that puts the bar at `edge`. That of the edge it is at is marked.
    fn render_edge(
        &mut self,
        edge: DockEdge,
        sign: &'static str,
        window: &Window,
        cx: &App,
    ) -> Option<AnyElement> {
        let command = at_edge(edge)?;
        let colors = self.colors();
        let is_there = self.tabs.desks().bar_edge() == edge;
        let button = div()
            .id(line_id("command", command.title))
            .test_support()
            .role(self.role_of_line(true))
            .aria_toggled(is_there.into())
            .size(px(LINE_PX))
            .flex()
            .items_center()
            .justify_center()
            .child(sign);
        if !is_there && !(command.offered)(self, window, cx) {
            let label = not_now(command.title.to_owned());
            let button = button.aria_label(label).text_color(colors.faint);
            return Some(self.tipped(Tip::BarAt(edge), button).into_any_element());
        }
        let action = command.action;
        let focus = self.rows.handle(command.title.into(), cx);
        let button = of_chrome(button.aria_label(command.title).track_focus(focus), colors);
        let button = self
            .tipped(Tip::BarAt(edge), button)
            .rounded(px(4.))
            .hover(move |s| s.bg(colors.line))
            .when(is_there, |d| d.bg(colors.line_strong))
            .on_click(move |_, window, cx| window.dispatch_action(action(), cx));
        Some(button.into_any_element())
    }
}

/// The row `id` that says `title` and has `end` at its end.
fn row(
    id: SharedString,
    label: String,
    title: SharedString,
    end: Div,
) -> impl StatefulInteractiveElement + Styled + IntoElement {
    div()
        .flex_none()
        .h(px(LINE_PX))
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
        .child(end.flex_none())
}

/// What a row that says `title`, and `by` at its end, is to who cannot see it.
fn labelled(title: &str, by: &str) -> String {
    match by.is_empty() {
        true => title.to_owned(),
        false => format!("{title} ({by})"),
    }
}

/// The same for one that cannot be done now.
fn not_now(label: String) -> String {
    format!("{label}, not available now")
}

/// How wide what is in the menu or in the sheet can be at most.
fn lines_room(window: &Window) -> f32 {
    (window_rect(window).w - 2.0 * (MARGIN_PX + INSET_PX)).max(0.0)
}
