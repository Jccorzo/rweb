//! The long lists of an interactive page (`docs/VIEW.md`, section 16), once the shell has the
//! page: the rows a list holds are put where they are among all it has, with empty room for
//! the others, and the page is asked for the rows the user scrolled to.
//!
//! Where rows are and which to ask for is [`rweb_view::list`]'s, as in the desktop browser.
//! The browser the shell runs in scrolls, and the shell reads where it is; the shell scrolls
//! only to keep what the user reads where it is, when rows above it come, go or turn out
//! taller than they were thought to be. Without the shell a list is the rows it holds and what
//! it says of the others, and it is that again when the page stops.

use std::collections::BTreeMap;

use rweb_view::list::{Landmark, ListRows, Seen, UNITS, landmark};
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

    /// Has [`crate::Shell::look`] called before the browser draws next.
    fn look_soon(&mut self);
}

/// One list.
#[derive(Debug, Default)]
struct List {
    rows: ListRows,
    /// What it scrolls in: the innermost, and those around that, the window last.
    areas: Vec<Option<NodeId>>,
}

impl List {
    /// What it scrolls with.
    fn area(&self) -> Option<NodeId> {
        self.areas.first().copied().flatten()
    }
}

/// What is at the top of an area: a place in the list that is the nearest above it.
#[derive(Clone, Copy, Debug)]
struct Kept {
    area: Option<NodeId>,
    list: NodeId,
    mark: Landmark,
}

/// The page's lists. See the module documentation.
#[derive(Debug, Default)]
pub struct Lists {
    /// In document order.
    lists: Vec<(NodeId, List)>,
    /// What was at the top of each area before a batch: it stays there after it.
    kept: Vec<Kept>,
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
/// first, and the window.
fn areas(tree: &Tree, id: NodeId) -> Vec<Option<NodeId>> {
    let mut areas = Vec::new();
    let mut up = tree.get(id).and_then(|n| n.parent());
    while let Some((id, n)) = up.and_then(|id| Some((id, tree.get(id)?))) {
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
    /// A batch is about to change the page: notes what is at the top of each area.
    pub fn before(&mut self, view: &dyn Layout) {
        self.kept = self.marks(view);
    }

    /// What is at the top of each area.
    fn marks(&self, view: &dyn Layout) -> Vec<Kept> {
        let mut areas: BTreeMap<Option<NodeId>, Vec<(NodeId, i64, &List)>> = BTreeMap::new();
        for (id, list) in &self.lists {
            // An area at its very top stays there: what comes above the rest shows.
            if view.scrolled(list.area()) > 0
                && let Some((top, _)) = view.seen(*id, list.area())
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

    /// A batch changed the page, which `tree` is now: its lists are as they say, the rows they
    /// hold are where they are, and what was at the top of each area is there again.
    pub fn after(&mut self, tree: &Tree, view: &mut dyn Layout) {
        let mut before: BTreeMap<NodeId, List> =
            std::mem::take(&mut self.lists).into_iter().collect();
        for (id, n, _) in tree.walk() {
            if n.kind().drawn() != Some(Element::List) {
                continue;
            }
            let mut list = before.remove(&id).unwrap_or_default();
            let total = n.props().total_rows().unwrap_or(0);
            let height = i64::from(n.props().row_height().unwrap_or(1)) * UNITS;
            list.rows.declare(total, height);
            list.areas = areas(tree, id);
            view.keep_place(list.area());
            show_rest(tree, view, id, false);
            self.lists.push((id, list));
        }
        self.place(tree, view);
        let kept = std::mem::take(&mut self.kept);
        self.keep(view, &kept, |list, mark| list.rows.heights.place(mark));
        if !self.lists.is_empty() {
            view.look_soon();
        }
    }

    /// Measures the rows held and leaves the room of the others. An inner list goes first: it
    /// makes its row as high as it is. Returns whether a height was new.
    fn place(&mut self, tree: &Tree, view: &mut dyn Layout) -> bool {
        let mut moved = false;
        for (id, list) in self.lists.iter_mut().rev() {
            let (nodes, rows) = held(tree, *id);
            let heights = &mut list.rows.heights;
            let was = heights.clone();
            for (node, row) in nodes.iter().zip(&rows) {
                if let Some(height) = view.height(*node) {
                    heights.measure(*row, height);
                }
            }
            moved |= was != *heights;
            let mut rooms = heights.rooms(&rows);
            let after = rooms.pop().unwrap_or(0);
            let nodes: Vec<(NodeId, i64)> = nodes.into_iter().zip(rooms).collect();
            view.set_room(*id, &nodes, after);
        }
        moved
    }

    /// Scrolls each area of `kept` so that what was at its top is there, by where `place` says
    /// it is now. Less than a pixel stays: a browser may keep only whole ones.
    fn keep(&self, view: &mut dyn Layout, kept: &[Kept], place: impl Fn(&List, Landmark) -> i64) {
        for k in kept {
            let Some((_, list)) = self.lists.iter().find(|(id, _)| *id == k.list) else {
                continue;
            };
            let Some((top, _)) = view.seen(k.list, k.area) else {
                continue;
            };
            let by = place(list, k.mark) - top;
            if by.abs() >= UNITS {
                view.scroll_by(k.area, by);
            }
        }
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
        // A picture that came, or a narrower window, makes rows higher.
        let kept = self.marks(view);
        if self.place(tree, view) {
            self.keep(view, &kept, |list, mark| list.rows.heights.place(mark));
        }
        let mut asked = false;
        for (id, list) in &mut self.lists {
            let through = list.areas.iter().filter_map(|a| view.seen(*id, *a));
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
            let (_, rows) = held(tree, k.list);
            let place = |list: &List, mark| list.rows.heights.place_among(&rows, mark);
            self.keep(view, &[k], place);
        }
        self.lists.clear();
        self.kept.clear();
    }
}

#[cfg(test)]
mod tests {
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
    /// holds its first ten rows and says there are more.
    fn page() -> Tree {
        let mut ops = String::from("create 1 box\nroot 1\n");
        for (list, parent, at) in [(2, 1, 0), (4, 3, 0)] {
            if parent == 3 {
                ops += "create 3 scroll fallback=box\nset 3 max_height=100px\ninsert 1 1 3\n";
            }
            let rest = list * 10;
            ops += &format!(
                "create {list} list fallback=box\nset {list} total_rows=1000 row_height=20\n\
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
        scroll: BTreeMap<Option<NodeId>, i64>,
        /// How high what is above list 4 in its container is, and will be with the next batch.
        lead: i64,
        next_lead: i64,
        hidden: Vec<NodeId>,
        kept: Vec<Option<NodeId>>,
        scrolls: usize,
        looks: usize,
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
            for n in &self.held[&id(list)] {
                top += self.above.get(n).unwrap_or(&0);
                if *n == node {
                    return top;
                }
                top += self.row(*n);
            }
            panic!("{node} is not held");
        }

        fn list_height(&self, list: NodeId) -> i64 {
            let rows = self.held[&list].iter();
            let rows: i64 = rows
                .map(|n| self.row(*n) + self.above.get(n).unwrap_or(&0))
                .sum();
            rows + self.after.get(&list).unwrap_or(&0)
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
            Some(self.row(node))
        }

        fn scrolled(&self, area: Option<NodeId>) -> i64 {
            self.scroll.get(&area).copied().unwrap_or(0)
        }

        fn seen(&self, list: NodeId, area: Option<NodeId>) -> Option<(i64, i64)> {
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
            *self.scroll.entry(area).or_default() += by;
            self.scrolls += 1;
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
            let (tree, lists, mut fake) = (page(), Lists::default(), Fake::default());
            fake.laid(&tree);
            let mut s = Self { tree, lists, fake };
            s.lists.after(&s.tree, &mut s.fake);
            s
        }

        /// A batch of `ops` came.
        fn patch(&mut self, ops: &str) {
            self.lists.before(&self.fake);
            let ops = encode(&parse_ops(ops).unwrap());
            self.tree.apply_patch(&ops, &Limits::DEFAULT).unwrap();
            self.fake.laid(&self.tree);
            self.lists.after(&self.tree, &mut self.fake);
        }

        /// The user scrolled `area` to `to` pixels, and the browser draws: what the page is
        /// asked for, when it can be (`taken`).
        fn draw(&mut self, area: Option<u32>, to: i64, taken: bool) -> Vec<(u32, RowRange)> {
            self.fake.scroll.insert(area.map(id), to * PX);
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
        s.fake.scroll.insert(Some(id(3)), 5000 * PX);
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
        s.fake.scroll.insert(None, 20_000 * PX);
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
        let at = s.fake.scroll[&None] / PX;
        s.draw(None, at, true);
        assert_eq!(s.fake.shown(2, 500), -8);
        // An answer for rows the user is not at any more.
        let at = s.fake.scroll[&None] / PX;
        s.patch(&(take(2, 480..485) + &put(2, 0, 3..8)));
        assert_eq!(s.fake.scroll[&None] / PX, at);
        assert_eq!(s.fake.shown(2, 500), -8);
        // Nothing moved: the shell does not scroll.
        let scrolls = s.fake.scrolls;
        s.patch("set 1 gap=1px\n");
        s.draw(None, at, true);
        assert_eq!(s.fake.scrolls, scrolls);

        // A container keeps its own, and at its very top what comes there shows.
        s.fake.scroll.insert(None, 0);
        s.fake.scroll.insert(Some(id(3)), 100 * PX);
        s.fake.tall.insert(id(4 * ROW + 1), 90 * PX);
        s.patch("set 1 gap=2px\n");
        assert_eq!(s.fake.shown(4, 5), 0);
        assert_eq!(s.fake.scroll[&None], 0);
        s.fake.next_lead = 30 * PX;
        s.patch("set 1 gap=3px\n");
        assert_eq!(s.fake.shown(4, 5), 0);
        s.fake.next_lead = 0;
        s.patch("set 1 gap=4px\n");
        s.fake.scroll.insert(Some(id(3)), 0);
        s.fake.next_lead = 60 * PX;
        s.patch("set 1 gap=5px\n");
        assert_eq!(s.fake.scroll[&Some(id(3))], 0);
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
