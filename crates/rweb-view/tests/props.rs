//! Property tests: bytes round trip, hostile bytes never panic and never change a tree on
//! refusal, produced batches rebuild every render exactly, ids are never reused, producing is
//! deterministic, and every limit holds exactly at its boundary.

use std::collections::BTreeSet;

use proptest::prelude::*;
use rweb_view::template::{HoleType, PropSlot, TemplateNode, TextSlot};
use rweb_view::url::Url;
use rweb_view::vocab::{
    Align, Cursor, Flow, Justify, NEEDED_LEVEL, Report, Role, ScrollAxis, Side, SideAlign,
    TextAlign, Unit,
};
use rweb_view::{
    Attach, BatchKind, Color, Controls, Desc, DescContent, Element, ErrorKind, HoleValue, Length,
    Limits, NodeId, NodeKind, Op, Producer, Prop, PropEntry, Props, Template, TemplateId,
    TemplateUse, Tree, Value, ValueType, decode, encode, html, template,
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
        (template_id(), template()).prop_map(|(id, template)| Op::Template { id, template }),
        template_use().prop_map(Op::from),
    ]
}

fn template_id() -> impl Strategy<Value = TemplateId> {
    prop_oneof![1u32..4, 1u32..=u32::MAX].prop_map(|n| TemplateId::new(n).unwrap())
}

/// Any template: its nodes at any depth they may be at, with any property, known or not, and any
/// of what it has a hole, some of them one hole in several places.
fn template() -> impl Strategy<Value = Template> {
    let node = (
        any::<prop::sample::Index>(),
        (1u32..=u32::MAX, any::<u32>()),
        prop::option::of(".{0,8}"),
        ascending_entries(),
        prop::collection::vec(prop::option::of(any::<bool>()), 7),
    );
    prop::collection::vec(node, 1..8).prop_map(|nodes| {
        let mut holes: Vec<Option<HoleType>> = Vec::new();
        // A new hole, or the last one if it may be here too.
        let mut hole = |new: Option<bool>, ty: Option<HoleType>| {
            let last = holes.last().copied();
            if new? || last != Some(ty) {
                holes.push(ty);
            }
            u32::try_from(holes.len()).ok()
        };
        let mut deepest = 0;
        let nodes = nodes
            .into_iter()
            .map(|(at, (element, fallback), text, props, new)| {
                let depth = if deepest == 0 {
                    0
                } else {
                    1 + at.index(deepest)
                };
                deepest = depth + 1;
                TemplateNode {
                    depth: u32::try_from(depth).unwrap(),
                    element,
                    fallback,
                    text: text.map(|text| match hole(new[6], Some(HoleType::String)) {
                        Some(hole) => TextSlot::Hole(hole),
                        None => TextSlot::Fixed(text),
                    }),
                    props: props
                        .into_iter()
                        .zip(new)
                        .map(|(p, new)| {
                            let ty = Prop::from_tag(p.tag()).map(|p| HoleType::of(p.ty()));
                            match hole(new, ty) {
                                Some(hole) => PropSlot::Hole { tag: p.tag(), hole },
                                None => PropSlot::Fixed(p),
                            }
                        })
                        .collect(),
                }
            });
        Template::new(nodes.collect()).unwrap()
    })
}

fn hole_value() -> impl Strategy<Value = HoleValue> {
    let known = prop::sample::select(Prop::ALL.to_vec())
        .prop_flat_map(|p| value_of(p.ty()).prop_map(|v| HoleValue::from(&v)));
    let later_length = (1u8..=255, 0u16..100).prop_map(|(unit, v)| {
        let [a, b, c, d] = f32::from(v).to_le_bytes();
        HoleValue::LaterLength([unit, a, b, c, d])
    });
    prop_oneof![
        8 => known,
        1 => later_length,
        1 => any::<u32>().prop_map(HoleValue::Enum),
    ]
}

fn template_use() -> impl Strategy<Value = TemplateUse> {
    let attach = prop_oneof![
        1 => Just(Attach::Root),
        3 => (node_id(), any::<u32>()).prop_map(|(parent, index)| Attach::Under { parent, index }),
    ];
    let values = prop::collection::vec(hole_value(), 0..8);
    (template_id(), node_id(), attach, values).prop_map(|(template, first, attach, values)| {
        TemplateUse {
            template,
            first,
            attach,
            values,
        }
    })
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

/// A form with one of each control in it, each in some state.
fn form() -> impl Strategy<Value = Desc> {
    let words = || prop::sample::select(vec!["", "a", "héllo"]);
    (props(), words(), words(), any::<[bool; 3]>()).prop_map(|(p, line, lines, on)| {
        let named = |name: &str| {
            let mut p = Props::new();
            p.set_name(name);
            p
        };
        let text = |text: &str| DescContent::Text(text.into());
        let empty = || DescContent::Children(vec![]);
        let [mut check, mut switch, mut choice] = ["check", "switch", "choice"].map(named);
        check.set_checked(on[0]);
        switch.set_checked(on[1]);
        choice.set_value(if on[2] { "1" } else { "2" });
        let option = |value: &str| {
            let mut p = Props::new();
            p.set_value(value);
            known(Element::Option, p, text(value))
        };
        let options = DescContent::Children(vec![option("1"), option("2")]);
        let controls = vec![
            known(Element::TextInput, named("line"), text(line)),
            known(Element::TextArea, named("lines"), text(lines)),
            known(Element::Checkbox, check, empty()),
            known(Element::Switch, switch, empty()),
            known(Element::Select, choice, options),
        ];
        known(Element::Form, p, DescContent::Children(controls))
    })
}

/// `desc` with other values for what may be anything: the texts of its texts, its colors, lengths,
/// labels and URLs, whether it is bold, and what its controls are set to.
fn varied(desc: &Desc, seed: u32) -> Desc {
    let mut out = desc.clone();
    let mut stack = vec![&mut out];
    let mut n = seed;
    let mut some = || {
        n = n.wrapping_mul(0x9e37_79b1).rotate_left(7).wrapping_add(1);
        n >> 24
    };
    while let Some(d) = stack.pop() {
        let p = &mut d.props;
        if p.gap().is_some() {
            p.set_gap(Length::whole_px(u16::from(some() % 2 == 0) + 4));
        }
        if p.background().is_some() {
            p.set_background(Color::from_rgba(some()));
        }
        if p.label().is_some() {
            p.set_label(format!("label {}", some() % 3));
        }
        if p.bold().is_some() {
            p.set_bold(some() % 2 == 0);
        }
        if p.href().is_some() {
            p.set_href(Url::new(format!("/{}", some())).unwrap());
        }
        if p.checked().is_some() {
            p.set_checked(some() % 2 == 0);
        }
        match &mut d.content {
            DescContent::Children(c) => stack.extend(c.iter_mut()),
            DescContent::Text(t) => match some() % 4 {
                0 => t.clear(),
                1 => t.push('!'),
                2 => *t = some().to_string(),
                _ => {}
            },
        }
    }
    out
}

/// A list whose rows are alike but for some values, or a box whose children are.
fn many_alike() -> impl Strategy<Value = Desc> {
    let one = prop_oneof![3 => desc(), 1 => form()];
    let how_many = prop::collection::vec(any::<u32>(), 1..5);
    (one, how_many, any::<bool>()).prop_map(|(one, seeds, in_list)| {
        let alike = seeds.iter().map(|seed| varied(&one, *seed));
        if !in_list {
            return Desc::boxed(Props::new(), alike.collect());
        }
        let mut p = Props::new();
        p.set_total_rows(9);
        p.set_row_height(20);
        let mut rows: Vec<Desc> = (0..)
            .zip(alike)
            .map(|(index, inside)| {
                let mut row = Props::new();
                row.set_row_index(index);
                known(Element::Row, row, DescContent::Children(vec![inside]))
            })
            .collect();
        let rest = DescContent::Children(vec![]);
        rows.push(known(Element::ListRest, Props::new(), rest));
        known(Element::List, p, DescContent::Children(rows))
    })
}

/// What a page that lists its rows renders one after another, and before which of the renders its
/// producer starts again. A row holds one of a few things by its index, with values of its own that
/// change now and then.
fn scrolled() -> impl Strategy<Value = Vec<(Desc, bool)>> {
    let one = prop_oneof![3 => desc(), 1 => form()];
    let render = (0u32..12, 0u32..9, 0u32..3, prop::bool::weighted(0.2));
    (
        prop::collection::vec(one, 1..4),
        prop::collection::vec(render, 1..6),
        any::<bool>(),
    )
        .prop_map(|(kinds, renders, keyed)| {
            let render = |(from, count, now, resync)| {
                let mut p = Props::new();
                p.set_total_rows(30);
                p.set_row_height(20);
                let row = |index: u32| {
                    let mut row = Props::new();
                    row.set_row_index(index);
                    if keyed {
                        // The first of them come and go, so the others move.
                        row.set_key(format!("row {}", index + now));
                    }
                    let kind = &kinds[index as usize % kinds.len()];
                    let seed = index * 3 + if index.is_multiple_of(4) { now } else { 0 };
                    let inside = vec![varied(kind, seed)];
                    known(Element::Row, row, DescContent::Children(inside))
                };
                let mut rows: Vec<Desc> = (from..from + count).map(row).collect();
                let rest = DescContent::Children(vec![]);
                rows.push(known(Element::ListRest, Props::new(), rest));
                (known(Element::List, p, DescContent::Children(rows)), resync)
            };
            renders.into_iter().map(render).collect()
        })
}

/// The bounds, but for those on one template, which some of what is described here has more nodes
/// than.
fn roomy() -> Limits {
    Limits {
        max_template_nodes: 1000,
        max_template_holes: 1000,
        ..Limits::default()
    }
}

/// The level each entry of the vocabulary came with, from the file that defines it.
struct Levels(serde_json::Value);

impl Levels {
    fn new() -> Self {
        Self(serde_json::from_str(include_str!("../vocabulary.json")).unwrap())
    }

    /// The level of the entry of `list` with the tag or number `n`, which is under `key`.
    fn of(list: &serde_json::Value, key: &str, n: u32) -> u64 {
        let entry = list.as_array().unwrap().iter().find(|e| e[key] == n);
        entry.unwrap()["level"].as_u64().unwrap()
    }

    fn of_prop(&self, tag: u32) -> u64 {
        Self::of(&self.0["properties"], "tag", tag)
    }

    /// The highest level of what `op` says.
    fn of_op(&self, op: &Op) -> u64 {
        let own = Self::of(&self.0["operations"], "tag", op.tag());
        let said = match op {
            Op::Create { element, .. } => Self::of(&self.0["elements"], "tag", *element),
            Op::Clear { tags, .. } => tags.iter().map(|tag| self.of_prop(*tag)).max().unwrap(),
            Op::Set { props, .. } => props.iter().map(|p| self.of_prop(p.tag())).max().unwrap(),
            _ => 0,
        };
        own.max(said)
    }
}

/// A page whose rows are uses of one template, with the ids a producer gives its nodes.
struct Templated {
    /// The whole page.
    snapshot: Vec<Op>,
    /// The page without the rows.
    before: Vec<Op>,
    /// What puts the rows in it.
    patch: Vec<Op>,
}

impl Templated {
    /// `page`, whose children are alike, but for a `list_rest`.
    fn new(page: &Desc) -> Self {
        let limits = roomy();
        let rest = NodeKind::Known(Element::ListRest);
        let rows = page.children();
        let rows = &rows[..rows.iter().filter(|d| d.kind != rest).count()];
        let template = Template::of(rows, &limits).unwrap();
        let size = u32::try_from(template.nodes().len()).unwrap();
        let count = u32::try_from(rows.len()).unwrap();
        // The page is node 1; then come the nodes of the rows, and what is after them.
        let of_rows = 2..2 + size * count;
        let mut others = Producer::new(limits).render(page).unwrap().ops;
        others.retain(|op| match op {
            Op::Create { id, .. }
            | Op::Set { id, .. }
            | Op::Text { id, .. }
            | Op::Insert { child: id, .. } => !of_rows.contains(&id.get()),
            _ => true,
        });
        let id = TemplateId::new(7).unwrap();
        let root = NodeId::new(1).unwrap();
        let uses = (0..).zip(rows).map(|(index, row)| {
            Op::from(TemplateUse {
                template: id,
                first: NodeId::new(of_rows.start + size * index).unwrap(),
                attach: Attach::Under {
                    parent: root,
                    index,
                },
                values: template.values(row, &limits).unwrap(),
            })
        });
        let declare = Op::Template {
            id,
            template: template.clone(),
        };
        let patch: Vec<Op> = std::iter::once(declare).chain(uses).collect();
        let own = others.iter().position(|op| *op == Op::Root { id: root });
        let own = own.unwrap() + 1;
        let mut snapshot = others.clone();
        snapshot.splice(own..own, patch.iter().cloned());
        let mut before = others;
        for op in &mut before {
            if let Op::Insert { parent, index, .. } = op
                && *parent == root
            {
                *index -= count;
            }
        }
        Self {
            snapshot,
            before,
            patch,
        }
    }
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

/// Changes, adds or takes out a byte, or cuts the rest off, at each place in turn.
fn mutate(bytes: &mut Vec<u8>, cuts: Vec<(prop::sample::Index, u8, u8)>) {
    for (at, byte, how) in cuts {
        if bytes.is_empty() {
            bytes.push(byte);
            continue;
        }
        let i = at.index(bytes.len());
        match how {
            0 => bytes[i] ^= byte | 1,
            1 => bytes.insert(i, byte),
            2 => {
                bytes.remove(i);
            }
            _ => bytes.truncate(i),
        }
    }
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
        mutate(&mut bytes, cuts);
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
    fn a_use_of_a_template_is_the_rows_sent_plainly(page in many_alike()) {
        let limits = roomy();
        let Templated { snapshot, before, patch } = Templated::new(&page);
        let mut producer = Producer::new(limits);
        let plain = producer.render(&page).unwrap();
        prop_assert_eq!(decode(&encode(&snapshot), &limits).unwrap(), snapshot.clone());

        // The same operations, so the same tree, HTML, lists and controls.
        let mut sent = (Tree::new(), Controls::new());
        let mut same = (Tree::new(), Controls::new());
        let applied = sent.1.apply(&mut sent.0, BatchKind::Snapshot, &encode(&snapshot), &limits).unwrap();
        let expected = same.1.apply(&mut same.0, BatchKind::Snapshot, &plain.encode(), &limits).unwrap();
        prop_assert_eq!(&applied, &expected);
        prop_assert_eq!(&applied.ops, &plain.ops);
        prop_assert_eq!(&sent.0, &same.0);
        prop_assert_eq!(&sent.0, producer.tree());
        prop_assert_eq!(html::tree(&sent.0), html::tree(&same.0));
        prop_assert!(sent.1.iter().eq(same.1.iter()));
        prop_assert_eq!(Desc::of_tree(&sent.0), Some(page.clone()));
        prop_assert_eq!(sent.0.templates().count(), 1);
        check_tree(&sent.0, &limits);

        // And when a patch puts them in the page. (A list that holds no row yet is one.)
        let mut later = Tree::new();
        later.apply_snapshot(&encode(&before), &limits).unwrap();
        later.apply_patch(&encode(&patch), &limits).unwrap();
        prop_assert_eq!(&later, &same.0);
        let mut in_memory = Tree::new();
        in_memory.apply_snapshot_ops(&before, &limits).unwrap();
        in_memory.apply_patch_ops(&patch, &limits).unwrap();
        prop_assert_eq!(&in_memory, &same.0);
    }

    #[test]
    fn what_a_producer_sends_as_templates_is_what_it_sends_without(
        renders in scrolled(),
        few in 0usize..80,
    ) {
        // With room for every template, with the usual bounds, and with some that templates pass.
        let tight = Limits {
            max_templates: few % 4,
            max_template_nodes: few,
            max_template_holes: few / 4,
            max_template_bytes: few * 8,
            max_hole_bytes: few / 8,
            ..Limits::default()
        };
        for limits in [roomy(), Limits::default(), tight] {
            let mut producer = Producer::for_level(limits, template::LEVEL);
            let mut twin = Producer::for_level(limits, template::LEVEL);
            let mut without = Producer::new(limits);
            let mut reader = (Tree::new(), Controls::new());
            for (page, resync) in &renders {
                if *resync {
                    producer.resync();
                    twin.resync();
                    without.resync();
                }
                let sent = producer.render(page).unwrap();
                let plain = without.render(page).unwrap();
                prop_assert_eq!(&sent, &twin.render(page).unwrap(), "deterministic");
                prop_assert_eq!(sent.kind, plain.kind);
                let bytes = sent.encode();
                prop_assert!(bytes.len() <= plain.encode().len());
                // Written out it is the same batch, so the same tree, which holds the same nodes.
                let applied = reader.1.apply(&mut reader.0, sent.kind, &bytes, &limits).unwrap();
                prop_assert_eq!(&applied.ops, &plain.ops);
                prop_assert_eq!(&reader.0, without.tree());
                prop_assert_eq!(producer.tree(), without.tree());
                prop_assert_eq!(Desc::of_tree(&reader.0), Some(page.clone()));
                // Every template it declares is used, and the reader has each it uses.
                let declared: BTreeSet<_> = sent.ops.iter().filter_map(|op| match op {
                    Op::Template { id, .. } => Some(*id),
                    _ => None,
                }).collect();
                let used: BTreeSet<_> = sent.ops.iter().filter_map(|op| match op {
                    Op::UseTemplate(u) => Some(u.template),
                    _ => None,
                }).collect();
                prop_assert!(declared.is_subset(&used));
                prop_assert!(used.iter().all(|id| reader.0.templates().any(|(of, _)| of == *id)));
            }
        }
    }

    #[test]
    fn a_reader_that_does_not_say_a_later_level_is_sent_nothing_of_one(renders in scrolled()) {
        let levels = Levels::new();
        let limits = Limits::default();
        let any = Producer::new(limits);
        let said = (0..=NEEDED_LEVEL).map(|level| Producer::for_level(limits, level));
        for (i, mut producer) in std::iter::once(any).chain(said).enumerate() {
            for (page, resync) in &renders {
                if *resync {
                    producer.resync();
                }
                for op in producer.render(page).unwrap().ops {
                    let level = levels.of_op(&op);
                    prop_assert!(level <= u64::from(NEEDED_LEVEL), "{i}: {level}: {op}");
                }
            }
        }
    }

    #[test]
    fn mutated_templates_never_panic_or_change_a_tree_they_break(
        page in many_alike(),
        cuts in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>(), 0u8..4), 0..4),
        ops in prop::collection::vec(any_op(), 0..4),
        few in 1usize..200,
    ) {
        let Templated { before, patch, .. } = Templated::new(&page);
        let limits = roomy();
        let mut start = Tree::new();
        start.apply_snapshot(&encode(&before), &limits).unwrap();
        let mut bytes = encode(&[patch, ops].concat());
        mutate(&mut bytes, cuts);
        // With the usual bounds, and with some that a small batch passes.
        let tight = Limits {
            max_ops: few,
            max_batch_bytes: bytes.len() + few,
            max_template_nodes: 1 + few / 8,
            max_template_holes: few / 8,
            max_hole_bytes: few / 8,
            ..limits
        };
        for limits in [limits, tight] {
            let mut t = start.clone();
            match t.apply_patch(&bytes, &limits) {
                Ok(applied) => {
                    check_tree(&t, &limits);
                    prop_assert!(applied.ops.len() <= limits.max_ops);
                    prop_assert!(encode(&applied.ops).len() <= limits.max_batch_bytes);
                    let plain = |op: &Op| !matches!(op, Op::Template { .. } | Op::UseTemplate(_));
                    prop_assert!(applied.ops.iter().all(plain));
                    // What was applied is all there is to it.
                    let mut again = start.clone();
                    again.apply_patch_ops(&applied.ops, &limits).unwrap();
                    prop_assert_eq!(&again, &t);
                }
                Err(e) => {
                    prop_assert!(e.offset <= bytes.len());
                    prop_assert_eq!(&t, &start);
                    prop_assert!(t.templates().eq(start.templates()));
                }
            }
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
