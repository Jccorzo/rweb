//! Templates (`docs/VIEW.md`, section 20): a use is the rows it stands for, in the tree, in HTML,
//! in the controls and in what a reader mirrors; a tree's templates last until its next snapshot
//! and a refused batch adds none; what a reader refuses, and where; the bounds, those on what the
//! uses write out among them; and the template a producer finds in what it describes.

use rweb_view::template::{HoleType, PropSlot, TemplateError, TemplateNode, TextSlot};
use rweb_view::url::Url;
use rweb_view::{
    Applied, Attach, BatchKind, Controls, Desc, DescContent, Element, ErrorKind, HoleValue, Limits,
    NodeId, NodeKind, Op, Prop, PropEntry, Props, Template, TemplateId, TemplateUse, Tree, Value,
    decode, encode, html, parse_ops,
};

/// A page with a list of 100 rows that holds two of them, each a use of a template.
const PAGE: &str = "\
create 1 box
root 1
create 2 list fallback=box
set 2 total_rows=100 row_height=20
insert 1 0 2
create 3 list_rest fallback=box
insert 2 0 3
template 1 3 0:row fallback=box gap=4px row_index=$1 1:link_box fallback=box href=$2 2:text $3
use_template 1 10 2 0 7 url:\"/orders/7\" \"Order 7\"
use_template 1 13 2 1 9 url:\"/orders/9\" \"Order 9\"";

/// The same page, each row sent by itself.
const PLAIN: &str = "\
create 1 box
root 1
create 2 list fallback=box
set 2 total_rows=100 row_height=20
insert 1 0 2
create 3 list_rest fallback=box
insert 2 0 3
create 10 row fallback=box
set 10 gap=4px row_index=7
insert 2 0 10
create 11 link_box fallback=box
set 11 href=\"/orders/7\"
insert 10 0 11
create 12 text
text 12 \"Order 7\"
insert 11 0 12
create 13 row fallback=box
set 13 gap=4px row_index=9
insert 2 1 13
create 14 link_box fallback=box
set 14 href=\"/orders/9\"
insert 13 0 14
create 15 text
text 15 \"Order 9\"
insert 14 0 15";

fn id(n: u32) -> NodeId {
    NodeId::new(n).unwrap()
}

fn template_id(n: u32) -> TemplateId {
    TemplateId::new(n).unwrap()
}

fn ops(text: &str) -> Vec<Op> {
    parse_ops(text).unwrap_or_else(|e| panic!("{e}: {text}"))
}

fn bytes(text: &str) -> Vec<u8> {
    encode(&ops(text))
}

fn snapshot(text: &str) -> Tree {
    let mut t = Tree::new();
    t.apply_snapshot(&bytes(text), &Limits::DEFAULT).unwrap();
    t
}

fn limits(f: impl Fn(&mut Limits)) -> Limits {
    let mut l = Limits::DEFAULT;
    f(&mut l);
    l
}

/// The ids of its templates.
fn templates(t: &Tree) -> Vec<u32> {
    t.templates().map(|(id, _)| id.get()).collect()
}

/// Applies patch `batch` to a copy of `before`, by itself and with the controls. A refused one
/// leaves everything as it was.
fn patch_on(
    before: &Tree,
    batch: &[u8],
    limits: &Limits,
) -> Result<(Tree, Applied), (usize, ErrorKind)> {
    let mut t = before.clone();
    let result = t.apply_patch(batch, limits);
    let (mut with_controls, mut controls) = (before.clone(), Controls::new());
    let same = controls.apply(&mut with_controls, BatchKind::Patch, batch, limits);
    assert_eq!(with_controls, t);
    assert!(with_controls.templates().eq(t.templates()));
    match result {
        Ok(applied) => {
            let same = same.unwrap();
            assert_eq!((&same.ops, &same.removed), (&applied.ops, &applied.removed));
            Ok((t, applied))
        }
        Err(e) => {
            assert_eq!(same.unwrap_err(), e);
            assert_eq!(t, *before, "a refused batch changes no node");
            assert!(t.templates().eq(before.templates()), "and no template");
            Err((e.offset, e.kind))
        }
    }
}

/// Applies patch `text` to the page, from bytes and in memory, which say the same.
fn patch_within(text: &str, limits: &Limits) -> Result<Tree, (usize, ErrorKind)> {
    let before = snapshot(PAGE);
    let result = patch_on(&before, &bytes(text), limits).map(|(t, _)| t);
    let mut in_memory = before.clone();
    let same = in_memory.apply_patch_ops(&ops(text), limits);
    match &result {
        Ok(t) => {
            same.unwrap();
            assert_eq!(in_memory, *t);
            assert!(in_memory.templates().eq(t.templates()));
        }
        Err((_, kind)) => {
            assert_eq!(same.unwrap_err().kind.code(), kind.code(), "{text}");
            assert_eq!(in_memory, before);
            assert!(in_memory.templates().eq(before.templates()));
        }
    }
    result
}

/// That patch `text` of the page is refused as `code`, at its record `record`.
fn refused_within(text: &str, record: usize, code: &str, limits: &Limits) {
    let offset = encode(&ops(text)[..record]).len();
    let (at, kind) = patch_within(text, limits).expect_err(text);
    assert_eq!((at, kind.code()), (offset, code), "{text}: {kind}");
}

fn refused(text: &str, record: usize, code: &str) {
    refused_within(text, record, code, &Limits::DEFAULT);
}

// ---- what a use is --------------------------------------------------------------------------

#[test]
fn a_use_is_the_rows_it_stands_for() {
    let (page, plain) = (snapshot(PAGE), snapshot(PLAIN));
    assert_eq!(page, plain);
    assert_eq!(page.dump(), plain.dump());
    assert_eq!(html::tree(&page), html::tree(&plain));
    assert!(bytes(PAGE).len() < bytes(PLAIN).len());
    // Its one encoding is that of the tree, which knows of no template.
    assert_eq!(page.snapshot(), plain.snapshot());
    assert_eq!((templates(&page), templates(&plain)), (vec![1], vec![]));
}

#[test]
fn what_was_applied_is_the_plain_operations() {
    let mut t = Tree::new();
    let applied = t.apply_snapshot(&bytes(PAGE), &Limits::DEFAULT).unwrap();
    assert_eq!(applied.ops, ops(PLAIN));
    let more =
        "use_template 1 20 2 1 8 url:\"/orders/8\" \"Order 8\"\nremove 13\ntext 12 \"Seven\"";
    let (t, applied) = patch_on(&t, &bytes(more), &Limits::DEFAULT).unwrap();
    let plain = "\
create 20 row fallback=box
set 20 gap=4px row_index=8
insert 2 1 20
create 21 link_box fallback=box
set 21 href=\"/orders/8\"
insert 20 0 21
create 22 text
text 22 \"Order 8\"
insert 21 0 22
remove 13
text 12 \"Seven\"";
    assert_eq!(applied.ops, ops(plain));
    assert_eq!(applied.removed, [id(13), id(14), id(15)]);
    let (same, _) = patch_on(&snapshot(PLAIN), &bytes(plain), &Limits::DEFAULT).unwrap();
    assert_eq!(t, same);
}

#[test]
fn a_node_of_a_use_is_changed_by_its_id_like_any_other() {
    let t = patch_within(
        "set 13 row_index=8\ntext 15 \"Order 8\"\nset 14 href=\"/orders/8\"",
        &Limits::DEFAULT,
    )
    .unwrap();
    assert_eq!(t.get(id(15)).unwrap().text(), Some("Order 8"));
    // The template is as it was, and so is the other use of it.
    assert_eq!(t.get(id(12)).unwrap().text(), Some("Order 7"));
    let (t, _) = patch_on(
        &t,
        &bytes("use_template 1 20 2 2 9 url:\"/9\" \"\""),
        &Limits::DEFAULT,
    )
    .unwrap();
    assert_eq!(
        t.get(id(20)).unwrap().props().gap().unwrap().to_string(),
        "4px"
    );
}

#[test]
fn a_template_may_be_a_whole_page() {
    let page = "template 7 1 0:box flow=column 1:text \"Hello\" 1:box 2:text $1 1:text $1\nuse_template 7 3 root \"you\"";
    let t = snapshot(page);
    let dump =
        "3 box flow=column\n  4 text \"Hello\"\n  5 box\n    6 text \"you\"\n  7 text \"you\"";
    assert_eq!(t.dump().trim_end(), dump);
    // The root it takes the place of has to go, as with any other.
    let (at, kind) = patch_on(
        &t,
        &bytes("use_template 7 10 root \"us\""),
        &Limits::DEFAULT,
    )
    .unwrap_err();
    assert_eq!(
        (at, kind.code()),
        (bytes("use_template 7 10 root \"us\"").len(), "unattached")
    );
    let (t, _) = patch_on(
        &t,
        &bytes("remove 3\nuse_template 7 10 root \"us\""),
        &Limits::DEFAULT,
    )
    .unwrap();
    assert_eq!(t.root(), Some(id(10)));
}

#[test]
fn a_hole_takes_a_value_of_each_type() {
    let page = "\
template 1 8 0:box key=$1 clickable=$2 flow=$3 gap=$4 background=$5 1:heading fallback=box heading_level=$6 2:text $7 1:link_box fallback=box href=$8
use_template 1 1 root \"k\" true enum:1 0.5px #01020304 3 \"t\" url:\"/u\"";
    let plain = "\
1 box key=\"k\" clickable=true flow=row gap=0.5px background=#01020304
  2 heading fallback=box heading_level=3
    3 text \"t\"
  4 link_box fallback=box href=\"/u\"
";
    let t = snapshot(page);
    assert_eq!(t.dump(), plain);
    let (_, template) = t.templates().next().unwrap();
    let types: Vec<&str> = template.holes().iter().map(|t| t.unwrap().name()).collect();
    assert_eq!(
        types,
        [
            "string", "bool", "enum", "length", "color", "count", "string", "url"
        ]
    );
}

#[test]
fn what_a_reader_does_not_know_is_as_in_a_set() {
    // A value from a later vocabulary: the property has none. A property from one takes a hole of
    // any type, and an element is what it falls back to.
    let page = "\
template 1 3 0:?1040 fallback=box flow=$1 gap=$2 ?1001=x\"00ff\" ?1003=$3 1:text \"in it\"
use_template 1 1 root enum:99 length:x\"0900000041\" \"any\"";
    let t = snapshot(page);
    assert_eq!(t.dump(), "1 ?1040 fallback=box\n  2 text \"in it\"\n");
    let mut again = Tree::new();
    let applied = again
        .apply_snapshot(&bytes(page), &Limits::DEFAULT)
        .unwrap();
    // What is applied is without the properties: they change nothing.
    let set = "set 1 flow=x\"63\" gap=x\"0900000041\"";
    assert_eq!(applied.ops[1], Op::parse(set).unwrap());
    for other in ["true", "8px", "#01020304", "url:\"/a\"", "enum:1", "300"] {
        let page = page.replace("\"any\"", other);
        assert_eq!(snapshot(&page), t, "{other}");
    }
}

#[test]
fn an_empty_text_is_none() {
    let page = "template 1 1 0:box 1:text $1 1:text \"\"\nuse_template 1 1 root \"\"";
    let mut t = Tree::new();
    let applied = t.apply_snapshot(&bytes(page), &Limits::DEFAULT).unwrap();
    assert!(
        !applied.ops.iter().any(|op| matches!(op, Op::Text { .. })),
        "{:?}",
        applied.ops
    );
    assert_eq!(applied.ops, t.snapshot_ops());
}

#[test]
fn controls_of_a_use_are_controls() {
    let template = "template 1 3 0:form fallback=box 1:text_input fallback=text $2 name=\"who\" edits=$1 1:checkbox fallback=box name=\"ok\" checked=$3";
    let page = format!("{template}\nuse_template 1 1 root 5 \"Ada\" true");
    let plain = "\
create 1 form fallback=box
root 1
create 2 text_input fallback=text
set 2 name=\"who\" edits=5
text 2 \"Ada\"
insert 1 0 2
create 3 checkbox fallback=box
set 3 name=\"ok\" checked=true
insert 1 1 3";
    let apply = |page: &str| {
        let (mut t, mut c) = (Tree::new(), Controls::new());
        let batch = bytes(page);
        let applied = c.apply(&mut t, BatchKind::Snapshot, &batch, &Limits::DEFAULT);
        (t, c, applied.unwrap())
    };
    let (mut tree, mut controls, applied) = apply(&page);
    let (same_tree, same_controls, same) = apply(plain);
    assert_eq!((&tree, &applied), (&same_tree, &same));
    assert!(controls.iter().eq(same_controls.iter()));
    assert_eq!(controls.iter().count(), 2);
    // A new control has no user yet, so no edits: a count that says so is seen in a use too, at
    // its record.
    let declare = "template 2 1 0:text_input fallback=text edits=$1";
    let mut add = |edits: u32| {
        let batch = bytes(&format!("{declare}\nuse_template 2 9 1 2 {edits}"));
        controls.apply(&mut tree, BatchKind::Patch, &batch, &Limits::DEFAULT)
    };
    let e = add(1).unwrap_err();
    assert_eq!(
        (e.offset, e.kind.code()),
        (bytes(declare).len(), "edits_ahead")
    );
    add(0).unwrap();
    assert_eq!(controls.get(id(9)).unwrap().edits(), 0);
}

// ---- how long a template lives --------------------------------------------------------------

#[test]
fn a_tree_keeps_its_templates_until_its_next_snapshot() {
    let use_1 = "use_template 1 20 2 2 11 url:\"/orders/11\" \"Order 11\"";
    let t = patch_within(&format!("template 2 0 0:box\n{use_1}"), &Limits::DEFAULT).unwrap();
    assert_eq!(templates(&t), [1, 2]);
    // The page again, with no template: the uses of the first are refused, and its id is free.
    let mut t = t;
    t.apply_snapshot(&bytes(PLAIN), &Limits::DEFAULT).unwrap();
    assert_eq!(templates(&t), []);
    let stale = patch_on(&t, &bytes(use_1), &Limits::DEFAULT).unwrap_err();
    assert_eq!(stale, (0, ErrorKind::NoSuchTemplate(template_id(1))));
    let (t, _) = patch_on(
        &t,
        &bytes("template 1 0 0:box\nuse_template 1 20 1 1"),
        &Limits::DEFAULT,
    )
    .unwrap();
    assert_eq!(t.get(id(20)).unwrap().kind(), NodeKind::Known(Element::Box));
    // And a snapshot uses none but its own.
    let mut t = snapshot(PAGE);
    let e = t
        .apply_snapshot(
            &bytes("use_template 1 1 root 7 url:\"/\" \"\""),
            &Limits::DEFAULT,
        )
        .unwrap_err();
    assert_eq!((e.offset, e.kind.code()), (0, "no_such_template"));
    assert_eq!((t.dump(), templates(&t)), (snapshot(PAGE).dump(), vec![1]));
    let ops = ops("template 1 0 0:box\nuse_template 1 1 root");
    t.apply_snapshot_ops(&ops, &Limits::DEFAULT).unwrap();
    assert_eq!((t.dump().as_str(), templates(&t)), ("1 box\n", vec![1]));
}

#[test]
fn a_refused_batch_adds_no_template() {
    let declare = "template 2 1 0:text $1";
    let use_2 = "use_template 2 20 1 1 \"two\"";
    // Refused at its last operation, at its end, and at its last template.
    refused(&format!("{declare}\n{use_2}\nremove 99"), 2, "no_such_node");
    refused(
        &format!("{declare}\n{use_2}\ncreate 30 box"),
        3,
        "unattached",
    );
    refused(
        &format!("{declare}\n{use_2}\ntemplate 1 0 0:box"),
        2,
        "template_exists",
    );
    refused(use_2, 0, "no_such_template");
    // Its id is still free, for another.
    let t = patch_within(
        "template 2 0 0:box\nuse_template 2 20 1 1",
        &Limits::DEFAULT,
    )
    .unwrap();
    assert_eq!(templates(&t), [1, 2]);
    // A refused snapshot leaves the last tree, and its templates.
    let mut t = snapshot(PAGE);
    let refused = "template 1 0 0:box\ntemplate 5 0 0:box\nuse_template 1 1 root\nremove 9";
    t.apply_snapshot(&bytes(refused), &Limits::DEFAULT)
        .unwrap_err();
    assert_eq!((&t, templates(&t)), (&snapshot(PAGE), vec![1]));
    assert_eq!(t.templates().next().unwrap().1.nodes().len(), 3);
}

#[test]
fn templates_are_no_part_of_what_a_tree_is() {
    let t = patch_within("template 2 0 0:box\ntemplate 3 0 0:text", &Limits::DEFAULT).unwrap();
    assert_eq!(templates(&t), [1, 2, 3]);
    assert_eq!(t, snapshot(PLAIN));
    assert_ne!(
        t,
        patch_within("set 1 key=\"a\"", &Limits::DEFAULT).unwrap()
    );
    // Nor a node: an empty page may have one.
    let t = snapshot("template 1 0 0:box");
    assert!(t.is_empty());
    assert_eq!(
        (t, templates(&snapshot("template 1 0 0:box"))),
        (Tree::new(), vec![1])
    );
}

// ---- what is refused ------------------------------------------------------------------------

/// That a patch of one record is refused, for each line of `cases`: what is wrong with it, its
/// payload in hex, and the offset and code of the error. A payload is short, so it starts at the
/// third byte.
fn refused_payloads(tag: u32, cases: &str) {
    let page = snapshot(PAGE);
    for case in cases.lines() {
        let mut parts = case.split('|').map(str::trim);
        let mut part = || parts.next().unwrap();
        let (what, payload, expected) = (part(), part().replace(' ', ""), part());
        let payload = (0..payload.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&payload[i..i + 2], 16).unwrap());
        let mut batch = vec![tag as u8, 0];
        batch.extend(payload);
        batch[1] = u8::try_from(batch.len() - 2).unwrap();
        let e = decode(&batch, &Limits::DEFAULT).expect_err(what);
        assert_eq!(
            format!("{} {}", e.offset, e.kind.code()),
            expected,
            "{what}: {e}"
        );
        let refused = patch_on(&page, &batch, &Limits::DEFAULT).expect_err(what);
        assert_eq!(refused, (e.offset, e.kind), "{what}");
    }
}

#[test]
fn bytes_that_are_no_template_are_refused() {
    // The id is at 2 and the number of holes at 3; then the first node, its length at 4,
    // its depth at 5, its element at 6, its fallback at 7 and what it has from 8.
    refused_payloads(
        rweb_view::vocab::op::TEMPLATE,
        "\
nothing                             |                                 |  2 unexpected_end
id 0                                | 00 00 03000100                  |  2 zero_id
an id and no more                   | 02                              |  3 unexpected_end
no node                             | 02 00                           |  4 bad_template
too many holes                      | 02 41 03000100                  |  3 too_many_holes
as many as there are numbers        | 02 ffffffff0f                   |  3 too_many_holes
a number in two bytes               | 02 8000                         |  3 overlong_integer
a node past the end                 | 02 00 04000100                  |  4 length_past_end
a node as long as there are numbers | 02 00 ffffffff0f                |  4 length_past_end
a node of no bytes                  | 02 00 00                        |  5 unexpected_end
a node cut short                    | 02 00 020001                    |  7 unexpected_end
a first node in another             | 02 00 03010100                  |  5 bad_template
a second first node                 | 02 00 03000100 03000100         |  9 bad_template
a node two deeper                   | 02 00 03000100 03020100         |  9 bad_template
as deep as there are numbers        | 02 00 03000100 07ffffffff0f0100 |  9 bad_template
element 0                           | 02 00 03000000                  |  6 zero_element
a hole past them                    | 02 01 05000200 0002             |  9 hole_out_of_range
a hole where there is none          | 02 00 05000100 0101             |  9 hole_out_of_range
a hole no node has                  | 02 02 05000200 0001             | 10 bad_template
a first hole no node has            | 02 02 05000200 0002             | 10 bad_template
a hole for a key and a bool         | 02 01 07000100 0101 0701        | 11 bad_template
a hole for a text and a bool        | 02 01 07000200 0001 0701        | 11 bad_template
a property twice                    | 02 01 07000100 0101 0101        | 10 properties_out_of_order
a text twice                        | 02 01 07000200 0001 0001        | 10 properties_out_of_order
a text after a key                  | 02 01 07000200 0101 0001        | 10 properties_out_of_order
a hole in what it must know         | 02 01 05000100 0201             |  8 unknown_property
a property it must know             | 02 00 06000100 020000           |  8 unknown_property
a tag and no more                   | 02 00 04000100 01               |  9 unexpected_end
a value past its node               | 02 00 06000100 01000161         | 10 length_past_end
a bool of 2                         | 02 00 07000100 07000102         | 11 bad_value
a script for a URL                  | 02 00 09001304 470003613a62     | 11 bad_url
a text that is none                 | 02 00 07000200 000001ff         | 11 invalid_utf8",
    );
}

#[test]
fn bytes_that_are_no_use_are_refused() {
    // The template is at 2, the first node's id at 3, its parent at 4 and its index at 5;
    // then the values, the first's type at 6 and its bytes from 7.
    refused_payloads(
        rweb_view::vocab::op::USE_TEMPLATE,
        "\
nothing                        |                         |  2 unexpected_end
template 0                     | 00 14 0200              |  2 zero_id
node 0                         | 01 00 0200              |  3 zero_id
no place                       | 01 14                   |  4 unexpected_end
no index                       | 01 14 02                |  5 unexpected_end
a value of type 0              | 01 14 0200 0000         |  6 bad_hole_value
a value of a type there is not | 01 14 0200 0800         |  6 bad_hole_value
a type and no value            | 01 14 0200 01           |  7 unexpected_end
a bool of 2                    | 01 14 0200 0102         |  7 bad_hole_value
a length that is no number     | 01 14 0200 02000000c07f |  7 bad_hole_value
a length without end           | 01 14 0200 02000000807f |  7 bad_hole_value
a length below 0               | 01 14 0200 0200000080bf |  7 bad_hole_value
a length of -0                 | 01 14 0200 020000000080 |  7 bad_hole_value
one below 0 in a later unit    | 01 14 0200 0209000080bf |  7 bad_hole_value
a length cut short             | 01 14 0200 0200000000   |  7 unexpected_end
a color of three bytes         | 01 14 0200 03010203     |  7 unexpected_end
a string past the end          | 01 14 0200 040261       |  7 length_past_end
a string that is none          | 01 14 0200 0401ff       |  8 invalid_utf8
a script for a URL             | 01 14 0200 0503613a62   |  8 bad_hole_value
an enum in two bytes           | 01 14 0200 068000       |  7 overlong_integer
a count past 32 bits           | 01 14 0200 07ffffffff1f |  7 integer_too_large",
    );
}

#[test]
fn a_use_that_does_not_fit_its_template_is_refused() {
    let good = "7 url:\"/\" \"a\"";
    // The template: one the tree does not have, or has only later in the batch.
    refused(
        &format!("use_template 2 20 2 0 {good}"),
        0,
        "no_such_template",
    );
    refused(
        "use_template 2 20 1 0\ntemplate 2 0 0:box",
        0,
        "no_such_template",
    );
    // An id no other has, with the same nodes too.
    refused("template 1 0 0:box", 0, "template_exists");
    refused(
        "template 2 0 0:box\ntemplate 2 0 0:box",
        1,
        "template_exists",
    );
    // As many values as holes, each of its type.
    for values in ["", "7", "7 url:\"/\"", "7 url:\"/\" \"a\" \"b\""] {
        refused(&format!("use_template 1 20 2 0 {values}"), 0, "hole_count");
    }
    for values in [
        "\"7\" url:\"/\" \"a\"",
        "enum:7 url:\"/\" \"a\"",
        "true url:\"/\" \"a\"",
        "7px url:\"/\" \"a\"",
        "#00000007 url:\"/\" \"a\"",
        "7 \"/\" \"a\"",
        "7 url:\"/\" url:\"a\"",
        "7 url:\"/\" 8",
    ] {
        refused(
            &format!("use_template 1 20 2 0 {values}"),
            0,
            "hole_mistyped",
        );
    }
}

#[test]
fn the_nodes_of_a_use_are_checked_like_any_others() {
    let row = |first: u32, place: &str, index: u32| {
        format!("use_template 1 {first} {place} {index} url:\"/\" \"a\"")
    };
    // Their ids: in the tree, in the use before, removed in the batch, past the last there is.
    refused(&row(2, "2 2", 11), 0, "id_in_use");
    refused(&row(9, "2 2", 11), 0, "id_in_use");
    refused(
        &format!("{}\n{}", row(20, "2 2", 11), row(22, "2 3", 12)),
        1,
        "id_in_use",
    );
    refused(
        &format!("remove 13\n{}", row(12, "2 1", 11)),
        1,
        "id_in_use",
    );
    refused(
        &format!("remove 13\n{}", row(13, "2 1", 11)),
        1,
        "id_reused",
    );
    refused(&row(u32::MAX - 1, "2 2", 11), 0, "integer_too_large");
    refused(&row(u32::MAX, "2 2", 11), 0, "integer_too_large");
    let t = patch_within(&row(u32::MAX - 2, "2 2", 11), &Limits::DEFAULT).unwrap();
    assert_eq!(t.get(id(u32::MAX)).unwrap().text(), Some("a"));
    // Their place: no node, a text, themselves, past the end.
    refused(&row(20, "99 0", 11), 0, "no_such_node");
    refused(&row(20, "12 0", 11), 0, "not_container");
    refused(&row(20, "20 0", 11), 0, "cycle");
    refused(&row(20, "21 0", 11), 0, "no_such_node");
    refused(&row(20, "2 4", 11), 0, "index_out_of_range");
    // What the tree may be, at the batch's end.
    refused(&row(20, "1 0", 11), 1, "misplaced");
    refused(&row(20, "2 2", 9), 1, "row_order");
    refused(&row(20, "2 3", 11), 1, "misplaced");
    refused(&row(20, "2 2", 100), 1, "row_outside");
    // What a node holds and needs, and what its values may be, at the use's record.
    refused(
        "template 2 0 0:box \"a\"\nuse_template 2 20 1 0",
        1,
        "not_text",
    );
    refused(
        "template 2 0 0:text 1:box\nuse_template 2 20 1 0",
        1,
        "not_container",
    );
    refused(
        "template 2 0 0:link_box\nuse_template 2 20 1 0",
        2,
        "missing_property",
    );
    refused(
        "template 2 1 0:heading fallback=box heading_level=$1\nuse_template 2 20 1 0 7",
        1,
        "out_of_range",
    );
    refused(
        "template 2 0 0:heading heading_level=7\nuse_template 2 20 1 0",
        1,
        "out_of_range",
    );
    let long = "k".repeat(Limits::DEFAULT.max_value_bytes + 1);
    refused(
        &format!("template 2 1 0:box key=$1\nuse_template 2 20 1 0 \"{long}\""),
        1,
        "value_too_long",
    );
    let long = "k".repeat(Limits::DEFAULT.max_url_bytes + 1);
    refused(
        &row(20, "2 2", 11).replace("\"/\"", &format!("\"/{long}\"")),
        0,
        "url_too_long",
    );
    // As deep as a tree may be and no deeper: a template goes on from where its use is.
    let deep: String = (0..64).map(|depth| format!(" {depth}:box")).collect();
    let stack = format!("template 2 0{deep}\nuse_template 2 100 1 1\nuse_template 2 200 163 0");
    let deeper = limits(|l| l.max_depth = 129);
    assert!(patch_within(&stack, &deeper).is_ok());
    let (_, kind) = patch_within(&stack, &Limits::DEFAULT).unwrap_err();
    assert_eq!(kind.code(), "too_deep");
}

// ---- the bounds -----------------------------------------------------------------------------

/// That `limit` is exact for `patch`: within it at `most`, and refused as `code` one below, from
/// bytes and in memory. Gives the offset it is refused at.
fn exact(patch: &str, code: &str, most: usize, limit: impl Fn(&mut Limits, usize)) -> usize {
    if let Err(e) = patch_within(patch, &limits(|l| limit(l, most))) {
        panic!("{code}: {e:?}");
    }
    let (at, kind) = patch_within(patch, &limits(|l| limit(l, most - 1))).expect_err(code);
    assert_eq!(kind.code(), code);
    at
}

/// [`exact`], for a limit that is seen in the bytes, before anything is made of them.
fn exact_in_bytes(patch: &str, code: &str, most: usize, limit: impl Fn(&mut Limits, usize)) {
    let at = exact(patch, code, most, &limit);
    decode(&bytes(patch), &limits(|l| limit(l, most))).unwrap();
    let e = decode(&bytes(patch), &limits(|l| limit(l, most - 1))).expect_err(code);
    assert_eq!((e.offset, e.kind.code()), (at, code));
}

#[test]
fn each_bound_on_templates_is_exact() {
    let nodes = "template 2 0 0:box 1:text 1:box 2:text 1:text";
    exact_in_bytes(nodes, "too_many_template_nodes", 5, |l, n| {
        l.max_template_nodes = n;
    });
    // The page has a template of 3 holes, declared before.
    let holes = "template 2 4 0:box key=$1 label=$2 1:text $3 1:text $4";
    exact_in_bytes(holes, "too_many_holes", 4, |l, n| l.max_template_holes = n);
    let size = bytes(holes).len() - 2;
    exact_in_bytes(holes, "template_too_large", size, |l, n| {
        l.max_template_bytes = n;
    });
    // What is the same in every use has the bounds it has in a node, before there is one.
    let fixed = "template 2 0 0:box key=\"four\" 1:text \"seven..\" 1:link_box href=\"/u\"";
    exact(fixed, "value_too_long", 4, |l, n| l.max_value_bytes = n);
    exact(fixed, "text_too_long", 7, |l, n| l.max_text_bytes = n);
    exact(fixed, "url_too_long", 2, |l, n| l.max_url_bytes = n);
    let more = "template 2 0 0:box\ntemplate 3 0 0:box\ntemplate 4 0 0:box";
    let at = exact(more, "too_many_templates", 4, |l, n| l.max_templates = n);
    assert_eq!(at, 2 * bytes("template 2 0 0:box").len());
    let value = "template 2 2 0:box key=$1 1:text $2\nuse_template 2 20 1 0 \"four\" \"seven..\"";
    exact_in_bytes(value, "hole_too_long", 7, |l, n| l.max_hole_bytes = n);
    // A use with more values than any template may have is refused before it is looked up.
    let values = "true ".repeat(65);
    let batch = bytes(&format!("use_template 9 20 1 0 {values}"));
    let refused = patch_on(&snapshot(PAGE), &batch, &Limits::DEFAULT).unwrap_err();
    assert_eq!(
        (refused.0, refused.1.code()),
        (batch.len() - 2, "too_many_holes")
    );
}

#[test]
fn a_value_that_is_too_long_is_refused_at_its_first_byte_or_at_the_use_that_gives_it() {
    let short = limits(|l| (l.max_value_bytes, l.max_url_bytes, l.max_text_bytes) = (9, 9, 9));
    for (code, value, node, place) in [
        ("value_too_long", "\"over nine!\"", "box", "key="),
        ("url_too_long", "url:\"/over/nine\"", "link_box", "href="),
        ("text_too_long", "\"over nine!\"", "text", ""),
    ] {
        let said = value.trim_start_matches("url:");
        // In an operation, and in a template, the value's first byte.
        let sent = match place {
            "" => format!("text 12 {said}"),
            _ => format!("set 1 {place}{said}"),
        };
        let fixed = format!("template 2 0 0:{node} {place}{said}");
        let long = said.len() - 2;
        for batch in [&sent, &fixed] {
            let (at, kind) = patch_within(batch, &short).unwrap_err();
            assert_eq!(
                (at, kind.code()),
                (bytes(batch).len() - long, code),
                "{batch}"
            );
        }
        // From a hole, the use.
        let filled = format!("template 2 1 0:{node} {place}$1\nuse_template 2 20 1 0 {value}");
        refused_within(&filled, 1, code, &short);
    }
}

#[test]
fn a_tree_has_no_more_templates_by_declaring_them_in_turn() {
    let limit = limits(|l| l.max_templates = 3);
    let (t, _) = patch_on(&snapshot(PAGE), &bytes("template 2 0 0:box"), &limit).unwrap();
    let (t, _) = patch_on(&t, &bytes("template 3 0 0:box"), &limit).unwrap();
    let over = patch_on(&t, &bytes("template 4 0 0:box"), &limit).unwrap_err();
    assert_eq!(over, (0, ErrorKind::TooManyTemplates { limit: 3 }));
    // A snapshot counts its own.
    let mut t = t;
    let own = "template 4 0 0:box\ntemplate 5 0 0:box\ntemplate 6 0 0:box";
    t.apply_snapshot(&bytes(own), &limit).unwrap();
    assert_eq!(templates(&t), [4, 5, 6]);
}

#[test]
fn what_uses_write_out_is_bounded_as_what_is_sent() {
    let row = |n: u32| {
        format!(
            "use_template 1 {} 2 {n} {} url:\"/\" \"a\"\n",
            20 + 3 * n,
            11 + n
        )
    };
    let batch = format!("{}{}{}", row(2), row(3), row(4));
    let (_, applied) = patch_on(&snapshot(PAGE), &bytes(&batch), &Limits::DEFAULT).unwrap();
    // Each row is nine operations: the last use is the one that passes the limit.
    assert_eq!(applied.ops.len(), 27);
    let last = 2 * bytes(&row(2)).len();
    let at = exact(&batch, "too_many_ops", 27, |l, n| l.max_ops = n);
    assert_eq!(at, last);
    let size = encode(&applied.ops).len();
    let at = exact(&batch, "batch_too_large", size, |l, n| {
        l.max_batch_bytes = n
    });
    assert_eq!(at, last);
}

#[test]
fn what_a_reader_skips_of_a_use_counts_as_if_it_had_been_sent() {
    let batch = "\
template 2 1 0:box bold=true ?1001=x\"0102\" ?1003=$1 1:box ?1001=x\"01\"
use_template 2 20 1 0 \"filled\"
set 20 ?1005=x\"010203\"";
    let sent = "\
create 20 box
set 20 bold=true ?1001=x\"0102\" ?1003=x\"66696c6c6564\"
insert 1 0 20
create 21 box
set 21 ?1001=x\"01\"
insert 20 0 21
set 20 ?1005=x\"010203\"";
    // Nothing is kept of it.
    let kept = "\
create 20 box
set 20 bold=true
insert 1 0 20
create 21 box
set 21
insert 20 0 21
set 20";
    let (_, applied) = patch_on(&snapshot(PAGE), &bytes(batch), &Limits::DEFAULT).unwrap();
    assert_eq!(applied.ops, ops(kept));
    let at = exact(batch, "too_many_ops", 7, |l, n| l.max_ops = n);
    let last = encode(&ops(batch)[..2]).len();
    assert_eq!(at, last);
    let at = exact(batch, "batch_too_large", bytes(sent).len(), |l, n| {
        l.max_batch_bytes = n
    });
    assert_eq!(at, last);

    // It counts in a later batch too: the template keeps what each use of it writes out.
    let lines: Vec<&str> = batch.lines().collect();
    let sent = encode(&ops(sent)[..6]).len();
    let (declared, _) = patch_on(&snapshot(PAGE), &bytes(lines[0]), &Limits::DEFAULT).unwrap();
    let used = |most| {
        patch_on(
            &declared,
            &bytes(lines[1]),
            &limits(|l| l.max_batch_bytes = most),
        )
    };
    used(sent).unwrap();
    assert_eq!(used(sent - 1).unwrap_err().1.code(), "batch_too_large");
}

#[test]
fn a_short_batch_that_says_a_long_one_is_refused_where_it_grows_too_long() {
    // A text of 64 KiB in each of 64 nodes: each use sends it once and writes out 4 MiB.
    let nodes = " 1:text $1".repeat(63);
    let text = "a".repeat(Limits::DEFAULT.max_hole_bytes);
    let declare = format!("template 2 1 0:box key=\"k\"{nodes}");
    let uses = |n: u32| -> Vec<String> {
        let one = |i| format!("use_template 2 {} 1 0 \"{text}\"", 100 * i + 100);
        (0..n).map(one).collect()
    };
    let batch = |n: u32| encode(&ops(&format!("{declare}\n{}", uses(n).join("\n"))));
    let page = snapshot(PAGE);
    let roomy = limits(|l| l.max_tree_bytes = usize::MAX);
    let (t, applied) = patch_on(&page, &batch(4), &roomy).unwrap();
    assert!(encode(&applied.ops).len() <= roomy.max_batch_bytes);
    assert_eq!(
        t.string_bytes(),
        page.string_bytes() + 4 * (1 + 63 * text.len())
    );
    let (at, kind) = patch_on(&page, &batch(200), &roomy).unwrap_err();
    let ErrorKind::BatchTooLarge {
        bytes: grown,
        limit,
    } = kind
    else {
        panic!("{kind}");
    };
    // It stopped at the first value that did not fit: it did not write the rest out to count it.
    assert!(grown <= limit + text.len() + 64, "{grown}");
    let sent = batch(4).len();
    assert!(at >= sent && at < sent + 64, "{at}: the fifth use");
    // The same of one node with the text in as many properties as fit in a template.
    let props: String = (0..9000)
        .map(|i| format!(" ?{}=$1", 1001 + 2 * i))
        .collect();
    let one = format!("template 2 1 0:box{props}\nuse_template 2 100 1 0 \"{text}\"");
    let (_, kind) = patch_on(&page, &bytes(&one), &Limits::DEFAULT).unwrap_err();
    assert!(
        matches!(kind, ErrorKind::BatchTooLarge { bytes, limit } if bytes <= limit + text.len()),
        "{kind}"
    );
    // And uses that say little: 64 empty boxes each, as many times as there may be records.
    let nodes = " 1:box".repeat(63);
    let uses: Vec<String> = (0..2000)
        .map(|i| format!("use_template 2 {} 1 0", 100 * i + 100))
        .collect();
    let few = format!("template 2 0 0:box{nodes}\n{}", uses.join("\n"));
    let batch = ops(&few);
    let fit = Limits::DEFAULT.max_ops / (2 * 64);
    let e = page
        .clone()
        .apply_patch(&encode(&batch), &Limits::DEFAULT)
        .unwrap_err();
    assert_eq!(e.kind.code(), "too_many_ops");
    assert_eq!(e.offset, encode(&batch[..=fit]).len());
}

// ---- writing them ---------------------------------------------------------------------------

/// A described row, as a page makes one.
fn row(index: u32, to: &str, words: &str, bold: bool) -> Desc {
    let known = |element, props, children| Desc {
        kind: NodeKind::Known(element),
        props,
        content: DescContent::Children(children),
    };
    let (mut outer, mut link, mut inner) = (Props::new(), Props::new(), Props::new());
    outer.set_row_index(index);
    outer.set_label("an order");
    link.set_href(Url::new(to).unwrap());
    inner.set_bold(bold);
    let words = vec![Desc::text("Order"), Desc::text(words)];
    let inside = known(Element::Box, inner, words);
    known(
        Element::Row,
        outer,
        vec![known(Element::LinkBox, link, vec![inside])],
    )
}

#[test]
fn a_producer_finds_the_template_of_what_it_describes() {
    let l = &Limits::DEFAULT;
    let rows = [
        row(3, "/a", "3", true),
        row(5, "/b", "5", true),
        row(6, "/c", "", true),
    ];
    let template = Template::of(&rows, l).unwrap();
    let op = Op::Template {
        id: template_id(1),
        template: template.clone(),
    };
    // What is the same in all of them is said once; the rest has a hole each.
    assert_eq!(
        op.to_string(),
        "template 1 3 0:row fallback=box label=\"an order\" row_index=$1 1:link_box fallback=box \
         href=$2 2:box bold=true 3:text \"Order\" 3:text $3"
    );
    let uses: Vec<Op> = rows
        .iter()
        .zip(0u32..)
        .map(|(row, i)| {
            TemplateUse {
                template: template_id(1),
                first: id(4 + 5 * i),
                attach: Attach::Under {
                    parent: id(1),
                    index: i,
                },
                values: template.values(row, l).unwrap(),
            }
            .into()
        })
        .collect();
    assert_eq!(
        uses[2].to_string(),
        "use_template 1 14 1 2 6 url:\"/c\" \"\""
    );
    // The page that says so is the one that describes them, ids and all.
    let mut page = ops(
        "create 1 list fallback=box\nset 1 total_rows=9 row_height=20\nroot 1\ncreate 2 list_rest fallback=box\ninsert 1 0 2\ncreate 3 text\ninsert 2 0 3",
    );
    page.push(op);
    page.extend(uses);
    let mut t = Tree::new();
    t.apply_snapshot(&encode(&page), l).unwrap();
    let mut described = Desc::of_tree(&t).unwrap();
    let DescContent::Children(children) = &mut described.content else {
        unreachable!()
    };
    children.pop();
    assert_eq!(*children, rows);
    assert_eq!(
        t.get(id(1)).unwrap().children(),
        [id(4), id(9), id(14), id(2)]
    );
}

/// The children of a described node that has some.
fn children(d: &mut Desc) -> &mut Vec<Desc> {
    match &mut d.content {
        DescContent::Children(c) => c,
        DescContent::Text(_) => panic!("a text"),
    }
}

#[test]
fn what_is_not_alike_has_no_template() {
    let l = &Limits::DEFAULT;
    let one = row(1, "/a", "1", true);
    let template = Template::of([&one, &row(2, "/b", "2", false)], l).unwrap();
    // One is alike with itself: its template has no hole.
    let alone = Template::of([&one], l).unwrap();
    assert_eq!(alone.holes(), []);
    assert_eq!(alone.values(&one, l), Some(vec![]));
    let no_text = DescContent::Text(String::new());
    type Change<'a> = (&'a str, &'a dyn Fn(&mut Desc));
    let changes: [Change<'_>; 9] = [
        ("another element", &|row| {
            children(row)[0].kind = NodeKind::Known(Element::Box);
        }),
        ("a property more, before", &|row| row.props.set_key("k")),
        ("a property more, after", &|row| row.props.set_tooltip("t")),
        ("a property less", &|row| {
            row.props.remove(Prop::RowIndex);
        }),
        ("another property of the type of one", &|row| {
            let link = &mut children(row)[0].props;
            link.remove(Prop::Href);
            link.set_src(Url::new("/a").unwrap());
        }),
        ("a node less", &|row| {
            children(&mut children(&mut children(row)[0])[0]).pop();
        }),
        ("a node more", &|row| children(row).push(Desc::text(""))),
        ("a node elsewhere", &|row| {
            let link = &mut children(row)[0];
            let last = children(&mut children(link)[0]).pop().unwrap();
            children(link).push(last);
        }),
        ("a box that is said to hold a text", &|row| {
            children(&mut children(row)[0])[0].content = no_text.clone();
        }),
    ];
    for (what, change) in changes {
        let mut other = one.clone();
        change(&mut other);
        assert_eq!(Template::of([&one, &other], l), None, "{what}");
        assert_eq!(Template::of([&other, &one], l), None, "{what}");
        assert_eq!(template.values(&other, l), None, "{what}");
        assert_eq!(alone.values(&other, l), None, "{what}");
        // Alike with itself, it has one of its own, unless no tree could hold it.
        let own = Template::of([&other, &other], l).is_some();
        assert_eq!(own, !what.contains("said"), "{what}");
    }
    assert_eq!(Template::of([], l), None);
    // What is the same in every use has to be so, a text that is empty too.
    for other in [
        row(2, "/a", "1", true),
        row(1, "/b", "1", true),
        row(1, "/a", "2", true),
        row(1, "/a", "1", false),
    ] {
        assert_eq!(alone.values(&other, l), None);
    }
    let empty = Template::of([&row(1, "/a", "", true)], l).unwrap();
    assert_eq!(empty.values(&one, l), None);
}

#[test]
fn a_producer_finds_none_past_the_bounds() {
    let rows = [row(1, "/a", "1", true), row(2, "/b", "2", false)];
    let template = Template::of(&rows, &Limits::DEFAULT).unwrap();
    assert_eq!((template.nodes().len(), template.holes().len()), (5, 4));
    let op = Op::Template {
        id: template_id(u32::MAX),
        template: template.clone(),
    };
    let size = op.encoded_len() - 2;
    let bound = |f: &dyn Fn(&mut Limits, usize), most: usize| {
        assert_eq!(
            Template::of(&rows, &limits(|l| f(l, most))),
            Some(template.clone())
        );
        assert_eq!(
            Template::of(&rows, &limits(|l| f(l, most - 1))),
            None,
            "{most}"
        );
    };
    bound(&|l, n| l.max_template_nodes = n, 5);
    bound(&|l, n| l.max_template_holes = n, 4);
    bound(&|l, n| l.max_template_bytes = n, size);
    let long = row(1, "/a", "eleven byte", true);
    let values = |most| template.values(&long, &limits(|l| l.max_hole_bytes = most));
    assert!(values(11).is_some());
    assert_eq!(values(10), None);
}

#[test]
fn a_hole_in_two_places_takes_one_value() {
    let node = |depth, element: Element, text, props| TemplateNode {
        depth,
        element: element.tag(),
        fallback: 0,
        text,
        props,
    };
    let key = PropSlot::Hole {
        tag: Prop::Key.tag(),
        hole: 1,
    };
    let nodes = vec![
        node(0, Element::Box, None, vec![key]),
        node(1, Element::Text, Some(TextSlot::Hole(1)), vec![]),
    ];
    let template = Template::new(nodes).unwrap();
    assert_eq!(template.holes(), [Some(HoleType::String)]);
    let desc = |key: &str, text: &str| {
        let mut p = Props::new();
        p.set_key(key);
        Desc::boxed(p, vec![Desc::text(text)])
    };
    let l = &Limits::DEFAULT;
    let a = HoleValue::String("a".into());
    assert_eq!(template.values(&desc("a", "a"), l), Some(vec![a]));
    assert_eq!(template.values(&desc("a", "b"), l), None);
}

#[test]
fn the_count_of_a_control_is_not_described() {
    let input = |edits: Option<u32>, text: &str| {
        let mut p = Props::new();
        p.set_name("who");
        if let Some(edits) = edits {
            p.set_edits(edits);
        }
        Desc {
            kind: NodeKind::Known(Element::TextInput),
            props: p,
            content: DescContent::Text(text.into()),
        }
    };
    let l = &Limits::DEFAULT;
    let template = Template::of([&input(Some(3), "a"), &input(None, "b")], l).unwrap();
    assert_eq!(template.nodes()[0].props.len(), 1);
    let b = HoleValue::String("c".into());
    assert_eq!(template.values(&input(Some(9), "c"), l), Some(vec![b]));
}

#[test]
fn nodes_that_are_no_template_make_none() {
    let node = |depth, element, text, props| TemplateNode {
        depth,
        element,
        fallback: 0,
        text,
        props,
    };
    let hole = |prop: Prop, hole| PropSlot::Hole {
        tag: prop.tag(),
        hole,
    };
    let bad = |why| Err(ErrorKind::BadTemplate { why });
    let boxed = |props| vec![node(0, 1, None, props)];
    assert_eq!(Template::new(vec![]), bad(TemplateError::Empty));
    assert_eq!(
        Template::new(vec![node(1, 1, None, vec![])]),
        bad(TemplateError::Depth { depth: 1 })
    );
    let two = vec![node(0, 1, None, vec![]), node(0, 1, None, vec![])];
    assert_eq!(Template::new(two), bad(TemplateError::Depth { depth: 0 }));
    assert_eq!(
        Template::new(vec![node(0, 0, None, vec![])]),
        Err(ErrorKind::ZeroElement)
    );
    let far = boxed(vec![hole(Prop::Key, 2)]);
    assert_eq!(
        Template::new(far),
        bad(TemplateError::UnusedHole { hole: 1 })
    );
    let last = boxed(vec![hole(Prop::Key, u32::MAX)]);
    assert_eq!(
        Template::new(last),
        bad(TemplateError::UnusedHole { hole: 1 })
    );
    let mixed = boxed(vec![hole(Prop::Key, 1), hole(Prop::Clickable, 1)]);
    assert_eq!(
        Template::new(mixed),
        bad(TemplateError::MixedHole { hole: 1 })
    );
    let none = Err(ErrorKind::HoleOutOfRange { hole: 0, holes: 0 });
    assert_eq!(Template::new(boxed(vec![hole(Prop::Key, 0)])), none);
    assert_eq!(
        Template::new(vec![node(0, 2, Some(TextSlot::Hole(0)), vec![])]),
        none
    );
    let twice = boxed(vec![hole(Prop::Key, 1), hole(Prop::Key, 2)]);
    assert_eq!(
        Template::new(twice),
        Err(ErrorKind::PropertiesOutOfOrder { tag: 1 })
    );
    let even = boxed(vec![PropSlot::Hole { tag: 2, hole: 1 }]);
    assert_eq!(
        Template::new(even),
        Err(ErrorKind::UnknownProperty { tag: 2 })
    );
    let text = boxed(vec![PropSlot::Hole { tag: 0, hole: 1 }]);
    assert_eq!(
        Template::new(text),
        Err(ErrorKind::PropertiesOutOfOrder { tag: 0 })
    );
    let wrong = PropSlot::Fixed(PropEntry::Value(Prop::Key, Value::Bool(true)));
    assert_eq!(
        Template::new(boxed(vec![wrong])),
        Err(ErrorKind::BadValue { prop: Prop::Key })
    );
}

#[test]
fn a_text_form_that_is_no_template_or_use_is_none() {
    for text in [
        "template",
        "template 1",
        "template 0 0 0:box",
        "template 1 0",
        "template 1 1 0:box",
        "template 1 0 0:text $1",
        "template 1 01 0:text $1",
        "template 1 1 0:text $01",
        "template 1 1 0:text $",
        "template 1 0 box",
        "template 1 0 1:box",
        "template 1 0 00:box",
        "template 1 0 0:nothing",
        "template 1 0 0:text \"a\" \"b\"",
        "template 1 0 0:text key=\"a\" \"b\"",
        "template 1 0 0:text \"b\" fallback=box",
        "template 1 0 0:text fallback=box fallback=box",
        "template 1 0 0:box label=\"a\" key=\"b\"",
        "template 1 0 key=\"b\"",
        "use_template 1 2",
        "use_template 1 2 3",
        "use_template 0 2 root",
        "use_template 1 0 root",
        "use_template 1 2 3 04",
        "use_template 1 2 root maybe",
        "use_template 1 2 root url:\"a:b\"",
        "use_template 1 2 root url:/a",
        "use_template 1 2 root enum:row",
        "use_template 1 2 root length:x\"00\"",
        "use_template 1 2 root 1em",
        "use_template 1 2 root #00",
    ] {
        assert!(Op::parse(text).is_err(), "{text}");
    }
}
