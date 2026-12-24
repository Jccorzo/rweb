//! A guest page (`docs/GUEST.md`): a page whose logic is a core WebAssembly module that
//! follows the guest contract.
//!
//! This module holds everything about a guest page except running its code and carrying out
//! its requests:
//!
//! - its identity: the module's BLAKE3 hash ([`ModuleHash`]), and its bytes checked against it
//!   before any engine sees them ([`VerifiedModule`]);
//! - its lifecycle ([`GuestState`]), changed in one place ([`GuestState::apply`]): a guest that
//!   stopped is never called again;
//! - what crosses the contract: the input records it is called with and the output it hands
//!   back ([`rweb_view::guest`]), checked against the contract's rules and the page's limits
//!   ([`GuestLimits`]);
//! - its requests, checked against the capabilities the page was granted, then handed to its
//!   host ([`GuestHost`]) and answered as response records;
//! - its view: each batch goes to a [`ViewReader`]; a batch the reader refuses keeps the last
//!   good frame, and the guest is told to send a whole snapshot;
//! - its timers, by its host's clock ([`GuestHost::now`]): each time one is due it is called, but
//!   for a page that is not shown ([`GuestDriver::set_shown`]);
//! - its log lines (`log` records, a panic's message among them), handed to its host, at most
//!   [`contract::log::MAX_LINES`] per call and [`contract::log::MAX_LINE_BYTES`] per line, and
//!   also when the call that wrote them then failed (a trap after a panic).
//!
//! [`GuestDriver`] puts these together. Running the code is an engine's: [`GuestEngine`]
//! compiles a verified module, [`GuestModule`] instantiates it, [`GuestInstance`] calls its
//! exports. Each returns a future and moves bytes only, so an engine may run the guest on
//! another thread (the native one, crate `rweb-guest`, on Wasmtime) or in a worker of the web
//! platform (the wasm shell). The engine enforces what only it can: the time of each call and
//! the guest's memory. The core reads no clock and starts no thread.

use std::cell::RefCell;
use std::fmt;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use rweb_protocol::Capability;
use rweb_view::control::reports_change;
use rweb_view::guest::{
    self as contract, Command, Input, Logs, Output, Request, Response, Start, decode_output,
    encode_input,
};
use rweb_view::vocab::Outcome;
use rweb_view::{
    Action, Applied, BatchKind, ControlError, ControlKind, ControlValue, Controls, Element, Event,
    Focus, Left, NodeId, NodeKind, Phase, RowRange, Tree,
};

use crate::diag::Diagnostic;
use crate::queue::{InputQueue, Room};
use crate::timers::Timers;
use crate::view::{Shown, ViewBatch, ViewReader};
use crate::{LocalFuture, PageId};

// ---- identity -------------------------------------------------------------------------------

/// A guest module's identity: the BLAKE3 hash of its bytes.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModuleHash(pub [u8; 32]);

impl ModuleHash {
    /// The hash of `bytes`.
    pub fn of(bytes: &[u8]) -> Self {
        Self(*blake3::hash(bytes).as_bytes())
    }

    /// The hash written as 64 lowercase hex digits.
    pub fn parse(text: &str) -> Option<Self> {
        if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut out = [0u8; 32];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()?;
        }
        Some(Self(out))
    }
}

impl fmt::Display for ModuleHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for b in self.0 {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for ModuleHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ModuleHash({self})")
    }
}

/// A module's bytes, checked against the hash they were announced with and against the size
/// limit. The only way to make one is [`VerifiedModule::verify`], and an engine is only ever
/// given one of these.
#[derive(Clone)]
pub struct VerifiedModule {
    hash: ModuleHash,
    bytes: Arc<[u8]>,
}

impl VerifiedModule {
    /// `bytes`, if they are at most `max_bytes` long and hash to `expected`.
    pub fn verify(
        expected: ModuleHash,
        bytes: Vec<u8>,
        max_bytes: usize,
    ) -> Result<Self, StopReason> {
        if bytes.len() > max_bytes {
            return Err(StopReason::TooLarge {
                limit: max_bytes,
                actual: bytes.len(),
            });
        }
        let actual = ModuleHash::of(&bytes);
        if actual != expected {
            return Err(StopReason::HashMismatch { expected, actual });
        }
        Ok(Self {
            hash: actual,
            bytes: bytes.into(),
        })
    }

    /// Its hash.
    pub fn hash(&self) -> ModuleHash {
        self.hash
    }

    /// Its bytes.
    pub fn bytes(&self) -> &Arc<[u8]> {
        &self.bytes
    }
}

impl fmt::Debug for VerifiedModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifiedModule")
            .field("hash", &self.hash)
            .field("len", &self.bytes.len())
            .finish()
    }
}

// ---- the contract's interface ---------------------------------------------------------------

/// The import module of the contract's one import.
pub const IMPORT_MODULE: &str = "rweb";
/// The contract's one import: `output(ptr: i32, len: i32)`.
pub const IMPORT_OUTPUT: &str = "output";
/// The export that must be the guest's memory.
pub const EXPORT_MEMORY: &str = "memory";
/// `rweb_alloc(len: i32) -> i32`: a buffer of at least `len` bytes in the guest's memory.
pub const EXPORT_ALLOC: &str = "rweb_alloc";
/// `rweb_start(ptr: i32, len: i32) -> i32`: the first call, with the start record.
pub const EXPORT_START: &str = "rweb_start";
/// `rweb_input(ptr: i32, len: i32) -> i32`: every later call, with input records.
pub const EXPORT_INPUT: &str = "rweb_input";

/// A value type of a function signature, as far as the contract cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValKind {
    /// `i32`.
    I32,
    /// Any other type.
    Other,
}

/// The most tables a guest may have.
pub const MAX_TABLES: usize = 4;

/// The most elements a guest's tables may hold between them.
pub const MAX_TABLE_ELEMENTS: usize = 100_000;

/// What an import or export is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExternKind {
    /// A function with these parameter and result types.
    Func {
        /// Its parameters.
        params: Vec<ValKind>,
        /// Its results.
        results: Vec<ValKind>,
    },
    /// A memory.
    Memory,
    /// A table.
    Table,
    /// A global.
    Global,
    /// Anything else (a tag).
    Other,
}

impl ExternKind {
    fn is_func(&self, params: &[ValKind], results: &[ValKind]) -> bool {
        matches!(self, Self::Func { params: p, results: r } if p == params && r == results)
    }
}

/// Checks a module's imports (`(module, name, kind)`) and exports (`(name, kind)`) against the
/// contract, before it runs: the only import allowed is `rweb.output` as
/// `(i32, i32) -> ()`; `memory`, `rweb_alloc`, `rweb_start` and `rweb_input` must be exported
/// with their signatures. Engines call this with what the compiled module declares.
pub fn check_interface(
    imports: &[(String, String, ExternKind)],
    exports: &[(String, ExternKind)],
) -> Result<(), StopReason> {
    use ValKind::I32;
    for (module, name, kind) in imports {
        let allowed =
            module == IMPORT_MODULE && name == IMPORT_OUTPUT && kind.is_func(&[I32, I32], &[]);
        if !allowed {
            return Err(StopReason::RefusedImport {
                module: module.clone(),
                name: name.clone(),
            });
        }
    }
    type Check = fn(&ExternKind) -> bool;
    let want: [(&str, Check); 4] = [
        (EXPORT_MEMORY, |k| *k == ExternKind::Memory),
        (EXPORT_ALLOC, |k| k.is_func(&[I32], &[I32])),
        (EXPORT_START, |k| k.is_func(&[I32, I32], &[I32])),
        (EXPORT_INPUT, |k| k.is_func(&[I32, I32], &[I32])),
    ];
    for (name, ok) in want {
        match exports.iter().find(|(n, _)| n == name) {
            None => return Err(StopReason::MissingExport(name.to_owned())),
            Some((_, kind)) if !ok(kind) => {
                return Err(StopReason::WrongExport(name.to_owned()));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

// ---- engines --------------------------------------------------------------------------------

/// An export the host calls after instantiation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Export {
    /// `rweb_start`.
    Start,
    /// `rweb_input`.
    Input,
}

impl Export {
    /// The export's name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Start => EXPORT_START,
            Self::Input => EXPORT_INPUT,
        }
    }
}

/// A call that ended in an error: why, and what the guest handed to `rweb.output` before it
/// (its log lines are shown; nothing else of it takes effect).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallFailed {
    /// Why the instance cannot go on.
    pub reason: StopReason,
    /// The output handed over before the failure.
    pub output: Vec<u8>,
}

impl From<StopReason> for CallFailed {
    fn from(reason: StopReason) -> Self {
        Self {
            reason,
            output: Vec::new(),
        }
    }
}

/// What one call of an export gave back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallOutput {
    /// The export's result: 0 when the guest handled the input, anything else when it gave up.
    pub code: i32,
    /// The bytes the guest handed to `rweb.output` during the call, in order.
    pub output: Vec<u8>,
}

/// The bounds an engine enforces on one instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstanceLimits {
    /// The longest one export call may run (the engine's own measure; the core reads no
    /// clock).
    pub time_per_call: Duration,
    /// The most linear memory the guest may have, in bytes.
    pub max_memory_bytes: usize,
    /// The most bytes the guest may hand to `rweb.output` during one call.
    pub max_output_bytes: usize,
    /// The most bytes of input the host writes for one call.
    pub max_input_bytes: usize,
}

/// Compiles verified modules. An engine may keep compiled modules (by hash) to compile each
/// once.
pub trait GuestEngine {
    /// Compiles `module` and checks its imports and exports ([`check_interface`]).
    fn compile(
        &self,
        module: VerifiedModule,
    ) -> LocalFuture<Result<Rc<dyn GuestModule>, StopReason>>;
}

/// A compiled module.
pub trait GuestModule {
    /// A new instance with `limits`: its memory and tables made, nothing called yet.
    fn instantiate(
        &self,
        limits: InstanceLimits,
    ) -> LocalFuture<Result<Rc<dyn GuestInstance>, StopReason>>;
}

/// A running instance. The host never makes two calls at once and never calls an instance
/// again after a call ended in an error.
///
/// An instance that runs elsewhere (a page driven by its server) may answer one call in
/// parts: the call's first output, then each further one from [`GuestInstance::more`], each
/// checked and shown as it arrives; it may have output waiting for a call of its own
/// ([`GuestInstance::pending`]); and it may make output that no call asked for
/// ([`GuestInstance::watches`]). A WebAssembly instance does none of these.
pub trait GuestInstance {
    /// Copies `input` into a buffer from `rweb_alloc`, calls `export` with it, and returns its
    /// result and what it handed to `rweb.output`. An error says why the instance cannot go on
    /// (its time ran out, its memory limit was hit, it trapped, its output was too large), with
    /// what the guest handed over before it.
    fn call(&self, export: Export, input: Vec<u8>) -> LocalFuture<Result<CallOutput, CallFailed>>;

    /// The next part of the call that just gave its output (`None`: the call is over). Asked
    /// for until it says `None`, or the guest stopped.
    fn more(&self) -> LocalFuture<Option<Result<CallOutput, CallFailed>>> {
        Box::pin(std::future::ready(None))
    }

    /// Whether the instance has output waiting for a call even without input: the driver
    /// calls it then (with whatever input is queued, or none).
    fn pending(&self) -> bool {
        false
    }

    /// Whether the instance may make output that no call asked for, because something changes where
    /// it runs. [`GuestInstance::poll_own`] brings it.
    fn watches(&self) -> bool {
        false
    }

    /// The next output no call asked for. Polled only while no call runs and no input waits; an
    /// error is one of a call. A call may be made while it is pending: what it was waiting for is
    /// then the instance's to keep in order.
    fn poll_own(&self, cx: &mut Context<'_>) -> Poll<Result<CallOutput, CallFailed>> {
        let _ = cx;
        Poll::Pending
    }

    /// What it gave last is shown, and was a turn of its own ([`TURN_BYTES`]). How long what follows
    /// may take to come is counted from now on. Where that is for [`GuestInstance::poll_own`] to
    /// give, the instance lets the thread go before it does; between two parts of a call the driver
    /// does so.
    fn took_turn(&self) {}

    /// Whether the user may see the page. An instance that waits for changes elsewhere need not
    /// while they do not.
    fn set_shown(&self, shown: bool) {
        let _ = shown;
    }

    /// The most bytes of input one call of it carries, when that is less than its limits
    /// allow ([`InstanceLimits::max_input_bytes`]): the size of a request, for an instance that
    /// runs elsewhere. What does not fit goes with the calls after.
    fn max_input_bytes(&self) -> usize {
        usize::MAX
    }

    /// The most events one call of it carries, in however many records. What is over it goes
    /// with the calls after, too.
    fn max_input_events(&self) -> usize {
        usize::MAX
    }
}

/// Lets the thread go once: whoever polls this is asked to poll it again.
pub(crate) async fn let_go() {
    let mut gone = false;
    std::future::poll_fn(|cx| {
        if std::mem::replace(&mut gone, true) {
            return Poll::Ready(());
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    })
    .await;
}

// ---- limits ---------------------------------------------------------------------------------

/// How many bytes of an answer in parts ([`GuestInstance::more`]) are read in one turn, where that
/// many are there already, before the embedder's thread is let go: to draw, and to hear the user.
/// Not all of them need be a part: a reader skips what it does not know.
///
/// Each part is a turn of its own besides, whatever its size: how long it takes to show does not
/// follow from its bytes.
///
/// To let it go, the work of the driver is pending, and has asked to be polled again already. What the
/// embedder does with its thread then is its own: one that only polls again at once draws nothing in
/// between, so it does that in a later task of the thread's (the wasm shell in one of the browser's).
pub const TURN_BYTES: usize = 256 * 1024;

/// The bounds of a guest page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuestLimits {
    /// The largest module, in bytes.
    pub max_module_bytes: usize,
    /// The longest one call may run (enforced by the engine).
    pub time_per_call: Duration,
    /// The most linear memory, in bytes (enforced by the engine).
    pub max_memory_bytes: usize,
    /// The most output of one call, in bytes.
    pub max_output_bytes: usize,
    /// The most requests in the output of one call.
    pub max_requests_per_call: usize,
    /// The most requests waiting for their answer at once. Of a request that is answered at once, the
    /// answer waits for the page's next call: those may take as many bytes as the page itself
    /// ([`GuestLimits::max_memory_bytes`]).
    pub max_in_flight: usize,
    /// The most event records waiting to be delivered (more are dropped, newest first).
    pub max_queued_events: usize,
    /// The most module bytes kept on disk across every origin, where the runtime keeps them
    /// (the client runtime's `Runtime::with_cache_dir`); the least recently used go first.
    pub max_stored_module_bytes: usize,
}

impl GuestLimits {
    /// The defaults: 16 MiB modules, one second per call, 64 MiB of memory, 16 MiB of output
    /// per call (a whole view batch), 64 requests per call, 64 requests in flight, 64
    /// queued events and 128 MiB of modules kept on disk.
    pub const DEFAULT: Self = Self {
        max_module_bytes: 16 * 1024 * 1024,
        time_per_call: Duration::from_secs(1),
        max_memory_bytes: 64 * 1024 * 1024,
        max_output_bytes: 16 * 1024 * 1024 + 64 * 1024,
        max_requests_per_call: 64,
        max_in_flight: 64,
        max_queued_events: 64,
        max_stored_module_bytes: 128 * 1024 * 1024,
    };

    /// The bounds of one instance whose calls carry at most `max_input_bytes` of input.
    pub fn instance(&self, max_input_bytes: usize) -> InstanceLimits {
        InstanceLimits {
            time_per_call: self.time_per_call,
            max_memory_bytes: self.max_memory_bytes,
            max_output_bytes: self.max_output_bytes,
            max_input_bytes,
        }
    }
}

impl Default for GuestLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

// ---- lifecycle ------------------------------------------------------------------------------

/// Why a guest stopped. A stopped guest is never called again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopReason {
    /// The module's bytes do not hash to the hash they were announced with.
    HashMismatch {
        /// The announced hash.
        expected: ModuleHash,
        /// The bytes' hash.
        actual: ModuleHash,
    },
    /// The module is larger than the limit.
    TooLarge {
        /// The limit.
        limit: usize,
        /// Its size.
        actual: usize,
    },
    /// The bytes are not a valid WebAssembly module (the engine's message).
    Invalid(String),
    /// The module imports something the host does not offer.
    RefusedImport {
        /// The import's module.
        module: String,
        /// The import's name.
        name: String,
    },
    /// The module does not export what the contract requires.
    MissingExport(String),
    /// The module exports it with another kind or signature.
    WrongExport(String),
    /// A call ran out of time.
    Budget,
    /// The guest asked for more memory than the limit.
    Memory,
    /// The guest trapped (the engine's message).
    Trap(String),
    /// The guest handed more output to the host in one call than the limit.
    OutputTooLarge,
    /// The guest's output breaks the contract.
    MalformedOutput(String),
    /// The output of one call held more requests than the limit.
    TooManyRequests,
    /// More requests were waiting for their answer than the limit.
    TooManyInFlight,
    /// The answers given at once that waited for the page's next call took more bytes than the
    /// page's memory may.
    TooMuchWaits,
    /// The guest asked for a capability the page was not granted.
    Ungranted(Capability),
    /// The reader refused a whole snapshot.
    RefusedSnapshot(String),
    /// An export returned a code other than 0: the guest gave up.
    GuestFailed(i32),
    /// The engine failed for a reason of its own (its message).
    Engine(String),
    /// What drove the guest was dropped in the middle of a step (a compile or a call), so
    /// what that step did is lost.
    Abandoned,
    /// The page was closed.
    Ended,
    /// The server that runs the page ended it (why, as the server said).
    ServerEnded(String),
    /// The server that runs the page refused the user: a loader or a server function said no
    /// (its message).
    ServerRefused(String),
    /// The server that runs the page no longer has it (it expired, was evicted, or the server
    /// restarted).
    ServerGone,
    /// The server that runs the page stopped answering, or answered out of the protocol
    /// (why).
    ServerSilent(String),
}

impl fmt::Display for StopReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HashMismatch { expected, actual } => {
                write!(f, "the module's bytes hash to {actual}, not {expected}")
            }
            Self::TooLarge { limit, actual } => {
                write!(
                    f,
                    "the module is {actual} bytes, over the {limit}-byte limit"
                )
            }
            Self::Invalid(m) => write!(f, "the module is not valid WebAssembly: {m}"),
            Self::RefusedImport { module, name } => {
                write!(
                    f,
                    "the module imports `{module}.{name}`, which the host does not offer"
                )
            }
            Self::MissingExport(n) => write!(f, "the module does not export `{n}`"),
            Self::WrongExport(n) => write!(f, "the module's `{n}` has another kind or signature"),
            Self::Budget => f.write_str("the page ran longer than it may in one call"),
            Self::Memory => f.write_str("the page asked for more memory than it may use"),
            Self::Trap(m) => write!(f, "the page trapped: {m}"),
            Self::OutputTooLarge => f.write_str("the page handed over more output than it may"),
            Self::MalformedOutput(m) => write!(f, "the page's output is malformed: {m}"),
            Self::TooManyRequests => {
                f.write_str("the page made more requests in one call than it may")
            }
            Self::TooManyInFlight => f.write_str("the page has more requests waiting than it may"),
            Self::TooMuchWaits => {
                f.write_str("the page asked for far more than it takes at a time")
            }
            Self::Ungranted(cap) => {
                write!(f, "the page asked for `{cap}`, which it was not granted")
            }
            Self::RefusedSnapshot(m) => write!(f, "the page's view cannot be drawn: {m}"),
            Self::GuestFailed(code) => write!(f, "the page gave up (code {code})"),
            Self::Engine(m) => write!(f, "the engine failed: {m}"),
            Self::Abandoned => f.write_str("the page was left in the middle of a call"),
            Self::Ended => f.write_str("the page was closed"),
            Self::ServerEnded(m) => write!(f, "the page's server ended it: {m}"),
            Self::ServerRefused(m) => write!(f, "the page's server refused: {m}"),
            Self::ServerGone => f.write_str("the page's server no longer has this page"),
            Self::ServerSilent(m) => write!(f, "the page's server stopped answering: {m}"),
        }
    }
}

impl std::error::Error for StopReason {}

/// Where a guest page is in its life. [`GuestState::apply`] is the one place that moves it.
///
/// ```text
/// Verified ── compile ──▶ Compiling ── compiled ──▶ Compiled ── instantiated ──▶ Starting
/// Starting ── returned ──▶ Idle ── call ──▶ Handling ── returned ──▶ Idle
/// any but Stopped ── stop(reason) ──▶ Stopped(reason)          Stopped: every event dropped
/// ```
///
/// A page made from a verified module ([`GuestDriver::new`]) starts at `Verified`; one made
/// from a module its embedder already compiled ([`GuestDriver::compiled`]: while the page's
/// stream still arrived, or from the module's address on the web) starts at `Compiled`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuestState {
    /// The bytes were verified against their hash; nothing compiled yet.
    Verified,
    /// The engine is compiling the module.
    Compiling,
    /// Compiled; the engine is making an instance.
    Compiled,
    /// The start call is running.
    Starting,
    /// Waiting for input.
    Idle,
    /// A call is running.
    Handling,
    /// Stopped, for good.
    Stopped(StopReason),
}

/// What moves a guest page from one state to another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuestEvent {
    /// Compiling begins.
    Compile,
    /// The engine compiled the module.
    Compiled,
    /// The engine made an instance; the start call begins.
    Instantiated,
    /// A call begins.
    Call,
    /// The running call returned and its output was taken.
    Returned,
    /// The guest stops.
    Stop(StopReason),
}

/// Whether an event moved the state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moved {
    /// It did.
    Yes,
    /// It does not apply in this state: nothing changed.
    Dropped,
}

impl GuestState {
    /// Applies `event`: the state after it, and whether it applied. A stopped guest stays
    /// stopped whatever happens.
    pub fn apply(self, event: GuestEvent) -> (Self, Moved) {
        use GuestEvent as E;
        use GuestState as S;
        match (self, event) {
            (S::Stopped(r), _) => (S::Stopped(r), Moved::Dropped),
            (_, E::Stop(r)) => (S::Stopped(r), Moved::Yes),
            (S::Verified, E::Compile) => (S::Compiling, Moved::Yes),
            (S::Compiling, E::Compiled) => (S::Compiled, Moved::Yes),
            (S::Compiled, E::Instantiated) => (S::Starting, Moved::Yes),
            (S::Idle, E::Call) => (S::Handling, Moved::Yes),
            (S::Starting | S::Handling, E::Returned) => (S::Idle, Moved::Yes),
            (s, _) => (s, Moved::Dropped),
        }
    }

    /// Why it stopped, if it did.
    pub fn stopped(&self) -> Option<&StopReason> {
        match self {
            Self::Stopped(r) => Some(r),
            _ => None,
        }
    }

    /// Its name, for logs and tests.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Compiling => "compiling",
            Self::Compiled => "compiled",
            Self::Starting => "starting",
            Self::Idle => "idle",
            Self::Handling => "handling",
            Self::Stopped(_) => "stopped",
        }
    }
}

// ---- a stale page ---------------------------------------------------------------------------

/// What a page does when a server function its guest called was answered `stale` (the server
/// runs a newer build than the one the module was built with; see
/// [`GuestDriver::stale_answers`]): the one rule every embedder follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StaleStep {
    /// Load the page again: a new announcement, a new module. Once per module.
    Reload,
    /// The page was loaded again for this module already: it stays as it is, with
    /// [`OUTDATED`] for its notice, and nothing reloads by itself.
    Outdated,
}

/// The notice of a page whose server function calls are answered `stale` after it was loaded
/// again once for the same module.
pub const OUTDATED: &str =
    "This page's code is older than its server's; load the page again to update it.";

/// The key an embedder marks, once, when it loads a page again for a `stale` answer to a guest
/// of `module` (`None`: a module it could not name): `rweb-reloaded:<hash>`.
pub fn reload_mark(module: Option<ModuleHash>) -> String {
    format!(
        "rweb-reloaded:{}",
        module.map(|m| m.to_string()).unwrap_or_default()
    )
}

/// The step for a new `stale` answer: [`StaleStep::Reload`] when the embedder marked the page's
/// [`reload_mark`] just now, for the first time; [`StaleStep::Outdated`] when it was marked
/// already.
///
/// It is also the rule for a page whose server no longer has it ([`StopReason::ServerGone`]):
/// the first time in a navigation, the page is loaded again (a fresh first frame replaces it,
/// with [`STARTED_AGAIN`]); the second, it stays at its frame, not interactive, with
/// [`NOT_LIVE`], and nothing reloads by itself.
pub fn stale_step(first_mark: bool) -> StaleStep {
    if first_mark {
        StaleStep::Reload
    } else {
        StaleStep::Outdated
    }
}

/// The notice of a page driven by its server that was loaded again because the server no
/// longer had it.
pub const STARTED_AGAIN: &str = "This page was started again: its server no longer had it.";

/// The most characters of each value the user entered that a notice repeats.
const SAID_CHARS: usize = 200;

/// The most characters of a control's name in a notice: the page chose it.
const SAID_LABEL_CHARS: usize = 40;

/// The most values a notice repeats.
const SAID_VALUES: usize = 8;

/// The notice of a page that was started again and has no place for `left`, what the user
/// entered in the page before ([`rweb_view::Controls::restarted`]): [`STARTED_AGAIN`], then
/// each of them, so none is lost without a word. A long value is cut, and so is a long list;
/// the embedder keeps the whole of it where it keeps its diagnostics.
pub fn started_again(left: &[Left]) -> String {
    again(STARTED_AGAIN, left)
}

/// The notice of a page that was loaded again for another reason than [`started_again`]'s and has
/// no place for `left`, in the same words.
pub fn loaded_again(left: &[Left]) -> String {
    again("This page was loaded again.", left)
}

/// `what` happened to the page, and what the user had entered that found no place.
fn again(what: &str, left: &[Left]) -> String {
    let mut out = what.to_owned();
    if !left.is_empty() {
        out.push_str(" It has no place for something you had entered: ");
        out.push_str(&entered(left));
    }
    out
}

/// `text` on one line, cut after `max` characters.
fn line(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let plain = |c: char| if c.is_control() { ' ' } else { c };
    let mut out: String = chars.by_ref().take(max).map(plain).collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

/// What the user entered, in words: each control's name, and what it showed.
pub fn entered(left: &[Left]) -> String {
    let one = |l: &Left| {
        let label = line(l.label.as_deref().unwrap_or("a field"), SAID_LABEL_CHARS);
        let value = match &l.value {
            ControlValue::Text(t) | ControlValue::Chosen(Some(t)) => {
                format!("“{}”", line(t, SAID_CHARS))
            }
            ControlValue::Checked(true) => "on".to_owned(),
            ControlValue::Checked(false) => "off".to_owned(),
            ControlValue::Chosen(None) => "none chosen".to_owned(),
        };
        format!("{label}: {value}")
    };
    let said = left.iter().take(SAID_VALUES).map(one);
    let mut out = said.collect::<Vec<_>>().join("; ");
    if left.len() > SAID_VALUES {
        out.push_str(&format!("; and {} more", left.len() - SAID_VALUES));
    }
    out.push('.');
    out
}

/// The notice of a page driven by its server that its server no longer had, when loading it
/// again failed for `reason`: its last frame stays, not interactive, with what the user
/// entered.
pub fn not_started_again(reason: &str) -> String {
    format!(
        "This page's server no longer had it, and it could not be started again: {reason}. What \
         you entered is still shown; copy it before you load the page again."
    )
}

/// The notice of a page driven by its server whose server did not have it even after it was
/// loaded again: it stays as it is, not interactive.
pub const NOT_LIVE: &str =
    "This page's server does not keep it live; it does not respond to input. Load it again later.";

// ---- the host -------------------------------------------------------------------------------

/// How the host began a request: its answer now, or a future for it.
pub enum Begun {
    /// Answered at once.
    Now(Response),
    /// Answered when the future resolves.
    Later(LocalFuture<Response>),
}

impl fmt::Debug for Begun {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Now(r) => f.debug_tuple("Now").field(r).finish(),
            Self::Later(_) => f.write_str("Later(..)"),
        }
    }
}

/// The embedder's side of a guest page: what carries out its requests, and where its log lines
/// and drawn batches go. The client runtime's host carries requests out with its fetcher,
/// grants, store and navigation queue; the wasm shell's with the web platform's.
pub trait GuestHost {
    /// Carries out `request`. Its command is one the contract names (the driver answers an
    /// unknown one `unsupported` itself), and the capability it needs, if any, is among the
    /// page's grants (the driver stopped the guest otherwise).
    fn begin(&self, request: Request) -> Begun;

    /// The log lines of one call, also of a call that then failed (they say why).
    fn log(&self, logs: Logs);

    /// A batch of the guest was applied to the page's tree: `tree` and `controls` are the page
    /// after it and `applied` what it changed, for a host that mirrors the tree elsewhere (a
    /// DOM). Called in the middle of the driver's work: it must not call the driver.
    fn drawn(&self, tree: &Tree, controls: &Controls, applied: &Applied, kind: BatchKind) {
        let _ = (tree, controls, applied, kind);
    }

    /// The time now, by the embedder's clock (since a start of its own): what the quiet time of
    /// a text input (`docs/VIEW.md`, section 17) and a page's timers are counted by. `None`, the
    /// default, without a clock: such an input then reports each edit, and no timer starts. As
    /// [`GuestHost::drawn`], it must not call the driver.
    fn now(&self) -> Option<Duration> {
        None
    }
}

// ---- the page -------------------------------------------------------------------------------

/// What a guest page is started with, apart from its module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GuestPageInfo {
    /// The route pattern (`/orders/{id}/actions`).
    pub route: String,
    /// The path that matched it.
    pub path: String,
    /// The route parameters, in route order.
    pub params: Vec<(String, String)>,
    /// The capabilities the page asks for (its route header's).
    pub capabilities: Vec<Capability>,
    /// The page's input bytes, as its server produced them.
    pub input: Vec<u8>,
}

/// Where and how a [`GuestDriver`] runs its guest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuestSetup {
    /// The page's id in its reader.
    pub page: PageId,
    /// The page's origin (`https://example.com`), for the start record.
    pub origin: String,
    /// What the page is started with.
    pub info: GuestPageInfo,
    /// The capabilities the host granted, in the order the start record lists them (each
    /// once): those of `info.capabilities` it did not refuse.
    pub granted: Vec<Capability>,
    /// The page's bounds.
    pub limits: GuestLimits,
    /// The most input one call may carry.
    pub max_input_bytes: usize,
}

/// One request waiting for its answer.
struct InFlight {
    number: NonZeroU32,
    answer: LocalFuture<Response>,
}

/// Whether what the page draws builds on the tree its reader holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Follows {
    /// It does.
    Yes,
    /// The reader refused a patch: the next call asks for a whole snapshot, and the patches that
    /// still come before it (a further part of the same answer) are not shown.
    Lost,
    /// The running call asked for a whole snapshot: its next output must hold it.
    Asked,
}

struct Inner {
    state: GuestState,
    /// Bumped when the guest stops: work begun before (a call, a request) carries the old
    /// value, and what it brings back is dropped.
    generation: u64,
    module: Option<ModuleSource>,
    instance: Option<Rc<dyn GuestInstance>>,
    start: Option<Start>,
    granted: Vec<Capability>,
    queue: InputQueue,
    follows: Follows,
    last_request: u32,
    in_flight: Vec<InFlight>,
    /// The page's timers that run: requests too, answered when each is done.
    timers: Timers,
    reader: ViewReader,
    view_instance: u64,
    view_seq: u64,
    /// The last batch the reader could not show (kept frame, or failed first frame).
    view_error: Option<Diagnostic>,
    driving: bool,
    waker: Option<Waker>,
    /// What waits in [`GuestDriver::listen`].
    listener: Option<Waker>,
    /// Whether the user may see the page ([`GuestDriver::set_shown`]).
    shown: bool,
    calls: u64,
    /// Server function calls answered `stale` (the server's schema moved on).
    stale: u32,
    /// Its start call returned: it ran (set by [`Inner::apply`] only).
    started: bool,
    /// What the user did that waits for the page to take over the frame shown
    /// ([`ControlError::NotRunning`]): repeated, in order, once it has.
    waiting_actions: Vec<Action>,
    /// Bumped when its state moves or a batch of it shows: what a window watches to repaint.
    revision: u64,
}

impl Inner {
    /// Whether a call has something to deliver: input that waits, a snapshot to ask for, or
    /// output of the instance's own.
    fn has_input(&self) -> bool {
        !self.queue.is_empty()
            || self.follows == Follows::Lost
            || self.instance.as_ref().is_some_and(|i| i.pending())
    }

    /// Wakes what drives the page and what listens to it: something was queued for it.
    fn wake(&mut self) {
        for w in [self.waker.take(), self.listener.take()]
            .into_iter()
            .flatten()
        {
            w.wake();
        }
    }

    /// Whether the page may draw with no input ([`GuestInstance::watches`]).
    fn watches(&self) -> bool {
        self.instance.as_ref().is_some_and(|i| i.watches())
    }

    /// The one place the state moves; a stop also bumps the generation and lets go of the
    /// instance, its queued input and its requests (their answers are dropped).
    fn apply(&mut self, event: GuestEvent) -> Moved {
        let stopping = matches!(event, GuestEvent::Stop(_));
        let state = std::mem::replace(&mut self.state, GuestState::Verified);
        let starting = state == GuestState::Starting;
        let (next, moved) = state.apply(event);
        if moved == Moved::Yes && starting && next == GuestState::Idle {
            self.started = true;
        }
        self.state = next;
        if moved == Moved::Yes {
            self.revision += 1;
        }
        if moved == Moved::Yes && stopping {
            self.generation += 1;
            self.instance = None;
            self.module = None;
            self.queue.clear();
            self.in_flight.clear();
            self.timers.clear();
            self.follows = Follows::Yes;
            self.wake();
        }
        moved
    }
}

/// Clears the driving mark of a page on every outcome of [`GuestDriver::settle`]; when the
/// driver is dropped in the middle of a step, the guest stops ([`StopReason::Abandoned`]).
struct Driving(Rc<RefCell<Inner>>);

impl Drop for Driving {
    fn drop(&mut self) {
        let mut inner = self.0.borrow_mut();
        inner.driving = false;
        if matches!(
            inner.state,
            GuestState::Compiling
                | GuestState::Compiled
                | GuestState::Starting
                | GuestState::Handling
        ) {
            inner.apply(GuestEvent::Stop(StopReason::Abandoned));
        }
        // What listens waited for this step to end.
        if let Some(w) = inner.listener.take() {
            w.wake();
        }
    }
}

/// What a guest page starts from: verified bytes an engine compiles, or a module its embedder
/// compiled already.
enum ModuleSource {
    Verified {
        module: VerifiedModule,
        engine: Rc<dyn GuestEngine>,
    },
    Compiled(Rc<dyn GuestModule>),
}

/// A guest page, driven: its module, its one lifecycle, its queued input and waiting requests,
/// and its view. See the module documentation.
///
/// Drive it with [`GuestDriver::settle`]: after making it (to compile, instantiate and start
/// it) and after each [`GuestDriver::click`]. Read what to draw from [`GuestDriver::tree`].
pub struct GuestDriver {
    inner: Rc<RefCell<Inner>>,
    host: Rc<dyn GuestHost>,
    page: PageId,
    limits: GuestLimits,
    max_input_bytes: usize,
}

impl fmt::Debug for GuestDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuestDriver")
            .field("page", &self.page)
            .field("state", &self.inner.borrow().state)
            .finish_non_exhaustive()
    }
}

impl GuestDriver {
    /// The guest `module`, compiled by `engine` when it is first settled, set up by `setup`,
    /// its requests carried out by `host`.
    pub fn new(
        engine: Rc<dyn GuestEngine>,
        module: VerifiedModule,
        setup: GuestSetup,
        host: Rc<dyn GuestHost>,
    ) -> Self {
        Self::from_source(ModuleSource::Verified { module, engine }, setup, host)
    }

    /// The guest as [`GuestDriver::new`] makes it, from a module compiled already: it starts in
    /// [`GuestState::Compiled`], and settling it makes its instance and starts it.
    pub fn compiled(
        module: Rc<dyn GuestModule>,
        setup: GuestSetup,
        host: Rc<dyn GuestHost>,
    ) -> Self {
        Self::from_source(ModuleSource::Compiled(module), setup, host)
    }

    fn from_source(module: ModuleSource, setup: GuestSetup, host: Rc<dyn GuestHost>) -> Self {
        let state = match module {
            ModuleSource::Verified { .. } => GuestState::Verified,
            ModuleSource::Compiled(_) => GuestState::Compiled,
        };
        let GuestSetup {
            page,
            origin,
            info,
            granted,
            limits,
            max_input_bytes,
        } = setup;
        let start = Start {
            contract: contract::CONTRACT,
            // Every field of this contract level.
            level: Some(rweb_view::vocab::LEVEL),
            origin: Some(origin),
            route: Some(info.route),
            path: Some(info.path),
            params: Some(info.params),
            grants: Some(granted.iter().map(|c| u32::from(c.bit())).collect()),
            input: Some(info.input),
        };
        Self {
            inner: Rc::new(RefCell::new(Inner {
                state,
                generation: 0,
                module: Some(module),
                instance: None,
                start: Some(start),
                granted,
                queue: InputQueue::default(),
                follows: Follows::Yes,
                last_request: 0,
                in_flight: Vec::new(),
                timers: Timers::default(),
                reader: ViewReader::default(),
                view_instance: 0,
                view_seq: 0,
                view_error: None,
                driving: false,
                waker: None,
                listener: None,
                shown: true,
                calls: 0,
                stale: 0,
                started: false,
                waiting_actions: Vec::new(),
                revision: 0,
            })),
            host,
            page,
            limits,
            max_input_bytes,
        }
    }

    /// Its state.
    pub fn state(&self) -> GuestState {
        self.inner.borrow().state.clone()
    }

    /// The page's id in its reader.
    pub fn page(&self) -> PageId {
        self.page
    }

    /// The tree to draw: the last frame the reader could show (kept when the guest stops).
    pub fn tree(&self) -> Rc<Tree> {
        self.inner.borrow().reader.tree().clone()
    }

    /// Starts the reader from a frame shown before the guest ran, which the user may have
    /// changed: `tree`, and `controls`, the user's side of it ([`Controls::waiting`]). The
    /// guest's first snapshot keeps what the user changed, and the reports due then go to the
    /// guest before anything else ([`Controls::takeover`]). Returns `false`, changing
    /// nothing, once the guest has shown a frame of its own.
    pub fn adopt_frame(&self, tree: Rc<Tree>, controls: Controls) -> bool {
        let mut inner = self.inner.borrow_mut();
        if inner.view_instance != 0 {
            return false;
        }
        let limits = *inner.reader.limits();
        inner.reader = ViewReader::from_frame(self.page, tree, controls, limits);
        true
    }

    /// Carries over what the user changed on a frame shown before the guest ran, once the
    /// guest's first frame is shown in its place: `controls`, the user's side of that frame
    /// ([`Controls::waiting`]), are applied to the guest's first frame ([`ViewReader::carry_over`])
    /// and the reports due go to the guest before anything else ([`Controls::takeover`]), as
    /// [`GuestDriver::adopt_frame`] does when it is called before. Returns `false`, changing
    /// nothing, unless the guest's first frame is the one shown and nothing changed it since.
    pub fn carry_over(&self, controls: Controls) -> bool {
        let mut inner = self.inner.borrow_mut();
        if inner.view_instance != 1
            || inner.view_seq != 0
            || inner.reader.controls().phase() != Phase::Running
        {
            return false;
        }
        if inner.reader.carry_over(controls).is_err() {
            return false;
        }
        if inner.reader.controls().phase() == Phase::Waiting {
            self.take_over(&mut inner);
        }
        true
    }

    /// The user's side of the frame shown: what each control shows ([`Controls::shown`]).
    pub fn controls(&self) -> Controls {
        self.inner.borrow().reader.controls().clone()
    }

    /// What control `node` shows: the user's state, or the guest's where it wrote last
    /// ([`Controls::shown`]).
    pub fn shown(&self, node: NodeId) -> Option<ControlValue> {
        let inner = self.inner.borrow();
        inner.reader.controls().shown(inner.reader.tree(), node)
    }

    /// The user's edit count of control `node`.
    pub fn edits(&self, node: NodeId) -> Option<u32> {
        self.inner
            .borrow()
            .reader
            .controls()
            .get(node)
            .map(|c| c.edits())
    }

    /// Where the focus is in the page.
    pub fn focus(&self) -> Focus {
        self.inner.borrow().reader.controls().focus()
    }

    /// Carries out what the user did on the frame shown ([`Controls::act`]) and queues the
    /// events it sends for the guest. A submit or click before the guest took over the frame
    /// waits, and is carried out once it has. An action the page refuses (a disabled control, a
    /// pending button, a value over its bounds) is an error, and changes nothing.
    ///
    /// What it sends waits while the guest is busy (or its server answers). A text input's
    /// newer value takes the place of its older one that waits, there; a click, a change and a
    /// submit are each kept (`docs/VIEW.md`, section 14, what waits).
    ///
    /// Returns whether what it sends reaches the guest. When too many events are waiting
    /// ([`GuestLimits::max_queued_events`]), a click, a toggle, a choice or Enter does nothing
    /// (`false`), so the page never misses a change the user sees; typing goes on, and so does
    /// opening and closing what the page does not hear of ([`reports_change`]), and closing a
    /// dialog, popover or menu whether it does or not ([`Action::is_the_browsers`]).
    ///
    /// A report that waits for its input's quiet time and is due goes first
    /// ([`GuestDriver::tick`]).
    pub fn act(&self, action: Action) -> Result<bool, ControlError> {
        self.act_when(action, Done::Now)
    }

    fn act_when(&self, action: Action, done: Done) -> Result<bool, ControlError> {
        self.tick();
        let events = {
            let mut inner = self.inner.borrow_mut();
            let tree = inner.reader.tree();
            // What the browser does by itself says at most that each disclosure that was on is off.
            let typing = match &action {
                Action::Edit { .. } | Action::Focus(_) | Action::Compose { .. } => true,
                Action::Toggle(n) | Action::Activate(n) if is_disclosure(tree, *n) => {
                    !reports_change(tree, *n)
                }
                action => action.is_the_browsers(tree),
            };
            let full = inner.queue.events() >= self.limits.max_queued_events
                || inner.waiting_actions.len() >= self.limits.max_queued_events;
            if full && !typing {
                return Ok(false);
            }
            let acted = match done {
                Done::Now => inner.reader.act(action.clone()),
                Done::BeforeItRan => inner.reader.act_late(action.clone()),
            };
            match acted {
                Ok(events) => events,
                Err(ControlError::NotRunning(_)) => {
                    inner.waiting_actions.push(action);
                    return Ok(true);
                }
                Err(e) => return Err(e),
            }
        };
        if events.is_empty() {
            return Ok(true);
        }
        let mut inner = self.inner.borrow_mut();
        if inner.state.stopped().is_some() {
            return Ok(false);
        }
        inner.queue.push(events);
        inner.wake();
        Ok(true)
    }

    /// Queues what waited for its time and is due by the embedder's clock ([`GuestHost::now`]):
    /// the report of a text input whose quiet time passed, and the page's timers. Like any
    /// typing, a report finds room in a full queue; so does a timer, which waits there once.
    /// Returns whether it queued anything: there is then [work](GuestDriver::has_work). An
    /// embedder with a clock calls it once [`GuestDriver::next_due`] has passed.
    pub fn tick(&self) -> bool {
        let mut inner = self.inner.borrow_mut();
        let queued = self.queue_due(&mut inner);
        if queued {
            inner.wake();
        }
        queued
    }

    /// [`GuestDriver::tick`], while the driver works.
    fn queue_due(&self, inner: &mut Inner) -> bool {
        let Some(now) = self.host.now() else {
            return false;
        };
        let events = inner.reader.tick(now);
        if inner.state.stopped().is_some() {
            return false;
        }
        let fired = inner.timers.due(now, inner.shown);
        let queued = !events.is_empty() || !fired.is_empty();
        if !events.is_empty() {
            inner.queue.push(events);
        }
        for timer in fired {
            let number = timer.number;
            inner.queue.push(vec![Event::Timer { timer: number }]);
            if timer.done {
                let done = Response::new(number, Outcome::Ok, Vec::new());
                inner.queue.answer(done);
            }
        }
        queued
    }

    /// How long from now something waits for its time (a text input's report, a timer of the
    /// page): zero when it is overdue, `None` when nothing does. It changes with what the user
    /// does ([`GuestDriver::act`]), with what the page draws and asks for, and with whether it is
    /// shown.
    pub fn next_due(&self) -> Option<Duration> {
        let inner = self.inner.borrow();
        if inner.state.stopped().is_some() {
            return None;
        }
        let waits = [inner.reader.next_report(), inner.timers.next(inner.shown)];
        let due = waits.into_iter().flatten().min()?;
        Some(due.saturating_sub(self.host.now()?))
    }

    /// Sets the limits the guest's later batches are applied with (by default the view
    /// format's, [`rweb_view::Limits::DEFAULT`]).
    pub fn set_view_limits(&self, limits: rweb_view::Limits) {
        self.inner.borrow_mut().reader.set_limits(limits);
    }

    /// What to show over the tree, if anything: why the guest stopped, or why its last batch
    /// could not be drawn. The one place this is decided.
    pub fn banner(&self) -> Option<String> {
        let inner = self.inner.borrow();
        match &inner.state {
            GuestState::Stopped(StopReason::Ended) => None,
            GuestState::Stopped(r) => Some(r.to_string()),
            _ => inner.view_error.as_ref().map(|d| d.message.clone()),
        }
    }

    /// The capabilities the page was granted, in the order of the start record.
    pub fn granted(&self) -> Vec<Capability> {
        self.inner.borrow().granted.clone()
    }

    /// Requests waiting for their answer, but for its timers.
    pub fn in_flight(&self) -> usize {
        self.inner.borrow().in_flight.len()
    }

    /// Calls made so far (the start call included).
    pub fn calls(&self) -> u64 {
        self.inner.borrow().calls
    }

    /// Whether its start call returned: it ran (and kept running until
    /// [`GuestDriver::state`] says it stopped). A guest that stopped before this never showed
    /// anything of its own.
    pub fn started(&self) -> bool {
        self.inner.borrow().started
    }

    /// Moves on whenever what a window shows of the page may have changed: a batch was drawn,
    /// or its state moved. A window that drives [`GuestDriver::settle`] repaints when it does,
    /// without waiting for the settling to end (a page driven by its server is answered in
    /// parts, over the network).
    pub fn revision(&self) -> u64 {
        self.inner.borrow().revision
    }

    /// Whether it has work and nobody drives it: input is queued or requests wait for their
    /// answers, and no [`GuestDriver::settle`] runs. Its embedder then calls `settle`.
    pub fn has_work(&self) -> bool {
        let inner = self.inner.borrow();
        !inner.driving
            && inner.state.stopped().is_none()
            && (inner.has_input() || !inner.in_flight.is_empty())
    }

    /// How many of its server function calls were answered `stale`: the server's schema of the
    /// function is not the one the module was built with, so the page should be loaded again
    /// (a new announcement, a new module).
    pub fn stale_answers(&self) -> u32 {
        self.inner.borrow().stale
    }

    /// Queues a click on `node` for the guest. Returns `false` when it was not queued: the
    /// guest is stopped, or too many events are waiting. A clickable node, a button and a
    /// control of the frame shown are activated ([`Action::Activate`]): a clickable box sends
    /// a click, a submitting button its form's submit, a checkbox or switch its change; a
    /// disabled or pending button sends nothing. Any other node gets the click as it is.
    pub fn click(&self, node: NodeId) -> bool {
        self.try_click(node).unwrap_or(false)
    }

    /// [`GuestDriver::click`], with why the page did not take the click when it is the page's
    /// rules that refuse it ([`GuestDriver::act`]): a form too large to submit, above all.
    pub fn try_click(&self, node: NodeId) -> Result<bool, ControlError> {
        self.click_when(node, Done::Now)
    }

    /// [`GuestDriver::try_click`] for a click the embedder kept until the guest took over the frame
    /// it was made on: a dialog the user opened since does not take it back
    /// ([`rweb_view::Controls::act_late`]).
    pub fn late_click(&self, node: NodeId) -> Result<bool, ControlError> {
        self.click_when(node, Done::BeforeItRan)
    }

    fn click_when(&self, node: NodeId, done: Done) -> Result<bool, ControlError> {
        let activates = self
            .inner
            .borrow()
            .reader
            .tree()
            .get(node)
            .is_some_and(|n| {
                n.props().clickable() == Some(true)
                    || n.kind() == NodeKind::Known(Element::Button)
                    || ControlKind::of(n.kind()).is_some()
            });
        if activates {
            return self.act_when(Action::Activate(node), done);
        }
        Ok(self.queue_with(|queue, _| queue.push(vec![Event::Click { node }])))
    }

    /// Queues view format event records for the guest; see [`GuestDriver::click`].
    pub fn queue_events(&self, events: Vec<u8>) -> bool {
        self.queue_with(|queue, limits| queue.push_bytes(events, limits))
    }

    /// Asks the page for the rows list `node` needs, for where the user scrolled to: queues
    /// the list's viewport event (`docs/VIEW.md`, section 16), in the place of an older one
    /// that waits. Returns whether it is asked. It is not while the frame shown is not the
    /// page's own yet (a server's, before the page took it over), when `node` is not a list
    /// that has such rows, while a closed disclosure hides it, when the page is stopped, or when
    /// too many events wait: whoever draws the list asks again then.
    pub fn viewport(&self, node: NodeId, rows: RowRange) -> bool {
        let mut inner = self.inner.borrow_mut();
        let total = inner
            .reader
            .tree()
            .get(node)
            .filter(|n| n.kind().drawn() == Some(Element::List))
            .and_then(|n| n.props().total_rows());
        let Some(rows) = total.and_then(|total| rows.within(total)) else {
            return false;
        };
        let controls = inner.reader.controls();
        if inner.state.stopped().is_some()
            || controls.phase() == Phase::Waiting
            || !controls.is_shown(inner.reader.tree(), node)
            || inner.queue.events() >= self.limits.max_queued_events
                && !inner.queue.asks_for_rows(node)
        {
            return false;
        }
        inner.queue.push(vec![Event::Viewport { node, rows }]);
        inner.wake();
        true
    }

    /// Queues events with `push`, unless the guest is stopped or too many wait.
    fn queue_with(&self, push: impl FnOnce(&mut InputQueue, &rweb_view::Limits)) -> bool {
        let mut inner = self.inner.borrow_mut();
        if inner.state.stopped().is_some() || inner.queue.events() >= self.limits.max_queued_events
        {
            return false;
        }
        let limits = *inner.reader.limits();
        push(&mut inner.queue, &limits);
        inner.wake();
        true
    }

    /// Stops the guest for `reason` (the embedder's: [`StopReason::Ended`] when the page goes).
    /// Returns whether it was running.
    pub fn stop(&self, reason: StopReason) -> bool {
        self.inner.borrow_mut().apply(GuestEvent::Stop(reason)) == Moved::Yes
    }

    /// Compiles, instantiates and starts the guest, and resolves once its start call returned
    /// or it stopped. The requests its start made are begun but not waited for: they are
    /// [work](GuestDriver::has_work) for [`GuestDriver::settle`]. So an embedder that waits
    /// for the first frame only calls this, rather than letting go of a `settle` that may be
    /// in the middle of a later call. Resolves at once when the guest was started already or
    /// something drives it.
    pub async fn start(&self) {
        {
            let mut inner = self.inner.borrow_mut();
            if inner.driving || !matches!(inner.state, GuestState::Verified | GuestState::Compiled)
            {
                return;
            }
            inner.driving = true;
        }
        let _driving = Driving(self.inner.clone());
        self.boot().await;
    }

    /// Drives the guest until it has nothing to do: compiles, instantiates and starts it the
    /// first time; delivers queued input (events, answers, a resync) in one call while it is
    /// idle; and waits for its requests' answers. Resolves when no input is queued and no
    /// request is waiting, or the guest stopped. A second call while one is driving resolves
    /// at once.
    pub async fn settle(&self) {
        {
            let mut inner = self.inner.borrow_mut();
            if inner.driving {
                return;
            }
            inner.driving = true;
        }
        let _driving = Driving(self.inner.clone());
        loop {
            let (state, has_input, has_flights) = {
                let inner = self.inner.borrow();
                (
                    inner.state.clone(),
                    inner.has_input(),
                    !inner.in_flight.is_empty(),
                )
            };
            match state {
                GuestState::Stopped(_) => return,
                // Compiled is also a state `boot` passes through, but then this loop waits in
                // `boot`: here it is a page made from a compiled module, not started yet.
                GuestState::Verified | GuestState::Compiled => self.boot().await,
                GuestState::Idle if has_input => self.deliver().await,
                GuestState::Idle if has_flights => self.wait_for_answers().await,
                // Nothing to do (or a state only `boot` and `deliver` pass through).
                _ => return,
            }
        }
    }

    /// Whether the page may draw by itself, with nothing queued and no request waiting: an
    /// embedder that shows it then calls [`GuestDriver::listen`]. It is no
    /// [work](GuestDriver::has_work): nothing may ever come.
    pub fn watches(&self) -> bool {
        self.inner.borrow().watches()
    }

    /// Whether the user may see the page: `true` until its embedder says otherwise (a tab behind
    /// another, a hidden window). While it is not shown its timers wait, and a page driven by its
    /// server leaves no request there. Once it is again, each timer whose time came meanwhile is
    /// due, once ([`GuestDriver::next_due`]), and the page asks for what it missed.
    pub fn set_shown(&self, shown: bool) {
        let mut inner = self.inner.borrow_mut();
        if inner.shown == shown {
            return;
        }
        inner.shown = shown;
        if let Some(instance) = &inner.instance {
            instance.set_shown(shown);
        }
        inner.wake();
    }

    /// Waits for what a page that [watches](GuestDriver::watches) draws by itself, and shows it.
    /// Resolves once it has shown one output, when there is something for [`GuestDriver::settle`]
    /// to do, or when the page watches no more (or stopped): the embedder then draws, settles, and
    /// listens again while the page watches. It may wait beside a `settle` and be dropped at any
    /// time: nothing is lost with it. One listens at a time. After an output that was a turn of its
    /// own ([`TURN_BYTES`]) the thread is let go before the next one of the same answer is taken.
    pub async fn listen(&self) {
        std::future::poll_fn(|cx| {
            let (instance, generation) = {
                let mut inner = self.inner.borrow_mut();
                if inner.driving {
                    // Its step ends first; the page may be another after it.
                    inner.listener = Some(cx.waker().clone());
                    return Poll::Pending;
                }
                let ready = inner.state == GuestState::Idle && inner.watches();
                if !ready || inner.has_input() || !inner.in_flight.is_empty() {
                    return Poll::Ready(());
                }
                inner.listener = Some(cx.waker().clone());
                (inner.instance.clone(), inner.generation)
            };
            // Polled out of the page's cell, as a request's answer is.
            let Some(instance) = instance else {
                return Poll::Ready(());
            };
            match instance.poll_own(cx) {
                Poll::Ready(out) => {
                    self.take_own(generation, &instance, out);
                    Poll::Ready(())
                }
                Poll::Pending if instance.watches() => Poll::Pending,
                Poll::Pending => Poll::Ready(()),
            }
        })
        .await;
    }

    /// Takes an output of `instance` no call asked for: checked and shown as a call's.
    fn take_own(
        &self,
        generation: u64,
        instance: &Rc<dyn GuestInstance>,
        out: Result<CallOutput, CallFailed>,
    ) {
        if let Some(out) = self.resume(generation, self.logged(out)) {
            self.take_output(instance, out);
        }
    }

    /// Compiles (unless it was made from a compiled module), instantiates and starts the guest.
    async fn boot(&self) {
        let (generation, source) = {
            let mut inner = self.inner.borrow_mut();
            let source = inner.module.take();
            let applies = match (&inner.state, &source) {
                (GuestState::Compiled, Some(ModuleSource::Compiled(_))) => true,
                (_, Some(ModuleSource::Verified { .. })) => {
                    inner.apply(GuestEvent::Compile) == Moved::Yes
                }
                _ => false,
            };
            if !applies {
                inner.apply(GuestEvent::Stop(StopReason::Engine("no module".into())));
                return;
            }
            (inner.generation, source)
        };
        let compiled = match source {
            Some(ModuleSource::Compiled(compiled)) => compiled,
            Some(ModuleSource::Verified { module, engine }) => {
                let compiled = engine.compile(module).await;
                let Some(compiled) = self.resume(generation, compiled) else {
                    return;
                };
                self.inner.borrow_mut().apply(GuestEvent::Compiled);
                compiled
            }
            None => return,
        };
        let limits = self.limits.instance(self.max_input_bytes);
        let instance = compiled.instantiate(limits).await;
        let Some(instance) = self.resume(generation, instance) else {
            return;
        };
        let input = {
            let mut inner = self.inner.borrow_mut();
            instance.set_shown(inner.shown);
            inner.instance = Some(instance.clone());
            inner.apply(GuestEvent::Instantiated);
            let start = inner.start.take().unwrap_or_default();
            inner.follows = Follows::Asked;
            inner.calls += 1;
            encode_input(&[Input::Start(start)])
        };
        let out = self.logged(instance.call(Export::Start, input).await);
        self.take_call(generation, &instance, out).await;
    }

    /// Takes the output of a call begun in `generation`, part by part when the instance
    /// answers in parts ([`GuestInstance::more`]): each part is checked and shown as it
    /// arrives, and the call returns after the last. The thread is let go before the next one is
    /// taken, also when that had to be waited for: a wait may be over in the same task of the
    /// embedder's thread (a web browser's promise), so it says nothing. Not so after a refused
    /// patch that asked for nothing: the whole view that makes it good may be next, and then nobody
    /// sees the page without it.
    async fn take_call(
        &self,
        generation: u64,
        instance: &Rc<dyn GuestInstance>,
        first: Result<CallOutput, StopReason>,
    ) {
        let Some(out) = self.resume(generation, first) else {
            return;
        };
        let Some(mut took_turn) = self.take_output(instance, out) else {
            return;
        };
        while let Some(part) = instance.more().await {
            if took_turn {
                let_go().await;
            }
            let Some(out) = self.resume(generation, self.logged(part)) else {
                return;
            };
            let Some(took) = self.take_output(instance, out) else {
                return;
            };
            took_turn = took;
        }
        if self.inner.borrow().generation == generation {
            self.inner.borrow_mut().apply(GuestEvent::Returned);
        }
    }

    /// Hands the log lines of a call's output to the host (also when the call failed: they
    /// say why), and gives the call's result.
    fn logged(&self, result: Result<CallOutput, CallFailed>) -> Result<CallOutput, StopReason> {
        let bytes = match &result {
            Ok(out) => &out.output,
            Err(failed) => &failed.output,
        };
        let logs = contract::decode_logs(bytes);
        if !logs.lines.is_empty() || logs.dropped > 0 {
            self.host.log(logs);
        }
        result.map_err(|f| f.reason)
    }

    /// Calls the guest with the input that waits: all of it, or as much as one call carries
    /// ([`GuestSetup::max_input_bytes`], [`GuestInstance::max_input_bytes`],
    /// [`GuestInstance::max_input_events`]), the rest in the calls after.
    async fn deliver(&self) {
        let (generation, instance, input) = {
            let mut inner = self.inner.borrow_mut();
            let Some(instance) = inner.instance.clone() else {
                return;
            };
            if inner.apply(GuestEvent::Call) != Moved::Yes {
                return;
            }
            let resync = inner.follows == Follows::Lost;
            if resync {
                inner.follows = Follows::Asked;
            }
            inner.calls += 1;
            let most = Room {
                bytes: self.max_input_bytes.min(instance.max_input_bytes()),
                events: instance.max_input_events(),
            };
            let input = inner.queue.take(most, resync);
            (inner.generation, instance, input)
        };
        let out = self.logged(instance.call(Export::Input, input).await);
        self.take_call(generation, &instance, out).await;
    }

    /// Takes what a step of work begun in `generation` brought back: dropped if the guest
    /// stopped meanwhile; on an error, the guest stops.
    fn resume<T>(&self, generation: u64, result: Result<T, StopReason>) -> Option<T> {
        let mut inner = self.inner.borrow_mut();
        if inner.generation != generation || inner.state.stopped().is_some() {
            return None;
        }
        match result {
            Ok(v) => Some(v),
            Err(reason) => {
                inner.apply(GuestEvent::Stop(reason));
                None
            }
        }
    }

    /// The guest's first frame is shown over the frame the user changed: the reports due go to
    /// the guest first, then what waited for it.
    fn take_over(&self, inner: &mut Inner) {
        let mut events = inner.reader.takeover();
        for action in std::mem::take(&mut inner.waiting_actions) {
            if let Ok(more) = inner.reader.act_late(action) {
                events.extend(more);
            }
        }
        inner.queue.push_front(events);
        inner.wake();
    }

    /// Checks a call's output (or one part of it) against the contract and the limits, then
    /// shows its batch and begins its requests. Anything wrong stops the guest before any of
    /// it takes effect; only what its requests are answered at once is known as each is begun.
    /// Returns whether that was a turn's work, which `instance` is told: it drew, or asked for
    /// something. `None` when the guest does not go on.
    fn take_output(&self, instance: &Rc<dyn GuestInstance>, out: CallOutput) -> Option<bool> {
        let checked = self.check_output(out);
        let mut inner = self.inner.borrow_mut();
        let output = match checked {
            Ok(o) => o,
            Err(reason) => {
                inner.apply(GuestEvent::Stop(reason));
                return None;
            }
        };
        // The batch, unless it is a patch of a tree the reader does not hold.
        let batch = output
            .batch
            .filter(|(kind, _)| inner.follows != Follows::Lost || *kind == BatchKind::Snapshot);
        let mut took_turn = !output.requests.is_empty();
        if let Some((kind, bytes)) = batch {
            match kind {
                BatchKind::Snapshot => {
                    inner.view_instance += 1;
                    inner.view_seq = 0;
                }
                BatchKind::Patch => inner.view_seq += 1,
            }
            let batch = ViewBatch {
                instance: inner.view_instance,
                seq: inner.view_seq,
                kind,
                bytes,
            };
            inner.follows = Follows::Yes;
            match inner.reader.show(self.page, Ok(&batch)) {
                Shown::Drawn(applied) => {
                    took_turn = true;
                    inner.revision += 1;
                    inner.view_error = None;
                    let (tree, controls) = (inner.reader.tree(), inner.reader.controls());
                    self.host.drawn(tree, controls, &applied, kind);
                    if inner.reader.controls().phase() == Phase::Waiting {
                        self.take_over(&mut inner);
                    }
                    // What it drew may leave nothing to wait for.
                    self.queue_due(&mut inner);
                }
                Shown::Kept { error, .. } | Shown::Failed { error, .. }
                    if kind == BatchKind::Snapshot =>
                {
                    inner.apply(GuestEvent::Stop(StopReason::RefusedSnapshot(error.message)));
                    return None;
                }
                Shown::Kept { error, .. } | Shown::Failed { error, .. } => {
                    // The tree no longer follows the guest: it must send a whole snapshot.
                    inner.view_error = Some(error);
                    inner.follows = Follows::Lost;
                }
            }
        }
        // The requests.
        let mut waits = inner.queue.bytes_at_once();
        for request in output.requests {
            inner.last_request = request.number.get();
            let number = request.number;
            let begun = match request.command {
                Command::Unknown { .. } => {
                    Begun::Now(Response::new(number, Outcome::Unsupported, Vec::new()))
                }
                Command::StartTimer { after_ms, repeats } => {
                    let now = self.host.now();
                    match inner.timers.start(number, after_ms, repeats, now) {
                        // Answered when it is done.
                        Ok(()) => continue,
                        Err(why) => Begun::Now(Response::message(number, Outcome::Error, &why)),
                    }
                }
                Command::StopTimer { timer } => {
                    inner.queue.drop_timer(timer);
                    if inner.timers.stop(timer) {
                        let done = Response::new(timer, Outcome::Ok, Vec::new());
                        inner.queue.answer(done);
                    }
                    Begun::Now(Response::new(number, Outcome::Ok, Vec::new()))
                }
                _ => self.host.begin(request),
            };
            match begun {
                Begun::Later(answer) => inner.in_flight.push(InFlight { number, answer }),
                Begun::Now(answer) => {
                    waits += answer.body.len();
                    if waits > self.limits.max_memory_bytes {
                        inner.apply(GuestEvent::Stop(StopReason::TooMuchWaits));
                        return None;
                    }
                    inner.queue.answer_at_once(answer);
                }
            }
        }
        drop(inner);
        if took_turn {
            instance.took_turn();
        }
        Some(took_turn)
    }

    /// The output of a call, if it keeps the contract: the guest did not give up, it is
    /// within the size limit, it decodes, it holds a snapshot when one was due, its request
    /// numbers increase, it asks only for granted capabilities, and the requests waiting stay
    /// within the limit.
    fn check_output(&self, out: CallOutput) -> Result<Output, StopReason> {
        if out.code != 0 {
            return Err(StopReason::GuestFailed(out.code));
        }
        if out.output.len() > self.limits.max_output_bytes {
            return Err(StopReason::OutputTooLarge);
        }
        let output =
            decode_output(&out.output, self.limits.max_requests_per_call).map_err(|e| {
                match e.kind {
                    contract::GuestErrorKind::TooManyRequests { .. } => StopReason::TooManyRequests,
                    _ => StopReason::MalformedOutput(e.to_string()),
                }
            })?;
        let inner = self.inner.borrow();
        if inner.follows == Follows::Asked
            && !matches!(output.batch, Some((BatchKind::Snapshot, _)))
        {
            return Err(StopReason::MalformedOutput(
                "a snapshot was due and the output holds none".into(),
            ));
        }
        let mut last = inner.last_request;
        for r in &output.requests {
            if r.number.get() <= last {
                return Err(StopReason::MalformedOutput(format!(
                    "request {} does not follow request {last}",
                    r.number
                )));
            }
            last = r.number.get();
            if let Some(cap) = capability_of(&r.command)
                && !inner.granted.contains(&cap)
            {
                return Err(StopReason::Ungranted(cap));
            }
        }
        let timers = |r: &&Request| matches!(r.command, Command::StartTimer { .. });
        let requests = output.requests.len() - output.requests.iter().filter(timers).count();
        if inner.in_flight.len() + requests > self.limits.max_in_flight {
            return Err(StopReason::TooManyInFlight);
        }
        Ok(output)
    }

    /// Waits until a request is answered, input is queued, the page drew by itself or the guest
    /// stops; moves the answers into the queue. What the page draws by itself is taken as it is for
    /// who [listens](GuestDriver::listen).
    async fn wait_for_answers(&self) {
        let generation = self.inner.borrow().generation;
        std::future::poll_fn(|cx| {
            // Polled out of the page's cell, so an answer's work may reach the page.
            let mut flights = {
                let mut inner = self.inner.borrow_mut();
                if inner.generation != generation {
                    return Poll::Ready(());
                }
                inner.waker = Some(cx.waker().clone());
                std::mem::take(&mut inner.in_flight)
            };
            let mut answered = Vec::new();
            flights.retain_mut(|f| match f.answer.as_mut().poll(cx) {
                Poll::Ready(r) => {
                    debug_assert_eq!(r.request, f.number);
                    answered.push(r);
                    false
                }
                Poll::Pending => true,
            });
            let mut inner = self.inner.borrow_mut();
            if inner.generation != generation {
                // The guest stopped while they were polled: their answers go nowhere.
                return Poll::Ready(());
            }
            // Requests made meanwhile stay after the ones that were waiting.
            flights.append(&mut inner.in_flight);
            inner.in_flight = flights;
            let progressed = !answered.is_empty() || !inner.queue.is_empty();
            let stale = answered
                .iter()
                .filter(|r| r.known_outcome() == Some(Outcome::Stale))
                .count();
            inner.stale = inner.stale.saturating_add(stale as u32);
            for answer in answered {
                inner.queue.answer(answer);
            }
            if progressed || inner.in_flight.is_empty() {
                inner.waker = None;
                return Poll::Ready(());
            }
            // A request may take as long as the user does: what the page draws by itself does not
            // wait for it.
            let Some(instance) = inner.instance.clone() else {
                return Poll::Pending;
            };
            drop(inner);
            instance
                .poll_own(cx)
                .map(|out| self.take_own(generation, &instance, out))
        })
        .await;
    }
}

impl Drop for GuestDriver {
    fn drop(&mut self) {
        self.stop(StopReason::Ended);
    }
}

/// When the user did what the driver is told of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Done {
    /// Just now.
    Now,
    /// Before the guest ran, on the frame it took over.
    BeforeItRan,
}

/// Whether node `node` of `tree` is a disclosure.
fn is_disclosure(tree: &Tree, node: NodeId) -> bool {
    tree.get(node)
        .is_some_and(|n| ControlKind::of(n.kind()) == Some(ControlKind::Disclosure))
}

/// The capability a command needs, if any (`call`, a call of the page's own server
/// functions, needs none, and neither do its timers).
pub fn capability_of(command: &Command) -> Option<Capability> {
    Some(match command {
        Command::Call { .. }
        | Command::StartTimer { .. }
        | Command::StopTimer { .. }
        | Command::Unknown { .. } => return None,
        Command::OriginGet { .. } => Capability::OriginHttp,
        Command::CrossOriginGet { .. } => Capability::CrossOriginHttp,
        Command::StoreGet { .. } | Command::StoreSet { .. } | Command::StoreRemove { .. } => {
            Capability::OriginKvStore
        }
        Command::Navigate { .. } => Capability::Navigator,
        Command::ClipboardRead => Capability::ClipboardRead,
        Command::ClipboardWrite { .. } => Capability::ClipboardWrite,
        Command::PickFile => Capability::FilePickerRead,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_page_started_again_has_no_place_for_is_said_and_bounded() {
        assert_eq!(started_again(&[]), STARTED_AGAIN);
        let left = |label: Option<&str>, value| Left {
            label: label.map(str::to_owned),
            value,
        };
        let some = [
            left(Some("note"), ControlValue::Text("Ring twice".into())),
            left(None, ControlValue::Chosen(Some("evening".into()))),
            left(Some("gift"), ControlValue::Checked(true)),
        ];
        let said = loaded_again(&some[..1]);
        assert_eq!(
            said,
            "This page was loaded again. It has no place for something you had entered: note: \
             “Ring twice”."
        );
        let said = started_again(&some);
        assert!(said.starts_with(STARTED_AGAIN));
        assert!(
            said.ends_with(": note: “Ring twice”; a field: “evening”; gift: on."),
            "{said}"
        );
        // Long values and long lists are cut, at a character.
        let long = vec![left(Some("n"), ControlValue::Text("é".repeat(1000))); 20];
        let said = started_again(&long);
        assert!(said.ends_with("; and 12 more."), "{said}");
        assert_eq!(said.matches(&format!("“{}…”", "é".repeat(200))).count(), 8);
        // The page chose the name, and a note has lines: neither breaks the notice's.
        let name = "x\u{1b}\n".repeat(100);
        let said = entered(&[left(Some(&name), ControlValue::Text("a\nb".into()))]);
        assert_eq!(said, format!("{}x…: “a b”.", "x  ".repeat(13)));
    }

    #[test]
    fn a_stale_page_reloads_once_per_module_then_stays_outdated() {
        let mut marked = std::collections::HashSet::new();
        let (a, b) = (ModuleHash::of(b"a"), ModuleHash::of(b"b"));
        let mut step = |m| stale_step(marked.insert(reload_mark(m)));
        assert_eq!(step(Some(a)), StaleStep::Reload);
        assert_eq!(step(Some(a)), StaleStep::Outdated);
        assert_eq!(step(Some(a)), StaleStep::Outdated);
        // Another module (the reloaded page brought a new one) reloads again, once.
        assert_eq!(step(Some(b)), StaleStep::Reload);
        assert_eq!(step(Some(b)), StaleStep::Outdated);
        assert_eq!(step(None), StaleStep::Reload);
        assert_eq!(step(None), StaleStep::Outdated);
        assert_eq!(reload_mark(Some(a)), format!("rweb-reloaded:{a}"));
        assert_eq!(reload_mark(None), "rweb-reloaded:");
    }
}
