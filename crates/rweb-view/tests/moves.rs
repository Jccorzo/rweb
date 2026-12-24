//! Batches that move, make and take away many children of a few nodes. They leave what the same
//! operations leave when each is a batch of its own, in the same order, and are refused as those are.

use proptest::prelude::*;
use proptest::sample::Index;
use rweb_view::{Element, ErrorKind, Limits, NodeId, Op, Tree, encode};

/// How many children each of the two long lists of children begins with: so many that a batch does
/// not go over them for each of its operations.
const CHILDREN: u32 = 900;

fn id(n: u32) -> NodeId {
    NodeId::new(n).unwrap()
}

fn insert(parent: u32, index: usize, child: u32) -> Op {
    Op::Insert {
        parent: id(parent),
        index: u32::try_from(index).unwrap(),
        child: id(child),
    }
}

/// A box (1) that holds two (2 and 3) with many children each, and the children of both by what the
/// operations say.
fn page() -> (Tree, [Vec<u32>; 2]) {
    let mut ops = vec![Op::create(id(1), Element::Box), Op::Root { id: id(1) }];
    let lists = [0u32, 1].map(|list| {
        let parent = 2 + list;
        ops.push(Op::create(id(parent), Element::Box));
        ops.push(insert(1, list as usize, parent));
        let first = 1_000 * parent;
        let children: Vec<u32> = (first..first + CHILDREN).collect();
        for (i, child) in children.iter().enumerate() {
            ops.push(Op::create(id(*child), Element::Text));
            ops.push(insert(parent, i, *child));
        }
        children
    });
    let mut tree = Tree::new();
    tree.apply_snapshot(&encode(&ops), &Limits::DEFAULT)
        .unwrap();
    (tree, lists)
}

/// What one step does: what, from which list, to which, which child, and where.
type Step = (u8, usize, usize, Index, Index);

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let step = (
        0u8..12,
        0usize..2,
        0usize..2,
        any::<Index>(),
        any::<Index>(),
    );
    prop::collection::vec(step, 1_500..2_500)
}

/// The operations of `step`, which `lists` follows.
fn ops_of(step: &Step, lists: &mut [Vec<u32>; 2], next: &mut u32) -> Vec<Op> {
    let (what, from, to, which, place) = step;
    let mut ops = Vec::new();
    let child = match what {
        // A new one, or one that is there.
        0 | 1 => {
            *next += 1;
            ops.push(Op::create(id(*next), Element::Text));
            *next
        }
        _ if lists[*from].is_empty() => return ops,
        _ => {
            let at = which.index(lists[*from].len());
            lists[*from].remove(at)
        }
    };
    if *what == 2 {
        return vec![Op::Remove { id: id(child) }];
    }
    let to_list = &mut lists[*to];
    let at = match what {
        // Many in one place, at the front and at the end.
        3..=6 => to_list.len().min(300),
        7 => 0,
        8 => to_list.len(),
        _ => place.index(to_list.len() + 1),
    };
    to_list.insert(at, child);
    ops.push(insert(2 + u32::try_from(*to).unwrap(), at, child));
    ops
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 12, ..ProptestConfig::default() })]

    #[test]
    fn a_batch_leaves_what_its_operations_leave_one_at_a_time(
        steps in steps(),
        away in any::<bool>(),
    ) {
        let limits = Limits::DEFAULT;
        let (before, mut lists) = page();
        let mut next = 10_000;
        let mut batches: Vec<Vec<Op>> = steps
            .iter()
            .map(|step| ops_of(step, &mut lists, &mut next))
            .collect();
        if away {
            // With all that is in it now.
            batches.push(vec![Op::Remove { id: id(3) }]);
            lists[1].clear();
        }
        let (mut apart, mut removed) = (before.clone(), Vec::new());
        for batch in &batches {
            removed.extend(apart.apply_patch(&encode(batch), &limits).unwrap().removed);
        }
        let mut tree = before.clone();
        let batch = batches.concat();
        let applied = tree.apply_patch(&encode(&batch), &limits).unwrap();
        prop_assert_eq!(&tree, &apart);
        prop_assert_eq!(&applied.removed, &removed);
        for (parent, list) in [2, 3].into_iter().zip(&lists) {
            let children = tree.get(id(parent)).map_or(&[][..], |n| n.children());
            prop_assert!(children.iter().map(|c| c.get()).eq(list.iter().copied()));
        }

        // One place past the last is refused as it is by itself, and all before it is undone.
        let len = lists[0].len();
        let past = [Op::create(id(5), Element::Text), insert(2, len + 1, 5)];
        let mut undone = before.clone();
        let e = undone
            .apply_patch(&encode(&[batch.as_slice(), &past].concat()), &limits)
            .unwrap_err();
        let index = u32::try_from(len + 1).unwrap();
        prop_assert_eq!(e.kind, ErrorKind::IndexOutOfRange { parent: id(2), index, len });
        prop_assert_eq!(e.offset, encode(&batch).len() + encode(&past[..1]).len());
        prop_assert_eq!(&undone, &before);
        prop_assert_eq!(undone.dump(), before.dump());
    }
}
