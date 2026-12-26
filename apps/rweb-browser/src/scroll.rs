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
//! # Another size of the text
//!
//! All of an interactive page is as much larger as its text is ([`TextSize`]). What is kept from one size to
//! the next, a place and the heights of rows, is in the page's own lengths: those it has at 100 percent.
//! What the window says and is told is in those of the window, and so is what the user does: a turn of the
//! wheel or a press of a key moves as far at each size.
//!
//! The lines of a text break elsewhere when it gets another size, so the same offset is not the same place.
//! The reader of each area that scrolls up and down is at the first line in its view, whichever text of it
//! that is, or where none begins there at the part of a picture that is ([`Scrolls::drew`], [`Spot`]). At
//! another size the line with the first byte of that begins at the same height, and so does that part of the
//! picture ([`Scrolls::wanted_spots`], [`Scrolls::put`]). An area without any, as one that scrolls from side to
//! side, is as far into its content as it was.
//!
//! A line may begin before the byte, and there can be too little to scroll, so their readers are held at it
//! while they do not move: then several changes are one, and a size that comes back shows what it showed.
//! What is at its top stays there, unless what is around it has gone on to a line further down in it: a
//! container is not as much higher as its text is longer, and that line is to be seen in it. So it is when a
//! page is gone back to ([`Scrolls::read_in`]).
//!
//! Nothing here knows a window: the window gives sizes and what the user did, and draws at the
//! offset it gets back.

use std::collections::BTreeSet;
use std::ops::Range;

use rweb_flow::fenwick::ScrollAnchor;
use rweb_flow::text::TextLayout;
use rweb_flow::units::{Lu, Rect};
use rweb_view::behaviour;
use rweb_view::list::{Landmark, ListRows, Seen, UNITS, landmark};
use rweb_view::overlay::OverlayKind;
use rweb_view::vocab::ScrollAxis;
use rweb_view::{Element, NodeId, RowRange, Tree};

use crate::kept::Kept;
use crate::text_size::TextSize;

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

/// The lines of a text as a frame lays it out. Heights are below the top of the text.
pub trait TextLines {
    /// The first line that begins at height `y` or below: the byte of the text it begins with, and where it
    /// begins.
    fn first_from(&self, y: Lu) -> Option<(usize, Lu)>;

    /// Between which heights the line is that has byte `byte` of the text.
    fn line_with(&self, byte: usize) -> Option<Range<Lu>>;
}

impl TextLines for TextLayout {
    fn first_from(&self, y: Lu) -> Option<(usize, Lu)> {
        let (byte, y) = self.line_below(y)?;
        Some((byte as usize, y))
    }

    fn line_with(&self, byte: usize) -> Option<Range<Lu>> {
        Self::line_with(self, u32::try_from(byte).ok()?)
    }
}

/// A place in what a node draws, however large that is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum At {
    /// The line of its text that has this byte, with which it began when it was read.
    Line(usize),
    /// So much of its height, of so much in all.
    Part(Lu, Lu),
}

impl At {
    /// Between which heights it is in what is `height` high now and has these `lines`, if it is a text. A part
    /// of the height is one height.
    pub fn within(self, height: Lu, lines: Option<&dyn TextLines>) -> Option<Range<Lu>> {
        match self {
            Self::Line(byte) => lines?.line_with(byte),
            Self::Part(part, of) => {
                let y = height.scale(part.0, of.0);
                Some(y..y)
            }
        }
    }
}

/// What the reader of an area is at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spot {
    /// The node that draws the text or the picture.
    pub node: NodeId,
    /// Where in that it is.
    pub at: At,
    /// How far below the top of the area's view it is, in the window.
    pub y: Lu,
}

impl Spot {
    /// Whether it is where `other` is, which may be in another area.
    fn is(&self, other: &Self) -> bool {
        (self.node, self.at) == (other.node, other.at)
    }

    /// Which of several is the first for who reads the area, the least: a line is before what is none, and else
    /// the higher one is.
    fn order(&self) -> (bool, Lu) {
        (matches!(self.at, At::Part(..)), self.y)
    }
}

/// Where the reader of an area was when its text got another size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Reader {
    /// How large the text was then. `None`: they came back to the page, whose history does not say that this
    /// was the place.
    size: Option<TextSize>,
    /// Where the area was scrolled to.
    place: Place,
    /// What they were at. By `None` it is known by the place alone.
    spot: Option<Spot>,
}

/// What an area goes on showing while its text gets other sizes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Keeps {
    /// Nothing: the reader is at what is in view.
    #[default]
    Nothing,
    /// The next layout is to have them there again.
    Wants(Reader),
    /// A layout has, as near to that as the area scrolls. It counts as long as the frames leave it so.
    Held {
        reader: Reader,
        /// Where that had what they are at, below the top of the view. Of who is at nothing, where it had the
        /// area ([`Area::at`]).
        put: Lu,
        /// Where the last frame had that.
        now: Option<Lu>,
    },
}

/// Where an area is scrolled to: the one representation of it. In the page's own lengths.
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
    /// The offset last worked out from its place, in the page's own lengths: where it stays when its place
    /// is in a list that is gone.
    at: Lu,
    /// What its reader is at, by the last frame that drew it: the first line that begins in its view, or else
    /// the part of a picture that is there. `true`: the areas around it show that too.
    first: Option<(bool, Spot)>,
    keeps: Keeps,
    /// How many others it is in.
    depth: usize,
    /// It shows, as far as disclosures go.
    shown: bool,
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
            first: None,
            keeps: Keeps::Nothing,
            depth: 0,
            shown: true,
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

    /// The frame that is made draws `spot` in its view, which may be the first there so far. What is `in_sight`
    /// in the areas around it is before what is not.
    fn sees(&mut self, in_sight: bool, spot: Spot) {
        let order = |(in_sight, spot): (bool, Spot)| (!in_sight, spot.order());
        let seen = (in_sight, spot);
        if self.first.is_none_or(|first| order(seen) < order(first)) {
            self.first = Some(seen);
        }
    }

    /// What its reader is at.
    fn reads(&self) -> Option<Spot> {
        self.first.map(|(_, spot)| spot)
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
    /// Where it begins in the content of the area it scrolls with, by the last layout, in the page's own
    /// lengths.
    top: Lu,
}

/// Where a page and its scroll containers are scrolled to, and its long lists. See the module
/// documentation.
#[derive(Clone, Debug)]
pub struct Scrolls {
    /// How large its texts are.
    size: TextSize,
    page: Area,
    boxes: Kept<Area>,
    lists: Kept<List>,
    /// Whether the page takes what the user does, and so answers for the rows its lists do not
    /// hold.
    live: bool,
    /// The page waits for the line its reader left it at ([`Scrolls::restore_spot`]).
    awaits_spot: bool,
}

impl Default for Scrolls {
    fn default() -> Self {
        Self::new()
    }
}

impl Scrolls {
    /// A page at its top, that was not laid out yet, with texts as large as by themselves.
    pub fn new() -> Self {
        Self {
            size: TextSize::NORMAL,
            page: Area::new(Axis::Vertical),
            boxes: Kept::default(),
            lists: Kept::default(),
            live: true,
            awaits_spot: false,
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

    /// The reader of the page was at `spot` when its texts had another size, and is to be there again: with the
    /// first layout that has it, and enough below it. A page may get its texts only after it started, or end too
    /// soon at this size, so that can be a later one, or one at another size. Until then the page is as near to
    /// that as it can be, unless the user does something with it. So it is in each container that the line is
    /// in ([`Scrolls::read_in`]). Told after the page was restored.
    pub fn restore_spot(&mut self, spot: Spot) {
        self.page.keeps = Keeps::Wants(Reader {
            size: None,
            place: self.page.place,
            spot: Some(spot),
        });
        self.awaits_spot = true;
    }

    /// Whether the page waits for the line that [`Scrolls::restore_spot`] told of.
    pub fn awaits_spot(&self) -> bool {
        self.awaits_spot
    }

    /// Whether it waits for that line alone, and is by its place where its reader left it.
    pub fn is_there_without_spot(&self) -> bool {
        self.awaits_spot && !matches!(self.page.place, Place::Kept(_))
    }

    /// Whether the page is still on its way to where its reader left it, by the place or by the line.
    pub fn is_on_its_way(&self) -> bool {
        self.awaits_spot || matches!(self.page.place, Place::Kept(_))
    }

    /// Where the page is scrolled to, as its history entry keeps it: block 0 is the top of the
    /// page, and the blocks after it are the rows of its lists (those in no other list) one after
    /// another, with the end of each list after its last row. So the user comes back to the row
    /// they left, whatever is above it. It is in the page's own lengths. Of a page that is not yet where the
    /// user left it that is the place it was left at.
    pub fn anchor(&self) -> ScrollAnchor {
        if let Place::Kept(anchor) = self.page.place {
            return anchor;
        }
        let at = self.page_length(AreaId::Page, self.offset(AreaId::Page));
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
    /// and there is enough below it. In the page's own lengths.
    fn find(&self, anchor: ScrollAnchor) -> (Lu, bool) {
        let end = self.size.in_page(self.page.end());
        let has = |at| at <= end;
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
            let depth_in = inside
                .iter()
                .filter(|(_, i)| !matches!(i, In::List))
                .count()
                + 1;
            match n.kind().drawn() {
                Some(Element::Scroll) => {
                    let axis = axis(p.scroll_axis());
                    boxes.push((id, p.key(), axis, (depth_in, shown)));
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
                    boxes.push((id, p.key(), Axis::Vertical, (depth_in, shown)));
                    inside.push((depth, In::Over(id)));
                }
                _ => {}
            }
        }
        self.boxes
            .sync(boxes.iter().map(|(id, key, ..)| (*id, *key)), |_| {
                Area::new(Axis::Vertical)
            });
        for (id, _, axis, (depth, shown)) in boxes {
            if let Some(area) = self.boxes.get_mut(id) {
                area.lists.clear();
                if area.axis != axis {
                    *area = Area::new(axis);
                }
                (area.depth, area.shown) = (depth, shown);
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
        let boxes = self.boxes.iter_mut().map(|(_, area)| area);
        for area in boxes.chain([&mut self.page]) {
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

    /// The page was started again: it knows of nothing its lists asked for, and any of its nodes may be
    /// another one now.
    pub fn restarted(&mut self) {
        for (_, list) in self.lists.iter_mut() {
            list.rows.restarted();
        }
        for area in self.areas_mut() {
            (area.first, area.keeps) = (None, Keeps::Nothing);
        }
        self.awaits_spot = false;
    }

    /// The page, and what scrolls in it.
    fn areas_mut(&mut self) -> impl Iterator<Item = &mut Area> {
        let boxes = self.boxes.iter_mut().map(|(_, area)| area);
        boxes.chain([&mut self.page])
    }

    /// The same, which they are.
    fn areas(&self) -> impl Iterator<Item = (AreaId, &Area)> {
        let boxes = self.boxes.iter();
        let boxes = boxes.map(|(node, area)| (AreaId::Node(node), area));
        boxes.chain([(AreaId::Page, &self.page)])
    }

    // --- Another size of the text ------------------------------------------------------------

    /// The texts of the page are `size` large from the next layout on. That has each area where its reader
    /// is: at what they were at ([`Scrolls::wanted_spots`]), or where that is nothing as far into it as before.
    pub fn resize(&mut self, size: TextSize) {
        if self.size == size {
            return;
        }
        let mut areas: Vec<_> = self.areas().map(|(id, a)| (a.depth, id)).collect();
        areas.sort();
        // What the readers of those before are at.
        let mut read = Vec::new();
        for (_, id) in areas {
            let reader = self.reader_within(id, &read);
            read.extend(reader.and_then(|reader| reader.spot));
            if let Some(area) = self.area_mut(id) {
                area.keeps = reader.map_or(Keeps::Nothing, Keeps::Wants);
                area.place = reader.map_or(area.place, |reader| reader.place);
            }
        }
        self.size = size;
    }

    /// How large the texts of the page are.
    pub fn text_size(&self) -> TextSize {
        self.size
    }

    /// What the reader of `area` is at: what they are held at, or else the first in view. `None` at the top,
    /// and where there is nothing in view that is known.
    pub fn spot(&self, area: AreaId) -> Option<Spot> {
        self.reader(area)?.spot
    }

    /// Where the reader of `area` is, if it has to be brought there again at another size.
    fn reader(&self, area: AreaId) -> Option<Reader> {
        let a = self.area(area)?;
        match a.keeps {
            Keeps::Wants(reader) => Some(reader),
            Keeps::Held {
                reader,
                put,
                now: Some(now),
            } if now >= put - ROUNDED && now <= put + ROUNDED => Some(reader),
            _ => (self.offset(area) > Lu::ZERO).then_some(Reader {
                size: Some(self.size),
                place: a.place,
                // On its way to the place it was left at, that is what it goes on to.
                spot: a.reads().filter(|_| !matches!(a.place, Place::Kept(_))),
            }),
        }
    }

    /// The same, where the readers of the areas around it are at `read`: who is at a line of theirs that is in
    /// this one reads this one there, also where it is at its top, or held at another line of its own.
    fn reader_within(&self, area: AreaId, read: &[Spot]) -> Option<Reader> {
        let is_read = |spot: &Spot| read.iter().any(|read| read.is(spot));
        let own = self.reader(area);
        if own
            .and_then(|own| own.spot)
            .is_some_and(|spot| is_read(&spot))
        {
            return own;
        }
        let a = self.area(area)?;
        let shared = a.reads().filter(is_read).map(|spot| Reader {
            size: Some(self.size),
            place: a.place,
            spot: Some(spot),
        });
        shared.or(own)
    }

    /// The next layout has what the reader of an area is at, `spot`, in the areas `within` as well, which are
    /// inside of that one. Each that keeps nothing is to show it too: of a page that is gone back to nobody
    /// knows where they were scrolled to, and the page would go by a line that is out of sight in them. So is
    /// each that has it since an earlier frame, for as long as the page waits for more.
    pub fn read_in(&mut self, spot: Spot, within: &[AreaId]) {
        for id in within {
            if let Some(area) = self.area_mut(*id)
                && area.axis == Axis::Vertical
                && match area.keeps {
                    Keeps::Nothing => true,
                    Keeps::Wants(_) => false,
                    Keeps::Held { reader, .. } => {
                        reader.size.is_none() && reader.spot.is_some_and(|held| held.is(&spot))
                    }
                }
            {
                area.keeps = Keeps::Wants(Reader {
                    size: None,
                    place: area.place,
                    // How far down it is says where it is in the page. In here it is the first line.
                    spot: Some(Spot {
                        y: Lu::ZERO,
                        ..spot
                    }),
                });
            }
        }
    }

    /// What the next layout is to have where it was, of each area that has such. One that is hidden has it when
    /// it shows again.
    pub fn wanted_spots(&self) -> Vec<(AreaId, Spot)> {
        let shown = self.areas().filter(|(_, area)| area.shown);
        let wants = shown.filter_map(|(id, area)| match area.keeps {
            Keeps::Wants(reader) => Some((id, reader.spot?)),
            _ => None,
        });
        wants.collect()
    }

    /// By this layout what `area` wants is between the heights `at` of its content: the area is scrolled so
    /// that it is where it was. `None`: that is not there any more, and the area is as far into its content as
    /// it was; or not there yet, in a page that waits for it. Told after the area was [`Scrolls::laid`].
    pub fn put(&mut self, area: AreaId, at: Option<Range<Lu>>) {
        let Some((a, Keeps::Wants(reader))) = self.area(area).map(|a| (a, a.keeps)) else {
            return;
        };
        let to = reader.spot.zip(at).map(|(spot, at)| {
            let is_as_read = reader.size == Some(self.size);
            let y = match area {
                // It can be lower than it was, and shows the line all the same. At the size it was read at it
                // is where it was, though the end of the area cut it.
                AreaId::Node(_) if !is_as_read => {
                    let last = a.room() - (at.end - at.start);
                    spot.y.min(last.max(Lu::ZERO))
                }
                _ => spot.y,
            };
            (at.start - y, at)
        });
        let (end, room, was) = (a.end(), a.room(), a.at);
        if area == AreaId::Page && self.awaits_spot {
            let is_kept = matches!(a.place, Place::Kept(_));
            match &to {
                Some((to, _)) if *to <= end => self.awaits_spot = false,
                // One that is on its way to a place is as near to that as it can be.
                Some((to, _)) if !is_kept => {
                    self.go(area, *to);
                    return;
                }
                _ => return,
            }
        }
        let keeps = match to {
            Some((to, at)) => {
                let is_at_top = reader.place == Place::From(Lu::ZERO);
                if !is_at_top || at.end > room {
                    self.go(area, to);
                }
                if area == AreaId::Page {
                    self.stay();
                }
                Keeps::Held {
                    reader,
                    put: at.start - self.offset(area),
                    now: None,
                }
            }
            None => Keeps::Held {
                reader: Reader {
                    spot: None,
                    ..reader
                },
                put: was,
                now: None,
            },
        };
        if let Some(a) = self.area_mut(area) {
            a.keeps = keeps;
        }
    }

    /// The frame draws a text of node `node` with these `lines`, or without any a picture, at `rect` inside the
    /// areas `within`, the innermost first, which it drew before. That may be what their readers are at: what
    /// is first of it where it shows in all of these. A container with nothing of that in sight, as one that is
    /// out of sight itself, is as its reader left it: at the first that it shows by itself.
    pub fn drew(
        &mut self,
        node: NodeId,
        rect: Rect,
        within: &[AreaId],
        lines: Option<&dyn TextLines>,
    ) {
        let in_all = self.first_in_view(rect, within, lines);
        for (n, id) in within.iter().enumerate() {
            let alone = || self.first_in_view(rect, &within[..=n], lines);
            let first = in_all.or_else(alone);
            let area = self.area_mut(*id);
            let Some(area) = area.filter(|a| a.axis == Axis::Vertical) else {
                continue;
            };
            let top = area.view.y;
            if let Some((at, y)) = first {
                let y = y - top;
                area.sees(in_all.is_some(), Spot { node, at, y });
            }
            if let Keeps::Held { reader, now, .. } = &mut area.keeps
                && let Some(spot) = reader.spot.filter(|spot| spot.node == node)
            {
                let at = spot.at.within(rect.h, lines);
                *now = at.map(|at| rect.y + at.start - top);
            }
        }
    }

    /// The first of what is drawn at `rect` inside the areas `within` where all of these show it, and where that
    /// is in the window: of its `lines`, if it is a text, the first that begins there. Where none does, and of a
    /// picture, the part of it at the top of that.
    fn first_in_view(
        &self,
        rect: Rect,
        within: &[AreaId],
        lines: Option<&dyn TextLines>,
    ) -> Option<(At, Lu)> {
        let (mut top, mut bottom) = (rect.y, rect.bottom());
        for a in within.iter().filter_map(|a| self.area(*a)) {
            let ((from, to), (first, last)) = (along(rect, a.axis), along(a.view, a.axis));
            if to <= first || from >= last {
                return None;
            }
            if a.axis == Axis::Vertical {
                (top, bottom) = (top.max(first), bottom.min(last));
            }
        }
        if top >= bottom {
            return None;
        }
        let line = lines.and_then(|lines| {
            let from = top - ROUNDED;
            let (byte, y) = match from <= rect.y {
                true => (0, Lu::ZERO),
                false => lines.first_from(from - rect.y)?,
            };
            let y = rect.y + y;
            (y < bottom).then_some((At::Line(byte), y))
        });
        line.or(Some((At::Part(top - rect.y, rect.h), top)))
    }

    /// The empty room of list `list`: above each row it holds, and below the last. Empty when
    /// it has none, since nobody answers for the rows it does not hold.
    pub fn rooms(&self, list: NodeId) -> Vec<Lu> {
        match self.lists.get(list) {
            Some(l) if self.live => {
                let rooms = l.rows.heights.rooms(&l.held).into_iter();
                rooms.map(|room| self.size.in_window(Lu(room))).collect()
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
            l.top = self.size.in_page(top);
            for (row, height) in rows {
                l.rows.heights.measure(row, self.size.in_page(height).0);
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
        // What is in its view is told anew.
        a.first = None;
        let place = a.place;
        let at = self.offset(area);
        let is_waiting = matches!(place, Place::Kept(anchor) if !self.find(anchor).1);
        if !is_waiting {
            self.place_at(area, at);
        }
        let in_page = self.page_length(area, at);
        if let Some(a) = self.area_mut(area) {
            a.at = in_page;
            let is_at = Some(a.at);
            a.keeps = match a.keeps {
                Keeps::Wants(reader) if reader.spot.is_none() => Keeps::Held {
                    reader,
                    put: a.at,
                    now: is_at,
                },
                Keeps::Held { reader, put, .. } => Keeps::Held {
                    reader,
                    put,
                    now: is_at.filter(|_| reader.spot.is_none()),
                },
                keeps => keeps,
            };
        }
        at
    }

    /// The user does something with the page as it is, and goes on from there: it does not go to the place
    /// it was left at any more, nor to the line, and not at another size either.
    pub fn stay(&mut self) {
        if !self.is_on_its_way() {
            return;
        }
        self.awaits_spot = false;
        self.page.keeps = Keeps::Nothing;
        if let Place::Kept(_) = self.page.place {
            self.place_at(AreaId::Page, self.offset(AreaId::Page));
        }
    }

    /// How far from its beginning `area` is scrolled.
    pub fn offset(&self, area: AreaId) -> Lu {
        let end = self.area(area).map_or(Lu::ZERO, Area::end);
        self.size.in_window(self.placed(area)).clamp(Lu::ZERO, end)
    }

    /// How far from its beginning the place of `area` is, also where that is more than it scrolls. In the page's
    /// own lengths.
    fn placed(&self, area: AreaId) -> Lu {
        let Some(a) = self.area(area) else {
            return Lu::ZERO;
        };
        match a.place {
            Place::From(offset) => offset,
            Place::In { list, mark } => {
                let list = self.lists.get(list);
                list.map_or(a.at, |l| self.at_mark(l, mark))
            }
            Place::Kept(anchor) => self.find(anchor).0,
        }
    }

    /// What `to` is in the page's own lengths, so far from the beginning of `area` in the window. Where the area
    /// is it is its place, to the unit: the two lengths have not as many units, and a place that is worked out
    /// from the window over and over would creep.
    fn page_length(&self, area: AreaId, to: Lu) -> Lu {
        let placed = self.placed(area);
        match self.size.in_window(placed) == to {
            true => placed,
            false => self.size.in_page(to),
        }
    }

    /// How far down `area` is scrolled: not at all, if it scrolls from side to side.
    pub fn down(&self, area: AreaId) -> Lu {
        let axis = self.area(area).map(|a| a.axis);
        match axis {
            Some(Axis::Vertical) => self.offset(area),
            Some(Axis::Horizontal) | None => Lu::ZERO,
        }
    }

    /// Scrolls `area` so far from its beginning. Returns whether it moved. A page that still waits for the
    /// place it was left at goes on with that where nothing moves.
    fn go(&mut self, area: AreaId, to: Lu) -> bool {
        let from = self.offset(area);
        let Some(a) = self.area(area) else {
            return false;
        };
        let to = to.clamp(Lu::ZERO, a.end());
        // Not by where it is in the window: at its end that can be a part of a unit off for ever.
        let moves = self.size.in_page(to) != self.size.in_page(from);
        if moves || !matches!(a.place, Place::Kept(_)) {
            self.place_at(area, to);
        }
        moves
    }

    /// Has `area` at `to`, which it can be at: the one place its place changes.
    fn place_at(&mut self, area: AreaId, to: Lu) {
        let Some(a) = self.area(area) else {
            return;
        };
        let in_page = self.page_length(area, to);
        let lists = a.lists.iter().filter_map(|id| {
            let l = self.lists.get(*id).filter(|l| l.shown)?;
            Some((*id, l.top.0, &l.rows.heights))
        });
        // At the very top it stays there: what comes above the rest shows.
        let place = (self.live && to > Lu::ZERO)
            .then(|| landmark(lists, in_page.0))
            .flatten()
            .map_or(Place::From(in_page), |(list, mark)| Place::In {
                list,
                mark,
            });
        if let Some(a) = self.area_mut(area) {
            (a.place, a.at) = (place, in_page);
            // Who waited for a place does so no more, at no other size either.
            if let Keeps::Wants(reader) | Keeps::Held { reader, .. } = &mut a.keeps
                && let Place::Kept(_) = reader.place
            {
                reader.place = place;
            }
        }
    }

    /// The user has `area` scrolled so far: its reader is there from now on, and held nowhere, also where that
    /// moves nothing; but a page that waits for its line goes on with that then. A container that moves is in a
    /// page that is as the user has it: it waits for nothing more, which could be in there. Returns whether it
    /// moved.
    fn read_on(&mut self, area: AreaId, to: Lu) -> bool {
        let before = self.offset(area);
        let moved = self.go(area, to);
        let by = self.offset(area) - before;
        let goes_on = area == AreaId::Page && self.awaits_spot && !moved;
        self.awaits_spot &= area != AreaId::Page || goes_on;
        if let Some(a) = self.area_mut(area).filter(|_| !goes_on) {
            a.keeps = Keeps::Nothing;
            // Until the next frame says it anew.
            if let Some((_, spot)) = &mut a.first {
                spot.y -= by;
            }
        }
        if moved && area != AreaId::Page {
            self.stay();
        }
        moved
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
            let size = self.size;
            let top = self.area(with)?.view.y - self.offset(with) + size.in_window(list.top);
            let areas = list.areas.iter().filter_map(|a| self.area(*a));
            let below = |y: Lu| size.in_page(y - top).0;
            let through = areas.map(|a| (below(a.view.y), below(a.view.bottom())));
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
    /// goes on. Along an axis that `by` says nothing of nobody reads on, as where fingers only rest on
    /// a trackpad. Fingers that go one way go a little the other way too: with the lesser of the two only who is
    /// moved by it reads on. Returns whether one did.
    pub fn wheel(&mut self, over: &[AreaId], by: (Lu, Lu)) -> bool {
        let mut along = |axis, by: Lu, other: Lu| {
            let is_lesser = by.0.abs() < other.0.abs();
            by != Lu::ZERO
                && over.iter().any(|&area| {
                    let Some(a) = self.area(area).filter(|a| a.axis == axis) else {
                        return false;
                    };
                    let from = self.offset(area);
                    let to = (from + by).clamp(Lu::ZERO, a.end());
                    (to != from || !is_lesser) && self.read_on(area, from + by)
                })
        };
        let down = along(Axis::Vertical, by.1, by.0);
        along(Axis::Horizontal, by.0, by.1) || down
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
            self.read_on(area, to)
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
            if by == Lu::ZERO {
                continue;
            }
            let before = self.offset(area);
            moved |= self.read_on(area, before + by);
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

    /// The place is in the page's own lengths, and is waited for at whatever size the text is meanwhile.
    #[test]
    fn a_page_waits_for_the_place_it_was_left_at_at_every_size_of_its_text() {
        let (mut s, kept) = left_at(900);
        for (percent, content, offset) in [
            (100, 80, 0),
            (150, 750, 450),
            (150, 750, 450),
            (50, 500, 200),
            // There is enough now, and that is where it is.
            (200, 6_000, 1_800),
            (200, 9_000, 1_800),
        ] {
            s.resize(at(percent));
            let there = s.laid(AreaId::Page, VIEW, px(content));
            assert_eq!(there, px(offset), "{percent}: {content}");
            assert_eq!(s.anchor(), kept, "{percent}: {content}");
            if content < 6_000 {
                assert_eq!(s.spot(AreaId::Page), None, "nobody is there yet");
            }
        }
        // At its very end it is there, whatever a size makes of the parts of a unit.
        for percent in [67, 80, 110, 125, 175] {
            let mut left = Scrolls::new();
            left.resize(at(percent));
            left.laid(AreaId::Page, VIEW, px(3_001));
            left.key(Key::End, &[AreaId::Page]);
            let mut s = Scrolls::new();
            s.resize(at(percent));
            s.restore(left.anchor());
            s.laid(AreaId::Page, VIEW, px(3_001));
            assert_eq!(s.offset(AreaId::Page), left.offset(AreaId::Page));
            s.laid(AreaId::Page, VIEW, px(6_000));
            assert_eq!(
                s.offset(AreaId::Page),
                left.offset(AreaId::Page),
                "{percent}"
            );
        }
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

    // --- Another size of the text ---

    fn at(percent: u16) -> TextSize {
        TextSize::of_percent(percent).unwrap()
    }

    /// All the steps, up to the last, down to the first and back to 100 percent.
    fn there_and_back() -> impl Iterator<Item = TextSize> {
        let up = TextSize::all().skip(5);
        let down = TextSize::all().rev().skip(1);
        up.chain(down).chain(TextSize::all().skip(1).take(4))
    }

    /// A text of letters 10 pixels wide, on lines 20 pixels high, both at 100 percent.
    struct Text {
        letters: usize,
        /// How many have room on a line.
        on_line: usize,
        /// How high that is.
        high: Lu,
    }

    impl Text {
        /// In [`VIEW`].
        fn new(letters: usize, size: TextSize) -> Self {
            Self {
                letters,
                on_line: (VIEW.w.0 / size.in_window(px(10)).0) as usize,
                high: size.in_window(px(20)),
            }
        }

        fn height(&self) -> Lu {
            self.high * self.letters.div_ceil(self.on_line) as i64
        }
    }

    impl TextLines for Text {
        fn first_from(&self, y: Lu) -> Option<(usize, Lu)> {
            let line = (y.0.max(0) as usize).div_ceil(self.high.0 as usize);
            let byte = line * self.on_line;
            (byte < self.letters).then(|| (byte, self.high * line as i64))
        }

        fn line_with(&self, byte: usize) -> Option<Range<Lu>> {
            let top = self.high * (byte / self.on_line) as i64;
            (byte < self.letters).then(|| top..top + self.high)
        }
    }

    /// A page of texts one below the other, 30 pixels apart. The third and those after it are in container
    /// 7, 8 pixels below the top of its content, if `most` says how high it is at most, and [`BELOW`] so much
    /// of something else is below that.
    struct Texts {
        /// How much of something else is before the first.
        above: i64,
        letters: Vec<usize>,
        most: Option<i64>,
    }

    /// How much there is below a container, at 100 percent.
    const BELOW: Lu = px(1_000);

    impl Texts {
        fn text(&self, n: usize, size: TextSize) -> Text {
            Text::new(self.letters[n], size)
        }

        /// Node `n + 10` draws the text `n`.
        fn node(n: usize) -> NodeId {
            id(10 + n as u32)
        }

        /// Where each text begins in what it is in, and how long the container's content and the page are.
        fn layout(&self, size: TextSize) -> (Vec<Lu>, Lu, Lu) {
            let mut tops = Vec::new();
            let mut y = size.in_window(px(self.above));
            let (mut around, mut boxed) = (None, Lu::ZERO);
            for n in 0..self.letters.len() {
                if n == 2 && self.most.is_some() {
                    around = Some(std::mem::replace(&mut y, size.in_window(px(8))));
                }
                tops.push(y);
                y += self.text(n, size).height() + size.in_window(px(30));
            }
            if let (Some(top), Some(most)) = (around, self.most) {
                let high = y.min(size.in_window(px(most)));
                (boxed, y) = (y, top + high + size.in_window(BELOW));
            }
            (tops, boxed, y)
        }

        /// Where the container is in the page, by [`Texts::layout`].
        fn container(&self, size: TextSize) -> Rect {
            let (_, boxed, page) = self.layout(size);
            let high = boxed.min(size.in_window(px(self.most.unwrap_or(0))));
            let top = page - size.in_window(BELOW) - high;
            Rect::new(Lu::ZERO, top, VIEW.w, high)
        }

        /// Whether it is in the container.
        fn is_boxed(&self, spot: Spot) -> bool {
            self.most.is_some() && spot.node >= Self::node(2)
        }

        /// What a window does for a frame: lays the page out at `size`, has each area where it is to be, and
        /// says what it draws.
        fn frame(&self, s: &mut Scrolls, size: TextSize) {
            s.resize(size);
            let boxed = AreaId::Node(id(7));
            let (tops, content, page) = self.layout(size);
            let at = self.container(size);
            for (area, spot) in s.wanted_spots() {
                if self.is_boxed(spot) && area == AreaId::Page {
                    s.read_in(spot, &[boxed]);
                }
            }
            let wanted = s.wanted_spots();
            for (area, view, content) in [(boxed, at, content), (AreaId::Page, VIEW, page)] {
                s.laid(area, view, content);
                let wants = wanted.iter().find(|(of, _)| *of == area);
                if let Some((_, spot)) = wants {
                    let n = spot.node.get() as usize - 10;
                    let text = self.text(n, size);
                    let line = spot.at.within(text.height(), Some(&text));
                    let top = match self.is_boxed(*spot) && area == AreaId::Page {
                        true => at.y + tops[n] - s.down(boxed),
                        false => tops[n],
                    };
                    s.put(area, line.map(|line| top + line.start..top + line.end));
                }
            }
            let top = VIEW.y - s.laid(AreaId::Page, VIEW, page);
            let at = at.offset(Lu::ZERO, top);
            let inner = at.y - s.laid(boxed, at, content);
            for (n, y) in tops.iter().enumerate() {
                let text = self.text(n, size);
                let (top, within) = match self.most.is_some() && n >= 2 {
                    true => (inner, &[boxed, AreaId::Page][..]),
                    false => (top, &[AreaId::Page][..]),
                };
                let rect = Rect::new(Lu::ZERO, top + *y, VIEW.w, text.height());
                s.drew(Self::node(n), rect, within, Some(&text));
            }
        }
    }

    /// The tree of [`Texts`] with a container.
    const CONTAINER: &str = "create 7 scroll fallback=box\ninsert 1 0 7\n";

    /// A page of [`Texts`] at 100 percent, scrolled down by so many pixels.
    fn scrolled(texts: &Texts, down: i64) -> Scrolls {
        let mut s = Scrolls::new();
        s.sync(&tree(CONTAINER), &NONE, true);
        texts.frame(&mut s, at(100));
        s.wheel(&[AreaId::Page], (px(0), px(down)));
        texts.frame(&mut s, at(100));
        s
    }

    /// With which byte of its text the line begins that a reader is at.
    fn byte_of(spot: Spot) -> usize {
        match spot.at {
            At::Line(byte) => byte,
            At::Part(..) => panic!("a line and not {spot:?}"),
        }
    }

    /// Whether two heights are the same but for a part of a pixel.
    fn near(a: Lu, b: Lu) -> bool {
        a - b < px(1) && b - a < px(1)
    }

    #[test]
    fn the_line_the_reader_is_at_stays_at_every_size_and_back() {
        let texts = Texts {
            above: 100,
            letters: vec![900, 3, 1_500, 77, 2_000, 800],
            most: None,
        };
        let page = AreaId::Page;
        // In the middle of a long text, just before one, in the room between two, and near the end.
        for down in [217, 590, 612, 1_700, 2_490] {
            let mut s = scrolled(&texts, down);
            let (was, line) = (s.offset(page), s.spot(page).expect("a line in view"));
            assert!(line.y >= -ROUNDED && line.y < px(50), "{line:?}");
            for size in there_and_back() {
                texts.frame(&mut s, size);
                let (tops, _, all) = texts.layout(size);
                let n = line.node.get() as usize - 10;
                let y = texts.text(n, size).line_with(byte_of(line)).unwrap().start;
                let now = tops[n] + y - s.offset(page);
                // The page ends too soon for it, or it is where it was.
                let end = s.offset(page) == all - VIEW.h;
                assert!(near(now, line.y) || end, "{down} at {size}: {now:?}");
                assert_eq!(s.spot(page), Some(line), "{size}");
            }
            assert!(near(s.offset(page), was), "{down}: {:?}", s.offset(page));
        }
    }

    #[test]
    fn several_sizes_before_a_layout_are_one_and_a_page_at_its_top_stays_there() {
        let texts = Texts {
            above: 100,
            letters: vec![900, 3, 1_500],
            most: None,
        };
        let page = AreaId::Page;
        let mut s = scrolled(&texts, 317);
        let mut once = s.clone();
        for percent in [200, 50, 125, 150] {
            s.resize(at(percent));
        }
        texts.frame(&mut s, at(150));
        texts.frame(&mut once, at(150));
        assert_eq!(s.offset(page), once.offset(page));
        assert!(s.offset(page) != px(317));
        let mut s = scrolled(&texts, 0);
        for size in there_and_back() {
            texts.frame(&mut s, size);
            assert_eq!(s.offset(page), px(0));
        }
    }

    #[test]
    fn who_moves_is_held_no_more() {
        let texts = Texts {
            above: 100,
            letters: vec![900, 3, 1_500],
            most: None,
        };
        let page = AreaId::Page;
        // All of it shows at half the size, so it is at its top, and is where it was after that.
        let small = Texts {
            above: 100,
            letters: vec![400, 3],
            most: None,
        };
        let mut s = scrolled(&small, 60);
        small.frame(&mut s, at(50));
        assert_eq!(s.offset(page), px(0));
        let mut stays = s.clone();
        small.frame(&mut stays, at(100));
        assert!(near(stays.offset(page), px(60)));
        // Not for who wants its top there, though that moves nothing.
        assert!(!s.key(Key::Start, &[page]));
        small.frame(&mut s, at(100));
        assert_eq!(s.offset(page), px(0));

        // Who scrolls on is at another line then, also when no frame was drawn since.
        for draws in [true, false] {
            let mut s = scrolled(&texts, 317);
            texts.frame(&mut s, at(150));
            let before = s.spot(page).unwrap();
            assert!(s.wheel(&[page], (px(0), px(200))));
            if draws {
                texts.frame(&mut s, at(150));
            }
            let line = s.spot(page).unwrap();
            assert!(draws || near(line.y, before.y - px(200)));
            texts.frame(&mut s, at(200));
            let (tops, ..) = texts.layout(at(200));
            let n = line.node.get() as usize - 10;
            let y = texts
                .text(n, at(200))
                .line_with(byte_of(line))
                .unwrap()
                .start;
            assert!(near(tops[n] + y - s.offset(page), line.y), "{draws}");
        }
        // Nor are they at the line any more that what came above it moved away.
        let mut s = scrolled(&texts, 317);
        texts.frame(&mut s, at(150));
        let held = s.spot(page).unwrap();
        let pushed = Texts {
            above: 400,
            ..texts
        };
        pushed.frame(&mut s, at(150));
        assert_ne!(s.spot(page), Some(held));
        assert!(byte_of(s.spot(page).unwrap()) < byte_of(held));
    }

    #[test]
    fn of_texts_beside_each_other_the_highest_line_is_the_first() {
        let mut s = page();
        s.wheel(&[AreaId::Page], (px(0), px(200)));
        s.laid(AreaId::Page, rect(0, 50, 400, 300), px(1000));
        let text = Text::new(300, TextSize::NORMAL);
        // Their lines are 20 pixels high: the first of each in view is 13, 4 and 9 below the top of that.
        for (n, y) in [(4, 23), (5, 14), (6, 39)] {
            let rect = Rect::new(px(100 * n), px(y), px(100), text.height());
            s.drew(id(n as u32), rect, &[AreaId::Page], Some(&text));
        }
        let first = s.spot(AreaId::Page).unwrap();
        assert_eq!((first.node, byte_of(first), first.y), (id(5), 80, px(4)));
    }

    #[test]
    fn a_text_out_of_sight_to_the_side_is_not_what_is_read() {
        let (mut s, up, side) = areas();
        s.wheel(&[AreaId::Page], (px(0), px(200)));
        s.wheel(&[side, up], (px(250), px(20)));
        s.laid(AreaId::Page, VIEW, px(5_000));
        s.laid(side, rect(10, 60, 200, 250), px(500));
        let text = Text::new(300, TextSize::NORMAL);
        let within = [side, AreaId::Page];
        // Its first text ends before the view of the strip begins; the second one begins lower.
        s.drew(id(4), rect(-240, 70, 200, 160), &within, Some(&text));
        s.drew(id(5), rect(10, 90, 200, 160), &within, Some(&text));
        // Nor is that of a container there, whose reader is at it all the same.
        s.laid(up, rect(-240, 60, 200, 100), px(500));
        let within = [up, side, AreaId::Page];
        s.drew(id(6), rect(-240, 60, 200, 160), &within, Some(&text));
        assert_eq!(s.spot(AreaId::Page).unwrap().node, id(5));
        assert_eq!(s.spot(up).unwrap().node, id(6));
    }

    #[test]
    fn a_line_that_begins_below_its_container_is_not_what_is_read() {
        let (mut s, up, _) = areas();
        s.wheel(&[AreaId::Page], (px(0), px(200)));
        s.laid(AreaId::Page, VIEW, px(5_000));
        // Eight pixels of it are in view, between the beginnings of two lines of its text.
        s.laid(up, rect(10, -42, 200, 100), px(500));
        let text = Text::new(300, TextSize::NORMAL);
        s.drew(
            id(4),
            rect(10, -40, 200, 160),
            &[up, AreaId::Page],
            Some(&text),
        );
        s.drew(id(5), rect(10, 70, 200, 160), &[AreaId::Page], Some(&text));
        assert_eq!(s.spot(AreaId::Page).unwrap().node, id(5));
    }

    #[test]
    fn who_reads_a_container_is_at_what_is_in_sight_of_it() {
        let (mut s, up, _) = areas();
        s.wheel(&[up], (px(0), px(20)));
        // Its first text ends above the page area, of which the other one is in view.
        s.laid(up, rect(10, 0, 200, 100), px(500));
        let text = Text::new(300, TextSize::NORMAL);
        let within = [up, AreaId::Page];
        s.drew(id(4), rect(10, 0, 200, 40), &within, Some(&text));
        s.drew(id(5), rect(10, 60, 200, 40), &within, Some(&text));
        assert_eq!(s.spot(up).unwrap().node, id(5));
    }

    #[test]
    fn a_container_and_the_page_around_it_both_keep_their_line() {
        let texts = Texts {
            above: 100,
            letters: vec![900, 3, 1_500, 77, 2_000, 800],
            most: Some(400),
        };
        let (page, boxed) = (AreaId::Page, AreaId::Node(id(7)));
        // The container is wholly in view, or its top is above the view: then the line is that of both.
        for (down, in_it) in [(530, 333), (700, 333), (700, 0)] {
            let mut s = scrolled(&texts, down);
            s.wheel(&[boxed], (px(0), px(in_it)));
            texts.frame(&mut s, at(100));
            let was = (s.offset(page), s.offset(boxed));
            let lines = (s.spot(page).unwrap(), s.spot(boxed));
            if in_it == 0 {
                assert_eq!(lines.1, None);
            } else if down == 700 {
                assert_eq!(lines.1.unwrap().node, lines.0.node);
            }
            // Where a line begins in the window.
            let y = |s: &Scrolls, size, line: Spot| {
                let n = line.node.get() as usize - 10;
                let (tops, ..) = texts.layout(size);
                let y = texts.text(n, size).line_with(byte_of(line)).unwrap().start;
                let y = tops[n] + y;
                match n >= 2 {
                    true => texts.container(size).y + y - s.offset(boxed) - s.offset(page),
                    false => y - s.offset(page),
                }
            };
            for size in there_and_back() {
                texts.frame(&mut s, size);
                // The page can end too soon for it.
                let (.., all) = texts.layout(size);
                let end = s.offset(page) == all - VIEW.h;
                let now = y(&s, size, lines.0);
                assert!(near(now, lines.0.y) || end, "{down} at {size}");
                if let Some(line) = lines.1 {
                    let in_view = y(&s, size, line) - texts.container(size).y + s.offset(page);
                    assert!(near(in_view, line.y), "{down} at {size}");
                }
            }
            assert!(near(s.offset(page), was.0) && near(s.offset(boxed), was.1));
        }
    }

    /// Where the line of `spot` is in the view of the container of `texts`, and how much of that there is.
    fn in_container(texts: &Texts, s: &Scrolls, size: TextSize, spot: Spot) -> (Range<Lu>, Lu) {
        let n = spot.node.get() as usize - 10;
        let line = texts.text(n, size).line_with(byte_of(spot)).unwrap();
        let top = texts.layout(size).0[n] - s.offset(AreaId::Node(id(7)));
        (top + line.start..top + line.end, texts.container(size).h)
    }

    /// The text of a container gets longer by more than the container gets higher.
    #[test]
    fn a_container_shows_the_line_that_is_the_first_of_the_page() {
        let texts = Texts {
            above: 100,
            letters: vec![900, 3, 1_500, 77, 2_000, 800],
            most: Some(400),
        };
        let (page, boxed) = (AreaId::Page, AreaId::Node(id(7)));
        let shows = |s: &Scrolls, size: TextSize, spot: Spot, what: &str| {
            let (line, room) = in_container(&texts, s, size, spot);
            let is_seen = line.start >= -ROUNDED && line.end <= room + ROUNDED;
            assert!(is_seen, "{what} at {size}: {line:?} of {room:?}");
        };
        // The container begins 640 pixels down: a hundred of its 400 are in view, at the top of that.
        for in_it in [0, 333] {
            let mut s = scrolled(&texts, 640 + 300);
            s.wheel(&[boxed], (px(0), px(in_it)));
            texts.frame(&mut s, at(100));
            let (was, line) = (s.offset(page), s.spot(page).unwrap());
            for size in there_and_back() {
                texts.frame(&mut s, size);
                shows(&s, size, line, &format!("{in_it} down"));
                assert_eq!(s.spot(page), Some(line));
            }
            assert!(near(s.offset(page), was) && near(s.offset(boxed), px(in_it)));
        }
        // One whose beginning is what is first in view stays at its top: nothing of what is before the line goes.
        let mut s = scrolled(&texts, 636);
        for size in there_and_back() {
            texts.frame(&mut s, size);
            assert_eq!(s.offset(boxed), px(0), "{size}");
        }
        // It is held at a line of its own when who reads the page goes on to a later one in it.
        let mut s = scrolled(&texts, 640 - 100);
        s.wheel(&[boxed], (px(0), px(333)));
        texts.frame(&mut s, at(100));
        texts.frame(&mut s, at(125));
        let its_own = s.spot(boxed).unwrap();
        let down = texts.container(at(125)).y + px(400) - s.offset(page);
        s.wheel(&[page], (px(0), down));
        texts.frame(&mut s, at(125));
        let line = s.spot(page).unwrap();
        assert!(!line.is(&its_own) && s.spot(boxed) == Some(its_own));
        texts.frame(&mut s, at(200));
        shows(&s, at(200), line, "read on");
    }

    /// A size that comes back shows what it showed, also where the lower edge of the container cuts the line.
    #[test]
    fn a_line_that_was_cut_is_so_again_when_the_size_comes_back() {
        let texts = Texts {
            above: 100,
            letters: vec![900, 3, 1_500, 77, 2_000, 800],
            most: Some(400),
        };
        let (page, boxed) = (AreaId::Page, AreaId::Node(id(7)));
        let top = texts.container(at(100)).y;
        // Twelve pixels are in it of the last line it shows, or five, which are 20 high.
        for (in_it, begins) in [(0, 388), (333, 395)] {
            let mut s = scrolled(&texts, (top + px(380)).floor_px() as i64);
            s.wheel(&[boxed], (px(0), px(in_it)));
            texts.frame(&mut s, at(100));
            let line = s.spot(page).unwrap();
            assert_eq!(line.y, px(begins - 380));
            let was = (s.offset(page), s.offset(boxed));
            for percent in [110, 100] {
                texts.frame(&mut s, at(percent));
                assert_eq!(s.spot(page), Some(line));
            }
            assert_eq!((s.offset(page), s.offset(boxed)), was, "{in_it}");
        }
    }

    /// The page is at its top, and only the outer of two containers was scrolled: the line it begins with is far
    /// down in the inner one.
    #[test]
    fn a_container_in_another_shows_the_line_that_is_the_first_of_that() {
        let ops = "create 9 scroll fallback=box\ninsert 1 0 9\n\
                   create 7 scroll fallback=box\ninsert 9 0 7\n";
        let mut s = Scrolls::new();
        s.sync(&tree(ops), &NONE, true);
        let (outer, inner) = (AreaId::Node(id(9)), AreaId::Node(id(7)));
        let within = [inner, outer, AreaId::Page];
        // The inner one is 300 pixels high and all there is in the outer one, of which 150 show.
        let frame = |s: &mut Scrolls, size: TextSize| {
            s.resize(size);
            let of = |n: i64| size.in_window(px(n));
            let text = Text::new(4_000, size);
            let line = |spot: Spot| spot.at.within(text.height(), Some(&text)).unwrap();
            let wanted = s.wanted_spots();
            let wants = |of: AreaId| wanted.iter().find(|(area, _)| *area == of);
            let seen = |y: Lu| Rect::new(px(0), y, px(400), of(300));
            s.laid(inner, seen(px(0)), text.height());
            if let Some((_, spot)) = wants(inner) {
                s.put(inner, Some(line(*spot)));
            }
            let own = Rect::new(px(0), px(50), px(400), of(150));
            s.laid(outer, own, of(300));
            if let Some((_, spot)) = wants(outer) {
                let (line, down) = (line(*spot), s.down(inner));
                s.put(outer, Some(line.start - down..line.end - down));
            }
            s.laid(AreaId::Page, VIEW, px(300));
            let top = px(50) - s.laid(outer, own, of(300));
            let top = top - s.laid(inner, seen(top), text.height());
            let all = Rect::new(px(0), top, px(400), text.height());
            s.drew(id(8), all, &within, Some(&text));
        };
        frame(&mut s, at(100));
        s.wheel(&[outer], (px(0), px(150)));
        frame(&mut s, at(100));
        let line = s.spot(outer).unwrap();
        assert_eq!((byte_of(line), line.y), (320, px(10)));
        assert_eq!((s.spot(inner), s.spot(AreaId::Page)), (None, None));
        frame(&mut s, at(200));
        assert_eq!(s.spot(inner).unwrap().at, line.at);
        // Its beginning is as far down in the inner one as it was, and in the outer one too.
        assert_eq!(s.offset(inner), px(40 * 16 - 160));
        assert_eq!(s.offset(outer), px(150));
        frame(&mut s, at(100));
        assert_eq!((s.offset(inner), s.offset(outer)), (px(0), px(150)));
    }

    /// Nobody sees a container that the page was scrolled past, or that a closed disclosure hides, and it is
    /// at its line all the same when they come back to it.
    #[test]
    fn a_container_out_of_sight_keeps_its_line() {
        let texts = Texts {
            above: 100,
            letters: vec![900, 3, 1_500, 77, 2_000, 800],
            most: Some(400),
        };
        let boxed = AreaId::Node(id(7));
        for (down, is_hidden) in [(0, false), (1_200, false), (0, true)] {
            let mut s = scrolled(&texts, 500);
            s.wheel(&[boxed], (px(0), px(333)));
            texts.frame(&mut s, at(100));
            let line = s.spot(boxed).unwrap();
            s.wheel(&[AreaId::Page], (px(0), px(down)));
            texts.frame(&mut s, at(100));
            if is_hidden {
                // Frames without it, also at another size.
                s.sync(&tree(CONTAINER), &BTreeSet::from([id(7)]), true);
                for percent in [100, 150, 150] {
                    s.resize(at(percent));
                    assert_eq!(s.wanted_spots(), []);
                    s.laid(AreaId::Page, VIEW, px(5_000));
                }
                s.sync(&tree(CONTAINER), &NONE, true);
            }
            assert_eq!(s.spot(boxed), Some(line), "{down} further down");
            for size in there_and_back() {
                texts.frame(&mut s, size);
                let (now, _) = in_container(&texts, &s, size, line);
                assert!(near(now.start, line.y), "{down} at {size}: {now:?}");
            }
            assert!(near(s.offset(boxed), px(333)));
        }
    }

    /// Four pixels of a container are in view, between two of its texts: it is at its line, as one that is out of
    /// sight.
    #[test]
    fn a_container_that_shows_no_text_keeps_its_line() {
        let texts = Texts {
            above: 100,
            letters: vec![900, 3, 1_500, 77, 2_000, 800],
            most: Some(400),
        };
        let (page, boxed) = (AreaId::Page, AreaId::Node(id(7)));
        let mut s = scrolled(&texts, 500);
        // The end of its view is in the room after a text.
        let end = texts.layout(at(100)).0[3] - px(20);
        s.wheel(&[boxed], (px(0), end - px(400)));
        texts.frame(&mut s, at(100));
        let line = s.spot(boxed).unwrap();
        let down = texts.container(at(100)).bottom() - px(4);
        s.wheel(&[page], (px(0), down - s.offset(page)));
        texts.frame(&mut s, at(100));
        assert_eq!(s.spot(boxed), Some(line));
        for size in there_and_back() {
            texts.frame(&mut s, size);
            let (now, _) = in_container(&texts, &s, size, line);
            assert!(near(now.start, line.y), "{size}: {now:?}");
        }
    }

    /// Lays out and draws a page of nothing but a picture 900 pixels high that begins 700 down, and 1000 pixels
    /// after it, both as much larger as `size` is. Returns where it begins in the window.
    fn picture(s: &mut Scrolls, size: TextSize) -> Lu {
        s.resize(size);
        let [top, high, all] = [700, 900, 2_600].map(|n| size.in_window(px(n)));
        s.laid(AreaId::Page, VIEW, all);
        for (area, spot) in s.wanted_spots() {
            let at = spot.at.within(high, None).unwrap();
            s.put(area, Some(top + at.start..top + at.end));
        }
        let top = VIEW.y + top - s.laid(AreaId::Page, VIEW, all);
        let rect = Rect::new(px(0), top, px(400), high);
        s.drew(id(9), rect, &[AreaId::Page], None);
        top
    }

    #[test]
    fn the_part_of_a_picture_that_is_in_view_stays() {
        // Its beginning is in view, or 90 pixels are above that, a tenth of it.
        for (down, part, y) in [(600, 0, 100), (790, 90, 0)] {
            let mut s = Scrolls::new();
            picture(&mut s, at(100));
            s.wheel(&[AreaId::Page], (px(0), px(down)));
            picture(&mut s, at(100));
            let spot = s.spot(AreaId::Page).unwrap();
            assert_eq!((spot.at, spot.y), (At::Part(px(part), px(900)), px(y)));
            for size in there_and_back() {
                let top = picture(&mut s, size) - VIEW.y;
                let above = size.in_window(px(part));
                assert!(near(top, px(y) - above), "{down} at {size}: {top:?}");
            }
            assert!(near(s.offset(AreaId::Page), px(down)));
        }
        // A line that begins in view is what is read, though it is below the picture.
        let mut s = Scrolls::new();
        picture(&mut s, at(100));
        s.wheel(&[AreaId::Page], (px(0), px(1_400)));
        picture(&mut s, at(100));
        let text = Text::new(300, TextSize::NORMAL);
        s.drew(id(8), rect(0, 260, 400, 160), &[AreaId::Page], Some(&text));
        assert_eq!(s.spot(AreaId::Page).unwrap().node, id(8));
        // Of a text with none there, as one that is higher than the view, it is a part too.
        s.laid(AreaId::Page, VIEW, px(2_600));
        let one = Text {
            letters: 1,
            on_line: 1,
            high: px(800),
        };
        s.drew(id(8), rect(0, -150, 400, 800), &[AreaId::Page], Some(&one));
        let spot = s.spot(AreaId::Page).unwrap();
        assert_eq!((spot.at, spot.y), (At::Part(px(200), px(800)), px(0)));
    }

    /// What scrolls from side to side has no line, and no other has one where nothing that is known shows.
    #[test]
    fn who_is_at_no_line_is_where_they_were_when_the_size_comes_back() {
        let (mut s, up, side) = areas();
        let frame = |s: &mut Scrolls, size: TextSize| {
            s.resize(size);
            let long = |n: i64| size.in_window(px(n));
            s.laid(up, rect(10, 100, 200, 100), long(150));
            s.laid(side, rect(10, 220, 200, 50), long(350));
            [up, side].map(|area| s.offset(area))
        };
        frame(&mut s, at(100));
        s.wheel(&[side, up], (px(120), px(40)));
        assert_eq!(frame(&mut s, at(100)), [px(40), px(120)]);
        // As far into it as they were, as long as there is so much.
        assert_eq!(frame(&mut s, at(200)), [px(80), px(240)]);
        for _ in 0..2 {
            assert_eq!(frame(&mut s, at(50)), [px(0), px(0)]);
        }
        // Who scrolls meanwhile stays there, though that moves nothing, but only the way they scroll.
        for (by, is) in [
            ((-10, 0), [40, 0]),
            ((0, -10), [0, 120]),
            ((0, 0), [40, 120]),
            // Two fingers go a little to the side as well.
            ((1, -10), [0, 120]),
            ((-10, 1), [40, 0]),
        ] {
            let mut s = s.clone();
            assert!(!s.wheel(&[side, up], (px(by.0), px(by.1))));
            assert_eq!(frame(&mut s, at(100)), is.map(px), "{by:?}");
        }
        assert_eq!(frame(&mut s, at(100)), [px(40), px(120)]);
        // So does an area whose content alone got shorter.
        frame(&mut s, at(125));
        s.laid(side, rect(10, 220, 200, 50), px(210));
        assert_eq!(frame(&mut s, at(100)), [px(40), px(8)]);
    }

    #[test]
    fn what_the_user_does_moves_as_far_at_every_size() {
        for size in TextSize::all() {
            let mut s = Scrolls::new();
            s.sync(&tree(CONTAINER), &NONE, true);
            s.resize(size);
            let (page, boxed) = (AreaId::Page, AreaId::Node(id(7)));
            s.laid(page, VIEW, px(1001));
            let is_at = |s: &Scrolls, to: Lu| {
                let at = s.offset(page);
                assert!(near(at, to), "{size}: {at:?} and not {to:?}");
            };
            s.key(Key::LineDown, &[page]);
            is_at(&s, LINE);
            s.wheel(&[page], (px(0), px(76)));
            is_at(&s, px(100));
            s.key(Key::PageDown, &[page]);
            is_at(&s, px(352));
            assert!(s.reveal(rect(0, 400, 10, 20), &[page]));
            is_at(&s, px(352 + 70) + AROUND);
            assert!(!s.reveal(rect(0, 100, 10, 20), &[page]));
            assert_eq!(s.thumb(page).unwrap().1, px(300).scale(300, 1001));
            assert!(near(s.page_span().0, px(50 - 422) - AROUND));
            // A container at its end hands on to the page, however its lengths come out in those of the page.
            for long in 200..264 {
                let content = px(100) + Lu(long);
                s.laid(boxed, rect(0, 60, 400, 100), content);
                s.key(Key::Start, &[boxed]);
                s.wheel(&[boxed], (px(0), px(5_000)));
                assert!(!s.key(Key::End, &[boxed]), "{size}: {content:?}");
                let before = s.offset(page);
                assert!(s.wheel(&[boxed, page], (px(0), px(1))));
                assert!(s.offset(page) > before);
            }
        }
    }

    #[test]
    fn a_long_list_has_its_rows_as_much_higher() {
        let page = [AreaId::Page];
        let mut s = Scrolls::new();
        s.sync(&tree(&list(2, (1, 0), 1000, 480..520)), &NONE, true);
        // Rows that were drawn before are 30 pixels high, the others are thought to be 20.
        lay(&mut s, |_, _| 30);
        s.wheel(&page, (px(0), px(100 + 480 * 20 + 305)));
        lay(&mut s, |_, _| 30);
        let was = s.anchor();
        assert_eq!((was.block, was.offset), (1 + 490, px(5)));
        let first = s.rooms(id(2))[0];
        assert_eq!(first, px(480 * 20));
        for (percent, tall) in [(200, 60), (50, 15), (100, 30)] {
            // The rows held are drawn at the new size, and none of the others is.
            s.resize(at(percent));
            let part = |n: i64| at(percent).in_window(px(n));
            let rooms = s.rooms(id(2));
            assert_eq!(rooms[0], part(480 * 20), "{percent}");
            assert_eq!(*rooms.last().unwrap(), part(480 * 20), "{percent}");
            assert!(rooms[1..40].iter().all(|room| *room == px(0)));
            // Their heights are what they were at the size before, until they are drawn.
            s.listed(id(2), part(100), (480..520).map(|r| (r, px(tall))));
            let long = part(100 + 960 * 20) + px(40 * tall) + px(100);
            let offset = s.laid(AreaId::Page, VIEW, long);
            assert_eq!(offset, part(100 + 480 * 20 + 305), "{percent}");
            assert_eq!(s.anchor(), was, "the same place of the same row");
            // Smaller ones need more rows around the view.
            let asked = s.wanted(1000).map(|(_, rows)| rows);
            let expected = match percent {
                200 => None,
                50 => Some(rows(405, 595)),
                _ => Some(rows(450, 535)),
            };
            assert_eq!(asked, expected, "{percent}");
        }
    }

    #[test]
    fn a_line_left_at_another_size_is_gone_back_to() {
        let texts = Texts {
            above: 100,
            letters: vec![900, 3, 1_500, 77, 2_000, 800],
            most: None,
        };
        let page = AreaId::Page;
        let left = scrolled(&texts, 1_217);
        let (anchor, line) = (left.anchor(), left.spot(page).unwrap());
        let mut back = Scrolls::new();
        back.resize(at(150));
        back.restore(anchor);
        back.restore_spot(line);
        back.sync(&tree(CONTAINER), &NONE, true);
        texts.frame(&mut back, at(150));
        let mut stayed = left.clone();
        texts.frame(&mut stayed, at(150));
        assert_eq!(back.offset(page), stayed.offset(page));
        // It waits for nothing then: what comes below moves nothing.
        let there = back.offset(page);
        assert_eq!(back.laid(page, VIEW, px(20_000)), there);
        // While there is too little below that line, or the text is not there yet, the page is as near to where it
        // was left as it can be, and at the line once the rest came.
        let mut early = Scrolls::new();
        early.resize(at(150));
        early.restore(anchor);
        early.restore_spot(line);
        early.sync(&tree(CONTAINER), &NONE, true);
        early.laid(page, VIEW, px(700));
        early.put(page, Some(px(1_800)..px(1_830)));
        assert_eq!((early.offset(page), early.anchor()), (px(400), anchor));
        assert_eq!(
            early.laid(page, VIEW, px(20_000)),
            at(150).in_window(px(1_217))
        );
        early.put(page, None);
        assert!(early.is_on_its_way());
        texts.frame(&mut early, at(150));
        assert_eq!(early.offset(page), stayed.offset(page));
        assert!(!early.is_on_its_way());
        // Of a text that is gone it is as far into the page as it was.
        let mut without = Scrolls::new();
        without.resize(at(150));
        without.restore(anchor);
        without.restore_spot(Spot {
            node: id(99),
            ..line
        });
        without.sync(&tree(CONTAINER), &NONE, true);
        without.laid(page, VIEW, px(5_000));
        without.put(page, None);
        assert_eq!(without.offset(page), at(150).in_window(px(1_217)));
        assert!(without.is_on_its_way());
        // A page that was started again may have other nodes: none of its lines is known any more.
        stayed.restarted();
        assert_eq!(stayed.spot(page), None);
    }

    /// The history says nothing of where a container was scrolled to.
    #[test]
    fn a_line_left_in_a_container_is_gone_back_to_in_it() {
        let texts = Texts {
            above: 100,
            letters: vec![900, 3, 1_500, 77, 2_000, 800],
            most: Some(400),
        };
        let page = AreaId::Page;
        let mut left = scrolled(&texts, 640 + 100);
        left.wheel(&[AreaId::Node(id(7))], (px(0), px(700)));
        texts.frame(&mut left, at(100));
        let (anchor, line) = (left.anchor(), left.spot(page).unwrap());
        for percent in [150, 50, 200] {
            let mut back = Scrolls::new();
            back.resize(at(percent));
            back.restore(anchor);
            back.restore_spot(line);
            back.sync(&tree(CONTAINER), &NONE, true);
            // Then it is as any other page.
            for size in [at(percent), at(90), at(100)] {
                texts.frame(&mut back, size);
                let (seen, room) = in_container(&texts, &back, size, line);
                assert!(
                    seen.start >= -ROUNDED && seen.end <= room + ROUNDED,
                    "{percent}, {size}: {seen:?} of {room:?}"
                );
                let y = texts.container(size).y + seen.start - back.offset(page);
                assert!(near(y, line.y), "{percent}, {size}: {y:?}");
            }
        }
    }

    /// What is above the line in the container comes late, or gets less, as a picture does that is there now.
    #[test]
    fn a_container_has_the_line_in_sight_for_as_long_as_the_page_waits() {
        let texts = |above: usize, below: usize| Texts {
            above: 100,
            letters: vec![900, 3, above, 77, 2_000, below],
            most: Some(400),
        };
        let mut left = scrolled(&texts(1_500, 800), 640 + 100);
        left.wheel(&[AreaId::Node(id(7))], (px(0), px(700)));
        texts(1_500, 800).frame(&mut left, at(100));
        let line = left.spot(AreaId::Page).unwrap();
        assert!(line.node > Texts::node(2), "it is below what changes");
        for above in [[3, 1_500, 4_000], [4_000, 1_500, 3]] {
            let mut back = Scrolls::new();
            back.restore(left.anchor());
            back.restore_spot(Spot {
                y: px(-2_000),
                ..line
            });
            back.sync(&tree(CONTAINER), &NONE, true);
            for above in above {
                let texts = texts(above, 800);
                texts.frame(&mut back, at(150));
                assert!(back.is_on_its_way());
                let (seen, room) = in_container(&texts, &back, at(150), line);
                assert!(
                    seen.start >= -ROUNDED && seen.end <= room + ROUNDED,
                    "{above}: {seen:?} of {room:?}"
                );
            }
        }
    }

    #[test]
    fn who_scrolls_a_container_while_the_page_waits_has_it_so() {
        let texts = Texts {
            above: 100,
            letters: vec![900, 3, 1_500, 77, 2_000, 800],
            most: Some(400),
        };
        let boxed = AreaId::Node(id(7));
        let mut left = scrolled(&texts, 640 + 100);
        left.wheel(&[boxed], (px(0), px(700)));
        texts.frame(&mut left, at(100));
        let line = left.spot(AreaId::Page).unwrap();
        let mut back = Scrolls::new();
        back.restore(left.anchor());
        // More was below it: the page ends too soon for it to be up there.
        back.restore_spot(Spot {
            y: px(-2_000),
            ..line
        });
        back.sync(&tree(CONTAINER), &NONE, true);
        for _ in 0..2 {
            texts.frame(&mut back, at(150));
            assert!(back.is_on_its_way());
            let (seen, room) = in_container(&texts, &back, at(150), line);
            assert!(seen.start >= -ROUNDED && seen.end <= room + ROUNDED);
        }
        assert!(back.wheel(&[boxed], (px(0), px(-500))));
        let (there, page) = (back.offset(boxed), back.offset(AreaId::Page));
        assert!(!back.is_on_its_way());
        for _ in 0..2 {
            texts.frame(&mut back, at(150));
            assert_eq!(back.offset(boxed), there);
            assert_eq!(back.offset(AreaId::Page), page);
        }
    }

    #[test]
    fn a_line_that_a_page_ends_too_soon_for_is_there_at_a_size_that_has_room_for_it() {
        let texts = Texts {
            above: 100,
            letters: vec![900, 3, 1_500, 77, 2_000, 800],
            most: None,
        };
        let page = AreaId::Page;
        // Near the end, where the page is as long as its place says at the smaller size, or not even that.
        for down in [2_300, 2_490] {
            let left = scrolled(&texts, down);
            let (anchor, line) = (left.anchor(), left.spot(page).unwrap());
            let gone_back = |size| {
                let mut back = Scrolls::new();
                back.resize(size);
                back.restore(anchor);
                back.restore_spot(line);
                back.sync(&tree(CONTAINER), &NONE, true);
                texts.frame(&mut back, size);
                back
            };
            let line_at = |s: &Scrolls, size| {
                let n = line.node.get() as usize - 10;
                let y = texts.text(n, size).line_with(byte_of(line)).unwrap().start;
                texts.layout(size).0[n] + y - s.offset(page)
            };
            let mut small = gone_back(at(50));
            let (_, _, all) = texts.layout(at(50));
            assert_eq!(small.offset(page), all - VIEW.h, "{down}: its end");
            assert!(small.is_on_its_way());
            for _ in 0..2 {
                texts.frame(&mut small, at(50));
                assert_eq!(small.offset(page), all - VIEW.h);
            }
            // Who scrolls where nothing moves for it goes nowhere.
            assert!(!small.wheel(&[page], (px(0), px(10))));
            for percent in [67, 150, 100, 200] {
                let mut s = small.clone();
                texts.frame(&mut s, at(percent));
                let is_there = near(line_at(&s, at(percent)), line.y);
                assert!(is_there || percent == 67, "{down} at {percent}");
                assert_eq!(s.is_on_its_way(), !is_there);
                // Who does something, or scrolls, is where they are from then on.
                for scrolls in [false, true] {
                    let mut s = small.clone();
                    match scrolls {
                        true => assert!(s.wheel(&[page], (px(0), px(-40)))),
                        false => s.stay(),
                    }
                    assert!(!s.is_on_its_way());
                    let mut stays = s.clone();
                    texts.frame(&mut stays, at(50));
                    assert_eq!(stays.offset(page), s.offset(page));
                    texts.frame(&mut s, at(percent));
                    let there = line_at(&s, at(percent));
                    assert!(!near(there, line.y), "{down} at {percent}");
                }
            }
        }
    }

    #[test]
    fn a_page_that_was_where_it_was_left_goes_there_no_more() {
        let page = AreaId::Page;
        let texts = Texts {
            above: 100,
            letters: vec![900, 3, 1_500, 77, 2_000, 800],
            most: None,
        };
        let left = scrolled(&texts, 1_217);
        for by_line in [false, true] {
            let mut s = Scrolls::new();
            s.resize(at(150));
            if by_line {
                // Much was above it that is not there any more.
                s.restore(ScrollAnchor {
                    block: 0,
                    offset: px(9_000),
                });
                s.restore_spot(left.spot(page).unwrap());
                texts.frame(&mut s, at(150));
            } else {
                // It has less to it, and gets another size before the rest is there.
                s.restore(left.anchor());
                s.laid(page, VIEW, px(700));
            }
            texts.frame(&mut s, at(125));
            assert!(!s.is_on_its_way(), "by its line {by_line}");
            // Its texts are others now, and few; then there are more of them.
            s.resize(at(100));
            for (long, down) in [(700, 400), (5_000, 400)] {
                s.laid(page, VIEW, px(long));
                s.put(page, None);
                assert_eq!(s.laid(page, VIEW, px(long)), px(down), "{by_line}");
                assert!(!s.is_on_its_way());
            }
        }
    }

    #[test]
    fn who_does_something_while_a_page_waits_goes_on_from_there_at_every_size() {
        let page = AreaId::Page;
        for resizes in [false, true] {
            let mut s = left_at(2_000).0;
            assert_eq!(s.laid(page, VIEW, px(700)), px(400));
            let mut size = at(100);
            if resizes {
                size = at(110);
                s.resize(size);
                s.laid(page, VIEW, size.in_window(px(700)));
                assert!(s.is_on_its_way());
            }
            s.stay();
            let stays = s.anchor();
            assert!(stays.offset < px(500), "{stays:?}");
            for percent in [125, 100, 110] {
                s.laid(page, VIEW, size.in_window(px(700)));
                size = at(percent);
                s.resize(size);
                s.laid(page, VIEW, size.in_window(px(700)));
                assert!(!s.is_on_its_way());
            }
            // More comes than there was.
            let far = |s: &mut Scrolls| s.laid(page, VIEW, size.in_window(px(5_000)));
            assert!(far(&mut s) < px(600), "{resizes}: {:?}", s.anchor());
        }
    }
}
