//! The projector: the client's view of an app's source.
//!
//! Clients receive Rust source. The projector decides which of it, and it fails closed: when it
//! cannot tell whether something is meant for clients, the build stops with a diagnostic at the
//! file, line and column, rather than guess. See `docs/SERVER.md` for the rules in prose.
//!
//! - A `#[server]` function becomes a stub whose body is one call carrying the function's name
//!   and schema hash; the body stays on the server.
//! - What clients see is the closure (`docs/SERVER.md` gives the rules) of the pages and the
//!   server stubs.
//!   Everything else is dropped: helpers only server bodies call, constants and types only they
//!   use, loaders, statics, and anything `#[cfg]`'d out for clients.
//! - A client item that names something clients cannot have (a static, a loader, an item or
//!   module `#[cfg]`'d out, a server-only crate, `std::{env, fs, process, net, os}`) is an error
//!   naming both.
//! - Doc comments and every attribute except `derive`, `serde`, `default` and `repr` are
//!   removed; an unknown attribute is an error. Regular comments never reach clients because
//!   the client source is printed from the syntax tree, which has none.
//! - Only known macros may appear in client code; `include!`-style and `env!`-style macros are
//!   refused anywhere clients can see.
//! - Item macros, `macro_rules!`, `extern crate`, `extern` blocks and unions are refused
//!   anywhere that is not `#[cfg]`'d out for clients: the projector cannot see what they define.

use std::collections::{BTreeMap, BTreeSet};

use rweb_protocol::caps::CapabilityMask;
use rweb_protocol::hash::SchemaHash;
use rweb_protocol::http::RpcName;
use rweb_protocol::manifest::ManifestArgs;
use rweb_protocol::page::{self, PageArgs};
use rweb_protocol::route::RoutePattern;
use rweb_protocol::schema::{self, TypeDecls};
use rweb_protocol::server::{ServerArgs, check_signature};
use syn::ext::IdentExt;
use syn::spanned::Spanned;
use syn::visit::Visit;
use syn::visit_mut::{self, VisitMut};

use crate::cfg::{self, Truth};
use crate::diag::{BuildError, Diagnostic, Location, Stage};
use crate::graph::{
    Collector, Exposure, Graph, Leak, Node, NodeId, NodeKind, Reach, Removed, Resolved, child,
    collect, segs,
};
use crate::source::FileModule;

/// Crates whose code never reaches clients, unless the app says otherwise. A trailing `*`
/// matches a prefix.
pub const DEFAULT_SERVER_ONLY_CRATES: &[&str] = &[
    "argon2",
    "aws_config",
    "aws_sdk_*",
    "axum",
    "bcrypt",
    "diesel",
    "dotenv",
    "dotenvy",
    "hyper",
    "jsonwebtoken",
    "libc",
    "mongodb",
    "openssl",
    "postgres",
    "redis",
    "reqwest",
    "ring",
    "rusqlite",
    "rustls",
    "rweb_server",
    "sea_orm",
    "sqlx",
    "tokio",
    "tokio_postgres",
    "tower",
    "tracing",
];

/// Macros client code may use.
const CLIENT_MACROS: &[&str] = &[
    "assert",
    "assert_eq",
    "assert_ne",
    "concat",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "eprint",
    "eprintln",
    "format",
    "format_args",
    "matches",
    "panic",
    "print",
    "println",
    "stringify",
    "todo",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

/// Macros refused in client code, with why.
const REFUSED_MACROS: &[(&str, &str)] = &[
    ("include", "it pastes a file from the server's disk"),
    ("include_str", "it embeds a file from the server's disk"),
    ("include_bytes", "it embeds a file from the server's disk"),
    ("env", "it reads the server's build environment"),
    ("option_env", "it reads the server's build environment"),
];

/// Attributes client items keep.
const KEEP_ITEM_ATTRS: &[&str] = &["derive", "serde", "default", "repr"];
/// Attributes client fields and variants keep.
const KEEP_FIELD_ATTRS: &[&str] = &["serde", "default"];
/// Attributes removed wherever they are: documentation, lint levels, hints, the page marker.
const STRIP_ATTRS: &[&str] = &[
    "doc",
    "allow",
    "warn",
    "deny",
    "expect",
    "forbid",
    "inline",
    "must_use",
    "non_exhaustive",
    "deprecated",
    "track_caller",
    "cold",
    "automatically_derived",
    "page",
    "rweb::page",
];
/// Tool attribute namespaces removed wherever they are.
const STRIP_TOOLS: &[&str] = &["rustfmt", "clippy", "diagnostic"];

/// How each top-level item of a file maps to graph nodes.
#[derive(Clone, Debug)]
pub(crate) enum Shape {
    /// `#[cfg]`'d out for clients, or a file `mod` declaration.
    Dropped,
    /// One node.
    Node(NodeId),
    /// An inline module and its items.
    Mod { items: Vec<Shape> },
}

/// A top-level item of a file module: the unit of slicing.
#[derive(Clone, Debug)]
pub(crate) struct Unit {
    pub(crate) file: usize,
    pub(crate) index: usize,
    pub(crate) shape: Shape,
}

/// A `#[page]` function found in the source.
#[derive(Clone, Debug)]
pub struct PageDecl {
    pub(crate) node: NodeId,
    /// The module it is declared in (`orders`, `""` for the crate root).
    pub scope: String,
    /// The module clients load it from: its file's module.
    pub file_module: String,
    /// Its name.
    pub function: String,
    /// Its route.
    pub route: RoutePattern,
    /// Whether it has a loader.
    pub has_loader: bool,
    /// The capabilities its signature asks for.
    pub capabilities: CapabilityMask,
    /// What kind of data its output is, when the server renders it natively (a document or
    /// a scene page).
    pub data: Option<rweb_protocol::http::DataKind>,
    /// Where it is declared.
    pub at: Location,
}

/// A `#[server]` function found in the source.
#[derive(Clone, Debug)]
pub struct ServerDecl {
    pub(crate) node: NodeId,
    /// The module it is declared in.
    pub scope: String,
    /// Its RPC name.
    pub name: RpcName,
    /// Whether it is declared idempotent.
    pub idempotent: bool,
    /// Its schema hash: the value written into its client stub and checked on every call.
    pub schema: SchemaHash,
    /// Where it is declared.
    pub at: Location,
}

/// The syntax of a server function the stub is made from.
#[derive(Clone, Debug)]
pub(crate) struct ServerSyntax {
    sig: syn::Signature,
    vis: syn::Visibility,
}

/// Options of a build.
#[derive(Clone, Debug)]
pub struct BuildConfig {
    pub(crate) server_only_crates: BTreeSet<String>,
    pub(crate) externals: Vec<(String, String)>,
}

impl Default for BuildConfig {
    fn default() -> Self {
        Self {
            server_only_crates: DEFAULT_SERVER_ONLY_CRATES
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            externals: Vec::new(),
        }
    }
}

impl BuildConfig {
    /// The defaults: [`DEFAULT_SERVER_ONLY_CRATES`], and the SDK's wire types as the only
    /// external types.
    pub fn new() -> Self {
        Self::default()
    }

    /// Also treats crate `name` as server-only (`name*` for a prefix).
    #[must_use]
    pub fn server_only_crate(mut self, name: &str) -> Self {
        self.server_only_crates.insert(name.to_owned());
        self
    }

    /// Lets client code use crate `name` after all.
    #[must_use]
    pub fn client_crate(mut self, name: &str) -> Self {
        self.server_only_crates.remove(name);
        self
    }

    /// Vouches for a type from another crate in server function signatures (see
    /// `rweb_protocol::schema::TypeDecls::add_external`).
    #[must_use]
    pub fn external_type(mut self, path: &str, fingerprint: &str) -> Self {
        self.externals
            .push((path.to_owned(), fingerprint.to_owned()));
        self
    }
}

/// The parsed source as a graph, before deciding what clients see.
pub(crate) struct Model {
    pub(crate) files: Vec<FileModule>,
    pub(crate) graph: Graph,
    pub(crate) units: Vec<Unit>,
    pub(crate) pages: Vec<PageDecl>,
    pub(crate) servers: Vec<ServerDecl>,
    pub(crate) server_syntax: BTreeMap<NodeId, ServerSyntax>,
    pub(crate) manifests: Vec<ManifestCall>,
}

/// One `manifest!` invocation.
pub(crate) struct ManifestCall {
    pub(crate) scope: String,
    pub(crate) args: ManifestArgs,
    pub(crate) file: String,
    pub(crate) at: Location,
}

/// The client's source.
pub(crate) struct Projection {
    pub(crate) model: Model,
    /// What clients see: the closure of every page and server stub.
    pub(crate) reach: Reach,
    /// For each unit, its client item, if clients see it.
    pub(crate) items: Vec<Option<syn::Item>>,
}

/// The name clients know a file module by: its crate path, `crate` for the root.
pub(crate) fn client_module_name(module: &str) -> String {
    if module.is_empty() {
        "crate".to_owned()
    } else {
        module.to_owned()
    }
}

fn path_string(path: &syn::Path) -> String {
    path.segments
        .iter()
        .map(|s| s.ident.unraw().to_string())
        .collect::<Vec<_>>()
        .join("::")
}

fn is_server_attr(attr: &syn::Attribute) -> bool {
    matches!(path_string(attr.path()).as_str(), "server" | "rweb::server")
}

fn is_page_attr(attr: &syn::Attribute) -> bool {
    matches!(path_string(attr.path()).as_str(), "page" | "rweb::page")
}

/// Builds the graph: every item of every file module that clients could see, with what it
/// names. Item kinds the projector cannot see through are refused here.
pub(crate) fn model(files: Vec<FileModule>, config: &BuildConfig) -> Result<Model, BuildError> {
    let mut b = Builder {
        graph: Graph {
            server_only_crates: config.server_only_crates.clone(),
            ..Graph::default()
        },
        units: Vec::new(),
        pages: Vec::new(),
        servers: Vec::new(),
        server_syntax: BTreeMap::new(),
        manifests: Vec::new(),
        diags: Vec::new(),
        loaders: Vec::new(),
    };
    for (fi, fm) in files.iter().enumerate() {
        let scope = b.graph.scope_mut(&fm.module);
        for (name, at) in &fm.skipped {
            scope.removed.insert(
                name.clone(),
                Removed {
                    at: at.clone(),
                    why: "a module clients do not have (it is `#[cfg]`'d out for them)".into(),
                },
            );
        }
        for item in &fm.file.items {
            if let syn::Item::Mod(m) = item
                && m.content.is_none()
                && cfg::keeps(&m.attrs).unwrap_or(false)
            {
                let name = m.ident.unraw().to_string();
                b.graph.scope_mut(&fm.module).children.insert(name);
            }
        }
        for (index, item) in fm.file.items.iter().enumerate() {
            let unit = b.units.len();
            b.units.push(Unit {
                file: fi,
                index,
                shape: Shape::Dropped,
            });
            let shape = b.item(&fm.path, &fm.module, &fm.module, unit, item);
            b.units[unit].shape = shape;
        }
        let mut finder = ManifestFinder {
            file: &fm.path,
            scope: vec![fm.module.clone()],
            found: &mut b.manifests,
            diags: &mut b.diags,
        };
        finder.visit_file(&fm.file);
    }
    b.mark_loaders();
    if !b.diags.is_empty() {
        return Err(BuildError::new(Stage::Project, b.diags));
    }
    Ok(Model {
        files,
        graph: b.graph,
        units: b.units,
        pages: b.pages,
        servers: b.servers,
        server_syntax: b.server_syntax,
        manifests: b.manifests,
    })
}

struct Builder {
    graph: Graph,
    units: Vec<Unit>,
    pages: Vec<PageDecl>,
    servers: Vec<ServerDecl>,
    server_syntax: BTreeMap<NodeId, ServerSyntax>,
    manifests: Vec<ManifestCall>,
    diags: Vec<Diagnostic>,
    /// Pages' loaders: the page's scope, the path, the page.
    loaders: Vec<(String, syn::Path, String, Location)>,
}

fn item_attrs(item: &syn::Item) -> &[syn::Attribute] {
    match item {
        syn::Item::Const(i) => &i.attrs,
        syn::Item::Enum(i) => &i.attrs,
        syn::Item::ExternCrate(i) => &i.attrs,
        syn::Item::Fn(i) => &i.attrs,
        syn::Item::ForeignMod(i) => &i.attrs,
        syn::Item::Impl(i) => &i.attrs,
        syn::Item::Macro(i) => &i.attrs,
        syn::Item::Mod(i) => &i.attrs,
        syn::Item::Static(i) => &i.attrs,
        syn::Item::Struct(i) => &i.attrs,
        syn::Item::Trait(i) => &i.attrs,
        syn::Item::TraitAlias(i) => &i.attrs,
        syn::Item::Type(i) => &i.attrs,
        syn::Item::Union(i) => &i.attrs,
        syn::Item::Use(i) => &i.attrs,
        _ => &[],
    }
}

fn item_name(item: &syn::Item) -> Option<String> {
    let ident = match item {
        syn::Item::Const(i) => &i.ident,
        syn::Item::Enum(i) => &i.ident,
        syn::Item::Fn(i) => &i.sig.ident,
        syn::Item::Static(i) => &i.ident,
        syn::Item::Struct(i) => &i.ident,
        syn::Item::Trait(i) => &i.ident,
        syn::Item::Type(i) => &i.ident,
        syn::Item::Mod(i) => &i.ident,
        syn::Item::Union(i) => &i.ident,
        syn::Item::Macro(i) => i.ident.as_ref()?,
        _ => return None,
    };
    Some(ident.unraw().to_string())
}

/// Whether a `#[cfg]` keeps an impl or trait item; an unknown predicate is reported.
fn keeps_member(attrs: &[syn::Attribute], file: &str, diags: &mut Vec<Diagnostic>) -> bool {
    match cfg::keeps(attrs) {
        Ok(keep) => keep,
        Err(e) => {
            diags.push(Diagnostic::from_syn(file, &e));
            false
        }
    }
}

impl Builder {
    fn node(&mut self, node: Node) -> NodeId {
        let id = self.graph.nodes.len();
        if let Some(name) = &node.name
            && !matches!(node.kind, NodeKind::Mod)
        {
            self.graph
                .scope_mut(&node.module)
                .items
                .entry(name.clone())
                .or_default()
                .push(id);
        }
        self.graph.nodes.push(node);
        id
    }

    fn refuse(&mut self, file: &str, span: proc_macro2::Span, what: &str) {
        self.diags.push(Diagnostic::new(
            Location::of(file, span),
            format!(
                "{what} cannot be projected for clients: the projector cannot see what it defines or does; put it behind `#[cfg(feature = \"ssr\")]` if it is server-only"
            ),
        ));
    }

    /// One item declared in module `scope` (whose file module is `file_module`).
    fn item(
        &mut self,
        file: &str,
        file_module: &str,
        scope: &str,
        unit: usize,
        item: &syn::Item,
    ) -> Shape {
        match cfg::keeps(item_attrs(item)) {
            Ok(true) => {}
            Ok(false) => {
                if let Some(name) = item_name(item) {
                    let span = match item {
                        syn::Item::Fn(f) => f.sig.ident.span(),
                        other => other.span(),
                    };
                    self.graph.scope_mut(scope).removed.insert(
                        name,
                        Removed {
                            at: Location::of(file, span),
                            why: "which is `#[cfg]`'d out for clients".into(),
                        },
                    );
                }
                return Shape::Dropped;
            }
            Err(e) => {
                self.diags.push(Diagnostic::from_syn(file, &e));
                return Shape::Dropped;
            }
        }
        let name = item_name(item);
        let at = |span: proc_macro2::Span| Location::of(file, span);
        let base = |kind, exposure, refs, macros, at| Node {
            module: scope.to_owned(),
            name: name.clone(),
            unit,
            kind,
            exposure,
            refs,
            macros,
            at,
        };
        match item {
            syn::Item::Fn(f) => {
                let server_attr = f.attrs.iter().find(|a| is_server_attr(a));
                let page_attr = f.attrs.iter().find(|a| is_page_attr(a));
                let fn_at = at(f.sig.ident.span());
                if let Some(attr) = server_attr {
                    let (refs, macros) = collect(file, |c| c.visit_signature(&f.sig));
                    let id = self.node(base(
                        NodeKind::Item,
                        Exposure::Client,
                        refs,
                        macros,
                        fn_at.clone(),
                    ));
                    self.server_fn(file, scope, id, attr, f, fn_at);
                    Shape::Node(id)
                } else {
                    let (refs, macros) = collect(file, |c| c.visit_item_fn(f));
                    let id = self.node(base(
                        NodeKind::Item,
                        Exposure::Client,
                        refs,
                        macros,
                        fn_at.clone(),
                    ));
                    if let Some(attr) = page_attr {
                        self.page(file, file_module, scope, id, attr, f, fn_at);
                    }
                    Shape::Node(id)
                }
            }
            syn::Item::Struct(_)
            | syn::Item::Enum(_)
            | syn::Item::Type(_)
            | syn::Item::Const(_)
            | syn::Item::Trait(_) => {
                let (refs, macros) = match item {
                    syn::Item::Trait(t) => collect(file, |c| {
                        for a in &t.attrs {
                            c.visit_attribute(a);
                        }
                        c.visit_generics(&t.generics);
                        for bound in &t.supertraits {
                            c.visit_type_param_bound(bound);
                        }
                        for member in &t.items {
                            if keeps_member(trait_item_attrs(member), file, &mut self.diags) {
                                c.visit_trait_item(member);
                            }
                        }
                    }),
                    other => collect(file, |c| c.visit_item(other)),
                };
                if let syn::Item::Trait(t) = item {
                    self.refuse_member_macros_trait(file, t);
                }
                let span = item_ident_span(item);
                Shape::Node(self.node(base(
                    NodeKind::Item,
                    Exposure::Client,
                    refs,
                    macros,
                    at(span),
                )))
            }
            syn::Item::Static(s) => {
                let (refs, macros) = collect(file, |c| c.visit_item_static(s));
                Shape::Node(self.node(base(
                    NodeKind::Item,
                    Exposure::ServerOnly("a static: statics stay on the server".into()),
                    refs,
                    macros,
                    at(s.ident.span()),
                )))
            }
            syn::Item::Impl(i) => {
                let (self_refs, _) = collect(file, |c| c.visit_type(&i.self_ty));
                let (header_refs, _) = collect(file, |c| {
                    for a in &i.attrs {
                        c.visit_attribute(a);
                    }
                    c.visit_generics(&i.generics);
                    if let Some((_, path, _)) = &i.trait_ {
                        c.visit_path(path);
                    }
                });
                let mut c = Collector::new(file);
                for member in &i.items {
                    if let syn::ImplItem::Macro(m) = member {
                        self.refuse(file, m.span(), "a macro invocation in an `impl` block");
                        continue;
                    }
                    if keeps_member(impl_item_attrs(member), file, &mut self.diags) {
                        c.visit_impl_item(member);
                    }
                }
                let (refs, macros) = c.finish();
                Shape::Node(self.node(base(
                    NodeKind::Impl {
                        self_refs,
                        header_refs,
                    },
                    Exposure::Client,
                    refs,
                    macros,
                    at(i.impl_token.span()),
                )))
            }
            syn::Item::Use(u) => {
                let id = self.node(base(
                    NodeKind::Use,
                    Exposure::Client,
                    Vec::new(),
                    Vec::new(),
                    at(u.use_token.span()),
                ));
                let mut prefix = Vec::new();
                if u.leading_colon.is_some() {
                    prefix.push(crate::graph::EXTERN_ROOT.to_owned());
                }
                let scope_ref = self.graph.scope_mut(scope);
                use_leaves(&u.tree, &mut prefix, &mut |leaf| match leaf {
                    Leaf::Name(local, target) => {
                        scope_ref.uses.insert(local, target);
                    }
                    Leaf::Glob(prefix) => scope_ref.globs.push(prefix),
                });
                Shape::Node(id)
            }
            syn::Item::Mod(m) => match &m.content {
                None => Shape::Dropped,
                Some((_, items)) => {
                    let inner = child(scope, &m.ident.unraw().to_string());
                    self.graph
                        .scope_mut(scope)
                        .children
                        .insert(m.ident.unraw().to_string());
                    self.graph.scope_mut(&inner);
                    let _mod_node = self.node(base(
                        NodeKind::Mod,
                        Exposure::Client,
                        Vec::new(),
                        Vec::new(),
                        at(m.ident.span()),
                    ));
                    let shapes = items
                        .iter()
                        .map(|it| self.item(file, file_module, &inner, unit, it))
                        .collect();
                    Shape::Mod { items: shapes }
                }
            },
            syn::Item::Macro(m) => {
                let name = path_string(&m.mac.path);
                let what = if name == "macro_rules" {
                    "`macro_rules!`".to_owned()
                } else {
                    format!("the item macro `{name}!`")
                };
                self.refuse(file, m.mac.path.span(), &what);
                Shape::Dropped
            }
            syn::Item::ExternCrate(e) => {
                self.refuse(file, e.span(), "`extern crate`");
                Shape::Dropped
            }
            syn::Item::ForeignMod(e) => {
                self.refuse(file, e.span(), "an `extern` block");
                Shape::Dropped
            }
            syn::Item::Union(u) => {
                self.refuse(file, u.ident.span(), "a union");
                Shape::Dropped
            }
            syn::Item::TraitAlias(t) => {
                self.refuse(file, t.ident.span(), "a trait alias");
                Shape::Dropped
            }
            other => {
                self.refuse(file, other.span(), "this item");
                Shape::Dropped
            }
        }
    }

    fn refuse_member_macros_trait(&mut self, file: &str, t: &syn::ItemTrait) {
        for member in &t.items {
            if let syn::TraitItem::Macro(m) = member {
                self.refuse(file, m.span(), "a macro invocation in a trait");
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn page(
        &mut self,
        file: &str,
        file_module: &str,
        scope: &str,
        node: NodeId,
        attr: &syn::Attribute,
        f: &syn::ItemFn,
        at: Location,
    ) {
        let args: PageArgs = match attr.parse_args() {
            Ok(args) => args,
            Err(e) => return self.diags.push(Diagnostic::from_syn(file, &e)),
        };
        let route = match args.pattern() {
            Ok(route) => route,
            Err(e) => return self.diags.push(Diagnostic::from_syn(file, &e)),
        };
        let signature = match page::analyze(&f.sig, &route, args.loader.is_some()) {
            Ok(s) => s,
            Err(e) => {
                let span = e
                    .param
                    .and_then(|i| f.sig.inputs.iter().nth(i))
                    .map_or(f.sig.ident.span(), Spanned::span);
                return self
                    .diags
                    .push(Diagnostic::new(Location::of(file, span), e.message));
            }
        };
        let function = f.sig.ident.unraw().to_string();
        if let Some(loader) = &args.loader {
            self.loaders.push((
                scope.to_owned(),
                loader.clone(),
                graph_display(scope, &function),
                Location::of(file, loader.span()),
            ));
        }
        self.pages.push(PageDecl {
            node,
            scope: scope.to_owned(),
            file_module: file_module.to_owned(),
            function,
            route,
            has_loader: args.loader.is_some(),
            capabilities: signature.capabilities,
            data: signature.data_kind(&f.sig),
            at,
        });
    }

    fn server_fn(
        &mut self,
        file: &str,
        scope: &str,
        node: NodeId,
        attr: &syn::Attribute,
        f: &syn::ItemFn,
        at: Location,
    ) {
        let args = match ServerArgs::from_attribute(attr) {
            Ok(args) => args,
            Err(e) => return self.diags.push(Diagnostic::from_syn(file, &e)),
        };
        if let Err(e) = check_signature(&f.sig) {
            return self.diags.push(Diagnostic::from_syn(file, &e));
        }
        let function = f.sig.ident.unraw().to_string();
        let name = match RpcName::parse(&graph_display(scope, &function)) {
            Ok(name) => name,
            Err(e) => {
                return self.diags.push(Diagnostic::new(
                    at,
                    format!("this server function's name is not a valid RPC name: {e}"),
                ));
            }
        };
        self.servers.push(ServerDecl {
            node,
            scope: scope.to_owned(),
            name,
            idempotent: args.idempotent,
            schema: SchemaHash::from_u64(0),
            at,
        });
        self.server_syntax.insert(
            node,
            ServerSyntax {
                sig: f.sig.clone(),
                vis: f.vis.clone(),
            },
        );
    }

    /// A loader that is not a server function is server-only.
    fn mark_loaders(&mut self) {
        let servers: BTreeSet<NodeId> = self.servers.iter().map(|s| s.node).collect();
        for (scope, path, page, _) in std::mem::take(&mut self.loaders) {
            if let Resolved::Nodes(ids) = self.graph.resolve(&scope, &segs(&path)) {
                for id in ids {
                    if !servers.contains(&id) {
                        self.graph.nodes[id].exposure = Exposure::ServerOnly(format!(
                            "the loader of page `{page}`: loaders run on the server"
                        ));
                    }
                }
            }
        }
    }
}

fn graph_display(scope: &str, name: &str) -> String {
    child(scope, name)
}

fn item_ident_span(item: &syn::Item) -> proc_macro2::Span {
    match item {
        syn::Item::Struct(i) => i.ident.span(),
        syn::Item::Enum(i) => i.ident.span(),
        syn::Item::Type(i) => i.ident.span(),
        syn::Item::Const(i) => i.ident.span(),
        syn::Item::Trait(i) => i.ident.span(),
        other => other.span(),
    }
}

fn impl_item_attrs(item: &syn::ImplItem) -> &[syn::Attribute] {
    match item {
        syn::ImplItem::Const(i) => &i.attrs,
        syn::ImplItem::Fn(i) => &i.attrs,
        syn::ImplItem::Type(i) => &i.attrs,
        syn::ImplItem::Macro(i) => &i.attrs,
        _ => &[],
    }
}

fn trait_item_attrs(item: &syn::TraitItem) -> &[syn::Attribute] {
    match item {
        syn::TraitItem::Const(i) => &i.attrs,
        syn::TraitItem::Fn(i) => &i.attrs,
        syn::TraitItem::Type(i) => &i.attrs,
        syn::TraitItem::Macro(i) => &i.attrs,
        _ => &[],
    }
}

enum Leaf {
    /// A binding: the local name and the path it stands for.
    Name(String, Vec<String>),
    /// A glob: its prefix.
    Glob(Vec<String>),
}

/// The bindings of a `use` tree, the way `rustc` makes them.
fn use_leaves(tree: &syn::UseTree, prefix: &mut Vec<String>, out: &mut impl FnMut(Leaf)) {
    match tree {
        syn::UseTree::Path(p) => {
            prefix.push(p.ident.unraw().to_string());
            use_leaves(&p.tree, prefix, out);
            prefix.pop();
        }
        syn::UseTree::Name(n) => {
            let name = n.ident.unraw().to_string();
            if name == "self" {
                if let Some(last) = prefix.last() {
                    out(Leaf::Name(last.clone(), prefix.clone()));
                }
            } else {
                let mut target = prefix.clone();
                target.push(name.clone());
                out(Leaf::Name(name, target));
            }
        }
        syn::UseTree::Rename(r) => {
            let mut target = prefix.clone();
            let name = r.ident.unraw().to_string();
            if name != "self" {
                target.push(name);
            }
            out(Leaf::Name(r.rename.unraw().to_string(), target));
        }
        syn::UseTree::Glob(_) => out(Leaf::Glob(prefix.clone())),
        syn::UseTree::Group(g) => {
            for item in &g.items {
                use_leaves(item, prefix, out);
            }
        }
    }
}

/// Finds `manifest!` invocations, with the module each is in.
struct ManifestFinder<'a> {
    file: &'a str,
    scope: Vec<String>,
    found: &'a mut Vec<ManifestCall>,
    diags: &'a mut Vec<Diagnostic>,
}

impl<'ast> Visit<'ast> for ManifestFinder<'_> {
    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        let current = self.scope.last().cloned().unwrap_or_default();
        self.scope
            .push(child(&current, &m.ident.unraw().to_string()));
        syn::visit::visit_item_mod(self, m);
        self.scope.pop();
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if matches!(
            path_string(&mac.path).as_str(),
            "manifest" | "rweb::manifest"
        ) {
            match mac.parse_body::<ManifestArgs>() {
                Ok(args) => self.found.push(ManifestCall {
                    scope: self.scope.last().cloned().unwrap_or_default(),
                    args,
                    file: self.file.to_owned(),
                    at: Location::of(self.file, mac.path.span()),
                }),
                Err(e) => self.diags.push(Diagnostic::from_syn(self.file, &e)),
            }
        }
        syn::visit::visit_macro(self, mac);
    }
}

/// Decides what clients see, checks it, computes every server function's schema hash, and
/// prints the client items.
pub(crate) fn project(mut model: Model, config: &BuildConfig) -> Result<Projection, BuildError> {
    let roots: Vec<NodeId> = model
        .pages
        .iter()
        .map(|p| p.node)
        .chain(model.servers.iter().map(|s| s.node))
        .collect();
    let reach = match model.graph.closure(&roots) {
        Ok(reach) => reach,
        Err(leaks) => {
            return Err(BuildError::new(
                Stage::Project,
                leaks
                    .iter()
                    .map(|l| leak_diagnostic(&model.graph, l))
                    .collect(),
            ));
        }
    };
    let mut diags = Vec::new();
    for id in &reach {
        check_macros(&model.graph.nodes[*id], &mut diags);
    }
    // First pass: client items with placeholder schema hashes in the stubs (the declarations
    // the schema hash reads do not depend on them).
    let items = emit_all(&model, &reach, &BTreeMap::new(), &mut diags);
    if !diags.is_empty() {
        return Err(BuildError::new(Stage::Project, diags));
    }
    let mut decls = TypeDecls::new();
    for (path, fingerprint) in rweb::meta::SDK_WIRE_TYPES {
        decls.add_external(path, fingerprint);
    }
    for (prefix, names) in rweb::meta::SDK_GLOB_EXPORTS {
        decls.add_glob_exports(prefix, names.iter().copied());
    }
    for (path, fingerprint) in &config.externals {
        decls.add_external(path, fingerprint);
    }
    let mut by_module: BTreeMap<&str, Vec<syn::Item>> = BTreeMap::new();
    for (unit, item) in model.units.iter().zip(&items) {
        let module = model.files[unit.file].module.as_str();
        let list = by_module.entry(module).or_default();
        if let Some(item) = item {
            list.push(item.clone());
        }
    }
    for (module, list) in &by_module {
        if let Err(e) = decls.add_items(module, list) {
            diags.push(Diagnostic::new(
                Location::file_start(&model.files[0].path),
                e.to_string(),
            ));
        }
    }
    let mut schemas = BTreeMap::new();
    for server in &mut model.servers {
        let sig = &model.server_syntax[&server.node].sig;
        match schema::schema_hash(&server.name, sig, &server.scope, &decls) {
            Ok(hash) => {
                server.schema = hash;
                schemas.insert(server.node, hash);
            }
            Err(e) => diags.push(Diagnostic::new(
                server.at.clone(),
                format!(
                    "the schema hash of `{}` cannot be computed: {e}",
                    server.name
                ),
            )),
        }
    }
    if !diags.is_empty() {
        return Err(BuildError::new(Stage::Project, diags));
    }
    let items = emit_all(&model, &reach, &schemas, &mut diags);
    debug_assert!(diags.is_empty(), "the second pass repeats the first");
    Ok(Projection {
        model,
        reach,
        items,
    })
}

fn leak_diagnostic(graph: &Graph, leak: &Leak) -> Diagnostic {
    let from = &graph.nodes[leak.from];
    let mut d = Diagnostic::new(
        leak.at.clone(),
        format!(
            "`{}` is client code but names {}; clients cannot have it",
            from.display(),
            leak.what
        ),
    );
    d = d.related(
        from.at.clone(),
        format!("`{}` is declared here", from.display()),
    );
    if let Some((at, note)) = &leak.related {
        d = d.related(at.clone(), note.clone());
    }
    d
}

fn check_macros(node: &Node, diags: &mut Vec<Diagnostic>) {
    for m in &node.macros {
        let (prefix, last) = match m.path.split_last() {
            Some((last, prefix)) => (prefix, last.as_str()),
            None => continue,
        };
        let std_path = prefix.is_empty()
            || (prefix.len() == 1 && matches!(prefix[0].as_str(), "std" | "core" | "alloc"))
            || (prefix.len() == 2
                && prefix[0] == crate::graph::EXTERN_ROOT
                && matches!(prefix[1].as_str(), "std" | "core" | "alloc"));
        if let Some((_, why)) = REFUSED_MACROS.iter().find(|(name, _)| *name == last)
            && std_path
        {
            diags.push(Diagnostic::new(
                m.at.clone(),
                format!(
                    "`{last}!` cannot be used in client code (in `{}`): {why}",
                    node.display()
                ),
            ));
        } else if !(std_path && CLIENT_MACROS.contains(&last)) {
            diags.push(Diagnostic::new(
                m.at.clone(),
                format!(
                    "unknown macro `{}!` in client code (in `{}`): the projector cannot see what it expands to; client code may use {}",
                    m.path.join("::"),
                    node.display(),
                    CLIENT_MACROS
                        .iter()
                        .map(|n| format!("`{n}!`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
        }
    }
}

/// The client item of every unit.
fn emit_all(
    model: &Model,
    reach: &Reach,
    schemas: &BTreeMap<NodeId, SchemaHash>,
    diags: &mut Vec<Diagnostic>,
) -> Vec<Option<syn::Item>> {
    let servers: BTreeMap<NodeId, &ServerDecl> =
        model.servers.iter().map(|s| (s.node, s)).collect();
    let pages: BTreeSet<NodeId> = model.pages.iter().map(|p| p.node).collect();
    let e = Emitter {
        model,
        reach,
        schemas,
        servers: &servers,
        pages: &pages,
    };
    model
        .units
        .iter()
        .map(|unit| {
            let fm = &model.files[unit.file];
            let item = &fm.file.items[unit.index];
            let mut out = e.emit(item, &unit.shape)?;
            let mut s = Sanitizer {
                file: &fm.path,
                diags,
            };
            s.visit_item_mut(&mut out);
            Some(out)
        })
        .collect()
}

pub(crate) struct Emitter<'a> {
    pub(crate) model: &'a Model,
    pub(crate) reach: &'a Reach,
    pub(crate) schemas: &'a BTreeMap<NodeId, SchemaHash>,
    servers: &'a BTreeMap<NodeId, &'a ServerDecl>,
    pages: &'a BTreeSet<NodeId>,
}

impl Emitter<'_> {
    fn emit(&self, item: &syn::Item, shape: &Shape) -> Option<syn::Item> {
        match shape {
            Shape::Dropped => None,
            Shape::Mod { items } => {
                let syn::Item::Mod(m) = item else {
                    return None;
                };
                let (brace, content) = m.content.as_ref()?;
                let kept: Vec<syn::Item> = content
                    .iter()
                    .zip(items)
                    .filter_map(|(it, sh)| self.emit(it, sh))
                    .collect();
                let has_items = kept.iter().any(|i| !matches!(i, syn::Item::Use(_)));
                if !has_items {
                    return None;
                }
                let mut out = m.clone();
                out.content = Some((*brace, kept));
                Some(syn::Item::Mod(out))
            }
            Shape::Node(id) => {
                let node = &self.model.graph.nodes[*id];
                if let syn::Item::Use(u) = item {
                    let mut prefix = Vec::new();
                    if u.leading_colon.is_some() {
                        prefix.push(crate::graph::EXTERN_ROOT.to_owned());
                    }
                    let tree = self.prune(&node.module, &u.tree, &mut prefix)?;
                    let mut out = u.clone();
                    out.tree = tree;
                    return Some(syn::Item::Use(out));
                }
                if !self.reach.contains(id) {
                    return None;
                }
                Some(match item {
                    syn::Item::Fn(f) if self.servers.contains_key(id) => syn::Item::Fn(stub(
                        self.servers[id],
                        &self.model.server_syntax[id],
                        self.schemas.get(id).copied(),
                    )),
                    syn::Item::Fn(f) if self.pages.contains(id) => {
                        let mut out = f.clone();
                        out.attrs.retain(|a| !is_page_attr(a));
                        syn::Item::Fn(out)
                    }
                    syn::Item::Impl(i) => {
                        let mut out = i.clone();
                        out.items
                            .retain(|m| cfg::keeps(impl_item_attrs(m)).unwrap_or(false));
                        syn::Item::Impl(out)
                    }
                    syn::Item::Trait(t) => {
                        let mut out = t.clone();
                        out.items
                            .retain(|m| cfg::keeps(trait_item_attrs(m)).unwrap_or(false));
                        syn::Item::Trait(out)
                    }
                    other => other.clone(),
                })
            }
        }
    }

    /// Whether a `use` binding stays: it names something clients have.
    fn keeps_target(&self, module: &str, target: &[String]) -> bool {
        match self.model.graph.resolve(module, target) {
            Resolved::External(p) => self.model.graph.server_only_external(&p).is_none(),
            Resolved::Module => true,
            Resolved::Nodes(ids) => ids.iter().any(|id| self.reach.contains(id)),
            Resolved::Removed { .. } | Resolved::Unknown => false,
        }
    }

    /// A `use` tree with only the bindings that stay.
    fn prune(
        &self,
        module: &str,
        tree: &syn::UseTree,
        prefix: &mut Vec<String>,
    ) -> Option<syn::UseTree> {
        match tree {
            syn::UseTree::Path(p) => {
                prefix.push(p.ident.unraw().to_string());
                let inner = self.prune(module, &p.tree, prefix);
                prefix.pop();
                let mut out = p.clone();
                out.tree = Box::new(inner?);
                Some(syn::UseTree::Path(out))
            }
            syn::UseTree::Name(n) => {
                let mut target = prefix.clone();
                if n.ident != "self" {
                    target.push(n.ident.unraw().to_string());
                }
                self.keeps_target(module, &target).then(|| tree.clone())
            }
            syn::UseTree::Rename(r) => {
                let mut target = prefix.clone();
                if r.ident != "self" {
                    target.push(r.ident.unraw().to_string());
                }
                self.keeps_target(module, &target).then(|| tree.clone())
            }
            syn::UseTree::Glob(_) => {
                let keep = match self.model.graph.resolve(module, prefix) {
                    Resolved::Module => true,
                    Resolved::External(p) => self.model.graph.server_only_external(&p).is_none(),
                    _ => false,
                };
                keep.then(|| tree.clone())
            }
            syn::UseTree::Group(g) => {
                let items: syn::punctuated::Punctuated<syn::UseTree, syn::Token![,]> = g
                    .items
                    .iter()
                    .filter_map(|t| self.prune(module, t, prefix))
                    .collect();
                if items.is_empty() {
                    return None;
                }
                let mut out = g.clone();
                out.items = items;
                Some(syn::UseTree::Group(out))
            }
        }
    }
}

/// The client stub of a server function: its signature (without `mut` bindings) and one call.
fn stub(decl: &ServerDecl, syntax: &ServerSyntax, schema: Option<SchemaHash>) -> syn::ItemFn {
    let mut sig = syntax.sig.clone();
    let mut names = Vec::new();
    for input in &mut sig.inputs {
        if let syn::FnArg::Typed(pt) = input {
            pt.attrs.clear();
            if let syn::Pat::Ident(pi) = &mut *pt.pat {
                pi.mutability = None;
                pi.by_ref = None;
                pi.attrs.clear();
                names.push(pi.ident.clone());
            }
        }
    }
    let name = decl.name.as_str();
    let schema = syn::LitInt::new(
        &format!("{}u64", schema.unwrap_or(SchemaHash::from_u64(0))),
        proc_macro2::Span::call_site(),
    );
    let idempotent = decl.idempotent;
    let vis = &syntax.vis;
    syn::parse_quote! {
        #vis #sig {
            ::rweb::rpc::call(#name, #schema, #idempotent, (#(#names,)*)).await
        }
    }
}

/// Where an attribute is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    Item,
    Field,
    Interior,
}

/// Removes documentation and other attributes clients do not keep, and refuses the unknown.
struct Sanitizer<'a> {
    file: &'a str,
    diags: &'a mut Vec<Diagnostic>,
}

fn attr_name(attr: &syn::Attribute) -> String {
    path_string(attr.path())
}

fn changes_encoding(meta: &syn::Meta) -> bool {
    let name = path_string(meta.path());
    match name.as_str() {
        "serde" | "repr" => true,
        "derive" => {
            let mut found = false;
            if let syn::Meta::List(list) = meta {
                let _ = list.parse_nested_meta(|m| {
                    let last = m.path.segments.last().map(|s| s.ident.to_string());
                    if matches!(last.as_deref(), Some("Serialize" | "Deserialize")) {
                        found = true;
                    }
                    Ok(())
                });
            }
            found
        }
        _ => false,
    }
}

impl Sanitizer<'_> {
    fn error(&mut self, span: proc_macro2::Span, message: String) {
        self.diags
            .push(Diagnostic::new(Location::of(self.file, span), message));
    }

    fn attrs(&mut self, attrs: &mut Vec<syn::Attribute>, level: Level) {
        let mut out = Vec::with_capacity(attrs.len());
        let mut pending: Vec<syn::Attribute> = std::mem::take(attrs);
        pending.reverse();
        while let Some(attr) = pending.pop() {
            let name = attr_name(&attr);
            let tool = name.split("::").next().unwrap_or("");
            if STRIP_ATTRS.contains(&name.as_str()) || STRIP_TOOLS.contains(&tool) {
                continue;
            }
            match name.as_str() {
                "cfg" => {
                    let verdict = cfg::predicate(&attr).and_then(|p| cfg::eval(&p, false));
                    match (level, verdict) {
                        (Level::Item, Ok(Truth::True)) => {}
                        (Level::Item, Ok(Truth::False)) => self.error(
                            attr.span(),
                            "an item `#[cfg]`'d out for clients inside a function body is not supported in client code; move it out of the function".into(),
                        ),
                        (_, Err(e)) => self.diags.push(Diagnostic::from_syn(self.file, &e)),
                        _ => self.error(
                            attr.span(),
                            "`#[cfg]` on a field, variant, statement or expression is not supported in client code: the client and the server would disagree on the shape of the code"
                                .into(),
                        ),
                    }
                }
                "cfg_attr" => {
                    let parsed = match cfg::parse_cfg_attr(&attr) {
                        Ok(p) => p,
                        Err(e) => {
                            self.diags.push(Diagnostic::from_syn(self.file, &e));
                            continue;
                        }
                    };
                    let client = cfg::eval(&parsed.predicate, false);
                    let server = cfg::eval(&parsed.predicate, true);
                    match (client, server) {
                        (Ok(c), Ok(s)) if c != s && parsed.attrs.iter().any(changes_encoding) => {
                            self.error(
                                attr.span(),
                                "this `cfg_attr` changes `serde`, `repr` or a serde derive between the server and the client, so they would encode differently".into(),
                            );
                        }
                        (Ok(Truth::False), Ok(_)) => {}
                        (Ok(Truth::True), Ok(_)) => {
                            for meta in parsed.attrs.into_iter().rev() {
                                pending.push(syn::Attribute {
                                    pound_token: attr.pound_token,
                                    style: attr.style,
                                    bracket_token: attr.bracket_token,
                                    meta,
                                });
                            }
                        }
                        (Err(e), _) | (_, Err(e)) => {
                            self.diags.push(Diagnostic::from_syn(self.file, &e));
                        }
                        (Ok(Truth::Unknown), _) => self.error(
                            attr.span(),
                            "this `cfg_attr` cannot be decided for clients".into(),
                        ),
                    }
                }
                _ => {
                    let keep = match level {
                        Level::Item => KEEP_ITEM_ATTRS.contains(&name.as_str()),
                        Level::Field => KEEP_FIELD_ATTRS.contains(&name.as_str()),
                        Level::Interior => false,
                    };
                    if keep {
                        out.push(attr);
                    } else {
                        let allowed = match level {
                            Level::Item => KEEP_ITEM_ATTRS,
                            Level::Field => KEEP_FIELD_ATTRS,
                            Level::Interior => &[],
                        };
                        self.error(
                            attr.path().span(),
                            format!(
                                "attribute `#[{name}]` is not supported in client code; clients keep {} and drop documentation, lint levels and hints. Put server-only attributes behind `#[cfg_attr(feature = \"ssr\", ..)]`",
                                if allowed.is_empty() {
                                    "no attributes here".to_owned()
                                } else {
                                    allowed
                                        .iter()
                                        .map(|a| format!("`#[{a}]`"))
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                }
                            ),
                        );
                    }
                }
            }
        }
        *attrs = out;
    }
}

fn item_attrs_mut(item: &mut syn::Item) -> Option<&mut Vec<syn::Attribute>> {
    Some(match item {
        syn::Item::Const(i) => &mut i.attrs,
        syn::Item::Enum(i) => &mut i.attrs,
        syn::Item::ExternCrate(i) => &mut i.attrs,
        syn::Item::Fn(i) => &mut i.attrs,
        syn::Item::ForeignMod(i) => &mut i.attrs,
        syn::Item::Impl(i) => &mut i.attrs,
        syn::Item::Macro(i) => &mut i.attrs,
        syn::Item::Mod(i) => &mut i.attrs,
        syn::Item::Static(i) => &mut i.attrs,
        syn::Item::Struct(i) => &mut i.attrs,
        syn::Item::Trait(i) => &mut i.attrs,
        syn::Item::TraitAlias(i) => &mut i.attrs,
        syn::Item::Type(i) => &mut i.attrs,
        syn::Item::Union(i) => &mut i.attrs,
        syn::Item::Use(i) => &mut i.attrs,
        _ => return None,
    })
}

fn expr_attrs_mut(e: &mut syn::Expr) -> Option<&mut Vec<syn::Attribute>> {
    macro_rules! arms {
        ($($v:ident),* $(,)?) => {
            match e {
                $(syn::Expr::$v(x) => Some(&mut x.attrs),)*
                _ => None,
            }
        };
    }
    arms!(
        Array, Assign, Async, Await, Binary, Block, Break, Call, Cast, Closure, Const, Continue,
        Field, ForLoop, Group, If, Index, Infer, Let, Lit, Loop, Macro, Match, MethodCall, Paren,
        Path, Range, RawAddr, Reference, Repeat, Return, Struct, Try, TryBlock, Tuple, Unary,
        Unsafe, While, Yield,
    )
}

fn pat_attrs_mut(p: &mut syn::Pat) -> Option<&mut Vec<syn::Attribute>> {
    macro_rules! arms {
        ($($v:ident),* $(,)?) => {
            match p {
                $(syn::Pat::$v(x) => Some(&mut x.attrs),)*
                _ => None,
            }
        };
    }
    arms!(
        Const,
        Ident,
        Lit,
        Macro,
        Or,
        Paren,
        Path,
        Range,
        Reference,
        Rest,
        Slice,
        Struct,
        Tuple,
        TupleStruct,
        Type,
        Wild,
    )
}

impl VisitMut for Sanitizer<'_> {
    fn visit_item_mut(&mut self, item: &mut syn::Item) {
        if let Some(attrs) = item_attrs_mut(item) {
            self.attrs(attrs, Level::Item);
        }
        visit_mut::visit_item_mut(self, item);
    }

    fn visit_impl_item_mut(&mut self, item: &mut syn::ImplItem) {
        match item {
            syn::ImplItem::Const(i) => self.attrs(&mut i.attrs, Level::Item),
            syn::ImplItem::Fn(i) => self.attrs(&mut i.attrs, Level::Item),
            syn::ImplItem::Type(i) => self.attrs(&mut i.attrs, Level::Item),
            _ => {}
        }
        visit_mut::visit_impl_item_mut(self, item);
    }

    fn visit_trait_item_mut(&mut self, item: &mut syn::TraitItem) {
        match item {
            syn::TraitItem::Const(i) => self.attrs(&mut i.attrs, Level::Item),
            syn::TraitItem::Fn(i) => self.attrs(&mut i.attrs, Level::Item),
            syn::TraitItem::Type(i) => self.attrs(&mut i.attrs, Level::Item),
            _ => {}
        }
        visit_mut::visit_trait_item_mut(self, item);
    }

    fn visit_field_mut(&mut self, field: &mut syn::Field) {
        self.attrs(&mut field.attrs, Level::Field);
        visit_mut::visit_field_mut(self, field);
    }

    fn visit_variant_mut(&mut self, variant: &mut syn::Variant) {
        self.attrs(&mut variant.attrs, Level::Field);
        visit_mut::visit_variant_mut(self, variant);
    }

    fn visit_expr_mut(&mut self, e: &mut syn::Expr) {
        if let Some(attrs) = expr_attrs_mut(e) {
            self.attrs(attrs, Level::Interior);
        }
        visit_mut::visit_expr_mut(self, e);
    }

    fn visit_pat_mut(&mut self, p: &mut syn::Pat) {
        if let Some(attrs) = pat_attrs_mut(p) {
            self.attrs(attrs, Level::Interior);
        }
        visit_mut::visit_pat_mut(self, p);
    }

    fn visit_local_mut(&mut self, l: &mut syn::Local) {
        self.attrs(&mut l.attrs, Level::Interior);
        visit_mut::visit_local_mut(self, l);
    }

    fn visit_arm_mut(&mut self, a: &mut syn::Arm) {
        self.attrs(&mut a.attrs, Level::Interior);
        visit_mut::visit_arm_mut(self, a);
    }

    fn visit_field_value_mut(&mut self, f: &mut syn::FieldValue) {
        self.attrs(&mut f.attrs, Level::Interior);
        visit_mut::visit_field_value_mut(self, f);
    }

    fn visit_field_pat_mut(&mut self, f: &mut syn::FieldPat) {
        self.attrs(&mut f.attrs, Level::Interior);
        visit_mut::visit_field_pat_mut(self, f);
    }

    fn visit_pat_type_mut(&mut self, p: &mut syn::PatType) {
        self.attrs(&mut p.attrs, Level::Interior);
        visit_mut::visit_pat_type_mut(self, p);
    }

    fn visit_receiver_mut(&mut self, r: &mut syn::Receiver) {
        self.attrs(&mut r.attrs, Level::Interior);
        visit_mut::visit_receiver_mut(self, r);
    }

    fn visit_type_param_mut(&mut self, p: &mut syn::TypeParam) {
        self.attrs(&mut p.attrs, Level::Interior);
        visit_mut::visit_type_param_mut(self, p);
    }

    fn visit_lifetime_param_mut(&mut self, p: &mut syn::LifetimeParam) {
        self.attrs(&mut p.attrs, Level::Interior);
        visit_mut::visit_lifetime_param_mut(self, p);
    }

    fn visit_const_param_mut(&mut self, p: &mut syn::ConstParam) {
        self.attrs(&mut p.attrs, Level::Interior);
        visit_mut::visit_const_param_mut(self, p);
    }

    fn visit_stmt_macro_mut(&mut self, m: &mut syn::StmtMacro) {
        self.attrs(&mut m.attrs, Level::Interior);
        visit_mut::visit_stmt_macro_mut(self, m);
    }

    fn visit_bare_fn_arg_mut(&mut self, a: &mut syn::BareFnArg) {
        self.attrs(&mut a.attrs, Level::Interior);
        visit_mut::visit_bare_fn_arg_mut(self, a);
    }

    fn visit_variadic_mut(&mut self, v: &mut syn::Variadic) {
        self.attrs(&mut v.attrs, Level::Interior);
        visit_mut::visit_variadic_mut(self, v);
    }
}

/// One item in its normalized printed form: the text an item hash covers.
pub(crate) fn normalize(item: &syn::Item) -> String {
    let file = syn::File {
        shebang: None,
        attrs: Vec::new(),
        items: vec![item.clone()],
    };
    let text = prettyplease::unparse(&file);
    text.trim_end_matches('\n').to_owned()
}

/// The client item of a `use` unit under another closure than the whole client's (a route's):
/// only the bindings that closure needs.
pub(crate) fn emit_use(
    model: &Model,
    reach: &Reach,
    unit: &Unit,
    diags: &mut Vec<Diagnostic>,
) -> Option<syn::Item> {
    let Shape::Node(id) = unit.shape else {
        return None;
    };
    if !matches!(model.graph.nodes[id].kind, NodeKind::Use) {
        return None;
    }
    let servers = BTreeMap::new();
    let pages = BTreeSet::new();
    let schemas = BTreeMap::new();
    let e = Emitter {
        model,
        reach,
        schemas: &schemas,
        servers: &servers,
        pages: &pages,
    };
    let fm = &model.files[unit.file];
    let mut out = e.emit(&fm.file.items[unit.index], &unit.shape)?;
    Sanitizer {
        file: &fm.path,
        diags,
    }
    .visit_item_mut(&mut out);
    Some(out)
}
