//! The build step: from an app's source files to an immutable [`AppBundle`].
//!
//! ```text
//! SourceSet --load+parse--> modules --project--> client source + schema hashes
//!           --check manifest!--> --slice--> ClientBuild --bind(AppManifest)--> AppBundle
//! ```
//!
//! Each stage consumes the previous one's value, so a later stage cannot see a half-built
//! earlier one, and a failure at any stage returns a [`BuildError`] (stage and diagnostics)
//! instead of a partial result.
//!
//! The same build runs twice, from the same files: in the app's build script
//! ([`prepare`]), so a problem fails `cargo build` with file, line and column; and at server
//! startup from the sources [`prepare`] embedded in the binary ([`sources!`](crate::sources)),
//! because only the running binary has the page and server function registrations to bind,
//! and the symbol endpoint serves item text anyway. Building at startup (rather than writing
//! generated Rust into `OUT_DIR`) keeps one code path, testable with in-memory sources, and the
//! build is deterministic, so both runs produce the same hashes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rweb::meta::{AppManifest, PageMeta, ServerFnMeta};
use rweb_protocol::caps::CapabilityMask;
use rweb_protocol::hash::{SchemaHash, SymbolHash};
use rweb_protocol::http::RpcName;
use rweb_protocol::payload::EntryPoint;
use rweb_protocol::route::{RoutePattern, Segment};

use crate::diag::{BuildError, Diagnostic, Location, Stage};
use crate::graph::{NodeId, Resolved, segs};
use crate::projector::{self, BuildConfig, PageDecl, Projection, ServerDecl, client_module_name};
use crate::slicer::{self, Slice, SliceModule, Symbols};
use crate::source::{self, SourceSet};

/// A route's slice and its entry point.
#[derive(Clone, Debug)]
pub struct RouteBuild {
    /// The page.
    pub page: PageDecl,
    /// Where clients start: the page function in its file's module.
    pub entry: EntryPoint,
    /// The client source the route needs.
    pub slice: Slice,
    /// The server functions the page may call (those whose stub its slice reaches), by name
    /// with the schema hash written into each stub: what a guest of the page is given in its
    /// input, so its calls carry the hashes the interpreted page's calls carry.
    pub calls: Vec<(RpcName, SchemaHash)>,
}

/// A server function's schema and the client source of its stub.
#[derive(Clone, Debug)]
pub struct RpcBuild {
    /// The function.
    pub decl: ServerDecl,
    /// The client source its stub needs: what a client rebuilds after a `409`.
    pub slice: Slice,
}

/// The client side of an app, built from its sources and checked: projected, schema hashes
/// computed, `manifest!` checked, sliced. Immutable.
#[derive(Clone, Debug)]
pub struct ClientBuild {
    modules: Vec<SliceModule>,
    symbols: Symbols,
    routes: Vec<RouteBuild>,
    rpcs: Vec<RpcBuild>,
}

impl ClientBuild {
    /// Builds from `sources`.
    pub fn new(sources: &SourceSet, config: &BuildConfig) -> Result<Self, BuildError> {
        let files = source::load(sources.root(), |path| {
            sources.get(path).map(|f| f.text.to_string())
        })?;
        let model = projector::model(files, config)?;
        let projection = projector::project(model, config)?;
        check_manifest(&projection)?;
        Self::slice(&projection)
    }

    fn slice(p: &Projection) -> Result<Self, BuildError> {
        let mut symbols = Symbols::new();
        let modules = slicer::client_modules(p, &mut symbols);
        let mut routes = Vec::new();
        let mut errors = Vec::new();
        for page in &p.model.pages {
            match slicer::slice_with_reach(p, &[page.node], &mut symbols) {
                Ok((slice, reach)) => routes.push(RouteBuild {
                    page: page.clone(),
                    entry: EntryPoint {
                        module: client_module_name(&page.file_module),
                        function: page.function.clone(),
                    },
                    slice,
                    calls: p
                        .model
                        .servers
                        .iter()
                        .filter(|s| reach.contains(&s.node))
                        .map(|s| (s.name.clone(), s.schema))
                        .collect(),
                }),
                Err(e) => errors.extend(e.diagnostics),
            }
        }
        let mut rpcs = Vec::new();
        for server in &p.model.servers {
            match slicer::slice(p, &[server.node], &mut symbols) {
                Ok(slice) => rpcs.push(RpcBuild {
                    decl: server.clone(),
                    slice,
                }),
                Err(e) => errors.extend(e.diagnostics),
            }
        }
        if !errors.is_empty() {
            return Err(BuildError::new(Stage::Slice, errors));
        }
        Ok(Self {
            modules,
            symbols,
            routes,
            rpcs,
        })
    }

    /// The client source, module by module: each module's name and text (its items in order,
    /// each followed by `\n`).
    pub fn modules(&self) -> Vec<(String, String)> {
        self.modules
            .iter()
            .map(|m| (m.name.clone(), self.assemble(m)))
            .collect()
    }

    /// A module's text.
    pub fn assemble(&self, module: &SliceModule) -> String {
        let mut out = String::new();
        for hash in &module.items {
            out.push_str(&self.symbols[hash]);
            out.push('\n');
        }
        out
    }

    /// The source of an item clients may see, by hash.
    pub fn symbol(&self, hash: &SymbolHash) -> Option<&Arc<str>> {
        self.symbols.get(hash)
    }

    /// Every item clients may see, by hash.
    pub fn symbols(&self) -> impl Iterator<Item = (&SymbolHash, &Arc<str>)> {
        self.symbols.iter()
    }

    /// Every page's route.
    pub fn routes(&self) -> &[RouteBuild] {
        &self.routes
    }

    /// Every server function.
    pub fn rpcs(&self) -> &[RpcBuild] {
        &self.rpcs
    }
}

/// `manifest!` must exist once and list exactly the pages and server functions of the source.
fn check_manifest(p: &Projection) -> Result<(), BuildError> {
    let model = &p.model;
    let root = &model.files[0].path;
    let call = match model.manifests.as_slice() {
        [] => {
            return Err(BuildError::one(
                Stage::Manifest,
                Diagnostic::new(
                    Location::file_start(root),
                    "no `manifest!` invocation found: the server needs one listing every page and server function",
                ),
            ));
        }
        [call] => call,
        [first, rest @ ..] => {
            return Err(BuildError::new(
                Stage::Manifest,
                rest.iter()
                    .map(|c| {
                        Diagnostic::new(c.at.clone(), "a second `manifest!` invocation")
                            .related(first.at.clone(), "the first one is here")
                    })
                    .collect(),
            ));
        }
    };
    let pages: BTreeMap<NodeId, &PageDecl> = model.pages.iter().map(|d| (d.node, d)).collect();
    let servers: BTreeMap<NodeId, &ServerDecl> =
        model.servers.iter().map(|d| (d.node, d)).collect();
    let mut listed_pages = BTreeSet::new();
    let mut listed_servers = BTreeSet::new();
    let mut diags = Vec::new();
    let lists = [
        (&call.args.pages, "page", true),
        (&call.args.server_fns, "server function", false),
    ];
    for (paths, kind, is_page) in lists {
        for path in paths {
            let at = Location::of(&call.file, syn::spanned::Spanned::span(path));
            let found = match model.graph.resolve(&call.scope, &segs(path)) {
                Resolved::Nodes(ids) => ids.into_iter().find(|id| {
                    if is_page {
                        pages.contains_key(id)
                    } else {
                        servers.contains_key(id)
                    }
                }),
                _ => None,
            };
            let text = quote::quote!(#path).to_string().replace(' ', "");
            match found {
                Some(id) => {
                    let set = if is_page {
                        &mut listed_pages
                    } else {
                        &mut listed_servers
                    };
                    if !set.insert(id) {
                        diags.push(Diagnostic::new(at, format!("`{text}` is listed twice")));
                    }
                }
                None => diags.push(Diagnostic::new(
                    at,
                    format!(
                        "`manifest!` lists `{text}` as a {kind}, but it does not name a `#[{}]` function clients can see",
                        if is_page { "page" } else { "server" }
                    ),
                )),
            }
        }
    }
    for page in &model.pages {
        if !listed_pages.contains(&page.node) {
            diags.push(
                Diagnostic::new(
                    page.at.clone(),
                    format!(
                        "page `{}` is not listed in `manifest!`",
                        crate::graph::child(&page.scope, &page.function)
                    ),
                )
                .related(call.at.clone(), "`manifest!` is here"),
            );
        }
    }
    for server in &model.servers {
        if !listed_servers.contains(&server.node) {
            diags.push(
                Diagnostic::new(
                    server.at.clone(),
                    format!(
                        "server function `{}` is not listed in `manifest!`",
                        server.name
                    ),
                )
                .related(call.at.clone(), "`manifest!` is here"),
            );
        }
    }
    if diags.is_empty() {
        Ok(())
    } else {
        Err(BuildError::new(Stage::Manifest, diags))
    }
}

/// A page the server serves: its registration and its build.
#[derive(Clone, Debug)]
#[cfg_attr(not(feature = "http"), allow(dead_code))]
pub(crate) struct BoundRoute {
    pub(crate) pattern: RoutePattern,
    pub(crate) meta: PageMeta,
    pub(crate) build: RouteBuild,
}

/// A server function the server serves.
#[derive(Clone, Debug)]
#[cfg_attr(not(feature = "http"), allow(dead_code))]
pub(crate) struct BoundRpc {
    pub(crate) meta: ServerFnMeta,
    pub(crate) build: RpcBuild,
}

/// An app, ready to serve: its client build bound to the running binary's registrations.
/// Immutable; the server shares it between requests.
#[derive(Clone, Debug)]
pub struct AppBundle {
    pub(crate) client: ClientBuild,
    /// Most specific route first.
    pub(crate) routes: Vec<BoundRoute>,
    pub(crate) rpcs: BTreeMap<RpcName, BoundRpc>,
}

/// Literal segments before parameters before catch-alls, segment by segment.
fn specificity(pattern: &RoutePattern) -> Vec<u8> {
    pattern
        .segments()
        .iter()
        .map(|s| match s {
            Segment::Literal(_) => 0,
            Segment::Param(_) => 1,
            Segment::CatchAll(_) => 2,
        })
        .collect()
}

fn runtime_location(file: &str, line: u32) -> Location {
    Location {
        file: file.to_owned(),
        line: line as usize,
        column: 1,
    }
}

/// The module path inside the crate of a `module_path!()` (its first segment, the crate, is
/// dropped).
fn crate_path(module_path: &str) -> String {
    module_path
        .split_once("::")
        .map_or(String::new(), |(_, rest)| rest.to_owned())
}

impl AppBundle {
    /// Builds from `sources` and binds the result to `manifest`.
    pub fn new(
        sources: &SourceSet,
        config: &BuildConfig,
        manifest: AppManifest,
    ) -> Result<Self, BuildError> {
        Self::bind(ClientBuild::new(sources, config)?, manifest)
    }

    /// Binds a client build to the registrations of the running binary: every page and server
    /// function must be the same in both (route, capabilities, loader, document, idempotency).
    /// They differ when the embedded sources are not the ones the binary was compiled from.
    pub fn bind(client: ClientBuild, manifest: AppManifest) -> Result<Self, BuildError> {
        let mut diags = Vec::new();
        if let Err(e) = manifest.validate() {
            diags.push(Diagnostic::new(
                Location::file_start("<manifest>"),
                format!("the running app's manifest is invalid: {e}"),
            ));
        }
        let mut builds: BTreeMap<(String, String), &RouteBuild> = client
            .routes
            .iter()
            .map(|r| ((r.page.scope.clone(), r.page.function.clone()), r))
            .collect();
        let mut routes = Vec::new();
        for meta in manifest.pages() {
            let at = runtime_location(meta.file, meta.line);
            let key = (crate_path(meta.module_path), meta.function.to_owned());
            let Some(build) = builds.remove(&key) else {
                diags.push(Diagnostic::new(
                    at,
                    format!(
                        "the running app registers page `{}::{}`, which the sources do not have: were they embedded from this crate?",
                        meta.module_path, meta.function
                    ),
                ));
                continue;
            };
            let decl = &build.page;
            let mut mismatch = |what: &str, runtime: String, source: String| {
                if runtime != source {
                    diags.push(
                        Diagnostic::new(
                            decl.at.clone(),
                            format!(
                                "page `{}` has {what} `{source}` in the sources but `{runtime}` in the running app",
                                decl.function
                            ),
                        )
                        .related(at.clone(), "registered here"),
                    );
                }
            };
            mismatch("route", meta.route.to_owned(), decl.route.to_string());
            mismatch(
                "capabilities",
                format!("{:?}", meta.capabilities),
                format!("{:?}", decl.capabilities),
            );
            mismatch(
                "a loader",
                meta.has_loader.to_string(),
                decl.has_loader.to_string(),
            );
            mismatch(
                "its own document",
                meta.renders_document.to_string(),
                decl.renders_document.to_string(),
            );
            match meta.pattern() {
                Ok(pattern) => routes.push(BoundRoute {
                    pattern,
                    meta: *meta,
                    build: build.clone(),
                }),
                Err(e) => diags.push(Diagnostic::new(at, format!("invalid route: {e}"))),
            }
        }
        for build in builds.values() {
            diags.push(Diagnostic::new(
                build.page.at.clone(),
                format!(
                    "page `{}` is in the sources but the running app does not register it",
                    crate::graph::child(&build.page.scope, &build.page.function)
                ),
            ));
        }
        let mut rpc_builds: BTreeMap<RpcName, &RpcBuild> = client
            .rpcs
            .iter()
            .map(|r| (r.decl.name.clone(), r))
            .collect();
        let mut rpcs = BTreeMap::new();
        for meta in manifest.server_fns() {
            let at = runtime_location(meta.file, meta.line);
            let Ok(name) = meta.rpc_name() else { continue };
            let Some(build) = rpc_builds.remove(&name) else {
                diags.push(Diagnostic::new(
                    at,
                    format!(
                        "the running app registers server function `{name}`, which the sources do not have"
                    ),
                ));
                continue;
            };
            if build.decl.idempotent != meta.idempotent {
                diags.push(
                    Diagnostic::new(
                        build.decl.at.clone(),
                        format!(
                            "server function `{name}` is {}idempotent in the sources but {}idempotent in the running app",
                            if build.decl.idempotent { "" } else { "not " },
                            if meta.idempotent { "" } else { "not " }
                        ),
                    )
                    .related(at.clone(), "registered here"),
                );
            }
            rpcs.insert(
                name,
                BoundRpc {
                    meta: *meta,
                    build: build.clone(),
                },
            );
        }
        for build in rpc_builds.values() {
            diags.push(Diagnostic::new(
                build.decl.at.clone(),
                format!(
                    "server function `{}` is in the sources but the running app does not register it",
                    build.decl.name
                ),
            ));
        }
        if !diags.is_empty() {
            return Err(BuildError::new(Stage::Bind, diags));
        }
        routes.sort_by(|a, b| {
            specificity(&a.pattern)
                .cmp(&specificity(&b.pattern))
                .then_with(|| a.pattern.as_str().cmp(b.pattern.as_str()))
        });
        Ok(Self {
            client,
            routes,
            rpcs,
        })
    }

    /// The client build.
    pub fn client(&self) -> &ClientBuild {
        &self.client
    }

    /// A server function's current schema hash.
    pub fn schema(&self, name: &RpcName) -> Option<SchemaHash> {
        self.rpcs.get(name).map(|r| r.build.decl.schema)
    }

    /// The capabilities of the page at `route` (its pattern text).
    pub fn capabilities(&self, route: &str) -> Option<CapabilityMask> {
        self.routes
            .iter()
            .find(|r| r.pattern.as_str() == route)
            .map(|r| r.meta.capabilities)
    }

    /// Replaces one page's registration (its loader, for instance) while keeping its build.
    /// For tests that need to hold a page's loader back.
    pub fn with_page(mut self, page: PageMeta) -> Self {
        for route in &mut self.routes {
            if route.meta.module_path == page.module_path && route.meta.function == page.function {
                route.meta = page;
            }
        }
        self
    }
}

/// The file `prepare` writes into `OUT_DIR`, which [`sources!`](crate::sources) includes.
pub const SOURCES_FILE: &str = "rweb_sources.rs";

/// For an app's build script: reads the crate's sources from `root` (`src/lib.rs`, relative to
/// `CARGO_MANIFEST_DIR`), runs the whole client build on them so that any problem fails
/// `cargo build`, and writes `OUT_DIR/rweb_sources.rs`, which embeds exactly the files clients
/// can see for [`sources!`](crate::sources). Prints `cargo::rerun-if-changed` for every file
/// read and their directories (so a new file is noticed).
///
/// ```no_run
/// // In build.rs's `main`:
/// if let Err(e) = rweb_server::build::prepare("src/lib.rs") {
///     eprintln!("{e}");
///     std::process::exit(1);
/// }
/// ```
pub fn prepare(root: &str) -> Result<(), BuildError> {
    prepare_with(root, &BuildConfig::default())
}

/// [`prepare`] with options.
pub fn prepare_with(root: &str, config: &BuildConfig) -> Result<(), BuildError> {
    let io_error = |what: String| {
        BuildError::one(
            Stage::Load,
            Diagnostic::new(Location::file_start(root), what),
        )
    };
    let dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").ok_or_else(|| {
        io_error("CARGO_MANIFEST_DIR is not set: run from a build script".into())
    })?);
    let out_dir = PathBuf::from(
        std::env::var_os("OUT_DIR")
            .ok_or_else(|| io_error("OUT_DIR is not set: run from a build script".into()))?,
    );
    let mut read: Vec<(String, String)> = Vec::new();
    let result = source::load(root, |path| {
        let text = std::fs::read_to_string(dir.join(path)).ok()?;
        read.push((path.to_owned(), text.clone()));
        Some(text)
    });
    let mut dirs = BTreeSet::new();
    for (path, _) in &read {
        println!("cargo::rerun-if-changed={}", dir.join(path).display());
        if let Some(parent) = Path::new(path).parent() {
            dirs.insert(dir.join(parent));
        }
    }
    for d in dirs {
        println!("cargo::rerun-if-changed={}", d.display());
    }
    result?;
    let sources = SourceSet::new(
        root,
        read.iter()
            .map(|(p, t)| crate::SourceFile::new(p.clone(), t.clone())),
    );
    ClientBuild::new(&sources, config)?;

    let mut out = String::from(
        "// Written by rweb_server::build::prepare: the files clients can see.\n::rweb_server::SourceSet::new(\n",
    );
    out.push_str(&format!("    {root:?},\n    [\n"));
    for (path, _) in &read {
        let absolute = dir.join(path);
        out.push_str(&format!(
            "        ::rweb_server::SourceFile::embedded({path:?}, include_str!({:?})),\n",
            absolute.to_string_lossy()
        ));
    }
    out.push_str("    ],\n)\n");
    write_whole(&out_dir.join(SOURCES_FILE), &out)
        .map_err(|e| io_error(format!("cannot write {SOURCES_FILE}: {e}")))
}

/// Writes a file whole (a temporary file renamed over it), and only when its content changes.
fn write_whole(path: &Path, text: &str) -> std::io::Result<()> {
    if std::fs::read_to_string(path).is_ok_and(|old| old == text) {
        return Ok(());
    }
    let tmp = path.with_extension("rs.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}
