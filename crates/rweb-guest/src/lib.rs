//! Runs rweb guest pages (core WebAssembly modules that follow `docs/GUEST.md`) on Wasmtime:
//! the native implementation of `rweb_host::guest`'s engine traits (which the client runtime
//! re-exports as `rweb_runtime::guest`).
//!
//! - **Off the caller's thread.** Compiling runs on a thread of its own, and each instance
//!   lives on a thread of its own that owns its store; the caller gets futures that complete
//!   when the thread answers, so nothing blocks the thread that drives the page.
//! - **Compiling fast.** Cranelift compiles a module's functions in parallel, on the engine's
//!   own thread pool (one thread fewer than the machine has cores, so one stays free for the
//!   thread that draws), at optimisation level `none` ([`OPT_LEVEL`]): a page's first frame
//!   waits on its compile, and its handlers are short.
//! - **Bounded compiling.** At most [`MAX_CONCURRENT_COMPILES`] modules compile at once per
//!   engine (all the browser's tabs share one); the others wait their turn in the order they
//!   asked ([`CompileGate`]). A compile whose caller went away while it waited never starts;
//!   one that started finishes on its thread and keeps its turn until then, so the bound is on
//!   the work actually running.
//! - **Features.** Exactly the contract's WebAssembly feature set ([`FEATURES`]), every switch
//!   set here rather than inherited from Wasmtime's defaults: a module using anything else is
//!   refused as invalid before any of its code runs.
//! - **Time.** Every call (and instantiation, which may run a module's start function) has a
//!   deadline in epochs; a ticker thread advances the epoch while any deadline runs (and sleeps
//!   otherwise), so a guest that runs too long traps (`StopReason::Budget`).
//! - **Memory and tables**, bounded for the whole instance: one memory, whose growth past the
//!   page's limit traps (`StopReason::Memory`, as does an initial memory over it); at most
//!   [`MAX_TABLES`] tables (more are refused as invalid) with at most [`MAX_TABLE_ELEMENTS`]
//!   elements between them; one instance per store.
//! - **Bytes.** Every length the guest gives (a buffer from `rweb_alloc`, a range passed to
//!   `rweb.output`, the output so far) is checked against the memory's size and the limits
//!   before anything is allocated or copied.
//! - **Compiled modules** are kept in memory by hash (at most [`DEFAULT_CACHE_CAPACITY`], the
//!   one asked for longest ago dropped first), a compile whose caller went away while it ran
//!   included. Nothing is cached on disk, and modules are only ever compiled from their bytes
//!   (no precompiled code is loaded).
//!
//! The engine uses Wasmtime's safe API only, with Cranelift and without WASI, the component
//! model or async support.
//!
//! With the feature `test-support` (for tests, off by default) a test can hold the clock the
//! deadlines are on, so that only a call that never ends is ever stopped for time.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::task::{Context, Poll, Waker};
use std::thread::JoinHandle;
use std::time::Duration;

use rweb_host::LocalFuture;
use rweb_host::guest::{
    self as contract, CallFailed, CallOutput, Export, ExternKind, GuestEngine, GuestInstance,
    GuestModule, InstanceLimits, ModuleHash, StopReason, ValKind, VerifiedModule,
};
use wasmtime::{
    Caller, Config, Engine, ExternType, Instance, Linker, Memory, Module, ResourceLimiter, Store,
    Trap, TypedFunc, ValType, WasmFeatures,
};

/// How many compiled modules an engine keeps by default.
pub const DEFAULT_CACHE_CAPACITY: usize = 16;

/// The most modules one engine compiles at once. One: each compile already spreads over the
/// engine's whole pool, so a second at once would only split the threads between the two and
/// delay the first (the one its tab usually waits on) for little gain in total.
pub const MAX_CONCURRENT_COMPILES: usize = 1;

/// Cranelift's optimisation level. `none` compiles faster than `speed` and runs compute-heavy
/// code slower; guest handlers are short, and a page's first frame waits on the compile.
pub const OPT_LEVEL: wasmtime::OptLevel = wasmtime::OptLevel::None;

/// How often the ticker advances the epoch. A call's deadline is its time budget in ticks.
const TICK: Duration = Duration::from_millis(5);

/// The stack of each instance's thread (Wasmtime's own limit on WebAssembly's stack is
/// smaller, so a deep recursion traps rather than overflowing this).
const INSTANCE_STACK_BYTES: usize = 8 * 1024 * 1024;

/// The most tables a guest may declare (`docs/GUEST.md`, section 6).
pub const MAX_TABLES: usize = contract::MAX_TABLES;

/// The most elements a guest's tables may hold between them.
pub const MAX_TABLE_ELEMENTS: usize = contract::MAX_TABLE_ELEMENTS;

/// The guest contract's WebAssembly features (`docs/GUEST.md`, section 1): WebAssembly 1.0
/// with mutable globals, and sign extension, saturating float-to-int conversion, multiple
/// values, bulk memory and reference types (with `funcref` only: no host reference can reach
/// a guest, and `externref` needs Wasmtime's GC support, which this engine leaves out). That
/// is what Rust and AssemblyScript emit for a plain `wasm32` target and what every current
/// major browser accepts. Everything else is off, whatever Wasmtime enables by default; the
/// set only grows with a new contract level.
pub const FEATURES: WasmFeatures = WasmFeatures::FLOATS
    .union(WasmFeatures::MUTABLE_GLOBAL)
    .union(WasmFeatures::SIGN_EXTENSION)
    .union(WasmFeatures::SATURATING_FLOAT_TO_INT)
    .union(WasmFeatures::MULTI_VALUE)
    .union(WasmFeatures::BULK_MEMORY)
    .union(WasmFeatures::REFERENCE_TYPES);

/// The native guest engine: Wasmtime with Cranelift. See the crate documentation.
#[derive(Clone)]
pub struct WasmtimeEngine {
    shared: Arc<Shared>,
}

struct Shared {
    engine: Engine,
    /// Where compiles run their parallel work.
    pool: rayon::ThreadPool,
    cache: Mutex<ModuleCache>,
    ticker: Ticker,
    gate: Arc<CompileGate>,
}

/// Turns to compile: at most `max` at once, the rest waiting in the order they asked. One
/// state, changed only under its lock; a [`Turn`] is held from the start of a compile to its
/// end (on its thread), and dropping it, on any outcome, hands the turn to the oldest waiter.
pub struct CompileGate {
    max: usize,
    state: Mutex<GateState>,
}

#[derive(Default)]
struct GateState {
    /// Turns held now.
    running: usize,
    /// Tickets waiting, oldest first, with the waker of the future that holds each.
    waiting: VecDeque<(u64, Option<Waker>)>,
    next_ticket: u64,
}

/// A turn to compile; dropping it ends the turn.
pub struct Turn(Arc<CompileGate>);

impl Drop for Turn {
    fn drop(&mut self) {
        let mut s = self.0.lock();
        s.running = s.running.saturating_sub(1);
        if let Some((_, Some(w))) = s.waiting.front_mut().map(|(t, w)| (*t, w.take())) {
            w.wake();
        }
    }
}

impl CompileGate {
    /// A gate letting `max` compiles run at once (at least one).
    pub fn new(max: usize) -> Arc<Self> {
        Arc::new(Self {
            max: max.max(1),
            state: Mutex::new(GateState::default()),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Turns held now.
    pub fn running(&self) -> usize {
        self.lock().running
    }

    /// Callers waiting for a turn.
    pub fn waiting(&self) -> usize {
        self.lock().waiting.len()
    }

    /// Waits for a turn: at once when one is free and nobody waits, else after everyone who
    /// asked before. Dropping the future while it waits gives up its place.
    pub fn turn(self: &Arc<Self>) -> TurnFuture {
        let ticket = {
            let mut s = self.lock();
            s.next_ticket += 1;
            let t = s.next_ticket;
            s.waiting.push_back((t, None));
            t
        };
        TurnFuture {
            gate: self.clone(),
            ticket: Some(ticket),
        }
    }
}

/// The future of [`CompileGate::turn`].
pub struct TurnFuture {
    gate: Arc<CompileGate>,
    /// Its place in the queue, until it got its turn.
    ticket: Option<u64>,
}

impl Future for TurnFuture {
    type Output = Turn;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Turn> {
        let Some(ticket) = self.ticket else {
            // Polled after it gave its turn out: never happens with a well-behaved caller.
            return Poll::Pending;
        };
        let mut s = self.gate.lock();
        let first = s.waiting.front().map(|(t, _)| *t) == Some(ticket);
        if first && s.running < self.gate.max {
            s.waiting.pop_front();
            s.running += 1;
            // The next in line may have a turn too.
            if s.running < self.gate.max
                && let Some((_, Some(w))) = s.waiting.front_mut().map(|(t, w)| (*t, w.take()))
            {
                w.wake();
            }
            drop(s);
            self.ticket = None;
            return Poll::Ready(Turn(self.gate.clone()));
        }
        if let Some(entry) = s.waiting.iter_mut().find(|(t, _)| *t == ticket) {
            entry.1 = Some(cx.waker().clone());
        }
        Poll::Pending
    }
}

impl Drop for TurnFuture {
    fn drop(&mut self) {
        let Some(ticket) = self.ticket else { return };
        let mut s = self.gate.lock();
        let was_first = s.waiting.front().map(|(t, _)| *t) == Some(ticket);
        s.waiting.retain(|(t, _)| *t != ticket);
        // It gave up the head of the queue: the next one may go now.
        if was_first
            && s.running < self.gate.max
            && let Some((_, Some(w))) = s.waiting.front_mut().map(|(t, w)| (*t, w.take()))
        {
            w.wake();
        }
    }
}

/// Compiled modules by hash, the one asked for longest ago first out.
struct ModuleCache {
    capacity: usize,
    modules: HashMap<ModuleHash, Module>,
    /// The hashes of `modules`, the one asked for last at the back.
    order: VecDeque<ModuleHash>,
}

impl ModuleCache {
    /// The module compiled from the bytes with `hash`, if it is kept; it is then the last one
    /// asked for.
    fn get(&mut self, hash: &ModuleHash) -> Option<Module> {
        let module = self.modules.get(hash).cloned()?;
        self.order.retain(|h| h != hash);
        self.order.push_back(*hash);
        Some(module)
    }

    fn insert(&mut self, hash: ModuleHash, module: Module) {
        if self.capacity == 0 || self.modules.contains_key(&hash) {
            return;
        }
        while self.modules.len() >= self.capacity {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.modules.remove(&oldest);
        }
        self.modules.insert(hash, module);
        self.order.push_back(hash);
    }
}

/// Advances an engine's epoch every [`TICK`] while a deadline runs, and sleeps without waking
/// while none does.
///
/// Pausing the epoch between deadlines is sound: a deadline is set relative to the current
/// epoch (`Store::set_epoch_deadline` adds its ticks to it) when an instantiation or a call
/// begins, and the epoch only matters to code that runs under a deadline. While no deadline
/// runs, no guest code runs, so where the epoch stands changes no outcome; the next deadline
/// counts its ticks from wherever it stopped.
struct Ticker {
    clock: Arc<Clock>,
    thread: Option<JoinHandle<()>>,
}

/// The ticker's state, in one place: how many deadlines run, and whether to stop. The ticker
/// thread waits on `changed`, which is told when the count leaves zero, when it must stop and
/// when a test lets time pass.
struct Clock {
    state: Mutex<ClockState>,
    changed: Condvar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClockState {
    /// Instantiations and calls whose deadline is running.
    running: usize,
    /// The engine is gone: the thread ends.
    stop: bool,
    /// A test holds time: no tick comes (only feature `test-support` sets it).
    held: bool,
}

/// What the ticker thread does next, decided from the state alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// End the thread.
    Stop,
    /// No deadline runs, or time is held: wait until told, without a timeout.
    Sleep,
    /// A deadline runs: wait one tick, then advance the epoch if one still runs.
    Tick,
}

impl ClockState {
    fn step(self) -> Step {
        if self.stop {
            Step::Stop
        } else if self.running == 0 || self.held {
            Step::Sleep
        } else {
            Step::Tick
        }
    }
}

impl Clock {
    fn lock(&self) -> std::sync::MutexGuard<'_, ClockState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A running deadline, counted until the guard drops (on every outcome: a return, a trap,
    /// an error, a panic unwinding the thread).
    fn begin(&self) -> Deadline<'_> {
        let mut s = self.lock();
        s.running += 1;
        if s.running == 1 {
            self.changed.notify_all();
        }
        Deadline(self)
    }

    /// The ticker thread's loop.
    fn run(&self, engine: &Engine) {
        let mut s = self.lock();
        loop {
            match s.step() {
                Step::Stop => return,
                Step::Sleep => {
                    s = self.changed.wait(s).unwrap_or_else(PoisonError::into_inner);
                }
                Step::Tick => {
                    let (guard, waited) = self
                        .changed
                        .wait_timeout(s, TICK)
                        .unwrap_or_else(PoisonError::into_inner);
                    s = guard;
                    // A wake before the tick (only a stop wakes this wait) advances nothing.
                    if waited.timed_out() && s.step() == Step::Tick {
                        engine.increment_epoch();
                    }
                }
            }
        }
    }
}

/// One running deadline; dropping it ends it.
struct Deadline<'a>(&'a Clock);

impl Drop for Deadline<'_> {
    fn drop(&mut self) {
        let mut s = self.0.lock();
        s.running = s.running.saturating_sub(1);
    }
}

impl Ticker {
    fn start(engine: Engine) -> Result<Self, String> {
        let clock = Arc::new(Clock {
            state: Mutex::new(ClockState {
                running: 0,
                stop: false,
                held: false,
            }),
            changed: Condvar::new(),
        });
        let thread_clock = clock.clone();
        let thread = std::thread::Builder::new()
            .name("rweb-guest-epoch".into())
            .spawn(move || thread_clock.run(&engine))
            .map_err(|e| format!("the epoch thread cannot start: {e}"))?;
        Ok(Self {
            clock,
            thread: Some(thread),
        })
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        self.clock.lock().stop = true;
        self.clock.changed.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl WasmtimeEngine {
    /// An engine keeping at most [`DEFAULT_CACHE_CAPACITY`] compiled modules.
    pub fn new() -> Result<Self, String> {
        Self::with_cache_capacity(DEFAULT_CACHE_CAPACITY)
    }

    /// An engine keeping at most `capacity` compiled modules (0 keeps none).
    pub fn with_cache_capacity(capacity: usize) -> Result<Self, String> {
        let mut config = Config::new();
        // Every feature off, then exactly the contract's on: nothing comes from Wasmtime's
        // defaults, which change between releases.
        config.wasm_features(WasmFeatures::all(), false);
        config.wasm_features(FEATURES, true);
        // Off with relaxed SIMD itself; were it ever on, its results must not differ by machine.
        config.relaxed_simd_deterministic(true);
        config.epoch_interruption(true);
        config.max_wasm_stack(512 * 1024);
        config.cranelift_opt_level(OPT_LEVEL);
        config.cranelift_regalloc_algorithm(wasmtime::RegallocAlgorithm::Backtracking);
        config.parallel_compilation(true);
        let engine = Engine::new(&config).map_err(|e| format!("{e}"))?;
        let threads = std::thread::available_parallelism()
            .map_or(1, |n| n.get())
            .saturating_sub(1)
            .max(1);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("rweb-guest-compile-{i}"))
            .build()
            .map_err(|e| format!("no compile threads: {e}"))?;
        let ticker = Ticker::start(engine.clone())?;
        Ok(Self {
            shared: Arc::new(Shared {
                engine,
                pool,
                cache: Mutex::new(ModuleCache {
                    capacity,
                    modules: HashMap::new(),
                    order: VecDeque::new(),
                }),
                ticker,
                gate: CompileGate::new(MAX_CONCURRENT_COMPILES),
            }),
        })
    }

    /// How many instantiations and calls have a deadline running now (the epoch advances only
    /// while this is above zero).
    pub fn running_deadlines(&self) -> usize {
        self.shared.ticker.clock.lock().running
    }

    /// Its compile gate (how many compiles run and wait now).
    pub fn compile_gate(&self) -> &Arc<CompileGate> {
        &self.shared.gate
    }

    /// How many compiled modules it keeps now.
    pub fn cached_modules(&self) -> usize {
        self.shared.cache().modules.len()
    }

    /// An engine whose time is held ([`WasmtimeEngine::hold_time`]) from the start.
    #[cfg(feature = "test-support")]
    pub fn with_time_held() -> Result<Self, String> {
        let engine = Self::new()?;
        engine.hold_time();
        Ok(engine)
    }

    /// Holds the clock the time budgets are on: however long a call takes, it comes no nearer to
    /// its deadline until [`WasmtimeEngine::let_time_pass`]. A call that never ends then runs
    /// until time passes.
    #[cfg(feature = "test-support")]
    pub fn hold_time(&self) {
        self.shared.ticker.clock.lock().held = true;
    }

    /// Lets the clock the time budgets are on run again.
    #[cfg(feature = "test-support")]
    pub fn let_time_pass(&self) {
        let clock = &self.shared.ticker.clock;
        clock.lock().held = false;
        clock.changed.notify_all();
    }
}

impl Shared {
    fn cache(&self) -> std::sync::MutexGuard<'_, ModuleCache> {
        self.cache.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl std::fmt::Debug for WasmtimeEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WasmtimeEngine")
            .field("cached_modules", &self.cached_modules())
            .finish_non_exhaustive()
    }
}

impl GuestEngine for WasmtimeEngine {
    fn compile(
        &self,
        module: VerifiedModule,
    ) -> LocalFuture<Result<Rc<dyn GuestModule>, StopReason>> {
        let hash = module.hash();
        let shared = self.shared.clone();
        let cached = shared.cache().get(&hash);
        if let Some(compiled) = cached {
            return Box::pin(async move { wrap(shared, compiled) });
        }
        Box::pin(async move {
            let turn = shared.gate.turn().await;
            // Compiled by someone else while this one waited.
            let cached = shared.cache().get(&hash);
            if let Some(compiled) = cached {
                return wrap(shared, compiled);
            }
            let (reply, answer) = oneshot();
            let bytes = module.bytes().clone();
            let of_thread = shared.clone();
            std::thread::Builder::new()
                .name("rweb-guest-compile".into())
                .spawn(move || {
                    let shared = of_thread;
                    // Inside the pool, Cranelift's parallel work runs on its threads (a panic
                    // comes back to this thread, which then drops the reply).
                    let compiled = shared.pool.install(|| compile(&shared.engine, &bytes));
                    // Kept before the turn ends: whoever has the next one finds it, even when
                    // nobody waits for the answer any more.
                    if let Ok(module) = &compiled {
                        shared.cache().insert(hash, module.clone());
                    }
                    reply.send(compiled);
                    // The turn ends with the work.
                    drop(turn);
                })
                .map_err(|e| StopReason::Engine(format!("no compile thread: {e}")))?;
            let compiled = answer.await??;
            wrap(shared, compiled)
        })
    }
}

fn wrap(shared: Arc<Shared>, module: Module) -> Result<Rc<dyn GuestModule>, StopReason> {
    Ok(Rc::new(Compiled { shared, module }))
}

/// Compiles `bytes` and checks the module's imports and exports against the contract.
fn compile(engine: &Engine, bytes: &[u8]) -> Result<Module, StopReason> {
    let module = Module::new(engine, bytes).map_err(|e| StopReason::Invalid(format!("{e:#}")))?;
    let imports: Vec<(String, String, ExternKind)> = module
        .imports()
        .map(|i| (i.module().to_owned(), i.name().to_owned(), kind(&i.ty())))
        .collect();
    let exports: Vec<(String, ExternKind)> = module
        .exports()
        .map(|e| (e.name().to_owned(), kind(&e.ty())))
        .collect();
    contract::check_interface(&imports, &exports)?;
    // The contract's bounds that the module alone decides. More than one memory cannot pass
    // validation (multiple memories are outside the feature set); checked again here.
    let needs = module.resources_required();
    if needs.num_memories > 1 {
        return Err(StopReason::Invalid(format!(
            "the module declares {} memories; a guest has one",
            needs.num_memories
        )));
    }
    if needs.num_tables as usize > MAX_TABLES {
        return Err(StopReason::Invalid(format!(
            "the module declares {} tables; a guest may have at most {MAX_TABLES}",
            needs.num_tables
        )));
    }
    Ok(module)
}

fn kind(ty: &ExternType) -> ExternKind {
    let val = |v: ValType| {
        if matches!(v, ValType::I32) {
            ValKind::I32
        } else {
            ValKind::Other
        }
    };
    match ty {
        ExternType::Func(f) => ExternKind::Func {
            params: f.params().map(val).collect(),
            results: f.results().map(val).collect(),
        },
        ExternType::Memory(m) if !m.is_64() && !m.is_shared() => ExternKind::Memory,
        ExternType::Memory(_) => ExternKind::Other,
        ExternType::Table(_) => ExternKind::Table,
        ExternType::Global(_) => ExternKind::Global,
        ExternType::Tag(_) => ExternKind::Other,
    }
}

/// A compiled module.
struct Compiled {
    shared: Arc<Shared>,
    module: Module,
}

impl GuestModule for Compiled {
    fn instantiate(
        &self,
        limits: InstanceLimits,
    ) -> LocalFuture<Result<Rc<dyn GuestInstance>, StopReason>> {
        let (jobs, inbox) = mpsc::channel::<Job>();
        let (reply, answer) = oneshot();
        let shared = self.shared.clone();
        let module = self.module.clone();
        let spawned = std::thread::Builder::new()
            .name("rweb-guest-instance".into())
            .stack_size(INSTANCE_STACK_BYTES)
            .spawn(move || instance_thread(&shared, &module, limits, &reply, &inbox));
        let shared = self.shared.clone();
        Box::pin(async move {
            spawned.map_err(|e| StopReason::Engine(format!("no instance thread: {e}")))?;
            answer.await??;
            let instance: Rc<dyn GuestInstance> = Rc::new(Running {
                jobs,
                _shared: shared,
            });
            Ok(instance)
        })
    }
}

/// One call for an instance's thread.
struct Job {
    export: Export,
    input: Vec<u8>,
    reply: Reply<Result<CallOutput, CallFailed>>,
}

/// An instance, living on its thread; dropping this ends the thread after its current call.
struct Running {
    jobs: mpsc::Sender<Job>,
    _shared: Arc<Shared>,
}

impl GuestInstance for Running {
    fn call(&self, export: Export, input: Vec<u8>) -> LocalFuture<Result<CallOutput, CallFailed>> {
        let (reply, answer) = oneshot();
        let sent = self.jobs.send(Job {
            export,
            input,
            reply,
        });
        Box::pin(async move {
            sent.map_err(|_| StopReason::Engine("the instance's thread ended".into()))?;
            answer.await.map_err(CallFailed::from)?
        })
    }
}

/// What a store holds besides the instance.
struct Data {
    limiter: Limiter,
    output: Vec<u8>,
    max_output: usize,
    /// Whether an export call is running (`rweb.output` traps outside one).
    in_call: bool,
    /// Whether the guest went past the output limit (the trap that follows is that).
    output_overflow: bool,
}

/// Bounds a guest's memory and tables for the whole instance, and remembers when it went past
/// a bound (the trap that follows is that).
struct Limiter {
    max_memory: usize,
    /// The elements of all the instance's tables, as granted.
    table_elements: usize,
    /// The last table growth granted, as (current, desired), until the next one: undone if
    /// the growth then fails.
    granted: Option<(usize, usize)>,
    /// The guest went past its memory or table bound.
    over: bool,
}

impl ResourceLimiter for Limiter {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if desired > self.max_memory {
            self.over = true;
            return Err(wasmtime::Error::msg("the page's memory limit"));
        }
        Ok(true)
    }

    /// Called for each table when it is made (from 0 to its initial size) and when it grows;
    /// the bound is on all the tables together.
    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        self.granted = None;
        let total = self
            .table_elements
            .saturating_sub(current)
            .saturating_add(desired);
        if total > MAX_TABLE_ELEMENTS {
            self.over = true;
            return Err(wasmtime::Error::msg("the guest's table limit"));
        }
        self.table_elements = total;
        self.granted = Some((current, desired));
        Ok(true)
    }

    fn table_grow_failed(&mut self, _error: wasmtime::Error) -> wasmtime::Result<()> {
        if let Some((current, desired)) = self.granted.take() {
            self.table_elements = self
                .table_elements
                .saturating_sub(desired)
                .saturating_add(current);
        }
        Ok(())
    }

    fn memories(&self) -> usize {
        1
    }

    fn tables(&self) -> usize {
        MAX_TABLES
    }

    fn instances(&self) -> usize {
        1
    }
}

/// The exports a call needs.
struct Exports {
    memory: Memory,
    alloc: TypedFunc<i32, i32>,
    start: TypedFunc<(i32, i32), i32>,
    input: TypedFunc<(i32, i32), i32>,
}

/// An instance's thread: makes the store and the instance, answers `ready`, then runs calls
/// until the instance is dropped or a call fails.
fn instance_thread(
    shared: &Shared,
    module: &Module,
    limits: InstanceLimits,
    ready: &Reply<Result<(), StopReason>>,
    inbox: &mpsc::Receiver<Job>,
) {
    let ticks = deadline_ticks(limits.time_per_call);
    let mut store = Store::new(
        &shared.engine,
        Data {
            limiter: Limiter {
                max_memory: limits.max_memory_bytes,
                table_elements: 0,
                granted: None,
                over: false,
            },
            output: Vec::new(),
            max_output: limits.max_output_bytes,
            in_call: false,
            output_overflow: false,
        },
    );
    store.limiter(|d| &mut d.limiter);
    store.epoch_deadline_trap();
    let made = {
        // The deadline ends (the guard drops) before the answer goes out.
        let _deadline = shared.ticker.clock.begin();
        store.set_epoch_deadline(ticks);
        instantiate(&mut store, &shared.engine, module)
    };
    let exports = match made {
        Ok(e) => e,
        Err(e) => {
            ready.send(Err(classify(&store, &e)));
            return;
        }
    };
    ready.send(Ok(()));
    let clock = &shared.ticker.clock;
    while let Ok(job) = inbox.recv() {
        let result = call(
            &mut store, &exports, clock, ticks, &limits, job.export, &job.input,
        );
        let failed = result.is_err();
        job.reply.send(result);
        if failed {
            // The host never calls it again; end the thread with the instance.
            return;
        }
    }
}

fn instantiate(
    store: &mut Store<Data>,
    engine: &Engine,
    module: &Module,
) -> wasmtime::Result<Exports> {
    let mut linker = Linker::new(engine);
    linker.func_wrap(contract::IMPORT_MODULE, contract::IMPORT_OUTPUT, output)?;
    let instance: Instance = linker.instantiate(&mut *store, module)?;
    let memory = instance
        .get_memory(&mut *store, contract::EXPORT_MEMORY)
        .ok_or_else(|| wasmtime::Error::msg("no memory export"))?;
    Ok(Exports {
        memory,
        alloc: instance.get_typed_func(&mut *store, contract::EXPORT_ALLOC)?,
        start: instance.get_typed_func(&mut *store, contract::EXPORT_START)?,
        input: instance.get_typed_func(&mut *store, contract::EXPORT_INPUT)?,
    })
}

/// `rweb.output(ptr, len)`: copies the guest's bytes after checking the range and the limit.
fn output(mut caller: Caller<'_, Data>, ptr: i32, len: i32) -> wasmtime::Result<()> {
    if !caller.data().in_call {
        return Err(wasmtime::Error::msg("`rweb.output` outside a call"));
    }
    let (ptr, len) = (ptr as u32 as usize, len as u32 as usize);
    let data = caller.data();
    if data.output.len().saturating_add(len) > data.max_output {
        caller.data_mut().output_overflow = true;
        return Err(wasmtime::Error::msg("the output limit"));
    }
    let Some(memory) = caller
        .get_export(contract::EXPORT_MEMORY)
        .and_then(|e| e.into_memory())
    else {
        return Err(wasmtime::Error::msg("no memory export"));
    };
    let in_bounds = ptr
        .checked_add(len)
        .is_some_and(|end| end <= memory.data_size(&caller));
    if !in_bounds {
        return Err(wasmtime::Error::msg("`rweb.output` past the end of memory"));
    }
    let bytes = &memory.data(&caller)[ptr..ptr + len];
    let mut copied = Vec::with_capacity(len);
    copied.extend_from_slice(bytes);
    caller.data_mut().output.extend_from_slice(&copied);
    Ok(())
}

/// One export call: a buffer from `rweb_alloc`, the input copied into it, the export called;
/// all of it within one deadline. A failure carries what the guest handed over before it.
fn call(
    store: &mut Store<Data>,
    exports: &Exports,
    clock: &Clock,
    ticks: u64,
    limits: &InstanceLimits,
    export: Export,
    input: &[u8],
) -> Result<CallOutput, CallFailed> {
    let result = call_inner(store, exports, clock, ticks, limits, export, input);
    let output = std::mem::take(&mut store.data_mut().output);
    match result {
        Ok(code) => Ok(CallOutput { code, output }),
        Err(reason) => Err(CallFailed { reason, output }),
    }
}

fn call_inner(
    store: &mut Store<Data>,
    exports: &Exports,
    clock: &Clock,
    ticks: u64,
    limits: &InstanceLimits,
    export: Export,
    input: &[u8],
) -> Result<i32, StopReason> {
    if input.len() > limits.max_input_bytes {
        return Err(StopReason::Engine(format!(
            "the input of a call is {} bytes, over the {}-byte limit",
            input.len(),
            limits.max_input_bytes
        )));
    }
    let len = i32::try_from(input.len())
        .map_err(|_| StopReason::Engine("the input of a call is too large".into()))?;
    // Counted from here until this returns, whichever way it does.
    let _deadline = clock.begin();
    store.set_epoch_deadline(ticks);
    store.data_mut().output.clear();
    let ptr = exports
        .alloc
        .call(&mut *store, len)
        .map_err(|e| classify(store, &e))?;
    let start = ptr as u32 as usize;
    let fits = start != 0
        && start
            .checked_add(input.len())
            .is_some_and(|end| end <= exports.memory.data_size(&*store));
    if !fits {
        return Err(StopReason::Trap(format!(
            "`rweb_alloc({len})` gave {start}, not a buffer of {len} bytes in memory"
        )));
    }
    exports
        .memory
        .write(&mut *store, start, input)
        .map_err(|e| StopReason::Trap(format!("{e}")))?;
    let func = match export {
        Export::Start => &exports.start,
        Export::Input => &exports.input,
    };
    store.data_mut().in_call = true;
    let result = func.call(&mut *store, (ptr, len));
    store.data_mut().in_call = false;
    result.map_err(|e| classify(store, &e))
}

/// Why a call (or instantiation) failed.
fn classify(store: &Store<Data>, e: &wasmtime::Error) -> StopReason {
    let data = store.data();
    if data.limiter.over {
        return StopReason::Memory;
    }
    if data.output_overflow {
        return StopReason::OutputTooLarge;
    }
    match e.downcast_ref::<Trap>() {
        Some(Trap::Interrupt) => StopReason::Budget,
        Some(trap) => StopReason::Trap(trap.to_string()),
        None => StopReason::Trap(format!("{e:#}")),
    }
}

/// `budget` in ticks of the epoch, rounded up, plus one: the epoch may advance just after the
/// deadline is set.
fn deadline_ticks(budget: Duration) -> u64 {
    let tick = TICK.as_nanos().max(1);
    let ticks = budget.as_nanos().div_ceil(tick);
    u64::try_from(ticks)
        .unwrap_or(u64::MAX)
        .saturating_add(1)
        .max(2)
}

// ---- a one-shot channel whose receiving end is a future -------------------------------------

struct Slot<T> {
    value: Option<T>,
    waker: Option<Waker>,
    /// The sending end was dropped (sent or not).
    closed: bool,
}

/// The sending end: answers once, from any thread.
struct Reply<T>(Arc<Mutex<Slot<T>>>);

/// The receiving end: a future of the answer, or of an engine failure when the sending end
/// was dropped without answering (its thread ended).
struct Answer<T>(Arc<Mutex<Slot<T>>>);

fn oneshot<T>() -> (Reply<T>, Answer<T>) {
    let slot = Arc::new(Mutex::new(Slot {
        value: None,
        waker: None,
        closed: false,
    }));
    (Reply(slot.clone()), Answer(slot))
}

impl<T> Reply<T> {
    fn send(&self, value: T) {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        slot.value = Some(value);
        if let Some(w) = slot.waker.take() {
            w.wake();
        }
    }
}

impl<T> Drop for Reply<T> {
    fn drop(&mut self) {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        slot.closed = true;
        if let Some(w) = slot.waker.take() {
            w.wake();
        }
    }
}

impl<T> Future for Answer<T> {
    type Output = Result<T, StopReason>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(v) = slot.value.take() {
            return Poll::Ready(Ok(v));
        }
        if slot.closed {
            return Poll::Ready(Err(StopReason::Engine(
                "the engine's thread ended without answering".into(),
            )));
        }
        slot.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn poll<F: Future + Unpin>(f: &mut F) -> Poll<F::Output> {
        let waker = Waker::noop();
        Pin::new(f).poll(&mut Context::from_waker(waker))
    }

    #[test]
    fn the_gate_lets_two_compile_and_the_rest_wait_in_order() {
        let gate = CompileGate::new(2);
        let (mut a, mut b, mut c, mut d) = (gate.turn(), gate.turn(), gate.turn(), gate.turn());
        let Poll::Ready(turn_a) = poll(&mut a) else {
            panic!("a free turn is taken at once")
        };
        let Poll::Ready(turn_b) = poll(&mut b) else {
            panic!("the second turn too")
        };
        // Two run: the next ones wait, the later one behind the earlier one.
        assert!(poll(&mut d).is_pending());
        assert!(poll(&mut c).is_pending());
        assert_eq!((gate.running(), gate.waiting()), (2, 2));
        drop(turn_a);
        assert!(poll(&mut d).is_pending(), "d asked after c");
        let Poll::Ready(turn_c) = poll(&mut c) else {
            panic!("c goes first")
        };
        assert!(poll(&mut d).is_pending());
        drop(turn_b);
        let Poll::Ready(turn_d) = poll(&mut d) else {
            panic!("then d")
        };
        drop((turn_c, turn_d));
        assert_eq!((gate.running(), gate.waiting()), (0, 0));
    }

    #[test]
    fn a_caller_that_leaves_while_waiting_gives_up_its_place() {
        let gate = CompileGate::new(1);
        let mut a = gate.turn();
        let Poll::Ready(turn_a) = poll(&mut a) else {
            panic!("free")
        };
        let mut b = gate.turn();
        let mut c = gate.turn();
        assert!(poll(&mut b).is_pending());
        assert!(poll(&mut c).is_pending());
        // The page that wanted b was closed: b never compiles, c is next.
        drop(b);
        assert_eq!(gate.waiting(), 1);
        drop(turn_a);
        let Poll::Ready(turn_c) = poll(&mut c) else {
            panic!("c is next")
        };
        assert_eq!((gate.running(), gate.waiting()), (1, 0));
        drop(turn_c);
    }

    #[test]
    fn a_freed_turn_wakes_the_next_waiter() {
        struct Flag(std::sync::atomic::AtomicBool);
        impl std::task::Wake for Flag {
            fn wake(self: Arc<Self>) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let gate = CompileGate::new(1);
        let mut a = gate.turn();
        let Poll::Ready(turn) = poll(&mut a) else {
            panic!("free")
        };
        let mut b = gate.turn();
        let flag = Arc::new(Flag(std::sync::atomic::AtomicBool::new(false)));
        let waker = Waker::from(flag.clone());
        assert!(
            Pin::new(&mut b)
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
        );
        drop(turn);
        assert!(flag.0.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[test]
    fn deadlines_round_up_and_never_reach_zero() {
        assert_eq!(deadline_ticks(Duration::ZERO), 2);
        assert_eq!(deadline_ticks(TICK), 2);
        assert_eq!(deadline_ticks(TICK * 3 + Duration::from_nanos(1)), 5);
        assert_eq!(deadline_ticks(Duration::MAX), u64::MAX);
    }

    #[test]
    fn the_cache_keeps_the_newest_modules() {
        let engine = Engine::default();
        let module = Module::new(&engine, b"\0asm\x01\0\0\0").unwrap();
        let mut cache = ModuleCache {
            capacity: 2,
            modules: HashMap::new(),
            order: VecDeque::new(),
        };
        let h = |b: u8| ModuleHash([b; 32]);
        cache.insert(h(1), module.clone());
        cache.insert(h(2), module.clone());
        cache.insert(h(3), module.clone());
        assert!(cache.get(&h(1)).is_none());
        assert!(cache.get(&h(2)).is_some() && cache.get(&h(3)).is_some());
        let mut none = ModuleCache {
            capacity: 0,
            ..cache
        };
        none.modules.clear();
        none.insert(h(4), module);
        assert!(none.modules.is_empty());
    }

    #[test]
    fn the_ticker_sleeps_without_a_timeout_while_no_deadline_runs() {
        let at = |running, stop| {
            let held = false;
            ClockState {
                running,
                stop,
                held,
            }
            .step()
        };
        assert_eq!(at(0, false), Step::Sleep);
        assert_eq!(at(1, false), Step::Tick);
        assert_eq!(at(2, false), Step::Tick);
        assert_eq!(at(0, true), Step::Stop);
        assert_eq!(at(3, true), Step::Stop);
    }

    #[test]
    fn no_tick_comes_while_time_is_held() {
        let held = |running, stop| {
            let held = true;
            ClockState {
                running,
                stop,
                held,
            }
            .step()
        };
        assert_eq!(held(0, false), Step::Sleep);
        assert_eq!(held(2, false), Step::Sleep);
        assert_eq!(held(2, true), Step::Stop);
    }

    #[test]
    fn deadlines_are_counted_until_their_guards_drop_on_every_outcome() {
        let clock = Clock {
            state: Mutex::new(ClockState {
                running: 0,
                stop: false,
                held: false,
            }),
            changed: Condvar::new(),
        };
        let a = clock.begin();
        let b = clock.begin();
        assert_eq!(clock.lock().running, 2);
        drop(a);
        assert_eq!(clock.lock().running, 1);
        drop(b);
        assert_eq!(clock.lock().running, 0);
        // A panic while a deadline runs ends it too.
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _d = clock.begin();
            panic!("a trap of the host's own");
        }));
        assert!(unwound.is_err());
        assert_eq!(clock.lock().running, 0);
    }

    #[test]
    fn the_engine_ticks_only_while_a_deadline_runs() {
        let engine = WasmtimeEngine::new().unwrap();
        assert_eq!(engine.running_deadlines(), 0);
        let clock = &engine.shared.ticker.clock;
        let d = clock.begin();
        assert_eq!(engine.running_deadlines(), 1);
        drop(d);
        assert_eq!(engine.running_deadlines(), 0);
        // Dropping the engine stops the thread (the drop joins it).
        drop(engine);
    }

    #[test]
    fn an_answer_whose_sender_went_away_is_an_engine_failure() {
        let (reply, answer) = oneshot::<u8>();
        drop(reply);
        let mut answer = std::pin::pin!(answer);
        let mut cx = Context::from_waker(Waker::noop());
        assert!(matches!(
            answer.as_mut().poll(&mut cx),
            Poll::Ready(Err(StopReason::Engine(_)))
        ));
    }
}
