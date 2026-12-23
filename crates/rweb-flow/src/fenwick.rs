//! The variable-height virtualizer: block heights in a Fenwick (binary indexed) tree, and the
//! scroll position as an anchor block plus an offset into it.
//!
//! # Heights
//!
//! [`HeightTree`] keeps one height per block, in [`Lu`] (integer sixty-fourths of a pixel, so
//! sums are exact). It is built from estimates in O(N), updated one block at a time in
//! O(log N) when a block gets its exact height, answers [`HeightTree::prefix_sum`] (the top of a
//! block) in O(log N) and [`HeightTree::find_block_at_offset`] (the block under a pixel) in
//! O(log N) by binary descent over the tree (one pass from the highest power of two down, not a
//! binary search over prefix sums, which would be O(log² N)).
//!
//! Document edits replace a range of blocks with another ([`HeightTree::splice`]). When the
//! range keeps its length (blocks changed in place, the common case of a page update), each
//! changed height is a point update: O(k log N) for k blocks. When the length changes, the
//! heights vector is spliced and the tree rebuilt: O(N), about a tenth of a millisecond for
//! 100,000 blocks, paid once per edit rather than per frame.
//!
//! # Scroll anchoring
//!
//! [`Virtualizer`] holds the scroll position as a [`ScrollAnchor`]: the block at the top of the
//! viewport and how far into it the viewport starts. That is the scroll state's only
//! representation; the pixel offset ([`Virtualizer::scroll_offset`]) is derived from it. So when
//! a block above the anchor changes height (an estimate replaced by its exact height, an image
//! that learned its size) the anchor does not change, and neither does what the reader sees: the
//! pixel offset moves by the difference instead. When the anchor block itself shrinks below the
//! anchor offset, the anchor is renormalized from the pixel offset. After any change the
//! position is clamped to the scrollable range.

use core::ops::Range;

use crate::units::Lu;

/// Block heights in a Fenwick tree. See the module documentation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeightTree {
    /// The height of each block.
    heights: Vec<i64>,
    /// The tree, 1-based: `tree[i]` is the sum of the `i & -i` heights ending at block `i - 1`.
    tree: Vec<i64>,
    /// The sum of every height.
    total: i64,
}

impl HeightTree {
    /// An empty tree.
    pub fn new() -> Self {
        Self::default()
    }

    /// A tree over `heights`, built in O(N). Negative heights are taken as zero.
    pub fn from_heights(heights: impl IntoIterator<Item = Lu>) -> Self {
        let heights: Vec<i64> = heights.into_iter().map(|h| h.0.max(0)).collect();
        let mut t = Self {
            heights,
            tree: Vec::new(),
            total: 0,
        };
        t.rebuild();
        t
    }

    fn rebuild(&mut self) {
        let n = self.heights.len();
        self.tree.clear();
        self.tree.reserve(n + 1);
        self.tree.push(0);
        self.tree.extend_from_slice(&self.heights);
        for i in 1..=n {
            let parent = i + i.isolate_lowest_one();
            if parent <= n {
                self.tree[parent] += self.tree[i];
            }
        }
        self.total = self.heights.iter().sum();
    }

    /// The number of blocks.
    pub fn len(&self) -> usize {
        self.heights.len()
    }

    /// Whether there are no blocks.
    pub fn is_empty(&self) -> bool {
        self.heights.is_empty()
    }

    /// The height of `block`.
    ///
    /// # Panics
    /// If `block` is out of range.
    pub fn height(&self, block: usize) -> Lu {
        Lu(self.heights[block])
    }

    /// The sum of every height.
    pub fn total(&self) -> Lu {
        Lu(self.total)
    }

    /// Sets the height of `block` (negative is taken as zero): O(log N).
    ///
    /// # Panics
    /// If `block` is out of range.
    pub fn set(&mut self, block: usize, height: Lu) {
        let h = height.0.max(0);
        let delta = h - self.heights[block];
        if delta == 0 {
            return;
        }
        self.heights[block] = h;
        self.total += delta;
        let n = self.heights.len();
        let mut i = block + 1;
        while i <= n {
            self.tree[i] += delta;
            i += i.isolate_lowest_one();
        }
    }

    /// The sum of the heights of blocks `0..block` (the top of `block`): O(log N). `block` may
    /// be `len()` (the total).
    ///
    /// # Panics
    /// If `block > len()`.
    pub fn prefix_sum(&self, block: usize) -> Lu {
        assert!(block <= self.heights.len(), "block {block} out of range");
        let mut sum = 0;
        let mut i = block;
        while i > 0 {
            sum += self.tree[i];
            i -= i.isolate_lowest_one();
        }
        Lu(sum)
    }

    /// The block under offset `y` and the offset into it: the first block whose bottom is below
    /// `y` (zero-height blocks are never returned unless they are last). An offset past the end
    /// gives the last block, with an offset past its height; a negative offset gives block 0
    /// with a negative offset. `None` when there are no blocks. O(log N) by binary descent.
    pub fn find_block_at_offset(&self, y: Lu) -> Option<(usize, Lu)> {
        let n = self.heights.len();
        if n == 0 {
            return None;
        }
        if y.0 < 0 {
            return Some((0, y));
        }
        let mut pos = 0usize;
        let mut rem = y.0;
        let mut step = 1usize << (usize::BITS - 1 - n.leading_zeros());
        while step > 0 {
            let next = pos + step;
            if next <= n && self.tree[next] <= rem {
                pos = next;
                rem -= self.tree[next];
            }
            step >>= 1;
        }
        // `pos` blocks end at or before `y`.
        if pos >= n {
            let last = n - 1;
            Some((last, Lu(y.0 - (self.total - self.heights[last]))))
        } else {
            Some((pos, Lu(rem)))
        }
    }

    /// Adds a block of height `h` after the last: O(log N).
    fn push(&mut self, h: i64) {
        if self.tree.is_empty() {
            self.tree.push(0);
        }
        self.heights.push(h);
        self.total += h;
        // The node of the new block sums it and the nodes just below it that it takes in.
        let i = self.heights.len();
        let first = i - i.isolate_lowest_one();
        let (mut sum, mut j) = (h, i - 1);
        while j > first {
            sum += self.tree[j];
            j -= j.isolate_lowest_one();
        }
        self.tree.push(sum);
    }

    /// Replaces the blocks in `range` with blocks of `heights`. When the count is unchanged
    /// each height is a point update, and new blocks after the last are added one by one
    /// (O(k log N) both); otherwise the heights are spliced and the tree rebuilt (O(N)).
    ///
    /// # Panics
    /// If `range` is out of bounds.
    pub fn splice(&mut self, range: Range<usize>, heights: impl IntoIterator<Item = Lu>) {
        let new: Vec<i64> = heights.into_iter().map(|h| h.0.max(0)).collect();
        assert!(
            range.start <= range.end && range.end <= self.heights.len(),
            "splice range {range:?} out of bounds"
        );
        if new.len() == range.len() {
            for (i, h) in range.zip(new) {
                self.set(i, Lu(h));
            }
        } else if range.start == self.heights.len() {
            for h in new {
                self.push(h);
            }
        } else {
            self.heights.splice(range, new);
            self.rebuild();
        }
    }

    /// Every height, in block order.
    pub fn heights(&self) -> impl ExactSizeIterator<Item = Lu> + '_ {
        self.heights.iter().map(|h| Lu(*h))
    }

    /// Bytes this tree holds on the heap.
    pub fn heap_bytes(&self) -> usize {
        (self.heights.capacity() + self.tree.capacity()) * core::mem::size_of::<i64>()
    }
}

/// The scroll position: the block at the top of the viewport and how far into it the viewport
/// starts. See the module documentation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ScrollAnchor {
    /// The block at the top of the viewport.
    pub block: usize,
    /// How far below the block's top the viewport starts (never negative).
    pub offset: Lu,
}

/// Where a scrolled-to range ends up in the viewport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollAlign {
    /// At the top.
    Top,
    /// In the middle.
    Center,
    /// Moved as little as possible to be fully visible (top-aligned if taller than the
    /// viewport).
    Nearest,
}

/// Heights plus the scroll position. See the module documentation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Virtualizer {
    tree: HeightTree,
    anchor: ScrollAnchor,
    viewport: Lu,
}

impl Virtualizer {
    /// A virtualizer over `heights`, scrolled to the top, with a zero-height viewport.
    pub fn new(heights: impl IntoIterator<Item = Lu>) -> Self {
        let mut v = Self {
            tree: HeightTree::from_heights(heights),
            anchor: ScrollAnchor::default(),
            viewport: Lu::ZERO,
        };
        v.scroll_to(Lu::ZERO);
        v
    }

    /// The heights.
    pub fn tree(&self) -> &HeightTree {
        &self.tree
    }

    /// The number of blocks.
    pub fn len(&self) -> usize {
        self.tree.len()
    }

    /// Whether there are no blocks.
    pub fn is_empty(&self) -> bool {
        self.tree.is_empty()
    }

    /// The scroll position.
    pub fn anchor(&self) -> ScrollAnchor {
        self.anchor
    }

    /// The viewport's height.
    pub fn viewport_height(&self) -> Lu {
        self.viewport
    }

    /// The height of the whole content.
    pub fn content_height(&self) -> Lu {
        self.tree.total()
    }

    /// The top of `block` in content coordinates.
    pub fn block_top(&self, block: usize) -> Lu {
        self.tree.prefix_sum(block)
    }

    /// The pixel offset of the viewport's top, derived from the anchor.
    pub fn scroll_offset(&self) -> Lu {
        if self.tree.is_empty() {
            return Lu::ZERO;
        }
        self.tree.prefix_sum(self.anchor.block) + self.anchor.offset
    }

    /// The largest scroll offset: content height minus viewport height, at least zero.
    pub fn max_scroll(&self) -> Lu {
        (self.tree.total() - self.viewport).max(Lu::ZERO)
    }

    /// Scrolls so the viewport's top is at `y` (clamped to the scrollable range).
    pub fn scroll_to(&mut self, y: Lu) {
        let y = y.clamp(Lu::ZERO, self.max_scroll());
        self.anchor = match self.tree.find_block_at_offset(y) {
            Some((block, offset)) => ScrollAnchor { block, offset },
            None => ScrollAnchor::default(),
        };
    }

    /// Scrolls by `dy` (positive moves the content up).
    pub fn scroll_by(&mut self, dy: Lu) {
        self.scroll_to(self.scroll_offset() + dy);
    }

    /// Sets the viewport's height and clamps the position.
    pub fn set_viewport_height(&mut self, height: Lu) {
        self.viewport = height.max(Lu::ZERO);
        self.clamp();
    }

    /// Sets the scroll position to `anchor` (normalized and clamped).
    pub fn set_anchor(&mut self, anchor: ScrollAnchor) {
        if self.tree.is_empty() {
            self.anchor = ScrollAnchor::default();
            return;
        }
        let block = anchor.block.min(self.tree.len() - 1);
        self.scroll_to(self.tree.prefix_sum(block) + anchor.offset.max(Lu::ZERO));
    }

    /// Sets the height of `block`, keeping the anchor (see the module documentation). Returns
    /// how far the pixel offset moved.
    pub fn set_height(&mut self, block: usize, height: Lu) -> Lu {
        let before = self.scroll_offset();
        self.tree.set(block, height);
        if block == self.anchor.block && self.anchor.offset >= self.tree.height(block) {
            // The reader's block shrank under the anchor: keep the pixel offset instead.
            let y = before;
            self.scroll_to(y);
        }
        self.clamp();
        self.scroll_offset() - before
    }

    /// Replaces the blocks in `range` with blocks of `heights` (see [`HeightTree::splice`]).
    /// An anchor after the range follows its block; an anchor inside it moves to the start of
    /// the replacement, keeping its offset where the first new block is tall enough. A view
    /// scrolled to the very top stays at the top (as CSS scroll anchoring does), so content
    /// inserted above the first block is shown rather than skipped.
    pub fn splice(&mut self, range: Range<usize>, heights: impl IntoIterator<Item = Lu>) {
        let heights: Vec<Lu> = heights.into_iter().collect();
        let added = heights.len();
        let removed = range.len();
        let at_top = self.scroll_offset() == Lu::ZERO;
        let anchor = self.anchor;
        let start = range.start;
        self.tree.splice(range.clone(), heights);
        if self.tree.is_empty() {
            self.anchor = ScrollAnchor::default();
            return;
        }
        if at_top {
            self.scroll_to(Lu::ZERO);
            return;
        }
        let follows = if removed == 0 {
            anchor.block >= start
        } else {
            anchor.block >= range.end
        };
        let new_anchor = if follows {
            ScrollAnchor {
                block: anchor.block - removed + added,
                offset: anchor.offset,
            }
        } else if anchor.block >= start {
            ScrollAnchor {
                block: start,
                offset: anchor.offset,
            }
        } else {
            anchor
        };
        self.set_anchor(new_anchor);
    }

    /// Scrolls so that `height` starting `y` below the top of `block` is in view.
    pub fn scroll_into_view(&mut self, block: usize, y: Lu, height: Lu, align: ScrollAlign) {
        if self.tree.is_empty() {
            return;
        }
        let top = self.block_top(block.min(self.tree.len() - 1)) + y;
        let target = match align {
            ScrollAlign::Top => top,
            ScrollAlign::Center => top - (self.viewport - height) / 2,
            ScrollAlign::Nearest => {
                let current = self.scroll_offset();
                if top < current || height > self.viewport {
                    top
                } else if top + height > current + self.viewport {
                    top + height - self.viewport
                } else {
                    current
                }
            }
        };
        self.scroll_to(target);
    }

    /// The blocks that intersect the viewport grown by `overscan` above and below.
    pub fn visible_blocks(&self, overscan: Lu) -> Range<usize> {
        let n = self.tree.len();
        if n == 0 {
            return 0..0;
        }
        let top = self.scroll_offset();
        let start = self
            .tree
            .find_block_at_offset((top - overscan).max(Lu::ZERO))
            .map_or(0, |(b, _)| b);
        let bottom = top + self.viewport + overscan;
        let end = if bottom >= self.tree.total() {
            n
        } else {
            self.tree
                .find_block_at_offset(bottom)
                .map_or(n, |(b, _)| b + 1)
        };
        start..end.max(start)
    }

    fn clamp(&mut self) {
        if self.scroll_offset() > self.max_scroll() {
            let max = self.max_scroll();
            self.scroll_to(max);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lu(v: &[i64]) -> Vec<Lu> {
        v.iter().map(|x| Lu(*x)).collect()
    }

    #[test]
    fn prefix_sums_and_descent() {
        let t = HeightTree::from_heights(lu(&[10, 0, 5, 20, 0, 0, 7]));
        assert_eq!(t.total(), Lu(42));
        assert_eq!(t.prefix_sum(0), Lu(0));
        assert_eq!(t.prefix_sum(3), Lu(15));
        assert_eq!(t.prefix_sum(7), Lu(42));
        assert_eq!(t.find_block_at_offset(Lu(0)), Some((0, Lu(0))));
        assert_eq!(t.find_block_at_offset(Lu(9)), Some((0, Lu(9))));
        // Zero-height block 1 is skipped.
        assert_eq!(t.find_block_at_offset(Lu(10)), Some((2, Lu(0))));
        assert_eq!(t.find_block_at_offset(Lu(35)), Some((6, Lu(0))));
        assert_eq!(t.find_block_at_offset(Lu(50)), Some((6, Lu(15))));
        assert_eq!(t.find_block_at_offset(Lu(-3)), Some((0, Lu(-3))));
        assert_eq!(HeightTree::new().find_block_at_offset(Lu(0)), None);
    }

    #[test]
    fn blocks_added_at_the_end_make_the_tree_they_would_have_made_at_once() {
        let heights = lu(&[10, 0, 5, 20, 0, 0, 7, 3, 9, 1, 1, 40, 2, 6, 0, 8, 11]);
        for first in 0..=heights.len() {
            let mut t = HeightTree::from_heights(heights[..first].iter().copied());
            for part in heights[first..].chunks(3) {
                let end = t.len();
                t.splice(end..end, part.iter().copied());
            }
            let whole = HeightTree::from_heights(heights.iter().copied());
            assert_eq!((t.tree, t.total), (whole.tree, whole.total), "{first}");
        }
        let mut t = HeightTree::new();
        t.splice(0..0, lu(&[4, 5]));
        assert_eq!((t.total(), t.prefix_sum(1)), (Lu(9), Lu(4)));
    }

    #[test]
    fn an_exact_height_above_the_anchor_does_not_move_the_content() {
        let mut v = Virtualizer::new(lu(&[100; 50]));
        v.set_viewport_height(Lu(300));
        v.scroll_to(Lu(1050));
        assert_eq!(
            v.anchor(),
            ScrollAnchor {
                block: 10,
                offset: Lu(50)
            }
        );
        let moved = v.set_height(3, Lu(260));
        assert_eq!(moved, Lu(160));
        assert_eq!(
            v.anchor(),
            ScrollAnchor {
                block: 10,
                offset: Lu(50)
            }
        );
        assert_eq!(v.scroll_offset(), Lu(1210));
    }

    #[test]
    fn the_anchor_block_shrinking_under_the_offset_keeps_the_pixel_offset() {
        let mut v = Virtualizer::new(lu(&[100; 10]));
        v.set_viewport_height(Lu(100));
        v.scroll_to(Lu(290));
        v.set_height(2, Lu(50));
        assert_eq!(v.scroll_offset(), Lu(290));
        assert_eq!(
            v.anchor(),
            ScrollAnchor {
                block: 3,
                offset: Lu(40)
            }
        );
    }

    #[test]
    fn splices_move_the_anchor_with_its_block() {
        let mut v = Virtualizer::new(lu(&[100; 10]));
        v.set_viewport_height(Lu(100));
        v.scroll_to(Lu(520));
        v.splice(1..3, lu(&[10, 10, 10]));
        assert_eq!(
            v.anchor(),
            ScrollAnchor {
                block: 6,
                offset: Lu(20)
            }
        );
        v.splice(6..7, lu(&[]));
        assert_eq!(v.anchor().block, 6);
        assert_eq!(v.anchor().offset, Lu(20));
    }

    #[test]
    fn the_position_stays_in_range() {
        let mut v = Virtualizer::new(lu(&[100; 3]));
        v.set_viewport_height(Lu(150));
        v.scroll_to(Lu(10_000));
        assert_eq!(v.scroll_offset(), Lu(150));
        v.set_height(2, Lu(10));
        assert_eq!(v.scroll_offset(), Lu(60));
        v.scroll_by(Lu(-1000));
        assert_eq!(v.scroll_offset(), Lu(0));
        assert_eq!(v.visible_blocks(Lu(0)), 0..2);
    }
}
