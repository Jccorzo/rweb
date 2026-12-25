//! What a tab and its guest pages see of the runtime: their ids, what every tab shares
//! ([`Shared`]: bounds, the network, the embedder, the grants, the key-value stores, the guest
//! modules held and what was fetched ahead), and one tab's own context ([`TabContext`]: its
//! origin, transfer counters, navigation requests, GPU account and console).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use rweb_protocol::frame::Compressed;

use crate::caps::{Embedder, GrantTable};
use crate::console::Console;
use crate::guest::{ModuleFetchError, ModuleHash, VerifiedModule};
use crate::limits::RuntimeLimits;
use crate::nav::NavigationRequest;
use crate::transport::{FetchError, FetchErrorKind, Fetcher, TransferStats};

/// A tab's id, unique in its runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TabId(pub u64);

pub use rweb_host::PageId;

/// What every tab of a runtime shares: bounds, the network, the embedder, the grants and the
/// per-origin key-value stores.
pub struct Shared {
    /// The bounds.
    pub limits: RuntimeLimits,
    /// The network.
    pub fetcher: Rc<dyn Fetcher>,
    /// The embedder.
    pub embedder: Rc<dyn Embedder>,
    /// Every grant.
    pub grants: RefCell<GrantTable>,
    /// Key-value stores by origin.
    pub kv: RefCell<HashMap<String, KvStore>>,
    /// Whether the embedder runs guest pages (it gave the runtime an engine): a page whose
    /// stream announces a module is then held for it (see `TabState::Held`).
    pub runs_guests: Cell<bool>,
    /// Whether tabs fetch pages ahead of a navigation (see [`crate::ahead`]; on by default).
    pub fetch_ahead: Cell<bool>,
    /// Whether connections are opened ahead of a navigation.
    pub connect_ahead: Cell<bool>,
    /// What every tab fetched ahead: the one home of those entries.
    pub(crate) ahead: RefCell<crate::ahead::AheadStore>,
    /// The runtime's clock, if it has one ([`crate::Runtime::with_clock`]).
    pub clock: RefCell<Option<crate::transport::Clock>>,
    /// The guest modules the runtime holds, per origin: the one home of their bytes, which a
    /// page request lists (see [`crate::cache::kept`]).
    pub(crate) modules: RefCell<crate::cache::kept::ModuleKeep>,
    /// How each module stands, per origin: the one home of that, and of the work of having one
    /// ready (see [`crate::module_state`]).
    pub(crate) module_table: RefCell<crate::module_state::ModuleTable>,
    /// The embedder's timer, if it gave one ([`crate::Runtime::set_timer`]).
    pub timer: RefCell<Option<crate::server_page::Timer>>,
    /// Leaves of pages driven by their server, for the embedder to send
    /// ([`crate::Runtime::take_departures`]).
    pub(crate) departures: RefCell<Vec<crate::transport::LocalFuture<()>>>,
}

impl Shared {
    /// The runtime's clock now, if it has one.
    pub fn now(&self) -> Option<std::time::Duration> {
        self.clock.borrow().as_ref().map(|now| now())
    }

    /// Applies `mv` to the store of pages fetched ahead, now: the one way in.
    pub(crate) fn ahead_do(&self, mv: crate::ahead::AheadMove) -> crate::ahead::AheadOutcome {
        let now = self.now().unwrap_or_default();
        self.ahead.borrow_mut().apply(mv, now, &self.limits.ahead)
    }

    /// The module `hash` of `origin`, announced at `size` bytes, from `bytes`, which a page's
    /// stream carried: checked as a fetched one is, then held
    /// ([`crate::Runtime::accept_streamed_module`]).
    pub(crate) fn accept_module(
        &self,
        origin: &str,
        hash: ModuleHash,
        size: usize,
        bytes: &Compressed,
    ) -> Result<VerifiedModule, ModuleFetchError> {
        let max = self.limits.guest.max_module_bytes;
        if size > max {
            return Err(ModuleFetchError::TooLarge {
                limit: max,
                announced: size,
            });
        }
        if bytes.uncompressed_len as usize != size {
            let why = format!(
                "the stream carried {} bytes of the module, not the {size} announced",
                bytes.uncompressed_len
            );
            let error = FetchError::new(FetchErrorKind::Unreadable, why);
            return Err(ModuleFetchError::Fetch(error));
        }
        // Decompressed to exactly the announced size, never more.
        let mut limits = self.limits.frames;
        limits.max_uncompressed_bytes = u32::try_from(size).unwrap_or(u32::MAX);
        let raw =
            crate::transport::decompress(bytes, &limits).map_err(ModuleFetchError::not_read)?;
        let module = VerifiedModule::verify(hash, raw, max).map_err(ModuleFetchError::Verify)?;
        self.modules.borrow_mut().keep(origin, &module);
        Ok(module)
    }

    /// Runs `f` on the grant table, then tells the embedder if the prompts changed (after the
    /// borrow ended, so the embedder may read the table).
    pub fn grants_do<R>(&self, f: impl FnOnce(&mut GrantTable) -> R) -> R {
        let (out, changed) = {
            let mut g = self.grants.borrow_mut();
            let out = f(&mut g);
            (out, g.take_changed())
        };
        if changed {
            self.embedder.prompts_changed();
        }
        out
    }
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared")
            .field("limits", &self.limits)
            .field("grants", &self.grants)
            .finish_non_exhaustive()
    }
}

/// One origin's key-value store, bounded in bytes.
#[derive(Clone, Debug, Default)]
pub struct KvStore {
    items: HashMap<String, String>,
    bytes: usize,
}

impl KvStore {
    /// The value of `key`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.items.get(key).map(String::as_str)
    }

    /// Sets `key`, failing when the store would go over `limit` bytes.
    pub fn set(&mut self, key: &str, value: &str, limit: usize) -> Result<(), String> {
        let old = self.items.get(key).map_or(0, |v| key.len() + v.len());
        let new = self.bytes - old + key.len() + value.len();
        if new > limit {
            return Err(format!("the store is limited to {limit} bytes"));
        }
        self.items.insert(key.to_owned(), value.to_owned());
        self.bytes = new;
        Ok(())
    }

    /// Removes `key`.
    pub fn remove(&mut self, key: &str) {
        if let Some(v) = self.items.remove(key) {
            self.bytes -= key.len() + v.len();
        }
    }
}

/// A tab, or a guest page, as the work done for it sees it.
pub struct TabContext {
    /// The tab.
    pub tab: TabId,
    /// Its origin (`http://127.0.0.1:8080`).
    pub origin: String,
    /// What the runtime shares.
    pub shared: Rc<Shared>,
    /// The tab's transfer counters.
    pub stats: TransferStats,
    /// The page the work is for (a guest page sets its own).
    pub page: Cell<Option<PageId>>,
    /// Navigations the page asked for with its `Navigator`, oldest first (at most
    /// [`MAX_NAVIGATION_REQUESTS`]; see [`crate::guest::GuestPage::take_navigation_requests`]).
    pub navigation_requests: RefCell<Vec<NavigationRequest>>,
    /// The tab's share of its origin's GPU memory budget (closed when the tab closes).
    pub gpu: rweb_3d::quota::GpuAccount,
    /// What the page logged (see [`crate::console`]).
    pub console: Rc<RefCell<Console>>,
}

impl std::fmt::Debug for TabContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TabContext")
            .field("tab", &self.tab)
            .field("origin", &self.origin)
            .finish_non_exhaustive()
    }
}

/// The most navigation requests a page keeps until the embedder takes them (older ones go).
pub const MAX_NAVIGATION_REQUESTS: usize = 16;
