//! An answer's Markdown as the blocks of a document.
//!
//! What an AI service writes is as little trusted as a page. A block nests at most [`MAX_DEPTH`]
//! deep: what is deeper joins what it is in. A link leads only where the browser opens an address
//! ([`address_of_link`]); another is its text. An image is never loaded, for its URL can carry
//! what the service was told to a server of someone else's: it is a link with the text that stands
//! for it. HTML is the text it is written as.

use pulldown_cmark::{Alignment as Column, CodeBlockKind, Event, Options, Parser, Tag};
use rweb::doc::{Alignment, CodeBlock, DocBlock, InlineSpan, ListBlock, TableBlock, TableCell};

use super::{MAX_TITLE_BYTES, shortened};
use crate::address::Address;

/// How many parts of a text are open at once, the whole text among them: how deep its blocks, and
/// the spans in them, nest.
const MAX_DEPTH: usize = 24;

/// The blocks of `text`. One that is not finished, as while it arrives, is read as if it ended
/// here.
pub(crate) fn blocks(text: &str) -> Vec<DocBlock> {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    let mut reader = Reader {
        open: vec![Part::new(Kind::Blocks)],
        too_deep: 0,
    };
    for event in Parser::new_ext(text, options) {
        reader.event(event);
    }
    while reader.open.len() > 1 {
        reader.close();
    }
    reader.open.pop().map_or_else(Vec::new, Part::into_blocks)
}

/// What an open part of the text becomes when it ends.
enum Kind {
    /// The whole text.
    Blocks,
    Quote,
    List(ListBlock),
    Item,
    Paragraph,
    Heading(u8),
    Code(CodeBlock),
    /// Text as it is written: HTML.
    Written(String),
    Table(TableBlock),
    Row(Vec<TableCell>),
    Cell,
    Emphasis,
    Strong,
    Struck,
    /// A link, or an image: where it leads, when the browser goes there.
    Link(Option<String>),
}

/// A part of the text that has begun and not ended: the blocks in it, and the spans after them.
struct Part {
    kind: Kind,
    blocks: Vec<DocBlock>,
    spans: Vec<InlineSpan>,
}

impl Part {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            blocks: Vec::new(),
            spans: Vec::new(),
        }
    }

    /// The spans that no block holds yet (an item of a list without blank lines has no paragraph
    /// of its own) become a paragraph.
    fn settle(&mut self) {
        if !self.spans.is_empty() {
            let spans = std::mem::take(&mut self.spans);
            self.blocks.push(DocBlock::Paragraph(spans));
        }
    }

    fn into_blocks(mut self) -> Vec<DocBlock> {
        self.settle();
        self.blocks
    }

    fn text(&mut self, text: &str) {
        match (&mut self.kind, self.spans.last_mut()) {
            (Kind::Code(code), _) => code.code.push_str(text),
            (Kind::Written(written), _) => written.push_str(text),
            (_, Some(InlineSpan::Text(before))) => before.push_str(text),
            _ => self.spans.push(InlineSpan::text(text)),
        }
    }
}

struct Reader {
    /// The parts that have begun, the outermost first: never empty.
    open: Vec<Part>,
    /// How many have begun inside the last of them that are too deep to be parts of their own.
    too_deep: usize,
}

impl Reader {
    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => {
                // A list and a table have a place only for their items and rows, so one begins
                // only where those can too.
                let room = match tag {
                    Tag::List(_) => 2,
                    Tag::Table(_) => 3,
                    _ => 1,
                };
                if self.too_deep > 0 || self.open.len() + room > MAX_DEPTH {
                    self.too_deep += 1;
                } else {
                    self.open.push(Part::new(kind(tag)));
                }
            }
            Event::End(_) if self.too_deep > 0 => {
                self.too_deep -= 1;
                self.text(" ");
            }
            Event::End(_) => self.close(),
            Event::Text(text)
            | Event::Html(text)
            | Event::InlineHtml(text)
            | Event::InlineMath(text)
            | Event::DisplayMath(text)
            | Event::FootnoteReference(text) => self.text(&text),
            Event::Code(code) => self.span(InlineSpan::code(&*code)),
            Event::SoftBreak => self.text(" "),
            Event::HardBreak => self.span(InlineSpan::LineBreak),
            Event::Rule => self.block(DocBlock::Rule),
            // Not asked for: an item that starts with `[ ]` says so in its text.
            Event::TaskListMarker(_) => {}
        }
    }

    fn text(&mut self, text: &str) {
        if let Some(part) = self.open.last_mut() {
            part.text(text);
        }
    }

    fn span(&mut self, span: InlineSpan) {
        if let Some(part) = self.open.last_mut() {
            part.spans.push(span);
        }
    }

    fn block(&mut self, block: DocBlock) {
        if let Some(part) = self.open.last_mut() {
            part.settle();
            part.blocks.push(block);
        }
    }

    /// The last part that has begun ends: it goes into the one around it.
    fn close(&mut self) {
        if self.open.len() < 2 {
            return;
        }
        let Some(mut part) = self.open.pop() else {
            return;
        };
        match std::mem::replace(&mut part.kind, Kind::Blocks) {
            Kind::Blocks => {}
            Kind::Quote => self.block(DocBlock::Quote(part.into_blocks())),
            Kind::List(list) => self.block(list.into()),
            Kind::Item => {
                let item = part.into_blocks();
                if let Some(Kind::List(list)) = self.around() {
                    list.items.push(item);
                }
            }
            Kind::Paragraph => self.block(DocBlock::Paragraph(part.spans)),
            Kind::Heading(level) => self.block(DocBlock::Heading {
                level,
                spans: part.spans,
            }),
            Kind::Code(mut code) => {
                if code.code.ends_with('\n') {
                    code.code.pop();
                }
                self.block(code.into());
            }
            Kind::Written(text) => self.block(DocBlock::text(text.trim_end())),
            Kind::Table(table) => self.block(table.into()),
            Kind::Row(cells) => {
                if let Some(Kind::Table(table)) = self.around() {
                    if table.header.is_empty() {
                        table.header = cells;
                    } else {
                        table.rows.push(cells);
                    }
                }
            }
            Kind::Cell => {
                if let Some(Kind::Row(cells)) = self.around() {
                    cells.push(part.spans);
                }
            }
            Kind::Emphasis => self.span(InlineSpan::Emphasis(part.spans)),
            Kind::Strong => self.span(InlineSpan::Strong(part.spans)),
            Kind::Struck => self.span(InlineSpan::Strikethrough(part.spans)),
            Kind::Link(None) => {
                for span in part.spans {
                    self.span(span);
                }
            }
            Kind::Link(Some(href)) => {
                if part.spans.is_empty() {
                    part.spans.push(InlineSpan::text(&href));
                }
                self.span(InlineSpan::Link {
                    href,
                    spans: part.spans,
                });
            }
        }
    }

    fn around(&mut self) -> Option<&mut Kind> {
        self.open.last_mut().map(|part| &mut part.kind)
    }
}

/// What the part `tag` begins becomes.
fn kind(tag: Tag<'_>) -> Kind {
    match tag {
        Tag::Heading { level, .. } => Kind::Heading(level as u8),
        Tag::BlockQuote(_) => Kind::Quote,
        Tag::CodeBlock(code) => Kind::Code(match code {
            CodeBlockKind::Fenced(info) => match info.split_whitespace().next() {
                Some(language) => CodeBlock::new("").language(language),
                None => CodeBlock::new(""),
            },
            CodeBlockKind::Indented => CodeBlock::new(""),
        }),
        Tag::HtmlBlock => Kind::Written(String::new()),
        Tag::List(start) => Kind::List(ListBlock {
            start: start.map(|n| u32::try_from(n).unwrap_or(u32::MAX)),
            items: Vec::new(),
        }),
        Tag::Item => Kind::Item,
        Tag::Table(columns) => Kind::Table(TableBlock {
            alignments: columns
                .into_iter()
                .map(|c| match c {
                    Column::None => Alignment::None,
                    Column::Left => Alignment::Left,
                    Column::Center => Alignment::Center,
                    Column::Right => Alignment::Right,
                })
                .collect(),
            ..TableBlock::default()
        }),
        Tag::TableHead | Tag::TableRow => Kind::Row(Vec::new()),
        Tag::TableCell => Kind::Cell,
        Tag::Emphasis => Kind::Emphasis,
        Tag::Strong => Kind::Strong,
        Tag::Strikethrough => Kind::Struck,
        Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
            let leads = address_of_link(&dest_url).is_ok();
            Kind::Link(leads.then(|| dest_url.to_string()))
        }
        // The others are not asked for; each is a paragraph of its text.
        Tag::Paragraph
        | Tag::FootnoteDefinition(_)
        | Tag::DefinitionList
        | Tag::DefinitionListTitle
        | Tag::DefinitionListDefinition
        | Tag::Superscript
        | Tag::Subscript
        | Tag::MetadataBlock(_) => Kind::Paragraph,
    }
}

/// Where link `href` of an answer leads, or why nowhere. An answer is on no site, so there is nothing
/// that what it names could be relative to: it is a whole URL the browser opens, or no address.
pub(crate) fn address_of_link(href: &str) -> Result<Address, String> {
    if !href.contains("://") {
        let href = shortened(href, MAX_TITLE_BYTES);
        return Err(format!(
            "`{href}` is not a whole address, and an answer has none that would complete it"
        ));
    }
    Address::parse(href).map_err(|refused| refused.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str) -> InlineSpan {
        InlineSpan::text(t)
    }

    #[test]
    fn markdown_becomes_the_blocks_it_says() {
        let read = blocks(
            "# Tides\n\nHigh at **noon** and *six*, ~~never~~ `x = 1`\nat [the pier](https://pier.test/a).  \nBring a hat.\n\n\
             - one\n- two\n  1. in it\n\n> said\n\n```rust ignore\nlet a = 1;\n\nlet b;\n```\n\n---\n\n\
             | Day | High |\n|:--|--:|\n| Mon | 12 |\n| Tue |\n",
        );
        assert_eq!(
            read,
            [
                DocBlock::heading(1, "Tides"),
                DocBlock::paragraph([
                    text("High at "),
                    InlineSpan::strong("noon"),
                    text(" and "),
                    InlineSpan::emphasis("six"),
                    text(", "),
                    InlineSpan::Strikethrough(vec![text("never")]),
                    text(" "),
                    InlineSpan::code("x = 1"),
                    text(" at "),
                    InlineSpan::link("https://pier.test/a", "the pier"),
                    text("."),
                    InlineSpan::LineBreak,
                    text("Bring a hat."),
                ]),
                ListBlock::default()
                    .item([DocBlock::text("one")])
                    .item([DocBlock::text("two"), ListBlock::numbered(["in it"]).into()])
                    .into(),
                DocBlock::quote([DocBlock::text("said")]),
                CodeBlock::new("let a = 1;\n\nlet b;")
                    .language("rust")
                    .into(),
                DocBlock::Rule,
                TableBlock::new(["Day", "High"])
                    .align([Alignment::Left, Alignment::Right])
                    .row(["Mon", "12"])
                    .row_spans([vec![text("Tue")], vec![]])
                    .into(),
            ]
        );
    }

    #[test]
    fn what_has_not_ended_is_read_as_far_as_it_goes() {
        assert_eq!(blocks(""), []);
        assert_eq!(
            blocks("so:\n\n```zig\nconst a"),
            [
                DocBlock::text("so:"),
                CodeBlock::new("const a").language("zig").into()
            ]
        );
        assert_eq!(blocks("a **b"), [DocBlock::text("a **b")]);
    }

    #[test]
    fn nothing_is_loaded_and_no_link_leads_where_the_browser_does_not_go() {
        // An image's URL can say what the service was told: it is a link the user may follow.
        assert_eq!(
            blocks("![a chart](https://log.test/?q=secret) ![](https://log.test/)"),
            [DocBlock::paragraph([
                InlineSpan::link("https://log.test/?q=secret", "a chart"),
                text(" "),
                InlineSpan::link("https://log.test/", "https://log.test/"),
            ])]
        );
        for (link, rest) in [
            ("[x](javascript:alert(1))", "x"),
            ("[x](data:text/html,y)", "x"),
            ("[x](http://plain.test/)", "x"),
            ("[x](/orders)", "x"),
            // A file beside it, not a site.
            ("[x](notes.md)", "x"),
            ("![x](file:///etc/passwd)", "x"),
            ("<b onclick=\"y()\">x</b>", "<b onclick=\"y()\">x</b>"),
        ] {
            assert_eq!(blocks(link), [DocBlock::text(rest)], "{link}");
        }
        assert_eq!(
            blocks("<script>\nx()\n</script>\n"),
            [DocBlock::text("<script>\nx()\n</script>")]
        );
    }

    /// How deep `blocks` nest, spans included.
    fn depth(blocks: &[DocBlock]) -> usize {
        fn spans(s: &[InlineSpan]) -> usize {
            s.iter()
                .map(|s| match s {
                    InlineSpan::Emphasis(s)
                    | InlineSpan::Strong(s)
                    | InlineSpan::Strikethrough(s)
                    | InlineSpan::Link { spans: s, .. } => 1 + spans(s),
                    _ => 1,
                })
                .max()
                .unwrap_or(0)
        }
        blocks
            .iter()
            .map(|b| {
                1 + match b {
                    DocBlock::Quote(b) => depth(b),
                    DocBlock::List(l) => l.items.iter().map(|i| depth(i)).max().unwrap_or(0),
                    DocBlock::Paragraph(s) => spans(s),
                    _ => 0,
                }
            })
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn blocks_nest_only_so_deep_and_no_text_is_lost() {
        for deep in [
            format!("{}end", "> ".repeat(100_000)),
            format!("{}end", "- ".repeat(100_000)),
            format!(
                "{}end{}",
                "*a **b ".repeat(20_000),
                " b** a*".repeat(20_000)
            ),
            format!(
                "{}end{}",
                "[".repeat(20_000),
                "](https://a.test/)".repeat(20_000)
            ),
        ] {
            let read = blocks(&deep);
            // The last part can be a block whose text is a paragraph in it.
            assert!(depth(&read) <= MAX_DEPTH + 1, "{}", depth(&read));
            // The document view reads it, and finds the text.
            let index = rweb_flow::flat::DocIndex::new(&read);
            assert!(index.blocks.iter().any(|b| b.text.contains("end")));
        }
    }
}
