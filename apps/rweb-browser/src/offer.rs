//! Where the browser's buttons for a selected text are, over the page it is in.
//!
//! They are above the text that is selected, and below it where there is no room above: never over any of
//! it, and only while the end of it they are at is in view. They are never where the user let the button
//! of the pointer go last. The next press comes there, and is meant for the text: the third one of a
//! triple click comes where the second was let go.
//!
//! And where the mark is that says that a text goes on ([`mark_at`]).

use crate::bsp::TileRect;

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

/// How wide and how high the mark is at the end of a text that goes on, in pixels, and how far it is from that.
pub const MARK_PX: (f32, f32) = (7.0, 16.0);
const MARK_APART_PX: f32 = 2.0;

/// Where the top left corner of that mark goes: in the middle of the last line, which is at `line`, behind its
/// last letter, which is at `last`. A line that is read to the left has that at its left end, and the mark
/// left of it. When the letter is at no end of the line, a word is last there that is read the other way than
/// the line: the mark goes where the line goes on, and over no letter. `before` is the letter before the last
/// one. No line goes on past `edge`, the right one of its column, as far as it can be seen.
pub fn mark_at(last: TileRect, before: Option<TileRect>, line: TileRect, edge: f32) -> (f32, f32) {
    const SAME_PX: f32 = 0.5;
    let (w, h) = MARK_PX;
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
        true => line.x - MARK_APART_PX - w,
        false => end.min(edge) + MARK_APART_PX,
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

    #[test]
    fn the_mark_is_where_its_line_goes_on() {
        let letter = |x| TileRect::new(x, 200.0, 8.0, 20.0);
        let line = |from: f32, to: f32| TileRect::new(from, 200.0, to - from, 20.0);
        let at = |last, before, line| mark_at(letter(last), Some(letter(before)), line, 900.0);
        let (behind, before) = ((610.0, 202.0), (571.0, 202.0));
        let to_608 = line(580.0, 608.0);
        assert_eq!(at(600.0, 592.0, to_608), behind);
        // Read to the left.
        assert_eq!(at(580.0, 588.0, to_608), before);
        // With a word at its end that is read the other way: it goes on behind that word, or before it.
        assert_eq!(at(590.0, 598.0, to_608), behind);
        assert_eq!(at(590.0, 582.0, to_608), before);
        // One letter is all there is of it.
        let one = mark_at(letter(600.0), None, line(600.0, 608.0), 900.0);
        assert_eq!(one, behind);
        // The part of one that is longer than its column is wide is not seen past that.
        for last in [2000.0, 892.0] {
            let long = mark_at(letter(last), None, line(580.0, last + 8.0), 900.0);
            assert_eq!(long.0, 902.0);
        }
        // As the letters are high.
        let low = TileRect::new(0.0, 0.0, 8.0, 12.0);
        assert_eq!(mark_at(low, None, low, 900.0).1, -2.0);
    }
}
