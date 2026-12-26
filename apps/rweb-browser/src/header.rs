//! What the header of a square has room for ([`HeaderRoom`]).
//!
//! A square can be a fraction of a small window, and has its header all the same: it says whose page
//! it is, and what is asked for that page can be answered. So the badge of the engine, the host and the
//! lock are in every header, the host as far as it goes. What else there is ([`HeaderPart`]) is there
//! while there is room for it, and goes one after the other where there is less: what is done with the
//! square first, which has keys of its own and the bar beside it, then the path, and what leads through the
//! pages of the tab last, for a load can be stopped in any header. Each has its place in the row
//! wherever it is there at all:
//!
//! ```text
//!   ‹  ›  ↻   Rust   https   host /path        (handle)        lock  alone  ↑  ×
//! ```

/// A part of a square's header that is left out where there is no room for it, in the order they go:
/// a header that has one of them has all that come after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HeaderPart {
    /// The button that puts the square in the bar.
    Dock,
    /// The button that gives the square the stage alone, or brings the tabs in the bar beside it.
    Solo,
    /// Room of some width with nothing on it, to take hold of the square there. What is left of any
    /// header is that too.
    Handle,
    /// The button that closes the square.
    Close,
    /// The path of the address.
    Path,
    /// Forward.
    Forward,
    /// Whether the connection is protected, or that the page did not load.
    Security,
    /// Back, and reload in the place of what stops a load.
    History,
    /// The button that stops a load, while there is one.
    Stop,
}

impl HeaderPart {
    /// All of them, the first to go first.
    pub const ALL: [Self; 9] = [
        Self::Dock,
        Self::Solo,
        Self::Handle,
        Self::Close,
        Self::Path,
        Self::Forward,
        Self::Security,
        Self::History,
        Self::Stop,
    ];

    /// How wide it is in pixels, with the gap before it. With a path goes a host of the usual length, whole.
    fn px(self) -> f32 {
        match self {
            Self::Dock | Self::Solo | Self::Close | Self::Forward | Self::History | Self::Stop => {
                BUTTON_PX + GAP_PX
            }
            Self::Handle => HANDLE_PX,
            Self::Path => 58.0,
            Self::Security => 74.0,
        }
    }
}

/// How wide and high a button of a header is, in pixels.
pub const BUTTON_PX: f32 = 24.0;

/// How far the parts of a header are apart, in pixels.
pub const GAP_PX: f32 = 4.0;

/// How far the first part of a header and the last one are from its sides, in pixels.
pub const INSET_PX: f32 = 10.0;

/// How much of a header is left with nothing on it at least, where there is room for that, in pixels.
pub const HANDLE_PX: f32 = 34.0;

/// The same where the room is short for what is said there: a host that is a little too long for it, or how much
/// find found.
pub const LEAST_HANDLE_PX: f32 = HANDLE_PX / 2.0;

/// How wide the badge of the engine is at most, and a host of a few letters with the room around it, in pixels.
const BADGE_PX: f32 = 42.0;
const HOST_PX: f32 = 44.0;

/// How wide what is around the words of an address is, in pixels: the paddings and the gaps beside what says how
/// the page came, and beside the host.
pub const ADDRESS_PX: f32 = 24.0;

/// How wide what is in every header is, in pixels: the badge, the host, what is left with nothing on it, and
/// the lock.
const ALWAYS_PX: f32 = 2.0 * INSET_PX + BADGE_PX + HOST_PX + BUTTON_PX + 3.0 * GAP_PX;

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

    /// How wide the address can be in a header `width` pixels wide, about: what the other parts leave of it. Where
    /// one square is on the stage alone nothing is done with that, and those buttons are not there.
    pub fn for_address(self, width: f32, several: bool) -> f32 {
        let is_there = |part: &&HeaderPart| match part {
            HeaderPart::Path => false,
            HeaderPart::Dock | HeaderPart::Solo | HeaderPart::Close => several,
            _ => true,
        };
        let parts = HeaderPart::ALL[self.left_out..].iter().filter(is_there);
        width - ALWAYS_PX + HOST_PX - parts.map(|part| part.px()).sum::<f32>()
    }

    /// Whether it has room for `part`.
    pub fn has(self, part: HeaderPart) -> bool {
        HeaderPart::ALL[self.left_out..].contains(&part)
    }
}

#[cfg(test)]
mod tests {
    use super::HeaderPart::*;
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
    fn squares_beside_each_other_have_what_they_are_wanted_for() {
        // Two in a window of this width have everything.
        let stage = 1000.0 - 2.0 * STAGE_PAD_PX;
        let of = |n: f32| (stage - (n - 1.0) * STAGE_GAP_PX) / n - 2.0 * TILE_BORDER_PX;
        assert_eq!((left_out(490.0), left_out(of(2.0))), (vec![], vec![]));
        // Three have where the page is from, and the way back.
        let three = left_out(337.0);
        assert_eq!(three, [Dock, Solo, Handle, Close, Path]);
        assert_eq!(left_out(of(3.0)), [Dock, Solo, Handle, Close, Path]);
        // The smallest one there can be has what every header has, and a load can be stopped in it.
        let smallest = (stage - STAGE_GAP_PX) * MIN_SPLIT_RATIO - 2.0 * TILE_BORDER_PX;
        let all_but_stop = &HeaderPart::ALL[..HeaderPart::ALL.len() - 1];
        assert_eq!(left_out(smallest), all_but_stop, "{smallest}");
    }

    #[test]
    fn the_address_has_what_the_other_parts_leave() {
        let left = |width: f32, several| HeaderRoom::of(width).for_address(width, several);
        // All the more where the buttons of the square are not there.
        assert_eq!(
            left(1000.0, false) - left(1000.0, true),
            3.0 * (BUTTON_PX + GAP_PX)
        );
        for width in 170..1000 {
            let left = left(width as f32, true);
            assert!(left >= HOST_PX - 0.5, "{left} at {width}");
        }
        // Two squares beside each other show a host of the usual length whole.
        assert!(left(481.0, true) > 100.0, "{}", left(481.0, true));
    }

    #[test]
    fn a_header_of_no_width_or_none_that_is_a_number_has_room_for_nothing_more() {
        for width in [0.0, -10.0, f32::NAN] {
            assert_eq!(left_out(width), HeaderPart::ALL, "{width}");
        }
        assert_eq!(left_out(f32::INFINITY), []);
    }
}
