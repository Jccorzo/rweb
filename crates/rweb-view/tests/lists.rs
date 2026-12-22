//! Scroll containers and long lists (`docs/VIEW.md`, section 16): what a list may hold and
//! must say, the bounds, the event that asks for rows, which rows stay the same nodes, what an
//! older reader draws, and what they are in HTML.

use rweb_view::{
    Desc, DescContent, Element, Error, ErrorKind, Event, Limits, NodeId, NodeKind, Op, Producer,
    Prop, PropEntry, Props, RowRange, Tree, decode_events, encode, encode_events, html, parse_ops,
};

/// A page with a list of 100 rows that holds two of them, and a scroll container of each axis.
const PAGE: &str = "\
create 1 box
root 1
create 2 list fallback=box
set 2 key=\"orders\" flow=row padding_top=8px gap=4px background=#eeeeeeff total_rows=100 row_height=20
insert 1 0 2
create 3 row fallback=box
set 3 flow=row row_index=7
insert 2 0 3
create 4 text
text 4 \"Order 7\"
insert 3 0 4
create 5 row fallback=box
set 5 row_index=9
insert 2 1 5
create 6 text
text 6 \"Order 9\"
insert 5 0 6
create 7 list_rest fallback=box
insert 2 2 7
create 8 text
text 8 \"100 orders in all\"
insert 7 0 8
create 9 scroll fallback=box
set 9 flow=column gap=4px max_height=80px
insert 1 1 9
create 10 text
text 10 \"notes\"
insert 9 0 10
create 11 scroll fallback=box
set 11 flow=column gap=4px justify=center scroll_axis=horizontal
insert 1 2 11
create 12 text
text 12 \"photos\"
insert 11 0 12";

fn id(n: u32) -> NodeId {
    NodeId::new(n).unwrap()
}

fn bytes(ops: &str) -> Vec<u8> {
    encode(&parse_ops(ops).unwrap())
}

fn page() -> Tree {
    let mut t = Tree::new();
    t.apply_snapshot(&bytes(PAGE), &Limits::DEFAULT).unwrap();
    t
}

/// The page with much after it, so that a patch is a small part of the tree.
fn long_page() -> Tree {
    let mut t = page();
    let mut ops = String::from("create 1000 box\ninsert 1 3 1000\n");
    for i in 1..=900 {
        ops += &format!("create {0} text\ninsert 1000 0 {0}\n", 1000 + i);
    }
    t.apply_patch(&bytes(&ops), &Limits::DEFAULT).unwrap();
    t
}

/// Applies patch `ops` to the page: a refused one leaves it as it was. A reader looks at the
/// whole tree or only at what changed; either way it says the same.
fn patch_within(ops: &str, limits: &Limits) -> Result<Tree, ErrorKind> {
    let apply = |before: Tree| {
        let mut t = before.clone();
        match t.apply_patch(&bytes(ops), limits) {
            Ok(_) => Ok(t),
            Err(e) => {
                assert_eq!(t, before, "a refused batch changes nothing");
                Err(e.kind)
            }
        }
    };
    let result = apply(page());
    assert_eq!(
        apply(long_page()).map(|_| ()),
        result.clone().map(|_| ()),
        "in a long page: {ops}"
    );
    result
}

fn patch(ops: &str) -> Result<Tree, ErrorKind> {
    patch_within(ops, &Limits::DEFAULT)
}

fn limits(f: impl Fn(&mut Limits)) -> Limits {
    let mut l = Limits::DEFAULT;
    f(&mut l);
    l
}

/// Row `node`, number `index`, put among the list's children at `at`.
fn row(node: u32, index: u32, at: u32) -> String {
    format!("create {node} row fallback=box\nset {node} row_index={index}\ninsert 2 {at} {node}\n")
}

#[test]
fn a_list_holds_each_row_once_in_order_and_below_its_total() {
    let order = |ops: &str, node, index| {
        let node = id(node);
        assert_eq!(
            patch(ops),
            Err(ErrorKind::RowOrder { node, index }),
            "{ops}"
        );
    };
    let outside = |ops: &str, node, index, total| {
        let node = id(node);
        let refused = Err(ErrorKind::RowOutside { node, index, total });
        assert_eq!(patch(ops), refused, "{ops}");
    };
    patch(&row(20, 8, 1)).unwrap();
    patch(&row(20, 99, 2)).unwrap();
    // Two rows with one index, new or renumbered, and rows out of order.
    order(&row(20, 7, 1), 20, 7);
    order(&row(20, 9, 1), 5, 9);
    order("set 3 row_index=9", 5, 9);
    order(&row(20, 8, 0), 3, 7);
    order("insert 2 0 5", 3, 7);
    // Outside the list, whoever moved: the row or the total.
    outside(&row(20, 100, 2), 20, 100, 100);
    outside(&row(20, u32::MAX, 2), 20, u32::MAX, 100);
    outside("set 5 row_index=100", 5, 100, 100);
    outside("set 2 total_rows=9", 5, 9, 9);
    patch("set 2 total_rows=10").unwrap();
    // What a batch leaves is what counts: rows renumbered around a removed one.
    patch("remove 3\nset 5 row_index=7\nset 2 total_rows=8").unwrap();
}

#[test]
fn rows_are_in_a_list_and_a_list_holds_nothing_else() {
    let misplaced = |ops: &str, node: u32| {
        assert_eq!(patch(ops), Err(ErrorKind::Misplaced(id(node))), "{ops}");
    };
    for (element, set) in [
        ("row fallback=box", "set 20 row_index=0\n"),
        ("list_rest fallback=box", ""),
        // One this reader draws as a row is one.
        ("?1040 fallback=row", "set 20 row_index=0\n"),
    ] {
        for into in [1, 3, 9] {
            misplaced(&format!("create 20 {element}\n{set}insert {into} 0 20"), 20);
        }
    }
    patch("create 20 ?1040 fallback=row\nset 20 row_index=0\ninsert 2 0 20").unwrap();
    misplaced("insert 1 0 3", 3);
    misplaced(
        "insert 1 0 7\nset 2 total_rows=2\nset 3 row_index=0\nset 5 row_index=1",
        7,
    );
    for (other, set) in [
        ("box", ""),
        ("text", ""),
        ("list fallback=box", "set 20 total_rows=0 row_height=1\n"),
        ("?1040", ""),
    ] {
        misplaced(&format!("create 20 {other}\n{set}insert 2 0 20"), 20);
    }
    // One `list_rest`, after the rows.
    misplaced("create 20 list_rest fallback=box\ninsert 2 3 20", 20);
    misplaced("insert 2 0 7", 3);
}

#[test]
fn a_list_that_does_not_hold_all_its_rows_says_so() {
    let missing = Err(ErrorKind::MissingRest(id(2)));
    assert_eq!(patch("remove 7"), missing);
    // Holding all of them, it need not; and it may.
    let all = "set 2 total_rows=2\nset 3 row_index=0\nset 5 row_index=1";
    patch(all).unwrap();
    patch(&format!("{all}\nremove 7")).unwrap();
    patch("remove 3\nremove 5\nremove 7\nset 2 total_rows=0").unwrap();
    // Losing a row, or having more, it must.
    let mut t = long_page();
    let whole = format!("{all}\nremove 7");
    t.apply_patch(&bytes(&whole), &Limits::DEFAULT).unwrap();
    let other = "create 20 list fallback=box\nset 20 total_rows=1 row_height=20\ninsert 1 0 20";
    let other = format!("{other}\ninsert 20 0 3");
    for ops in [
        "remove 3\nset 5 row_index=0",
        "set 2 total_rows=3",
        // Or to another list.
        other.as_str(),
    ] {
        let refused = t.apply_patch(&bytes(ops), &Limits::DEFAULT);
        assert_eq!(
            refused.map_err(|e| e.kind).map(|_| ()),
            missing.clone().map(|_| ())
        );
    }
}

#[test]
fn the_bounds_on_lists_hold_exactly() {
    // Rows held at once.
    let add = row(20, 8, 1);
    patch_within(&add, &limits(|l| l.max_list_rows = 3)).unwrap();
    assert_eq!(
        patch_within(&add, &limits(|l| l.max_list_rows = 2)),
        Err(ErrorKind::TooManyRows {
            node: id(2),
            limit: 2
        })
    );
    // The numbers it says, alone and together.
    for (prop, min, max) in [
        (Prop::TotalRows, 10, Limits::DEFAULT.max_total_rows),
        (Prop::RowHeight, 1, Limits::DEFAULT.max_row_height),
    ] {
        let set = |value: u32| {
            // Low enough that the height of the whole is not what refuses it.
            let other = match prop {
                Prop::TotalRows => "row_height=8",
                _ => "total_rows=100",
            };
            patch(&format!("set 2 {other}\nset 2 {}={value}", prop.name()))
        };
        set(min).unwrap();
        set(max).unwrap();
        for value in [max + 1, u32::MAX] {
            let refused = ErrorKind::OutOfRange {
                prop,
                value,
                min: u32::from(prop == Prop::RowHeight),
                max,
            };
            assert_eq!(set(value), Err(refused));
        }
    }
    assert!(matches!(
        patch("set 2 row_height=0"),
        Err(ErrorKind::OutOfRange { min: 1, .. })
    ));
    let high = limits(|l| l.max_list_height = 2000);
    patch_within("set 2 row_height=20", &high).unwrap();
    assert_eq!(
        patch_within("set 2 row_height=21", &high),
        Err(ErrorKind::ListTooHigh {
            node: id(2),
            height: 2100,
            limit: 2000
        })
    );
    // The two largest numbers together do not overflow.
    let most = format!(
        "set 2 total_rows={} row_height={}",
        Limits::DEFAULT.max_total_rows,
        Limits::DEFAULT.max_row_height
    );
    assert!(matches!(patch(&most), Err(ErrorKind::ListTooHigh { .. })));
    // A list, or a row, that does not say what it must.
    for (node, prop) in [
        (2, Prop::TotalRows),
        (2, Prop::RowHeight),
        (3, Prop::RowIndex),
    ] {
        let node_id = id(node);
        assert_eq!(
            patch(&format!("clear {node} {}", prop.name())),
            Err(ErrorKind::MissingProperty {
                node: node_id,
                prop
            })
        );
    }
}

#[test]
fn a_list_is_inside_a_row_of_another_and_no_deeper() {
    let list = |node: u32, into: u32| {
        format!(
            "create {node} list fallback=box\nset {node} total_rows=1 row_height=20\n\
             create {0} row fallback=box\nset {0} row_index=0\ninsert {node} 0 {0}\n\
             insert {into} 0 {node}\n",
            node + 1
        )
    };
    let two = list(20, 3);
    let deep = |node, limit| {
        Err(ErrorKind::ListTooDeep {
            node: id(node),
            limit,
        })
    };
    patch(&two).unwrap();
    assert_eq!(
        patch_within(&two, &limits(|l| l.max_list_depth = 1)),
        deep(20, 1)
    );
    assert_eq!(patch(&format!("{two}{}", list(30, 21))), deep(30, 2));
    // Boxes between them count for nothing, and one moved in whole is counted too.
    let boxed = format!("create 40 box\ninsert 21 0 40\n{}", list(30, 40));
    assert_eq!(patch(&format!("{two}{boxed}")), deep(30, 2));
    let mut t = long_page();
    let mut apply = |ops: &str| {
        t.apply_patch(&bytes(ops), &Limits::DEFAULT)
            .map(|_| ())
            .map_err(|e| e.kind)
    };
    apply(&format!(
        "create 50 box\ninsert 1 0 50\n{}{}",
        list(30, 50),
        list(20, 31)
    ))
    .unwrap();
    assert_eq!(apply("insert 5 0 50"), deep(20, 2).map(|_| ()));
}

#[test]
fn a_viewport_event_is_a_range_a_list_could_hold() {
    let event = |first, last| Event::Viewport {
        node: id(2),
        rows: RowRange { first, last },
    };
    let decode = |events: &[Event], limits: &Limits| decode_events(&encode_events(events), limits);
    let max = Limits::DEFAULT.max_list_rows as u32;
    let good = [
        event(0, 0),
        event(7, 60),
        event(5, 4 + max),
        event(u32::MAX, u32::MAX),
    ];
    assert_eq!(decode(&good, &Limits::DEFAULT), Ok(good.to_vec()));
    let refused = |e: Event, kind: ErrorKind| {
        assert_eq!(
            decode(&[e], &Limits::DEFAULT),
            Err(Error { offset: 3, kind })
        );
    };
    refused(event(8, 7), ErrorKind::BadRange { first: 8, last: 7 });
    for last in [5 + max, u32::MAX] {
        refused(
            event(5, last),
            ErrorKind::TooManyRows {
                node: id(2),
                limit: Limits::DEFAULT.max_list_rows,
            },
        );
    }
    refused(
        event(0, u32::MAX),
        ErrorKind::TooManyRows {
            node: id(2),
            limit: Limits::DEFAULT.max_list_rows,
        },
    );
    // Its payload is exactly the list and two numbers.
    for (bytes, kind) in [
        (&[17, 2, 2, 0][..], ErrorKind::UnexpectedEnd),
        (&[17, 4, 2, 0, 1, 1][..], ErrorKind::TrailingBytes),
    ] {
        let got = decode_events(bytes, &Limits::DEFAULT);
        assert_eq!(got.map_err(|e| e.kind), Err(kind));
    }
}

/// A list of `total` rows that holds `rows`, each a text.
fn list(total: u32, rows: impl IntoIterator<Item = (u32, Option<&'static str>)>) -> Desc {
    let made = |element, props, children| Desc {
        kind: NodeKind::Known(element),
        props,
        content: DescContent::Children(children),
    };
    let mut children: Vec<Desc> = rows
        .into_iter()
        .map(|(index, key)| {
            let mut p = Props::new();
            p.set_row_index(index);
            if let Some(key) = key {
                p.set_key(key);
            }
            made(Element::Row, p, vec![Desc::text(format!("row {index}"))])
        })
        .collect();
    children.push(made(
        Element::ListRest,
        Props::new(),
        vec![Desc::text("more")],
    ));
    let mut p = Props::new();
    p.set_total_rows(total);
    p.set_row_height(20);
    made(Element::List, p, children)
}

fn rows(p: &Producer) -> Vec<(NodeId, u32)> {
    let tree = p.tree();
    let list = tree.get(tree.root().unwrap()).unwrap();
    let row = |c: &NodeId| Some((*c, tree.get(*c)?.props().row_index()?));
    list.children().iter().filter_map(row).collect()
}

#[test]
fn the_rows_a_list_goes_on_holding_stay_the_same_nodes() {
    let mut p = Producer::new(Limits::DEFAULT);
    p.render(&list(100, (0..6).map(|i| (i, None)))).unwrap();
    let before = rows(&p);
    // Four rows further: two stay as they are, four go, four come.
    let patch = p.render(&list(100, (4..10).map(|i| (i, None)))).unwrap();
    let after = rows(&p);
    assert_eq!(after[..2], before[4..]);
    assert_eq!(after.len(), 6);
    let count = |f: fn(&Op) -> bool| patch.ops.iter().filter(|op| f(op)).count();
    assert_eq!(count(|op| matches!(op, Op::Remove { .. })), 4);
    assert_eq!(count(|op| matches!(op, Op::Insert { .. })), 8);
    assert_eq!(count(|op| matches!(op, Op::Create { .. })), 8);
    assert_eq!(
        patch
            .ops
            .iter()
            .filter(|op| matches!(op, Op::Set { .. }))
            .count(),
        4
    );

    // A row the author gave an id is that row wherever it goes.
    let mut p = Producer::new(Limits::DEFAULT);
    p.render(&list(100, [(0, Some("a")), (1, Some("b"))]))
        .unwrap();
    let before = rows(&p);
    p.render(&list(
        101,
        [(0, Some("new")), (1, Some("a")), (2, Some("b"))],
    ))
    .unwrap();
    let after = rows(&p);
    assert_eq!((after[1], after[2]), ((before[0].0, 1), (before[1].0, 2)));
}

#[test]
fn what_they_are_in_html() {
    let html = html::tree(&page());
    assert_eq!(
        html,
        "<div data-rweb-node=\"1\" class=\"rweb-box\">\
         <div data-rweb-node=\"2\" class=\"rweb-list\" \
         style=\"display:flex;flex-direction:column;background-color:#eeeeee;\" \
         data-rweb-id=\"orders\" role=\"list\">\
         <div data-rweb-node=\"3\" class=\"rweb-row\" style=\"display:flex;flex-direction:row;\" \
         role=\"listitem\" aria-setsize=\"100\" aria-posinset=\"8\">Order 7</div>\
         <div data-rweb-node=\"5\" class=\"rweb-row\" \
         role=\"listitem\" aria-setsize=\"100\" aria-posinset=\"10\">Order 9</div>\
         <div data-rweb-node=\"7\" class=\"rweb-rest\" role=\"listitem\">100 orders in all</div>\
         </div>\
         <div data-rweb-node=\"9\" class=\"rweb-scroll\" \
         style=\"overflow:hidden auto;max-height:80px;display:flex;flex-direction:column;gap:4px;\">\
         notes</div>\
         <div data-rweb-node=\"11\" class=\"rweb-scroll\" \
         style=\"overflow:auto hidden;display:grid;grid-auto-flow:column;\
         grid-auto-columns:max-content;gap:4px;\">photos</div>\
         </div>"
    );
    // Every attribute is one of the fixed list, in its order.
    let t = page();
    for (node, _, _) in t.walk() {
        let Some(shape) = html::shape(&t, node) else {
            continue;
        };
        let at = |n: &str| html::ATTRIBUTES.iter().position(|a| *a == n).unwrap();
        let order: Vec<usize> = shape.attrs.iter().map(|(n, _)| at(n)).collect();
        assert!(order.is_sorted(), "{shape:?}");
    }
}

#[test]
fn an_older_reader_shows_the_rows_held_and_what_the_list_says_of_the_others() {
    let from = Element::Scroll.level();
    let ops: Vec<Op> = page()
        .snapshot_ops()
        .into_iter()
        .map(|op| match op {
            Op::Create {
                id,
                element,
                fallback,
            } if Element::from_tag(element).is_some_and(|e| e.level() == from) => Op::Create {
                id,
                element: element + 1000,
                fallback,
            },
            Op::Set { id, props } => Op::Set {
                id,
                props: props
                    .into_iter()
                    .filter(|p| !matches!(p, PropEntry::Value(prop, _) if prop.level() == from))
                    .collect(),
            },
            op => op,
        })
        .collect();
    let mut older = Tree::new();
    older
        .apply_snapshot(&encode(&ops), &Limits::DEFAULT)
        .unwrap();
    let mut texts = Vec::new();
    for (node, n, _) in older.walk() {
        texts.extend(n.text());
        // Each new element is a box to it, with every property a box has.
        if let NodeKind::Unknown { .. } = n.kind() {
            assert_eq!(n.kind().drawn(), Some(Element::Box), "{node}");
        }
    }
    assert_eq!(
        texts,
        ["Order 7", "Order 9", "100 orders in all", "notes", "photos"]
    );
    for e in [
        Element::Scroll,
        Element::List,
        Element::Row,
        Element::ListRest,
    ] {
        assert_eq!(e.fallback(), Some(Element::Box));
    }
}
