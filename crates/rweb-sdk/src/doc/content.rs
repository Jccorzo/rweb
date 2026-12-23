//! A document as a view tree, and back: what a content page is on the wire (`docs/VIEW.md`,
//! section 19, and `docs/PROTOCOL.md`, section 4.12).
//!
//! [`Content`] is the server's side: a document as the bytes of a view tree whose root is an
//! `article`, cut anywhere between two blocks. A frame's payload is snapshots, each after its
//! length: first the article itself, and then for each block an article that holds only that one.
//! So the nodes of a block have the same numbers wherever it is, and what two blocks have alike is
//! the same bytes, which is what lets a long text compress as a text does. Any server in any
//! language can produce the same without this module, from the elements of the vocabulary.
//!
//! [`ContentReader`] is the browser's side: it takes the frames one by one, each as hostile as any
//! bytes from a network, and gives the document's blocks, which the document view draws. It is
//! the one place that says what the view of a document means as a document.
//!
//! What a document says and a view tree says otherwise:
//!
//! - inline styles are not inside one another: a link with a strong word in it is several runs
//!   with one target, and comes back as one link;
//! - a column's alignment is said by its cells, so one of a column without cells is lost;
//! - a heading's level is 1 to 6, and a URL no reader would follow or load
//!   ([`super::markdown::safe_url`]) is not sent: the link's words and the image's description are.
//!
//! The text, block by block, is the same to the byte.

use std::fmt;

use rweb_view::url::Url;
use rweb_view::vocab::TextAlign;
use rweb_view::{
    Element, Error, ErrorKind, Limits, NodeId, Op, Prop, PropEntry, Props, Tree, batches,
    encode_sized,
};

use super::{
    Alignment, CodeBlock, DocBlock, Document, ImageBlock, InlineSpan, ListBlock, TableBlock,
    TableCell,
};

/// Why a document is no content page, or a frame of one is refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContentError {
    /// It is no valid batch of the view format, or past one of [`Limits::CONTENT`], which hold
    /// over all the frames of a page together.
    View(Error),
    /// The root of a tree in it is no `article`, or the first frame holds no tree.
    NotAnArticle,
    /// An article after the first, or a frame after the first, holds no block.
    NoBlock,
}

impl fmt::Display for ContentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::View(e) => write!(f, "{e}"),
            Self::NotAnArticle => f.write_str("the page's root is not an article"),
            Self::NoBlock => f.write_str("a part after the first holds no block"),
        }
    }
}

impl std::error::Error for ContentError {}

impl From<Error> for ContentError {
    fn from(e: Error) -> Self {
        Self::View(e)
    }
}

// ---- a document as a view tree --------------------------------------------------------------

/// A document as the bytes of its view tree, which may be cut between any two of its blocks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Content {
    bytes: Vec<u8>,
    /// Where the article itself ends, and then where each block does.
    ends: Vec<usize>,
}

impl Content {
    /// The view tree of `doc`, if a reader takes it: one that is past a bound of
    /// [`Limits::CONTENT`] is refused here, before anything of it is sent.
    pub fn new(doc: &Document) -> Result<Self, ContentError> {
        let mut out = Writer::default();
        let mut p = Props::new();
        if let Some(title) = &doc.title {
            p.set_title(title);
        }
        out.article(p);
        let mut content = Self {
            bytes: Vec::new(),
            ends: Vec::with_capacity(doc.blocks.len() + 1),
        };
        // What a reader counts of them, or a little more: `None` once that passes a bound on all of
        // them, and then the reader itself says whether they do.
        let mut most = Some(Held::default());
        content.push(&out.ops, &mut most)?;
        for block in &doc.blocks {
            let article = out.article(Props::new());
            out.block(article, 0, block, 0)?;
            content.push(&out.ops, &mut most)?;
        }
        let check = || ContentReader::default().articles(&content.bytes, true, |_, _| ());
        if most.is_none() {
            check()?;
        }
        debug_assert_eq!(check(), Ok(()), "what was not checked is right");
        Ok(content)
    }

    /// Adds the article that `ops` make, and counts it in `most`. Whether a reader takes it is what
    /// the reader's own rules say. Reading back what was written costs more than writing it, and the
    /// first screen waits for it, so an article too small to pass any bound on a tree is not read.
    fn push(&mut self, ops: &[Op], most: &mut Option<Held>) -> Result<(), ContentError> {
        let begin = self.bytes.len();
        encode_sized(ops, &mut self.bytes);
        self.ends.push(self.bytes.len());
        let created = |op: &Op| match op {
            Op::Create { element, .. } => Element::from_tag(*element),
            _ => None,
        };
        let block = Held {
            nodes: ops.iter().filter_map(created).count() - 1,
            // Each byte of a text or a value is one of these.
            bytes: self.bytes.len() - begin,
            images: ops.iter().filter_map(created).filter(is_image).count(),
        };
        if !block.is_small() {
            Tree::new().apply_snapshot_ops(ops, &Limits::CONTENT)?;
        }
        *most = most.and_then(|most| most.and(block, begin).ok());
        Ok(())
    }

    /// The number of its blocks.
    pub fn blocks(&self) -> usize {
        self.ends.len() - 1
    }

    /// The first frame: the article itself and its first `blocks` blocks (all of them, when it has
    /// no more). [`Content::more`] goes on from there.
    pub fn first(&self, blocks: usize) -> &[u8] {
        &self.bytes[..self.ends[blocks.min(self.blocks())]]
    }

    /// A frame after the first: the blocks from `from` up to `to`, neither past the end.
    pub fn more(&self, from: usize, to: usize) -> &[u8] {
        let last = self.blocks();
        let (from, to) = (from.min(last), to.min(last));
        &self.bytes[self.ends[from]..self.ends[to.max(from)]]
    }

    /// How many blocks from `from` on make up at least `bytes` bytes, or are all there are.
    pub fn blocks_of(&self, from: usize, bytes: usize) -> usize {
        let from = from.min(self.blocks());
        let until = self.ends[from].saturating_add(bytes);
        let to = self.ends.partition_point(|end| *end < until);
        to.min(self.blocks()) - from
    }
}

/// What a run of text is besides its words, as one set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Style(u8);

impl Style {
    const STRONG: u8 = 1;
    const EMPHASIS: u8 = 2;
    const CODE: u8 = 4;
    const STRUCK: u8 = 8;

    fn with(self, flag: u8) -> Self {
        Self(self.0 | flag)
    }

    fn has(self, flag: u8) -> bool {
        self.0 & flag != 0
    }
}

/// A run of text: its words, its style and where it leads.
#[derive(Debug, PartialEq, Eq)]
struct Run {
    text: String,
    style: Style,
    href: Option<Url>,
}

/// The runs of `spans`, one after another, none empty and no two alike in a row. Spans inside
/// one another, however deep, are gone through without recursion.
fn runs(spans: &[InlineSpan]) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    let mut stack = vec![(spans.iter(), Style::default(), None::<Url>)];
    while let Some((spans, style, href)) = stack.last_mut() {
        let Some(span) = spans.next() else {
            stack.pop();
            continue;
        };
        let (style, href) = (*style, href.clone());
        let (text, style) = match span {
            InlineSpan::Text(t) => (t.as_str(), style),
            InlineSpan::Code(t) => (t.as_str(), style.with(Style::CODE)),
            InlineSpan::LineBreak => ("\n", style),
            InlineSpan::Emphasis(s) => {
                stack.push((s.iter(), style.with(Style::EMPHASIS), href));
                continue;
            }
            InlineSpan::Strong(s) => {
                stack.push((s.iter(), style.with(Style::STRONG), href));
                continue;
            }
            InlineSpan::Strikethrough(s) => {
                stack.push((s.iter(), style.with(Style::STRUCK), href));
                continue;
            }
            InlineSpan::Link { href: to, spans } => {
                // One that leads nowhere a reader goes is its words.
                stack.push((spans.iter(), style, Url::written(to).ok().or(href)));
                continue;
            }
        };
        if text.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.style == style && last.href == href => last.text.push_str(text),
            _ => out.push(Run {
                text: text.to_owned(),
                style,
                href,
            }),
        }
    }
    out
}

/// The operations that build a tree, its nodes numbered in document order.
#[derive(Default)]
struct Writer {
    ops: Vec<Op>,
    last: Option<NodeId>,
}

impl Writer {
    /// Begins a tree: an article with `props`, which has the first number.
    fn article(&mut self, props: Props) -> NodeId {
        self.ops.clear();
        self.last = None;
        self.node(None, Element::Article, props, None)
    }

    /// A new node: the root, or the child of `parent` at its index.
    fn node(
        &mut self,
        parent: Option<(NodeId, usize)>,
        element: Element,
        props: Props,
        text: Option<String>,
    ) -> NodeId {
        let id = NodeId::after(self.last);
        self.last = Some(id);
        // The fallback is what an older reader draws.
        self.ops.push(Op::Create {
            id,
            element: element.tag(),
            fallback: element.fallback().map_or(0, Element::tag),
        });
        if !props.is_empty() {
            let props = props
                .iter()
                .map(|(p, v)| PropEntry::Value(p, v.clone()))
                .collect();
            self.ops.push(Op::Set { id, props });
        }
        if let Some(text) = text.filter(|t| !t.is_empty()) {
            self.ops.push(Op::Text { id, text });
        }
        self.ops.push(match parent {
            None => Op::Root { id },
            Some((parent, index)) => Op::Insert {
                parent,
                index: u32::try_from(index).unwrap_or(u32::MAX),
                child: id,
            },
        });
        id
    }

    /// `block`, inside `depth` others that nest. One inside more of them than a reader takes ends
    /// the document here, before this has recursed any deeper.
    fn block(
        &mut self,
        parent: NodeId,
        index: usize,
        block: &DocBlock,
        depth: usize,
    ) -> Result<(), ContentError> {
        let at = Some((parent, index));
        let limit = Limits::CONTENT.max_block_depth;
        if depth > limit {
            let kind = ErrorKind::BlocksTooDeep {
                node: parent,
                limit,
            };
            return Err(Error { offset: 0, kind }.into());
        }
        match block {
            DocBlock::Heading { level, spans } => {
                let mut p = Props::new();
                p.set_heading_level(u32::from((*level).clamp(1, 6)));
                self.words(at, Element::Heading, p, runs(spans));
            }
            DocBlock::Paragraph(spans) => {
                self.words(at, Element::Paragraph, Props::new(), runs(spans));
            }
            DocBlock::Code(code) => {
                let mut p = Props::new();
                if let Some(language) = &code.language {
                    p.set_language(language);
                }
                self.node(at, Element::CodeBlock, p, Some(code.code.clone()));
            }
            DocBlock::Table(table) => {
                let id = self.node(at, Element::Table, Props::new(), None);
                let header = (!table.header.is_empty()).then_some(&table.header);
                let rows = header.into_iter().chain(&table.rows).enumerate();
                for (i, cells) in rows {
                    let mut p = Props::new();
                    if i == 0 && header.is_some() {
                        p.set_header_row(true);
                    }
                    let row = self.node(Some((id, i)), Element::TableRow, p, None);
                    for (col, cell) in cells.iter().enumerate() {
                        let mut p = Props::new();
                        match table.alignments.get(col) {
                            Some(Alignment::Left) => p.set_text_align(TextAlign::Left),
                            Some(Alignment::Center) => p.set_text_align(TextAlign::Center),
                            Some(Alignment::Right) => p.set_text_align(TextAlign::Right),
                            Some(Alignment::None) | None => {}
                        }
                        let id = self.node(Some((row, col)), Element::TableCell, p, None);
                        let runs = runs(cell);
                        if !runs.is_empty() {
                            self.words(Some((id, 0)), Element::Paragraph, Props::new(), runs);
                        }
                    }
                }
            }
            DocBlock::List(list) => {
                let mut p = Props::new();
                if let Some(start) = list.start {
                    p.set_list_start(start);
                }
                let id = self.node(at, Element::ItemList, p, None);
                for (i, blocks) in list.items.iter().enumerate() {
                    let item = self.node(Some((id, i)), Element::Item, Props::new(), None);
                    for (i, block) in blocks.iter().enumerate() {
                        self.block(item, i, block, depth + 1)?;
                    }
                }
            }
            DocBlock::Quote(blocks) => {
                let id = self.node(at, Element::Quote, Props::new(), None);
                for (i, block) in blocks.iter().enumerate() {
                    self.block(id, i, block, depth + 1)?;
                }
            }
            DocBlock::Image(image) => {
                let mut p = Props::new();
                if let Ok(src) = Url::written(&image.src) {
                    p.set_src(src);
                }
                let alt = Some(image.alt.clone());
                match &image.caption {
                    None => {
                        self.node(at, Element::Picture, p, alt);
                    }
                    Some(caption) => {
                        let id = self.node(at, Element::Figure, Props::new(), None);
                        self.node(Some((id, 0)), Element::Picture, p, alt);
                        let caption = runs(&[InlineSpan::text(caption)]);
                        self.words(Some((id, 1)), Element::Paragraph, Props::new(), caption);
                    }
                }
            }
            DocBlock::Rule => {
                self.node(at, Element::Rule, Props::new(), None);
            }
        }
        Ok(())
    }

    /// A paragraph or heading of `runs`, `as_written` when it has white space that a paragraph
    /// would lose.
    fn words(
        &mut self,
        at: Option<(NodeId, usize)>,
        element: Element,
        mut p: Props,
        runs: Vec<Run>,
    ) {
        let text: String = runs.iter().map(|r| r.text.as_str()).collect();
        if rweb_view::text::collapses(&text) {
            p.set_as_written(true);
        }
        let id = self.node(at, element, p, None);
        for (i, run) in runs.into_iter().enumerate() {
            let mut p = Props::new();
            let style = run.style;
            // The element says one thing, and the properties what it does not.
            let (element, said) = if let Some(href) = run.href {
                p.set_href(href);
                (Element::Link, 0)
            } else if style.has(Style::CODE) {
                (Element::Code, Style::CODE)
            } else if style.has(Style::STRONG) {
                (Element::Strong, Style::STRONG)
            } else if style.has(Style::EMPHASIS) {
                (Element::Emphasis, Style::EMPHASIS)
            } else if style.has(Style::STRUCK) {
                (Element::Struck, Style::STRUCK)
            } else {
                (Element::Text, 0)
            };
            let rest = Style(style.0 & !said);
            if rest.has(Style::CODE) {
                p.set_monospace(true);
            }
            if rest.has(Style::STRONG) {
                p.set_bold(true);
            }
            if rest.has(Style::EMPHASIS) {
                p.set_italic(true);
            }
            if rest.has(Style::STRUCK) {
                p.set_strikethrough(true);
            }
            self.node(Some((id, i)), element, p, Some(run.text));
        }
    }
}

// ---- a view tree as a document --------------------------------------------------------------

/// The reader of a content page's frames. It keeps no tree: each block is a tree of its own, so
/// what it needs of those before is how much there is.
#[derive(Clone, Debug, Default)]
pub struct ContentReader {
    /// What all the frames held.
    held: Held,
}

/// What the bounds on a whole page count: what an article holds.
#[derive(Clone, Copy, Debug, Default)]
struct Held {
    nodes: usize,
    bytes: usize,
    images: usize,
}

impl ContentReader {
    /// Reads the first frame: the document it holds, and the reader of the frames after it.
    pub fn first(bytes: &[u8]) -> Result<(Self, Document), ContentError> {
        let mut reader = Self::default();
        let mut doc = None;
        reader.articles(bytes, true, |tree, article| {
            let doc = doc.get_or_insert_with(|| {
                let title = tree.get(article).and_then(|n| n.props().title());
                Document {
                    title: title.map(str::to_owned),
                    blocks: Vec::new(),
                }
            });
            push_blocks(tree, article, &mut doc.blocks);
        })?;
        Ok((reader, doc.ok_or(ContentError::NotAnArticle)?))
    }

    /// Reads a frame after the first: the blocks it appends. A refused one changes nothing.
    pub fn more(&mut self, bytes: &[u8]) -> Result<Vec<DocBlock>, ContentError> {
        let mut blocks = Vec::new();
        self.articles(bytes, false, |tree, article| {
            push_blocks(tree, article, &mut blocks);
        })?;
        Ok(blocks)
    }

    /// Checks the articles of a frame, the `first` or one after it, and gives each to `read` with
    /// its root. Only the first of the first frame may be without a block.
    fn articles(
        &mut self,
        bytes: &[u8],
        first: bool,
        mut read: impl FnMut(&Tree, NodeId),
    ) -> Result<(), ContentError> {
        let mut held = self.held;
        let mut may_be_empty = first;
        for batch in batches(bytes) {
            let (at, batch) = batch?;
            let mut tree = Tree::new();
            tree.apply_snapshot(batch, &Limits::CONTENT)
                .map_err(|e| Error {
                    offset: at + e.offset,
                    ..e
                })?;
            let (article, node) = tree
                .root()
                .and_then(|id| Some((id, tree.get(id)?)))
                .filter(|(_, n)| n.kind().drawn() == Some(Element::Article))
                .ok_or(ContentError::NotAnArticle)?;
            if node.children().is_empty() && !may_be_empty {
                return Err(ContentError::NoBlock);
            }
            may_be_empty = false;
            held = held.and(Held::of(&tree), at)?;
            read(&tree, article);
        }
        // No tree at all.
        if may_be_empty {
            return Err(ContentError::NotAnArticle);
        }
        if bytes.is_empty() {
            return Err(ContentError::NoBlock);
        }
        self.held = held;
        Ok(())
    }
}

impl Held {
    /// What the article of `tree` holds.
    fn of(tree: &Tree) -> Self {
        Self {
            nodes: tree.len() - 1,
            bytes: tree.string_bytes(),
            images: tree.images(),
        }
    }

    /// Whether an article with this many nodes and bytes, whatever they are, is within every bound
    /// on what one tree holds: on how deep it is, how many a node has in it, and how long a text or
    /// a value is.
    fn is_small(self) -> bool {
        let l = &Limits::CONTENT;
        let nodes = [
            l.max_block_depth,
            l.max_depth - 1,
            l.max_runs,
            l.max_table_rows,
            l.max_table_columns,
        ];
        let bytes = [l.max_url_bytes, l.max_value_bytes, l.max_text_bytes];
        nodes.iter().all(|most| self.nodes <= *most) && bytes.iter().all(|most| self.bytes <= *most)
    }

    /// This and `more`, which begins at `offset`, within the bounds on one tree with the article.
    fn and(self, more: Self, offset: usize) -> Result<Self, ContentError> {
        let limits = &Limits::CONTENT;
        let all = Self {
            nodes: self.nodes + more.nodes,
            bytes: self.bytes + more.bytes,
            images: self.images + more.images,
        };
        let kind = if all.nodes + 1 > limits.max_nodes {
            ErrorKind::TooManyNodes {
                nodes: all.nodes + 1,
                limit: limits.max_nodes,
            }
        } else if all.bytes > limits.max_tree_bytes {
            ErrorKind::TreeTooLarge {
                bytes: all.bytes,
                limit: limits.max_tree_bytes,
            }
        } else if all.images > limits.max_images {
            ErrorKind::TooManyImages {
                images: all.images,
                limit: limits.max_images,
            }
        } else {
            return Ok(all);
        };
        Err(Error { offset, kind }.into())
    }
}

/// The children of `parent` as blocks. A box, and an element that is not known and has no known
/// fallback, is what is in it. The tree is bounded in depth, and so is this.
fn blocks(tree: &Tree, parent: NodeId) -> Vec<DocBlock> {
    let mut out = Vec::new();
    push_blocks(tree, parent, &mut out);
    out
}

fn push_blocks(tree: &Tree, parent: NodeId, out: &mut Vec<DocBlock>) {
    for &id in tree.get(parent).map_or(&[][..], |n| n.children()) {
        let Some(n) = tree.get(id) else { continue };
        let p = n.props();
        let text = || n.text().unwrap_or("").to_owned();
        match n.kind().drawn() {
            Some(Element::Paragraph) => out.push(DocBlock::Paragraph(spans(tree, id))),
            Some(Element::Heading) => out.push(DocBlock::Heading {
                level: p.heading_level().map_or(1, |l| l.clamp(1, 6) as u8),
                spans: spans(tree, id),
            }),
            Some(Element::ItemList) => out.push(DocBlock::List(ListBlock {
                start: p.list_start(),
                items: n.children().iter().map(|i| blocks(tree, *i)).collect(),
            })),
            Some(Element::Quote) => out.push(DocBlock::Quote(blocks(tree, id))),
            Some(Element::CodeBlock) => out.push(DocBlock::Code(CodeBlock {
                language: p.language().map(str::to_owned),
                code: text(),
            })),
            Some(Element::Table) => out.push(DocBlock::Table(table(tree, n.children()))),
            Some(Element::Rule) => out.push(DocBlock::Rule),
            Some(Element::Picture | Element::Image) => out.push(DocBlock::Image(picture(n))),
            Some(Element::Figure) => push_figure(tree, id, out),
            _ if n.text().is_some() => {
                // A text beside blocks: a paragraph of its own.
                if !text().is_empty() {
                    out.push(DocBlock::text(text()));
                }
            }
            _ => push_blocks(tree, id, out),
        }
    }
}

fn is_image(element: &Element) -> bool {
    matches!(element, Element::Image | Element::Picture)
}

fn picture(n: &rweb_view::Node) -> ImageBlock {
    let src = n.props().src().map_or("", |u| u.as_str());
    ImageBlock::new(src, n.text().unwrap_or(""))
}

/// A figure: one picture with one paragraph is an image with its caption, and anything else is
/// its blocks, one after another.
fn push_figure(tree: &Tree, id: NodeId, out: &mut Vec<DocBlock>) {
    let children = tree.get(id).map_or(&[][..], |n| n.children());
    let drawn = |id: &NodeId| tree.get(*id).and_then(|n| n.kind().drawn());
    if let [first, second] = children
        && let Some(n) = tree.get(*first)
        && let Some(Element::Picture | Element::Image) = drawn(first)
        && drawn(second) == Some(Element::Paragraph)
    {
        let caption = rweb_view::text::runs(tree, *second);
        let caption: String = caption.iter().map(|(_, text)| text.as_ref()).collect();
        out.push(DocBlock::Image(picture(n).caption(caption)));
    } else {
        push_blocks(tree, id, out);
    }
}

fn table(tree: &Tree, rows: &[NodeId]) -> TableBlock {
    let mut out = TableBlock::default();
    for (i, row) in rows.iter().enumerate() {
        let Some(n) = tree.get(*row) else { continue };
        let mut cells: Vec<TableCell> = Vec::with_capacity(n.children().len());
        for (col, id) in n.children().iter().enumerate() {
            let align = tree.get(*id).and_then(|c| c.props().text_align());
            if let Some(align) = align {
                if out.alignments.len() <= col {
                    out.alignments.resize(col + 1, Alignment::None);
                }
                // The first cell of a column that says it says it for the column.
                if out.alignments[col] == Alignment::None {
                    out.alignments[col] = match align {
                        TextAlign::Left => Alignment::Left,
                        TextAlign::Center => Alignment::Center,
                        TextAlign::Right => Alignment::Right,
                    };
                }
            }
            cells.push(cell(tree, *id));
        }
        if i == 0 && n.props().header_row() == Some(true) {
            out.header = cells;
        } else {
            out.rows.push(cells);
        }
    }
    out
}

/// A cell as one text: the spans of its blocks, a line for each.
fn cell(tree: &Tree, id: NodeId) -> TableCell {
    let mut lines: Vec<TableCell> = Vec::new();
    cell_lines(&blocks(tree, id), &mut lines);
    let mut out = TableCell::new();
    for (i, line) in lines.into_iter().enumerate() {
        if i > 0 {
            out.push(InlineSpan::LineBreak);
        }
        out.extend(line);
    }
    out
}

fn cell_lines(blocks: &[DocBlock], lines: &mut Vec<TableCell>) {
    for block in blocks {
        match block {
            DocBlock::Paragraph(spans) | DocBlock::Heading { spans, .. } => {
                lines.push(spans.clone())
            }
            DocBlock::Code(c) => lines.push(vec![InlineSpan::code(&c.code)]),
            DocBlock::Table(t) => {
                for row in std::iter::once(&t.header).chain(&t.rows) {
                    lines.extend(row.iter().cloned());
                }
            }
            DocBlock::List(l) => l.items.iter().for_each(|i| cell_lines(i, lines)),
            DocBlock::Quote(q) => cell_lines(q, lines),
            DocBlock::Image(i) => {
                lines.push(vec![InlineSpan::text(&i.alt)]);
                lines.extend(i.caption.iter().map(|c| vec![InlineSpan::text(c)]));
            }
            DocBlock::Rule => {}
        }
    }
}

/// The spans of paragraph or heading `id`: runs next to each other that lead to one place are one
/// link, and a line break in a text is one.
fn spans(tree: &Tree, id: NodeId) -> Vec<InlineSpan> {
    let mut out: Vec<InlineSpan> = Vec::new();
    for (id, text) in rweb_view::text::runs(tree, id) {
        let Some(n) = tree.get(id) else { continue };
        let (element, p) = (n.kind().drawn(), n.props());
        // On a plain text these say nothing (`docs/VIEW.md`, section 19).
        let run = !matches!(element, Some(Element::Text) | None);
        let is = |e: Element, prop: Prop| {
            let said = match prop {
                Prop::Bold => p.bold(),
                Prop::Italic => p.italic(),
                Prop::Monospace => p.monospace(),
                _ => p.strikethrough(),
            };
            element == Some(e) || run && said == Some(true)
        };
        // A line break in code is a character of the code.
        let mut words: Vec<InlineSpan> = Vec::new();
        if is(Element::Code, Prop::Monospace) {
            words.extend((!text.is_empty()).then(|| InlineSpan::code(text)));
        } else {
            for (i, line) in text.split('\n').enumerate() {
                if i > 0 {
                    words.push(InlineSpan::LineBreak);
                }
                words.extend((!line.is_empty()).then(|| InlineSpan::text(line)));
            }
        }
        if words.is_empty() {
            continue;
        }
        if is(Element::Emphasis, Prop::Italic) {
            words = vec![InlineSpan::Emphasis(words)];
        }
        if is(Element::Strong, Prop::Bold) {
            words = vec![InlineSpan::Strong(words)];
        }
        if is(Element::Struck, Prop::Strikethrough) {
            words = vec![InlineSpan::Strikethrough(words)];
        }
        match (element == Some(Element::Link)).then(|| p.href()).flatten() {
            None => out.extend(words),
            Some(to) => match out.last_mut() {
                Some(InlineSpan::Link { href, spans }) if href == to.as_str() => {
                    spans.extend(words);
                }
                _ => out.push(InlineSpan::Link {
                    href: to.as_str().to_owned(),
                    spans: words,
                }),
            },
        }
    }
    out
}
