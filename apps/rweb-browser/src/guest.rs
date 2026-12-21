//! Guest pages in a browser tab: running the WebAssembly module a page's frame stream
//! announced (`GUEST_PAGE`) instead of the page's interpreted code, and falling back to the
//! interpreted page when the module cannot run.
//!
//! # One state, one mover
//!
//! A tab's guest has one home, its [`GuestCell`], shared by the tab and the future of the
//! navigation that loaded the page. Its value ([`GuestRun`]) moves only in
//! [`GuestCell::advance`]:
//!
//! ```text
//!   (none) ──announce──▶ Announced
//!   Announced ──Fetch──▶ Fetching            Announced ──Fail(offer)──▶ FellBack
//!   Fetching ──Verified(page)──▶ Page        Fetching ──Fail(fetch | verify)──▶ FellBack
//!   Page ──Fail(compile | start)──▶ FellBack (the guest page closes)
//!   any ──begin──▶ (none)                    (a new navigation, stop, close: the page closes)
//! ```
//!
//! Once it is a [`GuestRun::Page`], the guest page's own state (`rweb_runtime::guest`) says
//! whether it compiles, starts, runs or stopped; [`GuestCell::phase`] derives the one
//! [`GuestPhase`] every reader uses (the URL bar's progress, the page area, devtools, the
//! smoke run) from both.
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
//!   over the size limit), the module cannot be fetched, its bytes do not verify, it does not
//!   compile or instantiate, or its start call fails: the tab shows the interpreted page (the
//!   page's code came in the same stream) and says why on its notice line.
//! - The guest started and stopped later (a trap, its time or memory ran out, a request it had
//!   no grant for): the last frame it drew stays with a banner saying why. It is not started
//!   again and the interpreted page does not take over: the page's state is the guest's.

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;
use std::task::{Poll, Waker};

use rweb_protocol::payload::GuestPage as Offer;
use rweb_runtime::guest::{GuestPage, GuestPageInfo, GuestState, ModuleFetchError, ModuleHash};
use rweb_runtime::{PageId, Runtime, TabContext, TabId};
use rweb_view::guest::CONTRACT;

/// The step a guest failed at before it ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuestStep {
    /// The announcement asks for what this browser does not offer.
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

/// The tab's guest, for the page it shows. Moved by [`GuestCell::advance`] only.
pub enum GuestRun {
    /// The page's stream announced a module; nothing is fetched yet.
    Announced,
    /// The module is being fetched.
    Fetching,
    /// The module verified and was handed to the engine: the guest page's own state says
    /// whether it compiles, starts, runs or stopped.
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
    /// It verified; the engine has not begun compiling it.
    Verified,
    /// The engine compiles it (or waits for a turn to), or makes its instance.
    Compiling,
    /// Its start call runs.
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
            Self::Announced | Self::Fetching | Self::Verified | Self::Compiling | Self::Starting
        )
    }

    /// Its name, for devtools and tests.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Announced => "announced",
            Self::Fetching => "fetching",
            Self::Verified => "verified",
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
    /// The module verified; this guest page runs it.
    Verified(Rc<GuestPage>),
    /// A step failed before the guest ran.
    Fail {
        /// Which.
        step: GuestStep,
        /// Why.
        reason: String,
    },
}

/// The guest of one page: which page, and how it stands.
struct Run {
    page: (TabId, PageId),
    path: String,
    module: ModuleHash,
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

    /// Notes that page `page` (loaded from `path`) of the current epoch announced `module`.
    /// Dropped (`false`) for an older epoch, or when a guest was already announced.
    fn announce(
        &mut self,
        epoch: u64,
        page: (TabId, PageId),
        path: String,
        module: ModuleHash,
    ) -> bool {
        if epoch != self.epoch || self.run.is_some() {
            return false;
        }
        self.run = Some(Run {
            page,
            path,
            module,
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
            && match (self.run.as_ref().map(|r| &r.run), &mv) {
                (Some(GuestRun::Announced), GuestMove::Fetch) => true,
                (Some(GuestRun::Announced), GuestMove::Fail { step, .. }) => {
                    *step == GuestStep::Offer
                }
                (Some(GuestRun::Fetching), GuestMove::Verified(_)) => true,
                (Some(GuestRun::Fetching), GuestMove::Fail { step, .. }) => {
                    matches!(step, GuestStep::Fetch | GuestStep::Verify)
                }
                (Some(GuestRun::Page(_)), GuestMove::Fail { step, .. }) => {
                    matches!(step, GuestStep::Compile | GuestStep::Start)
                }
                _ => false,
            };
        if !applies {
            if let GuestMove::Verified(p) = mv {
                p.close();
            }
            return false;
        }
        let Some(run) = self.run.as_mut() else {
            return false;
        };
        let next = match mv {
            GuestMove::Fetch => GuestRun::Fetching,
            GuestMove::Verified(p) => GuestRun::Page(p),
            GuestMove::Fail { step, reason } => GuestRun::FellBack { step, reason },
        };
        if let GuestRun::Page(p) = std::mem::replace(&mut run.run, next) {
            p.close();
        }
        self.touch();
        true
    }

    /// How the guest of page `page` stands, if that page announced one this epoch. The one
    /// definition every reader uses.
    pub fn phase(&self, page: (TabId, PageId)) -> Option<GuestPhase> {
        let run = self.run.as_ref().filter(|r| r.page == page)?;
        Some(match &run.run {
            GuestRun::Announced => GuestPhase::Announced,
            GuestRun::Fetching => GuestPhase::Fetching,
            GuestRun::FellBack { step, reason } => GuestPhase::FellBack {
                step: *step,
                reason: reason.clone(),
            },
            GuestRun::Page(p) => match p.state() {
                GuestState::Verified => GuestPhase::Verified,
                GuestState::Compiling | GuestState::Compiled => GuestPhase::Compiling,
                GuestState::Starting => GuestPhase::Starting,
                GuestState::Idle | GuestState::Handling => GuestPhase::Running,
                GuestState::Stopped(r) if p.started() => GuestPhase::Stopped(r.to_string()),
                // Stopped before it ran: what `boot` turns into a fallback.
                GuestState::Stopped(r) => GuestPhase::FellBack {
                    step: failed_step(p),
                    reason: r.to_string(),
                },
            },
        })
    }

    /// The guest page of page `page`, once its module verified.
    pub fn page(&self, page: (TabId, PageId)) -> Option<Rc<GuestPage>> {
        match self.run.as_ref().filter(|r| r.page == page)?.run {
            GuestRun::Page(ref p) => Some(p.clone()),
            _ => None,
        }
    }

    /// The path the guest's page was loaded from.
    pub fn path(&self, page: (TabId, PageId)) -> Option<&str> {
        self.run
            .as_ref()
            .filter(|r| r.page == page)
            .map(|r| r.path.as_str())
    }

    /// The hash of the module page `page` announced.
    pub fn module(&self, page: (TabId, PageId)) -> Option<ModuleHash> {
        self.run
            .as_ref()
            .filter(|r| r.page == page)
            .map(|r| r.module)
    }

    /// Something a reader shows changed: wakes whoever waits in [`changed`].
    fn touch(&mut self) {
        self.version += 1;
        if let Some(w) = self.waker.take() {
            w.wake();
        }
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
/// (compiling, or making its instance), or in its start call.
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

/// Starts the guest the page `ctx` shows announced, if it announced one and the runtime has
/// an engine: fetches, verifies, compiles and starts it, writing each step into `cell` under
/// `epoch`. Resolves once the guest runs (its start call returned: its first frame is there)
/// or it fell back; the requests its start made are answered later, as the page's tasks.
pub(crate) async fn boot(
    cell: Rc<RefCell<GuestCell>>,
    epoch: u64,
    runtime: Rc<Runtime>,
    ctx: Rc<TabContext>,
    page: PageId,
    offer: Offer,
    info: GuestPageInfo,
) {
    let Some(engine) = runtime.guest_engine().cloned() else {
        return;
    };
    let hash = ModuleHash(offer.module);
    let key = (ctx.tab, page);
    if !cell
        .borrow_mut()
        .announce(epoch, key, info.path.clone(), hash)
    {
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
    // Nothing is opened (no grant minted) for a navigation that was left meanwhile.
    if !cell.borrow().is_current(epoch) {
        return;
    }
    let guest = match runtime.open_guest_page(&ctx.origin, engine, module, info) {
        Ok(p) => Rc::new(p),
        Err(e) => {
            cell.borrow_mut().advance(
                epoch,
                GuestMove::Fail {
                    step: GuestStep::Fetch,
                    reason: e.to_string(),
                },
            );
            return;
        }
    };
    if !cell
        .borrow_mut()
        .advance(epoch, GuestMove::Verified(guest.clone()))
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
