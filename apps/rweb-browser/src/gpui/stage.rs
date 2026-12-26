//! The stage: the squares of the desk in front, where each is, and what follows from a move of it.
//!
//! Every tab, square and desk moves through [`BrowserWindow::apply_stage`], but for what opens for a query,
//! an address or a link ([`BrowserWindow::opened`]). What is left to the window of either is
//! [`BrowserWindow::carry_out`]'s. None of it needs a window: what does is made by the next frame. Where the
//! squares go is worked out from the window's size and never measured, so the first frame after a move is
//! right, and what is dragged is told what it is over before there is one. The bar has its room at its edge
//! first ([`BrowserWindow::bar_and_room`]), and nothing else takes it from the window.
//!
//! What moves is [`StageMotion`]'s, by the one time each frame is drawn for ([`BrowserWindow::clock`]).
//! A square on its way is drawn where it is by then, and what is in it as large as it will be once it
//! is there: a page is laid out once for each move of its square, and keeps its place. A tab on its way
//! between the bar and the stage is a card over everything, and its square is not drawn. So nothing
//! has the keyboard focus in it meanwhile, and no web view shows. While nothing moves no frame is
//! asked for.
//!
//! What lies over something else for a moment is what the user sees there, so nothing that is under it
//! hears of the pointer: a square on its way keeps presses from the one it crosses, and a card from all
//! of the stage.

use std::collections::BTreeSet;
use std::time::Duration;

use gpui_kit::component::window_paddings;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, BorderStyle, Bounds, Context, Decorations, DispatchPhase, Div, HitboxBehavior,
    MouseDownEvent, Pixels, Rgba, Role, ScrollHandle, TestSupportExt as _, Window, canvas, div,
    fill, point, px, quad, rgba, size, transparent_black,
};

use super::BrowserWindow;
use super::about::asks;
use super::gestures::{DRAGGED_OPACITY, GOING_OPACITY};
use super::scroll::PageScrolls;
use super::theme::{
    ASKING_PX, BAR_PX, Colors, DEVTOOLS_PX, FIND_PX, HEADER_PX, INK, PAGE_TEXT_PX, PAPER, RAIL_PX,
    on_paper,
};
use super::tile::{PAGE_PAD_PX, page_area_reporter};
use super::typed::LINE_PX as TYPED_PX;
use crate::bsp::{StageFrameMode, StageLayout, TILE_BORDER_PX, TILE_RADIUS_PX, TileRect};
use crate::desks::{Described, DockEdge, StageEffect, StageMove, StageRefused};
use crate::flight::{FlightDir, Flyer, StageMotion, TileLook};
use crate::tab::BrowserTab;
use crate::tabs::{Holds, Moved};
use crate::web::TabKey;

/// How far the dots of the stage are apart, in pixels.
const DOTS_PX: f32 = 20.0;

/// How far around a square its frame paints the ground of the stage over what is beside its corners, in pixels.
const AROUND_PX: f32 = 6.0;

/// Where a square is on the stage.
#[derive(Clone, Copy)]
enum Place {
    /// There, with a frame. The page gives way to the rows above it, and then they do.
    Framed {
        /// Where the square is on the stage, and how round.
        at: TileLook,
        /// How it will be there: what is in it is as large as that.
        to: TileLook,
        /// Whether any square on the stage is on its way: then this one may lie over another.
        moving: bool,
    },
    /// All of it, without a frame. The page gives way where the window is short, then the devtools
    /// drawer, and the rows only when they are higher than all the bar leaves of the window.
    Alone {
        /// How wide the stage is.
        width: f32,
        /// How high it can be.
        most: Pixels,
    },
}

/// The stage before a move, to tell what the move changed.
pub(super) struct Before {
    on_screen: Vec<TabKey>,
    front: Option<TabKey>,
    /// The tab the user asks to see with the move ([`StageMove::asks_for`]).
    asked_for: Option<TabKey>,
}

/// The stage of a frame ([`BrowserWindow::settle_stage`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct StageWas {
    /// Where it was in the window.
    stage: TileRect,
    /// The room it had with what is below it.
    room: TileRect,
    /// The devtools drawer was one of these.
    has_drawer: bool,
}

impl BrowserWindow {
    /// Makes a move of the stage, and has all that hangs on it follow: the pages and web views of the
    /// tabs, and what runs for them. A move that is refused changes nothing. What changes its place
    /// is on its way there from the next frame on ([`BrowserWindow::is_moving`]).
    pub fn apply_stage(
        &mut self,
        mv: StageMove,
        cx: &mut Context<Self>,
    ) -> Result<(), StageRefused> {
        self.make_move(mv, false, cx)
    }

    /// The same for a move that puts a tab where the user drops it with the pointer: one that takes the place
    /// of the only page is seen to go there from the bar.
    pub fn apply_dropped(
        &mut self,
        mv: StageMove,
        cx: &mut Context<Self>,
    ) -> Result<(), StageRefused> {
        self.make_move(mv, true, cx)
    }

    fn make_move(
        &mut self,
        mv: StageMove,
        dropped: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), StageRefused> {
        if let StageMove::Close(tab) = &mv {
            // Its history is kept, to have the tab again.
            self.before_leaving(*tab, cx);
        }
        let before = Before {
            asked_for: mv.asks_for(),
            ..self.before()
        };
        let by_itself = mv.opens_by_itself();
        let moved = match cx.reduce_motion() {
            true => self.tabs.apply_at_once(mv)?,
            false => self.tabs.apply_flying(mv, dropped)?,
        };
        let mut effects = moved.effects.iter();
        let opened = effects.any(|e| matches!(e, StageEffect::Opened(_)));
        let comes = moved.to_desk;
        self.carry_out(moved, before, cx);
        // The user is asked what is to be there, on a desk they come to that has nothing but an empty tab,
        // and when they closed the last one. Not while they drag a tab there, which is what is to be there,
        // nor while find is open: the keyboard is in its row, or was put elsewhere by them. An overlay that is
        // there is not taken away for it. A smoke run has its URLs.
        let comes = comes || by_itself && opened;
        let is_open = self.find_is_open() || self.overlay.is_some();
        let is_free = !self.drag.is_moving() && !is_open && self.smoke.is_none();
        if comes && is_free && self.tabs.has_nothing() {
            self.open_composer(cx);
        }
        Ok(())
    }

    /// The stage as it is, for [`BrowserWindow::carry_out`] after a move of it.
    pub(super) fn before(&self) -> Before {
        Before {
            on_screen: self.tabs.desks().on_screen(),
            front: self.front(),
            asked_for: None,
        }
    }

    /// Has the tabs that are `left` in the place of those there are, in a window that just started, and all
    /// that hangs on that follow, as after any move that brings squares on the stage.
    pub(super) fn begin_with(&mut self, left: Described<Holds>, cx: &mut Context<Self>) {
        self.tabs.have_again(left, &self.services.registry);
        // Nothing of it was there.
        let before = Before {
            on_screen: Vec::new(),
            front: None,
            asked_for: None,
        };
        self.carry_out(Moved::default(), before, cx);
    }

    /// What is left to the window of a move that was made.
    pub(super) fn carry_out(&mut self, moved: Moved, before: Before, cx: &mut Context<Self>) {
        if moved.to_desk {
            // What moved is not on the stage in front, and nothing goes on over that. No web view is hidden
            // for a flight any more either: those of the tabs on screen are all that can be.
            self.flyers.clear();
            self.motion = StageMotion::default();
        }
        for (tab, direction) in moved.flights {
            self.flyers.push(Flyer {
                tab,
                direction,
                pill: self.pill_place(tab),
            });
        }
        for effect in moved.effects {
            match effect {
                StageEffect::Closed { tab, .. } => {
                    // Nothing moves for it any more, and what ran for it ends now, not with the next frame.
                    self.set_down(tab);
                    self.work.remove(&tab);
                    self.send_departures(cx);
                }
                StageEffect::Navigate { tab, link } => {
                    self.navigate_with(tab, cx, |t| Some(t.open_link(link)));
                }
                StageEffect::Reopened { tab, .. } => {
                    self.navigate_with(tab, cx, BrowserTab::reopen);
                }
                StageEffect::Opened(_)
                | StageEffect::OpenedInBar(_)
                | StageEffect::MovedToDesk { .. }
                | StageEffect::FlyToStage(_)
                | StageEffect::FlyToBar(_)
                | StageEffect::AutoDocked(_)
                | StageEffect::LockChanged { .. } => {}
            }
        }
        self.drag.desk_changed(self.tabs.desks().current());
        let on_screen = self.tabs.desks().on_screen();
        let came = on_screen.iter().filter(|t| !before.on_screen.contains(t));
        for tab in came.clone() {
            // One that an earlier run of the browser left loads when it is on screen first, whatever brings
            // it there. But a search is asked only when the user asks to see that very tab, or loads it.
            let registry = &self.services.registry;
            let is_asked_for = before.asked_for == Some(*tab);
            let asks = !is_asked_for && self.tabs.asks_a_search(*tab, registry).is_some();
            if !asks && self.tabs.tab(*tab).is_some_and(BrowserTab::waits) {
                self.navigate_with(*tab, cx, BrowserTab::reopen);
            }
        }
        let went = before.on_screen.iter().filter(|t| !on_screen.contains(t));
        for ui in went.clone().filter_map(|tab| self.ui.get(tab)) {
            // Its document, or its scene, hears no release while it is not drawn.
            ui.document.update(cx, |d, cx| d.end_drag(cx));
            if let Some((_, scene)) = &ui.scene {
                scene.update(cx, |s, cx| s.end_drag(cx));
            }
        }
        let changed: Vec<TabKey> = came.chain(went).copied().collect();
        for tab in changed {
            // The timers of a page wait while its tab is not on screen, and go on once it is.
            self.await_due(tab, cx);
            // A document hears a button let go only while it is drawn.
            if let Some(ui) = self.ui.get(&tab) {
                ui.document.update(cx, |d, cx| d.end_drag(cx));
            }
        }
        let front = self.front();
        if front != before.front {
            self.refocus = true;
            if front.is_none() || self.native_focus() != front {
                self.release_native_focus();
            }
        }
        let desks = self.tabs.desks();
        if self.overlay.as_ref().is_some_and(|o| !o.is_there(desks)) {
            self.set_overlay(None, cx);
        }
        self.look_at_answers();
        self.sync_overlays();
        cx.notify();
    }

    /// The active tab, while it is on screen: the one the user sees, and types to. The active tab of
    /// a desk with an empty stage is one in the bar.
    pub(super) fn front(&self) -> Option<TabKey> {
        let desks = self.tabs.desks();
        let active = desks.current().active();
        active.filter(|tab| desks.is_on_screen(*tab))
    }

    // --- What moves ----------------------------------------------------------------------------

    /// How long the window is there: the one clock of all that moves on its stage.
    pub(super) fn clock(&self, cx: &App) -> Duration {
        let now = cx.background_executor().now();
        now.saturating_duration_since(self.began)
    }

    /// Whether anything on the stage, or between it and the bar, is on its way to its place, or the ring of a
    /// pill that caught a card still shows. A frame is asked for after each one for as long.
    pub fn is_moving(&self, cx: &App) -> bool {
        !self.flyers.is_empty() || self.motion.is_moving(self.clock(cx))
    }

    /// The tabs in the air, and those that will be with the next frame.
    fn flying(&self) -> Vec<TabKey> {
        let begin = self.flyers.iter().map(|flyer| flyer.tab);
        self.motion.flying().chain(begin).collect()
    }

    /// Whether tab `id` is between the bar and the stage. Its square is not drawn then.
    pub(super) fn in_the_air(&self, id: TabKey) -> bool {
        self.flying().contains(&id)
    }

    /// Whether the square of tab `id` is drawn.
    pub(super) fn is_drawn(&self, id: TabKey) -> bool {
        self.tabs.desks().is_on_screen(id) && !self.in_the_air(id)
    }

    /// The user goes to something in the square of tab `id` with the keyboard. One that is on its way to
    /// the stage is there at once, or what is typed next would go nowhere.
    pub(super) fn call_down(&mut self, id: TabKey) {
        if self.in_the_air(id) && self.tabs.desks().is_on_screen(id) {
            self.set_down(id);
        }
    }

    /// The card of tab `id` was pressed over the stage. One that comes there is there at once, and its square
    /// the active one; the press does nothing else. One that goes to the bar goes on.
    fn card_pressed(&mut self, id: TabKey, window: &mut Window, cx: &mut Context<Self>) {
        window.prevent_default();
        if self.tabs.desks().is_on_screen(id) {
            self.set_down(id);
            self.landed(id, window);
            // It is a square.
            let _ = self.apply_stage(StageMove::Focus(id), cx);
        }
    }

    /// Ends the flight of `tab`: it is where it flew to.
    fn set_down(&mut self, tab: TabKey) {
        self.flyers.retain(|flyer| flyer.tab != tab);
        self.motion.set_down(tab);
        self.tabs.landed(tab);
    }

    /// Tab `tab` landed on the stage: its web view shows once its square was drawn, and the active square
    /// has the focus again, unless the user went to something else meanwhile. The window had it for the
    /// time there was no square.
    pub(super) fn landed(&mut self, tab: TabKey, window: &Window) {
        self.tabs.landed(tab);
        if self.front() == Some(tab) && self.focus.is_focused(window) {
            self.refocus = true;
        }
    }

    /// Has everything on the stage go where it belongs by now: once per frame, with all that was sent off
    /// since the last one, and before anything asks which squares are drawn. What is another stage (the
    /// window was resized, the drawer opened, the bar is elsewhere) is no move of the squares: they are
    /// in their places on it at once, and so is what was in the air. So is everything while the user wants
    /// nothing to move.
    pub(super) fn settle_stage(&mut self, now: Duration, window: &Window, cx: &App) {
        let stage = self.stage_rect(window);
        let was = self.stage_was.replace(StageWas {
            stage,
            room: self.bar_and_room(window).1,
            has_drawer: self.devtools.is_open(),
        });
        let is = self.stage_was;
        // The strip below the stage comes and goes with the conversations on it. When it does with a move
        // that sends squares on their way, that is part of the move, and they go to where they are then.
        let moves_with_it = |was: StageWas| {
            let with = StageWas { stage, ..was };
            !self.flyers.is_empty() && Some(with) == is
        };
        let is_same = was.is_some_and(|was| was.stage == stage || moves_with_it(was));
        let at_once = !is_same || cx.reduce_motion();
        if at_once {
            for tab in self.flying() {
                self.set_down(tab);
                self.landed(tab, window);
            }
        }
        // Before the squares go on: one that landed goes on from there. What is in the bar shows nowhere
        // else, so there is nothing to do for that.
        for (tab, way) in self.motion.land(now) {
            if way == FlightDir::ToStage {
                self.landed(tab, window);
            }
        }
        let desks = self.tabs.desks();
        self.layout = desks.layout(stage, self.drag.pulls());
        // One whose square does not show any more by now does not fly, and no web view waits for that:
        // it is not on screen.
        let flyers = std::mem::take(&mut self.flyers);
        self.motion.settle(
            &self.layout,
            self.frame_mode().radius(),
            // What the user drags a gutter from is where the squares are.
            at_once || self.drag.resizes(),
            &flyers,
            desks.bar_edge(),
            now,
        );
        // The row of pills may be scrolled since a card left for one.
        for tab in self.flying() {
            self.motion.pill_is_at(tab, self.pill_place(tab));
        }
        let on_screen = self.tabs.desks().on_screen();
        let crossing = self.motion.crossing(now);
        for tab in &on_screen {
            let shows = self.may_show_web_view(*tab, &crossing);
            self.tabs.hold_web_view(*tab, !shows);
        }
        let rests = |tab| {
            let (at, to) = self.look_of(tab, now)?;
            (at == to).then_some((tab, at.rect))
        };
        // Under an overlay nothing of them is in sight.
        let on_screen = on_screen.into_iter().filter(|_| self.overlay.is_none());
        let rest = on_screen.filter_map(rests).collect();
        self.note_prompts(now, &rest);
    }

    /// Whether the web view of tab `tab`, which is on screen, may show: its square is drawn, and none of those
    /// that are `crossing`. A web view is above all that the window draws, so there it would be over the header
    /// of another square, or a prompt.
    fn may_show_web_view(&self, tab: TabKey, crossing: &BTreeSet<TabKey>) -> bool {
        !crossing.contains(&tab) && !self.in_the_air(tab)
    }

    /// How square `id` is drawn at `now`, and how it will be when it is in its place; `None` while its tab
    /// is in the air.
    fn look_of(&self, id: TabKey, now: Duration) -> Option<(TileLook, TileLook)> {
        if self.in_the_air(id) {
            return None;
        }
        let to = TileLook {
            rect: *self.layout.rects.get(&id)?,
            radius: self.frame_mode().radius(),
        };
        Some((self.motion.square(id, now)?, to))
    }

    /// The tab whose web view has the keyboard focus, as far as that is known.
    pub(super) fn native_focus(&self) -> Option<TabKey> {
        let generation = self.native.as_ref()?.focused()?;
        self.tabs.tab_of_surface(generation)
    }

    /// Makes the square active whose web view has the keyboard focus. A click in a web view is the
    /// platform's: the window is not told of it, so this is asked before a key is acted on, whenever a
    /// web view sent something, and as the pointer is over what the window draws again.
    pub(super) fn adopt_native_focus(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.native_focus()
            && tab != self.active_id()
            && self.tabs.desks().is_on_screen(tab)
        {
            let _ = self.apply_stage(StageMove::Focus(tab), cx);
        }
    }

    /// Tells the stage how wide the window is, when that changed.
    pub(super) fn fit(&mut self, window: &Window, cx: &mut Context<Self>) {
        let width = window_rect(window).w;
        if self.width != Some(width) {
            self.width = Some(width);
            // It is never refused.
            let _ = self.apply_stage(StageMove::Resized(width), cx);
        }
    }

    /// Whether the squares on screen have frames where they go to, or the one there is goes from edge to
    /// edge.
    pub(super) fn has_frames(&self) -> bool {
        self.frame_mode() == StageFrameMode::FramedTiles
    }

    /// How the squares on screen are framed, with one alone in a frame too while something is pulled over the
    /// stage.
    fn frame_mode(&self) -> StageFrameMode {
        self.tabs.desks().frame_mode(self.drag.pulls())
    }

    /// Whether the squares on screen are drawn with frames at `now`, where they are worked out to be. Else
    /// the one there is goes from edge to edge, and is as high as its rows need. It has a frame too on its
    /// way there.
    pub(super) fn is_framed(&self, now: Duration) -> bool {
        let there = |id| self.look_of(id, now).is_some_and(|(at, to)| at == to);
        self.has_frames() || !self.tabs.desks().on_screen().into_iter().all(there)
    }

    /// Where the bar is in the window, at its edge ([`crate::desks::Desks::bar_edge`]), and the room that
    /// it, and the row of find while that has one, leave to the stage and to what is below that.
    pub(super) fn bar_and_room(&self, window: &Window) -> (TileRect, TileRect) {
        let (bar, rest) = self.bar_and_rest(window);
        let room = match self.find_has_row(window) {
            true => below_find(rest),
            false => rest,
        };
        (bar, room)
    }

    /// Where the bar is in the window, and all of the rest.
    fn bar_and_rest(&self, window: &Window) -> (TileRect, TileRect) {
        bar_at(window_rect(window), self.tabs.desks().bar_edge())
    }

    /// Whether find has its row: while it is open, but where that takes from a page that asks for
    /// something the room to be answered in ([`crate::tabs::Tabs::find_gives_way`]).
    pub(super) fn find_has_row(&self, window: &Window) -> bool {
        if !self.find_is_open() {
            return false;
        }
        let (_, rest) = self.bar_and_rest(window);
        // The drawer gives way to the prompt of one square alone.
        let stage = |room: TileRect| match self.has_frames() {
            true => self.above_drawer(room),
            false => room,
        };
        let (with, without) = (stage(below_find(rest)), stage(rest));
        !self.tabs.find_gives_way(with, without, ASKING_PX)
    }

    /// How high the devtools drawer is: it gives way in a short window, and to the comparison, so that half
    /// of what the rows above leave is the squares', whose headers and prompts are the user's to reach. The
    /// rows of a square that is alone take more of it still where they are higher than that half.
    pub(super) fn drawer_px(&self, window: &Window) -> f32 {
        self.drawer_in(self.bar_and_room(window).1)
    }

    fn drawer_in(&self, room: TileRect) -> f32 {
        if self.devtools.is_open() {
            DEVTOOLS_PX.min(room.h / 2.0 - self.comparison_in(room))
        } else {
            0.0
        }
    }

    /// Where the stage is in the window: all of it but the bar, the find row, the comparison and the devtools
    /// drawer ([`BrowserWindow::drawer_px`]).
    pub(super) fn stage_rect(&self, window: &Window) -> TileRect {
        self.above_drawer(self.bar_and_room(window).1)
    }

    fn above_drawer(&self, room: TileRect) -> TileRect {
        let below = self.comparison_in(room) + self.drawer_in(room);
        let h = (room.h - below).max(0.0);
        TileRect { h, ..room }
    }

    /// Where the squares on screen are in the window, or are on their way to, as of the last frame, and the
    /// gutters between them: what [`crate::desks::Desks::carry`] is asked with. One square alone is higher
    /// than this says where the devtools drawer is open in a window so low that the rows above the page
    /// need more than half of what the bar leaves: then the drawer gives way to them.
    pub fn stage_layout(&self) -> &StageLayout {
        &self.layout
    }

    /// Where in the window the squares on screen and the gutters between them go to now.
    pub(super) fn layout_now(&self, window: &Window) -> StageLayout {
        let stage = self.stage_rect(window);
        self.tabs.desks().layout(stage, self.drag.pulls())
    }

    /// Where in the window the square of tab `id` goes to, while it is on screen.
    pub(super) fn square_rect(&self, id: TabKey, window: &Window) -> Option<TileRect> {
        self.layout_now(window).rects.get(&id).copied()
    }

    /// How wide and high the page area of tab `id` is in this frame, with nothing but the header above it.
    pub(super) fn page_size(&self, id: TabKey) -> (f32, f32) {
        let square = self.layout.rects.get(&id).copied().unwrap_or_default();
        let frame = 2.0 * border_px(self.frame_mode().radius());
        (square.w - frame, (square.h - frame - HEADER_PX).max(0.0))
    }

    /// Where in the window the header of square `id` is at `now`, while the square is drawn.
    pub(super) fn header_rect(&self, id: TabKey, now: Duration) -> Option<TileRect> {
        let (at, to) = self.look_of(id, now)?;
        let (rect, frame) = (at.rect, border_px(to.radius));
        let wide = rect.w.min(to.rect.w) - 2.0 * frame;
        Some(TileRect::new(
            rect.x + frame,
            rect.y + frame,
            wide,
            HEADER_PX,
        ))
    }

    /// The pages of the squares that are drawn at `now`.
    pub(super) fn render_pages(
        &mut self,
        now: Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<(TabKey, AnyElement)> {
        let mut pages = Vec::new();
        for id in self.tabs.desks().on_screen() {
            if let Some((at, to)) = self.look_of(id, now) {
                if let Some(ui) = self.ui.get(&id) {
                    ui.overs.moves(at != to);
                }
                pages.push((id, self.render_page(id, window, cx)));
            }
        }
        // What the pages show now is searched before the browser's rows say what was found.
        self.search_stage(cx);
        self.go_after_frame(window, cx);
        self.await_look(cx);
        pages
    }

    /// The squares with these `pages`, each where it is at `now`, on the ground of the stage.
    pub(super) fn render_stage(
        &mut self,
        pages: Vec<(TabKey, AnyElement)>,
        now: Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let stage = self.stage_rect(window);
        let framed = self.is_framed(now);
        let colors = self.colors();
        // How high the stage can be at all, which the one square on it can not be more than.
        let most = px(self.bar_and_room(window).1.h);
        let looks = |(id, page): (TabKey, AnyElement)| Some((id, self.look_of(id, now)?, page));
        let drawn: Vec<_> = pages.into_iter().filter_map(looks).collect();
        let moving = drawn.iter().any(|(_, (at, to), _)| at != to);
        let mut squares = Vec::new();
        for (id, (at, to), page) in drawn {
            // Both from the corner of the stage: they are the same once the square is there.
            let [at, to] = [at, to].map(|look| {
                let at = look.rect;
                let rect = TileRect::new(at.x - stage.x, at.y - stage.y, at.w, at.h);
                TileLook { rect, ..look }
            });
            let place = match framed {
                true => Place::Framed { at, to, moving },
                false => Place::Alone {
                    width: at.rect.w,
                    most,
                },
            };
            squares.push(self.render_square(id, place, page, window, cx));
        }
        div()
            .id("stage")
            .test_support()
            .on_any_mouse_down(cx.listener(Self::ground_pressed))
            .bg(colors.stage)
            .relative()
            .flex_1()
            .map(|d| match framed {
                true => {
                    let is_empty = self.tabs.desks().on_screen().is_empty();
                    let empty = is_empty.then(|| [dots(colors), empty_stage(colors)]);
                    let empty = empty.into_iter().flatten();
                    d.min_h_0().overflow_hidden().children(empty)
                }
                // Never less high than the rows of the one square, for the drawer gives way to them, but
                // where the window is.
                false => d.flex().flex_col().max_h(most),
            })
            // They are beside the squares, but where one crosses them on its way.
            .children(self.render_gutters(stage, cx))
            .children(squares)
            .into_any_element()
    }

    /// The ground of the page of tab `id`, where it has one of its own ([`crate::tab::PageOutput::ground`]). A
    /// scene has it once it was drawn. One that says none may still paint all it is on: then it is what it
    /// painted in the corner its square gives way at.
    fn ground_of(&self, id: TabKey, cx: &App) -> Option<Rgba> {
        let ui = self.ui.get(&id)?;
        let Some((_, scene)) = &ui.scene else {
            return ui.ground.map(rgba);
        };
        let [.., b, g, r, a] = *scene.read(cx).image()?.as_bytes(0)? else {
            return None;
        };
        Some(rgba(ui.ground.unwrap_or(u32::from_be_bytes([r, g, b, a]))))
    }

    /// What there is beside the page of tab `id` where its square is larger than that, on its way: the page
    /// as if it went on, without what is on it. That is its ground, and paper around that as far as an
    /// interactive page has some.
    fn beside_page(&self, id: TabKey, cx: &App) -> Option<impl IntoElement + use<>> {
        let page = self.ui.get(&id).and_then(|ui| ui.scrolls.clone());
        let pad = self.text_size(id).length(PAGE_PAD_PX);
        let beside = page_ground(self.ground_of(id, cx)?, page, pad, pad);
        Some(beside.left_0().w_full())
    }

    /// The same within the page area of tab `id`: there the page goes on over the paper at its right. Not
    /// under the page, whose ground may let through what is under it.
    fn beside_page_within(&self, id: TabKey, cx: &App) -> Option<impl IntoElement + use<>> {
        let page = self.ui.get(&id)?.scrolls.clone()?;
        let pad = self.text_size(id).length(PAGE_PAD_PX);
        let beside = page_ground(self.ground_of(id, cx)?, Some(page), pad, 0.);
        Some(beside.right_0().w(px(pad)))
    }

    /// The square of tab `id`: the rows of the browser about it, and its `page`. Its id never says how the
    /// squares lie, so that what GPUI keeps of a page by its id stays when the stage changes.
    fn render_square(
        &mut self,
        id: TabKey,
        place: Place,
        page: AnyElement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = self.colors();
        let active = id == self.active_id();
        let is_pointed_at = self.is_pointed_at(id, window);
        let (width, height) = match place {
            Place::Framed { to, .. } => {
                let frame = 2.0 * border_px(to.radius);
                (to.rect.w - frame, to.rect.h - frame)
            }
            Place::Alone { width, most } => (width, f32::from(most)),
        };
        let wider = matches!(place, Place::Framed { at, to, .. } if at.rect.w > to.rect.w);
        let mut rows = self.rows_above(id, (width, height), window, cx);
        // Before the page, for what is told of the conversation there.
        let footer = self.render_footer(id, width, window, cx);
        let question = self.ui.get(&id).and_then(|ui| ui.question.as_ref());
        let foot = question.filter(|_| footer.is_some());
        let foot = foot.map(|question| question.foot.clone());
        rows.push(self.page_area(id, page, wider, cx));
        rows.extend(footer);
        let focus = self.ui.get(&id).map(|ui| ui.square_focus.clone());
        let square = div()
            .id(("square", id))
            .test_support()
            .when_some(focus, |d, focus| d.track_focus(&focus))
            .when(self.is_dragged(id), |d| d.opacity(DRAGGED_OPACITY))
            .when(self.is_going(id), |d| d.opacity(GOING_OPACITY));
        let square = match place {
            Place::Alone { most, .. } => square
                .relative()
                .flex_1()
                .max_h(most)
                .flex()
                .flex_col()
                .children(rows),
            Place::Framed { at, to, moving } => {
                let inset = px(border_px(at.radius));
                let column = div()
                    .absolute()
                    // The column is as the square will be, frame and all, from the corner it has now.
                    .left(-inset)
                    .top(-inset)
                    .w(px(to.rect.w))
                    .h(px(to.rect.h))
                    .p(px(border_px(to.radius)))
                    .flex()
                    .flex_col()
                    .children(rows);
                let rows = div()
                    .absolute()
                    .inset(inset)
                    .overflow_hidden()
                    // What the column leaves of a square on its way looks as if it went on.
                    .bg(rgba(PAPER))
                    .children((at != to).then(|| self.beside_page(id, cx)).flatten())
                    .children((at != to).then(|| header_ground(colors)))
                    .children(foot.filter(|_| at != to).map(|at| foot_ground(at, colors)))
                    .child(column);
                let line = match active {
                    _ if is_pointed_at => colors.text,
                    true => colors.active,
                    false => colors.line,
                };
                square
                    .absolute()
                    // The pointer is on this one, and on none under it.
                    .when(moving, |d| d.occlude())
                    .left(px(at.rect.x))
                    .top(px(at.rect.y))
                    .w(px(at.rect.w))
                    .h(px(at.rect.h))
                    .child(rows)
                    .child(frame(at.radius, colors.stage, line))
            }
        };
        square
            .child(presses(cx, move |w, window, cx| {
                w.square_pressed(id, window, cx)
            }))
            .into_any_element()
    }

    /// The browser's rows above the page of tab `id`, in a square `width` pixels wide and `height` high
    /// inside of its frame: the header first, and then what is to be answered before what is only to be read.
    fn rows_above(
        &mut self,
        id: TabKey,
        (width, height): (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let header = self.render_header(id, width, window, cx);
        // What Enter does with an address that is typed stands right below that.
        let typed = self.render_typed(id, cx);
        let left = height - HEADER_PX - typed.as_ref().map_or(0.0, |_| TYPED_PX);
        let prompt = self.render_prompt(id, (width, left), window, cx);
        let mut rows = vec![header, typed, prompt];
        rows.push(self.render_trouble(id, cx));
        rows.push(self.render_grants(id, window, cx));
        rows.push(self.render_notice(id, window, cx));
        rows.into_iter().flatten().collect()
    }

    /// The part of a square below those rows, with the `page` of tab `id`: `wider` than that while the square
    /// becomes narrower.
    fn page_area(
        &self,
        id: TabKey,
        page: AnyElement,
        wider: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let web = self.tabs.tab(id).map(|tab| {
            let web = self.tabs.web().clone();
            page_area_reporter(web, tab.web_key(), id == self.active_id())
        });
        let focus = self.ui.get(&id).map(|ui| ui.page_focus.clone());
        div()
            .id("page")
            .test_support()
            .when_some(focus, |d, focus| d.track_focus(&focus))
            .relative()
            .flex_1()
            // Whatever is in it: a long page makes no square higher.
            .flex_basis(px(0.))
            .min_h_0()
            .overflow_hidden()
            .bg(rgba(PAPER))
            .text_color(rgba(INK))
            .text_size(px(self.text_size(id).length(PAGE_TEXT_PX)))
            .children(wider.then(|| self.beside_page_within(id, cx)).flatten())
            .child(page)
            .children(web)
            .children(self.asks_for(id).then(|| asks(id, cx)))
            .into_any_element()
    }

    /// The cards of the tabs that are between the bar and the stage at `now`: each a sheet of paper that
    /// says which tab it is. They are over all of the window, and nothing on them can be used. Over the
    /// stage a card keeps the pointer from what is under it ([`BrowserWindow::card_pressed`]); over the
    /// bar it does not, for it begins and ends on a pill, and a second click there is for that.
    pub(super) fn render_cards(
        &self,
        now: Duration,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let stage = self.stage_rect(window);
        let window = window_rect(window);
        let place = |d: Div, at: TileRect| {
            let d = d.absolute().w(px(at.w)).h(px(at.h));
            d.left(px(at.x - window.x)).top(px(at.y - window.y))
        };
        let colors = on_paper();
        let card = |id: TabKey| {
            let (pose, tab) = (self.motion.flight(id, now)?, self.tabs.tab(id)?);
            let badge = self.badge_of(id).map(|badge| {
                div()
                    .flex_none()
                    .px(px(5.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(colors.line_strong)
                    .text_size(px(11.))
                    .child(badge.shown(tab.is_reached()))
            });
            let title = div()
                .id("card-title")
                .test_support()
                .min_w_0()
                .truncate()
                .child(tab.title());
            let line = div()
                .h(px(pose.rect.h.min(HEADER_PX)))
                .px(px(11.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .children(badge)
                .child(title);
            let over = pose.rect.common(stage).map(|part| {
                let press = cx.listener(move |w, _, window, cx| w.card_pressed(id, window, cx));
                place(div(), part).occlude().on_any_mouse_down(press)
            });
            let card = place(div(), pose.rect)
                .id(("card", id))
                .test_support()
                .overflow_hidden()
                .rounded(px(pose.radius))
                .opacity(pose.opacity)
                .bg(rgba(PAPER))
                .border_1()
                .border_color(colors.line)
                .text_color(rgba(INK))
                .text_size(px(12.))
                .child(line)
                .into_any_element();
            let over = over.map(IntoElement::into_any_element);
            Some([Some(card), over])
        };
        let cards = self.motion.flying().filter_map(card);
        cards.flatten().flatten().collect()
    }

    /// Any button of the pointer was pressed on the square of tab `id`, before what is under it
    /// hears of it: the square is the active one from now on, with the focus where it was in it, or
    /// where its page wanted it meanwhile, until what was pressed takes it.
    pub(super) fn square_pressed(
        &mut self,
        id: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if id != self.active_id() && self.apply_stage(StageMove::Focus(id), cx).is_ok() {
            self.give_focus(id, window, cx);
            if let Some(frame) = self.interactive_page(id) {
                self.follow_focus(id, &frame, window, cx);
            }
        }
    }

    /// Every page area has its place in the frame that is made: the web views show there, if nothing lies
    /// over the squares.
    fn pages_are_placed(&mut self, cx: &mut Context<Self>) {
        self.unplaced = false;
        self.sync_overlays();
        self.web_view_has_it_again(cx);
    }

    /// Any button of the pointer was pressed on what the window draws, after the square it is on
    /// heard of it. That is outside of every web view (AppKit gives clicks on a web view to the web
    /// view): the keyboard focus comes back.
    pub(super) fn pressed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_native_focus();
        self.tip_sent_away(cx);
        // One on an overlay is outside of nothing that a page has open.
        if self.overlay.is_none() {
            self.page_pressed(window, cx);
        }
    }
}

/// Draws nothing. As a child of the window that comes after the squares, it tells the window in each frame
/// that they are placed.
pub(super) fn when_placed(cx: &mut Context<BrowserWindow>) -> impl IntoElement + use<> {
    let view = cx.weak_entity();
    canvas(
        move |_, _, cx| {
            let _ = view.update(cx, |w, cx| w.pages_are_placed(cx));
        },
        |_, (), _, _| (),
    )
    .absolute()
}

/// Lies over all of the element it is the last child of, takes no room and nothing of the pointer
/// from what is under it, and has `heard` hear of every press there before that does: also on a
/// dialog, a menu or a popover of a page, whose element keeps presses from those around it.
fn presses<F>(cx: &mut Context<BrowserWindow>, heard: F) -> impl IntoElement + use<F>
where
    F: Fn(&mut BrowserWindow, &mut Window, &mut Context<BrowserWindow>) + 'static,
{
    let view = cx.weak_entity();
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, over, window, _| {
            window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && over.is_hovered(window) {
                    let _ = view.update(cx, |w, cx| heard(w, window, cx));
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Where the bar is in the window `all` at `edge`, a row or a rail at a side, and the room it leaves.
pub(super) fn bar_at(all: TileRect, edge: DockEdge) -> (TileRect, TileRect) {
    edge.cut(all, if edge.is_side() { RAIL_PX } else { BAR_PX })
}

/// What the find row, at the top of `rest`, leaves of it.
fn below_find(rest: TileRect) -> TileRect {
    let row = FIND_PX.min(rest.h);
    TileRect::new(rest.x, rest.y + row, rest.w, rest.h - row)
}

/// How wide the border of a square is whose corners have this `radius`: it comes and goes with them.
fn border_px(radius: f32) -> f32 {
    TILE_BORDER_PX * radius / TILE_RADIUS_PX
}

/// What makes the element it is in, which is a rectangle to its corners, a square with corners of
/// `radius` pixels and a border in the colour `line`: it paints the `stage` over what is outside of
/// them.
fn frame(radius: f32, stage: Rgba, line: Rgba) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |square, (), window, _| {
            if radius <= 0.0 {
                return;
            }
            let (radius, border) = (px(radius), px(border_px(radius)));
            let mut paint = |grown: Pixels, color: Rgba| {
                window.paint_quad(quad(
                    square.dilate(grown),
                    radius + grown,
                    transparent_black(),
                    border + grown,
                    color,
                    BorderStyle::Solid,
                ));
            };
            // Below the border too, for that lets through what is under it.
            paint(px(AROUND_PX), stage);
            paint(px(0.), line);
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The `ground` of a page as if it went on over all of this but `sides` pixels at either side: as high as
/// `page`, one that scrolls and has `pad` pixels of paper around it, or else all of it.
fn page_ground(
    ground: Rgba,
    page: Option<PageScrolls>,
    pad: f32,
    sides: f32,
) -> impl Styled + IntoElement + use<> {
    let ground = canvas(
        |_, _, _| (),
        move |all, (), window, _| {
            // By what this frame laid out: the page was before this is painted.
            let part = page.map_or(all, |page| {
                let (pad, (top, bottom)) = (px(pad), page.page_span());
                let from = point(all.left() + px(sides), top + pad);
                let to = point(all.right() - px(sides), bottom - pad);
                Bounds::from_corners(from, to).intersect(&all)
            });
            window.paint_quad(fill(part, ground));
        },
    );
    ground.absolute().top_0().h_full()
}

/// What the header of a square stands on, for as long as that is wider than the header.
fn header_ground(colors: Colors) -> impl IntoElement {
    div()
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h(px(HEADER_PX))
        .bg(colors.header)
        .border_b_1()
        .border_color(colors.line_strong)
}

/// What the rows below a conversation stand on, which were drawn at `foot`: the same, and down to the end.
fn foot_ground(foot: ScrollHandle, colors: Colors) -> impl IntoElement {
    let ground = canvas(
        |_, _, _| (),
        move |all, (), window, _| {
            // By what this frame laid out: they were before this is painted.
            let top = foot.bounds().top();
            let below = Bounds::from_corners(point(all.left(), top), all.bottom_right());
            let line = Bounds::new(below.origin, size(all.size.width, px(1.)));
            window.paint_quad(fill(below.intersect(&all), colors.chrome));
            window.paint_quad(fill(line.intersect(&all), colors.line));
        },
    );
    ground.absolute().top_0().left_0().size_full()
}

/// The ground of a stage with nothing on it: a dot every [`DOTS_PX`] pixels. They are what is left of lines
/// across it between bands of its own colour that go down: that takes a box for each line and band, and not
/// one for each dot.
fn dots(colors: Colors) -> AnyElement {
    let ground = canvas(
        |_, _, _| (),
        move |stage, (), window, _| {
            let (w, h) = (f32::from(stage.size.width), f32::from(stage.size.height));
            let mut paint = |x: f32, y: f32, w: f32, h: f32, color: Rgba| {
                let at = stage.origin + point(px(x), px(y));
                window.paint_quad(fill(Bounds::new(at, size(px(w), px(h))), color));
            };
            let dots = |length: f32| {
                let dots = (0u16..).map(|n| DOTS_PX * (f32::from(n) + 0.5));
                dots.take_while(move |at| at + 1.0 + DOTS_PX / 2.0 <= length)
            };
            for y in dots(h) {
                paint(0.0, y, w, 1.0, colors.dots);
            }
            let mut from = 0.0;
            for x in dots(w) {
                paint(from, 0.0, x - from, h, colors.stage);
                from = x + 1.0;
            }
            paint(from, 0.0, w - from, h, colors.stage);
        },
    );
    let ground = ground.absolute().top_0().left_0().size_full();
    ground.into_any_element()
}

/// What a stage with nothing on it says.
fn empty_stage(colors: Colors) -> AnyElement {
    const SAYS: &str = "No page is open on this desk. Press a tab in the bar to show it.";
    let says = div().id("stage-empty").test_support().role(Role::Status);
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p(px(24.))
        .text_size(px(14.))
        .text_color(colors.text)
        .child(says.aria_label(SAYS).child(SAYS))
        .into_any_element()
}

/// Where in the window its content is: all of it, or what is inside the shadow and the frame where
/// the window draws those itself.
pub(super) fn window_rect(window: &Window) -> TileRect {
    let size = window.viewport_size();
    let insets = window_paddings(window);
    let tiling = match window.window_decorations() {
        Decorations::Server => None,
        Decorations::Client { tiling } => Some(tiling),
    };
    // The frame's border is one pixel wide, and there is none at an edge that touches another
    // window or the screen's.
    let border = |tiled: fn(&gpui_kit::Tiling) -> bool| match &tiling {
        Some(tiling) if !tiled(tiling) => 1.0,
        _ => 0.0,
    };
    let left = f32::from(insets.left) + border(|t| t.left);
    let top = f32::from(insets.top) + border(|t| t.top);
    let right = f32::from(insets.right) + border(|t| t.right);
    let bottom = f32::from(insets.bottom) + border(|t| t.bottom);
    let room = |all: Pixels, taken: f32| (f32::from(all) - taken).max(0.0);
    TileRect::new(
        left,
        top,
        room(size.width, left + right),
        room(size.height, top + bottom),
    )
}
