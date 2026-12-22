//! Where an interactive page is scrolled to: the page itself, and each scroll container in it.
//!
//! The browser owns every offset ([`Scrolls`]): the user moves them, with the keyboard, the
//! wheel and the focus; the page is not told, and cannot ask or say where they are. A page
//! begins at its top, and at the place its history entry keeps when the user goes back or
//! forward to it ([`Scrolls::restore`]), which is a [`ScrollAnchor`] as a document's is.
//!
//! An area's place ([`Place`]) is not a number of pixels from the top: what is above the view may
//! turn out taller or shorter than it was thought to be, and what the user reads must stay
//! where it is. The offset is worked out from the place, once per frame, with what the frame's
//! layout measured ([`Scrolls::laid`]).
//!
//! Nothing here knows a window: the window gives sizes and what the user did, and draws at the
//! offset it gets back.

use std::collections::BTreeMap;

use rweb_flow::fenwick::ScrollAnchor;
use rweb_flow::units::{Lu, Rect};
use rweb_view::NodeId;

/// How far one press of an arrow moves.
pub const LINE: Lu = Lu::whole_px(24);

/// How much of what is around an element that got the focus is brought into view with it.
const AROUND: Lu = Lu::whole_px(8);

/// What scrolls: the page, or a scroll container in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AreaId {
    /// The page area.
    Page,
    /// The scroll container that is this node.
    Node(NodeId),
}

/// The one direction an area scrolls in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Axis {
    /// Up and down.
    #[default]
    Vertical,
    /// From side to side.
    Horizontal,
}

/// A move with the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// Up by a line.
    LineUp,
    /// Down by a line.
    LineDown,
    /// Up by the height of the view, less two lines.
    PageUp,
    /// Down by the height of the view, less two lines.
    PageDown,
    /// To the beginning.
    Start,
    /// To the end.
    End,
}

/// Where `rect` begins and ends along `axis`.
fn along(rect: Rect, axis: Axis) -> (Lu, Lu) {
    match axis {
        Axis::Vertical => (rect.y, rect.bottom()),
        Axis::Horizontal => (rect.x, rect.right()),
    }
}

/// Where an area is scrolled to: the one representation of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// So far from the beginning of its content.
    From(Lu),
}

/// One area: where it is scrolled to, and what the last layout said of it.
#[derive(Clone, Debug)]
struct Area {
    axis: Axis,
    place: Place,
    /// Where it is in the window.
    view: Rect,
    /// How long its content is, along its axis.
    content: Lu,
}

impl Area {
    fn new(axis: Axis) -> Self {
        Self {
            axis,
            place: Place::From(Lu::ZERO),
            view: Rect::default(),
            content: Lu::ZERO,
        }
    }

    /// How much of its content it shows at once.
    fn room(&self) -> Lu {
        let (from, to) = along(self.view, self.axis);
        to - from
    }

    /// The furthest it goes.
    fn end(&self) -> Lu {
        (self.content - self.room()).max(Lu::ZERO)
    }
}

/// Where a page and its scroll containers are scrolled to. See the module documentation.
#[derive(Clone, Debug)]
pub struct Scrolls {
    areas: BTreeMap<AreaId, Area>,
}

impl Default for Scrolls {
    fn default() -> Self {
        Self::new()
    }
}

impl Scrolls {
    /// A page at its top, that was not laid out yet.
    pub fn new() -> Self {
        Self {
            areas: BTreeMap::from([(AreaId::Page, Area::new(Axis::Vertical))]),
        }
    }

    /// The page was scrolled to `anchor` when the user left it, and shows again.
    pub fn restore(&mut self, anchor: ScrollAnchor) {
        let place = Place::From(anchor.offset);
        if let Some(page) = self.areas.get_mut(&AreaId::Page) {
            page.place = place;
        }
    }

    /// Where the page is scrolled to, as its history entry keeps it.
    pub fn anchor(&self) -> ScrollAnchor {
        ScrollAnchor {
            block: 0,
            offset: self.offset(AreaId::Page),
        }
    }

    /// A frame laid `area` out: it is at `view` in the window, and its content is `content` long.
    /// Returns how far from its beginning the content is drawn, which is where the area is until
    /// the user moves it. An area that was scrolled further than there is content now is at its
    /// end.
    pub fn laid(&mut self, area: AreaId, view: Rect, content: Lu) -> Lu {
        let Some(a) = self.areas.get_mut(&area) else {
            return Lu::ZERO;
        };
        (a.view, a.content) = (view, content);
        let at = self.offset(area);
        self.go(area, at);
        at
    }

    /// How far from its beginning `area` is scrolled.
    pub fn offset(&self, area: AreaId) -> Lu {
        let Some(a) = self.areas.get(&area) else {
            return Lu::ZERO;
        };
        let Place::From(at) = a.place;
        at.clamp(Lu::ZERO, a.end())
    }

    /// Scrolls `area` so far from its beginning: the one place its place changes. Returns whether
    /// it moved.
    fn go(&mut self, area: AreaId, to: Lu) -> bool {
        let from = self.offset(area);
        let Some(a) = self.areas.get_mut(&area) else {
            return false;
        };
        let to = to.clamp(Lu::ZERO, a.end());
        a.place = Place::From(to);
        to != from
    }

    /// The user turned the wheel, or moved two fingers, by `by` (a length to the right and one
    /// down) over the areas `over`, the innermost first. Along each axis the first of them that
    /// scrolls that way and is not at its end moves: at the end of a container the area around it
    /// goes on. Returns whether one did.
    pub fn wheel(&mut self, over: &[AreaId], by: (Lu, Lu)) -> bool {
        let mut along = |axis, by: Lu| {
            over.iter().any(|&area| {
                self.areas.get(&area).is_some_and(|a| a.axis == axis)
                    && self.go(area, self.offset(area) + by)
            })
        };
        let down = along(Axis::Vertical, by.1);
        along(Axis::Horizontal, by.0) || down
    }

    /// The user pressed `key` with the focus in `within`, the areas around it, the innermost
    /// first: the first of them that scrolls up and down and is not at its end moves. Returns
    /// whether one did.
    pub fn key(&mut self, key: Key, within: &[AreaId]) -> bool {
        within.iter().any(|&area| {
            let Some(a) = self.areas.get(&area) else {
                return false;
            };
            if a.axis != Axis::Vertical {
                return false;
            }
            let page = (a.room() - LINE * 2).max(LINE);
            let at = self.offset(area);
            let to = match key {
                Key::LineUp => at - LINE,
                Key::LineDown => at + LINE,
                Key::PageUp => at - page,
                Key::PageDown => at + page,
                Key::Start => Lu::ZERO,
                Key::End => a.end(),
            };
            self.go(area, to)
        })
    }

    /// Brings what the last frame drew at `rect`, inside the areas `within` (the innermost
    /// first), into view, with a little of what is around it: each moves by the least it must. What
    /// is longer than an area shows its beginning. Returns whether anything moved.
    pub fn reveal(&mut self, rect: Rect, within: &[AreaId]) -> bool {
        let mut rect = Rect::new(
            rect.x - AROUND,
            rect.y - AROUND,
            rect.w + AROUND * 2,
            rect.h + AROUND * 2,
        );
        let mut moved = false;
        for &area in within {
            let Some(a) = self.areas.get(&area) else {
                continue;
            };
            let axis = a.axis;
            let ((from, to), (first, last)) = (along(rect, axis), along(a.view, axis));
            let by = if from < first {
                from - first
            } else {
                (to - last).min(from - first).max(Lu::ZERO)
            };
            let before = self.offset(area);
            moved |= self.go(area, before + by);
            let by = self.offset(area) - before;
            rect = match axis {
                Axis::Vertical => rect.offset(Lu::ZERO, -by),
                Axis::Horizontal => rect.offset(-by, Lu::ZERO),
            };
        }
        moved
    }

    /// The thumb of `area`'s scroll bar: where it begins and how long it is, in the area's view
    /// along its axis. `None` when all of its content shows.
    pub fn thumb(&self, area: AreaId) -> Option<(Lu, Lu)> {
        let a = self.areas.get(&area)?;
        let (room, end) = (a.room(), a.end());
        if end == Lu::ZERO || room <= Lu::ZERO {
            return None;
        }
        let long = room
            .scale(room.0, a.content.0)
            .max(Lu::whole_px(24))
            .min(room);
        Some(((room - long).scale(self.offset(area).0, end.0), long))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn px(n: i64) -> Lu {
        Lu::whole_px(n)
    }

    fn rect(x: i64, y: i64, width: i64, height: i64) -> Rect {
        Rect::new(px(x), px(y), px(width), px(height))
    }

    /// A page area of 400 by 300 pixels at (0, 50), with 1000 pixels of content.
    fn page() -> Scrolls {
        let mut s = Scrolls::new();
        assert_eq!(s.laid(AreaId::Page, rect(0, 50, 400, 300), px(1000)), px(0));
        s
    }

    #[test]
    fn the_keys_move_the_page_within_its_content() {
        let mut s = page();
        let at = |s: &Scrolls| s.offset(AreaId::Page);
        let mut press = |key, to: Lu, moved| {
            assert_eq!(s.key(key, &[AreaId::Page]), moved, "{key:?}");
            assert_eq!(at(&s), to, "{key:?}");
        };
        press(Key::LineUp, px(0), false);
        press(Key::LineDown, LINE, true);
        press(Key::LineUp, px(0), true);
        // Two lines of what was in view stay in view.
        press(Key::PageDown, px(252), true);
        press(Key::PageDown, px(504), true);
        press(Key::PageDown, px(700), true);
        press(Key::PageDown, px(700), false);
        press(Key::PageUp, px(448), true);
        press(Key::End, px(700), true);
        press(Key::End, px(700), false);
        press(Key::LineDown, px(700), false);
        press(Key::Start, px(0), true);
        // Nothing scrolls when the focus is in no area.
        assert!(!s.key(Key::End, &[]));
        // Content that fits does not scroll.
        s.laid(AreaId::Page, rect(0, 50, 400, 300), px(300));
        assert!(!s.key(Key::End, &[AreaId::Page]));
        assert_eq!(s.thumb(AreaId::Page), None);
        // In a view shorter than two lines a page is still a line.
        s.laid(AreaId::Page, rect(0, 50, 400, 30), px(300));
        assert!(s.key(Key::PageDown, &[AreaId::Page]));
        assert_eq!(at(&s), LINE);
    }

    #[test]
    fn a_page_whose_content_shrinks_is_at_its_end() {
        let mut s = page();
        s.key(Key::End, &[AreaId::Page]);
        assert_eq!(
            s.laid(AreaId::Page, rect(0, 50, 400, 300), px(600)),
            px(300)
        );
        // It stays there when there is more again.
        assert_eq!(
            s.laid(AreaId::Page, rect(0, 50, 400, 300), px(1000)),
            px(300)
        );
        // A taller window shows more of the end, never past it.
        assert_eq!(
            s.laid(AreaId::Page, rect(0, 50, 400, 900), px(1000)),
            px(100)
        );
    }

    #[test]
    fn a_page_is_where_the_history_kept_it() {
        let mut s = page();
        s.key(Key::PageDown, &[AreaId::Page]);
        let kept = s.anchor();
        let mut again = Scrolls::new();
        again.restore(kept);
        assert_eq!(
            again.laid(AreaId::Page, rect(0, 50, 400, 300), px(1000)),
            px(252)
        );
        assert_eq!(again.anchor(), kept);
    }

    #[test]
    fn what_gets_the_focus_is_brought_into_view_by_the_least_it_takes() {
        let mut s = page();
        let page = [AreaId::Page];
        // In view already.
        assert!(!s.reveal(rect(10, 60, 50, 20), &page));
        assert!(!s.reveal(rect(10, 322, 50, 20), &page));
        // Below: its end is at the end of the view.
        assert!(s.reveal(rect(10, 500, 50, 20), &page));
        assert_eq!(s.offset(AreaId::Page), px(170) + AROUND);
        // Above: its beginning is at the beginning.
        assert!(s.reveal(rect(10, 20, 50, 20), &page));
        assert_eq!(s.offset(AreaId::Page), px(140));
        // Taller than the view: its beginning shows.
        assert!(s.reveal(rect(10, 100, 50, 500), &page));
        assert_eq!(s.offset(AreaId::Page), px(190) - AROUND);
        assert!(!s.reveal(rect(10, 58, 50, 500), &page));
        // At the edge of the content there is nothing around it to bring.
        assert!(s.reveal(rect(10, -150, 50, 20), &page));
        assert_eq!(s.offset(AreaId::Page), px(0));
        assert!(!s.reveal(rect(10, 50, 50, 20), &page));
    }

    #[test]
    fn the_thumb_says_how_much_shows_and_where() {
        let mut s = page();
        assert_eq!(s.thumb(AreaId::Page), Some((px(0), px(90))));
        s.key(Key::End, &[AreaId::Page]);
        assert_eq!(s.thumb(AreaId::Page), Some((px(210), px(90))));
        // Never too short to see.
        s.laid(AreaId::Page, rect(0, 50, 400, 300), px(1_000_000));
        assert_eq!(s.thumb(AreaId::Page).unwrap().1, px(24));
    }
}
