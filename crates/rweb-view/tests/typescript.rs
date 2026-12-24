//! The TypeScript producer (`sdk/typescript`) against this crate, both ways, on generated
//! trees: its snapshot of a description is the Rust producer's byte for byte; its patches,
//! applied by this crate's reader, turn each tree into the next; and its dump and HTML of a
//! tree are this crate's. To a reader that knows templates it writes this crate's batches too, and
//! its tree makes the same of them.
//!
//! It runs the package's built test script with Node, so it is ignored by default. With Node
//! installed and the package built (`npm ci --ignore-scripts && npm run build` in
//! `sdk/typescript`):
//!
//! ```text
//! cargo test -p rweb-view --test typescript -- --ignored
//! ```
//!
//! Without them it fails and says what is missing. `RWEB_NODE` names another `node` to use.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use proptest::prelude::*;
use rweb_view::url::Url;
use rweb_view::vocab::{MAX_QUIET_TIME, State};
use rweb_view::{
    BatchKind, Color, Desc, DescContent, Element, Length, Limits, NodeId, NodeKind, Op, Producer,
    Prop, PropEntry, Props, Tree, Value, parse_ops, template,
};
use serde_json::{Value as Json, json};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

// ---- the TypeScript side ------------------------------------------------------------------

/// What the TypeScript package made of one pair of descriptions.
#[derive(Debug)]
struct TsResult {
    snapshot: Vec<u8>,
    forward: Vec<u8>,
    back: Vec<u8>,
    dump: String,
    html: String,
}

fn node() -> String {
    std::env::var("RWEB_NODE").unwrap_or_else(|_| "node".to_owned())
}

/// Runs the package's cross script on `input`: what it writes.
fn run(input: &Json) -> Json {
    let script = repo_root().join("sdk/typescript/dist/test/cross.js");
    assert!(
        script.is_file(),
        "this test needs the built TypeScript package: no {}; run `npm ci --ignore-scripts && npm run build` in sdk/typescript",
        script.display()
    );
    let mut child = Command::new(node())
        .arg(&script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap_or_else(|e| {
            panic!(
                "this test needs Node: cannot run `{}` ({e}); install Node 20 or later, or name it in RWEB_NODE",
                node()
            )
        });
    // Writing all of stdin before reading stdout is safe: the script reads all of it first.
    child
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(input.to_string().as_bytes())
        .expect("node reads its input");
    let out = child.wait_with_output().expect("node runs");
    assert!(out.status.success(), "node failed: {}", out.status);
    serde_json::from_slice(&out.stdout).expect("node writes JSON")
}

/// What the package makes of `pairs`.
fn typescript(pairs: &[(Desc, Desc)]) -> Vec<TsResult> {
    let parsed = run(&json!({
        "cases": pairs.iter().map(|(a, b)| json!({ "a": desc_json(a), "b": desc_json(b) })).collect::<Vec<_>>(),
        "runs": [],
    }));
    assert_eq!(
        parsed["stylesheet"],
        rweb_view::html::stylesheet(),
        "the style sheet of a page"
    );
    parsed["results"]
        .as_array()
        .expect("a list of results")
        .iter()
        .map(|r| {
            if let Some(e) = r.get("error") {
                panic!("the TypeScript producer refused a description: {e}");
            }
            let hex = |k: &str| from_hex(r[k].as_str().expect("hex"));
            TsResult {
                snapshot: hex("snapshot"),
                forward: hex("forward"),
                back: hex("back"),
                dump: r["dump"].as_str().expect("a dump").to_owned(),
                html: r["html"].as_str().expect("HTML").to_owned(),
            }
        })
        .collect()
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex digits"))
        .collect()
}

/// A description as the cross script reads it: the element's name, the properties as the
/// text of a `set` (this crate's text form, which the script reads back), and the content.
fn desc_json(d: &Desc) -> Json {
    let element = d.kind.drawn().expect("a known element").name();
    let props = if d.props.is_empty() {
        String::new()
    } else {
        Op::Set {
            id: NodeId::new(1).expect("not zero"),
            props: d
                .props
                .iter()
                .map(|(p, v)| PropEntry::Value(p, v.clone()))
                .collect(),
        }
        .to_string()
    };
    let content = match &d.content {
        DescContent::Text(t) => Json::String(t.clone()),
        DescContent::Children(c) => Json::Array(c.iter().map(desc_json).collect()),
    };
    json!({ "element": element, "set": props, "content": content })
}

// ---- generated descriptions ---------------------------------------------------------------

/// Every property with the text of each value it is generated with, from the vocabulary file:
/// a property added there is generated here with no change to this test.
fn vocabulary() -> &'static Vec<(Prop, String, Vec<String>)> {
    static VOCAB: OnceLock<Vec<(Prop, String, Vec<String>)>> = OnceLock::new();
    VOCAB.get_or_init(|| {
        let text = std::fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vocabulary.json"),
        )
        .expect("the vocabulary file");
        let v: Json = serde_json::from_str(&text).expect("JSON");
        let enum_values = |name: &str| -> Vec<String> {
            v["enums"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|e| e["name"] == name)
                .flat_map(|e| e["values"].as_array().into_iter().flatten())
                .map(|x| x["name"].as_str().expect("a name").to_owned())
                .collect()
        };
        v["properties"]
            .as_array()
            .expect("properties")
            .iter()
            .map(|p| {
                let name = p["name"].as_str().expect("a name");
                let prop = *Prop::ALL
                    .iter()
                    .find(|x| x.name() == name)
                    .expect("the crate's tables are the vocabulary's");
                let ty = p["type"].as_str().expect("a type").to_owned();
                let values = ty
                    .strip_prefix("enum:")
                    .map(enum_values)
                    .unwrap_or_default();
                (prop, ty, values)
            })
            .collect()
    })
}

/// A value of type `ty` (enumerated values from `names`).
fn value(ty: &str, names: &[String], prop: Prop) -> BoxedStrategy<Value> {
    match ty {
        "bool" => any::<bool>().prop_map(Value::Bool).boxed(),
        "string" if prop == Prop::Shortcut => prop::sample::select(vec![
            "k",
            "shift-k",
            "secondary-shift-k",
            "secondary-enter",
            "?",
            "secondary-/",
        ])
        .prop_map(|s| Value::String(s.to_owned()))
        .boxed(),
        "string" => prop::sample::select(vec![
            "", "a", "b", "go", "é", "😀", "x\"y", "<&>'`", "\\", "\n\t", "\u{1b}", "a b",
        ])
        .prop_map(|s| Value::String(s.to_owned()))
        .boxed(),
        "url" => url().prop_map(Value::Url).boxed(),
        "count" if prop == Prop::HeadingLevel => (1u32..7).prop_map(Value::Count).boxed(),
        "count" if matches!(prop, Prop::ImageWidth | Prop::ImageHeight) => (1..=Limits::DEFAULT
            .max_image_side)
            .prop_map(Value::Count)
            .boxed(),
        "count" if State::ALL.iter().any(|s| s.opacity() == prop) => {
            (0u32..=100).prop_map(Value::Count).boxed()
        }
        "count" if prop == Prop::QuietTime => (0..=MAX_QUIET_TIME).prop_map(Value::Count).boxed(),
        "count" if prop == Prop::TotalRows => (0..=Limits::DEFAULT.max_total_rows)
            .prop_map(Value::Count)
            .boxed(),
        "count" if prop == Prop::RowHeight => (1..=Limits::DEFAULT.max_row_height)
            .prop_map(Value::Count)
            .boxed(),
        // Integers of every length the encoding has.
        "count" => prop_oneof![
            any::<u32>(),
            prop::sample::select(vec![0u32, 1, 127, 128, 16_383, 16_384, u32::MAX]),
        ]
        .prop_map(Value::Count)
        .boxed(),
        "color" => any::<u32>()
            .prop_map(|c| Value::Color(Color::from_rgba(c)))
            .boxed(),
        "length" => prop_oneof![
            (0u16..48).prop_map(Length::whole_px),
            // Any finite, non-negative binary32: the shortest-decimal writers must agree.
            any::<u32>().prop_filter_map("a finite non-negative length", |bits| Length::px(
                f32::from_bits(bits & 0x7fff_ffff)
            )),
            prop::sample::select(vec![0.1f32, 0.5, 1.0 / 3.0, 1e-45, 3.4e38, 16_777_217.0])
                .prop_map(|v| Length::px(v).expect("a length")),
        ]
        .prop_map(Value::Length)
        .boxed(),
        _ => {
            let names = names.to_vec();
            assert!(!names.is_empty(), "property {} has no values", prop.name());
            prop::sample::select(names)
                .prop_map(move |n| {
                    // The text form names the value; this crate reads it.
                    let ops = parse_ops(&format!("set 1 {}={n}", prop.name())).expect("a value");
                    match ops.into_iter().next() {
                        Some(Op::Set { props, .. }) => match props.into_iter().next() {
                            Some(PropEntry::Value(_, v)) => v,
                            other => panic!("not a value: {other:?}"),
                        },
                        other => panic!("not a set: {other:?}"),
                    }
                })
                .boxed()
        }
    }
}

fn url() -> impl Strategy<Value = Url> {
    prop::sample::select(vec![
        "/",
        "a?b='1'&c=2#d",
        "/caf%C3%A9",
        "https://shop.test/x",
        "HTTP://127.0.0.1:3000",
        "mailto:a@b.test",
    ])
    .prop_map(|u| Url::new(u).expect("a URL"))
}

fn props() -> impl Strategy<Value = Props> {
    let entry =
        prop::sample::select((0..vocabulary().len()).collect::<Vec<_>>()).prop_flat_map(|i| {
            let (prop, ty, names) = &vocabulary()[i];
            let prop = *prop;
            value(ty, names, prop).prop_map(move |v| (prop, v))
        });
    (
        prop::collection::vec(entry, 0..4),
        prop::option::of(prop::sample::select(vec!["k1", "k2", "k3"])),
    )
        .prop_map(|(entries, key)| {
            let mut p = Props::new();
            for (prop, v) in entries {
                // A control's name is given by its form (`form`), where names differ; its edit
                // count is the producer's to write, never a description's; and only a table's
                // first row may head it (`read`).
                if !matches!(prop, Prop::Key | Prop::Name | Prop::Edits | Prop::HeaderRow) {
                    p.set(prop, v).expect("a value of its type");
                }
            }
            if let Some(k) = key {
                p.set_key(k);
            }
            p
        })
}

fn made(element: Element, props: Props, content: DescContent) -> Desc {
    Desc {
        kind: NodeKind::Known(element),
        props,
        content,
    }
}

fn words() -> impl Strategy<Value = String> {
    prop::sample::select(vec!["", "x", "héllo", "<b>&\"</b>", "\nline", "a\nb"])
        .prop_map(str::to_owned)
}

/// A control, a button or a list with its options, without a name: lists choose one of their
/// options, or none of them.
fn control() -> impl Strategy<Value = Desc> {
    let text = (
        prop::sample::select(vec![Element::TextInput, Element::TextArea]),
        props(),
        words(),
    )
        .prop_map(|(e, p, t)| made(e, p, DescContent::Text(t)));
    let label = (
        prop::sample::select(vec![Element::Checkbox, Element::Switch, Element::Button]),
        props(),
        props(),
        words(),
    )
        .prop_map(|(e, p, inner, t)| {
            let label = Desc::boxed(inner, vec![Desc::text(t)]);
            made(e, p, DescContent::Children(vec![label]))
        });
    let list = (
        prop::sample::select(vec![Element::Select, Element::RadioGroup]),
        props(),
        prop::collection::vec((props(), words()), 0..4),
        prop::option::of(0usize..5),
    )
        .prop_map(|(e, mut p, options, chosen)| {
            if let Some(i) = chosen {
                p.set_value(format!("v{i}"));
            }
            let options = options
                .into_iter()
                .enumerate()
                .map(|(i, (mut p, t))| {
                    if i > 0 {
                        p.set_value(format!("v{i}"));
                    }
                    made(Element::Option, p, DescContent::Text(t))
                })
                .collect();
            made(e, p, DescContent::Children(options))
        });
    prop_oneof![text, label, list]
}

/// A form of controls, some with a name (each its own) and some in a box.
fn form() -> impl Strategy<Value = Desc> {
    (
        props(),
        prop::collection::vec((control(), any::<bool>(), any::<bool>()), 0..5),
    )
        .prop_map(|(p, controls)| {
            let controls = controls
                .into_iter()
                .enumerate()
                .map(|(i, (mut c, named, boxed))| {
                    if named {
                        c.props.set_name(format!("c{i}"));
                    }
                    if boxed {
                        Desc::boxed(Props::new(), vec![c])
                    } else {
                        c
                    }
                })
                .collect();
            made(Element::Form, p, DescContent::Children(controls))
        })
}

/// A paragraph or heading of runs.
fn lines() -> impl Strategy<Value = Desc> {
    let run = (
        prop::sample::select(vec![
            Element::Text,
            Element::Strong,
            Element::Emphasis,
            Element::Code,
            Element::Link,
            Element::Struck,
        ]),
        props(),
        url(),
        words(),
    )
        .prop_map(|(e, mut p, href, t)| {
            if e == Element::Link {
                p.set_href(href);
            }
            made(e, p, DescContent::Text(t))
        });
    (
        any::<bool>(),
        1u32..7,
        props(),
        prop::collection::vec(run, 0..6),
    )
        .prop_map(|(heading, level, mut p, runs)| {
            if heading {
                p.set_heading_level(level);
                made(Element::Heading, p, DescContent::Children(runs))
            } else {
                made(Element::Paragraph, p, DescContent::Children(runs))
            }
        })
}

/// A paragraph or heading, an image, or a card that is a link.
fn written() -> impl Strategy<Value = Desc> {
    let image =
        (props(), url(), 1u32..400, 1u32..400, words()).prop_map(|(mut p, src, w, h, t)| {
            p.set_src(src);
            p.set_image_width(w);
            p.set_image_height(h);
            made(Element::Image, p, DescContent::Text(t))
        });
    let plain = prop::sample::select(vec!["x", "a <b>"]).prop_map(Desc::text);
    let card = (props(), url(), prop::collection::vec(plain, 0..3)).prop_map(|(mut p, u, c)| {
        p.set_href(u);
        made(Element::LinkBox, p, DescContent::Children(c))
    });
    prop_oneof![2 => lines(), 1 => image, 1 => card]
}

/// Blocks to read, in one another, in an article or in a box.
fn read() -> impl Strategy<Value = Desc> {
    let text = (
        prop::sample::select(vec![Element::CodeBlock, Element::Picture, Element::Text]),
        props(),
        prop::option::of(url()),
        words(),
    )
        .prop_map(|(e, mut p, src, t)| {
            if let Some(src) = src {
                p.set_src(src);
            }
            made(e, p, DescContent::Text(t))
        });
    let rule = props().prop_map(|p| made(Element::Rule, p, DescContent::Children(Vec::new())));
    let leaf = prop_oneof![3 => lines(), 2 => text, 1 => rule];
    let block = leaf.prop_recursive(3, 24, 4, |inner| {
        let blocks = || prop::collection::vec(inner.clone(), 0..3);
        let items =
            (props(), prop::collection::vec((props(), blocks()), 0..4)).prop_map(|(p, items)| {
                let item = |(p, blocks)| made(Element::Item, p, DescContent::Children(blocks));
                let items = items.into_iter().map(item).collect();
                made(Element::ItemList, p, DescContent::Children(items))
            });
        let cells = prop::collection::vec((props(), blocks()), 0..4);
        let rows = prop::collection::vec((props(), cells), 0..4);
        let table = (props(), any::<bool>(), rows).prop_map(|(p, header, rows)| {
            let cell = |(p, blocks)| made(Element::TableCell, p, DescContent::Children(blocks));
            let row = |(i, (mut p, cells)): (usize, (Props, Vec<_>))| {
                p.set_header_row(header && i == 0);
                let cells = cells.into_iter().map(cell).collect();
                made(Element::TableRow, p, DescContent::Children(cells))
            };
            let rows = rows.into_iter().enumerate().map(row).collect();
            made(Element::Table, p, DescContent::Children(rows))
        });
        let around = prop::sample::select(vec![Element::Quote, Element::Figure]);
        let around =
            (around, props(), blocks()).prop_map(|(e, p, c)| made(e, p, DescContent::Children(c)));
        prop_oneof![items, table, around]
    });
    let root = prop::sample::select(vec![Element::Article, Element::Box]);
    (root, props(), prop::collection::vec(block, 0..5))
        .prop_map(|(e, p, c)| made(e, p, DescContent::Children(c)))
}

/// A disclosure and what it toggles (a box, a scroll container, a long list or its one row, or a
/// dialog, popover or menu, beside the disclosure or a node of its own), in a form: at most one in
/// a tree, for its key is its own.
fn disclosed() -> impl Strategy<Value = Desc> {
    let kind = prop::sample::select(vec![
        Element::Box,
        Element::Scroll,
        Element::List,
        Element::Row,
        Element::Dialog,
        Element::Popover,
        Element::Menu,
    ]);
    let beside = any::<bool>();
    (props(), props(), words(), kind, beside).prop_map(|(mut label, mut panel, t, kind, beside)| {
        label.set_toggles("panel");
        panel.set_key("panel");
        panel.remove(Prop::Anchor);
        if beside {
            label.set_key("label");
            panel.set_anchor("label");
        }
        let row = |mut p: Props| {
            p.set_row_index(0);
            let text = DescContent::Children(vec![Desc::text("shown or hidden")]);
            made(Element::Row, p, text)
        };
        let list = |mut p: Props, row| {
            p.set_total_rows(1);
            p.set_row_height(20);
            made(Element::List, p, DescContent::Children(vec![row]))
        };
        let panel = match kind {
            Element::List => list(panel, row(Props::new())),
            Element::Row => list(Props::new(), row(panel)),
            kind => {
                let text = DescContent::Children(vec![Desc::text("shown or hidden")]);
                made(kind, panel, text)
            }
        };
        made(
            Element::Form,
            Props::new(),
            DescContent::Children(vec![
                made(
                    Element::Disclosure,
                    label,
                    DescContent::Children(vec![Desc::text(t)]),
                ),
                panel,
            ]),
        )
    })
}

/// A scroll container, or a long list that holds some of its rows and says so.
fn long() -> impl Strategy<Value = Desc> {
    let plain = || prop::sample::select(vec!["x", "a <b>"]).prop_map(Desc::text);
    let scroll = (props(), prop::collection::vec(plain(), 0..3))
        .prop_map(|(p, c)| made(Element::Scroll, p, DescContent::Children(c)));
    let row = (props(), any::<bool>(), plain());
    let list = (
        props(),
        1u32..100,
        prop::collection::vec(row, 0..6),
        props(),
    )
        .prop_map(|(mut p, height, rows, rest)| {
            let total = u32::try_from(rows.len()).expect("a few rows");
            p.set_total_rows(total);
            p.set_row_height(height);
            let held = (0..total).zip(rows).filter(|(_, (_, held, _))| *held).map(
                |(i, (mut p, _, text))| {
                    p.set_row_index(i);
                    made(Element::Row, p, DescContent::Children(vec![text]))
                },
            );
            let mut children: Vec<Desc> = held.collect();
            if children.len() < total as usize {
                let c = DescContent::Children(vec![Desc::text("more")]);
                children.push(made(Element::ListRest, rest, c));
            }
            made(Element::List, p, DescContent::Children(children))
        });
    prop_oneof![1 => scroll, 2 => list]
}

fn desc() -> impl Strategy<Value = Desc> {
    let text = (
        props(),
        prop::sample::select(vec!["", "x", "héllo", "<b>&amp;</b>", "\0", "a\nb"]),
    )
        .prop_map(|(p, t)| {
            let mut d = Desc::text(t);
            d.props = p;
            d
        });
    let leaf = prop_oneof![
        4 => text,
        2 => props().prop_map(|p| Desc::boxed(p, Vec::new())),
        1 => control(),
        1 => form(),
        2 => written(),
        1 => long(),
        2 => read(),
    ];
    let tree = leaf.prop_recursive(4, 40, 5, |inner| {
        (props(), prop::collection::vec(inner, 0..5)).prop_map(|(p, c)| Desc::boxed(p, c))
    });
    // Most roots are boxes, so a patch keeps them.
    prop_oneof![
        4 => (props(), prop::collection::vec(tree.clone(), 0..4)).prop_map(|(p, c)| Desc::boxed(p, c)),
        2 => (disclosed(), prop::collection::vec(tree.clone(), 0..3)).prop_map(|(d, mut c)| {
            c.push(d);
            Desc::boxed(Props::new(), c)
        }),
        1 => tree,
    ]
}

/// A pair: two unrelated trees, or a tree and a variation of it (children reordered, one
/// dropped), so matches, moves and removals all happen. A long list as the root stays one: its
/// rows keep their order, and one is dropped only where something says that not all are there.
fn pair() -> impl Strategy<Value = (Desc, Desc)> {
    let rest = NodeKind::Known(Element::ListRest);
    prop_oneof![
        (desc(), desc()),
        (desc(), any::<u8>()).prop_map(move |(a, how)| {
            let mut b = a.clone();
            if let DescContent::Children(c) = &mut b.content {
                if b.kind == NodeKind::Known(Element::List) {
                    if c.len() > 1 && c.last().is_some_and(|last| last.kind == rest) {
                        c.remove(usize::from(how) % (c.len() - 1));
                    }
                    return (a, b);
                }
                match how % 3 {
                    0 => c.reverse(),
                    1 if !c.is_empty() => {
                        c.remove(usize::from(how) % c.len());
                    }
                    _ => {
                        let by = usize::from(!c.is_empty());
                        c.rotate_left(by);
                    }
                }
            }
            (a, b)
        }),
    ]
}

/// Pages of one reader, one after another, each with whether the reader asks for the whole view
/// first, and the limits it reads them with.
#[derive(Clone, Debug)]
struct Pages {
    limits: Limits,
    pages: Vec<(Desc, bool)>,
}

/// A description like `desc`: the same elements with the same properties, some with other values.
fn like(desc: Desc) -> BoxedStrategy<Desc> {
    let (kind, text) = (
        desc.kind,
        match &desc.content {
            DescContent::Text(t) => Some(t.clone()),
            DescContent::Children(_) => None,
        },
    );
    let props = desc.props.iter().map(|(prop, given)| {
        let (_, ty, names) = vocabulary()
            .iter()
            .find(|(p, ..)| *p == prop)
            .expect("a property of the vocabulary");
        let given = Just(given.clone());
        // What says where a row is among others stays.
        let other = match prop {
            Prop::RowIndex | Prop::TotalRows | Prop::RowHeight => given.clone().boxed(),
            _ => value(ty, names, prop),
        };
        prop_oneof![4 => given, 1 => other].prop_map(move |v| (prop, v))
    });
    let props: Vec<_> = props.collect();
    let content = match text {
        Some(t) => prop_oneof![Just(t), words()]
            .prop_map(DescContent::Text)
            .boxed(),
        None => {
            let children: Vec<_> = desc.children().iter().cloned().map(like).collect();
            children.prop_map(DescContent::Children).boxed()
        }
    };
    (props, content)
        .prop_map(move |(given, content)| {
            let mut props = Props::new();
            for (prop, v) in given {
                props.set(prop, v).expect("a value of its type");
            }
            Desc {
                kind,
                props,
                content,
            }
        })
        .boxed()
}

/// Lists whose rows are of a few kinds, one page after another of the same few.
fn pages_of_rows() -> impl Strategy<Value = Pages> {
    let plain = || {
        (props(), words()).prop_map(|(p, t)| {
            let mut d = Desc::text(t);
            d.props = p;
            d
        })
    };
    let inside = prop_oneof![
        3 => plain(),
        3 => (props(), prop::collection::vec(plain(), 0..4)).prop_map(|(p, c)| Desc::boxed(p, c)),
        2 => written(),
        1 => control(),
        1 => long(),
    ];
    let kind = (props(), prop::collection::vec(inside, 0..3))
        .prop_map(|(p, c)| made(Element::Row, p, DescContent::Children(c)));
    let pages = prop::collection::vec(kind, 1..4).prop_flat_map(|kinds| {
        let row = (0..kinds.len()).prop_flat_map(move |i| like(kinds[i].clone()));
        let page =
            (0u32..12, prop::collection::vec((1u32..3, row), 0..9)).prop_map(|(before, rows)| {
                let mut index = before;
                let rows = rows.into_iter().map(|(on, mut row)| {
                    index += on;
                    row.props.set_row_index(index);
                    row
                });
                let mut held: Vec<Desc> = rows.collect();
                held.push(made(
                    Element::ListRest,
                    Props::new(),
                    DescContent::Children(vec![]),
                ));
                let mut p = Props::new();
                p.set_total_rows(1000);
                p.set_row_height(20);
                made(Element::List, p, DescContent::Children(held))
            });
        prop::collection::vec((page, prop::bool::weighted(0.2)), 1..5)
    });
    let small = (0usize..4, 1usize..9, 0usize..8, 10usize..120, 0usize..8).prop_map(
        |(templates, nodes, holes, bytes, hole_bytes)| Limits {
            max_templates: templates,
            max_template_nodes: nodes,
            max_template_holes: holes,
            max_template_bytes: bytes,
            max_hole_bytes: hole_bytes,
            ..Limits::DEFAULT
        },
    );
    let few = (0usize..4).prop_map(|max_templates| Limits {
        max_templates,
        ..Limits::DEFAULT
    });
    let limits = prop_oneof![3 => Just(Limits::DEFAULT), 1 => few, 1 => small];
    (limits, pages).prop_map(|(limits, pages)| Pages { limits, pages })
}

// ---- the test -----------------------------------------------------------------------------

fn apply(tree: &mut Tree, snapshot: bool, bytes: &[u8]) {
    let limits = Limits::DEFAULT;
    let r = if snapshot {
        tree.apply_snapshot(bytes, &limits)
    } else {
        tree.apply_patch(bytes, &limits)
    };
    if let Err(e) = r {
        panic!("the reader refused a TypeScript batch: {e}");
    }
}

fn check(pairs: &[(Desc, Desc)]) {
    let results = typescript(pairs);
    assert_eq!(results.len(), pairs.len());
    for ((a, b), ts) in pairs.iter().zip(results) {
        let mut rust = rweb_view::Producer::new(Limits::DEFAULT);
        let first = rweb_view::encode(&rust.render(a).expect("a renders").ops);
        assert_eq!(ts.snapshot, first, "the snapshot of {a:?}");
        assert_eq!(ts.dump, rust.tree().dump(), "the dump of {a:?}");
        assert_eq!(
            ts.html,
            rweb_view::html::tree(rust.tree()),
            "the HTML of {a:?}"
        );

        // The reader, fed only TypeScript batches, holds what the Rust producer holds.
        let mut reader = Tree::new();
        apply(&mut reader, true, &ts.snapshot);
        let forward = rweb_view::encode(&rust.render(b).expect("b renders").ops);
        apply(&mut reader, false, &ts.forward);
        assert_eq!(reader, *rust.tree(), "a then b: {a:?} {b:?}");
        assert_eq!(ts.forward, forward, "the patch from {a:?} to {b:?}");
        let back = rweb_view::encode(&rust.render(a).expect("a renders").ops);
        apply(&mut reader, false, &ts.back);
        assert_eq!(reader, *rust.tree(), "b then a: {a:?} {b:?}");
        assert_eq!(ts.back, back, "the patch from {b:?} to {a:?}");
    }
}

/// What this crate sends a reader that knows templates for the pages of each of `all`, the
/// TypeScript producer sends too, byte for byte; and a TypeScript tree makes the same page of it.
fn check_templates(all: &[Pages]) {
    let mut sent = Vec::new();
    for Pages { limits, pages } in all {
        let mut rust = Producer::for_level(*limits, template::LEVEL);
        let steps = pages.iter().map(|(desc, whole)| {
            if *whole {
                rust.resync();
            }
            let sent = rust.render(desc).expect("it renders");
            let step = json!({
                "kind": match sent.kind {
                    BatchKind::Snapshot => "snapshot",
                    BatchKind::Patch => "patch",
                },
                "bytes": to_hex(&sent.encode()),
                "dump": rust.tree().dump(),
            });
            (step, json!({ "desc": desc_json(desc), "whole": whole }))
        });
        sent.push(steps.collect::<Vec<_>>());
    }
    let runs = all.iter().zip(&sent).map(|(Pages { limits: l, .. }, steps)| {
        json!({
            "limits": {
                "maxTemplates": l.max_templates,
                "maxTemplateNodes": l.max_template_nodes,
                "maxTemplateHoles": l.max_template_holes,
                "maxTemplateBytes": l.max_template_bytes,
                "maxHoleBytes": l.max_hole_bytes,
            },
            "steps": steps.iter().map(|(sent, page)| json!({ "page": page, "sent": sent })).collect::<Vec<_>>(),
        })
    });
    let parsed = run(&json!({ "cases": [], "runs": runs.collect::<Vec<_>>() }));
    let results = parsed["runs"].as_array().expect("a list of runs");
    assert_eq!(results.len(), all.len());
    for ((pages, sent), ts) in all.iter().zip(&sent).zip(results) {
        let ts = ts.as_array().expect("a list of steps");
        assert_eq!(ts.len(), sent.len());
        for (i, ((rust, _), ts)) in sent.iter().zip(ts).enumerate() {
            assert_eq!(ts, rust, "page {i} of {pages:?}");
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, ..ProptestConfig::default() })]

    #[test]
    #[ignore = "needs Node and the built TypeScript package; see the module's documentation"]
    fn typescript_matches_rust(pairs in prop::collection::vec(pair(), 1..24)) {
        check(&pairs);
    }

    #[test]
    #[ignore = "needs Node and the built TypeScript package; see the module's documentation"]
    fn typescript_sends_the_same_templates(
        pages in prop::collection::vec(pages_of_rows(), 1..24),
        pairs in prop::collection::vec(pair(), 0..6),
    ) {
        // Whatever a page holds, and pages that are lists of a few kinds of rows.
        let pairs = pairs.into_iter().map(|(a, b)| Pages {
            limits: Limits::DEFAULT,
            pages: vec![(a.clone(), false), (b, false), (a, true)],
        });
        check_templates(&pages.into_iter().chain(pairs).collect::<Vec<_>>());
    }
}
