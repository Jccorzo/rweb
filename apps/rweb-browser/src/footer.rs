//! What the footer of a conversation has room for ([`heights`]).
//!
//! It has several rows ([`FooterRow`]), and a square can be a fraction of a small window. Where there is less
//! room than they need the rows that matter less are not there, one after the other. None is drawn in part:
//! half of a line says nothing, and one of two lines on who gets what says less than what goes. Only of how the
//! conversation stands the first line is enough, beside the button for that. The others are there as far as all
//! that is there besides leaves room for them.
//!
//! Who gets what is said before the user asks, however low the square is. Where the row for that has no room it
//! is said in a few words beside the field, which is always there
//! ([`Goes::says_in_short`](crate::tabs::Goes::says_in_short)).
//!
//! What a press on a chip changes is said below the field, in more lines or fewer. So that neither the chip nor
//! the field goes from under the pointer for that, all that is below the field can be held as high as it was.

/// A row of the footer of a conversation, the one that matters most first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FooterRow {
    /// The field of the next question. It is always there.
    Field,
    /// How the conversation stands, with the button for what can be done about that.
    Act,
    /// What goes along with the question.
    Chips,
    /// How the conversation stands, where nothing can be done about it there.
    Stands,
    /// Why the question was not taken.
    Refused,
    /// Who gets what.
    Goes,
    /// What the service has from before.
    Had,
}

impl FooterRow {
    /// Whether it is below the field.
    pub fn is_below_field(self) -> bool {
        matches!(self, Self::Refused | Self::Goes | Self::Had)
    }
}

/// How high the row on how a conversation stands is with one line, and how much higher with each line more, in
/// pixels.
pub const STANDS_PX: f32 = 32.0;
/// See [`STANDS_PX`].
pub const STANDS_LINE_PX: f32 = 16.0;

/// How much a row can lack and have room all the same, in pixels: a frame rounds to those of the screen.
const ROUNDED_PX: f32 = 0.5;

/// How high each of `rows` is, in pixels, where there is `room` for all of them. Each comes with how high it is
/// with all that it says. With `held` those below the field have that much room, and leave the others the rest.
pub fn heights(rows: &[(FooterRow, f32)], room: f32, held: Option<f32>) -> Vec<f32> {
    let Some(held) = held else {
        return fitted(rows, room);
    };
    let of = |is_below: bool| {
        let rows = rows.iter().copied();
        rows.filter(move |(row, _)| row.is_below_field() == is_below)
            .collect::<Vec<_>>()
    };
    let above = fitted(&of(false), room - held);
    let below = fitted(&of(true), held.min(room - above.iter().sum::<f32>()));
    let (mut above, mut below) = (above.into_iter(), below.into_iter());
    let next = rows.iter().map(|(row, _)| match row.is_below_field() {
        true => below.next(),
        false => above.next(),
    });
    next.flatten().collect()
}

/// The same with room that all of `rows` share.
fn fitted(rows: &[(FooterRow, f32)], room: f32) -> Vec<f32> {
    let mut heights = vec![0.0; rows.len()];
    let mut order: Vec<usize> = (0..rows.len()).collect();
    order.sort_by_key(|at| rows[*at].0);
    let mut left = room + ROUNDED_PX;
    let mut cut = None;
    for at in order {
        let (row, all) = rows[at];
        let least = match row {
            FooterRow::Act | FooterRow::Stands => all.min(STANDS_PX),
            _ => all,
        };
        let has_room = least <= left || row == FooterRow::Field;
        if !has_room {
            break;
        }
        heights[at] = least;
        left -= least;
        if least < all {
            cut = Some(at);
        }
    }
    if let Some(at) = cut {
        let lacks = rows[at].1 - heights[at];
        let lines = (left / STANDS_LINE_PX).floor().max(0.0);
        heights[at] += (lines * STANDS_LINE_PX).min(lacks);
    }
    heights
}

#[cfg(test)]
mod tests {
    use super::*;
    use FooterRow::{Act, Chips, Field, Goes, Had, Refused, Stands};

    /// As they are below each other.
    const ROWS: [(FooterRow, f32); 6] = [
        (Act, 64.0),
        (Chips, 30.0),
        (Field, 44.0),
        (Refused, 26.0),
        (Goes, 46.0),
        (Had, 30.0),
    ];

    /// The rows that are there of `rows`, with how high they are.
    fn there(rows: &[(FooterRow, f32)], room: f32) -> Vec<(FooterRow, f32)> {
        let heights = heights(rows, room, None);
        assert_eq!(heights.len(), rows.len());
        let rows = rows.iter().zip(heights);
        let there = rows.filter(|(_, high)| *high > 0.0);
        there.map(|((row, _), high)| (*row, high)).collect()
    }

    #[test]
    fn what_is_held_below_the_field_moves_nothing_above_it() {
        let is_below = |row: FooterRow| row.is_below_field();
        let high = |heights: &[f32], below: bool| {
            let rows = ROWS.iter().zip(heights);
            let of = rows.filter(|((row, _), _)| is_below(*row) == below);
            of.map(|(_, high)| *high).collect::<Vec<_>>()
        };
        for room in 0..=240 {
            // As it was, with one line less below the field.
            let was = ROWS.map(|(row, all)| (row, if row == Refused { 0.0 } else { all }));
            let was = heights(&was, room as f32, None);
            let held: f32 = high(&was, true).iter().sum();
            let now = heights(&ROWS, room as f32, Some(held));
            assert_eq!(high(&now, false), high(&was, false), "{room}");
            assert!(high(&now, true).iter().sum::<f32>() <= held + 0.5, "{room}");
        }
    }

    #[test]
    fn a_lower_footer_leaves_out_one_row_after_the_other() {
        assert_eq!(there(&ROWS, 240.0), ROWS);
        let mut seen: Vec<Vec<FooterRow>> = Vec::new();
        for room in (0..=240).rev() {
            let now = there(&ROWS, room as f32);
            let all: f32 = now.iter().map(|(_, high)| high).sum();
            assert!(all <= (room as f32).max(44.0), "{now:?} in {room}");
            for (row, high) in &now {
                let whole = ROWS.iter().find(|(of, _)| of == row).unwrap().1;
                let is_whole = *high == whole;
                assert!(is_whole || (*row == Act && high % 16.0 == 0.0), "{room}");
            }
            let mut now: Vec<_> = now.into_iter().map(|(row, _)| row).collect();
            now.sort();
            if seen.last() != Some(&now) {
                seen.push(now);
            }
        }
        // What went stays away, and what goes next is what matters least.
        let order = [Field, Act, Chips, Refused, Goes, Had];
        let expected: Vec<_> = (1..=order.len()).rev().map(|n| &order[..n]).collect();
        assert_eq!(seen, expected);
    }

    #[test]
    fn how_a_conversation_stands_is_said_as_far_as_there_is_room_for_whole_lines() {
        let rows = [(Act, 64.0), (Field, 44.0), (Goes, 26.0)];
        for (room, act, goes) in [
            (75.0, 0.0, 0.0),
            (76.0, 32.0, 0.0),
            (91.0, 32.0, 0.0),
            (92.0, 48.0, 0.0),
            // Who gets what is said before all of it is.
            (101.0, 48.0, 0.0),
            (102.0, 32.0, 26.0),
            (117.0, 32.0, 26.0),
            (118.0, 48.0, 26.0),
            (134.0, 64.0, 26.0),
            (500.0, 64.0, 26.0),
        ] {
            assert_eq!(heights(&rows, room, None), [act, 44.0, goes], "in {room}");
        }
        // Without a button it goes before the chips do.
        let rows = |row| [(row, 32.0), (Chips, 30.0), (Field, 44.0)];
        assert_eq!(heights(&rows(Stands), 80.0, None), [0.0, 30.0, 44.0]);
        assert_eq!(heights(&rows(Act), 80.0, None), [32.0, 0.0, 44.0]);
    }

    #[test]
    fn a_footer_has_its_field_whatever_room_there_is() {
        for room in [44.0, 43.0, 0.0, -10.0, f32::NAN] {
            assert_eq!(there(&ROWS, room), [(Field, 44.0)], "{room}");
        }
        assert_eq!(there(&ROWS, f32::INFINITY), ROWS);
        assert!(heights(&[], 10.0, None).is_empty());
        // Rounded to the pixels of the screen it is not less than what it was made for.
        assert_eq!(
            heights(&[(Field, 44.0), (Goes, 25.8)], 69.6, None),
            [44.0, 25.8]
        );
    }
}
