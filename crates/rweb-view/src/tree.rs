//! The retained tree a reader keeps, and how a batch changes it: decoded and validated whole,
//! then applied, or refused with the tree exactly as it was.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::ops::{Deref, DerefMut};

use crate::behaviour::{Named, Names};
use crate::control::Write;
use crate::error::{Error, ErrorKind};
use crate::limits::Limits;
use crate::op::{NodeId, Op, PropEntry, Unknown, decode_located, element_text, write_entry};
use crate::order::Order;
use crate::overlay::{Overlay, OverlayKind};
use crate::produce::BatchKind;
use crate::template::{Plain, Template, TemplateId, Templates};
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

    /// The element and fallback tags a create carries for it: a known element's declared
    /// fallback ([`Element::fallback`], 0 for none), so a reader of an older level can draw it.
    pub fn tags(self) -> (u32, u32) {
        match self {
            Self::Known(e) => (e.tag(), e.fallback().map_or(0, Element::tag)),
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
///
/// Two trees are equal when they have the same nodes, whatever templates ([`Tree::templates`]) the
/// batches they came from declared.
#[derive(Clone, Debug, Default)]
pub struct Tree {
    nodes: Nodes,
    root: Option<NodeId>,
    /// Bytes of text and string values in all nodes.
    bytes: usize,
    /// How many of the nodes draw an image.
    images: usize,
    /// What the nodes declare for the browser to carry out, counted.
    declared: Declared,
    /// The node each disclosure toggles, and what each overlay is: settled by the last batch that
    /// could change it.
    named: Named,
    /// What the batches since the last snapshot, and that one, declared.
    templates: Templates,
}

/// The nodes of a tree by their ids. It is the map, except that a guest has what looks a node up
/// once, and calls it: a tree does that in so many places that copies of it make a module larger,
/// and a page no faster.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Nodes(HashMap<NodeId, Node, Ids>);

impl Nodes {
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn get(&self, id: &NodeId) -> Option<&Node> {
        self.0.get(id)
    }

    fn contains_key(&self, id: &NodeId) -> bool {
        self.get(id).is_some()
    }
}

impl Deref for Nodes {
    type Target = HashMap<NodeId, Node, Ids>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Nodes {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl PartialEq for Tree {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            nodes,
            root,
            bytes,
            images,
            declared,
            named,
            templates: _,
        } = self;
        *nodes == other.nodes
            && *root == other.root
            && *bytes == other.bytes
            && *images == other.images
            && *declared == other.declared
            && *named == other.named
    }
}

impl Eq for Tree {}

/// How a tree finds its nodes: the hash of an id is its product with a random odd number, which each
/// tree has its own of. The page chooses the ids and cannot know the number, so no choice of them
/// falls together more than any other would (multiply-shift hashing is universal). A batch looks
/// each node up many times, which with the general hash was most of what it cost.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ids(u64);

impl Default for Ids {
    fn default() -> Self {
        Self(RandomState::new().hash_one(()) | 1)
    }
}

impl BuildHasher for Ids {
    type Hasher = IdHasher;

    fn build_hasher(&self) -> IdHasher {
        IdHasher {
            by: self.0,
            hash: 0,
        }
    }
}

pub(crate) struct IdHasher {
    by: u64,
    hash: u64,
}

impl Hasher for IdHasher {
    fn write_u32(&mut self, id: u32) {
        // The high half of the product is the part that depends on all of the id, and a table
        // takes its place from the low bits of the hash.
        self.hash = (self.hash ^ u64::from(id))
            .wrapping_mul(self.by)
            .rotate_left(32);
    }

    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.write_u32(u32::from(*b));
        }
    }

    fn finish(&self) -> u64 {
        self.hash
    }
}

/// How much of what a page declares ([`crate::behaviour`]) a tree holds, for its bounds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Declared {
    /// Styles of states.
    state_styles: usize,
    /// Disclosures.
    disclosures: usize,
    /// Dialogs, popovers and menus.
    overlays: usize,
    /// Keys bound.
    shortcuts: usize,
}

impl Declared {
    /// What `node` declares.
    fn of(node: &Node) -> Self {
        Self {
            state_styles: crate::behaviour::state_styles(&node.props),
            disclosures: usize::from(node.kind == NodeKind::Known(Element::Disclosure)),
            overlays: usize::from(OverlayKind::of(node.kind).is_some()),
            shortcuts: crate::behaviour::shortcuts(&node.props),
        }
    }

    fn add(&mut self, more: Self) {
        self.state_styles += more.state_styles;
        self.disclosures += more.disclosures;
        self.overlays += more.overlays;
        self.shortcuts += more.shortcuts;
    }

    fn take(&mut self, less: Self) {
        self.state_styles -= less.state_styles;
        self.disclosures -= less.disclosures;
        self.overlays -= less.overlays;
        self.shortcuts -= less.shortcuts;
    }
}

impl Tree {
    /// An empty tree.
    pub fn new() -> Self {
        Self {
            nodes: Nodes::default(),
            root: None,
            bytes: 0,
            images: 0,
            declared: Declared::default(),
            named: Named::default(),
            templates: Templates::new(),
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

    /// The node disclosure `id` shows and hides (`None` when `id` is no disclosure).
    pub fn toggled(&self, id: NodeId) -> Option<NodeId> {
        self.named.toggles.get(&id).copied()
    }

    /// Every disclosure with the node it shows and hides.
    pub fn toggles(&self) -> impl Iterator<Item = (NodeId, NodeId)> + '_ {
        self.named.toggles.iter().map(|(d, t)| (*d, *t))
    }

    /// What dialog, popover or menu `id` is (`None` when it is none of them).
    pub fn overlay(&self, id: NodeId) -> Option<Overlay> {
        self.named.overlays.get(&id).copied()
    }

    /// Every dialog, popover and menu, by node.
    pub fn overlays(&self) -> impl Iterator<Item = (NodeId, Overlay)> + '_ {
        self.named.overlays.iter().map(|(id, o)| (*id, *o))
    }

    /// The templates a batch may use ([`crate::Op::UseTemplate`]), by id: what the last snapshot
    /// and the patches since declared.
    pub fn templates(&self) -> impl ExactSizeIterator<Item = (TemplateId, &Template)> + '_ {
        self.templates.iter().map(|(id, t)| (*id, t))
    }

    /// How many keys it binds.
    pub(crate) fn shortcuts(&self) -> usize {
        self.declared.shortcuts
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

    /// How many of its nodes draw an image.
    pub fn images(&self) -> usize {
        self.images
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
        let plain = self.read(BatchKind::Snapshot, bytes, limits)?;
        self.apply_plain(BatchKind::Snapshot, plain, limits)
    }

    /// Applies patch `bytes`. On error the tree is unchanged. Returns what it applied.
    pub fn apply_patch(&mut self, bytes: &[u8], limits: &Limits) -> Result<Applied, Error> {
        let plain = self.read(BatchKind::Patch, bytes, limits)?;
        self.apply_plain(BatchKind::Patch, plain, limits)
    }

    /// [`Tree::apply_snapshot`] for operations in memory, checked as their bytes would be.
    pub fn apply_snapshot_ops(&mut self, ops: &[Op], limits: &Limits) -> Result<(), Error> {
        let plain = self.read_ops(BatchKind::Snapshot, ops, limits)?;
        self.commit(BatchKind::Snapshot, plain, limits).map(|_| ())
    }

    /// [`Tree::apply_patch`] for operations in memory, checked as their bytes would be.
    pub fn apply_patch_ops(&mut self, ops: &[Op], limits: &Limits) -> Result<(), Error> {
        let plain = self.read_ops(BatchKind::Patch, ops, limits)?;
        self.commit(BatchKind::Patch, plain, limits).map(|_| ())
    }

    /// Applies `ops`, a batch of `kind` that the tree's own producer made, checked as any other. A
    /// producer's batch is plain until it goes out ([`crate::Producer::for_level`]), so nothing here
    /// knows how to write out the use of a template.
    pub(crate) fn apply_own(
        &mut self,
        kind: BatchKind,
        ops: &[Op],
        limits: &Limits,
    ) -> Result<(), Error> {
        let plain = Plain::of_plain(ops, encoded_len(ops, limits)?);
        self.change(kind, &plain, limits).map(|_| ())
    }

    /// The templates a batch of `kind` may use besides those it declares.
    fn known(&self, kind: BatchKind) -> &Templates {
        match kind {
            BatchKind::Snapshot => &crate::template::NONE,
            BatchKind::Patch => &self.templates,
        }
    }

    /// The operations of the batch `bytes` of `kind`, every use of a template written out.
    pub(crate) fn read(
        &self,
        kind: BatchKind,
        bytes: &[u8],
        limits: &Limits,
    ) -> Result<Plain<'static>, Error> {
        let located = decode_located(bytes, limits, Unknown::Skipped)?;
        Plain::read(self.known(kind), located, bytes.len(), limits)
    }

    /// [`Tree::read`] for operations in memory, checked as their bytes would be.
    pub(crate) fn read_ops<'a>(
        &self,
        kind: BatchKind,
        ops: &'a [Op],
        limits: &Limits,
    ) -> Result<Plain<'a>, Error> {
        let total = encoded_len(ops, limits)?;
        Plain::of_ops(self.known(kind), ops, total, limits)
    }

    /// Applies `plain`, a batch of `kind` read for this tree ([`Tree::read`]). On error the tree is
    /// unchanged. Returns what it applied.
    pub(crate) fn apply_plain(
        &mut self,
        kind: BatchKind,
        plain: Plain<'_>,
        limits: &Limits,
    ) -> Result<Applied, Error> {
        let (ops, removed) = self.commit(kind, plain, limits)?;
        Ok(Applied {
            ops: ops.into_owned(),
            removed,
            writes: Vec::new(),
        })
    }

    /// [`Tree::apply_plain`], giving the operations as they were and what they removed.
    fn commit<'a>(
        &mut self,
        kind: BatchKind,
        plain: Plain<'a>,
        limits: &Limits,
    ) -> Result<(Cow<'a, [Op]>, Vec<NodeId>), Error> {
        let removed = self.change(kind, &plain, limits)?;
        self.templates.extend(plain.declared);
        Ok((plain.ops, removed))
    }

    /// Applies the operations of `plain`, and gives what they removed.
    fn change(
        &mut self,
        kind: BatchKind,
        plain: &Plain<'_>,
        limits: &Limits,
    ) -> Result<Vec<NodeId>, Error> {
        match kind {
            BatchKind::Snapshot => {
                let mut fresh = Self::new();
                let removed = fresh.apply(true, plain, limits)?;
                *self = fresh;
                Ok(removed)
            }
            BatchKind::Patch => self.apply(false, plain, limits),
        }
    }

    fn apply(
        &mut self,
        fresh: bool,
        plain: &Plain<'_>,
        limits: &Limits,
    ) -> Result<Vec<NodeId>, Error> {
        let ops = &*plain.ops;
        if fresh {
            let nodes = ops.iter().filter(|op| matches!(op, Op::Create { .. }));
            self.nodes.reserve(nodes.count().min(limits.max_nodes));
        }
        let mut batch = Batch::new(self, fresh, limits);
        for (i, op) in ops.iter().enumerate() {
            if let Err(kind) = batch.op(op) {
                batch.rollback();
                return Err(Error {
                    offset: plain.offset(i),
                    kind,
                });
            }
        }
        batch.settle_orders();
        if let Err(kind) = batch.finish().and_then(|()| batch.settle_named()) {
            batch.rollback();
            return Err(Error {
                offset: plain.total,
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

/// How many bytes the batch `ops` takes, within the bounds on a batch.
fn encoded_len(ops: &[Op], limits: &Limits) -> Result<usize, Error> {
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
    Ok(total)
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
    /// The operations, in order, each use of a template as the operations it stands for: there is
    /// no [`Op::Template`] and no [`Op::UseTemplate`] among them. Of a batch read from its bytes they
    /// are without the properties that this reader does not know, which change nothing.
    pub ops: Vec<Op>,
    /// Every node the batch's `remove` operations took out of the tree, each removed node with
    /// the subtree it had when it went, in the order taken. Empty for a snapshot.
    pub removed: Vec<NodeId>,
    /// What became of each write to a control, in the order of the nodes' first writes:
    /// filled in only when the batch went through [`crate::Controls::apply`].
    pub writes: Vec<(NodeId, Write)>,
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
    backup: Option<Backup>,
    root_before: Option<NodeId>,
    bytes_before: usize,
    images_before: usize,
    declared_before: Declared,
    /// Ids removed in this batch: they may not be created again.
    gone: HashSet<NodeId, Ids>,
    /// Live nodes without a parent that are not the root. Empty before the batch (every node
    /// is reachable then), so only nodes the batch touched can be here.
    detached: HashSet<NodeId, Ids>,
    /// Nodes inserted or made root: their subtrees get the depth check at the end.
    placed: Vec<NodeId>,
    /// Nodes whose `name` the batch set: their forms get the check on names at the end.
    named: Vec<NodeId>,
    /// Nodes that lost a property, or whose `clickable` the batch set: they get the check on
    /// text and links at the end.
    changed: Vec<NodeId>,
    /// Lists that lost a child, and nodes whose count of rows, row height or row index the
    /// batch set or cleared: their lists get the check on lists at the end.
    listed: Vec<NodeId>,
    /// Nodes whose `header_row` the batch set: their tables get the check on blocks at the end.
    headed: Vec<NodeId>,
    /// Every node the batch's `remove` operations took out, in the order taken.
    removed: Vec<NodeId>,
    /// Whether the batch set or cleared a `key`, a `toggles` or an `anchor`: what disclosures and
    /// overlays name is settled again.
    keyed: bool,
    /// Whether the batch set a `checked`: how many overlays are open is counted again.
    checked: bool,
    /// How many children were gone over to take one out or to put one before others.
    passed: usize,
    /// The children of the nodes whose order is kept in blocks, from when [`Batch::passed`] is
    /// [`PASSED`]. The nodes themselves have none meanwhile: they get them back when the
    /// operations are done ([`Batch::settle_orders`]).
    orders: HashMap<NodeId, Order, Ids>,
}

/// How many children a batch may go over before it keeps those of the nodes it changes in blocks. To
/// make the blocks takes longer than to go over the children a few times, which is all that most
/// batches do.
const PASSED: usize = 1 << 20;

/// Nodes as they were.
#[derive(Default)]
struct Backup {
    of: HashSet<NodeId, Ids>,
    /// Each once; `None` where there was none.
    nodes: Vec<(NodeId, Option<Node>)>,
}

impl Backup {
    /// Keeps node `id`, which is `as_it_is`, unless it was kept already.
    fn keep(&mut self, id: NodeId, as_it_is: impl FnOnce() -> Option<Node>) {
        if self.of.insert(id) {
            self.nodes.push((id, as_it_is()));
        }
    }
}

impl<'t> Batch<'t> {
    /// A batch for `tree`, which is empty when it is `fresh`.
    fn new(tree: &'t mut Tree, fresh: bool, limits: &'t Limits) -> Self {
        Self {
            backup: (!fresh).then(Backup::default),
            root_before: tree.root,
            bytes_before: tree.bytes,
            images_before: tree.images,
            declared_before: tree.declared,
            tree,
            limits,
            gone: HashSet::default(),
            detached: HashSet::default(),
            placed: Vec::new(),
            named: Vec::new(),
            changed: Vec::new(),
            listed: Vec::new(),
            headed: Vec::new(),
            removed: Vec::new(),
            keyed: false,
            checked: false,
            passed: 0,
            orders: HashMap::default(),
        }
    }
}

impl Batch<'_> {
    /// Keeps the state of `id` before its first change in this batch.
    fn touch(&mut self, id: NodeId) {
        if let Some(backup) = &mut self.backup {
            backup.keep(id, || self.tree.nodes.get(&id).cloned());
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
            images_before,
            declared_before,
            ..
        } = self;
        for (id, old) in backup.into_iter().flat_map(|b| b.nodes) {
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
        tree.images = images_before;
        tree.declared = declared_before;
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
                let kind = NodeKind::from_tags(*element, *fallback);
                self.tree.images += usize::from(is_image(kind));
                let node = Node::new(kind);
                self.tree.declared.add(Declared::of(&node));
                self.tree.nodes.insert(*id, node);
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
                            if let (Prop::Shortcut, crate::vocab::Value::String(s)) = (*prop, v)
                                && let Err(why) = crate::behaviour::Shortcut::parse(s)
                            {
                                return Err(ErrorKind::BadShortcut { why });
                            }
                            if let crate::vocab::Value::Url(u) = v
                                && u.as_str().len() > self.limits.max_url_bytes
                            {
                                return Err(ErrorKind::UrlTooLong {
                                    bytes: u.as_str().len(),
                                    limit: self.limits.max_url_bytes,
                                });
                            }
                            if let crate::vocab::Value::Count(n) = v
                                && let Some((min, max)) = range(*prop, self.limits)
                                && !(min..=max).contains(n)
                            {
                                return Err(ErrorKind::OutOfRange {
                                    prop: *prop,
                                    value: *n,
                                    min,
                                    max,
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
                if props
                    .iter()
                    .any(|p| matches!(p, PropEntry::Value(Prop::Name, _)))
                {
                    self.named.push(*id);
                }
                if props.iter().any(|p| match p {
                    PropEntry::Raw { tag, .. } => Prop::from_tag(*tag).is_some(),
                    PropEntry::Value(prop, _) => *prop == Prop::Clickable,
                }) {
                    self.changed.push(*id);
                }
                self.keyed |= props.iter().any(|p| names_node(p.tag()));
                self.checked |= props.iter().any(|p| p.tag() == Prop::Checked.tag());
                if props.iter().any(|p| of_lists(p.tag())) {
                    self.listed.push(*id);
                }
                if props
                    .iter()
                    .any(|p| matches!(p, PropEntry::Value(Prop::HeaderRow, _)))
                {
                    self.headed.push(*id);
                }
                let node = self.node_mut(*id)?;
                let before = node.props.string_bytes();
                let declared = Declared::of(node);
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
                let declares = Declared::of(node);
                self.tree.bytes = self.tree.bytes - before + after;
                self.tree.declared.take(declared);
                self.tree.declared.add(declares);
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
                self.changed.push(*id);
                self.keyed |= tags.iter().any(|t| names_node(*t));
                if tags.iter().any(|t| of_lists(*t)) {
                    self.listed.push(*id);
                }
                let node = self.node_mut(*id)?;
                let before = node.props.string_bytes();
                let declared = Declared::of(node);
                for &tag in tags {
                    if let Some(prop) = Prop::from_tag(tag) {
                        node.props.remove(prop);
                    }
                }
                let after = node.props.string_bytes();
                let declares = Declared::of(node);
                self.tree.bytes = self.tree.bytes - before + after;
                self.tree.declared.take(declared);
                self.tree.declared.add(declares);
            }
            Op::Text { id, text } => {
                let node = self.node(*id)?;
                if node.text().is_none() {
                    return Err(ErrorKind::NotText(*id));
                }
                if text.len() > self.limits.max_text_bytes {
                    return Err(ErrorKind::TextTooLong {
                        bytes: text.len(),
                        limit: self.limits.max_text_bytes,
                    });
                }
                if is_text_input(node.kind) && text.len() > self.limits.max_input_bytes {
                    return Err(ErrorKind::InputTooLong {
                        bytes: text.len(),
                        limit: self.limits.max_input_bytes,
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
            // Not reached: a batch is applied with every use written out.
            Op::Template { .. } | Op::UseTemplate(_) => {
                return Err(ErrorKind::UnknownRecord { tag: op.tag() });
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
                self.listed.push(old);
                self.take_child(old, child)?;
            }
            None => {
                self.detached.remove(&child);
            }
        }
        self.put_child(parent, index, child)?;
        self.node_mut(child)?.parent = Some(parent);
        self.placed.push(child);
        Ok(())
    }

    /// The children of `parent` when they are kept in blocks, which they are from now on if there
    /// are many and the batch has gone over so many children that it pays.
    fn order(&mut self, parent: NodeId) -> Result<Option<&mut Order>, ErrorKind> {
        if self.passed < PASSED {
            return Ok(None);
        }
        if !self.orders.contains_key(&parent) {
            let NodeContent::Children(children) = &mut self.node_mut(parent)?.content else {
                return Ok(None);
            };
            let Some(order) = Order::of(children) else {
                return Ok(None);
            };
            children.clear();
            self.orders.insert(parent, order);
        }
        Ok(self.orders.get_mut(&parent))
    }

    /// Takes `child` out of the children of `parent`.
    fn take_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), ErrorKind> {
        if let Some(order) = self.order(parent)? {
            order.remove(child);
        } else if let NodeContent::Children(children) = &mut self.node_mut(parent)?.content {
            let passed = children.len();
            children.retain(|c| *c != child);
            self.passed += passed;
        }
        Ok(())
    }

    /// Puts `child` among the children of `parent`, before the one at `index` or last.
    fn put_child(&mut self, parent: NodeId, index: u32, child: NodeId) -> Result<(), ErrorKind> {
        let at = usize::try_from(index).unwrap_or(usize::MAX);
        let past = |len| Err(ErrorKind::IndexOutOfRange { parent, index, len });
        if let Some(order) = self.order(parent)? {
            if at > order.len() {
                return past(order.len());
            }
            order.insert(at, child);
        } else if let NodeContent::Children(children) = &mut self.node_mut(parent)?.content {
            let len = children.len();
            if at > len {
                return past(len);
            }
            children.insert(at, child);
            self.passed += len - at;
        }
        Ok(())
    }

    /// Gives node `id` its children back, if they are kept in blocks.
    fn settle_order(&mut self, id: NodeId) {
        if let Some(order) = self.orders.remove(&id)
            && let Some(node) = self.tree.nodes.get_mut(&id)
        {
            node.content = NodeContent::Children(order.into_children());
        }
    }

    /// Gives every node its children back: what is read from here on is the nodes.
    fn settle_orders(&mut self) {
        let ids: Vec<NodeId> = self.orders.keys().copied().collect();
        for id in ids {
            self.settle_order(id);
        }
    }

    fn remove(&mut self, id: NodeId) -> Result<(), ErrorKind> {
        let parent = self.node(id)?.parent;
        if self.tree.root == Some(id) {
            self.tree.root = None;
        } else if let Some(p) = parent {
            self.listed.push(p);
            self.take_child(p, id)?;
        } else {
            self.detached.remove(&id);
        }
        let mut stack = vec![id];
        while let Some(n) = stack.pop() {
            self.settle_order(n);
            let Some(node) = self.tree.nodes.remove(&n) else {
                continue;
            };
            stack.extend_from_slice(node.children());
            self.tree.bytes -= node.string_bytes();
            self.tree.images -= usize::from(is_image(node.kind));
            self.tree.declared.take(Declared::of(&node));
            self.gone.insert(n);
            self.removed.push(n);
            if let Some(backup) = &mut self.backup {
                backup.keep(n, || Some(node));
            }
        }
        Ok(())
    }

    /// The checks on the whole batch's result.
    fn finish(&mut self) -> Result<(), ErrorKind> {
        if let Some(id) = self.detached.iter().min() {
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
        if self.tree.images > limits.max_images {
            return Err(ErrorKind::TooManyImages {
                images: self.tree.images,
                limit: limits.max_images,
            });
        }
        self.check_declared()?;
        self.check_forms()?;
        self.check_text()?;
        self.check_lists()?;
        self.check_blocks()?;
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
        let mut seen: HashSet<NodeId, Ids> = HashSet::default();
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

/// What walks down from several nodes have looked at already, since one may be in another. A walk
/// from one node meets each node below it once, so nothing is kept for it: that is every check of
/// a snapshot.
struct Seen(Option<HashSet<NodeId, Ids>>);

impl Seen {
    /// For walks from each of `tops`.
    fn from(tops: &[NodeId]) -> Self {
        Self((tops.len() > 1).then(HashSet::default))
    }

    fn contains(&self, id: NodeId) -> bool {
        self.0.as_ref().is_some_and(|seen| seen.contains(&id))
    }

    /// Notes that `id` is looked at now; whether it was not before.
    fn insert(&mut self, id: NodeId) -> bool {
        self.0.as_mut().is_none_or(|seen| seen.insert(id))
    }
}

/// Whether a node of `kind` draws an image.
fn is_image(kind: NodeKind) -> bool {
    matches!(kind.drawn(), Some(Element::Image | Element::Picture))
}

/// The least and the most a count property may be, for those with a range.
fn range(prop: Prop, limits: &Limits) -> Option<(u32, u32)> {
    match prop {
        Prop::HeadingLevel => Some((1, 6)),
        Prop::ImageWidth | Prop::ImageHeight => Some((1, limits.max_image_side)),
        Prop::HoverOpacity | Prop::PressedOpacity | Prop::FocusOpacity | Prop::DisabledOpacity => {
            Some((0, 100))
        }
        Prop::QuietTime => Some((0, crate::vocab::MAX_QUIET_TIME)),
        Prop::TotalRows => Some((0, limits.max_total_rows)),
        Prop::RowHeight => Some((1, limits.max_row_height)),
        _ => None,
    }
}

/// Whether the property of tag `tag` names a node, or says which one a name is of.
fn names_node(tag: u32) -> bool {
    matches!(
        Prop::from_tag(tag),
        Some(Prop::Key | Prop::Toggles | Prop::Anchor)
    )
}

/// The properties a node that draws `element` must have.
fn required(element: Element) -> &'static [Prop] {
    match element {
        Element::Heading => &[Prop::HeadingLevel],
        Element::Link | Element::LinkBox => &[Prop::Href],
        Element::Image => &[Prop::Src, Prop::ImageWidth, Prop::ImageHeight],
        Element::Disclosure => &[Prop::Toggles],
        Element::List => &[Prop::TotalRows, Prop::RowHeight],
        Element::Row => &[Prop::RowIndex],
        _ => &[],
    }
}

/// Whether `element` holds inline runs, and nothing else.
fn holds_runs(element: Option<Element>) -> bool {
    matches!(element, Some(Element::Paragraph | Element::Heading))
}

/// Whether `element` is an inline run that can be nothing else (a `text` is a run where runs
/// go, and a text of its own anywhere else).
fn is_run(element: Option<Element>) -> bool {
    matches!(
        element,
        Some(Element::Strong | Element::Emphasis | Element::Code | Element::Link | Element::Struck)
    )
}

/// Whether the user acts on a node that draws `element`: nothing of the kind may be inside a
/// link, whose whole box leads elsewhere.
fn acted_on(element: Option<Element>, props: &Props) -> bool {
    match element {
        Some(Element::Box) => props.clickable() == Some(true),
        Some(
            Element::Link
            | Element::LinkBox
            | Element::Form
            | Element::Button
            | Element::TextInput
            | Element::TextArea
            | Element::Checkbox
            | Element::Switch
            | Element::RadioGroup
            | Element::Select
            | Element::Disclosure,
        ) => true,
        _ => false,
    }
}

/// Whether a node of `kind` is a text input (single-line or multi-line), whose text is a value.
fn is_text_input(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Known(Element::TextInput | Element::TextArea)
    )
}

/// Whether a node of `kind` is a control: what a form's submit carries when it is named.
pub(crate) fn is_control(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Known(
            Element::TextInput
                | Element::TextArea
                | Element::Checkbox
                | Element::Switch
                | Element::RadioGroup
                | Element::Select
        )
    )
}

/// Whether a node of `kind` holds options.
fn is_list(kind: NodeKind) -> bool {
    matches!(kind, NodeKind::Known(Element::RadioGroup | Element::Select))
}

/// Whether a node of `kind` may not hold a button or a control: a button or disclosure, or a
/// checkbox or switch, whose children are its label.
fn is_label(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Known(
            Element::Button | Element::Checkbox | Element::Switch | Element::Disclosure
        )
    )
}

impl Batch<'_> {
    /// The checks on forms and option lists, for every part of the tree the batch placed or
    /// renamed: each option is in a select or radio group and each child of one is an
    /// option, within [`Limits::max_options`]; no form is inside a form and no button or
    /// control is inside a button, checkbox or switch; and each form's named controls have
    /// different names, within [`Limits::max_form_controls`]. When the placed subtrees are
    /// most of the tree (a snapshot), the whole tree is checked once. Iterative.
    fn check_forms(&self) -> Result<(), ErrorKind> {
        let tree = &*self.tree;
        let limits = self.limits;
        if self.placed.is_empty() && self.named.is_empty() {
            return Ok(());
        }
        let mut forms: BTreeSet<NodeId> = BTreeSet::new();
        let mut lists: BTreeSet<NodeId> = BTreeSet::new();
        let mut tops: Vec<NodeId> = Vec::new();
        let whole = self.placed.len().saturating_mul(limits.max_depth) >= tree.nodes.len();
        if whole {
            tops.extend(tree.root);
        } else {
            tops.extend(self.placed.iter().copied());
            tops.extend(self.named.iter().copied());
        }
        let mut seen = Seen::from(&tops);
        for &top in &tops {
            if !tree.nodes.contains_key(&top) || seen.contains(top) {
                continue;
            }
            // Up: the form, list or label this part is in.
            let mut cur = tree.nodes.get(&top).and_then(|n| n.parent);
            let mut first = true;
            while let Some(id) = cur {
                let Some(n) = tree.nodes.get(&id) else { break };
                if n.kind == NodeKind::Known(Element::Form) {
                    forms.insert(id);
                }
                if first && is_list(n.kind) {
                    lists.insert(id);
                }
                first = false;
                cur = n.parent;
            }
            // Down: everything in it.
            let mut stack = vec![top];
            while let Some(id) = stack.pop() {
                if !seen.insert(id) {
                    continue;
                }
                let Some(n) = tree.nodes.get(&id) else {
                    continue;
                };
                if n.kind == NodeKind::Known(Element::Form) {
                    forms.insert(id);
                }
                if is_list(n.kind) {
                    lists.insert(id);
                }
                if n.kind == NodeKind::Known(Element::Option) {
                    let in_list = n
                        .parent
                        .and_then(|p| tree.nodes.get(&p))
                        .is_some_and(|p| is_list(p.kind));
                    if !in_list {
                        return Err(ErrorKind::Misplaced(id));
                    }
                }
                stack.extend(n.children().iter().copied());
            }
        }
        for &list in &lists {
            let Some(n) = tree.nodes.get(&list) else {
                continue;
            };
            for &c in n.children() {
                if tree.nodes.get(&c).map(|c| c.kind) != Some(NodeKind::Known(Element::Option)) {
                    return Err(ErrorKind::Misplaced(c));
                }
            }
            if n.children().len() > limits.max_options {
                return Err(ErrorKind::TooManyOptions {
                    node: list,
                    limit: limits.max_options,
                });
            }
        }
        // Labels (buttons, checkboxes, switches) hold no button or control: checked from the
        // other side, for every button and control the batch placed.
        let mut seen = Seen::from(&tops);
        for &top in &tops {
            let mut stack = vec![top];
            while let Some(id) = stack.pop() {
                if !seen.insert(id) {
                    continue;
                }
                let Some(n) = tree.nodes.get(&id) else {
                    continue;
                };
                if is_control(n.kind)
                    || matches!(
                        n.kind,
                        NodeKind::Known(Element::Button | Element::Disclosure)
                    )
                {
                    let mut up = n.parent;
                    while let Some(p) = up {
                        let Some(pn) = tree.nodes.get(&p) else { break };
                        if is_label(pn.kind) {
                            return Err(ErrorKind::Misplaced(id));
                        }
                        up = pn.parent;
                    }
                }
                stack.extend(n.children().iter().copied());
            }
        }
        for &form in &forms {
            check_form(tree, form, limits)?;
        }
        Ok(())
    }
}

impl Batch<'_> {
    /// The checks on text, links and images, for every part of the tree the batch placed and
    /// every node that lost a property: inline runs are in a paragraph or heading, which
    /// holds only runs, within [`Limits::max_runs`]; a node has the properties its element
    /// must have ([`required`]); nothing the user acts on is inside a link; no link is inside a
    /// button, checkbox or switch; and no dialog, popover or menu is inside any of them. An element this reader does not know is taken for
    /// what it draws instead. When the placed subtrees are most of the tree (a snapshot), the
    /// whole tree is checked once. Iterative.
    fn check_text(&self) -> Result<(), ErrorKind> {
        let nodes = &self.tree.nodes;
        let limits = self.limits;
        let mut tops: Vec<NodeId> = Vec::new();
        if self.placed.len().saturating_mul(limits.max_depth) >= nodes.len()
            && !self.placed.is_empty()
        {
            tops.extend(self.tree.root);
        } else {
            tops.extend(self.placed.iter().chain(&self.changed).copied());
        }
        let mut seen = Seen::from(&tops);
        for &top in &tops {
            if seen.contains(top) {
                continue;
            }
            let Some(node) = nodes.get(&top) else {
                continue;
            };
            // Up: what this part is in.
            let mut parent = None;
            let (mut in_link, mut in_label) = (false, false);
            let mut cur = node.parent;
            while let Some(id) = cur {
                let Some(n) = nodes.get(&id) else { break };
                if parent.is_none() {
                    parent = Some(id);
                    if holds_runs(n.kind.drawn()) && n.children().len() > limits.max_runs {
                        return Err(ErrorKind::TooManyRuns {
                            node: id,
                            limit: limits.max_runs,
                        });
                    }
                }
                in_link |= n.kind.drawn() == Some(Element::LinkBox);
                in_label |= is_label(n.kind);
                cur = n.parent;
            }
            let in_runs = parent
                .and_then(|p| nodes.get(&p))
                .is_some_and(|p| holds_runs(p.kind.drawn()));
            // Down: everything in it.
            let mut stack = vec![(top, in_runs, in_link, in_label)];
            while let Some((id, in_runs, in_link, in_label)) = stack.pop() {
                let Some(n) = nodes.get(&id) else { continue };
                if !seen.insert(id) {
                    continue;
                }
                let element = n.kind.drawn();
                let link = matches!(element, Some(Element::Link | Element::LinkBox));
                if is_run(element) != in_runs && !(in_runs && element == Some(Element::Text))
                    || in_link && acted_on(element, &n.props)
                    || in_label && link
                    || (in_link || in_label) && OverlayKind::of(n.kind).is_some()
                {
                    return Err(ErrorKind::Misplaced(id));
                }
                for &prop in element.map_or(&[][..], required) {
                    if n.props.get(prop).is_none() {
                        return Err(ErrorKind::MissingProperty { node: id, prop });
                    }
                }
                let holds = holds_runs(element);
                if holds && n.children().len() > limits.max_runs {
                    return Err(ErrorKind::TooManyRuns {
                        node: id,
                        limit: limits.max_runs,
                    });
                }
                let in_link = in_link || element == Some(Element::LinkBox);
                let in_label = in_label || is_label(n.kind);
                stack.extend(
                    n.children()
                        .iter()
                        .rev()
                        .map(|c| (*c, holds, in_link, in_label)),
                );
            }
        }
        Ok(())
    }
}

impl Batch<'_> {
    /// The checks on what the page declares for the browser to carry out
    /// ([`crate::behaviour`]), over the whole tree.
    fn check_declared(&self) -> Result<(), ErrorKind> {
        let Declared {
            state_styles,
            disclosures,
            shortcuts,
            // Each has a disclosure of its own, or the batch is refused.
            overlays: _,
        } = self.tree.declared;
        if state_styles > self.limits.max_state_styles {
            return Err(ErrorKind::TooManyStateStyles {
                styles: state_styles,
                limit: self.limits.max_state_styles,
            });
        }
        if disclosures > self.limits.max_disclosures {
            return Err(ErrorKind::TooManyDisclosures {
                disclosures,
                limit: self.limits.max_disclosures,
            });
        }
        if shortcuts > self.limits.max_shortcuts {
            return Err(ErrorKind::TooManyShortcuts {
                shortcuts,
                limit: self.limits.max_shortcuts,
            });
        }
        Ok(())
    }

    /// Settles which node each disclosure toggles and what each overlay is, once everything else
    /// about the tree is checked: the last step of a batch, so a refusal leaves what the batches
    /// before settled. A batch that places, removes and keys nothing cannot change it.
    fn settle_named(&mut self) -> Result<(), ErrorKind> {
        let settled = self.placed.is_empty() && self.removed.is_empty() && !self.keyed;
        if settled && !self.checked {
            return Ok(());
        }
        let declared = self.tree.declared;
        let named = if settled {
            None
        } else if declared.disclosures == 0 && declared.overlays == 0 {
            Some(Named::default())
        } else {
            Some(crate::behaviour::resolve(self.tree)?)
        };
        let overlays = &named.as_ref().unwrap_or(&self.tree.named).overlays;
        let open = overlays
            .values()
            .filter(|o| self.tree.get(o.opener).and_then(|d| d.props.checked()) == Some(true))
            .count();
        if open > self.limits.max_open_overlays {
            return Err(ErrorKind::TooManyOpen {
                open,
                limit: self.limits.max_open_overlays,
            });
        }
        if let Some(named) = named {
            self.tree.named = named;
        }
        Ok(())
    }
}

/// The named controls of `form` have different names, within the limit, and no form is
/// inside it.
fn check_form(tree: &Tree, form: NodeId, limits: &Limits) -> Result<(), ErrorKind> {
    let mut names = Names::default();
    let mut stack: Vec<NodeId> = tree
        .nodes
        .get(&form)
        .map(|n| n.children().iter().rev().copied().collect())
        .unwrap_or_default();
    while let Some(id) = stack.pop() {
        let Some(n) = tree.nodes.get(&id) else {
            continue;
        };
        if n.kind == NodeKind::Known(Element::Form) {
            return Err(ErrorKind::Misplaced(id));
        }
        if is_control(n.kind)
            && let Some(name) = n.props.name()
        {
            if !names.add(name, id) {
                return Err(ErrorKind::DuplicateName { node: id, form });
            }
            if names.len() > limits.max_form_controls {
                return Err(ErrorKind::TooManyControls {
                    form,
                    limit: limits.max_form_controls,
                });
            }
        }
        stack.extend(n.children().iter().rev().copied());
    }
    Ok(())
}

/// Whether a property of tag `tag` says something about a list's rows.
fn of_lists(tag: u32) -> bool {
    [Prop::TotalRows, Prop::RowHeight, Prop::RowIndex]
        .iter()
        .any(|p| p.tag() == tag)
}

impl Batch<'_> {
    /// The checks on long lists, for every part of the tree the batch placed and every list
    /// whose rows or numbers it changed: a row or a `list_rest` is in a list, a list is inside
    /// at most [`Limits::max_list_depth`] lists (itself counted), and what each list holds is
    /// right ([`check_list`]). An element this reader does not know is taken for what it draws
    /// instead. When the placed subtrees are most of the tree (a snapshot), the whole tree is
    /// checked once. Iterative.
    fn check_lists(&self) -> Result<(), ErrorKind> {
        let nodes = &self.tree.nodes;
        let limits = self.limits;
        let draws = |id: NodeId| nodes.get(&id).and_then(|n| n.kind.drawn());
        let mut lists: BTreeSet<NodeId> = BTreeSet::new();
        let mut tops: Vec<NodeId> = Vec::new();
        if self.placed.len().saturating_mul(limits.max_depth) >= nodes.len()
            && !self.placed.is_empty()
        {
            tops.extend(self.tree.root);
        } else {
            tops.extend(&self.placed);
            for &id in &self.listed {
                // What lost a row, or whose numbers changed, is where it was.
                match draws(id) {
                    Some(Element::List) => lists.insert(id),
                    Some(Element::Row) => {
                        lists.extend(nodes.get(&id).and_then(|n| n.parent));
                        true
                    }
                    _ => true,
                };
            }
        }
        let mut seen = Seen::from(&tops);
        for &top in &tops {
            if seen.contains(top) || !nodes.contains_key(&top) {
                continue;
            }
            // Up: how many lists this part is in, and whether it is right in one.
            let mut depth = 0;
            let parent = nodes.get(&top).and_then(|n| n.parent);
            let mut cur = parent;
            while let Some(id) = cur {
                depth += usize::from(draws(id) == Some(Element::List));
                cur = nodes.get(&id).and_then(|n| n.parent);
            }
            let list = parent.filter(|p| draws(*p) == Some(Element::List));
            lists.extend(list);
            // Down: everything in it.
            let mut stack = vec![(top, list.is_some(), depth)];
            while let Some((id, in_list, depth)) = stack.pop() {
                let Some(n) = nodes.get(&id) else { continue };
                if !seen.insert(id) {
                    continue;
                }
                let element = n.kind.drawn();
                if matches!(element, Some(Element::Row | Element::ListRest)) && !in_list {
                    return Err(ErrorKind::Misplaced(id));
                }
                let list = element == Some(Element::List);
                let depth = depth + usize::from(list);
                if list {
                    if depth > limits.max_list_depth {
                        return Err(ErrorKind::ListTooDeep {
                            node: id,
                            limit: limits.max_list_depth,
                        });
                    }
                    lists.insert(id);
                }
                stack.extend(n.children().iter().rev().map(|c| (*c, list, depth)));
            }
        }
        for list in lists {
            check_list(self.tree, list, limits)?;
        }
        Ok(())
    }
}

/// What list `id` holds: rows, each once and in the order of their indices, all below its
/// total, within [`Limits::max_list_rows`], then at most one `list_rest`, which a list that does
/// not hold all its rows must have; and its height, within [`Limits::max_list_height`]. Nothing
/// here is counted up to a declared number.
fn check_list(tree: &Tree, id: NodeId, limits: &Limits) -> Result<(), ErrorKind> {
    let Some(list) = tree.nodes.get(&id) else {
        return Ok(());
    };
    let total = list.props.total_rows().unwrap_or(0);
    let height = u64::from(total) * u64::from(list.props.row_height().unwrap_or(0));
    if height > u64::from(limits.max_list_height) {
        return Err(ErrorKind::ListTooHigh {
            node: id,
            height,
            limit: limits.max_list_height,
        });
    }
    let mut next = 0;
    let mut held = 0;
    let mut rest = false;
    for &child in list.children() {
        let Some(n) = tree.nodes.get(&child) else {
            continue;
        };
        match n.kind.drawn() {
            Some(Element::Row) if !rest => {
                held += 1;
                if held > limits.max_list_rows {
                    return Err(ErrorKind::TooManyRows {
                        node: id,
                        limit: limits.max_list_rows,
                    });
                }
                let index = n.props.row_index().unwrap_or(0);
                if index >= total {
                    return Err(ErrorKind::RowOutside {
                        node: child,
                        index,
                        total,
                    });
                }
                if index < next {
                    return Err(ErrorKind::RowOrder { node: child, index });
                }
                next = index + 1;
            }
            Some(Element::ListRest) if !rest => rest = true,
            _ => return Err(ErrorKind::Misplaced(child)),
        }
    }
    if held < total as usize && !rest {
        return Err(ErrorKind::MissingRest(id));
    }
    Ok(())
}

/// Whether an article may hold a node that draws `element`: what is read, and links in its text.
/// A box is its children (and what an element this reader does not know may be drawn as).
fn is_read(element: Option<Element>, props: &Props) -> bool {
    match element {
        None => true,
        Some(Element::Box) => props.clickable() != Some(true),
        Some(
            Element::Text
            | Element::Paragraph
            | Element::Heading
            | Element::Strong
            | Element::Emphasis
            | Element::Code
            | Element::Link
            | Element::Struck
            | Element::Image
            | Element::ItemList
            | Element::Item
            | Element::Quote
            | Element::CodeBlock
            | Element::Table
            | Element::TableRow
            | Element::TableCell
            | Element::Rule
            | Element::Figure
            | Element::Picture,
        ) => true,
        _ => false,
    }
}

/// Whether `element` counts as one of the blocks inside one another
/// ([`Limits::max_block_depth`]).
fn nests(element: Option<Element>) -> bool {
    matches!(
        element,
        Some(Element::ItemList | Element::Quote | Element::Table | Element::Figure)
    )
}

/// The one element whose child a node that draws `element` must be, for those that have one.
fn goes_in(element: Option<Element>) -> Option<Element> {
    match element {
        Some(Element::Item) => Some(Element::ItemList),
        Some(Element::TableRow) => Some(Element::Table),
        Some(Element::TableCell) => Some(Element::TableRow),
        _ => None,
    }
}

/// The one element a node that draws `element` holds, for those that hold one.
fn holds_only(element: Option<Element>) -> Option<Element> {
    match element {
        Some(Element::ItemList) => Some(Element::Item),
        Some(Element::Table) => Some(Element::TableRow),
        Some(Element::TableRow) => Some(Element::TableCell),
        _ => None,
    }
}

impl Batch<'_> {
    /// The checks on the blocks of a text, for every part of the tree the batch placed and every
    /// node it changed that they depend on: an item is in an item list, a table's row in a table
    /// and its cell in a row, and those hold nothing else; a rule holds nothing; an article holds
    /// only what is read ([`is_read`]), and no article; quotes, item lists, tables and figures are
    /// inside one another within [`Limits::max_block_depth`]; and what each table holds is right
    /// ([`check_table`]). An element this reader does not know is taken for what it draws instead.
    /// When the placed subtrees are most of the tree (a snapshot), the whole tree is checked once.
    /// Iterative.
    fn check_blocks(&self) -> Result<(), ErrorKind> {
        let nodes = &self.tree.nodes;
        let limits = self.limits;
        let draws = |id: NodeId| nodes.get(&id).and_then(|n| n.kind.drawn());
        let mut tables: BTreeSet<NodeId> = BTreeSet::new();
        let mut tops: Vec<NodeId> = Vec::new();
        if self.placed.len().saturating_mul(limits.max_depth) >= nodes.len()
            && !self.placed.is_empty()
        {
            tops.extend(self.tree.root);
        } else {
            tops.extend(self.placed.iter().chain(&self.changed).copied());
        }
        // A table one of whose rows says something else of itself, or that got a row.
        for id in self.headed.iter().chain(&self.placed) {
            if let Some(parent) = nodes.get(id).and_then(|n| n.parent)
                && let Some(Element::Table | Element::TableRow) = draws(parent)
            {
                tables.insert(parent);
            }
        }
        let mut seen = Seen::from(&tops);
        for &top in &tops {
            if seen.contains(top) || !nodes.contains_key(&top) {
                continue;
            }
            // Up: what this part is in.
            let parent = nodes.get(&top).and_then(|n| n.parent);
            let (mut depth, mut in_article) = (0, false);
            let mut cur = parent;
            while let Some(id) = cur {
                let element = draws(id);
                depth += usize::from(nests(element));
                in_article |= element == Some(Element::Article);
                cur = nodes.get(&id).and_then(|n| n.parent);
            }
            // Down: everything in it.
            let mut stack = vec![(top, parent.map(draws), depth, in_article)];
            while let Some((id, parent, depth, in_article)) = stack.pop() {
                let Some(n) = nodes.get(&id) else { continue };
                if !seen.insert(id) {
                    continue;
                }
                let element = n.kind.drawn();
                let within = parent.flatten();
                if goes_in(element).is_some_and(|e| within != Some(e))
                    || holds_only(within).is_some_and(|e| element != Some(e))
                    || within == Some(Element::Rule)
                    || in_article && !is_read(element, &n.props)
                {
                    return Err(ErrorKind::Misplaced(id));
                }
                let depth = depth + usize::from(nests(element));
                if depth > limits.max_block_depth {
                    return Err(ErrorKind::BlocksTooDeep {
                        node: id,
                        limit: limits.max_block_depth,
                    });
                }
                if let Some(Element::Table | Element::TableRow) = element {
                    tables.insert(id);
                }
                let in_article = in_article || element == Some(Element::Article);
                stack.extend(
                    n.children()
                        .iter()
                        .rev()
                        .map(|c| (*c, Some(element), depth, in_article)),
                );
            }
        }
        for table in tables {
            check_table(self.tree, table, limits)?;
        }
        Ok(())
    }
}

/// What table or row `id` holds: a table at most [`Limits::max_table_rows`] rows, of which only the
/// first may be its header; a row at most [`Limits::max_table_columns`] cells.
fn check_table(tree: &Tree, id: NodeId, limits: &Limits) -> Result<(), ErrorKind> {
    let Some(node) = tree.nodes.get(&id) else {
        return Ok(());
    };
    let held = node.children().len();
    if node.kind.drawn() == Some(Element::TableRow) {
        if held > limits.max_table_columns {
            return Err(ErrorKind::TooManyColumns {
                node: id,
                limit: limits.max_table_columns,
            });
        }
        return Ok(());
    }
    if held > limits.max_table_rows {
        return Err(ErrorKind::TooManyTableRows {
            node: id,
            limit: limits.max_table_rows,
        });
    }
    let header = |row: &&NodeId| {
        tree.nodes
            .get(row)
            .is_some_and(|n| n.props.header_row() == Some(true))
    };
    match node.children().iter().skip(1).find(header) {
        Some(row) => Err(ErrorKind::Misplaced(*row)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Range;

    use super::*;

    /// However many operations change the children of one node, so many of the others are gone over
    /// one by one, no more and no fewer: from then on they are kept in blocks. That is so of a batch
    /// that only takes children out, of one that only puts some in, and of one that does both.
    #[test]
    fn what_a_batch_goes_over_does_not_grow_with_its_operations() {
        const CHILDREN: u32 = 2_000;
        const NEW: u32 = 10_000;
        let id = |n: u32| NodeId::new(n).unwrap();
        let insert = |index: u32, child: u32| Op::Insert {
            parent: id(1),
            index,
            child: id(child),
        };
        let make =
            |index: u32, child: u32| [Op::create(id(child), Element::Box), insert(index, child)];
        let there = 2..2 + CHILDREN;
        let new = NEW..NEW + CHILDREN;
        let mut page = vec![Op::create(id(1), Element::Box), Op::Root { id: id(1) }];
        page.extend(there.clone().flat_map(|n| make(n - 2, n)));

        let out = |children: Range<u32>| children.map(|n| Op::Remove { id: id(n) });
        let taken: Vec<Op> = out(there.clone()).collect();
        let put: Vec<Op> = new.clone().flat_map(|n| make(0, n)).collect();
        // The last child goes first, until each has; then as many are made in the middle, and all
        // that were made go.
        let mut both: Vec<Op> = there.clone().rev().map(|n| insert(0, n)).collect();
        both.extend(new.clone().flat_map(|n| make(CHILDREN / 2, n)));
        both.extend(out(new.clone()));

        for (what, ops, left) in [
            ("taken out", taken, vec![]),
            ("put in", put, new.rev().chain(there.clone()).collect()),
            ("both", both, there.collect::<Vec<u32>>()),
        ] {
            let limits = Limits::DEFAULT;
            let mut tree = Tree::new();
            tree.apply_snapshot_ops(&page, &limits).unwrap();
            let mut batch = Batch::new(&mut tree, false, &limits);
            for op in &ops {
                batch.op(op).unwrap();
            }
            let most = PASSED + 2 * CHILDREN as usize;
            assert!((PASSED..most).contains(&batch.passed), "{what}");
            batch.settle_orders();
            let children = tree.nodes[&id(1)].children().iter().map(|c| c.get());
            assert!(children.eq(left), "{what}");
        }
    }
}
