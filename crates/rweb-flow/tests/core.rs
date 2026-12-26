//! The core without a window: heights and anchoring, shaping and line breaking with the bundled
//! font, layout of every block kind, selection and copy, find, and document updates.

use proptest::prelude::*;
use rweb::doc::content::{Content, ContentReader};
use rweb::doc::{CodeBlock, DocBlock, Document, ImageBlock, InlineSpan, ListBlock, TableBlock};
use rweb_flow::fenwick::{HeightTree, ScrollAlign, ScrollAnchor, Virtualizer};
use rweb_flow::find::{CaseMode, FindMatch, FindOptions, FindState, Finder, search};
use rweb_flow::flat::{DocIndex, SegmentKind};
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
    let stats = f.paint(&mut r, false);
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
fn a_table_breaks_the_words_there_is_no_room_for() {
    let hash = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";
    let mut table = TableBlock::new(["File", "Sum", "Get it"]);
    table.rows = vec![vec![
        vec![InlineSpan::text("a.tar.gz")],
        vec![InlineSpan::code(hash)],
        vec![InlineSpan::link("/a.tar.gz", "Download")],
    ]];
    // The cells of `table` in a view `width` wide: how many lines each has, and whether it is all in
    // the column.
    let cells = |table: &TableBlock, width: i64| -> Vec<(usize, bool)> {
        let mut f = flow(Document::new().block(table.clone().into()), width, 400);
        let column = f.column_width();
        let layout = f.layout(0);
        let cells = layout.paras.iter().map(|p| {
            let widest = p.lines.lines.iter().map(|l| l.width).max();
            assert!(widest <= Some(p.width), "a cell {:?} wide", p.width);
            let is_in = p.x >= Lu::ZERO && p.x + p.width <= column;
            (p.lines.lines.len(), is_in)
        });
        cells.collect()
    };
    // Only the word that needs more than its share gives way, and it has all that the others leave.
    let one = (1, true);
    assert_eq!(cells(&table, 900), [one; 6]);
    assert_eq!(cells(&table, 550), [one, one, one, one, (2, true), one]);
    // With one more like it they share alike.
    table.rows[0][0] = vec![InlineSpan::code(hash)];
    let shared = cells(&table, 550);
    assert_eq!((shared[3], shared[5]), (shared[4], one));
    assert!(shared[3].0 > 2, "{shared:?}");
    // However narrow it is, a column has room for a few letters. Those there is no room for are cut off.
    let word = |n: usize| format!("Column{n}");
    let wide = TableBlock::new((0..40).map(word).collect::<Vec<_>>());
    let cut = cells(&wide, 550);
    assert!(cut[0].1 && !cut[39].1, "{cut:?}");
    assert!(cut.iter().all(|(lines, _)| *lines < 8), "{cut:?}");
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

/// Where the block is that is read, and how high it is.
fn read_at(f: &Flow<rweb_flow::shaper::HarfRustShaper>) -> (ScrollAnchor, Lu) {
    let at = f.anchor();
    assert_eq!(f.block_height_state(at.block), Some(BlockHeight::Exact));
    (at, f.virtualizer().tree().height(at.block))
}

#[test]
fn what_is_read_stays_where_it_is_as_the_width_changes() {
    let mut f = flow(article(3000), 500, 600);
    let mut deep = 0;
    for down in (0..12_000).step_by(170) {
        f.set_viewport(Lu::whole_px(500), Lu::whole_px(600));
        f.scroll_to(Lu::whole_px(down));
        f.prepare();
        let (was, height) = read_at(&f);
        deep += usize::from(was.offset > height / 2);
        // The lines are the same ones, so nothing is elsewhere, however often it happens.
        for more in [1, 0, 1, 0] {
            f.set_viewport(Lu::whole_px(500) + Lu(more), Lu::whole_px(600));
            f.prepare();
            assert_eq!(read_at(&f), (was, height), "{down}");
        }
        // Others take more room or less, and the same share of that is above.
        f.set_viewport(Lu::whole_px(380), Lu::whole_px(600));
        f.prepare();
        let (now, higher) = read_at(&f);
        assert_eq!(now.block, was.block);
        let share = was.offset.scale(higher.0, height.0);
        assert!(
            (now.offset - share).0.abs() <= 1,
            "{down}: {now:?} not {share:?}"
        );
    }
    assert!(deep > 10, "{deep} times it was far down in a block");
}

#[test]
fn a_place_far_down_in_a_block_is_gone_to_before_that_was_laid_out() {
    let mut f = flow(article(3000), 500, 600);
    let mut past = 0;
    for down in (0..12_000).step_by(170) {
        f.scroll_to(Lu::whole_px(down));
        f.prepare();
        let (at, _) = read_at(&f);
        // As a view that comes up now, which knows no block's height.
        let mut new = flow(article(3000), 500, 600);
        past += usize::from(at.offset > new.virtualizer().tree().height(at.block));
        new.reveal(at.block, at.offset, Lu::ZERO, ScrollAlign::Top);
        new.prepare();
        assert_eq!(new.anchor(), at, "{down}");
    }
    assert!(
        past > 0,
        "none was past what its block was thought to be high"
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
    f.paint(&mut r, false);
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
    f.paint(&mut r, false);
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

/// In a text higher than the view what is above the view or below it is out of view, though its block is
/// in it.
#[test]
fn what_is_out_of_view_of_a_long_text_is_not_where_the_reader_is() {
    let lines: String = (0..1000).map(|n| format!("line {n}\n")).collect();
    let mut f = flow(
        Document::new().block(CodeBlock::new(lines).into()),
        600,
        200,
    );
    let options = FindOptions::default();
    let line = |f: &Flow<_>| {
        let m = f.current_match().unwrap();
        let before = &f.index().blocks[0].text[..m.range.start as usize];
        before.matches('\n').count()
    };
    // Found further down in the same text it comes into view.
    f.find("line 500", options);
    assert_eq!(line(&f), 500);
    let down = f.scroll_offset();
    assert!(down > Lu::whole_px(5_000), "{down:?}");
    // The reader goes on, down and up: the match is not where they are any more.
    for y in [15_000, 2_000] {
        f.find_to(Some(0));
        f.find("line 500", options);
        f.scroll_to(Lu::whole_px(y));
        f.prepare();
        let place = f.anchor();
        f.find("line", options);
        assert_eq!(f.anchor(), place, "{y}");
        // It is the first line in view, or the one after that where the first is cut.
        let first = (Lu::whole_px(y).0 / f.theme().line_height(f.theme().code_size).0) as usize;
        assert!((first - 1..first + 3).contains(&line(&f)), "{y}");
    }
}

/// Who types a word stays where its first letters are, also in a view that is lower than a line.
#[test]
fn typing_in_a_view_lower_than_a_line_goes_nowhere() {
    let rows = (0..50).map(|n| DocBlock::heading(1, format!("Order {n}")));
    let doc = Document::new().blocks(rows);
    let options = FindOptions {
        case: CaseMode::UnicodeInsensitive,
    };
    for height in [0, 20, 40, 400] {
        let mut f = flow(doc.clone(), 600, height);
        let at = ["o", "or", "ord", "orde", "order"].map(|query| {
            let at = f.find(query, options).current;
            f.prepare();
            at
        });
        assert_eq!(at, [Some(0); 5], "{height}");
        // Not where another line is all that is seen.
        f.scroll_to(f.virtualizer().block_top(20) + Lu::whole_px(5));
        f.prepare();
        assert!(f.find("o", options).current > Some(10), "{height}");
    }
}

/// A line of which less is out of view than can be seen is in view.
#[test]
fn a_line_cut_by_a_part_of_a_pixel_is_in_view() {
    let rows = (0..100).map(|n| DocBlock::text(format!("row {n}")));
    let mut f = flow(Document::new().blocks(rows), 600, 400);
    f.prepare();
    let top = f.virtualizer().block_top(20);
    let mut first = |by: Lu| {
        f.find_to(None);
        f.scroll_to(top + by);
        f.prepare();
        let at = f.find("row", FindOptions::default()).current;
        assert_eq!(f.scroll_offset(), top + by, "nothing scrolls");
        // Nor does it go on from there.
        assert_eq!(f.find("ro", FindOptions::default()).current, at);
        at
    };
    assert_eq!(first(Lu::ZERO), Some(20));
    assert_eq!(first(Lu(1)), Some(20));
    assert_eq!(first(Lu::whole_px(3)), Some(21));
}

/// Who types where as many matches as are kept are all before them stays there, for the next one may be one
/// that is not kept. The next and the previous go to one that is.
#[test]
fn typing_after_all_matches_that_are_kept_goes_nowhere() {
    use rweb_flow::find::MAX_MATCHES;
    let row = |n: usize| {
        let birds = ["seven swans", "some ducks"][usize::from(!n.is_multiple_of(20))];
        DocBlock::text(format!("row {n}: {birds}"))
    };
    let before = DocBlock::text("s ".repeat(MAX_MATCHES));
    let doc = Document::new().block(before).blocks((1..400).map(row));
    let options = FindOptions::default();
    let mut f = flow(doc, 600, 400);
    f.scroll_to(f.virtualizer().block_top(200));
    f.prepare();
    let place = f.anchor();
    let mut typed = |query: &str| {
        let current = f.find(query, options).current;
        f.prepare();
        let at = current.map(|_| f.current_match().unwrap().block);
        (at, f.anchor())
    };
    assert_eq!(typed("s"), (None, place), "nothing scrolls");
    // With the next letter it is found from there on, and stays that when one goes.
    let swans = typed("se");
    assert!((200..=220).contains(&swans.0.unwrap()), "{swans:?}");
    assert_eq!(typed("s"), (None, swans.1));
    for query in ["se", "sev", "seven"] {
        assert_eq!(typed(query), swans, "{query}");
    }
    // Where all of them are known it is after the last one, and round.
    f.scroll_to(f.virtualizer().max_scroll());
    f.prepare();
    let s = f.find("seven", options);
    assert!(s.matches < 20 && s.current == Some(0), "{s:?}");
    // The next and the previous go round among those that are kept.
    let end = |f: &mut Flow<_>| {
        f.find_to(None);
        f.scroll_to(f.virtualizer().max_scroll());
        f.prepare();
    };
    end(&mut f);
    let s = f.find("s", options);
    assert_eq!((s.matches, s.current), (MAX_MATCHES, None));
    assert_eq!(f.find_next().current, Some(0));
    end(&mut f);
    assert_eq!(f.find_previous().current, Some(MAX_MATCHES - 1));
}

/// Where typing goes on from is where the last match gone to is, and nowhere once that was let go of.
#[test]
fn an_older_match_is_no_place_to_go_on_from() {
    let doc = Document::new().blocks((0..20).map(|n| DocBlock::text(format!("row {n}"))));
    let mut f = flow(doc.clone(), 600, 400);
    let options = FindOptions::default();
    f.mark_find("row", options);
    f.find_to(Some(3));
    // Let go of while what is found for another query is still to come.
    let ticket = f.begin_find("ro", options).unwrap();
    assert_eq!(f.finder().place(), Some(DocPos::new(3, 0)));
    f.find_to(None);
    assert_eq!(f.finder().place(), None);
    let found = search(f.index(), &ticket);
    assert_eq!(f.apply_find(found).unwrap().current, Some(0));
    // The one that is stepped to takes its place, also when that goes with its block.
    let index = DocIndex::new(&doc.blocks);
    let mut finder = Finder::new();
    for (query, to) in [("row", Some(3)), ("ro", None)] {
        let ticket = finder.begin(query, options, 1).unwrap();
        finder.apply(search(&index, &ticket)).unwrap();
        to.into_iter().for_each(|to| finder.go_to(Some(to)));
    }
    assert_eq!(finder.place(), Some(DocPos::new(3, 0)));
    assert_eq!(finder.step(true), Some(0));
    finder.remap(&index, 0..1, 1, 2);
    assert_eq!((finder.current(), finder.place()), (None, None));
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
    f.paint(&mut painted, false);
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
            f.paint(&mut r, false);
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
    // Where the line with a byte of the text is, wherever on it that is.
    let lines = [0, 5, 6, 17, 18].map(|byte| layout.line_with(byte));
    assert_eq!(
        lines,
        [0, 0, 1, 2, 3].map(|n| Some(line * n..line * (n + 1)))
    );
    let last = text.text().len() as u32;
    let of_last = layout.line_with(last).unwrap();
    assert!(of_last.start >= line * 99, "{of_last:?}");
    assert_eq!(layout.line_with(last + 100), Some(of_last));
}

/// A mark is where letters are: also in a table wider than the column, whose text is cut there.
#[test]
fn nothing_is_marked_where_the_text_is_cut() {
    // Too many columns for a few letters in each.
    let cells = |s: &str| {
        (0..20)
            .map(|n| format!("{s}orderorder{n}"))
            .collect::<Vec<_>>()
    };
    let table = TableBlock::new(cells("H")).row(cells("c"));
    let mut f = flow(Document::new().block(table.into()), 400, 400);
    let s = f.find("order", FindOptions::default());
    assert_eq!(s.matches, 80);
    f.select_all();
    let mut r = Recorder::default();
    f.paint(&mut r, false);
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
    f.paint(&mut r, false);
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

// --- Links with the keyboard -------------------------------------------------------------------

type HeadlessFlow = Flow<rweb_flow::shaper::HarfRustShaper>;

/// The text of the link the keyboard is at.
fn at_link(f: &HeadlessFlow) -> Option<&str> {
    let link = f.keyboard_link()?;
    assert!(f.keyboard_link_target().is_some());
    Some(f.index().link_text(link))
}

/// Goes from link to link until there is none that way: the text of each.
fn all_links(f: &mut HeadlessFlow, forward: bool) -> Vec<String> {
    let mut out = Vec::new();
    while f.step_link(forward) {
        out.push(at_link(f).expect("a link").to_owned());
        assert!(out.len() < 100, "it ends: {out:?}");
    }
    assert_eq!(at_link(f), None);
    out
}

/// A paragraph that is a link to `/{text}`.
fn link_line(text: &str) -> DocBlock {
    DocBlock::paragraph([InlineSpan::link(format!("/{text}"), text)])
}

#[test]
fn the_keyboard_goes_through_every_link_in_the_order_of_the_text() {
    let link = |text: &str| InlineSpan::link(format!("/{text}"), text);
    let spans = |href: &str, spans: Vec<InlineSpan>| InlineSpan::Link {
        href: href.into(),
        spans,
    };
    // With other styles in it, a link is one still.
    let styled = spans(
        "/styled",
        vec![
            InlineSpan::text("a "),
            InlineSpan::strong("bold"),
            InlineSpan::code(" word"),
        ],
    );
    // Nothing is to be seen of these.
    let (empty, blank) = (spans("/empty", vec![]), link("  "));
    let line = |cells: [InlineSpan; 2]| cells.map(|cell| vec![cell]).to_vec();
    let mut table = TableBlock::new(["", ""]);
    table.header = line([link("header"), InlineSpan::text("plain")]);
    table.rows = vec![
        line([link("cell 1"), link("cell 2")]),
        line([InlineSpan::text("plain"), link("cell 3")]),
    ];
    let nested = ListBlock::bulleted(["plain"]).item([link_line("nested")]);
    let list = ListBlock::numbered(["plain"]).item([link_line("item"), nested.into()]);
    let doc = Document::new()
        .block(DocBlock::Heading {
            level: 1,
            spans: vec![InlineSpan::text("In a "), link("heading")],
        })
        .block(DocBlock::text("No link."))
        .block(DocBlock::paragraph([
            InlineSpan::text("See "),
            styled,
            empty,
            blank,
            // Two links to one place are two, also with nothing between them.
            InlineSpan::link("/same", "one"),
            InlineSpan::link("/same", "two"),
        ]))
        .block(DocBlock::Image(
            ImageBlock::new("/i.png", "a picture").caption("its caption"),
        ))
        .block(list.into())
        .block(DocBlock::quote([link_line("quoted")]))
        .block(table.into());
    let mut f = flow(doc, 800, 3000);
    let mut order = [
        "heading",
        "a bold word",
        "one",
        "two",
        "item",
        "nested",
        "quoted",
        "header",
        "cell 1",
        "cell 2",
        "cell 3",
    ];
    // Past the last, and before the first, it is at none, and the next key begins again.
    for _ in 0..2 {
        assert_eq!(all_links(&mut f, true), order);
    }
    assert!(f.step_link(true) && f.step_link(true));
    assert_eq!(at_link(&f), Some("a bold word"));
    assert_eq!(f.keyboard_link_target(), Some("/styled"));
    assert!(f.step_link(false));
    assert_eq!(at_link(&f), Some("heading"));
    assert!(!f.step_link(false));
    order.reverse();
    assert_eq!(all_links(&mut f, false), order);
    // Nowhere to go.
    for doc in [
        Document::new(),
        Document::new().block(DocBlock::text("plain")),
    ] {
        let mut f = flow(doc, 800, 600);
        assert!(!f.step_link(true) && !f.step_link(false));
        assert_eq!(f.keyboard_link_target(), None);
    }
}

#[test]
fn the_keyboard_begins_with_the_links_in_view() {
    // Each block is a line of 24 px and 14 below it.
    let step = 38;
    let line = |i: usize| match i {
        20 | 21 | 25 | 60 => link_line(&format!("link {i}")),
        _ => DocBlock::text(format!("line {i}")),
    };
    let mut f = flow(Document::new().blocks((0..100).map(line)), 600, 400);
    // What a view that begins `y` pixels down begins with, on and back.
    let mut begins = |y: i64| {
        [true, false].map(|forward| {
            f.leave_link();
            f.scroll_to(Lu::whole_px(y));
            f.step_link(forward)
                .then(|| at_link(&f).unwrap().to_owned())
        })
    };
    let links =
        |on: Option<usize>, back: Option<usize>| [on, back].map(|n| n.map(|n| format!("link {n}")));
    // In view are 20 to 25; 21 to 25, the first of them in part, and as little of it as there is; and
    // then no more of it.
    assert_eq!(begins(20 * step - 100), links(Some(20), Some(25)));
    assert_eq!(begins(21 * step + 23), links(Some(21), Some(25)));
    assert_eq!(begins(21 * step + 24), links(Some(25), Some(25)));
    // And 25 the last, while some of it is.
    assert_eq!(begins(25 * step - 399), links(Some(20), Some(25)));
    assert_eq!(begins(25 * step - 400), links(Some(20), Some(21)));
    // None is in view: the nearest that way.
    assert_eq!(begins(40 * step), links(Some(60), Some(25)));
    assert_eq!(begins(0), links(Some(20), None));
    assert_eq!(begins(80 * step), links(None, Some(60)));
}

#[test]
fn the_keyboard_comes_back_to_its_link_while_that_is_in_view() {
    let step = 38;
    let line = |i: usize| match i {
        2 | 4 | 50 | 52 => link_line(&format!("link {i}")),
        _ => DocBlock::text(format!("line {i}")),
    };
    let mut f = flow(Document::new().blocks((0..100).map(line)), 600, 400);
    // It was at the second of the links, and something else had it while the reader went on to where the
    // view begins `y` pixels down: where it is when it comes from before the view, and from after it.
    let mut comes = |y: i64| {
        [true, false].map(|forward| {
            f.scroll_to(Lu::ZERO);
            f.leave_link();
            assert!(f.step_link(true) && f.step_link(true));
            // No frame was drawn since.
            f.scroll_to(Lu::whole_px(y));
            let is_at = f.come_to_link(forward);
            assert_eq!(is_at, f.keyboard_link().is_some());
            (
                at_link(&f).unwrap_or_default().to_owned(),
                f.scroll_offset(),
            )
        })
    };
    let at = |link: usize, y: i64| (format!("link {link}"), Lu::whole_px(y));
    // In view, and then only the end of it, which brings all of it into view.
    assert_eq!(comes(20), [at(4, 20), at(4, 20)]);
    let whole = 4 * step - 12;
    assert_eq!(comes(4 * step + 23), [at(4, whole), at(4, whole)]);
    // Out of view it is as if it had been at none: the first in view, or the last.
    let there = 45 * step;
    assert_eq!(comes(there), [at(50, there), at(52, there)]);
    // The nearest that way, where there is one.
    assert_eq!(comes(4 * step + 24)[1], at(4, whole));
    assert_eq!(
        comes(80 * step)[0],
        (String::new(), Lu::whole_px(80 * step))
    );
    // One that comes back without going through goes on to none, and scrolls nothing.
    for (y, is_at) in [(20, "link 4"), (4 * step + 23, "link 4"), (there, "")] {
        f.scroll_to(Lu::ZERO);
        f.leave_link();
        assert!(f.step_link(true) && f.step_link(true));
        f.scroll_to(Lu::whole_px(y));
        f.come_back();
        assert_eq!(at_link(&f).unwrap_or_default(), is_at);
        assert_eq!(f.scroll_offset(), Lu::whole_px(y));
    }
    // By what is in view now, not by what was when the last frame was drawn.
    for (forward, link) in [(true, "link 52"), (false, "link 50")] {
        f.leave_link();
        f.scroll_to(Lu::whole_px(there));
        assert!(f.step_link(!forward));
        assert_eq!(at_link(&f), Some(link));
        f.scroll_to(Lu::ZERO);
        f.prepare();
        f.scroll_to(Lu::whole_px(there));
        assert!(f.come_to_link(forward));
        assert_eq!(at_link(&f), Some(link));
    }
}

#[test]
fn a_link_gone_to_is_in_view_however_small_the_view_is() {
    let link = |text: &str| InlineSpan::link(format!("/{text}"), text);
    let long = "a link that goes on over many lines ".repeat(8);
    let mut table = TableBlock::new(["one", "two"]);
    table.rows = vec![vec![vec![link("cell 1")], vec![link("cell 2")]]; 3];
    let line = |n: usize| match n {
        0 | 40 => DocBlock::paragraph([link("a"), InlineSpan::text(" and "), link("b")]),
        3 | 20 => DocBlock::paragraph([InlineSpan::text("At "), link(long.trim())]),
        5 => ListBlock::bulleted(["plain"])
            .item([link_line("item")])
            .into(),
        12 => table.clone().into(),
        _ => DocBlock::text(format!("line {n}")),
    };
    let doc = Document::new().blocks((0..=40).map(line));
    for (width, height) in [
        (600, 400),
        (600, 30),
        (60, 30),
        (200, 5),
        (200, 1),
        (200, 0),
    ] {
        let mut f = flow(doc.clone(), width, height);
        for forward in [true, false] {
            f.scroll_to(if forward { Lu::ZERO } else { Lu::MAX / 2 });
            f.leave_link();
            let mut gone_to = 0;
            while f.step_link(forward) {
                let link = f.keyboard_link().cloned();
                // So a key that went to it and one that came to it leave it there.
                let place = f.anchor();
                assert!(f.come_to_link(forward), "{width}x{height}: {link:?}");
                assert_eq!((f.keyboard_link(), f.anchor()), (link.as_ref(), place));
                gone_to += 1;
            }
            assert_eq!(gone_to, 13, "{width}x{height}");
        }
    }
}

#[test]
fn a_link_is_in_view_by_its_own_lines_not_by_its_block() {
    // One paragraph many views long, with a link at its start, one in the middle, over the end of a
    // line, and one at its end.
    let filler = "words that fill the lines ".repeat(400);
    let doc = Document::new()
        .block(link_line("before"))
        .block(DocBlock::paragraph([
            InlineSpan::link("/first", "the first"),
            InlineSpan::text(format!(" {filler}")),
            InlineSpan::link("/middle", "in the middle of it ".repeat(6).trim_end()),
            InlineSpan::text(format!(" {filler}")),
            InlineSpan::link("/last", "the last"),
        ]))
        .block(link_line("after"));
    let mut f = flow(doc, 600, 200);
    let height = f.content_height();
    let target = |f: &mut HeadlessFlow, y: Lu, forward: bool| {
        f.leave_link();
        f.scroll_to(y);
        assert!(f.step_link(forward));
        f.keyboard_link_target().unwrap().to_owned()
    };
    let quarter = height / 4;
    assert_eq!(target(&mut f, quarter, true), "/middle");
    assert_eq!(target(&mut f, quarter, false), "/first");
    assert_eq!(target(&mut f, quarter * 3, true), "/last");
    assert_eq!(target(&mut f, quarter * 3, false), "/middle");
    // The one that is on several lines is in view while the last of them is.
    let link = f.keyboard_link().cloned().unwrap();
    let ends = [link.range.start, link.range.end].map(|b| DocPos::new(link.block, b));
    let lines = f.range_rects(SelectionRange::new(ends[0], ends[1]));
    assert!(lines.len() > 1, "{lines:?}");
    let last = lines.last().unwrap();
    assert_eq!(target(&mut f, last.bottom() - Lu(1), true), "/middle");
    assert_eq!(target(&mut f, last.bottom(), true), "/last");
    let above = lines[0].y - Lu::whole_px(200);
    assert_eq!(target(&mut f, above + Lu(1), false), "/middle");
    assert_eq!(target(&mut f, above, false), "/first");
}

#[test]
fn a_link_gone_to_comes_into_view_by_the_least_it_takes() {
    let line = |i: usize| match i {
        10 | 12 | 50 => link_line(&format!("link {i}")),
        _ => DocBlock::text(format!("line {i}")),
    };
    let mut f = flow(Document::new().blocks((0..100).map(line)), 600, 400);
    let (top, half) = (|block: i64| Lu::whole_px(38 * block), Lu::whole_px(12));
    // Half a line of room below it. The next one, which is in view already, moves nothing.
    assert!(f.step_link(true));
    let seen = f.scroll_offset() + f.viewport_height();
    assert_eq!(seen, top(10) + Lu::whole_px(24) + half);
    f.scroll_to(top(9));
    assert!(f.step_link(true));
    assert_eq!((at_link(&f), f.scroll_offset()), (Some("link 12"), top(9)));
    assert!(f.step_link(true));
    let seen = f.scroll_offset() + f.viewport_height();
    assert_eq!(seen, top(50) + Lu::whole_px(24) + half);
    // And above it, going back.
    assert!(f.step_link(false));
    assert_eq!(at_link(&f), Some("link 12"));
    assert_eq!(f.scroll_offset(), top(12) - half);
    // One that is there only in part.
    f.leave_link();
    f.scroll_to(top(12) + half);
    assert!(f.step_link(true));
    assert_eq!(at_link(&f), Some("link 12"));
    assert_eq!(f.scroll_offset(), top(12) - half);
    // A view hardly higher than the link shows all of it, and a lower one its first line.
    for (height, offset) in [(26, top(12) - Lu::whole_px(1)), (10, top(12))] {
        f.set_viewport(Lu::whole_px(600), Lu::whole_px(height));
        f.leave_link();
        f.scroll_to(top(11));
        assert!(f.step_link(true));
        assert_eq!((at_link(&f), f.scroll_offset()), (Some("link 12"), offset));
    }
}

#[test]
fn going_to_a_far_link_lays_out_what_is_there_and_no_more() {
    let mut doc = article(25_000);
    let links = |doc: &mut Document, from: usize| {
        for block in &mut doc.blocks[from..] {
            *block = DocBlock::text("No link. ".repeat(9));
        }
    };
    links(&mut doc, 1);
    let far = doc.blocks.len() - 40;
    doc.blocks[far] = link_line("far");
    let mut f = flow(doc, 800, 600);
    let before = f.stats().blocks_laid_out;
    assert!(f.step_link(true));
    assert_eq!(at_link(&f), Some("far"));
    assert!(f.visible_blocks().contains(&far));
    let laid_out = f.stats().blocks_laid_out - before;
    assert!(laid_out < 20, "{laid_out} blocks laid out");
    // It is shown where it is said to be, though most heights above it are still estimates.
    f.prepare();
    let of_far = SelectionRange::new(DocPos::new(far, 0), DocPos::new(far, 3));
    let bottom = f.range_rects(of_far)[0].bottom() - f.scroll_offset();
    assert_eq!(bottom, Lu::whole_px(600 - 12));
}

#[test]
fn a_ring_is_around_each_line_of_the_link_behind_all_text() {
    let theme = Theme::default();
    let c = &theme.colors;
    let link = InlineSpan::Link {
        href: "/orders".into(),
        spans: vec![
            InlineSpan::text("every order that is "),
            InlineSpan::strong("still"),
            InlineSpan::code(" open"),
        ],
    };
    // Not on the first line of the document, above which there is no room.
    let before = InlineSpan::text("Look\nThis is ");
    let doc = Document::new().block(DocBlock::paragraph([before, link]));
    // Wide enough for about half of it.
    let mut f = flow(doc, 260, 600);
    f.mark_find("order", FindOptions::default());
    f.select_all();
    assert!(f.step_link(true));
    let painted = |f: &HeadlessFlow, focus: bool| {
        let (mut quads, mut layers) = (Recorder::default(), Layers::default());
        f.paint(&mut quads, focus);
        f.paint(&mut layers, focus);
        (quads.quads, layers.behind())
    };
    let (quads, behind) = painted(&f, true);
    let of = |color: Color| -> Vec<Rect> {
        let mut of_it = quads.clone();
        of_it.retain(|(_, c)| *c == color);
        of_it.into_iter().map(|(r, _)| r).collect()
    };
    let (rings, grounds) = (of(c.link_ring), of(c.link_ground));
    let lines = f.range_rects(SelectionRange::new(DocPos::new(0, 13), DocPos::new(0, 43)));
    assert_eq!(lines.len(), 2, "{lines:?}");
    let shown: Vec<Rect> = (lines.iter().map(|r| r.offset(f.column_x(), Lu::ZERO))).collect();
    assert_eq!(grounds, shown);
    let two = Lu::whole_px(2);
    let around = |r: &Rect| Rect::new(r.x - two, r.y - two, r.w + two * 2, r.h + two * 2);
    assert_eq!(rings, shown.iter().map(around).collect::<Vec<_>>());
    // The two lines touch, and the ring of one is not over the ground of the other.
    assert_eq!(shown[0].bottom(), shown[1].y);
    let selected = of(c.selection).len();
    let mut expected = vec![c.code_background; of(c.code_background).len()];
    expected.extend([c.link_ring, c.link_ring, c.link_ground, c.link_ground]);
    expected.push(c.find_match);
    expected.extend(vec![c.selection; selected]);
    assert!(expected[0] == c.code_background && selected == 3);
    assert_eq!(behind[..expected.len()], expected);
    assert!(behind[expected.len()..].iter().all(|q| *q == c.link));
    // Not while something else has the keyboard's focus.
    let (_, behind) = painted(&f, false);
    expected.retain(|q| ![c.link_ring, c.link_ground].contains(q));
    assert_eq!(behind[..expected.len()], expected);
    assert_eq!(at_link(&f), Some("every order that is still open"));
}

/// The rings and the grounds that `f` paints.
fn ring_painted(f: &HeadlessFlow) -> [Vec<Rect>; 2] {
    let mut r = Recorder::default();
    f.paint(&mut r, true);
    let colors = Theme::default().colors;
    [colors.link_ring, colors.link_ground].map(|color| {
        let of_it = r.quads.iter().filter(|(_, c)| *c == color);
        of_it.map(|(r, _)| *r).collect()
    })
}

#[test]
fn the_ring_of_a_link_on_the_first_line_is_whole() {
    let doc = Document::new().blocks([link_line("Up"), link_line("On")]);
    let mut f = flow(doc, 600, 400);
    assert!(f.step_link(true));
    let letters = SelectionRange::new(DocPos::new(0, 0), DocPos::new(0, 2));
    let line = f.range_rects(letters)[0].offset(f.column_x(), Lu::ZERO);
    assert_eq!(line.y, Lu::ZERO);
    // Above the line there is nothing to scroll to: there the ring is on the line, and else around it.
    let two = Lu::whole_px(2);
    let [rings, grounds] = ring_painted(&f);
    assert_eq!(
        rings,
        [Rect::new(
            line.x - two,
            Lu::ZERO,
            line.w + two * 2,
            line.h + two
        )]
    );
    assert_eq!(grounds, [Rect::new(line.x, two, line.w, line.h - two)]);
    assert!(f.step_link(true));
    let [rings, grounds] = ring_painted(&f);
    assert_eq!(rings, [grounds[0].grown(two)]);
    assert_eq!(grounds[0].h, line.h);
}

#[test]
fn a_ring_is_where_the_text_is_not_cut() {
    // More columns than there is room for, however narrow each is.
    let link = |n: usize| vec![InlineSpan::link(format!("/{n}"), "linked")];
    let mut table = TableBlock::new([""; 40]);
    table.header = (0..40).map(link).collect();
    let mut f = flow(Document::new().block(table.into()), 550, 400);
    let right = f.column_x() + f.column_width();
    let mut shown = 0;
    for _ in 0..40 {
        assert!(f.step_link(true));
        let [rings, grounds] = ring_painted(&f);
        assert_eq!(rings.len(), grounds.len());
        for (ring, ground) in rings.iter().zip(&grounds) {
            assert!(ground.w > Lu::ZERO && ground.right() <= right, "{ground:?}");
            assert_eq!(ring.right(), ground.right() + Lu::whole_px(2));
        }
        shown += usize::from(!rings.is_empty());
    }
    assert!(
        (8..30).contains(&shown),
        "{shown} of 40 links are to be seen"
    );
}

#[test]
fn a_link_is_where_its_letters_are() {
    // The space the link begins with is the end of the first line, and the one it ends with is before
    // the word after it.
    let spans = |before: &str| {
        let before = InlineSpan::text(before);
        let link = InlineSpan::link("/there", "\u{20}over there\u{20}");
        Document::new().block(DocBlock::paragraph([
            before,
            link,
            InlineSpan::text("it is"),
        ]))
    };
    let before = "to be found";
    let whole = flow(Document::new().block(DocBlock::text(before)), 600, 400).layout(0);
    let width = whole.paras[0].shaped.max_width.ceil_px() + Lu::whole_px(2 * 24 + 4);
    let mut f = flow(spans(before), width.floor_px(), 400);
    assert!(f.step_link(true));
    assert_eq!(at_link(&f), Some("over there"));
    let link = f.keyboard_link().cloned().unwrap();
    assert_eq!(link.range, 12..22);
    let [_, grounds] = ring_painted(&f);
    assert_eq!(grounds.len(), 1, "{grounds:?}");
    assert!(grounds[0].y > Lu::ZERO);
    // It is one place still, both ways.
    assert_eq!(all_links(&mut f, true), Vec::<String>::new());
    assert_eq!(all_links(&mut f, false), ["over there"]);
}

#[test]
fn a_link_ends_with_its_last_line() {
    // It fills the first line to its end: the next one begins right after its last letter.
    let link = InlineSpan::link("/there", "well-");
    let doc = Document::new()
        .block(DocBlock::paragraph([link, InlineSpan::text("known")]))
        .blocks((0..20).map(|n| DocBlock::text(format!("line {n}"))));
    let mut f = flow(doc, 48 + 60, 100);
    let layout = f.layout(0);
    let lines = &layout.paras[0].lines.lines;
    let bytes: Vec<_> = lines.iter().map(|l| l.bytes.clone()).collect();
    assert_eq!(bytes, [0..5, 5..10]);
    assert_eq!(f.links_in_view().len(), 1);
    f.scroll_to(lines[1].top - Lu(1));
    assert_eq!(f.links_in_view().len(), 1);
    f.scroll_to(lines[1].top);
    assert_eq!(f.links_in_view(), []);
}

#[test]
fn the_keyboard_stays_at_its_link_while_the_document_changes() {
    let line = |i: usize| link_line(&format!("link {i}"));
    let doc = Document::new().blocks((0..10).map(line));
    let mut f = flow(doc.clone(), 600, 400);
    for _ in 0..5 {
        assert!(f.step_link(true));
    }
    assert_eq!(at_link(&f), Some("link 4"));
    // Blocks come after it, and before it, and one goes: it is the same link where its block is now.
    f.append(vec![line(10), line(11)]);
    assert_eq!(
        (f.keyboard_link().unwrap().block, at_link(&f)),
        (4, Some("link 4"))
    );
    let mut longer = f.document().clone();
    longer.blocks.splice(1..2, [line(20), line(21), line(22)]);
    f.set_document(longer.clone());
    assert_eq!(
        (f.keyboard_link().unwrap().block, at_link(&f)),
        (6, Some("link 4"))
    );
    assert!(f.step_link(true));
    assert_eq!(at_link(&f), Some("link 5"));
    // Its block becomes another: it is at none, though the link is there still.
    longer.blocks[7] = DocBlock::paragraph([
        InlineSpan::link("/link 5", "link 5"),
        InlineSpan::text(" and more"),
    ]);
    f.set_document(longer);
    assert_eq!(f.keyboard_link(), None);
    // And another document has another first link.
    assert!(f.step_link(true));
    f.set_document(Document::new().blocks((30..40).map(line)));
    assert_eq!(f.keyboard_link(), None);
    assert!(f.step_link(true));
    assert_eq!(at_link(&f), Some("link 30"));
}

#[test]
fn the_link_and_the_selection_leave_each_other_alone() {
    let mut f = flow(
        Document::new().blocks([link_line("one"), link_line("two")]),
        600,
        400,
    );
    f.begin_selection(DocPos::new(0, 0), Granularity::Word);
    let selected = f.selection().clone();
    assert!(f.step_link(true) && f.step_link(true));
    assert_eq!(f.selection(), &selected);
    f.select_all();
    f.clear_selection();
    f.mark_find("one", FindOptions::default());
    assert_eq!(at_link(&f), Some("two"));
    assert!(f.leave_link());
    assert_eq!(f.keyboard_link(), None);
    assert!(!f.leave_link());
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

// --- Another size ------------------------------------------------------------------------------

/// The sizes text can have, in percent.
const SIZES: [i64; 10] = [50, 67, 80, 90, 100, 110, 125, 150, 175, 200];

/// The sizes from 100 % up to the largest, down to the smallest and back to 100 %.
fn up_and_down() -> impl Iterator<Item = i64> {
    let (up, down) = (SIZES[5..].iter(), SIZES[..9].iter().rev());
    up.chain(down).chain(&SIZES[1..5]).copied()
}

/// The default theme at `percent`.
fn at_size(percent: i64) -> Theme {
    Theme::default().scaled(percent, 100)
}

/// How far below the top of the view the line begins that has the letter at `at`.
fn line_y(f: &mut HeadlessFlow, at: DocPos) -> Lu {
    let text = &f.index().blocks[at.block].text[at.offset as usize..];
    let letter = text.chars().next().map_or(0, char::len_utf8) as u32;
    // Where a line was wrapped, the place between its last letter and the next is on it.
    let line = f.line_rect(DocPos::new(at.block, at.offset + letter));
    line.expect("a line").y - f.scroll_offset()
}

/// The first letter of the first line in view, all of it, and how far below the top of the view that
/// line begins, by where each letter is that is not one of an image's description.
fn top_line(f: &mut HeadlessFlow) -> (DocPos, Lu) {
    let mut first: Option<(DocPos, Lu)> = None;
    for block in f.visible_blocks() {
        let text = f.index().blocks[block].clone();
        for (at, c) in text.text.char_indices() {
            let at = DocPos::new(block, at as u32);
            let kind = text.segment_at(at.offset).map(|s| text.segments[s].kind);
            if c == '\n' || matches!(kind, Some(SegmentKind::ImageAlt { .. })) {
                continue;
            }
            let y = line_y(f, at);
            if y >= -Lu::whole_px(1) && first.is_none_or(|(_, top)| y < top) {
                first = Some((at, y));
            }
        }
    }
    first.expect("a line in view")
}

/// All that is painted: the rectangles, and where each glyph is and its size.
#[derive(Default)]
struct Painted {
    quads: Vec<(Rect, Color)>,
    glyphs: Vec<(Lu, Lu, Lu)>,
}

impl Painter for Painted {
    fn quad(&mut self, rect: Rect, color: Color) {
        self.quads.push((rect, color));
    }
    fn glyph(&mut self, x: Lu, baseline: Lu, _: &Glyph, size: Lu, _: Color) {
        self.glyphs.push((x, baseline, size));
    }
    fn image(&mut self, _: Rect, _: &str) {}
}

#[test]
fn a_document_at_twice_the_size_is_the_same_twice_as_large() {
    let struck = InlineSpan::Strikethrough(vec![InlineSpan::text("struck")]);
    let doc = every_kind().block(DocBlock::paragraph([struck]));
    let painted = |scale: i64| {
        let mut f = Flow::new(harfrust_shaper(), Theme::default().scaled(scale, 1));
        f.set_viewport(Lu::whole_px(800) * scale, Lu::whole_px(2000) * scale);
        f.set_document(doc.clone());
        assert!(f.step_link(true));
        f.prepare();
        let mut painted = Painted::default();
        f.paint(&mut painted, true);
        painted
    };
    let (one, two) = (painted(1), painted(2));
    // An advance is a whole number of units at each size, and a column of a table one of pixels: that adds
    // up along a line. Nothing does from line to line.
    let across = |a: Lu, b: Lu| (a.0 * 2 - b.0).abs() < 4 * Lu::PER_PX;
    let down = |a: Lu, b: Lu| (a.0 * 2 - b.0).abs() < 8;
    assert_eq!(one.quads.len(), two.quads.len());
    for ((a, color), (b, other)) in one.quads.iter().zip(&two.quads) {
        assert_eq!(color, other);
        let is_twice = across(a.x, b.x) && across(a.w, b.w) && down(a.y, b.y) && down(a.h, b.h);
        assert!(is_twice, "{a:?} {b:?} {color:x?}");
    }
    assert_eq!(one.glyphs.len(), two.glyphs.len());
    for (a, b) in one.glyphs.iter().zip(&two.glyphs) {
        assert!(across(a.0, b.0) && down(a.1, b.1), "{a:?} {b:?}");
        assert_eq!(a.2 * 2, b.2);
    }
}

#[test]
fn the_line_at_the_top_stays_through_every_size() {
    // Paragraphs of a few lines, and one that is longer than the view and has another width of line at
    // every size.
    let long = article(2_000).blocks.into_iter().filter_map(|b| match b {
        DocBlock::Paragraph(spans) => Some(spans),
        _ => None,
    });
    let long = DocBlock::Paragraph(long.flatten().collect());
    let mut mixed = article(3_000);
    mixed.blocks.insert(20, long);
    for (width, height) in [(800, 600), (380, 500)] {
        for start in [1_500, 2_507, 4_001, 5_290, 9_999] {
            let mut f = flow(mixed.clone(), width, height);
            f.scroll_to(Lu::whole_px(start) + Lu(17));
            f.prepare();
            let (at, y) = top_line(&mut f);
            let began = f.anchor();
            for percent in up_and_down() {
                f.set_theme(at_size(percent));
                assert_eq!(line_y(&mut f, at), y, "{start} at {percent} %");
                // The frame moves nothing either.
                f.prepare();
                assert_eq!(line_y(&mut f, at), y, "{start} at {percent} %");
            }
            assert_eq!(f.anchor(), began, "{start}");
        }
    }
}

#[test]
fn several_sizes_before_a_frame_are_one_change() {
    let mut f = flow(article(3_000), 700, 500);
    f.scroll_to(Lu::whole_px(4_321));
    f.prepare();
    let mut once = flow(article(3_000), 700, 500);
    once.scroll_to(Lu::whole_px(4_321));
    once.prepare();
    for percent in [110, 125, 150, 175, 200, 175, 150] {
        f.set_theme(at_size(percent));
    }
    once.set_theme(at_size(150));
    f.prepare();
    once.prepare();
    assert_eq!(f.anchor(), once.anchor());
    // Who has gone on is somewhere else, and stays there.
    once.scroll_by(Lu::whole_px(333));
    once.prepare();
    let (at, y) = top_line(&mut once);
    once.set_theme(at_size(80));
    once.prepare();
    assert_eq!(line_y(&mut once, at), y);
}

#[test]
fn an_anchor_is_gone_back_to_at_the_size_it_was_read_at() {
    let doc = article(3_000);
    let mut f = flow(doc.clone(), 700, 500);
    f.set_theme(at_size(80));
    f.scroll_to(Lu::whole_px(4_321));
    f.prepare();
    let (at, y) = top_line(&mut f);
    let left = f.anchor();
    // The document again, larger by now, or as large. All before the first frame.
    for percent in [175, 80] {
        let theme = at_size(percent);
        let mut again = Flow::new(harfrust_shaper(), theme.clone());
        again.set_viewport(Lu::whole_px(700), Lu::whole_px(500));
        again.set_document(doc.clone());
        assert!(!again.is_shown_at(left, &at_size(80)));
        again.show_at(left, &at_size(80));
        assert_eq!(*again.theme(), theme);
        again.prepare();
        assert!(again.is_shown_at(left, &at_size(80)));
        assert_eq!(line_y(&mut again, at), y, "{percent}");
        assert_eq!(again.anchor() == left, percent == 80);
        // One that the document does not have any more is at its end.
        let gone = ScrollAnchor {
            block: 100_000,
            offset: Lu::ZERO,
        };
        again.show_at(gone, &at_size(80));
        assert!(!again.is_shown_at(gone, &at_size(80)));
        assert_eq!(again.scroll_offset(), again.virtualizer().max_scroll());
        // And the top is the top at each size.
        again.show_at(ScrollAnchor::default(), &at_size(80));
        assert_eq!(again.scroll_offset(), Lu::ZERO);
    }
}

#[test]
fn a_place_that_is_past_all_there_is_lays_out_no_more_than_a_view() {
    let doc = article(6_000);
    let last = doc.blocks.len() - 1;
    for block in [0, 3, last] {
        for offset in [Lu::whole_px(10_000), Lu(i64::MAX / 4)] {
            let mut f = flow(doc.clone(), 700, 500);
            let before = f.stats().blocks_laid_out;
            let far = ScrollAnchor { block, offset };
            f.show_at(far, &at_size(150));
            let laid_out = f.stats().blocks_laid_out - before;
            assert!(laid_out < 40, "{block} {offset:?}: {laid_out}");
            // It is the end of its block, which the next one begins after.
            let begins = |b: usize| f.virtualizer().block_top(b) - f.scroll_offset();
            match block == last {
                true => assert_eq!(f.scroll_offset(), f.virtualizer().max_scroll()),
                false => assert!(begins(block + 1).0.abs() < Lu::whole_px(30).0),
            }
        }
    }
}

#[test]
fn a_view_with_too_little_below_a_place_is_as_near_to_its_line_as_it_can_be() {
    let doc = article(3_000);
    let mut f = flow(doc.clone(), 700, 1_500);
    f.scroll_to(Lu::whole_px(4_321));
    f.prepare();
    let (at, y) = top_line(&mut f);
    let left = f.anchor();
    let (first, rest) = doc.blocks.split_at(left.block + 2);
    for percent in SIZES {
        let mut again = Flow::new(harfrust_shaper(), at_size(percent));
        again.set_viewport(Lu::whole_px(700), Lu::whole_px(1_500));
        again.set_document(Document::new().blocks(first.to_vec()));
        again.show_at(left, &at_size(100));
        // What is there may be enough where it is larger.
        let is_at_end = again.scroll_offset() == again.virtualizer().max_scroll();
        assert_eq!(again.is_shown_at(left, &at_size(100)), !is_at_end);
        assert!(is_at_end || percent > 125, "{percent} %");
        again.append(rest.to_vec());
        again.show_at(left, &at_size(100));
        assert!(again.is_shown_at(left, &at_size(100)));
        assert_eq!(line_y(&mut again, at), y, "{percent} %");
    }
}

#[test]
fn a_view_at_the_top_stays_there_at_another_size() {
    let mut f = flow(article(3_000), 700, 500);
    let laid_out = f.stats().blocks_laid_out;
    for percent in up_and_down() {
        f.set_theme(at_size(percent));
        assert_eq!(f.scroll_offset(), Lu::ZERO);
    }
    // For that nothing has to be laid out before there is a frame.
    assert_eq!(f.stats().blocks_laid_out, laid_out);
    f.prepare();
    assert_eq!(f.scroll_offset(), Lu::ZERO);
    // The theme it has already is no change.
    let before = (f.stats().blocks_laid_out, f.stats().retained_layouts);
    f.set_theme(at_size(100));
    let after = (f.stats().blocks_laid_out, f.stats().retained_layouts);
    assert_eq!(after, before);
    // One that shows nothing yet, or has no room.
    let mut empty = Flow::new(harfrust_shaper(), Theme::default());
    empty.set_theme(at_size(200));
    empty.prepare();
    assert_eq!(empty.scroll_offset(), Lu::ZERO);
}

#[test]
fn another_size_lays_out_what_is_in_view() {
    let mut f = flow(article(6_000), 700, 500);
    for start in (500..20_000).step_by(1_700) {
        f.scroll_to(Lu::whole_px(start));
        for percent in [200, 50, 100] {
            f.prepare();
            f.set_theme(at_size(percent));
            let exact = |b: &usize| f.block_height_state(*b) == Some(BlockHeight::Exact);
            let laid_out: Vec<usize> = (0..f.block_count()).filter(exact).collect();
            let in_view: Vec<usize> = f.visible_blocks().collect();
            assert_eq!(laid_out, in_view, "{start} at {percent} %");
        }
    }
}

#[test]
fn what_the_document_has_no_room_for_is_shown_again_at_the_size_it_was() {
    // Smaller, all of the first fits into the view, and the second ends sooner.
    for (lines, start) in [(30, 300), (300, 10_500), (300, 100_000)] {
        let text = |i| DocBlock::text(format!("Line {i} of so many that have to be said"));
        let mut f = flow(Document::new().blocks((0..lines).map(text)), 600, 700);
        f.scroll_to(Lu::whole_px(start));
        f.prepare();
        let began = f.anchor();
        assert!(f.scroll_offset() > Lu::ZERO);
        for percent in [67, 50] {
            f.set_theme(at_size(percent));
            f.prepare();
            assert_eq!(f.scroll_offset(), f.virtualizer().max_scroll());
        }
        // A wheel that moves nothing is no place to go to, and neither is a view that is lower for a while.
        let at_the_end = f.anchor();
        f.scroll_by(Lu::whole_px(50));
        for height in [600, 700] {
            f.set_viewport(Lu::whole_px(600), Lu::whole_px(height));
            f.prepare();
        }
        f.set_theme(at_size(67));
        f.set_theme(at_size(50));
        assert_eq!(f.anchor(), at_the_end);
        f.set_theme(at_size(100));
        f.prepare();
        assert_eq!(f.anchor(), began, "{lines} lines from {start}");
    }
    // Who asks for the top is there from then on, also where that moves nothing.
    let mut f = flow(every_kind(), 600, 400);
    f.scroll_to(Lu::whole_px(300));
    f.set_viewport(Lu::whole_px(600), Lu::whole_px(700));
    f.set_theme(at_size(50));
    f.prepare();
    assert_eq!(f.scroll_offset(), Lu::ZERO);
    f.scroll_to(Lu::ZERO);
    f.set_theme(at_size(100));
    assert_eq!(f.scroll_offset(), Lu::ZERO);
}

#[test]
fn a_line_without_letters_a_table_and_an_image_keep_their_place() {
    let filler = || (0..40).map(|i| DocBlock::text(format!("before or after {i}")));
    let sized = |doc: DocBlock, y: i64, view: i64| {
        let mut f = flow(Document::new().blocks(filler()).block(doc), 600, view);
        f.append(filler().collect());
        f.set_image_size("/tall.png", Lu::whole_px(300), Lu::whole_px(5_000));
        f.reveal(40, Lu::whole_px(y), Lu::ZERO, ScrollAlign::Top);
        f.prepare();
        assert_eq!((f.anchor().block, f.anchor().offset), (40, Lu::whole_px(y)));
        f
    };
    let from_top = |f: &HeadlessFlow| f.virtualizer().block_top(40) - f.scroll_offset();
    // Code that shows an empty line first: the third of it, after its padding.
    let code: DocBlock = CodeBlock::new("one\ntwo\n\nfour\nfive\nsix").into();
    let theme = Theme::default();
    let line = |theme: &Theme, n: i64| theme.code_padding + theme.line_height(theme.code_size) * n;
    let mut f = sized(code, (line(&theme, 2)).floor_px(), 400);
    let y = from_top(&f) + line(&theme, 2);
    for percent in up_and_down() {
        f.set_theme(at_size(percent));
        assert_eq!(from_top(&f) + line(&at_size(percent), 2), y, "{percent} %");
    }
    // The second row of a table, whose first cell has more lines than the view.
    let words = "so many words ".repeat(200);
    let table = TableBlock::new(["A", "B"]).row([words.as_str(), "few"]);
    let mut f = sized(table.into(), 900, 400);
    let (at, y) = top_line(&mut f);
    assert!(at.block == 40 && at.offset > 100);
    for percent in up_and_down() {
        f.set_theme(at_size(percent));
        assert_eq!(line_y(&mut f, at), y, "{percent} %");
    }
    // An image that is higher than the view: the same part of it, though its description is a text. One is
    // as wide as the column, and so another height at every size.
    for (size, part) in [
        ((300, 5_000), 1_000),
        ((300, 5_000), 2_400),
        ((2_000, 9_000), 700),
    ] {
        let image = DocBlock::Image(ImageBlock::new("/tall.png", "tall"));
        let mut f = sized(image, 0, 400);
        f.set_image_size("/tall.png", Lu::whole_px(size.0), Lu::whole_px(size.1));
        f.reveal(40, Lu::whole_px(part), Lu::ZERO, ScrollAlign::Top);
        f.prepare();
        let began = f.anchor();
        let of = |f: &HeadlessFlow| {
            assert_eq!(f.anchor().block, 40);
            let height = f.virtualizer().tree().height(40) - f.theme().block_spacing;
            f.anchor().offset.0 as f64 / height.0 as f64
        };
        let share = of(&f);
        for percent in up_and_down() {
            f.set_theme(at_size(percent));
            let there = of(&f);
            assert!((there - share).abs() < 0.01, "{share} {there} {percent} %");
        }
        assert_eq!(f.anchor(), began);
    }
    // Below its end is a text the reader reads, and that stays: not the description in the middle of it.
    let image = DocBlock::Image(ImageBlock::new("/wide.png", "wide"));
    let mut f = sized(image, 0, 400);
    f.set_image_size("/wide.png", Lu::whole_px(2_000), Lu::whole_px(1_500));
    f.reveal(40, Lu::whole_px(150), Lu::ZERO, ScrollAlign::Top);
    let (at, y) = top_line(&mut f);
    assert_eq!(at, DocPos::new(41, 0));
    for percent in up_and_down() {
        f.set_theme(at_size(percent));
        assert_eq!(line_y(&mut f, at), y, "{percent} %");
    }
    // A view that is lower than a line shows the same one, cut above and below.
    let mut f = sized(DocBlock::text("so many words ".repeat(200)), 610, 12);
    let cut = f.anchor();
    let shown = |f: &mut HeadlessFlow| f.hit_test(f.column_x(), Lu::whole_px(6)).unwrap().pos;
    let at = shown(&mut f);
    for percent in [110, 125, 150] {
        f.set_theme(at_size(percent));
        let line = line_y(&mut f, at);
        assert!(line <= Lu::ZERO && line > -Lu::whole_px(24), "{line:?}");
    }
    f.set_theme(at_size(100));
    assert_eq!(f.anchor(), cut);
}

#[test]
fn what_the_user_does_stays_at_another_size() {
    let doc = article(3_000);
    let (mut f, rest) = begun(&doc, 40);
    f.find("the", FindOptions::default());
    f.find_next();
    f.find_next();
    f.scroll_to(Lu::whole_px(1_000));
    f.prepare();
    assert!(f.step_link(true));
    let (from, to) = (DocPos::new(3, 4), DocPos::new(35, 5));
    f.begin_selection(from, Granularity::Character);
    f.extend_selection(to);
    let does = |f: &HeadlessFlow| {
        let found = (f.finder().state().clone(), f.current_match().cloned());
        (f.selection().clone(), found, f.keyboard_link().cloned())
    };
    let before = does(&f);
    assert!(f.current_match().is_some() && f.keyboard_link().is_some());
    let (at, y) = top_line(&mut f);
    for percent in up_and_down() {
        f.set_theme(at_size(percent));
        f.prepare();
        assert_eq!(does(&f), before);
        assert_eq!(line_y(&mut f, at), y);
    }
    // They are marked where the text is now.
    f.set_theme(at_size(125));
    f.find_to(before.1.1.as_ref().map(|_| 2));
    f.prepare();
    let current = f.current_match().unwrap().clone();
    let end = DocPos::new(current.block, current.range.end);
    let place = f.range_rects(SelectionRange::new(current.start(), end))[0];
    let mut painted = Painted::default();
    f.paint(&mut painted, false);
    let color = Theme::default().colors.find_current;
    let marked = painted.quads.iter().find(|(_, c)| *c == color).unwrap().0;
    let place = place.offset(f.column_x(), -f.scroll_offset());
    assert_eq!(marked, place);
    // What arrives then is as large as the rest, and moves nothing.
    let anchor = f.anchor();
    f.append(rest);
    f.prepare();
    assert_eq!(f.anchor(), anchor);
    let mut whole = Flow::new(harfrust_shaper(), at_size(125));
    whole.set_viewport(Lu::whole_px(600), Lu::whole_px(400));
    whole.set_document(doc);
    assert_eq!(f.block_count(), whole.block_count());
    for b in 0..whole.block_count() {
        assert_eq!(f.layout(b).height, whole.layout(b).height);
    }
}
