//! What the desks are, said plainly ([`Described`]): which tabs there are, in what order and on which
//! desk, how each stage is split, which tab is active, what is locked and what each leaves out. (What of a tab
//! has text of others is not theirs to say, and stands beside that: [`TextOf`].) That is
//! what is worth keeping of them when the window goes ([`Desks::described`]), and other desks can be made
//! of it ([`Desks::have_again`]).
//!
//! A tab has no key in it, for a key is of one window only: it is told by its place. So a description can
//! come from anywhere, and what it says is never trusted: the desks made of it are such as moves could have
//! made, whatever it is.
//!
//! A tab that is closed matters all the same while something has text of it: that is off limits when it was
//! locked, and what one is left out of leaves that text out too. So it is counted after those there are
//! ([`Described::closed`]), and nothing else is said of it.
//!
//! What a desk remembers of the stage it had before is not in it, nor which square the results of a search
//! open in.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use super::{DEFAULT_DESKS, Desk, Desks, MAX_DESKS, TabMeta};
use crate::bsp::{BspNode, MAX_STAGE_TILES, SplitAxis};
use crate::text_size::TextSize;
use crate::web::TabKey;

/// The most tabs of a window that are described, on all its desks together. Those after them are left out.
pub const MAX_DESCRIBED: usize = 1000;

/// A window's desks. `T` is what is in a tab, which the desks know nothing of.
#[derive(Clone, Debug, PartialEq)]
pub struct Described<T> {
    /// The desks, in order.
    pub desks: Vec<DescribedDesk<T>>,
    /// The index of the one in front.
    pub front: usize,
    /// The tabs that are not there any more and are left out or have text here all the same: whether each was
    /// locked. Their numbers go on after those of the tabs of all desks.
    pub closed: Vec<bool>,
}

/// One of the desks.
#[derive(Clone, Debug, PartialEq)]
pub struct DescribedDesk<T> {
    /// Its tabs, in the bar's order.
    pub tabs: Vec<DescribedTab<T>>,
    /// How its stage is split: each leaf is the index of one of `tabs`. `None` when the stage is empty.
    pub tree: Option<BspNode>,
    /// The index of the active one of `tabs`.
    pub active: Option<usize>,
}

/// One of its tabs.
#[derive(Clone, Debug, PartialEq)]
pub struct DescribedTab<T> {
    /// What is in it.
    pub holds: T,
    /// Whether it is locked.
    pub locked: bool,
    /// How large its texts are ([`crate::tab::BrowserTab::text_size`]), of which the desks themselves know
    /// nothing.
    pub text_size: TextSize,
    /// The tabs it leaves out ([`crate::desks::TabMeta::muted_context`]), by their number: the tabs of
    /// all desks are counted through, from 0, those of the first desk first, and then those that are closed.
    pub leaves_out: Arc<Vec<usize>>,
    /// What of it has text of other tabs. It is off limits with each of these
    /// ([`crate::tabs::Tabs::is_off_limits`]), of which the desks themselves know nothing.
    pub text_of: Vec<TextOf>,
}

/// A page that is the results of a search for what was selected in a tab, or what these led on to on their
/// site, or a conversation that was told of one: it has text of that tab.
#[derive(Clone, Debug, PartialEq)]
pub struct TextOf {
    /// Which of the pages in the tab's history it is. A conversation is the only one of its tab.
    pub page: usize,
    /// The tabs whose text is in it, by their numbers. The same results are in many pages of a window that
    /// looked for something often: what these have in common is there once.
    pub tabs: Arc<Vec<usize>>,
    /// Whether results only led on to it. It is then no results for a passage itself: at the same address in
    /// another tab nobody knows of one.
    pub is_led_to: bool,
}

impl<T> DescribedTab<T> {
    /// The same tab with what `f` makes of what is in it, if it makes something.
    pub fn with<U>(self, f: impl FnOnce(T) -> Option<U>) -> Option<DescribedTab<U>> {
        Some(DescribedTab {
            holds: f(self.holds)?,
            locked: self.locked,
            text_size: self.text_size,
            leaves_out: self.leaves_out,
            text_of: self.text_of,
        })
    }

    /// The numbers of the tabs whose text is in its page `page`.
    pub(crate) fn has_text_of(&self, page: usize) -> impl Iterator<Item = usize> + '_ {
        let of = self.text_of.iter().filter(move |of| of.page == page);
        of.flat_map(|of| of.tabs.iter().copied())
    }
}

impl<T> Described<T> {
    /// How many tabs there are, on all desks.
    pub fn len(&self) -> usize {
        self.desks.iter().map(|desk| desk.tabs.len()).sum()
    }

    /// Whether there is no tab.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The tabs of all desks, in the order of their numbers.
    pub fn tabs(&self) -> impl Iterator<Item = &DescribedTab<T>> {
        self.desks.iter().flat_map(|desk| &desk.tabs)
    }

    /// The same desks with what `f` makes of what is in each tab, asked in the order of their numbers. A tab
    /// of which it makes nothing is left out ([`Described::pick_tabs`]).
    pub fn pick<U>(self, mut f: impl FnMut(T) -> Option<U>) -> Described<U> {
        self.pick_tabs(|tab| tab.with(&mut f))
    }

    /// The same desks with what `f` makes of each tab, asked in the order of their numbers. A tab
    /// of which it makes nothing is left out, as if it had been closed: its square goes to the one beside
    /// it, and what refers to it is of a closed one from then on. Of those only what matters stays: a locked
    /// one that something has text of, all of these as one, and one that something has text of and that is
    /// left out somewhere. What refers to no other goes too.
    ///
    /// What `f` says of other tabs is by the numbers they had, and of the pages that have text of them by the
    /// history it gives the tab.
    pub fn pick_tabs<U>(
        self,
        mut f: impl FnMut(DescribedTab<T>) -> Option<DescribedTab<U>>,
    ) -> Described<U> {
        // What each tab is counted as then, and whether it is locked.
        let mut numbers = Vec::with_capacity(self.len());
        let mut locked = Vec::with_capacity(self.len());
        let mut count = 0;
        let desks = self.desks.into_iter().map(|desk| {
            // Where each tab of the desk is in the bar then.
            let mut places = Vec::with_capacity(desk.tabs.len());
            let mut tabs = Vec::with_capacity(desk.tabs.len());
            for tab in desk.tabs {
                locked.push(tab.locked);
                let made = f(tab);
                numbers.push(made.is_some().then_some(count));
                places.push(made.is_some().then_some(tabs.len()));
                count += usize::from(made.is_some());
                tabs.extend(made);
            }
            let place = |at: usize| places.get(at).copied().flatten();
            let leaf = |at| place(usize::try_from(at).ok()?).map(|at| at as TabKey);
            DescribedDesk {
                tree: desk.tree.and_then(|tree| with_leaves(&tree, leaf)),
                active: desk.active.and_then(place),
                tabs,
            }
        });
        let mut desks: Vec<_> = desks.collect();
        numbers.resize(numbers.len() + self.closed.len(), None);
        locked.extend(self.closed);
        let is_gone = |before: &&usize| numbers.get(**before) == Some(&None);
        let tabs = || desks.iter().flat_map(|desk| &desk.tabs);
        let left_out = tabs().flat_map(|tab| tab.leaves_out.iter());
        let left_out: BTreeSet<usize> = left_out.filter(is_gone).copied().collect();
        let of = tabs().flat_map(|tab| &tab.text_of);
        let of = of.flat_map(|of| of.tabs.iter()).filter(is_gone);
        let of: BTreeSet<usize> = of.copied().collect();
        let (of_locked, of_others): (Vec<usize>, Vec<usize>) =
            of.into_iter().partition(|before| locked[*before]);
        let mut closed = vec![true; of_locked.len().min(1)];
        for before in of_locked {
            numbers[before] = Some(count);
        }
        let of_others = of_others.into_iter().filter(|of| left_out.contains(of));
        for before in of_others.take(MAX_DESCRIBED - closed.len()) {
            numbers[before] = Some(count + closed.len());
            closed.push(false);
        }

        let number = |before: usize| numbers.get(before).copied().flatten();
        let is_as_before = |before: &usize| number(*before) == Some(*before);
        let count_anew = |tabs: &mut Arc<Vec<usize>>| {
            if !tabs.iter().all(is_as_before) {
                // Several that were closed can be one now.
                let now = tabs.iter().filter_map(|before| number(*before));
                let now: BTreeSet<usize> = now.collect();
                *tabs = Arc::new(now.into_iter().collect());
            }
        };
        for tab in desks.iter_mut().flat_map(|desk| &mut desk.tabs) {
            count_anew(&mut tab.leaves_out);
            tab.text_of
                .iter_mut()
                .for_each(|of| count_anew(&mut of.tabs));
            tab.text_of.retain(|of| !of.tabs.is_empty());
        }
        Described {
            desks,
            front: self.front,
            closed,
        }
    }
}

impl Desks {
    /// Every tab there is, and whether it is locked.
    pub(crate) fn locks(&self) -> impl Iterator<Item = (TabKey, bool)> + '_ {
        let tabs = self.desks.iter().flat_map(|desk| &desk.tabs);
        tabs.map(|(key, meta)| (*key, meta.locked))
    }

    /// What they are, with the key of each tab for what is in it. Of more than [`MAX_DESCRIBED`] tabs those
    /// after them are left out ([`Described::pick`]), and count as closed.
    pub fn described(&self) -> Described<TabKey> {
        let keys = self.desks.iter().flat_map(Desk::tabs);
        let mut numbers = keys.zip(0..).take(MAX_DESCRIBED).collect();
        let mut described = self.outlined();
        described.closed = self.count_closed(&mut numbers);
        let tabs = described.desks.iter_mut().flat_map(|desk| &mut desk.tabs);
        for (tab, left_out) in tabs.zip(self.left_out()) {
            // One that was closed and had again can be there by both keys.
            let left_out = left_out.iter().map(|key| self.by_now(*key));
            let left_out: BTreeSet<usize> = left_out
                .filter_map(|key| numbers.get(&key).copied())
                .collect();
            tab.leaves_out = Arc::new(left_out.into_iter().collect());
        }
        described
    }

    /// Has `numbers`, those of the tabs that are described, say as well by which number others are counted that
    /// were closed, or are not described: the locked ones, all by the same, for each keeps what has text of it
    /// off limits, and those that a tab leaves out. Returns what [`Described::closed`] says of these.
    pub(crate) fn count_closed(&self, numbers: &mut BTreeMap<TabKey, usize>) -> Vec<bool> {
        let next = numbers.len();
        let by_now = |tab: &TabKey| self.by_now(*tab);
        let there = self.locks().filter(|(_, is_locked)| *is_locked);
        let closed = self.closed_locked.iter().filter(|tab| by_now(tab) == **tab);
        let locked = there.map(|(tab, _)| tab).chain(closed.copied());
        let locked: Vec<TabKey> = locked.filter(|tab| !numbers.contains_key(tab)).collect();
        let mut closed = vec![true; locked.len().min(1)];
        numbers.extend(locked.into_iter().map(|tab| (tab, next)));

        let left_out = self.left_out().flat_map(|left_out| left_out.iter());
        let left_out = left_out
            .map(by_now)
            .filter(|tab| !numbers.contains_key(tab));
        let left_out: BTreeSet<TabKey> = left_out.collect();
        // Those that were closed last.
        let over = (closed.len() + left_out.len()).saturating_sub(MAX_DESCRIBED);
        for tab in left_out.into_iter().skip(over) {
            numbers.insert(tab, next + closed.len());
            closed.push(false);
        }
        closed
    }

    /// Of every tab there is, in their order, those it leaves out ([`TabMeta::muted_context`]).
    pub(crate) fn left_out(&self) -> impl Iterator<Item = &Arc<BTreeSet<TabKey>>> {
        let tabs = self.desks.iter().flat_map(|desk| &desk.tabs);
        tabs.map(|(_, meta)| &meta.muted_context)
    }

    /// What [`Desks::described`] says, but for what the tabs leave out and which are closed.
    pub(crate) fn outlined(&self) -> Described<TabKey> {
        let tab = |(key, meta): &(TabKey, TabMeta)| DescribedTab {
            holds: *key,
            locked: meta.locked,
            text_size: TextSize::NORMAL,
            leaves_out: Arc::default(),
            text_of: Vec::new(),
        };
        let desks = self.desks.iter().map(|desk| {
            let leaf = |key| desk.index_of(key).map(|at| at as TabKey);
            DescribedDesk {
                tabs: desk.tabs.iter().map(tab).collect(),
                tree: desk.tree().and_then(|tree| with_leaves(tree, leaf)),
                active: desk.active.and_then(|key| desk.index_of(key)),
            }
        });
        let described = Described {
            desks: desks.collect(),
            front: self.current,
            closed: Vec::new(),
        };
        if described.len() <= MAX_DESCRIBED {
            return described;
        }
        let mut room = MAX_DESCRIBED;
        described.pick(|key| {
            room = room.checked_sub(1)?;
            Some(key)
        })
    }

    /// Has the desks that are `described` in the place of these, and gives back what is in each tab, by desk
    /// and place in its bar, and the key each of the closed ones has. They are other tabs, with keys no other
    /// has had. When the desk in front would have none it gets one with `blank` in it.
    ///
    /// What the documentation of [`crate::desks`] says always holds does, whatever is described. What makes
    /// no sense is left out: desks after the first [`MAX_DESKS`], tabs after the first [`MAX_DESCRIBED`], and
    /// closed ones after as many, a square that is no tab of its desk or is there twice, the active tab where
    /// it is none of the squares, and what a tab leaves out where that is no other tab. Of more than
    /// [`MAX_STAGE_TILES`] squares those after them are docked. The only tab of a desk is on its stage.
    ///
    /// The bar stays at its edge, and the window as wide as it is. A tab that was locked and goes counts as
    /// closed: what was read of it can still be held ([`Desks::is_locked`]).
    pub fn have_again<T>(
        &mut self,
        described: Described<T>,
        blank: impl FnOnce() -> T,
    ) -> (Vec<Vec<T>>, Vec<TabKey>) {
        let gone = self.desks.iter().flat_map(|desk| &desk.tabs);
        let locked = gone.filter(|(_, meta)| meta.locked).map(|(key, _)| *key);
        self.closed_locked.extend(locked);

        let first_closed = described.len();
        let Described {
            mut desks,
            front,
            mut closed,
        } = described;
        desks.truncate(MAX_DESKS);
        closed.truncate(MAX_DESCRIBED);
        let front = if front < desks.len() { front } else { 0 };
        let count: usize = desks.iter().map(|desk| desk.tabs.len()).sum();
        let count = count.min(MAX_DESCRIBED);
        // The keys follow each other as the numbers do.
        let next_key = self.last_key + 1;
        let closed_key = next_key + count as TabKey;
        let key_of = |number: usize| match number.checked_sub(first_closed) {
            None => (number < count).then(|| next_key + number as TabKey),
            Some(closed_at) => (closed_at < closed.len()).then(|| closed_key + closed_at as TabKey),
        };
        self.last_key += (count + closed.len()) as TabKey;
        let closed_keys: Vec<TabKey> = (closed_key..=self.last_key).collect();
        let locked = closed_keys.iter().zip(&closed);
        let locked = locked.filter(|(_, was_locked)| **was_locked);
        self.closed_locked.extend(locked.map(|(key, _)| *key));

        let mut numbers = 0..count;
        let mut holds = Vec::with_capacity(desks.len());
        self.desks.clear();
        for desk in desks {
            let mut tabs = Vec::new();
            let mut held = Vec::new();
            for (tab, number) in desk.tabs.into_iter().zip(numbers.by_ref()) {
                let key = next_key + number as TabKey;
                let left_out = tab.leaves_out.iter().copied().filter_map(key_of);
                let left_out = left_out.filter(|other| *other != key);
                let meta = TabMeta {
                    locked: tab.locked,
                    muted_context: Arc::new(left_out.collect()),
                    ..TabMeta::default()
                };
                tabs.push((key, meta));
                held.push(tab.holds);
            }
            self.desks.push(Desk::again(tabs, desk.tree, desk.active));
            holds.push(held);
        }
        let there = self.desks.len().max(DEFAULT_DESKS);
        self.desks.resize_with(there, Desk::default);
        holds.resize_with(there, Vec::new);

        self.current = front;
        if self.current().is_empty() {
            self.open_alone(&mut Vec::new());
            holds[front].push(blank());
        }
        self.note_first();
        (holds, closed_keys)
    }
}

impl Desk {
    /// The desk with `tabs`, and those of them on its stage that `tree` says by their places, as far as they
    /// can be. The squares came on it in their order, but for the active one, which was the last.
    fn again(tabs: Vec<(TabKey, TabMeta)>, tree: Option<BspNode>, active: Option<usize>) -> Self {
        let tab_at = |at: usize| tabs.get(at).map(|(key, _)| *key);
        let mut squares: Vec<TabKey> = Vec::with_capacity(MAX_STAGE_TILES);
        let square = |at| {
            let key = tab_at(usize::try_from(at).ok()?)?;
            let has_room = squares.len() < MAX_STAGE_TILES && !squares.contains(&key);
            has_room.then(|| squares.push(key))?;
            Some(key)
        };
        let tree = tree.and_then(|tree| with_leaves(&tree, square));
        // The only tab of a desk stays where the user sees it.
        let only = || tabs.first().filter(|_| tabs.len() == 1);
        let tree = tree.or_else(|| Some(BspNode::Leaf(only()?.0)));
        let squares = tree.as_ref().map(BspNode::leaves).unwrap_or_default();
        let active = active.and_then(tab_at);
        let active = active.filter(|key| squares.is_empty() || squares.contains(key));
        let active = active.or(squares.first().copied()).or(tab_at(0));
        let mut desk = Self {
            tabs,
            tree,
            active,
            ..Self::default()
        };
        let mut squares = squares;
        squares.sort_by_key(|key| Some(*key) == active);
        for key in squares {
            desk.arrive(key);
        }
        desk
    }
}

/// `tree` with what `leaf` makes of each leaf, asked in their order. One of which it makes nothing is left
/// out, and its room goes to the other half of its split. `None` when nothing is left. However deep the tree
/// is, this takes no more of the stack.
fn with_leaves(tree: &BspNode, mut leaf: impl FnMut(TabKey) -> Option<TabKey>) -> Option<BspNode> {
    enum Step<'a> {
        Into(&'a BspNode),
        /// Both halves of a split like this are done.
        Join(SplitAxis, f32),
    }
    let mut steps = vec![Step::Into(tree)];
    let mut done: Vec<Option<BspNode>> = Vec::new();
    while let Some(step) = steps.pop() {
        match step {
            Step::Into(BspNode::Leaf(tab)) => done.push(leaf(*tab).map(BspNode::Leaf)),
            Step::Into(BspNode::Split { axis, ratio, a, b }) => {
                steps.extend([Step::Join(*axis, *ratio), Step::Into(b), Step::Into(a)]);
            }
            Step::Join(axis, ratio) => {
                let (b, a) = (done.pop().flatten(), done.pop().flatten());
                done.push(match (a, b) {
                    (Some(a), Some(b)) => Some(BspNode::split(axis, ratio, a, b)),
                    (a, b) => a.or(b),
                });
            }
        }
    }
    done.pop().flatten()
}

#[cfg(test)]
mod tests {
    use super::super::tests::{are_had_again, go, holds, keys, reopen, with_squares};
    use super::*;

    use crate::bsp::{MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, SplitAxis::Row};
    use crate::desks::{DockEdge, MobileStageMode, StageEffect, StageMove};

    /// `described` without what is in the tabs.
    fn unnamed<T>(described: Described<T>) -> Described<()> {
        described.pick(|_| Some(()))
    }

    fn tab(holds: &'static str) -> DescribedTab<&'static str> {
        DescribedTab {
            holds,
            locked: false,
            text_size: TextSize::NORMAL,
            leaves_out: Arc::default(),
            text_of: Vec::new(),
        }
    }

    fn desk<T>(tabs: Vec<DescribedTab<T>>, tree: Option<BspNode>) -> DescribedDesk<T> {
        DescribedDesk {
            tabs,
            tree,
            active: None,
        }
    }

    /// One desk with tabs `a`, `b`, ..., as many as `n`, and `tree` on its stage.
    fn one_desk(n: usize, tree: Option<BspNode>) -> Described<&'static str> {
        let names = ["a", "b", "c", "d", "e", "f"];
        Described {
            desks: vec![desk(names.into_iter().take(n).map(tab).collect(), tree)],
            front: 0,
            closed: Vec::new(),
        }
    }

    /// A split that nobody looked at.
    fn split(ratio: f32, a: BspNode, b: BspNode) -> BspNode {
        BspNode::Split {
            axis: Row,
            ratio,
            a: Box::new(a),
            b: Box::new(b),
        }
    }

    /// A tree of these leaves, each split having the ones before it in its first half.
    fn deep(leaves: impl IntoIterator<Item = TabKey>) -> BspNode {
        let leaves = leaves.into_iter().map(BspNode::Leaf);
        leaves.reduce(|a, b| split(0.5, a, b)).unwrap()
    }

    /// The desks made of `described`, and what is in each tab. They hold together.
    fn made(described: Described<&'static str>) -> (Desks, Vec<Vec<&'static str>>) {
        let mut desks = Desks::new();
        let (was_in, _) = desks.have_again(described, || "blank");
        holds(&desks);
        let in_each: Vec<_> = was_in.iter().map(Vec::len).collect();
        let there: Vec<_> = desks.all().iter().map(Desk::len).collect();
        assert_eq!(in_each, there);
        (desks, was_in)
    }

    #[test]
    fn the_desks_are_said_by_places_and_had_again_with_other_keys() {
        let mut desks = with_squares(3);
        go(&mut desks, StageMove::Close(1));
        go(&mut desks, StageMove::Open { beside: Some(2) });
        let (path, ratio) = (Vec::new(), 0.3);
        go(&mut desks, StageMove::Resize { path, ratio });
        go(&mut desks, StageMove::DockToBar(3));
        go(&mut desks, StageMove::ToggleLock(3));
        for square in [3, 4] {
            let reader = 2;
            go(&mut desks, StageMove::ToggleContext { reader, square });
        }
        go(&mut desks, StageMove::SwitchDesk(2));
        assert_eq!(desks.leave_out_as(2, 5), Ok(()));
        go(&mut desks, StageMove::Focus(5));

        let tab = |holds, locked, leaves_out: &[usize]| DescribedTab {
            holds,
            locked,
            text_size: TextSize::NORMAL,
            leaves_out: Arc::new(leaves_out.to_vec()),
            text_of: Vec::new(),
        };
        let first = DescribedDesk {
            tabs: vec![
                tab(2, false, &[1, 2]),
                tab(3, true, &[]),
                tab(4, false, &[]),
            ],
            tree: desks.all()[0].tree().map(|tree| tree.swap(2, 0).swap(4, 2)),
            active: Some(2),
        };
        assert_eq!(first.tree.as_ref().unwrap().leaves(), [0, 2]);
        let last = DescribedDesk {
            tabs: vec![tab(5, false, &[1, 2])],
            tree: Some(BspNode::Leaf(0)),
            active: Some(0),
        };
        let described = Described {
            desks: vec![first, desk(Vec::new(), None), last],
            front: 2,
            closed: Vec::new(),
        };
        assert_eq!(desks.described(), described);
        are_had_again(&desks);

        // In the place of others, which go: the keys go on from theirs, and one that was locked stays so.
        let mut others = with_squares(4);
        go(&mut others, StageMove::ToggleLock(2));
        go(&mut others, StageMove::SetDockEdge(DockEdge::Bottom));
        go(&mut others, StageMove::Resized(1000.0));
        let (was_in, _) = others.have_again(described.clone(), || 0);
        holds(&others);
        assert_eq!(was_in, [vec![2, 3, 4], vec![], vec![5]]);
        assert_eq!(keys(&others), [vec![5, 6, 7], vec![], vec![8]]);
        assert_eq!(unnamed(others.described()), unnamed(described));
        assert!(others.is_locked(6) && others.is_locked(2) && !others.is_locked(1));
        assert_eq!(others.bar_edge(), DockEdge::Bottom);
        let opened = go(&mut others, StageMove::Open { beside: None });
        assert_eq!(opened, [StageEffect::Opened(9)]);
        // A tab that is had again as one that was closed is not one of these.
        go(&mut others, reopen(1, 0, 0, false));
        assert_eq!(others.current().index_of(10), Some(0));
    }

    #[test]
    fn a_tab_that_is_closed_is_counted_after_the_others_while_it_matters() {
        let mut desks = with_squares(4);
        for square in [2, 3, 4] {
            let reader = 1;
            go(&mut desks, StageMove::ToggleContext { reader, square });
        }
        go(&mut desks, StageMove::Close(3));
        let described = desks.described();
        assert_eq!(*described.desks[0].tabs[0].leaves_out, [1, 2, 3]);
        assert_eq!(described.closed, [false]);
        are_had_again(&desks);
        // The locked ones are one, whoever leaves them out, and come first.
        for tab in [2, 4] {
            go(&mut desks, StageMove::ToggleLock(tab));
            go(&mut desks, StageMove::Close(tab));
        }
        let described = desks.described();
        assert_eq!(*described.desks[0].tabs[0].leaves_out, [1, 2]);
        assert_eq!(described.closed, [true, false]);
        are_had_again(&desks);
        // In another window they have keys as the tabs do, and one that was locked stays so.
        let mut again = Desks::new();
        let (_, closed) = again.have_again(described, || 0);
        assert_eq!(
            (keys(&again)[0].clone(), &closed[..]),
            (vec![2], &[3, 4][..])
        );
        assert!(again.is_locked(3) && !again.is_locked(4));
        assert!(again.leaves_out(2, 3) && again.leaves_out(2, 4));
        let opened = go(&mut again, StageMove::Open { beside: None });
        assert_eq!(opened[0], StageEffect::Opened(5));
        // One that is had again is no closed one any more.
        go(&mut desks, reopen(3, 0, 0, false));
        let described = desks.described();
        assert_eq!(*described.desks[0].tabs[1].leaves_out, [0, 2]);
        assert_eq!(described.closed, [true]);
    }

    /// A page that has text of a closed tab, and what leaves that out.
    #[test]
    fn of_the_closed_tabs_those_stay_that_something_has_text_of() {
        let of = |page, tabs: &[usize]| TextOf {
            page,
            tabs: Arc::new(tabs.to_vec()),
            is_led_to: false,
        };
        let mut described = one_desk(2, None);
        described.closed = vec![false, true, false, true, false];
        let tabs = &mut described.desks[0].tabs;
        // Of these 2 is only left out, 3 and 5 were locked, and 6 is not left out.
        tabs[0].leaves_out = vec![1, 2, 3, 4].into();
        tabs[0].text_of = vec![of(0, &[3, 4, 5]), of(1, &[6]), of(2, &[7])];
        tabs[1].text_of = vec![of(0, &[0, 5])];
        let picked = described.pick(Some);
        assert_eq!(picked.closed, [true, false]);
        let tabs: Vec<_> = picked.tabs().collect();
        assert_eq!(*tabs[0].leaves_out, [1, 2, 3]);
        assert_eq!(tabs[0].text_of, [of(0, &[2, 3])]);
        assert_eq!(tabs[1].text_of, [of(0, &[0, 2])]);
        // So it is with one that is left out here: what it was to the others is not lost.
        let picked = picked.pick(|name| (name == "a").then_some(name));
        assert_eq!(picked.closed, [true, false]);
        let mut described = one_desk(3, None);
        let tabs = &mut described.desks[0].tabs;
        tabs[1].leaves_out = vec![0].into();
        tabs[2].text_of = vec![of(0, &[0])];
        let picked = described.pick(|name| (name != "a").then_some(name));
        assert_eq!(picked.closed, [false]);
        let tabs: Vec<_> = picked.tabs().collect();
        assert_eq!(
            (&tabs[0].leaves_out[..], &tabs[1].text_of[..]),
            (&[2][..], &[of(0, &[2])][..])
        );
    }

    #[test]
    fn a_full_stage_that_is_had_again_docks_its_squares_in_order_and_the_active_one_last() {
        // The squares are tabs 4, 2, 3 and 5.
        let tree = BspNode::balanced(&[2, 0, 1, 3]);
        for (active, order) in [(2, [2, 3, 5, 4]), (0, [4, 3, 5, 2]), (3, [4, 2, 3, 5])] {
            let mut described = one_desk(4, tree.clone());
            described.desks[0].active = Some(active);
            let (mut desks, _) = made(described);
            for docked in order {
                let effects = go(&mut desks, StageMove::Open { beside: None });
                assert_eq!(effects[0], StageEffect::AutoDocked(docked), "{active}");
            }
        }
    }

    #[test]
    fn a_narrow_window_goes_on_from_what_it_shows_of_desks_it_has_again() {
        let mut desks = Desks::new();
        go(&mut desks, StageMove::Resized(500.0));
        let two = StageMove::SetMobileMode(MobileStageMode::TwoUpSplit);
        go(&mut desks, two);
        let mut described = one_desk(3, BspNode::balanced(&[0, 1, 2]));
        described.desks[0].active = Some(0);
        desks.have_again(described, || "blank");
        holds(&desks);
        assert_eq!(desks.on_screen(), [2, 3]);
        // The other one that shows becomes active, and nothing else moves.
        go(&mut desks, StageMove::Focus(3));
        assert_eq!(desks.on_screen(), [2, 3]);
    }

    #[test]
    fn a_desk_has_only_squares_that_are_tabs_of_it_and_no_more_than_fit() {
        let squares = |n, tree| {
            let (desks, _) = made(one_desk(n, Some(tree)));
            let squares = desks.current().squares().into_iter();
            // From its first key on, which is 2.
            squares.map(|key| key - 2).collect::<Vec<_>>()
        };
        let none: [TabKey; 0] = [];
        assert_eq!(squares(2, deep([0, 1])), [0, 1]);
        // No tab of it, or no number at all.
        assert_eq!(squares(2, deep([7, 1, TabKey::MAX])), [1]);
        assert_eq!(squares(2, deep([2, 3])), none);
        // Twice.
        assert_eq!(squares(3, deep([1, 0, 1, 0, 2])), [1, 0, 2]);
        // Too many: the first ones are there, and the others in the bar.
        assert_eq!(squares(6, deep([5, 4, 3, 2, 1, 0])), [5, 4, 3, 2]);
        assert_eq!(squares(6, deep((0..3000).map(|i| i / 1000))), [0, 1, 2]);
        // The room of one that is left out goes to the other half of its split.
        let tree = split(0.3, deep([0, 9]), split(0.7, deep([9, 9]), deep([1])));
        let (desks, _) = made(one_desk(2, Some(tree)));
        let expected = split(0.3, BspNode::Leaf(2), BspNode::Leaf(3));
        assert_eq!(desks.current().tree(), Some(&expected));
    }

    #[test]
    fn a_split_has_a_ratio_within_its_bounds() {
        let odd = [
            (f32::NAN, 0.5),
            (f32::INFINITY, MAX_SPLIT_RATIO),
            (f32::NEG_INFINITY, MIN_SPLIT_RATIO),
            (0.0, MIN_SPLIT_RATIO),
            (1e30, MAX_SPLIT_RATIO),
            (0.44, 0.44),
        ];
        for (said, held) in odd {
            let tree = split(said, BspNode::Leaf(0), BspNode::Leaf(1));
            let (desks, _) = made(one_desk(2, Some(tree)));
            let expected = split(held, BspNode::Leaf(2), BspNode::Leaf(3));
            assert_eq!(desks.current().tree(), Some(&expected), "{said}");
        }
    }

    #[test]
    fn the_active_tab_is_a_square_while_there_are_squares() {
        let active = |tree: Option<BspNode>, active| {
            let mut described = one_desk(3, tree);
            described.desks[0].active = active;
            made(described).0.current().active()
        };
        let two = || Some(deep([1, 2]));
        assert_eq!(active(two(), Some(2)), Some(4));
        // The first square, for one that is docked, that is no tab, or that nobody said.
        for odd in [Some(0), Some(3), Some(usize::MAX), None] {
            assert_eq!(active(two(), odd), Some(3), "{odd:?}");
        }
        assert_eq!(active(None, Some(2)), Some(4));
        for odd in [Some(3), Some(usize::MAX), None] {
            assert_eq!(active(None, odd), Some(2), "{odd:?}");
        }
    }

    #[test]
    fn a_tab_leaves_out_other_tabs_and_not_itself() {
        let mut described = one_desk(3, None);
        described.desks[0].tabs[1].leaves_out = vec![2, 0, 1, 3, 2, usize::MAX].into();
        let (desks, _) = made(described);
        let meta = desks.current().meta(3).unwrap();
        assert!(meta.muted_context.iter().eq(&[2, 4]));
        assert_eq!(*desks.described().desks[0].tabs[1].leaves_out, [0, 2]);
    }

    #[test]
    fn there_are_as_many_desks_as_a_window_can_have_and_the_one_in_front_has_a_tab() {
        // Nothing at all is a window as it starts.
        let nothing = Described {
            desks: Vec::new(),
            front: 0,
            closed: Vec::new(),
        };
        let (desks, was_in) = made(nothing);
        assert_eq!(was_in, [vec!["blank"], vec![], vec![]]);
        assert_eq!(
            unnamed(desks.described()),
            unnamed(Desks::new().described())
        );

        // More than there can be: the first ones, and the first of them in front.
        let of = |n: usize, front| {
            let desks = (0..n).map(|_| desk(vec![tab("a")], None));
            let desks = desks.collect();
            let closed = Vec::new();
            made(Described {
                desks,
                front,
                closed,
            })
            .0
        };
        for (n, front, there, in_front) in [
            (1, 0, 3, 0),
            (2, 1, 3, 1),
            // It is there in the end, but nobody described it.
            (2, 2, 3, 0),
            (9, 8, 9, 8),
            (10, 9, 9, 0),
            (10_000, 8, 9, 8),
            (4, usize::MAX, 4, 0),
        ] {
            let desks = of(n, front);
            let expected = (there, in_front);
            assert_eq!((desks.all().len(), desks.current_index()), expected, "{n}");
        }

        // The one in front has none: a blank one, on its stage, whatever was said of that.
        let empty = DescribedDesk {
            tabs: Vec::new(),
            tree: Some(deep([0, 1])),
            active: Some(0),
        };
        let desks = vec![desk(vec![tab("a")], None), empty.clone(), empty];
        let (desks, was_in) = made(Described {
            desks,
            front: 1,
            closed: Vec::new(),
        });
        assert_eq!(was_in, [vec!["a"], vec!["blank"], vec![]]);
        assert_eq!(desks.current().squares(), [3]);
        assert_eq!(desks.all()[2], Desk::default());
    }

    #[test]
    fn no_more_tabs_are_described_or_had_again_than_a_bound() {
        let many = |n| (0..n).map(|_| tab("a")).collect::<Vec<_>>();
        let last = MAX_DESCRIBED - 1;
        let mut tabs = many(MAX_DESCRIBED + 7);
        tabs[0].leaves_out = vec![last, MAX_DESCRIBED].into();
        let tree = Some(deep([MAX_DESCRIBED as TabKey, last as TabKey]));
        let desks = vec![desk(tabs, tree), desk(many(2), None)];
        let (mut desks, was_in) = made(Described {
            desks,
            front: 1,
            closed: Vec::new(),
        });
        assert_eq!(was_in[0].len(), MAX_DESCRIBED);
        // The desk in front has none of its own any more, and one tab more is there for that.
        assert_eq!(was_in[1], ["blank"]);
        let last = last as TabKey + 2;
        assert_eq!(desks.all()[0].squares(), [last]);
        let meta = desks.all()[0].meta(2).unwrap();
        assert!(meta.muted_context.iter().eq(&[last]));

        // It is the one that is not described: the others are before it.
        let described = desks.described();
        assert_eq!(described.len(), MAX_DESCRIBED);
        assert!(described.desks[1].tabs.is_empty() && described.desks[1].tree.is_none());
        // One that comes before others has the last of them left out.
        go(&mut desks, StageMove::SwitchDesk(0));
        go(&mut desks, StageMove::Open { beside: None });
        let described = desks.described();
        assert_eq!(described.len(), MAX_DESCRIBED);
        assert_eq!(described.desks[0].tree, Some(BspNode::Leaf(last - 2)));
        assert_eq!(described.desks[0].active, None);
    }

    /// Descriptions that say anything: the desks made of them hold together, and are described as desks
    /// that are had again as they are.
    #[test]
    fn whatever_is_described_the_desks_hold_together() {
        for seed in 1..=400u64 {
            let mut state = seed;
            let mut any = |n: u64| {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (state >> 33) % n
            };
            let desks = (0..any(12)).map(|_| {
                let tabs = any(7);
                let mut place = |odd: u64| match any(12) {
                    0 => usize::MAX - any(3) as usize,
                    _ => any(tabs + odd) as usize,
                };
                let leaves: Vec<_> = (0..place(3) % 9).map(|_| place(2) as TabKey).collect();
                let active = Some(place(2)).filter(|at| *at != 0);
                let ratios = [0.5, 0.2, f32::NAN, -7.0, f32::INFINITY];
                let leaves = leaves.into_iter().map(BspNode::Leaf);
                let tree = leaves.reduce(|a, b| {
                    let ratio = ratios[any(5) as usize];
                    let (a, b) = if any(2) == 0 { (a, b) } else { (b, a) };
                    split(ratio, a, b)
                });
                let tab = |_| DescribedTab {
                    holds: (),
                    locked: any(4) == 0,
                    text_size: TextSize::NORMAL,
                    leaves_out: Arc::new((0..any(4)).map(|_| any(40) as usize).collect()),
                    text_of: (0..any(3) as usize)
                        .map(|page| {
                            let tabs = (0..any(3)).map(|_| any(40) as usize);
                            let tabs = Arc::new(tabs.collect());
                            TextOf {
                                page,
                                tabs,
                                is_led_to: false,
                            }
                        })
                        .collect(),
                };
                let tabs = (0..tabs).map(tab).collect();
                DescribedDesk { tabs, tree, active }
            });
            let desks = desks.collect();
            let front = any(12) as usize;
            let closed: Vec<bool> = (0..any(5)).map(|_| any(2) == 0).collect();
            let described = Described {
                desks,
                front,
                closed,
            };
            let mut made = Desks::new();
            let (was_in, _) = made.have_again(described, || ());
            holds(&made);
            assert!(
                was_in
                    .iter()
                    .map(Vec::len)
                    .eq(made.all().iter().map(Desk::len))
            );
            are_had_again(&made);
        }
    }

    #[test]
    fn what_has_text_of_a_locked_tab_that_is_left_out_has_it_of_a_closed_one() {
        let of = |page, tabs: &[usize]| {
            let tabs = Arc::new(tabs.to_vec());
            TextOf {
                page,
                tabs,
                is_led_to: false,
            }
        };
        let mut described = one_desk(5, None);
        let tabs = &mut described.desks[0].tabs;
        (tabs[1].locked, tabs[3].locked) = (true, true);
        tabs[0].text_of = vec![of(0, &[4]), of(2, &[2, 3, 4, usize::MAX])];
        tabs[2].text_of = vec![of(1, &[1, 2])];
        tabs[4].text_of = vec![of(0, &[0]), of(1, &[2])];
        let without = |names: &'static [&'static str]| {
            let picked = described
                .clone()
                .pick(|name| (!names.contains(&name)).then_some(name));
            let tabs = picked.tabs();
            let tabs = tabs.map(|tab| (tab.holds, tab.locked, tab.text_of.clone()));
            (tabs.collect::<Vec<_>>(), picked.closed.clone())
        };
        // What refers to no tab goes, and what has text of none.
        let first = vec![of(0, &[4]), of(2, &[2, 3, 4])];
        let all = [
            ("a", false, first.clone()),
            ("b", true, vec![]),
            ("c", false, vec![of(1, &[1, 2])]),
            ("d", true, vec![]),
            ("e", false, vec![of(0, &[0]), of(1, &[2])]),
        ];
        assert_eq!(without(&[]), (all.to_vec(), vec![]));
        let two = [
            ("a", false, vec![of(0, &[2]), of(2, &[2, 3])]),
            ("b", true, vec![]),
            ("e", false, vec![of(0, &[0])]),
        ];
        assert_eq!(without(&["c", "d"]), (two.to_vec(), vec![true]));
        let (tabs, closed) = without(&["a", "b", "e"]);
        assert_eq!(
            (&tabs[0], &closed[..]),
            (&("c", false, vec![of(1, &[0, 2])]), &[true][..])
        );

        // What is said of a tab instead counts, by the numbers there were. A page that is gone needs no tab.
        let picked = described.clone().pick_tabs(|mut tab| {
            tab.text_of.retain(|of| of.page != 2);
            tab.leaves_out = vec![4].into();
            tab.with(|name| (name != "d").then_some(name.len()))
        });
        let tabs: Vec<_> = picked.tabs().collect();
        assert_eq!((tabs[0].holds, tabs[0].locked), (1, false));
        assert!(picked.closed.is_empty());
        assert_eq!(tabs[0].text_of, [of(0, &[3])]);
        assert!(tabs.iter().all(|tab| *tab.leaves_out == [3]));
        // What many pages have in common stays one.
        let shared = Arc::new(vec![0, 1]);
        let mut described = one_desk(2, None);
        for tab in &mut described.desks[0].tabs {
            let tabs = shared.clone();
            tab.text_of = vec![TextOf {
                page: 0,
                tabs,
                is_led_to: false,
            }];
        }
        let picked = described.pick(Some);
        assert!(
            picked
                .tabs()
                .all(|tab| Arc::ptr_eq(&tab.text_of[0].tabs, &shared))
        );
    }

    #[test]
    fn a_tab_of_which_nothing_is_made_is_left_out_as_if_it_was_closed() {
        let mut first = one_desk(4, BspNode::balanced(&[0, 1, 2])).desks.remove(0);
        first.active = Some(2);
        first.tabs[2].locked = true;
        first.tabs[3].leaves_out = vec![0, 1, 4, 5, 6, usize::MAX].into();
        let mut second = desk(vec![tab("e"), tab("f")], Some(deep([1, 0, 5])));
        second.active = Some(1);
        second.tabs[0].leaves_out = vec![3, 1].into();
        let described = Described {
            desks: vec![first, second, desk(vec![tab("g")], Some(deep([0])))],
            front: 1,
            closed: Vec::new(),
        };
        let mut asked = Vec::new();
        let picked = described.clone().pick(|name| {
            asked.push(name);
            (!["b", "f", "g"].contains(&name)).then(|| name.to_uppercase())
        });
        assert_eq!(asked, ["a", "b", "c", "d", "e", "f", "g"]);
        let tab = |holds: &str, locked, leaves_out: &[usize]| DescribedTab {
            holds: holds.to_owned(),
            locked,
            text_size: TextSize::NORMAL,
            leaves_out: Arc::new(leaves_out.to_vec()),
            text_of: Vec::new(),
        };
        let first = DescribedDesk {
            tabs: vec![
                tab("A", false, &[]),
                tab("C", true, &[]),
                tab("D", false, &[0, 3]),
            ],
            // The square of the one that is left out went to the one below it.
            tree: Some(BspNode::split(
                Row,
                0.44,
                BspNode::Leaf(0),
                BspNode::Leaf(1),
            )),
            active: Some(1),
        };
        let second = desk(vec![tab("E", false, &[2])], Some(BspNode::Leaf(0)));
        let expected = Described {
            desks: vec![first, second, desk(Vec::new(), None)],
            front: 1,
            closed: Vec::new(),
        };
        assert_eq!(picked, expected);
        assert_eq!((picked.len(), picked.is_empty()), (4, false));
        let names = picked.tabs().map(|tab| tab.holds.as_str());
        assert!(names.eq(["A", "C", "D", "E"]));
        // Nothing is left of it, and it can be had again all the same.
        let none = described.pick(|_| None);
        assert!(none.is_empty());
        assert_eq!(made(none).1, [vec![], vec!["blank"], vec![]]);
    }
}
