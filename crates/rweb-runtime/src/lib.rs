//! The rweb client runtime.
//!
//! A [`Runtime`] holds what its tabs share: the network ([`transport::Fetcher`]), the embedder
//! ([`caps::Embedder`]: permission decisions and the clipboard and file picker), the grants,
//! a symbol cache per origin ([`cache::SymbolCache`], in memory or over a store such as
//! [`Runtime::with_cache_dir`]'s files) and a key-value store per origin. Each
//! tab ([`tab::TabHandle`]) loads one page at a time over the frame protocol into its own
//! sandboxed hot-ui engine, compiling a page's code as soon as its code frame is complete,
//! while the props are still on their way.
//!
//! The core is generic over the hot-ui backend ([`bridge::TabBackend`]) and uses no threads,
//! clocks or executor: loads, calls and tasks are plain futures the embedder polls. It builds
//! for `wasm32-unknown-unknown`. [`tree`] is a headless backend, whose element pages a drawing
//! side reads as the view format ([`view`]); the `gpui` feature adds a
//! GPUI one, the `native` feature a [`transport::Fetcher`] over hyper, tokio and rustls with an
//! in-memory cookie jar (`cookies::CookieJar`), and the `web` feature (on `wasm32`) one over the
//! browser's `fetch` (`web::WebFetcher`), where the browser keeps the cookies.
//!
//! `docs/RUNTIME.md` in the repository describes the tab lifecycle, the sandbox profile (all
//! that page code reaches), the capability model, the limits and the skew upgrade.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod ahead;
pub mod arena;
pub mod bridge;
pub mod cache;
pub mod caps;
mod capuse;
pub mod console;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod cookies;
pub mod diag;
#[cfg(feature = "gpui")]
pub mod gpui;
pub mod guest;
pub mod limits;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod native;
pub mod nav;
pub mod program;
pub mod tab;
pub mod transport;
pub mod tree;
pub mod view;
#[cfg(all(feature = "web", target_arch = "wasm32"))]
pub mod web;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

pub use bridge::{PageId, TabBackend, TabContext, TabId};
pub use cache::{CacheStats, SymbolCache};
pub use caps::{DefaultEmbedder, Embedder};
pub use diag::Diagnostic;
pub use limits::{MemoryLimits, RuntimeLimits};
pub use tab::{TabHandle, TabState, View};
pub use transport::Fetcher;

use crate::bridge::Shared;
use crate::cache::StoreFactory;
use crate::caps::GrantTable;
use crate::transport::TransferStats;
use rweb_3d::quota::{OwnerId, VramLedger};

/// What every tab shares. See the crate documentation.
pub struct Runtime {
    shared: Rc<Shared>,
    stores: Option<StoreFactory>,
    caches: RefCell<HashMap<String, OriginCache>>,
    gpu: RefCell<HashMap<String, Rc<RefCell<VramLedger>>>>,
    next_tab: Cell<u64>,
    clock: Option<transport::Clock>,
    guest_engine: Option<Rc<dyn guest::GuestEngine>>,
}

impl fmt::Debug for Runtime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Runtime")
            .field("shared", &self.shared)
            .finish_non_exhaustive()
    }
}

/// One origin's symbol cache and how it keeps its items.
struct OriginCache {
    cache: Rc<RefCell<SymbolCache>>,
    persistence: CachePersistence,
}

/// How an origin's symbol cache keeps its items: see [`Runtime::cache_persistence`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CachePersistence {
    /// In memory only, because the runtime has no store factory (the default).
    Memory,
    /// Over the store the runtime's factory made for the origin.
    Persistent,
    /// In memory only, because the factory could not make the origin's store: why, for the
    /// embedder to show.
    Unavailable(String),
    /// The cache the embedder gave [`Runtime::set_cache`].
    Supplied,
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
                runs_guests: Cell::new(false),
                interprets: Cell::new(true),
                draws_data: Cell::new(rweb_protocol::http::DataKinds::NONE),
                fetch_ahead: Cell::new(true),
                ahead: RefCell::new(ahead::AheadStore::default()),
                clock: RefCell::new(None),
                modules: RefCell::new(cache::kept::ModuleKeep::new()),
            }),
            stores: None,
            caches: RefCell::new(HashMap::new()),
            gpu: RefCell::new(HashMap::new()),
            next_tab: Cell::new(0),
            clock: None,
            guest_engine: None,
        }
    }

    /// The same runtime, with the engine its embedder runs guest pages on (one for every tab;
    /// see [`guest`]). Without one, a runtime that interprets shows every page interpreted,
    /// and one that does not ([`Runtime::without_interpreter`]) runs no interactive page
    /// ([`tab::NoGuest::NoEngine`]).
    pub fn with_guest_engine(mut self, engine: Rc<dyn guest::GuestEngine>) -> Self {
        self.guest_engine = Some(engine);
        self.shared.runs_guests.set(true);
        self
    }

    /// The same runtime, never interpreting a page's code: an interactive page runs only as a
    /// guest (give it a guest engine, [`Runtime::with_guest_engine`]). A full stream's page
    /// that announces a module is held for the embedder's guest ([`tab::TabState::Held`]); one
    /// that announces none, announces it without the page's input, or announces it to a
    /// runtime with no guest engine, fails ([`tab::TabError::NoGuest`]). The code a stream
    /// carries is dropped unread: it is never decompressed, cached, completed from the symbol
    /// endpoint or compiled, and no origin's symbol cache is kept anywhere but in memory, where
    /// it stays empty: no store is opened for it, whether [`Runtime::with_cache_stores`] or
    /// [`Runtime::with_cache_dir`] (which keeps the module store all the same) was called
    /// before or after. [`tab::TabHandle::open_with_props`] still interprets the code it asks
    /// for.
    pub fn without_interpreter(self) -> Self {
        self.shared.interprets.set(false);
        self
    }

    /// Whether the runtime interprets a page's code ([`Runtime::without_interpreter`]).
    pub fn interprets(&self) -> bool {
        self.shared.interprets.get()
    }

    /// The same runtime, asking for pages of the kinds in `kinds` as their data: a document
    /// page comes as its `Document` and a scene page as its `Scene3dDesc`, rendered by the
    /// server, and the tab requests, compiles and runs no code for them (see `docs/RUNTIME.md`).
    /// The embedder must draw what such a page shows ([`tab::PageOutput::Document`] and
    /// [`tab::PageOutput::Scene`]) as it would the value the page's code returns. Without it
    /// (the default) every page comes with its code, as an older client's does.
    pub fn with_page_data(self, kinds: rweb_protocol::http::DataKinds) -> Self {
        self.shared.draws_data.set(kinds);
        self
    }

    /// The kinds of page the runtime asks for as their data ([`Runtime::with_page_data`]).
    pub fn page_data(&self) -> rweb_protocol::http::DataKinds {
        self.shared.draws_data.get()
    }

    /// The guest engine, if the embedder gave one.
    pub fn guest_engine(&self) -> Option<&Rc<dyn guest::GuestEngine>> {
        self.guest_engine.as_ref()
    }

    /// The module with hash `hash`, announced at `size` bytes, of `origin`, if the runtime
    /// holds it: in memory, or in its module store on disk with bytes that pass the fetch's
    /// check (see [`cache::kept`]). Where it came from is logged in `stats`.
    pub fn kept_guest_module(
        &self,
        origin: &str,
        hash: guest::ModuleHash,
        size: usize,
        stats: &TransferStats,
    ) -> Option<(guest::VerifiedModule, guest::ModuleFrom)> {
        if size > self.shared.limits.guest.max_module_bytes {
            return None;
        }
        let found = self.shared.modules.borrow_mut().get(origin, hash, size)?;
        stats.add_module(found.1, found.0.bytes().len());
        Some(found)
    }

    /// The module with hash `hash`, announced at `size` bytes, of `origin`: the one the runtime
    /// holds ([`Runtime::kept_guest_module`]), else fetched from its address over the runtime's
    /// fetcher, counted in `stats`, and verified (see [`guest::fetch_module`]), then held.
    pub async fn fetch_guest_module(
        &self,
        origin: &str,
        hash: guest::ModuleHash,
        size: usize,
        stats: &TransferStats,
    ) -> Result<(guest::VerifiedModule, guest::ModuleFrom), guest::ModuleFetchError> {
        if let Some(found) = self.kept_guest_module(origin, hash, size, stats) {
            return Ok(found);
        }
        let limits = &self.shared.limits.guest;
        let module =
            guest::fetch_module(&*self.shared.fetcher, origin, hash, size, limits, stats).await?;
        self.shared.modules.borrow_mut().keep(origin, &module);
        stats.add_module(guest::ModuleFrom::Fetched, module.bytes().len());
        Ok((module, guest::ModuleFrom::Fetched))
    }

    /// The module with hash `hash`, announced at `size` bytes, of `origin`, from `bytes`: what
    /// a page's stream carried for it (`GUEST_BYTES_ZSTD`, [`tab::TabHandle::streamed_module`]).
    /// They pass the checks a fetched module passes: the announced size within the module
    /// limit, a payload that decompresses to exactly that size, and bytes that hash to `hash`.
    /// Then the module is held as a fetched one is (in memory and on disk), and logged in
    /// `stats`. A module that fails is [`guest::ModuleFetchError::TooLarge`],
    /// [`guest::ModuleFetchError::Fetch`] (the payload) or [`guest::ModuleFetchError::Verify`]
    /// (the hash): the caller fetches it from its address.
    pub fn accept_streamed_module(
        &self,
        origin: &str,
        hash: guest::ModuleHash,
        size: usize,
        bytes: &rweb_protocol::frame::Compressed,
        stats: &TransferStats,
    ) -> Result<guest::VerifiedModule, guest::ModuleFetchError> {
        let max = self.shared.limits.guest.max_module_bytes;
        if size > max {
            return Err(guest::ModuleFetchError::TooLarge {
                limit: max,
                announced: size,
            });
        }
        if bytes.uncompressed_len as usize != size {
            return Err(guest::ModuleFetchError::Fetch(format!(
                "the stream carried {} bytes of the module, not the {size} announced",
                bytes.uncompressed_len
            )));
        }
        // Decompressed to exactly the announced size, never more.
        let mut limits = self.shared.limits.frames;
        limits.max_uncompressed_bytes = u32::try_from(size).unwrap_or(u32::MAX);
        let raw = transport::decompress(bytes, &limits)
            .map_err(|e| guest::ModuleFetchError::Fetch(e.to_string()))?;
        let module = guest::VerifiedModule::verify(hash, raw, max)
            .map_err(guest::ModuleFetchError::Verify)?;
        self.shared.modules.borrow_mut().keep(origin, &module);
        stats.add_module(guest::ModuleFrom::Stream, module.bytes().len());
        Ok(module)
    }

    /// Where verified guest module bytes are kept between runs, if anywhere (see
    /// [`Runtime::with_cache_dir`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn module_store_dir(&self) -> Option<std::path::PathBuf> {
        self.shared
            .modules
            .borrow()
            .disk()
            .map(|s| s.dir().to_path_buf())
    }

    /// The same runtime, timing the entries of each tab's transfer log
    /// ([`transport::TransferStats::log`]) by `clock`. Set it before any tab opens.
    pub fn with_clock(mut self, clock: transport::Clock) -> Self {
        *self.shared.clock.borrow_mut() = Some(clock.clone());
        self.clock = Some(clock);
        self
    }

    /// The same runtime, with fetching pages ahead of a navigation on or off (see [`ahead`];
    /// on by default, and only ever with a clock, [`Runtime::with_clock`], to bound what is
    /// held by).
    pub fn with_fetch_ahead(self, on: bool) -> Self {
        self.set_fetch_ahead(on);
        self
    }

    /// Turns fetching ahead on or off; off drops whatever every tab holds.
    pub fn set_fetch_ahead(&self, on: bool) {
        self.shared.fetch_ahead.set(on);
        if !on {
            self.shared.ahead_do(ahead::AheadMove::Clear);
        }
    }

    /// Whether tabs fetch pages ahead of a navigation.
    pub fn fetch_ahead(&self) -> bool {
        self.shared.fetch_ahead.get()
    }

    /// The bounds.
    pub fn limits(&self) -> &RuntimeLimits {
        &self.shared.limits
    }

    /// The grants of every origin: to list or revoke them.
    pub fn grants(&self) -> std::cell::RefMut<'_, GrantTable> {
        self.shared.grants.borrow_mut()
    }

    /// Records the user's answer to `prompt` (see [`caps`]); a use waiting for it continues.
    /// Returns `false` when the prompt is no longer waiting (its page was left, or it was
    /// answered already): the answer is ignored.
    pub fn answer_prompt(&self, prompt: caps::PromptId, answer: caps::Answer) -> bool {
        self.shared.grants_do(|g| g.answer(prompt, answer))
    }

    /// Revokes what `ask` names for `origin` (the user's revoke from the browser's chrome):
    /// every token carrying it stops working at its next use.
    pub fn revoke_grant(&self, origin: &str, ask: &caps::Ask) -> bool {
        self.shared.grants_do(|g| g.revoke_ask(origin, ask))
    }

    /// The same runtime, making each origin's symbol cache over the store `stores` makes for
    /// it (called once per origin, at the cache's first use). Where it fails, that origin's
    /// cache is kept in memory and [`Runtime::cache_persistence`] says why. Set it before any
    /// tab opens: caches already made keep their store. A runtime without an interpreter opens
    /// none ([`Runtime::without_interpreter`]).
    pub fn with_cache_stores(mut self, stores: StoreFactory) -> Self {
        self.stores = Some(stores);
        self
    }

    /// The same runtime, keeping every origin's symbol cache on disk under `root`, each in its
    /// own partition (see [`cache::disk`]), and the guest module bytes it fetched and verified
    /// beside them (see [`cache::modules`]; where that directory cannot be used, modules are
    /// fetched every time): a browser passes its platform cache directory. A runtime without
    /// an interpreter ([`Runtime::without_interpreter`]) keeps the modules only.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_cache_dir(self, root: impl Into<std::path::PathBuf>) -> Self {
        let root = root.into();
        self.shared.modules.borrow_mut().set_disk(
            cache::modules::ModuleStore::open(
                &root,
                self.shared.limits.guest.max_stored_module_bytes,
            )
            .ok(),
        );
        let max_item = self.shared.limits.cache_budget_bytes;
        self.with_cache_stores(Box::new(move |origin| {
            cache::disk::DiskStore::open(&root, origin)
                .map(|store| -> Box<dyn cache::CacheStore> {
                    Box::new(store.with_max_item_bytes(max_item))
                })
                .map_err(|e| {
                    format!(
                        "the symbol cache directory {} cannot be used: {e}",
                        root.display()
                    )
                })
        }))
    }

    /// The symbol cache of `origin`, made on first use: over the store the runtime's factory
    /// makes for it (loaded from it), else empty in memory.
    pub fn cache(&self, origin: &str) -> Rc<RefCell<SymbolCache>> {
        self.caches
            .borrow_mut()
            .entry(origin.to_owned())
            .or_insert_with(|| self.make_cache(origin))
            .cache
            .clone()
    }

    /// How `origin`'s symbol cache keeps its items, once it is made (by [`Runtime::cache`] or
    /// the origin's first tab).
    pub fn cache_persistence(&self, origin: &str) -> Option<CachePersistence> {
        self.caches
            .borrow()
            .get(origin)
            .map(|c| c.persistence.clone())
    }

    fn make_cache(&self, origin: &str) -> OriginCache {
        let budget = self.shared.limits.cache_budget_bytes;
        // A runtime that interprets nothing keeps no code: no store is opened or loaded.
        let stores = self
            .stores
            .as_ref()
            .filter(|_| self.shared.interprets.get());
        let (cache, persistence) = match stores.map(|make| make(origin)) {
            None => (SymbolCache::new(budget), CachePersistence::Memory),
            Some(Ok(store)) => (
                SymbolCache::with_store(budget, store),
                CachePersistence::Persistent,
            ),
            Some(Err(reason)) => (
                SymbolCache::new(budget),
                CachePersistence::Unavailable(reason),
            ),
        };
        OriginCache {
            cache: Rc::new(RefCell::new(cache)),
            persistence,
        }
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
        self.caches.borrow_mut().insert(
            origin.to_owned(),
            OriginCache {
                cache: Rc::new(RefCell::new(cache)),
                persistence: CachePersistence::Supplied,
            },
        );
    }

    /// A new tab for `origin`, rendering with `backend`.
    pub fn open_tab<B: TabBackend>(
        &self,
        origin: &str,
        backend: B,
    ) -> Result<TabHandle<B>, BadOrigin> {
        let ctx = self.new_context(origin)?;
        let cache = self.cache(&ctx.origin);
        Ok(TabHandle::new(ctx, backend, cache))
    }

    /// A new guest page (see [`guest`]) for `origin`, in a context of its own: `module`, run
    /// by `engine`, started with `info`. Nothing runs until [`guest::GuestPage::settle`].
    pub fn open_guest_page(
        &self,
        origin: &str,
        engine: Rc<dyn guest::GuestEngine>,
        module: guest::VerifiedModule,
        info: guest::GuestPageInfo,
    ) -> Result<guest::GuestPage, BadOrigin> {
        let ctx = self.new_context(origin)?;
        Ok(guest::GuestPage::new(ctx, engine, module, info))
    }

    /// A new guest page for `origin`, as [`Runtime::open_guest_page`] makes it, from a module
    /// an engine compiled already (the embedder compiled it while the page's stream arrived):
    /// settling it makes its instance and starts it.
    pub fn open_compiled_guest_page(
        &self,
        origin: &str,
        module: Rc<dyn guest::GuestModule>,
        info: guest::GuestPageInfo,
    ) -> Result<guest::GuestPage, BadOrigin> {
        let ctx = self.new_context(origin)?;
        Ok(guest::GuestPage::compiled(ctx, module, info))
    }

    /// The context of a new tab for `origin`.
    fn new_context(&self, origin: &str) -> Result<Rc<TabContext>, BadOrigin> {
        let origin = check_origin(origin)?;
        let id = self.next_tab.get() + 1;
        self.next_tab.set(id);
        Ok(Rc::new(TabContext {
            tab: TabId(id),
            origin: origin.clone(),
            shared: self.shared.clone(),
            stats: TransferStats::with_clock(self.clock.clone()),
            page: Cell::new(None),
            rpc: RefCell::new(None),
            navigation_requests: RefCell::new(Vec::new()),
            gpu: VramLedger::account(&self.gpu_ledger(&origin), OwnerId(id)),
            console: Rc::new(RefCell::new(console::Console::new(
                self.shared.limits.max_console_bytes,
            ))),
        }))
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
