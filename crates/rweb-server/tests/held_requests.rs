//! Pages that change on the server with no event (`docs/PROTOCOL.md`, section 11.9), seen from
//! HTTP: a page says that it watches, a held request is answered once the page has drawn, every
//! output has one place in one sequence, a client that missed one gets a snapshot, and what
//! nobody reads stays within bounds.
//!
//! The page of these tests watches a [`Board`], a value its test sets, and says each time it took
//! one. Time is the server's clock, which the tests turn.

use std::collections::BTreeMap;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use rweb::guest::{PageArgs, PageError};
use rweb::meta::{PageMeta, Runs};
use rweb::prelude::*;
use rweb_protocol::frame::{Frame, FrameDecoder, FrameLimits};
use rweb_protocol::http::MEDIA_FRAME;
use rweb_protocol::server_page::{
    HEADER_LEAVE, HEADER_PAGE, HEADER_SEQ, HEADER_TAKEN, HEADER_WAIT, MEDIA_INPUT, MEDIA_OUTPUT,
    PAGE_PATH, STATUS_OLD_SEQ, STATUS_REFUSED, STATUS_UNKNOWN_PAGE,
};
use rweb_server::http::{Server, ServerConfig};
use rweb_server::pages::{ManualClock, PageLimits};
use rweb_view::guest::answer::{AnswerLimits, AnswerReader, AnswerRecord, ended};
use rweb_view::guest::{Input, decode_output, encode_input};
use rweb_view::{BatchKind, Event, Limits, NodeId, Tree, encode_events};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, Semaphore, mpsc, oneshot};
use tower::ServiceExt;

const ROUTE: &str = "/orders/{id}/actions";
const HOST: &str = "shop.test";
const ORIGIN: &str = "http://shop.test";

const QUIET: AnswerRecord = AnswerRecord::End { busy: false };
const BUSY: AnswerRecord = AnswerRecord::End { busy: true };

// ---- the page ---------------------------------------------------------------------------------

/// The board's value at which its page stops watching.
const STOP: u32 = 1_000;
/// The board's value at which its page refuses a user who is not signed in.
const PRIVATE: u32 = 1_001;
/// The board's value at which its page panics.
const PANIC: u32 = 1_002;

/// A board's value: each time it is set wakes whoever waits for that once, and nobody else. (A
/// [`tokio::sync::watch`] may wake one who waits again already a second time. Its page rests by
/// then, with an answer open until the clock says that it may run, and these tests turn the
/// clock.)
#[derive(Clone, Default)]
struct Value(Arc<Set>);

#[derive(Default)]
struct Set {
    /// The value, and how often it was set.
    now: Mutex<(u32, u64)>,
    again: Notify,
}

impl Value {
    fn set(&self, to: u32) {
        let mut now = self.0.now.lock().unwrap();
        *now = (to, now.1 + 1);
        // Under the lock: who saw the value before this waits already, who comes after sees it.
        self.0.again.notify_waiters();
    }

    /// The value as it is, once it was set more than `seen` times.
    async fn set_since(&self, seen: &mut u64) -> u32 {
        loop {
            let mut again = pin!(self.0.again.notified());
            {
                let now = self.0.now.lock().unwrap();
                if now.1 != *seen {
                    *seen = now.1;
                    return now.0;
                }
                again.as_mut().enable();
            }
            again.await;
        }
    }

    /// How many hold it, this one among them.
    fn holders(&self) -> usize {
        Arc::strong_count(&self.0)
    }
}

/// What the page of one test watches.
#[derive(Clone)]
struct Board {
    value: Value,
    /// Each value the page took, said once its task ran.
    took: mpsc::UnboundedSender<u32>,
    /// What each change makes the page work for, if it does: one permit.
    work: Option<Arc<Semaphore>>,
}

/// The boards of the tests that run, by the id in their page's path.
static BOARDS: Mutex<BTreeMap<u64, Board>> = Mutex::new(BTreeMap::new());

/// A new board: its id, its value and what its page took of it.
fn board(work: Option<Arc<Semaphore>>) -> (u64, Value, mpsc::UnboundedReceiver<u32>) {
    let (took, taken) = mpsc::unbounded_channel();
    let value = Value::default();
    let mut boards = BOARDS.lock().unwrap();
    let id = boards.len() as u64 + 1;
    let board = Board {
        value: value.clone(),
        took,
        work,
    };
    boards.insert(id, board);
    (id, value, taken)
}

struct Shown {
    text: String,
    clicks: u32,
    watching: bool,
}

/// Shows its board's value and how often it was clicked.
fn board_page(args: &PageArgs, window: &mut Window, cx: &mut App) -> Result<Div, PageError> {
    let id: u64 = args.route_param("id")?;
    let state = window.use_keyed_state("shown", cx, |_, _| Shown {
        text: "0".into(),
        clicks: 0,
        watching: false,
    });
    let board = BOARDS.lock().unwrap().get(&id).cloned();
    if let Some(board) = board
        && !state.update(cx, |s, _| std::mem::replace(&mut s.watching, true))
    {
        let state = state.clone();
        cx.spawn(async move |cx| {
            let mut seen = 0;
            let show = |cx: &mut AsyncApp, text: String| {
                state.update(cx, |s, cx| {
                    s.text = text;
                    cx.notify();
                });
            };
            loop {
                let now = rweb::watch(board.value.set_since(&mut seen)).await;
                let _ = board.took.send(now);
                match now {
                    PRIVATE if rweb::request::cookie("session").as_deref() != Some("ok") => {
                        rweb::request::refuse("you are signed out");
                    }
                    PANIC => panic!("the board fell down"),
                    _ => {}
                }
                if let Some(work) = &board.work {
                    show(cx, "...".into());
                    work.acquire().await.unwrap().forget();
                }
                show(cx, now.to_string());
                if now == STOP {
                    return;
                }
            }
        })
        .detach();
    }
    let click = state.clone();
    let s = state.read(cx);
    Ok(v_flex()
        .id("root")
        .child(div().id("value").child(s.text.clone()))
        .child(div().id("clicks").child(s.clicks.to_string()))
        .child(div().id("click").child("Click").on_click(move |_, _, cx| {
            click.update(cx, |s, cx| {
                s.clicks += 1;
                cx.notify();
            });
        })))
}

// ---- the server and its client ----------------------------------------------------------------

fn server(limits: PageLimits, clock: &Arc<ManualClock>) -> Server {
    let actions = *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.route == ROUTE)
        .unwrap();
    let mut bundle = rweb_example_orders::bundle().unwrap();
    let mut config = ServerConfig::default()
        .with_page_limits(limits)
        .with_page_clock(clock.clone());
    // No page of the example needs a guest module here.
    for page in rweb_example_orders::manifest().pages() {
        if page.first_frame.is_some() {
            config = config.with_page_runs(page.route, Runs::Server);
        }
    }
    bundle = bundle.with_page(PageMeta {
        first_frame: Some(board_page),
        ..actions
    });
    Server::new(bundle, config).unwrap()
}

/// A client of one page that keeps to the protocol: what it has of the page, and its place.
struct Client {
    server: Server,
    token: String,
    seq: u64,
    taken: u64,
    tree: Tree,
    cookie: Option<&'static str>,
}

/// An answer that is read as it comes.
struct Open {
    body: Body,
    reader: AnswerReader,
    over: bool,
}

impl Open {
    fn of(body: Body) -> Self {
        Self {
            body,
            reader: AnswerReader::new(AnswerLimits::DEFAULT),
            over: false,
        }
    }

    /// Its next record; `None` once its body is over.
    async fn next(&mut self) -> Option<AnswerRecord> {
        loop {
            if let Some(r) = self.reader.next_record().unwrap() {
                return Some(r);
            }
            match self.body.frame().await {
                Some(part) => self
                    .reader
                    .feed(&part.unwrap().into_data().unwrap())
                    .unwrap(),
                None => {
                    self.over = true;
                    return None;
                }
            }
        }
    }

    /// All the records to its end, and whether it had its last one.
    async fn rest(mut self) -> (Vec<AnswerRecord>, bool) {
        let mut out = Vec::new();
        while let Some(r) = self.next().await {
            out.push(r);
        }
        (out, self.reader.is_over())
    }

    /// Whether nothing of it is there to read, and it is not over.
    async fn waits(&mut self) -> bool {
        let mut next = std::pin::pin!(self.next());
        std::future::poll_fn(|cx| std::task::Poll::Ready(next.as_mut().poll(cx).is_pending())).await
    }
}

impl Client {
    /// Loads the page of board `id` and asks at once, as its `busy` says; it watches.
    async fn open(server: &Server, id: u64) -> Self {
        let (mut client, busy) = Self::load(server, &format!("/orders/{id}/actions")).await;
        assert!(busy, "a page that watches wants its first request at once");
        let answer = client.events(Vec::new(), None).await;
        assert_eq!(answer, [AnswerRecord::Watching, QUIET]);
        client
    }

    /// Loads `path`; whether its client should ask at once.
    async fn load(server: &Server, path: &str) -> (Self, bool) {
        let req = Request::get(path)
            .header(header::ACCEPT, MEDIA_FRAME)
            .header(header::HOST, HOST)
            .body(Body::empty())
            .unwrap();
        let res = server.router().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
        let mut input = &bytes[..];
        let (mut tree, mut page) = (Tree::new(), None);
        while let Some(f) = dec.feed(&mut input).unwrap() {
            match f {
                Frame::FirstFrame(c) => {
                    let raw = zstd::bulk::decompress(&c.bytes, c.uncompressed_len as usize);
                    tree.apply_snapshot(&raw.unwrap(), &Limits::DEFAULT)
                        .unwrap();
                }
                Frame::ServerPage(p) => page = Some(p),
                Frame::ServerError(e) => panic!("{e:?}"),
                _ => {}
            }
        }
        let page = page.expect("the page runs on its server");
        let client = Self {
            server: server.clone(),
            token: page.token.as_str().to_owned(),
            seq: 0,
            taken: 0,
            tree,
            cookie: None,
        };
        (client, page.busy)
    }

    /// A request for its page.
    fn request(&self) -> axum::http::request::Builder {
        let req = Request::post(PAGE_PATH)
            .header(header::HOST, HOST)
            .header(header::ORIGIN, ORIGIN)
            .header(HEADER_PAGE, &self.token);
        match self.cookie {
            Some(c) => req.header(header::COOKIE, c),
            None => req,
        }
    }

    async fn send(&self, req: Request<Body>) -> Result<Open, u16> {
        let res = self.server.router().oneshot(req).await.unwrap();
        if res.status() != StatusCode::OK {
            return Err(res.status().as_u16());
        }
        assert_eq!(res.headers()[header::CONTENT_TYPE], MEDIA_OUTPUT);
        assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
        Ok(Open::of(res.into_body()))
    }

    /// A held request from place `(wait, taken)`.
    async fn hold_at(&self, wait: u64, taken: u64) -> Result<Open, u16> {
        let req = self
            .request()
            .header(HEADER_WAIT, wait.to_string())
            .header(HEADER_TAKEN, taken.to_string())
            .body(Body::empty())
            .unwrap();
        self.send(req).await
    }

    /// A held request from where it is.
    async fn hold(&self) -> Open {
        self.hold_at(self.seq, self.taken).await.unwrap()
    }

    /// The next events request with `body`, saying its place before it when it is `taken`.
    async fn send_events(&mut self, body: Vec<u8>, taken: Option<u64>) -> Open {
        self.seq += 1;
        let mut req = self
            .request()
            .header(header::CONTENT_TYPE, MEDIA_INPUT)
            .header(HEADER_SEQ, self.seq.to_string());
        if let Some(n) = taken {
            req = req.header(HEADER_TAKEN, n.to_string());
        }
        let answer = self.send(req.body(Body::from(body)).unwrap()).await;
        self.taken = 0;
        answer.unwrap()
    }

    /// [`Client::send_events`], its answer read to its end and applied.
    async fn events(&mut self, body: Vec<u8>, taken: Option<u64>) -> Vec<AnswerRecord> {
        let answer = self.send_events(body, taken).await;
        self.read(answer).await
    }

    /// Reads `answer` to its last record and applies it.
    async fn read(&mut self, answer: Open) -> Vec<AnswerRecord> {
        let (records, whole) = answer.rest().await;
        assert!(
            whole,
            "the answer ended without its last record: {records:?}"
        );
        for r in &records {
            self.apply(r);
        }
        records
    }

    /// Applies one record, as a browser does: a patch against another tree than its own fails.
    fn apply(&mut self, record: &AnswerRecord) {
        let AnswerRecord::Output(bytes) = record else {
            return;
        };
        self.taken += 1;
        match decode_output(bytes, 64).unwrap().batch {
            Some((BatchKind::Snapshot, batch)) => {
                self.tree = Tree::new();
                self.tree.apply_snapshot(&batch, &Limits::DEFAULT).unwrap();
            }
            Some((BatchKind::Patch, batch)) => {
                self.tree.apply_patch(&batch, &Limits::DEFAULT).unwrap();
            }
            None => {}
        }
    }

    fn node(&self, key: &str) -> NodeId {
        let mut nodes = self.tree.walk();
        nodes
            .find(|(_, n, _)| n.props().key() == Some(key))
            .map(|(id, _, _)| id)
            .unwrap_or_else(|| panic!("no `{key}` in\n{}", self.tree.dump()))
    }

    /// The text of the box `key`.
    fn text(&self, key: &str) -> String {
        let children = self.tree.get(self.node(key)).unwrap().children().to_vec();
        children
            .iter()
            .filter_map(|c| self.tree.get(*c).unwrap().text())
            .collect()
    }

    fn click(&self) -> Vec<u8> {
        let node = self.node("click");
        encode_input(&[Input::Events(encode_events(&[Event::Click { node }]))])
    }
}

/// The kinds of the batches in `records`, and what else they are.
fn kinds(records: &[AnswerRecord]) -> Vec<&'static str> {
    records
        .iter()
        .map(|r| match r {
            AnswerRecord::Output(bytes) => match decode_output(bytes, 64).unwrap().batch {
                Some((BatchKind::Snapshot, _)) => "snapshot",
                Some((BatchKind::Patch, _)) => "patch",
                None => "no batch",
            },
            AnswerRecord::Watching => "watching",
            AnswerRecord::End { busy: true } => "busy",
            AnswerRecord::End { busy: false } => "quiet",
            AnswerRecord::Ended { .. } => "ended",
        })
        .collect()
}

fn ended_as(records: &[AnswerRecord]) -> u32 {
    match records.last() {
        Some(AnswerRecord::Ended { kind, .. }) => *kind,
        other => panic!("{other:?}"),
    }
}

/// Sets the board and waits until the page took it and drew: the page thread does one thing after
/// another, so what it is asked after the page ran is answered after the page drew.
async fn change(server: &Server, value: &Value, taken: &mut Taken, to: u32) {
    value.set(to);
    assert_eq!(taken.recv().await, Some(to));
    server.live_pages().await;
}

type Taken = mpsc::UnboundedReceiver<u32>;

/// Longer than a page waits between two draws of its own accord.
const PACE: Duration = Duration::from_millis(50);

// ---- a page that changes ----------------------------------------------------------------------

#[tokio::test]
async fn a_held_request_brings_what_the_page_draws_by_itself() {
    let clock = ManualClock::new();
    let server = server(PageLimits::DEFAULT, &clock);
    let (id, value, mut taken) = board(None);
    let mut client = Client::open(&server, id).await;
    for n in 1..=3 {
        let mut held = client.hold().await;
        server.live_pages().await;
        assert!(held.waits().await, "nothing changed yet");
        change(&server, &value, &mut taken, n).await;
        let records = client.read(held).await;
        assert_eq!(kinds(&records), ["patch", "watching", "quiet"]);
        assert_eq!(client.text("value"), n.to_string());
        assert_eq!((client.seq, client.taken), (1, u64::from(n)));
        clock.advance(PACE);
    }
}

#[tokio::test]
async fn what_the_page_drew_between_two_requests_goes_first() {
    let clock = ManualClock::new();
    let server = server(PageLimits::DEFAULT, &clock);
    let (id, value, mut taken) = board(None);
    let mut client = Client::open(&server, id).await;
    for n in 1..=2 {
        change(&server, &value, &mut taken, n).await;
        clock.advance(PACE);
    }
    let held = client.hold().await;
    let records = client.read(held).await;
    assert_eq!(kinds(&records), ["patch", "patch", "watching", "quiet"]);
    assert_eq!(client.text("value"), "2");
    // A client that holds nothing gets them with its next events, as before.
    change(&server, &value, &mut taken, 3).await;
    let click = client.click();
    let records = client.events(click, None).await;
    assert_eq!(kinds(&records), ["patch", "patch", "watching", "quiet"]);
    assert_eq!(
        (client.text("value"), client.text("clicks")),
        ("3".into(), "1".into())
    );
}

#[tokio::test]
async fn a_held_answer_is_over_in_time_with_nothing_in_it() {
    let clock = ManualClock::new();
    let limits = PageLimits::DEFAULT.with_wait_bound(Duration::from_secs(20));
    let server = server(limits, &clock);
    let (id, value, mut taken) = board(None);
    let mut client = Client::open(&server, id).await;
    let mut held = client.hold().await;
    clock.advance(Duration::from_secs(19));
    server.live_pages().await;
    assert!(held.waits().await);
    clock.advance(Duration::from_secs(1));
    let records = client.read(held).await;
    assert_eq!(records, [AnswerRecord::Watching, QUIET]);
    // And the next one goes on from there.
    let held = client.hold().await;
    change(&server, &value, &mut taken, 1).await;
    let records = client.read(held).await;
    assert_eq!(kinds(&records), ["patch", "watching", "quiet"]);
}

#[tokio::test]
async fn an_answer_goes_on_while_the_page_works_for_a_change() {
    let clock = ManualClock::new();
    let limits = PageLimits::DEFAULT.with_answer_bound(Duration::from_secs(3));
    let server = server(limits, &clock);
    let work = Arc::new(Semaphore::new(0));
    let (id, value, mut taken) = board(Some(work.clone()));
    let mut client = Client::open(&server, id).await;
    let mut held = client.hold().await;
    change(&server, &value, &mut taken, 1).await;
    // The first output is there while the work goes on.
    let first = held.next().await.unwrap();
    client.apply(&first);
    assert_eq!(client.text("value"), "...");
    assert!(held.waits().await);
    work.add_permits(1);
    // (It drew a moment ago: what follows is drawn once it has rested.)
    server.live_pages().await;
    clock.advance(PACE);
    let records = client.read(held).await;
    assert_eq!(kinds(&records), ["patch", "watching", "quiet"]);
    assert_eq!(client.text("value"), "1");
    // Work that takes longer ends the answer, which says that it goes on.
    clock.advance(PACE);
    let mut held = client.hold().await;
    change(&server, &value, &mut taken, 2).await;
    let first = held.next().await.unwrap();
    client.apply(&first);
    clock.advance(Duration::from_secs(3));
    // The task waits for its work, not for the board.
    assert_eq!(client.read(held).await, [BUSY]);
    // The next held request is answered once the work is done.
    let mut held = client.hold().await;
    server.live_pages().await;
    assert!(held.waits().await);
    work.add_permits(1);
    let records = client.read(held).await;
    assert_eq!(kinds(&records), ["patch", "watching", "quiet"]);
    assert_eq!(client.text("value"), "2");
}

#[tokio::test]
async fn a_page_that_watches_no_more_says_so_and_holds_nothing() {
    let clock = ManualClock::new();
    let server = server(PageLimits::DEFAULT, &clock);
    let (id, value, mut taken) = board(None);
    let mut client = Client::open(&server, id).await;
    let held = client.hold().await;
    change(&server, &value, &mut taken, STOP).await;
    let records = client.read(held).await;
    assert_eq!(kinds(&records), ["patch", "quiet"]);
    // One that asks all the same is told at once.
    let held = client.hold().await;
    assert_eq!(client.read(held).await, [QUIET]);
}

#[tokio::test]
async fn a_page_that_never_watches_has_the_exchange_it_had() {
    let clock = ManualClock::new();
    let server = server(PageLimits::DEFAULT, &clock);
    let (mut client, busy) = Client::load(&server, "/orders/1/about").await;
    assert!(!busy);
    assert_eq!(client.events(Vec::new(), None).await, [QUIET]);
    let held = client.hold().await;
    assert_eq!(client.read(held).await, [QUIET]);
}

// ---- one order --------------------------------------------------------------------------------

#[tokio::test]
async fn an_output_on_its_way_to_a_request_given_up_comes_as_a_snapshot() {
    let clock = ManualClock::new();
    let server = server(PageLimits::DEFAULT, &clock);
    let (id, value, mut taken) = board(None);
    let mut client = Client::open(&server, id).await;
    // The page drew into the held answer, and its client gave it up without having read it.
    let held = client.hold().await;
    change(&server, &value, &mut taken, 1).await;
    let click = client.click();
    let records = client.events(click, Some(0)).await;
    assert_eq!(kinds(&records), ["snapshot", "watching", "quiet"]);
    assert_eq!(
        (client.text("value"), client.text("clicks")),
        ("1".into(), "1".into()),
        "the click was applied, once"
    );
    drop(held);
    // The count starts again with an events request: the next output is a patch.
    clock.advance(PACE);
    let held = client.hold().await;
    change(&server, &value, &mut taken, 2).await;
    let records = client.read(held).await;
    assert_eq!(kinds(&records), ["patch", "watching", "quiet"]);
    // With nothing lost there is nothing to repair: it has the snapshot and the patch.
    let click = client.click();
    let records = client.events(click, Some(2)).await;
    assert_eq!(kinds(&records), ["patch", "watching", "quiet"]);
    assert_eq!(client.text("clicks"), "2");
}

#[tokio::test]
async fn an_events_request_ends_the_held_answer_before_it() {
    let clock = ManualClock::new();
    let server = server(PageLimits::DEFAULT, &clock);
    let (id, _value, _taken) = board(None);
    let mut client = Client::open(&server, id).await;
    let held = client.hold().await;
    let click = client.click();
    let records = client.events(click, Some(0)).await;
    assert_eq!(kinds(&records), ["patch", "watching", "quiet"]);
    // Its body is over, with no last record: nobody can take it for a whole answer.
    assert_eq!(held.rest().await, (Vec::new(), false));
}

#[tokio::test]
async fn a_held_answer_that_was_lost_is_made_good_by_a_snapshot() {
    let clock = ManualClock::new();
    let server = server(PageLimits::DEFAULT, &clock);
    let (id, value, mut taken) = board(None);
    let mut client = Client::open(&server, id).await;
    // The output went into an answer whose connection is lost before it was read.
    let held = client.hold().await;
    change(&server, &value, &mut taken, 1).await;
    drop(held);
    let held = client.hold().await;
    let records = client.read(held).await;
    assert_eq!(kinds(&records), ["snapshot", "watching", "quiet"]);
    assert_eq!(client.text("value"), "1");
    clock.advance(PACE);
    // The connection was gone before the page drew: nothing is lost, and nothing is a snapshot.
    drop(client.hold().await);
    change(&server, &value, &mut taken, 2).await;
    let held = client.hold().await;
    let records = client.read(held).await;
    assert_eq!(kinds(&records), ["patch", "watching", "quiet"]);
    assert_eq!(client.text("value"), "2");
    // A client that says it has more than there was is given all of it, and then agrees.
    let records = client.read(client.hold_at(1, 40).await.unwrap()).await;
    assert_eq!(kinds(&records), ["snapshot", "watching", "quiet"]);
    let mut held = client.hold_at(1, 41).await.unwrap();
    server.live_pages().await;
    assert!(held.waits().await);
}

#[tokio::test]
async fn a_second_held_request_takes_the_place_of_the_first() {
    let clock = ManualClock::new();
    let server = server(PageLimits::DEFAULT, &clock);
    let (id, value, mut taken) = board(None);
    let mut client = Client::open(&server, id).await;
    let first = client.hold().await;
    let mut second = client.hold().await;
    assert_eq!(first.rest().await, (Vec::new(), false));
    assert!(second.waits().await);
    change(&server, &value, &mut taken, 1).await;
    let records = client.read(second).await;
    assert_eq!(kinds(&records), ["patch", "watching", "quiet"]);
    assert_eq!(server.live_pages().await, 1);
}

#[tokio::test]
async fn a_held_request_s_number_is_the_last_applied_one_s() {
    let clock = ManualClock::new();
    let server = server(PageLimits::DEFAULT, &clock);
    let (id, _value, _taken) = board(None);
    let mut client = Client::open(&server, id).await;
    let click = client.click();
    client.events(click, None).await;
    // Overtaken on its way by an events request: it changes nothing, and the open one stays.
    let mut held = client.hold().await;
    assert_eq!(client.hold_at(1, 0).await.err(), Some(STATUS_OLD_SEQ));
    assert!(held.waits().await);
    // Ahead of what was applied: such a client has lost track of the page.
    let records = client.hold_at(3, 0).await.unwrap().rest().await.0;
    assert_eq!(ended_as(&records), ended::BROKEN);
    assert_eq!(server.live_pages().await, 0);
    assert_eq!(client.hold_at(2, 0).await.err(), Some(STATUS_UNKNOWN_PAGE));
    // No events request was applied yet: there is no number to wait after.
    let (id, _value, _taken) = board(None);
    let (fresh, _) = Client::load(&server, &format!("/orders/{id}/actions")).await;
    let records = fresh.hold_at(1, 0).await.unwrap().rest().await.0;
    assert_eq!(ended_as(&records), ended::BROKEN);
}

#[tokio::test]
async fn a_malformed_or_foreign_held_request_changes_nothing() {
    let clock = ManualClock::new();
    let server = server(PageLimits::DEFAULT, &clock);
    let (id, _value, _taken) = board(None);
    let client = Client::open(&server, id).await;
    let mut held = client.hold().await;
    let with = |headers: &[(&str, &str)]| {
        let mut req = client.request();
        for (name, value) in headers {
            req = req.header(*name, *value);
        }
        req.body(Body::empty()).unwrap()
    };
    for bad in [
        &[(HEADER_WAIT, "1")][..],
        &[(HEADER_TAKEN, "0")],
        &[(HEADER_WAIT, "0"), (HEADER_TAKEN, "0")],
        &[(HEADER_WAIT, "01"), (HEADER_TAKEN, "0")],
        &[(HEADER_WAIT, "1"), (HEADER_TAKEN, "-1")],
        &[(HEADER_WAIT, "1"), (HEADER_TAKEN, "4294967296")],
        &[(HEADER_WAIT, "1"), (HEADER_WAIT, "1"), (HEADER_TAKEN, "0")],
        &[(HEADER_WAIT, "1"), (HEADER_TAKEN, "0"), (HEADER_TAKEN, "0")],
        // Both a held request and events: taken for either, it would do what nobody asked.
        &[(HEADER_WAIT, "1"), (HEADER_TAKEN, "0"), (HEADER_SEQ, "2")],
        &[(HEADER_SEQ, "2"), (HEADER_TAKEN, "x")],
    ] {
        assert_eq!(client.send(with(bad)).await.err(), Some(400), "{bad:?}");
    }
    let hold = |host: &str, origin: &str, token: Option<&str>| {
        let mut req = Request::post(PAGE_PATH)
            .header(header::HOST, host)
            .header(header::ORIGIN, origin)
            .header(HEADER_WAIT, "1")
            .header(HEADER_TAKEN, "0");
        if let Some(t) = token {
            req = req.header(HEADER_PAGE, t);
        }
        req.body(Body::empty()).unwrap()
    };
    let token = Some(client.token.as_str());
    for (req, status) in [
        (hold(HOST, ORIGIN, None), STATUS_REFUSED),
        (hold(HOST, "http://evil.test", token), STATUS_REFUSED),
        (hold("evil.test", "http://evil.test", token), STATUS_REFUSED),
        (hold(HOST, ORIGIN, Some("another")), STATUS_UNKNOWN_PAGE),
    ] {
        assert_eq!(client.send(req).await.err(), Some(status));
    }
    server.live_pages().await;
    assert!(held.waits().await, "none of them touched the open one");
}

// ---- its bounds -------------------------------------------------------------------------------

#[tokio::test]
async fn a_page_draws_of_its_own_accord_only_so_often() {
    let clock = ManualClock::new();
    let server = server(PageLimits::DEFAULT.with_push_interval(PACE), &clock);
    let (id, value, mut taken) = board(None);
    let mut client = Client::open(&server, id).await;
    let held = client.hold().await;
    change(&server, &value, &mut taken, 1).await;
    client.read(held).await;
    // All of these come sooner than the next draw may: they are one, and it is as they left it.
    let mut held = client.hold().await;
    for n in 2..=9 {
        value.set(n);
        server.live_pages().await;
    }
    assert!(taken.try_recv().is_err());
    assert!(held.waits().await);
    clock.advance(PACE);
    let records = client.read(held).await;
    assert_eq!(kinds(&records), ["patch", "watching", "quiet"]);
    assert_eq!(client.text("value"), "9");
    assert_eq!(taken.recv().await, Some(9));
    assert!(taken.try_recv().is_err(), "it ran once");
    // The user does not wait: an event is handled at once, and what waited is drawn with it.
    value.set(10);
    server.live_pages().await;
    let click = client.click();
    client.events(click, None).await;
    assert_eq!(
        (client.text("value"), client.text("clicks")),
        ("10".into(), "1".into())
    );
}

#[tokio::test]
async fn what_nobody_reads_is_folded_into_one_snapshot() {
    let clock = ManualClock::new();
    // By their number (64 are kept), and by their size.
    for (limits, changes) in [
        (PageLimits::DEFAULT, 200),
        (PageLimits::DEFAULT.with_max_queued_bytes(100), 20),
    ] {
        let server = server(limits, &clock);
        for asks_with_events in [false, true] {
            let (id, value, mut taken) = board(None);
            let mut client = Client::open(&server, id).await;
            for n in 1..=changes {
                change(&server, &value, &mut taken, n).await;
                clock.advance(PACE);
            }
            assert_eq!(server.live_pages().await, 1, "the page lives on");
            let records = if asks_with_events {
                let click = client.click();
                client.events(click, None).await
            } else {
                let held = client.hold().await;
                client.read(held).await
            };
            assert_eq!(kinds(&records), ["snapshot", "watching", "quiet"]);
            assert_eq!(client.text("value"), changes.to_string());
            assert_eq!(
                client.text("clicks"),
                if asks_with_events { "1" } else { "0" }
            );
            // And then it goes on with patches.
            let held = client.hold().await;
            change(&server, &value, &mut taken, changes + 1).await;
            let records = client.read(held).await;
            assert_eq!(kinds(&records), ["patch", "watching", "quiet"]);
            let leave = client.request().header(HEADER_LEAVE, "1");
            let left = client.send(leave.body(Body::empty()).unwrap()).await;
            assert_eq!(left.err(), Some(204));
        }
    }
}

#[tokio::test]
async fn a_page_nobody_listens_to_expires_however_often_it_draws() {
    let clock = ManualClock::new();
    let limits = PageLimits::DEFAULT
        .with_idle_expiry(Duration::from_secs(60))
        .with_wait_bound(Duration::from_secs(20))
        .with_sweep_every(Duration::from_secs(1));
    let server = server(limits, &clock);
    let (id, value, mut taken) = board(None);
    let client = Client::open(&server, id).await;
    // Its client asks, and goes: for the server the request is held until its time is up.
    drop(client.hold().await);
    for n in 1..=60 {
        clock.advance(Duration::from_secs(1));
        change(&server, &value, &mut taken, n).await;
        // (The first change finds nobody there, and the page is idle from then on.)
        assert_eq!(server.live_pages().await, 1, "after {n} seconds");
    }
    clock.advance(Duration::from_secs(1));
    assert_eq!(server.live_pages().await, 0);
    assert_eq!(client.hold_at(1, 0).await.err(), Some(STATUS_UNKNOWN_PAGE));
}

#[tokio::test]
async fn a_page_whose_request_is_held_keeps_its_place_in_a_full_table() {
    let clock = ManualClock::new();
    let server = server(PageLimits::DEFAULT.with_max_instances(1), &clock);
    let (id, _value, _taken) = board(None);
    let client = Client::open(&server, id).await;
    let held = client.hold().await;
    let status = |server: &Server| {
        let req = Request::get("/orders/1/about")
            .header(header::ACCEPT, MEDIA_FRAME)
            .header(header::HOST, HOST)
            .body(Body::empty())
            .unwrap();
        let load = server.router().oneshot(req);
        async move {
            let bytes = load.await.unwrap().into_body().collect().await.unwrap();
            let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
            let (bytes, mut status) = (bytes.to_bytes(), 200);
            let mut input = &bytes[..];
            while let Some(f) = dec.feed(&mut input).unwrap() {
                if let Frame::ServerError(e) = f {
                    status = e.status;
                }
            }
            status
        }
    };
    // Somebody looks at it: a new page does not take its place.
    assert_eq!(status(&server).await, 503);
    // Its client is gone: it is as idle as any.
    drop(held);
    assert_eq!(status(&server).await, 200);
    assert_eq!(client.hold_at(1, 0).await.err(), Some(STATUS_UNKNOWN_PAGE));
}

// ---- its end ----------------------------------------------------------------------------------

#[tokio::test]
async fn leaving_ends_the_held_answer_at_once() {
    let clock = ManualClock::new();
    let server = server(PageLimits::DEFAULT, &clock);
    let (id, value, _taken) = board(None);
    let client = Client::open(&server, id).await;
    let held = client.hold().await;
    let leave = client.request().header(HEADER_LEAVE, "1");
    let left = client.send(leave.body(Body::empty()).unwrap()).await;
    assert_eq!(left.err(), Some(204));
    assert_eq!(server.live_pages().await, 0);
    // As after any other request, with no last record: nobody reads it.
    assert_eq!(held.rest().await, (Vec::new(), false));
    // Nothing of the page is left to watch the board, and nothing comes to its token.
    // (The board of the table above has it, and this test.)
    assert_eq!(value.holders(), 2);
    value.set(1);
    assert_eq!(client.hold_at(1, 0).await.err(), Some(STATUS_UNKNOWN_PAGE));
}

#[tokio::test]
async fn a_change_is_drawn_for_who_asks_now() {
    let clock = ManualClock::new();
    let server = server(PageLimits::DEFAULT, &clock);
    // The page's code sees the held request's cookie, and refuses one without it.
    for (cookie, refused) in [(Some("session=ok"), false), (None, true)] {
        let (id, value, mut taken) = board(None);
        let mut client = Client::open(&server, id).await;
        client.cookie = cookie;
        let held = client.hold().await;
        value.set(PRIVATE);
        assert_eq!(taken.recv().await, Some(PRIVATE));
        let records = client.read(held).await;
        if refused {
            assert_eq!(ended_as(&records), ended::REFUSED);
        } else {
            assert_eq!(kinds(&records), ["patch", "watching", "quiet"]);
        }
    }
}

#[tokio::test]
async fn a_page_that_fails_by_itself_says_so_in_the_held_answer() {
    let clock = ManualClock::new();
    let server = server(PageLimits::DEFAULT, &clock);
    let (id, value, _taken) = board(None);
    let mut client = Client::open(&server, id).await;
    let held = client.hold().await;
    value.set(PANIC);
    let records = client.read(held).await;
    assert_eq!(ended_as(&records), ended::FAILED);
    assert_eq!(server.live_pages().await, 0);
}

#[tokio::test]
async fn a_server_that_stops_waits_for_no_change() {
    let clock = ManualClock::new();
    let server = server(PageLimits::DEFAULT, &clock);
    let (id, _value, _taken) = board(None);
    let client = Client::open(&server, id).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let serving = tokio::spawn(async move {
        let stopped = async move {
            let _ = stopped.await;
        };
        server.serve(listener, stopped).await
    });
    // A request held over a connection; its answer's head is there, so the server has it.
    let mut held = TcpStream::connect(addr).await.unwrap();
    let request = format!(
        "POST {PAGE_PATH} HTTP/1.1\r\nhost: {HOST}\r\norigin: {ORIGIN}\r\n\
         {HEADER_PAGE}: {}\r\n{HEADER_WAIT}: 1\r\n{HEADER_TAKEN}: 0\r\n\r\n",
        client.token
    );
    held.write_all(request.as_bytes()).await.unwrap();
    let mut answer = Vec::new();
    while !answer.ends_with(b"\r\n\r\n") {
        assert_ne!(held.read_buf(&mut answer).await.unwrap(), 0);
    }
    assert!(answer.starts_with(b"HTTP/1.1 200"));
    // The clock stands still: only the stop can end it.
    stop.send(()).unwrap();
    held.read_to_end(&mut answer).await.unwrap();
    let mut last = AnswerRecord::Watching.to_bytes();
    last.extend(QUIET.to_bytes());
    assert!(answer.windows(last.len()).any(|w| w == last));
    serving.await.unwrap().unwrap();
}
