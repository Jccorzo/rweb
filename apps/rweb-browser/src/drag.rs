//! What the user drags with the pointer: a tab's pill, a square by its header, the tab bar, or the
//! gutter between two squares. The state ([`StageDrag`]) and the functions that move it, which say
//! what the stage is to do ([`StageMove`]).
//!
//! A press is not a drag yet. It is one once the pointer went further than a hand that clicks does
//! ([`SLOP_PX`], [`BAR_SLOP_PX`]); let go before that, it is a click. Nothing changes until what is
//! dragged is let go of, but for a gutter: that is under the pointer all the time, and goes back when
//! its drag is given up.
//!
//! Points and rectangles are in the window's coordinates, in logical pixels. Where the pointer is and
//! where everything is ([`Ground`]) is the window's to say; what it means is decided here.
//!
//! The stage can change under a drag, by a shortcut or by a page. The window says so at once
//! ([`StageDrag::desk_changed`]) and looks again at what the pointer is over with its next frame
//! ([`StageDrag::look_again`]).

use std::iter::once;

use crate::bsp::{DropAction, Gutter, SplitSide, TileRect, detect_drop};
use crate::desks::{Desk, Desks, DockEdge, NARROW_PX, StageMove};
use crate::web::TabKey;

/// How far the pointer goes, in pixels, before a press is a drag.
pub const SLOP_PX: f32 = 4.0;

/// The same for the tab bar, which is pressed by accident more easily and goes further.
pub const BAR_SLOP_PX: f32 = 24.0;

/// How near to an edge of the window the tab bar goes to it, as a share of the window's shorter
/// side.
const EDGE_FRACTION: f32 = 0.25;

/// What is said on what letting go sends to the bar.
pub const GOES_TO_BAR: &str = "Goes to the bar";

/// How far the card of what is dragged, and what is said, keep from other things that are said, in pixels
/// ([`out_of_the_way`]).
const GAP_PX: f32 = 8.0;

/// What the pointer was pressed on.
#[derive(Clone, Debug, PartialEq)]
pub enum Grab {
    /// A tab's pill in the bar.
    Pill {
        /// The tab.
        tab: TabKey,
        /// It is in the bar only: no square on the stage.
        docked: bool,
    },
    /// The header of a square.
    Square(TabKey),
    /// The tab bar, where nothing else is on it.
    Bar,
    /// The gutter between two squares.
    Gutter {
        /// The gutter, as it was when it was pressed.
        gutter: Gutter,
        /// The squares the stage had then ([`Desk::squares`]). On a stage with others it is another
        /// gutter, also one in the same place.
        squares: Vec<TabKey>,
    },
}

impl Grab {
    /// The tab that is dragged by it.
    pub fn tab(&self) -> Option<TabKey> {
        match self {
            Self::Pill { tab, .. } | Self::Square(tab) => Some(*tab),
            Self::Bar | Self::Gutter { .. } => None,
        }
    }
}

/// A press of the left button on something that can be dragged.
#[derive(Clone, Debug, PartialEq)]
pub struct Press {
    /// What it is on.
    pub grab: Grab,
    /// Where it is.
    pub at: (f32, f32),
    /// How many presses came right after each other, with this one.
    pub clicks: usize,
    /// The command key on macOS, or control elsewhere, was held.
    pub secondary: bool,
}

/// Where everything is while something is dragged.
#[derive(Clone, Copy, Debug)]
pub struct Ground<'a> {
    /// All of the window's content.
    pub window: TileRect,
    /// The tab bar.
    pub bar: TileRect,
    /// The stage.
    pub stage: TileRect,
    /// The desks. The squares are where these put them on the stage ([`Desks::layout`]), and not where
    /// they are on their way there.
    pub desks: &'a Desks,
}

/// What the pointer is over while something is dragged: what letting go does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Over {
    /// Nothing that would do anything.
    Nothing,
    /// A stage with no square on it: the tab has it alone.
    EmptyStage,
    /// A square.
    Square {
        /// Its tab.
        target: TabKey,
        /// What dropping there does with it.
        action: DropAction,
        /// Where on the stage the tab is once it is dropped.
        preview: TileRect,
    },
    /// The tab bar: the square is docked.
    Bar,
    /// This edge of the window: the tab bar goes there.
    Edge(DockEdge),
}

/// What a release of the left button was.
#[derive(Clone, Debug, PartialEq)]
pub enum Released {
    /// The end of nothing, or of a drag to where nothing happens.
    Nothing,
    /// A click on what was pressed. What it does is the window's to say.
    Click(Press),
    /// The end of a drag: the stage makes this move.
    Drop(StageMove),
}

/// What is dragged now. See the module documentation.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum StageDrag {
    /// Nothing.
    #[default]
    Idle,
    /// Something is pressed, and may be clicked or dragged.
    Pressed(Press),
    /// Something is dragged.
    Moving {
        /// The press it began with.
        press: Press,
        /// Where the pointer is.
        to: (f32, f32),
        /// What it is over.
        over: Over,
    },
}

impl StageDrag {
    /// The left button was pressed on something that can be dragged. Whatever was dragged before was
    /// let go of unseen, and is given up: what the stage has to do for that ([`StageDrag::cancel`]).
    pub fn press(&mut self, press: Press) -> Option<StageMove> {
        let back = self.cancel();
        *self = Self::Pressed(press);
        back
    }

    /// The pointer went to `to` with the left button held: what the stage does under way, which is to
    /// follow a gutter.
    pub fn moved(&mut self, to: (f32, f32), ground: &Ground<'_>) -> Option<StageMove> {
        self.check_gutter(ground);
        let press = match std::mem::take(self) {
            Self::Idle => return None,
            Self::Pressed(press) if press.stays(to) => {
                *self = Self::Pressed(press);
                return None;
            }
            Self::Pressed(press) | Self::Moving { press, .. } => press,
        };
        let over = press.over(to, ground);
        let resize = match &press.grab {
            Grab::Gutter { gutter, .. } => {
                // It stays under the pointer where it was taken.
                let (x, y) = gutter.rect.center();
                let middle = (x + to.0 - press.at.0, y + to.1 - press.at.1);
                Some(resize(gutter, middle))
            }
            _ => None,
        };
        *self = Self::Moving { press, to, over };
        resize
    }

    /// The left button was let go at `to`, which need not be where the pointer went last: what that
    /// was. A gutter is dropped where it follows the pointer to.
    pub fn release(&mut self, to: (f32, f32), ground: &Ground<'_>) -> Released {
        let resize = self.moved(to, ground);
        let (tab, over) = match std::mem::take(self) {
            Self::Idle => return Released::Nothing,
            Self::Pressed(press) => return Released::Click(press),
            Self::Moving { press, over, .. } => (press.grab.tab(), over),
        };
        let mv = match (tab, over) {
            (Some(tab), Over::EmptyStage) => Some(pull(tab, None)),
            (Some(tab), Over::Square { target, action, .. }) => {
                Some(pull(tab, Some((target, action))))
            }
            (Some(tab), Over::Bar) => Some(StageMove::DockToBar(tab)),
            (None, Over::Edge(edge)) => Some(StageMove::SetDockEdge(edge)),
            _ => resize,
        };
        mv.map_or(Released::Nothing, Released::Drop)
    }

    /// The drag is given up, or its release was lost: nothing comes of it. What the stage has to do
    /// for that, which is to put a gutter back.
    pub fn cancel(&mut self) -> Option<StageMove> {
        match std::mem::take(self) {
            Self::Moving {
                press:
                    Press {
                        grab: Grab::Gutter { gutter, .. },
                        ..
                    },
                ..
            } => Some(resize(&gutter, gutter.rect.center())),
            _ => None,
        }
    }

    /// The stage of the desk in front, `desk`, changed under what is dragged. A tab that is not on
    /// that desk any more is let go of, and one that came on the stage meanwhile, or went, is a square
    /// from now on, or none. A gutter is let go of where it is when there are other squares on the
    /// stage. What the pointer is over is not known until it is looked at again.
    pub fn desk_changed(&mut self, desk: &Desk) {
        let (Self::Pressed(press) | Self::Moving { press, .. }) = self else {
            return;
        };
        let gone = match &mut press.grab {
            Grab::Pill { tab, docked } => {
                *docked = !desk.is_on_stage(*tab);
                desk.index_of(*tab).is_none()
            }
            Grab::Square(tab) => !desk.is_on_stage(*tab),
            Grab::Bar => false,
            Grab::Gutter { squares, .. } => *squares != desk.squares(),
        };
        if gone {
            *self = Self::Idle;
        } else if let Self::Moving { over, .. } = self {
            *over = Over::Nothing;
        }
    }

    /// The window is made anew with everything at `ground`, and the pointer may be over something else
    /// now without having moved. A gutter that is not there any more, or whose split has other room,
    /// is let go of where it is.
    pub fn look_again(&mut self, ground: &Ground<'_>) {
        self.check_gutter(ground);
        if let Self::Moving { press, to, over } = self {
            *over = press.over(*to, ground);
        }
    }

    /// Lets go of a gutter whose split is not on the stage as it was: in the same place of the tree,
    /// laid out the same way in the same room.
    fn check_gutter(&mut self, ground: &Ground<'_>) {
        let Some(Press {
            grab: Grab::Gutter { gutter: held, .. },
            ..
        }) = self.held()
        else {
            return;
        };
        let gutters = ground.desks.layout(ground.stage, false).gutters;
        let same = |g: &Gutter| g.path == held.path && g.axis == held.axis && g.area == held.area;
        if !gutters.iter().any(same) {
            *self = Self::Idle;
        }
    }

    /// What letting go here does with the tab that is dragged on the stage of `desks`, in a few words to
    /// write where it goes.
    pub fn says(&self, desks: &Desks) -> Option<&'static str> {
        let Self::Moving { press, over, .. } = self else {
            return None;
        };
        match over {
            Over::Square { target, action, .. } if desks.is_narrow() => {
                says_in_narrow(press.grab.tab()?, *target, *action, desks)
            }
            Over::Square { action, .. } => Some(match action {
                DropAction::Split(SplitSide::Left) => "Left",
                DropAction::Split(SplitSide::Right) => "Right",
                DropAction::Split(SplitSide::Top) => "Above",
                DropAction::Split(SplitSide::Bottom) => "Below",
                // One out of the bar sends that there.
                DropAction::Swap if self.pulls() => "Take its place",
                DropAction::Swap => "Swap",
            }),
            Over::Bar => press.grab.tab().map(|_| GOES_TO_BAR),
            Over::Nothing | Over::EmptyStage | Over::Edge(_) => None,
        }
    }

    /// The square that goes to the bar if the tab is let go of here, because the stage of `desks` is full.
    pub fn docks(&self, desks: &Desks) -> Option<TabKey> {
        match self {
            Self::Moving {
                press,
                over: Over::Square { target, action, .. },
                ..
            } => desks.would_dock(&pull(press.grab.tab()?, Some((*target, *action)))),
            _ => None,
        }
    }

    /// Whether something is dragged, not only pressed.
    pub fn is_moving(&self) -> bool {
        matches!(self, Self::Moving { .. })
    }

    /// Whether a tab is being pulled out of the bar: the squares are framed, to show where it can go
    /// ([`Desks::layout`]).
    pub fn pulls(&self) -> bool {
        matches!(
            self,
            Self::Moving {
                press: Press {
                    grab: Grab::Pill { docked: true, .. },
                    ..
                },
                ..
            }
        )
    }

    /// Whether a gutter is being dragged: its squares are where the pointer says, at once.
    pub fn resizes(&self) -> bool {
        matches!(
            self,
            Self::Moving {
                press: Press {
                    grab: Grab::Gutter { .. },
                    ..
                },
                ..
            }
        )
    }

    /// Whether what is dragged is drawn over the stage, where a web view would hide it and take the
    /// pointer's moves: whatever moves but a gutter.
    pub fn covers(&self) -> bool {
        self.is_moving() && !self.resizes()
    }

    /// The press under way.
    pub fn held(&self) -> Option<&Press> {
        match self {
            Self::Idle => None,
            Self::Pressed(press) | Self::Moving { press, .. } => Some(press),
        }
    }
}

impl Press {
    /// Whether the pointer is still where a click ends once it is at `to`.
    fn stays(&self, to: (f32, f32)) -> bool {
        let slop = match self.grab {
            Grab::Bar => BAR_SLOP_PX,
            _ => SLOP_PX,
        };
        (to.0 - self.at.0).hypot(to.1 - self.at.1) <= slop
    }

    /// What the pointer is over at `to`, for what it drags.
    fn over(&self, to: (f32, f32), ground: &Ground<'_>) -> Over {
        match &self.grab {
            Grab::Gutter { .. } => Over::Nothing,
            Grab::Bar => nearest_edge(to, ground.window).map_or(Over::Nothing, Over::Edge),
            // The only tab of a desk stays on the stage.
            Grab::Square(_) if ground.bar.contains(to) => match ground.desks.current().len() {
                1 => Over::Nothing,
                _ => Over::Bar,
            },
            Grab::Pill { tab, .. } | Grab::Square(tab) => {
                ground.drop_at(to, *tab).unwrap_or(Over::Nothing)
            }
        }
    }
}

impl Ground<'_> {
    /// What the pointer is over at `to` on the stage while it drags `tab`; `None` when letting go there
    /// changes nothing. In the room about the squares and in a gutter it counts as over the nearest one, so
    /// that a tab thrown to the edge of the window is dropped at that edge.
    ///
    /// Where the tab goes is seen on a copy of the desks that makes the move. It is not always half of
    /// the square it is dropped on: a square leaves its old place to the others first, a full stage
    /// docks one, and a narrow window has places of its own.
    fn drop_at(&self, to: (f32, f32), tab: TabKey) -> Option<Over> {
        if !self.stage.contains(to) {
            return None;
        }
        let desk = self.desks.current();
        let drop = match desk.tree() {
            None => None,
            Some(_) => {
                // As they show: with frames while the tab is pulled out of the bar.
                let layout = self.desks.layout(self.stage, !desk.is_on_stage(tab));
                let to = into_nearest(to, layout.rects.values())?;
                let (target, action, _) = detect_drop(to, &layout.rects, Some(tab))?;
                Some((target, action))
            }
        };
        let mut after = self.desks.clone();
        after.apply(pull(tab, drop)).ok()?;
        if after.current().tree() == desk.tree() {
            return None;
        }
        let Some((target, action)) = drop else {
            return Some(Over::EmptyStage);
        };
        let preview = *after.layout(self.stage, false).rects.get(&tab)?;
        Some(Over::Square {
            target,
            action,
            preview,
        })
    }
}

/// The point nearest to `to` that is in one of `rects`.
fn into_nearest<'a>(
    to: (f32, f32),
    rects: impl Iterator<Item = &'a TileRect>,
) -> Option<(f32, f32)> {
    // A rectangle ends right before its right and lower edges.
    let within = |at: f32, from: f32, long: f32| at.max(from).min((from + long).next_down());
    let points = rects.map(|r| (within(to.0, r.x, r.w), within(to.1, r.y, r.h)));
    let far = |at: &(f32, f32)| (at.0 - to.0).hypot(at.1 - to.1);
    points.min_by(|a, b| far(a).total_cmp(&far(b)))
}

/// The top of the card of what is dragged, which would be `card` by the pointer: a little lower or higher in
/// `window` where it would lie over one of `labels`, that say what letting go does.
pub fn out_of_the_way(card: TileRect, labels: &[TileRect], window: TileRect) -> f32 {
    let (top, bottom) = (window.y, window.y + window.h - card.h);
    let is_free = |y: f32| {
        let free = |label: &TileRect| {
            let beside = card.x >= label.x + label.w || label.x >= card.x + card.w;
            beside || y >= label.y + label.h || label.y >= y + card.h
        };
        (top..=bottom).contains(&y) && labels.iter().all(free)
    };
    let below = labels.iter().map(|label| label.y + label.h + GAP_PX);
    let above = labels.iter().map(|label| label.y - GAP_PX - card.h);
    let mut at = once(card.y).chain(below).chain(above);
    at.find(|y| is_free(*y))
        .unwrap_or(card.y.min(bottom).max(top))
}

/// Where what is said of `place` is, which is of this `size`: in the middle of it, or a little lower or higher
/// in it where it would lie over `other`, which is said of another place. The two can be one: a tab comes
/// where the square is that goes to the bar for it.
pub fn label_in(place: TileRect, size: (f32, f32), other: Option<TileRect>) -> TileRect {
    let ((x, y), (wide, high)) = (place.center(), size);
    let label = TileRect::new(x - wide / 2.0, y - high / 2.0, wide, high);
    let y = out_of_the_way(label, other.as_slice(), place);
    TileRect { y, ..label }
}

/// What dropping `tab` on square `target` does in a narrow window, as it is seen there: that shows a square
/// alone or two of them, one above the other, on whatever sides of each other they are on the stage.
fn says_in_narrow(
    tab: TabKey,
    target: TabKey,
    action: DropAction,
    desks: &Desks,
) -> Option<&'static str> {
    let mut after = desks.clone();
    after.apply(pull(tab, Some((target, action)))).ok()?;
    let shown = after.on_screen();
    let at = |tab| shown.iter().position(|t| *t == tab);
    Some(match (at(tab)?, at(target)) {
        // It went to the bar, or is on the stage and does not show.
        (_, None) => "Take its place",
        _ if action == DropAction::Swap => "Swap",
        (tab, Some(target)) if tab < target => "Above",
        _ => "Below",
    })
}

/// Puts `tab` on the stage, dropped as `drop` says.
fn pull(tab: TabKey, drop: Option<(TabKey, DropAction)>) -> StageMove {
    StageMove::PullToStage {
        tab,
        drop,
        ratio: None,
    }
}

/// What gives the split of `gutter` the ratio it has with the middle of the gutter at `middle`.
fn resize(gutter: &Gutter, middle: (f32, f32)) -> StageMove {
    StageMove::Resize {
        path: gutter.path.clone(),
        ratio: gutter.ratio_at(middle),
    }
}

/// The edge of `window` the tab bar goes to when it is let go at `to`: the nearest one, if it is near.
/// A narrow window has no bar at its sides ([`crate::desks::Desks::bar_edge`]).
fn nearest_edge(to: (f32, f32), window: TileRect) -> Option<DockEdge> {
    let (right, bottom) = (window.x + window.w, window.y + window.h);
    let sides = [
        (to.1 - window.y, DockEdge::Top),
        (bottom - to.1, DockEdge::Bottom),
        (to.0 - window.x, DockEdge::Left),
        (right - to.0, DockEdge::Right),
    ];
    let most = if window.w <= NARROW_PX { 2 } else { 4 };
    let edges = sides.into_iter().take(most);
    let (from_edge, edge) = edges.min_by(|a, b| a.0.total_cmp(&b.0))?;
    (from_edge <= EDGE_FRACTION * window.w.min(window.h)).then_some(edge)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::bsp::{BspNode, SplitSide, split_ratio};
    use crate::desks::MobileStageMode;

    const WINDOW: TileRect = TileRect::new(0.0, 0.0, 1000.0, 640.0);
    const BAR_PX: f32 = 40.0;
    const SIDES: [SplitSide; 4] = [
        SplitSide::Left,
        SplitSide::Right,
        SplitSide::Top,
        SplitSide::Bottom,
    ];

    /// Desks whose stage has squares 1 to `squares`, and then as many docked tabs as `docked`.
    fn desks(squares: usize, docked: usize) -> Desks {
        let mut desks = Desks::new();
        for _ in 1..squares + docked {
            desks.apply(StageMove::Open { beside: None }).unwrap();
        }
        for tab in squares + 1..=squares + docked {
            desks.apply(StageMove::DockToBar(tab as TabKey)).unwrap();
        }
        assert_eq!(desks.current().squares().len(), squares);
        desks
    }

    /// Where everything is in `window`: the bar above the stage.
    fn ground_in(window: TileRect, desks: &Desks) -> Ground<'_> {
        let TileRect { x, y, w, h } = window;
        Ground {
            window,
            bar: TileRect::new(x, y, w, BAR_PX),
            stage: TileRect::new(x, y + BAR_PX, w, h - BAR_PX),
            desks,
        }
    }

    fn ground(desks: &Desks) -> Ground<'_> {
        ground_in(WINDOW, desks)
    }

    fn press(grab: Grab, at: (f32, f32)) -> Press {
        Press {
            grab,
            at,
            clicks: 1,
            secondary: false,
        }
    }

    fn pill(tab: TabKey, docked: bool) -> Press {
        press(Grab::Pill { tab, docked }, (300.0, 20.0))
    }

    fn header(tab: TabKey) -> Press {
        press(Grab::Square(tab), (300.0, 60.0))
    }

    fn bar() -> Press {
        press(Grab::Bar, (900.0, 20.0))
    }

    /// A press on the middle of the first gutter on the stage: the one of its outermost split.
    fn gutter(desks: &Desks) -> Press {
        let gutter = desks.layout(ground(desks).stage, false).gutters.remove(0);
        let middle = gutter.rect.center();
        let squares = desks.current().squares();
        press(Grab::Gutter { gutter, squares }, middle)
    }

    /// The drag that `begun` begins, with nothing dragged before it.
    fn pressed(begun: Press) -> StageDrag {
        let mut drag = StageDrag::default();
        assert_eq!(drag.press(begun), None);
        drag
    }

    /// The same once the pointer went to `to`, which has the stage do nothing yet.
    fn dragged(begun: Press, to: (f32, f32), ground: &Ground<'_>) -> StageDrag {
        let mut drag = pressed(begun);
        assert_eq!(drag.moved(to, ground), None);
        assert!(drag.is_moving());
        drag
    }

    /// What letting go at `to` does, where the pointer went before.
    fn dropped(begun: Press, to: (f32, f32), ground: &Ground<'_>) -> Released {
        let mut drag = dragged(begun, to, ground);
        let released = drag.release(to, ground);
        assert_eq!(drag, StageDrag::Idle);
        released
    }

    fn over(drag: &StageDrag) -> Over {
        match drag {
            StageDrag::Moving { over, .. } => *over,
            other => panic!("not moving: {other:?}"),
        }
    }

    fn pulled(tab: TabKey, target: TabKey, action: DropAction) -> Released {
        Released::Drop(pull(tab, Some((target, action))))
    }

    /// Puts `tab` on `side` of square `target`, the first of the two with `ratio` of the room.
    fn beside(tab: TabKey, target: TabKey, side: SplitSide, ratio: f32) -> StageMove {
        StageMove::PullToStage {
            tab,
            drop: Some((target, DropAction::Split(side))),
            ratio: Some(ratio),
        }
    }

    /// How much of the stage of the desk in front its first half has.
    fn ratio(desks: &Desks) -> f32 {
        match desks.current().tree() {
            Some(BspNode::Split { ratio, .. }) => *ratio,
            other => panic!("not split: {other:?}"),
        }
    }

    #[test]
    fn a_press_that_stays_is_a_click() {
        let desks = desks(2, 1);
        let ground = ground(&desks);
        let second = Press {
            clicks: 2,
            secondary: true,
            ..header(1)
        };
        for (begun, slop) in [
            (pill(3, true), SLOP_PX),
            (header(1), SLOP_PX),
            (second, SLOP_PX),
            (gutter(&desks), SLOP_PX),
            (bar(), BAR_SLOP_PX),
        ] {
            let near = (begun.at.0 + slop, begun.at.1);
            let mut drag = pressed(begun.clone());
            assert_eq!(drag.moved(near, &ground), None);
            assert!(!drag.is_moving() && !drag.covers() && !drag.pulls() && !drag.resizes());
            // Wherever in this reach it is let go, and once only.
            assert_eq!(
                drag.release(begun.at, &ground),
                Released::Click(begun.clone())
            );
            assert_eq!(drag.release(begun.at, &ground), Released::Nothing);
            let mut drag = pressed(begun.clone());
            assert_eq!(drag.release(near, &ground), Released::Click(begun.clone()));
            // Given up, there is nothing to put back.
            assert_eq!(pressed(begun.clone()).cancel(), None);

            // Further it is a drag, and goes on being one back where it began.
            let mut drag = pressed(begun.clone());
            for to in [(near.0 + 1.0, near.1), begun.at] {
                drag.moved(to, &ground);
                assert!(drag.is_moving());
            }
            let released = drag.release(begun.at, &ground);
            assert!(!matches!(released, Released::Click(_)), "{released:?}");
        }
        // With no button held the pointer drags nothing.
        let mut drag = StageDrag::default();
        assert_eq!(drag.moved((500.0, 300.0), &ground), None);
        assert_eq!(drag, StageDrag::Idle);
    }

    #[test]
    fn a_pill_dropped_on_an_edge_splits_and_in_the_middle_swaps() {
        let one = desks(1, 1);
        let ground = ground(&one);
        for (to, action) in [
            ((30.0, 300.0), DropAction::Split(SplitSide::Left)),
            ((970.0, 300.0), DropAction::Split(SplitSide::Right)),
            ((500.0, 60.0), DropAction::Split(SplitSide::Top)),
            ((500.0, 620.0), DropAction::Split(SplitSide::Bottom)),
            ((500.0, 340.0), DropAction::Swap),
        ] {
            let released = dropped(pill(2, true), to, &ground);
            assert_eq!(released, pulled(2, 1, action), "{to:?}");
        }
        assert!(!pressed(pill(2, true)).pulls(), "only pressed");
        let drag = dragged(pill(2, true), (30.0, 300.0), &ground);
        assert!(drag.pulls() && drag.covers());
        // Over the bar and outside the window nothing happens.
        for to in [(500.0, 20.0), (-20.0, 300.0), (500.0, 700.0)] {
            let released = dropped(pill(2, true), to, &ground);
            assert_eq!(released, Released::Nothing, "{to:?}");
        }
    }

    #[test]
    fn it_is_said_where_a_tab_goes_and_which_square_goes_for_it() {
        // 1 beside 2, and 3 in the bar: there is room.
        let two = desks(2, 1);
        let ground = ground(&two);
        let says = |press: Press, to| dragged(press, to, &ground).says(&two);
        for (to, side) in [
            ((30.0, 340.0), "Left"),
            ((470.0, 340.0), "Right"),
            ((250.0, 60.0), "Above"),
            ((250.0, 620.0), "Below"),
        ] {
            assert_eq!(says(pill(3, true), to), Some(side), "{to:?}");
            // It is on the right already.
            let square = (side != "Right").then_some(side);
            assert_eq!(says(header(2), to), square, "{to:?}");
        }
        let middle = (250.0, 340.0);
        assert_eq!(says(pill(3, true), middle), Some("Take its place"));
        assert_eq!(says(pill(2, false), middle), Some("Swap"));
        assert_eq!(says(header(2), middle), Some("Swap"));
        let bar = (500.0, 20.0);
        assert_eq!(says(header(2), bar), Some(GOES_TO_BAR));
        assert_eq!(says(pill(3, true), bar), None, "it is there");
        assert_eq!(says(press(Grab::Bar, bar), (30.0, 340.0)), None);
        assert_eq!(StageDrag::default().says(&two), None);

        // Four, and 4 in the bar.
        let mut four = desks(3, 1);
        four.apply(StageMove::Open { beside: None }).unwrap();
        let ground = ground_in(WINDOW, &four);
        let docks = |press: Press, to| dragged(press, to, &ground).docks(&four);
        let into = four.layout(ground.stage, true).rects[&1];
        let left = (into.x + 5.0, into.center().1);
        // The one that has been there for longest, but for the one it goes beside.
        assert_eq!(docks(pill(4, true), left), Some(2));
        // In the place of one that goes itself, or with nothing new, none goes for want of room.
        assert_eq!(docks(pill(4, true), into.center()), None);
        assert_eq!(docks(header(3), left), None);
        assert_eq!(docks(pill(4, true), bar), None);
        // Nor where there is room.
        let ground = ground_in(WINDOW, &two);
        assert_eq!(dragged(pill(3, true), left, &ground).docks(&two), None);
    }

    #[test]
    fn the_card_lies_over_nothing_that_is_said() {
        let card = |x, y| TileRect::new(x, y, 220.0, 30.0);
        let label = TileRect::new(440.0, 326.0, 120.0, 28.0);
        let top = |card: TileRect, labels: &[TileRect]| out_of_the_way(card, labels, WINDOW);
        // By the pointer, where nothing is said, or beside that.
        assert_eq!(top(card(400.0, 330.0), &[]), 330.0);
        assert_eq!(top(card(560.0, 330.0), &[label]), 330.0);
        assert_eq!(top(card(400.0, 354.0), &[label]), 354.0);
        // Below it, and with no room there above it.
        assert_eq!(top(card(400.0, 330.0), &[label]), 362.0);
        let low = TileRect::new(440.0, 606.0, 120.0, 28.0);
        assert_eq!(top(card(400.0, 612.0), &[low]), 568.0);
        // Two of them, one below the other.
        let second = TileRect::new(440.0, 380.0, 120.0, 28.0);
        assert_eq!(top(card(400.0, 330.0), &[label, second]), 416.0);
        // It stays in the window.
        assert_eq!(top(card(400.0, 635.0), &[]), 610.0);
    }

    #[test]
    fn two_things_that_are_said_can_both_be_read() {
        const SIZE: (f32, f32) = (130.0, 28.0);
        let apart = |a: TileRect, b: TileRect| {
            let beside = a.x + a.w <= b.x || b.x + b.w <= a.x;
            beside || a.y + a.h <= b.y || b.y + b.h <= a.y
        };
        let place = TileRect::new(500.0, 50.0, 490.0, 290.0);
        let first = label_in(place, SIZE, None);
        assert_eq!(first, TileRect::new(680.0, 181.0, 130.0, 28.0));
        // Of the same place: one below the other.
        let second = label_in(place, SIZE, Some(first));
        assert_eq!(second, TileRect { y: 217.0, ..first });
        // Of two of which only what is said would touch, and above it where there is no room below.
        for (x, y, moved) in [
            (120.0, 20.0, 217.0),
            (-120.0, -20.0, 217.0),
            (129.0, 27.9, 217.0),
        ] {
            let near = TileRect::new(place.x + x, place.y + y, place.w, place.h);
            let label = label_in(near, SIZE, Some(first));
            assert_eq!((label.x, label.y), (first.x + x, moved), "{x}, {y}");
        }
        let low = TileRect { h: 62.0, ..place };
        let first = label_in(low, SIZE, None);
        let above = TileRect::new(low.x, low.y - 30.0, low.w, 80.0);
        let label = label_in(above, SIZE, Some(first));
        assert_eq!((first.y, label.y), (67.0, 31.0));
        // Beside it, and right above or below it, each has the middle of its own.
        for (x, y) in [(130.0, 0.0), (0.0, 28.0), (0.0, -28.0)] {
            let place = TileRect::new(low.x + x, low.y + y, low.w, low.h);
            let label = label_in(place, SIZE, Some(first));
            assert_eq!((label.x, label.y), (first.x + x, first.y + y));
        }

        // Of a newcomer and of the square that goes for it, wherever that is dropped.
        let mut four = desks(3, 1);
        four.apply(StageMove::Open { beside: None }).unwrap();
        four.apply(StageMove::ResetBalancedGrid).unwrap();
        let ground = ground(&four);
        let rects = four.layout(ground.stage, false).rects;
        let mut in_one_place = 0;
        for x in 0..40 {
            for y in 0..24 {
                let to = (x as f32 * 25.0, BAR_PX + y as f32 * 25.0);
                let drag = dragged(pill(4, true), to, &ground);
                let (Over::Square { preview, .. }, Some(goes)) = (over(&drag), drag.docks(&four))
                else {
                    continue;
                };
                in_one_place += usize::from(preview == rects[&goes]);
                let first = label_in(preview, SIZE, None);
                let second = label_in(rects[&goes], SIZE, Some(first));
                assert!(apart(first, second), "{to:?}: {first:?} {second:?}");
                assert!(rects[&goes].contains(second.center()), "{to:?}: {second:?}");
            }
        }
        assert!(in_one_place > 0);
    }

    #[test]
    fn beside_the_squares_a_tab_is_dropped_on_the_nearest() {
        // 1 beside 2, with 3 in the bar. Framed they are 10 pixels from the edges and from each other.
        let two = desks(2, 1);
        let ground = ground(&two);
        let docked = pill(3, true);
        let split = |target, side| (target, DropAction::Split(side));
        for (to, at_the_edge, (target, action)) in [
            ((0.0, 340.0), (10.0, 340.0), split(1, SplitSide::Left)),
            ((999.9, 340.0), (989.0, 340.0), split(2, SplitSide::Right)),
            ((300.0, 40.0), (300.0, 50.0), split(1, SplitSide::Top)),
            ((700.0, 639.9), (700.0, 629.0), split(2, SplitSide::Bottom)),
            ((0.0, 639.9), (10.0, 600.0), split(1, SplitSide::Left)),
            // In the gutter.
            ((499.0, 340.0), (494.0, 340.0), split(1, SplitSide::Right)),
            ((501.0, 340.0), (506.0, 340.0), split(2, SplitSide::Left)),
        ] {
            let drag = dragged(docked.clone(), to, &ground);
            let shown = over(&drag);
            assert!(
                matches!(shown, Over::Square { target: t, action: a, .. } if (t, a) == (target, action)),
                "{to:?}: {shown:?}"
            );
            assert_eq!(
                shown,
                over(&dragged(docked.clone(), at_the_edge, &ground)),
                "{to:?}"
            );
            let released = dropped(docked.clone(), to, &ground);
            assert_eq!(released, pulled(3, target, action), "{to:?}");
        }
        // A square that is dragged beside itself stays.
        for to in [(0.0, 340.0), (499.0, 340.0)] {
            assert_eq!(dropped(header(1), to, &ground), Released::Nothing, "{to:?}");
        }
        let released = dropped(header(2), (0.0, 340.0), &ground);
        assert_eq!(released, pulled(2, 1, DropAction::Split(SplitSide::Left)));
    }

    #[test]
    fn a_tab_has_an_empty_stage_alone() {
        let empty = desks(0, 2);
        let ground = ground(&empty);
        let drag = dragged(pill(1, true), (500.0, 300.0), &ground);
        assert_eq!(over(&drag), Over::EmptyStage);
        let released = dropped(pill(1, true), (500.0, 300.0), &ground);
        assert_eq!(released, Released::Drop(pull(1, None)));
        // One that is not on this desk does not come.
        let released = dropped(pill(9, true), (500.0, 300.0), &ground);
        assert_eq!(released, Released::Nothing);
        // Let go outside the window or over the bar it stays where it is.
        for to in [(500.0, 20.0), (-20.0, 300.0), (500.0, 700.0)] {
            let released = dropped(pill(1, true), to, &ground);
            assert_eq!(released, Released::Nothing, "{to:?}");
        }
    }

    #[test]
    fn a_square_dropped_on_the_bar_is_docked_and_on_itself_stays() {
        let two = desks(2, 0);
        let ground = ground(&two);
        let dock = Released::Drop(StageMove::DockToBar(1));
        assert_eq!(dropped(header(1), (700.0, 20.0), &ground), dock);
        let swapped = pulled(1, 2, DropAction::Swap);
        // By its pill it goes about the stage the same way; that is in the bar already.
        for (begun, on_bar) in [(header(1), dock), (pill(1, false), Released::Nothing)] {
            for (to, released) in [
                ((700.0, 20.0), on_bar),
                ((300.0, 400.0), Released::Nothing),
                ((750.0, 340.0), swapped.clone()),
            ] {
                assert_eq!(dropped(begun.clone(), to, &ground), released, "{to:?}");
            }
            let drag = dragged(begun, (750.0, 340.0), &ground);
            assert!(!drag.pulls() && drag.covers());
        }
    }

    /// Every arrangement of squares 1 to `n`, each split with one of `ratios`, and tab `n + 1` docked.
    fn arrangements(n: TabKey, ratios: [f32; 3]) -> Vec<Desks> {
        let mut one = Desks::new();
        for _ in 0..n {
            one.apply(StageMove::Open { beside: None }).unwrap();
        }
        one.apply(StageMove::Solo(1)).unwrap();
        let mut all = vec![one];
        for (tab, ratio) in (2..=n).zip(ratios) {
            let mut next = Vec::new();
            for desks in all {
                for target in 1..tab {
                    next.extend(SIDES.map(|side| {
                        let mut desks = desks.clone();
                        desks.apply(beside(tab, target, side, ratio)).unwrap();
                        desks
                    }));
                }
            }
            all = next;
        }
        all
    }

    /// Drags `tab` near each edge and over the middle of each square of `desks`, in a window this wide,
    /// and checks what is shown before against what is so after.
    fn check_previews(desks: &Desks, tab: TabKey, width: f32) {
        let ground = ground_in(TileRect { w: width, ..WINDOW }, desks);
        let docked = !desks.current().is_on_stage(tab);
        for (target, rect) in desks.layout(ground.stage, docked).rects {
            let near = |side| rect.half(side).half(side).center();
            let edges = SIDES.map(|side| (near(side), DropAction::Split(side)));
            for (to, action) in edges.into_iter().chain([(rect.center(), DropAction::Swap)]) {
                let mut after = desks.clone();
                // Refused when it is the square itself.
                let _ = after.apply(pull(tab, Some((target, action))));
                let mut expected = (Over::Nothing, Released::Nothing);
                if after.current().tree() != desks.current().tree() {
                    let preview = after.layout(ground.stage, false).rects[&tab];
                    let over = Over::Square {
                        target,
                        action,
                        preview,
                    };
                    expected = (over, pulled(tab, target, action));
                }
                let mut drag = dragged(pill(tab, docked), to, &ground);
                if let Over::Square { preview, .. } = expected.0 {
                    let shown = after.layout(ground.stage, false).rects;
                    let is = match drag.says(desks).expect("what it does") {
                        "Left" => preview.x < shown[&target].x,
                        "Right" => preview.x > shown[&target].x,
                        "Above" => preview.y < shown[&target].y,
                        "Below" => preview.y > shown[&target].y,
                        "Take its place" => {
                            !shown.contains_key(&target) && preview.center() == rect.center()
                        }
                        "Swap" => shown[&target].center() != rect.center(),
                        other => panic!("{other}"),
                    };
                    let says = drag.says(desks);
                    assert!(is, "{tab} at {to:?} says {says:?}: {shown:?} {desks:?}");
                }
                let got = (over(&drag), drag.release(to, &ground));
                assert_eq!(got, expected, "{tab} at {to:?}, {width} wide: {desks:?}");
            }
        }
    }

    #[test]
    fn the_preview_is_where_the_tab_is_after_the_drop() {
        for n in 1..=4 {
            for ratios in [[0.5; 3], [0.3, 0.7, 0.4]] {
                for desks in arrangements(n, ratios) {
                    for (width, mode) in [
                        (WINDOW.w, MobileStageMode::OneUp),
                        (NARROW_PX, MobileStageMode::OneUp),
                        (NARROW_PX, MobileStageMode::TwoUpSplit),
                    ] {
                        let mut desks = desks.clone();
                        desks.apply(StageMove::SetMobileMode(mode)).unwrap();
                        desks.apply(StageMove::Resized(width)).unwrap();
                        // Which square is active says which two a narrow window shows, and which one goes.
                        let two = mode == MobileStageMode::TwoUpSplit;
                        for active in (1..=n).filter(|active| two || *active == n) {
                            desks.apply(StageMove::Focus(active)).unwrap();
                            for tab in 1..=n + 1 {
                                check_previews(&desks, tab, width);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_narrow_window_says_what_is_seen_there() {
        // 1, 2 and 3 on the stage, and 4 in the bar: near each side of `target` and in its middle.
        let says = |mode, press: Press, target| {
            let mut desks = desks(3, 1);
            for mv in [
                StageMove::Focus(2),
                StageMove::Resized(NARROW_PX),
                StageMove::SetMobileMode(mode),
            ] {
                desks.apply(mv).unwrap();
            }
            let window = TileRect {
                w: NARROW_PX,
                ..WINDOW
            };
            let ground = ground_in(window, &desks);
            let rect = desks.layout(ground.stage, true).rects[&target];
            let near = SIDES.map(|side| rect.half(side).half(side).center());
            let [left, right, top, bottom] = near;
            [left, right, top, bottom, rect.center()]
                .map(|to| dragged(press.clone(), to, &ground).says(&desks))
        };
        // One shows: whatever comes takes its place.
        for tab in [pill(4, true), pill(1, false)] {
            let said = says(MobileStageMode::OneUp, tab, 2);
            assert_eq!(said, [Some("Take its place"); 5]);
        }
        // Two show, 2 above 3, and 1 does not.
        let (above, below, swap) = (Some("Above"), Some("Below"), Some("Swap"));
        let place = Some("Take its place");
        for (press, target, said) in [
            (pill(4, true), 2, [above, below, above, below, place]),
            (pill(4, true), 3, [place, below, place, below, place]),
            (pill(1, false), 2, [above, below, above, below, place]),
            (pill(1, false), 3, [place, below, place, below, place]),
            // They are one above the other on the stage: so far nothing would change.
            (header(2), 3, [above, below, None, below, swap]),
            (header(3), 2, [above, below, above, None, swap]),
        ] {
            let two = MobileStageMode::TwoUpSplit;
            assert_eq!(
                says(two, press.clone(), target),
                said,
                "{press:?} on {target}"
            );
        }
    }

    /// The square that goes to the bar for a tab can be the one a narrow window showed first.
    #[test]
    fn a_tab_comes_beside_the_square_it_is_dropped_by_when_the_other_one_goes() {
        let mut desks = Desks::new();
        for _ in 0..4 {
            desks.apply(StageMove::Open { beside: None }).unwrap();
        }
        // 1 to 4 beside each other, 1 there for longest, and 5 in the bar.
        for mv in [
            StageMove::Solo(1),
            beside(2, 1, SplitSide::Right, 0.5),
            beside(3, 2, SplitSide::Right, 0.5),
            beside(4, 3, SplitSide::Right, 0.5),
            StageMove::Resized(NARROW_PX),
            StageMove::SetMobileMode(MobileStageMode::TwoUpSplit),
            StageMove::Focus(1),
            StageMove::Focus(2),
        ] {
            desks.apply(mv).unwrap();
        }
        assert_eq!(desks.on_screen(), [1, 2]);
        for (side, says, shown) in [
            (SplitSide::Bottom, "Below", [2, 5]),
            (SplitSide::Top, "Above", [5, 2]),
        ] {
            let action = DropAction::Split(side);
            assert_eq!(says_in_narrow(5, 2, action, &desks), Some(says));
            let mut after = desks.clone();
            after.apply(pull(5, Some((2, action)))).unwrap();
            assert_eq!(after.on_screen(), shown);
        }
    }

    #[test]
    fn a_square_that_leaves_room_goes_to_more_than_half_of_another() {
        // 1 beside 2, which it is dropped below: 2 has all of the stage first.
        let two = desks(2, 0);
        let drag = dragged(header(1), (750.0, 620.0), &ground(&two));
        let below = Over::Square {
            target: 2,
            action: DropAction::Split(SplitSide::Bottom),
            preview: TileRect::new(10.0, 345.0, 980.0, 285.0),
        };
        assert_eq!(over(&drag), below);
        // On the side of 2 it is on already, nothing would change.
        let drag = dragged(header(1), (520.0, 340.0), &ground(&two));
        assert_eq!(over(&drag), Over::Nothing);
    }

    #[test]
    fn the_bar_goes_to_the_edge_it_is_dragged_to() {
        let mut desks = desks(1, 0);
        for (to, edge) in [
            ((500.0, 60.0), Some(DockEdge::Top)),
            ((500.0, 600.0), Some(DockEdge::Bottom)),
            ((100.0, 320.0), Some(DockEdge::Left)),
            ((1100.0, 320.0), Some(DockEdge::Right)),
            // A quarter of the shorter side is near.
            ((159.0, 320.0), Some(DockEdge::Left)),
            ((161.0, 320.0), None),
        ] {
            let set = edge.map(StageMove::SetDockEdge);
            let released = set.map_or(Released::Nothing, Released::Drop);
            assert_eq!(dropped(bar(), to, &ground(&desks)), released, "{to:?}");
        }
        // A narrow window has no bar at its sides.
        let narrow = TileRect::new(0.0, 0.0, NARROW_PX, 640.0);
        desks.apply(StageMove::Resized(NARROW_PX)).unwrap();
        for (to, edge) in [
            ((5.0, 320.0), Over::Nothing),
            ((5.0, 600.0), Over::Edge(DockEdge::Bottom)),
        ] {
            let drag = dragged(bar(), to, &ground_in(narrow, &desks));
            assert_eq!(over(&drag), edge);
        }
    }

    #[test]
    fn a_window_that_draws_its_own_frame_begins_further_in() {
        let one = desks(1, 1);
        let ground = ground_in(TileRect::new(300.0, 200.0, 1000.0, 640.0), &one);
        for (near, far, edge) in [
            ((800.0, 359.0), (800.0, 361.0), DockEdge::Top),
            ((800.0, 681.0), (800.0, 679.0), DockEdge::Bottom),
            ((459.0, 520.0), (461.0, 520.0), DockEdge::Left),
            ((1141.0, 520.0), (1139.0, 520.0), DockEdge::Right),
        ] {
            let moved = Released::Drop(StageMove::SetDockEdge(edge));
            assert_eq!(dropped(bar(), near, &ground), moved);
            assert_eq!(dropped(bar(), far, &ground), Released::Nothing, "{edge:?}");
        }
        let left = Over::Square {
            target: 1,
            action: DropAction::Split(SplitSide::Left),
            preview: TileRect::new(310.0, 250.0, 485.0, 580.0),
        };
        for x in [311.0, 301.0] {
            let drag = dragged(pill(2, true), (x, 520.0), &ground);
            assert_eq!(over(&drag), left, "{x}");
        }
        let released = dropped(pill(2, true), (299.0, 520.0), &ground);
        assert_eq!(released, Released::Nothing, "in the shadow");
    }

    #[test]
    fn a_gutter_follows_the_pointer_and_goes_back_when_it_is_cancelled() {
        let mut two = desks(2, 0);
        let set = StageMove::Resize {
            path: Vec::new(),
            ratio: 0.4,
        };
        two.apply(set).unwrap();
        // Not in its middle: it does not jump under the pointer.
        let mut begun = gutter(&two);
        begun.at.0 -= 3.0;
        let from = begun.at;
        let gutter_x = |two: &Desks| two.layout(ground(two).stage, false).gutters[0].rect.x;
        let began = gutter_x(&two);
        let mut drag = pressed(begun.clone());
        for x in [100.0, -50.0, 200.0] {
            let mv = drag.moved((from.0 + x, 420.0), &ground(&two));
            two.apply(mv.expect("it follows")).unwrap();
            drag.desk_changed(two.current());
            drag.look_again(&ground(&two));
            assert!(drag.resizes() && !drag.covers() && !drag.pulls());
            assert!((gutter_x(&two) - began - x).abs() < 0.1);
        }
        two.apply(drag.cancel().expect("it goes back")).unwrap();
        assert!((ratio(&two) - 0.4).abs() < 0.001, "{}", ratio(&two));
        assert_eq!(drag, StageDrag::Idle);

        // Let go, it is where it was let go of, and never goes past what a split allows.
        for (x, at) in [
            (70.0, began + 70.0),
            (5000.0, 10.0 + 970.0 * split_ratio(1.0)),
        ] {
            let mut drag = pressed(begun.clone());
            drag.moved((from.0 + 100.0, 420.0), &ground(&two));
            let Released::Drop(mv) = drag.release((from.0 + x, 420.0), &ground(&two)) else {
                panic!("it stays where it was before");
            };
            two.apply(mv).unwrap();
            assert!((gutter_x(&two) - at).abs() < 0.1, "{}", gutter_x(&two));
            assert_eq!(drag, StageDrag::Idle);
        }
    }

    #[test]
    fn a_gutter_is_let_go_of_when_its_stage_has_other_squares() {
        // Two beside each other on this desk, and two others on the next.
        let mut next_desk = desks(2, 0);
        next_desk.apply(StageMove::SwitchDesk(1)).unwrap();
        next_desk.apply(StageMove::Open { beside: None }).unwrap();
        next_desk.apply(StageMove::SwitchDesk(0)).unwrap();
        // 1, and beside it 2 beside 3.
        let mut three = desks(3, 0);
        three.apply(beside(3, 2, SplitSide::Right, 0.3)).unwrap();
        for (mut desks, change) in [
            (next_desk, StageMove::SwitchDesk(1)),
            (three, StageMove::Close(1)),
        ] {
            let mut drag = pressed(gutter(&desks));
            let mv = drag.moved((600.0, 340.0), &ground(&desks)).unwrap();
            desks.apply(mv).unwrap();
            let held = drag.held().unwrap().grab.clone();
            desks.apply(change.clone()).unwrap();
            // The stage has one like it: only the squares tell it from the other.
            let (Grab::Gutter { gutter: old, .. }, Grab::Gutter { gutter: new, .. }) =
                (held, gutter(&desks).grab)
            else {
                unreachable!()
            };
            assert_eq!(
                (old.path, old.axis, old.area),
                (new.path, new.axis, new.area)
            );

            drag.desk_changed(desks.current());
            assert_eq!(drag.clone().cancel(), None, "{change:?}");
            assert_eq!(drag.moved((610.0, 340.0), &ground(&desks)), None);
            assert_eq!(drag, StageDrag::Idle);
        }
    }

    #[test]
    fn a_gutter_is_let_go_of_when_its_split_is_another() {
        let two = desks(2, 0);
        let mut stacked = two.clone();
        stacked.apply(beside(2, 1, SplitSide::Bottom, 0.5)).unwrap();
        let wider = TileRect {
            w: 1200.0,
            ..WINDOW
        };
        let mut deeper = gutter(&two);
        if let Grab::Gutter { gutter, .. } = &mut deeper.grab {
            gutter.path = vec![true];
        }
        // In each case only one of the three is another: the room, the axis, the path.
        for (name, begun, now) in [
            ("wider", gutter(&two), ground_in(wider, &two)),
            ("stacked", gutter(&two), ground(&stacked)),
            ("deeper", deeper, ground(&two)),
        ] {
            let to = (begun.at.0 + 50.0, begun.at.1);
            let mut drag = StageDrag::Moving {
                press: begun.clone(),
                to,
                over: Over::Nothing,
            };
            // Its squares are there.
            drag.desk_changed(now.desks.current());
            assert!(drag.resizes(), "{name}");
            // Before the window is made anew, and by that.
            let (mut moved, mut released) = (drag.clone(), drag.clone());
            assert_eq!(moved.moved(to, &now), None, "{name}");
            assert_eq!(released.release(to, &now), Released::Nothing, "{name}");
            drag.look_again(&now);
            assert_eq!(drag.clone().cancel(), None, "{name}");
            assert_eq!((drag, moved), Default::default(), "{name}");
            // Also one that is only pressed.
            let mut drag = pressed(begun);
            drag.look_again(&now);
            assert_eq!(drag, StageDrag::Idle, "{name}");
        }
    }

    #[test]
    fn what_is_dragged_is_let_go_of_when_it_is_gone() {
        let mut desks = desks(2, 1);
        let begin = |begun: Press, desks: &Desks| dragged(begun, (750.0, 340.0), &ground(desks));
        let mut square = begin(header(1), &desks);
        let mut docked = begin(pill(3, true), &desks);
        let mut moving_bar = begin(bar(), &desks);

        // The square is docked meanwhile, and the docked tab comes on the stage.
        desks.apply(StageMove::DockToBar(1)).unwrap();
        desks.apply(pull(3, None)).unwrap();
        for drag in [&mut square, &mut docked, &mut moving_bar] {
            drag.desk_changed(desks.current());
        }
        assert_eq!(square, StageDrag::Idle);
        assert!(docked.is_moving() && !docked.pulls());
        // It is over itself now.
        docked.look_again(&ground(&desks));
        assert_eq!(over(&docked), Over::Nothing);
        // Its tab is not on the desk in front any more.
        desks.apply(StageMove::SwitchDesk(1)).unwrap();
        docked.desk_changed(desks.current());
        assert_eq!(docked, StageDrag::Idle);
        moving_bar.desk_changed(desks.current());
        assert!(moving_bar.is_moving());
    }

    #[test]
    fn the_only_tab_of_a_desk_is_not_dropped_in_the_bar() {
        let on_bar = (700.0, 20.0);
        let one = desks(1, 0);
        let drag = dragged(header(1), on_bar, &ground(&one));
        assert_eq!((over(&drag), drag.says(&one)), (Over::Nothing, None));
        assert_eq!(dropped(header(1), on_bar, &ground(&one)), Released::Nothing);
        // One that is alone on the stage is, with another tab to look at in the bar.
        let two = desks(1, 1);
        let drag = dragged(header(1), on_bar, &ground(&two));
        assert_eq!(over(&drag), Over::Bar);
    }

    #[test]
    fn a_square_that_is_docked_under_way_is_pulled_out_of_the_bar() {
        let mut two = desks(2, 0);
        let mut drag = dragged(pill(1, false), (750.0, 340.0), &ground(&two));
        assert!(!drag.pulls());
        two.apply(StageMove::DockToBar(1)).unwrap();
        drag.desk_changed(two.current());
        assert!(drag.pulls());
        // The pointer has not moved, and is over the right of 2 now, which has the stage alone.
        drag.look_again(&ground(&two));
        let right = Over::Square {
            target: 2,
            action: DropAction::Split(SplitSide::Right),
            preview: TileRect::new(505.0, 50.0, 485.0, 580.0),
        };
        assert_eq!(over(&drag), right);
        // That has a frame, and what is near its edge is counted from there: from the edge of the window
        // the second would be a swap.
        for (to, action) in [
            ((500.0, 340.0), DropAction::Swap),
            ((262.0, 340.0), DropAction::Split(SplitSide::Left)),
        ] {
            let released = drag.clone().release(to, &ground(&two));
            assert_eq!(released, pulled(1, 2, action), "{to:?}");
        }
    }

    #[test]
    fn a_stage_that_changed_leaves_nothing_of_what_the_pointer_was_over() {
        for (mut desks, tab, to, change, released) in [
            // It comes on the stage itself, where the pointer is.
            (
                desks(2, 1),
                3,
                (750.0, 500.0),
                pull(3, None),
                Released::Nothing,
            ),
            // Another comes on the empty stage.
            (
                desks(0, 2),
                1,
                (500.0, 340.0),
                StageMove::Solo(2),
                pulled(1, 2, DropAction::Swap),
            ),
        ] {
            let mut drag = dragged(pill(tab, true), to, &ground(&desks));
            let before = drag.clone().release(to, &ground(&desks));
            assert_ne!(before, released);
            desks.apply(change).unwrap();
            drag.desk_changed(desks.current());
            assert_eq!(over(&drag), Over::Nothing);
            // Let go before the window is made anew: what is there now counts.
            assert_eq!(drag.release(to, &ground(&desks)), released);
        }
    }

    #[test]
    fn a_press_gives_up_what_was_dragged_before_it() {
        let mut two = desks(2, 0);
        let mut drag = pressed(gutter(&two));
        let mv = drag.moved((700.0, 340.0), &ground(&two)).unwrap();
        two.apply(mv).unwrap();
        assert!((ratio(&two) - 0.7).abs() < 0.02);
        // Its release was lost: it goes back, and the new press is one like any other.
        two.apply(drag.press(header(1)).expect("it goes back"))
            .unwrap();
        assert!((ratio(&two) - 0.5).abs() < 0.001);
        assert_eq!(drag, StageDrag::Pressed(header(1)));
        // A pill has nothing to put back.
        drag.moved((750.0, 340.0), &ground(&two));
        assert!(drag.is_moving());
        assert_eq!(drag.press(bar()), None);
        assert_eq!(drag, StageDrag::Pressed(bar()));
    }

    #[test]
    fn nothing_comes_of_a_cancelled_pill() {
        let one = desks(1, 1);
        let to = (30.0, 300.0);
        let mut drag = dragged(pill(2, true), to, &ground(&one));
        assert_eq!(drag.cancel(), None);
        assert_eq!(drag, StageDrag::Idle);
        assert_eq!(drag.release(to, &ground(&one)), Released::Nothing);
    }

    #[test]
    fn what_is_dragged_is_dropped_where_the_button_is_let_go() {
        let two = desks(2, 0);
        let ground = ground(&two);
        let swapped = pulled(1, 2, DropAction::Swap);
        let docked = Released::Drop(StageMove::DockToBar(1));
        for (to, released) in [((750.0, 340.0), swapped), ((700.0, 20.0), docked)] {
            // After a move to somewhere else, and after none at all.
            let mut drag = dragged(header(1), (300.0, 400.0), &ground);
            assert_eq!(drag.release(to, &ground), released);
            assert_eq!(pressed(header(1)).release(to, &ground), released);
        }
        // So does a gutter.
        let mut follows = pressed(gutter(&two));
        let there = follows.moved((600.0, 340.0), &ground);
        let released = pressed(gutter(&two)).release((600.0, 340.0), &ground);
        assert_eq!(released, Released::Drop(there.unwrap()));
    }
}
