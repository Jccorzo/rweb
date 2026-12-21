//! What a set of modules from the server is, read before the engine sees it: its server
//! function stubs and its page functions' signatures.
//!
//! Module sources come from the network, so they are hostile: nesting is bounded before any
//! parser recurses into it, and every refusal is a [`Diagnostic`] with a place.

use std::collections::{BTreeMap, HashMap};

use hot_ui::types::TypeHint;
use proc_macro2::Span;
use rweb_protocol::page::{self, PageParam};
use rweb_protocol::{RoutePattern, RpcName, SchemaHash, SymbolHash};
use syn::spanned::Spanned;

use crate::diag::Diagnostic;

/// The crate page code names the SDK by (`use rweb::scene::OrbitControls;`). The interpreter
/// holds a module for it and one for each SDK module page code can use ([`sdk_modules`]), so
/// page modules may not be named `rweb` or `rweb::..`.
pub const SDK_CRATE: &str = "rweb";

/// The crate name the interpreter's SDK modules re-export the browser's own items from. No
/// module has this name (a page module may not take it either), so a name imported through
/// the SDK modules stands for `rweb_sdk::<module>::<name>`, which the host answers.
pub const HOST_CRATE: &str = "rweb_sdk";

/// The engine module of the SDK's prelude: what `use rweb::prelude::*;` brings in.
pub const PRELUDE_MODULE: &str = "rweb::prelude";

/// The engine module that declares [`RPC_ERROR_SOURCE`].
pub const RPC_MODULE: &str = "rweb::rpc";

/// The interpreter's declaration of the one SDK type page code decodes into. It must encode
/// exactly as the SDK's type (a test checks each variant): `SchemaHash` is a `u64` in postcard.
pub const RPC_ERROR_SOURCE: &str = "\
pub enum RpcError {
    NoTransport,
    InvalidName(String),
    UnknownSchema(String),
    SchemaConflict { current: Option<u64> },
    Codec(String),
    Transport(String),
    Server { status: u16, message: String },
}
";

/// One SDK module as page code sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SdkModule {
    /// The module's name under [`SDK_CRATE`] (`scene`).
    pub name: &'static str,
    /// The browser's own items of the module that page code can name: types whose values the
    /// host makes, and functions the host answers.
    pub host: &'static [&'static str],
    /// What the interpreter declares itself in the module.
    pub declared: &'static str,
    /// The names of `host` and `declared` the SDK's prelude re-exports.
    pub prelude: &'static [&'static str],
}

/// The SDK modules page code can import from, and what each holds. Everything else the SDK
/// has (`rweb::meta`, `rweb::doc::markdown`, the runtime-only items) is for compiled code:
/// importing it in page code fails at the import.
pub const SDK_MODULES: &[SdkModule] = &[
    SdkModule {
        name: "caps",
        host: CAPS_NAMES,
        declared: "",
        prelude: CAPS_NAMES,
    },
    SdkModule {
        name: "doc",
        host: DOC_NAMES,
        declared: "pub type TableCell = Vec<InlineSpan>;\n",
        prelude: DOC_NAMES,
    },
    SdkModule {
        name: "rpc",
        host: &["call"],
        declared: RPC_ERROR_SOURCE,
        prelude: &["RpcError"],
    },
    SdkModule {
        name: "scene",
        host: SCENE_NAMES,
        declared: "",
        prelude: SCENE_NAMES,
    },
    SdkModule {
        name: "ui",
        host: UI_NAMES,
        declared: "",
        prelude: UI_NAMES,
    },
];

const CAPS_NAMES: &[&str] = &[
    "ClipboardRead",
    "ClipboardWrite",
    "CrossOriginHttp",
    "FilePickerRead",
    "Navigator",
    "OriginHttp",
    "OriginKvStore",
];

const DOC_NAMES: &[&str] = &[
    "Alignment",
    "CodeBlock",
    "DocBlock",
    "Document",
    "ImageBlock",
    "InlineSpan",
    "ListBlock",
    "TableBlock",
];

const SCENE_NAMES: &[&str] = &[
    "Camera3d",
    "Color",
    "Light3d",
    "Model3d",
    "OrbitControls",
    "Projection",
    "Scene3dDesc",
    "ShaderCanvas",
    "Transform3d",
    "shader_canvas_3d",
];

const UI_NAMES: &[&str] = &[
    "AnyElement",
    "App",
    "AppContext",
    "AsyncApp",
    "ClickEvent",
    "Context",
    "Div",
    "Entity",
    "IntoElement",
    "Task",
    "Window",
    "div",
    "h_flex",
    "v_flex",
];

/// What the SDK re-exports at its root and in its prelude that is not an item of one of its
/// modules: the attribute macros (gone from page source, though a `use` of them may remain),
/// and the crates page code names through it for derives.
const ROOT_SOURCE: &str = "pub use rweb_sdk::{hot_ui, page, serde, server};\n";
const PRELUDE_EXTRA: &str = "pub use rweb_sdk::hot_ui::{HotAction, HotValue};\n\
pub use rweb_sdk::{hot_ui, page, server};\n";

/// The interpreter's SDK modules, as (module name, source): the crate root, each of
/// [`SDK_MODULES`], and the prelude. A browser item is a re-export from [`HOST_CRATE`], so
/// by whichever path page code imports it, it is one name; a declared item is declared once.
pub fn sdk_modules() -> Vec<(String, String)> {
    let mut out = vec![(SDK_CRATE.to_owned(), ROOT_SOURCE.to_owned())];
    let mut prelude = String::new();
    for m in SDK_MODULES {
        let mut source = String::new();
        if !m.host.is_empty() {
            source.push_str(&format!(
                "pub use {HOST_CRATE}::{}::{{{}}};\n",
                m.name,
                m.host.join(", ")
            ));
        }
        source.push_str(m.declared);
        out.push((format!("{SDK_CRATE}::{}", m.name), source));
        if !m.prelude.is_empty() {
            prelude.push_str(&format!(
                "pub use {SDK_CRATE}::{}::{{{}}};\n",
                m.name,
                m.prelude.join(", ")
            ));
        }
    }
    prelude.push_str(PRELUDE_EXTRA);
    out.push((PRELUDE_MODULE.to_owned(), prelude));
    out
}

/// Deepest bracket nesting a module may have. The parsers recurse per level, so this bounds
/// their stack use on hostile input.
pub const MAX_NESTING: usize = 128;

/// One module as the server sent it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleCode {
    /// The engine module name (`orders`, `pages::orders`).
    pub name: String,
    /// The source as assembled from its items: what the engine compiles.
    pub source: String,
    /// The module's items, in order.
    pub items: Vec<SymbolHash>,
}

/// A server function stub in page code: what calling it sends and decodes.
#[derive(Clone, Debug, PartialEq)]
pub struct RpcStub {
    /// The function's name.
    pub name: RpcName,
    /// The module the stub is in.
    pub module: String,
    /// The schema hash the stub was built against.
    pub schema: SchemaHash,
    /// Whether the function is idempotent (may be repeated after an update).
    pub idempotent: bool,
    /// The argument tuple's type, as written in the stub's module (the engine resolves its
    /// names there).
    pub args: TypeHint,
    /// The return type, as written in the stub's module.
    pub ret: TypeHint,
}

/// A parameter of a page function, ready for the runtime to fill.
#[derive(Clone, Debug, PartialEq)]
pub struct EntryParam {
    /// Its name.
    pub name: String,
    /// What fills it.
    pub kind: PageParam,
    /// Its type, as written in the page's module (the engine resolves its names there).
    pub ty: TypeHint,
}

/// The function a page renders, read from its signature.
#[derive(Clone, Debug, PartialEq)]
pub struct PageEntry {
    /// The module.
    pub module: String,
    /// The function.
    pub function: String,
    /// Its parameters, in order.
    pub params: Vec<EntryParam>,
    /// Whether it returns a `Document` without a window or app context.
    pub renders_document: bool,
}

/// A set of modules, analysed. See the module documentation.
#[derive(Clone, Debug, Default)]
pub struct Program {
    /// The modules, in the order the route header lists them.
    pub modules: Vec<ModuleCode>,
    /// The server function stubs, by function name.
    pub stubs: HashMap<String, RpcStub>,
    signatures: HashMap<(String, String), syn::Signature>,
}

impl Program {
    /// Reads `modules` (name, source, items). Fails with every diagnostic found.
    pub fn analyze(
        modules: Vec<(String, String, Vec<SymbolHash>)>,
    ) -> Result<Self, Vec<Diagnostic>> {
        let mut program = Program::default();
        let mut errors = Vec::new();
        let mut files = Vec::new();
        for (name, source, items) in modules {
            if let Some(taken) = [SDK_CRATE, HOST_CRATE]
                .into_iter()
                .find(|c| name == *c || name.strip_prefix(c).is_some_and(|r| r.starts_with("::")))
            {
                errors.push(Diagnostic::at(
                    &name,
                    1,
                    1,
                    format!(
                        "a module may not be named `{name}`: the runtime's SDK modules live under `{taken}`"
                    ),
                ));
                continue;
            }
            match parse_module(&name, &source) {
                Ok(file) => {
                    files.push((name.clone(), file));
                }
                Err(d) => errors.push(d),
            }
            program.modules.push(ModuleCode {
                name,
                source,
                items,
            });
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        for (name, file) in &files {
            for item in &file.items {
                if let syn::Item::Fn(f) = item {
                    program
                        .signatures
                        .insert((name.clone(), f.sig.ident.to_string()), f.sig.clone());
                    match program.stub_of(name, f) {
                        Ok(Some(stub)) => {
                            program.stubs.insert(stub.name.to_string(), stub);
                        }
                        Ok(None) => {}
                        Err(d) => errors.push(d),
                    }
                }
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        Ok(program)
    }

    /// The page function `module::function`, read for `route`.
    pub fn entry(
        &self,
        module: &str,
        function: &str,
        route: &RoutePattern,
    ) -> Result<PageEntry, Diagnostic> {
        let sig = self
            .signatures
            .get(&(module.to_owned(), function.to_owned()))
            .ok_or_else(|| {
                Diagnostic::general(
                    format!("{module}.rs"),
                    format!("the route's entry `{function}` is not a function of `{module}`"),
                )
            })?;
        let start = sig.ident.span().start();
        // Whether the page has a loader is the server's to know: a parameter that is not a
        // route value, a capability or a context is its props.
        let analyzed = page::analyze(sig, route, false)
            .or_else(|_| page::analyze(sig, route, true))
            .map_err(|e| {
                Diagnostic::at(
                    module,
                    start.line as u32,
                    start.column as u32 + 1,
                    e.to_string(),
                )
            })?;
        let renders_document = analyzed.renders_document(sig);
        let mut params = Vec::new();
        for ((name, kind), arg) in analyzed.params.into_iter().zip(sig.inputs.iter()) {
            let ty = match arg {
                syn::FnArg::Typed(pt) => TypeHint::from_syn(&pt.ty),
                syn::FnArg::Receiver(_) => TypeHint::Unit,
            };
            params.push(EntryParam { name, kind, ty });
        }
        Ok(PageEntry {
            module: module.to_owned(),
            function: function.to_owned(),
            params,
            renders_document,
        })
    }

    /// The items of every module.
    pub fn items(&self) -> Vec<SymbolHash> {
        self.modules
            .iter()
            .flat_map(|m| m.items.iter().copied())
            .collect()
    }

    /// Bytes of module source held.
    pub fn bytes(&self) -> usize {
        self.modules.iter().map(|m| m.source.len()).sum()
    }

    fn stub_of(&self, module: &str, f: &syn::ItemFn) -> Result<Option<RpcStub>, Diagnostic> {
        let Some(call) = stub_call(f) else {
            return Ok(None);
        };
        let at = |span: Span, msg: String| {
            let s = span.start();
            Diagnostic::at(module, s.line as u32, s.column as u32 + 1, msg)
        };
        let [name, schema, idempotent, _args] = &call.args.iter().collect::<Vec<_>>()[..] else {
            return Err(at(
                call.span(),
                "a server function stub takes four arguments".into(),
            ));
        };
        let (Some(name_text), Some(schema), Some(idempotent)) =
            (lit_str(name), lit_u64(schema), lit_bool(idempotent))
        else {
            return Err(at(
                call.span(),
                "a server function stub's name, schema (a `u64`) and idempotence must be literals"
                    .into(),
            ));
        };
        let rpc_name = RpcName::parse(&name_text)
            .map_err(|e| at(name.span(), format!("`{name_text}`: {e}")))?;
        let schema = SchemaHash::from_u64(schema);
        let mut args = Vec::new();
        for input in &f.sig.inputs {
            match input {
                syn::FnArg::Typed(pt) => args.push(TypeHint::from_syn(&pt.ty)),
                syn::FnArg::Receiver(r) => {
                    return Err(at(
                        r.span(),
                        "a server function stub cannot take `self`".into(),
                    ));
                }
            }
        }
        let ret = match &f.sig.output {
            syn::ReturnType::Default => TypeHint::Unit,
            syn::ReturnType::Type(_, t) => TypeHint::from_syn(t),
        };
        Ok(Some(RpcStub {
            name: rpc_name,
            module: module.to_owned(),
            schema,
            idempotent,
            args: TypeHint::Tuple(args),
            ret,
        }))
    }
}

/// The `::rweb::rpc::call(..)` a stub's body is, if `f` is a stub.
fn stub_call(f: &syn::ItemFn) -> Option<&syn::ExprCall> {
    let [stmt] = &f.block.stmts[..] else {
        return None;
    };
    let expr = match stmt {
        syn::Stmt::Expr(e, None) => e,
        _ => return None,
    };
    let syn::Expr::Await(aw) = expr else {
        return None;
    };
    let syn::Expr::Call(call) = &*aw.base else {
        return None;
    };
    let syn::Expr::Path(p) = &*call.func else {
        return None;
    };
    let segs: Vec<String> = p
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    (segs == ["rweb", "rpc", "call"]).then_some(call)
}

fn lit_str(e: &syn::Expr) -> Option<String> {
    match e {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(s),
            ..
        }) => Some(s.value()),
        _ => None,
    }
}

/// A `u64` literal (`0x81F0CDE88898416Bu64`), unsuffixed or suffixed `u64`.
fn lit_u64(e: &syn::Expr) -> Option<u64> {
    match e {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Int(i),
            ..
        }) if matches!(i.suffix(), "" | "u64") => i.base10_parse().ok(),
        _ => None,
    }
}

fn lit_bool(e: &syn::Expr) -> Option<bool> {
    match e {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Bool(b),
            ..
        }) => Some(b.value),
        _ => None,
    }
}

/// What an item declares, for merging a module's new items into its old ones: two items with
/// the same key are versions of one another. `None` for an item that declares nothing by name
/// (a macro call), or that does not parse (nesting is bounded first).
pub fn item_key(source: &str) -> Option<String> {
    if parse_module("item", source).is_err() {
        return None;
    }
    let file = syn::parse_file(source).ok()?;
    let [item] = file.items.as_slice() else {
        return None;
    };
    let text = |t: &dyn quote::ToTokens| t.to_token_stream().to_string();
    Some(match item {
        syn::Item::Fn(f) => format!("fn {}", f.sig.ident),
        syn::Item::Struct(s) => format!("type {}", s.ident),
        syn::Item::Enum(e) => format!("type {}", e.ident),
        syn::Item::Union(u) => format!("type {}", u.ident),
        syn::Item::Type(t) => format!("type {}", t.ident),
        syn::Item::Const(c) => format!("value {}", c.ident),
        syn::Item::Static(s) => format!("value {}", s.ident),
        syn::Item::Trait(t) => format!("trait {}", t.ident),
        syn::Item::Mod(m) => format!("mod {}", m.ident),
        syn::Item::Impl(i) => match &i.trait_ {
            Some((_, path, _)) => format!("impl {} for {}", text(path), text(&*i.self_ty)),
            None => format!("impl {}", text(&*i.self_ty)),
        },
        syn::Item::Use(u) => format!("use {}", text(&u.tree)),
        _ => return None,
    })
}

/// A module's items after an update that sent `new` for it: each new item replaces the old
/// item it is a version of, in place; the rest of the new items follow; old items the update
/// did not touch stay. A `409` sends only what the server function's stub needs, so the rest
/// of the page's module must survive it.
///
/// A `use` is a version of an old `use` when it brings in at least every name the old one did;
/// a new `use` whose every name an old `use` that stays already brings in from the same path is
/// left out (the update pruned a group the page still needs whole), so no name is imported
/// twice.
pub fn merge_items(
    old: &[(SymbolHash, String)],
    new: &[(SymbolHash, String)],
) -> Vec<(SymbolHash, String)> {
    let new_keys: Vec<Option<String>> = new.iter().map(|(_, s)| item_key(s)).collect();
    let new_uses: Vec<Option<BTreeMap<String, String>>> =
        new.iter().map(|(_, s)| use_imports(s)).collect();
    let mut used = vec![false; new.len()];
    let mut out = Vec::with_capacity(old.len() + new.len());
    for (hash, source) in old {
        if let Some(i) = new.iter().position(|(h, _)| h == hash) {
            // The same item again.
            used[i] = true;
            out.push(new[i].clone());
            continue;
        }
        let key = item_key(source);
        let free = |i: &usize| !used[*i];
        let replacement = key
            .as_ref()
            .and_then(|k| {
                (0..new.len())
                    .filter(free)
                    .find(|&i| new_keys[i].as_ref() == Some(k))
            })
            .or_else(|| {
                let names = use_imports(source)?;
                (0..new.len()).filter(free).find(|&i| {
                    new_uses[i]
                        .as_ref()
                        .is_some_and(|n| names.keys().all(|a| n.contains_key(a)))
                })
            });
        match replacement {
            Some(i) => {
                used[i] = true;
                out.push(new[i].clone());
            }
            None => out.push((*hash, source.clone())),
        }
    }
    let kept: BTreeMap<String, String> = out
        .iter()
        .filter_map(|(_, s)| use_imports(s))
        .flatten()
        .collect();
    for (i, item) in new.iter().enumerate() {
        let redundant = new_uses[i]
            .as_ref()
            .is_some_and(|n| n.iter().all(|(a, p)| kept.get(a) == Some(p)));
        if !used[i] && !redundant && !out.iter().any(|(h, _)| *h == item.0) {
            out.push(item.clone());
        }
    }
    out
}

/// The names a `use` item brings in, each with the path it names (`Order` to
/// `crate::models::Order`; a glob as `*crate::models` to itself); `None` for any other item.
fn use_imports(source: &str) -> Option<BTreeMap<String, String>> {
    fn walk(tree: &syn::UseTree, prefix: &mut Vec<String>, out: &mut BTreeMap<String, String>) {
        let path = |prefix: &[String], last: &str| {
            let mut p = prefix.to_vec();
            p.push(last.to_owned());
            p.join("::")
        };
        match tree {
            syn::UseTree::Path(p) => {
                prefix.push(p.ident.to_string());
                walk(&p.tree, prefix, out);
                prefix.pop();
            }
            syn::UseTree::Name(n) if n.ident == "self" => {
                out.insert(
                    prefix.last().cloned().unwrap_or_default(),
                    prefix.join("::"),
                );
            }
            syn::UseTree::Name(n) => {
                out.insert(n.ident.to_string(), path(prefix, &n.ident.to_string()));
            }
            syn::UseTree::Rename(r) => {
                out.insert(r.rename.to_string(), path(prefix, &r.ident.to_string()));
            }
            syn::UseTree::Glob(_) => {
                let p = format!("*{}", prefix.join("::"));
                out.insert(p.clone(), p);
            }
            syn::UseTree::Group(g) => {
                for t in &g.items {
                    walk(t, prefix, out);
                }
            }
        }
    }
    if parse_module("item", source).is_err() {
        return None;
    }
    let file = syn::parse_file(source).ok()?;
    let [syn::Item::Use(u)] = file.items.as_slice() else {
        return None;
    };
    let mut out = BTreeMap::new();
    walk(&u.tree, &mut Vec::new(), &mut out);
    Some(out)
}

/// Parses a module after bounding its nesting.
pub fn parse_module(name: &str, source: &str) -> Result<syn::File, Diagnostic> {
    let mut depth = 0usize;
    let (mut line, mut col) = (1u32, 0u32);
    for c in source.chars() {
        col += 1;
        match c {
            '\n' => {
                line += 1;
                col = 0;
            }
            '(' | '[' | '{' => {
                depth += 1;
                if depth > MAX_NESTING {
                    return Err(Diagnostic::at(
                        name,
                        line,
                        col,
                        format!("the code nests deeper than {MAX_NESTING} levels"),
                    ));
                }
            }
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    syn::parse_file(source).map_err(|e| {
        let s = e.span().start();
        Diagnostic::at(name, s.line as u32, s.column as u32 + 1, e.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(name: &str, src: &str) -> (String, String, Vec<SymbolHash>) {
        (
            name.into(),
            src.into(),
            vec![SymbolHash::of(src.as_bytes())],
        )
    }

    #[test]
    fn stubs_are_read_with_their_types_as_written() {
        let p = Program::analyze(vec![
            module("models", "pub struct Order { pub id: u64 }"),
            module(
                "orders",
                "use crate::models::Order;\nuse rweb::prelude::*;\n\
                 pub async fn cancel_order(id: u64) -> Result<Order, RpcError> { \
                 ::rweb::rpc::call(\"orders::cancel_order\", 0x81F0CDE88898416Bu64, false, (id,)).await }",
            ),
        ])
        .unwrap();
        let stub = &p.stubs["orders::cancel_order"];
        assert_eq!(stub.schema, SchemaHash::from_u64(0x81F0_CDE8_8898_416B));
        assert!(!stub.idempotent);
        assert_eq!(
            stub.args,
            TypeHint::Tuple(vec![TypeHint::UInt { bits: 64 }])
        );
        // The engine resolves the names in the stub's module, through its imports.
        assert_eq!(stub.module, "orders");
        assert_eq!(
            stub.ret,
            TypeHint::Result(
                Box::new(TypeHint::Named(vec!["Order".into()])),
                Box::new(TypeHint::Named(vec!["RpcError".into()]))
            )
        );
    }

    #[test]
    fn deep_nesting_is_refused_before_parsing() {
        let src = format!("fn f() {{ {}1{} }}", "(".repeat(10_000), ")".repeat(10_000));
        let err = Program::analyze(vec![module("m", &src)]).unwrap_err();
        assert!(err[0].message.contains("nests deeper"));
    }

    #[test]
    fn an_update_replaces_items_by_what_they_declare_and_keeps_the_rest() {
        let item = |s: &str| (SymbolHash::of(s.as_bytes()), s.to_owned());
        let old = vec![
            item("use crate::models::Order;"),
            item("pub fn stub() -> u64 { 1 }"),
            item("pub struct State { pub a: u64 }"),
            item("pub fn page() -> u64 { stub() }"),
            item("impl State { pub fn get(&self) -> u64 { self.a } }"),
        ];
        let new = vec![
            item("use crate::models::Order;"),
            item("pub fn stub() -> u64 { 2 }"),
            item("impl State { pub fn get(&self) -> u64 { self.a + 1 } }"),
            item("pub fn helper() -> u64 { 3 }"),
        ];
        let merged: Vec<String> = merge_items(&old, &new)
            .into_iter()
            .map(|(_, s)| s)
            .collect();
        assert_eq!(
            merged,
            vec![
                "use crate::models::Order;",
                "pub fn stub() -> u64 { 2 }",
                "pub struct State { pub a: u64 }",
                "pub fn page() -> u64 { stub() }",
                "impl State { pub fn get(&self) -> u64 { self.a + 1 } }",
                "pub fn helper() -> u64 { 3 }",
            ]
        );
        assert_eq!(
            item_key("impl Clone for State {}").as_deref(),
            Some("impl Clone for State")
        );
        assert_eq!(item_key("not rust"), None);
    }

    #[test]
    fn an_update_that_prunes_a_use_group_does_not_import_twice() {
        let item = |s: &str| (SymbolHash::of(s.as_bytes()), s.to_owned());
        let old = vec![
            item("use crate::models::{Order, OrderStatus, money};"),
            item("use rweb::prelude::*;"),
            item("use crate::db;"),
            item("pub fn page() -> u64 { money(1) }"),
        ];
        // What a `409` sends for a stub that needs only two of the names.
        let new = vec![
            item("use crate::models::{Order, OrderStatus};"),
            item("use rweb::prelude::*;"),
            item("use crate::db::{self, Store};"),
        ];
        let merged: Vec<String> = merge_items(&old, &new)
            .into_iter()
            .map(|(_, s)| s)
            .collect();
        assert_eq!(
            merged,
            vec![
                // Still everything the page imported.
                "use crate::models::{Order, OrderStatus, money};",
                "use rweb::prelude::*;",
                // Brings in more than the old one: its new version.
                "use crate::db::{self, Store};",
                "pub fn page() -> u64 { money(1) }",
            ]
        );
    }

    #[test]
    fn a_module_may_not_take_an_sdk_crate_name() {
        let src = "pub enum RpcError { Forged }";
        let analyze = |name: &str| {
            Program::analyze(vec![(
                name.to_owned(),
                src.to_owned(),
                vec![SymbolHash::of(src.as_bytes())],
            )])
        };
        for name in [
            "rweb",
            "rweb::rpc",
            "rweb::mine",
            "rweb_sdk",
            "rweb_sdk::scene",
        ] {
            let errors = analyze(name).unwrap_err();
            assert!(errors[0].message.contains("SDK modules"), "{errors:?}");
        }
        for name in ["rwebby", "rweb_sdk_extras", "pages::rweb"] {
            assert!(analyze(name).is_ok(), "{name}");
        }
    }

    /// The names a `use` tree brings in, each with the path before it.
    fn use_names(
        tree: &syn::UseTree,
        prefix: &mut Vec<String>,
        out: &mut Vec<(Vec<String>, String)>,
    ) {
        match tree {
            syn::UseTree::Path(p) => {
                prefix.push(p.ident.to_string());
                use_names(&p.tree, prefix, out);
                prefix.pop();
            }
            syn::UseTree::Name(n) => out.push((prefix.clone(), n.ident.to_string())),
            syn::UseTree::Rename(r) => out.push((prefix.clone(), r.rename.to_string())),
            syn::UseTree::Glob(_) => out.push((prefix.clone(), "*".to_owned())),
            syn::UseTree::Group(g) => {
                for t in &g.items {
                    use_names(t, prefix, out);
                }
            }
        }
    }

    fn is_pub(vis: &syn::Visibility) -> bool {
        matches!(vis, syn::Visibility::Public(_))
    }

    /// The public names at the top of a module's source: its items, what it re-exports, and
    /// the types the SDK's `capability!` macro declares.
    fn public_names(items: &[syn::Item]) -> std::collections::BTreeSet<String> {
        let mut out = std::collections::BTreeSet::new();
        for item in items {
            let (vis, name) = match item {
                syn::Item::Struct(i) => (&i.vis, i.ident.to_string()),
                syn::Item::Enum(i) => (&i.vis, i.ident.to_string()),
                syn::Item::Fn(i) => (&i.vis, i.sig.ident.to_string()),
                syn::Item::Type(i) => (&i.vis, i.ident.to_string()),
                syn::Item::Trait(i) => (&i.vis, i.ident.to_string()),
                syn::Item::Const(i) => (&i.vis, i.ident.to_string()),
                syn::Item::Static(i) => (&i.vis, i.ident.to_string()),
                syn::Item::Mod(i) => (&i.vis, i.ident.to_string()),
                syn::Item::Use(u) => {
                    if is_pub(&u.vis) {
                        let mut names = Vec::new();
                        use_names(&u.tree, &mut Vec::new(), &mut names);
                        out.extend(names.into_iter().map(|(_, n)| n));
                    }
                    continue;
                }
                syn::Item::Macro(m) if m.mac.path.is_ident("capability") => {
                    // `capability! { /// doc  Name => Kind }`.
                    let name = m.mac.tokens.clone().into_iter().find_map(|t| match t {
                        proc_macro2::TokenTree::Ident(i) => Some(i.to_string()),
                        _ => None,
                    });
                    out.insert(name.expect("a capability's name"));
                    continue;
                }
                _ => continue,
            };
            if is_pub(vis) {
                out.insert(name);
            }
        }
        out
    }

    fn sdk_source(file: &str) -> syn::File {
        let path = format!("{}/../rweb-sdk/src/{file}", env!("CARGO_MANIFEST_DIR"));
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        syn::parse_file(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
    }

    /// What the SDK has in a module that page code cannot use: importing it in page code fails
    /// at the import. A new public SDK item goes here or into [`SDK_MODULES`].
    const COMPILED_ONLY: &[(&str, &[&str])] = &[
        (
            "caps",
            &[
                "Capability",
                "CapabilityMask",
                "CapabilityValue",
                "GrantId",
                "__runtime_only",
            ],
        ),
        ("doc", &["markdown"]),
        (
            "rpc",
            &[
                "DecodeLimits",
                "RpcFuture",
                "RpcRequest",
                "RpcReturn",
                "RpcTransport",
                "__runtime_only_set_transport",
            ],
        ),
        ("scene", &[]),
        ("ui", &["AppInner", "LocalTask"]),
    ];

    #[test]
    fn the_sdk_modules_hold_what_the_sdk_has() {
        use std::collections::BTreeSet;
        for m in SDK_MODULES {
            let sdk = public_names(&sdk_source(&format!("{}.rs", m.name)).items);
            let declared = public_names(&syn::parse_file(m.declared).unwrap().items);
            let mine: BTreeSet<String> = m
                .host
                .iter()
                .map(|n| (*n).to_owned())
                .chain(declared.iter().cloned())
                .collect();
            assert_eq!(
                mine.len(),
                m.host.len() + declared.len(),
                "`{}` names something twice",
                m.name
            );
            let compiled_only: BTreeSet<String> = COMPILED_ONLY
                .iter()
                .find(|(name, _)| *name == m.name)
                .unwrap_or_else(|| panic!("`{}` has no compiled-only list", m.name))
                .1
                .iter()
                .map(|n| (*n).to_owned())
                .collect();
            assert!(
                mine.is_disjoint(&compiled_only),
                "`{}` both holds and withholds a name",
                m.name
            );
            let all: BTreeSet<String> = mine.union(&compiled_only).cloned().collect();
            assert_eq!(all, sdk, "the SDK's `{}` module", m.name);
            for name in m.prelude {
                assert!(
                    mine.contains(*name),
                    "`{}` has no `{name}` for the prelude",
                    m.name
                );
            }
        }
        // The SDK's public modules are these, `meta` (the server build's), `view` (an
        // embedder's: a natively compiled page as view batches), `guest` (a page compiled to
        // WebAssembly) and `data` (a document or scene page's value on the wire), which page
        // code does not use.
        let lib = sdk_source("lib.rs");
        let modules: BTreeSet<String> = lib
            .items
            .iter()
            .filter_map(|i| match i {
                syn::Item::Mod(m)
                    if is_pub(&m.vis)
                        && m.content.is_none()
                        && !m.attrs.iter().any(|a| a.path().is_ident("doc")) =>
                {
                    Some(m.ident.to_string())
                }
                _ => None,
            })
            .collect();
        let mut expected: BTreeSet<String> =
            SDK_MODULES.iter().map(|m| m.name.to_owned()).collect();
        expected.insert("meta".to_owned());
        expected.insert("view".to_owned());
        expected.insert("guest".to_owned());
        expected.insert("data".to_owned());
        assert_eq!(modules, expected);
    }

    #[test]
    fn the_prelude_module_brings_in_what_the_sdk_prelude_does() {
        use std::collections::BTreeSet;
        let names = |file: &syn::File| {
            let mut out = Vec::new();
            for item in &file.items {
                if let syn::Item::Use(u) = item {
                    assert!(is_pub(&u.vis));
                    use_names(&u.tree, &mut Vec::new(), &mut out);
                }
            }
            out
        };
        // The SDK's prelude: `crate::<module>::<name>`, `crate::<name>`, and `hot_ui`.
        let lib = sdk_source("lib.rs");
        let prelude = lib
            .items
            .iter()
            .find_map(|i| match i {
                syn::Item::Mod(m) if m.ident == "prelude" => m.content.as_ref(),
                _ => None,
            })
            .expect("the SDK's prelude");
        let sdk: BTreeSet<(Option<String>, String)> = names(&syn::File {
            shebang: None,
            attrs: Vec::new(),
            items: prelude.1.clone(),
        })
        .into_iter()
        .map(|(path, name)| match path.as_slice() {
            [c, module] if c == "crate" => (Some(module.clone()), name),
            [c] if c == "crate" => (None, name),
            [] if name == "hot_ui" => (None, name),
            [h] if h == "hot_ui" => (None, name),
            other => panic!("the SDK prelude names `{}::{name}`", other.join("::")),
        })
        .collect();
        // The interpreter's: `rweb::<module>::<name>` and `rweb_sdk::..` for the rest.
        let (_, source) = sdk_modules()
            .into_iter()
            .find(|(name, _)| name == PRELUDE_MODULE)
            .unwrap();
        let mine: BTreeSet<(Option<String>, String)> = names(&syn::parse_file(&source).unwrap())
            .into_iter()
            .map(|(path, name)| match path.as_slice() {
                [c, module] if c == SDK_CRATE => (Some(module.clone()), name),
                [c, ..] if c == HOST_CRATE => (None, name),
                other => panic!("the prelude module names `{}::{name}`", other.join("::")),
            })
            .collect();
        assert_eq!(mine, sdk);
    }

    #[test]
    fn the_prelude_error_encodes_exactly_as_the_sdk_error() {
        use hot_ui::{CompileConfig, EvalLimits, HotEngine, WireLimits, WireType};
        use rweb::rpc::RpcError;
        let mut engine = HotEngine::with_config(EvalLimits::DEFAULT, CompileConfig::sandboxed());
        for (name, source) in sdk_modules() {
            engine.upsert_module(&name, &source).unwrap();
        }
        for (name, _) in sdk_modules() {
            engine.compile_all(&name).unwrap();
        }
        let hint = TypeHint::Result(
            Box::new(TypeHint::Unit),
            Box::new(TypeHint::Named(vec![
                "rweb".to_owned(),
                "rpc".to_owned(),
                "RpcError".to_owned(),
            ])),
        );
        let every = [
            RpcError::NoTransport,
            RpcError::InvalidName("a b".into()),
            RpcError::UnknownSchema("m::f".into()),
            RpcError::SchemaConflict { current: None },
            RpcError::SchemaConflict {
                current: Some(SchemaHash::from_u64(u64::MAX)),
            },
            RpcError::Codec("eof".into()),
            RpcError::Transport("reset".into()),
            RpcError::Server {
                status: 503,
                message: "busy".into(),
            },
        ];
        // A new SDK variant must be added to the prelude and here.
        match &every[0] {
            RpcError::NoTransport
            | RpcError::InvalidName(_)
            | RpcError::UnknownSchema(_)
            | RpcError::SchemaConflict { .. }
            | RpcError::Codec(_)
            | RpcError::Transport(_)
            | RpcError::Server { .. } => {}
        }
        for error in every {
            let bytes = postcard::to_allocvec(&Err::<(), _>(error.clone())).unwrap();
            let again = engine
                .with_types(|reg| {
                    let wire = WireType::Hint {
                        module: PRELUDE_MODULE,
                        hint: &hint,
                    };
                    let value = hot_ui::decode_postcard(reg, wire, &bytes, &WireLimits::DEFAULT)?;
                    hot_ui::encode_postcard(
                        reg,
                        WireType::Hint {
                            module: PRELUDE_MODULE,
                            hint: &hint,
                        },
                        &value,
                    )
                })
                .unwrap_or_else(|e| panic!("{error:?}: {e:?}"));
            assert_eq!(again, bytes, "{error:?}");
        }
    }
}
