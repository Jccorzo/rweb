//! What the pointer does with the stage: it drags tabs, squares, the bar and the gutters, and a double
//! click arranges the squares.
//!
//! What a drag is and what comes of it is [`crate::drag`]'s to say. The window tells it where the pointer
//! is and where everything is, makes the moves it answers with, and draws what is dragged over all that
//! it draws besides.
//!
//! An element that something is dragged by hears the press alone ([`grabs`]). Where the pointer goes
//! then, and the release, the window's last child hears ([`ears`]), wherever that is and before anything
//! else: a fast hand is gone from the element before the next frame, and the element may be gone too. It
//! hears the two buttons of the mouse that go back and forward as well, which are for the square they are
//! pressed on, whatever it draws there. And a press ends the typing of an address, unless what it is on
//! says otherwise: the field itself, and the buttons that open an overlay.

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, ClickEvent, Context, DispatchPhase, HitboxBehavior, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, NavigationDirection, Pixels, Point, Rgba, SharedString,
    TestSupportExt as _, Window, anchored, canvas, div, point, px, rgba,
};

use super::BrowserWindow;
use super::stage::{bar_at, window_rect};
use super::theme::{INK, PAPER, on_paper};
use crate::about::About;
use crate::bsp::{Gutter, SplitAxis, TileRect};
use crate::commands::StageCommand;
use crate::desks::StageMove;
use crate::drag::{
    GOES_TO_BAR, Grab, Ground, Over, Press, Released, StageDrag, label_in, out_of_the_way,
};
use crate::tab::{BrowserTab, Nav};
use crate::urlbar::Typing;
use crate::web::TabKey;

/// How far the card of a dragged tab is from the pointer, in pixels: what is under the pointer can be
/// seen.
const CARD_OFF_PX: f32 = 12.0;

/// How wide that card is at most, and how high, in pixels.
const CARD_PX: f32 = 220.0;
const CARD_HIGH_PX: f32 = 30.0;

/// How much ink lies over the place that something goes to.
const MARKED_ALPHA: f32 = 0.12;

/// How high what is said there is, in pixels, and how wide it is taken for at most by what keeps off it.
const SAID_PX: f32 = 28.0;
const SAID_WIDE_PX: f32 = 150.0;

/// How much of a square that is being dragged can be seen where it was.
pub(super) const DRAGGED_OPACITY: f32 = 0.35;

/// How much can be seen of one that goes to the bar for what is dragged.
pub(super) const GOING_OPACITY: f32 = 0.45;

/// What the user drags something by.
#[derive(Clone, Debug)]
pub(super) enum Handle {
    /// The pill of this tab in the bar.
    Pill(TabKey),
    /// The header of this square.
    Header(TabKey),
    /// The address in the header of this square, which a click opens.
    Address(TabKey),
    /// The bar, where nothing else is on it.
    Bar,
    /// A gutter.
    Gutter(Gutter),
}

/// What it matters for whether two clicks in a row were both on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Twice {
    /// The header of this square.
    Header(TabKey),
    /// The stage, where no square is.
    Ground,
    /// The button that closes this tab.
    Close(TabKey),
    /// The one that locks this square.
    Lock(TabKey),
    /// What is said of this square, below the conversation of that one.
    Chip { square: TabKey, reader: TabKey },
}

/// What is known of the pointer besides what it drags ([`StageDrag`]).
#[derive(Debug, Default)]
pub(super) struct Pointer {
    /// Something was dragged since the left button was pressed. Its release is no click then, whatever
    /// became of the drag.
    dragged: bool,
    /// How many presses there were, of any button.
    presses: u64,
    /// What was pressed last of what [`Twice`] names, and with which press.
    last: Option<(Twice, u64)>,
    /// The press on one of these buttons came right after one on something else, which may have brought it
    /// there.
    stray: bool,
    /// The tabs whose address is typed no more after the press under way, if that is beside it.
    leaves: Vec<TabKey>,
    /// What was typed on screen when that press began. The line below the header stays until the release, for
    /// without it the page would move from under the pointer, and nothing would be clicked.
    pub(super) typed: Vec<(TabKey, Typing)>,
    /// The tab whose web view had the keyboard until that press.
    pub(super) web: Option<TabKey>,
    /// That press is on a button that opens an overlay, which gives the keyboard back when it closes.
    opens: bool,
    /// What the right button is being pressed on, where that has a menu ([`super::about`]).
    pub(super) asks: Option<About>,
}

impl Pointer {
    /// Whether the press before the one under way was on `on`.
    fn was_before(&self, on: Twice) -> bool {
        self.last
            .is_some_and(|(what, press)| what == on && press + 1 == self.presses)
    }

    /// Whether it was on a button that closes a tab.
    fn closed_before(&self) -> bool {
        self.last
            .is_some_and(|(on, press)| matches!(on, Twice::Close(_)) && press + 1 == self.presses)
    }

    /// How many presses in a row were on `on`, with the one under way, where the platform counts
    /// `count`. The one before may have been on something else, which was gone after it.
    fn clicks(&mut self, on: Twice, count: usize) -> usize {
        let before = self.last.replace((on, self.presses));
        match before {
            Some((what, press)) if what == on && press + 1 == self.presses => count,
            _ => 1,
        }
    }
}

/// Has a press on `element` take hold of what is dragged by `handle`. A button in it is no handle.
pub(super) fn grabs<E: InteractiveElement>(
    element: E,
    handle: Handle,
    cx: &Context<BrowserWindow>,
) -> E {
    element.on_any_mouse_down(
        cx.listener(move |w, event, window, cx| w.grabbed(&handle, event, window, cx)),
    )
}

/// Lies over all of the window, as its last child, takes no room and nothing of the pointer from what is
/// under it, and has the window hear of every press, of where the pointer goes and of every release before
/// anything else does. What belongs to a drag goes no further: whatever was pressed is not clicked then.
///
/// It is there in every frame, for press, moves and release can come without one in between.
pub(super) fn ears(cx: &mut Context<BrowserWindow>) -> impl IntoElement + use<> {
    let view = cx.weak_entity();
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, over, window, _| {
            let (moved, released) = (view.clone(), view.clone());
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && over.is_hovered(window) {
                    let _ = view.update(cx, |w, cx| w.pointer_pressed(event, window, cx));
                }
            });
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && let Ok(true) = moved.update(cx, |w, cx| w.pointer_moved(event, window, cx))
                {
                    cx.stop_propagation();
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && let Ok(true) =
                        released.update(cx, |w, cx| w.pointer_released(event, window, cx))
                {
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

impl BrowserWindow {
    /// Runs `f` on what is dragged and on where everything is now.
    pub(super) fn over_ground<R>(
        &mut self,
        window: &Window,
        f: impl FnOnce(&mut StageDrag, &Ground<'_>) -> R,
    ) -> R {
        let ground = Ground {
            window: window_rect(window),
            bar: self.bar_and_room(window).0,
            stage: self.stage_rect(window),
            desks: self.tabs.desks(),
        };
        f(&mut self.drag, &ground)
    }

    /// Does `f`, which uncovers the squares and may move them. When it does, the web views show again with
    /// the next frame, which places them: until then they would lie where their squares were.
    pub(super) fn uncover<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let covered = self.overlays() > 0;
        let before = self.tabs.desks().clone();
        self.unplaced = covered;
        let done = f(self);
        self.unplaced = covered && *self.tabs.desks() != before;
        self.sync_overlays();
        done
    }

    /// A button of the pointer was pressed on `handle`, or on a button that is on it. Neither takes the
    /// focus from where it is, and only the left one drags.
    fn grabbed(
        &mut self,
        handle: &Handle,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A button heard of the press first, and had it leave the focus.
        let is_on_button = window.default_prevented();
        self.chrome_pressed(window, cx);
        if let (Handle::Pill(tab), MouseButton::Right) = (handle, event.button) {
            cx.stop_propagation();
            self.opener_pressed();
            return self.show_about(About::Tab(*tab), event.position, cx);
        }
        if is_on_button {
            return;
        }
        // The bar is not dragged by a pill on it.
        cx.stop_propagation();
        if let Handle::Address(tab) = handle {
            self.address_pressed(*tab);
        }
        if event.button != MouseButton::Left {
            return;
        }
        let desk = self.tabs.desks().current();
        let count = event.click_count;
        let (grab, clicks) = match handle {
            Handle::Pill(tab) => {
                let docked = !desk.is_on_stage(*tab);
                (Grab::Pill { tab: *tab, docked }, count)
            }
            Handle::Header(tab) => {
                let clicks = self.pointer.clicks(Twice::Header(*tab), count);
                (Grab::Square(*tab), clicks)
            }
            // The first click opens it, so there is no second.
            Handle::Address(tab) => (Grab::Square(*tab), 1),
            Handle::Bar => (Grab::Bar, count),
            Handle::Gutter(gutter) => {
                let (gutter, squares) = (gutter.clone(), desk.squares());
                (Grab::Gutter { gutter, squares }, count)
            }
        };
        let back = self.drag.press(Press {
            grab,
            at: at(event.position),
            clicks,
            secondary: event.modifiers.secondary(cx),
        });
        self.drag_changed(back, cx);
    }

    /// A button of the pointer was pressed on the stage. Where no square is, that leaves the focus where it
    /// is, and a double click spreads the squares evenly, or brings those in the bar on an empty stage.
    pub(super) fn ground_pressed(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = at(event.position);
        let squares = self.layout_now(window).rects;
        if squares.values().any(|r| r.contains(at)) {
            return;
        }
        self.chrome_pressed(window, cx);
        if event.button != MouseButton::Left
            || self.pointer.clicks(Twice::Ground, event.click_count) != 2
        {
            return;
        }
        let command = match squares.is_empty() {
            true => StageCommand::Spread,
            false => StageCommand::Balance,
        };
        // Nothing may wait in the bar, and a narrow window shows its squares even anyway.
        if let Some(even) = self.stage_move(command, window) {
            let _ = self.apply_stage(even, cx);
        }
    }

    /// A button of the pointer was pressed anywhere on what the window draws, before anything else but the
    /// square it is on hears of it.
    fn pointer_pressed(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pointer.presses += 1;
        self.pointer.typed.clear();
        if self.overlay.is_none() {
            self.pointer.leaves = self.typed_on_screen();
            let typed = self.pointer.leaves.iter();
            let typed = typed.filter_map(|id| Some((*id, self.tabs.tab(*id)?.typing().clone())));
            self.pointer.typed = typed.collect();
            self.pointer.web = self.native_focus();
            self.pointer.opens = false;
            // What it is on says first whether it leaves them.
            cx.defer_in(window, |w, _, cx| w.leave_what_was_typed(cx));
        }
        if event.button == MouseButton::Left {
            self.pointer.dragged = false;
            // The release of what was pressed before was lost.
            self.give_up_drag(cx);
        }
        self.pressed(window, cx);
        if let MouseButton::Navigate(direction) = event.button {
            self.history_pressed(direction, at(event.position), window, cx);
        }
    }

    /// The tabs on screen whose address the user types.
    fn typed_on_screen(&self) -> Vec<TabKey> {
        let types = |id: &TabKey| {
            let tab = self.tabs.tab(*id);
            tab.is_some_and(|tab| tab.typing().is_text())
        };
        let on_screen = self.tabs.desks().on_screen();
        on_screen.into_iter().filter(types).collect()
    }

    /// The address of tab `id` was pressed: the user goes on typing it.
    pub(super) fn address_pressed(&mut self, id: TabKey) {
        self.pointer.leaves.retain(|tab| *tab != id);
    }

    /// A button that opens an overlay was pressed: the user goes on typing after it, in whatever they do.
    pub(super) fn opener_pressed(&mut self) {
        self.pointer.opens = true;
    }

    /// The press under way was heard by all that it is on. The typing of an address that is not among that
    /// ends, and a web view that had the keyboard does not have it back.
    fn leave_what_was_typed(&mut self, cx: &mut Context<Self>) {
        if self.pointer.opens {
            return;
        }
        self.pointer.web = None;
        for id in std::mem::take(&mut self.pointer.leaves) {
            self.end_typing(id);
            cx.notify();
        }
    }

    /// The press is over, and what it kept in its place goes with the next frame.
    fn let_go_of_typed(&mut self, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.pointer.typed).is_empty() {
            cx.notify();
        }
    }

    /// The button that closes tab `id` was pressed.
    pub(super) fn close_pressed(&mut self, id: TabKey, event: &MouseDownEvent) {
        let count = event.click_count;
        // Who clicks a third time and more does not do that by mistake.
        let goes_on = count > 2 && self.pointer.closed_before();
        self.pointer.stray = self.pointer.clicks(Twice::Close(id), count) < count && !goes_on;
    }

    /// The button that locks square `id` was pressed. What the press before was on may have gone and left it
    /// under the pointer: a square, a menu, the row of find. A single one on the header beside it moves nothing.
    pub(super) fn lock_pressed(&mut self, id: TabKey, event: &MouseDownEvent) {
        let count = event.click_count;
        let beside = count == 2 && self.pointer.was_before(Twice::Header(id));
        self.pointer.stray = self.pointer.clicks(Twice::Lock(id), count) < count && !beside;
    }

    /// The chip of `square` below the conversation of tab `reader` was pressed.
    pub(super) fn chip_held(&mut self, square: TabKey, reader: TabKey, event: &MouseDownEvent) {
        let (count, on) = (event.click_count, Twice::Chip { square, reader });
        self.pointer.stray = self.pointer.clicks(on, count) < count;
    }

    /// Whether `click` on one of these buttons is meant for that. The second of two clicks is not when the
    /// first was on something else that brought the button under the pointer. So a double click closes one
    /// tab, and each click after it one more; and one that closes a square locks none, nor unlocks it.
    pub(super) fn is_meant(&self, click: &ClickEvent) -> bool {
        click.is_keyboard() || !self.pointer.stray
    }

    /// The button of the mouse that goes back or forward was pressed `at` a point: the square there goes,
    /// which is the active one by now. Beside the squares it is for none, nor under an overlay or while
    /// something is dragged.
    fn history_pressed(
        &mut self,
        direction: NavigationDirection,
        at: (f32, f32),
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay.is_some() || self.drag.is_moving() {
            return;
        }
        let squares = self.layout_now(window).rects;
        let on = squares.iter().find(|(_, square)| square.contains(at));
        let Some((id, tab)) = on.and_then(|(id, _)| Some((*id, self.tabs.tab(*id)?))) else {
            return;
        };
        let history = tab.history();
        let (can_go, go): (bool, fn(&mut BrowserTab) -> Option<Nav>) = match direction {
            NavigationDirection::Back => (history.can_go_back(), BrowserTab::back),
            NavigationDirection::Forward => (history.can_go_forward(), BrowserTab::forward),
        };
        if can_go {
            self.navigate_with(id, cx, go);
        }
    }

    /// The pointer went somewhere, before anything else hears of it: whether it dragged something there,
    /// which is all it did then.
    fn pointer_moved(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if event.pressed_button.is_none() {
            self.let_go_of_typed(cx);
        }
        if self.drag.held().is_none() {
            return false;
        }
        // Of several buttons that are held a platform names one, and not the same one on each.
        if event.pressed_button.is_none() {
            // It was let go of where the window does not hear it.
            self.pointer.dragged = false;
            self.give_up_drag(cx);
            return false;
        }
        let to = at(event.position);
        let before = self.drag.clone();
        let resize = self.over_ground(window, |drag, ground| drag.moved(to, ground));
        let drags = self.drag.is_moving();
        self.pointer.dragged |= drags;
        // Some platforms send the last move again and again while a button is held.
        if self.drag != before {
            self.drag_changed(resize, cx);
        }
        drags
    }

    /// A button of the pointer was let go, before anything else hears of it: whether it had dragged
    /// something, which is no click on anything.
    fn pointer_released(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.let_go_of_typed(cx);
        if event.button != MouseButton::Left {
            return false;
        }
        let dragged = std::mem::take(&mut self.pointer.dragged);
        if self.drag.held().is_none() {
            return dragged;
        }
        let to = at(event.position);
        self.uncover(|w| {
            let mv = match w.over_ground(window, |drag, ground| drag.release(to, ground)) {
                Released::Click(press) => {
                    w.clicked(&press, cx);
                    return false;
                }
                Released::Drop(mv) => Some(mv),
                Released::Nothing => None,
            };
            w.drag_changed(mv, cx);
            true
        })
    }

    /// Does what a click on what `press` took hold of does. That of an address is its own.
    fn clicked(&mut self, press: &Press, cx: &mut Context<Self>) {
        match press.grab {
            Grab::Pill { tab, .. } => self.show_tab(tab, press.secondary, cx),
            Grab::Square(tab) if press.clicks == 2 => {
                if let Some(mv) = self.tabs.desks().solo_or_spread(tab) {
                    let _ = self.apply_stage(mv, cx);
                }
            }
            Grab::Square(_) | Grab::Bar | Grab::Gutter { .. } => {}
        }
    }

    /// Gives up what is dragged, or only pressed. A gutter goes back to where it was.
    pub(super) fn give_up_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag.held().is_some() {
            let back = self.drag.cancel();
            self.drag_changed(back, cx);
        }
    }

    /// What is dragged changed, or ended, with `mv` for the stage to make. The web views hear of it at
    /// once: one that shows lies over what is dragged. A move that is refused does nothing: the stage
    /// changed under the drag.
    fn drag_changed(&mut self, mv: Option<StageMove>, cx: &mut Context<Self>) {
        if let Some(mv) = mv {
            let _ = self.apply_dropped(mv, cx);
        }
        self.sync_overlays();
        cx.notify();
    }

    /// Whether the square of tab `id` is being dragged, by its header or its pill.
    pub(super) fn is_dragged(&self, id: TabKey) -> bool {
        let held = self.drag.held().filter(|_| self.drag.is_moving());
        held.is_some_and(|press| press.grab.tab() == Some(id))
    }

    /// The gutters between the squares on `stage`, to drag.
    pub(super) fn render_gutters(&self, stage: TileRect, cx: &Context<Self>) -> Vec<AnyElement> {
        let gutters = self.layout.gutters.iter().enumerate().map(|(n, gutter)| {
            let element = placed(gutter.rect, stage).id(("gutter", n)).test_support();
            let element = resizes(element, gutter.axis);
            grabs(element, Handle::Gutter(gutter.clone()), cx).into_any_element()
        });
        gutters.collect()
    }

    /// Whether the square of tab `id` goes to the bar for what is dragged, if that is let go of where it is
    /// now.
    pub(super) fn is_going(&self, id: TabKey) -> bool {
        self.drag.docks(self.tabs.desks()) == Some(id)
    }

    /// What is drawn over all of the window while something is dragged: the dragged tab, as a card by the
    /// pointer; where it or the bar goes when it is let go of there, and that a square goes to the bar for
    /// it. Nothing of it moves by itself, nothing under it hears of the pointer, and the pointer looks as
    /// what it does.
    pub(super) fn render_drag(&self, window: &Window) -> Option<AnyElement> {
        let StageDrag::Moving { press, to, over } = &self.drag else {
            return None;
        };
        let all = window_rect(window);
        let goes = match over {
            Over::Nothing => None,
            Over::Bar => Some(("bar-mark", self.bar_and_room(window).0)),
            Over::EmptyStage => Some(("drop-preview", self.stage_rect(window))),
            Over::Square { preview, .. } => Some(("drop-preview", *preview)),
            Over::Edge(edge) => Some(("edge-guide", bar_at(all, *edge).0)),
        };
        let says = self.drag.says(self.tabs.desks());
        let docks = self.drag.docks(self.tabs.desks());
        let going = docks.and_then(|tab| self.square_rect(tab, window));
        let label = |rect, other| label_in(rect, (SAID_WIDE_PX, SAID_PX), other);
        let of_goes = goes.filter(|_| says.is_some());
        let of_goes = of_goes.map(|(_, rect)| label(rect, None));
        let going = going.map(|rect| (rect, label(rect, of_goes)));
        let of_going = going.map(|(_, label)| label);
        let said: Vec<TileRect> = of_goes.into_iter().chain(of_going).collect();
        let layer = div()
            .id("drag")
            .test_support()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .map(|d| match &press.grab {
                Grab::Gutter { gutter, .. } => resizes(d, gutter.axis),
                _ => d.cursor_grabbing(),
            })
            .children(goes.map(|(id, rect)| {
                let (ink, paper) = (rgba(INK), rgba(PAPER));
                let ground = Rgba {
                    a: MARKED_ALPHA,
                    ..ink
                };
                // One of the two lines can be told from whatever is there: a page, or the browser's rows
                // in either look.
                let inner = div().absolute().top_0().left_0().size_full();
                self.marked(id, rect, all, says, 0.0)
                    .bg(ground)
                    .border(px(1.5))
                    .border_color(ink)
                    .child(inner.border_1().border_color(paper))
            }))
            .children(going.map(|(rect, label)| {
                let lower = label.center().1 - rect.center().1;
                self.marked("goes-to-bar", rect, all, Some(GOES_TO_BAR), lower)
            }))
            .children(press.grab.tab().map(|tab| {
                let card = TileRect::new(
                    to.0 + CARD_OFF_PX - CARD_PX,
                    to.1 + CARD_OFF_PX,
                    2.0 * CARD_PX,
                    CARD_HIGH_PX,
                );
                let top = out_of_the_way(card, &said, all);
                self.dragged_card(tab, (to.0 + CARD_OFF_PX, top))
            }));
        Some(layer.into_any_element())
    }

    /// The element `id` over `rect` of the window `all`, with what it `says` in the middle, or so much
    /// `lower`.
    fn marked(
        &self,
        id: &'static str,
        rect: TileRect,
        all: TileRect,
        says: Option<&'static str>,
        lower: f32,
    ) -> impl ParentElement + Styled + IntoElement + use<> {
        let colors = self.colors();
        let said = says.map(|says| {
            div()
                .id("said")
                .test_support()
                .relative()
                .top(px(lower))
                .flex_none()
                .h(px(SAID_PX))
                .flex()
                .items_center()
                .px(px(12.))
                .rounded(px(8.))
                .bg(colors.raised)
                .text_color(colors.text)
                .text_size(px(13.))
                .whitespace_nowrap()
                .child(says)
        });
        placed(rect, all)
            .id(id)
            .test_support()
            .when_some(says, |d, says| d.aria_label(says))
            .flex()
            .items_center()
            .justify_center()
            .children(said)
    }

    /// The card of tab `id` while it is dragged, `at` a point of the window: paper, with the engine of its
    /// page and its title, each an element of its own.
    fn dragged_card(&self, id: TabKey, at: (f32, f32)) -> impl IntoElement + use<> {
        let tab = self.tabs.tab(id);
        let title = SharedString::from(tab.map(BrowserTab::title).unwrap_or_default());
        let is_reached = tab.is_some_and(BrowserTab::is_reached);
        let badge = tab.and_then(BrowserTab::badge).map(|badge| {
            div()
                .id("drag-badge")
                .test_support()
                .aria_label(badge.meaning(is_reached))
                .flex_none()
                .px(px(5.))
                .rounded(px(5.))
                .border_1()
                .border_color(on_paper().line_strong)
                .text_size(px(11.))
                .child(badge.shown(is_reached))
        });
        let card = div()
            .id("drag-card")
            .test_support()
            .aria_label(title.clone())
            .max_w(px(CARD_PX))
            .h(px(CARD_HIGH_PX))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .rounded(px(8.))
            .bg(rgba(PAPER))
            .border_1()
            .border_color(on_paper().line_strong)
            .text_color(rgba(INK))
            .text_size(px(12.))
            .children(badge)
            .child(div().min_w_0().truncate().child(title));
        anchored().position(point(px(at.0), px(at.1))).child(card)
    }
}

/// Where the pointer is, as the stage says it.
fn at(position: Point<Pixels>) -> (f32, f32) {
    (position.x.into(), position.y.into())
}

/// An element at `rect` of the window, as a child of the one at `parent`.
fn placed(rect: TileRect, parent: TileRect) -> gpui_kit::Div {
    div()
        .absolute()
        .left(px(rect.x - parent.x))
        .top(px(rect.y - parent.y))
        .w(px(rect.w))
        .h(px(rect.h))
}

/// Has the pointer look on `element` as it does on a gutter of a split laid out along `axis`.
fn resizes<E: Styled>(element: E, axis: SplitAxis) -> E {
    match axis {
        SplitAxis::Row => element.cursor_col_resize(),
        SplitAxis::Col => element.cursor_row_resize(),
    }
}
