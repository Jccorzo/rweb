//! Text, links and images (`docs/VIEW.md`, section 15): where runs, links and images may be,
//! what each must have, which URLs a page may use, the bounds, what an older reader draws, and
//! what they are in HTML.

use rweb_view::control::focusable;
use rweb_view::url::{Url, UrlError};
use rweb_view::{
    Controls, Element, Error, ErrorKind, Limits, NodeId, NodeKind, Op, Prop, PropEntry, Tree,
    encode, html, parse_ops,
};

/// A page with a heading, a paragraph of every run, an image and a card that is a link.
const PAGE: &str = "\
create 1 box
root 1
create 2 heading fallback=box
set 2 heading_level=2
insert 1 0 2
create 3 text
text 3 \"Order 7\"
insert 2 0 3
create 4 paragraph fallback=box
set 4 key=\"about\" text_color=#333333ff
insert 1 1 4
create 5 text
text 5 \"It is \"
insert 4 0 5
create 6 strong fallback=text
text 6 \"paid\"
insert 4 1 6
create 7 emphasis fallback=text
text 7 \" and sent \"
insert 4 2 7
create 8 code fallback=text
text 8 \"A-7\"
insert 4 3 8
create 9 link fallback=text
set 9 label=\"All orders\" href=\"/orders?a=1&b='2'\"
text 9 \"back\"
insert 4 4 9
create 10 image fallback=text
set 10 src=\"/chair.png\" image_width=320 image_height=200
text 10 \"A <green> chair\"
insert 1 2 10
create 11 link_box fallback=box
set 11 padding_top=8px href=\"https://shop.test/chairs\"
insert 1 3 11
create 12 text
text 12 \"More chairs\"
insert 11 0 12";

fn id(n: u32) -> NodeId {
    NodeId::new(n).unwrap()
}

fn page() -> Tree {
    let mut t = Tree::new();
    t.apply_snapshot(&encode(&parse_ops(PAGE).unwrap()), &Limits::DEFAULT)
        .unwrap();
    t
}

/// The page with a long list after it, so that a patch is a small part of the tree.
fn long_page() -> Tree {
    let mut t = page();
    let mut ops = String::from("create 1000 box\ninsert 1 4 1000\n");
    for i in 1..=700 {
        ops += &format!("create {0} text\ninsert 1000 0 {0}\n", 1000 + i);
    }
    t.apply_patch(&encode(&parse_ops(&ops).unwrap()), &Limits::DEFAULT)
        .unwrap();
    t
}

/// Applies patch `ops` (as bytes) to the page: a refused one leaves it as it was. A reader
/// looks at the whole tree or only at what changed; either way it says the same.
fn patch_within(ops: &str, limits: &Limits) -> Result<Tree, ErrorKind> {
    patch_bytes(&encode(&parse_ops(ops).unwrap()), limits)
}

fn patch_bytes(bytes: &[u8], limits: &Limits) -> Result<Tree, ErrorKind> {
    let apply = |before: Tree| {
        let mut t = before.clone();
        match t.apply_patch(bytes, limits) {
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
        "in a long page"
    );
    result
}

fn patch(ops: &str) -> Result<Tree, ErrorKind> {
    patch_within(ops, &Limits::DEFAULT)
}

#[test]
fn runs_are_in_a_paragraph_or_heading_and_nothing_else_is() {
    let misplaced = |ops: &str, node: u32| {
        assert_eq!(patch(ops), Err(ErrorKind::Misplaced(id(node))), "{ops}");
    };
    for run in ["strong", "emphasis", "code"] {
        // In a box, in a link that is a box, and as the root.
        misplaced(&format!("create 20 {run} fallback=text\ninsert 1 0 20"), 20);
        misplaced(
            &format!("create 20 {run} fallback=text\ninsert 11 0 20"),
            20,
        );
        misplaced(
            &format!("remove 1\ncreate 20 {run} fallback=text\nroot 20"),
            20,
        );
        patch(&format!("create 20 {run} fallback=text\ninsert 2 1 20")).unwrap();
        // One this reader draws as a run is one.
        misplaced(
            &format!("create 20 ?1040 fallback={run}\ninsert 1 0 20"),
            20,
        );
    }
    misplaced(
        "create 20 link fallback=text\nset 20 href=\"/\"\ninsert 1 0 20",
        20,
    );
    misplaced("insert 1 0 6", 6);
    for (other, set) in [
        ("box", ""),
        ("button fallback=box", ""),
        ("checkbox fallback=box", ""),
        ("text_input fallback=text", ""),
        ("paragraph fallback=box", ""),
        ("heading fallback=box", "set 20 heading_level=1\n"),
        ("link_box fallback=box", "set 20 href=\"/\"\n"),
        (
            "image fallback=text",
            "set 20 src=\"/a.png\" image_width=1 image_height=1\n",
        ),
        ("?1040 fallback=box", ""),
        ("?1040", ""),
    ] {
        for holder in [2, 4] {
            misplaced(&format!("create 20 {other}\n{set}insert {holder} 0 20"), 20);
        }
    }
    // A run of a later vocabulary says it is text to a reader that does not know it.
    let later = patch("create 20 ?1040 fallback=text\ntext 20 \"new\"\ninsert 4 0 20").unwrap();
    assert!(
        html::tree(&later).contains(">newIt is <strong"),
        "{}",
        html::tree(&later)
    );
    // A text moves freely: it is a run where runs go.
    patch("insert 4 0 12").unwrap();
    patch("insert 1 0 3").unwrap();
}

#[test]
fn nothing_the_user_acts_on_is_inside_a_link_and_no_link_inside_a_label() {
    for (inside, set) in [
        ("button fallback=box", ""),
        ("checkbox fallback=box", ""),
        ("text_input fallback=text", ""),
        ("select fallback=box", ""),
        ("form fallback=box", ""),
        ("box", "set 20 clickable=true\n"),
        ("link_box fallback=box", "set 20 href=\"/\"\n"),
    ] {
        for deep in [false, true] {
            let (wrap, into) = match deep {
                true => ("create 30 box\ninsert 11 0 30\n", 30),
                false => ("", 11),
            };
            assert_eq!(
                patch(&format!(
                    "{wrap}create 20 {inside}\n{set}insert {into} 0 20"
                )),
                Err(ErrorKind::Misplaced(id(20))),
                "{inside}"
            );
        }
    }
    // A paragraph with a link in it is one too, however it gets there.
    assert_eq!(patch("insert 11 0 4"), Err(ErrorKind::Misplaced(id(9))));
    patch("remove 9\ninsert 11 0 4").unwrap();
    // A box already inside cannot become clickable.
    assert_eq!(
        patch("create 30 box\ninsert 11 0 30\nset 30 clickable=true"),
        Err(ErrorKind::Misplaced(id(30)))
    );
    let mut t = patch("create 30 box\ninsert 11 0 30").unwrap();
    let later = encode(&parse_ops("set 30 clickable=true").unwrap());
    assert_eq!(
        t.apply_patch(&later, &Limits::DEFAULT).unwrap_err().kind,
        ErrorKind::Misplaced(id(30))
    );
    for label in ["button", "checkbox", "switch"] {
        let ops = format!("create 20 {label} fallback=box\ninsert 1 0 20\n");
        assert_eq!(
            patch(&format!("{ops}insert 20 0 11")),
            Err(ErrorKind::Misplaced(id(11)))
        );
        assert_eq!(
            patch(&format!("{ops}insert 20 0 4")),
            Err(ErrorKind::Misplaced(id(9)))
        );
        patch(&format!("{ops}insert 20 0 2")).unwrap();
        // The same when the label was there before.
        let mut t = long_page();
        let mut apply = |ops: &str| {
            t.apply_patch(&encode(&parse_ops(ops).unwrap()), &Limits::DEFAULT)
                .map(|_| ())
                .map_err(|e| e.kind)
        };
        apply(&format!("{ops}create 21 box\ninsert 20 0 21")).unwrap();
        assert_eq!(
            apply("insert 21 0 11"),
            Err(ErrorKind::Misplaced(id(11))),
            "{label}"
        );
    }
    // A link inside a box with a click handler is a link: the click is not also the box's.
    patch("set 1 clickable=true").unwrap();
}

#[test]
fn a_node_has_what_its_element_must_have() {
    let missing = |node: u32, prop| ErrorKind::MissingProperty {
        node: id(node),
        prop,
    };
    for (element, into, props, last) in [
        ("heading fallback=box", 1, vec![], Prop::HeadingLevel),
        ("link fallback=text", 4, vec![], Prop::Href),
        ("link_box fallback=box", 1, vec![], Prop::Href),
        ("image fallback=text", 1, vec![], Prop::Src),
        (
            "image fallback=text",
            1,
            vec!["src=\"/a\"", "image_height=2"],
            Prop::ImageWidth,
        ),
        (
            "image fallback=text",
            1,
            vec!["src=\"/a\"", "image_width=2"],
            Prop::ImageHeight,
        ),
    ] {
        let set = match props.is_empty() {
            true => String::new(),
            false => format!("set 20 {}\n", props.join(" ")),
        };
        assert_eq!(
            patch(&format!("create 20 {element}\n{set}insert {into} 0 20")),
            Err(missing(20, last)),
            "{element}"
        );
    }
    // Nor can it lose it.
    for (node, prop) in [
        (2, Prop::HeadingLevel),
        (9, Prop::Href),
        (11, Prop::Href),
        (10, Prop::Src),
        (10, Prop::ImageWidth),
        (10, Prop::ImageHeight),
    ] {
        assert_eq!(
            patch(&format!("clear {node} {}", prop.name())),
            Err(missing(node, prop))
        );
        // Cleared and set again in one batch, it has it.
        let value = page()
            .get(id(node))
            .unwrap()
            .props()
            .get(prop)
            .unwrap()
            .clone();
        let ops = [
            Op::Clear {
                id: id(node),
                tags: vec![prop.tag()],
            },
            Op::Set {
                id: id(node),
                props: vec![PropEntry::Value(prop, value)],
            },
        ];
        assert_eq!(patch_bytes(&encode(&ops), &Limits::DEFAULT), Ok(page()));
    }
}

#[test]
fn an_unknown_property_does_not_say_which_fault_a_refusal_names() {
    // Of two nodes that are wrong the one that a change made so first is named, with what is wrong
    // with it, also when an unknown property was set on the other before: from bytes, and as
    // operations.
    let limits = Limits::DEFAULT;
    let mut before = page();
    let inside = parse_ops("create 20 box\ninsert 11 1 20").unwrap();
    before.apply_patch_ops(&inside, &limits).unwrap();
    for patch in [
        "set 11 ?1001=x\"01\"\nclear 9 href\nclear 11 href",
        "set 20 ?1001=x\"01\"\nclear 9 href\nset 20 clickable=true",
    ] {
        let ops = parse_ops(patch).unwrap();
        let bytes = encode(&ops);
        let refusal = Error {
            offset: bytes.len(),
            kind: ErrorKind::MissingProperty {
                node: id(9),
                prop: Prop::Href,
            },
        };
        let e = before.apply_patch(&bytes, &limits).unwrap_err();
        assert_eq!(e, refusal, "{patch}");
        let e = before.apply_patch_ops(&ops, &limits).unwrap_err();
        assert_eq!(e, refusal, "{patch}");
    }
}

#[test]
fn a_heading_s_level_and_an_image_s_sides_are_in_range() {
    let max = Limits::DEFAULT.max_image_side;
    for (node, prop, good, bad) in [
        (2, Prop::HeadingLevel, vec![1, 6], vec![0, 7, u32::MAX]),
        (
            10,
            Prop::ImageWidth,
            vec![1, max],
            vec![0, max + 1, u32::MAX],
        ),
        (
            10,
            Prop::ImageHeight,
            vec![1, max],
            vec![0, max + 1, u32::MAX],
        ),
    ] {
        for value in good {
            let t = patch(&format!("set {node} {}={value}", prop.name())).unwrap();
            let shown = t.get(id(node)).unwrap().props().get(prop).cloned();
            assert_eq!(shown, Some(rweb_view::Value::Count(value)));
        }
        for value in bad {
            let max = if prop == Prop::HeadingLevel { 6 } else { max };
            assert_eq!(
                patch(&format!("set {node} {}={value}", prop.name())),
                Err(ErrorKind::OutOfRange {
                    prop,
                    value,
                    min: 1,
                    max
                })
            );
        }
    }
}

/// A `set` of `prop` on `node` to the bytes `url`, which no producer of this crate can write.
fn set_url(node: u32, prop: Prop, url: &[u8]) -> Vec<u8> {
    encode(&[Op::Set {
        id: id(node),
        props: vec![PropEntry::Raw {
            tag: prop.tag(),
            payload: url.to_vec(),
        }],
    }])
}

#[test]
fn a_url_that_is_not_one_refuses_the_batch_and_never_reaches_html() {
    let bad: &[(&[u8], UrlError)] = &[
        (b"", UrlError::Empty),
        (b"javascript:alert(1)", UrlError::Scheme),
        (b"JAVASCRIPT:alert(1)", UrlError::Scheme),
        (b"data:text/html,x", UrlError::Scheme),
        (b"vbscript:x", UrlError::Scheme),
        (b"file:///etc/passwd", UrlError::Scheme),
        (b"java\tscript:alert(1)", UrlError::Character('\t')),
        (b" javascript:alert(1)", UrlError::Character(' ')),
        (b"//evil.test/", UrlError::NoScheme),
        (b"/\\evil.test/", UrlError::Character('\\')),
        (b"/\"onclick=x", UrlError::Character('"')),
        ("/caf\u{e9}".as_bytes(), UrlError::Character('\u{e9}')),
    ];
    for (node, prop) in [(9, Prop::Href), (11, Prop::Href), (10, Prop::Src)] {
        for &(url, why) in bad {
            assert_eq!(
                patch_bytes(&set_url(node, prop, url), &Limits::DEFAULT),
                Err(ErrorKind::BadUrl { prop, why }),
                "{url:?}"
            );
        }
        assert_eq!(
            patch_bytes(&set_url(node, prop, b"/\xff"), &Limits::DEFAULT),
            Err(ErrorKind::InvalidUtf8)
        );
        // On any element, drawn or not: what is read is checked.
        assert_eq!(
            patch_bytes(&set_url(1, prop, b"javascript:x"), &Limits::DEFAULT),
            Err(ErrorKind::BadUrl {
                prop,
                why: UrlError::Scheme
            })
        );
    }
    // The same through the text form, and whatever else the batch does.
    assert!(parse_ops("set 9 href=\"javascript:x\"").is_err());
    let mut batch = encode(&parse_ops("text 6 \"unpaid\"").unwrap());
    batch.extend(set_url(9, Prop::Href, b"javascript:x"));
    assert!(patch_bytes(&batch, &Limits::DEFAULT).is_err());
    // What a reader takes is what the HTML says.
    for good in ["/a", "?q=%22#x", "HTTP://127.0.0.1:1/", "mailto:a@b.c"] {
        let t = patch(&format!("set 9 href=\"{good}\"")).unwrap();
        assert!(html::tree(&t).contains(&format!(" href=\"{good}\"")));
    }
}

#[test]
fn the_bounds_on_text_and_images_hold_exactly() {
    let at = |f: &dyn Fn(&mut Limits)| {
        let mut l = Limits::DEFAULT;
        f(&mut l);
        l
    };
    // Five runs; the heading has one.
    let add = "create 20 text\ninsert 4 0 20";
    patch_within(add, &at(&|l| l.max_runs = 6)).unwrap();
    assert_eq!(
        patch_within(add, &at(&|l| l.max_runs = 5)),
        Err(ErrorKind::TooManyRuns {
            node: id(4),
            limit: 5
        })
    );
    // Moved in one piece, a paragraph is counted again.
    assert_eq!(
        patch_within("insert 1 0 4", &at(&|l| l.max_runs = 4)),
        Err(ErrorKind::TooManyRuns {
            node: id(4),
            limit: 4
        })
    );
    let url = |n: usize| format!("set 9 href=\"/{}\"", "a".repeat(n - 1));
    let limits = at(&|l| l.max_url_bytes = 32);
    patch_within(&url(32), &limits).unwrap();
    let long = Err(ErrorKind::UrlTooLong {
        bytes: 33,
        limit: 32,
    });
    assert_eq!(patch_within(&url(33), &limits), long);
    // Operations in memory are checked as their bytes are.
    let mut t = page();
    let refused = t.apply_patch_ops(&parse_ops(&url(33)).unwrap(), &limits);
    assert_eq!(refused.map_err(|e| e.kind), long.map(|_| ()));
    patch(&url(Limits::DEFAULT.max_url_bytes)).unwrap();

    let image = |n: u32, into: u32| {
        format!(
            "create {n} image fallback=text\n\
             set {n} src=\"/a.png\" image_width=1 image_height=1\ninsert {into} 0 {n}\n"
        )
    };
    let two = at(&|l| l.max_images = 2);
    let mut t = patch_within(&image(20, 11), &two).unwrap();
    let too_many = ErrorKind::TooManyImages {
        images: 3,
        limit: 2,
    };
    let apply = |t: &mut Tree, ops: &str| {
        t.apply_patch(&encode(&parse_ops(ops).unwrap()), &two)
            .map(|_| ())
            .map_err(|e| e.kind)
    };
    assert_eq!(apply(&mut t, &image(21, 1)), Err(too_many.clone()));
    // Refused, it left the count as it was; a removed one, alone or with its box, is gone.
    assert_eq!(apply(&mut t, &image(22, 1)), Err(too_many.clone()));
    assert_eq!(
        apply(&mut t, &format!("remove 11\n{}", image(23, 1))),
        Ok(())
    );
    assert_eq!(apply(&mut t, &image(24, 1)), Err(too_many));
    // A snapshot counts its own.
    let ops = t.snapshot();
    assert!(Tree::new().apply_snapshot(&ops, &two).is_ok());
}

#[test]
fn an_older_reader_draws_each_new_element_as_its_fallback() {
    // A reader of an earlier level knows none of them: it sees each as an element it does not
    // know, with the fallback the producer declared, and properties it skips.
    let ops: Vec<Op> = page()
        .snapshot_ops()
        .into_iter()
        .map(|op| match op {
            Op::Create {
                id,
                element,
                fallback,
            } if element >= Element::Paragraph.tag() => Op::Create {
                id,
                element: element + 1000,
                fallback,
            },
            Op::Set { id, props } => Op::Set {
                id,
                props: props
                    .into_iter()
                    .map(|p| match p {
                        PropEntry::Value(prop, v) if prop.level() == Prop::Href.level() => {
                            PropEntry::Raw {
                                tag: prop.tag() + 1000,
                                payload: v_bytes(prop, &v),
                            }
                        }
                        p => p,
                    })
                    .collect(),
            },
            op => op,
        })
        .collect();
    let mut older = Tree::new();
    older
        .apply_snapshot(&encode(&ops), &Limits::DEFAULT)
        .unwrap();
    let new = page();
    for e in Element::ALL {
        if e.level() != Element::Paragraph.level() {
            continue;
        }
        let fallback = e.fallback().expect("every new element has one");
        let ids: Vec<NodeId> = new
            .walk()
            .filter(|(_, n, _)| n.kind() == NodeKind::Known(e))
            .map(|(id, _, _)| id)
            .collect();
        assert!(!ids.is_empty(), "{e:?} is on the page");
        for id in ids {
            let n = older.get(id).unwrap();
            assert_eq!(n.kind().drawn(), Some(fallback), "{e:?}");
            assert_eq!(n.text(), new.get(id).unwrap().text(), "{e:?}");
        }
    }
    // Drawn, the runs of a paragraph are its text, an image its alternative text, and a link
    // its content, which leads nowhere.
    assert_eq!(
        html::tree(&older),
        "<div data-rweb-node=\"1\" class=\"rweb-box\">\
         <div data-rweb-node=\"2\" class=\"rweb-box\">Order 7</div>\
         <div data-rweb-node=\"4\" class=\"rweb-box\" style=\"color:#333333;\" \
         data-rweb-id=\"about\">It is paid and sent A-7back</div>\
         A &lt;green&gt; chair\
         <div data-rweb-node=\"11\" class=\"rweb-box\" style=\"padding-top:8px;\">More chairs</div>\
         </div>"
    );
}

/// The payload of property `prop` holding `v`: what follows its tag and length.
fn v_bytes(prop: Prop, v: &rweb_view::Value) -> Vec<u8> {
    let ops = [Op::Set {
        id: id(1),
        props: vec![PropEntry::Value(prop, v.clone())],
    }];
    // Tag, length, id, property tag, property length: one byte each at these sizes.
    encode(&ops)[5..].to_vec()
}

#[test]
fn text_links_and_images_are_the_platform_s_own_elements() {
    let t = page();
    let out = html::tree(&t);
    assert_eq!(
        out,
        "<div data-rweb-node=\"1\" class=\"rweb-box\">\
         <h2 data-rweb-node=\"2\" class=\"rweb-heading\" style=\"margin:0;\">Order 7</h2>\
         <p data-rweb-node=\"4\" class=\"rweb-text\" style=\"margin:0;color:#333333;\" \
         data-rweb-id=\"about\">It is <strong data-rweb-node=\"6\">paid</strong>\
         <em data-rweb-node=\"7\"> and sent </em><code data-rweb-node=\"8\">A-7</code>\
         <a data-rweb-node=\"9\" class=\"rweb-link\" aria-label=\"All orders\" \
         href=\"/orders?a=1&amp;b=&#39;2&#39;\">back</a></p>\
         <img data-rweb-node=\"10\" class=\"rweb-image\" \
         style=\"display:block;max-width:100%;object-fit:contain;\" src=\"/chair.png\" \
         alt=\"A &lt;green&gt; chair\" width=\"320\" height=\"200\">\
         <a data-rweb-node=\"11\" class=\"rweb-link-box\" \
         style=\"display:block;color:inherit;text-decoration:none;padding-top:8px;\" \
         href=\"https://shop.test/chairs\">More chairs</a></div>"
    );
    for (level, tag) in [(1, "h1"), (3, "h3"), (4, "h4"), (5, "h5"), (6, "h6")] {
        let t = patch(&format!("set 2 heading_level={level}")).unwrap();
        assert_eq!(html::shape(&t, id(2)).unwrap().tag, tag);
    }
    // Every attribute they have is one a reader of the DOM knows, in its order.
    for (n, _, _) in t.walk() {
        let Some(shape) = html::shape(&t, n) else {
            continue;
        };
        let order: Vec<usize> = shape
            .attrs
            .iter()
            .map(|(a, _)| html::ATTRIBUTES.iter().position(|x| x == a).unwrap())
            .collect();
        assert!(order.is_sorted(), "{:?}", shape.attrs);
    }
}

#[test]
fn a_change_to_a_property_names_every_attribute_it_changes() {
    let before = page();
    for (ops, node, prop) in [
        ("set 9 href=\"/x\"", 9, Prop::Href),
        ("set 11 href=\"/x\"", 11, Prop::Href),
        ("set 10 src=\"/x\"", 10, Prop::Src),
        ("set 10 image_width=9", 10, Prop::ImageWidth),
        ("set 10 image_height=9", 10, Prop::ImageHeight),
        ("set 4 gap=4px", 4, Prop::Gap),
        ("set 2 heading_level=3", 2, Prop::HeadingLevel),
    ] {
        let after = patch(ops).unwrap();
        let (a, b) = (
            html::shape(&before, id(node)).unwrap(),
            html::shape(&after, id(node)).unwrap(),
        );
        let changed: Vec<&str> = html::ATTRIBUTES
            .into_iter()
            .filter(|n| {
                a.attrs.iter().find(|(x, _)| x == n) != b.attrs.iter().find(|(x, _)| x == n)
            })
            .collect();
        assert_eq!(changed, html::affected(prop), "{ops}");
        assert_eq!(a.tag != b.tag, html::retags(prop), "{ops}");
    }
}

#[test]
fn links_are_reached_with_the_keyboard_in_tree_order() {
    let t = page();
    let order: Vec<u32> = Controls::new()
        .focus_order(&t)
        .into_iter()
        .map(NodeId::get)
        .collect();
    assert_eq!(order, [9, 11]);
    assert!(!focusable(&t, id(4)) && !focusable(&t, id(10)));
}

#[test]
fn a_url_is_made_only_by_its_check() {
    let mut p = rweb_view::Props::new();
    p.set_href(Url::new("/a").unwrap());
    assert_eq!(p.href().map(Url::as_str), Some("/a"));
    // A string is not one, whatever it says.
    assert!(
        p.set(Prop::Href, rweb_view::Value::String("/b".into()))
            .is_err()
    );
}
