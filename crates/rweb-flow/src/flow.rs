//! [`Flow`]: the document view's retained state without a window. It owns the document, its
//! text index, the virtualizer, the layouts of the blocks near the viewport, the shaping cache,
//! the selection, the find state and which link the keyboard is at, and decides every transition
//! between them. The GPUI element is a thin layer that turns events into calls on a `Flow` and
//! paints what [`Flow::paint`] hands its [`Painter`].
//!
//! # Laziness
//!
//! Every block starts with an estimated height ([`crate::layout::estimate_block`]). Before a
//! frame, [`Flow::prepare`] lays out exactly the blocks in the viewport and an overscan margin
//! around it, replacing their estimates (the scroll anchor keeps what the reader sees still),
//! repeats until the set is stable, and drops the retained layouts of blocks far from the
//! viewport. Their exact heights stay; only the paint data goes. Anything that needs a block's
//! geometry off screen (hit testing during a drag, jumping to a find match, selection
//! rectangles) lays it out on demand.
//!
//! # Another theme
//!
//! [`Flow::set_theme`] lays all text out anew: every block is estimated again, and the lines break
//! elsewhere. The reader stays where they are. The first line in view, all of it, is what they are at: the
//! line that has its first byte afterwards begins at the same height of the view, also in the middle of a
//! long text. Where no line begins in the view, the one that goes on into it counts, and in a tall image
//! the part of it that is at the top. A view that shows the top of the document goes on doing so.
//!
//! The line that has that byte may begin before it, so who read the place again each time would go up a
//! little with every change. So it is held as it was first read while nothing moves the reader: several
//! changes are one, and a theme that comes back shows what it showed. That is also so where the document
//! has too little below the place or above it, and shows its end or its top instead.
//!
//! The selection, what find found and the link the keyboard is at are places in the text and stay what they
//! are, and so do the sizes of the images. Nothing scrolls for them.
//!
//! # Document updates
//!
//! [`Flow::set_document`] compares block content hashes: the common prefix and suffix are kept
//! with their text index, their exact heights and their retained layouts; only the blocks in
//! between are flattened and estimated again (and laid out when they come into view).
//! Shaping is cached by content, so even a re-laid-out block whose paragraphs did not change
//! reuses its shaping. The scroll anchor follows its block (see [`Virtualizer::splice`]); a
//! document with no block in common with the previous one starts at the top. The selection is
//! kept when it is outside the replaced blocks (cleared otherwise). An active find query is run
//! again on the new document: the current match stays the one it was when its block did, and there
//! is none otherwise, so a document that changes never scrolls to a match. The link the keyboard is at
//! stays by the same rule.
//!
//! [`Flow::append`] is for a document that arrives in parts: the blocks there are stay as they
//! are, so nothing the user sees moves, and only the new ones are flattened, estimated and
//! searched. The current match stays the one it was, and a query that had found nothing has no
//! current match until the user steps to one: text that arrives never scrolls the page.
//!
//! A query whose results are pending ([`Flow::begin_find`]) when the document changes is answered at
//! once, in either case, as [`Flow::apply_find`] answers it.
//!
//! # Find
//!
//! Marking and going to a match are two things. [`Flow::mark_find`] marks every match of a query and
//! leaves the reader where they are; [`Flow::find_from_here`] and [`Flow::find_to`] make one of them
//! the current match and bring it into view. [`Flow::find`] does both.
//!
//! Who types a query goes on from the match they are at, so a word is found where its first letters
//! were: from there while it is in view, and else from the reader's place. That is the first line all
//! of which is in view, also in the middle of a long text: a match above it is one the reader has
//! passed. What is in view already is gone to without scrolling. While no match is the current one, the
//! next and the previous are so from the reader's place too.
//!
//! After the last match comes the first of all. But where as many were found as are kept
//! ([`may_be_more`]) there may be others after the last one: who is past that one stays where they are when
//! they type, and only a step goes round.
//!
//! # Links with the keyboard
//!
//! [`Flow::step_link`] takes the keyboard from link to link ([`crate::links`]) in the order of the
//! document, and brings each into view. Which one it is at is one value, that link or none, and has
//! nothing to do with the selection: neither changes the other. It goes with
//! [`Flow::leave_link`], when there is no further link that way, and when its block does. It stays while
//! something else has the keyboard, and [`Flow::come_back`] is for when that comes back.

use core::cmp::Ordering;
use core::ops::Range;
use std::collections::HashMap;
use std::sync::Arc;

use rweb::doc::{DocBlock, Document};

use crate::fenwick::{ScrollAlign, ScrollAnchor, Virtualizer};
use crate::find::{
    FindMatch, FindOptions, FindResults, FindState, FindTicket, Finder, Stale, may_be_more, search,
};
use crate::flat::{BlockHash, DocIndex, FlatBlock, SegmentKind, moved_block};
use crate::layout::{
    BlockLayout, Fonts, ImageSizes, LayoutEnv, PaintRun, ParaBox, estimate_block, layout_block,
};
use crate::links::DocLink;
use crate::paragraph::{Glyph, Line};
use crate::selection::{
    DocPos, Granularity, Selection, SelectionRange, copy_markdown, copy_text, passage_text,
};
use crate::shaper::{CacheStats, ShapeCache, Shaper};
use crate::theme::{Color, Colors, Theme};
use crate::units::{Lu, Rect};

/// Receives what to paint, in viewport coordinates (origin at the view's top-left).
pub trait Painter {
    /// A filled rectangle.
    fn quad(&mut self, rect: Rect, color: Color);
    /// A glyph with its pen position on the baseline.
    #[allow(clippy::too_many_arguments)]
    fn glyph(&mut self, x: Lu, baseline: Lu, glyph: &Glyph, size: Lu, color: Color);
    /// An image's box (painted over its placeholder when the painter has its pixels).
    fn image(&mut self, rect: Rect, src: &str);
}

/// Whether a block's height is an estimate or exact at the current column width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockHeight {
    /// Estimated from text lengths.
    Estimated,
    /// Measured by laying the block out.
    Exact,
}

/// Counters and sizes, for tests and reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlowStats {
    /// Blocks laid out since the flow was made (each call of the block layout).
    pub blocks_laid_out: u64,
    /// Layouts retained now.
    pub retained_layouts: usize,
    /// Bytes those layouts hold besides the shaping they share with the cache.
    pub retained_bytes: usize,
    /// Blocks whose height is exact.
    pub exact_blocks: usize,
    /// Bytes of the text index.
    pub index_bytes: usize,
    /// The shaping cache.
    pub cache: CacheStats,
}

/// What [`Flow::paint`] painted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PaintStats {
    /// Blocks.
    pub blocks: usize,
    /// Lines.
    pub lines: usize,
    /// Glyphs.
    pub glyphs: usize,
    /// Rectangles.
    pub quads: usize,
}

/// What [`Flow::set_document`] changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentUpdate {
    /// The old blocks that were replaced.
    pub replaced: core::ops::Range<usize>,
    /// How many new blocks took their place.
    pub inserted: usize,
}

/// A point resolved to the document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// The position.
    pub pos: DocPos,
    /// The link under the point, if the point is on a link's text.
    pub link: Option<String>,
}

/// A summary of the find state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FindSummary {
    /// How many matches.
    pub matches: usize,
    /// The current one.
    pub current: Option<usize>,
}

/// Where the reader is, to be there again in another theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Place {
    /// The block it is in.
    block: usize,
    /// Where in that block.
    spot: Spot,
    /// How far below the top of the view that is to be.
    y: Lu,
    /// How far it was when it was put there. That is not `y` where the document ends or begins too soon.
    put: Lu,
}

/// A place in a block, however that is laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spot {
    /// The top of the line that has this byte of the block's text.
    Line(u32),
    /// So much of a height, of so much in all.
    Part(Lu, Lu),
}

impl Spot {
    /// How far below the block's top it is.
    fn y(self, layout: &BlockLayout) -> Lu {
        match self {
            Self::Line(byte) => text_at(layout, byte)
                .and_then(|p| Some(p.y + line_with(p, byte)?.top))
                .unwrap_or_default(),
            Self::Part(part, of) => layout.height.scale(part.0, of.0),
        }
    }
}

/// The document view's state. See the module documentation.
pub struct Flow<S: Shaper> {
    shaper: S,
    theme: Theme,
    fonts: Fonts,
    cache: ShapeCache,
    document: Document,
    index: DocIndex,
    generation: u64,
    heights: Vec<BlockHeight>,
    virt: Virtualizer,
    layouts: HashMap<usize, Arc<BlockLayout>>,
    viewport_width: Lu,
    column: Lu,
    images: ImageSizes,
    selection: Selection,
    finder: Finder,
    /// The link the keyboard is at.
    link: Option<DocLink>,
    /// Where the reader was when the theme changed last. They still are if it is where it was put
    /// ([`Flow::held`]).
    place: Option<Place>,
    laid_out: u64,
}

impl<S: Shaper> core::fmt::Debug for Flow<S> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Flow")
            .field("shaper", &self.shaper.name())
            .field("blocks", &self.index.len())
            .field("anchor", &self.virt.anchor())
            .field("selection", &self.selection)
            .finish_non_exhaustive()
    }
}

impl<S: Shaper> Flow<S> {
    /// An empty view over `shaper` with `theme`.
    pub fn new(mut shaper: S, theme: Theme) -> Self {
        let fonts = Fonts::resolve(&mut shaper, &theme);
        let mut cache = ShapeCache::default();
        cache.check_generation(shaper.generation());
        Self {
            shaper,
            theme,
            fonts,
            cache,
            document: Document::default(),
            index: DocIndex::default(),
            generation: 0,
            heights: Vec::new(),
            virt: Virtualizer::default(),
            layouts: HashMap::new(),
            viewport_width: Lu::ZERO,
            column: Lu::whole_px(1),
            images: ImageSizes::new(),
            selection: Selection::None,
            finder: Finder::new(),
            link: None,
            place: None,
            laid_out: 0,
        }
    }

    /// The shaper.
    pub fn shaper(&self) -> &S {
        &self.shaper
    }

    /// The shaper, to add fonts (a changed [`Shaper::generation`] drops cached shaping and
    /// lays out again).
    pub fn shaper_mut(&mut self) -> &mut S {
        &mut self.shaper
    }

    /// The theme.
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// Changes the theme, for other colours or another size of the text ([`Theme::scaled`]). The reader
    /// stays where they are (see the module documentation). The theme there is already changes nothing.
    pub fn set_theme(&mut self, theme: Theme) {
        if theme == self.theme {
            return;
        }
        let place = self.reader();
        self.lay_out_in(theme);
        self.go_to(place);
    }

    /// Estimates all blocks by `theme`. Who is at the top stays there, and where any other is, is known better
    /// than by the anchor.
    fn lay_out_in(&mut self, theme: Theme) {
        self.theme = theme;
        self.fonts = Fonts::resolve(&mut self.shaper, &self.theme);
        self.column = self.column_within(self.viewport_width);
        self.reestimate_all(false);
    }

    /// The document.
    pub fn document(&self) -> &Document {
        &self.document
    }

    /// Its text index.
    pub fn index(&self) -> &DocIndex {
        &self.index
    }

    /// Changes with every new document.
    pub fn document_generation(&self) -> u64 {
        self.generation
    }

    /// The number of blocks.
    pub fn block_count(&self) -> usize {
        self.index.len()
    }

    /// The virtualizer (heights and the scroll anchor).
    pub fn virtualizer(&self) -> &Virtualizer {
        &self.virt
    }

    /// Whether each block's height is exact.
    pub fn block_height_state(&self, block: usize) -> Option<BlockHeight> {
        self.heights.get(block).copied()
    }

    /// The column width text is laid out at.
    pub fn column_width(&self) -> Lu {
        self.column
    }

    /// The column's left edge in the viewport.
    pub fn column_x(&self) -> Lu {
        ((self.viewport_width - self.column) / 2)
            .max(self.theme.page_padding.min(self.viewport_width / 2))
    }

    /// Counters and sizes.
    pub fn stats(&self) -> FlowStats {
        FlowStats {
            blocks_laid_out: self.laid_out,
            retained_layouts: self.layouts.len(),
            retained_bytes: self.layouts.values().map(|l| l.heap_bytes()).sum(),
            exact_blocks: self
                .heights
                .iter()
                .filter(|h| **h == BlockHeight::Exact)
                .count(),
            index_bytes: self.index.heap_bytes(),
            cache: self.cache.stats(),
        }
    }

    /// The shaping cache (to change its budget).
    pub fn cache_mut(&mut self) -> &mut ShapeCache {
        &mut self.cache
    }

    // --- Document -----------------------------------------------------------------------

    /// Shows `doc`. See the module documentation.
    pub fn set_document(&mut self, doc: Document) -> DocumentUpdate {
        if doc == self.document && self.generation > 0 {
            return DocumentUpdate {
                replaced: 0..0,
                inserted: 0,
            };
        }
        let old_hashes: Vec<BlockHash> = self.index.blocks.iter().map(|b| b.hash).collect();
        let new_hashes: Vec<BlockHash> = doc.blocks.iter().map(BlockHash::of).collect();
        let prefix = old_hashes
            .iter()
            .zip(&new_hashes)
            .take_while(|(a, b)| a == b)
            .count();
        let max_suffix = old_hashes.len().min(new_hashes.len()) - prefix;
        let suffix = old_hashes
            .iter()
            .rev()
            .zip(new_hashes.iter().rev())
            .take(max_suffix)
            .take_while(|(a, b)| a == b)
            .count();
        let old = prefix..old_hashes.len() - suffix;
        let new = prefix..new_hashes.len() - suffix;
        let flats: Vec<Arc<FlatBlock>> = doc.blocks[new.clone()]
            .iter()
            .map(|b| Arc::new(FlatBlock::new(b)))
            .collect();
        let estimates: Vec<Lu> = flats
            .iter()
            .map(|f| estimate_block(f, &self.theme, self.column, &self.images))
            .collect();
        self.index.blocks.splice(old.clone(), flats);
        self.heights.splice(
            old.clone(),
            core::iter::repeat_n(BlockHeight::Estimated, new.len()),
        );
        self.virt.splice(old.clone(), estimates);
        // Retained layouts: drop the replaced, shift the ones after.
        let layouts = core::mem::take(&mut self.layouts);
        for (b, l) in layouts {
            if let Some(b) = moved_block(b, &old, new.len()) {
                self.layouts.insert(b, l);
            }
        }
        if prefix == 0 && suffix == 0 {
            // Nothing in common: a different document, read from the top.
            self.scroll_to(Lu::ZERO);
        }
        self.selection.remap(old.clone(), new.len());
        self.link = self.link.take().and_then(|link| {
            let block = moved_block(link.block, &old, new.len())?;
            Some(DocLink { block, ..link })
        });
        self.document = doc;
        self.generation += 1;
        let again = (self.finder).remap(&self.index, old.clone(), new.len(), self.generation);
        if let Some(again) = again {
            let results = search(&self.index, &again);
            // The ticket was made just now, so its results are the newest.
            let _ = self.apply_find(results);
        }
        DocumentUpdate {
            replaced: old,
            inserted: new.len(),
        }
    }

    /// Shows `blocks` after the ones there are: a document that is still arriving. What the user
    /// has scrolled to, selected and found and the link the keyboard is at stay as they are, and an
    /// active query finds what is in the new blocks too (see the module documentation). The blocks there are are not looked at
    /// again, so a document that comes in many parts costs what it does in one.
    pub fn append(&mut self, blocks: Vec<DocBlock>) {
        if blocks.is_empty() {
            return;
        }
        let from = self.index.len();
        let flats: Vec<Arc<FlatBlock>> =
            blocks.iter().map(|b| Arc::new(FlatBlock::new(b))).collect();
        let estimates: Vec<Lu> = flats
            .iter()
            .map(|f| estimate_block(f, &self.theme, self.column, &self.images))
            .collect();
        self.heights
            .extend(core::iter::repeat_n(BlockHeight::Estimated, flats.len()));
        self.index.blocks.extend(flats);
        self.virt.splice(from..from, estimates);
        self.document.blocks.extend(blocks);
        self.generation += 1;
        if let Some(again) = self.finder.grow(&self.index, from, self.generation) {
            let results = search(&self.index, &again);
            // The ticket was made just now, so its results are the newest.
            let _ = self.apply_find(results);
        }
    }

    /// Records the size of the image at `src` (from its pixels): blocks showing it are
    /// estimated again at that size and laid out when visible, with the scroll anchor kept.
    pub fn set_image_size(&mut self, src: &str, width: Lu, height: Lu) {
        if self.images.get(src) == Some(&(width, height)) {
            return;
        }
        self.images.insert(src.to_owned(), (width, height));
        for b in 0..self.index.len() {
            let shows = self.index.blocks[b].segments.iter().any(|s| {
                matches!(s.kind, SegmentKind::ImageAlt { src: i } if self.index.blocks[b].links[i as usize] == src)
            });
            if shows {
                self.layouts.remove(&b);
                self.heights[b] = BlockHeight::Estimated;
                let h = estimate_block(
                    &self.index.blocks[b],
                    &self.theme,
                    self.column,
                    &self.images,
                );
                self.virt.set_height(b, h);
            }
        }
    }

    // --- Viewport and scrolling ----------------------------------------------------------

    /// Sets the viewport's size. A new column width estimates every block again (keeping the
    /// anchor block and the anchor's relative position in it) and drops retained layouts;
    /// shaping is reused from tier 1 of the cache.
    pub fn set_viewport(&mut self, width: Lu, height: Lu) {
        self.set_viewport_width(width);
        self.virt.set_viewport_height(height);
    }

    fn set_viewport_width(&mut self, width: Lu) {
        if width == self.viewport_width {
            return;
        }
        self.viewport_width = width;
        let column = self.column_within(width);
        if column != self.column {
            self.column = column;
            self.reestimate_all(true);
        }
    }

    /// The width of the text in a view of `width`.
    fn column_within(&self, width: Lu) -> Lu {
        let pad = self.theme.page_padding.min(width / 2);
        let room = (width - pad * 2).max(Lu::whole_px(1));
        self.theme.max_content_width.map_or(room, |w| room.min(w))
    }

    /// Estimates every block again. `by_anchor`: the view is at the same line then as before.
    fn reestimate_all(&mut self, by_anchor: bool) {
        let anchor = self.virt.anchor();
        let old_h = if self.virt.is_empty() {
            Lu::ZERO
        } else {
            self.virt.tree().height(anchor.block)
        };
        let was_exact = self.heights.get(anchor.block) == Some(&BlockHeight::Exact);
        let is_found_again = by_anchor && was_exact && anchor.offset != Lu::ZERO;
        let estimates: Vec<Lu> = self
            .index
            .blocks
            .iter()
            .map(|f| estimate_block(f, &self.theme, self.column, &self.images))
            .collect();
        let viewport = self.virt.viewport_height();
        self.virt = Virtualizer::new(estimates);
        self.virt.set_viewport_height(viewport);
        self.heights = vec![BlockHeight::Estimated; self.index.len()];
        self.layouts.clear();
        if !self.virt.is_empty() {
            let block = anchor.block.min(self.virt.len() - 1);
            if is_found_again {
                // A share of an exact height is another place in an estimate, and what is read would move
                // with each new width.
                self.layout(block);
            }
            let new_h = self.virt.tree().height(block);
            self.virt.set_anchor(ScrollAnchor {
                block: anchor.block,
                offset: anchor.offset.scale(new_h.0, old_h.0.max(1)),
            });
        }
    }

    /// The scroll offset (derived from the anchor).
    pub fn scroll_offset(&self) -> Lu {
        self.virt.scroll_offset()
    }

    /// The scroll anchor.
    pub fn anchor(&self) -> ScrollAnchor {
        self.virt.anchor()
    }

    /// Scrolls by `dy` (positive moves the content up).
    pub fn scroll_by(&mut self, dy: Lu) {
        self.virt.scroll_by(dy);
    }

    /// Scrolls to offset `y`.
    pub fn scroll_to(&mut self, y: Lu) {
        // The reader goes there, also where that moves nothing.
        self.place = None;
        self.virt.scroll_to(y);
    }

    /// The viewport's width.
    pub fn viewport_width(&self) -> Lu {
        self.viewport_width
    }

    /// The viewport's height.
    pub fn viewport_height(&self) -> Lu {
        self.virt.viewport_height()
    }

    /// The height of the content.
    pub fn content_height(&self) -> Lu {
        self.virt.content_height()
    }

    /// One line's scroll distance (the body line height).
    pub fn line_step(&self) -> Lu {
        self.theme.line_height(self.theme.body_size)
    }

    fn overscan(&self) -> Lu {
        (self.virt.viewport_height() / 2).max(Lu::whole_px(200))
    }

    /// The blocks in the viewport.
    pub fn visible_blocks(&self) -> core::ops::Range<usize> {
        self.virt.visible_blocks(Lu::ZERO)
    }

    /// Lays out the blocks in and near the viewport and drops far ones. See the module
    /// documentation.
    pub fn prepare(&mut self) {
        self.cache_generation();
        let overscan = self.overscan();
        // Each pass lays out at least one more block, so this ends.
        loop {
            let range = self.virt.visible_blocks(overscan);
            let missing: Vec<usize> = range.filter(|b| !self.layouts.contains_key(b)).collect();
            if missing.is_empty() {
                break;
            }
            for b in missing {
                self.layout(b);
            }
        }
        let keep = self.virt.visible_blocks(overscan * 3);
        self.layouts.retain(|b, _| keep.contains(b));
    }

    fn cache_generation(&mut self) {
        let g = self.shaper.generation();
        let before = self.cache.stats().invalidations;
        self.cache.check_generation(g);
        if self.cache.stats().invalidations != before {
            self.fonts = Fonts::resolve(&mut self.shaper, &self.theme);
            self.reestimate_all(true);
        }
    }

    /// The layout of `block`, laid out now if it is not retained (its exact height replaces
    /// the estimate, anchored).
    pub fn layout(&mut self, block: usize) -> Arc<BlockLayout> {
        if let Some(l) = self.layouts.get(&block) {
            return l.clone();
        }
        let mut env = LayoutEnv {
            shaper: &mut self.shaper,
            cache: &mut self.cache,
            theme: &self.theme,
            fonts: &self.fonts,
            images: &self.images,
        };
        let l = Arc::new(layout_block(
            &mut env,
            &self.index.blocks[block],
            self.column,
        ));
        self.laid_out += 1;
        self.virt.set_height(block, l.height);
        self.heights[block] = BlockHeight::Exact;
        self.layouts.insert(block, l.clone());
        l
    }

    // --- Another theme -------------------------------------------------------------------

    /// Where the reader is, before the theme changes: where they were held, or the first line in view.
    /// `None` at the top of the document.
    fn reader(&mut self) -> Option<Place> {
        let held = self.held();
        if held.is_some() || self.scroll_offset() == Lu::ZERO {
            return held;
        }
        // What is in view has the height it has.
        let ScrollAnchor { block, offset } = self.anchor();
        self.reveal(block, offset, Lu::ZERO, ScrollAlign::Top);
        self.first_read(self.anchor())
    }

    /// Where the reader of a view is that has `at` at its top, also if this one cannot have it there, for there
    /// is too little below. What is past the end of its block is at that end, however far it is: nothing is
    /// laid out but what a view has room for. `None` if the document has no such block.
    fn first_read(&mut self, at: ScrollAnchor) -> Option<Place> {
        if at.block >= self.index.len() {
            return None;
        }
        // Of a view with no height at all, the line it begins with.
        let height = self.viewport_height().max(Lu(1));
        let long = self.layout(at.block).height;
        let part = at.offset.min(long);
        let mut lines = Vec::new();
        let mut top = -part;
        for block in at.block..self.index.len() {
            if top >= height {
                break;
            }
            let layout = self.layout(block);
            let view = -top..height - top;
            for p in layout.paras.iter().filter(|p| self.is_read(block, p)) {
                let seen = &p.lines.lines[lines_in(p, view.clone())];
                lines.extend(seen.iter().map(|l| Place {
                    block,
                    spot: Spot::Line(p.base + l.bytes.start),
                    y: top + p.y + l.top,
                    put: top + p.y + l.top,
                }));
            }
            top += layout.height;
        }
        // One that is cut only where none begins in the view. The cells of a row are beside each other.
        let first = lines.into_iter().min_by_key(|line| (line.y < -CUT, line.y));
        first.or(Some(Place {
            block: at.block,
            spot: Spot::Part(part, long),
            y: Lu::ZERO,
            put: Lu::ZERO,
        }))
    }

    /// Has `at` at the top of the view, a place it had there in the theme `of`, or is as near to that as the
    /// document has room for. In another theme the reader is at the line they were at, at the height it had, as
    /// if the theme had changed there ([`Flow::set_theme`]).
    pub fn show_at(&mut self, at: ScrollAnchor, of: &Theme) {
        // Who was held somewhere is not there any more, also where a line is as high as that was.
        self.place = None;
        if at == ScrollAnchor::default() {
            return self.scroll_to(Lu::ZERO);
        }
        let mut place = None;
        if *of != self.theme {
            let theme = self.theme.clone();
            self.lay_out_in(of.clone());
            place = self.first_read(at);
            self.lay_out_in(theme);
        }
        match place {
            Some(_) => self.go_to(place),
            None => self.reveal(at.block, at.offset, Lu::ZERO, ScrollAlign::Top),
        }
    }

    /// Whether the reader is where [`Flow::show_at`] was to have them by `at` and `of`, and not only near that.
    pub fn is_shown_at(&self, at: ScrollAnchor, of: &Theme) -> bool {
        match *of == self.theme {
            true => self.anchor() == at,
            false => self.held().is_some_and(|place| place.put == place.y),
        }
    }

    /// Whether `p` of `block` is text the reader reads: no list marker, and not the description of an
    /// image, which the image is drawn over.
    fn is_read(&self, block: usize, p: &ParaBox) -> bool {
        let segment = p
            .segment
            .map(|s| self.index.blocks[block].segments[s as usize].kind);
        segment.is_some_and(|kind| !matches!(kind, SegmentKind::ImageAlt { .. }))
    }

    /// Where the reader was when the theme changed last, while they still are.
    fn held(&self) -> Option<Place> {
        (self.place).filter(|place| self.y_of(place) == Some(place.put))
    }

    /// Brings the reader to `place`, and holds them there. What is in view then is laid out.
    fn go_to(&mut self, place: Option<Place>) {
        if let Some(Place { block, spot, y, .. }) = place {
            let top = spot.y(&self.layout(block)) - y;
            self.reveal(block, top, Lu::ZERO, ScrollAlign::Top);
        }
        self.place = place.and_then(|place| {
            let put = self.y_of(&place)?;
            Some(Place { put, ..place })
        });
    }

    /// How far `place` is below the top of the view. `None` if its block is not laid out, as none is that is
    /// far from the view.
    fn y_of(&self, place: &Place) -> Option<Lu> {
        let y = place.spot.y(self.layouts.get(&place.block)?);
        Some(self.virt.block_top(place.block) + y - self.scroll_offset())
    }

    // --- Painting -----------------------------------------------------------------------

    /// Paints the viewport: the retained layouts of the visible blocks (call
    /// [`Flow::prepare`] first), highlights, text, decorations, images and a scrollbar thumb. The
    /// link the keyboard is at is shown while the view has the keyboard's `focus`.
    pub fn paint(&self, painter: &mut dyn Painter, focus: bool) -> PaintStats {
        let mut stats = PaintStats::default();
        let vh = self.virt.viewport_height();
        let scroll = self.virt.scroll_offset();
        let cx = self.column_x();
        let selection = self.selection.non_empty();
        let current = self.finder.current();
        let link = self.link.as_ref().filter(|_| focus);
        for b in self.visible_blocks() {
            let Some(layout) = self.layouts.get(&b) else {
                continue;
            };
            stats.blocks += 1;
            let top = self.virt.block_top(b) - scroll;
            for (r, c) in &layout.quads {
                stats.quads += 1;
                painter.quad(r.offset(cx, top), *c);
            }
            // Behind them the link the keyboard is at.
            let mut behind = Vec::new();
            if let Some(link) = link.filter(|link| link.block == b) {
                // The page: beyond its edge there is nothing to scroll to, so there the ring is on the
                // ground and not around it.
                let height = self.virt.content_height();
                let page = Rect::new(-cx, -self.virt.block_top(b), self.viewport_width, height);
                // Every ring first: what of one is within the link, where its lines touch, is
                // covered by the ground of the other line.
                let rects = block_rects(layout, link.range.clone());
                let wide = self.theme.link_ring_width;
                let ring = |r: &Rect| r.grown(wide).within(page);
                let ground = |r: &Rect| r.within(ring(r).grown(-wide));
                let colors = &self.theme.colors;
                behind.extend(rects.iter().map(|r| (ring(r), colors.link_ring)));
                behind.extend(rects.iter().map(|r| (ground(r), colors.link_ground)));
            }
            let len = self.index.blocks[b].text.len() as u32;
            let of_block = self.finder.matches_in(b);
            let marks = Marks {
                current: current.and_then(|c| c.checked_sub(of_block.start)),
                found: &self.finder.matches()[of_block],
                selected: selection.and_then(|s| s.block_range(b, len)),
                colors: &self.theme.colors,
                behind,
            };
            paint_paras(
                &layout.paras,
                &marks,
                cx,
                top,
                Lu::ZERO..vh,
                painter,
                &mut stats,
            );
            for (r, src) in &layout.images {
                painter.image(r.offset(cx, top), src);
            }
        }
        // The scrollbar thumb.
        let content = self.virt.content_height();
        if content > vh && vh > Lu::ZERO {
            let h = vh.scale(vh.0, content.0).max(Lu::whole_px(24)).min(vh);
            let y = (vh - h).scale(scroll.0, self.virt.max_scroll().0.max(1));
            let w = Lu::whole_px(6);
            painter.quad(
                Rect::new(self.viewport_width - w - Lu::whole_px(2), y, w, h),
                self.theme.colors.scrollbar,
            );
            stats.quads += 1;
        }
        stats
    }

    /// The flattened text of the blocks in the viewport (for accessibility).
    pub fn visible_text(&self) -> Vec<(usize, &str)> {
        self.visible_blocks()
            .map(|b| (b, self.index.blocks[b].text.as_str()))
            .collect()
    }

    /// The targets of the links in the blocks in the viewport, each once, in document order,
    /// at most `max` (for an embedder that fetches what the reader may follow next).
    pub fn visible_links(&self, max: usize) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for b in self.visible_blocks() {
            for href in self.index.blocks[b].link_targets() {
                if out.len() == max {
                    return out;
                }
                if !out.iter().any(|h| h == href) {
                    out.push(href.to_owned());
                }
            }
        }
        out
    }

    // --- Hit testing --------------------------------------------------------------------

    /// The document position under viewport point (`x`, `y`), laying out the block there if
    /// needed. `None` for an empty document.
    pub fn hit_test(&mut self, x: Lu, y: Lu) -> Option<Hit> {
        if self.index.is_empty() {
            return None;
        }
        let content_y = (y + self.virt.scroll_offset())
            .clamp(Lu::ZERO, (self.virt.content_height() - Lu(1)).max(Lu::ZERO));
        let (block, _) = self.virt.tree().find_block_at_offset(content_y)?;
        let layout = self.layout(block);
        let local_y = content_y - self.virt.block_top(block);
        let local_x = x - self.column_x();
        let best = layout
            .paras
            .iter()
            .filter(|p| p.segment.is_some())
            .min_by_key(|p| {
                let dy = if local_y < p.y {
                    p.y - local_y
                } else if local_y >= p.y + p.height() {
                    local_y - (p.y + p.height()) + Lu(1)
                } else {
                    Lu::ZERO
                };
                let dx = if local_x < p.x {
                    p.x - local_x
                } else if local_x > p.x + p.width {
                    local_x - (p.x + p.width)
                } else {
                    Lu::ZERO
                };
                (dy, dx)
            });
        let Some(p) = best else {
            return Some(Hit {
                pos: DocPos::new(block, 0),
                link: None,
            });
        };
        let line = p.lines.line_at_y(local_y - p.y);
        let lx = local_x - p.x - p.line_x(line);
        let off = p.lines.offset_at_x(&p.shaped, line, lx);
        let flat = &self.index.blocks[block];
        let pos = DocPos::new(block, flat.snap(p.base + off));
        let on_text = p.lines.lines.get(line).is_some_and(|l| {
            let ly = local_y - p.y;
            ly >= l.top && ly < l.top + l.height && lx >= Lu::ZERO && lx < l.width
        });
        // The link under the point: the glyph's own offset, not the nearest caret position.
        let link = on_text
            .then(|| {
                let l = &p.lines.lines[line];
                (l.glyphs.start as usize..l.glyphs.end as usize)
                    .find(|&i| {
                        let gx = Lu(i64::from(p.lines.x[i]));
                        lx >= gx && lx < gx + Lu(i64::from(p.lines.advance[i]))
                    })
                    .and_then(|i| flat.link_at(p.base + p.shaped.glyphs[i].cluster))
                    .map(str::to_owned)
            })
            .flatten();
        Some(Hit { pos, link })
    }

    /// Rectangles covering `range` in content coordinates (x from the column's left), laying
    /// out blocks as needed.
    pub fn range_rects(&mut self, range: SelectionRange) -> Vec<Rect> {
        let mut out = Vec::new();
        let (s, e) = (range.start(), range.end());
        // Up to the last block there is: none in a document without blocks.
        for b in s.block..self.index.len().min(e.block.saturating_add(1)) {
            let len = self.index.blocks[b].text.len() as u32;
            let Some(r) = range.block_range(b, len) else {
                continue;
            };
            let layout = self.layout(b);
            let top = self.virt.block_top(b);
            out.extend(
                block_rects(&layout, r)
                    .into_iter()
                    .map(|x| x.offset(Lu::ZERO, top)),
            );
        }
        out
    }

    /// The line position `pos` is on, in content coordinates (x from the column's left), laying out
    /// its block if needed. `None` for a position in a block that is not there or has no text.
    pub fn line_rect(&mut self, pos: DocPos) -> Option<Rect> {
        self.index.blocks.get(pos.block)?;
        let layout = self.layout(pos.block);
        let p = text_at(&layout, pos.offset)?;
        let line = p.lines.line_of_offset(pos.offset - p.base);
        let l = p.lines.lines.get(line)?;
        let (x, y) = (p.x + p.line_x(line), p.y + l.top);
        Some(Rect::new(x, y, l.width, l.height).offset(Lu::ZERO, self.virt.block_top(pos.block)))
    }

    // --- Selection and copy -------------------------------------------------------------

    /// The selection.
    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    /// Starts a selection at `pos`.
    pub fn begin_selection(&mut self, pos: DocPos, granularity: Granularity) {
        self.selection.begin(&self.index, pos, granularity);
    }

    /// Extends the selection to `pos`.
    pub fn extend_selection(&mut self, pos: DocPos) {
        self.selection.extend_to(&self.index, pos);
    }

    /// Selects everything.
    pub fn select_all(&mut self) {
        self.selection.select_all(&self.index);
    }

    /// Clears the selection.
    pub fn clear_selection(&mut self) {
        self.selection.clear();
    }

    /// The selection as plain text (empty when nothing is selected).
    pub fn selected_text(&self) -> String {
        self.selection
            .non_empty()
            .map(|r| copy_text(&self.index, r))
            .unwrap_or_default()
    }

    /// The words selected: the same without the descriptions of images ([`passage_text`]).
    pub fn selected_passage(&self) -> String {
        self.selection
            .non_empty()
            .map(|r| passage_text(&self.index, r))
            .unwrap_or_default()
    }

    /// The selection as Markdown (empty when nothing is selected).
    pub fn selected_markdown(&self) -> String {
        self.selection
            .non_empty()
            .map(|r| copy_markdown(&self.document, &self.index, r))
            .unwrap_or_default()
    }

    // --- Links with the keyboard ----------------------------------------------------------

    /// The link the keyboard is at.
    pub fn keyboard_link(&self) -> Option<&DocLink> {
        self.link.as_ref()
    }

    /// Where the link the keyboard is at leads, as written in the document.
    pub fn keyboard_link_target(&self) -> Option<&str> {
        self.index.link_target(self.link.as_ref()?)
    }

    /// Takes the keyboard to the next link of the document, or to the one before. From no link it
    /// begins with the first that is in view, at least in part, going back with the last; with none
    /// in view, with the nearest beyond it that way. The link is scrolled into view, by the least it
    /// takes. `false` when there is none that way, and then the keyboard is at no link.
    pub fn step_link(&mut self, forward: bool) -> bool {
        self.link = match self.link.take() {
            Some(at) if forward => self.index.link_from(DocPos::new(at.block, at.range.end)),
            Some(at) => self
                .index
                .link_before(DocPos::new(at.block, at.range.start)),
            None => self.link_from_view(forward),
        };
        self.scroll_to_link();
        self.link.is_some()
    }

    /// The keyboard is at no link. Whether it was at one.
    pub fn leave_link(&mut self) -> bool {
        self.link.take().is_some()
    }

    /// The keyboard comes back to the document after something else had it. It is at the link it was at
    /// while that is in view, at least in part. Else the reader has gone on to another place meanwhile,
    /// and it is at none.
    pub fn come_back(&mut self) {
        if let Some(at) = self.link.take() {
            self.prepare();
            self.link = self.links_in_view().into_iter().find(|link| *link == at);
        }
    }

    /// The same for a key that goes through what takes the keyboard, and comes from before the document
    /// (`forward`) or from after it: from no link it goes on to one, as [`Flow::step_link`] does and with
    /// its answer.
    pub fn come_to_link(&mut self, forward: bool) -> bool {
        self.come_back();
        if self.link.is_none() {
            return self.step_link(forward);
        }
        self.scroll_to_link();
        true
    }

    /// The links in view, at least in part, in order (call [`Flow::prepare`] first).
    pub fn links_in_view(&self) -> Vec<DocLink> {
        let links = self.links_by_view();
        let in_view = links.filter(|(_, side)| *side == Ordering::Equal);
        in_view.map(|(link, _)| link).collect()
    }

    /// The link to begin with: see [`Flow::step_link`].
    fn link_from_view(&mut self, forward: bool) -> Option<DocLink> {
        self.prepare();
        let mut beyond = None;
        let mut in_view = |(link, side): (DocLink, Ordering)| match (side, forward) {
            (Ordering::Equal, _) => Some(link),
            (Ordering::Greater, true) | (Ordering::Less, false) => {
                beyond.get_or_insert(link);
                None
            }
            _ => None,
        };
        let mut links = self.links_by_view();
        let found = match forward {
            true => links.find_map(&mut in_view),
            false => links.rev().find_map(&mut in_view),
        };
        let blocks = self.visible_blocks();
        found.or(beyond).or_else(|| match forward {
            true => self.index.link_from(DocPos::new(blocks.end, 0)),
            false => self.index.link_before(DocPos::new(blocks.start, 0)),
        })
    }

    /// The links of the blocks in the viewport in order, each with where its lines are: above the
    /// view (`Less`), in it at least in part, or below it (`Greater`).
    fn links_by_view(&self) -> impl DoubleEndedIterator<Item = (DocLink, Ordering)> {
        // Of a view with no height at all, the line it begins with: a link gone to is always in view.
        let (scroll, vh) = (self.scroll_offset(), self.viewport_height().max(Lu(1)));
        let blocks = self.visible_blocks().filter_map(move |block| {
            let layout = self.layouts.get(&block)?;
            Some((block, layout, self.virt.block_top(block) - scroll))
        });
        blocks.flat_map(move |(block, layout, block_top)| {
            layout.paras.iter().flat_map(move |p| {
                let segment = p
                    .segment
                    .map(|s| self.index.blocks[block].links_in(s as usize));
                segment.unwrap_or_default().into_iter().map(move |range| {
                    let (top, bottom) = lines_extent(p, &range);
                    let side = if block_top + bottom <= Lu::ZERO {
                        Ordering::Less
                    } else if block_top + top >= vh {
                        Ordering::Greater
                    } else {
                        Ordering::Equal
                    };
                    (DocLink { block, range }, side)
                })
            })
        })
    }

    /// Brings the link the keyboard is at into view by the least it takes, with a little room around
    /// it as far as the view has that.
    fn scroll_to_link(&mut self) {
        let Some(link) = self.link.clone() else {
            return;
        };
        let layout = self.layout(link.block);
        let holds = |p: &&ParaBox| {
            let bytes = p.base..p.base + p.shaped.text_len;
            p.segment.is_some() && bytes.contains(&link.range.start)
        };
        let Some(p) = layout.paras.iter().find(holds) else {
            return;
        };
        let (top, bottom) = lines_extent(p, &link.range);
        let height = bottom - top;
        let left = (self.viewport_height() - height) / 2;
        let room = (self.line_step() / 2).min(left).max(Lu::ZERO);
        let around = height + room * 2;
        self.reveal(link.block, top - room, around, ScrollAlign::Nearest);
    }

    // --- Find ---------------------------------------------------------------------------

    /// The find state.
    pub fn finder(&self) -> &Finder {
        &self.finder
    }

    /// Starts a query for a caller that searches elsewhere ([`crate::find::search`] on
    /// [`Flow::index`]) and hands the results to [`Flow::apply_find`].
    pub fn begin_find(&mut self, query: &str, options: FindOptions) -> Option<FindTicket> {
        self.finder.begin(query, options, self.generation)
    }

    /// Takes search results; results for an older ticket or document are [`Stale`]. The
    /// current match is the first from where the reader is ([`Flow::find_from_here`]).
    pub fn apply_find(&mut self, results: FindResults) -> Result<FindSummary, Stale> {
        if results.document != self.generation {
            return Err(Stale);
        }
        self.finder.apply(results)?;
        Ok(self.find_from_here())
    }

    /// Searches for `query` now and goes to the first match from where the reader is
    /// ([`Flow::find_from_here`]).
    pub fn find(&mut self, query: &str, options: FindOptions) -> FindSummary {
        self.search_now(query, options);
        self.find_from_here()
    }

    /// Marks the matches of `query`: none is the current one, and nothing scrolls. For the query it
    /// has already it only answers what there is of it: the matches, the current one and the place
    /// stay. An empty query clears.
    pub fn mark_find(&mut self, query: &str, options: FindOptions) -> FindSummary {
        let has = match self.finder.state() {
            FindState::Idle => query.is_empty(),
            FindState::Pending { .. } => false,
            FindState::Ready {
                query: had,
                options: by,
                ..
            } => had == query && *by == options,
        };
        if !has {
            self.search_now(query, options);
        }
        self.find_summary()
    }

    /// Goes to the first match from where the reader is: it is the current one, and comes into view.
    /// They are at the last match gone to while that is in view, whatever query it was one of, and the
    /// first is the one that begins there or after it. Else they are at the first line that is in view,
    /// all of it. After the last match comes the first of all, but nowhere is gone to where there may be
    /// others after it that are not kept ([`may_be_more`]). One in view already scrolls nothing.
    pub fn find_from_here(&mut self) -> FindSummary {
        let at = self.finder.place().filter(|at| self.is_in_view(*at));
        let ahead = match at {
            Some(at) => self.finder.first_from(at),
            None => self.first_ahead(),
        };
        let found = self.finder.matches().len();
        let round = (found > 0 && !may_be_more(found)).then_some(0);
        if let Some(to) = ahead.or(round) {
            self.finder.go_to(Some(to));
            if !self.finder.place().is_some_and(|at| self.is_in_view(at)) {
                self.scroll_to_current_match();
            }
        }
        self.find_summary()
    }

    /// The first match on the first line that is in view, all of it ([`CUT`]), or below.
    fn first_ahead(&mut self) -> Option<usize> {
        let ScrollAnchor { block, offset } = self.virt.anchor();
        let view = offset - CUT;
        let of_block = self.finder.matches_in(block);
        if !of_block.is_empty() {
            let layout = self.layout(block);
            // The cells of a row are beside each other: each text has a first line of its own.
            for p in layout.paras.iter().filter(|p| p.segment.is_some()) {
                let Some(line) = line_below(p, view) else {
                    continue;
                };
                let (from, to) = (p.base + line.bytes.start, p.base + p.shaped.text_len);
                let first = self.finder.first_from(DocPos::new(block, from));
                let start = first.and_then(|n| self.finder.matches().get(n));
                let start = start.filter(|m| m.block == block).map(|m| m.range.start);
                if start.is_some_and(|start| (from..=to).contains(&start)) {
                    return first;
                }
            }
        }
        self.finder.first_from(DocPos::new(block + 1, 0))
    }

    /// Whether the line `at` is on is in view, all of it ([`CUT`]), or is all there is to see in a view
    /// that is lower than the line. Nothing is laid out for a place far from it.
    fn is_in_view(&mut self, at: DocPos) -> bool {
        if !self.visible_blocks().contains(&at.block) {
            return false;
        }
        let (y, height) = self.line_at(at);
        let top = self.virt.block_top(at.block) + y - self.virt.scroll_offset();
        let (bottom, view) = (top + height, self.virt.viewport_height());
        let shows_whole = top >= -CUT && bottom <= view + CUT;
        shows_whole || (top <= Lu::ZERO && bottom >= view)
    }

    /// Goes to match `to`: it is the current one, scrolled into view. With `None`, or when there is
    /// no such match, none is, and nothing scrolls.
    pub fn find_to(&mut self, to: Option<usize>) -> FindSummary {
        self.finder.go_to(to);
        self.scroll_to_current_match();
        self.find_summary()
    }

    /// Runs `query` now; none of its matches is the current one.
    fn search_now(&mut self, query: &str, options: FindOptions) {
        if let Some(ticket) = self.begin_find(query, options) {
            let results = search(&self.index, &ticket);
            // The ticket was made just now, so its results are the newest.
            let _ = self.finder.apply(results);
        }
    }

    /// The next match (wrapping), scrolled into view. While none is the current one it is the first
    /// from the reader's place on, which is the first line in view.
    pub fn find_next(&mut self) -> FindSummary {
        if self.finder.current().is_some() {
            self.finder.step(true);
        } else {
            let first = self.first_ahead();
            self.finder.go_to(first.or(Some(0)));
        }
        self.scroll_to_current_match();
        self.find_summary()
    }

    /// The previous match (wrapping), scrolled into view. While none is the current one it is the last
    /// above the first line in view.
    pub fn find_previous(&mut self) -> FindSummary {
        if self.finder.current().is_none() {
            let first = self.first_ahead();
            self.finder.go_to(first.or(Some(0)));
        }
        self.finder.step(false);
        self.scroll_to_current_match();
        self.find_summary()
    }

    /// Clears the query.
    pub fn clear_find(&mut self) {
        self.finder.clear();
    }

    /// The match count and the current match.
    pub fn find_summary(&self) -> FindSummary {
        FindSummary {
            matches: self.finder.matches().len(),
            current: self.finder.current(),
        }
    }

    /// The current match.
    pub fn current_match(&self) -> Option<&FindMatch> {
        self.finder
            .current()
            .and_then(|c| self.finder.matches().get(c))
    }

    fn scroll_to_current_match(&mut self) {
        let Some(at) = self.current_match().map(FindMatch::start) else {
            return;
        };
        let (y, h) = self.line_at(at);
        self.reveal(at.block, y, h, ScrollAlign::Center);
    }

    /// Where the line with the letter at `at` begins in its block, and how high it is.
    fn line_at(&mut self, at: DocPos) -> (Lu, Lu) {
        let layout = self.layout(at.block);
        text_at(&layout, at.offset).map_or((Lu::ZERO, layout.height), |p| {
            // Where a line ends the letter there is the first of the next one.
            let lines = &p.lines.lines;
            let line = lines.partition_point(|l| l.bytes.end <= at.offset - p.base);
            let l = &lines[line.min(lines.len() - 1)];
            (p.y + l.top, l.height)
        })
    }

    /// Scrolls so that `height` at `y` in `block` is in view, aligned by `align`. The block is laid
    /// out first, for `y` may be past what it was thought to be high. Blocks that
    /// come into view between the anchor and the target are laid out and the scroll repeated
    /// until nothing in the viewport is an estimate, so the target lands where asked even when
    /// the estimates above it were off.
    pub fn reveal(&mut self, block: usize, y: Lu, height: Lu, align: ScrollAlign) {
        if self.index.is_empty() {
            return;
        }
        self.layout(block.min(self.index.len() - 1));
        // Each pass lays out at least one more block, so this ends; the viewport holds few.
        loop {
            self.virt.scroll_into_view(block, y, height, align);
            let view = self.visible_blocks();
            // The nearest first: whether one further on is in view depends on how high those before it are.
            let missing = view.filter(|b| self.heights[*b] == BlockHeight::Estimated);
            let Some(next) = missing.min_by_key(|b| b.abs_diff(block)) else {
                break;
            };
            self.layout(next);
        }
    }
}

/// The paragraph that has the letter at byte `offset` of its block's text, or that ends there.
fn text_at(layout: &BlockLayout, offset: u32) -> Option<&ParaBox> {
    let mut texts = layout.paras.iter().filter(|p| p.segment.is_some());
    texts.find(|p| (p.base..=p.base + p.shaped.text_len).contains(&offset))
}

/// Rectangles (block coordinates) covering bytes `range` of a block's text.
pub(crate) fn block_rects(layout: &BlockLayout, range: Range<u32>) -> Vec<Rect> {
    let texts = layout.paras.iter();
    texts
        .flat_map(|p| rects_on(p, 0..p.lines.lines.len(), &range))
        .collect()
}

/// Rectangles (block coordinates) covering what `lines` of `p` have of bytes `range` of its block's
/// text, as far as that is painted.
fn rects_on(p: &ParaBox, lines: Range<usize>, range: &Range<u32>) -> Vec<Rect> {
    let mut out = Vec::new();
    if p.segment.is_none() {
        return out;
    }
    let seg = p.base..p.base + p.shaped.text_len;
    let a = range.start.max(seg.start);
    let b = range.end.min(seg.end);
    if a > b || (a == b && !(seg.is_empty() && range.contains(&seg.start))) {
        return out;
    }
    let (a, b) = (a - p.base, b - p.base);
    // The lines are in the order of the text.
    let all = &p.lines.lines;
    let first = lines.start.max(all.partition_point(|l| l.bytes.end < a));
    for (li, l) in all.iter().enumerate().take(lines.end).skip(first) {
        if l.bytes.start > b || (l.bytes.start == b && b != a) {
            break;
        }
        let ranges = p.lines.x_ranges(&p.shaped, li, a..b);
        if ranges.is_empty()
            && l.glyphs.is_empty()
            && a <= l.bytes.start
            && b >= l.bytes.end
            && range.end > p.base + l.bytes.end
        {
            // An empty line inside the range: a sliver, so it shows as selected.
            out.extend(rect_on(p, li, (Lu::ZERO, l.height / 4)));
        }
        out.extend(ranges.into_iter().filter_map(|x| rect_on(p, li, x)));
    }
    out
}

/// What is painted of line `li` of `p` between two places on it (block coordinates): in a cell too
/// narrow for its text that is cut.
fn rect_on(p: &ParaBox, li: usize, (from, to): (Lu, Lu)) -> Option<Rect> {
    let l = &p.lines.lines[li];
    let x = p.x + p.line_x(li);
    let (mut from, mut to) = (x + from, x + to);
    if let Some(clip) = p.clip {
        (from, to) = (from.max(clip.x), to.min(clip.right()));
    }
    (from < to).then(|| Rect::new(from, p.y + l.top, to - from, l.height))
}

/// How much of a line can be out of view and nobody sees that it is: with that it counts as in view, all of
/// it. A touchpad scrolls by parts of a pixel.
const CUT: Lu = Lu::whole_px(1);

/// The top of the first line of `p` that has some of bytes `range` of its block's text, and the
/// bottom of the last (block coordinates).
fn lines_extent(p: &ParaBox, range: &Range<u32>) -> (Lu, Lu) {
    let lines = &p.lines.lines;
    let (from, to) = (range.start - p.base, range.end - p.base);
    // Where a line was wrapped, its end is the start of the next.
    let first = lines.partition_point(|l| l.bytes.end <= from);
    let end = lines.partition_point(|l| l.bytes.start < to).max(first + 1);
    lines
        .get(first..end)
        .and_then(|lines| Some((lines.first()?, lines.last()?)))
        .map_or((p.y, p.y + p.height()), |(first, last)| {
            (p.y + first.top, p.y + last.top + last.height)
        })
}

/// The lines of `p` that have something between the heights `view` of its block.
fn lines_in(p: &ParaBox, view: Range<Lu>) -> Range<usize> {
    // They are one below the other.
    let lines = &p.lines.lines;
    let from = lines.partition_point(|l| p.y + l.top + l.height <= view.start);
    from..from.max(lines.partition_point(|l| p.y + l.top < view.end))
}

/// The first line of `p` that begins at height `y` of its block or below.
pub(crate) fn line_below(p: &ParaBox, y: Lu) -> Option<&Line> {
    let lines = &p.lines.lines;
    lines.get(lines.partition_point(|l| p.y + l.top < y))
}

/// The line of `p` with byte `byte` of its block's text: the last one that begins there or before.
pub(crate) fn line_with(p: &ParaBox, byte: u32) -> Option<&Line> {
    let lines = &p.lines.lines;
    let below = lines.partition_point(|l| p.base + l.bytes.start <= byte);
    lines.get(below.checked_sub(1)?)
}

/// A part of a block's text that is marked.
pub(crate) trait Marked {
    /// Its bytes in the text.
    fn bytes(&self) -> &Range<u32>;
}

impl Marked for FindMatch {
    fn bytes(&self) -> &Range<u32> {
        &self.range
    }
}

impl Marked for Range<u32> {
    fn bytes(&self) -> &Range<u32> {
        self
    }
}

/// What is marked behind the text of a block.
pub(crate) struct Marks<'a, M> {
    /// The matches in it. They begin and end in the order they are in.
    pub(crate) found: &'a [M],
    /// Which of them is the current one.
    pub(crate) current: Option<usize>,
    /// The bytes selected.
    pub(crate) selected: Option<Range<u32>>,
    /// Their colours.
    pub(crate) colors: &'a Colors,
    /// What is behind all of that: rectangles (block coordinates) with their colours.
    pub(crate) behind: Vec<(Rect, Color)>,
}

impl<M: Marked> Marks<'_, M> {
    /// The rectangles (block coordinates) of what `lines` of `p` have of it, from back to front: the
    /// matches but the current one, that one, which is seen whole where others overlap it, and the
    /// selection. The matches of a line are found by one walk over its glyphs, whatever their number.
    fn on(&self, p: &ParaBox, lines: Range<usize>) -> Vec<(Rect, Color)> {
        let mut out = Vec::new();
        if p.segment.is_none() {
            return out;
        }
        let of_text = p.base..p.base + p.shaped.text_len;
        let from = self
            .found
            .partition_point(|m| m.bytes().end <= of_text.start);
        if self
            .found
            .get(from)
            .is_some_and(|m| m.bytes().start < of_text.end)
        {
            let is_other = |glyph: Range<u32>| {
                let (from, to) = (p.base + glyph.start, p.base + glyph.end);
                let first = self.found.partition_point(|m| m.bytes().end <= from);
                let mut meet = (self.found[first..].iter().enumerate())
                    .take_while(|(_, m)| m.bytes().start < to);
                meet.any(|(n, _)| self.current != Some(first + n))
            };
            for li in lines.clone() {
                let marked = p.lines.x_ranges_where(&p.shaped, li, is_other);
                let marked = marked.into_iter().filter_map(|x| rect_on(p, li, x));
                out.extend(marked.map(|r| (r, self.colors.find_match)));
            }
        }
        let current = self.current.and_then(|c| self.found.get(c)).map(M::bytes);
        for (range, color) in [
            (current, self.colors.find_current),
            (self.selected.as_ref(), self.colors.selection),
        ] {
            let rects = range.map(|range| rects_on(p, lines.clone(), range));
            out.extend(rects.into_iter().flatten().map(|r| (r, color)));
        }
        out
    }
}

/// The parts of line `li` of `p` that its paint runs picked by `wanted` cover (block coordinates).
fn run_rects(p: &ParaBox, li: usize, wanted: impl Fn(&PaintRun) -> bool) -> Vec<(&PaintRun, Rect)> {
    let mut out = Vec::new();
    let l = &p.lines.lines[li];
    let (lx, ly) = (p.x + p.line_x(li), p.y + l.top);
    let mut at = l.bytes.start;
    for run in &p.paint {
        if at >= l.bytes.end {
            break;
        }
        if run.end <= at {
            continue;
        }
        let end = run.end.min(l.bytes.end);
        if wanted(run) {
            for (x0, x1) in p.lines.x_ranges(&p.shaped, li, at..end) {
                out.push((run, Rect::new(lx + x0, ly, x1 - x0, l.height)));
            }
        }
        at = end;
    }
    out
}

/// Paints what is in `view` (from its top to its bottom, where the paragraphs' block is at `cx` and
/// `top`) of paragraphs and of what is behind their text, from back to front: the backgrounds of inline
/// code, `marks`, and the text with its lines. A mark on code shows, though the background of code lets
/// nothing through.
pub(crate) fn paint_paras<M: Marked>(
    paras: &[ParaBox],
    marks: &Marks<'_, M>,
    cx: Lu,
    top: Lu,
    view: Range<Lu>,
    painter: &mut dyn Painter,
    stats: &mut PaintStats,
) {
    let view = view.start - top..view.end - top;
    let seen: Vec<(&ParaBox, Range<usize>)> = (paras.iter())
        .map(|p| (p, lines_in(p, view.clone())))
        .filter(|(_, lines)| !lines.is_empty())
        .collect();
    let mut quad = |r: Rect, color: Color| {
        painter.quad(r.offset(cx, top), color);
        stats.quads += 1;
    };
    for (p, lines) in &seen {
        for li in lines.clone() {
            for (run, r) in run_rects(p, li, |run| run.background.is_some()) {
                if let Some(bg) = run.background {
                    quad(r, bg);
                }
            }
        }
    }
    for (r, color) in &marks.behind {
        quad(*r, *color);
    }
    for (p, lines) in &seen {
        for (r, color) in marks.on(p, lines.clone()) {
            quad(r, color);
        }
    }
    for (p, lines) in seen {
        paint_para(p, cx, top, lines, painter, stats);
    }
}

/// Paints `lines` of a paragraph's text, underlined and struck through where it is.
fn paint_para(
    p: &ParaBox,
    cx: Lu,
    top: Lu,
    lines: Range<usize>,
    painter: &mut dyn Painter,
    stats: &mut PaintStats,
) {
    let clip = p.clip.map(|c| c.offset(cx, top));
    for li in lines {
        let l = &p.lines.lines[li];
        stats.lines += 1;
        let lx = cx + p.x + p.line_x(li);
        let baseline = top + p.y + l.top + l.baseline;
        for (run, r) in run_rects(p, li, |run| run.underline || run.strike) {
            let r = r.offset(cx, top);
            let thick = p.underline.width;
            if run.underline {
                let y = baseline + p.underline.offset;
                painter.quad(Rect::new(r.x, y, r.w, thick), run.color);
                stats.quads += 1;
            }
            if run.strike {
                let y = baseline - l.baseline / 3;
                painter.quad(Rect::new(r.x, y, r.w, thick), run.color);
                stats.quads += 1;
            }
        }
        for i in l.glyphs.start as usize..l.glyphs.end as usize {
            let g = &p.shaped.glyphs[i];
            let x = lx + Lu(i64::from(p.lines.x[i]));
            if let Some(c) = clip
                && (x < c.x || x + Lu(i64::from(p.lines.advance[i])) > c.right())
            {
                continue;
            }
            let color = p
                .paint_at(g.cluster)
                .map_or(Color(0x0000_00FF), |r| r.color);
            let size = p.shaped.styles[g.style as usize].style.size;
            painter.glyph(
                x + Lu(i64::from(g.x_offset)),
                baseline - Lu(i64::from(g.y_offset)),
                g,
                size,
                color,
            );
            stats.glyphs += 1;
        }
    }
}

/// Re-exported for the element: a granularity from a click count.
pub fn granularity_for_clicks(count: usize) -> Granularity {
    Granularity::from_clicks(count)
}
