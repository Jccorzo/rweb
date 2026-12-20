//! The retained tree a reader keeps, and how a batch changes it: decoded and validated whole,
//! then applied, or refused with the tree exactly as it was.

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::error::{Error, ErrorKind};
use crate::limits::Limits;
use crate::op::{NodeId, Op, PropEntry, decode_located, element_text, write_entry};
use crate::value::{Content, Props, write_quoted};
use crate::vocab::{Element, Prop};
use crate::wire::skippable;

/// What a node is: an element this reader knows, or one it does not (kept with the fallback
/// its producer declared, so a renderer can draw that instead, or else the children).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NodeKind {
    /// A known element.
    Known(Element),
    /// An element tag this reader does not know.
    Unknown {
        /// The tag.
        tag: u32,
        /// The fallback element tag; 0 for none.
        fallback: u32,
    },
}

impl NodeKind {
    /// The kind a create with these tags makes. A known element needs no fallback, so its
    /// fallback is dropped.
    pub fn from_tags(element: u32, fallback: u32) -> Self {
        match Element::from_tag(element) {
            Some(e) => Self::Known(e),
            None => Self::Unknown {
                tag: element,
                fallback,
            },
        }
    }

    /// The element and fallback tags a create carries for it.
    pub fn tags(self) -> (u32, u32) {
        match self {
            Self::Known(e) => (e.tag(), 0),
            Self::Unknown { tag, fallback } => (tag, fallback),
        }
    }

    /// The known element a renderer draws: the element, else the fallback if it is known.
    /// `None` means: draw the children.
    pub fn drawn(self) -> Option<Element> {
        match self {
            Self::Known(e) => Some(e),
            Self::Unknown { fallback, .. } => Element::from_tag(fallback),
        }
    }

    /// What its nodes hold: as the drawn element's, children when there is none.
    pub fn content(self) -> Content {
        self.drawn().map_or(Content::Children, Element::content)
    }
}

impl From<Element> for NodeKind {
    fn from(e: Element) -> Self {
        Self::Known(e)
    }
}

/// A node's children or text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeContent {
    /// Ordered children.
    Children(Vec<NodeId>),
    /// Text.
    Text(String),
}

/// A node of a [`Tree`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    kind: NodeKind,
    props: Props,
    content: NodeContent,
    parent: Option<NodeId>,
}

impl Node {
    fn new(kind: NodeKind) -> Self {
        Self {
            kind,
            props: Props::new(),
            content: match kind.content() {
                Content::Children => NodeContent::Children(Vec::new()),
                Content::Text => NodeContent::Text(String::new()),
            },
            parent: None,
        }
    }

    /// What it is.
    pub fn kind(&self) -> NodeKind {
        self.kind
    }

    /// Its properties.
    pub fn props(&self) -> &Props {
        &self.props
    }

    /// Its children or text.
    pub fn content(&self) -> &NodeContent {
        &self.content
    }

    /// Its children (none for a text node).
    pub fn children(&self) -> &[NodeId] {
        match &self.content {
            NodeContent::Children(c) => c,
            NodeContent::Text(_) => &[],
        }
    }

    /// Its text, for a text node.
    pub fn text(&self) -> Option<&str> {
        match &self.content {
            NodeContent::Text(t) => Some(t),
            NodeContent::Children(_) => None,
        }
    }

    /// Its parent.
    pub fn parent(&self) -> Option<NodeId> {
        self.parent
    }

    /// Bytes of text and string values, as the tree's byte bound counts them.
    fn string_bytes(&self) -> usize {
        self.props.string_bytes() + self.text().map_or(0, str::len)
    }
}

/// A retained UI tree: nodes by id, one root, every node reachable from it.
///
/// It changes only by whole batches ([`Tree::apply_snapshot`], [`Tree::apply_patch`]); a
/// refused batch leaves it exactly as it was.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tree {
    nodes: HashMap<NodeId, Node>,
    root: Option<NodeId>,
    /// Bytes of text and string values in all nodes.
    bytes: usize,
}

impl Tree {
    /// An empty tree.
    pub fn new() -> Self {
        Self {
            nodes: HashMap::new(),
            root: None,
            bytes: 0,
        }
    }

    /// The root.
    pub fn root(&self) -> Option<NodeId> {
        self.root
    }

    /// Node `id`.
    pub fn get(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(&id)
    }

    /// How many nodes it holds.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether it holds none.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Bytes of text and string values it holds.
    pub fn string_bytes(&self) -> usize {
        self.bytes
    }

    /// Every node with its depth (the root is 1), in document order (parents before children,
    /// children in order). Iterative.
    pub fn walk(&self) -> Walk<'_> {
        Walk {
            tree: self,
            stack: self.root.map(|r| (r, 1)).into_iter().collect(),
        }
    }

    /// Replaces the tree with the one snapshot `bytes` build from empty. On error the tree is
    /// unchanged. Returns what it applied (the previous tree is gone whole, so
    /// [`Applied::removed`] is empty).
    pub fn apply_snapshot(&mut self, bytes: &[u8], limits: &Limits) -> Result<Applied, Error> {
        let (offsets, ops): (Vec<usize>, Vec<Op>) =
            decode_located(bytes, limits)?.into_iter().unzip();
        let mut fresh = Self::new();
        let removed = fresh.apply(true, &ops, Some(&offsets), bytes.len(), limits)?;
        *self = fresh;
        Ok(Applied { ops, removed })
    }

    /// Applies patch `bytes`. On error the tree is unchanged. Returns what it applied.
    pub fn apply_patch(&mut self, bytes: &[u8], limits: &Limits) -> Result<Applied, Error> {
        let (offsets, ops): (Vec<usize>, Vec<Op>) =
            decode_located(bytes, limits)?.into_iter().unzip();
        let removed = self.apply(false, &ops, Some(&offsets), bytes.len(), limits)?;
        Ok(Applied { ops, removed })
    }

    /// [`Tree::apply_snapshot`] for operations in memory, checked as their bytes would be.
    pub fn apply_snapshot_ops(&mut self, ops: &[Op], limits: &Limits) -> Result<(), Error> {
        let mut fresh = Self::new();
        fresh.apply_in_memory(true, ops, limits)?;
        *self = fresh;
        Ok(())
    }

    /// [`Tree::apply_patch`] for operations in memory, checked as their bytes would be.
    pub fn apply_patch_ops(&mut self, ops: &[Op], limits: &Limits) -> Result<(), Error> {
        self.apply_in_memory(false, ops, limits).map(|_| ())
    }

    fn apply_in_memory(
        &mut self,
        fresh: bool,
        ops: &[Op],
        limits: &Limits,
    ) -> Result<Vec<NodeId>, Error> {
        let total: usize = ops.iter().map(Op::encoded_len).sum();
        if total > limits.max_batch_bytes {
            return Err(Error {
                offset: 0,
                kind: ErrorKind::BatchTooLarge {
                    bytes: total,
                    limit: limits.max_batch_bytes,
                },
            });
        }
        if ops.len() > limits.max_ops {
            let offset = ops[..limits.max_ops].iter().map(Op::encoded_len).sum();
            return Err(Error {
                offset,
                kind: ErrorKind::TooManyOps {
                    limit: limits.max_ops,
                },
            });
        }
        self.apply(fresh, ops, None, total, limits)
    }

    fn apply(
        &mut self,
        fresh: bool,
        ops: &[Op],
        offsets: Option<&[usize]>,
        total: usize,
        limits: &Limits,
    ) -> Result<Vec<NodeId>, Error> {
        let mut batch = Batch {
            backup: (!fresh).then(HashMap::new),
            root_before: self.root,
            bytes_before: self.bytes,
            tree: self,
            limits,
            gone: HashSet::new(),
            detached: BTreeSet::new(),
            placed: Vec::new(),
            removed: Vec::new(),
        };
        for (i, op) in ops.iter().enumerate() {
            if let Err(kind) = batch.op(op) {
                batch.rollback();
                let offset = match offsets {
                    Some(o) => o[i],
                    None => ops[..i].iter().map(Op::encoded_len).sum(),
                };
                return Err(Error { offset, kind });
            }
        }
        if let Err(kind) = batch.finish() {
            batch.rollback();
            return Err(Error {
                offset: total,
                kind,
            });
        }
        Ok(batch.removed)
    }

    /// The operations of this tree's snapshot: the one encoding of it. Each node in document
    /// order: `create`, then `set` with its properties (if any), then `text` (if not empty),
    /// then `root` for the root or `insert` at its index under its parent.
    pub fn snapshot_ops(&self) -> Vec<Op> {
        let mut ops = Vec::new();
        let Some(root) = self.root else {
            return ops;
        };
        // (node, its parent and index)
        let mut stack: Vec<(NodeId, Option<(NodeId, u32)>)> = vec![(root, None)];
        while let Some((id, at)) = stack.pop() {
            let Some(node) = self.nodes.get(&id) else {
                continue;
            };
            push_node_ops(&mut ops, id, node.kind, &node.props, node.text());
            ops.push(match at {
                None => Op::Root { id },
                Some((parent, index)) => Op::Insert {
                    parent,
                    index,
                    child: id,
                },
            });
            for (i, c) in node.children().iter().enumerate().rev() {
                stack.push((*c, Some((id, u32::try_from(i).unwrap_or(u32::MAX)))));
            }
        }
        ops
    }

    /// The bytes of this tree's snapshot ([`Tree::snapshot_ops`] encoded).
    pub fn snapshot(&self) -> Vec<u8> {
        crate::op::encode(&self.snapshot_ops())
    }

    /// The canonical text of the tree: one line per node in document order, indented two
    /// spaces per level: its id, its element (a name, or `?tag` with `fallback=`), its
    /// properties as `name=value` in tag order, and for a text node its text, quoted. An empty
    /// tree is the empty string. `docs/VIEW.md` gives the value forms.
    pub fn dump(&self) -> String {
        let mut out = String::new();
        for (id, node, depth) in self.walk() {
            for _ in 1..depth {
                out.push_str("  ");
            }
            out.push_str(&id.to_string());
            out.push(' ');
            let (element, fallback) = node.kind.tags();
            out.push_str(&element_text(element));
            if fallback != 0 {
                out.push_str(" fallback=");
                out.push_str(&element_text(fallback));
            }
            for (p, v) in node.props.iter() {
                out.push(' ');
                write_entry(&mut out, &PropEntry::Value(p, v.clone()));
            }
            if let Some(t) = node.text() {
                out.push(' ');
                write_quoted(&mut out, t);
            }
            out.push('\n');
        }
        out
    }
}

/// Appends the operations that make node `id` (not where it goes).
pub(crate) fn push_node_ops(
    ops: &mut Vec<Op>,
    id: NodeId,
    kind: NodeKind,
    props: &Props,
    text: Option<&str>,
) {
    let (element, fallback) = kind.tags();
    ops.push(Op::Create {
        id,
        element,
        fallback,
    });
    if !props.is_empty() {
        ops.push(Op::Set {
            id,
            props: props
                .iter()
                .map(|(p, v)| PropEntry::Value(p, v.clone()))
                .collect(),
        });
    }
    if let Some(t) = text.filter(|t| !t.is_empty()) {
        ops.push(Op::Text {
            id,
            text: t.to_owned(),
        });
    }
}

/// What an accepted batch did: what a reader that mirrors the tree elsewhere (a DOM) replays.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Applied {
    /// The operations, in order.
    pub ops: Vec<Op>,
    /// Every node the batch's `remove` operations took out of the tree, each removed node with
    /// the subtree it had when it went, in the order taken. Empty for a snapshot.
    pub removed: Vec<NodeId>,
}

/// The nodes of a tree in document order; see [`Tree::walk`].
#[derive(Debug)]
pub struct Walk<'a> {
    tree: &'a Tree,
    stack: Vec<(NodeId, usize)>,
}

impl<'a> Iterator for Walk<'a> {
    type Item = (NodeId, &'a Node, usize);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let (id, depth) = self.stack.pop()?;
            let Some(node) = self.tree.nodes.get(&id) else {
                continue;
            };
            for c in node.children().iter().rev() {
                self.stack.push((*c, depth + 1));
            }
            return Some((id, node, depth));
        }
    }
}

/// One batch being applied: what it changed, so a refusal can put everything back.
struct Batch<'t> {
    tree: &'t mut Tree,
    limits: &'t Limits,
    /// The state before the batch of every node it touched (`None`: it did not exist). Not
    /// kept for a snapshot, whose tree is dropped on refusal.
    backup: Option<HashMap<NodeId, Option<Node>>>,
    root_before: Option<NodeId>,
    bytes_before: usize,
    /// Ids removed in this batch: they may not be created again.
    gone: HashSet<NodeId>,
    /// Live nodes without a parent that are not the root. Empty before the batch (every node
    /// is reachable then), so only nodes the batch touched can be here.
    detached: BTreeSet<NodeId>,
    /// Nodes inserted or made root: their subtrees get the depth check at the end.
    placed: Vec<NodeId>,
    /// Every node the batch's `remove` operations took out, in the order taken.
    removed: Vec<NodeId>,
}

impl Batch<'_> {
    /// Keeps the state of `id` before its first change in this batch.
    fn touch(&mut self, id: NodeId) {
        if let Some(backup) = &mut self.backup {
            backup
                .entry(id)
                .or_insert_with(|| self.tree.nodes.get(&id).cloned());
        }
    }

    fn node(&self, id: NodeId) -> Result<&Node, ErrorKind> {
        self.tree.nodes.get(&id).ok_or(ErrorKind::NoSuchNode(id))
    }

    fn node_mut(&mut self, id: NodeId) -> Result<&mut Node, ErrorKind> {
        self.touch(id);
        self.tree
            .nodes
            .get_mut(&id)
            .ok_or(ErrorKind::NoSuchNode(id))
    }

    fn rollback(self) {
        let Batch {
            tree,
            backup,
            root_before,
            bytes_before,
            ..
        } = self;
        for (id, old) in backup.into_iter().flatten() {
            match old {
                Some(node) => {
                    tree.nodes.insert(id, node);
                }
                None => {
                    tree.nodes.remove(&id);
                }
            }
        }
        tree.root = root_before;
        tree.bytes = bytes_before;
    }

    fn op(&mut self, op: &Op) -> Result<(), ErrorKind> {
        match op {
            Op::Create {
                id,
                element,
                fallback,
            } => {
                if *element == 0 {
                    return Err(ErrorKind::ZeroElement);
                }
                if self.tree.nodes.contains_key(id) {
                    return Err(ErrorKind::IdInUse(*id));
                }
                if self.gone.contains(id) {
                    return Err(ErrorKind::IdReused(*id));
                }
                self.touch(*id);
                self.tree
                    .nodes
                    .insert(*id, Node::new(NodeKind::from_tags(*element, *fallback)));
                self.detached.insert(*id);
            }
            Op::Set { id, props } => {
                self.node(*id)?;
                let mut last = None;
                for p in props {
                    let tag = p.tag();
                    if last.is_some_and(|l| tag <= l) {
                        return Err(ErrorKind::PropertiesOutOfOrder { tag });
                    }
                    last = Some(tag);
                    match p {
                        PropEntry::Value(prop, v) => {
                            if v.ty() != prop.ty() {
                                return Err(ErrorKind::BadValue { prop: *prop });
                            }
                            if let crate::vocab::Value::String(s) = v
                                && s.len() > self.limits.max_value_bytes
                            {
                                return Err(ErrorKind::ValueTooLong {
                                    bytes: s.len(),
                                    limit: self.limits.max_value_bytes,
                                });
                            }
                        }
                        PropEntry::Raw { tag, .. } => {
                            if Prop::from_tag(*tag).is_none() && !skippable(*tag) {
                                return Err(ErrorKind::UnknownProperty { tag: *tag });
                            }
                        }
                    }
                }
                let node = self.node_mut(*id)?;
                let before = node.props.string_bytes();
                for p in props {
                    match p {
                        PropEntry::Value(prop, v) => {
                            node.props.put(*prop, v.clone());
                        }
                        // A value this reader does not understand: the property has no
                        // value it knows.
                        PropEntry::Raw { tag, .. } => {
                            if let Some(prop) = Prop::from_tag(*tag) {
                                node.props.remove(prop);
                            }
                        }
                    }
                }
                let after = node.props.string_bytes();
                self.tree.bytes = self.tree.bytes - before + after;
            }
            Op::Clear { id, tags } => {
                self.node(*id)?;
                let mut last = None;
                for &tag in tags {
                    if last.is_some_and(|l| tag <= l) {
                        return Err(ErrorKind::PropertiesOutOfOrder { tag });
                    }
                    last = Some(tag);
                    if Prop::from_tag(tag).is_none() && !skippable(tag) {
                        return Err(ErrorKind::UnknownProperty { tag });
                    }
                }
                let node = self.node_mut(*id)?;
                let before = node.props.string_bytes();
                for &tag in tags {
                    if let Some(prop) = Prop::from_tag(tag) {
                        node.props.remove(prop);
                    }
                }
                let after = node.props.string_bytes();
                self.tree.bytes = self.tree.bytes - before + after;
            }
            Op::Text { id, text } => {
                if self.node(*id)?.text().is_none() {
                    return Err(ErrorKind::NotText(*id));
                }
                if text.len() > self.limits.max_text_bytes {
                    return Err(ErrorKind::TextTooLong {
                        bytes: text.len(),
                        limit: self.limits.max_text_bytes,
                    });
                }
                let node = self.node_mut(*id)?;
                if let NodeContent::Text(t) = &mut node.content {
                    let before = t.len();
                    t.clone_from(text);
                    self.tree.bytes = self.tree.bytes - before + text.len();
                }
            }
            Op::Insert {
                parent,
                index,
                child,
            } => self.insert(*parent, *index, *child)?,
            Op::Remove { id } => self.remove(*id)?,
            Op::Root { id } => {
                if self.node(*id)?.parent.is_some() {
                    return Err(ErrorKind::HasParent(*id));
                }
                if self.tree.root != Some(*id) {
                    if let Some(old) = self.tree.root {
                        self.detached.insert(old);
                    }
                    self.tree.root = Some(*id);
                    self.detached.remove(id);
                    self.placed.push(*id);
                }
            }
            Op::Unknown { tag, .. } => {
                if !skippable(*tag) {
                    return Err(ErrorKind::UnknownRecord { tag: *tag });
                }
            }
        }
        Ok(())
    }

    fn insert(&mut self, parent: NodeId, index: u32, child: NodeId) -> Result<(), ErrorKind> {
        if self.node(parent)?.text().is_some() {
            return Err(ErrorKind::NotContainer(parent));
        }
        let old_parent = self.node(child)?.parent;
        if self.tree.root == Some(child) {
            return Err(ErrorKind::RootAsChild(child));
        }
        // The child may not be the parent or one of its ancestors. The walk is bounded: a
        // parent with `max_depth` ancestors is too deep for any child.
        let mut cur = parent;
        let mut ancestors = 0;
        loop {
            if cur == child {
                return Err(ErrorKind::Cycle { parent, child });
            }
            let Some(up) = self.node(cur)?.parent else {
                break;
            };
            ancestors += 1;
            if ancestors >= self.limits.max_depth {
                return Err(ErrorKind::TooDeep {
                    node: parent,
                    limit: self.limits.max_depth,
                });
            }
            cur = up;
        }
        match old_parent {
            Some(old) => {
                let node = self.node_mut(old)?;
                if let NodeContent::Children(c) = &mut node.content {
                    c.retain(|x| *x != child);
                }
            }
            None => {
                self.detached.remove(&child);
            }
        }
        let node = self.node_mut(parent)?;
        let NodeContent::Children(children) = &mut node.content else {
            return Err(ErrorKind::NotContainer(parent));
        };
        let len = children.len();
        let at = usize::try_from(index).unwrap_or(usize::MAX);
        if at > len {
            return Err(ErrorKind::IndexOutOfRange { parent, index, len });
        }
        children.insert(at, child);
        self.node_mut(child)?.parent = Some(parent);
        self.placed.push(child);
        Ok(())
    }

    fn remove(&mut self, id: NodeId) -> Result<(), ErrorKind> {
        let parent = self.node(id)?.parent;
        if self.tree.root == Some(id) {
            self.tree.root = None;
        } else if let Some(p) = parent {
            let node = self.node_mut(p)?;
            if let NodeContent::Children(c) = &mut node.content {
                c.retain(|x| *x != id);
            }
        } else {
            self.detached.remove(&id);
        }
        let mut stack = vec![id];
        while let Some(n) = stack.pop() {
            let Some(node) = self.tree.nodes.remove(&n) else {
                continue;
            };
            stack.extend_from_slice(node.children());
            self.tree.bytes -= node.string_bytes();
            self.gone.insert(n);
            self.removed.push(n);
            if let Some(backup) = &mut self.backup {
                backup.entry(n).or_insert(Some(node));
            }
        }
        Ok(())
    }

    /// The checks on the whole batch's result.
    fn finish(&mut self) -> Result<(), ErrorKind> {
        if let Some(id) = self.detached.iter().next() {
            return Err(ErrorKind::Unattached(*id));
        }
        let limits = self.limits;
        if self.tree.nodes.len() > limits.max_nodes {
            return Err(ErrorKind::TooManyNodes {
                nodes: self.tree.nodes.len(),
                limit: limits.max_nodes,
            });
        }
        if self.tree.bytes > limits.max_tree_bytes {
            return Err(ErrorKind::TreeTooLarge {
                bytes: self.tree.bytes,
                limit: limits.max_tree_bytes,
            });
        }
        // Depth, for every subtree the batch put somewhere. When walking up from each of them
        // would cost as much as walking the whole tree (a snapshot), walk the whole tree.
        if self.placed.is_empty() {
            return Ok(());
        }
        if self.placed.len().saturating_mul(limits.max_depth) >= self.tree.nodes.len() {
            let mut stack: Vec<(NodeId, usize)> =
                self.tree.root.map(|r| (r, 1)).into_iter().collect();
            while let Some((n, d)) = stack.pop() {
                if d > limits.max_depth {
                    return Err(ErrorKind::TooDeep {
                        node: n,
                        limit: limits.max_depth,
                    });
                }
                if let Some(node) = self.tree.nodes.get(&n) {
                    stack.extend(node.children().iter().map(|c| (*c, d + 1)));
                }
            }
            return Ok(());
        }
        // Otherwise each placed subtree, each node looked at once.
        let mut seen = HashSet::new();
        for &p in &self.placed {
            if seen.contains(&p) || !self.tree.nodes.contains_key(&p) {
                continue;
            }
            let mut depth = 1;
            let mut cur = p;
            while let Some(up) = self.tree.nodes.get(&cur).and_then(|n| n.parent) {
                depth += 1;
                if depth > limits.max_depth {
                    return Err(ErrorKind::TooDeep {
                        node: p,
                        limit: limits.max_depth,
                    });
                }
                cur = up;
            }
            let mut stack = vec![(p, depth)];
            while let Some((n, d)) = stack.pop() {
                if d > limits.max_depth {
                    return Err(ErrorKind::TooDeep {
                        node: n,
                        limit: limits.max_depth,
                    });
                }
                seen.insert(n);
                if let Some(node) = self.tree.nodes.get(&n) {
                    for c in node.children() {
                        if !seen.contains(c) {
                            stack.push((*c, d + 1));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
