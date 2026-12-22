//! Guest pages in a browser tab: running the WebAssembly module a page's frame stream
//! announced (`GUEST_MODULE`, the stream's first frame). An interactive page runs as its
//! guest, or it does not run.
//!
//! # Two halves, one state
//!
//! The module is fetched and compiled as soon as the stream announces it, while the rest of
//! the stream (the route header, the page's first frame, its input) arrives: `prepare`. The
//! runtime tab holds the page when its input arrives (`TabState::Held`), and the guest starts
//! once both the compiled module and the page are there: `start`.
//!
//! A tab's guest has one home, its [`GuestCell`], shared by the tab and the future of the
//! navigation that loads the page. Its value ([`GuestRun`]) moves only in
//! [`GuestCell::apply`]; the page it belongs to is bound to it when the page is held:
//!
//! ```text
//!   (none) ──announce──▶ Announced            (the stream's first frame named a module)
//!   (none) ──refuse──▶ Failed(offer)          (the page came with no module)
//!   Announced ──Verified(memory | disk)──▶ Compiling   (the runtime held it already)
//!   Announced ──Fetch(stream | address)──▶ Fetching    Announced ──Fail(offer)──▶ Failed
//!   Fetching(stream) ──Verified(stream)──▶ Compiling   (the bytes after the input checked)
//!   Fetching(stream) ──Refetch──▶ Fetching(address)    (they did not come, or did not check)
//!   Fetching(address) ──Verified(fetched | memory | disk)──▶ Compiling
//!   Fetching(address) ──Fail(fetch | verify)──▶ Failed
//!   Compiling ──Compiled(module)──▶ Compiled  Compiling ──Fail(compile)──▶ Failed
//!   Compiled ──Start(page)──▶ Page            (only once a page is bound)
//!   Page ──Fail(compile | start)──▶ Failed    (it stopped before it ran; the guest page closes)
//!   any before Page ──Fail(offer)──▶ Failed   (the runtime tab cannot run the module)
//!   any before it ran ──Fail(interrupted)──▶ Failed  (the user stopped the load)
//!   any unbound ──Fail(load)──▶ Failed        (the load ended without the page: see below)
//!   any unbound ──Bind(page)──▶ same          (the page was held: its key and path)
//!   any ──begin──▶ (none)                     (a new navigation, a reload, close)
//! ```
//!
//! Where the module's bytes come from is part of the run: a run that is fetching says whether
//! it waits for the bytes in the page's stream or asked the module's address, and from
//! `Compiling` on it says where they came from ([`ModuleFrom`]: in the stream, from memory,
//! from disk, fetched), which devtools show. Bytes the stream promised and did not bring (it
//! ended, failed, or was overtaken), or that did not check, move the run to its address once:
//! `Refetch` applies only to a run waiting for the stream, so a module is never asked for
//! twice. From there the fetch's own failures are failures of the page.
//!
//! Once it is a [`GuestRun::Page`], the guest page's own state (`rweb_runtime::guest`) says
//! whether it starts, runs or stopped; [`GuestCell::phase`] derives the one [`GuestPhase`]
//! every reader uses (the URL bar's progress, the page area, devtools, the smoke run) from
//! both, for the page bound to it.
//!
//! # The server's first frame
//!
//! A guest page's stream may carry the page's first frame, rendered by the server
//! (`FIRST_FRAME_ZSTD`); a link followed may have its answer fetched ahead and held by the
//! runtime (`rweb_runtime::ahead`): an interactive page's first frame, or a document or scene
//! page's data. The cell keeps what shows of it for the epoch in its `Framing`, which moves
//! only in [`GuestCell::apply`]:
//!
//! ```text
//!   None ──Arrive(page, frame)──▶ Shown          (drawn at once, before the module is fetched)
//!   None ──Hold(frame)──▶ Shown (ahead)          (the link's answer fetched ahead, at the click)
//!   None ──Hold(data)──▶ Data                    (a document or scene page's, likewise)
//!   Shown (ahead) ──Arrive(frame)──▶ Shown       (the load's own frame: the same, nothing
//!                                                 redrawn; not the same, it replaces the held
//!                                                 one, the clicks are dropped, counted)
//!   Shown ──Click(node)──▶ Shown                 (queued, in order, at most the guest's bound)
//!   Shown ──TakeOver(guest)──▶ TakenOver(Matched | Replaced)
//!   Shown (ahead) | Data ──TakeOver(load)──▶ TakenOver(Matched | Replaced)
//!                                                (the load brought another kind of page)
//!   Shown ──the run fails──▶ Inert               (the clicks that waited are dropped)
//!   None | Shown (ahead) ──Arrive, the run failed──▶ Inert
//!   Shown | Data | Inert ──the load fails──▶ TakenOver(Replaced by the load)
//!                                                (the tab's error shows; nothing arrives later)
//! ```
//!
//! A held frame shows as the page of the navigation that follows the link, whatever id the
//! load gives its page; a held document or scene shows until the load has the page, which
//! replaces it only if it differs (and is counted then).
//!
//! The guest takes over when its start call returned. Its first frame is compared byte for
//! byte with the server's (both as their tree's snapshot, `rweb_view::Tree::snapshot`): the
//! same, and nothing on screen changes and the queued clicks are delivered to it in order,
//! once; not the same, and its frame replaces the server's, the clicks are dropped, and the
//! replacement is counted ([`GuestCell::replaced`], shown in devtools). Until then the frame
//! stays: the page area is never blank between the frame and the guest. Links, the URL bar,
//! back and forward are navigations and never wait in the queue.
//!
//! # The generation guard
//!
//! [`GuestCell::begin`] hands out a new epoch and ends whatever ran before: the guest page
//! closes and its value goes. Every write carries the epoch its navigation began with, and a
//! write of an older epoch changes nothing. A page closed or left while its module is
//! fetched or compiled therefore drops what the fetch or the compile brings back; the
//! navigation's future is dropped too, which stops the guest it was starting.
//!
//! # When the guest cannot run
//!
//! Every failure before the guest ran ends in [`GuestRun::Failed`], with the step and why:
//!
//! - the page came with no module and its server does not drive it, or it came with a module
//!   this browser cannot use (another contract, a newer vocabulary level, a module over the
//!   size limit): the offer;
//! - the module cannot be fetched, its bytes do not verify, it does not compile or
//!   instantiate, or its start call fails or it stops before that call returned (before its
//!   first frame);
//! - the user stopped the load before it ran.
//!
//! A run belongs to one load. When that load ends without the page held (its stream fails or
//! is cut short, the server answers an error, the connection dies), the run fails in the same move ([`GuestStep::Load`], with what the tab's error says),
//! from the one place the browser tab decides how a load ended: nothing of it stays on its way,
//! the work that was preparing its module is dropped with the navigation's early half (a
//! compile waiting for its turn never starts), and whatever an answer brings later is refused,
//! since the run is no longer fetching or compiling. The page area then shows the tab's own
//! error, as for any load that failed; the notice line and devtools say it.
//!
//! The page then shows the server's first frame when there is one (`Inert`), marked as not
//! interactive: clicks on it do nothing and are not queued. Without a frame the page area is
//! the error page. Either way the notice line says why in plain words
//! ([`failure_notice`]). Nothing is retried by itself, beyond the module's address asked once
//! for bytes the stream promised and did not bring: loading the page again starts over.
//!
//! A guest that started and stopped later (a trap, its time or memory ran out, a request it
//! had no grant for) keeps the last frame it drew, with a banner saying why. It is not started
//! again.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::rc::Rc;
use std::task::{Poll, Waker};

use rweb::data::PageData;
use rweb_protocol::frame::Compressed;
use rweb_protocol::payload::{GuestBytes, GuestModule as Offer};
pub use rweb_runtime::guest::ModuleFrom;
use rweb_runtime::guest::{
    GuestModule, GuestPage, GuestPageInfo, GuestState, ModuleFetchError, ModuleHash,
};
use rweb_runtime::tab::FirstFrame;
use rweb_runtime::{PageId, Runtime, TabContext, TabId};
use rweb_view::guest::CONTRACT;
use rweb_view::{Limits, NodeId, Tree};

/// The step a guest failed at before it ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestStep {
    /// The announcement asks for what this browser does not offer, or came without input.
    Offer,
    /// The module could not be fetched.
    Fetch,
    /// Its bytes do not match the announced hash or size.
    Verify,
    /// It did not compile, or no instance of it could be made.
    Compile,
    /// Its start call failed, or it stopped before that call returned.
    Start,
    /// The user stopped the load before it ran.
    Interrupted,
    /// The page's load ended without the page (the tab's error says why).
    Load,
}

impl GuestStep {
    /// What it says in a sentence ("the module could not be …").
    pub fn label(self) -> &'static str {
        match self {
            Self::Offer => "used",
            Self::Fetch => "fetched",
            Self::Verify => "verified",
            Self::Compile => "compiled",
            Self::Start => "started",
            Self::Interrupted | Self::Load => "run",
        }
    }
}

/// The notice of a page whose guest failed at `step` for `reason`, before it ran: the one
/// sentence every reader shows (see the module documentation).
pub fn failure_notice(step: GuestStep, reason: &str) -> String {
    match step {
        GuestStep::Offer => {
            format!("This page cannot run here: {reason}. It does not respond to input.")
        }
        GuestStep::Load => format!("This page could not be loaded: {reason}."),
        GuestStep::Interrupted => "The load was stopped before this page's module ran; it does not respond to input. Load \
             the page again to run it."
            .to_owned(),
        step => format!(
            "This page's module could not be {} ({reason}); the page does not respond to input. \
             Load it again to retry.",
            step.label()
        ),
    }
}

/// Where a run that is fetching its module waits for the bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Awaiting {
    /// In the page's own stream, after its input (the announcement said they follow).
    Stream,
    /// At the module's address (`/_rweb/guest/<hash>`).
    Address,
}

/// The tab's guest, for the navigation that announced it. Moved by [`GuestCell::advance`]
/// only.
pub enum GuestRun {
    /// The page's stream announced a module; nothing is fetched yet.
    Announced,
    /// The module is being fetched: its bytes are awaited where this says.
    Fetching(Awaiting),
    /// The module verified (its bytes came from where this says); the engine compiles it (or
    /// waits for its turn to).
    Compiling(ModuleFrom),
    /// Compiled: it starts once the page is held and bound.
    Compiled(Rc<dyn GuestModule>, ModuleFrom),
    /// The guest page runs it: its own state says whether it starts, runs or stopped.
    Page(Rc<GuestPage>, ModuleFrom),
    /// It could not run: the page shows the server's first frame, not interactive, or the
    /// error page.
    Failed {
        /// Where it failed.
        step: GuestStep,
        /// Why.
        reason: String,
    },
}

impl std::fmt::Debug for GuestRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Announced => f.write_str("Announced"),
            Self::Fetching(a) => write!(f, "Fetching({a:?})"),
            Self::Compiling(from) => write!(f, "Compiling({from:?})"),
            Self::Compiled(_, from) => write!(f, "Compiled({from:?})"),
            Self::Page(p, from) => write!(f, "Page({}, {from:?})", p.state().name()),
            Self::Failed { step, reason } => write!(f, "Failed({step:?}: {reason})"),
        }
    }
}

/// How a tab's guest stands, derived by [`GuestCell::phase`]. Never stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuestPhase {
    /// A module was announced; nothing fetched yet.
    Announced,
    /// The module is being fetched.
    Fetching,
    /// The engine compiles it (or waits for a turn to), or makes its instance.
    Compiling,
    /// Its start call runs (or is about to).
    Starting,
    /// It runs: it drew its first frame and handles the page's events.
    Running,
    /// It ran, then stopped: its last frame stays, with why.
    Stopped(String),
    /// It could not run: the page does not respond to input (see the module documentation).
    Failed {
        /// Where it failed.
        step: GuestStep,
        /// Why.
        reason: String,
    },
}

impl GuestPhase {
    /// Whether the guest is still on its way (nothing of the page shows yet).
    pub fn pending(&self) -> bool {
        matches!(
            self,
            Self::Announced | Self::Fetching | Self::Compiling | Self::Starting
        )
    }

    /// Its name, for devtools and tests.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Announced => "announced",
            Self::Fetching => "fetching",
            Self::Compiling => "compiling",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Stopped(_) => "stopped",
            Self::Failed { .. } => "failed",
        }
    }
}

/// What moves a [`GuestRun`].
pub enum GuestMove {
    /// Fetching begins: the bytes are awaited there.
    Fetch(Awaiting),
    /// The bytes the stream promised did not come or did not check: the module is fetched
    /// from its address.
    Refetch,
    /// The module verified, its bytes having come from there; the engine compiles it.
    Verified(ModuleFrom),
    /// The engine compiled it.
    Compiled(Rc<dyn GuestModule>),
    /// The runtime tab held the page the module is for: `page`, loaded from `path`.
    Bind {
        /// The page's key: its runtime tab and id.
        page: (TabId, PageId),
        /// Where it was loaded from.
        path: String,
    },
    /// This guest page runs the compiled module.
    Start(Rc<GuestPage>),
    /// A step failed before the guest ran.
    Fail {
        /// Which.
        step: GuestStep,
        /// Why.
        reason: String,
    },
    /// The page's first frame (the server's, or one fetched ahead) moves (see [`FrameMove`]).
    Frame(FrameMove),
}

/// What shows of the page before what produces it takes over: the server's first frame, or
/// the answer fetched ahead for the link followed; from its arrival to its takeover. One per
/// epoch, moved by [`GuestCell::apply`] only.
enum Framing {
    /// No frame came (yet).
    None,
    /// The frame shows and nothing took over: clicks on it wait here.
    Shown {
        /// The page it is of (the id the runtime tab keeps for the page; for a frame fetched
        /// ahead, until the load's own frame arrives, an id reserved for it).
        page: PageId,
        /// Whether it was fetched ahead and the load's own first frame has not arrived: what
        /// the load draws takes over from it, whatever the id of its page.
        ahead: bool,
        /// The snapshot of the tree it builds (what a takeover is compared with).
        bytes: Rc<[u8]>,
        /// The tree they build.
        tree: Rc<Tree>,
        /// Clicks made on it, oldest first.
        clicks: VecDeque<NodeId>,
        /// The most clicks that may wait (the guest's own bound on queued events).
        max_clicks: usize,
    },
    /// A document or scene page's data, fetched ahead, shows until the load has the page.
    Data {
        /// The id reserved for it.
        page: PageId,
        /// The data.
        data: Rc<PageData>,
    },
    /// The guest could not run: the frame stays, not interactive, and nothing takes over.
    Inert {
        /// The page it is of.
        page: PageId,
        /// The tree it builds.
        tree: Rc<Tree>,
    },
    /// What produces the page took over from it.
    TakenOver {
        /// How.
        takeover: Takeover,
        /// For data fetched ahead: the id it showed as, and the id of the load's page, which
        /// continues it (the window keeps its scroll).
        continued: Option<(PageId, PageId)>,
    },
}

/// What produced the page when it took over from its first frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TakenBy {
    /// The guest's start call returned its first frame.
    Guest,
    /// The load brought another page: a document or scene page's data, or an error.
    Load,
}

/// What took over first showed: what a takeover is compared with.
#[derive(Clone, Debug, PartialEq)]
pub enum First {
    /// A frame: the snapshot of the tree it builds.
    Frame(Vec<u8>),
    /// A document or scene page's data, and the id of the page it is.
    Data(PageId, PageData),
    /// Nothing that could be the page (an error, another page): it replaces what showed.
    Nothing,
}

/// An answer fetched ahead, ready to show (see [`FrameMove::Hold`]).
pub enum HeldShow {
    /// An interactive page's first frame.
    Frame {
        /// The snapshot of the tree it builds.
        bytes: Rc<[u8]>,
        /// The tree.
        tree: Rc<Tree>,
        /// The most clicks that may wait on it.
        max_clicks: usize,
    },
    /// A document or scene page's data.
    Data(Rc<PageData>),
}

/// How a takeover from the server's first frame went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Takeover {
    /// The first frame of what took over was the server's, byte for byte: nothing on screen
    /// changed, and the clicks that waited were delivered.
    Matched {
        /// What took over.
        by: TakenBy,
        /// The clicks delivered.
        delivered: usize,
    },
    /// It was not: its frame replaced the server's, and the clicks that waited were dropped.
    Replaced {
        /// What took over.
        by: TakenBy,
        /// The clicks dropped.
        dropped: usize,
    },
}

/// How a page's first frame stands, derived by [`GuestCell::frame_phase`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FramePhase {
    /// It shows, and nothing took over yet.
    Shown {
        /// Clicks waiting for what takes over.
        waiting: usize,
    },
    /// The answer fetched ahead for the link followed shows, and neither the load's own first
    /// frame nor anything that takes over came yet.
    Ahead {
        /// Clicks waiting for what takes over.
        waiting: usize,
    },
    /// The guest could not run: it shows, not interactive.
    Inert,
    /// Something took over.
    TakenOver(Takeover),
}

impl FramePhase {
    /// One line for devtools.
    pub fn describe(&self) -> String {
        let clicks = |n: usize| {
            if n == 1 {
                "1 click".to_owned()
            } else {
                format!("{n} clicks")
            }
        };
        let by = |b: &TakenBy| match b {
            TakenBy::Guest => "the guest",
            TakenBy::Load => "the load",
        };
        match self {
            Self::Shown { waiting } => format!("shown, {} waiting", clicks(*waiting)),
            Self::Ahead { waiting } => {
                format!("fetched ahead, shown, {} waiting", clicks(*waiting))
            }
            Self::Inert => "shown, not interactive (the page's module did not run)".to_owned(),
            Self::TakenOver(Takeover::Matched { by: b, delivered }) => format!(
                "taken over by {} (the same frame; {} delivered)",
                by(b),
                clicks(*delivered)
            ),
            Self::TakenOver(Takeover::Replaced { by: b, dropped }) => format!(
                "replaced by {}'s first frame ({} dropped)",
                by(b),
                clicks(*dropped)
            ),
        }
    }
}

/// What moves the epoch's `Framing`.
pub enum FrameMove {
    /// The answer fetched ahead for the link followed shows at once, as page `page` (an id
    /// reserved for it).
    Hold {
        /// The id it shows as.
        page: PageId,
        /// What it shows.
        held: HeldShow,
    },
    /// The server's first frame of the page arrived, and builds `tree`.
    Arrive {
        /// The frame (its page's id, its bytes).
        frame: FirstFrame,
        /// The tree its bytes build.
        tree: Rc<Tree>,
        /// The most clicks that may wait on it.
        max_clicks: usize,
    },
    /// A click on node `node` of the frame shown.
    Click(NodeId),
    /// What produces the page takes over: `first` is what it first shows.
    TakeOver {
        /// What took over.
        by: TakenBy,
        /// What it first shows.
        first: First,
    },
}

/// What [`GuestCell::apply`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Advanced {
    /// Nothing: the move is of an older epoch or does not apply to the run as it stands (a
    /// click on the server's first frame found the queue full, say).
    Refused,
    /// It applied.
    Done,
    /// What took over matched the server's first frame: deliver these clicks to it, in order.
    Deliver(Vec<NodeId>),
}

impl Advanced {
    /// Whether the move applied.
    pub fn applied(&self) -> bool {
        !matches!(self, Self::Refused)
    }
}

/// The page a guest is for, once the runtime tab held it.
struct Bound {
    page: (TabId, PageId),
    path: String,
}

/// The guest of one navigation: its module, the page once bound, and how it stands.
struct Run {
    /// The module announced (`None`: the page came with none).
    module: Option<ModuleHash>,
    bound: Option<Bound>,
    run: GuestRun,
}

/// A tab's guest: see the module documentation.
pub struct GuestCell {
    epoch: u64,
    run: Option<Run>,
    /// What shows of the epoch's page before what produces it takes over.
    framing: Framing,
    /// First frames from the server that what took over replaced, in this tab's life.
    replaced: u64,
    version: u64,
    waker: Option<Waker>,
}

impl Default for GuestCell {
    fn default() -> Self {
        Self {
            epoch: 0,
            run: None,
            framing: Framing::None,
            replaced: 0,
            version: 0,
            waker: None,
        }
    }
}

impl std::fmt::Debug for GuestCell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GuestCell")
            .field("epoch", &self.epoch)
            .field("run", &self.run.as_ref().map(|r| &r.run))
            .finish()
    }
}

impl GuestCell {
    /// Ends the guest there is (its page closes) and begins a new epoch: the one writes must
    /// carry from now on.
    pub fn begin(&mut self) -> u64 {
        if let Some(Run {
            run: GuestRun::Page(p, _),
            ..
        }) = self.run.take()
        {
            p.close();
        }
        self.framing = Framing::None;
        self.epoch += 1;
        self.touch();
        self.epoch
    }

    /// The current epoch: the one the navigation shown writes with.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Whether `epoch` is the current one.
    pub fn is_current(&self, epoch: u64) -> bool {
        self.epoch == epoch
    }

    /// Whether the navigation of epoch `epoch` announced a module (it is being prepared, or
    /// was).
    pub fn has_run(&self, epoch: u64) -> bool {
        epoch == self.epoch && self.run.is_some()
    }

    /// Notes that the navigation of epoch `epoch` announced `module`. Dropped (`false`) for an
    /// older epoch, or when a module was already announced.
    fn announce(&mut self, epoch: u64, module: ModuleHash) -> bool {
        if epoch != self.epoch || self.run.is_some() {
            return false;
        }
        self.run = Some(Run {
            module: Some(module),
            bound: None,
            run: GuestRun::Announced,
        });
        self.touch();
        true
    }

    /// Applies `mv` (see [`GuestCell::apply`]) and returns whether it applied.
    pub fn advance(&mut self, epoch: u64, mv: GuestMove) -> bool {
        self.apply(epoch, mv).applied()
    }

    /// Applies `mv`, written by work of epoch `epoch`: the one place a guest's run moves, its
    /// first frame from the server included. A move of an older epoch, or one that does not
    /// apply to the run as it stands, changes nothing (a guest page it carries is closed).
    pub fn apply(&mut self, epoch: u64, mv: GuestMove) -> Advanced {
        if let GuestMove::Frame(mv) = mv {
            return self.frame_move(epoch, mv);
        }
        let applies = epoch == self.epoch
            && self.run.as_ref().is_some_and(|r| {
                let before_page = matches!(
                    r.run,
                    GuestRun::Announced
                        | GuestRun::Fetching(_)
                        | GuestRun::Compiling(_)
                        | GuestRun::Compiled(..)
                );
                let not_started = matches!(&r.run, GuestRun::Page(p, _) if !p.started());
                match (&r.run, &mv) {
                    (GuestRun::Announced, GuestMove::Fetch(_)) => true,
                    // What the runtime held already: no fetch.
                    (
                        GuestRun::Announced,
                        GuestMove::Verified(ModuleFrom::Memory | ModuleFrom::Disk),
                    ) => true,
                    (GuestRun::Fetching(Awaiting::Stream), GuestMove::Refetch) => true,
                    (
                        GuestRun::Fetching(Awaiting::Stream),
                        GuestMove::Verified(ModuleFrom::Stream),
                    ) => true,
                    // The runtime may find it held when it goes to fetch it (another tab
                    // kept it meanwhile).
                    (GuestRun::Fetching(Awaiting::Address), GuestMove::Verified(from)) => {
                        *from != ModuleFrom::Stream
                    }
                    (GuestRun::Compiling(_), GuestMove::Compiled(_)) => true,
                    (GuestRun::Compiled(..), GuestMove::Start(_)) => r.bound.is_some(),
                    // Also a run that failed while it was prepared: the page shows why.
                    (_, GuestMove::Bind { .. }) => r.bound.is_none(),
                    (_, GuestMove::Fail { step, .. }) => match (&r.run, step) {
                        (_, GuestStep::Offer) => before_page,
                        (_, GuestStep::Interrupted) => before_page || not_started,
                        // Whatever the run was doing: its page never came.
                        (_, GuestStep::Load) => r.bound.is_none(),
                        // Bytes from the stream that fail are fetched again (`Refetch`): only
                        // the fetch from the module's address fails a run.
                        (
                            GuestRun::Fetching(Awaiting::Address),
                            GuestStep::Fetch | GuestStep::Verify,
                        ) => true,
                        (GuestRun::Compiling(_), GuestStep::Compile) => true,
                        (GuestRun::Page(..), GuestStep::Compile | GuestStep::Start) => true,
                        _ => false,
                    },
                    _ => false,
                }
            });
        if !applies {
            if let GuestMove::Start(p) = mv {
                p.close();
            }
            return Advanced::Refused;
        }
        let Some(run) = self.run.as_mut() else {
            return Advanced::Refused;
        };
        let from = match &run.run {
            GuestRun::Compiling(from) | GuestRun::Compiled(_, from) => Some(*from),
            _ => None,
        };
        let next = match mv {
            GuestMove::Fetch(awaiting) => GuestRun::Fetching(awaiting),
            GuestMove::Refetch => GuestRun::Fetching(Awaiting::Address),
            GuestMove::Verified(from) => GuestRun::Compiling(from),
            // Where the bytes came from carries on (the guard above let these through only
            // from `Compiling` and `Compiled`, which say it).
            GuestMove::Compiled(m) => match from {
                Some(from) => GuestRun::Compiled(m, from),
                None => return Advanced::Refused,
            },
            GuestMove::Start(p) => match from {
                Some(from) => GuestRun::Page(p, from),
                None => {
                    p.close();
                    return Advanced::Refused;
                }
            },
            GuestMove::Fail {
                step: GuestStep::Load,
                reason,
            } => {
                // The tab's error replaces what showed of the page.
                let dropped = match std::mem::replace(&mut self.framing, Framing::None) {
                    Framing::Shown { clicks, .. } => Some(clicks.len()),
                    Framing::Data { .. } | Framing::Inert { .. } => Some(0),
                    other => {
                        self.framing = other;
                        None
                    }
                };
                if let Some(dropped) = dropped {
                    self.framing = Framing::TakenOver {
                        takeover: Takeover::Replaced {
                            by: TakenBy::Load,
                            dropped,
                        },
                        continued: None,
                    };
                    self.replaced += 1;
                }
                GuestRun::Failed {
                    step: GuestStep::Load,
                    reason,
                }
            }
            GuestMove::Fail { step, reason } => {
                // The frame that shows stays, and no longer takes clicks.
                self.framing = match std::mem::replace(&mut self.framing, Framing::None) {
                    Framing::Shown { page, tree, .. } => Framing::Inert { page, tree },
                    other => other,
                };
                GuestRun::Failed { step, reason }
            }
            GuestMove::Bind { page, path } => {
                run.bound = Some(Bound { page, path });
                self.touch();
                return Advanced::Done;
            }
            GuestMove::Frame(_) => return Advanced::Refused,
        };
        if let GuestRun::Page(p, _) = std::mem::replace(&mut run.run, next) {
            p.close();
        }
        self.touch();
        Advanced::Done
    }

    /// [`GuestCell::apply`] for the epoch's first frame: where a `Framing` moves. See the
    /// module documentation.
    fn frame_move(&mut self, epoch: u64, mv: FrameMove) -> Advanced {
        // Nothing of a page shows once its load failed.
        let load_failed = matches!(
            &self.run,
            Some(Run {
                run: GuestRun::Failed {
                    step: GuestStep::Load,
                    ..
                },
                ..
            })
        );
        if epoch != self.epoch || load_failed {
            return Advanced::Refused;
        }
        let started = matches!(
            &self.run,
            Some(Run { run: GuestRun::Page(p, _), .. }) if p.started()
        );
        // The server's first frame comes in a guest page's stream: without a run (no module
        // announced) there is none to show.
        let guest = self.run.is_some();
        let failed = matches!(
            &self.run,
            Some(Run {
                run: GuestRun::Failed { .. },
                ..
            })
        );
        let moved = match (&mut self.framing, mv) {
            // The guest could not run: the frame shows, and takes no clicks.
            (Framing::None, FrameMove::Arrive { frame, tree, .. }) if failed => {
                self.framing = Framing::Inert {
                    page: frame.page,
                    tree,
                };
                Advanced::Done
            }
            (
                Framing::Shown {
                    ahead: true, bytes, ..
                },
                FrameMove::Arrive {
                    frame, tree: new, ..
                },
            ) if failed => {
                if frame.bytes != *bytes {
                    self.replaced += 1;
                }
                self.framing = Framing::Inert {
                    page: frame.page,
                    tree: new,
                };
                Advanced::Done
            }
            (Framing::None, FrameMove::Hold { page, held }) => {
                self.framing = match held {
                    HeldShow::Frame {
                        bytes,
                        tree,
                        max_clicks,
                    } => Framing::Shown {
                        page,
                        ahead: true,
                        bytes,
                        tree,
                        clicks: VecDeque::new(),
                        max_clicks,
                    },
                    HeldShow::Data(data) => Framing::Data { page, data },
                };
                Advanced::Done
            }
            // Too late once the guest showed a frame of its own.
            (
                Framing::None,
                FrameMove::Arrive {
                    frame,
                    tree,
                    max_clicks,
                },
            ) if guest && !started => {
                self.framing = Framing::Shown {
                    page: frame.page,
                    ahead: false,
                    bytes: frame.bytes,
                    tree,
                    clicks: VecDeque::new(),
                    max_clicks,
                };
                Advanced::Done
            }
            // The load's own first frame, after the one fetched ahead: the same, and nothing is
            // redrawn; not the same, and it replaces the one fetched ahead.
            (
                Framing::Shown {
                    page,
                    ahead,
                    bytes,
                    tree,
                    clicks,
                    ..
                },
                FrameMove::Arrive {
                    frame, tree: new, ..
                },
            ) if *ahead && guest && !started => {
                *page = frame.page;
                *ahead = false;
                if frame.bytes != *bytes {
                    *bytes = frame.bytes;
                    *tree = new;
                    clicks.clear();
                    self.replaced += 1;
                }
                Advanced::Done
            }
            (
                Framing::Shown {
                    clicks, max_clicks, ..
                },
                FrameMove::Click(node),
            ) => {
                if clicks.len() >= *max_clicks {
                    return Advanced::Refused;
                }
                clicks.push_back(node);
                Advanced::Done
            }
            (Framing::Shown { bytes, clicks, .. }, FrameMove::TakeOver { by, first }) => {
                let clicks = std::mem::take(clicks);
                if matches!(&first, First::Frame(f) if **f == **bytes) {
                    self.framing = Framing::TakenOver {
                        takeover: Takeover::Matched {
                            by,
                            delivered: clicks.len(),
                        },
                        continued: None,
                    };
                    Advanced::Deliver(clicks.into())
                } else {
                    self.framing = Framing::TakenOver {
                        takeover: Takeover::Replaced {
                            by,
                            dropped: clicks.len(),
                        },
                        continued: None,
                    };
                    self.replaced += 1;
                    Advanced::Done
                }
            }
            (Framing::Data { page, data }, FrameMove::TakeOver { by, first }) => {
                let (takeover, continued) = match &first {
                    First::Data(to, d) if *d == **data => {
                        (Takeover::Matched { by, delivered: 0 }, Some((*page, *to)))
                    }
                    First::Data(to, _) => {
                        (Takeover::Replaced { by, dropped: 0 }, Some((*page, *to)))
                    }
                    _ => (Takeover::Replaced { by, dropped: 0 }, None),
                };
                if matches!(takeover, Takeover::Replaced { .. }) {
                    self.replaced += 1;
                }
                self.framing = Framing::TakenOver {
                    takeover,
                    continued,
                };
                Advanced::Done
            }
            _ => return Advanced::Refused,
        };
        self.touch();
        moved
    }

    /// The page's first frame while it shows and waits for the guest (nothing took over):
    /// its page and its tree.
    pub fn frame_shown(&self) -> Option<(PageId, Rc<Tree>)> {
        match &self.framing {
            Framing::Shown { page, tree, .. } => Some((*page, tree.clone())),
            _ => None,
        }
    }

    /// The page's first frame when its guest could not run: it shows, not interactive.
    pub fn frame_inert(&self) -> Option<(PageId, Rc<Tree>)> {
        match &self.framing {
            Framing::Inert { page, tree } => Some((*page, tree.clone())),
            _ => None,
        }
    }

    /// Whether the frame that shows was fetched ahead and the load's own first frame has not
    /// arrived: what the load draws takes over from it, whatever the id of its page.
    pub fn frame_ahead(&self) -> bool {
        matches!(self.framing, Framing::Shown { ahead: true, .. })
    }

    /// Whether page `to` continues page `from` (data fetched ahead that the load took over):
    /// the window then keeps what it showed `from` with (its scroll).
    pub fn continues(&self, from: PageId, to: PageId) -> bool {
        matches!(
            self.framing,
            Framing::TakenOver { continued: Some((f, t)), .. } if f == from && t == to
        )
    }

    /// A document or scene page's data fetched ahead, while it shows: its id and the data.
    pub fn data_shown(&self) -> Option<(PageId, Rc<PageData>)> {
        match &self.framing {
            Framing::Data { page, data } => Some((*page, data.clone())),
            _ => None,
        }
    }

    /// How this epoch's first frame stands, if one came (or was fetched ahead): the one
    /// definition devtools and tests read.
    pub fn frame_phase(&self) -> Option<FramePhase> {
        match &self.framing {
            Framing::None => None,
            Framing::Shown {
                clicks,
                ahead: false,
                ..
            } => Some(FramePhase::Shown {
                waiting: clicks.len(),
            }),
            Framing::Shown { clicks, .. } => Some(FramePhase::Ahead {
                waiting: clicks.len(),
            }),
            Framing::Data { .. } => Some(FramePhase::Ahead { waiting: 0 }),
            Framing::Inert { .. } => Some(FramePhase::Inert),
            Framing::TakenOver { takeover, .. } => Some(FramePhase::TakenOver(*takeover)),
        }
    }

    /// How many first frames from the server what took over replaced, in this tab's life.
    pub fn replaced(&self) -> u64 {
        self.replaced
    }

    /// The run bound to page `page`.
    fn bound_to(&self, page: (TabId, PageId)) -> Option<&Run> {
        self.run
            .as_ref()
            .filter(|r| r.bound.as_ref().is_some_and(|b| b.page == page))
    }

    /// How the guest of page `page` stands, if that page is the one this epoch's module is
    /// for. The one definition every reader uses.
    pub fn phase(&self, page: (TabId, PageId)) -> Option<GuestPhase> {
        Some(phase_of(self.bound_to(page)?))
    }

    /// How this epoch's guest stands, whether or not its page is held yet (while the stream
    /// still arrives, its module is already fetched and compiled): for devtools and tests.
    pub fn progress(&self) -> Option<GuestPhase> {
        self.run.as_ref().map(phase_of)
    }

    /// The guest page of page `page`, once it started.
    pub fn page(&self, page: (TabId, PageId)) -> Option<Rc<GuestPage>> {
        match self.bound_to(page)?.run {
            GuestRun::Page(ref p, _) => Some(p.clone()),
            _ => None,
        }
    }

    /// Why this epoch's guest could not run, if it could not: the step and the reason. Bound
    /// to a page or not (the page may have come with no module).
    pub fn failure(&self) -> Option<(GuestStep, String)> {
        match &self.run.as_ref()?.run {
            GuestRun::Failed { step, reason } => Some((*step, reason.clone())),
            _ => None,
        }
    }

    /// Where this epoch's module bytes came from, once they verified (`None` before, and for
    /// a run that failed).
    pub fn module_from(&self) -> Option<ModuleFrom> {
        match self.run.as_ref()?.run {
            GuestRun::Compiling(from) | GuestRun::Compiled(_, from) | GuestRun::Page(_, from) => {
                Some(from)
            }
            _ => None,
        }
    }

    /// Where this epoch's run waits for its module's bytes, while it fetches them.
    pub fn awaiting(&self) -> Option<Awaiting> {
        match self.run.as_ref()?.run {
            GuestRun::Fetching(a) => Some(a),
            _ => None,
        }
    }

    /// The path the guest's page was loaded from.
    pub fn path(&self, page: (TabId, PageId)) -> Option<&str> {
        self.bound_to(page)?.bound.as_ref().map(|b| b.path.as_str())
    }

    /// The hash of the module page `page` announced.
    pub fn module(&self, page: (TabId, PageId)) -> Option<ModuleHash> {
        self.bound_to(page).and_then(|r| r.module)
    }

    /// Notes that the page of the navigation of epoch `epoch` is driven by its server: its run
    /// is made ready to start at once, with no module to fetch or compile
    /// ([`ModuleFrom::Server`]). Dropped (`false`) for an older epoch, or when a module was
    /// announced already.
    pub fn serve(&mut self, epoch: u64) -> bool {
        if epoch != self.epoch || self.run.is_some() {
            return false;
        }
        self.run = Some(Run {
            module: None,
            bound: None,
            run: GuestRun::Compiled(Rc::new(ByServer), ModuleFrom::Server),
        });
        self.touch();
        true
    }

    /// Whether this epoch's page is driven by its server.
    pub fn by_server(&self) -> bool {
        self.module_from() == Some(ModuleFrom::Server)
    }

    /// Notes that the page of the navigation of epoch `epoch` cannot run as a guest, for
    /// `reason` (it came with no module, or the tab cannot run one): the run fails at its offer,
    /// one made for it when no module was announced. Returns whether it applied.
    pub fn refuse(&mut self, epoch: u64, reason: String) -> bool {
        if epoch != self.epoch {
            return false;
        }
        if self.run.is_none() {
            self.run = Some(Run {
                module: None,
                bound: None,
                run: GuestRun::Announced,
            });
        }
        self.advance(
            epoch,
            GuestMove::Fail {
                step: GuestStep::Offer,
                reason,
            },
        )
    }

    /// [`GuestCell::refuse`] for a page the runtime tab holds (`page`, loaded from `path`): the
    /// failure is that page's, so its first frame shows, not interactive.
    pub fn refuse_page(
        &mut self,
        epoch: u64,
        page: (TabId, PageId),
        path: String,
        reason: String,
    ) -> bool {
        self.refuse(epoch, reason) && self.advance(epoch, GuestMove::Bind { page, path })
    }

    /// The load of epoch `epoch` ended without the page, for `reason` (what the tab's error
    /// says), after its stream announced `module`: its run fails ([`GuestStep::Load`]) unless
    /// the page was held and bound; one is made for it when the load ended before the
    /// navigation saw the announcement, so how the load ended does not depend on that. Returns
    /// whether it applied (`false` also when the load announced no module).
    pub fn load_failed(&mut self, epoch: u64, module: Option<ModuleHash>, reason: String) -> bool {
        if epoch == self.epoch
            && self.run.is_none()
            && let Some(module) = module
        {
            self.run = Some(Run {
                module: Some(module),
                bound: None,
                run: GuestRun::Announced,
            });
        }
        self.advance(
            epoch,
            GuestMove::Fail {
                step: GuestStep::Load,
                reason,
            },
        )
    }

    /// The module this epoch's load announced, bound to a page or not.
    pub fn announced(&self) -> Option<ModuleHash> {
        self.run.as_ref()?.module
    }

    /// The user stopped the load of epoch `epoch` while its guest was on its way: it fails
    /// ([`GuestStep::Interrupted`]), bound to page `page` (the one the runtime tab holds) if it
    /// was not bound yet. A guest that runs goes on. Returns whether it applied.
    pub fn interrupt(&mut self, epoch: u64, page: (TabId, PageId), path: String) -> bool {
        self.advance(epoch, GuestMove::Bind { page, path });
        self.advance(
            epoch,
            GuestMove::Fail {
                step: GuestStep::Interrupted,
                reason: "the load was stopped".into(),
            },
        )
    }

    /// The module this epoch's navigation is compiling or compiled (before a page is bound).
    fn compiled(&self, epoch: u64) -> Option<Rc<dyn GuestModule>> {
        match &self.run.as_ref().filter(|_| epoch == self.epoch)?.run {
            GuestRun::Compiled(m, _) => Some(m.clone()),
            _ => None,
        }
    }

    /// Something a reader shows changed: wakes whoever waits in [`changed`].
    fn touch(&mut self) {
        self.version += 1;
        if let Some(w) = self.waker.take() {
            w.wake();
        }
    }
}

/// How a run stands: see [`GuestCell::phase`].
fn phase_of(run: &Run) -> GuestPhase {
    match &run.run {
        GuestRun::Announced => GuestPhase::Announced,
        GuestRun::Fetching(_) => GuestPhase::Fetching,
        GuestRun::Compiling(_) => GuestPhase::Compiling,
        GuestRun::Compiled(..) => GuestPhase::Starting,
        GuestRun::Failed { step, reason } => GuestPhase::Failed {
            step: *step,
            reason: reason.clone(),
        },
        GuestRun::Page(p, _) => match p.state() {
            GuestState::Verified | GuestState::Compiling | GuestState::Compiled => {
                GuestPhase::Compiling
            }
            GuestState::Starting => GuestPhase::Starting,
            GuestState::Idle | GuestState::Handling => GuestPhase::Running,
            GuestState::Stopped(r) if p.started() => GuestPhase::Stopped(r.to_string()),
            // Stopped before it ran: what `start` turns into a failure.
            GuestState::Stopped(r) => GuestPhase::Failed {
                step: failed_step(p),
                reason: r.to_string(),
            },
        },
    }
}

/// Resolves when `cell` next changes (or its guest page's state does, while it is polled).
pub fn changed(cell: Rc<RefCell<GuestCell>>) -> impl Future<Output = ()> {
    let since = cell.borrow().version;
    std::future::poll_fn(move |cx| {
        let mut c = cell.borrow_mut();
        if c.version != since {
            return Poll::Ready(());
        }
        c.waker = Some(cx.waker().clone());
        Poll::Pending
    })
}

/// The step a guest page that stopped before it ran failed at: before its first call
/// (making its instance), or in its start call.
fn failed_step(p: &GuestPage) -> GuestStep {
    if p.calls() == 0 {
        GuestStep::Compile
    } else {
        GuestStep::Start
    }
}

/// Whether this browser can run a module announced with `offer`; why not, if it cannot.
pub fn check_offer(offer: &Offer, max_module_bytes: usize) -> Result<(), String> {
    if offer.contract != CONTRACT {
        return Err(format!(
            "the module follows guest contract {}, and this browser reads contract {CONTRACT}",
            offer.contract
        ));
    }
    if offer.level > rweb_view::vocab::LEVEL {
        return Err(format!(
            "the module needs vocabulary level {}, and this browser has level {}",
            offer.level,
            rweb_view::vocab::LEVEL
        ));
    }
    if offer.size as usize > max_module_bytes {
        return Err(format!(
            "the module is {} bytes, over the {max_module_bytes}-byte limit",
            offer.size
        ));
    }
    Ok(())
}

/// Has, verifies and compiles the module `offer` announced for the navigation of epoch
/// `epoch` in the runtime tab `ctx`, writing each step into `cell`: run as soon as the stream
/// announces it, alongside the rest of the stream. The bytes are those the runtime holds
/// (memory, then disk), else those the page's stream carries after its input when the
/// announcement says they follow (`bytes`, polled only then), else fetched from the module's
/// address: once, also when the stream's did not come or did not check. Does nothing when the
/// epoch is over or a module was announced already.
pub(crate) async fn prepare(
    cell: Rc<RefCell<GuestCell>>,
    epoch: u64,
    runtime: Rc<Runtime>,
    ctx: Rc<TabContext>,
    offer: Offer,
    bytes: impl Future<Output = Option<Compressed>>,
) {
    let Some(engine) = runtime.guest_engine().cloned() else {
        return;
    };
    let hash = ModuleHash(offer.module);
    if !cell.borrow_mut().announce(epoch, hash) {
        return;
    }
    let max = runtime.limits().guest.max_module_bytes;
    if let Err(reason) = check_offer(&offer, max) {
        cell.borrow_mut().advance(
            epoch,
            GuestMove::Fail {
                step: GuestStep::Offer,
                reason,
            },
        );
        return;
    }
    let size = offer.size as usize;
    let had = match runtime.kept_guest_module(&ctx.origin, hash, size, &ctx.stats) {
        Some(kept) => kept,
        None => {
            let streamed = offer.bytes == GuestBytes::Stream;
            let awaiting = if streamed {
                Awaiting::Stream
            } else {
                Awaiting::Address
            };
            if !cell.borrow_mut().advance(epoch, GuestMove::Fetch(awaiting)) {
                return;
            }
            let mut from_stream = None;
            if streamed {
                // The bytes come after the input: whatever does not come or does not check
                // is fetched from the module's address instead.
                from_stream = bytes.await.and_then(|c| {
                    runtime
                        .accept_streamed_module(&ctx.origin, hash, size, &c, &ctx.stats)
                        .ok()
                });
                if from_stream.is_none() && !cell.borrow_mut().advance(epoch, GuestMove::Refetch) {
                    return;
                }
            }
            match from_stream {
                Some(module) => (module, ModuleFrom::Stream),
                None => match runtime
                    .fetch_guest_module(&ctx.origin, hash, size, &ctx.stats)
                    .await
                {
                    Ok(had) => had,
                    Err(e) => {
                        let step = match e {
                            ModuleFetchError::Verify(_) => GuestStep::Verify,
                            _ => GuestStep::Fetch,
                        };
                        cell.borrow_mut().advance(
                            epoch,
                            GuestMove::Fail {
                                step,
                                reason: e.to_string(),
                            },
                        );
                        return;
                    }
                },
            }
        }
    };
    let (module, from) = had;
    if !cell.borrow_mut().advance(epoch, GuestMove::Verified(from)) {
        return;
    }
    let mv = match engine.compile(module).await {
        Ok(compiled) => GuestMove::Compiled(compiled),
        Err(reason) => GuestMove::Fail {
            step: GuestStep::Compile,
            reason: reason.to_string(),
        },
    };
    cell.borrow_mut().advance(epoch, mv);
}

/// Shows `frame`, the server's first frame of the page the navigation of epoch `epoch` loads,
/// once its bytes build a tree within the view format's limits (a frame that does not is not
/// shown: what takes over draws the page). The clicks it may queue are the guest's bound.
pub(crate) fn arrive(cell: &RefCell<GuestCell>, epoch: u64, runtime: &Runtime, frame: FirstFrame) {
    let mut tree = Tree::new();
    if tree.apply_snapshot(&frame.bytes, &Limits::DEFAULT).is_err() {
        return;
    }
    // Compared in the tree's own encoding, as what takes over is.
    let frame = FirstFrame {
        page: frame.page,
        bytes: tree.snapshot().into(),
    };
    cell.borrow_mut().advance(
        epoch,
        GuestMove::Frame(FrameMove::Arrive {
            frame,
            tree: Rc::new(tree),
            max_clicks: runtime.limits().guest.max_queued_events,
        }),
    );
}

/// The module of a run whose page is driven by its server ([`GuestCell::serve`]): there is
/// none, and nothing instantiates it (the page is made by
/// `rweb_runtime::Runtime::open_server_page`).
struct ByServer;

impl GuestModule for ByServer {
    fn instantiate(
        &self,
        _: rweb_runtime::guest::InstanceLimits,
    ) -> rweb_runtime::transport::LocalFuture<
        Result<Rc<dyn rweb_runtime::guest::GuestInstance>, rweb_runtime::guest::StopReason>,
    > {
        Box::pin(std::future::ready(Err(
            rweb_runtime::guest::StopReason::Engine("the page is driven by its server".into()),
        )))
    }
}

/// Starts the guest of the page the runtime tab held, once [`prepare`] is over: binds the page
/// (`key`, loaded from `info.path`) to the run of epoch `epoch`, makes the guest page from the
/// compiled module (or, for a page driven by its server, from what its stream brought:
/// `server`) and drives it until its start call returned (its first frame is there) or it
/// stopped, which before it ran is a failure. The requests its start made are answered later,
/// as the page's tasks.
pub(crate) async fn start(
    cell: Rc<RefCell<GuestCell>>,
    epoch: u64,
    runtime: Rc<Runtime>,
    origin: &str,
    key: (TabId, PageId),
    info: GuestPageInfo,
    server: Option<rweb_runtime::server_page::ServerPageStart>,
) {
    if runtime.guest_engine().is_none() {
        return;
    }
    let bind = GuestMove::Bind {
        page: key,
        path: info.path.clone(),
    };
    if !cell.borrow_mut().advance(epoch, bind) {
        return;
    }
    let Some(compiled) = cell.borrow().compiled(epoch) else {
        // It failed while it was prepared.
        return;
    };
    let opened = match server {
        Some(server) => runtime.open_server_page(origin, info, server),
        None => runtime.open_compiled_guest_page(origin, compiled, info),
    };
    let guest = match opened {
        Ok(p) => Rc::new(p),
        Err(e) => {
            cell.borrow_mut().advance(
                epoch,
                GuestMove::Fail {
                    step: GuestStep::Offer,
                    reason: e.to_string(),
                },
            );
            return;
        }
    };
    if !cell
        .borrow_mut()
        .advance(epoch, GuestMove::Start(guest.clone()))
    {
        return;
    }
    // Drive it until its start call returned or it stopped; the requests its start made are
    // answered by the page's tasks. The page area redraws as the guest's state moves.
    {
        let settle = guest.start();
        let mut settle = std::pin::pin!(settle);
        let mut seen = guest.state().name();
        std::future::poll_fn(|cx| {
            let done = settle.as_mut().poll(cx).is_ready();
            let state = guest.state();
            if state.name() != seen {
                seen = state.name();
                cell.borrow_mut().touch();
            }
            match state {
                _ if done => Poll::Ready(()),
                GuestState::Idle | GuestState::Handling | GuestState::Stopped(_) => Poll::Ready(()),
                _ => Poll::Pending,
            }
        })
        .await;
    }
    // Its first frame takes over from the server's: the same, and the clicks that waited on it
    // are its first events; not the same, and they are dropped.
    if guest.started() {
        let first = First::Frame(guest.tree().snapshot());
        let moved = cell.borrow_mut().apply(
            epoch,
            GuestMove::Frame(FrameMove::TakeOver {
                by: TakenBy::Guest,
                first,
            }),
        );
        if let Advanced::Deliver(clicks) = moved {
            for node in clicks {
                guest.click(node);
            }
        }
    }
    if let GuestState::Stopped(reason) = guest.state()
        && !guest.started()
    {
        cell.borrow_mut().advance(
            epoch,
            GuestMove::Fail {
                step: failed_step(&guest),
                reason: reason.to_string(),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cell whose navigation of the returned epoch announced a module.
    fn announced() -> (GuestCell, u64) {
        let mut cell = GuestCell::default();
        let epoch = cell.begin();
        assert!(cell.announce(epoch, ModuleHash::of(b"m")));
        (cell, epoch)
    }

    fn node(n: u32) -> NodeId {
        NodeId::new(n).unwrap()
    }

    fn arrive(bytes: &[u8], max_clicks: usize) -> GuestMove {
        GuestMove::Frame(FrameMove::Arrive {
            frame: FirstFrame {
                page: PageId(7),
                bytes: bytes.into(),
            },
            tree: Rc::new(Tree::new()),
            max_clicks,
        })
    }

    fn click(n: u32) -> GuestMove {
        GuestMove::Frame(FrameMove::Click(node(n)))
    }

    fn take_over(by: TakenBy, first: Option<&[u8]>) -> GuestMove {
        GuestMove::Frame(FrameMove::TakeOver {
            by,
            first: first.map_or(First::Nothing, |f| First::Frame(f.to_vec())),
        })
    }

    fn fail(step: GuestStep) -> GuestMove {
        GuestMove::Fail {
            step,
            reason: "no".into(),
        }
    }

    #[test]
    fn a_load_that_ends_without_the_page_ends_its_run_whatever_it_was_doing() {
        let failed = |cell: &GuestCell| {
            matches!(
                cell.progress(),
                Some(GuestPhase::Failed { step: GuestStep::Load, ref reason }) if reason == "cut"
            )
        };
        // Fetching from the stream or the address, or compiling, its frame shown and clicked.
        for steps in [
            &[GuestMove::Fetch(Awaiting::Stream)][..],
            &[GuestMove::Fetch(Awaiting::Address)],
            &[
                GuestMove::Fetch(Awaiting::Address),
                GuestMove::Verified(ModuleFrom::Fetched),
            ],
        ] {
            let (mut cell, epoch) = announced();
            for step in steps.iter().map(|m| match m {
                GuestMove::Fetch(a) => GuestMove::Fetch(*a),
                GuestMove::Verified(f) => GuestMove::Verified(*f),
                _ => unreachable!(),
            }) {
                assert!(cell.advance(epoch, step));
            }
            assert!(cell.advance(epoch, arrive(b"frame", 4)));
            assert!(cell.advance(epoch, click(2)));
            assert!(cell.load_failed(epoch, None, "cut".into()));
            assert!(failed(&cell), "{:?}", cell.progress());
            assert!(!cell.progress().unwrap().pending());
            // The tab's error replaces the frame; the click that waited is dropped.
            assert_eq!(
                cell.frame_phase(),
                Some(FramePhase::TakenOver(Takeover::Replaced {
                    by: TakenBy::Load,
                    dropped: 1
                }))
            );
            assert!(cell.frame_shown().is_none() && cell.frame_inert().is_none());
            // Whatever the fetch or the compile brings back, or the stream, lands nowhere.
            assert!(!cell.advance(epoch, GuestMove::Refetch));
            assert!(!cell.advance(epoch, GuestMove::Verified(ModuleFrom::Fetched)));
            assert!(!cell.advance(epoch, GuestMove::Verified(ModuleFrom::Stream)));
            assert!(!cell.advance(epoch, fail(GuestStep::Compile)));
            assert!(!cell.advance(epoch, arrive(b"frame", 4)));
            assert!(!cell.advance(epoch, click(3)));
            assert!(failed(&cell));
            // A new navigation starts over.
            let next = cell.begin();
            assert_eq!(cell.progress(), None);
            assert!(cell.announce(next, ModuleHash::of(b"m")));
        }

        // A run that failed before (its fetch) says the load's error instead: its page never
        // came. Its inert frame goes too.
        let (mut cell, epoch) = announced();
        assert!(cell.advance(epoch, GuestMove::Fetch(Awaiting::Address)));
        assert!(cell.advance(epoch, fail(GuestStep::Fetch)));
        assert!(cell.advance(epoch, arrive(b"frame", 4)));
        assert_eq!(cell.frame_phase(), Some(FramePhase::Inert));
        assert!(cell.load_failed(epoch, None, "cut".into()));
        assert!(failed(&cell));
        assert!(cell.frame_inert().is_none());

        // The load ended before the navigation saw the announcement: a run is made for it, and
        // ends the same way. Without an announcement there is none to end.
        let mut cell = GuestCell::default();
        let epoch = cell.begin();
        assert!(cell.load_failed(epoch, Some(ModuleHash::of(b"m")), "cut".into()));
        assert!(failed(&cell));
        assert_eq!(cell.announced(), Some(ModuleHash::of(b"m")));
        // No frame came before the load failed: none shows later either.
        assert!(!cell.advance(epoch, arrive(b"frame", 4)));
        assert_eq!(cell.frame_phase(), None);
        let mut cell = GuestCell::default();
        let epoch = cell.begin();
        assert!(!cell.load_failed(epoch, None, "cut".into()));
        assert_eq!(cell.progress(), None);

        // An older navigation's load ends nothing of a newer one.
        let (mut cell, old) = announced();
        let new = cell.begin();
        assert!(cell.announce(new, ModuleHash::of(b"n")));
        assert!(!cell.load_failed(old, None, "cut".into()));
        assert_eq!(cell.progress(), Some(GuestPhase::Announced));
    }

    #[test]
    fn bytes_awaited_in_the_stream_are_refetched_once_and_where_they_came_from_is_kept() {
        // From the stream: verified as such, and said so from then on.
        let (mut cell, epoch) = announced();
        assert!(cell.advance(epoch, GuestMove::Fetch(Awaiting::Stream)));
        assert_eq!(cell.awaiting(), Some(Awaiting::Stream));
        assert!(!cell.advance(epoch, GuestMove::Verified(ModuleFrom::Fetched)));
        assert!(cell.advance(epoch, GuestMove::Verified(ModuleFrom::Stream)));
        assert_eq!(cell.module_from(), Some(ModuleFrom::Stream));
        assert_eq!(cell.awaiting(), None);

        // Not there, or not checking: to the address, once; only that fetch fails the run.
        let (mut cell, epoch) = announced();
        assert!(cell.advance(epoch, GuestMove::Fetch(Awaiting::Stream)));
        assert!(
            !cell.advance(epoch, fail(GuestStep::Fetch)),
            "the stream's bytes never fail it"
        );
        assert!(!cell.advance(epoch, fail(GuestStep::Verify)));
        assert!(cell.advance(epoch, GuestMove::Refetch));
        assert_eq!(cell.awaiting(), Some(Awaiting::Address));
        assert!(!cell.advance(epoch, GuestMove::Refetch), "asked for once");
        assert!(!cell.advance(epoch, GuestMove::Verified(ModuleFrom::Stream)));
        assert!(cell.advance(epoch, fail(GuestStep::Fetch)));
        assert!(matches!(
            cell.progress(),
            Some(GuestPhase::Failed {
                step: GuestStep::Fetch,
                ..
            })
        ));
        assert_eq!(cell.module_from(), None);

        // Fetched from the address (or found held when it went to): said so.
        let (mut cell, epoch) = announced();
        assert!(cell.advance(epoch, GuestMove::Fetch(Awaiting::Address)));
        assert!(
            !cell.advance(epoch, GuestMove::Refetch),
            "not waiting for the stream"
        );
        assert!(cell.advance(epoch, GuestMove::Verified(ModuleFrom::Disk)));
        assert_eq!(cell.module_from(), Some(ModuleFrom::Disk));

        // Held already: no fetch, only from memory or disk.
        let (mut cell, epoch) = announced();
        assert!(!cell.advance(epoch, GuestMove::Verified(ModuleFrom::Stream)));
        assert!(!cell.advance(epoch, GuestMove::Verified(ModuleFrom::Fetched)));
        assert!(cell.advance(epoch, GuestMove::Verified(ModuleFrom::Memory)));
        assert_eq!(cell.module_from(), Some(ModuleFrom::Memory));
        assert!(!cell.advance(epoch, GuestMove::Fetch(Awaiting::Address)));

        // An older epoch's moves change nothing.
        let (mut cell, old) = announced();
        assert!(cell.advance(old, GuestMove::Fetch(Awaiting::Stream)));
        let new = cell.begin();
        assert!(cell.announce(new, ModuleHash::of(b"m")));
        assert!(!cell.advance(old, GuestMove::Refetch));
        assert!(!cell.advance(old, GuestMove::Verified(ModuleFrom::Stream)));
        assert_eq!(cell.progress(), Some(GuestPhase::Announced));
    }

    #[test]
    fn a_matching_takeover_delivers_the_clicks_in_order_once() {
        let (mut cell, epoch) = announced();
        assert_eq!(cell.frame_phase(), None);
        // Nothing to click or take over before the frame.
        assert_eq!(cell.apply(epoch, click(1)), Advanced::Refused);
        assert_eq!(cell.apply(epoch, arrive(b"frame", 2)), Advanced::Done);
        assert_eq!(cell.frame_shown().map(|(p, _)| p), Some(PageId(7)));
        // A second frame changes nothing.
        assert_eq!(cell.apply(epoch, arrive(b"other", 2)), Advanced::Refused);
        assert_eq!(cell.apply(epoch, click(3)), Advanced::Done);
        assert_eq!(cell.apply(epoch, click(2)), Advanced::Done);
        // The queue is full at the bound.
        assert_eq!(cell.apply(epoch, click(4)), Advanced::Refused);
        assert_eq!(cell.frame_phase(), Some(FramePhase::Shown { waiting: 2 }));
        assert_eq!(
            cell.apply(epoch, take_over(TakenBy::Guest, Some(b"frame"))),
            Advanced::Deliver(vec![node(3), node(2)])
        );
        assert_eq!(
            cell.frame_phase(),
            Some(FramePhase::TakenOver(Takeover::Matched {
                by: TakenBy::Guest,
                delivered: 2
            }))
        );
        assert_eq!(cell.frame_shown(), None);
        // Taken over once: a second takeover delivers nothing again, and clicks no longer wait.
        assert_eq!(
            cell.apply(epoch, take_over(TakenBy::Guest, Some(b"frame"))),
            Advanced::Refused
        );
        assert_eq!(cell.apply(epoch, click(1)), Advanced::Refused);
        assert_eq!(cell.replaced(), 0);
    }

    #[test]
    fn a_different_first_frame_replaces_the_server_s_drops_the_clicks_and_is_counted() {
        for first in [Some(&b"theirs"[..]), None] {
            let (mut cell, epoch) = announced();
            cell.advance(epoch, arrive(b"frame", 64));
            cell.advance(epoch, click(5));
            assert_eq!(
                cell.apply(epoch, take_over(TakenBy::Guest, first)),
                Advanced::Done
            );
            assert_eq!(
                cell.frame_phase(),
                Some(FramePhase::TakenOver(Takeover::Replaced {
                    by: TakenBy::Guest,
                    dropped: 1
                }))
            );
            assert_eq!(cell.replaced(), 1);
        }
        // The count is the tab's: a new navigation keeps it.
        let (mut cell, epoch) = announced();
        cell.advance(epoch, arrive(b"frame", 64));
        cell.advance(epoch, take_over(TakenBy::Guest, Some(b"x")));
        let epoch = cell.begin();
        assert_eq!(cell.frame_phase(), None);
        assert!(cell.announce(epoch, ModuleHash::of(b"m")));
        cell.advance(epoch, arrive(b"frame", 64));
        cell.advance(epoch, take_over(TakenBy::Guest, Some(b"y")));
        assert_eq!(cell.replaced(), 2);
    }

    #[test]
    fn an_older_navigation_s_frame_click_or_takeover_never_lands_on_a_newer_one() {
        let (mut cell, old) = announced();
        assert_eq!(cell.apply(old, arrive(b"frame", 64)), Advanced::Done);
        let new = cell.begin();
        // Navigated (or stopped, or closed): the frame went with the run.
        assert_eq!(cell.frame_shown(), None);
        assert!(cell.announce(new, ModuleHash::of(b"n")));
        for mv in [
            arrive(b"old", 64),
            click(1),
            take_over(TakenBy::Guest, Some(b"old")),
        ] {
            assert_eq!(cell.apply(old, mv), Advanced::Refused);
        }
        assert_eq!(cell.frame_phase(), None);
        assert_eq!(cell.replaced(), 0);
        // Without a run (no module announced) no frame shows.
        let mut cell = GuestCell::default();
        let epoch = cell.begin();
        assert_eq!(cell.apply(epoch, arrive(b"frame", 64)), Advanced::Refused);
    }

    fn hold_frame(bytes: &[u8]) -> GuestMove {
        GuestMove::Frame(FrameMove::Hold {
            page: PageId(3),
            held: HeldShow::Frame {
                bytes: bytes.into(),
                tree: Rc::new(Tree::new()),
                max_clicks: 64,
            },
        })
    }

    fn hold_data(title: &str) -> GuestMove {
        GuestMove::Frame(FrameMove::Hold {
            page: PageId(3),
            held: HeldShow::Data(Rc::new(PageData::Document(
                rweb::doc::Document::new().title(title),
            ))),
        })
    }

    fn data(title: &str) -> First {
        First::Data(
            PageId(9),
            PageData::Document(rweb::doc::Document::new().title(title)),
        )
    }

    #[test]
    fn a_frame_fetched_ahead_shows_until_the_load_s_own_frame_confirms_or_replaces_it() {
        // The same frame arrives: nothing redrawn, the clicks still wait, nothing counted.
        let mut cell = GuestCell::default();
        let epoch = cell.begin();
        assert_eq!(cell.apply(epoch, hold_frame(b"frame")), Advanced::Done);
        assert_eq!(cell.frame_phase(), Some(FramePhase::Ahead { waiting: 0 }));
        assert!(cell.frame_ahead());
        assert_eq!(cell.frame_shown().map(|(p, _)| p), Some(PageId(3)));
        // Held once: a second hold changes nothing.
        assert_eq!(cell.apply(epoch, hold_frame(b"other")), Advanced::Refused);
        cell.advance(epoch, click(1));
        assert!(cell.announce(epoch, ModuleHash::of(b"m")));
        assert_eq!(cell.apply(epoch, arrive(b"frame", 64)), Advanced::Done);
        assert_eq!(cell.frame_phase(), Some(FramePhase::Shown { waiting: 1 }));
        assert_eq!(cell.frame_shown().map(|(p, _)| p), Some(PageId(7)));
        assert!(!cell.frame_ahead());
        assert_eq!(cell.replaced(), 0);
        assert_eq!(
            cell.apply(epoch, take_over(TakenBy::Guest, Some(b"frame"))),
            Advanced::Deliver(vec![node(1)])
        );

        // A different frame arrives: it replaces the held one, the clicks go, it is counted.
        let mut cell = GuestCell::default();
        let epoch = cell.begin();
        cell.advance(epoch, hold_frame(b"stale"));
        cell.advance(epoch, click(1));
        assert!(cell.announce(epoch, ModuleHash::of(b"m")));
        assert_eq!(cell.apply(epoch, arrive(b"fresh", 64)), Advanced::Done);
        assert_eq!(cell.frame_phase(), Some(FramePhase::Shown { waiting: 0 }));
        assert_eq!(cell.replaced(), 1);
        // What takes over is compared with the fresh frame.
        assert_eq!(
            cell.apply(epoch, take_over(TakenBy::Guest, Some(b"fresh"))),
            Advanced::Deliver(vec![])
        );
        assert_eq!(cell.replaced(), 1);

        // The load brought another kind of page (a document, an error): it takes over.
        let mut cell = GuestCell::default();
        let epoch = cell.begin();
        cell.advance(epoch, hold_frame(b"frame"));
        cell.advance(epoch, click(2));
        assert_eq!(
            cell.apply(epoch, take_over(TakenBy::Load, None)),
            Advanced::Done
        );
        assert_eq!(
            cell.frame_phase(),
            Some(FramePhase::TakenOver(Takeover::Replaced {
                by: TakenBy::Load,
                dropped: 1
            }))
        );
    }

    #[test]
    fn a_run_that_fails_leaves_the_frame_shown_and_inert_until_a_new_navigation() {
        // Every step a run can fail at before it ran: the frame stays, its clicks go, and no
        // click or takeover lands on it afterwards.
        let steps: [(GuestStep, &[GuestMove]); 5] = [
            (GuestStep::Offer, &[]),
            (GuestStep::Fetch, &[GuestMove::Fetch(Awaiting::Address)]),
            (GuestStep::Verify, &[GuestMove::Fetch(Awaiting::Address)]),
            (
                GuestStep::Compile,
                &[GuestMove::Verified(ModuleFrom::Memory)],
            ),
            (GuestStep::Interrupted, &[]),
        ];
        for (step, before) in steps {
            let (mut cell, epoch) = announced();
            for mv in before {
                let mv = match mv {
                    GuestMove::Fetch(a) => GuestMove::Fetch(*a),
                    GuestMove::Verified(f) => GuestMove::Verified(*f),
                    _ => unreachable!(),
                };
                assert!(cell.advance(epoch, mv), "{step:?}");
            }
            cell.advance(epoch, arrive(b"frame", 64));
            assert_eq!(cell.apply(epoch, click(1)), Advanced::Done);
            assert!(cell.advance(epoch, fail(step)), "{step:?}");
            assert_eq!(cell.frame_shown().map(|(p, _)| p), None, "{step:?}");
            assert_eq!(cell.frame_inert().map(|(p, _)| p), Some(PageId(7)));
            assert_eq!(cell.frame_phase(), Some(FramePhase::Inert));
            assert_eq!(cell.failure().map(|(s, _)| s), Some(step));
            assert_eq!(cell.apply(epoch, click(2)), Advanced::Refused, "not queued");
            assert_eq!(
                cell.apply(epoch, take_over(TakenBy::Guest, Some(b"frame"))),
                Advanced::Refused
            );
            assert!(!cell.advance(epoch, fail(GuestStep::Fetch)), "failed once");
            // A reload (a new navigation) starts over.
            let next = cell.begin();
            assert_eq!(cell.failure(), None);
            assert_eq!(cell.frame_phase(), None);
            assert!(cell.announce(next, ModuleHash::of(b"m")));
            assert_eq!(cell.progress(), Some(GuestPhase::Announced));
        }
        // A frame that arrives after the run failed shows inert at once.
        let (mut cell, epoch) = announced();
        assert!(cell.advance(epoch, fail(GuestStep::Offer)));
        assert_eq!(cell.apply(epoch, arrive(b"frame", 64)), Advanced::Done);
        assert_eq!(cell.frame_phase(), Some(FramePhase::Inert));
        // No module at all: refused at its offer, and a frame fetched ahead stays, inert.
        let mut cell = GuestCell::default();
        let epoch = cell.begin();
        cell.advance(epoch, hold_frame(b"frame"));
        cell.advance(epoch, click(1));
        assert!(cell.refuse(epoch, "no module".into()));
        assert_eq!(cell.frame_inert().map(|(p, _)| p), Some(PageId(3)));
        assert_eq!(
            cell.failure(),
            Some((GuestStep::Offer, "no module".to_owned()))
        );
        assert!(!cell.refuse(epoch, "again".into()), "refused once");
        let old = epoch;
        cell.begin();
        assert!(!cell.refuse(old, "late".into()), "an older navigation's");
    }

    #[test]
    fn data_fetched_ahead_is_replaced_only_if_the_load_s_differs() {
        let mut cell = GuestCell::default();
        let epoch = cell.begin();
        assert_eq!(cell.apply(epoch, hold_data("Orders")), Advanced::Done);
        assert_eq!(cell.frame_phase(), Some(FramePhase::Ahead { waiting: 0 }));
        assert_eq!(cell.data_shown().map(|(p, _)| p), Some(PageId(3)));
        // Data takes no frame and no click.
        assert_eq!(cell.apply(epoch, click(1)), Advanced::Refused);
        assert_eq!(
            cell.apply(
                epoch,
                GuestMove::Frame(FrameMove::TakeOver {
                    by: TakenBy::Load,
                    first: data("Orders"),
                })
            ),
            Advanced::Done
        );
        assert_eq!(
            cell.frame_phase(),
            Some(FramePhase::TakenOver(Takeover::Matched {
                by: TakenBy::Load,
                delivered: 0
            }))
        );
        assert_eq!(cell.replaced(), 0);
        assert_eq!(cell.data_shown(), None);
        // The load's page continues the one shown: the window keeps its scroll.
        assert!(cell.continues(PageId(3), PageId(9)));
        assert!(!cell.continues(PageId(9), PageId(3)));

        for first in [data("Orders, updated"), First::Nothing] {
            let epoch = cell.begin();
            cell.advance(epoch, hold_data("Orders"));
            cell.advance(
                epoch,
                GuestMove::Frame(FrameMove::TakeOver {
                    by: TakenBy::Load,
                    first,
                }),
            );
            assert!(matches!(
                cell.frame_phase(),
                Some(FramePhase::TakenOver(Takeover::Replaced { .. }))
            ));
        }
        assert_eq!(cell.replaced(), 2);
        // A new navigation drops what was held, and an older one's hold lands nowhere.
        let old = cell.begin();
        cell.advance(old, hold_data("Orders"));
        let new = cell.begin();
        assert_eq!(cell.data_shown(), None);
        assert_eq!(cell.apply(old, hold_data("Orders")), Advanced::Refused);
        assert_eq!(cell.frame_phase(), None);
        let _ = new;
    }
}
