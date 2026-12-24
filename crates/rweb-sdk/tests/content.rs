//! A document as a content page (`rweb::doc::content`): every document has a view tree a reader
//! takes, with the same text; it may be cut between any two blocks; and a reader of its frames
//! takes nothing but articles with blocks.

use proptest::prelude::*;
use rweb::doc::content::{Content, ContentError, ContentReader};
use rweb::doc::{
    Alignment, CodeBlock, DocBlock, Document, ImageBlock, InlineSpan, ListBlock, TableBlock,
};
use rweb_view::{
    Element, Error, ErrorKind, Limits, NodeId, NodeKind, TemplateId, Tree, batches, encode,
    encode_sized, parse_ops,
};

// ---- documents ------------------------------------------------------------------------------

/// Words, with the white space, line breaks and characters that a format trips over.
fn words() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop::sample::select(vec![
            "a", "tea", " ", "  ", "\n", "\t", "é", "😀", "<b>", "&", "\"", "\u{a0}", "\u{0}", "",
        ]),
        0..5,
    )
    .prop_map(|w| w.concat())
}

fn url() -> impl Strategy<Value = String> {
    prop::sample::select(vec![
        "/tea?a=1&b=é",
        "https://shop.test/x y",
        "mailto:a@shop.test",
        "javascript:alert(1)",
        "//elsewhere.test/",
        "",
        "#part",
    ])
    .prop_map(str::to_owned)
}

fn spans() -> impl Strategy<Value = Vec<InlineSpan>> {
    let leaf = prop_oneof![
        4 => words().prop_map(InlineSpan::Text),
        1 => words().prop_map(InlineSpan::Code),
        1 => Just(InlineSpan::LineBreak),
    ];
    let span = leaf.prop_recursive(3, 12, 3, |inner| {
        let many = prop::collection::vec(inner, 0..3);
        prop_oneof![
            many.clone().prop_map(InlineSpan::Emphasis),
            many.clone().prop_map(InlineSpan::Strong),
            many.clone().prop_map(InlineSpan::Strikethrough),
            (url(), many).prop_map(|(href, spans)| InlineSpan::Link { href, spans }),
        ]
    });
    prop::collection::vec(span, 0..4)
}

fn table() -> impl Strategy<Value = TableBlock> {
    let align = prop::sample::select(vec![
        Alignment::None,
        Alignment::Left,
        Alignment::Center,
        Alignment::Right,
    ]);
    (
        prop::collection::vec(align, 0..5),
        prop::collection::vec(spans(), 0..4),
        prop::collection::vec(prop::collection::vec(spans(), 0..5), 0..4),
    )
        .prop_map(|(alignments, header, rows)| TableBlock {
            alignments,
            header,
            rows,
        })
}

fn blocks() -> impl Strategy<Value = Vec<DocBlock>> {
    let leaf = prop_oneof![
        4 => spans().prop_map(DocBlock::Paragraph),
        1 => (0u8..9, spans()).prop_map(|(level, spans)| DocBlock::Heading { level, spans }),
        1 => (prop::option::of(words()), words())
            .prop_map(|(language, code)| CodeBlock { language, code }.into()),
        1 => table().prop_map(DocBlock::Table),
        1 => (url(), words(), prop::option::of(words()))
            .prop_map(|(src, alt, caption)| ImageBlock { src, alt, caption }.into()),
        1 => Just(DocBlock::Rule),
    ];
    let block = leaf.prop_recursive(4, 24, 4, |inner| {
        let many = prop::collection::vec(inner, 0..3);
        prop_oneof![
            many.clone().prop_map(DocBlock::Quote),
            (
                prop::option::of(any::<u32>()),
                prop::collection::vec(many, 0..3)
            )
                .prop_map(|(start, items)| ListBlock { start, items }.into()),
        ]
    });
    prop::collection::vec(block, 0..6)
}

fn document() -> impl Strategy<Value = Document> {
    (prop::option::of(words()), blocks()).prop_map(|(title, blocks)| Document { title, blocks })
}

// ---- its text, block by block -----------------------------------------------------------------

/// Each leaf text of the document (a paragraph, a heading, code, a cell, an image's description
/// and its caption) after what it is.
fn texts(blocks: &[DocBlock], within: &str, out: &mut Vec<String>) {
    for (i, block) in blocks.iter().enumerate() {
        let mut say = |what: &str, text: &str| out.push(format!("{within}{what}: {text}"));
        match block {
            DocBlock::Heading { level, spans } => {
                say(&format!("h{}", level.clamp(&1, &6)), &plain(spans));
            }
            DocBlock::Paragraph(spans) => say("p", &plain(spans)),
            DocBlock::Code(c) => say(&format!("code {:?}", c.language), &c.code),
            DocBlock::Table(t) => {
                say("table", "");
                let columns = t.rows.iter().chain([&t.header]).map(Vec::len).max();
                for (r, row) in [&t.header].into_iter().chain(&t.rows).enumerate() {
                    for (c, cell) in row.iter().enumerate() {
                        say(&format!("cell {r} {c} of {columns:?}"), &plain(cell));
                    }
                }
            }
            DocBlock::List(l) => {
                say(&format!("list {:?}", l.start), "");
                for (n, item) in l.items.iter().enumerate() {
                    let within = format!("{within}{i} item {n} ");
                    out.push(within.clone());
                    texts(item, &within, out);
                }
            }
            DocBlock::Quote(q) => {
                say("quote", "");
                texts(q, &format!("{within}{i} quote "), out);
            }
            DocBlock::Image(image) => {
                say("image", &image.alt);
                if let Some(caption) = &image.caption {
                    say("caption", caption);
                }
            }
            DocBlock::Rule => say("rule", ""),
        }
    }
}

fn plain(spans: &[InlineSpan]) -> String {
    let mut out = String::new();
    for span in spans {
        match span {
            InlineSpan::Text(t) | InlineSpan::Code(t) => out.push_str(t),
            InlineSpan::Emphasis(s) | InlineSpan::Strong(s) | InlineSpan::Strikethrough(s) => {
                out.push_str(&plain(s));
            }
            InlineSpan::Link { spans, .. } => out.push_str(&plain(spans)),
            InlineSpan::LineBreak => out.push('\n'),
        }
    }
    out
}

fn text_of(doc: &Document) -> Vec<String> {
    let mut out = vec![format!("{:?}", doc.title)];
    texts(&doc.blocks, "", &mut out);
    out
}

/// The text nodes of a tree, in order, as one text.
fn text_in(tree: &Tree) -> String {
    tree.walk().filter_map(|(_, n, _)| n.text()).collect()
}

/// The trees in the payload `bytes`, each read as any snapshot is.
fn trees(bytes: &[u8]) -> Vec<Tree> {
    batches(bytes)
        .map(|batch| {
            let mut t = Tree::new();
            t.apply_snapshot(batch.unwrap().1, &Limits::DEFAULT)
                .unwrap();
            t
        })
        .collect()
}

/// The dumps of the trees in the payload `bytes`, one after another.
fn dump(bytes: &[u8]) -> String {
    trees(bytes).iter().map(Tree::dump).collect()
}

fn read(content: &Content) -> Document {
    let (_, doc) = ContentReader::first(content.first(content.blocks())).unwrap();
    doc
}

fn all_text(blocks: &[DocBlock]) -> String {
    let mut out = String::new();
    for block in blocks {
        match block {
            DocBlock::Heading { spans, .. } | DocBlock::Paragraph(spans) => {
                out.push_str(&plain(spans));
            }
            DocBlock::Code(c) => out.push_str(&c.code),
            DocBlock::Table(t) => {
                for cell in t.rows.iter().fold(t.header.clone(), |mut all, r| {
                    all.extend(r.iter().cloned());
                    all
                }) {
                    out.push_str(&plain(&cell));
                }
            }
            DocBlock::List(l) => l.items.iter().for_each(|i| out.push_str(&all_text(i))),
            DocBlock::Quote(q) => out.push_str(&all_text(q)),
            DocBlock::Image(i) => {
                out.push_str(&i.alt);
                out.push_str(i.caption.as_deref().unwrap_or(""));
            }
            DocBlock::Rule => {}
        }
    }
    out
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 128, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn every_document_has_a_view_tree_with_the_same_text(doc in document()) {
        let content = Content::new(&doc).unwrap();
        prop_assert_eq!(content.blocks(), doc.blocks.len());
        // A reader takes it, as a page that runs is read too, and it is the trees' one encoding:
        // the article, and one with each block.
        let whole = content.first(content.blocks());
        let trees = trees(whole);
        prop_assert_eq!(trees.len(), doc.blocks.len() + 1);
        for (t, batch) in trees.iter().zip(batches(whole)) {
            prop_assert_eq!(t.snapshot(), batch.unwrap().1);
        }
        // Every word is in it, in order, and nothing else is.
        prop_assert_eq!(trees.iter().map(text_in).collect::<String>(), all_text(&doc.blocks));
        // Read as a document, it is the same blocks with the same text.
        let back = read(&content);
        prop_assert_eq!(text_of(&back), text_of(&doc));
        // What is read is what is sent from then on.
        let again = Content::new(&back).unwrap();
        prop_assert_eq!(read(&again), back);
        prop_assert_eq!(again, content);
    }

    #[test]
    fn it_may_be_cut_between_any_two_blocks(doc in document(), cuts in prop::collection::vec(0usize..7, 0..4)) {
        let content = Content::new(&doc).unwrap();
        let whole = read(&content);
        let mut cuts: Vec<usize> = cuts.into_iter().map(|c| c.min(doc.blocks.len())).collect();
        cuts.push(doc.blocks.len());
        cuts.sort_unstable();
        cuts.dedup();
        let mut frames = content.first(cuts[0]).to_vec();
        let (mut reader, mut read) = ContentReader::first(&frames).unwrap();
        for pair in cuts.windows(2) {
            let more = content.more(pair[0], pair[1]);
            let blocks = reader.more(more).unwrap();
            prop_assert_eq!(blocks.len(), pair[1] - pair[0]);
            read.blocks.extend(blocks);
            frames.extend_from_slice(more);
        }
        prop_assert_eq!(read, whole);
        // Where it is cut changes nothing of what is sent.
        prop_assert_eq!(&frames, content.first(content.blocks()));
    }

    #[test]
    fn a_frame_with_any_byte_changed_is_read_or_refused(doc in document(), cut in 0usize..6, at in any::<prop::sample::Index>(), byte in any::<u8>()) {
        let content = Content::new(&doc).unwrap();
        let cut = cut.min(content.blocks());
        let (reader, _) = ContentReader::first(content.first(cut)).unwrap();
        let change = |bytes: &[u8]| {
            let mut bytes = bytes.to_vec();
            if !bytes.is_empty() {
                let at = at.index(bytes.len());
                bytes[at] = byte;
            }
            bytes
        };
        let _ = ContentReader::first(&change(content.first(cut)));
        let _ = reader.clone().more(&change(content.more(cut, content.blocks())));
    }
}

// ---- what a document's parts become -------------------------------------------------------------

#[test]
fn a_link_with_a_styled_word_is_runs_with_one_target_and_one_link_again() {
    let doc = Document::new().block(DocBlock::paragraph([
        "See ".into(),
        InlineSpan::Link {
            href: "/tea".into(),
            spans: vec![
                "the ".into(),
                InlineSpan::Strong(vec![InlineSpan::emphasis("green")]),
                InlineSpan::code(" one"),
            ],
        },
        InlineSpan::Strikethrough(vec![InlineSpan::code("now")]),
    ]));
    let content = Content::new(&doc).unwrap();
    assert_eq!(
        dump(content.first(1)),
        "1 article fallback=box\n\
         1 article fallback=box\n\
         \x20 2 paragraph fallback=box\n\
         \x20   3 text \"See \"\n\
         \x20   4 link fallback=text href=\"/tea\" \"the \"\n\
         \x20   5 link fallback=text bold=true href=\"/tea\" italic=true \"green\"\n\
         \x20   6 link fallback=text href=\"/tea\" monospace=true \" one\"\n\
         \x20   7 code fallback=text strikethrough=true \"now\"\n"
    );
    assert_eq!(read(&content), doc);
}

#[test]
fn a_url_nobody_would_follow_leaves_its_words() {
    let doc = Document::new()
        .block(DocBlock::paragraph([InlineSpan::link(
            "javascript:x()",
            "go",
        )]))
        .block(ImageBlock::new("data:image/png,", "a cup").into());
    let content = Content::new(&doc).unwrap();
    assert_eq!(
        dump(content.first(2)),
        "1 article fallback=box\n\
         1 article fallback=box\n\
         \x20 2 paragraph fallback=box\n\
         \x20   3 text \"go\"\n\
         1 article fallback=box\n\
         \x20 2 picture fallback=text \"a cup\"\n"
    );
}

#[test]
fn a_document_past_a_bound_is_no_content_page() {
    let refused = |doc: &Document| match Content::new(doc) {
        Err(ContentError::View(e)) => e.kind.code(),
        other => panic!("{other:?}"),
    };
    let nested = |n: usize| {
        (0..n).fold(DocBlock::Rule, |inner, i| match i % 2 {
            0 => DocBlock::quote([inner]),
            _ => ListBlock::default().item([inner]).into(),
        })
    };
    let depth = Limits::CONTENT.max_block_depth;
    assert!(Content::new(&Document::new().block(nested(depth))).is_ok());
    assert_eq!(
        refused(&Document::new().block(nested(depth + 1))),
        "blocks_too_deep"
    );
    // However deep: found before anything recurses that far.
    assert_eq!(
        refused(&Document::new().block(nested(5_000))),
        "blocks_too_deep"
    );
    let wide = |cells| TableBlock::default().row(vec!["x"; cells]).into();
    let columns = Limits::CONTENT.max_table_columns;
    assert!(Content::new(&Document::new().block(wide(columns))).is_ok());
    assert_eq!(
        refused(&Document::new().block(wide(columns + 1))),
        "too_many_columns"
    );
    let long = |rows: usize| {
        let mut t = TableBlock::new(["h"]);
        t.rows = vec![Vec::new(); rows];
        Document::new().block(t.into())
    };
    let rows = Limits::CONTENT.max_table_rows;
    assert!(Content::new(&long(rows - 1)).is_ok());
    assert_eq!(refused(&long(rows)), "too_many_table_rows");
    let runs = |n: usize| {
        let run = |i| match i % 2 {
            0 => InlineSpan::text("x"),
            _ => InlineSpan::code("x"),
        };
        Document::new().block(DocBlock::paragraph((0..n).map(run)))
    };
    let most = Limits::CONTENT.max_runs;
    assert!(Content::new(&runs(most)).is_ok());
    assert_eq!(refused(&runs(most + 1)), "too_many_runs");
    // Values, and what only all the blocks together are past.
    let value = Limits::CONTENT.max_value_bytes;
    let titled = |bytes: usize| paragraphs(1).title("x".repeat(bytes));
    assert!(Content::new(&titled(value)).is_ok());
    assert_eq!(refused(&titled(value + 1)), "value_too_long");
    let pictures = |n: usize| {
        let picture = |i| ImageBlock::new(format!("/{i}.png"), "").into();
        Document::new().blocks((0..n).map(picture))
    };
    let images = Limits::CONTENT.max_images;
    assert!(Content::new(&pictures(images)).is_ok());
    assert_eq!(refused(&pictures(images + 1)), "too_many_images");
    let rules = |n: usize| Document::new().blocks((0..n).map(|_| DocBlock::Rule));
    let nodes = Limits::CONTENT.max_nodes;
    assert!(Content::new(&rules(nodes - 1)).is_ok());
    assert_eq!(refused(&rules(nodes)), "too_many_nodes");
    let code = |bytes| Document::new().block(CodeBlock::new("x".repeat(bytes)).into());
    let bytes = Limits::CONTENT.max_text_bytes;
    assert!(Content::new(&code(bytes)).is_ok());
    assert_eq!(refused(&code(bytes + 1)), "text_too_long");
}

/// An article of `n` paragraphs, the paragraphs' text `x`.
fn paragraphs(n: usize) -> Document {
    Document::new().blocks((0..n).map(|_| DocBlock::text("x")))
}

#[test]
fn blocks_are_counted_by_their_bytes() {
    let content = Content::new(&paragraphs(10)).unwrap();
    let one = content.more(0, 1).len();
    assert_eq!(content.blocks_of(0, 0), 0);
    assert_eq!(content.blocks_of(0, 1), 1);
    assert_eq!(content.blocks_of(2, one), 1);
    assert_eq!(content.blocks_of(2, one + 1), 2);
    assert_eq!(content.blocks_of(8, usize::MAX), 2);
    assert_eq!(content.blocks_of(99, 5), 0);
    assert_eq!(content.first(99), content.first(10));
    assert!(content.more(7, 3).is_empty() && content.more(12, 13).is_empty());
}

// ---- frames nobody should send ---------------------------------------------------------------

/// A frame's payload with these articles, each written as operations.
fn bytes(articles: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    for ops in articles {
        encode_sized(&parse_ops(ops).unwrap(), &mut out);
    }
    out
}

const EMPTY: &str = "create 1 article fallback=box\nroot 1";
const RULE: &str =
    "create 1 article fallback=box\nroot 1\ncreate 2 rule fallback=box\ninsert 1 0 2";

#[test]
fn a_frame_without_an_article_is_no_content() {
    let (reader, _) = ContentReader::first(&bytes(&[EMPTY])).unwrap();
    for other in [
        "create 1 box\nroot 1",
        "",
        "create 1 paragraph fallback=box\nroot 1",
    ] {
        for frame in [&[other][..], &[RULE, other]] {
            let frame = bytes(frame);
            for refused in [
                ContentReader::first(&frame).map(|_| ()),
                reader.clone().more(&frame).map(|_| ()),
            ] {
                assert_eq!(refused, Err(ContentError::NotAnArticle), "{other}");
            }
        }
    }
    assert!(matches!(
        ContentReader::first(&[]),
        Err(ContentError::NotAnArticle)
    ));
    // One of a later level that this reader draws as an article is one.
    assert!(ContentReader::first(&bytes(&["create 1 ?1040 fallback=article\nroot 1"])).is_ok());
}

#[test]
fn a_later_frame_is_blocks() {
    let (reader, doc) = ContentReader::first(&bytes(&[
        "create 1 article fallback=box\nset 1 title=\"T\"\nroot 1",
        RULE,
    ]))
    .unwrap();
    assert_eq!(doc, Document::new().title("T").block(DocBlock::Rule));
    let read = |frame: &[u8]| {
        let mut r = reader.clone();
        let result = r.more(frame);
        if result.is_err() {
            // A refused frame changes nothing: the next one is read as if it had not come.
            assert_eq!(r.more(&bytes(&[RULE])).unwrap(), [DocBlock::Rule]);
        }
        result
    };
    // An article may hold several, a record of a later level that may be skipped is, and only the
    // first article of all says what the page's title is.
    let several = "create 1 article fallback=box\nset 1 title=\"no\"\nroot 1\n?33 x\"01\"\n\
                   create 2 rule fallback=box\ninsert 1 0 2\ncreate 3 rule fallback=box\ninsert 1 1 3";
    assert_eq!(
        read(&bytes(&[several, RULE])).unwrap(),
        vec![DocBlock::Rule; 3]
    );
    // Frames, and articles, that go on without end and hold nothing are refused.
    for nothing in [&[][..], &[EMPTY], &[RULE, EMPTY]] {
        assert_eq!(read(&bytes(nothing)), Err(ContentError::NoBlock));
    }
    assert_eq!(
        ContentReader::first(&bytes(&[EMPTY, EMPTY])).map(|_| ()),
        Err(ContentError::NoBlock)
    );
    // Each article is checked as any tree, and where it is wrong is said by its place in the frame.
    let view = |frame: &[u8]| match read(frame) {
        Err(ContentError::View(e)) => e,
        other => panic!("{other:?}"),
    };
    let id = |n| NodeId::new(n).unwrap();
    let item = "create 1 article fallback=box\nroot 1\ncreate 2 item fallback=box\ninsert 1 0 2";
    assert_eq!(view(&bytes(&[item])).kind, ErrorKind::Misplaced(id(2)));
    let twice = format!("{RULE}\ncreate 2 rule fallback=box");
    let e = view(&bytes(&[&twice]));
    let before = bytes(&[RULE]).len();
    assert_eq!(
        view(&bytes(&[RULE, &twice])),
        Error {
            offset: before + e.offset,
            ..e
        }
    );
    // A length past the end, and one that is none.
    let cut = bytes(&[RULE, RULE]);
    let e = view(&cut[..cut.len() - 1]);
    assert_eq!(e.offset, before);
    assert!(matches!(e.kind, ErrorKind::LengthPastEnd { .. }));
    let overlong = [&bytes(&[RULE])[..], &[0x80, 0x00]].concat();
    assert_eq!(
        view(&overlong),
        Error {
            offset: before,
            kind: ErrorKind::OverlongInteger
        }
    );
}

#[test]
fn an_article_has_no_templates() {
    let (reader, _) = ContentReader::first(&bytes(&[EMPTY])).unwrap();
    // One short article that stands for many blocks, each of them a use.
    let with = "create 1 article fallback=box\nroot 1\n\
                template 1 0 0:rule fallback=box\nuse_template 1 2 1 0\nuse_template 1 3 1 1";
    let alone = "create 1 article fallback=box\nroot 1\ncreate 2 rule fallback=box\n\
                 insert 1 0 2\ntemplate 1 0 0:rule fallback=box";
    let used = "create 1 article fallback=box\nroot 1\nuse_template 1 2 1 0";
    let at = |ops: &str| encode(&parse_ops(ops).unwrap()).len();
    let declared = |ops: &str| Error {
        offset: at(ops.split_once("\ntemplate").unwrap().0),
        kind: ErrorKind::TooManyTemplates { limit: 0 },
    };
    let missing = Error {
        offset: at(EMPTY),
        kind: ErrorKind::NoSuchTemplate(TemplateId::new(1).unwrap()),
    };
    for (article, refused) in [
        (with, declared(with)),
        (alone, declared(alone)),
        (used, missing),
    ] {
        // Behind another article too, where it is that much further on.
        for before in [&[][..], &[RULE]] {
            let frame = bytes(&[before, &[article]].concat());
            let error = Err(ContentError::View(Error {
                offset: bytes(before).len() + 1 + refused.offset,
                kind: refused.kind.clone(),
            }));
            assert_eq!(ContentReader::first(&frame).map(|_| ()), error, "{article}");
            assert_eq!(reader.clone().more(&frame).map(|_| ()), error, "{article}");
        }
    }
}

#[test]
fn the_bounds_hold_over_all_the_frames() {
    let empty = || ContentReader::first(&bytes(&[EMPTY])).unwrap().0;
    // Frames that go on without end stop at the bound on a tree's text, however little each has.
    let limits = Limits::CONTENT;
    let (each, all) = (limits.max_text_bytes, limits.max_tree_bytes);
    let code = |text: &str| {
        bytes(&[&format!(
            "{EMPTY}\ncreate 2 code_block fallback=text\ntext 2 \"{text}\"\ninsert 1 0 2"
        )])
    };
    let over = |r: Result<Vec<DocBlock>, ContentError>| match r {
        Err(ContentError::View(e)) => e.kind,
        other => panic!("{other:?}"),
    };
    let mut reader = empty();
    let large = code(&"x".repeat(each));
    for _ in 0..all / each {
        assert_eq!(reader.more(&large).unwrap().len(), 1);
    }
    assert_eq!(
        over(reader.more(&code("y"))),
        ErrorKind::TreeTooLarge {
            bytes: all + 1,
            limit: all
        }
    );
    // At the bound on its images, across the articles of one frame too.
    let picture = bytes(&[&format!(
        "{EMPTY}\ncreate 2 picture fallback=text\ninsert 1 0 2"
    )]);
    let mut reader = empty();
    assert!(
        reader
            .clone()
            .more(&picture.repeat(limits.max_images + 1))
            .is_err()
    );
    reader.more(&picture.repeat(limits.max_images)).unwrap();
    assert!(reader.more(&picture).is_err());
    // And at the bound on its nodes, where each article after the first is none of its own.
    let rules = |n: usize| {
        let rules: String = (0..n)
            .map(|i| {
                let id = i + 2;
                format!("\ncreate {id} rule fallback=box\ninsert 1 {i} {id}")
            })
            .collect();
        bytes(&[&format!("{EMPTY}{rules}")])
    };
    let mut reader = empty();
    let (articles, each) = (20, limits.max_nodes / 20);
    reader.more(&rules(each).repeat(articles - 1)).unwrap();
    reader.more(&rules(each - 1)).unwrap();
    assert_eq!(
        over(reader.more(&rules(1))),
        ErrorKind::TooManyNodes {
            nodes: limits.max_nodes + 1,
            limit: limits.max_nodes
        }
    );
}

#[test]
fn a_block_is_the_same_bytes_wherever_it_is() {
    let doc = Document::new().title("T").blocks([
        DocBlock::text("one"),
        DocBlock::quote([DocBlock::text("two")]),
        DocBlock::text("one"),
    ]);
    let content = Content::new(&doc).unwrap();
    assert_eq!(content.more(0, 1), content.more(2, 3));
}

#[test]
fn what_a_server_in_another_language_may_send_is_read_as_a_document() {
    // Texts and boxes beside blocks, an element of a later level, a cell of several blocks, a
    // figure of code, an image with its size, white space as in a file.
    let (_, doc) = ContentReader::first(&bytes(&["create 1 article fallback=box\nroot 1\n\
         create 2 text\ntext 2 \"loose\"\ninsert 1 0 2\n\
         create 3 box\ninsert 1 1 3\n\
         create 4 paragraph fallback=box\ninsert 3 0 4\n\
         create 5 text\ntext 5 \"  in a \\n  box \"\ninsert 4 0 5\n\
         create 6 ?1040 fallback=quote\ninsert 1 2 6\n\
         create 7 rule fallback=box\ninsert 6 0 7\n\
         create 8 table fallback=box\ninsert 1 3 8\n\
         create 9 table_row fallback=box\ninsert 8 0 9\n\
         create 10 table_cell fallback=box\ninsert 9 0 10\n\
         create 11 text\ntext 11 \"one\"\ninsert 10 0 11\n\
         create 12 code_block fallback=text\ntext 12 \"two\"\ninsert 10 1 12\n\
         create 13 figure fallback=box\ninsert 1 4 13\n\
         create 14 code_block fallback=text\ntext 14 \"x\"\ninsert 13 0 14\n\
         create 15 paragraph fallback=box\ninsert 13 1 15\n\
         create 16 image fallback=text\nset 16 src=\"/a.png\" image_width=4 image_height=3\n\
         text 16 \"a\"\ninsert 1 5 16\n\
         create 17 ?1041\ninsert 1 6 17\n\
         create 18 rule fallback=box\ninsert 17 0 18"]))
    .unwrap();
    assert_eq!(
        doc.blocks,
        [
            DocBlock::text("loose"),
            DocBlock::text("in a box "),
            DocBlock::quote([DocBlock::Rule]),
            TableBlock::default()
                .row_spans([vec![
                    "one".into(),
                    InlineSpan::LineBreak,
                    InlineSpan::code("two"),
                ]])
                .into(),
            CodeBlock::new("x").into(),
            DocBlock::Paragraph(vec![]),
            ImageBlock::new("/a.png", "a").into(),
            DocBlock::Rule,
        ]
    );
}

#[test]
fn each_block_becomes_its_element() {
    let doc = Document::new()
        .title("Tea")
        .block(DocBlock::heading(2, "h"))
        .block(CodeBlock::new("c").language("rust").into())
        .block(ListBlock::numbered(["i"]).into())
        .block(TableBlock::new(["t"]).into())
        .block(ImageBlock::new("/a", "a").caption("c").into())
        .block(DocBlock::quote([DocBlock::Rule]));
    let content = Content::new(&doc).unwrap();
    let kinds: Vec<Element> = trees(content.first(6))
        .iter()
        .flat_map(Tree::walk)
        .filter(|(_, _, depth)| *depth == 2)
        .filter_map(|(_, n, _)| match n.kind() {
            NodeKind::Known(e) => Some(e),
            NodeKind::Unknown { .. } => None,
        })
        .collect();
    assert_eq!(
        kinds,
        [
            Element::Heading,
            Element::CodeBlock,
            Element::ItemList,
            Element::Table,
            Element::Figure,
            Element::Quote,
        ]
    );
    assert_eq!(read(&content), doc);
}
