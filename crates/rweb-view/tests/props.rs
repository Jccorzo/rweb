//! Property tests: bytes round trip, hostile bytes never panic and never change a tree on
//! refusal, produced batches rebuild every render exactly, ids are never reused, producing is
//! deterministic, and every limit holds exactly at its boundary.

use std::collections::BTreeSet;

use proptest::prelude::*;
use rweb_view::url::Url;
use rweb_view::vocab::{
    Align, Cursor, Flow, Justify, Report, Role, ScrollAxis, Side, SideAlign, TextAlign, Unit,
};
use rweb_view::{
    BatchKind, Color, Desc, DescContent, Element, ErrorKind, Length, Limits, NodeId, NodeKind, Op,
    Prop, PropEntry, Props, Tree, Value, ValueType, decode, encode,
};

fn config() -> ProptestConfig {
    ProptestConfig {
        cases: 96,
        ..ProptestConfig::default()
    }
}

// ---- strategies -----------------------------------------------------------------------------

fn node_id() -> impl Strategy<Value = NodeId> {
    prop_oneof![1u32..40, 1u32..=u32::MAX].prop_map(|n| NodeId::new(n).unwrap())
}

fn length() -> impl Strategy<Value = Length> {
    prop_oneof![
        (0u16..64).prop_map(Length::whole_px),
        (0.0f32..1e6).prop_map(|v| Length::px(v).unwrap()),
        Just(Length::px(f32::MAX).unwrap()),
    ]
}

fn url() -> impl Strategy<Value = Url> {
    prop::sample::select(vec!["/", "/orders/1?a=b#c", "x", "https://shop.test/%20"])
        .prop_map(|u| Url::new(u).unwrap())
}

fn value_of(ty: ValueType) -> BoxedStrategy<Value> {
    match ty {
        ValueType::Bool => any::<bool>().prop_map(Value::Bool).boxed(),
        ValueType::Length => length().prop_map(Value::Length).boxed(),
        ValueType::Color => any::<u32>()
            .prop_map(|c| Value::Color(Color::from_rgba(c)))
            .boxed(),
        ValueType::String => ".{0,12}".prop_map(Value::String).boxed(),
        ValueType::Flow => prop::sample::select(Flow::ALL.to_vec())
            .prop_map(Value::Flow)
            .boxed(),
        ValueType::Align => prop::sample::select(Align::ALL.to_vec())
            .prop_map(Value::Align)
            .boxed(),
        ValueType::Justify => prop::sample::select(Justify::ALL.to_vec())
            .prop_map(Value::Justify)
            .boxed(),
        ValueType::Cursor => prop::sample::select(Cursor::ALL.to_vec())
            .prop_map(Value::Cursor)
            .boxed(),
        ValueType::Role => prop::sample::select(Role::ALL.to_vec())
            .prop_map(Value::Role)
            .boxed(),
        ValueType::Report => prop::sample::select(Report::ALL.to_vec())
            .prop_map(Value::Report)
            .boxed(),
        ValueType::Count => any::<u32>().prop_map(Value::Count).boxed(),
        ValueType::Url => url().prop_map(Value::Url).boxed(),
        ValueType::ScrollAxis => prop::sample::select(ScrollAxis::ALL.to_vec())
            .prop_map(Value::ScrollAxis)
            .boxed(),
        ValueType::Side => prop::sample::select(Side::ALL.to_vec())
            .prop_map(Value::Side)
            .boxed(),
        ValueType::SideAlign => prop::sample::select(SideAlign::ALL.to_vec())
            .prop_map(Value::SideAlign)
            .boxed(),
        ValueType::TextAlign => prop::sample::select(TextAlign::ALL.to_vec())
            .prop_map(Value::TextAlign)
            .boxed(),
    }
}

/// A property entry: a known value, a known property with a value from a later vocabulary,
/// or an unknown skippable property.
fn entry() -> impl Strategy<Value = PropEntry> {
    let known = prop::sample::select(Prop::ALL.to_vec())
        .prop_flat_map(|p| value_of(p.ty()).prop_map(move |v| PropEntry::Value(p, v)));
    let later_value = prop_oneof![
        (100u32..1000).prop_map(|code| {
            let mut payload = Vec::new();
            let mut v = code;
            while v >= 0x80 {
                payload.push((v as u8 & 0x7f) | 0x80);
                v >>= 7;
            }
            payload.push(v as u8);
            PropEntry::Raw {
                tag: Prop::Flow.tag(),
                payload,
            }
        }),
        (1u8..=255, 0u16..100).prop_map(|(unit, v)| {
            let mut payload = vec![unit];
            payload.extend_from_slice(&f32::from(v).to_le_bytes());
            PropEntry::Raw {
                tag: Prop::Gap.tag(),
                payload,
            }
        }),
    ];
    let unknown =
        (500u32..5000, prop::collection::vec(any::<u8>(), 0..6)).prop_map(|(t, payload)| {
            PropEntry::Raw {
                tag: 2 * t + 1,
                payload,
            }
        });
    prop_oneof![4 => known, 1 => later_value, 1 => unknown]
}

fn ascending_entries() -> impl Strategy<Value = Vec<PropEntry>> {
    prop::collection::vec(entry(), 0..6).prop_map(|mut v| {
        v.sort_by_key(PropEntry::tag);
        v.dedup_by_key(|e| e.tag());
        v
    })
}

fn any_op() -> impl Strategy<Value = Op> {
    prop_oneof![
        (node_id(), 1u32..=u32::MAX, any::<u32>()).prop_map(|(id, element, fallback)| {
            Op::Create {
                id,
                element,
                fallback,
            }
        }),
        (node_id(), ascending_entries()).prop_map(|(id, props)| Op::Set { id, props }),
        (
            node_id(),
            prop::collection::btree_set(
                prop_oneof![
                    prop::sample::select(Prop::ALL.to_vec()).prop_map(Prop::tag),
                    (24u32..5000).prop_map(|t| 2 * t + 1)
                ],
                0..5
            )
        )
            .prop_map(|(id, tags)| Op::Clear {
                id,
                tags: tags.into_iter().collect()
            }),
        (node_id(), ".{0,20}").prop_map(|(id, text)| Op::Text { id, text }),
        (node_id(), any::<u32>(), node_id()).prop_map(|(parent, index, child)| Op::Insert {
            parent,
            index,
            child
        }),
        node_id().prop_map(|id| Op::Remove { id }),
        node_id().prop_map(|id| Op::Root { id }),
        (0u32..1_000_000, prop::collection::vec(any::<u8>(), 0..8)).prop_map(|(t, payload)| {
            Op::Unknown {
                tag: 2 * t + 1,
                payload,
            }
        }),
    ]
}

/// Properties from a small set, so renders often agree and keys often collide.
fn props() -> impl Strategy<Value = Props> {
    (
        prop::option::of(prop::sample::select(vec!["a", "b", "c", "d"])),
        prop::option::of(prop::sample::select(Flow::ALL.to_vec())),
        prop::option::of(prop::sample::select(vec![4u16, 8])),
        prop::option::of(any::<bool>()),
        prop::option::of(prop::sample::select(vec![0xff00_00ffu32, 0x0000_ffff])),
        prop::option::of("[a-z ]{0,6}"),
    )
        .prop_map(|(key, flow, gap, bold, bg, label)| {
            let mut p = Props::new();
            if let Some(k) = key {
                p.set_key(k);
            }
            if let Some(f) = flow {
                p.set_flow(f);
            }
            if let Some(g) = gap {
                p.set_gap(Length::whole_px(g));
            }
            if let Some(b) = bold {
                p.set_bold(b);
            }
            if let Some(c) = bg {
                p.set_background(Color::from_rgba(c));
            }
            if let Some(l) = label {
                p.set_label(l);
            }
            p
        })
}

fn known(element: Element, props: Props, content: DescContent) -> Desc {
    Desc {
        kind: NodeKind::Known(element),
        props,
        content,
    }
}

/// A paragraph or heading and its runs.
fn flowing() -> impl Strategy<Value = Desc> {
    let run = (
        prop::sample::select(vec![
            Element::Text,
            Element::Strong,
            Element::Emphasis,
            Element::Code,
            Element::Link,
        ]),
        url(),
        prop::sample::select(vec!["", "a ", "word"]),
    )
        .prop_map(|(e, to, text)| {
            let mut p = Props::new();
            if e == Element::Link {
                p.set_href(to);
            }
            known(e, p, DescContent::Text(text.into()))
        });
    (
        props(),
        prop::option::of(1u32..=6),
        prop::collection::vec(run, 0..5),
    )
        .prop_map(|(mut p, level, runs)| {
            let element = match level {
                Some(level) => {
                    p.set_heading_level(level);
                    Element::Heading
                }
                None => Element::Paragraph,
            };
            known(element, p, DescContent::Children(runs))
        })
}

fn image() -> impl Strategy<Value = Desc> {
    (props(), url(), 1u32..=8192).prop_map(|(mut p, src, side)| {
        p.set_src(src);
        p.set_image_width(side);
        p.set_image_height(8193 - side);
        known(Element::Image, p, DescContent::Text("a drawing".into()))
    })
}

/// A list that holds some of its rows, and says so when they are not all.
fn list() -> impl Strategy<Value = Desc> {
    let row = (props(), 0u32..12, prop::sample::select(vec!["", "a", "b"]));
    (props(), 12u32..14, prop::collection::vec(row, 0..14)).prop_map(|(mut p, total, rows)| {
        let mut held = std::collections::BTreeMap::new();
        for (mut row, index, text) in rows {
            row.set_row_index(index);
            let text = Desc::text(text);
            held.insert(
                index,
                known(Element::Row, row, DescContent::Children(vec![text])),
            );
        }
        p.set_total_rows(total);
        p.set_row_height(20);
        let mut children: Vec<Desc> = held.into_values().collect();
        if children.len() < total as usize {
            let rest = DescContent::Children(vec![Desc::text("more")]);
            children.push(known(Element::ListRest, Props::new(), rest));
        }
        known(Element::List, p, DescContent::Children(children))
    })
}

fn desc() -> impl Strategy<Value = Desc> {
    let text = (
        prop::option::of(prop::sample::select(vec!["a", "b", "t"])),
        prop::sample::select(vec!["", "x", "yes", "no", "héllo"]),
    )
        .prop_map(|(key, t)| {
            let mut d = Desc::text(t);
            if let Some(k) = key {
                d.props.set_key(k);
            }
            d
        });
    let leaf = prop_oneof![
        4 => text,
        4 => props().prop_map(|p| Desc::boxed(p, Vec::new())),
        1 => flowing(),
        1 => image(),
        1 => (props(), url(), image()).prop_map(|(mut p, to, inside)| {
            p.set_href(to);
            known(Element::LinkBox, p, DescContent::Children(vec![inside]))
        }),
        1 => list(),
    ];
    leaf.prop_recursive(4, 48, 6, |inner| {
        let element = prop::sample::select(vec![Element::Box, Element::Box, Element::Scroll]);
        (element, props(), prop::collection::vec(inner, 0..6))
            .prop_map(|(e, p, c)| known(e, p, DescContent::Children(c)))
    })
}

// ---- helpers --------------------------------------------------------------------------------

/// The tree's invariants, read through its public surface.
fn check_tree(t: &Tree, limits: &Limits) {
    let walked: Vec<_> = t.walk().collect();
    assert_eq!(
        walked.len(),
        t.len(),
        "every node is reachable from the root"
    );
    assert!(t.len() <= limits.max_nodes);
    let mut bytes = 0;
    for (id, node, depth) in &walked {
        assert!(*depth <= limits.max_depth);
        if Some(*id) == t.root() {
            assert_eq!(node.parent(), None);
        }
        for c in node.children() {
            assert_eq!(t.get(*c).and_then(|n| n.parent()), Some(*id));
        }
        bytes += node.props().string_bytes() + node.text().map_or(0, str::len);
    }
    assert_eq!(bytes, t.string_bytes());
    assert!(bytes <= limits.max_tree_bytes);
}

fn count(d: &Desc) -> (usize, usize, usize, usize, usize) {
    // nodes, depth, string bytes, longest text, longest string value
    let mut stack = vec![(d, 1)];
    let (mut nodes, mut depth, mut bytes, mut text, mut value) = (0, 0, 0, 0, 0);
    while let Some((d, k)) = stack.pop() {
        nodes += 1;
        depth = depth.max(k);
        bytes += d.props.string_bytes();
        for (_, v) in d.props.iter() {
            if let Value::String(s) = v {
                value = value.max(s.len());
            }
        }
        if let rweb_view::DescContent::Text(t) = &d.content {
            bytes += t.len();
            text = text.max(t.len());
        }
        stack.extend(d.children().iter().map(|c| (c, k + 1)));
    }
    (nodes, depth, bytes, text, value)
}

fn apply(t: &mut Tree, kind: BatchKind, bytes: &[u8], limits: &Limits) -> Result<(), ErrorKind> {
    match kind {
        BatchKind::Snapshot => t.apply_snapshot(bytes, limits),
        BatchKind::Patch => t.apply_patch(bytes, limits),
    }
    .map(|_| ())
    .map_err(|e| e.kind)
}

// ---- properties -----------------------------------------------------------------------------

proptest! {
    #![proptest_config(config())]

    #[test]
    fn encode_then_decode_is_the_identity(ops in prop::collection::vec(any_op(), 0..24)) {
        let bytes = encode(&ops);
        prop_assert_eq!(bytes.len(), ops.iter().map(Op::encoded_len).sum::<usize>());
        let decoded = decode(&bytes, &Limits::default()).unwrap();
        prop_assert_eq!(&decoded, &ops);
        prop_assert_eq!(encode(&decoded), bytes);
        // And the text form reads back.
        for op in &ops {
            prop_assert_eq!(&Op::parse(&op.to_string()).unwrap(), op);
        }
    }

    #[test]
    fn arbitrary_bytes_never_panic_or_change_a_tree_they_break(
        start in desc(),
        bytes in prop::collection::vec(any::<u8>(), 0..64),
    ) {
        let limits = Limits::default();
        let _ = decode(&bytes, &limits);
        let _ = rweb_view::decode_events(&bytes, &limits);
        let mut p = rweb_view::Producer::new(limits);
        p.render(&start).unwrap();
        let mut t = p.tree().clone();
        match t.apply_patch(&bytes, &limits) {
            Ok(_) => check_tree(&t, &limits),
            Err(_) => prop_assert_eq!(&t, p.tree()),
        }
        let mut fresh = p.tree().clone();
        match fresh.apply_snapshot(&bytes, &limits) {
            Ok(_) => check_tree(&fresh, &limits),
            Err(_) => prop_assert_eq!(&fresh, p.tree()),
        }
    }

    #[test]
    fn mutated_batches_never_panic_or_change_a_tree_they_break(
        a in desc(),
        b in desc(),
        cuts in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>(), 0u8..4), 1..4),
    ) {
        let limits = Limits::default();
        let mut p = rweb_view::Producer::new(limits);
        p.render(&a).unwrap();
        let before = p.tree().clone();
        let mut bytes = p.render(&b).unwrap().encode();
        for (at, byte, how) in cuts {
            if bytes.is_empty() {
                bytes.push(byte);
                continue;
            }
            let i = at.index(bytes.len());
            match how {
                0 => bytes[i] ^= byte | 1,
                1 => bytes.insert(i, byte),
                2 => { bytes.remove(i); }
                _ => bytes.truncate(i),
            }
        }
        let mut t = before.clone();
        match t.apply_patch(&bytes, &limits) {
            Ok(_) => check_tree(&t, &limits),
            Err(_) => prop_assert_eq!(&t, &before),
        }
    }

    #[test]
    fn produced_batches_rebuild_every_render_and_never_reuse_ids(
        renders in prop::collection::vec(desc(), 1..7),
    ) {
        let limits = Limits::default();
        let mut p = rweb_view::Producer::new(limits);
        let mut twin = rweb_view::Producer::new(limits);
        let mut reader = Tree::new();
        let mut ids = BTreeSet::new();
        for (i, d) in renders.iter().enumerate() {
            let out = p.render(d).unwrap();
            prop_assert_eq!(out.kind, if i == 0 { BatchKind::Snapshot } else { BatchKind::Patch });
            for op in &out.ops {
                if let Op::Create { id, .. } = op {
                    prop_assert!(ids.insert(*id), "id {} reused", id);
                }
            }
            let bytes = out.encode();
            prop_assert_eq!(&twin.render(d).unwrap().encode(), &bytes, "deterministic");
            apply(&mut reader, out.kind, &bytes, &limits).unwrap();
            prop_assert_eq!(&reader, p.tree());
            prop_assert_eq!(Desc::of_tree(&reader), Some(d.clone()));
            check_tree(&reader, &limits);
            let again = p.render(d).unwrap();
            prop_assert!(again.kind == BatchKind::Patch && again.is_empty(), "{:?}", again.ops);
            twin.render(d).unwrap();
        }
    }

    #[test]
    fn a_first_render_is_the_canonical_snapshot(d in desc()) {
        let mut a = rweb_view::Producer::new(Limits::default());
        let mut b = rweb_view::Producer::new(Limits::default());
        let first = a.render(&d).unwrap();
        prop_assert_eq!(&first, &b.render(&d).unwrap());
        prop_assert_eq!(&first.ops, &a.tree().snapshot_ops());
        // Ids are assigned in document order from 1.
        let order: Vec<u32> = a.tree().walk().map(|(id, _, _)| id.get()).collect();
        prop_assert_eq!(order, (1..=a.tree().len() as u32).collect::<Vec<_>>());
    }

    #[test]
    fn limits_hold_exactly_at_the_boundary(d in desc()) {
        let (nodes, depth, bytes, text, value) = count(&d);
        let mut p = rweb_view::Producer::new(Limits::default());
        let out = p.render(&d).unwrap();
        let b = out.encode();
        let at = |f: &dyn Fn(&mut Limits)| {
            let mut l = Limits::default();
            f(&mut l);
            l
        };
        let snapshot = |l: Limits| {
            let mut t = Tree::new();
            let r = t.apply_snapshot(&b, &l).map(|_| ()).map_err(|e| e.kind);
            if r.is_err() {
                assert!(t.is_empty());
            }
            r
        };
        let cases: Vec<(Limits, Limits, ErrorKind)> = vec![
            (
                at(&|l| l.max_nodes = nodes),
                at(&|l| l.max_nodes = nodes - 1),
                ErrorKind::TooManyNodes { nodes, limit: nodes - 1 },
            ),
            (
                at(&|l| l.max_ops = out.ops.len()),
                at(&|l| l.max_ops = out.ops.len() - 1),
                ErrorKind::TooManyOps { limit: out.ops.len() - 1 },
            ),
            (
                at(&|l| l.max_batch_bytes = b.len()),
                at(&|l| l.max_batch_bytes = b.len() - 1),
                ErrorKind::BatchTooLarge { bytes: b.len(), limit: b.len() - 1 },
            ),
        ];
        for (ok, refused, kind) in cases {
            prop_assert_eq!(snapshot(ok), Ok(()));
            prop_assert_eq!(snapshot(refused), Err(kind.clone()));
            prop_assert!(matches!(
                rweb_view::Producer::new(refused).render(&d),
                Err(rweb_view::ProduceError::Refused(_))
            ));
        }
        prop_assert_eq!(snapshot(at(&|l| l.max_depth = depth)), Ok(()));
        let too_deep = matches!(
            snapshot(at(&|l| l.max_depth = depth - 1)),
            Err(ErrorKind::TooDeep { limit, .. }) if limit == depth - 1
        );
        prop_assert!(too_deep);
        if bytes > 0 {
            prop_assert_eq!(snapshot(at(&|l| l.max_tree_bytes = bytes)), Ok(()));
            prop_assert_eq!(
                snapshot(at(&|l| l.max_tree_bytes = bytes - 1)),
                Err(ErrorKind::TreeTooLarge { bytes, limit: bytes - 1 })
            );
        }
        if text > 0 {
            prop_assert_eq!(snapshot(at(&|l| l.max_text_bytes = text)), Ok(()));
            prop_assert_eq!(
                snapshot(at(&|l| l.max_text_bytes = text - 1)),
                Err(ErrorKind::TextTooLong { bytes: text, limit: text - 1 })
            );
        }
        if value > 0 {
            prop_assert_eq!(snapshot(at(&|l| l.max_value_bytes = value)), Ok(()));
            prop_assert_eq!(
                snapshot(at(&|l| l.max_value_bytes = value - 1)),
                Err(ErrorKind::ValueTooLong { bytes: value, limit: value - 1 })
            );
        }
    }
}

#[test]
fn units_and_elements_cover_today_only() {
    assert_eq!(Unit::ALL, [Unit::Px]);
    assert_eq!(
        Element::ALL,
        [
            Element::Box,
            Element::Text,
            Element::Form,
            Element::Button,
            Element::TextInput,
            Element::TextArea,
            Element::Checkbox,
            Element::Switch,
            Element::RadioGroup,
            Element::Select,
            Element::Option,
            Element::Paragraph,
            Element::Heading,
            Element::Strong,
            Element::Emphasis,
            Element::Code,
            Element::Link,
            Element::Image,
            Element::LinkBox,
            Element::Disclosure,
            Element::Scroll,
            Element::List,
            Element::Row,
            Element::ListRest,
            Element::Dialog,
            Element::Popover,
            Element::Menu,
            Element::Article,
            Element::ItemList,
            Element::Item,
            Element::Quote,
            Element::CodeBlock,
            Element::Table,
            Element::TableRow,
            Element::TableCell,
            Element::Rule,
            Element::Figure,
            Element::Picture,
            Element::Struck,
        ]
    );
}
