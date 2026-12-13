//! The rweb client runtime.
//!
//! A [`Runtime`] holds what its tabs share: the network ([`transport::Fetcher`]), the embedder
//! ([`caps::Embedder`]: permission decisions and the clipboard and file picker), the grants,
//! a symbol cache per origin ([`cache::SymbolCache`]) and a key-value store per origin. Each
//! tab ([`tab::TabHandle`]) loads one page at a time over the frame protocol into its own
//! sandboxed hot-ui engine, compiling a page's code as soon as its code frame is complete,
//! while the props are still on their way.
//!
//! The core is generic over the hot-ui backend ([`bridge::TabBackend`]) and uses no threads,
//! clocks or executor: loads, calls and tasks are plain futures the embedder polls. It builds
//! for `wasm32-unknown-unknown`. [`tree`] is a headless backend; the `gpui` feature adds a
//! GPUI one, the `native` feature a [`transport::Fetcher`] over hyper and tokio, and the `web`
//! feature (on `wasm32`) one over the browser's `fetch` (`web::WebFetcher`).
//!
//! `docs/RUNTIME.md` in the repository describes the tab lifecycle, the sandbox profile (all
//! that page code reaches), the capability model, the limits and the skew upgrade.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod arena;
pub mod bridge;
pub mod cache;
pub mod caps;
pub mod diag;
#[cfg(feature = "gpui")]
pub mod gpui;
pub mod limits;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod native;
pub mod program;
pub mod tab;
pub mod transport;
pub mod tree;
#[cfg(all(feature = "web", target_arch = "wasm32"))]
pub mod web;
pub mod workaround;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

pub use bridge::{PageId, TabBackend, TabContext, TabId};
pub use cache::SymbolCache;
pub use caps::{DefaultEmbedder, Embedder};
pub use diag::Diagnostic;
pub use limits::{MemoryLimits, RuntimeLimits};
pub use tab::{TabHandle, TabState, View};
pub use transport::Fetcher;

use crate::bridge::Shared;
use crate::caps::GrantTable;
use crate::transport::TransferStats;
use rweb_3d::quota::{OwnerId, VramLedger};

/// What every tab shares. See the crate documentation.
pub struct Runtime {
    shared: Rc<Shared>,
    caches: RefCell<HashMap<String, Rc<RefCell<SymbolCache>>>>,
    gpu: RefCell<HashMap<String, Rc<RefCell<VramLedger>>>>,
    next_tab: Cell<u64>,
}

impl fmt::Debug for Runtime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Runtime")
            .field("shared", &self.shared)
            .finish_non_exhaustive()
    }
}

/// An origin that is not `http://host[:port]` or `https://host[:port]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadOrigin(pub String);

impl fmt::Display for BadOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` is not an origin (`https://host[:port]`)", self.0)
    }
}

impl std::error::Error for BadOrigin {}

impl Runtime {
    /// A runtime over `fetcher` and `embedder`, with `limits`.
    pub fn new(
        fetcher: Rc<dyn Fetcher>,
        embedder: Rc<dyn Embedder>,
        limits: RuntimeLimits,
    ) -> Self {
        Self {
            shared: Rc::new(Shared {
                limits,
                fetcher,
                embedder,
                grants: RefCell::new(GrantTable::new()),
                kv: RefCell::new(HashMap::new()),
            }),
            caches: RefCell::new(HashMap::new()),
            gpu: RefCell::new(HashMap::new()),
            next_tab: Cell::new(0),
        }
    }

    /// The bounds.
    pub fn limits(&self) -> &RuntimeLimits {
        &self.shared.limits
    }

    /// The grants of every origin: to list or revoke them.
    pub fn grants(&self) -> std::cell::RefMut<'_, GrantTable> {
        self.shared.grants.borrow_mut()
    }

    /// The symbol cache of `origin`, made empty (in memory) on first use.
    pub fn cache(&self, origin: &str) -> Rc<RefCell<SymbolCache>> {
        self.caches
            .borrow_mut()
            .entry(origin.to_owned())
            .or_insert_with(|| {
                Rc::new(RefCell::new(SymbolCache::new(
                    self.shared.limits.cache_budget_bytes,
                )))
            })
            .clone()
    }

    /// `origin`'s GPU memory ledger: what its tabs hold, against
    /// [`RuntimeLimits::gpu_budget_bytes`].
    pub fn gpu_ledger(&self, origin: &str) -> Rc<RefCell<VramLedger>> {
        self.gpu
            .borrow_mut()
            .entry(origin.to_owned())
            .or_insert_with(|| VramLedger::new(self.shared.limits.gpu_budget_bytes))
            .clone()
    }

    /// Uses `cache` (over a persistent store, say) for `origin` from now on.
    pub fn set_cache(&self, origin: &str, cache: SymbolCache) {
        self.caches
            .borrow_mut()
            .insert(origin.to_owned(), Rc::new(RefCell::new(cache)));
    }

    /// A new tab for `origin`, rendering with `backend`.
    pub fn open_tab<B: TabBackend>(
        &self,
        origin: &str,
        backend: B,
    ) -> Result<TabHandle<B>, BadOrigin> {
        let origin = check_origin(origin)?;
        let id = self.next_tab.get() + 1;
        self.next_tab.set(id);
        let ctx = Rc::new(TabContext {
            tab: TabId(id),
            origin: origin.clone(),
            shared: self.shared.clone(),
            stats: TransferStats::default(),
            page: Cell::new(None),
            rpc: RefCell::new(None),
            navigation_requests: RefCell::new(Vec::new()),
            gpu: VramLedger::account(&self.gpu_ledger(&origin), OwnerId(id)),
        });
        Ok(TabHandle::new(ctx, backend, self.cache(&origin)))
    }

    /// A new headless tab for `origin` (see [`tree`]).
    pub fn open_tree_tab(&self, origin: &str) -> Result<tree::TreeTab, BadOrigin> {
        Ok(tree::TreeTab::new(
            self.open_tab(origin, tree::TreeBackend::new())?,
        ))
    }
}

/// `origin` without a trailing `/`, if it is `http(s)://host[:port]`.
fn check_origin(origin: &str) -> Result<String, BadOrigin> {
    let o = origin.strip_suffix('/').unwrap_or(origin);
    let rest = o
        .strip_prefix("https://")
        .or_else(|| o.strip_prefix("http://"))
        .ok_or_else(|| BadOrigin(origin.to_owned()))?;
    let ok = !rest.is_empty()
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'));
    if ok {
        Ok(o.to_owned())
    } else {
        Err(BadOrigin(origin.to_owned()))
    }
}
