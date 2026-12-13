//! The projector and the slicer on small apps written inline: one fixture per rule, and the
//! exact client text (or the exact diagnostic) it produces.

use rweb_server::{BuildConfig, BuildError, ClientBuild, SourceFile, SourceSet, Stage};

fn sources(files: &[(&str, &str)]) -> SourceSet {
    SourceSet::new(
        "src/lib.rs",
        files.iter().map(|(p, t)| SourceFile::new(*p, *t)),
    )
}

fn build(files: &[(&str, &str)]) -> Result<ClientBuild, BuildError> {
    ClientBuild::new(&sources(files), &BuildConfig::default())
}

/// The client text of module `name`.
fn module(build: &ClientBuild, name: &str) -> String {
    build
        .modules()
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, text)| text)
        .unwrap_or_else(|| panic!("no client module {name}: {:?}", build.modules()))
}

fn error(files: &[(&str, &str)]) -> BuildError {
    match build(files) {
        Ok(b) => panic!("expected an error, built {:#?}", b.modules()),
        Err(e) => e,
    }
}

const LIB: &str = "mod app;\n#[cfg(feature = \"ssr\")]\npub fn manifest() -> rweb::meta::AppManifest {\n    rweb::manifest! { pages: [app::view], server_fns: [app::save] }\n}\n";

/// An app with one page `view` and one server function `save`, around `extra`.
fn app(extra: &str) -> Vec<(&'static str, String)> {
    vec![
        ("src/lib.rs", LIB.to_owned()),
        (
            "src/app.rs",
            format!(
                "use rweb::prelude::*;\n\
                 #[server]\n\
                 pub async fn save(mut note: String) -> Result<u64, RpcError> {{ note.push('!'); Ok(1) }}\n\
                 {extra}"
            ),
        ),
    ]
}

fn build_app(extra: &str) -> Result<ClientBuild, BuildError> {
    let files = app(extra);
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    build(&refs)
}

fn app_module(extra: &str) -> String {
    module(&build_app(extra).unwrap(), "app")
}

fn app_error(extra: &str) -> String {
    match build_app(extra) {
        Ok(b) => panic!("expected an error, built {:#?}", b.modules()),
        Err(e) => e.to_string(),
    }
}

#[test]
fn server_functions_become_one_call_stubs() {
    let b = build_app("#[page(\"/\")]\npub fn view() -> Document { Document::new() }\n").unwrap();
    let schema = b.rpcs()[0].decl.schema;
    assert_eq!(
        module(&b, "app"),
        format!(
            "use rweb::prelude::*;\n\
             pub async fn save(note: String) -> Result<u64, RpcError> {{\n    \
             ::rweb::rpc::call(\"app::save\", \"{schema}\", false, (note,)).await\n}}\n\
             pub fn view() -> Document {{\n    Document::new()\n}}\n"
        )
    );
    assert!(!b.rpcs()[0].decl.idempotent);
}

#[test]
fn only_what_pages_and_stubs_reach_is_kept() {
    let text = app_module(
        "pub struct Shown { pub n: u64 }\n\
         pub struct Hidden;\n\
         fn shown_helper() -> Shown { Shown { n: LIMIT } }\n\
         const LIMIT: u64 = 3;\n\
         const SECRET: &str = \"k\";\n\
         fn server_helper() -> &'static str { SECRET }\n\
         impl Shown { pub fn double(&self) -> u64 { self.n * 2 } }\n\
         impl Hidden { pub fn double(&self) -> u64 { 0 } }\n\
         #[page(\"/\")]\npub fn view() -> Document { let s = shown_helper(); Document::new().block(DocBlock::text(format!(\"{}\", s.double()))) }\n",
    );
    for kept in [
        "pub struct Shown",
        "fn shown_helper",
        "const LIMIT",
        "impl Shown",
    ] {
        assert!(text.contains(kept), "{kept} missing in\n{text}");
    }
    for dropped in ["Hidden", "SECRET", "server_helper"] {
        assert!(!text.contains(dropped), "{dropped} leaked into\n{text}");
    }
}

#[test]
fn signature_types_of_stubs_are_kept_and_impls_follow_their_types() {
    let b = build(&[
        (
            "src/lib.rs",
            "mod models;\nmod app;\n#[cfg(feature = \"ssr\")]\nfn m() { rweb::manifest! { pages: [app::view], server_fns: [app::load] } }\n",
        ),
        (
            "src/models.rs",
            "use serde::{Deserialize, Serialize};\n\
             #[derive(Serialize, Deserialize)]\npub struct Order { pub id: u64 }\n\
             impl Order { pub fn label(&self) -> String { format!(\"#{}\", self.id) } }\n\
             pub struct Unused;\n",
        ),
        (
            "src/app.rs",
            "use crate::models::Order;\nuse rweb::prelude::*;\n\
             #[server(idempotent)]\npub async fn load(id: u64) -> Result<Order, RpcError> { Ok(Order { id }) }\n\
             #[page(\"/\")]\npub fn view() -> Document { Document::new() }\n",
        ),
    ])
    .unwrap();
    let models = module(&b, "models");
    assert!(models.contains("pub struct Order"));
    assert!(models.contains("impl Order"));
    assert!(!models.contains("Unused"));
    assert!(
        models
            .starts_with("use serde::{Deserialize, Serialize};\n#[derive(Serialize, Deserialize)]")
    );
    assert!(b.rpcs()[0].decl.idempotent);
    assert!(module(&b, "app").contains(", true, (id,)).await"));
}

#[test]
fn server_only_uses_are_pruned_and_naming_them_fails() {
    let text = app_module(
        "use sqlx::PgPool;\nuse std::collections::BTreeMap;\n\
         #[page(\"/\")]\npub fn view() -> Document { Document::new() }\n",
    );
    assert!(!text.contains("sqlx"), "{text}");
    assert!(text.contains("use std::collections::BTreeMap;"), "{text}");

    let err = app_error(
        "use sqlx::PgPool;\n#[page(\"/\")]\npub fn view() -> Document { let _p: Option<PgPool> = None; Document::new() }\n",
    );
    assert!(
        err.contains("src/app.rs:6:44: `app::view` is client code but names `sqlx::PgPool`, from `sqlx`, a server-only crate"),
        "{err}"
    );
    let err = app_error(
        "#[page(\"/\")]\npub fn view() -> Document { let _ = std::env::var(\"K\"); Document::new() }\n",
    );
    assert!(
        err.contains("`std::env::var`, from `std::env`, which only the server can use"),
        "{err}"
    );
}

#[test]
fn naming_a_static_a_loader_or_a_cfg_d_out_item_fails_naming_both() {
    let err = app_error(
        "static KEY: &str = \"k\";\n#[page(\"/\")]\npub fn view() -> Document { Document::new().title(KEY) }\n",
    );
    assert!(
        err.contains("src/app.rs:6:51: `app::view` is client code but names `app::KEY`, a static"),
        "{err}"
    );
    assert!(
        err.contains("src/app.rs:4:8: `app::KEY` is declared here"),
        "{err}"
    );
    assert!(
        err.contains("src/app.rs:6:8: `app::view` is declared here"),
        "{err}"
    );

    let err = app_error(
        "#[cfg(feature = \"ssr\")]\nfn secret() -> String { String::new() }\n\
         #[page(\"/\")]\npub fn view() -> Document { Document::new().title(secret()) }\n",
    );
    assert!(
        err.contains("names `app::secret`, which is `#[cfg]`'d out for clients"),
        "{err}"
    );
    assert!(
        err.contains("src/app.rs:5:4: `app::secret` is declared here"),
        "{err}"
    );

    let err = app_error(
        "pub struct P;\nasync fn fetch() -> Result<P, RpcError> { Ok(P) }\n\
         #[page(\"/\", loader = fetch)]\npub fn view(p: &P) -> Document { let _ = fetch; Document::new() }\n",
    );
    assert!(
        err.contains("names `app::fetch`, the loader of page `app::view`"),
        "{err}"
    );
}

#[test]
fn loaders_and_cfg_d_out_modules_stay_on_the_server() {
    let b = build(&[
        (
            "src/lib.rs",
            "mod app;\n#[cfg(feature = \"ssr\")]\nmod db;\n#[cfg(feature = \"ssr\")]\nfn m() { rweb::manifest! { pages: [app::view] } }\n",
        ),
        (
            "src/app.rs",
            "use rweb::prelude::*;\n#[derive(serde::Serialize, serde::Deserialize)]\npub struct P { pub n: u64 }\n\
             #[cfg(feature = \"ssr\")]\nuse crate::db;\n\
             async fn fetch() -> Result<P, RpcError> { Ok(P { n: db::count() }) }\n\
             #[page(\"/\", loader = fetch)]\npub fn view(p: &P) -> Document { Document::new().title(format!(\"{}\", p.n)) }\n",
        ),
    ])
    .unwrap();
    let text = module(&b, "app");
    assert!(!text.contains("fetch"), "{text}");
    assert!(!text.contains("db"), "{text}");
    assert!(b.symbols().all(|(_, s)| !s.contains("db::count")));
}

#[test]
fn documentation_and_hints_are_removed_unknown_attributes_refused() {
    let text = app_module(
        "/// Shown to clients? No.\n#[derive(Clone)]\n#[allow(dead_code)]\n#[cfg_attr(test, derive(Debug))]\n\
         #[cfg_attr(not(feature = \"ssr\"), derive(Default))]\n\
         pub struct S {\n    /// field docs\n    #[serde(default)]\n    pub n: u64,\n}\n\
         #[page(\"/\")]\n#[inline]\npub fn view() -> Document {\n    // a comment\n    let _s = S::default();\n    Document::new()\n}\n",
    );
    assert!(!text.contains("Shown to clients"), "{text}");
    assert!(!text.contains("field docs"));
    assert!(!text.contains("a comment"));
    assert!(!text.contains("allow"));
    assert!(!text.contains("inline"));
    assert!(!text.contains("Debug"));
    assert!(text.contains("#[derive(Clone)]\n#[derive(Default)]\npub struct S {\n    #[serde(default)]\n    pub n: u64,\n}"), "{text}");

    let err = app_error(
        "#[page(\"/\")]\n#[tracing::instrument]\npub fn view() -> Document { Document::new() }\n",
    );
    assert!(
        err.contains(
            "src/app.rs:5:3: attribute `#[tracing::instrument]` is not supported in client code"
        ),
        "{err}"
    );
    let err = app_error(
        "#[derive(serde::Serialize)]\n#[cfg_attr(feature = \"ssr\", serde(rename = \"x\"))]\npub struct S;\n\
         #[page(\"/\")]\npub fn view() -> Document { let _ = S; Document::new() }\n",
    );
    assert!(
        err.contains("changes `serde`, `repr` or a serde derive between the server and the client"),
        "{err}"
    );
    let err = app_error(
        "pub struct S {\n    #[cfg(feature = \"ssr\")]\n    pub hidden: u64,\n}\n\
         #[page(\"/\")]\npub fn view() -> Document { let _ = S {}; Document::new() }\n",
    );
    assert!(err.contains("src/app.rs:5:5: `#[cfg]` on a field"), "{err}");
}

#[test]
fn what_the_projector_refuses() {
    let err = app_error(
        "#[page(\"/\")]\npub fn view() -> Document { let x = include_str!(\"k\"); Document::new().title(x) }\n",
    );
    assert!(err.contains("`include_str!` cannot be used in client code (in `app::view`): it embeds a file from the server's disk"), "{err}");
    let err = app_error(
        "#[page(\"/\")]\npub fn view() -> Document { let x = env!(\"K\"); Document::new().title(x) }\n",
    );
    assert!(
        err.contains("`env!` cannot be used in client code"),
        "{err}"
    );
    let err =
        app_error("#[page(\"/\")]\npub fn view() -> Document { mystery!(); Document::new() }\n");
    assert!(
        err.contains("src/app.rs:5:29: unknown macro `mystery!` in client code"),
        "{err}"
    );
    let err = app_error(
        "lazy_static::lazy_static! { static ref K: u8 = 1; }\n#[page(\"/\")]\npub fn view() -> Document { Document::new() }\n",
    );
    assert!(
        err.contains(
            "src/app.rs:4:1: the item macro `lazy_static::lazy_static!` cannot be projected"
        ),
        "{err}"
    );
    let err = app_error(
        "macro_rules! m { () => {} }\n#[page(\"/\")]\npub fn view() -> Document { Document::new() }\n",
    );
    assert!(err.contains("`macro_rules!` cannot be projected"), "{err}");
    let err = app_error(
        "union U { a: u8 }\n#[page(\"/\")]\npub fn view() -> Document { Document::new() }\n",
    );
    assert!(
        err.contains("src/app.rs:4:7: a union cannot be projected"),
        "{err}"
    );
    let err = app_error(
        "#[cfg(unix)]\nfn f() {}\n#[page(\"/\")]\npub fn view() -> Document { Document::new() }\n",
    );
    assert!(
        err.contains("src/app.rs:4:1: this `cfg` cannot be decided for clients"),
        "{err}"
    );
    let err = app_error(
        "#[server]\npub async fn bad(name: &str) -> Result<u8, RpcError> { Ok(1) }\n#[page(\"/\")]\npub fn view() -> Document { Document::new() }\n",
    );
    assert!(err.contains("src/app.rs:5:24:"), "{err}");
    assert!(err.contains("owned type"), "{err}");
    // A macro in server-only code is the server's business.
    assert!(build_app("fn helper() { mystery!(); }\n#[page(\"/\")]\npub fn view() -> Document { Document::new() }\n").is_ok());

    let err = error(&[("src/lib.rs", "mod gone;\n")]);
    assert_eq!(err.stage, Stage::Load);
    assert!(
        err.to_string()
            .contains("src/lib.rs:1:5: module `gone` not found")
    );
}

#[test]
fn the_manifest_must_list_exactly_the_pages_and_server_functions() {
    let files = [
        (
            "src/lib.rs",
            "mod app;\n#[cfg(feature = \"ssr\")]\nfn m() { rweb::manifest! { pages: [app::view, app::other], server_fns: [app::view] } }\n",
        ),
        (
            "src/app.rs",
            "use rweb::prelude::*;\n#[server]\npub async fn save() -> Result<u8, RpcError> { Ok(1) }\n#[page(\"/\")]\npub fn view() -> Document { Document::new() }\n",
        ),
    ];
    let err = error(&files);
    assert_eq!(err.stage, Stage::Manifest);
    let text = err.to_string();
    assert!(text.contains("src/lib.rs:3:47: `manifest!` lists `app::other` as a page, but it does not name a `#[page]` function clients can see"), "{text}");
    assert!(
        text.contains("src/lib.rs:3:73: `manifest!` lists `app::view` as a server function"),
        "{text}"
    );
    assert!(
        text.contains("src/app.rs:3:14: server function `app::save` is not listed in `manifest!`"),
        "{text}"
    );

    let err = error(&[("src/lib.rs", "")]);
    assert!(err.to_string().contains("no `manifest!` invocation found"));
}

#[test]
fn slices_hold_what_each_route_needs_and_uses_only_what_they_bind() {
    let b = build(&[
        (
            "src/lib.rs",
            "mod models;\nmod pages;\n#[cfg(feature = \"ssr\")]\nfn m() { rweb::manifest! { pages: [pages::list, pages::detail] } }\n",
        ),
        (
            "src/models.rs",
            "pub struct Summary { pub id: u64 }\npub struct Full { pub id: u64, pub note: String }\npub const SHARED: u64 = 1;\n",
        ),
        (
            "src/pages.rs",
            "use crate::models::{Full, Summary, SHARED};\nuse rweb::prelude::*;\n\
             #[page(\"/\")]\npub fn list() -> Document { let _s = Summary { id: SHARED }; Document::new() }\n\
             #[page(\"/{id}\")]\npub fn detail(id: u64) -> Document { let _f = Full { id, note: String::new() }; Document::new() }\n",
        ),
    ])
    .unwrap();
    let text = |route: &str, module: &str| {
        let r = b
            .routes()
            .iter()
            .find(|r| r.page.route.as_str() == route)
            .unwrap();
        let m = r.slice.modules.iter().find(|m| m.name == module).unwrap();
        b.assemble(m)
    };
    assert_eq!(
        text("/", "models"),
        "pub struct Summary {\n    pub id: u64,\n}\npub const SHARED: u64 = 1;\n"
    );
    assert_eq!(
        text("/", "pages"),
        "use crate::models::{Summary, SHARED};\nuse rweb::prelude::*;\npub fn list() -> Document {\n    let _s = Summary { id: SHARED };\n    Document::new()\n}\n"
    );
    assert!(text("/{id}", "models").starts_with("pub struct Full"));
    assert!(text("/{id}", "pages").starts_with("use crate::models::Full;\n"));
    let r = &b.routes()[0];
    assert_eq!(r.entry.module, "pages");
    assert_eq!(r.entry.function, "list");
    assert_eq!(
        r.slice
            .modules
            .iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>(),
        ["models", "pages"],
        "modules by name"
    );
    // The whole client source has the union, and the same build twice is the same build.
    assert!(module(&b, "pages").starts_with("use crate::models::{Full, Summary, SHARED};"));
    let again = build(&[
        (
            "src/lib.rs",
            "mod models;\nmod pages;\n#[cfg(feature = \"ssr\")]\nfn m() { rweb::manifest! { pages: [pages::list, pages::detail] } }\n",
        ),
        (
            "src/models.rs",
            "pub struct Summary { pub id: u64 }\npub struct Full { pub id: u64, pub note: String }\npub const SHARED: u64 = 1;\n",
        ),
        (
            "src/pages.rs",
            "use crate::models::{Full, Summary, SHARED};\nuse rweb::prelude::*;\n\
             #[page(\"/\")]\npub fn list() -> Document { let _s = Summary { id: SHARED }; Document::new() }\n\
             #[page(\"/{id}\")]\npub fn detail(id: u64) -> Document { let _f = Full { id, note: String::new() }; Document::new() }\n",
        ),
    ])
    .unwrap();
    assert_eq!(b.modules(), again.modules());
    assert_eq!(
        b.routes()
            .iter()
            .map(|r| r.slice.clone())
            .collect::<Vec<_>>(),
        again
            .routes()
            .iter()
            .map(|r| r.slice.clone())
            .collect::<Vec<_>>()
    );
}

#[test]
fn constants_in_patterns_and_items_named_only_through_types_are_reached() {
    let text = app_module(
        "pub const ONE: u8 = 1;\npub struct Wrapper(pub Inner);\npub struct Inner;\n\
         pub trait Describe { fn describe(&self) -> String; }\n\
         impl Describe for Inner { fn describe(&self) -> String { String::new() } }\n\
         #[page(\"/\")]\npub fn view() -> Document { match 1u8 { ONE => {}, _ => {} } let _w: Option<Wrapper> = None; Document::new() }\n",
    );
    for kept in [
        "const ONE",
        "struct Wrapper",
        "struct Inner",
        "trait Describe",
        "impl Describe for Inner",
    ] {
        assert!(text.contains(kept), "{kept} missing in\n{text}");
    }
}

/// Markers salted into every place server-only text can hide. None may reach any item a client
/// can fetch: the whole client source, every route slice, every stub slice.
#[test]
fn canary_markers_never_reach_clients() {
    let files = [
        (
            "src/lib.rs",
            "//! CANARY_CRATE_DOC\nmod models;\nmod app;\n#[cfg(feature = \"ssr\")]\nmod vault;\n\
             #[cfg(feature = \"ssr\")]\npub fn manifest() -> rweb::meta::AppManifest {\n    \
             let _ = \"CANARY_MANIFEST_FN\";\n    \
             rweb::manifest! { pages: [app::list, app::detail], server_fns: [app::load, app::cancel] }\n}\n",
        ),
        (
            "src/models.rs",
            "use serde::{Deserialize, Serialize};\n\
             /// CANARY_TYPE_DOC\n#[derive(Clone, Serialize, Deserialize)]\npub struct Order {\n    /// CANARY_FIELD_DOC\n    pub id: u64,\n}\n\
             // CANARY_LINE_COMMENT\n\
             /* CANARY_BLOCK_COMMENT */\n\
             impl Order {\n    #[cfg(feature = \"ssr\")]\n    pub fn from_row() -> Self { let _ = \"CANARY_SSR_METHOD\"; Order { id: 0 } }\n    pub fn label(&self) -> String { format!(\"#{}\", self.id) }\n}\n\
             pub struct Ledger { pub secret: &'static str }\n\
             impl Ledger { pub fn open() -> Self { Ledger { secret: \"CANARY_UNREACHED_IMPL\" } } }\n",
        ),
        (
            "src/app.rs",
            "use crate::models::{Ledger, Order};\nuse rweb::prelude::*;\n\
             const SIGNING_KEY: &str = \"CANARY_CONST\";\n\
             static TOKEN: &str = \"CANARY_STATIC\";\n\
             fn sign(text: &str) -> String { format!(\"{text}{SIGNING_KEY}{TOKEN}CANARY_HELPER_LITERAL\") }\n\
             /// CANARY_SERVER_DOC\n\
             #[server(idempotent)]\n\
             #[cfg_attr(feature = \"ssr\", doc = \"CANARY_ATTR_ARG\")]\n\
             pub async fn load(id: u64) -> Result<Order, RpcError> {\n    \
             let _ = sign(\"CANARY_SERVER_BODY\");\n    let _ = Ledger::open();\n    Ok(Order { id })\n}\n\
             #[server]\npub async fn cancel(id: u64) -> Result<(), RpcError> {\n    \
             // CANARY_BODY_COMMENT\n    let _ = (id, \"CANARY_CANCEL\");\n    Ok(())\n}\n\
             #[cfg(feature = \"ssr\")]\nmod hidden {\n    pub const X: &str = \"CANARY_NESTED_MODULE\";\n}\n\
             mod unreached {\n    pub fn f() -> &'static str { \"CANARY_UNREACHED_MODULE\" }\n}\n\
             #[cfg(feature = \"ssr\")]\nfn cfg_d() -> &'static str { \"CANARY_CFG_ITEM\" }\n\
             async fn list_loader() -> Result<Vec<Order>, RpcError> { let _ = \"CANARY_LOADER\"; Ok(Vec::new()) }\n\
             /// CANARY_PAGE_DOC\n\
             #[page(\"/orders\", loader = list_loader)]\n\
             pub fn list(orders: &Vec<Order>) -> Document {\n    /// CANARY_INNER_DOC\n    let n = orders.len();\n    Document::new().title(format!(\"{n} orders\"))\n}\n\
             #[page(\"/orders/{id}\", loader = load)]\n\
             pub fn detail(order: &Order) -> Document {\n    Document::new().title(order.label())\n}\n",
        ),
    ];
    let b = build(&files).unwrap();
    let mut seen = 0;
    for (hash, text) in b.symbols() {
        seen += 1;
        assert!(
            !text.contains("CANARY"),
            "item {hash} leaks a marker:\n{text}"
        );
    }
    assert!(seen > 5, "the client source is not empty");
    for (name, text) in b.modules() {
        assert!(!text.contains("CANARY"), "module {name} leaks:\n{text}");
    }
    // Every marker really is in the source, so the test would see one that leaked.
    let all: String = files.iter().map(|(_, t)| *t).collect();
    assert_eq!(all.matches("CANARY_").count(), 22);
    // And the client source still has what pages need.
    let app = module(&b, "app");
    assert!(
        app.contains("pub fn list(orders: &Vec<Order>) -> Document"),
        "{app}"
    );
    assert!(module(&b, "models").contains("pub fn label(&self) -> String"));
}
