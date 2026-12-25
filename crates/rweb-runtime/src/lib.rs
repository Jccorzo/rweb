//! The rweb client runtime.
//!
//! A [`Runtime`] holds what its tabs share: the network ([`transport::Fetcher`]), the embedder
//! ([`caps::Embedder`]: permission decisions and the clipboard and file picker), the grants,
//! the guest modules it ran ([`cache::kept`], in memory and, with [`Runtime::with_cache_dir`],
//! on disk) and a key-value store per origin. Each tab ([`tab::TabHandle`]) loads one page at a
//! time over the frame protocol: a document or scene page as its data, an interactive page as
//! its guest module's announcement, first frame and input, held for the embedder that runs the
//! guest ([`guest`]). The runtime runs no page code of its own.
//!
//! The core uses no threads, clocks or executor: loads and calls are plain futures the embedder
//! polls. It builds for `wasm32-unknown-unknown`. The `native` feature adds a
//! [`transport::Fetcher`] over hyper, tokio and rustls with an in-memory cookie jar
//! (`cookies::CookieJar`).
//!
//! `docs/RUNTIME.md` in the repository describes the tab lifecycle, the capability model, the
//! limits and what happens when a server function's schema changed.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod ahead;
pub mod cache;
pub mod caps;
mod capuse;
pub mod console;
pub mod context;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod cookies;
pub mod diag;
pub mod guest;
pub mod limits;
pub mod memory;
pub mod module_state;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod native;
pub mod nav;
pub mod server_page;
pub mod tab;
pub mod transport;
pub mod view;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::rc::Rc;

pub use caps::{DefaultEmbedder, Embedder};
pub use context::{PageId, TabContext, TabId};
pub use diag::Diagnostic;
pub use limits::{MemoryLimits, RuntimeLimits};
pub use tab::{TabHandle, TabState, View};
pub use transport::Fetcher;

use crate::caps::GrantTable;
use crate::context::Shared;
use crate::transport::TransferStats;
use rweb_3d::quota::{OwnerId, VramLedger};

/// What every tab shares. See the crate documentation.
pub struct Runtime {
    shared: Rc<Shared>,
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
                fetch_ahead: Cell::new(true),
                connect_ahead: Cell::new(true),
                ahead: RefCell::new(ahead::AheadStore::default()),
                clock: RefCell::new(None),
                modules: RefCell::new(cache::kept::ModuleKeep::new()),
                module_table: RefCell::default(),
                timer: RefCell::new(None),
                departures: RefCell::new(Vec::new()),
            }),
            gpu: RefCell::new(HashMap::new()),
            next_tab: Cell::new(0),
            clock: None,
            guest_engine: None,
        }
    }

    /// The same runtime, with the engine its embedder runs guest pages on (one for every tab;
    /// see [`guest`]). Without one, an interactive page cannot run
    /// ([`tab::NoGuest::NoEngine`]): only document and scene pages show.
    pub fn with_guest_engine(mut self, engine: Rc<dyn guest::GuestEngine>) -> Self {
        self.guest_engine = Some(engine);
        self.shared.runs_guests.set(true);
        self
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

    /// The guest module `wanted`, compiled on the runtime's engine: what an embedder asks for as
    /// soon as a page's stream announces it. The bytes are those the runtime holds
    /// ([`Runtime::kept_guest_module`]), else those the page's own stream carries when `wanted`
    /// says they follow (`bytes`, [`tab::TabHandle::streamed_module`], polled only then), else
    /// those at the module's address ([`guest::fetch_module`]), also when the stream's did not
    /// come or did not check. They pass the same check wherever they come from, and are held.
    ///
    /// Pages that ask for one module at the same time share the work, and its outcome
    /// ([`module_state`]): its address is asked once, and it is compiled once. The page that
    /// drops this future before the outcome leaves the others theirs; when the last one does, the
    /// work is dropped too. A failure is this time's: whoever asks later starts over.
    ///
    /// `step` hears each step on the way ([`module_state::ModuleStep`]); when it answers `false`
    /// nothing more is done for this page, which gets [`module_state::ModuleError::LeftOff`].
    /// `stats` is the page's transfer log: it counts the request when this page was the first to
    /// need the address, and says where the module came from.
    pub async fn compiled_module(
        &self,
        wanted: module_state::Wanted<'_>,
        bytes: impl Future<Output = Option<rweb_protocol::frame::Compressed>>,
        stats: &TransferStats,
        step: impl FnMut(module_state::ModuleStep) -> bool,
    ) -> Result<Rc<dyn guest::GuestModule>, module_state::ModuleError> {
        let Some(engine) = &self.guest_engine else {
            return Err(module_state::ModuleError::NoEngine);
        };
        module_state::compiled(&self.shared, &**engine, wanted, bytes, stats, step).await
    }

    /// How the module with hash `hash` of `origin` stands (see [`module_state`]).
    pub fn module_state(&self, origin: &str, hash: guest::ModuleHash) -> module_state::ModuleState {
        self.shared.module_table.borrow().state(origin, hash)
    }

    /// The modules of `origin` that are on their way, ready or failed, the one asked for last
    /// first: for developer tools.
    pub fn module_states(
        &self,
        origin: &str,
    ) -> Vec<(guest::ModuleHash, module_state::ModuleState)> {
        self.shared.module_table.borrow().of(origin)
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
        let module = self.shared.accept_module(origin, hash, size, bytes)?;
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

    /// The same runtime, with opening connections ahead of a navigation on or off
    /// ([`Runtime::connect_ahead`]; on by default).
    pub fn with_connect_ahead(self, on: bool) -> Self {
        self.set_connect_ahead(on);
        self
    }

    /// Turns connecting ahead on or off. One opened already is used, or closes unused, as it
    /// would have been.
    pub fn set_connect_ahead(&self, on: bool) {
        self.shared.connect_ahead.set(on);
    }

    /// The network: the fetcher the runtime was made over, for what an embedder asks an origin for
    /// itself.
    pub fn fetcher(&self) -> &Rc<dyn Fetcher> {
        &self.shared.fetcher
    }

    /// Whether connections are opened ahead of a navigation.
    pub fn connects_ahead(&self) -> bool {
        self.shared.connect_ahead.get()
    }

    /// Opens a connection to the origin of `url`, where the user may go next, with nothing but
    /// its handshake sent on it (see [`Fetcher::connect_ahead`]). The embedder decides that
    /// the user may go there; this only has the switch, and the fetcher its bounds.
    pub fn connect_ahead(
        &self,
        url: &str,
    ) -> transport::LocalFuture<Result<(), transport::NotConnected>> {
        if !self.connects_ahead() {
            return Box::pin(std::future::ready(Err(transport::NotConnected::Off)));
        }
        self.shared.fetcher.connect_ahead(url)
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

    /// The same runtime, keeping the guest module bytes it fetched and verified on disk under
    /// `root` (see [`cache::modules`]; where that directory cannot be used, modules are fetched
    /// every time): a browser passes its platform cache directory. The files an older version
    /// of the runtime kept there of the pages it ran from their source are never read: they are
    /// removed ([`cache::sweep_old_layout`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_cache_dir(self, root: impl Into<std::path::PathBuf>) -> Self {
        let root = root.into();
        cache::sweep_old_layout(&root);
        self.shared.modules.borrow_mut().set_disk(
            cache::modules::ModuleStore::open(
                &root,
                self.shared.limits.guest.max_stored_module_bytes,
            )
            .ok(),
        );
        self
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

    /// A new tab for `origin`.
    pub fn open_tab(&self, origin: &str) -> Result<TabHandle, BadOrigin> {
        Ok(TabHandle::new(self.new_context(origin)?))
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
            navigation_requests: RefCell::new(Vec::new()),
            gpu: VramLedger::account(&self.gpu_ledger(&origin), OwnerId(id)),
            console: Rc::new(RefCell::new(console::Console::new(
                self.shared.limits.max_console_bytes,
            ))),
        }))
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
