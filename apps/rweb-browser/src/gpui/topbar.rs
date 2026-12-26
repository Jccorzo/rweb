//! The bar: the desks, the tabs of the one in front, and what brings them on the stage. It is above or
//! below the stage, or beside it as a rail ([`crate::desks::Desks::bar_edge`]).
//!
//! What a site chose of all that is here is the title of its page and the icon before that, and each is an
//! element of its own in a place of its own. The shield of a locked tab and the sign of one that waits stand
//! behind the title, before the button that closes the tab, so no title and no icon can pass for one. To who
//! cannot see it a pill is called by the title alone, and what the signs mean is its description.
//!
//! In a bar all pills have one width: as much as there is room for, within bounds. Only where the least does
//! not fit does the row of them scroll. It is one stop of Tab, and has keys of its own
//! ([`crate::desks::RowKey`]).

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::{
    AccessibleAction, AnyElement, App, Bounds, BoxShadow, ClickEvent, Context, FontWeight, Hsla,
    KeyDownEvent, MouseButton, Orientation, Pixels, Point, Rgba, Role, ScrollHandle, SharedString,
    TestSupportExt as _, Window, canvas, div, fill, linear_color_stop, linear_gradient, point, px,
    rgba, size,
};

use super::BrowserWindow;
use super::theme::{
    BAR_PX, Colors, Icon, RAIL_PX, chrome_button, does, icon, of_chrome, plain_sign, sign_button,
};
use crate::bsp::TileRect;
use crate::desks::{DockEdge, MobileStageMode, RowKey, StageMove};
use crate::header::BUTTON_PX;
use crate::tabs::Meanwhile;
use crate::web::TabKey;

/// How high a pill is, and how wide at least and at most in a bar, in pixels. In a rail it is as wide as that.
const PILL_PX: f32 = 28.0;
const PILL_LEAST_PX: f32 = 90.0;
const PILL_MOST_PX: f32 = 190.0;

/// How wide a pill is that has no room for the button that closes a docked tab until the pointer or the keyboard
/// is on it, in pixels: any that is less wide.
const PILL_ROOMY_PX: f32 = 110.0;

/// How far the pills are apart, and how much room there is around the row of them for a line around one, in
/// pixels.
const ROW_GAP_PX: f32 = 6.0;
const ROW_PAD_PX: f32 = 2.0;

/// How wide the fade is at an end of the row that hides something, in pixels.
const FADE_PX: f32 = 24.0;

/// How large the place of a site's icon is, in pixels.
const ICON_PX: f32 = 16.0;

/// How far off adding up leaves a place in the row, in pixels: less than the user may scroll at a time.
const ROUNDING_PX: f32 = 0.1;

/// How much of its ground a pill has whose square is on screen and is not the active one, and with the
/// pointer on it.
const BESIDE_ACTIVE: f32 = 0.62;
const POINTED_AT: f32 = 0.8;

/// The group of a pill: what is on it can show while the pointer is anywhere on it.
const PILL: &str = "pill";

/// Where the bar and its pills are in the window, as last drawn. A pill can be out of sight, where the
/// row of them is scrolled away from it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BarPlaces {
    /// The bar.
    pub bar: TileRect,
    /// The pill of each tab of the desk in front that was drawn.
    pub pills: BTreeMap<TabKey, TileRect>,
}

/// The pill that was last to be in sight in the row of them, and what that hangs on
/// ([`BrowserWindow::keep_in_sight`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct InSight {
    tab: TabKey,
    /// Where in the row it is, and of how many: how wide a pill is hangs on that.
    at: usize,
    tabs: usize,
    /// Where the bar is, so where the row is and how long.
    bar: TileRect,
    /// What the buttons behind the row show that are not always there, or not always as wide.
    behind: [Option<&'static str>; 2],
}

/// The row of pills as a frame made it.
#[derive(Clone, Debug, Default)]
pub(super) struct Row {
    /// Whether it is the column of a rail.
    rail: bool,
    /// Which desk its tabs are of.
    desk: usize,
    tabs: Vec<TabKey>,
}

/// What a pill shows, and of which tab.
#[derive(Clone, Debug)]
struct PillShows {
    tab: TabKey,
    title: SharedString,
    is_locked: bool,
    meanwhile: Option<Meanwhile>,
}

impl PillShows {
    /// What the signs on it say, in the browser's words and apart from the title.
    fn signs(&self) -> Option<String> {
        let locked = self.is_locked.then_some("Locked").into_iter();
        let signs: Vec<&str> = locked.chain(self.meanwhile.map(says)).collect();
        (!signs.is_empty()).then(|| signs.join(". "))
    }
}

/// What a pill is made on.
trait Pill: StatefulInteractiveElement + Styled + ParentElement + IntoElement {}
impl<E: StatefulInteractiveElement + Styled + ParentElement + IntoElement> Pill for E {}

/// How a pill looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PillLook {
    /// Its tab is not on screen.
    Docked,
    /// Its tab is a square on screen, and another one is active.
    OnScreen,
    /// Its tab is the active one, on screen.
    Active,
}

impl BrowserWindow {
    /// Where the bar and its pills are in the window, as last drawn.
    pub fn bar_places(&self) -> BarPlaces {
        self.places.borrow().clone()
    }

    /// The bar at its edge, which [`BrowserWindow::bar_and_room`] has the room for. Its length is all that
    /// the pills can take of it: what else there is stays in sight, and they scroll.
    pub(super) fn render_bar(
        &mut self,
        now: Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = self.colors();
        let desks = self.tabs.desks();
        let edge = desks.bar_edge();
        let tabs: Vec<TabKey> = desks.current().tabs().collect();
        let stop = self.stop_of_row(&tabs, window);
        self.keep_in_sight(stop, &tabs, window, cx);
        let far = self.far_pills(&tabs, stop, edge.is_side());
        let was = std::mem::replace(
            &mut self.row_was,
            Row {
                rail: edge.is_side(),
                desk: self.tabs.desks().current_index(),
                tabs,
            },
        );
        self.keep_in_place(&was);
        let held = self.held_width(&was);
        let is_narrow = self.has_narrow_pills();
        let pills: Vec<AnyElement> = self
            .pills()
            .iter()
            .enumerate()
            .filter_map(|(n, shows)| {
                let told = self.pill_as_told(shows, cx).h(px(PILL_PX));
                let told = match (edge.is_side(), held) {
                    // The column of a rail makes it as wide as itself.
                    (true, _) => told.flex_none(),
                    (false, Some(width)) => told.flex_none().w(px(width)),
                    (false, None) => told
                        .flex_1()
                        .flex_basis(px(0.))
                        .min_w(px(PILL_LEAST_PX))
                        .max_w(px(PILL_MOST_PX)),
                };
                match far.contains(&shows.tab) {
                    true => Some(told.into_any_element()),
                    false => {
                        let is_stop = shows.tab == stop;
                        let is_narrow = is_narrow && !self.has_pointer(n, window);
                        self.render_pill(told, shows, is_stop, is_narrow, now, window, cx)
                    }
                }
            })
            .collect();
        let most = {
            let count = pills.len() as f32;
            count * (held.unwrap_or(PILL_MOST_PX) + ROW_GAP_PX) - ROW_GAP_PX + 2.0 * ROW_PAD_PX
        };
        let row = div()
            .id("pills")
            .test_support()
            .role(Role::TabList)
            .aria_label("Tabs")
            .aria_orientation(match edge.is_side() {
                true => Orientation::Vertical,
                false => Orientation::Horizontal,
            })
            .track_scroll(&self.bar_scroll)
            .flex()
            .gap(px(ROW_GAP_PX))
            .p(px(ROW_PAD_PX))
            .children(pills);
        let line = div().absolute().bg(colors.line);
        let bar = div()
            .id("bar")
            .test_support()
            .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
            .on_hover(cx.listener(|w, is_on_it: &bool, _, cx| {
                w.is_on_bar = *is_on_it;
                if !is_on_it && w.pill_held.take().is_some() {
                    cx.notify();
                }
            }))
            .relative()
            .flex_none()
            .flex()
            .gap(px(8.))
            .bg(colors.chrome)
            .text_size(px(12.));
        let (bar, row, line) = match edge.is_side() {
            true => (
                bar.w(px(RAIL_PX))
                    .h_full()
                    .flex_col()
                    .items_start()
                    .p(px(8.)),
                row.w_full()
                    .min_h_0()
                    .flex_col()
                    .overflow_y_scroll()
                    .into_any_element(),
                line.top_0().bottom_0().w(px(1.)),
            ),
            false => (
                bar.w_full()
                    .h(px(BAR_PX))
                    .flex_row()
                    .items_center()
                    .px(px(8.)),
                div()
                    .relative()
                    // All the room there is, and no more than the pills take: what is behind them follows them.
                    .flex_basis(px(0.))
                    .flex_grow(1000.)
                    .min_w_0()
                    .max_w(px(most))
                    .child(row.w_full().flex_row().overflow_x_scroll())
                    .child(fades(self.bar_scroll.clone(), colors))
                    .into_any_element(),
                line.left_0().right_0().h(px(1.)),
            ),
        };
        // Between the bar and the stage.
        let line = match edge {
            DockEdge::Top => line.bottom_0(),
            DockEdge::Bottom => line.top_0(),
            DockEdge::Left => line.right_0(),
            DockEdge::Right => line.left_0(),
        };
        let new_tab = sign_button("new-tab", "+", "New Tab", colors)
            .on_click(cx.listener(|this, _, window, cx| this.new_tab(window, cx)));
        bar.child(self.render_desks(cx))
            .child(row)
            .child(new_tab)
            .child(div().flex_1())
            .children(self.one_or_two_button(cx))
            .children(self.spread_button(cx))
            .child(line)
            .child(self.note_places(far, is_narrow))
            .into_any_element()
    }

    /// Which pills of `tabs` are so far out of sight that none of them is made in this frame. The others are
    /// in the part of the row that shows or within one more length of it, or as near the pill of the active
    /// tab, or that of the `stop` of the row: that may be scrolled there in this very frame, and Tab goes on
    /// from it. Where one is, is known of the last frame. So one that was not drawn yet is made, and all are
    /// where the bar was a row and is a rail now.
    fn far_pills(&self, tabs: &[TabKey], stop: TabKey, rail: bool) -> BTreeSet<TabKey> {
        if self.row_was.rail != rail {
            return BTreeSet::new();
        }
        let places = self.places.borrow();
        let row = tile(self.bar_scroll.bounds());
        let around = |at: TileRect| {
            let (w, h) = (at.w + 2.0 * row.w, at.h + 2.0 * row.h);
            TileRect::new(at.x - row.w, at.y - row.h, w, h)
        };
        let pill_of = |tab: TabKey| {
            // One that was not drawn yet comes after those before it.
            let before = tabs.iter().rev().skip_while(|t| **t != tab);
            before.filter_map(|t| places.pills.get(t)).next().copied()
        };
        let near = [Some(row), pill_of(self.active_id()), pill_of(stop)];
        let near = near.map(|at| at.map(around));
        let is_near = |at: TileRect| near.iter().flatten().any(|room| room.common(at).is_some());
        let far = |tab: &&TabKey| places.pills.get(tab).is_some_and(|at| !is_near(*at));
        tabs.iter().filter(far).copied().collect()
    }

    /// Whether the pills of the last frame were too narrow for all that is on one ([`PILL_ROOMY_PX`]).
    fn has_narrow_pills(&self) -> bool {
        let places = self.places.borrow();
        let first = places.pills.values().next();
        first.is_some_and(|pill| pill.w < PILL_ROOMY_PX)
    }

    /// Whether the pointer is where pill `n` of the row is, whichever that is by now. GPUI has a pill look as if it
    /// were pointed at, before it lays that out, only once the pointer was moved there, and not where the pill
    /// comes to a pointer that rests.
    fn has_pointer(&self, n: usize, window: &Window) -> bool {
        let (row, at) = (&self.bar_scroll, window.mouse_position());
        let pill = row.bounds_for_item(n).map(|pill| pill + row.offset());
        let is_on_it = pill.is_some_and(|pill| pill.contains(&at));
        self.is_on_bar && is_on_it && row.bounds().contains(&at)
    }

    /// How wide the pills are held, if they are ([`BrowserWindow::hold_pills`]), where the row `was` before. A tab
    /// that comes takes the room it needs, and those of another desk have nothing to do with it.
    fn held_width(&mut self, was: &Row) -> Option<f32> {
        let now = &self.row_was;
        if now.rail || now.desk != was.desk || now.tabs.len() > was.tabs.len() {
            self.pill_held = None;
        }
        self.pill_held
    }

    /// A tab is about to be closed. With the pointer on the bar the pills stay as wide as they are until it left
    /// that: then the button that closes the next one comes to where it was pressed.
    pub(super) fn hold_pills(&mut self) {
        if self.is_on_bar && !self.row_was.rail {
            let places = self.places.borrow();
            self.pill_held = places.pills.values().next().map(|pill| pill.w);
        }
    }

    /// Notes where the bar this is the last child of is in this frame, and its pills. One that is `far` out of
    /// sight ([`BrowserWindow::far_pills`]) is not made: there is nothing to see in its place, but that has its
    /// size, so that the row is as long as with it. If it shows after all, the row was scrolled far at once:
    /// then the pill is there with the next frame. So are all as they have to be if they were made as narrow
    /// ones, or not, and are the other by now.
    fn note_places(&self, far: BTreeSet<TabKey>, is_narrow: bool) -> impl IntoElement + use<> {
        let (places, scroll) = (self.places.clone(), self.bar_scroll.clone());
        let row = self.row_was.tabs.clone();
        let note = move |bar: Bounds<Pixels>, window: &mut Window, _: &mut App| {
            let (row_at, offset) = (scroll.bounds(), scroll.offset());
            let at = |(n, tab)| Some((tab, scroll.bounds_for_item(n)? + offset));
            let pills: Vec<_> = row.into_iter().enumerate().filter_map(at).collect();
            let shows =
                |(tab, at): &(TabKey, Bounds<Pixels>)| far.contains(tab) && at.intersects(&row_at);
            let is_now = pills
                .first()
                .is_some_and(|(_, at)| at.size.width < px(PILL_ROOMY_PX));
            if pills.iter().any(shows) || is_now != is_narrow {
                window.request_animation_frame();
            }
            *places.borrow_mut() = BarPlaces {
                bar: tile(bar),
                pills: pills.into_iter().map(|(tab, at)| (tab, tile(at))).collect(),
            };
        };
        let noted = canvas(note, |_, (), _, _| ());
        noted.absolute().top_0().left_0().size_full()
    }

    /// The pill that `shows` a tab as who cannot see it is told of it, with nothing to see yet.
    fn pill_as_told(&self, shows: &PillShows, cx: &Context<Self>) -> impl Pill + use<> {
        let id = shows.tab;
        let show = cx.listener(move |this, (), _, cx| this.show_tab(id, false, cx));
        let pill = div()
            .id(("pill", id))
            .test_support()
            .role(Role::Tab)
            .aria_label(shows.title.clone())
            .when_some(shows.signs(), |d, signs| d.aria_description(signs))
            .aria_selected(self.tabs.desks().is_on_screen(id));
        // Not by a press of the pointer in the middle of it: most of them are out of sight.
        pill.on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
            show(&(), window, cx);
        })
    }

    /// What the pills of the row show, in its order.
    fn pills(&self) -> Vec<PillShows> {
        let titles = self.tabs.titles().into_iter();
        let shows = titles.map(|(tab, title)| PillShows {
            tab,
            title: title.into(),
            is_locked: self.tabs.desks().is_locked(tab),
            meanwhile: self.tabs.meanwhile(tab),
        });
        shows.collect()
    }

    /// Has what shows of the row stay where it is, whatever came or went before that since the last frame,
    /// which `was` the row then: the row is scrolled by as much. One that shows and is closed leaves its place
    /// to the next one. While the row scrolls all pills are as large as each other, in every frame.
    fn keep_in_place(&self, was: &Row) {
        let (scroll, now) = (&self.bar_scroll, &self.row_was);
        if was.rail != now.rail {
            return;
        }
        let along = |at: Point<Pixels>| if now.rail { at.y } else { at.x };
        let begins = |n: usize| Some(along(scroll.bounds_for_item(n)?.origin));
        let mut offset = scroll.offset();
        let edge = along(scroll.bounds().origin) - px(ROUNDING_PX);
        let shows = |n: &usize| begins(*n).is_some_and(|at| at + along(offset) >= edge);
        let Some(first) = (0..was.tabs.len()).find(shows) else {
            return;
        };
        let place = |tab: &TabKey| now.tabs.iter().position(|t| t == tab);
        let Some(is) = was.tabs[first..].iter().find_map(place) else {
            return;
        };
        // Where the row had none it is as far on as the last ones are apart.
        let last = was.tabs.len() - 1;
        let at = |n: usize| {
            let step = begins(last)? - begins(last.checked_sub(1)?)?;
            begins(n).or_else(|| Some(begins(last)? + step * (n - last) as f32))
        };
        if let (true, Some(from), Some(to)) = (is != first, at(first), at(is)) {
            match now.rail {
                true => offset.y -= to - from,
                false => offset.x -= to - from,
            }
            scroll.set_offset(offset);
        }
    }

    /// The tab of `tabs` whose pill Tab goes to, the one of the row: the one the keyboard is on, or else
    /// the active one. The keys of the row go on from there ([`BrowserWindow::pill_key`]).
    fn stop_of_row(&self, tabs: &[TabKey], window: &Window) -> TabKey {
        let has_keyboard = |tab: &TabKey| {
            let ui = self.ui.get(tab);
            ui.is_some_and(|ui| ui.pill_focus.is_focused(window))
        };
        let held = tabs.iter().copied().find(has_keyboard);
        held.unwrap_or(self.active_id())
    }

    /// Scrolls the row of the pills of `tabs` to that of `tab` when it was another one before or the bar
    /// changed. As long as it is in sight it stays so, whatever grows in the row or comes behind it. One
    /// that the user scrolled away is left there.
    fn keep_in_sight(
        &mut self,
        tab: TabKey,
        tabs: &[TabKey],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = tabs.iter().position(|t| *t == tab) else {
            return;
        };
        let now = InSight {
            tab,
            at,
            tabs: tabs.len(),
            bar: self.bar_and_room(window).0,
            behind: [
                self.one_or_two().map(|(_, text, _)| text),
                self.tabs.desks().spread_or_solo().map(|_| "a sign"),
            ],
        };
        let before = self.in_sight.replace(now);
        let as_before = before.filter(|before| (before.tab, before.bar) == (tab, now.bar));
        if as_before.is_some_and(|before| !is_in_sight(&self.bar_scroll, before.at)) {
            return;
        }
        // How wide the pills are is known of this frame, and how long the row is only of the last one: so
        // where that may change it is done again after this one.
        self.bar_scroll.scroll_to_item(at);
        if before != Some(now) {
            let scroll = self.bar_scroll.clone();
            cx.on_next_frame(window, move |_, _, cx| {
                // Most often it is in sight by then, and another frame would be for nothing.
                if !is_in_sight(&scroll, at) {
                    scroll.scroll_to_item(at);
                    cx.notify();
                }
            });
        }
    }

    /// Key `event` was pressed while the pill of tab `id` has the keyboard: what is one of the row's
    /// ([`RowKey`]) goes on to another pill, or closes the tab.
    fn pill_key(
        &mut self,
        id: TabKey,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let desks = self.tabs.desks();
        let k = &event.keystroke;
        let key = RowKey::named(&k.key, desks.bar_edge()).filter(|_| !k.modifiers.modified());
        let Some(key) = key else { return };
        cx.stop_propagation();
        let mut to = desks.current().after_key(key, id);
        // Also where that is the one it is on, and the user scrolled away from it.
        self.in_sight = None;
        if key == RowKey::Close {
            if event.is_held {
                // One tab for one press.
                return;
            }
            self.close_tab_of(id, window, cx);
            // After the last one there is an empty one.
            to = to.or(Some(self.active_id()));
        }
        let to = to.and_then(|to| self.ui.get(&to));
        if let Some(pill) = to.map(|ui| ui.pill_focus.clone()) {
            // This is later than what a move of the stage wanted the focus for.
            self.refocus = false;
            self.take_focus(&pill, window, cx);
            cx.notify();
        }
    }

    /// The desks, each a dot, the one in front a longer one. One where a page waits for a permission has a
    /// ring.
    fn render_desks(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let colors = self.colors();
        let front = self.tabs.desks().current_index();
        let dots = (0..self.tabs.desks().all().len()).map(|desk| {
            let asks = self.tabs.asks_on(desk);
            let name = format!("Desk {}", desk + 1);
            let label = match asks {
                true => format!("{name}: a page there waits for a permission"),
                false => name,
            };
            let dot = div().id("desk-dot").test_support().h(px(6.)).rounded_full();
            // Where it stands is told by the shape: the one in front, one with pages, one without.
            let dot = match self.tabs.is_in_use(desk) {
                _ if desk == front => dot.w(px(16.)).bg(colors.text),
                true => dot.w(px(6.)).bg(colors.faint),
                false => dot.w(px(6.)).border_1().border_color(colors.line_strong),
            };
            let ring = div()
                .id("desk-ring")
                .test_support()
                .flex_none()
                .p(px(2.))
                .rounded_full()
                .border_1()
                .border_color(if asks { colors.text } else { rgba(0) })
                .child(dot);
            let button = div()
                .id(("desk", desk))
                .test_support()
                .role(Role::Tab)
                .aria_label(SharedString::from(label))
                .aria_selected(desk == front);
            of_chrome(button, colors)
                .size(px(24.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .hover(move |s| s.bg(colors.line))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let _ = this.apply_stage(StageMove::SwitchDesk(desk), cx);
                }))
                .child(ring)
        });
        div()
            .id("desks")
            .test_support()
            .role(Role::TabList)
            .aria_label("Desks")
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            // With the gap behind it, and the room around the pills.
            .mr(px(4.))
            .children(dots.collect::<Vec<_>>())
    }

    /// The bar's end of the way of tab `id` between the bar and the stage: its pill, or, where the row of
    /// them is scrolled away from it, the end of the row it is beyond. One that was not drawn yet is the
    /// last.
    pub(super) fn pill_place(&self, id: TabKey) -> TileRect {
        let row = tile(self.bar_scroll.bounds());
        let last = TileRect::new(row.x + row.w, row.y + row.h, PILL_PX, PILL_PX);
        let pill = self.places.borrow().pills.get(&id).copied();
        pill.unwrap_or(last).kept_in(row)
    }

    /// The pill that `shows` a tab, and is `told` to who cannot see it: also whether the tab is on screen, and
    /// at `now` whether the pill just caught its card. Tab goes to it if it is the `stop` of the row. One that
    /// `is_narrow` has no room for everything.
    #[expect(clippy::too_many_arguments)]
    fn render_pill(
        &self,
        told: impl Pill,
        shows: &PillShows,
        stop: bool,
        is_narrow: bool,
        now: Duration,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let desks = self.tabs.desks();
        let (id, title) = (shows.tab, shows.title.clone());
        let ui = self.ui.get(&id)?;
        let look = match desks.is_on_screen(id) {
            true if id == self.active_id() => PillLook::Active,
            true => PillLook::OnScreen,
            false => PillLook::Docked,
        };
        let colors = self.colors();
        // A pill whose tab is on screen has the colour of the text for its ground, and on that the colours
        // of the other look.
        let written = match look {
            PillLook::Docked => colors,
            PillLook::OnScreen | PillLook::Active => self.look.inverted().colors(),
        };
        let docked = look == PillLook::Docked;
        let has_keyboard = ui.pill_focus.is_focused(window);
        let sign = div()
            .size(px(18.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .child("×");
        let sign = sign.group_hover("pill-close", move |s| s.bg(written.line));
        let close = plain_sign(("pill-close", id), sign, "Close Tab", written)
            .aria_description(title.clone())
            .group("pill-close")
            .rounded_full()
            // The keyboard closes a tab from its pill.
            .tab_stop(false)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    // It is no press of the pill: that would show the tab if it were let go beside this.
                    this.chrome_pressed(window, cx);
                    cx.stop_propagation();
                }),
            )
            .when(look != PillLook::Active && !has_keyboard, |d| {
                d.opacity(0.).group_hover(PILL, |s| s.opacity(1.))
            })
            .when(docked && is_narrow && !has_keyboard, |d| {
                let there = px(BUTTON_PX);
                d.w(px(0.))
                    .overflow_hidden()
                    .group_hover(PILL, move |s| s.w(there))
            });
        let close = does(
            close,
            cx.listener(move |this, _, window, cx| {
                this.hold_pills();
                this.close_tab_of(id, window, cx);
            }),
        );
        let element = told
            .group(PILL)
            .on_key_down(cx.listener(move |this, event, window, cx| {
                this.pill_key(id, event, window, cx);
            }));
        let element = of_chrome(element, colors)
            .track_focus(&ui.pill_focus.clone().tab_stop(stop))
            .focus_visible(move |s| s.border_color(colors.text).shadow(ring(colors)))
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.))
            .pl(px(6.))
            .pr(px(1.))
            .rounded_full()
            .when_some(pill_ground(look, false, colors), |d, ground| d.bg(ground))
            .when_some(pill_ground(look, true, colors), |d, ground| {
                d.hover(move |s| s.bg(ground))
            })
            .when(docked, |d| d.border_color(colors.line_strong))
            .text_color(written.text);
        // Of one in the bar the pointer or the keyboard makes it easier to read.
        let title = div()
            .id("pill-title")
            .test_support()
            .flex_1()
            .min_w_0()
            .truncate()
            .when(docked && !has_keyboard, |d| {
                d.text_color(colors.faint)
                    .group_hover(PILL, move |s| s.text_color(colors.text))
            })
            .child(title);
        let element = element
            .on_hover(cx.listener(move |this, is_on_it: &bool, _, cx| {
                let is = this.pill_pointed == Some(id);
                if is != *is_on_it {
                    this.pill_pointed = is_on_it.then_some(id);
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, click: &ClickEvent, _, cx| {
                this.show_tab(id, click.modifiers().secondary(cx), cx)
            }))
            .on_aux_click(cx.listener(move |this, click: &ClickEvent, window, cx| {
                if click.is_middle_click() {
                    this.hold_pills();
                    this.close_tab_of(id, window, cx);
                }
            }))
            .children(self.icon_place(id, docked, colors))
            .child(title)
            .children(self.pill_sign(shows, colors))
            .child(close)
            .children(self.motion.pulse(id, now).map(|left| caught(left, colors)));
        Some(element.into_any_element())
    }

    /// Whose page tab `id` shows, before its title: the icon its site gives it, or the first letter of its host.
    /// A tab without a page has none. No sign of the browser's ever stands here: what does is a site's to
    /// choose.
    fn icon_place(&self, id: TabKey, docked: bool, colors: Colors) -> Option<AnyElement> {
        let host = self.tabs.tab(id)?.address()?.host();
        let host = host.strip_prefix("www.").unwrap_or(host);
        let letter = || {
            let letter: SharedString = host
                .chars()
                .take(1)
                .flat_map(char::to_uppercase)
                .collect::<String>()
                .into();
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .bg(colors.line)
                .text_size(px(10.))
                .font_weight(FontWeight::BOLD)
                .child(letter)
                .into_any_element()
        };
        let place = div()
            .id("pill-icon")
            .test_support()
            .flex_none()
            .size(px(ICON_PX));
        let place = place.when(docked, |d| d.opacity(0.75));
        let icon = self.site_icon(id).unwrap_or_else(letter);
        Some(place.child(icon).into_any_element())
    }

    /// The browser's signs on the pill that `shows` a tab, behind its title: the shield of one nothing of which
    /// goes to a service, and what goes on in one that is not on screen. The pill says so in words.
    fn pill_sign(&self, shows: &PillShows, colors: Colors) -> Vec<AnyElement> {
        let lock = || {
            let lock = div().id("pill-lock").test_support().flex_none();
            lock.child(icon(Icon::Shield { on: true }))
                .into_any_element()
        };
        let sign = |what| {
            let sign = div().id("pill-dot").test_support().flex_none();
            match what {
                Meanwhile::Asks => sign.size(px(8.)).rounded_full().bg(colors.text),
                Meanwhile::Failed => sign
                    .font_weight(FontWeight::BOLD)
                    .text_color(colors.error)
                    .child("!"),
                Meanwhile::Loads => sign
                    .size(px(8.))
                    .rounded_full()
                    .border(px(1.5))
                    .border_color(colors.faint),
                Meanwhile::Done => sign.size(px(5.)).rounded_full().bg(colors.faint),
            }
            .into_any_element()
        };
        let lock = shows.is_locked.then(lock).into_iter();
        lock.chain(shows.meanwhile.map(sign)).collect()
    }

    /// Whether the pointer, or the keyboard, is on the pill of tab `id`.
    pub(super) fn is_pointed_at(&self, id: TabKey, window: &Window) -> bool {
        let has_keyboard = |ui: &super::TabUi| ui.pill_focus.is_focused(window);
        self.pill_pointed == Some(id) || self.ui.get(&id).is_some_and(has_keyboard)
    }

    /// Shows tab `id`, as a click on its pill does ([`crate::desks::Desks::to_show`]), or `beside` what is
    /// on the stage.
    fn show_tab(&mut self, id: TabKey, beside: bool, cx: &mut Context<Self>) {
        self.set_engine_info(None, cx);
        // Its pill may have been scrolled away, and still be the last that was to be in sight.
        self.in_sight = None;
        let desks = self.tabs.desks();
        let mv = match beside {
            true => desks.to_show_beside(id),
            false => desks.to_show(id),
        };
        // The tab may have gone under a press: then there is nothing to do.
        let _ = self.apply_stage(mv, cx);
    }

    /// In a narrow window, the move that shows two squares of several instead of one, or one instead of
    /// two, and what its button shows and says.
    fn one_or_two(&self) -> Option<(StageMove, &'static str, &'static str)> {
        let mv = self.tabs.desks().one_or_two()?;
        let (text, says) = match mv {
            StageMove::SetMobileMode(MobileStageMode::TwoUpSplit) => {
                ("50/50", "Show two squares, one above the other")
            }
            _ => ("1-Up", "Show one square"),
        };
        Some((mv, text, says))
    }

    fn one_or_two_button(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let (_, text, says) = self.one_or_two()?;
        let button = chrome_button("mobile-mode", text, says, self.colors());
        let button = button.on_click(cx.listener(|this, _, _, cx| {
            if let Some((mv, ..)) = this.one_or_two() {
                let _ = this.apply_stage(mv, cx);
            }
        }));
        Some(button.into_any_element())
    }

    /// What brings the tabs in the bar on the stage, or gives the active square all of it, where either
    /// would do something.
    fn spread_button(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let (sign, says) = match self.tabs.desks().spread_or_solo()? {
            StageMove::Spread => (
                Icon::Spread,
                "Spread: bring the tabs in the bar on the stage",
            ),
            _ => (Icon::Alone, "Show the active square alone"),
        };
        let button = sign_button("spread", icon(sign), says, self.colors());
        let button = button.on_click(cx.listener(|this, _, _, cx| {
            if let Some(mv) = this.tabs.desks().spread_or_solo() {
                let _ = this.apply_stage(mv, cx);
            }
        }));
        Some(button.into_any_element())
    }
}

/// What a pill has for its ground that looks like `look`, with the pointer on it or not: nothing but that of the
/// bar while its tab is in the bar. The one place that says so.
fn pill_ground(look: PillLook, is_pointed_at: bool, colors: Colors) -> Option<Rgba> {
    let of_text = |a| Rgba { a, ..colors.text };
    match (look, is_pointed_at) {
        (PillLook::Docked, false) => None,
        (PillLook::Docked, true) => Some(colors.line),
        (PillLook::OnScreen, false) => Some(of_text(BESIDE_ACTIVE)),
        (PillLook::OnScreen, true) => Some(of_text(POINTED_AT)),
        (PillLook::Active, _) => Some(colors.text),
    }
}

/// What the pill of a tab that is not on screen says of `what` goes on there.
fn says(what: Meanwhile) -> &'static str {
    match what {
        Meanwhile::Asks => "Waits for a permission",
        Meanwhile::Failed => "Something went wrong",
        Meanwhile::Loads => "Loading",
        Meanwhile::Done => "Loaded since you saw it",
    }
}

/// What lies over the ends of a row of pills, scrolled with `scroll`, that hide something: they fade into the
/// bar there.
fn fades(scroll: ScrollHandle, colors: Colors) -> impl IntoElement {
    let paint = move |row: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
        let (offset, most) = (scroll.offset().x, scroll.max_offset().x);
        let clear = Rgba {
            a: 0.,
            ..colors.chrome
        };
        let width = px(FADE_PX).min(row.size.width);
        let mut fade = |from: Pixels, angle: f32| {
            let at = Bounds::new(point(from, row.top()), size(width, row.size.height));
            let [whole, clear] =
                [(colors.chrome, 0.), (clear, 1.)].map(|(color, at)| linear_color_stop(color, at));
            window.paint_quad(fill(at, linear_gradient(angle, whole, clear)));
        };
        // Nothing is hidden where only the room around the pills is.
        let around = px(ROW_PAD_PX + 1.);
        if -offset > around {
            fade(row.left(), 90.);
        }
        if most + offset > around {
            fade(row.right() - width, 270.);
        }
    };
    let fades = canvas(|_, _, _| (), paint);
    fades.absolute().top_0().left_0().size_full()
}

/// The line around a pill the keyboard has, at some distance: on the ground of one that is on screen
/// it could not be told from that.
fn ring(colors: Colors) -> Vec<BoxShadow> {
    let line = |color: Rgba, by: f32| {
        BoxShadow::new(px(0.), px(0.), Hsla::from(color)).spread_radius(px(by))
    };
    vec![line(colors.text, 2.), line(colors.chrome, 1.)]
}

/// The line around a pill that just caught its card, as strong as is `left` of the moment that shows it.
fn caught(left: f32, colors: Colors) -> impl IntoElement {
    let color = Rgba {
        a: colors.text.a * left,
        ..colors.text
    };
    // Around the border too. The row leaves its pills this much room.
    let out = -(1. + ROW_PAD_PX);
    let ring = div().absolute().inset(px(out));
    ring.rounded_full()
        .border(px(ROW_PAD_PX))
        .border_color(color)
}

fn tile(at: Bounds<Pixels>) -> TileRect {
    TileRect::new(
        f32::from(at.origin.x),
        f32::from(at.origin.y),
        f32::from(at.size.width),
        f32::from(at.size.height),
    )
}

/// Whether child `item` of what `scroll` is of can be seen whole, as they were in the last frame but where
/// it is scrolled to now.
fn is_in_sight(scroll: &ScrollHandle, item: usize) -> bool {
    let Some(item) = scroll.bounds_for_item(item) else {
        return false;
    };
    (item + scroll.offset()).is_contained_within(&scroll.bounds().dilate(px(ROUNDING_PX)))
}
