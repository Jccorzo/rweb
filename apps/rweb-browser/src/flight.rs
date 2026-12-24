//! How the squares move: the arc a tab flies between the bar and the stage ([`BezierFlight`]),
//! the spring that takes a square from one place to the next ([`RectSpring`]), and all that moves
//! on a stage now ([`StageMotion`]).
//!
//! Nothing here reads a clock. Every time is a [`Duration`] on whatever clock the caller has, and
//! where something is at a time is computed from when it began, so it does not depend on how often
//! anybody looked.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::bsp::{StageLayout, TILE_RADIUS_PX, TileRect};
use crate::desks::DockEdge;
use crate::web::TabKey;

/// How long a square flies to the bar.
pub const TO_BAR: Duration = Duration::from_millis(380);

/// How long a tab flies to the stage.
pub const TO_STAGE: Duration = Duration::from_millis(420);

/// The most a flying card leans, in degrees.
pub const MAX_TILT_DEGREES: f32 = 2.0;

/// How much of a flying card shows at the bar's end of its way.
const BAR_OPACITY: f32 = 0.35;

/// How stiff a square's spring is, in radians per second.
const OMEGA: f32 = 22.0;

/// How near a square has to be to its place to be there, in pixels.
const AT_REST_PX: f32 = 0.5;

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

/// How a flying card looks at a moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FlightPose {
    /// Where it is, and how large.
    pub rect: TileRect,
    /// Its corner radius, in pixels: a square's at the stage, a pill's at the bar.
    pub radius: f32,
    /// How it leans, in degrees clockwise: to the way it goes, and upright at both ends.
    pub tilt: f32,
    /// How much of it shows, up to 1.
    pub opacity: f32,
}

/// A tab's flight between the bar and the stage: along a quadratic Bezier curve that bends away
/// from the straight line, by the edge the bar is at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BezierFlight {
    from: TileRect,
    to: TileRect,
    control: (f32, f32),
    direction: FlightDir,
    started_at: Duration,
}

impl BezierFlight {
    /// A flight from `from` to `to`, with the bar at `edge`, that begins at `started_at`. Before
    /// that the card is at `from`: tabs that fly together begin one after the other this way.
    pub fn new(
        from: TileRect,
        to: TileRect,
        edge: DockEdge,
        direction: FlightDir,
        started_at: Duration,
    ) -> Self {
        let ((x0, y0), (x1, y1)) = (from.center(), to.center());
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
            return self.pose(self.to, 1.0, 0.0);
        }
        let t = 1.0 - (1.0 - progress).powi(3);
        let between = |a: f32, b: f32| a + (b - a) * t;
        let on_curve = |a: f32, c: f32, b: f32| {
            (1.0 - t) * (1.0 - t) * a + 2.0 * (1.0 - t) * t * c + t * t * b
        };
        let ((x0, y0), (x1, y1)) = (self.from.center(), self.to.center());
        let x = on_curve(x0, self.control.0, x1);
        let y = on_curve(y0, self.control.1, y1);
        let (w, h) = (
            between(self.from.w, self.to.w),
            between(self.from.h, self.to.h),
        );
        let lean = if x1 >= x0 { 1.0 } else { -1.0 };
        let tilt = lean * MAX_TILT_DEGREES * (std::f32::consts::PI * t).sin();
        self.pose(TileRect::new(x - w / 2.0, y - h / 2.0, w, h), t, tilt)
    }

    fn pose(&self, rect: TileRect, t: f32, tilt: f32) -> FlightPose {
        let pill = |r: &TileRect| r.w.min(r.h) / 2.0;
        // How far it is from the stage's end of its way.
        let (away, bar) = match self.direction {
            FlightDir::ToBar => (t, pill(&self.to)),
            FlightDir::ToStage => (1.0 - t, pill(&self.from)),
        };
        FlightPose {
            rect,
            radius: TILE_RADIUS_PX + (bar - TILE_RADIUS_PX) * away,
            tilt,
            opacity: 1.0 + (BAR_OPACITY - 1.0) * away,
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

/// Everything that moves on a stage: the springs of its squares and the flights of tabs between it
/// and the bar, by tab. The window says what the stage is ([`StageMotion::settle`]) and what flies
/// ([`StageMotion::fly`], for the flights among [`crate::desks::StageEffect`]), and draws what it
/// is told is where.
#[derive(Clone, Debug, Default)]
pub struct StageMotion {
    squares: BTreeMap<TabKey, RectSpring>,
    flights: BTreeMap<TabKey, BezierFlight>,
}

impl StageMotion {
    /// The stage is `layout` from `now` on, with corners of `radius` pixels: its squares go there,
    /// one that was not on it is there at once (it flies in, or was opened there), and one that is
    /// not on it any more goes. `resizing_live`: a gutter is being dragged ([`RectSpring::aim`]).
    pub fn settle(
        &mut self,
        layout: &StageLayout,
        radius: f32,
        resizing_live: bool,
        now: Duration,
    ) {
        self.squares.retain(|tab, _| layout.rects.contains_key(tab));
        self.flights.retain(|tab, flight| {
            flight.direction == FlightDir::ToBar || layout.rects.contains_key(tab)
        });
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

    /// `tab` flies from `now` on, from `from` to `to`, with the bar at `edge`. One that is in the
    /// air already turns round from where it is.
    pub fn fly(
        &mut self,
        tab: TabKey,
        from: TileRect,
        to: TileRect,
        edge: DockEdge,
        direction: FlightDir,
        now: Duration,
    ) {
        let from = self.flight(tab, now).map_or(from, |pose| pose.rect);
        let flight = BezierFlight::new(from, to, edge, direction, now);
        self.flights.insert(tab, flight);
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
    /// A square goes on from where its card landed, if its place is elsewhere by now.
    pub fn land(&mut self, now: Duration) -> Vec<(TabKey, FlightDir)> {
        let landed: Vec<_> = self
            .flights
            .iter()
            .filter(|(_, flight)| flight.has_landed(now))
            .map(|(tab, flight)| (*tab, *flight))
            .collect();
        for (tab, flight) in &landed {
            self.flights.remove(tab);
            if flight.direction == FlightDir::ToStage
                && let Some(square) = self.squares.get_mut(tab)
            {
                let (to, radius) = (square.to, square.to.radius);
                *square = RectSpring::at_rest(TileLook {
                    rect: flight.to,
                    radius,
                });
                square.aim(to, false, now);
            }
        }
        landed
            .into_iter()
            .map(|(tab, flight)| (tab, flight.direction))
            .collect()
    }

    /// Where square `tab` is at `now`.
    pub fn square(&self, tab: TabKey, now: Duration) -> Option<TileLook> {
        self.squares.get(&tab).map(|square| square.at(now))
    }

    /// Whether anything still moves at `now`: then another frame is due.
    pub fn is_moving(&self, now: Duration) -> bool {
        !self.flights.is_empty() || self.squares.values().any(|square| !square.is_at_rest(now))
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
    const SQUARE: TileRect = TileRect::new(100.0, 200.0, 600.0, 400.0);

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

    fn near(a: (f32, f32), b: (f32, f32)) -> bool {
        (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01
    }

    #[test]
    fn a_flight_bends_away_from_the_straight_line_by_the_edge_the_bar_is_at() {
        for (edge, to_bar, to_stage) in [
            (DockEdge::Top, (-16.0, -26.0), (16.0, 22.0)),
            (DockEdge::Bottom, (-16.0, 26.0), (16.0, -22.0)),
            (DockEdge::Left, (-28.0, -16.0), (24.0, -16.0)),
            (DockEdge::Right, (28.0, -16.0), (-24.0, -16.0)),
        ] {
            for (from, to, direction, bend) in [
                (SQUARE, pill(edge), FlightDir::ToBar, to_bar),
                (pill(edge), SQUARE, FlightDir::ToStage, to_stage),
            ] {
                let flight = BezierFlight::new(from, to, edge, direction, ms(0));
                let ((x0, y0), (x1, y1)) = (from.center(), to.center());
                let (x, y) = flight.control();
                let bent = (x - (x0 + x1) / 2.0, y - (y0 + y1) / 2.0);
                assert!(near(bent, bend), "{edge:?} {direction:?}: {bent:?}");
            }
        }
    }

    #[test]
    fn a_flight_is_where_its_time_says_and_ends_in_its_place() {
        for edge in EDGES {
            for (from, to, direction, takes) in [
                (SQUARE, pill(edge), FlightDir::ToBar, 380),
                (pill(edge), SQUARE, FlightDir::ToStage, 420),
            ] {
                let began = ms(5000);
                let flight = BezierFlight::new(from, to, edge, direction, began);
                // It waits at its beginning until it begins.
                for early in [ms(0), began] {
                    let pose = flight.at(early);
                    assert!(near(pose.rect.center(), from.center()));
                    assert_eq!((pose.rect.w, pose.rect.h, pose.tilt), (from.w, from.h, 0.0));
                }
                assert!(!flight.has_landed(began + ms(takes - 1)));
                for late in [takes, takes + 5000] {
                    assert!(flight.has_landed(began + ms(late)));
                    assert_eq!(flight.at(began + ms(late)).rect, to);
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
                    assert!(pose.tilt.abs() <= MAX_TILT_DEGREES);
                    assert!((BAR_OPACITY - 1e-6..=1.0).contains(&pose.opacity));
                    assert!((12.99..=14.01).contains(&pose.radius));
                    last = pose;
                }
                assert!(flight.at(began + ms(80)).tilt.abs() > 1.0);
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

    fn stage(keys: &[TabKey]) -> (StageLayout, f32) {
        let mode = StageFrameMode::of(keys.len(), false, false);
        let stage = TileRect::new(0.0, 40.0, 1200.0, 760.0);
        let tree = BspNode::balanced(keys).unwrap();
        (tree.layout(stage, mode), mode.radius())
    }

    #[test]
    fn a_stage_moves_its_squares_and_says_when_nothing_does() {
        let mut motion = StageMotion::default();
        let (one, radius) = stage(&[1]);
        motion.settle(&one, radius, false, ms(0));
        assert!(
            !motion.is_moving(ms(0)),
            "the first square is there at once"
        );
        // A second one flies in: the first makes room, its corners go round.
        let (two, radius) = stage(&[1, 2]);
        motion.settle(&two, radius, false, ms(100));
        let (edge, to) = (DockEdge::Top, two.rects[&2]);
        motion.fly(2, pill(edge), to, edge, FlightDir::ToStage, ms(100));
        let first = motion.square(1, ms(100)).unwrap();
        assert_eq!((first.rect, first.radius), (one.rects[&1], 0.0));
        assert_eq!(motion.square(2, ms(100)).unwrap().rect, to);
        assert!(motion.is_moving(ms(100)));
        assert_eq!(motion.flying().collect::<Vec<_>>(), [2]);
        assert_eq!(motion.flight(1, ms(100)), None);
        assert_eq!(motion.flight(2, ms(100)).unwrap().rect, pill(edge));
        assert_eq!(motion.land(ms(519)), []);
        assert_eq!(motion.land(ms(520)), [(2, FlightDir::ToStage)]);
        assert_eq!(motion.land(ms(520)), [], "once");
        assert_eq!(motion.flying().count(), 0);
        assert!(!motion.is_moving(ms(1000)));
        let first = motion.square(1, ms(1000)).unwrap();
        assert_eq!((first.rect, first.radius), (two.rects[&1], 13.0));

        // The first goes: its card flies on when its square is gone.
        let (last, radius) = stage(&[2]);
        motion.settle(&last, radius, false, ms(1000));
        let from = two.rects[&1];
        motion.fly(1, from, pill(edge), edge, FlightDir::ToBar, ms(1000));
        assert_eq!(motion.square(1, ms(1000)), None);
        assert!(
            motion.is_moving(ms(9000)),
            "until it is taken out of the air"
        );
        assert_eq!(motion.land(ms(9000)), [(1, FlightDir::ToBar)]);
        assert!(!motion.is_moving(ms(9000)));
    }

    #[test]
    fn a_tab_called_back_in_the_air_turns_round_where_it_is() {
        let mut motion = StageMotion::default();
        let (two, radius) = stage(&[1, 2]);
        let (one, solo) = stage(&[1]);
        motion.settle(&one, solo, false, ms(0));
        let edge = DockEdge::Left;
        motion.fly(2, two.rects[&2], pill(edge), edge, FlightDir::ToBar, ms(0));
        let there = motion.flight(2, ms(120)).unwrap().rect;
        motion.settle(&two, radius, false, ms(120));
        let to = two.rects[&2];
        motion.fly(2, pill(edge), to, edge, FlightDir::ToStage, ms(120));
        let back = motion.flight(2, ms(120)).unwrap().rect;
        assert!(near(back.center(), there.center()));
        assert_eq!((back.w, back.h), (there.w, there.h));
        // One flight, whose end is its own.
        assert_eq!(motion.land(ms(380)), []);
        assert_eq!(motion.land(ms(540)), [(2, FlightDir::ToStage)]);

        // Docked before it landed, or its desk left: it does not land on the stage.
        motion.fly(2, pill(edge), to, edge, FlightDir::ToStage, ms(600));
        motion.settle(&one, solo, false, ms(700));
        assert_eq!(motion.flying().count(), 0);
    }

    #[test]
    fn a_square_whose_place_changed_in_the_air_goes_on_from_where_it_landed() {
        let mut motion = StageMotion::default();
        let (two, radius) = stage(&[1, 2]);
        motion.settle(&two, radius, false, ms(0));
        let (edge, to) = (DockEdge::Bottom, two.rects[&2]);
        motion.fly(2, pill(edge), to, edge, FlightDir::ToStage, ms(0));
        let (three, radius) = stage(&[1, 2, 3]);
        motion.settle(&three, radius, false, ms(100));
        motion.land(ms(420));
        assert_eq!(motion.square(2, ms(420)).unwrap().rect, to, "no leap");
        assert!(motion.is_moving(ms(420)));
        let rested = motion.square(2, ms(1500)).unwrap();
        assert_eq!(rested.rect, three.rects[&2]);
    }
}
