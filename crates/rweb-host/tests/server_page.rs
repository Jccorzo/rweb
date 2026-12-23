//! The rules of a page driven by its server ([`rweb_host::server_page`]), with nothing under
//! them: a scripted link in place of a network, and the guest driver above. A counter whose
//! logic is the test's stands for the page: node 3 is its button, node 5 the number it shows.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::num::NonZeroU32;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use rweb_host::guest::{
    Begun, GuestDriver, GuestHost, GuestLimits, GuestModule, GuestPageInfo, GuestSetup, GuestState,
    StopReason,
};
use rweb_host::server_page::{
    ANSWER_TIME, AnswerBody, Opened, RemotePage, ServerAnswer, ServerLink, ServerPageLimits,
    ServerPageStart, ServerRequest, open, remote_module, stream_headers,
};
use rweb_host::{LocalFuture, PageId};
use rweb_protocol::caps::CapabilityMask;
use rweb_protocol::frame::{Compressed, Frame, FrameEncoder, StreamFlags};
use rweb_protocol::http::{ACCEPT_PLAIN_FRAMES, HEADER_GUESTS, HEADER_MODE, MEDIA_FRAME};
use rweb_protocol::payload::{
    GuestBytes, GuestModule as Announced, RouteHeader, ServerError, ServerPage,
};
use rweb_protocol::server_page::{
    HEADER_LEAVE, HEADER_PAGE, HEADER_SEQ, MEDIA_INPUT, MEDIA_OUTPUT, PAGE_PATH, PageToken,
    STATUS_OLD_SEQ, STATUS_REFUSED, STATUS_UNKNOWN_PAGE,
};
use rweb_protocol::{Capability, FrameLimits};
use rweb_view::guest::answer::{AnswerRecord, ended};
use rweb_view::guest::{Command, Input, Logs, Output, Request, Response, decode_input};
use rweb_view::vocab::Outcome;
use rweb_view::{
    Action, BatchKind, Controls, Event, Limits, NodeId, RowRange, Tree, decode_events, encode,
    parse_ops,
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

/// Drives `work`, which has all it waits for, to its end.
fn run(work: impl Future<Output = ()>) {
    let mut work: Pin<Box<_>> = Box::pin(work);
    let done = work.as_mut().poll(&mut Context::from_waker(Waker::noop()));
    assert!(done.is_ready(), "it waits for something");
}

// ---- the page -------------------------------------------------------------------------------

/// The page's host: notes the requests it was asked to carry out, and answers each at once.
#[derive(Default)]
struct Host(RefCell<Vec<u32>>);

impl GuestHost for Host {
    fn begin(&self, request: Request) -> Begun {
        self.0.borrow_mut().push(request.number.get());
        Begun::Now(Response::new(request.number, Outcome::Ok, Vec::new()))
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
    assert_eq!(named("accept").as_deref(), Some(ACCEPT_PLAIN_FRAMES));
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
    // What every server takes in one request (docs/PROTOCOL.md, section 11.2).
    const TAKEN: u32 = 2048;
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
            assert!(poll_once(work).is_none(), "{self:?}");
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
        assert!(poll_once(&mut work).is_some(), "{loss:?}");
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
        assert!(poll_once(&mut work).is_some(), "{loss:?}");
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
    assert!(poll_once(&mut work).is_some());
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
    assert_eq!(*live.host.0.borrow(), [4, 5]);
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
    assert_eq!(timers, [limits.answer_time; 2]);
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
        let link = Rc::new(Link::default());
        let start = ServerPageStart {
            frame: ops(TYPED),
            ..page_start(false)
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
        live.host.0.borrow().len(),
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
