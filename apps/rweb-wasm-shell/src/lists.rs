//! The long lists of an interactive page (`docs/VIEW.md`, section 16), once the shell has the
//! page: the rows a list holds are put where they are among all it has, with empty room for
//! the others, and the page is asked for the rows the user scrolled to.
//!
//! Where rows are and which to ask for is [`rweb_view::list`]'s, as in the desktop browser.
//! The browser the shell runs in scrolls, and the shell reads where it is; the shell scrolls
//! only to keep what the user reads where it is, when rows above it come, go or turn out
//! taller than they were thought to be. While the browser scrolls it does not even that, since
//! the two would be at the same thing (a key glides to the end of the page, a finger's momentum
//! runs out): the list leaves as much more or less room above its rows instead
//! (its slack), and once the browser is done the shell takes that back and scrolls by it.
//! Without the shell a list is the rows it holds and what it says of the others, and it is that
//! again when the page stops.
//!
//! A page the shell loads again is another document, which the browser shows from its top, or as far
//! down as the rows it holds reach. Where the user was goes along ([`Place`]), by what the two
//! documents have in common: the keys of what scrolls and of the list, and the row at its top. The
//! new page is scrolled there as soon as it has them, unless the user went on in it first
//! ([`Layout::touched`]).
//!
//! What a closed disclosure hides ([`rweb_view::Controls::hidden`]) has no place in the page: a
//! list there is neither measured nor asked for, and nothing at the top of a view is a place in
//! it; a row there has no height, and the room above it is the next row's.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use rweb_view::behaviour;
use rweb_view::list::{Landmark, ListRows, Seen, UNITS, landmark};
use rweb_view::overlay::OverlayKind;
use rweb_view::vocab::ScrollAxis;
use rweb_view::{Element, Limits, NodeId, RowRange, Tree};

/// What the lists measure in the page, and where they put what. Lengths are in
/// [`rweb_view::list::UNITS`]. An `area` is what scrolls up and down: a scroll container, or
/// the window when `None`.
pub trait Layout {
    /// How high node `node`'s element is.
    fn height(&self, node: NodeId) -> Option<i64>;

    /// How far from its top `area` is scrolled.
    fn scrolled(&self, area: Option<NodeId>) -> i64;

    /// Whether the browser scrolls something now, and is not done. [`crate::Shell::look`] is
    /// called when it is.
    fn scrolling(&self) -> bool;

    /// What `area` shows, from where to where, below the top of what list `list` holds (either
    /// may be outside it).
    fn seen(&self, list: NodeId, area: Option<NodeId>) -> Option<(i64, i64)>;

    /// Leaves empty room in list `list`: above each of `rows`, and `after` the last.
    fn set_room(&mut self, list: NodeId, rows: &[(NodeId, i64)], after: i64);

    /// Shows node `node`, a `list_rest`, or not.
    fn show_rest(&mut self, node: NodeId, shown: bool);

    /// The shell keeps what the user reads in `area` where it is, not the browser.
    fn keep_place(&mut self, area: Option<NodeId>);

    /// Scrolls `area` down by `by` (up when negative).
    fn scroll_by(&mut self, area: Option<NodeId>, by: i64);

    /// How far scroll container `node` is scrolled sideways.
    fn scrolled_across(&self, node: NodeId) -> i64;

    /// Scrolls container `node` sideways, to `to`.
    fn scroll_across(&mut self, node: NodeId, to: i64);

    /// Whether the user did anything in this document yet: pressed a key or a button, touched it or
    /// turned the wheel.
    fn touched(&self) -> bool;

    /// Whether the document is still being loaded. Until it is, a browser that shows an address
    /// again may put the window as many pixels down as it was. [`crate::Shell::look`] is called
    /// when it is.
    fn loading(&self) -> bool;

    /// Has [`crate::Shell::look`] called before the browser draws next.
    fn look_soon(&mut self);
}

/// One list.
#[derive(Debug, Default)]
struct List {
    rows: ListRows,
    /// What it scrolls in: the innermost, and those around that, the window last.
    areas: Vec<Option<NodeId>>,
    /// It shows, as far as disclosures go.
    shown: bool,
    /// How much more room is left above the first row it holds than there should be (less, when
    /// negative): what the shell did not scroll by while the browser scrolls.
    slack: i64,
}

impl List {
    /// What it scrolls with.
    fn area(&self) -> Option<NodeId> {
        self.areas.first().copied().flatten()
    }

    /// What `area` shows of it, list `id`, by where its rows should be.
    fn seen(&self, id: NodeId, area: Option<NodeId>, view: &dyn Layout) -> Option<(i64, i64)> {
        let (top, bottom) = view.seen(id, area)?;
        let slack = if top > 0 { self.slack.min(top) } else { 0 };
        Some((top - slack, bottom - slack))
    }
}

/// Scrolls `area` down by `by`. Less than a pixel stays: a browser may keep only whole ones.
fn scroll(view: &mut dyn Layout, area: Option<NodeId>, by: i64) {
    if by.abs() >= UNITS {
        view.scroll_by(area, by);
    }
}

/// What is at the top of an area: a place in the list that is the nearest above it.
#[derive(Clone, Copy, Debug)]
struct Kept {
    area: Option<NodeId>,
    list: NodeId,
    mark: Landmark,
}

/// The most places a page leaves the one that is loaded again.
pub const MAX_PLACES: usize = 64;

/// The most a [`Place`] can be scrolled: far more than a browser lays out.
pub const MAX_LENGTH: i64 = 1 << 40;

/// Where something that scrolls is scrolled to, in words that another document of the same page
/// understands ([`Lists::places`]). Lengths are in [`rweb_view::list::UNITS`]. A `key` is a node's
/// key, or `None` for the only one of its kind that has none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Place {
    /// The window, with this at its top. Without a list, the browser keeps the place itself.
    Window(AtRow),
    /// A scroll container with a list, with this at its top.
    Rows {
        /// The container's key.
        key: Option<String>,
        /// What is at its top.
        at: AtRow,
        /// How far it is scrolled sideways.
        across: i64,
    },
    /// Any other scroll container.
    Offset {
        /// Its key.
        key: Option<String>,
        /// How far it is scrolled down.
        down: i64,
        /// And sideways.
        across: i64,
    },
}

/// A place in a long list ([`Landmark`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AtRow {
    /// The list's key.
    list: Option<String>,
    /// Which of its rows, or its end.
    row: Option<u32>,
    /// How far below the top of that.
    below: i64,
}

impl Place {
    /// Whether every length in it is one a page can be scrolled by. What was written by another
    /// than the shell may say anything.
    pub fn is_possible(&self) -> bool {
        let (down, across) = match self {
            Self::Window(at) => (at.below, 0),
            Self::Rows { at, across, .. } => (at.below, *across),
            Self::Offset { down, across, .. } => (*down, *across),
        };
        (0..=MAX_LENGTH).contains(&down) && (-MAX_LENGTH..=MAX_LENGTH).contains(&across)
    }
}

/// The one node of `tree` that is drawn as `element` and has key `key`: what it is known by in
/// another document of its page.
fn known(tree: &Tree, element: Element, key: Option<&str>) -> Option<NodeId> {
    let mut found = tree
        .walk()
        .filter(|(_, n, _)| n.kind().drawn() == Some(element) && n.props().key() == key)
        .map(|(id, _, _)| id);
    let one = found.next()?;
    found.next().is_none().then_some(one)
}

/// The key of node `id`, drawn as `element`, if it is [`known`] by it.
fn key_of(tree: &Tree, element: Element, id: NodeId) -> Option<Option<String>> {
    let key = tree.get(id)?.props().key();
    known(tree, element, key).map(|_| key.map(str::to_owned))
}

/// The page's lists. See the module documentation.
#[derive(Debug, Default)]
pub struct Lists {
    /// In document order.
    lists: Vec<(NodeId, List)>,
    /// What was at the top of each area before what shows changed: it stays there after it.
    kept: Vec<Kept>,
    /// What the closed disclosures of the page hide.
    hidden: BTreeSet<NodeId>,
    /// Where the page before this one was, as far as this one was not scrolled there yet.
    waits: Vec<Place>,
}

/// The rows list `list` holds, in order: the nodes, and which rows they are.
fn held(tree: &Tree, list: NodeId) -> (Vec<NodeId>, Vec<u32>) {
    let children = tree.get(list).map_or(&[][..], |n| n.children());
    children
        .iter()
        .filter_map(|c| {
            let n = tree.get(*c)?;
            (n.kind().drawn() == Some(Element::Row)).then_some((*c, n.props().row_index()?))
        })
        .unzip()
}

/// Shows what list `list` says of the rows it does not hold, or not.
fn show_rest(tree: &Tree, view: &mut dyn Layout, list: NodeId, shown: bool) {
    for c in tree.get(list).map_or(&[][..], |n| n.children()) {
        if tree.get(*c).and_then(|c| c.kind().drawn()) == Some(Element::ListRest) {
            view.show_rest(*c, shown);
        }
    }
}

/// What node `id` scrolls in: the containers around it that scroll up and down, the innermost
/// first, and the window. A dialog, popover or menu is one, and is in no other but the window.
fn areas(tree: &Tree, id: NodeId) -> Vec<Option<NodeId>> {
    let mut areas = Vec::new();
    let mut up = tree.get(id).and_then(|n| n.parent());
    while let Some((id, n)) = up.and_then(|id| Some((id, tree.get(id)?))) {
        if OverlayKind::of(n.kind()).is_some() {
            areas.push(Some(id));
            break;
        }
        if n.kind().drawn() == Some(Element::Scroll)
            && n.props().scroll_axis() != Some(ScrollAxis::Horizontal)
        {
            areas.push(Some(id));
        }
        up = n.parent();
    }
    areas.push(None);
    areas
}

impl Lists {
    /// A batch or the user is about to change what shows of the page: notes what is at the top of
    /// each area.
    pub fn before(&mut self, view: &dyn Layout) {
        self.kept = self.marks(view);
    }

    /// What is at the top of each area.
    fn marks(&self, view: &dyn Layout) -> Vec<Kept> {
        let mut areas: BTreeMap<Option<NodeId>, Vec<(NodeId, i64, &List)>> = BTreeMap::new();
        for (id, list) in &self.lists {
            // An area at its very top stays there: what comes above the rest shows.
            if list.shown
                && view.scrolled(list.area()) > 0
                && let Some((top, _)) = list.seen(*id, list.area(), view)
            {
                areas
                    .entry(list.area())
                    .or_default()
                    .push((*id, -top, list));
            }
        }
        let kept = areas.into_iter().filter_map(|(area, lists)| {
            let lists = lists.iter().map(|(id, at, l)| (*id, *at, &l.rows.heights));
            landmark(lists, 0).map(|(list, mark)| Kept { area, list, mark })
        });
        kept.collect()
    }

    /// A batch changed the page, which `tree` is now, with `hidden` hidden: its lists are as they
    /// say, and leave the room of the rows they do not hold. Until then nothing may be measured: the
    /// browser would lay the page out without that room, and leave nothing scrolled further than
    /// there is content.
    pub fn after(&mut self, tree: &Tree, hidden: &BTreeSet<NodeId>, view: &mut dyn Layout) {
        self.hidden.clone_from(hidden);
        let mut before: BTreeMap<NodeId, List> =
            std::mem::take(&mut self.lists).into_iter().collect();
        for (id, n, _, shown) in behaviour::walk(tree, hidden) {
            if n.kind().drawn() != Some(Element::List) {
                continue;
            }
            let mut list = before.remove(&id).unwrap_or_default();
            let total = n.props().total_rows().unwrap_or(0);
            let height = i64::from(n.props().row_height().unwrap_or(1)) * UNITS;
            list.rows.declare(total, height);
            list.areas = areas(tree, id);
            list.shown = shown;
            view.keep_place(list.area());
            show_rest(tree, view, id, false);
            self.lists.push((id, list));
        }
        self.leave_room(tree, view);
    }

    /// What the batch changed shows ([`Lists::after`], and what is open over the page): the rows
    /// the lists hold are where they are, and what was at the top of each area is there again.
    pub fn shown(&mut self, tree: &Tree, view: &mut dyn Layout) {
        self.measure(tree, view);
        let kept = std::mem::take(&mut self.kept);
        self.keep(tree, view, &kept);
        self.go(tree, view, false);
        if !(self.lists.is_empty() && self.waits.is_empty()) {
            view.look_soon();
        }
    }

    /// Where the page, `tree`, is scrolled to, for the one that is loaded in its place: the window
    /// first, then what else scrolls, in document order.
    pub fn places(&self, tree: &Tree, view: &dyn Layout) -> Vec<Place> {
        let kept = self.marks(view);
        let at_row = |area: Option<NodeId>| {
            let k = kept.iter().find(|k| k.area == area)?;
            Some(AtRow {
                list: key_of(tree, Element::List, k.list)?,
                row: k.mark.row,
                below: k.mark.below,
            })
        };
        let containers = tree
            .walk()
            .filter(|(_, n, _)| n.kind().drawn() == Some(Element::Scroll))
            .filter_map(|(id, _, _)| {
                let (down, across) = (view.scrolled(Some(id)), view.scrolled_across(id));
                if (down, across) == (0, 0) {
                    return None;
                }
                let key = key_of(tree, Element::Scroll, id)?;
                Some(match at_row(Some(id)) {
                    Some(at) => Place::Rows { key, at, across },
                    None => Place::Offset { key, down, across },
                })
            });
        let window = at_row(None).map(Place::Window);
        window
            .into_iter()
            .chain(containers)
            .take(MAX_PLACES)
            .collect()
    }

    /// The page before this one was at `places`: this one is scrolled there as soon as it has what
    /// they are about.
    pub fn go_to(&mut self, places: Vec<Place>) {
        self.waits = places;
    }

    /// Scrolls the page to the places the one before it was at, as far as it has what they are about.
    /// Once the user did something here, where they were before is not where they want to be. What
    /// else comes before the browser draws, such as a notice above a list, may move the page still:
    /// it is there when that is about to happen (`draws`).
    fn go(&mut self, tree: &Tree, view: &mut dyn Layout, draws: bool) {
        if self.waits.is_empty() || view.scrolling() {
            return;
        }
        let waits = std::mem::take(&mut self.waits);
        if view.touched() {
            return;
        }
        let loading = view.loading();
        for place in waits {
            let there = self.go_there(tree, view, &place);
            // The browser may put the window elsewhere until the page is loaded.
            let moves = !draws || loading && matches!(place, Place::Window(_));
            if !there || moves {
                self.waits.push(place);
            }
        }
    }

    /// Scrolls the page to `place`. Returns `false` when it has not what that is about, or not the
    /// row, so that it is only about there; or when there is nothing to scroll yet.
    fn go_there(&mut self, tree: &Tree, view: &mut dyn Layout, place: &Place) -> bool {
        let (area, across) = match place {
            Place::Window(_) => (None, 0),
            Place::Rows { key, across, .. } | Place::Offset { key, across, .. } => {
                match known(tree, Element::Scroll, key.as_deref()) {
                    Some(node) => (Some(node), *across),
                    None => return false,
                }
            }
        };
        let mut there = true;
        match place {
            Place::Window(at) | Place::Rows { at, .. } => {
                let known = known(tree, Element::List, at.list.as_deref());
                let mut lists = self.lists.iter();
                let found = lists.find(|(id, l)| {
                    Some(*id) == known && l.shown && l.area() == area && l.rows.heights.total() > 0
                });
                let Some((list, l)) = found else {
                    return false;
                };
                let total = l.rows.heights.total();
                let mark = Landmark {
                    row: at.row,
                    below: at.below,
                };
                let list = *list;
                self.keep(tree, view, &[Kept { area, list, mark }]);
                // How high a row is that is not held is a guess, and the place may be further down
                // in it than that.
                let guessed = |row| row < total && !held(tree, list).1.contains(&row);
                there = !at.row.is_some_and(guessed);
            }
            Place::Offset { down, .. } => {
                let by = *down - view.scrolled(area);
                scroll(view, area, by);
            }
        }
        if let Some(node) = area {
            if across != 0 {
                view.scroll_across(node, across);
            }
            there &= (view.scrolled(area), view.scrolled_across(node)) != (0, 0);
        }
        there
    }

    /// The user opened or closed a disclosure, and `hidden` is hidden now: the lists leave their
    /// room before anything is measured, as after a batch ([`Lists::after`]), and what was at the top
    /// of each area is there again. The rows that show now are measured when the lists are looked at,
    /// before the browser draws.
    pub fn hide(&mut self, tree: &Tree, hidden: &BTreeSet<NodeId>, view: &mut dyn Layout) {
        self.hidden.clone_from(hidden);
        for (id, _, _, shown) in behaviour::walk(tree, hidden) {
            if let Some((_, list)) = self.lists.iter_mut().find(|(list, _)| *list == id) {
                list.shown = shown;
            }
        }
        self.leave_room(tree, view);
        let kept = std::mem::take(&mut self.kept);
        self.keep(tree, view, &kept);
        if !self.lists.is_empty() {
            view.look_soon();
        }
    }

    /// Leaves the room of the rows not held, and measures those held. Returns whether a height
    /// was new.
    fn place(&mut self, tree: &Tree, view: &mut dyn Layout) -> bool {
        // The room first: to measure, the browser lays the page out.
        let news = self.leave_room(tree, view);
        self.measure(tree, view) || news
    }

    /// The first half of [`Lists::place`], which measures nothing. Returns whether the height of a
    /// hidden row was new: it has none.
    fn leave_room(&mut self, tree: &Tree, view: &mut dyn Layout) -> bool {
        let mut news = false;
        for (id, list) in &mut self.lists {
            let (nodes, rows) = held(tree, *id);
            for (node, row) in nodes.iter().zip(&rows) {
                if list.shown && self.hidden.contains(node) {
                    news |= list.rows.heights.measure(*row, 0);
                }
            }
            let mut rooms = list.rows.heights.rooms(&rows);
            let after = rooms.pop().unwrap_or(0);
            // A list does not begin with empty room.
            list.slack = match rooms.first_mut() {
                Some(first) if *first > 0 => {
                    let slack = list.slack.max(-*first);
                    *first += slack;
                    slack
                }
                _ => 0,
            };
            // The room above a row that is hidden would be hidden with it: it is above the next.
            let mut over = 0;
            let above = nodes.into_iter().zip(rooms).map(|(node, room)| {
                over += room;
                let hidden = self.hidden.contains(&node);
                (node, if hidden { 0 } else { std::mem::take(&mut over) })
            });
            let rows: Vec<(NodeId, i64)> = above.collect();
            view.set_room(*id, &rows, after + over);
        }
        news
    }

    /// The second half of [`Lists::place`]: measures the rows held.
    fn measure(&mut self, tree: &Tree, view: &dyn Layout) -> bool {
        let mut news = false;
        for (id, list) in self.lists.iter_mut().filter(|(_, list)| list.shown) {
            let (nodes, rows) = held(tree, *id);
            let rows = nodes.into_iter().zip(rows);
            for (node, row) in rows.filter(|(node, _)| !self.hidden.contains(node)) {
                if let Some(height) = view.height(node) {
                    news |= list.rows.heights.measure(row, height);
                }
            }
        }
        news
    }

    /// What was at the top of each area of `kept` is there again: the area is scrolled to where
    /// it is now, or, while the browser scrolls, its list has as much more or less room above its
    /// rows. Where there is no room for that, what shows moves: it moves anyway.
    fn keep(&mut self, tree: &Tree, view: &mut dyn Layout, kept: &[Kept]) {
        let scrolling = view.scrolling();
        for k in kept {
            let mut lists = self.lists.iter_mut().filter(|(_, list)| list.shown);
            let Some((id, list)) = lists.find(|(id, _)| *id == k.list) else {
                continue;
            };
            let Some((top, _)) = list.seen(*id, k.area, view) else {
                continue;
            };
            let by = list.rows.heights.place(k.mark) - top;
            if scrolling {
                list.slack -= by;
            } else {
                scroll(view, k.area, by);
            }
        }
        if scrolling {
            self.leave_room(tree, view);
        }
    }

    /// Takes the slack of every list back, once the browser is done scrolling. Returns whether
    /// there was some.
    fn settle(&mut self, view: &dyn Layout) -> bool {
        if view.scrolling() {
            return false;
        }
        let lists = self.lists.iter_mut();
        lists.fold(false, |any, (_, l)| {
            std::mem::take(&mut l.slack) != 0 || any
        })
    }

    /// The browser is about to draw, and the user may have scrolled: asks the page, with `ask`
    /// (which says whether it did), for the rows one list needs. One each time: another list
    /// that needs some does the next time.
    pub fn look(
        &mut self,
        tree: &Tree,
        view: &mut dyn Layout,
        ask: &mut dyn FnMut(NodeId, RowRange) -> bool,
    ) {
        let kept = self.marks(view);
        let settled = self.settle(view);
        // A picture that came, or a narrower window, makes rows higher.
        if self.place(tree, view) || settled {
            self.keep(tree, view, &kept);
        }
        self.go(tree, view, true);
        let mut asked = false;
        for (id, list) in self.lists.iter_mut().filter(|(_, list)| list.shown) {
            let through = list.areas.iter().filter_map(|a| list.seen(*id, *a, view));
            let Some(seen) = Seen::through(through) else {
                continue;
            };
            let (_, rows) = held(tree, *id);
            let max = Limits::DEFAULT.max_list_rows;
            let Some(wanted) = list.rows.wanted(&rows, seen, max) else {
                continue;
            };
            if asked {
                view.look_soon();
                return;
            }
            if ask(*id, wanted) {
                list.rows.asked(wanted);
                asked = true;
            }
        }
    }

    /// Nobody runs the page any more: its lists are the rows they hold, and say so. What was at
    /// the top of each area stays there, if the lists hold it.
    pub fn stop(&mut self, tree: &Tree, view: &mut dyn Layout) {
        let kept = self.marks(view);
        for (id, _) in &self.lists {
            let nodes: Vec<(NodeId, i64)> = held(tree, *id).0.into_iter().map(|n| (n, 0)).collect();
            view.set_room(*id, &nodes, 0);
            show_rest(tree, view, *id, true);
        }
        for k in kept {
            let list = self.lists.iter().find(|(id, _)| *id == k.list);
            if let (Some((_, list)), Some((top, _))) = (list, view.seen(k.list, k.area)) {
                let (_, rows) = held(tree, k.list);
                let now = list.rows.heights.place_among(&rows, k.mark);
                scroll(view, k.area, now - top);
            }
        }
        self.lists.clear();
        self.kept.clear();
        self.hidden.clear();
        self.waits.clear();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use rweb_view::{encode, parse_ops};

    use super::*;

    const PX: i64 = UNITS;

    fn id(n: u32) -> NodeId {
        NodeId::new(n).unwrap()
    }

    fn rows(first: u32, last: u32) -> RowRange {
        RowRange { first, last }
    }

    /// Row nodes are the row's index and this.
    const ROW: u32 = 1000;

    /// The operations that put rows `range` in list `list`, from its child `at` on.
    fn put(list: u32, at: u32, range: std::ops::Range<u32>) -> String {
        let mut ops = String::new();
        for (i, row) in range.enumerate() {
            let (node, at) = (list * ROW + row, at + i as u32);
            ops += &format!(
                "create {node} row fallback=box\nset {node} row_index={row}\n\
                 insert {list} {at} {node}\n"
            );
        }
        ops
    }

    /// The operations that take rows `range` out of list `list`.
    fn take(list: u32, range: std::ops::Range<u32>) -> String {
        range
            .map(|row| format!("remove {}\n", list * ROW + row))
            .collect()
    }

    /// A page with list 2 (1000 rows of 20 pixels), and in container 3 list 4 (as many). Each
    /// holds its first ten rows and says there are more. The keys of the lists are `l2` and `l4`.
    fn page() -> Tree {
        let mut ops = String::from("create 1 box\nroot 1\n");
        for (list, parent, at) in [(2, 1, 0), (4, 3, 0)] {
            if parent == 3 {
                ops += "create 3 scroll fallback=box\nset 3 max_height=100px\ninsert 1 1 3\n";
            }
            let rest = list * 10;
            ops += &format!(
                "create {list} list fallback=box\nset {list} key=\"l{list}\" total_rows=1000 row_height=20\n\
                 insert {parent} {at} {list}\n{}\
                 create {rest} list_rest fallback=box\ninsert {list} 10 {rest}\n",
                put(list, 0, 0..10)
            );
        }
        let mut tree = Tree::new();
        tree.apply_snapshot(&encode(&parse_ops(&ops).unwrap()), &Limits::DEFAULT)
            .unwrap();
        tree
    }

    /// A page laid out by hand: list 2 begins 50 pixels below the top of the page, in a window
    /// of 100; container 3, of 100 pixels, is at the end of the page, with list 4 at its top.
    #[derive(Default)]
    struct Fake {
        /// The heights of the rows that are not 20 pixels high.
        tall: BTreeMap<NodeId, i64>,
        above: BTreeMap<NodeId, i64>,
        after: BTreeMap<NodeId, i64>,
        held: BTreeMap<NodeId, Vec<NodeId>>,
        /// Where the areas are scrolled to, as the browser says once it laid the page out
        /// ([`Fake::at`]).
        scroll: RefCell<BTreeMap<Option<NodeId>, i64>>,
        /// How high what is above list 4 in its container is, and will be with the next batch.
        lead: i64,
        next_lead: i64,
        hidden: Vec<NodeId>,
        kept: Vec<Option<NodeId>>,
        scrolls: usize,
        looks: usize,
        /// The browser scrolls.
        scrolling: bool,
        /// How far container 3 is scrolled sideways.
        across: i64,
        /// The user did something, and the page is not loaded.
        touched: bool,
        loading: bool,
        /// What is `hidden` in the page: it has no place in it, and the browser says 0 for all
        /// it is asked of it.
        away: BTreeSet<NodeId>,
    }

    impl Fake {
        fn row(&self, node: NodeId) -> i64 {
            self.tall.get(&node).copied().unwrap_or(20 * PX)
        }

        /// The browser laid the page out as `tree` is, and the shell's room is where it was put.
        fn laid(&mut self, tree: &Tree) {
            self.lead = self.next_lead;
            self.held = [2, 4].map(|l| (id(l), held(tree, id(l)).0)).into();
        }

        /// Where row `node` of list `list` begins, below the top of the list.
        fn top(&self, list: u32, node: NodeId) -> i64 {
            let mut top = 0;
            for n in self.showing(id(list)) {
                top += self.above.get(n).unwrap_or(&0);
                if *n == node {
                    return top;
                }
                top += self.row(*n);
            }
            panic!("{node} is not held");
        }

        /// Whether list `list` is hidden, or what it is in.
        fn is_away(&self, list: NodeId) -> bool {
            self.away.contains(&list) || list == id(4) && self.away.contains(&id(3))
        }

        /// The rows held of list `list` that are not hidden.
        fn showing(&self, list: NodeId) -> impl Iterator<Item = &NodeId> {
            let rows = self.held[&list].iter();
            rows.filter(|row| !self.away.contains(row))
        }

        fn list_height(&self, list: NodeId) -> i64 {
            if self.is_away(list) {
                return 0;
            }
            let rows: i64 = self
                .showing(list)
                .map(|n| self.row(*n) + self.above.get(n).unwrap_or(&0))
                .sum();
            rows + self.after.get(&list).unwrap_or(&0)
        }

        /// How far `area` is scrolled. To say so the browser lays the page out, and nothing stays
        /// scrolled further than there is content: that goes for all it is asked to measure.
        fn at(&self, area: Option<NodeId>) -> i64 {
            let container = if self.away.contains(&id(3)) {
                0
            } else {
                100 * PX
            };
            let ends = [
                (None, 50 * PX + self.list_height(id(2)) + container),
                (Some(id(3)), self.lead + self.list_height(id(4))),
            ];
            let mut scroll = self.scroll.borrow_mut();
            for (area, height) in ends {
                let at = scroll.entry(area).or_default();
                *at = (*at).min((height - 100 * PX).max(0));
            }
            scroll[&area]
        }

        /// The user scrolls `area` to `to` pixels.
        fn scroll_to(&self, area: Option<u32>, to: i64) {
            self.scroll.borrow_mut().insert(area.map(id), to * PX);
        }

        /// Where row `row` of list `list` is below the top of what the list scrolls in.
        fn shown(&self, list: u32, row: u32) -> i64 {
            let area = (list == 4).then_some(id(3));
            let top = self.top(list, id(list * ROW + row));
            (top - self.seen(id(list), area).unwrap().0) / PX
        }
    }

    impl Layout for Fake {
        fn height(&self, node: NodeId) -> Option<i64> {
            self.at(None);
            let list = [2, 4].map(id).into_iter();
            let mut list = list.filter(|list| self.held[list].contains(&node));
            let away = self.away.contains(&node) || list.any(|list| self.is_away(list));
            Some(if away { 0 } else { self.row(node) })
        }

        fn scrolled(&self, area: Option<NodeId>) -> i64 {
            self.at(area)
        }

        fn scrolling(&self) -> bool {
            self.scrolling
        }

        fn seen(&self, list: NodeId, area: Option<NodeId>) -> Option<(i64, i64)> {
            if self.is_away(list) {
                return Some((0, 100 * PX));
            }
            let top = match (list.get(), area) {
                (2, None) => self.scrolled(None) - 50 * PX,
                (4, Some(_)) => self.scrolled(area) - self.lead,
                (4, None) => {
                    let container = 50 * PX + self.list_height(id(2));
                    self.scrolled(None) - container + self.scrolled(Some(id(3))) - self.lead
                }
                _ => return None,
            };
            Some((top, top + 100 * PX))
        }

        fn set_room(&mut self, list: NodeId, rows: &[(NodeId, i64)], after: i64) {
            self.above.extend(rows.iter().copied());
            self.after.insert(list, after);
        }

        fn show_rest(&mut self, node: NodeId, shown: bool) {
            self.hidden.retain(|n| *n != node);
            if !shown {
                self.hidden.push(node);
            }
        }

        fn keep_place(&mut self, area: Option<NodeId>) {
            self.kept.push(area);
        }

        fn scroll_by(&mut self, area: Option<NodeId>, by: i64) {
            *self.scroll.borrow_mut().entry(area).or_default() += by;
            self.scrolls += 1;
        }

        fn scrolled_across(&self, _: NodeId) -> i64 {
            self.across
        }

        fn scroll_across(&mut self, _: NodeId, to: i64) {
            self.across = to;
        }

        fn touched(&self) -> bool {
            self.touched
        }

        fn loading(&self) -> bool {
            self.loading
        }

        fn look_soon(&mut self) {
            self.looks += 1;
        }
    }

    /// The page, its lists and where they are, after the shell took it over.
    struct Shown {
        tree: Tree,
        lists: Lists,
        fake: Fake,
    }

    impl Shown {
        fn new() -> Self {
            Self::again(Vec::new(), Fake::default())
        }

        /// The page loaded in place of one that was at `places`, in the browser `fake`.
        fn again(places: Vec<Place>, mut fake: Fake) -> Self {
            let (tree, lists) = (page(), Lists::default());
            fake.laid(&tree);
            let mut s = Self { tree, lists, fake };
            s.lists.go_to(places);
            s.lists.after(&s.tree, &BTreeSet::new(), &mut s.fake);
            s.lists.shown(&s.tree, &mut s.fake);
            s
        }

        /// Where the page says it is.
        fn places(&self) -> Vec<Place> {
            self.lists.places(&self.tree, &self.fake)
        }

        /// A batch of `ops` came.
        fn patch(&mut self, ops: &str) {
            self.patch_and_hide(ops, self.fake.away.clone());
        }

        /// A batch of `ops` came, which opened and closed disclosures: `hidden` is what is
        /// hidden now.
        fn patch_and_hide(&mut self, ops: &str, hidden: BTreeSet<NodeId>) {
            self.lists.before(&self.fake);
            let ops = encode(&parse_ops(ops).unwrap());
            self.tree.apply_patch(&ops, &Limits::DEFAULT).unwrap();
            self.fake.laid(&self.tree);
            self.fake.away.clone_from(&hidden);
            self.lists.after(&self.tree, &hidden, &mut self.fake);
            self.lists.shown(&self.tree, &mut self.fake);
        }

        /// The user opened or closed disclosures: `nodes` are what is hidden now.
        fn hide(&mut self, nodes: &[u32]) {
            self.lists.before(&self.fake);
            self.fake.away = nodes.iter().copied().map(id).collect();
            let hidden = self.fake.away.clone();
            self.lists.hide(&self.tree, &hidden, &mut self.fake);
        }

        /// The user scrolled `area` to `to` pixels, and the browser draws: what the page is
        /// asked for, when it can be (`taken`).
        fn draw(&mut self, area: Option<u32>, to: i64, taken: bool) -> Vec<(u32, RowRange)> {
            self.fake.scroll_to(area, to);
            let mut asked = Vec::new();
            let mut ask = |list: NodeId, rows| {
                asked.push((list.get(), rows));
                taken
            };
            self.lists.look(&self.tree, &mut self.fake, &mut ask);
            asked
        }
    }

    #[test]
    fn the_rows_held_are_in_their_places_and_the_rest_is_room() {
        let mut s = Shown::new();
        assert_eq!(s.fake.list_height(id(2)), 1000 * 20 * PX);
        assert_eq!(s.fake.top(2, id(2009)), 9 * 20 * PX);
        // What the lists say of the other rows is not shown, and what they scroll with is the
        // shell's to keep in place.
        assert_eq!(s.fake.hidden, [id(20), id(40)]);
        assert_eq!(s.fake.kept, [None, Some(id(3))]);
        assert_eq!(s.fake.looks, 1);
        // Rows from the middle of the list.
        s.patch(&(take(2, 0..10) + &put(2, 0, 500..510)));
        assert_eq!(s.fake.top(2, id(2500)), 500 * 20 * PX);
        assert_eq!(s.fake.list_height(id(2)), 1000 * 20 * PX);
        // A page with no list is not looked at.
        let looks = s.fake.looks;
        s.patch("remove 2\nremove 3\n");
        assert_eq!(s.fake.looks, looks);
    }

    #[test]
    fn the_rows_that_show_are_asked_for_once_and_the_newer_ones_while_they_are_on_their_way() {
        let mut s = Shown::new();
        // Ten rows are there: five of them show, and ten below those are needed.
        assert_eq!(s.draw(None, 50, true), [(2, rows(0, 19))]);
        assert_eq!(s.draw(None, 50, true), []);
        s.patch(&put(2, 10, 10..20));
        assert_eq!(s.draw(None, 150, true), []);
        assert_eq!(s.draw(None, 151, true), [(2, rows(0, 25))]);
        assert_eq!(s.draw(None, 151, true), []);
        assert_eq!(s.draw(None, 10_050, true), [(2, rows(485, 519))]);
        // It could not be asked (its first frame shows still): it is the next time.
        assert_eq!(s.draw(None, 50, true), []);
        assert_eq!(s.draw(None, 12_050, false), [(2, rows(585, 619))]);
        assert_eq!(s.draw(None, 12_050, true), [(2, rows(585, 619))]);
    }

    #[test]
    fn a_list_that_got_shorter_while_it_was_asked_is_asked_again() {
        let mut s = Shown::new();
        assert_eq!(s.draw(None, 10_050, true), [(2, rows(485, 519))]);
        assert_eq!(s.draw(None, 10_050, true), []);
        // The page takes no question for rows it has no more, so nothing comes of that one.
        s.patch("set 2 total_rows=505");
        assert_eq!(s.draw(None, 10_050, true), [(2, rows(485, 504))]);
        assert_eq!(s.draw(None, 10_050, true), []);
    }

    #[test]
    fn one_list_asks_before_the_browser_draws_and_another_the_next_time() {
        let mut s = Shown::new();
        // The page's end: the container shows, and the end of the list above it.
        let end = 50 + 1000 * 20;
        let looks = s.fake.looks;
        s.fake.scroll_to(Some(3), 5000);
        assert_eq!(s.draw(None, end, true), [(2, rows(985, 999))]);
        assert_eq!(s.fake.looks, looks + 1);
        assert_eq!(s.draw(None, end, true), [(4, rows(235, 269))]);
        assert_eq!(s.draw(None, end, true), []);
        assert_eq!(s.fake.looks, looks + 1);
    }

    #[test]
    fn a_container_that_does_not_show_needs_no_rows() {
        let mut s = Shown::new();
        s.lists.lists[0].1.rows.asked(rows(0, 999));
        assert_eq!(s.draw(Some(3), 5000, true), []);
        // Half of it does.
        s.fake.scroll_to(None, 20_000);
        assert_eq!(s.draw(Some(3), 5000, true), [(4, rows(235, 267))]);
    }

    #[test]
    fn what_the_user_reads_stays_where_it_is() {
        let mut s = Shown::new();
        s.draw(None, 10_050, true);
        s.patch(&(take(2, 0..10) + &put(2, 0, 490..515)));
        s.draw(None, 10_058, true);
        assert_eq!(s.fake.shown(2, 500), -8);
        // The rows above it turn out taller when a batch comes, and rows come above.
        for row in 480..500 {
            s.fake.tall.insert(id(2 * ROW + row), 33 * PX);
        }
        s.patch(&(take(2, 505..515) + &put(2, 0, 480..490)));
        assert_eq!(s.fake.shown(2, 500), -8);
        // One of them does with no batch: a picture came.
        s.fake.tall.insert(id(2 * ROW + 495), 90 * PX);
        let at = s.fake.at(None) / PX;
        s.draw(None, at, true);
        assert_eq!(s.fake.shown(2, 500), -8);
        // An answer for rows the user is not at any more.
        let at = s.fake.at(None) / PX;
        s.patch(&(take(2, 480..485) + &put(2, 0, 3..8)));
        assert_eq!(s.fake.at(None) / PX, at);
        assert_eq!(s.fake.shown(2, 500), -8);
        // Nothing moved: the shell does not scroll.
        let scrolls = s.fake.scrolls;
        s.patch("set 1 gap=1px\n");
        s.draw(None, at, true);
        assert_eq!(s.fake.scrolls, scrolls);

        // A container keeps its own, and at its very top what comes there shows.
        s.fake.scroll_to(None, 0);
        s.fake.scroll_to(Some(3), 100);
        s.fake.tall.insert(id(4 * ROW + 1), 90 * PX);
        s.patch("set 1 gap=2px\n");
        assert_eq!(s.fake.shown(4, 5), 0);
        assert_eq!(s.fake.at(None), 0);
        s.fake.next_lead = 30 * PX;
        s.patch("set 1 gap=3px\n");
        assert_eq!(s.fake.shown(4, 5), 0);
        s.fake.next_lead = 0;
        s.patch("set 1 gap=4px\n");
        s.fake.scroll_to(Some(3), 0);
        s.fake.next_lead = 60 * PX;
        s.patch("set 1 gap=5px\n");
        assert_eq!(s.fake.at(Some(id(3))), 0);
    }

    #[test]
    fn while_the_browser_scrolls_the_shell_does_not() {
        let mut s = Shown::new();
        s.draw(None, 10_050, true);
        s.patch(&(take(2, 0..10) + &put(2, 0, 490..515)));
        s.fake.scrolling = true;
        s.draw(None, 10_058, true);
        let scrolls = s.fake.scrolls;

        // Rows come above what the user reads, and are not as high as they were said to be: it
        // stays where it is, and nothing scrolls.
        for row in 480..490 {
            s.fake.tall.insert(id(2 * ROW + row), 13 * PX);
        }
        s.patch(&put(2, 0, 480..490));
        assert_eq!(s.fake.shown(2, 500), -8);
        // A picture in one of them comes.
        s.fake.tall.insert(id(2 * ROW + 495), 45 * PX);
        s.draw(None, 10_058, true);
        assert_eq!(s.fake.shown(2, 500), -8);
        assert_eq!(s.fake.scrolls, scrolls);
        // They are drawn 45 pixels below where they should be; what is asked for is by where they
        // should be.
        let height = 1000 * 20 - 10 * 7 + 25;
        assert_eq!(s.fake.list_height(id(2)), (height + 45) * PX);
        assert_eq!(s.draw(None, 12_050, true), [(2, rows(585, 619))]);

        // The browser is done: the room is what it should be, and nothing seen moves.
        s.draw(None, 10_058, true);
        s.fake.scrolling = false;
        s.draw(None, 10_058, true);
        assert_eq!(s.fake.list_height(id(2)), height * PX);
        assert_eq!(s.fake.shown(2, 500), -8);
        assert_eq!(s.fake.scrolls, scrolls + 1);
        let at = s.fake.at(None) / PX;
        assert_eq!(at, 10_058 - 45);
        s.draw(None, at, true);
        assert_eq!(s.fake.scrolls, scrolls + 1);
    }

    #[test]
    fn rows_of_another_place_come_without_the_browser_scrolling() {
        let mut s = Shown::new();
        s.draw(None, 10_050, true);
        s.patch(&(take(2, 0..10) + &put(2, 0, 490..515)));
        for scrolling in [false, true] {
            s.fake.scrolling = scrolling;
            let scrolls = s.fake.scrolls;
            // The room above these rows goes with them, and comes with the others: the page is
            // never laid out without either, so what it is scrolled to stays.
            let (from, to, y) = if scrolling {
                (740, 240, 5_050)
            } else {
                (490, 740, 15_050)
            };
            s.draw(None, y, true);
            s.patch(&(take(2, from..from + 25) + &put(2, 0, to..to + 25)));
            assert_eq!(s.fake.at(None), y * PX);
            assert_eq!(s.fake.shown(2, to + 10), 0);
            assert_eq!(s.fake.scrolls, scrolls);
        }
    }

    #[test]
    fn a_list_does_not_begin_with_empty_room_while_the_browser_scrolls() {
        let mut s = Shown::new();
        s.fake.scrolling = true;
        s.draw(None, 1_050, true);
        for row in 30..60 {
            s.fake.tall.insert(id(2 * ROW + row), 13 * PX);
        }
        s.patch(&(take(2, 0..10) + &put(2, 0, 30..60)));
        // Row 50 begins at 1000 pixels still, 140 more than the rows above it need.
        assert_eq!(s.fake.top(2, id(2050)), 1000 * PX);
        // Less than that below the top, the first rows are needed, and those around them. They
        // come, with no pause.
        assert_eq!(s.draw(None, 150, true), [(2, rows(0, 19))]);
        s.patch(&(take(2, 30..60) + &put(2, 0, 0..20)));
        assert_eq!(s.fake.top(2, id(2000)), 0);
        s.fake.scrolling = false;
        let scrolls = s.fake.scrolls;
        s.draw(None, 150, true);
        assert_eq!(s.fake.scrolls, scrolls);
    }

    #[test]
    fn rows_do_not_begin_above_their_list_while_the_browser_scrolls() {
        let mut s = Shown::new();
        s.fake.scrolling = true;
        s.draw(None, 1_050, true);
        // Rows 30 to 49 need 800 pixels more than they were said to, and there are 600 above
        // them to take.
        for row in 30..50 {
            s.fake.tall.insert(id(2 * ROW + row), 60 * PX);
        }
        s.patch(&(take(2, 0..10) + &put(2, 0, 30..60)));
        assert_eq!(s.fake.top(2, id(2030)), 0);
        assert_eq!(s.fake.shown(2, 50), 200);
    }

    #[test]
    fn a_hidden_list_needs_no_rows_and_is_not_measured() {
        let mut s = Shown::new();
        s.hide(&[2, 3]);
        assert_eq!(s.draw(None, 0, true), []);
        s.hide(&[]);
        assert_eq!(s.draw(None, 50, true), [(2, rows(0, 19))]);
        s.fake.tall.insert(id(2 * ROW + 3), 50 * PX);
        s.patch(&put(2, 10, 10..20));
        let height = s.fake.list_height(id(2));
        assert_eq!(height, (1000 * 20 + 30) * PX);

        // The user closes it: the lists are looked at, and the one below comes into view.
        let looks = s.fake.looks;
        s.hide(&[2]);
        assert_eq!(s.fake.looks, looks + 1);
        assert_eq!(s.draw(None, 40, true), [(4, rows(0, 19))]);
        assert_eq!(s.draw(None, 40, true), []);
        // A batch while it is hidden: its rows are as high as they were when they showed.
        s.patch("set 1 gap=1px\n");
        assert_eq!(s.draw(None, 40, true), []);
        assert_eq!(s.lists.lists[0].1.rows.heights.height(), height);
        // The top of the view is no place in it: when it shows again nothing scrolls.
        s.fake.scroll_to(None, 40);
        let scrolls = s.fake.scrolls;
        s.patch_and_hide(&put(2, 20, 30..40), BTreeSet::new());
        assert_eq!((s.fake.scrolls, s.fake.at(None)), (scrolls, 40 * PX));
        assert_eq!(s.fake.list_height(id(2)), height);

        // The one in a container is hidden with that.
        s.hide(&[3]);
        assert_eq!(s.fake.looks, looks + 4);
        assert_eq!(s.draw(None, 12_080, true), [(2, rows(585, 619))]);
        assert_eq!(s.draw(None, 12_080, true), []);
        assert_eq!(s.draw(None, 1_000_000, true), [(2, rows(980, 999))]);
        assert_eq!(s.draw(None, 1_000_000, true), []);
    }

    #[test]
    fn a_hidden_row_has_no_height_and_the_room_above_it_stays() {
        let mut s = Shown::new();
        s.draw(None, 10_050, true);
        s.patch(&(take(2, 0..10) + &put(2, 0, 490..515)));
        s.draw(None, 10_058, true);
        assert_eq!(s.fake.shown(2, 500), -8);

        // Two rows above what the user reads are hidden, the first one held among them.
        s.hide(&[2 * ROW + 490, 2 * ROW + 495]);
        let at = s.fake.at(None) / PX;
        s.draw(None, at, true);
        assert_eq!(s.fake.list_height(id(2)), 998 * 20 * PX);
        assert_eq!(s.fake.top(2, id(2 * ROW + 491)), 490 * 20 * PX);
        assert_eq!(s.fake.shown(2, 500), -8);
        // And the last one held.
        s.hide(&[2 * ROW + 514]);
        let at = s.fake.at(None) / PX;
        s.draw(None, at, true);
        assert_eq!(s.fake.list_height(id(2)), 999 * 20 * PX);
        assert_eq!(s.fake.top(2, id(2 * ROW + 491)), 491 * 20 * PX);
        assert_eq!(s.fake.shown(2, 500), -8);
    }

    #[test]
    fn the_first_row_held_is_hidden_and_the_room_above_it_does_not_go_with_it() {
        let mut s = Shown::new();
        s.draw(None, 18_050, true);
        s.patch(&(take(2, 0..10) + &put(2, 0, 890..915)));
        s.draw(None, 18_058, true);
        assert_eq!(s.fake.shown(2, 900), -8);
        let first = 2 * ROW + 890;
        for scrolling in [false, true] {
            s.fake.scrolling = scrolling;
            // Whoever hides it: there is less room below the rows held than above them.
            for by_the_user in [true, false] {
                s.hide(&[]);
                s.draw(None, s.fake.at(None) / PX, true);
                let scrolls = s.fake.scrolls;
                if by_the_user {
                    s.hide(&[first]);
                } else {
                    s.patch_and_hide("set 1 gap=1px\n", [id(first)].into());
                }
                assert_eq!(s.fake.shown(2, 900), -8);
                s.draw(None, s.fake.at(None) / PX, true);
                assert_eq!(s.fake.shown(2, 900), -8);
                assert_eq!(s.fake.scrolls, scrolls + usize::from(!scrolling));
            }
        }
    }

    fn at(list: &str, row: u32, below: i64) -> AtRow {
        AtRow {
            list: Some(list.into()),
            row: Some(row),
            below: below * PX,
        }
    }

    /// A page far down list 2, and in container 3 far down list 4, and sideways.
    fn far_down() -> Shown {
        let mut s = Shown::new();
        s.draw(None, 10_050, true);
        // A row above what the user reads is higher than the list said.
        s.fake.tall.insert(id(2 * ROW + 495), 90 * PX);
        s.patch(&(take(2, 0..10) + &put(2, 0, 490..515)));
        s.draw(None, 10_128, true);
        s.draw(Some(3), 5_007, true);
        s.fake.across = 30 * PX;
        s
    }

    #[test]
    fn a_page_loaded_again_is_where_the_one_before_was() {
        let left = far_down().places();
        let inner = Place::Rows {
            key: None,
            at: at("l4", 250, 7),
            across: 30 * PX,
        };
        assert_eq!(left, [Place::Window(at("l2", 500, 8)), inner]);

        // It holds the first rows of its lists, and no height but theirs is known: the same rows
        // are where they were, and are asked for.
        let mut s = Shown::again(left.clone(), Fake::default());
        assert_eq!(s.places(), left);
        assert_eq!(s.fake.at(None), 10_058 * PX);
        assert_eq!(s.fake.at(Some(id(3))), 5_007 * PX);
        assert_eq!(s.draw(None, 10_058, true), [(2, rows(485, 520))]);
        s.patch(&(take(2, 0..10) + &put(2, 0, 485..521)));
        assert_eq!(s.fake.shown(2, 500), -8);
        s.draw(None, 10_058, true);
        // Nothing is left to do: it does not go there twice.
        s.draw(None, 400, true);
        s.patch("set 1 gap=1px\n");
        assert_eq!(s.fake.at(None), 400 * PX);
    }

    #[test]
    fn a_page_loaded_again_is_as_far_down_in_a_row_that_is_higher_than_its_list_says() {
        let far_down_in = |scrolling: bool| {
            let place = Place::Window(at("l2", 500, 75));
            let mut s = Shown::again(vec![place.clone()], Fake::default());
            // As far down in it as it is thought to be high.
            assert_eq!(s.fake.at(None), (50 + 501 * 20) * PX - 1);
            for row in 490..521 {
                s.fake.tall.insert(id(2 * ROW + row), 13 * PX);
            }
            s.fake.tall.insert(id(2 * ROW + 500), 90 * PX);
            s.fake.scrolling = scrolling;
            s.patch(&(take(2, 0..10) + &put(2, 0, 490..521)));
            s.fake.scrolling = false;
            let y = s.fake.at(None) / PX;
            s.draw(None, y, true);
            assert_eq!(s.fake.shown(2, 500), -75, "{scrolling}");
            assert_eq!(s.places(), [place]);
        };
        far_down_in(false);
        far_down_in(true);
    }

    #[test]
    fn a_page_the_user_went_on_in_stays_where_it_is() {
        let left = far_down().places();
        let touched = Fake {
            touched: true,
            ..Fake::default()
        };
        let mut s = Shown::again(left.clone(), touched);
        assert_eq!((s.fake.scrolls, s.places()), (0, vec![]));
        // That holds from then on.
        s.fake.touched = false;
        s.draw(None, 0, true);
        assert_eq!(s.fake.scrolls, 0);
    }

    #[test]
    fn a_page_loaded_again_goes_on_once_the_browser_is_done() {
        let left = far_down().places();
        // The browser puts the window where it can, on its own, and is at it.
        let busy = Fake {
            scrolling: true,
            loading: true,
            ..Fake::default()
        };
        let mut s = Shown::again(left.clone(), busy);
        assert_eq!(s.fake.scrolls, 0);
        s.fake.scrolling = false;
        s.draw(None, 150, true);
        assert_eq!(s.places(), left);
        // It does so once more when the page is loaded, by pixels: the rows count.
        s.fake.loading = false;
        s.draw(None, 10_128, true);
        assert_eq!(s.places(), left);
        // From then on, once it has the rows, the page is where it is scrolled to.
        s.patch(&(take(2, 0..10) + &put(2, 0, 490..521)));
        s.draw(None, 10_058, true);
        s.draw(None, 10_128, true);
        assert_eq!(s.places()[0], Place::Window(at("l2", 503, 18)));
    }

    #[test]
    fn a_page_loaded_again_waits_for_what_its_places_are_about() {
        let left = far_down().places();
        let (mut fake, mut lists) = (Fake::default(), Lists::default());
        lists.go_to(left.clone());
        let tree = page();
        let empty = "set 2 total_rows=0\nset 4 total_rows=0\n";
        let mut s = {
            let mut tree = tree.clone();
            let ops = take(2, 0..10) + &take(4, 0..10) + empty;
            let ops = encode(&parse_ops(&ops).unwrap());
            tree.apply_patch(&ops, &Limits::DEFAULT).unwrap();
            fake.laid(&tree);
            lists.after(&tree, &BTreeSet::new(), &mut fake);
            lists.shown(&tree, &mut fake);
            Shown { tree, lists, fake }
        };
        assert_eq!(s.fake.scrolls, 0);
        // The rows come. Fewer than there were in the first list: the user is at its end.
        s.patch(
            &(String::from("set 2 total_rows=300\nset 4 total_rows=1000\n")
                + &put(2, 0, 0..10)
                + &put(4, 0, 0..10)),
        );
        let end = AtRow {
            list: Some("l2".into()),
            row: None,
            below: 0,
        };
        assert_eq!(s.places(), [Place::Window(end), left[1].clone()]);
    }

    #[test]
    fn a_place_is_known_by_keys_that_name_one_thing() {
        let mut s = far_down();
        // The two lists have the same key: neither can be told.
        s.patch("set 4 key=\"l2\"\n");
        let offset = Place::Offset {
            key: None,
            down: 5_007 * PX,
            across: 30 * PX,
        };
        assert_eq!(s.places(), std::slice::from_ref(&offset));
        let s = Shown::again(vec![offset], Fake::default());
        assert_eq!(s.places().last(), far_down().places().last());
        // Of a list the page has not, nothing comes.
        let other = Place::Window(at("l5", 500, 8));
        let s = Shown::again(vec![other], Fake::default());
        assert_eq!(s.fake.scrolls, 0);
    }

    #[test]
    fn a_page_that_stopped_shows_the_rows_it_holds_and_says_so() {
        let mut s = Shown::new();
        s.draw(None, 10_050, true);
        s.patch(&(take(2, 0..10) + &put(2, 0, 490..515)));
        s.draw(None, 10_058, true);
        s.lists.stop(&s.tree, &mut s.fake);
        assert_eq!(s.fake.hidden, []);
        assert_eq!(s.fake.list_height(id(2)), 25 * 20 * PX);
        assert_eq!(s.fake.shown(2, 500), -8);
        // It asks for nothing any more.
        assert_eq!(s.draw(None, 400, true), []);
    }
}
