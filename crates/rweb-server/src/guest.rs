//! An app's guest modules (`docs/GUEST.md`): its interactive pages compiled to WebAssembly, the
//! only way a browser runs them. Most apps have one module with all of those pages; a large one
//! splits them over several, each page in exactly one.
//!
//! The app gives the server its modules once, at startup ([`GuestModule::from_path`] or
//! [`GuestModule::from_bytes`] for each, then [`crate::http::ServerConfig::with_guest`]).
//! Loading one reads the bytes, hashes them (BLAKE3) and reads the module's self-description
//! (its `rweb.guest` custom section: contract level, vocabulary level, routes, build identity)
//! without compiling or running anything: the server never links a WebAssembly engine. A module
//! the server cannot offer is refused there, with a [`GuestModuleError`] that says why:
//!
//! - it cannot be read, is empty or is larger than [`MAX_GUEST_MODULE_BYTES`];
//! - it is not a WebAssembly module, or has no self-description, or a malformed one;
//! - it speaks another contract level than this server's
//!   ([`rweb_view::guest::CONTRACT`]), or does not say which vocabulary level it needs;
//! - it names no route, names one twice, names a route the app does not have, or names a
//!   document page (only interactive pages run as guests).
//!
//! An app with an interactive page needs a module that serves it: without one
//! [`crate::http::Server::new`] refuses to start ([`crate::http::StartError`]), and so it does
//! with a page that two of its modules serve, and with a module that does not carry the build
//! identity of the pages it serves (the self-description's `build`,
//! `rweb::meta::BuildIdentity`). An app with no interactive page needs none; no page is
//! announced then, and the module endpoint answers `404`.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use rweb_view::guest::section::{self, Description};

use crate::build::AppBundle;

/// The largest module a server loads (the browser's own limit is the same by default).
pub const MAX_GUEST_MODULE_BYTES: usize = 16 * 1024 * 1024;

/// A loaded, checked guest module. See the module documentation.
#[derive(Clone, PartialEq, Eq)]
pub struct GuestModule {
    bytes: Arc<[u8]>,
    hash: [u8; 32],
    hex: String,
    etag: String,
    description: Description,
}

impl fmt::Debug for GuestModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuestModule")
            .field("hash", &self.hex)
            .field("size", &self.bytes.len())
            .field("routes", &self.description.routes)
            .finish()
    }
}

/// Why a guest module was refused at startup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuestModuleError {
    /// The file could not be read.
    Read {
        /// The path.
        path: String,
        /// The error.
        error: String,
    },
    /// The module is empty.
    Empty,
    /// The module is larger than [`MAX_GUEST_MODULE_BYTES`].
    TooLarge {
        /// Its size.
        size: usize,
    },
    /// The bytes are not a WebAssembly module, or its sections cannot be read.
    NotWasm(String),
    /// The module has no `rweb.guest` section.
    NoDescription,
    /// The section is malformed.
    BadDescription(String),
    /// The module speaks another contract level.
    Contract {
        /// The module's.
        module: u32,
        /// This server's.
        server: u32,
    },
    /// The section does not say which vocabulary level the module needs.
    NoLevel,
    /// The section names no route.
    NoRoutes,
    /// The section names a route twice.
    DuplicateRoute(String),
    /// The section names a route the app does not have.
    UnknownRoute(String),
    /// The section names a document or scene page (whose output is data, not code to run).
    DocumentPage(String),
}

impl fmt::Display for GuestModuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read { path, error } => {
                write!(f, "the guest module `{path}` cannot be read: {error}")
            }
            Self::Empty => f.write_str("the guest module is empty"),
            Self::TooLarge { size } => write!(
                f,
                "the guest module is {size} bytes, over the {MAX_GUEST_MODULE_BYTES}-byte limit"
            ),
            Self::NotWasm(m) => write!(f, "the guest module is not a WebAssembly module: {m}"),
            Self::NoDescription => write!(
                f,
                "the guest module has no `{}` section (declare its pages with `rweb::guest_pages!`)",
                section::NAME
            ),
            Self::BadDescription(m) => {
                write!(
                    f,
                    "the guest module's `{}` section is malformed: {m}",
                    section::NAME
                )
            }
            Self::Contract { module, server } => write!(
                f,
                "the guest module speaks contract level {module}; this server speaks {server}"
            ),
            Self::NoLevel => {
                f.write_str("the guest module does not say which view vocabulary level it needs")
            }
            Self::NoRoutes => f.write_str("the guest module names no route"),
            Self::DuplicateRoute(r) => write!(f, "the guest module names route `{r}` twice"),
            Self::UnknownRoute(r) => {
                write!(
                    f,
                    "the guest module names route `{r}`, which the app does not have"
                )
            }
            Self::DocumentPage(r) => write!(
                f,
                "the guest module names route `{r}`, a document or scene page (only interactive pages run as guests)"
            ),
        }
    }
}

impl std::error::Error for GuestModuleError {}

impl GuestModule {
    /// Loads the module at `path` for `bundle`'s app. See the module documentation.
    pub fn from_path(path: impl AsRef<Path>, bundle: &AppBundle) -> Result<Self, GuestModuleError> {
        let path = path.as_ref();
        let read = |error: String| GuestModuleError::Read {
            path: path.display().to_string(),
            error,
        };
        let meta = std::fs::metadata(path).map_err(|e| read(e.to_string()))?;
        if !meta.is_file() {
            return Err(read("not a file".into()));
        }
        if meta.len() > MAX_GUEST_MODULE_BYTES as u64 {
            return Err(GuestModuleError::TooLarge {
                size: usize::try_from(meta.len()).unwrap_or(usize::MAX),
            });
        }
        let bytes = std::fs::read(path).map_err(|e| read(e.to_string()))?;
        Self::from_bytes(bytes, bundle)
    }

    /// Loads the module `bytes` for `bundle`'s app. See the module documentation.
    pub fn from_bytes(bytes: Vec<u8>, bundle: &AppBundle) -> Result<Self, GuestModuleError> {
        if bytes.is_empty() {
            return Err(GuestModuleError::Empty);
        }
        if bytes.len() > MAX_GUEST_MODULE_BYTES {
            return Err(GuestModuleError::TooLarge { size: bytes.len() });
        }
        let payload = section::find(&bytes)
            .map_err(|e| GuestModuleError::NotWasm(e.to_string()))?
            .ok_or(GuestModuleError::NoDescription)?;
        let description = Description::decode(payload)
            .map_err(|e| GuestModuleError::BadDescription(e.to_string()))?;
        let server = rweb_view::guest::CONTRACT;
        if description.contract != server {
            return Err(GuestModuleError::Contract {
                module: description.contract,
                server,
            });
        }
        if description.level.is_none() {
            return Err(GuestModuleError::NoLevel);
        }
        if description.routes.is_empty() {
            return Err(GuestModuleError::NoRoutes);
        }
        for (i, route) in description.routes.iter().enumerate() {
            if description.routes[..i].contains(route) {
                return Err(GuestModuleError::DuplicateRoute(route.clone()));
            }
            let bound = bundle
                .routes
                .iter()
                .find(|r| r.pattern.as_str() == route)
                .ok_or_else(|| GuestModuleError::UnknownRoute(route.clone()))?;
            if bound.meta.data.is_some() {
                return Err(GuestModuleError::DocumentPage(route.clone()));
            }
        }
        let hash = *blake3::hash(&bytes).as_bytes();
        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        Ok(Self {
            etag: format!("\"{hex}\""),
            hex,
            hash,
            bytes: bytes.into(),
            description,
        })
    }

    /// The module's bytes.
    pub fn bytes(&self) -> &Arc<[u8]> {
        &self.bytes
    }

    /// The BLAKE3 hash of its bytes.
    pub fn hash(&self) -> &[u8; 32] {
        &self.hash
    }

    /// The hash as 64 lowercase hex digits.
    pub fn hash_hex(&self) -> &str {
        &self.hex
    }

    /// Its entity tag: the hash, quoted.
    pub fn etag(&self) -> &str {
        &self.etag
    }

    /// The URL path it is served at (`/_rweb/guest/<hash>`).
    pub fn url_path(&self) -> String {
        rweb_protocol::http::guest_path(&self.hash)
    }

    /// What it says about itself.
    pub fn description(&self) -> &Description {
        &self.description
    }

    /// Whether it serves the route with pattern `route`.
    pub fn serves(&self, route: &str) -> bool {
        self.description.routes.iter().any(|r| r == route)
    }
}
