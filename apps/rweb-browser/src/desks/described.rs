//! What the desks are, said plainly ([`Described`]): which tabs there are, in what order and on which
//! desk, how each stage is split, which tab is active, what is locked and what each leaves out. That is
//! what is worth keeping of them when the window goes, and other desks can be made of it.
//!
//! A tab has no key in it, for a key is of one window only: it is told by its place. So a description can
//! come from anywhere, and what it says is never trusted.

use crate::bsp::BspNode;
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
    /// The tabs it leaves out ([`crate::desks::TabMeta::muted_context`]), by their number: the tabs of
    /// all desks are counted through, from 0, those of the first desk first.
    pub leaves_out: Vec<usize>,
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
    /// of which it makes nothing is left out, as if it had been closed: its square goes to the one beside
    /// it, and nothing refers to it any more. What refers to no tab goes too.
    pub fn pick<U>(self, mut f: impl FnMut(T) -> Option<U>) -> Described<U> {
        // What each tab is counted as then.
        let mut numbers = Vec::with_capacity(self.len());
        let mut count = 0;
        let desks = self.desks.into_iter().map(|desk| {
            // Where each tab of the desk is in the bar then.
            let mut places = Vec::with_capacity(desk.tabs.len());
            let mut tabs = Vec::with_capacity(desk.tabs.len());
            for tab in desk.tabs {
                let holds = f(tab.holds);
                numbers.push(holds.is_some().then_some(count));
                places.push(holds.is_some().then_some(tabs.len()));
                count += usize::from(holds.is_some());
                tabs.extend(holds.map(|holds| DescribedTab {
                    holds,
                    locked: tab.locked,
                    leaves_out: tab.leaves_out,
                }));
            }
            let place = |at: usize| places.get(at).copied().flatten();
            DescribedDesk {
                tree: desk.tree.and_then(|tree| placed(&tree, &place)),
                active: desk.active.and_then(place),
                tabs,
            }
        });
        let mut desks: Vec<_> = desks.collect();
        for tab in desks.iter_mut().flat_map(|desk| &mut desk.tabs) {
            let left_out = std::mem::take(&mut tab.leaves_out).into_iter();
            tab.leaves_out = left_out
                .filter_map(|number| numbers.get(number).copied().flatten())
                .collect();
        }
        Described {
            desks,
            front: self.front,
        }
    }
}

/// `tree` with each leaf at its new `place`, without those that have none. `None` when none has.
fn placed(tree: &BspNode, place: &impl Fn(usize) -> Option<usize>) -> Option<BspNode> {
    match tree {
        BspNode::Leaf(at) => {
            let at = place(usize::try_from(*at).ok()?)?;
            Some(BspNode::Leaf(at as TabKey))
        }
        BspNode::Split { axis, ratio, a, b } => match (placed(a, place), placed(b, place)) {
            (Some(a), Some(b)) => Some(BspNode::split(*axis, *ratio, a, b)),
            (a, b) => a.or(b),
        },
    }
}
