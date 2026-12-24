//! The vocabulary file is the one definition of the format's tags. These tests regenerate what
//! is derived from it (the Rust tables in `src/vocab.rs` and the vocabulary section of
//! `docs/VIEW.md`) and fail when the checked-in copies are stale, and check the vocabulary
//! against `assigned-tags.txt`, the record of every tag ever assigned, so a tag can be added
//! but never reused or retyped.
//!
//! After changing `vocabulary.json` (and appending the new tags to `assigned-tags.txt`):
//!
//! ```text
//! RWEB_VIEW_BLESS=1 cargo test -p rweb-view --test vocabulary
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::PathBuf;

use serde_json::Value as Json;

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &PathBuf) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn bless() -> bool {
    std::env::var_os("RWEB_VIEW_BLESS").is_some()
}

// ---- the vocabulary, parsed ---------------------------------------------------------------

#[derive(Clone, Debug)]
struct Entry {
    name: String,
    tag: u32,
    level: u32,
    /// Operations and events: the payload; elements: the content; properties: the value type.
    ty: String,
    /// Commands: the capability the command needs (`none` for one that needs none).
    capability: String,
    /// Elements: the element a reader that does not know this one draws instead (empty for
    /// none).
    fallback: String,
    doc: String,
}

#[derive(Clone, Debug)]
struct Enum {
    name: String,
    level: u32,
    doc: String,
    values: Vec<Entry>,
}

#[derive(Clone, Debug)]
struct Vocabulary {
    level: u32,
    /// The highest level of what is sent without a look at the level its reader says.
    needed_level: u32,
    /// The schemes an absolute `url` value may have.
    url_schemes: Vec<String>,
    /// What a `url` value may hold besides ASCII letters and digits.
    url_characters: String,
    behaviours: Behaviours,
    operations: Vec<Entry>,
    elements: Vec<Entry>,
    enums: Vec<Enum>,
    properties: Vec<Entry>,
    events: Vec<Entry>,
    commands: Vec<Entry>,
}

/// The lists of what a page declares and the browser carries out by itself.
#[derive(Clone, Debug)]
struct Behaviours {
    /// The states a node's look may differ in, with what each is, in the order they are laid
    /// over each other.
    states: Vec<(String, String)>,
    /// The style properties each state may set.
    state_styles: Vec<String>,
    /// The longest quiet time of a text input, in milliseconds.
    max_quiet_time: u32,
    /// The keys a shortcut may name.
    shortcut_keys: Vec<String>,
    /// The keys it names by the character they type.
    typed_shortcut_keys: Vec<String>,
    /// The keys a page may not bind.
    reserved_keys: Vec<ReservedKey>,
}

/// A key a page may not bind.
#[derive(Clone, Debug)]
struct ReservedKey {
    /// The key with its modifiers.
    chord: String,
    /// Who does something with it: `browser`, `page` or `web`.
    by: String,
    /// What it does.
    doc: String,
}

fn behaviours(root: &Json) -> Behaviours {
    let what = "behaviours";
    let b = field(root, what, "vocabulary");
    Behaviours {
        states: field(b, "states", what)
            .as_array()
            .expect("`behaviours.states` is a list")
            .iter()
            .map(|s| (string(s, "name", what), string(s, "doc", what)))
            .collect(),
        state_styles: strings(b, "state_styles", what),
        max_quiet_time: number(b, "max_quiet_time", what),
        shortcut_keys: strings(b, "shortcut_keys", what),
        typed_shortcut_keys: strings(b, "typed_shortcut_keys", what),
        reserved_keys: field(b, "reserved_keys", what)
            .as_array()
            .expect("`behaviours.reserved_keys` is a list")
            .iter()
            .map(|k| ReservedKey {
                chord: string(k, "chord", what),
                by: string(k, "by", what),
                doc: string(k, "doc", what),
            })
            .collect(),
    }
}

fn strings(v: &Json, key: &str, what: &str) -> Vec<String> {
    field(v, key, what)
        .as_array()
        .unwrap_or_else(|| panic!("{what}: `{key}` is not a list"))
        .iter()
        .map(|s| {
            s.as_str()
                .unwrap_or_else(|| panic!("{what}: `{key}` holds a value that is no string"))
                .to_owned()
        })
        .collect()
}

fn field<'a>(v: &'a Json, key: &str, what: &str) -> &'a Json {
    v.get(key)
        .unwrap_or_else(|| panic!("{what}: missing field `{key}`"))
}

fn string(v: &Json, key: &str, what: &str) -> String {
    field(v, key, what)
        .as_str()
        .unwrap_or_else(|| panic!("{what}: `{key}` is not a string"))
        .to_owned()
}

fn number(v: &Json, key: &str, what: &str) -> u32 {
    let n = field(v, key, what)
        .as_u64()
        .unwrap_or_else(|| panic!("{what}: `{key}` is not a whole number"));
    u32::try_from(n).unwrap_or_else(|_| panic!("{what}: `{key}` is too large"))
}

fn entries(root: &Json, list: &str, tag_key: &str, ty_key: Option<&str>) -> Vec<Entry> {
    let items = field(root, list, "vocabulary")
        .as_array()
        .unwrap_or_else(|| panic!("`{list}` is not a list"));
    let mut out: Vec<Entry> = items
        .iter()
        .map(|item| {
            let name = string(item, "name", list);
            let what = format!("{list}.{name}");
            Entry {
                tag: number(item, tag_key, &what),
                level: number(item, "level", &what),
                ty: ty_key.map(|k| string(item, k, &what)).unwrap_or_default(),
                capability: if list == "commands" {
                    string(item, "capability", &what)
                } else {
                    String::new()
                },
                fallback: match (list, item.get("fallback")) {
                    ("elements", Some(_)) => string(item, "fallback", &what),
                    (_, Some(_)) => panic!("{what}: only an element has a fallback"),
                    (_, None) => String::new(),
                },
                doc: string(item, "doc", &what),
                name,
            }
        })
        .collect();
    out.sort_by_key(|e| e.tag);
    out
}

fn vocabulary() -> Vocabulary {
    let text = read(&crate_dir().join("vocabulary.json"));
    let root: Json = serde_json::from_str(&text).expect("vocabulary.json is JSON");
    let enums = field(&root, "enums", "vocabulary")
        .as_array()
        .expect("`enums` is a list")
        .iter()
        .map(|e| {
            let name = string(e, "name", "enums");
            let what = format!("enums.{name}");
            let mut values = entries(e, "values", "value", None);
            values.sort_by_key(|v| v.tag);
            Enum {
                level: number(e, "level", &what),
                doc: string(e, "doc", &what),
                values,
                name,
            }
        })
        .collect();
    let urls = field(&root, "urls", "vocabulary");
    let v = Vocabulary {
        level: number(&root, "level", "vocabulary"),
        needed_level: number(&root, "needed_level", "vocabulary"),
        url_schemes: field(urls, "schemes", "urls")
            .as_array()
            .expect("`urls.schemes` is a list")
            .iter()
            .map(|s| s.as_str().expect("a scheme is a string").to_owned())
            .collect(),
        url_characters: string(urls, "characters", "urls"),
        behaviours: behaviours(&root),
        operations: entries(&root, "operations", "tag", Some("payload")),
        elements: entries(&root, "elements", "tag", Some("content")),
        enums,
        properties: entries(&root, "properties", "tag", Some("type")),
        events: entries(&root, "events", "tag", Some("payload")),
        commands: entries(&root, "commands", "tag", Some("payload")),
    };
    check_well_formed(&v);
    v
}

fn is_ident(name: &str) -> bool {
    name.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn unique(what: &str, items: &[&Entry], tag_zero_ok: bool) {
    let mut names = BTreeSet::new();
    let mut tags = BTreeSet::new();
    for e in items {
        assert!(
            is_ident(&e.name),
            "{what}: `{}` is not a lowercase name",
            e.name
        );
        assert!(names.insert(&e.name), "{what}: `{}` twice", e.name);
        assert!(tags.insert(e.tag), "{what}: tag {} twice", e.tag);
        assert!(tag_zero_ok || e.tag != 0, "{what}: tag 0 is never assigned");
        assert!(
            (1..=4096).contains(&e.level),
            "{what}: `{}` has no level",
            e.name
        );
        assert!(!e.doc.is_empty(), "{what}: `{}` has no doc", e.name);
    }
}

fn check_well_formed(v: &Vocabulary) {
    assert!(
        !v.url_schemes.is_empty()
            && v.url_schemes
                .iter()
                .all(|s| s.bytes().all(|b| b.is_ascii_lowercase())),
        "`urls.schemes` are lowercase names"
    );
    // A URL is written into HTML and handed to parsers as it is: nothing that ends a value,
    // and nothing parsers remove or read as something else.
    assert!(
        v.url_characters
            .bytes()
            .all(|b| b.is_ascii_punctuation() && !b"\"<>\\^`{|}".contains(&b)),
        "`urls.characters` are the punctuation a URL holds as it is"
    );
    // Operations and commands are records of one stream: one tag space.
    let records: Vec<&Entry> = v.operations.iter().chain(&v.commands).collect();
    unique("operations and commands", &records, false);
    for op in &v.operations {
        assert_eq!(
            op.tag & 1,
            0,
            "operation `{}` must not be skippable",
            op.name
        );
    }
    for c in &v.commands {
        // A host that does not know a command answers it as unsupported: every command may be
        // skipped.
        assert_eq!(c.tag & 1, 1, "command `{}` must be skippable", c.name);
        assert!(
            matches!(
                c.capability.as_str(),
                "none"
                    | "OriginHttp"
                    | "OriginKvStore"
                    | "Navigator"
                    | "ClipboardRead"
                    | "ClipboardWrite"
                    | "FilePickerRead"
                    | "CrossOriginHttp"
            ),
            "command `{}`: capability `{}`",
            c.name,
            c.capability
        );
    }
    unique("elements", &v.elements.iter().collect::<Vec<_>>(), false);
    for e in &v.elements {
        assert!(
            matches!(e.ty.as_str(), "children" | "text"),
            "element `{}`: content `{}`",
            e.name,
            e.ty
        );
        if e.fallback.is_empty() {
            continue;
        }
        // A fallback is for a reader of an older level, which must know it; and it holds what
        // the element holds, so one batch suits both readers.
        let fallback = v
            .elements
            .iter()
            .find(|f| f.name == e.fallback)
            .unwrap_or_else(|| panic!("element `{}`: no fallback `{}`", e.name, e.fallback));
        assert!(
            fallback.level < e.level && fallback.fallback.is_empty(),
            "element `{}`: its fallback `{}` must be of an older level, without a fallback",
            e.name,
            fallback.name
        );
        assert_eq!(
            fallback.ty, e.ty,
            "element `{}`: its fallback `{}` must hold what it holds",
            e.name, fallback.name
        );
    }
    unique(
        "properties",
        &v.properties.iter().collect::<Vec<_>>(),
        false,
    );
    unique("events", &v.events.iter().collect::<Vec<_>>(), false);
    let mut enum_names = BTreeSet::new();
    for e in &v.enums {
        assert!(
            is_ident(&e.name) && enum_names.insert(&e.name),
            "enum `{}`",
            e.name
        );
        assert!(!e.values.is_empty(), "enum `{}` has no values", e.name);
        unique(
            &format!("enum {}", e.name),
            &e.values.iter().collect::<Vec<_>>(),
            true,
        );
    }
    assert!(
        v.enums.iter().any(|e| e.name == "unit"),
        "lengths need the `unit` enum"
    );
    for p in &v.properties {
        match p.ty.strip_prefix("enum:") {
            Some(name) => assert!(
                v.enums.iter().any(|e| e.name == name),
                "property `{}`: no enum `{name}`",
                p.name
            ),
            None => assert!(
                matches!(
                    p.ty.as_str(),
                    "bool" | "length" | "color" | "string" | "count" | "url"
                ),
                "property `{}`: type `{}`",
                p.name,
                p.ty
            ),
        }
    }
    let all = v
        .operations
        .iter()
        .chain(&v.elements)
        .chain(&v.properties)
        .chain(&v.events)
        .chain(&v.commands)
        .chain(v.enums.iter().flat_map(|e| &e.values));
    for e in all {
        assert!(e.level <= v.level, "`{}` is from a later level", e.name);
    }
    check_behaviours(v);
}

/// Every state may set every one of the listed styles, by a property of its own that has the
/// type of the node's own property of that name, and no property is named as one otherwise.
fn check_behaviours(v: &Vocabulary) {
    let b = &v.behaviours;
    let mut pairs = BTreeSet::new();
    for (state, doc) in &b.states {
        assert!(is_ident(state) && !doc.is_empty(), "state `{state}`");
        for style in &b.state_styles {
            let name = format!("{state}_{style}");
            let p = v
                .properties
                .iter()
                .find(|p| p.name == name)
                .unwrap_or_else(|| panic!("no property `{name}`"));
            if let Some(own) = v.properties.iter().find(|p| p.name == *style) {
                assert_eq!(p.ty, own.ty, "`{name}` is not of `{style}`'s type");
            }
            assert!(pairs.insert(name));
        }
    }
    for p in &v.properties {
        let prefixed = b.states.iter().any(|(s, _)| {
            p.name
                .strip_prefix(s.as_str())
                .is_some_and(|r| r.starts_with('_'))
        });
        assert!(
            !prefixed || pairs.contains(&p.name),
            "`{}` is no listed style of a state",
            p.name
        );
    }
    check_keys(b);
}

/// Every key is listed once, and every reserved one says who takes it, and what for.
fn check_keys(b: &Behaviours) {
    let mut keys = BTreeSet::new();
    for key in b.shortcut_keys.iter().chain(&b.typed_shortcut_keys) {
        assert!(!key.is_empty() && keys.insert(key), "key `{key}`");
    }
    assert!(
        b.typed_shortcut_keys.iter().all(|k| k.chars().count() == 1),
        "a key named by what it types is one character"
    );
    let mut reserved = BTreeSet::new();
    for k in &b.reserved_keys {
        assert!(reserved.insert(&k.chord), "`{}` is listed twice", k.chord);
        assert!(
            ["browser", "page", "web"].contains(&k.by.as_str()) && !k.doc.is_empty(),
            "`{}`",
            k.chord
        );
    }
}

// ---- names ----------------------------------------------------------------------------------

fn camel(name: &str) -> String {
    name.split('_')
        .map(|part| {
            let mut c = part.chars();
            match c.next() {
                Some(first) => first.to_ascii_uppercase().to_string() + c.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

fn upper(name: &str) -> String {
    name.to_ascii_uppercase()
}

/// The Rust type of a property value, as a `Value` variant name.
fn variant(ty: &str) -> String {
    match ty.strip_prefix("enum:") {
        Some(name) => camel(name),
        None => camel(ty),
    }
}

fn doc_line(out: &mut String, indent: &str, doc: &str) {
    // Docs are single sentences in the vocabulary; keep lines readable.
    let mut line = String::new();
    for word in doc.split_whitespace() {
        if !line.is_empty() && indent.len() + 4 + line.len() + 1 + word.len() > 96 {
            writeln!(out, "{indent}/// {line}").unwrap();
            line.clear();
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    writeln!(out, "{indent}/// {line}").unwrap();
}

// ---- the Rust tables ------------------------------------------------------------------------

fn tag_enum(out: &mut String, name: &str, doc: &str, items: &[Entry], content: bool) {
    doc_line(out, "", doc);
    writeln!(
        out,
        "#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]\npub enum {name} {{"
    )
    .unwrap();
    for e in items {
        doc_line(out, "    ", &e.doc);
        writeln!(out, "    {},", camel(&e.name)).unwrap();
    }
    writeln!(out, "}}\n\nimpl {name} {{").unwrap();
    writeln!(out, "    /// Every one, in tag order.").unwrap();
    let all: Vec<String> = items
        .iter()
        .map(|e| format!("Self::{}", camel(&e.name)))
        .collect();
    writeln!(
        out,
        "    pub const ALL: [Self; {}] = [{}];\n",
        items.len(),
        all.join(", ")
    )
    .unwrap();
    writeln!(
        out,
        "    /// Its tag.\n    pub const fn tag(self) -> u32 {{\n        match self {{"
    )
    .unwrap();
    for e in items {
        writeln!(out, "            Self::{} => {},", camel(&e.name), e.tag).unwrap();
    }
    writeln!(out, "        }}\n    }}\n").unwrap();
    writeln!(
        out,
        "    /// The one with tag `tag`.\n    pub const fn from_tag(tag: u32) -> Option<Self> {{\n        match tag {{"
    )
    .unwrap();
    for e in items {
        writeln!(
            out,
            "            {} => Some(Self::{}),",
            e.tag,
            camel(&e.name)
        )
        .unwrap();
    }
    writeln!(out, "            _ => None,\n        }}\n    }}\n").unwrap();
    name_fns(out, items);
    level_fn(out, items);
    if content {
        writeln!(
            out,
            "\n    /// What its nodes hold.\n    pub const fn content(self) -> Content {{\n        match self {{"
        )
        .unwrap();
        for e in items {
            let c = if e.ty == "text" { "Text" } else { "Children" };
            writeln!(out, "            Self::{} => Content::{c},", camel(&e.name)).unwrap();
        }
        writeln!(out, "        }}\n    }}").unwrap();
        writeln!(
            out,
            "\n    /// The element a reader of an older level draws instead, which a producer declares\n    /// when it creates one.\n    pub const fn fallback(self) -> Option<Self> {{\n        match self {{"
        )
        .unwrap();
        for e in items {
            if e.fallback.is_empty() {
                writeln!(out, "            Self::{} => None,", camel(&e.name)).unwrap();
            } else {
                writeln!(
                    out,
                    "            Self::{} => Some(Self::{}),",
                    camel(&e.name),
                    camel(&e.fallback)
                )
                .unwrap();
            }
        }
        writeln!(out, "        }}\n    }}").unwrap();
    }
}

fn name_fns(out: &mut String, items: &[Entry]) {
    writeln!(
        out,
        "    /// Its name in the vocabulary.\n    pub const fn name(self) -> &'static str {{\n        match self {{"
    )
    .unwrap();
    for e in items {
        writeln!(
            out,
            "            Self::{} => \"{}\",",
            camel(&e.name),
            e.name
        )
        .unwrap();
    }
    writeln!(out, "        }}\n    }}\n").unwrap();
    writeln!(
        out,
        "    /// The one named `name`.\n    pub fn from_name(name: &str) -> Option<Self> {{\n        match name {{"
    )
    .unwrap();
    for e in items {
        writeln!(
            out,
            "            \"{}\" => Some(Self::{}),",
            e.name,
            camel(&e.name)
        )
        .unwrap();
    }
    writeln!(out, "            _ => None,\n        }}\n    }}\n").unwrap();
}

fn level_fn(out: &mut String, items: &[Entry]) {
    writeln!(
        out,
        "    /// The vocabulary level it appeared in.\n    pub const fn level(self) -> u32 {{\n        match self {{"
    )
    .unwrap();
    for e in items {
        writeln!(out, "            Self::{} => {},", camel(&e.name), e.level).unwrap();
    }
    writeln!(out, "        }}\n    }}").unwrap();
}

fn value_enum(out: &mut String, e: &Enum) {
    let name = camel(&e.name);
    doc_line(out, "", &e.doc);
    writeln!(
        out,
        "#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]\npub enum {name} {{"
    )
    .unwrap();
    for v in &e.values {
        doc_line(out, "    ", &v.doc);
        writeln!(out, "    {},", camel(&v.name)).unwrap();
    }
    writeln!(out, "}}\n\nimpl {name} {{").unwrap();
    let all: Vec<String> = e
        .values
        .iter()
        .map(|v| format!("Self::{}", camel(&v.name)))
        .collect();
    writeln!(
        out,
        "    /// Every value, in order.\n    pub const ALL: [Self; {}] = [{}];\n",
        e.values.len(),
        all.join(", ")
    )
    .unwrap();
    writeln!(
        out,
        "    /// Its number on the wire.\n    pub const fn value(self) -> u32 {{\n        match self {{"
    )
    .unwrap();
    for v in &e.values {
        writeln!(out, "            Self::{} => {},", camel(&v.name), v.tag).unwrap();
    }
    writeln!(out, "        }}\n    }}\n").unwrap();
    writeln!(
        out,
        "    /// The value numbered `value`.\n    pub const fn from_value(value: u32) -> Option<Self> {{\n        match value {{"
    )
    .unwrap();
    for v in &e.values {
        writeln!(
            out,
            "            {} => Some(Self::{}),",
            v.tag,
            camel(&v.name)
        )
        .unwrap();
    }
    writeln!(out, "            _ => None,\n        }}\n    }}\n").unwrap();
    name_fns(out, &e.values);
    level_fn(out, &e.values);
    writeln!(out, "}}\n").unwrap();
}

/// The states a node's look may differ in, and the property that sets each style in each.
fn state_enum(out: &mut String, b: &Behaviours) {
    doc_line(
        out,
        "",
        "A state of a node in which its look may differ (`docs/VIEW.md`, section 17).",
    );
    writeln!(
        out,
        "#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]\npub enum State {{"
    )
    .unwrap();
    for (s, doc) in &b.states {
        doc_line(out, "    ", doc);
        writeln!(out, "    {},", camel(s)).unwrap();
    }
    let all: Vec<String> = b
        .states
        .iter()
        .map(|(s, _)| format!("Self::{}", camel(s)))
        .collect();
    writeln!(
        out,
        "}}\n\nimpl State {{\n    /// Every one, in the order they are laid over each other: where two apply, the later one's\n    /// style shows.\n    pub const ALL: [Self; {}] = [{}];\n",
        all.len(),
        all.join(", ")
    )
    .unwrap();
    writeln!(
        out,
        "    /// Its name in the vocabulary.\n    pub const fn name(self) -> &'static str {{\n        match self {{"
    )
    .unwrap();
    for (s, _) in &b.states {
        writeln!(out, "            Self::{} => \"{s}\",", camel(s)).unwrap();
    }
    writeln!(out, "        }}\n    }}\n").unwrap();
    for style in &b.state_styles {
        writeln!(
            out,
            "    /// The property that sets `{style}` in it.\n    pub const fn {style}(self) -> Prop {{\n        match self {{"
        )
        .unwrap();
        for (s, _) in &b.states {
            writeln!(
                out,
                "            Self::{} => Prop::{},",
                camel(s),
                camel(&format!("{s}_{style}"))
            )
            .unwrap();
        }
        writeln!(out, "        }}\n    }}\n").unwrap();
    }
    writeln!(
        out,
        "    /// The state property `prop` sets a style of, if it does.\n    pub const fn of(prop: Prop) -> Option<Self> {{\n        match prop {{"
    )
    .unwrap();
    for (s, _) in &b.states {
        let props: Vec<String> = b
            .state_styles
            .iter()
            .map(|style| format!("Prop::{}", camel(&format!("{s}_{style}"))))
            .collect();
        writeln!(
            out,
            "            {} => Some(Self::{}),",
            props.join(" | "),
            camel(s)
        )
        .unwrap();
    }
    writeln!(out, "            _ => None,\n        }}\n    }}\n}}\n").unwrap();
}

fn behaviour_bounds(out: &mut String, b: &Behaviours) {
    writeln!(
        out,
        "/// The longest `quiet_time` a text input may ask for, in milliseconds (`docs/VIEW.md`, section\n/// 17).\npub const MAX_QUIET_TIME: u32 = {};\n",
        b.max_quiet_time
    )
    .unwrap();
}

fn behaviour_keys(out: &mut String, b: &Behaviours) {
    let list = |out: &mut String, keys: &[String]| {
        for row in keys.chunks(12) {
            let row: Vec<String> = row.iter().map(|k| format!("{k:?}")).collect();
            writeln!(out, "    {},", row.join(", ")).unwrap();
        }
        writeln!(out, "];\n").unwrap();
    };
    writeln!(
        out,
        "/// The keys a `shortcut` may name, with or without `shift` ([`crate::behaviour::Shortcut`]).\npub const SHORTCUT_KEYS: [&str; {}] = [",
        b.shortcut_keys.len()
    )
    .unwrap();
    list(out, &b.shortcut_keys);
    writeln!(
        out,
        "/// The keys a `shortcut` may name by the character they type, so without `shift`.\npub const TYPED_SHORTCUT_KEYS: [&str; {}] = [",
        b.typed_shortcut_keys.len()
    )
    .unwrap();
    list(out, &b.typed_shortcut_keys);
    writeln!(
        out,
        "/// The keys a page may not bind, each with who does something with it: the one list of them.\n/// The browser binds its own shortcuts from it.\npub const RESERVED_KEYS: [(&str, KeyOwner); {}] = [",
        b.reserved_keys.len()
    )
    .unwrap();
    for k in &b.reserved_keys {
        writeln!(
            out,
            "    // {}\n    ({:?}, KeyOwner::{}),",
            k.doc,
            k.chord,
            camel(&k.by)
        )
        .unwrap();
    }
    writeln!(out, "];\n").unwrap();
}

fn generate_rust(v: &Vocabulary) -> String {
    let mut out = String::new();
    out.push_str(
        "// @generated by `tests/vocabulary.rs` from `vocabulary.json`. Do not edit: change the\n\
         // vocabulary file and run `RWEB_VIEW_BLESS=1 cargo test -p rweb-view --test vocabulary`.\n\n\
         //! The vocabulary's tables, generated from `vocabulary.json`: record tags, elements,\n\
         //! properties, enumerated values and events. `docs/VIEW.md` describes each.\n\n\
         use crate::behaviour::KeyOwner;\n\
         use crate::url::Url;\n\
         use crate::value::{Color, Content, Length, Props};\n\n",
    );
    writeln!(
        out,
        "/// The vocabulary level this crate reads and writes.\npub const LEVEL: u32 = {};\n",
        v.level
    )
    .unwrap();
    writeln!(
        out,
        "/// The highest level that has something a page is sent, or sends, without a look at the level\n\
         /// the other side says it reads: the level a guest module says it needs (`docs/GUEST.md`,\n\
         /// section 10). What is of a later level goes only to a reader that says it reads it.\n\
         pub const NEEDED_LEVEL: u32 = {};\n",
        v.needed_level
    )
    .unwrap();
    writeln!(
        out,
        "/// The schemes an absolute URL in a page or document may have: the one list of them\n/// ([`crate::url`]).\npub const URL_SCHEMES: [&str; {}] = {:?};\n",
        v.url_schemes.len(),
        v.url_schemes
    )
    .unwrap();
    writeln!(
        out,
        "/// The characters a URL holds as they are, besides ASCII letters and digits.\npub const URL_CHARACTERS: &str = {:?};\n",
        v.url_characters
    )
    .unwrap();

    writeln!(
        out,
        "/// The record tags of a batch's operations.\npub mod op {{"
    )
    .unwrap();
    for (i, e) in v.operations.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        doc_line(&mut out, "    ", &format!("`{}`: {}", e.name, e.doc));
        writeln!(out, "    pub const {}: u32 = {};", upper(&e.name), e.tag).unwrap();
    }
    writeln!(out, "}}\n").unwrap();

    writeln!(
        out,
        "/// The record tags of commands: the requests a guest page makes (`docs/GUEST.md`). They\n/// share the operations' tag space.\npub mod command {{"
    )
    .unwrap();
    for (i, e) in v.commands.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        doc_line(&mut out, "    ", &format!("`{}`: {}", e.name, e.doc));
        writeln!(out, "    pub const {}: u32 = {};", upper(&e.name), e.tag).unwrap();
    }
    writeln!(out, "}}\n").unwrap();

    writeln!(out, "/// The record tags of events.\npub mod event {{").unwrap();
    for e in &v.events {
        doc_line(&mut out, "    ", &format!("`{}`: {}", e.name, e.doc));
        writeln!(out, "    pub const {}: u32 = {};", upper(&e.name), e.tag).unwrap();
    }
    writeln!(out, "}}\n").unwrap();

    tag_enum(
        &mut out,
        "Element",
        "An element: what a node is.",
        &v.elements,
        true,
    );
    writeln!(out, "}}\n").unwrap();

    for e in &v.enums {
        value_enum(&mut out, e);
    }

    state_enum(&mut out, &v.behaviours);
    behaviour_bounds(&mut out, &v.behaviours);
    behaviour_keys(&mut out, &v.behaviours);

    // The value types properties use, in first use.
    let mut types: Vec<String> = vec![
        "bool".into(),
        "length".into(),
        "color".into(),
        "string".into(),
        "count".into(),
    ];
    for p in &v.properties {
        if !types.contains(&p.ty) {
            types.push(p.ty.clone());
        }
    }
    writeln!(
        out,
        "/// The type of a property's value.\n#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]\npub enum ValueType {{"
    )
    .unwrap();
    for t in &types {
        let doc = match t.as_str() {
            "bool" => "True or false.".to_owned(),
            "length" => "A unit and a number.".to_owned(),
            "color" => "Red, green, blue and alpha.".to_owned(),
            "string" => "UTF-8 text.".to_owned(),
            "count" => "A whole number, 0 to 2^32 - 1.".to_owned(),
            "url" => "A URL a page may lead to or load ([`crate::url`]).".to_owned(),
            other => format!("A value of the `{}` enum.", &other[5..]),
        };
        doc_line(&mut out, "    ", &doc);
        writeln!(out, "    {},", variant(t)).unwrap();
    }
    writeln!(
        out,
        "}}\n\nimpl ValueType {{\n    /// Its name in the vocabulary.\n    pub const fn name(self) -> &'static str {{\n        match self {{"
    )
    .unwrap();
    for t in &types {
        writeln!(out, "            Self::{} => \"{t}\",", variant(t)).unwrap();
    }
    writeln!(out, "        }}\n    }}\n}}\n").unwrap();

    writeln!(
        out,
        "/// A property's value.\n#[derive(Clone, Debug, PartialEq, Eq)]\npub enum Value {{"
    )
    .unwrap();
    for t in &types {
        let inner = match t.as_str() {
            "bool" => "bool".to_owned(),
            "length" => "Length".to_owned(),
            "color" => "Color".to_owned(),
            "string" => "String".to_owned(),
            "count" => "u32".to_owned(),
            "url" => "Url".to_owned(),
            other => camel(&other[5..]),
        };
        doc_line(&mut out, "    ", &format!("A `{t}`."));
        writeln!(out, "    {}({inner}),", variant(t)).unwrap();
    }
    writeln!(
        out,
        "}}\n\nimpl Value {{\n    /// Its type.\n    pub const fn ty(&self) -> ValueType {{\n        match self {{"
    )
    .unwrap();
    for t in &types {
        writeln!(
            out,
            "            Self::{}(_) => ValueType::{},",
            variant(t),
            variant(t)
        )
        .unwrap();
    }
    writeln!(out, "        }}\n    }}\n").unwrap();
    let enums: Vec<&String> = types.iter().filter(|t| t.starts_with("enum:")).collect();
    writeln!(
        out,
        "    /// The number of an enumerated value.\n    pub(crate) const fn enum_code(&self) -> Option<u32> {{\n        match self {{"
    )
    .unwrap();
    for t in &enums {
        writeln!(
            out,
            "            Self::{}(v) => Some(v.value()),",
            variant(t)
        )
        .unwrap();
    }
    writeln!(out, "            _ => None,\n        }}\n    }}\n").unwrap();
    writeln!(
        out,
        "    /// The value of enumerated type `ty` numbered `code`.\n    pub(crate) const fn from_enum_code(ty: ValueType, code: u32) -> Option<Self> {{\n        match ty {{"
    )
    .unwrap();
    for t in &enums {
        let n = variant(t);
        writeln!(
            out,
            "            ValueType::{n} => match {n}::from_value(code) {{\n                Some(v) => Some(Self::{n}(v)),\n                None => None,\n            }},"
        )
        .unwrap();
    }
    writeln!(out, "            _ => None,\n        }}\n    }}\n").unwrap();
    writeln!(
        out,
        "    /// The name of an enumerated value.\n    pub(crate) const fn enum_name(&self) -> Option<&'static str> {{\n        match self {{"
    )
    .unwrap();
    for t in &enums {
        writeln!(
            out,
            "            Self::{}(v) => Some(v.name()),",
            variant(t)
        )
        .unwrap();
    }
    writeln!(out, "            _ => None,\n        }}\n    }}\n").unwrap();
    writeln!(
        out,
        "    /// The value of enumerated type `ty` named `name`.\n    pub(crate) fn from_enum_name(ty: ValueType, name: &str) -> Option<Self> {{\n        match ty {{"
    )
    .unwrap();
    for t in &enums {
        let n = variant(t);
        writeln!(
            out,
            "            ValueType::{n} => {n}::from_name(name).map(Self::{n}),"
        )
        .unwrap();
    }
    writeln!(out, "            _ => None,\n        }}\n    }}\n}}\n").unwrap();

    tag_enum(
        &mut out,
        "Prop",
        "A property of a node.",
        &v.properties,
        false,
    );
    writeln!(
        out,
        "\n    /// The type of its value.\n    pub const fn ty(self) -> ValueType {{\n        match self {{"
    )
    .unwrap();
    for p in &v.properties {
        writeln!(
            out,
            "            Self::{} => ValueType::{},",
            camel(&p.name),
            variant(&p.ty)
        )
        .unwrap();
    }
    writeln!(out, "        }}\n    }}\n}}\n").unwrap();

    writeln!(out, "/// Typed access to each property.\nimpl Props {{").unwrap();
    for (i, p) in v.properties.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let n = camel(&p.name);
        let var = variant(&p.ty);
        let (ret, get, arg, put) = match p.ty.as_str() {
            "string" => (
                "Option<&str>".to_owned(),
                "Some(v.as_str())".to_owned(),
                "impl Into<String>".to_owned(),
                "value.into()".to_owned(),
            ),
            "url" => (
                "Option<&Url>".into(),
                "Some(v)".into(),
                "Url".into(),
                "value".into(),
            ),
            "bool" => (
                "Option<bool>".into(),
                "Some(*v)".into(),
                "bool".into(),
                "value".into(),
            ),
            "count" => (
                "Option<u32>".into(),
                "Some(*v)".into(),
                "u32".into(),
                "value".into(),
            ),
            other => {
                let t = if other == "length" || other == "color" {
                    camel(other)
                } else {
                    camel(&other[5..])
                };
                (format!("Option<{t}>"), "Some(*v)".into(), t, "value".into())
            }
        };
        doc_line(&mut out, "    ", &format!("`{}`: {}", p.name, p.doc));
        writeln!(
            out,
            "    pub fn {}(&self) -> {ret} {{\n        match self.get(Prop::{n}) {{\n            Some(Value::{var}(v)) => {get},\n            _ => None,\n        }}\n    }}\n",
            p.name
        )
        .unwrap();
        doc_line(&mut out, "    ", &format!("Sets `{}`.", p.name));
        writeln!(
            out,
            "    pub fn set_{}(&mut self, value: {arg}) {{\n        self.put(Prop::{n}, Value::{var}({put}));\n    }}",
            p.name
        )
        .unwrap();
    }
    writeln!(out, "}}").unwrap();
    out
}

// ---- the docs section -----------------------------------------------------------------------

const DOCS_BEGIN: &str = "<!-- vocabulary: generated from crates/rweb-view/vocabulary.json -->";
const DOCS_END: &str = "<!-- end of vocabulary -->";

fn md(doc: &str) -> String {
    doc.replace('|', "\\|")
}

fn generate_docs(v: &Vocabulary) -> String {
    let mut out = String::new();
    writeln!(out, "{DOCS_BEGIN}\n").unwrap();
    writeln!(out, "Vocabulary level {}.\n", v.level).unwrap();
    let schemes: Vec<String> = v.url_schemes.iter().map(|s| format!("`{s}`")).collect();
    writeln!(
        out,
        "A `url` value holds ASCII letters, ASCII digits and `{}`, and no other character; one that names a scheme names {}.\n",
        v.url_characters,
        schemes.join(", ")
    )
    .unwrap();
    writeln!(out, "Operations (record tags of a batch):\n").unwrap();
    writeln!(
        out,
        "| Tag | Name | Payload | Level | Meaning |\n|---|---|---|---|---|"
    )
    .unwrap();
    for e in &v.operations {
        writeln!(
            out,
            "| {} | `{}` | {} | {} | {} |",
            e.tag,
            e.name,
            e.ty,
            e.level,
            md(&e.doc)
        )
        .unwrap();
    }
    writeln!(
        out,
        "\nCommands (requests a guest page makes, `docs/GUEST.md`; they share the operations' tag space, and a host that does not know one answers it as unsupported):\n"
    )
    .unwrap();
    writeln!(
        out,
        "| Tag | Name | Payload | Capability | Level | Meaning |\n|---|---|---|---|---|---|"
    )
    .unwrap();
    for e in &v.commands {
        let cap = if e.capability == "none" {
            "none".to_owned()
        } else {
            format!("`{}`", e.capability)
        };
        writeln!(
            out,
            "| {} | `{}` | {} | {} | {} | {} |",
            e.tag,
            e.name,
            e.ty,
            cap,
            e.level,
            md(&e.doc)
        )
        .unwrap();
    }
    writeln!(out).unwrap();
    writeln!(out, "Elements:\n").unwrap();
    writeln!(
        out,
        "| Tag | Name | Content | Fallback | Level | Meaning |\n|---|---|---|---|---|---|"
    )
    .unwrap();
    for e in &v.elements {
        let fallback = if e.fallback.is_empty() {
            "none".to_owned()
        } else {
            format!("`{}`", e.fallback)
        };
        writeln!(
            out,
            "| {} | `{}` | {} | {} | {} | {} |",
            e.tag,
            e.name,
            e.ty,
            fallback,
            e.level,
            md(&e.doc)
        )
        .unwrap();
    }
    writeln!(
        out,
        "\nProperties (a reader that does not know a property may skip it when its tag is odd):\n"
    )
    .unwrap();
    writeln!(
        out,
        "| Tag | Name | Type | Level | Meaning |\n|---|---|---|---|---|"
    )
    .unwrap();
    for e in &v.properties {
        writeln!(
            out,
            "| {} | `{}` | `{}` | {} | {} |",
            e.tag,
            e.name,
            e.ty,
            e.level,
            md(&e.doc)
        )
        .unwrap();
    }
    writeln!(out, "\nEnumerated values:\n").unwrap();
    writeln!(
        out,
        "| Enum | Value | Name | Level | Meaning |\n|---|---|---|---|---|"
    )
    .unwrap();
    for e in &v.enums {
        for val in &e.values {
            writeln!(
                out,
                "| `{}` | {} | `{}` | {} | {} |",
                e.name,
                val.tag,
                val.name,
                val.level.max(e.level),
                md(&val.doc)
            )
            .unwrap();
        }
    }
    writeln!(out, "\nEvents (record tags of an event sequence):\n").unwrap();
    writeln!(
        out,
        "| Tag | Name | Payload after the node id | Level | Meaning |\n|---|---|---|---|---|"
    )
    .unwrap();
    for e in &v.events {
        writeln!(
            out,
            "| {} | `{}` | {} | {} | {} |",
            e.tag,
            e.name,
            e.ty,
            e.level,
            md(&e.doc)
        )
        .unwrap();
    }
    docs_behaviours(&mut out, &v.behaviours);
    writeln!(out, "\n{DOCS_END}").unwrap();
    out
}

fn docs_behaviours(out: &mut String, b: &Behaviours) {
    let styles: Vec<String> = b.state_styles.iter().map(|s| format!("`{s}`")).collect();
    writeln!(
        out,
        "\nStates a node's look may differ in (section 17), each with a property `<state>_<style>` for each of {}; where two apply, the later one's shows:\n",
        styles.join(", ")
    )
    .unwrap();
    writeln!(out, "| State | When |\n|---|---|").unwrap();
    for (s, doc) in &b.states {
        writeln!(out, "| `{s}` | {} |", md(doc)).unwrap();
    }
    writeln!(
        out,
        "\nThe longest `quiet_time` (section 17) is {} milliseconds.",
        b.max_quiet_time
    )
    .unwrap();
    let list = |keys: &[String]| {
        let keys: Vec<String> = keys.iter().map(|k| format!("`{k}`")).collect();
        keys.join(", ")
    };
    writeln!(
        out,
        "\nKeys a `shortcut` (section 17) may name, with or without `shift-`: {}. Those it names by the character they type, so without it: {}.",
        list(&b.shortcut_keys),
        list(&b.typed_shortcut_keys)
    )
    .unwrap();
    writeln!(
        out,
        "\nKeys a `shortcut` may not take, each with who does something with it: the `browser` (its own shortcuts), the `page` (what the browser does with the key in a page), or `web` browsers, which show the same pages:\n"
    )
    .unwrap();
    writeln!(out, "| Key | Who | What it does |\n|---|---|---|").unwrap();
    for k in &b.reserved_keys {
        writeln!(out, "| `{}` | {} | {} |", k.chord, k.by, md(&k.doc)).unwrap();
    }
}

// ---- the assigned tags ----------------------------------------------------------------------

/// `(kind, name)` to `(number, type)`.
fn assigned_from(v: &Vocabulary) -> BTreeMap<(String, String), (u32, String)> {
    let mut out = BTreeMap::new();
    let mut add = |kind: &str, name: &str, n: u32, ty: &str| {
        let ty = if ty.is_empty() {
            "-".to_owned()
        } else {
            ty.replace(' ', ",")
        };
        out.insert((kind.to_owned(), name.to_owned()), (n, ty));
    };
    for e in &v.operations {
        add("operation", &e.name, e.tag, &e.ty);
    }
    for e in &v.commands {
        add("command", &e.name, e.tag, &e.ty);
    }
    for e in &v.elements {
        // A declared fallback is part of what the element is: it cannot change either.
        let ty = if e.fallback.is_empty() {
            e.ty.clone()
        } else {
            format!("{},fallback={}", e.ty, e.fallback)
        };
        add("element", &e.name, e.tag, &ty);
    }
    for e in &v.properties {
        add("property", &e.name, e.tag, &e.ty);
    }
    for e in &v.events {
        add("event", &e.name, e.tag, &e.ty);
    }
    for e in &v.enums {
        for val in &e.values {
            add("value", &format!("{}.{}", e.name, val.name), val.tag, "");
        }
    }
    out
}

fn parse_assigned(text: &str) -> Vec<(String, String, u32, String)> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            assert_eq!(
                f.len(),
                4,
                "assigned-tags.txt: `{l}` is not `kind name number type`"
            );
            let n = f[2]
                .parse()
                .unwrap_or_else(|_| panic!("assigned-tags.txt: `{l}`: bad number"));
            (f[0].to_owned(), f[1].to_owned(), n, f[3].to_owned())
        })
        .collect()
}

/// Why `vocabulary` breaks the record `assigned`, if it does.
fn check_assigned(
    vocabulary: &BTreeMap<(String, String), (u32, String)>,
    assigned: &[(String, String, u32, String)],
) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    let mut numbers = BTreeSet::new();
    for (kind, name, n, ty) in assigned {
        if !seen.insert((kind.clone(), name.clone())) {
            return Err(format!("{kind} `{name}` is recorded twice"));
        }
        // Operations and commands share one tag space; enum values are per enum.
        let space = match kind.as_str() {
            "command" => "operation".to_owned(),
            "value" => format!("value {}", name.split('.').next().unwrap_or("")),
            k => k.to_owned(),
        };
        if !numbers.insert((space, *n)) {
            return Err(format!(
                "{kind} number {n} is recorded twice (reused for `{name}`)"
            ));
        }
        match vocabulary.get(&(kind.clone(), name.clone())) {
            None => {
                return Err(format!(
                    "{kind} `{name}` ({n}) was removed from the vocabulary"
                ));
            }
            Some((vn, _)) if vn != n => {
                return Err(format!("{kind} `{name}` was renumbered from {n} to {vn}"));
            }
            Some((_, vty)) if vty != ty => {
                return Err(format!("{kind} `{name}` was retyped from {ty} to {vty}"));
            }
            Some(_) => {}
        }
    }
    for ((kind, name), (n, _)) in vocabulary {
        if !seen.contains(&(kind.clone(), name.clone())) {
            return Err(format!(
                "{kind} `{name}` ({n}) is not in assigned-tags.txt: append it"
            ));
        }
    }
    Ok(())
}

// ---- the tests ------------------------------------------------------------------------------

#[test]
fn generated_tables_are_current() {
    let v = vocabulary();
    let generated = generate_rust(&v);
    let path = crate_dir().join("src/vocab.rs");
    if bless() {
        std::fs::write(&path, &generated).unwrap();
        return;
    }
    let current = read(&path);
    assert!(
        current == generated,
        "src/vocab.rs is stale: run `RWEB_VIEW_BLESS=1 cargo test -p rweb-view --test vocabulary`"
    );
}

#[test]
fn docs_vocabulary_section_is_current() {
    let v = vocabulary();
    let generated = generate_docs(&v);
    let path = crate_dir().join("../../docs/VIEW.md");
    let current = read(&path);
    let start = current
        .find(DOCS_BEGIN)
        .expect("docs/VIEW.md has the vocabulary marker");
    let end = current[start..]
        .find(DOCS_END)
        .map(|i| start + i + DOCS_END.len() + 1)
        .expect("docs/VIEW.md has the end marker");
    let section = &current[start..end.min(current.len())];
    if bless() {
        let updated = format!(
            "{}{generated}{}",
            &current[..start],
            &current[end.min(current.len())..]
        );
        std::fs::write(&path, updated).unwrap();
        return;
    }
    assert!(
        section == generated,
        "docs/VIEW.md's vocabulary section is stale: run `RWEB_VIEW_BLESS=1 cargo test -p rweb-view --test vocabulary`"
    );
}

#[test]
fn a_producer_sends_templates_from_the_level_that_has_them() {
    let of_templates: Vec<(String, u32)> = vocabulary()
        .operations
        .into_iter()
        .filter(|op| op.name.contains("template"))
        .map(|op| (op.name, op.level))
        .collect();
    let level = rweb_view::template::LEVEL;
    let expected = ["template", "use_template"].map(|name| (name.to_owned(), level));
    assert_eq!(of_templates, expected);
}

#[test]
fn a_module_needs_the_level_of_all_that_is_sent_to_any_reader() {
    let v = vocabulary();
    // All there is, but for what goes only to a reader that says it reads it. What is added here
    // is sent to no other: `tests/props.rs` reads what a producer sends, record by record.
    let asked_for = ["template", "use_template"];
    let sent_to_any = v
        .operations
        .iter()
        .filter(|op| !asked_for.contains(&op.name.as_str()))
        .chain(v.elements.iter().chain(&v.properties))
        .chain(v.events.iter().chain(&v.commands))
        .chain(v.enums.iter().flat_map(|e| &e.values))
        .map(|e| e.level)
        .chain(v.enums.iter().map(|e| e.level))
        .max();
    assert_eq!(sent_to_any, Some(v.needed_level));
    assert_eq!(rweb_view::vocab::NEEDED_LEVEL, v.needed_level);
    assert!(v.needed_level <= v.level);
}

#[test]
fn every_assigned_tag_keeps_its_number_and_type() {
    let v = assigned_from(&vocabulary());
    let assigned = parse_assigned(&read(&crate_dir().join("assigned-tags.txt")));
    if let Err(e) = check_assigned(&v, &assigned) {
        panic!("{e}");
    }
}

#[test]
fn the_check_refuses_renumbered_retyped_reused_and_removed_tags() {
    let v = assigned_from(&vocabulary());
    let assigned = parse_assigned(&read(&crate_dir().join("assigned-tags.txt")));
    let key = ("property".to_owned(), "gap".to_owned());

    let mut renumbered = v.clone();
    renumbered.get_mut(&key).unwrap().0 = 99;
    let e = check_assigned(&renumbered, &assigned).unwrap_err();
    assert!(e.contains("renumbered from 19 to 99"), "{e}");

    let mut retyped = v.clone();
    retyped.get_mut(&key).unwrap().1 = "color".into();
    let e = check_assigned(&retyped, &assigned).unwrap_err();
    assert!(e.contains("retyped from length to color"), "{e}");

    let mut removed = v.clone();
    removed.remove(&key);
    let e = check_assigned(&removed, &assigned).unwrap_err();
    assert!(e.contains("was removed"), "{e}");

    // An old number under a new name: refused as a removal (a rename), or, with the old name
    // kept, as a number recorded twice.
    let (n, ty) = v[&key].clone();
    let mut renamed = v.clone();
    renamed.remove(&key);
    renamed.insert(
        ("property".to_owned(), "spacing".to_owned()),
        (n, ty.clone()),
    );
    let mut appended = assigned.clone();
    appended.push(("property".into(), "spacing".into(), n, ty.clone()));
    let e = check_assigned(&renamed, &appended).unwrap_err();
    assert!(e.contains("`gap` (19) was removed"), "{e}");
    let mut reused = v.clone();
    reused.insert(("property".to_owned(), "spacing".to_owned()), (n, ty));
    let e = check_assigned(&reused, &appended).unwrap_err();
    assert!(e.contains("number 19 is recorded twice"), "{e}");

    let mut added = v.clone();
    added.insert(
        ("property".to_owned(), "margin".to_owned()),
        (1001, "length".into()),
    );
    let e = check_assigned(&added, &assigned).unwrap_err();
    assert!(e.contains("append it"), "{e}");
    let mut appended = assigned.clone();
    appended.push(("property".into(), "margin".into(), 1001, "length".into()));
    assert_eq!(
        check_assigned(&added, &appended),
        Ok(()),
        "appending is the way to add"
    );
}
