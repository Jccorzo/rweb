//! The order of a node's children while one batch moves many of them.

use std::collections::HashMap;

use crate::op::NodeId;
use crate::tree::Ids;

/// About how many children a block holds. One twice as long is split.
const BLOCK: usize = 512;

/// The children of one node, in order, in blocks: finding a child, taking it out and putting one at
/// an index go over one block and past the others, not over every child before it.
#[derive(Debug)]
pub(crate) struct Order {
    /// The first block is the first; `next` says the one after each.
    blocks: Vec<Block>,
    /// The block each child is in.
    of: HashMap<NodeId, usize, Ids>,
}

#[derive(Debug)]
struct Block {
    children: Vec<NodeId>,
    next: Option<usize>,
}

impl Order {
    /// The order of `children`, each of which is there once; `None` when they are so few that blocks
    /// are no help.
    pub(crate) fn of(children: &[NodeId]) -> Option<Self> {
        if children.len() <= BLOCK {
            return None;
        }
        let last = (children.len() - 1) / BLOCK;
        let mut of = HashMap::with_capacity_and_hasher(children.len(), Ids::default());
        let blocks = children.chunks(BLOCK).enumerate().map(|(i, children)| {
            of.extend(children.iter().map(|c| (*c, i)));
            Block {
                children: children.to_vec(),
                next: (i < last).then_some(i + 1),
            }
        });
        Some(Self {
            blocks: blocks.collect(),
            of,
        })
    }

    /// How many children there are.
    pub(crate) fn len(&self) -> usize {
        self.of.len()
    }

    /// Takes `child` out, if it is there.
    pub(crate) fn remove(&mut self, child: NodeId) {
        if let Some(block) = self.of.remove(&child) {
            let children = &mut self.blocks[block].children;
            if let Some(at) = children.iter().position(|c| *c == child) {
                children.remove(at);
            }
        }
    }

    /// Puts `child`, which is not there, before the one at `index`, or last: `index` is at most
    /// [`Order::len`].
    pub(crate) fn insert(&mut self, mut index: usize, child: NodeId) {
        let mut block = 0;
        while let (len, Some(next)) = (self.blocks[block].children.len(), self.blocks[block].next)
            && index > len
        {
            index -= len;
            block = next;
        }
        let children = &mut self.blocks[block].children;
        children.insert(index, child);
        self.of.insert(child, block);
        if children.len() >= 2 * BLOCK {
            let children = children.split_off(BLOCK);
            let new = self.blocks.len();
            self.of.extend(children.iter().map(|c| (*c, new)));
            let next = self.blocks[block].next.replace(new);
            self.blocks.push(Block { children, next });
        }
    }

    /// The children, in order.
    pub(crate) fn into_children(self) -> Vec<NodeId> {
        let mut out = Vec::with_capacity(self.len());
        let mut at = Some(0);
        while let Some(block) = at {
            out.extend_from_slice(&self.blocks[block].children);
            at = self.blocks[block].next;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Children put in and taken out all over and in one place, as in a plain list, and no block
    /// grows past its bound.
    #[test]
    fn the_order_is_that_of_a_list_and_the_blocks_stay_short() {
        let id = |n: usize| NodeId::new(u32::try_from(n + 1).unwrap()).unwrap();
        let mut list: Vec<NodeId> = (0..3 * BLOCK + 7).map(id).collect();
        let mut order = Order::of(&list).unwrap();
        // Numbers that are spread, and the same each time.
        let mut seed = 7usize;
        let mut below = |n: usize| {
            seed = (seed * 75 + 74) % 65_537;
            seed % n
        };
        let changes = 12 * BLOCK;
        for i in 0..changes {
            let at = match i % 4 {
                0 => below(list.len() + 1),
                1 => 700,
                2 => 0,
                _ => list.len(),
            };
            let new = id(100_000 + i);
            list.insert(at, new);
            order.insert(at, new);
            if i % 3 == 0 {
                let old = list.remove(below(list.len()));
                order.remove(old);
            }
            assert_eq!(order.len(), list.len());
            if i % 97 == 0 {
                let children: usize = order.blocks.iter().map(|b| b.children.len()).sum();
                assert_eq!(children, list.len());
            }
        }
        // One that is not there takes nothing out.
        order.remove(id(99_999));
        assert!(order.blocks.iter().all(|b| b.children.len() < 2 * BLOCK));
        assert!(order.blocks.len() <= 4 + changes / BLOCK);
        assert_eq!(order.into_children(), list);
    }

    #[test]
    fn a_few_children_need_no_blocks() {
        let id = |n: u32| NodeId::new(n).unwrap();
        let children: Vec<NodeId> = (1..=600).map(id).collect();
        assert!(Order::of(&children[..BLOCK]).is_none());
        for n in [BLOCK + 1, 600] {
            assert_eq!(
                Order::of(&children[..n]).unwrap().into_children(),
                children[..n]
            );
        }
    }
}
