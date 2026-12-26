//! One text outside a document: a paragraph or heading an interactive page draws, shaped,
//! broken and painted as a document's are.
//!
//! [`StyledText`] is the text and its runs; [`TextFlow`] lays it out in a column, with the
//! theme it is given, through the shaping and line caches a document uses
//! ([`ShapeCache`]); [`TextLayout`] says where its lines and runs are and paints it. The whole
//! text is one flow: a line breaks where the text may break (UAX #14), wherever its runs begin
//! and end.

use core::ops::Range;
use std::collections::HashMap;

use crate::flat::{InlineRun, Segment, SegmentKind};
use crate::flow::{Marks, PaintStats, Painter, block_rects, line_below, line_with, paint_paras};
use crate::layout::{Align, BlockLayout, Fonts, ImageSizes, LayoutEnv, ParaBox};
use crate::shaper::{ShapeCache, Shaper};
use crate::theme::{Colors, FontSpec, Theme};
use crate::units::{Lu, Rect};

/// A text and the runs that cover it. See the module documentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StyledText {
    text: String,
    segment: Segment,
}

impl StyledText {
    /// A paragraph, or a heading of level `heading` (1 to 6), of `runs`: each its text and its
    /// [`style`](crate::flat::style) flags.
    pub fn new<'a>(heading: Option<u8>, runs: impl IntoIterator<Item = (&'a str, u8)>) -> Self {
        let mut text = String::new();
        let mut inline = Vec::new();
        for (t, style) in runs {
            text.push_str(t);
            inline.push(InlineRun {
                len: t.len() as u32,
                style,
                link: None,
            });
        }
        let range = 0..text.len() as u32;
        Self {
            text,
            segment: Segment {
                range,
                kind: heading.map_or(SegmentKind::Paragraph, SegmentKind::Heading),
                containers: Vec::new(),
                marker: None,
                runs: inline,
            },
        }
    }

    /// The text: its runs', one after the other.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The bytes of the text run `index` covers.
    pub fn run(&self, index: usize) -> Range<u32> {
        let runs = &self.segment.runs;
        let start = runs.iter().take(index).map(|r| r.len).sum();
        start..start + runs.get(index).map_or(0, |r| r.len)
    }
}

/// Lays texts out: a shaper, its caches and the fonts it resolved. One for all the texts of a
/// page, kept across frames, so a text that did not change is not shaped again.
#[derive(Debug)]
pub struct TextFlow<S: Shaper> {
    shaper: S,
    cache: ShapeCache,
    fonts: HashMap<(FontSpec, FontSpec), Fonts>,
}

impl<S: Shaper> TextFlow<S> {
    /// With `shaper`, and caches of the default budget.
    pub fn new(shaper: S) -> Self {
        Self {
            shaper,
            cache: ShapeCache::default(),
            fonts: HashMap::new(),
        }
    }

    /// The caches (their counters, for tests and devtools).
    pub fn cache(&self) -> &ShapeCache {
        &self.cache
    }

    /// Lays `text` out with `theme` (its fonts, sizes, line height and colours; its spacing
    /// belongs to documents), its lines broken to fit `width` (`None`: only where the text
    /// itself breaks).
    pub fn layout(&mut self, text: &StyledText, theme: &Theme, width: Option<Lu>) -> TextLayout {
        let fonts = match self
            .fonts
            .entry((theme.body_font.clone(), theme.mono_font.clone()))
        {
            std::collections::hash_map::Entry::Occupied(e) => *e.get(),
            std::collections::hash_map::Entry::Vacant(e) => {
                *e.insert(Fonts::resolve(&mut self.shaper, theme))
            }
        };
        let mut env = LayoutEnv {
            shaper: &mut self.shaper,
            cache: &mut self.cache,
            theme,
            fonts: &fonts,
            images: &ImageSizes::new(),
        };
        let mut para = env.para(
            &text.segment,
            0,
            &text.text,
            Lu::ZERO,
            Lu::ZERO,
            width.unwrap_or(Lu::MAX),
            Align::Start,
            width.is_some(),
        );
        if width.is_none() {
            para.width = para.shaped.max_width;
        }
        let height = para.height();
        TextLayout {
            block: BlockLayout {
                height,
                paras: vec![para],
                ..BlockLayout::default()
            },
        }
    }
}

/// A text laid out: where its lines and its runs are, from its top left.
#[derive(Clone, Debug)]
pub struct TextLayout {
    block: BlockLayout,
}

impl TextLayout {
    fn para(&self) -> &ParaBox {
        &self.block.paras[0]
    }

    /// Its height.
    pub fn height(&self) -> Lu {
        self.block.height
    }

    /// The width of its widest line.
    pub fn width(&self) -> Lu {
        self.para().lines.width
    }

    /// The narrowest it can be without a word past its edge.
    pub fn min_width(&self) -> Lu {
        self.para().shaped.min_width
    }

    /// The bytes of the text on each line, top to bottom.
    pub fn lines(&self) -> impl Iterator<Item = Range<u32>> {
        self.para().lines.lines.iter().map(|l| l.bytes.clone())
    }

    /// Where bytes `range` of the text are: a rectangle per line they are on (more where the
    /// text turns direction). A range that goes past the text's end is nowhere.
    pub fn rects(&self, range: Range<u32>) -> Vec<Rect> {
        if range.end > self.para().shaped.text_len {
            return Vec::new();
        }
        block_rects(&self.block, range)
    }

    /// The first line that begins at height `y` or below: the byte of the text it begins with, and its
    /// top. None where there is none.
    pub fn line_below(&self, y: Lu) -> Option<(u32, Lu)> {
        let line = line_below(self.para(), y)?;
        Some((line.bytes.start, self.para().y + line.top))
    }

    /// Between which heights the line with byte `byte` of the text is, wherever on it that is; the last one for
    /// a byte past the text's end.
    pub fn line_with(&self, byte: u32) -> Option<Range<Lu>> {
        let line = line_with(self.para(), byte)?;
        let top = self.para().y + line.top;
        Some(top..top + line.height)
    }

    /// Paints what is between the heights `view` of it, its top left at the painter's origin, with
    /// `found` (bytes of the text) marked in `colors` as a document's matches are, the one at `current` as
    /// the current match: behind the text and over the background of its code. They begin in the order they
    /// are in, and end in it too: none lies within another. A range that goes past the text's end marks
    /// nothing.
    pub fn paint(
        &self,
        found: &[Range<u32>],
        current: Option<usize>,
        colors: &Colors,
        view: Range<Lu>,
        painter: &mut dyn Painter,
    ) -> PaintStats {
        let mut stats = PaintStats::default();
        let end = self.para().shaped.text_len;
        let marks = Marks {
            found: &found[..found.partition_point(|range| range.end <= end)],
            current,
            selected: None,
            colors,
            behind: Vec::new(),
        };
        paint_paras(
            &self.block.paras,
            &marks,
            Lu::ZERO,
            Lu::ZERO,
            view,
            painter,
            &mut stats,
        );
        stats
    }
}
