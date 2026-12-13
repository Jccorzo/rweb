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

use crate::rpc::RpcError;

/// A boxed future that can move between threads, as a multi-threaded server needs.
pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

/// Why a page's loader produced no props.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadError {
    /// A route parameter is missing or does not parse as the loader's argument type.
    BadParam {
        /// The parameter.
        name: String,
        /// Why it did not parse.
        message: String,
    },
    /// The loader returned an error (its `Display` text).
    Loader(String),
    /// The props could not be encoded.
    Encode(String),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadParam { name, message } => {
                write!(f, "route parameter `{name}` is not valid: {message}")
            }
            Self::Loader(message) => write!(f, "the page's loader failed: {message}"),
            Self::Encode(message) => write!(f, "the page's props could not be encoded: {message}"),
        }
    }
}

impl std::error::Error for LoadError {}

/// Runs a page's loader for matched route parameters; resolves to the postcard bytes of the
/// props (the `INITIAL_PROPS_POSTCARD` frame).
pub type LoaderFn = fn(RouteParams) -> BoxFuture<Result<Vec<u8>, LoadError>>;

/// Runs a server function on the postcard bytes of its argument tuple; resolves to the
/// postcard bytes of its result.
pub type RpcHandlerFn = fn(Vec<u8>) -> BoxFuture<Result<Vec<u8>, RpcError>>;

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
    /// Its loader, if it has one.
    pub loader: Option<LoaderFn>,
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
