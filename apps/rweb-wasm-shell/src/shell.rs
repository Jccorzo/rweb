//! The shell: takes over a page the server wrote and runs its guest on it.
//!
//! The shell's life is one value, [`ShellState`], and [`ShellState::apply`] is the one place it
//! moves:
//!
//! ```text
//! Idle ──► Kept                       no boot data, or boot data that is not valid: the
//!   │                                 server's HTML stays the page
//!   ▼
//! Waiting ──► Running ──► Stopped     the frame taken over; clicks wait (at most
//!   │            │  │                 MAX_QUEUED_CLICKS) until the guest's first snapshot
//!   │            │  ├──► Reloading    a server function answered `stale`: loaded again, once
//!   │            │  └──► Leaving      the guest asked to navigate: a full page load
//!   └────────────┴──► Stopped         the guest stopped (or never compiled): its last frame,
//!                                     or the server's HTML, stays, with a notice
//! ```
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
//! takeover is a click on the form's submitting button, and waits as clicks do. The shell never
//! moves the focus.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::future::Future;
use std::rc::{Rc, Weak};

use rweb_host::guest::{
    Begun, GuestDriver, GuestHost, GuestLimits, GuestModule, GuestPageInfo, GuestSetup, ModuleHash,
    StaleStep, StopReason,
};
use rweb_host::{LocalFuture, PageId};
use rweb_protocol::Capability;
use rweb_view::control::submitter;
use rweb_view::guest::{Logs, Request, log};
use rweb_view::{
    Action, Applied, BatchKind, ControlKind, ControlValue, Controls, Limits, NodeId, NodeKind, Tree,
};

use crate::boot::{BootData, BootError};
use crate::commands::{self, Effects, MAX_RESPONSE_BYTES, Store};
use crate::dom::replay;
use crate::mount::Mount;
use crate::platform::Platform;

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
    Running(Takeover),
    /// The guest stopped (final).
    Stopped(Stopped),
    /// The page is being loaded again (final).
    Reloading,
    /// The page is being left for another (final).
    Leaving(String),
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
    },
    /// The user clicked node `node`.
    Click(NodeId),
    /// This many clicks were dropped before the shell started (over the loader's bound).
    DroppedEarly(usize),
    /// The guest drew its first snapshot, which encodes as `snapshot`.
    FirstSnapshot(Vec<u8>),
    /// The guest stopped.
    Stop(StopReason),
    /// The page is loaded again.
    Reload,
    /// The page is left for `target`.
    Leave(String),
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
    /// Whether no event moves it any more.
    pub fn is_final(&self) -> bool {
        matches!(
            self,
            Self::Kept(_) | Self::Stopped(_) | Self::Reloading | Self::Leaving(_)
        )
    }

    /// The one mover.
    pub fn apply(&mut self, event: ShellEvent) -> Moved {
        let state = std::mem::replace(self, Self::Idle);
        let (next, moved) = match (state, event) {
            (Self::Idle, ShellEvent::Keep(k)) => (Self::Kept(k), Moved::Yes),
            (Self::Idle, ShellEvent::Wait { frame, adopted }) => (
                Self::Waiting(Waiting {
                    frame,
                    adopted,
                    clicks: VecDeque::new(),
                    dropped: 0,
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
            (Self::Running(t), ShellEvent::Click(node)) => (Self::Running(t), Moved::Forward(node)),
            (Self::Waiting(w), ShellEvent::FirstSnapshot(snapshot)) => {
                if w.frame.as_deref() == Some(snapshot.as_slice()) {
                    let clicks: Vec<NodeId> = w.clicks.into_iter().collect();
                    (
                        Self::Running(Takeover::Matched {
                            delivered: clicks.len(),
                            dropped: w.dropped,
                        }),
                        Moved::Deliver(clicks),
                    )
                } else {
                    (
                        Self::Running(Takeover::Replaced {
                            dropped: w.clicks.len() + w.dropped,
                        }),
                        Moved::Yes,
                    )
                }
            }
            (Self::Waiting(w), ShellEvent::Stop(reason)) => (
                Self::Stopped(Stopped {
                    reason,
                    took_over: false,
                    dropped: w.clicks.len() + w.dropped,
                }),
                Moved::Yes,
            ),
            (Self::Running(_), ShellEvent::Stop(reason)) => (
                Self::Stopped(Stopped {
                    reason,
                    took_over: true,
                    dropped: 0,
                }),
                Moved::Yes,
            ),
            (Self::Waiting(_) | Self::Running(_), ShellEvent::Reload) => {
                (Self::Reloading, Moved::Yes)
            }
            (Self::Waiting(_) | Self::Running(_), ShellEvent::Leave(target)) => {
                (Self::Leaving(target), Moved::Yes)
            }
            (state, _) => (state, Moved::No),
        };
        *self = next;
        moved
    }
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
    module: Cell<Option<ModuleHash>>,
    /// The `stale` answers already acted on.
    stale_seen: Cell<u32>,
    /// A `stale` answer came after the page was loaded again once: say so until it goes.
    outdated: Cell<bool>,
    /// A drive loop runs (or was handed out to run).
    driving: Cell<bool>,
    /// The frame shown before the driver exists, and the user's side of its controls; handed
    /// to the driver when it is made.
    frame: RefCell<Option<(Tree, Controls)>>,
    /// Controls a batch touched (all of them when the page was built again): their elements'
    /// live state is set to what they show ([`Controls::shown`]) once the driver is free.
    sync: RefCell<Vec<NodeId>>,
    /// The page's elements were built again: the focus they had is gone.
    rebuilt: Cell<bool>,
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

    fn drawn(&self, tree: &Tree, applied: &Applied, kind: BatchKind) {
        let Some(inner) = self.0.upgrade() else {
            return;
        };
        let waiting = matches!(*inner.state.borrow(), ShellState::Waiting(_));
        let synced = if waiting && kind == BatchKind::Snapshot {
            let synced = match inner.apply(ShellEvent::FirstSnapshot(tree.snapshot())) {
                Moved::Deliver(clicks) => {
                    inner.deliver.borrow_mut().extend(clicks);
                    Vec::new()
                }
                _ => {
                    inner.rebuilt.set(true);
                    replay(&mut **inner.mount.borrow_mut(), tree, applied, true)
                }
            };
            inner.platform.interactive();
            synced
        } else if matches!(*inner.state.borrow(), ShellState::Running(_)) {
            let snapshot = kind == BatchKind::Snapshot;
            if snapshot {
                inner.rebuilt.set(true);
            }
            replay(&mut **inner.mount.borrow_mut(), tree, applied, snapshot)
        } else {
            Vec::new()
        };
        inner.sync.borrow_mut().extend(synced);
    }
}

/// Clears the driving mark on every outcome of a drive loop.
struct Driving(Rc<Inner>);

impl Drop for Driving {
    fn drop(&mut self) {
        self.0.driving.set(false);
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
                module: Cell::new(None),
                stale_seen: Cell::new(0),
                outdated: Cell::new(false),
                driving: Cell::new(false),
                frame: RefCell::new(None),
                sync: RefCell::new(Vec::new()),
                rebuilt: Cell::new(false),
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
    /// Returns the work that compiles and starts the guest and runs it until it has nothing to
    /// do, to run on the page's event loop; `None` when the page stays as it is.
    pub fn boot(&self, text: Option<&str>, path: &str) -> Option<LocalFuture<()>> {
        let inner = &self.inner;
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
            let (tree, controls) = frame_controls(tree, adopted, &**mount);
            // From here on every control's element shows the state it is given, also when it is
            // the one it had: an element nobody touched yet would show what a later batch
            // writes to its attributes, whether or not the write is the control's.
            for (id, _, _) in tree.walk() {
                if let Some(v) = controls.shown(&tree, id) {
                    mount.set_value(id, &v);
                }
            }
            drop(mount);
            *inner.frame.borrow_mut() = Some((tree, controls));
        }
        inner.apply(ShellEvent::Wait {
            frame: frame.as_ref().map(Tree::snapshot),
            adopted,
        });
        inner.module.set(Some(boot.guest.module));
        let mut granted: Vec<Capability> = Vec::new();
        for cap in boot.capabilities.iter() {
            if !granted.contains(&cap) {
                granted.push(cap);
            }
        }
        let setup = GuestSetup {
            page: PageId(1),
            origin: inner.platform.origin(),
            info: GuestPageInfo {
                route: boot.route.as_str().to_owned(),
                path: path.to_owned(),
                params,
                capabilities: granted.clone(),
                input: boot.guest.input.clone(),
            },
            // No prompt: the page gets what it asks for, and what the web cannot carry out is
            // answered `unsupported`.
            granted,
            limits: GuestLimits::DEFAULT,
            max_input_bytes: MAX_INPUT_BYTES,
        };
        let compiled = inner.platform.compile(&boot.guest);
        let guard = Driving(inner.clone());
        inner.driving.set(true);
        let inner = inner.clone();
        Some(Box::pin(async move {
            let module: Rc<dyn GuestModule> = match compiled.await {
                Ok(m) => m,
                Err(reason) => {
                    inner.apply(ShellEvent::Stop(reason));
                    show_stopped(&inner);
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
            *inner.driver.borrow_mut() = Some(driver.clone());
            drive(&inner, &driver).await;
            drop(guard);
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
    /// Before the guest took the page over the click waits; after, it goes to the guest.
    /// Returns the work that runs the guest until it has nothing to do, when none runs yet.
    pub fn click(&self, node: NodeId) -> Option<LocalFuture<()>> {
        let inner = &self.inner;
        match inner.apply(ShellEvent::Click(node)) {
            Moved::Forward(node) => {
                let driver = inner.driver.borrow().clone()?;
                if !driver.click(node) || inner.driving.get() {
                    return None;
                }
                let guard = Driving(inner.clone());
                inner.driving.set(true);
                let inner = inner.clone();
                Some(Box::pin(async move {
                    drive(&inner, &driver).await;
                    drop(guard);
                }))
            }
            _ => None,
        }
    }
}

impl Shell {
    /// What the user did with the page's controls: typed, moved the focus, composed, pressed
    /// Enter, toggled or chose. It goes through the user's side of the controls: the driver's,
    /// or before it exists the shell's own for the frame shown. Before the takeover, nothing is
    /// sent, and Enter in an input whose form a button submits is a click on that button (it
    /// waits as clicks do). An action the page's rules refuse (a value over its bounds, a
    /// disabled or read-only control) or that finds too many events waiting for the guest puts
    /// the element's live state back to what the control shows. Returns the work that runs the guest until it has nothing to do, when none runs
    /// yet.
    pub fn act(&self, action: Action) -> Option<LocalFuture<()>> {
        let inner = &self.inner;
        let waiting = match &*inner.state.borrow() {
            ShellState::Waiting(_) => true,
            ShellState::Running(_) => false,
            _ => return None,
        };
        if waiting && let Action::Enter(node) | Action::Activate(node) = &action {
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
            Ok(taken) => taken,
            Err(e) => {
                inner
                    .platform
                    .log(&format!("the page did not take that: {e}"));
                false
            }
        };
        if !taken {
            if let Some(node) = changed {
                self.restore(node);
            }
            return None;
        }
        let driver = driver?;
        if waiting || inner.driving.get() || !driver.has_work() {
            return None;
        }
        let guard = Driving(inner.clone());
        inner.driving.set(true);
        let inner = inner.clone();
        Some(Box::pin(async move {
            drive(&inner, &driver).await;
            drop(guard);
        }))
    }

    /// Calls `f` with the tree shown: the driver's, or the frame's before it exists.
    fn with_tree<R>(&self, f: impl FnOnce(&Tree) -> R) -> Option<R> {
        if let Some(d) = self.inner.driver.borrow().as_ref() {
            return Some(f(&d.tree()));
        }
        self.inner.frame.borrow().as_ref().map(|(t, _)| f(t))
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
    pub fn focus_node(&self, node: NodeId) -> NodeId {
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
/// was told of yet ([`Controls::waiting`]).
fn frame_controls(frame: &Tree, adopted: bool, mount: &dyn Mount) -> (Tree, Controls) {
    let mut tree = Tree::new();
    let mut controls = Controls::waiting();
    if controls
        .apply(
            &mut tree,
            BatchKind::Snapshot,
            &frame.snapshot(),
            &Limits::DEFAULT,
        )
        .is_err()
    {
        return (Tree::new(), Controls::waiting());
    }
    if !adopted {
        return (tree, controls);
    }
    let found: Vec<(NodeId, ControlKind)> = tree
        .walk()
        .filter_map(|(id, n, _)| ControlKind::of(n.kind()).map(|k| (id, k)))
        .collect();
    for (id, kind) in found {
        let (Some(live), Some(shown)) = (mount.value(id, kind), controls.shown(&tree, id)) else {
            continue;
        };
        if live == shown {
            continue;
        }
        let action = match live {
            ControlValue::Text(text) => Action::Edit { node: id, text },
            ControlValue::Checked(_) => Action::Toggle(id),
            ControlValue::Chosen(Some(value)) => Action::Choose { node: id, value },
            ControlValue::Chosen(None) => continue,
        };
        // What the page's rules refuse stays the server's.
        let _ = controls.act(&tree, action, &Limits::DEFAULT);
    }
    if let Some(focused) = mount.focused() {
        let node = focus_node(&tree, focused);
        let _ = controls.act(&tree, Action::Focus(node), &Limits::DEFAULT);
    }
    (tree, controls)
}

/// Runs the guest until it has nothing to do: settles it, handing it the clicks the takeover
/// delivered as soon as the driver is free; then carries out what it left (a stop, a stale
/// answer, a navigation) and shows its notice.
async fn drive(inner: &Rc<Inner>, driver: &Rc<GuestDriver>) {
    loop {
        {
            let mut settle = std::pin::pin!(driver.settle());
            std::future::poll_fn(|cx| {
                let polled = settle.as_mut().poll(cx);
                hand_over(inner, driver);
                polled
            })
            .await;
        }
        hand_over(inner, driver);
        after(inner, driver);
        if inner.state.borrow().is_final() || !driver.has_work() {
            return;
        }
    }
}

/// Hands the guest the clicks the takeover delivered, and sets the live state of the controls
/// the guest's batches touched to what they show, whether a write was theirs or came too late;
/// never a focused text input's: what the user is typing there stays theirs.
fn hand_over(inner: &Inner, driver: &GuestDriver) {
    let clicks = std::mem::take(&mut *inner.deliver.borrow_mut());
    for node in clicks {
        driver.click(node);
    }
    if inner.rebuilt.replace(false) && driver.focus().node().is_some() {
        // The elements were built again: the one that had the focus is gone.
        let _ = driver.act(Action::Blur);
    }
    let sync = std::mem::take(&mut *inner.sync.borrow_mut());
    let focused = driver.focus().node();
    let mut mount = inner.mount.borrow_mut();
    let tree = driver.tree();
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

/// What a settled guest leaves to the shell.
fn after(inner: &Inner, driver: &GuestDriver) {
    if let Some(reason) = driver.state().stopped() {
        if inner.apply(ShellEvent::Stop(reason.clone())) == Moved::Yes {
            show_stopped(inner);
        }
        return;
    }
    let stale = driver.stale_answers();
    if stale > inner.stale_seen.get() {
        inner.stale_seen.set(stale);
        let key = rweb_host::guest::reload_mark(inner.module.get());
        match rweb_host::guest::stale_step(inner.platform.mark_once(&key)) {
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
    let outdated = inner.outdated.get().then(|| OUTDATED.to_owned());
    inner.notice(driver.banner().or(outdated).as_deref());
}

/// The notice of a page whose server function calls are answered `stale` after it was loaded
/// again once (the rule and its words are the host core's, shared with the browser).
pub const OUTDATED: &str = rweb_host::guest::OUTDATED;

/// The notice of a guest that stopped.
fn show_stopped(inner: &Inner) {
    let text = match &*inner.state.borrow() {
        ShellState::Stopped(s) if s.took_over => format!("This page stopped: {}.", s.reason),
        ShellState::Stopped(s) => format!(
            "This page could not start: {}. It is shown as the server sent it.",
            s.reason
        ),
        _ => return,
    };
    inner.platform.log(&text);
    inner.notice(Some(&text));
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
                adopted: true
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
            ShellState::Running(Takeover::Matched {
                delivered: 1,
                dropped: 5
            })
        );
        let mut s = waiting(b"f");
        s.apply(ShellEvent::DroppedEarly(5));
        s.apply(ShellEvent::Click(node(4)));
        s.apply(ShellEvent::FirstSnapshot(b"g".to_vec()));
        assert_eq!(s, ShellState::Running(Takeover::Replaced { dropped: 6 }));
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
            ShellState::Running(Takeover::Matched {
                delivered: 2,
                dropped: 0
            })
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
        assert_eq!(s, ShellState::Running(Takeover::Replaced { dropped: 1 }));
        // A page without a frame never matches.
        let mut s = ShellState::Idle;
        s.apply(ShellEvent::Wait {
            frame: None,
            adopted: false,
        });
        assert_eq!(s.apply(ShellEvent::FirstSnapshot(Vec::new())), Moved::Yes);
        assert_eq!(s, ShellState::Running(Takeover::Replaced { dropped: 0 }));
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
                dropped: 1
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
                dropped: 0
            })
        );
    }

    #[test]
    fn final_states_take_no_event() {
        let events = || {
            vec![
                ShellEvent::Keep(Kept::NoBootData),
                ShellEvent::Wait {
                    frame: None,
                    adopted: false,
                },
                ShellEvent::Click(node(1)),
                ShellEvent::DroppedEarly(2),
                ShellEvent::FirstSnapshot(Vec::new()),
                ShellEvent::Stop(StopReason::Budget),
                ShellEvent::Reload,
                ShellEvent::Leave("/x".into()),
            ]
        };
        let mut finals = vec![ShellState::Reloading, ShellState::Leaving("/y".into())];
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
        // Idle takes only the start of a boot.
        let mut s = ShellState::Idle;
        assert_eq!(s.apply(ShellEvent::Click(node(1))), Moved::No);
        assert_eq!(s.apply(ShellEvent::Stop(StopReason::Budget)), Moved::No);
        assert_eq!(s, ShellState::Idle);
    }
}
