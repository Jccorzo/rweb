//! A form on a page driven by its server, seen from the browser's side (`docs/VIEW.md`,
//! section 14, over a network): who owns an input's value while the server's answer is slow,
//! lost, or a snapshot; what goes up while a request is on its way; and what cannot be sent at
//! all. The server is scripted by hand and each of its answers is held until the test lets it
//! go; the page's outputs are real: the SDK's guest side runs natively, fed with what the
//! client sent up.

// `#[page]` tests the app's `ssr` feature, which this crate does not have.
#![allow(unexpected_cfgs)]

mod support;

use std::rc::Rc;

use rweb::guest::{GuestPageDef, GuestRuntime};
use rweb::prelude::*;
use rweb_protocol::server_page::{HEADER_SEQ, MEDIA_OUTPUT, PAGE_PATH, PageToken};
use rweb_runtime::guest::{GuestPage, GuestPageInfo, GuestState};
use rweb_runtime::server_page::ServerPageStart;
use rweb_runtime::transport::{LocalFuture, Request};
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use rweb_view::guest::answer::AnswerRecord;
use rweb_view::guest::{Input, Output, Start, decode_input, decode_output, encode_input};
use rweb_view::{
    Action, BatchKind, ControlError, ControlValue, Event, Limits, NodeId, decode_events, encode,
    parse_ops,
};
use support::*;

/// What the page of these tests keeps: what it heard, in order, and what it shows.
#[derive(Default)]
struct Heard {
    log: Vec<String>,
    name: String,
    title: String,
    note: String,
    gift: bool,
    clicks: u32,
}

/// A form with a text input of each report mode (`name` reports each edit, `title` when the
/// user is done, `note` with a submit), a checkbox and a button. The page writes what it
/// hears of the name and the note back in upper case, so a write of it that lands on what the
/// user typed since shows.
#[page("/form/{id}")]
pub fn form_page(id: u64, window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("heard", cx, |_, _| Heard::default());
    let s = state.read(cx);
    let (on_name, on_title, on_gift, on_submit, on_click) = (
        state.clone(),
        state.clone(),
        state.clone(),
        state.clone(),
        state.clone(),
    );
    form()
        .id("form")
        .on_submit(move |e, _, cx| {
            let text = |n: &str| e.text(n).unwrap_or_default().to_owned();
            let (name, title, note) = (text("name"), text("title"), text("note"));
            on_submit.update(cx, |s, cx| {
                s.log
                    .push(format!("submit {name}|{title}|{}", short(&note)));
                s.name = name.to_uppercase();
                s.title = title;
                s.note = note.to_uppercase();
                cx.notify();
            });
        })
        .child(div().id("order").child(format!("Order {id}")))
        .child(
            text_input(s.name.clone())
                .id("name")
                .name("name")
                .report(Report::Edit)
                .on_input(move |e, _, cx| {
                    let value = e.value.clone();
                    on_name.update(cx, |s, cx| {
                        s.log.push(format!("name {}", short(&value)));
                        s.name = value.to_uppercase();
                        cx.notify();
                    });
                }),
        )
        .child(
            text_input(s.title.clone())
                .id("title")
                .name("title")
                .report(Report::Done)
                .on_input(move |e, _, cx| {
                    let value = e.value.clone();
                    on_title.update(cx, |s, cx| {
                        s.log.push(format!("title {}", short(&value)));
                        s.title = value;
                        cx.notify();
                    });
                }),
        )
        .child(text_area(s.note.clone()).id("note").name("note"))
        .child(
            checkbox(s.gift)
                .id("gift")
                .name("gift")
                .on_change(move |e, _, cx| {
                    if let ChangeEvent::Checked(c) = e {
                        let c = *c;
                        on_gift.update(cx, |s, cx| {
                            s.log.push(format!("gift {c}"));
                            s.gift = c;
                            cx.notify();
                        });
                    }
                }),
        )
        .child(
            div()
                .id("add")
                .child(format!("{}", s.clicks))
                .on_click(move |_, _, cx| {
                    on_click.update(cx, |s, cx| {
                        s.log.push("click".to_owned());
                        s.clicks += 1;
                        cx.notify();
                    });
                }),
        )
        .child(button().id("send").submit().child("Send"))
        .child(div().id("log").child(s.log.join("; ")))
}

/// A long value as its length, a short one as it is.
fn short(v: &str) -> String {
    if v.len() > 32 {
        format!("({} bytes)", v.len())
    } else {
        v.to_owned()
    }
}

/// A form whose text areas together hold more than one submit carries.
#[page("/long/{id}")]
pub fn long_page(id: u64, window: &mut Window, cx: &mut App) -> Div {
    let heard = window.use_keyed_state("heard", cx, |_, _| 0u32);
    let n = *heard.read(cx);
    form()
        .id("form")
        .on_submit(move |_, _, cx| {
            heard.update(cx, |n, cx| {
                *n += 1;
                cx.notify();
            })
        })
        .children((0..LONG).map(|i| {
            text_area(String::new())
                .id(format!("part {i}"))
                .name(format!("part {i}"))
        }))
        .child(button().id("send").submit().child("Send"))
        .child(div().id("log").child(format!("order {id}: {n}")))
}

/// How many text areas [`long_page`] has: full, they are over one submit's limit by less than
/// one of them.
const LONG: usize = Limits::DEFAULT.max_submit_bytes / Limits::DEFAULT.max_input_bytes;

static PAGES: &[GuestPageDef] = &[__rweb_guest_page_form_page, __rweb_guest_page_long_page];

const QUIET: AnswerRecord = AnswerRecord::End { busy: false };

/// An open form page driven by a scripted server.
struct Live {
    server: Server,
    page: Rc<GuestPage>,
    /// The page as its server runs it.
    native: GuestRuntime,
}

impl Live {
    fn open() -> Self {
        Self::open_page("form", RuntimeLimits::DEFAULT)
    }

    /// Page `/{name}/7`, its client bounded by `limits`.
    fn open_page(name: &str, limits: RuntimeLimits) -> Self {
        let (route, path) = (format!("/{name}/{{id}}"), format!("/{name}/7"));
        let server = Server::default();
        let rt = Runtime::new(Rc::new(server.clone()), Rc::new(DefaultEmbedder), limits);
        let mut native = GuestRuntime::new(PAGES);
        let params = vec![("id".to_owned(), "7".to_owned())];
        let first = native
            .start(&encode_input(&[Input::Start(Start {
                contract: rweb_view::guest::CONTRACT,
                level: Some(rweb_view::vocab::LEVEL),
                origin: Some(ORIGIN.into()),
                route: Some(route.clone()),
                path: Some(path.clone()),
                params: Some(params.clone()),
                grants: Some(vec![]),
                input: None,
            })]))
            .unwrap();
        let Some((BatchKind::Snapshot, frame)) = decode_output(&first, 64).unwrap().batch else {
            panic!("no first frame")
        };
        let info = GuestPageInfo {
            route,
            path,
            params,
            capabilities: Vec::new(),
            input: Vec::new(),
        };
        let start = ServerPageStart {
            token: PageToken::parse("a-token-of-the-test").unwrap(),
            frame,
            busy: false,
        };
        let page = Rc::new(rt.open_server_page(ORIGIN, info, start).unwrap());
        run(page.start());
        assert_eq!(page.state(), GuestState::Idle);
        Self {
            server,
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

    /// The page's output for request `n` (from 0), handled now.
    fn handled(&mut self, n: usize) -> AnswerRecord {
        let body = self.sent()[n].body.clone();
        AnswerRecord::Output(self.native.input(&body).unwrap())
    }

    /// The page as it is now, whole: what a retry is answered with.
    fn snapshot(&mut self) -> AnswerRecord {
        let resync = encode_input(&[Input::Resync]);
        AnswerRecord::Output(self.native.input(&resync).unwrap())
    }

    fn node(&self, key: &str) -> NodeId {
        self.page
            .tree()
            .walk()
            .find(|(_, n, _)| n.props().key() == Some(key))
            .map(|(id, _, _)| id)
            .unwrap()
    }

    fn act(&self, action: Action) -> Result<bool, ControlError> {
        self.page.driver().act(action)
    }

    fn types(&self, key: &str, text: &str) {
        let node = self.node(key);
        let text = text.to_owned();
        assert_eq!(self.act(Action::Edit { node, text }), Ok(true));
    }

    fn click(&self, key: &str) {
        assert!(self.page.click(self.node(key)), "{key} took no click");
    }

    /// The page's tasks, as an embedder drives them.
    fn tasks(&self) -> LocalFuture<()> {
        let page = self.page.clone();
        Box::pin(async move { page.settle().await })
    }

    /// What control `key` shows.
    fn shown(&self, key: &str) -> String {
        match self.page.driver().shown(self.node(key)) {
            Some(ControlValue::Text(t)) => t,
            other => panic!("{key}: {other:?}"),
        }
    }

    /// What the page itself holds for text input `key`, in the tree it drew last.
    fn written(&self, key: &str) -> String {
        let tree = self.page.tree();
        let text = tree.get(self.node(key)).unwrap().text();
        text.unwrap().to_owned()
    }

    /// What the page heard, in order, as it drew it last.
    fn log(&self) -> String {
        let tree = self.page.tree();
        let log = tree.get(self.node("log")).unwrap();
        let text = log.children().iter().next().unwrap();
        tree.get(*text).unwrap().text().unwrap().to_owned()
    }

    fn sent(&self) -> Vec<Request> {
        self.server.requests.borrow().clone()
    }

    fn numbers(&self) -> Vec<String> {
        let of = |r: &Request| {
            r.headers
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(HEADER_SEQ))
                .map(|(_, v)| v.clone())
        };
        self.sent().iter().filter_map(of).collect()
    }

    /// The events request `n` (from 0) carried, in order.
    fn events(&self, n: usize) -> Vec<Event> {
        events_of(&self.sent()[n])
    }

    /// Answers the page's next request with what the page does on it, at once. All of it is taken,
    /// in as many turns as its length asks for.
    fn exchange(&mut self) {
        let n = self.sent().len();
        let pipe = self.answer();
        let mut tasks = self.tasks();
        assert!(poll_once(&mut tasks).is_none(), "nothing was sent");
        let out = self.handled(n);
        pipe.push(&bytes_of(&[out, QUIET]));
        assert!(poll_on(&mut tasks).is_some());
    }
}

fn events_of(r: &Request) -> Vec<Event> {
    decode_input(&r.body)
        .unwrap()
        .iter()
        .filter_map(|i| match i {
            Input::Events(e) => Some(decode_events(e, &Limits::DEFAULT).unwrap()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn bytes_of(records: &[AnswerRecord]) -> Vec<u8> {
    let mut out = Vec::new();
    for r in records {
        r.encode(&mut out);
    }
    out
}

fn value(node: NodeId, edits: u32, value: &str) -> Event {
    Event::Value {
        node,
        edits,
        value: value.to_owned(),
    }
}

/// An output holding the patch `ops`.
fn patch(ops: &str) -> AnswerRecord {
    AnswerRecord::Output(
        Output {
            batch: Some((BatchKind::Patch, encode(&parse_ops(ops).unwrap()))),
            requests: Vec::new(),
        }
        .encode(),
    )
}

// ---- typing while the server answers --------------------------------------------------------

#[test]
fn typing_during_a_slow_answer_loses_nothing_and_the_late_write_is_dropped() {
    let mut l = Live::open();
    let name = l.node("name");
    let (first, second) = (l.answer(), l.answer());
    l.types("name", "a");
    let mut tasks = l.tasks();
    assert!(poll_once(&mut tasks).is_none());
    for text in ["ad", "ada", "ada l"] {
        l.types("name", text);
        assert_eq!(l.shown("name"), text);
        assert!(poll_once(&mut tasks).is_none());
    }
    assert_eq!(l.numbers(), ["1"], "one request in flight at a time");
    // The answer to the first edit: the page's write is based on it, and the user typed on.
    let out = l.handled(0);
    first.push(&bytes_of(&[out, QUIET]));
    assert!(poll_once(&mut tasks).is_none());
    assert_eq!(l.shown("name"), "ada l");
    assert_eq!(l.written("name"), "A", "the write arrived");
    // What waited went up as the input's newest value, once.
    assert_eq!(l.events(1), [value(name, 4, "ada l")]);
    // The page heard them all and nobody types: its write shows.
    let out = l.handled(1);
    second.push(&bytes_of(&[out, QUIET]));
    assert!(poll_once(&mut tasks).is_some());
    assert_eq!(l.log(), "name a; name ada l");
    assert_eq!(l.shown("name"), "ADA L");
}

#[test]
fn a_focused_input_is_not_overwritten_by_an_answer_or_a_snapshot() {
    let mut l = Live::open();
    let name = l.node("name");
    l.act(Action::Focus(name)).unwrap();
    l.types("name", "ada");
    l.exchange();
    assert_eq!(l.written("name"), "ADA", "the write arrived");
    assert_eq!(l.shown("name"), "ada", "and the user is in the input");

    // A lost answer: its retry is answered with the whole page.
    let (first, retry) = (l.answer(), l.answer());
    l.types("name", "ada l");
    let mut tasks = l.tasks();
    assert!(poll_once(&mut tasks).is_none());
    let out = l.handled(1);
    first.push(&bytes_of(&[out])[..9]);
    first.close();
    assert!(poll_once(&mut tasks).is_none());
    assert_eq!(l.numbers(), ["1", "2", "2"]);
    // The user types on before the snapshot comes: nothing in it lands on the input.
    l.types("name", "ada lo");
    let whole = l.snapshot();
    let last = l.answer();
    retry.push(&bytes_of(&[whole, QUIET]));
    assert!(poll_once(&mut tasks).is_none());
    assert_eq!(l.written("name"), "ADA L");
    assert_eq!(l.shown("name"), "ada lo");
    // Also with the focus gone: the count tells.
    l.act(Action::Blur).unwrap();
    let whole = l.snapshot();
    last.push(&bytes_of(&[whole]));
    assert!(poll_once(&mut tasks).is_none());
    assert_eq!(l.shown("name"), "ada lo");
    let out = l.handled(3);
    last.push(&bytes_of(&[out, QUIET]));
    assert!(poll_once(&mut tasks).is_some());
    assert_eq!(l.log(), "name ada; name ada l; name ada lo");
    assert_eq!(l.shown("name"), "ADA LO");
}

// ---- what waits -----------------------------------------------------------------------------

#[test]
fn a_newer_value_takes_the_place_of_the_input_s_waiting_one_and_nothing_else_is_merged() {
    let mut l = Live::open();
    let (name, title, gift, add) = (
        l.node("name"),
        l.node("title"),
        l.node("gift"),
        l.node("add"),
    );
    let (first, second) = (l.answer(), l.answer());
    l.click("add");
    let mut tasks = l.tasks();
    assert!(poll_once(&mut tasks).is_none());
    // While that request waits for its answer:
    l.types("name", "a");
    l.click("gift");
    l.click("gift");
    l.types("name", "ab");
    l.act(Action::Focus(title)).unwrap();
    l.types("title", "t");
    l.act(Action::Blur).unwrap();
    l.click("add");
    l.click("add");
    l.types("name", "abc");
    l.act(Action::Focus(title)).unwrap();
    l.types("title", "to");
    l.act(Action::Blur).unwrap();
    let out = l.handled(0);
    first.push(&bytes_of(&[out, QUIET]));
    assert!(poll_once(&mut tasks).is_none());
    let change = |edits, on| Event::Change {
        node: gift,
        edits,
        value: ControlValue::Checked(on),
    };
    let click = Event::Click { node: add };
    assert_eq!(
        l.events(1),
        [
            // Where its first report was, with its newest value and count.
            value(name, 3, "abc"),
            change(1, true),
            change(2, false),
            value(title, 2, "to"),
            click.clone(),
            click,
        ]
    );
    let out = l.handled(1);
    second.push(&bytes_of(&[out, QUIET]));
    assert!(poll_once(&mut tasks).is_some());
    assert_eq!(
        l.log(),
        "click; name abc; gift true; gift false; title to; click; click"
    );
}

#[test]
fn a_full_queue_loses_no_typing_and_refuses_what_it_cannot_send() {
    let mut limits = RuntimeLimits::DEFAULT;
    limits.guest.max_queued_events = 2;
    let mut l = Live::open_page("form", limits);
    let (name, gift) = (l.node("name"), l.node("gift"));
    assert_eq!(l.act(Action::Toggle(gift)), Ok(true));
    assert_eq!(l.act(Action::Toggle(gift)), Ok(true));
    // Two wait: a toggle and a submit do nothing rather than change what the page never hears.
    assert_eq!(l.act(Action::Toggle(gift)), Ok(false));
    let unchanged = Some(ControlValue::Checked(false));
    assert_eq!(l.page.driver().shown(gift), unchanged);
    assert!(!l.page.click(l.node("send")));
    // Typing goes on: at most one record more for each input.
    for text in ["a", "ab", "abc", "abcd"] {
        l.types("name", text);
    }
    l.exchange();
    let toggled = |edits, on| Event::Change {
        node: gift,
        edits,
        value: ControlValue::Checked(on),
    };
    let sent = [toggled(1, true), toggled(2, false), value(name, 4, "abcd")];
    assert_eq!(l.events(0), sent);
    // There is room again.
    l.click("send");
    l.exchange();
    assert!(l.log().ends_with("name abcd; submit ABCD||"), "{}", l.log());
}

#[test]
fn a_value_typed_after_a_submit_that_waits_goes_after_it() {
    let mut l = Live::open();
    let name = l.node("name");
    let (first, second) = (l.answer(), l.answer());
    l.click("add");
    let mut tasks = l.tasks();
    assert!(poll_once(&mut tasks).is_none());
    // Typed, submitted, and typed on. Before the submit, the newer value would be older news
    // to the page once it heard the submit, and what it writes would take the text back.
    l.types("name", "a");
    l.click("send");
    l.types("name", "ab");
    l.types("name", "abc");
    let out = l.handled(0);
    first.push(&bytes_of(&[out, QUIET]));
    assert!(poll_once(&mut tasks).is_none());
    let events = l.events(1);
    assert_eq!(events.len(), 3, "{events:?}");
    assert_eq!(events[0], value(name, 1, "a"));
    let Event::Submit { fields, .. } = &events[1] else {
        panic!("{events:?}")
    };
    assert_eq!(fields[0].value, ControlValue::Text("a".to_owned()));
    assert_eq!(events[2], value(name, 3, "abc"));
    let out = l.handled(1);
    second.push(&bytes_of(&[out, QUIET]));
    assert!(poll_once(&mut tasks).is_some());
    assert_eq!(l.log(), "click; name a; submit a||; name abc");
    assert_eq!(l.shown("name"), "ABC");
}

#[test]
fn a_submit_during_a_slow_answer_carries_what_the_form_shows_and_runs_once() {
    let mut l = Live::open();
    let (first, second, retry) = (l.answer(), l.answer(), l.answer());
    l.types("name", "a");
    let mut tasks = l.tasks();
    assert!(poll_once(&mut tasks).is_none());
    l.types("name", "ada");
    l.types("title", "Order");
    l.types("note", "Ring");
    l.click("send");
    let out = l.handled(0);
    first.push(&bytes_of(&[out, QUIET]));
    assert!(poll_once(&mut tasks).is_none());
    assert_eq!(l.shown("name"), "ada", "the late write");
    // The submit's own answer is lost after the server applied it: the same request again,
    // which the server answers with the page as it is, without running it again.
    let out = l.handled(1);
    second.push(&bytes_of(&[out])[..5]);
    second.close();
    assert!(poll_once(&mut tasks).is_none());
    assert_eq!(l.numbers(), ["1", "2", "2"]);
    assert_eq!(l.sent()[1].body, l.sent()[2].body);
    let whole = l.snapshot();
    retry.push(&bytes_of(&[whole, QUIET]));
    assert!(poll_once(&mut tasks).is_some());
    assert_eq!(l.log(), "name a; name ada; submit ada|Order|Ring");
    assert_eq!(
        (l.shown("name"), l.shown("note")),
        ("ADA".into(), "RING".into())
    );
}

#[test]
fn each_report_mode_sends_exactly_what_it_says() {
    let mut l = Live::open();
    let (name, title, note) = (l.node("name"), l.node("title"), l.node("note"));
    // `edit`: each edit, with its value.
    for (i, text) in ["a", "ad"].iter().enumerate() {
        l.types("name", text);
        l.exchange();
        assert_eq!(l.events(i), [value(name, i as u32 + 1, text)]);
    }
    // `done`: nothing while the user types, the value once when they leave the input.
    l.act(Action::Focus(title)).unwrap();
    l.types("title", "O");
    l.types("title", "Or");
    assert!(!l.page.has_work());
    l.act(Action::Focus(note)).unwrap();
    l.exchange();
    assert_eq!(l.events(2), [value(title, 2, "Or")]);
    // `submit`: nothing, also when they leave it; the submit carries it, with its count.
    l.types("note", "Ring");
    l.act(Action::Blur).unwrap();
    assert!(!l.page.has_work());
    l.click("send");
    l.exchange();
    let events = l.events(3);
    let [Event::Submit { fields, .. }] = &events[..] else {
        panic!("{events:?}")
    };
    let said: Vec<(&str, u32, &ControlValue)> = fields
        .iter()
        .map(|f| (f.name.as_str(), f.edits, &f.value))
        .collect();
    let text = |t: &str| ControlValue::Text(t.to_owned());
    assert_eq!(
        said,
        [
            ("name", 2, &text("AD")),
            ("title", 2, &text("Or")),
            ("note", 1, &text("Ring")),
            ("gift", 0, &ControlValue::Checked(false)),
        ]
    );
    assert_eq!(l.numbers(), ["1", "2", "3", "4"]);
}

// ---- a page out of step ---------------------------------------------------------------------

#[test]
fn a_write_the_server_cannot_have_based_on_anything_is_refused_and_a_snapshot_keeps_the_text() {
    let mut l = Live::open();
    let name = l.node("name");
    let (first, second) = (l.answer(), l.answer());
    l.types("name", "ada");
    let mut tasks = l.tasks();
    assert!(poll_once(&mut tasks).is_none());
    // A count ahead of the user's: the batch is refused whole, and so is what follows it.
    first.push(&bytes_of(&[
        patch(&format!("text {name} \"no\"\nset {name} edits=9")),
        patch(&format!("text {name} \"nor this\"\nset {name} edits=1")),
        QUIET,
    ]));
    assert!(poll_once(&mut tasks).is_none(), "{:?}", l.page.state());
    assert_eq!(l.shown("name"), "ada");
    assert_eq!(l.written("name"), "");
    assert!(l.page.banner().is_some(), "nothing says the page is behind");
    // The next request, sent at once, asks for the whole page.
    let sent = l.sent();
    assert_eq!(l.numbers(), ["1", "2"]);
    assert_eq!(decode_input(&sent[1].body).unwrap(), [Input::Resync]);
    let _ = l.handled(0);
    let whole = l.handled(1);
    second.push(&bytes_of(&[whole, QUIET]));
    assert!(poll_once(&mut tasks).is_some());
    assert_eq!(l.page.banner(), None);
    assert_eq!(l.shown("name"), "ADA");
}

// ---- what cannot be sent --------------------------------------------------------------------

#[test]
fn a_submit_over_its_limit_is_refused_here_and_the_largest_one_is_sent() {
    let mut l = Live::open_page("long", RuntimeLimits::DEFAULT);
    let full = "x".repeat(Limits::DEFAULT.max_input_bytes);
    for i in 0..LONG {
        l.types(&format!("part {i}"), &full);
    }
    let send = l.node("send");
    let refused = l.act(Action::Activate(send));
    let limit = Limits::DEFAULT.max_submit_bytes;
    let over = match refused {
        Err(ControlError::SubmitTooLarge { bytes, limit: l }) if l == limit => bytes - limit,
        other => panic!("{other:?}"),
    };
    assert!(!l.page.click(send));
    assert!(!l.page.has_work(), "something waits to be sent");
    assert_eq!(l.sent().len(), 0);
    // The user makes it shorter and sends it: a submit of the largest size goes, in a body
    // every server takes.
    l.types("part 0", &full[over..]);
    l.click("send");
    l.exchange();
    let body = l.sent()[0].body.len();
    let most = Limits::DEFAULT.max_events_bytes();
    assert!(body > limit && body <= most, "{body}");
    assert_eq!(l.log(), "order 7: 1");
}

#[test]
fn what_one_request_cannot_carry_goes_with_the_next_in_order() {
    let mut l = Live::open();
    let (first, second, third) = (l.answer(), l.answer(), l.answer());
    l.click("add");
    let mut tasks = l.tasks();
    assert!(poll_once(&mut tasks).is_none());
    // While that is answered: submits that together are larger than a request may be.
    let full = Limits::DEFAULT.max_input_bytes;
    let most = Limits::DEFAULT.max_events_bytes();
    let count = most / full + 2;
    for i in 0..count {
        l.types("note", &format!("{i:02}{}", "x".repeat(full - 2)));
        l.click("send");
    }
    let out = l.handled(0);
    first.push(&bytes_of(&[out, QUIET]));
    assert!(poll_once(&mut tasks).is_none());
    let out = l.handled(1);
    second.push(&bytes_of(&[out, QUIET]));
    assert!(poll_on(&mut tasks).is_none());
    let out = l.handled(2);
    third.push(&bytes_of(&[out, QUIET]));
    assert!(poll_on(&mut tasks).is_some());
    assert_eq!(l.numbers(), ["1", "2", "3"]);
    assert!(l.sent().iter().all(|r| r.body.len() <= most));
    let sent: Vec<u32> = (1..=2)
        .flat_map(|n| l.events(n))
        .map(|e| match e {
            Event::Submit { fields, .. } => fields[2].edits,
            other => panic!("{other:?}"),
        })
        .collect();
    let every: Vec<u32> = (1..=count as u32).collect();
    assert_eq!(sent, every, "each submit once, in order");
}
