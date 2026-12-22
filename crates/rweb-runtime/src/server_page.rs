//! Pages driven by their server: an interactive page whose logic stays on its server
//! (`docs/PROTOCOL.md`, "Server-driven pages"). Its stream brought the page's first frame and
//! a token naming the page's instance on the server, and no module.
//!
//! Such a page is a guest page whose instance is remote ([`Runtime::open_server_page`]): the
//! same driver, the same checks of everything it outputs (the view reader, the limits, the
//! grants), the same requests carried out for it, the same failure and notice shapes. Only the
//! instance differs: its start call gives back the server's first frame, and each later call
//! is one events request, `POST`ed to [`PAGE_PATH`] with the page's input records, whose
//! answer is read record by record, each output handed to the driver as it arrives
//! ([`rweb_host::guest::GuestInstance::more`]).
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
//! # Leaving
//!
//! When the page goes while its server still has it, a leave (`POST` with
//! [`HEADER_LEAVE`]) is queued for the embedder to send ([`Runtime::take_departures`]): best
//! effort, never waited for.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::task::Poll;

use rweb_protocol::cookie::SiteContext;
use rweb_protocol::server_page::{
    HEADER_LEAVE, HEADER_PAGE, HEADER_SEQ, MAX_SEQ, MEDIA_INPUT, MEDIA_OUTPUT, PAGE_PATH,
    PageToken, STATUS_REFUSED, STATUS_UNKNOWN_PAGE,
};
use rweb_view::BatchKind;
use rweb_view::guest::answer::{AnswerLimits, AnswerReader, AnswerRecord, ended};
use rweb_view::guest::{Output, decode_logs, decode_output, encode_log};

use crate::Runtime;
use crate::context::TabContext;
use crate::guest::{
    CallFailed, CallOutput, Export, GuestInstance, GuestModule, GuestPage, GuestPageInfo,
    InstanceLimits, StopReason,
};
use crate::transport::{Body, Credentials, LocalFuture, Method, Request, next_chunk};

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

/// The most leaves queued for the embedder ([`Runtime::take_departures`]); older ones go.
pub const MAX_DEPARTURES: usize = 16;

/// A timer the embedder gives the runtime ([`Runtime::set_timer`]): a future that resolves
/// after the duration. Without one, an answer is bounded only by the fetcher's own timeouts.
pub type Timer = Rc<dyn Fn(std::time::Duration) -> LocalFuture<()>>;

impl Runtime {
    /// A page of `origin` driven by its server, in a context of its own: a guest page
    /// ([`GuestPage`]) whose instance is the page's instance on its server, started from
    /// `start` (see the module documentation). Nothing is sent until it is settled and has
    /// input.
    pub fn open_server_page(
        &self,
        origin: &str,
        info: GuestPageInfo,
        start: ServerPageStart,
    ) -> Result<GuestPage, crate::BadOrigin> {
        let ctx = self.new_context(origin)?;
        let remote = Rc::new(Remote {
            ctx: ctx.clone(),
            token: start.token,
            frame: RefCell::new(Some(start.frame)),
            busy_at_start: start.busy,
            exchange: RefCell::new(Exchange::Idle),
            seq: Cell::new(0),
            highest: Cell::new(0),
            pending: Cell::new(false),
            instantiated: Cell::new(false),
            live: Cell::new(true),
        });
        Ok(GuestPage::compiled(
            ctx,
            Rc::new(ServerModule(remote)),
            info,
        ))
    }

    /// Sets the embedder's timer: answers of pages driven by their server are bounded by
    /// [`crate::RuntimeLimits::server_answer_time`] with it, from the next request on.
    pub fn set_timer(&self, timer: Timer) {
        *self.shared.timer.borrow_mut() = Some(timer);
    }

    /// The leaves of pages driven by their server that went while their server still had
    /// them, for the embedder to send (best effort; at most [`MAX_DEPARTURES`] wait).
    pub fn take_departures(&self) -> Vec<LocalFuture<()>> {
        std::mem::take(&mut *self.shared.departures.borrow_mut())
    }
}

/// Where a page's exchange with its server is: the one representation, moved by
/// [`Remote::set`] only.
enum Exchange {
    /// No request is in flight.
    Idle,
    /// An events request's answer is being read.
    Answering(Box<Answering>),
    /// Over for good, for this reason: the instance is never called again.
    Over(StopReason),
}

/// An answer being read.
struct Answering {
    /// The request's number.
    seq: u64,
    /// Its body, kept for a retry.
    input: Vec<u8>,
    /// Whether this is the retry.
    retried: bool,
    body: Body,
    reader: AnswerReader,
    /// Resolves when the answer ran past its time bound.
    deadline: Option<LocalFuture<()>>,
    /// Bytes sent and received, for the transfer log.
    up: usize,
    down: usize,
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
        if let Some(d) = deadline.as_mut()
            && d.as_mut().poll(cx).is_ready()
        {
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
    ctx: Rc<TabContext>,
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
            if matches!(
                r,
                StopReason::ServerGone | StopReason::ServerEnded(_) | StopReason::ServerRefused(_)
            ) {
                self.live.set(false);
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

    fn over_reason(&self) -> Option<StopReason> {
        match &*self.exchange.borrow() {
            Exchange::Over(r) => Some(r.clone()),
            _ => None,
        }
    }

    fn url(&self) -> String {
        format!("{}{PAGE_PATH}", self.ctx.origin)
    }

    fn limits(&self) -> AnswerLimits {
        let guest = self.ctx.shared.limits.guest;
        AnswerLimits {
            max_record_bytes: guest.max_output_bytes,
            max_outputs: self.ctx.shared.limits.max_answer_outputs,
        }
    }

    /// Sends events request `seq` with `input`; on success, its answer is being read.
    async fn send(self: &Rc<Self>, seq: u64, input: Vec<u8>, retried: bool) -> Result<(), Broken> {
        let url = self.url();
        let stats = &self.ctx.stats;
        stats.add_request(&url);
        let up = input.len();
        let request = Request {
            method: Method::Post,
            url,
            headers: vec![
                ("content-type".into(), MEDIA_INPUT.into()),
                ("origin".into(), self.ctx.origin.clone()),
                (HEADER_PAGE.into(), self.token.as_str().to_owned()),
                (HEADER_SEQ.into(), seq.to_string()),
            ],
            body: input.clone(),
            credentials: Credentials::Include(SiteContext::SameSite),
            // A retry is the page's own, with the same number: never repeated by the fetcher.
            idempotent: false,
        };
        // The bound covers the whole answer, from its sending on: one whose head never comes
        // is as lost as one that never ends.
        let mut deadline = self
            .ctx
            .shared
            .timer
            .borrow()
            .as_ref()
            .map(|t| t(self.ctx.shared.limits.server_answer_time));
        let response = bounded(self.ctx.shared.fetcher.fetch(request), &mut deadline)
            .await
            .map_err(|PastBound| Broken::Lost(PAST_BOUND.into()))?
            .map_err(|e| Broken::Lost(e.0))?;
        stats.add_answer(&response);
        match response.status {
            200 => {}
            STATUS_UNKNOWN_PAGE => return Err(Broken::Over(StopReason::ServerGone)),
            STATUS_REFUSED => {
                return Err(Broken::Over(StopReason::ServerRefused(
                    "it refused this page's request".into(),
                )));
            }
            s if s >= 500 => return Err(Broken::Lost(format!("it answered {s}"))),
            s => {
                return Err(Broken::Over(StopReason::ServerSilent(format!(
                    "it answered {s}"
                ))));
            }
        }
        let media = response.header("content-type").map(|v| {
            v.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        });
        if media.as_deref() != Some(MEDIA_OUTPUT) {
            return Err(Broken::Over(StopReason::ServerSilent(
                "its answer is not an events answer".into(),
            )));
        }
        self.set(Exchange::Answering(Box::new(Answering {
            seq,
            input,
            retried,
            body: response.body,
            reader: AnswerReader::new(self.limits()),
            deadline,
            up,
            down: 0,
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
        self.seq.set(seq);
        self.pending.set(false);
        if let Err(broken) = self.send(seq, input.clone(), false).await {
            self.broken(seq, input, false, broken).await?;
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
        retried: bool,
        broken: Broken,
    ) -> Result<(), CallFailed> {
        let why = match broken {
            Broken::Lost(_) if !retried => match self.send(seq, input, true).await {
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
                    return Some(Ok(CallOutput {
                        code: 0,
                        output: self.unseen(bytes),
                    }));
                }
                Ok(Some(AnswerRecord::End { busy })) => {
                    self.ctx.stats.add_exchange(a.up, a.down);
                    self.set(Exchange::Idle);
                    self.pending.set(busy);
                    return None;
                }
                Ok(Some(AnswerRecord::Ended { kind, message })) => {
                    self.ctx.stats.add_exchange(a.up, a.down);
                    let reason = match kind {
                        ended::REFUSED => StopReason::ServerRefused(message),
                        _ => StopReason::ServerEnded(message),
                    };
                    self.set(Exchange::Over(reason.clone()));
                    return Some(Err(reason.into()));
                }
                Ok(None) => {}
                Err(e) => {
                    let reason = StopReason::MalformedOutput(format!("the page's answer: {e}"));
                    self.set(Exchange::Over(reason.clone()));
                    return Some(Err(reason.into()));
                }
            }
            // More bytes, or the time bound.
            let chunk = bounded(next_chunk(&mut a.body), &mut a.deadline).await;
            let lost = match chunk {
                Ok(Some(Ok(bytes))) => {
                    a.down += bytes.len();
                    self.ctx.stats.add_body_bytes(bytes.len());
                    if let Err(e) = a.reader.feed(&bytes) {
                        let reason = StopReason::MalformedOutput(format!("the page's answer: {e}"));
                        self.set(Exchange::Over(reason.clone()));
                        return Some(Err(reason.into()));
                    }
                    self.set(Exchange::Answering(a));
                    continue;
                }
                Ok(Some(Err(e))) => e.0,
                Ok(None) => "its answer was cut short".to_owned(),
                Err(PastBound) => PAST_BOUND.to_owned(),
            };
            let (seq, input, retried) = (a.seq, std::mem::take(&mut a.input), a.retried);
            drop(a);
            if let Err(failed) = self.broken(seq, input, retried, Broken::Lost(lost)).await {
                return Some(Err(failed));
            }
        }
    }

    /// `out` without the requests the client saw already (a retry's answer sends again every
    /// request still waiting); the highest number seen moves on.
    fn unseen(&self, out: Vec<u8>) -> Vec<u8> {
        let max = self.ctx.shared.limits.guest.max_requests_per_call;
        // What does not decode is the driver's to refuse.
        let Ok(decoded) = decode_output(&out, max) else {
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
    fn departure(&self) -> Option<LocalFuture<()>> {
        if !self.live.get() || !self.instantiated.get() {
            return None;
        }
        self.live.set(false);
        let fetcher = self.ctx.shared.fetcher.clone();
        let stats = self.ctx.stats.clone();
        let url = self.url();
        let request = Request {
            method: Method::Post,
            url: url.clone(),
            headers: vec![
                ("origin".into(), self.ctx.origin.clone()),
                (HEADER_PAGE.into(), self.token.as_str().to_owned()),
                (HEADER_LEAVE.into(), "1".into()),
            ],
            body: Vec::new(),
            credentials: Credentials::Include(SiteContext::SameSite),
            idempotent: false,
        };
        Some(Box::pin(async move {
            stats.add_request(&url);
            if let Ok(response) = fetcher.fetch(request).await {
                stats.add_answer(&response);
            }
        }))
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        if let Some(leave) = self.departure() {
            let mut queue = self.ctx.shared.departures.borrow_mut();
            if queue.len() >= MAX_DEPARTURES {
                drop(queue.remove(0));
            }
            queue.push(leave);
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

    /// The largest events request every server takes.
    fn max_input_bytes(&self) -> usize {
        rweb_view::Limits::DEFAULT.max_events_bytes()
    }
}
