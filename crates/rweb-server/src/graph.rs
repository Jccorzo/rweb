//! The item graph of an app: which item names which, resolved the way `rustc` resolves paths,
//! and the closure of a set of roots. The projector uses it to decide what clients may see,
//! the slicer to decide what one route needs; one definition serves both.
//!
//! # Reachability rules
//!
//! An item reaches every item a path in it resolves to: paths in types, expressions, patterns,
//! struct literals, trait bounds, `derive` lists and `#[serde(with = "..")]`, and the paths and
//! `{name}` arguments inside macro invocations. A path through an enum variant or associated
//! item (`Status::Open`, `Order::new`) reaches the type. A server function reaches only the
//! types of its signature (its body stays on the server).
//!
//! An `impl` block is reached when every item of the crate its self type names is reached
//! (`impl Order`, `impl Display for Order`); when the self type names nothing of the crate
//! (`impl<T: Priced> Total for T`), when an item of the crate in its header is reached. An
//! `impl` whose header names anything server-only is never reached: it is server code.
//! Method calls reach nothing by themselves: a value's type always comes from a path or
//! signature that already reached it, and following method names alone would pull in the
//! methods of unrelated server-only types.
//!
//! A one-segment path that names a local binding (a parameter, `let`, pattern or generic) of
//! the same item is soft: it reaches a same-named item of the module when one exists (so
//! constants in patterns work), but does not count as naming a server-only item.

use std::collections::{BTreeMap, BTreeSet};

use proc_macro2::{TokenStream, TokenTree};
use syn::ext::IdentExt;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};

use crate::diag::Location;

/// Index of a node in [`Graph::nodes`].
pub(crate) type NodeId = usize;

/// A path an item names.
#[derive(Clone, Debug)]
pub(crate) struct Ref {
    pub(crate) segs: Vec<String>,
    pub(crate) soft: bool,
    pub(crate) at: Location,
}

/// A macro invocation inside an item.
#[derive(Clone, Debug)]
pub(crate) struct MacroUse {
    pub(crate) path: Vec<String>,
    pub(crate) at: Location,
}

/// What a node is.
#[derive(Clone, Debug)]
pub(crate) enum NodeKind {
    /// A named item: fn, struct, enum, const, static, type alias, trait.
    Item,
    /// An `impl` block, with the paths of its self type and of the rest of its header.
    Impl {
        self_refs: Vec<Ref>,
        header_refs: Vec<Ref>,
    },
    /// A `use` declaration (resolution goes through it; it names nothing itself).
    Use,
    /// An inline `mod` block.
    Mod,
}

/// Whether a node may reach clients.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Exposure {
    /// It may, when reached.
    Client,
    /// It must not: naming it from client code is an error. The text says what it is.
    ServerOnly(String),
}

/// One item.
#[derive(Clone, Debug)]
pub(crate) struct Node {
    /// The module it is declared in (`orders`, `orders::inner` for an inline module).
    pub(crate) module: String,
    /// Its name, if it has one.
    pub(crate) name: Option<String>,
    /// The top-level item of its file it belongs to.
    pub(crate) unit: usize,
    pub(crate) kind: NodeKind,
    pub(crate) exposure: Exposure,
    pub(crate) refs: Vec<Ref>,
    pub(crate) macros: Vec<MacroUse>,
    pub(crate) at: Location,
}

impl Node {
    /// `module::name` for messages.
    pub(crate) fn display(&self) -> String {
        let name = self.name.as_deref().unwrap_or(match self.kind {
            NodeKind::Impl { .. } => "<impl>",
            NodeKind::Use => "<use>",
            _ => "<item>",
        });
        if self.module.is_empty() {
            name.to_owned()
        } else {
            format!("{}::{name}", self.module)
        }
    }
}

/// A name of a module that clients do not have.
#[derive(Clone, Debug)]
pub(crate) struct Removed {
    pub(crate) at: Location,
    pub(crate) why: String,
}

/// What one module's namespace holds.
#[derive(Clone, Debug, Default)]
pub(crate) struct Scope {
    pub(crate) items: BTreeMap<String, Vec<NodeId>>,
    /// Local name → the path a `use` binds it to.
    pub(crate) uses: BTreeMap<String, Vec<String>>,
    /// The prefixes of glob imports.
    pub(crate) globs: Vec<Vec<String>>,
    pub(crate) children: BTreeSet<String>,
    pub(crate) removed: BTreeMap<String, Removed>,
}

/// What a path resolves to.
#[derive(Clone, Debug)]
pub(crate) enum Resolved {
    /// Items of the crate.
    Nodes(Vec<NodeId>),
    /// A module of the crate.
    Module,
    /// Something clients do not have.
    Removed { name: String, removed: Removed },
    /// Something from outside the crate (or a local binding), by its full path.
    External(Vec<String>),
    /// Nothing.
    Unknown,
}

/// The nodes a closure reached.
pub(crate) type Reach = BTreeSet<NodeId>;

/// Why something a client item names cannot reach clients.
#[derive(Clone, Debug)]
pub(crate) struct Leak {
    /// The client item.
    pub(crate) from: NodeId,
    /// Where it names it.
    pub(crate) at: Location,
    /// What it names, in a sentence fragment.
    pub(crate) what: String,
    /// Where that is declared, with a note.
    pub(crate) related: Option<(Location, String)>,
}

/// The crate's items and namespaces.
#[derive(Clone, Debug, Default)]
pub(crate) struct Graph {
    pub(crate) nodes: Vec<Node>,
    pub(crate) scopes: BTreeMap<String, Scope>,
    /// Crates (first path segments) whose code must never reach clients.
    pub(crate) server_only_crates: BTreeSet<String>,
}

const MAX_HOPS: usize = 32;

/// `std` modules that clients must never name.
const SERVER_ONLY_STD: &[&str] = &["env", "fs", "process", "net", "os"];

fn parent(module: &str) -> Option<String> {
    if module.is_empty() {
        None
    } else {
        Some(
            module
                .rsplit_once("::")
                .map_or(String::new(), |(p, _)| p.to_owned()),
        )
    }
}

pub(crate) fn child(module: &str, name: &str) -> String {
    if module.is_empty() {
        name.to_owned()
    } else {
        format!("{module}::{name}")
    }
}

impl Graph {
    pub(crate) fn scope_mut(&mut self, module: &str) -> &mut Scope {
        self.scopes.entry(module.to_owned()).or_default()
    }

    /// Whether an external path is server-only: a server-only crate, or `std::{env, fs,
    /// process, net, os}` (also through `core` and `alloc`).
    pub(crate) fn server_only_external(&self, path: &[String]) -> Option<String> {
        let root = path.first()?;
        let root_name = root.as_str();
        if self.server_only_crates.contains(root_name)
            || self
                .server_only_crates
                .iter()
                .any(|c| c.ends_with('*') && root_name.starts_with(&c[..c.len() - 1]))
        {
            return Some(format!("`{root_name}`, a server-only crate"));
        }
        if matches!(root_name, "std" | "core" | "alloc")
            && path
                .get(1)
                .is_some_and(|m| SERVER_ONLY_STD.contains(&m.as_str()))
        {
            return Some(format!(
                "`{root_name}::{}`, which only the server can use",
                path[1]
            ));
        }
        None
    }

    /// Resolves `segs` as written in `module`.
    pub(crate) fn resolve(&self, module: &str, segs: &[String]) -> Resolved {
        self.resolve_at(module, segs, 0)
    }

    fn resolve_at(&self, module: &str, segs: &[String], hops: usize) -> Resolved {
        if hops > MAX_HOPS || segs.is_empty() {
            return Resolved::Unknown;
        }
        let mut cur = module.to_owned();
        let mut rest = segs;
        let mut anchored = false;
        match segs[0].as_str() {
            "crate" => {
                cur = String::new();
                rest = &segs[1..];
                anchored = true;
            }
            "self" => {
                rest = &segs[1..];
                anchored = true;
            }
            "super" => {
                while rest.first().is_some_and(|s| s == "super") {
                    match parent(&cur) {
                        Some(p) => cur = p,
                        None => return Resolved::Unknown,
                    }
                    rest = &rest[1..];
                }
                anchored = true;
            }
            "Self" => return Resolved::External(segs.to_vec()),
            EXTERN_ROOT => return Resolved::External(segs[1..].to_vec()),
            _ => {}
        }
        if rest.is_empty() {
            return Resolved::Module;
        }
        for (i, seg) in rest.iter().enumerate() {
            let Some(scope) = self.scopes.get(&cur) else {
                return Resolved::Unknown;
            };
            if let Some(ids) = scope.items.get(seg) {
                return Resolved::Nodes(ids.clone());
            }
            if scope.children.contains(seg) {
                cur = child(&cur, seg);
                if i + 1 == rest.len() {
                    return Resolved::Module;
                }
                continue;
            }
            if let Some(leaf) = scope.uses.get(seg) {
                let mut target = leaf.clone();
                target.extend(rest[i + 1..].iter().cloned());
                return self.resolve_at(&cur, &target, hops + 1);
            }
            if let Some(removed) = scope.removed.get(seg) {
                return Resolved::Removed {
                    name: child(&cur, seg),
                    removed: removed.clone(),
                };
            }
            // Glob imports: the crate's own modules first, then other crates.
            let mut external: Option<Vec<String>> = None;
            for prefix in &scope.globs {
                let mut path = prefix.clone();
                path.extend(rest[i..].iter().cloned());
                match self.resolve_at(&cur, &path, hops + 1) {
                    // A glob of another crate can only be trusted for one name (`Document`
                    // from `rweb::prelude::*`): `sqlx::PgPool` names the crate `sqlx`.
                    Resolved::External(p) if rest.len() - i == 1 => {
                        if external.is_none() || self.server_only_external(&p).is_none() {
                            external = Some(p);
                        }
                    }
                    Resolved::External(_) => {}
                    Resolved::Unknown => {}
                    found => return found,
                }
            }
            if let Some(p) = external {
                return Resolved::External(p);
            }
            if i == 0 && !anchored {
                return Resolved::External(rest.to_vec());
            }
            return Resolved::Unknown;
        }
        Resolved::Module
    }

    /// Every node reachable from `roots`, or every place where client code names what clients
    /// cannot have.
    pub(crate) fn closure(&self, roots: &[NodeId]) -> Result<Reach, Vec<Leak>> {
        let mut reach = Reach::new();
        let mut leaks = Vec::new();
        let mut work: Vec<NodeId> = roots.to_vec();
        loop {
            while let Some(id) = work.pop() {
                if !reach.insert(id) {
                    continue;
                }
                let node = &self.nodes[id];
                let header = match &node.kind {
                    NodeKind::Impl {
                        self_refs,
                        header_refs,
                    } => self_refs.iter().chain(header_refs).collect::<Vec<_>>(),
                    _ => Vec::new(),
                };
                for r in node.refs.iter().chain(header) {
                    match self.resolve(&node.module, &r.segs) {
                        Resolved::Nodes(ids) => {
                            for target in ids {
                                match &self.nodes[target].exposure {
                                    Exposure::Client => work.push(target),
                                    Exposure::ServerOnly(_) if r.soft => {}
                                    Exposure::ServerOnly(why) => {
                                        leaks.push(Leak {
                                            from: id,
                                            at: r.at.clone(),
                                            what: format!(
                                                "`{}`, {why}",
                                                self.nodes[target].display()
                                            ),
                                            related: Some((
                                                self.nodes[target].at.clone(),
                                                format!(
                                                    "`{}` is declared here",
                                                    self.nodes[target].display()
                                                ),
                                            )),
                                        });
                                    }
                                }
                            }
                        }
                        Resolved::Removed { name, removed } => {
                            if !r.soft {
                                leaks.push(Leak {
                                    from: id,
                                    at: r.at.clone(),
                                    what: format!("`{name}`, {}", removed.why),
                                    related: Some((
                                        removed.at.clone(),
                                        format!("`{name}` is declared here"),
                                    )),
                                });
                            }
                        }
                        Resolved::External(path) => match self.server_only_external(&path) {
                            Some(why) if !(r.soft && r.segs.len() == 1) => leaks.push(Leak {
                                from: id,
                                at: r.at.clone(),
                                what: format!("`{}`, from {why}", path.join("::")),
                                related: None,
                            }),
                            _ => {}
                        },
                        Resolved::Module | Resolved::Unknown => {}
                    }
                }
            }
            // Impl blocks whose self type (or header) is now reached.
            let before = work.len();
            for (id, node) in self.nodes.iter().enumerate() {
                if reach.contains(&id) {
                    continue;
                }
                if let NodeKind::Impl {
                    self_refs,
                    header_refs,
                } = &node.kind
                    && self.impl_applies(node, self_refs, header_refs, &reach)
                {
                    work.push(id);
                }
            }
            if work.len() == before {
                break;
            }
        }
        if leaks.is_empty() {
            Ok(reach)
        } else {
            Err(leaks)
        }
    }

    /// The crate's items a list of paths names, or `None` when one of them names something
    /// server-only.
    fn local_targets(&self, module: &str, refs: &[Ref]) -> Option<BTreeSet<NodeId>> {
        let mut out = BTreeSet::new();
        for r in refs {
            match self.resolve(module, &r.segs) {
                Resolved::Nodes(ids) => {
                    for id in ids {
                        if self.nodes[id].exposure != Exposure::Client {
                            return None;
                        }
                        out.insert(id);
                    }
                }
                Resolved::Removed { .. } => return None,
                Resolved::External(p) if self.server_only_external(&p).is_some() => return None,
                _ => {}
            }
        }
        Some(out)
    }

    fn impl_applies(
        &self,
        node: &Node,
        self_refs: &[Ref],
        header_refs: &[Ref],
        reach: &Reach,
    ) -> bool {
        let (Some(own), Some(header)) = (
            self.local_targets(&node.module, self_refs),
            self.local_targets(&node.module, header_refs),
        ) else {
            return false;
        };
        if own.is_empty() {
            header.iter().any(|id| reach.contains(id))
        } else {
            own.iter().all(|id| reach.contains(id))
        }
    }
}

/// Collects the paths, bindings and macros of an item.
pub(crate) struct Collector<'a> {
    file: &'a str,
    pub(crate) refs: Vec<Ref>,
    pub(crate) macros: Vec<MacroUse>,
    bound: BTreeSet<String>,
}

/// Macros whose string arguments are format strings (`{name}` names a binding or item).
const FORMAT_MACROS: &[&str] = &[
    "format",
    "format_args",
    "print",
    "println",
    "eprint",
    "eprintln",
    "write",
    "writeln",
    "panic",
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "unreachable",
    "todo",
    "unimplemented",
];

/// The segments of a path. A leading `::` (always another crate) is kept as a `::` segment.
pub(crate) fn segs(path: &syn::Path) -> Vec<String> {
    let mut out = Vec::with_capacity(path.segments.len() + 1);
    if path.leading_colon.is_some() {
        out.push(EXTERN_ROOT.to_owned());
    }
    out.extend(path.segments.iter().map(|s| s.ident.unraw().to_string()));
    out
}

/// The first segment of a path written with a leading `::`.
pub(crate) const EXTERN_ROOT: &str = "::";

impl<'a> Collector<'a> {
    pub(crate) fn new(file: &'a str) -> Self {
        Self {
            file,
            refs: Vec::new(),
            macros: Vec::new(),
            bound: BTreeSet::new(),
        }
    }

    fn push(&mut self, segs: Vec<String>, span: proc_macro2::Span, soft: bool) {
        if segs.is_empty() {
            return;
        }
        self.refs.push(Ref {
            segs,
            soft,
            at: Location::of(self.file, span),
        });
    }

    /// The refs, with one-segment paths that name a binding of the item marked soft.
    pub(crate) fn finish(mut self) -> (Vec<Ref>, Vec<MacroUse>) {
        for r in &mut self.refs {
            if r.segs.len() == 1 && self.bound.contains(&r.segs[0]) {
                r.soft = true;
            }
        }
        (self.refs, self.macros)
    }

    /// Paths inside a macro's tokens: `a::b::c` sequences and single identifiers (soft).
    fn scan_tokens(&mut self, tokens: TokenStream, format: bool) {
        let mut current: Vec<String> = Vec::new();
        let mut span = proc_macro2::Span::call_site();
        let mut colons = 0;
        let mut after_dot = false;
        let flush = |this: &mut Self, current: &mut Vec<String>, span| {
            if !current.is_empty() {
                let soft = current.len() == 1;
                this.push(std::mem::take(current), span, soft);
            }
        };
        for tt in tokens {
            match tt {
                TokenTree::Ident(ident) => {
                    if colons == 2 && !current.is_empty() {
                        current.push(ident.unraw().to_string());
                    } else {
                        flush(self, &mut current, span);
                        if !after_dot {
                            current.push(ident.unraw().to_string());
                            span = ident.span();
                        }
                    }
                    colons = 0;
                    after_dot = false;
                }
                TokenTree::Punct(p) if p.as_char() == ':' => {
                    colons += 1;
                }
                TokenTree::Punct(p) => {
                    flush(self, &mut current, span);
                    colons = 0;
                    after_dot = p.as_char() == '.';
                }
                TokenTree::Group(g) => {
                    flush(self, &mut current, span);
                    colons = 0;
                    after_dot = false;
                    self.scan_tokens(g.stream(), format);
                }
                TokenTree::Literal(lit) => {
                    flush(self, &mut current, span);
                    colons = 0;
                    after_dot = false;
                    if format
                        && let Ok(syn::Lit::Str(s)) = syn::parse_str::<syn::Lit>(&lit.to_string())
                    {
                        for name in format_args(&s.value()) {
                            self.push(vec![name], lit.span(), true);
                        }
                    }
                }
            }
        }
        flush(self, &mut current, span);
    }
}

/// The names a format string's `{name}` and `{name:..}` arguments use.
fn format_args(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
            }
            '{' => {
                let name: String = chars
                    .by_ref()
                    .take_while(|c| *c != '}' && *c != ':')
                    .collect();
                let name = name.trim();
                if name
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphabetic() || c == '_')
                {
                    out.push(name.split('.').next().unwrap_or(name).to_owned());
                }
            }
            _ => {}
        }
    }
    out
}

impl<'ast> Visit<'ast> for Collector<'_> {
    fn visit_path(&mut self, path: &'ast syn::Path) {
        self.push(segs(path), path.span(), false);
        visit::visit_path(self, path);
    }

    fn visit_pat_ident(&mut self, pat: &'ast syn::PatIdent) {
        let name = pat.ident.unraw().to_string();
        self.bound.insert(name.clone());
        // A constant or unit struct in a pattern looks the same as a binding.
        self.push(vec![name], pat.ident.span(), true);
        visit::visit_pat_ident(self, pat);
    }

    fn visit_type_param(&mut self, param: &'ast syn::TypeParam) {
        self.bound.insert(param.ident.unraw().to_string());
        visit::visit_type_param(self, param);
    }

    fn visit_const_param(&mut self, param: &'ast syn::ConstParam) {
        self.bound.insert(param.ident.unraw().to_string());
        visit::visit_const_param(self, param);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        let path = segs(&mac.path);
        let format = path
            .last()
            .is_some_and(|last| FORMAT_MACROS.contains(&last.as_str()));
        self.macros.push(MacroUse {
            path,
            at: Location::of(self.file, mac.path.span()),
        });
        self.scan_tokens(mac.tokens.clone(), format);
    }

    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        if attr.path().is_ident("derive") {
            let _ = attr.parse_nested_meta(|meta| {
                self.push(segs(&meta.path), meta.path.span(), false);
                Ok(())
            });
        } else if attr.path().is_ident("serde") {
            let _ = attr.parse_nested_meta(|meta| {
                let key = meta.path.get_ident().map(ToString::to_string);
                if matches!(
                    key.as_deref(),
                    Some(
                        "with"
                            | "serialize_with"
                            | "deserialize_with"
                            | "default"
                            | "from"
                            | "try_from"
                            | "into"
                    )
                ) && let Ok(value) = meta.value()
                    && let Ok(lit) = value.parse::<syn::LitStr>()
                    && let Ok(path) = lit.parse::<syn::Path>()
                {
                    self.push(segs(&path), lit.span(), false);
                } else if meta.input.peek(syn::Token![=]) {
                    let _ = meta.value().and_then(|v| v.parse::<syn::Expr>());
                } else if meta.input.peek(syn::token::Paren) {
                    let _ = meta.parse_nested_meta(|_| Ok(()));
                }
                Ok(())
            });
        }
    }
}

/// The paths, bindings and macros of anything visitable.
pub(crate) fn collect(file: &str, f: impl FnOnce(&mut Collector<'_>)) -> (Vec<Ref>, Vec<MacroUse>) {
    let mut c = Collector::new(file);
    f(&mut c);
    c.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_strings_name_their_arguments() {
        assert_eq!(
            format_args("{a} {{b}} {c:>4} {0} {d.e} {}"),
            ["a", "c", "d"]
        );
    }

    #[test]
    fn collects_paths_bindings_and_macros() {
        let item: syn::ItemFn = syn::parse_str(
            "fn f(id: Id) -> Out { let x = helper(id); match x { LIMIT => {}, _ => {} } \
             vec![a::b(), x]; format!(\"{x}{name}\"); x.method() }",
        )
        .unwrap();
        let (refs, macros) = collect("f.rs", |c| c.visit_item_fn(&item));
        let find = |name: &str| refs.iter().find(|r| r.segs.join("::") == name);
        assert!(!find("Id").unwrap().soft);
        assert!(!find("helper").unwrap().soft);
        assert!(find("id").unwrap().soft, "a parameter");
        assert!(find("LIMIT").unwrap().soft, "a binding or a constant");
        assert!(!find("a::b").unwrap().soft);
        assert!(find("name").unwrap().soft);
        assert!(find("method").is_none(), "method names reach nothing");
        let names: Vec<String> = macros.iter().map(|m| m.path.join("::")).collect();
        assert_eq!(names, ["vec", "format"]);
    }
}
