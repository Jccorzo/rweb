//! The rows of a long list, as a reader that draws only some of them sees them: where each row
//! is, and which rows to ask the page for (`docs/VIEW.md`, section 16).
//!
//! A `list` declares how many rows it has and how tall a row is thought to be, and holds only
//! some of them. A reader measures the rows it draws ([`RowHeights::measure`]); a row it never
//! drew is as tall as the estimate. So every row has a place, whether the list holds it or not,
//! and the room of the rows that are not there is empty.
//!
//! What to ask for is one rule, [`ListRows::wanted`], for every reader: the rows in view and
//! those within [`MARGIN`] of it are needed, and when the list does not hold one of them the page
//! is asked for everything within [`OVERSCAN`] of the view. What was asked last is remembered, so
//! the same rows are not asked for twice while the answer is on its way.
//!
//! Memory is by the rows measured, never by the number declared. Lengths are integers, in
//! sixty-fourths of a pixel ([`UNITS`]): sums do not drift.

use std::collections::BTreeMap;

/// Units per logical pixel.
pub const UNITS: i64 = 64;

/// How far around the view rows are needed, in heights of the view: when one of them is not
/// there, the page is asked.
pub const MARGIN: i64 = 2;

/// How far around the view the page is asked for rows, in heights of the view. The distance
/// between the two is how far the user scrolls between one question and the next.
pub const OVERSCAN: i64 = 3;

/// Rows per chunk: a row's place is the sum of the chunks before its own and of the rows before
/// it in its own.
const CHUNK: u32 = 256;

/// Rows of a list, from one to another, both included.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RowRange {
    /// The first row, counted from 0.
    pub first: u32,
    /// The last row, itself one of them. An event may carry any two numbers: whether a list has
    /// such rows is [`crate::control::taken`]'s to say.
    pub last: u32,
}

impl RowRange {
    /// How many rows they are.
    pub fn count(&self) -> u32 {
        self.last.saturating_sub(self.first).saturating_add(1)
    }

    /// Those a list of `total` rows has, if it has any of them: a list may have changed since
    /// they were asked for.
    pub fn within(&self, total: u32) -> Option<RowRange> {
        self.and(RowRange {
            first: 0,
            last: total.checked_sub(1)?,
        })
    }

    /// Whether every row of `other` is one of these.
    pub fn covers(&self, other: RowRange) -> bool {
        self.first <= other.first && other.last <= self.last
    }

    /// The rows in both, if there are any.
    fn and(&self, other: RowRange) -> Option<RowRange> {
        let (first, last) = (self.first.max(other.first), self.last.min(other.last));
        (first <= last).then_some(RowRange { first, last })
    }

    /// Whether every one of these is in `held`, which is in ascending order.
    fn held(&self, held: &[u32]) -> bool {
        let from = held.partition_point(|r| *r < self.first);
        let to = held.partition_point(|r| *r <= self.last);
        // Ascending and each once: as many as the range has rows are all of them.
        (to - from) as u64 == u64::from(self.last - self.first) + 1
    }
}

/// The measured rows of one chunk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Chunk {
    /// The sum of `rows`.
    sum: i64,
    rows: BTreeMap<u32, i64>,
}

/// Where the rows of a list are. See the module documentation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RowHeights {
    total: u32,
    estimate: i64,
    /// By the row's index divided by [`CHUNK`], those with a measured row.
    chunks: BTreeMap<u32, Chunk>,
}

impl RowHeights {
    /// No rows.
    pub fn new() -> Self {
        Self::default()
    }

    /// The list says it has `total` rows, each `estimate` units tall until it is measured. What
    /// was measured of rows it still has is kept.
    pub fn declare(&mut self, total: u32, estimate: i64) {
        self.estimate = estimate.max(1);
        if total < self.total {
            let mut cut = self.chunks.split_off(&(total / CHUNK));
            if let Some(mut last) = cut.remove(&(total / CHUNK)) {
                last.rows.retain(|r, _| *r < total);
                last.sum = last.rows.values().sum();
                if !last.rows.is_empty() {
                    self.chunks.insert(total / CHUNK, last);
                }
            }
        }
        self.total = total;
    }

    /// How many rows the list has.
    pub fn total(&self) -> u32 {
        self.total
    }

    /// Row `row` was drawn `height` units tall. Returns whether it was thought to be another
    /// height.
    pub fn measure(&mut self, row: u32, height: i64) -> bool {
        if row >= self.total {
            return false;
        }
        let height = height.max(0);
        let chunk = self.chunks.entry(row / CHUNK).or_default();
        let before = chunk.rows.insert(row, height);
        chunk.sum += height - before.unwrap_or(0);
        before.unwrap_or(self.estimate) != height
    }

    /// The height of `rows` rows of which `chunk` measured some.
    fn tall(&self, rows: u32, chunk: &Chunk) -> i64 {
        (i64::from(rows) - chunk.rows.len() as i64) * self.estimate + chunk.sum
    }

    /// Where row `row` begins, from the top of the list. Of a row past the last, where the list
    /// ends.
    pub fn before(&self, row: u32) -> i64 {
        let row = row.min(self.total);
        let mut measured = 0;
        let mut sum = 0;
        for chunk in self.chunks.range(..row / CHUNK).map(|(_, c)| c) {
            measured += chunk.rows.len() as i64;
            sum += chunk.sum;
        }
        if let Some(chunk) = self.chunks.get(&(row / CHUNK)) {
            for height in chunk.rows.range(..row).map(|(_, h)| h) {
                measured += 1;
                sum += height;
            }
        }
        (i64::from(row) - measured) * self.estimate + sum
    }

    /// How tall the list is.
    pub fn height(&self) -> i64 {
        self.before(self.total)
    }

    /// The row at `y` units from the top of the list: the first above it, the last below it.
    /// `None` of a list with no rows.
    pub fn at(&self, y: i64) -> Option<u32> {
        let last = self.total.checked_sub(1)?;
        // `row` begins at `top`, and nothing before it reaches `y`.
        let (mut row, mut top) = (0, 0);
        let within = |row: u32, top: i64| {
            let rows = (y - top).max(0) / self.estimate.max(1);
            u32::try_from(rows).map_or(last, |n| row.saturating_add(n).min(last))
        };
        for (at, chunk) in &self.chunks {
            let start = at * CHUNK;
            let begins = top + i64::from(start - row) * self.estimate;
            if y < begins {
                return Some(within(row, top));
            }
            let rows = (self.total - start).min(CHUNK);
            let ends = begins + self.tall(rows, chunk);
            (row, top) = (start, begins);
            if y >= ends {
                (row, top) = (start.saturating_add(rows), ends);
                continue;
            }
            for (r, height) in &chunk.rows {
                let begins = top + i64::from(r - row) * self.estimate;
                if y < begins {
                    return Some(within(row, top));
                }
                if y < begins + height {
                    return Some(*r);
                }
                (row, top) = (r + 1, begins + height);
            }
            return Some(within(row, top));
        }
        Some(within(row, top))
    }
}

/// A place in or after a list that goes along with what is there: a row, or the end of the list.
/// It is where the top of the view is, so that rows that come, go or turn out taller than the
/// estimate above it do not move what the user reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Landmark {
    /// The row, or `None` for the end of the list.
    pub row: Option<u32>,
    /// How far below the top of the row, or below the end of the list, in units.
    pub below: i64,
}

impl RowHeights {
    /// The place `y` units below the top of the list, by what is there. `None` above the list.
    pub fn landmark(&self, y: i64) -> Option<Landmark> {
        if y < 0 {
            return None;
        }
        let end = self.height();
        let row = if y < end { self.at(y) } else { None };
        Some(Landmark {
            row,
            below: y - row.map_or(end, |r| self.before(r)),
        })
    }

    /// Where `mark` is now, in units below the top of the list. A row that got shorter keeps the
    /// place inside it, and of one the list no longer has it is where the list ends.
    pub fn place(&self, mark: Landmark) -> i64 {
        match mark.row {
            None => self.height() + mark.below,
            Some(row) if row < self.total => {
                let (top, end) = (self.before(row), self.before(row + 1));
                top + mark.below.min((end - top - 1).max(0))
            }
            Some(_) => self.height(),
        }
    }

    /// Where `mark` would be if the rows `held` (in ascending order) were all there is, one below
    /// the other: a row that is not held is where the next one held begins.
    pub fn place_among(&self, held: &[u32], mark: Landmark) -> i64 {
        let tall = |row: u32| self.before(row + 1) - self.before(row);
        let before = |row: u32| {
            held.iter()
                .take_while(|r| **r < row)
                .map(|r| tall(*r))
                .sum()
        };
        match mark.row {
            None => before(u32::MAX) + mark.below,
            Some(row) if held.contains(&row) => {
                before(row) + mark.below.min((tall(row) - 1).max(0))
            }
            Some(row) => before(row),
        }
    }

    /// The empty room of a list that holds rows `held` (in ascending order, each once): above
    /// each of them, down from the row held before it, and below the last.
    pub fn rooms(&self, held: &[u32]) -> Vec<i64> {
        let mut ends = 0;
        let mut rooms: Vec<i64> = held
            .iter()
            .map(|&row| {
                let room = self.before(row) - ends;
                ends = self.before(row.saturating_add(1));
                room
            })
            .collect();
        rooms.push(self.height() - ends);
        rooms
    }
}

/// The landmark nearest above `y` among those of `lists`, each with its key and where its top
/// is: of two as near, the later one's, which is the inner one when `lists` is in document
/// order. `None` when `y` is above every list.
pub fn landmark<'a, K>(
    lists: impl IntoIterator<Item = (K, i64, &'a RowHeights)>,
    y: i64,
) -> Option<(K, Landmark)> {
    let marks = lists
        .into_iter()
        .filter_map(|(key, top, rows)| Some((key, rows.landmark(y - top)?)));
    marks.reduce(|a, b| if b.1.below <= a.1.below { b } else { a })
}

/// What shows of a list, through what it scrolls with and everything around that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen {
    /// Where it begins, in units below the top of the list; it may be above it.
    pub top: i64,
    /// Where it ends; it may be below the list.
    pub bottom: i64,
    /// How high the lowest of what it shows through is: how far it moves with a page down.
    pub room: i64,
}

impl Seen {
    /// What shows through every one of `areas`, each given by where it begins and ends below the
    /// top of the list. `None` when nothing does.
    pub fn through(areas: impl IntoIterator<Item = (i64, i64)>) -> Option<Self> {
        let areas = areas.into_iter().map(|(top, bottom)| Self {
            top,
            bottom,
            room: bottom - top,
        });
        let seen = areas.reduce(|a, b| Self {
            top: a.top.max(b.top),
            bottom: a.bottom.min(b.bottom),
            room: a.room.min(b.room),
        })?;
        (seen.top < seen.bottom).then_some(seen)
    }
}

/// What a reader keeps of a list from one frame to the next: where its rows are, and what it
/// asked the page for last.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ListRows {
    /// Where the rows are.
    pub heights: RowHeights,
    /// The rows the page was asked for and that the list has not held since.
    asked: Option<RowRange>,
}

impl ListRows {
    /// No rows, and nothing asked.
    pub fn new() -> Self {
        Self::default()
    }

    /// The list says it has `total` rows, each `estimate` units tall until it is measured. A list
    /// of another length is another list: what was asked of the one before is forgotten.
    pub fn declare(&mut self, total: u32, estimate: i64) {
        if total != self.heights.total() {
            self.asked = None;
        }
        self.heights.declare(total, estimate);
    }

    /// The rows to ask the page for, of a list that holds rows `held` (in ascending order, each
    /// once), when `seen` of it is in view. At most `max` rows, those nearest the middle of it.
    ///
    /// `None` when every row the view needs is held, or was asked for already; what was asked for
    /// is no longer waited for once the list holds it. The reader says with
    /// [`ListRows::asked`] that it did ask.
    pub fn wanted(&mut self, held: &[u32], seen: Seen, max: usize) -> Option<RowRange> {
        if self.asked.is_some_and(|a| a.held(held)) {
            self.asked = None;
        }
        let Seen { top, bottom, room } = seen;
        let around = |heights: i64| self.around(top, bottom, heights * room);
        let near = self.nearest((top + bottom) / 2, max)?;
        let need = around(MARGIN)?.and(near)?;
        if need.held(held) || self.asked.is_some_and(|a| a.covers(need)) {
            return None;
        }
        around(OVERSCAN)?.and(near)
    }

    /// The page was asked for `rows`.
    pub fn asked(&mut self, rows: RowRange) {
        self.asked = Some(rows);
    }

    /// The page was started again: it knows of nothing it was asked for.
    pub fn restarted(&mut self) {
        self.asked = None;
    }

    /// The rows any of which is within `more` units of `top..bottom`.
    fn around(&self, top: i64, bottom: i64, more: i64) -> Option<RowRange> {
        let (from, to) = (top.saturating_sub(more), bottom.saturating_add(more));
        if to <= 0 || from >= self.heights.height() {
            return None;
        }
        Some(RowRange {
            first: self.heights.at(from)?,
            last: self.heights.at(to - 1)?,
        })
    }

    /// The `max` rows around the one at `middle`.
    fn nearest(&self, middle: i64, max: usize) -> Option<RowRange> {
        let max = u32::try_from(max).unwrap_or(u32::MAX);
        let row = self.heights.at(middle)?;
        let first = row.saturating_sub(max.checked_sub(1)? / 2);
        Some(RowRange {
            first,
            last: first.saturating_add(max - 1),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PX: i64 = UNITS;

    fn rows(first: u32, last: u32) -> RowRange {
        RowRange { first, last }
    }

    fn held(range: RowRange) -> Vec<u32> {
        (range.first..=range.last).collect()
    }

    /// Where each row begins and which row is at each place, against adding the heights up.
    fn check(heights: &RowHeights, tall: &[i64]) {
        let mut top = 0;
        for (row, h) in (0u32..).zip(tall) {
            assert_eq!(heights.before(row), top, "row {row}");
            if *h > 0 {
                for y in [top, top + h / 2, top + h - 1] {
                    assert_eq!(heights.at(y), Some(row), "at {y}");
                }
            }
            top += h;
        }
        assert_eq!(heights.height(), top);
        assert_eq!(heights.before(u32::MAX), top);
        assert_eq!(heights.at(-1), Some(0));
        assert_eq!(heights.at(i64::MAX / 2), Some(tall.len() as u32 - 1));
    }

    #[test]
    fn every_row_has_a_place_measured_or_not() {
        let mut h = RowHeights::new();
        assert_eq!((h.at(0), h.height()), (None, 0));
        h.declare(1000, 20 * PX);
        let mut tall = vec![20 * PX; 1000];
        check(&h, &tall);
        // Rows at the edges of chunks, in the middle of one, the first and the last; one twice.
        for (row, height) in [
            (0, 31),
            (255, 7 * PX),
            (256, 90 * PX),
            (300, 1),
            (301, 400 * PX),
            (300, 65 * PX),
            (512, 3 * PX),
            (999, 77 * PX),
        ] {
            assert!(h.measure(row, height));
            assert!(!h.measure(row, height));
            tall[row as usize] = height;
            check(&h, &tall);
        }
        // A row past the last is not one.
        assert!(!h.measure(1000, 5));
        check(&h, &tall);

        // Another estimate moves the rows that were not measured, and those alone.
        h.declare(1000, 10 * PX);
        for t in tall.iter_mut().filter(|t| **t == 20 * PX) {
            *t = 10 * PX;
        }
        check(&h, &tall);
        // Fewer rows, then more: the ones that went are forgotten.
        h.declare(301, 10 * PX);
        tall.truncate(301);
        check(&h, &tall);
        h.declare(600, 10 * PX);
        tall.resize(600, 10 * PX);
        check(&h, &tall);
    }

    #[test]
    fn nothing_is_kept_for_the_rows_that_are_only_declared() {
        let mut h = RowHeights::new();
        h.declare(u32::MAX, 32 * PX);
        assert_eq!(h.height(), i64::from(u32::MAX) * 32 * PX);
        h.measure(4_000_000_000, 33 * PX);
        assert_eq!(h.before(4_000_000_001), 4_000_000_001 * 32 * PX + PX);
        assert_eq!(h.at(4_000_000_001 * 32 * PX + PX), Some(4_000_000_001));
        assert_eq!(h.chunks.len(), 1);
    }

    /// A list of 1000 rows of 20 pixels, in a view of 100 pixels: 5 rows show, 25 are needed and
    /// 35 asked for.
    fn list() -> ListRows {
        let mut l = ListRows::new();
        l.declare(1000, 20 * PX);
        l
    }

    fn seen(top: i64, bottom: i64) -> Seen {
        let room = bottom - top;
        Seen { top, bottom, room }
    }

    fn wanted(l: &mut ListRows, held: &[u32], top: i64) -> Option<RowRange> {
        l.wanted(held, seen(top * PX, (top + 100) * PX), 1000)
    }

    #[test]
    fn rows_are_asked_for_once_when_one_the_view_needs_is_not_held() {
        let mut l = list();
        // At the top, 15 rows are needed and 20 asked for.
        assert_eq!(wanted(&mut l, &[], 0), Some(rows(0, 19)));
        // Until the reader says it asked, it did not.
        assert_eq!(wanted(&mut l, &[], 0), Some(rows(0, 19)));
        l.asked(rows(0, 19));
        assert_eq!(wanted(&mut l, &[], 0), None);
        let first = held(rows(0, 19));
        assert_eq!(wanted(&mut l, &first, 0), None);
        // The rows needed are held until the view moved by as much as the overscan is past the
        // margin.
        assert_eq!(wanted(&mut l, &first, 100), None);
        assert_eq!(wanted(&mut l, &first, 101), Some(rows(0, 25)));
        // A row missing in the middle is a row missing.
        let holes: Vec<u32> = first.iter().copied().filter(|r| *r != 7).collect();
        assert_eq!(wanted(&mut l, &holes, 0), Some(rows(0, 19)));
    }

    #[test]
    fn a_newer_range_is_asked_for_while_the_answer_to_another_is_on_its_way() {
        let mut l = list();
        l.asked(rows(0, 19));
        // Far away: another question, not held back.
        assert_eq!(wanted(&mut l, &[], 10_000), Some(rows(485, 519)));
        l.asked(rows(485, 519));
        assert_eq!(wanted(&mut l, &[], 10_000), None);
        // The answer to the first one comes: it is not what the view needs, which was asked for.
        let first = held(rows(0, 19));
        assert_eq!(wanted(&mut l, &first, 10_000), None);
        // The user is back before the second one comes: what the view needs is there.
        assert_eq!(wanted(&mut l, &first, 0), None);
        // Then it comes, in place of the first.
        let second = held(rows(485, 519));
        assert_eq!(wanted(&mut l, &second, 0), Some(rows(0, 19)));
        // It was held: asked for again when it is needed again and gone.
        assert_eq!(wanted(&mut l, &first, 10_000), Some(rows(485, 519)));
    }

    #[test]
    fn a_page_that_answers_with_less_is_not_asked_again_and_again() {
        let mut l = list();
        l.asked(rows(0, 19));
        let some = held(rows(0, 4));
        assert_eq!(wanted(&mut l, &some, 0), None);
        // A list of another length was asked for nothing yet, nor was a page started again.
        l.declare(999, 20 * PX);
        assert_eq!(wanted(&mut l, &some, 0), Some(rows(0, 19)));
        l.asked(rows(0, 19));
        l.restarted();
        assert_eq!(wanted(&mut l, &some, 0), Some(rows(0, 19)));
    }

    #[test]
    fn a_question_is_within_the_list_and_the_limit() {
        let mut l = list();
        assert_eq!(wanted(&mut l, &[], 19_900), Some(rows(980, 999)));
        // The list is below the view: its first rows are needed once the view is near.
        assert_eq!(wanted(&mut l, &[], -301), None);
        assert_eq!(wanted(&mut l, &[], -300), None);
        assert_eq!(wanted(&mut l, &[], -299), Some(rows(0, 5)));
        // And above it.
        assert_eq!(wanted(&mut l, &[], 20_200), None);
        assert_eq!(wanted(&mut l, &[], 20_199), Some(rows(994, 999)));
        // At most so many rows, those around the middle of the view; the ones needed are cut
        // alike, so the answer is what was needed.
        let few = |l: &mut ListRows, held: &[u32], max| {
            l.wanted(held, seen(10_000 * PX, 10_100 * PX), max)
        };
        assert_eq!(few(&mut l, &[], 9), Some(rows(498, 506)));
        assert_eq!(few(&mut l, &held(rows(498, 506)), 9), None);
        assert_eq!(few(&mut l, &[], 0), None);
        // Nothing of a list with no rows, or in a view with no height.
        assert_eq!(l.wanted(&[], seen(50 * PX, 51 * PX), 9), Some(rows(2, 2)));
        l.declare(0, 20 * PX);
        assert_eq!(wanted(&mut l, &[], 0), None);
    }

    #[test]
    fn a_landmark_goes_along_with_its_row() {
        let mut h = RowHeights::new();
        h.declare(10, 20 * PX);
        h.measure(2, 50 * PX);
        // Rows 0 and 1 take 40, row 2 from 40 to 90, and the list ends at 230.
        let mark = |row, below| {
            let row = Some(row);
            let below = below * PX;
            Some(Landmark { row, below })
        };
        assert_eq!(h.landmark(-1), None);
        assert_eq!(h.landmark(0), mark(0, 0));
        assert_eq!(h.landmark(70 * PX), mark(2, 30));
        assert_eq!(h.landmark(90 * PX), mark(3, 0));
        let after = Landmark {
            row: None,
            below: 5 * PX,
        };
        assert_eq!(h.landmark(235 * PX), Some(after));
        for y in [0, 1, 39, 40, 89, 90, 229, 230, 1000] {
            assert_eq!(h.place(h.landmark(y * PX).unwrap()), y * PX);
        }
        // What is above it turns out taller; the row itself shorter; the list too.
        let at = h.landmark(70 * PX).unwrap();
        h.measure(0, 120 * PX);
        assert_eq!(h.place(at), 170 * PX);
        assert_eq!(h.place(after), 335 * PX);
        h.measure(2, 10 * PX);
        assert_eq!(h.place(at), 150 * PX - 1);
        h.declare(2, 20 * PX);
        assert_eq!(h.place(at), h.height());
        assert_eq!(h.place(after), h.height() + 5 * PX);
    }

    #[test]
    fn the_nearest_landmark_is_the_one_kept() {
        let of = |total| {
            let mut h = RowHeights::new();
            h.declare(total, 20 * PX);
            h
        };
        // An outer list from 100 to 500, and an inner one from 110 to 150 in its first row.
        let (outer, inner) = (of(20), of(2));
        let lists = || [("outer", 100 * PX, &outer), ("inner", 110 * PX, &inner)];
        let at = |y: i64| landmark(lists(), y * PX).map(|(k, m)| (k, m.row, m.below / PX));
        assert_eq!(at(99), None);
        assert_eq!(at(105), Some(("outer", Some(0), 5)));
        assert_eq!(at(135), Some(("inner", Some(1), 5)));
        assert_eq!(at(150), Some(("inner", None, 0)));
        // Past the inner list's end, the outer row that begins last is nearer.
        assert_eq!(at(165), Some(("outer", Some(3), 5)));
        assert_eq!(at(600), Some(("outer", None, 100)));
        // Of two as near, the inner one.
        let lists = [("outer", 0, &outer), ("inner", 0, &inner)];
        assert_eq!(landmark(lists, 5 * PX).map(|(k, _)| k), Some("inner"));
    }

    #[test]
    fn the_room_around_the_rows_held_is_what_the_others_take() {
        let mut h = RowHeights::new();
        h.declare(10, 20 * PX);
        h.measure(3, 50 * PX);
        let rooms = |held: &[u32]| -> Vec<i64> { h.rooms(held).iter().map(|r| r / PX).collect() };
        assert_eq!(rooms(&[]), [230]);
        assert_eq!(rooms(&[0, 1, 2]), [0, 0, 0, 170]);
        assert_eq!(rooms(&[2, 3, 6]), [40, 0, 40, 60]);
        assert_eq!(rooms(&[9]), [210, 0]);
        assert_eq!(RowHeights::new().rooms(&[]), [0]);
    }

    #[test]
    fn what_shows_of_a_list_shows_through_everything_around_it() {
        let through = |areas: &[(i64, i64)]| Seen::through(areas.iter().copied());
        // A container from 0 to 400 below the top of the list, in a window from -100 to 500.
        let whole = through(&[(0, 400), (-100, 500)]).unwrap();
        assert_eq!((whole.top, whole.bottom, whole.room), (0, 400, 400));
        // The window ends within it, and is not as high as it is.
        let part = through(&[(0, 4000), (100, 700)]).unwrap();
        assert_eq!((part.top, part.bottom, part.room), (100, 700, 600));
        // The container is below the window, or just reaches it.
        assert_eq!(through(&[(0, 400), (-600, 0)]), None);
        assert_eq!(through(&[]), None);

        // Only the rows that show are asked for, and those around them.
        let mut l = list();
        let part = through(&[(0, 100_000 * PX), (0, 100 * PX)]).unwrap();
        assert_eq!(l.wanted(&[], part, 1000), Some(rows(0, 19)));
    }

    #[test]
    fn a_landmark_stays_when_only_the_rows_held_are_left() {
        let mut h = RowHeights::new();
        h.declare(100, 20 * PX);
        h.measure(41, 50 * PX);
        let held = [40, 41, 42, 60];
        let at = |row, below| {
            let below = below * PX;
            h.place_among(&held, Landmark { row, below }) / PX
        };
        assert_eq!(at(Some(40), 5), 5);
        assert_eq!(at(Some(41), 30), 50);
        assert_eq!(at(Some(42), 0), 70);
        // One that is not held, one before them all, one after, and the end.
        assert_eq!(at(Some(50), 7), 90);
        assert_eq!(at(Some(3), 7), 0);
        assert_eq!(at(Some(99), 7), 110);
        assert_eq!(at(None, 7), 117);
    }
}
