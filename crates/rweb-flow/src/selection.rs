//! Selection and copy.
//!
//! A position is a [`DocPos`]: a block and a byte offset into its flattened text
//! ([`crate::flat`]), always on a grapheme cluster boundary (positions are snapped when made).
//! A selection is a [`SelectionRange`] of an anchor (where it started) and a focus (where it
//! is extended to); which one comes first is computed, never stored. [`Selection`] is the
//! selection's one state value: nothing selected, or a range with the granularity it was made
//! at and the unit it started from (so a word or paragraph selection extended by dragging
//! keeps the whole first unit).
//!
//! Copy walks the document model, not the screen: [`copy_text`] and [`copy_markdown`] take the
//! blocks between the ends of the range whether or not they were ever laid out. Plain text
//! separates blocks with a blank line, segments with a newline and table cells with a tab;
//! Markdown is the SDK's renderer applied to the selected part of each block
//! ([`crate::flat::clip_block`]).
//!
//! Drag-to-autoscroll is [`autoscroll_delta`]: a pure function of where the pointer is and how
//! many ticks passed, which the caller supplies (the GPUI element counts frames); the core has
//! no timers.

use core::cmp::Ordering;

use rweb::doc::{DocBlock, Document};

use crate::flat::{DocIndex, SegmentKind, clip_block, plain_text_of};
use crate::units::Lu;

/// A position in a document: a block and a byte offset into its text, on a grapheme boundary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DocPos {
    /// The block.
    pub block: usize,
    /// The byte offset into the block's flattened text.
    pub offset: u32,
}

impl DocPos {
    /// A position.
    pub const fn new(block: usize, offset: u32) -> Self {
        Self { block, offset }
    }
}

/// A selected range: where it started and where it was extended to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SelectionRange {
    /// Where the selection started.
    pub anchor: DocPos,
    /// Where it was extended to.
    pub focus: DocPos,
}

impl SelectionRange {
    /// A range.
    pub const fn new(anchor: DocPos, focus: DocPos) -> Self {
        Self { anchor, focus }
    }

    /// The earlier end.
    pub fn start(&self) -> DocPos {
        self.anchor.min(self.focus)
    }

    /// The later end.
    pub fn end(&self) -> DocPos {
        self.anchor.max(self.focus)
    }

    /// Whether it selects nothing.
    pub fn is_collapsed(&self) -> bool {
        self.anchor == self.focus
    }

    /// Whether the focus is before the anchor.
    pub fn is_backward(&self) -> bool {
        self.focus < self.anchor
    }

    /// The bytes of `block` this range covers, given the block's text length.
    pub fn block_range(&self, block: usize, len: u32) -> Option<core::ops::Range<u32>> {
        let (s, e) = (self.start(), self.end());
        if block < s.block || block > e.block {
            return None;
        }
        let a = if block == s.block { s.offset } else { 0 };
        let b = if block == e.block { e.offset } else { len };
        Some(a.min(len)..b.min(len).max(a.min(len)))
    }
}

/// What a click selects.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Granularity {
    /// Characters (grapheme clusters): a single click.
    Character,
    /// Words: a double click.
    Word,
    /// Paragraphs (a block's leaf text: a paragraph, a list item, a table cell): a triple
    /// click.
    Paragraph,
}

impl Granularity {
    /// The granularity of a click with `count` clicks (1, 2, 3 and more).
    pub fn from_clicks(count: usize) -> Self {
        match count {
            0 | 1 => Self::Character,
            2 => Self::Word,
            _ => Self::Paragraph,
        }
    }
}

/// The selection's state. See the module documentation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Selection {
    /// Nothing selected.
    #[default]
    None,
    /// A range.
    Active {
        /// The range.
        range: SelectionRange,
        /// What it was made at.
        granularity: Granularity,
        /// The unit it started from (a collapsed range at character granularity).
        unit: SelectionRange,
    },
}

impl Selection {
    /// The selected range, if any.
    pub fn range(&self) -> Option<SelectionRange> {
        match self {
            Self::None => None,
            Self::Active { range, .. } => Some(*range),
        }
    }

    /// The selected range when it is not empty.
    pub fn non_empty(&self) -> Option<SelectionRange> {
        self.range().filter(|r| !r.is_collapsed())
    }

    /// Starts a selection at `pos` (snapped) at `granularity`.
    pub fn begin(&mut self, index: &DocIndex, pos: DocPos, granularity: Granularity) {
        let unit = unit_at(index, pos, granularity);
        *self = Self::Active {
            range: unit,
            granularity,
            unit,
        };
    }

    /// Moves the focus to `pos` (snapped), extending by the selection's granularity: the
    /// selection covers the starting unit and the unit at `pos`. Starts a character selection
    /// at `pos` when there is none.
    pub fn extend_to(&mut self, index: &DocIndex, pos: DocPos) {
        match self {
            Self::None => self.begin(index, pos, Granularity::Character),
            Self::Active {
                range,
                granularity,
                unit,
            } => {
                let at = unit_at(index, pos, *granularity);
                *range = if at.start() < unit.start() {
                    SelectionRange::new(unit.end(), at.start())
                } else {
                    SelectionRange::new(unit.start(), at.end().max(unit.end()))
                };
            }
        }
    }

    /// Selects the whole document.
    pub fn select_all(&mut self, index: &DocIndex) {
        let Some(last) = index.blocks.len().checked_sub(1) else {
            *self = Self::None;
            return;
        };
        let end = DocPos::new(last, index.blocks[last].text.len() as u32);
        let range = SelectionRange::new(DocPos::default(), end);
        *self = Self::Active {
            range,
            granularity: Granularity::Character,
            unit: range,
        };
    }

    /// Clears the selection.
    pub fn clear(&mut self) {
        *self = Self::None;
    }

    /// Maps the selection through a document edit that replaced blocks `old` with `new_len`
    /// blocks: positions before the edit stay, positions after it shift, and a selection
    /// touching the replaced blocks is cleared.
    pub fn remap(&mut self, old: core::ops::Range<usize>, new_len: usize) {
        let Self::Active { range, unit, .. } = self else {
            return;
        };
        let touches = |p: DocPos| old.contains(&p.block);
        if touches(range.anchor)
            || touches(range.focus)
            || touches(unit.anchor)
            || touches(unit.focus)
        {
            *self = Self::None;
            return;
        }
        let shift = |p: &mut DocPos| {
            if p.block >= old.end {
                p.block = p.block - old.len() + new_len;
            }
        };
        shift(&mut range.anchor);
        shift(&mut range.focus);
        shift(&mut unit.anchor);
        shift(&mut unit.focus);
    }
}

/// The unit at `pos` for `granularity`, as a range from its start to its end.
fn unit_at(index: &DocIndex, pos: DocPos, granularity: Granularity) -> SelectionRange {
    let Some(block) = index.blocks.get(pos.block) else {
        return SelectionRange::new(pos, pos);
    };
    let offset = block.snap(pos.offset);
    let p = DocPos::new(pos.block, offset);
    match granularity {
        Granularity::Character => SelectionRange::new(p, p),
        Granularity::Word => {
            let r = block.word_at(offset);
            SelectionRange::new(
                DocPos::new(pos.block, r.start),
                DocPos::new(pos.block, r.end),
            )
        }
        Granularity::Paragraph => match block.segment_at(offset) {
            Some(s) => {
                let r = &block.segments[s].range;
                SelectionRange::new(
                    DocPos::new(pos.block, r.start),
                    DocPos::new(pos.block, r.end),
                )
            }
            None => SelectionRange::new(DocPos::new(pos.block, 0), DocPos::new(pos.block, 0)),
        },
    }
}

/// The plain text of `range`. See the module documentation.
pub fn copy_text(index: &DocIndex, range: SelectionRange) -> String {
    text_of(index, range, |_| true)
}

/// The words of `range`: its plain text without the descriptions of images, which show only in the
/// place of one that is not there. Empty when that is all it covers.
pub fn passage_text(index: &DocIndex, range: SelectionRange) -> String {
    text_of(index, range, |kind| {
        !matches!(kind, SegmentKind::ImageAlt { .. })
    })
}

/// The plain text of the segments of `range` whose kind `take` takes.
fn text_of(index: &DocIndex, range: SelectionRange, take: impl Fn(SegmentKind) -> bool) -> String {
    let mut out = String::new();
    let (s, e) = (range.start(), range.end());
    let blocks = index.blocks.iter().enumerate();
    for (b, block) in blocks.skip(s.block).take(e.block + 1 - s.block) {
        let Some(r) = range.block_range(b, block.text.len() as u32) else {
            continue;
        };
        let before = out.len();
        let mut piece = String::new();
        plain_text_of(block, r, &take, &mut piece);
        if piece.is_empty() {
            continue;
        }
        if before > 0 {
            out.push_str("\n\n");
        }
        out.push_str(&piece);
    }
    out
}

/// The selected part of the document as blocks: whole blocks inside the range, clipped blocks
/// at its ends.
pub fn selected_blocks(doc: &Document, index: &DocIndex, range: SelectionRange) -> Vec<DocBlock> {
    let (s, e) = (range.start(), range.end());
    let mut out = Vec::new();
    let last = e.block.min(doc.blocks.len().saturating_sub(1));
    for b in s.block..=last {
        let (Some(block), Some(flat)) = (doc.blocks.get(b), index.blocks.get(b)) else {
            continue;
        };
        let len = flat.text.len() as u32;
        let Some(r) = range.block_range(b, len) else {
            continue;
        };
        let clipped = if len == 0 {
            // A block without text (a rule) is selected when the range runs past it.
            (b != e.block).then(|| block.clone())
        } else if r.start == 0 && r.end == len {
            Some(block.clone())
        } else if r.is_empty() {
            None
        } else {
            clip_block(block, r)
        };
        out.extend(clipped);
    }
    out
}

/// The Markdown of `range`. See the module documentation.
pub fn copy_markdown(doc: &Document, index: &DocIndex, range: SelectionRange) -> String {
    rweb::doc::markdown::blocks_markdown(&selected_blocks(doc, index, range))
}

/// How drag-to-autoscroll accelerates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoscrollParams {
    /// How close to an edge the pointer starts scrolling.
    pub edge: Lu,
    /// Scroll per tick per pixel of distance past the start of the edge zone.
    pub per_px: Lu,
    /// The fastest scroll per tick.
    pub max_per_tick: Lu,
}

impl Default for AutoscrollParams {
    fn default() -> Self {
        Self {
            edge: Lu::whole_px(24),
            per_px: Lu(32),
            max_per_tick: Lu::whole_px(60),
        }
    }
}

/// How far to scroll after `ticks` ticks with the pointer at `pointer_y` (from the viewport's
/// top) in a viewport `height` tall: zero away from the edges, faster the further the pointer
/// is into (or past) an edge zone, capped per tick. Negative scrolls up.
pub fn autoscroll_delta(pointer_y: Lu, height: Lu, ticks: u32, p: AutoscrollParams) -> Lu {
    let speed = |into: Lu| -> Lu {
        Lu(into.0.max(0) * p.per_px.0 / Lu::PER_PX)
            .max(Lu(1))
            .min(p.max_per_tick)
    };
    let top = p.edge;
    let bottom = height - p.edge;
    let per_tick = match pointer_y.cmp(&top) {
        Ordering::Less => -speed(top - pointer_y),
        _ if pointer_y > bottom => speed(pointer_y - bottom),
        _ => Lu::ZERO,
    };
    per_tick * i64::from(ticks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordering_is_derived() {
        let a = DocPos::new(2, 5);
        let b = DocPos::new(1, 9);
        let r = SelectionRange::new(a, b);
        assert_eq!(r.start(), b);
        assert_eq!(r.end(), a);
        assert!(r.is_backward());
        assert_eq!(r.block_range(1, 20), Some(9..20));
        assert_eq!(r.block_range(2, 20), Some(0..5));
        assert_eq!(r.block_range(3, 20), None);
    }

    #[test]
    fn autoscroll_is_a_function_of_position_and_ticks() {
        let p = AutoscrollParams::default();
        let h = Lu::whole_px(400);
        assert_eq!(autoscroll_delta(Lu::whole_px(200), h, 10, p), Lu::ZERO);
        let down = autoscroll_delta(Lu::whole_px(420), h, 1, p);
        assert!(down > Lu::ZERO);
        assert_eq!(autoscroll_delta(Lu::whole_px(420), h, 3, p), down * 3);
        assert!(autoscroll_delta(Lu::whole_px(-50), h, 1, p) < Lu::ZERO);
        assert_eq!(
            autoscroll_delta(Lu::whole_px(5000), h, 1, p),
            p.max_per_tick
        );
    }
}
