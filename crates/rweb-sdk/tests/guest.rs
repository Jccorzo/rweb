//! The guest side of the SDK, run natively: a page declared with `#[page]` started from a
//! start record, clicked by node id, its server function call made as a request and resumed
//! by the answer, a resync answered with a snapshot, and every call out of order refused; the rows
//! of its list in the form its host reads; and the same page rendered natively for its first
//! frame, as the server renders it.

// `#[page]` and `#[server]` test the app's `ssr` feature, which this crate does not have: here
// the code is always the client build's.
#![allow(unexpected_cfgs)]

use std::num::NonZeroU32;
use std::time::Duration;

use rweb::guest::{
    FirstFrameError, GuestFault, GuestPageDef, GuestRuntime, PageInput, first_frame,
    first_frame_for_level,
};
use rweb::prelude::*;
use rweb::timer::{Every, after, every};
use rweb_view::guest::{Command, Input, Output, Response, Start, decode_output, encode_input};
use rweb_view::vocab::Outcome;
use rweb_view::{
    BatchKind, ControlValue, Event, Field, Limits, NodeId, Op, RowRange, Tree, decode,
    encode_events, template,
};

/// Doubles a number on the server.
#[server]
pub async fn double(n: u64) -> Result<u64, RpcError> {
    Ok(n * 2)
}

struct Shown {
    text: String,
}

/// A counter page: a text, a `+` button, and a `double` button that calls the server.
#[page("/count/{start}")]
pub fn counter(start: u64, window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("n", cx, |_, _| Shown {
        text: start.to_string(),
    });
    let text = state.read(cx).text.clone();
    let add = state.clone();
    let dbl = state.clone();
    v_flex()
        .id("root")
        .child(div().id("n").child(text))
        .child(div().id("add").child("+").on_click(move |_, _, cx| {
            add.update(cx, |s, cx| {
                let n: u64 = s.text.parse().unwrap_or(0);
                s.text = (n + 1).to_string();
                cx.notify();
            });
        }))
        .child(div().id("double").child("x2").on_click(move |_, _, cx| {
            let state = dbl.clone();
            cx.spawn(async move |cx| {
                let n: u64 = state.update(cx, |s, _| s.text.parse().unwrap_or(0));
                let text = match double(n).await {
                    Ok(v) => v.to_string(),
                    Err(e) => format!("failed: {e}"),
                };
                state.update(cx, |s, cx| {
                    s.text = text;
                    cx.notify();
                });
            })
            .detach();
        }))
}

static PAGES: &[GuestPageDef] = &[__rweb_guest_page_counter];

fn start_input(route: &str, start: &str, schemas: Vec<(String, u64)>) -> Vec<u8> {
    encode_input(&[Input::Start(Start {
        contract: 1,
        level: Some(rweb_view::vocab::LEVEL),
        origin: Some("https://example.com".into()),
        route: Some(route.into()),
        path: Some(format!("/count/{start}")),
        params: Some(vec![("start".into(), start.into())]),
        grants: Some(vec![]),
        input: Some(
            postcard::to_allocvec(&PageInput {
                props: Vec::new(),
                schemas,
            })
            .unwrap(),
        ),
    })])
}

/// Applies each output's batch to `tree`, as a reader would.
fn apply(tree: &mut Tree, bytes: &[u8]) -> Output {
    let out = decode_output(bytes, 64).unwrap();
    if let Some((kind, batch)) = &out.batch {
        match kind {
            BatchKind::Snapshot => {
                *tree = Tree::new();
                tree.apply_snapshot(batch, &Limits::DEFAULT).unwrap();
            }
            BatchKind::Patch => {
                tree.apply_patch(batch, &Limits::DEFAULT).unwrap();
            }
        }
    }
    out
}

fn node(tree: &Tree, key: &str) -> NodeId {
    tree.walk()
        .find(|(_, n, _)| n.props().key() == Some(key))
        .map(|(id, _, _)| id)
        .unwrap()
}

fn click(node: NodeId) -> Vec<u8> {
    encode_input(&[Input::Events(encode_events(&[Event::Click { node }]))])
}

fn schemas() -> Vec<(String, u64)> {
    vec![("double".into(), 0xabc)]
}

#[test]
fn a_page_starts_from_its_start_record_and_clicks_give_patches() {
    let mut rt = GuestRuntime::new(PAGES);
    let mut tree = Tree::new();
    let out = apply(
        &mut tree,
        &rt.start(&start_input("/count/{start}", "4", schemas()))
            .unwrap(),
    );
    assert!(matches!(out.batch, Some((BatchKind::Snapshot, _))));
    assert!(out.requests.is_empty());
    assert!(tree.dump().contains("\"4\""), "{}", tree.dump());

    let target = node(&tree, "add");
    let out = apply(&mut tree, &rt.input(&click(target)).unwrap());
    assert!(matches!(out.batch, Some((BatchKind::Patch, _))));
    assert!(tree.dump().contains("\"5\""), "{}", tree.dump());

    // Nothing asked for a render: no batch.
    let out = rt
        .input(&encode_input(&[Input::Unknown { tag: 9 }]))
        .unwrap();
    assert_eq!(decode_output(&out, 64).unwrap(), Output::default());
}

#[test]
fn a_server_function_call_is_a_request_and_its_answer_resumes_the_task() {
    let mut rt = GuestRuntime::new(PAGES);
    let mut tree = Tree::new();
    apply(
        &mut tree,
        &rt.start(&start_input("/count/{start}", "21", schemas()))
            .unwrap(),
    );
    let target = node(&tree, "double");
    let out = apply(&mut tree, &rt.input(&click(target)).unwrap());
    assert!(out.batch.is_none(), "nothing changed yet");
    let [request] = out.requests.as_slice() else {
        panic!("{out:?}")
    };
    let Command::Call { name, schema, body } = &request.command else {
        panic!("{request:?}")
    };
    assert_eq!(name, "double");
    assert_eq!(*schema, 0xabc);
    assert_eq!(postcard::from_bytes::<(u64,)>(body).unwrap(), (21,));
    assert_eq!(rt.live_tasks(), 1);

    let reply = postcard::to_allocvec(&Ok::<u64, RpcError>(42)).unwrap();
    let answer = encode_input(&[Input::Response(Response::new(
        request.number,
        Outcome::Ok,
        reply,
    ))]);
    let out = apply(&mut tree, &rt.input(&answer).unwrap());
    assert!(matches!(out.batch, Some((BatchKind::Patch, _))));
    assert!(tree.dump().contains("\"42\""), "{}", tree.dump());
    assert_eq!(rt.live_tasks(), 0);
}

#[test]
fn a_failed_call_reaches_the_page_as_its_error() {
    let mut rt = GuestRuntime::new(PAGES);
    let mut tree = Tree::new();
    apply(
        &mut tree,
        &rt.start(&start_input("/count/{start}", "1", schemas()))
            .unwrap(),
    );
    let out = rt.input(&click(node(&tree, "double"))).unwrap();
    let number = decode_output(&out, 64).unwrap().requests[0].number;
    let answer = encode_input(&[Input::Response(Response::status(number, 503, "down"))]);
    apply(&mut tree, &rt.input(&answer).unwrap());
    assert!(
        tree.dump().contains("server error 503: down"),
        "{}",
        tree.dump()
    );

    // A function without a schema in the table fails without a request.
    let mut rt = GuestRuntime::new(PAGES);
    let mut tree = Tree::new();
    apply(
        &mut tree,
        &rt.start(&start_input("/count/{start}", "1", vec![]))
            .unwrap(),
    );
    let target = node(&tree, "double");
    let out = apply(&mut tree, &rt.input(&click(target)).unwrap());
    assert!(out.requests.is_empty());
    assert!(tree.dump().contains("no schema hash"), "{}", tree.dump());
}

#[test]
fn a_resync_is_answered_with_a_snapshot() {
    let mut rt = GuestRuntime::new(PAGES);
    let mut tree = Tree::new();
    apply(
        &mut tree,
        &rt.start(&start_input("/count/{start}", "1", schemas()))
            .unwrap(),
    );
    let out = apply(
        &mut tree,
        &rt.input(&encode_input(&[Input::Resync])).unwrap(),
    );
    assert!(matches!(out.batch, Some((BatchKind::Snapshot, _))));
    // A click and a resync in one call: one batch, the snapshot.
    let input = encode_input(&[
        Input::Events(encode_events(&[Event::Click {
            node: node(&tree, "add"),
        }])),
        Input::Resync,
    ]);
    let out = apply(&mut tree, &rt.input(&input).unwrap());
    assert!(matches!(out.batch, Some((BatchKind::Snapshot, _))));
    assert!(tree.dump().contains("\"2\""), "{}", tree.dump());
}

#[test]
fn calls_out_of_order_and_unknown_pages_are_refused() {
    let mut rt = GuestRuntime::new(PAGES);
    assert_eq!(
        rt.input(&click(NodeId::new(1).unwrap())),
        Err(GuestFault::OutOfOrder)
    );
    assert!(matches!(
        rt.start(&start_input("/nowhere", "1", vec![])),
        Err(GuestFault::NoPage(_))
    ));
    assert!(matches!(
        rt.start(&start_input("/count/{start}", "x", vec![])),
        Err(GuestFault::Page(rweb::guest::PageError::BadParam { .. }))
    ));
    let mut rt = GuestRuntime::new(PAGES);
    rt.start(&start_input("/count/{start}", "1", vec![]))
        .unwrap();
    assert_eq!(
        rt.start(&start_input("/count/{start}", "1", vec![])),
        Err(GuestFault::OutOfOrder)
    );
    assert!(matches!(
        rt.input(&[0x0a, 0x00]),
        Err(GuestFault::BadInput(_))
    ));
    assert_eq!(GuestFault::OutOfOrder.code(), 2);
}

/// A page with a link where none may lead.
#[page("/astray")]
pub fn astray() -> Div {
    div().child(rweb::ui::link("ftp://a.test", "a"))
}

#[test]
fn a_fault_shown_says_what_was_wrong() {
    let says = |pages: &'static [GuestPageDef], input: &[u8]| {
        let fault = GuestRuntime::new(pages).start(input).unwrap_err();
        fault.to_string()
    };
    assert_eq!(
        says(PAGES, &[0x0a, 0x05]),
        "the input is not what the call expects: at byte 1: a record of 5 bytes runs past the end"
    );
    assert_eq!(
        says(PAGES, &encode_input(&[Input::Resync])),
        "the input is not what the call expects: the start call holds one start record"
    );
    let start = |route: &str, input: &[u8]| {
        encode_input(&[Input::Start(Start {
            contract: 1,
            route: Some(route.into()),
            params: Some(vec![("start".into(), "9".into())]),
            input: Some(input.to_vec()),
            ..Start::default()
        })])
    };
    assert_eq!(
        says(PAGES, &start("/count/{start}", &[7])),
        "the input is not what the call expects: the page input: Hit the end of buffer, \
         expected more data"
    );
    static ASTRAY: &[GuestPageDef] = &[__rweb_guest_page_astray];
    assert_eq!(
        says(ASTRAY, &start("/astray", &[0, 0])),
        "the page cannot be drawn: its URL \"ftp://a.test\" is refused: it is not relative and its \
         scheme is none of http, https, mailto"
    );
    let mut rt = GuestRuntime::new(PAGES);
    rt.start(&start("/count/{start}", &[0, 0])).unwrap();
    let events = encode_input(&[Input::Events(vec![0x01])]);
    assert_eq!(
        rt.input(&events).unwrap_err().to_string(),
        "the input is not what the call expects: the events: at byte 1: the bytes end too early"
    );
}

#[test]
fn a_start_record_needs_the_route_and_its_parameters_and_nothing_else() {
    // Only what this guest needs: it starts.
    let minimal = Start {
        contract: 1,
        route: Some("/count/{start}".into()),
        params: Some(vec![("start".into(), "9".into())]),
        ..Start::default()
    };
    let mut rt = GuestRuntime::new(PAGES);
    let mut tree = Tree::new();
    apply(
        &mut tree,
        &rt.start(&encode_input(&[Input::Start(minimal.clone())]))
            .unwrap(),
    );
    assert!(tree.dump().contains("\"9\""), "{}", tree.dump());
    // Without either, it gives up.
    for (missing, start) in [
        (
            "route",
            Start {
                route: None,
                ..minimal.clone()
            },
        ),
        (
            "params",
            Start {
                params: None,
                ..minimal.clone()
            },
        ),
    ] {
        let mut rt = GuestRuntime::new(PAGES);
        assert_eq!(
            rt.start(&encode_input(&[Input::Start(start)])),
            Err(GuestFault::MissingField(missing))
        );
    }
}

#[test]
fn an_answer_to_no_waiting_request_is_ignored() {
    let mut rt = GuestRuntime::new(PAGES);
    rt.start(&start_input("/count/{start}", "1", vec![]))
        .unwrap();
    let stray = Response::new(NonZeroU32::new(77).unwrap(), Outcome::Ok, vec![]);
    let out = rt.input(&encode_input(&[Input::Response(stray)])).unwrap();
    assert_eq!(decode_output(&out, 64).unwrap(), Output::default());
}

#[test]
fn capability_methods_outside_a_guest_answer_an_error() {
    let net: OriginHttp = rweb::caps::__runtime_only::grant(0, "https://example.com");
    let got = poll_ready(net.get("/x"));
    assert!(
        got.unwrap_err()
            .contains("only available to a page in the browser")
    );
}

fn poll_ready<F: std::future::Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    match f.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(v) => v,
        std::task::Poll::Pending => panic!("pending"),
    }
}

#[test]
fn a_panic_is_handed_over_as_a_panic_log_record() {
    let record = rweb::guest::__export::panic_record("index out of bounds");
    // Skipped by a reader of view output, read by a reader of log lines.
    let output = decode_output(&record, 8).unwrap();
    assert!(output.batch.is_none() && output.requests.is_empty());
    let logs = rweb_view::guest::decode_logs(&record);
    assert_eq!(logs.lines.len(), 1);
    assert_eq!(logs.lines[0].kind, rweb_view::guest::log::PANIC);
    assert_eq!(logs.lines[0].text, "index out of bounds");
}

#[test]
fn the_self_description_guest_pages_writes_reads_back() {
    use rweb::guest::__export::{section, section_len};
    use rweb_view::guest::section::{Description, NAME};
    // The custom section's name the macro writes with `link_section`.
    assert_eq!(NAME, "rweb.guest");
    const ROUTES: &[&str] = &["/count/{start}", "/orders/{id}/actions"];
    const BUILD: Option<rweb::meta::BuildIdentity> = __rweb_guest_page_counter.build;
    const BYTES: [u8; section_len(ROUTES, BUILD)] =
        section::<{ section_len(ROUTES, BUILD) }>(ROUTES, BUILD);
    let d = Description::decode(&BYTES).unwrap();
    assert_eq!(d.contract, rweb_view::guest::CONTRACT);
    // A host that knows no templates runs its pages too: they look at the level before they send any.
    assert_eq!(d.level, Some(rweb_view::vocab::NEEDED_LEVEL));
    assert_eq!(d.routes, ROUTES);
    // The identity `#[page]` computed for this crate, as the module carries it.
    let build = BUILD.expect("a page compiled by cargo has a build identity");
    assert_eq!(d.build.as_deref(), Some(&build.as_bytes()[..]));
    const NONE: [u8; section_len(ROUTES, None)] =
        section::<{ section_len(ROUTES, None) }>(ROUTES, None);
    assert_eq!(Description::decode(&NONE).unwrap().build, None);
}

#[test]
fn a_module_carries_the_one_build_identity_of_its_pages() {
    use rweb::guest::__export::one_build;
    use rweb::meta::BuildIdentity;
    // Every page of this crate carries the same identity.
    assert_eq!(one_build(PAGES), __rweb_guest_page_counter.build);
    assert!(one_build(PAGES).is_some());
    assert_eq!(one_build(&[]), None);
    let other = GuestPageDef {
        build: Some(BuildIdentity::from_bytes([1; 32])),
        ..__rweb_guest_page_counter
    };
    let none = GuestPageDef {
        build: None,
        ..__rweb_guest_page_counter
    };
    assert_eq!(one_build(&[none, none]), None);
    for mixed in [[__rweb_guest_page_counter, other], [none, other]] {
        let panic = std::panic::catch_unwind(|| one_build(&mixed)).unwrap_err();
        let message = panic.downcast_ref::<&str>().copied().unwrap_or_default();
        assert!(message.contains("one build identity"), "{message}");
    }
}

/// A page that starts a task in its render and asks for the network: neither may happen on
/// the server.
#[page("/eager/{n}")]
pub fn eager(n: u64, net: OriginHttp, window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("eager", cx, |_, _| Shown {
        text: format!("n = {n}"),
    });
    let text = state.read(cx).text.clone();
    let later = state.clone();
    cx.spawn(async move |cx| {
        let got = net.get("/x").await;
        later.update(cx, |s, cx| {
            s.text = format!("{got:?}");
            cx.notify();
        });
    })
    .detach();
    v_flex().id("root").child(div().id("n").child(text))
}

#[test]
fn a_first_frame_is_the_bytes_of_the_guest_s_first_snapshot() {
    let frame = first_frame(
        __rweb_guest_page_counter.render,
        vec![("start".into(), "4".into())],
        Vec::new(),
    )
    .unwrap();
    let mut rt = GuestRuntime::new(PAGES);
    let out = decode_output(
        &rt.start(&start_input("/count/{start}", "4", schemas()))
            .unwrap(),
        64,
    )
    .unwrap();
    let Some((BatchKind::Snapshot, first)) = out.batch else {
        panic!("{out:?}")
    };
    assert_eq!(frame, first);
    // The page's route parameter is its argument there too.
    let other = first_frame(
        __rweb_guest_page_counter.render,
        vec![("start".into(), "5".into())],
        Vec::new(),
    )
    .unwrap();
    assert_ne!(other, frame);
    // A parameter that does not parse is the page's error, as in a guest.
    assert!(matches!(
        first_frame(
            __rweb_guest_page_counter.render,
            vec![("start".into(), "x".into())],
            Vec::new()
        ),
        Err(FirstFrameError::Page(
            rweb::guest::PageError::BadParam { .. }
        ))
    ));
}

#[test]
fn a_first_frame_runs_no_task_and_its_capabilities_are_inert() {
    // The task the render spawned is dropped unpolled (it would use the capability and change
    // the text), and the capability is there without a grant: the frame renders.
    let frame = first_frame(
        __rweb_guest_page_eager.render,
        vec![("n".into(), "3".into())],
        Vec::new(),
    )
    .unwrap();
    let mut tree = Tree::new();
    tree.apply_snapshot(&frame, &Limits::DEFAULT).unwrap();
    assert!(tree.dump().contains("n = 3"), "{}", tree.dump());
    assert!(!tree.dump().contains("Err"), "{}", tree.dump());
}

#[test]
fn runtimes_sharing_a_thread_keep_their_requests_apart() {
    let (mut a, mut b) = (GuestRuntime::new(PAGES), GuestRuntime::new(PAGES));
    let (mut ta, mut tb) = (Tree::new(), Tree::new());
    apply(
        &mut ta,
        &a.start(&start_input("/count/{start}", "1", schemas()))
            .unwrap(),
    );
    apply(
        &mut tb,
        &b.start(&start_input("/count/{start}", "5", schemas()))
            .unwrap(),
    );
    // A's call is A's request, though B started last.
    let at = node(&ta, "double");
    let out_a = apply(&mut ta, &a.input(&click(at)).unwrap());
    let [ra] = out_a.requests.as_slice() else {
        panic!("{out_a:?}")
    };
    let bt = node(&tb, "double");
    let out_b = apply(&mut tb, &b.input(&click(bt)).unwrap());
    let [rb] = out_b.requests.as_slice() else {
        panic!("{out_b:?}")
    };
    // Each numbers its own.
    assert_eq!((ra.number.get(), rb.number.get()), (1, 1));
    assert!(!a.busy() && !b.busy(), "both wait for their host");
    let answer = |n, v: u64| {
        encode_input(&[Input::Response(Response::new(
            n,
            Outcome::Ok,
            postcard::to_allocvec(&Ok::<u64, RpcError>(v)).unwrap(),
        ))])
    };
    apply(&mut ta, &a.input(&answer(ra.number, 2)).unwrap());
    assert!(ta.dump().contains("\"2\""), "{}", ta.dump());
    assert!(tb.dump().contains("\"5\""), "{}", tb.dump());
    apply(&mut tb, &b.input(&answer(rb.number, 10)).unwrap());
    assert!(tb.dump().contains("\"10\""), "{}", tb.dump());
    assert_eq!((a.live_tasks(), b.live_tasks()), (0, 0));
}

thread_local! {
    static GATE: std::cell::RefCell<(bool, Option<std::task::Waker>)> =
        const { std::cell::RefCell::new((false, None)) };
}

/// A future of the page's own work: ready once the test opens the gate.
async fn gate() {
    std::future::poll_fn(|cx| {
        GATE.with(|g| {
            let mut g = g.borrow_mut();
            if g.0 {
                std::task::Poll::Ready(())
            } else {
                g.1 = Some(cx.waker().clone());
                std::task::Poll::Pending
            }
        })
    })
    .await
}

/// A page whose click starts work of its own (not a request of its host).
#[page("/work")]
pub fn work(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("w", cx, |_, _| Shown {
        text: "idle".into(),
    });
    let text = state.read(cx).text.clone();
    let s = state.clone();
    v_flex()
        .id("root")
        .child(div().id("t").child(text))
        .child(div().id("go").child("go").on_click(move |_, _, cx| {
            let state = s.clone();
            cx.spawn(async move |cx| {
                gate().await;
                state.update(cx, |s, cx| {
                    s.text = "done".into();
                    cx.notify();
                });
            })
            .detach();
        }))
}

#[test]
fn work_of_its_own_keeps_a_runtime_busy_and_wakes_its_driver() {
    struct Count(std::sync::atomic::AtomicUsize);
    impl std::task::Wake for Count {
        fn wake(self: std::sync::Arc<Self>) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
    static WORK: &[GuestPageDef] = &[__rweb_guest_page_work];
    let count = std::sync::Arc::new(Count(Default::default()));
    let mut rt = GuestRuntime::new(WORK);
    rt.set_waker(std::task::Waker::from(count.clone()));
    let mut tree = Tree::new();
    let mut start = start_input("/work", "0", Vec::new());
    // The route has no parameters.
    if let [Input::Start(s)] = rweb_view::guest::decode_input(&start)
        .unwrap()
        .as_mut_slice()
    {
        s.params = Some(Vec::new());
        start = encode_input(&[Input::Start(s.clone())]);
    }
    apply(&mut tree, &rt.start(&start).unwrap());
    assert!(!rt.busy(), "nothing runs");
    let go = node(&tree, "go");
    apply(&mut tree, &rt.input(&click(go)).unwrap());
    assert!(rt.busy(), "its task waits for work of its own");
    assert_eq!(count.0.load(std::sync::atomic::Ordering::Relaxed), 0);
    // The work is done outside any call: the runtime's waker is woken.
    GATE.with(|g| {
        let mut g = g.borrow_mut();
        g.0 = true;
        g.1.take().unwrap().wake();
    });
    assert_eq!(count.0.load(std::sync::atomic::Ordering::Relaxed), 1);
    assert!(rt.busy());
    // An input call with no records runs it.
    let out = apply(&mut tree, &rt.input(&[]).unwrap());
    assert!(matches!(out.batch, Some((BatchKind::Patch, _))));
    assert!(tree.dump().contains("\"done\""), "{}", tree.dump());
    assert!(!rt.busy());
    assert_eq!(rt.live_tasks(), 0);
}

/// A page that writes down what its handlers hear, one word after another.
#[page("/heard")]
pub fn heard(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("heard", cx, |_, _| String::new());
    let words = state.read(cx).clone();
    let hears = move || {
        let state = state.clone();
        move |word: String, cx: &mut App| {
            state.update(cx, |s, cx| {
                s.push_str(&word);
                s.push(';');
                cx.notify();
            });
        }
    };
    let (rows, value, sent, clicked) = (hears(), hears(), hears(), hears());
    v_flex()
        .child(div().id("heard").child(words))
        .child(
            form()
                .id("form")
                .on_submit(move |e, _, cx| {
                    sent(format!("sent {}", e.text("name").unwrap_or_default()), cx);
                })
                .child(
                    text_input("")
                        .id("name")
                        .name("name")
                        .report(Report::Edit)
                        .on_input(move |e, _, cx| value(e.value.clone(), cx)),
                )
                .child(button().id("send").submit().child("Send")),
        )
        .child(
            button()
                .id("add")
                .child("+")
                .on_click(move |_, _, cx| clicked("+".into(), cx)),
        )
        .child(
            list(5000, 24)
                .id("rows")
                .child(list_rest())
                .on_viewport(move |e, _, cx| rows(format!("{} to {}", e.first, e.last), cx)),
        )
}

#[test]
fn of_what_comes_at_once_an_input_s_newest_value_and_a_list_s_newest_rows_are_heard() {
    static HEARD: &[GuestPageDef] = &[__rweb_guest_page_heard];
    let hears = |events: &dyn Fn(&Tree) -> Vec<Event>| {
        let mut rt = GuestRuntime::new(HEARD);
        let mut tree = Tree::new();
        let start = Start {
            contract: 1,
            level: Some(rweb_view::vocab::LEVEL),
            route: Some("/heard".into()),
            path: Some("/heard".into()),
            params: Some(Vec::new()),
            grants: Some(Vec::new()),
            input: Some(
                postcard::to_allocvec(&PageInput {
                    props: Vec::new(),
                    schemas: Vec::new(),
                })
                .unwrap(),
            ),
            ..Start::default()
        };
        apply(
            &mut tree,
            &rt.start(&encode_input(&[Input::Start(start)])).unwrap(),
        );
        // Each in a record of its own, as a host sends them.
        let input: Vec<Input> = events(&tree)
            .iter()
            .map(|e| Input::Events(encode_events(std::slice::from_ref(e))))
            .collect();
        apply(&mut tree, &rt.input(&encode_input(&input)).unwrap());
        let shown = tree.get(node(&tree, "heard")).unwrap().children()[0];
        tree.get(shown).unwrap().text().unwrap().to_owned()
    };
    let rows = |t: &Tree, first: u32| Event::Viewport {
        node: node(t, "rows"),
        rows: RowRange {
            first,
            last: first + 1,
        },
    };
    let value = |t: &Tree, edits: u32, value: &str| Event::Value {
        node: node(t, "name"),
        edits,
        value: value.into(),
    };
    let add = |t: &Tree| Event::Click {
        node: node(t, "add"),
    };
    assert_eq!(
        hears(&|t| (0..2048).map(|n| rows(t, n)).collect()),
        "2047 to 2048;"
    );
    assert_eq!(
        hears(&|t| vec![rows(t, 1), add(t), rows(t, 3), add(t)]),
        "3 to 4;+;+;"
    );
    assert_eq!(
        hears(&|t| vec![value(t, 1, "a"), add(t), value(t, 2, "ab")]),
        "ab;+;"
    );
    let submit = |t: &Tree| Event::Submit {
        node: node(t, "form"),
        fields: vec![Field {
            node: node(t, "name"),
            name: "name".into(),
            edits: 1,
            value: ControlValue::Text("a".into()),
        }],
    };
    assert_eq!(
        hears(&|t| vec![
            value(t, 1, "a"),
            submit(t),
            value(t, 2, "ab"),
            value(t, 3, "abc")
        ]),
        "a;sent a;abc;"
    );
}

/// A page with a long list, which holds the rows it is asked for, each a link and a text; and a
/// button after which it is drawn twice in one call: the first time starts a task that ends at once.
#[page("/rows")]
pub fn rows(window: &mut Window, cx: &mut App) -> Div {
    let shown = window.use_keyed_state("shown", cx, |_, _| ViewportEvent::start(10));
    let drawn = window.use_keyed_state("drawn", cx, |_, _| 0);
    let rows = shown.read(cx).rows(1000);
    let times = *drawn.read(cx);
    if times == 1 {
        let drawn = drawn.clone();
        cx.spawn(async move |cx| {
            drawn.update(cx, |n, cx| {
                *n = 2;
                cx.notify();
            });
        })
        .detach();
    }
    v_flex()
        .child(
            div()
                .id("again")
                .child(format!("drawn {times} times more"))
                .on_click(move |_, _, cx| {
                    drawn.update(cx, |n, cx| {
                        *n = 1;
                        cx.notify();
                    });
                }),
        )
        .child(
            list(1000, 24)
                .id("rows")
                .on_viewport(move |e, _, cx| {
                    let e = *e;
                    shown.update(cx, |rows, cx| {
                        *rows = e;
                        cx.notify();
                    });
                })
                .children(rows.map(|n| {
                    row(n).id(format!("row-{n}")).child(
                        paragraph()
                            .child(link(format!("/orders/{n}"), format!("Order {n}")))
                            .child(" is on its way."),
                    )
                })),
        )
}

/// What the page `/rows` sends to a host that says it reads `level`: its first frame, then the rows
/// after those it held, then all of it again, and then what two renders in one call come to. Each
/// with what a reader that took every one of them holds.
fn rows_sent_to(level: Option<u32>) -> Vec<(BatchKind, Vec<u8>, String)> {
    static ROWS: &[GuestPageDef] = &[__rweb_guest_page_rows];
    let mut rt = GuestRuntime::new(ROWS);
    let mut tree = Tree::new();
    let mut sent = Vec::new();
    let mut take = |tree: &mut Tree, out: Vec<u8>| {
        let (kind, batch) = apply(tree, &out).batch.unwrap();
        sent.push((kind, batch, tree.dump()));
    };
    let start = Start {
        contract: 1,
        level,
        route: Some("/rows".into()),
        params: Some(Vec::new()),
        ..Start::default()
    };
    let out = rt.start(&encode_input(&[Input::Start(start)])).unwrap();
    take(&mut tree, out);
    let viewport = |tree: &Tree, first: u32| {
        encode_input(&[Input::Events(encode_events(&[Event::Viewport {
            node: node(tree, "rows"),
            rows: RowRange {
                first,
                last: first + 9,
            },
        }]))])
    };
    let out = rt.input(&viewport(&tree, 5)).unwrap();
    take(&mut tree, out);
    let out = rt.input(&encode_input(&[Input::Resync])).unwrap();
    take(&mut tree, out);
    let out = rt.input(&viewport(&tree, 500)).unwrap();
    take(&mut tree, out);
    let out = rt.input(&click(node(&tree, "again"))).unwrap();
    take(&mut tree, out);
    sent
}

#[test]
fn the_rows_of_a_list_go_in_the_form_the_host_reads() {
    let uses = |sent: &[(BatchKind, Vec<u8>, String)]| -> Vec<(usize, usize)> {
        let count = |ops: &[Op], f: fn(&Op) -> bool| ops.iter().filter(|op| f(op)).count();
        sent.iter()
            .map(|(_, batch, _)| {
                let ops = decode(batch, &Limits::DEFAULT).unwrap();
                (
                    count(&ops, |op| matches!(op, Op::Template { .. })),
                    count(&ops, |op| matches!(op, Op::UseTemplate(_))),
                )
            })
            .collect()
    };
    // A host that knows templates: the rows go as uses of one, declared again in each snapshot.
    let shorter = rows_sent_to(Some(template::LEVEL));
    assert_eq!(uses(&shorter), [(1, 10), (0, 5), (1, 10), (0, 10), (1, 10)]);
    let (snapshot, patch) = (BatchKind::Snapshot, BatchKind::Patch);
    let kinds: Vec<BatchKind> = shorter.iter().map(|(kind, ..)| *kind).collect();
    assert_eq!(kinds, [snapshot, patch, snapshot, patch, snapshot]);
    assert!(shorter[4].2.contains("drawn 2 times"), "{}", shorter[4].2);
    assert_eq!(rows_sent_to(Some(rweb_view::vocab::LEVEL)), shorter);
    // One that does not, or does not say what it knows: plainly, and the same page.
    let plain = rows_sent_to(None);
    assert_eq!(uses(&plain), [(0, 0); 5]);
    for level in 0..template::LEVEL {
        assert_eq!(rows_sent_to(Some(level)), plain, "level {level}");
    }
    for (short, plain) in shorter.iter().zip(&plain) {
        assert_eq!((short.0, &short.2), (plain.0, &plain.2));
        assert!(short.1.len() < plain.1.len());
    }
    // The first frame a server renders of it is the guest's, at the same level.
    let render = __rweb_guest_page_rows.render;
    let frame = |level| first_frame_for_level(render, Vec::new(), Vec::new(), level).unwrap();
    assert_eq!(frame(template::LEVEL), shorter[0].1);
    assert_eq!(frame(template::LEVEL - 1), plain[0].1);
    let of_any = first_frame(render, Vec::new(), Vec::new()).unwrap();
    assert_eq!(of_any, plain[0].1);
}

struct Changes {
    seen: u32,
    watching: bool,
}

/// A page that shows how often the gate opened since it started.
#[page("/watch")]
pub fn watcher(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("w", cx, |_, _| Changes {
        seen: 0,
        watching: false,
    });
    if !state.update(cx, |s, _| std::mem::replace(&mut s.watching, true)) {
        let state = state.clone();
        cx.spawn(async move |cx| {
            loop {
                rweb::watch(gate()).await;
                GATE.with(|g| g.borrow_mut().0 = false);
                state.update(cx, |s, cx| {
                    s.seen += 1;
                    cx.notify();
                });
            }
        })
        .detach();
    }
    div()
        .id("root")
        .child(format!("{} changes", state.read(cx).seen))
}

#[test]
fn a_page_that_waits_for_a_change_is_not_busy_but_watches() {
    static WATCH: &[GuestPageDef] = &[__rweb_guest_page_watcher];
    let mut rt = GuestRuntime::new(WATCH);
    assert!(!rt.watching(), "nothing started");
    let mut tree = Tree::new();
    let start = Input::Start(rweb_view::guest::Start {
        contract: rweb_view::guest::CONTRACT,
        route: Some("/watch".into()),
        params: Some(Vec::new()),
        ..Default::default()
    });
    apply(&mut tree, &rt.start(&encode_input(&[start])).unwrap());
    assert!(rt.watching(), "its task waits for a change");
    assert!(!rt.busy(), "and that is no work");
    for n in 1..3 {
        GATE.with(|g| {
            let mut g = g.borrow_mut();
            g.0 = true;
            g.1.take().unwrap().wake();
        });
        assert!(rt.busy(), "the change came, and the page has not run yet");
        apply(&mut tree, &rt.input(&[]).unwrap());
        assert!(
            tree.dump().contains(&format!("\"{n} changes\"")),
            "{}",
            tree.dump()
        );
        assert!(rt.watching() && !rt.busy(), "it waits for the next one");
    }
}

// ---- timers ---------------------------------------------------------------------------------

#[derive(Default)]
struct Ticking {
    said: String,
    every: Option<Every>,
}

/// A page that says what its timers did: one that comes once, and one that comes every second
/// until it is stopped.
#[page("/ticks")]
pub fn ticks(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state("t", cx, |_, _| Ticking::default());
    let said = state.read(cx).said.clone();
    fn say(state: &Entity<Ticking>, cx: &mut AsyncApp, what: &str) {
        state.update(cx, |s, cx| {
            s.said += what;
            cx.notify();
        });
    }
    let (once, start, stop) = (state.clone(), state.clone(), state);
    v_flex()
        .id("root")
        .child(div().id("said").child(said))
        .child(div().id("once").on_click(move |_, _, cx| {
            let state = once.clone();
            cx.spawn(
                async move |cx| match after(Duration::from_millis(1500)).await {
                    Ok(()) => say(&state, cx, "once "),
                    Err(why) => say(&state, cx, &format!("[{why}] ")),
                },
            )
            .detach();
        }))
        .child(div().id("every").on_click(move |_, _, cx| {
            let ticks = every(Duration::from_secs(1));
            let state = start.clone();
            state.update(cx, |s, _| s.every = Some(ticks.clone()));
            cx.spawn(async move |cx| {
                while ticks.next().await.is_ok() {
                    say(&state, cx, "tick ");
                }
                say(&state, cx, "over ");
            })
            .detach();
        }))
        .child(
            div()
                .id("drop")
                .on_click(|_, _, _| drop(every(Duration::from_secs(1)))),
        )
        .child(div().id("stop").on_click(move |_, _, cx| {
            stop.update(cx, |s, _| {
                if let Some(ticks) = s.every.take() {
                    ticks.stop();
                }
            });
        }))
}

/// A page of [`ticks`], with the tree a reader has of it.
struct Ticks {
    rt: GuestRuntime,
    tree: Tree,
}

impl Ticks {
    fn open() -> Self {
        static PAGES: &[GuestPageDef] = &[__rweb_guest_page_ticks];
        let mut rt = GuestRuntime::new(PAGES);
        let mut tree = Tree::new();
        let started = rt.start(&start_input("/ticks", "", Vec::new())).unwrap();
        apply(&mut tree, &started);
        Self { rt, tree }
    }

    /// The commands the page asks with after `input`.
    fn gets(&mut self, input: &[Input]) -> Vec<Command> {
        let out = apply(
            &mut self.tree,
            &self.rt.input(&encode_input(input)).unwrap(),
        );
        assert!(
            !self.rt.busy(),
            "it waits for its host, with no work of its own"
        );
        out.requests.into_iter().map(|r| r.command).collect()
    }

    fn clicks(&mut self, key: &str) -> Vec<Command> {
        let node = node(&self.tree, key);
        self.gets(&[Input::Events(encode_events(&[Event::Click { node }]))])
    }

    fn said(&self) -> String {
        let said = self.tree.get(node(&self.tree, "said")).unwrap();
        let text = said.children().first().and_then(|t| self.tree.get(*t));
        text.and_then(|t| t.text()).unwrap_or_default().to_owned()
    }
}

fn came(timer: u32) -> Input {
    let timer = NonZeroU32::new(timer).unwrap();
    Input::Events(encode_events(&[Event::Timer { timer }]))
}

fn answered(request: u32, outcome: Outcome) -> Input {
    let request = NonZeroU32::new(request).unwrap();
    Input::Response(Response::new(request, outcome, Vec::new()))
}

#[test]
fn a_task_goes_on_when_its_timer_comes() {
    let mut page = Ticks::open();
    let asked = page.clicks("once");
    let start = Command::StartTimer {
        after_ms: 1500,
        repeats: false,
    };
    assert_eq!(asked, [start]);
    // Another's is nobody's.
    page.gets(&[came(9)]);
    assert_eq!(page.said(), "");
    // The answer comes with the event, and there is nothing to stop.
    let asked = page.gets(&[came(1), answered(1, Outcome::Ok)]);
    assert_eq!((page.said().as_str(), asked), ("once ", vec![]));
    page.gets(&[came(1)]);
    assert_eq!(page.said(), "once ");
}

#[test]
fn a_timer_that_repeats_comes_until_it_is_stopped() {
    let mut page = Ticks::open();
    let asked = page.clicks("every");
    let start = Command::StartTimer {
        after_ms: 1000,
        repeats: true,
    };
    assert_eq!(asked, [start]);
    page.gets(&[came(1)]);
    page.gets(&[came(1)]);
    assert_eq!(page.said(), "tick tick ");
    let timer = NonZeroU32::MIN;
    assert_eq!(page.clicks("stop"), [Command::StopTimer { timer }]);
    assert_eq!(page.said(), "tick tick over ");
    // A host that is behind says nothing new.
    let asked = page.gets(&[came(1), answered(1, Outcome::Ok), answered(2, Outcome::Ok)]);
    assert_eq!((page.said().as_str(), asked), ("tick tick over ", vec![]));
}

#[test]
fn a_timer_nobody_holds_any_more_is_stopped() {
    let mut page = Ticks::open();
    let asked = page.clicks("drop");
    let timer = NonZeroU32::MIN;
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[1], Command::StopTimer { timer });
}

#[test]
fn each_task_waits_for_its_own_timer_and_ends_with_it() {
    let mut page = Ticks::open();
    page.clicks("every");
    // The page's state holds another now; the task of the first still waits for the first.
    page.clicks("every");
    assert_eq!(page.clicks("stop").len(), 1);
    page.gets(&[came(1)]);
    assert_eq!(page.said(), "over tick ");
    // A host that says it is over ends the task, with nothing to stop.
    assert_eq!(page.gets(&[answered(1, Outcome::Ok)]), []);
    assert_eq!(page.said(), "over tick over ");
}

#[test]
fn a_host_that_runs_no_timer_is_told_of_by_its_error() {
    let mut page = Ticks::open();
    page.clicks("once");
    assert_eq!(page.gets(&[answered(1, Outcome::Unsupported)]), []);
    assert!(page.said().contains("only available"), "{}", page.said());
    // Outside a page that runs there is none either: a first frame on the server asks for none.
    assert!(poll_ready(after(Duration::from_secs(1))).is_err());
}
