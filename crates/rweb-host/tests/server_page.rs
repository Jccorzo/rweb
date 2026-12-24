//! The rules of a page driven by its server ([`rweb_host::server_page`]), with nothing under
//! them: a scripted link in place of a network, and the guest driver above. A counter whose
//! logic is the test's stands for the page: node 3 is its button, node 5 the number it shows.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::num::NonZeroU32;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use rweb_host::guest::{
    Begun, GuestDriver, GuestHost, GuestLimits, GuestModule, GuestPageInfo, GuestSetup, GuestState,
    StopReason, TURN_BYTES,
};
use rweb_host::server_page::{
    ANSWER_TIME, AnswerBody, LONGEST_PAUSE, Opened, RemotePage, ServerAnswer, ServerLink,
    ServerPageLimits, ServerPageStart, ServerRequest, open, remote_module, stream_headers,
};
use rweb_host::{LocalFuture, PageId};
use rweb_protocol::caps::CapabilityMask;
use rweb_protocol::frame::{Compressed, Frame, FrameEncoder, StreamFlags};
use rweb_protocol::http::{HEADER_GUESTS, HEADER_MODE, MEDIA_FRAME, Payloads, asked_level};
use rweb_protocol::payload::{
    GuestBytes, GuestModule as Announced, RouteHeader, ServerError, ServerPage,
};
use rweb_protocol::server_page::{
    HEADER_LEAVE, HEADER_PAGE, HEADER_SEQ, HEADER_TAKEN, HEADER_WAIT, MAX_REQUEST_EVENTS,
    MEDIA_INPUT, MEDIA_OUTPUT, PAGE_PATH, PageToken, STATUS_OLD_SEQ, STATUS_REFUSED,
    STATUS_UNKNOWN_PAGE,
};
use rweb_protocol::{Capability, FrameLimits};
use rweb_view::guest::answer::{AnswerRecord, ended};
use rweb_view::guest::{Command, Input, Logs, Output, Request, Response, decode_input};
use rweb_view::vocab::Outcome;
use rweb_view::{
    Action, BatchKind, ControlValue, Controls, Event, Limits, NodeId, RowRange, Tree,
    decode_events, encode, encode_events, parse_ops,
};

const TOKEN: &str = "a-token-of-the-test";
const QUIET: AnswerRecord = AnswerRecord::End { busy: false };
const BUSY: AnswerRecord = AnswerRecord::End { busy: true };

// ---- the link -------------------------------------------------------------------------------

/// What a test feeds an answer's body with, and whether its reader is still there.
#[derive(Clone, Default)]
struct Pipe(Rc<RefCell<Fed>>);

#[derive(Default)]
struct Fed {
    chunks: VecDeque<Result<Vec<u8>, String>>,
    closed: bool,
    dropped: bool,
}

impl Pipe {
    fn push(&self, bytes: &[u8]) {
        self.0.borrow_mut().chunks.push_back(Ok(bytes.to_vec()));
    }

    fn fail(&self) {
        let failed = Err("the connection failed".to_owned());
        self.0.borrow_mut().chunks.push_back(failed);
    }

    fn close(&self) {
        self.0.borrow_mut().closed = true;
    }

    /// Whether whoever read it let go of it.
    fn dropped(&self) -> bool {
        self.0.borrow().dropped
    }
}

struct Piped(Pipe);

impl AnswerBody for Piped {
    fn poll_next(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<Vec<u8>, String>>> {
        let mut fed = self.0.0.borrow_mut();
        match fed.chunks.pop_front() {
            Some(chunk) => Poll::Ready(Some(chunk)),
            None if fed.closed => Poll::Ready(None),
            None => Poll::Pending,
        }
    }
}

impl Drop for Piped {
    fn drop(&mut self) {
        self.0.0.borrow_mut().dropped = true;
    }
}

/// How the scripted link answers the next request.
enum Script {
    /// This status and media type, and what the pipe is fed.
    Answer(u16, Option<&'static str>, Pipe),
    /// The request does not complete.
    Fails,
    /// Its answer never begins.
    Never,
}

/// A link that answers from a script, and notes what it carried. Its timers never fire until
/// the test says so.
#[derive(Default)]
struct Link {
    script: RefCell<VecDeque<Script>>,
    sent: RefCell<Vec<ServerRequest>>,
    left: RefCell<Vec<ServerRequest>>,
    exchanges: RefCell<Vec<(usize, usize)>>,
    /// The timers handed out: each how long, and whether it passed.
    timers: RefCell<Vec<(Duration, Rc<Cell<bool>>)>>,
}

impl ServerLink for Link {
    fn send(&self, request: ServerRequest) -> LocalFuture<Result<ServerAnswer, String>> {
        self.sent.borrow_mut().push(request);
        let next = self.script.borrow_mut().pop_front();
        match next {
            Some(Script::Answer(status, media, pipe)) => {
                Box::pin(std::future::ready(Ok(ServerAnswer {
                    status,
                    content_type: media.map(str::to_owned),
                    body: Box::new(Piped(pipe)),
                })))
            }
            Some(Script::Fails) => {
                Box::pin(std::future::ready(Err("the connection failed".into())))
            }
            Some(Script::Never) => Box::pin(std::future::pending()),
            None => panic!("a request the test did not expect"),
        }
    }

    fn after(&self, time: Duration) -> Option<LocalFuture<()>> {
        let passed = Rc::new(Cell::new(false));
        self.timers.borrow_mut().push((time, passed.clone()));
        Some(Box::pin(std::future::poll_fn(move |_| {
            if passed.get() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })))
    }

    fn leave(&self, request: ServerRequest) {
        self.left.borrow_mut().push(request);
    }

    fn exchanged(&self, up: usize, down: usize) {
        self.exchanges.borrow_mut().push((up, down));
    }
}

/// The page's work, as its embedder drives it.
type Work = LocalFuture<()>;

fn poll_once(work: &mut Work) -> Option<()> {
    match work.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(()) => Some(()),
        Poll::Pending => None,
    }
}

/// Polls `work` for as long as it only lets the thread go, asking to go on: until it is done, or
/// waits for something.
fn poll_on(work: &mut Work) -> Option<()> {
    loop {
        match poll_turn(work) {
            Turn::Over => return Some(()),
            Turn::GoesOn => {}
            Turn::Waits => return None,
        }
    }
}

/// How one poll of a page's work ended.
#[derive(Debug, PartialEq, Eq)]
enum Turn {
    Over,
    /// It let the thread go, and asked to go on.
    GoesOn,
    Waits,
}

fn poll_turn(work: &mut Work) -> Turn {
    let woken = Arc::new(Woken::default());
    let waker = Waker::from(woken.clone());
    match work.as_mut().poll(&mut Context::from_waker(&waker)) {
        Poll::Ready(()) => Turn::Over,
        Poll::Pending if woken.0.load(Ordering::SeqCst) => Turn::GoesOn,
        Poll::Pending => Turn::Waits,
    }
}

/// Drives `work`, which has all it waits for, to its end.
fn run(work: impl Future<Output = ()>) {
    let mut work: Pin<Box<_>> = Box::pin(work);
    loop {
        let woken = Arc::new(Woken::default());
        let waker = Waker::from(woken.clone());
        if work
            .as_mut()
            .poll(&mut Context::from_waker(&waker))
            .is_ready()
        {
            return;
        }
        assert!(woken.0.load(Ordering::SeqCst), "it waits for something");
    }
}

// ---- the page -------------------------------------------------------------------------------

/// The page's host: notes the requests it was asked to carry out, and answers each at once, but
/// those up to number `later` when it is asked for the answer. Each answer has `bytes`.
#[derive(Default)]
struct Host {
    asked: RefCell<Vec<u32>>,
    bytes: Cell<usize>,
    later: Cell<u32>,
}

impl GuestHost for Host {
    fn begin(&self, request: Request) -> Begun {
        self.asked.borrow_mut().push(request.number.get());
        let body = vec![0; self.bytes.get()];
        let answer = Response::new(request.number, Outcome::Ok, body);
        if request.number.get() <= self.later.get() {
            Begun::Later(Box::pin(std::future::ready(answer)))
        } else {
            Begun::Now(answer)
        }
    }

    fn log(&self, _: Logs) {}
}

fn node(n: u32) -> NodeId {
    NodeId::new(n).unwrap()
}

fn ops(text: &str) -> Vec<u8> {
    encode(&parse_ops(text).unwrap())
}

/// The whole page, showing `n`.
fn snapshot(n: u32) -> Vec<u8> {
    ops(&format!(
        "create 1 box\ncreate 3 box\nset 3 clickable=true\ninsert 1 0 3\ncreate 5 text\n\
         text 5 \"{n}\"\ninsert 1 1 5\nroot 1"
    ))
}

fn output(batch: (BatchKind, Vec<u8>), requests: Vec<Request>) -> AnswerRecord {
    let output = Output {
        batch: Some(batch),
        requests,
    };
    AnswerRecord::Output(output.encode())
}

/// The output that shows `n` in place of what the page showed.
fn patch(n: u32) -> AnswerRecord {
    let batch = (BatchKind::Patch, ops(&format!("text 5 \"{n}\"")));
    output(batch, Vec::new())
}

/// The output that shows the whole page, with `n`.
fn whole(n: u32) -> AnswerRecord {
    output((BatchKind::Snapshot, snapshot(n)), Vec::new())
}

fn bytes_of(records: &[AnswerRecord]) -> Vec<u8> {
    let mut out = Vec::new();
    for r in records {
        r.encode(&mut out);
    }
    out
}

/// What the page's stream brought.
fn page_start(busy: bool) -> ServerPageStart {
    ServerPageStart {
        token: PageToken::parse(TOKEN).unwrap(),
        frame: snapshot(0),
        busy,
    }
}

/// An open page and its link.
struct Live {
    link: Rc<Link>,
    host: Rc<Host>,
    driver: Rc<GuestDriver>,
}

impl Live {
    fn open() -> Self {
        Self::with(false, ServerPageLimits::of(&GuestLimits::DEFAULT))
    }

    /// Started: it shows 0. `busy` is what its stream said of its work.
    fn with(busy: bool, limits: ServerPageLimits) -> Self {
        let live = Self::unstarted(busy, limits);
        run(live.driver.start());
        assert_eq!(live.driver.state(), GuestState::Idle);
        assert_eq!(live.shown(), "0");
        live
    }

    fn unstarted(busy: bool, limits: ServerPageLimits) -> Self {
        let link = Rc::new(Link::default());
        let module = remote_module(link.clone(), page_start(busy), limits);
        Self::driving(link, module)
    }

    /// Started, and held beside the driver as an embedder that says when it leaves holds it.
    fn held() -> (Self, RemotePage) {
        let link = Rc::new(Link::default());
        let limits = ServerPageLimits::of(&GuestLimits::DEFAULT);
        let page = RemotePage::new(link.clone(), page_start(false), limits);
        let live = Self::driving(link, page.module());
        run(live.driver.start());
        assert_eq!(live.shown(), "0");
        (live, page)
    }

    fn driving(link: Rc<Link>, module: Rc<dyn GuestModule>) -> Self {
        let host = Rc::new(Host::default());
        let setup = GuestSetup {
            page: PageId(1),
            origin: "http://site.test".into(),
            info: GuestPageInfo::default(),
            granted: vec![Capability::OriginKvStore],
            limits: GuestLimits::DEFAULT,
            max_input_bytes: 1 << 20,
        };
        let driver = Rc::new(GuestDriver::compiled(module, setup, host.clone()));
        Self { link, host, driver }
    }

    fn script(&self, next: Script) {
        self.link.script.borrow_mut().push_back(next);
    }

    /// The next request is answered with what the returned pipe is fed.
    fn answer(&self) -> Pipe {
        let pipe = Pipe::default();
        self.script(Script::Answer(200, Some(MEDIA_OUTPUT), pipe.clone()));
        pipe
    }

    /// The next request is answered with `records`, whole.
    fn answer_with(&self, records: &[AnswerRecord]) {
        let pipe = self.answer();
        pipe.push(&bytes_of(records));
        pipe.close();
    }

    fn click(&self) {
        assert!(self.driver.click(node(3)));
    }

    fn settle(&self) -> Work {
        let driver = self.driver.clone();
        Box::pin(async move { driver.settle().await })
    }

    fn click_and_settle(&self) {
        self.click();
        run(self.driver.settle());
    }

    fn shown(&self) -> String {
        let tree = self.driver.tree();
        tree.get(node(5)).unwrap().text().unwrap().to_owned()
    }

    fn sent(&self) -> Vec<ServerRequest> {
        self.link.sent.borrow().clone()
    }

    /// The numbers of the requests sent, in order.
    fn numbers(&self) -> Vec<String> {
        let sent = self.sent();
        sent.iter().filter_map(|r| header(r, HEADER_SEQ)).collect()
    }

    fn stopped(&self) -> StopReason {
        match self.driver.state() {
            GuestState::Stopped(r) => r,
            other => panic!("not stopped: {other:?}"),
        }
    }

    /// The timer of the last request passes.
    fn time_passes(&self) {
        self.link.timers.borrow().last().unwrap().1.set(true);
    }
}

fn header(r: &ServerRequest, name: &str) -> Option<String> {
    let found = r.headers.iter().find(|(n, _)| n == name)?;
    Some(found.1.clone())
}

/// How many event records a request's body holds.
fn events_in(r: &ServerRequest) -> usize {
    let input = decode_input(&r.body).unwrap();
    let events = input.iter().filter(|i| matches!(i, Input::Events(_)));
    events.count()
}

// ---- opening --------------------------------------------------------------------------------

const ROUTE: &str = "/counters/{id}";

fn route() -> Frame {
    Frame::RouteHeader(RouteHeader {
        target: ROUTE.into(),
        capabilities: CapabilityMask::from_iter([Capability::OriginKvStore]),
    })
}

fn first_frame() -> Frame {
    Frame::FirstFramePlain(snapshot(0))
}

/// What a server that knows no plain frames sends in its place: nobody here reads it.
fn compressed_frame() -> Frame {
    Frame::FirstFrame(Compressed {
        uncompressed_len: 100,
        bytes: vec![0x28, 0xb5, 0x2f, 0xfd],
    })
}

fn names_the_page(busy: bool) -> Frame {
    let token = PageToken::parse(TOKEN).unwrap();
    Frame::ServerPage(ServerPage { token, busy })
}

fn fails(status: u16) -> Frame {
    let message = "why".into();
    Frame::ServerError(ServerError { status, message })
}

fn stream(frames: &[Frame]) -> Vec<u8> {
    let mut encoder = FrameEncoder::new(StreamFlags::NONE);
    for f in frames {
        encoder.push(f).unwrap();
    }
    encoder.take_bytes()
}

/// Opens a page from an answer with `status`, `media` and what `pipe` is fed, all of it in.
fn opened(status: u16, media: Option<&str>, pipe: &Pipe) -> Result<Opened, StopReason> {
    let link = Link::default();
    let page = opened_from(&link, status, media, pipe);
    assert!(link.left.borrow().is_empty(), "it leaves a page unread");
    page
}

/// The same, over `link`.
fn opened_from(
    link: &Link,
    status: u16,
    media: Option<&str>,
    pipe: &Pipe,
) -> Result<Opened, StopReason> {
    opened_with(
        link,
        Ok(ServerAnswer {
            status,
            content_type: media.map(str::to_owned),
            body: Box::new(Piped(pipe.clone())),
        }),
    )
}

fn opened_with(link: &Link, answer: Result<ServerAnswer, String>) -> Result<Opened, StopReason> {
    let answer = std::future::ready(answer);
    let mut found = None;
    run(async { found = Some(open(link, answer, None, &FrameLimits::DEFAULT).await) });
    found.unwrap()
}

#[test]
fn a_page_opens_from_its_stream_as_the_bytes_come() {
    let headers = stream_headers();
    let named = |n: &str| headers.iter().find(|(k, _)| k == n).map(|(_, v)| v.clone());
    let accept = named("accept");
    assert_eq!(
        accept.as_deref(),
        Some("application/x-rweb-frame;frames=plain;level=7")
    );
    assert_eq!(Payloads::asked(accept.as_deref()), Payloads::Plain);
    let level = Some(rweb_view::vocab::LEVEL);
    assert_eq!(asked_level(accept.as_deref()), level, "what it reads");
    assert_eq!(named(HEADER_MODE).as_deref(), Some("full"));
    assert_eq!(named(HEADER_GUESTS), None, "it runs no module");
    for busy in [false, true] {
        let bytes = stream(&[route(), first_frame(), names_the_page(busy)]);
        // Byte by byte, and nothing after the frame that names the page is waited for.
        let pipe = Pipe::default();
        for b in &bytes {
            pipe.push(&[*b]);
        }
        let page = opened(200, Some(MEDIA_FRAME), &pipe).unwrap();
        assert_eq!(page.route, ROUTE);
        assert!(page.capabilities.contains(Capability::OriginKvStore));
        assert_eq!(page.start, page_start(busy));
        assert!(pipe.dropped(), "the rest of the stream is not wanted");
    }
}

#[test]
fn a_stream_that_is_not_such_a_page_s_opens_nothing() {
    let announced = Frame::GuestModule(Announced {
        module: [7; 32],
        size: 10,
        contract: 1,
        level: 1,
        bytes: GuestBytes::Address,
    });
    let whole = stream(&[route(), first_frame(), names_the_page(false)]);
    let mut other_major = whole.clone();
    other_major[4] += 1;
    let mut huge = stream(&[route()]);
    huge.extend([0x44, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
    #[derive(Debug, PartialEq)]
    enum Why {
        Refused,
        Ended,
        Silent,
        Malformed,
    }
    let of = |r: StopReason| match r {
        StopReason::ServerRefused(_) => Why::Refused,
        StopReason::ServerEnded(_) => Why::Ended,
        StopReason::ServerSilent(_) => Why::Silent,
        StopReason::MalformedOutput(_) => Why::Malformed,
        other => panic!("{other:?}"),
    };
    let ok = Some(MEDIA_FRAME);
    for (what, status, media, bytes, why) in [
        ("no such page", 404, ok, stream(&[fails(404)]), Why::Silent),
        ("a server that failed", 503, ok, whole.clone(), Why::Silent),
        ("a refusal", STATUS_REFUSED, None, vec![], Why::Refused),
        ("HTML", 200, Some("text/html"), whole.clone(), Why::Silent),
        ("no media type", 200, None, whole.clone(), Why::Silent),
        (
            "a loader that failed",
            200,
            ok,
            stream(&[route(), fails(500)]),
            Why::Ended,
        ),
        (
            "a loader that refused",
            200,
            ok,
            stream(&[route(), fails(403)]),
            Why::Refused,
        ),
        (
            "a page a guest runs",
            200,
            ok,
            stream(&[announced, route()]),
            Why::Silent,
        ),
        (
            "a page nothing runs",
            200,
            ok,
            stream(&[route(), first_frame()]),
            Why::Silent,
        ),
        ("nothing", 200, ok, vec![], Why::Malformed),
        ("not frames", 200, ok, vec![b'<'; 64], Why::Malformed),
        ("another major", 200, ok, other_major, Why::Malformed),
        (
            "a stream cut short",
            200,
            ok,
            whole[..whole.len() - 1].to_vec(),
            Why::Malformed,
        ),
        ("a frame over the limit", 200, ok, huge, Why::Malformed),
        (
            "a page nothing runs, compressed",
            200,
            ok,
            stream(&[route(), compressed_frame()]),
            Why::Silent,
        ),
        (
            "a document",
            200,
            ok,
            {
                let mut page = FrameEncoder::new(StreamFlags::PAGE_DATA);
                page.push(&route()).unwrap();
                page.push(&Frame::DocumentPlain(vec![1])).unwrap();
                page.take_bytes()
            },
            Why::Silent,
        ),
    ] {
        let pipe = Pipe::default();
        pipe.push(&bytes);
        pipe.close();
        match opened(status, media, &pipe) {
            Ok(page) => panic!("{what} opened {page:?}"),
            Err(reason) => assert_eq!(of(reason), why, "{what}"),
        }
        assert!(pipe.dropped(), "{what}");
    }
    // The connection fails, before the answer or in it.
    let failed = opened_with(&Link::default(), Err("the connection failed".into()));
    assert_eq!(of(failed.unwrap_err()), Why::Silent);
    let pipe = Pipe::default();
    pipe.push(&whole[..20]);
    pipe.fail();
    let failed = opened(200, ok, &pipe);
    assert_eq!(of(failed.unwrap_err()), Why::Silent);
}

#[test]
fn a_page_that_comes_compressed_is_not_opened_and_its_instance_is_left() {
    let link = Link::default();
    let pipe = Pipe::default();
    for b in stream(&[route(), compressed_frame(), names_the_page(true)]) {
        pipe.push(&[b]);
    }
    let refused = opened_from(&link, 200, Some(MEDIA_FRAME), &pipe).unwrap_err();
    assert!(
        matches!(&refused, StopReason::ServerSilent(why) if why.contains("compressed")),
        "{refused:?}"
    );
    assert!(pipe.dropped());
    let left = link.left.borrow();
    assert_eq!(left.len(), 1, "its server is told once");
    assert_eq!(left[0].path, PAGE_PATH);
    assert_eq!(header(&left[0], HEADER_PAGE).as_deref(), Some(TOKEN));
    assert_eq!(header(&left[0], HEADER_LEAVE).as_deref(), Some("1"));
}

#[test]
fn a_stream_that_never_names_its_page_is_given_up_on_at_its_time_bound() {
    let link = Rc::new(Link::default());
    let never = Pipe::default();
    never.push(&stream(&[route(), first_frame()]));
    let begun = ServerAnswer {
        status: 200,
        content_type: Some(MEDIA_FRAME.into()),
        body: Box::new(Piped(never.clone())),
    };
    type Answered = LocalFuture<Result<ServerAnswer, String>>;
    let no_end: Answered = Box::pin(std::future::ready(Ok(begun)));
    let no_head: Answered = Box::pin(std::future::pending());
    for answer in [no_end, no_head] {
        let deadline = link.after(ANSWER_TIME);
        let found = Rc::new(RefCell::new(None));
        let mut work: Work = {
            let (found, link) = (found.clone(), link.clone());
            Box::pin(async move {
                let page = open(&*link, answer, deadline, &FrameLimits::DEFAULT).await;
                *found.borrow_mut() = Some(page);
            })
        };
        assert!(poll_once(&mut work).is_none());
        link.timers.borrow().last().unwrap().1.set(true);
        assert!(poll_once(&mut work).is_some());
        let found = found.borrow_mut().take().unwrap();
        assert!(
            matches!(found, Err(StopReason::ServerSilent(_))),
            "{found:?}"
        );
    }
    assert!(never.dropped());
}

// ---- the exchange ---------------------------------------------------------------------------

/// What the page shows each time its work lets the thread go, until it is done.
fn turns(live: &Live) -> Vec<String> {
    let (shown, end) = turns_of(live, &mut live.settle());
    assert_eq!(end, Turn::Over);
    shown
}

/// What the page shows each time `work` lets the thread go, until it is done or waits for something:
/// which of the two.
fn turns_of(live: &Live, work: &mut Work) -> (Vec<String>, Turn) {
    let mut shown = Vec::new();
    loop {
        let turn = poll_turn(work);
        shown.push(live.shown());
        if turn != Turn::GoesOn {
            return (shown, turn);
        }
    }
}

/// An output that draws nothing and makes request `n`.
fn asks(n: u32) -> AnswerRecord {
    let requests = vec![Request {
        number: NonZeroU32::new(n).unwrap(),
        command: Command::StoreGet { key: "k".into() },
    }];
    AnswerRecord::Output(
        Output {
            batch: None,
            requests,
        }
        .encode(),
    )
}

#[test]
fn each_output_of_an_answer_is_a_turn_of_its_own() {
    let live = Live::open();
    // However little each of them is: how long one takes to show does not follow from its bytes.
    let long: Vec<_> = (1..60).map(patch).chain([QUIET]).collect();
    live.answer_with(&long);
    live.click();
    let each: Vec<String> = (1..60).map(|n: u32| n.to_string()).collect();
    assert_eq!(turns(&live), each);
    // Nothing follows the last, so there is nothing to let the thread go for.
    live.answer_with(&[patch(60), QUIET]);
    live.click();
    assert_eq!(turns(&live), ["60"]);
}

#[test]
fn an_output_that_only_asks_is_a_turn_too() {
    let live = Live::open();
    live.answer_with(&[asks(1), asks(2), patch(1), QUIET]);
    live.answer_with(&[QUIET]);
    live.click();
    let mut work = live.settle();
    for asked in 1..3 {
        assert_eq!(poll_turn(&mut work), Turn::GoesOn);
        assert_eq!(live.host.asked.borrow().len(), asked);
        assert_eq!(live.shown(), "0");
    }
    // The answers go up with the next request.
    assert_eq!(poll_turn(&mut work), Turn::Over);
    assert_eq!((live.shown().as_str(), live.sent().len()), ("1", 2));
}

#[test]
fn a_page_that_asks_for_far_more_than_it_takes_is_stopped_at_once() {
    let live = Live::open();
    // Of answers this large, ten are as much as waits for a page.
    live.host
        .bytes
        .set(GuestLimits::DEFAULT.max_memory_bytes / 10);
    let long: Vec<_> = (1..60).map(asks).chain([QUIET]).collect();
    live.answer_with(&long);
    live.click();
    assert!(poll_on(&mut live.settle()).is_some());
    assert_eq!(live.stopped(), StopReason::TooMuchWaits);
    // The rest of its answer was not looked at.
    assert_eq!(live.host.asked.borrow().len(), 11);
}

#[test]
fn answers_that_were_in_flight_stop_no_page_however_large_they_are() {
    let live = Live::open();
    live.host.later.set(20);
    let many: Vec<_> = (1..21).map(asks).chain([QUIET]).collect();
    live.answer_with(&many);
    live.answer_with(&[asks(21), QUIET]);
    live.answer_with(&[QUIET]);
    live.click();
    // The first two are more than one request carries, so the second waits for the one after, and
    // behind it the others: far more than may wait of what is answered at once, as the last is.
    live.host.bytes.set(600 * 1024);
    let mut work = live.settle();
    for _ in 0..2 {
        assert_eq!(poll_turn(&mut work), Turn::GoesOn);
    }
    live.host
        .bytes
        .set(GuestLimits::DEFAULT.max_memory_bytes / 10);
    assert!(poll_on(&mut work).is_some());
    assert_eq!(live.driver.state(), GuestState::Idle);
    assert_eq!(live.host.asked.borrow().len(), 21);
    // The click, and then every answer once: those too large for a request say so instead.
    let answers = |r: &ServerRequest| decode_input(&r.body).unwrap().len();
    let sent: Vec<usize> = live.sent().iter().map(answers).collect();
    assert_eq!(sent, [1, 1, 20]);
}

#[test]
fn a_part_of_an_answer_that_was_waited_for_is_a_turn_of_its_own() {
    let live = Live::open();
    let pipe = live.answer();
    pipe.push(&bytes_of(&[patch(1)]));
    live.click();
    let mut work = live.settle();
    assert_eq!(poll_turn(&mut work), Turn::Waits);
    assert_eq!(live.shown(), "1");
    // The wait may be over in the same task of the embedder's thread: it draws in between only when
    // the thread is let go.
    pipe.push(&bytes_of(&[patch(2), patch(3), QUIET]));
    pipe.close();
    for n in ["1", "2"] {
        assert_eq!(poll_turn(&mut work), Turn::GoesOn);
        assert_eq!(live.shown(), n);
    }
    assert_eq!(poll_turn(&mut work), Turn::Over);
    assert_eq!(live.shown(), "3");
}

/// A patch that is refused at its last operation.
fn refused() -> AnswerRecord {
    let batch = (BatchKind::Patch, ops("text 5 \"refused\"\nremove 99"));
    output(batch, Vec::new())
}

#[test]
fn a_refused_patch_and_the_view_that_makes_it_good_are_one_turn() {
    let live = Live::open();
    let again: Vec<_> = (1..4).flat_map(|n| [refused(), whole(n)]).collect();
    live.answer_with(&[&again[..], &[QUIET]].concat());
    live.click();
    assert_eq!(turns(&live), ["1", "2", "3"]);
    // Nothing of what is left out until the whole view comes is shown, so nothing is let go for.
    live.answer_with(&[refused(), patch(5), patch(6), patch(7), whole(8), QUIET]);
    live.click();
    assert_eq!(turns(&live), ["8"]);
    // What it asks for meanwhile is not left out.
    live.answer_with(&[refused(), asks(1), asks(2), whole(9), QUIET]);
    live.answer_with(&[QUIET]);
    live.click();
    assert_eq!(turns(&live), ["8", "8", "9"]);
}

/// `turns` turns of an answer that say nothing: records a reader skips, in the chunks they come in.
fn nothing(turns: usize) -> Vec<Vec<u8>> {
    const CHUNK: usize = 16 * 1024;
    // A record of no bytes, whose tag a later version may give a meaning.
    vec![[7, 0].repeat(CHUNK / 2); turns * TURN_BYTES / CHUNK]
}

#[test]
fn an_answer_that_says_nothing_for_long_lets_the_thread_go() {
    let live = Live::open();
    let pipe = live.answer();
    for chunk in nothing(3) {
        pipe.push(&chunk);
    }
    pipe.push(&bytes_of(&[patch(1), QUIET]));
    pipe.close();
    live.click();
    assert_eq!(turns(&live), ["0", "0", "0", "1"]);
}

#[test]
fn a_page_left_while_its_long_answer_lets_the_thread_go_shows_no_more_of_it() {
    let live = Live::open();
    live.answer_with(&[patch(1), patch(2), patch(3), QUIET]);
    live.click();
    let mut work = live.settle();
    assert_eq!(poll_turn(&mut work), Turn::GoesOn);
    live.driver.stop(StopReason::Ended);
    assert!(poll_once(&mut work).is_some());
    assert_eq!(live.shown(), "1");
}

#[test]
fn a_request_carries_the_token_its_number_and_the_page_s_input() {
    let live = Live::open();
    assert!(live.sent().is_empty(), "the first frame asks for nothing");
    live.answer_with(&[patch(1), QUIET]);
    live.click_and_settle();
    assert_eq!(live.shown(), "1");
    live.answer_with(&[QUIET]);
    live.click_and_settle();
    let sent = live.sent();
    assert_eq!(live.numbers(), ["1", "2"]);
    for r in &sent {
        assert_eq!(r.path, PAGE_PATH);
        assert_eq!(header(r, HEADER_PAGE).as_deref(), Some(TOKEN));
        assert_eq!(header(r, "content-type").as_deref(), Some(MEDIA_INPUT));
        assert_eq!(header(r, HEADER_LEAVE), None);
        assert_eq!(events_in(r), 1);
    }
    let down = [bytes_of(&[patch(1), QUIET]).len(), bytes_of(&[QUIET]).len()];
    let exchanges = live.link.exchanges.borrow().clone();
    assert_eq!(
        exchanges,
        [(sent[0].body.len(), down[0]), (sent[1].body.len(), down[1])]
    );
}

#[test]
fn one_request_at_a_time_and_what_waits_goes_together_in_the_next() {
    let live = Live::open();
    let first = live.answer();
    live.click();
    let mut work = live.settle();
    assert!(poll_once(&mut work).is_none());
    live.click();
    live.click();
    assert!(poll_once(&mut work).is_none());
    assert_eq!(live.numbers(), ["1"]);
    // Each output is shown as it comes; the next request waits for the answer's end.
    first.push(&bytes_of(&[patch(1)]));
    assert!(poll_once(&mut work).is_none());
    assert_eq!((live.shown().as_str(), live.sent().len()), ("1", 1));
    live.answer_with(&[patch(3), QUIET]);
    first.push(&bytes_of(&[QUIET]));
    assert!(poll_once(&mut work).is_some());
    assert_eq!(live.numbers(), ["1", "2"]);
    let events: Vec<usize> = live.sent().iter().map(events_in).collect();
    assert_eq!(events, [1, 2]);
    assert_eq!(live.shown(), "3");
}

/// The viewport events a request carries: which list, and from which row to which.
fn rows_in(r: &ServerRequest) -> Vec<(u32, u32, u32)> {
    let events = decode_input(&r.body).unwrap().into_iter().map(|i| match i {
        Input::Events(e) => decode_events(&e, &Limits::DEFAULT).unwrap(),
        other => panic!("{other:?}"),
    });
    let rows = events.flatten().filter_map(|e| match e {
        Event::Viewport { node, rows } => Some((node.get(), rows.first, rows.last)),
        _ => None,
    });
    rows.collect()
}

#[test]
fn the_rows_lists_need_are_asked_for_in_the_next_call_the_newest_range_only() {
    let live = Live::open();
    let rows = |first, last| RowRange { first, last };
    // The page shows no list yet.
    assert!(!live.driver.viewport(node(1), rows(0, 9)));
    assert!(!live.driver.viewport(node(10), rows(0, 9)));
    let list = |id: u32| {
        format!(
            "create {id} list fallback=box\nset {id} total_rows=100 row_height=20\n\
             create {0} list_rest fallback=box\ninsert {id} 0 {0}\ninsert 1 0 {id}\n",
            id + 1
        )
    };
    let lists = ops(&format!("{}{}", list(10), list(20)));
    live.answer_with(&[output((BatchKind::Patch, lists), Vec::new()), QUIET]);
    live.click_and_settle();
    assert!(!live.driver.has_work());

    // Asked at once when nothing is on its way.
    let answer = live.answer();
    assert!(live.driver.viewport(node(10), rows(0, 40)));
    let mut work = live.settle();
    assert!(poll_once(&mut work).is_none());
    assert_eq!(rows_in(&live.sent()[1]), [(10, 0, 40)]);
    // The user goes on scrolling while the answer is on its way: what each list needs last is
    // what the next call asks for, once, and only rows it has.
    for last in [60, 80, 120] {
        assert!(live.driver.viewport(node(10), rows(last - 40, last)));
        assert!(live.driver.viewport(node(20), rows(0, last)));
    }
    assert!(live.driver.viewport(node(10), rows(50, 200)));
    assert!(
        !live.driver.viewport(node(10), rows(100, 200)),
        "no such row"
    );
    live.answer_with(&[QUIET]);
    answer.push(&bytes_of(&[QUIET]));
    assert!(poll_once(&mut work).is_some());
    assert_eq!(rows_in(&live.sent()[2]), [(10, 50, 99), (20, 0, 99)]);

    // With no room for more events, a list that asked already may still say it needs others.
    live.script(Script::Never);
    let full = GuestLimits::DEFAULT.max_queued_events;
    live.click();
    let mut work = live.settle();
    assert!(poll_once(&mut work).is_none());
    assert!(live.driver.viewport(node(10), rows(0, 9)));
    for _ in 1..full {
        live.click();
    }
    assert!(!live.driver.click(node(3)), "full");
    assert!(!live.driver.viewport(node(20), rows(0, 9)));
    assert!(live.driver.viewport(node(10), rows(5, 14)));
    live.driver.stop(StopReason::Ended);
    assert!(!live.driver.viewport(node(10), rows(0, 9)));
}

#[test]
fn a_page_is_not_asked_for_the_rows_of_a_list_that_is_hidden() {
    let live = Live::open();
    // A list in a box, which a disclosure that the page does not hear of hides.
    let folded = ops("create 9 disclosure fallback=box
         set 9 toggles=\"panel\"
         insert 1 0 9
         create 10 box
         set 10 key=\"panel\"
         insert 1 1 10
         create 11 list fallback=box
         set 11 total_rows=100 row_height=20
         create 12 list_rest fallback=box
         insert 11 0 12
         insert 10 0 11");
    live.answer_with(&[output((BatchKind::Patch, folded), Vec::new()), QUIET]);
    live.click_and_settle();
    let rows = RowRange { first: 0, last: 9 };
    assert!(!live.driver.viewport(node(11), rows));
    assert!(!live.driver.has_work());
    assert_eq!(live.driver.act(Action::Activate(node(9))), Ok(true));
    assert!(!live.driver.has_work(), "the page is not told");
    assert!(live.driver.viewport(node(11), rows));
    assert!(live.driver.has_work());
}

#[test]
fn a_fast_scroll_is_a_few_events_however_long_an_answer_takes() {
    const TAKEN: u32 = MAX_REQUEST_EVENTS as u32;
    let live = Live::open();
    let rows = |first| RowRange {
        first,
        last: first + 20,
    };
    let list = |id: u32| {
        format!(
            "create {id} list fallback=box\nset {id} total_rows=100000 row_height=20\n\
             create {0} list_rest fallback=box\ninsert {id} 0 {0}\ninsert 1 0 {id}\n",
            id + 1
        )
    };
    let lists = ops(&format!("{}{}", list(10), list(20)));
    live.answer_with(&[output((BatchKind::Patch, lists), Vec::new()), QUIET]);
    live.click_and_settle();

    let answer = live.answer();
    assert!(live.driver.viewport(node(10), rows(0)));
    let mut work = live.settle();
    assert!(poll_once(&mut work).is_none());
    // More places than a request may hold events, passed while one answer is on its way.
    for place in 1..=2 * TAKEN {
        assert!(live.driver.viewport(node(10), rows(place * 10)));
        assert!(live.driver.viewport(node(20), rows(place * 20)));
        if place == TAKEN {
            live.click();
        }
    }
    live.answer_with(&[QUIET]);
    answer.push(&bytes_of(&[QUIET]));
    assert!(poll_once(&mut work).is_some());
    let sent = live.sent();
    assert_eq!(sent.len(), 3, "the rest went in one request");
    let last = 2 * TAKEN;
    let asked = [(10, last * 10), (20, last * 20)].map(|(list, row)| (list, row, row + 20));
    assert_eq!(rows_in(&sent[2]), asked);
    assert_eq!(events_in(&sent[2]), 3, "and the click");
}

#[test]
fn more_events_than_a_request_holds_go_with_the_requests_after_it_in_order() {
    const TAKEN: usize = MAX_REQUEST_EVENTS;
    let live = Live::open();
    // Each is a click on another node, so that their order shows.
    let clicks = |nodes: std::ops::RangeInclusive<u32>| -> Vec<Event> {
        nodes.map(|n| Event::Click { node: node(n) }).collect()
    };
    let carried = |r: &ServerRequest| -> Vec<Event> {
        let input = decode_input(&r.body).unwrap();
        let events = input.iter().filter_map(|i| match i {
            Input::Events(bytes) => Some(decode_events(bytes, &Limits::DEFAULT).unwrap()),
            _ => None,
        });
        events.flatten().collect()
    };
    // Most of them in one go, some after: neither is what a request is cut at.
    assert!(live.driver.queue_events(encode_events(&clicks(1..=4000))));
    for n in 4001..=4050 {
        assert!(live.driver.queue_events(encode_events(&clicks(n..=n))));
    }
    assert!(
        live.driver
            .queue_events(encode_events(&clicks(4051..=5000)))
    );
    for _ in 0..3 {
        live.answer_with(&[QUIET]);
    }
    run(live.driver.settle());
    let sent: Vec<_> = live.sent().iter().map(carried).collect();
    let sizes: Vec<_> = sent.iter().map(Vec::len).collect();
    assert_eq!(sizes, [TAKEN, TAKEN, 5000 - 2 * TAKEN]);
    assert_eq!(
        sent.concat(),
        clicks(1..=5000),
        "all of them, once, in order"
    );
    assert_eq!(live.numbers(), ["1", "2", "3"]);
    assert!(!live.driver.has_work());
}

#[test]
fn a_frame_that_is_not_the_page_s_own_asks_for_no_rows() {
    let live = Live::unstarted(false, ServerPageLimits::of(&GuestLimits::DEFAULT));
    let mut shown = Tree::new();
    let list = "create 10 list fallback=box\nset 10 total_rows=100 row_height=20\n\
                create 11 list_rest fallback=box\ninsert 10 0 11\nroot 10";
    shown.apply_snapshot(&ops(list), &Limits::DEFAULT).unwrap();
    assert!(live.driver.adopt_frame(Rc::new(shown), Controls::waiting()));
    let rows = RowRange { first: 0, last: 9 };
    assert!(!live.driver.viewport(node(10), rows));
    // Nothing waits for the page once it runs: whoever draws the list asks it then.
    run(live.driver.start());
    assert_eq!(live.shown(), "0");
    assert!(!live.driver.has_work());
}

#[test]
fn a_busy_page_is_asked_for_more_at_once_with_no_events() {
    let live = Live::with(true, ServerPageLimits::of(&GuestLimits::DEFAULT));
    assert!(live.driver.has_work(), "the server said its work goes on");
    live.answer_with(&[patch(7), BUSY]);
    live.answer_with(&[patch(8), QUIET]);
    run(live.driver.settle());
    assert_eq!(live.shown(), "8");
    assert_eq!(live.numbers(), ["1", "2"]);
    assert!(live.sent().iter().all(|r| r.body.is_empty()));
    assert!(!live.driver.has_work());
}

// ---- a lost answer --------------------------------------------------------------------------

/// The ways an answer is lost.
#[derive(Clone, Copy, Debug)]
enum Loss {
    /// The request does not complete.
    Failed,
    /// The server answers that it could not.
    ServerError,
    /// The connection fails in the middle of the answer.
    Broke,
    /// The answer ends before its last record.
    CutShort,
    /// The answer does not begin within its time.
    NoHead,
    /// The answer does not end within its time.
    NoEnd,
}

const LOSSES: [Loss; 6] = [
    Loss::Failed,
    Loss::ServerError,
    Loss::Broke,
    Loss::CutShort,
    Loss::NoHead,
    Loss::NoEnd,
];

impl Loss {
    /// Scripts the next answer, lost this way after `drawn` where any of it comes.
    fn script(self, live: &Live, drawn: &AnswerRecord) {
        match self {
            Self::Failed => live.script(Script::Fails),
            Self::ServerError => live.script(Script::Answer(503, None, Pipe::default())),
            Self::NoHead => live.script(Script::Never),
            Self::Broke | Self::CutShort | Self::NoEnd => {
                let pipe = live.answer();
                pipe.push(&bytes_of(std::slice::from_ref(drawn)));
                match self {
                    Self::Broke => pipe.fail(),
                    Self::CutShort => pipe.close(),
                    _ => {}
                }
            }
        }
    }

    /// Drives `work` until this loss happened.
    fn happens(self, live: &Live, work: &mut Work) {
        if matches!(self, Self::NoHead | Self::NoEnd) {
            assert!(poll_on(work).is_none(), "{self:?}");
            live.time_passes();
        }
    }
}

#[test]
fn a_lost_answer_is_asked_for_once_more_and_nothing_is_applied_twice() {
    for loss in LOSSES {
        let live = Live::open();
        loss.script(&live, &patch(1));
        // The server applied the click: it answers its number again with the page as it is.
        live.answer_with(&[whole(1), QUIET]);
        live.click();
        let mut work = live.settle();
        loss.happens(&live, &mut work);
        assert!(poll_on(&mut work).is_some(), "{loss:?}");
        assert_eq!(live.shown(), "1", "{loss:?}");
        let sent = live.sent();
        assert_eq!(live.numbers(), ["1", "1"], "{loss:?}");
        assert_eq!(sent[0], sent[1], "{loss:?}: the same request again");
        // It goes on from there, with the next number.
        live.answer_with(&[patch(2), QUIET]);
        live.click_and_settle();
        assert_eq!(live.shown(), "2", "{loss:?}");
        assert_eq!(live.numbers(), ["1", "1", "2"], "{loss:?}");
    }
}

#[test]
fn an_answer_lost_twice_ends_the_page_at_its_last_frame() {
    for loss in LOSSES {
        let live = Live::open();
        loss.script(&live, &patch(1));
        loss.script(&live, &whole(1));
        live.click();
        let mut work = live.settle();
        loss.happens(&live, &mut work);
        loss.happens(&live, &mut work);
        assert!(poll_on(&mut work).is_some(), "{loss:?}");
        let why = live.stopped();
        assert!(
            matches!(why, StopReason::ServerSilent(_)),
            "{loss:?}: {why:?}"
        );
        assert_eq!(live.numbers(), ["1", "1"], "{loss:?}");
        assert!(live.driver.banner().is_some());
        assert!(!live.driver.click(node(3)), "{loss:?}: it takes no input");
    }
}

#[test]
fn what_an_answer_given_up_on_brings_later_lands_nowhere() {
    let live = Live::open();
    let late = live.answer();
    late.push(&bytes_of(&[patch(1)]));
    let again = live.answer();
    live.click();
    let mut work = live.settle();
    assert!(poll_once(&mut work).is_none());
    assert_eq!(live.shown(), "1");
    live.time_passes();
    assert!(poll_once(&mut work).is_none());
    assert!(late.dropped(), "nobody reads the answer given up on");
    late.push(&bytes_of(&[patch(9), QUIET]));
    assert!(poll_once(&mut work).is_none());
    assert_eq!(live.shown(), "1");
    again.push(&bytes_of(&[whole(2), QUIET]));
    assert!(poll_on(&mut work).is_some());
    assert_eq!(live.shown(), "2");
}

#[test]
fn a_request_that_comes_down_again_is_carried_out_once() {
    let ask = |n: u32| Request {
        number: NonZeroU32::new(n).unwrap(),
        command: Command::StoreGet { key: "k".into() },
    };
    let live = Live::open();
    let lost = live.answer();
    let first = (BatchKind::Patch, ops("text 5 \"1\""));
    lost.push(&bytes_of(&[output(first, vec![ask(4)])]));
    lost.close();
    // The answer again: the page as it is, and every request still waiting, a new one too.
    let again = (BatchKind::Snapshot, snapshot(1));
    live.answer_with(&[output(again, vec![ask(4), ask(5)]), QUIET]);
    // Their answers go up together.
    live.answer_with(&[QUIET]);
    live.click_and_settle();
    assert_eq!(*live.host.asked.borrow(), [4, 5]);
    assert_eq!(live.driver.state(), GuestState::Idle);
    let answered: Vec<u32> = decode_input(&live.sent()[2].body)
        .unwrap()
        .iter()
        .filter_map(|i| match i {
            Input::Response(r) => Some(r.request.get()),
            _ => None,
        })
        .collect();
    assert_eq!(answered, [4, 5]);
}

#[test]
fn each_try_of_an_answer_has_the_whole_time_bound() {
    let mut limits = ServerPageLimits::of(&GuestLimits::DEFAULT);
    limits.answer_time = Duration::from_millis(1234);
    let live = Live::with(false, limits);
    live.script(Script::Never);
    live.answer_with(&[patch(1), QUIET]);
    live.click();
    let mut work = live.settle();
    assert!(poll_once(&mut work).is_none());
    live.time_passes();
    assert!(poll_once(&mut work).is_some());
    let timers: Vec<Duration> = live.link.timers.borrow().iter().map(|t| t.0).collect();
    // Each request has it, and what follows an output that drew.
    assert_eq!(timers, [limits.answer_time; 3]);
    assert_eq!(live.shown(), "1");
}

// ---- the ends -------------------------------------------------------------------------------

#[test]
fn an_answer_that_is_none_ends_the_page_and_is_not_asked_for_again() {
    #[derive(Debug, PartialEq)]
    enum End {
        Gone,
        Refused,
        Silent,
    }
    let text = Some("text/plain");
    for (status, media, end) in [
        (STATUS_UNKNOWN_PAGE, text, End::Gone),
        (STATUS_REFUSED, text, End::Refused),
        (STATUS_OLD_SEQ, text, End::Silent),
        (400, None, End::Silent),
        (302, None, End::Silent),
        (200, Some("text/html"), End::Silent),
        (200, None, End::Silent),
    ] {
        let live = Live::open();
        let pipe = Pipe::default();
        pipe.push(&bytes_of(&[patch(1), QUIET]));
        pipe.close();
        live.script(Script::Answer(status, media, pipe));
        live.click_and_settle();
        let is = match live.stopped() {
            StopReason::ServerGone => End::Gone,
            StopReason::ServerRefused(_) => End::Refused,
            StopReason::ServerSilent(_) => End::Silent,
            other => panic!("{status} {media:?}: {other:?}"),
        };
        assert_eq!(is, end, "{status} {media:?}");
        assert_eq!(live.shown(), "0", "nothing of the answer was read");
        assert_eq!(live.sent().len(), 1, "{status} {media:?}");
    }
    // The media type is one, however it is written.
    let live = Live::open();
    let pipe = Pipe::default();
    pipe.push(&bytes_of(&[patch(1), QUIET]));
    let media = Some("Application/X-Rweb-Output; charset=x");
    live.script(Script::Answer(200, media, pipe));
    live.click_and_settle();
    assert_eq!(live.shown(), "1");
}

#[test]
fn a_page_its_server_ended_says_what_the_server_said() {
    let ended_with = |why: &str| StopReason::ServerEnded(why.into());
    for (kind, reason) in [
        (ended::FAILED, ended_with("why")),
        (ended::REFUSED, StopReason::ServerRefused("why".into())),
        (ended::EVICTED, ended_with("why")),
        (99, ended_with("why")),
    ] {
        let live = Live::open();
        let message = "why".into();
        live.answer_with(&[patch(1), AnswerRecord::Ended { kind, message }]);
        live.click_and_settle();
        assert_eq!(live.stopped(), reason);
        assert_eq!(live.shown(), "1", "what came before the end is shown");
        assert_eq!(live.sent().len(), 1);
    }
}

#[test]
fn a_hostile_answer_stops_the_page_and_is_not_asked_for_again() {
    let mut limits = ServerPageLimits::of(&GuestLimits::DEFAULT);
    limits.answer.max_record_bytes = 256;
    limits.answer.max_outputs = 3;
    let raw = |bytes: Vec<u8>| bytes_of(&[AnswerRecord::Output(bytes), QUIET]);
    let endless = [patch(1), patch(2), patch(3), patch(4), QUIET];
    for (what, bytes) in [
        ("not records", vec![0xff; 16]),
        ("an unknown record that must be known", vec![8, 0]),
        ("an output that is none", raw(vec![0xff; 4])),
        ("an output over its bound", raw(vec![1; 257])),
        ("more outputs than it may", bytes_of(&endless)),
    ] {
        let live = Live::with(false, limits);
        let pipe = live.answer();
        pipe.push(&bytes);
        pipe.close();
        live.click_and_settle();
        let why = live.stopped();
        assert!(
            matches!(why, StopReason::MalformedOutput(_)),
            "{what}: {why:?}"
        );
        assert_eq!(live.sent().len(), 1, "{what}");
        assert!(live.driver.banner().is_some(), "{what}");
    }
}

// ---- leaving --------------------------------------------------------------------------------

#[test]
fn a_page_that_goes_tells_its_server_once() {
    let live = Live::open();
    live.answer_with(&[patch(1), QUIET]);
    live.click_and_settle();
    let link = live.link.clone();
    assert!(link.left.borrow().is_empty());
    drop(live);
    let left = link.left.borrow();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].path, PAGE_PATH);
    assert_eq!(header(&left[0], HEADER_PAGE).as_deref(), Some(TOKEN));
    assert_eq!(header(&left[0], HEADER_LEAVE).as_deref(), Some("1"));
    assert_eq!(header(&left[0], HEADER_SEQ), None);
    assert!(left[0].body.is_empty());
}

#[test]
fn a_page_its_server_does_not_have_sends_no_leave() {
    // How many leaves a page sends once it went, its click answered by `answer`.
    let leaves = |answer: &dyn Fn(&Live)| {
        let live = Live::open();
        answer(&live);
        live.click_and_settle();
        live.stopped();
        let link = live.link.clone();
        drop(live);
        link.left.borrow().len()
    };
    for status in [STATUS_UNKNOWN_PAGE, STATUS_REFUSED] {
        let answered = |l: &Live| l.script(Script::Answer(status, None, Pipe::default()));
        assert_eq!(leaves(&answered), 0, "{status}");
    }
    let end = AnswerRecord::Ended {
        kind: ended::FAILED,
        message: String::new(),
    };
    assert_eq!(leaves(&|l| l.answer_with(std::slice::from_ref(&end))), 0);
    // One that stopped answering may still have it.
    let silent = |l: &Live| {
        l.script(Script::Fails);
        l.script(Script::Fails);
    };
    assert_eq!(leaves(&silent), 1);
}

#[test]
fn a_page_left_while_its_answer_is_on_its_way_is_over_at_once() {
    // Its answer lost after that is not asked for again; one that comes lands nowhere.
    for comes in [true, false] {
        let (live, page) = Live::held();
        let late = live.answer();
        live.click();
        let mut work = live.settle();
        assert!(poll_once(&mut work).is_none());
        page.leave();
        assert_eq!(live.link.left.borrow().len(), 1);
        if comes {
            late.push(&bytes_of(&[patch(1), BUSY]));
        } else {
            late.fail();
        }
        assert!(poll_once(&mut work).is_some());
        assert_eq!(live.shown(), "0");
        assert_eq!(live.numbers(), ["1"]);
        assert!(!live.driver.has_work());
        // Nor is anything sent after it, a leave included.
        live.driver.click(node(3));
        run(live.driver.settle());
        page.leave();
        assert_eq!(live.numbers(), ["1"]);
        assert_eq!(live.stopped(), StopReason::Ended);
        assert_eq!(
            live.driver.banner(),
            None,
            "a page that was left says nothing"
        );
        let link = live.link.clone();
        drop((live, page));
        assert_eq!(link.left.borrow().len(), 1);
    }
}

#[test]
fn a_page_left_before_its_request_is_answered_sends_no_second_try() {
    let (live, page) = Live::held();
    live.script(Script::Never);
    live.click();
    let mut work = live.settle();
    assert!(poll_once(&mut work).is_none());
    page.leave();
    // The time bound of the first try passes: the page is over, so there is no other.
    live.time_passes();
    assert!(poll_once(&mut work).is_some());
    assert_eq!(live.numbers(), ["1"]);
    assert_eq!(live.stopped(), StopReason::Ended);
}

#[test]
fn a_page_opened_and_never_driven_can_still_be_left() {
    let link = Rc::new(Link::default());
    let limits = ServerPageLimits::of(&GuestLimits::DEFAULT);
    let page = RemotePage::new(link.clone(), page_start(false), limits);
    page.leave();
    assert_eq!(link.left.borrow().len(), 1);
    // One its server no longer has is not left.
    let (live, page) = Live::held();
    live.script(Script::Answer(STATUS_UNKNOWN_PAGE, None, Pipe::default()));
    live.click_and_settle();
    page.leave();
    assert!(live.link.left.borrow().is_empty());
    assert_eq!(live.stopped(), StopReason::ServerGone);
}

// ---- a text input's quiet time --------------------------------------------------------------

/// The page's host with a clock the test turns by hand.
#[derive(Default)]
struct Clocked {
    host: Host,
    now: Cell<Duration>,
}

impl GuestHost for Clocked {
    fn begin(&self, request: Request) -> Begun {
        self.host.begin(request)
    }

    fn log(&self, _: Logs) {}

    fn now(&self) -> Option<Duration> {
        Some(self.now.get())
    }
}

/// A started page of a text input that reports each edit once the user paused (2), and a button
/// (3); its host has a clock, and `limits` bound its queue.
struct Typed {
    link: Rc<Link>,
    host: Rc<Clocked>,
    driver: Rc<GuestDriver>,
}

const TYPED: &str = "create 1 box\ncreate 2 text_input fallback=text\n\
                     set 2 report=edit quiet_time=300\ninsert 1 0 2\n\
                     create 3 button fallback=box\nset 3 clickable=true\ninsert 1 1 3\nroot 1";

impl Typed {
    fn open(limits: GuestLimits) -> Self {
        Self::showing(TYPED, false, limits)
    }

    /// Started with the frame `page`; `busy` is what its stream said of its work.
    fn showing(page: &str, busy: bool, limits: GuestLimits) -> Self {
        let link = Rc::new(Link::default());
        let start = ServerPageStart {
            frame: ops(page),
            ..page_start(busy)
        };
        let module = remote_module(link.clone(), start, ServerPageLimits::of(&limits));
        let host = Rc::new(Clocked::default());
        let setup = GuestSetup {
            page: PageId(1),
            origin: "http://site.test".into(),
            info: GuestPageInfo::default(),
            granted: Vec::new(),
            limits,
            max_input_bytes: 1 << 20,
        };
        let driver = Rc::new(GuestDriver::compiled(module, setup, host.clone()));
        run(driver.start());
        assert_eq!(driver.act(Action::Focus(node(2))), Ok(true));
        Self { link, host, driver }
    }

    fn at(&self, ms: u64) {
        self.host.now.set(Duration::from_millis(ms));
    }

    fn types(&self, text: &str) {
        let text = text.to_owned();
        let edit = Action::Edit {
            node: node(2),
            text,
        };
        assert_eq!(self.driver.act(edit), Ok(true));
    }

    /// The next request is answered with what the returned pipe is fed.
    fn answer(&self) -> Pipe {
        let pipe = Pipe::default();
        let answer = Script::Answer(200, Some(MEDIA_OUTPUT), pipe.clone());
        self.link.script.borrow_mut().push_back(answer);
        pipe
    }

    fn answer_with(&self, records: &[AnswerRecord]) {
        let pipe = self.answer();
        pipe.push(&bytes_of(records));
        pipe.close();
    }

    /// The events each request carried.
    fn events(&self) -> Vec<Vec<Event>> {
        let sent = self.link.sent.borrow();
        sent.iter()
            .map(|r| {
                let input = decode_input(&r.body).unwrap();
                input
                    .iter()
                    .flat_map(|i| match i {
                        Input::Events(bytes) => decode_events(bytes, &Limits::DEFAULT).unwrap(),
                        _ => Vec::new(),
                    })
                    .collect()
            })
            .collect()
    }
}

fn value(edits: u32, text: &str) -> Event {
    Event::Value {
        node: node(2),
        edits,
        value: text.to_owned(),
    }
}

#[test]
fn typing_sends_one_report_once_the_user_paused() {
    let page = Typed::open(GuestLimits::DEFAULT);
    page.types("a");
    page.at(200);
    page.types("ab");
    assert!(!page.driver.has_work());
    assert_eq!(page.driver.next_due(), Some(Duration::from_millis(300)));
    page.at(499);
    assert_eq!(page.driver.next_due(), Some(Duration::from_millis(1)));
    assert!(!page.driver.tick());
    page.at(700);
    assert_eq!(page.driver.next_due(), Some(Duration::ZERO));
    assert!(page.driver.tick());
    assert_eq!(page.driver.next_due(), None);
    page.answer_with(&[QUIET]);
    run(page.driver.settle());
    assert_eq!(page.events(), [vec![value(2, "ab")]]);
}

#[test]
fn a_report_that_is_due_goes_before_what_the_user_does_next() {
    let page = Typed::open(GuestLimits::DEFAULT);
    page.types("a");
    // Nobody called `tick`: the next action does.
    page.at(400);
    page.types("ab");
    assert!(page.driver.click(node(3)));
    page.answer_with(&[QUIET]);
    run(page.driver.settle());
    // The queue holds one value of an input, the newest; the click is after it.
    let click = Event::Click { node: node(3) };
    assert_eq!(page.events(), [vec![value(2, "ab"), click]]);
}

#[test]
fn a_report_that_is_due_while_the_page_is_busy_takes_the_older_one_s_place_and_finds_room() {
    let page = Typed::open(GuestLimits {
        max_queued_events: 1,
        ..GuestLimits::DEFAULT
    });
    let first = page.answer();
    assert!(page.driver.click(node(3)));
    let driver = page.driver.clone();
    let mut work: Work = Box::pin(async move { driver.settle().await });
    assert!(poll_once(&mut work).is_none());
    // The one place is taken; what is typed still finds room.
    assert!(page.driver.click(node(3)));
    for (at, text) in [(0, "a"), (300, "ab"), (600, "abc")] {
        page.at(at);
        page.types(text);
        page.at(at + 300);
        assert!(page.driver.tick(), "{text}");
    }
    page.answer_with(&[QUIET]);
    first.push(&bytes_of(&[QUIET]));
    assert!(poll_once(&mut work).is_some());
    let click = Event::Click { node: node(3) };
    let expected = [vec![click.clone()], vec![click, value(3, "abc")]];
    assert_eq!(page.events(), expected);
}

#[test]
fn what_the_page_draws_can_make_the_report_due() {
    let page = Typed::open(GuestLimits::DEFAULT);
    let first = page.answer();
    assert!(page.driver.click(node(3)));
    page.types("a");
    let batch = (BatchKind::Patch, ops("clear 2 quiet_time"));
    first.push(&bytes_of(&[output(batch, Vec::new()), QUIET]));
    page.answer_with(&[QUIET]);
    run(page.driver.settle());
    let click = Event::Click { node: node(3) };
    assert_eq!(page.events(), [vec![click], vec![value(1, "a")]]);
}

#[test]
fn a_page_that_stopped_has_no_report_due() {
    let page = Typed::open(GuestLimits::DEFAULT);
    page.types("a");
    assert!(page.driver.stop(StopReason::Ended));
    page.at(400);
    assert_eq!(page.driver.next_due(), None);
    assert!(!page.driver.tick());
}

// ---- a page's timers ------------------------------------------------------------------------

fn n(number: u32) -> NonZeroU32 {
    NonZeroU32::new(number).unwrap()
}

/// Request `number`: call the page in `after_ms`, or every time as many pass.
fn starts(number: u32, after_ms: u32, repeats: bool) -> Request {
    Request {
        number: n(number),
        command: Command::StartTimer { after_ms, repeats },
    }
}

fn stops(number: u32, timer: u32) -> Request {
    Request {
        number: n(number),
        command: Command::StopTimer { timer: n(timer) },
    }
}

impl Typed {
    /// The page answers its next call with `requests`, and the user makes it.
    fn asks(&self, requests: Vec<Request>) {
        let record = Output {
            batch: None,
            requests,
        };
        self.answer_with(&[AnswerRecord::Output(record.encode()), QUIET]);
        assert!(self.driver.click(node(3)));
        // Every request answered at once goes up in a call of its own.
        for _ in 0..2 {
            self.answer_with(&[QUIET]);
        }
        run(self.driver.settle());
        self.link.script.borrow_mut().clear();
        self.link.sent.borrow_mut().clear();
    }

    /// What is due is done, and the page hears of it: what it heard, in order.
    fn hears(&self) -> Vec<String> {
        self.driver.tick();
        self.answer_with(&[QUIET]);
        run(self.driver.settle());
        self.link.script.borrow_mut().clear();
        let sent = std::mem::take(&mut *self.link.sent.borrow_mut());
        sent.iter().flat_map(|r| said(&r.body)).collect()
    }
}

/// What a request's body says: `timer 1`, `click`, and how request 1 ended, `ok 1`.
fn said(body: &[u8]) -> Vec<String> {
    let mut all = Vec::new();
    for input in decode_input(body).unwrap() {
        match input {
            Input::Events(bytes) => {
                let events = decode_events(&bytes, &Limits::DEFAULT).unwrap();
                all.extend(events.iter().map(|e| match e {
                    Event::Timer { timer } => format!("timer {timer}"),
                    Event::Click { .. } => "click".to_owned(),
                    Event::Value { .. } => "value".to_owned(),
                    e => format!("{e:?}"),
                }));
            }
            Input::Response(r) => {
                let how = r.known_outcome().unwrap().name();
                all.push(format!("{how} {}", r.request));
            }
            _ => all.push("another record".to_owned()),
        }
    }
    all
}

#[test]
fn a_timer_calls_the_page_once_its_time_came_and_is_then_answered() {
    let page = Typed::open(GuestLimits::DEFAULT);
    page.at(5000);
    page.asks(vec![starts(1, 1000, false)]);
    assert_eq!(page.driver.next_due(), Some(Duration::from_millis(1000)));
    page.at(5999);
    assert!(!page.driver.tick());
    // Waiting for its time is no work: the page is quiet, and its server hears nothing.
    assert!(!page.driver.has_work());
    page.at(6000);
    assert_eq!(page.driver.next_due(), Some(Duration::ZERO));
    assert_eq!(page.hears(), ["timer 1", "ok 1"]);
    assert_eq!(page.driver.next_due(), None);
}

#[test]
fn one_that_repeats_calls_a_page_that_is_behind_once_and_not_after_it_is_stopped() {
    let page = Typed::open(GuestLimits::DEFAULT);
    page.asks(vec![starts(1, 1000, true)]);
    page.at(1000);
    assert_eq!(page.hears(), ["timer 1"]);
    // The server takes its time with the next, and two more come due.
    let slow = page.answer();
    page.at(2000);
    assert!(page.driver.tick());
    let driver = page.driver.clone();
    let mut work: Work = Box::pin(async move { driver.settle().await });
    assert!(poll_once(&mut work).is_none());
    for at in [3000, 4000] {
        page.at(at);
        page.driver.tick();
    }
    assert_eq!(page.driver.next_due(), Some(Duration::from_millis(1000)));
    assert!(poll_once(&mut work).is_none());
    // Its answer stops it: the event that waits is not said.
    let stop = Output {
        batch: None,
        requests: vec![stops(2, 1)],
    };
    slow.push(&bytes_of(&[AnswerRecord::Output(stop.encode()), QUIET]));
    page.answer_with(&[QUIET]);
    assert!(poll_once(&mut work).is_some());
    let sent = page.link.sent.take();
    let sent: Vec<Vec<String>> = sent.iter().map(|r| said(&r.body)).collect();
    assert_eq!(sent, [vec!["timer 1"], vec!["ok 1", "ok 2"]]);
    assert_eq!(page.driver.next_due(), None);
}

#[test]
fn a_page_that_waits_twice_is_called_twice_when_it_keeps_up() {
    let page = Typed::open(GuestLimits::DEFAULT);
    page.asks(vec![starts(1, 1000, true), starts(2, 1500, false)]);
    let mut heard = Vec::new();
    for at in (500..=3000).step_by(500) {
        page.at(at);
        heard.push(page.hears());
    }
    let expected: [&[&str]; 6] = [
        &[],
        &["timer 1"],
        &["timer 2", "ok 2"],
        &["timer 1"],
        &[],
        &["timer 1"],
    ];
    assert_eq!(heard, expected);
}

#[test]
fn a_page_out_of_sight_is_not_called_and_hears_of_each_timer_once_when_it_is_back() {
    let page = Typed::open(GuestLimits::DEFAULT);
    page.asks(vec![starts(1, 1000, true), starts(2, 1500, false)]);
    page.driver.set_shown(false);
    page.at(60_000);
    assert_eq!(page.driver.next_due(), None);
    assert!(!page.driver.tick());
    // What the user does there still counts, and what is typed is still reported.
    page.types("a");
    assert_eq!(page.driver.next_due(), Some(Duration::from_millis(300)));
    page.at(60_300);
    assert_eq!(page.hears(), ["value"]);
    page.driver.set_shown(true);
    assert_eq!(page.driver.next_due(), Some(Duration::ZERO));
    assert_eq!(page.hears(), ["timer 1", "timer 2", "ok 2"]);
    // And goes on from there.
    assert_eq!(page.driver.next_due(), Some(Duration::from_millis(1000)));
}

#[test]
fn a_page_has_so_many_timers_and_they_are_no_requests_that_wait() {
    let page = Typed::open(GuestLimits {
        max_in_flight: 1,
        ..GuestLimits::DEFAULT
    });
    // Asked for in one call, more than may wait for an answer.
    let all = (1..=17).map(|n| starts(n, 1000, false)).collect();
    let record = Output {
        batch: None,
        requests: all,
    };
    page.answer_with(&[AnswerRecord::Output(record.encode()), QUIET]);
    page.answer_with(&[QUIET]);
    assert!(page.driver.click(node(3)));
    run(page.driver.settle());
    assert_eq!(page.driver.state(), GuestState::Idle);
    let answer = said(&page.link.sent.borrow()[1].body);
    assert_eq!(answer, ["error 17"], "one too many");
    page.link.sent.borrow_mut().clear();
    page.at(1000);
    assert_eq!(
        page.hears().len(),
        32,
        "sixteen events, each with its answer"
    );
}

#[test]
fn a_host_without_a_clock_runs_no_timer() {
    let live = Live::open();
    let first = (BatchKind::Patch, ops("text 5 \"1\""));
    live.answer_with(&[output(first, vec![starts(1, 1000, true)]), QUIET]);
    live.answer_with(&[QUIET]);
    live.click_and_settle();
    assert_eq!(said(&live.sent()[1].body), ["error 1"]);
    assert_eq!(
        live.host.asked.borrow().len(),
        0,
        "it is no business of the host's"
    );
    assert_eq!(live.driver.next_due(), None);
}

#[test]
fn a_page_that_stopped_has_no_timer_due() {
    let page = Typed::open(GuestLimits::DEFAULT);
    page.asks(vec![starts(1, 1000, true)]);
    assert!(page.driver.stop(StopReason::Ended));
    page.at(1000);
    assert_eq!(page.driver.next_due(), None);
    assert!(!page.driver.tick());
}

// ---- what the page draws by itself ----------------------------------------------------------

/// The end of an answer of a page that watches something on its server.
const WATCHING: [AnswerRecord; 2] = [AnswerRecord::Watching, QUIET];

impl Live {
    /// Started, and its first answer said that it watches.
    fn watched() -> Self {
        let live = Self::with(true, ServerPageLimits::of(&GuestLimits::DEFAULT));
        live.answer_with(&WATCHING);
        run(live.driver.settle());
        assert!(live.driver.watches());
        assert!(
            !live.driver.has_work(),
            "nothing may ever come: it is no work"
        );
        live
    }

    /// The same, with a held request open: what listens to it, and what answers it.
    fn listening() -> (Self, Work, Pipe) {
        let live = Self::watched();
        let pipe = live.answer();
        let mut work = live.listen();
        assert!(poll_once(&mut work).is_none());
        assert_eq!(live.places(), [(1, 0)]);
        (live, work, pipe)
    }

    fn listen(&self) -> Work {
        let driver = self.driver.clone();
        Box::pin(async move { driver.listen().await })
    }

    /// Where the client was at each held request it sent.
    fn places(&self) -> Vec<(u64, u64)> {
        let number = |r: &ServerRequest, name| header(r, name)?.parse().ok();
        self.sent()
            .iter()
            .filter_map(|r| Some((number(r, HEADER_WAIT)?, number(r, HEADER_TAKEN)?)))
            .collect()
    }

    /// How long the timer made last is.
    fn last_timer(&self) -> Duration {
        self.link.timers.borrow().last().unwrap().0
    }
}

fn feed(pipe: &Pipe, records: &[AnswerRecord]) {
    pipe.push(&bytes_of(records));
}

#[test]
fn a_page_that_watches_leaves_a_request_with_its_server_and_shows_what_comes() {
    let (live, mut work, pipe) = Live::listening();
    let held = live.sent()[1].clone();
    let expected = [
        (HEADER_PAGE, TOKEN.to_owned()),
        (HEADER_WAIT, "1".to_owned()),
        (HEADER_TAKEN, "0".to_owned()),
    ];
    let headers = held.headers.iter().map(|(n, v)| (n.as_str(), v.clone()));
    assert_eq!(headers.collect::<Vec<_>>(), expected);
    assert_eq!((held.path, held.body.len()), (PAGE_PATH, 0));
    // An output is shown when it comes, not when the answer is over.
    let revision = live.driver.revision();
    feed(&pipe, &[patch(1)]);
    assert!(poll_once(&mut work).is_some());
    assert_eq!(live.shown(), "1");
    assert_ne!(live.driver.revision(), revision);
    assert_eq!(live.driver.state(), GuestState::Idle);
    assert!(!live.driver.has_work());
    // The next is asked for once this one is over, from where the client is then.
    let mut work = live.listen();
    assert!(poll_once(&mut work).is_none());
    assert_eq!(live.places(), [(1, 0)]);
    feed(&pipe, &WATCHING);
    pipe.close();
    let next = live.answer();
    assert!(poll_once(&mut work).is_none());
    assert_eq!(live.places(), [(1, 0), (1, 1)]);
    feed(&next, &[patch(2), patch(3)]);
    assert!(poll_once(&mut work).is_some());
    run(live.driver.listen());
    assert_eq!(live.shown(), "3");
    // Work that goes on after a change is asked for in the same way: the user did nothing.
    feed(&next, &[BUSY]);
    let last = live.answer();
    let mut work = live.listen();
    assert!(poll_once(&mut work).is_none());
    assert_eq!(live.places(), [(1, 0), (1, 1), (1, 3)]);
    assert!(!live.driver.has_work());
    // Until an answer says no more that the page watches.
    feed(&last, &[patch(4), QUIET]);
    assert!(poll_once(&mut work).is_some());
    run(live.driver.listen());
    assert!(!live.driver.watches());
    run(live.driver.listen());
    assert_eq!(live.sent().len(), 4);
    assert_eq!(live.shown(), "4");
}

#[test]
fn a_page_that_watches_nothing_sends_what_it_sent_before() {
    let live = Live::open();
    assert!(!live.driver.watches());
    run(live.driver.listen());
    live.answer_with(&[patch(1), QUIET]);
    live.click_and_settle();
    run(live.driver.listen());
    let [only] = &live.sent()[..] else {
        panic!("{:?}", live.sent())
    };
    let names: Vec<&str> = only.headers.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["content-type", HEADER_PAGE, HEADER_SEQ]);
}

#[test]
fn what_the_user_does_never_waits_for_a_held_request() {
    let (live, mut work, held) = Live::listening();
    live.click();
    assert!(
        poll_once(&mut work).is_some(),
        "there is something to settle"
    );
    let answer = live.answer();
    let mut settle = live.settle();
    assert!(poll_once(&mut settle).is_none());
    // It went up at once, and says where the client was.
    let click = live.sent()[2].clone();
    assert_eq!(header(&click, HEADER_SEQ).as_deref(), Some("2"));
    assert_eq!(header(&click, HEADER_TAKEN).as_deref(), Some("0"));
    assert_eq!(events_in(&click), 1);
    // The rest of the held answer is read to its end, and dropped: its connection is free again.
    assert!(!held.dropped());
    feed(&held, &[patch(7)]);
    held.close();
    assert!(poll_once(&mut settle).is_none());
    assert!(held.dropped());
    assert_eq!(
        live.shown(),
        "0",
        "nothing of an answer given up is applied"
    );
    feed(&answer, &[whole(8)]);
    feed(&answer, &WATCHING);
    assert!(poll_once(&mut settle).is_some());
    assert_eq!(live.shown(), "8");
    // The count started again at this request.
    let _next = live.answer();
    let mut work = live.listen();
    assert!(poll_once(&mut work).is_none());
    assert_eq!(live.places(), [(1, 0), (2, 1)]);
}

#[test]
fn an_answer_given_up_is_not_read_without_end() {
    // It never ends: it is let go of after so many bytes, or with its time.
    for by_size in [true, false] {
        let (live, _work, held) = Live::listening();
        let timer = live.link.timers.borrow().last().unwrap().1.clone();
        live.click();
        let _answer = live.answer();
        let mut settle = live.settle();
        assert!(poll_once(&mut settle).is_none());
        if by_size {
            for _ in 0..5 {
                assert!(!held.dropped());
                held.push(&[0; 64 << 10]);
                assert!(poll_once(&mut settle).is_none());
            }
        } else {
            assert!(!held.dropped());
            timer.set(true);
            assert!(poll_once(&mut settle).is_none());
        }
        assert!(held.dropped());
    }
}

#[test]
fn a_lost_events_request_after_a_held_one_says_the_same_again() {
    let (live, _work, held) = Live::listening();
    feed(&held, &[patch(1)]);
    run(live.driver.listen());
    live.click();
    live.script(Script::Fails);
    live.answer_with(&[whole(2), AnswerRecord::Watching, QUIET]);
    run(live.driver.settle());
    for tried in &live.sent()[2..] {
        assert_eq!(header(tried, HEADER_SEQ).as_deref(), Some("2"));
        assert_eq!(header(tried, HEADER_TAKEN).as_deref(), Some("1"));
    }
    assert_eq!(live.sent().len(), 4);
    let _next = live.answer();
    assert!(poll_once(&mut live.listen()).is_none());
    assert_eq!(live.places(), [(1, 0), (2, 1)]);
}

#[test]
fn a_held_request_that_is_lost_is_sent_again_after_pauses_that_grow() {
    let live = Live::watched();
    // Every way to lose one: no connection, one that breaks, an answer cut short, an error of
    // something before the server, a page of something else, and no answer in time.
    let broken = Pipe::default();
    broken.fail();
    let cut = Pipe::default();
    feed(&cut, &[AnswerRecord::Watching]);
    cut.close();
    for (n, lost) in [
        Script::Fails,
        Script::Answer(200, Some(MEDIA_OUTPUT), broken),
        Script::Answer(200, Some(MEDIA_OUTPUT), cut),
        Script::Answer(502, Some("text/html"), Pipe::default()),
        Script::Answer(200, Some("text/html"), Pipe::default()),
        Script::Never,
        Script::Fails,
        Script::Fails,
    ]
    .into_iter()
    .enumerate()
    {
        let never = matches!(lost, Script::Never);
        live.script(lost);
        let mut work = live.listen();
        if n == 0 {
            // The first is asked again at once.
            live.script(Script::Fails);
        }
        assert!(poll_once(&mut work).is_none());
        if never {
            assert_eq!(live.last_timer(), ANSWER_TIME);
            live.time_passes();
            assert!(poll_once(&mut work).is_none());
        }
        assert_eq!(live.sent().len(), 3 + n);
        let pause = Duration::from_secs(1 << n).min(LONGEST_PAUSE);
        assert_eq!(live.last_timer(), pause, "{n}");
        // The page is as it was, and nothing is sent before the pause is over.
        assert!(poll_once(&mut work).is_none());
        assert_eq!(live.sent().len(), 3 + n);
        assert_eq!(live.driver.state(), GuestState::Idle);
        assert_eq!(live.driver.banner(), None);
        live.time_passes();
    }
    // Then the server is there again, and the page did nothing meanwhile.
    let back = live.answer();
    feed(&back, &[whole(5)]);
    run(live.driver.listen());
    assert_eq!(live.shown(), "5");
    assert_eq!(live.places().last(), Some(&(1, 0)));
    // The next loss is a first one.
    back.close();
    let _next = live.answer();
    assert!(poll_once(&mut live.listen()).is_none());
    assert_eq!(live.places().last(), Some(&(1, 1)));
}

#[test]
fn a_click_goes_up_while_a_held_request_pauses() {
    let live = Live::watched();
    live.script(Script::Fails);
    live.script(Script::Fails);
    let mut work = live.listen();
    assert!(poll_once(&mut work).is_none());
    assert_eq!(live.last_timer(), Duration::from_secs(1));
    live.click();
    live.answer_with(&[patch(1), AnswerRecord::Watching, QUIET]);
    run(live.driver.settle());
    assert_eq!(live.numbers(), ["1", "2"]);
    assert_eq!(live.shown(), "1");
    // An answer came: the held request after it does not wait for the pause.
    let _next = live.answer();
    assert!(poll_once(&mut live.listen()).is_none());
    assert_eq!(live.places().last(), Some(&(2, 1)));
}

#[test]
fn what_the_server_says_to_a_held_request_is_what_it_means_to_the_page() {
    // The page is over.
    for (status, over) in [
        (STATUS_UNKNOWN_PAGE, StopReason::ServerGone),
        (
            STATUS_REFUSED,
            StopReason::ServerRefused("it refused this page's request".into()),
        ),
    ] {
        let live = Live::watched();
        live.script(Script::Answer(status, None, Pipe::default()));
        run(live.driver.listen());
        assert_eq!(live.stopped(), over);
        assert!(!live.driver.watches());
    }
    // It lives on, and holds nothing until an answer says again that it watches.
    for status in [400, 404, 405, STATUS_OLD_SEQ, 429] {
        let live = Live::watched();
        live.script(Script::Answer(status, None, Pipe::default()));
        run(live.driver.listen());
        assert_eq!(live.driver.state(), GuestState::Idle);
        assert!(!live.driver.watches());
        live.answer_with(&[patch(1), AnswerRecord::Watching, QUIET]);
        live.click_and_settle();
        assert!(live.driver.watches());
        assert_eq!(live.shown(), "1");
    }
}

#[test]
fn a_held_answer_is_trusted_no_more_than_another() {
    for (records, over) in [
        (vec![0x02, 0x01, 0xff], "malformed"),
        (vec![0x08, 0x00], "malformed"),
        (vec![0x04, 0x01, 0x09], "malformed"),
        (
            bytes_of(&[AnswerRecord::Ended {
                kind: ended::REFUSED,
                message: "signed out".into(),
            }]),
            "refused",
        ),
        (
            bytes_of(&[AnswerRecord::Ended {
                kind: ended::EVICTED,
                message: "too many".into(),
            }]),
            "ended",
        ),
    ] {
        let (live, mut work, pipe) = Live::listening();
        pipe.push(&records);
        assert!(poll_once(&mut work).is_some());
        let said = match live.stopped() {
            StopReason::MalformedOutput(_) => "malformed",
            StopReason::ServerRefused(m) if m == "signed out" => "refused",
            StopReason::ServerEnded(m) if m == "too many" => "ended",
            other => panic!("{other:?}"),
        };
        assert_eq!(said, over);
        assert_eq!(live.shown(), "0", "the last frame stays");
        assert!(pipe.dropped());
    }
}

#[test]
fn a_patch_the_page_cannot_take_is_made_good_by_the_next_request() {
    let (live, mut work, pipe) = Live::listening();
    let nowhere = (BatchKind::Patch, ops("text 40 \"1\""));
    feed(&pipe, &[output(nowhere, Vec::new())]);
    assert!(poll_once(&mut work).is_some());
    assert_eq!(live.shown(), "0");
    assert!(live.driver.has_work(), "it asks for the whole page");
    live.answer_with(&[whole(3), AnswerRecord::Watching, QUIET]);
    run(live.driver.settle());
    assert_eq!(live.shown(), "3");
    let asked = decode_input(&live.sent()[2].body).unwrap();
    assert_eq!(asked, [Input::Resync]);
    assert_eq!(header(&live.sent()[2], HEADER_TAKEN).as_deref(), Some("1"));
}

#[test]
fn a_page_nobody_sees_holds_no_request() {
    let live = Live::watched();
    live.driver.set_shown(false);
    let mut work = live.listen();
    assert!(poll_once(&mut work).is_none());
    assert!(live.places().is_empty());
    live.driver.set_shown(true);
    let pipe = live.answer();
    assert!(poll_once(&mut work).is_none());
    assert_eq!(live.places(), [(1, 0)]);
    // One that is open when the page is hidden runs to its end, and none follows it.
    live.driver.set_shown(false);
    feed(&pipe, &[patch(1)]);
    assert!(poll_once(&mut work).is_some());
    assert_eq!(live.shown(), "1");
    feed(&pipe, &WATCHING);
    let mut work = live.listen();
    assert!(poll_once(&mut work).is_none());
    assert_eq!(live.places(), [(1, 0)]);
    assert!(pipe.dropped());
    // What the user does reaches it all the same (a key, a reader).
    live.answer_with(&[patch(2), AnswerRecord::Watching, QUIET]);
    live.click();
    assert!(poll_once(&mut work).is_some());
    run(live.driver.settle());
    assert_eq!(live.shown(), "2");
    // Shown again, it asks for what it missed at once.
    let mut work = live.listen();
    assert!(poll_once(&mut work).is_none());
    live.driver.set_shown(true);
    live.answer_with(&[whole(9)]);
    assert!(poll_once(&mut work).is_some());
    assert_eq!(live.shown(), "9");
    // A page hidden before it started holds nothing either.
    let live = Live::unstarted(true, ServerPageLimits::of(&GuestLimits::DEFAULT));
    live.driver.set_shown(false);
    live.answer_with(&WATCHING);
    run(live.driver.settle());
    assert!(poll_once(&mut live.listen()).is_none());
    assert!(live.places().is_empty());
}

#[test]
fn a_page_that_is_left_lets_go_of_its_held_request_at_once() {
    let link = Rc::new(Link::default());
    let limits = ServerPageLimits::of(&GuestLimits::DEFAULT);
    let page = RemotePage::new(link.clone(), page_start(true), limits);
    let live = Live::driving(link, page.module());
    live.answer_with(&WATCHING);
    run(live.driver.settle());
    let held = live.answer();
    let mut work = live.listen();
    let woken = Arc::new(Woken::default());
    let waker = Waker::from(woken.clone());
    let mut cx = Context::from_waker(&waker);
    assert!(work.as_mut().poll(&mut cx).is_pending());
    page.leave();
    assert!(held.dropped());
    assert_eq!(live.link.left.borrow().len(), 1);
    assert!(woken.0.load(Ordering::SeqCst), "what listens is told");
    assert!(poll_once(&mut work).is_some());
    run(live.driver.listen());
    assert_eq!(live.sent().len(), 2, "nothing is sent after it");
    // Dropped, a page does the same.
    let (live, work, held) = Live::listening();
    let link = live.link.clone();
    drop((live, work));
    assert!(held.dropped());
    assert_eq!(link.left.borrow().len(), 1);
}

#[test]
fn a_request_of_the_page_that_comes_by_itself_is_carried_out() {
    let (live, mut work, pipe) = Live::listening();
    let ask = Request {
        number: NonZeroU32::new(1).unwrap(),
        command: Command::StoreGet { key: "k".into() },
    };
    let batch = (BatchKind::Patch, ops("text 5 \"1\""));
    feed(&pipe, &[output(batch, vec![ask])]);
    assert!(poll_once(&mut work).is_some());
    assert_eq!(*live.host.asked.borrow(), [1]);
    assert!(live.driver.has_work(), "its answer goes up");
    live.answer_with(&WATCHING);
    run(live.driver.settle());
    let sent = live.sent()[2].clone();
    assert!(matches!(
        &decode_input(&sent.body).unwrap()[..],
        [Input::Response(r)] if r.request.get() == 1
    ));
    assert_eq!(header(&sent, HEADER_TAKEN).as_deref(), Some("1"));
}

/// Whether it was woken.
#[derive(Default)]
struct Woken(AtomicBool);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// A host that never answers what the page asks of it.
struct Silent;

impl GuestHost for Silent {
    fn begin(&self, _: Request) -> Begun {
        Begun::Later(Box::pin(std::future::pending()))
    }

    fn log(&self, _: Logs) {}
}

/// A page whose first answer changed it to 1, asked its host, which never answers, for
/// something, and said that it watches; and the work that settles it, which waits for that
/// answer. The next request, the one it leaves with its server, is answered through the pipe.
fn asking() -> (Live, Work, Pipe) {
    let link = Rc::new(Link::default());
    let limits = ServerPageLimits::of(&GuestLimits::DEFAULT);
    let module = remote_module(link.clone(), page_start(true), limits);
    let live = Live::driving(link.clone(), module.clone());
    let setup = GuestSetup {
        page: PageId(1),
        origin: "http://site.test".into(),
        info: GuestPageInfo::default(),
        granted: vec![Capability::OriginKvStore],
        limits: GuestLimits::DEFAULT,
        max_input_bytes: 1 << 20,
    };
    let driver = Rc::new(GuestDriver::compiled(module, setup, Rc::new(Silent)));
    let live = Live { driver, ..live };
    let ask = Request {
        number: NonZeroU32::new(1).unwrap(),
        command: Command::StoreGet { key: "k".into() },
    };
    let batch = (BatchKind::Patch, ops("text 5 \"1\""));
    live.answer_with(&[output(batch, vec![ask]), AnswerRecord::Watching, QUIET]);
    let held = live.answer();
    let mut settle = live.settle();
    // It waits for the answer to its request, and for a change beside it.
    assert!(poll_once(&mut settle).is_none());
    assert_eq!(live.places(), [(1, 1)]);
    (live, settle, held)
}

#[test]
fn what_the_page_draws_by_itself_does_not_wait_for_a_request_of_its_own() {
    let (live, mut settle, held) = asking();
    feed(&held, &[patch(2)]);
    assert!(poll_once(&mut settle).is_none());
    assert_eq!(live.shown(), "2");
    // Who listens beside it leaves that to it.
    let mut listen = live.listen();
    assert!(poll_once(&mut listen).is_none());
    drop(settle);
    assert!(poll_once(&mut listen).is_some(), "there is work to settle");
}

#[test]
fn a_held_answer_that_says_nothing_for_long_lets_the_thread_go_and_keeps_its_time_bound() {
    let (live, mut work, held) = Live::listening();
    for chunk in nothing(3) {
        held.push(&chunk);
    }
    feed(&held, &[patch(1)]);
    for _ in 0..3 {
        assert_eq!(poll_turn(&mut work), Turn::GoesOn);
        assert_eq!(live.shown(), "0");
    }
    assert!(poll_once(&mut work).is_some());
    assert_eq!(live.shown(), "1");
    // However much comes, it is given up at its time, and what it took is asked for no more.
    for chunk in nothing(3) {
        held.push(&chunk);
    }
    live.link.timers.borrow().last().unwrap().1.set(true);
    let _next = live.answer();
    assert!(poll_once(&mut live.listen()).is_none());
    assert!(held.dropped());
    assert_eq!(live.places(), [(1, 0), (1, 1)]);
}

#[test]
fn what_the_page_draws_by_itself_is_shown_one_output_at_a_turn() {
    // While a request of the page waits, and while none does.
    let (asking, settle, held) = asking();
    let (watching, _work, other) = Live::listening();
    let driver = watching.driver.clone();
    let listens: Work = Box::pin(async move {
        loop {
            driver.listen().await;
        }
    });
    for (live, mut work, held) in [(asking, settle, held), (watching, listens, other)] {
        // An output that says nothing is no turn.
        let nothing = AnswerRecord::Output(Vec::new());
        let outputs = [patch(2), patch(3), nothing.clone(), nothing, patch(4)];
        feed(&held, &outputs);
        let (shown, end) = turns_of(&live, &mut work);
        assert_eq!(shown, ["2", "3", "4"]);
        assert_eq!(end, Turn::Waits);
        // The next request is held as soon as the answer is over, and what answers that follows
        // nothing.
        feed(&held, &WATCHING);
        feed(&live.answer(), &[patch(5)]);
        assert_eq!(turns_of(&live, &mut work), (vec!["5".into()], Turn::Waits));
    }
}

#[test]
fn what_the_page_takes_to_show_an_answer_is_no_time_of_its_server() {
    let bound = |live: &Live| {
        let timers = live.link.timers.borrow();
        assert_eq!(timers.last().unwrap().0, ANSWER_TIME);
        timers.last().unwrap().1.clone()
    };
    let live = Live::open();
    let pipe = live.answer();
    for n in 1..4 {
        pipe.push(&bytes_of(&[patch(n)]));
    }
    live.click();
    let mut work = live.settle();
    for n in ["1", "2"] {
        assert_eq!(poll_turn(&mut work), Turn::GoesOn);
        assert_eq!(live.shown(), n);
        live.time_passes();
    }
    // From there on the server has its time again, and an output that says nothing gives it no more.
    assert_eq!(poll_turn(&mut work), Turn::Waits);
    assert_eq!(live.shown(), "3");
    let last = bound(&live);
    pipe.push(&bytes_of(&[AnswerRecord::Output(Vec::new())]));
    assert!(poll_on(&mut work).is_none());
    last.set(true);
    let _again = live.answer();
    assert_eq!(poll_turn(&mut work), Turn::Waits);
    assert!(pipe.dropped());
    assert_eq!(live.numbers(), ["1", "1"]);

    // So it is with what the page draws by itself.
    let (live, mut work, held) = Live::listening();
    feed(&held, &[patch(1), patch(2)]);
    let first = bound(&live);
    assert_eq!(poll_turn(&mut work), Turn::Over);
    first.set(true);
    let mut work = live.listen();
    assert_eq!(poll_turn(&mut work), Turn::GoesOn);
    live.time_passes();
    assert_eq!(poll_turn(&mut work), Turn::Over);
    assert_eq!(live.shown(), "2");
    let mut work = live.listen();
    assert_eq!(poll_turn(&mut work), Turn::Waits);
    bound(&live).set(true);
    let _again = live.answer();
    assert_eq!(poll_turn(&mut work), Turn::Waits);
    assert!(held.dropped());
    assert_eq!(live.places(), [(1, 0), (1, 2)]);
}

// ---- what the browser owns, and what comes by itself ----------------------------------------

/// A page of what the user changes without its server hearing of it: a text input with a quiet
/// time (2), and a disclosure with no report (4) of a box (6); it shows a number (5).
const OWNED: &str = "create 1 box\ncreate 2 text_input fallback=text\n\
                     set 2 report=edit quiet_time=300\ninsert 1 0 2\n\
                     create 4 disclosure fallback=box\nset 4 toggles=\"more\"\ninsert 1 1 4\n\
                     create 6 box\nset 6 key=\"more\"\ninsert 1 2 6\n\
                     create 5 text\ntext 5 \"0\"\ninsert 1 3 5\nroot 1";

#[test]
fn what_comes_by_itself_takes_nothing_from_the_user() {
    // As a patch, and as the snapshot that makes good what was lost.
    for batch in [
        (
            BatchKind::Patch,
            ops("set 2 edits=0\ntext 2 \"theirs\"\nset 4 checked=false edits=0\ntext 5 \"1\""),
        ),
        (
            BatchKind::Snapshot,
            ops(&OWNED.replace("text 5 \"0\"", "text 5 \"1\"")),
        ),
    ] {
        let page = Typed::showing(OWNED, true, GuestLimits::DEFAULT);
        page.answer_with(&WATCHING);
        run(page.driver.settle());
        let held = page.answer();
        let driver = page.driver.clone();
        let mut work: Work = Box::pin(async move { driver.listen().await });
        assert!(poll_once(&mut work).is_none());
        // The user types, and opens the disclosure: the server hears of neither yet.
        page.types("ann");
        assert_eq!(page.driver.act(Action::Toggle(node(4))), Ok(true));
        assert_eq!(page.driver.act(Action::Focus(node(2))), Ok(true));
        page.at(100);
        page.types("anna");
        assert!(!page.driver.has_work());
        assert_eq!(page.driver.next_due(), Some(Duration::from_millis(300)));
        // What the page draws by itself is shown, and leaves both as the user has them.
        feed(&held, &[output(batch, Vec::new())]);
        feed(&held, &WATCHING);
        assert!(poll_once(&mut work).is_some());
        let shown = |n| page.driver.shown(node(n));
        let tree = page.driver.tree();
        assert_eq!(tree.get(node(5)).unwrap().text(), Some("1"));
        assert_eq!(shown(2), Some(ControlValue::Text("anna".into())));
        assert_eq!(shown(4), Some(ControlValue::Checked(true)));
        assert_eq!(page.driver.focus().node(), Some(node(2)));
        // The report waits as long as it had to: the pause is the user's.
        assert_eq!(page.driver.next_due(), Some(Duration::from_millis(300)));
        page.at(400);
        assert!(page.driver.tick());
        page.answer_with(&WATCHING);
        run(page.driver.settle());
        assert_eq!(
            page.events().last().unwrap(),
            &[Event::Value {
                node: node(2),
                edits: 2,
                value: "anna".into()
            }]
        );
    }
}

/// A page that watches, with a held request open: what listens to it, and what answers it.
fn heard(page: &Typed) -> (Work, Pipe) {
    page.answer_with(&WATCHING);
    run(page.driver.settle());
    let held = page.answer();
    let mut work = listening(page);
    assert!(poll_once(&mut work).is_none());
    (work, held)
}

fn listening(page: &Typed) -> Work {
    let driver = page.driver.clone();
    Box::pin(async move { driver.listen().await })
}

#[test]
fn a_timer_that_comes_by_itself_runs_beside_the_request_that_is_held() {
    let page = Typed::showing(TYPED, true, GuestLimits::DEFAULT);
    let (mut work, held) = heard(&page);
    page.at(5000);
    let asks = Output {
        batch: None,
        requests: vec![starts(1, 1000, true)],
    };
    feed(&held, &[AnswerRecord::Output(asks.encode())]);
    assert!(poll_once(&mut work).is_some());
    assert_eq!(page.driver.next_due(), Some(Duration::from_millis(1000)));
    assert!(
        !page.driver.has_work(),
        "it runs, and that is no work of the page's"
    );
    // Its time comes while the page is listened to: that ends the wait, and the event goes up as
    // any does, with how far the client was.
    let mut work = listening(&page);
    assert!(poll_once(&mut work).is_none());
    page.at(6000);
    assert!(page.driver.tick());
    assert!(poll_once(&mut work).is_some());
    page.answer_with(&WATCHING);
    run(page.driver.settle());
    let last = page.link.sent.borrow().last().unwrap().clone();
    assert_eq!(said(&last.body), ["timer 1"]);
    assert_eq!(header(&last, HEADER_SEQ).as_deref(), Some("2"));
    assert_eq!(header(&last, HEADER_TAKEN).as_deref(), Some("1"));
    // Both go on. Out of sight neither does, and in sight again both do, the timer once.
    let held = page.answer();
    let mut work = listening(&page);
    assert!(poll_once(&mut work).is_none());
    feed(&held, &WATCHING);
    held.close();
    page.driver.set_shown(false);
    assert!(poll_once(&mut work).is_none());
    page.at(60_000);
    let sent = page.link.sent.borrow().len();
    assert_eq!((page.driver.tick(), page.driver.next_due()), (false, None));
    assert!(poll_once(&mut work).is_none());
    assert_eq!(page.link.sent.borrow().len(), sent);
    page.driver.set_shown(true);
    assert_eq!(page.driver.next_due(), Some(Duration::ZERO));
    assert!(page.driver.tick());
    assert!(poll_once(&mut work).is_some());
    page.answer_with(&WATCHING);
    run(page.driver.settle());
    let last = page.link.sent.borrow().last().unwrap().clone();
    assert_eq!(said(&last.body), ["timer 1"]);
}

/// A page of a text input (2), a disclosure (4) of a dialog (6) with a button (7), and a number
/// (5).
const ASKING: &str = "create 1 box\ncreate 2 text_input fallback=text\n\
                      set 2 report=done\ninsert 1 0 2\n\
                      create 4 disclosure fallback=box\nset 4 toggles=\"sure\"\ninsert 1 1 4\n\
                      create 6 dialog fallback=box\nset 6 key=\"sure\"\n\
                      create 7 button fallback=box\nset 7 clickable=true\ninsert 6 0 7\ninsert 1 2 6\n\
                      create 5 text\ntext 5 \"0\"\ninsert 1 3 5\nroot 1";

impl Typed {
    /// The dialogs, popovers and menus that are open, and what has the focus.
    fn over(&self) -> (Vec<NodeId>, Option<NodeId>) {
        let controls = self.driver.controls();
        let open = controls.open_overlays().collect();
        (open, controls.focus().node())
    }
}

#[test]
fn what_comes_by_itself_leaves_what_the_user_opened_and_the_focus_in_it() {
    for batch in [
        (BatchKind::Patch, ops("text 5 \"1\"")),
        (
            BatchKind::Snapshot,
            ops(&ASKING.replace("text 5 \"0\"", "text 5 \"1\"")),
        ),
    ] {
        let page = Typed::showing(ASKING, true, GuestLimits::DEFAULT);
        let (mut work, held) = heard(&page);
        assert_eq!(page.driver.act(Action::Focus(node(4))), Ok(true));
        assert_eq!(page.driver.act(Action::Activate(node(4))), Ok(true));
        assert_eq!(page.over(), (vec![node(6)], Some(node(7))));
        assert!(!page.driver.has_work(), "the server hears nothing of it");
        let moves = page.driver.controls().focus_moves();
        feed(&held, &[output(batch, Vec::new())]);
        assert!(poll_once(&mut work).is_some());
        let tree = page.driver.tree();
        assert_eq!(tree.get(node(5)).unwrap().text(), Some("1"));
        assert_eq!(page.over(), (vec![node(6)], Some(node(7))));
        assert_eq!(page.driver.controls().focus_moves(), moves);
        // What it takes away is gone, open or not, and the focus with it.
        let mut work = listening(&page);
        assert!(poll_once(&mut work).is_none());
        let gone = (BatchKind::Patch, ops("remove 6\nremove 4"));
        feed(&held, &[output(gone, Vec::new())]);
        assert!(poll_on(&mut work).is_some());
        assert_eq!(page.driver.banner(), None);
        assert_eq!(page.over(), (vec![], None));
    }
}

#[test]
fn a_dialog_that_opens_by_itself_gives_the_focus_back_to_what_had_it() {
    let page = Typed::showing(ASKING, true, GuestLimits::DEFAULT);
    let (mut work, held) = heard(&page);
    page.types("an");
    let opens = (BatchKind::Patch, ops("set 4 checked=true edits=0"));
    feed(&held, &[output(opens, Vec::new())]);
    assert!(poll_once(&mut work).is_some());
    assert_eq!(page.over(), (vec![node(6)], Some(node(7))));
    assert_eq!(page.driver.act(Action::Dismiss(node(6))), Ok(true));
    assert_eq!(page.over(), (vec![], Some(node(2))));
    let text = ControlValue::Text("an".into());
    assert_eq!(page.driver.shown(node(2)), Some(text));
}
