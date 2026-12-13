//! Property tests of the schema hash: invariant under how declarations are written, sensitive
//! to every change of the encoding.

use proptest::prelude::*;
use rweb_protocol::http::RpcName;
use rweb_protocol::schema::{TypeDecls, schema_hash};

fn config() -> ProptestConfig {
    ProptestConfig {
        cases: 96,
        ..ProptestConfig::default()
    }
}

// ---- schema hash ------------------------------------------------------------------------------

/// A field type, by index into a pool that may refer to other structs of the model.
#[derive(Clone, Debug)]
enum FieldTy {
    Prim(&'static str),
    VecOf(&'static str),
    OptStruct(usize),
}

const PRIMS: &[&str] = &[
    "u8", "u16", "u32", "u64", "i32", "i64", "bool", "String", "f64",
];

impl FieldTy {
    fn render(&self, n_structs: usize) -> String {
        match self {
            FieldTy::Prim(p) => (*p).to_owned(),
            FieldTy::VecOf(p) => format!("Vec<{p}>"),
            FieldTy::OptStruct(i) => format!("Option<Box<S{}>>", i % n_structs),
        }
    }

    fn other(&self) -> FieldTy {
        match self {
            FieldTy::Prim("u8") => FieldTy::Prim("u16"),
            FieldTy::Prim(_) => FieldTy::Prim("u8"),
            FieldTy::VecOf(p) => FieldTy::Prim(p),
            FieldTy::OptStruct(_) => FieldTy::Prim("u64"),
        }
    }
}

#[derive(Clone, Debug)]
struct Model {
    /// Per struct: its fields (name, type). Field names are unique within a struct.
    structs: Vec<Vec<(String, FieldTy)>>,
}

fn field_ty() -> impl Strategy<Value = FieldTy> {
    prop_oneof![
        prop::sample::select(PRIMS).prop_map(FieldTy::Prim),
        prop::sample::select(PRIMS).prop_map(FieldTy::VecOf),
        (0usize..8).prop_map(FieldTy::OptStruct),
    ]
}

fn model() -> impl Strategy<Value = Model> {
    let fields = prop::collection::btree_map("f_[a-z]{1,4}", field_ty(), 1..5)
        .prop_map(|m| m.into_iter().collect::<Vec<_>>())
        .prop_shuffle();
    prop::collection::vec(fields, 1..4).prop_map(|structs| Model { structs })
}

/// How a model is written out: none of these may change the hash.
#[derive(Clone, Debug)]
struct Style {
    order: Vec<usize>,
    spaces: usize,
    comments: bool,
    docs: bool,
    trailing_commas: bool,
    extra_item: bool,
}

fn style(n: usize) -> impl Strategy<Value = Style> {
    (
        Just((0..n).collect::<Vec<_>>()).prop_shuffle(),
        0usize..3,
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
    )
        .prop_map(
            |(order, spaces, comments, docs, trailing_commas, extra_item)| Style {
                order,
                spaces,
                comments,
                docs,
                trailing_commas,
                extra_item,
            },
        )
}

impl Model {
    fn render(&self, style: &Style) -> String {
        let n = self.structs.len();
        let sp = " ".repeat(style.spaces);
        let mut out = String::new();
        if style.extra_item {
            out.push_str("pub struct Unused { x: u8 }\nfn helper() -> u8 { 1 }\n");
        }
        for &i in &style.order {
            if style.docs {
                out.push_str(&format!("/// Struct number {i}.\n"));
            }
            out.push_str(&format!("pub struct S{i}{sp}{{\n"));
            let fields = &self.structs[i];
            for (j, (name, ty)) in fields.iter().enumerate() {
                if style.comments {
                    out.push_str("    // a comment\n");
                }
                if style.docs {
                    out.push_str(&format!("    /// Field {name}.\n"));
                }
                let comma = if j + 1 < fields.len() || style.trailing_commas {
                    ","
                } else {
                    ""
                };
                let (attr, name) = match name.split_once("] ") {
                    Some((attr, name)) => (format!("{attr}] "), name),
                    None => (String::new(), name.as_str()),
                };
                out.push_str(&format!(
                    "    {attr}pub {name}{sp}:{sp}{}{comma}\n",
                    ty.render(n)
                ));
            }
            out.push_str("}\n");
        }
        out
    }

    fn hash(&self, style: &Style) -> rweb_protocol::SchemaHash {
        let src = self.render(style);
        let file = syn::parse_file(&src).unwrap_or_else(|e| panic!("{e}\n{src}"));
        let mut decls = TypeDecls::new();
        decls.add_file("app", &file).unwrap();
        let all: Vec<String> = (0..self.structs.len()).map(|i| format!("S{i}")).collect();
        let f: syn::ItemFn = syn::parse_str(&format!(
            "async fn get(id: u64) -> ({},) {{}}",
            all.join(", ")
        ))
        .unwrap();
        schema_hash(&RpcName::parse("app::get").unwrap(), &f.sig, "app", &decls).unwrap()
    }
}

#[derive(Clone, Debug)]
enum Mutation {
    AddField,
    RemoveField,
    RenameField,
    SwapFields,
    Retype,
    SerdeRename,
}

fn mutation() -> impl Strategy<Value = Mutation> {
    prop_oneof![
        Just(Mutation::AddField),
        Just(Mutation::RemoveField),
        Just(Mutation::RenameField),
        Just(Mutation::SwapFields),
        Just(Mutation::Retype),
        Just(Mutation::SerdeRename),
    ]
}

impl Model {
    /// Applies a mutation to struct `s` (field `f`, modulo sizes). Returns `None` when the
    /// mutation does not apply (removing the only field, swapping in a one-field struct).
    fn mutate(&self, m: &Mutation, s: usize, f: usize) -> Option<Model> {
        let mut out = self.clone();
        let s = s % out.structs.len();
        let fields = &mut out.structs[s];
        let f = f % fields.len();
        match m {
            Mutation::AddField => fields.push(("added_field".into(), FieldTy::Prim("u8"))),
            Mutation::RemoveField => {
                if fields.len() < 2 {
                    return None;
                }
                fields.remove(f);
            }
            Mutation::RenameField => fields[f].0 = "renamed_field".into(),
            Mutation::SwapFields => {
                if fields.len() < 2 {
                    return None;
                }
                let g = (f + 1) % fields.len();
                fields.swap(f, g);
            }
            Mutation::Retype => fields[f].1 = fields[f].1.other(),
            Mutation::SerdeRename => {
                fields[f].0 = format!("#[serde(rename = \"x\")] {}", fields[f].0)
            }
        }
        Some(out)
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn schema_hash_ignores_how_declarations_are_written(
        (model, a, b) in model().prop_flat_map(|m| {
            let n = m.structs.len();
            (Just(m), style(n), style(n))
        }),
    ) {
        prop_assert_eq!(model.hash(&a), model.hash(&b));
    }

    #[test]
    fn schema_hash_changes_with_every_encoding_change(
        (model, style) in model().prop_flat_map(|m| {
            let n = m.structs.len();
            (Just(m), style(n))
        }),
        m in mutation(),
        s in any::<usize>(),
        f in any::<usize>(),
    ) {
        if let Some(mutated) = model.mutate(&m, s, f) {
            prop_assert_ne!(model.hash(&style), mutated.hash(&style), "{:?}", m);
        }
    }
}
