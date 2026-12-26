//! The scroll areas of an interactive page as GPUI elements: [`Area`] draws its content at the
//! offset [`Scrolls`] gives, which is worked out in the frame's own layout, so what the user
//! reads does not move by a frame when something above it turns out taller.
//!
//! What a frame draws is noted while it is drawn ([`PageScrolls`]): the areas on screen, where
//! the element with the focus is, and the long lists with the rows they hold. The keys and the
//! wheel move the areas of the last frame, and an element that got the focus with the keyboard is
//! brought into view after the frame that first draws it so. While find is open, what of the texts of
//! the page is ahead of the reader and where the current match is are noted too, and a match find went
//! to is brought into view in the same way. After each frame the page is asked for the rows one of its
//! lists needs, if one does (`BrowserWindow::page_viewport`): at most once a frame, by where that frame
//! drew it.
//!
//! What a frame draws of the texts and the pictures is noted too, as far as it says at which line, or at which
//! part of a picture, the reader of each area is. In the first frame with texts of another size the areas are
//! scrolled so that these are where they were (`State::put_back`): all of the page is laid out before any of it
//! is placed, so that is one frame, and nobody sees the page anywhere else.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, ContentMask, Context, DispatchPhase, Display, Element, ElementId,
    FlexDirection, FocusHandle, GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId,
    LayoutId, Overflow, Pixels, Point, ScrollEvent, Style, WeakEntity, Window, canvas, fill, point,
    px, relative, rgba, size,
};
use rweb_flow::fenwick::ScrollAnchor;
use rweb_flow::units::{Lu, Rect};
use rweb_view::{Limits, NodeId, RowRange, Tree};

use super::BrowserWindow;
use super::page::{Holds, holds_focus};
use crate::history::{LeftAt, LeftSpot};
use crate::kept::Kept;
use crate::page::PageFrame;
use crate::scroll::{AreaId, Axis, Key, LINE, Scrolls, Spot, TextLines};
use crate::text_size::TextSize;

pub(super) fn lu(p: Pixels) -> Lu {
    Lu::px(p.into())
}

pub(super) fn to_px(l: Lu) -> Pixels {
    px(l.to_px())
}

fn rect(b: Bounds<Pixels>) -> Rect {
    Rect::new(
        lu(b.origin.x),
        lu(b.origin.y),
        lu(b.size.width),
        lu(b.size.height),
    )
}

/// Where the last frame drew something of the page.
#[derive(Clone, Debug)]
struct Placed {
    at: Rect,
    /// The areas it is in, the innermost first.
    within: Vec<AreaId>,
}

/// The element of the page with the focus, as the last frame drew it.
#[derive(Clone, Debug)]
struct Focused {
    node: NodeId,
    place: Placed,
}

/// What is known of the page for find, while that is open.
#[derive(Default)]
struct Finding {
    /// Of each text that the last frame drew with a line ahead of the reader the byte that one begins
    /// with ([`Scrolls::ahead`]); `None` while no frame noted that.
    ahead: Option<HashMap<NodeId, usize>>,
    /// Where it drew the current match, or the place where that was.
    at: Option<Placed>,
    /// A match was gone to, and no frame was drawn since: it is brought into view after the next one.
    gone_to: bool,
}

/// A long list in the frame being drawn.
#[derive(Default)]
struct Listed {
    /// Its box, and how thick the box's border is: its rows begin inside it.
    laid: Option<(LayoutId, Lu)>,
    /// The rows it holds, in order.
    rows: Vec<(u32, LayoutId)>,
}

/// The lines of a text in the width that the layout of a frame gives it.
pub(super) type InWidth = Box<dyn Fn(Pixels) -> Box<dyn TextLines>>;

/// What of a frame an area can be brought back to: its box, the areas around that, and its lines, if it is a
/// text.
type Shown = (LayoutId, Vec<AreaId>, Option<InWidth>);

/// What a frame lays out, noted while it asks for that, when an area is to be brought back to a place in it.
#[derive(Default)]
struct Laying {
    /// The areas it is inside of, the innermost last.
    within: Vec<AreaId>,
    /// Each area, its own box and that of its content: those in it before it.
    areas: Vec<(AreaId, Axis, LayoutId, LayoutId)>,
    /// The nodes of the texts and pictures these places are in.
    wanted: Vec<NodeId>,
    /// Those of them that are there.
    shown: HashMap<NodeId, Shown>,
    /// The page was left at a text or a picture that it does not have, or not yet: whatever is at its node is
    /// another one.
    lacks: bool,
}

impl Laying {
    /// The node of `spot`, if that is there in area `id`, and the areas around it inside of that one, the
    /// innermost last.
    fn shown_in(&self, id: AreaId, spot: Spot) -> Option<(&Shown, &[AreaId])> {
        let is_another = self.lacks && id == AreaId::Page;
        let shown = self.shown.get(&spot.node).filter(|_| !is_another)?;
        let around = shown.1.iter().position(|area| *area == id)?;
        Some((shown, &shown.1[around + 1..]))
    }
}

#[derive(Default)]
struct State {
    scrolls: Scrolls,
    /// Where the page was left, while it is on its way there.
    left: Option<LeftAt>,
    /// While an area is to be brought back to a line, or to a part of a picture.
    laying: Option<Laying>,
    /// The areas the frame being drawn is inside of, the innermost last.
    drawing: Vec<AreaId>,
    /// The areas the last frame drew, each before those in it.
    drawn: Vec<(AreaId, Hitbox)>,
    /// The long lists of the frame being drawn.
    listed: BTreeMap<NodeId, Listed>,
    focused: Option<Focused>,
    /// The element whose focus was dealt with: brought into view, or left where the pointer
    /// gave it the focus.
    seen: Option<NodeId>,
    /// A container holds more than it shows since this frame, or no longer does: whether Tab
    /// reaches it is decided when it is drawn next.
    stops: bool,
    /// The dialog that is open: the keys move nothing outside it.
    modal: Option<NodeId>,
    /// While find is open.
    finding: Option<Finding>,
}

impl State {
    /// Where the page was left, if it is still on its way there.
    fn left_at(&self) -> Option<&LeftAt> {
        self.left.as_ref().filter(|_| self.scrolls.is_on_its_way())
    }

    /// This frame laid area `id` out: its own box is at `view` and that of its content at `content`. Returns
    /// how far the content is scrolled.
    fn laid(
        &mut self,
        id: AreaId,
        axis: Axis,
        view: Bounds<Pixels>,
        content: Bounds<Pixels>,
        window: &mut Window,
    ) -> Lu {
        for list in self.scrolls.lists_of(id) {
            let Some(Listed {
                laid: Some((laid, border)),
                rows,
            }) = self.listed.remove(&list)
            else {
                continue;
            };
            let top = window.layout_bounds(laid).origin.y - content.origin.y;
            let rows = rows
                .into_iter()
                .map(|(row, laid)| (row, lu(window.layout_bounds(laid).size.height)));
            self.scrolls.listed(list, lu(top) + border, rows);
        }
        let long = match axis {
            Axis::Vertical => content.size.height,
            Axis::Horizontal => content.size.width,
        };
        let before = self.scrolls.thumb(id);
        let at = self.scrolls.laid(id, rect(view), lu(long));
        let thumb = self.scrolls.thumb(id);
        self.stops |= id != AreaId::Page && before.is_some() != thumb.is_some();
        at
    }

    /// Scrolls each area whose reader is to be at a line again, or at a part of a picture, so that this is where
    /// it was, by what the frame laid out: `laying`. One in another goes first, for where a line of it is in
    /// that depends on how far the inner one is scrolled.
    fn put_back(&mut self, laying: Laying, window: &mut Window) {
        for (id, spot) in self.scrolls.wanted_spots() {
            if let Some((_, inner)) = laying.shown_in(id, spot) {
                self.scrolls.read_in(spot, inner);
            }
        }
        let wanted = self.scrolls.wanted_spots();
        for &(id, axis, own, content) in &laying.areas {
            let content = window.layout_bounds(content);
            let own = window.layout_bounds(own);
            self.laid(id, axis, own, content, window);
            let Some((_, spot)) = wanted.iter().find(|(area, _)| *area == id) else {
                continue;
            };
            let at = laying.shown_in(id, *spot).and_then(|(shown, inner)| {
                let (own, _, lines) = shown;
                let own = window.layout_bounds(*own);
                let lines = lines.as_ref().map(|lines| lines(own.size.width));
                let at = spot.at.within(lu(own.size.height), lines.as_deref())?;
                let scrolled: Lu = inner.iter().map(|a| self.scrolls.down(*a)).sum();
                let top = lu(own.origin.y - content.origin.y) - scrolled;
                Some(top + at.start..top + at.end)
            });
            self.scrolls.put(id, at);
        }
    }

    /// What the frame draws now at `bounds`, and the areas it is in.
    fn placed(&self, bounds: Bounds<Pixels>) -> Placed {
        Placed {
            at: rect(bounds),
            within: self.drawing.iter().rev().copied().collect(),
        }
    }
}

/// Where the page shown is scrolled to, and what its last frame drew. Cheap to clone: every
/// clone is the same one.
#[derive(Clone, Default)]
pub(super) struct PageScrolls(Rc<RefCell<State>>);

impl PageScrolls {
    /// A page at its top, or where its history entry says its reader was. It is drawn with texts of `size`.
    pub(super) fn new(left: Option<LeftAt>, size: TextSize) -> Self {
        let mut state = State::default();
        state.scrolls.resize(size);
        if let Some(left) = &left {
            state.scrolls.restore(left.anchor);
        }
        state.left = left;
        Self(Rc::new(RefCell::new(state)))
    }

    /// The page is `page` in this frame, with texts of `size`.
    pub(super) fn sync(&self, page: &PageFrame, size: TextSize) {
        let state = &mut *self.0.borrow_mut();
        state.modal = page.controls().modal(page.tree());
        let scrolls = &mut state.scrolls;
        let left = &mut state.left;
        left.take_if(|_| !scrolls.is_on_its_way());
        let lacks = |left: &LeftAt| {
            left.spot.as_ref().is_some_and(|left| {
                let shows = page.shows(left.spot.node);
                shows.is_none_or(|shows| *shows != *left.shows)
            })
        };
        // Its line is not in it, and it is as far down as it was: that is what the user reads by now, and has
        // them at at the next size. But at the size it was left at that is the place itself.
        left.take_if(|left| {
            let gives_up = size != scrolls.text_size()
                && size != left.text_size
                && scrolls.is_there_without_spot()
                && lacks(left);
            if gives_up {
                scrolls.stay();
            }
            gives_up
        });
        scrolls.resize(size);
        scrolls.sync(page.tree(), page.hidden(), page.is_interactive());
        if let Some(left) = left {
            // At the same size how far it was scrolled says all.
            let line = left.spot.as_ref().filter(|_| left.text_size != size);
            if let Some(line) = line.filter(|_| !scrolls.awaits_spot()) {
                scrolls.restore_spot(line.spot);
            }
        }
        // It may show something else by now, at whatever size.
        let waits = left.as_ref().filter(|_| scrolls.awaits_spot());
        let lacks = waits.is_some_and(lacks);
        let wanted: Vec<_> = scrolls
            .wanted_spots()
            .iter()
            .map(|(_, spot)| spot.node)
            .collect();
        state.laying = (!wanted.is_empty()).then(|| Laying {
            wanted,
            lacks,
            ..Laying::default()
        });
    }

    /// This frame asks for the layout of the text of node `node`, or of its picture, whose box is `laid` there.
    /// `lines` answers with the lines of a text once all is laid out.
    pub(super) fn lays(
        &self,
        node: NodeId,
        laid: LayoutId,
        lines: impl FnOnce() -> Option<InWidth>,
    ) {
        if let Some(laying) = &mut self.0.borrow_mut().laying
            && laying.wanted.contains(&node)
        {
            let shown = (laid, laying.within.clone(), lines());
            laying.shown.insert(node, shown);
        }
    }

    /// The page was started again: it knows of nothing its lists asked for.
    pub(super) fn restarted(&self) {
        self.0.borrow_mut().scrolls.restarted();
    }

    /// The empty room of list `list` in this frame: above each row it holds, and below the last.
    pub(super) fn rooms(&self, list: NodeId) -> Vec<Lu> {
        self.0.borrow().scrolls.rooms(list)
    }

    /// Where the page's content is in the window, from its top to its bottom ([`Scrolls::page_span`]).
    pub(super) fn page_span(&self) -> (Pixels, Pixels) {
        let (top, bottom) = self.0.borrow().scrolls.page_span();
        (to_px(top), to_px(bottom))
    }

    /// Whether container `node` holds more than it shows, as the last frame drew it.
    pub(super) fn overflows(&self, node: NodeId) -> bool {
        self.0.borrow().scrolls.thumb(AreaId::Node(node)).is_some()
    }

    /// The page was asked for `rows` of list `list`.
    pub(super) fn asked(&self, list: NodeId, rows: RowRange) {
        self.0.borrow_mut().scrolls.asked(list, rows);
    }

    /// The rows the last frame showed that the page is to be asked for, and their list.
    fn wanted(&self) -> Option<(NodeId, RowRange)> {
        let max = Limits::DEFAULT.max_list_rows;
        self.0.borrow_mut().scrolls.wanted(max)
    }

    /// `list`, the box of long list `node` with a border `border` thick, noted as this frame lays
    /// it out.
    pub(super) fn list(
        &self,
        node: NodeId,
        border: Lu,
        list: impl IntoElement,
    ) -> impl IntoElement {
        Noted {
            scrolls: self.clone(),
            what: Note::List { node, border },
            element: list.into_any_element(),
        }
    }

    /// `row`, row `index` of long list `list`, noted as this frame lays it out.
    pub(super) fn row(&self, list: NodeId, index: u32, row: impl IntoElement) -> impl IntoElement {
        Noted {
            scrolls: self.clone(),
            what: Note::Row { list, index },
            element: row.into_any_element(),
        }
    }

    /// `picture`, the box of the picture that node `node` is, noted as this frame lays it out and draws it.
    pub(super) fn picture(&self, node: NodeId, picture: impl IntoElement) -> impl IntoElement {
        Noted {
            scrolls: self.clone(),
            what: Note::Picture { node },
            element: picture.into_any_element(),
        }
    }

    /// Where the page is scrolled to, as its history entry keeps it, and how large its texts are there. Of one
    /// that is on its way to where it was left that is this place.
    pub(super) fn place(&self) -> (ScrollAnchor, TextSize) {
        let state = self.0.borrow();
        match state.left_at() {
            Some(left) => (left.anchor, left.text_size),
            None => (state.scrolls.anchor(), state.scrolls.text_size()),
        }
    }

    /// All that the entry keeps of where its reader is. `page` is what it shows.
    pub(super) fn left_at(&self, page: Option<&PageFrame>) -> LeftAt {
        let state = self.0.borrow();
        if let Some(left) = state.left_at() {
            return left.clone();
        }
        let scrolls = &state.scrolls;
        let spot = scrolls.spot(AreaId::Page).and_then(|spot| {
            let shows = page?.shows(spot.node)?.into();
            Some(LeftSpot { spot, shows })
        });
        LeftAt {
            anchor: scrolls.anchor(),
            text_size: scrolls.text_size(),
            spot,
        }
    }

    /// The user pressed `key`, with the focus where the last frame drew it: whether something
    /// moved.
    pub(super) fn key(&self, key: Key) -> bool {
        let state = &mut *self.0.borrow_mut();
        let page = [state.modal.map_or(AreaId::Page, AreaId::Node)];
        let within = state
            .focused
            .as_ref()
            .map_or(&page[..], |f| &f.place.within);
        state.scrolls.key(key, within)
    }

    /// The user typed in the element with the focus: it is brought into view again if it was
    /// scrolled away.
    pub(super) fn typed(&self) {
        self.stay();
        self.0.borrow_mut().seen = None;
    }

    /// The user did something in the page as it is: it goes to no place it was left at any more
    /// ([`Scrolls::stay`]).
    pub(super) fn stay(&self) {
        self.0.borrow_mut().scrolls.stay();
    }

    /// The browser gave the focus back to element `node`, where the user had left it: it stays where
    /// it is, in view or not, for the user may have read on since.
    pub(super) fn focus_returned(&self, node: NodeId) {
        self.0.borrow_mut().seen = Some(node);
    }

    /// Find is `open` in this frame, or is not: only while it is is anything noted for it.
    pub(super) fn finding(&self, open: bool) {
        let finding = &mut self.0.borrow_mut().finding;
        if open {
            finding.get_or_insert_default();
        } else {
            *finding = None;
        }
    }

    /// This frame draws the text of node `node` at `bounds`, with these `lines`, which are asked for what
    /// is in the middle of it only.
    pub(super) fn text(&self, node: NodeId, bounds: Bounds<Pixels>, lines: &dyn TextLines) {
        let state = &mut *self.0.borrow_mut();
        let placed = state.placed(bounds);
        let (at, within) = (placed.at, &placed.within);
        state.scrolls.drew(node, at, within, Some(lines));
        let Some(ahead) = state.finding.as_mut().and_then(|f| f.ahead.as_mut()) else {
            return;
        };
        let from = state.scrolls.ahead(at, within);
        let from = from.and_then(|y| {
            if y <= at.y {
                Some(0)
            } else {
                Some(lines.first_from(y - at.y)?.0)
            }
        });
        ahead.extend(from.map(|from| (node, from)));
    }

    /// This frame draws the place find is at in the page at `bounds`.
    pub(super) fn find_at(&self, bounds: Bounds<Pixels>) {
        let state = &mut *self.0.borrow_mut();
        let placed = state.placed(bounds);
        if let Some(finding) = &mut state.finding {
            finding.at = Some(placed);
        }
    }

    /// Whether a frame drew the page since find opened, so that [`PageScrolls::ahead`] and
    /// [`PageScrolls::shows_place`] can be asked.
    pub(super) fn is_known(&self) -> bool {
        let state = self.0.borrow();
        state.finding.as_ref().is_some_and(|f| f.ahead.is_some())
    }

    /// With which byte the first line of text `node` begins that is ahead of the reader.
    pub(super) fn ahead(&self, node: NodeId) -> Option<usize> {
        let state = self.0.borrow();
        let ahead = state.finding.as_ref()?.ahead.as_ref()?;
        ahead.get(&node).copied()
    }

    /// Whether the place find is at is in view.
    pub(super) fn shows_place(&self) -> bool {
        let state = self.0.borrow();
        let at = state.finding.as_ref().and_then(|f| f.at.as_ref());
        at.is_some_and(|at| state.scrolls.shows(at.at, &at.within))
    }

    /// Find went to a match: it is brought into view once a frame drew it, and stays where it is after
    /// that.
    pub(super) fn match_gone_to(&self) {
        let finding = &mut self.0.borrow_mut().finding;
        finding.get_or_insert_default().gone_to = true;
    }

    /// The match find went to does not count any more. If no frame drew it nobody saw it, and none scrolls
    /// to where it is.
    pub(super) fn match_left(&self) {
        if let Some(finding) = &mut self.0.borrow_mut().finding
            && std::mem::take(&mut finding.gone_to)
        {
            finding.at = None;
        }
    }

    /// Whether a match was gone to that this frame draws. Of one gone to from now on a later one does.
    fn draws_match(&self) -> bool {
        let finding = &mut self.0.borrow_mut().finding;
        (finding.as_mut()).is_some_and(|finding| std::mem::take(&mut finding.gone_to))
    }

    /// The last frame is drawn, and the last thing the user did was with the keyboard or not.
    /// Whatever got the focus since the frame before is brought into view, unless the pointer
    /// gave it: what was clicked stays under it. Who went there with the keyboard is there from then on, also
    /// where it is in view already. So is the match that was `gone_to`, whatever the user
    /// did, unless it is in view already. Returns whether something moved: then the page is to be drawn
    /// again.
    fn drawn(&self, keyboard: bool, gone_to: bool) -> bool {
        let state = &mut *self.0.borrow_mut();
        let focused = state.focused.as_ref();
        let before = std::mem::replace(&mut state.seen, focused.map(|f| f.node));
        let new = focused.filter(|f| keyboard && before != Some(f.node));
        let finding = state.finding.as_ref().filter(|_| gone_to);
        if let Some(at) = finding.and_then(|f| f.at.as_ref()) {
            // The user looks at it, also where it is in view already: nothing moves away from there.
            state.scrolls.stay();
            return !state.scrolls.shows(at.at, &at.within)
                && state.scrolls.reveal(at.at, &at.within);
        }
        new.is_some_and(|to| {
            state.scrolls.stay();
            state.scrolls.reveal(to.place.at, &to.place.within)
        })
    }

    /// Where a menu of the element with the focus stands in the window: right below where the last frame
    /// drew that.
    pub(super) fn below_focused(&self) -> Option<Point<Pixels>> {
        let state = self.0.borrow();
        let at = state.focused.as_ref()?.place.at;
        Some(point(to_px(at.x), to_px(at.bottom())))
    }

    /// An element, as large as the one it is put in, that notes where node `id`, which has the
    /// focus, is drawn.
    pub(super) fn focused(&self, id: NodeId) -> impl IntoElement + use<> {
        let state = self.0.clone();
        canvas(
            move |bounds, _, _| {
                let state = &mut *state.borrow_mut();
                let mut place = state.placed(bounds);
                // A scroll container with the focus is the first its keys move.
                place.within.insert(0, AreaId::Node(id));
                state.focused = Some(Focused { node: id, place });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

/// What a frame needs to draw an area, beside its content.
#[derive(Clone)]
pub(super) struct Around {
    pub(super) scrolls: PageScrolls,
    pub(super) window: WeakEntity<BrowserWindow>,
    pub(super) tab: u64,
}

/// What [`Noted`] notes.
#[derive(Clone, Copy)]
enum Note {
    List { node: NodeId, border: Lu },
    Row { list: NodeId, index: u32 },
    Picture { node: NodeId },
}

/// An element, as it is, whose place in the frame's layout is noted, which the area it scrolls with
/// reads before it is drawn. Of a picture it is noted too where it is drawn.
struct Noted {
    scrolls: PageScrolls,
    what: Note,
    element: AnyElement,
}

impl IntoElement for Noted {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Noted {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let laid = self.element.request_layout(window, cx);
        let listed = |id, f: &dyn Fn(&mut Listed)| {
            f(self.scrolls.0.borrow_mut().listed.entry(id).or_default());
        };
        match self.what {
            Note::List { node, border } => listed(node, &|l| l.laid = Some((laid, border))),
            Note::Row { list, index } => listed(list, &|l| l.rows.push((index, laid))),
            Note::Picture { node } => self.scrolls.lays(node, laid, || None),
        }
        (laid, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Note::Picture { node } = self.what {
            let state = &mut *self.scrolls.0.borrow_mut();
            let Placed { at, within } = state.placed(bounds);
            state.scrolls.drew(node, at, &within, None);
        }
        self.element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element.paint(window, cx);
    }
}

/// A scroll area: its content, as long as it is, seen through the room the area has. The page's
/// takes all the room there is; a container's is a part of the box it is put in, a flex column.
pub(super) struct Area {
    id: AreaId,
    axis: Axis,
    around: Around,
    content: AnyElement,
}

impl Area {
    pub(super) fn new(id: AreaId, axis: Axis, around: Around, content: impl IntoElement) -> Self {
        Self {
            id,
            axis,
            around,
            content: content.into_any_element(),
        }
    }
}

impl IntoElement for Area {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Area {
    type RequestLayoutState = LayoutId;
    /// The thumb of its scroll bar.
    type PrepaintState = Option<Bounds<Pixels>>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, LayoutId) {
        {
            let state = &mut *self.around.scrolls.0.borrow_mut();
            if self.id == AreaId::Page {
                state.listed.clear();
            }
            if let Some(laying) = &mut state.laying {
                laying.within.push(self.id);
            }
        }
        let content = self.content.request_layout(window, cx);
        let mut style = Style {
            display: Display::Flex,
            flex_direction: match self.axis {
                Axis::Vertical => FlexDirection::Column,
                Axis::Horizontal => FlexDirection::Row,
            },
            // Its content's length is not its own.
            overflow: Point {
                x: Overflow::Hidden,
                y: Overflow::Hidden,
            },
            ..Style::default()
        };
        style.size.width = relative(1.).into();
        if self.id == AreaId::Page {
            style.size.height = relative(1.).into();
        } else {
            // As high as its content, or as its box lets it be.
            style.flex_grow = 1.;
        }
        let own = window.request_layout(style, [content], cx);
        if let Some(laying) = &mut self.around.scrolls.0.borrow_mut().laying {
            laying.within.pop();
            laying.areas.push((self.id, self.axis, own, content));
        }
        (own, content)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        content: &mut LayoutId,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Bounds<Pixels>> {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let content = window.layout_bounds(*content);
        let (at, thumb) = {
            let state = &mut *self.around.scrolls.0.borrow_mut();
            if self.id == AreaId::Page {
                if let Some(laying) = state.laying.take() {
                    state.put_back(laying, window);
                }
                state.drawing.clear();
                state.drawn.clear();
                state.focused = None;
                if let Some(finding) = &mut state.finding {
                    finding.ahead = Some(HashMap::new());
                    finding.at = None;
                }
            }
            state.drawing.push(self.id);
            state.drawn.push((self.id, hitbox));
            let at = state.laid(self.id, self.axis, bounds, content, window);
            (at, state.scrolls.thumb(self.id))
        };
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            let at = match self.axis {
                Axis::Vertical => point(px(0.), -to_px(at)),
                Axis::Horizontal => point(-to_px(at), px(0.)),
            };
            window.with_element_offset(at, |window| {
                self.content.prepaint(window, cx);
            });
        });
        self.around.scrolls.0.borrow_mut().drawing.pop();
        if self.id == AreaId::Page {
            let Around {
                scrolls,
                window: browser,
                tab,
            } = self.around.clone();
            let gone_to = scrolls.draws_match();
            // The focus moves once per press, rows are asked for once per range, and find goes to one
            // match per step, so most frames do nothing here.
            window.defer(cx, move |window, cx| {
                if std::mem::take(&mut scrolls.0.borrow_mut().stops) {
                    let _ = browser.update(cx, |_, cx| cx.notify());
                }
                if scrolls.drawn(window.last_input_was_keyboard(), gone_to) {
                    let _ = browser.update(cx, |w, cx| w.page_scrolled(tab, cx));
                } else if let Some((list, rows)) = scrolls.wanted() {
                    let _ = browser.update(cx, |w, cx| w.page_viewport(tab, list, rows, cx));
                }
            });
        }
        let (axis, thick) = (self.axis, px(6.));
        thumb.map(|(from, long)| match axis {
            Axis::Vertical => Bounds::new(
                point(bounds.right() - thick - px(2.), bounds.top() + to_px(from)),
                size(thick, to_px(long)),
            ),
            Axis::Horizontal => Bounds::new(
                point(
                    bounds.left() + to_px(from),
                    bounds.bottom() - thick - px(2.),
                ),
                size(to_px(long), thick),
            ),
        })
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut LayoutId,
        thumb: &mut Option<Bounds<Pixels>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.id == AreaId::Page {
            // Before the content's own listeners are added, so after them when an event bubbles:
            // a text field that scrolls has taken what it uses.
            let around = self.around.clone();
            window.on_mouse_event(move |ev: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                let moved = {
                    let state = &mut *around.scrolls.0.borrow_mut();
                    let over = state.drawn.iter().rev();
                    let over: Vec<AreaId> = over
                        .filter(|(_, hitbox)| hitbox.should_handle_scroll(window))
                        .map(|(area, _)| *area)
                        .collect();
                    let by = ev.delta.pixel_delta(to_px(LINE));
                    state.scrolls.wheel(&over, (-lu(by.x), -lu(by.y)))
                };
                if moved {
                    cx.stop_propagation();
                    let _ = around
                        .window
                        .update(cx, |w, cx| w.page_scrolled(around.tab, cx));
                }
            });
        }
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            self.content.paint(window, cx);
            if let Some(thumb) = thumb {
                window.paint_quad(fill(*thumb, rgba(0x0000_0040)));
            }
        });
    }
}

/// The focus of the page's elements: each that takes it has a handle of its own, so the window
/// knows which one has it.
#[derive(Default)]
pub(super) struct PageFocus {
    held: Kept<Held>,
}

/// The focus of one node.
struct Held {
    holds: Holds,
    handle: FocusHandle,
}

impl PageFocus {
    /// Forgets every handle: another page shows.
    pub(super) fn clear(&mut self) {
        self.held.clear();
    }

    /// Gives each node of `tree` that takes the focus a handle, and forgets those of nodes gone.
    /// The handle of a node goes along when the page was started again ([`Kept::sync`]), and the
    /// focus with it.
    pub(super) fn sync(&mut self, tree: &Tree, cx: &mut Context<BrowserWindow>) {
        let nodes: Vec<_> = tree
            .walk()
            .filter_map(|(id, n, _)| Some((id, n.props().key(), holds_focus(n)?)))
            .collect();
        self.held
            .sync(nodes.iter().map(|(id, key, _)| (*id, *key)), |_| Held {
                holds: Holds::Itself,
                handle: cx.focus_handle(),
            });
        for (id, _, holds) in nodes {
            if let Some(held) = self.held.get_mut(id) {
                held.holds = holds;
            }
        }
    }

    /// The handle of node `id`.
    pub(super) fn get(&self, id: NodeId) -> Option<&FocusHandle> {
        self.held.get(id).map(|held| &held.handle)
    }

    /// Whether `handle` is that of a node.
    pub(super) fn has(&self, handle: &FocusHandle) -> bool {
        self.held.iter().any(|(_, held)| held.handle == *handle)
    }

    /// The node with the focus.
    pub(super) fn node(&self, window: &Window, cx: &App) -> Option<NodeId> {
        self.held_by(window, cx).map(|(id, _)| id)
    }

    /// Whether what has the focus is activated with Space. A scroll container is not: Space
    /// scrolls it.
    pub(super) fn takes_space(&self, window: &Window, cx: &App) -> bool {
        let held = self.held_by(window, cx);
        held.is_some_and(|(_, held)| held.holds != Holds::ToScroll)
    }

    fn held_by(&self, window: &Window, cx: &App) -> Option<(NodeId, &Held)> {
        let has_it = |held: &Held| match held.holds {
            Holds::Itself | Holds::ToScroll => held.handle.is_focused(window),
            Holds::Within => held.handle.contains_focused(window, cx),
        };
        let mut held = self.held.iter();
        held.find(|(_, held)| has_it(held))
    }
}
