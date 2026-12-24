//! The shell: takes over a page the server wrote and makes it live: by running its guest, or by
//! driving it with its server when that is where the page runs.
//!
//! The shell's life is one value, [`ShellState`], and [`ShellState::apply`] is the one place it
//! moves:
//!
//! ```text
//! Idle ──► Kept                       no boot data, or boot data that is not valid: the
//!   │                                 server's HTML stays the page
//!   ▼
//! Waiting ──► Running ──► Stopped     the frame taken over; clicks wait (at most
//!   │            │  │                 MAX_QUEUED_CLICKS) until the page's first snapshot
//!   │            │  ├──► Reloading    a server function answered `stale`, or the page's server
//!   │            │  │        ▲        no longer has it: loaded again, once
//!   │            │  │        ├─────── shown again after it was left
//!   │            │  │        │ └────► Unkept   but what the user entered cannot be kept: the
//!   │            │  │        │                 page stays, with it and a notice
//!   │            │  ├──► Leaving      the page asked to navigate: a full page load
//!   ├────────────┼──┴──► Left         the browser left a page its server runs: the server is
//!   │            │                    told, and what was on its way lands nowhere
//!   └────────────┴──► Stopped         the page stopped (or never started): its last frame, or
//!                                     the server's HTML, stays, with a notice
//! ```
//!
//! Below, "the guest" is the page's logic wherever it runs. A page that runs on its server
//! ([`crate::boot::BootRuns::Server`]) has no module and no worker: its guest is remote
//! ([`rweb_host::server_page`], the rules the rweb browser follows too), and what is compiled
//! for another page is, for it, its frame stream: the request for it makes the page's instance on
//! the server, and its answer brings the instance's name. The loader makes that request while the
//! shell is on its way ([`Shell::boot_with_stream`]); a shell that was given none makes it once
//! the HTML is taken over. All else is one path. A page that draws by itself when something changes
//! on its server ([`GuestDriver::watches`]) is listened to by the loop that runs it, which then goes
//! on for as long as the page does, and only while the user may see it ([`Shell::set_shown`]).
//!
//! When its server no longer has such a page ([`StopReason::ServerGone`]), the page is loaded
//! again once per navigation ([`rweb_host::guest::stale_step`]). The load is a new document, so
//! the shell leaves it word ([`crate::again`]), which the next start takes away: that page says it
//! was started again, and is not loaded again; a load by the user later finds none.
//!
//! **What the user entered outlives the document**, whatever the page is loaded again for: it is in
//! that word, the page that comes puts it in its own controls by the rule of
//! [`Controls::restarted`], and it says what has no place there. A page that cannot leave it (the
//! browser keeps nothing, or there is too much) is not loaded again: it stays as it is, with what
//! was entered in view, and says so. Where the page was scrolled to goes along
//! ([`crate::lists::Place`]), and is no reason for it to stay.
//!
//! The takeover follows the rweb browser's rules: when the guest's first snapshot is the frame
//! the page shows, nothing is redrawn and the clicks that waited are delivered once, in order
//! ([`Takeover::Matched`]); when it differs, the guest's frame replaces it and the clicks that
//! waited are dropped, counted ([`Takeover::Replaced`]): they were made on another page.
//!
//! The guest runs in a [`GuestDriver`] (the same lifecycle, limits and checks as on the client
//! runtime); its requests are carried out by [`crate::commands`], its batches replayed on the
//! [`Mount`] ([`crate::dom::replay`]).
//!
//! What the user does with the page's controls ([`Shell::act`]) goes through one path, the
//! user's side of the controls ([`rweb_view::Controls`]): the driver's once it has one, the
//! shell's own for the frame before. The user can type into the server's frame before the guest
//! runs (and before the shell starts: the shell reads what the DOM holds when it takes the
//! frame over); that state is handed to the driver ([`GuestDriver::adopt_frame`]), so the
//! guest's first frame does not overwrite it and the guest hears of it once. A submit before the
//! takeover is a click on the form's submitting button, and waits as clicks do. The shell moves the
//! focus only when a dialog, popover or menu opens or closes ([`crate::overlays`]).
//!
//! A disclosure needs nothing of the page: from when the frame is taken over, a click on it opens
//! or closes what it toggles at once, before the page's code runs and after it stopped, too. Which
//! elements are hidden follows from the user's side of the controls
//! ([`rweb_view::Controls::hidden`]), set on the mount after each such click and each batch
//! (`disclose`). A dialog, popover or menu is what a disclosure toggles, so all of this is
//! true of one too: what opens and closes it needs nothing of the page.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, VecDeque};
use std::future::Future;
use std::rc::{Rc, Weak};
use std::task::{Poll, Waker};
use std::time::Duration;

use rweb_host::guest::{
    Begun, GuestDriver, GuestHost, GuestLimits, GuestModule, GuestPageInfo, GuestSetup, ModuleHash,
    StaleStep, StopReason, not_started_again,
};
use rweb_host::server_page::{ANSWER_TIME, RemotePage, ServerPageLimits, open, stream_headers};
use rweb_host::{LocalFuture, PageId};
use rweb_protocol::caps::CapabilityMask;
use rweb_protocol::{Capability, FrameLimits};
use rweb_view::behaviour::Keystroke;
use rweb_view::control::{ControlError, Focus, Restarted, submitter};
use rweb_view::guest::{Logs, Request, log};
use rweb_view::overlay::{OverlayKey, OverlayKind};
use rweb_view::{
    Action, Applied, BatchKind, ControlKind, ControlValue, Controls, Left, Limits, NodeId,
    NodeKind, Tree,
};

use crate::again::{Again, Entered, Handover, place};
use crate::boot::{BootData, BootError, BootRuns};
use crate::commands::{self, Effects, MAX_RESPONSE_BYTES, Store};
use crate::dom::replay;
use crate::lists::Lists;
use crate::mount::Mount;
use crate::overlays::{Overlays, position};
use crate::platform::{Platform, StreamAnswer};
use crate::turns::in_turns;

/// The most clicks that wait for the guest; more are dropped, counted.
pub const MAX_QUEUED_CLICKS: usize = 64;

/// The most input one call may carry: a response body of the largest size, and room for the
/// records around it and the queued events (the client runtime's bound).
pub const MAX_INPUT_BYTES: usize = MAX_RESPONSE_BYTES * 2 + (1 << 20);

/// Why the page stays the server's HTML, with no guest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    /// The page has no boot data.
    NoBootData,
    /// Its boot data is not valid.
    BadBootData(BootError),
}

/// How the guest took the page over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Takeover {
    /// Its first snapshot was the frame the page showed: nothing was redrawn, and the clicks
    /// that waited were delivered.
    Matched {
        /// Clicks delivered.
        delivered: usize,
        /// Clicks dropped, over [`MAX_QUEUED_CLICKS`].
        dropped: usize,
    },
    /// Its first snapshot was another frame, which replaced the page's: the clicks that
    /// waited were dropped.
    Replaced {
        /// Clicks dropped.
        dropped: usize,
    },
}

/// The frame shown and the clicks made while the guest is compiled and started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    /// The snapshot of the frame the page shows, as its tree encodes it (what the guest's
    /// first snapshot is compared with), if the page shows one.
    pub frame: Option<Vec<u8>>,
    /// Whether the server's DOM of that frame was taken over as it was (otherwise it was
    /// built again from the frame, or the page shows the document).
    pub adopted: bool,
    /// The clicks, oldest first.
    pub clicks: VecDeque<NodeId>,
    /// Clicks dropped, over [`MAX_QUEUED_CLICKS`].
    pub dropped: usize,
    /// What it has of the page before, when it was loaded again.
    pub again: Option<Again>,
}

/// A guest that runs the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Running {
    /// How it took the page over.
    pub takeover: Takeover,
    /// As [`Waiting::again`].
    pub again: Option<Again>,
    /// Why the page did not take the last thing the user did, in words, until it takes one.
    pub refused: Option<String>,
}

impl Running {
    /// A guest that took a page over that was not loaded again.
    pub fn new(takeover: Takeover) -> Self {
        Self {
            takeover,
            again: None,
            refused: None,
        }
    }
}

/// A guest that stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stopped {
    /// Why.
    pub reason: StopReason,
    /// Whether it had taken the page over (otherwise the server's HTML stays).
    pub took_over: bool,
    /// Clicks that waited for it and were dropped.
    pub dropped: usize,
    /// As [`Waiting::again`].
    pub again: Option<Again>,
}

/// Where the shell is in its life. [`ShellState::apply`] is the one place that moves it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellState {
    /// Made; the boot data not read yet.
    Idle,
    /// The server's HTML stays the page (final).
    Kept(Kept),
    /// The page shows the server's frame; the guest is compiled and started.
    Waiting(Waiting),
    /// The guest runs the page.
    Running(Running),
    /// The guest stopped (final).
    Stopped(Stopped),
    /// The page is being loaded again (final, but for [`ShellEvent::Return`]).
    Reloading,
    /// The page would be loaded again, but what the user entered in it cannot be kept: it stays,
    /// not interactive (final).
    Unkept,
    /// The page is being left for another (final, but for [`ShellEvent::Return`]).
    Leaving(String),
    /// The browser left the page, whose server was told (final, but for
    /// [`ShellEvent::Return`]).
    Left,
}

/// What moves a shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellEvent {
    /// The page stays the server's HTML.
    Keep(Kept),
    /// The frame (if any) was taken over, `adopted` as it was or built again.
    Wait {
        /// The frame's snapshot as its tree encodes it.
        frame: Option<Vec<u8>>,
        /// Whether the server's DOM was adopted.
        adopted: bool,
        /// What there is of the page before, when this one was loaded again.
        again: Option<Again>,
    },
    /// What the user had entered in the page before ([`Entered::Waits`]) was put in this page's
    /// first frame, but for these.
    Place(Vec<Left>),
    /// The user clicked node `node`.
    Click(NodeId),
    /// This many clicks were dropped before the shell started (over the loader's bound).
    DroppedEarly(usize),
    /// The guest drew its first snapshot, which encodes as `snapshot`.
    FirstSnapshot(Vec<u8>),
    /// The page did not take what the user just did, for this reason.
    Refuse(String),
    /// The page took what the user just did.
    Take,
    /// The guest stopped.
    Stop(StopReason),
    /// The page is loaded again; what the user entered is kept.
    Reload,
    /// The page is left for `target`.
    Leave(String),
    /// The browser is leaving the page, which its server runs.
    Hide,
    /// The browser shows the page again as it was when it was left. It has to be loaded again.
    Return {
        /// Whether what the user entered is kept for the page that comes.
        kept: bool,
    },
}

/// What an event did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Moved {
    /// Nothing: the event does not apply in this state.
    No,
    /// The state moved.
    Yes,
    /// The guest took the page over: hand it these clicks, once, in order.
    Deliver(Vec<NodeId>),
    /// The guest runs: hand it this click.
    Forward(NodeId),
}

impl ShellState {
    /// Whether nothing runs the page any more: no event moves it, but for a page that was left
    /// and is shown again, which is loaded again.
    pub fn is_final(&self) -> bool {
        match self {
            Self::Idle | Self::Waiting(_) | Self::Running(_) => false,
            Self::Kept(_)
            | Self::Stopped(_)
            | Self::Reloading
            | Self::Unkept
            | Self::Leaving(_)
            | Self::Left => true,
        }
    }

    /// What it has of the page before, when it was loaded again.
    pub fn again(&self) -> Option<&Again> {
        match self {
            Self::Waiting(w) => w.again.as_ref(),
            Self::Running(r) => r.again.as_ref(),
            Self::Stopped(s) => s.again.as_ref(),
            _ => None,
        }
    }

    /// The one mover.
    pub fn apply(&mut self, event: ShellEvent) -> Moved {
        let state = std::mem::replace(self, Self::Idle);
        let (next, moved) = match (state, event) {
            (Self::Idle, ShellEvent::Keep(k)) => (Self::Kept(k), Moved::Yes),
            (
                Self::Idle,
                ShellEvent::Wait {
                    frame,
                    adopted,
                    again,
                },
            ) => (
                Self::Waiting(Waiting {
                    frame,
                    adopted,
                    clicks: VecDeque::new(),
                    dropped: 0,
                    again,
                }),
                Moved::Yes,
            ),
            (Self::Waiting(mut w), ShellEvent::Click(node)) => {
                if w.clicks.len() < MAX_QUEUED_CLICKS {
                    w.clicks.push_back(node);
                } else {
                    w.dropped += 1;
                }
                (Self::Waiting(w), Moved::Yes)
            }
            (Self::Waiting(mut w), ShellEvent::DroppedEarly(n)) => {
                w.dropped += n;
                (Self::Waiting(w), Moved::Yes)
            }
            (Self::Running(r), ShellEvent::Click(node)) => (Self::Running(r), Moved::Forward(node)),
            (Self::Waiting(w), ShellEvent::FirstSnapshot(snapshot)) => {
                let (takeover, moved) = if w.frame.as_deref() == Some(snapshot.as_slice()) {
                    let clicks: Vec<NodeId> = w.clicks.into_iter().collect();
                    let (delivered, dropped) = (clicks.len(), w.dropped);
                    (
                        Takeover::Matched { delivered, dropped },
                        Moved::Deliver(clicks),
                    )
                } else {
                    let dropped = w.clicks.len() + w.dropped;
                    (Takeover::Replaced { dropped }, Moved::Yes)
                };
                let running = Running {
                    again: w.again,
                    ..Running::new(takeover)
                };
                (Self::Running(running), moved)
            }
            (Self::Waiting(mut w), ShellEvent::Place(left)) => {
                let moved = placed(&mut w.again, left);
                (Self::Waiting(w), moved)
            }
            (Self::Running(mut r), ShellEvent::Place(left)) => {
                let moved = placed(&mut r.again, left);
                (Self::Running(r), moved)
            }
            (Self::Running(mut r), ShellEvent::Refuse(why)) => {
                r.refused = Some(why);
                (Self::Running(r), Moved::Yes)
            }
            (Self::Running(mut r), ShellEvent::Take) if r.refused.is_some() => {
                r.refused = None;
                (Self::Running(r), Moved::Yes)
            }
            (Self::Waiting(w), ShellEvent::Stop(reason)) => (
                Self::Stopped(Stopped {
                    reason,
                    took_over: false,
                    dropped: w.clicks.len() + w.dropped,
                    again: w.again,
                }),
                Moved::Yes,
            ),
            (Self::Running(r), ShellEvent::Stop(reason)) => (
                Self::Stopped(Stopped {
                    reason,
                    took_over: true,
                    dropped: 0,
                    again: r.again,
                }),
                Moved::Yes,
            ),
            (Self::Waiting(_) | Self::Running(_), ShellEvent::Reload) => {
                (Self::Reloading, Moved::Yes)
            }
            (Self::Waiting(_) | Self::Running(_), ShellEvent::Leave(target)) => {
                (Self::Leaving(target), Moved::Yes)
            }
            (Self::Waiting(_) | Self::Running(_), ShellEvent::Hide) => (Self::Left, Moved::Yes),
            // What ran it is gone. (A page left while it was being loaded again never was.)
            (Self::Left | Self::Leaving(_) | Self::Reloading, ShellEvent::Return { kept }) => {
                let next = if kept { Self::Reloading } else { Self::Unkept };
                (next, Moved::Yes)
            }
            (state, _) => (state, Moved::No),
        };
        *self = next;
        moved
    }
}

/// What was entered in the page before is in this one, but for `left`: once.
fn placed(again: &mut Option<Again>, left: Vec<Left>) -> Moved {
    match again {
        Some(again) if matches!(again.entered, Entered::Waits(_)) => {
            again.entered = Entered::Placed(left);
            Moved::Yes
        }
        _ => Moved::No,
    }
}

/// What runs the page.
enum Runs {
    /// The boot data did not say (it was not read yet, or is not valid).
    Unknown,
    /// This module, in the browser.
    Guest(ModuleHash),
    /// Its server: the page's instance there, once its stream named it.
    Server(Option<RemotePage>),
}

/// What the shell and its guest's host share.
struct Inner {
    state: RefCell<ShellState>,
    mount: RefCell<Box<dyn Mount>>,
    platform: Rc<dyn Platform>,
    driver: RefCell<Option<Rc<GuestDriver>>>,
    /// Clicks to hand the guest once the driver is free (the takeover decided them while the
    /// driver was busy); emptied every time it is.
    deliver: RefCell<Vec<NodeId>>,
    store: RefCell<Store>,
    effects: RefCell<Effects>,
    runs: RefCell<Runs>,
    /// The `stale` answers already acted on.
    stale_seen: Cell<u32>,
    /// A `stale` answer came after the page was loaded again once: say so until it goes.
    outdated: Cell<bool>,
    /// A drive loop runs (or was handed out to run).
    driving: Cell<bool>,
    /// The user may see the page ([`Shell::set_shown`]); told to the driver when it is made.
    shown: Cell<bool>,
    /// The frame shown before the driver exists, and the user's side of its controls; handed
    /// to the driver when it is made.
    frame: RefCell<Option<(Tree, Controls)>>,
    /// Controls a batch touched (all of them when the page was built again): their elements'
    /// live state is set to what they show ([`Controls::shown`]) once the driver is free.
    sync: RefCell<Vec<NodeId>>,
    /// The page's elements were built again: the focus they had is gone.
    rebuilt: Cell<bool>,
    /// The nodes the mount shows as some disclosure's ([`disclose`]).
    disclosed: RefCell<BTreeSet<NodeId>>,
    /// The page's clock runs (or was handed out to run): see [`in_time`].
    timing: Cell<bool>,
    /// What to wake when something may be due before what the clock waits for.
    sooner: RefCell<Option<Waker>>,
    /// The page's long lists, once it was taken over.
    lists: RefCell<Lists>,
    /// What is shown over the page.
    overlays: RefCell<Overlays>,
    /// The mount is being told what is open: what the browser says of the focus meanwhile is not
    /// the user's doing.
    placing: Cell<bool>,
}

impl Inner {
    fn apply(&self, event: ShellEvent) -> Moved {
        self.state.borrow_mut().apply(event)
    }

    fn notice(&self, text: Option<&str>) {
        self.mount.borrow_mut().show_notice(text);
    }
}

/// The guest's host: carries out its requests, shows its log lines and replays its batches.
struct Host(Weak<Inner>);

impl GuestHost for Host {
    fn begin(&self, request: Request) -> Begun {
        let Some(inner) = self.0.upgrade() else {
            return Begun::Now(rweb_view::guest::Response::message(
                request.number,
                rweb_view::vocab::Outcome::Refused,
                "the page is gone",
            ));
        };
        let mut store = inner.store.borrow_mut();
        let mut effects = inner.effects.borrow_mut();
        commands::begin(&inner.platform, &mut store, &mut effects, request)
    }

    fn log(&self, logs: Logs) {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        for line in logs.lines {
            let cut = if line.cut { "…" } else { "" };
            let prefix = match line.kind {
                log::ERR => "error: ",
                log::PANIC => "panicked: ",
                _ => "",
            };
            inner.platform.log(&format!("{prefix}{}{cut}", line.text));
        }
        if logs.dropped > 0 {
            inner.platform.log(&format!(
                "({} more log lines of this call dropped)",
                logs.dropped
            ));
        }
    }

    fn drawn(&self, tree: &Tree, controls: &Controls, applied: &Applied, kind: BatchKind) {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        let waiting = matches!(*inner.state.borrow(), ShellState::Waiting(_));
        inner.lists.borrow_mut().before(&**inner.mount.borrow());
        let synced = if waiting && kind == BatchKind::Snapshot {
            let synced = match inner.apply(ShellEvent::FirstSnapshot(tree.snapshot())) {
                Moved::Deliver(clicks) => {
                    inner.deliver.borrow_mut().extend(clicks);
                    Vec::new()
                }
                _ => {
                    inner.rebuilt.set(true);
                    replayed(&inner, tree, applied, true)
                }
            };
            inner.platform.interactive();
            synced
        } else if matches!(*inner.state.borrow(), ShellState::Running(_)) {
            let snapshot = kind == BatchKind::Snapshot;
            if snapshot {
                inner.rebuilt.set(true);
            }
            replayed(&inner, tree, applied, snapshot)
        } else {
            Vec::new()
        };
        if matches!(*inner.state.borrow(), ShellState::Running(_)) {
            let hidden = disclose(&inner, tree, controls);
            // The room of the rows that went first: to show what is over the page, the browser lays
            // the page out. And a list in a dialog has nothing to measure until that shows.
            let mut lists = inner.lists.borrow_mut();
            lists.after(tree, &hidden, &mut **inner.mount.borrow_mut());
            show_overlays(&inner, tree, controls);
            lists.shown(tree, &mut **inner.mount.borrow_mut());
        }
        inner.sync.borrow_mut().extend(synced);
    }

    fn now(&self) -> Option<Duration> {
        self.0.upgrade()?.platform.now()
    }
}

/// Clears the driving mark on every outcome of a drive loop.
struct Driving(Rc<Inner>);

impl Driving {
    /// The mark, unless a drive loop runs already.
    fn begin(inner: &Rc<Inner>) -> Option<Self> {
        (!inner.driving.replace(true)).then(|| Self(inner.clone()))
    }
}

impl Drop for Driving {
    fn drop(&mut self) {
        self.0.driving.set(false);
    }
}

/// Clears the clock's mark when it is over, whatever became of it.
struct Timing(Rc<Inner>);

impl Drop for Timing {
    fn drop(&mut self) {
        self.0.timing.set(false);
        *self.0.sooner.borrow_mut() = None;
    }
}

/// A page's shell. See the module documentation.
pub struct Shell {
    inner: Rc<Inner>,
}

impl Shell {
    /// A shell showing the page on `mount`, on `platform`.
    pub fn new(mount: Box<dyn Mount>, platform: Rc<dyn Platform>) -> Self {
        Self {
            inner: Rc::new(Inner {
                state: RefCell::new(ShellState::Idle),
                mount: RefCell::new(mount),
                platform,
                driver: RefCell::new(None),
                deliver: RefCell::new(Vec::new()),
                store: RefCell::new(Store::default()),
                effects: RefCell::new(Effects::default()),
                runs: RefCell::new(Runs::Unknown),
                stale_seen: Cell::new(0),
                outdated: Cell::new(false),
                driving: Cell::new(false),
                shown: Cell::new(true),
                frame: RefCell::new(None),
                sync: RefCell::new(Vec::new()),
                rebuilt: Cell::new(false),
                disclosed: RefCell::new(BTreeSet::new()),
                timing: Cell::new(false),
                sooner: RefCell::new(None),
                lists: RefCell::new(Lists::default()),
                overlays: RefCell::new(Overlays::default()),
                placing: Cell::new(false),
            }),
        }
    }

    /// Its state.
    pub fn state(&self) -> ShellState {
        self.inner.state.borrow().clone()
    }

    /// The guest's driver, once it has one.
    pub fn driver(&self) -> Option<Rc<GuestDriver>> {
        self.inner.driver.borrow().clone()
    }

    /// Reads the page's boot data `text` (the boot element's, if it has one) for the page at
    /// `path` and takes the page over: the frame the server wrote is adopted, then clicks wait.
    /// Returns the work that compiles and starts the guest (or opens the page on the server that
    /// runs it) and runs it until it has nothing to do (and nothing on its server can give it
    /// something to do), to run on the page's event loop; `None` when the page stays as it is.
    pub fn boot(&self, text: Option<&str>, path: &str) -> Option<LocalFuture<()>> {
        self.boot_with_stream(text, path, None)
    }

    /// [`Shell::boot`] when the page's stream was asked for before the shell was in, as
    /// [`Platform::open_page`] asks for it: a page that runs on its server is opened with
    /// `stream` and asks for no other, so that a page view has one instance. A page that turns
    /// out not to be one, or stays as it is, gives it up.
    pub fn boot_with_stream(
        &self,
        text: Option<&str>,
        path: &str,
        stream: Option<StreamAnswer>,
    ) -> Option<LocalFuture<()>> {
        let inner = &self.inner;
        // Taken away whatever becomes of this page.
        let mut again = take_handover(inner).map(|mut left| {
            let places = std::mem::take(&mut left.places);
            inner.lists.borrow_mut().go_to(places);
            Again::from(left)
        });
        let boot = match text.map(BootData::parse) {
            None => Err(Kept::NoBootData),
            Some(Err(e)) => Err(Kept::BadBootData(e)),
            Some(Ok(b)) => Ok(b),
        };
        let checked = boot.and_then(|boot| {
            let params = boot.params(path).map_err(Kept::BadBootData)?;
            let frame = match &boot.frame {
                None => None,
                Some(bytes) => {
                    let mut tree = Tree::new();
                    tree.apply_snapshot(bytes, &Limits::DEFAULT)
                        .map_err(|_| Kept::BadBootData(BootError::Frame))?;
                    Some(tree)
                }
            };
            Ok((boot, params, frame))
        });
        let (boot, params, frame) = match checked {
            Ok(v) => v,
            Err(kept) => {
                if let Kept::BadBootData(e) = &kept {
                    inner.platform.log(&format!("the page stays as it is: {e}"));
                }
                inner.apply(ShellEvent::Keep(kept));
                if let Some(lost) = again.as_ref().and_then(Again::lost) {
                    inner.notice(Some(&lost));
                }
                return None;
            }
        };
        let adopted = match &frame {
            None => false,
            Some(tree) => {
                let mut mount = inner.mount.borrow_mut();
                let adopted = mount.adopt(tree);
                if !adopted {
                    // The DOM is not what the frame writes: built again from the frame, so
                    // node ids name the same nodes.
                    let mut rebuilt = Tree::new();
                    if let Ok(applied) = rebuilt.apply_snapshot(&tree.snapshot(), &Limits::DEFAULT)
                    {
                        replay(&mut **mount, &rebuilt, &applied, true);
                    }
                }
                adopted
            }
        };
        if let Some(tree) = &frame {
            let mut mount = inner.mount.borrow_mut();
            let entered = match again.as_ref().map(|a| &a.entered) {
                Some(Entered::Waits(entered)) => Some(entered.as_slice()),
                _ => None,
            };
            let (tree, controls, left) = frame_controls(tree, adopted, &**mount, entered);
            if let Some(again) = &mut again {
                again.entered = Entered::Placed(left);
            }
            // From here on every control's element shows the state it is given, also when it is
            // the one it had: an element nobody touched yet would show what a later batch
            // writes to its attributes, whether or not the write is the control's.
            for (id, _, _) in tree.walk() {
                if let Some(v) = controls.shown(&tree, id) {
                    mount.set_value(id, &v);
                }
            }
            drop(mount);
            show_disclosures(inner, &tree, &controls);
            *inner.frame.borrow_mut() = Some((tree, controls));
        }
        inner.apply(ShellEvent::Wait {
            frame: frame.as_ref().map(Tree::snapshot),
            adopted,
            again,
        });
        let info = GuestPageInfo {
            route: boot.route.as_str().to_owned(),
            path: path.to_owned(),
            params,
            capabilities: Vec::new(),
            input: Vec::new(),
        };
        let started = start(inner, boot.runs, boot.capabilities, info, stream);
        let guard = Driving(inner.clone());
        inner.driving.set(true);
        let inner = inner.clone();
        Some(Box::pin(async move {
            let (module, setup) = match started.await {
                Ok(started) => started,
                Err(reason) => {
                    if inner.apply(ShellEvent::Stop(reason)) == Moved::Yes {
                        show_over(&inner);
                    }
                    drop(guard);
                    return;
                }
            };
            if inner.state.borrow().is_final() {
                return;
            }
            let host: Rc<dyn GuestHost> = Rc::new(Host(Rc::downgrade(&inner)));
            let driver = Rc::new(GuestDriver::compiled(module, setup, host));
            if let Some((tree, controls)) = inner.frame.borrow_mut().take() {
                driver.adopt_frame(Rc::new(tree), controls);
            }
            driver.set_shown(inner.shown.get());
            *inner.driver.borrow_mut() = Some(driver.clone());
            place_in_first_frame(&inner, &driver).await;
            drive(&inner, &driver, Some(guard)).await;
        }))
    }

    /// `n` clicks made before the shell started were dropped (the loader keeps as many as
    /// [`MAX_QUEUED_CLICKS`]): they count as dropped at the takeover, as the shell's own.
    pub fn dropped_early(&self, n: usize) {
        if n > 0 {
            self.inner.apply(ShellEvent::DroppedEarly(n));
        }
    }

    /// The user clicked node `node` of the page (a button's [`rweb_view::html::NODE_ATTRIBUTE`]).
    /// Before the guest took the page over the click waits; after, it goes to the guest. One on a
    /// disclosure is no click of the guest's: it opens or closes what it toggles at once
    /// ([`Action::is_the_browsers`]).
    /// Returns the work that runs the guest until it has nothing to do, when none runs yet.
    pub fn click(&self, node: NodeId) -> Option<LocalFuture<()>> {
        let inner = &self.inner;
        let action = Action::Activate(node);
        if self.does_itself(&action) {
            return self.act(action);
        }
        // One that waits is on what the user could press.
        let inert = self.with_side(|tree, controls| controls.is_inert(tree, node));
        if inert == Some(true) {
            return None;
        }
        match inner.apply(ShellEvent::Click(node)) {
            Moved::Forward(node) => {
                let driver = inner.driver.borrow().clone()?;
                if !told(inner, driver.try_click(node)) {
                    return None;
                }
                // It may have closed what it is in.
                self.show_overlays();
                self.run(driver)
            }
            _ => None,
        }
    }

    /// The browser is about to draw, and what shows may have moved (the user scrolled, a
    /// picture came): the popovers and menus that are open go where their anchors are, or close
    /// when theirs went out of sight, and the page is asked for the rows its long lists need
    /// ([`crate::lists`]).
    /// Returns the work that runs the guest until it has nothing to do, when none runs yet.
    pub fn look(&self) -> Option<LocalFuture<()>> {
        let inner = &self.inner;
        let mut lost = Vec::new();
        if self.has_overlays() {
            self.with_side(|tree, controls| {
                lost = position(tree, controls, &mut **inner.mount.borrow_mut());
            });
        }
        let mut work = None;
        for overlay in lost {
            let more = self.act(Action::Dismiss(overlay));
            work = work_of(work, more);
        }
        work_of(work, self.look_at_lists())
    }

    fn look_at_lists(&self) -> Option<LocalFuture<()>> {
        let inner = &self.inner;
        if !matches!(*inner.state.borrow(), ShellState::Running(_)) {
            return None;
        }
        let driver = inner.driver.borrow().clone()?;
        let tree = driver.tree();
        let mut asked = false;
        inner
            .lists
            .borrow_mut()
            .look(&tree, &mut **inner.mount.borrow_mut(), &mut |list, rows| {
                asked = driver.viewport(list, rows);
                asked
            });
        if !asked {
            return None;
        }
        self.run(driver)
    }

    /// The work that runs the guest until it has nothing to do; `None` when some runs already.
    fn run(&self, driver: Rc<GuestDriver>) -> Option<LocalFuture<()>> {
        let guard = Driving::begin(&self.inner)?;
        let inner = self.inner.clone();
        Some(Box::pin(async move {
            drive(&inner, &driver, Some(guard)).await;
        }))
    }
}

impl Shell {
    /// What the user did with the page's controls: typed, moved the focus, composed, pressed
    /// Enter, toggled or chose. It goes through the user's side of the controls: the driver's,
    /// or before it exists the shell's own for the frame shown. Before the takeover, nothing is
    /// sent, and Enter in an input whose form a button submits is a click on that button (it
    /// waits as clicks do). An action the page's rules refuse (a value over its bounds, a
    /// disabled or read-only control) or that finds too many events waiting for the guest puts
    /// the element's live state back to what the control shows, and the page says so when it is for a
    /// size, which nobody can see. Returns the work that runs the guest until it has nothing to do,
    /// when none runs yet, and the clock of what waits for its time (`in_time`).
    pub fn act(&self, action: Action) -> Option<LocalFuture<()>> {
        let inner = &self.inner;
        if inner.placing.get() {
            return None;
        }
        let own = self.does_itself(&action);
        let waiting = match &*inner.state.borrow() {
            ShellState::Waiting(_) => true,
            ShellState::Running(_) => false,
            // Its last frame stays, and what it hides stays the user's to open.
            ShellState::Stopped(_) | ShellState::Unkept if own => false,
            _ => return None,
        };
        let over = inner.state.borrow().is_final();
        if waiting
            && !own
            && let Action::Enter(node) | Action::Activate(node) = &action
        {
            let target = match &action {
                Action::Enter(_) => self.with_tree(|t| submitter(t, *node)).flatten(),
                _ => Some(*node),
            };
            // The report Enter makes when done is the takeover's; the submit is a click.
            if let Some(target) = target {
                return self.click(target);
            }
            return None;
        }
        let changed = changed_node(&action);
        let moves_only = matches!(
            action,
            Action::Focus(_)
                | Action::Blur
                | Action::Compose { .. }
                | Action::Press(_)
                | Action::Dismiss(_)
        );
        // It may open or close something.
        let opens = matches!(
            action,
            Action::Toggle(_)
                | Action::Activate(_)
                | Action::Enter(_)
                | Action::Press(_)
                | Action::Dismiss(_)
        );
        let toggles = own && matches!(action, Action::Toggle(_) | Action::Activate(_));
        let driver = inner.driver.borrow().clone();
        let outcome = match &driver {
            Some(d) => d.act(action),
            None => match &mut *inner.frame.borrow_mut() {
                Some((tree, controls)) => {
                    controls.act(tree, action, &Limits::DEFAULT).map(|_| true)
                }
                None => Ok(true),
            },
        };
        let taken = match outcome {
            // Nothing the user did is taken back by going elsewhere in the page.
            Ok(taken) if moves_only => taken,
            outcome => told(inner, outcome),
        };
        if toggles {
            self.show_disclosures();
        } else if opens {
            self.show_overlays();
        }
        if !taken {
            if let Some(node) = changed {
                self.restore(node);
            }
            return None;
        }
        // Nobody is told what is done in a page that nothing runs.
        let driver = driver.filter(|_| !over)?;
        let clock = on_time(inner, &driver);
        let drive = if waiting || !driver.has_work() {
            None
        } else {
            self.run(driver)
        };
        work_of(drive, clock)
    }

    /// Calls `f` with the tree shown: the driver's, or the frame's before it exists.
    fn with_tree<R>(&self, f: impl FnOnce(&Tree) -> R) -> Option<R> {
        if let Some(d) = self.inner.driver.borrow().as_ref() {
            return Some(f(&d.tree()));
        }
        self.inner.frame.borrow().as_ref().map(|(t, _)| f(t))
    }

    /// Calls `f` with the tree shown and the user's side of its controls.
    fn with_side<R>(&self, f: impl FnOnce(&Tree, &Controls) -> R) -> Option<R> {
        let driver = self.inner.driver.borrow().clone();
        if let Some(d) = driver {
            return Some(f(&d.tree(), &d.controls()));
        }
        let frame = self.inner.frame.borrow();
        frame.as_ref().map(|(tree, controls)| f(tree, controls))
    }

    /// Whether `action` is carried out without the page ([`Action::is_the_browsers`]).
    fn does_itself(&self, action: &Action) -> bool {
        self.with_tree(|tree| action.is_the_browsers(tree)) == Some(true)
    }

    /// Key `key`, by the name the browser gives it, was pressed without a modifier but shift.
    /// Whether it did something in what the page has open ([`Controls::overlay_key`]), and nothing
    /// else is to be made of it; and the work that runs the guest then, as [`Shell::act`]'s.
    /// Escape is a dialog's while one is open, also one that does not close with it.
    pub fn overlay_key(&self, key: &str) -> (bool, Option<LocalFuture<()>>) {
        let Some(named) = OverlayKey::named(key) else {
            return (false, None);
        };
        let found = self.with_side(|tree, controls| {
            let action = controls.overlay_key(tree, named);
            let held = named == OverlayKey::Escape && controls.modal(tree).is_some();
            (action, held)
        });
        let Some((action, held)) = found else {
            return (false, None);
        };
        let Some(action) = action else {
            return (held, None);
        };
        let to = match action {
            Action::Focus(to) => Some(to),
            _ => None,
        };
        let work = self.act(action);
        if to.is_some() {
            self.placing(|mount| mount.set_focus(to));
        }
        (true, work)
    }

    /// The user pressed the pointer on node `node`'s element, or on none of the page's: popovers and
    /// menus it is outside of close ([`Action::Press`]).
    pub fn press(&self, node: Option<NodeId>) -> Option<LocalFuture<()>> {
        let open = self.with_side(|_, controls| controls.open_overlays().next().is_some());
        if open != Some(true) {
            return None;
        }
        self.act(Action::Press(node))
    }

    /// The browser closed the element of dialog `node` by itself, whatever the page or the shell
    /// say. The dialog closes; one that must be answered is there again.
    pub fn closed(&self, node: NodeId) -> Option<LocalFuture<()>> {
        if self.with_side(|_, controls| controls.is_open(node)) != Some(true) {
            return None;
        }
        let work = self.act(Action::Dismiss(node));
        self.show_overlays();
        work
    }

    /// Calls `f` with the mount, and hears nothing of what the browser says of the focus meanwhile.
    fn placing(&self, f: impl FnOnce(&mut dyn Mount)) {
        placing(&self.inner, f);
    }

    /// Whether the page has a dialog, popover or menu.
    fn has_overlays(&self) -> bool {
        self.with_tree(|tree| tree.overlays().next().is_some()) == Some(true)
    }

    /// [`Shell::show_disclosures`], if the page has a dialog, popover or menu.
    fn show_overlays(&self) {
        if self.has_overlays() {
            self.show_disclosures();
        }
    }

    /// The node the focus went to, the browser says of node `node`'s element; `None` when it is the
    /// shell that moves it ([`crate::overlays`]).
    pub fn focused(&self, node: NodeId) -> Option<LocalFuture<()>> {
        if self.inner.placing.get() {
            return None;
        }
        self.act(Action::Focus(self.focus_node(node)))
    }

    /// [`show_disclosures`] for the page as it stands, after the user opened or closed something.
    fn show_disclosures(&self) {
        let inner = &self.inner;
        let driver = inner.driver.borrow().clone();
        match driver {
            Some(d) => show_disclosures(inner, &d.tree(), &d.controls()),
            None => {
                if let Some((tree, controls)) = &*inner.frame.borrow() {
                    show_disclosures(inner, tree, controls);
                }
            }
        }
    }

    /// Puts control `node`'s live state back to what it shows, after the user's change was
    /// not taken.
    fn restore(&self, node: NodeId) {
        if let Some(v) = self.shown(node) {
            self.inner.mount.borrow_mut().set_value(node, &v);
        }
    }

    /// What control `node` shows (the user's side of the controls), for tests and the glue.
    pub fn shown(&self, node: NodeId) -> Option<ControlValue> {
        match self.inner.driver.borrow().as_ref() {
            Some(d) => d.shown(node),
            None => self
                .inner
                .frame
                .borrow()
                .as_ref()
                .and_then(|(t, c)| c.shown(t, node)),
        }
    }

    /// The node that takes the focus when node `node`'s element gets it: the node, or for a
    /// radio choice its group.
    fn focus_node(&self, node: NodeId) -> NodeId {
        self.with_tree(|t| focus_node(t, node)).unwrap_or(node)
    }

    /// The control a change of node `node`'s element is about: the node, or for a radio
    /// choice (an option) its group; `None` for anything else.
    pub fn control_of(&self, node: NodeId) -> Option<(NodeId, ControlKind)> {
        self.with_tree(|t| {
            let n = t.get(node)?;
            if n.kind() == NodeKind::Known(rweb_view::Element::Option) {
                let group = n.parent()?;
                return ControlKind::of(t.get(group)?.kind()).map(|k| (group, k));
            }
            ControlKind::of(n.kind()).map(|k| (node, k))
        })
        .flatten()
    }

    /// The node that key `stroke` activates now, if the page bound it ([`Controls::shortcut`]):
    /// the loader clicks its element, so a key does what a click does, whatever that is.
    pub fn shortcut(&self, stroke: &Keystroke<'_>) -> Option<NodeId> {
        if let Some(d) = self.inner.driver.borrow().as_ref() {
            return d.controls().shortcut(&d.tree(), stroke);
        }
        let frame = self.inner.frame.borrow();
        let (tree, controls) = frame.as_ref()?;
        controls.shortcut(tree, stroke)
    }
}

impl Shell {
    /// Whether the user may see the page now (the tab is in front, its window is shown): it may
    /// until this says otherwise. While it is not shown its timers wait, and a page its server runs
    /// leaves no request there ([`GuestDriver::set_shown`]). Shown again, it asks at once for what
    /// it missed. Returns the work that calls it for the timers whose time came meanwhile, and for
    /// the next.
    pub fn set_shown(&self, shown: bool) -> Option<LocalFuture<()>> {
        self.inner.shown.set(shown);
        let driver = self.inner.driver.borrow().clone()?;
        driver.set_shown(shown);
        on_time(&self.inner, &driver)
    }

    /// The browser is leaving the page (`pagehide`). The server that runs it is told, whatever
    /// became of the page, if it still has it, and nothing more is taken of an answer the page had
    /// begun with; a page a guest runs has nobody to tell.
    pub fn hide(&self) {
        let runs = self.inner.runs.borrow();
        if let Runs::Server(page) = &*runs {
            self.inner.apply(ShellEvent::Hide);
            if let Some(page) = page {
                page.leave();
            }
            if let Some(driver) = &*self.inner.driver.borrow() {
                driver.stop(StopReason::Ended);
            }
        }
    }

    /// The browser shows the page again as it was when it was left (`pageshow` of a page kept in
    /// memory), with what the user had entered. What was left is loaded again, since nothing runs
    /// it any more, and what they entered goes along.
    pub fn show_again(&self) {
        let inner = &self.inner;
        let over = matches!(
            *inner.state.borrow(),
            ShellState::Left | ShellState::Leaving(_) | ShellState::Reloading
        );
        if !over {
            return;
        }
        let kept = keep_entered(inner, false);
        if inner.apply(ShellEvent::Return { kept }) != Moved::Yes {
            return;
        }
        if kept {
            inner.platform.reload();
        } else {
            show_over(inner);
        }
    }
}

/// What starting a page gives: the module to drive, and what to drive it with.
type Started = (Rc<dyn GuestModule>, GuestSetup);

/// Starts what runs the page: the guest's module is compiled, or the page is opened on the
/// server that runs it, with `stream` if that was asked for already. The one place the two differ.
fn start(
    inner: &Rc<Inner>,
    runs: BootRuns,
    capabilities: CapabilityMask,
    info: GuestPageInfo,
    stream: Option<StreamAnswer>,
) -> LocalFuture<Result<Started, StopReason>> {
    let origin = inner.platform.origin();
    // No prompt: the page gets what it asks for, and what the web cannot carry out is answered
    // `unsupported`.
    let setup = |capabilities: CapabilityMask, info: GuestPageInfo| {
        let granted: Vec<Capability> = capabilities.iter().collect();
        GuestSetup {
            page: PageId(1),
            origin,
            info: GuestPageInfo {
                capabilities: granted.clone(),
                ..info
            },
            granted,
            limits: GuestLimits::DEFAULT,
            max_input_bytes: MAX_INPUT_BYTES,
        }
    };
    match runs {
        BootRuns::Guest(guest) => {
            *inner.runs.borrow_mut() = Runs::Guest(guest.module);
            let compiled = inner.platform.compile(&guest);
            let input = guest.input;
            let setup = setup(capabilities, GuestPageInfo { input, ..info });
            Box::pin(async move { Ok((compiled.await?, setup)) })
        }
        BootRuns::Server => {
            *inner.runs.borrow_mut() = Runs::Server(None);
            let inner = inner.clone();
            Box::pin(async move {
                let (module, capabilities) = open_page(&inner, &info, stream).await?;
                Ok((module, setup(capabilities, info)))
            })
        }
    }
}

/// What the page before left this one, taken away: `None` when there was none, or when it left it
/// for another address (something else was loaded in its place).
fn take_handover(inner: &Inner) -> Option<Handover> {
    let text = inner.platform.take_kept()?;
    match Handover::read(&text) {
        Ok(left) => (left.address == inner.platform.address()).then_some(left),
        Err(e) => {
            let line = format!("what the page before left is not used: {e}");
            inner.platform.log(&line);
            None
        }
    }
}

/// Leaves word for the page that is loaded again in this one's place: that its server was `gone`,
/// if it was, where this one is scrolled to, and what the user entered here. `false` when that
/// cannot be kept: then this page must not go. What they only opened or closed, and where they
/// were, is no reason for it to stay.
fn keep_entered(inner: &Inner, gone: bool) -> bool {
    let side = user_side(inner);
    let entered = side.as_ref().and_then(|(tree, c)| c.entered(tree));
    let places = side.as_ref().map(|(tree, _)| {
        let lists = inner.lists.borrow();
        lists.places(tree, &**inner.mount.borrow())
    });
    let places = places.unwrap_or_default();
    if !gone && entered.is_none() && places.is_empty() {
        return true;
    }
    let left = Handover {
        address: inner.platform.address(),
        gone,
        places,
        entered,
    };
    let kept = left.write().is_some_and(|text| inner.platform.keep(&text));
    kept || (!gone && !side.is_some_and(|(_, c)| c.has_entries()))
}

/// The page and the user's side of its controls, with the text an input method holds
/// uncommitted: it is on the screen, and there will be no other time to take it.
fn user_side(inner: &Inner) -> Option<(Rc<Tree>, Controls)> {
    let driver = inner.driver.borrow();
    let frame = inner.frame.borrow();
    let (tree, mut controls) = match (&*driver, &*frame) {
        (Some(d), _) => (d.tree(), d.controls()),
        (None, Some((tree, controls))) => (Rc::new(tree.clone()), controls.clone()),
        (None, None) => return None,
    };
    if let Focus::Composing(node) = controls.focus()
        && let Some(kind) = tree.get(node).and_then(|n| ControlKind::of(n.kind()))
        && let Some(ControlValue::Text(text)) = inner.mount.borrow().value(node, kind)
    {
        for action in [
            Action::Compose {
                node,
                active: false,
            },
            Action::Edit { node, text },
        ] {
            let _ = controls.act(&tree, action, &Limits::DEFAULT);
        }
    }
    Some((tree, controls))
}

/// Puts what the user had entered in the page before into the first frame of a page whose HTML
/// has none, as soon as its guest drew it.
async fn place_in_first_frame(inner: &Inner, driver: &GuestDriver) {
    let entered = match inner.state.borrow().again().map(|a| &a.entered) {
        Some(Entered::Waits(entered)) => entered.clone(),
        _ => return,
    };
    driver.start().await;
    let made = place(&entered, &driver.tree());
    let now: Vec<NodeId> = made.moved.iter().map(|(_, now)| *now).collect();
    let left = if driver.carry_over(made.controls) {
        inner.sync.borrow_mut().extend(now);
        show_disclosures(inner, &driver.tree(), &driver.controls());
        made.left
    } else {
        place(&entered, &Tree::new()).left
    };
    inner.apply(ShellEvent::Place(left));
    hand_over(inner, driver);
}

/// What became of something the user did: whether the page took it. What its rules refuse is a line
/// in the console, and a notice of the page when nothing else in it would show why ([`refusal`]),
/// until it takes something.
fn told(inner: &Inner, outcome: Result<bool, ControlError>) -> bool {
    let (taken, event) = match outcome {
        Ok(taken) => (taken, taken.then_some(ShellEvent::Take)),
        Err(e) => {
            let line = format!("the page did not take that: {e}");
            inner.platform.log(&line);
            (false, refusal(&e).map(ShellEvent::Refuse))
        }
    };
    if event.is_some_and(|e| inner.apply(e) == Moved::Yes) {
        say(inner);
    }
    taken
}

/// What the page says of a refusal: one for a size. The others the page shows (a control that is
/// disabled, busy or read-only), or the user can do nothing about (what they acted on is gone).
fn refusal(error: &ControlError) -> Option<String> {
    match error {
        ControlError::SubmitTooLarge { .. } => Some(format!("This form was not sent: {error}.")),
        ControlError::TooManyChars { .. } | ControlError::TooLong { .. } => {
            Some(format!("That text was not taken: {error}."))
        }
        ControlError::NoSuchNode(_)
        | ControlError::WrongKind(_)
        | ControlError::Disabled(_)
        | ControlError::ReadOnly(_)
        | ControlError::Pending(_)
        | ControlError::NotFocusable(_)
        | ControlError::NotFocused(_)
        | ControlError::LineBreak(_)
        | ControlError::NoSuchOption(_)
        | ControlError::NoForm(_)
        | ControlError::TooManyEdits(_)
        | ControlError::Inert(_)
        | ControlError::MustAnswer(_)
        | ControlError::NotOpen(_)
        | ControlError::NoAnchor(_)
        | ControlError::TooManyOpen(_)
        | ControlError::NotRunning(_) => None,
    }
}

/// Opens the page on the server that runs it: asks for its frame stream (`stream`, when it was
/// asked for already), which makes its instance there and names it, and keeps it
/// ([`Runs::Server`]). The capabilities are the stream's: it, not the HTML, is the page that runs.
async fn open_page(
    inner: &Inner,
    info: &GuestPageInfo,
    stream: Option<StreamAnswer>,
) -> Result<(Rc<dyn GuestModule>, CapabilityMask), StopReason> {
    let link = inner.platform.server();
    let ask = || inner.platform.open_page(&info.path, stream_headers());
    let answer = stream.unwrap_or_else(ask);
    let opened = open(
        &*link,
        answer,
        link.after(ANSWER_TIME),
        &FrameLimits::DEFAULT,
    )
    .await?;
    let limits = ServerPageLimits::of(&GuestLimits::DEFAULT);
    let page = RemotePage::new(link, opened.start, limits);
    // The server has an instance from here on, so it is told of one nobody will drive.
    if inner.state.borrow().is_final() {
        page.leave();
        return Err(StopReason::Ended);
    }
    if opened.route != info.route {
        page.leave();
        return Err(StopReason::ServerSilent(
            "it answers with another page; load this one again".into(),
        ));
    }
    let module = page.module();
    *inner.runs.borrow_mut() = Runs::Server(Some(page));
    Ok((module, opened.capabilities))
}

/// The control whose live state an action changed in the DOM before it got here: a text the
/// user typed, a box they flipped, an option they chose.
fn changed_node(action: &Action) -> Option<NodeId> {
    match action {
        Action::Edit { node, .. } | Action::Toggle(node) | Action::Choose { node, .. } => {
            Some(*node)
        }
        _ => None,
    }
}

/// The node that takes the focus for an element of node `node`: a radio choice's is its
/// group's.
fn focus_node(tree: &Tree, node: NodeId) -> NodeId {
    let Some(n) = tree.get(node) else { return node };
    match (n.kind(), n.parent()) {
        (NodeKind::Known(rweb_view::Element::Option), Some(group)) => group,
        _ => node,
    }
}

/// The frame shown before the guest runs, and the user's side of its controls: what the DOM
/// holds when the shell takes it over (`adopted`: the server's elements, which the user may
/// have typed into, toggled, chosen in or focused before the shell started), as edits nothing
/// was told of yet ([`Controls::waiting`]). What the user had `entered` in the page before this one
/// comes first, where it has a place ([`place`]); what they did in this one since is newer, and
/// wins. Third, what of it is in no control.
fn frame_controls(
    frame: &Tree,
    adopted: bool,
    mount: &dyn Mount,
    entered: Option<&[u8]>,
) -> (Tree, Controls, Vec<Left>) {
    let mut tree = Tree::new();
    let mut own = Controls::waiting();
    let snapshot = frame.snapshot();
    let read = own.apply(&mut tree, BatchKind::Snapshot, &snapshot, &Limits::DEFAULT);
    let nothing = |controls| Restarted {
        controls,
        moved: Vec::new(),
        left: Vec::new(),
    };
    let made = entered.map(|entered| place(entered, &tree));
    if read.is_err() {
        let left = made.map(|made| made.left).unwrap_or_default();
        return (Tree::new(), Controls::waiting(), left);
    }
    let Restarted {
        mut controls,
        moved,
        mut left,
    } = made.unwrap_or_else(|| nothing(own.clone()));
    if !adopted {
        return (tree, controls, left);
    }
    let found: Vec<(NodeId, ControlKind)> = tree
        .walk()
        .filter_map(|(id, n, _)| ControlKind::of(n.kind()).map(|k| (id, k)))
        .collect();
    for (id, kind) in found {
        let shown = controls.shown(&tree, id);
        let (Some(live), Some(shown)) = (mount.value(id, kind), shown) else {
            continue;
        };
        // An element that shows what the server wrote was not touched.
        if live == shown || Some(&live) == own.shown(&tree, id).as_ref() {
            continue;
        }
        let action = match live {
            ControlValue::Text(text) => Action::Edit { node: id, text },
            ControlValue::Checked(_) => Action::Toggle(id),
            ControlValue::Chosen(Some(value)) => Action::Choose { node: id, value },
            ControlValue::Chosen(None) => continue,
        };
        // What the page's rules refuse stays as it was.
        let taken = controls.act(&tree, action, &Limits::DEFAULT).is_ok();
        if taken && moved.iter().any(|(_, now)| *now == id) {
            let props = tree.get(id).map(|n| n.props());
            let label = props.and_then(|p| p.name().or(p.key()));
            left.push(Left {
                label: label.map(str::to_owned),
                value: shown,
            });
        }
    }
    if let Some(focused) = mount.focused() {
        let node = focus_node(&tree, focused);
        let _ = controls.act(&tree, Action::Focus(node), &Limits::DEFAULT);
    }
    (tree, controls, left)
}

/// Runs the guest while `driving`, until it has nothing to do: settles it, handing it the clicks
/// the takeover delivered as soon as the driver is free; then carries out what it left (a stop, a
/// stale answer, a navigation) and shows its notice. A page that watches something on its server
/// may draw by itself any time, so its loop goes on, listening; what the user does ends the wait,
/// and so does a timer that comes. What waits for its time meanwhile (a timer the guest just
/// started, above all) has its clock ([`in_time`]); while something does, this goes on, and runs
/// the guest again when its time comes.
async fn drive(inner: &Rc<Inner>, driver: &Rc<GuestDriver>, mut driving: Option<Driving>) {
    let mut clock: Option<LocalFuture<()>> = None;
    loop {
        // It may have gone elsewhere while its clock ran.
        if inner.state.borrow().is_final() {
            return;
        }
        while driving.is_some() {
            beside_clock(inner, driver, &mut clock, driver.settle()).await;
            hand_over(inner, driver);
            after(inner, driver);
            if inner.state.borrow().is_final() {
                return;
            }
            if driver.has_work() {
                continue;
            }
            if driver.watches() {
                beside_clock(inner, driver, &mut clock, driver.listen()).await;
            } else {
                driving = None;
            }
        }
        let Some(running) = clock.take().or_else(|| in_time(inner, driver)) else {
            return;
        };
        running.await;
        if driver.has_work() {
            driving = Driving::begin(inner);
        }
    }
}

/// Awaits `work` of the driver, a turn of it at a time ([`in_turns`]), with the page's `clock`
/// running beside it, handing the guest what waits for it as soon as the driver is free.
async fn beside_clock(
    inner: &Rc<Inner>,
    driver: &Rc<GuestDriver>,
    clock: &mut Option<LocalFuture<()>>,
    work: impl Future<Output = ()>,
) {
    let mut work = std::pin::pin!(in_turns(&*inner.platform, work));
    std::future::poll_fn(|cx| {
        let polled = work.as_mut().poll(cx);
        hand_over(inner, driver);
        if clock.is_none() {
            *clock = in_time(inner, driver);
        }
        if let Some(running) = clock
            && running.as_mut().poll(cx).is_ready()
        {
            *clock = None;
        }
        polled
    })
    .await;
}

/// The page's clock: the work that hands the page what waits for its time once it is due (the
/// report of a text input after its quiet time, a timer of the page:
/// [`GuestDriver::next_due`]), for as long as something does. `None` when nothing waits, or when
/// the clock runs already: then it looks again, since something may be due sooner. There is one
/// clock, and the driver alone says what is due.
fn in_time(inner: &Rc<Inner>, driver: &Rc<GuestDriver>) -> Option<LocalFuture<()>> {
    if inner.timing.get() {
        let sooner = inner.sooner.borrow_mut().take();
        if let Some(waker) = sooner {
            waker.wake();
        }
        return None;
    }
    driver.next_due()?;
    let guard = Timing(inner.clone());
    inner.timing.set(true);
    let (inner, driver) = (inner.clone(), driver.clone());
    Some(Box::pin(async move {
        while let Some(left) = driver.next_due().filter(|left| !left.is_zero()) {
            let Some(mut passed) = inner.platform.server().after(left) else {
                return;
            };
            let mut looked = false;
            std::future::poll_fn(|cx| {
                // Woken for something sooner: the time left is asked for again.
                if std::mem::replace(&mut looked, true) && inner.sooner.borrow().is_none() {
                    return Poll::Ready(());
                }
                *inner.sooner.borrow_mut() = Some(cx.waker().clone());
                passed.as_mut().poll(cx)
            })
            .await;
        }
        // What waits from here on has a clock of its own.
        drop(guard);
        driver.tick();
    }))
}

/// [`in_time`], then the work that runs the guest for what was due.
fn on_time(inner: &Rc<Inner>, driver: &Rc<GuestDriver>) -> Option<LocalFuture<()>> {
    let clock = in_time(inner, driver)?;
    let (inner, driver) = (inner.clone(), driver.clone());
    Some(Box::pin(async move {
        clock.await;
        let driving = driver.has_work().then(|| Driving::begin(&inner)).flatten();
        drive(&inner, &driver, driving).await;
    }))
}

/// `a` and `b`, each going on as it can, to the end of both.
fn both(a: LocalFuture<()>, b: LocalFuture<()>) -> LocalFuture<()> {
    let mut left = [Some(a), Some(b)];
    Box::pin(std::future::poll_fn(move |cx| {
        for work in &mut left {
            if work
                .as_mut()
                .is_some_and(|w| w.as_mut().poll(cx).is_ready())
            {
                *work = None;
            }
        }
        match left {
            [None, None] => Poll::Ready(()),
            _ => Poll::Pending,
        }
    }))
}

/// Hands the guest the clicks the takeover delivered, and sets the live state of the controls
/// the guest's batches touched to what they show, whether a write was theirs or came too late;
/// never a focused text input's: what the user is typing there stays theirs.
fn hand_over(inner: &Inner, driver: &GuestDriver) {
    let clicks = std::mem::take(&mut *inner.deliver.borrow_mut());
    for node in clicks {
        told(inner, driver.late_click(node));
    }
    if inner.rebuilt.replace(false)
        && let Some(node) = driver.focus().node()
    {
        // The elements were built again: the one that had the focus is gone, unless the shell gave
        // it to the new one, in what is open.
        let has_it = inner.mount.borrow().focused();
        if has_it.map(|n| focus_node(&driver.tree(), n)) != Some(node) {
            let _ = driver.act(Action::Blur);
        }
    }
    let sync = std::mem::take(&mut *inner.sync.borrow_mut());
    let focused = driver.focus().node();
    let tree = driver.tree();
    let mut mount = inner.mount.borrow_mut();
    for node in sync {
        let text = tree
            .get(node)
            .and_then(|n| ControlKind::of(n.kind()))
            .is_some_and(ControlKind::is_text);
        if text && Some(node) == focused {
            continue;
        }
        if let Some(v) = driver.shown(node) {
            mount.set_value(node, &v);
        }
    }
}

/// `a` and `b`, if there are any.
fn work_of(a: Option<LocalFuture<()>>, b: Option<LocalFuture<()>>) -> Option<LocalFuture<()>> {
    match (a, b) {
        (Some(a), Some(b)) => Some(both(a, b)),
        (a, b) => a.or(b),
    }
}

/// Calls `f` with the mount; what the browser says of the focus meanwhile is not the user's doing.
fn placing<R>(inner: &Inner, f: impl FnOnce(&mut dyn Mount) -> R) -> R {
    inner.placing.set(true);
    let done = f(&mut **inner.mount.borrow_mut());
    inner.placing.set(false);
    done
}

/// [`replay`]s a batch on the mount. An element that goes takes the focus with it, which the
/// controls know of the node.
fn replayed(inner: &Inner, tree: &Tree, applied: &Applied, whole: bool) -> Vec<NodeId> {
    placing(inner, |mount| replay(mount, tree, applied, whole))
}

/// Sets on the mount what each disclosure of `tree`, the page shown, says and hides, as `controls`
/// have it, and shows again what none toggles any more. All of them each time: an element built
/// again has nothing of it. Returns what is hidden.
fn disclose(inner: &Inner, tree: &Tree, controls: &Controls) -> BTreeSet<NodeId> {
    let mut mount = inner.mount.borrow_mut();
    let hidden = controls.hidden(tree);
    let now: BTreeSet<NodeId> = tree.toggles().map(|(_, target)| target).collect();
    for gone in inner
        .disclosed
        .replace(now)
        .difference(&*inner.disclosed.borrow())
    {
        if tree.get(*gone).is_some() {
            mount.clear_disclosed(*gone);
        }
    }
    for (node, target) in tree.toggles() {
        let over = tree.get(target).and_then(|n| OverlayKind::of(n.kind()));
        mount.set_disclosed(node, target, !hidden.contains(&target), over);
    }
    hidden
}

/// Shows over the page what is open of `tree`'s dialogs, popovers and menus ([`Overlays::sync`]).
fn show_overlays(inner: &Inner, tree: &Tree, controls: &Controls) {
    let overlays = &mut *inner.overlays.borrow_mut();
    placing(inner, |mount| overlays.sync(tree, controls, mount));
}

/// Shows what the disclosures of `tree`, the page shown, open and hide, when no batch came. What
/// shows of the long lists may be other rows, and their room is left before what is over the page
/// is shown, as after a batch ([`Host::drawn`]).
fn show_disclosures(inner: &Inner, tree: &Tree, controls: &Controls) {
    let mut lists = inner.lists.borrow_mut();
    lists.before(&**inner.mount.borrow());
    let hidden = disclose(inner, tree, controls);
    lists.hide(tree, &hidden, &mut **inner.mount.borrow_mut());
    show_overlays(inner, tree, controls);
}

/// What a settled guest leaves to the shell: nothing, once the page is over (it was left while
/// an answer was on its way).
fn after(inner: &Inner, driver: &GuestDriver) {
    if inner.state.borrow().is_final() {
        return;
    }
    if let Some(reason) = driver.state().stopped() {
        if *reason == StopReason::ServerGone && restart(inner) {
            return;
        }
        if inner.apply(ShellEvent::Stop(reason.clone())) == Moved::Yes {
            let mut lists = inner.lists.borrow_mut();
            lists.stop(&driver.tree(), &mut **inner.mount.borrow_mut());
            show_over(inner);
        }
        return;
    }
    let stale = driver.stale_answers();
    if stale > inner.stale_seen.get() {
        inner.stale_seen.set(stale);
        let module = match &*inner.runs.borrow() {
            Runs::Guest(module) => Some(*module),
            Runs::Unknown | Runs::Server(_) => None,
        };
        let key = rweb_host::guest::reload_mark(module);
        let first = inner.platform.mark_once(&key) && keep_entered(inner, false);
        match rweb_host::guest::stale_step(first) {
            StaleStep::Reload => {
                if inner.apply(ShellEvent::Reload) == Moved::Yes {
                    inner.platform.reload();
                }
                return;
            }
            StaleStep::Outdated => inner.outdated.set(true),
        }
    }
    if let Some(target) = inner.effects.borrow_mut().navigate.take()
        && inner.apply(ShellEvent::Leave(target.clone())) == Moved::Yes
    {
        inner.platform.navigate(&target);
        return;
    }
    say(inner);
}

/// Shows what the page has to say while it runs: what is wrong with it, why it did not take what
/// the user just did, and what it has no place for of the page before. None of them hides another.
fn say(inner: &Inner) {
    let driver = inner.driver.borrow();
    let banner = driver.as_ref().and_then(|d| d.banner());
    let outdated = inner.outdated.get().then(|| OUTDATED.to_owned());
    let state = inner.state.borrow();
    let refused = match &*state {
        ShellState::Running(r) => r.refused.clone(),
        _ => None,
    };
    let again = state.again().and_then(Again::notice);
    let said: Vec<String> = [banner.or(outdated), refused, again]
        .into_iter()
        .flatten()
        .collect();
    inner.notice((!said.is_empty()).then(|| said.join(" ")).as_deref());
}

/// The server that runs the page no longer has it: the page is loaded again, once per
/// navigation (`false` when it was already, or cannot be: in a browser that keeps nothing, a
/// second time could not be told from the first, and what the user entered would be lost).
fn restart(inner: &Inner) -> bool {
    let again = inner.state.borrow().again().is_some_and(|a| a.gone);
    let first = !again && keep_entered(inner, true);
    match rweb_host::guest::stale_step(first) {
        StaleStep::Reload => {
            if inner.apply(ShellEvent::Reload) == Moved::Yes {
                inner.platform.reload();
            }
            true
        }
        StaleStep::Outdated => false,
    }
}

/// The notice of a page whose server function calls are answered `stale` after it was loaded
/// again once (the rule and its words are the host core's, shared with the browser).
pub const OUTDATED: &str = rweb_host::guest::OUTDATED;

/// The notices of a page that was loaded again because the server that runs it no longer had it,
/// and that of one its server did not have then either (the host core's words, too).
pub use rweb_host::guest::{NOT_LIVE, STARTED_AGAIN};

/// Why a page whose server no longer had it is not loaded again: it would lose what was entered.
const NOT_KEPT: &str = "this browser cannot keep what you entered";

/// The notice of a page that has to be loaded again after it was left ([`ShellState::Unkept`]).
pub const UNKEPT: &str = "This page responds to input only once it is loaded again, and this \
                          browser cannot keep what you entered in it. It is still shown; copy it \
                          before you load the page again.";

/// `reason` as the end of a sentence. What a server refuses is told in the page's own words, which
/// may end one already.
fn sentence(reason: &StopReason) -> String {
    let mut text = reason.to_string();
    if !text.ends_with(['.', '!', '?', '…']) {
        text.push('.');
    }
    text
}

/// Shows the notice of a page nothing runs any more, with what it has no place for of the page
/// before.
fn show_over(inner: &Inner) {
    let state = inner.state.borrow();
    let text = match &*state {
        ShellState::Unkept => UNKEPT.to_owned(),
        // It would have been loaded again, but for what the user entered.
        ShellState::Stopped(s)
            if s.reason == StopReason::ServerGone
                && !s.again.as_ref().is_some_and(|a| a.gone)
                && user_side(inner).is_some_and(|(_, c)| c.has_entries()) =>
        {
            not_started_again(NOT_KEPT)
        }
        ShellState::Stopped(s) if s.reason == StopReason::ServerGone => NOT_LIVE.to_owned(),
        ShellState::Stopped(s) if s.took_over => {
            format!("This page stopped: {}", sentence(&s.reason))
        }
        ShellState::Stopped(s) => format!(
            "This page could not start: {} It is shown as the server sent it.",
            sentence(&s.reason)
        ),
        _ => return,
    };
    inner.platform.log(&text);
    let lost = state.again().and_then(Again::lost);
    let said: Vec<String> = [Some(text), lost].into_iter().flatten().collect();
    inner.notice(Some(&said.join(" ")));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(n: u32) -> NodeId {
        NodeId::new(n).unwrap()
    }

    fn waiting(frame: &[u8]) -> ShellState {
        let mut s = ShellState::Idle;
        assert_eq!(
            s.apply(ShellEvent::Wait {
                frame: Some(frame.to_vec()),
                adopted: true,
                again: None,
            }),
            Moved::Yes
        );
        s
    }

    #[test]
    fn clicks_wait_up_to_the_bound_then_are_counted() {
        let mut s = waiting(b"f");
        for i in 0..MAX_QUEUED_CLICKS + 3 {
            assert_eq!(s.apply(ShellEvent::Click(node(i as u32 + 1))), Moved::Yes);
        }
        match &s {
            ShellState::Waiting(w) => {
                assert_eq!(w.clicks.len(), MAX_QUEUED_CLICKS);
                assert_eq!(w.dropped, 3);
                assert_eq!(w.clicks.front(), Some(&node(1)));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn clicks_the_loader_dropped_count_with_the_shell_s() {
        let mut s = waiting(b"f");
        assert_eq!(s.apply(ShellEvent::DroppedEarly(5)), Moved::Yes);
        s.apply(ShellEvent::Click(node(4)));
        s.apply(ShellEvent::FirstSnapshot(b"f".to_vec()));
        assert_eq!(
            s,
            ShellState::Running(Running::new(Takeover::Matched {
                delivered: 1,
                dropped: 5
            }))
        );
        let mut s = waiting(b"f");
        s.apply(ShellEvent::DroppedEarly(5));
        s.apply(ShellEvent::Click(node(4)));
        s.apply(ShellEvent::FirstSnapshot(b"g".to_vec()));
        assert_eq!(
            s,
            ShellState::Running(Running::new(Takeover::Replaced { dropped: 6 }))
        );
    }

    #[test]
    fn the_same_first_frame_hands_the_waiting_clicks_over_once() {
        let mut s = waiting(b"f");
        s.apply(ShellEvent::Click(node(4)));
        s.apply(ShellEvent::Click(node(6)));
        assert_eq!(
            s.apply(ShellEvent::FirstSnapshot(b"f".to_vec())),
            Moved::Deliver(vec![node(4), node(6)])
        );
        assert_eq!(
            s,
            ShellState::Running(Running::new(Takeover::Matched {
                delivered: 2,
                dropped: 0
            }))
        );
        // A second snapshot is no takeover: nothing is delivered again.
        assert_eq!(s.apply(ShellEvent::FirstSnapshot(b"f".to_vec())), Moved::No);
        // Later clicks go straight to the guest.
        assert_eq!(s.apply(ShellEvent::Click(node(4))), Moved::Forward(node(4)));
    }

    #[test]
    fn a_different_first_frame_drops_the_waiting_clicks_and_counts_them() {
        let mut s = waiting(b"f");
        s.apply(ShellEvent::Click(node(4)));
        assert_eq!(
            s.apply(ShellEvent::FirstSnapshot(b"g".to_vec())),
            Moved::Yes
        );
        assert_eq!(
            s,
            ShellState::Running(Running::new(Takeover::Replaced { dropped: 1 }))
        );
        // A page without a frame never matches.
        let mut s = ShellState::Idle;
        s.apply(ShellEvent::Wait {
            frame: None,
            adopted: false,
            again: None,
        });
        assert_eq!(s.apply(ShellEvent::FirstSnapshot(Vec::new())), Moved::Yes);
        assert_eq!(
            s,
            ShellState::Running(Running::new(Takeover::Replaced { dropped: 0 }))
        );
    }

    #[test]
    fn a_stop_before_the_takeover_keeps_the_server_s_page_and_counts_the_clicks() {
        let mut s = waiting(b"f");
        s.apply(ShellEvent::Click(node(4)));
        assert_eq!(s.apply(ShellEvent::Stop(StopReason::Budget)), Moved::Yes);
        assert_eq!(
            s,
            ShellState::Stopped(Stopped {
                reason: StopReason::Budget,
                took_over: false,
                dropped: 1,
                again: None,
            })
        );
        let mut s = waiting(b"f");
        s.apply(ShellEvent::FirstSnapshot(b"f".to_vec()));
        s.apply(ShellEvent::Stop(StopReason::Memory));
        assert_eq!(
            s,
            ShellState::Stopped(Stopped {
                reason: StopReason::Memory,
                took_over: true,
                dropped: 0,
                again: None,
            })
        );
    }

    #[test]
    fn what_there_is_of_the_page_before_goes_from_state_to_state_and_is_placed_once() {
        let again = |entered| Again {
            gone: true,
            entered,
        };
        let mut s = ShellState::Idle;
        s.apply(ShellEvent::Wait {
            frame: None,
            adopted: false,
            again: Some(again(Entered::Waits(vec![1]))),
        });
        s.apply(ShellEvent::FirstSnapshot(Vec::new()));
        assert_eq!(s.again(), Some(&again(Entered::Waits(vec![1]))));
        let left = vec![Left {
            label: None,
            value: ControlValue::Checked(true),
        }];
        assert_eq!(s.apply(ShellEvent::Place(left.clone())), Moved::Yes);
        assert_eq!(s.apply(ShellEvent::Place(Vec::new())), Moved::No);
        let placed = again(Entered::Placed(left));
        assert_eq!(s.again(), Some(&placed));
        s.apply(ShellEvent::Stop(StopReason::Memory));
        assert_eq!(s.again(), Some(&placed));
    }

    #[test]
    fn a_refusal_is_said_until_the_page_takes_something() {
        let mut s = waiting(b"f");
        let refuse = |why: &str| ShellEvent::Refuse(why.into());
        assert_eq!(s.apply(refuse("early")), Moved::No, "nothing runs yet");
        s.apply(ShellEvent::FirstSnapshot(b"f".to_vec()));
        assert_eq!(s.apply(ShellEvent::Take), Moved::No, "nothing to end");
        let refused = |s: &ShellState| match s {
            ShellState::Running(r) => r.refused.clone(),
            other => panic!("{other:?}"),
        };
        for why in ["one", "another"] {
            assert_eq!(s.apply(refuse(why)), Moved::Yes);
            assert_eq!(refused(&s).as_deref(), Some(why));
        }
        assert_eq!(s.apply(ShellEvent::Take), Moved::Yes);
        assert_eq!(refused(&s), None);
    }

    #[test]
    fn final_states_take_no_event() {
        let events = || {
            vec![
                ShellEvent::Keep(Kept::NoBootData),
                ShellEvent::Wait {
                    frame: None,
                    adopted: false,
                    again: None,
                },
                ShellEvent::Place(Vec::new()),
                ShellEvent::Refuse("too long".into()),
                ShellEvent::Take,
                ShellEvent::Click(node(1)),
                ShellEvent::DroppedEarly(2),
                ShellEvent::FirstSnapshot(Vec::new()),
                ShellEvent::Stop(StopReason::Budget),
                ShellEvent::Reload,
                ShellEvent::Leave("/x".into()),
                ShellEvent::Hide,
            ]
        };
        let mut finals = vec![
            ShellState::Reloading,
            ShellState::Unkept,
            ShellState::Leaving("/y".into()),
            ShellState::Left,
        ];
        let mut kept = ShellState::Idle;
        kept.apply(ShellEvent::Keep(Kept::NoBootData));
        finals.push(kept);
        let mut stopped = waiting(b"f");
        stopped.apply(ShellEvent::Stop(StopReason::Ended));
        finals.push(stopped);
        let mut reloading = waiting(b"f");
        reloading.apply(ShellEvent::Reload);
        assert_eq!(reloading, ShellState::Reloading);
        let mut leaving = waiting(b"f");
        leaving.apply(ShellEvent::FirstSnapshot(b"f".to_vec()));
        leaving.apply(ShellEvent::Leave("/z".into()));
        assert_eq!(leaving, ShellState::Leaving("/z".into()));
        for state in finals {
            assert!(state.is_final(), "{state:?}");
            for e in events() {
                let mut s = state.clone();
                assert_eq!(s.apply(e.clone()), Moved::No, "{state:?} {e:?}");
                assert_eq!(s, state);
            }
        }
        // Shown again, a page that was left is loaded again when what was entered in it is kept,
        // and stays otherwise; nothing else is.
        let kept = |kept| ShellEvent::Return { kept };
        for left in [
            ShellState::Left,
            ShellState::Leaving("/y".into()),
            ShellState::Reloading,
        ] {
            let mut s = left.clone();
            assert_eq!(s.apply(kept(true)), Moved::Yes);
            assert_eq!(s, ShellState::Reloading);
            let mut s = left;
            assert_eq!(s.apply(kept(false)), Moved::Yes);
            assert_eq!(s, ShellState::Unkept);
            assert_eq!(s.apply(kept(true)), Moved::No);
        }
        let mut html = ShellState::Idle;
        html.apply(ShellEvent::Keep(Kept::NoBootData));
        let mut running = waiting(b"f");
        running.apply(ShellEvent::FirstSnapshot(b"f".to_vec()));
        for state in [ShellState::Idle, html, waiting(b"f"), running.clone()] {
            let mut s = state.clone();
            assert_eq!(s.apply(kept(true)), Moved::No, "{state:?}");
            assert_eq!(s, state);
        }
        for mut s in [waiting(b"f"), running] {
            assert_eq!(s.apply(ShellEvent::Hide), Moved::Yes);
            assert_eq!(s, ShellState::Left);
        }
        // Idle takes only the start of a boot.
        let mut s = ShellState::Idle;
        assert_eq!(s.apply(ShellEvent::Click(node(1))), Moved::No);
        assert_eq!(s.apply(ShellEvent::Stop(StopReason::Budget)), Moved::No);
        assert_eq!(s, ShellState::Idle);
    }
}
