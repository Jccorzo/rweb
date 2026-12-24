//! Pages driven by their server: an interactive page whose logic stays on its server
//! (`docs/PROTOCOL.md`, "Server-driven pages"). Its stream brought the page's first frame and
//! a token naming the page's instance on the server, and no module.
//!
//! Such a page is a guest page whose instance is remote ([`remote_module`]): the
//! same driver, the same checks of everything it outputs (the view reader, the limits, the
//! grants), the same requests carried out for it, the same failure and notice shapes. Only the
//! instance differs: its start call gives back the server's first frame, and each later call
//! is one events request, `POST`ed to [`PAGE_PATH`] with the page's input records, whose
//! answer is read record by record, each output handed to the driver as it arrives
//! ([`GuestInstance::more`]).
//!
//! The rules are here, once; what carries the bytes is its embedder's ([`ServerLink`]): the
//! client runtime's is its fetcher, the wasm shell's the browser's `fetch`.
//!
//! # Opening
//!
//! A page's stream starts its instance on the server and brings its token. The client runtime
//! reads it as it reads every page's; a client that knows its page runs on the server, because
//! the page's HTML said so (the wasm shell), asks for the same stream with its frames plain
//! ([`stream_headers`]: what compresses them is HTTP's content coding, which the browser undoes,
//! so such a client has no decompressor) and reads it with [`open`], which takes nothing but
//! such a page. Either says with that request which level of the view vocabulary it reads, and the
//! instance sends nothing of a later one for as long as it lives.
//!
//! # The exchange, on this side
//!
//! One request at a time (the driver makes one call at a time; clicks made meanwhile wait in
//! its queue and go together in the next), numbered from 1. The instance's `Exchange` has one
//! home and one mover (`Remote::set`):
//!
//! ```text
//!   Idle ──call(input)──▶ Answering(seq, try 1) ──output──▶ Answering   (handed to the driver)
//!   Answering ──end──▶ Idle             (busy: the server's work goes on; the next call goes
//!                                        at once, with no input if none is queued)
//!   Answering(try 1) ──lost: the connection failed, the answer was cut short or ran past its
//!                     time bound──▶ Answering(seq, try 2)   (the same number and body)
//!   Answering(try 2) ──lost──▶ Over(the server stopped answering)
//!   Answering ──ended | 410 | 403 | a malformed answer──▶ Over(why)
//! ```
//!
//! A retry carries the same number: a server that applied it answers with a snapshot of the
//! page as it is now (and every request of the page still waiting for its answer), so nothing
//! is applied twice. Requests the client saw already are dropped from what comes down again.
//! An `Over` instance is never called again: the driver stops the page with its reason, the
//! last frame stays, and the notice says why. [`StopReason::ServerGone`] is the embedder's to
//! act on ([`crate::guest::stale_step`]: loaded again once per navigation).
//!
//! # A page that changes by itself
//!
//! An answer may say that the page watches something on its server (`docs/PROTOCOL.md`, section
//! 11.9). While nothing waits to go up and the page is shown, one request is then left with the
//! server, which answers it once the page has drawn. The driver polls it beside everything else
//! ([`GuestInstance::poll_own`]) and calls the instance as if it were not there:
//!
//! ```text
//!   Idle ──the page watches, and is shown──▶ Held(Asked) ──head──▶ Held(Reading)
//!   Held(Reading) ──output──▶ Held(Reading)   (handed to the driver, one at a time)
//!   Held(Reading) ──end──▶ Idle          (and from there again, if it still watches)
//!   Held ──lost──▶ Held(Pausing) ──▶ Idle    (at once the first time, then after pauses that grow)
//!   Held ──call(input)──▶ Answering      (given up: nothing more of it is applied)
//!   Held ──ended | 410 | 403 | a malformed answer──▶ Over(why)
//! ```
//!
//! Nothing of the user's goes up in such a request, so losing one, however often, never stops the
//! page. The client counts the outputs it has taken since its last events request, and says so in
//! each held request and in the events request after one: a server that gave it more, or fewer,
//! answers with a snapshot. So what a request given up had on its way is never missed, and no
//! patch reaches a tree it was not made for.
//!
//! What is left of an answer given up is read to its end and dropped, beside the next request: its
//! connection is then there for the one after, where closing it would cost each click a new one.
//!
//! # Leaving
//!
//! When the page goes while its server still has it, a leave (a request with
//! [`HEADER_LEAVE`]) is handed to its embedder ([`ServerLink::leave`]), once: best effort,
//! never waited for. A page goes when it is dropped, or when its embedder says so
//! ([`RemotePage::leave`]): then the exchange is over at once, an answer still on its way lands
//! nowhere, and nothing is sent again.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use rweb_protocol::FrameLimits;
use rweb_protocol::caps::CapabilityMask;
use rweb_protocol::frame::{Frame, FrameDecoder};
use rweb_protocol::http::{HEADER_MODE, MEDIA_FRAME, RequestMode, accept_plain_level};
use rweb_protocol::server_page::{
    HEADER_LEAVE, HEADER_PAGE, HEADER_SEQ, HEADER_TAKEN, HEADER_WAIT, MAX_REQUEST_EVENTS, MAX_SEQ,
    MEDIA_INPUT, MEDIA_OUTPUT, PAGE_PATH, PageToken, STATUS_REFUSED, STATUS_UNKNOWN_PAGE,
};
use rweb_view::BatchKind;
use rweb_view::guest::answer::{AnswerLimits, AnswerReader, AnswerRecord, ended};
use rweb_view::guest::{GuestError, Output, decode_logs, decode_output, encode_log};

use crate::LocalFuture;
use crate::guest::{
    CallFailed, CallOutput, Export, GuestInstance, GuestLimits, GuestModule, InstanceLimits,
    StopReason, TURN_BYTES, let_go,
};

/// What a page driven by its server starts from: what its stream brought.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerPageStart {
    /// The token naming its instance on the server.
    pub token: PageToken,
    /// Its first frame: a view snapshot batch's bytes, as the server sent them (not checked
    /// yet: the driver shows it through the view reader, as any guest's first output).
    pub frame: Vec<u8>,
    /// Whether the server said the page's work went on after the first frame (its next answer
    /// is asked for at once).
    pub busy: bool,
}

/// The longest an answer of a page driven by its server is waited for, with a link that has a timer:
/// from the sending of its request, and again from each output that took a turn
/// ([`GuestInstance::took_turn`]), since what showing the page takes is no time of the server's. Past
/// it the answer is lost (asked for once more, then the page stops). A server ends its answers well
/// before (a few seconds).
pub const ANSWER_TIME: Duration = Duration::from_secs(30);

/// The longest pause between two held requests that were lost one after the other. The first is
/// asked again at once, the next after a second, and each pause after that is twice the one before.
pub const LONGEST_PAUSE: Duration = Duration::from_secs(30);

/// The most bytes read of an answer that was given up, to keep its connection.
const MAX_DRAINED_BYTES: usize = 256 << 10;

/// The bounds of a page driven by its server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ServerPageLimits {
    /// The bounds of one answer: the bytes of an output, and how many outputs.
    pub answer: AnswerLimits,
    /// The most requests in one output.
    pub max_requests_per_call: usize,
    /// The longest an answer is waited for ([`ANSWER_TIME`]).
    pub answer_time: Duration,
}

impl ServerPageLimits {
    /// The defaults for a page bounded by `guest`: an output of an answer as large as a
    /// guest's largest, with as many requests; [`AnswerLimits::DEFAULT`]'s outputs in one
    /// answer; [`ANSWER_TIME`].
    pub const fn of(guest: &GuestLimits) -> Self {
        Self {
            answer: AnswerLimits {
                max_record_bytes: guest.max_output_bytes,
                max_outputs: AnswerLimits::DEFAULT.max_outputs,
            },
            max_requests_per_call: guest.max_requests_per_call,
            answer_time: ANSWER_TIME,
        }
    }
}

/// A request of a page driven by its server: always a `POST` to [`PAGE_PATH`] on the page's
/// own origin, with that origin's cookies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerRequest {
    /// Its path ([`PAGE_PATH`]).
    pub path: &'static str,
    /// Header names (lowercase) and values. The link adds `origin`, unless what carries the
    /// request does.
    pub headers: Vec<(String, String)>,
    /// The body.
    pub body: Vec<u8>,
}

/// The answer to a [`ServerRequest`]: status and media type at once, the body as it comes.
pub struct ServerAnswer {
    /// The status code.
    pub status: u16,
    /// Its `Content-Type`, if it has one, as sent.
    pub content_type: Option<String>,
    /// Its body. Dropped, what has not come yet is not wanted.
    pub body: Box<dyn AnswerBody>,
}

impl ServerAnswer {
    /// Its media type, lowercase, without parameters.
    fn media(&self) -> Option<String> {
        self.content_type.as_deref().map(|v| {
            v.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
    }
}

/// The body of an answer, chunk by chunk.
pub trait AnswerBody {
    /// The next chunk; `None` at its end; an error when the connection failed before it.
    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Vec<u8>, String>>>;
}

/// What carries a page's exchange with its server: the network and the timer of whoever shows
/// the page. It decides nothing about the page.
pub trait ServerLink {
    /// Sends `request` once (never repeated by the link: a retry is the page's own, with the
    /// same number); resolves when the answer's status and headers are in, or with why it did
    /// not complete.
    fn send(&self, request: ServerRequest) -> LocalFuture<Result<ServerAnswer, String>>;

    /// A future that resolves after `time`; `None` without a timer (an answer is then bounded
    /// only by the link's own timeouts).
    fn after(&self, time: Duration) -> Option<LocalFuture<()>>;

    /// Sends `request`, the leave of a page that went, best effort; nothing waits for it.
    fn leave(&self, request: ServerRequest);

    /// An exchange ended: the bytes its request sent up and its answer brought down, for the
    /// embedder's log.
    fn exchanged(&self, up: usize, down: usize) {
        let _ = (up, down);
    }
}

/// The page `start` brought, as a module whose one instance is the page's instance on its
/// server, reached over `link` within `limits` (see the module documentation): what
/// [`crate::guest::GuestDriver::compiled`] drives. Nothing is sent until it is settled and has
/// input. For an embedder that lets a page go by dropping it; one that must say so at a moment
/// of its own keeps the [`RemotePage`].
pub fn remote_module(
    link: Rc<dyn ServerLink>,
    start: ServerPageStart,
    limits: ServerPageLimits,
) -> Rc<dyn GuestModule> {
    RemotePage::new(link, start, limits).module()
}

/// A page driven by its server, as its embedder holds it beside the driver.
#[derive(Clone)]
pub struct RemotePage(Rc<Remote>);

impl RemotePage {
    /// The page `start` brought, reached over `link` within `limits`.
    pub fn new(link: Rc<dyn ServerLink>, start: ServerPageStart, limits: ServerPageLimits) -> Self {
        Self(Rc::new(Remote {
            link,
            limits,
            token: start.token,
            frame: RefCell::new(Some(start.frame)),
            busy_at_start: start.busy,
            exchange: RefCell::new(Exchange::Idle),
            seq: Cell::new(0),
            highest: Cell::new(0),
            pending: Cell::new(false),
            watching: Cell::new(false),
            shown: Cell::new(true),
            place: Cell::new(Place::default()),
            losses: Cell::new(0),
            given_up: RefCell::new(None),
            listener: RefCell::default(),
            instantiated: Cell::new(false),
            live: Cell::new(true),
        }))
    }

    /// The module whose one instance is this page's (see [`remote_module`]).
    pub fn module(&self) -> Rc<dyn GuestModule> {
        Rc::new(ServerModule(self.0.clone()))
    }

    /// The page goes now: its server is told, once, if it still has it, and the exchange is
    /// over ([`StopReason::Ended`]), whatever of it was on its way.
    pub fn leave(&self) {
        if let Some(leave) = self.0.departure() {
            self.0.link.leave(leave);
        }
        self.0.set(Exchange::Over(StopReason::Ended));
    }
}

/// The headers of the request (`GET`, with the page's cookies) for the stream of a page driven
/// by its server, from a client that runs no guest module: the whole stream, not its frame
/// alone, and no frame of it compressed. It says which level of the view vocabulary this crate
/// reads, and the page's instance sends no batch of a later one for as long as it lives: no other
/// request of the page says it again. Its answer must come from the server itself: each names an
/// instance of its own.
pub fn stream_headers() -> Vec<(String, String)> {
    let accept = accept_plain_level(rweb_view::vocab::LEVEL);
    vec![
        ("accept".into(), accept),
        (HEADER_MODE.into(), RequestMode::Full.as_str().into()),
    ]
}

/// A page driven by its server, as its stream opened it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opened {
    /// The route pattern the server answered with (`/orders/{id}/actions`). An embedder that
    /// shows a page of another route already must not show this one in its place.
    pub route: String,
    /// The capabilities the page asks for.
    pub capabilities: CapabilityMask,
    /// What the page starts from.
    pub start: ServerPageStart,
}

/// Reads the stream of a page driven by its server from `answer` (that of a request with
/// [`stream_headers`]), within `limits`, until it named the page's instance; `deadline`, when
/// there is one, bounds all of it, from the sending of the request on.
///
/// The bytes are as untrusted as a guest's: the frame decoder's bounds and order, and nothing
/// but the frames of such a page. A server that no longer drives the page (its stream announces
/// a module, holds a page's data or ends without naming an instance) has no page to open. One
/// that knows no plain frames sends its first frame compressed: that page is not opened either,
/// and the instance the rest of its stream names is told over `link` that it is left.
pub async fn open(
    link: &dyn ServerLink,
    answer: impl Future<Output = Result<ServerAnswer, String>>,
    mut deadline: Option<LocalFuture<()>>,
    limits: &FrameLimits,
) -> Result<Opened, StopReason> {
    bounded(read_stream(link, answer, limits), &mut deadline)
        .await
        .unwrap_or_else(|PastBound| Err(StopReason::ServerSilent(PAST_BOUND.into())))
}

/// [`open`], without its time bound.
async fn read_stream(
    link: &dyn ServerLink,
    answer: impl Future<Output = Result<ServerAnswer, String>>,
    limits: &FrameLimits,
) -> Result<Opened, StopReason> {
    let malformed = |why: String| StopReason::MalformedOutput(format!("the page's stream: {why}"));
    let mut answer = answer.await.map_err(StopReason::ServerSilent)?;
    match answer.status {
        200 => {}
        STATUS_REFUSED => return Err(refused()),
        s => return Err(StopReason::ServerSilent(format!("it answered {s}"))),
    }
    if answer.media().as_deref() != Some(MEDIA_FRAME) {
        return Err(StopReason::ServerSilent(
            "its answer is not a page's stream".into(),
        ));
    }
    let mut decoder = FrameDecoder::new(*limits);
    let mut header = None;
    // The first frame, or why it cannot be shown.
    let mut first: Option<Result<Vec<u8>, StopReason>> = None;
    loop {
        let chunk = match std::future::poll_fn(|cx| answer.body.poll_next(cx)).await {
            Some(Ok(bytes)) => bytes,
            Some(Err(e)) => return Err(StopReason::ServerSilent(e)),
            None => {
                decoder.finish().map_err(|e| malformed(e.to_string()))?;
                return Err(match first {
                    Some(Err(unread)) => unread,
                    _ => not_driven(),
                });
            }
        };
        let mut input = &chunk[..];
        while let Some(frame) = decoder
            .feed(&mut input)
            .map_err(|e| malformed(e.to_string()))?
        {
            match frame {
                Frame::RouteHeader(h) => header = Some(h),
                Frame::FirstFramePlain(raw) => first = Some(Ok(raw)),
                Frame::FirstFrame(_) => first = Some(Err(compressed())),
                Frame::ServerPage(page) => {
                    // The decoder lets it come only after both.
                    let (Some(header), Some(first)) = (header, first) else {
                        return Err(malformed("it names a page before showing it".into()));
                    };
                    let frame = first.inspect_err(|_| link.leave(leave(&page.token)))?;
                    return Ok(Opened {
                        route: header.target,
                        capabilities: header.capabilities,
                        start: ServerPageStart {
                            token: page.token,
                            frame,
                            busy: page.busy,
                        },
                    });
                }
                Frame::ServerError(e) if e.status == STATUS_REFUSED => {
                    return Err(StopReason::ServerRefused(e.message));
                }
                Frame::ServerError(e) => return Err(StopReason::ServerEnded(e.message)),
                Frame::GuestModule(_)
                | Frame::GuestInput(_)
                | Frame::GuestBytes(_)
                | Frame::Document(_)
                | Frame::Scene(_)
                | Frame::DocumentPlain(_)
                | Frame::ScenePlain(_)
                | Frame::SceneDesc(_)
                | Frame::SceneDescPlain(_)
                | Frame::Content(_)
                | Frame::ContentPlain(_)
                | Frame::ContentEnd => return Err(not_driven()),
            }
        }
    }
}

/// Why a request of the page answered [`STATUS_REFUSED`] ends it.
fn refused() -> StopReason {
    StopReason::ServerRefused("it refused this page's request".into())
}

/// Why a page is over whose answer said that its server ended it.
fn ended_as(kind: u32, message: String) -> StopReason {
    match kind {
        ended::REFUSED => StopReason::ServerRefused(message),
        _ => StopReason::ServerEnded(message),
    }
}

/// Why a page is over whose answer does not read.
fn malformed_answer(e: &GuestError) -> StopReason {
    StopReason::MalformedOutput(format!("the page's answer: {e}"))
}

/// Why a stream that names no instance opens no page.
fn not_driven() -> StopReason {
    StopReason::ServerSilent("it no longer runs this page".into())
}

/// Why a stream whose first frame came compressed opens no page.
fn compressed() -> StopReason {
    StopReason::ServerSilent("it sends its page compressed, which was not asked for".into())
}

/// The leave of the page `token` names.
fn leave(token: &PageToken) -> ServerRequest {
    ServerRequest {
        path: PAGE_PATH,
        headers: vec![
            (HEADER_PAGE.into(), token.as_str().to_owned()),
            (HEADER_LEAVE.into(), "1".into()),
        ],
        body: Vec::new(),
    }
}

/// Where a page's exchange with its server is: the one representation, moved by
/// [`Remote::set`] only.
enum Exchange {
    /// No request is in flight.
    Idle,
    /// An events request's answer is being read.
    Answering(Box<Answering>),
    /// A request is left with the server for what the page draws by itself.
    Held(Held),
    /// Over for good, for this reason: the instance is never called again.
    Over(StopReason),
}

/// An answer being read.
struct Answering {
    /// The request's number.
    seq: u64,
    /// Its body, kept for a retry.
    input: Vec<u8>,
    /// What it said of the client's place before it ([`Place::said`]), kept for a retry.
    taken: Option<u64>,
    /// Whether this is the retry.
    retried: bool,
    body: Box<dyn AnswerBody>,
    reader: AnswerReader,
    /// It said that the page watches something on its server.
    watching: bool,
    /// Resolves when the answer ran past its time bound ([`ANSWER_TIME`]).
    deadline: Option<LocalFuture<()>>,
    /// Bytes sent and received, for the transfer log.
    up: usize,
    down: usize,
    turn: Turn,
}

/// How many bytes of an answer were read since the thread was let go for it. Not all of them need
/// be an output: a reader skips records it does not know, and there may be any number of them.
#[derive(Default)]
struct Turn(usize);

impl Turn {
    /// Counts `bytes` more. Whether they make a turn ([`TURN_BYTES`]): the thread is let go then,
    /// though more may be there already, and the next turn begins.
    fn is_over(&mut self, bytes: usize) -> bool {
        self.0 += bytes;
        let over = self.0 >= TURN_BYTES;
        if over {
            self.0 = 0;
        }
        over
    }
}

/// Where a held request is.
enum Held {
    /// It was sent; the head of its answer is awaited.
    Asked {
        answer: LocalFuture<Result<ServerAnswer, String>>,
        deadline: Option<LocalFuture<()>>,
    },
    /// Its answer is being read.
    Reading(Box<Reading>),
    /// It was lost: the next one is sent when this resolves.
    Pausing(LocalFuture<()>),
}

/// The answer to a held request, being read.
struct Reading {
    body: Box<dyn AnswerBody>,
    reader: AnswerReader,
    /// It said that the page still watches.
    watching: bool,
    deadline: Option<LocalFuture<()>>,
    down: usize,
    turn: Turn,
    /// Its last output took a turn: the thread is let go before the next one is handed over.
    took_turn: bool,
    /// That next one, meanwhile.
    next: Option<Vec<u8>>,
}

impl Reading {
    /// The answer whose body is `body`, given up when `deadline` resolves.
    fn new(
        body: Box<dyn AnswerBody>,
        limits: AnswerLimits,
        deadline: Option<LocalFuture<()>>,
    ) -> Box<Self> {
        Box::new(Self {
            body,
            reader: AnswerReader::new(limits),
            watching: false,
            deadline,
            down: 0,
            turn: Turn::default(),
            took_turn: false,
            next: None,
        })
    }
}

/// What came of polling a held request.
enum Polled {
    /// Nothing yet.
    Pending(Held),
    /// An output of the page; the rest of the answer is still to come.
    Output(Vec<u8>, Held),
    /// The answer is over; whether another request is held after it, and the bytes it had.
    End { again: bool, down: usize },
    /// It was lost.
    Lost,
    /// The pause after one that was lost is over.
    Rested,
    /// The server takes no held request now, and the page lives on.
    NotHeld,
    /// The page is over.
    Over(StopReason),
}

/// The client's place in the one sequence of the page's outputs, since its last events request.
#[derive(Clone, Copy, Debug, Default)]
struct Place {
    /// The outputs it has taken.
    taken: u64,
    /// A request was held since: some of what the server gave may not have come.
    held: bool,
}

impl Place {
    /// What the next events request says of it: only after a held request is there anything the
    /// server cannot know.
    fn said(self) -> Option<u64> {
        self.held.then_some(self.taken)
    }
}

/// Whether `deadline`, when there is one, has passed.
fn passed(deadline: &mut Option<LocalFuture<()>>, cx: &mut Context<'_>) -> bool {
    deadline
        .as_mut()
        .is_some_and(|d| d.as_mut().poll(cx).is_ready())
}

/// Why an answer that ran past its time bound was lost.
const PAST_BOUND: &str = "its answer ran past its time bound";

/// The answer's time bound passed.
struct PastBound;

/// `work`'s output, unless `deadline` (when there is one) comes first.
async fn bounded<T>(
    work: impl Future<Output = T>,
    deadline: &mut Option<LocalFuture<()>>,
) -> Result<T, PastBound> {
    let mut work = std::pin::pin!(work);
    std::future::poll_fn(|cx| {
        if passed(deadline, cx) {
            return Poll::Ready(Err(PastBound));
        }
        work.as_mut().poll(cx).map(Ok)
    })
    .await
}

/// Why an answer could not be read to its end.
enum Broken {
    /// It was lost (the connection failed, it was cut short, it ran past its time bound): a
    /// retry may still get it.
    Lost(String),
    /// The page is over.
    Over(StopReason),
}

/// The page's instance on its server, as the client sees it.
struct Remote {
    link: Rc<dyn ServerLink>,
    limits: ServerPageLimits,
    token: PageToken,
    /// The first frame, until the start call takes it.
    frame: RefCell<Option<Vec<u8>>>,
    busy_at_start: bool,
    exchange: RefCell<Exchange>,
    /// The last request's number.
    seq: Cell<u64>,
    /// The highest request number of the page the client has seen.
    highest: Cell<u32>,
    /// The last answer said the server's work goes on.
    pending: Cell<bool>,
    /// A held request is due while nothing else goes up: the last answer said that the page
    /// watches, or that work goes on after a change.
    watching: Cell<bool>,
    /// The user may see the page: no request is held for one they do not.
    shown: Cell<bool>,
    place: Cell<Place>,
    /// Held requests lost since one was answered.
    losses: Cell<u32>,
    /// The held request given up last, read to its end for its connection's sake, and how many
    /// bytes of it came since.
    given_up: RefCell<Option<(Held, usize)>>,
    /// What waits for the page to draw by itself: told when the exchange is over, which nothing
    /// it waits for says.
    listener: RefCell<Option<Waker>>,
    instantiated: Cell<bool>,
    /// The server still has the page (as far as the client knows).
    live: Cell<bool>,
}

impl Remote {
    /// The one place the exchange moves. An `Over` exchange stays over.
    fn set(&self, next: Exchange) {
        let mut ex = self.exchange.borrow_mut();
        if matches!(*ex, Exchange::Over(_)) {
            return;
        }
        if let Exchange::Over(r) = &next {
            self.pending.set(false);
            self.watching.set(false);
            self.given_up.take();
            if matches!(
                r,
                StopReason::ServerGone | StopReason::ServerEnded(_) | StopReason::ServerRefused(_)
            ) {
                self.live.set(false);
            }
            if let Some(listener) = self.listener.take() {
                listener.wake();
            }
        }
        *ex = next;
    }

    /// Takes the answer being read out of the exchange (it is put back with [`Remote::set`]).
    fn take_answering(&self) -> Option<Box<Answering>> {
        let mut ex = self.exchange.borrow_mut();
        match std::mem::replace(&mut *ex, Exchange::Idle) {
            Exchange::Answering(a) => Some(a),
            other => {
                *ex = other;
                None
            }
        }
    }

    /// Takes the held request out of the exchange (it is put back with [`Remote::set`]).
    fn take_held(&self) -> Option<Held> {
        let mut ex = self.exchange.borrow_mut();
        match std::mem::replace(&mut *ex, Exchange::Idle) {
            Exchange::Held(h) => Some(h),
            other => {
                *ex = other;
                None
            }
        }
    }

    fn over_reason(&self) -> Option<StopReason> {
        match &*self.exchange.borrow() {
            Exchange::Over(r) => Some(r.clone()),
            _ => None,
        }
    }

    /// `work`'s output; what is left of a held request given up is read meanwhile.
    async fn draining<T>(&self, work: impl Future<Output = T>) -> T {
        let mut work = std::pin::pin!(work);
        std::future::poll_fn(|cx| {
            self.poll_given_up(cx);
            work.as_mut().poll(cx)
        })
        .await
    }

    /// Reads on in the held request given up last, and drops what comes: once its answer is over,
    /// its connection is there for another request.
    fn poll_given_up(&self, cx: &mut Context<'_>) {
        let taken = self.given_up.borrow_mut().take();
        let Some((mut held, mut read)) = taken else {
            return;
        };
        loop {
            held = match held {
                Held::Asked {
                    mut answer,
                    mut deadline,
                } => match answer.as_mut().poll(cx) {
                    Poll::Ready(Ok(a)) => {
                        Held::Reading(Reading::new(a.body, self.limits.answer, deadline))
                    }
                    Poll::Ready(Err(_)) => return,
                    Poll::Pending if passed(&mut deadline, cx) => return,
                    Poll::Pending => {
                        held = Held::Asked { answer, deadline };
                        break;
                    }
                },
                Held::Reading(mut r) => match r.body.poll_next(cx) {
                    Poll::Ready(Some(Ok(bytes))) if read + bytes.len() <= MAX_DRAINED_BYTES => {
                        read += bytes.len();
                        Held::Reading(r)
                    }
                    Poll::Ready(_) => return,
                    Poll::Pending if passed(&mut r.deadline, cx) => return,
                    Poll::Pending => {
                        held = Held::Reading(r);
                        break;
                    }
                },
                Held::Pausing(_) => return,
            };
        }
        self.given_up.replace(Some((held, read)));
    }

    /// Sends events request `seq` with `input`, saying that the client has `taken` outputs since
    /// the one before; on success, its answer is being read. A page that is over (it was left
    /// while an answer was awaited) sends nothing more.
    async fn send(
        self: &Rc<Self>,
        seq: u64,
        input: Vec<u8>,
        taken: Option<u64>,
        retried: bool,
    ) -> Result<(), Broken> {
        if let Some(r) = self.over_reason() {
            return Err(Broken::Over(r));
        }
        // Whatever the request before brought, the outputs are counted from this one on.
        self.place.set(Place::default());
        let up = input.len();
        let mut request = ServerRequest {
            path: PAGE_PATH,
            headers: vec![
                ("content-type".into(), MEDIA_INPUT.into()),
                (HEADER_PAGE.into(), self.token.as_str().to_owned()),
                (HEADER_SEQ.into(), seq.to_string()),
            ],
            body: input.clone(),
        };
        if let Some(n) = taken {
            request.headers.push((HEADER_TAKEN.into(), n.to_string()));
        }
        // The bound counts from the sending on: an answer whose head never comes is as lost as one
        // that never ends.
        let mut deadline = self.link.after(self.limits.answer_time);
        let answer = self
            .draining(bounded(self.link.send(request), &mut deadline))
            .await
            .map_err(|PastBound| Broken::Lost(PAST_BOUND.into()))?
            .map_err(Broken::Lost)?;
        match answer.status {
            200 => {}
            STATUS_UNKNOWN_PAGE => return Err(Broken::Over(StopReason::ServerGone)),
            STATUS_REFUSED => {
                return Err(Broken::Over(refused()));
            }
            s if s >= 500 => return Err(Broken::Lost(format!("it answered {s}"))),
            s => {
                return Err(Broken::Over(StopReason::ServerSilent(format!(
                    "it answered {s}"
                ))));
            }
        }
        if answer.media().as_deref() != Some(MEDIA_OUTPUT) {
            return Err(Broken::Over(StopReason::ServerSilent(
                "its answer is not an events answer".into(),
            )));
        }
        self.set(Exchange::Answering(Box::new(Answering {
            seq,
            input,
            taken,
            retried,
            body: answer.body,
            reader: AnswerReader::new(self.limits.answer),
            watching: false,
            deadline,
            up,
            down: 0,
            turn: Turn::default(),
        })));
        Ok(())
    }

    /// Sends a new events request with `input` and reads its first part.
    async fn call_input(self: Rc<Self>, input: Vec<u8>) -> Result<CallOutput, CallFailed> {
        if let Some(r) = self.over_reason() {
            return Err(r.into());
        }
        let seq = self.seq.get() + 1;
        if seq > MAX_SEQ {
            self.set(Exchange::Over(StopReason::ServerEnded(
                "the page made more requests than it may".into(),
            )));
            return Err(self.over_reason().unwrap_or(StopReason::Ended).into());
        }
        // What the user did does not wait for a change: a held request is given up. From here on
        // nothing of it is applied.
        if let Some(held) = self.take_held() {
            self.given_up.replace(Some((held, 0)));
        }
        let taken = self.place.get().said();
        self.seq.set(seq);
        self.pending.set(false);
        if let Err(broken) = self.send(seq, input.clone(), taken, false).await {
            self.broken(seq, input, taken, false, broken).await?;
        }
        match self.next_part().await {
            Some(part) => part,
            // The answer ended with no output.
            None => Ok(CallOutput {
                code: 0,
                output: Vec::new(),
            }),
        }
    }

    /// An answer broke: lost the first time, it is asked for again (the same number and
    /// body); otherwise the page is over.
    async fn broken(
        self: &Rc<Self>,
        seq: u64,
        input: Vec<u8>,
        taken: Option<u64>,
        retried: bool,
        broken: Broken,
    ) -> Result<(), CallFailed> {
        let why = match broken {
            Broken::Lost(_) if !retried => match self.send(seq, input, taken, true).await {
                Ok(()) => return Ok(()),
                Err(Broken::Lost(why)) => why,
                Err(Broken::Over(r)) => {
                    self.set(Exchange::Over(r.clone()));
                    return Err(r.into());
                }
            },
            Broken::Lost(why) => why,
            Broken::Over(r) => {
                self.set(Exchange::Over(r.clone()));
                return Err(r.into());
            }
        };
        let reason = StopReason::ServerSilent(why);
        self.set(Exchange::Over(reason.clone()));
        Err(reason.into())
    }

    /// The next output of the answer being read (`None` once it ended, saying whether the
    /// server's work goes on).
    async fn next_part(self: &Rc<Self>) -> Option<Result<CallOutput, CallFailed>> {
        loop {
            let mut a = self.take_answering()?;
            match a.reader.next_record() {
                Ok(Some(AnswerRecord::Output(bytes))) => {
                    self.set(Exchange::Answering(a));
                    return Some(Ok(self.took(bytes)));
                }
                Ok(Some(AnswerRecord::Watching)) => {
                    a.watching = true;
                    self.set(Exchange::Answering(a));
                    continue;
                }
                Ok(Some(AnswerRecord::End { busy })) => {
                    self.link.exchanged(a.up, a.down);
                    self.set(Exchange::Idle);
                    self.pending.set(busy);
                    self.watching.set(a.watching);
                    return None;
                }
                Ok(Some(AnswerRecord::Ended { kind, message })) => {
                    self.link.exchanged(a.up, a.down);
                    let reason = ended_as(kind, message);
                    self.set(Exchange::Over(reason.clone()));
                    return Some(Err(reason.into()));
                }
                Ok(None) => {}
                Err(e) => {
                    let reason = malformed_answer(&e);
                    self.set(Exchange::Over(reason.clone()));
                    return Some(Err(reason.into()));
                }
            }
            // More bytes, or the time bound.
            let body = &mut a.body;
            let next = std::future::poll_fn(|cx| body.poll_next(cx));
            let chunk = self.draining(bounded(next, &mut a.deadline)).await;
            let lost = match chunk {
                Ok(Some(Ok(bytes))) => {
                    a.down += bytes.len();
                    if let Err(e) = a.reader.feed(&bytes) {
                        let reason = malformed_answer(&e);
                        self.set(Exchange::Over(reason.clone()));
                        return Some(Err(reason.into()));
                    }
                    let over = a.turn.is_over(bytes.len());
                    self.set(Exchange::Answering(a));
                    if over {
                        let_go().await;
                    }
                    continue;
                }
                Ok(Some(Err(e))) => e,
                Ok(None) => "its answer was cut short".to_owned(),
                Err(PastBound) => PAST_BOUND.to_owned(),
            };
            let (seq, input, retried) = (a.seq, std::mem::take(&mut a.input), a.retried);
            let taken = a.taken;
            drop(a);
            let lost = Broken::Lost(lost);
            if let Err(failed) = self.broken(seq, input, taken, retried, lost).await {
                return Some(Err(failed));
            }
        }
    }

    /// The output handed over last is shown, and took a turn ([`GuestInstance::took_turn`]).
    fn took_turn(&self) {
        let from_now = || self.link.after(self.limits.answer_time);
        match &mut *self.exchange.borrow_mut() {
            Exchange::Answering(a) => a.deadline = from_now(),
            Exchange::Held(Held::Reading(r)) => {
                r.deadline = from_now();
                r.took_turn = true;
            }
            _ => {}
        }
    }

    /// An output of the page, for the driver: it is the client's from here on.
    fn took(&self, bytes: Vec<u8>) -> CallOutput {
        let place = self.place.get();
        self.place.set(Place {
            taken: place.taken + 1,
            ..place
        });
        CallOutput {
            code: 0,
            output: self.unseen(bytes),
        }
    }

    // ---- a held request ----

    /// Drives the held request, sending one when it is due: the next output of the page that no
    /// call asked for, or why the page is over.
    fn poll_own(&self, cx: &mut Context<'_>) -> Poll<Result<CallOutput, CallFailed>> {
        self.poll_given_up(cx);
        loop {
            let Some(held) = self.take_held() else {
                if let Some(r) = self.over_reason() {
                    return Poll::Ready(Err(r.into()));
                }
                if !self.holds() {
                    self.listener.replace(Some(cx.waker().clone()));
                    return Poll::Pending;
                }
                let asked = self.ask();
                self.set(Exchange::Held(asked));
                continue;
            };
            match self.poll_held(held, cx) {
                Polled::Pending(held) => {
                    self.set(Exchange::Held(held));
                    self.listener.replace(Some(cx.waker().clone()));
                    return Poll::Pending;
                }
                Polled::Output(bytes, held) => {
                    self.losses.set(0);
                    self.set(Exchange::Held(held));
                    return Poll::Ready(Ok(self.took(bytes)));
                }
                Polled::End { again, down } => {
                    self.losses.set(0);
                    self.link.exchanged(0, down);
                    self.watching.set(again);
                }
                Polled::Lost => self.lost(),
                Polled::Rested => {}
                Polled::NotHeld => self.watching.set(false),
                Polled::Over(reason) => {
                    self.set(Exchange::Over(reason.clone()));
                    return Poll::Ready(Err(reason.into()));
                }
            }
        }
    }

    /// Whether a held request is due now: the page watches, the user may see it, and no other
    /// request is open.
    fn holds(&self) -> bool {
        self.watching.get() && self.shown.get() && matches!(*self.exchange.borrow(), Exchange::Idle)
    }

    /// Sends a held request from the client's place.
    fn ask(&self) -> Held {
        let place = self.place.get();
        self.place.set(Place {
            held: true,
            ..place
        });
        let request = ServerRequest {
            path: PAGE_PATH,
            headers: vec![
                (HEADER_PAGE.into(), self.token.as_str().to_owned()),
                (HEADER_WAIT.into(), self.seq.get().to_string()),
                (HEADER_TAKEN.into(), place.taken.to_string()),
            ],
            body: Vec::new(),
        };
        Held::Asked {
            deadline: self.link.after(self.limits.answer_time),
            answer: self.link.send(request),
        }
    }

    /// A held request was lost: another follows, at once the first time and then after a pause.
    /// Without a timer to pause by, none does until an answer says again that the page watches.
    fn lost(&self) {
        let losses = self.losses.get();
        self.losses.set(losses.saturating_add(1));
        if losses == 0 {
            return;
        }
        let pause = Duration::from_secs(1 << (losses - 1).min(5)).min(LONGEST_PAUSE);
        match self.link.after(pause) {
            Some(pause) => self.set(Exchange::Held(Held::Pausing(pause))),
            None => self.watching.set(false),
        }
    }

    /// One step of the held request `held`.
    fn poll_held(&self, held: Held, cx: &mut Context<'_>) -> Polled {
        let mut reading = match held {
            Held::Pausing(mut pause) => {
                return match pause.as_mut().poll(cx) {
                    Poll::Ready(()) => Polled::Rested,
                    Poll::Pending => Polled::Pending(Held::Pausing(pause)),
                };
            }
            Held::Asked {
                mut answer,
                mut deadline,
            } => match answer.as_mut().poll(cx) {
                Poll::Pending if passed(&mut deadline, cx) => return Polled::Lost,
                Poll::Pending => return Polled::Pending(Held::Asked { answer, deadline }),
                Poll::Ready(Err(_)) => return Polled::Lost,
                Poll::Ready(Ok(a)) => match a.status {
                    200 if a.media().as_deref() == Some(MEDIA_OUTPUT) => {
                        Reading::new(a.body, self.limits.answer, deadline)
                    }
                    STATUS_UNKNOWN_PAGE => return Polled::Over(StopReason::ServerGone),
                    STATUS_REFUSED => return Polled::Over(refused()),
                    s if (400..500).contains(&s) => return Polled::NotHeld,
                    // It is not from the page's server, or that has no answer now.
                    _ => return Polled::Lost,
                },
            },
            Held::Reading(r) => r,
        };
        if let Some(bytes) = reading.next.take() {
            return Polled::Output(bytes, Held::Reading(reading));
        }
        loop {
            match reading.reader.next_record() {
                Ok(Some(AnswerRecord::Output(bytes))) => {
                    if !std::mem::take(&mut reading.took_turn) {
                        return Polled::Output(bytes, Held::Reading(reading));
                    }
                    reading.next = Some(bytes);
                    cx.waker().wake_by_ref();
                    return Polled::Pending(Held::Reading(reading));
                }
                Ok(Some(AnswerRecord::Watching)) => reading.watching = true,
                Ok(Some(AnswerRecord::End { busy })) => {
                    return Polled::End {
                        again: reading.watching || busy,
                        down: reading.down,
                    };
                }
                Ok(Some(AnswerRecord::Ended { kind, message })) => {
                    return Polled::Over(ended_as(kind, message));
                }
                Ok(None) => match reading.body.poll_next(cx) {
                    Poll::Ready(Some(Ok(bytes))) => {
                        reading.down += bytes.len();
                        if let Err(e) = reading.reader.feed(&bytes) {
                            return Polled::Over(malformed_answer(&e));
                        }
                        if reading.turn.is_over(bytes.len()) {
                            if passed(&mut reading.deadline, cx) {
                                return Polled::Lost;
                            }
                            cx.waker().wake_by_ref();
                            return Polled::Pending(Held::Reading(reading));
                        }
                    }
                    Poll::Ready(Some(Err(_)) | None) => return Polled::Lost,
                    Poll::Pending if passed(&mut reading.deadline, cx) => return Polled::Lost,
                    Poll::Pending => return Polled::Pending(Held::Reading(reading)),
                },
                Err(e) => return Polled::Over(malformed_answer(&e)),
            }
        }
    }

    /// `out` without the requests the client saw already (a retry's answer sends again every
    /// request still waiting); the highest number seen moves on.
    fn unseen(&self, out: Vec<u8>) -> Vec<u8> {
        // What does not decode is the driver's to refuse.
        let Ok(decoded) = decode_output(&out, self.limits.max_requests_per_call) else {
            return out;
        };
        let highest = self.highest.get();
        let seen = decoded
            .requests
            .iter()
            .filter(|r| r.number.get() <= highest)
            .count();
        if let Some(last) = decoded.requests.last() {
            self.highest.set(highest.max(last.number.get()));
        }
        if seen == 0 {
            return out;
        }
        let requests = decoded
            .requests
            .into_iter()
            .filter(|r| r.number.get() > highest)
            .collect();
        let mut bytes = Output {
            batch: decoded.batch,
            requests,
        }
        .encode();
        for line in decode_logs(&out).lines {
            encode_log(&mut bytes, line.kind, &line.text);
        }
        bytes
    }

    /// The leave of this page, if its server still has it.
    fn departure(&self) -> Option<ServerRequest> {
        if !self.live.replace(false) {
            return None;
        }
        Some(leave(&self.token))
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        // One that was never driven is not told to leave: only an embedder that opened it
        // knows it had it ([`RemotePage::leave`]).
        if self.instantiated.get()
            && let Some(leave) = self.departure()
        {
            self.link.leave(leave);
        }
    }
}

/// The "module" of a page driven by its server: its one instance is the remote one.
struct ServerModule(Rc<Remote>);

impl GuestModule for ServerModule {
    fn instantiate(
        &self,
        _limits: InstanceLimits,
    ) -> LocalFuture<Result<Rc<dyn GuestInstance>, StopReason>> {
        let remote = self.0.clone();
        Box::pin(async move {
            if remote.instantiated.replace(true) {
                return Err(StopReason::Engine(
                    "a page driven by its server has one instance".into(),
                ));
            }
            Ok(Rc::new(ServerInstance(remote)) as Rc<dyn GuestInstance>)
        })
    }
}

/// The instance of a page driven by its server.
struct ServerInstance(Rc<Remote>);

impl GuestInstance for ServerInstance {
    fn call(&self, export: Export, input: Vec<u8>) -> LocalFuture<Result<CallOutput, CallFailed>> {
        let remote = self.0.clone();
        match export {
            // The server ran the start call: its first frame is the output.
            Export::Start => Box::pin(async move {
                let Some(frame) = remote.frame.borrow_mut().take() else {
                    return Err(StopReason::Engine("the page was started twice".into()).into());
                };
                remote.pending.set(remote.busy_at_start);
                Ok(CallOutput {
                    code: 0,
                    output: Output {
                        batch: Some((BatchKind::Snapshot, frame)),
                        requests: Vec::new(),
                    }
                    .encode(),
                })
            }),
            Export::Input => Box::pin(remote.call_input(input)),
        }
    }

    fn more(&self) -> LocalFuture<Option<Result<CallOutput, CallFailed>>> {
        let remote = self.0.clone();
        Box::pin(async move { remote.next_part().await })
    }

    fn pending(&self) -> bool {
        self.0.pending.get()
    }

    fn watches(&self) -> bool {
        self.0.watching.get()
    }

    fn poll_own(&self, cx: &mut Context<'_>) -> Poll<Result<CallOutput, CallFailed>> {
        self.0.poll_own(cx)
    }

    fn took_turn(&self) {
        self.0.took_turn();
    }

    fn set_shown(&self, shown: bool) {
        self.0.shown.set(shown);
    }

    /// The largest events request every server takes.
    fn max_input_bytes(&self) -> usize {
        rweb_view::Limits::DEFAULT.max_events_bytes()
    }

    /// The most events every server takes in one request.
    fn max_input_events(&self) -> usize {
        MAX_REQUEST_EVENTS
    }
}
