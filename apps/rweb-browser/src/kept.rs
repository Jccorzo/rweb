//! What the window keeps for nodes of an interactive page from one of its trees to the next:
//! the focus of an element, where a scroll container is scrolled to, the rows of a long list.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use rweb_view::NodeId;

/// Something kept for each of some nodes of a page. See [`Kept::sync`].
#[derive(Clone, Debug)]
pub struct Kept<T> {
    /// By node, each with its author's id.
    held: BTreeMap<NodeId, (Option<Rc<str>>, T)>,
}

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self {
            held: BTreeMap::new(),
        }
    }
}

impl<T> Kept<T> {
    /// The page is another tree now, in which `nodes` (each with its author's id) are those to
    /// keep something for. A node that was there with the same author's id is the same one. A
    /// page that was started again may name its nodes otherwise: what was kept goes with the
    /// author's id then. The others get a `new` one, and what is left goes.
    ///
    /// Returns those that are at another node now: which they were at, and which they are at.
    pub fn sync<'t>(
        &mut self,
        nodes: impl IntoIterator<Item = (NodeId, Option<&'t str>)>,
        mut new: impl FnMut(NodeId) -> T,
    ) -> Vec<(NodeId, NodeId)> {
        let mut before = std::mem::take(&mut self.held);
        let mut fresh = Vec::new();
        for (id, key) in nodes {
            if before
                .get(&id)
                .is_some_and(|(was, _)| was.as_deref() == key)
                && let Some(held) = before.remove(&id)
            {
                self.held.insert(id, held);
            } else {
                fresh.push((id, key));
            }
        }
        let mut named: HashMap<Rc<str>, (NodeId, T)> = before
            .into_iter()
            .filter_map(|(id, (key, held))| Some((key?, (id, held))))
            .collect();
        let mut moved = Vec::new();
        for (id, key) in fresh {
            let held = match key.and_then(|key| named.remove(key)) {
                Some((was, held)) => {
                    moved.push((was, id));
                    held
                }
                None => new(id),
            };
            self.held.insert(id, (key.map(Rc::from), held));
        }
        moved
    }

    /// Forgets everything.
    pub fn clear(&mut self) {
        self.held.clear();
    }

    /// What is kept for `node`.
    pub fn get(&self, node: NodeId) -> Option<&T> {
        self.held.get(&node).map(|(_, held)| held)
    }

    /// What is kept for `node`, to change it.
    pub fn get_mut(&mut self, node: NodeId) -> Option<&mut T> {
        self.held.get_mut(&node).map(|(_, held)| held)
    }

    /// Each node with what is kept for it, by node.
    pub fn iter(&self) -> impl Iterator<Item = (NodeId, &T)> {
        self.held.iter().map(|(id, (_, held))| (*id, held))
    }

    /// Each node with what is kept for it, to change it, by node.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (NodeId, &mut T)> {
        self.held.iter_mut().map(|(id, (_, held))| (*id, held))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u32) -> NodeId {
        NodeId::new(n).unwrap()
    }

    #[test]
    fn what_is_kept_stays_with_its_node_or_its_authors_id() {
        let mut kept = Kept::default();
        let mut next = 0;
        let mut new = |_| {
            next += 1;
            next
        };
        let first = [(id(1), Some("a")), (id(2), Some("b")), (id(3), None)];
        assert_eq!(kept.sync(first, &mut new), []);
        let all = |k: &Kept<i32>| k.iter().map(|(n, v)| (n.get(), *v)).collect::<Vec<_>>();
        assert_eq!(all(&kept), [(1, 1), (2, 2), (3, 3)]);
        // A node added, one gone.
        let second = [(id(1), Some("a")), (id(3), None), (id(4), Some("d"))];
        assert_eq!(kept.sync(second, &mut new), []);
        assert_eq!(all(&kept), [(1, 1), (3, 3), (4, 4)]);
        // The page was started again: its nodes are others, by the numbers of these.
        let third = [(id(3), Some("a")), (id(1), None), (id(4), Some("e"))];
        assert_eq!(kept.sync(third, &mut new), [(id(1), id(3))]);
        assert_eq!(all(&kept), [(1, 5), (3, 1), (4, 6)]);
        // Two with one author's id: the first of them.
        let fourth = [(id(8), Some("a")), (id(9), Some("a"))];
        assert_eq!(kept.sync(fourth, &mut new), [(id(3), id(8))]);
        assert_eq!(all(&kept), [(8, 1), (9, 7)]);
    }
}
