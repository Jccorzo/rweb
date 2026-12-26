//! Where the browser's buttons for a selected text are, over the page it is in.
//!
//! They are above the text that is selected, and below it where there is no room above: never over any of
//! it, and only while the end of it they are at is in view. They are never where the user let the button
//! of the pointer go last. The next press comes there, and is meant for the text: the third one of a
//! triple click comes where the second was let go.
//!
//! And where the mark is that says that a text goes on ([`mark`]).

use rweb_flow::flow::Flow;
use rweb_flow::selection::{DocPos, SelectionRange};
use rweb_flow::shaper::Shaper;
use rweb_flow::units::Rect;

use crate::bsp::TileRect;
use crate::text_size::TextSize;

/// How far from the text they are, and from the edges of the page, in pixels. As far they are from where the
/// button was let go at the least, for no hand is that still: so when that was on the text they are never
/// too near.
const APART_PX: f32 = 8.0;

/// Where the top left corner of the buttons goes, which are `size` large in all, in a page that is drawn at
/// `page`. `selected` are the first line of the selected text and the last one, which can be out of view;
/// `released` is where the button of the pointer was let go. `None` where there is no place for them.
pub fn place(
    size: (f32, f32),
    selected: (TileRect, TileRect),
    page: TileRect,
    released: Option<(f32, f32)>,
) -> Option<(f32, f32)> {
    let (first, last) = selected;
    let (w, h) = size;
    let above = (first, first.y - APART_PX - h);
    let below = (last, last.y + last.h + APART_PX);
    let mut places = [above, below].into_iter().filter_map(|(line, y)| {
        let in_view = line.y < page.y + page.h && line.y + line.h > page.y;
        let has_room = y >= page.y && y + h <= page.y + page.h && w <= page.w;
        // From where the text begins, as far as the page has room there.
        let most = page.x + page.w - w;
        let x = line.x.min(most - APART_PX).max(page.x + APART_PX).min(most);
        let at = TileRect::new(x, y, w, h);
        (in_view && has_room && !released.is_some_and(|point| is_near(at, point))).then_some((x, y))
    });
    places.next()
}

/// How wide and how high the mark is at the end of a text that goes on, in pixels, and how far it is from that,
/// where the text is as large as usual.
const MARK_PX: (f32, f32) = (7.0, 16.0);
const MARK_APART_PX: f32 = 2.0;

/// How wide and how high it is behind a text of `size`: it is as large as that is.
pub fn mark_px(size: TextSize) -> (f32, f32) {
    let (w, h) = MARK_PX;
    (size.length(w), size.length(h))
}

/// The most bytes of a text that are looked at to see where its last line begins. One that is longer than that
/// is not seen as a whole anyway, and a text of many lines would be gone through in each frame.
const MAX_LINE_BYTES: u32 = 4 * 1024;

/// Where the top left corner of that mark goes in the view of `flow`, whose text is of `size`: behind the last
/// letter there. `None` while that is not in view. Nothing is laid out to find it.
pub fn mark<S: Shaper>(flow: &mut Flow<S>, size: TextSize) -> Option<(f32, f32)> {
    let blocks = &flow.index().blocks;
    // A line across the page, for one, has no letters.
    let block = blocks.iter().rposition(|b| !b.text.trim().is_empty())?;
    if !flow.visible_blocks().contains(&block) {
        return None;
    }
    let flat = blocks.get(block)?;
    let end = flat.text.trim_end().len() as u32;
    // A letter can be made of several characters.
    let last = flat.snap(end - 1);
    let before = last.checked_sub(1).map(|before| flat.snap(before));
    let start = end.saturating_sub(MAX_LINE_BYTES);
    let column = (flow.column_x(), -flow.scroll_offset());
    let edge = (column.0 + flow.column_width()).to_px();
    let mut parts = |from, to| {
        let (from, to) = (DocPos::new(block, from), DocPos::new(block, to));
        let parts = flow.range_rects(SelectionRange::new(from, to)).into_iter();
        parts.map(move |at| at.offset(column.0, column.1))
    };
    let at = parts(last, end).next_back()?;
    let before = before.and_then(|before| parts(before, last).next_back());
    // A line has several parts where some of it is read the other way, and one of a table has those of each
    // cell.
    let line = parts(start, end).filter(|part| part.y == at.y);
    let ends = line.fold((at.x, at.right()), |(from, to), part| {
        (from.min(part.x), to.max(part.right()))
    });
    let line = Rect::new(ends.0, at.y, ends.1 - ends.0, at.h);
    Some(mark_at(
        in_px(at),
        before.map(in_px),
        in_px(line),
        edge,
        size,
    ))
}

fn in_px(rect: Rect) -> TileRect {
    let [x, y, w, h] = [rect.x, rect.y, rect.w, rect.h].map(|lu| lu.to_px());
    TileRect::new(x, y, w, h)
}

/// The same for a text whose last line is at `line`: in the middle of that, behind its last letter, which is at
/// `last`. A line that is read to the left has that at its left end, and the mark left of it. When the letter
/// is at no end of the line, a word is last there that is read the other way than the line: the mark goes
/// where the line goes on, and over no letter. `before` is the letter before the last one. No line goes on past
/// `edge`, the right one of its column, as far as it can be seen.
fn mark_at(
    last: TileRect,
    before: Option<TileRect>,
    line: TileRect,
    edge: f32,
    size: TextSize,
) -> (f32, f32) {
    const SAME_PX: f32 = 0.5;
    let (w, h) = mark_px(size);
    let apart = size.length(MARK_APART_PX);
    let end = line.x + line.w;
    let word_is_to_the_left = before.is_some_and(|before| last.x < before.x);
    let is_to_the_left = if last.x + last.w > end - SAME_PX {
        false
    } else if last.x < line.x + SAME_PX {
        true
    } else {
        !word_is_to_the_left
    };
    let x = match is_to_the_left {
        true => line.x - apart - w,
        false => end.min(edge) + apart,
    };
    (x, last.y + (last.h - h) / 2.0)
}

/// Whether `point` is on `rect`, or too near to it to be told from that.
fn is_near(rect: TileRect, point: (f32, f32)) -> bool {
    TileRect::new(
        rect.x - APART_PX,
        rect.y - APART_PX,
        rect.w + 2.0 * APART_PX,
        rect.h + 2.0 * APART_PX,
    )
    .contains(point)
}

#[cfg(test)]
mod tests {
    use rweb::doc::{DocBlock, Document};
    use rweb_flow::shaper::{Direction, FontKey, FontMetrics, ShapedGlyph, TextStyle};
    use rweb_flow::theme::{FontSpec, Theme};
    use rweb_flow::units::Lu;

    use super::*;

    /// A page below a header, right of another square.
    const PAGE: TileRect = TileRect::new(500.0, 100.0, 400.0, 300.0);
    const SIZE: (f32, f32) = (200.0, 26.0);

    fn line(x: f32, y: f32) -> TileRect {
        TileRect::new(x, y, 80.0, 20.0)
    }

    fn at(first: TileRect, last: TileRect) -> Option<(f32, f32)> {
        place(SIZE, (first, last), PAGE, None)
    }

    #[test]
    fn the_buttons_are_above_the_text_and_below_it_where_that_has_no_room() {
        let word = line(600.0, 200.0);
        assert_eq!(at(word, word), Some((600.0, 166.0)));
        assert_eq!(at(word, line(520.0, 260.0)), Some((600.0, 166.0)));
        // The first place above that has the room, and the first line that has not.
        let word = line(600.0, 134.0);
        assert_eq!(at(word, word), Some((600.0, 100.0)));
        let word = line(600.0, 133.0);
        assert_eq!(at(word, word), Some((600.0, 161.0)));
        assert_eq!(at(word, line(520.0, 260.0)), Some((520.0, 288.0)));
        // There is none where neither has: the text is as high as the page.
        assert_eq!(
            at(line(600.0, 110.0), line(520.0, 346.0)),
            Some((520.0, 374.0))
        );
        assert_eq!(at(line(600.0, 110.0), line(520.0, 347.0)), None);
    }

    #[test]
    fn the_buttons_are_inside_the_page() {
        for (x, expected) in [
            (500.0, 508.0),
            (508.0, 508.0),
            (692.0, 692.0),
            (850.0, 692.0),
        ] {
            let word = line(x, 200.0);
            assert_eq!(at(word, word), Some((expected, 166.0)), "{x}");
        }
        // One that is hardly as wide as they are, and one that is less.
        let word = line(500.0, 200.0);
        for (w, expected) in [(204.0, Some((504.0, 166.0))), (200.0, Some((500.0, 166.0)))] {
            let page = TileRect { w, ..PAGE };
            assert_eq!(place(SIZE, (word, word), page, None), expected, "{w}");
        }
        for page in [TileRect { w: 199.0, ..PAGE }, TileRect { h: 60.0, ..PAGE }] {
            let word = line(500.0, 120.0);
            assert_eq!(place(SIZE, (word, word), page, None), None, "{page:?}");
        }
    }

    #[test]
    fn the_buttons_are_at_what_is_in_view_of_the_text() {
        // It was scrolled away, up or down.
        for y in [79.0, 401.0, -500.0, 5000.0] {
            let word = line(600.0, y);
            assert_eq!(at(word, word), None, "{y}");
        }
        // Its beginning was, or its end.
        assert_eq!(
            at(line(600.0, 20.0), line(520.0, 150.0)),
            Some((520.0, 178.0))
        );
        assert_eq!(
            at(line(600.0, 350.0), line(520.0, 420.0)),
            Some((600.0, 316.0))
        );
        assert_eq!(at(line(600.0, 20.0), line(520.0, 420.0)), None);
    }

    #[test]
    fn the_buttons_are_not_where_the_pointer_was_let_go() {
        let word = line(600.0, 200.0);
        let with = |released| place(SIZE, (word, word), PAGE, Some(released));
        let (above, below) = (Some((600.0, 166.0)), Some((600.0, 228.0)));
        // Elsewhere, and on the word itself, as after a double click: at its upper edge and at its lower one.
        for released in [(10.0, 10.0), (640.0, 200.0), (640.0, 219.9)] {
            assert_eq!(with(released), above, "{released:?}");
        }
        // Where they would be, as when the text was selected from its end and past its start, or so near
        // that the next press may be there.
        for released in [
            (700.0, 180.0),
            (640.0, 199.0),
            (595.0, 180.0),
            (805.0, 163.0),
        ] {
            assert_eq!(with(released), below, "{released:?}");
        }
        for released in [(591.0, 180.0), (809.0, 180.0), (700.0, 157.0)] {
            assert_eq!(with(released), above, "{released:?}");
        }
        // And where there is no other place there are none. One that was let go on the text leaves one.
        let word = line(600.0, 100.0);
        assert_eq!(place(SIZE, (word, word), PAGE, Some((700.0, 140.0))), None);
        let at_its_edge = place(SIZE, (word, word), PAGE, Some((640.0, 119.9)));
        assert_eq!(at_its_edge, Some((600.0, 128.0)));
    }

    /// Draws each letter 8 pixels wide, and those that are read to the left from the right. The point of a
    /// letter is drawn with that.
    struct Letters;

    impl Shaper for Letters {
        fn name(&self) -> &'static str {
            "letters"
        }

        fn resolve_font(&mut self, _: &FontSpec) -> FontKey {
            FontKey(0)
        }

        fn metrics(&mut self, _: FontKey, size: Lu) -> FontMetrics {
            FontMetrics {
                ascent: size,
                ..Default::default()
            }
        }

        fn shape_run(
            &mut self,
            text: &str,
            _: TextStyle,
            direction: Direction,
            out: &mut Vec<ShapedGlyph>,
        ) {
            let letters = text.char_indices().filter(|(_, c)| *c != POINT);
            let letters = letters.map(|(at, _)| ShapedGlyph {
                id: 0,
                font: 0,
                cluster: at as u32,
                advance: Lu::whole_px(8),
                x_offset: Lu::ZERO,
                y_offset: Lu::ZERO,
                emoji: false,
            });
            match direction {
                Direction::Ltr => out.extend(letters),
                Direction::Rtl => out.extend(letters.rev()),
            }
        }
    }

    const POINT: char = '\u{5bc}';

    /// `blocks` in a view of which their column has 400 pixels, 24 from the left.
    fn text(blocks: Vec<DocBlock>) -> Flow<Letters> {
        let mut flow = Flow::new(Letters, Theme::default());
        flow.set_document(Document::new().blocks(blocks));
        flow.set_viewport(Lu::whole_px(448), Lu::whole_px(300));
        let column = (flow.column_x().to_px(), flow.column_width().to_px());
        assert_eq!(column, (24.0, 400.0));
        flow.prepare();
        flow
    }

    #[test]
    fn the_mark_is_behind_the_last_letter_of_a_text() {
        // Behind so many letters from the left, and before so many from the right.
        let behind = |letters: u8| 24.0 + 8.0 * f32::from(letters) + 2.0;
        let before = |letters: u8| 424.0 - 8.0 * f32::from(letters) - 2.0 - 7.0;
        let pointed = format!("It is שלום{POINT}");
        for (says, x) in [
            ("At noon.", behind(8)),
            ("At noon  ", behind(7)),
            ("A", behind(1)),
            // What is read to the left.
            ("שלום עולם", before(9)),
            // With a word at the end that is read the other way, whose last letter can have a point.
            ("It is שלום", behind(10)),
            (&*pointed, behind(10)),
            ("זה noon", before(7)),
        ] {
            let mut flow = text(vec![DocBlock::text("Before"), DocBlock::text(says)]);
            let top = flow.virtualizer().block_top(1).to_px();
            // In the middle of a line that is 24 pixels high.
            assert_eq!(
                mark(&mut flow, TextSize::NORMAL),
                Some((x, top + 4.0)),
                "{says}"
            );
        }
        // On the last line of several.
        let lines = "noon ".repeat(12);
        for (more, x) in [("", behind(9)), ("שלום", behind(14))] {
            let mut flow = text(vec![DocBlock::text(format!("{lines}{more}"))]);
            assert_eq!(mark(&mut flow, TextSize::NORMAL), Some((x, 28.0)), "{more}");
        }
        // A line across the page is no end of a text, and without a letter there is none.
        let mut flow = text(vec![DocBlock::text("At noon."), DocBlock::Rule]);
        assert_eq!(mark(&mut flow, TextSize::NORMAL), Some((behind(8), 4.0)));
        assert_eq!(
            mark(&mut text(vec![DocBlock::Rule]), TextSize::NORMAL),
            None
        );
        assert_eq!(mark(&mut text(Vec::new()), TextSize::NORMAL), None);
    }

    #[test]
    fn nothing_is_laid_out_to_find_the_end_of_a_text() {
        let mut flow = text(vec![DocBlock::text("noon"); 200]);
        let laid_out = flow.stats().blocks_laid_out;
        assert_eq!(mark(&mut flow, TextSize::NORMAL), None);
        assert_eq!(flow.stats().blocks_laid_out, laid_out);
        flow.scroll_to(flow.content_height());
        flow.prepare();
        let (_, y) = mark(&mut flow, TextSize::NORMAL).expect("it is in view");
        assert!((0.0..300.0).contains(&y), "{y}");
    }

    #[test]
    fn the_mark_is_where_its_line_goes_on() {
        let letter = |x| TileRect::new(x, 200.0, 8.0, 20.0);
        let line = |from: f32, to: f32| TileRect::new(from, 200.0, to - from, 20.0);
        let at = |last, before, line| {
            mark_at(
                letter(last),
                Some(letter(before)),
                line,
                900.0,
                TextSize::NORMAL,
            )
        };
        let (behind, before) = ((610.0, 202.0), (571.0, 202.0));
        let to_608 = line(580.0, 608.0);
        assert_eq!(at(600.0, 592.0, to_608), behind);
        // Read to the left.
        assert_eq!(at(580.0, 588.0, to_608), before);
        // With a word at its end that is read the other way: it goes on behind that word, or before it.
        assert_eq!(at(590.0, 598.0, to_608), behind);
        assert_eq!(at(590.0, 582.0, to_608), before);
        // One letter is all there is of it.
        let one = mark_at(
            letter(600.0),
            None,
            line(600.0, 608.0),
            900.0,
            TextSize::NORMAL,
        );
        assert_eq!(one, behind);
        // The part of one that is longer than its column is wide is not seen past that.
        for last in [2000.0, 892.0] {
            let long = mark_at(
                letter(last),
                None,
                line(580.0, last + 8.0),
                900.0,
                TextSize::NORMAL,
            );
            assert_eq!(long.0, 902.0);
        }
        // As the letters are high.
        let low = TileRect::new(0.0, 0.0, 8.0, 12.0);
        assert_eq!(mark_at(low, None, low, 900.0, TextSize::NORMAL).1, -2.0);
        // Behind a text that is twice as large all of it is.
        let twice = |rect: TileRect| {
            let TileRect { x, y, w, h } = rect;
            TileRect::new(2.0 * x, 2.0 * y, 2.0 * w, 2.0 * h)
        };
        let size = TextSize::of_percent(200).expect("a step");
        for (last, before, at) in [(600.0, 592.0, behind), (580.0, 588.0, before)] {
            let (last, before) = (twice(letter(last)), twice(letter(before)));
            let large = mark_at(last, Some(before), twice(to_608), 1800.0, size);
            assert_eq!(large, (2.0 * at.0, 2.0 * at.1));
        }
    }
}
