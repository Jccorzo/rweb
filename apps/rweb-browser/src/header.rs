//! What the header of a square has room for ([`HeaderRoom`]).
//!
//! A square can be a fraction of a small window, and has its header all the same: it says whose page
//! it is, and what is asked for that page can be answered. So the badge of the engine, the host and the
//! lock are in every header, the host as far as it goes. What else there is ([`HeaderPart`]) is there
//! while there is room for it, and goes one after the other where there is less: what has a key of its
//! own first, then the buttons that take the square off the stage or give it all of it, for a small
//! square is the one they are wanted in, and what says where the page is from last.

/// A part of a square's header that is left out where there is no room for it, in the order they go:
/// a header that has one of them has all that come after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HeaderPart {
    /// The buttons for find in page and for devtools.
    Tools,
    /// Room of some width with nothing on it, to take hold of the square there. What is left of any
    /// header is that too.
    Handle,
    /// Back, forward and reload.
    History,
    /// The button that puts the square in the bar.
    Dock,
    /// The button that gives the square the stage alone, or brings the tabs in the bar beside it.
    Solo,
    /// The path of the address, or what went wrong with it in its place.
    Path,
    /// Whether the connection is protected.
    Security,
    /// The button that stops a load, while there is one.
    Stop,
}

impl HeaderPart {
    /// All of them, the first to go first.
    pub const ALL: [Self; 8] = [
        Self::Tools,
        Self::Handle,
        Self::History,
        Self::Dock,
        Self::Solo,
        Self::Path,
        Self::Security,
        Self::Stop,
    ];

    /// How wide it is in pixels, with the gap before it. That of a path is what makes one worth
    /// showing, and with the buttons of the history goes a host of the usual length.
    fn px(self) -> f32 {
        match self {
            Self::Tools => 110.0,
            Self::Dock | Self::Solo | Self::Stop => BUTTON_PX,
            Self::Handle => HANDLE_PX,
            Self::Path => 54.0,
            Self::History => 3.0 * BUTTON_PX + 36.0,
            Self::Security => 56.0,
        }
    }
}

/// How wide a button of a header is, with the gap before it, in pixels.
const BUTTON_PX: f32 = 28.0;

/// How much of a header is left with nothing on it at least, where there is room for that, in pixels.
pub const HANDLE_PX: f32 = 40.0;

/// How wide what is in every header is, with a host of a few letters, in pixels.
const ALWAYS_PX: f32 = 122.0;

/// What a header of some width has room for. Worked out from the width alone, so a header has the
/// same parts whatever it shows, and none comes or goes with what a page does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeaderRoom {
    /// How many of [`HeaderPart::ALL`] it leaves out.
    left_out: usize,
}

impl HeaderRoom {
    /// That of a header `width` pixels wide.
    pub fn of(width: f32) -> Self {
        let mut room = width - ALWAYS_PX;
        let fits = HeaderPart::ALL.iter().rev().take_while(|part| {
            room -= part.px();
            room >= 0.0
        });
        Self {
            left_out: HeaderPart::ALL.len() - fits.count(),
        }
    }

    /// Whether it has room for `part`.
    pub fn has(self, part: HeaderPart) -> bool {
        HeaderPart::ALL[self.left_out..].contains(&part)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bsp::{MIN_SPLIT_RATIO, STAGE_GAP_PX, STAGE_PAD_PX, TILE_BORDER_PX};

    fn left_out(width: f32) -> Vec<HeaderPart> {
        let room = HeaderRoom::of(width);
        let parts = HeaderPart::ALL.into_iter();
        parts.filter(|part| !room.has(*part)).collect()
    }

    #[test]
    fn a_narrower_header_leaves_out_one_part_after_the_other() {
        assert_eq!(left_out(1000.0), []);
        let mut last = Vec::new();
        let mut seen = vec![last.clone()];
        for width in (0..1000).rev() {
            let now = left_out(width as f32);
            // What went stays away, and what goes next is what comes next in the order.
            assert_eq!(now, HeaderPart::ALL[..now.len()], "at {width}");
            assert!(now.starts_with(&last), "at {width}");
            if now != last {
                seen.push(now.clone());
                last = now;
            }
        }
        assert_eq!(seen.len(), HeaderPart::ALL.len() + 1, "one at a time");
    }

    #[test]
    fn the_smallest_square_of_a_window_keeps_what_every_header_has() {
        let stage = 1000.0 - 2.0 * STAGE_PAD_PX - STAGE_GAP_PX;
        let smallest = left_out(stage * MIN_SPLIT_RATIO);
        assert_eq!(smallest.last(), Some(&HeaderPart::Security));
        // Two beside each other in such a window have all but the tools.
        assert_eq!(left_out(stage / 2.0), [HeaderPart::Tools]);
    }

    #[test]
    fn a_header_keeps_the_buttons_of_the_square_longer_than_those_of_the_history() {
        use HeaderPart::*;
        assert_eq!(left_out(336.0), [Tools, Handle, History]);
        assert_eq!(left_out(280.0), [Tools, Handle, History, Dock, Solo]);
        let all_but_stop = &HeaderPart::ALL[..HeaderPart::ALL.len() - 1];
        assert_eq!(left_out(175.0), all_but_stop);
        // Three beside each other in a window of this width still have both.
        let stage = 1000.0 - 2.0 * STAGE_PAD_PX - 2.0 * STAGE_GAP_PX;
        let third = stage / 3.0 - 2.0 * TILE_BORDER_PX;
        assert_eq!(left_out(third), [Tools, Handle, History]);
    }

    #[test]
    fn a_header_of_no_width_or_none_that_is_a_number_has_room_for_nothing_more() {
        for width in [0.0, -10.0, f32::NAN] {
            assert_eq!(left_out(width), HeaderPart::ALL, "{width}");
        }
        assert_eq!(left_out(f32::INFINITY), []);
    }
}
