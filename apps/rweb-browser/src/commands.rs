//! What the browser's commands do to the stage ([`StageCommand`]): each is a key, or a row of a menu,
//! and most are about the active square.
//!
//! Which move of the stage a command is depends on what is on it now. A command that would change
//! nothing, or be refused, is none ([`StageCommand::to_move`]), so a menu that asks first offers
//! nothing that does nothing.

use std::collections::BTreeMap;

use crate::bsp::{SplitAxis, SplitSide, TileRect, spatial_neighbor};
use crate::desks::{Desks, DockEdge, MobileStageMode, StageMove};
use crate::web::TabKey;

/// How much more of its split a square gets at a time, or how much less.
const GROWS_BY: f32 = 0.05;

/// Something the user has the stage do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageCommand {
    /// Makes the next square on screen the active one, and after the last one the first.
    NextSquare,
    /// Makes the square on this side of the active one the active one.
    GoTo(SplitSide),
    /// Goes to the tab after the active one in the bar, and after the last one to the first.
    NextTab,
    /// Goes to the tab before it, and before the first one to the last.
    PreviousTab,
    /// Docks the active one of several squares, or brings the tab back that was put in the bar last.
    DockOrPull,
    /// Brings that tab back, however many squares there are.
    BringBackLast,
    /// Docks all other squares.
    Alone,
    /// Puts the stage back as it was before one square had it alone, or brings tabs from the bar while
    /// there is room for them.
    Spread,
    /// Docks all other squares, or, when there is none, does what `Spread` does.
    AloneOrSpread,
    /// Spreads the squares evenly.
    Balance,
    /// Moves the active square to this side.
    Carry(SplitSide),
    /// Gives the active square more of the width.
    Wider,
    /// Gives it less of the width.
    Narrower,
    /// Gives it more of the height.
    Taller,
    /// Gives it less of the height.
    Shorter,
    /// Locks the active square.
    Lock,
    /// Unlocks it.
    Unlock,
    /// Brings desk `0`, `1`, ... to the front.
    ShowDesk(usize),
    /// Adds a desk and brings it to the front.
    AddDesk,
    /// Has a narrow window show one square.
    OneSquare,
    /// Has a narrow window show two squares, one above the other.
    TwoSquares,
    /// Puts the bar at this edge of the window.
    BarAt(DockEdge),
}

impl StageCommand {
    /// The move of `desks` that does this, where the squares on screen are at `rects`
    /// ([`Desks::layout`]). `None` when nothing would come of it.
    pub fn to_move(self, desks: &Desks, rects: &BTreeMap<TabKey, TileRect>) -> Option<StageMove> {
        let mv = self.meant(desks, rects)?;
        desks.changes(&mv).then_some(mv)
    }

    /// The move it stands for, whether or not anything would come of it.
    fn meant(self, desks: &Desks, rects: &BTreeMap<TabKey, TileRect>) -> Option<StageMove> {
        // With an empty stage the active tab is one in the bar, which the user does not see.
        let active = desks.current().active();
        let square = active.filter(|tab| desks.is_on_screen(*tab));
        let narrow = |mode| {
            let mv = StageMove::SetMobileMode(mode);
            desks.one_or_two().filter(|other| *other == mv)
        };
        match self {
            Self::NextSquare => {
                let on_screen = desks.on_screen();
                let at = on_screen.iter().position(|tab| Some(*tab) == square)?;
                Some(StageMove::Focus(on_screen[(at + 1) % on_screen.len()]))
            }
            Self::GoTo(toward) => spatial_neighbor(square?, toward, rects).map(StageMove::Focus),
            Self::NextTab => desks.to_step(true),
            Self::PreviousTab => desks.to_step(false),
            Self::DockOrPull => desks.dock_or_pull(),
            Self::BringBackLast => desks.bring_back_last(),
            Self::Alone => square.map(StageMove::Solo),
            Self::Spread => desks.to_spread(),
            Self::AloneOrSpread => desks.solo_or_spread(square?),
            // A narrow window shows its squares as large as each other, whatever the splits are.
            Self::Balance => (!desks.is_narrow()).then_some(StageMove::ResetBalancedGrid),
            Self::Carry(toward) => desks.carry(toward, rects),
            Self::Wider => desks.grow(SplitAxis::Row, GROWS_BY),
            Self::Narrower => desks.grow(SplitAxis::Row, -GROWS_BY),
            Self::Taller => desks.grow(SplitAxis::Col, GROWS_BY),
            Self::Shorter => desks.grow(SplitAxis::Col, -GROWS_BY),
            Self::Lock => {
                let open = square.filter(|tab| !desks.is_locked(*tab));
                open.map(StageMove::ToggleLock)
            }
            Self::Unlock => {
                let locked = square.filter(|tab| desks.is_locked(*tab));
                locked.map(StageMove::ToggleLock)
            }
            Self::ShowDesk(desk) => Some(StageMove::SwitchDesk(desk)),
            Self::AddDesk => Some(StageMove::AddDesk),
            Self::OneSquare => narrow(MobileStageMode::OneUp),
            Self::TwoSquares => narrow(MobileStageMode::TwoUpSplit),
            // What the user sees counts: a narrow window has no bar at a side.
            Self::BarAt(edge) => {
                let is_seen = edge != desks.bar_edge() && !(desks.is_narrow() && edge.is_side());
                is_seen.then_some(StageMove::SetDockEdge(edge))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use StageCommand::{
        AddDesk, Alone, AloneOrSpread, Balance, BarAt, BringBackLast, Carry, DockOrPull, GoTo,
        Lock, Narrower, NextSquare, NextTab, OneSquare, PreviousTab, Shorter, ShowDesk, Spread,
        Taller, TwoSquares, Unlock, Wider,
    };

    const SIDES: [SplitSide; 4] = [
        SplitSide::Left,
        SplitSide::Right,
        SplitSide::Top,
        SplitSide::Bottom,
    ];

    const EDGES: [DockEdge; 4] = [
        DockEdge::Top,
        DockEdge::Left,
        DockEdge::Bottom,
        DockEdge::Right,
    ];

    /// Every command, those of the desks for the first four of them.
    fn all() -> Vec<StageCommand> {
        let mut all = vec![NextSquare];
        all.extend(SIDES.map(GoTo));
        all.extend([NextTab, PreviousTab]);
        all.extend([DockOrPull, BringBackLast]);
        all.extend([Alone, Spread, AloneOrSpread, Balance]);
        all.extend(SIDES.map(Carry));
        all.extend([Wider, Narrower, Taller, Shorter, Lock, Unlock]);
        all.extend((0..4).map(ShowDesk));
        all.extend([AddDesk, OneSquare, TwoSquares]);
        all.extend(EDGES.map(BarAt));
        all
    }

    fn to_move(desks: &Desks, command: StageCommand) -> Option<StageMove> {
        let stage = TileRect::new(0.0, 0.0, 1000.0, 600.0);
        command.to_move(desks, &desks.layout(stage, false).rects)
    }

    /// Does `command`, which does something now.
    fn go(desks: &mut Desks, command: StageCommand) {
        let mv = to_move(desks, command).unwrap_or_else(|| panic!("{command:?} does nothing"));
        desks.apply(mv).expect("a move that is made");
    }

    /// What of all does something now.
    fn offered(desks: &Desks) -> Vec<StageCommand> {
        let mut all = all();
        all.retain(|command| to_move(desks, *command).is_some());
        all
    }

    /// A stage of `n` squares, evenly spread, and the active one the first.
    fn squares(n: usize) -> Desks {
        let mut desks = Desks::new();
        desks.apply(StageMove::OpenGroup(n)).unwrap();
        // The tab that was there before.
        desks.apply(StageMove::Close(1)).unwrap();
        desks
    }

    fn active(desks: &Desks) -> TabKey {
        desks.current().active().unwrap()
    }

    #[test]
    fn only_what_does_something_is_offered() {
        let elsewhere = [ShowDesk(1), ShowDesk(2), AddDesk];
        // The bar is at the top.
        let bar = [DockEdge::Left, DockEdge::Bottom, DockEdge::Right].map(BarAt);
        let with = |own: &[StageCommand]| [own, &elsewhere, &bar].concat();

        // One square, and nothing in the bar: no command puts it there.
        assert_eq!(offered(&squares(1)), with(&[Lock]));
        // It is there all the same once it was one of two, and the other was closed there.
        let mut desks = squares(2);
        let [first, second] = desks.on_screen()[..] else {
            panic!()
        };
        for mv in [
            StageMove::DockToBar(second),
            StageMove::DockToBar(first),
            StageMove::Close(second),
        ] {
            desks.apply(mv).unwrap();
        }
        assert!(desks.on_screen().is_empty());
        let along = [NextTab, PreviousTab];
        let back = [DockOrPull, BringBackLast];
        let own = [&along[..], &back, &[Spread]].concat();
        assert_eq!(offered(&desks), with(&own));
        go(&mut desks, DockOrPull);
        assert_eq!(desks.on_screen(), [active(&desks)]);
        go(&mut desks, Lock);
        assert_eq!(offered(&desks), with(&[Unlock]));
        go(&mut desks, Unlock);
        assert_eq!(offered(&desks), with(&[Lock]));

        // Four, two and two: the first can go down and to the right, and is moved the same ways.
        let mut desks = squares(4);
        let down_right = [SplitSide::Right, SplitSide::Bottom];
        let mut own = vec![NextSquare];
        own.extend(down_right.map(GoTo));
        own.extend(along);
        own.extend([DockOrPull, Alone, AloneOrSpread]);
        own.extend(SIDES.map(Carry));
        own.extend([Wider, Narrower, Taller, Shorter, Lock]);
        assert_eq!(offered(&desks), with(&own));
        // As wide as it can be, and the others beside it.
        while to_move(&desks, Wider).is_some() {
            go(&mut desks, Wider);
        }
        assert!(offered(&desks).contains(&Balance));
        go(&mut desks, Balance);
        assert_eq!(offered(&desks), with(&own));
        go(&mut desks, Alone);
        let own = [&along[..], &back, &[Spread, AloneOrSpread, Lock]].concat();
        assert_eq!(offered(&desks), with(&own));
        go(&mut desks, Spread);
        assert_eq!(desks.on_screen().len(), 4);

        // Another desk is in front, and then there are as many as can be.
        go(&mut desks, ShowDesk(2));
        let own = [Lock, ShowDesk(0), ShowDesk(1), AddDesk];
        assert_eq!(offered(&desks), [&own[..], &bar].concat());
        while to_move(&desks, AddDesk).is_some() {
            go(&mut desks, AddDesk);
        }
        assert_eq!(desks.current_index(), 8);
        let mut own = vec![Lock];
        own.extend((0..4).map(ShowDesk));
        own.extend(bar);
        assert_eq!(offered(&desks), own);
        assert_eq!(to_move(&desks, ShowDesk(8)), None, "it is in front");
        assert_eq!(to_move(&desks, ShowDesk(9)), None, "there is none");
    }

    #[test]
    fn a_narrow_window_is_asked_for_one_square_or_two() {
        let mut desks = squares(4);
        assert_eq!(to_move(&desks, OneSquare), None);
        assert_eq!(to_move(&desks, TwoSquares), None);
        desks.apply(StageMove::Resized(500.0)).unwrap();
        // The one that shows has no neighbour and no gutter there.
        let own = [NextTab, PreviousTab, DockOrPull, Alone, AloneOrSpread, Lock];
        let elsewhere = [ShowDesk(1), ShowDesk(2), AddDesk];
        assert_eq!(
            offered(&desks),
            [&own[..], &elsewhere, &[TwoSquares, BarAt(DockEdge::Bottom)]].concat()
        );
        go(&mut desks, TwoSquares);
        let first = active(&desks);
        assert_eq!(desks.on_screen().len(), 2);
        go(&mut desks, GoTo(SplitSide::Bottom));
        assert_ne!(active(&desks), first);
        go(&mut desks, NextSquare);
        assert_eq!(active(&desks), first);
        go(&mut desks, OneSquare);
        assert_eq!(desks.on_screen(), [first]);
    }

    #[test]
    fn what_a_narrow_window_would_not_show_is_not_offered() {
        // One square: there is no other to show.
        let mut desks = squares(1);
        desks.apply(StageMove::Resized(500.0)).unwrap();
        assert_eq!(to_move(&desks, TwoSquares), None);
        assert_eq!(to_move(&desks, OneSquare), None);
        // Which is what the button for it says.
        let mut desks = squares(4);
        go(&mut desks, Wider);
        desks.apply(StageMove::Resized(500.0)).unwrap();
        assert_eq!(to_move(&desks, TwoSquares), desks.one_or_two());
        // How the squares lie besides, and how large they are, is not to be seen.
        for tab in desks.current().squares() {
            desks.apply(StageMove::Focus(tab)).unwrap();
            for command in [Balance].into_iter().chain(SIDES.map(Carry)) {
                assert_eq!(to_move(&desks, command), None, "{command:?}");
            }
        }
        go(&mut desks, TwoSquares);
        assert_eq!(to_move(&desks, Balance), None);
        // One above the other: they change places, and no other comes for one of them.
        let stage = desks.current().squares();
        for (at, tab) in stage.into_iter().enumerate() {
            let mut desks = desks.clone();
            desks.apply(StageMove::Focus(tab)).unwrap();
            let [above, below] = desks.on_screen()[..] else {
                panic!()
            };
            let (way, other) = match tab == above {
                true => (SplitSide::Bottom, SplitSide::Top),
                false => (SplitSide::Top, SplitSide::Bottom),
            };
            for side in [SplitSide::Left, SplitSide::Right, other] {
                assert_eq!(to_move(&desks, Carry(side)), None, "{at} to {side:?}");
            }
            go(&mut desks, Carry(way));
            assert_eq!(desks.on_screen(), [below, above], "{at}");
            assert_eq!(active(&desks), tab);
            go(&mut desks, Carry(other));
            assert_eq!(desks.on_screen(), [above, below], "{at}, and back");
        }
    }

    #[test]
    fn tabs_are_shown_side_by_side_where_more_of_them_come_to_show() {
        // The first of three squares shows, with a tab in the bar: it alone would show after it, too.
        let mut desks = squares(4);
        desks.apply(StageMove::DockToBar(5)).unwrap();
        assert_eq!(desks.on_screen().len(), 3);
        assert_eq!(to_move(&desks, Spread), Some(StageMove::Spread));
        desks.apply(StageMove::Resized(500.0)).unwrap();
        let first = active(&desks);
        for shows in [1, 2] {
            assert_eq!(desks.on_screen().len(), shows);
            assert_eq!(to_move(&desks, Spread), None, "{shows}");
            // The button in the bar goes the other way then.
            assert_eq!(desks.spread_or_solo(), Some(StageMove::Solo(first)));
            go(&mut desks, if shows == 1 { TwoSquares } else { OneSquare });
        }
        // Back to where it was alone, also where only one shows: the others are on the stage again.
        for mode in [OneSquare, TwoSquares] {
            go(&mut desks, Alone);
            assert_eq!(to_move(&desks, Spread), Some(StageMove::Spread));
            go(&mut desks, AloneOrSpread);
            assert_eq!(desks.current().squares().len(), 3);
            if mode == OneSquare {
                go(&mut desks, TwoSquares);
            }
        }
        // One that never had others beside it: a second one shows, or none does.
        desks.apply(StageMove::SwitchDesk(1)).unwrap();
        desks.apply(StageMove::OpenGroup(1)).unwrap();
        for command in [Spread, AloneOrSpread] {
            assert_eq!(to_move(&desks, command), Some(StageMove::Spread));
        }
        desks
            .apply(StageMove::SetMobileMode(MobileStageMode::OneUp))
            .unwrap();
        for command in [Spread, AloneOrSpread] {
            assert_eq!(to_move(&desks, command), None);
        }
        assert_eq!(desks.spread_or_solo(), None);
        // On an empty stage one shows that did not.
        desks.apply(StageMove::DockToBar(active(&desks))).unwrap();
        assert_eq!(to_move(&desks, Spread), Some(StageMove::Spread));
    }

    #[test]
    fn the_bar_goes_where_it_is_not_and_would_be_seen() {
        let mut desks = squares(2);
        let at = |desks: &Desks| {
            let mut edges = EDGES.to_vec();
            edges.retain(|edge| to_move(desks, BarAt(*edge)).is_some());
            edges
        };
        for edge in [DockEdge::Bottom, DockEdge::Right, DockEdge::Top] {
            go(&mut desks, BarAt(edge));
            assert_eq!(desks.bar_edge(), edge);
            assert_eq!(
                at(&desks),
                EDGES.into_iter().filter(|e| *e != edge).collect::<Vec<_>>()
            );
        }
        // A narrow window has no room for a rail: that of a wide one is at the top there.
        go(&mut desks, BarAt(DockEdge::Left));
        desks.apply(StageMove::Resized(500.0)).unwrap();
        assert_eq!(at(&desks), [DockEdge::Bottom]);
        go(&mut desks, BarAt(DockEdge::Bottom));
        assert_eq!(at(&desks), [DockEdge::Top]);
        desks.apply(StageMove::Resized(1000.0)).unwrap();
        assert_eq!(desks.bar_edge(), DockEdge::Bottom);
    }

    #[test]
    fn the_next_square_is_the_one_after_it_and_after_the_last_the_first() {
        for n in 2..=4 {
            let mut desks = squares(n);
            let order = desks.on_screen();
            let mut came = Vec::new();
            for _ in 0..n {
                came.push(active(&desks));
                go(&mut desks, NextSquare);
            }
            assert_eq!(came, order);
            assert_eq!(active(&desks), order[0]);
        }
    }

    #[test]
    fn a_square_is_alone_and_side_by_side_with_the_others_again() {
        let mut desks = squares(3);
        let all = desks.on_screen();
        desks.apply(StageMove::Focus(all[1])).unwrap();
        go(&mut desks, AloneOrSpread);
        assert_eq!(desks.on_screen(), [all[1]]);
        go(&mut desks, AloneOrSpread);
        assert_eq!(desks.on_screen().len(), 3);
        assert_eq!(active(&desks), all[1]);
        go(&mut desks, DockOrPull);
        assert_eq!(
            to_move(&desks, AloneOrSpread),
            Some(StageMove::Solo(active(&desks)))
        );
        // It is for a square: none of an empty stage.
        while !desks.on_screen().is_empty() {
            let mv = StageMove::DockToBar(active(&desks));
            desks.apply(mv).unwrap();
        }
        assert_eq!(to_move(&desks, AloneOrSpread), None);
    }

    #[test]
    fn one_key_docks_the_active_square_and_brings_it_back() {
        let mut desks = squares(4);
        go(&mut desks, Wider);
        let stage = |desks: &Desks| desks.current().tree().cloned();
        let as_it_was = stage(&desks);
        // Down to one, which stays, and what was docked last is what comes back.
        let first = active(&desks);
        for _ in 0..3 {
            go(&mut desks, DockOrPull);
        }
        let last = active(&desks);
        assert_eq!(desks.on_screen(), [last]);
        go(&mut desks, DockOrPull);
        assert_eq!(desks.on_screen().len(), 2);
        go(&mut desks, DockOrPull);
        assert_eq!(desks.on_screen(), [last]);
        for _ in 0..3 {
            go(&mut desks, BringBackLast);
        }
        assert_eq!((stage(&desks), active(&desks)), (as_it_was, first));
        assert_eq!(to_move(&desks, BringBackLast), None, "the bar is empty");
    }

    #[test]
    fn the_square_on_a_side_is_the_one_beside_it_there() {
        let mut desks = squares(4);
        let [a, b, c, d] = desks.on_screen()[..] else {
            panic!()
        };
        // Two rows of two: left, right, above and below each.
        for (from, around) in [
            (a, [None, Some(b), None, Some(c)]),
            (b, [Some(a), None, None, Some(d)]),
            (c, [None, Some(d), Some(a), None]),
            (d, [Some(c), None, Some(b), None]),
        ] {
            desks.apply(StageMove::Focus(from)).unwrap();
            let found = SIDES.map(|side| to_move(&desks, GoTo(side)));
            assert_eq!(found, around.map(|to| to.map(StageMove::Focus)), "{from}");
        }
    }

    #[test]
    fn a_square_grows_and_gives_way_a_little_at_a_time() {
        let mut desks = squares(4);
        let stage = TileRect::new(0.0, 0.0, 1000.0, 600.0);
        let size = |desks: &Desks| {
            let rect = desks.layout(stage, false).rects[&active(desks)];
            (rect.w, rect.h)
        };
        let (w, h) = size(&desks);
        go(&mut desks, Wider);
        assert!(size(&desks).0 > w && size(&desks).1 == h);
        go(&mut desks, Narrower);
        go(&mut desks, Narrower);
        assert!(size(&desks).0 < w && size(&desks).1 == h);
        go(&mut desks, Taller);
        assert!(size(&desks).1 > h);
        go(&mut desks, Shorter);
        go(&mut desks, Shorter);
        assert!(size(&desks).1 < h);
        // The last square is after its gutters: it grows all the same.
        let last = *desks.on_screen().last().unwrap();
        desks.apply(StageMove::Focus(last)).unwrap();
        let (w, h) = size(&desks);
        go(&mut desks, Wider);
        go(&mut desks, Taller);
        assert!(size(&desks).0 > w && size(&desks).1 > h);
    }
}
