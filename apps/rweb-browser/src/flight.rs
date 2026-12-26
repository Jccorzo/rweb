//! How the squares move: the arc a tab flies between the bar and the stage ([`BezierFlight`]),
//! the spring that takes a square from one place to the next ([`RectSpring`]), and all that moves
//! on a stage now ([`StageMotion`]).
//!
//! Nothing here reads a clock. Every time is a [`Duration`] on whatever clock the caller has, and
//! where something is at a time is computed from when it began, so it does not depend on how often
//! anybody looked.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::bsp::{StageLayout, TileRect};
use crate::desks::{DockEdge, StageEffect};
use crate::web::TabKey;

/// How long a square flies to the bar.
pub const TO_BAR: Duration = Duration::from_millis(380);

/// How long a tab flies to the stage.
pub const TO_STAGE: Duration = Duration::from_millis(420);

/// How long the pill of a tab that landed in the bar stands out.
pub const PULSE: Duration = Duration::from_millis(240);

/// How much of a flying card shows at the bar's end of its way.
const BAR_OPACITY: f32 = 0.35;

/// How stiff a square's spring is, in radians per second.
const OMEGA: f32 = 22.0;

/// How near a square has to be to its place to be there, in pixels.
const AT_REST_PX: f32 = 0.5;

/// How far apart the moments are at which it is looked whether squares will cross. In that time one goes
/// less far than a page is wide that anybody could read.
const LOOKS_AHEAD: Duration = Duration::from_millis(8);

/// Which way a tab flies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlightDir {
    /// From the stage to its place in the bar.
    ToBar,
    /// From the bar to its place on the stage.
    ToStage,
}

impl FlightDir {
    /// How long it takes.
    pub fn duration(self) -> Duration {
        match self {
            Self::ToBar => TO_BAR,
            Self::ToStage => TO_STAGE,
        }
    }
}

/// Which tabs fly for `effects`, and which way: `before` and `after` are the squares on screen before
/// the move that had them, and after it. One that is on screen at neither end of its way does not (a
/// narrow window does not show every square). Nor does any while one page takes the place of
/// another, alone on the screen before and after: going from tab to tab shows the page at once, unless
/// the user `dropped` it there, and sees it come from where the pointer is.
pub fn flights(
    effects: &[StageEffect],
    before: &[TabKey],
    after: &[TabKey],
    dropped: bool,
) -> Vec<(TabKey, FlightDir)> {
    if before.len() == 1 && after.len() == 1 && !dropped {
        return Vec::new();
    }
    let flies = effects.iter().filter_map(|effect| match effect {
        StageEffect::FlyToStage(tab) if after.contains(tab) => Some((*tab, FlightDir::ToStage)),
        StageEffect::FlyToBar(tab) | StageEffect::AutoDocked(tab) if before.contains(tab) => {
            Some((*tab, FlightDir::ToBar))
        }
        _ => None,
    });
    flies.collect()
}

/// How a flying card looks at a moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlightPose {
    /// Where it is, and how large.
    pub rect: TileRect,
    /// Its corner radius, in pixels: its square's at the stage, a pill's at the bar.
    pub radius: f32,
    /// How much of it shows, up to 1.
    pub opacity: f32,
}

impl FlightPose {
    /// At the stage's end of its way: as the square it was, or will be.
    pub fn at_square(look: TileLook) -> Self {
        Self {
            rect: look.rect,
            radius: look.radius,
            opacity: 1.0,
        }
    }

    /// At the bar's end of its way: on its pill, as round as that.
    pub fn at_pill(pill: TileRect) -> Self {
        Self {
            rect: pill,
            radius: pill.w.min(pill.h) / 2.0,
            opacity: BAR_OPACITY,
        }
    }
}

/// A tab's flight between the bar and the stage: along a quadratic Bezier curve that bends away
/// from the straight line, by the edge the bar is at. On its way the card goes from how it looks
/// at the one end to how it looks at the other.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BezierFlight {
    from: FlightPose,
    to: FlightPose,
    control: (f32, f32),
    direction: FlightDir,
    started_at: Duration,
}

impl BezierFlight {
    /// A flight from `from` to `to`, with the bar at `edge`, that begins at `started_at`. Before
    /// that the card is at `from`: tabs that fly together begin one after the other this way.
    pub fn new(
        from: FlightPose,
        to: FlightPose,
        edge: DockEdge,
        direction: FlightDir,
        started_at: Duration,
    ) -> Self {
        let ((x0, y0), (x1, y1)) = (from.rect.center(), to.rect.center());
        let to_bar = direction == FlightDir::ToBar;
        let sideways = if x1 >= x0 { -16.0 } else { 16.0 };
        let (bend_x, bend_y) = match (edge, to_bar) {
            (DockEdge::Top, true) => (sideways, -26.0),
            (DockEdge::Top, false) => (sideways, 22.0),
            (DockEdge::Bottom, true) => (sideways, 26.0),
            (DockEdge::Bottom, false) => (sideways, -22.0),
            (DockEdge::Left, true) => (-28.0, -16.0),
            (DockEdge::Left, false) => (24.0, -16.0),
            (DockEdge::Right, true) => (28.0, -16.0),
            (DockEdge::Right, false) => (-24.0, -16.0),
        };
        Self {
            from,
            to,
            control: ((x0 + x1) / 2.0 + bend_x, (y0 + y1) / 2.0 + bend_y),
            direction,
            started_at,
        }
    }

    /// Has it end at `to` instead. It goes on along the curve it would have been on had it gone there from
    /// the beginning, so the further it is, the more of that is seen at once: this is for an end that is
    /// moved a little, or as the flight begins.
    fn end_at(&mut self, to: FlightPose) {
        let ((x0, y0), (x1, y1)) = (self.to.rect.center(), to.rect.center());
        let (x, y) = self.control;
        self.control = (x + (x1 - x0) / 2.0, y + (y1 - y0) / 2.0);
        self.to = to;
    }

    /// Which way it goes.
    pub fn direction(&self) -> FlightDir {
        self.direction
    }

    /// The curve's control point.
    pub fn control(&self) -> (f32, f32) {
        self.control
    }

    /// How much of its time is over at `now`, from 0 to 1.
    pub fn progress(&self, now: Duration) -> f32 {
        let gone = now.saturating_sub(self.started_at);
        (gone.as_secs_f32() / self.direction.duration().as_secs_f32()).min(1.0)
    }

    /// Whether it is over at `now`.
    pub fn has_landed(&self, now: Duration) -> bool {
        self.progress(now) >= 1.0
    }

    /// How the card looks at `now`. It leaves fast and lands slowly.
    pub fn at(&self, now: Duration) -> FlightPose {
        let progress = self.progress(now);
        if progress >= 1.0 {
            return self.to;
        }
        let t = 1.0 - (1.0 - progress).powi(3);
        let between = |a: f32, b: f32| a + (b - a) * t;
        let on_curve = |a: f32, c: f32, b: f32| {
            (1.0 - t) * (1.0 - t) * a + 2.0 * (1.0 - t) * t * c + t * t * b
        };
        let (from, to) = (&self.from, &self.to);
        let ((x0, y0), (x1, y1)) = (from.rect.center(), to.rect.center());
        let x = on_curve(x0, self.control.0, x1);
        let y = on_curve(y0, self.control.1, y1);
        let (w, h) = (
            between(from.rect.w, to.rect.w),
            between(from.rect.h, to.rect.h),
        );
        FlightPose {
            rect: TileRect::new(x - w / 2.0, y - h / 2.0, w, h),
            radius: between(from.radius, to.radius),
            opacity: between(from.opacity, to.opacity),
        }
    }
}

/// Where a square is drawn, and how round its corners are.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TileLook {
    /// Its rectangle.
    pub rect: TileRect,
    /// Its corner radius, in pixels.
    pub radius: f32,
}

impl TileLook {
    fn numbers(self) -> [f32; 5] {
        let r = self.rect;
        [r.x, r.y, r.w, r.h, self.radius]
    }

    fn of([x, y, w, h, radius]: [f32; 5]) -> Self {
        Self {
            rect: TileRect::new(x, y, w, h),
            radius,
        }
    }
}

/// What takes a square to its place: a critically damped spring on its position, its size and its
/// corners. Aimed elsewhere under way, it goes on from where it is, as fast as it goes. It may pass
/// its new place then, but is always between the places it was sent to, so a size is never less than
/// nothing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RectSpring {
    /// Where it was `since`, as numbers.
    from: [f32; 5],
    /// How fast it went then, in pixels per second.
    velocity: [f32; 5],
    to: TileLook,
    since: Duration,
}

impl RectSpring {
    /// A square at rest at `look`.
    pub fn at_rest(look: TileLook) -> Self {
        Self {
            from: look.numbers(),
            velocity: [0.0; 5],
            to: look,
            since: Duration::ZERO,
        }
    }

    /// Where it goes.
    pub fn target(&self) -> TileLook {
        self.to
    }

    /// Has it go to `to` from where it is at `now`. While the user drags a gutter
    /// (`resizing_live`) it is there at once: it has to be under the pointer.
    pub fn aim(&mut self, to: TileLook, resizing_live: bool, now: Duration) {
        if resizing_live {
            *self = Self::at_rest(to);
        } else if self.to != to {
            let goal = self.to.numbers();
            let state: [(f32, f32); 5] = std::array::from_fn(|i| {
                let (off, velocity) = self.motion(i, now);
                (goal[i] + off, velocity)
            });
            let resting = self.is_at_rest(now);
            *self = Self {
                from: state.map(|(at, _)| at),
                velocity: state.map(|(_, velocity)| if resting { 0.0 } else { velocity }),
                to,
                since: now,
            };
        }
    }

    /// Where it is at `now`.
    pub fn at(&self, now: Duration) -> TileLook {
        if self.is_at_rest(now) {
            return self.to;
        }
        let goal = self.to.numbers();
        TileLook::of(std::array::from_fn(|i| goal[i] + self.motion(i, now).0))
    }

    /// Whether it is where it goes, to half a pixel, and stays there.
    pub fn is_at_rest(&self, now: Duration) -> bool {
        (0..5).all(|i| {
            let (off, velocity) = self.motion(i, now);
            // The way is c(t) = (off + pull t) e^(-OMEGA t) from here on. What is furthest from the
            // goal on it is here, or where it turns.
            let pull = velocity + OMEGA * off;
            let turn = 1.0 / OMEGA - off / pull;
            let furthest = if turn.is_finite() && turn > 0.0 {
                (off + pull * turn) * (-OMEGA * turn).exp()
            } else {
                off
            };
            off.abs() < AT_REST_PX && furthest.abs() < AT_REST_PX
        })
    }

    /// How far number `i` is from its goal at `now`, and how fast it goes.
    fn motion(&self, i: usize, now: Duration) -> (f32, f32) {
        let t = now.saturating_sub(self.since).as_secs_f32();
        let off = self.from[i] - self.to.numbers()[i];
        let pull = self.velocity[i] + OMEGA * off;
        let fade = (-OMEGA * t).exp();
        let at = (off + pull * t) * fade;
        (at, pull * fade - OMEGA * at)
    }
}

/// A tab that flies between the bar and the stage: one [`StageMotion::settle`] is told of, for
/// each of [`flights`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flyer {
    /// The tab.
    pub tab: TabKey,
    /// Which way it goes.
    pub direction: FlightDir,
    /// The bar's end of its way: its pill, or where the user let go of that.
    pub pill: TileRect,
}

/// Everything that moves on a stage: the springs of its squares and the flights of tabs between it
/// and the bar, by tab. The window says what the stage is and what flies ([`StageMotion::settle`]),
/// and draws what it is told is where.
#[derive(Clone, Debug, Default)]
pub struct StageMotion {
    squares: BTreeMap<TabKey, RectSpring>,
    flights: BTreeMap<TabKey, BezierFlight>,
    /// When each tab landed in the bar whose pill may still stand out.
    caught: BTreeMap<TabKey, Duration>,
}

impl StageMotion {
    /// The stage is `layout` from `now` on, with corners of `radius` pixels: its squares go there,
    /// one that was not on it is there at once (it flies in, or was opened there), and one that is
    /// not on it any more goes. `resizing_live`: a gutter is being dragged ([`RectSpring::aim`]).
    /// A flight to where its tab is not any more is over: one to the bar when the tab is on the stage
    /// again without a flight of its own (one page alone took the place of another), and one to the
    /// stage when it is not. No pill of a tab on the stage stands out.
    ///
    /// `flyers` fly from `now` on, with the bar at `edge`. A card begins where the tab is and looks
    /// as that does: one in the air already turns round there, a square leaves from where it is by
    /// now, and a docked tab from its pill. A tab that is nowhere on screen at the stage's end of
    /// its way (a narrow window does not show every square) does not fly.
    pub fn settle(
        &mut self,
        layout: &StageLayout,
        radius: f32,
        resizing_live: bool,
        flyers: &[Flyer],
        edge: DockEdge,
        now: Duration,
    ) {
        // Before the squares that left are gone, and the flights to them.
        for flyer in flyers {
            let (tab, pill) = (flyer.tab, FlightPose::at_pill(flyer.pill));
            let in_the_air = self.flight(tab, now);
            let (from, to) = match flyer.direction {
                FlightDir::ToBar => {
                    let square = self.square(tab, now).map(FlightPose::at_square);
                    (in_the_air.or(square), Some(pill))
                }
                FlightDir::ToStage => {
                    let place = layout.rects.get(&tab);
                    let place = place.map(|rect| TileLook {
                        rect: *rect,
                        radius,
                    });
                    (in_the_air.or(Some(pill)), place.map(FlightPose::at_square))
                }
            };
            if let Some((from, to)) = from.zip(to) {
                let flight = BezierFlight::new(from, to, edge, flyer.direction, now);
                self.flights.insert(tab, flight);
            }
        }
        let on_stage = |tab: &TabKey| layout.rects.contains_key(tab);
        self.squares.retain(|tab, _| on_stage(tab));
        self.flights
            .retain(|tab, flight| on_stage(tab) == (flight.direction == FlightDir::ToStage));
        self.caught.retain(|tab, _| !on_stage(tab));
        for (tab, rect) in &layout.rects {
            let look = TileLook {
                rect: *rect,
                radius,
            };
            let square = self.squares.entry(*tab);
            let square = square.or_insert_with(|| RectSpring::at_rest(look));
            square.aim(look, resizing_live, now);
        }
    }

    /// How the card of `tab` looks at `now`, while it is in the air: drawn over everything, and its
    /// square not at all.
    pub fn flight(&self, tab: TabKey, now: Duration) -> Option<FlightPose> {
        self.flights.get(&tab).map(|flight| flight.at(now))
    }

    /// The tabs in the air, until [`StageMotion::land`] says they landed.
    pub fn flying(&self) -> impl Iterator<Item = TabKey> + '_ {
        self.flights.keys().copied()
    }

    /// Takes the tabs whose flight is over at `now` out of the air: each, and which way it went.
    /// A square goes on from where its card landed, and as it looked there, if its place is
    /// elsewhere by now.
    pub fn land(&mut self, now: Duration) -> Vec<(TabKey, FlightDir)> {
        let landed: Vec<_> = self
            .flights
            .iter()
            .filter(|(_, flight)| flight.has_landed(now))
            .map(|(tab, flight)| (*tab, *flight))
            .collect();
        self.caught.retain(|_, landed| now < *landed + PULSE);
        for (tab, flight) in &landed {
            self.flights.remove(tab);
            if flight.direction == FlightDir::ToBar {
                // By the clock, not by when anybody looked: long after it nothing stands out.
                self.caught.insert(*tab, flight.started_at + TO_BAR);
            }
            if flight.direction == FlightDir::ToStage
                && let Some(square) = self.squares.get_mut(tab)
            {
                let to = square.to;
                *square = RectSpring::at_rest(TileLook {
                    rect: flight.to.rect,
                    radius: flight.to.radius,
                });
                square.aim(to, false, now);
            }
        }
        landed
            .into_iter()
            .map(|(tab, flight)| (tab, flight.direction))
            .collect()
    }

    /// The pill of `tab` is at `pill` by now: a card that flies there ends on it, wherever the row of them
    /// was scrolled to since it left. One that flies to the stage goes on as it does.
    pub fn pill_is_at(&mut self, tab: TabKey, pill: TileRect) {
        if let Some(flight) = self.flights.get_mut(&tab)
            && flight.direction == FlightDir::ToBar
        {
            flight.end_at(FlightPose::at_pill(pill));
        }
    }

    /// Takes `tab` out of the air before its flight is over, if it is there: nothing waits for its card
    /// any more, nor for its pill to be as the others again. Its square is in its place.
    pub fn set_down(&mut self, tab: TabKey) {
        self.flights.remove(&tab);
        self.caught.remove(&tab);
    }

    /// Where square `tab` is at `now`.
    pub fn square(&self, tab: TabKey, now: Duration) -> Option<TileLook> {
        self.squares.get(&tab).map(|square| square.at(now))
    }

    /// How much the pill of `tab` stands out at `now`, because it caught its card: from 1 as that
    /// landed, to nothing.
    pub fn pulse(&self, tab: TabKey, now: Duration) -> Option<f32> {
        let landed = *self.caught.get(&tab)?;
        let gone = now.saturating_sub(landed).as_secs_f32() / PULSE.as_secs_f32();
        (gone < 1.0).then_some(1.0 - gone)
    }

    /// The squares that lie over another one, or under one, at `now` or later on their way. In their places
    /// none do; on the way there they may cross. The square of a tab in the air is not drawn, so it is over
    /// none.
    pub fn crossing(&self, now: Duration) -> BTreeSet<TabKey> {
        let drawn = self.squares.iter();
        let drawn = drawn.filter(|(tab, _)| !self.flights.contains_key(tab));
        let drawn: Vec<_> = drawn.collect();
        let mut crossing = BTreeSet::new();
        let mut then = now;
        loop {
            let at: Vec<_> = drawn.iter().map(|(_, s)| s.at(then).rect).collect();
            for (n, one) in at.iter().enumerate() {
                for (other, there) in at.iter().enumerate().skip(n + 1) {
                    if one.common(*there).is_some() {
                        crossing.extend([*drawn[n].0, *drawn[other].0]);
                    }
                }
            }
            if crossing.len() == drawn.len() || drawn.iter().all(|(_, s)| s.is_at_rest(then)) {
                return crossing;
            }
            then += LOOKS_AHEAD;
        }
    }

    /// Whether anything still moves at `now`, or the pill that caught a card still stands out: then another
    /// frame is due.
    pub fn is_moving(&self, now: Duration) -> bool {
        !self.flights.is_empty()
            || self.squares.values().any(|square| !square.is_at_rest(now))
            || self
                .caught
                .keys()
                .any(|tab| self.pulse(*tab, now).is_some())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bsp::{BspNode, StageFrameMode};

    const EDGES: [DockEdge; 4] = [
        DockEdge::Top,
        DockEdge::Bottom,
        DockEdge::Left,
        DockEdge::Right,
    ];
    const SQUARE: TileLook = TileLook {
        rect: TileRect::new(100.0, 200.0, 600.0, 400.0),
        radius: 13.0,
    };

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    /// Where the tab's pill is while the bar is at `edge` of a window of 1200 by 800 pixels.
    fn pill(edge: DockEdge) -> TileRect {
        match edge {
            DockEdge::Top => TileRect::new(500.0, 6.0, 160.0, 28.0),
            DockEdge::Bottom => TileRect::new(500.0, 766.0, 160.0, 28.0),
            DockEdge::Left => TileRect::new(10.0, 300.0, 190.0, 28.0),
            DockEdge::Right => TileRect::new(1000.0, 300.0, 190.0, 28.0),
        }
    }

    /// The ends of a flight between [`SQUARE`] and the pill of a bar at `edge`: from, and to.
    fn ends(edge: DockEdge, direction: FlightDir) -> (FlightPose, FlightPose) {
        let (square, pill) = (
            FlightPose::at_square(SQUARE),
            FlightPose::at_pill(pill(edge)),
        );
        match direction {
            FlightDir::ToBar => (square, pill),
            FlightDir::ToStage => (pill, square),
        }
    }

    fn near(a: (f32, f32), b: (f32, f32)) -> bool {
        (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01
    }

    /// Whether two looks cannot be told apart.
    fn same(a: FlightPose, b: FlightPose) -> bool {
        near(a.rect.center(), b.rect.center())
            && near((a.rect.w, a.rect.h), (b.rect.w, b.rect.h))
            && (a.radius - b.radius).abs() < 0.01
            && (a.opacity - b.opacity).abs() < 0.001
    }

    #[test]
    fn a_flight_bends_away_from_the_straight_line_by_the_edge_the_bar_is_at() {
        for (edge, to_bar, to_stage) in [
            (DockEdge::Top, (-16.0, -26.0), (16.0, 22.0)),
            (DockEdge::Bottom, (-16.0, 26.0), (16.0, -22.0)),
            (DockEdge::Left, (-28.0, -16.0), (24.0, -16.0)),
            (DockEdge::Right, (28.0, -16.0), (-24.0, -16.0)),
        ] {
            for (direction, bend) in [(FlightDir::ToBar, to_bar), (FlightDir::ToStage, to_stage)] {
                let (from, to) = ends(edge, direction);
                let flight = BezierFlight::new(from, to, edge, direction, ms(0));
                let ((x0, y0), (x1, y1)) = (from.rect.center(), to.rect.center());
                let (x, y) = flight.control();
                let bent = (x - (x0 + x1) / 2.0, y - (y0 + y1) / 2.0);
                assert!(near(bent, bend), "{edge:?} {direction:?}: {bent:?}");
            }
        }
    }

    #[test]
    fn a_flight_is_where_its_time_says_and_ends_in_its_place() {
        for edge in EDGES {
            for (direction, takes) in [(FlightDir::ToBar, 380), (FlightDir::ToStage, 420)] {
                let (from, to) = ends(edge, direction);
                let began = ms(5000);
                let flight = BezierFlight::new(from, to, edge, direction, began);
                // It waits at its beginning until it begins.
                for early in [ms(0), began] {
                    let pose = flight.at(early);
                    assert!(same(pose, from), "{pose:?}");
                }
                assert!(!flight.has_landed(began + ms(takes - 1)));
                for late in [takes, takes + 5000] {
                    assert!(flight.has_landed(began + ms(late)));
                    assert_eq!(flight.at(began + ms(late)), to);
                }
                let (stage, bar) = match direction {
                    FlightDir::ToBar => (flight.at(began), flight.at(began + ms(takes))),
                    FlightDir::ToStage => (flight.at(began + ms(takes)), flight.at(began)),
                };
                assert_eq!((stage.radius, stage.opacity), (13.0, 1.0));
                assert_eq!(bar.radius, 14.0, "half as high as its pill");
                assert!((bar.opacity - BAR_OPACITY).abs() < 1e-6);
                // On its way it never stops, never leaps, and stays within what it goes between.
                let mut last = flight.at(began);
                for t in 1..=takes {
                    let pose = flight.at(began + ms(t));
                    let ((x0, y0), (x, y)) = (last.rect.center(), pose.rect.center());
                    let step = (x - x0).hypot(y - y0);
                    assert!(step < 12.0, "{edge:?} {direction:?} at {t}: {step}");
                    assert!((BAR_OPACITY - 1e-6..=1.0).contains(&pose.opacity));
                    assert!((12.99..=14.01).contains(&pose.radius));
                    last = pose;
                }
                // It is most of the way there when half its time is over.
                let half = flight.at(began + ms(takes / 2));
                assert!((half.rect.w - from.rect.w) / (to.rect.w - from.rect.w) > 0.8);
            }
        }
    }

    fn look(x: f32, w: f32, radius: f32) -> TileLook {
        TileLook {
            rect: TileRect::new(x, 0.0, w, 300.0),
            radius,
        }
    }

    #[test]
    fn a_square_springs_to_its_place_and_stays_there() {
        let (from, to) = (look(0.0, 1200.0, 0.0), look(600.0, 580.0, 13.0));
        let mut spring = RectSpring::at_rest(from);
        assert!(spring.is_at_rest(ms(0)));
        spring.aim(to, false, ms(1000));
        assert_eq!(spring.at(ms(1000)), from);
        assert!(!spring.is_at_rest(ms(1000)));
        let mut last = from;
        let mut rested = None;
        for t in 1000..2000 {
            let at = spring.at(ms(t));
            // Straight there: from rest it never passes its place.
            assert!(at.rect.x >= last.rect.x && at.rect.x <= to.rect.x, "{at:?}");
            assert!(at.rect.w <= last.rect.w && at.rect.w >= to.rect.w);
            assert!(at.radius >= last.radius && at.radius <= to.radius);
            last = at;
            if spring.is_at_rest(ms(t)) {
                rested.get_or_insert(t);
                assert_eq!(at, to, "at rest it is there, and it does not leave again");
            }
        }
        let rested = rested.expect("it comes to rest");
        assert!((1300..1500).contains(&rested), "{rested}");
        // However often it was looked at, it is where its time says.
        let mut other = RectSpring::at_rest(from);
        other.aim(to, false, ms(1000));
        assert_eq!(other.at(ms(1150)), spring.at(ms(1150)));
    }

    #[test]
    fn a_square_sent_elsewhere_under_way_goes_on_as_fast_as_it_goes() {
        let mut spring = RectSpring::at_rest(look(0.0, 100.0, 13.0));
        spring.aim(look(1000.0, 100.0, 0.0), false, ms(0));
        let speed = |s: &RectSpring, t| s.at(ms(t + 1)).rect.x - s.at(ms(t)).rect.x;
        let (at, fast) = (spring.at(ms(60)), speed(&spring, 59));
        spring.aim(look(0.0, 100.0, 13.0), false, ms(60));
        assert!((spring.at(ms(60)).rect.x - at.rect.x).abs() < 0.01);
        assert!(
            (speed(&spring, 60) - fast).abs() < 1.0,
            "it does not stop dead"
        );
        // Aimed where it goes already, nothing begins anew.
        let before = spring;
        spring.aim(look(0.0, 100.0, 13.0), false, ms(100));
        assert_eq!(spring, before);
        assert_eq!(spring.at(ms(2000)), look(0.0, 100.0, 13.0));

        // One that rushes past its place is not at rest while it crosses it, and stays between the
        // places it was sent to.
        let (start, last) = (look(0.0, 1000.0, 1000.0), look(0.0, 600.0, 600.0));
        let mut spring = RectSpring::at_rest(start);
        spring.aim(look(0.0, 0.0, 0.0), false, ms(0));
        spring.aim(last, false, ms(60));
        let (mut rested, mut least) = (false, start.rect.w);
        // Often enough to see it cross its place.
        for t in (60_000..1_000_000).step_by(20) {
            let t = Duration::from_micros(t);
            let at = spring.at(t);
            assert!((0.0..=1000.0).contains(&at.rect.w), "{at:?}");
            least = least.min(at.rect.w);
            assert!(!rested || at == last, "{t:?}: {at:?}");
            rested |= spring.is_at_rest(t);
        }
        assert!(rested && least < 550.0, "{rested} {least}");
    }

    #[test]
    fn a_square_follows_a_dragged_gutter_at_once() {
        let mut spring = RectSpring::at_rest(look(0.0, 100.0, 13.0));
        spring.aim(look(500.0, 200.0, 13.0), false, ms(0));
        spring.aim(look(30.0, 300.0, 13.0), true, ms(50));
        assert_eq!(spring.at(ms(50)), look(30.0, 300.0, 13.0));
        assert!(spring.is_at_rest(ms(50)));
        // Let go, it stays there; the speed it had before is gone.
        spring.aim(look(40.0, 300.0, 13.0), false, ms(50));
        assert_eq!(spring.at(ms(50)), look(30.0, 300.0, 13.0));
    }

    /// The tabs `keys` are the squares of `motion`'s stage from `now` on, and `flyers` fly, with the
    /// bar at the left; where the squares are.
    fn stage(
        motion: &mut StageMotion,
        keys: &[TabKey],
        flyers: &[(TabKey, FlightDir)],
        now: Duration,
    ) -> BTreeMap<TabKey, TileRect> {
        let mode = StageFrameMode::of(keys.len(), false, false);
        let stage = TileRect::new(200.0, 0.0, 1000.0, 800.0);
        let layout = BspNode::balanced(keys).unwrap().layout(stage, mode);
        let edge = DockEdge::Left;
        let flyers = flyers.iter().map(|(tab, direction)| Flyer {
            tab: *tab,
            direction: *direction,
            pill: pill(edge),
        });
        let flyers: Vec<Flyer> = flyers.collect();
        motion.settle(&layout, mode.radius(), false, &flyers, edge, now);
        layout.rects
    }

    /// How `tab` looks on screen at `now`: its card while it is in the air, else its square.
    fn drawn(motion: &StageMotion, tab: TabKey, now: Duration) -> FlightPose {
        let square = motion.square(tab, now).map(FlightPose::at_square);
        motion.flight(tab, now).or(square).unwrap()
    }

    #[test]
    fn a_stage_moves_its_squares_and_says_when_nothing_does() {
        let mut motion = StageMotion::default();
        let one = stage(&mut motion, &[1], &[], ms(0));
        assert!(
            !motion.is_moving(ms(0)),
            "the first square is there at once"
        );
        // A second one flies in: the first makes room, its corners go round.
        let two = stage(&mut motion, &[1, 2], &[(2, FlightDir::ToStage)], ms(100));
        let first = motion.square(1, ms(100)).unwrap();
        assert_eq!((first.rect, first.radius), (one[&1], 0.0));
        assert_eq!(motion.square(2, ms(100)).unwrap().rect, two[&2]);
        assert!(motion.is_moving(ms(100)));
        assert_eq!(motion.flying().collect::<Vec<_>>(), [2]);
        assert_eq!(motion.flight(1, ms(100)), None);
        let pill = FlightPose::at_pill(pill(DockEdge::Left));
        assert!(same(motion.flight(2, ms(100)).unwrap(), pill));
        assert_eq!(motion.land(ms(519)), []);
        assert_eq!(motion.land(ms(520)), [(2, FlightDir::ToStage)]);
        assert_eq!(motion.land(ms(520)), [], "once");
        assert_eq!(motion.flying().count(), 0);
        assert!(!motion.is_moving(ms(1000)));
        let first = motion.square(1, ms(1000)).unwrap();
        assert_eq!((first.rect, first.radius), (two[&1], 13.0));

        // The first goes: its card flies on when its square is gone.
        stage(&mut motion, &[2], &[(1, FlightDir::ToBar)], ms(1000));
        assert_eq!(motion.square(1, ms(1000)), None);
        assert!(
            motion.is_moving(ms(9000)),
            "until it is taken out of the air"
        );
        assert_eq!(motion.land(ms(9000)), [(1, FlightDir::ToBar)]);
        assert!(!motion.is_moving(ms(9000)));
    }

    #[test]
    fn a_tab_that_is_set_down_is_where_it_flew_to() {
        let mut motion = StageMotion::default();
        stage(&mut motion, &[1], &[], ms(0));
        let two = stage(&mut motion, &[1, 2], &[(2, FlightDir::ToStage)], ms(0));
        assert!(motion.flight(2, ms(100)).is_some());
        motion.set_down(2);
        assert_eq!(motion.flight(2, ms(100)), None);
        assert_eq!(motion.square(2, ms(100)).unwrap().rect, two[&2]);
        assert_eq!(motion.land(ms(1000)), [], "it landed before");
        assert!(!motion.is_moving(ms(1000)));
        // No card came to its pill, so that does not stand out.
        stage(&mut motion, &[1], &[(2, FlightDir::ToBar)], ms(1000));
        motion.set_down(2);
        assert_eq!(motion.land(ms(1380)), []);
        assert_eq!(motion.pulse(2, ms(1380)), None);
        // Nor does one any more whose tab is closed right after it landed.
        stage(&mut motion, &[1, 2], &[], ms(2000));
        stage(&mut motion, &[1], &[(2, FlightDir::ToBar)], ms(3000));
        assert_eq!(motion.land(ms(3380)), [(2, FlightDir::ToBar)]);
        assert!(motion.is_moving(ms(3500)));
        motion.set_down(2);
        assert_eq!(motion.pulse(2, ms(3400)), None);
        assert!(
            !motion.is_moving(ms(3500)),
            "the squares are in their places"
        );
    }

    #[test]
    fn a_flight_to_where_its_tab_is_not_any_more_is_over() {
        let mut motion = StageMotion::default();
        stage(&mut motion, &[1, 2], &[], ms(0));
        stage(&mut motion, &[2], &[(1, FlightDir::ToBar)], ms(1000));
        // It takes the place of the other, alone on the stage, for which nothing flies.
        let all = stage(&mut motion, &[1], &[], ms(1100));
        assert_eq!(motion.flying().count(), 0);
        let there = motion.square(1, ms(1100)).unwrap();
        assert_eq!((there.rect, there.radius), (all[&1], 0.0));
        assert_eq!(motion.land(ms(1380)), [], "no card comes to its pill");
        assert!(!motion.is_moving(ms(1380)));
        // Nor does its pill stand out any more when it is there again right after it landed.
        stage(&mut motion, &[2], &[(1, FlightDir::ToBar)], ms(2000));
        assert_eq!(motion.land(ms(2380)), [(1, FlightDir::ToBar)]);
        assert!(motion.pulse(1, ms(2400)).is_some());
        stage(&mut motion, &[1], &[], ms(2400));
        assert_eq!(motion.pulse(1, ms(2400)), None);
    }

    #[test]
    fn a_card_ends_on_its_pill_wherever_that_went_meanwhile() {
        let edge = DockEdge::Left;
        let mut motion = StageMotion::default();
        stage(&mut motion, &[1, 2], &[], ms(0));
        stage(&mut motion, &[1], &[(2, FlightDir::ToBar)], ms(0));
        // The row is scrolled as the card leaves, and a little later on.
        let went = |by| TileRect {
            y: pill(edge).y + by,
            ..pill(edge)
        };
        let begins = drawn(&motion, 2, ms(0));
        motion.pill_is_at(2, went(300.0));
        assert_eq!(drawn(&motion, 2, ms(0)), begins);
        let before = drawn(&motion, 2, ms(200));
        motion.pill_is_at(2, went(310.0));
        let after = drawn(&motion, 2, ms(200));
        assert!(
            (after.rect.y - before.rect.y).abs() <= 10.0,
            "no further than that"
        );
        assert_eq!(drawn(&motion, 2, ms(380)), FlightPose::at_pill(went(310.0)));
        // It is as if it had been sent there.
        let flight = |end| {
            let from = FlightPose::at_square(SQUARE);
            BezierFlight::new(
                from,
                FlightPose::at_pill(end),
                edge,
                FlightDir::ToBar,
                ms(0),
            )
        };
        let mut moved = flight(pill(edge));
        moved.end_at(FlightPose::at_pill(went(-90.0)));
        assert_eq!(moved, flight(went(-90.0)));
        // One that comes from there goes where it goes.
        assert_eq!(motion.land(ms(380)), [(2, FlightDir::ToBar)]);
        stage(&mut motion, &[1, 2], &[(2, FlightDir::ToStage)], ms(1000));
        let before = drawn(&motion, 2, ms(1100));
        motion.pill_is_at(2, went(300.0));
        assert_eq!(drawn(&motion, 2, ms(1100)), before);
    }

    #[test]
    fn squares_that_change_places_cross_on_their_way() {
        let room = TileRect::new(200.0, 0.0, 1000.0, 800.0);
        let mode = StageFrameMode::FramedTiles;
        let go = |motion: &mut StageMotion, keys: &[TabKey], flyers: &[Flyer], now| {
            let layout = BspNode::balanced(keys).unwrap().layout(room, mode);
            let radius = mode.radius();
            motion.settle(&layout, radius, false, flyers, DockEdge::Left, now);
        };
        let mut motion = StageMotion::default();
        // The first two are beside each other, and the third is below the second.
        go(&mut motion, &[1, 2, 3], &[], ms(0));
        assert_eq!(motion.crossing(ms(0)), BTreeSet::new());
        go(&mut motion, &[1, 3, 2], &[], ms(1000));
        let crossed = |motion: &StageMotion, from: u64| {
            let all = (from..from + 1000).map(|t| motion.crossing(ms(t)));
            all.fold(BTreeSet::new(), |all, now| &all | &now)
        };
        // Those two change places, and the first stays where it is. It is known as they set off.
        let apart = |motion: &StageMotion, at| {
            let [two, three] = [2, 3].map(|tab| motion.square(tab, at).unwrap().rect);
            two.common(three).is_none()
        };
        assert!(apart(&motion, ms(1000)) && !apart(&motion, ms(1080)));
        assert_eq!(motion.crossing(ms(1000)), BTreeSet::from([2, 3]));
        assert_eq!(motion.crossing(ms(1080)), BTreeSet::from([2, 3]));
        assert_eq!(crossed(&motion, 1000), BTreeSet::from([2, 3]));
        assert_eq!(motion.crossing(ms(1900)), BTreeSet::new(), "there");
        // One that makes room for a card is not under that.
        let comes = Flyer {
            tab: 4,
            direction: FlightDir::ToStage,
            pill: pill(DockEdge::Left),
        };
        go(&mut motion, &[1], &[], ms(2000));
        go(&mut motion, &[1, 4], &[comes], ms(3000));
        assert_eq!(crossed(&motion, 3000), BTreeSet::new());
        // It is under one that is opened beside it.
        go(&mut motion, &[1], &[], ms(5000));
        go(&mut motion, &[1, 5], &[], ms(6000));
        assert_eq!(motion.crossing(ms(6000)), BTreeSet::from([1, 5]));
        assert_eq!(motion.crossing(ms(6900)), BTreeSet::new());
    }

    #[test]
    fn a_tab_sent_back_in_the_air_turns_round_where_it_is_and_as_it_looks() {
        for (there, back) in [
            (FlightDir::ToBar, FlightDir::ToStage),
            (FlightDir::ToStage, FlightDir::ToBar),
        ] {
            // Which squares there are when tab 2 flies that way.
            let squares = |direction| match direction {
                FlightDir::ToBar => &[1][..],
                FlightDir::ToStage => &[1, 2],
            };
            let mut motion = StageMotion::default();
            stage(&mut motion, squares(back), &[], ms(0));
            stage(&mut motion, squares(there), &[(2, there)], ms(0));
            let before = drawn(&motion, 2, ms(80));
            assert!(before.opacity < 0.9);
            stage(&mut motion, squares(back), &[(2, back)], ms(80));
            assert!(same(drawn(&motion, 2, ms(80)), before), "{back:?}");
            // One flight, whose end is its own.
            assert_eq!(motion.land(ms(79) + back.duration()), []);
            assert_eq!(motion.land(ms(80) + back.duration()), [(2, back)]);
        }
    }

    #[test]
    fn a_square_leaves_from_where_it_is_and_as_it_looks() {
        let mut motion = StageMotion::default();
        // The only square: from edge to edge, with no round corners.
        stage(&mut motion, &[1], &[], ms(0));
        let before = drawn(&motion, 1, ms(0));
        assert_eq!(before.radius, 0.0);
        stage(&mut motion, &[2], &[(1, FlightDir::ToBar)], ms(0));
        assert!(same(drawn(&motion, 1, ms(0)), before));
        // One that still makes room for another.
        stage(&mut motion, &[2, 3], &[], ms(1000));
        let before = drawn(&motion, 2, ms(1050));
        assert!(before.radius > 1.0 && before.radius < 12.0);
        stage(&mut motion, &[3], &[(2, FlightDir::ToBar)], ms(1050));
        assert!(same(drawn(&motion, 2, ms(1050)), before));
    }

    #[test]
    fn a_card_lands_as_its_square_looks() {
        let mut motion = StageMotion::default();
        let lands = |motion: &mut StageMotion, tab, now| {
            let before = drawn(motion, tab, now);
            assert_eq!(motion.land(now), [(tab, FlightDir::ToStage)]);
            assert!(same(drawn(motion, tab, now), before), "a leap at {now:?}");
        };
        // As the only square.
        stage(&mut motion, &[1], &[(1, FlightDir::ToStage)], ms(0));
        lands(&mut motion, 1, ms(420));
        assert_eq!(motion.square(1, ms(420)).unwrap().radius, 0.0);
        assert!(!motion.is_moving(ms(420)));
        // Its place changed while it was in the air, and the stage is framed now: it goes on from
        // where it landed.
        stage(&mut motion, &[2], &[(2, FlightDir::ToStage)], ms(1000));
        let two = stage(&mut motion, &[1, 2], &[], ms(1100));
        lands(&mut motion, 2, ms(1420));
        assert!(motion.is_moving(ms(1420)));
        let rested = motion.square(2, ms(2500)).unwrap();
        assert_eq!((rested.rect, rested.radius), (two[&2], 13.0));
        // And from one place on a framed stage to another.
        stage(
            &mut motion,
            &[1, 2, 3],
            &[(3, FlightDir::ToStage)],
            ms(3000),
        );
        stage(&mut motion, &[3, 1], &[], ms(3100));
        lands(&mut motion, 3, ms(3420));
        assert_eq!(motion.square(3, ms(3420)).unwrap().radius, 13.0);
        assert!(motion.is_moving(ms(3420)));
    }

    #[test]
    fn what_is_not_on_the_stage_does_not_fly_there_or_from_there() {
        let mut motion = StageMotion::default();
        stage(&mut motion, &[1, 2], &[(2, FlightDir::ToStage)], ms(0));
        // Its desk is left before it landed: it does not land on the stage.
        stage(&mut motion, &[1], &[], ms(100));
        assert_eq!(motion.flying().count(), 0);
        // A narrow window does not show every square that comes or goes.
        let hidden = [(3, FlightDir::ToStage), (4, FlightDir::ToBar)];
        stage(&mut motion, &[1], &hidden, ms(1000));
        assert_eq!(motion.flying().count(), 0);
    }
    #[test]
    fn one_page_in_place_of_another_does_not_fly_unless_it_was_dropped() {
        use FlightDir::{ToBar, ToStage};
        use StageEffect::{AutoDocked, FlyToBar, FlyToStage, Opened};
        let swap = [FlyToBar(1), FlyToStage(2)];
        assert_eq!(flights(&swap, &[1], &[2], false), []);
        assert_eq!(flights(&swap, &[1], &[2], true), [(1, ToBar), (2, ToStage)]);
        // With others on the stage, or none, they fly.
        let several = flights(&swap, &[1, 3], &[2, 3], false);
        assert_eq!(several, [(1, ToBar), (2, ToStage)]);
        assert_eq!(flights(&[FlyToBar(1)], &[1], &[], false), [(1, ToBar)]);
        assert_eq!(flights(&[FlyToStage(1)], &[], &[1], false), [(1, ToStage)]);
        let full = [AutoDocked(1), Opened(5)];
        assert_eq!(
            flights(&full, &[1, 2, 3, 4], &[2, 3, 4, 5], false),
            [(1, ToBar)],
            "a tab that was opened comes from nowhere"
        );
        // What a narrow window did not show, or does not, has nowhere to fly from or to.
        let spread = [FlyToStage(3), FlyToStage(4)];
        assert_eq!(flights(&spread, &[1, 2], &[2, 3], false), [(3, ToStage)]);
        assert_eq!(flights(&[FlyToBar(3)], &[1, 2], &[1, 2], false), []);
    }

    #[test]
    fn a_tab_caught_by_the_bar_pulses_once_and_then_rests() {
        let mut motion = StageMotion::default();
        stage(&mut motion, &[1, 2], &[], ms(0));
        stage(&mut motion, &[2], &[(1, FlightDir::ToBar)], ms(0));
        assert_eq!(motion.pulse(1, ms(379)), None, "in the air");
        assert_eq!(motion.land(ms(380)), [(1, FlightDir::ToBar)]);
        assert_eq!(motion.pulse(1, ms(380)), Some(1.0));
        let half = motion.pulse(1, ms(500)).unwrap();
        assert!((half - 0.5).abs() < 0.001, "{half}");
        // The squares rest by then: it alone has the next frame drawn.
        assert!(motion.is_moving(ms(619)) && motion.pulse(2, ms(500)).is_none());
        assert_eq!(motion.pulse(1, ms(620)), None);
        assert!(!motion.is_moving(ms(620)));

        // One that comes on the stage does not, nor does one that is taken out of the bar again.
        stage(&mut motion, &[2, 1], &[(1, FlightDir::ToStage)], ms(1000));
        assert_eq!(motion.land(ms(1420)), [(1, FlightDir::ToStage)]);
        assert_eq!(motion.pulse(1, ms(1420)), None);
        stage(&mut motion, &[2], &[(1, FlightDir::ToBar)], ms(3000));
        assert_eq!(motion.land(ms(3380)), [(1, FlightDir::ToBar)]);
        stage(&mut motion, &[2, 1], &[(1, FlightDir::ToStage)], ms(3400));
        assert_eq!(motion.pulse(1, ms(3400)), None);
    }
}
