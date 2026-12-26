//! How the squares of a desk share its stage: a tree of splits ([`BspNode`]) and where it puts
//! each square ([`BspNode::layout`]).
//!
//! A node is one square, or a split of its room in two halves, side by side ([`SplitAxis::Row`])
//! or one above the other ([`SplitAxis::Col`]), each a node again. So squares never lie over each
//! other and leave no room empty, whatever is split, swapped, resized or taken out.
//!
//! Everything here is a pure function of the tree and of a rectangle in logical pixels. Which tree
//! a desk has, and when it changes, is [`crate::desks`]'s.

use std::collections::BTreeMap;

use crate::web::TabKey;

/// The most squares on a stage. More of them would be too small to read.
pub const MAX_STAGE_TILES: usize = 4;

/// The least share of a split its first half has.
pub const MIN_SPLIT_RATIO: f32 = 0.18;

/// The largest share of a split its first half has.
pub const MAX_SPLIT_RATIO: f32 = 0.82;

/// The room around framed squares, in pixels.
pub const STAGE_PAD_PX: f32 = 10.0;

/// The gutter between two framed squares, in pixels: what is dragged to resize them.
pub const STAGE_GAP_PX: f32 = 10.0;

/// The corner radius of framed squares, in pixels.
pub const TILE_RADIUS_PX: f32 = 13.0;

/// The border of framed squares, in pixels.
pub const TILE_BORDER_PX: f32 = 1.5;

/// How much of a square, from each of its edges, splits it when something is dropped there. What
/// is between the edges swaps.
pub const DROP_EDGE_FRACTION: f32 = 0.26;

/// How much more it counts, when the square next to one is looked for, to be off to the side of
/// the way looked than to be far along it.
const ASIDE_PENALTY: f32 = 2.2;

/// How a split lays its two halves out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitAxis {
    /// Side by side: the first half is on the left.
    Row,
    /// One above the other: the first half is on top.
    Col,
}

/// A side of a square: where another goes when it is split, or which way to look from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SplitSide {
    /// Left of it.
    Left,
    /// Right of it.
    Right,
    /// Above it.
    Top,
    /// Below it.
    Bottom,
}

impl SplitSide {
    /// How a split that puts something on this side is laid out.
    pub fn axis(self) -> SplitAxis {
        match self {
            Self::Left | Self::Right => SplitAxis::Row,
            Self::Top | Self::Bottom => SplitAxis::Col,
        }
    }

    /// Whether what goes on this side is the split's first half.
    pub fn is_first(self) -> bool {
        matches!(self, Self::Left | Self::Top)
    }
}

/// What dropping something on a square does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropAction {
    /// The square is split: what is dropped goes on this side of it.
    Split(SplitSide),
    /// What is dropped takes the square's place, and the square takes the place it had.
    Swap,
}

/// A rectangle, in logical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TileRect {
    /// Its left edge.
    pub x: f32,
    /// Its top edge.
    pub y: f32,
    /// Its width.
    pub w: f32,
    /// Its height.
    pub h: f32,
}

impl TileRect {
    /// The rectangle at `x`, `y` of size `w` by `h`.
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// Its middle.
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    /// Whether `point` is in it.
    pub fn contains(&self, (x, y): (f32, f32)) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    /// What it has in common with `other`, if that is any room at all.
    pub fn common(&self, other: Self) -> Option<Self> {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let w = (self.x + self.w).min(other.x + other.w) - x;
        let h = (self.y + self.h).min(other.y + other.h) - y;
        (w > 0.0 && h > 0.0).then_some(Self::new(x, y, w, h))
    }

    /// The same moved no further than it takes to lie in `room`, and cut where that is smaller.
    pub fn kept_in(self, room: Self) -> Self {
        let fit = |at: f32, length: f32, from: f32, all: f32| {
            let length = length.min(all).max(0.0);
            (at.min(from + (all - length)).max(from), length)
        };
        let (x, w) = fit(self.x, self.w, room.x, room.w);
        let (y, h) = fit(self.y, self.h, room.y, room.h);
        Self::new(x, y, w, h)
    }

    /// Its half on `side`: what a square dropped there would take.
    pub fn half(&self, side: SplitSide) -> Self {
        let (first, _, second) = self.split(side.axis(), 0.5, 0.0);
        if side.is_first() { first } else { second }
    }

    /// The same with every number finite and at least a pixel of room, whatever a window reports
    /// while it is minimized.
    fn sound(self) -> Self {
        let at = |v: f32| if v.is_finite() { v } else { 0.0 };
        let size = |v: f32| if v.is_finite() { v.max(1.0) } else { 1.0 };
        Self::new(at(self.x), at(self.y), size(self.w), size(self.h))
    }

    /// What is left of it `by` pixels in from each edge, less where that would leave little.
    fn inset(self, by: f32) -> Self {
        let by = by.min(self.w / 8.0).min(self.h / 8.0);
        Self::new(
            self.x + by,
            self.y + by,
            self.w - 2.0 * by,
            self.h - 2.0 * by,
        )
    }

    /// Its first half, the gutter of `gap` pixels (less where there is little room) after it, and
    /// its second half: the first has `ratio` of what the gutter leaves.
    fn split(self, axis: SplitAxis, ratio: f32, gap: f32) -> (Self, Self, Self) {
        let length = self.length(axis);
        let gap = gap.min(length / 8.0);
        let first = (length - gap) * split_ratio(ratio);
        let second = length - gap - first;
        let part = |from: f32, length: f32| match axis {
            SplitAxis::Row => Self::new(self.x + from, self.y, length, self.h),
            SplitAxis::Col => Self::new(self.x, self.y + from, self.w, length),
        };
        (
            part(0.0, first),
            part(first, gap),
            part(first + gap, second),
        )
    }

    fn length(&self, axis: SplitAxis) -> f32 {
        match axis {
            SplitAxis::Row => self.w,
            SplitAxis::Col => self.h,
        }
    }
}

/// `ratio` as a split has it: within [`MIN_SPLIT_RATIO`] and [`MAX_SPLIT_RATIO`], and a half where
/// it is no number.
pub fn split_ratio(ratio: f32) -> f32 {
    if ratio.is_nan() {
        0.5
    } else {
        ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO)
    }
}

/// How the squares of a stage are framed. Computed by [`StageFrameMode::of`]; never stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageFrameMode {
    /// One square from edge to edge: no room around it, no border, square corners.
    SoloBleed,
    /// Squares with room around them, gutters between them, a border and round corners.
    FramedTiles,
}

impl StageFrameMode {
    /// How `visible_len` squares are framed. A square alone is framed too while another is being
    /// pulled out of the bar (`pulling_from_bar`), to show where it can go, and in a narrow
    /// window.
    pub fn of(visible_len: usize, pulling_from_bar: bool, narrow_viewport: bool) -> Self {
        if visible_len == 1 && !pulling_from_bar && !narrow_viewport {
            Self::SoloBleed
        } else {
            Self::FramedTiles
        }
    }

    /// The room around the squares, in pixels.
    pub fn pad(self) -> f32 {
        self.framed(STAGE_PAD_PX)
    }

    /// The gutter between two squares, in pixels.
    pub fn gap(self) -> f32 {
        self.framed(STAGE_GAP_PX)
    }

    /// The squares' corner radius, in pixels.
    pub fn radius(self) -> f32 {
        self.framed(TILE_RADIUS_PX)
    }

    /// The squares' border, in pixels.
    pub fn border(self) -> f32 {
        self.framed(TILE_BORDER_PX)
    }

    fn framed(self, px: f32) -> f32 {
        match self {
            Self::SoloBleed => 0.0,
            Self::FramedTiles => px,
        }
    }
}

/// The gutter of a split: what is dragged to give one half more room.
#[derive(Clone, Debug, PartialEq)]
pub struct Gutter {
    /// Which split of the tree: for each split from the top down to it, whether it is in the
    /// second half. What [`BspNode::set_gutter_ratio`] takes.
    pub path: Vec<bool>,
    /// How its split is laid out: a gutter of a [`SplitAxis::Row`] stands and is dragged sideways.
    pub axis: SplitAxis,
    /// Where it is.
    pub rect: TileRect,
    /// The room of its split: both halves and the gutter.
    pub area: TileRect,
}

impl Gutter {
    /// The ratio its split has once the middle of the gutter is dragged to `point`.
    pub fn ratio_at(&self, (x, y): (f32, f32)) -> f32 {
        let along = match self.axis {
            SplitAxis::Row => x - self.area.x,
            SplitAxis::Col => y - self.area.y,
        };
        let gap = self.rect.length(self.axis);
        split_ratio((along - gap / 2.0) / (self.area.length(self.axis) - gap))
    }
}

/// A split a square is in one half of ([`BspNode::split_of`]).
#[derive(Clone, Debug, PartialEq)]
pub struct SplitOf {
    /// Which split of the tree, as [`Gutter::path`] says it.
    pub path: Vec<bool>,
    /// How much of the room its first half has.
    pub ratio: f32,
    /// Whether the square is in the first half.
    pub is_first: bool,
}

/// Where everything on a stage is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StageLayout {
    /// Each square's place.
    pub rects: BTreeMap<TabKey, TileRect>,
    /// The gutters between them, a split's before those in its halves.
    pub gutters: Vec<Gutter>,
}

/// A stage's squares: one, or a split of its room. See the module documentation.
///
/// A square is named by its tab's id ([`crate::tabs::Tabs::id`]). The functions here make only
/// trees of at most [`MAX_STAGE_TILES`] squares, none of them twice, with every ratio within its
/// bounds.
#[derive(Clone, Debug, PartialEq)]
pub enum BspNode {
    /// A square.
    Leaf(TabKey),
    /// Two halves.
    Split {
        /// How they are laid out.
        axis: SplitAxis,
        /// How much of the room the first has.
        ratio: f32,
        /// The first: on the left, or on top.
        a: Box<BspNode>,
        /// The second.
        b: Box<BspNode>,
    },
}

impl BspNode {
    /// Two halves of a room, `a` first.
    pub fn split(axis: SplitAxis, ratio: f32, a: Self, b: Self) -> Self {
        Self::Split {
            axis,
            ratio: split_ratio(ratio),
            a: Box::new(a),
            b: Box::new(b),
        }
    }

    /// The squares, first halves first: from left to right and from top to bottom.
    pub fn leaves(&self) -> Vec<TabKey> {
        fn walk(node: &BspNode, out: &mut Vec<TabKey>) {
            match node {
                BspNode::Leaf(tab) => out.push(*tab),
                BspNode::Split { a, b, .. } => {
                    walk(a, out);
                    walk(b, out);
                }
            }
        }
        let mut out = Vec::with_capacity(MAX_STAGE_TILES);
        walk(self, &mut out);
        out
    }

    /// Whether `tab` is one of the squares.
    pub fn contains(&self, tab: TabKey) -> bool {
        match self {
            Self::Leaf(t) => *t == tab,
            Self::Split { a, b, .. } => a.contains(tab) || b.contains(tab),
        }
    }

    /// The tree with square `target` split, `incoming` on `side` of it and the first of the two
    /// with `ratio` of the room. `None` when `target` is not a square, `incoming` is one already,
    /// or there are [`MAX_STAGE_TILES`].
    pub fn insert_at(
        &self,
        target: TabKey,
        incoming: TabKey,
        side: SplitSide,
        ratio: f32,
    ) -> Option<Self> {
        self.insert_beside(&[target], incoming, side, ratio)
    }

    /// The same beside several squares: the smallest part of the tree that has all of `beside` is
    /// split, whatever else is in it.
    pub fn insert_beside(
        &self,
        beside: &[TabKey],
        incoming: TabKey,
        side: SplitSide,
        ratio: f32,
    ) -> Option<Self> {
        let leaves = self.leaves();
        if leaves.len() >= MAX_STAGE_TILES
            || leaves.contains(&incoming)
            || beside.is_empty()
            || !beside.iter().all(|tab| leaves.contains(tab))
        {
            return None;
        }
        Some(self.split_part(beside, incoming, side, ratio))
    }

    fn split_part(&self, part: &[TabKey], incoming: TabKey, side: SplitSide, ratio: f32) -> Self {
        if let Self::Split {
            axis,
            ratio: held,
            a,
            b,
        } = self
        {
            let has_all = |half: &Self| part.iter().all(|tab| half.contains(*tab));
            let within = |half: &Self| half.split_part(part, incoming, side, ratio);
            if has_all(a) {
                return Self::split(*axis, *held, within(a), (**b).clone());
            }
            if has_all(b) {
                return Self::split(*axis, *held, (**a).clone(), within(b));
            }
        }
        let (a, b) = if side.is_first() {
            (Self::Leaf(incoming), self.clone())
        } else {
            (self.clone(), Self::Leaf(incoming))
        };
        Self::split(side.axis(), ratio, a, b)
    }

    /// Where square `tab` stands, as [`BspNode::insert_beside`] takes it: the squares of the other half
    /// of its split, its side of them, and how much of the room the first half has. `None` for a square
    /// alone.
    pub fn place_of(&self, tab: TabKey) -> Option<(Vec<TabKey>, SplitSide, f32)> {
        let Self::Split { axis, ratio, a, b } = self else {
            return None;
        };
        let (half, other, side) = match (a.contains(tab), axis) {
            (true, SplitAxis::Row) => (a, b, SplitSide::Left),
            (true, SplitAxis::Col) => (a, b, SplitSide::Top),
            (false, SplitAxis::Row) => (b, a, SplitSide::Right),
            (false, SplitAxis::Col) => (b, a, SplitSide::Bottom),
        };
        match &**half {
            Self::Leaf(t) => (*t == tab).then(|| (other.leaves(), side, *ratio)),
            half => half.place_of(tab),
        }
    }

    /// The tree without square `target`, whose room goes to the other half of its split. `None`
    /// when it was the last one.
    pub fn remove(&self, target: TabKey) -> Option<Self> {
        match self {
            Self::Leaf(tab) => (*tab != target).then(|| self.clone()),
            Self::Split { axis, ratio, a, b } => match (a.remove(target), b.remove(target)) {
                (Some(a), Some(b)) => Some(Self::split(*axis, *ratio, a, b)),
                (a, b) => a.or(b),
            },
        }
    }

    /// The tree with `one` where `other` is and `other` where `one` is. When only one of them is a
    /// square, the other takes its place.
    pub fn swap(&self, one: TabKey, other: TabKey) -> Self {
        self.map(&|tab| {
            Self::Leaf(if tab == one {
                other
            } else if tab == other {
                one
            } else {
                tab
            })
        })
    }

    /// Gives the first half of the split at `path` ([`Gutter::path`]) `ratio` of its room, as near
    /// as a split allows; whether there is such a split.
    pub fn set_gutter_ratio(&mut self, path: &[bool], ratio: f32) -> bool {
        match (self, path) {
            (Self::Split { ratio: held, .. }, []) => {
                *held = split_ratio(ratio);
                true
            }
            (Self::Split { a, .. }, [false, rest @ ..]) => a.set_gutter_ratio(rest, ratio),
            (Self::Split { b, .. }, [true, rest @ ..]) => b.set_gutter_ratio(rest, ratio),
            (Self::Leaf(_), _) => false,
        }
    }

    /// The deepest split laid out along `axis` with square `tab` in one of its halves: the one whose
    /// gutter is next to it that way.
    pub fn split_of(&self, tab: TabKey, axis: SplitAxis) -> Option<SplitOf> {
        let mut node = self;
        let mut path = Vec::new();
        let mut found = None;
        while let Self::Split {
            axis: laid_out,
            ratio,
            a,
            b,
        } = node
        {
            let is_first = a.contains(tab);
            if !is_first && !b.contains(tab) {
                return None;
            }
            if *laid_out == axis {
                found = Some(SplitOf {
                    path: path.clone(),
                    ratio: *ratio,
                    is_first,
                });
            }
            path.push(!is_first);
            node = if is_first { a } else { b };
        }
        found
    }

    /// `keys` spread evenly: one alone, two side by side, three as one on the left and two one
    /// above the other on the right, four as two rows of two. `None` for none, for more than
    /// [`MAX_STAGE_TILES`], and for one key twice.
    pub fn balanced(keys: &[TabKey]) -> Option<Self> {
        let leaf = |i: usize| Self::Leaf(keys[i]);
        let row = |a, b| Self::split(SplitAxis::Row, 0.5, a, b);
        let col = |a, b| Self::split(SplitAxis::Col, 0.5, a, b);
        if (1..keys.len()).any(|i| keys[..i].contains(&keys[i])) {
            return None;
        }
        match keys.len() {
            1 => Some(leaf(0)),
            2 => Some(row(leaf(0), leaf(1))),
            3 => Some(Self::split(
                SplitAxis::Row,
                0.44,
                leaf(0),
                col(leaf(1), leaf(2)),
            )),
            4 => Some(col(row(leaf(0), leaf(1)), row(leaf(2), leaf(3)))),
            _ => None,
        }
    }

    /// The tree of two squares side by side with `incoming` as a third column at the right edge, a third
    /// of the room wide. `None` for any other tree.
    pub fn with_third_column(&self, incoming: TabKey) -> Option<Self> {
        let Self::Split { axis, a, b, .. } = self else {
            return None;
        };
        let (Self::Leaf(_), Self::Leaf(_), SplitAxis::Row) = (&**a, &**b, axis) else {
            return None;
        };
        self.insert_beside(&self.leaves(), incoming, SplitSide::Right, 2.0 / 3.0)
    }

    /// Three columns, each a third of the room wide.
    pub fn columns([a, b, c]: [TabKey; 3]) -> Option<Self> {
        Self::balanced(&[a, b])?.with_third_column(c)
    }

    /// The side of square `target` another goes on when nobody says which: across the split
    /// `target` is in, so that squares opened one after the other do not become slivers, and on the
    /// right of one alone.
    pub fn open_side(&self, target: TabKey) -> SplitSide {
        match self {
            Self::Leaf(_) => SplitSide::Right,
            Self::Split { axis, a, b, .. } => {
                let half = if a.contains(target) { a } else { b };
                match (&**half, axis) {
                    (Self::Split { .. }, _) => half.open_side(target),
                    (Self::Leaf(_), SplitAxis::Row) => SplitSide::Bottom,
                    (Self::Leaf(_), SplitAxis::Col) => SplitSide::Right,
                }
            }
        }
    }

    /// Where each square and gutter is on `stage`, framed as `mode` says. Every rectangle is finite
    /// and has room, whatever `stage` is.
    pub fn layout(&self, stage: TileRect, mode: StageFrameMode) -> StageLayout {
        let mut out = StageLayout::default();
        let room = stage.sound().inset(mode.pad());
        self.place(room, mode.gap(), &mut Vec::new(), &mut out);
        out
    }

    fn place(&self, area: TileRect, gap: f32, path: &mut Vec<bool>, out: &mut StageLayout) {
        match self {
            Self::Leaf(tab) => {
                out.rects.insert(*tab, area);
            }
            Self::Split { axis, ratio, a, b } => {
                let (first, rect, second) = area.split(*axis, *ratio, gap);
                out.gutters.push(Gutter {
                    path: path.clone(),
                    axis: *axis,
                    rect,
                    area,
                });
                for (half, room, is_second) in [(a, first, false), (b, second, true)] {
                    path.push(is_second);
                    half.place(room, gap, path, out);
                    path.pop();
                }
            }
        }
    }

    /// The tree with each square made what `f` says.
    fn map(&self, f: &impl Fn(TabKey) -> Self) -> Self {
        match self {
            Self::Leaf(tab) => f(*tab),
            Self::Split { axis, ratio, a, b } => Self::split(*axis, *ratio, a.map(f), b.map(f)),
        }
    }
}

/// What dropping something at `point` does: to which square of `rects`, what, and the room what is
/// dropped would take, to show it before. `ignore` is the square being dragged, if one is: nothing
/// is dropped on itself.
pub fn detect_drop(
    point: (f32, f32),
    rects: &BTreeMap<TabKey, TileRect>,
    ignore: Option<TabKey>,
) -> Option<(TabKey, DropAction, TileRect)> {
    let (tab, rect) = rects
        .iter()
        .find(|(tab, rect)| Some(**tab) != ignore && rect.contains(point))?;
    let across = (point.0 - rect.x) / rect.w;
    let down = (point.1 - rect.y) / rect.h;
    let (from_edge, side) = [
        (across, SplitSide::Left),
        (1.0 - across, SplitSide::Right),
        (down, SplitSide::Top),
        (1.0 - down, SplitSide::Bottom),
    ]
    .into_iter()
    .min_by(|a, b| a.0.total_cmp(&b.0))?;
    Some(if from_edge < DROP_EDGE_FRACTION {
        (*tab, DropAction::Split(side), rect.half(side))
    } else {
        (*tab, DropAction::Swap, *rect)
    })
}

/// The square next to `from` on its side `toward`: the nearest one that way by the middles of
/// `rects`, where being off to the side counts more than being far. `None` when there is none that
/// way.
pub fn spatial_neighbor(
    from: TabKey,
    toward: SplitSide,
    rects: &BTreeMap<TabKey, TileRect>,
) -> Option<TabKey> {
    let (x, y) = rects.get(&from)?.center();
    rects
        .iter()
        .filter(|(tab, _)| **tab != from)
        .filter_map(|(tab, rect)| {
            let center = rect.center();
            let (dx, dy) = (center.0 - x, center.1 - y);
            let (along, aside) = match toward {
                SplitSide::Left => (-dx, dy),
                SplitSide::Right => (dx, dy),
                SplitSide::Top => (-dy, dx),
                SplitSide::Bottom => (dy, dx),
            };
            let distance = along + ASIDE_PENALTY * aside.abs();
            // Of two as near, the one further up, then the one further left.
            (along > 0.5).then_some((*tab, [distance, center.1, center.0]))
        })
        .min_by(|(_, a), (_, b)| {
            let nearer = a.iter().zip(b).map(|(a, b)| a.total_cmp(b));
            nearer.fold(std::cmp::Ordering::Equal, std::cmp::Ordering::then)
        })
        .map(|(tab, _)| tab)
}

#[cfg(test)]
mod tests {
    use super::*;

    use SplitSide::{Bottom, Left, Right, Top};
    use StageFrameMode::{FramedTiles, SoloBleed};

    const SIDES: [SplitSide; 4] = [Left, Right, Top, Bottom];
    const STAGE: TileRect = TileRect::new(0.0, 40.0, 1200.0, 800.0);

    fn leaf(tab: TabKey) -> BspNode {
        BspNode::Leaf(tab)
    }

    #[test]
    fn rectangles_have_in_common_what_is_in_both() {
        let one = TileRect::new(100.0, 10.0, 300.0, 30.0);
        for (other, both) in [
            ((150.0, 20.0, 50.0, 90.0), Some((150.0, 20.0, 50.0, 20.0))),
            ((0.0, 0.0, 900.0, 900.0), Some((100.0, 10.0, 300.0, 30.0))),
            // Beside it, also where they touch.
            ((400.0, 10.0, 50.0, 30.0), None),
            ((100.0, 41.0, 300.0, 30.0), None),
        ] {
            let rect = |(x, y, w, h)| TileRect::new(x, y, w, h);
            assert_eq!(one.common(rect(other)), both.map(rect));
            assert_eq!(rect(other).common(one), both.map(rect));
        }
    }

    #[test]
    fn a_rectangle_is_kept_in_a_room() {
        let room = TileRect::new(100.0, 10.0, 300.0, 30.0);
        let kept = |x, y, w, h| {
            let kept = TileRect::new(x, y, w, h).kept_in(room);
            [kept.x, kept.y, kept.w, kept.h]
        };
        assert_eq!(kept(150.0, 11.0, 80.0, 28.0), [150.0, 11.0, 80.0, 28.0]);
        // Beyond an end of it, or partly.
        assert_eq!(kept(-500.0, 11.0, 80.0, 28.0), [100.0, 11.0, 80.0, 28.0]);
        assert_eq!(kept(390.0, 60.0, 80.0, 28.0), [320.0, 12.0, 80.0, 28.0]);
        // Larger than it.
        assert_eq!(kept(50.0, 0.0, 400.0, 90.0), [100.0, 10.0, 300.0, 30.0]);
        let nowhere = TileRect::new(5.0, 5.0, 9.0, 9.0).kept_in(TileRect::default());
        assert_eq!(nowhere, TileRect::default());
    }

    /// Every tree of one to four squares that splits can make, with different ratios.
    fn every_tree() -> Vec<BspNode> {
        let mut all = vec![leaf(1)];
        let mut last = all.clone();
        for incoming in 2..=MAX_STAGE_TILES as TabKey {
            let ratio = [0.3, 0.5, 0.75][incoming as usize - 2];
            let mut next = Vec::new();
            for tree in &last {
                for target in tree.leaves() {
                    for side in SIDES {
                        next.push(tree.insert_at(target, incoming, side, ratio).unwrap());
                    }
                }
            }
            all.extend(next.iter().cloned());
            last = next;
        }
        assert_eq!(all.len(), 1 + 4 + 32 + 384);
        all
    }

    /// The squares are `tabs`, each once, and wherever they are laid out none is over another, all
    /// have room and are on the stage, and together with the gutters and the room around them they
    /// cover it.
    fn check(tree: &BspNode, tabs: &[TabKey]) {
        let mut leaves = tree.leaves();
        leaves.sort_unstable();
        assert_eq!(leaves, tabs, "{tree:?}");
        let odd = [
            TileRect::new(-50.0, 3.5, 333.3, 2000.0),
            TileRect::new(0.0, 0.0, 12.0, 9.0),
            TileRect::new(f32::NAN, f32::INFINITY, -4.0, f32::NAN),
        ];
        for stage in [STAGE].into_iter().chain(odd) {
            for mode in [SoloBleed, FramedTiles] {
                let layout = tree.layout(stage, mode);
                let stage = stage.sound();
                assert!(layout.rects.keys().eq(tabs), "{tree:?}");
                assert_eq!(layout.gutters.len(), tabs.len() - 1);
                let gutters = layout.gutters.iter().map(|g| g.rect);
                let all: Vec<_> = layout.rects.values().copied().chain(gutters).collect();
                let slack = stage.w.max(stage.h) * 1e-5;
                let mut covered = 0.0;
                for (i, r) in all.iter().enumerate() {
                    let numbers = [r.x, r.y, r.w, r.h];
                    assert!(numbers.iter().all(|n| n.is_finite()), "{r:?} on {stage:?}");
                    if i < tabs.len() {
                        assert!(r.w > 0.0 && r.h > 0.0, "{r:?} on {stage:?}");
                    }
                    assert!(r.x >= stage.x - slack && r.y >= stage.y - slack);
                    assert!(r.x + r.w <= stage.x + stage.w + slack);
                    assert!(r.y + r.h <= stage.y + stage.h + slack);
                    for other in &all[..i] {
                        let across = (r.x + r.w).min(other.x + other.w) - r.x.max(other.x);
                        let down = (r.y + r.h).min(other.y + other.h) - r.y.max(other.y);
                        assert!(
                            across <= slack || down <= slack,
                            "{r:?} is over {other:?} in {tree:?}"
                        );
                    }
                    covered += r.w * r.h;
                }
                let room = stage.inset(mode.pad());
                let room = room.w * room.h;
                assert!((covered - room).abs() <= room * 1e-3, "{covered} of {room}");
            }
        }
    }

    #[test]
    fn whatever_is_split_swapped_removed_or_resized_squares_never_overlap() {
        for tree in every_tree() {
            let tabs: Vec<TabKey> = (1..=tree.leaves().len() as TabKey).collect();
            check(&tree, &tabs);
            for &one in &tabs {
                for &other in &tabs {
                    check(&tree.swap(one, other), &tabs);
                }
                let left: Vec<TabKey> = tabs.iter().copied().filter(|t| *t != one).collect();
                match tree.remove(one) {
                    Some(tree) => check(&tree, &left),
                    None => assert!(left.is_empty()),
                }
            }
            assert_eq!(tree.remove(99).as_ref(), Some(&tree));
            for gutter in tree.layout(STAGE, FramedTiles).gutters {
                for ratio in [f32::NAN, f32::NEG_INFINITY, 0.0, 0.31, 1.0, 9.0] {
                    let mut tree = tree.clone();
                    assert!(tree.set_gutter_ratio(&gutter.path, ratio));
                    check(&tree, &tabs);
                }
            }
        }
    }

    #[test]
    fn a_square_goes_on_the_side_asked_for_and_only_one_that_can() {
        for (side, first) in [(Left, true), (Right, false), (Top, true), (Bottom, false)] {
            let tree = leaf(1).insert_at(1, 2, side, 0.3).unwrap();
            let (a, b) = if first { (2, 1) } else { (1, 2) };
            assert_eq!(tree, BspNode::split(side.axis(), 0.3, leaf(a), leaf(b)));
        }
        let four = BspNode::balanced(&[1, 2, 3, 4]).unwrap();
        assert_eq!(four.insert_at(1, 5, Right, 0.5), None, "no room");
        assert_eq!(leaf(1).insert_at(1, 1, Right, 0.5), None, "there already");
        assert_eq!(leaf(1).insert_at(3, 2, Right, 0.5), None, "no such square");
        // What is asked for past the bounds is what is nearest to it.
        for (asked, given) in [(0.0, 0.18), (1.0, 0.82), (f32::NAN, 0.5)] {
            let tree = leaf(1).insert_at(1, 2, Right, asked).unwrap();
            assert_eq!(
                tree,
                BspNode::split(SplitAxis::Row, given, leaf(1), leaf(2))
            );
        }
    }

    #[test]
    fn a_square_taken_out_goes_back_to_the_place_it_had() {
        for tree in every_tree() {
            for tab in tree.leaves() {
                let place = tree.place_of(tab);
                let Some(without) = tree.remove(tab) else {
                    assert_eq!(place, None, "one alone");
                    continue;
                };
                let (beside, side, ratio) = place.unwrap();
                let back = without.insert_beside(&beside, tab, side, ratio);
                assert_eq!(back.as_ref(), Some(&tree), "{tab}");
            }
            assert_eq!(tree.place_of(99), None);
        }
        // Beside two that do not make up a half: beside all that is between them.
        let three = BspNode::balanced(&[1, 2, 3]).unwrap();
        let tree = three.insert_beside(&[1, 3], 4, Bottom, 0.8);
        let below = BspNode::split(SplitAxis::Col, 0.8, three.clone(), leaf(4));
        assert_eq!(tree, Some(below));
        for beside in [&[][..], &[1, 5]] {
            assert_eq!(three.insert_beside(beside, 4, Bottom, 0.5), None);
        }
    }

    #[test]
    fn a_square_taken_out_leaves_its_room_to_the_other_half() {
        let tree = BspNode::balanced(&[1, 2, 3]).unwrap();
        let right = BspNode::split(SplitAxis::Col, 0.5, leaf(2), leaf(3));
        assert_eq!(tree.remove(1), Some(right));
        assert_eq!(
            tree.remove(3),
            Some(BspNode::split(SplitAxis::Row, 0.44, leaf(1), leaf(2)))
        );
        assert_eq!(leaf(1).remove(1), None);
    }

    #[test]
    fn a_swap_changes_places_and_nothing_else() {
        let tree = BspNode::balanced(&[1, 2, 3]).unwrap();
        assert_eq!(tree.swap(1, 3), BspNode::balanced(&[3, 2, 1]).unwrap());
        assert_eq!(tree.swap(3, 1), tree.swap(1, 3));
        // One that is not on the stage takes the other's place.
        assert_eq!(tree.swap(9, 2), BspNode::balanced(&[1, 9, 3]).unwrap());
        assert_eq!(tree.swap(2, 2), tree);
    }

    #[test]
    fn a_gutter_moves_its_own_split_and_follows_the_pointer() {
        let mut tree = BspNode::balanced(&[1, 2, 3]).unwrap();
        let gutters = tree.layout(STAGE, FramedTiles).gutters;
        assert_eq!(gutters[0].path, Vec::<bool>::new());
        assert_eq!(gutters[1].path, [true]);
        for (i, to) in [(0, (700.0, 500.0)), (1, (900.0, 300.0))] {
            let gutter = &gutters[i];
            assert!(tree.set_gutter_ratio(&gutter.path, gutter.ratio_at(to)));
            let (x, y) = tree.layout(STAGE, FramedTiles).gutters[i].rect.center();
            let (at, wanted) = match gutter.axis {
                SplitAxis::Row => (x, to.0),
                SplitAxis::Col => (y, to.1),
            };
            assert!((at - wanted).abs() < 0.01, "at {at}, not {wanted}");
        }
        // Dragged past where it may go, it stops there.
        assert_eq!(gutters[0].ratio_at((-500.0, 0.0)), MIN_SPLIT_RATIO);
        assert_eq!(gutters[0].ratio_at((5000.0, 0.0)), MAX_SPLIT_RATIO);
        // There is no such split.
        let before = tree.clone();
        for path in [&[false][..], &[true, true], &[true, false, true]] {
            assert!(!tree.set_gutter_ratio(path, 0.3));
        }
        assert_eq!(tree, before);
    }

    #[test]
    fn a_balanced_stage_is_a_row_then_a_column_beside_one_then_two_rows() {
        assert_eq!(BspNode::balanced(&[]), None);
        assert_eq!(BspNode::balanced(&[1]), Some(leaf(1)));
        assert_eq!(BspNode::balanced(&[1, 2, 1]), None);
        assert_eq!(BspNode::balanced(&[1, 2, 3, 4, 5]), None);
        let rects = |keys: &[TabKey]| {
            let tree = BspNode::balanced(keys).unwrap();
            assert_eq!(tree.leaves(), keys);
            let stage = TileRect::new(0.0, 0.0, 1000.0, 600.0);
            let rects = tree.layout(stage, SoloBleed).rects;
            rects
                .values()
                .map(|r| [r.x, r.y, r.w, r.h].map(f32::round))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            rects(&[1, 2]),
            [[0.0, 0.0, 500.0, 600.0], [500.0, 0.0, 500.0, 600.0]]
        );
        assert_eq!(
            rects(&[1, 2, 3]),
            [
                [0.0, 0.0, 440.0, 600.0],
                [440.0, 0.0, 560.0, 300.0],
                [440.0, 300.0, 560.0, 300.0]
            ]
        );
        assert_eq!(
            rects(&[1, 2, 3, 4]),
            [
                [0.0, 0.0, 500.0, 300.0],
                [500.0, 0.0, 500.0, 300.0],
                [0.0, 300.0, 500.0, 300.0],
                [500.0, 300.0, 500.0, 300.0]
            ]
        );
    }

    #[test]
    fn three_columns_are_as_wide_as_each_other() {
        let stage = TileRect::new(0.0, 0.0, 2140.0, 1000.0);
        let columns = BspNode::columns([3, 1, 2]).unwrap();
        assert_eq!(columns.leaves(), [3, 1, 2]);
        let rects = columns.layout(stage, FramedTiles).rects;
        for rect in rects.values() {
            // To half a gutter, for the first two share theirs.
            assert!((rect.w - 700.0).abs() <= 5.0, "{rects:?}");
            assert_eq!(rect.h, 980.0);
        }
        // The two that were there share what is left as they did.
        let two = BspNode::split(SplitAxis::Row, 0.3, leaf(1), leaf(2));
        let three = two.with_third_column(3).unwrap();
        let rects = three.layout(stage, SoloBleed).rects;
        let widths = [1, 2, 3].map(|tab| rects[&tab].w / stage.w);
        for (width, share) in widths.into_iter().zip([0.2, 0.7 * 2.0 / 3.0, 1.0 / 3.0]) {
            assert!((width - share).abs() < 1e-5, "{widths:?}");
        }
        assert_eq!(BspNode::columns([1, 2, 1]), None);
        // Neither beside one, nor beside two one above the other, nor as a fourth.
        let above = BspNode::split(SplitAxis::Col, 0.5, leaf(1), leaf(2));
        for tree in [leaf(1), above, three] {
            assert_eq!(tree.with_third_column(9), None, "{tree:?}");
        }
    }

    #[test]
    fn one_square_fills_the_stage_and_several_are_framed() {
        let of = StageFrameMode::of;
        assert_eq!(of(1, false, false), SoloBleed);
        for (squares, pulling, narrow) in [
            (1, true, false),
            (1, false, true),
            (2, false, false),
            (4, false, false),
            (0, false, false),
        ] {
            assert_eq!(of(squares, pulling, narrow), FramedTiles);
        }
        let numbers = |m: StageFrameMode| [m.pad(), m.gap(), m.radius(), m.border()];
        assert_eq!(numbers(SoloBleed), [0.0; 4]);
        assert_eq!(numbers(FramedTiles), [10.0, 10.0, 13.0, 1.5]);

        let rect = |tree: &BspNode, mode| tree.layout(STAGE, mode).rects[&1];
        assert_eq!(rect(&leaf(1), SoloBleed), STAGE);
        let framed = TileRect::new(10.0, 50.0, 1180.0, 780.0);
        assert_eq!(rect(&leaf(1), FramedTiles), framed);
        let two = BspNode::balanced(&[1, 2]).unwrap();
        let layout = two.layout(STAGE, FramedTiles);
        assert_eq!(layout.rects[&1], TileRect::new(10.0, 50.0, 585.0, 780.0));
        assert_eq!(layout.rects[&2], TileRect::new(605.0, 50.0, 585.0, 780.0));
        let gutter = TileRect::new(595.0, 50.0, 10.0, 780.0);
        assert_eq!(layout.gutters[0].rect, gutter);
    }

    #[test]
    fn a_drop_splits_at_an_edge_and_swaps_in_the_middle() {
        let rects = BTreeMap::from([
            (1, TileRect::new(100.0, 0.0, 200.0, 100.0)),
            (2, TileRect::new(310.0, 0.0, 200.0, 100.0)),
        ]);
        let at = |across: f32, down: f32| {
            detect_drop((100.0 + 200.0 * across, 100.0 * down), &rects, None)
                .map(|(tab, action, room)| {
                    assert_eq!(tab, 1);
                    (action, room)
                })
                .unwrap()
        };
        let split = DropAction::Split;
        let half = |x, y, w, h| TileRect::new(x, y, w, h);
        assert_eq!(at(0.25, 0.5), (split(Left), half(100.0, 0.0, 100.0, 100.0)));
        assert_eq!(
            at(0.75, 0.5),
            (split(Right), half(200.0, 0.0, 100.0, 100.0))
        );
        assert_eq!(at(0.5, 0.25), (split(Top), half(100.0, 0.0, 200.0, 50.0)));
        assert_eq!(
            at(0.5, 0.75),
            (split(Bottom), half(100.0, 50.0, 200.0, 50.0))
        );
        for (across, down) in [(0.27, 0.27), (0.5, 0.5), (0.73, 0.73)] {
            assert_eq!(at(across, down), (DropAction::Swap, rects[&1]));
        }
        // In a corner, the nearer edge.
        assert_eq!(at(0.1, 0.05).0, split(Top));
        assert_eq!(at(0.05, 0.1).0, split(Left));
        // Nothing lands on itself, in a gutter or outside.
        assert_eq!(detect_drop((200.0, 50.0), &rects, Some(1)), None);
        assert_eq!(detect_drop((305.0, 50.0), &rects, None), None);
        assert_eq!(detect_drop((200.0, 150.0), &rects, None), None);
        assert_eq!(detect_drop((f32::NAN, 50.0), &rects, None), None);
    }

    #[test]
    fn the_square_next_to_one_is_the_nearest_that_way() {
        let next = |keys: &[TabKey], from, toward| {
            let rects = BspNode::balanced(keys)
                .unwrap()
                .layout(STAGE, FramedTiles)
                .rects;
            spatial_neighbor(from, toward, &rects)
        };
        let grid = [1, 2, 3, 4];
        for (from, to) in [
            (1, [None, Some(2), None, Some(3)]),
            (2, [Some(1), None, None, Some(4)]),
            (3, [None, Some(4), Some(1), None]),
            (4, [Some(3), None, Some(2), None]),
        ] {
            assert_eq!(SIDES.map(|side| next(&grid, from, side)), to, "from {from}");
        }
        // Two as near: the upper one, whichever has the lower key.
        assert_eq!(next(&[1, 2, 3], 1, Right), Some(2));
        assert_eq!(next(&[1, 3, 2], 1, Right), Some(3));
        assert_eq!(next(&[1, 2, 3], 3, Left), Some(1));
        assert_eq!(next(&[1], 1, Left), None);
        assert_eq!(next(&[1], 7, Left), None);
        // One straight ahead comes before a nearer one off to the side.
        let rects = BTreeMap::from([
            (1, TileRect::new(0.0, 0.0, 100.0, 100.0)),
            (2, TileRect::new(120.0, 200.0, 100.0, 100.0)),
            (3, TileRect::new(400.0, 0.0, 100.0, 100.0)),
        ]);
        assert_eq!(spatial_neighbor(1, Right, &rects), Some(3));
    }

    #[test]
    fn a_square_opened_beside_another_goes_across_the_split_it_is_in() {
        assert_eq!(leaf(1).open_side(1), Right);
        let three = BspNode::balanced(&[1, 2, 3]).unwrap();
        assert_eq!(three.open_side(1), Bottom);
        assert_eq!(three.open_side(3), Right);
    }
}
