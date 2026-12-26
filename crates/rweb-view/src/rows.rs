//! How a producer sends the rows of long lists to a reader that knows templates (`docs/VIEW.md`,
//! section 20): what is the same in many of them once, and of each what is its own.
//!
//! A producer makes its batch as for any reader, of plain operations, and then has some of them
//! said shorter here. **What a reader writes out is the batch as it was, operation for
//! operation**: the same nodes, with the same ids, in the same places. So nothing else about a
//! producer or a reader depends on whether this was done.
//!
//! **Which rows share a template** is not guessed. A row is a `row` of a list that the batch
//! creates, with all that it holds. Two rows are *alike* when they have the same elements in the
//! same places, and each node of one has the same properties set as that node of the other, whatever
//! the values are and whatever the texts say. Rows that one function of a page draws are alike,
//! unless it puts more in some of them than in others: then there are a few kinds, and each has
//! templates of its own.
//!
//! The rows of a batch that are alike, a kind at a time, in the order of the first of each:
//!
//! 1. A row that is a use of a template the reader has is sent as that, and of several as a use of
//!    the first: each one of a kind has the holes of those before it and more, so that one says the
//!    most of the row by itself.
//! 2. The rows left get one new template: it says what is the same in all of them and in the last
//!    template of their kind, and has a hole for all else. So what differed once has a hole from
//!    then on, and a kind has at most one template more than its rows have places to differ in.
//! 3. They get it only if there are two of them, or a template of their kind before it. And only
//!    if it pays: if its record and those of its uses take **fewer bytes** than the rows did,
//!    counted before anything compresses them. If not, these rows stay as they were.
//!
//! Rows past a bound on templates ([`Limits::max_templates`] and those after it) stay as they were
//! too. In the rows that do, the rows of the lists that they hold are then looked at the same way,
//! those in all of them together. Only a row with too many nodes, or with a text or a value that is
//! too long, is of no kind: the rows in it are looked at with those around it.
//!
//! A row is taken as far as the ids of its nodes count up by one, since a use gives no others. What
//! it has after that stays as it was, but for the rows that begin there, in whichever list: they are
//! looked at with those around the row.
//!
//! So a batch is never larger than it was, and the same batches in the same order give the same
//! bytes.

use std::collections::BTreeMap;
use std::ops::Range;

use crate::limits::Limits;
use crate::op::{NodeId, Op, PropEntry};
use crate::template::{Attach, Flat, Given, HoleValue, Template, TemplateId, TemplateUse};
use crate::vocab::Element;
use crate::wire::len_u32;

/// The templates a producer declared to its reader since the last snapshot, for the rows of the
/// page's lists.
#[derive(Clone, Debug, Default)]
pub(crate) struct RowTemplates(Vec<Declared>);

#[derive(Clone, Debug)]
struct Declared {
    /// Counted up from 1.
    id: TemplateId,
    /// The kind of rows it is for ([`Flat::shape`]).
    shape: Vec<u32>,
    template: Template,
}

/// A row that a batch creates, with all that it holds.
struct Row<'a> {
    /// The places of its operations in the batch.
    ops: Range<usize>,
    /// How many bytes they take.
    bytes: usize,
    /// The id of its first node. The others have those after it.
    first: NodeId,
    attach: Attach,
    /// What its nodes have ([`Flat::given`]).
    given: Vec<Given<'a>>,
}

impl RowTemplates {
    /// The reader has none any more: the next batch is a snapshot.
    pub(crate) fn forget(&mut self) {
        self.0.clear();
    }

    /// The batch `ops`, with the rows it creates as uses of templates where that is shorter, after
    /// the templates it declares for them: see the module documentation.
    pub(crate) fn shorten(&mut self, mut ops: Vec<Op>, limits: &Limits) -> Vec<Op> {
        let before = self.0.len();
        // A use takes the place of its row's first operation, and the row's others are dropped once
        // all rows were looked at.
        let mut stays = vec![true; ops.len()];
        let mut look: Vec<Range<usize>> = std::iter::once(0..ops.len()).collect();
        while !look.is_empty() {
            let (rows, kinds) = rows(&ops, look, limits);
            let mut uses = Vec::new();
            for (shape, rows) in kinds {
                self.send(shape, rows, limits, &mut uses);
            }
            for (place, instead) in uses {
                stays[place.start + 1..place.end].fill(false);
                ops[place.start] = instead;
            }
            // The rows that are plain still, past the operation that makes the row itself.
            look = rows
                .into_iter()
                .filter(|row| !matches!(ops[row.start], Op::UseTemplate(_)))
                .map(|row| row.start + 1..row.end)
                .collect();
        }
        let mut stays = stays.into_iter();
        ops.retain(|_| stays.next().unwrap_or(true));
        if self.0.len() == before {
            return ops;
        }
        let declares = self.0[before..].iter().map(|declared| Op::Template {
            id: declared.id,
            template: declared.template.clone(),
        });
        let mut out: Vec<Op> = declares.collect();
        out.append(&mut ops);
        out
    }

    /// Decides how `rows`, all of the kind `shape`, are sent: one that is a use of a template goes
    /// into `uses`, with where it was.
    fn send(
        &mut self,
        shape: Vec<u32>,
        rows: Vec<Row<'_>>,
        limits: &Limits,
        uses: &mut Vec<(Range<usize>, Op)>,
    ) {
        let known: Vec<&Declared> = self.0.iter().filter(|d| d.shape == shape).collect();
        let mut left = Vec::new();
        for row in rows {
            let mut known = known.iter();
            let as_known = known.find_map(|d| {
                let values = d.template.values_of(&row.given, limits)?;
                Some(row.as_use(d.id, values))
            });
            match as_known {
                Some(shorter) if shorter.encoded_len() < row.bytes => {
                    uses.push((row.ops, shorter));
                }
                _ => left.push(row),
            }
        }
        let last = known.last().map(|d| &d.template);
        let new = self.new_template(&shape, &left, last, limits);
        if let Some((id, template, as_uses)) = new {
            self.0.push(Declared {
                id,
                shape,
                template,
            });
            uses.extend(left.into_iter().map(|row| row.ops).zip(as_uses));
        }
    }

    /// The next template, for `rows`, which are of the kind `shape` whose last template is `last`,
    /// and what each is as a use of it. `None` when they do not get one, or there are none.
    fn new_template(
        &self,
        shape: &[u32],
        rows: &[Row<'_>],
        last: Option<&Template>,
        limits: &Limits,
    ) -> Option<(TemplateId, Template, Vec<Op>)> {
        let shared = rows.len() > 1 || last.is_some();
        if !shared || self.0.len() >= limits.max_templates {
            return None;
        }
        let id = TemplateId::new(len_u32(self.0.len()).checked_add(1)?)?;
        let given: Vec<_> = rows.iter().map(|row| row.given.as_slice()).collect();
        let template = Template::of_alike(shape, &given, last, limits)?;
        let mut uses = Vec::with_capacity(rows.len());
        for row in rows {
            uses.push(row.as_use(id, template.values_of(&row.given, limits)?));
        }
        let declares = Op::Template {
            id,
            template: template.clone(),
        };
        let bytes: usize = uses.iter().chain([&declares]).map(Op::encoded_len).sum();
        let pays = bytes < rows.iter().map(|row| row.bytes).sum();
        pays.then_some((id, template, uses))
    }
}

impl Row<'_> {
    /// The use of template `id` that it is when `values` fill its holes.
    fn as_use(&self, id: TemplateId, values: Vec<HoleValue>) -> Op {
        TemplateUse {
            template: id,
            first: self.first,
            attach: self.attach,
            values,
        }
        .into()
    }
}

/// The rows of a kind, and which it is ([`Flat::shape`]).
type Kind<'a> = (Vec<u32>, Vec<Row<'a>>);

/// The rows created in the places `look` of `ops`, but for those another of them holds: the places
/// of all, and the rows by their kinds, in the order of the first of each. The places are in the
/// order of the batch, here as there.
fn rows<'a>(
    ops: &'a [Op],
    look: Vec<Range<usize>>,
    limits: &Limits,
) -> (Vec<Range<usize>>, Vec<Kind<'a>>) {
    let mut places = Vec::new();
    let mut kinds: Vec<Kind<'a>> = Vec::new();
    let mut known: BTreeMap<Vec<u32>, usize> = BTreeMap::new();
    for place in look {
        let mut at = place.start;
        while at < place.end {
            at = match row(&ops[..place.end], at, limits) {
                Some((shape, row)) => {
                    let end = row.ops.end;
                    places.push(row.ops.clone());
                    let kind = *known.entry(shape).or_insert_with(|| {
                        kinds.push(Kind::default());
                        kinds.len() - 1
                    });
                    kinds[kind].1.push(row);
                    end
                }
                None => at + 1,
            };
        }
    }
    for (shape, kind) in known {
        kinds[kind].0 = shape;
    }
    (places, kinds)
}

/// The row that starts with the operation `at` of `ops`, and its kind. `None` when none does, or
/// one past the bounds on a template.
///
/// It is made as a use writes it out (`docs/VIEW.md`, section 7): each node in document order, its
/// id the one after that of the node before, by its `create`, a `set` if it has properties, a
/// `text` if it has one that is not empty, and the `insert` that puts it last under a node above.
fn row<'a>(ops: &'a [Op], at: usize, limits: &Limits) -> Option<(Vec<u32>, Row<'a>)> {
    let mut flat = Flat::default();
    // The depth of each of its nodes, and how many children it has so far.
    let mut nodes: Vec<(u32, u32)> = Vec::new();
    let mut top = None;
    let mut end = at;
    while let Some(node) = MadeNode::at(ops, end) {
        let depth = match top {
            None if node.element == Element::Row.tag() => {
                top = Some((node.id, node.attach));
                0
            }
            None => return None,
            Some((first, _)) => {
                let Attach::Under { parent, index } = node.attach else {
                    break;
                };
                let place = |id: NodeId| id.get().checked_sub(first.get()).map(|p| p as usize);
                // Anything else is no node of this row.
                if place(node.id) != Some(nodes.len()) {
                    break;
                }
                let Some((depth, children)) = place(parent).and_then(|p| nodes.get_mut(p)) else {
                    break;
                };
                if *children != index {
                    return None;
                }
                *children += 1;
                *depth + 1
            }
        };
        if nodes.len() == limits.max_template_nodes || node.longest() > limits.max_hole_bytes {
            return None;
        }
        nodes.push((depth, 0));
        let mut props = Vec::with_capacity(node.props.len());
        for prop in node.props {
            match prop {
                PropEntry::Value(prop, value) => props.push((*prop, value)),
                PropEntry::Raw { .. } => return None,
            }
        }
        let tags = (node.element, node.fallback);
        flat.node(depth, tags, node.text, props.into_iter());
        end = node.end;
    }
    let (first, attach) = top?;
    let row = Row {
        bytes: ops[at..end].iter().map(Op::encoded_len).sum(),
        ops: at..end,
        first,
        attach,
        given: flat.given,
    };
    Some((flat.shape, row))
}

/// A node as the operations of a batch make it.
struct MadeNode<'a> {
    id: NodeId,
    element: u32,
    fallback: u32,
    props: &'a [PropEntry],
    text: &'a str,
    attach: Attach,
    /// The place of the operation after those that make it.
    end: usize,
}

impl<'a> MadeNode<'a> {
    /// The node that the operations from `at` on make, if they make one.
    fn at(ops: &'a [Op], mut at: usize) -> Option<Self> {
        let Op::Create {
            id,
            element,
            fallback,
        } = ops.get(at)?
        else {
            return None;
        };
        at += 1;
        let mut props = [].as_slice();
        if let Some(Op::Set { id: of, props: p }) = ops.get(at)
            && of == id
        {
            props = p;
            at += 1;
        }
        let mut text = "";
        if let Some(Op::Text { id: of, text: t }) = ops.get(at)
            && of == id
        {
            text = t;
            at += 1;
        }
        let attach = match ops.get(at)? {
            Op::Insert {
                parent,
                index,
                child,
            } if child == id => Attach::Under {
                parent: *parent,
                index: *index,
            },
            _ => return None,
        };
        Some(Self {
            id: *id,
            element: *element,
            fallback: *fallback,
            props,
            text,
            attach,
            end: at + 1,
        })
    }

    /// The length of its longest text or value, in bytes.
    fn longest(&self) -> usize {
        let values = self.props.iter().map(PropEntry::payload_len);
        values.max().unwrap_or(0).max(self.text.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::op::parse_ops;

    /// The bytes and the last node of the row at the start of `ops`.
    fn read(ops: &[Op]) -> Option<(usize, usize)> {
        let (shape, row) = row(ops, 0, &Limits::DEFAULT)?;
        assert_eq!(row.ops.start, 0);
        assert!(!shape.is_empty() && !row.given.is_empty());
        Some((row.bytes, row.ops.end))
    }

    #[test]
    fn a_row_is_the_nodes_a_use_writes_out_and_no_more() {
        let ops = "create 5 row fallback=box\nset 5 row_index=1\ninsert 1 0 5\n\
                   create 6 box\ninsert 5 0 6\ncreate 7 text\ntext 7 \"a\"\ninsert 6 0 7\n\
                   create 8 text\ninsert 5 1 8\n";
        let row = parse_ops(ops).unwrap();
        let bytes = crate::op::encode(&row).len();
        assert_eq!(read(&row), Some((bytes, 10)));
        // It ends before whatever is no node of its own.
        for next in [
            // The next row, and what comes after the rows.
            "create 9 row fallback=box\ninsert 1 1 9",
            "create 9 list_rest fallback=box\ninsert 1 1 9",
            // A node with an id a use would not give it.
            "create 10 text\ninsert 5 2 10",
            // One that goes nowhere yet, one that is the tree, and one that was there.
            "create 9 text\ntext 9 \"b\"",
            "create 9 text\nroot 9",
            "insert 5 2 3",
            "text 8 \"b\"",
            "remove 2",
        ] {
            let next = parse_ops(&format!("{ops}{next}\n")).unwrap();
            assert_eq!(read(&next), Some((bytes, 10)));
        }
        // And nothing else is a row.
        for other in [
            "create 5 box\ninsert 1 0 5",
            "create 5 row fallback=box",
            "create 5 row fallback=box\nset 6 key=\"k\"\ninsert 1 0 5",
            "insert 1 0 5",
            // Its second node goes before its first, or is in a place it does not have.
            "create 5 row fallback=box\ninsert 1 0 5\ncreate 6 text\ninsert 5 0 6\n\
             create 7 text\ninsert 5 0 7",
            "create 5 row fallback=box\ninsert 1 0 5\ncreate 6 text\ninsert 5 1 6",
            // It has a property this crate does not know.
            "create 5 row fallback=box\nset 5 ?401=x\"00\"\ninsert 1 0 5",
        ] {
            let other = parse_ops(&format!("{other}\n")).unwrap();
            assert_eq!(read(&other), None, "{other:?}");
        }
    }
}
