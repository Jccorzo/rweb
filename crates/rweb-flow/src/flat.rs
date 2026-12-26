//! The document as text: each block flattened to one UTF-8 string with the structure beside
//! it, and the way back from a byte range to the document model.
//!
//! A block's text ([`FlatBlock::text`]) is the concatenation of its leaf texts (paragraphs,
//! headings, list item paragraphs, table cells in row-major order, code, an image's
//! description and caption), separated by one `\n` each. Inline text is taken as written: a
//! [`InlineSpan::LineBreak`] is a `\n`, and white space is not collapsed. A position in the
//! document is a block and a byte offset into this text ([`crate::selection::DocPos`]); find
//! searches it; layout shapes its segments; copy maps ranges of it back to the model with
//! [`clip_block`], which walks the model in the same order with the same separators.

use core::hash::{Hash, Hasher};
use core::ops::Range;
use std::collections::HashSet;
use std::sync::{Arc, OnceLock};

use icu_segmenter::options::WordBreakInvariantOptions;
use icu_segmenter::{GraphemeClusterSegmenter, WordSegmenter};
use rweb::doc::{Alignment, DocBlock, InlineSpan, TableBlock};

/// Inline style flags of a run.
pub mod style {
    /// Bold.
    pub const STRONG: u8 = 1;
    /// Italic.
    pub const EMPHASIS: u8 = 2;
    /// Inline code (or a code block).
    pub const CODE: u8 = 4;
    /// Inside a link.
    pub const LINK: u8 = 8;
    /// Struck through.
    pub const STRIKE: u8 = 16;
}

/// A run of a segment's text with one inline style.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct InlineRun {
    /// Bytes.
    pub len: u32,
    /// [`style`] flags.
    pub style: u8,
    /// The link it is part of (index into [`FlatBlock::links`]).
    pub link: Option<u32>,
}

/// What a segment is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SegmentKind {
    /// A paragraph.
    Paragraph,
    /// A heading, level 1 to 6.
    Heading(u8),
    /// A code block's code.
    Code,
    /// A table cell: row 0 is the header.
    Cell {
        /// The row (0 is the header).
        row: u32,
        /// The column.
        col: u32,
    },
    /// An image's description.
    ImageAlt {
        /// The image URL (index into [`FlatBlock::links`]).
        src: u32,
    },
    /// An image's caption.
    Caption,
}

/// A container a segment sits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Container {
    /// A quotation.
    Quote,
    /// A list item at a nesting depth (0 outermost).
    ListItem {
        /// The nesting depth among lists.
        depth: u8,
    },
}

/// One leaf text of a block.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Segment {
    /// Its bytes in the block's text.
    pub range: Range<u32>,
    /// What it is.
    pub kind: SegmentKind,
    /// Its containers, outermost first.
    pub containers: Vec<Container>,
    /// A list marker drawn beside its first line (the first segment of a list item).
    pub marker: Option<String>,
    /// Its inline runs, covering its range.
    pub runs: Vec<InlineRun>,
}

/// What kind of block a flat block came from.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum BlockKind {
    /// A heading.
    Heading,
    /// A paragraph.
    Paragraph,
    /// A code block.
    Code,
    /// A table.
    Table {
        /// The number of columns.
        columns: u32,
        /// The number of rows, the header included.
        rows: u32,
        /// Alignment per column.
        alignments: Vec<Alignment>,
    },
    /// A list.
    List,
    /// A quotation.
    Quote,
    /// An image.
    Image {
        /// Its URL.
        src: String,
    },
    /// A horizontal rule.
    Rule,
}

/// A block's content hash: BLAKE3 over the block's value (its `Hash` serialization).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockHash(pub [u8; 16]);

impl BlockHash {
    /// The hash of `block`.
    pub fn of(block: &DocBlock) -> Self {
        struct H(blake3::Hasher);
        impl Hasher for H {
            fn finish(&self) -> u64 {
                0
            }
            fn write(&mut self, bytes: &[u8]) {
                self.0.update(bytes);
            }
        }
        let mut h = H(blake3::Hasher::new());
        block.hash(&mut h);
        let mut out = [0u8; 16];
        out.copy_from_slice(&h.0.finalize().as_bytes()[..16]);
        BlockHash(out)
    }
}

/// A block as text. See the module documentation.
#[derive(Debug)]
pub struct FlatBlock {
    /// The text.
    pub text: String,
    /// The leaf texts, in order.
    pub segments: Vec<Segment>,
    /// Link targets and image URLs, by index.
    pub links: Vec<String>,
    /// What the block is.
    pub kind: BlockKind,
    /// The block's content hash.
    pub hash: BlockHash,
    ascii_folded: OnceLock<Box<str>>,
    unicode_folded: OnceLock<(String, Vec<u32>)>,
}

impl FlatBlock {
    /// Flattens `block`.
    pub fn new(block: &DocBlock) -> Self {
        let mut f = Flattener::default();
        f.block(block);
        let kind = match block {
            DocBlock::Heading { .. } => BlockKind::Heading,
            DocBlock::Paragraph(_) => BlockKind::Paragraph,
            DocBlock::Code(_) => BlockKind::Code,
            DocBlock::Table(t) => BlockKind::Table {
                columns: table_columns(t),
                rows: 1 + t.rows.len() as u32,
                alignments: t.alignments.clone(),
            },
            DocBlock::List(_) => BlockKind::List,
            DocBlock::Quote(_) => BlockKind::Quote,
            DocBlock::Image(i) => BlockKind::Image { src: i.src.clone() },
            DocBlock::Rule => BlockKind::Rule,
        };
        Self {
            text: f.text,
            segments: f.segments,
            links: f.links,
            kind,
            hash: BlockHash::of(block),
            ascii_folded: OnceLock::new(),
            unicode_folded: OnceLock::new(),
        }
    }

    /// The text with ASCII letters lowercased (same length, same offsets), made on first use.
    pub fn ascii_folded(&self) -> &str {
        self.ascii_folded
            .get_or_init(|| self.text.to_ascii_lowercase().into_boxed_str())
    }

    /// The text with every character replaced by its lowercase mapping, and for each byte of
    /// that the offset of the character it came from; made on first use.
    pub fn unicode_folded(&self) -> (&str, &[u32]) {
        let folded = || unicode_folded(&self.text);
        let (s, m) = self.unicode_folded.get_or_init(folded);
        (s, m)
    }

    /// Bytes held (text, segments, folded copies when made).
    pub fn heap_bytes(&self) -> usize {
        let segs: usize = self
            .segments
            .iter()
            .map(|s| {
                core::mem::size_of::<Segment>()
                    + s.runs.capacity() * core::mem::size_of::<InlineRun>()
                    + s.containers.capacity() * core::mem::size_of::<Container>()
                    + s.marker.as_ref().map_or(0, String::capacity)
            })
            .sum();
        self.text.capacity()
            + segs
            + self.links.iter().map(String::capacity).sum::<usize>()
            + self.ascii_folded.get().map_or(0, |s| s.len())
            + self
                .unicode_folded
                .get()
                .map_or(0, |(s, m)| s.capacity() + m.capacity() * 4)
    }

    /// The segment holding `offset` (an offset on a separator belongs to the segment before).
    pub fn segment_at(&self, offset: u32) -> Option<usize> {
        if self.segments.is_empty() {
            return None;
        }
        let i = self.segments.partition_point(|s| s.range.end < offset);
        Some(i.min(self.segments.len() - 1))
    }

    /// `offset` moved back to the nearest grapheme cluster boundary (and into the text).
    pub fn snap(&self, offset: u32) -> u32 {
        let offset = (offset as usize).min(self.text.len());
        let Some(si) = self.segment_at(offset as u32) else {
            return 0;
        };
        let seg = &self.segments[si];
        let (s, e) = (seg.range.start as usize, seg.range.end as usize);
        if offset <= s || offset >= e {
            return offset as u32;
        }
        let mut best = s;
        for b in GraphemeClusterSegmenter::new().segment_str(&self.text[s..e]) {
            if s + b <= offset {
                best = s + b;
            } else {
                break;
            }
        }
        best as u32
    }

    /// The word around `offset` (UAX #29 word boundaries within its segment): the range
    /// between the boundaries on either side.
    pub fn word_at(&self, offset: u32) -> Range<u32> {
        let Some(si) = self.segment_at(offset) else {
            return 0..0;
        };
        let seg = &self.segments[si];
        let (s, e) = (seg.range.start as usize, seg.range.end as usize);
        let offset = (offset as usize).clamp(s, e);
        let mut prev = s;
        let segmenter =
            WordSegmenter::new_for_non_complex_scripts(WordBreakInvariantOptions::default());
        for b in segmenter.segment_str(&self.text[s..e]) {
            let b = s + b;
            if b > offset {
                return prev as u32..b as u32;
            }
            prev = b;
        }
        prev as u32..e as u32
    }

    /// The targets of the block's links (not its images' URLs), each once, in order.
    pub fn link_targets(&self) -> Vec<&str> {
        let mut seen: Vec<u32> = Vec::new();
        for r in self.segments.iter().flat_map(|s| &s.runs) {
            if let Some(l) = r.link
                && !seen.contains(&l)
            {
                seen.push(l);
            }
        }
        seen.iter()
            .map(|l| self.links[*l as usize].as_str())
            .collect()
    }

    /// The link at `offset`, if any.
    pub fn link_at(&self, offset: u32) -> Option<&str> {
        let seg = &self.segments[self.segment_at(offset)?];
        let mut at = seg.range.start;
        for r in &seg.runs {
            if offset >= at && offset < at + r.len {
                return r.link.map(|l| self.links[l as usize].as_str());
            }
            at += r.len;
        }
        None
    }
}

/// `text` with every character replaced by its lowercase mapping, and for each byte of that the offset
/// of the character it came from.
pub(crate) fn unicode_folded(text: &str) -> (String, Vec<u32>) {
    let mut s = String::with_capacity(text.len());
    let mut map = Vec::with_capacity(text.len());
    let mut at = 0;
    // Most of nearly any text is ASCII, whose lowercase is as long: that is taken as one piece, up to the
    // next other character.
    for part in text.split_inclusive(|c: char| !c.is_ascii()) {
        let other = part.chars().next_back().filter(|c| !c.is_ascii());
        let end = at + part.len() - other.map_or(0, char::len_utf8);
        let before = s.len();
        s.push_str(&text[at..end]);
        s[before..].make_ascii_lowercase();
        map.extend(at as u32..end as u32);
        for lc in other.into_iter().flat_map(char::to_lowercase) {
            let before = s.len();
            s.push(lc);
            map.extend(core::iter::repeat_n(end as u32, s.len() - before));
        }
        at += part.len();
    }
    (s, map)
}

fn table_columns(t: &TableBlock) -> u32 {
    t.header
        .len()
        .max(t.rows.iter().map(Vec::len).max().unwrap_or(0)) as u32
}

/// The list marker of item `index` of a list starting at `start` (bulleted when `None`) at
/// `depth`.
pub fn list_marker(start: Option<u32>, index: usize, depth: u8) -> String {
    match start {
        Some(n) => format!("{}.", u64::from(n) + index as u64),
        None => match depth % 3 {
            0 => "\u{2022}".to_owned(),
            1 => "\u{25E6}".to_owned(),
            _ => "\u{25AA}".to_owned(),
        },
    }
}

/// The byte length of spans' flat text.
fn spans_len(spans: &[InlineSpan]) -> u32 {
    spans
        .iter()
        .map(|s| match s {
            InlineSpan::Text(t) | InlineSpan::Code(t) => t.len() as u32,
            InlineSpan::Emphasis(c) | InlineSpan::Strong(c) | InlineSpan::Strikethrough(c) => {
                spans_len(c)
            }
            InlineSpan::Link { spans, .. } => spans_len(spans),
            InlineSpan::LineBreak => 1,
        })
        .sum()
}

#[derive(Default)]
struct Flattener {
    text: String,
    segments: Vec<Segment>,
    links: Vec<String>,
    containers: Vec<Container>,
    list_depth: u8,
    marker: Option<String>,
}

impl Flattener {
    fn begin(&mut self) -> u32 {
        if !self.segments.is_empty() {
            self.text.push('\n');
        }
        self.text.len() as u32
    }

    fn push_segment(&mut self, start: u32, kind: SegmentKind, runs: Vec<InlineRun>) {
        self.segments.push(Segment {
            range: start..self.text.len() as u32,
            kind,
            containers: self.containers.clone(),
            marker: self.marker.take(),
            runs,
        });
    }

    fn spans_segment(&mut self, kind: SegmentKind, spans: &[InlineSpan], base: u8) {
        let start = self.begin();
        let mut runs = Vec::new();
        self.spans(spans, base, None, &mut runs);
        self.push_segment(start, kind, runs);
    }

    fn text_segment(&mut self, kind: SegmentKind, text: &str, style: u8) {
        let start = self.begin();
        self.text.push_str(text);
        let runs = if text.is_empty() {
            Vec::new()
        } else {
            vec![InlineRun {
                len: text.len() as u32,
                style,
                link: None,
            }]
        };
        self.push_segment(start, kind, runs);
    }

    fn run(&mut self, text: &str, style: u8, link: Option<u32>, runs: &mut Vec<InlineRun>) {
        if text.is_empty() {
            return;
        }
        self.text.push_str(text);
        match runs.last_mut() {
            Some(last) if last.style == style && last.link == link => last.len += text.len() as u32,
            _ => runs.push(InlineRun {
                len: text.len() as u32,
                style,
                link,
            }),
        }
    }

    fn spans(
        &mut self,
        spans: &[InlineSpan],
        st: u8,
        link: Option<u32>,
        runs: &mut Vec<InlineRun>,
    ) {
        for span in spans {
            match span {
                InlineSpan::Text(t) => self.run(t, st, link, runs),
                InlineSpan::Code(t) => self.run(t, st | style::CODE, link, runs),
                InlineSpan::Emphasis(c) => self.spans(c, st | style::EMPHASIS, link, runs),
                InlineSpan::Strong(c) => self.spans(c, st | style::STRONG, link, runs),
                InlineSpan::Strikethrough(c) => self.spans(c, st | style::STRIKE, link, runs),
                InlineSpan::Link { href, spans } => {
                    self.links.push(href.clone());
                    let id = Some(self.links.len() as u32 - 1);
                    self.spans(spans, st | style::LINK, id, runs);
                }
                InlineSpan::LineBreak => self.run("\n", st, link, runs),
            }
        }
    }

    fn block(&mut self, block: &DocBlock) {
        match block {
            DocBlock::Heading { level, spans } => {
                self.spans_segment(SegmentKind::Heading((*level).clamp(1, 6)), spans, 0)
            }
            DocBlock::Paragraph(spans) => self.spans_segment(SegmentKind::Paragraph, spans, 0),
            DocBlock::Code(c) => self.text_segment(SegmentKind::Code, &c.code, style::CODE),
            DocBlock::Table(t) => {
                for (row, cells) in core::iter::once(&t.header).chain(&t.rows).enumerate() {
                    for (col, cell) in cells.iter().enumerate() {
                        self.spans_segment(
                            SegmentKind::Cell {
                                row: row as u32,
                                col: col as u32,
                            },
                            cell,
                            0,
                        );
                    }
                }
            }
            DocBlock::List(list) => {
                let depth = self.list_depth;
                self.list_depth += 1;
                for (i, item) in list.items.iter().enumerate() {
                    self.containers.push(Container::ListItem { depth });
                    self.marker = Some(list_marker(list.start, i, depth));
                    if item.is_empty() {
                        self.spans_segment(SegmentKind::Paragraph, &[], 0);
                    }
                    for b in item {
                        self.block(b);
                    }
                    // A marker no segment took (an item of rules only) is dropped.
                    self.marker = None;
                    self.containers.pop();
                }
                self.list_depth -= 1;
            }
            DocBlock::Quote(blocks) => {
                self.containers.push(Container::Quote);
                for b in blocks {
                    self.block(b);
                }
                self.containers.pop();
            }
            DocBlock::Image(img) => {
                self.links.push(img.src.clone());
                let src = self.links.len() as u32 - 1;
                self.text_segment(SegmentKind::ImageAlt { src }, &img.alt, 0);
                if let Some(c) = &img.caption {
                    self.text_segment(SegmentKind::Caption, c, style::EMPHASIS);
                }
            }
            DocBlock::Rule => {}
        }
    }
}

/// Where block `block` of a document is after an edit that replaced blocks `old` with `new_len`
/// others: `None` if it was one of those.
pub(crate) fn moved_block(block: usize, old: &Range<usize>, new_len: usize) -> Option<usize> {
    if block < old.start {
        Some(block)
    } else if block >= old.end {
        Some(block - old.len() + new_len)
    } else {
        None
    }
}

/// The document's blocks as text, shared between documents that have the same blocks.
#[derive(Clone, Debug, Default)]
pub struct DocIndex {
    /// The blocks.
    pub blocks: Vec<Arc<FlatBlock>>,
}

impl DocIndex {
    /// Flattens every block.
    pub fn new(blocks: &[DocBlock]) -> Self {
        Self {
            blocks: blocks.iter().map(|b| Arc::new(FlatBlock::new(b))).collect(),
        }
    }

    /// The number of blocks.
    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// The URLs of the images the blocks show, each once, in order.
    pub fn image_sources(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.add_image_sources(0, &mut out);
        out
    }

    /// Adds the URLs of the images that the blocks from `from` on show to `out`, those it lacks,
    /// in order.
    pub fn add_image_sources(&self, from: usize, out: &mut Vec<String>) {
        let mut seen: HashSet<String> = out.iter().cloned().collect();
        for b in self.blocks.iter().skip(from) {
            for s in &b.segments {
                if let SegmentKind::ImageAlt { src } = s.kind
                    && let Some(url) = b.links.get(src as usize)
                    && seen.insert(url.clone())
                {
                    out.push(url.clone());
                }
            }
        }
    }

    /// Bytes held.
    pub fn heap_bytes(&self) -> usize {
        self.blocks
            .iter()
            .map(|b| b.heap_bytes() + core::mem::size_of::<FlatBlock>())
            .sum()
    }
}

// ---------------------------------------------------------------------------------------------
// From a range of a block's text back to the model.

struct Clipper {
    pos: u32,
    first: bool,
    lo: u32,
    hi: u32,
}

impl Clipper {
    /// Starts the next segment of `len` bytes; returns its start.
    fn segment(&mut self, len: u32) -> u32 {
        if !self.first {
            self.pos += 1;
        }
        self.first = false;
        let start = self.pos;
        self.pos += len;
        start
    }

    /// Whether the segment starting at `start` of `len` bytes is in the range.
    fn keeps(&self, start: u32, len: u32) -> bool {
        if len == 0 {
            start >= self.lo && start < self.hi.max(self.lo + 1)
        } else {
            start < self.hi && start + len > self.lo
        }
    }

    fn spans(&self, spans: &[InlineSpan], start: u32) -> Vec<InlineSpan> {
        let mut at = start;
        clip_spans(spans, &mut at, self.lo, self.hi)
    }

    fn text(&self, text: &str, start: u32) -> String {
        let a = self.lo.saturating_sub(start) as usize;
        let b = (self.hi.saturating_sub(start) as usize).min(text.len());
        slice(text, a, b).to_owned()
    }

    fn block(&mut self, block: &DocBlock) -> Option<DocBlock> {
        match block {
            DocBlock::Heading { level, spans } => {
                let start = self.segment(spans_len(spans));
                self.keeps(start, spans_len(spans))
                    .then(|| DocBlock::Heading {
                        level: *level,
                        spans: self.spans(spans, start),
                    })
            }
            DocBlock::Paragraph(spans) => {
                let start = self.segment(spans_len(spans));
                self.keeps(start, spans_len(spans))
                    .then(|| DocBlock::Paragraph(self.spans(spans, start)))
            }
            DocBlock::Code(c) => {
                let start = self.segment(c.code.len() as u32);
                self.keeps(start, c.code.len() as u32).then(|| {
                    let mut c = c.clone();
                    c.code = self.text(&c.code, start);
                    DocBlock::Code(c)
                })
            }
            DocBlock::Table(t) => {
                let mut rows: Vec<Option<Vec<Vec<InlineSpan>>>> = Vec::new();
                for cells in core::iter::once(&t.header).chain(&t.rows) {
                    let mut kept = false;
                    let mut out = Vec::new();
                    for cell in cells {
                        let len = spans_len(cell);
                        let start = self.segment(len);
                        if self.keeps(start, len) {
                            kept = true;
                            out.push(self.spans(cell, start));
                        } else {
                            out.push(Vec::new());
                        }
                    }
                    rows.push(kept.then_some(out));
                }
                let any_body = rows.iter().skip(1).any(Option::is_some);
                let mut rows = rows.into_iter();
                let header = match rows.next().flatten() {
                    // A Markdown table needs its header: when only body rows are selected, the
                    // header comes whole.
                    None if any_body => t.header.clone(),
                    Some(h) => h,
                    None => return None,
                };
                Some(DocBlock::Table(TableBlock {
                    alignments: t.alignments.clone(),
                    header,
                    rows: rows.flatten().collect(),
                }))
            }
            DocBlock::List(list) => {
                let mut items = Vec::new();
                let mut first_kept = None;
                for (i, item) in list.items.iter().enumerate() {
                    let mut kept = Vec::new();
                    if item.is_empty() {
                        let start = self.segment(0);
                        if self.keeps(start, 0) {
                            first_kept.get_or_insert(i);
                            items.push(Vec::new());
                        }
                        continue;
                    }
                    for b in item {
                        if let Some(b) = self.block(b) {
                            kept.push(b);
                        }
                    }
                    if !kept.is_empty() {
                        first_kept.get_or_insert(i);
                        items.push(kept);
                    }
                }
                let first = first_kept?;
                Some(DocBlock::List(rweb::doc::ListBlock {
                    start: list.start.map(|s| s.saturating_add(first as u32)),
                    items,
                }))
            }
            DocBlock::Quote(blocks) => {
                let kept: Vec<DocBlock> = blocks.iter().filter_map(|b| self.block(b)).collect();
                (!kept.is_empty()).then_some(DocBlock::Quote(kept))
            }
            DocBlock::Image(img) => {
                let alt = self.segment(img.alt.len() as u32);
                let mut keep = self.keeps(alt, img.alt.len() as u32);
                if let Some(c) = &img.caption {
                    let cs = self.segment(c.len() as u32);
                    keep |= self.keeps(cs, c.len() as u32);
                }
                keep.then(|| DocBlock::Image(img.clone()))
            }
            DocBlock::Rule => None,
        }
    }
}

fn slice(text: &str, mut a: usize, mut b: usize) -> &str {
    a = a.min(text.len());
    b = b.clamp(a, text.len());
    while !text.is_char_boundary(a) {
        a -= 1;
    }
    while !text.is_char_boundary(b) {
        b += 1;
    }
    &text[a..b]
}

fn clip_spans(spans: &[InlineSpan], at: &mut u32, lo: u32, hi: u32) -> Vec<InlineSpan> {
    let mut out = Vec::new();
    for span in spans {
        match span {
            InlineSpan::Text(t) | InlineSpan::Code(t) => {
                let (a, b) = (*at, *at + t.len() as u32);
                *at = b;
                if a < hi && b > lo {
                    let s = slice(t, lo.saturating_sub(a) as usize, (hi - a) as usize).to_owned();
                    out.push(match span {
                        InlineSpan::Code(_) => InlineSpan::Code(s),
                        _ => InlineSpan::Text(s),
                    });
                }
            }
            InlineSpan::LineBreak => {
                if *at >= lo && *at < hi {
                    out.push(InlineSpan::LineBreak);
                }
                *at += 1;
            }
            InlineSpan::Emphasis(c) => {
                let inner = clip_spans(c, at, lo, hi);
                if !inner.is_empty() {
                    out.push(InlineSpan::Emphasis(inner));
                }
            }
            InlineSpan::Strong(c) => {
                let inner = clip_spans(c, at, lo, hi);
                if !inner.is_empty() {
                    out.push(InlineSpan::Strong(inner));
                }
            }
            InlineSpan::Strikethrough(c) => {
                let inner = clip_spans(c, at, lo, hi);
                if !inner.is_empty() {
                    out.push(InlineSpan::Strikethrough(inner));
                }
            }
            InlineSpan::Link { href, spans } => {
                let inner = clip_spans(spans, at, lo, hi);
                if !inner.is_empty() {
                    out.push(InlineSpan::Link {
                        href: href.clone(),
                        spans: inner,
                    });
                }
            }
        }
    }
    out
}

/// The part of `block` whose text is in `range` (offsets into its [`FlatBlock::text`]), as a
/// block of the same kind: texts cut to the range, containers kept around what remains, list
/// numbering continued from the first kept item, a table's header kept whole when only body
/// rows are selected, an image kept whole. `None` when nothing remains.
pub fn clip_block(block: &DocBlock, range: Range<u32>) -> Option<DocBlock> {
    let mut c = Clipper {
        pos: 0,
        first: true,
        lo: range.start,
        hi: range.end,
    };
    c.block(block)
}

/// The plain text of `range` of a flat block: segment texts, table cells separated by tabs
/// within a row, other segments by newlines.
pub fn plain_text(block: &FlatBlock, range: Range<u32>, out: &mut String) {
    plain_text_of(block, range, |_| true, out);
}

/// The same of the segments whose kind `take` takes, as if the others were not there.
pub(crate) fn plain_text_of(
    block: &FlatBlock,
    range: Range<u32>,
    take: impl Fn(SegmentKind) -> bool,
    out: &mut String,
) {
    let mut prev: Option<&Segment> = None;
    for seg in block.segments.iter().filter(|s| take(s.kind)) {
        let (s, e) = (seg.range.start, seg.range.end);
        let inside = if s == e {
            s >= range.start && s < range.end
        } else {
            s < range.end && e > range.start
        };
        if !inside {
            continue;
        }
        if let Some(p) = prev {
            let same_row = matches!(
                (p.kind, seg.kind),
                (SegmentKind::Cell { row: a, .. }, SegmentKind::Cell { row: b, .. }) if a == b
            );
            out.push(if same_row { '\t' } else { '\n' });
        }
        let a = range.start.max(s) as usize;
        let b = range.end.min(e) as usize;
        out.push_str(slice(&block.text, a, b));
        prev = Some(seg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rweb::doc::{CodeBlock, ListBlock};

    #[test]
    fn flattening_joins_leaves_with_newlines() {
        let b: DocBlock = ListBlock::numbered(["one", "two"])
            .item([DocBlock::paragraph([
                InlineSpan::text("a "),
                InlineSpan::strong("b"),
                InlineSpan::link("/x", "c"),
            ])])
            .into();
        let f = FlatBlock::new(&b);
        assert_eq!(f.text, "one\ntwo\na bc");
        assert_eq!(f.segments.len(), 3);
        assert_eq!(f.segments[2].marker.as_deref(), Some("3."));
        assert_eq!(f.link_at(11), Some("/x"));
        assert_eq!(f.link_at(10), None);
        let c = clip_block(&b, 5..11).unwrap();
        assert_eq!(
            c,
            DocBlock::List(ListBlock {
                start: Some(2),
                items: vec![
                    vec![DocBlock::text("wo")],
                    vec![DocBlock::paragraph([
                        InlineSpan::text("a "),
                        InlineSpan::strong("b")
                    ])],
                ],
            })
        );
    }

    #[test]
    fn clipping_matches_flattening() {
        let blocks = [
            DocBlock::paragraph([
                InlineSpan::text("héllo "),
                InlineSpan::Emphasis(vec![InlineSpan::text("wörld"), InlineSpan::LineBreak]),
                InlineSpan::code("x"),
            ]),
            CodeBlock::new("fn a() {}\nfn b() {}").into(),
            TableBlock::new(["a", "bb"]).row(["ccc", "d"]).into(),
            DocBlock::quote([DocBlock::text("q1"), DocBlock::Rule, DocBlock::text("q2")]),
        ];
        for b in &blocks {
            let f = FlatBlock::new(b);
            let n = f.text.len() as u32;
            for lo in 0..=n {
                for hi in lo..=n {
                    if !f.text.is_char_boundary(lo as usize)
                        || !f.text.is_char_boundary(hi as usize)
                    {
                        continue;
                    }
                    let Some(c) = clip_block(b, lo..hi) else {
                        continue;
                    };
                    let cf = FlatBlock::new(&c);
                    // Every kept text is a piece of the selected text.
                    for seg in &cf.segments {
                        let t = &cf.text[seg.range.start as usize..seg.range.end as usize];
                        if !matches!(f.kind, BlockKind::Table { .. }) {
                            assert!(
                                f.text[lo as usize..hi as usize].contains(t),
                                "{t:?} in {lo}..{hi} of {:?}",
                                f.text
                            );
                        }
                    }
                }
            }
            assert_eq!(
                clip_block(b, 0..n).map(|c| FlatBlock::new(&c).text),
                Some(f.text.clone())
            );
        }
    }

    #[test]
    fn words_and_graphemes() {
        let f = FlatBlock::new(&DocBlock::text("hello, wo\u{301}rld"));
        assert_eq!(f.word_at(2), 0..5);
        assert_eq!(f.word_at(9), 7..14);
        // Inside the grapheme "o\u{301}" (bytes 8..11).
        assert_eq!(f.snap(9), 8);
        assert_eq!(f.snap(10), 8);
        assert_eq!(f.snap(11), 11);
    }

    #[test]
    fn plain_text_separates_cells_with_tabs() {
        let b: DocBlock = TableBlock::new(["a", "b"]).row(["c", "d"]).into();
        let f = FlatBlock::new(&b);
        let mut s = String::new();
        plain_text(&f, 0..f.text.len() as u32, &mut s);
        assert_eq!(s, "a\tb\nc\td");
    }
}
