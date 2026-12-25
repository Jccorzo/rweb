//! The bar: the desks, the tabs of the one in front, and what brings them on the stage. It is above or
//! below the stage, or beside it as a rail ([`crate::desks::Desks::bar_edge`]).
//!
//! What a page chose of all that is here is its title, and that is an element of its own: the shield
//! of a locked tab, the dot of one that waits and the button that closes it are others beside it, so no
//! title can draw one. To who cannot see it a pill is called by the title alone, and what the signs mean is
//! its description.
//!
//! The row of pills is one stop of Tab, and has keys of its own ([`crate::desks::RowKey`]).

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::{
    AccessibleAction, AnyElement, App, AvailableSpace, Bounds, BoxShadow, ClickEvent, Context,
    Hsla, KeyDownEvent, MouseButton, Orientation, Pixels, Rgba, Role, ScrollHandle, SharedString,
    TestSupportExt as _, Window, canvas, div, px, rgba, size,
};

use super::BrowserWindow;
use super::theme::{
    BAR_PX, Colors, Icon, RAIL_PX, chrome_button, does, icon, of_chrome, sign_button,
};
use crate::bsp::TileRect;
use crate::desks::{DockEdge, MobileStageMode, RowKey, StageMove};
use crate::tabs::Meanwhile;
use crate::web::TabKey;

/// How high a pill is, and how wide at most in a bar, in pixels. In a rail it is as wide as that.
const PILL_PX: f32 = 28.0;
const PILL_WIDE_PX: f32 = 190.0;

/// How far the pills are apart, and how much room there is around the row of them for a line around one, in
/// pixels.
const ROW_GAP_PX: f32 = 6.0;
const ROW_PAD_PX: f32 = 2.0;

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
    /// Where in the row it is.
    at: usize,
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
    /// Its tabs, and in a bar how wide the pill of each is. In a rail all are as large as each other.
    pills: Vec<(TabKey, f32)>,
}

/// What a pill shows, and of which tab. How wide it is hangs on that alone.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PillShows {
    tab: TabKey,
    title: SharedString,
    is_locked: bool,
    meanwhile: Option<Meanwhile>,
}

/// What a pill is made on.
trait Pill: StatefulInteractiveElement + Styled + ParentElement + IntoElement {}
impl<E: StatefulInteractiveElement + Styled + ParentElement + IntoElement> Pill for E {}

/// How wide the pill of a tab is in a bar, and what that was found for.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PillWidth {
    shows: PillShows,
    /// How many pixels of the screen one of the window's is: it ends at a whole one of those.
    scale: f32,
    width: f32,
}

impl PillShows {
    /// What the signs on it say, in the browser's words and apart from the title.
    fn signs(&self) -> Option<String> {
        let locked = self.is_locked.then_some("Locked").into_iter();
        let signs: Vec<&str> = locked.chain(self.meanwhile.map(says)).collect();
        (!signs.is_empty()).then(|| signs.join(". "))
    }
}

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
        let shows = tabs.iter().filter_map(|tab| self.pill_shows(*tab));
        let shows: Vec<PillShows> = shows.collect();
        self.measure_pills(&shows, edge.is_side(), window, cx);
        let pill = |(shows, (tab, width)): (&PillShows, &(TabKey, f32))| {
            let told = self.pill_as_told(shows, cx);
            if far.contains(tab) {
                let room = told.flex_none().h(px(PILL_PX));
                let room = room.when(!edge.is_side(), |d| d.w(px(*width)));
                return Some(room.into_any_element());
            }
            self.render_pill(told, shows, *tab == stop, edge.is_side(), now, cx)
        };
        let pills = shows.iter().zip(&self.row_was.pills).filter_map(pill);
        let pills: Vec<AnyElement> = pills.collect();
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
            .children(pills);
        let line = div().absolute().bg(colors.line);
        let bar = div()
            .id("bar")
            .test_support()
            .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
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
                    .p(px(ROW_PAD_PX)),
                line.top_0().bottom_0().w(px(1.)),
            ),
            false => (
                bar.w_full()
                    .h(px(BAR_PX))
                    .flex_row()
                    .items_center()
                    .px(px(8.)),
                row.min_w_0()
                    .flex_row()
                    .overflow_x_scroll()
                    .p(px(ROW_PAD_PX)),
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
        let new_tab = sign_button("new-tab", "+", "New tab", colors)
            .on_click(cx.listener(|this, _, window, cx| this.new_tab(window, cx)));
        bar.child(self.render_desks(cx))
            .child(row)
            .child(new_tab)
            .child(div().flex_1())
            .children(self.one_or_two_button(cx))
            .children(self.spread_button(cx))
            .child(line)
            .child(self.note_places(far))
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

    /// Notes where the bar this is the last child of is in this frame, and its pills. One that is `far` out
    /// of sight ([`BrowserWindow::far_pills`]) is not made: there is nothing to see in its place, but that
    /// has its size, so that the row is as long as with it. If it shows after all, the row was scrolled far
    /// at once: then the pill is there with the next frame.
    fn note_places(&self, far: BTreeSet<TabKey>) -> impl IntoElement + use<> {
        let (places, scroll) = (self.places.clone(), self.bar_scroll.clone());
        let row: Vec<TabKey> = self.row_was.pills.iter().map(|(tab, _)| *tab).collect();
        let note = move |bar: Bounds<Pixels>, window: &mut Window, _: &mut App| {
            let (row_at, offset) = (scroll.bounds(), scroll.offset());
            let at = |(n, tab)| Some((tab, scroll.bounds_for_item(n)? + offset));
            let pills: Vec<_> = row.into_iter().enumerate().filter_map(at).collect();
            let shows =
                |(tab, at): &(TabKey, Bounds<Pixels>)| far.contains(tab) && at.intersects(&row_at);
            if pills.iter().any(shows) {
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

    /// What the pill of tab `id` shows of it: nothing before the first frame of the window that has the tab.
    fn pill_shows(&self, id: TabKey) -> Option<PillShows> {
        let tab = self.tabs.tab(id).filter(|_| self.ui.contains_key(&id))?;
        Some(PillShows {
            tab: id,
            title: tab.title().into(),
            is_locked: self.tabs.desks().is_locked(id),
            meanwhile: self.tabs.meanwhile(id),
        })
    }

    /// Knows how wide each pill of a row that `shows` these will be in this frame, before the row is laid
    /// out: also one far out of sight. So the row can be scrolled in this same frame by what it grew before
    /// what shows of it ([`BrowserWindow::keep_in_place`]).
    fn measure_pills(
        &mut self,
        shows: &[PillShows],
        rail: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut pills = Vec::with_capacity(shows.len());
        for shows in shows {
            let width = match rail {
                true => 0.,
                false => self.pill_width(shows, window, cx),
            };
            pills.push((shows.tab, width));
        }
        let was = std::mem::replace(&mut self.row_was, Row { rail, pills });
        self.keep_in_place(&was);
    }

    /// How wide the pill is in a bar that `shows` this. It is laid out for that by itself, once for what it
    /// shows.
    fn pill_width(
        &mut self,
        shows: &PillShows,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> f32 {
        let scale = window.scale_factor();
        let known = self
            .ui
            .get(&shows.tab)
            .and_then(|ui| ui.pill_width.as_ref());
        if let Some(known) = known.filter(|known| known.shows == *shows && known.scale == scale) {
            return known.width;
        }
        let alone = div().id("measured");
        let Some(mut pill) = self.render_pill(alone, shows, false, false, Duration::ZERO, cx)
        else {
            return 0.;
        };
        let room = size(AvailableSpace::MaxContent, AvailableSpace::MaxContent);
        let width = f32::from(pill.layout_as_root(room, window, cx).width);
        if let Some(ui) = self.ui.get_mut(&shows.tab) {
            ui.pill_width = Some(PillWidth {
                shows: shows.clone(),
                scale,
                width,
            });
        }
        width
    }

    /// Has what shows of the row stay where it is, whatever came, went, or got wider or narrower before that
    /// since the last frame, which `was` the row then: the row is scrolled by as much. One that shows and is
    /// closed leaves its place to the next one.
    fn keep_in_place(&self, was: &Row) {
        let (scroll, now) = (&self.bar_scroll, &self.row_was);
        let mut offset = scroll.offset();
        let edge = scroll.bounds().left() - px(ROUNDING_PX);
        let shows = |at: &usize| {
            let pill = scroll.bounds_for_item(*at);
            pill.is_some_and(|pill| pill.left() + offset.x >= edge)
        };
        let Some(first) = (0..was.pills.len()).find(shows) else {
            return;
        };
        let place = |(tab, _): &(TabKey, f32)| now.pills.iter().position(|(t, _)| t == tab);
        let Some(is) = was.pills[first..].iter().find_map(place) else {
            return;
        };
        let length = |pills: &[(TabKey, f32)]| -> f32 {
            pills.iter().map(|(_, width)| width + ROW_GAP_PX).sum()
        };
        let grew = length(&now.pills[..is]) - length(&was.pills[..first]);
        // Most often it is the same sum, to the last bit.
        if !was.rail && !now.rail && grew != 0. {
            offset.x -= px(grew);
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
            let dot = div()
                .id("desk-dot")
                .test_support()
                .h(px(6.))
                .w(px(if desk == front { 16. } else { 6. }))
                .rounded_full()
                .bg(match desk == front {
                    true => colors.text,
                    false => colors.line_strong,
                });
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
                .h(px(24.))
                .px(px(2.))
                .flex()
                .flex_none()
                .items_center()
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

    /// The pill that `shows` a tab, and is `told` to who cannot see it: also whether the tab is on screen,
    /// and at `now` whether the pill just caught its card. Tab goes to it if it is the `stop` of the row.
    fn render_pill(
        &self,
        told: impl Pill,
        shows: &PillShows,
        stop: bool,
        rail: bool,
        now: Duration,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let desks = self.tabs.desks();
        let (id, title) = (shows.tab, shows.title.clone());
        let ui = self.ui.get(&id)?;
        let active = id == self.active_id();
        let look = match desks.is_on_screen(id) {
            true if active => PillLook::Active,
            true => PillLook::OnScreen,
            false => PillLook::Docked,
        };
        let colors = self.colors();
        // A pill whose tab is on screen has the colour of the text for its ground, and on that the colours
        // of the other look.
        let inverted = self.look.inverted().colors();
        let written = match look {
            PillLook::Docked => colors,
            PillLook::OnScreen | PillLook::Active => inverted,
        };
        let pill = ui.pill_focus.clone().tab_stop(stop);
        let close = sign_button(("pill-close", id), "×", "Close tab", written)
            .aria_description(title.clone())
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
            .size(px(18.))
            .rounded_full()
            .when(!active, |d| {
                d.opacity(0.)
                    .group_hover(PILL, |s| s.opacity(1.))
                    .focus_visible(move |s| s.opacity(1.).border_color(written.text))
            });
        let close = does(
            close,
            cx.listener(move |this, _, window, cx| this.close_tab_of(id, window, cx)),
        );
        let element = told
            .group(PILL)
            .on_key_down(cx.listener(move |this, event, window, cx| {
                this.pill_key(id, event, window, cx);
            }));
        let element = of_chrome(element, colors)
            .track_focus(&pill)
            .focus_visible(move |s| s.border_color(colors.text).shadow(ring(colors)))
            .relative()
            .flex_none()
            .h(px(PILL_PX))
            // The column of a rail makes it as wide as itself.
            .when(!rail, |d| d.max_w(px(PILL_WIDE_PX)))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.))
            .pl(px(11.))
            .pr(px(4.))
            .rounded_full()
            // Of its own, for it is measured outside of the bar.
            .text_size(px(12.));
        let element = match look {
            PillLook::Docked => element
                .border_color(colors.line)
                .hover(move |s| s.bg(colors.line)),
            PillLook::OnScreen => {
                let ground = move |a| Rgba { a, ..colors.text };
                element
                    .bg(ground(BESIDE_ACTIVE))
                    .hover(move |s| s.bg(ground(POINTED_AT)))
            }
            PillLook::Active => element.bg(colors.text),
        };
        let element = element
            .text_color(written.text)
            .on_click(cx.listener(move |this, click: &ClickEvent, _, cx| {
                this.show_tab(id, click.modifiers().secondary(cx), cx)
            }))
            .on_aux_click(cx.listener(move |this, click: &ClickEvent, window, cx| {
                if click.is_middle_click() {
                    this.close_tab_of(id, window, cx);
                }
            }))
            .children(shows.is_locked.then(locked_sign))
            .children(shows.meanwhile.map(|what| dot(what, colors)))
            .child(
                div()
                    .id("pill-title")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(title),
            )
            .child(close)
            .children(self.motion.pulse(id, now).map(|left| caught(left, colors)));
        Some(element.into_any_element())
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

/// Before the title of a tab nothing of which goes to a service. Its pill says so in words.
fn locked_sign() -> impl IntoElement {
    div()
        .id("pill-lock")
        .test_support()
        .flex_none()
        .child(icon(Icon::Shield { on: true }))
}

/// What the pill of a tab that is not on screen says of `what` goes on there.
fn says(what: Meanwhile) -> &'static str {
    match what {
        Meanwhile::Asks => "Waits for a permission",
        Meanwhile::Loads => "Loading",
    }
}

/// Before the title of a tab that is not on screen, while something goes on there. Its pill says so in
/// words.
fn dot(what: Meanwhile, colors: Colors) -> impl IntoElement {
    let color = match what {
        Meanwhile::Asks => colors.text,
        Meanwhile::Loads => colors.line_strong,
    };
    div()
        .id("pill-dot")
        .test_support()
        .flex_none()
        .size(px(6.))
        .rounded_full()
        .bg(color)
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
