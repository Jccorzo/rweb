//! The document model: structured text a page hands to the document view, and that the server
//! turns into HTML or Markdown for clients that do not run pages.
//!
//! These are plain data (serde, postcard on the wire) with builders; nothing here renders.
//! They use only serde's default representations (externally tagged enums, no `flatten`,
//! `untagged` or `skip_serializing_if`), so the same declarations also work in code running on
//! the bytecode VM.
//!
//! ```
//! use rweb::doc::{CodeBlock, DocBlock, Document, InlineSpan, TableBlock};
//!
//! let doc = Document::new()
//!     .title("Order #42")
//!     .block(DocBlock::heading(1, "Order #42"))
//!     .block(DocBlock::paragraph([
//!         InlineSpan::text("Status: "),
//!         InlineSpan::strong("shipped"),
//!     ]))
//!     .block(TableBlock::new(["SKU", "Qty"]).row(["A-1", "2"]).into())
//!     .block(CodeBlock::new("let x = 1;").language("rust").into());
//! assert_eq!(doc.blocks.len(), 4);
//! ```

use serde::{Deserialize, Serialize};

mod describe;
pub mod markdown;

/// A document: an optional title and its blocks in order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Document {
    /// The title (the HTML `<title>`, the first Markdown heading when the blocks have none).
    pub title: Option<String>,
    /// The blocks, top to bottom.
    pub blocks: Vec<DocBlock>,
}

impl Document {
    /// An empty document.
    pub fn new() -> Self {
        Self::default()
    }

    /// With a title.
    #[must_use]
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// With one more block.
    #[must_use]
    pub fn block(mut self, block: DocBlock) -> Self {
        self.blocks.push(block);
        self
    }

    /// With more blocks.
    #[must_use]
    pub fn blocks(mut self, blocks: impl IntoIterator<Item = DocBlock>) -> Self {
        self.blocks.extend(blocks);
        self
    }
}

/// One block of a document.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DocBlock {
    /// A heading, level 1 to 6.
    Heading {
        /// 1 (largest) to 6.
        level: u8,
        /// The heading's text.
        spans: Vec<InlineSpan>,
    },
    /// A paragraph.
    Paragraph(Vec<InlineSpan>),
    /// Preformatted code.
    Code(CodeBlock),
    /// A table.
    Table(TableBlock),
    /// A bulleted or numbered list.
    List(ListBlock),
    /// A quotation of other blocks.
    Quote(Vec<DocBlock>),
    /// An image.
    Image(ImageBlock),
    /// A horizontal rule.
    Rule,
}

impl DocBlock {
    /// A heading; `level` is clamped to 1..=6.
    pub fn heading(level: u8, text: impl Into<String>) -> Self {
        Self::Heading {
            level: level.clamp(1, 6),
            spans: vec![InlineSpan::text(text)],
        }
    }

    /// A paragraph of spans.
    pub fn paragraph(spans: impl IntoIterator<Item = InlineSpan>) -> Self {
        Self::Paragraph(spans.into_iter().collect())
    }

    /// A paragraph of plain text.
    pub fn text(text: impl Into<String>) -> Self {
        Self::Paragraph(vec![InlineSpan::text(text)])
    }

    /// A quotation.
    pub fn quote(blocks: impl IntoIterator<Item = DocBlock>) -> Self {
        Self::Quote(blocks.into_iter().collect())
    }
}

impl From<CodeBlock> for DocBlock {
    fn from(block: CodeBlock) -> Self {
        Self::Code(block)
    }
}

impl From<TableBlock> for DocBlock {
    fn from(block: TableBlock) -> Self {
        Self::Table(block)
    }
}

impl From<ListBlock> for DocBlock {
    fn from(block: ListBlock) -> Self {
        Self::List(block)
    }
}

impl From<ImageBlock> for DocBlock {
    fn from(block: ImageBlock) -> Self {
        Self::Image(block)
    }
}

/// Text inside a block.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum InlineSpan {
    /// Plain text.
    Text(String),
    /// Emphasized (italic) spans.
    Emphasis(Vec<InlineSpan>),
    /// Strong (bold) spans.
    Strong(Vec<InlineSpan>),
    /// Struck-through spans.
    Strikethrough(Vec<InlineSpan>),
    /// Inline code.
    Code(String),
    /// A link.
    Link {
        /// The target URL.
        href: String,
        /// The link's text.
        spans: Vec<InlineSpan>,
    },
    /// A hard line break.
    LineBreak,
}

impl InlineSpan {
    /// Plain text.
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text(text.into())
    }

    /// Bold text.
    pub fn strong(text: impl Into<String>) -> Self {
        Self::Strong(vec![Self::text(text)])
    }

    /// Italic text.
    pub fn emphasis(text: impl Into<String>) -> Self {
        Self::Emphasis(vec![Self::text(text)])
    }

    /// Inline code.
    pub fn code(code: impl Into<String>) -> Self {
        Self::Code(code.into())
    }

    /// A link with plain text.
    pub fn link(href: impl Into<String>, text: impl Into<String>) -> Self {
        Self::Link {
            href: href.into(),
            spans: vec![Self::text(text)],
        }
    }
}

impl From<&str> for InlineSpan {
    fn from(text: &str) -> Self {
        Self::text(text)
    }
}

impl From<String> for InlineSpan {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

/// Preformatted code, with an optional language for highlighting.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CodeBlock {
    /// The language (`rust`, `toml`), if known.
    pub language: Option<String>,
    /// The code, lines separated by `\n`.
    pub code: String,
}

impl CodeBlock {
    /// Code without a language.
    pub fn new(code: impl Into<String>) -> Self {
        Self {
            language: None,
            code: code.into(),
        }
    }

    /// With a language.
    #[must_use]
    pub fn language(mut self, language: impl Into<String>) -> Self {
        self.language = Some(language.into());
        self
    }
}

/// Horizontal alignment of a table column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Alignment {
    /// Unspecified.
    #[default]
    None,
    /// Left.
    Left,
    /// Centered.
    Center,
    /// Right.
    Right,
}

/// One table cell: its spans.
pub type TableCell = Vec<InlineSpan>;

/// A table: a header row, body rows and per-column alignment. Rows shorter than the header
/// are padded with empty cells by whoever renders them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TableBlock {
    /// Alignment per column; missing entries are [`Alignment::None`].
    pub alignments: Vec<Alignment>,
    /// The header cells.
    pub header: Vec<TableCell>,
    /// The body rows.
    pub rows: Vec<Vec<TableCell>>,
}

impl TableBlock {
    /// A table with a plain-text header.
    pub fn new<S: Into<String>>(header: impl IntoIterator<Item = S>) -> Self {
        Self {
            alignments: Vec::new(),
            header: header
                .into_iter()
                .map(|s| vec![InlineSpan::text(s)])
                .collect(),
            rows: Vec::new(),
        }
    }

    /// With column alignments.
    #[must_use]
    pub fn align(mut self, alignments: impl IntoIterator<Item = Alignment>) -> Self {
        self.alignments = alignments.into_iter().collect();
        self
    }

    /// With one more row of plain-text cells.
    #[must_use]
    pub fn row<S: Into<String>>(mut self, cells: impl IntoIterator<Item = S>) -> Self {
        self.rows.push(
            cells
                .into_iter()
                .map(|s| vec![InlineSpan::text(s)])
                .collect(),
        );
        self
    }

    /// With one more row of cells made of spans.
    #[must_use]
    pub fn row_spans(mut self, cells: impl IntoIterator<Item = TableCell>) -> Self {
        self.rows.push(cells.into_iter().collect());
        self
    }
}

/// A list. Each item is a sequence of blocks (usually one paragraph).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ListBlock {
    /// `Some(n)`: numbered from `n`. `None`: bulleted.
    pub start: Option<u32>,
    /// The items.
    pub items: Vec<Vec<DocBlock>>,
}

impl ListBlock {
    /// A bulleted list of plain-text items.
    pub fn bulleted<S: Into<String>>(items: impl IntoIterator<Item = S>) -> Self {
        Self {
            start: None,
            items: items.into_iter().map(|s| vec![DocBlock::text(s)]).collect(),
        }
    }

    /// A numbered list of plain-text items, starting at 1.
    pub fn numbered<S: Into<String>>(items: impl IntoIterator<Item = S>) -> Self {
        Self {
            start: Some(1),
            ..Self::bulleted(items)
        }
    }

    /// With one more item made of blocks.
    #[must_use]
    pub fn item(mut self, blocks: impl IntoIterator<Item = DocBlock>) -> Self {
        self.items.push(blocks.into_iter().collect());
        self
    }
}

/// An image.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ImageBlock {
    /// The image URL.
    pub src: String,
    /// Text describing it, for readers that do not see it.
    pub alt: String,
    /// An optional caption.
    pub caption: Option<String>,
}

impl ImageBlock {
    /// An image with its description.
    pub fn new(src: impl Into<String>, alt: impl Into<String>) -> Self {
        Self {
            src: src.into(),
            alt: alt.into(),
            caption: None,
        }
    }

    /// With a caption.
    #[must_use]
    pub fn caption(mut self, caption: impl Into<String>) -> Self {
        self.caption = Some(caption.into());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Document {
        Document::new()
            .title("Doc")
            .block(DocBlock::heading(9, "Big"))
            .block(DocBlock::paragraph([
                "plain".into(),
                InlineSpan::link("https://example.com", "a link"),
                InlineSpan::LineBreak,
                InlineSpan::code("x"),
            ]))
            .block(ListBlock::numbered(["one", "two"]).into())
            .block(DocBlock::quote([DocBlock::Rule]))
            .block(
                TableBlock::new(["a", "b"])
                    .align([Alignment::Left, Alignment::Right])
                    .row(["1", "2"])
                    .into(),
            )
            .block(ImageBlock::new("/a.png", "A").caption("cap").into())
    }

    #[test]
    fn builders_fill_the_data() {
        let doc = sample();
        assert_eq!(
            doc.blocks[0],
            DocBlock::Heading {
                level: 6,
                spans: vec![InlineSpan::text("Big")]
            }
        );
        let DocBlock::List(list) = &doc.blocks[2] else {
            panic!()
        };
        assert_eq!(list.start, Some(1));
        assert_eq!(list.items.len(), 2);
    }

    #[test]
    fn round_trips_through_postcard_and_json() {
        let doc = sample();
        let bytes = postcard::to_allocvec(&doc).unwrap();
        assert_eq!(postcard::from_bytes::<Document>(&bytes).unwrap(), doc);
        let json = serde_json::to_string(&doc).unwrap();
        assert_eq!(serde_json::from_str::<Document>(&json).unwrap(), doc);
    }
}
