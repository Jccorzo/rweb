//! Server-driven pages: the instances of the pages whose logic stays on the server, and their
//! events exchange (`docs/SERVER.md` and `docs/PROTOCOL.md`, "Server-driven pages").
//!
//! A page that runs on the server ([`rweb::meta::Runs::Server`], or the server's
//! configuration for its route) gets an instance when its frame stream is loaded: the SDK's
//! guest side ([`rweb::guest::GuestRuntime`]) running the page natively, started with the
//! same start record a guest gets. The level of the view vocabulary in it is the one the page's client
//! said it reads, so all that the instance ever sends is for that. Its first output is the page's
//! first frame; a `SERVER_PAGE` frame then names the instance by its token. Events come up in a `POST` to
//! [`rweb_protocol::server_page::PAGE_PATH`] and the instance's output goes down as the answer, as it happens.
//!
//! A page may also draw by itself, when something it watches ([`rweb::watch()`]) changes. Its
//! client leaves a request for that, which the instance holds until it has drawn
//! (`docs/PROTOCOL.md`, section 11.9).
//!
//! # One table, one thread
//!
//! Every instance lives in one bounded table on one thread of its own (a page's code is not
//! `Send`): requests reach it through a channel, and it answers through channels. Server
//! functions a page calls run in place, on that thread, with the context of the request being
//! handled ([`rweb::request`]); they never go over HTTP.
//!
//! # An instance's life
//!
//! ```text
//!   (load) ──first frame──▶ Idle ──events request──▶ Handling ──quiet | time bound──▶ Idle
//!   Idle ──held request──▶ Handling ──it drew and is quiet | time bound──▶ Idle
//!   Idle ──idle past its expiry (seen at a lookup, or by the sweep)──▶ ended
//!   Idle ──the table is full and it is the oldest idle──▶ ended (evicted)
//!   Idle ──its stream was given up before it named the page, so nobody has it──▶ ended
//!   any ──its code fails, a function refuses the user, a request breaks the rules──▶ ended
//!   any ──the client leaves──▶ ended
//! ```
//!
//! An ended instance is gone from the table: its token is unknown from then on
//! ([`STATUS_UNKNOWN_PAGE`]). `Instance::apply` is the one place an instance's phase moves.
//! Time is one injected clock ([`PageClock`]).
//!
//! # Sequence numbers
//!
//! The client numbers its events requests from 1. A request numbered one more than the last
//! is applied, once. One numbered as the last is a retry of a request whose answer was lost:
//! its body is not applied again; the answer is a snapshot of the page now, with every request
//! of the page still waiting for the browser's answer. A number ahead of that ends the
//! instance; an older one changes nothing ([`STATUS_OLD_SEQ`]).
//!
//! The outputs an instance puts into answers after an events request are counted. A client that
//! holds a request says how many of them it has, and one that says another number than the
//! instance's gets a snapshot: whatever was lost on its way, no patch reaches a tree it was not
//! made for (`Instance::catch_up`).

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use axum::body::Body;
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::response::Response;
use bytes::Bytes;
use rweb::guest::{GuestFault, GuestPageDef, GuestRuntime};
use rweb::request::{RequestContext, enter};
use rweb_protocol::server_page::{
    HEADER_LEAVE, HEADER_PAGE, HEADER_SEQ, HEADER_TAKEN, HEADER_WAIT, MEDIA_INPUT, MEDIA_OUTPUT,
    PageToken, STATUS_OLD_SEQ, STATUS_REFUSED, STATUS_UNKNOWN_PAGE, parse_seq, parse_taken,
};
use rweb_view::BatchKind;
use rweb_view::guest::answer::{AnswerRecord, ended};
use rweb_view::guest::{
    Input, Output, Request, decode_input, decode_logs, decode_output, encode_input, encode_log,
};
use tokio::sync::{mpsc, oneshot};

/// The bounds of a server's page instances.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct PageLimits {
    /// The most instances alive at once. When a new page needs one and the table is full, the
    /// oldest idle instance ends; with none idle, the page is refused (`503`).
    pub max_instances: usize,
    /// How long an instance may sit idle before it ends.
    pub idle_expiry: Duration,
    /// The longest an answer stays open while the page's work goes on; then it ends saying
    /// the work goes on, and that work's output goes with the next answer.
    pub answer_bound: Duration,
    /// The longest a held request waits for the page to draw; then its answer ends with nothing
    /// in it, and the client asks again. A client gives an answer up after 30 seconds: this and
    /// `answer_bound` together stay under that.
    pub wait_bound: Duration,
    /// How long a page that drew of its own accord waits before it does so again; what changes
    /// meanwhile is drawn once, as it is by then. Events never wait for it.
    pub push_interval: Duration,
    /// How often idle instances past their expiry are swept away (they also end when a
    /// request finds them).
    pub sweep_every: Duration,
    /// The largest events request body. The clients send no larger one than
    /// [`rweb_view::Limits::max_events_bytes`], and refuse a form over
    /// [`rweb_view::Limits::max_submit_bytes`] before they send it.
    pub max_body_bytes: usize,
    /// The most output bytes an instance keeps for its next answer (produced while no answer
    /// is open); over it, all of them are dropped and that answer holds a snapshot instead.
    pub max_queued_bytes: usize,
    /// The most outputs in one answer; the rest go with the next. As many are kept while no
    /// answer is open.
    pub max_answer_outputs: usize,
    /// The most requests in one output (a guest's own limit).
    pub max_requests_per_output: usize,
}

impl PageLimits {
    /// The defaults: 1024 instances, idle for at most 10 minutes, answers open for at most 3
    /// seconds, held requests for at most 20, 50 milliseconds between two draws of a page's own
    /// accord, a sweep every 30 seconds, bodies as large as a client sends (a submit of 1 MiB
    /// and the records around it), 4 MiB of output kept, 64 outputs per answer, 64 requests per
    /// output.
    pub const DEFAULT: Self = Self {
        max_instances: 1024,
        idle_expiry: Duration::from_secs(600),
        answer_bound: Duration::from_secs(3),
        wait_bound: Duration::from_secs(20),
        push_interval: Duration::from_millis(50),
        sweep_every: Duration::from_secs(30),
        max_body_bytes: rweb_view::Limits::DEFAULT.max_events_bytes(),
        max_queued_bytes: 4 << 20,
        max_answer_outputs: 64,
        max_requests_per_output: 64,
    };

    /// With a different `max_instances`.
    #[must_use]
    pub const fn with_max_instances(mut self, value: usize) -> Self {
        self.max_instances = value;
        self
    }

    /// With a different `idle_expiry`.
    #[must_use]
    pub const fn with_idle_expiry(mut self, value: Duration) -> Self {
        self.idle_expiry = value;
        self
    }

    /// With a different `answer_bound`.
    #[must_use]
    pub const fn with_answer_bound(mut self, value: Duration) -> Self {
        self.answer_bound = value;
        self
    }

    /// With a different `wait_bound`.
    #[must_use]
    pub const fn with_wait_bound(mut self, value: Duration) -> Self {
        self.wait_bound = value;
        self
    }

    /// With a different `push_interval`.
    #[must_use]
    pub const fn with_push_interval(mut self, value: Duration) -> Self {
        self.push_interval = value;
        self
    }

    /// With a different `sweep_every`.
    #[must_use]
    pub const fn with_sweep_every(mut self, value: Duration) -> Self {
        self.sweep_every = value;
        self
    }

    /// With a different `max_body_bytes`. Under the default, a page ends when its user submits
    /// a form the client had no reason to refuse.
    #[must_use]
    pub const fn with_max_body_bytes(mut self, value: usize) -> Self {
        self.max_body_bytes = value;
        self
    }

    /// With a different `max_queued_bytes`.
    #[must_use]
    pub const fn with_max_queued_bytes(mut self, value: usize) -> Self {
        self.max_queued_bytes = value;
        self
    }
}

impl Default for PageLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

// ---- the clock --------------------------------------------------------------------------------

/// A future of the clock.
pub type Sleep = Pin<Box<dyn Future<Output = ()> + Send>>;

/// The one clock of a server's page instances: their idle time, the sweep and the time bound of
/// answers. Times are durations since the clock's own start.
pub trait PageClock: Send + Sync + 'static {
    /// Now.
    fn now(&self) -> Duration;
    /// Resolves once [`PageClock::now`] is at least `at`.
    fn sleep_until(&self, at: Duration) -> Sleep;
}

/// The system's monotonic clock (the default).
#[derive(Debug)]
pub struct SystemClock {
    start: tokio::time::Instant,
}

impl Default for SystemClock {
    fn default() -> Self {
        Self {
            start: tokio::time::Instant::now(),
        }
    }
}

impl PageClock for SystemClock {
    fn now(&self) -> Duration {
        self.start.elapsed()
    }

    fn sleep_until(&self, at: Duration) -> Sleep {
        Box::pin(tokio::time::sleep_until(self.start + at))
    }
}

/// A clock that moves only when told to ([`ManualClock::advance`]): for tests, so what depends
/// on time happens at a step the test controls.
#[derive(Debug, Default)]
pub struct ManualClock {
    state: Arc<Mutex<ManualState>>,
}

#[derive(Debug, Default)]
struct ManualState {
    now: Duration,
    sleepers: Vec<(Duration, Waker)>,
}

impl ManualClock {
    /// A clock at zero.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Moves the clock on by `by`, waking what sleeps until then.
    pub fn advance(&self, by: Duration) {
        let due = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.now += by;
            let now = s.now;
            let (due, keep): (Vec<_>, Vec<_>) =
                s.sleepers.drain(..).partition(|(at, _)| *at <= now);
            s.sleepers = keep;
            due
        };
        for (_, w) in due {
            w.wake();
        }
    }
}

impl PageClock for ManualClock {
    fn now(&self) -> Duration {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).now
    }

    fn sleep_until(&self, at: Duration) -> Sleep {
        Box::pin(ManualSleep {
            at,
            state: self.state.clone(),
        })
    }
}

/// The future of [`ManualClock::sleep_until`].
struct ManualSleep {
    at: Duration,
    state: Arc<Mutex<ManualState>>,
}

impl Future for ManualSleep {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.now >= self.at {
            Poll::Ready(())
        } else {
            s.sleepers.push((self.at, cx.waker().clone()));
            Poll::Pending
        }
    }
}

/// A server's clock, as its configuration holds it.
#[derive(Clone)]
pub struct ClockHandle(pub Arc<dyn PageClock>);

impl fmt::Debug for ClockHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ClockHandle(..)")
    }
}

impl Default for ClockHandle {
    fn default() -> Self {
        Self(Arc::new(SystemClock::default()))
    }
}

// ---- an instance ------------------------------------------------------------------------------

/// Why an instance ended: the `ended` record's kind and message, which a stranger may read, and
/// what only the server's log gets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ending {
    kind: u32,
    message: String,
    /// What failed, for a page whose own code did.
    detail: Option<String>,
}

/// What a client is told of a page that failed, whatever failed in it.
const FAILED: &str = "the page failed on its server";

impl Ending {
    /// Whether a loader or function refused the user.
    pub(crate) fn is_refusal(&self) -> bool {
        self.kind == ended::REFUSED
    }

    /// What it says.
    pub(crate) fn message(&self) -> &str {
        &self.message
    }

    /// The page failed: `detail` says how, to the log only ([`Ending::log`]).
    fn failed(detail: impl Into<String>) -> Self {
        Self {
            kind: ended::FAILED,
            message: FAILED.to_owned(),
            detail: Some(detail.into()),
        }
    }

    /// Writes to the server's log what the client of the page at `route` is not told.
    fn log(&self, route: &str) {
        if let Some(detail) = &self.detail {
            tracing::error!(route, %detail, "a page driven by the server failed");
        }
    }

    fn refused(message: String) -> Self {
        Self {
            kind: ended::REFUSED,
            message,
            detail: None,
        }
    }

    fn broken(message: impl Into<String>) -> Self {
        Self {
            kind: ended::BROKEN,
            message: message.into(),
            detail: None,
        }
    }

    fn evicted(message: impl Into<String>) -> Self {
        Self {
            kind: ended::EVICTED,
            message: message.into(),
            detail: None,
        }
    }
}

/// What an open answer is the answer to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    /// An events request: it is over once the page is quiet.
    Events,
    /// A held request: it is over once the page has drawn and is quiet.
    Change,
}

/// Where an instance is between its first frame and its end (an ended instance is not in the
/// table). Moved only by [`Instance::apply`].
enum Phase {
    /// No answer is open: what the page's work produces waits for the next one.
    Idle {
        /// Since when (the table's clock).
        since: Duration,
    },
    /// An answer is open: what the page produces goes in it, as it happens.
    Handling {
        /// What for.
        asked: Asked,
        /// Where the answer's bytes go.
        answer: mpsc::UnboundedSender<Bytes>,
        /// When it ends if the page's work goes on, or if a page that watches does not draw.
        deadline: Duration,
        /// Outputs sent in it.
        sent: usize,
    },
}

/// What an instance has for its next answer.
enum Kept {
    /// The outputs made while no answer was open, in order.
    Outputs {
        /// Each as the page made it.
        list: Vec<Vec<u8>>,
        /// Their bytes.
        bytes: usize,
    },
    /// They were more than an instance keeps, and are gone: a snapshot stands for all of them.
    Snapshot,
}

impl Kept {
    /// Nothing waits.
    const NOTHING: Self = Self::Outputs {
        list: Vec::new(),
        bytes: 0,
    };

    /// Adds `out`, within `limits`.
    fn add(&mut self, out: Vec<u8>, limits: &PageLimits) {
        let Self::Outputs { list, bytes } = self else {
            return;
        };
        *bytes += out.len();
        if *bytes > limits.max_queued_bytes || list.len() >= limits.max_answer_outputs {
            *self = Self::Snapshot;
        } else {
            list.push(out);
        }
    }
}

/// How soon a page may draw of its own accord. An events request never waits for it.
#[derive(Clone, Copy, Debug)]
enum Pace {
    /// As soon as it is woken.
    Free,
    /// It just did: no sooner than `until`.
    Rests {
        until: Duration,
        /// It was woken meanwhile, so it runs then.
        woken: bool,
    },
}

/// What moves an instance's [`Phase`].
enum PhaseMove {
    /// An answer opens.
    Open {
        asked: Asked,
        answer: mpsc::UnboundedSender<Bytes>,
        deadline: Duration,
    },
    /// The open answer ends (or was lost), at `now`.
    Close { now: Duration },
}

/// One page's instance.
struct Instance {
    token: PageToken,
    /// Its route's pattern.
    route: &'static str,
    /// The `Host` its page was loaded from: its events must come from there
    /// ([`Instance::is_of`]).
    site: String,
    /// The page, running.
    rt: Running,
    phase: Phase,
    /// The last events request applied (0: none yet).
    last_seq: u64,
    /// The context of the request it handles now (or handled last): what its server functions
    /// see.
    ctx: Arc<RequestContext>,
    /// The requests for the browser still waiting for their answer, by number: sent again with
    /// the snapshot that answers a retry.
    outstanding: BTreeMap<u32, Request>,
    /// What was made while no answer was open, for the next answer.
    kept: Kept,
    /// The outputs put into answers since the last events request: with that one's number, the
    /// place of its client if nothing was lost.
    given: u64,
    pace: Pace,
}

impl Instance {
    /// Whether its page was loaded from the host `origin` names, and so the one the request with
    /// that origin came to ([`same_origin`]): one rule says when two hosts are the same.
    fn is_of(&self, origin: &str) -> bool {
        names_host(origin, &self.site)
    }

    /// The one place the phase moves. `Open` applies when idle; `Close` when handling.
    fn apply(&mut self, mv: PhaseMove) -> bool {
        let next = match (&self.phase, mv) {
            (
                Phase::Idle { .. },
                PhaseMove::Open {
                    asked,
                    answer,
                    deadline,
                },
            ) => Phase::Handling {
                asked,
                answer,
                deadline,
                sent: 0,
            },
            (Phase::Handling { .. }, PhaseMove::Close { now }) => Phase::Idle { since: now },
            _ => return false,
        };
        self.phase = next;
        true
    }

    /// Runs one call of the page with `input`, in the context of the request it handles.
    fn call(&mut self, input: &[u8], limits: &PageLimits, now: Duration) -> Result<(), Ending> {
        let out = self.run(input)?;
        self.emit(out, limits, now)
    }

    /// The output of one call of the page.
    fn run(&mut self, input: &[u8]) -> Result<Vec<u8>, Ending> {
        self.rt.input(&self.ctx, input)
    }

    fn busy(&self) -> bool {
        self.rt.0.as_ref().is_some_and(GuestRuntime::busy)
    }

    /// Whether the page may draw with no input, once something on the server changes.
    fn watching(&self) -> bool {
        self.rt.0.as_ref().is_some_and(GuestRuntime::watching)
    }

    /// The page was woken: whether it runs now. One that drew of its own accord a moment ago runs
    /// when it has rested, unless an events request waits for what it does.
    fn wake(&mut self, now: Duration) -> bool {
        let events = matches!(
            self.phase,
            Phase::Handling {
                asked: Asked::Events,
                ..
            }
        );
        match &mut self.pace {
            Pace::Rests { until, woken } if !events && now < *until => {
                *woken = true;
                false
            }
            _ => true,
        }
    }

    /// When it runs by itself: it was woken while it rested.
    fn due(&self) -> Option<Duration> {
        match self.pace {
            Pace::Rests { until, woken: true } => Some(until),
            _ => None,
        }
    }

    /// Runs the page because it was woken.
    fn step(&mut self, limits: &PageLimits, now: Duration) -> Result<(), Ending> {
        let out = self.run(&[])?;
        self.pace = if out.is_empty() {
            Pace::Free
        } else {
            Pace::Rests {
                until: now + limits.push_interval,
                woken: false,
            }
        };
        self.emit(out, limits, now)
    }

    /// Sends `out` in the open answer, or keeps it for the next one; notes its requests.
    fn emit(&mut self, out: Vec<u8>, limits: &PageLimits, now: Duration) -> Result<(), Ending> {
        if out.is_empty() {
            return Ok(());
        }
        let decoded = decode_output(&out, limits.max_requests_per_output)
            .map_err(|e| Ending::failed(format!("the page's output breaks the contract: {e}")))?;
        for r in decoded.requests {
            self.outstanding.insert(r.number.get(), r);
        }
        if self.outstanding.len() > limits.max_requests_per_output {
            return Err(Ending::failed(
                "the page has more requests waiting for the browser than it may",
            ));
        }
        self.close_if_lost(now);
        if let Phase::Handling {
            asked,
            answer,
            deadline,
            sent,
        } = &mut self.phase
        {
            if *sent < limits.max_answer_outputs {
                *sent += 1;
                self.given += 1;
                if *asked == Asked::Change && *sent == 1 {
                    // It waited for this: from here it is open as long as any other.
                    *deadline = now + limits.answer_bound;
                }
                // (If the client went away just now, its place says so when it asks again.)
                let _ = answer.send(Bytes::from(AnswerRecord::Output(out).to_bytes()));
                return Ok(());
            }
            // This answer is full: it ends, and the rest goes with the next.
            self.finish(true, now);
        }
        self.kept.add(out, limits);
        Ok(())
    }

    /// An open answer whose client went away is closed.
    fn close_if_lost(&mut self, now: Duration) {
        if matches!(&self.phase, Phase::Handling { answer, .. } if answer.is_closed()) {
            self.apply(PhaseMove::Close { now });
        }
    }

    /// Ends the open answer with its last record; the page lives on.
    fn finish(&mut self, busy: bool, now: Duration) {
        let watching = self.watching();
        if let Phase::Handling { answer, .. } = &self.phase {
            let mut last = Vec::new();
            if watching {
                AnswerRecord::Watching.encode(&mut last);
            }
            AnswerRecord::End { busy }.encode(&mut last);
            let _ = answer.send(Bytes::from(last));
            self.apply(PhaseMove::Close { now });
        }
    }

    /// Ends the open answer once the page is quiet and, for a held request, has drawn or watches
    /// nothing (`deadline_passed`: or its time bound passed, saying whether work goes on).
    fn settle(&mut self, now: Duration, deadline_passed: bool) {
        let Phase::Handling {
            asked,
            deadline,
            sent,
            ..
        } = &self.phase
        else {
            return;
        };
        let busy = self.busy();
        let over = match asked {
            Asked::Events => !busy,
            Asked::Change => !busy && (*sent > 0 || !self.watching()),
        };
        if over || (deadline_passed && now >= *deadline) {
            self.finish(busy, now);
        }
    }

    /// What goes first in the answer to a held request whose client has `taken` outputs since its
    /// last events request: what was kept for it, or a snapshot when that does not follow on what
    /// it has.
    fn catch_up(&mut self, taken: u64, limits: &PageLimits, now: Duration) -> Result<(), Ending> {
        if self.misses(Some(taken)) {
            self.given = taken;
            return self.resync(limits, now);
        }
        self.give_kept(limits, now)
    }

    /// Whether the next answer has to hold a snapshot: the client, which says that it has `taken`
    /// outputs since its last events request, does not have all it was given, or what followed was
    /// not kept. (One that says nothing has held no request, and lost nothing it did not say.)
    fn misses(&self, taken: Option<u64>) -> bool {
        taken.is_some_and(|t| t != self.given) || matches!(self.kept, Kept::Snapshot)
    }

    /// Puts what was kept for it into the open answer.
    fn give_kept(&mut self, limits: &PageLimits, now: Duration) -> Result<(), Ending> {
        if let Kept::Outputs { list, .. } = std::mem::replace(&mut self.kept, Kept::NOTHING) {
            for out in list {
                self.emit(out, limits, now)?;
            }
        }
        Ok(())
    }

    /// The page's output for a resync: its snapshot, with every request still waiting for the
    /// browser's answer (the client drops those it has).
    fn resync(&mut self, limits: &PageLimits, now: Duration) -> Result<(), Ending> {
        // What was kept for this answer is covered by the snapshot; its requests stay noted.
        self.kept = Kept::NOTHING;
        let waiting: Vec<Request> = self.outstanding.values().cloned().collect();
        let out = self.run(&encode_input(&[Input::Resync]))?;
        self.emit(with_requests(&out, waiting, limits)?, limits, now)
    }
}

/// A page's runtime. Dropping it runs the page's code too (what its tasks and state hold): a
/// panic there stays there.
struct Running(Option<GuestRuntime>);

impl Drop for Running {
    fn drop(&mut self) {
        let rt = self.0.take();
        if catch_unwind(AssertUnwindSafe(|| drop(rt))).is_err() {
            tracing::error!("a page driven by the server panicked while it ended");
        }
    }
}

impl Running {
    /// The output of the page's start call, with the start record `start`.
    fn start(&mut self, ctx: &Arc<RequestContext>, start: &[u8]) -> Result<Vec<u8>, Ending> {
        // The record is the server's own, so whatever is wrong with it is no client's doing.
        self.run(ctx, |rt| rt.start(start))?
            .map_err(|fault| Ending::failed(fault.to_string()))
    }

    /// The output of a call of the page with `input`.
    fn input(&mut self, ctx: &Arc<RequestContext>, input: &[u8]) -> Result<Vec<u8>, Ending> {
        self.run(ctx, |rt| rt.input(input))?
            .map_err(|fault| match fault {
                // What came up is not what a client sends (events past a bound, say).
                GuestFault::BadInput(_) => Ending::broken(fault.to_string()),
                _ => Ending::failed(fault.to_string()),
            })
    }

    /// Runs the page's code `f` in context `ctx`: a panic, or a function refusing the user, is
    /// why the page ends.
    fn run(
        &mut self,
        ctx: &Arc<RequestContext>,
        f: impl FnOnce(&mut GuestRuntime) -> Result<Vec<u8>, GuestFault>,
    ) -> Result<Result<Vec<u8>, GuestFault>, Ending> {
        let Some(rt) = self.0.as_mut() else {
            return Err(Ending::failed("it runs no more"));
        };
        let out = {
            let _entered = enter(ctx.clone());
            catch_unwind(AssertUnwindSafe(|| f(rt)))
        };
        if let Some(message) = ctx.refused() {
            return Err(Ending::refused(message));
        }
        out.map_err(|panic| {
            let said = panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied())
                .unwrap_or("(no message)");
            Ending::failed(format!("it panicked: {said}"))
        })
    }
}

/// `out` with `waiting` put before its own requests (and its log lines kept).
fn with_requests(
    out: &[u8],
    waiting: Vec<Request>,
    limits: &PageLimits,
) -> Result<Vec<u8>, Ending> {
    let decoded = decode_output(out, limits.max_requests_per_output)
        .map_err(|e| Ending::failed(format!("the page's output breaks the contract: {e}")))?;
    if !matches!(decoded.batch, Some((BatchKind::Snapshot, _))) {
        return Err(Ending::failed("the page sent no snapshot for a resync"));
    }
    let mut requests: Vec<Request> = waiting
        .into_iter()
        .filter(|w| decoded.requests.iter().all(|r| r.number != w.number))
        .collect();
    requests.extend(decoded.requests);
    let mut bytes = Output {
        batch: decoded.batch,
        requests,
    }
    .encode();
    for line in decode_logs(out).lines {
        encode_log(&mut bytes, line.kind, &line.text);
    }
    Ok(bytes)
}

/// What a request's sequence number is to an instance whose last applied request was `last`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SeqVerdict {
    /// The next one: applied.
    Next,
    /// The last one again: a retry; answered with a snapshot, its body not applied again.
    Retry,
    /// Older: nothing changes.
    Old,
    /// Ahead of the next: the instance ends.
    Ahead,
}

/// The one rule for sequence numbers. (A held request names the last one applied, so there
/// [`SeqVerdict::Retry`] is the one that is held, and [`SeqVerdict::Next`] is ahead.)
pub(crate) fn seq_verdict(last: u64, seq: u64) -> SeqVerdict {
    if seq == last.saturating_add(1) {
        SeqVerdict::Next
    } else if seq == last && last > 0 {
        SeqVerdict::Retry
    } else if seq < last {
        SeqVerdict::Old
    } else {
        SeqVerdict::Ahead
    }
}

// ---- the table --------------------------------------------------------------------------------

/// A page instance made for a page load.
pub(crate) struct Created {
    /// Its token, and whether its client gets it.
    pub page: Undelivered,
    /// Its first frame: the snapshot its start call drew.
    pub frame: Vec<u8>,
    /// Whether work went on, or requests for the browser were made, after it.
    pub busy: bool,
}

/// A page whose stream has not named it yet: until it has ([`Undelivered::delivered`]) nobody has
/// the page, so its instance ends when this is dropped. Whoever carries the page's token towards
/// its client holds this, and no way of giving up needs to tell the table.
pub(crate) struct Undelivered {
    token: PageToken,
    /// Where to say so; `None` once it was delivered.
    table: Option<mpsc::UnboundedSender<Command>>,
}

impl Undelivered {
    /// The page's token.
    pub(crate) fn token(&self) -> &PageToken {
        &self.token
    }

    /// The bytes that name the page were handed to the connection: it is its client's, and lives
    /// until it ends or expires.
    pub(crate) fn delivered(mut self) {
        self.table = None;
    }
}

impl Drop for Undelivered {
    fn drop(&mut self) {
        if let Some(table) = self.table.take() {
            // (With the table gone, so is the page.)
            let _ = table.send(Command::Undelivered(self.token.clone()));
        }
    }
}

/// Why a page load got no instance.
#[derive(Debug)]
pub(crate) enum NotCreated {
    /// The page failed, or a loader or function refused the user.
    Failed(Ending),
    /// The table is full of instances handling a request.
    Full,
    /// The page thread is gone.
    Gone,
}

/// What an events request gets.
enum EventsReply {
    /// The token is unknown (or expired, or ended).
    Unknown,
    /// From another site.
    Refused,
    /// An older sequence number.
    Old,
    /// The answer's bytes, as they come.
    Answer(mpsc::UnboundedReceiver<Bytes>),
}

/// The body of an events request, as it was read.
enum EventsBody {
    /// All of it.
    Whole(Bytes),
    /// It was over the limit, and is not kept.
    TooLarge,
}

enum Command {
    Create {
        def: GuestPageDef,
        start: Vec<u8>,
        site: String,
        ctx: Arc<RequestContext>,
        /// The table's own queue, for a page that does not reach its client.
        table: mpsc::UnboundedSender<Command>,
        reply: oneshot::Sender<Result<Created, NotCreated>>,
    },
    Events {
        token: PageToken,
        seq: u64,
        body: EventsBody,
        /// The outputs its client has applied since the request before, if it says so.
        taken: Option<u64>,
        /// The request's `Origin`, which names its own `Host`.
        origin: String,
        ctx: Arc<RequestContext>,
        reply: oneshot::Sender<EventsReply>,
    },
    /// A held request: its client's place, which is `taken` outputs after events request `wait`.
    Hold {
        token: PageToken,
        wait: u64,
        taken: u64,
        /// As an events request's.
        origin: String,
        ctx: Arc<RequestContext>,
        reply: oneshot::Sender<EventsReply>,
    },
    Leave {
        token: PageToken,
        /// As of [`Command::Events`].
        origin: String,
        reply: oneshot::Sender<EventsReply>,
    },
    /// The stream that names this instance was given up before it did: nobody has the page.
    Undelivered(PageToken),
    /// The server is stopping, and waits for its open requests: none is held any longer.
    Stopping,
    Count(oneshot::Sender<usize>),
}

/// A server's page instances: the handle requests use (the table is on its own thread).
pub(crate) struct Pages {
    tx: mpsc::UnboundedSender<Command>,
}

impl fmt::Debug for Pages {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pages").finish_non_exhaustive()
    }
}

/// Wakes the table for instance `id` when one of its tasks is woken.
struct InstanceWaker {
    id: u64,
    tx: mpsc::UnboundedSender<u64>,
}

impl Wake for InstanceWaker {
    fn wake(self: Arc<Self>) {
        let _ = self.tx.send(self.id);
    }

    fn wake_by_ref(self: &Arc<Self>) {
        let _ = self.tx.send(self.id);
    }
}

struct Table {
    limits: PageLimits,
    clock: Arc<dyn PageClock>,
    by_token: HashMap<PageToken, u64>,
    instances: HashMap<u64, Instance>,
    next_id: u64,
    wake_tx: mpsc::UnboundedSender<u64>,
    next_sweep: Duration,
}

impl Pages {
    /// Starts the table's thread.
    pub(crate) fn start(limits: PageLimits, clock: Arc<dyn PageClock>) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::unbounded_channel();
        std::thread::Builder::new()
            .name("rweb-pages".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(r) => r,
                    Err(e) => {
                        tracing::error!(error = %e, "cannot start the page thread");
                        return;
                    }
                };
                let (wake_tx, wake_rx) = mpsc::unbounded_channel();
                let next_sweep = clock.now() + limits.sweep_every;
                let table = Table {
                    limits,
                    clock,
                    by_token: HashMap::new(),
                    instances: HashMap::new(),
                    next_id: 0,
                    wake_tx,
                    next_sweep,
                };
                runtime.block_on(table.run(rx, wake_rx));
            })?;
        Ok(Self { tx })
    }

    /// Makes an instance of `def` started with `start` (an encoded start record), for a page
    /// loaded from `site` in context `ctx`.
    pub(crate) async fn create(
        &self,
        def: GuestPageDef,
        start: Vec<u8>,
        site: String,
        ctx: Arc<RequestContext>,
    ) -> Result<Created, NotCreated> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Command::Create {
                def,
                start,
                site,
                ctx,
                table: self.tx.clone(),
                reply,
            })
            .map_err(|_| NotCreated::Gone)?;
        rx.await.unwrap_or(Err(NotCreated::Gone))
    }

    /// The server is stopping: held requests are answered now, and from now on at once.
    pub(crate) fn stopping(&self) {
        // (With the table gone, so are its pages.)
        let _ = self.tx.send(Command::Stopping);
    }

    /// How many instances are alive.
    pub(crate) async fn count(&self) -> usize {
        let (reply, rx) = oneshot::channel();
        if self.tx.send(Command::Count(reply)).is_err() {
            return 0;
        }
        rx.await.unwrap_or(0)
    }

    /// What `pages` say to `command`, whose reply comes in `rx`: a server that drives no page
    /// (`None`) knows no token.
    async fn ask(
        pages: Option<&Self>,
        command: Command,
        rx: oneshot::Receiver<EventsReply>,
    ) -> EventsReply {
        match pages {
            Some(p) if p.tx.send(command).is_ok() => rx.await.unwrap_or(EventsReply::Unknown),
            _ => EventsReply::Unknown,
        }
    }
}

impl Table {
    async fn run(
        mut self,
        mut rx: mpsc::UnboundedReceiver<Command>,
        mut wake_rx: mpsc::UnboundedReceiver<u64>,
    ) {
        loop {
            let at = self.next_deadline();
            let sleep = self.clock.sleep_until(at);
            tokio::select! {
                command = rx.recv() => match command {
                    Some(c) => self.command(c),
                    // The server is gone: so are its pages.
                    None => return,
                },
                Some(id) = wake_rx.recv() => self.woken(id),
                () = sleep => self.timers(),
            }
        }
    }

    fn now(&self) -> Duration {
        self.clock.now()
    }

    /// The next time something is due: an answer's time bound, a page that was woken while it
    /// rested, or the sweep.
    fn next_deadline(&self) -> Duration {
        self.instances
            .values()
            .flat_map(|i| {
                let answer = match i.phase {
                    Phase::Handling { deadline, .. } => Some(deadline),
                    Phase::Idle { .. } => None,
                };
                [answer, i.due()]
            })
            .flatten()
            .fold(self.next_sweep, Duration::min)
    }

    fn expired(&self, i: &Instance, now: Duration) -> bool {
        matches!(i.phase, Phase::Idle { since } if now.saturating_sub(since) >= self.limits.idle_expiry)
    }

    /// Ends instance `id` for `ending`: the `ended` record goes in its open answer, if any.
    fn end(&mut self, id: u64, ending: Ending) {
        let Some(i) = self.instances.remove(&id) else {
            return;
        };
        self.by_token.remove(&i.token);
        ending.log(i.route);
        if let Phase::Handling { answer, .. } = &i.phase {
            let _ = answer.send(Bytes::from(
                AnswerRecord::Ended {
                    kind: ending.kind,
                    message: ending.message,
                }
                .to_bytes(),
            ));
        }
    }

    /// The instance named `token`, if it is alive: one idle past its expiry ends here.
    fn lookup(&mut self, token: &PageToken) -> Option<u64> {
        let id = *self.by_token.get(token)?;
        let now = self.now();
        if self
            .instances
            .get(&id)
            .is_some_and(|i| self.expired(i, now))
        {
            self.end(id, Ending::evicted("the page sat idle past its expiry"));
            return None;
        }
        Some(id)
    }

    fn command(&mut self, command: Command) {
        // What time has made due is done before anything else is seen.
        self.timers();
        match command {
            Command::Create {
                def,
                start,
                site,
                ctx,
                table,
                reply,
            } => {
                let route = def.route;
                let created = self.create(def, &start, site, ctx, table);
                if let Err(NotCreated::Failed(ending)) = &created {
                    ending.log(route);
                }
                // Nobody waits for it any more: it is dropped here, and so given up.
                let _ = reply.send(created);
            }
            Command::Events {
                token,
                seq,
                body,
                taken,
                origin,
                ctx,
                reply,
            } => {
                let r = self.events(&token, seq, &body, taken, &origin, ctx);
                let _ = reply.send(r);
            }
            Command::Hold {
                token,
                wait,
                taken,
                origin,
                ctx,
                reply,
            } => {
                let r = self.hold(&token, wait, taken, &origin, ctx);
                let _ = reply.send(r);
            }
            Command::Leave {
                token,
                origin,
                reply,
            } => {
                let r = match self.lookup(&token) {
                    None => EventsReply::Unknown,
                    Some(id) if !self.instances[&id].is_of(&origin) => EventsReply::Refused,
                    Some(id) => {
                        // As with any other request, an answer still open is over as it is.
                        let now = self.now();
                        if let Some(i) = self.instances.get_mut(&id) {
                            i.apply(PhaseMove::Close { now });
                        }
                        self.end(id, Ending::evicted("the page was left"));
                        let (_, rx) = mpsc::unbounded_channel();
                        EventsReply::Answer(rx)
                    }
                };
                let _ = reply.send(r);
            }
            Command::Undelivered(token) => {
                if let Some(id) = self.by_token.get(&token) {
                    self.end(*id, Ending::evicted("the page never reached its client"));
                }
            }
            Command::Stopping => {
                let now = self.now();
                self.limits.wait_bound = Duration::ZERO;
                for i in self.instances.values_mut() {
                    if let Phase::Handling {
                        asked: Asked::Change,
                        deadline,
                        ..
                    } = &mut i.phase
                    {
                        *deadline = now;
                    }
                    i.settle(now, true);
                }
            }
            Command::Count(reply) => {
                let _ = reply.send(self.instances.len());
            }
        }
    }

    fn create(
        &mut self,
        def: GuestPageDef,
        start: &[u8],
        site: String,
        ctx: Arc<RequestContext>,
        table: mpsc::UnboundedSender<Command>,
    ) -> Result<Created, NotCreated> {
        let now = self.now();
        // Expired ones go first; then, when full, the oldest idle.
        self.sweep(now);
        // Ended only once the new page started: a page that fails ends no other.
        let mut evicted = None;
        if self.instances.len() >= self.limits.max_instances {
            let oldest = self
                .instances
                .iter()
                .filter_map(|(id, i)| match i.phase {
                    Phase::Idle { since } => Some((since, *id)),
                    Phase::Handling { .. } => None,
                })
                .min();
            match oldest {
                Some((_, id)) => evicted = Some(id),
                None => return Err(NotCreated::Full),
            }
        }
        let token = new_token().map_err(|e| NotCreated::Failed(Ending::failed(e)))?;
        self.next_id += 1;
        let id = self.next_id;
        let route = def.route;
        let mut rt = GuestRuntime::with_pages(vec![def]);
        rt.set_waker(Waker::from(Arc::new(InstanceWaker {
            id,
            tx: self.wake_tx.clone(),
        })));
        let mut rt = Running(Some(rt));
        let out = rt.start(&ctx, start).map_err(NotCreated::Failed)?;
        let decoded = decode_output(&out, self.limits.max_requests_per_output)
            .map_err(|e| NotCreated::Failed(Ending::failed(format!("its first output: {e}"))))?;
        let Some((BatchKind::Snapshot, frame)) = decoded.batch else {
            return Err(NotCreated::Failed(Ending::failed(
                "its first output holds no snapshot",
            )));
        };
        let mut instance = Instance {
            token: token.clone(),
            route,
            site,
            rt,
            phase: Phase::Idle { since: now },
            last_seq: 0,
            ctx,
            outstanding: BTreeMap::new(),
            kept: Kept::NOTHING,
            given: 0,
            pace: Pace::Free,
        };
        // Its first requests go with its first answer.
        let requests = !decoded.requests.is_empty();
        if requests {
            let rest = Output {
                batch: None,
                requests: decoded.requests,
            }
            .encode();
            instance
                .emit(rest, &self.limits, now)
                .map_err(NotCreated::Failed)?;
        }
        // (Of a page that watches, the answer to the request this asks for says so.)
        let busy = requests || instance.busy() || instance.watching();
        if let Some(id) = evicted {
            self.end(id, Ending::evicted("too many pages were live"));
        }
        self.by_token.insert(token.clone(), id);
        self.instances.insert(id, instance);
        let page = Undelivered {
            token,
            table: Some(table),
        };
        Ok(Created { page, frame, busy })
    }

    fn events(
        &mut self,
        token: &PageToken,
        seq: u64,
        body: &EventsBody,
        taken: Option<u64>,
        origin: &str,
        ctx: Arc<RequestContext>,
    ) -> EventsReply {
        let Some(id) = self.lookup(token) else {
            return EventsReply::Unknown;
        };
        let now = self.now();
        let limits = self.limits;
        let Some(i) = self.instances.get_mut(&id) else {
            return EventsReply::Unknown;
        };
        if !i.is_of(origin) {
            return EventsReply::Refused;
        }
        let verdict = seq_verdict(i.last_seq, seq);
        if verdict == SeqVerdict::Old {
            return EventsReply::Old;
        }
        let (tx, rx) = mpsc::unbounded_channel();
        // An answer still open is one the client gave up on: it is over.
        i.apply(PhaseMove::Close { now });
        i.apply(PhaseMove::Open {
            asked: Asked::Events,
            answer: tx,
            deadline: now + limits.answer_bound,
        });
        i.ctx = ctx;
        let done = match (verdict, body) {
            (SeqVerdict::Ahead, _) => Err(Ending::broken(format!(
                "events request {seq} came after {}",
                i.last_seq
            ))),
            (_, EventsBody::TooLarge) => Err(Ending::broken(format!(
                "events request {seq} is over the limit of {} bytes",
                limits.max_body_bytes
            ))),
            (SeqVerdict::Next, EventsBody::Whole(body)) => {
                i.last_seq = seq;
                apply_body(i, body, taken, &limits, now)
            }
            // (An older one was answered above.)
            (SeqVerdict::Retry | SeqVerdict::Old, EventsBody::Whole(_)) => {
                i.given = 0;
                i.resync(&limits, now)
            }
        };
        self.after(id, done, now);
        EventsReply::Answer(rx)
    }

    /// A held request: the answer opens now, and is over once the page has drawn.
    fn hold(
        &mut self,
        token: &PageToken,
        wait: u64,
        taken: u64,
        origin: &str,
        ctx: Arc<RequestContext>,
    ) -> EventsReply {
        let Some(id) = self.lookup(token) else {
            return EventsReply::Unknown;
        };
        let now = self.now();
        let limits = self.limits;
        let Some(i) = self.instances.get_mut(&id) else {
            return EventsReply::Unknown;
        };
        if !i.is_of(origin) {
            return EventsReply::Refused;
        }
        let verdict = seq_verdict(i.last_seq, wait);
        if verdict == SeqVerdict::Old {
            return EventsReply::Old;
        }
        let (tx, rx) = mpsc::unbounded_channel();
        // One answer at a time, whatever it answers: the client gave up one still open.
        i.apply(PhaseMove::Close { now });
        i.apply(PhaseMove::Open {
            asked: Asked::Change,
            answer: tx,
            deadline: now + limits.wait_bound,
        });
        i.ctx = ctx;
        let done = if verdict == SeqVerdict::Retry {
            i.catch_up(taken, &limits, now)
        } else {
            Err(Ending::broken(format!(
                "a request held after events request {wait} came after {}",
                i.last_seq
            )))
        };
        self.after(id, done, now);
        EventsReply::Answer(rx)
    }

    /// What follows when instance `id` ran: its open answer may be over, or the instance is.
    fn after(&mut self, id: u64, ran: Result<(), Ending>, now: Duration) {
        match ran {
            Ok(()) => {
                if let Some(i) = self.instances.get_mut(&id) {
                    i.settle(now, false);
                }
            }
            Err(ending) => self.end(id, ending),
        }
    }

    fn woken(&mut self, id: u64) {
        let now = self.now();
        if self.instances.get_mut(&id).is_some_and(|i| i.wake(now)) {
            self.step(id, now);
        }
    }

    /// Runs instance `id`, which was woken.
    fn step(&mut self, id: u64, now: Duration) {
        let limits = self.limits;
        if let Some(i) = self.instances.get_mut(&id) {
            let ran = i.step(&limits, now);
            self.after(id, ran, now);
        }
    }

    fn timers(&mut self) {
        let now = self.now();
        let rested: Vec<u64> = self
            .instances
            .iter()
            .filter(|(_, i)| i.due().is_some_and(|at| at <= now))
            .map(|(id, _)| *id)
            .collect();
        for id in rested {
            self.step(id, now);
        }
        for i in self.instances.values_mut() {
            i.close_if_lost(now);
            i.settle(now, true);
        }
        if now >= self.next_sweep {
            self.sweep(now);
            self.next_sweep = now + self.limits.sweep_every;
        }
    }

    /// Ends every instance idle past its expiry.
    fn sweep(&mut self, now: Duration) {
        let expired: Vec<u64> = self
            .instances
            .iter()
            .filter(|(_, i)| self.expired(i, now))
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            self.end(id, Ending::evicted("the page sat idle past its expiry"));
        }
    }
}

/// Applies an events request's body: what was kept for this answer goes first, then the
/// call with the body's records. A resync among them, or a client that misses something (`taken`:
/// how many outputs it has since the request before), is answered with a snapshot and every
/// request still waiting.
fn apply_body(
    i: &mut Instance,
    body: &[u8],
    taken: Option<u64>,
    limits: &PageLimits,
    now: Duration,
) -> Result<(), Ending> {
    let records =
        decode_input(body).map_err(|e| Ending::broken(format!("the events do not decode: {e}")))?;
    let mut resync = i.misses(taken);
    i.given = 0;
    for r in &records {
        match r {
            Input::Start(_) => {
                return Err(Ending::broken("an events request holds a start record"));
            }
            Input::Response(resp) => {
                i.outstanding.remove(&resp.request.get());
            }
            Input::Resync => resync = true,
            Input::Events(_) | Input::Unknown { .. } => {}
        }
    }
    if resync {
        // Everything but the resync, then the snapshot.
        let rest: Vec<Input> = records
            .into_iter()
            .filter(|r| !matches!(r, Input::Resync))
            .collect();
        i.kept = Kept::NOTHING;
        let out = i.run(&encode_input(&rest))?;
        // Its batch is covered by the snapshot; its requests go with it.
        let decoded = decode_output(&out, limits.max_requests_per_output)
            .map_err(|e| Ending::failed(format!("the page's output breaks the contract: {e}")))?;
        for r in decoded.requests {
            i.outstanding.insert(r.number.get(), r);
        }
        return i.resync(limits, now);
    }
    i.give_kept(limits, now)?;
    i.call(body, limits, now)
}

/// A new page token: 32 bytes of the operating system's randomness, as unpadded base64url.
fn new_token() -> Result<PageToken, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| format!("no randomness for a page token: {e}"))?;
    PageToken::parse(&rweb_protocol::base64::encode(&bytes))
        .ok_or_else(|| "a page token out of its alphabet".to_owned())
}

// ---- the events exchange ----------------------------------------------------------------------

/// The request's `Host`, lowercased: the site an instance is bound to. `None` for a request that
/// has none, or two.
pub(crate) fn site_of(req: &Parts) -> Option<String> {
    let host = match crate::http::header_str(req, "host") {
        Ok(Some(host)) => host,
        Ok(None) => req.uri.authority()?.as_str(),
        Err(()) => return None,
    };
    Some(host.to_ascii_lowercase())
}

/// The origin of `req`, if it comes from a page of its own site: an `Origin` naming the
/// request's `Host` ([`names_host`]), and no `Sec-Fetch-Site` but `same-origin`.
fn same_origin(req: &Parts, site: &str) -> Option<String> {
    let fetch_site = crate::http::header_str(req, "sec-fetch-site");
    if !matches!(fetch_site, Ok(None) | Ok(Some("same-origin"))) {
        return None;
    }
    match crate::http::header_str(req, "origin") {
        Ok(Some(o)) if names_host(o, site) => Some(o.to_owned()),
        _ => None,
    }
}

/// Whether `origin` (an `Origin` header) names the host and port of `host` (the `Host` of the
/// same request, or the one a page was loaded from). Hosts compare without case; a port that either does not write is the default
/// of the origin's scheme. An opaque origin, or one of a scheme other than `http` and `https`,
/// names no host.
fn names_host(origin: &str, host: &str) -> bool {
    let Some((scheme, authority)) = origin.split_once("://") else {
        return false;
    };
    let default = if scheme.eq_ignore_ascii_case("https") {
        "443"
    } else if scheme.eq_ignore_ascii_case("http") {
        "80"
    } else {
        return false;
    };
    match (host_and_port(authority), host_and_port(host)) {
        (Some((a, a_port)), Some((b, b_port))) => {
            a.eq_ignore_ascii_case(b) && a_port.unwrap_or(default) == b_port.unwrap_or(default)
        }
        _ => false,
    }
}

/// The host and, if it is written, the port of `authority`: a name or an address (one of IPv6 in
/// brackets), then `:` and digits. `None` for anything else, such as a user or a path.
fn host_and_port(authority: &str) -> Option<(&str, Option<&str>)> {
    let end = if authority.starts_with('[') {
        authority.find(']')? + 1
    } else {
        authority.find(':').unwrap_or(authority.len())
    };
    let (host, port) = authority.split_at(end);
    let is_host = match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        Some(address) => {
            let ok = |b: u8| b.is_ascii_hexdigit() || b == b':' || b == b'.';
            !address.is_empty() && address.bytes().all(ok)
        }
        None => {
            let not = |b: u8| b.is_ascii_whitespace() || b"[]@/\\?#".contains(&b);
            !host.is_empty() && !host.bytes().any(not)
        }
    };
    if !is_host {
        return None;
    }
    if port.is_empty() {
        return Some((host, None));
    }
    let port = port.strip_prefix(':')?;
    let is_port = !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit());
    is_port.then_some((host, Some(port)))
}

fn refused() -> Response {
    crate::http::plain(
        StatusCode::from_u16(STATUS_REFUSED).unwrap_or(StatusCode::FORBIDDEN),
        "refused",
    )
}

fn unknown() -> Response {
    crate::http::plain(
        StatusCode::from_u16(STATUS_UNKNOWN_PAGE).unwrap_or(StatusCode::GONE),
        "this page is no longer live on the server; load it again",
    )
}

/// A `POST` of [`rweb_protocol::server_page::PAGE_PATH`]: events, a held request
/// ([`HEADER_WAIT`]), or a leave ([`HEADER_LEAVE`]). `pages` are `None` on a server that drives
/// none, whose checks are the same: it answers as one whose pages have all ended.
pub(crate) async fn exchange(
    pages: Option<&Pages>,
    limits: &PageLimits,
    req: &Parts,
    body: Body,
) -> Response {
    if req.method != axum::http::Method::POST {
        let mut res = crate::http::plain(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        crate::http::set(res.headers_mut(), "allow", "POST");
        return res;
    }
    // No token, another site, another origin: nothing.
    let Some(site) = site_of(req) else {
        return refused();
    };
    let token = match crate::http::header_str(req, HEADER_PAGE) {
        Ok(Some(t)) => match PageToken::parse(t) {
            Some(t) => t,
            None => return refused(),
        },
        _ => return refused(),
    };
    let Some(origin) = same_origin(req, &site) else {
        return refused();
    };
    match crate::http::header_str(req, HEADER_LEAVE) {
        Ok(None) => {}
        Ok(Some("1")) => {
            let (reply, rx) = oneshot::channel();
            let leave = Command::Leave {
                token,
                origin,
                reply,
            };
            return match Pages::ask(pages, leave, rx).await {
                EventsReply::Answer(_) => {
                    let mut res = Response::new(Body::empty());
                    *res.status_mut() = StatusCode::NO_CONTENT;
                    res
                }
                EventsReply::Refused => refused(),
                _ => unknown(),
            };
        }
        // Neither a leave nor events: taken for either, it would do what nobody asked.
        _ => return crate::http::plain(StatusCode::BAD_REQUEST, "X-Rweb-Leave is 1"),
    }
    if !matches!(crate::http::header_str(req, HEADER_WAIT), Ok(None)) {
        return held(pages, req, token, origin).await;
    }
    let seq = match crate::http::header_str(req, HEADER_SEQ) {
        Ok(Some(v)) => match parse_seq(v.trim()) {
            Some(n) => n,
            None => return crate::http::plain(StatusCode::BAD_REQUEST, "bad X-Rweb-Seq"),
        },
        _ => return crate::http::plain(StatusCode::BAD_REQUEST, "X-Rweb-Seq is required"),
    };
    let Ok(taken) = taken_of(req) else {
        return crate::http::plain(StatusCode::BAD_REQUEST, "bad X-Rweb-Taken");
    };
    let media = match crate::http::header_str(req, "content-type") {
        Ok(Some(v)) => v.split(';').next().unwrap_or("").trim(),
        _ => "",
    };
    if !media.eq_ignore_ascii_case(MEDIA_INPUT) {
        return crate::http::plain(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "an events request is application/x-rweb-input",
        );
    }
    let body = match axum::body::to_bytes(body, limits.max_body_bytes).await {
        Ok(b) => EventsBody::Whole(b),
        // What that means depends on its number: the table says.
        Err(e)
            if std::error::Error::source(&e)
                .is_some_and(|s| s.is::<http_body_util::LengthLimitError>()) =>
        {
            EventsBody::TooLarge
        }
        // Cut short: nothing of it is applied, and its retry carries the same number.
        Err(_) => {
            return crate::http::plain(StatusCode::BAD_REQUEST, "the body could not be read");
        }
    };
    let (reply, rx) = oneshot::channel();
    let events = Command::Events {
        token,
        seq,
        body,
        taken,
        origin,
        ctx: context_of(req),
        reply,
    };
    answer_response(Pages::ask(pages, events, rx).await)
}

/// A held request for the page `token` from `origin`, whose [`HEADER_WAIT`] is there: answered once
/// the page has drawn. It has no body, and none is read.
async fn held(pages: Option<&Pages>, req: &Parts, token: PageToken, origin: String) -> Response {
    let bad = |why| crate::http::plain(StatusCode::BAD_REQUEST, why);
    let wait = match crate::http::header_str(req, HEADER_WAIT) {
        Ok(Some(v)) => parse_seq(v.trim()),
        _ => None,
    };
    let Some(wait) = wait else {
        return bad("bad X-Rweb-Wait");
    };
    let Ok(Some(taken)) = taken_of(req) else {
        return bad("a held request says X-Rweb-Taken");
    };
    // Neither a held request nor events: taken for either, it would do what nobody asked.
    if !matches!(crate::http::header_str(req, HEADER_SEQ), Ok(None)) {
        return bad("a held request has no X-Rweb-Seq");
    }
    let (reply, rx) = oneshot::channel();
    let hold = Command::Hold {
        token,
        wait,
        taken,
        origin,
        ctx: context_of(req),
        reply,
    };
    answer_response(Pages::ask(pages, hold, rx).await)
}

/// The value of [`HEADER_TAKEN`], if the request has one.
fn taken_of(req: &Parts) -> Result<Option<u64>, ()> {
    match crate::http::header_str(req, HEADER_TAKEN)? {
        Some(v) => parse_taken(v.trim()).map(Some).ok_or(()),
        None => Ok(None),
    }
}

/// What the page's code sees of the request: not the token, which names the instance to its client
/// only.
fn context_of(req: &Parts) -> Arc<RequestContext> {
    let headers: Vec<(String, String)> = req
        .headers
        .iter()
        .filter(|(n, _)| n.as_str() != HEADER_PAGE)
        .filter_map(|(n, v)| Some((n.as_str().to_owned(), v.to_str().ok()?.to_owned())))
        .collect();
    Arc::new(RequestContext::new(
        headers.iter().map(|(n, v)| (n.as_str(), v.as_str())),
    ))
}

fn answer_response(reply: EventsReply) -> Response {
    match reply {
        EventsReply::Unknown => unknown(),
        EventsReply::Refused => refused(),
        EventsReply::Old => crate::http::plain(
            StatusCode::from_u16(STATUS_OLD_SEQ).unwrap_or(StatusCode::CONFLICT),
            "an older events request",
        ),
        EventsReply::Answer(rx) => {
            let mut res = Response::new(Body::new(AnswerBody { rx }));
            crate::http::set(res.headers_mut(), "content-type", MEDIA_OUTPUT);
            crate::http::set(res.headers_mut(), "cache-control", "no-store");
            res
        }
    }
}

/// An answer's body: its records as the instance makes them. Dropping it (the client went
/// away) tells the instance the answer was lost.
struct AnswerBody {
    rx: mpsc::UnboundedReceiver<Bytes>,
}

impl http_body::Body for AnswerBody {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
        self.rx
            .poll_recv(cx)
            .map(|b| b.map(|b| Ok(http_body::Frame::data(b))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sequence_number_is_applied_once_and_never_skipped() {
        assert_eq!(seq_verdict(0, 1), SeqVerdict::Next);
        assert_eq!(seq_verdict(0, 0), SeqVerdict::Ahead);
        assert_eq!(seq_verdict(0, 2), SeqVerdict::Ahead);
        assert_eq!(seq_verdict(4, 5), SeqVerdict::Next);
        assert_eq!(seq_verdict(4, 4), SeqVerdict::Retry);
        assert_eq!(seq_verdict(4, 3), SeqVerdict::Old);
        assert_eq!(seq_verdict(4, 7), SeqVerdict::Ahead);
    }

    #[test]
    fn an_origin_names_its_host_with_ports_by_their_defaults() {
        for (origin, host) in [
            ("http://shop.test", "shop.test"),
            ("http://shop.test", "shop.test:80"),
            ("http://shop.test:80", "shop.test"),
            ("https://shop.test:443", "shop.test"),
            ("https://Shop.Test", "shop.TEST:443"),
            ("HTTP://shop.test", "shop.test"),
            ("http://127.0.0.1:8080", "127.0.0.1:8080"),
            ("http://[::1]:8080", "[::1]:8080"),
            ("http://[::1]", "[::1]:80"),
        ] {
            assert!(names_host(origin, host), "{origin} {host}");
        }
        for (origin, host) in [
            ("null", "shop.test"),
            ("", ""),
            ("http://", ""),
            ("shop.test", "shop.test"),
            ("https://shop.test", "shop.test:80"),
            ("http://shop.test:443", "shop.test"),
            ("http://shop.test:8080", "shop.test"),
            ("http://shop.test", "shop.test:8080"),
            ("http://shop.test.evil.test", "shop.test"),
            ("http://evil.test/shop.test", "shop.test"),
            ("http://shop.test@evil.test", "evil.test"),
            ("http://shop.test/", "shop.test"),
            ("ftp://shop.test", "shop.test"),
            ("http://shop.test, http://evil.test", "shop.test"),
            ("http://shop.test", "shop.test, evil.test"),
            ("http://shop.test:", "shop.test"),
            ("http://shop.test:80:80", "shop.test"),
            ("http://[::1", "[::1"),
            ("http://[]", "[]"),
            ("http://::1", "::1"),
        ] {
            assert!(!names_host(origin, host), "{origin} {host}");
        }
    }

    #[test]
    fn a_manual_clock_wakes_its_sleepers_only_when_moved_past_them() {
        let clock = ManualClock::new();
        let mut sleep = clock.sleep_until(Duration::from_secs(2));
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        assert!(sleep.as_mut().poll(&mut cx).is_pending());
        clock.advance(Duration::from_secs(1));
        assert!(sleep.as_mut().poll(&mut cx).is_pending());
        clock.advance(Duration::from_secs(1));
        assert!(sleep.as_mut().poll(&mut cx).is_ready());
        assert_eq!(clock.now(), Duration::from_secs(2));
    }

    #[test]
    fn tokens_are_new_each_time_and_of_the_protocol_s_alphabet() {
        let (a, b) = (new_token().unwrap(), new_token().unwrap());
        assert_ne!(a, b);
        assert_eq!(a.as_str().len(), 43);
    }
}
