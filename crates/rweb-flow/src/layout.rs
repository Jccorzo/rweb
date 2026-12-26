//! Block layout: a flattened block, a column width and the theme in; positioned paragraphs,
//! quads and image boxes out. Also the cheap height estimate for blocks that are not laid out.
//!
//! Every block kind is laid out here: headings and paragraphs; lists (markers right-aligned in
//! the indent, nested lists indented again, numbering from the list's start); quotations (an
//! indent and a bar per level); code blocks (a padded background, soft-wrapped or clipped per
//! [`CodeWrap`]); tables (column widths from each column's narrowest and widest content: the
//! widest when they fit, else the narrowest plus the remaining space shared in proportion to
//! how much each column can grow; where the longest words do not fit beside each other, those that
//! need the most room are broken, and only a table with too many columns for a few letters in each
//! is wider than the block, and clipped); images (a placeholder of the theme's height until
//! [`ImageSizes`] knows the size, then that size scaled down to the column); rules.
//!
//! Paragraphs go through the two-tier [`ShapeCache`]: tier 1 by text and styles, tier 2 by
//! width.

use std::collections::HashMap;
use std::sync::Arc;

use rweb::doc::Alignment;

use crate::flat::{Container, FlatBlock, InlineRun, Segment, SegmentKind, style};
use crate::paragraph::{
    ParagraphLines, ShapedParagraph, StyleRun, break_paragraph, para_key, shape_paragraph,
};
use crate::shaper::{BreakParams, FontKey, ParaKey, ShapeCache, Shaper, TextStyle};
use crate::theme::{CodeWrap, Color, Theme};
use crate::units::{Lu, Rect};

/// Known image sizes, by URL.
pub type ImageSizes = HashMap<String, (Lu, Lu)>;

/// The theme's eight fonts, resolved by a shaper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fonts {
    keys: [FontKey; 8],
}

impl Fonts {
    /// Resolves the body and code families in regular, bold, italic and bold italic.
    pub fn resolve<S: Shaper + ?Sized>(shaper: &mut S, theme: &Theme) -> Self {
        let mut keys = [FontKey(0); 8];
        for (i, k) in keys.iter_mut().enumerate() {
            let family = if i & 4 != 0 {
                &theme.mono_font
            } else {
                &theme.body_font
            };
            let weight = if i & 2 != 0 { 700 } else { family.weight };
            *k = shaper.resolve_font(&family.styled(weight, i & 1 != 0));
        }
        Self { keys }
    }

    /// The font for these attributes.
    pub fn get(&self, mono: bool, bold: bool, italic: bool) -> FontKey {
        self.keys[usize::from(mono) * 4 + usize::from(bold) * 2 + usize::from(italic)]
    }
}

/// Horizontal alignment of a paragraph's lines in its box.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Align {
    /// Left (right for a right-to-left paragraph).
    Start,
    /// Centered.
    Center,
    /// Right (left for a right-to-left paragraph).
    End,
}

/// Paint attributes of a byte range of a paragraph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaintRun {
    /// Where the run ends (paragraph bytes).
    pub end: u32,
    /// Text colour.
    pub color: Color,
    /// Underlined (links).
    pub underline: bool,
    /// Struck through.
    pub strike: bool,
    /// Background (inline code).
    pub background: Option<Color>,
}

/// Where the lines under and through a paragraph's text are, as its theme had it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Underline {
    /// How thick each is.
    pub width: Lu,
    /// How far below the baseline the one under it begins.
    pub offset: Lu,
}

impl Underline {
    fn of(theme: &Theme) -> Self {
        Self {
            width: theme.underline_width,
            offset: theme.underline_offset,
        }
    }
}

/// A positioned paragraph.
#[derive(Clone, Debug)]
pub struct ParaBox {
    /// The segment it shows, or `None` for decoration text (a list marker).
    pub segment: Option<u32>,
    /// Left of its box, from the block's left.
    pub x: Lu,
    /// Top, from the block's top.
    pub y: Lu,
    /// Its box's width (lines are aligned in it).
    pub width: Lu,
    /// Line alignment.
    pub align: Align,
    /// Where its byte 0 is in the block's text.
    pub base: u32,
    /// Tier 1.
    pub shaped: Arc<ShapedParagraph>,
    /// Tier 2.
    pub lines: Arc<ParagraphLines>,
    /// Paint attributes, by byte range.
    pub paint: Vec<PaintRun>,
    /// Where the lines under and through its text are.
    pub underline: Underline,
    /// Painting is clipped to this (block coordinates), if set.
    pub clip: Option<Rect>,
}

impl ParaBox {
    /// Its height.
    pub fn height(&self) -> Lu {
        self.lines.height
    }

    /// The left of line `line` in the box (alignment applied).
    pub fn line_x(&self, line: usize) -> Lu {
        let w = self.lines.lines.get(line).map_or(Lu::ZERO, |l| l.width);
        let free = (self.width - w).max(Lu::ZERO);
        let align = match (self.align, self.shaped.rtl) {
            (Align::Start, true) => Align::End,
            (Align::End, true) => Align::Start,
            (a, _) => a,
        };
        match align {
            Align::Start => Lu::ZERO,
            Align::Center => free / 2,
            Align::End => free,
        }
    }

    /// The paint run for paragraph byte `at`.
    pub fn paint_at(&self, at: u32) -> Option<&PaintRun> {
        let i = self.paint.partition_point(|r| r.end <= at);
        self.paint.get(i).or(self.paint.last())
    }
}

/// A laid-out block.
#[derive(Clone, Debug, Default)]
pub struct BlockLayout {
    /// Its height (the space below it included).
    pub height: Lu,
    /// Its paragraphs.
    pub paras: Vec<ParaBox>,
    /// Filled rectangles (backgrounds, bars, borders, rules, placeholders), block coordinates.
    pub quads: Vec<(Rect, Color)>,
    /// Image boxes and URLs, block coordinates.
    pub images: Vec<(Rect, String)>,
}

impl BlockLayout {
    /// Bytes this layout holds itself (shaping results are shared with the cache and counted
    /// there).
    pub fn heap_bytes(&self) -> usize {
        core::mem::size_of::<Self>()
            + self
                .paras
                .iter()
                .map(|p| {
                    core::mem::size_of::<ParaBox>()
                        + p.paint.capacity() * core::mem::size_of::<PaintRun>()
                })
                .sum::<usize>()
            + self.quads.capacity() * core::mem::size_of::<(Rect, Color)>()
            + self
                .images
                .iter()
                .map(|(_, s)| core::mem::size_of::<(Rect, String)>() + s.capacity())
                .sum::<usize>()
    }
}

/// What laying out needs.
pub struct LayoutEnv<'a, S: Shaper + ?Sized> {
    /// The shaper.
    pub shaper: &'a mut S,
    /// The cache.
    pub cache: &'a mut ShapeCache,
    /// The theme.
    pub theme: &'a Theme,
    /// The theme's fonts.
    pub fonts: &'a Fonts,
    /// Known image sizes.
    pub images: &'a ImageSizes,
}

/// A segment's styles.
struct SegStyle {
    base: TextStyle,
    runs: Vec<StyleRun>,
    paint: Vec<PaintRun>,
}

fn base_attrs(kind: SegmentKind, theme: &Theme) -> (Lu, bool, bool, bool) {
    // (size, mono, bold, muted)
    match kind {
        SegmentKind::Heading(l) => (
            theme.heading_sizes[usize::from(l.clamp(1, 6)) - 1],
            false,
            true,
            false,
        ),
        SegmentKind::Code => (theme.code_size, true, false, false),
        SegmentKind::Cell { row: 0, .. } => (theme.body_size, false, true, false),
        SegmentKind::ImageAlt { .. } | SegmentKind::Caption => {
            (theme.body_size, false, false, true)
        }
        SegmentKind::Paragraph | SegmentKind::Cell { .. } => (theme.body_size, false, false, false),
    }
}

fn seg_style(seg: &Segment, theme: &Theme, fonts: &Fonts) -> SegStyle {
    let (size, mono, bold, muted) = base_attrs(seg.kind, theme);
    let c = &theme.colors;
    let base = TextStyle {
        font: fonts.get(mono, bold, false),
        size,
    };
    let mut runs: Vec<StyleRun> = Vec::with_capacity(seg.runs.len());
    let mut paint = Vec::with_capacity(seg.runs.len());
    let mut at = 0u32;
    let code_block = seg.kind == SegmentKind::Code;
    let heading = matches!(seg.kind, SegmentKind::Heading(_));
    for InlineRun { len, style: st, .. } in &seg.runs {
        let code = st & style::CODE != 0;
        let s = TextStyle {
            font: fonts.get(
                mono || code,
                bold || st & style::STRONG != 0,
                st & style::EMPHASIS != 0,
            ),
            size: if code && !code_block && !heading {
                theme.code_size
            } else {
                size
            },
        };
        match runs.last_mut() {
            Some(last) if last.style == s => last.len += len,
            _ => runs.push(StyleRun {
                len: *len,
                style: s,
            }),
        }
        at += len;
        paint.push(PaintRun {
            end: at,
            color: if st & style::LINK != 0 {
                c.link
            } else if muted {
                c.muted
            } else if code {
                c.code
            } else {
                c.text
            },
            underline: st & style::LINK != 0,
            strike: st & style::STRIKE != 0,
            background: (code && !code_block).then_some(c.code_background),
        });
    }
    if paint.is_empty() {
        paint.push(PaintRun {
            end: 0,
            color: if muted { c.muted } else { c.text },
            underline: false,
            strike: false,
            background: None,
        });
    }
    SegStyle { base, runs, paint }
}

impl<S: Shaper + ?Sized> LayoutEnv<'_, S> {
    fn shaped(
        &mut self,
        text: &str,
        runs: &[StyleRun],
        base: TextStyle,
    ) -> (ParaKey, Arc<ShapedParagraph>) {
        let key = para_key(text, runs, base);
        if let Some(s) = self.cache.shaped(key) {
            return (key, s);
        }
        let s = Arc::new(shape_paragraph(self.shaper, text, runs, base));
        self.cache.insert_shaped(key, s.clone());
        (key, s)
    }

    fn lines(
        &mut self,
        key: ParaKey,
        shaped: &ShapedParagraph,
        params: BreakParams,
    ) -> Arc<ParagraphLines> {
        if let Some(l) = self.cache.lines(key, params) {
            return l;
        }
        let l = Arc::new(break_paragraph(shaped, params));
        self.cache.insert_lines(key, params, l.clone());
        l
    }

    fn params(&self, width: Lu, wrap: bool) -> BreakParams {
        if wrap {
            BreakParams::wrap(width, self.theme.tab_width, self.theme.line_height_percent)
        } else {
            BreakParams::no_wrap(self.theme.tab_width, self.theme.line_height_percent)
        }
    }

    /// Segment `index` of a block whose text is `text`, at `(x, y)` in a box `width` wide.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn para(
        &mut self,
        seg: &Segment,
        index: usize,
        text: &str,
        x: Lu,
        y: Lu,
        width: Lu,
        align: Align,
        wrap: bool,
    ) -> ParaBox {
        let text = &text[seg.range.start as usize..seg.range.end as usize];
        let st = seg_style(seg, self.theme, self.fonts);
        let (key, shaped) = self.shaped(text, &st.runs, st.base);
        let lines = self.lines(key, &shaped, self.params(width, wrap));
        ParaBox {
            segment: Some(index as u32),
            x,
            y,
            width,
            align,
            base: seg.range.start,
            shaped,
            lines,
            paint: st.paint,
            underline: Underline::of(self.theme),
            clip: None,
        }
    }

    fn marker(&mut self, text: &str, x: Lu, y: Lu, width: Lu) -> ParaBox {
        let base = TextStyle {
            font: self.fonts.get(false, false, false),
            size: self.theme.body_size,
        };
        let runs = [StyleRun {
            len: text.len() as u32,
            style: base,
        }];
        let (key, shaped) = self.shaped(text, &runs, base);
        let lines = self.lines(key, &shaped, self.params(Lu::MAX, false));
        ParaBox {
            segment: None,
            x,
            y,
            width,
            align: Align::End,
            base: 0,
            shaped,
            lines,
            paint: vec![PaintRun {
                end: text.len() as u32,
                color: self.theme.colors.muted,
                underline: false,
                strike: false,
                background: None,
            }],
            underline: Underline::of(self.theme),
            clip: None,
        }
    }
}

fn indent_of(containers: &[Container], theme: &Theme) -> Lu {
    containers
        .iter()
        .map(|c| match c {
            Container::Quote => theme.quote_indent,
            Container::ListItem { .. } => theme.list_indent,
        })
        .sum()
}

/// Lays out `flat` in a column `width` wide. See the module documentation.
pub fn layout_block<S: Shaper + ?Sized>(
    env: &mut LayoutEnv<'_, S>,
    flat: &FlatBlock,
    width: Lu,
) -> BlockLayout {
    let theme = env.theme;
    let mut out = BlockLayout::default();
    let gap = theme.block_spacing / 2;
    let mut y = Lu::ZERO;
    if matches!(
        flat.segments.first().map(|s| s.kind),
        Some(SegmentKind::Heading(_))
    ) {
        y += theme.heading_spacing;
    }
    // Vertical extent of each segment, for quote bars.
    let mut extents: Vec<(usize, Lu, Lu)> = Vec::new();
    let mut i = 0;
    while i < flat.segments.len() {
        let seg = &flat.segments[i];
        if i > 0 {
            y += gap;
        }
        let indent = indent_of(&seg.containers, theme);
        let avail = (width - indent).max(Lu::whole_px(1));
        let top = y;
        match seg.kind {
            SegmentKind::Cell { .. } => {
                // A table: this cell and the cells after it, up to the next table's first cell.
                let mut end = i + 1;
                while end < flat.segments.len()
                    && matches!(flat.segments[end].kind, SegmentKind::Cell { row, col } if (row, col) != (0, 0))
                {
                    end += 1;
                }
                let alignments = match &flat.kind {
                    crate::flat::BlockKind::Table { alignments, .. } => alignments.as_slice(),
                    _ => &[],
                };
                y = layout_table(env, flat, i..end, indent, y, avail, alignments, &mut out);
                for k in i..end {
                    extents.push((k, top, y));
                }
                i = end;
                continue;
            }
            SegmentKind::Code => {
                let pad = theme.code_padding;
                let wrap = theme.code_wrap == CodeWrap::Soft;
                let mut p = env.para(
                    seg,
                    i,
                    &flat.text,
                    indent + pad,
                    y + pad,
                    (avail - pad * 2).max(Lu::whole_px(1)),
                    Align::Start,
                    wrap,
                );
                let h = p.height() + pad * 2;
                let bg = Rect::new(indent, y, avail, h);
                out.quads.push((bg, theme.colors.code_background));
                if !wrap {
                    p.clip = Some(Rect::new(indent + pad, y, avail - pad * 2, h));
                }
                out.paras.push(p);
                y += h;
            }
            SegmentKind::ImageAlt { src } => {
                let url = &flat.links[src as usize];
                let (w, h) = match env.images.get(url) {
                    Some(&(w, h)) if w > avail => (avail, h.scale(avail.0, w.0.max(1))),
                    Some(&(w, h)) => (w, h),
                    None => (avail, theme.image_placeholder_height),
                };
                let rect = Rect::new(indent, y, w, h);
                out.quads.push((rect, theme.colors.image_placeholder));
                let mut p = env.para(seg, i, &flat.text, indent, y, w, Align::Center, true);
                p.y = y + ((h - p.height()) / 2).max(Lu::ZERO);
                p.clip = Some(rect);
                out.paras.push(p);
                out.images.push((rect, url.clone()));
                y += h;
            }
            _ => {
                let align = if seg.kind == SegmentKind::Caption {
                    Align::Center
                } else {
                    Align::Start
                };
                let p = env.para(seg, i, &flat.text, indent, y, avail, align, true);
                y += p.height();
                if let Some(m) = &seg.marker {
                    let mw = (theme.list_indent - theme.marker_gap).max(Lu::ZERO);
                    let mut mp = env.marker(m, indent - theme.list_indent, top, mw);
                    // Align the marker's baseline with the first line's.
                    let first = p.lines.lines.first().map_or(Lu::ZERO, |l| l.baseline);
                    let mfirst = mp.lines.lines.first().map_or(Lu::ZERO, |l| l.baseline);
                    mp.y = top + first - mfirst;
                    out.paras.push(mp);
                }
                out.paras.push(p);
            }
        }
        extents.push((i, top, y));
        i += 1;
    }
    if flat.segments.is_empty() && matches!(flat.kind, crate::flat::BlockKind::Rule) {
        let h = theme.line_height(theme.body_size);
        out.quads.push((
            Rect::new(
                Lu::ZERO,
                y + (h - theme.rule_width) / 2,
                width,
                theme.rule_width,
            ),
            theme.colors.rule,
        ));
        y += h;
    }
    // Quote bars: one per quotation level, joined across the gap to the next segment in the
    // same quotation.
    for (n, &(si, top, bottom)) in extents.iter().enumerate() {
        let seg = &flat.segments[si];
        for (ci, c) in seg.containers.iter().enumerate() {
            if *c != Container::Quote {
                continue;
            }
            let x = indent_of(&seg.containers[..ci], theme);
            let joined = extents.get(n + 1).is_some_and(|&(nj, ..)| {
                let next = &flat.segments[nj];
                next.containers.len() > ci && next.containers[..=ci] == seg.containers[..=ci]
            });
            let end = if joined { extents[n + 1].1 } else { bottom };
            out.quads.push((
                Rect::new(x, top, theme.quote_bar_width, end - top),
                theme.colors.quote_bar,
            ));
        }
    }
    y += theme.block_spacing;
    out.height = y;
    out
}

/// The widths of columns that need `needed` where all of them have only `space`: those that need no more
/// than an even share have what they need, and the others share what is left. None is made narrower than
/// `least` for that, so a great many of them are wider than the space.
fn shared_widths(needed: &[Lu], space: Lu, least: Lu) -> Vec<Lu> {
    let mut by_need: Vec<usize> = (0..needed.len()).collect();
    by_need.sort_by_key(|&column| needed[column]);
    let mut widths = needed.to_vec();
    let mut left = space;
    for (n, column) in by_need.into_iter().enumerate() {
        let share = left / (needed.len() - n) as i64;
        widths[column] = needed[column].min(share.max(least));
        left -= widths[column];
    }
    widths
}

#[allow(clippy::too_many_arguments)]
fn layout_table<S: Shaper + ?Sized>(
    env: &mut LayoutEnv<'_, S>,
    flat: &FlatBlock,
    cells: core::ops::Range<usize>,
    x0: Lu,
    y0: Lu,
    avail: Lu,
    alignments: &[Alignment],
    out: &mut BlockLayout,
) -> Lu {
    let theme = env.theme;
    let pad = theme.cell_padding;
    let line = theme.rule_width;
    let mut columns = 0usize;
    let mut rows = 0usize;
    for k in cells.clone() {
        if let SegmentKind::Cell { row, col } = flat.segments[k].kind {
            columns = columns.max(col as usize + 1);
            rows = rows.max(row as usize + 1);
        }
    }
    if columns == 0 {
        return y0;
    }
    // Intrinsic widths per column.
    let mut col_min = vec![Lu::ZERO; columns];
    let mut col_max = vec![Lu::ZERO; columns];
    let mut shaped = Vec::with_capacity(cells.len());
    for k in cells.clone() {
        let seg = &flat.segments[k];
        let SegmentKind::Cell { col, .. } = seg.kind else {
            continue;
        };
        let text = &flat.text[seg.range.start as usize..seg.range.end as usize];
        let st = seg_style(seg, theme, env.fonts);
        let (key, s) = env.shaped(text, &st.runs, st.base);
        let c = col as usize;
        // Lines are broken at a whole number of pixels (rounded down), so a column sized to
        // its content takes the content's width rounded up: a cell as wide as its text would
        // otherwise push its last character to a second line.
        col_min[c] = col_min[c].max(s.min_width.ceil_px() + pad * 2);
        col_max[c] = col_max[c].max(s.max_width.ceil_px() + pad * 2);
        shaped.push((k, key, s, st.paint));
    }
    let lines_total = line * (columns as i64 + 1);
    let space = (avail - lines_total).max(Lu::ZERO);
    let sum_min: Lu = col_min.iter().copied().sum();
    let sum_max: Lu = col_max.iter().copied().sum();
    let widths: Vec<Lu> = if sum_max <= space {
        col_max.clone()
    } else if sum_min >= space {
        // Room for a few letters.
        let least = pad * 2 + theme.line_height(theme.body_size);
        shared_widths(&col_min, space, least)
    } else {
        let extra = space - sum_min;
        let grow = (sum_max - sum_min).max(Lu(1));
        col_min
            .iter()
            .zip(&col_max)
            .map(|(&mn, &mx)| mn + extra.scale((mx - mn).0, grow.0))
            .collect()
    };
    let mut col_x = Vec::with_capacity(columns);
    let mut x = x0 + line;
    for w in &widths {
        col_x.push(x);
        x += *w + line;
    }
    let table_w = x - x0;
    // Lay out cells row by row.
    let mut row_paras: Vec<Vec<ParaBox>> = vec![Vec::new(); rows];
    for (k, key, s, paint) in shaped {
        let SegmentKind::Cell { row, col } = flat.segments[k].kind else {
            continue;
        };
        let c = col as usize;
        let w = (widths[c] - pad * 2).max(Lu::whole_px(1));
        let lines = env.lines(key, &s, env.params(w, true));
        let align = match alignments.get(c) {
            Some(Alignment::Center) => Align::Center,
            Some(Alignment::Right) => Align::End,
            _ => Align::Start,
        };
        row_paras[row as usize].push(ParaBox {
            segment: Some(k as u32),
            x: col_x[c] + pad,
            y: Lu::ZERO,
            width: w,
            align,
            base: flat.segments[k].range.start,
            shaped: s,
            lines,
            paint,
            underline: Underline::of(theme),
            clip: None,
        });
    }
    let empty_h = theme.line_height(theme.body_size);
    let mut y = y0 + line;
    let clip = Rect::new(x0, y0, avail.max(Lu::ZERO), Lu::MAX / 2);
    for (r, paras) in row_paras.into_iter().enumerate() {
        let h = paras
            .iter()
            .map(ParaBox::height)
            .max()
            .unwrap_or(empty_h)
            .max(empty_h)
            + pad * 2;
        if r == 0 {
            out.quads
                .push((Rect::new(x0, y, table_w, h), theme.colors.table_header));
        }
        for mut p in paras {
            p.y = y + pad;
            if table_w > avail {
                p.clip = Some(clip);
            }
            out.paras.push(p);
        }
        y += h;
        out.quads
            .push((Rect::new(x0, y, table_w, line), theme.colors.rule));
        y += line;
    }
    // Outer top border and the vertical lines.
    out.quads
        .push((Rect::new(x0, y0, table_w, line), theme.colors.rule));
    for cx in col_x
        .iter()
        .map(|x| *x - line)
        .chain(core::iter::once(x0 + table_w - line))
    {
        out.quads
            .push((Rect::new(cx, y0, line, y - y0), theme.colors.rule));
    }
    y
}

/// A cheap estimate of the height `layout_block` would give, from text lengths: each text
/// takes `len × average character width / column width` lines (at least one per hard line).
pub fn estimate_block(flat: &FlatBlock, theme: &Theme, width: Lu, images: &ImageSizes) -> Lu {
    let gap = theme.block_spacing / 2;
    let cw = |size: Lu| {
        size.scale(i64::from(theme.estimate_char_width_percent), 100)
            .max(Lu(1))
    };
    let lines_in = |text: &str, size: Lu, avail: Lu, wrap: bool| -> i64 {
        text.split('\n')
            .map(|piece| {
                if !wrap || piece.is_empty() {
                    1
                } else {
                    let chars = piece.len() as i64;
                    ((chars * cw(size).0 + avail.0 - 1) / avail.0.max(1)).max(1)
                }
            })
            .sum()
    };
    let mut y = Lu::ZERO;
    if matches!(
        flat.segments.first().map(|s| s.kind),
        Some(SegmentKind::Heading(_))
    ) {
        y += theme.heading_spacing;
    }
    let mut i = 0;
    while i < flat.segments.len() {
        let seg = &flat.segments[i];
        if i > 0 {
            y += gap;
        }
        let indent = indent_of(&seg.containers, theme);
        let avail = (width - indent).max(Lu::whole_px(1));
        let text = &flat.text[seg.range.start as usize..seg.range.end as usize];
        let (size, ..) = base_attrs(seg.kind, theme);
        let lh = theme.line_height(size);
        match seg.kind {
            SegmentKind::Cell { .. } => {
                let mut end = i;
                let mut columns = 1i64;
                while end < flat.segments.len() {
                    match flat.segments[end].kind {
                        SegmentKind::Cell { row, col } if end == i || (row, col) != (0, 0) => {
                            columns = columns.max(i64::from(col) + 1);
                            end += 1;
                        }
                        _ => break,
                    }
                }
                let colw = (avail / columns - theme.cell_padding * 2).max(Lu::whole_px(8));
                let mut rows: Vec<i64> = Vec::new();
                for s in &flat.segments[i..end] {
                    if let SegmentKind::Cell { row, .. } = s.kind {
                        let t = &flat.text[s.range.start as usize..s.range.end as usize];
                        let n = lines_in(t, theme.body_size, colw, true);
                        let r = row as usize;
                        if rows.len() <= r {
                            rows.resize(r + 1, 1);
                        }
                        rows[r] = rows[r].max(n);
                    }
                }
                let rh = theme.line_height(theme.body_size);
                y += rows
                    .iter()
                    .map(|n| rh * *n + theme.cell_padding * 2 + theme.rule_width)
                    .sum::<Lu>()
                    + theme.rule_width;
                i = end;
                continue;
            }
            SegmentKind::Code => {
                let pad = theme.code_padding;
                y +=
                    lh * lines_in(
                        text,
                        size,
                        avail - pad * 2,
                        theme.code_wrap == CodeWrap::Soft,
                    ) + pad * 2;
            }
            SegmentKind::ImageAlt { src } => {
                y += match images.get(&flat.links[src as usize]) {
                    Some(&(w, h)) if w > avail => h.scale(avail.0, w.0.max(1)),
                    Some(&(_, h)) => h,
                    None => theme.image_placeholder_height,
                };
            }
            _ => y += lh * lines_in(text, size, avail, true),
        }
        i += 1;
    }
    if flat.segments.is_empty() && matches!(flat.kind, crate::flat::BlockKind::Rule) {
        y += theme.line_height(theme.body_size);
    }
    y + theme.block_spacing
}
