//! Guest pages: a page whose logic is a core WebAssembly module that follows the guest
//! contract (`docs/GUEST.md`).
//!
//! The host's core lives in crate `rweb-host` and is re-exported here: the module's identity,
//! the engine traits, the limits, the one lifecycle ([`GuestState`] and its mover) and the
//! driver ([`GuestDriver`]) that calls a guest and checks its output. The runtime adds what
//! only it has:
//!
//! - a page made in one of its tabs' contexts ([`GuestPage`], from
//!   [`crate::Runtime::open_guest_page`]): the grants of the capabilities the page asks for
//!   are minted from its grant table, and the guest's requests are carried out over the tab's
//!   fetcher, grant table, store, navigation queue and embedder, then answered as response
//!   records;
//! - its log lines shown in the page's console (`log` records, a panic's message among them);
//! - a page driven by its server, whose instance is remote ([`crate::server_page`]);
//! - fetching a module from the page's origin by hash and verifying it ([`fetch_module`]);
//!   the runtime keeps verified bytes on disk in its cache directory
//!   ([`crate::cache::modules`]), read back through the same check.

use std::fmt;
use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::Duration;

use rweb_protocol::Capability;
use rweb_view::NodeId;
use rweb_view::guest::{self as contract, Command, Logs, Request, Response};
use rweb_view::vocab::Outcome;

pub use rweb_host::guest::*;

use crate::caps::CapabilityHandle;
use crate::capuse::{self, CapFailure, CapOp, CapValue};
use crate::console::Stream;
use crate::context::{PageId, TabContext};
use crate::nav::NavigationRequest;
use crate::transport::{FetchError, FetchErrorKind, LoadError, LocalFuture, RpcOutcome};

/// Where the bytes of a page's guest module came from: what the transfer log and the
/// developer tools say ([`crate::transport::TransferKind::Module`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModuleFrom {
    /// In the page's own stream (`GUEST_BYTES_ZSTD`), after the page's part of it.
    Stream,
    /// Held in memory from an earlier page of the origin in this process, or brought by another
    /// page that needed it at the same time.
    Memory,
    /// Read back from the module store on disk ([`crate::cache::modules`]).
    Disk,
    /// Fetched from the module's address (`/_rweb/guest/<hash>`).
    Fetched,
    /// There is none: the page is driven by its server ([`crate::server_page`]).
    Server,
}

impl ModuleFrom {
    /// How the transfer log and the developer tools name it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Stream => "in the stream",
            Self::Memory => "from memory",
            Self::Disk => "from disk",
            Self::Fetched => "fetched",
            Self::Server => "driven by its server",
        }
    }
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
    /// The request did not complete, or what it brought is not of the announced size.
    Fetch(FetchError),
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
            Self::Fetch(e) => write!(f, "the module could not be fetched: {e}"),
            Self::Status(s) => write!(f, "the module endpoint answered {s}"),
            Self::Verify(r) => write!(f, "the module was refused: {r}"),
        }
    }
}

impl std::error::Error for ModuleFetchError {}

impl ModuleFetchError {
    /// The bytes that came are not the module's, or stopped coming, as `e` says.
    pub(crate) fn not_read(e: LoadError) -> Self {
        let kind = match &e {
            LoadError::Fetch(e) => e.kind(),
            _ => FetchErrorKind::Unreadable,
        };
        Self::Fetch(FetchError::new(kind, e.to_string()))
    }
}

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
        .map_err(ModuleFetchError::Fetch)?;
    stats.add_answer(&response);
    if response.status != 200 {
        return Err(ModuleFetchError::Status(response.status));
    }
    let bytes = read_body(&mut response.body, size, "a guest module", stats)
        .await
        .map_err(ModuleFetchError::not_read)?;
    VerifiedModule::verify(hash, bytes, limits.max_module_bytes).map_err(ModuleFetchError::Verify)
}

// ---- the page -------------------------------------------------------------------------------

/// A guest page in a context of its own (see [`crate::Runtime::open_guest_page`]): a
/// [`GuestDriver`] whose requests the runtime carries out. Its methods are the driver's, plus
/// the context's navigation requests and closing it.
///
/// Drive it with [`GuestPage::settle`]: after opening it (to compile, instantiate and start it)
/// and after each [`GuestPage::click`]. Read what to draw from [`GuestPage::tree`].
pub struct GuestPage {
    driver: GuestDriver,
    ctx: Rc<TabContext>,
}

impl std::fmt::Debug for GuestPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GuestPage")
            .field("origin", &self.ctx.origin)
            .field("state", &self.driver.state())
            .finish_non_exhaustive()
    }
}

/// What carries out a runtime guest page's requests: its tab context and the grants minted for
/// it.
struct RuntimeHost {
    ctx: Rc<TabContext>,
    page: PageId,
    granted: Vec<(Capability, CapabilityHandle)>,
}

impl GuestHost for RuntimeHost {
    fn now(&self) -> Option<Duration> {
        self.ctx.shared.now()
    }

    fn begin(&self, request: Request) -> Begun {
        let number = request.number;
        let tab = &self.ctx;
        let op = match request.command {
            Command::Call { name, schema, body } => {
                return Begun::Later(call(tab.clone(), number, name, schema, body));
            }
            // The driver carries out the timers itself.
            Command::StartTimer { .. } | Command::StopTimer { .. } | Command::Unknown { .. } => {
                return Begun::Now(Response::new(number, Outcome::Unsupported, Vec::new()));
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
        let cap = capability_of_op(&op);
        let Some((_, handle)) = self.granted.iter().find(|(c, _)| *c == cap) else {
            return Begun::Now(Response::message(
                number,
                Outcome::Refused,
                &format!("`{cap}` was not granted"),
            ));
        };
        match capuse::begin(tab, handle, cap, op) {
            capuse::Begun::Now(r) => Begun::Now(answer(number, r)),
            capuse::Begun::Later(f) => {
                Begun::Later(Box::pin(async move { answer(number, f.await) }))
            }
        }
    }

    fn log(&self, logs: Logs) {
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
        let (setup, host) = Self::setup(&ctx, info);
        let driver = GuestDriver::new(engine, module, setup, host);
        Self { driver, ctx }
    }

    /// The page as [`GuestPage::new`] makes it, from a module an engine already compiled: it
    /// starts in [`GuestState::Compiled`], and settling it makes its instance and starts it.
    pub(crate) fn compiled(
        ctx: Rc<TabContext>,
        module: Rc<dyn GuestModule>,
        info: GuestPageInfo,
    ) -> Self {
        let (setup, host) = Self::setup(&ctx, info);
        let driver = GuestDriver::compiled(module, setup, host);
        Self { driver, ctx }
    }

    fn setup(ctx: &Rc<TabContext>, info: GuestPageInfo) -> (GuestSetup, Rc<RuntimeHost>) {
        let page = PageId(1);
        ctx.page.set(Some(page));
        let shared = ctx.shared.clone();
        let mut granted: Vec<(Capability, CapabilityHandle)> = Vec::new();
        for cap in info.capabilities.iter().copied() {
            if granted.iter().any(|(c, _)| *c == cap) {
                continue;
            }
            let minted = shared
                .grants_do(|g| g.mint(&*shared.embedder, &ctx.origin, ctx.tab, Some(page), cap));
            if let Ok(id) = minted {
                granted.push((cap, CapabilityHandle::new(cap, id, &ctx.origin)));
            }
        }
        let setup = GuestSetup {
            page,
            origin: ctx.origin.clone(),
            info,
            granted: granted.iter().map(|(c, _)| *c).collect(),
            limits: shared.limits.guest,
            // A response body of the largest size, and room for the records around it and the
            // queued events.
            max_input_bytes: shared.limits.max_rpc_response_bytes.saturating_mul(2) + 1024 * 1024,
        };
        let host = Rc::new(RuntimeHost {
            ctx: ctx.clone(),
            page,
            granted,
        });
        (setup, host)
    }

    /// The driver.
    pub fn driver(&self) -> &GuestDriver {
        &self.driver
    }

    /// Its state.
    pub fn state(&self) -> GuestState {
        self.driver.state()
    }

    /// The page's id in its reader.
    pub fn page(&self) -> PageId {
        self.driver.page()
    }

    /// The tab context it runs in.
    pub fn context(&self) -> &Rc<TabContext> {
        &self.ctx
    }

    /// The tree to draw: the last frame the reader could show (kept when the guest stops).
    pub fn tree(&self) -> Rc<rweb_view::Tree> {
        self.driver.tree()
    }

    /// What to show over the tree, if anything ([`GuestDriver::banner`]).
    pub fn banner(&self) -> Option<String> {
        self.driver.banner()
    }

    /// The capabilities the page was granted, in the order of the start record.
    pub fn granted(&self) -> Vec<Capability> {
        self.driver.granted()
    }

    /// Requests waiting for their answer.
    pub fn in_flight(&self) -> usize {
        self.driver.in_flight()
    }

    /// Calls made so far (the start call included).
    pub fn calls(&self) -> u64 {
        self.driver.calls()
    }

    /// Whether its start call returned ([`GuestDriver::started`]).
    pub fn started(&self) -> bool {
        self.driver.started()
    }

    /// Whether it has work and nobody drives it ([`GuestDriver::has_work`]).
    pub fn has_work(&self) -> bool {
        self.driver.has_work()
    }

    /// Whether it may draw by itself, when something changes on its server
    /// ([`GuestDriver::watches`]).
    pub fn watches(&self) -> bool {
        self.driver.watches()
    }

    /// How many of its server function calls were answered `stale`
    /// ([`GuestDriver::stale_answers`]).
    pub fn stale_answers(&self) -> u32 {
        self.driver.stale_answers()
    }

    /// Navigations the guest asked for, oldest first.
    pub fn take_navigation_requests(&self) -> Vec<NavigationRequest> {
        std::mem::take(&mut *self.ctx.navigation_requests.borrow_mut())
    }

    /// Queues a click on `node` for the guest ([`GuestDriver::click`]).
    pub fn click(&self, node: NodeId) -> bool {
        self.driver.click(node)
    }

    /// Queues view format event records for the guest ([`GuestDriver::queue_events`]).
    pub fn queue_events(&self, events: Vec<u8>) -> bool {
        self.driver.queue_events(events)
    }

    /// Stops the guest for `reason` ([`GuestDriver::stop`]).
    pub fn stop(&self, reason: StopReason) -> bool {
        self.driver.stop(reason)
    }

    /// Closes the page: the guest stops, and its grants and prompts go.
    pub fn close(&self) {
        self.stop(StopReason::Ended);
        self.ctx.shared.grants_do(|g| g.tab_closed(self.ctx.tab));
        self.ctx.gpu.close();
    }

    /// Starts the guest, leaving its requests' answers to [`GuestPage::settle`]
    /// ([`GuestDriver::start`]).
    pub async fn start(&self) {
        self.driver.start().await;
    }

    /// Moves on when what a window shows of it may have changed ([`GuestDriver::revision`]).
    pub fn revision(&self) -> u64 {
        self.driver.revision()
    }

    /// Drives the guest until it has nothing to do ([`GuestDriver::settle`]).
    pub async fn settle(&self) {
        self.driver.settle().await;
    }

    /// Waits for what it draws by itself and shows it ([`GuestDriver::listen`]).
    pub async fn listen(&self) {
        self.driver.listen().await;
    }

    /// Whether the user may see it ([`GuestDriver::set_shown`]).
    pub fn set_shown(&self, shown: bool) {
        self.driver.set_shown(shown);
    }
}

impl Drop for GuestPage {
    fn drop(&mut self) {
        if self.driver.state().stopped().is_none() {
            self.close();
        }
    }
}

fn capability_of_op(op: &CapOp) -> Capability {
    match op {
        CapOp::OriginGet(_) => Capability::OriginHttp,
        CapOp::CrossGet(..) => Capability::CrossOriginHttp,
        CapOp::KvGet(_) | CapOp::KvSet(..) | CapOp::KvRemove(_) => Capability::OriginKvStore,
        CapOp::Go(_) => Capability::Navigator,
        CapOp::ClipboardRead => Capability::ClipboardRead,
        CapOp::ClipboardWrite(_) => Capability::ClipboardWrite,
        CapOp::Pick => Capability::FilePickerRead,
    }
}

/// A capability use's end as a response record.
fn answer(number: NonZeroU32, result: capuse::CapResult) -> Response {
    match result {
        Ok(value) => {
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
        Err(CapFailure::Failed(m)) => Response::message(number, Outcome::Error, &m),
        Err(CapFailure::Status(s)) => Response::status(number, s, ""),
        Err(CapFailure::Refused(m)) => Response::message(number, Outcome::Refused, &m),
    }
}

/// A server function call of the page's app: the arguments `POST`ed with the schema the guest
/// was started with; a `409` is answered `stale`, with the server's current schema.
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
            &shared.limits,
            &tab.stats,
        )
        .await;
        match outcome {
            Ok(RpcOutcome::Reply(bytes)) => Response::new(number, Outcome::Ok, bytes),
            Ok(RpcOutcome::Stale { current }) => Response::new(
                number,
                Outcome::Stale,
                current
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
