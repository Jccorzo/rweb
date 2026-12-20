//! The conformance vectors in `vectors/`: batches as bytes, the text of each record, and the
//! canonical dump of the tree after each step (or the error that refuses it, with the tree
//! unchanged). Every encoder and reader of the format, in any language, must reproduce them.
//!
//! The vectors are generated from the sources below. After a change to them (or a deliberate
//! change of the format):
//!
//! ```text
//! RWEB_VIEW_BLESS=1 cargo test -p rweb-view --test vectors
//! ```

use std::fmt::Write as _;
use std::path::PathBuf;

use rweb_view::{
    Event, Limits, NodeId, Op, Tree, decode, decode_events, encode, encode_events, parse_ops,
};
use serde_json::Value as Json;

// ---- the sources ----------------------------------------------------------------------------

enum Input {
    /// Operations in the text form, one per line.
    Ops(&'static str),
    /// Raw bytes in hex, for input no operation can express.
    Bytes(&'static str),
}

struct Step {
    name: &'static str,
    snapshot: bool,
    input: Input,
    /// Whether the bytes are the tree's one encoding (a snapshot in canonical order).
    canonical: bool,
}

struct Source {
    file: &'static str,
    about: &'static str,
    steps: Vec<Step>,
}

const BASE: &str = r#"
create 1 box
set 1 key="list" flow=column gap=4px
root 1
create 2 text
text 2 "first"
insert 1 0 2
create 3 box
set 3 key="row" flow=row
insert 1 1 3
create 4 text
text 4 "second"
insert 3 0 4
"#;

fn base() -> Step {
    Step {
        name: "a small tree",
        snapshot: true,
        input: Input::Ops(BASE),
        canonical: true,
    }
}

fn patch(name: &'static str, ops: &'static str) -> Step {
    Step {
        name,
        snapshot: false,
        input: Input::Ops(ops),
        canonical: false,
    }
}

fn raw(name: &'static str, hex: &'static str) -> Step {
    Step {
        name,
        snapshot: false,
        input: Input::Bytes(hex),
        canonical: false,
    }
}

fn sources() -> Vec<Source> {
    vec![
        Source {
            file: "01-every-value.json",
            about: "A snapshot with both elements, every property, every value type and every enumerated value, in the canonical order.",
            steps: vec![Step {
                name: "every value",
                snapshot: true,
                canonical: true,
                input: Input::Ops(
                    r#"
create 1 box
set 1 key="app" label="Orders" role=alert flow=column padding_top=8px padding_right=16px padding_bottom=8px padding_left=16px gap=4px full_width=true full_height=true background=#ffffffff
root 1
create 2 box
set 2 key="go" role=button clickable=true flow=row grow=true align=center justify=between text_size=14px bold=true border_width=1px corner_radius=6px cursor=pointer text_color=#333333ff border_color=#aabbccff
insert 1 0 2
create 3 text
text 3 "Go \"now\"\n\u{1b} é 😀"
insert 2 0 3
create 4 box
set 4 clickable=false flow=block padding_top=0.5px justify=center bold=false background=#11223344
insert 1 1 4
create 5 text
insert 4 0 5
create 300 text
set 300 label="a long id"
text 300 "three hundred"
insert 1 2 300
"#,
                ),
            }],
        },
        Source {
            file: "02-patches.json",
            about: "Every operation in patches on one tree: properties set and cleared, text, a new subtree, moves within and across parents, a removed subtree, a new root over the old one, an empty patch, and a whole tree replaced.",
            steps: vec![
                base(),
                patch(
                    "set and clear properties",
                    "set 1 label=\"items\" gap=8px\nclear 1 flow",
                ),
                patch("set text", "text 4 \"changed\""),
                patch(
                    "insert a new subtree",
                    "create 5 box\nset 5 key=\"new\" bold=true\ninsert 1 2 5\ncreate 6 text\ntext 6 \"third\"\ninsert 5 0 6",
                ),
                patch("move within a parent", "insert 1 0 5"),
                patch("move across parents", "insert 3 1 2"),
                patch("remove a subtree", "remove 3"),
                patch(
                    "a new root over the old one",
                    "create 7 box\nset 7 key=\"frame\" padding_top=8px\nroot 7\ninsert 7 0 1",
                ),
                patch("an empty patch", ""),
                patch(
                    "replace the whole tree",
                    "remove 7\ncreate 8 text\ntext 8 \"gone\"\nroot 8",
                ),
                patch("remove the root", "remove 8"),
            ],
        },
        Source {
            file: "03-unknowns.json",
            about: "What a reader does with what it does not know: a skippable record, skippable properties, values from a later vocabulary (the property is cleared), and unknown elements with and without a fallback.",
            steps: vec![
                base(),
                patch(
                    "a skippable unknown record is ignored",
                    "?33 x\"0102\"\nset 1 bold=true",
                ),
                patch(
                    "a skippable unknown property is ignored",
                    "set 1 gap=8px ?47=x\"00ff\"",
                ),
                patch("clearing a skippable unknown property", "clear 1 gap ?47"),
                patch(
                    "an enumerated value from a later vocabulary clears the property",
                    "set 3 flow=x\"07\"",
                ),
                patch(
                    "a length in an unknown unit clears the property",
                    "set 1 gap=4px\nset 1 gap=x\"0900000041\"",
                ),
                patch(
                    "an unknown element with a box fallback holds children",
                    "create 9 ?40 fallback=box\ninsert 1 2 9\ncreate 10 text\ntext 10 \"inside\"\ninsert 9 0 10",
                ),
                patch(
                    "an unknown element with a text fallback holds text",
                    "create 11 ?42 fallback=text\ntext 11 \"as text\"\ninsert 1 3 11",
                ),
                patch(
                    "an unknown element without a fallback holds children",
                    "create 12 ?44\ninsert 1 4 12\ncreate 13 text\ntext 13 \"child\"\ninsert 12 0 13",
                ),
                patch(
                    "a known element ignores its fallback",
                    "create 14 text fallback=box\ninsert 3 1 14",
                ),
            ],
        },
        Source {
            file: "04-refused.json",
            about: "Batches a reader refuses, each with the byte offset and the error code; the tree stays as it was. The last step shows the tree still takes patches.",
            steps: vec![
                base(),
                raw("a record tag that may not be skipped", "2000"),
                raw("a property tag that may not be skipped", "040401300100"),
                raw("an integer in a longer form than it needs", "0c028300"),
                raw("an integer past 32 bits", "0c05ffffffff7f"),
                raw("a length past the end", "0c0903"),
                raw("bytes that end inside a record", "0c"),
                raw("bytes left over in a fixed payload", "0c020300"),
                raw("text that is not UTF-8", "08020280"),
                raw("a bool that is not 0 or 1", "040401150102"),
                raw("a negative zero length", "04080113050000000080"),
                raw("cleared tags out of ascending order", "0603011309"),
                patch(
                    "properties out of ascending order",
                    "set 1 gap=8px flow=row",
                ),
                raw("a zero id", "0c0100"),
                raw("a zero element tag", "0203090000"),
                patch("a create of an existing id", "create 1 box"),
                patch(
                    "an id used twice in one batch",
                    "remove 4\ncreate 4 text\ninsert 3 0 4",
                ),
                patch("a node that does not exist", "remove 99"),
                patch("text on a box", "text 1 \"x\""),
                patch("a child under a text node", "insert 2 0 4"),
                patch(
                    "a node under its own descendant",
                    "create 9 box\ninsert 3 0 9\ninsert 9 0 3",
                ),
                patch("the root as a child", "insert 3 0 1"),
                patch("a root that has a parent", "root 3"),
                patch("an index past the children", "create 9 text\ninsert 1 3 9"),
                patch("a node left outside the tree", "create 9 box"),
                patch(
                    "a refusal after valid changes undoes them all",
                    "set 1 bold=true\ntext 2 \"changed\"\nremove 3\ncreate 9 box",
                ),
                patch("the tree still takes patches", "text 2 \"still here\""),
            ],
        },
    ]
}

// ---- generating -----------------------------------------------------------------------------

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    assert!(s.len().is_multiple_of(2), "odd hex `{s}`");
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn q(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}

fn apply(t: &mut Tree, snapshot: bool, bytes: &[u8]) -> Result<(), rweb_view::Error> {
    let limits = Limits::default();
    if snapshot {
        t.apply_snapshot(bytes, &limits).map(|_| ())
    } else {
        t.apply_patch(bytes, &limits).map(|_| ())
    }
}

fn generate(src: &Source) -> String {
    let mut out = String::new();
    writeln!(out, "{{\n  \"about\": {},\n  \"steps\": [", q(src.about)).unwrap();
    let mut tree = Tree::new();
    for (i, step) in src.steps.iter().enumerate() {
        writeln!(out, "    {{").unwrap();
        writeln!(out, "      \"name\": {},", q(step.name)).unwrap();
        let kind = if step.snapshot { "snapshot" } else { "patch" };
        writeln!(out, "      \"kind\": \"{kind}\",").unwrap();
        let bytes = match &step.input {
            Input::Ops(text) => {
                let ops = parse_ops(text).unwrap_or_else(|e| panic!("{}: {e}", step.name));
                if step.canonical {
                    writeln!(out, "      \"canonical\": true,").unwrap();
                }
                writeln!(out, "      \"records\": [").unwrap();
                for (j, op) in ops.iter().enumerate() {
                    let comma = if j + 1 < ops.len() { "," } else { "" };
                    writeln!(
                        out,
                        "        [{}, \"{}\"]{comma}",
                        q(&op.to_string()),
                        hex(&encode(std::slice::from_ref(op)))
                    )
                    .unwrap();
                }
                writeln!(out, "      ],").unwrap();
                encode(&ops)
            }
            Input::Bytes(h) => {
                writeln!(out, "      \"bytes\": \"{h}\",").unwrap();
                unhex(h)
            }
        };
        if let Err(e) = apply(&mut tree, step.snapshot, &bytes) {
            writeln!(
                out,
                "      \"error\": {{ \"offset\": {}, \"code\": \"{}\" }},",
                e.offset,
                e.kind.code()
            )
            .unwrap();
        }
        let dump = tree.dump();
        let lines: Vec<String> = dump.lines().map(q).collect();
        if lines.is_empty() {
            writeln!(out, "      \"dump\": []").unwrap();
        } else {
            writeln!(
                out,
                "      \"dump\": [\n        {}\n      ]",
                lines.join(",\n        ")
            )
            .unwrap();
        }
        let comma = if i + 1 < src.steps.len() { "," } else { "" };
        writeln!(out, "    }}{comma}").unwrap();
    }
    writeln!(out, "  ]\n}}").unwrap();
    out
}

fn events_vector() -> String {
    let id = |n| NodeId::new(n).unwrap();
    let events = [
        Event::Click { node: id(2) },
        Event::Click { node: id(300) },
        Event::Unknown {
            tag: 3,
            node: id(5),
            payload: vec![0xab, 0xcd],
        },
    ];
    let mut out = String::new();
    out.push_str("{\n  \"about\": \"Events, as records of the same form as a batch's: a click, a click on a node whose id takes two bytes, and a skippable event this reader does not know (its tag, its node and the rest of its payload).\",\n  \"events\": [\n");
    for (i, e) in events.iter().enumerate() {
        let (name, rest) = match e {
            Event::Click { .. } => ("click".to_owned(), String::new()),
            Event::Unknown { tag, payload, .. } => (format!("?{tag}"), hex(payload)),
        };
        let comma = if i + 1 < events.len() { "," } else { "" };
        writeln!(
            out,
            "    {{ \"event\": \"{name}\", \"node\": {}, \"rest\": \"{rest}\", \"bytes\": \"{}\" }}{comma}",
            e.node(),
            hex(&encode_events(std::slice::from_ref(e)))
        )
        .unwrap();
    }
    out.push_str("  ]\n}\n");
    out
}

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vectors")
}

fn bless() -> bool {
    std::env::var_os("RWEB_VIEW_BLESS").is_some()
}

#[test]
fn the_vectors_are_current() {
    let mut files: Vec<(String, String)> = sources()
        .iter()
        .map(|s| (s.file.to_owned(), generate(s)))
        .collect();
    files.push(("05-events.json".to_owned(), events_vector()));
    for (file, generated) in files {
        let path = dir().join(&file);
        if bless() {
            std::fs::create_dir_all(dir()).unwrap();
            std::fs::write(&path, &generated).unwrap();
            continue;
        }
        let current = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            current == generated,
            "vectors/{file} is stale: run `RWEB_VIEW_BLESS=1 cargo test -p rweb-view --test vectors`"
        );
    }
}

// ---- checking, from the files alone ---------------------------------------------------------

fn vector_files() -> Vec<(String, Json)> {
    let mut out: Vec<(String, Json)> = std::fs::read_dir(dir())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .map(|p| {
            let text = std::fs::read_to_string(&p).unwrap();
            (
                p.file_name().unwrap().to_string_lossy().into_owned(),
                serde_json::from_str(&text).unwrap(),
            )
        })
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    assert!(out.len() >= 5, "the vectors are in vectors/");
    out
}

fn str_of<'a>(v: &'a Json, key: &str) -> &'a str {
    v[key].as_str().unwrap_or_else(|| panic!("`{key}` in {v}"))
}

#[test]
fn each_record_encodes_from_its_text_and_decodes_back() {
    let mut records = 0;
    for (file, v) in vector_files() {
        let Some(steps) = v["steps"].as_array() else {
            continue;
        };
        for step in steps {
            for r in step["records"].as_array().into_iter().flatten() {
                let text = r[0].as_str().unwrap();
                let bytes = unhex(r[1].as_str().unwrap());
                let op = Op::parse(text).unwrap_or_else(|e| panic!("{file}: {e}"));
                assert_eq!(encode(std::slice::from_ref(&op)), bytes, "{file}: `{text}`");
                // A refused step's records may not decode (that is what refuses them).
                if step.get("error").is_none() {
                    let decoded = decode(&bytes, &Limits::default()).unwrap();
                    assert_eq!(decoded, [op], "{file}: `{text}`");
                }
                records += 1;
            }
        }
    }
    assert!(records > 100, "{records}");
}

#[test]
fn each_step_decodes_to_its_dump_or_its_error() {
    let mut refusals = 0;
    for (file, v) in vector_files() {
        let Some(steps) = v["steps"].as_array() else {
            continue;
        };
        let mut tree = Tree::new();
        for step in steps {
            let name = str_of(step, "name");
            let bytes: Vec<u8> = match step["records"].as_array() {
                Some(records) => records
                    .iter()
                    .flat_map(|r| unhex(r[1].as_str().unwrap()))
                    .collect(),
                None => unhex(str_of(step, "bytes")),
            };
            let snapshot = str_of(step, "kind") == "snapshot";
            let before = tree.clone();
            match (apply(&mut tree, snapshot, &bytes), step.get("error")) {
                (Ok(()), None) => {}
                (Err(e), Some(expected)) => {
                    assert_eq!(
                        e.offset as u64,
                        expected["offset"].as_u64().unwrap(),
                        "{file}: {name}"
                    );
                    assert_eq!(e.kind.code(), str_of(expected, "code"), "{file}: {name}");
                    assert_eq!(tree, before, "{file}: {name}: the tree is unchanged");
                    refusals += 1;
                }
                (r, expected) => panic!("{file}: {name}: {r:?}, expected {expected:?}"),
            }
            let dump: Vec<&str> = step["dump"]
                .as_array()
                .unwrap()
                .iter()
                .map(|l| l.as_str().unwrap())
                .collect();
            assert_eq!(
                tree.dump().lines().collect::<Vec<_>>(),
                dump,
                "{file}: {name}"
            );
            if step.get("canonical").and_then(Json::as_bool) == Some(true) {
                assert_eq!(tree.snapshot(), bytes, "{file}: {name}: the one encoding");
            }
        }
    }
    assert!(refusals >= 20, "{refusals}");
}

#[test]
fn events_encode_and_decode() {
    for (file, v) in vector_files() {
        let Some(events) = v["events"].as_array() else {
            continue;
        };
        for e in events {
            let node = NodeId::new(u32::try_from(e["node"].as_u64().unwrap()).unwrap()).unwrap();
            let event = match str_of(e, "event") {
                "click" => Event::Click { node },
                other => Event::Unknown {
                    tag: other.strip_prefix('?').unwrap().parse().unwrap(),
                    node,
                    payload: unhex(str_of(e, "rest")),
                },
            };
            let bytes = unhex(str_of(e, "bytes"));
            assert_eq!(encode_events(std::slice::from_ref(&event)), bytes, "{file}");
            assert_eq!(
                decode_events(&bytes, &Limits::default()).unwrap(),
                [event],
                "{file}"
            );
        }
    }
}
