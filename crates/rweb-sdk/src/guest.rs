//! The guest side of a page compiled to WebAssembly (`docs/GUEST.md`): an app's client build,
//! compiled for `wasm32-unknown-unknown`, runs its pages inside the browser as a guest.
//!
//! An app declares the pages it exposes once, with [`guest_pages!`](crate::guest_pages):
//!
//! ```ignore
//! rweb::guest_pages!(orders::order_actions);
//! ```
//!
//! which exports the contract's functions (on `wasm32` only) over a [`GuestRuntime`]. The
//! runtime:
//!
//! - starts the page the start record names: its route parameters, props and capabilities
//!   become the page function's arguments ([`PageArgs`]; `#[page]` writes the adapter);
//! - renders it through [`NativeView`], for the vocabulary level the start record says the host
//!   reads, so its batches are the bytes the page gives natively (and the server's first frame of
//!   it) at that level;
//! - runs click handlers by node id, and the tasks they spawn on a small single-threaded
//!   executor, until every task is waiting;
//! - turns server function calls ([`crate::rpc`]) and capability uses into requests, and
//!   resumes the waiting task when the answer comes;
//! - renders once at the end of each call, when something asked for it, and sends a whole
//!   snapshot when the host asks for one;
//! - in a guest, hands a panic's message to the host as a `log` record before the trap that
//!   follows it, so the browser's console shows why the page stopped.
//!
//! `guest_pages!` also writes the module's self-description: a custom section listing the
//! contract level, the view vocabulary level and the pages' routes, which the server reads
//! when it loads the module.
//!
//! [`GuestRuntime`] is plain Rust and runs natively too, which is how its tests drive it, and
//! how a server runs a page whose logic stays on the server (`docs/SERVER.md`, "Server-driven
//! pages"): the same start record, executor and render, many runtimes on one thread. What a
//! call makes (its requests, its server function transport) belongs to the runtime only while
//! the call runs; a runtime given a waker ([`GuestRuntime::set_waker`]) wakes it when a task
//! is woken from outside a call, and says whether any task is still working
//! ([`GuestRuntime::busy`]) or waits for a change ([`GuestRuntime::watching`]).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::num::NonZeroU32;
use std::pin::Pin;
use std::rc::Rc;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake, Waker};

use rweb_protocol::{Capability, RpcName, SchemaHash};
use rweb_view::guest::{Command, GuestError, Input, Output, Request, Response, decode_input};
use rweb_view::vocab::Outcome;
use rweb_view::waiting::Places;
use rweb_view::{BatchKind, Event, Limits, encode};
use serde::de::DeserializeOwned;

use crate::caps::{__runtime_only, CapabilityValue};
use crate::rpc::{RpcError, RpcFuture, RpcRequest, RpcTransport};
use crate::ui::{App, Div, LocalTask, Window};
use crate::view::{ClickError, NativeView, RenderError};
use crate::watch::Waits;

/// What an rweb app's guest expects in the start record's input bytes (postcard): the page's
/// props, and the schema hash of each server function it may call (by name,
/// `orders::load_order`), for the calls its compiled stubs make.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PageInput {
    /// The page's props (postcard), as its loader produced them; empty for a page without.
    pub props: Vec<u8>,
    /// The schema hash of each server function, by name.
    pub schemas: Vec<(String, u64)>,
}

/// What a page function receives, before `#[page]`'s adapter turns it into its arguments.
#[derive(Debug)]
pub struct PageArgs {
    origin: String,
    params: Vec<(String, String)>,
    props: Vec<u8>,
    grants: Grants,
}

/// Where a page's capabilities come from.
#[derive(Debug)]
enum Grants {
    /// A guest in the browser: the capabilities the host granted (it checks every use
    /// against its own grants).
    Granted(Vec<Capability>),
    /// A first render on the server ([`first_frame`]): every capability is an inert value
    /// (grant `0`, which a browser never issues), so it authorizes nothing anywhere.
    Inert,
}

impl PageArgs {
    /// The arguments of a page rendered on the server for its first frame: its route
    /// parameters and props, no origin, and inert capabilities.
    fn for_first_frame(params: Vec<(String, String)>, props: Vec<u8>) -> Self {
        Self {
            origin: String::new(),
            params,
            props,
            grants: Grants::Inert,
        }
    }

    /// Route parameter `name`, parsed.
    pub fn route_param<T: FromStr>(&self, name: &str) -> Result<T, PageError> {
        let value = self
            .params
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v)
            .ok_or_else(|| PageError::MissingParam(name.to_owned()))?;
        value.parse().map_err(|_| PageError::BadParam {
            name: name.to_owned(),
            value: value.clone(),
        })
    }

    /// The props, decoded.
    pub fn props<T: DeserializeOwned>(&self) -> Result<T, PageError> {
        postcard::from_bytes(&self.props).map_err(|e| PageError::Props(e.to_string()))
    }

    /// Capability `C`, if the page was granted it. On the server (a first frame) every
    /// capability is an inert value that authorizes nothing.
    pub fn capability<C: CapabilityValue>(&self) -> Result<C, PageError> {
        match &self.grants {
            Grants::Granted(grants) if !grants.contains(&C::KIND) => {
                Err(PageError::NotGranted(C::KIND))
            }
            // In a guest, the host checks every use against its own grant; the id is the
            // capability's bit number.
            Grants::Granted(_) => Ok(__runtime_only::grant(
                u64::from(C::KIND.bit()),
                &self.origin,
            )),
            Grants::Inert => Ok(__runtime_only::grant(0, "")),
        }
    }
}

/// Why a page cannot be given its arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageError {
    /// A route parameter is missing.
    MissingParam(String),
    /// A route parameter does not parse.
    BadParam {
        /// Its name.
        name: String,
        /// Its value.
        value: String,
    },
    /// The props do not decode.
    Props(String),
    /// A capability the page asks for was not granted.
    NotGranted(Capability),
}

impl fmt::Display for PageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingParam(n) => write!(f, "route parameter `{n}` is missing"),
            Self::BadParam { name, value } => {
                write!(
                    f,
                    "route parameter `{name}` is `{value}`, which does not parse"
                )
            }
            Self::Props(e) => write!(f, "the props do not decode: {e}"),
            Self::NotGranted(c) => write!(f, "`{c}` was not granted"),
        }
    }
}

impl std::error::Error for PageError {}

/// A page's render, from its arguments: what `#[page]`'s adapter is.
pub type RenderFn = fn(&PageArgs, &mut Window, &mut App) -> Result<Div, PageError>;

/// One page a guest exposes: its route pattern, its render and the identity of the build it
/// belongs to. `#[page]` writes one per interactive page (as `__rweb_guest_page_<name>`).
#[derive(Clone, Copy)]
pub struct GuestPageDef {
    /// The route pattern (`/orders/{id}/actions`).
    pub route: &'static str,
    /// The render.
    pub render: RenderFn,
    /// The identity of the build of the crate the page is declared in
    /// ([`crate::meta::BuildIdentity`]): what the module's self-description carries.
    pub build: Option<crate::meta::BuildIdentity>,
}

impl fmt::Debug for GuestPageDef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuestPageDef")
            .field("route", &self.route)
            .field("build", &self.build)
            .finish_non_exhaustive()
    }
}

/// Why a guest gives up (its export returns [`GuestFault::code`]).
///
/// Its words are made when it is shown, which a guest never does: a module that sends the code
/// alone does not hold what makes them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuestFault {
    /// The input does not decode, or is not what the call expects.
    BadInput(InputFault),
    /// Called out of order (input before start, start twice).
    OutOfOrder,
    /// The start record names a route this guest does not expose.
    NoPage(String),
    /// The page cannot be given its arguments.
    Page(PageError),
    /// A render cannot be drawn.
    Render(RenderError),
    /// Renders kept asking for more renders within one call.
    RenderLoop,
    /// The start record lacks a field this guest needs (its name).
    MissingField(&'static str),
}

impl GuestFault {
    /// The code the export returns: never 0.
    pub fn code(&self) -> i32 {
        match self {
            Self::BadInput(_) => 1,
            Self::OutOfOrder => 2,
            Self::NoPage(_) => 3,
            Self::Page(_) => 4,
            Self::Render(_) => 5,
            Self::RenderLoop => 6,
            Self::MissingField(_) => 7,
        }
    }
}

impl fmt::Display for GuestFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadInput(e) => write!(f, "the input is not what the call expects: {e}"),
            Self::OutOfOrder => f.write_str("the guest was called out of order"),
            Self::NoPage(r) => write!(f, "this guest has no page for `{r}`"),
            Self::Page(e) => e.fmt(f),
            Self::Render(e) => e.fmt(f),
            Self::RenderLoop => f.write_str("the page kept asking to be rendered again"),
            Self::MissingField(name) => write!(f, "the start record has no `{name}` field"),
        }
    }
}

impl std::error::Error for GuestFault {}

/// What is wrong with the input of a call ([`GuestFault::BadInput`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputFault {
    /// Its records do not decode.
    Records(GuestError),
    /// The start call holds something else than one start record.
    NoStart,
    /// The start record's input is no [`PageInput`].
    PageInput(postcard::Error),
    /// Its events do not decode, or are past a bound.
    Events(rweb_view::Error),
}

impl fmt::Display for InputFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Records(e) => e.fmt(f),
            Self::NoStart => f.write_str("the start call holds one start record"),
            Self::PageInput(e) => write!(f, "the page input: {e}"),
            Self::Events(e) => write!(f, "the events: {e}"),
        }
    }
}

impl std::error::Error for InputFault {}

/// Why a page's first frame could not be rendered on the server ([`first_frame`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FirstFrameError {
    /// The page cannot be given its arguments.
    Page(PageError),
    /// Its render cannot be drawn.
    Render(RenderError),
}

impl fmt::Display for FirstFrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Page(e) => e.fmt(f),
            Self::Render(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for FirstFrameError {}

/// The first frame of an interactive page, rendered natively (on the server): the bytes of
/// the view snapshot batch its first render gives, in the form a reader of any vocabulary level
/// takes ([`first_frame_for_level`] at level 0).
///
/// `render` is the page's adapter (`#[page]` writes it), `params` its route parameters and
/// `props` its loader's result (postcard; empty for a page without a loader). Only the first
/// synchronous render counts: the tasks it spawns are dropped without being polled, so no
/// server function, capability use or timer runs; capabilities are inert values that
/// authorize nothing; the page sees no origin. A page that renders differently in its first
/// guest call (a task that finishes at once, a render that asks for another) gives a frame
/// the guest's first snapshot replaces.
pub fn first_frame(
    render: RenderFn,
    params: Vec<(String, String)>,
    props: Vec<u8>,
) -> Result<Vec<u8>, FirstFrameError> {
    first_frame_for_level(render, params, props, 0)
}

/// [`first_frame`] for a reader that knows the vocabulary up to `level`, 0 for one that did not
/// say: the same bytes a guest's first render of the page gives from the same arguments under a
/// host of that level ([`NativeView::for_level`]).
pub fn first_frame_for_level(
    render: RenderFn,
    params: Vec<(String, String)>,
    props: Vec<u8>,
    level: u32,
) -> Result<Vec<u8>, FirstFrameError> {
    let args = PageArgs::for_first_frame(params, props);
    let (mut window, mut app) = (Window::new(), App::new());
    let root = render(&args, &mut window, &mut app).map_err(FirstFrameError::Page)?;
    let produced = NativeView::for_level(Limits::DEFAULT, level)
        .render(&root)
        .map_err(FirstFrameError::Render)?;
    // What the render spawned never runs.
    drop(app.take_spawned());
    Ok(encode(&produced.ops))
}

/// The most renders in one call before the guest gives up.
const MAX_RENDERS_PER_CALL: u32 = 16;

// ---- requests -------------------------------------------------------------------------------

/// The answer slot of one request.
#[derive(Default)]
struct Slot {
    answer: Option<Response>,
    waker: Option<Waker>,
}

/// The requests of the running guest: numbered, queued for the call's output, and answered.
#[derive(Default)]
pub(crate) struct Requests {
    last: Cell<u32>,
    outgoing: RefCell<Vec<Request>>,
    waiting: RefCell<HashMap<u32, Rc<RefCell<Slot>>>>,
    /// The page's timers that run, by the number of the request that started each.
    pub(crate) timers: RefCell<HashMap<u32, Rc<crate::timer::Slot>>>,
}

impl Requests {
    fn make(&self, command: Command) -> Answer {
        let slot = Rc::new(RefCell::new(Slot::default()));
        let number = self.send(command);
        self.waiting.borrow_mut().insert(number.get(), slot.clone());
        Answer(slot)
    }

    /// Queues a request of `command` for the call's output, and gives its number.
    pub(crate) fn send(&self, command: Command) -> NonZeroU32 {
        let number = NonZeroU32::MIN.saturating_add(self.last.get());
        self.last.set(number.get());
        self.outgoing.borrow_mut().push(Request { number, command });
        number
    }

    /// Puts an answer in its slot and wakes the task waiting on it. An answer to no waiting
    /// request (a task that was dropped) is ignored.
    fn answer(&self, response: Response) {
        let timer = self.timers.borrow_mut().remove(&response.request.get());
        if let Some(timer) = timer {
            timer.done(&response);
            return;
        }
        let slot = self.waiting.borrow_mut().remove(&response.request.get());
        if let Some(slot) = slot {
            let mut s = slot.borrow_mut();
            s.answer = Some(response);
            if let Some(w) = s.waker.take() {
                w.wake();
            }
        }
    }
}

/// The future of a request's answer.
struct Answer(Rc<RefCell<Slot>>);

impl Future for Answer {
    type Output = Response;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Response> {
        let mut s = self.0.borrow_mut();
        match s.answer.take() {
            Some(r) => Poll::Ready(r),
            None => {
                s.waker = Some(cx.waker().clone());
                // The task polled now waits for its host.
                Waits::Host.note();
                Poll::Pending
            }
        }
    }
}

thread_local! {
    static REQUESTS: RefCell<Option<Rc<Requests>>> = const { RefCell::new(None) };
}

/// What a runtime installs on its thread for the length of one call: its requests and its
/// server function transport. Dropped at the end of the call (whatever its outcome), it puts
/// back what was there, so many runtimes share a thread.
struct Installed {
    requests: Option<Rc<Requests>>,
    rpc: Option<Rc<dyn RpcTransport>>,
}

impl Installed {
    fn new(requests: Rc<Requests>, rpc: Rc<dyn RpcTransport>) -> Self {
        Self {
            requests: REQUESTS.with(|r| r.replace(Some(requests))),
            rpc: crate::rpc::__runtime_only_set_transport(Some(rpc)),
        }
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        REQUESTS.with(|r| *r.borrow_mut() = self.requests.take());
        crate::rpc::__runtime_only_set_transport(self.rpc.take());
    }
}

/// The requests of the runtime whose call runs on this thread, if one does.
pub(crate) fn requests() -> Option<Rc<Requests>> {
    REQUESTS.with(|r| r.borrow().clone())
}

/// Makes a request of the running guest's host, and waits for its answer. Outside a guest
/// (natively), it is answered at once with an `unsupported` outcome.
pub(crate) async fn request(command: Command) -> Response {
    match requests() {
        Some(r) => r.make(command).await,
        None => Response::new(NonZeroU32::MIN, Outcome::Unsupported, Vec::new()),
    }
}

/// A response's failure as the message a capability method returns.
pub(crate) fn failure(r: &Response) -> String {
    match r.known_outcome() {
        Some(Outcome::Unsupported) => "this is only available to a page in the browser".into(),
        Some(Outcome::Status) => match r.status_parts() {
            Some((status, m)) if m.is_empty() => format!("the server answered {status}"),
            Some((status, m)) => format!("the server answered {status}: {m}"),
            None => "the server answered an error".into(),
        },
        _ => r.text(),
    }
}

/// Server function calls as requests: the transport a guest installs.
struct GuestRpc {
    schemas: HashMap<String, u64>,
}

impl RpcTransport for GuestRpc {
    fn schema_of(&self, name: &RpcName) -> Option<SchemaHash> {
        self.schemas
            .get(&name.to_string())
            .copied()
            .map(SchemaHash::from_u64)
    }

    fn send(&self, request: RpcRequest) -> RpcFuture {
        Box::pin(async move {
            let r = self::request(Command::Call {
                name: request.name.to_string(),
                schema: request.schema.as_u64(),
                body: request.body,
            })
            .await;
            match r.known_outcome() {
                Some(Outcome::Ok) => Ok(r.body),
                Some(Outcome::Stale) => Err(RpcError::SchemaConflict {
                    current: <[u8; 8]>::try_from(r.body.as_slice())
                        .ok()
                        .map(|b| SchemaHash::from_u64(u64::from_le_bytes(b))),
                }),
                Some(Outcome::Status) => {
                    let (status, message) = r.status_parts().unwrap_or((500, String::new()));
                    Err(RpcError::Server {
                        status: u16::try_from(status).unwrap_or(500),
                        message,
                    })
                }
                _ => Err(RpcError::Transport(failure(&r))),
            }
        })
    }
}

// ---- the executor ---------------------------------------------------------------------------

/// A task's wake mark, and the runtime's waker it also wakes (if it was given one).
struct Mark {
    woken: AtomicBool,
    outer: Option<Waker>,
}

impl Wake for Mark {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.woken.store(true, Ordering::Relaxed);
        if let Some(w) = &self.outer {
            w.wake_by_ref();
        }
    }
}

struct Running {
    future: LocalTask,
    mark: Arc<Mark>,
    /// What its last poll left it waiting for.
    waits: Waits,
}

impl Running {
    /// Whether it works: it is woken and not run yet, or waits for work of its own.
    fn works(&self) -> bool {
        self.waits == Waits::Work || self.mark.woken.load(Ordering::Relaxed)
    }
}

// ---- the runtime ----------------------------------------------------------------------------

struct Page {
    args: PageArgs,
    render: RenderFn,
    view: NativeView,
    window: Window,
    app: App,
    tasks: Vec<Running>,
    requests: Rc<Requests>,
    rpc: Rc<dyn RpcTransport>,
    outer: Option<Waker>,
}

/// A guest's pages and the one that runs: see the module documentation.
pub struct GuestRuntime {
    pages: Vec<GuestPageDef>,
    page: Option<Page>,
    limits: Limits,
    outer: Option<Waker>,
}

impl fmt::Debug for GuestRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GuestRuntime")
            .field("pages", &self.pages)
            .field("started", &self.page.is_some())
            .finish()
    }
}

impl GuestRuntime {
    /// A runtime exposing `pages`.
    pub fn new(pages: &'static [GuestPageDef]) -> Self {
        Self::with_pages(pages.to_vec())
    }

    /// A runtime exposing `pages` (a server makes one per server-driven page).
    pub fn with_pages(pages: Vec<GuestPageDef>) -> Self {
        Self {
            pages,
            page: None,
            limits: Limits::DEFAULT,
            outer: None,
        }
    }

    /// Wakes `waker` whenever one of the page's tasks is woken (from outside a call too: a
    /// timer, a socket), so whoever drives the runtime calls [`GuestRuntime::input`] to run
    /// it. Applies to tasks spawned from now on; set it before [`GuestRuntime::start`].
    pub fn set_waker(&mut self, waker: Waker) {
        if let Some(page) = &mut self.page {
            page.outer = Some(waker.clone());
        }
        self.outer = Some(waker);
    }

    /// Tasks alive (waiting for an answer, or woken).
    pub fn live_tasks(&self) -> usize {
        self.page.as_ref().map_or(0, |p| p.tasks.len())
    }

    /// Whether a task is still working on its own: woken and not run yet, or waiting for
    /// something other than an answer from the host or a change it [watches](crate::watch()) for
    /// (a server function's own work, when the runtime runs natively). `false` when no task does
    /// or none is alive: nothing changes until input or such a change comes.
    pub fn busy(&self) -> bool {
        self.tasks().any(Running::works)
    }

    /// Whether a task waits for something that may change on the server
    /// ([`watch`](crate::watch())): the page may draw again with no input.
    pub fn watching(&self) -> bool {
        self.tasks().any(|t| t.waits == Waits::Change)
    }

    fn tasks(&self) -> impl Iterator<Item = &Running> {
        self.page.iter().flat_map(|p| &p.tasks)
    }

    /// The `rweb_start` call: starts the page the start record in `input` names, renders it
    /// and runs the tasks it spawned. Returns the call's output.
    pub fn start(&mut self, input: &[u8]) -> Result<Vec<u8>, GuestFault> {
        if self.page.is_some() {
            return Err(GuestFault::OutOfOrder);
        }
        let records = decode(input)?;
        let [Input::Start(start)] = records.as_slice() else {
            return Err(GuestFault::BadInput(InputFault::NoStart));
        };
        // What this guest needs: the route and its parameters. The rest may be missing (an
        // empty origin, no grants, no input); fields it does not know were skipped.
        let route = start
            .route
            .as_ref()
            .ok_or(GuestFault::MissingField("route"))?;
        let params = start
            .params
            .clone()
            .ok_or(GuestFault::MissingField("params"))?;
        let def = self
            .pages
            .iter()
            .find(|p| p.route == *route)
            .ok_or_else(|| GuestFault::NoPage(route.clone()))?;
        let input = start.input.as_deref().unwrap_or_default();
        let page_input: PageInput = if input.is_empty() {
            PageInput::default()
        } else {
            postcard::from_bytes(input)
                .map_err(|e| GuestFault::BadInput(InputFault::PageInput(e)))?
        };
        let rpc: Rc<dyn RpcTransport> = Rc::new(GuestRpc {
            schemas: page_input.schemas.into_iter().collect(),
        });
        let requests = Rc::new(Requests::default());
        self.page = Some(Page {
            args: PageArgs {
                origin: start.origin.clone().unwrap_or_default(),
                params,
                props: page_input.props,
                grants: Grants::Granted(
                    start
                        .grants
                        .iter()
                        .flatten()
                        .filter_map(|b| u8::try_from(*b).ok().and_then(Capability::from_bit))
                        .collect(),
                ),
            },
            render: def.render,
            // As long as the page runs it has this one reader. A host that does not say what it
            // reads is given what any does.
            view: NativeView::for_level(self.limits, start.level.unwrap_or(0)),
            window: Window::new(),
            app: App::new(),
            tasks: Vec::new(),
            requests,
            rpc,
            outer: self.outer.clone(),
        });
        self.turn(true)
    }

    /// An `rweb_input` call: delivers the events and answers in `input`, in order (the events as
    /// they are after they waited together, [`rweb_view::waiting`]), runs the tasks they wake, and
    /// renders if anything asked for it. Returns the call's output.
    pub fn input(&mut self, input: &[u8]) -> Result<Vec<u8>, GuestFault> {
        let records = decode(input)?;
        let page = self.page.as_mut().ok_or(GuestFault::OutOfOrder)?;
        // Click handlers make requests and calls too.
        let _installed = Installed::new(page.requests.clone(), page.rpc.clone());
        let mut resync = false;
        // Events that do not decode, or are past a bound, are not what a host sends: going on
        // without them would tell the user that what they did was taken.
        let bad = |e: ClickError| match e {
            ClickError::Events(e) => Err(GuestFault::BadInput(InputFault::Events(e))),
            // A click that raced a render (its node is gone) runs nothing.
            _ => Ok(()),
        };
        enum Came {
            Event(Event),
            Answer(Response),
        }
        // They came at once: where newer ones make older ones nothing, the page hears the newest,
        // in the older one's place. An answer keeps its own: that a timer is done comes after its
        // last time.
        let mut came = Vec::new();
        let mut places = Places::default();
        for record in records {
            match record {
                Input::Events(bytes) => match page.view.decode(&bytes) {
                    Ok(events) => {
                        for event in events {
                            let place = places.older(&event).unwrap_or(came.len());
                            places.waits(&event, place);
                            if place == came.len() {
                                came.push(Came::Event(event));
                            } else {
                                came[place] = Came::Event(event);
                            }
                        }
                    }
                    Err(e) => bad(e)?,
                },
                Input::Response(r) => came.push(Came::Answer(r)),
                Input::Resync => resync = true,
                Input::Start(_) => return Err(GuestFault::OutOfOrder),
                Input::Unknown { .. } => {}
            }
        }
        for came in came {
            match came {
                Came::Event(event) => {
                    let ran = page.view.dispatch(event, &mut page.window, &mut page.app);
                    ran.or_else(bad)?;
                }
                Came::Answer(r) => page.requests.answer(r),
            }
        }
        if resync {
            page.view.resync();
        }
        self.turn(resync)
    }

    /// Runs the tasks until all wait, then renders if something asked for it (or `render`):
    /// the call's output, with the requests made.
    fn turn(&mut self, render: bool) -> Result<Vec<u8>, GuestFault> {
        let page = self.page.as_mut().ok_or(GuestFault::OutOfOrder)?;
        let _installed = Installed::new(page.requests.clone(), page.rpc.clone());
        page.drive();
        let mut batch = None;
        let mut renders = 0;
        let mut want = render;
        loop {
            want |= page.app.take_notified();
            if !want {
                break;
            }
            want = false;
            renders += 1;
            if renders > MAX_RENDERS_PER_CALL {
                return Err(GuestFault::RenderLoop);
            }
            if batch.is_some() {
                // One batch per call: a second render this call goes out as a snapshot.
                page.view.resync();
            }
            let root = (page.render)(&page.args, &mut page.window, &mut page.app)
                .map_err(GuestFault::Page)?;
            let produced = page.view.render(&root).map_err(GuestFault::Render)?;
            batch = Some((produced.kind, encode(&produced.ops)));
            page.drive();
        }
        let batch: Option<(BatchKind, Vec<u8>)> = batch;
        let requests = std::mem::take(&mut *page.requests.outgoing.borrow_mut());
        Ok(Output { batch, requests }.encode())
    }
}

/// The records of a call's input.
fn decode(input: &[u8]) -> Result<Vec<Input>, GuestFault> {
    decode_input(input).map_err(|e| GuestFault::BadInput(InputFault::Records(e)))
}

impl Page {
    /// Polls every woken task (new ones start woken) until none is.
    fn drive(&mut self) {
        loop {
            let spawned = self.app.take_spawned();
            let had_new = !spawned.is_empty();
            for future in spawned {
                self.tasks.push(Running {
                    future,
                    mark: Arc::new(Mark {
                        woken: AtomicBool::new(true),
                        outer: self.outer.clone(),
                    }),
                    waits: Waits::Work,
                });
            }
            let mut stepped = false;
            let mut i = 0;
            while i < self.tasks.len() {
                if !self.tasks[i].mark.woken.swap(false, Ordering::Relaxed) {
                    i += 1;
                    continue;
                }
                stepped = true;
                let waker = Waker::from(self.tasks[i].mark.clone());
                let mut cx = Context::from_waker(&waker);
                let task = &mut self.tasks[i];
                let (polled, waits) = Waits::of(|| task.future.as_mut().poll(&mut cx));
                if polled.is_ready() {
                    self.tasks.swap_remove(i);
                } else {
                    task.waits = waits;
                    i += 1;
                }
            }
            if !stepped && !had_new {
                return;
            }
        }
    }
}

/// The contract's exports over one [`GuestRuntime`], for [`guest_pages!`](crate::guest_pages).
#[doc(hidden)]
pub mod __export {
    use std::cell::RefCell;

    use super::{GuestPageDef, GuestRuntime};

    use crate::meta::BuildIdentity;

    /// The length of the self-description [`section`] writes.
    pub const fn section_len(routes: &[&str], build: Option<BuildIdentity>) -> usize {
        rweb_view::guest::section::encoded_len(routes, bytes(&build))
    }

    /// The self-description of a module serving `routes`, belonging to the build `build`, at
    /// compile time. `N` must be [`section_len`]`(routes, build)`.
    pub const fn section<const N: usize>(routes: &[&str], build: Option<BuildIdentity>) -> [u8; N] {
        rweb_view::guest::section::encode_const::<N>(routes, bytes(&build))
    }

    const fn bytes(build: &Option<BuildIdentity>) -> Option<&[u8]> {
        match build {
            Some(b) => Some(b.as_bytes()),
            None => None,
        }
    }

    /// The one build identity of the pages a module exposes, at compile time. Pages declared
    /// in crates built from different source (or some with an identity and some without)
    /// fail the constant's evaluation: a module carries one identity.
    pub const fn one_build(pages: &[GuestPageDef]) -> Option<BuildIdentity> {
        let mut i = 1;
        while i < pages.len() {
            let same = match (&pages[0].build, &pages[i].build) {
                (Some(a), Some(b)) => a.same(b),
                (None, None) => true,
                _ => false,
            };
            assert!(
                same,
                "the pages a guest module exposes come from crates built from different source; \
                 a module carries one build identity, so name pages of one crate only"
            );
            i += 1;
        }
        if pages.is_empty() {
            None
        } else {
            pages[0].build
        }
    }

    /// The `log` record of a panic whose message reads `message`.
    pub fn panic_record(message: &str) -> Vec<u8> {
        let mut bytes = Vec::new();
        rweb_view::guest::encode_log(&mut bytes, rweb_view::guest::log::PANIC, message);
        bytes
    }

    /// Makes every panic hand its message to the host through `output` (once per module; a
    /// guest aborts on panic, so the record is the last thing the call hands over).
    fn install_panic_hook(output: fn(&[u8])) {
        static HOOK: std::sync::Once = std::sync::Once::new();
        HOOK.call_once(|| {
            std::panic::set_hook(Box::new(move |info| {
                output(&panic_record(&info.to_string()))
            }));
        });
    }

    thread_local! {
        static BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
        static RUNTIME: RefCell<Option<GuestRuntime>> = const { RefCell::new(None) };
    }

    /// The address of a pointer, as the contract's `i32` (addresses are 32-bit in a guest).
    fn address(ptr: *const u8) -> i32 {
        ptr as usize as u32 as i32
    }

    /// `rweb_alloc`: the one input buffer, `len` bytes long.
    pub fn alloc(len: i32) -> i32 {
        let Ok(len) = usize::try_from(len) else {
            return 0;
        };
        BUFFER.with(|b| {
            let mut b = b.borrow_mut();
            b.clear();
            if b.try_reserve_exact(len).is_err() {
                return 0;
            }
            b.resize(len, 0);
            address(b.as_ptr())
        })
    }

    /// The input the host wrote into the buffer, if `ptr` and `len` are the buffer's.
    fn take_input(ptr: i32, len: i32) -> Option<Vec<u8>> {
        BUFFER.with(|b| {
            let mut b = b.borrow_mut();
            let len = usize::try_from(len).ok()?;
            if address(b.as_ptr()) != ptr || len > b.len() {
                return None;
            }
            b.truncate(len);
            Some(std::mem::take(&mut *b))
        })
    }

    /// `rweb_start`.
    pub fn start(pages: &'static [GuestPageDef], ptr: i32, len: i32, output: fn(&[u8])) -> i32 {
        install_panic_hook(output);
        let Some(input) = take_input(ptr, len) else {
            return 1;
        };
        RUNTIME.with(|r| {
            let mut r = r.borrow_mut();
            let rt = r.get_or_insert_with(|| GuestRuntime::new(pages));
            finish(rt.start(&input), output)
        })
    }

    /// `rweb_input`.
    pub fn input(ptr: i32, len: i32, output: fn(&[u8])) -> i32 {
        let Some(input) = take_input(ptr, len) else {
            return 1;
        };
        RUNTIME.with(|r| match r.borrow_mut().as_mut() {
            Some(rt) => finish(rt.input(&input), output),
            None => super::GuestFault::OutOfOrder.code(),
        })
    }

    fn finish(result: Result<Vec<u8>, super::GuestFault>, output: fn(&[u8])) -> i32 {
        match result {
            Ok(bytes) => {
                if !bytes.is_empty() {
                    output(&bytes);
                }
                0
            }
            Err(fault) => fault.code(),
        }
    }

    /// The address and length of `bytes`, for the `rweb.output` import.
    pub fn parts(bytes: &[u8]) -> (i32, i32) {
        (address(bytes.as_ptr()), bytes.len() as u32 as i32)
    }
}
