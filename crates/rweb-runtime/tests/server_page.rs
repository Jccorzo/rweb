//! A page driven by its server, seen from the browser's side: its events go up one request at
//! a time and in order, a lost answer is asked for again with the same number and nothing is
//! applied twice, a server that no longer has the page (or refuses the user, or stops
//! answering, or answers out of the contract) leaves the last frame with why, and what comes
//! down is checked as any guest's output. The server is scripted by hand; the page's outputs
//! are real: the SDK's guest side runs natively, fed with what the client sent up.

// `#[page]` tests the app's `ssr` feature, which this crate does not have.
#![allow(unexpected_cfgs)]

mod support;

use std::cell::{Cell, RefCell};
use std::num::NonZeroU32;
use std::rc::Rc;
use std::time::Duration;

use rweb::guest::{GuestPageDef, GuestRuntime};
use rweb::prelude::*;
use rweb_protocol::payload::{RouteHeader, ServerPage};
use rweb_protocol::server_page::{
    HEADER_LEAVE, HEADER_PAGE, HEADER_SEQ, MEDIA_INPUT, MEDIA_OUTPUT, PAGE_PATH, PageToken,
    STATUS_OLD_SEQ, STATUS_REFUSED, STATUS_UNKNOWN_PAGE,
};
use rweb_protocol::{Capability, CapabilityMask, Frame, FrameEncoder};
use rweb_runtime::guest::{GuestEngine, GuestPage, GuestPageInfo, GuestState, StopReason};
use rweb_runtime::server_page::{MAX_DEPARTURES, ServerPageStart};
use rweb_runtime::tab::{HeldRuns, NoGuest, TabError, TabState};
use rweb_runtime::transport::{FetchError, Fetcher, LocalFuture, Request, Response, TransferKind};
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use rweb_view::guest::answer::{AnswerRecord, ended};
use rweb_view::guest::{Command, Input, Output, Start, decode_input, decode_output, encode_input};
use rweb_view::{BatchKind, NodeId};
use support::*;

const TOKEN: &str = "a-token-of-the-test";

/// A counter: `add` adds one.
#[page("/count/{start}")]
pub fn counter(start: u64, window: &mut Window, cx: &mut App) -> Div {
    let n = window.use_keyed_state("n", cx, |_, _| start);
    let text = n.read(cx).to_string();
    v_flex()
        .id("root")
        .child(div().id("n").child(text))
        .child(div().id("add").child("+").on_click(move |_, _, cx| {
            n.update(cx, |n, cx| {
                *n += 1;
                cx.notify();
            });
        }))
}

static PAGES: &[GuestPageDef] = &[__rweb_guest_page_counter];

/// The page as its server runs it.
struct Native(GuestRuntime);

impl Native {
    /// Started; its first output.
    fn start() -> (Self, Output) {
        let mut rt = GuestRuntime::new(PAGES);
        let out = rt
            .start(&encode_input(&[Input::Start(Start {
                contract: rweb_view::guest::CONTRACT,
                level: Some(rweb_view::vocab::LEVEL),
                origin: Some(ORIGIN.into()),
                route: Some("/count/{start}".into()),
                path: Some("/count/0".into()),
                params: Some(vec![("start".into(), "0".into())]),
                grants: Some(vec![]),
                input: None,
            })]))
            .unwrap();
        (Self(rt), decode_output(&out, 64).unwrap())
    }

    /// The output record of handling `body`.
    fn handle(&mut self, body: &[u8]) -> AnswerRecord {
        AnswerRecord::Output(self.0.input(body).unwrap())
    }

    /// The output record of a snapshot of the page as it is now.
    fn snapshot(&mut self) -> AnswerRecord {
        self.handle(&encode_input(&[Input::Resync]))
    }
}

const QUIET: AnswerRecord = AnswerRecord::End { busy: false };
const BUSY: AnswerRecord = AnswerRecord::End { busy: true };

/// An open page driven by a scripted server.
struct Live {
    server: Server,
    rt: Runtime,
    page: Rc<GuestPage>,
    native: Native,
}

fn token() -> PageToken {
    PageToken::parse(TOKEN).unwrap()
}

fn info(caps: &[Capability]) -> GuestPageInfo {
    GuestPageInfo {
        route: "/count/{start}".into(),
        path: "/count/0".into(),
        params: vec![("start".into(), "0".into())],
        capabilities: caps.to_vec(),
        input: Vec::new(),
    }
}

impl Live {
    fn open() -> Self {
        Self::open_with(RuntimeLimits::DEFAULT, false, &[])
    }

    fn open_with(limits: RuntimeLimits, busy: bool, caps: &[Capability]) -> Self {
        let server = Server::default();
        let rt = Runtime::new(Rc::new(server.clone()), Rc::new(DefaultEmbedder), limits);
        let (native, first) = Native::start();
        let Some((BatchKind::Snapshot, frame)) = first.batch else {
            panic!("no first frame")
        };
        let start = ServerPageStart {
            token: token(),
            frame,
            busy,
        };
        let page = Rc::new(rt.open_server_page(ORIGIN, info(caps), start).unwrap());
        run(page.start());
        assert_eq!(page.state(), GuestState::Idle);
        Self {
            server,
            rt,
            page,
            native,
        }
    }

    /// The next events request is answered 200 with what the returned pipe is fed.
    fn answer(&self) -> Pipe {
        let (mut answer, pipe) = Answer::fed();
        answer.headers = vec![("content-type".into(), MEDIA_OUTPUT.into())];
        self.server.answer(PAGE_PATH, answer);
        pipe
    }

    /// The next events request is answered 200 with `records`, whole.
    fn answer_with(&self, records: &[AnswerRecord]) {
        self.answer_bytes(&bytes_of(records));
    }

    fn answer_bytes(&self, bytes: &[u8]) {
        let pipe = self.answer();
        pipe.push(bytes);
        pipe.close();
    }

    fn answer_status(&self, status: u16) {
        self.server
            .answer(PAGE_PATH, Answer::full(status, "text/plain", b""));
    }

    fn node(&self, key: &str) -> NodeId {
        self.page
            .tree()
            .walk()
            .find(|(_, n, _)| n.props().key() == Some(key))
            .map(|(id, _, _)| id)
            .unwrap()
    }

    fn click(&self) -> bool {
        self.page.click(self.node("add"))
    }

    /// The page's tasks, as an embedder drives them.
    fn tasks(&self) -> LocalFuture<()> {
        let page = self.page.clone();
        Box::pin(async move { page.settle().await })
    }

    /// The number shown.
    fn shown(&self) -> String {
        let tree = self.page.tree();
        let n = tree.get(self.node("n")).unwrap();
        let text = n.children().iter().next().unwrap();
        tree.get(*text).unwrap().text().unwrap().to_owned()
    }

    fn sent(&self) -> Vec<Request> {
        let sent = self.server.requests.borrow();
        sent.iter()
            .filter(|r| r.url.ends_with(PAGE_PATH))
            .cloned()
            .collect()
    }

    /// The numbers of the events requests sent, in order.
    fn numbers(&self) -> Vec<String> {
        self.sent()
            .iter()
            .filter_map(|r| header(r, HEADER_SEQ))
            .collect()
    }

    /// Clicks, and drives the page until it has nothing to do.
    fn click_and_settle(&self) {
        assert!(self.click());
        run(self.page.settle());
    }

    fn stopped(&self) -> StopReason {
        match self.page.state() {
            GuestState::Stopped(r) => r,
            other => panic!("not stopped: {other:?}"),
        }
    }

    /// The page stopped, its last frame (showing `n`) is there, and it takes no input.
    fn assert_over(&self, n: &str) {
        self.stopped();
        assert_eq!(self.shown(), n);
        assert!(self.page.banner().is_some(), "no notice");
        let sent = self.sent().len();
        self.click();
        run(self.page.settle());
        assert_eq!(self.sent().len(), sent, "an ended page sent something");
    }
}

fn header(r: &Request, name: &str) -> Option<String> {
    r.headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.clone())
}

fn bytes_of(records: &[AnswerRecord]) -> Vec<u8> {
    let mut out = Vec::new();
    for r in records {
        r.encode(&mut out);
    }
    out
}

/// How many event records `r`'s body holds.
fn events_in(r: &Request) -> usize {
    decode_input(&r.body)
        .unwrap()
        .iter()
        .filter(|i| matches!(i, Input::Events(_)))
        .count()
}

// ---- the exchange ---------------------------------------------------------------------------

#[test]
fn an_events_request_carries_the_token_a_number_and_the_input_records() {
    let mut l = Live::open();
    assert!(l.sent().is_empty(), "the first frame needs no request");
    let pipe = l.answer();
    assert!(l.click());
    let mut tasks = l.tasks();
    assert!(poll_once(&mut tasks).is_none());
    let r = l.sent().remove(0);
    assert_eq!(r.url, format!("{ORIGIN}{PAGE_PATH}"));
    assert_eq!(header(&r, HEADER_PAGE).as_deref(), Some(TOKEN));
    assert_eq!(header(&r, HEADER_SEQ).as_deref(), Some("1"));
    assert_eq!(header(&r, "origin").as_deref(), Some(ORIGIN));
    assert_eq!(header(&r, "content-type").as_deref(), Some(MEDIA_INPUT));
    assert!(!r.idempotent, "the fetcher never repeats it by itself");
    assert_eq!(events_in(&r), 1);
    pipe.push(&bytes_of(&[l.native.handle(&r.body), QUIET]));
    assert!(poll_once(&mut tasks).is_some());
    assert_eq!(l.shown(), "1");
    // The exchange is in the page's log, with the bytes of both ways.
    let log = l.page.context().stats.log();
    assert!(
        log.iter().any(|e| matches!(
            e.kind,
            TransferKind::Exchange { up, down } if up == r.body.len() && down > 0
        )),
        "{log:?}"
    );
}

#[test]
fn clicks_made_during_a_slow_answer_go_together_in_order_once_each() {
    let mut l = Live::open();
    let first = l.answer();
    assert!(l.click());
    let mut tasks = l.tasks();
    assert!(poll_once(&mut tasks).is_none());
    // The user goes on clicking while the first answer is held.
    assert!(l.click());
    assert!(l.click());
    assert!(poll_once(&mut tasks).is_none());
    assert_eq!(l.numbers(), ["1"], "one request in flight at a time");
    let second = l.answer();
    let out = l.native.handle(&l.sent()[0].body);
    first.push(&bytes_of(&[out, QUIET]));
    assert!(poll_once(&mut tasks).is_none());
    assert_eq!(l.shown(), "1");
    let sent = l.sent();
    assert_eq!(l.numbers(), ["1", "2"]);
    assert_eq!((events_in(&sent[0]), events_in(&sent[1])), (1, 2));
    second.push(&bytes_of(&[l.native.handle(&sent[1].body), QUIET]));
    assert!(poll_once(&mut tasks).is_some());
    assert_eq!(l.shown(), "3");
    assert_eq!(l.numbers().len(), 2);
}

#[test]
fn each_batch_of_an_answer_is_drawn_as_it_arrives() {
    let mut l = Live::open();
    let pipe = l.answer();
    assert!(l.click());
    let mut tasks = l.tasks();
    assert!(poll_once(&mut tasks).is_none());
    let body = l.sent()[0].body.clone();
    let mut seen = l.page.revision();
    for n in ["1", "2"] {
        let out = bytes_of(&[l.native.handle(&body)]);
        // In two pieces: half a record draws nothing.
        pipe.push(&out[..3]);
        assert!(poll_once(&mut tasks).is_none());
        assert_eq!(l.page.revision(), seen);
        pipe.push(&out[3..]);
        assert!(poll_on(&mut tasks).is_none());
        assert_eq!(l.shown(), n);
        assert!(l.page.revision() > seen, "nothing told the window");
        seen = l.page.revision();
    }
    assert_eq!(l.page.state(), GuestState::Handling);
    pipe.push(&bytes_of(&[QUIET]));
    assert!(poll_once(&mut tasks).is_some());
    assert_eq!(l.page.state(), GuestState::Idle);
}

#[test]
fn a_busy_answer_is_followed_by_an_empty_request_at_once() {
    // The first frame said so too.
    let mut l = Live::open_with(RuntimeLimits::DEFAULT, true, &[]);
    assert!(l.page.has_work());
    l.answer_with(&[BUSY]);
    let last = l.answer();
    let mut tasks = l.tasks();
    assert!(poll_once(&mut tasks).is_none());
    assert_eq!(l.numbers(), ["1", "2"]);
    assert!(l.sent().iter().all(|r| r.body.is_empty()));
    let work = l.native.snapshot();
    last.push(&bytes_of(&[work, QUIET]));
    assert!(poll_once(&mut tasks).is_some());
    assert!(!l.page.has_work());
    assert_eq!(l.numbers().len(), 2);
}

// ---- lost answers ---------------------------------------------------------------------------

#[test]
fn a_lost_answer_is_asked_for_again_and_nothing_is_applied_twice() {
    let mut l = Live::open();
    // The server applied the click; its answer broke after the batch, before its end.
    let first = l.answer();
    let retry = l.answer();
    assert!(l.click());
    let mut tasks = l.tasks();
    assert!(poll_once(&mut tasks).is_none());
    let out = l.native.handle(&l.sent()[0].body);
    first.push(&bytes_of(&[out]));
    first.close();
    assert!(poll_once(&mut tasks).is_none());
    let sent = l.sent();
    assert_eq!(l.numbers(), ["1", "1"], "a retry carries the same number");
    assert_eq!(sent[0].body, sent[1].body);
    // Applied already: the server answers with the page as it is now.
    retry.push(&bytes_of(&[l.native.snapshot(), QUIET]));
    assert!(poll_on(&mut tasks).is_some());
    assert_eq!(l.shown(), "1");
    assert_eq!(l.page.state(), GuestState::Idle);
    // The next one goes on from there.
    let pipe = l.answer();
    assert!(l.click());
    let mut tasks = l.tasks();
    assert!(poll_once(&mut tasks).is_none());
    assert_eq!(l.numbers(), ["1", "1", "2"]);
    pipe.push(&bytes_of(&[l.native.handle(&l.sent()[2].body), QUIET]));
    assert!(poll_once(&mut tasks).is_some());
    assert_eq!(l.shown(), "2");
}

#[test]
fn an_answer_lost_twice_leaves_the_last_frame_with_why() {
    // No answer is scripted: both connections fail.
    let l = Live::open();
    l.click_and_settle();
    assert_eq!(l.numbers(), ["1", "1"]);
    assert!(matches!(l.stopped(), StopReason::ServerSilent(_)));
    l.assert_over("0");
    // A server that fails (5xx) is a lost answer too.
    let l = Live::open();
    l.answer_status(503);
    l.answer_status(502);
    l.click_and_settle();
    assert_eq!(l.numbers(), ["1", "1"]);
    assert!(matches!(l.stopped(), StopReason::ServerSilent(_)));
}

#[test]
fn a_retry_s_requests_are_not_carried_out_again() {
    let l = Live::open_with(RuntimeLimits::DEFAULT, false, &[Capability::OriginKvStore]);
    let set = |number: u32, value: &str| rweb_view::guest::Request {
        number: NonZeroU32::new(number).unwrap(),
        command: Command::StoreSet {
            key: "k".into(),
            value: value.into(),
        },
    };
    let output = |requests: Vec<rweb_view::guest::Request>, batch| {
        AnswerRecord::Output(Output { batch, requests }.encode())
    };
    let first = l.answer();
    first.push(&bytes_of(&[output(vec![set(1, "a")], None)]));
    first.close();
    // Request 1 is still waiting for its answer as the server knows it; 2 is new.
    let (_, start) = Native::start();
    l.answer_with(&[output(vec![set(1, "a"), set(2, "b")], start.batch), QUIET]);
    let last = l.answer();
    assert!(l.click());
    let mut tasks = l.tasks();
    assert!(poll_on(&mut tasks).is_none());
    // Each was answered once, in the next request.
    let answered: Vec<u32> = decode_input(&l.sent()[2].body)
        .unwrap()
        .iter()
        .filter_map(|i| match i {
            Input::Response(r) => Some(r.request.get()),
            _ => None,
        })
        .collect();
    assert_eq!(answered, [1, 2]);
    last.push(&bytes_of(&[QUIET]));
    assert!(poll_once(&mut tasks).is_some());
}

// ---- endings --------------------------------------------------------------------------------

#[test]
fn a_status_that_ends_the_page_leaves_the_last_frame_with_why() {
    type Is = fn(&StopReason) -> bool;
    let cases: [(u16, Is); 3] = [
        (STATUS_UNKNOWN_PAGE, |r| *r == StopReason::ServerGone),
        (STATUS_REFUSED, |r| {
            matches!(r, StopReason::ServerRefused(_))
        }),
        (STATUS_OLD_SEQ, |r| matches!(r, StopReason::ServerSilent(_))),
    ];
    for (status, is) in cases {
        let l = Live::open();
        l.answer_status(status);
        l.click_and_settle();
        assert_eq!(l.numbers(), ["1"], "{status} is no lost answer");
        assert!(is(&l.stopped()), "{status}: {:?}", l.stopped());
        l.assert_over("0");
    }
    // A 200 that is no events answer.
    let l = Live::open();
    l.server
        .answer(PAGE_PATH, Answer::full(200, "text/html", b"<p>Sign in</p>"));
    l.click_and_settle();
    assert!(matches!(l.stopped(), StopReason::ServerSilent(_)));
    l.assert_over("0");
}

#[test]
fn an_answer_of_another_media_type_is_not_read() {
    let l = Live::open();
    let answer = bytes_of(&[QUIET]);
    l.server
        .answer(PAGE_PATH, Answer::full(200, "text/html", &answer));
    l.click_and_settle();
    assert!(matches!(l.stopped(), StopReason::ServerSilent(_)));
    l.assert_over("0");
}

#[test]
fn an_ended_page_shows_what_its_server_said() {
    for (kind, refused) in [
        (ended::REFUSED, true),
        (ended::FAILED, false),
        (ended::BROKEN, false),
        (ended::EVICTED, false),
        (77, false),
    ] {
        let l = Live::open();
        l.answer_with(&[AnswerRecord::Ended {
            kind,
            message: "sign in first".into(),
        }]);
        l.click_and_settle();
        let want = if refused {
            StopReason::ServerRefused("sign in first".into())
        } else {
            StopReason::ServerEnded("sign in first".into())
        };
        assert_eq!(l.stopped(), want);
        assert!(l.page.banner().unwrap().contains("sign in first"));
        l.assert_over("0");
    }
}

// ---- a hostile server -----------------------------------------------------------------------

#[test]
fn an_answer_out_of_the_contract_stops_the_page() {
    let output = |o: Output| AnswerRecord::Output(o.encode());
    let small = RuntimeLimits::DEFAULT;
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("not records", vec![0xff; 40]),
        // An even tag nobody knows.
        ("an unknown record", vec![8, 0]),
        (
            "a snapshot that is no view",
            bytes_of(&[
                output(Output {
                    batch: Some((BatchKind::Snapshot, vec![0xee; 9])),
                    requests: Vec::new(),
                }),
                QUIET,
            ]),
        ),
        (
            "an output that is no output",
            bytes_of(&[AnswerRecord::Output(vec![0xff; 5]), QUIET]),
        ),
        (
            "too many outputs",
            bytes_of(
                &(0..=small.max_answer_outputs)
                    .map(|_| AnswerRecord::Output(Vec::new()))
                    .collect::<Vec<_>>(),
            ),
        ),
        (
            // Its length says more than any output may hold: refused before its bytes come.
            "an oversized output",
            vec![2, 0xff, 0xff, 0xff, 0x7f],
        ),
    ];
    for (what, bytes) in cases {
        let l = Live::open();
        // Never closed: nothing here waits for the end.
        l.answer().push(&bytes);
        assert!(l.click());
        let mut tasks = l.tasks();
        assert!(poll_once(&mut tasks).is_some(), "{what}: still reading");
        assert!(
            matches!(
                l.stopped(),
                StopReason::MalformedOutput(_) | StopReason::RefusedSnapshot(_)
            ),
            "{what}: {:?}",
            l.stopped()
        );
        assert_eq!(l.numbers(), ["1"], "{what}: it was asked for again");
        l.assert_over("0");
    }
}

#[test]
fn a_request_without_a_grant_is_not_carried_out() {
    let l = Live::open();
    let request = rweb_view::guest::Request {
        number: NonZeroU32::new(1).unwrap(),
        command: Command::StoreSet {
            key: "k".into(),
            value: "v".into(),
        },
    };
    l.answer_with(&[
        AnswerRecord::Output(
            Output {
                batch: None,
                requests: vec![request],
            }
            .encode(),
        ),
        QUIET,
    ]);
    l.click_and_settle();
    assert_eq!(
        l.stopped(),
        StopReason::Ungranted(Capability::OriginKvStore)
    );
    l.assert_over("0");
}

/// A timer the test fires: each wait resolves once `fired` reaches its turn.
#[derive(Clone, Default)]
struct ManualTimer {
    waits: Rc<Cell<usize>>,
    fired: Rc<Cell<usize>>,
    asked: Rc<RefCell<Vec<Duration>>>,
}

impl ManualTimer {
    fn install(&self, rt: &Runtime) {
        let t = self.clone();
        rt.set_timer(Rc::new(move |after| {
            t.asked.borrow_mut().push(after);
            let turn = t.waits.get() + 1;
            t.waits.set(turn);
            let fired = t.fired.clone();
            Box::pin(std::future::poll_fn(move |_| {
                if fired.get() >= turn {
                    std::task::Poll::Ready(())
                } else {
                    std::task::Poll::Pending
                }
            }))
        }));
    }

    /// The waits so far are over.
    fn fire(&self) {
        self.fired.set(self.waits.get());
    }
}

#[test]
fn an_answer_that_never_ends_is_bounded_and_the_page_gives_up() {
    let mut l = Live::open();
    let timer = ManualTimer::default();
    timer.install(&l.rt);
    let (first, second) = (l.answer(), l.answer());
    assert!(l.click());
    let mut tasks = l.tasks();
    assert!(poll_once(&mut tasks).is_none());
    // It draws, and never says it is over.
    first.push(&bytes_of(&[l.native.handle(&l.sent()[0].body)]));
    assert!(poll_once(&mut tasks).is_none());
    assert_eq!(l.shown(), "1");
    timer.fire();
    assert!(poll_once(&mut tasks).is_none());
    assert_eq!(l.numbers(), ["1", "1"]);
    second.push(&bytes_of(&[l.native.snapshot()]));
    assert!(poll_on(&mut tasks).is_none());
    timer.fire();
    assert!(poll_on(&mut tasks).is_some());
    assert!(matches!(l.stopped(), StopReason::ServerSilent(_)));
    assert_eq!(
        *timer.asked.borrow(),
        [RuntimeLimits::DEFAULT.server_answer_time; 4],
        "for each answer, and again once it drew"
    );
    l.assert_over("1");
}

/// A server that takes every request and never answers one.
#[derive(Default)]
struct Mute(Cell<usize>);

impl Fetcher for Mute {
    fn fetch(&self, _: Request) -> LocalFuture<Result<Response, FetchError>> {
        self.0.set(self.0.get() + 1);
        Box::pin(std::future::pending())
    }
}

#[test]
fn a_server_that_never_begins_its_answer_is_bounded_too() {
    let mute = Rc::new(Mute::default());
    let rt = Runtime::new(
        mute.clone(),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    );
    let timer = ManualTimer::default();
    timer.install(&rt);
    let Some((_, frame)) = Native::start().1.batch else {
        panic!("no first frame")
    };
    let start = ServerPageStart {
        token: token(),
        frame,
        busy: true,
    };
    let page = rt.open_server_page(ORIGIN, info(&[]), start).unwrap();
    let mut tasks = Box::pin(page.settle());
    assert!(poll_once(&mut tasks).is_none());
    timer.fire();
    assert!(poll_once(&mut tasks).is_none());
    assert_eq!(mute.0.get(), 2);
    timer.fire();
    assert!(poll_once(&mut tasks).is_some());
    assert!(matches!(
        page.state(),
        GuestState::Stopped(StopReason::ServerSilent(_))
    ));
}

#[test]
fn an_answer_that_comes_after_the_page_was_left_lands_nowhere() {
    let mut l = Live::open();
    let pipe = l.answer();
    assert!(l.click());
    let mut tasks = l.tasks();
    assert!(poll_once(&mut tasks).is_none());
    l.page.close();
    pipe.push(&bytes_of(&[l.native.handle(&l.sent()[0].body), QUIET]));
    let revision = l.page.revision();
    assert!(poll_once(&mut tasks).is_some());
    assert_eq!(l.page.state(), GuestState::Stopped(StopReason::Ended));
    assert_eq!((l.shown().as_str(), l.page.revision()), ("0", revision));
}

// ---- leaving --------------------------------------------------------------------------------

#[test]
fn a_page_that_goes_tells_its_server_once() {
    let l = Live::open();
    assert!(l.rt.take_departures().is_empty(), "it is still open");
    let Live {
        server, rt, page, ..
    } = l;
    drop(page);
    let mut leaves = rt.take_departures();
    assert_eq!(leaves.len(), 1);
    server.answer(PAGE_PATH, Answer::full(204, "text/plain", b""));
    run(leaves.remove(0));
    let sent = server.requests.borrow();
    let [leave] = &sent[..] else {
        panic!("{sent:?}")
    };
    assert_eq!(header(leave, HEADER_LEAVE).as_deref(), Some("1"));
    assert_eq!(header(leave, HEADER_PAGE).as_deref(), Some(TOKEN));
    assert_eq!(header(leave, HEADER_SEQ), None);
    assert!(leave.body.is_empty());
    assert!(rt.take_departures().is_empty());
}

#[test]
fn a_page_its_server_no_longer_has_sends_no_leave() {
    let l = Live::open();
    l.answer_status(STATUS_UNKNOWN_PAGE);
    l.click_and_settle();
    let Live { rt, page, .. } = l;
    drop(page);
    assert!(rt.take_departures().is_empty());
}

#[test]
fn the_leaves_waiting_are_bounded() {
    let server = Server::default();
    let rt = Runtime::new(
        Rc::new(server),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    );
    for _ in 0..MAX_DEPARTURES + 3 {
        let Some((_, frame)) = Native::start().1.batch else {
            panic!("no first frame")
        };
        let start = ServerPageStart {
            token: token(),
            frame,
            busy: false,
        };
        let page = rt.open_server_page(ORIGIN, info(&[]), start).unwrap();
        run(page.start());
    }
    assert_eq!(rt.take_departures().len(), MAX_DEPARTURES);
}

// ---- the page's stream ----------------------------------------------------------------------

/// An engine that is never asked for anything.
struct NoEngine;

impl GuestEngine for NoEngine {
    fn compile(
        &self,
        _: rweb_runtime::guest::VerifiedModule,
    ) -> LocalFuture<Result<Rc<dyn rweb_runtime::guest::GuestModule>, StopReason>> {
        unreachable!("a page driven by its server has no module")
    }
}

/// The page's stream: its route header, its first frame (`with_frame`) and its token
/// (`with_token`).
fn stream(with_frame: bool, with_token: bool) -> Vec<u8> {
    let mut enc = FrameEncoder::new(rweb_protocol::frame::StreamFlags::NONE);
    enc.push(&Frame::RouteHeader(RouteHeader {
        target: "/count/{start}".into(),
        capabilities: CapabilityMask::EMPTY,
    }))
    .unwrap();
    let Some((_, frame)) = Native::start().1.batch else {
        panic!("no first frame")
    };
    if with_frame {
        enc.push(&Frame::FirstFrame(compress(&frame))).unwrap();
    }
    if with_token {
        enc.push(&Frame::ServerPage(ServerPage {
            token: token(),
            busy: true,
        }))
        .unwrap();
    }
    let mut bytes = enc.take_bytes();
    bytes.extend(enc.finish().unwrap());
    bytes
}

#[test]
fn a_page_driven_by_its_server_is_held_with_its_token_and_no_module_is_asked_for() {
    let server = Server::default();
    server.answer("/count/0", Answer::frames(&stream(true, true)));
    let rt = Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    )
    .with_guest_engine(Rc::new(NoEngine));
    let t = rt.open_tab(ORIGIN).unwrap();
    run(t.navigate("/count/0"));
    let tab = t.borrow();
    let TabState::Held { held, .. } = tab.state() else {
        panic!("not held: {:?}", tab.state())
    };
    let HeldRuns::Server(s) = &held.runs else {
        panic!("{:?}", held.runs)
    };
    assert_eq!((s.token.as_str(), s.busy), (TOKEN, true));
    assert!(held.frame.is_some());
    assert!(held.module().is_none());
    assert!(tab.announced_module().is_none());
    // The page's stream is all that was asked for.
    let urls: Vec<String> = t
        .context()
        .stats
        .log()
        .iter()
        .filter_map(|e| match &e.kind {
            TransferKind::Request { url } => Some(url.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(urls, [format!("{ORIGIN}/count/0")]);
    // The token is not in what a log would print.
    assert!(!format!("{held:?}").contains(TOKEN));
}

#[test]
fn a_page_with_neither_a_module_nor_a_server_is_its_first_frame_and_nothing_runs_it() {
    let server = Server::default();
    server.answer("/count/0", Answer::frames(&stream(true, false)));
    server.answer("/count/1", Answer::frames(&stream(false, false)));
    let rt = Runtime::new(
        Rc::new(server),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    )
    .with_guest_engine(Rc::new(NoEngine));
    let t = rt.open_tab(ORIGIN).unwrap();
    run(t.navigate("/count/0"));
    {
        let tab = t.borrow();
        let TabState::Held { held, .. } = tab.state() else {
            panic!("not held: {:?}", tab.state())
        };
        assert!(matches!(held.runs, HeldRuns::Nothing), "{:?}", held.runs);
        assert!(held.frame.is_some());
        assert!(held.module().is_none());
    }
    // Without a first frame there is nothing to show.
    run(t.navigate("/count/1"));
    let tab = t.borrow();
    assert!(
        matches!(
            tab.state(),
            TabState::Failed {
                error: TabError::NoGuest(NoGuest::NotOffered),
                ..
            }
        ),
        "{:?}",
        tab.state()
    );
}
