//! What a set of modules from the server is, read before the engine sees it: the imports of
//! each module, its server function stubs, its page functions' signatures, and the sandbox
//! checks the engine does not make itself.
//!
//! Module sources come from the network, so they are hostile: nesting is bounded before any
//! parser recurses into it, and every refusal is a [`Diagnostic`] with a place.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use hot_ui::types::TypeHint;
use proc_macro2::Span;
use rweb_protocol::page::{self, PageParam};
use rweb_protocol::{RoutePattern, RpcName, SchemaHash, SymbolHash};
use syn::spanned::Spanned;
use syn::visit::Visit;

use crate::diag::Diagnostic;
use crate::workaround;

/// The interpreter's declarations of the prelude types page code decodes into, as the engine
/// module [`workaround::PRELUDE_MODULE`]. They must encode exactly as the SDK's types (a test
/// checks each variant): `SchemaHash` is a `u64` in postcard.
pub const PRELUDE_SOURCE: &str = "\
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

/// Deepest bracket nesting a module may have. The parsers recurse per level, so this bounds
/// their stack use on hostile input.
pub const MAX_NESTING: usize = 128;

/// One module as the server sent it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleCode {
    /// The engine module name (`orders`, `pages::orders`).
    pub name: String,
    /// The source as assembled from its items.
    pub source: String,
    /// What the engine compiles: the source plus the forwarders some workarounds append.
    pub engine_source: String,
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
    /// The argument tuple's type, with names resolved to their declaring modules.
    pub args: TypeHint,
    /// The return type, with names resolved to their declaring modules.
    pub ret: TypeHint,
}

/// A parameter of a page function, ready for the runtime to fill.
#[derive(Clone, Debug, PartialEq)]
pub struct EntryParam {
    /// Its name.
    pub name: String,
    /// What fills it.
    pub kind: PageParam,
    /// Its type, with names resolved to their declaring modules.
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
    /// Each module's imports: alias to engine path (`Order` to `models::Order`).
    pub uses: HashMap<String, HashMap<String, Vec<String>>>,
    /// The server function stubs, by function name.
    pub stubs: HashMap<String, RpcStub>,
    /// Type names each module declares.
    pub declared: HashMap<String, BTreeSet<String>>,
    signatures: HashMap<(String, String), syn::Signature>,
}

impl Program {
    /// Reads `modules` (name, source, items). Fails with every diagnostic found.
    pub fn analyze(
        modules: Vec<(String, String, Vec<SymbolHash>)>,
    ) -> Result<Self, Vec<Diagnostic>> {
        let mut program = Program::default();
        let mut errors = Vec::new();
        let mut methods = HashMap::new();
        let mut files = Vec::new();
        for (name, source, items) in modules {
            if name == "rweb" || name.starts_with("rweb::") {
                errors.push(Diagnostic::at(
                    &name,
                    1,
                    1,
                    format!(
                        "a module may not be named `{name}`: the runtime's prelude lives under `rweb`"
                    ),
                ));
                continue;
            }
            match parse_module(&name, &source) {
                Ok(file) => {
                    errors.extend(vet(&name, &file));
                    program
                        .uses
                        .insert(name.clone(), collect_uses(&name, &file));
                    program.declared.insert(name.clone(), declared_types(&file));
                    methods.insert(name.clone(), workaround::forwardable_items(&file));
                    files.push((name.clone(), file));
                }
                Err(d) => errors.push(d),
            }
            program.modules.push(ModuleCode {
                engine_source: source.clone(),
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
        let names: Vec<String> = program.modules.iter().map(|m| m.name.clone()).collect();
        let aliases: Vec<&str> = crate::bridge::host_function_paths()
            .into_iter()
            .filter_map(|p| p.rsplit("::").next())
            .collect();
        let extra = workaround::forwarders(&names, &methods, &program.uses, &aliases);
        for m in &mut program.modules {
            if let Some(text) = extra.get(&m.name) {
                m.engine_source.push_str(text);
            }
        }
        Ok(program)
    }

    /// `hint` as written in `module`, with every name resolved to its declaring module.
    pub fn qualify(&self, module: &str, hint: &TypeHint) -> TypeHint {
        let empty = HashMap::new();
        let uses = self.uses.get(module).unwrap_or(&empty);
        let declared = self.declared.get(module);
        workaround::qualify_hint(hint, module, uses, &|n| {
            declared.is_some_and(|d| d.contains(n))
        })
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
                syn::FnArg::Typed(pt) => self.qualify(module, &TypeHint::from_syn(&pt.ty)),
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
        self.modules
            .iter()
            .map(|m| m.source.len() + m.engine_source.len())
            .sum()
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
            args: self.qualify(module, &TypeHint::Tuple(args)),
            ret: self.qualify(module, &ret),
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

/// The sandbox checks the engine does not make (see [`workaround::AMBIENT_MACROS`] and
/// [`workaround::AMBIENT_NAMES`]).
pub fn vet(module: &str, file: &syn::File) -> Vec<Diagnostic> {
    struct V<'a> {
        module: &'a str,
        out: Vec<Diagnostic>,
    }
    impl V<'_> {
        fn refuse(&mut self, span: Span, what: String) {
            let s = span.start();
            self.out.push(Diagnostic::at(
                self.module,
                s.line as u32,
                s.column as u32 + 1,
                format!("{what} is not available to page code"),
            ));
        }
    }
    impl<'ast> Visit<'ast> for V<'_> {
        fn visit_macro(&mut self, m: &'ast syn::Macro) {
            if let Some(last) = m.path.segments.last() {
                let name = last.ident.to_string();
                if workaround::AMBIENT_MACROS.contains(&name.as_str()) {
                    self.refuse(last.ident.span(), format!("`{name}!`"));
                }
            }
            syn::visit::visit_macro(self, m);
        }
        fn visit_expr_method_call(&mut self, m: &'ast syn::ExprMethodCall) {
            let name = m.method.to_string();
            if workaround::AMBIENT_NAMES.contains(&name.as_str()) {
                self.refuse(m.method.span(), format!("`.{name}()`"));
            }
            syn::visit::visit_expr_method_call(self, m);
        }
        fn visit_path_segment(&mut self, s: &'ast syn::PathSegment) {
            let name = s.ident.to_string();
            if workaround::AMBIENT_NAMES.contains(&name.as_str()) {
                self.refuse(s.ident.span(), format!("`{name}`"));
            }
            syn::visit::visit_path_segment(self, s);
        }
    }
    let mut v = V {
        module,
        out: Vec::new(),
    };
    v.visit_file(file);
    v.out
}

/// Each `use` of `file`, flattened: alias to engine path. Leading `crate::` and `self::` go;
/// `super::` is resolved against `module`; glob imports and `rweb::` paths are left out (the
/// engine ignores globs, and `rweb` names are the host's).
pub fn collect_uses(module: &str, file: &syn::File) -> HashMap<String, Vec<String>> {
    fn walk(tree: &syn::UseTree, prefix: &mut Vec<String>, out: &mut Vec<(String, Vec<String>)>) {
        match tree {
            syn::UseTree::Path(p) => {
                prefix.push(p.ident.to_string());
                walk(&p.tree, prefix, out);
                prefix.pop();
            }
            syn::UseTree::Name(n) => {
                let mut path = prefix.clone();
                path.push(n.ident.to_string());
                out.push((n.ident.to_string(), path));
            }
            syn::UseTree::Rename(r) => {
                let mut path = prefix.clone();
                path.push(r.ident.to_string());
                out.push((r.rename.to_string(), path));
            }
            syn::UseTree::Glob(_) => {}
            syn::UseTree::Group(g) => {
                for t in &g.items {
                    walk(t, prefix, out);
                }
            }
        }
    }
    let mut flat = Vec::new();
    for item in &file.items {
        if let syn::Item::Use(u) = item {
            walk(&u.tree, &mut Vec::new(), &mut flat);
        }
    }
    let here: Vec<String> = module.split("::").map(str::to_owned).collect();
    let mut out = HashMap::new();
    for (alias, path) in flat {
        let mut resolved: Vec<String> = Vec::new();
        let mut segs = path.as_slice();
        match segs.first().map(String::as_str) {
            Some("crate") => segs = &segs[1..],
            Some("self") => {
                resolved.extend(here.iter().cloned());
                segs = &segs[1..];
            }
            Some("super") => {
                let mut base = here.clone();
                while segs.first().map(String::as_str) == Some("super") {
                    base.pop();
                    segs = &segs[1..];
                }
                resolved.extend(base);
            }
            Some("rweb") | Some("std") | Some("core") | Some("alloc") => continue,
            _ => {}
        }
        resolved.extend(segs.iter().cloned());
        if resolved.len() >= 2 {
            out.insert(alias, resolved);
        }
    }
    out
}

fn declared_types(file: &syn::File) -> BTreeSet<String> {
    file.items
        .iter()
        .filter_map(|i| match i {
            syn::Item::Struct(s) => Some(s.ident.to_string()),
            syn::Item::Enum(e) => Some(e.ident.to_string()),
            syn::Item::Type(t) => Some(t.ident.to_string()),
            _ => None,
        })
        .collect()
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
    fn stubs_are_read_with_their_types_resolved() {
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
        assert_eq!(
            stub.ret,
            TypeHint::Result(
                Box::new(TypeHint::Named(vec!["models".into(), "Order".into()])),
                Box::new(TypeHint::Named(vec![
                    "rweb".into(),
                    "prelude".into(),
                    "RpcError".into()
                ]))
            )
        );
    }

    #[test]
    fn ambient_output_and_timers_are_refused_with_a_place() {
        let err = Program::analyze(vec![module(
            "m",
            "pub fn f(cx: &mut App) {\n    println!(\"hi\");\n    let _ = cx.background_executor();\n    std::dbg!(1);\n}",
        )])
        .unwrap_err();
        let lines: Vec<u32> = err.iter().map(|d| d.line).collect();
        assert_eq!(lines, vec![2, 3, 4], "{err:?}");
        assert!(err[0].message.contains("`println!`"));
    }

    #[test]
    fn deep_nesting_is_refused_before_parsing() {
        let src = format!("fn f() {{ {}1{} }}", "(".repeat(10_000), ")".repeat(10_000));
        let err = Program::analyze(vec![module("m", &src)]).unwrap_err();
        assert!(err[0].message.contains("nests deeper"));
    }

    #[test]
    fn cross_module_methods_get_forwarders() {
        let p = Program::analyze(vec![
            module(
                "models",
                "pub struct Order { pub n: u64 }\nimpl Order { pub fn total(&self, k: u64) -> u64 { self.n * k } }",
            ),
            module("orders", "use crate::models::Order;\npub fn f(o: &Order) -> u64 { o.total(2) }"),
        ])
        .unwrap();
        let models = &p.modules[0].engine_source;
        let orders = &p.modules[1].engine_source;
        assert!(models.contains("pub fn __rweb_fwd__Order__total(this: &Order, a0: u64) -> u64"));
        assert!(orders.contains("use models::__rweb_fwd__Order__total;"));
        assert!(orders.contains("impl Order {"));
        assert!(orders.starts_with(&p.modules[1].source));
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
    fn a_module_may_not_take_the_prelude_name() {
        let src = "pub enum RpcError { Forged }";
        let errors = Program::analyze(vec![(
            "rweb".to_owned(),
            src.to_owned(),
            vec![SymbolHash::of(src.as_bytes())],
        )])
        .unwrap_err();
        assert!(errors[0].message.contains("prelude"), "{errors:?}");
    }

    #[test]
    fn the_prelude_error_encodes_exactly_as_the_sdk_error() {
        use hot_ui::{CompileConfig, EvalLimits, HotEngine, WireLimits, WireType};
        use rweb::rpc::RpcError;
        let mut engine = HotEngine::with_config(EvalLimits::DEFAULT, CompileConfig::sandboxed());
        engine
            .upsert_module(workaround::PRELUDE_MODULE, PRELUDE_SOURCE)
            .unwrap();
        engine.compile_all(workaround::PRELUDE_MODULE).unwrap();
        let hint = TypeHint::Result(
            Box::new(TypeHint::Unit),
            Box::new(TypeHint::Named(vec![
                "rweb".to_owned(),
                "prelude".to_owned(),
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
                        module: workaround::PRELUDE_MODULE,
                        hint: &hint,
                    };
                    let value = hot_ui::decode_postcard(reg, wire, &bytes, &WireLimits::DEFAULT)?;
                    hot_ui::encode_postcard(
                        reg,
                        WireType::Hint {
                            module: workaround::PRELUDE_MODULE,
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
