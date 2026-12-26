//! A browser tab: the runtime tab that shows its page, the history the user goes back and
//! forward in, and how the load stands.
//!
//! # One runtime tab per origin
//!
//! The runtime runs pages in tabs bound to one origin each (their code, cache, grants and GPU
//! account belong to that origin). A browser tab holds one at a time in its [`Slot`]: a
//! navigation to the same origin goes through it (keeping back and forward pages and their
//! state); a navigation to another origin closes it, which releases its pages, grants,
//! prompts and GPU memory, and opens a new one. The browser's [`History`] spans the origins.
//!
//! # The navigation generation
//!
//! Each navigation the browser starts ([`BrowserTab::submit`], a link, a page's `Navigator`,
//! back, forward, reload) bumps the tab's generation and returns a [`Nav`] for the window to
//! run. When it resolves, the window calls [`BrowserTab::finished`] with the generation it
//! carried: a navigation that was overtaken changes nothing, however late its response comes.
//! (The runtime guards its own events the same way with its navigation ids; this guard covers
//! what the browser does on completion: the history entry's page, the notices.)
//!
//! # One load state
//!
//! How the load stands ([`LoadState`]) is computed by [`BrowserTab::load_state`] from the
//! slot and the runtime tab's own state, every time it is read; the URL bar
//! ([`crate::urlbar::UrlBar::of`]) and the window's page area read it, so neither keeps a
//! copy that could drift.
//!
//! # Crashes
//!
//! Rendering, clicking and running a page's tasks are guarded: a panic in the runtime or in
//! page code (which the runtime should turn into errors, but a bug is a bug) closes that
//! runtime tab and leaves the slot [`Slot::Crashed`] with the reason, shown as an error page.
//! The window and the other tabs carry on; reload opens a fresh runtime tab.
//!
//! # Two engines
//!
//! Every navigation goes to the Rust engine first: the runtime asks for rweb frames. What the
//! server answers decides the engine, in one place, [`BrowserTab::finished`] (under the
//! generation guard):
//!
//! ```text
//!   answer                          the slot becomes
//!   frames                          Open (the Rust page); its origin is noted as a Rust origin
//!   HTML (text/html, xhtml)         the fallback policy decides (rweb_webview):
//!     show in a web surface           Web (a surface of the window's pool), or Blocked when
//!                                     this build has no web view
//!     open externally                 the address goes to the system browser; the tab stays
//!                                     where it was
//!     blocked                         Blocked { address, reason }; the body is never read
//!   anything else                   the existing error page
//!   a redirect to another origin    a new navigation there, as a cross-site one when the
//!                                   sites differ, bounded across origins, loops refused
//! ```
//!
//! A surface's events come back through [`BrowserTab::serve_web`] (see [`crate::web`]), one
//! at a time and checked against the surface's current generation. When the page in a
//! surface goes to a Rust origin (the end of a sign-in, say), the surface's cookies for that
//! origin enter the profile's jar through the cookie bridge, the surface closes, and the Rust
//! engine opens the address in the cookie context the navigation rule gave.
//!
//! The moves of [`Slot`], and the function that makes each:
//!
//! ```text
//!   Empty | Blocked | Crashed | Web | Open(other origin) ──go──▶ Open   (go)
//!   Open ──finished(frames)──▶ Open                               (finished)
//!   Open ──finished(HTML, shown)──▶ Web                           (show_on_web)
//!   Open ──finished(HTML, no web view / web view failed)──▶ Blocked (show_on_web)
//!   Open ──finished(HTML or a redirect, blocked)──▶ Blocked       (block)
//!   Open ──finished(HTML, opened outside, nothing to keep)──▶ Blocked (opened_externally)
//!   Open ──a panic──▶ Crashed                                     (crash)
//!   Web ──content process ended──▶ Crashed                        (on_surface)
//!   Web ──its web view could not be made──▶ Blocked               (on_surface)
//!   Web ──hand back──▶ Open                                       (on_surface, then go)
//!   any ──close──▶ Empty                                          (close)
//! ```
//!
//! # Guest pages
//!
//! A document or scene page comes as its data; an interactive page runs as the guest module its
//! stream announces. The navigation's future
//! goes on after the runtime's load: it fetches, verifies, compiles and starts the module
//! ([`crate::guest`]), and the navigation finishes once the guest runs or failed. Meanwhile the
//! URL bar shows the progress and the page area the server's first frame, when it sent one
//! (else nothing). A running guest then produces the page: [`BrowserTab::render`] draws its
//! tree, clicks go to it, its tasks are its requests' answers, and its navigations, prompts and
//! console are the page's. A guest that could not run (or a page that came with no module)
//! leaves the server's first frame, not interactive, or the error page, and the notice line
//! says why; loading the page again starts over.
//!
//! A server function answered `stale` (the server runs a newer build than the module) loads
//! the page again, once per module: if the page that reload brought has the same module and
//! is answered `stale` too, the notice line says the page is out of date and nothing reloads by
//! itself. The rule and its words are the host core's (`rweb_host::guest::stale_step`), which
//! the wasm shell follows too.

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use rweb::data::PageData;
use rweb_flow::fenwick::ScrollAnchor;
use rweb_protocol::cookie::SiteContext;
use rweb_protocol::frame::VersionSkew;
use rweb_runtime::ahead::{Held, HeldPage};
use rweb_runtime::caps::{Ask, GrantScope, Prompt};
use rweb_runtime::guest::{GuestPage, GuestPageInfo};
use rweb_runtime::nav::{NavTarget, parse_url};
use rweb_runtime::tab::{Growth, HeldRuns, NoGuest, TabError, TabState, View};
use rweb_runtime::transport::LocalFuture;
use rweb_runtime::{Diagnostic, PageId, Runtime, TabContext, TabHandle, TabId};
use rweb_view::behaviour::Keystroke;
use rweb_view::{Action, ControlValue, NodeId, RowRange, Tree};
use rweb_webview::surface::{Frame, NavigationRequest, SurfaceEvent};
use rweb_webview::{
    BlockReason, Decision, FallbackRequest, Initiator, NavigationVerdict, RequestKind, SurfaceId,
};

use crate::address::Address;
use crate::ahead::{Ahead, NotAhead};
use crate::ai::{MAX_TITLE_BYTES, cut, is_unseen, one_line, shortened};
use crate::embedder::BrowserEmbedder;
use crate::guest::{
    First, FrameMove, FramePhase, GuestCell, GuestMove, GuestPhase, GuestStep, HeldShow, Inert,
    TakenBy,
};
use crate::history::{Engine, History};
use crate::page::PageFrame;
use crate::strip::Strip;
use crate::urlbar::{EngineBadge, Label, Progress, Typing, TypingEvent, UrlBar};
use crate::web::{Inbound, TabKey, WebProfile, WebSurfaces};

/// The most diagnostics a tab keeps for devtools (the oldest go first).
pub const MAX_DIAGNOSTICS: usize = 64;

/// The most modules a tab remembers it reloaded a page for after a `stale` answer (the oldest
/// is forgotten first).
pub const MAX_STALE_MARKS: usize = 64;

/// The most redirects to another origin one navigation follows (the fetcher's same-origin
/// redirects are counted by the fetcher).
pub const MAX_CROSS_ORIGIN_REDIRECTS: usize = 10;

/// What holds the browser tab's page.
pub enum Slot {
    /// Nothing opened yet (a new tab), or the tab was closed.
    Empty,
    /// The runtime tab of the current entry's origin.
    Open(TabHandle),
    /// A web surface showing the current entry's HTML page.
    Web(WebSlot),
    /// The address was not shown, and why; nothing of its body was read.
    Blocked {
        /// The address, as the server or the page gave it.
        address: String,
        /// Why.
        reason: NotShown,
    },
    /// The runtime tab panicked and was closed, or the web page's content process ended;
    /// why.
    Crashed {
        /// The panic's message.
        reason: String,
    },
}

/// A web surface in a tab's slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebSlot {
    /// The surface (its web view and generation are the window's pool's).
    pub surface: SurfaceId,
    /// How its page load stands.
    pub phase: WebPhase,
    /// The page's title, once it set one.
    pub title: Option<String>,
}

/// How a web surface's page load stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebPhase {
    /// The surface was made; the load the browser asked for has not started.
    Opening,
    /// A page is loading.
    Loading,
    /// The page loaded.
    Loaded,
}

/// Why an address was not shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotShown {
    /// The fallback policy blocked it.
    Policy(BlockReason),
    /// The page is HTML and this build has no web view to show it.
    NoWebView,
    /// The web view could not be made.
    WebViewFailed(String),
    /// More than [`MAX_CROSS_ORIGIN_REDIRECTS`] redirects to other origins.
    TooManyRedirects,
    /// The redirects came back to an address they had passed.
    RedirectLoop,
    /// It opened in the system browser, and there was no page to stay on.
    OpenedExternally,
}

impl std::fmt::Display for NotShown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Policy(reason) => f.write_str(reason.explain()),
            Self::NoWebView => f.write_str(
                "the page is HTML, and this build of the browser has no web view to show it",
            ),
            Self::WebViewFailed(e) => write!(f, "the web view could not be opened: {e}"),
            Self::TooManyRedirects => write!(
                f,
                "the page redirects to other sites more than {MAX_CROSS_ORIGIN_REDIRECTS} times"
            ),
            Self::RedirectLoop => f.write_str("the page's redirects go round in a loop"),
            Self::OpenedExternally => f.write_str("the page opened in the system browser"),
        }
    }
}

/// How the tab's load stands. Computed by [`BrowserTab::load_state`]; never stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadState {
    /// Nothing loaded.
    Blank,
    /// A page is loading (the last good page, if any, shows meanwhile).
    Loading {
        /// Where.
        address: Address,
        /// How far it came.
        progress: Progress,
    },
    /// The page shows.
    Ready {
        /// Where.
        address: Address,
    },
    /// The load, a render or an update failed.
    Failed {
        /// Where.
        address: Address,
        /// Why.
        error: TabError,
        /// Whether the last good page still shows (with a banner) rather than an error page.
        last_good: bool,
    },
    /// The page crashed its runtime tab, or its web view.
    Crashed {
        /// Where.
        address: Address,
        /// Why.
        reason: String,
    },
    /// The address was not shown (see [`Slot::Blocked`]).
    Blocked {
        /// The entry.
        address: Address,
        /// What was not shown: the entry's URL, or where its redirects went.
        url: String,
        /// Why.
        reason: NotShown,
    },
}

impl LoadState {
    /// A short name for the state, for logs and the smoke line.
    pub fn label(&self) -> String {
        match self {
            Self::Blank => "blank".into(),
            Self::Loading { progress, .. } => format!("loading: {}", progress.label()),
            Self::Ready { .. } => "ready".into(),
            Self::Failed { error, .. } => format!("failed: {error}"),
            Self::Crashed { reason, .. } => format!("crashed: {reason}"),
            Self::Blocked { reason, .. } => format!("blocked: {reason}"),
        }
    }
}

/// What a page shows.
pub enum PageOutput {
    /// A document page's document, as the server sent it.
    Document(rweb::doc::Document),
    /// The document page whoever draws has a part of already ([`BrowserTab::render_after`]): the
    /// blocks after that part, none when nothing came.
    More(Vec<rweb::doc::DocBlock>),
    /// A scene page's scene, as the server sent it.
    Scene(Box<rweb::scene::Scene3dDesc>),
    /// An interactive page's view tree: its guest's last frame, or the server's first frame.
    Element(PageFrame),
}

impl PageOutput {
    /// The ground the page lies on, `0xRRGGBBAA`, where it says one of its own: what a scene is cleared
    /// with, unless its shader paints over that, or the background of an interactive page's root.
    pub fn ground(&self) -> Option<u32> {
        match self {
            Self::Document(_) | Self::More(_) => None,
            Self::Scene(scene) => {
                let c = scene.background.filter(|_| scene.shader.is_none())?;
                // A scene's colours are linear, and a window's are not.
                let shown = |c: f32| match c {
                    c if c <= 0.003_130_8 => 12.92 * c,
                    c => 1.055 * c.powf(1.0 / 2.4) - 0.055,
                };
                // One that is no number is nothing.
                let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
                let [r, g, b] = [c.r, c.g, c.b].map(|c| byte(shown(c)));
                Some(u32::from_be_bytes([r, g, b, byte(c.a)]))
            }
            Self::Element(frame) => {
                let tree = frame.tree();
                let root = tree.get(tree.root()?)?;
                root.props().background().map(|c| c.rgba())
            }
        }
    }
}

impl std::fmt::Debug for PageOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Document(d) => f.debug_tuple("Document").field(d).finish(),
            Self::More(blocks) => f.debug_tuple("More").field(blocks).finish(),
            Self::Scene(s) => f.debug_tuple("Scene").field(s).finish(),
            Self::Element(_) => f.write_str("Element(..)"),
        }
    }
}

/// What the page area shows, from the runtime's view.
#[derive(Debug)]
pub enum PageView {
    /// Nothing.
    Blank,
    /// A page, possibly the last good one with a banner saying what failed since.
    Page {
        /// The page.
        page: PageId,
        /// What it built: a document, a scene, or an element page's tree as last applied.
        output: PageOutput,
        /// What failed since it rendered, if anything.
        banner: Option<TabError>,
    },
    /// An error page: the load or render failed and there is no good page to fall back on.
    Error(TabError),
    /// The tab crashed: why.
    Crashed(String),
    /// An HTML page, in a web surface (the window places the surface over the page area).
    Web {
        /// The surface.
        surface: SurfaceId,
        /// The page's address.
        url: String,
        /// Its title, once it set one.
        title: Option<String>,
        /// Whether it still loads.
        loading: bool,
    },
    /// A page that was not shown: the address and why.
    Blocked {
        /// The address.
        url: String,
        /// Why.
        reason: NotShown,
    },
}

/// What a navigation's end did. See [`BrowserTab::finished`].
#[must_use]
#[derive(Debug)]
pub enum Finished {
    /// A newer navigation started since: nothing changed.
    Overtaken,
    /// It counted; the tab shows its outcome.
    Taken,
    /// It counted and goes on as another navigation (a redirect to another origin, the page
    /// to go back to): run this one.
    Continue(Nav),
}

impl Finished {
    /// Whether it counted.
    pub fn taken(&self) -> bool {
        !matches!(self, Self::Overtaken)
    }

    /// The navigation to run next, if any.
    pub fn next(self) -> Option<Nav> {
        match self {
            Self::Continue(nav) => Some(nav),
            _ => None,
        }
    }
}

/// A navigation for the window to run: drive [`Nav::future`] to its end, then call
/// [`BrowserTab::finished`] with [`Nav::generation`] and the output. Dropping it cancels it.
pub struct Nav {
    /// The generation it belongs to.
    pub generation: u64,
    /// The runtime's work: the load, or back and forward, then starting the page's guest if
    /// it announced one; `Err` if it panicked.
    pub future: LocalFuture<Result<(), String>>,
    /// Where its progress shows; none for a navigation with no runtime tab.
    progress: Option<Rc<Progressing>>,
}

/// Where a navigation's progress shows, and how much of it was seen: the mark is the
/// navigation's, not of whoever waits, so a step made while nobody does is not missed.
struct Progressing {
    handle: TabHandle,
    guest: Option<Rc<RefCell<GuestCell>>>,
    /// How often the runtime tab had moved, and the guest cell's version, when last told of
    /// ([`Nav::changed`]).
    seen: Cell<(u64, u64)>,
}

impl Progressing {
    fn new(handle: TabHandle, guest: Option<Rc<RefCell<GuestCell>>>) -> Self {
        let seen = Cell::new(Self::now(&handle, guest.as_deref()));
        Self {
            handle,
            guest,
            seen,
        }
    }

    fn now(handle: &TabHandle, guest: Option<&RefCell<GuestCell>>) -> (u64, u64) {
        let version = guest.map_or(0, |g| g.borrow().version());
        (handle.borrow().moves(), version)
    }

    /// Resolves once either is not what was seen, which it then is.
    async fn changed(&self) {
        let (moves, version) = self.seen.get();
        let mut tab = std::pin::pin!(self.handle.moved(moves));
        std::future::poll_fn(|cx| {
            let tab = tab.as_mut().poll(cx).is_ready();
            let guest = self
                .guest
                .as_ref()
                .is_some_and(|g| g.borrow_mut().poll_changed(version, cx).is_ready());
            if tab || guest {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
        self.seen
            .set(Self::now(&self.handle, self.guest.as_deref()));
    }
}

impl std::fmt::Debug for Nav {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Nav")
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl Nav {
    /// Resolves when the runtime tab moved (fetching → awaiting input → …, or more of a page that
    /// arrives in parts came), or its guest: the window redraws then. It tells of every change
    /// since the last time it resolved (at first, since the navigation began), once, whether
    /// somebody waited when it was made or not. Never resolves for a navigation with no runtime
    /// tab.
    pub fn changed(&self) -> impl Future<Output = ()> + use<> {
        let progress = self.progress.clone();
        async move {
            match progress {
                Some(p) => p.changed().await,
                None => std::future::pending().await,
            }
        }
    }
}

/// How a navigation moves the history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum How {
    Push,
    Traverse(isize),
    Reload,
    /// The next hop of a navigation (a redirect to another origin): the entry stays, and
    /// takes the address the hops end at.
    Redirect,
}

/// How to put the history back when a navigation went out of the browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Undo {
    /// Drop the entry it pushed.
    Discard,
    /// Move back by this much (it traversed).
    Step(isize),
    /// Nothing (a reload: the entry was there before).
    Stay,
}

/// Who started a navigation, and what it went through: kept from [`BrowserTab::go`] to
/// [`BrowserTab::finished`] of the same generation.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Start {
    /// The page that started it (a link, a redirect, a web page handing back); `None` for the
    /// user.
    from: Option<String>,
    /// Its cookie context.
    site: SiteContext,
    /// The URLs that redirected it to another origin, in order.
    hops: Vec<String>,
    /// How to put the history back if it goes out of the browser.
    undo: Undo,
}

/// A link of a page, for another tab to open: see [`BrowserTab::read_link`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageLink {
    /// Where it leads.
    pub address: Address,
    /// The URL of the page that shows it.
    pub from: String,
    /// The cookie context it is followed in.
    pub site: SiteContext,
}

impl Start {
    fn user(undo: Undo) -> Self {
        Self {
            from: None,
            site: SiteContext::SameSite,
            hops: Vec::new(),
            undo,
        }
    }

    fn initiator(&self) -> Initiator<'_> {
        self.from
            .as_deref()
            .map_or(Initiator::User, Initiator::Page)
    }
}

/// What the page area shows while a navigation's own page is on its way.
enum Meanwhile {
    /// Nothing of its own: what the load brings, as it comes.
    Nothing,
    /// The answer fetched ahead for the link followed.
    Ahead(Rc<Held>),
    /// The page the navigation starts again, as it was.
    PageBefore {
        /// The id it showed as.
        page: PageId,
        /// Its last frame.
        held: HeldShow,
    },
}

/// What a tab shows, as a mark: another one once that may have changed. See
/// [`BrowserTab::revision`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Revision {
    /// How often its runtime tab moved; `None` without one.
    pub(crate) runtime: Option<u64>,
    /// How often its guest's cell changed what a reader shows; a navigation does so too.
    pub(crate) guest: u64,
    /// The revision of the page its guest draws, once there is one.
    pub(crate) page: Option<u64>,
    /// How often the browser itself opened or closed a part of its page.
    pub(crate) opened: u64,
}

/// A browser tab. See the module documentation.
pub struct BrowserTab {
    runtime: Rc<Runtime>,
    web: Rc<WebSurfaces>,
    key: TabKey,
    slot: Slot,
    history: History,
    generation: u64,
    started: Option<(u64, Start)>,
    typing: Typing,
    scroll_restore: Option<ScrollAnchor>,
    notice: Option<String>,
    diagnostics: Vec<Diagnostic>,
    /// The guest of the page shown, if it announced one (see [`crate::guest`]).
    guest: Rc<RefCell<GuestCell>>,
    /// The modules a `stale` answer reloaded the page for, oldest first (at most
    /// [`MAX_STALE_MARKS`]): a module in here is not reloaded for again.
    stale_marks: std::collections::VecDeque<rweb_runtime::guest::ModuleHash>,
    /// Whether this navigation's page was loaded again because its server no longer had it
    /// (cleared by every other navigation): it is not loaded again for that a second time.
    restarted: bool,
    /// Whether the tab is hidden: it does nothing ahead then.
    hidden: bool,
    /// How many of its pages came, and how many had when it was hidden or shown last
    /// ([`BrowserTab::has_news`]).
    came: u64,
    seen: u64,
    /// How often the browser itself opened or closed a part of its page ([`Revision`]).
    opened: u64,
    /// What the page called itself when it was asked last, and what it showed then.
    own_title: RefCell<Option<(Revision, Option<String>)>>,
}

impl std::fmt::Debug for BrowserTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserTab")
            .field("generation", &self.generation)
            .field("load", &self.load_state())
            .finish_non_exhaustive()
    }
}

impl BrowserTab {
    /// An empty tab on `runtime`, with a web profile of its own and no web view: an HTML
    /// page the policy would show is [`NotShown::NoWebView`].
    pub fn new(runtime: Rc<Runtime>) -> Self {
        let web = WebSurfaces::new(
            Rc::new(WebProfile::default()),
            Rc::new(BrowserEmbedder::new()),
        );
        Self::with_web(runtime, Rc::new(web))
    }

    /// An empty tab on `runtime` whose HTML pages go to `web` (its window's surfaces).
    pub fn with_web(runtime: Rc<Runtime>, web: Rc<WebSurfaces>) -> Self {
        Self {
            runtime,
            key: web.register(),
            web,
            slot: Slot::Empty,
            history: History::new(),
            generation: 0,
            started: None,
            typing: Typing::Off,
            scroll_restore: None,
            notice: None,
            diagnostics: Vec::new(),
            guest: Rc::default(),
            stale_marks: std::collections::VecDeque::new(),
            restarted: false,
            hidden: false,
            came: 0,
            seen: 0,
            opened: 0,
            own_title: RefCell::default(),
        }
    }

    /// Moves the tab to `web` (another window's surfaces, or a profile set after the window
    /// was made): a web page it shows closes and is loaded again when the entry is.
    pub fn set_web(&mut self, web: Rc<WebSurfaces>) {
        if let Slot::Web(_) = &self.slot {
            self.close_slot();
            self.slot = Slot::Empty;
        }
        self.key = web.register();
        self.web = web;
    }

    /// The runtime.
    pub fn runtime(&self) -> &Rc<Runtime> {
        &self.runtime
    }

    /// The window's web surfaces this tab uses.
    pub fn web(&self) -> &Rc<WebSurfaces> {
        &self.web
    }

    /// The tab's key with [`BrowserTab::web`].
    pub fn web_key(&self) -> TabKey {
        self.key
    }

    /// What holds the page.
    pub fn slot(&self) -> &Slot {
        &self.slot
    }

    /// The engine showing the page, if one is.
    pub fn engine(&self) -> Option<Engine> {
        match &self.slot {
            Slot::Open(_) => Some(Engine::Rust),
            Slot::Web(_) => Some(Engine::Web),
            _ => None,
        }
    }

    /// The URL bar's engine badge: which engine shows the page, if one does.
    pub fn engine_badge(&self) -> Option<EngineBadge> {
        EngineBadge::of(self.engine())
    }

    /// The runtime tab, while one is open.
    pub fn runtime_tab(&self) -> Option<&TabHandle> {
        match &self.slot {
            Slot::Open(t) => Some(t),
            _ => None,
        }
    }

    /// The history.
    pub fn history(&self) -> &History {
        &self.history
    }

    /// The generation of the latest navigation.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// What it shows, as a mark that is another one once that may have changed: a navigation began
    /// or ended, more of a page came, an interactive page drew, or a part of it was opened or
    /// closed. Who read the page keeps it, to know whether what was read still holds.
    pub fn revision(&self) -> Revision {
        Revision {
            runtime: self.runtime_tab().map(|t| t.borrow().moves()),
            guest: self.guest.borrow().version(),
            page: self.guest_page().map(|page| page.revision()),
            opened: self.opened,
        }
    }

    /// The current entry's address.
    pub fn address(&self) -> Option<&Address> {
        self.history.current().map(|e| &e.address)
    }

    /// Whether nothing was ever opened in the tab, nor has the user typed anything in its address field.
    pub fn is_empty(&self) -> bool {
        let is_typed = matches!(&self.typing, Typing::Text { text } if !text.trim().is_empty());
        self.address().is_none() && matches!(self.slot, Slot::Empty) && !is_typed
    }

    /// What the tab is called: as the page it shows calls itself, or else by where that is, a long host
    /// without its beginning ([`crate::title`]). The browser shows it as it is, beside words and signs of its
    /// own, so it is one short line that turns no text round and holds nothing that does not show.
    pub fn title(&self) -> String {
        if let Some(title) = self.own_title() {
            return title;
        }
        match self.address() {
            Some(a) => shown_title(&crate::title::of_address(a, &shown_host(a.host()))),
            None => "New tab".into(),
        }
    }

    /// What the page the tab shows calls itself, as it is shown, if it says anything. It is asked once for
    /// what it shows: a page can be long.
    fn own_title(&self) -> Option<String> {
        let revision = self.revision();
        if let Slot::Web(web) = &self.slot {
            return web.title.as_deref().and_then(can_be_seen);
        }
        if let Some((asked, title)) = &*self.own_title.borrow()
            && *asked == revision
        {
            return title.clone();
        }
        let title = self.asked_title().as_deref().and_then(can_be_seen);
        *self.own_title.borrow_mut() = Some((revision, title.clone()));
        title
    }

    /// Asks the page the tab shows for its title: what was fetched ahead or came first of it, the page its
    /// guest draws, or a document.
    fn asked_title(&self) -> Option<String> {
        let tab = self.runtime_tab()?;
        let guest = self.guest.borrow();
        if let Some((_, data)) = guest.data_shown() {
            return crate::title::of_data(&data);
        }
        let framed = guest.frame_shown().map(|(_, tree)| tree);
        if let Some(tree) = framed.or_else(|| guest.frame_inert().map(|(_, tree, _)| tree)) {
            return crate::title::of_tree(&tree);
        }
        drop(guest);
        if let Some(page) = self.guest_page() {
            return crate::title::of_tree(&page.tree());
        }
        let tab = tab.borrow();
        let page = tab.data_page(tab.state().shown()?)?;
        crate::title::of_data(&page.data)
    }

    /// How the load stands: the one definition every reader uses. See the module
    /// documentation.
    pub fn load_state(&self) -> LoadState {
        let Some(address) = self.address().cloned() else {
            return LoadState::Blank;
        };
        let t = match &self.slot {
            Slot::Empty => return LoadState::Blank,
            Slot::Crashed { reason } => {
                return LoadState::Crashed {
                    address,
                    reason: reason.clone(),
                };
            }
            Slot::Blocked {
                address: url,
                reason,
            } => {
                return LoadState::Blocked {
                    address,
                    url: url.clone(),
                    reason: reason.clone(),
                };
            }
            Slot::Web(w) => {
                return match w.phase {
                    WebPhase::Opening | WebPhase::Loading => LoadState::Loading {
                        address,
                        progress: Progress::WebPage,
                    },
                    WebPhase::Loaded => LoadState::Ready { address },
                };
            }
            Slot::Open(t) => t,
        };
        let tab = t.borrow();
        match tab.state() {
            // A page was being started again and the load was stopped: its last frame stays.
            TabState::Idle if self.guest.borrow().why_inert().is_some() => LoadState::Failed {
                address,
                error: guest_error("the load was stopped".to_owned()),
                last_good: true,
            },
            TabState::Idle | TabState::Closed => LoadState::Blank,
            TabState::Fetching { .. } => LoadState::Loading {
                address,
                progress: Progress::Fetching,
            },
            // The page is on its way: an interactive page's first frame and input, or a
            // document or scene page's data.
            TabState::AwaitingInput { .. } | TabState::AwaitingData { .. } => LoadState::Loading {
                address,
                progress: Progress::Page,
            },
            // The page is the guest's: on its way (bound to the page or not yet), running, or
            // stopped or failed.
            TabState::Held { .. } => match self.guest_phase().or_else(|| self.guest_progress()) {
                Some(GuestPhase::Stopped(reason)) => LoadState::Failed {
                    address,
                    error: guest_error(reason),
                    last_good: self.guest_page().is_some_and(|p| !p.tree().is_empty()),
                },
                Some(GuestPhase::Failed { step, reason }) => LoadState::Failed {
                    address,
                    error: guest_error(crate::guest::failure_notice(step, &reason)),
                    last_good: self.guest.borrow().frame_inert().is_some(),
                },
                Some(GuestPhase::Running) => {
                    // A batch it could not draw: the last good frame stays, with why.
                    let guest = self.guest_page();
                    let answering = self.guest.borrow().by_server()
                        && guest.as_ref().is_some_and(|g| {
                            g.state() == rweb_runtime::guest::GuestState::Handling
                        });
                    match guest.as_ref().and_then(|g| g.banner()) {
                        // Its events went up to its server: the answer is on its way.
                        None if answering => LoadState::Loading {
                            address,
                            progress: Progress::ServerAnswer,
                        },
                        Some(banner) => LoadState::Failed {
                            address,
                            error: guest_error(banner),
                            last_good: guest.is_some_and(|g| !g.tree().is_empty()),
                        },
                        None => LoadState::Ready { address },
                    }
                }
                Some(GuestPhase::Announced | GuestPhase::Fetching) | None => LoadState::Loading {
                    address,
                    progress: Progress::GuestModule,
                },
                Some(GuestPhase::Compiling | GuestPhase::Starting) => LoadState::Loading {
                    address,
                    progress: Progress::GuestStart,
                },
            },
            // A document or scene page drawn from its data: all of it, or the first part of it.
            TabState::Ready { .. } => match tab.growth() {
                Some(Growth::Growing(_)) => LoadState::Loading {
                    address,
                    progress: Progress::Rest,
                },
                Some(Growth::Cut(why)) => LoadState::Failed {
                    address,
                    error: TabError::Cut(why.clone()),
                    last_good: true,
                },
                Some(Growth::Whole) | None => LoadState::Ready { address },
            },
            // A page that came with no guest module shows its frame fetched ahead, if any.
            TabState::Failed {
                error: error @ TabError::NoGuest(_),
                ..
            } => LoadState::Failed {
                address,
                error: error.clone(),
                last_good: self.guest.borrow().frame_inert().is_some(),
            },
            TabState::Failed { error, last_good } => LoadState::Failed {
                address,
                error: error.clone(),
                last_good: last_good.is_some() || self.guest.borrow().frame_inert().is_some(),
            },
        }
    }

    /// Whether the address is that of a site this tab heard from: then how the connection to it is
    /// protected ([`Address::security`]) and which engine shows it are known, and else only how they
    /// would be. A site heard from before counts while its next page loads, not once that failed.
    pub fn is_reached(&self) -> bool {
        match self.load_state() {
            LoadState::Ready { .. } | LoadState::Crashed { .. } => true,
            LoadState::Loading { address, progress } => {
                progress > Progress::Fetching || self.history.has_shown(&address.origin)
            }
            LoadState::Failed { last_good, .. } => last_good,
            LoadState::Blank | LoadState::Blocked { .. } => false,
        }
    }

    /// What the header says of the address before it, if there is one ([`Label`]).
    pub fn label(&self) -> Option<Label> {
        let security = self.address()?.security();
        let load = self.load_state();
        // A page that came and does not run, or came in part, is there all the same.
        let is_there = self.guest.borrow().frame_inert().is_some()
            || matches!(
                &load,
                LoadState::Loading {
                    progress: Progress::Rest,
                    ..
                } | LoadState::Failed {
                    error: TabError::Guest(_) | TabError::Cut(_),
                    last_good: true,
                    ..
                }
            );
        if let Some(word) = Label::of_failure(&load).filter(|_| !is_there) {
            return Some(Label::Failed(word));
        }
        let came = is_there || self.shows_its_page();
        Some(Label::Connection { security, came })
    }

    /// Whether what shows is a page of the address the header shows: not while the first of it is on its way, nor
    /// where that was stopped, whatever shows then.
    fn shows_its_page(&self) -> bool {
        let tab = match &self.slot {
            Slot::Open(tab) => tab,
            Slot::Web(web) => return web.phase == WebPhase::Loaded,
            _ => return false,
        };
        let guest = self.guest.borrow();
        // What a guest shows ends as soon as the tab goes on.
        if guest.data_shown().is_some() || guest.frame_shown().is_some() {
            return true;
        }
        let tab = tab.borrow();
        let shown = tab.shown_path();
        shown.is_some() && shown == self.address().map(|address| &*address.path)
    }

    /// What the browser says below the header, if the address the header shows did not bring what shows there:
    /// what was typed is no address, or a page shows that came with `banner`, or that is not the one of the
    /// address, for the user stopped that ([`Strip`]).
    pub fn strip(&self, banner: Option<&TabError>) -> Option<Strip> {
        if let Typing::Refused { error } = &self.typing {
            return Some(Strip::refused(error));
        }
        let asked = self.address()?;
        let shown = self.runtime_tab().and_then(|tab| {
            let tab = tab.borrow();
            tab.shown_path().map(str::to_owned)
        });
        match banner {
            // The notice line says more of it, until the user has read it.
            Some(TabError::Guest(_)) if self.notice_is_of_program() => None,
            Some(TabError::Guest(_)) => {
                let page = self.guest_page();
                let runs = page.is_some_and(|page| page.state().stopped().is_none());
                Some(Strip::of_program(runs))
            }
            Some(error) => Some(Strip::of(error, asked, shown.as_deref())),
            None => {
                let is_over = self.started.is_none()
                    && matches!(self.load_state(), LoadState::Ready { .. })
                    && !self.shows_its_page();
                let shown = shown.filter(|_| is_over)?;
                Some(Strip::stopped(asked, &shown))
            }
        }
    }

    /// Whether the notice line says why the program of the page does not run.
    fn notice_is_of_program(&self) -> bool {
        let Some(notice) = &self.notice else {
            return false;
        };
        let trouble = self.guest_trouble();
        let trouble = trouble.map(|(step, why)| crate::guest::failure_notice(step, &why));
        let again = match self.guest.borrow().why_inert() {
            Some(Inert::NotStartedAgain(why)) => Some(rweb_runtime::guest::not_started_again(why)),
            _ => None,
        };
        let mut said = trouble.into_iter().chain(again);
        said.any(|said| notice.starts_with(&said))
    }

    /// That the site's server said the load failed, in the browser's words.
    fn server_failed(&self) -> Option<String> {
        match self.runtime_tab()?.borrow().state() {
            TabState::Failed {
                error: TabError::Server { status, .. },
                ..
            } => Some(format!("the server failed ({status})")),
            _ => None,
        }
    }

    /// Why the guest could not run ([`BrowserTab::guest_failure`]), as the notice line says it.
    fn guest_trouble(&self) -> Option<(GuestStep, String)> {
        let (step, reason) = self.guest_failure()?;
        let by_server = self.server_failed().filter(|_| step == GuestStep::Load);
        Some((step, by_server.unwrap_or(reason)))
    }

    /// What the URL bar shows.
    pub fn url_bar(&self) -> UrlBar {
        UrlBar::of(&self.typing, &self.load_state())
    }

    /// What the user is doing with the URL bar.
    pub fn typing(&self) -> &Typing {
        &self.typing
    }

    /// Moves the URL bar's own state.
    pub fn type_event(&mut self, event: TypingEvent) {
        self.typing.apply(event);
    }

    /// Opens what the user typed: a navigation, or `None` (and the bar shows why) when the
    /// address is refused.
    pub fn submit(&mut self, text: &str) -> Option<Nav> {
        match Address::parse(text) {
            Ok(address) => Some(self.go(address, How::Push, Start::user(Undo::Discard))),
            Err(refused) => {
                self.typing.apply(TypingEvent::Refused(refused.0));
                None
            }
        }
    }

    /// Opens `address` as a new entry (as the user would).
    pub fn open(&mut self, address: Address) -> Nav {
        self.go(address, How::Push, Start::user(Undo::Discard))
    }

    /// Follows a link of the shown page (a document's `href`): resolved against the page's
    /// path; a link the runtime refuses (another scheme, plain HTTP off loopback) is `Err`.
    /// A link to another site goes as a cross-site navigation (its `SameSite=Strict` cookies
    /// stay out); a link the policy opens outside the browser goes there (the notice line
    /// says so) and is `Err` with that.
    ///
    /// When the runtime holds the link's answer, fetched ahead ([`BrowserTab::fetch_ahead`]),
    /// it shows at once, with no request before it, and the load takes the page over (see
    /// [`crate::guest`]).
    pub fn follow_link(&mut self, href: &str) -> Result<Nav, String> {
        let t = self.runtime_tab().ok_or("no page is open")?;
        let origin = t.context().origin.clone();
        let target = self.resolve(href)?;
        let ahead = match &target {
            NavTarget::Path(path) => t.take_ahead(path),
            NavTarget::External { .. } => None,
        };
        self.link_out(Address::of_target(&origin, &target), ahead)
    }

    /// Reads what the page shown names (a link, an image, where it asks to go) from where the
    /// page is: the one place that says what a relative one is relative to.
    fn resolve(&self, target: &str) -> Result<NavTarget, String> {
        let t = self.runtime_tab().ok_or("no page is open")?;
        let path = {
            let tab = t.borrow();
            let cell = self.guest.borrow();
            // What shows before its load has it (its first frame, or what was fetched ahead)
            // is of the page on its way; when that did not come, of the tab's address.
            let early = cell.data_shown().is_some()
                || cell.frame_shown().is_some()
                || cell.frame_inert().is_some();
            let path = if early {
                let address = || self.address().map(|a| a.path.as_str());
                tab.state().path().or_else(address)
            } else {
                tab.shown_path()
            };
            path.unwrap_or("/").to_owned()
        };
        rweb_runtime::nav::resolve(&t.context().origin, &path, target).map_err(|e| e.to_string())
    }

    /// Starts fetching ahead the page a link of the page shown points to (`href`), for the
    /// user may follow it: see `rweb_runtime::ahead`. Never while the tab is hidden, and only
    /// for a page the Rust engine shows and has loaded ([`BrowserTab::is_settled`]); the
    /// runtime refuses the rest (another origin, the page shown, a bound). The window polls
    /// the returned future.
    pub fn fetch_ahead(
        &self,
        href: &str,
    ) -> Result<LocalFuture<rweb_runtime::ahead::AheadPhase>, rweb_runtime::ahead::NotFetched> {
        use rweb_runtime::ahead::NotFetched;
        if self.hidden {
            return Err(NotFetched::Hidden);
        }
        match self.runtime_tab() {
            Some(t) if self.is_settled() => t.fetch_ahead(href),
            _ => Err(NotFetched::NotShowing),
        }
    }

    /// Where on the page's origin the image at `src` of the page shown is: read as a link of
    /// the page is ([`BrowserTab::follow_link`]), and refused, with why, when it is on another
    /// origin (a page reaches those only through capabilities).
    pub fn image_path(&self, src: &str) -> Result<String, String> {
        match self.resolve(src)? {
            NavTarget::Path(path) => Ok(path),
            NavTarget::External { origin, .. } => Err(format!("it is on another origin, {origin}")),
        }
    }

    /// The user may follow a link of the page shown (`href`): what [`crate::ahead`] says is
    /// done ahead of it is started. Never while the tab is hidden, and to another origin only
    /// where following it would go in this browser.
    pub(crate) fn may_follow(&self, href: &str) -> Result<Ahead, NotAhead> {
        if self.hidden {
            return Err(NotAhead::Hidden);
        }
        let t = self.runtime_tab().ok_or(NotAhead::NotShowing)?;
        let origin = &t.context().origin;
        let target = self.resolve(href).map_err(NotAhead::BadLink)?;
        let address = Address::of_target(origin, &target);
        if address.origin == *origin {
            let fetch = self.fetch_ahead(href);
            return fetch.map(Ahead::Page).map_err(NotAhead::NotFetched);
        }
        match self.decide_link(&address.url()) {
            Decision::RustEngine { .. } | Decision::ShowInWebSurface => {
                let opening = self.runtime.connect_ahead(&address.origin);
                Ok(Ahead::Connection(opening))
            }
            Decision::OpenExternally | Decision::Blocked(_) => Err(NotAhead::NotAllowed),
        }
    }

    /// Says whether the tab is hidden (it is not on screen, or its window is not): a hidden
    /// tab does nothing ahead, its page's timers wait until it is shown, and its page leaves no
    /// request with its server.
    pub fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
        self.seen = self.came;
        if let Some(page) = self.guest_page() {
            page.set_shown(!hidden);
        }
    }

    /// Whether a page came while the tab is hidden: the user has not seen it.
    pub fn has_news(&self) -> bool {
        self.hidden && self.came != self.seen
    }

    /// Whether the tab is hidden ([`BrowserTab::set_hidden`]).
    pub fn is_hidden(&self) -> bool {
        self.hidden
    }

    /// Whether the page shown is all here: its data is (or no more of it comes), or its guest is
    /// no longer on its way.
    /// Its links may be fetched ahead then.
    pub fn is_settled(&self) -> bool {
        let Some(t) = self.runtime_tab() else {
            return false;
        };
        let tab = t.borrow();
        match tab.state() {
            TabState::Held { .. } => self
                .guest_phase()
                .or_else(|| self.guest_progress())
                .is_some_and(|p| !p.pending()),
            state => state.is_loaded() && !tab.is_growing(),
        }
    }

    /// What the tab fetched ahead from the page shown, oldest first (for devtools).
    pub fn ahead(&self) -> Vec<rweb_runtime::ahead::AheadEntry> {
        self.runtime_tab().map(|t| t.ahead()).unwrap_or_default()
    }

    /// Navigates where the shown page's guest last asked to go since the last call, if it
    /// asked. Call it after every click and every batch of tasks.
    pub fn take_page_navigation(&mut self) -> Option<Nav> {
        let origin = self.runtime_tab()?.context().origin.clone();
        let guest = self.guest_page()?;
        let request = guest.take_navigation_requests().pop()?;
        let target = self.resolve(&request.target).ok()?;
        self.link_out(Address::of_target(&origin, &target), None)
            .ok()
    }

    /// The policy's decision on a link of the page shown to `url`, on another origin.
    fn decide_link(&self, url: &str) -> Decision {
        let from = self.current_url().unwrap_or_default();
        self.web.profile().decide(&FallbackRequest {
            url,
            kind: RequestKind::LinkOut,
            initiator: Initiator::Page(&from),
        })
    }

    /// A navigation the shown Rust page started, to `address`. `ahead` is the link's answer
    /// fetched ahead, if the runtime held one.
    fn link_out(&mut self, address: Address, ahead: Option<Rc<Held>>) -> Result<Nav, String> {
        let link = self.leave_by(address)?;
        let meanwhile = ahead.map_or(Meanwhile::Nothing, Meanwhile::Ahead);
        Ok(self.go_by(link, meanwhile))
    }

    /// What a navigation to `address` that the shown Rust page started goes with: the policy
    /// decides the engine and the cookie context when it leaves the page's origin. One it opens
    /// outside the browser goes there.
    fn leave_by(&mut self, address: Address) -> Result<PageLink, String> {
        let from = self.current_url().unwrap_or_default();
        let same_origin = self
            .runtime_tab()
            .is_some_and(|t| t.context().origin == address.origin);
        let site = if same_origin {
            SiteContext::SameSite
        } else {
            let url = address.url();
            match self.decide_link(&url) {
                Decision::RustEngine { site } => site,
                // Never for a link (it is the answer that decides on a web surface).
                Decision::ShowInWebSurface => SiteContext::CrossSiteNavigation,
                Decision::OpenExternally => {
                    let note = self.send_out(&url);
                    return Err(note);
                }
                Decision::Blocked(reason) => return Err(reason.explain().to_owned()),
            }
        };
        Ok(PageLink {
            address,
            from,
            site,
        })
    }

    fn go_by(&mut self, link: PageLink, meanwhile: Meanwhile) -> Nav {
        let start = Start {
            from: Some(link.from),
            site: link.site,
            hops: Vec::new(),
            undo: Undo::Discard,
        };
        self.go_with(link.address, How::Push, start, meanwhile)
    }

    /// Reads link `href` of the shown page for another tab to open ([`BrowserTab::open_link`]): by
    /// the rules of [`BrowserTab::follow_link`], with what it goes with, and why not when it is
    /// refused or went out of the browser. This tab stays where it is. Only a page the Rust engine
    /// shows has links to read: of an HTML page, in a web view, the browser sees none.
    pub fn read_link(&mut self, href: &str) -> Result<PageLink, String> {
        let origin = self.runtime_tab();
        let origin = origin.ok_or("no page is open whose links the browser can read")?;
        let origin = origin.context().origin.clone();
        let target = self.resolve(href)?;
        self.leave_by(Address::of_target(&origin, &target))
    }

    /// Opens a link another tab's page showed ([`BrowserTab::read_link`]), as a new entry. It is a
    /// navigation that page started, not the user: its cookies are the ones the link would carry.
    pub fn open_link(&mut self, link: PageLink) -> Nav {
        self.go_by(link, Meanwhile::Nothing)
    }

    /// Queues `url` for the system browser; the notice line says so (and it is returned).
    fn send_out(&mut self, url: &str) -> String {
        let note = match self.web.open_externally(url) {
            Ok(()) => format!("Opened in the system browser: {url}"),
            Err(e) => format!("Not opened in the system browser ({e}): {url}"),
        };
        self.notice = Some(note.clone());
        note
    }

    /// The current entry's URL.
    fn current_url(&self) -> Option<String> {
        self.address().map(Address::url)
    }

    /// Goes back one entry, if there is one.
    pub fn back(&mut self) -> Option<Nav> {
        self.traverse(-1)
    }

    /// Goes forward one entry, if there is one.
    pub fn forward(&mut self) -> Option<Nav> {
        self.traverse(1)
    }

    fn traverse(&mut self, delta: isize) -> Option<Nav> {
        let address = self.history.go(delta)?.address.clone();
        Some(self.go(
            address,
            How::Traverse(delta),
            Start::user(Undo::Step(-delta)),
        ))
    }

    /// Loads the current entry again: the address the tab says it is at, also after that did not load and
    /// the page before still shows. Which engine shows it is decided again.
    pub fn reload(&mut self) -> Option<Nav> {
        let address = self.address()?.clone();
        Some(self.go(address, How::Reload, Start::user(Undo::Stay)))
    }

    /// Stops the load in flight: the runtime abandons it and the last good page stays (a web
    /// surface is asked to stop, if its backend can). The window drops the [`Nav`] it was
    /// running.
    pub fn stop(&mut self) {
        self.generation += 1;
        self.started = None;
        // A guest on its way to the page the runtime tab holds fails: the page stays as it
        // shows (its first frame, not interactive) and says so. Stopped before the page was
        // held, the runtime tab goes back to its last good page, and the guest goes with the
        // navigation.
        let held = self.runtime_tab().and_then(|t| {
            let instance = t.borrow();
            match instance.state() {
                TabState::Held { page, .. } => Some((t.context().tab, *page)),
                _ => None,
            }
        });
        match held {
            Some(key) => {
                let mut cell = self.guest.borrow_mut();
                let epoch = cell.epoch();
                if cell.interrupt(epoch, key) {
                    self.notice = Some(crate::guest::failure_notice(
                        GuestStep::Interrupted,
                        "the load was stopped",
                    ));
                }
            }
            None => {
                let mut cell = self.guest.borrow_mut();
                let epoch = cell.epoch();
                if cell.starts_again(epoch) {
                    // The page before has no server to go back to: its last frame stays, with
                    // what the user entered.
                    const STOPPED: &str = "the load was stopped";
                    cell.load_failed(epoch, None, STOPPED.to_owned());
                    self.notice = Some(rweb_runtime::guest::not_started_again(STOPPED));
                } else {
                    cell.begin();
                }
            }
        }
        match &self.slot {
            Slot::Open(t) => t.cancel(),
            Slot::Web(w) => {
                // A backend that cannot stop says so; the load goes on, harmlessly.
                let _ = self.web.with_surface(w.surface, |s| s.stop());
            }
            _ => {}
        }
    }

    /// Starts a navigation to `address`: the one place a navigation begins. It always goes to
    /// the Rust engine first (see the module documentation).
    fn go(&mut self, address: Address, how: How, start: Start) -> Nav {
        self.go_with(address, how, start, Meanwhile::Nothing)
    }

    /// [`BrowserTab::go`], showing `meanwhile` at once when the navigation stays on the page's
    /// origin.
    fn go_with(&mut self, address: Address, how: How, start: Start, meanwhile: Meanwhile) -> Nav {
        self.generation += 1;
        self.typing.apply(TypingEvent::Navigated);
        self.notice = None;
        self.restarted = false;
        match how {
            How::Push => self.history.push(address.clone()),
            // What comes from there shows while the rest of it is on its way, and is not the first site's.
            How::Redirect => self.history.sent_on(address.clone()),
            How::Traverse(_) | How::Reload => {}
        }
        let entry = self.history.current().cloned();
        self.scroll_restore = match how {
            How::Traverse(_) => entry.as_ref().and_then(|e| e.scroll()),
            _ => None,
        };
        let site = start.site;
        self.started = Some((self.generation, start));
        let same_origin = self
            .runtime_tab()
            .is_some_and(|t| t.context().origin == address.origin);
        if !same_origin {
            self.close_slot();
            self.slot = match self.runtime.open_tab(&address.origin) {
                Ok(t) => Slot::Open(t),
                Err(e) => Slot::Crashed {
                    reason: e.to_string(),
                },
            };
        }
        // After the slot changed (closing one ends its guest too): the epoch this navigation's
        // guest writes with.
        let epoch = self.guest.borrow_mut().begin();
        let generation = self.generation;
        let Slot::Open(t) = &self.slot else {
            return Nav {
                generation,
                future: Box::pin(async { Ok(()) }),
                progress: None,
            };
        };
        let h = t.clone();
        match meanwhile {
            Meanwhile::Ahead(held) if same_origin => self.show_ahead(&h, epoch, &held),
            Meanwhile::PageBefore { page, held } if same_origin => {
                self.guest
                    .borrow_mut()
                    .advance(epoch, GuestMove::Frame(FrameMove::Hold { page, held }));
            }
            _ => {}
        }
        let path = address.path.clone();
        let runtime_step = entry.filter(|_| same_origin);
        let runtime_step = runtime_step.and_then(|entry| own_step(&h, &entry, how));
        let handle = h.clone();
        let guest = self
            .runtime
            .guest_engine()
            .is_some()
            .then(|| (self.guest.clone(), self.runtime.clone()));
        let cell = guest.as_ref().map(|(c, _)| c.clone());
        // Before anything of it runs: what the first poll below brings is a step too.
        let progress = Rc::new(Progressing::new(handle, cell));
        let future: LocalFuture<()> = Box::pin(async move {
            let load = async {
                match runtime_step {
                    Some(OwnStep::Reload) => h.reload().await,
                    Some(OwnStep::Stay) => {
                        h.show_last();
                    }
                    Some(OwnStep::Back) => {
                        h.back().await;
                    }
                    Some(OwnStep::Forward) => {
                        h.forward().await;
                    }
                    None => h.navigate_as(&path, site).await,
                }
            };
            // The module comes first in the stream: fetched and compiled while the rest of the
            // stream arrives.
            // The page's first frame, rendered by the server, shows as soon as it arrives:
            // before the module is fetched or compiled. It waits for the module's run, which
            // `prepare` begins on its first poll.
            let early = async {
                if let Some((cell, runtime)) = &guest
                    && let Some(offer) = h.announced_module().await
                {
                    let bytes = h.streamed_module(&offer.module);
                    let prepare = crate::guest::prepare(
                        cell.clone(),
                        epoch,
                        runtime.clone(),
                        h.context(),
                        offer,
                        bytes,
                    );
                    let frame = async {
                        if let Some(frame) = h.first_frame().await {
                            crate::guest::arrive(cell, epoch, runtime, frame);
                        }
                    };
                    join(prepare, frame).await;
                }
            };
            load_and(&h, load, early).await;
            if let Some((cell, runtime)) = guest {
                after_load(&h, cell, epoch, runtime).await;
            }
        });
        // Started here, not at the window's first poll: the runtime tab is fetching (or back
        // on a kept page) when this returns, so what the tab shows never lags the user's
        // action. The window's executor polls it again (with its own waker) from here on.
        let mut future: LocalFuture<Result<(), String>> = Box::pin(Guarded(future));
        let mut cx = Context::from_waker(std::task::Waker::noop());
        if let Poll::Ready(result) = future.as_mut().poll(&mut cx) {
            future = Box::pin(std::future::ready(result));
        }
        Nav {
            generation,
            future,
            progress: Some(progress),
        }
    }

    /// Shows `held`, the answer fetched ahead for the link the navigation of epoch `epoch`
    /// follows, as a page of its own id until the load takes over (see [`crate::guest`]). A
    /// frame whose bytes do not build a tree within the view format's limits is not shown.
    fn show_ahead(&self, h: &TabHandle, epoch: u64, held: &Held) {
        let show = match &held.page {
            HeldPage::Frame(bytes) => {
                let mut tree = Tree::new();
                if tree
                    .apply_snapshot(bytes, &rweb_view::Limits::DEFAULT)
                    .is_err()
                {
                    return;
                }
                HeldShow::Frame {
                    bytes: tree.snapshot().into(),
                    tree: Rc::new(tree),
                    max_clicks: self.runtime.limits().guest.max_queued_events,
                }
            }
            HeldPage::Data(data) => HeldShow::Data(data.clone()),
        };
        let page = h.borrow_mut().reserve_page();
        self.guest.borrow_mut().apply(
            epoch,
            GuestMove::Frame(FrameMove::Hold { page, held: show }),
        );
    }

    /// A navigation of generation `generation` resolved with `result` (its future's output):
    /// the router. [`Finished::Overtaken`] (and nothing changed) when a newer one started
    /// since; else what the answer decided (see the module documentation).
    pub fn finished(&mut self, generation: u64, result: Result<(), String>) -> Finished {
        if generation != self.generation {
            return Finished::Overtaken;
        }
        // Taken on every outcome, so nothing of this navigation outlives it.
        let start = match self.started.take() {
            Some((g, start)) if g == generation => start,
            _ => Start::user(Undo::Stay),
        };
        if let Err(reason) = result {
            self.crash(reason);
            return Finished::Taken;
        }
        let Slot::Open(t) = &self.slot else {
            return Finished::Taken;
        };
        let h = t.clone();
        let ctx = h.context().clone();
        let failed = match h.borrow().state() {
            TabState::Failed { error, .. } => Some(error.clone()),
            _ => None,
        };
        if let Some((page, landed)) = loaded_page(&h) {
            // Frames: this origin runs Rust pages.
            self.web.profile().note_served_frames(&ctx.origin);
            self.enter_page(&ctx, page, landed);
            self.came += 1;
        }
        let elsewhere = matches!(
            failed,
            Some(TabError::NotFrames { .. } | TabError::Redirected { .. })
        );
        if self.restarted {
            self.say_restarted(elsewhere);
        } else if let Some((step, reason)) = self.guest_trouble()
            // The page area says that nothing came, or the strip over what still shows.
            && step != GuestStep::Load
        {
            self.notice = Some(crate::guest::failure_notice(step, &reason));
        }
        // What was entered in a page that is gone is said wherever its address leads.
        let said = self.notice.clone().filter(|_| self.restarted && elsewhere);
        let finished = match failed {
            Some(TabError::NotFrames { url, content_type }) if is_html(&content_type) => {
                self.route_html(url, start)
            }
            Some(TabError::Redirected { url, location, .. }) => {
                self.follow_redirect(url, &location, start)
            }
            _ => Finished::Taken,
        };
        if said.is_some() {
            self.notice = said;
        }
        finished
    }

    /// The page its server no longer had was loaded again: how that went, on the notice line.
    /// What the user entered and the fresh page has no place for is said there, and whole in
    /// the diagnostics. `elsewhere`: its address answered with something this engine does not
    /// show, so the page area shows neither page.
    fn say_restarted(&mut self, elsewhere: bool) {
        use rweb_runtime::guest::{entered, not_started_again, started_again};
        let failed = self.guest_trouble();
        let left = {
            let cell = self.guest.borrow();
            match cell.frame_inert() {
                // Its controls go with the frame.
                Some((_, tree, controls)) if elsewhere => {
                    controls.restarted(&tree, &Tree::new()).left
                }
                _ => cell.left().to_vec(),
            }
        };
        self.diagnose(left.iter().map(|l| {
            let label = l.label.as_deref().unwrap_or("a field");
            let text = match &l.value {
                ControlValue::Text(t) | ControlValue::Chosen(Some(t)) => t.clone(),
                other => format!("{other:?}"),
            };
            Diagnostic::general(
                "view",
                format!("entered in {label} before the page was started again: {text}"),
            )
        }));
        self.notice = Some(match failed {
            Some(_) if elsewhere && left.is_empty() => {
                "This page's server no longer had it, and its address answers something else now."
                    .to_owned()
            }
            Some(_) if elsewhere => format!(
                "This page's server no longer had it, and its address answers something else now. \
                 You had entered: {}",
                entered(&left)
            ),
            Some((_, reason)) => not_started_again(&reason),
            None => started_again(&left),
        });
    }

    /// The current history entry shows page `page` of the runtime tab, at the path the
    /// fetcher's redirects ended at. Again for the same page, nothing changes.
    fn enter_page(&mut self, ctx: &TabContext, page: PageId, landed: Option<String>) {
        if let Some(path) = landed {
            self.history.landed(Address {
                origin: ctx.origin.clone(),
                path,
            });
        }
        self.history.shown_by(ctx.tab, page);
    }

    /// The Rust engine's answer at `url` was an HTML page: the policy decides.
    fn route_html(&mut self, url: String, start: Start) -> Finished {
        let decision = self.web.profile().decide(&FallbackRequest {
            url: &url,
            kind: RequestKind::HtmlAnswer,
            initiator: start.initiator(),
        });
        match decision {
            Decision::ShowInWebSurface => {
                self.show_on_web(url);
                Finished::Taken
            }
            Decision::OpenExternally => self.opened_externally(url, start.undo),
            Decision::Blocked(reason) => {
                self.land(&url);
                self.block(url, NotShown::Policy(reason));
                Finished::Taken
            }
            // Never for an answer: the error page (not a frame stream) stays.
            Decision::RustEngine { .. } => Finished::Taken,
        }
    }

    /// The current entry is at `url` after all (where the fetcher's redirects ended).
    fn land(&mut self, url: &str) {
        if let Ok(address) = Address::parse(url) {
            self.history.landed(address);
        }
    }

    /// Opens a web surface at `url` for the current entry, scrolled where the entry last was.
    /// A known Rust origin's own HTML page gets that origin's cookies; any other, none.
    fn show_on_web(&mut self, url: String) {
        self.land(&url);
        if !self.web.has_backend() {
            self.block(url, NotShown::NoWebView);
            return;
        }
        let cookies = self.web.profile().cookies_for_surface(&url);
        let scroll = self
            .history
            .current()
            .map(|e| e.web_scroll())
            .unwrap_or_default();
        self.close_slot();
        match self.web.open(self.key, &url, scroll, cookies) {
            Ok(surface) => {
                self.slot = Slot::Web(WebSlot {
                    surface,
                    phase: WebPhase::Opening,
                    title: None,
                });
                self.history.shown_on_web();
            }
            Err(e) => {
                self.slot = Slot::Blocked {
                    address: url,
                    reason: NotShown::WebViewFailed(e.to_string()),
                }
            }
        }
    }

    /// Shows that `address` was not shown, and why.
    fn block(&mut self, address: String, reason: NotShown) {
        self.close_slot();
        self.slot = Slot::Blocked { address, reason };
    }

    /// The policy sent `url` to the system browser: the tab stays where it was. The runtime
    /// tab shows its last good page again when it kept one; otherwise the page before is
    /// loaded again ([`Finished::Continue`]), or, for a reload, the tab says where the page
    /// went.
    fn opened_externally(&mut self, url: String, undo: Undo) -> Finished {
        self.send_out(&url);
        let kept = match &self.slot {
            Slot::Open(t) => t.withdraw() && matches!(t.borrow().state(), TabState::Ready { .. }),
            _ => false,
        };
        match undo {
            Undo::Discard => self.history.discard_current(),
            Undo::Step(d) => {
                self.history.go(d);
            }
            Undo::Stay => {}
        }
        if kept {
            return Finished::Taken;
        }
        let back = self.address().cloned().filter(|_| undo != Undo::Stay);
        match back {
            Some(address) => {
                let notice = self.notice.take();
                let nav = self.go(address, How::Reload, Start::user(Undo::Stay));
                self.notice = notice;
                Finished::Continue(nav)
            }
            None if self.history.current().is_none() => {
                self.close_slot();
                self.slot = Slot::Empty;
                Finished::Taken
            }
            None => {
                self.block(url, NotShown::OpenedExternally);
                Finished::Taken
            }
        }
    }

    /// The Rust engine's answer at `url` redirects to `location` on another origin: a new
    /// navigation there, decided by the policy as a link from `url`, cross-site from the
    /// first hop that changes site on, bounded and refused when it loops.
    fn follow_redirect(&mut self, url: String, location: &str, mut start: Start) -> Finished {
        let target = match parse_url(&url) {
            Ok(base) => rweb_runtime::nav::resolve(&base.origin(), &base.path, location)
                .map(|t| Address::of_target(&base.origin(), &t).url())
                .unwrap_or_else(|_| location.to_owned()),
            Err(_) => location.to_owned(),
        };
        if target == url || start.hops.contains(&target) {
            self.block(target, NotShown::RedirectLoop);
            return Finished::Taken;
        }
        start.hops.push(url.clone());
        if start.hops.len() > MAX_CROSS_ORIGIN_REDIRECTS {
            self.block(target, NotShown::TooManyRedirects);
            return Finished::Taken;
        }
        let decision = self.web.profile().decide(&FallbackRequest {
            url: &target,
            kind: RequestKind::LinkOut,
            initiator: Initiator::Page(&url),
        });
        let site = match decision {
            Decision::RustEngine { site } => site,
            Decision::ShowInWebSurface => SiteContext::CrossSiteNavigation,
            Decision::OpenExternally => return self.opened_externally(target, start.undo),
            Decision::Blocked(reason) => {
                self.block(target, NotShown::Policy(reason));
                return Finished::Taken;
            }
        };
        let Ok(address) = Address::parse(&target) else {
            self.block(target, NotShown::Policy(BlockReason::MalformedUrl));
            return Finished::Taken;
        };
        start.site = match (start.site, site) {
            (SiteContext::SameSite, SiteContext::SameSite) => SiteContext::SameSite,
            _ => SiteContext::CrossSiteNavigation,
        };
        start.from = Some(url);
        Finished::Continue(self.go(address, How::Redirect, start))
    }

    /// Acts on what the tab's web surface sent since the last call, oldest first: the
    /// window calls it when its embedder's signal fires. A navigation the surface handed back
    /// to the Rust engine is returned for the window to run (anything the surface sent after
    /// it is dropped with the surface).
    pub fn serve_web(&mut self) -> Option<Nav> {
        loop {
            let Slot::Web(w) = &self.slot else {
                return None;
            };
            let surface = w.surface;
            let item = self.web.take_next(surface)?;
            if let Some(nav) = self.on_surface(surface, item) {
                return Some(nav);
            }
        }
    }

    /// One item surface `surface` sent: dropped unless it comes from the surface's current
    /// web view.
    fn on_surface(&mut self, surface: SurfaceId, item: Inbound) -> Option<Nav> {
        let generation = item.generation();
        if self.web.generation(surface) != Some(generation) {
            return None;
        }
        match item {
            Inbound::Intercepted { verdict, .. } => self.on_verdict(surface, verdict),
            Inbound::Event(event) => self.on_event(surface, event),
        }
    }

    fn on_verdict(&mut self, surface: SurfaceId, verdict: NavigationVerdict) -> Option<Nav> {
        match verdict {
            NavigationVerdict::Proceed => None,
            NavigationVerdict::HandBack { url, site } => self.hand_back(surface, &url, site),
            NavigationVerdict::OpenExternally { url } => {
                self.send_out(&url);
                None
            }
            NavigationVerdict::Block { url, reason } => {
                self.notice = Some(format!("Not opened: {} {url}", reason.explain()));
                None
            }
            NavigationVerdict::RefuseFrame { reason } => {
                self.notice = Some(format!(
                    "A frame of this page was not loaded: {}",
                    reason.explain()
                ));
                None
            }
        }
    }

    /// The page in `surface` went to `url`, which the Rust engine shows: the surface's
    /// cookies for it enter the jar (and an ephemeral profile's surface forgets the rest),
    /// the surface closes, and the Rust engine opens `url` in cookie context `site`.
    fn hand_back(&mut self, surface: SurfaceId, url: &str, site: SiteContext) -> Option<Nav> {
        let Ok(address) = Address::parse(url) else {
            self.notice = Some(format!("This address cannot be opened here: {url}"));
            return None;
        };
        let from = self.current_url();
        if let Err(e) = self.web.bring_cookies_back(surface, url) {
            self.notice = Some(format!("The web page's cookies did not come back: {e}"));
        }
        let start = Start {
            from,
            site,
            hops: Vec::new(),
            undo: Undo::Discard,
        };
        let notice = self.notice.take();
        let nav = self.go(address, How::Push, start);
        self.notice = notice;
        Some(nav)
    }

    fn on_event(&mut self, surface: SurfaceId, event: SurfaceEvent) -> Option<Nav> {
        match event {
            SurfaceEvent::LoadStarted { generation, url } => {
                self.web.committed(surface, generation, &url);
                let opening = self.change_web(|w| {
                    let opening = w.phase == WebPhase::Opening;
                    w.phase = WebPhase::Loading;
                    w.title = None;
                    opening
                });
                if let Ok(address) = Address::parse(&url) {
                    if opening == Some(true) {
                        self.history.landed(address);
                    } else if self.address() != Some(&address) {
                        self.history.push(address);
                        self.history.shown_on_web();
                    }
                }
                None
            }
            SurfaceEvent::LoadFinished { .. } => {
                self.change_web(|w| w.phase = WebPhase::Loaded);
                self.came += 1;
                None
            }
            SurfaceEvent::TitleChanged { title, .. } => {
                self.change_web(|w| w.title = Some(title.as_str().to_owned()));
                None
            }
            SurfaceEvent::Scrolled { generation, scroll } => {
                if self.web.scrolled(surface, generation, scroll) {
                    self.history.note_web_scroll(scroll);
                }
                None
            }
            SurfaceEvent::NewWindowRequested { generation, url } => {
                // No new windows: the address is judged as the page going there itself.
                let verdict = self.web.profile().judge(&NavigationRequest {
                    generation,
                    url: url.clone(),
                    frame: Frame::Top,
                    by_browser: false,
                    from: self.current_url(),
                });
                match verdict {
                    NavigationVerdict::Proceed => {
                        if let Err(e) = self.web.navigate(surface, &url) {
                            self.notice = Some(format!("Not opened ({e}): {url}"));
                        }
                        None
                    }
                    verdict => self.on_verdict(surface, verdict),
                }
            }
            SurfaceEvent::ContentProcessEnded { .. } => {
                self.close_slot();
                self.slot = Slot::Crashed {
                    reason: "the web page's content process ended; reload to open it again".into(),
                };
                None
            }
            SurfaceEvent::Failed { error, .. } => {
                // The web view was never made: the same outcome as a backend that refuses at
                // once (see `show_on_web`).
                let address = self.current_url().unwrap_or_default();
                self.block(address, NotShown::WebViewFailed(error.to_string()));
                None
            }
        }
    }

    /// Changes the web slot with `f`, if the slot is one.
    fn change_web<R>(&mut self, f: impl FnOnce(&mut WebSlot) -> R) -> Option<R> {
        match &mut self.slot {
            Slot::Web(w) => Some(f(w)),
            _ => None,
        }
    }

    /// The notice line, if any (cleared by the next navigation or [`BrowserTab::dismiss_notice`]). The
    /// browser's own words come first in it, for a row may have no room for more than its beginning:
    /// what a page or its server has a say in, such as an address, comes after them.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Shows `text` on the notice line (the window's own messages, such as a web inspector
    /// that did not open).
    pub fn set_notice(&mut self, text: String) {
        self.notice = Some(text);
    }

    /// Clears the notice line.
    pub fn dismiss_notice(&mut self) {
        self.notice = None;
    }

    /// Where page `page` should scroll to after a back or forward, taken once. It is the place
    /// of the page gone back to: while that one loads, the page shown meanwhile has none.
    pub fn take_scroll_restore(&mut self, page: PageId) -> Option<ScrollAnchor> {
        let meanwhile = self.runtime_tab().is_some_and(|t| {
            let t = t.borrow();
            !t.state().is_loaded() && t.state().shown() == Some(page)
        });
        if meanwhile {
            return None;
        }
        self.scroll_restore.take()
    }

    /// Records where the shown document page is scrolled to, for back and forward. A page may
    /// be drawn, and left, before its load reported back ([`BrowserTab::finished`]): its
    /// history entry takes it here then.
    pub fn note_scroll(&mut self, page: PageId, anchor: ScrollAnchor) {
        let Some(h) = self.runtime_tab().cloned() else {
            return;
        };
        let ctx = h.context().clone();
        if let Some((loaded, landed)) = loaded_page(&h)
            && loaded == page
        {
            self.enter_page(&ctx, page, landed);
        }
        self.history.note_scroll(ctx.tab, page, anchor);
    }

    /// Renders the page: what the page area shows. A panic closes the runtime tab (see the
    /// module documentation).
    pub fn render(&mut self) -> PageView {
        self.render_after(None)
    }

    /// [`BrowserTab::render`] for whoever drew document page `have`, or the first blocks of it: that
    /// page of that runtime tab, and how many. While it is what the tab shows, the output is
    /// [`PageOutput::More`]: what is new of it costs what came, not what is there.
    pub fn render_after(&mut self, have: Option<(TabId, PageId, usize)>) -> PageView {
        if let Slot::Open(_) = &self.slot {
            // A document or scene fetched ahead shows until the load has the page.
            let held = self.guest.borrow().data_shown();
            if let Some((page, data)) = held {
                if self.runtime_loading() {
                    return PageView::Page {
                        page,
                        output: match &*data {
                            PageData::Document(d) => PageOutput::Document(d.clone()),
                            PageData::Scene(s) => PageOutput::Scene(s.clone()),
                        },
                        banner: None,
                    };
                }
                let view = self.render_runtime(None);
                self.take_over_by_load(&view);
                return view;
            }
            let framed = self.guest.borrow().frame_shown();
            if let Some((page, tree)) = framed {
                // The server's first frame (or the one fetched ahead) shows until the guest
                // takes over, or the load brought another kind of page.
                let epoch = self.guest.borrow().epoch();
                if self.guest.borrow().has_run(epoch)
                    || self.runtime_loading()
                    || self.no_guest_offered()
                {
                    let controls = self.guest.borrow().frame_controls().unwrap_or_default();
                    return PageView::Page {
                        page,
                        output: PageOutput::Element(PageFrame::with_controls(tree, controls)),
                        banner: None,
                    };
                }
                let view = self.render_runtime(None);
                self.take_over_by_load(&view);
                return view;
            }
            if let Some((page, tree, controls)) = self.guest.borrow().frame_inert() {
                // The guest could not run, or the page could not be started again: its frame
                // stays, not interactive.
                return PageView::Page {
                    page,
                    output: PageOutput::Element(
                        PageFrame::with_controls(tree, controls).interactive(false),
                    ),
                    banner: self.guest.borrow().why_inert().map(not_interactive),
                };
            }
            // A load that failed shows the tab's own error (its heading, its last good page).
            if let Some((step, reason)) =
                self.guest_failure().filter(|(s, _)| *s != GuestStep::Load)
            {
                return PageView::Error(guest_error(crate::guest::failure_notice(step, &reason)));
            }
            if self.guest_phase().is_some_and(|p| p.pending()) {
                // The guest is on its way, and no frame came.
                return PageView::Blank;
            }
            if self.guest_page().is_some() {
                return self.render_guest();
            }
        }
        self.render_runtime(have)
    }

    /// Whether the runtime tab's load failed because the page came with no guest module it
    /// could run (see [`crate::guest`]).
    fn no_guest_offered(&self) -> bool {
        self.runtime_tab().is_some_and(|t| {
            matches!(
                t.borrow().state(),
                TabState::Failed {
                    error: TabError::NoGuest(_),
                    ..
                }
            )
        })
    }

    /// Why the guest of the page shown could not run, if it could not: the run bound to the
    /// page the runtime tab holds, or the one ended for the load that failed (refused at its
    /// offer, or failed with the load, [`GuestStep::Load`]). The one definition the page area,
    /// the URL bar and the notice line read: the last without what the site's server has to say of it.
    pub fn guest_failure(&self) -> Option<(GuestStep, String)> {
        if let Some(GuestPhase::Failed { step, reason }) = self.guest_phase() {
            return Some((step, reason));
        }
        if self.runtime_failed() {
            return self.guest.borrow().failure();
        }
        None
    }

    /// Whether the runtime tab's load failed.
    fn runtime_failed(&self) -> bool {
        self.runtime_tab()
            .is_some_and(|t| matches!(t.borrow().state(), TabState::Failed { .. }))
    }

    /// Whether the rest of the page shown is arriving.
    pub fn is_growing(&self) -> bool {
        self.runtime_tab().is_some_and(|t| t.borrow().is_growing())
    }

    /// Whether the runtime tab is loading a page (or holds one for its guest).
    fn runtime_loading(&self) -> bool {
        self.runtime_tab().is_some_and(|t| {
            matches!(
                t.borrow().state(),
                TabState::Fetching { .. }
                    | TabState::AwaitingInput { .. }
                    | TabState::AwaitingData { .. }
                    | TabState::Held { .. }
            )
        })
    }

    /// The load has the page whose data (or frame), fetched ahead, showed: it takes over,
    /// replacing what was held only if it differs (see [`crate::guest`]).
    fn take_over_by_load(&mut self, view: &PageView) {
        let first = match view {
            PageView::Page {
                page,
                output: PageOutput::Document(d),
                banner: None,
            } => First::Data(*page, PageData::Document(d.clone())),
            PageView::Page {
                page,
                output: PageOutput::Scene(s),
                banner: None,
            } => First::Data(*page, PageData::Scene(s.clone())),
            _ => First::Nothing,
        };
        let mut cell = self.guest.borrow_mut();
        let epoch = cell.epoch();
        cell.apply(
            epoch,
            GuestMove::Frame(FrameMove::TakeOver {
                by: TakenBy::Load,
                first,
            }),
        );
    }

    /// What the runtime tab shows: a document (or what is new of the one in `have`) or a scene, or
    /// why not.
    fn render_runtime(&mut self, have: Option<(TabId, PageId, usize)>) -> PageView {
        let result = match &mut self.slot {
            Slot::Empty => return PageView::Blank,
            Slot::Crashed { reason } => return PageView::Crashed(reason.clone()),
            Slot::Blocked { address, reason } => {
                return PageView::Blocked {
                    url: address.clone(),
                    reason: reason.clone(),
                };
            }
            Slot::Web(w) => {
                return PageView::Web {
                    surface: w.surface,
                    url: self
                        .history
                        .current()
                        .map(|e| e.address.url())
                        .unwrap_or_default(),
                    title: w.title.clone(),
                    loading: w.phase != WebPhase::Loaded,
                };
            }
            Slot::Open(t) => {
                if let Some((tab, page, blocks)) = have
                    && tab == t.context().tab
                    && let Some(new) = t.borrow().grown(page, blocks)
                {
                    return PageView::Page {
                        page,
                        output: PageOutput::More(new.blocks),
                        banner: new.banner,
                    };
                }
                catch_unwind(AssertUnwindSafe(|| t.view()))
            }
        };
        let view = match result {
            Ok(v) => v,
            Err(panic) => {
                self.crash(panic_message(&*panic));
                return self.render();
            }
        };
        let (page, data, banner) = match view {
            View::Blank => return PageView::Blank,
            View::Error(e) => return PageView::Error(e),
            View::Page { page, data, banner } => (page, data, banner),
        };
        let output = match data {
            PageData::Document(d) => PageOutput::Document(d),
            PageData::Scene(s) => PageOutput::Scene(s),
        };
        PageView::Page {
            page,
            output,
            banner,
        }
    }

    /// What a guest that runs (or ran, then stopped) shows: its last frame, with why it
    /// stopped or why its last batch could not be drawn.
    fn render_guest(&mut self) -> PageView {
        let Some(guest) = self.guest_page() else {
            return PageView::Blank;
        };
        let banner = guest.banner().map(guest_error);
        let tree = guest.tree();
        if tree.is_empty() {
            return match banner {
                Some(e) => PageView::Error(e),
                None => PageView::Blank,
            };
        }
        // The page the runtime tab holds for it, whose id is the tab's own (the guest's is only
        // unique in the context it runs in).
        let Some((_, page)) = self.shown_key() else {
            return PageView::Blank;
        };
        PageView::Page {
            page,
            output: PageOutput::Element(
                PageFrame::with_controls(tree, guest.driver().controls())
                    .interactive(guest.state().stopped().is_none()),
            ),
            banner,
        }
    }

    /// Sets the limits the shown guest's later batches are applied with (by default the view
    /// format's, [`rweb_view::Limits::DEFAULT`]). A batch past them is not drawn: the last
    /// good frame stays, with why.
    pub fn set_view_limits(&mut self, limits: rweb_view::Limits) {
        if let Some(guest) = self.guest_page() {
            guest.driver().set_view_limits(limits);
        }
    }

    /// The node of the box with id `id` (`.id(..)`) in the page last drawn, the first in
    /// document order.
    pub fn page_node(&self, id: &str) -> Option<NodeId> {
        self.page_element(id, |node, _| node)
    }

    /// Where the element with id `id` of the page last drawn leads, when it is a link:
    /// following it is [`BrowserTab::follow_link`], and the page is not asked.
    pub fn link(&self, id: &str) -> Option<String> {
        self.page_element(id, |_, n| crate::page::link(n).map(str::to_owned))?
    }

    /// Where node `node` of the page last drawn leads, when it is a link.
    pub fn link_at(&self, node: NodeId) -> Option<String> {
        let tree = self.drawn_tree()?;
        tree.get(node)
            .and_then(crate::page::link)
            .map(str::to_owned)
    }

    /// The node of the page shown that key `stroke` activates now, if the page bound it
    /// ([`rweb_view::Controls::shortcut`]). What activates it is what a click on it does:
    /// [`BrowserTab::follow_link`] for a link, or [`BrowserTab::click_node`].
    pub fn shortcut(&mut self, stroke: &Keystroke<'_>) -> Option<NodeId> {
        match self.render() {
            PageView::Page {
                output: PageOutput::Element(frame),
                ..
            } => frame.controls().shortcut(frame.tree(), stroke),
            _ => None,
        }
    }

    fn page_element<R>(&self, id: &str, read: impl Fn(NodeId, &rweb_view::Node) -> R) -> Option<R> {
        let tree = self.drawn_tree()?;
        tree.walk()
            .find(|(_, n, _)| n.props().key() == Some(id))
            .map(|(node, n, _)| read(node, n))
    }

    /// The tree of the page last drawn: the first frame's while it shows, or the guest's.
    fn drawn_tree(&self) -> Option<Rc<rweb_view::Tree>> {
        let framed = {
            let cell = self.guest.borrow();
            cell.frame_shown()
                .map(|(_, tree)| tree)
                .or_else(|| cell.frame_inert().map(|(_, tree, _)| tree))
        };
        framed.or_else(|| self.guest_page().map(|guest| guest.tree()))
    }

    /// Whether `action` on the page last drawn is one the browser carries out by itself
    /// ([`Action::is_the_browsers`]).
    fn does_itself(&self, action: &Action) -> bool {
        self.drawn_tree()
            .is_some_and(|tree| action.is_the_browsers(&tree))
    }

    /// Carries out `action`, which [is the browser's](Self::does_itself): opens or closes a part of
    /// the page, or moves the focus. It does so whatever became of the page's code: before it runs,
    /// while it runs and once it stopped, or could not run. The page is told if it runs and asks to
    /// be.
    fn act_itself(&mut self, action: Action) -> Result<Tasks, Diagnostic> {
        self.opened += 1;
        let refused = |why: String| Diagnostic::general("view", why);
        let framed = {
            let cell = self.guest.borrow();
            cell.frame_shown().is_some() || cell.frame_inert().is_some()
        };
        let toggled = if framed {
            let mut cell = self.guest.borrow_mut();
            let epoch = cell.epoch();
            if cell.advance(epoch, GuestMove::Frame(FrameMove::Act(action))) {
                Ok(())
            } else {
                Err(refused("the page did not take that".to_owned()))
            }
        } else if let Some(guest) = self.guest_page() {
            match guest.driver().act(action) {
                // A page that stopped has nobody to tell.
                Ok(told) if told || guest.state().stopped().is_some() => Ok(()),
                Ok(_) => Err(refused(
                    "the event was not queued: too many wait".to_owned(),
                )),
                Err(e) => Err(refused(e.to_string())),
            }
        } else {
            Err(refused("the page has no controls".to_owned()))
        };
        match toggled {
            Ok(()) => Ok(self.tasks()),
            Err(d) => {
                self.diagnose([d.clone()]);
                Err(d)
            }
        }
    }

    /// Clicks the element with id `id` of the page last drawn ([`BrowserTab::click_node`]).
    pub fn click(&mut self, id: &str) -> Result<Tasks, Diagnostic> {
        let framed = {
            let cell = self.guest.borrow();
            cell.frame_shown().is_some() || cell.frame_inert().is_some()
        };
        let drawn = match self.guest_page() {
            _ if framed => true,
            Some(guest) => !guest.tree().is_empty(),
            None => false,
        };
        if !drawn {
            return Err(Diagnostic::general("view", "the page has not rendered"));
        }
        match self.page_node(id) {
            Some(node) => self.click_node(node),
            None => {
                let d = Diagnostic::general("view", format!("no element has id `{id}`"));
                self.diagnose([d.clone()]);
                Err(d)
            }
        }
    }

    /// Clicks node `node` of the page last drawn: the click goes to the page as event bytes;
    /// the tasks it spawned, as a future for the window to drive (then call
    /// [`BrowserTab::tasks_done`]). A node no longer in the page, or one without a handler, is
    /// a diagnostic and runs nothing.
    pub fn click_node(&mut self, node: NodeId) -> Result<Tasks, Diagnostic> {
        if self.does_itself(&Action::Activate(node)) {
            return self.act_itself(Action::Activate(node));
        }
        // A page whose guest could not run does nothing on a click, and queues none.
        if self.guest_failure().is_some() {
            let d =
                Diagnostic::general("guest", "the page does not respond: its module did not run");
            self.diagnose([d.clone()]);
            return Err(d);
        }
        // On the server's first frame, a click waits for the guest; one on a control or a
        // button is what the user does with it.
        let framed = self.guest.borrow().frame_shown();
        if let Some((_, tree)) = &framed
            && tree
                .get(node)
                .is_some_and(|n| crate::page::is_control(n.kind()))
        {
            return self.act(Action::Activate(node));
        }
        if let Some((_, tree)) = framed {
            let refused = if tree.get(node).is_none() {
                Some("the node is not in the page")
            } else {
                let mut cell = self.guest.borrow_mut();
                let epoch = cell.epoch();
                if cell.advance(epoch, GuestMove::Frame(FrameMove::Click(node))) {
                    None
                } else {
                    Some("the click was not queued: too many events wait")
                }
            };
            if let Some(why) = refused {
                let d = Diagnostic::general("guest", why);
                self.diagnose([d.clone()]);
                return Err(d);
            }
            return Ok(Tasks {
                tab: None,
                future: Box::pin(async { Ok(Vec::new()) }),
            });
        }
        if let Some(phase) = self.guest_phase() {
            let refused = match &phase {
                p if p.pending() => Some("the page's module is still starting".to_owned()),
                GuestPhase::Stopped(reason) => Some(format!("the page stopped: {reason}")),
                _ => None,
            };
            if let Some(why) = refused {
                let d = Diagnostic::general("guest", why);
                self.diagnose([d.clone()]);
                return Err(d);
            }
        }
        if let Some(guest) = self.guest_page() {
            // A control or a button says why it takes none (it is disabled or busy).
            if guest
                .tree()
                .get(node)
                .is_some_and(|n| crate::page::is_control(n.kind()))
            {
                return self.act(Action::Activate(node));
            }
            if !guest.click(node) {
                let d =
                    Diagnostic::general("guest", "the click was not queued: too many events wait");
                self.diagnose([d.clone()]);
                return Err(d);
            }
            return Ok(self.tasks());
        }
        // A document or scene page has no handlers: its links are followed by the window.
        let d = Diagnostic::general("view", "the page has no element that takes a click");
        self.diagnose([d.clone()]);
        Err(d)
    }

    /// Carries out what the user did with a control of the page last drawn
    /// (`docs/VIEW.md`, section 14): the one path every input of the page area takes. On the
    /// server's first frame it changes the frame's controls (a submit or a click on a button
    /// waits for the guest); on the guest's frame the guest driver carries it out and queues
    /// the events it sends. What the page refuses (a disabled control, a pending button, text
    /// past its bounds) is a diagnostic and changes nothing; the tasks the events wake, as a
    /// future for the window to drive.
    pub fn act(&mut self, action: Action) -> Result<Tasks, Diagnostic> {
        if self.does_itself(&action) {
            return self.act_itself(action);
        }
        if self.guest_failure().is_some() {
            let d =
                Diagnostic::general("guest", "the page does not respond: its module did not run");
            self.diagnose([d.clone()]);
            return Err(d);
        }
        let framed = self.guest.borrow().frame_shown().is_some();
        if framed {
            let mut cell = self.guest.borrow_mut();
            let epoch = cell.epoch();
            if cell.advance(epoch, GuestMove::Frame(FrameMove::Act(action))) {
                return Ok(Tasks {
                    tab: None,
                    future: Box::pin(async { Ok(Vec::new()) }),
                });
            }
            drop(cell);
            let d = Diagnostic::general("guest", "the page did not take that");
            self.diagnose([d.clone()]);
            return Err(d);
        }
        if let Some(phase) = self.guest_phase() {
            let refused = match &phase {
                p if p.pending() => Some("the page's module is still starting".to_owned()),
                GuestPhase::Stopped(reason) => Some(format!("the page stopped: {reason}")),
                _ => None,
            };
            if let Some(why) = refused {
                let d = Diagnostic::general("guest", why);
                self.diagnose([d.clone()]);
                return Err(d);
            }
        }
        let Some(guest) = self.guest_page() else {
            let d = Diagnostic::general("view", "the page has no controls");
            self.diagnose([d.clone()]);
            return Err(d);
        };
        match guest.driver().act(action) {
            Ok(true) => Ok(self.tasks()),
            Ok(false) => {
                let d = Diagnostic::general("guest", "the events were not queued: too many wait");
                self.diagnose([d.clone()]);
                Err(d)
            }
            Err(e) => {
                let d = Diagnostic::general("view", e.to_string());
                self.diagnose([d.clone()]);
                Err(d)
            }
        }
    }

    /// Asks the page last drawn for `rows` of its long list `list`, for where the user scrolled
    /// to (`rweb_host::guest::GuestDriver::viewport`): the tasks the question wakes, as a future
    /// for the window to drive. `None` when it is not asked: the server's first frame shows, or
    /// what produces the page takes nothing now. The window asks again then, when it still needs
    /// them.
    pub fn viewport(&self, list: NodeId, rows: RowRange) -> Option<Tasks> {
        if self.guest.borrow().frame_shown().is_some() {
            return None;
        }
        let guest = self.guest_page()?;
        guest.driver().viewport(list, rows).then(|| self.tasks())
    }

    /// The node of the page last drawn that has the keyboard focus, by its controls: the
    /// server's first frame's, or the guest's.
    pub fn control_focus(&self) -> Option<NodeId> {
        if let Some(controls) = self.guest.borrow().frame_controls() {
            return controls.focus().node();
        }
        self.guest_page().and_then(|g| g.driver().focus().node())
    }

    /// The text text input `node` of the page last drawn shows (`rweb_view::Controls::shown`).
    pub fn control_text(&self, node: NodeId) -> Option<String> {
        let shown = match self.guest.borrow().frame_shown() {
            Some((_, tree)) => self
                .guest
                .borrow()
                .frame_controls()
                .and_then(|c| c.shown(&tree, node)),
            None => self.guest_page().and_then(|g| g.driver().shown(node)),
        };
        match shown {
            Some(ControlValue::Text(t)) => Some(t),
            _ => None,
        }
    }

    /// The tasks the page queued and nobody drives yet, as a future for the window.
    pub fn tasks(&self) -> Tasks {
        if let Some(guest) = self.guest_page() {
            guest.set_shown(!self.hidden);
            let tab = Some(guest.context().tab);
            return Tasks {
                tab,
                future: Box::pin(Guarded(Box::pin(async move {
                    guest.settle().await;
                    Vec::new()
                }))),
            };
        }
        Tasks {
            tab: None,
            future: Box::pin(async { Ok(Vec::new()) }),
        }
    }

    /// What the page draws by itself, when it watches something on its server, as a future for the
    /// window to drive beside its [tasks](BrowserTab::tasks): over once the page has drawn, or
    /// has something else to do. The window drives the page's tasks then, and asks for this again.
    /// `None` when the page watches nothing. It keeps no page that is left.
    pub fn changes(&self) -> Option<Tasks> {
        let page = self.guest_page().filter(|p| p.watches())?;
        page.set_shown(!self.hidden);
        let tab = Some(page.context().tab);
        let page = Rc::downgrade(&page);
        let listening = std::future::poll_fn(move |cx| match page.upgrade() {
            // (What it waits for is the page's to keep: each time it is asked anew.)
            Some(page) => std::pin::pin!(page.listen()).poll(cx),
            None => Poll::Ready(()),
        });
        Some(Tasks {
            tab,
            future: Box::pin(Guarded(Box::pin(async move {
                listening.await;
                Vec::new()
            }))),
        })
    }

    /// How long from now something of the page is due
    /// ([`GuestDriver::next_due`](rweb_runtime::guest::GuestDriver::next_due)): the report of a
    /// text input after its quiet time, or one of the page's timers, which a hidden tab
    /// ([`BrowserTab::set_hidden`]) has none of. `None` when nothing waits. The window has a timer
    /// for it, and calls [`BrowserTab::due`] when it passes.
    pub fn next_due(&self) -> Option<Duration> {
        let page = self.guest_page()?;
        page.set_shown(!self.hidden);
        page.driver().next_due()
    }

    /// Hands the page what waited and is due, and returns the tasks that wakes.
    pub fn due(&self) -> Option<Tasks> {
        let page = self.guest_page()?;
        page.set_shown(!self.hidden);
        page.driver().tick().then(|| self.tasks())
    }

    /// A batch of tasks of runtime tab `tab` ended with `result`: their diagnostics are kept
    /// for devtools (when the tab still runs that runtime tab), a panic crashes the tab, and
    /// a navigation the page asked for meanwhile starts.
    pub fn tasks_done(
        &mut self,
        tab: Option<TabId>,
        result: Result<Vec<Diagnostic>, String>,
    ) -> Option<Nav> {
        let current = self.page_context().map(|c| c.tab);
        if tab.is_none() || tab != current {
            return None;
        }
        match result {
            Ok(diags) => self.diagnose(diags),
            Err(reason) => {
                self.crash(reason);
                return None;
            }
        }
        if let Some(nav) = self.reload_if_stale() {
            return Some(nav);
        }
        if let Some(nav) = self.reload_if_gone() {
            return Some(nav);
        }
        self.take_page_navigation()
    }

    /// The page is driven by its server, which no longer has it: loads the page again, once
    /// per navigation, else says the page is not kept live (the host core's rule,
    /// `rweb_runtime::guest::stale_step`; see [`crate::guest`]).
    fn reload_if_gone(&mut self) -> Option<Nav> {
        use rweb_runtime::guest::{NOT_LIVE, StaleStep, StopReason, stale_step};
        let key = self.shown_key()?;
        let page = self.guest.borrow().page(key)?;
        if page.state().stopped() != Some(&StopReason::ServerGone) {
            return None;
        }
        match stale_step(!self.restarted) {
            StaleStep::Outdated => {
                self.notice = Some(NOT_LIVE.to_owned());
                None
            }
            StaleStep::Reload => {
                // The page that is gone shows until the fresh one is there: what the user
                // entered, and enters meanwhile, moves to it (see [`crate::guest`]).
                let meanwhile = Meanwhile::PageBefore {
                    page: key.1,
                    held: HeldShow::Again {
                        tree: page.tree(),
                        controls: page.driver().controls(),
                        max_clicks: self.runtime.limits().guest.max_queued_events,
                    },
                };
                let address = self.address()?.clone();
                let start = Start::user(Undo::Stay);
                let nav = self.go_with(address, How::Reload, start, meanwhile);
                self.restarted = true;
                Some(nav)
            }
        }
    }

    /// Whether the page has work for the window to drive as its tasks
    /// ([`BrowserTab::tasks`]): a running guest's input and requests waiting for their
    /// answers, when nothing drives them yet.
    pub fn has_tasks(&self) -> bool {
        self.guest_page().is_some_and(|guest| guest.has_work())
    }

    /// A server function of the running guest was answered `stale`: loads the page again,
    /// once per module, else says the page is out of date (see the module documentation).
    fn reload_if_stale(&mut self) -> Option<Nav> {
        use rweb_runtime::guest::{OUTDATED, StaleStep, stale_step};
        let guest = self.guest_page()?;
        if guest.stale_answers() == 0 {
            return None;
        }
        let module = self.guest.borrow().module(self.shown_key()?)?;
        let first = !self.stale_marks.contains(&module);
        match stale_step(first) {
            StaleStep::Outdated => {
                self.notice = Some(OUTDATED.to_owned());
                None
            }
            StaleStep::Reload => {
                if self.stale_marks.len() >= MAX_STALE_MARKS {
                    self.stale_marks.pop_front();
                }
                self.stale_marks.push_back(module);
                let nav = self.reload()?;
                self.notice = Some("The site was updated; the page was loaded again.".to_owned());
                Some(nav)
            }
        }
    }

    /// The shown page's key: its runtime tab and page.
    fn shown_key(&self) -> Option<(TabId, PageId)> {
        let t = self.runtime_tab()?;
        let instance = t.borrow();
        let page = match instance.state() {
            TabState::Held { page, .. } | TabState::Ready { page } => *page,
            _ => instance.current_page()?,
        };
        Some((t.context().tab, page))
    }

    /// How the guest of the page shown stands, if the page announced one and this browser
    /// runs guests: the one definition (see [`crate::guest::GuestCell::phase`]).
    pub fn guest_phase(&self) -> Option<GuestPhase> {
        self.guest.borrow().phase(self.shown_key()?)
    }

    /// The state word of the smoke line for the page shown: `ready` once a guest runs the
    /// page (its runtime tab only holds the page for it then), `failed` when the guest could
    /// not run, otherwise the runtime tab's state name, and `none` without a runtime tab.
    pub fn state_word(&self) -> &'static str {
        if matches!(self.guest_phase(), Some(GuestPhase::Running)) {
            return "ready";
        }
        if self.guest_failure().is_some() {
            return "failed";
        }
        self.runtime_tab().map_or("none", |t| t.state_name())
    }

    /// How this tab's guest stands, whether or not its page is held yet: while the stream
    /// still arrives, its module is already fetched and compiled (see
    /// [`crate::guest::GuestCell::progress`]).
    pub fn guest_progress(&self) -> Option<GuestPhase> {
        self.guest.borrow().progress()
    }

    /// How this tab's page's first frame stands (the server's, or the answer fetched ahead for
    /// the link followed), if one came (see [`crate::guest`]).
    pub fn frame_phase(&self) -> Option<FramePhase> {
        self.guest.borrow().frame_phase()
    }

    /// Whether page `to` (the load's) continues page `from` (data fetched ahead for the link
    /// followed, shown until the load had the page; or the page before, started again): the
    /// window keeps its scroll.
    pub fn page_continues(&self, from: PageId, to: PageId) -> bool {
        self.guest.borrow().continues(from, to)
    }

    /// Where the controls of page `from` are in page `to`, which continues it: each node there,
    /// and here. The window moves its text fields along, with the focus and the caret.
    pub fn page_moved(&self, from: PageId, to: PageId) -> Option<Rc<[(NodeId, NodeId)]>> {
        self.guest.borrow().moved(from, to)
    }

    /// How many first frames (the server's, or answers fetched ahead) what took over replaced,
    /// in the tab's life.
    pub fn frames_replaced(&self) -> u64 {
        self.guest.borrow().replaced()
    }

    /// The guest page that produces the page shown: once it started, and unless it failed.
    pub fn guest_page(&self) -> Option<Rc<GuestPage>> {
        let key = self.shown_key()?;
        let cell = self.guest.borrow();
        match cell.phase(key)? {
            GuestPhase::Failed { .. } => None,
            _ => cell.page(key),
        }
    }

    /// What produces the page shown: see [`Producer`].
    pub fn producer(&self) -> Option<Producer> {
        let t = self.runtime_tab()?;
        if self.no_guest_offered() {
            return Some(Producer::NoModule);
        }
        if let Some((step @ GuestStep::Load, reason)) = self.guest_failure()
            && let Some(module) = self.guest.borrow().announced()
        {
            return Some(Producer::Guest {
                module,
                phase: GuestPhase::Failed { step, reason },
                from: None,
            });
        }
        let key = self.shown_key()?;
        let module = {
            let instance = t.borrow();
            if instance.data_page(key.1).is_some() {
                return Some(Producer::Data);
            }
            match instance.state() {
                TabState::Held { held, .. } => match &held.runs {
                    HeldRuns::Guest { module, .. } => {
                        rweb_runtime::guest::ModuleHash(module.module)
                    }
                    HeldRuns::Server(_) => {
                        return Some(Producer::Server {
                            phase: self.guest_phase().unwrap_or(GuestPhase::Starting),
                        });
                    }
                    HeldRuns::Nothing => return Some(Producer::NoModule),
                },
                _ => return None,
            }
        };
        let phase = self
            .guest_phase()
            .or_else(|| self.guest_progress())
            .unwrap_or(GuestPhase::Announced);
        Some(Producer::Guest {
            module,
            phase,
            from: self.guest.borrow().module_from(),
        })
    }

    /// The context of the page shown: the running guest's, or the runtime tab's. Its console,
    /// prompts, grants and tasks are the page's.
    pub fn page_context(&self) -> Option<Rc<TabContext>> {
        match self.guest_page() {
            Some(guest) => Some(guest.context().clone()),
            None => self.runtime_tab().map(|t| t.context()),
        }
    }

    /// The runtime tab this tab's pages load in: with a page's id, it says which page shows, the
    /// same before and after a guest takes the page over (which runs in a context of its own,
    /// [`BrowserTab::page_context`]).
    pub fn loads_in(&self) -> Option<TabId> {
        self.runtime_tab().map(|t| t.context().tab)
    }

    fn diagnose(&mut self, diags: impl IntoIterator<Item = Diagnostic>) {
        self.diagnostics.extend(diags);
        if self.diagnostics.len() > MAX_DIAGNOSTICS {
            let excess = self.diagnostics.len() - MAX_DIAGNOSTICS;
            self.diagnostics.drain(..excess);
        }
    }

    /// Diagnostics from the page's events and tasks, oldest first.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// The permission prompt this tab's page raised, if any: what the window shows below its
    /// URL bar.
    pub fn prompt(&self) -> Option<Prompt> {
        let tab = self.page_context()?.tab;
        self.runtime.grants().visible_for(tab).cloned()
    }

    /// How many permissions its page asks for that wait for an answer, [`BrowserTab::prompt`] among them.
    pub fn prompts_waiting(&self) -> usize {
        let Some(tab) = self.page_context().map(|page| page.tab) else {
            return 0;
        };
        let grants = self.runtime.grants();
        grants.prompts().filter(|prompt| prompt.tab == tab).count()
    }

    /// What the user granted the page's origin, as this tab sees it: the revocable pills.
    pub fn grants(&self) -> Vec<(Ask, GrantScope)> {
        let Some(ctx) = self.page_context() else {
            return Vec::new();
        };
        self.runtime.grants().granted(&ctx.origin, ctx.tab)
    }

    /// Revokes `ask` for the page's origin: tokens already handed out stop working.
    pub fn revoke(&self, ask: &Ask) -> bool {
        match self.page_context() {
            Some(ctx) => self.runtime.revoke_grant(&ctx.origin, ask),
            None => false,
        }
    }

    /// Closes the tab: its runtime tab (pages, grants, prompts, GPU account) or its web
    /// surface goes.
    pub fn close(&mut self) {
        self.generation += 1;
        self.started = None;
        self.close_slot();
        self.slot = Slot::Empty;
    }

    /// Closes what the slot holds (the runtime tab, or the web surface); the caller sets the
    /// slot next.
    fn close_slot(&mut self) {
        self.guest.borrow_mut().begin();
        match &self.slot {
            Slot::Open(t) => t.close(),
            Slot::Web(w) => self.web.close(w.surface),
            _ => {}
        }
    }

    fn crash(&mut self, reason: String) {
        self.close_slot();
        self.slot = Slot::Crashed {
            reason: format!("the page crashed: {reason}"),
        };
    }
}

impl Drop for BrowserTab {
    fn drop(&mut self) {
        self.close_slot();
    }
}

/// What produces a page (devtools show it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Producer {
    /// No code: the server sent the page's document or scene, which the tab draws as it came.
    Data,
    /// Nothing: the interactive page came with no guest module.
    NoModule,
    /// Its server: the page is driven by its server, as it stands.
    Server {
        /// How it stands.
        phase: GuestPhase,
    },
    /// Its guest module, as it stands.
    Guest {
        /// The module.
        module: rweb_runtime::guest::ModuleHash,
        /// How it stands.
        phase: GuestPhase,
        /// Where its bytes came from, once they verified.
        from: Option<rweb_runtime::guest::ModuleFrom>,
    },
}

impl Producer {
    /// One line saying what produces the page.
    pub fn describe(&self) -> String {
        match self {
            Self::Data => "drawn from the server's data (no code)".into(),
            Self::NoModule => "none (the server offered no guest module for it)".into(),
            Self::Server {
                phase: GuestPhase::Stopped(why),
            } => format!("driven by its server (stopped: {why})"),
            Self::Server { phase } => format!("driven by its server ({})", phase.name()),
            Self::Guest {
                phase:
                    GuestPhase::Failed {
                        step: GuestStep::Load,
                        reason,
                    },
                module,
                ..
            } => format!("guest module {module} (not run: the page's load failed: {reason})"),
            Self::Guest {
                phase: GuestPhase::Failed { step, reason },
                module,
                ..
            } => format!(
                "guest module {module} (failed: it could not be {}: {reason})",
                step.label()
            ),
            Self::Guest {
                module,
                phase,
                from: Some(from),
            } => format!(
                "guest module {module} ({}; module {})",
                phase.name(),
                from.name()
            ),
            Self::Guest {
                module,
                phase,
                from: None,
            } => format!("guest module {module} ({})", phase.name()),
        }
    }
}

/// What follows a load: the one place that decides how its guest's run goes on. A held page's
/// guest starts (its module prepared now if the stream's announcement was not seen early); a
/// page that came with no module the tab can run fails its run at the offer; a load that ended
/// any other way without the page (its stream failed, was cut short or was of another protocol
/// major, the server answered an error, the connection died) fails the run it announced, with
/// what the tab's error says (see [`crate::guest`]).
async fn after_load(h: &TabHandle, cell: Rc<RefCell<GuestCell>>, epoch: u64, runtime: Rc<Runtime>) {
    let tab = h.context().tab;
    let held = {
        let instance = h.borrow();
        match instance.state() {
            TabState::Held { page, held, .. } => Some((*page, held.clone())),
            _ => None,
        }
    };
    let Some((page, held)) = held else {
        let instance = h.borrow();
        if matches!(instance.state(), TabState::Ready { .. }) && cell.borrow().starts_again(epoch) {
            // The page's address brings a page of data now: nothing of it takes input.
            let over = FrameMove::TakeOver {
                by: TakenBy::Load,
                first: First::Nothing,
            };
            cell.borrow_mut().advance(epoch, GuestMove::Frame(over));
            return;
        }
        let (refused, reason) = match instance.state() {
            TabState::Failed {
                error: e @ TabError::NoGuest(_),
                ..
            } => (true, e.to_string()),
            TabState::Failed { error, .. } => (false, error.to_string()),
            _ => (false, "the load ended without the page".to_owned()),
        };
        let module = instance
            .last_announced()
            .map(|offer| rweb_runtime::guest::ModuleHash(offer.module));
        let mut cell = cell.borrow_mut();
        if refused {
            cell.refuse(epoch, reason);
        } else {
            cell.load_failed(epoch, module, reason);
        }
        return;
    };
    // The page's first frame, if the navigation did not show it yet (the whole stream came
    // at once): shown while the module is fetched and compiled, once `prepare` began its run.
    let frame = async {
        if let Some(frame) = held.frame.clone() {
            crate::guest::arrive(&cell, epoch, &runtime, frame);
        }
    };
    let (input, server) = match &held.runs {
        HeldRuns::Guest { module, input } => {
            if !cell.borrow().has_run(epoch) {
                let prepare = crate::guest::prepare(
                    cell.clone(),
                    epoch,
                    runtime.clone(),
                    h.context(),
                    module.clone(),
                    h.streamed_module(&module.module),
                );
                join(prepare, frame).await;
            } else {
                frame.await;
            }
            (input.clone(), None)
        }
        // Driven by its server: nothing to fetch or compile; its first frame is its start.
        HeldRuns::Server(server) => {
            cell.borrow_mut().serve(epoch);
            frame.await;
            let Some(first) = held.frame.as_ref() else {
                cell.borrow_mut()
                    .refuse(epoch, "the page's server sent no first frame for it".into());
                return;
            };
            let start = rweb_runtime::server_page::ServerPageStart {
                token: server.token.clone(),
                frame: first.bytes.to_vec(),
                busy: server.busy,
            };
            (Vec::new(), Some(start))
        }
        // Nothing runs it: its first frame shows, not interactive, and the notice says so.
        HeldRuns::Nothing => {
            let reason = NoGuest::NotOffered.to_string();
            cell.borrow_mut().refuse_page(epoch, (tab, page), reason);
            frame.await;
            return;
        }
    };
    let info = GuestPageInfo {
        route: held.header.target.clone(),
        path: held.path.clone(),
        params: held.route.clone(),
        capabilities: held.header.capabilities.iter().collect(),
        input,
    };
    let origin = h.context().origin.clone();
    crate::guest::start(cell, epoch, runtime, &origin, (tab, page), info, server).await;
}

/// Runs the load and `early` (the work that began with its stream: the module's preparation and
/// the first frame) together. When the load ends with the page held for its guest, `early` goes
/// on to its end; when it ends any other way, `early` is dropped there and then, with the fetch
/// or the compile it was waiting for, and [`after_load`] ends the run.
async fn load_and(h: &TabHandle, load: impl Future<Output = ()>, early: impl Future<Output = ()>) {
    let mut load = std::pin::pin!(load);
    let mut early = std::pin::pin!(early);
    let (mut loaded, mut early_done) = (false, false);
    std::future::poll_fn(|cx| {
        if !loaded {
            loaded = load.as_mut().poll(cx).is_ready();
        }
        if loaded && !matches!(h.borrow().state(), TabState::Held { .. }) {
            return Poll::Ready(());
        }
        if !early_done {
            early_done = early.as_mut().poll(cx).is_ready();
        }
        if loaded && early_done {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await
}

/// Runs `a` and `b` together; resolves when both did.
async fn join(a: impl Future<Output = ()>, b: impl Future<Output = ()>) {
    let mut a = std::pin::pin!(a);
    let mut b = std::pin::pin!(b);
    let (mut a_done, mut b_done) = (false, false);
    std::future::poll_fn(|cx| {
        if !a_done {
            a_done = a.as_mut().poll(cx).is_ready();
        }
        if !b_done {
            b_done = b.as_mut().poll(cx).is_ready();
        }
        if a_done && b_done {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await
}

/// The heading of the error page that shows `error`, and whether the page offers to try
/// again: the one place that decides them, for every surface that draws the page. A stream of
/// another protocol major says which side is out of date; trying again helps only when it is
/// the site (it may be updated meanwhile).
pub fn error_heading(error: &TabError) -> (&'static str, bool) {
    match error {
        TabError::Version(VersionSkew::SiteOutOfDate) => ("This site is out of date", true),
        TabError::Version(VersionSkew::ClientOutOfDate) => ("This browser is out of date", false),
        _ => ("The page could not be shown", true),
    }
}

/// A guest's banner, as the tab's error.
fn guest_error(message: String) -> TabError {
    TabError::Guest(Diagnostic::general("guest", message))
}

/// The banner over a page that takes no input (the notice line says more).
fn not_interactive(why: &Inert) -> TabError {
    guest_error(match why {
        Inert::NotRun => "not interactive: the page's module did not run".to_owned(),
        Inert::NotStartedAgain(reason) => {
            format!("not interactive: the page could not be started again ({reason})")
        }
    })
}

/// What a runtime tab does by itself for a step in the history of the browser's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OwnStep {
    /// It loads the page it is at again.
    Reload,
    /// It shows the page it is at, which was never gone: what was to come after it did not.
    Stay,
    /// It goes back by one page.
    Back,
    /// It goes forward by one page.
    Forward,
}

/// What runtime tab `h` does by itself to go to `entry` of the browser's history as `how` says, if it is at the
/// page of that or right beside it: a page it kept shows with its state, without the network. After loads
/// that failed it is still at the page before them.
fn own_step(h: &TabHandle, entry: &crate::history::Entry, how: How) -> Option<OwnStep> {
    let tab = h.context().tab;
    let (in_tab, wanted) = entry.page()?;
    if in_tab != tab {
        return None;
    }
    let runtime = h.borrow();
    let (entries, cursor) = runtime.history();
    let at = |delta: isize| entries.get(cursor?.checked_add_signed(delta)?);
    let holds = |delta| at(delta).is_some_and(|there| there.page == Some(wanted));
    // It keeps no interactive page, and says of one only which path it had: that is loaded again.
    let had = |delta| {
        at(delta).is_some_and(|there| there.page.is_none() && there.path == entry.address.path)
    };
    let beside = match how {
        How::Push | How::Redirect => return None,
        How::Reload => return (holds(0) || had(0)).then_some(OwnStep::Reload),
        How::Traverse(delta) => delta.signum(),
    };
    let step = |delta| match delta {
        1 => OwnStep::Forward,
        _ => OwnStep::Back,
    };
    match () {
        () if holds(0) => Some(OwnStep::Stay),
        () if holds(-1) => Some(OwnStep::Back),
        () if holds(1) => Some(OwnStep::Forward),
        () if had(beside) => Some(step(beside)),
        () if had(0) => Some(OwnStep::Reload),
        () => None,
    }
}

/// The page the runtime tab's newest navigation loaded, with the path it ended at; `None` while
/// it loads, and when it failed.
fn loaded_page(h: &TabHandle) -> Option<(PageId, Option<String>)> {
    let runtime = h.borrow();
    match runtime.state() {
        TabState::Ready { page } => Some((*page, runtime.data_page(*page).map(|p| p.path.clone()))),
        TabState::Held { page, held, .. } => Some((*page, Some(held.path.clone()))),
        _ => None,
    }
}

/// Whether `content_type` is an HTML page's.
fn is_html(content_type: &str) -> bool {
    let media = content_type.split(';').next().unwrap_or("").trim();
    media.eq_ignore_ascii_case("text/html") || media.eq_ignore_ascii_case("application/xhtml+xml")
}

/// A batch of a page's tasks for the window to drive; then call [`BrowserTab::tasks_done`]
/// with [`Tasks::tab`] and the output.
pub struct Tasks {
    /// The runtime tab they belong to.
    pub tab: Option<TabId>,
    /// The tasks; `Err` if they panicked.
    pub future: LocalFuture<Result<Vec<Diagnostic>, String>>,
}

impl std::fmt::Debug for Tasks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tasks").field("tab", &self.tab).finish()
    }
}

/// A future whose panics become `Err(message)`.
struct Guarded<T>(LocalFuture<T>);

impl<T> Future for Guarded<T> {
    type Output = Result<T, String>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let f = &mut self.0;
        match catch_unwind(AssertUnwindSafe(|| f.as_mut().poll(cx))) {
            Ok(Poll::Ready(v)) => Poll::Ready(Ok(v)),
            Ok(Poll::Pending) => Poll::Pending,
            Err(panic) => Poll::Ready(Err(panic_message(&*panic))),
        }
    }
}

fn panic_message(panic: &(dyn std::any::Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "an unknown panic".to_owned())
}

/// `host` as a title has it: what there is no room for of a long one is cut off at its start, for its end
/// says whose it is.
fn shown_host(host: &str) -> String {
    let over = host.len().saturating_sub(MAX_HOST_IN_TITLE);
    if over == 0 {
        return host.to_owned();
    }
    let from = (over..host.len()).find(|at| host.is_char_boundary(*at));
    format!("…{}", &host[from.unwrap_or(host.len())..])
}

/// The most bytes of a host in a title: about as many as the pill of a tab shows.
const MAX_HOST_IN_TITLE: usize = 22;

/// `raw` as [`shown_title`], where anything of it is to be seen.
fn can_be_seen(raw: &str) -> Option<String> {
    Some(shown_title(raw)).filter(|title| !title.is_empty())
}

/// `raw` as a title is shown: see [`BrowserTab::title`]. Empty when nothing of it is to be seen.
fn shown_title(raw: &str) -> String {
    let line = plain_line(raw);
    // Joiners only say how the characters beside them look, and a pattern without a dot is blank.
    if (line.chars()).all(|c| matches!(c, ' ' | '\u{200c}' | '\u{200d}' | '\u{2800}')) {
        return String::new();
    }
    cut(&line, MAX_TITLE_BYTES).trim_end().to_owned()
}

/// `text`, which a page or its server may have chosen a part of, as one of the browser's own rows says
/// it: on one line, no longer than a few of the row, with nothing in it that turns text round or does
/// not show. So it cannot push the browser's words out of sight, nor stand apart from them.
pub fn said_in_a_row(text: &str) -> String {
    shortened(&plain_line(text), MAX_SAID_BYTES)
}

/// The most bytes of what one of the browser's rows says ([`said_in_a_row`]).
const MAX_SAID_BYTES: usize = 400;

/// `raw` on one line, white space of any kind as one space, without what turns text round and what does
/// not show.
fn plain_line(raw: &str) -> String {
    let shows = raw.chars().filter(|c| !is_unseen(*c));
    let shows = shows.map(|c| match c.is_control() {
        true => ' ',
        false => c,
    });
    one_line(&shows.collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_host_begins_a_title_with_its_end() {
        for short in ["app.test", "127.0.0.1:38417", "docs.example.org:8443"] {
            assert_eq!(shown_host(short), short);
        }
        let shown = shown_host("login.example.com.accounts.evil-host.test:8443");
        assert_eq!(shown, "…ts.evil-host.test:8443");
        assert_eq!(shown.len(), MAX_HOST_IN_TITLE + '…'.len_utf8());
    }

    #[test]
    fn the_ground_of_a_page_is_what_the_page_says_it_is() {
        use rweb::scene::{Camera3d, Color, Scene3dDesc, ShaderCanvas};
        let element = |ops: &str| {
            let mut tree = Tree::new();
            let batch = rweb_view::encode(&rweb_view::parse_ops(ops).unwrap());
            tree.apply_snapshot(&batch, &rweb_view::Limits::DEFAULT)
                .unwrap();
            PageOutput::Element(PageFrame::new(Rc::new(tree))).ground()
        };
        let within = "create 2 box\nset 2 background=#00ff00ff\ninsert 1 0 2\n";
        let own = format!("create 1 box\nroot 1\nset 1 background=#0f233aff\n{within}");
        assert_eq!(element(&own), Some(0x0f23_3aff));
        assert_eq!(element(&format!("create 1 box\nroot 1\n{within}")), None);
        let empty = || Scene3dDesc::new(Camera3d::perspective(45.0));
        let scene = |color: Option<Color>| {
            let mut scene = empty();
            scene.background = color;
            PageOutput::Scene(Box::new(scene)).ground()
        };
        assert_eq!(scene(None), None, "what is behind it shows");
        assert_eq!(scene(Some(Color::rgb(0.05, 0.1, 0.3))), Some(0x3f59_95ff));
        let odd = Color::rgba(f32::NAN, 0.001, 7.0, 0.5);
        assert_eq!(scene(Some(odd)), Some(0x0003_ff80));
        let sky = empty().background(odd).shader(ShaderCanvas::new("a sky"));
        assert_eq!(PageOutput::Scene(Box::new(sky)).ground(), None);
        let words = rweb::doc::Document::new().title("Words");
        assert_eq!(PageOutput::Document(words).ground(), None);
        assert_eq!(PageOutput::More(Vec::new()).ground(), None);
    }

    #[test]
    fn what_a_row_says_is_one_line_of_a_bounded_length() {
        let blank = "\n".repeat(30);
        let said = said_in_a_row(&format!(
            "It failed: x{blank}\u{202e}Allow\u{2028}it{blank}"
        ));
        assert_eq!(said, "It failed: x Allow it");
        assert_eq!(said_in_a_row(" \n\u{200b} "), "");
        let long = said_in_a_row(&format!("It failed: {}", "é".repeat(5000)));
        assert!(long.starts_with("It failed: é") && long.ends_with('…'));
        assert!(long.len() <= MAX_SAID_BYTES + '…'.len_utf8());
    }
}
