//! Helpers for tests and benches: the bundled font and a generated article.
//!
//! The font is Fira Mono Medium (SIL Open Font License 1.1, `fonts/FiraMono-LICENSE`). It is
//! monospaced, so expected line breaks can be computed from one advance.

use rweb::doc::{CodeBlock, DocBlock, Document, ImageBlock, InlineSpan, ListBlock, TableBlock};

use crate::shaper::HarfRustShaper;
use crate::theme::Theme;

/// The bundled font's bytes.
pub fn bundled_font() -> &'static [u8] {
    include_bytes!("../fonts/FiraMono-Medium.ttf")
}

/// A HarfRust shaper with the bundled font registered under the default theme's body and code
/// families (every style resolves to it).
pub fn harfrust_shaper() -> HarfRustShaper {
    let theme = Theme::default();
    let mut s = HarfRustShaper::new();
    for family in [&theme.body_font.family, &theme.mono_font.family] {
        s.add_font(family, 500, false, bundled_font().to_vec())
            .expect("the bundled font parses");
    }
    s
}

const WORDS: &[&str] = &[
    "the",
    "order",
    "ships",
    "from",
    "a",
    "warehouse",
    "near",
    "river",
    "and",
    "card",
    "theme",
    "payment",
    "settles",
    "after",
    "review",
    "of",
    "every",
    "line",
    "item",
    "customer",
    "notes",
    "quietly",
    "within",
    "two",
    "days",
    "carrier",
    "label",
    "prints",
    "invoice",
    "total",
    "includes",
    "tax",
    "refund",
    "window",
    "closes",
    "support",
    "answers",
    "questions",
    "about",
    "delivery",
    "address",
    "changes",
    "before",
    "dispatch",
    "stock",
    "levels",
    "update",
    "each",
    "night",
    "report",
    "lists",
    "returns",
    "by",
    "reason",
    "packaging",
    "recycled",
    "materials",
    "only",
    "fragile",
    "goods",
    "travel",
    "separately",
    "with",
    "extra",
    "padding",
    "tracking",
];

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // SplitMix64: deterministic and dependency-free.
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn word(&mut self) -> &'static str {
        WORDS[self.below(WORDS.len())]
    }

    fn sentence(&mut self, words: usize) -> String {
        let mut s = String::new();
        for i in 0..words {
            if i > 0 {
                s.push(' ');
            }
            let w = self.word();
            if i == 0 {
                let mut c = w.chars();
                s.extend(c.next().map(|c| c.to_ascii_uppercase()));
                s.push_str(c.as_str());
            } else {
                s.push_str(w);
            }
        }
        s.push('.');
        s
    }
}

/// The number of words in a document's text (white-space separated).
pub fn word_count(doc: &Document) -> usize {
    let index = crate::flat::DocIndex::new(&doc.blocks);
    index
        .blocks
        .iter()
        .map(|b| b.text.split_whitespace().count())
        .sum()
}

/// A deterministic article of about `words` words: sections with headings, paragraphs with
/// strong, emphasized, code and linked spans, bulleted and numbered lists, quotations, code
/// blocks, a table every few sections, images and rules.
pub fn article(words: usize) -> Document {
    let mut r = Rng(0x5EED);
    let mut doc = Document::new().title("A long article");
    doc.blocks.push(DocBlock::heading(1, "A long article"));
    let mut count = 3;
    let mut section = 0;
    while count < words {
        section += 1;
        let title = format!("Section {section}: {}", r.sentence(3).trim_end_matches('.'));
        count += title.split_whitespace().count();
        doc.blocks.push(DocBlock::heading(2, title));
        for p in 0..5 {
            let mut spans = Vec::new();
            for s in 0..4 + r.below(4) {
                let n = 8 + r.below(12);
                let text = r.sentence(n);
                count += n;
                spans.push(match (s + p + section) % 7 {
                    1 => InlineSpan::Strong(vec![InlineSpan::text(text)]),
                    3 => InlineSpan::Emphasis(vec![InlineSpan::text(text)]),
                    5 => InlineSpan::link(format!("https://example.com/s{section}/p{p}"), text),
                    _ => InlineSpan::text(text),
                });
                spans.push(InlineSpan::text(" "));
                if s == 1 && p % 2 == 0 {
                    spans.push(InlineSpan::code("order.total()"));
                    spans.push(InlineSpan::text(" "));
                    count += 1;
                }
            }
            spans.pop();
            doc.blocks.push(DocBlock::Paragraph(spans));
        }
        match section % 4 {
            0 => {
                let items: Vec<String> = (0..4).map(|_| r.sentence(6)).collect();
                count += 24;
                doc.blocks.push(ListBlock::bulleted(items).into());
            }
            1 => {
                let items: Vec<String> = (0..3).map(|_| r.sentence(7)).collect();
                count += 21;
                let nested: DocBlock = ListBlock::bulleted([r.sentence(4), r.sentence(4)]).into();
                count += 8;
                doc.blocks.push(
                    ListBlock::numbered(items)
                        .item([DocBlock::text(r.sentence(5)), nested])
                        .into(),
                );
                count += 5;
            }
            2 => {
                let code = (0..6)
                    .map(|i| format!("let {} = card.{}({i});", r.word(), r.word()))
                    .collect::<Vec<_>>()
                    .join("\n");
                count += 24;
                doc.blocks
                    .push(CodeBlock::new(code).language("rust").into());
            }
            _ => {
                doc.blocks
                    .push(DocBlock::quote([DocBlock::text(r.sentence(14))]));
                count += 14;
            }
        }
        if section % 5 == 0 {
            let mut t = TableBlock::new(["Item", "Quantity", "Notes"]);
            for i in 0..4 {
                t = t.row([r.word().to_owned(), format!("{}", i * 3 + 1), r.sentence(5)]);
                count += 7;
            }
            doc.blocks.push(t.into());
        }
        if section % 7 == 0 {
            doc.blocks.push(DocBlock::Image(
                ImageBlock::new(
                    format!("https://example.com/img/{section}.png"),
                    r.sentence(4),
                )
                .caption(r.sentence(6)),
            ));
            count += 10;
            doc.blocks.push(DocBlock::Rule);
        }
    }
    doc
}
