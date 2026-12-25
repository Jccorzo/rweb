//! The core without a window: heights and anchoring, shaping and line breaking with the bundled
//! font, layout of every block kind, selection and copy, find, and document updates.

use proptest::prelude::*;
use rweb::doc::content::{Content, ContentReader};
use rweb::doc::{CodeBlock, DocBlock, Document, ImageBlock, InlineSpan, ListBlock, TableBlock};
use rweb_flow::fenwick::{HeightTree, ScrollAnchor, Virtualizer};
use rweb_flow::find::{CaseMode, FindMatch, FindOptions, FindState, Finder, search};
use rweb_flow::flat::DocIndex;
use rweb_flow::flow::{BlockHeight, FindSummary, Flow, Painter};
use rweb_flow::paragraph::{Glyph, StyleRun, break_paragraph, shape_paragraph};
use rweb_flow::selection::{DocPos, Granularity, SelectionRange, copy_markdown, copy_text};
use rweb_flow::shaper::{BreakParams, Shaper, TextStyle};
use rweb_flow::testing::{article, harfrust_shaper, word_count};
use rweb_flow::text::{StyledText, TextFlow, TextLayout};
use rweb_flow::theme::{Color, Theme};
use rweb_flow::units::{Lu, Rect};

// --- Heights ---------------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Op {
    Set(usize, i64),
    Splice(usize, usize, Vec<i64>),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (any::<usize>(), 0i64..5000).prop_map(|(i, h)| Op::Set(i, h)),
        (
            any::<usize>(),
            0usize..4,
            prop::collection::vec(0i64..5000, 0..5)
        )
            .prop_map(|(i, n, h)| Op::Splice(i, n, h)),
    ]
}

fn naive_find(h: &[i64], y: i64) -> Option<(usize, i64)> {
    if h.is_empty() {
        return None;
    }
    if y < 0 {
        return Some((0, y));
    }
    let mut top = 0;
    for (i, &x) in h.iter().enumerate() {
        if y < top + x {
            return Some((i, y - top));
        }
        top += x;
    }
    let last = h.len() - 1;
    Some((last, y - (top - h[last])))
}

proptest! {
    #[test]
    fn the_tree_matches_a_plain_list(
        heights in prop::collection::vec(0i64..5000, 0..200),
        ops in prop::collection::vec(op(), 0..40),
        probes in prop::collection::vec(-100i64..1_200_000, 1..30),
    ) {
        let mut model = heights.clone();
        let mut tree = HeightTree::from_heights(heights.iter().map(|h| Lu(*h)));
        for op in ops {
            match op {
                Op::Set(i, h) if !model.is_empty() => {
                    let i = i % model.len();
                    model[i] = h;
                    tree.set(i, Lu(h));
                }
                Op::Set(..) => {}
                Op::Splice(i, n, h) => {
                    let start = if model.is_empty() { 0 } else { i % (model.len() + 1) };
                    let end = (start + n).min(model.len());
                    model.splice(start..end, h.iter().copied());
                    tree.splice(start..end, h.iter().map(|h| Lu(*h)));
                }
            }
            prop_assert_eq!(tree.len(), model.len());
            prop_assert_eq!(tree.total().0, model.iter().sum::<i64>());
        }
        for b in 0..=model.len() {
            prop_assert_eq!(tree.prefix_sum(b).0, model[..b].iter().sum::<i64>());
        }
        for y in probes {
            prop_assert_eq!(tree.find_block_at_offset(Lu(y)).map(|(b, o)| (b, o.0)), naive_find(&model, y));
        }
    }

    /// Changing the height of a block above the anchor never moves what the reader sees: the
    /// anchor stays, and the pixel offset moves by exactly the change.
    #[test]
    fn heights_above_the_anchor_do_not_move_the_content(
        heights in prop::collection::vec(1i64..5000, 2..100),
        at in any::<usize>(),
        changes in prop::collection::vec((any::<usize>(), 1i64..5000), 1..20),
    ) {
        let mut v = Virtualizer::new(heights.iter().map(|h| Lu(*h)));
        v.set_viewport_height(Lu(100));
        let total: i64 = heights.iter().sum();
        v.scroll_to(Lu((at % total as usize) as i64));
        for (i, h) in changes {
            let anchor = v.anchor();
            if anchor.block == 0 {
                break;
            }
            let i = i % anchor.block;
            let old = v.tree().height(i);
            let before = v.scroll_offset();
            let moved = v.set_height(i, Lu(h));
            if v.scroll_offset() < v.max_scroll() || before + (Lu(h) - old) <= v.max_scroll() {
                prop_assert_eq!(v.anchor(), anchor);
                prop_assert_eq!(moved, Lu(h) - old);
            }
        }
    }
}

#[test]
fn an_anchor_follows_its_block_through_splices() {
    let mut v = Virtualizer::new([Lu(100); 10]);
    v.set_viewport_height(Lu(50));
    v.set_anchor(ScrollAnchor {
        block: 6,
        offset: Lu(30),
    });
    v.splice(1..3, [Lu(10); 5]);
    assert_eq!(
        v.anchor(),
        ScrollAnchor {
            block: 9,
            offset: Lu(30)
        }
    );
    v.splice(0..0, [Lu(7)]);
    assert_eq!(v.anchor().block, 10);
}

// --- Shaping and line breaking ----------------------------------------------------------------

fn style(s: &mut impl Shaper, size: Lu) -> TextStyle {
    let theme = Theme::default();
    TextStyle {
        font: s.resolve_font(&theme.body_font),
        size,
    }
}

fn advance(s: &mut impl Shaper, st: TextStyle) -> i64 {
    let p = shape_paragraph(s, "a", &[StyleRun { len: 1, style: st }], st);
    i64::from(p.glyphs[0].advance)
}

fn lines_of(text: &str, width_chars: i64) -> Vec<String> {
    let mut s = harfrust_shaper();
    let st = style(&mut s, Lu::whole_px(16));
    let adv = advance(&mut s, st);
    let p = shape_paragraph(
        &mut s,
        text,
        &[StyleRun {
            len: text.len() as u32,
            style: st,
        }],
        st,
    );
    // Room for `width_chars` advances and a little less than one more.
    let width = Lu(adv * width_chars + adv / 2);
    let l = break_paragraph(&p, BreakParams::wrap(width, Lu::whole_px(32), 150));
    l.lines
        .iter()
        .map(|l| text[l.bytes.start as usize..l.bytes.end as usize].to_owned())
        .collect()
}

#[test]
fn the_bundled_font_is_monospaced_and_shapes() {
    let mut s = harfrust_shaper();
    let st = style(&mut s, Lu::whole_px(16));
    // Fira Mono: 600 units of 1000 per em, so 9.6 px at 16 px.
    assert!((advance(&mut s, st) - Lu::px(9.6).0).abs() <= 1);
    let m = s.metrics(st.font, st.size);
    assert!(m.ascent > Lu::ZERO && m.descent > Lu::ZERO);
}

#[test]
fn lines_break_at_spaces_and_spaces_hang() {
    assert_eq!(lines_of("aaaa bbbb cccc", 10), ["aaaa bbbb ", "cccc"]);
    assert_eq!(lines_of("aaaa bbbb cccc", 9), ["aaaa bbbb ", "cccc"]);
    assert_eq!(lines_of("aaaa bbbb cccc", 8), ["aaaa ", "bbbb ", "cccc"]);
    // A run of spaces at the end of a line hangs, however long.
    assert_eq!(lines_of("aaaa          bb", 6), ["aaaa          ", "bb"]);
}

#[test]
fn mandatory_breaks_end_lines() {
    // A line's bytes end before its break.
    assert_eq!(
        lines_of("ab\ncd\r\nef\u{2029}g", 40),
        ["ab", "cd", "ef", "g"]
    );
    assert_eq!(lines_of("ab\n\ncd", 40), ["ab", "", "cd"]);
}

#[test]
fn long_words_break_at_graphemes() {
    assert_eq!(lines_of("abcdefghijkl", 5), ["abcde", "fghij", "kl"]);
    // A combining sequence stays whole: "e\u{301}" is one grapheme.
    let l = lines_of("abcde\u{301}fgh", 4);
    assert_eq!(l, ["abcd", "e\u{301}fgh"]);
}

#[test]
fn hyphens_and_punctuation_follow_uax14() {
    assert_eq!(lines_of("well-known fact", 6), ["well-", "known ", "fact"]);
}

#[test]
fn tabs_advance_to_the_next_stop() {
    let mut s = harfrust_shaper();
    let st = style(&mut s, Lu::whole_px(16));
    let text = "a\tb";
    let p = shape_paragraph(&mut s, text, &[StyleRun { len: 3, style: st }], st);
    let l = break_paragraph(&p, BreakParams::no_wrap(Lu::whole_px(32), 150));
    // "b" starts at the first stop after "a".
    let b = l.lines[0].glyphs.start as usize + 2;
    assert_eq!(l.x[b], Lu::whole_px(32).0 as i32);
}

#[test]
fn right_to_left_text_keeps_its_bytes() {
    let mut s = harfrust_shaper();
    let st = style(&mut s, Lu::whole_px(16));
    let text = "abc \u{5D0}\u{5D1}\u{5D2} def";
    let p = shape_paragraph(
        &mut s,
        text,
        &[StyleRun {
            len: text.len() as u32,
            style: st,
        }],
        st,
    );
    // Every byte of the text is covered by exactly one cluster, in logical order.
    let mut clusters: Vec<u32> = p.glyphs.iter().map(|g| g.cluster).collect();
    clusters.dedup();
    let mut sorted = clusters.clone();
    sorted.sort_unstable();
    assert_eq!(clusters, sorted);
    let l = break_paragraph(&p, BreakParams::no_wrap(Lu::whole_px(32), 150));
    // The Hebrew run is drawn right to left: its first letter is right of its last.
    let g = |c: u32| p.glyphs.iter().position(|g| g.cluster == c).unwrap();
    assert!(l.x[g(4)] > l.x[g(8)]);
    assert!(l.x[g(0)] < l.x[g(4)]);
    assert!(l.x[g(8)] < l.x[g(text.len() as u32 - 3)]);
}

#[test]
fn style_runs_shape_at_their_own_size() {
    let mut s = harfrust_shaper();
    let small = style(&mut s, Lu::whole_px(10));
    let big = style(&mut s, Lu::whole_px(20));
    let runs = [
        StyleRun {
            len: 2,
            style: small,
        },
        StyleRun { len: 2, style: big },
    ];
    let p = shape_paragraph(&mut s, "aabb", &runs, small);
    assert_eq!(p.glyphs[0].advance * 2, p.glyphs[2].advance);
    let l = break_paragraph(&p, BreakParams::no_wrap(Lu::whole_px(32), 150));
    // The line is as tall as its biggest text.
    assert!(l.height >= Lu::whole_px(30));
}

// --- Layout and the flow ------------------------------------------------------------------------

fn every_kind() -> Document {
    Document::new()
        .block(DocBlock::heading(1, "Title"))
        .block(DocBlock::paragraph([
            InlineSpan::text("Some "),
            InlineSpan::strong("bold"),
            InlineSpan::text(" and "),
            InlineSpan::link("https://example.com/a", "a link"),
            InlineSpan::text(" and "),
            InlineSpan::code("code"),
            InlineSpan::text("."),
        ]))
        .block(
            ListBlock::numbered(["one", "two"])
                .item([
                    DocBlock::text("three"),
                    ListBlock::bulleted(["nested"]).into(),
                ])
                .into(),
        )
        .block(DocBlock::quote([
            DocBlock::text("quoted"),
            DocBlock::text("twice"),
        ]))
        .block(CodeBlock::new("fn main() {\n\tprintln!(\"hi\");\n}").into())
        .block(
            TableBlock::new(["Item", "Qty"])
                .row(["Card", "2"])
                .row(["Theme", "10"])
                .into(),
        )
        .block(DocBlock::Image(
            ImageBlock::new("https://example.com/i.png", "a picture").caption("its caption"),
        ))
        .block(DocBlock::Rule)
        .block(DocBlock::text("end"))
}

#[derive(Default)]
struct Recorder {
    quads: Vec<(Rect, Color)>,
    glyphs: usize,
    images: Vec<String>,
}

impl Painter for Recorder {
    fn quad(&mut self, rect: Rect, color: Color) {
        self.quads.push((rect, color));
    }
    fn glyph(&mut self, _x: Lu, _baseline: Lu, _glyph: &Glyph, _size: Lu, _color: Color) {
        self.glyphs += 1;
    }
    fn image(&mut self, _rect: Rect, src: &str) {
        self.images.push(src.to_owned());
    }
}

fn flow(doc: Document, w: i64, h: i64) -> Flow<rweb_flow::shaper::HarfRustShaper> {
    let mut f = Flow::new(harfrust_shaper(), Theme::default());
    f.set_viewport(Lu::whole_px(w), Lu::whole_px(h));
    f.set_document(doc);
    f.prepare();
    f
}

#[test]
fn every_block_kind_lays_out_and_paints() {
    let f = flow(every_kind(), 800, 2000);
    let mut r = Recorder::default();
    let stats = f.paint(&mut r);
    assert_eq!(stats.blocks, 9);
    assert!(r.glyphs > 80);
    assert_eq!(r.images, ["https://example.com/i.png"]);
    let theme = Theme::default();
    for color in [
        theme.colors.code_background,
        theme.colors.quote_bar,
        theme.colors.table_header,
        theme.colors.rule,
        theme.colors.image_placeholder,
    ] {
        assert!(r.quads.iter().any(|(_, c)| *c == color), "{color:?}");
    }
    for b in 0..9 {
        assert_eq!(f.block_height_state(b), Some(BlockHeight::Exact));
    }
}

#[test]
fn a_table_that_fits_keeps_every_cell_on_one_line() {
    // Cell texts whose widths are not whole pixels with the bundled font: a column as wide as
    // its widest cell must still hold that cell on one line.
    let doc = Document::new().block(
        TableBlock::new(["Order", "Customer", "Total", "Status"])
            .row(["#1", "Ada", "$12.50", "open"])
            .row(["#2", "Grace", "$39.99", "closed"])
            .row(["#42", "Barbara", "$18.47", "open"])
            .into(),
    );
    let mut f = flow(doc, 800, 600);
    let layout = f.layout(0);
    let cells: Vec<_> = layout
        .paras
        .iter()
        .filter(|p| p.segment.is_some())
        .collect();
    assert_eq!(cells.len(), 16);
    assert!(
        cells.iter().any(|p| p.shaped.max_width.0 % Lu::PER_PX != 0),
        "the test needs a cell whose width is not a whole number of pixels"
    );
    for p in cells {
        assert_eq!(
            p.lines.lines.len(),
            1,
            "a cell {} wide was broken in a box {} wide",
            p.shaped.max_width.to_px(),
            p.width.to_px()
        );
        assert!(p.width >= p.shaped.max_width);
    }
}

#[test]
fn estimates_are_close_to_exact_heights_for_prose() {
    let doc = article(3000);
    let mut f = flow(doc.clone(), 800, 600);
    let estimated: Vec<Lu> = f.virtualizer().tree().heights().collect();
    for b in 0..f.block_count() {
        f.layout(b);
    }
    let exact: Vec<Lu> = f.virtualizer().tree().heights().collect();
    let total_e: i64 = estimated.iter().map(|h| h.0).sum();
    let total_x: i64 = exact.iter().map(|h| h.0).sum();
    let ratio = total_e as f64 / total_x as f64;
    assert!((0.6..1.6).contains(&ratio), "estimate/exact = {ratio}");
}

#[test]
fn the_article_has_the_size_asked_for() {
    let n = word_count(&article(25_000));
    assert!((25_000..27_000).contains(&n), "{n}");
}

#[test]
fn scrolling_far_keeps_layouts_bounded() {
    let mut f = flow(article(25_000), 800, 600);
    let first = f.stats();
    let mut most = 0;
    for _ in 0..200 {
        f.scroll_by(Lu::whole_px(900));
        f.prepare();
        most = most.max(f.stats().retained_layouts);
    }
    assert_eq!(
        f.scroll_offset(),
        f.virtualizer().max_scroll(),
        "scrolled to the end"
    );
    assert!(f.content_height() > Lu::whole_px(50_000));
    assert!(most < 60, "{most} layouts retained");
    assert!(f.stats().blocks_laid_out > first.blocks_laid_out);
}

#[test]
fn a_width_change_reuses_shaping() {
    let mut f = flow(article(3000), 800, 600);
    let before = f.stats().cache;
    f.set_viewport(Lu::whole_px(500), Lu::whole_px(600));
    f.prepare();
    let after = f.stats().cache;
    assert_eq!(
        after.shaped_misses, before.shaped_misses,
        "no paragraph shaped again"
    );
    assert!(after.shaped_hits > before.shaped_hits);
    assert!(
        after.lines_misses > before.lines_misses,
        "lines broken again at the new width"
    );
}

#[test]
fn the_cache_stays_within_its_budget() {
    let mut f = flow(article(25_000), 800, 600);
    f.cache_mut().set_budget(256 << 10);
    for _ in 0..300 {
        f.scroll_by(Lu::whole_px(700));
        f.prepare();
        assert!(f.stats().cache.bytes <= 256 << 10);
    }
    assert!(f.stats().cache.evictions > 0);
}

#[test]
fn replacing_the_document_lays_out_only_the_changed_block() {
    let doc = every_kind();
    let mut f = flow(doc.clone(), 800, 2000);
    let laid = f.stats().blocks_laid_out;
    let misses = f.stats().cache.shaped_misses;
    let mut changed = doc.clone();
    changed.blocks[3] = DocBlock::quote([DocBlock::text("quoted"), DocBlock::text("three times")]);
    let update = f.set_document(changed);
    assert_eq!(update.replaced, 3..4);
    assert_eq!(update.inserted, 1);
    f.prepare();
    assert_eq!(f.stats().blocks_laid_out, laid + 1);
    // Only the changed paragraph is shaped again.
    assert_eq!(f.stats().cache.shaped_misses, misses + 1);
    // The same document again changes nothing.
    let same = f.document().clone();
    assert_eq!(f.set_document(same).replaced, 0..0);
}

#[test]
fn an_image_size_changes_its_block_height() {
    let mut f = flow(every_kind(), 800, 2000);
    let before = f.virtualizer().tree().height(6);
    f.set_image_size(
        "https://example.com/i.png",
        Lu::whole_px(400),
        Lu::whole_px(600),
    );
    f.prepare();
    let after = f.virtualizer().tree().height(6);
    assert!(
        after > before + Lu::whole_px(300),
        "{before:?} -> {after:?}"
    );
}

// --- Selection and copy -------------------------------------------------------------------------

#[test]
fn copy_spans_blocks_that_were_never_laid_out() {
    let doc = article(25_000);
    let mut f = flow(doc.clone(), 800, 600);
    let last = f.block_count() - 1;
    assert_eq!(f.block_height_state(last), Some(BlockHeight::Estimated));
    f.begin_selection(DocPos::new(1, 0), Granularity::Character);
    f.extend_selection(DocPos::new(last, 4));
    let text = f.selected_text();
    let index = DocIndex::new(&doc.blocks);
    assert!(text.starts_with(&index.blocks[1].text));
    assert!(text.ends_with(&index.blocks[last].text[..4]));
    // Every block in between is there, separated by blank lines.
    let with_text = index.blocks[1..=last]
        .iter()
        .filter(|b| !b.text.is_empty())
        .count();
    assert_eq!(text.split("\n\n").count(), with_text);
    let md = f.selected_markdown();
    assert!(md.starts_with("## Section 1"));
    assert!(md.contains("](<https://example.com/"));
    assert!(md.contains("| Item | Quantity | Notes |"));
}

#[test]
fn a_passage_has_no_text_that_is_not_drawn() {
    let image = |alt: &str, caption: Option<&str>| {
        DocBlock::Image(ImageBlock {
            src: "/card.png".into(),
            alt: alt.into(),
            caption: caption.map(Into::into),
        })
    };
    let doc = Document::new()
        .block(DocBlock::text("before"))
        .block(image("a card", None))
        .block(DocBlock::Quote(vec![
            DocBlock::text("one"),
            image("a parcel", Some("Packed")),
            DocBlock::text("two"),
        ]))
        .block(DocBlock::text("after"));
    let mut f = flow(doc, 600, 400);
    assert_eq!(f.selected_passage(), "", "nothing is selected");
    f.select_all();
    assert_eq!(
        f.selected_text(),
        "before\n\na card\n\none\na parcel\nPacked\ntwo\n\nafter"
    );
    assert_eq!(f.selected_passage(), "before\n\none\nPacked\ntwo\n\nafter");
    // From the middle of a word to the middle of a description, and nothing but a description.
    f.begin_selection(DocPos::new(0, 2), Granularity::Character);
    f.extend_selection(DocPos::new(1, 3));
    assert_eq!(
        (f.selected_text(), f.selected_passage()),
        ("fore\n\na c".into(), "fore".into())
    );
    f.begin_selection(DocPos::new(1, 0), Granularity::Paragraph);
    assert_eq!(
        (f.selected_text(), f.selected_passage()),
        ("a card".into(), String::new())
    );
}

#[test]
fn copy_clips_the_end_blocks_and_keeps_structure() {
    let doc = every_kind();
    let index = DocIndex::new(&doc.blocks);
    // From "bold" in the paragraph to "tw" of the list's second item.
    let p = &index.blocks[1].text;
    let start = DocPos::new(1, p.find("bold").unwrap() as u32);
    let end = DocPos::new(2, index.blocks[2].text.find("two").unwrap() as u32 + 2);
    let r = SelectionRange::new(end, start);
    assert_eq!(copy_text(&index, r), "bold and a link and code.\n\none\ntw");
    assert_eq!(
        copy_markdown(&doc, &index, r),
        "**bold** and [a link](<https://example.com/a>) and `code`.\n\n1. one\n2. tw"
    );
}

#[test]
fn copying_table_cells_uses_tabs_and_keeps_the_header() {
    let doc = every_kind();
    let index = DocIndex::new(&doc.blocks);
    let t = &index.blocks[5].text;
    let r = SelectionRange::new(
        DocPos::new(5, t.find("Card").unwrap() as u32),
        DocPos::new(5, t.len() as u32),
    );
    assert_eq!(copy_text(&index, r), "Card\t2\nTheme\t10");
    assert_eq!(
        copy_markdown(&doc, &index, r),
        "| Item | Qty |\n| --- | --- |\n| Card | 2 |\n| Theme | 10 |"
    );
}

#[test]
fn word_and_paragraph_selection_extend_by_whole_units() {
    let mut f = flow(every_kind(), 800, 2000);
    let p = f.index().blocks[1].text.clone();
    f.begin_selection(DocPos::new(1, 1), Granularity::Word);
    assert_eq!(f.selected_text(), "Some");
    f.extend_selection(DocPos::new(1, p.find("link").unwrap() as u32 + 1));
    assert_eq!(f.selected_text(), "Some bold and a link");
    f.begin_selection(DocPos::new(2, 5), Granularity::Paragraph);
    assert_eq!(f.selected_text(), "two");
    f.select_all();
    assert!(f.selected_text().starts_with("Title\n\nSome bold"));
    assert!(f.selected_text().ends_with("end"));
}

/// A document without blocks has nothing to select: asking for a range's rectangles (as
/// painting a selection does) answers with none instead of reading a block that is not there.
#[test]
fn an_empty_document_has_no_selection_rectangles() {
    let mut f = flow(Document::new(), 800, 600);
    assert_eq!(f.index().blocks.len(), 0);
    for range in [
        SelectionRange::new(DocPos::default(), DocPos::default()),
        SelectionRange::new(DocPos::new(0, 0), DocPos::new(3, 7)),
        SelectionRange::new(DocPos::new(2, 1), DocPos::new(5, 0)),
    ] {
        assert!(f.range_rects(range).is_empty());
    }
    // And a range past the last block of a document that has some stops at the last block.
    let mut f = flow(Document::new().block(DocBlock::text("one")), 800, 600);
    let rects = f.range_rects(SelectionRange::new(DocPos::new(0, 0), DocPos::new(9, 4)));
    assert_eq!(rects.len(), 1);
    assert!(
        f.range_rects(SelectionRange::new(DocPos::new(4, 0), DocPos::new(9, 4)))
            .is_empty()
    );
}

#[test]
fn hit_testing_finds_text_and_links() {
    let mut f = flow(every_kind(), 800, 2000);
    let p = f.index().blocks[1].text.clone();
    let at = p.find("link").unwrap() as u32;
    let rects = f.range_rects(SelectionRange::new(
        DocPos::new(1, at),
        DocPos::new(1, at + 4),
    ));
    assert_eq!(rects.len(), 1);
    let r = rects[0];
    let x = r.x + f.column_x() + r.w / 2;
    let y = r.y + r.h / 2 - f.scroll_offset();
    let hit = f.hit_test(x, y).unwrap();
    assert_eq!(hit.link.as_deref(), Some("https://example.com/a"));
    assert_eq!(hit.pos.block, 1);
    assert!((at..at + 4).contains(&hit.pos.offset));
    // Left of the text: the start of the line, no link.
    let hit = f.hit_test(Lu::ZERO, y).unwrap();
    assert_eq!(hit.pos, DocPos::new(1, 0));
    assert_eq!(hit.link, None);
}

#[test]
fn positions_snap_to_graphemes() {
    let doc = Document::new().block(DocBlock::text("ae\u{301}b"));
    let mut f = flow(doc, 800, 600);
    f.begin_selection(DocPos::new(0, 2), Granularity::Character);
    assert_eq!(f.selection().range().unwrap().anchor, DocPos::new(0, 1));
}

// --- Find ---------------------------------------------------------------------------------------

fn found(doc: &Document, q: &str, case: CaseMode) -> Vec<(usize, std::ops::Range<u32>)> {
    let index = DocIndex::new(&doc.blocks);
    let mut finder = Finder::new();
    let t = finder.begin(q, FindOptions { case }, 1).unwrap();
    let r = search(&index, &t);
    finder.apply(r).unwrap();
    finder
        .matches()
        .iter()
        .map(|m| (m.block, m.range.clone()))
        .collect()
}

#[test]
fn find_reports_overlapping_matches() {
    let doc = Document::new().block(DocBlock::text("aaaa"));
    assert_eq!(
        found(&doc, "aa", CaseMode::Sensitive),
        [(0, 0..2), (0, 1..3), (0, 2..4)]
    );
}

#[test]
fn find_matches_across_style_runs() {
    let doc = Document::new().block(DocBlock::paragraph([
        InlineSpan::text("ord"),
        InlineSpan::strong("er"),
        InlineSpan::link("/x", " total"),
    ]));
    assert_eq!(found(&doc, "order tot", CaseMode::Sensitive), [(0, 0..9)]);
}

#[test]
fn find_case_modes() {
    let doc = Document::new().block(DocBlock::text("Straße STRASSE Ärger ärger İx"));
    assert_eq!(found(&doc, "strasse", CaseMode::Sensitive), []);
    assert_eq!(found(&doc, "strasse", CaseMode::AsciiInsensitive).len(), 1);
    // ASCII-insensitive leaves non-ASCII letters alone.
    assert_eq!(found(&doc, "ärger", CaseMode::AsciiInsensitive).len(), 1);
    assert_eq!(found(&doc, "ärger", CaseMode::UnicodeInsensitive).len(), 2);
    // Lowercasing, not folding: "ß" is not "ss".
    assert_eq!(
        found(&doc, "strasse", CaseMode::UnicodeInsensitive).len(),
        1
    );
    // Matches map back to the original bytes: "İ" lowercases to two characters.
    let text = "Straße STRASSE Ärger ärger İx";
    let i = text.find('İ').unwrap() as u32;
    assert_eq!(
        found(&doc, "i\u{307}x", CaseMode::UnicodeInsensitive),
        [(0, i..i + 3)]
    );
    // A match may not end inside the expansion of one character.
    assert_eq!(found(&doc, "i", CaseMode::UnicodeInsensitive), []);
}

#[test]
fn find_handles_multibyte_text() {
    let doc = Document::new().block(DocBlock::text("日本語の日本"));
    assert_eq!(
        found(&doc, "日本", CaseMode::Sensitive),
        [(0, 0..6), (0, 12..18)]
    );
}

#[test]
fn a_growing_query_refines_the_previous_matches() {
    let doc = article(5000);
    let index = DocIndex::new(&doc.blocks);
    for case in [
        CaseMode::Sensitive,
        CaseMode::AsciiInsensitive,
        CaseMode::UnicodeInsensitive,
    ] {
        let mut finder = Finder::new();
        let o = FindOptions { case };
        let mut query = String::new();
        for c in "the order".chars() {
            query.push(c);
            let t = finder.begin(&query, o, 1).unwrap();
            let refined = t.refine.is_some();
            let r = search(&index, &t);
            assert_eq!(r.refined, refined);
            finder.apply(r).unwrap();
            let full = search(&index, &Finder::new().begin(&query, o, 1).unwrap());
            assert_eq!(
                finder.matches(),
                full.matches.as_slice(),
                "{query:?} {case:?}"
            );
        }
        assert!(!finder.matches().is_empty());
    }
}

/// The one letter whose lowercase is two characters is no match of the first of them alone: a query that
/// goes on with the second finds it as one typed at once does.
#[test]
fn a_query_that_grows_into_a_letter_finds_it() {
    let options = FindOptions {
        case: CaseMode::UnicodeInsensitive,
    };
    let doc = Document::new().block(DocBlock::text("\u{130}stanbul, istanbul, i\u{307}"));
    let mut typed = flow(doc.clone(), 600, 400);
    assert_eq!(typed.mark_find("i", options).matches, 2);
    typed.mark_find("i\u{307}", options);
    let mut at_once = flow(doc, 600, 400);
    assert_eq!(at_once.mark_find("i\u{307}", options).matches, 2);
    assert_eq!(typed.finder().matches(), at_once.finder().matches());
    // It is the only one.
    let longer = ('\0'..=char::MAX).filter(|c| c.to_lowercase().count() > 1);
    assert_eq!(longer.collect::<String>(), "\u{130}");
}

/// The description of an image is no text the reader sees while the image shows, so it is searched
/// neither then nor before.
#[test]
fn the_descriptions_of_images_are_not_searched() {
    let image = ImageBlock::new("/i.png", "an order in a picture").caption("the order it shows");
    let quote = DocBlock::quote([
        DocBlock::text("before"),
        DocBlock::Image(image),
        DocBlock::text("order"),
    ]);
    let doc = Document::new()
        .block(DocBlock::text("one order"))
        .block(quote);
    let mut f = flow(doc, 600, 400);
    for (query, matches) in [
        ("o", 6),
        ("order", 3),
        ("picture", 0),
        ("picture\nthe", 0),
        ("before\n", 1),
        ("before\na", 0),
    ] {
        assert_eq!(
            f.mark_find(query, FindOptions::default()).matches,
            matches,
            "{query}"
        );
    }
    // Nor as the query grows, nor once the pixels are here.
    f.set_image_size("/i.png", Lu::whole_px(300), Lu::whole_px(100));
    assert_eq!(f.find("order", FindOptions::default()).matches, 3);
}

#[test]
fn no_more_than_so_many_matches_are_kept() {
    use rweb_flow::find::MAX_MATCHES;
    let block = |n: usize| DocBlock::text("e".repeat(n));
    let doc = Document::new()
        .block(block(MAX_MATCHES - 5))
        .block(block(20));
    let mut f = flow(doc.clone(), 600, 400);
    let options = FindOptions::default();
    // The first there are.
    assert_eq!(f.mark_find("e", options).matches, MAX_MATCHES);
    let last = f.finder().matches().last().unwrap();
    assert_eq!((last.block, last.range.clone()), (1, 4..5));
    // More of the document brings none, and another document as many.
    f.append(vec![block(9)]);
    assert_eq!(f.find_summary().matches, MAX_MATCHES);
    f.set_document(doc.block(block(7)));
    assert_eq!(f.find_summary().matches, MAX_MATCHES);
    // A longer query is not looked for only among those.
    let mut doc = Document::new().block(block(MAX_MATCHES + 1));
    doc = doc.block(DocBlock::text("each"));
    let mut f = flow(doc, 600, 400);
    f.mark_find("e", options);
    assert_eq!(f.mark_find("ea", options).matches, 1);
}

#[test]
fn stale_find_results_are_dropped() {
    let doc = Document::new().block(DocBlock::text("card theme card"));
    let index = DocIndex::new(&doc.blocks);
    let mut finder = Finder::new();
    let slow = finder.begin("card", FindOptions::default(), 1).unwrap();
    let fast = finder.begin("theme", FindOptions::default(), 1).unwrap();
    let fast_r = search(&index, &fast);
    let slow_r = search(&index, &slow);
    finder.apply(fast_r).unwrap();
    assert!(finder.apply(slow_r).is_err());
    assert_eq!(
        finder.matches(),
        [FindMatch {
            block: 0,
            range: 5..10
        }]
    );
    // A cleared query drops results too.
    let t = finder.begin("card", FindOptions::default(), 1).unwrap();
    finder.clear();
    assert!(finder.apply(search(&index, &t)).is_err());
}

#[test]
fn find_results_for_an_older_document_are_dropped() {
    let mut f = flow(every_kind(), 800, 600);
    let t = f.begin_find("quoted", FindOptions::default()).unwrap();
    let r = search(f.index(), &t);
    let mut doc = f.document().clone();
    doc.blocks.remove(0);
    f.set_document(doc);
    assert!(f.apply_find(r).is_err());
}

#[test]
fn find_jumps_to_far_matches_and_wraps() {
    let mut doc = article(25_000);
    doc.blocks
        .push(DocBlock::text("a unique needle at the end"));
    let mut f = flow(doc, 800, 600);
    let s = f.find("unique needle", FindOptions::default());
    assert_eq!(s.matches, 1);
    assert_eq!(s.current, Some(0));
    let last = f.block_count() - 1;
    assert!(f.visible_blocks().contains(&last));
    assert_eq!(f.block_height_state(last), Some(BlockHeight::Exact));
    f.prepare();
    let theme = Theme::default();
    let mut r = Recorder::default();
    f.paint(&mut r);
    assert!(r.quads.iter().any(|(_, c)| *c == theme.colors.find_current));
    assert_eq!(f.find_next().current, Some(0));

    let n = f
        .find(
            "order",
            FindOptions {
                case: CaseMode::AsciiInsensitive,
            },
        )
        .matches;
    assert!(n > 10);
    let first = f.find_summary().current.unwrap();
    assert_eq!(f.find_previous().current, Some((first + n - 1) % n));
    // A new document re-runs the query.
    let mut doc = f.document().clone();
    doc.blocks.push(DocBlock::text("one more order"));
    f.set_document(doc);
    assert_eq!(f.find_summary().matches, n + 1);
}

#[test]
fn marking_matches_leaves_the_reader_where_they_are() {
    let doc = article(3_000);
    let mut f = flow(doc.clone(), 600, 400);
    f.scroll_to(Lu::whole_px(2_000));
    f.prepare();
    let here = (f.anchor(), f.scroll_offset(), f.stats().blocks_laid_out);
    let place = |f: &Flow<_>| (f.anchor(), f.scroll_offset(), f.stats().blocks_laid_out);
    let sensitive = FindOptions::default();
    // Every match is marked, none is the current one, and nothing moves or is laid out for it.
    let s = f.mark_find("the", sensitive);
    let whole = search_all(&doc, "the");
    assert!(whole.len() > 10);
    assert_eq!((s.matches, s.current), (whole.len(), None));
    assert_eq!((f.finder().matches(), place(&f)), (&whole[..], here));
    let colors = Theme::default().colors;
    let mut r = Recorder::default();
    f.paint(&mut r);
    assert!(r.quads.iter().any(|(_, c)| *c == colors.find_match));
    assert!(r.quads.iter().all(|(_, c)| *c != colors.find_current));
    // The first from here is gone to only when that is asked for.
    // It is one further on than those of the block the view begins in that are above it.
    let first = whole.iter().position(|m| m.block >= here.0.block).unwrap();
    let above = |f: &mut Flow<_>, m: &FindMatch| {
        let end = DocPos::new(m.block, m.range.end);
        f.range_rects(SelectionRange::new(m.start(), end))[0].y < here.1
    };
    let first = first
        + (whole[first..].iter())
            .take_while(|m| above(&mut f, m))
            .count();
    assert!(first > 0);
    assert_eq!(f.find_from_here().current, Some(first));
    assert!(f.visible_blocks().contains(&whole[first].block));
    // The query it has already: the current match and the place stay.
    f.scroll_to(Lu::ZERO);
    let top = place(&f);
    let again = f.mark_find("the", sensitive);
    assert_eq!((again.matches, again.current), (whole.len(), Some(first)));
    assert_eq!(place(&f), top);
    // Another one, or the same with other options, is searched for, and none is current again.
    let longer = f.mark_find("the o", sensitive);
    assert_eq!((longer.current, place(&f)), (None, top));
    assert_eq!(f.finder().matches(), search_all(&doc, "the o"));
    let case = CaseMode::UnicodeInsensitive;
    assert_eq!(f.mark_find("THE O", sensitive).matches, 0);
    let any_case = f.mark_find("THE O", FindOptions { case });
    assert_eq!(any_case.matches, longer.matches);
    // No query marks nothing.
    assert_eq!(f.mark_find("", sensitive), FindSummary::default());
    assert_eq!((f.finder().state(), place(&f)), (&FindState::Idle, top));
}

#[test]
fn a_match_gone_to_is_the_current_one_and_comes_into_view() {
    let lines = (0..100).map(|i| DocBlock::text(format!("line {i}")));
    let mut f = flow(Document::new().blocks(lines), 600, 400);
    let options = FindOptions::default();
    // Lines 7 and 70 to 79.
    assert_eq!(f.mark_find("line 7", options).matches, 11);
    let s = f.find_to(Some(3));
    assert_eq!((s.matches, s.current), (11, Some(3)));
    assert!(f.visible_blocks().contains(&72), "{:?}", f.visible_blocks());
    // None, or one that is not there: none is the current one, and nothing scrolls.
    for none in [None, Some(11)] {
        f.find_to(Some(3));
        f.scroll_to(Lu::whole_px(1_000));
        let place = f.anchor();
        assert!((8..70).contains(&place.block), "{place:?}");
        assert_eq!(f.find_to(none).current, None, "{none:?}");
        assert_eq!(f.anchor(), place);
    }
    // From here on, and round to the first where none is below.
    assert_eq!(f.find_from_here().current, Some(1));
    f.scroll_to(f.virtualizer().max_scroll());
    assert!(f.visible_blocks().start > 79);
    assert_eq!(f.find_from_here().current, Some(0));
    assert!(f.visible_blocks().contains(&7));
    // A query whose results were still to come is answered, and what comes late is dropped.
    let ticket = f.begin_find("line 9", options).unwrap();
    assert_eq!(f.find_from_here().current, None, "nothing to go to yet");
    let late = search(f.index(), &ticket);
    assert_eq!(f.mark_find("line 9", options).matches, 11);
    assert!(f.apply_find(late).is_err());
    assert_eq!(f.find_summary().current, None);
}

/// Who types a word is where its first letters are, and stays there.
#[test]
fn typing_goes_on_from_the_match_gone_to() {
    let lines = (0..200).map(|i| DocBlock::text(format!("a row, number {i}")));
    let mut f = flow(Document::new().blocks(lines), 600, 400);
    f.scroll_to(Lu::whole_px(3_000));
    f.prepare();
    let options = FindOptions::default();
    let place = f.anchor();
    let at = |f: &mut Flow<_>, query: &str| {
        let s = f.find(query, options);
        f.prepare();
        assert!(s.current.is_some(), "{query}");
        (f.current_match().unwrap().block, f.anchor())
    };
    let first = f.visible_blocks().start + 1;
    // The first letter's match is in view: nothing scrolls, for it or for those after it, nor when
    // letters go.
    for query in ["r", "ro", "row", "row, n", "row,", "r", "number"] {
        assert_eq!(at(&mut f, query), (first, place), "{query}");
    }
    // What is found further on is gone to, and typing goes on from there.
    let far = at(&mut f, "row, number 15");
    assert_eq!(far.0, 150);
    assert_ne!(far.1, place);
    for query in ["row, number 1", "row", "w", "row, number 150"] {
        assert_eq!(at(&mut f, query), far, "{query}");
    }
    // Also with nothing found in between, and when find was closed meanwhile.
    assert_eq!(f.find("rows", options).current, None);
    assert_eq!(at(&mut f, "row"), far);
    f.clear_find();
    assert_eq!(at(&mut f, "row"), far);
    // It goes along with its block when others come before that.
    f.clear_find();
    let mut longer = f.document().clone();
    longer.blocks.splice(0..0, [DocBlock::text("a row more")]);
    f.set_document(longer);
    f.prepare();
    assert_eq!(at(&mut f, "row").0, far.0 + 1);
    let mut shorter = f.document().clone();
    shorter.blocks.remove(0);
    f.set_document(shorter);
    f.prepare();
    // Once the reader has scrolled it out of view it is from where they are.
    f.scroll_to(Lu::whole_px(3_000));
    f.prepare();
    assert_eq!(at(&mut f, "row, n"), (first, place));
    // And with the match let go of, also once its query is another one.
    f.find_to(Some(150));
    f.prepare();
    f.mark_find("ro", options);
    f.find_to(None);
    let top = f.visible_blocks().start;
    assert!((top..149).contains(&at(&mut f, "row").0));
    f.find_to(Some(first + 3));
    f.prepare();
    let near = f.anchor();
    f.find_to(None);
    let top = f.visible_blocks().start;
    let s = f.find("row, ", options);
    assert!(
        s.current < Some(first + 3) && s.current >= Some(top),
        "{s:?}"
    );
    assert_eq!(f.anchor(), near);
}

/// The reader's place is a line, also in the middle of a text of a thousand.
#[test]
fn a_match_above_the_view_is_one_the_reader_has_passed() {
    let lines: String = (0..1000).map(|n| format!("line {n}\n")).collect();
    let cells = |n: usize| [format!("line {n} ").repeat(30), format!("line {n}")];
    let table = TableBlock::new(["one", "two"]).row(cells(1)).row(cells(2));
    let doc = Document::new()
        .block(CodeBlock::new(lines).into())
        .block(DocBlock::text("line by line. ".repeat(400)))
        .block(table.into())
        .block(DocBlock::text("line"));
    let mut f = flow(doc, 600, 200);
    let options = FindOptions::default();
    let in_view = |f: &mut Flow<_>| {
        let m = f.current_match().cloned().expect("a current match");
        let (from, to) = (
            DocPos::new(m.block, m.range.start),
            DocPos::new(m.block, m.range.end),
        );
        let at = f.range_rects(SelectionRange::new(from, to))[0];
        let top = at.y - f.scroll_offset();
        top >= Lu::ZERO && top + at.h <= f.viewport_height()
    };
    for y in [10_000, 15_000] {
        f.scroll_to(Lu::whole_px(y));
        f.prepare();
        let place = f.anchor();
        f.find_to(None);
        let n = f.find("line", options).current.unwrap();
        assert_eq!(f.anchor(), place, "it is in view");
        assert!(in_view(&mut f), "{y}");
        // It is the first there: the one before it is above the view.
        f.find_to(Some(n - 1));
        assert!(f.scroll_offset() < Lu::whole_px(y), "{y}");
    }
    // In a row of cells each has lines of its own.
    let top = f.virtualizer().block_top(2);
    f.layout(2);
    f.scroll_to(top + Lu::whole_px(130));
    f.prepare();
    let place = f.anchor();
    assert_eq!(place.block, 2);
    f.find_to(None);
    f.find("line 1", options);
    assert_eq!(f.anchor(), place);
    assert!(in_view(&mut f));
    // The short one beside it, at the top of the row, is passed.
    f.find("line 1", options);
    let beside = f.index().blocks[2].text.find("line 1\n").unwrap();
    assert!((f.current_match().unwrap().range.start as usize) < beside);
    // Past every one it is the first of all.
    f.scroll_to(f.virtualizer().max_scroll());
    f.prepare();
    f.find_to(None);
    assert_eq!(f.find("line 0", options).current, Some(0));
}

/// While there is no current match the next and the one before are so from where the reader is.
#[test]
fn the_next_match_without_a_current_one_is_from_where_the_reader_is() {
    let lines = (0..200).map(|i| DocBlock::text(format!("row {i}")));
    let mut f = flow(Document::new().blocks(lines), 600, 400);
    f.mark_find("row", FindOptions::default());
    f.scroll_to(Lu::whole_px(3_000));
    f.prepare();
    let first = f.visible_blocks().start + 1;
    assert!(first > 50);
    assert_eq!(f.find_next().current, Some(first));
    assert_eq!(f.find_next().current, Some(first + 1));
    f.find_to(None);
    f.scroll_to(Lu::whole_px(3_000));
    f.prepare();
    assert_eq!(f.find_previous().current, Some(first - 1));
    // Round, at the top.
    f.find_to(None);
    f.scroll_to(Lu::ZERO);
    assert_eq!(f.find_previous().current, Some(199));
}

#[test]
fn a_new_document_keeps_the_current_match_and_the_place() {
    let line = |i: usize| DocBlock::text(format!("line {i}"));
    let doc = Document::new().blocks((0..100).map(line));
    let mut f = flow(doc.clone(), 600, 400);
    // Line 72 is the current match, and the reader has gone on to somewhere else.
    f.mark_find("line 7", FindOptions::default());
    f.find_to(Some(3));
    f.scroll_to(Lu::whole_px(1_000));
    f.prepare();
    let (current, place) = (f.current_match().cloned().unwrap(), f.anchor());
    assert_eq!(current.block, 72);
    assert!((1..72).contains(&place.block), "{place:?}");
    let moved = |by: usize| ScrollAnchor {
        block: place.block + by,
        ..place
    };
    // One more match comes after both, then two before them.
    let mut longer = doc.clone();
    longer.blocks.push(line(79));
    f.set_document(longer.clone());
    let s = f.find_summary();
    assert_eq!((s.matches, s.current), (12, Some(3)));
    assert_eq!((f.current_match(), f.anchor()), (Some(&current), place));
    longer.blocks.splice(0..0, [line(70), line(71), line(8)]);
    f.set_document(longer.clone());
    let s = f.find_summary();
    assert_eq!((s.matches, s.current), (14, Some(5)));
    let same = FindMatch {
        block: 75,
        range: current.range.clone(),
    };
    assert_eq!((f.current_match(), f.anchor()), (Some(&same), moved(3)));
    // Its block becomes another: none is the current one, though it says the same words there.
    longer.blocks[75] = DocBlock::text("line 72 again");
    f.set_document(longer.clone());
    let s = f.find_summary();
    assert_eq!((s.matches, s.current), (14, None));
    assert_eq!(f.anchor(), moved(3));
    // None stays none.
    longer.blocks.pop();
    f.set_document(longer);
    let s = f.find_summary();
    assert_eq!((s.matches, s.current), (13, None));
    assert_eq!(f.anchor(), moved(3));
    // Another document is read from its top, whatever is found in it.
    f.find_to(Some(1));
    f.set_document(Document::new().blocks((0..60).map(|i| DocBlock::text(format!("a line {i}")))));
    let s = f.find_summary();
    assert_eq!((s.matches, s.current), (1, None));
    assert_eq!(f.scroll_offset(), Lu::ZERO);
}

#[test]
fn a_search_that_runs_while_the_document_changes_is_answered_by_the_new_one() {
    let line = |i: usize| DocBlock::text(format!("line {i}"));
    let mut f = flow(Document::new().blocks((0..60).map(line)), 600, 400);
    let ticket = f.begin_find("line 9", FindOptions::default()).unwrap();
    let late = search(f.index(), &ticket);
    f.set_document(Document::new().blocks((0..100).map(line)));
    // Whoever asked for it is taken to the first match, as by the results that were awaited.
    let s = f.find_summary();
    assert_eq!((s.matches, s.current), (11, Some(0)));
    assert!(f.visible_blocks().contains(&9));
    assert!(f.apply_find(late).is_err());
    assert_eq!(f.find_summary(), s);
}

/// What was painted, from back to front: the colour of a rectangle, `None` for a glyph.
#[derive(Default)]
struct Layers(Vec<Option<Color>>);

impl Layers {
    /// The colours of what is behind the first glyph.
    fn behind(&self) -> Vec<Color> {
        self.0.iter().copied().map_while(|c| c).collect()
    }
}

impl Painter for Layers {
    fn quad(&mut self, _: Rect, color: Color) {
        self.0.push(Some(color));
    }
    fn glyph(&mut self, _: Lu, _: Lu, _: &Glyph, _: Lu, _: Color) {
        self.0.push(None);
    }
    fn image(&mut self, _: Rect, _: &str) {}
}

#[test]
fn marks_are_painted_behind_the_text() {
    use rweb_flow::flat::style::{CODE, LINK};
    let theme = Theme::default();
    let c = &theme.colors;
    // In a document: over the background of code, which hides what is behind it, then the
    // selection, then the text with the line under a link.
    let code = InlineSpan::code("order");
    let doc = Document::new().block(DocBlock::paragraph([
        InlineSpan::link("/", "This"),
        InlineSpan::text(" "),
        code,
        InlineSpan::text(" and that order"),
    ]));
    let mut f = flow(doc, 800, 600);
    assert_eq!(f.find("order", FindOptions::default()).matches, 2);
    f.select_all();
    let mut painted = Layers::default();
    f.paint(&mut painted);
    let marks = [c.code_background, c.find_match, c.find_current, c.selection];
    assert_eq!(painted.behind(), [&marks[..], &[c.link]].concat());
    // In a text outside a document the marks are the caller's, in bytes of the whole text.
    let runs = [("This", LINK), (" ", 0), ("order", CODE), (" and that", 0)];
    let text = StyledText::new(None, runs);
    let mut flow = TextFlow::new(harfrust_shaper());
    let l = flow.layout(&text, &theme, None);
    let painted = |l: &TextLayout, found: &[std::ops::Range<u32>], current| {
        let mut painted = Layers::default();
        let quads = l.paint(found, current, c, LINES, &mut painted).quads;
        assert_eq!(quads, painted.0.iter().flatten().count());
        painted
    };
    let expected = [c.code_background, c.find_match, c.find_current, c.link];
    let marked = painted(&l, &[3..6, 5..10], Some(1));
    assert_eq!(marked.behind(), expected);
    // A range that goes past the end marks nothing, nor does an empty one or one turned round.
    let end = text.text().len() as u32;
    let turned = std::ops::Range { start: 9, end: 6 };
    for none in [end - 1..end + 1, end..end + 9, 900..u32::MAX, 4..4, turned] {
        for current in [None, Some(0)] {
            let marked = painted(&l, core::slice::from_ref(&none), current).0;
            assert_eq!(marked, painted(&l, &[], None).0, "{none:?}");
        }
    }
    let nothing = flow.layout(&StyledText::new(None, []), &theme, None);
    assert_eq!(painted(&nothing, &[0..4, 1..5], None).0, []);
}

/// The colours of matches in `theme`'s, and those of a selection.
fn mark_colors() -> [Color; 3] {
    let c = Theme::default().colors;
    [c.find_match, c.find_current, c.selection]
}

/// What a frame does for matches and for the selection is about the lines in view, however long the text
/// is that these are in.
#[test]
fn only_what_is_in_view_is_marked() {
    let lines = "tea e e e e e\n".repeat(2_000);
    let cell = "tea e ".repeat(2_000);
    let table = TableBlock::new(["one", "two"]).row([cell.as_str(), "e"]);
    let docs = [
        DocBlock::Code(CodeBlock::new(lines.clone())),
        DocBlock::text(cell.clone()),
        DocBlock::Table(table),
    ];
    let line = Theme::default().line_height(Theme::default().body_size);
    for block in docs {
        let mut f = flow(Document::new().block(block), 600, 400);
        f.mark_find("e", FindOptions::default());
        f.select_all();
        for y in [0, 9_000] {
            f.scroll_to(Lu::whole_px(y));
            f.prepare();
            let mut r = Recorder::default();
            f.paint(&mut r);
            let marks = r.quads.iter().filter(|(_, c)| mark_colors().contains(c));
            let marks: Vec<Rect> = marks.map(|(r, _)| *r).collect();
            assert!(!marks.is_empty());
            let out = marks
                .iter()
                .filter(|r| r.bottom() < -line || r.y > Lu::whole_px(400) + line);
            assert_eq!(out.count(), 0, "of {}", marks.len());
        }
    }
}

/// The same in a text outside a document, whose lines are where its caller says.
#[test]
fn a_text_paints_what_is_in_view() {
    let theme = Theme::default();
    let line = theme.line_height(theme.body_size);
    let text = StyledText::new(None, [("tea e\n".repeat(100).as_str(), 0)]);
    let layout = TextFlow::new(harfrust_shaper()).layout(&text, &theme, None);
    let found: Vec<_> = (text.text().match_indices('e'))
        .map(|(at, _)| at as u32..at as u32 + 1)
        .collect();
    let painted = |from: i64, to: i64| {
        let (mut r, view) = (Recorder::default(), line * from..line * to);
        let stats = layout.paint(&found, Some(2), &theme.colors, view, &mut r);
        (stats.lines, r.quads.len(), r.glyphs)
    };
    assert_eq!(painted(0, 2), (2, 4, 10));
    assert_eq!(painted(50, 53), (3, 6, 15));
    // Below the view, and above it.
    assert_eq!((painted(-9, 0), painted(200, 300)), ((0, 0, 0), (0, 0, 0)));
    // Where its lines begin.
    assert_eq!(layout.line_below(Lu::ZERO), Some((0, Lu::ZERO)));
    assert_eq!(layout.line_below(line * 2 - Lu(1)), Some((12, line * 2)));
    assert_eq!(layout.line_below(line * 2 + Lu(1)), Some((18, line * 3)));
    assert_eq!(layout.line_below(line * 200), None);
}

/// A mark is where letters are: also in a table wider than the column, whose text is cut there.
#[test]
fn nothing_is_marked_where_the_text_is_cut() {
    let cells = |s: &str| {
        (0..8)
            .map(|n| format!("{s}orderorder{n}"))
            .collect::<Vec<_>>()
    };
    let table = TableBlock::new(cells("H")).row(cells("c"));
    let mut f = flow(Document::new().block(table.into()), 400, 400);
    let s = f.find("order", FindOptions::default());
    assert_eq!(s.matches, 32);
    f.select_all();
    let mut r = Recorder::default();
    f.paint(&mut r);
    let right = f.column_x() + f.column_width();
    for color in mark_colors() {
        let marks: Vec<_> = r.quads.iter().filter(|(_, c)| *c == color).collect();
        assert!(!marks.is_empty(), "{color:?}");
        let out = marks
            .iter()
            .find(|(r, _)| r.right() > right || r.w <= Lu::ZERO);
        assert_eq!(out, None, "right of {right:?}");
    }
}

/// The current match is seen whole, also where others lie over a part of it.
#[test]
fn the_current_match_is_painted_over_the_others() {
    let [found, current, _] = mark_colors();
    let theme = Theme::default();
    let marked = |quads: Vec<(Rect, Color)>| {
        let at = quads.iter().position(|(_, c)| *c == current);
        let at = at.expect("it is marked");
        assert!(quads.iter().any(|(_, c)| *c == found));
        assert!(quads[at..].iter().all(|(_, c)| *c != found), "{quads:?}");
        quads[at].0.w
    };
    let doc = Document::new().block(DocBlock::text("total 1000000"));
    let mut f = flow(doc, 600, 400);
    assert_eq!(f.mark_find("000", FindOptions::default()).matches, 4);
    f.find_to(Some(1));
    let mut r = Recorder::default();
    f.paint(&mut r);
    let whole = marked(r.quads);
    // In a text outside a document as well.
    let text = StyledText::new(None, [("total 1000000", 0)]);
    let layout = TextFlow::new(harfrust_shaper()).layout(&text, &theme, None);
    let found = [7..10, 8..11, 9..12, 10..13];
    let mut r = Recorder::default();
    layout.paint(&found, Some(1), &theme.colors, LINES, &mut r);
    assert_eq!(marked(r.quads), whole);
}

/// All lines of a text.
const LINES: std::ops::Range<Lu> = Lu::ZERO..Lu::MAX;

#[test]
fn the_visible_links_are_listed_once_in_order_without_images_or_far_blocks() {
    let mut doc = Document::new()
        .block(DocBlock::paragraph([
            InlineSpan::link("/b", "b"),
            InlineSpan::text(" and "),
            InlineSpan::link("/a", "a"),
            InlineSpan::text(" and "),
            InlineSpan::link("/b", "b again"),
        ]))
        .block(DocBlock::Image(ImageBlock::new("/i.png", "a picture")))
        .block(DocBlock::paragraph([InlineSpan::link("/c", "c")]));
    for _ in 0..400 {
        doc = doc.block(DocBlock::text("filler"));
    }
    doc = doc.block(DocBlock::paragraph([InlineSpan::link("/far", "far")]));
    let f = flow(doc, 800, 600);
    assert_eq!(f.visible_links(8), ["/b", "/a", "/c"]);
    assert_eq!(f.visible_links(2), ["/b", "/a"]);
    assert!(f.visible_links(0).is_empty());
}

// ---- a text outside a document ---------------------------------------------------------------

/// What each line of `runs`, laid out `width_chars` characters wide in the bundled font at one
/// size, shows.
fn text_lines(heading: Option<u8>, runs: &[(&str, u8)], width_chars: i64) -> Vec<String> {
    let mut theme = Theme::default();
    theme.code_size = theme.body_size;
    theme.heading_sizes = [theme.body_size; 6];
    let mut s = harfrust_shaper();
    let st = style(&mut s, theme.body_size);
    // Lines break at whole pixels: a width of so many characters, rounded up.
    let width = Lu(advance(&mut s, st) * width_chars).ceil_px();
    let text = StyledText::new(heading, runs.iter().copied());
    let layout = TextFlow::new(s).layout(&text, &theme, Some(width));
    layout
        .lines()
        .map(|l| text.text()[l.start as usize..l.end as usize].to_owned())
        .collect()
}

#[test]
fn the_runs_of_a_text_wrap_as_one_flow() {
    use rweb_flow::flat::style::{CODE, EMPHASIS, LINK, STRONG};
    let runs = [
        ("Order seven is ", 0),
        ("paid", STRONG),
        (", its pre", 0),
        ("fix", EMPHASIS),
        (" is ", 0),
        ("A-7", CODE),
        (" and ", 0),
        ("every order is here", LINK),
        (".", 0),
    ];
    let whole: String = runs.iter().map(|(t, _)| *t).collect();
    for width in [9, 12, 16, 23, 200] {
        let lines = text_lines(None, &runs, width);
        // The same lines as the text in one run: where a run begins or ends breaks nothing.
        assert_eq!(lines, text_lines(None, &[(&whole, 0)], width), "{width}");
        assert_eq!(lines, text_lines(Some(2), &runs, width), "{width}");
        assert_eq!(lines.concat(), whole);
    }
    assert_eq!(
        text_lines(None, &runs, 16),
        [
            "Order seven is ",
            "paid, its prefix ",
            "is A-7 and every ",
            "order is here."
        ]
    );
}

#[test]
fn a_text_says_where_its_runs_are_and_how_wide_it_is() {
    use rweb_flow::flat::style::{LINK, STRONG};
    let theme = Theme::default();
    let mut s = harfrust_shaper();
    let st = style(&mut s, theme.body_size);
    let adv = advance(&mut s, st);
    let line = theme.line_height(theme.body_size);
    let text = StyledText::new(None, [("ab ", 0), ("cd ef", LINK), (" g", STRONG)]);
    assert_eq!(text.text(), "ab cd ef g");
    assert_eq!((text.run(1), text.run(2)), (3..8, 8..10));
    assert_eq!(text.run(9), 10..10);
    let mut f = TextFlow::new(s);
    // Six characters fit: the link is on two lines, one rectangle on each.
    let l = f.layout(&text, &theme, Some(Lu(adv * 6).ceil_px()));
    let rects = l.rects(text.run(1));
    assert_eq!(
        rects,
        [
            Rect::new(Lu(adv * 3), Lu::ZERO, Lu(adv * 3), line),
            Rect::new(Lu::ZERO, line, Lu(adv * 2), line),
        ]
    );
    assert_eq!((l.height(), l.width()), (line * 2, Lu(adv * 5)));
    // Unwrapped it is one line, as wide as its text; at its narrowest no word is cut.
    let one = f.layout(&text, &theme, None);
    assert_eq!((one.height(), one.width()), (line, Lu(adv * 10)));
    assert_eq!(one.min_width(), Lu(adv * 2));
    assert_eq!(one.rects(text.run(1)).len(), 1);
    // One that reads from the right begins at the right end of its own line.
    let hebrew = StyledText::new(None, [("\u{5e9}\u{5dc}", 0)]);
    let l = f.layout(&hebrew, &theme, None);
    assert_eq!(l.rects(0..4)[0].x, Lu::ZERO);
    // It paints its glyphs, and the link's line under them; again from the caches.
    let l = f.layout(&text, &theme, Some(Lu(adv * 6).ceil_px()));
    let mut r = Recorder::default();
    assert_eq!(l.paint(&[], None, &theme.colors, LINES, &mut r).lines, 2);
    assert_eq!(r.glyphs, 10);
    assert!(r.quads.iter().all(|(_, c)| *c == theme.colors.link));
    assert_eq!(r.quads.len(), 2);
    let shaped = f.cache().stats().shaped_misses;
    f.layout(&text, &theme, Some(Lu(adv * 4)));
    assert_eq!(f.cache().stats().shaped_misses, shaped);
    // No text is still one line high, and nothing.
    let empty = f.layout(&StyledText::new(None, []), &theme, Some(Lu::whole_px(50)));
    assert_eq!((empty.height(), empty.width()), (line, Lu::ZERO));
}

// --- A document that arrives in parts ----------------------------------------------------------

/// What the document view draws of a document: each block's text, its leaf texts with their styles,
/// markers and containers, and where its links lead.
fn drawn(doc: &Document) -> Vec<impl PartialEq + core::fmt::Debug + use<>> {
    DocIndex::new(&doc.blocks)
        .blocks
        .iter()
        .map(|b| {
            let links: Vec<Option<String>> = (0..b.text.len() as u32)
                .map(|at| b.link_at(at).map(str::to_owned))
                .collect();
            let segments: Vec<_> = b
                .segments
                .iter()
                .map(|s| {
                    let runs: Vec<_> = s.runs.iter().map(|r| (r.len, r.style)).collect();
                    let s = s.clone();
                    (s.range, s.kind, s.containers, s.marker, runs)
                })
                .collect();
            (b.text.clone(), b.kind.clone(), segments, links)
        })
        .collect()
}

#[test]
fn a_document_that_came_as_a_view_tree_draws_the_same() {
    for doc in [every_kind(), article(3_000)] {
        let content = Content::new(&doc).unwrap();
        let (mut reader, mut read) = ContentReader::first(content.first(3)).unwrap();
        for from in (3..content.blocks()).step_by(4) {
            read.blocks
                .extend(reader.more(content.more(from, from + 4)).unwrap());
        }
        assert_eq!(read.title, doc.title);
        assert_eq!(drawn(&read), drawn(&doc));
    }
}

/// A flow showing the first `n` blocks of `doc`, and the rest of them.
fn begun(doc: &Document, n: usize) -> (Flow<rweb_flow::shaper::HarfRustShaper>, Vec<DocBlock>) {
    let mut first = doc.clone();
    let rest = first.blocks.split_off(n);
    (flow(first, 600, 400), rest)
}

#[test]
fn a_document_that_arrived_in_parts_is_the_same_as_one_that_came_whole() {
    let doc = article(3_000);
    let (mut f, rest) = begun(&doc, 2);
    for part in rest.chunks(7) {
        let before = f.document_generation();
        f.append(part.to_vec());
        assert!(f.document_generation() > before);
    }
    let mut whole = flow(doc.clone(), 600, 400);
    assert_eq!(f.document(), &doc);
    assert_eq!(f.block_count(), whole.block_count());
    f.prepare();
    // Laid out from the same place, they are as high everywhere.
    for b in 0..whole.block_count() {
        assert_eq!(f.layout(b).height, whole.layout(b).height);
    }
    assert_eq!(f.content_height(), whole.content_height());
    // Nothing more is nothing.
    let before = f.document_generation();
    f.append(Vec::new());
    assert_eq!(f.document_generation(), before);
}

#[test]
fn what_the_user_does_stays_while_the_document_grows() {
    let doc = article(3_000);
    let (mut f, rest) = begun(&doc, 12);
    // Scrolled into the text, with a selection that ends in the last block there is.
    let first = f.find("the", FindOptions::default());
    assert!(first.matches > 2);
    f.find_next();
    f.scroll_to(Lu::whole_px(123));
    f.prepare();
    let (from, last) = (DocPos::new(3, 4), DocPos::new(11, 5));
    f.begin_selection(from, Granularity::Character);
    f.extend_selection(last);
    let (offset, anchor) = (f.scroll_offset(), f.anchor());
    let selected = f.selected_text();
    let current = f.current_match().cloned();
    let laid_out = f.stats().blocks_laid_out;

    let mut found = first.matches;
    let half = rest.len() / 2;
    for part in [&rest[..half], &rest[half..]] {
        f.append(part.to_vec());
        assert_eq!((f.scroll_offset(), f.anchor()), (offset, anchor));
        assert_eq!(f.selected_text(), selected);
        assert_eq!(f.current_match().cloned(), current);
        assert!(
            f.find_summary().matches > found,
            "the new blocks are searched"
        );
        found = f.find_summary().matches;
    }
    assert_eq!(
        f.stats().blocks_laid_out,
        laid_out,
        "nothing is laid out for it"
    );
    let whole = search_all(&doc, "the");
    assert_eq!(f.finder().matches(), whole);
    // The selection goes on into what came, and the next match is there.
    f.extend_selection(DocPos::new(14, 1));
    assert!(f.selected_text().len() > selected.len());
    let in_new = whole.iter().position(|m| m.block >= 12).unwrap();
    while f.find_summary().current != Some(in_new) {
        f.find_next();
    }
    let found = f.current_match().unwrap().clone();
    assert!(f.visible_blocks().contains(&found.block));
}

fn search_all(doc: &Document, query: &str) -> Vec<FindMatch> {
    let mut finder = Finder::new();
    let ticket = finder.begin(query, FindOptions::default(), 0).unwrap();
    search(&DocIndex::new(&doc.blocks), &ticket).matches
}

#[test]
fn a_match_that_arrives_later_is_found_and_goes_nowhere_by_itself() {
    let doc = Document::new().blocks((0..60).map(|i| DocBlock::text(format!("line {i}"))));
    let (mut f, rest) = begun(&doc, 40);
    assert_eq!(f.find("line 55", FindOptions::default()).matches, 0);
    f.append(rest);
    let s = f.find_summary();
    assert_eq!((s.matches, s.current), (1, None));
    assert_eq!(f.scroll_offset(), Lu::ZERO);
    f.find_next();
    assert_eq!(f.current_match().unwrap().block, 55);
    assert!(f.scroll_offset() > Lu::ZERO);
}

#[test]
fn a_search_that_runs_while_the_document_grows_ends_with_all_of_it() {
    let doc = Document::new().blocks((0..60).map(|i| DocBlock::text(format!("line {i}"))));
    let (mut f, rest) = begun(&doc, 40);
    let ticket = f.begin_find("line 5", FindOptions::default()).unwrap();
    let late = search(f.index(), &ticket);
    f.append(rest);
    // 5 and 50 to 59; what was found in the shorter document is not taken for it.
    assert_eq!(f.find_summary().matches, 11);
    assert!(f.apply_find(late).is_err());
    assert_eq!(f.find_summary().matches, 11);
}

#[test]
fn a_document_that_grows_from_nothing_starts_at_the_top() {
    let doc = article(1_000);
    let (mut f, rest) = begun(&doc, 0);
    f.append(rest);
    f.prepare();
    assert_eq!(f.scroll_offset(), Lu::ZERO);
    assert_eq!(f.visible_blocks().start, 0);
}
