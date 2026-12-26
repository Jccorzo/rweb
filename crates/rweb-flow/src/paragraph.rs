//! Paragraphs: shaping a styled paragraph once (tier 1), breaking it into lines at a width
//! (tier 2), and finding positions in the result.
//!
//! [`shape_paragraph`] splits the text at mandatory breaks (`\n`, `\r`, VT, FF, NEL, U+2028,
//! U+2029), then at style-run and bidi-level boundaries, shapes each piece with the
//! [`Shaper`], and records per glyph whether a line may break before it (UAX #14 line break
//! opportunities, from `icu_segmenter`), whether it starts a grapheme cluster (UAX #29),
//! whether it is white space or a tab, and its embedding level (UAX #9, from `unicode-bidi`).
//! Glyphs are stored in logical order (right-to-left runs reversed after shaping).
//!
//! [`break_paragraph`] breaks greedily at those opportunities: white space at the end of a line
//! hangs (it does not count against the width); a word longer than the line breaks at the last
//! grapheme boundary that fits (at least one grapheme per line); tabs advance to the next tab
//! stop. Each line's runs are then put in visual order (UAX #9 rule L2: reversing runs at each
//! level from the highest down to the lowest odd one) and every glyph gets its `x`.

use core::ops::Range;

use icu_segmenter::options::LineBreakOptions;
use icu_segmenter::{GraphemeClusterSegmenter, LineSegmenter};
use unicode_bidi::{BidiClass, BidiInfo, bidi_class};

use crate::shaper::{BreakParams, Direction, FontMetrics, ParaKey, ShapedGlyph, Shaper, TextStyle};
use crate::units::Lu;

/// A run of a paragraph's text in one style.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StyleRun {
    /// Bytes of text this run covers.
    pub len: u32,
    /// Its style.
    pub style: TextStyle,
}

/// A line may break before this glyph.
pub(crate) const BREAK_BEFORE: u8 = 1;
/// This glyph starts a grapheme cluster.
pub(crate) const GRAPHEME_START: u8 = 2;
/// White space (hangs at the end of a line).
pub(crate) const SPACE: u8 = 4;
/// A tab.
pub(crate) const TAB: u8 = 8;
/// A colour glyph.
pub(crate) const EMOJI: u8 = 16;
/// The first glyph of its cluster in logical order.
pub(crate) const CLUSTER_START: u8 = 32;

/// One glyph of a shaped paragraph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glyph {
    /// The glyph id.
    pub id: u32,
    /// The font, as the painter knows it.
    pub font: u32,
    /// Byte offset of its cluster in the paragraph's text.
    pub cluster: u32,
    /// The advance (layout units).
    pub advance: i32,
    /// Horizontal offset (layout units).
    pub x_offset: i32,
    /// Vertical offset, up (layout units).
    pub y_offset: i32,
    /// Index into [`ShapedParagraph::styles`].
    pub style: u16,
    /// Bidi embedding level.
    pub level: u8,
    /// Flags (`BREAK_BEFORE`, `GRAPHEME_START`, `SPACE`, `TAB`, `EMOJI`, `CLUSTER_START`).
    pub flags: u8,
}

impl Glyph {
    /// Whether it is a colour glyph.
    pub fn is_emoji(&self) -> bool {
        self.flags & EMOJI != 0
    }

    fn is(&self, flag: u8) -> bool {
        self.flags & flag != 0
    }
}

/// A stretch of a paragraph between mandatory breaks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HardLine {
    /// Its bytes (without the break character).
    pub bytes: Range<u32>,
    /// Its glyphs.
    pub glyphs: Range<u32>,
}

/// A style the paragraph uses, with its font's metrics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StyleInfo {
    /// The style.
    pub style: TextStyle,
    /// Its font's metrics at its size.
    pub metrics: FontMetrics,
}

/// Tier 1: a paragraph shaped, independent of width. See the module documentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShapedParagraph {
    /// Glyphs in logical order.
    pub glyphs: Vec<Glyph>,
    /// The hard lines.
    pub hard_lines: Vec<HardLine>,
    /// Styles; index 0 is the base style (empty lines take its height).
    pub styles: Vec<StyleInfo>,
    /// The text's length in bytes.
    pub text_len: u32,
    /// Whether the paragraph's base direction is right to left.
    pub rtl: bool,
    /// The widest unbreakable piece (the narrowest the paragraph can be without overflow).
    pub min_width: Lu,
    /// The widest hard line (the width it takes unwrapped).
    pub max_width: Lu,
}

impl ShapedParagraph {
    /// Bytes this value holds (itself and its vectors' capacities).
    pub fn heap_bytes(&self) -> usize {
        core::mem::size_of::<Self>()
            + self.glyphs.capacity() * core::mem::size_of::<Glyph>()
            + self.hard_lines.capacity() * core::mem::size_of::<HardLine>()
            + self.styles.capacity() * core::mem::size_of::<StyleInfo>()
    }

    /// The byte offset where the cluster of glyph `i` ends.
    fn cluster_end(&self, i: usize, limit: u32) -> u32 {
        let c = self.glyphs[i].cluster;
        self.glyphs[i + 1..]
            .iter()
            .map(|g| g.cluster)
            .find(|&n| n > c)
            .map_or(limit, |n| n.min(limit))
    }
}

/// The tier-1 key of a paragraph: BLAKE3 of its text, its style runs and its base style.
pub fn para_key(text: &str, runs: &[StyleRun], base: TextStyle) -> ParaKey {
    let mut h = blake3::Hasher::new();
    h.update(&(text.len() as u64).to_le_bytes());
    h.update(text.as_bytes());
    let style = |s: TextStyle, h: &mut blake3::Hasher| {
        h.update(&s.font.0.to_le_bytes());
        h.update(&s.size.0.to_le_bytes());
    };
    style(base, &mut h);
    for r in runs {
        h.update(&r.len.to_le_bytes());
        style(r.style, &mut h);
    }
    let mut key = [0u8; 16];
    key.copy_from_slice(&h.finalize().as_bytes()[..16]);
    ParaKey(key)
}

/// Whether `c` ends a line wherever it is (UAX #14 classes BK, CR, LF, NL).
pub fn is_mandatory_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
}

fn is_hanging_space(c: char) -> bool {
    c.is_whitespace() && !matches!(c, '\u{A0}' | '\u{2007}' | '\u{202F}')
}

fn needs_bidi(text: &str) -> bool {
    text.chars().any(|c| {
        (c as u32) >= 0x0590
            && matches!(
                bidi_class(c),
                BidiClass::R
                    | BidiClass::AL
                    | BidiClass::AN
                    | BidiClass::RLE
                    | BidiClass::RLO
                    | BidiClass::RLI
            )
    })
}

/// Shapes a paragraph: `runs` cover `text` (a shortfall is filled with the last run's style,
/// an excess ignored); `base` is the style of empty lines. See the module documentation.
pub fn shape_paragraph<S: Shaper + ?Sized>(
    shaper: &mut S,
    text: &str,
    runs: &[StyleRun],
    base: TextStyle,
) -> ShapedParagraph {
    // Styles, and the style index of every run, made to cover the text exactly.
    let mut styles: Vec<StyleInfo> = Vec::new();
    let style_index = |s: TextStyle, styles: &mut Vec<StyleInfo>, shaper: &mut S| -> u16 {
        if let Some(i) = styles.iter().position(|x| x.style == s) {
            return i as u16;
        }
        styles.push(StyleInfo {
            style: s,
            metrics: shaper.metrics(s.font, s.size),
        });
        (styles.len() - 1) as u16
    };
    style_index(base, &mut styles, shaper);
    let mut spans: Vec<(Range<usize>, u16)> = Vec::new();
    let mut at = 0usize;
    for r in runs {
        if at >= text.len() {
            break;
        }
        let end = (at + r.len as usize).min(text.len());
        if end > at {
            let s = style_index(r.style, &mut styles, shaper);
            spans.push((at..end, s));
        }
        at = end;
    }
    if at < text.len() {
        let s = spans.last().map_or(0, |(_, s)| *s);
        spans.push((at..text.len(), s));
    }

    let bidi = needs_bidi(text).then(|| BidiInfo::new(text, None));
    let rtl = bidi
        .as_ref()
        .and_then(|b| b.paragraphs.first())
        .is_some_and(|p| p.level.is_rtl());
    let level_at = |i: usize| -> u8 { bidi.as_ref().map_or(0, |b| b.levels[i].number()) };

    let line_segmenter = LineSegmenter::new_for_non_complex_scripts(LineBreakOptions::default());
    let grapheme_segmenter = GraphemeClusterSegmenter::new();

    let mut glyphs: Vec<Glyph> = Vec::with_capacity(text.len());
    let mut hard_lines = Vec::new();
    let mut scratch: Vec<ShapedGlyph> = Vec::new();
    let mut byte_flags: Vec<u8> = Vec::new();

    let mut line_start = 0usize;
    let mut chars = text.char_indices().peekable();
    loop {
        // Find the end of this hard line and the start of the next.
        let mut line_end = text.len();
        let mut next_start = None;
        while let Some(&(i, c)) = chars.peek() {
            chars.next();
            if is_mandatory_break(c) {
                line_end = i;
                let mut n = i + c.len_utf8();
                if c == '\r' && text.as_bytes().get(n) == Some(&b'\n') {
                    chars.next();
                    n += 1;
                }
                next_start = Some(n);
                break;
            }
        }
        let glyph_start = glyphs.len() as u32;
        let line_text = &text[line_start..line_end];

        // Break opportunities and grapheme starts, by byte of this line.
        byte_flags.clear();
        byte_flags.resize(line_text.len() + 1, 0);
        for p in line_segmenter.segment_str(line_text) {
            if p > 0 && p < line_text.len() {
                byte_flags[p] |= BREAK_BEFORE;
            }
        }
        for p in grapheme_segmenter.segment_str(line_text) {
            byte_flags[p] |= GRAPHEME_START;
        }

        // Items: maximal pieces with one style and one level.
        let mut item_start = line_start;
        let mut span_ix = spans.partition_point(|(r, _)| r.end <= line_start);
        while item_start < line_end {
            let (span_range, style) = spans[span_ix].clone();
            let level = level_at(item_start);
            let mut item_end = span_range.end.min(line_end);
            if bidi.is_some()
                && let Some((off, _)) = text[item_start..item_end]
                    .char_indices()
                    .find(|(off, _)| level_at(item_start + off) != level)
            {
                item_end = item_start + off;
            }
            let piece = &text[item_start..item_end];
            let dir = if level % 2 == 1 {
                Direction::Rtl
            } else {
                Direction::Ltr
            };
            scratch.clear();
            shaper.shape_run(piece, styles[style as usize].style, dir, &mut scratch);
            if dir == Direction::Rtl {
                scratch.reverse();
            }
            let mut prev_cluster = None;
            for g in &scratch {
                let cluster = (item_start as u32 + g.cluster).min(item_end as u32);
                let local = cluster as usize - line_start;
                let first = prev_cluster != Some(cluster);
                prev_cluster = Some(cluster);
                let c = text[cluster as usize..].chars().next().unwrap_or(' ');
                let mut flags = 0;
                if first {
                    flags |= CLUSTER_START
                        | (byte_flags.get(local).copied().unwrap_or(0)
                            & (BREAK_BEFORE | GRAPHEME_START));
                }
                if is_hanging_space(c) {
                    flags |= SPACE;
                }
                if c == '\t' {
                    flags |= TAB;
                }
                if g.emoji {
                    flags |= EMOJI;
                }
                glyphs.push(Glyph {
                    id: g.id,
                    font: g.font,
                    cluster,
                    advance: g.advance.0.clamp(i32::MIN.into(), i32::MAX.into()) as i32,
                    x_offset: g.x_offset.0 as i32,
                    y_offset: g.y_offset.0 as i32,
                    style,
                    level,
                    flags,
                });
            }
            item_start = item_end;
            if item_start >= span_range.end {
                span_ix += 1;
            }
        }
        hard_lines.push(HardLine {
            bytes: line_start as u32..line_end as u32,
            glyphs: glyph_start..glyphs.len() as u32,
        });
        match next_start {
            Some(n) => line_start = n,
            None => break,
        }
    }

    // Intrinsic widths.
    let mut min_width = 0i64;
    let mut max_width = 0i64;
    for hl in &hard_lines {
        let mut line = 0i64;
        let mut word = 0i64;
        let mut word_trailing = 0i64;
        let mut line_trailing = 0i64;
        for g in &glyphs[hl.glyphs.start as usize..hl.glyphs.end as usize] {
            if g.is(BREAK_BEFORE) {
                min_width = min_width.max(word - word_trailing);
                word = 0;
                word_trailing = 0;
            }
            let a = i64::from(g.advance);
            word += a;
            line += a;
            if g.is(SPACE) {
                word_trailing += a;
                line_trailing += a;
            } else {
                word_trailing = 0;
                line_trailing = 0;
            }
        }
        min_width = min_width.max(word - word_trailing);
        max_width = max_width.max(line - line_trailing);
    }

    ShapedParagraph {
        glyphs,
        hard_lines,
        styles,
        text_len: text.len() as u32,
        rtl,
        min_width: Lu(min_width),
        max_width: Lu(max_width),
    }
}

/// One line of a broken paragraph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// Its bytes in the paragraph's text (without a mandatory break character).
    pub bytes: Range<u32>,
    /// Its glyphs (logical order).
    pub glyphs: Range<u32>,
    /// Its top, from the paragraph's top.
    pub top: Lu,
    /// Its baseline, from its top.
    pub baseline: Lu,
    /// Its height.
    pub height: Lu,
    /// Its width without hanging white space.
    pub width: Lu,
}

/// Tier 2: a paragraph broken into lines at one width. See the module documentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParagraphLines {
    /// The lines, top to bottom.
    pub lines: Vec<Line>,
    /// Per glyph: its pen position from its line's left edge.
    pub x: Vec<i32>,
    /// Per glyph: its advance on the line (a tab's depends on where it falls).
    pub advance: Vec<i32>,
    /// The total height.
    pub height: Lu,
    /// The widest line.
    pub width: Lu,
}

impl ParagraphLines {
    /// Bytes this value holds.
    pub fn heap_bytes(&self) -> usize {
        core::mem::size_of::<Self>()
            + self.lines.capacity() * core::mem::size_of::<Line>()
            + (self.x.capacity() + self.advance.capacity()) * core::mem::size_of::<i32>()
    }

    /// The line at `y` (clamped to the first and last).
    pub fn line_at_y(&self, y: Lu) -> usize {
        let i = self.lines.partition_point(|l| l.top + l.height <= y);
        i.min(self.lines.len().saturating_sub(1))
    }

    /// The line holding byte `offset` (a position at a line's end belongs to that line).
    pub fn line_of_offset(&self, offset: u32) -> usize {
        let i = self.lines.partition_point(|l| l.bytes.end < offset);
        i.min(self.lines.len().saturating_sub(1))
    }

    /// The byte offset nearest to `x` on line `line` (`x` from the line's left edge, after
    /// alignment).
    pub fn offset_at_x(&self, shaped: &ShapedParagraph, line: usize, x: Lu) -> u32 {
        let Some(l) = self.lines.get(line) else {
            return 0;
        };
        let x = x.0;
        let mut best: Option<(i64, u32)> = None;
        for i in l.glyphs.start as usize..l.glyphs.end as usize {
            let g = &shaped.glyphs[i];
            let gx = i64::from(self.x[i]);
            let adv = i64::from(self.advance[i]);
            let start = g.cluster.max(l.bytes.start);
            let end = shaped.cluster_end(i, l.bytes.end);
            let rtl = g.level % 2 == 1;
            let (left, right) = if rtl { (end, start) } else { (start, end) };
            for (edge, off) in [(gx, left), (gx + adv, right)] {
                let d = (edge - x).abs();
                if best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, off));
                }
            }
        }
        best.map_or(l.bytes.start, |(_, o)| o)
    }

    /// Horizontal extents (from the line's left edge) of the glyphs on `line` whose clusters
    /// intersect `range`, merged where they touch.
    pub fn x_ranges(
        &self,
        shaped: &ShapedParagraph,
        line: usize,
        range: Range<u32>,
    ) -> Vec<(Lu, Lu)> {
        self.x_ranges_where(shaped, line, |glyph| {
            glyph.start < range.end && glyph.end > range.start
        })
    }

    /// The same of the glyphs `wanted` says it of, which is asked with the bytes of each one's cluster:
    /// one walk over the line, however many parts of the text it is about.
    pub fn x_ranges_where(
        &self,
        shaped: &ShapedParagraph,
        line: usize,
        wanted: impl Fn(Range<u32>) -> bool,
    ) -> Vec<(Lu, Lu)> {
        let mut out: Vec<(i64, i64)> = Vec::new();
        let Some(l) = self.lines.get(line) else {
            return Vec::new();
        };
        for i in l.glyphs.start as usize..l.glyphs.end as usize {
            let start = shaped.glyphs[i].cluster;
            let end = shaped.cluster_end(i, l.bytes.end.max(start + 1));
            if wanted(start..end) {
                let x = i64::from(self.x[i]);
                out.push((x, x + i64::from(self.advance[i])));
            }
        }
        out.sort_unstable();
        let mut merged: Vec<(Lu, Lu)> = Vec::new();
        for (a, b) in out {
            match merged.last_mut() {
                Some(last) if a <= last.1.0 => last.1 = Lu(b.max(last.1.0)),
                _ => merged.push((Lu(a), Lu(b))),
            }
        }
        merged
    }

    /// The x of the caret before byte `offset` on its line.
    pub fn caret_x(&self, shaped: &ShapedParagraph, offset: u32) -> (usize, Lu) {
        let line = self.line_of_offset(offset);
        let Some(l) = self.lines.get(line) else {
            return (0, Lu::ZERO);
        };
        for i in l.glyphs.start as usize..l.glyphs.end as usize {
            let g = &shaped.glyphs[i];
            if g.cluster >= offset {
                let x = i64::from(self.x[i]);
                let rtl = g.level % 2 == 1;
                return (
                    line,
                    Lu(if rtl {
                        x + i64::from(self.advance[i])
                    } else {
                        x
                    }),
                );
            }
        }
        (line, l.width)
    }
}

/// Breaks a shaped paragraph into lines. See the module documentation.
pub fn break_paragraph(shaped: &ShapedParagraph, params: BreakParams) -> ParagraphLines {
    let limit = params.limit().0;
    let tab = params.tab.0.max(1);
    let lh = i64::from(params.line_height_percent);
    let glyphs = &shaped.glyphs;
    let mut lines: Vec<Line> = Vec::new();
    let mut xs = vec![0i32; glyphs.len()];
    let mut advs = vec![0i32; glyphs.len()];
    let tab_advance = |x: i64| -> i64 { (x / tab + 1) * tab - x };

    for hl in &shaped.hard_lines {
        let (gs, ge) = (hl.glyphs.start as usize, hl.glyphs.end as usize);
        if gs == ge {
            lines.push(Line {
                bytes: hl.bytes.clone(),
                glyphs: hl.glyphs.clone(),
                top: Lu::ZERO,
                baseline: Lu::ZERO,
                height: Lu::ZERO,
                width: Lu::ZERO,
            });
            continue;
        }
        let mut start = gs;
        while start < ge {
            let mut x = 0i64;
            let mut last_break: Option<usize> = None;
            let mut end = ge;
            let mut i = start;
            while i < ge {
                let g = &glyphs[i];
                if i > start && g.is(BREAK_BEFORE) {
                    last_break = Some(i);
                }
                let adv = if g.is(TAB) {
                    tab_advance(x)
                } else {
                    i64::from(g.advance)
                };
                if !g.is(SPACE) && i > start && x + adv > limit {
                    end = match last_break {
                        Some(b) if b > start => b,
                        _ => {
                            // An unbreakable piece wider than the line: break at the last
                            // grapheme boundary that fits, at least one grapheme per line.
                            match (start + 1..=i)
                                .rev()
                                .find(|&k| glyphs[k].is(GRAPHEME_START))
                            {
                                Some(k) => k,
                                None => (i + 1..ge)
                                    .find(|&k| glyphs[k].is(GRAPHEME_START))
                                    .unwrap_or(ge),
                            }
                        }
                    };
                    break;
                }
                x += adv;
                i += 1;
            }
            let byte_start = if start == gs {
                hl.bytes.start
            } else {
                glyphs[start].cluster
            };
            let byte_end = if end == ge {
                hl.bytes.end
            } else {
                glyphs[end].cluster
            };
            lines.push(Line {
                bytes: byte_start..byte_end,
                glyphs: start as u32..end as u32,
                top: Lu::ZERO,
                baseline: Lu::ZERO,
                height: Lu::ZERO,
                width: Lu::ZERO,
            });
            start = end;
        }
    }

    // Positions, metrics and stacking.
    let mut top = 0i64;
    let mut widest = 0i64;
    for line in &mut lines {
        let (gs, ge) = (line.glyphs.start as usize, line.glyphs.end as usize);
        // Vertical metrics: the tallest style on the line (the base style when empty).
        let mut above = 0i64;
        let mut below = 0i64;
        let mut measure = |s: &StyleInfo| {
            let a = s.metrics.ascent.0;
            let d = s.metrics.descent.0;
            let box_h = (s.style.size.0 * lh / 100).max(a + d);
            let half = (box_h - a - d) / 2;
            above = above.max(a + half);
            below = below.max(box_h - a - half);
        };
        if gs == ge {
            measure(&shaped.styles[0]);
        } else {
            let mut seen: u64 = 0;
            for g in &glyphs[gs..ge] {
                let bit = 1u64 << (g.style % 64);
                if seen & bit == 0 {
                    seen |= bit;
                    measure(&shaped.styles[g.style as usize]);
                }
            }
        }
        // Horizontal positions in visual order.
        let content_end = (gs..ge)
            .rev()
            .find(|&i| !glyphs[i].is(SPACE))
            .map_or(gs, |i| i + 1);
        let mut order: Vec<Range<usize>> = Vec::new();
        let uniform = glyphs[gs..ge].iter().all(|g| g.level == 0);
        if uniform {
            order.push(gs..ge);
        } else {
            // Runs of one level; hanging white space takes the paragraph's level (rule L1).
            let base = u8::from(shaped.rtl);
            let level = |i: usize| {
                if i >= content_end {
                    base
                } else {
                    glyphs[i].level
                }
            };
            let mut runs: Vec<(Range<usize>, u8)> = Vec::new();
            let mut s = gs;
            while s < ge {
                let l = level(s);
                let mut e = s + 1;
                while e < ge && level(e) == l {
                    e += 1;
                }
                runs.push((s..e, l));
                s = e;
            }
            let max = runs.iter().map(|r| r.1).max().unwrap_or(0);
            let min_odd = runs
                .iter()
                .map(|r| r.1)
                .filter(|l| l % 2 == 1)
                .min()
                .unwrap_or(max + 1);
            let mut lvl = max;
            while lvl >= min_odd && lvl > 0 {
                let mut i = 0;
                while i < runs.len() {
                    if runs[i].1 >= lvl {
                        let mut j = i;
                        while j < runs.len() && runs[j].1 >= lvl {
                            j += 1;
                        }
                        runs[i..j].reverse();
                        i = j;
                    } else {
                        i += 1;
                    }
                }
                lvl -= 1;
            }
            order = runs
                .into_iter()
                .map(|(r, l)| if l % 2 == 1 { r.end..r.start } else { r })
                .collect();
        }
        let mut x = 0i64;
        for run in order {
            let forward = run.start <= run.end;
            let idx: Box<dyn Iterator<Item = usize>> = if forward {
                Box::new(run)
            } else {
                Box::new((run.end..run.start).rev())
            };
            for i in idx {
                let g = &glyphs[i];
                let adv = if g.is(TAB) {
                    tab_advance(x)
                } else {
                    i64::from(g.advance)
                };
                xs[i] = x as i32;
                advs[i] = adv as i32;
                x += adv;
            }
        }
        let hanging: i64 = (content_end..ge).map(|i| i64::from(advs[i])).sum();
        let width = x - hanging;
        line.top = Lu(top);
        line.baseline = Lu(above);
        line.height = Lu(above + below);
        line.width = Lu(width);
        top += above + below;
        widest = widest.max(width);
    }

    ParagraphLines {
        lines,
        x: xs,
        advance: advs,
        height: Lu(top),
        width: Lu(widest),
    }
}
