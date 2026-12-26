//! One test per rule the decoder and the tree enforce: each fails without its check.

use rweb_view::style::box_props;
use rweb_view::vocab::{Flow, Role};
use rweb_view::{
    Color, Desc, Element, Error, ErrorKind, Event, Length, Limits, NodeContent, NodeId, NodeKind,
    Op, Prop, PropEntry, Props, Tree, Value, decode, decode_events, encode, encode_events,
    parse_ops,
};

fn id(n: u32) -> NodeId {
    NodeId::new(n).unwrap()
}

fn ops(text: &str) -> Vec<Op> {
    parse_ops(text).unwrap_or_else(|e| panic!("{e}"))
}

fn bytes(text: &str) -> Vec<u8> {
    encode(&ops(text))
}

/// A small tree: a box (1) with a text (2) and a box (3) holding a text (4).
fn base() -> Tree {
    let mut t = Tree::new();
    t.apply_snapshot(
        &bytes(
            "create 1 box
             set 1 key=\"root\" flow=column
             root 1
             create 2 text
             text 2 \"hello\"
             insert 1 0 2
             create 3 box
             insert 1 1 3
             create 4 text
             text 4 \"inner\"
             insert 3 0 4",
        ),
        &Limits::default(),
    )
    .unwrap();
    t
}

/// Applies `patch` to the base tree; asserts the tree is unchanged on error.
fn patch(text: &str) -> Result<Tree, Error> {
    patch_bytes(&bytes(text), &Limits::default())
}

fn patch_bytes(b: &[u8], limits: &Limits) -> Result<Tree, Error> {
    let mut t = base();
    let before = t.clone();
    match t.apply_patch(b, limits) {
        Ok(_) => Ok(t),
        Err(e) => {
            assert_eq!(t, before, "a refused patch changed the tree: {e}");
            assert_eq!(t.dump(), before.dump());
            Err(e)
        }
    }
}

fn kind(r: Result<Tree, Error>) -> ErrorKind {
    r.expect_err("refused").kind
}

// ---- bytes ----------------------------------------------------------------------------------

#[test]
fn the_base_tree_dumps_canonically() {
    assert_eq!(
        base().dump(),
        "1 box key=\"root\" flow=column\n  2 text \"hello\"\n  3 box\n    4 text \"inner\"\n"
    );
}

#[test]
fn a_record_running_past_the_end_is_refused_at_its_length() {
    let mut b = bytes("remove 3");
    b[1] = 9;
    let e = patch_bytes(&b, &Limits::default()).unwrap_err();
    assert_eq!(
        e,
        Error {
            offset: 1,
            kind: ErrorKind::LengthPastEnd { length: 9 }
        }
    );
    let e = patch_bytes(&[0x0c], &Limits::default()).unwrap_err();
    assert_eq!(
        e,
        Error {
            offset: 1,
            kind: ErrorKind::UnexpectedEnd
        }
    );
}

#[test]
fn integers_have_one_encoding() {
    // `remove 3` with the id written in two bytes.
    let e = patch_bytes(&[0x0c, 0x02, 0x83, 0x00], &Limits::default()).unwrap_err();
    assert_eq!(
        e,
        Error {
            offset: 2,
            kind: ErrorKind::OverlongInteger
        }
    );
    let e = patch_bytes(
        &[0x0c, 0x05, 0xff, 0xff, 0xff, 0xff, 0x7f],
        &Limits::default(),
    )
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::IntegerTooLarge);
}

#[test]
fn fixed_payloads_have_no_trailing_bytes() {
    let e = patch_bytes(&[0x0c, 0x02, 0x03, 0x00], &Limits::default()).unwrap_err();
    assert_eq!(
        e,
        Error {
            offset: 3,
            kind: ErrorKind::TrailingBytes
        }
    );
}

#[test]
fn ids_and_element_tags_are_not_zero() {
    assert_eq!(
        patch_bytes(&[0x0c, 0x01, 0x00], &Limits::default()).unwrap_err(),
        Error {
            offset: 2,
            kind: ErrorKind::ZeroId
        }
    );
    assert_eq!(
        patch_bytes(&[0x02, 0x03, 0x09, 0x00, 0x00], &Limits::default()).unwrap_err(),
        Error {
            offset: 3,
            kind: ErrorKind::ZeroElement
        }
    );
    let mut t = base();
    let e = t
        .apply_patch_ops(
            &[Op::Create {
                id: id(9),
                element: 0,
                fallback: 0,
            }],
            &Limits::default(),
        )
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::ZeroElement);
}

#[test]
fn text_is_utf8() {
    // `text 2` with a lone continuation byte.
    let e = patch_bytes(&[0x08, 0x02, 0x02, 0x80], &Limits::default()).unwrap_err();
    assert_eq!(
        e,
        Error {
            offset: 3,
            kind: ErrorKind::InvalidUtf8
        }
    );
    // `set 1 key=<invalid>`
    let e = patch_bytes(&[0x04, 0x04, 0x01, 0x01, 0x01, 0xff], &Limits::default()).unwrap_err();
    assert_eq!(
        e,
        Error {
            offset: 5,
            kind: ErrorKind::InvalidUtf8
        }
    );
}

#[test]
fn values_are_of_their_property_type() {
    // set 1 <prop> with a payload
    let set = |tag: u8, payload: &[u8]| {
        let mut b = vec![
            0x04,
            (2 + payload.len()) as u8 + 1,
            0x01,
            tag,
            payload.len() as u8,
        ];
        b.extend_from_slice(payload);
        b
    };
    let bad = |tag: u8, payload: &[u8]| {
        patch_bytes(&set(tag, payload), &Limits::default())
            .err()
            .map(|e| (e.offset, e.kind))
    };
    let grow = Prop::Grow.tag() as u8;
    let gap = Prop::Gap.tag() as u8;
    let bg = Prop::Background.tag() as u8;
    let flow = Prop::Flow.tag() as u8;
    assert_eq!(
        bad(grow, &[2]),
        Some((5, ErrorKind::BadValue { prop: Prop::Grow }))
    );
    assert_eq!(
        bad(grow, &[1, 0]),
        Some((5, ErrorKind::BadValue { prop: Prop::Grow }))
    );
    assert_eq!(bad(grow, &[1]), None);
    let len = |v: f32| {
        let mut p = vec![0];
        p.extend_from_slice(&v.to_le_bytes());
        p
    };
    for v in [f32::NAN, f32::INFINITY, -1.0, -0.0] {
        assert_eq!(
            bad(gap, &len(v)),
            Some((5, ErrorKind::BadValue { prop: Prop::Gap })),
            "{v}"
        );
    }
    assert_eq!(
        bad(gap, &len(8.0)[..4]),
        Some((5, ErrorKind::BadValue { prop: Prop::Gap }))
    );
    assert_eq!(bad(gap, &len(8.5)), None);
    assert_eq!(
        bad(bg, &[1, 2, 3]),
        Some((
            5,
            ErrorKind::BadValue {
                prop: Prop::Background
            }
        ))
    );
    assert_eq!(bad(bg, &[1, 2, 3, 4]), None);
    assert_eq!(bad(flow, &[1, 0]), Some((6, ErrorKind::TrailingBytes)));
    assert_eq!(
        bad(flow, &[0x81, 0x00]),
        Some((5, ErrorKind::OverlongInteger))
    );
}

#[test]
fn property_tags_ascend_within_an_operation() {
    assert_eq!(
        kind(patch("set 1 gap=8px flow=row")),
        ErrorKind::PropertiesOutOfOrder {
            tag: Prop::Flow.tag()
        }
    );
    assert_eq!(
        kind(patch("set 1 gap=8px gap=4px")),
        ErrorKind::PropertiesOutOfOrder {
            tag: Prop::Gap.tag()
        }
    );
    assert_eq!(
        kind(patch("clear 1 gap flow")),
        ErrorKind::PropertiesOutOfOrder {
            tag: Prop::Flow.tag()
        }
    );
    assert!(patch("set 1 flow=row gap=8px").is_ok());
}

#[test]
fn unknown_records_are_skipped_only_when_their_tag_says_so() {
    let t = patch("?33 x\"0102\"\nremove 3").unwrap();
    assert!(t.get(id(3)).is_none(), "the known record after it applies");
    assert_eq!(
        decode(&bytes("?33 x\"0102\""), &Limits::default())
            .unwrap()
            .len(),
        1
    );
    let e = patch_bytes(&[0x20, 0x00], &Limits::default()).unwrap_err();
    assert_eq!(
        e,
        Error {
            offset: 0,
            kind: ErrorKind::UnknownRecord { tag: 32 }
        }
    );
    let mut t = base();
    let e = t
        .apply_patch_ops(
            &[Op::Unknown {
                tag: 32,
                payload: vec![],
            }],
            &Limits::default(),
        )
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::UnknownRecord { tag: 32 });
}

#[test]
fn unknown_properties_are_skipped_only_when_their_tag_says_so() {
    let t = patch("set 1 gap=8px ?1001=x\"00\" ?1003=x\"\"").unwrap();
    let props = t.get(id(1)).unwrap().props();
    assert_eq!(props.gap(), Some(Length::whole_px(8)));
    assert_eq!(
        props.len(),
        3,
        "key, flow, gap; the unknown ones are not kept"
    );
    // set 1 ?48=..: an even unknown tag.
    let e = patch_bytes(&[0x04, 0x04, 0x01, 0x30, 0x01, 0x00], &Limits::default()).unwrap_err();
    assert_eq!(
        e,
        Error {
            offset: 3,
            kind: ErrorKind::UnknownProperty { tag: 48 }
        }
    );
    let e = patch_bytes(&[0x06, 0x02, 0x01, 0x30], &Limits::default()).unwrap_err();
    assert_eq!(
        e,
        Error {
            offset: 3,
            kind: ErrorKind::UnknownProperty { tag: 48 }
        }
    );
    assert!(patch("clear 1 flow ?1001").is_ok());
}

#[test]
fn who_applies_a_batch_keeps_nothing_of_an_unknown_property() {
    let sent = "set 1 gap=8px ?1001=x\"0102\" ?1003=x\"\"\nclear 3 flow ?1001\nset 3 ?1001=x\"01\"";
    let applied = base()
        .apply_patch(&bytes(sent), &Limits::default())
        .unwrap();
    assert_eq!(applied.ops, ops("set 1 gap=8px\nclear 3 flow\nset 3"));
    // Who reads it for something else has all of it.
    assert_eq!(decode(&bytes(sent), &Limits::default()).unwrap(), ops(sent));
}

#[test]
fn a_known_property_with_an_unknown_value_is_cleared() {
    // flow=7 and a length in unit 9: well formed, from a later vocabulary.
    let t = patch("set 1 flow=x\"07\" gap=x\"0900000041\"").unwrap();
    let props = t.get(id(1)).unwrap().props();
    assert_eq!(props.flow(), None, "the column is cleared");
    assert_eq!(props.gap(), None);
    assert_eq!(props.key(), Some("root"));
}

// ---- limits ---------------------------------------------------------------------------------

#[test]
fn batch_bytes_are_bounded_exactly() {
    let b = bytes("remove 3");
    let at = |n| Limits {
        max_batch_bytes: n,
        ..Limits::default()
    };
    assert!(patch_bytes(&b, &at(b.len())).is_ok());
    assert_eq!(
        patch_bytes(&b, &at(b.len() - 1)).unwrap_err(),
        Error {
            offset: 0,
            kind: ErrorKind::BatchTooLarge { bytes: 3, limit: 2 }
        }
    );
}

#[test]
fn records_per_batch_are_bounded_exactly() {
    let b = bytes("set 1 grow=true\nset 1 bold=true\nremove 3");
    let at = |n| Limits {
        max_ops: n,
        ..Limits::default()
    };
    assert!(patch_bytes(&b, &at(3)).is_ok());
    let e = patch_bytes(&b, &at(2)).unwrap_err();
    assert_eq!(e.kind, ErrorKind::TooManyOps { limit: 2 });
    assert_eq!(e.offset, b.len() - 3, "at the third record");
    let e = decode_events(
        &encode_events(&vec![Event::Click { node: id(1) }; 3]),
        &at(2),
    )
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::TooManyOps { limit: 2 });
}

#[test]
fn text_and_values_are_bounded_exactly() {
    let limits = Limits {
        max_text_bytes: 5,
        max_value_bytes: 4,
        ..Limits::default()
    };
    assert!(patch_bytes(&bytes("text 2 \"12345\""), &limits).is_ok());
    assert_eq!(
        patch_bytes(&bytes("text 2 \"123456\""), &limits)
            .unwrap_err()
            .kind,
        ErrorKind::TextTooLong { bytes: 6, limit: 5 }
    );
    assert!(patch_bytes(&bytes("set 1 label=\"1234\""), &limits).is_ok());
    assert_eq!(
        patch_bytes(&bytes("set 1 label=\"12345\""), &limits)
            .unwrap_err()
            .kind,
        ErrorKind::ValueTooLong { bytes: 5, limit: 4 }
    );
    let mut t = base();
    let e = t
        .apply_patch_ops(&ops("set 1 label=\"12345\""), &limits)
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::ValueTooLong { bytes: 5, limit: 4 });
    let e = t
        .apply_patch_ops(&ops("text 2 \"123456\""), &limits)
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::TextTooLong { bytes: 6, limit: 5 });
}

#[test]
fn nodes_are_bounded_exactly_after_the_batch() {
    let add = "create 5 text\ninsert 3 1 5";
    let at = |n| Limits {
        max_nodes: n,
        ..Limits::default()
    };
    assert!(patch_bytes(&bytes(add), &at(5)).is_ok());
    let b = bytes(add);
    assert_eq!(
        patch_bytes(&b, &at(4)).unwrap_err(),
        Error {
            offset: b.len(),
            kind: ErrorKind::TooManyNodes { nodes: 5, limit: 4 }
        }
    );
    // Over the bound inside the batch, within it after.
    assert!(patch_bytes(&bytes(&format!("{add}\nremove 5")), &at(4)).is_ok());
}

#[test]
fn tree_bytes_are_bounded_exactly() {
    // The base holds "root", "hello" and "inner": 14 bytes.
    assert_eq!(base().string_bytes(), 14);
    let at = |n| Limits {
        max_tree_bytes: n,
        ..Limits::default()
    };
    assert!(patch_bytes(&bytes("text 2 \"hello!\""), &at(15)).is_ok());
    assert_eq!(
        patch_bytes(&bytes("text 2 \"hello!\""), &at(14))
            .unwrap_err()
            .kind,
        ErrorKind::TreeTooLarge {
            bytes: 15,
            limit: 14
        }
    );
    let t = patch("clear 1 key\nremove 3").unwrap();
    assert_eq!(t.string_bytes(), 5);
}

/// A chain of `n` boxes under the base's box 3.
fn chain(n: u32) -> String {
    let mut s = String::new();
    let mut parent = 3;
    for i in 0..n {
        let child = 100 + i;
        s.push_str(&format!("create {child} box\ninsert {parent} 0 {child}\n"));
        parent = child;
    }
    s
}

#[test]
fn depth_is_bounded_exactly() {
    // Box 3 is at depth 2; a chain of 6 under it reaches depth 8.
    let at = |n| Limits {
        max_depth: n,
        ..Limits::default()
    };
    assert!(patch_bytes(&bytes(&chain(6)), &at(8)).is_ok());
    let e = patch_bytes(&bytes(&chain(6)), &at(7)).unwrap_err();
    assert_eq!(
        e.kind,
        ErrorKind::TooDeep {
            node: id(105),
            limit: 7
        }
    );
    // Built bottom-up, detached, then attached: checked at the end.
    let mut s = String::new();
    for i in 0..6u32 {
        s.push_str(&format!("create {} box\n", 100 + i));
        if i > 0 {
            s.push_str(&format!("insert {} 0 {}\n", 100 + i, 99 + i));
        }
    }
    s.push_str("insert 3 0 105\n");
    assert!(patch_bytes(&bytes(&s), &at(8)).is_ok());
    let b = bytes(&s);
    let e = patch_bytes(&b, &at(7)).unwrap_err();
    assert_eq!(
        (e.offset, &e.kind),
        (
            b.len(),
            &ErrorKind::TooDeep {
                node: id(100),
                limit: 7
            }
        )
    );
    // Moving a deep subtree deeper.
    let t = patch_bytes(&bytes(&chain(5)), &at(8)).unwrap();
    let mut t2 = t.clone();
    let e = t2.apply_patch(&bytes("insert 104 0 3"), &at(8));
    assert_eq!(
        e.unwrap_err().kind,
        ErrorKind::Cycle {
            parent: id(104),
            child: id(3)
        }
    );
    let mut t3 = t.clone();
    let b = bytes("create 50 box\ninsert 104 0 50\ninsert 50 0 2");
    assert!(t3.apply_patch(&b, &at(9)).is_ok());
    let mut t4 = t;
    assert_eq!(
        t4.apply_patch(&b, &at(8)).unwrap_err().kind,
        ErrorKind::TooDeep {
            node: id(2),
            limit: 8
        }
    );
}

#[test]
fn an_insert_too_deep_is_refused_at_the_insert() {
    // The deepest node of a chain of 6 under box 3 (105) has 7 ancestors. Under a limit of 6,
    // an insert below it is refused at that insert, before the batch goes on.
    let at = |n| Limits {
        max_depth: n,
        ..Limits::default()
    };
    let mut t = patch_bytes(&bytes(&chain(6)), &at(8)).unwrap();
    let before = t.clone();
    let create = bytes("create 60 text");
    let b = bytes("create 60 text\ninsert 105 0 60\nremove 60");
    let e = t.apply_patch(&b, &at(6)).unwrap_err();
    assert_eq!(
        (e.offset, e.kind),
        (
            create.len(),
            ErrorKind::TooDeep {
                node: id(105),
                limit: 6
            }
        )
    );
    assert_eq!(t, before);
}

#[test]
fn depth_is_checked_per_subtree_when_a_patch_places_few() {
    // Many nodes and few placed subtrees: each placed subtree is walked, not the whole tree.
    let mut wide = String::from("create 1 box\nroot 1\ncreate 3 box\ninsert 1 0 3\n");
    for i in 0..100u32 {
        wide.push_str(&format!(
            "create {} text\ninsert 1 {} {}\n",
            1000 + i,
            i + 1,
            1000 + i
        ));
    }
    let limits = Limits {
        max_depth: 3,
        ..Limits::default()
    };
    let mut t = Tree::new();
    t.apply_snapshot(&bytes(&wide), &limits).unwrap();
    let ok = bytes("create 500 box\ninsert 3 0 500\ncreate 501 box\ninsert 3 1 501");
    assert!(t.clone().apply_patch(&ok, &limits).is_ok());
    // Box 500 at depth 3, its new child at depth 4.
    let b = bytes("create 500 box\ninsert 3 0 500\ncreate 501 text\ninsert 500 0 501");
    let before = t.clone();
    let e = t.apply_patch(&b, &limits).unwrap_err();
    assert_eq!(
        (e.offset, e.kind),
        (
            b.len(),
            ErrorKind::TooDeep {
                node: id(501),
                limit: 3
            }
        )
    );
    assert_eq!(t, before);
}

#[test]
fn the_decoder_refuses_on_its_own() {
    // Each of these is also refused when applied; `decode` must refuse them without a tree.
    let limits = Limits {
        max_text_bytes: 3,
        max_value_bytes: 2,
        ..Limits::default()
    };
    let refused = |b: &[u8]| decode(b, &limits).unwrap_err();
    let clear = encode(&[Op::Clear {
        id: id(1),
        tags: vec![19, 9],
    }]);
    assert_eq!(
        refused(&clear),
        Error {
            offset: 4,
            kind: ErrorKind::PropertiesOutOfOrder { tag: 9 }
        }
    );
    assert_eq!(
        refused(&bytes("text 2 \"abcd\"")),
        Error {
            offset: 3,
            kind: ErrorKind::TextTooLong { bytes: 4, limit: 3 }
        }
    );
    assert!(decode(&bytes("text 2 \"abc\""), &limits).is_ok());
    assert_eq!(
        refused(&bytes("set 1 key=\"abc\"")).kind,
        ErrorKind::ValueTooLong { bytes: 3, limit: 2 }
    );
    assert!(decode(&bytes("set 1 key=\"ab\""), &limits).is_ok());
    assert_eq!(
        refused(&[0x20, 0x00]),
        Error {
            offset: 0,
            kind: ErrorKind::UnknownRecord { tag: 32 }
        }
    );
}

#[test]
fn deep_and_long_inputs_never_recurse() {
    let limits = Limits {
        max_depth: 200_000,
        max_nodes: 200_000,
        max_ops: 500_000,
        ..Limits::default()
    };
    // A chain built bottom-up (each insert's parent is still detached, so every check is
    // short), then made the root: 100,000 levels.
    let n = 100_000u32;
    let mut chain: Vec<Op> = (1..=n).map(|i| Op::create(id(i), Element::Box)).collect();
    chain.extend((1..n).map(|i| Op::Insert {
        parent: id(i + 1),
        index: 0,
        child: id(i),
    }));
    chain.push(Op::Root { id: id(n) });
    let b = encode(&chain);
    let mut t = Tree::new();
    t.apply_snapshot(&b, &limits).unwrap();
    assert_eq!(t.len(), n as usize);
    assert_eq!(
        t.walk().last().map(|(i, _, d)| (i, d)),
        Some((id(1), n as usize))
    );
    assert_eq!(t.snapshot_ops().len(), 2 * n as usize);
    let desc = Desc::of_tree(&t).unwrap();
    // A nested description drops recursively (it is built by Rust code, not read from
    // input); the tree does not.
    std::mem::forget(desc);
    let mut emptied = t.clone();
    emptied
        .apply_patch(&encode(&[Op::Remove { id: id(n) }]), &limits)
        .unwrap();
    assert!(emptied.is_empty());
    drop(t);
}

// ---- the tree -------------------------------------------------------------------------------

#[test]
fn a_create_names_a_new_id_once_per_batch() {
    assert_eq!(kind(patch("create 2 box")), ErrorKind::IdInUse(id(2)));
    assert_eq!(
        kind(patch("create 9 box\ninsert 1 0 9\ncreate 9 box")),
        ErrorKind::IdInUse(id(9))
    );
    assert_eq!(
        kind(patch("remove 4\ncreate 4 text\ninsert 3 0 4")),
        ErrorKind::IdReused(id(4))
    );
    assert_eq!(
        kind(patch("create 9 box\nremove 9\ncreate 9 box\ninsert 1 0 9")),
        ErrorKind::IdReused(id(9))
    );
}

#[test]
fn operations_name_live_nodes() {
    for op in [
        "set 9 grow=true",
        "clear 9 grow",
        "text 9 \"x\"",
        "insert 9 0 2",
        "insert 1 0 9",
        "remove 9",
        "root 9",
    ] {
        assert_eq!(kind(patch(op)), ErrorKind::NoSuchNode(id(9)), "{op}");
    }
    assert_eq!(
        kind(patch("remove 3\nset 4 bold=true")),
        ErrorKind::NoSuchNode(id(4))
    );
}

#[test]
fn text_goes_on_text_nodes_and_children_under_boxes() {
    assert_eq!(kind(patch("text 3 \"x\"")), ErrorKind::NotText(id(3)));
    assert_eq!(kind(patch("insert 2 0 4")), ErrorKind::NotContainer(id(2)));
}

#[test]
fn an_insert_never_makes_a_cycle() {
    assert_eq!(
        kind(patch("insert 3 0 3")),
        ErrorKind::Cycle {
            parent: id(3),
            child: id(3)
        }
    );
    assert_eq!(
        kind(patch(
            "create 9 box\ncreate 10 box\ninsert 9 0 10\ninsert 10 0 9"
        )),
        ErrorKind::Cycle {
            parent: id(10),
            child: id(9)
        }
    );
    assert_eq!(kind(patch("insert 3 0 1")), ErrorKind::RootAsChild(id(1)));
}

#[test]
fn the_root_has_no_parent() {
    assert_eq!(kind(patch("root 3")), ErrorKind::HasParent(id(3)));
    // A new root, the old one moved under it.
    let t = patch("create 9 box\nroot 9\ninsert 9 0 1").unwrap();
    assert_eq!(t.root(), Some(id(9)));
    assert_eq!(t.get(id(1)).unwrap().parent(), Some(id(9)));
}

#[test]
fn an_insert_index_is_within_the_children() {
    assert!(patch("create 9 text\ninsert 1 2 9").is_ok());
    assert_eq!(
        kind(patch("create 9 text\ninsert 1 3 9")),
        ErrorKind::IndexOutOfRange {
            parent: id(1),
            index: 3,
            len: 2
        }
    );
    // A move counts the children after taking the child out.
    let t = patch("insert 1 1 2").unwrap();
    assert_eq!(t.get(id(1)).unwrap().children(), [id(3), id(2)]);
    assert_eq!(
        kind(patch("insert 1 2 2")),
        ErrorKind::IndexOutOfRange {
            parent: id(1),
            index: 2,
            len: 1
        }
    );
}

#[test]
fn every_node_is_in_the_tree_after_a_batch() {
    let b = bytes("create 9 box");
    assert_eq!(
        patch_bytes(&b, &Limits::default()).unwrap_err(),
        Error {
            offset: b.len(),
            kind: ErrorKind::Unattached(id(9))
        }
    );
    assert_eq!(
        kind(patch("create 9 box\nroot 9")),
        ErrorKind::Unattached(id(1))
    );
    assert!(patch("create 9 box\nroot 9\nremove 1").is_ok());
    let t = patch("remove 1").unwrap();
    assert!(t.is_empty() && t.root().is_none());
    assert_eq!(t.dump(), "");
}

#[test]
fn of_the_nodes_left_outside_the_tree_the_smallest_is_named() {
    // Made in no order of their ids, the smallest neither first nor last, and so many that it is
    // not come upon by chance.
    let left = (0..256).map(|n| 100 + (n * 37 + 5) % 256);
    let batch: Vec<String> = left.map(|n| format!("create {n} box")).collect();
    assert_eq!(
        kind(patch(&batch.join("\n"))),
        ErrorKind::Unattached(id(100))
    );
}

#[test]
fn moves_keep_ids_within_and_across_parents() {
    let t = patch("insert 3 0 2\ninsert 1 0 4").unwrap();
    assert_eq!(
        t.dump(),
        "1 box key=\"root\" flow=column\n  4 text \"inner\"\n  3 box\n    2 text \"hello\"\n"
    );
}

#[test]
fn a_refused_batch_leaves_the_tree_as_it_was() {
    // Every kind of change, then a refusal at the end.
    let all = "set 1 gap=4px bold=true\nclear 1 key\ntext 2 \"changed\"\ncreate 9 box\ninsert 1 0 9\ninsert 9 0 4\nremove 3\ncreate 10 box\nroot 10\ninsert 10 0 1\n";
    if let Err(e) = patch(all) {
        panic!("{e}");
    }
    for tail in [
        "create 11 box",
        "text 1 \"x\"",
        "remove 99",
        "insert 9 0 10",
    ] {
        patch(&format!("{all}{tail}")).unwrap_err();
    }
    // A refused snapshot keeps the previous tree.
    let mut t = base();
    let before = t.clone();
    assert!(
        t.apply_snapshot(&bytes("create 1 box\ncreate 2 box"), &Limits::default())
            .is_err()
    );
    assert_eq!(t, before);
    assert!(
        t.apply_snapshot_ops(
            &ops("create 1 box\nroot 1\nremove 1\ncreate 1 box\nroot 1"),
            &Limits::default()
        )
        .is_err()
    );
    assert_eq!(t, before);
}

#[test]
fn a_snapshot_starts_from_empty() {
    let mut t = base();
    t.apply_snapshot(&bytes("create 7 text\nroot 7"), &Limits::default())
        .unwrap();
    assert_eq!(t.dump(), "7 text \"\"\n");
    // The same bytes as a patch on the base tree are refused (box 1 would be left out).
    assert_eq!(
        kind(patch("create 7 text\nroot 7")),
        ErrorKind::Unattached(id(1))
    );
}

#[test]
fn unknown_elements_keep_their_fallback_and_content() {
    let t = patch(
        "create 9 ?1040 fallback=box\ninsert 1 0 9\ncreate 10 text\ninsert 9 0 10\n\
         create 11 ?1042 fallback=text\ntext 11 \"as text\"\ninsert 1 0 11\n\
         create 12 ?44\ninsert 1 0 12\ncreate 13 ?46 fallback=?48\ninsert 12 0 13",
    )
    .unwrap();
    let n = |i| t.get(id(i)).unwrap();
    assert_eq!(
        n(9).kind(),
        NodeKind::Unknown {
            tag: 1040,
            fallback: 1
        }
    );
    assert_eq!(n(9).kind().drawn(), Some(Element::Box));
    assert_eq!(n(9).children(), [id(10)]);
    assert_eq!(n(11).kind().drawn(), Some(Element::Text));
    assert_eq!(n(11).text(), Some("as text"));
    assert_eq!(n(12).kind().drawn(), None, "draw the children");
    assert!(matches!(n(13).content(), NodeContent::Children(_)));
    // A known element drops its fallback.
    let t = patch("create 9 text fallback=box\ninsert 1 0 9").unwrap();
    assert_eq!(t.get(id(9)).unwrap().kind(), NodeKind::Known(Element::Text));
    assert_eq!(
        kind(patch(
            "create 9 ?1040 fallback=text\ninsert 9 0 2\ninsert 1 0 9"
        )),
        ErrorKind::NotContainer(id(9))
    );
}

#[test]
fn a_snapshot_has_one_encoding() {
    let t = base();
    let b = t.snapshot();
    let mut again = Tree::new();
    again.apply_snapshot(&b, &Limits::default()).unwrap();
    assert_eq!(again, t);
    assert_eq!(again.snapshot(), b);
    // The base was built in the canonical order already.
    assert_eq!(
        b,
        bytes(
            "create 1 box\nset 1 key=\"root\" flow=column\nroot 1\ncreate 2 text\ntext 2 \"hello\"\n\
             insert 1 0 2\ncreate 3 box\ninsert 1 1 3\ncreate 4 text\ntext 4 \"inner\"\ninsert 3 0 4"
        )
    );
}

// ---- values and the text form ---------------------------------------------------------------

#[test]
fn ops_read_back_from_their_text() {
    let text = "create 1 box\ncreate 2 ?1040 fallback=text\nset 1 key=\"a \\\"b\\\"\" role=alert clickable=false flow=row padding_top=0.5px background=#11223344 ?1001=x\"00ff\"\nclear 1 flow ?1001\ntext 2 \"x\\ny\"\ninsert 1 0 2\nremove 2\nroot 1\n?33 x\"\"";
    let parsed = ops(text);
    let shown: Vec<String> = parsed.iter().map(ToString::to_string).collect();
    assert_eq!(shown.join("\n"), text);
    for bad in [
        "create 0 box",
        "create 1 ?1",
        "set 1 gap=8",
        "set 1 gap=08px",
        "set 1 background=#FFFFFFFF",
        "insert 1 01 2",
        "?2 x\"\"",
        "text 1 \"open",
        "set 1 role=link",
    ] {
        assert!(Op::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn props_hold_one_typed_value_each() {
    let p = Props::try_from_entries([
        (Prop::Role, Value::Role(Role::Button)),
        (Prop::Flow, Value::Flow(Flow::Row)),
        (
            Prop::Background,
            Value::Color(Color::from_rgba(0xff00_00ff)),
        ),
    ])
    .unwrap();
    assert_eq!(p.role(), Some(Role::Button));
    assert_eq!(p.background().map(Color::rgba), Some(0xff00_00ff));
    assert!(Props::try_from_entries([(Prop::Flow, Value::Bool(true))]).is_err());
    let mut t = base();
    let e = t
        .apply_patch_ops(
            &[Op::Set {
                id: id(1),
                props: vec![PropEntry::Value(Prop::Gap, Value::Bool(true))],
            }],
            &Limits::default(),
        )
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::BadValue { prop: Prop::Gap });
    assert_eq!(box_props("h_flex", &["gap_2"]).len(), 3);
}

// ---- events ---------------------------------------------------------------------------------

#[test]
fn events_round_trip_and_unknown_ones_skip_by_their_tag() {
    let events = vec![
        Event::Click { node: id(5) },
        Event::Unknown {
            tag: 1001,
            node: id(300),
            payload: vec![1, 2],
        },
    ];
    let b = encode_events(&events);
    assert_eq!(
        b,
        [0x01, 0x01, 0x05, 0xe9, 0x07, 0x04, 0xac, 0x02, 0x01, 0x02]
    );
    assert_eq!(decode_events(&b, &Limits::default()).unwrap(), events);
    let e = decode_events(&[0x02, 0x01, 0x05], &Limits::default()).unwrap_err();
    assert_eq!(
        e,
        Error {
            offset: 0,
            kind: ErrorKind::UnknownRecord { tag: 2 }
        }
    );
    let e = decode_events(&[0x01, 0x02, 0x05, 0x00], &Limits::default()).unwrap_err();
    assert_eq!(
        e,
        Error {
            offset: 3,
            kind: ErrorKind::TrailingBytes
        }
    );
    let e = decode_events(&[0x01, 0x01, 0x00], &Limits::default()).unwrap_err();
    assert_eq!(
        e,
        Error {
            offset: 2,
            kind: ErrorKind::ZeroId
        }
    );
    let e = decode_events(&[0x01, 0x05, 0x05], &Limits::default()).unwrap_err();
    assert_eq!(e.kind, ErrorKind::LengthPastEnd { length: 5 });
    let at = Limits {
        max_batch_bytes: 2,
        ..Limits::default()
    };
    assert_eq!(
        decode_events(&b, &at).unwrap_err().kind,
        ErrorKind::BatchTooLarge {
            bytes: 10,
            limit: 2
        }
    );
}

#[test]
fn a_payload_of_several_batches_is_read_by_their_lengths() {
    use rweb_view::{batches, encode_sized};
    let texts = ["create 1 box\nroot 1", "", "remove 7"];
    let mut payload = Vec::new();
    for t in texts {
        encode_sized(&parse_ops(t).unwrap(), &mut payload);
    }
    let read: Vec<_> = batches(&payload).map(Result::unwrap).collect();
    let bytes = texts.map(|t| encode(&parse_ops(t).unwrap()));
    // Each with where it starts: after its length, one byte here.
    let mut at = 0;
    let want = bytes.each_ref().map(|b| {
        let start = at + 1;
        at = start + b.len();
        (start, &b[..])
    });
    assert_eq!(read, want);
    assert_eq!(batches(&[]).count(), 0);
    // A length that goes past the end is the last there is.
    let cut = &payload[..payload.len() - 1];
    let read: Vec<_> = batches(cut).collect();
    assert_eq!(read.len(), 3);
    assert!(matches!(
        read[2],
        Err(Error {
            kind: ErrorKind::LengthPastEnd { .. },
            ..
        })
    ));
}
