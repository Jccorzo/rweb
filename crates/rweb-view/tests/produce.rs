//! The producer: matching by key and position, the moves it emits, and its errors.

use rweb_view::{
    BatchKind, Desc, DescContent, Element, ErrorKind, Length, Limits, NodeKind, Op, ProduceError,
    Producer, Props, Tree,
};

fn keyed(key: &str, text: &str) -> Desc {
    let mut p = Props::new();
    p.set_key(key);
    Desc::boxed(p, vec![Desc::text(text)])
}

fn list(keys: &[&str]) -> Desc {
    Desc::boxed(Props::new(), keys.iter().map(|k| keyed(k, k)).collect())
}

fn lines(ops: &[Op]) -> Vec<String> {
    ops.iter().map(ToString::to_string).collect()
}

fn reader_follows(p: &mut Producer, reader: &mut Tree, d: &Desc) -> Vec<String> {
    let out = p.render(d).unwrap();
    let bytes = out.encode();
    match out.kind {
        BatchKind::Snapshot => reader.apply_snapshot(&bytes, &Limits::default()),
        BatchKind::Patch => reader.apply_patch(&bytes, &Limits::default()),
    }
    .unwrap();
    assert_eq!(Desc::of_tree(reader).as_ref(), Some(d));
    lines(&out.ops)
}

#[test]
fn the_first_render_is_a_snapshot_with_ids_in_document_order() {
    let mut p = Producer::new(Limits::default());
    let out = p.render(&list(&["a", "b"])).unwrap();
    assert_eq!(out.kind, BatchKind::Snapshot);
    assert_eq!(
        lines(&out.ops),
        [
            "create 1 box",
            "root 1",
            "create 2 box",
            "set 2 key=\"a\"",
            "insert 1 0 2",
            "create 3 text",
            "text 3 \"a\"",
            "insert 2 0 3",
            "create 4 box",
            "set 4 key=\"b\"",
            "insert 1 1 4",
            "create 5 text",
            "text 5 \"b\"",
            "insert 4 0 5",
        ]
    );
}

#[test]
fn keyed_children_keep_their_ids_and_move_as_little_as_possible() {
    let mut p = Producer::new(Limits::default());
    let mut r = Tree::new();
    reader_follows(&mut p, &mut r, &list(&["a", "b", "c", "d"]));
    // The first to the end: one move, not three.
    assert_eq!(
        reader_follows(&mut p, &mut r, &list(&["b", "c", "d", "a"])),
        ["insert 1 3 2"]
    );
    // The last to the front.
    assert_eq!(
        reader_follows(&mut p, &mut r, &list(&["a", "b", "c", "d"])),
        ["insert 1 0 2"]
    );
    // Removed, added and swapped at once.
    assert_eq!(
        reader_follows(&mut p, &mut r, &list(&["d", "x", "b", "a"])),
        [
            "remove 6",
            "insert 1 0 8",
            "create 10 box",
            "set 10 key=\"x\"",
            "insert 1 1 10",
            "create 11 text",
            "text 11 \"x\"",
            "insert 10 0 11",
            "insert 1 2 4",
        ]
    );
    assert_eq!(
        reader_follows(&mut p, &mut r, &list(&["d", "x", "b", "a"])),
        Vec::<String>::new()
    );
    // Full reversal: every move is to the place after the last placed child.
    let mut p = Producer::new(Limits::default());
    let mut r = Tree::new();
    let keys: Vec<String> = (0..50).map(|i| i.to_string()).collect();
    let fwd: Vec<&str> = keys.iter().map(String::as_str).collect();
    let rev: Vec<&str> = fwd.iter().rev().copied().collect();
    reader_follows(&mut p, &mut r, &list(&fwd));
    assert_eq!(reader_follows(&mut p, &mut r, &list(&rev)).len(), 49);
}

#[test]
fn unkeyed_children_match_by_position_among_unkeyed_siblings_and_element() {
    let mut p = Producer::new(Limits::default());
    let mut r = Tree::new();
    let row = |items: Vec<Desc>| Desc::boxed(Props::new(), items);
    reader_follows(
        &mut p,
        &mut r,
        &row(vec![Desc::text("one"), keyed("k", "k"), Desc::text("two")]),
    );
    // A keyed child moved and a new unkeyed text at the end: the old texts are matched by
    // their place among the unkeyed children, so only their text changes. The parent's
    // children are arranged before their own changes.
    assert_eq!(
        reader_follows(
            &mut p,
            &mut r,
            &row(vec![
                keyed("k", "k"),
                Desc::text("zero"),
                Desc::text("one"),
                Desc::text("two")
            ]),
        ),
        [
            "insert 1 0 3",
            "create 6 text",
            "text 6 \"two\"",
            "insert 1 3 6",
            "text 2 \"zero\"",
            "text 5 \"one\"",
        ]
    );
    // An element change is a new node.
    assert_eq!(
        reader_follows(
            &mut p,
            &mut r,
            &row(vec![keyed("k", "k"), Desc::boxed(Props::new(), vec![])]),
        )[..2],
        ["remove 2".to_owned(), "remove 5".to_owned()]
    );
}

#[test]
fn properties_and_text_change_in_place() {
    let mut p = Producer::new(Limits::default());
    let mut r = Tree::new();
    let mut a = Props::new();
    a.set_gap(Length::whole_px(4));
    a.set_bold(true);
    reader_follows(&mut p, &mut r, &Desc::boxed(a, vec![Desc::text("x")]));
    let mut b = Props::new();
    b.set_gap(Length::whole_px(8));
    b.set_label("go");
    assert_eq!(
        reader_follows(&mut p, &mut r, &Desc::boxed(b, vec![Desc::text("y")])),
        ["set 1 label=\"go\" gap=8px", "clear 1 bold", "text 2 \"y\""]
    );
}

#[test]
fn a_different_root_replaces_the_tree() {
    let mut p = Producer::new(Limits::default());
    let mut r = Tree::new();
    reader_follows(&mut p, &mut r, &list(&["a"]));
    assert_eq!(
        reader_follows(&mut p, &mut r, &Desc::text("plain")),
        ["remove 1", "create 4 text", "text 4 \"plain\"", "root 4"]
    );
    assert_eq!(
        reader_follows(&mut p, &mut r, &keyed("a", "a")),
        [
            "remove 4",
            "create 5 box",
            "set 5 key=\"a\"",
            "root 5",
            "create 6 text",
            "text 6 \"a\"",
            "insert 5 0 6"
        ]
    );
}

#[test]
fn a_failed_render_changes_nothing() {
    let mut p = Producer::new(Limits {
        max_nodes: 3,
        ..Limits::default()
    });
    p.render(&list(&["a"])).unwrap();
    let before = p.tree().clone();
    assert!(matches!(
        p.render(&list(&["a", "b"])),
        Err(ProduceError::Refused(e)) if e.kind == ErrorKind::TooManyNodes { nodes: 4, limit: 3 }
    ));
    assert_eq!(p.tree(), &before);
    // The ids it would have used are still free: the next render goes on from 4.
    let out = p
        .render(&Desc::boxed(Props::new(), vec![Desc::text("t")]))
        .unwrap();
    assert_eq!(
        lines(&out.ops),
        ["remove 2", "create 4 text", "text 4 \"t\"", "insert 1 0 4"]
    );
    let bad = Desc {
        kind: NodeKind::Known(Element::Text),
        props: Props::new(),
        content: DescContent::Children(vec![]),
    };
    assert_eq!(p.render(&bad), Err(ProduceError::ContentMismatch));
    let bad = Desc::boxed(
        Props::new(),
        vec![Desc {
            kind: NodeKind::Known(Element::Box),
            props: Props::new(),
            content: DescContent::Text("no".into()),
        }],
    );
    assert_eq!(p.render(&bad), Err(ProduceError::ContentMismatch));
    // A failed first render leaves the next one a snapshot.
    let mut q = Producer::new(Limits {
        max_depth: 1,
        ..Limits::default()
    });
    assert!(q.render(&list(&["a"])).is_err());
    assert_eq!(
        q.render(&Desc::text("t")).unwrap().kind,
        BatchKind::Snapshot
    );
}

#[test]
fn unknown_elements_are_produced_with_their_fallback() {
    let mut p = Producer::new(Limits::default());
    let mut r = Tree::new();
    let d = Desc {
        kind: NodeKind::Unknown {
            tag: 1040,
            fallback: Element::Text.tag(),
        },
        props: Props::new(),
        content: DescContent::Text("t".into()),
    };
    assert_eq!(
        reader_follows(&mut p, &mut r, &Desc::boxed(Props::new(), vec![d])),
        [
            "create 1 box",
            "root 1",
            "create 2 ?1040 fallback=text",
            "text 2 \"t\"",
            "insert 1 0 2"
        ]
    );
}

#[test]
fn a_very_deep_description_drops_without_recursing() {
    // Far deeper than any stack holds frames for: dropping it must not recurse.
    let mut d = Desc::text("bottom");
    for _ in 0..1_000_000 {
        d = Desc::boxed(Props::new(), vec![d]);
    }
    drop(d);
}

#[test]
fn a_resynced_producer_sends_the_whole_tree_and_nodes_that_stay_keep_their_ids() {
    let mut p = Producer::new(Limits::default());
    assert_eq!(
        p.render(&list(&["a", "b"])).unwrap().kind,
        BatchKind::Snapshot
    );
    p.resync();
    // `b` goes and `c` comes: `a` keeps ids 2 and 3, `c` gets new ones.
    let out = p.render(&list(&["a", "c"])).unwrap();
    assert_eq!(out.kind, BatchKind::Snapshot);
    assert_eq!(
        lines(&out.ops),
        [
            "create 1 box",
            "root 1",
            "create 2 box",
            "set 2 key=\"a\"",
            "insert 1 0 2",
            "create 3 text",
            "text 3 \"a\"",
            "insert 2 0 3",
            "create 6 box",
            "set 6 key=\"c\"",
            "insert 1 1 6",
            "create 7 text",
            "text 7 \"c\"",
            "insert 6 0 7"
        ]
    );
    assert_eq!(out.ops, p.tree().snapshot_ops());
    // A reader that missed batches takes it whole, and then follows the patches.
    let mut reader = Tree::new();
    reader
        .apply_snapshot(&out.encode(), &Limits::default())
        .unwrap();
    assert_eq!(
        reader_follows(&mut p, &mut reader, &list(&["a", "c"])),
        Vec::<String>::new()
    );
    // A resync that fails stays asked for.
    p.resync();
    let bad = Desc {
        kind: NodeKind::Known(Element::Text),
        props: Props::new(),
        content: DescContent::Children(vec![]),
    };
    assert!(p.render(&bad).is_err());
    assert_eq!(p.render(&list(&["a"])).unwrap().kind, BatchKind::Snapshot);
    assert_eq!(p.render(&list(&["a"])).unwrap().kind, BatchKind::Patch);
}

#[test]
fn an_applied_patch_names_every_node_it_removed() {
    let mut p = Producer::new(Limits::default());
    let mut reader = Tree::new();
    let first = p.render(&list(&["a", "b", "c"])).unwrap();
    reader
        .apply_snapshot(&first.encode(), &Limits::default())
        .unwrap();
    let patch = p.render(&list(&["b"])).unwrap();
    let applied = reader
        .apply_patch(&patch.encode(), &Limits::default())
        .unwrap();
    assert_eq!(lines(&applied.ops), lines(&patch.ops));
    // `a` (2, with its text 3) and `c` (6, with its text 7), each node with its subtree.
    let mut removed: Vec<u32> = applied.removed.iter().map(|id| id.get()).collect();
    removed.sort_unstable();
    assert_eq!(removed, [2, 3, 6, 7]);
    // A node moved out before its parent goes is not removed with it.
    let mut t = Tree::new();
    t.apply_snapshot(
        &rweb_view::encode(
            &rweb_view::parse_ops(
                "create 1 box\nroot 1\ncreate 2 box\ninsert 1 0 2\ncreate 3 text\ninsert 2 0 3",
            )
            .unwrap(),
        ),
        &Limits::default(),
    )
    .unwrap();
    let applied = t
        .apply_patch(
            &rweb_view::encode(&rweb_view::parse_ops("insert 1 0 3\nremove 2").unwrap()),
            &Limits::default(),
        )
        .unwrap();
    assert_eq!(
        applied
            .removed
            .iter()
            .map(|id| id.get())
            .collect::<Vec<_>>(),
        [2]
    );
}
