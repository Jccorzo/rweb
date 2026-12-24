//! An app, ready to serve: its pages and server functions as the running binary registers
//! them, checked once and held as an immutable [`AppBundle`].
//!
//! The server needs no source: an app is its manifest (`rweb::manifest!`, the pages and server
//! functions compiled into the binary) and, for its interactive pages, its guest modules
//! ([`crate::guest`]). [`AppBundle::new`] checks the manifest ([`AppManifest::validate`]) and
//! every route, and orders the routes most specific first; a problem is a [`BuildError`] that
//! names the page or function and where it is declared, and no half-built bundle is returned.
//!
//! # Schema hashes
//!
//! A guest calls a server function with the function's schema hash, which the server gave it
//! in the page's input; a call whose hash is not the current one is answered `409` (`stale`),
//! and the browser loads the page again. [`schema_hash`] is the one definition: a key
//! derivation of the function's name and the hash of the guest module that runs the calling
//! page. A module built from changed types is a different module, so every page loaded before it
//! was deployed calls with old hashes and is loaded again once; a server restarted with the same
//! module keeps its hashes. A server with no module (an app without interactive pages) has
//! hashes of the name alone.
//!
//! With several modules a function has one current hash for each that runs a page, and a call with
//! any of them is answered. A deployment that changes some of an app's modules therefore leaves the
//! pages of the others as they are: they call with hashes that are still current, and no page is
//! loaded again whose own code did not change. A module that runs no page (the server drives all of
//! its pages) was not checked against the app's build, and has no current hash.

use std::collections::BTreeMap;
use std::fmt;

use rweb::meta::{AppManifest, PageMeta, ServerFnMeta};
use rweb_protocol::caps::CapabilityMask;
use rweb_protocol::hash::SchemaHash;
use rweb_protocol::http::RpcName;
use rweb_protocol::route::{RoutePattern, Segment};

/// The key-derivation context of [`schema_hash`].
const SCHEMA_CONTEXT: &str = "rweb schema hash v2";

/// The schema hash of server function `name` in the calls of the pages that the guest module
/// whose BLAKE3 hash is `module` runs (`None`: the server offers none). See the module
/// documentation.
pub fn schema_hash(name: &RpcName, module: Option<&[u8; 32]>) -> SchemaHash {
    let mut hasher = blake3::Hasher::new_derive_key(SCHEMA_CONTEXT);
    hasher.update(&(name.as_str().len() as u64).to_le_bytes());
    hasher.update(name.as_str().as_bytes());
    hasher.update(module.unwrap_or(&[0; 32]));
    let mut first = [0; 8];
    first.copy_from_slice(&hasher.finalize().as_bytes()[..8]);
    SchemaHash::from_u64(u64::from_le_bytes(first))
}

/// A place in the app's source, as the running binary records it (`file!()`, `line!()`).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Location {
    /// The file (`src/orders.rs`).
    pub file: String,
    /// The line, counted from 1.
    pub line: u32,
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.file, self.line)
    }
}

/// One problem with an app's registrations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// Where the page or function is declared, when known.
    pub location: Option<Location>,
    /// What is wrong, in a sentence.
    pub message: String,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.location {
            Some(at) => write!(f, "{at}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

/// Why an app cannot be served: every problem found, never none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildError {
    /// The problems, in the manifest's order.
    pub diagnostics: Vec<Diagnostic>,
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n = self.diagnostics.len();
        write!(
            f,
            "the app cannot be served ({n} problem{}):",
            if n == 1 { "" } else { "s" }
        )?;
        for d in &self.diagnostics {
            write!(f, "\n{d}")?;
        }
        Ok(())
    }
}

impl std::error::Error for BuildError {}

/// A page the server serves.
#[derive(Clone, Debug)]
pub(crate) struct BoundRoute {
    pub(crate) pattern: RoutePattern,
    pub(crate) meta: PageMeta,
}

/// An app, ready to serve: the running binary's registrations, checked. Immutable; the server
/// shares it between requests.
#[derive(Clone, Debug)]
pub struct AppBundle {
    /// Most specific route first.
    pub(crate) routes: Vec<BoundRoute>,
    pub(crate) rpcs: BTreeMap<RpcName, ServerFnMeta>,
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

impl AppBundle {
    /// The app the running binary registers in `manifest`. See the module documentation.
    pub fn new(manifest: AppManifest) -> Result<Self, BuildError> {
        let mut diagnostics = Vec::new();
        if let Err(e) = manifest.validate() {
            diagnostics.push(Diagnostic {
                location: None,
                message: format!("the app's manifest is invalid: {e}"),
            });
        }
        let at = |file: &str, line: u32| {
            Some(Location {
                file: file.to_owned(),
                line,
            })
        };
        let mut routes = Vec::new();
        for meta in manifest.pages() {
            match meta.pattern() {
                Ok(pattern) => routes.push(BoundRoute {
                    pattern,
                    meta: *meta,
                }),
                Err(e) => diagnostics.push(Diagnostic {
                    location: at(meta.file, meta.line),
                    message: format!(
                        "page `{}::{}` has an invalid route: {e}",
                        meta.module_path, meta.function
                    ),
                }),
            }
        }
        let mut rpcs = BTreeMap::new();
        for meta in manifest.server_fns() {
            match meta.rpc_name() {
                Ok(name) => {
                    rpcs.insert(name, *meta);
                }
                Err(e) => diagnostics.push(Diagnostic {
                    location: at(meta.file, meta.line),
                    message: format!(
                        "server function `{}::{}` has an invalid name: {e}",
                        meta.module_path, meta.function
                    ),
                }),
            }
        }
        if !diagnostics.is_empty() {
            return Err(BuildError { diagnostics });
        }
        routes.sort_by(|a, b| {
            specificity(&a.pattern)
                .cmp(&specificity(&b.pattern))
                .then_with(|| a.pattern.as_str().cmp(b.pattern.as_str()))
        });
        Ok(Self { routes, rpcs })
    }

    /// The names of the app's server functions, in order.
    pub fn server_fns(&self) -> impl Iterator<Item = &RpcName> {
        self.rpcs.keys()
    }

    /// The capabilities of the page at `route` (its pattern text).
    pub fn capabilities(&self, route: &str) -> Option<CapabilityMask> {
        self.routes
            .iter()
            .find(|r| r.pattern.as_str() == route)
            .map(|r| r.meta.capabilities)
    }

    /// Replaces one page's registration (its loader, for instance). For tests that need to
    /// hold a page's loader back.
    pub fn with_page(mut self, page: PageMeta) -> Self {
        for route in &mut self.routes {
            if route.meta.module_path == page.module_path && route.meta.function == page.function {
                route.meta = page;
            }
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_schema_hash_follows_the_name_and_the_module() {
        let load = RpcName::parse("orders::load_order").unwrap();
        let cancel = RpcName::parse("orders::cancel_order").unwrap();
        let (a, b) = ([1; 32], [2; 32]);
        assert_eq!(schema_hash(&load, Some(&a)), schema_hash(&load, Some(&a)));
        assert_ne!(schema_hash(&load, Some(&a)), schema_hash(&load, Some(&b)));
        assert_ne!(schema_hash(&load, Some(&a)), schema_hash(&cancel, Some(&a)));
        assert_ne!(schema_hash(&load, None), schema_hash(&load, Some(&a)));
    }
}
