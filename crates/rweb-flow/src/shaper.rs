//! Shaping behind the [`Shaper`] trait, and the two-tier cache every shaper feeds.
//!
//! # The trait
//!
//! A [`Shaper`] resolves the theme's [`FontSpec`]s to [`FontKey`]s, reports font metrics, and
//! shapes one run of text in one style and one direction into glyphs. Everything above a run
//! (splitting a paragraph at hard breaks, style runs and bidirectional levels; line breaking;
//! positioning) is shared code in [`crate::paragraph`], so two shapers differ only in which
//! glyphs and advances they produce:
//!
//! - [`HarfRustShaper`] (feature `harfrust`, default): pure Rust over HarfRust, fonts loaded
//!   from bytes. Used by tests, benches and anything headless; builds for wasm32.
//! - `GpuiShaper` (feature `gpui`): GPUI's own text system, so the glyph ids and font ids are
//!   the ones GPUI rasterizes and paints (including its font fallback).
//!
//! # The cache
//!
//! [`ShapeCache`] holds both tiers in one least-recently-used list with one byte budget
//! (16 MiB by default):
//!
//! - **Tier 1**, keyed by [`ParaKey`] (BLAKE3 of the paragraph's text and of every style run's
//!   length, font and size): the width-independent result of shaping it
//!   ([`ShapedParagraph`]: glyphs, clusters, advances, break opportunities, grapheme starts,
//!   bidi levels, intrinsic widths).
//! - **Tier 2**, keyed by the tier-1 key plus [`BreakParams`] (the column width quantized to
//!   whole pixels, the tab stop, the line height): the line breaks and glyph positions at that
//!   width ([`ParagraphLines`]).
//!
//! A resize misses tier 2 and hits tier 1: only line breaking is redone. Theme changes reach the
//! keys (fonts and sizes are in the tier-1 key, line height and tabs in the tier-2 one); a change
//! of the shaper's fonts ([`Shaper::generation`]) clears the cache. Eviction is decided in one
//! place (the cache's private `insert`), and each entry is charged what it holds: its vectors'
//! capacities, its own size and its share of the map and the recency index.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::paragraph::{ParagraphLines, ShapedParagraph};
use crate::theme::FontSpec;
use crate::units::Lu;

#[cfg(feature = "harfrust")]
mod harfrust_shaper;
#[cfg(feature = "harfrust")]
pub use harfrust_shaper::{FontError, HarfRustShaper};

/// A font as a shaper resolved it. Shaper-specific: only meaningful to the shaper that made it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FontKey(pub u32);

/// A font at a size: what one run of text is shaped in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextStyle {
    /// The font.
    pub font: FontKey,
    /// The size (the em).
    pub size: Lu,
}

/// The direction of a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    /// Left to right.
    Ltr,
    /// Right to left.
    Rtl,
}

/// One glyph out of a shaper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShapedGlyph {
    /// The glyph id in `font`.
    pub id: u32,
    /// The font the glyph is from, as the painter knows it (after fallback).
    pub font: u32,
    /// The byte offset in the run's text of the cluster this glyph belongs to.
    pub cluster: u32,
    /// The advance.
    pub advance: Lu,
    /// Horizontal offset from the pen position.
    pub x_offset: Lu,
    /// Vertical offset from the baseline (up is positive).
    pub y_offset: Lu,
    /// A colour (emoji) glyph.
    pub emoji: bool,
}

/// Vertical metrics of a font at a size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FontMetrics {
    /// Above the baseline.
    pub ascent: Lu,
    /// Below the baseline (positive).
    pub descent: Lu,
    /// The font's recommended gap between lines.
    pub line_gap: Lu,
}

/// Shapes runs of text. See the module documentation.
pub trait Shaper {
    /// A short name, for reports.
    fn name(&self) -> &'static str;

    /// The font for `spec` (the closest the shaper has).
    fn resolve_font(&mut self, spec: &FontSpec) -> FontKey;

    /// The vertical metrics of `font` at `size`.
    fn metrics(&mut self, font: FontKey, size: Lu) -> FontMetrics;

    /// Shapes `text` (no line breaks in it) in `style` and `direction`, appending the glyphs
    /// to `out` in visual order, left to right. Clusters are byte offsets into `text`.
    fn shape_run(
        &mut self,
        text: &str,
        style: TextStyle,
        direction: Direction,
        out: &mut Vec<ShapedGlyph>,
    );

    /// Changes whenever the fonts behind earlier results change (a font was added, the
    /// platform's fonts changed): cached shaping from another generation is discarded.
    fn generation(&self) -> u64 {
        0
    }
}

/// The tier-1 key: a paragraph's text and style runs. See the module documentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ParaKey(pub [u8; 16]);

/// How a paragraph is broken into lines: the tier-2 key's second half.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BreakParams {
    /// The column width in whole pixels (the width breaking uses is exactly this), or `None`
    /// for no wrapping.
    pub width_px: Option<u32>,
    /// The distance between tab stops.
    pub tab: Lu,
    /// Line height as a percentage of the font size.
    pub line_height_percent: u16,
}

impl BreakParams {
    /// Breaking at `width` (rounded down to whole pixels).
    pub fn wrap(width: Lu, tab: Lu, line_height_percent: u16) -> Self {
        Self {
            width_px: Some(width.floor_px().clamp(0, i64::from(u32::MAX)) as u32),
            tab,
            line_height_percent,
        }
    }

    /// No wrapping.
    pub fn no_wrap(tab: Lu, line_height_percent: u16) -> Self {
        Self {
            width_px: None,
            tab,
            line_height_percent,
        }
    }

    /// The width breaking uses.
    pub fn limit(&self) -> Lu {
        self.width_px
            .map_or(Lu::MAX, |w| Lu::whole_px(i64::from(w)))
    }
}

/// A cache key: one of the two tiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CacheKey {
    /// Tier 1.
    Shaped(ParaKey),
    /// Tier 2.
    Lines(ParaKey, BreakParams),
}

#[derive(Clone, Debug)]
enum CacheValue {
    Shaped(Arc<ShapedParagraph>),
    Lines(Arc<ParagraphLines>),
}

#[derive(Debug)]
struct Slot {
    value: CacheValue,
    bytes: usize,
    tick: u64,
}

/// Counters of a [`ShapeCache`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// Tier-1 lookups that found an entry.
    pub shaped_hits: u64,
    /// Tier-1 lookups that did not (each is one paragraph shaped).
    pub shaped_misses: u64,
    /// Tier-2 lookups that found an entry.
    pub lines_hits: u64,
    /// Tier-2 lookups that did not (each is one paragraph broken into lines).
    pub lines_misses: u64,
    /// Entries evicted to stay in budget.
    pub evictions: u64,
    /// Times the whole cache was dropped because the shaper's fonts changed.
    pub invalidations: u64,
    /// Tier-1 entries held.
    pub shaped_entries: usize,
    /// Tier-2 entries held.
    pub lines_entries: usize,
    /// Bytes held (see [`ShapeCache`]).
    pub bytes: usize,
}

/// The default budget: 16 MiB.
pub const DEFAULT_CACHE_BUDGET: usize = 16 << 20;

/// Both cache tiers in one byte-budgeted LRU. See the module documentation.
#[derive(Debug)]
pub struct ShapeCache {
    budget: usize,
    map: HashMap<CacheKey, Slot>,
    /// Recency: tick to key, oldest first.
    order: BTreeMap<u64, CacheKey>,
    tick: u64,
    generation: u64,
    stats: CacheStats,
}

/// What a map entry and its recency entry cost beyond the value itself: the key and slot in
/// the hash table (with its control byte and the load factor of 7/8), and a `BTreeMap` entry.
fn entry_overhead() -> usize {
    let table = (core::mem::size_of::<(CacheKey, Slot)>() + 1) * 8 / 7;
    let order = core::mem::size_of::<(u64, CacheKey)>() * 3 / 2;
    table + order
}

impl Default for ShapeCache {
    fn default() -> Self {
        Self::new(DEFAULT_CACHE_BUDGET)
    }
}

impl ShapeCache {
    /// An empty cache holding at most `budget` bytes.
    pub fn new(budget: usize) -> Self {
        Self {
            budget,
            map: HashMap::new(),
            order: BTreeMap::new(),
            tick: 0,
            generation: 0,
            stats: CacheStats::default(),
        }
    }

    /// The budget in bytes.
    pub fn budget(&self) -> usize {
        self.budget
    }

    /// Changes the budget, evicting to it.
    pub fn set_budget(&mut self, budget: usize) {
        self.budget = budget;
        self.evict(None);
    }

    /// The counters.
    pub fn stats(&self) -> CacheStats {
        let mut s = self.stats;
        s.shaped_entries = self
            .map
            .keys()
            .filter(|k| matches!(k, CacheKey::Shaped(_)))
            .count();
        s.lines_entries = self.map.len() - s.shaped_entries;
        s
    }

    /// Drops every entry when `generation` differs from the one the entries were made in.
    pub fn check_generation(&mut self, generation: u64) {
        if generation != self.generation {
            self.generation = generation;
            if !self.map.is_empty() {
                self.stats.invalidations += 1;
            }
            self.clear();
        }
    }

    /// Drops every entry (the counters stay).
    pub fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
        self.stats.bytes = 0;
    }

    fn touch(&mut self, key: &CacheKey) -> Option<&Slot> {
        self.tick += 1;
        let tick = self.tick;
        let slot = self.map.get_mut(key)?;
        self.order.remove(&slot.tick);
        slot.tick = tick;
        self.order.insert(tick, *key);
        Some(slot)
    }

    /// A tier-1 entry, counted as a hit or a miss.
    pub fn shaped(&mut self, key: ParaKey) -> Option<Arc<ShapedParagraph>> {
        let found = match self.touch(&CacheKey::Shaped(key)).map(|s| &s.value) {
            Some(CacheValue::Shaped(v)) => Some(v.clone()),
            _ => None,
        };
        if found.is_some() {
            self.stats.shaped_hits += 1;
        } else {
            self.stats.shaped_misses += 1;
        }
        found
    }

    /// A tier-2 entry, counted as a hit or a miss.
    pub fn lines(&mut self, key: ParaKey, params: BreakParams) -> Option<Arc<ParagraphLines>> {
        let found = match self.touch(&CacheKey::Lines(key, params)).map(|s| &s.value) {
            Some(CacheValue::Lines(v)) => Some(v.clone()),
            _ => None,
        };
        if found.is_some() {
            self.stats.lines_hits += 1;
        } else {
            self.stats.lines_misses += 1;
        }
        found
    }

    /// Stores a tier-1 entry.
    pub fn insert_shaped(&mut self, key: ParaKey, value: Arc<ShapedParagraph>) {
        let bytes = value.heap_bytes() + entry_overhead();
        self.insert(CacheKey::Shaped(key), CacheValue::Shaped(value), bytes);
    }

    /// Stores a tier-2 entry.
    pub fn insert_lines(&mut self, key: ParaKey, params: BreakParams, value: Arc<ParagraphLines>) {
        let bytes = value.heap_bytes() + entry_overhead();
        self.insert(
            CacheKey::Lines(key, params),
            CacheValue::Lines(value),
            bytes,
        );
    }

    /// The one place entries come in and go out: insert, then evict least recently used
    /// entries (never the one just inserted) until the budget holds.
    fn insert(&mut self, key: CacheKey, value: CacheValue, bytes: usize) {
        self.tick += 1;
        let tick = self.tick;
        if let Some(old) = self.map.insert(key, Slot { value, bytes, tick }) {
            self.order.remove(&old.tick);
            self.stats.bytes -= old.bytes;
        }
        self.order.insert(tick, key);
        self.stats.bytes += bytes;
        self.evict(Some(key));
    }

    fn evict(&mut self, keep: Option<CacheKey>) {
        while self.stats.bytes > self.budget {
            let Some((&tick, &key)) = self.order.iter().find(|(_, k)| Some(**k) != keep) else {
                break;
            };
            self.order.remove(&tick);
            if let Some(slot) = self.map.remove(&key) {
                self.stats.bytes -= slot.bytes;
                self.stats.evictions += 1;
            }
        }
    }
}
