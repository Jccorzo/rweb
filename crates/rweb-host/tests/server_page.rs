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
    Begun, GuestDriver, GuestHost, GuestLimits, GuestPageInfo, GuestSetup, GuestState, StopReason,
};
use rweb_host::server_page::{
    AnswerBody, ServerAnswer, ServerLink, ServerPageLimits, ServerPageStart, ServerRequest,
    remote_module,
};
use rweb_host::{LocalFuture, PageId};
use rweb_protocol::Capability;
use rweb_protocol::server_page::{
    HEADER_LEAVE, HEADER_PAGE, HEADER_SEQ, MEDIA_INPUT, MEDIA_OUTPUT, PAGE_PATH, PageToken,
    STATUS_OLD_SEQ, STATUS_REFUSED, STATUS_UNKNOWN_PAGE,
};
use rweb_view::guest::answer::{AnswerRecord, ended};
use rweb_view::guest::{Command, Input, Logs, Output, Request, Response, decode_input};
use rweb_view::vocab::Outcome;
use rweb_view::{BatchKind, NodeId, encode, parse_ops};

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
        let host = Rc::new(Host::default());
        let start = ServerPageStart {
            token: PageToken::parse(TOKEN).unwrap(),
            frame: snapshot(0),
            busy,
        };
        let setup = GuestSetup {
            page: PageId(1),
            origin: "http://site.test".into(),
            info: GuestPageInfo::default(),
            granted: vec![Capability::OriginKvStore],
            limits: GuestLimits::DEFAULT,
            max_input_bytes: 1 << 20,
        };
        let module = remote_module(link.clone(), start, limits);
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
