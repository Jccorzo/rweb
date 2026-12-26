//! The producer side: a whole tree described each render, without ids, turned into the batch
//! that changes the last render into it.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::fmt;

use crate::control::{ControlKind, ControlValue};
use crate::error::{Error, ErrorKind};
use crate::limits::Limits;
use crate::op::{NodeId, Op, PropEntry, encode};
use crate::rows::RowTemplates;
use crate::template::{self, Attach};
use crate::tree::{NodeContent, NodeKind, Tree, push_node_ops};
use crate::value::{Content, Props};
use crate::vocab::{Element, Prop, Value};

/// A node as a producer describes it: what it is, its properties, and its children or text.
/// No ids: the [`Producer`] assigns them. The `key` property is the author's id for the node.
///
/// Dropping one does not recurse, however deep it is. Cloning, comparing and printing do: a
/// producer keeps its descriptions within [`Limits::max_depth`] (see [`crate::style::Budget`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Desc {
    /// What it is.
    pub kind: NodeKind,
    /// Its properties.
    pub props: Props,
    /// Its children or text; must be what `kind` holds ([`NodeKind::content`]).
    pub content: DescContent,
}

/// A described node's children or text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DescContent {
    /// Ordered children.
    Children(Vec<Desc>),
    /// Text.
    Text(String),
}

impl Desc {
    /// A box with `props` and `children`.
    pub fn boxed(props: Props, children: Vec<Desc>) -> Self {
        Self {
            kind: NodeKind::Known(Element::Box),
            props,
            content: DescContent::Children(children),
        }
    }

    /// A text node.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            kind: NodeKind::Known(Element::Text),
            props: Props::new(),
            content: DescContent::Text(text.into()),
        }
    }

    /// The author's id for the node (its `key` property).
    pub fn key(&self) -> Option<&str> {
        self.props.key()
    }

    /// Its children (none for a text node).
    pub fn children(&self) -> &[Desc] {
        match &self.content {
            DescContent::Children(c) => c,
            DescContent::Text(_) => &[],
        }
    }

    /// The description of `tree` (built without recursion), or `None` for an empty tree.
    pub fn of_tree(tree: &Tree) -> Option<Self> {
        let order: Vec<_> = tree.walk().collect();
        let mut built: HashMap<NodeId, Desc> = HashMap::new();
        for (id, node, _) in order.into_iter().rev() {
            let content = match node.content() {
                NodeContent::Text(t) => DescContent::Text(t.clone()),
                NodeContent::Children(children) => {
                    DescContent::Children(children.iter().filter_map(|c| built.remove(c)).collect())
                }
            };
            built.insert(
                id,
                Desc {
                    kind: node.kind(),
                    props: node.props().clone(),
                    content,
                },
            );
        }
        tree.root().and_then(|r| built.remove(&r))
    }
}

impl Drop for Desc {
    fn drop(&mut self) {
        let DescContent::Children(children) = &mut self.content else {
            return;
        };
        if children.is_empty() {
            return;
        }
        // Take every descendant out into one list, so each is dropped with no children left.
        let mut stack = std::mem::take(children);
        while let Some(mut d) = stack.pop() {
            if let DescContent::Children(c) = &mut d.content {
                stack.append(c);
            }
        }
    }
}

/// Whether a batch builds a tree from empty or changes the last one. Said by whatever carries
/// the batch, never by the batch's bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BatchKind {
    /// Applied to an empty tree ([`Tree::apply_snapshot`]).
    Snapshot,
    /// Applied to the last tree ([`Tree::apply_patch`]).
    Patch,
}

/// What a render produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Produced {
    /// A snapshot (the first render) or a patch.
    pub kind: BatchKind,
    /// The operations.
    pub ops: Vec<Op>,
}

impl Produced {
    /// Whether it changes nothing (a patch for an unchanged tree).
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Its bytes.
    pub fn encode(&self) -> Vec<u8> {
        encode(&self.ops)
    }
}

/// Why a render produced nothing. The producer is as it was before the render.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProduceError {
    /// A described node's content is not what its element holds (children for a text
    /// element, text for a box).
    ContentMismatch,
    /// The batch would break a bound or a rule a reader enforces.
    Refused(Error),
    /// Every id was used.
    IdsExhausted,
}

impl fmt::Display for ProduceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ContentMismatch => f.write_str("a node's content does not match its element"),
            Self::Refused(e) => write!(f, "a reader would refuse the batch: {}", e.kind),
            Self::IdsExhausted => f.write_str("every node id was used"),
        }
    }
}

impl std::error::Error for ProduceError {}

/// A producer's state: the last tree it sent and the next id. See `docs/VIEW.md` for how
/// nodes are matched between renders.
///
/// To a reader that knows templates it sends the rows of lists as uses of them
/// ([`Producer::for_level`]); a page says nothing about it and nothing else changes.
#[derive(Clone, Debug)]
pub struct Producer {
    tree: Tree,
    next_id: u64,
    limits: Limits,
    /// The next batch is a whole snapshot whatever the tree holds ([`Producer::resync`]).
    resync: bool,
    /// Writes of what the reader reported ([`Producer::saw`]), already in the tree, that the
    /// next batch starts with.
    pending: Vec<Op>,
    /// The templates the reader has, and what sends the rows of lists as uses of them
    /// ([`Producer::shorten_rows`]).
    rows: Option<(RowTemplates, Shorten)>,
}

/// [`RowTemplates::shorten`]. A producer that shortens no rows does not name it, so a guest whose
/// pages have no list does not hold it.
type Shorten = fn(&mut RowTemplates, Vec<Op>, &Limits) -> Vec<Op>;

impl Producer {
    /// A producer that has sent nothing, whose batches keep within `limits`. They are of plain
    /// operations, which a reader of any vocabulary level takes.
    pub fn new(limits: Limits) -> Self {
        Self {
            tree: Tree::new(),
            next_id: 1,
            limits,
            resync: false,
            pending: Vec::new(),
            rows: None,
        }
    }

    /// [`Producer::new`] for a reader that knows the vocabulary up to `level`, 0 for one that did
    /// not say. From [`template::LEVEL`] on, the rows its batches create under a list go as uses
    /// of templates wherever that takes fewer bytes; to a reader below it nothing of templates is
    /// ever sent.
    ///
    /// **Which rows share a template.** Two rows do only if they are alike: the same elements in
    /// the same places, and the same properties set on each, whatever the values and the texts
    /// are. A row that is like no other goes plainly.
    ///
    /// **When.** A template is declared in the batch that first uses it, and only if it takes fewer
    /// bytes there, together with its uses, than the rows it stands for: a batch is never larger
    /// than [`Producer::new`]'s. The reader keeps the template for the batches after, until a
    /// snapshot, which starts with none.
    ///
    /// **What it changes.** Nothing but the bytes. Written out, a batch is the one
    /// [`Producer::new`] makes, operation for operation, so every node has the id it has there and
    /// later batches change, move and remove it by that id. The same renders give the same bytes.
    pub fn for_level(limits: Limits, level: u32) -> Self {
        let mut producer = Self::new(limits);
        producer.shorten_rows(level);
        producer
    }

    /// Tells the producer that its reader knows the vocabulary up to `level`: from
    /// [`template::LEVEL`] on, it sends rows from its next batch on as one made for that reader does
    /// ([`Producer::for_level`]). It makes no difference before the first batch that creates a row,
    /// so a program that has lists only at times can wait until it has one.
    ///
    /// A lower level changes nothing. Told to a producer that shortens rows, it does not stop it: a
    /// reader of that level needs a producer of its own.
    pub fn shorten_rows(&mut self, level: u32) {
        if level >= template::LEVEL && self.rows.is_none() {
            self.rows = Some((RowTemplates::default(), RowTemplates::shorten));
        }
    }

    /// Takes what the reader reported for control `node`: the user's state `value` after
    /// `edits` edits (a value, change or submit event). The tree takes it, with the count, so
    /// the next render is matched against what the user sees: a render that keeps the user's
    /// value writes nothing, and one that changes it writes the change based on `edits`. Every
    /// later write to the node carries that count (`docs/VIEW.md`, section 14). A report no
    /// newer than the last one taken, or for a node that is not a control of that kind, is
    /// ignored (`Ok(false)`). The next batch carries the state back to the reader, which
    /// keeps the user's if they changed it since.
    pub fn saw(
        &mut self,
        node: NodeId,
        edits: u32,
        value: &ControlValue,
    ) -> Result<bool, ProduceError> {
        let Some(n) = self.tree.get(node) else {
            return Ok(false);
        };
        let Some(kind) = ControlKind::of(n.kind()) else {
            return Ok(false);
        };
        if edits <= n.props().edits().unwrap_or(0) {
            return Ok(false);
        }
        let count = PropEntry::Value(Prop::Edits, Value::Count(edits));
        let ops = match (kind, value) {
            (k, ControlValue::Text(t)) if k.is_text() => vec![
                Op::Text {
                    id: node,
                    text: t.clone(),
                },
                Op::Set {
                    id: node,
                    props: vec![count],
                },
            ],
            (k, ControlValue::Checked(c)) if k.is_on_off() => vec![Op::Set {
                id: node,
                props: vec![PropEntry::Value(Prop::Checked, Value::Bool(*c)), count],
            }],
            (k, ControlValue::Chosen(Some(v))) if k.is_list() => vec![Op::Set {
                id: node,
                props: vec![
                    PropEntry::Value(Prop::Value, Value::String(v.clone())),
                    count,
                ],
            }],
            (k, ControlValue::Chosen(None)) if k.is_list() => vec![
                Op::Clear {
                    id: node,
                    tags: vec![Prop::Value.tag()],
                },
                Op::Set {
                    id: node,
                    props: vec![count],
                },
            ],
            _ => return Ok(false),
        };
        self.tree
            .apply_own(BatchKind::Patch, &ops, &self.limits)
            .map_err(ProduceError::Refused)?;
        self.pending.extend(ops);
        Ok(true)
    }

    /// The tree as its last batch left it: what a reader that applied every batch holds, but for
    /// the templates it was sent.
    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    /// Makes the next render a snapshot of the whole tree: what a producer does when its
    /// reader refused a batch and no longer follows it. The render is matched against the last
    /// tree as usual, so a node that stays keeps its id (a reader still showing an older frame
    /// can name it), and the snapshot is the resulting tree's ([`Tree::snapshot_ops`]), with the
    /// templates it needs declared again.
    pub fn resync(&mut self) {
        self.resync = true;
    }

    /// The batch that turns the last tree into `desc`: a snapshot the first time (and after
    /// a failed first render), a patch after. An unchanged tree gives an empty patch. On error
    /// nothing changes.
    pub fn render(&mut self, desc: &Desc) -> Result<Produced, ProduceError> {
        check(desc, &self.limits)?;
        let mut next = self.next_id;
        let kind = if self.tree.root().is_none() {
            BatchKind::Snapshot
        } else {
            BatchKind::Patch
        };
        let mut ops = diff(&self.tree, desc, &mut next)?;
        self.tree
            .apply_own(kind, &ops, &self.limits)
            .map_err(ProduceError::Refused)?;
        self.next_id = next;
        let mut pending = std::mem::take(&mut self.pending);
        if std::mem::take(&mut self.resync) {
            return Ok(self.send(BatchKind::Snapshot, self.tree.snapshot_ops()));
        }
        if kind == BatchKind::Patch && !pending.is_empty() {
            pending.append(&mut ops);
            ops = pending;
        }
        Ok(self.send(kind, ops))
    }

    /// The batch `ops`, which the tree has taken, as its reader gets it.
    fn send(&mut self, kind: BatchKind, mut ops: Vec<Op>) -> Produced {
        if let Some((rows, shorten)) = &mut self.rows {
            if kind == BatchKind::Snapshot {
                rows.forget();
            }
            ops = shorten(rows, ops, &self.limits);
        }
        Produced { kind, ops }
    }
}

/// Checks the shape of `desc` and bounds the work on it: content that matches each element,
/// and no more nodes than a tree may hold.
fn check(desc: &Desc, limits: &Limits) -> Result<(), ProduceError> {
    let mut stack = vec![desc];
    let mut nodes = 0usize;
    while let Some(d) = stack.pop() {
        nodes += 1;
        if nodes > limits.max_nodes {
            return Err(ProduceError::Refused(Error {
                offset: 0,
                kind: ErrorKind::TooManyNodes {
                    nodes,
                    limit: limits.max_nodes,
                },
            }));
        }
        match (&d.content, d.kind.content()) {
            (DescContent::Children(c), Content::Children) => stack.extend(c.iter()),
            (DescContent::Text(_), Content::Text) => {}
            _ => return Err(ProduceError::ContentMismatch),
        }
    }
    Ok(())
}

fn alloc(next: &mut u64) -> Result<NodeId, ProduceError> {
    let id = u32::try_from(*next)
        .ok()
        .and_then(NodeId::new)
        .ok_or(ProduceError::IdsExhausted)?;
    *next += 1;
    Ok(id)
}

/// Appends the operations that create `desc` with fresh ids (in document order) and attach it.
fn create(
    ops: &mut Vec<Op>,
    desc: &Desc,
    attach: Attach,
    next: &mut u64,
) -> Result<NodeId, ProduceError> {
    let mut first = None;
    let mut stack = vec![(desc, attach)];
    while let Some((d, at)) = stack.pop() {
        let id = alloc(next)?;
        first.get_or_insert(id);
        let text = match &d.content {
            DescContent::Text(t) => Some(t.as_str()),
            DescContent::Children(_) => None,
        };
        let mut props = Cow::Borrowed(&d.props);
        if props.edits().is_some() {
            props.to_mut().remove(Prop::Edits);
        }
        push_node_ops(ops, id, d.kind, &props, text);
        ops.push(at.op(id));
        for (i, c) in d.children().iter().enumerate().rev() {
            let index = index_u32(i);
            stack.push((c, Attach::Under { parent: id, index }));
        }
    }
    first.ok_or(ProduceError::ContentMismatch)
}

fn index_u32(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

/// What a node is matched by among its siblings, besides its element.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Mark<'a> {
    /// The author's id.
    Key(&'a str),
    /// A row without one: which row it is, so the rows a list goes on holding stay the same
    /// nodes when it takes in others.
    Row(u32),
}

impl<'a> Mark<'a> {
    fn of(kind: NodeKind, props: &'a Props) -> Option<Self> {
        match props.key() {
            Some(key) => Some(Self::Key(key)),
            None if kind == NodeKind::Known(Element::Row) => props.row_index().map(Self::Row),
            None => None,
        }
    }
}

/// Whether node `kind`/`props` of the last tree is the same node as `desc`: the same element
/// and the same mark (or both without one).
fn same(kind: NodeKind, props: &Props, desc: &Desc) -> bool {
    kind == desc.kind && Mark::of(kind, props) == Mark::of(desc.kind, &desc.props)
}

/// The operations that turn `tree` into `desc`.
fn diff(tree: &Tree, desc: &Desc, next: &mut u64) -> Result<Vec<Op>, ProduceError> {
    let mut ops = Vec::new();
    let mut work: Vec<(NodeId, &Desc)> = Vec::new();
    match tree.root().and_then(|r| tree.get(r).map(|n| (r, n))) {
        None => {
            create(&mut ops, desc, Attach::Root, next)?;
        }
        Some((r, node)) if same(node.kind(), node.props(), desc) => work.push((r, desc)),
        Some((r, _)) => {
            ops.push(Op::Remove { id: r });
            create(&mut ops, desc, Attach::Root, next)?;
        }
    }
    while let Some((id, d)) = work.pop() {
        let Some(node) = tree.get(id) else {
            continue;
        };
        diff_props(&mut ops, id, node.props(), &d.props);
        match (node.content(), &d.content) {
            (NodeContent::Text(old), DescContent::Text(new)) => {
                if old != new {
                    ops.push(Op::Text {
                        id,
                        text: new.clone(),
                    });
                }
            }
            (NodeContent::Children(old), DescContent::Children(new)) => {
                let matched = diff_children(&mut ops, tree, id, old, new, next)?;
                for (i, m) in matched.iter().enumerate().rev() {
                    if let Some(old_id) = m {
                        work.push((*old_id, &new[i]));
                    }
                }
            }
            _ => return Err(ProduceError::ContentMismatch),
        }
    }
    Ok(ops)
}

/// The `set` and `clear` that turn `old` into `new`. The count a control's writes are based
/// on (`edits`) is the producer's to keep ([`Producer::saw`]), never a description's.
fn diff_props(ops: &mut Vec<Op>, id: NodeId, old: &Props, new: &Props) {
    let set: Vec<PropEntry> = new
        .iter()
        .filter(|(p, _)| *p != Prop::Edits)
        .filter(|(p, v)| old.get(*p) != Some(*v))
        .map(|(p, v)| PropEntry::Value(p, v.clone()))
        .collect();
    let clear: Vec<u32> = old
        .iter()
        .filter(|(p, _)| *p != Prop::Edits)
        .filter(|(p, _)| new.get(*p).is_none())
        .map(|(p, _)| p.tag())
        .collect();
    if !set.is_empty() {
        ops.push(Op::Set { id, props: set });
    }
    if !clear.is_empty() {
        ops.push(Op::Clear { id, tags: clear });
    }
}

/// Matches the new children to the old, appends the operations that arrange them, and returns
/// each new child's matched old id.
fn diff_children(
    ops: &mut Vec<Op>,
    tree: &Tree,
    parent: NodeId,
    old: &[NodeId],
    new: &[Desc],
    next: &mut u64,
) -> Result<Vec<Option<NodeId>>, ProduceError> {
    // The usual case: the same children in the same order.
    if old.len() == new.len()
        && old
            .iter()
            .zip(new)
            .all(|(id, d)| tree.get(*id).is_some_and(|n| same(n.kind(), n.props(), d)))
    {
        return Ok(old.iter().map(|id| Some(*id)).collect());
    }
    let info: Vec<(NodeKind, Option<Mark<'_>>)> = old
        .iter()
        .map(|id| {
            tree.get(*id)
                .map_or((NodeKind::Known(Element::Box), None), |n| {
                    (n.kind(), Mark::of(n.kind(), n.props()))
                })
        })
        .collect();
    let mut used = vec![false; old.len()];
    let mut keyed: BTreeMap<Mark<'_>, Vec<usize>> = BTreeMap::new();
    let mut unkeyed: Vec<usize> = Vec::new();
    for (i, (_, key)) in info.iter().enumerate() {
        match key {
            Some(k) => keyed.entry(*k).or_default().push(i),
            None => unkeyed.push(i),
        }
    }
    // Each new child's old index: by mark among siblings, else the k-th unkeyed new child
    // with the k-th unkeyed old child, when the elements match.
    let mut matched: Vec<Option<usize>> = Vec::with_capacity(new.len());
    let mut nth_unkeyed = 0;
    for d in new {
        let m = match Mark::of(d.kind, &d.props) {
            Some(k) => keyed.get(&k).and_then(|candidates| {
                candidates
                    .iter()
                    .copied()
                    .find(|&i| !used[i] && info[i].0 == d.kind)
            }),
            None => {
                let m = unkeyed
                    .get(nth_unkeyed)
                    .copied()
                    .filter(|&i| !used[i] && info[i].0 == d.kind);
                nth_unkeyed += 1;
                m
            }
        };
        if let Some(i) = m {
            used[i] = true;
        }
        matched.push(m);
    }
    for (i, id) in old.iter().enumerate() {
        if !used[i] {
            ops.push(Op::Remove { id: *id });
        }
    }
    // The matched children that keep their place: the longest run in increasing old order.
    let stays = longest_increasing(&matched);
    let mut cur: Vec<NodeId> = old
        .iter()
        .enumerate()
        .filter(|(i, _)| used[*i])
        .map(|(_, id)| *id)
        .collect();
    // The index in `cur` of the last child placed.
    let mut prev: Option<usize> = None;
    let mut out = Vec::with_capacity(new.len());
    for (i, d) in new.iter().enumerate() {
        let after = prev.map_or(0, |p| p + 1);
        match matched[i] {
            Some(o) if stays[o] => {
                let id = old[o];
                let at = cur[after..]
                    .iter()
                    .position(|x| *x == id)
                    .map_or(after, |p| after + p);
                prev = Some(at);
                out.push(Some(id));
            }
            Some(o) => {
                let id = old[o];
                let from = cur.iter().position(|x| *x == id).unwrap_or(0);
                cur.remove(from);
                let mut at = after;
                if let Some(p) = prev.filter(|p| from <= *p) {
                    at = p;
                }
                cur.insert(at, id);
                ops.push(Op::Insert {
                    parent,
                    index: index_u32(at),
                    child: id,
                });
                prev = Some(at);
                out.push(Some(id));
            }
            None => {
                let index = index_u32(after);
                let id = create(ops, d, Attach::Under { parent, index }, next)?;
                cur.insert(after, id);
                prev = Some(after);
                out.push(None);
            }
        }
    }
    Ok(out)
}

/// For each old index, whether it is in the longest strictly increasing run of the matched
/// old indices, taken in new order (the children that need not move).
fn longest_increasing(matched: &[Option<usize>]) -> Vec<bool> {
    let seq: Vec<usize> = matched.iter().flatten().copied().collect();
    let len = seq.iter().copied().max().map_or(0, |m| m + 1);
    let mut stays = vec![false; len];
    // tails[k]: index in `seq` of the smallest tail of a run of length k + 1.
    let mut tails: Vec<usize> = Vec::new();
    let mut prev: Vec<Option<usize>> = vec![None; seq.len()];
    for (i, &v) in seq.iter().enumerate() {
        let k = tails.partition_point(|&t| seq[t] < v);
        if k > 0 {
            prev[i] = Some(tails[k - 1]);
        }
        if k == tails.len() {
            tails.push(i);
        } else {
            tails[k] = i;
        }
    }
    let mut at = tails.last().copied();
    while let Some(i) = at {
        stays[seq[i]] = true;
        at = prev[i];
    }
    stays
}
