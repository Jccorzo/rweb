//! Guest pages in a browser tab: running the WebAssembly module a page's frame stream
//! announced (`GUEST_MODULE`, the stream's first frame) instead of the page's interpreted code,
//! and falling back to the interpreted page when the module cannot run.
//!
//! # Two halves, one state
//!
//! The module is fetched and compiled as soon as the stream announces it, while the rest of
//! the stream (the code, the page's input, the props) arrives: [`prepare`]. The runtime tab
//! holds the page when its props arrive (`TabState::Held`: its code kept, not compiled), and
//! the guest starts once both the compiled module and the page are there: [`start`]. If the
//! guest cannot run, the held page is compiled and shows interpreted.
//!
//! A tab's guest has one home, its [`GuestCell`], shared by the tab and the future of the
//! navigation that loads the page. Its value ([`GuestRun`]) moves only in
//! [`GuestCell::advance`]; the page it belongs to is bound to it when the page is held:
//!
//! ```text
//!   (none) ──announce──▶ Announced            (the stream's first frame named a module)
//!   Announced ──Fetch──▶ Fetching             Announced ──Fail(offer)──▶ FellBack
//!   Fetching ──Verified──▶ Compiling          Fetching ──Fail(fetch | verify)──▶ FellBack
//!   Compiling ──Compiled(module)──▶ Compiled  Compiling ──Fail(compile)──▶ FellBack
//!   Compiled ──Start(page)──▶ Page            (only once a page is bound)
//!   Page ──Fail(compile | start)──▶ FellBack  (the guest page closes)
//!   any before Page ──Fail(offer)──▶ FellBack (the stream sent no input for the module)
//!   any unbound ──Bind(page)──▶ same          (the page was held: its key and path)
//!   any ──begin──▶ (none)                     (a new navigation, stop, close: the page closes)
//! ```
//!
//! Once it is a [`GuestRun::Page`], the guest page's own state (`rweb_runtime::guest`) says
//! whether it starts, runs or stopped; [`GuestCell::phase`] derives the one [`GuestPhase`]
//! every reader uses (the URL bar's progress, the page area, devtools, the smoke run) from
//! both, for the page bound to it.
//!
//! # The generation guard
//!
//! [`GuestCell::begin`] hands out a new epoch and ends whatever ran before: the guest page
//! closes and its value goes. Every write carries the epoch its navigation began with, and a
//! write of an older epoch changes nothing. A page closed or left while its module is
//! fetched or compiled therefore drops what the fetch or the compile brings back; the
//! navigation's future is dropped too, which stops the guest it was starting.
//!
//! # Fallback rules
//!
//! - The announcement cannot be used (another contract, a newer vocabulary level, a module
//!   over the size limit, no input for it), the module cannot be fetched, its bytes do not
//!   verify, it does not compile or instantiate, or its start call fails: the held page is
//!   compiled and the tab shows it interpreted, saying why on its notice line.
//! - The guest started and stopped later (a trap, its time or memory ran out, a request it had
//!   no grant for): the last frame it drew stays with a banner saying why. It is not started
//!   again and the interpreted page does not take over: the page's state is the guest's.
//! - A held page whose guest went (the load was stopped) is compiled as the tab's next task,
//!   and shows interpreted.

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;
use std::task::{Poll, Waker};

use rweb_protocol::payload::GuestModule as Offer;
use rweb_runtime::guest::{
    GuestModule, GuestPage, GuestPageInfo, GuestState, ModuleFetchError, ModuleHash,
};
use rweb_runtime::{PageId, Runtime, TabContext, TabId};
use rweb_view::guest::CONTRACT;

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
    /// Its start call failed.
    Start,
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
        }
    }
}

/// The tab's guest, for the navigation that announced it. Moved by [`GuestCell::advance`]
/// only.
pub enum GuestRun {
    /// The page's stream announced a module; nothing is fetched yet.
    Announced,
    /// The module is being fetched.
    Fetching,
    /// The module verified; the engine compiles it (or waits for its turn to).
    Compiling,
    /// Compiled: it starts once the page is held and bound.
    Compiled(Rc<dyn GuestModule>),
    /// The guest page runs it: its own state says whether it starts, runs or stopped.
    Page(Rc<GuestPage>),
    /// It could not run: the page shows interpreted.
    FellBack {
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
            Self::Fetching => f.write_str("Fetching"),
            Self::Compiling => f.write_str("Compiling"),
            Self::Compiled(_) => f.write_str("Compiled"),
            Self::Page(p) => write!(f, "Page({})", p.state().name()),
            Self::FellBack { step, reason } => write!(f, "FellBack({step:?}: {reason})"),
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
    /// It could not run: the page shows interpreted.
    FellBack {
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
            Self::FellBack { .. } => "fell back",
        }
    }
}

/// What moves a [`GuestRun`].
pub enum GuestMove {
    /// Fetching begins.
    Fetch,
    /// The module verified; the engine compiles it.
    Verified,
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
}

/// The page a guest is for, once the runtime tab held it.
struct Bound {
    page: (TabId, PageId),
    path: String,
}

/// The guest of one navigation: its module, the page once bound, and how it stands.
struct Run {
    module: ModuleHash,
    bound: Option<Bound>,
    run: GuestRun,
}

/// A tab's guest: see the module documentation.
#[derive(Default)]
pub struct GuestCell {
    epoch: u64,
    run: Option<Run>,
    version: u64,
    waker: Option<Waker>,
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
            run: GuestRun::Page(p),
            ..
        }) = self.run.take()
        {
            p.close();
        }
        self.epoch += 1;
        self.touch();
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

    /// Whether a guest is on its way or runs: a run that has not fallen back. A held page
    /// with none (stopped, or never announced to this cell) is compiled instead.
    pub fn is_live(&self) -> bool {
        self.run
            .as_ref()
            .is_some_and(|r| !matches!(r.run, GuestRun::FellBack { .. }))
    }

    /// Notes that the navigation of epoch `epoch` announced `module`. Dropped (`false`) for an
    /// older epoch, or when a module was already announced.
    fn announce(&mut self, epoch: u64, module: ModuleHash) -> bool {
        if epoch != self.epoch || self.run.is_some() {
            return false;
        }
        self.run = Some(Run {
            module,
            bound: None,
            run: GuestRun::Announced,
        });
        self.touch();
        true
    }

    /// Applies `mv`, written by work of epoch `epoch`: the one place a guest's run moves.
    /// Returns whether it applied; a move of an older epoch, or one that does not apply to the
    /// run as it stands, changes nothing (a guest page it carries is closed).
    pub fn advance(&mut self, epoch: u64, mv: GuestMove) -> bool {
        let applies = epoch == self.epoch
            && self.run.as_ref().is_some_and(|r| {
                let before_page = matches!(
                    r.run,
                    GuestRun::Announced
                        | GuestRun::Fetching
                        | GuestRun::Compiling
                        | GuestRun::Compiled(_)
                );
                match (&r.run, &mv) {
                    (GuestRun::Announced, GuestMove::Fetch) => true,
                    (GuestRun::Fetching, GuestMove::Verified) => true,
                    (GuestRun::Compiling, GuestMove::Compiled(_)) => true,
                    (GuestRun::Compiled(_), GuestMove::Start(_)) => r.bound.is_some(),
                    // Also a run that fell back while it was prepared: the page shows why.
                    (_, GuestMove::Bind { .. }) => r.bound.is_none(),
                    (_, GuestMove::Fail { step, .. }) => match (&r.run, step) {
                        (_, GuestStep::Offer) => before_page,
                        (GuestRun::Fetching, GuestStep::Fetch | GuestStep::Verify) => true,
                        (GuestRun::Compiling, GuestStep::Compile) => true,
                        (GuestRun::Page(_), GuestStep::Compile | GuestStep::Start) => true,
                        _ => false,
                    },
                    _ => false,
                }
            });
        if !applies {
            if let GuestMove::Start(p) = mv {
                p.close();
            }
            return false;
        }
        let Some(run) = self.run.as_mut() else {
            return false;
        };
        let next = match mv {
            GuestMove::Fetch => GuestRun::Fetching,
            GuestMove::Verified => GuestRun::Compiling,
            GuestMove::Compiled(m) => GuestRun::Compiled(m),
            GuestMove::Start(p) => GuestRun::Page(p),
            GuestMove::Fail { step, reason } => GuestRun::FellBack { step, reason },
            GuestMove::Bind { page, path } => {
                run.bound = Some(Bound { page, path });
                self.touch();
                return true;
            }
        };
        if let GuestRun::Page(p) = std::mem::replace(&mut run.run, next) {
            p.close();
        }
        self.touch();
        true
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
            GuestRun::Page(ref p) => Some(p.clone()),
            _ => None,
        }
    }

    /// The path the guest's page was loaded from.
    pub fn path(&self, page: (TabId, PageId)) -> Option<&str> {
        self.bound_to(page)?.bound.as_ref().map(|b| b.path.as_str())
    }

    /// The hash of the module page `page` announced.
    pub fn module(&self, page: (TabId, PageId)) -> Option<ModuleHash> {
        self.bound_to(page).map(|r| r.module)
    }

    /// The module this epoch's navigation is compiling or compiled (before a page is bound).
    fn compiled(&self, epoch: u64) -> Option<Rc<dyn GuestModule>> {
        match &self.run.as_ref().filter(|_| epoch == self.epoch)?.run {
            GuestRun::Compiled(m) => Some(m.clone()),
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
        GuestRun::Fetching => GuestPhase::Fetching,
        GuestRun::Compiling => GuestPhase::Compiling,
        GuestRun::Compiled(_) => GuestPhase::Starting,
        GuestRun::FellBack { step, reason } => GuestPhase::FellBack {
            step: *step,
            reason: reason.clone(),
        },
        GuestRun::Page(p) => match p.state() {
            GuestState::Verified | GuestState::Compiling | GuestState::Compiled => {
                GuestPhase::Compiling
            }
            GuestState::Starting => GuestPhase::Starting,
            GuestState::Idle | GuestState::Handling => GuestPhase::Running,
            GuestState::Stopped(r) if p.started() => GuestPhase::Stopped(r.to_string()),
            // Stopped before it ran: what `start` turns into a fallback.
            GuestState::Stopped(r) => GuestPhase::FellBack {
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

/// Fetches, verifies and compiles the module `offer` announced for the navigation of epoch
/// `epoch` in the runtime tab `ctx`, writing each step into `cell`: run as soon as the stream
/// announces it, alongside the rest of the stream. Does nothing when the epoch is over or a
/// module was announced already.
pub(crate) async fn prepare(
    cell: Rc<RefCell<GuestCell>>,
    epoch: u64,
    runtime: Rc<Runtime>,
    ctx: Rc<TabContext>,
    offer: Offer,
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
    if !cell.borrow_mut().advance(epoch, GuestMove::Fetch) {
        return;
    }
    let fetched = runtime
        .fetch_guest_module(&ctx.origin, hash, offer.size as usize, &ctx.stats)
        .await;
    let module = match fetched {
        Ok(m) => m,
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
    };
    if !cell.borrow_mut().advance(epoch, GuestMove::Verified) {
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

/// Starts the guest of the page the runtime tab held, once [`prepare`] is over: binds the page
/// (`key`, loaded from `info.path`) to the run of epoch `epoch`, makes the guest page from the
/// compiled module and drives it until its start call returned (its first frame is there) or
/// it stopped, which before it ran is a fallback. The requests its start made are answered
/// later, as the page's tasks.
pub(crate) async fn start(
    cell: Rc<RefCell<GuestCell>>,
    epoch: u64,
    runtime: Rc<Runtime>,
    origin: &str,
    key: (TabId, PageId),
    info: GuestPageInfo,
) {
    let Some(engine) = runtime.guest_engine().cloned() else {
        return;
    };
    let bind = GuestMove::Bind {
        page: key,
        path: info.path.clone(),
    };
    if !cell.borrow_mut().advance(epoch, bind) {
        return;
    }
    let Some(compiled) = cell.borrow().compiled(epoch) else {
        // It fell back while it was prepared.
        return;
    };
    let guest = match runtime.open_compiled_guest_page(origin, engine, compiled, info) {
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
        let settle = guest.settle();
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

/// Marks the run of epoch `epoch` as unusable for page `key`: the stream announced a module
/// and sent no input for it, so the page loaded interpreted.
pub(crate) fn no_input(cell: &RefCell<GuestCell>, epoch: u64, key: (TabId, PageId), path: String) {
    let mut c = cell.borrow_mut();
    if c.advance(epoch, GuestMove::Bind { page: key, path }) {
        c.advance(
            epoch,
            GuestMove::Fail {
                step: GuestStep::Offer,
                reason: "the server sent no input for it".into(),
            },
        );
    }
}
