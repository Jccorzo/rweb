//! Where an interactive page is scrolled to: the page itself, and each scroll container in it.
//!
//! The browser owns every offset ([`Scrolls`]): the user moves them, with the keyboard, the
//! wheel and the focus; the page is not told, and cannot ask or say where they are. A page
//! begins at its top, and at the place its history entry keeps when the user goes back or
//! forward to it ([`Scrolls::restore`]), which is a [`ScrollAnchor`] as a document's is.
//!
//! That place may not be there yet: a page can get its content late, and a row is thought to be as
//! high as its list says until a frame drew it. So the page is held to the place it was left at, as near
//! as it can be, until all that is above that and enough below it is there. Then it is a place as any
//! other. The user ends it before that, when they scroll or do something else with what is there. Until then
//! that place is what the history keeps ([`Scrolls::anchor`]).
//!
//! An area's place (`Place`) is not always a number of pixels from the top: rows of a long list
//! (`docs/VIEW.md`, section 16) above the view come and go, and turn out taller or shorter than
//! they were thought to be, and what the user reads must stay where it is. So below the top of a
//! list it is a place in the list, a [`Landmark`], and the offset is worked out from it, once per
//! frame, with what the frame's layout measured ([`Scrolls::laid`]).
//!
//! A long list scrolls with the area it is in. Where its rows are, and which the page is asked
//! for, is [`rweb_view::list`]'s, as in every reader; what the list holds is told here once per
//! frame ([`Scrolls::sync`]), and what of it needs rows is asked here ([`Scrolls::wanted`]).
//! While nothing takes what the user does (the page stopped, or could not run) a list is the
//! rows it holds, with no room for the others.
//!
//! What a closed disclosure hides ([`rweb_view::Controls::hidden`]) is not drawn: a list there
//! needs no rows and is no place an area can be at, and a row there has no height. A container
//! that is hidden stays where it is scrolled to until it shows again.
//!
//! Nothing here knows a window: the window gives sizes and what the user did, and draws at the
//! offset it gets back.

use std::collections::BTreeSet;

use rweb_flow::fenwick::ScrollAnchor;
use rweb_flow::units::{Lu, Rect};
use rweb_view::behaviour;
use rweb_view::list::{Landmark, ListRows, Seen, UNITS, landmark};
use rweb_view::overlay::OverlayKind;
use rweb_view::vocab::ScrollAxis;
use rweb_view::{Element, NodeId, RowRange, Tree};

use crate::kept::Kept;

/// How far one press of an arrow moves.
pub const LINE: Lu = Lu::whole_px(24);

/// How much of what is around an element that got the focus is brought into view with it.
const AROUND: Lu = Lu::whole_px(8);

/// How far a place in the window may be off: a frame draws at whole pixels.
const ROUNDED: Lu = Lu::whole_px(1);

/// What scrolls: the page, or a scroll container in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AreaId {
    /// The page area.
    Page,
    /// The scroll container that is this node, or the dialog, popover or menu: what is in one
    /// scrolls when it is larger than the page area.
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

/// The direction a scroll container that says `axis` scrolls in.
pub fn axis(axis: Option<ScrollAxis>) -> Axis {
    match axis {
        Some(ScrollAxis::Horizontal) => Axis::Horizontal,
        Some(ScrollAxis::Vertical) | None => Axis::Vertical,
    }
}

/// Where `rect` begins and ends along `axis`.
fn along(rect: Rect, axis: Axis) -> (Lu, Lu) {
    match axis {
        Axis::Vertical => (rect.y, rect.bottom()),
        Axis::Horizontal => (rect.x, rect.right()),
    }
}

/// What a node may be in that matters for where it scrolls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum In {
    /// A container that scrolls up and down.
    Scroll(NodeId),
    /// A dialog, popover or menu.
    Over(NodeId),
    /// A long list.
    List,
}

/// Where an area is scrolled to: the one representation of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// So far from the beginning of its content.
    From(Lu),
    /// At a place of a long list in it, the nearest above the top of the view.
    In { list: NodeId, mark: Landmark },
    /// Where a history entry kept it, until the page can be there.
    Kept(ScrollAnchor),
}

/// One area: where it is scrolled to, what is in it, and what the last layout said of it.
#[derive(Clone, Debug)]
struct Area {
    axis: Axis,
    place: Place,
    /// The offset last worked out from its place: where it stays when its place is in a list
    /// that is gone.
    at: Lu,
    /// The long lists that scroll with it, in document order.
    lists: Vec<NodeId>,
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
            at: Lu::ZERO,
            lists: Vec::new(),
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

/// A long list of the page.
#[derive(Clone, Debug, Default)]
struct List {
    /// Where its rows are, and what the page was asked for.
    rows: ListRows,
    /// The rows it holds, in order.
    held: Vec<u32>,
    /// The areas it is in that scroll up and down, the innermost first: that one it scrolls
    /// with.
    areas: Vec<AreaId>,
    /// It is in a row of another list.
    inner: bool,
    /// It shows, as far as disclosures go.
    shown: bool,
    /// Where it begins in the content of the area it scrolls with, by the last layout.
    top: Lu,
}

/// Where a page and its scroll containers are scrolled to, and its long lists. See the module
/// documentation.
#[derive(Clone, Debug)]
pub struct Scrolls {
    page: Area,
    boxes: Kept<Area>,
    lists: Kept<List>,
    /// Whether the page takes what the user does, and so answers for the rows its lists do not
    /// hold.
    live: bool,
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
            page: Area::new(Axis::Vertical),
            boxes: Kept::default(),
            lists: Kept::default(),
            live: true,
        }
    }

    fn area(&self, id: AreaId) -> Option<&Area> {
        match id {
            AreaId::Page => Some(&self.page),
            AreaId::Node(node) => self.boxes.get(node),
        }
    }

    fn area_mut(&mut self, id: AreaId) -> Option<&mut Area> {
        match id {
            AreaId::Page => Some(&mut self.page),
            AreaId::Node(node) => self.boxes.get_mut(node),
        }
    }

    /// The page was scrolled to `anchor` when the user left it, and shows again.
    pub fn restore(&mut self, anchor: ScrollAnchor) {
        self.page.place = Place::Kept(anchor);
    }

    /// Where the page is scrolled to, as its history entry keeps it: block 0 is the top of the
    /// page, and the blocks after it are the rows of its lists (those in no other list) one after
    /// another, with the end of each list after its last row. So the user comes back to the row
    /// they left, whatever is above it. Of a page that is not yet where the user left it that is the place
    /// it was left at.
    pub fn anchor(&self) -> ScrollAnchor {
        if let Place::Kept(anchor) = self.page.place {
            return anchor;
        }
        let at = self.offset(AreaId::Page);
        let mark = (self.live && at > Lu::ZERO).then(|| {
            let lists = self.outer().filter(|(_, l)| l.shown);
            landmark(lists.map(|(id, l)| (id, l.top.0, &l.rows.heights)), at.0)
        });
        let Some((list, mark)) = mark.flatten() else {
            return ScrollAnchor {
                block: 0,
                offset: at,
            };
        };
        let mut block = 1;
        for (id, l) in self.outer() {
            let total = l.rows.heights.total();
            if id == list {
                block += mark.row.unwrap_or(total) as usize;
                break;
            }
            block += total as usize + 1;
        }
        ScrollAnchor {
            block,
            offset: Lu(mark.below),
        }
    }

    /// The lists that scroll with the page and are in no other, in document order, hidden or not:
    /// what a history entry counts does not depend on what is open.
    fn outer(&self) -> impl Iterator<Item = (NodeId, &List)> {
        let lists = self.page.lists.iter();
        lists
            .filter_map(|id| Some((*id, self.lists.get(*id)?)))
            .filter(|(_, l)| !l.inner)
    }

    /// How far down the page the place is that [`Scrolls::anchor`] made `anchor` of, or what is nearest
    /// to that, and whether it can be there by the last layout: its row was drawn and is as high as it was,
    /// and there is enough below it.
    fn find(&self, anchor: ScrollAnchor) -> (Lu, bool) {
        let has = |at| at <= self.page.end();
        let Some(mut row) = anchor.block.checked_sub(1) else {
            return (anchor.offset, has(anchor.offset));
        };
        let mut above = Lu::ZERO;
        for (_, l) in self.outer() {
            let heights = &l.rows.heights;
            let total = heights.total();
            if row <= total as usize {
                if !l.shown {
                    // It was open then: the page is at what is above it, and waits for nothing, for it is
                    // the user who opens it.
                    return (above, true);
                }
                let below = anchor.offset.0;
                let row = u32::try_from(row).ok().filter(|r| *r < total);
                let as_high = |r: u32| below < heights.before(r + 1) - heights.before(r);
                let is_drawn = row.is_none_or(|r| l.held.contains(&r) && as_high(r));
                let at = self.at_mark(l, Landmark { row, below });
                // With nobody to answer for the other rows there is no room for them, and it may be elsewhere.
                return (at, self.live && is_drawn && has(at));
            }
            row -= total as usize + 1;
            if l.shown {
                let end = Landmark {
                    row: None,
                    below: 0,
                };
                above = self.at_mark(l, end);
            }
        }
        // Its lists are shorter now, or not there yet.
        (above, false)
    }

    /// How far down the area that list `l` scrolls with `mark` is, a place in it.
    fn at_mark(&self, l: &List, mark: Landmark) -> Lu {
        let heights = &l.rows.heights;
        l.top
            + Lu(if self.live {
                heights.place(mark)
            } else {
                heights.place_among(&l.held, mark)
            })
    }

    /// The page is `tree` now with `hidden` hidden, and `live` says whether it takes what the user
    /// does: its scroll containers and lists are those of the tree, each where it was
    /// ([`Kept::sync`]).
    pub fn sync(&mut self, tree: &Tree, hidden: &BTreeSet<NodeId>, live: bool) {
        self.live = live;
        let mut boxes = Vec::new();
        let mut lists = Vec::new();
        // What the node walked to is in.
        let mut inside: Vec<(usize, In)> = Vec::new();
        for (id, n, depth, shown) in behaviour::walk(tree, hidden) {
            while inside.last().is_some_and(|(d, _)| *d >= depth) {
                inside.pop();
            }
            let p = n.props();
            match n.kind().drawn() {
                Some(Element::Scroll) => {
                    let axis = axis(p.scroll_axis());
                    boxes.push((id, p.key(), axis));
                    if axis == Axis::Vertical {
                        inside.push((depth, In::Scroll(id)));
                    }
                }
                Some(Element::List) => {
                    // What is over the page is scrolled by nothing that is around it in the tree.
                    let over = inside.iter().rposition(|(_, i)| matches!(i, In::Over(_)));
                    let around = &inside[over.unwrap_or(0)..];
                    let areas = around.iter().rev().filter_map(|(_, i)| match i {
                        In::Scroll(id) | In::Over(id) => Some(AreaId::Node(*id)),
                        In::List => None,
                    });
                    let page = over.is_none().then_some(AreaId::Page);
                    let held = n.children().iter().filter_map(|c| tree.get(*c));
                    lists.push((
                        id,
                        p.key(),
                        (p.total_rows().unwrap_or(0), p.row_height().unwrap_or(1)),
                        List {
                            held: held.filter_map(|c| c.props().row_index()).collect(),
                            areas: areas.chain(page).collect(),
                            inner: around.iter().any(|(_, i)| matches!(i, In::List)),
                            shown,
                            ..List::default()
                        },
                    ));
                    inside.push((depth, In::List));
                }
                _ if OverlayKind::of(n.kind()).is_some() => {
                    boxes.push((id, p.key(), Axis::Vertical));
                    inside.push((depth, In::Over(id)));
                }
                _ => {}
            }
        }
        self.boxes
            .sync(boxes.iter().map(|(id, key, _)| (*id, *key)), |_| {
                Area::new(Axis::Vertical)
            });
        for (id, _, axis) in boxes {
            if let Some(area) = self.boxes.get_mut(id) {
                area.lists.clear();
                if area.axis != axis {
                    *area = Area::new(axis);
                }
            }
        }
        self.page.lists.clear();
        let moved = self
            .lists
            .sync(lists.iter().map(|(id, key, ..)| (*id, *key)), |_| {
                List::default()
            });
        for (id, _, (total, height), now) in lists {
            if let Some(area) = now.areas.first().and_then(|a| self.area_mut(*a)) {
                area.lists.push(id);
            }
            if let Some(list) = self.lists.get_mut(id) {
                list.rows.declare(total, i64::from(height) * UNITS);
                (list.held, list.areas) = (now.held, now.areas);
                (list.inner, list.shown) = (now.inner, now.shown);
                let rows = tree.get(id).map_or(&[][..], |n| n.children());
                for row in rows.iter().filter(|row| hidden.contains(row)) {
                    let row = tree.get(*row).and_then(|n| n.props().row_index());
                    if let Some(row) = row.filter(|_| list.shown) {
                        list.rows.heights.measure(row, 0);
                    }
                }
            }
        }
        for area in self
            .boxes
            .iter_mut()
            .map(|(_, a)| a)
            .chain([&mut self.page])
        {
            if let Place::In { list, mark } = area.place {
                let now = moved.iter().find(|(was, _)| *was == list);
                let list = now.map_or(list, |(_, now)| *now);
                let shows = self.lists.get(list).is_some_and(|l| l.shown);
                area.place = if area.lists.contains(&list) && shows {
                    Place::In { list, mark }
                } else {
                    Place::From(area.at)
                };
            }
        }
    }

    /// The page was started again: it knows of nothing its lists asked for.
    pub fn restarted(&mut self) {
        for (_, list) in self.lists.iter_mut() {
            list.rows.restarted();
        }
    }

    /// The empty room of list `list`: above each row it holds, and below the last. Empty when
    /// it has none, since nobody answers for the rows it does not hold.
    pub fn rooms(&self, list: NodeId) -> Vec<Lu> {
        match self.lists.get(list) {
            Some(l) if self.live => {
                let rooms = l.rows.heights.rooms(&l.held);
                rooms.into_iter().map(Lu).collect()
            }
            _ => Vec::new(),
        }
    }

    /// The long lists that scroll with `area`, in document order.
    pub fn lists_of(&self, area: AreaId) -> Vec<NodeId> {
        self.area(area).map_or_else(Vec::new, |a| a.lists.clone())
    }

    /// A frame laid list `list` out: it begins at `top` in the content of the area it scrolls
    /// with, and the rows it holds are as high as `rows` says. Told before that area is
    /// [`Scrolls::laid`].
    pub fn listed(&mut self, list: NodeId, top: Lu, rows: impl IntoIterator<Item = (u32, Lu)>) {
        if let Some(l) = self.lists.get_mut(list) {
            l.top = top;
            for (row, height) in rows {
                l.rows.heights.measure(row, height.0);
            }
        }
    }

    /// A frame laid `area` out: it is at `view` in the window, and its content is `content` long.
    /// Returns how far from its beginning the content is drawn, which is where the area is until
    /// the user moves it. An area that was scrolled further than there is content now is at its
    /// end, and stays there; but a page that was not where the user left it yet goes on to that place.
    pub fn laid(&mut self, area: AreaId, view: Rect, content: Lu) -> Lu {
        let Some(a) = self.area_mut(area) else {
            return Lu::ZERO;
        };
        (a.view, a.content) = (view, content);
        let place = a.place;
        let at = self.offset(area);
        // Else the page still waits for the place it was left at.
        if !matches!(place, Place::Kept(anchor) if !self.find(anchor).1) {
            self.put(area, at);
        }
        at
    }

    /// The user does something with the page as it is, and goes on from there: it does not go to the place
    /// it was left at any more.
    pub fn stay(&mut self) {
        if let Place::Kept(_) = self.page.place {
            self.put(AreaId::Page, self.offset(AreaId::Page));
        }
    }

    /// How far from its beginning `area` is scrolled.
    pub fn offset(&self, area: AreaId) -> Lu {
        let Some(a) = self.area(area) else {
            return Lu::ZERO;
        };
        let at = match a.place {
            Place::From(offset) => offset,
            Place::In { list, mark } => {
                let list = self.lists.get(list);
                list.map_or(a.at, |l| self.at_mark(l, mark))
            }
            Place::Kept(anchor) => self.find(anchor).0,
        };
        at.clamp(Lu::ZERO, a.end())
    }

    /// The user scrolls `area` so far from its beginning. Returns whether it moved. A page that still waits
    /// for the place it was left at goes on with that where nothing moves.
    fn go(&mut self, area: AreaId, to: Lu) -> bool {
        let from = self.offset(area);
        let Some(a) = self.area(area) else {
            return false;
        };
        let to = to.clamp(Lu::ZERO, a.end());
        if to != from || !matches!(a.place, Place::Kept(_)) {
            self.put(area, to);
        }
        to != from
    }

    /// Has `area` at `to`, which it can be at: the one place its place changes.
    fn put(&mut self, area: AreaId, to: Lu) {
        let Some(a) = self.area(area) else {
            return;
        };
        let lists = a.lists.iter().filter_map(|id| {
            let l = self.lists.get(*id).filter(|l| l.shown)?;
            Some((*id, l.top.0, &l.rows.heights))
        });
        // At the very top it stays there: what comes above the rest shows.
        let place = (self.live && to > Lu::ZERO)
            .then(|| landmark(lists, to.0))
            .flatten()
            .map_or(Place::From(to), |(list, mark)| Place::In { list, mark });
        if let Some(a) = self.area_mut(area) {
            (a.place, a.at) = (place, to);
        }
    }

    /// The rows to ask the page for, at most `max`, and the list that needs them, by where the
    /// last frame drew it: one list at a time. The window says with [`Scrolls::asked`] that it
    /// did ask.
    pub fn wanted(&mut self, max: usize) -> Option<(NodeId, RowRange)> {
        if !self.live {
            return None;
        }
        let ids: Vec<NodeId> = self.lists.iter().map(|(id, _)| id).collect();
        ids.into_iter().find_map(|id| {
            let list = self.lists.get(id).filter(|l| l.shown)?;
            let with = *list.areas.first()?;
            // Where it begins in the window.
            let top = self.area(with)?.view.y - self.offset(with) + list.top;
            let areas = list.areas.iter().filter_map(|a| self.area(*a));
            let through = areas.map(|a| ((a.view.y - top).0, (a.view.bottom() - top).0));
            let seen = Seen::through(through)?;
            let list = self.lists.get_mut(id)?;
            Some((id, list.rows.wanted(&list.held, seen, max)?))
        })
    }

    /// The page was asked for `rows` of list `list`.
    pub fn asked(&mut self, list: NodeId, rows: RowRange) {
        if let Some(l) = self.lists.get_mut(list) {
            l.rows.asked(rows);
        }
    }

    /// The user turned the wheel, or moved two fingers, by `by` (a length to the right and one
    /// down) over the areas `over`, the innermost first. Along each axis the first of them that
    /// scrolls that way and is not at its end moves: at the end of a container the area around it
    /// goes on. Returns whether one did.
    pub fn wheel(&mut self, over: &[AreaId], by: (Lu, Lu)) -> bool {
        let mut along = |axis, by: Lu| {
            over.iter().any(|&area| {
                self.area(area).is_some_and(|a| a.axis == axis)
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
            let Some(a) = self.area(area) else {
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
            let Some(a) = self.area(area) else {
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

    /// Whether all of what the last frame drew at `rect`, inside the areas `within`, shows in each of
    /// them.
    pub fn shows(&self, rect: Rect, within: &[AreaId]) -> bool {
        within.iter().filter_map(|a| self.area(*a)).all(|a| {
            let ((from, to), (first, last)) = (along(rect, a.axis), along(a.view, a.axis));
            from >= first - ROUNDED && to <= last + ROUNDED
        })
    }

    /// From which height in the window on the lines of a text are ahead of the reader, which the last
    /// frame drew at `rect` inside the areas `within`. One they have scrolled past begins above the view
    /// of one of these. `None` when they are past all of the text: it ends above such a view, or before
    /// it from side to side.
    pub fn ahead(&self, rect: Rect, within: &[AreaId]) -> Option<Lu> {
        let mut from = rect.y;
        for a in within.iter().filter_map(|a| self.area(*a)) {
            let (first, _) = along(a.view, a.axis);
            if along(rect, a.axis).1 <= first {
                return None;
            }
            if a.axis == Axis::Vertical {
                from = from.max(first - ROUNDED);
            }
        }
        Some(from)
    }

    /// Where the content of the page is in the window by the last layout, from its top to its bottom, however
    /// much of that the page area shows.
    pub fn page_span(&self) -> (Lu, Lu) {
        let (from, _) = along(self.page.view, Axis::Vertical);
        let top = from - self.offset(AreaId::Page);
        (top, top + self.page.content)
    }

    /// The thumb of `area`'s scroll bar: where it begins and how long it is, in the area's view
    /// along its axis. `None` when all of its content shows.
    pub fn thumb(&self, area: AreaId) -> Option<(Lu, Lu)> {
        let a = self.area(area)?;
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
    use rweb_view::{Limits, encode, parse_ops};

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
    fn the_content_of_a_page_goes_on_beyond_what_shows_of_it() {
        let mut s = page();
        assert_eq!(s.page_span(), (px(50), px(1050)));
        s.key(Key::End, &[AreaId::Page]);
        assert_eq!(s.page_span(), (px(-650), px(350)));
        // Or it ends before the page area does.
        s.laid(AreaId::Page, rect(0, 50, 400, 300), px(20));
        assert_eq!(s.page_span(), (px(50), px(70)));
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

    /// A page area of 400 by 300 pixels at (0, 50) that was left `at` pixels down.
    fn left_at(at: i64) -> (Scrolls, ScrollAnchor) {
        let kept = ScrollAnchor {
            block: 0,
            offset: px(at),
        };
        let mut s = Scrolls::new();
        s.restore(kept);
        (s, kept)
    }

    #[test]
    fn a_page_that_gets_its_content_late_is_where_it_was_left_once_it_has_it() {
        let (mut s, kept) = left_at(900);
        // It says that it loads, then has a part of what it had, and the rest.
        for (content, at) in [(80, 0), (80, 0), (500, 200), (3000, 900)] {
            assert_eq!(s.laid(AreaId::Page, VIEW, px(content)), px(at));
            assert_eq!(s.anchor(), kept, "{content} pixels of content");
        }
        // It was there: a page that gets shorter now is at its end, and stays there.
        for (content, at) in [(600, 300), (3000, 300)] {
            assert_eq!(s.laid(AreaId::Page, VIEW, px(content)), px(at));
            assert_eq!(s.anchor().offset, px(at));
        }
    }

    #[test]
    fn a_page_that_is_scrolled_while_it_waits_for_its_content_is_where_the_user_has_it() {
        let page = [AreaId::Page];
        let (mut s, kept) = left_at(900);
        s.laid(AreaId::Page, VIEW, px(80));
        // Nothing moves for these, and it still waits.
        assert!(!s.key(Key::PageDown, &page) && !s.wheel(&page, (px(0), px(-10))));
        assert!(!s.reveal(rect(10, 60, 50, 20), &page));
        assert_eq!(s.anchor(), kept);
        assert_eq!(s.laid(AreaId::Page, VIEW, px(500)), px(200));
        assert!(!s.key(Key::PageDown, &page));
        assert_eq!(s.anchor(), kept);
        assert!(s.key(Key::LineUp, &page));
        assert_eq!(s.anchor().offset, px(200) - LINE);
        assert_eq!(s.laid(AreaId::Page, VIEW, px(3000)), px(200) - LINE);
        // So it is for one who does something else with what is there.
        let (mut s, _) = left_at(900);
        s.laid(AreaId::Page, VIEW, px(500));
        s.stay();
        assert_eq!(s.anchor().offset, px(200));
        assert_eq!(s.laid(AreaId::Page, VIEW, px(3000)), px(200));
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

    // --- Long lists and containers ---

    fn id(n: u32) -> NodeId {
        NodeId::new(n).unwrap()
    }

    /// The operations of a list `list` of `total` rows of 20 pixels, put at `at` in `parent`,
    /// which holds `rows` of them: row `r` is node `list * 1000 + r`.
    fn list(list: u32, at: (u32, u32), total: u32, rows: std::ops::Range<u32>) -> String {
        let (parent, index) = at;
        let held = rows.len();
        let mut ops = format!(
            "create {list} list fallback=box\nset {list} key=\"list-{list}\" total_rows={total} \
             row_height=20\ninsert {parent} {index} {list}\n"
        );
        for (i, row) in rows.enumerate() {
            let node = list * 1000 + row;
            ops += &format!(
                "create {node} row fallback=box\nset {node} row_index={row}\n\
                 insert {list} {i} {node}\n"
            );
        }
        let rest = list * 10;
        ops + &format!("create {rest} list_rest fallback=box\ninsert {list} {held} {rest}\n")
    }

    /// Nothing is hidden.
    const NONE: BTreeSet<NodeId> = BTreeSet::new();

    fn tree(ops: &str) -> Tree {
        let mut t = Tree::new();
        let ops = format!("create 1 box\nroot 1\n{ops}");
        t.apply_snapshot(&encode(&parse_ops(&ops).unwrap()), &Limits::DEFAULT)
            .unwrap();
        t
    }

    const VIEW: Rect = Rect {
        x: px(0),
        y: px(50),
        w: px(400),
        h: px(300),
    };

    /// Lays out a page of 100 pixels, its lists one below the other, and 100 more pixels: the
    /// rows each holds are as high as `tall` says. Returns where it is scrolled to.
    fn lay(s: &mut Scrolls, tall: impl Fn(NodeId, u32) -> i64) -> Lu {
        lay_without(s, &[], tall)
    }

    /// [`lay`], with the rows `gone` not drawn, nor a list that is hidden.
    fn lay_without(s: &mut Scrolls, gone: &[u32], tall: impl Fn(NodeId, u32) -> i64) -> Lu {
        let mut top = px(100);
        for list in s.lists_of(AreaId::Page) {
            let l = s.lists.get(list).unwrap();
            if !l.shown {
                continue;
            }
            let held = l.held.iter().filter(|r| !gone.contains(r));
            let rows: Vec<(u32, Lu)> = held.map(|r| (*r, px(tall(list, *r)))).collect();
            let rooms = s.rooms(list).into_iter().fold(Lu::ZERO, |a, b| a + b);
            let high = rows.iter().fold(rooms, |a, (_, h)| a + *h);
            s.listed(list, top, rows);
            top += high;
        }
        s.laid(AreaId::Page, VIEW, top + px(100))
    }

    #[test]
    fn what_the_user_reads_stays_while_rows_above_it_come_and_turn_out_taller() {
        let page = [AreaId::Page];
        let mut s = Scrolls::new();
        s.sync(&tree(&list(2, (1, 0), 1000, 0..40)), &NONE, true);
        assert_eq!(lay(&mut s, |_, _| 20), px(0));
        // Row 495 begins 10_000 pixels down.
        assert!(s.wheel(&page, (px(0), px(10_005))));
        assert_eq!(lay(&mut s, |_, _| 20), px(10_005));
        // Rows above and below it came, each 30 pixels high: it is where it was in the view.
        s.sync(&tree(&list(2, (1, 0), 1000, 480..520)), &NONE, true);
        assert_eq!(lay(&mut s, |_, _| 30), px(10_005 + 15 * 10));
        // And stays there when they are drawn again, or go.
        assert_eq!(lay(&mut s, |_, _| 30), px(10_155));
        s.sync(&tree(&list(2, (1, 0), 1000, 500..530)), &NONE, true);
        assert_eq!(lay(&mut s, |_, _| 30), px(10_155));
        // At its very top the page stays at its top.
        s.key(Key::Start, &page);
        s.sync(&tree(&list(2, (1, 0), 1000, 0..40)), &NONE, true);
        assert_eq!(lay(&mut s, |_, _| 60), px(0));
        // Below the list what is there stays too.
        s.key(Key::End, &page);
        let end = s.offset(AreaId::Page);
        s.sync(&tree(&list(2, (1, 0), 1000, 100..140)), &NONE, true);
        assert_eq!(lay(&mut s, |_, _| 25), end + px(40 * 5));
    }

    #[test]
    fn a_page_at_its_top_shows_what_comes_above_its_list() {
        let mut s = Scrolls::new();
        s.sync(&tree(&list(2, (1, 0), 1000, 0..40)), &NONE, true);
        // The list is the first thing of the page; then a line of text comes before it.
        for top in [0, 30] {
            s.listed(id(2), px(top), (0..40).map(|r| (r, px(20))));
            assert_eq!(s.laid(AreaId::Page, VIEW, px(top + 20_000)), px(0));
        }
        // Not so once the user is in the list.
        s.wheel(&[AreaId::Page], (px(0), px(50)));
        s.listed(id(2), px(90), []);
        assert_eq!(s.laid(AreaId::Page, VIEW, px(20_090)), px(110));
    }

    #[test]
    fn a_list_that_goes_leaves_the_page_where_it_was() {
        let page = [AreaId::Page];
        let mut s = Scrolls::new();
        let two = list(2, (1, 0), 100, 0..40) + &list(3, (1, 1), 100, 0..40);
        s.sync(&tree(&two), &NONE, true);
        lay(&mut s, |_, _| 20);
        s.wheel(&page, (px(0), px(2_500)));
        lay(&mut s, |_, _| 20);
        // The second list, where the view begins, is gone.
        s.sync(&tree(&list(2, (1, 0), 1000, 0..40)), &NONE, true);
        assert_eq!(lay(&mut s, |_, _| 20), px(2_500));
    }

    #[test]
    fn a_page_started_again_keeps_its_place_by_the_lists_id() {
        let mut s = Scrolls::new();
        s.sync(&tree(&list(2, (1, 0), 1000, 0..40)), &NONE, true);
        lay(&mut s, |_, _| 20);
        s.wheel(&[AreaId::Page], (px(0), px(5_000)));
        lay(&mut s, |_, _| 20);
        let asked = s.wanted(1000).unwrap();
        s.asked(asked.0, asked.1);
        assert_eq!(s.wanted(1000), None);
        // The same list, at another node.
        let again = list(7, (1, 0), 1000, 0..40).replace("list-7", "list-2");
        s.sync(&tree(&again), &NONE, true);
        s.restarted();
        assert_eq!(lay(&mut s, |_, _| 24), px(5_000 + 40 * 4));
        // And it is asked again: what it was asked before is gone with it.
        assert_eq!(s.wanted(1000), Some((id(7), asked.1)));
    }

    #[test]
    fn a_list_that_got_shorter_while_it_was_asked_is_asked_again() {
        let mut s = Scrolls::new();
        s.sync(&tree(&list(2, (1, 0), 1000, 0..40)), &NONE, true);
        lay(&mut s, |_, _| 20);
        s.wheel(&[AreaId::Page], (px(0), px(5_000)));
        lay(&mut s, |_, _| 20);
        let (_, asked) = s.wanted(1000).unwrap();
        s.asked(id(2), asked);
        assert_eq!(s.wanted(1000), None);
        // The page takes no question for rows it has no more, so nothing comes of that one.
        s.sync(&tree(&list(2, (1, 0), 265, 0..40)), &NONE, true);
        lay(&mut s, |_, _| 20);
        assert_eq!(s.wanted(1000), Some((id(2), rows(asked.first, 264))));
    }

    #[test]
    fn the_page_is_asked_for_the_rows_of_one_list_at_a_time() {
        let page = [AreaId::Page];
        let mut s = Scrolls::new();
        let two = list(2, (1, 0), 10, 0..5) + &list(3, (1, 1), 1000, 0..5);
        s.sync(&tree(&two), &NONE, true);
        lay(&mut s, |_, _| 20);
        // The view shows 300 pixels: up to 600 below them are needed, and up to 900 asked for.
        assert_eq!(s.wanted(1000), Some((id(2), rows(0, 9))));
        assert_eq!(s.wanted(1000), Some((id(2), rows(0, 9))));
        s.asked(id(2), rows(0, 9));
        // The second begins 300 pixels down: it is asked for what is within three views, to 1200.
        assert_eq!(s.wanted(1000), Some((id(3), rows(0, 44))));
        s.asked(id(3), rows(0, 44));
        assert_eq!(s.wanted(1000), None);
        // The answer to the first came; the user goes on before the second's.
        s.sync(
            &tree(&(list(2, (1, 0), 10, 0..10) + &list(3, (1, 1), 1000, 0..5))),
            &NONE,
            true,
        );
        lay(&mut s, |_, _| 20);
        assert_eq!(s.wanted(1000), None);
        s.wheel(&page, (px(0), px(2_300)));
        lay(&mut s, |_, _| 20);
        assert_eq!(s.wanted(1000), Some((id(3), rows(55, 159))));
        // Never more than a list may hold, around the middle of the view.
        assert_eq!(s.wanted(21), Some((id(3), rows(97, 117))));
        // Nobody is asked when nothing takes it.
        s.sync(&tree(&two), &NONE, false);
        lay(&mut s, |_, _| 20);
        assert_eq!(s.wanted(1000), None);
    }

    #[test]
    fn a_list_nobody_answers_for_is_the_rows_it_holds() {
        let mut s = Scrolls::new();
        s.sync(&tree(&list(2, (1, 0), 1000, 480..520)), &NONE, true);
        assert_eq!(s.rooms(id(2)).len(), 41);
        assert_eq!(
            (s.rooms(id(2))[0], s.rooms(id(2))[40]),
            (px(9600), px(9600))
        );
        lay(&mut s, |_, _| 20);
        s.wheel(&[AreaId::Page], (px(0), px(9_845)));
        assert_eq!(lay(&mut s, |_, _| 20), px(9_845));
        // The page stopped: row 487, at the top of the view, is there still, eighth of forty.
        s.sync(&tree(&list(2, (1, 0), 1000, 480..520)), &NONE, false);
        assert_eq!(s.rooms(id(2)), []);
        assert_eq!(lay(&mut s, |_, _| 20), px(245));
        // The user scrolls what there is.
        assert!(s.key(Key::End, &[AreaId::Page]));
        assert_eq!(lay(&mut s, |_, _| 20), px(700));
        assert_eq!(lay(&mut s, |_, _| 20), px(700));
    }

    #[test]
    fn the_history_keeps_the_row_the_user_left() {
        let page = [AreaId::Page];
        let mut s = Scrolls::new();
        let two = |first: std::ops::Range<u32>, second: std::ops::Range<u32>| {
            tree(&(list(2, (1, 0), 100, first) + &list(3, (1, 1), 1000, second)))
        };
        s.sync(&two(0..40, 0..40), &NONE, true);
        lay(&mut s, |_, _| 20);
        // Above the lists, a number of pixels.
        s.wheel(&page, (px(0), px(60)));
        assert_eq!((s.anchor().block, s.anchor().offset), (0, px(60)));
        // Row 200 of the second, whose rows come after the first's hundred and its end.
        s.wheel(&page, (px(0), px(2_040 + 200 * 20 + 7)));
        lay(&mut s, |_, _| 20);
        let kept = s.anchor();
        assert_eq!((kept.block, kept.offset), (1 + 101 + 200, px(7)));
        // The page is there again, holds other rows, and they are higher.
        let mut again = Scrolls::new();
        again.restore(kept);
        again.sync(&Tree::new(), &NONE, true);
        again.sync(&two(0..10, 190..230), &NONE, true);
        let at = lay(&mut again, |_, _| 30);
        assert_eq!(at, px(100 + 90 * 20 + 10 * 30 + 190 * 20 + 10 * 30 + 7));
        assert_eq!(again.anchor(), kept);
        // Its lists are shorter now: it is after the last row there is.
        let mut short = Scrolls::new();
        short.restore(kept);
        short.sync(&tree(&list(2, (1, 0), 100, 0..40)), &NONE, true);
        assert_eq!(lay(&mut short, |_, _| 20), px(1_900));
        // It has none.
        let mut none = Scrolls::new();
        none.restore(kept);
        none.sync(&tree(""), &NONE, true);
        assert_eq!(none.laid(AreaId::Page, VIEW, px(2_000)), px(0));
        // The rows of a list in a row are not counted: they come and go with that row.
        let mut nested = Scrolls::new();
        nested.restore(kept);
        let inner = list(4, (2001, 0), 500, 0..5);
        let ops = list(2, (1, 0), 100, 0..40) + &inner + &list(3, (1, 1), 1000, 190..230);
        nested.sync(&tree(&ops), &NONE, true);
        for (list, top) in [(2, 100), (4, 120), (3, 12_100)] {
            nested.listed(id(list), px(top), []);
        }
        let at = nested.laid(AreaId::Page, VIEW, px(40_000));
        assert_eq!(at, px(12_100 + 200 * 20 + 7));
        assert_eq!(nested.anchor(), kept);
        // Between the lists, and after a list: the end of one, and how far below it.
        s.key(Key::Start, &page);
        s.wheel(&page, (px(0), px(100 + 100 * 20 + 1000 * 20 - 230)));
        assert_eq!(s.anchor().block, 1 + 101 + 988);
    }

    #[test]
    fn a_hidden_list_needs_no_rows_and_no_place_is_in_it() {
        let page = [AreaId::Page];
        let mut s = Scrolls::new();
        let tree = tree(&(list(2, (1, 0), 1000, 0..40) + &list(3, (1, 1), 1000, 0..5)));
        s.sync(&tree, &NONE, true);
        lay(&mut s, |_, _| 20);
        s.wheel(&page, (px(0), px(10_000)));
        lay(&mut s, |_, _| 20);
        assert_eq!(s.anchor().block, 1 + 495);
        assert_eq!(s.wanted(1000), Some((id(2), rows(450, 554))));

        // The view is as far down as it was, and the list that is there now is asked for.
        let hidden = BTreeSet::from([id(2)]);
        s.sync(&tree, &hidden, true);
        assert_eq!(lay(&mut s, |_, _| 20), px(10_000));
        assert_eq!(s.wanted(1000), Some((id(3), rows(450, 554))));
        // What the history keeps is told from the rows of every list, as before.
        assert_eq!(s.anchor().block, 1 + 1001 + 495);
        s.wheel(&page, (px(0), px(20)));
        assert_eq!(s.anchor().block, 1 + 1001 + 496);
        // The other way round, with rows that turn out higher.
        s.sync(&tree, &BTreeSet::from([id(3)]), true);
        lay(&mut s, |_, _| 20);
        assert_eq!(s.anchor().block, 1 + 496);
        let taller = list(2, (1, 0), 1000, 486..526) + &list(3, (1, 1), 1000, 0..5);
        s.sync(&self::tree(&taller), &BTreeSet::from([id(3)]), true);
        assert_eq!(lay(&mut s, |_, _| 30), px(10_020 + 10 * 10));
        s.sync(&tree, &hidden, true);
        assert_eq!(lay(&mut s, |_, _| 20), px(10_120));
        s.wheel(&page, (px(0), px(-100)));
        assert_eq!(s.anchor().block, 1 + 1001 + 496);

        // It shows again, above what the user reads now.
        s.sync(&tree, &NONE, true);
        assert_eq!(s.anchor().block, 1 + 1001 + 496);
        let at = lay(&mut s, |_, _| 20);
        assert_eq!(s.anchor().block, 1 + 1001 + 496);

        // The page closes it and makes it shorter: the view does not go up with its end.
        let shorter = list(2, (1, 0), 1000, 0..40) + &list(3, (1, 1), 10, 0..10);
        s.sync(&self::tree(&shorter), &BTreeSet::from([id(3)]), true);
        assert_eq!(s.offset(AreaId::Page), at);
    }

    #[test]
    fn a_hidden_container_stays_where_it_is_scrolled_to() {
        let ops =
            String::from("create 2 scroll fallback=box\nset 2 max_height=100px\ninsert 1 0 2\n")
                + &list(3, (2, 0), 1000, 0..5);
        let tree = tree(&ops);
        let mut s = Scrolls::new();
        let inner = AreaId::Node(id(2));
        let lay = |s: &mut Scrolls, content| {
            s.listed(id(3), px(0), (0..5).map(|r| (r, px(20))));
            s.laid(inner, rect(0, 60, 400, 100), px(content))
        };
        s.sync(&tree, &NONE, true);
        s.laid(AreaId::Page, VIEW, px(2000));
        lay(&mut s, 20_000);
        s.wheel(&[inner], (px(0), px(1_000)));
        assert_eq!(s.wanted(1000), Some((id(3), rows(35, 69))));
        // Its list is hidden with it.
        s.sync(&tree, &BTreeSet::from([id(2)]), true);
        assert_eq!(s.wanted(1000), None);
        s.sync(&tree, &NONE, true);
        assert_eq!(lay(&mut s, 20_000), px(1_000));
        assert_eq!(s.wanted(1000), Some((id(3), rows(35, 69))));
        // The list alone: the container shows what else is in it.
        s.sync(&tree, &BTreeSet::from([id(3)]), true);
        assert_eq!(s.wanted(1000), None);
        assert_eq!(
            s.laid(inner, rect(0, 60, 400, 100), px(1_050)),
            px(950),
            "at its end"
        );
        s.sync(&tree, &NONE, true);
        assert_eq!(lay(&mut s, 20_000), px(950));
    }

    #[test]
    fn a_hidden_row_has_no_height() {
        let tree = tree(&list(2, (1, 0), 1000, 0..40));
        let mut s = Scrolls::new();
        s.sync(&tree, &NONE, true);
        lay(&mut s, |_, _| 20);
        // Row 30 is at the top of the view.
        s.wheel(&[AreaId::Page], (px(0), px(700)));
        assert_eq!(lay(&mut s, |_, _| 20), px(700));
        s.sync(&tree, &BTreeSet::from([id(2005)]), true);
        assert_eq!(lay_without(&mut s, &[5], |_, _| 20), px(680));
        assert_eq!((s.anchor().block, s.anchor().offset), (1 + 30, px(0)));
        s.sync(&tree, &NONE, true);
        assert_eq!(lay(&mut s, |_, _| 20), px(700));
    }

    #[test]
    fn a_page_gone_back_to_with_a_list_closed_is_near_where_it_was_left() {
        let tree = tree(&(list(2, (1, 0), 100, 0..5) + &list(3, (1, 1), 100, 0..5)));
        let left_at = |row: usize| ScrollAnchor {
            block: 1 + row,
            offset: px(7),
        };
        // A row of the second list is there, whatever is above it. One of a list that is closed
        // is not: the end of the list above it is, or else the top.
        for (block, hidden, at) in [
            (left_at(101 + 50), 2, 100 + 50 * 20 + 7),
            (left_at(101 + 50), 3, 100 + 100 * 20 - 300 + 100),
            (left_at(50), 2, 0),
        ] {
            let mut s = Scrolls::new();
            s.restore(block);
            s.sync(&tree, &BTreeSet::from([id(hidden)]), true);
            assert_eq!(lay(&mut s, |_, _| 20), px(at), "{block:?} without {hidden}");
        }
        // Past the rows of every list, which are fewer now: at the end of the last that shows.
        let mut s = Scrolls::new();
        s.restore(left_at(500));
        s.sync(&tree, &BTreeSet::from([id(3)]), true);
        s.listed(id(2), px(100), (0..5).map(|r| (r, px(20))));
        assert_eq!(s.laid(AreaId::Page, VIEW, px(10_000)), px(100 + 100 * 20));
    }

    #[test]
    fn a_page_gone_back_to_is_in_its_row_once_that_was_drawn() {
        // Row 67 is higher than its list says, and the view began far down in it.
        let tall = |_, row| if row == 67 { 62 } else { 20 };
        let there = px(100 + 67 * 20 + 52);
        let kept = ScrollAnchor {
            block: 1 + 67,
            offset: px(52),
        };
        let restored = || {
            let mut s = Scrolls::new();
            s.restore(kept);
            s.sync(&tree(&list(2, (1, 0), 1000, 0..40)), &NONE, true);
            s
        };
        let mut s = restored();
        // Its rows are asked for from where it is thought to be.
        let near = lay(&mut s, tall);
        assert_eq!(near, px(100 + 68 * 20) - Lu(1));
        assert_eq!(s.anchor(), kept);
        assert_eq!(s.wanted(1000), Some((id(2), rows(22, 127))));
        s.sync(&tree(&list(2, (1, 0), 1000, 22..128)), &NONE, true);
        for _ in 0..2 {
            assert_eq!(lay(&mut s, tall), there);
            assert_eq!(s.anchor(), kept);
        }
        // From then on that is a place as any other: what comes above it moves nothing.
        assert_eq!(lay(&mut s, |list, row| tall(list, row) + 1), there + px(45));
        s.sync(
            &tree(&list(2, (1, 0), 1000, 22..128)),
            &BTreeSet::from([id(2067)]),
            true,
        );
        lay_without(&mut s, &[67], |_, _| 20);
        assert_ne!(s.anchor(), kept);

        // One that scrolls before its row came is where that brought them.
        let mut s = restored();
        lay(&mut s, tall);
        assert!(s.wheel(&[AreaId::Page], (px(0), px(-100))));
        let user = s.anchor();
        s.sync(&tree(&list(2, (1, 0), 1000, 22..128)), &NONE, true);
        assert_eq!(lay(&mut s, tall), near - px(100));
        assert_eq!(s.anchor(), user);
    }

    #[test]
    fn a_page_gone_back_to_waits_for_its_list_and_for_what_answers_for_that() {
        let kept = ScrollAnchor {
            block: 1 + 500,
            offset: px(7),
        };
        let rows_there = tree(&list(2, (1, 0), 1000, 490..530));
        let mut s = Scrolls::new();
        s.restore(kept);
        // There is no list at first, then one that is short, then one nobody answers for.
        let first = tree(&list(2, (1, 0), 1000, 0..40));
        for (now, live) in [
            (&tree(""), true),
            (&tree(&list(2, (1, 0), 100, 0..40)), true),
            (&first, false),
            (&first, true),
            (&rows_there, false),
        ] {
            s.sync(now, &NONE, live);
            lay(&mut s, |_, _| 20);
            assert_eq!(s.anchor(), kept);
        }
        s.sync(&rows_there, &NONE, true);
        assert_eq!(lay(&mut s, |_, _| 20), px(100 + 500 * 20 + 7));
        assert_eq!(s.anchor(), kept);
        // It is a row now, and not a number that is counted through what is before it.
        let two = list(3, (1, 0), 10, 0..10) + &list(2, (1, 1), 1000, 490..530);
        s.sync(&tree(&two), &NONE, true);
        assert_eq!(lay(&mut s, |_, _| 20), px(100 + 200 + 500 * 20 + 7));
        assert_eq!(s.anchor().block, 1 + 11 + 500);
    }

    #[test]
    fn a_row_that_is_not_as_high_as_it_was_has_the_page_at_its_end_until_it_is() {
        let kept = ScrollAnchor {
            block: 1 + 5,
            offset: px(52),
        };
        let mut s = Scrolls::new();
        s.restore(kept);
        s.sync(&tree(&list(2, (1, 0), 1000, 0..40)), &NONE, true);
        // A picture in it is not there yet.
        assert_eq!(lay(&mut s, |_, _| 30), px(100 + 6 * 30) - Lu(1));
        assert_eq!(s.anchor(), kept);
        let with = |_, row| if row == 5 { 62 } else { 30 };
        assert_eq!(lay(&mut s, with), px(100 + 5 * 30 + 52));
        assert_eq!(s.anchor(), kept);

        // As high as its list says it would do, but that is not known before it is drawn.
        let kept = ScrollAnchor {
            block: 1 + 500,
            offset: px(15),
        };
        let mut s = Scrolls::new();
        s.restore(kept);
        s.sync(&tree(&list(2, (1, 0), 1000, 0..40)), &NONE, true);
        assert_eq!(lay(&mut s, |_, _| 20), px(100 + 500 * 20 + 15));
        s.sync(&tree(&list(2, (1, 0), 1000, 500..530)), &NONE, true);
        assert_eq!(lay(&mut s, |_, _| 10), px(100 + 501 * 20 - 10) - Lu(1));
        assert_eq!(lay(&mut s, |_, _| 20), px(100 + 500 * 20 + 15));
    }

    #[test]
    fn a_row_near_the_end_of_a_page_waits_for_what_comes_below_it() {
        let kept = ScrollAnchor {
            block: 1 + 95,
            offset: px(7),
        };
        let mut s = Scrolls::new();
        s.restore(kept);
        s.sync(&tree(&list(2, (1, 0), 100, 0..100)), &NONE, true);
        for (content, at) in [(2_200, 1_900), (3_000, 100 + 95 * 20 + 7)] {
            s.listed(id(2), px(100), (0..100).map(|r| (r, px(20))));
            assert_eq!(s.laid(AreaId::Page, VIEW, px(content)), px(at));
            assert_eq!(s.anchor(), kept);
        }
    }

    #[test]
    fn a_list_that_was_closed_moves_nothing_as_it_is_opened() {
        let tree = tree(&(list(2, (1, 0), 100, 0..100) + &list(3, (1, 1), 100, 0..100)));
        let mut s = Scrolls::new();
        s.restore(ScrollAnchor {
            block: 1 + 101 + 50,
            offset: px(7),
        });
        s.sync(&tree, &BTreeSet::from([id(3)]), true);
        let at = lay(&mut s, |_, _| 20);
        assert_eq!(at, px(100 + 100 * 20 - 300 + 100));
        s.sync(&tree, &NONE, true);
        assert_eq!(lay(&mut s, |_, _| 20), at);
    }

    #[test]
    fn a_container_scrolls_first_and_then_what_is_around_it() {
        let mut s = Scrolls::new();
        let ops = "create 2 scroll fallback=box\nset 2 key=\"a\" max_height=100px\ninsert 1 0 2\n\
                   create 3 scroll fallback=box\nset 3 key=\"b\" scroll_axis=horizontal\n\
                   insert 2 0 3\n";
        s.sync(&tree(ops), &NONE, true);
        let (up, side) = (AreaId::Node(id(2)), AreaId::Node(id(3)));
        let over = [side, up, AreaId::Page];
        let lay = |s: &mut Scrolls| {
            s.laid(AreaId::Page, VIEW, px(1000));
            s.laid(up, rect(10, 60, 200, 100), px(150));
            s.laid(side, rect(10, 60, 200, 50), px(300));
        };
        lay(&mut s);
        assert!(s.wheel(&over, (px(30), px(30))));
        let at = |s: &Scrolls| (s.offset(side), s.offset(up), s.offset(AreaId::Page));
        assert_eq!(at(&s), (px(30), px(30), px(0)));
        // To its end; then the page goes on. Nothing around it scrolls sideways.
        assert!(s.wheel(&over, (px(100), px(100))));
        assert_eq!(at(&s), (px(100), px(50), px(0)));
        assert!(s.wheel(&over, (px(100), px(100))));
        assert_eq!(at(&s), (px(100), px(50), px(100)));
        assert!(!s.wheel(&over, (px(100), px(0))));
        // The keys too, from where the focus is.
        assert!(s.key(Key::LineUp, &over));
        assert_eq!(at(&s), (px(100), px(26), px(100)));
        assert!(s.key(Key::Start, &over));
        assert!(s.key(Key::Start, &over));
        assert_eq!(at(&s), (px(100), px(0), px(0)));
        // What gets the focus is brought into view in each: this is to the right of what the
        // innermost shows, and below what the one around it does.
        s.wheel(&[side], (px(-100), px(0)));
        s.wheel(&[AreaId::Page], (px(0), px(40)));
        lay(&mut s);
        assert!(s.reveal(rect(270, 120, 40, 50), &over));
        assert_eq!(at(&s), (px(100), px(10) + AROUND, px(40)));
        assert!(!s.reveal(rect(100, 80, 40, 30), &over));
        // The page brings into view the place a container brought it to.
        s.laid(up, rect(10, 300, 200, 100), px(150));
        s.key(Key::Start, &[up]);
        assert!(s.reveal(rect(20, 400, 40, 20), &[up, AreaId::Page]));
        assert_eq!(s.offset(up), px(20) + AROUND);
        assert_eq!(s.offset(AreaId::Page), px(40 + 50));
        s.key(Key::Start, &[up]);
        s.key(Key::Start, &[AreaId::Page]);
        // The page is drawn again: each is where it was, and at its node or its author's id.
        lay(&mut s);
        assert_eq!(at(&s), (px(100), px(0), px(0)));
        let again = ops
            .replace("create 3", "create 9")
            .replace("set 3", "set 9")
            .replace("insert 2 0 3", "insert 2 0 9");
        s.sync(&tree(&again), &NONE, true);
        assert_eq!(s.offset(side), px(0));
        assert_eq!(s.offset(AreaId::Node(id(9))), px(100));
        // One that scrolls the other way now begins there.
        s.sync(&tree(&again.replace("horizontal", "vertical")), &NONE, true);
        s.laid(AreaId::Node(id(9)), rect(10, 60, 200, 50), px(300));
        assert_eq!(s.offset(AreaId::Node(id(9))), px(0));
    }

    /// A page area at (0, 50) with 300 pixels to see, and in it a container that scrolls up and down, at
    /// 100 with 100 pixels, and one from side to side, at (10, 220) with 200.
    fn areas() -> (Scrolls, AreaId, AreaId) {
        let mut s = Scrolls::new();
        let ops = "create 2 scroll fallback=box\nset 2 max_height=100px\ninsert 1 0 2\n\
                   create 3 scroll fallback=box\nset 3 scroll_axis=horizontal\ninsert 1 1 3\n";
        s.sync(&tree(ops), &NONE, true);
        let (up, side) = (AreaId::Node(id(2)), AreaId::Node(id(3)));
        s.laid(AreaId::Page, rect(0, 50, 400, 300), px(1000));
        s.laid(up, rect(10, 100, 200, 100), px(500));
        s.laid(side, rect(10, 220, 200, 50), px(500));
        (s, up, side)
    }

    #[test]
    fn the_lines_ahead_of_the_reader_begin_in_the_view_or_below() {
        let (s, up, side) = areas();
        let page = [AreaId::Page];
        // Above the view, and ending where that begins.
        assert_eq!(s.ahead(rect(10, -40, 50, 20), &page), None);
        assert_eq!(s.ahead(rect(10, 30, 50, 20), &page), None);
        // Begun above it: from where the view begins, but for what is lost in rounding.
        let view = px(50) - ROUNDED;
        assert_eq!(s.ahead(rect(10, 31, 50, 200), &page), Some(view));
        assert_eq!(s.ahead(rect(10, 50, 50, 20), &page), Some(px(50)));
        assert_eq!(s.ahead(rect(10, 5000, 50, 20), &page), Some(px(5000)));
        // In a container too, where that is in view itself.
        let within = [up, AreaId::Page];
        assert_eq!(s.ahead(rect(10, 70, 50, 20), &within), None);
        let view = px(100) - ROUNDED;
        assert_eq!(s.ahead(rect(10, 70, 50, 200), &within), Some(view));
        // The page went past one that its container has not come to yet.
        assert_eq!(s.ahead(rect(10, 20, 50, 20), &within), None);
        // One that is cut from side to side begins where it does.
        let within = [side, AreaId::Page];
        assert_eq!(s.ahead(rect(-60, 230, 60, 20), &within), None);
        assert_eq!(s.ahead(rect(-60, 230, 80, 20), &within), Some(px(230)));
    }

    #[test]
    fn what_shows_does_so_in_every_area_it_is_in() {
        let (s, up, side) = areas();
        let page = [AreaId::Page];
        assert!(s.shows(rect(10, 50, 50, 20), &page));
        assert!(s.shows(rect(10, 330, 50, 20), &page));
        assert!(!s.shows(rect(10, 45, 50, 20), &page));
        assert!(!s.shows(rect(10, 335, 50, 20), &page));
        assert!(!s.shows(rect(10, 45, 50, 400), &page));
        assert!(!s.shows(rect(10, 190, 50, 20), &[up, AreaId::Page]));
        assert!(s.shows(rect(10, 230, 50, 20), &[side, AreaId::Page]));
        assert!(!s.shows(rect(190, 230, 50, 20), &[side, AreaId::Page]));
    }

    #[test]
    fn a_list_in_a_container_needs_only_what_shows_through_it_and_the_page() {
        let mut s = Scrolls::new();
        let ops =
            String::from("create 2 scroll fallback=box\nset 2 max_height=100px\ninsert 1 0 2\n")
                + &list(3, (2, 0), 1000, 0..5);
        s.sync(&tree(&ops), &NONE, true);
        let inner = AreaId::Node(id(2));
        assert_eq!(s.lists_of(AreaId::Page), []);
        assert_eq!(s.lists_of(inner), [id(3)]);
        let lay = |s: &mut Scrolls, y: i64| {
            s.laid(AreaId::Page, VIEW, px(2000));
            s.listed(id(3), px(0), (0..5).map(|r| (r, px(20))));
            s.laid(inner, rect(0, y, 400, 100), px(20_000));
        };
        // In view: a hundred pixels of it show, and three hundred more are asked for.
        lay(&mut s, 60);
        assert_eq!(s.wanted(1000), Some((id(3), rows(0, 19))));
        // Below what the page shows.
        lay(&mut s, 400);
        assert_eq!(s.wanted(1000), None);
        // Its place is its container's, and the page's history says nothing of it.
        lay(&mut s, 60);
        s.wheel(&[inner, AreaId::Page], (px(0), px(1_000)));
        lay(&mut s, 60);
        assert_eq!((s.offset(inner), s.anchor().block), (px(1_000), 0));
        assert_eq!(s.wanted(1000), Some((id(3), rows(35, 69))));
    }

    fn rows(first: u32, last: u32) -> RowRange {
        RowRange { first, last }
    }
}
