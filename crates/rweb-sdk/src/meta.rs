//! What the server build knows about an app's pages and server functions.
//!
//! `#[page]` and `#[server]` put a hidden constant next to each function in the server build
//! (`__rweb_page_<name>`, `__rweb_server_<name>`). The app collects them explicitly into an
//! [`AppManifest`], with [`manifest!`](crate::manifest) or by hand, and hands that to the
//! server. Nothing registers itself: there is no global registry and no code that runs before
//! `main`, so what the server serves is exactly what the manifest lists, on every platform.

use core::fmt;
use core::future::Future;
use core::pin::Pin;
use std::collections::BTreeSet;

use rweb_protocol::caps::CapabilityMask;
use rweb_protocol::http::{RpcName, RpcNameError};
use rweb_protocol::route::{RouteError, RoutePattern};

pub use rweb_protocol::route::RouteParams;

use crate::doc::Document;
use crate::rpc::DecodeLimits;

/// A boxed future that can move between threads, as a multi-threaded server needs.
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// Why a page load produced no props.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadError {
    /// A route parameter is missing or does not parse as the type the loader or the page
    /// takes. The path names nothing: a `404`.
    BadParam {
        /// The parameter.
        name: String,
        /// Why it did not parse.
        message: String,
    },
    /// The loader returned an error.
    Loader {
        /// The HTTP status it stands for: the status of an [`RpcError::Server`](crate::rpc::RpcError::Server) in the `4xx`
        /// range (a loader's way to say "not found" or "forbidden"), `500` for anything else.
        status: u16,
        /// The error's `Display` text. For a `4xx` it was written for the reader; for a `500`
        /// it is for the server's log only.
        message: String,
    },
    /// The props could not be encoded.
    Encode(String),
}

impl LoadError {
    /// The HTTP status of a response that failed this way.
    pub fn status(&self) -> u16 {
        match self {
            Self::BadParam { .. } => 404,
            Self::Loader { status, .. } => *status,
            Self::Encode(_) => 500,
        }
    }
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadParam { name, message } => {
                write!(f, "route parameter `{name}` is not valid: {message}")
            }
            Self::Loader { message, .. } => write!(f, "the page's loader failed: {message}"),
            Self::Encode(message) => write!(f, "the page's props could not be encoded: {message}"),
        }
    }
}

impl std::error::Error for LoadError {}

/// What a page load must produce besides the props.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Wants {
    /// Only the props bytes (a frame stream that carries the page's code).
    Props,
    /// The props bytes and the page rendered on the server from the same value ([`Rendered`]):
    /// for HTML and Markdown, and for a client that draws document and scene pages from data.
    PropsAndRender,
}

/// The result of one page load: the props a browser receives, and, when asked for, what the
/// page renders on the server, both made from the same loader result, so no reader is told
/// something the others are not.
#[derive(Clone, Debug, PartialEq)]
pub struct Loaded {
    /// The postcard bytes of the props (the `INITIAL_PROPS_POSTCARD` frame). A page without a
    /// loader has the empty props `()`, which encode to no bytes.
    pub props: Vec<u8>,
    /// The page rendered natively from those props, when it was asked for, or why it could
    /// not be (the props are still good: a page whose render fails loads as it would without
    /// one).
    pub rendered: Option<Result<Rendered, RenderError>>,
}

/// What a page renders on the server, from its loader's props.
#[derive(Clone, Debug, PartialEq)]
pub enum Rendered {
    /// A document page's own document (see [`PageMeta::data`]): the page function, called
    /// natively with inert capabilities.
    Document(Document),
    /// A scene page's own scene, called the same way, and its props described for HTML and
    /// Markdown readers, which get no scene.
    Scene {
        /// The scene.
        scene: Box<crate::scene::Scene3dDesc>,
        /// The props, described.
        described: Document,
    },
    /// Any other page: its props described as a document ([`Document::describe`]), for HTML
    /// and Markdown readers.
    Described(Document),
}

impl Rendered {
    /// The document HTML and Markdown readers get: a document page's own, otherwise the
    /// description of the props.
    pub fn document(&self) -> &Document {
        match self {
            Self::Document(d) | Self::Scene { described: d, .. } | Self::Described(d) => d,
        }
    }

    /// The page's output as data, for a client that draws it: a document or scene page's
    /// own value; `None` for any other page.
    pub fn into_data(self) -> Option<crate::data::PageData> {
        match self {
            Self::Document(d) => Some(crate::data::PageData::Document(d)),
            Self::Scene { scene, .. } => Some(crate::data::PageData::Scene(scene)),
            Self::Described(_) => None,
        }
    }
}

/// Why the server's render of a page failed (its loader did not).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderError {
    /// A route parameter the page takes is missing or does not parse as its type.
    BadParam {
        /// The parameter.
        name: String,
        /// Why it did not parse.
        message: String,
    },
    /// The page function panicked: the panic's message.
    Panicked(String),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadParam { name, message } => {
                write!(f, "route parameter `{name}` is not valid: {message}")
            }
            Self::Panicked(message) => write!(f, "the page panicked: {message}"),
        }
    }
}

impl std::error::Error for RenderError {}

/// Runs a page's load for matched route parameters (percent-decoded): the loader, if the page
/// has one, then the props' encoding and, when asked, the page's render.
pub type LoadFn = fn(RouteParams, Wants) -> BoxFuture<Result<Loaded, LoadError>>;

/// Why a server function's handler produced no response bytes. A function's own errors are not
/// here: they are part of its result, encoded in the response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandlerError {
    /// The request body is not a valid argument tuple (or exceeds the decode limits): the
    /// caller's fault, a `400`.
    Decode(String),
    /// The result could not be encoded: the server's fault, a `500`.
    Encode(String),
}

impl fmt::Display for HandlerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Decode(m) => write!(f, "the arguments do not decode: {m}"),
            Self::Encode(m) => write!(f, "the result could not be encoded: {m}"),
        }
    }
}

impl std::error::Error for HandlerError {}

/// Runs a server function on the postcard bytes of its argument tuple, decoded under the given
/// limits; resolves to the postcard bytes of its result.
pub type RpcHandlerFn = fn(Vec<u8>, DecodeLimits) -> BoxFuture<Result<Vec<u8>, HandlerError>>;

/// A page, as `#[page]` describes it.
#[derive(Clone, Copy, Debug)]
pub struct PageMeta {
    /// The route pattern, as written (already validated at compile time).
    pub route: &'static str,
    /// `module_path!()` where the page is declared.
    pub module_path: &'static str,
    /// The page function's name.
    pub function: &'static str,
    /// The capabilities its signature asks for.
    pub capabilities: CapabilityMask,
    /// Whether it has a `loader`.
    pub has_loader: bool,
    /// What kind of data its output is, when the server can render it natively: it returns a
    /// `Document` or a `Scene3dDesc` and takes no window or app context. Such a page's output
    /// goes to HTML and Markdown readers (a document) and, as data, to a client that draws
    /// such pages from data. `None`: readers get its props described.
    pub data: Option<crate::data::DataKind>,
    /// Loads it.
    pub load: LoadFn,
    /// An interactive page's render from its arguments (the adapter `#[page]` writes), which
    /// the server runs once for the page's first frame ([`crate::guest::first_frame`]);
    /// `None` for a page that does not render an element tree.
    pub first_frame: Option<crate::guest::RenderFn>,
    /// Source file of the declaration.
    pub file: &'static str,
    /// Source line of the declaration.
    pub line: u32,
}

impl PageMeta {
    /// The parsed route.
    pub fn pattern(&self) -> Result<RoutePattern, RouteError> {
        RoutePattern::parse(self.route)
    }
}

/// A server function, as `#[server]` describes it.
#[derive(Clone, Copy, Debug)]
pub struct ServerFnMeta {
    /// `module_path!()` where the function is declared.
    pub module_path: &'static str,
    /// The function's name.
    pub function: &'static str,
    /// Whether it was declared `#[server(idempotent)]`.
    pub idempotent: bool,
    /// Decodes the arguments, runs the function, encodes the result.
    pub handler: RpcHandlerFn,
    /// Source file of the declaration.
    pub file: &'static str,
    /// Source line of the declaration.
    pub line: u32,
}

impl ServerFnMeta {
    /// The function's RPC name: its module path inside the crate, then its name. The build
    /// step's schema table is keyed by the same name.
    pub fn rpc_name(&self) -> Result<RpcName, RpcNameError> {
        RpcName::from_module_path(self.module_path, self.function)
    }
}

/// A manifest that cannot be served.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManifestError {
    /// A page's route does not parse.
    BadRoute {
        /// The page function.
        page: String,
        /// Why.
        error: RouteError,
    },
    /// Two pages have the same route pattern.
    DuplicateRoute(String),
    /// A server function's name is not valid.
    BadName {
        /// The function.
        function: String,
        /// Why.
        error: RpcNameError,
    },
    /// Two server functions have the same RPC name.
    DuplicateServerFn(String),
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadRoute { page, error } => write!(f, "page `{page}`: {error}"),
            Self::DuplicateRoute(route) => write!(f, "two pages have the route `{route}`"),
            Self::BadName { function, error } => write!(f, "server function `{function}`: {error}"),
            Self::DuplicateServerFn(name) => {
                write!(f, "two server functions are called `{name}`")
            }
        }
    }
}

impl std::error::Error for ManifestError {}

/// The pages and server functions an app serves. Build it with
/// [`manifest!`](crate::manifest) or with [`AppManifest::page`] and
/// [`AppManifest::server_fn`], then [`AppManifest::validate`] it.
#[derive(Clone, Debug, Default)]
pub struct AppManifest {
    pages: Vec<PageMeta>,
    server_fns: Vec<ServerFnMeta>,
}

impl AppManifest {
    /// An empty manifest.
    pub fn new() -> Self {
        Self::default()
    }

    /// With one more page.
    #[must_use]
    pub fn page(mut self, page: PageMeta) -> Self {
        self.pages.push(page);
        self
    }

    /// With one more server function.
    #[must_use]
    pub fn server_fn(mut self, server_fn: ServerFnMeta) -> Self {
        self.server_fns.push(server_fn);
        self
    }

    /// The pages, in the order they were added.
    pub fn pages(&self) -> &[PageMeta] {
        &self.pages
    }

    /// The server functions, in the order they were added.
    pub fn server_fns(&self) -> &[ServerFnMeta] {
        &self.server_fns
    }

    /// Checks that every route parses, no route repeats, every server function name is valid
    /// and none repeats.
    pub fn validate(&self) -> Result<(), ManifestError> {
        let mut routes = BTreeSet::new();
        for page in &self.pages {
            let pattern = page.pattern().map_err(|error| ManifestError::BadRoute {
                page: format!("{}::{}", page.module_path, page.function),
                error,
            })?;
            if !routes.insert(pattern.as_str().to_owned()) {
                return Err(ManifestError::DuplicateRoute(page.route.to_owned()));
            }
        }
        let mut names = BTreeSet::new();
        for f in &self.server_fns {
            let name = f.rpc_name().map_err(|error| ManifestError::BadName {
                function: format!("{}::{}", f.module_path, f.function),
                error,
            })?;
            if !names.insert(name.clone()) {
                return Err(ManifestError::DuplicateServerFn(name.to_string()));
            }
        }
        Ok(())
    }
}

/// The SDK's types that may appear in a server function's signature, by full path, each with
/// the fingerprint the schema hash uses in place of its definition (see
/// `rweb_protocol::schema::TypeDecls::add_external`). A fingerprint changes whenever the
/// type's encoding does; this crate's tests pin each encoding to its fingerprint.
pub const SDK_WIRE_TYPES: &[(&str, &str)] = &[
    (
        "rweb::rpc::RpcError",
        "rweb-sdk RpcError 3: NoTransport | InvalidName(String) | UnknownSchema(String) | SchemaConflict { current: Option<u64> } | Codec(String) | Transport(String) | Server { status: u16, message: String }",
    ),
    (
        "rweb::doc::Document",
        "rweb-sdk Document 1: { title: Option<String>, blocks: Vec<DocBlock> }",
    ),
    (
        "rweb::doc::DocBlock",
        "rweb-sdk DocBlock 1: Heading { level: u8, spans } | Paragraph(spans) | Code(CodeBlock) | Table(TableBlock) | List(ListBlock) | Quote(Vec<DocBlock>) | Image(ImageBlock) | Rule",
    ),
    (
        "rweb::doc::InlineSpan",
        "rweb-sdk InlineSpan 1: Text(String) | Emphasis(spans) | Strong(spans) | Strikethrough(spans) | Code(String) | Link { href: String, spans } | LineBreak",
    ),
    (
        "rweb::doc::CodeBlock",
        "rweb-sdk CodeBlock 1: { language: Option<String>, code: String }",
    ),
    (
        "rweb::doc::Alignment",
        "rweb-sdk Alignment 1: None | Left | Center | Right",
    ),
    (
        "rweb::doc::TableBlock",
        "rweb-sdk TableBlock 1: { alignments: Vec<Alignment>, header: Vec<Vec<InlineSpan>>, rows: Vec<Vec<Vec<InlineSpan>>> }",
    ),
    (
        "rweb::doc::ListBlock",
        "rweb-sdk ListBlock 1: { start: Option<u32>, items: Vec<Vec<DocBlock>> }",
    ),
    (
        "rweb::doc::ImageBlock",
        "rweb-sdk ImageBlock 1: { src: String, alt: String, caption: Option<String> }",
    ),
];

/// What glob imports of the SDK's modules bring into scope among [`SDK_WIRE_TYPES`]: for each
/// glob prefix (`rweb::prelude` for `use rweb::prelude::*;`), the names and the full paths
/// they stand for.
pub const SDK_GLOB_EXPORTS: &[(&str, &[(&str, &str)])] = &[
    (
        "rweb::prelude",
        &[
            ("RpcError", "rweb::rpc::RpcError"),
            ("Alignment", "rweb::doc::Alignment"),
            ("CodeBlock", "rweb::doc::CodeBlock"),
            ("DocBlock", "rweb::doc::DocBlock"),
            ("Document", "rweb::doc::Document"),
            ("ImageBlock", "rweb::doc::ImageBlock"),
            ("InlineSpan", "rweb::doc::InlineSpan"),
            ("ListBlock", "rweb::doc::ListBlock"),
            ("TableBlock", "rweb::doc::TableBlock"),
        ],
    ),
    ("rweb::rpc", &[("RpcError", "rweb::rpc::RpcError")]),
    (
        "rweb::doc",
        &[
            ("Alignment", "rweb::doc::Alignment"),
            ("CodeBlock", "rweb::doc::CodeBlock"),
            ("DocBlock", "rweb::doc::DocBlock"),
            ("Document", "rweb::doc::Document"),
            ("ImageBlock", "rweb::doc::ImageBlock"),
            ("InlineSpan", "rweb::doc::InlineSpan"),
            ("ListBlock", "rweb::doc::ListBlock"),
            ("TableBlock", "rweb::doc::TableBlock"),
        ],
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::{
        Alignment, CodeBlock, DocBlock, ImageBlock, InlineSpan, ListBlock, TableBlock,
    };
    use crate::rpc::RpcError;

    /// Every glob export is a registered wire type, and the prelude really exports it.
    #[test]
    fn glob_exports_are_wire_types() {
        for (_, names) in SDK_GLOB_EXPORTS {
            for (_, path) in *names {
                assert!(
                    SDK_WIRE_TYPES.iter().any(|(p, _)| p == path),
                    "{path} is exported but has no fingerprint"
                );
            }
        }
        // Compiles only while the prelude exports these names.
        #[allow(unused_imports)]
        use crate::prelude::{
            Alignment as _, CodeBlock as _, DocBlock as _, Document as _, ImageBlock as _,
            InlineSpan as _, ListBlock as _, RpcError as _, TableBlock as _,
        };
    }

    /// The encodings the fingerprints stand for. When one of these changes, change the
    /// fingerprint's version in [`SDK_WIRE_TYPES`] too, so every schema hash that reaches the
    /// type changes and old clients get a `409` instead of misreading bytes.
    #[test]
    fn wire_fingerprints_track_the_encodings() {
        let enc = |v: &dyn erased::Enc| v.bytes();
        assert_eq!(
            enc(&RpcError::Server {
                status: 404,
                message: "x".into()
            }),
            [6, 0x94, 0x03, 1, b'x']
        );
        assert_eq!(
            enc(&RpcError::SchemaConflict {
                current: Some(crate::protocol::hash::SchemaHash::from_u64(1))
            }),
            [3, 1, 1]
        );
        let doc = crate::doc::Document::new()
            .title("t")
            .block(DocBlock::heading(2, "h"))
            .block(DocBlock::Code(CodeBlock::new("c").language("rs")))
            .block(
                TableBlock::new(["a"])
                    .align([Alignment::Right])
                    .row(["b"])
                    .into(),
            )
            .block(ListBlock::numbered(["i"]).into())
            .block(ImageBlock::new("s", "a").caption("c").into())
            .block(DocBlock::paragraph([
                InlineSpan::link("u", "l"),
                InlineSpan::LineBreak,
                InlineSpan::Strikethrough(vec![]),
            ]))
            .block(DocBlock::Rule);
        assert_eq!(
            enc(&doc),
            [
                1, 1, b't', 7, // title, 7 blocks
                0, 2, 1, 0, 1, b'h', // Heading { level 2, [Text("h")] }
                2, 1, 2, b'r', b's', 1, b'c', // Code
                3, 1, 3, 1, 1, 0, 1, b'a', 1, 1, 1, 0, 1, b'b', // Table
                4, 1, 1, 1, 1, 1, 1, 0, 1, b'i', // List
                6, 1, b's', 1, b'a', 1, 1, b'c', // Image
                1, 3, 5, 1, b'u', 1, 0, 1, b'l', 6, 3, 0, // Paragraph
                7, // Rule
            ]
        );
    }

    mod erased {
        pub trait Enc {
            fn bytes(&self) -> Vec<u8>;
        }
        impl<T: serde::Serialize> Enc for T {
            fn bytes(&self) -> Vec<u8> {
                postcard::to_allocvec(self).unwrap()
            }
        }
    }
}
