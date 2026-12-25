//! The stage: the squares of the desk in front, where each is, and what follows from a move of it.
//!
//! Every tab, square and desk moves through [`BrowserWindow::apply_stage`]. It needs no window: what
//! does is made by the next frame. Where the squares are is worked out from the window's size and
//! never measured, so the first frame after a move is right, and what is dragged is told what it is over
//! before there is one. The bar has its room at its edge first ([`BrowserWindow::bar_and_room`]), and
//! nothing else takes it from the window.

use gpui_kit::component::window_paddings;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Decorations, DispatchPhase, HitboxBehavior, MouseDownEvent, Pixels,
    TestSupportExt as _, Window, canvas, div, px, rgba,
};

use super::BrowserWindow;
use super::about::asks;
use super::gestures::{DRAGGED_OPACITY, GOING_OPACITY};
use super::theme::{
    ASKING_PX, BAR_PX, DEVTOOLS_PX, FIND_PX, FRAME_PX, HEADER_PX, INK, PAGE_TEXT_PX, PAPER, RAIL_PX,
};
use super::tile::page_area_reporter;
use crate::bsp::{StageFrameMode, StageLayout, TileRect};
use crate::desks::{DockEdge, StageEffect, StageMove, StageRefused};
use crate::tab::BrowserTab;
use crate::web::TabKey;

/// Where a square is on the stage.
#[derive(Clone, Copy)]
enum Place {
    /// One of several, with a frame: there. The page gives way to the rows above it, and then they do.
    Framed(TileRect),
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
struct Before {
    on_screen: Vec<TabKey>,
    front: Option<TabKey>,
}

impl BrowserWindow {
    /// Makes a move of the stage, and has all that hangs on it follow: the pages and web views of the
    /// tabs, and what runs for them. A move that is refused changes nothing.
    pub fn apply_stage(
        &mut self,
        mv: StageMove,
        cx: &mut Context<Self>,
    ) -> Result<(), StageRefused> {
        if let StageMove::Close(tab) = &mv {
            // Its history is kept, to have the tab again.
            self.before_leaving(*tab, cx);
        }
        let before = Before {
            on_screen: self.tabs.desks().on_screen(),
            front: self.front(),
        };
        let effects = self.tabs.apply(mv)?;
        self.carry_out(effects, before, cx);
        Ok(())
    }

    /// What is left to the window of a move that was made.
    fn carry_out(&mut self, effects: Vec<StageEffect>, before: Before, cx: &mut Context<Self>) {
        for effect in effects {
            match effect {
                StageEffect::Closed { tab, .. } => {
                    // What ran for it ends now, not with the next frame.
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

    /// Whether the squares on screen are framed, or the one there is goes from edge to edge.
    pub(super) fn is_framed(&self) -> bool {
        self.tabs.desks().frame_mode(self.drag.pulls()) == StageFrameMode::FramedTiles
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
        let stage = |room: TileRect| match self.is_framed() {
            true => self.above_drawer(room),
            false => room,
        };
        let (with, without) = (stage(below_find(rest)), stage(rest));
        !self.tabs.find_gives_way(with, without, ASKING_PX)
    }

    /// How high the devtools drawer is while the squares are framed: it gives way in a short window,
    /// so that half of what the rows above leave is the squares', whose toolbars and prompts are the
    /// user's to reach.
    pub(super) fn drawer_px(&self, window: &Window) -> f32 {
        self.drawer_in(self.bar_and_room(window).1)
    }

    fn drawer_in(&self, room: TileRect) -> f32 {
        if self.devtools.is_open() {
            DEVTOOLS_PX.min(room.h / 2.0)
        } else {
            0.0
        }
    }

    /// Where the stage is in the window while the squares are framed: all of it but the bar, the find
    /// row and the devtools drawer.
    pub(super) fn stage_rect(&self, window: &Window) -> TileRect {
        self.above_drawer(self.bar_and_room(window).1)
    }

    fn above_drawer(&self, room: TileRect) -> TileRect {
        let h = (room.h - self.drawer_in(room)).max(0.0);
        TileRect { h, ..room }
    }

    /// Where the squares on screen are in the window, as last drawn, and the gutters between them: what
    /// [`crate::desks::Desks::carry`] is asked with. One square alone may be less high than this says, for
    /// its rows keep their room in a short window.
    pub fn stage_layout(&self) -> &StageLayout {
        &self.layout
    }

    /// Where in the window the squares on screen and the gutters between them are now.
    pub(super) fn layout_now(&self, window: &Window) -> StageLayout {
        let stage = self.stage_rect(window);
        self.tabs.desks().layout(stage, self.drag.pulls())
    }

    /// Where in the window the square of tab `id` is, while it is on screen.
    pub(super) fn square_rect(&self, id: TabKey, window: &Window) -> Option<TileRect> {
        self.layout_now(window).rects.get(&id).copied()
    }

    /// How wide and high the page area of tab `id` is in this frame, with nothing but the header above it.
    pub(super) fn page_size(&self, id: TabKey) -> (f32, f32) {
        let square = self.layout.rects.get(&id).copied().unwrap_or_default();
        let frame = if self.is_framed() {
            2.0 * FRAME_PX
        } else {
            0.0
        };
        (square.w - frame, (square.h - frame - HEADER_PX).max(0.0))
    }

    /// The squares on screen, each in its place.
    pub(super) fn render_stage(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let stage = self.stage_rect(window);
        let framed = self.is_framed();
        self.layout = self.layout_now(window);
        // How high the stage can be at all, which the one square on it can not be more than.
        let most = px(self.bar_and_room(window).1.h);
        let mut pages = Vec::new();
        for id in self.tabs.desks().on_screen() {
            if let Some(rect) = self.layout.rects.get(&id) {
                let at = TileRect::new(rect.x - stage.x, rect.y - stage.y, rect.w, rect.h);
                let place = match framed {
                    true => Place::Framed(at),
                    false => Place::Alone { width: at.w, most },
                };
                pages.push((id, place, self.render_page(id, window, cx)));
            }
        }
        // What the pages show now is searched before the browser's rows say what was found.
        self.search_stage(cx);
        self.go_after_frame(window, cx);
        let squares: Vec<AnyElement> = pages
            .into_iter()
            .map(|(id, place, page)| self.render_square(id, place, page, window, cx))
            .collect();
        div()
            .id("stage")
            .test_support()
            .bg(self.colors().stage)
            .on_any_mouse_down(cx.listener(Self::ground_pressed))
            .relative()
            .flex_1()
            .map(|d| match framed {
                true => d.min_h_0().overflow_hidden(),
                // Never less high than the rows of the one square, for the drawer gives way to them, but
                // where the window is.
                false => d.flex().flex_col().max_h(most),
            })
            .children(squares)
            .children(self.render_gutters(stage, cx))
            .into_any_element()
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
        let width = match place {
            Place::Framed(at) => at.w - 2.0 * FRAME_PX,
            Place::Alone { width, .. } => width,
        };
        let prompt = self.render_prompt(id, width, window, cx);
        let focus = self.ui.get(&id);
        let focus = focus.map(|ui| (ui.square_focus.clone(), ui.page_focus.clone()));
        let (square, area) = focus.unzip();
        let web = self.tabs.tab(id).map(|tab| {
            let web = self.tabs.web().clone();
            page_area_reporter(web, tab.web_key(), active)
        });
        div()
            .id(("square", id))
            .test_support()
            .when_some(square, |d, focus| d.track_focus(&focus))
            .when(self.is_dragged(id), |d| d.opacity(DRAGGED_OPACITY))
            .when(self.is_going(id), |d| d.opacity(GOING_OPACITY))
            .map(|d| match place {
                Place::Alone { most, .. } => d.relative().flex_1().max_h(most),
                Place::Framed(at) => d
                    .absolute()
                    .overflow_hidden()
                    .left(px(at.x))
                    .top(px(at.y))
                    .w(px(at.w))
                    .h(px(at.h))
                    .border(px(FRAME_PX))
                    .border_color(colors.line),
            })
            .flex()
            .flex_col()
            .children(self.render_header(id, width, cx))
            .children(prompt)
            .children(self.render_grants(id, cx))
            .children(self.render_notice(id, cx))
            .child(
                div()
                    .id("page")
                    .test_support()
                    .when_some(area, |d, focus| d.track_focus(&focus))
                    .relative()
                    .flex_1()
                    // Whatever is in it: a long page makes no square higher.
                    .flex_basis(px(0.))
                    .min_h_0()
                    .overflow_hidden()
                    .bg(rgba(PAPER))
                    .text_color(rgba(INK))
                    .text_size(px(PAGE_TEXT_PX))
                    .child(page)
                    .children(web)
                    .children(self.asks_for(id).then(|| asks(id, cx))),
            )
            .child(presses(cx, move |w, window, cx| {
                w.square_pressed(id, window, cx)
            }))
            .into_any_element()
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
