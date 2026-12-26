//! A tab: one page at a time, with history and memory bounds.
//!
//! A tab runs no page code. An interactive page comes with its guest module announced and its
//! input: the tab holds it for the embedder, which runs the guest ([`TabState::Held`], see
//! [`crate::guest`]). A document or scene page comes as its data, which the tab keeps as it
//! came ([`DataPage`]).
//!
//! # Lifecycle
//!
//! A tab's state is one [`TabState`] value, and [`TabInstance::apply`] is the only place it
//! changes. Every event a load produces carries the [`NavId`] of the navigation it belongs to;
//! an event of any navigation but the latest is dropped there, so a late response from an
//! older navigation never replaces a newer page.
//!
//! ```text
//!            navigate              route header            guest input
//!   Idle ─────────────▶ Fetching ─────────────▶ AwaitingInput ────────────▶ Held
//!                          │  ▲                     │
//!                          │  └── navigate ─────────┴──── (from any state)
//!                          │   page-data header             data decoded
//!                          ├───────────────────▶ AwaitingData ────────────▶ Ready ◀── back/forward
//!                          ▼ failure                                               to a kept page
//!                       Failed (the last data page with a banner, or an error page)
//!   any ── close ──▶ Closed
//! ```
//!
//! A failed load keeps the last data page that loaded (the view shows it with a banner); with
//! no such page the view is an error page. A page held for its guest is shown by the embedder,
//! not by the tab's view, and takes the place of the last data page: that one is not shown again
//! while the page after it loads, nor when that load is stopped or fails.
//!
//! # A page that arrives in parts
//!
//! A content page (an article) shows from its first part on: the tab is `Ready` then, and how
//! much of the page is here is the page's own state ([`Growth`]), which moves in the same place:
//!
//! ```text
//!   Growing(nav) ──more blocks──▶ Growing(nav)
//!   Growing(nav) ──all of it came──▶ Whole
//!   Growing(nav) ──failure, stop, or another navigation──▶ Cut(why)
//! ```
//!
//! A page that was cut stays, with a banner that says so, and the tab does not keep it for back
//! and forward: going back to it loads it again.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::rc::Rc;
use std::task::Waker;

use rweb::data::PageData;
use rweb::doc::DocBlock;
use rweb_protocol::cookie::SiteContext;
use rweb_protocol::frame::VersionSkew;
use rweb_protocol::frame::{Compressed, StreamFlags};
use rweb_protocol::http::RequestMode;
use rweb_protocol::payload::{GuestBytes, GuestModule as GuestOffer, RouteHeader, ServerPage};
use rweb_protocol::{Capability, RoutePattern};

use crate::context::{PageId, Shared, TabContext, TabId};
use crate::diag::Diagnostic;
use crate::memory::{self, MemoryUse, Pressure};
use crate::transport::{
    LoadError, LocalFuture, StreamItem, TransferStats, answer_to, page_in, page_request,
};

/// A navigation's id: the latest one is the only one whose events count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NavId(pub u64);

/// Why a page is not showing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabError {
    /// The network, the server or the stream failed. What of that the tab has an error of its own for
    /// (`Version`, `NotFrames`, `Redirected`) is not in it.
    Load {
        /// The path that was loaded.
        path: String,
        /// What came of it.
        error: LoadError,
    },
    /// The site's server and this client speak different majors of the protocol: the one that
    /// is out of date says which. Nothing of the page was shown.
    Version(VersionSkew),
    /// The server said the page failed (a status and its message).
    Server {
        /// The path that was loaded (where the fetcher's redirects ended).
        path: String,
        /// The status.
        status: u16,
        /// The message.
        message: String,
    },
    /// The page's guest failed, or could not run (the embedder says why).
    Guest(Diagnostic),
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
    /// The interactive page the server sent cannot run here: see [`NoGuest`].
    NoGuest(NoGuest),
    /// Only the first part of the page arrived ([`Growth::Cut`]): why.
    Cut(String),
}

/// Why an interactive page cannot run as a guest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoGuest {
    /// The server offered no guest module for the page, does not drive it, and sent no first
    /// frame to show in its place.
    NotOffered,
    /// The server announced the page's guest module, and the runtime has no guest engine to
    /// run it on ([`crate::Runtime::with_guest_engine`]).
    NoEngine,
    /// What the server announced is made for a newer embedder than this one, as that says it.
    Newer(String),
    /// The embedder does not run what the server announced, for any other reason, as it says it.
    Refused(String),
}

impl fmt::Display for NoGuest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotOffered => f.write_str("the server offered no module for this page"),
            Self::NoEngine => f.write_str("this browser has no engine to run the page's module"),
            Self::Newer(why) | Self::Refused(why) => f.write_str(why),
        }
    }
}

impl fmt::Display for TabError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Load { path, error } => write!(f, "the page did not load: {path}: {error}"),
            Self::Version(skew) => skew.fmt(f),
            Self::Server {
                status, message, ..
            } => {
                write!(f, "the server failed ({status}): {message}")
            }
            Self::Guest(d) => write!(f, "the page failed: {d}"),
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
            Self::Cut(why) => write!(f, "only the first part of the page arrived: {why}"),
        }
    }
}

impl std::error::Error for TabError {}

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
        /// The last data page, shown meanwhile.
        last_good: Option<PageId>,
        /// Whether its server has answered: the head of the answer is here.
        answered: bool,
    },
    /// An interactive page's route header is in, after its guest module's announcement: its
    /// first frame and its input are on their way.
    AwaitingInput {
        /// The navigation.
        nav: NavId,
        /// The path requested.
        path: String,
        /// The last data page, shown meanwhile.
        last_good: Option<PageId>,
    },
    /// A page-data stream's route header is in: the page's data (its document or scene) is
    /// on its way.
    AwaitingData {
        /// The navigation.
        nav: NavId,
        /// The path requested.
        path: String,
        /// The last data page, shown meanwhile.
        last_good: Option<PageId>,
    },
    /// An interactive page, held for the embedder that runs its guest: the tab's own part of
    /// the page ends here. Only for an embedder that runs guests
    /// ([`crate::Runtime::with_guest_engine`]).
    Held {
        /// The id the page has.
        page: PageId,
        /// What the stream brought.
        held: Box<HeldPage>,
    },
    /// A data page is shown.
    Ready {
        /// The page.
        page: PageId,
    },
    /// The latest load failed.
    Failed {
        /// Why.
        error: TabError,
        /// The data page shown with a banner, if any; otherwise an error page.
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
            Self::AwaitingInput { .. } => "awaiting-input",
            Self::AwaitingData { .. } => "awaiting-data",
            Self::Held { .. } => "held",
            Self::Ready { .. } => "ready",
            Self::Failed { .. } => "failed",
            Self::Closed => "closed",
        }
    }

    /// The navigation in flight, if any.
    pub fn nav(&self) -> Option<NavId> {
        match self {
            Self::Fetching { nav, .. }
            | Self::AwaitingInput { nav, .. }
            | Self::AwaitingData { nav, .. } => Some(*nav),
            _ => None,
        }
    }

    /// Whether a page is loaded: drawn from its data, or held for the embedder that runs its
    /// guest.
    pub fn is_loaded(&self) -> bool {
        matches!(self, Self::Ready { .. } | Self::Held { .. })
    }

    /// The path of the page a navigation loads, or that the tab holds for its guest; `None`
    /// for a data page, which has its own ([`TabInstance::shown_path`]).
    pub fn path(&self) -> Option<&str> {
        match self {
            Self::Fetching { path, .. }
            | Self::AwaitingInput { path, .. }
            | Self::AwaitingData { path, .. } => Some(path),
            Self::Held { held, .. } => Some(&held.path),
            Self::Idle | Self::Ready { .. } | Self::Failed { .. } | Self::Closed => None,
        }
    }

    /// The data page the view shows: the one loaded when there is one, else the last one.
    pub fn shown(&self) -> Option<PageId> {
        match self {
            Self::Ready { page } => Some(*page),
            Self::Fetching { last_good, .. }
            | Self::AwaitingInput { last_good, .. }
            | Self::AwaitingData { last_good, .. }
            | Self::Failed { last_good, .. } => *last_good,
            // The guest shows it, not the tab.
            Self::Held { .. } | Self::Idle | Self::Closed => None,
        }
    }

    fn last_good(&self) -> Option<PageId> {
        match self {
            Self::Ready { page } => Some(*page),
            Self::Fetching { last_good, .. }
            | Self::AwaitingInput { last_good, .. }
            | Self::AwaitingData { last_good, .. }
            | Self::Failed { last_good, .. } => *last_good,
            // The held page took its place: what the user left then is not what is left now.
            Self::Held { .. } | Self::Idle | Self::Closed => None,
        }
    }
}

/// What a held page's stream brought for what runs it ([`TabState::Held`]): its guest module
/// with its input, the token of its instance on its server, or neither; and the page's first
/// frame.
#[derive(Clone, Debug)]
pub struct HeldPage {
    /// The path it was loaded from (where the fetcher's redirects ended).
    pub path: String,
    /// Its route header.
    pub header: RouteHeader,
    /// Its route values.
    pub route: Vec<(String, String)>,
    /// Where its logic runs, and what that needs.
    pub runs: HeldRuns,
    /// The page's first frame, if the stream sent one (its id is the page's).
    pub frame: Option<FirstFrame>,
}

/// Where a held page's logic runs.
#[derive(Clone, Debug)]
pub enum HeldRuns {
    /// In the browser, as the guest module the stream announced.
    Guest {
        /// The module.
        module: GuestOffer,
        /// The module's input for the page.
        input: Vec<u8>,
    },
    /// On its server (`SERVER_PAGE`): the browser sends the page's events up.
    Server(ServerPage),
    /// Nowhere: the stream ended after the first frame, with no module announced and no
    /// instance named. The frame is all there is of the page, and it takes no input.
    Nothing,
}

impl HeldPage {
    /// The bytes the tab's memory account counts for it: its input and its first frame.
    pub fn bytes(&self) -> usize {
        let input = match &self.runs {
            HeldRuns::Guest { input, .. } => input.len(),
            HeldRuns::Server(s) => s.token.as_str().len(),
            HeldRuns::Nothing => 0,
        };
        input + self.frame.as_ref().map_or(0, |f| f.bytes.len())
    }

    /// The guest module the stream announced, if the page runs as one.
    pub fn module(&self) -> Option<&GuestOffer> {
        match &self.runs {
            HeldRuns::Guest { module, .. } => Some(module),
            HeldRuns::Server(_) | HeldRuns::Nothing => None,
        }
    }

    /// The module's input, if the page runs as a guest.
    pub fn input(&self) -> Option<&[u8]> {
        match &self.runs {
            HeldRuns::Guest { input, .. } => Some(input),
            HeldRuns::Server(_) | HeldRuns::Nothing => None,
        }
    }
}

/// A page's first frame, rendered by the server (`FIRST_FRAME_ZSTD`): what an embedder that
/// runs guests may draw until the page's guest takes over. The tab never applies it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirstFrame {
    /// The id the page gets when it is held.
    pub page: PageId,
    /// The view snapshot batch's bytes, as the server sent them (not checked yet).
    pub bytes: Rc<[u8]>,
}

/// What a navigation's stream brought ahead of the page's input: the guest module it
/// announced (none for a page driven by its server), then the page's first frame once that
/// arrived, and the module's bytes when the stream carries them (after the input).
#[derive(Debug)]
struct Ahead {
    nav: NavId,
    module: Option<GuestOffer>,
    frame: Option<FirstFrame>,
    bytes: StreamedBytes,
}

/// Where the bytes of the module a navigation's stream announced are, as far as the stream
/// goes: they arrive once, are handed out once ([`TabHandle::streamed_module`]), and a stream
/// that ends without them says so, so whoever waits for them stops waiting. When whoever waited
/// has the module otherwise, they are not kept. Moved only by [`TabInstance::move_bytes`].
#[derive(Debug)]
enum StreamedBytes {
    /// The announcement said they are at the module's address: the stream carries none.
    NotPromised,
    /// The announcement said they follow, and they have not arrived yet.
    Expected,
    /// They arrived, as the stream carried them (not checked yet).
    Arrived(Compressed),
    /// They were handed out, or whoever waited for them went: they are not kept when they come.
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
    /// Whoever waited for them does not any more.
    Decline,
}

/// What moves a tab. Load events carry their navigation's id.
#[derive(Debug)]
pub enum TabEvent {
    /// A navigation starts (a link, back or forward to a page that was not kept, a reload).
    Navigate {
        /// Its id.
        nav: NavId,
        /// The path.
        path: String,
    },
    /// The head of the answer arrived: its status and headers.
    Answered {
        /// The navigation.
        nav: NavId,
    },
    /// An interactive page's route header arrived, after its guest module's announcement.
    Header {
        /// The navigation.
        nav: NavId,
    },
    /// A page-data stream's route header arrived: the page comes as its data.
    DataHeader {
        /// The navigation.
        nav: NavId,
    },
    /// The page's data arrived and decoded, or the first part of it: it becomes the tab's page.
    DataReady {
        /// The navigation.
        nav: NavId,
        /// The id the page gets.
        page: PageId,
        /// The page.
        data: Box<DataPage>,
    },
    /// More of the page that is arriving in parts.
    DataMore {
        /// The navigation.
        nav: NavId,
        /// The blocks after those before.
        blocks: Vec<DocBlock>,
        /// Their encoded size.
        bytes: usize,
    },
    /// All of the page that was arriving in parts is here.
    DataWhole {
        /// The navigation.
        nav: NavId,
    },
    /// The page's input arrived: the page is held for its guest.
    Held {
        /// The navigation.
        nav: NavId,
        /// The id the page gets.
        page: PageId,
        /// What the stream brought.
        held: Box<HeldPage>,
    },
    /// The navigation failed, or the rest of its page did not come.
    LoadFailed {
        /// The navigation.
        nav: NavId,
        /// Why.
        error: TabError,
    },
    /// Back or forward to a data page the tab still holds.
    Restore {
        /// The navigation.
        nav: NavId,
        /// The page.
        page: PageId,
    },
    /// The navigation in flight, or the rest of the page it shows, is abandoned.
    Cancel,
    /// The navigation that failed with an answer that is not the tab's to show (see
    /// [`TabHandle::withdraw`]) is withdrawn.
    Withdraw,
    /// The last data page is to show again, whatever is on its way or failed (see
    /// [`TabHandle::show_last`]).
    ShowLast,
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

/// A page drawn from its data: the document or scene a document or scene page rendered on the
/// server, kept as it came.
#[derive(Clone, Debug, PartialEq)]
pub struct DataPage {
    /// The path it was loaded from.
    pub path: String,
    /// The route header it came with.
    pub header: RouteHeader,
    /// What the page rendered.
    pub data: PageData,
    /// The data's encoded size, which the tab's memory account counts for it.
    pub bytes: usize,
    /// How much of it is here.
    pub growth: Growth,
}

/// How many bytes of a page that arrives in parts are read in one turn, when that much of it is
/// here already, before the window gets to draw and to hear the user. The part that reaches it is
/// read whole. A part that has to be waited for ends a turn anyway.
pub const TURN_BYTES: usize = 256 * 1024;

/// What is new of a document page to whoever drew the first part of it ([`TabInstance::grown`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Grown {
    /// The blocks after those: none when nothing came.
    pub blocks: Vec<DocBlock>,
    /// The failure to show above the page.
    pub banner: Option<TabError>,
}

/// How much of a data page is here. See the module documentation; [`TabInstance::apply`] is the
/// only place it changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Growth {
    /// Its first part: this navigation's stream brings the rest.
    Growing(NavId),
    /// All of it.
    Whole,
    /// Its first part, and no more comes: why.
    Cut(String),
}

/// What the tab shows.
#[derive(Debug)]
pub enum View {
    /// Nothing: no page loaded yet, or the page shown is held for its guest.
    Blank,
    /// A data page, with a banner when a later load failed.
    Page {
        /// The page.
        page: PageId,
        /// Its document or scene, as it came.
        data: PageData,
        /// The failure to show above it.
        banner: Option<TabError>,
    },
    /// No page can show: why.
    Error(TabError),
}

/// One history entry: a path, and its data page while the tab keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryEntry {
    /// The path.
    pub path: String,
    /// The data page, until trimming drops it or only a part of it came (then back and forward
    /// load it again). An entry
    /// of a page held for its guest has none: going back to it loads it again.
    pub page: Option<PageId>,
}

/// One tab. Held in a [`TabHandle`]; see the module documentation.
pub struct TabInstance {
    ctx: Rc<TabContext>,
    state: TabState,
    next_nav: u64,
    next_page: u64,
    pages: BTreeMap<PageId, DataPage>,
    history: Vec<HistoryEntry>,
    cursor: Option<usize>,
    pending_target: Option<HistoryTarget>,
    waiters: Vec<Waker>,
    trimmed: usize,
    /// How many events moved it ([`TabInstance::moves`]).
    moves: u64,
    /// What the stream of a navigation brought ahead of the page's input: the guest module it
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

impl fmt::Debug for TabInstance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TabInstance")
            .field("tab", &self.ctx.tab)
            .field("state", &self.state.name())
            .field("history", &self.history)
            .finish_non_exhaustive()
    }
}

impl TabInstance {
    /// The tab's id.
    pub fn id(&self) -> TabId {
        self.ctx.tab
    }

    /// Its context (origin, grants, counters).
    pub fn context(&self) -> &Rc<TabContext> {
        &self.ctx
    }

    /// Its state.
    pub fn state(&self) -> &TabState {
        &self.state
    }

    /// The guest module the navigation in flight announced, if its stream has announced one
    /// (it is the stream's first frame, so it is known before the route header).
    pub fn announced_module(&self) -> Option<&GuestOffer> {
        let nav = self.state.nav()?;
        self.ahead
            .as_ref()
            .filter(|a| a.nav == nav)
            .and_then(|a| a.module.as_ref())
    }

    /// The guest module the newest navigation's stream announced, whether its load is still in
    /// flight, held the page or failed (`None` when it announced none, or a newer navigation
    /// began): what an embedder ends when that load failed.
    pub fn last_announced(&self) -> Option<&GuestOffer> {
        self.ahead
            .as_ref()
            .filter(|a| self.is_newest(a.nav))
            .and_then(|a| a.module.as_ref())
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
            module: Some(module),
            frame: None,
            bytes,
        });
        self.wake();
    }

    /// Whether navigation `nav`'s first frame came.
    fn framed(&self, nav: NavId) -> bool {
        self.ahead
            .as_ref()
            .is_some_and(|a| a.nav == nav && a.frame.is_some())
    }

    /// Notes that navigation `nav`'s route header came with no module announced: a page that
    /// may be driven by its server, whose first frame then comes (dropped for a navigation no
    /// longer in flight).
    fn expect_server_page(&mut self, nav: NavId) {
        if !self.is_current(nav) {
            return;
        }
        self.ahead = Some(Ahead {
            nav,
            module: None,
            frame: None,
            bytes: StreamedBytes::NotPromised,
        });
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
            (StreamedBytes::Expected | StreamedBytes::Arrived(_), BytesMove::Decline) => {
                (StreamedBytes::Taken, None)
            }
            (state, _) => {
                ahead.bytes = state;
                return None;
            }
        };
        ahead.bytes = next;
        self.wake();
        taken
    }

    /// Whether navigation `nav` is still the newest one the tab began, and the tab is open:
    /// the guard of what a stream does after its page was held.
    fn is_newest(&self, nav: NavId) -> bool {
        self.next_nav == nav.0 && !matches!(self.state, TabState::Closed)
    }

    /// Notes that navigation `nav`'s stream sent the page's first frame, `bytes`: the page's
    /// id is reserved now, so the frame and the page it becomes are one. Dropped for a
    /// navigation no longer in flight, one whose route header is not in, or a second frame.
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
        self.wake();
    }

    /// A data page the tab holds.
    pub fn data_page(&self, id: PageId) -> Option<&DataPage> {
        self.pages.get(&id)
    }

    /// The path of the page the tab shows: the one held for its guest, or the data page.
    pub fn shown_path(&self) -> Option<&str> {
        if let TabState::Held { held, .. } = &self.state {
            return Some(&held.path);
        }
        self.state
            .shown()
            .and_then(|p| self.pages.get(&p))
            .map(|p| p.path.as_str())
    }

    /// How much of the data page shown is here; `None` when none shows.
    pub fn growth(&self) -> Option<&Growth> {
        self.pages.get(&self.state.shown()?).map(|p| &p.growth)
    }

    /// Whether the rest of the page shown is arriving.
    pub fn is_growing(&self) -> bool {
        matches!(self.growth(), Some(Growth::Growing(_)))
    }

    /// Whether navigation `nav` is what page `page` grows by.
    fn grows(&self, nav: NavId, page: PageId) -> bool {
        self.pages
            .get(&page)
            .is_some_and(|p| p.growth == Growth::Growing(nav))
    }

    /// No more of page `page` comes, if any was to: what is here of it stays, and it is loaded
    /// again when it is gone back to.
    fn cut(&mut self, page: PageId, why: String) {
        let Some(p) = self.pages.get_mut(&page) else {
            return;
        };
        if !matches!(p.growth, Growth::Growing(_)) {
            return;
        }
        p.growth = Growth::Cut(why);
        for e in &mut self.history {
            if e.page == Some(page) {
                e.page = None;
            }
        }
    }

    /// How many events moved the tab in its life: whoever kept the number knows whether what the
    /// tab shows may have changed since ([`TabHandle::moved`]).
    pub fn moves(&self) -> u64 {
        self.moves
    }

    /// The data pages the tab holds.
    pub fn page_ids(&self) -> Vec<PageId> {
        self.pages.keys().copied().collect()
    }

    /// The history and the index of the current entry.
    pub fn history(&self) -> (&[HistoryEntry], Option<usize>) {
        (&self.history, self.cursor)
    }

    /// The data page of the current history entry, while the tab holds it: the page the last
    /// navigation that loaded (or back and forward) settled on, even when the tab shows an
    /// error or an older page with a banner.
    pub fn current_page(&self) -> Option<PageId> {
        let page = self.history.get(self.cursor?)?.page?;
        self.pages.contains_key(&page).then_some(page)
    }

    /// How many times trimming dropped pages from history.
    pub fn trim_count(&self) -> usize {
        self.trimmed
    }

    /// The tab's memory use, computed from what it holds.
    pub fn memory(&self) -> MemoryUse {
        let shown = self.state.shown();
        let mut used = MemoryUse {
            gpu: usize::try_from(self.ctx.gpu.bytes()).unwrap_or(usize::MAX),
            ahead: self.ctx.shared.ahead.borrow().held(Some(self.ctx.tab)).1,
            ..Default::default()
        };
        if let TabState::Held { held, .. } = &self.state {
            used.page += held.bytes();
        }
        for (id, page) in &self.pages {
            if Some(*id) == shown {
                used.page += page.bytes;
            } else {
                used.history += page.bytes;
            }
        }
        used
    }

    /// What the tab shows: the data page shown (its banner is the failure of a later load, or
    /// that only a part of it came), an error page, or nothing (no page yet, or a page held for
    /// its guest).
    pub fn view(&self) -> View {
        match (self.page_shown(), &self.state) {
            (Some((page, d, banner)), _) => View::Page {
                page,
                data: d.data.clone(),
                banner,
            },
            (None, TabState::Failed { error, .. }) => View::Error(error.clone()),
            (None, _) => View::Blank,
        }
    }

    /// What the tab shows ([`TabInstance::view`]) to whoever drew the first `have` blocks of
    /// document page `page`: only what is new, so that it costs what came and not what is there.
    /// `None` when the tab shows anything else.
    pub fn grown(&self, page: PageId, have: usize) -> Option<Grown> {
        let (_, d, banner) = self.page_shown().filter(|(p, ..)| *p == page)?;
        let PageData::Document(d) = &d.data else {
            return None;
        };
        Some(Grown {
            blocks: d.blocks.get(have..)?.to_vec(),
            banner,
        })
    }

    /// The data page the tab shows, with the failure to show above it: that of a later load, or
    /// that only a part of the page came.
    fn page_shown(&self) -> Option<(PageId, &DataPage, Option<TabError>)> {
        let (id, failed) = match &self.state {
            TabState::Failed { error, last_good } => (*last_good, Some(error)),
            s => (s.shown(), None),
        };
        let (id, page) = id.and_then(|id| Some((id, self.pages.get(&id)?)))?;
        let banner = failed.cloned().or_else(|| match &page.growth {
            Growth::Cut(why) => Some(TabError::Cut(why.clone())),
            Growth::Growing(_) | Growth::Whole => None,
        });
        Some((id, page, banner))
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
                let last_good = s.last_good();
                if let Some(page) = last_good {
                    self.cut(page, "the tab went to another page".to_owned());
                }
                (
                    S::Fetching {
                        nav,
                        path,
                        last_good,
                        answered: false,
                    },
                    Applied::Yes,
                )
            }
            (
                S::Fetching {
                    nav,
                    path,
                    last_good,
                    ..
                },
                TabEvent::Answered { nav: n },
            ) if n == nav => (
                S::Fetching {
                    nav,
                    path,
                    last_good,
                    answered: true,
                },
                Applied::Yes,
            ),
            (
                S::Fetching {
                    nav,
                    path,
                    last_good,
                    ..
                },
                TabEvent::Header { nav: n },
            ) if n == nav => (
                S::AwaitingInput {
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
                    ..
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
                S::AwaitingData { nav, .. },
                TabEvent::DataReady {
                    nav: n,
                    page: id,
                    data,
                },
            ) if n == nav => {
                self.pages.insert(id, *data);
                self.record_history(id);
                (S::Ready { page: id }, Applied::Yes)
            }
            (S::Ready { page }, TabEvent::DataMore { nav, blocks, bytes })
                if self.grows(nav, page) =>
            {
                if let Some(p) = self.pages.get_mut(&page)
                    && let PageData::Document(d) = &mut p.data
                {
                    d.blocks.extend(blocks);
                    p.bytes = p.bytes.saturating_add(bytes);
                }
                (S::Ready { page }, Applied::Yes)
            }
            (S::Ready { page }, TabEvent::DataWhole { nav }) if self.grows(nav, page) => {
                if let Some(p) = self.pages.get_mut(&page) {
                    p.growth = Growth::Whole;
                }
                (S::Ready { page }, Applied::Yes)
            }
            (S::Ready { page }, TabEvent::LoadFailed { nav, error }) if self.grows(nav, page) => {
                self.cut(
                    page,
                    match error {
                        TabError::Load { path, error } => format!("{path}: {error}"),
                        e => e.to_string(),
                    },
                );
                (S::Ready { page }, Applied::Yes)
            }
            (S::Ready { page }, TabEvent::Cancel)
                if self
                    .pages
                    .get(&page)
                    .is_some_and(|p| matches!(p.growth, Growth::Growing(_))) =>
            {
                self.cut(page, "the load was stopped".to_owned());
                (S::Ready { page }, Applied::Yes)
            }
            (S::AwaitingInput { nav, .. }, TabEvent::Held { nav: n, page, held }) if n == nav => {
                // An entry without a kept page: going back to it loads it again.
                self.record_history_entry(held.path.clone(), None);
                (S::Held { page, held }, Applied::Yes)
            }
            (
                S::Fetching { nav, last_good, .. }
                | S::AwaitingInput { nav, last_good, .. }
                | S::AwaitingData { nav, last_good, .. },
                TabEvent::LoadFailed { nav: n, error },
            ) if n == nav => {
                self.pending_target = None;
                (S::Failed { error, last_good }, Applied::Yes)
            }
            (s, TabEvent::Restore { nav, page })
                if s.nav() == Some(nav) && self.pages.contains_key(&page) =>
            {
                self.record_history(page);
                (S::Ready { page }, Applied::Yes)
            }
            (
                S::Fetching { last_good, .. }
                | S::AwaitingInput { last_good, .. }
                | S::AwaitingData { last_good, .. },
                TabEvent::Cancel,
            ) => {
                self.pending_target = None;
                (self.back_to(last_good), Applied::Yes)
            }
            (
                S::Failed {
                    error: TabError::NotFrames { .. } | TabError::Redirected { .. },
                    last_good,
                },
                TabEvent::Withdraw,
            ) => (self.back_to(last_good), Applied::Yes),
            (
                S::Fetching {
                    last_good: Some(page),
                    ..
                }
                | S::AwaitingInput {
                    last_good: Some(page),
                    ..
                }
                | S::AwaitingData {
                    last_good: Some(page),
                    ..
                }
                | S::Failed {
                    last_good: Some(page),
                    ..
                },
                TabEvent::ShowLast,
            ) if self.pages.contains_key(&page) => {
                self.pending_target = None;
                (S::Ready { page }, Applied::Yes)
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
            self.moves += 1;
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
            self.wake();
        }
        applied
    }

    /// The state that shows `last_good` again, if the tab still holds it, or nothing.
    fn back_to(&self, last_good: Option<PageId>) -> TabState {
        match last_good {
            Some(page) if self.pages.contains_key(&page) => TabState::Ready { page },
            _ => TabState::Idle,
        }
    }

    fn wake(&mut self) {
        for w in self.waiters.drain(..) {
            w.wake();
        }
    }

    fn record_history(&mut self, page: PageId) {
        let path = self.pages[&page].path.clone();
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

    /// Data pages that neither the state nor the history refers to are dropped.
    fn drop_unreachable_pages(&mut self) {
        let mut keep: Vec<PageId> = self.history.iter().filter_map(|e| e.page).collect();
        keep.extend(self.state.shown());
        keep.extend(self.state.last_good());
        self.pages.retain(|id, _| keep.contains(id));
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

    /// A new page id, for the page a load is about to keep or hold.
    pub fn reserve_page(&mut self) -> PageId {
        self.next_page += 1;
        PageId(self.next_page)
    }

    /// Trims under soft pressure, and fails the page under hard pressure. Returns whether the
    /// page can stay.
    pub fn enforce_memory(&mut self) -> bool {
        let limits = self.ctx.shared.limits.memory;
        if memory::pressure(&self.memory(), &limits) == Pressure::Normal {
            return true;
        }
        // Soft: drop the answers fetched ahead (oldest first), then the pages kept for back
        // and forward.
        let over = self.memory().total().saturating_sub(limits.soft_bytes);
        self.ctx.shared.ahead_do(crate::ahead::AheadMove::Trim {
            tab: self.ctx.tab,
            bytes: over,
        });
        if memory::pressure(&self.memory(), &limits) == Pressure::Normal {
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
        self.drop_unreachable_pages();
        if dropped {
            self.trimmed += 1;
        }
        let used = self.memory();
        if memory::pressure(&used, &limits) == Pressure::Hard {
            self.apply(TabEvent::OutOfMemory(TabError::OutOfMemory {
                used: used.total(),
                limit: limits.hard_bytes,
            }));
            return false;
        }
        true
    }
}

/// Lets whatever else waits on the executor run once: the window's next frame, between two turns
/// of a page that arrives in parts.
pub async fn yield_now() {
    let mut yielded = false;
    std::future::poll_fn(|cx| {
        if std::mem::replace(&mut yielded, true) {
            return std::task::Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        std::task::Poll::Pending
    })
    .await
}

/// Why loading `path` failed, as a tab says it: the one place a load error becomes a tab's.
fn load_error(path: &str, e: LoadError) -> TabError {
    match e {
        LoadError::Version(skew) => TabError::Version(skew),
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
        error => TabError::Load {
            path: path.to_owned(),
            error,
        },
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

/// A shared handle to a tab: what an embedder holds. Loads run as futures on the embedder's
/// executor; the tab is borrowed only between awaits, so several navigations can be in flight
/// at once (the newest wins).
#[derive(Clone)]
pub struct TabHandle(Rc<RefCell<TabInstance>>);

impl fmt::Debug for TabHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.borrow().fmt(f)
    }
}

impl TabHandle {
    /// A new tab in context `ctx`.
    pub(crate) fn new(ctx: Rc<TabContext>) -> Self {
        Self(Rc::new(RefCell::new(TabInstance {
            ctx,
            state: TabState::Idle,
            next_nav: 0,
            next_page: 0,
            pages: BTreeMap::new(),
            history: Vec::new(),
            cursor: None,
            pending_target: None,
            waiters: Vec::new(),
            ahead: None,
            trimmed: 0,
            moves: 0,
        })))
    }

    /// The tab, borrowed. Do not hold the borrow across an `.await`.
    pub fn borrow(&self) -> std::cell::Ref<'_, TabInstance> {
        self.0.borrow()
    }

    /// The tab, borrowed mutably. Do not hold the borrow across an `.await`.
    pub fn borrow_mut(&self) -> std::cell::RefMut<'_, TabInstance> {
        self.0.borrow_mut()
    }

    /// The tab's context.
    pub fn context(&self) -> Rc<TabContext> {
        self.borrow().ctx.clone()
    }

    /// The name of the tab's state.
    pub fn state_name(&self) -> &'static str {
        self.borrow().state.name()
    }

    /// What the tab shows ([`TabInstance::view`]).
    pub fn view(&self) -> View {
        self.borrow().view()
    }

    /// Resolves once `pred` holds for the tab's state (checked now and after each change).
    pub async fn wait_until(&self, pred: impl Fn(&TabState) -> bool) {
        std::future::poll_fn(|cx| {
            let mut tab = self.0.borrow_mut();
            if pred(&tab.state) {
                std::task::Poll::Ready(())
            } else {
                tab.waiters.push(cx.waker().clone());
                std::task::Poll::Pending
            }
        })
        .await
    }

    /// Resolves once an event moved the tab after the first `seen` ones
    /// ([`TabInstance::moves`]): its state, or how much of its page is here, may be another.
    pub async fn moved(&self, seen: u64) {
        std::future::poll_fn(|cx| {
            let mut tab = self.0.borrow_mut();
            if tab.moves > seen {
                std::task::Poll::Ready(())
            } else {
                tab.waiters.push(cx.waker().clone());
                std::task::Poll::Pending
            }
        })
        .await
    }

    /// Resolves with the guest module the navigation in flight announced, as soon as its stream
    /// does (before its route header), or the module of the page the tab holds (the stream may
    /// have come at once, up to the page's input); or with `None` once it cannot announce one
    /// any more: its route header came without one, or no navigation is in flight and no page
    /// is held (it ended, failed, was overtaken, or the tab went back to a page it kept). An
    /// embedder that runs guests starts fetching and compiling the module then, while the rest
    /// of the stream arrives (the module's bytes, when they follow the page's input).
    pub async fn announced_module(&self) -> Option<GuestOffer> {
        std::future::poll_fn(|cx| {
            let mut tab = self.0.borrow_mut();
            if let Some(m) = tab.announced_module() {
                return std::task::Poll::Ready(Some(m.clone()));
            }
            if let TabState::Held { held, .. } = &tab.state {
                return std::task::Poll::Ready(held.module().cloned());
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
    /// stream sends one (before the page's input), or of the page the tab holds; or with
    /// `None` once none can come (no navigation is in flight and no page is held, or the held
    /// page came without one). An embedder that runs guests draws it until the guest takes
    /// over.
    ///
    /// It is about the navigation in flight when first polled: once that one is overtaken,
    /// it resolves with `None`, never with a newer navigation's frame.
    pub async fn first_frame(&self) -> Option<FirstFrame> {
        let mut about: Option<Option<NavId>> = None;
        std::future::poll_fn(|cx| {
            let mut tab = self.0.borrow_mut();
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
    /// navigation carries for it (`GUEST_BYTES_ZSTD`, after the page's input), as they came:
    /// still compressed and not checked (see [`crate::Runtime::accept_streamed_module`]). They
    /// are handed out once. Resolves with `None` when they cannot come: that navigation's
    /// stream did not announce `module`, or said the bytes are at its address, or ended, failed
    /// or was dropped without them, or a newer navigation began, or the tab closed.
    ///
    /// It is about the newest navigation when called: once that one is overtaken, it resolves
    /// with `None`, never with a newer navigation's bytes. Dropped before it resolved, polled or
    /// not (the module was had otherwise), it declines the bytes: the tab does not keep them.
    pub fn streamed_module(
        &self,
        module: &[u8; 32],
    ) -> impl Future<Output = Option<Compressed>> + use<> {
        /// The navigation whose bytes are waited for; dropping it declines them, which is
        /// nothing once they were taken or cannot come.
        struct Waits(TabHandle, NavId);
        impl Drop for Waits {
            fn drop(&mut self) {
                if let Ok(mut tab) = self.0.0.try_borrow_mut() {
                    tab.move_bytes(self.1, BytesMove::Decline);
                }
            }
        }
        let nav = {
            let tab = self.0.borrow();
            let newest = NavId(tab.next_nav);
            let ahead = tab.ahead.as_ref().filter(|a| a.nav == newest);
            ahead
                .filter(|a| a.module.as_ref().is_some_and(|m| &m.module == module))
                .map(|a| a.nav)
        };
        let waits = nav.map(|nav| Waits(self.clone(), nav));
        async move {
            let Waits(handle, nav) = waits.as_ref()?;
            let nav = *nav;
            std::future::poll_fn(|cx| {
                let mut tab = handle.0.borrow_mut();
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
    /// elsewhere (opened it outside the browser): the tab shows its last data page again, or
    /// nothing. Any other state is left as it is. Returns whether it applied.
    pub fn withdraw(&self) -> bool {
        let applied = self.borrow_mut().apply(TabEvent::Withdraw) == Applied::Yes;
        self.settle();
        applied
    }

    /// Shows the last data page again, without a request, whatever load is on its way or failed: for an
    /// embedder with a history of its own that goes back to it. The tab's own history is at that page all
    /// along. A tab without one is left as it is. Returns whether a data page shows without anything over it.
    pub fn show_last(&self) -> bool {
        self.borrow_mut().apply(TabEvent::ShowLast);
        self.settle();
        matches!(self.borrow().state(), TabState::Ready { .. })
    }

    /// Closes the tab: its pages, grants and prompts go, and its GPU account closes.
    pub fn close(&self) {
        self.borrow_mut().apply(TabEvent::Close);
        self.settle();
    }

    async fn load(&self, nav: NavId, path: String, site: SiteContext) {
        let loaded = self.load_inner(nav, &path, site).await;
        // However the load ended, module bytes its stream promised and did not bring are not
        // coming: whoever waits for them stops waiting.
        self.borrow_mut().move_bytes(nav, BytesMove::End);
        if let Err(error) = loaded {
            self.borrow_mut().apply(TabEvent::LoadFailed { nav, error });
        }
        self.settle();
    }

    /// Loads `path` for `nav` (a navigation started in cookie context `site`). The page is kept
    /// under the path where the fetcher's redirects ended: its route values, its history entry
    /// and the base its links resolve against come from there.
    async fn load_inner(&self, nav: NavId, path: &str, site: SiteContext) -> Result<(), TabError> {
        let ctx = self.context();
        let shared = ctx.shared.clone();
        let limits = shared.limits;
        let runs_guests = shared.runs_guests.get();
        // An embedder that runs guests lists the origin's modules it holds, so a stream carries
        // a page's module only to one that lacks it.
        let held = runs_guests.then(|| shared.modules.borrow().held(&ctx.origin));
        let request = page_request(&ctx.origin, path, RequestMode::Full, held.as_ref(), site);
        let response = answer_to(&*shared.fetcher, &ctx.origin, request, &ctx.stats)
            .await
            .map_err(|e| load_error(path, e))?;
        self.borrow_mut().apply(TabEvent::Answered { nav });
        let mut stream = match page_in(response, &limits, &ctx.stats) {
            Ok(stream) => stream,
            Err(no_page) => {
                let timer = shared.timer.borrow().clone();
                return Err(load_error(path, no_page.said(timer).await));
            }
        };
        // Where the redirects the fetcher followed ended (`answer_to` checked the origin).
        let landed =
            crate::nav::parse_url(stream.url()).map_or_else(|_| path.to_owned(), |u| u.path);
        let path = landed.as_str();
        let load_err = |e: LoadError| load_error(path, e);
        let malformed = |why: &str| load_err(LoadError::Frames(why.into()));
        let mut header: Option<RouteHeader> = None;
        let mut guest: Option<GuestOffer> = None;
        loop {
            let item = stream.next().await.map_err(load_err)?;
            if !self.borrow().is_current(nav) {
                return Ok(());
            }
            match item {
                Some(StreamItem::GuestModule(g)) => {
                    self.borrow_mut().announce(nav, g.clone());
                    guest = Some(g);
                }
                Some(StreamItem::Header(h)) => {
                    if header.is_some() {
                        return Err(malformed("a second route header"));
                    }
                    if stream.flags().contains(StreamFlags::PAGE_DATA) {
                        header = Some(h);
                        self.borrow_mut().apply(TabEvent::DataHeader { nav });
                        continue;
                    }
                    if !runs_guests {
                        return Err(TabError::NoGuest(match guest {
                            Some(_) => NoGuest::NoEngine,
                            None => NoGuest::NotOffered,
                        }));
                    }
                    // The module is announced first, so it is known by now; without one, the
                    // page may be driven by its server, which says so after its first frame.
                    let mut tab = self.borrow_mut();
                    if guest.is_none() {
                        tab.expect_server_page(nav);
                    }
                    header = Some(h);
                    tab.apply(TabEvent::Header { nav });
                }
                // For the embedder that runs the page's guest, to draw until it takes over.
                Some(StreamItem::FirstFrame(bytes)) => self.borrow_mut().frame(nav, bytes),
                Some(StreamItem::GuestInput(i)) => {
                    let (Some(h), Some(module)) = (header.as_ref(), guest.clone()) else {
                        return Err(malformed("the page's input before its route header"));
                    };
                    let follows = module.bytes == GuestBytes::Stream;
                    self.hold(
                        nav,
                        path,
                        h,
                        HeldRuns::Guest {
                            module,
                            input: i.input,
                        },
                    );
                    if follows {
                        self.module_bytes(nav, &mut stream).await;
                    }
                    return Ok(());
                }
                Some(StreamItem::Data { data, bytes }) => {
                    self.show(nav, path, header.take(), data, bytes, Growth::Whole)?;
                    return Ok(());
                }
                Some(StreamItem::Content { first, bytes }) => {
                    let first = PageData::Document(first);
                    let growing = Growth::Growing(nav);
                    let page = self.show(nav, path, header.take(), first, bytes, growing)?;
                    return self.grow(nav, page, path, &mut stream, bytes).await;
                }
                // The decoder refuses them before a content page's first part, which is read
                // on from where it is.
                Some(StreamItem::Blocks { .. } | StreamItem::ContentEnd) => {
                    return Err(malformed("the rest of a page without its first part"));
                }
                // Only after the page's input, read there; the decoder refuses them anywhere
                // else.
                Some(StreamItem::GuestBytes(_)) => {}
                // After the first frame of a stream without a module (the decoder refuses it
                // anywhere else): the page is driven by its server.
                Some(StreamItem::ServerPage(server)) => {
                    let Some(h) = header.as_ref() else {
                        return Err(malformed("a server page before its route header"));
                    };
                    if guest.is_some() {
                        return Err(malformed("a server page in a stream with a module"));
                    }
                    self.hold(nav, path, h, HeldRuns::Server(server));
                    return Ok(());
                }
                Some(StreamItem::ServerError(e)) => {
                    return Err(TabError::Server {
                        path: path.to_owned(),
                        status: e.status,
                        message: e.message,
                    });
                }
                // An interactive page whose stream announced no module and named no instance
                // on its server: nothing runs it. Its first frame, if it came, is the page.
                None if guest.is_none()
                    && let Some(h) = header.as_ref() =>
                {
                    if !self.borrow().framed(nav) {
                        return Err(TabError::NoGuest(NoGuest::NotOffered));
                    }
                    self.hold(nav, path, h, HeldRuns::Nothing);
                    return Ok(());
                }
                None => return Err(malformed("the stream ended before the page")),
            }
        }
    }

    /// Makes `data`, which navigation `nav`'s stream brought after `header`, the tab's page.
    fn show(
        &self,
        nav: NavId,
        path: &str,
        header: Option<RouteHeader>,
        data: PageData,
        bytes: usize,
        growth: Growth,
    ) -> Result<PageId, TabError> {
        let mut tab = self.borrow_mut();
        let (Some(header), true) = (header, matches!(tab.state, TabState::AwaitingData { .. }))
        else {
            let why = "page data in a stream that is not a page-data stream";
            return Err(load_error(path, LoadError::Frames(why.into())));
        };
        let page = tab.reserve_page();
        tab.apply(TabEvent::DataReady {
            nav,
            page,
            data: Box::new(DataPage {
                path: path.to_owned(),
                header,
                data,
                bytes,
                growth,
            }),
        });
        tab.enforce_memory();
        Ok(page)
    }

    /// Reads the rest of page `page`, whose first part (of `shown` bytes) navigation `nav`'s
    /// stream brought, until all of it is here, or it no longer grows (the tab went on, was stopped
    /// or closed). Whatever ends it early is the error, and the page is cut there.
    ///
    /// What is here is shown in one turn, however many parts it came in: the window draws when the
    /// next part has to be waited for, or once a turn has shown [`TURN_BYTES`].
    async fn grow(
        &self,
        nav: NavId,
        page: PageId,
        path: &str,
        stream: &mut crate::transport::PageStream,
        mut shown: usize,
    ) -> Result<(), TabError> {
        loop {
            if shown >= TURN_BYTES {
                yield_now().await;
                shown = 0;
            }
            let (item, waited) = {
                let mut next = std::pin::pin!(stream.next());
                let mut waited = false;
                std::future::poll_fn(|cx| {
                    let polled = next.as_mut().poll(cx);
                    waited |= polled.is_pending();
                    polled.map(|item| (item, waited))
                })
                .await
            };
            if waited {
                shown = 0;
            }
            if !self.borrow().grows(nav, page) {
                return Ok(());
            }
            let item = item.map_err(|e| load_error(path, e))?;
            let mut tab = self.borrow_mut();
            match item {
                Some(StreamItem::Blocks { blocks, bytes }) => {
                    shown = shown.saturating_add(bytes);
                    tab.apply(TabEvent::DataMore { nav, blocks, bytes });
                    tab.enforce_memory();
                }
                Some(StreamItem::ContentEnd) => {
                    tab.apply(TabEvent::DataWhole { nav });
                    return Ok(());
                }
                Some(StreamItem::ServerError(e)) => {
                    return Err(TabError::Server {
                        path: path.to_owned(),
                        status: e.status,
                        message: e.message,
                    });
                }
                _ => {
                    let why = LoadError::Frames("the stream ended before the page".into());
                    return Err(load_error(path, why));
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

    /// Holds the page navigation `nav` loaded ([`TabState::Held`]) for what runs it: its
    /// guest module and its input, or its instance on its server.
    fn hold(&self, nav: NavId, path: &str, header: &RouteHeader, runs: HeldRuns) {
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
                runs,
                frame,
            }),
        });
        tab.enforce_memory();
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

    /// Resolves a link of the page the tab shows (a document's `href`, or an interactive
    /// page's): a path on this origin to navigate the tab to, or another origin for the
    /// embedder.
    pub fn resolve_link(&self, href: &str) -> Result<crate::nav::NavTarget, crate::nav::NavError> {
        let ctx = self.context();
        let tab = self.borrow();
        let current = tab.shown_path().unwrap_or("/");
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
            if !tab.state.is_loaded() {
                return Err(NotFetched::NotShowing);
            }
            if tab.shown_path() == Some(path.as_str()) {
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
}

/// A fetch ahead's claim on its entry: given up as the fetch ends, or, if the fetch is dropped
/// before, given up as abandoned, so no entry stays in flight for ever.
struct Claim {
    shared: Rc<Shared>,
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
        // answer is held (its decoder refuses modules and input in it).
        if !stream.flags().contains(StreamFlags::FRAME_ONLY) {
            return Err(DropReason::Failed("the answer is not frame-only".into()));
        }
        match item {
            StreamItem::Header(_) => {}
            StreamItem::FirstFrame(bytes) if page.is_none() => {
                let n = bytes.len();
                page = Some((HeldPage::Frame(bytes.into()), n));
            }
            StreamItem::Data { data, bytes } if page.is_none() => {
                page = Some((HeldPage::Data(Rc::new(data)), bytes));
            }
            // A content page's first part, and maybe that it is all of it.
            StreamItem::Content { first, bytes } if page.is_none() => {
                let data = PageData::Document(first);
                page = Some((HeldPage::Data(Rc::new(data)), bytes));
            }
            StreamItem::ContentEnd if page.is_some() => {}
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
