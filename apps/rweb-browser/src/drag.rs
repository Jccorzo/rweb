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

use crate::bsp::{DropAction, Gutter, StageLayout, TileRect, detect_drop};
use crate::desks::{Desk, DockEdge, NARROW_PX, StageMove};
use crate::web::TabKey;

/// How far the pointer goes, in pixels, before a press is a drag.
pub const SLOP_PX: f32 = 4.0;

/// The same for the tab bar, which is pressed by accident more easily and goes further.
pub const BAR_SLOP_PX: f32 = 24.0;

/// How near to an edge of the window the tab bar goes to it, as a share of the window's shorter
/// side.
const EDGE_FRACTION: f32 = 0.25;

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
    Gutter(Gutter),
}

impl Grab {
    /// The tab that is dragged by it.
    pub fn tab(&self) -> Option<TabKey> {
        match self {
            Self::Pill { tab, .. } | Self::Square(tab) => Some(*tab),
            Self::Bar | Self::Gutter(_) => None,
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
    /// The squares and the gutters, in the places they go to and not where they are on their way.
    /// While a tab is pulled out of the bar ([`StageDrag::pulls`]) that is with frames.
    pub layout: &'a StageLayout,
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
        /// The room what is dropped would take.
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
    /// let go of unseen.
    pub fn press(&mut self, press: Press) {
        *self = Self::Pressed(press);
    }

    /// The pointer went to `to` with the left button held: what the stage does under way, which is to
    /// follow a gutter.
    pub fn moved(&mut self, to: (f32, f32), ground: &Ground<'_>) -> Option<StageMove> {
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
            Grab::Gutter(gutter) => {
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

    /// The left button was let go, where the pointer went last: what that was.
    pub fn release(&mut self) -> Released {
        let (press, over) = match std::mem::take(self) {
            Self::Idle => return Released::Nothing,
            Self::Pressed(press) => return Released::Click(press),
            Self::Moving { press, over, .. } => (press, over),
        };
        let pull = |tab, drop| StageMove::PullToStage {
            tab,
            drop,
            ratio: None,
        };
        let mv = match (press.grab.tab(), over) {
            (Some(tab), Over::EmptyStage) => pull(tab, None),
            (Some(tab), Over::Square { target, action, .. }) => pull(tab, Some((target, action))),
            (Some(tab), Over::Bar) => StageMove::DockToBar(tab),
            (None, Over::Edge(edge)) => StageMove::SetDockEdge(edge),
            _ => return Released::Nothing,
        };
        Released::Drop(mv)
    }

    /// The drag is given up, or its release was lost: nothing comes of it. What the stage has to do
    /// for that, which is to put a gutter back.
    pub fn cancel(&mut self) -> Option<StageMove> {
        match std::mem::take(self) {
            Self::Moving {
                press:
                    Press {
                        grab: Grab::Gutter(gutter),
                        ..
                    },
                ..
            } => Some(resize(&gutter, gutter.rect.center())),
            _ => None,
        }
    }

    /// The stage of the desk in front, `desk`, changed under what is dragged. A tab that is not on
    /// that desk any more is let go of, and one that came on the stage meanwhile, or went, is a square
    /// from now on, or none.
    pub fn desk_changed(&mut self, desk: &Desk) {
        let Some(press) = self.press_mut() else {
            return;
        };
        let Some(tab) = press.grab.tab() else {
            return;
        };
        let on_stage = desk.is_on_stage(tab);
        let gone = match &mut press.grab {
            Grab::Pill { docked, .. } => {
                *docked = !on_stage;
                desk.index_of(tab).is_none()
            }
            _ => !on_stage,
        };
        if gone {
            *self = Self::Idle;
        }
    }

    /// The window is made anew with everything at `ground`, and the pointer may be over something else
    /// now without having moved. A gutter that is not there any more, or whose split has other room,
    /// is let go of where it is.
    pub fn look_again(&mut self, ground: &Ground<'_>) {
        if let Some(Press {
            grab: Grab::Gutter(held),
            ..
        }) = self.press_mut()
        {
            let same = |g: &Gutter| {
                let (new, old) = (
                    (&g.path, g.axis, g.area),
                    (&held.path, held.axis, held.area),
                );
                new == old
            };
            if !ground.layout.gutters.iter().any(same) {
                *self = Self::Idle;
            }
        }
        if let Self::Moving { press, to, over } = self {
            *over = press.over(*to, ground);
        }
    }

    /// Whether something is dragged, not only pressed.
    pub fn is_moving(&self) -> bool {
        matches!(self, Self::Moving { .. })
    }

    /// Whether what is pressed or dragged is a tab that is only in the bar: once it moves, the
    /// squares have frames.
    pub fn is_of_docked(&self) -> bool {
        matches!(
            self.held(),
            Some(Press {
                grab: Grab::Pill { docked: true, .. },
                ..
            })
        )
    }

    /// Whether a tab is being pulled out of the bar: the squares are framed, to show where it can go
    /// ([`crate::desks::Desks::layout`]).
    pub fn pulls(&self) -> bool {
        self.is_moving() && self.is_of_docked()
    }

    /// Whether a gutter is being dragged: its squares are where the pointer says, at once.
    pub fn resizes(&self) -> bool {
        self.is_moving()
            && matches!(
                self.held(),
                Some(Press {
                    grab: Grab::Gutter(_),
                    ..
                })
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

    fn press_mut(&mut self) -> Option<&mut Press> {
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
            Grab::Gutter(_) => Over::Nothing,
            Grab::Bar => nearest_edge(to, ground.window).map_or(Over::Nothing, Over::Edge),
            Grab::Square(_) if ground.bar.contains(to) => Over::Bar,
            Grab::Pill { .. } if ground.bar.contains(to) => Over::Nothing,
            Grab::Pill { tab, .. } | Grab::Square(tab) => {
                let rects = &ground.layout.rects;
                if !ground.stage.contains(to) {
                    Over::Nothing
                } else if rects.is_empty() {
                    Over::EmptyStage
                } else {
                    let drop = detect_drop(to, rects, Some(*tab));
                    drop.map_or(Over::Nothing, |(target, action, preview)| Over::Square {
                        target,
                        action,
                        preview,
                    })
                }
            }
        }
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

    use crate::bsp::{SplitSide, split_ratio};
    use crate::desks::Desks;

    const WINDOW: TileRect = TileRect::new(0.0, 0.0, 1000.0, 640.0);
    const BAR: TileRect = TileRect::new(0.0, 0.0, 1000.0, 40.0);
    const STAGE: TileRect = TileRect::new(0.0, 40.0, 1000.0, 600.0);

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

    /// Runs `f` with where everything is as the window has it while `drag` is on.
    fn on<R>(
        desks: &Desks,
        drag: &mut StageDrag,
        f: impl FnOnce(&mut StageDrag, &Ground) -> R,
    ) -> R {
        let layout = desks.layout(STAGE, drag.is_of_docked());
        let ground = Ground {
            window: WINDOW,
            bar: BAR,
            stage: STAGE,
            layout: &layout,
        };
        f(drag, &ground)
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

    /// Presses, goes to `to` and lets go there.
    fn dragged(desks: &Desks, begun: Press, to: (f32, f32)) -> Released {
        let mut drag = StageDrag::default();
        drag.press(begun);
        let under_way = on(desks, &mut drag, |d, ground| d.moved(to, ground));
        assert_eq!(under_way, None);
        assert!(drag.is_moving());
        let released = drag.release();
        assert_eq!(drag, StageDrag::Idle);
        released
    }

    fn pull(tab: TabKey, drop: Option<(TabKey, DropAction)>) -> Released {
        Released::Drop(StageMove::PullToStage {
            tab,
            drop,
            ratio: None,
        })
    }

    #[test]
    fn a_press_that_stays_is_a_click() {
        let desks = desks(1, 1);
        for (begun, slop) in [
            (pill(2, true), SLOP_PX),
            (press(Grab::Square(1), (300.0, 60.0)), SLOP_PX),
            (press(Grab::Bar, (900.0, 20.0)), BAR_SLOP_PX),
        ] {
            let mut drag = StageDrag::default();
            assert_eq!(drag.release(), Released::Nothing);
            drag.press(begun.clone());
            let near = (begun.at.0 + slop, begun.at.1);
            assert_eq!(
                on(&desks, &mut drag, |d, ground| d.moved(near, ground)),
                None
            );
            assert!(!drag.is_moving() && !drag.covers() && !drag.pulls());
            assert_eq!(drag.release(), Released::Click(begun.clone()));
            // Once only.
            assert_eq!(drag.release(), Released::Nothing);

            // Further it is a drag, and goes on being one back where it began.
            drag.press(begun.clone());
            let far = (begun.at.0 + slop + 1.0, begun.at.1);
            for to in [far, begun.at] {
                on(&desks, &mut drag, |d, ground| d.moved(to, ground));
                assert!(drag.is_moving() && drag.covers());
            }
            assert!(!matches!(drag.release(), Released::Click(_)));
        }
        // With no button held the pointer drags nothing.
        let mut drag = StageDrag::default();
        on(&desks, &mut drag, |d, ground| {
            d.moved((500.0, 300.0), ground)
        });
        assert_eq!(drag, StageDrag::Idle);
    }

    #[test]
    fn a_pill_dropped_on_an_edge_splits_and_in_the_middle_swaps() {
        let one = desks(1, 1);
        for (to, action) in [
            ((30.0, 300.0), DropAction::Split(SplitSide::Left)),
            ((970.0, 300.0), DropAction::Split(SplitSide::Right)),
            ((500.0, 60.0), DropAction::Split(SplitSide::Top)),
            ((500.0, 620.0), DropAction::Split(SplitSide::Bottom)),
            ((500.0, 340.0), DropAction::Swap),
        ] {
            let released = dragged(&one, pill(2, true), to);
            assert_eq!(released, pull(2, Some((1, action))), "{to:?}");
        }
        // What it would take is shown before, of the square as it is framed.
        let mut drag = StageDrag::default();
        drag.press(pill(2, true));
        assert!(!drag.pulls(), "only pressed");
        on(&one, &mut drag, |d, ground| d.moved((30.0, 300.0), ground));
        assert!(drag.pulls());
        let framed = TileRect::new(10.0, 50.0, 980.0, 580.0);
        let left = Over::Square {
            target: 1,
            action: DropAction::Split(SplitSide::Left),
            preview: framed.half(SplitSide::Left),
        };
        assert!(
            matches!(&drag, StageDrag::Moving { over, .. } if *over == left),
            "{drag:?}"
        );
        // Over the bar, outside the window and beside the squares nothing happens.
        for to in [(500.0, 20.0), (-20.0, 300.0), (500.0, 700.0), (4.0, 300.0)] {
            assert_eq!(
                dragged(&one, pill(2, true), to),
                Released::Nothing,
                "{to:?}"
            );
        }
        // It has an empty stage alone.
        assert_eq!(
            dragged(&desks(0, 2), pill(1, true), (500.0, 300.0)),
            pull(1, None)
        );
    }

    #[test]
    fn a_square_dropped_on_the_bar_is_docked_and_on_itself_stays() {
        let two = desks(2, 0);
        let header = || press(Grab::Square(1), (300.0, 60.0));
        let dock = Released::Drop(StageMove::DockToBar(1));
        assert_eq!(dragged(&two, header(), (700.0, 20.0)), dock);
        assert_eq!(dragged(&two, header(), (300.0, 400.0)), Released::Nothing);
        let swapped = pull(1, Some((2, DropAction::Swap)));
        assert_eq!(dragged(&two, header(), (750.0, 340.0)), swapped);
        // By its pill it goes about the stage the same way; that is in the bar already.
        assert_eq!(dragged(&two, pill(1, false), (750.0, 340.0)), swapped);
        assert_eq!(
            dragged(&two, pill(1, false), (300.0, 400.0)),
            Released::Nothing
        );
        assert_eq!(
            dragged(&two, pill(1, false), (700.0, 20.0)),
            Released::Nothing
        );
        let mut drag = StageDrag::default();
        drag.press(pill(1, false));
        on(&two, &mut drag, |d, ground| d.moved((750.0, 340.0), ground));
        assert!(!drag.pulls() && drag.covers());
    }

    #[test]
    fn the_bar_goes_to_the_edge_it_is_dragged_to() {
        let one = desks(1, 0);
        let bar = || press(Grab::Bar, (900.0, 20.0));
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
            assert_eq!(dragged(&one, bar(), to), released, "{to:?}");
        }
        // A narrow window has no bar at its sides.
        let layout = StageLayout::default();
        let narrow = |to| {
            let ground = Ground {
                window: TileRect::new(0.0, 0.0, NARROW_PX, 640.0),
                bar: BAR,
                stage: STAGE,
                layout: &layout,
            };
            bar().over(to, &ground)
        };
        assert_eq!(narrow((5.0, 320.0)), Over::Nothing);
        assert_eq!(narrow((5.0, 600.0)), Over::Edge(DockEdge::Bottom));
    }

    /// The ratio of the desk's only split.
    fn ratio(desks: &Desks) -> f32 {
        match desks.current().tree() {
            Some(crate::bsp::BspNode::Split { ratio, .. }) => *ratio,
            other => panic!("not split: {other:?}"),
        }
    }

    #[test]
    fn a_cancelled_gutter_goes_back() {
        let mut two = desks(2, 0);
        let set = StageMove::Resize {
            path: Vec::new(),
            ratio: 0.4,
        };
        two.apply(set).unwrap();
        let gutter = two.layout(STAGE, false).gutters.remove(0);
        // Not in its middle: it does not jump under the pointer.
        let at = (gutter.rect.x + 1.0, 300.0);
        let mut drag = StageDrag::default();
        let follow = |drag: &mut StageDrag, two: &mut Desks, x: f32| {
            let mv = on(two, drag, |d, ground| d.moved((at.0 + x, 420.0), ground));
            two.apply(mv.expect("it follows")).unwrap();
            on(two, drag, |d, ground| d.look_again(ground));
            assert!(drag.resizes() && !drag.covers() && !drag.pulls());
            two.layout(STAGE, false).gutters[0].rect.x - gutter.rect.x
        };
        drag.press(press(Grab::Gutter(gutter.clone()), at));
        assert_eq!(drag.cancel(), None, "it never moved");
        drag.press(press(Grab::Gutter(gutter.clone()), at));
        for x in [100.0, -50.0, 200.0] {
            assert!((follow(&mut drag, &mut two, x) - x).abs() < 0.1);
        }
        two.apply(drag.cancel().expect("it goes back")).unwrap();
        assert!((ratio(&two) - 0.4).abs() < 0.001, "{}", ratio(&two));
        assert_eq!(drag, StageDrag::Idle);

        // Let go, it stays where it was dragged, and never goes past what a split allows.
        drag.press(press(Grab::Gutter(gutter.clone()), at));
        follow(&mut drag, &mut two, 5000.0);
        assert_eq!(drag.release(), Released::Nothing);
        assert_eq!(ratio(&two), split_ratio(1.0));

        // Another arrangement has no such gutter.
        drag.press(press(Grab::Gutter(gutter.clone()), at));
        follow(&mut drag, &mut two, 10.0);
        two.apply(StageMove::Solo(1)).unwrap();
        on(&two, &mut drag, |d, ground| d.look_again(ground));
        assert_eq!(drag, StageDrag::Idle);
    }

    #[test]
    fn what_is_dragged_is_let_go_of_when_it_is_gone() {
        let mut desks = desks(2, 1);
        let begin = |begun: Press, desks: &Desks| {
            let mut drag = StageDrag::default();
            drag.press(begun);
            on(desks, &mut drag, |d, ground| {
                d.moved((750.0, 340.0), ground)
            });
            drag
        };
        let mut square = begin(press(Grab::Square(1), (300.0, 60.0)), &desks);
        let mut docked = begin(pill(3, true), &desks);
        let mut bar = begin(press(Grab::Bar, (900.0, 20.0)), &desks);

        // The square is docked meanwhile, and the docked tab comes on the stage.
        desks.apply(StageMove::DockToBar(1)).unwrap();
        let back = StageMove::PullToStage {
            tab: 3,
            drop: None,
            ratio: None,
        };
        desks.apply(back).unwrap();
        for drag in [&mut square, &mut docked, &mut bar] {
            drag.desk_changed(desks.current());
        }
        assert_eq!(square, StageDrag::Idle);
        assert!(docked.is_moving() && !docked.pulls());
        // It is over itself now.
        on(&desks, &mut docked, |d, ground| d.look_again(ground));
        assert_eq!(docked.clone().release(), Released::Nothing);
        // Its tab is not on the desk in front any more.
        desks.apply(StageMove::SwitchDesk(1)).unwrap();
        docked.desk_changed(desks.current());
        assert_eq!(docked, StageDrag::Idle);
        bar.desk_changed(desks.current());
        assert!(bar.is_moving());
    }
}
