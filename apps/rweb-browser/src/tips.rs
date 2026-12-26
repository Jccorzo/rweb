//! The tips of the browser's own buttons: a line that says what a button does which shows only a sign, what
//! a tab in the bar is and how many a desk has, while the pointer rests there. Which one shows
//! ([`ButtonTips`]) and where ([`Room::place`]).
//!
//! These are no tooltips of pages, whose rules are in [`crate::tip`]. A page's say what the page says and
//! lie over it, and the keyboard focus brings them too. These say what the browser says, are for the
//! pointer alone, and never lie over a page: a web view would be over them there, and what the browser
//! says does not belong on a page. So they are in the bar, or in the row or the overlay their button is in.

use std::time::Duration;

use crate::bsp::TileRect;
use crate::desks::DockEdge;
use crate::providers::ProviderId;
use crate::tip::REST;
use crate::web::TabKey;

/// How long after one tip went another shows at once, for a pointer that goes along the buttons.
pub const AGAIN: Duration = Duration::from_millis(300);

/// How high a tip is, in pixels.
pub const HIGH_PX: f32 = 24.0;

/// How far a tip is from its button, and from the ends of the row they are in, in pixels.
const GAP_PX: f32 = 4.0;

/// How far it is from the sides of the window and of a rail at least, in pixels.
const MARGIN_PX: f32 = 8.0;

/// How wide it is at least, in pixels, unless all it says is shorter: with less no word can be read.
const LEAST_PX: f32 = 40.0;

/// What has a tip.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tip {
    /// The dot of this desk in the bar: `0`, `1`, ...
    Desk(usize),
    /// The pill of this tab.
    Pill(TabKey),
    /// The button on it that closes the tab.
    Close(TabKey),
    /// The button that opens the composer.
    NewTab,
    /// The bar's button that brings tabs on the stage, or gives the active square all of it.
    Spread,
    /// The button of the menu.
    Menu,
    /// The button that goes back, in the header of this tab's square, as are the ones after it.
    Back(TabKey),
    /// The one that goes forward.
    Forward(TabKey),
    /// The one that loads the page again, or asks a service again.
    Reload(TabKey),
    /// The one that stops the load.
    Stop(TabKey),
    /// The badge of the engine or of the service.
    Badge(TabKey),
    /// The one that says how large the texts are, and has them as large as usual again.
    TextSize(TabKey),
    /// The shield.
    Lock(TabKey),
    /// The one that gives the square the stage alone.
    Solo(TabKey),
    /// The one that puts the square in the bar.
    Dock(TabKey),
    /// The one that closes the square and its tab.
    CloseSquare(TabKey),
    /// The one that takes away what the browser has to say of this tab.
    Dismiss(TabKey),
    /// The one that goes to the match before, in the row of find.
    FindPrevious,
    /// The one that goes to the next match.
    FindNext,
    /// The one that closes find.
    FindClose,
    /// The one that closes the devtools drawer.
    CloseDevtools,
    /// The one that closes what the badge opens.
    CloseBadge,
    /// The one that puts the bar at this edge, in a menu.
    BarAt(DockEdge),
    /// The one that has this service be asked too, or not, in the composer.
    Service(ProviderId),
}

impl Tip {
    /// Whether these two are one button to the user: while a page loads, the one that loads it again is the
    /// one that stops that.
    fn is_same_button(self, other: Self) -> bool {
        match (self, other) {
            (Self::Reload(a), Self::Stop(b)) | (Self::Stop(a), Self::Reload(b)) => a == b,
            _ => self == other,
        }
    }
}

/// What decides which tip shows: at most one does. It is told what the pointer and the user did, by a clock
/// that is its caller's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ButtonTips {
    /// What the pointer is on, and from when on its tip shows.
    pointer: Option<(Tip, Duration)>,
    /// The one that showed last, and when it went.
    last: Option<(Tip, Duration)>,
    /// The user pressed something: none shows until the pointer comes to something else, or comes again.
    sent_away: bool,
}

impl ButtonTips {
    /// What the pointer is on, whether or not its tip shows.
    pub fn pointed(&self) -> Option<Tip> {
        self.pointer.map(|(on, _)| on)
    }

    /// The pointer is on `on`, or on nothing that has a tip. Whether that is news.
    pub fn pointer(&mut self, on: Option<Tip>, now: Duration) -> bool {
        if self.pointed() == on {
            return false;
        }
        self.goes(now);
        let was = self.pointed();
        let goes_along = |on: Tip| {
            let last = self.last.filter(|(last, _)| *last != on);
            last.is_some_and(|(_, went)| now.saturating_sub(went) < AGAIN)
        };
        self.pointer = on.map(|on| match goes_along(on) {
            true => (on, now),
            false => (on, now + REST),
        });
        self.sent_away &= was.zip(on).is_some_and(|(was, on)| was.is_same_button(on));
        true
    }

    /// What the pointer was on is not under it any more, though the pointer did not move. One that was sent
    /// away stays so if it comes back there: the button that loads a page again does once the page is there,
    /// and meanwhile the one that stops the load is in its place.
    pub fn lost(&mut self, now: Duration) {
        if !self.sent_away {
            self.pointer(None, now);
        }
    }

    /// The wheel of the pointer was turned, or what was scrolled with it glides on. A tip that shows goes for
    /// good; one that is waited for is waited for from now on.
    pub fn turned(&mut self, now: Duration) {
        if self.shown(now).is_some() {
            self.send_away(now);
        } else if let Some((_, from)) = &mut self.pointer {
            *from = now + REST;
        }
    }

    /// The user pressed a key or a button of the pointer, or has something else before them now.
    pub fn send_away(&mut self, now: Duration) {
        self.goes(now);
        self.sent_away = true;
    }

    /// The tip that shows at `now`, if one does, goes with that.
    fn goes(&mut self, now: Duration) {
        if let Some(on) = self.shown(now) {
            self.last = Some((on, now));
        }
    }

    /// What the tip that shows at `now` is of.
    pub fn shown(&self, now: Duration) -> Option<Tip> {
        let (on, from) = self.pointer.filter(|_| !self.sent_away)?;
        (now >= from).then_some(on)
    }

    /// How long after `now` one shows, if the pointer stays where it is.
    pub fn due(&self, now: Duration) -> Option<Duration> {
        let (_, from) = self.pointer.filter(|_| !self.sent_away)?;
        from.checked_sub(now).filter(|left| !left.is_zero())
    }
}

/// Where the tip of a button may be: never over a page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Room {
    /// Below the `bar`, which is at the top of the `window`. A header of a square or the row of find is there.
    Below {
        /// The bar.
        bar: TileRect,
        /// All of the window.
        window: TileRect,
    },
    /// In this rail, below the button or above it.
    Rail(TileRect),
    /// In this row, right of the button or left of it.
    Row(TileRect),
}

impl Room {
    /// Where the tip of `button` is that is `wide` pixels wide with all it says. It is narrower where there
    /// is less room. `None` where there is none, or where nobody can say yet.
    pub fn place(self, button: TileRect, wide: f32) -> Option<TileRect> {
        let (middle, center) = button.center();
        // At a whole pixel, for a sharp line around it.
        let centered = |y: f32| TileRect::new((middle - wide / 2.0).round(), y, wide, HIGH_PX);
        let (tip, room) = match self {
            Self::Below { bar, window } => {
                let from = bar.y + bar.h + GAP_PX;
                let high = window.y + window.h - from;
                let below = TileRect::new(window.x, from, window.w, high);
                (centered(from), within(below, MARGIN_PX))
            }
            Self::Rail(rail) => {
                let below = button.y + button.h + GAP_PX;
                let above = button.y - GAP_PX - HIGH_PX;
                let fits = below + HIGH_PX <= rail.y + rail.h;
                let tip = centered(if fits { below } else { above });
                (tip, within(rail, MARGIN_PX))
            }
            Self::Row(row) => {
                let row = within(row, GAP_PX);
                let from = button.x + button.w + GAP_PX;
                let right = TileRect::new(from, row.y, row.x + row.w - from, row.h);
                let to = button.x - GAP_PX;
                let left = TileRect::new(row.x, row.y, to - row.x, row.h);
                let y = center - HIGH_PX / 2.0;
                match right.w >= wide || right.w >= left.w {
                    true => (TileRect::new(from, y, wide, HIGH_PX), right),
                    false => (TileRect::new(to - wide, y, wide, HIGH_PX), left),
                }
            }
        };
        if ![button, tip, room].into_iter().all(is_somewhere) {
            return None;
        }
        let place = tip.kept_in(room);
        (place.w >= LEAST_PX.min(wide) && place.h >= HIGH_PX).then_some(place)
    }
}

/// `room` without `margin` pixels at its left and at its right.
fn within(room: TileRect, margin: f32) -> TileRect {
    TileRect::new(room.x + margin, room.y, room.w - 2.0 * margin, room.h)
}

/// Whether there is any room in `rect`, and every number of it is one.
fn is_somewhere(rect: TileRect) -> bool {
    let TileRect { x, y, w, h } = rect;
    [x, y, w, h].iter().all(|v| v.is_finite()) && w > 0.0 && h > 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Tip = Tip::Back(1);
    const B: Tip = Tip::Forward(1);

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    /// The pointer is on `on` for long enough at 1000 ms.
    fn resting(on: Tip) -> ButtonTips {
        let mut tips = ButtonTips::default();
        assert!(tips.pointer(Some(on), ms(1000) - REST));
        assert_eq!(tips.shown(ms(1000)), Some(on));
        tips
    }

    #[test]
    fn it_shows_once_the_pointer_rested_and_goes_with_it() {
        let mut tips = ButtonTips::default();
        assert_eq!((tips.shown(ms(0)), tips.due(ms(0))), (None, None));
        assert!(tips.pointer(Some(A), ms(100)));
        assert_eq!(tips.due(ms(100)), Some(REST));
        // It moves on it, and that is no news.
        assert!(!tips.pointer(Some(A), ms(400)));
        assert_eq!(tips.due(ms(400)), Some(ms(200)));
        assert_eq!(tips.shown(ms(599)), None);
        assert_eq!(tips.shown(ms(600)), Some(A));
        assert_eq!(tips.due(ms(600)), None);
        assert_eq!(tips.shown(ms(60_000)), Some(A));
        assert!(tips.pointer(None, ms(60_000)));
        assert_eq!(tips.shown(ms(60_000)), None);
        assert_eq!((tips.pointed(), tips.due(ms(60_000))), (None, None));
    }

    #[test]
    fn the_next_one_shows_at_once_while_the_pointer_goes_along_them() {
        for (after, at_once) in [(0, true), (299, true), (300, false), (5000, false)] {
            let mut tips = resting(A);
            if after > 0 {
                tips.pointer(None, ms(1000));
            }
            let now = ms(1000 + after);
            assert!(tips.pointer(Some(B), now));
            assert_eq!(tips.shown(now), at_once.then_some(B), "{after}");
            assert_eq!(tips.due(now), (!at_once).then_some(REST), "{after}");
            assert_eq!(tips.shown(now + REST), Some(B));
        }
        // One that the pointer passed, and that never showed, is none that went.
        let mut tips = ButtonTips::default();
        tips.pointer(Some(A), ms(0));
        tips.pointer(Some(B), ms(10));
        assert_eq!(tips.due(ms(10)), Some(REST));
        // Nor is another one the one it was on before.
        let mut tips = resting(A);
        tips.pointer(None, ms(1000));
        tips.pointer(Some(A), ms(1010));
        assert_eq!(tips.due(ms(1010)), Some(REST));
    }

    #[test]
    fn it_is_sent_away_until_the_pointer_is_elsewhere_or_comes_again() {
        let mut tips = resting(A);
        tips.send_away(ms(1000));
        assert_eq!(tips.shown(ms(1000)), None);
        assert_eq!(tips.due(ms(1000)), None);
        // It stays on it, and goes about there.
        assert!(!tips.pointer(Some(A), ms(1100)));
        assert_eq!(tips.shown(ms(60_000)), None);
        // It leaves and comes again.
        tips.pointer(None, ms(60_000));
        tips.pointer(Some(A), ms(60_010));
        assert_eq!(tips.due(ms(60_010)), Some(REST));
        // Before it showed at all, too.
        tips.send_away(ms(60_020));
        assert_eq!(tips.shown(ms(70_000)), None);
        // And on another one.
        tips.pointer(Some(B), ms(70_000));
        assert_eq!(tips.shown(ms(70_000) + REST), Some(B));
        // With the pointer on nothing there is none to send away, and the next one comes as ever.
        let mut tips = ButtonTips::default();
        tips.send_away(ms(0));
        tips.pointer(Some(A), ms(10));
        assert_eq!(tips.shown(ms(10) + REST), Some(A));
    }

    #[test]
    fn it_goes_with_its_button_and_stays_away_only_if_it_was_sent() {
        let mut tips = resting(A);
        tips.lost(ms(1000));
        assert_eq!((tips.shown(ms(1000)), tips.pointed()), (None, None));
        // The button is back, and the pointer moves on it.
        assert!(tips.pointer(Some(A), ms(1100)));
        assert_eq!(tips.due(ms(1100)), Some(REST));
        tips.send_away(ms(1200));
        tips.lost(ms(1300));
        assert!(!tips.pointer(Some(A), ms(1400)));
        assert_eq!((tips.shown(ms(60_000)), tips.due(ms(1400))), (None, None));
        // The pointer went to something else meanwhile.
        tips.lost(ms(1500));
        tips.pointer(None, ms(1600));
        tips.pointer(Some(A), ms(1700));
        assert_eq!(tips.due(ms(1700)), Some(REST));
    }

    #[test]
    fn it_stays_away_while_its_button_does_something_else_for_a_time() {
        let (reload, stop) = (Tip::Reload(1), Tip::Stop(1));
        for (first, then) in [(reload, stop), (stop, reload)] {
            let mut tips = resting(first);
            tips.send_away(ms(1000));
            for on in [then, first] {
                tips.lost(ms(1100));
                assert!(tips.pointer(Some(on), ms(1200)));
                assert_eq!((tips.shown(ms(60_000)), tips.due(ms(1200))), (None, None));
            }
            // That of another tab is another button.
            tips.pointer(Some(Tip::Stop(2)), ms(1300));
            assert_eq!(tips.due(ms(1300)), Some(REST));
        }
        // It has a tip for each, unless it was sent away.
        let mut tips = resting(reload);
        tips.pointer(Some(stop), ms(1000));
        assert_eq!(tips.shown(ms(1000)), Some(stop));
    }

    // --- Where ---------------------------------------------------------------------------------

    const WINDOW: TileRect = TileRect::new(0.0, 0.0, 1000.0, 700.0);
    const BAR: TileRect = TileRect::new(0.0, 0.0, 1000.0, 40.0);

    /// A button of the usual size around this point.
    fn button(x: f32, y: f32) -> TileRect {
        TileRect::new(x - 12.0, y - 12.0, 24.0, 24.0)
    }

    fn right(rect: TileRect) -> f32 {
        rect.x + rect.w
    }

    /// All of `tip` is in `room`.
    fn assert_in(tip: TileRect, room: TileRect) {
        assert_eq!(tip.kept_in(room), tip, "in {room:?}");
        assert_eq!(tip.h, HIGH_PX);
    }

    #[test]
    fn below_a_bar_at_the_top_it_is_in_the_middle_and_in_the_window() {
        let (bar, window) = (BAR, WINDOW);
        let room = Room::Below { bar, window };
        // As high as this at most are the rows that lie below the bar.
        let row = TileRect::new(8.0, 40.0, 984.0, 34.0);
        for x in [12.0, 60.0, 500.0, 940.0, 988.0] {
            let tip = room.place(button(x, 20.0), 200.0).unwrap();
            assert_in(tip, row);
            assert_eq!(tip.w, 200.0);
            if (200.0..800.0).contains(&x) {
                assert_eq!(tip.center().0, x);
            }
        }
        // One that is wider than the window is cut.
        let tip = room.place(button(500.0, 20.0), 5000.0).unwrap();
        assert_eq!((tip.x, tip.w), (8.0, 984.0));
        // The window need not begin at nought.
        let by = |r: TileRect| TileRect::new(r.x + 20.0, r.y + 20.0, r.w, r.h);
        let room = Room::Below {
            bar: by(BAR),
            window: by(WINDOW),
        };
        let tip = room.place(by(button(12.0, 20.0)), 200.0).unwrap();
        assert_eq!((tip.x, tip.y), (28.0, 64.0));
        // It is no higher than the bar alone.
        let window = TileRect { h: 60.0, ..WINDOW };
        let room = Room::Below { bar, window };
        assert_eq!(room.place(button(500.0, 20.0), 200.0), None);
    }

    #[test]
    fn in_a_rail_it_is_below_its_button_or_above_the_last_ones() {
        for x in [0.0, 790.0] {
            let rail = TileRect::new(x, 0.0, 210.0, 700.0);
            let inside = TileRect::new(x + 8.0, 0.0, 194.0, 700.0);
            for y in [20.0, 300.0, 660.0, 661.0, 688.0] {
                let button = button(x + 20.0, y);
                let tip = Room::Rail(rail).place(button, 120.0).unwrap();
                assert_in(tip, inside);
                let below = tip.y >= button.y + button.h;
                assert_eq!(below, y <= 660.0, "{y}");
                assert!(below || tip.y + tip.h <= button.y);
                // Wider than the rail it is as wide as that has room for.
                let tip = Room::Rail(rail).place(button, 700.0).unwrap();
                assert_in(tip, inside);
                assert_eq!(tip.w, inside.w);
            }
        }
    }

    #[test]
    fn in_a_row_it_is_beside_its_button_where_there_is_room() {
        let row = TileRect::new(100.0, 660.0, 500.0, 40.0);
        let place = |x: f32, wide: f32| {
            let button = button(x, 680.0);
            let tip = Room::Row(row).place(button, wide).unwrap();
            assert_in(tip, within(row, GAP_PX));
            assert_eq!(tip.center().1, 680.0);
            // Never over the button itself.
            assert_eq!(tip.common(button), None);
            (tip, tip.x > button.x)
        };
        for (x, is_right) in [(120.0, true), (380.0, true), (381.0, false), (580.0, false)] {
            assert_eq!(place(x, 200.0).1, is_right, "{x}");
        }
        // With room for all of it on neither side it is on the wider one, and cut.
        let (tip, is_right) = place(300.0, 400.0);
        assert!(is_right);
        assert_eq!((tip.x, right(tip)), (316.0, 596.0));
        let (tip, is_right) = place(400.0, 400.0);
        assert!(!is_right);
        assert_eq!((tip.x, right(tip)), (104.0, 384.0));
        // So it is in a row that is narrower than all it says.
        let narrow = TileRect { w: 90.0, ..row };
        let tip = Room::Row(narrow).place(button(120.0, 680.0), 400.0);
        assert_eq!(tip.unwrap().w, 50.0);
    }

    #[test]
    fn there_is_none_where_there_is_no_room_for_it() {
        let row = TileRect::new(0.0, 0.0, 100.0, 34.0);
        // No side has any, or too little for a word. What says less has enough with that.
        for (wide, w) in [(100.0, 100.0), (40.0, 100.0)] {
            let button = TileRect::new(50.0 - wide / 2.0, 5.0, wide, HIGH_PX);
            assert_eq!(Room::Row(row).place(button, w), None);
        }
        let button = TileRect::new(30.0, 5.0, 40.0, HIGH_PX);
        assert_eq!(Room::Row(row).place(button, 20.0).unwrap().w, 20.0);
        // It is cut in its width and never in its height.
        let low = TileRect { h: 23.0, ..row };
        assert_eq!(Room::Row(low).place(self::button(20.0, 12.0), 40.0), None);
        let low = TileRect::new(0.0, 0.0, 210.0, 23.0);
        assert_eq!(Room::Rail(low).place(self::button(20.0, 12.0), 40.0), None);
    }

    #[test]
    fn what_has_no_size_or_no_place_has_no_tip() {
        let rooms = [
            Room::Below {
                bar: BAR,
                window: WINDOW,
            },
            Room::Rail(TileRect::new(0.0, 0.0, 210.0, 700.0)),
            Room::Row(BAR),
        ];
        let at = button(100.0, 20.0);
        for room in rooms {
            assert!(room.place(at, 100.0).is_some());
            for wide in [0.0, -5.0, f32::NAN, f32::INFINITY] {
                assert_eq!(room.place(at, wide), None, "{room:?}, {wide}");
            }
            for bad in [f32::NAN, f32::INFINITY] {
                let places = [
                    TileRect { x: bad, ..at },
                    TileRect { y: bad, ..at },
                    TileRect { w: bad, ..at },
                    TileRect { h: bad, ..at },
                ];
                for at in places {
                    assert_eq!(room.place(at, 100.0), None, "{room:?}, {at:?}");
                }
            }
            for at in [TileRect { w: 0.0, ..at }, TileRect { h: 0.0, ..at }] {
                assert_eq!(room.place(at, 100.0), None, "{room:?}, {at:?}");
            }
        }
        let nowhere = TileRect::new(f32::NAN, 0.0, 100.0, 40.0);
        for room in [Room::Rail(nowhere), Room::Row(nowhere)] {
            assert_eq!(room.place(at, 100.0), None);
        }
        assert_eq!(Room::Row(TileRect::default()).place(at, 100.0), None);
    }
}
