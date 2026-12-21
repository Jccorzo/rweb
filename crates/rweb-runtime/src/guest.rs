//! Guest pages: a page whose logic is a core WebAssembly module that follows the guest
//! contract (`docs/GUEST.md`), rather than Rust source the runtime interprets.
//!
//! The runtime holds everything about a guest page except running its code:
//!
//! - its identity: the module's BLAKE3 hash ([`ModuleHash`]), and its bytes checked against it
//!   before any engine sees them ([`VerifiedModule`]);
//! - its lifecycle ([`GuestState`]), changed in one place ([`GuestState::apply`]): a guest that
//!   stopped is never called again;
//! - what crosses the contract: the input records it is called with and the output it hands
//!   back ([`rweb_view::guest`]), checked against the contract's rules and the page's limits
//!   ([`GuestLimits`]);
//! - its requests, checked against the capabilities the page was granted and carried out by
//!   the same code that serves interpreted pages (the fetcher, the grant table, the store,
//!   the navigation queue, the embedder), then answered as response records;
//! - its view: each batch goes to a [`ViewReader`]; a batch the reader refuses keeps the last
//!   good frame, and the guest is told to send a whole snapshot;
//! - its log lines (`log` records, a panic's message among them): shown in the page's console,
//!   at most [`contract::log::MAX_LINES`] per call and [`contract::log::MAX_LINE_BYTES`] per
//!   line, and kept when the call that wrote them then failed (a trap after a panic);
//! - fetching its module from the page's origin by hash and verifying it
//!   ([`fetch_module`]); the runtime keeps verified bytes on disk where it keeps its caches
//!   ([`crate::cache::modules`]), read back through the same check.
//!
//! Running the code is an engine's: [`GuestEngine`] compiles a verified module,
//! [`GuestModule`] instantiates it, [`GuestInstance`] calls its exports. Each returns a future
//! and moves bytes only, so an engine may run the guest on another thread (the native one,
//! crate `rweb-guest`, on Wasmtime) or on the web platform's own WebAssembly. The engine
//! enforces what only it can: the time of each call and the guest's memory. The core reads no
//! clock and starts no thread.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fmt;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Poll, Waker};
use std::time::Duration;

use rweb_protocol::Capability;
use rweb_view::guest::{
    self as contract, Command, Input, Output, Request, Response, Start, decode_output, encode_input,
};
use rweb_view::vocab::Outcome;
use rweb_view::{BatchKind, Event, NodeId, Tree, encode_events};

use crate::bridge::{PageId, TabContext};
use crate::caps::CapabilityHandle;
use crate::capuse::{self, Begun, CapFailure, CapOp, CapValue, RunFailure};
use crate::console::Stream;
use crate::diag::Diagnostic;
use crate::nav::NavigationRequest;
use crate::transport::{LocalFuture, RpcOutcome};
use crate::view::{Shown, ViewBatch, ViewReader};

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

/// Where the bytes of a page's guest module came from: what the transfer log and the
/// developer tools say ([`crate::transport::TransferKind::Module`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModuleFrom {
    /// In the page's own stream (`GUEST_BYTES_ZSTD`), after its props.
    Stream,
    /// Held in memory from an earlier page of the origin in this process.
    Memory,
    /// Read back from the module store on disk ([`crate::cache::modules`]).
    Disk,
    /// Fetched from the module's address (`/_rweb/guest/<hash>`).
    Fetched,
}

impl ModuleFrom {
    /// How the transfer log and the developer tools name it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Stream => "in the stream",
            Self::Memory => "from memory",
            Self::Disk => "from disk",
            Self::Fetched => "fetched",
        }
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
pub trait GuestInstance {
    /// Copies `input` into a buffer from `rweb_alloc`, calls `export` with it, and returns its
    /// result and what it handed to `rweb.output`. An error says why the instance cannot go on
    /// (its time ran out, its memory limit was hit, it trapped, its output was too large), with
    /// what the guest handed over before it.
    fn call(&self, export: Export, input: Vec<u8>) -> LocalFuture<Result<CallOutput, CallFailed>>;
}

// ---- fetching a module ----------------------------------------------------------------------

/// Why an announced module could not be had.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModuleFetchError {
    /// The announced size is over the limit: nothing was fetched.
    TooLarge {
        /// The limit.
        limit: usize,
        /// The announced size.
        announced: usize,
    },
    /// The request failed, or its body was cut short or longer than announced.
    Fetch(String),
    /// The endpoint answered with another status.
    Status(u16),
    /// The bytes do not verify against the announced hash.
    Verify(StopReason),
}

impl fmt::Display for ModuleFetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { limit, announced } => write!(
                f,
                "the announced module is {announced} bytes, over the {limit}-byte limit"
            ),
            Self::Fetch(m) => write!(f, "the module could not be fetched: {m}"),
            Self::Status(s) => write!(f, "the module endpoint answered {s}"),
            Self::Verify(r) => write!(f, "the module was refused: {r}"),
        }
    }
}

impl std::error::Error for ModuleFetchError {}

/// Fetches the module with hash `hash` from `origin`'s module endpoint (`/_rweb/guest/<hash>`,
/// a `GET` with the origin's cookies, `200` only), reading at most `size` bytes (the
/// announced size, itself at most `limits.max_module_bytes`), and verifies the bytes against
/// the hash before anything else sees them.
pub async fn fetch_module(
    fetcher: &dyn crate::transport::Fetcher,
    origin: &str,
    hash: ModuleHash,
    size: usize,
    limits: &GuestLimits,
    stats: &crate::transport::TransferStats,
) -> Result<VerifiedModule, ModuleFetchError> {
    use crate::transport::{Credentials, Method, Request, read_body};
    if size > limits.max_module_bytes {
        return Err(ModuleFetchError::TooLarge {
            limit: limits.max_module_bytes,
            announced: size,
        });
    }
    let url = format!("{origin}{}", rweb_protocol::http::guest_path(&hash.0));
    stats.add_request(&url);
    let mut response = fetcher
        .fetch(Request {
            method: Method::Get,
            url,
            headers: Vec::new(),
            body: Vec::new(),
            credentials: Credentials::Include(rweb_protocol::cookie::SiteContext::SameSite),
            idempotent: false,
        })
        .await
        .map_err(|e| ModuleFetchError::Fetch(e.0))?;
    stats.add_answer(&response);
    if response.status != 200 {
        return Err(ModuleFetchError::Status(response.status));
    }
    let bytes = read_body(&mut response.body, size, "a guest module", stats)
        .await
        .map_err(|e| ModuleFetchError::Fetch(e.to_string()))?;
    VerifiedModule::verify(hash, bytes, limits.max_module_bytes).map_err(ModuleFetchError::Verify)
}

// ---- limits ---------------------------------------------------------------------------------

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
    /// The most requests waiting for their answer at once.
    pub max_in_flight: usize,
    /// The most event records waiting to be delivered (more are dropped, newest first).
    pub max_queued_events: usize,
    /// The most module bytes kept on disk across every origin, where the runtime keeps them
    /// ([`crate::Runtime::with_cache_dir`]); the least recently used go first.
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

    fn instance(&self, max_input_bytes: usize) -> InstanceLimits {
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
            Self::Ungranted(cap) => {
                write!(f, "the page asked for `{cap}`, which it was not granted")
            }
            Self::RefusedSnapshot(m) => write!(f, "the page's view cannot be drawn: {m}"),
            Self::GuestFailed(code) => write!(f, "the page gave up (code {code})"),
            Self::Engine(m) => write!(f, "the engine failed: {m}"),
            Self::Abandoned => f.write_str("the page was left in the middle of a call"),
            Self::Ended => f.write_str("the page was closed"),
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
/// A page made from a verified module ([`crate::Runtime::open_guest_page`]) starts at
/// `Verified`; one made from a module the embedder already compiled, while the page's stream
/// still arrived ([`crate::Runtime::open_compiled_guest_page`]), starts at `Compiled`.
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

/// One request waiting for its answer.
struct InFlight {
    number: NonZeroU32,
    answer: LocalFuture<Response>,
}

struct Inner {
    state: GuestState,
    /// Bumped when the guest stops: work begun before (a call, a request) carries the old
    /// value, and what it brings back is dropped.
    generation: u64,
    module: Option<ModuleSource>,
    instance: Option<Rc<dyn GuestInstance>>,
    start: Option<Start>,
    granted: Vec<(Capability, CapabilityHandle)>,
    queue: VecDeque<Input>,
    /// A resync was queued: the output of the call that delivers it must hold a snapshot.
    snapshot_due: bool,
    last_request: u32,
    in_flight: Vec<InFlight>,
    reader: ViewReader,
    view_instance: u64,
    view_seq: u64,
    /// The last batch the reader could not show (kept frame, or failed first frame).
    view_error: Option<Diagnostic>,
    driving: bool,
    waker: Option<Waker>,
    calls: u64,
    /// Server function calls answered `stale` (the server's schema moved on).
    stale: u32,
    /// Its start call returned: it ran (set by [`Inner::apply`] only).
    started: bool,
}

impl Inner {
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
        if moved == Moved::Yes && stopping {
            self.generation += 1;
            self.instance = None;
            self.module = None;
            self.queue.clear();
            self.in_flight.clear();
            self.snapshot_due = false;
            if let Some(w) = self.waker.take() {
                w.wake();
            }
        }
        moved
    }
}

/// Clears the driving mark of a page on every outcome of [`GuestPage::settle`]; when the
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
    }
}

/// What a guest page starts from: verified bytes it compiles, or a module its embedder
/// compiled already (while the page's stream was still arriving).
enum ModuleSource {
    Verified(VerifiedModule),
    Compiled(Rc<dyn GuestModule>),
}

/// A page whose logic is a guest module. See the module documentation.
///
/// Drive it with [`GuestPage::settle`]: after opening it (to compile, instantiate and start it)
/// and after each [`GuestPage::click`]. Read what to draw from [`GuestPage::tree`].
pub struct GuestPage {
    inner: Rc<RefCell<Inner>>,
    ctx: Rc<TabContext>,
    engine: Rc<dyn GuestEngine>,
    page: PageId,
    limits: GuestLimits,
}

impl fmt::Debug for GuestPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuestPage")
            .field("origin", &self.ctx.origin)
            .field("state", &self.inner.borrow().state)
            .finish_non_exhaustive()
    }
}

impl GuestPage {
    /// The page `module` in `ctx` (a context of its own), run by `engine`. Mints the grants of
    /// the capabilities `info` asks for; one the embedder refuses is not granted, and the start
    /// record does not list it.
    pub(crate) fn new(
        ctx: Rc<TabContext>,
        engine: Rc<dyn GuestEngine>,
        module: VerifiedModule,
        info: GuestPageInfo,
    ) -> Self {
        Self::from_source(ctx, engine, ModuleSource::Verified(module), info)
    }

    /// The page as [`GuestPage::new`] makes it, from a module `engine` already compiled: it
    /// starts in [`GuestState::Compiled`], and settling it makes its instance and starts it.
    pub(crate) fn compiled(
        ctx: Rc<TabContext>,
        engine: Rc<dyn GuestEngine>,
        module: Rc<dyn GuestModule>,
        info: GuestPageInfo,
    ) -> Self {
        Self::from_source(ctx, engine, ModuleSource::Compiled(module), info)
    }

    fn from_source(
        ctx: Rc<TabContext>,
        engine: Rc<dyn GuestEngine>,
        module: ModuleSource,
        info: GuestPageInfo,
    ) -> Self {
        let state = match module {
            ModuleSource::Verified(_) => GuestState::Verified,
            ModuleSource::Compiled(_) => GuestState::Compiled,
        };
        let page = PageId(1);
        ctx.page.set(Some(page));
        let shared = ctx.shared.clone();
        let limits = shared.limits.guest;
        let mut granted = Vec::new();
        for cap in info.capabilities {
            if granted.iter().any(|(c, _)| *c == cap) {
                continue;
            }
            let minted = shared
                .grants_do(|g| g.mint(&*shared.embedder, &ctx.origin, ctx.tab, Some(page), cap));
            if let Ok(id) = minted {
                granted.push((cap, CapabilityHandle::new(cap, id, &ctx.origin)));
            }
        }
        let start = Start {
            contract: contract::CONTRACT,
            // Every field of this contract level.
            level: Some(rweb_view::vocab::LEVEL),
            origin: Some(ctx.origin.clone()),
            route: Some(info.route),
            path: Some(info.path),
            params: Some(info.params),
            grants: Some(granted.iter().map(|(c, _)| u32::from(c.bit())).collect()),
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
                queue: VecDeque::new(),
                snapshot_due: false,
                last_request: 0,
                in_flight: Vec::new(),
                reader: ViewReader::default(),
                view_instance: 0,
                view_seq: 0,
                view_error: None,
                driving: false,
                waker: None,
                calls: 0,
                stale: 0,
                started: false,
            })),
            ctx,
            engine,
            page,
            limits,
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

    /// The tab context it runs in.
    pub fn context(&self) -> &Rc<TabContext> {
        &self.ctx
    }

    /// The tree to draw: the last frame the reader could show (kept when the guest stops).
    pub fn tree(&self) -> Rc<Tree> {
        self.inner.borrow().reader.tree().clone()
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
        self.inner
            .borrow()
            .granted
            .iter()
            .map(|(c, _)| *c)
            .collect()
    }

    /// Requests waiting for their answer.
    pub fn in_flight(&self) -> usize {
        self.inner.borrow().in_flight.len()
    }

    /// Calls made so far (the start call included).
    pub fn calls(&self) -> u64 {
        self.inner.borrow().calls
    }

    /// Whether its start call returned: it ran (and kept running until [`GuestPage::state`]
    /// says it stopped). A guest that stopped before this never showed anything of its own.
    pub fn started(&self) -> bool {
        self.inner.borrow().started
    }

    /// Whether it has work and nobody drives it: input is queued or requests wait for their
    /// answers, and no [`GuestPage::settle`] runs. Its embedder then calls `settle`.
    pub fn has_work(&self) -> bool {
        let inner = self.inner.borrow();
        !inner.driving
            && inner.state.stopped().is_none()
            && (!inner.queue.is_empty() || !inner.in_flight.is_empty())
    }

    /// How many of its server function calls were answered `stale`: the server's schema of the
    /// function is not the one the module was built with, so the page should be loaded again
    /// (a new announcement, a new module).
    pub fn stale_answers(&self) -> u32 {
        self.inner.borrow().stale
    }

    /// Navigations the guest asked for, oldest first.
    pub fn take_navigation_requests(&self) -> Vec<NavigationRequest> {
        std::mem::take(&mut *self.ctx.navigation_requests.borrow_mut())
    }

    /// Queues a click on `node` for the guest. Returns `false` when it was not queued: the
    /// guest is stopped, or too many events are waiting.
    pub fn click(&self, node: NodeId) -> bool {
        self.queue_events(encode_events(&[Event::Click { node }]))
    }

    /// Queues view format event records for the guest; see [`GuestPage::click`].
    pub fn queue_events(&self, events: Vec<u8>) -> bool {
        let mut inner = self.inner.borrow_mut();
        if inner.state.stopped().is_some() {
            return false;
        }
        let queued = inner
            .queue
            .iter()
            .filter(|i| matches!(i, Input::Events(_)))
            .count();
        if queued >= self.limits.max_queued_events {
            return false;
        }
        inner.queue.push_back(Input::Events(events));
        if let Some(w) = inner.waker.take() {
            w.wake();
        }
        true
    }

    /// Stops the guest for `reason` (the embedder's: [`StopReason::Ended`] when the page goes).
    /// Returns whether it was running.
    pub fn stop(&self, reason: StopReason) -> bool {
        self.inner.borrow_mut().apply(GuestEvent::Stop(reason)) == Moved::Yes
    }

    /// Closes the page: the guest stops, and its grants and prompts go.
    pub fn close(&self) {
        self.stop(StopReason::Ended);
        self.ctx.shared.grants_do(|g| g.tab_closed(self.ctx.tab));
        self.ctx.gpu.close();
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
                    !inner.queue.is_empty(),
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

    /// Compiles (unless it was made from a compiled module), instantiates and starts the guest.
    async fn boot(&self) {
        let (generation, source) = {
            let mut inner = self.inner.borrow_mut();
            let source = inner.module.take();
            let applies = match (&inner.state, &source) {
                (GuestState::Compiled, Some(ModuleSource::Compiled(_))) => true,
                (_, Some(ModuleSource::Verified(_))) => {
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
            Some(ModuleSource::Verified(module)) => {
                let compiled = self.engine.compile(module).await;
                let Some(compiled) = self.resume(generation, compiled) else {
                    return;
                };
                self.inner.borrow_mut().apply(GuestEvent::Compiled);
                compiled
            }
            None => return,
        };
        let limits = self.limits.instance(self.max_input_bytes());
        let instance = compiled.instantiate(limits).await;
        let Some(instance) = self.resume(generation, instance) else {
            return;
        };
        let input = {
            let mut inner = self.inner.borrow_mut();
            inner.instance = Some(instance.clone());
            inner.apply(GuestEvent::Instantiated);
            let start = inner.start.take().unwrap_or_default();
            inner.snapshot_due = true;
            inner.calls += 1;
            encode_input(&[Input::Start(start)])
        };
        let out = self.logged(instance.call(Export::Start, input).await);
        if let Some(out) = self.resume(generation, out) {
            self.take_output(out);
        }
    }

    /// Shows the log lines of a call's output in the page's console (also when the call
    /// failed: they say why), and gives the call's result.
    fn logged(&self, result: Result<CallOutput, CallFailed>) -> Result<CallOutput, StopReason> {
        let bytes = match &result {
            Ok(out) => &out.output,
            Err(failed) => &failed.output,
        };
        let logs = contract::decode_logs(bytes);
        if !logs.lines.is_empty() || logs.dropped > 0 {
            let mut console = self.ctx.console.borrow_mut();
            for line in logs.lines {
                let (stream, text) = match line.kind {
                    contract::log::ERR => (Stream::Stderr, line.text),
                    contract::log::PANIC => (Stream::Stderr, format!("panicked: {}", line.text)),
                    _ => (Stream::Stdout, line.text),
                };
                let cut = if line.cut { "…" } else { "" };
                console.push(stream, Some(self.page), &format!("{text}{cut}\n"));
            }
            if logs.dropped > 0 {
                console.push(
                    Stream::Stderr,
                    Some(self.page),
                    &format!("({} more log lines of this call dropped)\n", logs.dropped),
                );
            }
        }
        result.map_err(|f| f.reason)
    }

    /// Calls the guest with every queued input record.
    async fn deliver(&self) {
        let (generation, instance, input) = {
            let mut inner = self.inner.borrow_mut();
            let Some(instance) = inner.instance.clone() else {
                return;
            };
            if inner.apply(GuestEvent::Call) != Moved::Yes {
                return;
            }
            let records: Vec<Input> = inner.queue.drain(..).collect();
            inner.calls += 1;
            (inner.generation, instance, encode_input(&records))
        };
        let out = self.logged(instance.call(Export::Input, input).await);
        if let Some(out) = self.resume(generation, out) {
            self.take_output(out);
        }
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

    /// The most input one call may carry: a response body of the largest size, and room for
    /// the records around it and the queued events.
    fn max_input_bytes(&self) -> usize {
        let shared = &self.ctx.shared;
        shared.limits.max_rpc_response_bytes.saturating_mul(2) + 1024 * 1024
    }

    /// Checks a call's output against the contract and the limits, then shows its batch and
    /// begins its requests. Anything wrong stops the guest before any of it takes effect.
    fn take_output(&self, out: CallOutput) {
        let checked = self.check_output(out);
        let mut inner = self.inner.borrow_mut();
        let output = match checked {
            Ok(o) => o,
            Err(reason) => {
                inner.apply(GuestEvent::Stop(reason));
                return;
            }
        };
        // The batch.
        if let Some((kind, bytes)) = output.batch {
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
            inner.snapshot_due = false;
            match inner.reader.show(self.page, Ok(&batch)) {
                Shown::Drawn(_) => inner.view_error = None,
                Shown::Kept { error, .. } | Shown::Failed { error, .. }
                    if kind == BatchKind::Snapshot =>
                {
                    inner.apply(GuestEvent::Stop(StopReason::RefusedSnapshot(error.message)));
                    return;
                }
                Shown::Kept { error, .. } | Shown::Failed { error, .. } => {
                    // The tree no longer follows the guest: it must send a whole snapshot.
                    inner.view_error = Some(error);
                    inner.snapshot_due = true;
                    inner.queue.push_back(Input::Resync);
                }
            }
        }
        // The requests.
        for request in output.requests {
            inner.last_request = request.number.get();
            match self.begin(&inner, request) {
                Ok(flight) => inner.in_flight.push(flight),
                Err(answer) => inner.queue.push_back(Input::Response(answer)),
            }
        }
        inner.apply(GuestEvent::Returned);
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
        if inner.snapshot_due && !matches!(output.batch, Some((BatchKind::Snapshot, _))) {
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
                && !inner.granted.iter().any(|(c, _)| *c == cap)
            {
                return Err(StopReason::Ungranted(cap));
            }
        }
        if inner.in_flight.len() + output.requests.len() > self.limits.max_in_flight {
            return Err(StopReason::TooManyInFlight);
        }
        Ok(output)
    }

    /// Begins `request`: a future for its answer, or the answer now.
    fn begin(&self, inner: &Inner, request: Request) -> Result<InFlight, Response> {
        let number = request.number;
        let tab = &self.ctx;
        let op = match request.command {
            Command::Call { name, schema, body } => {
                return Ok(InFlight {
                    number,
                    answer: call(tab.clone(), number, name, schema, body),
                });
            }
            Command::Unknown { .. } => {
                return Err(Response::new(number, Outcome::Unsupported, Vec::new()));
            }
            Command::OriginGet { path } => CapOp::OriginGet(path),
            Command::CrossOriginGet { url } => CapOp::cross_get(url),
            Command::StoreGet { key } => CapOp::KvGet(key),
            Command::StoreSet { key, value } => CapOp::KvSet(key, value),
            Command::StoreRemove { key } => CapOp::KvRemove(key),
            Command::Navigate { target } => CapOp::Go(target),
            Command::ClipboardRead => CapOp::ClipboardRead,
            Command::ClipboardWrite { text } => CapOp::ClipboardWrite(text),
            Command::PickFile => CapOp::Pick,
        };
        let cap = match capability_of_op(&op) {
            Some(c) => c,
            None => return Err(Response::new(number, Outcome::Unsupported, Vec::new())),
        };
        let Some((_, handle)) = inner.granted.iter().find(|(c, _)| *c == cap) else {
            return Err(Response::message(
                number,
                Outcome::Refused,
                &format!("`{cap}` was not granted"),
            ));
        };
        match capuse::begin(tab, handle, cap, op) {
            Begun::Now(r) => Err(answer(number, r)),
            Begun::Later(f) => Ok(InFlight {
                number,
                answer: Box::pin(async move { answer(number, f.await) }),
            }),
        }
    }

    /// Waits until a request is answered, input is queued or the guest stops; moves the
    /// answers into the queue.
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
            inner
                .queue
                .extend(answered.into_iter().map(Input::Response));
            if progressed || inner.in_flight.is_empty() {
                inner.waker = None;
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
    }
}

impl Drop for GuestPage {
    fn drop(&mut self) {
        if self.inner.borrow().state.stopped().is_none() {
            self.close();
        }
    }
}

/// The capability a command needs, if any (`call` needs none, as for interpreted pages).
pub fn capability_of(command: &Command) -> Option<Capability> {
    Some(match command {
        Command::Call { .. } | Command::Unknown { .. } => return None,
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

fn capability_of_op(op: &CapOp) -> Option<Capability> {
    Some(match op {
        CapOp::OriginGet(_) => Capability::OriginHttp,
        CapOp::CrossGet(..) => Capability::CrossOriginHttp,
        CapOp::KvGet(_) | CapOp::KvSet(..) | CapOp::KvRemove(_) => Capability::OriginKvStore,
        CapOp::Go(_) => Capability::Navigator,
        CapOp::ClipboardRead => Capability::ClipboardRead,
        CapOp::ClipboardWrite(_) => Capability::ClipboardWrite,
        CapOp::Pick => Capability::FilePickerRead,
    })
}

/// A capability use's end as a response record.
fn answer(number: NonZeroU32, result: Result<capuse::CapResult, RunFailure>) -> Response {
    match result {
        Ok(Ok(value)) => {
            let mut body = Vec::new();
            match value {
                CapValue::Unit => {}
                CapValue::Text(t) => body = t.into_bytes(),
                CapValue::MaybeText(None) | CapValue::File(None) => body.push(0),
                CapValue::MaybeText(Some(t)) => {
                    body.push(1);
                    body.extend_from_slice(t.as_bytes());
                }
                CapValue::File(Some((name, text))) => {
                    body.push(1);
                    contract::put_bytes(&mut body, name.as_bytes());
                    body.extend_from_slice(text.as_bytes());
                }
            }
            Response::new(number, Outcome::Ok, body)
        }
        Ok(Err(CapFailure::Failed(m))) => Response::message(number, Outcome::Error, &m),
        Ok(Err(CapFailure::Status(s))) => Response::status(number, s, ""),
        Ok(Err(CapFailure::Refused(m))) => Response::message(number, Outcome::Refused, &m),
        // For an interpreted page these fail its run; a guest is answered with a refusal.
        Err(RunFailure(m)) => Response::message(number, Outcome::Refused, &m),
    }
}

/// A server function call of the page's app, as interpreted pages make it: the arguments
/// `POST`ed with the schema the guest was built with; a `409` is answered `stale`, with the
/// server's current schema.
fn call(
    tab: Rc<TabContext>,
    number: NonZeroU32,
    name: String,
    schema: u64,
    body: Vec<u8>,
) -> LocalFuture<Response> {
    Box::pin(async move {
        let Ok(rpc_name) = rweb_protocol::RpcName::parse(&name) else {
            return Response::message(
                number,
                Outcome::Error,
                &format!("`{name}` is not a server function name"),
            );
        };
        let shared = tab.shared.clone();
        let outcome = crate::transport::rpc_exchange(
            &*shared.fetcher,
            &tab.origin,
            &rpc_name,
            rweb_protocol::SchemaHash::from_u64(schema),
            body,
            // A guest's call does not say whether its function is idempotent: never sent twice.
            false,
            None,
            &shared.limits,
            &tab.stats,
        )
        .await;
        match outcome {
            Ok(RpcOutcome::Reply(bytes)) => Response::new(number, Outcome::Ok, bytes),
            Ok(RpcOutcome::Conflict(code)) => Response::new(
                number,
                Outcome::Stale,
                code.current
                    .map(|c| c.as_u64().to_le_bytes().to_vec())
                    .unwrap_or_default(),
            ),
            Err(rweb::rpc::RpcError::Server { status, message }) => {
                Response::status(number, status, &message)
            }
            Err(e) => Response::message(number, Outcome::Error, &e.to_string()),
        }
    })
}
