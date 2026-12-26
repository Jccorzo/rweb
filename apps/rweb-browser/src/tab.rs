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
//! A load the user stopped while no page showed is a state of its own, and not that of an empty tab:
//! the page area says what was stopped ([`LoadState::Stopped`]), reload loads it, and going anywhere
//! else ends it. Nothing is noted for it. A runtime tab begins to load as soon as it is opened, so one
//! that has nothing and loads nothing was stopped. A load that was stopped while a page showed leaves
//! that page as it is.
//!
//! What the page area says when there is no page is [`crate::trouble`]'s to say. How long a load has
//! run is told by the runtime's clock ([`BrowserTab::wait`]), from when the user, or a page, began it:
//! a redirect to another origin goes on with it. An answer the router has yet to decide about (the
//! next section) is a load that goes on, and not one that failed.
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
//! # A conversation
//!
//! A tab can show a conversation with an AI service ([`crate::ai::AiConversation`]) in place of a
//! page: the browser's own, with no address, no engine and no entry in the history. The slot holds
//! it, so nothing else says that a tab shows one, and it ends with the slot: when the tab closes, or
//! opens an address. It begins only in an empty tab that was nowhere yet, so "back" leads to pages
//! alone. Whatever changes it goes through one function, which moves the tab's [`Revision`].
//!
//! # A tab that waits
//!
//! A tab can be made with a history of which it has loaded nothing ([`BrowserTab::with_history`]): that of a
//! tab that was closed, or that an earlier run of the browser left. It waits then ([`BrowserTab::waits`]),
//! which follows from its empty slot and is noted nowhere. It has an address and no page, and asks nobody for
//! anything, until it is told to load ([`BrowserTab::reopen`]) or to go anywhere else.
//!
//! What an earlier run left the tab at is worth keeping until that page came ([`crate::history::Left`]): its
//! address, where it was scrolled to and what it called itself. The tab is called that while it waits, while the
//! page loads and when it does not come. When the site leads elsewhere the tab shows and says where that is, and
//! what is loaded again, or come back to, is what was left. A page that came at another address than the
//! place that is kept is of begins at its top.
//!
//! # The slot
//!
//! The moves of [`Slot`], and the function that makes each:
//!
//! ```text
//!   Empty, never anywhere ──▶ Conversation                       (have_conversation)
//!   Empty | Blocked | Crashed | Web | Conversation | Open(other origin) ──go──▶ Open   (go)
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
use std::collections::BTreeSet;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use rweb::data::PageData;
use rweb_flow::fenwick::ScrollAnchor;
use rweb_protocol::cookie::SiteContext;
use rweb_runtime::ahead::{Held, HeldPage};
use rweb_runtime::caps::{Ask, GrantScope, Prompt};
use rweb_runtime::guest::{GuestPage, GuestPageInfo};
use rweb_runtime::nav::{NavTarget, parse_url};
use rweb_runtime::tab::{Growth, HeldRuns, NoGuest, TabError, TabState, View};
use rweb_runtime::transport::{FetchError, LoadError, LocalFuture};
use rweb_runtime::{Diagnostic, PageId, Runtime, TabContext, TabHandle, TabId};
use rweb_view::behaviour::{Keystroke, Shortcut};
use rweb_view::{Action, ControlValue, NodeId, RowRange, Tree};
use rweb_webview::surface::{Frame, NavigationRequest, SurfaceEvent};
use rweb_webview::{
    BlockReason, Decision, FallbackRequest, Initiator, NavigationVerdict, RequestKind, SurfaceId,
};

use crate::address::Address;
use crate::ahead::{Ahead, NotAhead};
use crate::ai::{
    AiConversation, MAX_TITLE_BYTES, Piece, address_of_link, cut, is_unseen, one_line, shortened,
};
use crate::closed::Kept;
use crate::embedder::BrowserEmbedder;
use crate::guest::{
    First, FrameMove, FramePhase, GuestCell, GuestMove, GuestPhase, GuestStep, HeldShow, Inert,
    TakenBy,
};
use crate::history::{Engine, Entry, History, LeftAt, OfSearch};
use crate::page::PageFrame;
use crate::providers::AiService;
use crate::strip::Strip;
use crate::text_size::{NoSuchSize, TextSize};
use crate::trouble::{Wait, in_a_word};
use crate::urlbar::{Badge, EngineBadge, Label, Progress, Typing, TypingEvent, UrlBar};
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
    /// A conversation with an AI service: the browser's own page. The history is empty.
    Conversation(Box<AiConversation>),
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
                "The page is HTML, and this build of the browser has no web view to show it.",
            ),
            Self::WebViewFailed(e) => write!(f, "The web view could not be opened: {e}."),
            Self::TooManyRedirects => write!(
                f,
                "The page redirects to other sites more than {MAX_CROSS_ORIGIN_REDIRECTS} times."
            ),
            Self::RedirectLoop => f.write_str("The page's redirects go round in a loop."),
            Self::OpenedExternally => f.write_str("The page opened in the system browser."),
        }
    }
}

/// How the tab's load stands. Computed by [`BrowserTab::load_state`]; never stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadState {
    /// Nothing loaded.
    Blank,
    /// The user stopped the load, and there is no page to show in its place.
    Stopped {
        /// Where.
        address: Address,
    },
    /// The tab shows a conversation, which is at no address. How its last question stands is the
    /// conversation's to say ([`BrowserTab::answering`]).
    Conversation,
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
            Self::Stopped { .. } => "stopped".into(),
            Self::Conversation => "conversation".into(),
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
    /// Nothing, or nothing yet.
    Blank,
    /// The user stopped the load, and there is no page to show in its place.
    Stopped {
        /// Where.
        address: Address,
    },
    /// A conversation with an AI service, [`BrowserTab::conversation`]. Whoever draws it makes its
    /// document ([`AiConversation::to_document`]), when the tab's [`Revision`] moved since.
    Conversation,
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
    /// Whether the tab waited until it was started ([`BrowserTab::waits`]).
    waited: bool,
    /// When it began, by the runtime's clock, if it has one: the first of its hops did.
    began: Option<Duration>,
}

/// A link of a page, for another tab to open: see [`BrowserTab::read_link`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageLink {
    /// Where it leads.
    pub address: Address,
    /// The URL of the page that shows it. Empty when what shows it has no address, as the answer of
    /// an AI service: what is no address is on no site, so the link is another site's wherever it
    /// leads. (It is never the user's own, whom a navigation from nowhere would count as.)
    pub from: String,
    /// The cookie context it is followed in.
    pub site: SiteContext,
    /// The passages of other squares that were looked for there, when the link stays on the site of the
    /// search: their words can be in it.
    pub words: BTreeSet<Piece>,
}

impl Start {
    fn user(undo: Undo) -> Self {
        Self {
            from: None,
            site: SiteContext::SameSite,
            hops: Vec::new(),
            undo,
            waited: false,
            began: None,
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
    /// How often its conversation began, or was handed out to be changed.
    pub(crate) talk: u64,
}

/// Where a page that is on its way was scrolled to.
#[derive(Clone, Debug, PartialEq)]
struct Restore {
    /// The address of that page: it is the place of no other one.
    of: Address,
    place: LeftAt,
    /// Whether an earlier run of the browser left it there, in a window of another width perhaps.
    is_earlier: bool,
}

/// A browser tab. See the module documentation.
pub struct BrowserTab {
    runtime: Rc<Runtime>,
    web: Rc<WebSurfaces>,
    key: TabKey,
    slot: Slot,
    history: History,
    /// The passages of other squares that the next address opened here looks for, when something else is
    /// known of that than where it is gone to from ([`BrowserTab::looks_for`]).
    words: Option<BTreeSet<Piece>>,
    generation: u64,
    started: Option<(u64, Start)>,
    /// Where a redirect to another origin led the load of the current entry. The entry takes that
    /// address once something lands there, and this is `None` then, as it is for every other load.
    led_to: Option<Address>,
    typing: Typing,
    /// Where to scroll the document that comes, and the address of the page this is a place of: another one
    /// begins at its top.
    scroll_restore: Option<Restore>,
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
    /// How many of its pages came, and how many of them, or of the answers in its conversation, had when it
    /// was hidden or shown last ([`BrowserTab::has_news`]).
    came: u64,
    seen: u64,
    /// How often the browser itself opened or closed a part of its page ([`Revision`]).
    opened: u64,
    /// What the page called itself when it was asked last, and what it showed then.
    own_title: RefCell<Option<(Revision, Option<String>)>>,
    /// How often its conversation may have changed ([`Revision`]). It never starts over, so no two
    /// conversations of the tab show as the same.
    talk: u64,
    /// How large its texts are.
    text_size: TextSize,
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
            words: None,
            generation: 0,
            started: None,
            led_to: None,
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
            talk: 0,
            text_size: TextSize::NORMAL,
        }
    }

    /// The same with `history`, that of a tab that was closed or that an earlier run of the browser left. It
    /// shows nothing until its page is loaded ([`BrowserTab::reopen`]).
    pub fn with_history(mut self, history: History) -> Self {
        self.history = history;
        self
    }

    /// Whether the tab has a history and nothing of it was loaded yet: see the module documentation.
    pub fn waits(&self) -> bool {
        matches!(self.slot, Slot::Empty) && self.address().is_some()
    }

    /// The tab with what one had that was closed: `kept`. A page of its history is loaded by
    /// [`BrowserTab::reopen`]; a conversation is there as it was.
    pub(crate) fn again(mut self, kept: Kept) -> Self {
        match kept {
            Kept::History(history) => self.with_history(history),
            Kept::Conversation(conversation) => {
                self.slot = Slot::Conversation(conversation);
                self.talk += 1;
                self
            }
        }
    }

    /// Moves the tab to `web` (another window's surfaces, or a profile set after the window
    /// was made): a web page it shows closes and is loaded again when the entry is. A conversation
    /// uses none of them, and stays.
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

    /// The URL bar's badge: which engine shows the page, or which service the conversation is with. A tab that
    /// waits has the one it has once it loads, which goes to the Rust engine first.
    pub fn badge(&self) -> Option<Badge> {
        match self.conversation() {
            Some(conversation) => Some(Badge::Service(conversation.provider().into())),
            None => {
                let engine = self.engine().or(self.waits().then_some(Engine::Rust));
                EngineBadge::of(engine).map(Badge::Engine)
            }
        }
    }

    /// Whether the tab is empty and was nowhere yet: what opens in it takes the place of nothing. (A
    /// navigation under way has its entry in the history from its start.)
    pub(crate) fn is_blank(&self) -> bool {
        matches!(self.slot, Slot::Empty) && self.history.entries().is_empty()
    }

    /// Begins an empty conversation with `service`, and says whether it did: only in a blank tab
    /// ([`BrowserTab::is_blank`]).
    pub(crate) fn begin_conversation(&mut self, service: AiService) -> bool {
        self.have_conversation(AiConversation::new(service))
    }

    /// Shows `conversation`, where one can begin ([`BrowserTab::begin_conversation`]).
    pub(crate) fn have_conversation(&mut self, conversation: AiConversation) -> bool {
        if !self.is_blank() {
            return false;
        }
        self.slot = Slot::Conversation(Box::new(conversation));
        self.talk += 1;
        // As when a tab goes to a page: what was typed for it, or said of it, is over.
        self.typing.apply(TypingEvent::Navigated);
        self.notice = None;
        true
    }

    /// The conversation the tab shows, if it shows one.
    pub fn conversation(&self) -> Option<&AiConversation> {
        match &self.slot {
            Slot::Conversation(conversation) => Some(conversation),
            _ => None,
        }
    }

    /// Whether the user would miss something with the tab: it went somewhere, or shows a conversation in
    /// which something was asked, in this run of the browser or in an earlier one.
    pub fn holds_something(&self) -> bool {
        let asked = self.conversation().and_then(AiConversation::began_with);
        self.address().is_some() || asked.is_some()
    }

    /// The conversation the tab shows, to change: the one way to do so, and whoever takes it is taken
    /// to have changed it ([`BrowserTab::revision`]).
    pub(crate) fn conversation_mut(&mut self) -> Option<&mut AiConversation> {
        match &mut self.slot {
            Slot::Conversation(conversation) => {
                self.talk += 1;
                Some(conversation)
            }
            _ => None,
        }
    }

    /// How often its conversation changed, or another one took its place.
    pub(crate) fn talks(&self) -> u64 {
        self.talk
    }

    /// Whether what the tab shows can have text that the browser reads: a document, an interactive page
    /// and a conversation do, and what is on its way may. An HTML page, a 3D page, an error, an empty tab
    /// and a conversation in which nothing was asked have none. It goes by what kind each is, and reads
    /// nothing.
    pub(crate) fn may_have_text(&self) -> bool {
        let shows = !matches!(
            self.load_state(),
            LoadState::Blank
                | LoadState::Crashed { .. }
                | LoadState::Blocked { .. }
                | LoadState::Failed {
                    last_good: false,
                    ..
                }
        );
        let is_scene = |data: &PageData| matches!(data, PageData::Scene(_));
        shows
            && match &self.slot {
                Slot::Open(t) => match self.guest.borrow().data_shown() {
                    Some((_, data)) => !is_scene(&data),
                    None => {
                        let tab = t.borrow();
                        let page = tab.state().shown().and_then(|page| tab.data_page(page));
                        !page.is_some_and(|page| is_scene(&page.data))
                    }
                },
                Slot::Conversation(conversation) => !conversation.turns().is_empty(),
                slot => !matches!(slot, Slot::Web(_)),
            }
    }

    /// Whether an answer is under way in the conversation the tab shows.
    pub fn answering(&self) -> bool {
        self.conversation()
            .is_some_and(|c| c.exchange().streaming().is_some())
    }

    /// Whether something the user can stop is on its way: a page, or an answer.
    pub fn is_busy(&self) -> bool {
        matches!(self.load_state(), LoadState::Loading { .. }) || self.answering()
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
    /// or ended, more of a page came, an interactive page drew, a part of it was opened or closed, or
    /// a conversation went on. Who read the page keeps it, to know whether what was read still holds.
    pub fn revision(&self) -> Revision {
        Revision {
            runtime: self.runtime_tab().map(|t| t.borrow().moves()),
            guest: self.guest.borrow().version(),
            page: self.guest_page().map(|page| page.revision()),
            opened: self.opened,
            talk: self.talk,
        }
    }

    /// The current entry's address.
    pub fn address(&self) -> Option<&Address> {
        self.history.current().map(|e| &e.address)
    }

    /// Whether nothing was ever opened in the tab, nor has the user typed anything in its address field.
    pub fn is_empty(&self) -> bool {
        self.is_blank() && self.typing.text().is_none_or(|text| text.trim().is_empty())
    }

    /// The address that was asked for the current entry's page: the entry's own, or where a redirect to
    /// another origin led from there while nothing has landed. Whatever shows is of it, and what went wrong
    /// with a load is about it; [`BrowserTab::address`] is only what is asked for again.
    pub fn asked(&self) -> Option<&Address> {
        self.led_to.as_ref().or_else(|| self.address())
    }

    /// The address of the page whose content the tab shows ([`BrowserTab::render`]). While another is on
    /// its way, and once its load was stopped or failed, the page before can still be there: then this is
    /// where that one is, and not the current entry's address.
    pub(crate) fn shown_address(&self) -> Option<Address> {
        let current = self.asked()?;
        let shown = self.runtime_tab().and_then(|tab| {
            let tab = tab.borrow();
            let has_it = matches!(tab.state(), TabState::Ready { .. } | TabState::Held { .. });
            // What was fetched ahead, a first frame and the last one of a page started again are of the
            // current entry. Of these only the last stays when the runtime tab has a page.
            let guest = self.guest.borrow();
            let ahead = guest.data_shown().is_some() || guest.frame_shown().is_some();
            let is_of_entry = guest.frame_inert().is_some() || ahead && !has_it;
            if is_of_entry && !self.is_to_land() {
                return None;
            }
            let (origin, path) = (tab.context().origin.clone(), tab.shown_path()?.to_owned());
            Some(Address { origin, path })
        });
        Some(shown.unwrap_or_else(|| current.clone()))
    }

    /// The address opened next in the tab looks for `words`, passages of other squares: their words are in
    /// it, and will be in what the tab shows.
    pub(crate) fn looks_for(&mut self, words: BTreeSet<Piece>) {
        self.words = Some(words);
    }

    /// Whoever has the searches says by `is_results` whether an address is that of results. Where a redirect led
    /// is known before the tab is there.
    pub(crate) fn note_search(&mut self, is_results: &dyn Fn(&Address) -> bool) {
        if self.conversation().is_none() {
            let is_asked = self.asked().is_some_and(is_results);
            let says_so = self.address().is_some_and(is_results);
            self.history.asks_a_search(is_asked, says_so);
        }
    }

    /// The same of each page it went to by itself, as a web view does.
    pub(crate) fn note_results(&mut self, is_results: &dyn Fn(&Address) -> bool) {
        self.history.note_results(is_results);
    }

    /// Whether what it shows is what a search was asked for, as far as the tab knows.
    pub(crate) fn shows_a_search(&self) -> bool {
        let shown = self.shown_address();
        let mut entries = self.history.entries().iter();
        entries.any(|entry| entry.search.is_results() && Some(&entry.address) == shown.as_ref())
    }

    /// Page `at` of its history has `words`, as an earlier run of the browser knew.
    pub(crate) fn had_words(&mut self, at: usize, words: std::sync::Arc<BTreeSet<Piece>>) {
        self.history.had_words(at, words);
    }

    /// The passages of other squares that `to` can have, which is gone to from what the tab shows
    /// ([`History::words_at`]). A redirect can have led to another site: until something lands there the
    /// entry is still at the address before, and its words are at both.
    fn words_for(&self, to: &Address) -> BTreeSet<Piece> {
        let mut words = self.history.words_at(self.shown_address().as_ref(), to);
        if self
            .led_to
            .as_ref()
            .is_some_and(|led| led.origin == to.origin)
        {
            let entry = self.history.current().into_iter();
            words.extend(entry.flat_map(|entry| entry.words.iter().cloned()));
        }
        words
    }

    /// What a search has to do with `to`, which is gone to from what the tab shows ([`History::leads_on`]), also
    /// where that led to another site and nothing landed there yet.
    fn leads_on(&self, to: &Address) -> OfSearch {
        let led = self.led_to.as_ref().zip(self.history.current());
        match led.map(|(led, entry)| entry.search.led_to(led, to)) {
            None | Some(OfSearch::Nothing) => {
                self.history.leads_on(self.shown_address().as_ref(), to)
            }
            Some(search) => search,
        }
    }

    /// The passages of other squares that were looked for in what the tab shows, or is about to show.
    pub(crate) fn looked_for(&self) -> BTreeSet<Piece> {
        let shown = self.shown_address();
        let words = self.history.words(shown.as_ref()).map(|(_, piece)| piece);
        words.chain(self.words.iter().flatten()).cloned().collect()
    }

    /// Whether the document or scene that was drawn last, page `drawn` of a runtime tab, is still what the
    /// tab shows. Once it is not, what is selected in it would be told as of another page.
    pub fn still_shows(&self, drawn: (TabId, PageId)) -> bool {
        let ahead = self.guest.borrow().data_shown().map(|(page, _)| page);
        let ahead = ahead.filter(|_| self.runtime_loading());
        let of_tab = |tab: &TabHandle| tab.borrow().state().shown();
        let now = ahead.or_else(|| self.runtime_tab().and_then(of_tab));
        let is_it = |now| now == drawn.1 || self.page_continues(drawn.1, now);
        self.loads_in() == Some(drawn.0) && now.is_some_and(is_it)
    }

    /// What the tab is called: as the page it shows calls itself, or else by where that is, a long host
    /// without its beginning ([`crate::title`]); a conversation by its first question, in this run of the
    /// browser or in an earlier one, or the service while there is none. The browser shows it as it is, beside
    /// words and signs of its own, so it is one short line that turns no text round and holds nothing that does
    /// not show.
    ///
    /// A tab an earlier run left is called as it was then, until its page is there.
    pub fn title(&self) -> String {
        self.title_at(self.asked())
    }

    /// The same of what the tab shows, when that is still the page before the current entry's
    /// ([`BrowserTab::shown_address`]).
    pub(crate) fn content_title(&self) -> String {
        self.title_at(self.shown_address().as_ref())
    }

    /// What the page called itself that an earlier run of the browser left the tab at, as a title is shown, until
    /// that page is there; `None` when it was nothing.
    fn title_to_come(&self) -> Option<String> {
        let is_to_come = self.landed_at().is_none() && !self.is_led_elsewhere();
        self.left_title().filter(|_| is_to_come)
    }

    /// What the page called itself that an earlier run left the current entry at, as a title is shown, for as
    /// long as that did not come ([`crate::history::Left`]).
    fn left_title(&self) -> Option<String> {
        let left = self.history.current()?.left.as_ref()?;
        left.title.as_deref().and_then(can_be_seen)
    }

    /// The title that goes with what is worth keeping of the current entry ([`Entry::kept`]): what its page
    /// calls itself, if that is what shows, or called itself before it is there. Where the site led elsewhere
    /// from what an earlier run left, it is the one that page had.
    pub fn kept_title(&self) -> Option<String> {
        if self.is_led_elsewhere() {
            return self.left_title();
        }
        let shows_it = !self.is_ahead() && self.shown_address().as_ref() == self.address();
        let own = || self.own_title().filter(|_| shows_it);
        own().or_else(|| self.title_to_come())
    }

    /// Whether the site led elsewhere from what an earlier run left the current entry at
    /// ([`Entry::is_led_elsewhere`]), also before the load that was led there reported back.
    fn is_led_elsewhere(&self) -> bool {
        let Some(entry) = self.history.current() else {
            return false;
        };
        let Some(left) = &entry.left else {
            return false;
        };
        self.landed_at()
            .map_or(left.address != entry.address, |at| at != left.address)
    }

    /// Where the page is that the newest load of the runtime tab brought; `None` until it did, and when it
    /// failed.
    fn landed_at(&self) -> Option<Address> {
        let origin = self.runtime_tab()?.context().origin.clone();
        let path = self.brought()?.1?;
        Some(Address { origin, path })
    }

    /// The page the newest load of the runtime tab brought, with the path it ended at. Not the one before, at
    /// which the tab is again once the load after it was stopped: that has an entry of its own in the history,
    /// or had one.
    fn brought(&self) -> Option<(PageId, Option<String>)> {
        let tab = self.runtime_tab()?;
        let (page, path) = loaded_page(tab)?;
        let is_new = match self.history.entry_of(tab.context().tab, page) {
            Some(at) => self.history.cursor() == Some(at),
            // It is of the current entry, before its load reported back.
            None => self.started.is_some(),
        };
        is_new.then_some((page, path))
    }

    /// Whether what shows is there before its load said where it ended: a first frame, or what was fetched
    /// ahead. The site can still turn out to have led elsewhere.
    fn is_ahead(&self) -> bool {
        let guest = self.guest.borrow();
        let ahead = guest.data_shown().is_some() || guest.frame_shown().is_some();
        ahead
            && self
                .runtime_tab()
                .is_some_and(|tab| loaded_page(tab).is_none())
    }

    /// Whether [`BrowserTab::title`] is what the page calls itself, or did in an earlier run of the browser as
    /// long as it is to come, and not what the browser calls it by its address.
    pub fn calls_itself(&self) -> bool {
        self.conversation().is_none() && self.called_at(self.asked()).is_some()
    }

    /// The same where the host of the page is said beside it, and that: of a page that does not call itself
    /// anything it is the end of its path, and nothing where the host is all there is to say. What is no page
    /// has no host.
    pub(crate) fn content_name(&self) -> (String, Option<String>) {
        let address = self
            .shown_address()
            .filter(|_| self.conversation().is_none());
        let Some(address) = address else {
            return (self.content_title(), None);
        };
        let host = address.host().to_owned();
        let title = match self.called_at(Some(&address)) {
            Some(title) => Some(title).filter(|title| *title != host),
            None => crate::title::of_path(&address).and_then(|path| can_be_seen(&path)),
        };
        (title.unwrap_or_default(), Some(host))
    }

    fn title_at(&self, address: Option<&Address>) -> String {
        if let Some(conversation) = self.conversation() {
            let question = conversation.began_with().and_then(can_be_seen);
            return question.unwrap_or_else(|| conversation.provider().name().to_owned());
        }
        if let Some(title) = self.called_at(address) {
            return title;
        }
        match address {
            Some(a) => shown_title(&crate::title::of_address(a, &shown_host(a.host()))),
            None => "New tab".into(),
        }
    }

    /// What the page itself is called at `address`, and not by it: what it calls itself, or did in an earlier
    /// run of the browser where it is to come there. That is not of a page that is still there from before it.
    fn called_at(&self, address: Option<&Address>) -> Option<String> {
        let to_come = || self.title_to_come().filter(|_| address == self.address());
        self.own_title().or_else(to_come)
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
        // A frame that does not show yet says nothing.
        if !self.is_to_land() {
            let guest = self.guest.borrow();
            if let Some((_, data)) = guest.data_shown() {
                return crate::title::of_data(&data);
            }
            let framed = guest.frame_shown().map(|(_, tree)| tree);
            if let Some(tree) = framed.or_else(|| guest.frame_inert().map(|(_, tree, _)| tree)) {
                return crate::title::of_tree(&tree);
            }
        }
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
        let (slot, address) = match (&self.slot, self.address().cloned()) {
            // It has no address, and is not blank for that.
            (Slot::Conversation(_), _) => return LoadState::Conversation,
            (Slot::Empty, _) | (_, None) => return LoadState::Blank,
            (slot, Some(address)) => (slot, address),
        };
        if self.is_stopped() {
            return LoadState::Stopped { address };
        }
        if self.is_undecided() {
            return LoadState::Loading {
                address,
                progress: Progress::Answered,
            };
        }
        let t = match slot {
            Slot::Empty | Slot::Conversation(_) => return LoadState::Blank,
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
            TabState::Fetching { answered, .. } => LoadState::Loading {
                address,
                progress: match answered {
                    true => Progress::Answered,
                    false => Progress::Fetching,
                },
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
                    error: not_run(&address.path, step, reason),
                    address,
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
    /// would be. A site heard from before counts while its next page loads, not once that failed. The
    /// service of a conversation is what the badge says it is.
    pub fn is_reached(&self) -> bool {
        match self.load_state() {
            LoadState::Ready { .. } | LoadState::Crashed { .. } | LoadState::Conversation => true,
            LoadState::Loading { address, progress } => {
                let asked = self.asked().unwrap_or(&address);
                progress > Progress::Fetching || self.history.has_shown(&asked.origin)
            }
            LoadState::Failed { last_good, .. } => last_good,
            LoadState::Blank | LoadState::Stopped { .. } | LoadState::Blocked { .. } => false,
        }
    }

    /// What the header says of the address before it, if there is one ([`Label`]).
    pub fn label(&self) -> Option<Label> {
        let security = self.asked()?.security();
        let load = self.load_state();
        let shows_it = self.shows_its_page();
        if let Some(word) = in_a_word(&load, shows_it).filter(|_| !self.came_without_program()) {
            return Some(Label::Failed(word));
        }
        // The first part of a page is on its way only once it is here.
        let grows = matches!(
            load,
            LoadState::Loading {
                progress: Progress::Rest,
                ..
            }
        );
        let came = shows_it || grows;
        Some(Label::Connection { security, came })
    }

    /// Whether the page is here and its first frame shows, and only what it runs did not come, or not start.
    fn came_without_program(&self) -> bool {
        let is_here = |tab: &TabHandle| matches!(tab.borrow().state(), TabState::Held { .. });
        self.runtime_tab().is_some_and(is_here) && self.guest.borrow().frame_inert().is_some()
    }

    /// Whether what shows is a page of the address the header shows: not while the first of it is on its way,
    /// nor where that was stopped, whatever shows then.
    pub(crate) fn shows_its_page(&self) -> bool {
        let tab = match &self.slot {
            Slot::Open(tab) => tab,
            Slot::Web(web) => return web.phase == WebPhase::Loaded,
            _ => return false,
        };
        let guest = self.guest.borrow();
        // What a guest shows ends as soon as the tab goes on.
        if guest.data_shown().is_some()
            || guest.frame_shown().is_some()
            || guest.frame_inert().is_some()
        {
            return true;
        }
        let tab = tab.borrow();
        let shown = tab.shown_path();
        shown.is_some() && shown == self.asked().map(|address| &*address.path)
    }

    /// What the browser says below the header, if the address the header shows did not bring what shows
    /// there: a page that came with `banner`, or one that is not of the address, for the user stopped that
    /// ([`Strip`]).
    pub fn strip(&self, banner: Option<&TabError>) -> Option<Strip> {
        let asked = self.asked()?;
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

    /// Whether the user stopped the load of the current entry and nothing of a page shows. Derived,
    /// never stored: see the module documentation.
    fn is_stopped(&self) -> bool {
        let Some(t) = self.runtime_tab() else {
            return false;
        };
        let guest = self.guest.borrow();
        match t.borrow().state() {
            // (The last frame of a page that was being started again stays.)
            TabState::Idle => guest.why_inert().is_none(),
            // The page was here, and its guest had not run: without a first frame there is nothing of
            // it to see.
            TabState::Held { page, .. } => {
                let phase = guest.phase((t.context().tab, *page));
                let interrupted = GuestStep::Interrupted;
                matches!(phase, Some(GuestPhase::Failed { step, .. }) if step == interrupted)
                    && guest.frame_inert().is_none()
            }
            _ => false,
        }
    }

    /// Whether the load brought an answer that is not the Rust engine's to show, and
    /// [`BrowserTab::finished`] has yet to say what becomes of it: until then it goes on, as far as
    /// anybody is told.
    fn is_undecided(&self) -> bool {
        let elsewhere = |t: &TabHandle| {
            matches!(
                t.borrow().state(),
                TabState::Failed {
                    error: TabError::NotFrames { .. } | TabError::Redirected { .. },
                    ..
                }
            )
        };
        self.started.is_some() && self.runtime_tab().is_some_and(elsewhere)
    }

    /// How the load that runs stands, for whoever says so while there is nothing of it to show, or
    /// beside the page before it: with the server at [`BrowserTab::asked`], which a redirect to
    /// another origin changes. `None` while none runs (a page that shows and still grows, or waits
    /// for its server, has loaded in this sense), or when the runtime has no clock.
    pub fn wait(&self) -> Option<Wait> {
        let LoadState::Loading { progress, .. } = self.load_state() else {
            return None;
        };
        let (_, start) = self.started.as_ref()?;
        let since = self.now()?.saturating_sub(start.began?);
        let answered = progress != Progress::Fetching;
        Some(Wait { since, answered })
    }

    /// What the runtime's clock says, while a runtime tab is open.
    fn now(&self) -> Option<Duration> {
        self.runtime_tab()?.context().shared.now()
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

    /// Opens the address the user typed: a navigation, or `None` when it is refused. It is still in the
    /// bar then, with why.
    pub fn submit(&mut self, text: &str) -> Option<Nav> {
        match Address::parse(text) {
            Ok(address) => Some(self.open(address)),
            Err(refused) => {
                self.typing.apply(TypingEvent::Refused {
                    text: text.to_owned(),
                    error: refused.to_string(),
                });
                None
            }
        }
    }

    /// Opens `address` as a new entry (as the user would).
    pub fn open(&mut self, address: Address) -> Nav {
        self.typing.apply(TypingEvent::Navigated);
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
            let path = if early && !self.is_to_land() {
                let address = || self.asked().map(|a| a.path.as_str());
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

    /// How large its texts are ([`crate::text_size`]). It is the tab's, whatever page it goes to.
    pub fn text_size(&self) -> TextSize {
        self.text_size
    }

    /// Has its texts be `size` large from now on, on whatever page. Returns whether they were not before.
    /// The web view of an HTML page is told; of all else what draws it asks.
    pub fn set_text_size(&mut self, size: TextSize) -> bool {
        if self.text_size == size {
            return false;
        }
        self.text_size = size;
        self.zoom_web_view();
        true
    }

    /// The same for `percent` of the usual size, as it comes from somewhere it was kept. What is none of the
    /// steps is refused, and changes nothing.
    pub fn set_text_percent(&mut self, percent: u16) -> Result<(), NoSuchSize> {
        let size = TextSize::of_percent(percent).ok_or(NoSuchSize { percent })?;
        self.set_text_size(size);
        Ok(())
    }

    /// Whether what it shows follows that size. Where it does not nothing is offered for it, and the tab
    /// keeps the size for what it shows next.
    pub fn follows_text_size(&self) -> bool {
        match &self.slot {
            Slot::Web(w) => self.web.can_zoom(w.surface),
            // All else is the window's to draw, also what it says where there is no page.
            _ => true,
        }
    }

    /// Has the web view of an HTML page show it as large as the tab's texts are.
    fn zoom_web_view(&self) {
        if let Slot::Web(w) = &self.slot {
            let factor = f64::from(self.text_size.percent()) / 100.0;
            self.web.set_zoom(w.surface, factor);
        }
    }

    /// Says whether the tab is hidden (it is not on screen, or its window is not): a hidden
    /// tab does nothing ahead, its page's timers wait until it is shown, and its page leaves no
    /// request with its server.
    pub fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
        self.seen = self.how_many_came();
        if let Some(page) = self.guest_page() {
            page.set_shown(!hidden);
        }
    }

    /// Whether a page, or the rest of an answer, came while the tab is hidden: the user has not seen it.
    pub fn has_news(&self) -> bool {
        self.hidden && self.how_many_came() != self.seen
    }

    /// How many pages came, or in a conversation how many answers did.
    fn how_many_came(&self) -> u64 {
        self.conversation()
            .map_or(self.came, AiConversation::how_many_came)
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

    /// What a navigation to `address` that the shown Rust page started, or a link of the conversation
    /// shown, goes with: the policy decides the engine and the cookie context when it leaves the
    /// page's origin. One it opens outside the browser goes there.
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
        let words = self.words_for(&address);
        Ok(PageLink {
            address,
            from,
            site,
            words,
        })
    }

    fn go_by(&mut self, link: PageLink, meanwhile: Meanwhile) -> Nav {
        let start = Start {
            from: Some(link.from),
            site: link.site,
            hops: Vec::new(),
            undo: Undo::Discard,
            waited: false,
            began: None,
        };
        self.words = Some(link.words);
        self.go_with(link.address, How::Push, start, meanwhile)
    }

    /// Reads link `href` of the shown page for another tab to open ([`BrowserTab::open_link`]): by
    /// the rules of [`BrowserTab::follow_link`], with what it goes with, and why not when it is
    /// refused or went out of the browser. This tab stays where it is. Only a page the Rust engine
    /// shows has links to read: of an HTML page, in a web view, the browser sees none.
    ///
    /// Of a conversation, `href` is a link of an answer. Nobody vouches for it, so it leads only where
    /// a link of a strange site does: to a whole URL ([`Address::parse`]) the policy lets a link go
    /// to, with the cookies of another site's link.
    pub fn read_link(&mut self, href: &str) -> Result<PageLink, String> {
        let address = self.link_address(href)?;
        self.leave_by(address)
    }

    /// Where link `href` of the shown page leads, and why not when it is refused. Nothing goes there.
    pub fn link_address(&self, href: &str) -> Result<Address, String> {
        if self.conversation().is_some() {
            return address_of_link(href);
        }
        let page = self.runtime_tab();
        let page = page.ok_or("no page is open whose links the browser can read")?;
        let target = self.resolve(href)?;
        Ok(Address::of_target(&page.context().origin, &target))
    }

    /// Opens a link another tab's page showed ([`BrowserTab::read_link`]), as a new entry. It is a
    /// navigation that page started, not the user: its cookies are the ones the link would carry. The user
    /// had the tab go there all the same, so an address half typed in it is not typed on.
    pub fn open_link(&mut self, link: PageLink) -> Nav {
        self.typing.apply(TypingEvent::Navigated);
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

    /// The URL of the page the tab shows or waits for: whose links and requests they are.
    fn current_url(&self) -> Option<String> {
        self.asked().map(Address::url)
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
        self.history.go(delta)?;
        let address = self.history.to_load()?;
        self.typing.apply(TypingEvent::Navigated);
        Some(self.go(
            address,
            How::Traverse(delta),
            Start::user(Undo::Step(-delta)),
        ))
    }

    /// Loads the current entry in a tab made with the history of a closed one
    /// ([`BrowserTab::with_history`]), as going back to it from another origin does: it is scrolled where
    /// it was left. `None` where there is no entry, as in a conversation.
    pub fn reopen(&mut self) -> Option<Nav> {
        let address = self.history.to_load()?;
        Some(self.go(address, How::Traverse(0), Start::user(Undo::Stay)))
    }

    /// Loads the current entry again: the address the tab says it is at, also after that did not load and
    /// the page before still shows. Which engine shows it is decided again. Where the site led elsewhere from
    /// what an earlier run left the tab at, that is asked for once more. `None` where there is no entry, as
    /// in a conversation: its last question is asked again by [`AiConversation::retry`].
    pub fn reload(&mut self) -> Option<Nav> {
        let address = self.history.to_load()?;
        self.typing.apply(TypingEvent::Navigated);
        Some(self.go(address, How::Reload, Start::user(Undo::Stay)))
    }

    /// Loads the page that is there once more, as its site asks for it.
    fn load_again(&mut self) -> Option<Nav> {
        let address = self.address()?.clone();
        Some(self.go(address, How::Reload, Start::user(Undo::Stay)))
    }

    /// Stops the load in flight: the runtime abandons it and the last good page stays (a web
    /// surface is asked to stop, if its backend can), or the tab says what was stopped
    /// ([`LoadState::Stopped`]). The window drops the [`Nav`] it was running. In a conversation, stops
    /// the answer under way: what had come of it stays.
    pub fn stop(&mut self) {
        // No navigation is under way where a conversation is.
        if let Some(conversation) = self.conversation_mut() {
            conversation.stop();
            return;
        }
        self.generation += 1;
        let undecided = self.is_undecided();
        let brought = self.brought();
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
                let interrupted = cell.interrupt(epoch, key);
                drop(cell);
                // Of a page there is nothing of, the page area says it.
                if interrupted && !self.is_stopped() {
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
            Slot::Open(t) if undecided => {
                t.withdraw();
            }
            Slot::Open(t) => t.cancel(),
            Slot::Web(w) => {
                // A backend that cannot stop says so; the load goes on, harmlessly.
                let _ = self.web.with_surface(w.surface, |s| s.stop());
            }
            _ => {}
        }
        // What came of it stays, and nobody reports that any more.
        if let Some((page, landed)) = brought
            && !self.is_stopped()
            && let Some(tab) = self.runtime_tab().cloned()
            && loaded_page(&tab).is_some_and(|(there, _)| there == page)
        {
            self.enter_page(&tab.context(), page, landed);
        }
    }

    /// Starts a navigation to `address`: the one place a navigation begins. It always goes to
    /// the Rust engine first (see the module documentation).
    fn go(&mut self, address: Address, how: How, start: Start) -> Nav {
        self.go_with(address, how, start, Meanwhile::Nothing)
    }

    /// [`BrowserTab::go`], showing `meanwhile` at once when the navigation stays on the page's
    /// origin.
    fn go_with(
        &mut self,
        address: Address,
        how: How,
        mut start: Start,
        meanwhile: Meanwhile,
    ) -> Nav {
        let is_whole = matches!(self.load_state(), LoadState::Ready { .. });
        let waits = self.waits();
        self.generation += 1;
        self.notice = None;
        self.restarted = false;
        if how == How::Push {
            let words = self.words.take();
            let words = words.unwrap_or_else(|| self.words_for(&address));
            let search = self.leads_on(&address);
            self.history.push(address.clone());
            self.history.looks_for(words);
            self.history.is_of(search);
        }
        self.led_to = (how == How::Redirect).then(|| address.clone());
        let entry = self.history.current().cloned();
        let place = |e: &Entry| {
            Some(Restore {
                of: e.address.clone(),
                place: e.scroll()?,
                is_earlier: e.left.is_some(),
            })
        };
        self.scroll_restore = match how {
            How::Traverse(_) => entry.as_ref().and_then(place),
            // Nobody saw the page in this run of the browser yet: it is read where an earlier one left it,
            // also if the user has it loaded once more because it did not come. So is one of which only a part
            // came, or whose program did not run: they wait for the rest of it. Any other begins at its top.
            How::Reload => {
                let was_left = |e: &&Entry| e.left.is_some() && !e.is_led_elsewhere();
                let goes_on = |e: &&Entry| !is_whole || was_left(e);
                entry.as_ref().filter(goes_on).and_then(place)
            }
            // It can lead back.
            How::Redirect => self.scroll_restore.take(),
            How::Push => None,
        };
        let site = start.site;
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
        start.waited |= waits;
        start.began = start.began.or_else(|| self.now());
        self.started = Some((self.generation, start));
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
            self.led_to = None;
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
            Decision::OpenExternally => self.opened_externally(url, &start),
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
            self.led_to = None;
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
                self.zoom_web_view();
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
    /// went. A tab that waited goes on waiting: nobody asked for the page it is at.
    fn opened_externally(&mut self, url: String, start: &Start) -> Finished {
        let undo = start.undo;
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
        let back = match undo {
            Undo::Stay => None,
            Undo::Discard | Undo::Step(_) => self.history.to_load(),
        };
        match back {
            Some(_) if start.waited => {
                self.close_slot();
                self.slot = Slot::Empty;
                self.led_to = None;
                Finished::Taken
            }
            Some(address) => {
                let notice = self.notice.take();
                let nav = self.go(address, How::Reload, Start::user(Undo::Stay));
                self.notice = notice;
                Finished::Continue(nav)
            }
            None if self.history.current().is_none() => {
                self.close_slot();
                self.slot = Slot::Empty;
                // It is of no site any more, whichever it was led to on the way there.
                self.led_to = None;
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
            Decision::OpenExternally => return self.opened_externally(target, &start),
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
            self.notice = Some(format!("The web page's cookies did not come back: {e}."));
        }
        let start = Start {
            from,
            site,
            hops: Vec::new(),
            undo: Undo::Discard,
            waited: false,
            began: None,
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
                        self.history.came();
                    }
                }
                None
            }
            SurfaceEvent::LoadFinished { .. } => {
                self.change_web(|w| w.phase = WebPhase::Loaded);
                self.came += 1;
                self.history.came();
                None
            }
            SurfaceEvent::TitleChanged { title, .. } => {
                // It says itself what it is called: what was left there is over.
                self.change_web(|w| w.title = Some(title.as_str().to_owned()));
                self.history.came();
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

    /// Where the reader of page `page` is to be after a back or forward, taken once. It is the place
    /// of the page gone back to: while that one loads, the page shown meanwhile has none. Nor has one that
    /// came at another address, where the site led to.
    pub fn take_scroll_restore(&mut self, page: PageId) -> Option<LeftAt> {
        let meanwhile = self.runtime_tab().is_some_and(|t| {
            let t = t.borrow();
            !t.state().is_loaded() && t.state().shown() == Some(page)
        });
        if meanwhile {
            return None;
        }
        let restore = self.scroll_restore.take()?;
        let is_it = self.landed_at().is_none_or(|at| at == restore.of);
        is_it.then_some(restore.place)
    }

    /// Whether the place [`BrowserTab::take_scroll_restore`] gives next was left by an earlier run of the
    /// browser.
    pub fn restores_earlier(&self) -> bool {
        self.scroll_restore.as_ref().is_some_and(|r| r.is_earlier)
    }

    /// Whether an interactive page is on its way that is to be scrolled somewhere, if it is the one that is
    /// the place of. That is known once the load says where it ended, close behind the page's first frame:
    /// until then the frame does not show.
    fn is_to_land(&self) -> bool {
        let is_to_scroll = |restore: &Restore| restore.place.anchor != ScrollAnchor::default();
        let on_its_way =
            |t: &TabHandle| matches!(t.borrow().state(), TabState::AwaitingInput { .. });
        self.scroll_restore.as_ref().is_some_and(is_to_scroll)
            && self.runtime_tab().is_some_and(on_its_way)
    }

    /// The index of the history's entry that `page` of the tab's runtime tab shows, if one does: the one
    /// [`BrowserTab::note_scroll`] would note a place for. This one changes nothing.
    pub fn entry_shown(&self, page: PageId) -> Option<usize> {
        let tab = self.runtime_tab()?.context().tab;
        match self.brought() {
            Some((brought, _)) if brought == page => self.history.cursor(),
            _ => self.history.entry_of(tab, page),
        }
    }

    /// The same when where the page is scrolled to is worth keeping with that entry ([`Entry::kept`]): not of
    /// one the site led to, from what an earlier run left or while the entry has the address from before that.
    pub(crate) fn entry_to_keep(&self, page: PageId) -> Option<usize> {
        let at = self.entry_shown(page)?;
        let entry = &self.history.entries()[at];
        let is_there = match self.history.cursor() {
            Some(cursor) if cursor == at => {
                let landed = self.landed_at();
                !self.is_led_elsewhere() && landed.is_none_or(|landed| landed == entry.address)
            }
            _ => !entry.is_led_elsewhere(),
        };
        is_there.then_some(at)
    }

    /// Records where the reader of the shown page is, for back and forward. A page may
    /// be drawn, and left, before its load reported back ([`BrowserTab::finished`]): its
    /// history entry takes it here then.
    pub fn note_scroll(&mut self, page: PageId, at: LeftAt) {
        let Some(h) = self.runtime_tab().cloned() else {
            return;
        };
        let ctx = h.context().clone();
        if let Some((brought, landed)) = self.brought()
            && brought == page
        {
            self.enter_page(&ctx, page, landed);
        }
        self.history.note_scroll(ctx.tab, page, at);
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
        if let Some(address) = self.asked().filter(|_| self.is_stopped()) {
            return PageView::Stopped {
                address: address.clone(),
            };
        }
        if let Slot::Open(_) = &self.slot
            && !self.is_to_land()
        {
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
            if self
                .guest_failure()
                .is_some_and(|(step, _)| step != GuestStep::Load)
                && let LoadState::Failed { error, .. } = self.load_state()
            {
                return PageView::Error(error);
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
        self.is_undecided()
            || self.runtime_tab().is_some_and(|t| {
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
        // The page before, if any, shows as it does while a load runs.
        let undecided = self.is_undecided();
        let result = match &mut self.slot {
            Slot::Empty => return PageView::Blank,
            Slot::Conversation(_) => return PageView::Conversation,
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
                        banner: new.banner.filter(|_| !undecided),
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
            View::Error(_) if undecided => return PageView::Blank,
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
            banner: banner.filter(|_| !undecided),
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

    /// Whether the page last drawn bound key `stroke`, whatever of it can be used now.
    pub fn binds(&self, stroke: &Keystroke<'_>) -> bool {
        self.drawn_tree().is_some_and(|tree| {
            let mut keys = tree
                .walk()
                .filter_map(|(_, node, _)| node.props().shortcut());
            keys.any(|keys| Shortcut::parse(keys).is_ok_and(|bound| bound.is(stroke)))
        })
    }

    fn page_element<R>(&self, id: &str, read: impl Fn(NodeId, &rweb_view::Node) -> R) -> Option<R> {
        let tree = self.drawn_tree()?;
        tree.walk()
            .find(|(_, n, _)| n.props().key() == Some(id))
            .map(|(node, n, _)| read(node, n))
    }

    /// The tree of the page last drawn: the first frame's while it shows, or the guest's.
    fn drawn_tree(&self) -> Option<Rc<rweb_view::Tree>> {
        if self.is_to_land() {
            return None;
        }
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
                let nav = self.load_again()?;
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
    /// not run, otherwise the runtime tab's state name, and `none` without a runtime tab;
    /// `conversation` for one.
    pub fn state_word(&self) -> &'static str {
        if self.conversation().is_some() {
            return "conversation";
        }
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

    /// Closes the tab: its runtime tab (pages, grants, prompts, GPU account), its web surface or
    /// its conversation goes.
    pub fn close(&mut self) {
        self.generation += 1;
        self.started = None;
        self.close_slot();
        self.slot = Slot::Empty;
    }

    /// Closes the tab, for good, and hands over what is kept of it ([`BrowserTab::again`]). An answer that
    /// was under way was stopped with it.
    pub(crate) fn close_and_keep(&mut self) -> Kept {
        let kept = match std::mem::replace(&mut self.slot, Slot::Empty) {
            Slot::Conversation(mut conversation) => {
                conversation.stop();
                Kept::Conversation(conversation)
            }
            slot => {
                self.slot = slot;
                Kept::History(self.history.without_pages())
            }
        };
        self.close();
        kept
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

/// A guest's banner, as the tab's error.
fn guest_error(message: String) -> TabError {
    TabError::Guest(Diagnostic::general("guest", message))
}

/// Why the guest of the page at `path` did not run, as the tab's error: it failed at `step`, for
/// `reason`. What of that is known by its type is so in the error.
fn not_run(path: &str, step: GuestStep, reason: String) -> TabError {
    match step {
        GuestStep::Newer => TabError::NoGuest(NoGuest::Newer(reason)),
        GuestStep::Offer => TabError::NoGuest(NoGuest::Refused(reason)),
        GuestStep::Request(kind) => TabError::Load {
            path: path.to_owned(),
            error: LoadError::Fetch(FetchError::new(kind, reason)),
        },
        step => guest_error(crate::guest::failure_notice(step, &reason)),
    }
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

/// `raw` as a title is shown: see [`BrowserTab::title`]. White space of any kind, the end of a line too, is
/// one space. Empty when nothing of it is to be seen. It is made for each frame, and what a conversation begins
/// with can be a long text, so no more is read than is shown.
pub(crate) fn shown_title(raw: &str) -> String {
    let (mut line, mut behind_space) = (String::new(), false);
    for c in shown_chars(raw) {
        if line.len() > MAX_TITLE_BYTES {
            break;
        }
        match c {
            ' ' => behind_space = true,
            c => {
                if behind_space && !line.is_empty() {
                    line.push(' ');
                }
                behind_space = false;
                line.push(c);
            }
        }
    }
    let title = cut(&line, MAX_TITLE_BYTES).trim_end();
    // Joiners and selectors only say how the characters beside them look.
    let looks = |c| matches!(c, ' ' | '\u{200c}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}');
    match title.chars().all(looks) {
        true => String::new(),
        false => title.to_owned(),
    }
}

/// `text`, which a page or its server may have chosen a part of, as one of the browser's own rows says
/// it: on one line, no longer than a few of the row, with nothing in it that turns text round or does
/// not show. So it cannot push the browser's words out of sight, nor stand apart from them.
pub fn said_in_a_row(text: &str) -> String {
    shortened(&plain_line(text), MAX_SAID_BYTES)
}

/// The most bytes of what one of the browser's rows says ([`said_in_a_row`]).
const MAX_SAID_BYTES: usize = 400;

/// What shows of `raw`, on one line, with white space of any kind as one space.
fn plain_line(raw: &str) -> String {
    one_line(&shown(raw))
}

/// `raw` without what does not show and what turns text round, so that it can stand beside words of the
/// browser's own. Every white space, the end of a line too, is a space.
pub(crate) fn shown(raw: &str) -> String {
    shown_chars(raw).collect()
}

fn shown_chars(raw: &str) -> impl Iterator<Item = char> + '_ {
    let mut before = ' ';
    raw.chars().filter_map(move |c| {
        before = match c {
            _ if c.is_whitespace() || c.is_control() => ' ',
            // These say how the character before them looks, where there is one.
            '\u{fe00}'..='\u{fe0f}' if before != ' ' => c,
            // A letter of which nothing is raised is a blank.
            '\u{2800}' => return None,
            c if is_unseen(c) => return None,
            c => c,
        };
        Some(before)
    })
}

#[cfg(test)]
mod tests {
    use rweb_runtime::transport::{
        Credentials, FetchError, FetchErrorKind, Fetcher, NotConnected, Request, Response,
    };
    use rweb_runtime::{DefaultEmbedder, RuntimeLimits};
    use rweb_webview::{UnlistedHtml, WebFallbackMode};

    use super::*;
    use crate::ahead::MayGo;
    use crate::ai::{AiError, AiEvent, AiExchange, AiPrompt, AiTurn, Ending};
    use crate::desks::StageMove;
    use crate::embedder::ServiceRequest;
    use crate::history::Place;
    use crate::providers::{ProviderId, ProviderRegistry, Secret, SecretLookup};
    use crate::tabs::Tabs;

    /// A network that reaches nothing and keeps what it was asked for.
    #[derive(Clone, Default)]
    struct Net(Rc<RefCell<Vec<(String, Credentials)>>>);

    impl Fetcher for Net {
        fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
            let asked = (request.url, request.credentials);
            self.0.borrow_mut().push(asked);
            let offline = FetchError::new(FetchErrorKind::Other, "offline");
            Box::pin(std::future::ready(Err(offline)))
        }

        fn connect_ahead(&self, url: &str) -> LocalFuture<Result<(), NotConnected>> {
            self.0.borrow_mut().push((url.into(), Credentials::Omit));
            Box::pin(std::future::ready(Ok(())))
        }
    }

    impl Net {
        fn runtime(&self) -> Rc<Runtime> {
            let embedder = Rc::new(DefaultEmbedder);
            let limits = RuntimeLimits::DEFAULT;
            Rc::new(Runtime::new(Rc::new(self.clone()), embedder, limits))
        }

        fn tab(&self) -> BrowserTab {
            BrowserTab::new(self.runtime())
        }
    }

    /// No key at all.
    struct NoKeys;

    impl SecretLookup for NoKeys {
        fn secret(&self, _: &str) -> Option<Secret> {
            None
        }
    }

    fn service(id: ProviderId) -> AiService {
        let registry = ProviderRegistry::default();
        registry.get(id).and_then(|s| s.ai()).unwrap()
    }

    /// An empty conversation with the service on this computer.
    fn talking(net: &Net) -> BrowserTab {
        let mut tab = net.tab();
        assert!(tab.begin_conversation(service(ProviderId::Local)));
        tab
    }

    /// Asks `question`: the request's generation.
    fn ask(tab: &mut BrowserTab, question: &str) -> u64 {
        let conversation = tab.conversation_mut().unwrap();
        let ask = conversation.ask(AiPrompt::new(question), &NoKeys, &|_| false);
        ask.unwrap().generation()
    }

    fn text(generation: u64, text: &str) -> AiEvent {
        let text = text.into();
        AiEvent::Text { generation, text }
    }

    fn at(url: &str) -> Address {
        Address::parse(url).unwrap()
    }

    #[test]
    fn a_conversation_is_what_its_tab_shows() {
        let net = Net::default();
        let mut tab = net.tab();
        // What the empty tab was told, and what was typed in it, is over.
        tab.set_notice("said before".into());
        tab.type_event(TypingEvent::Refused {
            text: "file://a".into(),
            error: "no address".into(),
        });
        assert!(tab.begin_conversation(service(ProviderId::Claude)));
        assert_eq!((tab.notice(), tab.url_bar()), (None, UrlBar::Idle));

        assert_eq!(tab.load_state(), LoadState::Conversation);
        assert_eq!(tab.load_state().label(), "conversation");
        assert_eq!(tab.state_word(), "conversation");
        assert!(matches!(tab.render(), PageView::Conversation));
        assert_eq!(tab.badge(), Some(Badge::Service(ProviderId::Claude.into())));
        // Its service names it until the first question does, on one line.
        assert_eq!(tab.title(), "Claude");
        let mut tab = talking(&net);
        let first = ask(&mut tab, " When is\nhigh\u{7}tide?\n");
        assert_eq!(tab.title(), "When is high tide?");
        ask(&mut tab, "And low tide?");
        assert_eq!(tab.title(), "When is high tide?");
        let conversation = tab.conversation_mut().unwrap();
        assert!(!conversation.apply(text(first, "At noon")), "overtaken");

        // It has nothing of a page: no address, no engine, nothing to answer, revoke or run.
        assert_eq!((tab.address(), tab.engine()), (None, None));
        assert!(tab.page_context().is_none() && tab.producer().is_none());
        assert!(tab.prompt().is_none() && tab.grants().is_empty());
        assert!(!tab.has_tasks() && tab.next_due().is_none() && tab.changes().is_none());
        assert!(tab.take_page_navigation().is_none() && !tab.is_settled());
        assert!(tab.reload().is_none() && tab.back().is_none() && tab.forward().is_none());
        // It goes on where nobody sees it, and with other surfaces.
        tab.set_hidden(true);
        tab.set_web(net.tab().web().clone());
        assert!(tab.answering());
        assert!(net.0.borrow().is_empty(), "nothing was sent for it");
    }

    #[test]
    fn a_tab_that_waits_is_called_as_it_was_and_asks_nobody_until_it_goes_on() {
        let net = Net::default();
        let left = |title: Option<&str>| {
            let pages = ["https://a.test/1", "https://a.test/2?q"].map(at);
            let history = History::earlier(pages.map(|page| (page, None)), 1);
            net.tab()
                .with_history(history.called(title.map(str::to_owned)))
        };
        let tab = left(Some(" Orders\n of\u{202e} today"));
        assert!(tab.waits() && tab.holds_something() && !tab.is_busy() && !tab.is_reached());
        assert_eq!(tab.load_state(), LoadState::Blank);
        let badge = Badge::Engine(EngineBadge::Rust);
        assert_eq!((tab.engine(), tab.badge()), (None, Some(badge)));
        assert_eq!(tab.address(), Some(&at("https://a.test/2?q")));
        assert_eq!(tab.title(), "Orders of today");
        assert_eq!(tab.kept_title().as_deref(), Some("Orders of today"));
        // One that shows nothing is none, as of a page that is there.
        for none in [None, Some(""), Some("\u{200b} ")] {
            let tab = left(none);
            assert_eq!((tab.kept_title(), tab.title()), (None, "2 · a.test".into()));
        }
        assert!(net.0.borrow().is_empty());

        // While that page loads, and when it does not come, it is still called so. It waits no more.
        let on = |go: fn(&mut BrowserTab) -> Option<Nav>, own: Option<&str>, title: &str| {
            let mut tab = left(Some("Orders"));
            let nav = go(&mut tab).unwrap();
            assert!(!tab.waits(), "{title}");
            let is_called = |tab: &BrowserTab| {
                assert_eq!(tab.kept_title().as_deref(), own, "{title}");
                assert_eq!(tab.title(), own.unwrap_or(title));
            };
            is_called(&tab);
            let Finished::Taken = tab.finished(nav.generation, Ok(())) else {
                panic!("it goes nowhere from there");
            };
            assert!(matches!(tab.load_state(), LoadState::Failed { .. }));
            is_called(&tab);
            let again = tab.reload();
            tab.stop();
            is_called(&tab);
            drop(again);
        };
        let orders = Some("Orders");
        on(BrowserTab::reopen, orders, "2 · a.test");
        on(BrowserTab::reload, orders, "2 · a.test");
        // Wherever else it goes, the title was that of another page. It has that again when it is back there.
        let mut tab = left(Some("Orders"));
        for (go, title) in [
            (BrowserTab::back as fn(&mut BrowserTab) -> Option<Nav>, None),
            (BrowserTab::forward, Some("Orders")),
        ] {
            let nav = go(&mut tab).unwrap();
            let _ = tab.finished(nav.generation, Ok(()));
            assert_eq!(tab.kept_title().as_deref(), title);
            assert_eq!(tab.title(), title.unwrap_or("1 · a.test"));
        }
        // So has the tab that takes its place once it was closed.
        let tab = net.tab().again(tab.close_and_keep());
        assert!(tab.waits());
        assert_eq!(tab.title(), "Orders");
        on(BrowserTab::back, None, "1 · a.test");
        on(|tab| tab.submit("https://b.test/"), None, "b.test");
        let of = |site: &str| {
            net.0
                .borrow()
                .iter()
                .filter(|(url, _)| url.contains(site))
                .count()
        };
        assert_eq!(
            (of("a.test"), of("b.test")),
            (8, 2),
            "each asked once, for one page"
        );
        // An empty tab waits for nothing, nor does one with a conversation.
        assert!(!net.tab().waits() && !talking(&net).waits());
    }

    #[test]
    fn a_page_an_earlier_run_left_is_read_there_however_it_is_loaded() {
        let net = Net::default();
        let place = ScrollAnchor {
            block: 40,
            offset: rweb_flow::units::Lu::whole_px(5),
        };
        let size = TextSize::NORMAL.larger();
        let page = (at("https://a.test/"), Some(Place::Document(place, size)));
        let place = LeftAt {
            anchor: place,
            text_size: size,
            spot: None,
        };
        let mut tab = net.tab().with_history(History::earlier([page], 0));
        // Also when it did not come and the user tries again.
        for load in [BrowserTab::reload, BrowserTab::reopen, BrowserTab::reload] {
            assert!(load(&mut tab).is_some());
            let restore = tab.scroll_restore.clone().unwrap();
            assert_eq!(restore.of, at("https://a.test/"));
            assert_eq!(restore.place, place);
            assert!(restore.is_earlier);
        }
        // Once some of it was there, and not yet all, that is where the user reads it now.
        tab.history.shown_by(TabId(9), PageId(1));
        assert_eq!(tab.history.current().unwrap().scroll(), Some(place.clone()));
        assert!(tab.reload().is_some());
        let restore = tab.scroll_restore.clone().unwrap();
        assert_eq!((restore.place, restore.is_earlier), (place, false));
    }

    #[test]
    fn a_conversation_that_is_begun_again_is_called_by_its_question() {
        let net = Net::default();
        let left = |question: &str| {
            let mut tab = net.tab();
            let conversation = AiConversation::new(service(ProviderId::Local));
            let conversation = conversation.begun_with(Some(question.to_owned()));
            assert!(tab.have_conversation(conversation));
            tab
        };
        let mut tab = left(" When is\nhigh tide?");
        assert_eq!(tab.title(), "When is high tide?");
        assert!(tab.holds_something() && !tab.may_have_text());
        assert!(matches!(tab.render(), PageView::Conversation));
        ask(&mut tab, "Where?");
        assert_eq!(tab.title(), "Where?");
        // One that nothing was asked in is as ever.
        let tab = left(" ");
        assert_eq!(
            (tab.title(), tab.holds_something()),
            ("Local".into(), false)
        );
        assert!(net.0.borrow().is_empty());
    }

    #[test]
    fn stopping_a_conversation_keeps_what_had_come() {
        let mut tab = talking(&Net::default());
        assert!(!tab.answering());
        let generation = ask(&mut tab, "When?");
        assert!(tab.answering());
        let conversation = tab.conversation_mut().unwrap();
        assert!(conversation.apply(text(generation, "At noon")));
        tab.stop();
        assert!(!tab.answering());
        let conversation = tab.conversation().unwrap();
        assert_eq!(conversation.exchange(), &AiExchange::Idle);
        let stopped = AiTurn::Answer {
            text: "At noon".into(),
            ending: Ending::Stopped,
        };
        assert_eq!(conversation.turns()[1], stopped);
    }

    #[test]
    fn the_developer_tools_say_what_a_service_says_of_an_error() {
        use crate::devtools::Snapshot;
        let mut tab = Net::default().tab();
        assert_eq!(Snapshot::of(&tab).error, None);
        assert!(tab.begin_conversation(service(ProviderId::Local)));
        let mut fails = |error: AiError| {
            let generation = ask(&mut tab, "When?");
            assert_eq!(Snapshot::of(&tab).error, None, "it is asked");
            let conversation = tab.conversation_mut().unwrap();
            conversation.apply(AiEvent::Failed { generation, error });
            Snapshot::of(&tab).error.expect("it failed")
        };
        let said = |what: &str| AiError::Status {
            status: 429,
            message: Some(what.to_owned()),
        };
        // Which service it was, its status and its message, on one line.
        assert_eq!(
            fails(said("Slow\n down")),
            "127.0.0.1:11434: the service answered 429: Slow down"
        );
        assert_eq!(
            fails(AiError::Network(FetchError::new(
                FetchErrorKind::Other,
                "offline"
            ))),
            "127.0.0.1:11434: no answer came: offline"
        );
        // However long.
        let long = fails(said(&"é".repeat(5000)));
        assert!(long.len() < 1100 && long.ends_with("é…"), "{}", long.len());
        // One the user stopped has no error.
        ask(&mut tab, "When?");
        tab.stop();
        assert_eq!(Snapshot::of(&tab).error, None);
    }

    #[test]
    fn a_conversation_begins_only_in_an_empty_tab() {
        let net = Net::default();
        let begin = |tab: &mut BrowserTab| tab.begin_conversation(service(ProviderId::Local));
        // One it has stays.
        let mut tab = talking(&net);
        ask(&mut tab, "When?");
        assert!(!begin(&mut tab));
        assert_eq!(tab.conversation().unwrap().turns().len(), 1);

        // Not where a page is on its way, was stopped, failed, or was closed.
        let mut tab = net.tab();
        let nav = tab.open(at("https://a.test/"));
        assert!(!begin(&mut tab));
        assert!(matches!(
            tab.load_state(),
            LoadState::Loading { .. } | LoadState::Failed { .. }
        ));
        drop(nav);
        tab.stop();
        assert!(!begin(&mut tab));
        tab.close();
        assert!(matches!(tab.slot(), Slot::Empty));
        assert!(!begin(&mut tab), "back leads to the page");
        assert!(tab.history().current().is_some());
    }

    #[test]
    fn an_address_takes_the_place_of_a_conversation_and_nothing_leads_back() {
        let net = Net::default();
        let mut tab = talking(&net);
        let generation = ask(&mut tab, "When?");
        let shown = tab.revision();
        let _nav = tab.open(at("https://a.test/x"));
        assert!(tab.conversation().is_none() && tab.conversation_mut().is_none());
        assert!(!tab.answering());
        assert_ne!(tab.badge(), Some(Badge::Service(ProviderId::Local.into())));
        assert_eq!(tab.title(), "x · a.test");
        assert_ne!(tab.revision(), shown);
        assert_eq!(tab.history().entries().len(), 1);
        assert!(!tab.history().can_go_back() && tab.back().is_none());
        assert_eq!(tab.address(), Some(&at("https://a.test/x")));

        // Closed, it is an empty tab: another conversation in it is another one.
        let mut tab = talking(&net);
        let shown = tab.revision();
        tab.close();
        assert_eq!(tab.load_state(), LoadState::Blank);
        assert!(tab.begin_conversation(service(ProviderId::Local)));
        assert_ne!(tab.revision(), shown);
        assert_eq!(tab.title(), "Local");
        let conversation = tab.conversation_mut().unwrap();
        assert!(!conversation.apply(text(generation, "At noon")));
        assert!(conversation.turns().is_empty());
    }

    #[test]
    fn the_revision_moves_with_every_event_of_a_conversation() {
        let mut tab = Net::default().tab();
        let mut seen = vec![tab.revision()];
        let mut moved = |tab: &BrowserTab, what: &str| {
            let now = tab.revision();
            assert!(!seen.contains(&now), "{what}");
            seen.push(now);
        };
        assert!(tab.begin_conversation(service(ProviderId::Local)));
        moved(&tab, "begun");
        let first = ask(&mut tab, "When?");
        moved(&tab, "asked");
        for (what, event) in [
            ("a part", text(first, "At")),
            ("the same part", text(first, "At")),
            (
                "the end",
                AiEvent::Ended {
                    generation: first,
                    ending: Ending::Whole,
                },
            ),
        ] {
            tab.conversation_mut().unwrap().apply(event);
            moved(&tab, what);
        }
        let second = ask(&mut tab, "Where?");
        moved(&tab, "asked again");
        tab.conversation_mut().unwrap().apply(AiEvent::Failed {
            generation: second,
            error: AiError::Cut,
        });
        moved(&tab, "failed");
        let conversation = tab.conversation_mut().unwrap();
        let _ = conversation.retry(&NoKeys, &|_| false).unwrap();
        moved(&tab, "tried again");
        tab.stop();
        moved(&tab, "stopped");
        // Reading it changes nothing.
        let shown = tab.revision();
        let _ = tab.conversation().map(AiConversation::to_document);
        let _ = (tab.render(), tab.title(), tab.load_state());
        assert_eq!(tab.revision(), shown);
    }

    #[test]
    fn a_link_of_an_answer_is_another_sites_wherever_it_leads() {
        let net = Net::default();
        let mut tab = talking(&net);
        let to = at("https://a.test/x?y=1");
        let link = tab.read_link("https://a.test/x?y=1#z").unwrap();
        let expected = PageLink {
            address: to.clone(),
            from: String::new(),
            site: SiteContext::CrossSiteNavigation,
            words: BTreeSet::new(),
        };
        assert_eq!(link, expected);
        assert!(tab.conversation().is_some());
        // The tab it opens in may be at that very site: it is asked for as for a stranger's link,
        // and as the user's only when it is they who go there.
        let mut other = net.tab();
        let _nav = other.open(to.clone());
        let _nav = other.open_link(link);
        let asked = |site| (to.url(), Credentials::Navigation(site));
        assert_eq!(
            *net.0.borrow(),
            [
                asked(SiteContext::SameSite),
                asked(SiteContext::CrossSiteNavigation)
            ]
        );
    }

    #[test]
    fn an_answer_leads_to_whole_addresses_the_browser_opens_and_nowhere_else() {
        let net = Net::default();
        let embedder = Rc::new(BrowserEmbedder::new());
        let mode = WebFallbackMode::BrandedAppShell {
            primary_rust_origin: "https://app.test".into(),
            allowed_html_hosts: vec!["sign-in.test".into()],
            unlisted: UnlistedHtml::OpenExternally,
        };
        let profile = WebProfile::new(mode, [] as [&str; 0], Default::default()).unwrap();
        let web = Rc::new(WebSurfaces::new(Rc::new(profile), embedder.clone()));
        let mut tab = BrowserTab::with_web(net.runtime(), web);
        assert!(tab.begin_conversation(service(ProviderId::Local)));
        let shown = tab.revision();
        for relative in [
            "/x",
            "#y",
            "?q=1",
            "x.html",
            "app.test/x",
            "//app.test/x",
            "",
        ] {
            let why = tab.read_link(relative).unwrap_err();
            assert!(why.contains("not a whole address"), "{relative}: {why}");
        }
        for refused in [
            "javascript:alert(1)",
            "javascript://app.test/%0aalert(1)",
            "data:text/html,x",
            "file:///etc/passwd",
            "http://app.test/",
            "/x?to=https://app.test/",
            "https://user:pw@app.test/",
        ] {
            let why = tab.read_link(refused).unwrap_err();
            assert!(!why.is_empty(), "{refused}");
        }
        assert!(embedder.take_requests().is_empty() && tab.notice().is_none());
        for opened in ["https://app.test/x", "https://sign-in.test/"] {
            assert_eq!(tab.read_link(opened).unwrap().address, at(opened));
        }
        // Where the policy opens it outside, the conversation says so and stays.
        let why = tab.read_link("https://b.test/").unwrap_err();
        assert_eq!(tab.notice(), Some(why.as_str()));
        let sent = embedder.take_requests();
        assert!(
            matches!(&sent[..], [ServiceRequest::OpenExternally(url)] if url == "https://b.test/"),
            "{sent:?}"
        );
        assert_eq!(tab.load_state(), LoadState::Conversation);
        assert_eq!(tab.revision(), shown);
        assert!(net.0.borrow().is_empty());
    }

    #[test]
    fn a_title_is_the_start_of_the_text_on_one_line() {
        for (raw, title) in [
            ("", ""),
            (" \n\u{200b} ", ""),
            ("\n  A  felt\t\u{202e}hat\u{0} \n", "A felt hat"),
            ("a\u{200b}b", "ab"),
        ] {
            assert_eq!(shown_title(raw), title, "{raw:?}");
        }
        // At the most it has, wherever a word or a letter ends there.
        for start in ["", "a", "ab"] {
            for word in ["é", "to ", "a\n\n", &"b".repeat(400)] {
                let raw = format!("{start}{}", word.repeat(300));
                let line = crate::ai::one_line(&shown(&raw));
                let title = cut(&line, MAX_TITLE_BYTES).trim_end();
                assert_eq!(shown_title(&raw), title, "{start}{word}");
            }
        }
    }

    #[test]
    fn nothing_is_done_ahead_for_a_link_of_an_answer() {
        let net = Net::default();
        let mut tabs = Tabs::new(net.runtime());
        assert!(
            tabs.active_mut()
                .begin_conversation(service(ProviderId::Local))
        );
        let tab = tabs.id(0).unwrap();
        let nothing = |tabs: &Tabs| {
            for href in ["https://told.a.test/x", "/x", "javascript:alert(1)"] {
                for to in [MayGo::Link { tab, href }, MayGo::InView { tab, href }] {
                    assert_eq!(tabs.may_go(to).unwrap_err(), NotAhead::OfAnAnswer, "{to:?}");
                }
                assert!(tabs.tab(tab).unwrap().fetch_ahead(href).is_err());
            }
        };
        nothing(&tabs);
        // Wherever the conversation is.
        tabs.apply(StageMove::Open { beside: None }).unwrap();
        tabs.apply(StageMove::DockToBar(tab)).unwrap();
        nothing(&tabs);
        tabs.apply(StageMove::SwitchDesk(1)).unwrap();
        nothing(&tabs);
        assert!(net.0.borrow().is_empty());
    }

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
