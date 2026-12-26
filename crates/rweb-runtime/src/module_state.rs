//! How each guest module of each origin stands in the runtime, and having one ready to run.
//!
//! Every page that needs a module asks for it here ([`crate::Runtime::compiled_module`]): the
//! pages of several tabs, or one page after another. What is on its way is shared: however many
//! ask at once, the module's address is asked once and the engine compiles once, and each of
//! them gets the outcome. A module has one state, whoever asked ([`ModuleState`]), kept by its
//! origin and its hash:
//!
//! ```text
//!   Absent ──asked for, its bytes held──▶ Compiling(memory | disk)
//!   Absent ──asked for──▶ Fetching
//!   Fetching ──its bytes checked──▶ Compiling(stream | fetched)
//!   Fetching ──nowhere left to have them from──▶ Failed(fetch)
//!   Compiling ──▶ Ready        Compiling ──▶ Failed(compile)
//!   Fetching | Compiling ──the last page that asked goes──▶ Absent   (the work is dropped)
//!   Ready | Failed ──asked for again──▶ as from Absent
//!   Ready | Failed ──over the bound──▶ Absent
//! ```
//!
//! From the first page that asks to the outcome is a *run* of the module, and its state moves in
//! one function (`Run::apply`). A run that ended takes no more pages, and neither does one whose
//! address failed (it goes on for its own pages, below): the next one that asks starts another, so
//! a failure is never handed on, and an outcome never reaches a page of another run. A module's
//! state is that of the run begun last.
//!
//! # Where the bytes come from
//!
//! Those the runtime holds go first ([`crate::cache::kept`]). Else a page whose own stream
//! carries them waits for that ([`Awaiting::Stream`]), and a page whose stream does not, or
//! whose stream did not bring bytes that check, needs the module's address
//! ([`Awaiting::Address`]). The first of a run's pages to need the address has it asked, once in
//! the run. The first bytes that check end the search for every page of the run, whichever
//! brought them; the run fails when the address failed and no page waits for its stream any more.
//! Any page of a run carries its work on; when the poll that does so panics, the work has failed
//! for the run's other pages.
//!
//! # What is kept
//!
//! A module on its way is known as long as a page waits for it, so there are never more of those
//! than pages loading. Of the others the [`MAX_SETTLED_MODULES`] asked for last are known, over
//! all origins. A module that is ready holds nothing here: its bytes are the runtime's to keep
//! ([`crate::cache::kept`]) and its code the engine's, each by its own count. Asking for it again
//! takes both from there, at once while they are kept.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::pin::pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, Wake, Waker};

use rweb_protocol::frame::Compressed;

use crate::context::Shared;
use crate::guest::{
    self, GuestEngine, GuestModule, ModuleFetchError, ModuleFrom, ModuleHash, StopReason,
    VerifiedModule,
};
use crate::transport::{FetchError, FetchErrorKind, LocalFuture, TransferStats};

/// The most modules known that are ready or failed, of every origin together: the one asked for
/// longest ago goes first.
pub const MAX_SETTLED_MODULES: usize = 16;

/// How a guest module of an origin stands. See the module documentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModuleState {
    /// Nobody asked for it, or it is not known any more.
    Absent,
    /// Its bytes are awaited: in the stream of a page that asked, or from its address.
    Fetching,
    /// Its bytes were checked, having come from there; the engine compiles it (or it waits for
    /// its turn).
    Compiling(ModuleFrom),
    /// It compiled when it was last asked for. Whether its code is still there is the engine's to
    /// know: if not, the next page that asks has it compiled again.
    Ready,
    /// It could not be had, or did not compile. The next page that asks starts over.
    Failed(ModuleError),
}

impl ModuleState {
    /// Its name, for developer tools and tests.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Absent => "absent",
            Self::Fetching => "fetching",
            Self::Compiling(_) => "compiling",
            Self::Ready => "ready",
            Self::Failed(_) => "failed",
        }
    }
}

/// Why a module asked for did not come.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModuleError {
    /// Its bytes could not be had, or did not verify.
    Fetch(ModuleFetchError),
    /// The engine refused it.
    Compile(StopReason),
    /// The runtime has no engine to compile it ([`crate::Runtime::with_guest_engine`]).
    NoEngine,
    /// Whoever asked said to stop (the step function of [`crate::Runtime::compiled_module`]).
    LeftOff,
}

impl fmt::Display for ModuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Fetch(e) => e.fmt(f),
            Self::Compile(e) => e.fmt(f),
            Self::NoEngine => f.write_str("there is no engine to run modules on"),
            Self::LeftOff => f.write_str("the page that asked for the module left"),
        }
    }
}

impl std::error::Error for ModuleError {}

/// Where a page waits for the bytes of its module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Awaiting {
    /// In the page's own stream, after its input (the announcement said they follow).
    Stream,
    /// At the module's address (`/_rweb/guest/<hash>`).
    Address,
}

/// The module a page needs, as its stream announced it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wanted<'a> {
    /// The page's origin.
    pub origin: &'a str,
    /// The module's hash.
    pub hash: ModuleHash,
    /// Its size, as announced: the most that is read of it for this page, held or fetched. (A
    /// page that shares what another page asked for gets the module, which its hash names.)
    pub size: usize,
    /// Where the announcement says its bytes are.
    pub bytes: Awaiting,
}

/// What a page that asked for a module hears on the way, in this order: where it waits for the
/// bytes (`Stream`, then maybe `Address`, or `Address` alone, or neither when the module's bytes
/// were there), then that they were checked. The outcome follows: a failure to have the bytes only
/// after `Address`, also when that failed already for another page, and one of the engine only
/// after `Verified`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleStep {
    /// The bytes are awaited there.
    Awaiting(Awaiting),
    /// They came from there, checked, and the engine compiles them. Bytes that another page
    /// brought were in memory for this one ([`ModuleFrom::Memory`]).
    Verified(ModuleFrom),
}

type Fetching = LocalFuture<Result<VerifiedModule, ModuleFetchError>>;
type Compiling = LocalFuture<Result<Rc<dyn GuestModule>, StopReason>>;

/// One page that waits for a run's outcome.
struct Asker {
    id: u64,
    /// Where it waits for the bytes, as long as they are awaited.
    awaits: Awaiting,
    /// What it gets, from the move that decided it on.
    outcome: Option<Outcome>,
}

/// What a page that asked gets.
struct Outcome {
    /// Where its bytes came from for this page, and their size, once they were checked: the
    /// module may have compiled before the page heard of it.
    verified: Option<(ModuleFrom, usize)>,
    module: Result<Rc<dyn GuestModule>, ModuleError>,
}

impl Outcome {
    fn no_bytes(e: ModuleFetchError) -> Self {
        Self {
            verified: None,
            module: Err(ModuleError::Fetch(e)),
        }
    }
}

/// How a run stands: [`ModuleState`] with the work it needs.
enum Stage {
    Absent,
    Fetching(Address),
    Compiling {
        from: ModuleFrom,
        /// The page that brought the bytes: the others had them from memory.
        by: u64,
        size: usize,
        /// `None` while it is polled.
        compile: Option<Compiling>,
    },
    Ready,
    Failed(ModuleError),
}

impl Stage {
    /// Whether a page that asks now has a place here. Not once there is an outcome, nor after the
    /// address failed: that page is to have it asked again.
    fn takes_pages(&self) -> bool {
        !matches!(
            self,
            Self::Ready | Self::Failed(_) | Self::Fetching(Address::Failed(_))
        )
    }
}

/// What became of a module's address in a run.
enum Address {
    /// No page needed it yet.
    NotAsked,
    /// Asked, for this page.
    Asked {
        by: u64,
        /// `None` while it is polled.
        fetch: Option<Fetching>,
    },
    /// It gave no module, and a page still waits for its stream's bytes.
    Failed(ModuleFetchError),
}

/// What moves a [`Run`]. Pages are named by the ids the run gave them.
enum Move {
    /// A page asks.
    Join(Asker),
    /// The runtime holds no bytes of the module: they are awaited.
    Begin,
    /// This page needs the module's address, asked by this future.
    Ask { by: u64, fetch: Fetching },
    /// The address gave no module.
    NotFetched(ModuleFetchError),
    /// This page's stream is over without bytes that check.
    StreamOver(u64),
    /// Bytes that check, `by` having brought them: this future compiles them.
    Verified {
        from: ModuleFrom,
        by: u64,
        size: usize,
        compile: Compiling,
    },
    /// What the engine answered.
    Compiled(Result<Rc<dyn GuestModule>, StopReason>),
    /// This page goes, with its outcome or before it.
    Leave(u64),
}

/// The pages waiting for one module, from the first that asked to the outcome. See the module
/// documentation.
struct Run {
    stage: Stage,
    askers: Vec<Asker>,
    next: u64,
}

impl Run {
    fn new() -> Self {
        Self {
            stage: Stage::Absent,
            askers: Vec::new(),
            next: 0,
        }
    }

    fn state(&self) -> ModuleState {
        match &self.stage {
            Stage::Absent => ModuleState::Absent,
            Stage::Fetching(_) => ModuleState::Fetching,
            Stage::Compiling { from, .. } => ModuleState::Compiling(*from),
            Stage::Ready => ModuleState::Ready,
            Stage::Failed(e) => ModuleState::Failed(e.clone()),
        }
    }

    /// Whether it ended with an outcome.
    fn settled(&self) -> bool {
        matches!(self.stage, Stage::Ready | Stage::Failed(_))
    }

    fn asker(&mut self, id: u64) -> Option<&mut Asker> {
        self.askers.iter_mut().find(|a| a.id == id)
    }

    /// The only place a run moves. Whether `mv` applied: a move that does not fit how the run
    /// stands (work that comes back to a run that went on without it) changes nothing.
    fn apply(&mut self, mv: Move) -> bool {
        match (&mut self.stage, mv) {
            (stage, Move::Join(asker)) => {
                if !stage.takes_pages() {
                    return false;
                }
                self.askers.push(asker);
            }
            (Stage::Absent, Move::Begin) => self.stage = Stage::Fetching(Address::NotAsked),
            (Stage::Fetching(address @ Address::NotAsked), Move::Ask { by, fetch }) => {
                *address = Address::Asked {
                    by,
                    fetch: Some(fetch),
                };
            }
            (Stage::Fetching(address @ Address::Asked { .. }), Move::NotFetched(e)) => {
                *address = Address::Failed(e);
            }
            (Stage::Fetching(_), Move::StreamOver(id)) => {
                if let Some(asker) = self.asker(id) {
                    asker.awaits = Awaiting::Address;
                }
            }
            (
                Stage::Absent | Stage::Fetching(_),
                Move::Verified {
                    from,
                    by,
                    size,
                    compile,
                },
            ) => {
                self.stage = Stage::Compiling {
                    from,
                    by,
                    size,
                    compile: Some(compile),
                };
            }
            (Stage::Compiling { from, by, size, .. }, Move::Compiled(answer)) => {
                let (from, by, size) = (*from, *by, *size);
                let answer = answer.map_err(ModuleError::Compile);
                for asker in self.askers.iter_mut().filter(|a| a.outcome.is_none()) {
                    asker.outcome = Some(Outcome {
                        verified: Some((from_for(from, by, asker.id), size)),
                        module: answer.clone(),
                    });
                }
                self.stage = match answer {
                    Ok(_) => Stage::Ready,
                    Err(e) => Stage::Failed(e),
                };
            }
            (_, Move::Leave(id)) => {
                self.askers.retain(|a| a.id != id);
                if self.askers.is_empty() && !self.settled() {
                    self.stage = Stage::Absent;
                }
            }
            _ => return false,
        }
        self.fail_when_exhausted();
        true
    }

    /// The bytes cannot come any more: the address failed, and no page waits for its stream's.
    fn fail_when_exhausted(&mut self) {
        let Stage::Fetching(Address::Failed(e)) = &self.stage else {
            return;
        };
        if self.askers.iter().any(|a| a.awaits == Awaiting::Stream) {
            return;
        }
        let e = e.clone();
        for asker in &mut self.askers {
            asker.outcome = Some(Outcome::no_bytes(e.clone()));
        }
        self.stage = Stage::Failed(ModuleError::Fetch(e));
    }

    /// What the page `id` does next.
    fn next_for(&mut self, id: u64) -> Next {
        let Some(asker) = self.askers.iter_mut().find(|a| a.id == id) else {
            return Next::Wait;
        };
        if let Some(outcome) = asker.outcome.take() {
            return Next::Done(outcome);
        }
        let awaits = asker.awaits;
        match &self.stage {
            Stage::Fetching(address) => Next::Await {
                at: awaits,
                ask: awaits == Awaiting::Address && matches!(address, Address::NotAsked),
            },
            Stage::Compiling { from, by, size, .. } => Next::Compile {
                from: from_for(*from, *by, id),
                size: *size,
            },
            Stage::Absent | Stage::Ready | Stage::Failed(_) => Next::Wait,
        }
    }

    /// The run's work, taken out to be polled; [`Run::put_back`] returns it.
    fn take_work(&mut self) -> Option<Work> {
        match &mut self.stage {
            Stage::Fetching(Address::Asked { by, fetch }) => Some(Work::Fetch(*by, fetch.take()?)),
            Stage::Compiling { compile, .. } => Some(Work::Compile(compile.take()?)),
            _ => None,
        }
    }

    /// Returns work that is not done, to the stage it was taken from.
    fn put_back(&mut self, work: Work) {
        match (&mut self.stage, work) {
            (Stage::Fetching(Address::Asked { fetch, .. }), Work::Fetch(_, f)) => *fetch = Some(f),
            (Stage::Compiling { compile, .. }, Work::Compile(c)) => *compile = Some(c),
            _ => {}
        }
    }
}

/// Where the bytes came from for the page `id`: for the others than the one that brought them,
/// from memory.
fn from_for(from: ModuleFrom, by: u64, id: u64) -> ModuleFrom {
    if by == id { from } else { ModuleFrom::Memory }
}

/// What a page that asked does next.
enum Next {
    /// It has its outcome.
    Done(Outcome),
    /// It waits for the bytes there; `ask` when it is the first to need the address.
    Await { at: Awaiting, ask: bool },
    /// The engine compiles them.
    Compile { from: ModuleFrom, size: usize },
    /// Nothing: another page moves the run.
    Wait,
}

/// A run's work, out of it while it is polled.
enum Work {
    Fetch(u64, Fetching),
    Compile(Compiling),
}

impl Work {
    /// What it comes to for the run's pages when nothing carries it on.
    fn given_up(&self) -> Move {
        match self {
            Self::Fetch(..) => Move::NotFetched(ModuleFetchError::Fetch(FetchError::new(
                FetchErrorKind::Other,
                "the request was given up",
            ))),
            Self::Compile(_) => Move::Compiled(Err(StopReason::Engine(
                "the compile was given up".to_owned(),
            ))),
        }
    }
}

/// A run's work while it is out of the run. Dropped with a move left, it applies it: the poll of
/// the work panicked, the work is lost, and the run's other pages would wait for it for ever.
struct Out<'a> {
    attempt: &'a Attempt,
    lost: Option<Move>,
}

impl Drop for Out<'_> {
    fn drop(&mut self) {
        if let Some(mv) = self.lost.take() {
            self.attempt.go(mv);
        }
    }
}

/// The wakers of the pages of a run, by their ids: what the run's work wakes, and what a move
/// wakes. Any of the pages can carry the work on, so each of them is woken.
#[derive(Default)]
struct Wakers(Mutex<Vec<(u64, Waker)>>);

impl Wakers {
    fn list(&self) -> std::sync::MutexGuard<'_, Vec<(u64, Waker)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, id: u64, waker: &Waker) {
        let mut list = self.list();
        list.retain(|(i, _)| *i != id);
        list.push((id, waker.clone()));
    }

    fn remove(&self, id: u64) {
        self.list().retain(|(i, _)| *i != id);
    }
}

impl Wake for Wakers {
    fn wake(self: Arc<Self>) {
        let woken = std::mem::take(&mut *self.list());
        for (_, waker) in woken {
            waker.wake();
        }
    }
}

/// A run and who to wake: what the table and the run's pages share.
#[derive(Clone)]
struct Attempt {
    run: Rc<RefCell<Run>>,
    wakers: Arc<Wakers>,
}

impl Attempt {
    fn new() -> Self {
        Self {
            run: Rc::new(RefCell::new(Run::new())),
            wakers: Arc::default(),
        }
    }

    /// Applies `mv`, then wakes the run's pages when it changed what they wait for.
    fn go(&self, mv: Move) -> bool {
        let wakes = !matches!(mv, Move::Join(_) | Move::Begin | Move::Ask { .. });
        let applied = self.run.borrow_mut().apply(mv);
        if applied && wakes {
            self.wakers.clone().wake();
        }
        applied
    }
}

/// The modules the runtime knows, of every origin: the one home of their states. The one asked
/// for last is at the back.
#[derive(Default)]
pub(crate) struct ModuleTable {
    known: VecDeque<Known>,
}

struct Known {
    origin: String,
    hash: ModuleHash,
    attempt: Attempt,
}

impl ModuleTable {
    /// The run of module `hash` of `origin` that is on its way and takes pages, else a new one;
    /// it is then the module asked for last. A run whose address failed is not among those known
    /// any more when another begins: it goes on for its own pages.
    fn attempt(&mut self, origin: &str, hash: ModuleHash) -> Attempt {
        let at = self
            .known
            .iter()
            .position(|k| k.hash == hash && k.origin == origin);
        let found = at
            .and_then(|i| self.known.remove(i))
            .map(|k| k.attempt)
            .filter(|a| a.run.borrow().stage.takes_pages());
        let attempt = found.unwrap_or_else(Attempt::new);
        self.known.push_back(Known {
            origin: origin.to_owned(),
            hash,
            attempt: attempt.clone(),
        });
        attempt
    }

    /// Forgets the modules nobody waits for that never came, and the settled ones over the
    /// bound.
    fn trim(&mut self) {
        self.known
            .retain(|k| !matches!(k.attempt.run.borrow().stage, Stage::Absent));
        let settled = |k: &Known| k.attempt.run.borrow().settled();
        let mut over =
            (self.known.iter().filter(|k| settled(k)).count()).saturating_sub(MAX_SETTLED_MODULES);
        self.known.retain(|k| {
            let goes = over > 0 && settled(k);
            over -= usize::from(goes);
            !goes
        });
    }

    /// How module `hash` of `origin` stands.
    pub(crate) fn state(&self, origin: &str, hash: ModuleHash) -> ModuleState {
        self.known
            .iter()
            .find(|k| k.hash == hash && k.origin == origin)
            .map_or(ModuleState::Absent, |k| k.attempt.run.borrow().state())
    }

    /// The modules of `origin` it knows, the one asked for last first.
    pub(crate) fn of(&self, origin: &str) -> Vec<(ModuleHash, ModuleState)> {
        self.known
            .iter()
            .rev()
            .filter(|k| k.origin == origin)
            .map(|k| (k.hash, k.attempt.run.borrow().state()))
            .collect()
    }
}

/// A page's place in a run: given up when it goes, on every outcome.
struct Place<'a> {
    shared: &'a Shared,
    attempt: Attempt,
    id: u64,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.attempt.wakers.remove(self.id);
        self.attempt.go(Move::Leave(self.id));
        self.shared.module_table.borrow_mut().trim();
    }
}

/// The module `wanted`, compiled by `engine`: see [`crate::Runtime::compiled_module`].
pub(crate) async fn compiled(
    shared: &Shared,
    engine: &dyn GuestEngine,
    wanted: Wanted<'_>,
    bytes: impl Future<Output = Option<Compressed>>,
    stats: &TransferStats,
    mut step: impl FnMut(ModuleStep) -> bool,
) -> Result<Rc<dyn GuestModule>, ModuleError> {
    let place = join(shared, engine, wanted);
    let attempt = &place.attempt;
    let mut bytes = pin!(bytes);
    // What it told the page last.
    let mut told: Option<ModuleStep> = None;
    let mut tell = move |said: ModuleStep, size: usize| {
        if told == Some(said) {
            return true;
        }
        told = Some(said);
        if let ModuleStep::Verified(from) = said {
            stats.add_module(from, size);
        }
        step(said)
    };
    std::future::poll_fn(|cx| {
        attempt.wakers.set(place.id, cx.waker());
        loop {
            let next = attempt.run.borrow_mut().next_for(place.id);
            match next {
                Next::Done(outcome) => {
                    let last = match outcome.verified {
                        Some((from, size)) => (ModuleStep::Verified(from), size),
                        // The address gave nothing, maybe before this page's stream did not.
                        None => (ModuleStep::Awaiting(Awaiting::Address), 0),
                    };
                    if !tell(last.0, last.1) {
                        return Poll::Ready(Err(ModuleError::LeftOff));
                    }
                    return Poll::Ready(outcome.module);
                }
                Next::Compile { from, size } => {
                    if !tell(ModuleStep::Verified(from), size) {
                        return Poll::Ready(Err(ModuleError::LeftOff));
                    }
                }
                Next::Await { at, ask } => {
                    if !tell(ModuleStep::Awaiting(at), 0) {
                        return Poll::Ready(Err(ModuleError::LeftOff));
                    }
                    if ask {
                        attempt.go(Move::Ask {
                            by: place.id,
                            fetch: fetch(shared, wanted, stats),
                        });
                    }
                    if at == Awaiting::Stream
                        && let Poll::Ready(came) = bytes.as_mut().poll(cx)
                    {
                        let checked = came.and_then(|c| {
                            shared
                                .accept_module(wanted.origin, wanted.hash, wanted.size, &c)
                                .ok()
                        });
                        attempt.go(match checked {
                            Some(module) => verified(engine, ModuleFrom::Stream, place.id, module),
                            None => Move::StreamOver(place.id),
                        });
                        continue;
                    }
                }
                Next::Wait => {}
            }
            if !carry_on(shared, engine, wanted.origin, attempt) {
                return Poll::Pending;
            }
        }
    })
    .await
}

/// A place for a page that asks for `wanted`, in the run on its way or in a new one, which
/// begins with the bytes the runtime holds.
fn join<'a>(shared: &'a Shared, engine: &dyn GuestEngine, wanted: Wanted<'_>) -> Place<'a> {
    let Wanted {
        origin, hash, size, ..
    } = wanted;
    let attempt = shared.module_table.borrow_mut().attempt(origin, hash);
    let (id, new) = {
        let mut run = attempt.run.borrow_mut();
        run.next += 1;
        (run.next, matches!(run.stage, Stage::Absent))
    };
    let place = Place {
        shared,
        attempt,
        id,
    };
    place.attempt.go(Move::Join(Asker {
        id,
        awaits: wanted.bytes,
        outcome: None,
    }));
    if new {
        let held = shared.modules.borrow_mut().get(origin, hash, size);
        place.attempt.go(match held {
            Some((module, from)) => verified(engine, from, id, module),
            None => Move::Begin,
        });
    }
    place
}

fn verified(engine: &dyn GuestEngine, from: ModuleFrom, by: u64, module: VerifiedModule) -> Move {
    Move::Verified {
        from,
        by,
        size: module.bytes().len(),
        compile: engine.compile(module),
    }
}

/// The request for the module's bytes at its address, counted in the transfer log of the page
/// that needed it first.
fn fetch(shared: &Shared, wanted: Wanted<'_>, stats: &TransferStats) -> Fetching {
    let fetcher = shared.fetcher.clone();
    let limits = shared.limits.guest;
    let origin = wanted.origin.to_owned();
    let (hash, size) = (wanted.hash, wanted.size);
    let stats = stats.clone();
    Box::pin(
        async move { guest::fetch_module(&*fetcher, &origin, hash, size, &limits, &stats).await },
    )
}

/// Polls the run's work, for all of its pages; whether it moved the run.
fn carry_on(shared: &Shared, engine: &dyn GuestEngine, origin: &str, attempt: &Attempt) -> bool {
    let Some(work) = attempt.run.borrow_mut().take_work() else {
        return false;
    };
    let mut out = Out {
        attempt,
        lost: Some(work.given_up()),
    };
    let waker = Waker::from(attempt.wakers.clone());
    let cx = &mut Context::from_waker(&waker);
    let mv = match work {
        Work::Fetch(by, mut fetch) => match fetch.as_mut().poll(cx) {
            Poll::Pending => {
                attempt.run.borrow_mut().put_back(Work::Fetch(by, fetch));
                out.lost = None;
                return false;
            }
            Poll::Ready(Ok(module)) => {
                shared.modules.borrow_mut().keep(origin, &module);
                verified(engine, ModuleFrom::Fetched, by, module)
            }
            Poll::Ready(Err(e)) => Move::NotFetched(e),
        },
        Work::Compile(mut compile) => match compile.as_mut().poll(cx) {
            Poll::Pending => {
                attempt.run.borrow_mut().put_back(Work::Compile(compile));
                out.lost = None;
                return false;
            }
            Poll::Ready(answer) => Move::Compiled(answer),
        },
    };
    out.lost = None;
    attempt.go(mv)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn never<T: 'static>() -> LocalFuture<T> {
        Box::pin(std::future::pending())
    }

    fn join(id: u64, awaits: Awaiting) -> Move {
        Move::Join(Asker {
            id,
            awaits,
            outcome: None,
        })
    }

    fn verified(by: u64) -> Move {
        Move::Verified {
            from: ModuleFrom::Fetched,
            by,
            size: 1,
            compile: never(),
        }
    }

    fn ask(by: u64) -> Move {
        Move::Ask { by, fetch: never() }
    }

    fn refused() -> Result<Rc<dyn GuestModule>, StopReason> {
        Err(StopReason::Invalid("no".into()))
    }

    /// A run with one page, moved by `moves`, each of which applies.
    fn run(moves: impl IntoIterator<Item = Move>) -> Run {
        let mut run = Run::new();
        assert!(run.apply(join(1, Awaiting::Address)));
        for mv in moves {
            assert!(run.apply(mv));
        }
        run
    }

    #[test]
    fn a_move_that_does_not_fit_how_a_run_stands_changes_nothing() {
        let not_found = || Move::NotFetched(ModuleFetchError::Status(404));
        type Moves = Vec<fn() -> Move>;
        let fetching: Moves = vec![|| Move::Begin];
        let asked: Moves = vec![|| Move::Begin, || ask(1)];
        let compiling: Moves = vec![|| Move::Begin, || verified(1)];
        let failed: Moves = vec![|| Move::Begin, || verified(1), || Move::Compiled(refused())];
        let made = |moves: &Moves| run(moves.iter().map(|m| m()));
        for (moves, name, strays) in [
            (
                &fetching,
                "fetching",
                vec![Move::Begin, not_found(), Move::Compiled(refused())],
            ),
            (&asked, "fetching", vec![Move::Begin, ask(1)]),
            (
                &compiling,
                "compiling",
                vec![
                    Move::Begin,
                    ask(1),
                    not_found(),
                    verified(1),
                    Move::StreamOver(1),
                ],
            ),
            (
                &failed,
                "failed",
                vec![
                    Move::Begin,
                    ask(1),
                    not_found(),
                    verified(1),
                    Move::StreamOver(1),
                    Move::Compiled(refused()),
                    // It ended: the next page starts another.
                    join(2, Awaiting::Address),
                ],
            ),
        ] {
            for stray in strays {
                let mut run = made(moves);
                let stood = run.state();
                assert_eq!(stood.name(), name);
                assert!(!run.apply(stray));
                assert_eq!(run.state(), stood);
                assert_eq!(run.askers.len(), 1);
            }
        }
    }

    #[test]
    fn a_run_whose_address_failed_goes_on_for_its_own_pages_only() {
        let mut run = run([
            Move::Begin,
            join(2, Awaiting::Stream),
            ask(1),
            Move::NotFetched(ModuleFetchError::Status(503)),
        ]);
        assert_eq!(run.state().name(), "fetching");
        assert!(!run.apply(join(3, Awaiting::Address)));
        assert!(!run.apply(join(3, Awaiting::Stream)));
        assert_eq!(run.askers.len(), 2);
        assert!(run.apply(verified(2)));
        assert_eq!(run.state().name(), "compiling");
    }

    #[test]
    fn a_run_whose_pages_all_went_is_absent_and_one_that_ended_stays_as_it_ended() {
        for (moves, after) in [
            (vec![Move::Begin], "absent"),
            (vec![Move::Begin, ask(1)], "absent"),
            (vec![Move::Begin, verified(1)], "absent"),
            (
                vec![Move::Begin, verified(1), Move::Compiled(refused())],
                "failed",
            ),
        ] {
            let mut run = run(moves);
            assert!(run.apply(join(2, Awaiting::Address)) || run.settled());
            assert!(run.apply(Move::Leave(1)));
            assert!(run.apply(Move::Leave(2)));
            assert_eq!(run.state().name(), after);
            assert!(run.take_work().is_none(), "its work went along");
        }
    }

    #[test]
    fn a_page_has_one_waker_and_none_once_it_went() {
        let wakers = Arc::new(Wakers::default());
        for _ in 0..3 {
            wakers.set(1, Waker::noop());
            wakers.set(2, Waker::noop());
        }
        assert_eq!(wakers.list().len(), 2);
        wakers.remove(1);
        assert_eq!(wakers.list().len(), 1);
        wakers.clone().wake();
        assert!(wakers.list().is_empty());
    }
}
