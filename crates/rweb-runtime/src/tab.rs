//! A tab: one page at a time on its own sandboxed engine, with history, grants and memory
//! bounds.
//!
//! # Lifecycle
//!
//! A tab's state is one [`TabState`] value, and [`TabInstance::apply`] is the only place it
//! changes. Every event a load produces carries the [`NavId`] of the navigation it belongs to;
//! an event of any navigation but the latest is dropped there, so a late response from an
//! older navigation never replaces a newer page.
//!
//! ```text
//!            navigate                header            code compiled
//!   Idle ─────────────▶ Fetching ───────────▶ Compiling ─────────────▶ AwaitingProps
//!                          │  ▲                  │                         │ props decoded
//!                          │  └── navigate ──────┴──── (from any state) ───┤
//!                          ▼ failure                                       ▼
//!                       Failed ◀────── render failed ── Rendering ◀──── Ready ◀── back/forward
//!                  (last good page                        │  ▲          │  ▲      to a kept page
//!                   with a banner,                        └──┘ render   │  │
//!                   or an error page)                                    ▼  │ upgraded
//!                                                                    Upgrading
//!   Fetching ── page-data header ──▶ AwaitingData ── data decoded ──▶ Ready
//!   any ── close ──▶ Closed
//!   Ready / Failed ── local edit (devtools) ──▶ Ready
//! ```
//!
//! # Pages drawn from data
//!
//! A runtime that draws document and scene pages from their data
//! ([`crate::Runtime::with_page_data`]) says so in its page requests; the server answers such a
//! page with a page-data stream: its route header and its `Document` or `Scene3dDesc`,
//! rendered natively from the loader's props, and no code. The tab keeps it as a
//! [`DataPage`]: nothing is requested, compiled or run for it, it holds no engine, no
//! capability and no task, and rendering it returns the value as it came. Back, forward and
//! reload treat it as any other page.
//!
//! A failed load, compile, render or upgrade keeps the last page that loaded and rendered (the
//! view shows it with a banner and the diagnostic); with no such page the view is an error
//! page.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::rc::{Rc, Weak};
use std::task::Waker;

use hot_ui::types::TypeHint;
use hot_ui::{CompileConfig, Ctx, HotEngine, HotTask, HotVal, RtVal, TaskStep, WireType};
use rweb::data::PageData;
use rweb::doc::Document;
use rweb::scene::Scene3dDesc;
use rweb_protocol::cookie::SiteContext;
use rweb_protocol::frame::Compressed;
use rweb_protocol::frame::StreamFlags;
use rweb_protocol::http::{DataKind, RequestMode};
use rweb_protocol::page::PageParam;
use rweb_protocol::payload::{
    CodeBundle, GuestBytes, GuestModule as GuestOffer, ModuleManifest, RouteHeader,
};
use rweb_protocol::{Capability, RoutePattern, SymbolHash};

use crate::arena::{self, MemoryUse, Pressure};
use crate::bridge::{PageId, RpcHost, TabBackend, TabContext, TabId};
use crate::cache::{CacheStats, SymbolCache};
use crate::caps::{CapError, CapabilityHandle};
use crate::diag::Diagnostic;
use crate::program::{PageEntry, Program, sdk_modules};
use crate::transport::{
    LoadError, LocalFuture, StreamItem, TransferStats, fetch_symbols, open_page,
};

/// A navigation's id: the latest one is the only one whose events count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NavId(pub u64);

/// Why a page is not showing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabError {
    /// The network, the server or the stream failed.
    Load(Diagnostic),
    /// The server said the page failed (a status and its message).
    Server {
        /// The status.
        status: u16,
        /// The message.
        message: String,
    },
    /// The code did not compile, or the page cannot be called.
    Compile(Vec<Diagnostic>),
    /// The props do not decode, or a route value does not convert.
    Props(Diagnostic),
    /// The page asked for a capability it was not granted.
    Capability(CapError),
    /// Rendering failed (an error in page code, or a limit).
    Render(Diagnostic),
    /// The tab went over its hard memory bound.
    OutOfMemory {
        /// What it held.
        used: usize,
        /// The bound.
        limit: usize,
    },
    /// The server answered the navigation with something other than a frame stream (an HTML
    /// page, say). Nothing of the body was read; what to do with the address is the
    /// embedder's.
    NotFrames {
        /// The URL that answered (after the redirects the fetcher followed).
        url: String,
        /// Its `Content-Type`, as sent.
        content_type: String,
    },
    /// The server redirected the navigation to another origin, which a tab does not follow:
    /// the embedder may (a browser opens the tab on that origin).
    Redirected {
        /// The URL that answered with the redirect.
        url: String,
        /// The status.
        status: u16,
        /// The `Location` header, as sent (it may be relative to `url`).
        location: String,
    },
    /// A runtime without an interpreter ([`crate::Runtime::without_interpreter`]) cannot run
    /// the interactive page the server sent: see [`NoGuest`].
    NoGuest(NoGuest),
}

/// Why a runtime without an interpreter cannot run an interactive page as a guest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoGuest {
    /// The server sent the page's code to interpret and offered no guest module for it.
    NotOffered,
    /// The server announced the page's guest module and sent no input for it, so it cannot
    /// start.
    NoInput,
    /// The server announced the page's guest module, and the runtime has no guest engine to
    /// run it on ([`crate::Runtime::with_guest_engine`]).
    NoEngine,
}

impl fmt::Display for NoGuest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotOffered => f.write_str(
                "the server offered no module for this page, only code to interpret, which this \
                 browser does not run",
            ),
            Self::NoInput => {
                f.write_str("the server announced the page's module without its input")
            }
            Self::NoEngine => f.write_str("this browser has no engine to run the page's module"),
        }
    }
}

impl fmt::Display for TabError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Load(d) => write!(f, "the page did not load: {d}"),
            Self::Server { status, message } => {
                write!(f, "the server failed ({status}): {message}")
            }
            Self::Compile(ds) => {
                write!(f, "the page's code does not compile")?;
                for d in ds {
                    write!(f, "\n{d}")?;
                }
                Ok(())
            }
            Self::Props(d) => write!(f, "the page's data does not decode: {d}"),
            Self::Capability(e) => write!(f, "{e}"),
            Self::Render(d) => write!(f, "the page failed: {d}"),
            Self::OutOfMemory { used, limit } => {
                write!(
                    f,
                    "the page uses {used} bytes, more than this tab's {limit}"
                )
            }
            Self::NotFrames { url, content_type } => write!(
                f,
                "the page did not load: {url}: the response is `{content_type}`, not a frame \
                 stream"
            ),
            Self::Redirected {
                url,
                status,
                location,
            } => write!(
                f,
                "the page did not load: {url} redirects ({status}) to `{location}`, another \
                 origin"
            ),
            Self::NoGuest(why) => write!(f, "the page cannot run: {why}"),
        }
    }
}

impl std::error::Error for TabError {}

/// Code compiled for a navigation, waiting for its props.
pub struct Staged {
    path: String,
    header: RouteHeader,
    program: Program,
    entry: PageEntry,
    engine: HotEngine,
    cache: CacheStats,
}

impl fmt::Debug for Staged {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Staged")
            .field("path", &self.path)
            .field("entry", &self.entry.function)
            .finish_non_exhaustive()
    }
}

/// Where a tab is. See the module documentation; [`TabInstance::apply`] is the only place it
/// changes.
#[derive(Debug)]
pub enum TabState {
    /// Nothing loaded yet.
    Idle,
    /// A navigation's request is out; no route header yet.
    Fetching {
        /// The navigation.
        nav: NavId,
        /// The path requested.
        path: String,
        /// The last good page, shown meanwhile.
        last_good: Option<PageId>,
    },
    /// The route header is in; code is being assembled, fetched and compiled.
    Compiling {
        /// The navigation.
        nav: NavId,
        /// The path requested.
        path: String,
        /// The last good page, shown meanwhile.
        last_good: Option<PageId>,
    },
    /// The code compiled; the props are still on their way.
    AwaitingProps {
        /// The navigation.
        nav: NavId,
        /// The compiled code.
        staged: Box<Staged>,
        /// The last good page, shown meanwhile.
        last_good: Option<PageId>,
    },
    /// A page-data stream's route header is in: the page's data (its document or scene) is
    /// on its way, and no code comes for it.
    AwaitingData {
        /// The navigation.
        nav: NavId,
        /// The path requested.
        path: String,
        /// The last good page, shown meanwhile.
        last_good: Option<PageId>,
    },
    /// A page whose stream announced a guest module, held for the embedder that runs it: its
    /// code is not compiled, or kept, while the guest shows the page; the tab's own part of
    /// the page ends here. Only for an embedder that runs guests
    /// ([`crate::Runtime::with_guest_engine`]), and only when the stream also sent the
    /// module's input.
    Held {
        /// The id the page has.
        page: PageId,
        /// What the stream brought.
        held: Box<HeldPage>,
        /// The last page that rendered.
        last_good: Option<PageId>,
    },
    /// A page is loaded and can render.
    Ready {
        /// The page.
        page: PageId,
        /// The last page that rendered (this one once it has).
        last_good: Option<PageId>,
    },
    /// A render pass is running.
    Rendering {
        /// The page.
        page: PageId,
        /// The last page that rendered.
        last_good: Option<PageId>,
    },
    /// New code from a server update is being installed into the page.
    Upgrading {
        /// The page.
        page: PageId,
        /// The last page that rendered.
        last_good: Option<PageId>,
    },
    /// The latest load, render or upgrade failed.
    Failed {
        /// Why.
        error: TabError,
        /// The page shown with a banner, if any; otherwise an error page.
        last_good: Option<PageId>,
    },
    /// Closed: every event is dropped.
    Closed,
}

impl TabState {
    /// The state's name, for tests and logs.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Fetching { .. } => "fetching",
            Self::Compiling { .. } => "compiling",
            Self::AwaitingProps { .. } => "awaiting-props",
            Self::AwaitingData { .. } => "awaiting-data",
            Self::Held { .. } => "held",
            Self::Ready { .. } => "ready",
            Self::Rendering { .. } => "rendering",
            Self::Upgrading { .. } => "upgrading",
            Self::Failed { .. } => "failed",
            Self::Closed => "closed",
        }
    }

    /// The navigation in flight, if any.
    pub fn nav(&self) -> Option<NavId> {
        match self {
            Self::Fetching { nav, .. }
            | Self::Compiling { nav, .. }
            | Self::AwaitingProps { nav, .. }
            | Self::AwaitingData { nav, .. } => Some(*nav),
            _ => None,
        }
    }

    /// The page the view shows: the loaded page when there is one, else the last good one.
    pub fn shown(&self) -> Option<PageId> {
        match self {
            Self::Ready { page, .. }
            | Self::Rendering { page, .. }
            | Self::Upgrading { page, .. } => Some(*page),
            Self::Fetching { last_good, .. }
            | Self::Compiling { last_good, .. }
            | Self::AwaitingProps { last_good, .. }
            | Self::AwaitingData { last_good, .. }
            | Self::Failed { last_good, .. } => *last_good,
            // The guest shows it, not the tab.
            Self::Held { .. } | Self::Idle | Self::Closed => None,
        }
    }

    fn last_good(&self) -> Option<PageId> {
        match self {
            Self::Ready { last_good, .. }
            | Self::Rendering { last_good, .. }
            | Self::Upgrading { last_good, .. }
            | Self::Fetching { last_good, .. }
            | Self::Compiling { last_good, .. }
            | Self::AwaitingProps { last_good, .. }
            | Self::AwaitingData { last_good, .. }
            | Self::Held { last_good, .. }
            | Self::Failed { last_good, .. } => *last_good,
            Self::Idle | Self::Closed => None,
        }
    }
}

/// What a held page's stream brought for its guest ([`TabState::Held`]): the guest module
/// with its input, and the page's first frame. Neither its code nor its props are kept.
#[derive(Clone, Debug)]
pub struct HeldPage {
    /// The path it was loaded from (where the fetcher's redirects ended).
    pub path: String,
    /// Its route header.
    pub header: RouteHeader,
    /// Its route values.
    pub route: Vec<(String, String)>,
    /// The guest module the stream announced.
    pub module: GuestOffer,
    /// The module's input for the page.
    pub input: Vec<u8>,
    /// The page's first frame, if the stream sent one (its id is the page's).
    pub frame: Option<FirstFrame>,
}

/// A page's first frame, rendered by the server (`FIRST_FRAME_ZSTD`): what an embedder that
/// runs guests may draw until the page's own producer takes over. The tab never applies it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirstFrame {
    /// The id the page gets when it is held.
    pub page: PageId,
    /// The view snapshot batch's bytes, as the server sent them (not checked yet).
    pub bytes: Rc<[u8]>,
}

/// What a navigation's stream brought ahead of its props for an embedder that runs guests:
/// the guest module it announced, then the page's first frame once that arrived, and the
/// module's bytes when the stream carries them (after the props).
#[derive(Debug)]
struct Ahead {
    nav: NavId,
    module: GuestOffer,
    frame: Option<FirstFrame>,
    bytes: StreamedBytes,
}

/// Where the bytes of the module a navigation's stream announced are, as far as the stream
/// goes: they arrive once, are handed out once ([`TabHandle::streamed_module`]), and a stream
/// that ends without them says so, so whoever waits for them stops waiting. Moved only by
/// [`TabInstance::move_bytes`].
#[derive(Debug)]
enum StreamedBytes {
    /// The announcement said they are at the module's address: the stream carries none.
    NotPromised,
    /// The announcement said they follow, and they have not arrived yet.
    Expected,
    /// They arrived, as the stream carried them (not checked yet).
    Arrived(Compressed),
    /// They were handed out.
    Taken,
    /// The stream ended, failed or was dropped before they arrived.
    Gone,
}

/// What moves a navigation's [`StreamedBytes`].
#[derive(Debug)]
enum BytesMove {
    /// The stream's `GUEST_BYTES_ZSTD` arrived.
    Arrive(Compressed),
    /// The stream is over without them.
    End,
    /// Whoever waits for them takes them.
    Take,
}

/// What moves a tab. Load events carry their navigation's id.
#[derive(Debug)]
pub enum TabEvent {
    /// A navigation starts (a link, back or forward to a page that was trimmed, a reload).
    Navigate {
        /// Its id.
        nav: NavId,
        /// The path.
        path: String,
    },
    /// The route header arrived.
    Header {
        /// The navigation.
        nav: NavId,
    },
    /// The code compiled.
    Compiled {
        /// The navigation.
        nav: NavId,
        /// The compiled code.
        staged: Box<Staged>,
    },
    /// The props decoded (or the page takes none): the staged code becomes a loaded page.
    PropsReady {
        /// The navigation.
        nav: NavId,
        /// The id the page gets (reserved with [`TabInstance::reserve_page`], so its
        /// capability grants could name it).
        page: PageId,
        /// The decoded props, if the page takes any.
        props: Option<HotVal>,
        /// The route values.
        route: Vec<(String, String)>,
        /// The capabilities granted to the page.
        caps: Vec<CapabilityHandle>,
        /// The guest module the stream announced for the page, if any.
        guest: Option<GuestOffer>,
    },
    /// A page-data stream's route header arrived: the page comes as its data.
    DataHeader {
        /// The navigation.
        nav: NavId,
    },
    /// The page's data arrived and decoded: it becomes the tab's page.
    DataReady {
        /// The navigation.
        nav: NavId,
        /// The id the page gets.
        page: PageId,
        /// The page.
        data: Box<DataPage>,
    },
    /// The props arrived for a page whose guest module the embedder runs: the page is held,
    /// its code not compiled.
    Held {
        /// The navigation.
        nav: NavId,
        /// The id the page gets.
        page: PageId,
        /// What the stream brought.
        held: Box<HeldPage>,
    },
    /// The navigation failed.
    LoadFailed {
        /// The navigation.
        nav: NavId,
        /// Why.
        error: TabError,
    },
    /// Back or forward to a page the tab still holds.
    Restore {
        /// The navigation.
        nav: NavId,
        /// The page.
        page: PageId,
    },
    /// The navigation in flight is abandoned.
    Cancel,
    /// The navigation that failed with an answer that is not the tab's to show (see
    /// [`TabHandle::withdraw`]) is withdrawn.
    Withdraw,
    /// A render pass starts.
    RenderStarted,
    /// A render pass ended.
    RenderFinished(Result<(), TabError>),
    /// An upgrade of `page` starts.
    UpgradeStarted {
        /// The page.
        page: PageId,
    },
    /// The upgrade ended.
    UpgradeFinished(Result<(), TabError>),
    /// Code edited in the browser was installed into `page`, the tab's current page (see
    /// [`TabHandle::edit_locally`]): it shows that page again.
    LocalEdit {
        /// The page.
        page: PageId,
    },
    /// The tab is over its hard memory bound.
    OutOfMemory(TabError),
    /// The tab closes.
    Close,
}

/// Whether [`TabInstance::apply`] took an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    /// It moved the tab.
    Yes,
    /// It was dropped: from an older navigation, or not valid in the current state.
    Dropped,
}

/// A notice the view shows once: something the user should know that is not a failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// The server was updated during a call to a function that is not idempotent; the page
    /// runs the new code, and the call was not repeated.
    UpdatedNotRetried {
        /// The function.
        function: String,
    },
    /// The server was updated and the page now runs the new code.
    Updated,
    /// Keyed state could not follow a type change and was reset (see the diagnostic).
    StateReset(Diagnostic),
}

/// A loaded page: its code on its own engine, its props, and its capabilities.
pub struct LoadedPage {
    /// The path it was loaded from.
    pub path: String,
    /// The route header it was loaded with (updated by upgrades).
    pub header: RouteHeader,
    /// Its code.
    pub program: Program,
    /// Its function.
    pub entry: PageEntry,
    /// The engine its code runs on.
    pub engine: HotEngine,
    /// Its decoded props, if it takes any.
    pub props: Option<HotVal>,
    /// Its route values.
    pub route: Vec<(String, String)>,
    /// The capabilities it asked for and was granted.
    pub caps: Vec<CapabilityHandle>,
    /// Where the navigation that loaded it found its code items (not changed by upgrades).
    pub cache: CacheStats,
    /// Whether it runs code edited in this browser ([`TabHandle::edit_locally`]) rather than
    /// the server's: until it is loaded again (a reload is a new page) or a server update
    /// replaces its code.
    pub locally_modified: bool,
    /// The guest module its frame stream announced (`GUEST_MODULE`). The tab never runs it: a
    /// page whose module the embedder runs is held ([`TabState::Held`]) instead, so a loaded
    /// page with one is a page whose module was not run (guests are off, the stream sent no
    /// input, or the guest could not run and the held page was compiled).
    pub guest: Option<GuestOffer>,
}

impl fmt::Debug for LoadedPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoadedPage")
            .field("path", &self.path)
            .field("entry", &self.entry.function)
            .finish_non_exhaustive()
    }
}

impl LoadedPage {
    fn bytes(&self) -> usize {
        self.program.bytes() + self.props.as_ref().map_or(0, arena::value_bytes)
    }
}

/// A page drawn from its data: the document or scene a document or scene page rendered on the
/// server, kept as it came. It has no code, engine, capability or task.
#[derive(Clone, Debug, PartialEq)]
pub struct DataPage {
    /// The path it was loaded from.
    pub path: String,
    /// The route header it came with (no modules).
    pub header: RouteHeader,
    /// What the page rendered.
    pub data: PageData,
    /// The data's encoded size, which the tab's memory account counts for it.
    pub bytes: usize,
}

/// A page the tab holds: loaded with its code, or drawn from its data.
#[derive(Debug)]
enum TabPage {
    Code(Box<LoadedPage>),
    Data(DataPage),
}

impl TabPage {
    fn path(&self) -> &str {
        match self {
            Self::Code(p) => &p.path,
            Self::Data(p) => &p.path,
        }
    }

    fn bytes(&self) -> usize {
        match self {
            Self::Code(p) => p.bytes(),
            Self::Data(p) => p.bytes,
        }
    }

    fn code(&self) -> Option<&LoadedPage> {
        match self {
            Self::Code(p) => Some(&**p),
            Self::Data(_) => None,
        }
    }

    fn code_mut(&mut self) -> Option<&mut LoadedPage> {
        match self {
            Self::Code(p) => Some(&mut **p),
            Self::Data(_) => None,
        }
    }
}

/// What a page renders to.
pub enum PageOutput<E> {
    /// A document (the SDK value the page built).
    Document(Document),
    /// A 3D scene description.
    Scene(Box<Scene3dDesc>),
    /// A backend element.
    Element(E),
}

impl<E> fmt::Debug for PageOutput<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Document(d) => f.debug_tuple("Document").field(d).finish(),
            Self::Scene(s) => f.debug_tuple("Scene").field(s).finish(),
            Self::Element(_) => f.write_str("Element(..)"),
        }
    }
}

/// What the tab shows.
#[derive(Debug)]
pub enum View<E> {
    /// Nothing loaded yet.
    Blank,
    /// A page, with a banner when a later load, render or upgrade failed.
    Page {
        /// The page.
        page: PageId,
        /// What it rendered to.
        output: PageOutput<E>,
        /// The failure to show above it.
        banner: Option<TabError>,
    },
    /// No page can show: why.
    Error(TabError),
}

/// The most handler and task failures a tab keeps for [`TabInstance::take_page_errors`].
pub const MAX_PAGE_ERRORS: usize = 64;

/// One history entry: a path, and its page while the tab keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryEntry {
    /// The path.
    pub path: String,
    /// The page, until trimming drops it (then back and forward load it again).
    pub page: Option<PageId>,
}

/// A task a page spawned.
pub struct QueuedTask<B: TabBackend> {
    /// The page whose code spawned it.
    pub page: PageId,
    /// The task.
    pub task: HotTask<B>,
}

/// Tasks a page spawned that wait for the embedder to drive them. The bounds on tasks are the
/// engine's, checked where a task is made: at most [`hot_ui::EvalLimits::max_live_tasks`] of one
/// page alive at once, and at most [`hot_ui::EvalLimits::max_task_chain`] tasks spawned one from
/// another without waiting for the host (see [`crate::RuntimeLimits::eval`]).
pub struct TaskQueue<B: TabBackend> {
    /// Tasks not started yet.
    pub spawned: Vec<QueuedTask<B>>,
    /// Tasks alive (spawned and not ended).
    pub live: usize,
    /// While a task step runs: its page, which the tasks it spawns belong to.
    pub running: Option<PageId>,
    /// The page whose run spawns (outside task steps).
    pub page: Option<PageId>,
}

impl<B: TabBackend> Default for TaskQueue<B> {
    fn default() -> Self {
        Self {
            spawned: Vec::new(),
            live: 0,
            running: None,
            page: None,
        }
    }
}

impl<B: TabBackend> TaskQueue<B> {
    /// Queues a task `cx.spawn(..)` made, for the page that is running.
    pub fn push(&mut self, task: HotTask<B>) -> Result<(), String> {
        let page = match self.running {
            Some(page) => page,
            None => self.page.ok_or("no page is running")?,
        };
        self.live += 1;
        self.spawned.push(QueuedTask { page, task });
        Ok(())
    }
}

/// One tab. Held in a [`TabHandle`]; see the module documentation.
pub struct TabInstance<B: TabBackend> {
    ctx: Rc<TabContext>,
    backend: B,
    cache: Rc<RefCell<SymbolCache>>,
    state: TabState,
    next_nav: u64,
    next_page: u64,
    pages: BTreeMap<PageId, TabPage>,
    history: Vec<HistoryEntry>,
    cursor: Option<usize>,
    pending_target: Option<HistoryTarget>,
    notices: Vec<Notice>,
    page_errors: Vec<Diagnostic>,
    waiters: Vec<Waker>,
    trimmed: usize,
    /// What the stream of a navigation brought ahead of its props: the guest module it
    /// announced, as soon as it arrived, and the page's first frame (read through
    /// [`TabInstance::announced_module`] and [`TabInstance::first_frame`]).
    ahead: Option<Ahead>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HistoryTarget {
    Push,
    Replace,
    At(usize),
}

impl<B: TabBackend> fmt::Debug for TabInstance<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TabInstance")
            .field("tab", &self.ctx.tab)
            .field("state", &self.state.name())
            .field("history", &self.history)
            .finish_non_exhaustive()
    }
}

impl<B: TabBackend> TabInstance<B> {
    /// The tab's id.
    pub fn id(&self) -> TabId {
        self.ctx.tab
    }

    /// Its context (origin, grants, counters).
    pub fn context(&self) -> &Rc<TabContext> {
        &self.ctx
    }

    /// The backend it renders with.
    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// Its state.
    pub fn state(&self) -> &TabState {
        &self.state
    }

    /// The guest module the navigation in flight announced, if its stream has announced one
    /// (it is the stream's first frame, so it is known before the code and the props).
    pub fn announced_module(&self) -> Option<&GuestOffer> {
        let nav = self.state.nav()?;
        self.ahead
            .as_ref()
            .filter(|a| a.nav == nav)
            .map(|a| &a.module)
    }

    /// The first frame of the page the navigation in flight loads (once its stream sent one),
    /// or of the page the tab holds.
    pub fn first_frame(&self) -> Option<&FirstFrame> {
        if let TabState::Held { held, .. } = &self.state {
            return held.frame.as_ref();
        }
        let nav = self.state.nav()?;
        self.ahead
            .as_ref()
            .filter(|a| a.nav == nav)
            .and_then(|a| a.frame.as_ref())
    }

    /// Notes that navigation `nav`'s stream announced `module` (dropped for one no longer in
    /// flight), and wakes whoever waits on the tab.
    fn announce(&mut self, nav: NavId, module: GuestOffer) {
        if !self.is_current(nav) {
            return;
        }
        let bytes = match module.bytes {
            GuestBytes::Stream => StreamedBytes::Expected,
            GuestBytes::Address => StreamedBytes::NotPromised,
        };
        self.ahead = Some(Ahead {
            nav,
            module,
            frame: None,
            bytes,
        });
        for w in self.waiters.drain(..) {
            w.wake();
        }
    }

    /// Moves the module bytes of navigation `nav`'s stream by `mv`: the one place they move.
    /// Only that navigation's record moves (a newer navigation's announcement replaced it, so
    /// an older stream's bytes never land on a newer one's), and only forward: bytes arrive
    /// only where they are expected, end only what still waits, and are taken once. Returns
    /// the bytes taken; wakes whoever waits on the tab when something moved.
    fn move_bytes(&mut self, nav: NavId, mv: BytesMove) -> Option<Compressed> {
        let ahead = self.ahead.as_mut().filter(|a| a.nav == nav)?;
        let (next, taken) = match (std::mem::replace(&mut ahead.bytes, StreamedBytes::Gone), mv) {
            (StreamedBytes::Expected, BytesMove::Arrive(c)) => (StreamedBytes::Arrived(c), None),
            (StreamedBytes::Expected, BytesMove::End) => (StreamedBytes::Gone, None),
            (StreamedBytes::Arrived(c), BytesMove::Take) => (StreamedBytes::Taken, Some(c)),
            (state, _) => {
                ahead.bytes = state;
                return None;
            }
        };
        ahead.bytes = next;
        for w in self.waiters.drain(..) {
            w.wake();
        }
        taken
    }

    /// Whether navigation `nav` is still the newest one the tab began, and the tab is open:
    /// the guard of what a stream does after its page was held.
    fn is_newest(&self, nav: NavId) -> bool {
        self.next_nav == nav.0 && !matches!(self.state, TabState::Closed)
    }

    /// Notes that navigation `nav`'s stream sent the page's first frame, `bytes`: the page's
    /// id is reserved now, so the frame and the page it becomes are one. Dropped for a
    /// navigation no longer in flight, one that announced no module, or a second frame.
    fn frame(&mut self, nav: NavId, bytes: Vec<u8>) {
        if !self.is_current(nav)
            || !self
                .ahead
                .as_ref()
                .is_some_and(|a| a.nav == nav && a.frame.is_none())
        {
            return;
        }
        let page = self.reserve_page();
        if let Some(a) = self.ahead.as_mut() {
            a.frame = Some(FirstFrame {
                page,
                bytes: bytes.into(),
            });
        }
        for w in self.waiters.drain(..) {
            w.wake();
        }
    }

    /// A page loaded with its code (`None` for one drawn from data: see
    /// [`TabInstance::data_page`]).
    pub fn page(&self, id: PageId) -> Option<&LoadedPage> {
        self.pages.get(&id).and_then(TabPage::code)
    }

    /// A page loaded with its code, to change.
    pub fn page_mut(&mut self, id: PageId) -> Option<&mut LoadedPage> {
        self.pages.get_mut(&id).and_then(TabPage::code_mut)
    }

    /// A page drawn from its data (`None` for one loaded with its code).
    pub fn data_page(&self, id: PageId) -> Option<&DataPage> {
        match self.pages.get(&id) {
            Some(TabPage::Data(p)) => Some(p),
            _ => None,
        }
    }

    /// The path a page the tab holds was loaded from.
    fn page_path(&self, id: PageId) -> Option<&str> {
        self.pages.get(&id).map(TabPage::path)
    }

    /// The pages the tab holds.
    pub fn page_ids(&self) -> Vec<PageId> {
        self.pages.keys().copied().collect()
    }

    /// The history and the index of the current entry.
    pub fn history(&self) -> (&[HistoryEntry], Option<usize>) {
        (&self.history, self.cursor)
    }

    /// The page of the current history entry, while the tab holds it: the page the last
    /// navigation that loaded (or back and forward) settled on, even when the tab shows an
    /// error or an older page with a banner.
    pub fn current_page(&self) -> Option<PageId> {
        let page = self.history.get(self.cursor?)?.page?;
        self.pages.contains_key(&page).then_some(page)
    }

    /// Notices not yet taken.
    pub fn take_notices(&mut self) -> Vec<Notice> {
        std::mem::take(&mut self.notices)
    }

    /// How many times trimming dropped pages from history.
    pub fn trim_count(&self) -> usize {
        self.trimmed
    }

    /// The origin's symbol cache.
    pub fn cache(&self) -> &Rc<RefCell<SymbolCache>> {
        &self.cache
    }

    /// The tab's memory use, computed from what it holds.
    pub fn memory(&self) -> MemoryUse {
        let shown = self.state.shown();
        let mut used = MemoryUse {
            cache: self.cache.borrow().bytes(),
            gpu: usize::try_from(self.ctx.gpu.bytes()).unwrap_or(usize::MAX),
            ahead: self.ctx.shared.ahead.borrow().held(Some(self.ctx.tab)).1,
            ..Default::default()
        };
        if let TabState::AwaitingProps { staged, .. } = &self.state {
            used.code += staged.program.bytes();
        }
        for (id, page) in &self.pages {
            match page {
                TabPage::Code(page) if Some(*id) == shown => {
                    used.code += page.program.bytes();
                    used.props += page.props.as_ref().map_or(0, arena::value_bytes);
                }
                // A page drawn from data holds its data, as a code page holds its props.
                TabPage::Data(page) if Some(*id) == shown => used.props += page.bytes,
                page => used.history += page.bytes(),
            }
        }
        used
    }

    /// The transition function: the only place the state changes. Events from a navigation
    /// other than the one in flight, and events the current state does not take, are dropped.
    pub fn apply(&mut self, event: TabEvent) -> Applied {
        use TabState as S;
        // Leaving the page shown (for another, or none) drops what was fetched ahead from it.
        let leaves = matches!(
            event,
            TabEvent::Navigate { .. } | TabEvent::Close | TabEvent::OutOfMemory(_)
        );
        let state = std::mem::replace(&mut self.state, S::Idle);
        let (next, applied) = match (state, event) {
            (S::Closed, _) => (S::Closed, Applied::Dropped),
            (_, TabEvent::Close) => {
                // No new GPU memory for this tab; what its view holds is released as it drops.
                self.ctx.gpu.close();
                // Its grants end with it, and its prompts go.
                self.ctx.shared.grants.borrow_mut().tab_closed(self.ctx.tab);
                self.pages.clear();
                self.history.clear();
                self.cursor = None;
                (S::Closed, Applied::Yes)
            }
            (s, TabEvent::Navigate { nav, path }) => {
                let last_good = s.last_good().or(s.shown());
                (
                    S::Fetching {
                        nav,
                        path,
                        last_good,
                    },
                    Applied::Yes,
                )
            }
            (
                S::Fetching {
                    nav,
                    path,
                    last_good,
                },
                TabEvent::Header { nav: n },
            ) if n == nav => (
                S::Compiling {
                    nav,
                    path,
                    last_good,
                },
                Applied::Yes,
            ),
            (
                S::Fetching {
                    nav,
                    path,
                    last_good,
                },
                TabEvent::DataHeader { nav: n },
            ) if n == nav => (
                S::AwaitingData {
                    nav,
                    path,
                    last_good,
                },
                Applied::Yes,
            ),
            (
                S::AwaitingData { nav, last_good, .. },
                TabEvent::DataReady {
                    nav: n,
                    page: id,
                    data,
                },
            ) if n == nav => {
                self.pages.insert(id, TabPage::Data(*data));
                self.record_history(id);
                (
                    S::Ready {
                        page: id,
                        last_good,
                    },
                    Applied::Yes,
                )
            }
            (S::Compiling { nav, last_good, .. }, TabEvent::Compiled { nav: n, staged })
                if n == nav =>
            {
                (
                    S::AwaitingProps {
                        nav,
                        staged,
                        last_good,
                    },
                    Applied::Yes,
                )
            }
            (
                S::AwaitingProps {
                    nav,
                    staged,
                    last_good,
                },
                TabEvent::PropsReady {
                    nav: n,
                    page: id,
                    props,
                    route,
                    caps,
                    guest,
                },
            ) if n == nav => {
                let Staged {
                    path,
                    header,
                    program,
                    entry,
                    engine,
                    cache,
                } = *staged;
                let page = self.keep_page(
                    id,
                    LoadedPage {
                        path,
                        header,
                        program,
                        entry,
                        engine,
                        props,
                        route,
                        caps,
                        cache,
                        locally_modified: false,
                        guest,
                    },
                );
                self.record_history(page);
                (S::Ready { page, last_good }, Applied::Yes)
            }
            (S::Compiling { nav, last_good, .. }, TabEvent::Held { nav: n, page, held })
                if n == nav =>
            {
                // An entry without a kept page: going back to it loads it again.
                self.record_history_entry(held.path.clone(), None);
                (
                    S::Held {
                        page,
                        held,
                        last_good,
                    },
                    Applied::Yes,
                )
            }
            (
                S::Fetching { nav, last_good, .. }
                | S::Compiling { nav, last_good, .. }
                | S::AwaitingProps { nav, last_good, .. }
                | S::AwaitingData { nav, last_good, .. },
                TabEvent::LoadFailed { nav: n, error },
            ) if n == nav => {
                self.pending_target = None;
                (S::Failed { error, last_good }, Applied::Yes)
            }
            (s, TabEvent::Restore { nav, page })
                if s.nav() == Some(nav) && self.pages.contains_key(&page) =>
            {
                let last_good = s.last_good();
                self.record_history(page);
                (S::Ready { page, last_good }, Applied::Yes)
            }
            (
                S::Fetching { last_good, .. }
                | S::Compiling { last_good, .. }
                | S::AwaitingProps { last_good, .. }
                | S::AwaitingData { last_good, .. },
                TabEvent::Cancel,
            ) => {
                self.pending_target = None;
                (
                    match last_good {
                        Some(page) if self.pages.contains_key(&page) => S::Ready {
                            page,
                            last_good: Some(page),
                        },
                        _ => S::Idle,
                    },
                    Applied::Yes,
                )
            }
            (
                S::Failed {
                    error: TabError::NotFrames { .. } | TabError::Redirected { .. },
                    last_good,
                },
                TabEvent::Withdraw,
            ) => (
                match last_good {
                    Some(page) if self.pages.contains_key(&page) => S::Ready {
                        page,
                        last_good: Some(page),
                    },
                    _ => S::Idle,
                },
                Applied::Yes,
            ),
            (S::Ready { page, last_good }, TabEvent::RenderStarted) => {
                (S::Rendering { page, last_good }, Applied::Yes)
            }
            (S::Rendering { page, .. }, TabEvent::RenderFinished(Ok(()))) => (
                S::Ready {
                    page,
                    last_good: Some(page),
                },
                Applied::Yes,
            ),
            (S::Rendering { page, last_good }, TabEvent::RenderFinished(Err(error))) => (
                S::Failed {
                    error,
                    last_good: last_good.filter(|p| *p != page && self.pages.contains_key(p)),
                },
                Applied::Yes,
            ),
            (S::Ready { page, last_good }, TabEvent::UpgradeStarted { page: p }) if p == page => (
                S::Upgrading {
                    page,
                    last_good: last_good_or(page, last_good),
                },
                Applied::Yes,
            ),
            // A failed page can be repaired by new code.
            (
                S::Failed {
                    last_good: Some(page),
                    ..
                },
                TabEvent::UpgradeStarted { page: p },
            ) if p == page => (
                S::Upgrading {
                    page,
                    last_good: Some(page),
                },
                Applied::Yes,
            ),
            (S::Upgrading { page, .. }, TabEvent::UpgradeFinished(Ok(()))) => {
                self.notices.push(Notice::Updated);
                (
                    S::Ready {
                        page,
                        last_good: Some(page),
                    },
                    Applied::Yes,
                )
            }
            (S::Upgrading { page, .. }, TabEvent::UpgradeFinished(Err(error))) => (
                S::Failed {
                    error,
                    last_good: Some(page),
                },
                Applied::Yes,
            ),
            (S::Ready { page, last_good }, TabEvent::LocalEdit { page: p }) if p == page => {
                (S::Ready { page, last_good }, Applied::Yes)
            }
            // An edit may repair the page that failed (its render, or a later load).
            (S::Failed { last_good, .. }, TabEvent::LocalEdit { page })
                if self.current_page() == Some(page) =>
            {
                (S::Ready { page, last_good }, Applied::Yes)
            }
            (_, TabEvent::OutOfMemory(error)) => {
                self.pages.clear();
                for e in &mut self.history {
                    e.page = None;
                }
                (
                    S::Failed {
                        error,
                        last_good: None,
                    },
                    Applied::Yes,
                )
            }
            (s, _) => (s, Applied::Dropped),
        };
        self.state = next;
        if applied == Applied::Yes {
            if leaves {
                self.ctx
                    .shared
                    .ahead_do(crate::ahead::AheadMove::Left(self.ctx.tab));
            }
            if !matches!(self.state, TabState::Closed) {
                // Prompts raised by a page the tab no longer shows are dropped.
                self.ctx
                    .shared
                    .grants
                    .borrow_mut()
                    .tab_shows(self.ctx.tab, self.state.shown());
            }
            self.drop_unreachable_pages();
            for w in self.waiters.drain(..) {
                w.wake();
            }
        }
        applied
    }

    fn record_history(&mut self, page: PageId) {
        let path = self.pages[&page].path().to_owned();
        self.record_history_entry(path, Some(page));
    }

    fn record_history_entry(&mut self, path: String, page: Option<PageId>) {
        match self.pending_target.take().unwrap_or(HistoryTarget::Push) {
            HistoryTarget::Push => {
                let keep = self.cursor.map_or(0, |c| c + 1);
                self.history.truncate(keep);
                self.history.push(HistoryEntry { path, page });
                let max = self.ctx.shared.limits.max_history.max(1);
                if self.history.len() > max {
                    let excess = self.history.len() - max;
                    self.history.drain(..excess);
                }
                self.cursor = Some(self.history.len() - 1);
            }
            HistoryTarget::Replace => match self.cursor {
                Some(c) => self.history[c] = HistoryEntry { path, page },
                None => {
                    self.history.push(HistoryEntry { path, page });
                    self.cursor = Some(0);
                }
            },
            HistoryTarget::At(i) if i < self.history.len() => {
                self.history[i] = HistoryEntry { path, page };
                self.cursor = Some(i);
            }
            HistoryTarget::At(_) => {}
        }
    }

    /// Pages that neither the state nor the history refers to are dropped (with their pins).
    fn drop_unreachable_pages(&mut self) {
        let mut keep: Vec<PageId> = self.history.iter().filter_map(|e| e.page).collect();
        keep.extend(self.state.shown());
        keep.extend(self.state.last_good());
        let gone: Vec<PageId> = self
            .pages
            .keys()
            .filter(|id| !keep.contains(id))
            .copied()
            .collect();
        for id in gone {
            if let Some(TabPage::Code(p)) = self.pages.remove(&id) {
                self.cache.borrow_mut().unpin(&p.program.items());
            }
        }
    }

    fn begin(&mut self, path: String, target: HistoryTarget) -> NavId {
        self.next_nav += 1;
        let nav = NavId(self.next_nav);
        self.pending_target = Some(target);
        self.apply(TabEvent::Navigate { nav, path });
        nav
    }

    fn is_current(&self, nav: NavId) -> bool {
        self.state.nav() == Some(nav)
    }

    /// A new page id, for the page a load is about to keep.
    pub fn reserve_page(&mut self) -> PageId {
        self.next_page += 1;
        PageId(self.next_page)
    }

    fn keep_page(&mut self, id: PageId, page: LoadedPage) -> PageId {
        self.cache.borrow_mut().pin(&page.program.items());
        self.pages.insert(id, TabPage::Code(Box::new(page)));
        id
    }

    /// Trims under soft pressure, and fails the page under hard pressure. Returns whether the
    /// page can stay.
    pub fn enforce_memory(&mut self) -> bool {
        let limits = self.ctx.shared.limits.memory;
        if arena::pressure(&self.memory(), &limits) == Pressure::Normal {
            return true;
        }
        // Soft: drop the answers fetched ahead (oldest first), then the pages kept for back
        // and forward, then cached items no page uses.
        let over = self.memory().total().saturating_sub(limits.soft_bytes);
        self.ctx.shared.ahead_do(crate::ahead::AheadMove::Trim {
            tab: self.ctx.tab,
            bytes: over,
        });
        if arena::pressure(&self.memory(), &limits) == Pressure::Normal {
            return true;
        }
        let shown = self.state.shown();
        let mut dropped = false;
        for e in &mut self.history {
            if e.page.is_some() && e.page != shown {
                e.page = None;
                dropped = true;
            }
        }
        if let TabState::Ready { last_good, .. } | TabState::Failed { last_good, .. } =
            &mut self.state
            && *last_good != shown
        {
            *last_good = None;
        }
        self.drop_unreachable_pages();
        if dropped {
            self.trimmed += 1;
        }
        if arena::pressure(&self.memory(), &limits) != Pressure::Normal {
            let budget = limits
                .soft_bytes
                .saturating_sub(self.memory().total() - self.cache.borrow().bytes());
            self.cache.borrow_mut().evict_to(budget);
        }
        let used = self.memory();
        if arena::pressure(&used, &limits) == Pressure::Hard {
            self.apply(TabEvent::OutOfMemory(TabError::OutOfMemory {
                used: used.total(),
                limit: limits.hard_bytes,
            }));
            return false;
        }
        true
    }

    /// Sets `page`'s engine bounds for its next run: the configured ones, with the heap
    /// bound lowered to what the tab's hard memory bound leaves.
    fn set_run_limits(&mut self, page: PageId) {
        let limits = self.ctx.shared.limits;
        let heap =
            arena::run_heap_bound(&self.memory(), &limits.memory, limits.eval.max_heap_bytes);
        if let Some(p) = self.page_mut(page) {
            p.engine.set_limits(limits.eval.with_max_heap_bytes(heap));
        }
    }

    /// Renders the page the tab shows. A failure of the loaded page moves the tab to
    /// [`TabState::Failed`] and shows the last good page with a banner (or an error page).
    pub fn render(
        &mut self,
        mut window: Option<&mut B::Window>,
        cx: &mut B::Cx,
    ) -> View<B::Element> {
        match &self.state {
            TabState::Ready { .. } => {}
            TabState::Failed { error, last_good } => {
                let error = error.clone();
                return match *last_good {
                    Some(page) => match self.run_page(page, window.as_deref_mut(), cx) {
                        Ok(output) => View::Page {
                            page,
                            output,
                            banner: Some(error),
                        },
                        Err(_) => View::Error(error),
                    },
                    None => View::Error(error),
                };
            }
            other => {
                return match other.shown() {
                    Some(page) => match self.run_page(page, window.as_deref_mut(), cx) {
                        Ok(output) => View::Page {
                            page,
                            output,
                            banner: None,
                        },
                        Err(e) => View::Error(e),
                    },
                    None => View::Blank,
                };
            }
        }
        let Some(page) = self.state.shown() else {
            return View::Blank;
        };
        self.apply(TabEvent::RenderStarted);
        let result = self.run_page(page, window.as_deref_mut(), cx);
        self.collect_state_resets(page);
        match result {
            Ok(output) => {
                self.apply(TabEvent::RenderFinished(Ok(())));
                View::Page {
                    page,
                    output,
                    banner: None,
                }
            }
            Err(error) => {
                self.apply(TabEvent::RenderFinished(Err(error.clone())));
                match self.state.shown() {
                    Some(old) => match self.run_page(old, window, cx) {
                        Ok(output) => View::Page {
                            page: old,
                            output,
                            banner: Some(error),
                        },
                        Err(_) => View::Error(error),
                    },
                    None => View::Error(error),
                }
            }
        }
    }

    /// Diagnostics hot-ui recorded since the last render: keyed state it reset becomes a
    /// notice; the failures of event handlers and tasks are kept for
    /// [`TabInstance::take_page_errors`].
    fn collect_state_resets(&mut self, page: PageId) {
        if let Some(p) = self.page(page) {
            for d in p.engine.take_callback_errors() {
                if d.message.starts_with("keyed state") {
                    self.notices
                        .push(Notice::StateReset(crate::diag::from_hot(&d)));
                } else {
                    self.page_errors.push(crate::diag::from_hot(&d));
                }
            }
            if self.page_errors.len() > MAX_PAGE_ERRORS {
                let excess = self.page_errors.len() - MAX_PAGE_ERRORS;
                self.page_errors.drain(..excess);
            }
        }
    }

    /// The failures of the shown page's event handlers and tasks, oldest first, collected at
    /// each render (at most [`MAX_PAGE_ERRORS`]; older ones go). A backend that runs handlers
    /// and tasks itself (GPUI) reports them only here; on the [`crate::tree`] backend they are
    /// also what `TreeTab::click` and `TreeTab::run_tasks` returned.
    pub fn take_page_errors(&mut self) -> Vec<Diagnostic> {
        std::mem::take(&mut self.page_errors)
    }

    /// Runs page `page`'s function into its output.
    pub fn run_page(
        &mut self,
        page: PageId,
        mut window: Option<&mut B::Window>,
        cx: &mut B::Cx,
    ) -> Result<PageOutput<B::Element>, TabError> {
        let args = {
            let p = match self.pages.get(&page) {
                Some(TabPage::Code(p)) => p,
                // A page drawn from data shows its data as it came: no code runs.
                Some(TabPage::Data(p)) => {
                    return Ok(match &p.data {
                        PageData::Document(d) => PageOutput::Document(d.clone()),
                        PageData::Scene(s) => PageOutput::Scene(s.clone()),
                    });
                }
                None => {
                    return Err(TabError::Render(Diagnostic::general(
                        "tab",
                        "the page is no longer held",
                    )));
                }
            };
            page_args(p, &self.ctx).map_err(|e| match e {
                ArgError::Cap(c) => TabError::Capability(c),
                ArgError::Props(d) => TabError::Props(d),
            })?
        };
        self.set_run_limits(page);
        self.ctx.page.set(Some(page));
        let Some(p) = self.page(page) else {
            return Err(TabError::Render(Diagnostic::general(
                "tab",
                "the page is no longer held",
            )));
        };
        let value = p.engine.call(
            &self.backend,
            &p.entry.module,
            &p.entry.function,
            args,
            None,
            window.as_deref_mut(),
            cx,
        );
        let value = value.map_err(|d| TabError::Render(crate::diag::from_hot(&d)))?;
        if let Some(h) = value.as_hot() {
            if let Some(doc) = h.downcast_opaque::<Document>() {
                return Ok(PageOutput::Document(doc.clone()));
            }
            if let Some(scene) = h.downcast_opaque::<Scene3dDesc>() {
                return Ok(PageOutput::Scene(Box::new(scene.clone())));
            }
        }
        if p.entry.renders_document {
            return Err(TabError::Render(Diagnostic::general(
                format!("{}.rs", p.entry.module),
                format!("`{}` did not return a `Document`", p.entry.function),
            )));
        }
        let mut ctx = Ctx {
            window,
            cx,
            backend: &self.backend,
        };
        self.backend
            .into_element(value, &mut ctx)
            .map(PageOutput::Element)
            .map_err(|m| TabError::Render(Diagnostic::general(format!("{}.rs", p.entry.module), m)))
    }
}

/// The route values of `path` under route `target` (none when it does not match).
fn route_values(target: &str, path: &str) -> Vec<(String, String)> {
    RoutePattern::parse(target)
        .ok()
        .and_then(|r| r.matches(path.split('?').next().unwrap_or("")))
        .map(|params| {
            params
                .iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect()
        })
        .unwrap_or_default()
}

fn last_good_or(page: PageId, last_good: Option<PageId>) -> Option<PageId> {
    last_good.or(Some(page))
}

enum ArgError {
    Cap(CapError),
    Props(Diagnostic),
}

/// The arguments of a page's function: route values, capability values, contexts and props.
fn page_args<B: TabBackend>(p: &LoadedPage, ctx: &TabContext) -> Result<Vec<RtVal<B>>, ArgError> {
    let mut args = Vec::with_capacity(p.entry.params.len());
    for param in &p.entry.params {
        args.push(match &param.kind {
            PageParam::Route(name) => {
                let text = p
                    .route
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, v)| v.as_str())
                    .unwrap_or("");
                RtVal::Data(route_value(text, &param.ty).map_err(|m| {
                    ArgError::Props(Diagnostic::general(
                        format!("{}.rs", p.entry.module),
                        format!("route value `{name}`: {m}"),
                    ))
                })?)
            }
            PageParam::Capability(cap) => {
                let handle = p
                    .caps
                    .iter()
                    .find(|h| h.capability() == *cap)
                    .ok_or(ArgError::Cap(CapError::Denied(*cap)))?;
                ctx.shared
                    .grants
                    .borrow()
                    .check(handle, *cap, &ctx.origin, ctx.tab)
                    .map_err(ArgError::Cap)?;
                RtVal::Data(HotVal::opaque(handle.clone()))
            }
            PageParam::Context(name) if name == "Window" => RtVal::Window,
            PageParam::Context(_) => RtVal::Cx,
            PageParam::Props { .. } => RtVal::Data(p.props.clone().unwrap_or(HotVal::Unit)),
        });
    }
    Ok(args)
}

/// A route value as the parameter's type.
fn route_value(text: &str, ty: &TypeHint) -> Result<HotVal, String> {
    Ok(match ty {
        TypeHint::Str => HotVal::str(text),
        TypeHint::Int { bits } => {
            let v: i64 = text
                .parse()
                .map_err(|_| format!("`{text}` is not an integer"))?;
            if (1..64).contains(bits) && !(-(1i64 << (bits - 1))..1i64 << (bits - 1)).contains(&v) {
                return Err(format!("`{text}` does not fit in an `i{bits}`"));
            }
            HotVal::Int(v)
        }
        TypeHint::UInt { bits } => {
            let v: u64 = text
                .parse()
                .map_err(|_| format!("`{text}` is not an unsigned integer"))?;
            if (1..64).contains(bits) && v >> bits != 0 {
                return Err(format!("`{text}` does not fit in a `u{bits}`"));
            }
            HotVal::from_u64(v)
        }
        TypeHint::Bool => HotVal::Bool(
            text.parse()
                .map_err(|_| format!("`{text}` is not a bool"))?,
        ),
        TypeHint::Float { .. } => HotVal::Float(
            text.parse()
                .map_err(|_| format!("`{text}` is not a number"))?,
        ),
        other => {
            return Err(format!(
                "route values of type `{}` are not supported",
                other.display()
            ));
        }
    })
}

/// A shared handle to a tab: what an embedder holds. Loads run as futures on the embedder's
/// executor; the tab is borrowed only between awaits, so several navigations, calls and renders
/// can be in flight at once.
pub struct TabHandle<B: TabBackend>(Rc<TabCell<B>>);

impl<B: TabBackend> Clone for TabHandle<B> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<B: TabBackend> fmt::Debug for TabHandle<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.inner.borrow().fmt(f)
    }
}

/// The tab behind a [`TabHandle`].
pub struct TabCell<B: TabBackend> {
    inner: RefCell<TabInstance<B>>,
}

impl<B: TabBackend> TabHandle<B> {
    /// A new tab for `origin` (`http://host:port`), rendering with `backend`.
    pub(crate) fn new(ctx: Rc<TabContext>, backend: B, cache: Rc<RefCell<SymbolCache>>) -> Self {
        let cell = Rc::new(TabCell {
            inner: RefCell::new(TabInstance {
                ctx: ctx.clone(),
                backend,
                cache,
                state: TabState::Idle,
                next_nav: 0,
                next_page: 0,
                pages: BTreeMap::new(),
                history: Vec::new(),
                cursor: None,
                pending_target: None,
                notices: Vec::new(),
                page_errors: Vec::new(),
                waiters: Vec::new(),
                ahead: None,
                trimmed: 0,
            }),
        });
        let weak: Weak<dyn RpcHost> = Rc::downgrade(&(cell.clone() as Rc<dyn RpcHost>));
        *ctx.rpc.borrow_mut() = Some(weak);
        Self(cell)
    }

    /// The tab, borrowed. Do not hold the borrow across an `.await`.
    pub fn borrow(&self) -> std::cell::Ref<'_, TabInstance<B>> {
        self.0.inner.borrow()
    }

    /// The tab, borrowed mutably. Do not hold the borrow across an `.await`.
    pub fn borrow_mut(&self) -> std::cell::RefMut<'_, TabInstance<B>> {
        self.0.inner.borrow_mut()
    }

    /// The tab's context.
    pub fn context(&self) -> Rc<TabContext> {
        self.borrow().ctx.clone()
    }

    /// The name of the tab's state.
    pub fn state_name(&self) -> &'static str {
        self.borrow().state.name()
    }

    /// Resolves once `pred` holds for the tab's state (checked now and after each change).
    pub async fn wait_until(&self, pred: impl Fn(&TabState) -> bool) {
        std::future::poll_fn(|cx| {
            let mut tab = self.0.inner.borrow_mut();
            if pred(&tab.state) {
                std::task::Poll::Ready(())
            } else {
                tab.waiters.push(cx.waker().clone());
                std::task::Poll::Pending
            }
        })
        .await
    }

    /// Resolves with the guest module the navigation in flight announced, as soon as its stream
    /// does (before its code and props), or the module of the page the tab holds (the stream
    /// may have come at once, up to its props); or with `None` once it cannot announce one any
    /// more: its route header came without one, or no navigation is in flight and no page is
    /// held (it ended, failed, was overtaken, or the tab went back to a page it kept). An
    /// embedder that runs guests starts fetching and compiling the module then, while the rest
    /// of the stream arrives (the module's bytes, when they follow the props).
    pub async fn announced_module(&self) -> Option<GuestOffer> {
        std::future::poll_fn(|cx| {
            let mut tab = self.0.inner.borrow_mut();
            if let Some(m) = tab.announced_module() {
                return std::task::Poll::Ready(Some(m.clone()));
            }
            if let TabState::Held { held, .. } = &tab.state {
                return std::task::Poll::Ready(Some(held.module.clone()));
            }
            match tab.state {
                // The module comes first: once the header is in, none is coming.
                TabState::Fetching { .. } => {
                    tab.waiters.push(cx.waker().clone());
                    std::task::Poll::Pending
                }
                _ => std::task::Poll::Ready(None),
            }
        })
        .await
    }

    /// Resolves with the first frame of the page the navigation in flight loads, as soon as its
    /// stream sends one (before the page's input and props), or of the page the tab holds; or
    /// with `None` once none can come (no navigation is in flight and no page is held, or the
    /// held page came without one). An embedder that runs guests draws it until the guest (or,
    /// when the guest cannot run, the compiled page) takes over.
    ///
    /// It is about the navigation in flight when first polled: once that one is overtaken,
    /// it resolves with `None`, never with a newer navigation's frame.
    pub async fn first_frame(&self) -> Option<FirstFrame> {
        let mut about: Option<Option<NavId>> = None;
        std::future::poll_fn(|cx| {
            let mut tab = self.0.inner.borrow_mut();
            let Some(nav) = *about.get_or_insert(tab.state.nav()) else {
                return std::task::Poll::Ready(tab.first_frame().cloned());
            };
            let frame = tab
                .ahead
                .as_ref()
                .filter(|a| a.nav == nav)
                .and_then(|a| a.frame.clone());
            if frame.is_some() || !tab.is_current(nav) {
                return std::task::Poll::Ready(frame);
            }
            tab.waiters.push(cx.waker().clone());
            std::task::Poll::Pending
        })
        .await
    }

    /// Resolves with the bytes of guest module `module` that the stream of the newest
    /// navigation carries for it (`GUEST_BYTES_ZSTD`, after the props), as they came: still
    /// compressed and not checked (see [`crate::Runtime::accept_streamed_module`]). They are
    /// handed out once. Resolves with `None` when they cannot come: that navigation's stream
    /// did not announce `module`, or said the bytes are at its address, or ended, failed or was
    /// dropped without them, or a newer navigation began, or the tab closed.
    ///
    /// It is about the newest navigation when first polled: once that one is overtaken, it
    /// resolves with `None`, never with a newer navigation's bytes.
    pub async fn streamed_module(&self, module: &[u8; 32]) -> Option<Compressed> {
        let mut about: Option<Option<NavId>> = None;
        std::future::poll_fn(|cx| {
            let mut tab = self.0.inner.borrow_mut();
            let newest = NavId(tab.next_nav);
            let Some(nav) = *about.get_or_insert_with(|| {
                tab.ahead
                    .as_ref()
                    .filter(|a| a.nav == newest && &a.module.module == module)
                    .map(|a| a.nav)
            }) else {
                return std::task::Poll::Ready(None);
            };
            if !tab.is_newest(nav) {
                return std::task::Poll::Ready(None);
            }
            match tab
                .ahead
                .as_ref()
                .filter(|a| a.nav == nav)
                .map(|a| &a.bytes)
            {
                Some(StreamedBytes::Expected) => {
                    tab.waiters.push(cx.waker().clone());
                    std::task::Poll::Pending
                }
                Some(StreamedBytes::Arrived(_)) => {
                    std::task::Poll::Ready(tab.move_bytes(nav, BytesMove::Take))
                }
                _ => std::task::Poll::Ready(None),
            }
        })
        .await
    }

    /// Navigates to `path` (a new history entry), as a navigation the user or a page of the
    /// same site started. Resolves when this navigation has loaded, failed, or been overtaken
    /// by a newer one.
    pub async fn navigate(&self, path: &str) {
        self.navigate_as(path, SiteContext::SameSite).await;
    }

    /// Navigates to `path` (a new history entry) as a navigation started in cookie context
    /// `site`: [`SiteContext::CrossSiteNavigation`] when another site started it (a link or a
    /// redirect on another site's page), so the origin's `SameSite=Strict` cookies stay out.
    /// Resolves as [`TabHandle::navigate`] does.
    pub async fn navigate_as(&self, path: &str, site: SiteContext) {
        let nav = self
            .borrow_mut()
            .begin(path.to_owned(), HistoryTarget::Push);
        self.load(nav, path.to_owned(), site).await;
    }

    /// Starts the page at `path` (a new history entry) from props the embedder already has:
    /// the boot data of the page's HTML, which a wasm shell starts from. Only the code is
    /// requested (`X-Rweb-Mode: code`); the load goes through the same states and navigation
    /// guard as [`TabHandle::navigate`], and `props` are decoded against the page's props type
    /// exactly as a stream's props would be (props that do not decode are
    /// [`TabError::Props`]). Resolves when this navigation has loaded, failed, or been
    /// overtaken by a newer one.
    pub async fn open_with_props(&self, path: &str, props: Vec<u8>) {
        let nav = self
            .borrow_mut()
            .begin(path.to_owned(), HistoryTarget::Push);
        if let Err(error) = self
            .load_inner(nav, path, Some(&props), SiteContext::SameSite)
            .await
        {
            self.borrow_mut().apply(TabEvent::LoadFailed { nav, error });
        }
    }

    /// Loads the current entry again.
    pub async fn reload(&self) {
        let path = {
            let tab = self.borrow();
            match tab.cursor {
                Some(c) => tab.history[c].path.clone(),
                None => return,
            }
        };
        let nav = self
            .borrow_mut()
            .begin(path.clone(), HistoryTarget::Replace);
        self.load(nav, path, SiteContext::SameSite).await;
    }

    /// Goes back one entry. Returns whether there was one.
    pub async fn back(&self) -> bool {
        self.traverse(-1).await
    }

    /// Goes forward one entry. Returns whether there was one.
    pub async fn forward(&self) -> bool {
        self.traverse(1).await
    }

    async fn traverse(&self, delta: isize) -> bool {
        let (nav, path, page) = {
            let mut tab = self.borrow_mut();
            let Some(c) = tab.cursor else { return false };
            let i = c as isize + delta;
            if i < 0 || i as usize >= tab.history.len() {
                return false;
            }
            let entry = tab.history[i as usize].clone();
            let nav = tab.begin(entry.path.clone(), HistoryTarget::At(i as usize));
            (nav, entry.path, entry.page)
        };
        match page {
            Some(page) => {
                self.borrow_mut().apply(TabEvent::Restore { nav, page });
                self.settle();
            }
            None => self.load(nav, path, SiteContext::SameSite).await,
        }
        true
    }

    /// Abandons the navigation in flight, if any: its late events are dropped.
    pub fn cancel(&self) {
        self.borrow_mut().apply(TabEvent::Cancel);
        self.settle();
    }

    /// Withdraws the navigation that just failed because its answer is not the tab's to show
    /// ([`TabError::NotFrames`], [`TabError::Redirected`]) when the embedder took that answer
    /// elsewhere (opened it outside the browser): the tab shows its last good page again, or
    /// nothing. Any other state is left as it is. Returns whether it applied.
    pub fn withdraw(&self) -> bool {
        let applied = self.borrow_mut().apply(TabEvent::Withdraw) == Applied::Yes;
        self.settle();
        applied
    }

    /// Closes the tab: its pages, grants and prompts go, and its GPU account closes.
    pub fn close(&self) {
        self.borrow_mut().apply(TabEvent::Close);
        self.settle();
    }

    async fn load(&self, nav: NavId, path: String, site: SiteContext) {
        let loaded = self.load_inner(nav, &path, None, site).await;
        // However the load ended, module bytes its stream promised and did not bring are not
        // coming: whoever waits for them stops waiting.
        self.borrow_mut().move_bytes(nav, BytesMove::End);
        if let Err(error) = loaded {
            self.borrow_mut().apply(TabEvent::LoadFailed { nav, error });
        }
        self.settle();
    }

    /// Loads `path` for `nav` (a navigation started in cookie context `site`): the full
    /// stream, or with `inline_props` only the code (the props are those bytes). The page is
    /// kept under the path where the fetcher's redirects ended: its route values, its history
    /// entry and the base its links resolve against come from there.
    async fn load_inner(
        &self,
        nav: NavId,
        path: &str,
        inline_props: Option<&[u8]>,
        site: SiteContext,
    ) -> Result<(), TabError> {
        let (ctx, digest) = {
            let tab = self.borrow();
            let digest = tab.cache.borrow().digest();
            (tab.ctx.clone(), digest)
        };
        let shared = ctx.shared.clone();
        let limits = shared.limits;
        // A page is held only for an embedder that runs guests, and only from a full stream.
        let runs_guests = inline_props.is_none() && shared.runs_guests.get();
        // A runtime without an interpreter runs an interactive page only as a guest: the code
        // in its stream is dropped unread (a code-only request interprets what it asked for).
        let interprets = inline_props.is_some() || shared.interprets.get();
        // Such an embedder lists the origin's modules it holds, so a stream carries a page's
        // module only to one that lacks it.
        let held = runs_guests.then(|| shared.modules.borrow().held(&ctx.origin));
        let mut stream = open_page(
            &*shared.fetcher,
            &ctx.origin,
            path,
            &digest,
            if inline_props.is_some() {
                RequestMode::CodeOnly
            } else {
                RequestMode::Full
            },
            // A code-only request is for a page whose props the embedder has: its code.
            if inline_props.is_some() {
                rweb_protocol::http::DataKinds::NONE
            } else {
                shared.draws_data.get()
            },
            held.as_ref(),
            site,
            &limits,
            &ctx.stats,
        )
        .await
        .map_err(|e| match e {
            LoadError::NotFrames { url, content_type } => TabError::NotFrames { url, content_type },
            LoadError::Redirect {
                url,
                status,
                location,
            } => TabError::Redirected {
                url,
                status,
                location,
            },
            e => TabError::Load(Diagnostic::general(path, e.to_string())),
        })?;
        if !interprets {
            stream.drop_code();
        }
        // Where the redirects the fetcher followed ended (`open_page` checked the origin).
        let landed =
            crate::nav::parse_url(stream.url()).map_or_else(|_| path.to_owned(), |u| u.path);
        let path = landed.as_str();
        let load_err = |e: LoadError| TabError::Load(Diagnostic::general(path, e.to_string()));
        let mut header: Option<RouteHeader> = None;
        let mut bundle = CodeBundle::default();
        let mut guest: Option<GuestOffer> = None;
        let mut guest_input: Option<Vec<u8>> = None;
        // A page whose module the embedder runs is held, its code not compiled: the module
        // is announced first, so this is known when the header arrives.
        loop {
            let item = stream.next().await.map_err(load_err)?;
            if !self.borrow().is_current(nav) {
                return Ok(());
            }
            let compiled = matches!(self.borrow().state, TabState::AwaitingProps { .. });
            match item {
                Some(StreamItem::Header(h)) => {
                    if header.is_some() || h.entry.is_none() {
                        return Err(load_err(LoadError::Frames(
                            "the stream's route header is not a page's".into(),
                        )));
                    }
                    if stream.flags().contains(StreamFlags::PAGE_DATA) {
                        // The page comes as its data: no code to assemble or compile.
                        if inline_props.is_some() {
                            return Err(load_err(LoadError::Frames(
                                "page data in the answer to a code-only request".into(),
                            )));
                        }
                        header = Some(h);
                        self.borrow_mut().apply(TabEvent::DataHeader { nav });
                        continue;
                    }
                    if !interprets && !(runs_guests && guest.is_some()) {
                        // Announced first, so known by now: nothing of this page can run.
                        let why = match guest {
                            None => NoGuest::NotOffered,
                            Some(_) => NoGuest::NoEngine,
                        };
                        return Err(TabError::NoGuest(why));
                    }
                    header = Some(h);
                    self.borrow_mut().apply(TabEvent::Header { nav });
                    let holds = runs_guests && guest.is_some();
                    if !holds && !header.as_ref().is_some_and(RouteHeader::bundles_code) {
                        self.compile(
                            nav,
                            path,
                            header.as_ref().unwrap_or_else(|| unreachable!()),
                            &bundle,
                        )
                        .await?;
                    }
                }
                Some(StreamItem::Code(b)) => {
                    bundle = b;
                    let Some(h) = header.as_ref() else {
                        return Err(load_err(LoadError::Frames("code before the header".into())));
                    };
                    // The code is complete: compile it now, while the props are on their way.
                    // A page that will be held keeps it uncompiled, but its items still go
                    // into the cache (verified there), so the next request's digest lists
                    // them and the server does not send them again.
                    if runs_guests && guest.is_some() {
                        let tab = self.borrow();
                        let mut cache = tab.cache.borrow_mut();
                        for item in &bundle.items {
                            let _ = cache.insert(item.hash, &item.source);
                        }
                    } else {
                        self.compile(nav, path, h, &bundle).await?;
                    }
                }
                // Dropped as it came: a runtime without an interpreter keeps no code.
                Some(StreamItem::CodeDropped { .. }) => {}
                Some(StreamItem::DeferredCode(b)) => {
                    let tab = self.borrow();
                    let mut cache = tab.cache.borrow_mut();
                    for item in &b.items {
                        let _ = cache.insert(item.hash, &item.source);
                    }
                }
                Some(StreamItem::Props(_)) if inline_props.is_some() => {
                    return Err(load_err(LoadError::Frames(
                        "props in the answer to a code-only request".into(),
                    )));
                }
                Some(StreamItem::Props(bytes)) => {
                    let Some(h) = header.as_ref() else {
                        return Err(load_err(LoadError::Frames("props before the code".into())));
                    };
                    if runs_guests && let (Some(module), Some(input)) = (&guest, &guest_input) {
                        self.hold(nav, path, h, module.clone(), input)?;
                        if module.bytes == GuestBytes::Stream {
                            self.module_bytes(nav, &mut stream).await;
                        }
                        return Ok(());
                    }
                    if !interprets {
                        // Its module cannot start, and its code is not run here.
                        return Err(TabError::NoGuest(NoGuest::NoInput));
                    }
                    if runs_guests && guest.is_some() && !compiled {
                        // Announced without its input: the module cannot run, so the code
                        // the page was held for is compiled now.
                        self.compile(nav, path, h, &bundle).await?;
                        if !self.borrow().is_current(nav) {
                            return Ok(());
                        }
                    } else if !compiled {
                        return Err(load_err(LoadError::Frames("props before the code".into())));
                    }
                    return self.finish(nav, Some(&bytes), guest.take(), None);
                }
                Some(StreamItem::GuestModule(g)) => {
                    self.borrow_mut().announce(nav, g.clone());
                    guest = Some(g);
                }
                Some(StreamItem::GuestInput(i)) => guest_input = Some(i.input),
                // For an embedder that runs the page's guest, to draw until it takes over;
                // anyone else draws the page from its own code, as without the frame.
                Some(StreamItem::FirstFrame(bytes)) => {
                    if runs_guests && guest.is_some() {
                        self.borrow_mut().frame(nav, bytes);
                    }
                }
                Some(StreamItem::Data { data, bytes }) => {
                    let (Some(h), true) = (
                        header.take(),
                        matches!(self.borrow().state, TabState::AwaitingData { .. }),
                    ) else {
                        return Err(load_err(LoadError::Frames(
                            "page data in a stream that is not a page-data stream".into(),
                        )));
                    };
                    let mut tab = self.borrow_mut();
                    let page = tab.reserve_page();
                    tab.apply(TabEvent::DataReady {
                        nav,
                        page,
                        data: Box::new(DataPage {
                            path: path.to_owned(),
                            header: h,
                            data,
                            bytes,
                        }),
                    });
                    tab.enforce_memory();
                    return Ok(());
                }
                Some(StreamItem::Delta(_)) => {}
                // Only after the props of a held page, read there; the decoder refuses them
                // anywhere else.
                Some(StreamItem::GuestBytes(_)) => {}
                Some(StreamItem::ServerError(e)) => {
                    return Err(TabError::Server {
                        status: e.status,
                        message: e.message,
                    });
                }
                None => {
                    if compiled {
                        return self.finish(nav, inline_props, None, None);
                    }
                    return Err(load_err(LoadError::Frames(
                        "the stream ended before the code".into(),
                    )));
                }
            }
        }
    }

    /// Reads the rest of navigation `nav`'s stream after its page was held: the module's
    /// bytes, its last frame. They are noted for [`TabHandle::streamed_module`]; anything
    /// else (the stream ends, fails, or sends something else, a newer navigation begins, the
    /// tab closes) ends them, and the stream is dropped. The held page stays as it is either
    /// way: whoever runs the guest fetches the module from its address then.
    async fn module_bytes(&self, nav: NavId, stream: &mut crate::transport::PageStream) {
        let item = stream.next().await;
        let mut tab = self.borrow_mut();
        match item {
            Ok(Some(StreamItem::GuestBytes(c))) if tab.is_newest(nav) => {
                tab.move_bytes(nav, BytesMove::Arrive(c));
            }
            _ => {
                tab.move_bytes(nav, BytesMove::End);
            }
        }
    }

    /// Assembles, fetches what is missing, analyses and compiles the code of `header`.
    async fn compile(
        &self,
        nav: NavId,
        path: &str,
        header: &RouteHeader,
        bundle: &CodeBundle,
    ) -> Result<(), TabError> {
        let ctx = self.context();
        let (modules, cache_stats) = assemble(self, &ctx, &header.modules, bundle)
            .await
            .map_err(|e| TabError::Load(Diagnostic::general(path, e.to_string())))?;
        if !self.borrow().is_current(nav) {
            return Ok(());
        }
        let program = Program::analyze(modules).map_err(TabError::Compile)?;
        let engine = compile_engine(&program, &ctx).map_err(TabError::Compile)?;
        let entry = header.entry.as_ref().ok_or_else(|| {
            TabError::Load(Diagnostic::general(
                path,
                "the route header has no entry point",
            ))
        })?;
        let route = RoutePattern::parse(&header.target).map_err(|e| {
            TabError::Load(Diagnostic::general(
                path,
                format!("route `{}`: {e}", header.target),
            ))
        })?;
        let entry = program
            .entry(&entry.module, &entry.function, &route)
            .map_err(|d| TabError::Compile(vec![d]))?;
        let staged = Box::new(Staged {
            path: path.to_owned(),
            header: header.clone(),
            program,
            entry,
            engine,
            cache: cache_stats,
        });
        self.borrow_mut().apply(TabEvent::Compiled { nav, staged });
        Ok(())
    }

    /// Holds the page navigation `nav` loaded ([`TabState::Held`]) for its guest: the guest
    /// module and its input.
    fn hold(
        &self,
        nav: NavId,
        path: &str,
        header: &RouteHeader,
        module: GuestOffer,
        input: &[u8],
    ) -> Result<(), TabError> {
        let mut tab = self.borrow_mut();
        // The page the first frame showed keeps the frame's id.
        let frame = tab
            .ahead
            .as_ref()
            .filter(|a| a.nav == nav)
            .and_then(|a| a.frame.clone());
        let page = match &frame {
            Some(f) => f.page,
            None => tab.reserve_page(),
        };
        let route = route_values(&header.target, path);
        tab.apply(TabEvent::Held {
            nav,
            page,
            held: Box::new(HeldPage {
                path: path.to_owned(),
                header: header.clone(),
                route,
                module,
                input: input.to_vec(),
                frame,
            }),
        });
        tab.enforce_memory();
        Ok(())
    }

    /// Decodes the props for the staged code, and moves the tab to the loaded page (with the
    /// guest module the stream announced for it, if any), under id `page` or a new one.
    fn finish(
        &self,
        nav: NavId,
        props: Option<&[u8]>,
        guest: Option<GuestOffer>,
        page: Option<PageId>,
    ) -> Result<(), TabError> {
        let mut tab = self.borrow_mut();
        let ctx = tab.ctx.clone();
        let limits = ctx.shared.limits;
        // The id the page will have (an unused id when the event turns out stale is harmless).
        let page = page.unwrap_or_else(|| tab.reserve_page());
        let TabState::AwaitingProps { nav: n, staged, .. } = &tab.state else {
            return Ok(());
        };
        if *n != nav {
            return Ok(());
        }
        let entry = &staged.entry;
        let props_ty = entry.params.iter().find_map(|p| match p.kind {
            PageParam::Props { .. } => Some(p.ty.clone()),
            _ => None,
        });
        let props = match (props_ty, props) {
            (Some(ty), Some(bytes)) => Some(
                staged
                    .engine
                    .with_types(|reg| {
                        hot_ui::decode_postcard(
                            reg,
                            WireType::Hint {
                                module: &entry.module,
                                hint: &ty,
                            },
                            bytes,
                            &limits.wire,
                        )
                    })
                    .map_err(|e| {
                        TabError::Props(crate::diag::from_hot(&e.to_diagnostic(&entry.module)))
                    })?,
            ),
            (Some(_), None) => {
                return Err(TabError::Props(Diagnostic::general(
                    &staged.path,
                    "the stream ended without the page's props",
                )));
            }
            (None, _) => None,
        };
        let route = route_values(&staged.header.target, &staged.path);
        let mut caps = Vec::new();
        for cap in staged.header.capabilities.iter() {
            let id = ctx.shared.grants.borrow_mut().mint(
                &*ctx.shared.embedder,
                &ctx.origin,
                ctx.tab,
                Some(page),
                cap,
            );
            if let Ok(id) = id {
                caps.push(CapabilityHandle::new(cap, id, &ctx.origin));
            }
        }
        tab.apply(TabEvent::PropsReady {
            nav,
            page,
            props,
            route,
            caps,
            guest,
        });
        tab.enforce_memory();
        drop(tab);
        ctx.shared.grants_do(|_| ());
        Ok(())
    }

    /// Tells the embedder about prompts that changed while the tab was borrowed.
    fn settle(&self) {
        self.context().shared.grants_do(|_| ());
    }

    /// Revokes the tab's origin's grants of `cap`, in every tab (a convenience over
    /// [`crate::Runtime::revoke_grant`]).
    pub fn revoke(&self, cap: Capability) -> bool {
        let ctx = self.context();
        ctx.shared.grants_do(|g| g.revoke(&ctx.origin, cap))
    }

    /// Takes the navigations page code asked for (`Navigator.go`), resolved against the page
    /// that asked. Requests of a page the tab no longer shows are dropped: a task of a page
    /// the user left cannot move the tab. Refused targets are dropped too (page code got the
    /// refusal as its call's `Err` already).
    pub fn take_navigation_requests(&self) -> Vec<crate::nav::NavTarget> {
        let ctx = self.context();
        let requests: Vec<_> = ctx.navigation_requests.borrow_mut().drain(..).collect();
        let tab = self.borrow();
        let shown = tab.state.shown();
        requests
            .into_iter()
            .filter(|r| r.page.is_some() && r.page == shown)
            .filter_map(|r| {
                let path = tab.page_path(r.page?)?;
                crate::nav::resolve(&ctx.origin, path, &r.target).ok()
            })
            .collect()
    }

    /// Resolves a link of the page the tab shows (a document's `href`): a path on this origin
    /// to navigate the tab to, or another origin for the embedder.
    pub fn resolve_link(&self, href: &str) -> Result<crate::nav::NavTarget, crate::nav::NavError> {
        let ctx = self.context();
        let tab = self.borrow();
        let current = tab
            .state
            .shown()
            .and_then(|p| tab.page_path(p))
            .unwrap_or("/");
        crate::nav::resolve(&ctx.origin, current, href)
    }

    /// Starts fetching ahead the page a link of the page shown points to (`href`, resolved as
    /// [`TabHandle::resolve_link`] resolves it): see [`crate::ahead`]. Refused, with why, when
    /// fetching ahead is off or the runtime has no clock, when the tab shows no page or is
    /// loading one, when the link leaves the tab's origin or is to the page shown, and when a
    /// bound or the target's state says no. Otherwise the returned future makes the request
    /// (only when polled) and resolves to where the target ended; dropping it before that
    /// abandons the fetch. Nothing it does shows, runs, prompts or is stored but the held
    /// answer, in memory, until [`TabHandle::take_ahead`].
    pub fn fetch_ahead(
        &self,
        href: &str,
    ) -> Result<LocalFuture<crate::ahead::AheadPhase>, crate::ahead::NotFetched> {
        use crate::ahead::{AheadMove, AheadOutcome, NotFetched};
        let ctx = self.context();
        let shared = ctx.shared.clone();
        if !shared.fetch_ahead.get() {
            return Err(NotFetched::Off);
        }
        if shared.now().is_none() {
            return Err(NotFetched::NoClock);
        }
        let path = match self.resolve_link(href) {
            Ok(crate::nav::NavTarget::Path(path)) => path,
            Ok(crate::nav::NavTarget::External { .. }) => return Err(NotFetched::OtherOrigin),
            Err(e) => return Err(NotFetched::BadLink(e.to_string())),
        };
        {
            let tab = self.borrow();
            let TabState::Ready { page, .. } = tab.state else {
                return Err(NotFetched::NotShowing);
            };
            if tab.page_path(page) == Some(path.as_str()) {
                return Err(NotFetched::CurrentPage);
            }
        }
        let generation = shared.ahead.borrow().generation(ctx.tab);
        let ticket = match shared.ahead_do(AheadMove::Start {
            tab: ctx.tab,
            path: path.clone(),
            generation,
        }) {
            AheadOutcome::Started(ticket) => ticket,
            AheadOutcome::Refused(why) => return Err(why),
            AheadOutcome::Done | AheadOutcome::Taken(_) => return Err(NotFetched::Busy),
        };
        Ok(Box::pin(async move {
            let mut claim = Claim {
                shared: shared.clone(),
                ticket: Some(ticket),
            };
            let outcome = fetch_held(&ctx, &path).await;
            if let Some(ticket) = claim.ticket.take() {
                shared.ahead_do(match outcome {
                    Ok(Some(held)) => AheadMove::Arrived { ticket, held },
                    Ok(None) => AheadMove::Declined(ticket),
                    Err(reason) => AheadMove::Failed { ticket, reason },
                });
            }
            shared
                .ahead
                .borrow_mut()
                .entries(
                    ctx.tab,
                    shared.now().unwrap_or_default(),
                    &shared.limits.ahead,
                )
                .into_iter()
                .find(|e| e.path == path)
                .map_or(
                    crate::ahead::AheadPhase::Dropped(crate::ahead::DropReason::Abandoned),
                    |e| e.phase,
                )
        }))
    }

    /// The answer held for a link of the page shown to `path` (a path on the tab's origin, as
    /// [`TabHandle::resolve_link`] gives it), for an embedder about to follow that link: it is
    /// handed out once ([`crate::ahead::AheadPhase::Used`]), and only while the page it was
    /// fetched from shows.
    pub fn take_ahead(&self, path: &str) -> Option<Rc<crate::ahead::Held>> {
        let ctx = self.context();
        let generation = ctx.shared.ahead.borrow().generation(ctx.tab);
        match ctx.shared.ahead_do(crate::ahead::AheadMove::Take {
            tab: ctx.tab,
            path: path.to_owned(),
            generation,
        }) {
            crate::ahead::AheadOutcome::Taken(held) => Some(held),
            _ => None,
        }
    }

    /// What the tab fetched ahead from the page shown, oldest first: for devtools.
    pub fn ahead(&self) -> Vec<crate::ahead::AheadEntry> {
        let ctx = self.context();
        let now = ctx.shared.now().unwrap_or_default();
        ctx.shared
            .ahead
            .borrow_mut()
            .entries(ctx.tab, now, &ctx.shared.limits.ahead)
    }

    /// Runs `page`'s event closure or any engine work with the tab's page context set.
    pub fn with_page<R>(&self, page: PageId, f: impl FnOnce(&TabInstance<B>) -> R) -> R {
        let mut tab = self.borrow_mut();
        tab.ctx.page.set(Some(page));
        tab.set_run_limits(page);
        f(&tab)
    }

    /// Applies new code a `409` carried to `page`: installs it as a new version of the page's
    /// modules (keyed state migrates at its next read, in-flight tasks keep the version they
    /// started in). Code identical to what the page runs is not installed again. Code that
    /// does not compile leaves the old version live and fails the tab with the diagnostic.
    pub async fn upgrade(
        &self,
        page: PageId,
        header: &RouteHeader,
        bundle: &CodeBundle,
    ) -> Result<UpgradeOutcome, TabError> {
        let ctx = self.context();
        let (modules, _) = assemble(self, &ctx, &header.modules, bundle)
            .await
            .map_err(|e| TabError::Load(Diagnostic::general(&header.target, e.to_string())))?;
        let merged = {
            let tab = self.borrow();
            let Some(p) = tab.page(page) else {
                return Err(TabError::Load(Diagnostic::general(
                    &header.target,
                    "the page that made the call is gone",
                )));
            };
            let same = modules.iter().all(|(name, _, items)| {
                p.program
                    .modules
                    .iter()
                    .any(|m| &m.name == name && &m.items == items)
            });
            if same {
                return Ok(UpgradeOutcome::AlreadyCurrent);
            }
            let mut merged: Vec<(String, String, Vec<SymbolHash>)> = p
                .program
                .modules
                .iter()
                .map(|m| (m.name.clone(), m.source.clone(), m.items.clone()))
                .collect();
            let cache = tab.cache.clone();
            let item_sources =
                |items: &[SymbolHash]| -> Result<Vec<(SymbolHash, String)>, TabError> {
                    let mut cache = cache.borrow_mut();
                    items
                        .iter()
                        .map(|h| {
                            bundle
                                .source_of(h)
                                .map(str::to_owned)
                                .or_else(|| cache.get(h).map(|s| s.to_string()))
                                .map(|s| (*h, s))
                                .ok_or_else(|| {
                                    TabError::Load(Diagnostic::general(
                                        &header.target,
                                        format!("item {h} left the cache during the update"),
                                    ))
                                })
                        })
                        .collect()
                };
            for (name, source, items) in modules {
                match merged.iter_mut().find(|(n, _, _)| *n == name) {
                    Some(slot) => {
                        let old = item_sources(&slot.2)?;
                        let new = item_sources(&items)?;
                        let items = crate::program::merge_items(&old, &new);
                        let mut text = String::new();
                        for (_, s) in &items {
                            text.push_str(s);
                            text.push('\n');
                        }
                        *slot = (name, text, items.into_iter().map(|(h, _)| h).collect());
                    }
                    None => merged.push((name, source, items)),
                }
            }
            merged
        };
        let started = self.borrow_mut().apply(TabEvent::UpgradeStarted { page });
        if started == Applied::Dropped {
            return Err(TabError::Load(Diagnostic::general(
                &header.target,
                "the page is not in a state an update can be installed in",
            )));
        }
        let fail = |this: &Self, error: TabError| -> Result<UpgradeOutcome, TabError> {
            this.borrow_mut()
                .apply(TabEvent::UpgradeFinished(Err(error.clone())));
            Err(error)
        };
        let program = match Program::analyze(merged) {
            Ok(p) => p,
            Err(ds) => return fail(self, TabError::Compile(ds)),
        };
        // Compile on a scratch engine first, so a failure leaves the live engine untouched.
        if let Err(ds) = compile_engine(&program, &ctx) {
            return fail(self, TabError::Compile(ds));
        }
        let mut tab = self.borrow_mut();
        let Some(p) = tab.page_mut(page) else {
            drop(tab);
            return fail(
                self,
                TabError::Load(Diagnostic::general(&header.target, "the page is gone")),
            );
        };
        let mut errors = Vec::new();
        for m in &program.modules {
            let old = p.program.modules.iter().find(|o| o.name == m.name);
            if old.is_some_and(|o| o.source == m.source) {
                continue;
            }
            if let Err(ds) = p.engine.upsert_module(&m.name, &m.source) {
                errors.extend(ds.iter().map(crate::diag::from_compile));
            }
        }
        if !errors.is_empty() {
            drop(tab);
            return fail(self, TabError::Compile(errors));
        }
        let route = RoutePattern::parse(&p.header.target).ok();
        if let (Some(route), Some(e)) = (route, p.header.entry.clone())
            && let Ok(entry) = program.entry(&e.module, &e.function, &route)
        {
            p.entry = entry;
        }
        let old_items = p.program.items();
        p.program = program;
        // The server's code replaced the page's: any local edit is gone with it.
        p.locally_modified = false;
        let new_items = p.program.items();
        {
            let mut cache = tab.cache.borrow_mut();
            cache.unpin(&old_items);
            cache.pin(&new_items);
        }
        tab.apply(TabEvent::UpgradeFinished(Ok(())));
        Ok(UpgradeOutcome::Upgraded)
    }

    /// Replaces the text of module `module` of `page` with `source`, here only: the edited
    /// code is never sent anywhere, the page is marked [`LoadedPage::locally_modified`], and a
    /// reload (which loads a new page from the server) drops it. `page` must be the tab's
    /// current page ([`TabInstance::current_page`]) and no navigation may be in flight.
    ///
    /// The edited program is analysed and compiled on a scratch engine first: code that does
    /// not compile is [`TabError::Compile`] and changes nothing. Then it is installed as a new
    /// version of the page's modules, the way a server update is ([`TabHandle::upgrade`]):
    /// keyed state migrates at its next read, and tasks already running keep the code they
    /// started in. The page keeps its capabilities, which came from its route header: an edit
    /// cannot ask for more. The tab shows the page again (a failed tab included); render it
    /// to see the result.
    pub fn edit_locally(&self, page: PageId, module: &str, source: &str) -> Result<(), TabError> {
        let refuse = |why: &str| TabError::Load(Diagnostic::general(module, why));
        let ctx = self.context();
        let (merged, header) = {
            let tab = self.borrow();
            let showing = match &tab.state {
                TabState::Ready { page: p, .. } => *p == page,
                TabState::Failed { .. } => tab.current_page() == Some(page),
                _ => false,
            };
            if !showing {
                return Err(refuse(
                    "the page is not the one the tab shows, or a navigation is in flight",
                ));
            }
            let p = tab.page(page).ok_or_else(|| refuse("the page is gone"))?;
            if !p.program.modules.iter().any(|m| m.name == module) {
                return Err(refuse("the page has no module of that name"));
            }
            let merged = p
                .program
                .modules
                .iter()
                .map(|m| {
                    let text = if m.name == module {
                        source.to_owned()
                    } else {
                        m.source.clone()
                    };
                    // The items stay those the page was loaded with: what its cache pins.
                    (m.name.clone(), text, m.items.clone())
                })
                .collect::<Vec<_>>();
            (merged, p.header.clone())
        };
        let program = Program::analyze(merged).map_err(TabError::Compile)?;
        compile_engine(&program, &ctx).map_err(TabError::Compile)?;
        let entry = match (RoutePattern::parse(&header.target), &header.entry) {
            (Ok(route), Some(e)) => program
                .entry(&e.module, &e.function, &route)
                .map_err(|d| TabError::Compile(vec![d]))?,
            _ => return Err(refuse("the page has no entry point")),
        };
        {
            let mut tab = self.borrow_mut();
            let p = tab
                .page_mut(page)
                .ok_or_else(|| refuse("the page is gone"))?;
            let mut errors = Vec::new();
            for m in &program.modules {
                let old = p.program.modules.iter().find(|o| o.name == m.name);
                if old.is_some_and(|o| o.source == m.source) {
                    continue;
                }
                if let Err(ds) = p.engine.upsert_module(&m.name, &m.source) {
                    errors.extend(ds.iter().map(crate::diag::from_compile));
                }
            }
            if !errors.is_empty() {
                return Err(TabError::Compile(errors));
            }
            p.entry = entry;
            p.program = program;
            p.locally_modified = true;
            tab.apply(TabEvent::LocalEdit { page });
        }
        self.settle();
        Ok(())
    }

    /// The stub of server function `name` in `page`'s code.
    fn stub(&self, page: PageId, name: &str) -> Result<crate::program::RpcStub, String> {
        let tab = self.borrow();
        let p = tab
            .page(page)
            .ok_or("the page that made the call is gone")?;
        p.program
            .stubs
            .get(name)
            .cloned()
            .ok_or_else(|| format!("`{name}` is not a server function of this page"))
    }

    fn encode_args(
        &self,
        page: PageId,
        stub: &crate::program::RpcStub,
        args: &HotVal,
    ) -> Result<Vec<u8>, String> {
        let tab = self.borrow();
        let p = tab
            .page(page)
            .ok_or("the page that made the call is gone")?;
        p.engine
            .with_types(|reg| {
                hot_ui::encode_postcard(
                    reg,
                    WireType::Hint {
                        module: &stub.module,
                        hint: &stub.args,
                    },
                    args,
                )
            })
            .map_err(|e| e.to_diagnostic(&stub.module).one_line())
    }

    fn decode_reply(
        &self,
        page: PageId,
        stub: &crate::program::RpcStub,
        bytes: &[u8],
    ) -> Result<HotVal, String> {
        let tab = self.borrow();
        let p = tab
            .page(page)
            .ok_or("the page that made the call is gone")?;
        let limits = tab.ctx.shared.limits.wire;
        p.engine
            .with_types(|reg| {
                hot_ui::decode_postcard(
                    reg,
                    WireType::Hint {
                        module: &stub.module,
                        hint: &stub.ret,
                    },
                    bytes,
                    &limits,
                )
            })
            .map_err(|e| e.to_diagnostic(&stub.module).one_line())
    }

    /// The stub's `Err(error)`, decoded as its return type (when its error type is `RpcError`).
    fn error_value(
        &self,
        page: PageId,
        stub: &crate::program::RpcStub,
        error: rweb::rpc::RpcError,
    ) -> Result<HotVal, String> {
        let bytes = postcard::to_allocvec(&Result::<(), _>::Err(error.clone()))
            .map_err(|e| e.to_string())?;
        self.decode_reply(page, stub, &bytes)
            .map_err(|_| format!("the call failed: {error}"))
    }
}

/// What an upgrade did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpgradeOutcome {
    /// New code was installed.
    Upgraded,
    /// The page already ran this code (another call's conflict installed it).
    AlreadyCurrent,
}

impl<B: TabBackend> RpcHost for TabCell<B> {
    fn rpc_call(
        self: Rc<Self>,
        page: PageId,
        name: String,
        args: HotVal,
    ) -> crate::transport::LocalFuture<Result<HotVal, String>> {
        let handle = TabHandle(self);
        Box::pin(async move { handle.call_server(page, &name, args).await })
    }
}

impl<B: TabBackend> TabHandle<B> {
    /// One server function call from page code: encode, send, decode; on a `409` upgrade the
    /// page and repeat the call if the function is idempotent, else resolve to
    /// `Err(RpcError::SchemaConflict)` and leave a notice.
    pub async fn call_server(
        &self,
        page: PageId,
        name: &str,
        args: HotVal,
    ) -> Result<HotVal, String> {
        let ctx = self.context();
        let shared = ctx.shared.clone();
        let rpc_name = rweb_protocol::RpcName::parse(name).map_err(|e| e.to_string())?;
        let mut stub = self.stub(page, name)?;
        let mut upgraded = false;
        loop {
            let body = self.encode_args(page, &stub, &args)?;
            let digest = self.borrow().cache.borrow().digest();
            let outcome = crate::transport::rpc_exchange(
                &*shared.fetcher,
                &ctx.origin,
                &rpc_name,
                stub.schema,
                body,
                stub.idempotent,
                Some(&digest),
                &shared.limits,
                &ctx.stats,
            )
            .await;
            match outcome {
                Ok(crate::transport::RpcOutcome::Reply(bytes)) => {
                    return self.decode_reply(page, &stub, &bytes);
                }
                Ok(crate::transport::RpcOutcome::Conflict(code)) => {
                    let current = code.current;
                    let conflict = rweb::rpc::RpcError::SchemaConflict { current };
                    if upgraded {
                        return self.error_value(page, &stub, conflict);
                    }
                    upgraded = true;
                    if let Err(e) = self.upgrade(page, &code.header, &code.bundle).await {
                        let _ = e;
                        return self.error_value(page, &stub, conflict);
                    }
                    let new_stub = self.stub(page, name)?;
                    if !new_stub.idempotent {
                        self.borrow_mut().notices.push(Notice::UpdatedNotRetried {
                            function: name.to_owned(),
                        });
                        return self.error_value(page, &new_stub, conflict);
                    }
                    stub = new_stub;
                }
                Err(e) => return self.error_value(page, &stub, e),
            }
        }
    }
}

/// A fetch ahead's claim on its entry: given up as the fetch ends, or, if the fetch is dropped
/// before, given up as abandoned, so no entry stays in flight for ever.
struct Claim {
    shared: Rc<crate::bridge::Shared>,
    ticket: Option<crate::ahead::Ticket>,
}

impl Drop for Claim {
    fn drop(&mut self) {
        if let Some(ticket) = self.ticket.take() {
            self.shared.ahead_do(crate::ahead::AheadMove::Failed {
                ticket,
                reason: crate::ahead::DropReason::Abandoned,
            });
        }
    }
}

/// Fetches the frame-only answer of `path` ahead of a navigation from the page `ctx`'s tab
/// shows: what to hold (`None` when the server declined, or answered anything but a frame
/// stream), or why there is nothing to hold.
async fn fetch_held(
    ctx: &TabContext,
    path: &str,
) -> Result<Option<crate::ahead::Held>, crate::ahead::DropReason> {
    use crate::ahead::{DropReason, Held, HeldPage};
    let shared = &ctx.shared;
    let request = crate::transport::ahead_request(&ctx.origin, path, SiteContext::SameSite);
    // Counters of its own: a fetch ahead is not one of the page's loads (devtools list what the
    // tab fetched ahead on a line of their own).
    let stats = TransferStats::default();
    let opened = crate::transport::open_request(
        &*shared.fetcher,
        &ctx.origin,
        request,
        &shared.limits,
        &stats,
    )
    .await;
    let mut stream = match opened {
        Ok(stream) => stream,
        Err(
            LoadError::Status { .. } | LoadError::Redirect { .. } | LoadError::NotFrames { .. },
        ) => {
            return Ok(None);
        }
        Err(e) => return Err(DropReason::Failed(e.to_string())),
    };
    let failed = |e: LoadError| DropReason::Failed(e.to_string());
    let mut page = None;
    while let Some(item) = stream.next().await.map_err(failed)? {
        // The stream's flags are known from its first item on: nothing but a frame-only
        // answer is held (its decoder refuses code, props and modules in it).
        if !stream
            .flags()
            .contains(rweb_protocol::frame::StreamFlags::FRAME_ONLY)
        {
            return Err(DropReason::Failed("the answer is not frame-only".into()));
        }
        match item {
            StreamItem::Header(_) => {}
            StreamItem::FirstFrame(bytes) if page.is_none() => {
                let n = bytes.len();
                page = Some((HeldPage::Frame(bytes.into()), n));
            }
            StreamItem::Data { data, bytes } if page.is_none() => {
                let drawn = shared.draws_data.get();
                let kind = match &data {
                    rweb::data::PageData::Document(_) => DataKind::Document,
                    rweb::data::PageData::Scene(_) => DataKind::Scene,
                };
                if !drawn.contains(kind) {
                    return Err(DropReason::Failed(
                        "the embedder does not draw this page from its data".into(),
                    ));
                }
                page = Some((HeldPage::Data(Rc::new(data)), bytes));
            }
            StreamItem::ServerError(e) => {
                return Err(DropReason::Failed(format!(
                    "the server failed: {}",
                    e.message
                )));
            }
            _ => {
                return Err(DropReason::Failed(
                    "the answer carries more than a frame".into(),
                ));
            }
        }
    }
    let (page, bytes) =
        page.ok_or_else(|| DropReason::Failed("the page has no frame to show ahead".into()))?;
    Ok(Some(Held {
        path: path.to_owned(),
        page,
        bytes,
    }))
}

/// The module sources of `manifests`: from the bundle, the cache, and the symbol endpoint, in
/// that order, with where each distinct item came from. Bundle and fetched items go into the
/// cache (verified there); an item the cache refuses (too large) is still used for this load.
async fn assemble<B: TabBackend>(
    handle: &TabHandle<B>,
    ctx: &TabContext,
    manifests: &[ModuleManifest],
    bundle: &CodeBundle,
) -> Result<(Vec<(String, String, Vec<SymbolHash>)>, CacheStats), LoadError> {
    let cache = handle.borrow().cache.clone();
    {
        let mut c = cache.borrow_mut();
        for item in &bundle.items {
            let _ = c.insert(item.hash, &item.source);
        }
    }
    let mut stats = CacheStats::default();
    let mut sources: BTreeMap<SymbolHash, String> = BTreeMap::new();
    let mut seen: BTreeSet<SymbolHash> = BTreeSet::new();
    let mut missing: Vec<SymbolHash> = Vec::new();
    for h in manifests
        .iter()
        .flat_map(|m| m.items.iter().map(|i| i.hash))
    {
        if !seen.insert(h) {
            continue;
        }
        if let Some(s) = bundle.source_of(&h) {
            stats.bundled += 1;
            sources.insert(h, s.to_owned());
        } else if let Some(s) = cache.borrow_mut().get(&h) {
            stats.hits += 1;
            stats.hit_bytes += s.len();
            sources.insert(h, s.to_string());
        } else {
            missing.push(h);
        }
    }
    if !missing.is_empty() {
        let fetched = fetch_symbols(
            &*ctx.shared.fetcher,
            &ctx.origin,
            &missing,
            &ctx.shared.limits,
            &ctx.stats,
        )
        .await?;
        let mut c = cache.borrow_mut();
        for (h, s) in fetched {
            let _ = c.insert(h, &s);
            stats.fetched += 1;
            sources.insert(h, s);
        }
    }
    let mut out = Vec::new();
    for m in manifests {
        let source = m
            .assemble(|h| sources.get(h).map(String::as_str))
            .map_err(|missing| LoadError::Frames(missing.to_string()))?;
        out.push((
            m.name.clone(),
            source,
            m.items.iter().map(|i| i.hash).collect(),
        ));
    }
    Ok((out, stats))
}

/// A sandboxed engine with the prelude and `program`'s modules, every function compiled. Its
/// code reaches only the allowed context methods ([`crate::bridge::context_method_allowed`])
/// and, outside the interpreter, only the profile ([`crate::bridge::outside_item_allowed`]);
/// what it prints goes to the tab's console (set before any module is upserted: hot-ui
/// refuses the print macros in a sandboxed engine without a sink).
fn compile_engine(program: &Program, ctx: &Rc<TabContext>) -> Result<HotEngine, Vec<Diagnostic>> {
    let mut engine = HotEngine::with_config(ctx.shared.limits.eval, CompileConfig::sandboxed());
    engine.set_context_filter(crate::bridge::context_method_allowed);
    engine.set_outside_filter(crate::bridge::outside_item_allowed);
    let tab = Rc::downgrade(ctx);
    engine.set_output(move |stream, text| {
        if let Some(tab) = tab.upgrade() {
            tab.console
                .borrow_mut()
                .push(stream.into(), tab.page.get(), text);
        }
    });
    for (name, source) in sdk_modules() {
        engine
            .upsert_module(&name, &source)
            .map_err(|ds| ds.iter().map(crate::diag::from_compile).collect::<Vec<_>>())?;
    }
    let mut errors = Vec::new();
    for m in &program.modules {
        if let Err(ds) = engine.upsert_module(&m.name, &m.source) {
            errors.extend(ds.iter().map(crate::diag::from_compile));
        }
    }
    if errors.is_empty() {
        for m in &program.modules {
            if let Err(ds) = engine.compile_all(&m.name) {
                errors.extend(ds.iter().map(crate::diag::from_hot));
            }
        }
    }
    if errors.is_empty() {
        Ok(engine)
    } else {
        Err(errors)
    }
}

/// Drives a tab's tasks: resumes each with its awaited output until all have ended. Each step
/// runs with the task's page set as the running page and under the tab's evaluation limits.
pub async fn drive_tasks<B: TabBackend>(
    handle: &TabHandle<B>,
    queue: &Rc<RefCell<TaskQueue<B>>>,
    mut window: Option<&mut B::Window>,
    cx: &mut B::Cx,
) -> Vec<Diagnostic> {
    struct Running<B: TabBackend> {
        task: QueuedTask<B>,
        waiting: Option<hot_ui::HostFuture>,
        input: Option<Result<HotVal, String>>,
    }
    let mut running: Vec<Running<B>> = Vec::new();
    let mut failures = Vec::new();
    loop {
        running.extend(queue.borrow_mut().spawned.drain(..).map(|task| Running {
            task,
            waiting: None,
            input: None,
        }));
        if running.is_empty() {
            return failures;
        }
        // Run every task that can take a step.
        let mut i = 0;
        let mut stepped = false;
        while i < running.len() {
            if running[i].waiting.is_some() {
                i += 1;
                continue;
            }
            stepped = true;
            let r = &mut running[i];
            let ended = {
                let page = r.task.page;
                queue.borrow_mut().running = Some(page);
                let step = {
                    let mut tab = handle.borrow_mut();
                    tab.ctx.page.set(Some(page));
                    if tab.pages.contains_key(&page) {
                        tab.set_run_limits(page);
                        let backend = tab.backend.clone();
                        drop(tab);
                        Some(r.task.task.resume(
                            &backend,
                            window.as_deref_mut(),
                            cx,
                            r.input.take(),
                        ))
                    } else {
                        None
                    }
                };
                queue.borrow_mut().running = None;
                match step {
                    Some(TaskStep::Wait(fut)) => {
                        r.waiting = Some(fut);
                        false
                    }
                    Some(TaskStep::Failed(d)) => {
                        failures.push(crate::diag::from_hot(&d));
                        true
                    }
                    // Done, cancelled, or its page is gone.
                    _ => true,
                }
            };
            if ended {
                running.swap_remove(i);
                let mut q = queue.borrow_mut();
                q.live = q.live.saturating_sub(1);
            } else {
                i += 1;
            }
        }
        if stepped {
            continue;
        }
        // Every task waits: poll their futures until one is ready.
        std::future::poll_fn(|cx| {
            let mut any = false;
            for r in running.iter_mut() {
                if let Some(f) = r.waiting.as_mut()
                    && let std::task::Poll::Ready(out) = f.as_mut().poll(cx)
                {
                    r.waiting = None;
                    r.input = Some(out);
                    any = true;
                }
            }
            if any {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        })
        .await;
    }
}
