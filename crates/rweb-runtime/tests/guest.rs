//! Guest pages over a scripted engine: every move of the lifecycle, every check on a guest's
//! output, the generation guard, and requests carried out by the runtime's own fetcher, grant
//! table, store and navigation queue. The real engine (crate `rweb-guest`) has its own tests
//! with hostile modules; these pin what the core decides whatever the engine.

mod support;

use std::cell::{Cell, RefCell};
use std::num::NonZeroU32;
use std::rc::Rc;
use std::task::{Poll, Waker};

use rweb_protocol::Capability;
use rweb_runtime::guest::{
    CallFailed, CallOutput, Export, ExternKind, GuestEngine, GuestEvent, GuestInstance,
    GuestModule, GuestPage, GuestPageInfo, GuestState, InstanceLimits, ModuleHash, Moved,
    StopReason, ValKind, VerifiedModule, check_interface,
};
use rweb_runtime::transport::LocalFuture;
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use rweb_view::guest::{Command, Input, Output, Request, decode_input, encode_batch};
use rweb_view::vocab::Outcome;
use rweb_view::{
    Action, BatchKind, ControlValue, Controls, Event, Limits, NodeId, Tree, decode_events, encode,
    parse_ops,
};
use support::*;

// ---- a scripted engine ----------------------------------------------------------------------

/// What the scripted guest does with one call: the export and its input records in, the call's
/// result out.
type Script = Box<dyn FnMut(Export, Vec<Input>) -> Result<CallOutput, StopReason>>;

/// One call the scripted guest received: its export and input records.
type Call = (Export, Vec<Input>);

/// A call held until the test releases it.
#[derive(Default)]
struct Gate {
    held: Cell<bool>,
    waker: RefCell<Option<Waker>>,
}

impl Gate {
    fn release(&self) {
        self.held.set(false);
        if let Some(w) = self.waker.borrow_mut().take() {
            w.wake();
        }
    }
}

#[derive(Clone)]
struct Fake {
    script: Rc<RefCell<Script>>,
    /// Every call's export and records, in order.
    log: Rc<RefCell<Vec<Call>>>,
    gate: Rc<Gate>,
    compiles: Rc<Cell<u32>>,
    limits: Rc<Cell<Option<InstanceLimits>>>,
}

impl Fake {
    fn new(
        script: impl FnMut(Export, Vec<Input>) -> Result<CallOutput, StopReason> + 'static,
    ) -> Self {
        Self {
            script: Rc::new(RefCell::new(Box::new(script))),
            log: Rc::default(),
            gate: Rc::default(),
            compiles: Rc::default(),
            limits: Rc::default(),
        }
    }

    fn calls(&self) -> usize {
        self.log.borrow().len()
    }
}

impl GuestEngine for Fake {
    fn compile(&self, _: VerifiedModule) -> LocalFuture<Result<Rc<dyn GuestModule>, StopReason>> {
        self.compiles.set(self.compiles.get() + 1);
        let module: Rc<dyn GuestModule> = Rc::new(self.clone());
        Box::pin(async move { Ok(module) })
    }
}

impl GuestModule for Fake {
    fn instantiate(
        &self,
        limits: InstanceLimits,
    ) -> LocalFuture<Result<Rc<dyn GuestInstance>, StopReason>> {
        self.limits.set(Some(limits));
        let instance: Rc<dyn GuestInstance> = Rc::new(self.clone());
        Box::pin(async move { Ok(instance) })
    }
}

impl GuestInstance for Fake {
    fn call(&self, export: Export, input: Vec<u8>) -> LocalFuture<Result<CallOutput, CallFailed>> {
        let this = self.clone();
        Box::pin(async move {
            std::future::poll_fn(|cx| {
                if this.gate.held.get() {
                    *this.gate.waker.borrow_mut() = Some(cx.waker().clone());
                    Poll::Pending
                } else {
                    Poll::Ready(())
                }
            })
            .await;
            let records = decode_input(&input).expect("the host's input decodes");
            this.log.borrow_mut().push((export, records.clone()));
            (this.script.borrow_mut())(export, records).map_err(CallFailed::from)
        })
    }
}

// ---- helpers --------------------------------------------------------------------------------

fn n(v: u32) -> NonZeroU32 {
    NonZeroU32::new(v).unwrap()
}

fn ops(text: &str) -> Vec<u8> {
    encode(&parse_ops(text).unwrap())
}

/// A snapshot of one text node saying `text`.
fn snapshot(text: &str) -> Vec<u8> {
    ops(&format!(
        "create 1 box\nroot 1\ncreate 2 text\ntext 2 \"{text}\"\ninsert 1 0 2"
    ))
}

/// A patch setting that text to `text`.
fn patch(text: &str) -> Vec<u8> {
    ops(&format!("text 2 \"{text}\""))
}

fn out(
    batch: Option<(BatchKind, Vec<u8>)>,
    requests: Vec<Request>,
) -> Result<CallOutput, StopReason> {
    Ok(CallOutput {
        code: 0,
        output: Output { batch, requests }.encode(),
    })
}

fn snap(text: &str) -> Option<(BatchKind, Vec<u8>)> {
    Some((BatchKind::Snapshot, snapshot(text)))
}

fn req(number: u32, command: Command) -> Request {
    Request {
        number: n(number),
        command,
    }
}

const MODULE: &[u8] = b"\0asm\x01\0\0\0";

struct Setup {
    server: Server,
    rt: Runtime,
}

fn setup_with(limits: RuntimeLimits) -> Setup {
    let server = Server::default();
    let rt = Runtime::new(Rc::new(server.clone()), Rc::new(DefaultEmbedder), limits);
    Setup { server, rt }
}

fn setup() -> Setup {
    setup_with(RuntimeLimits::default())
}

fn open(s: &Setup, fake: &Fake, caps: &[Capability]) -> GuestPage {
    let module = VerifiedModule::verify(ModuleHash::of(MODULE), MODULE.to_vec(), 1024).unwrap();
    s.rt.open_guest_page(
        ORIGIN,
        Rc::new(fake.clone()),
        module,
        GuestPageInfo {
            route: "/counter/{id}".into(),
            path: "/counter/7".into(),
            params: vec![("id".into(), "7".into())],
            capabilities: caps.to_vec(),
            input: vec![1, 2, 3],
        },
    )
    .unwrap()
}

fn text_of(page: &GuestPage) -> String {
    page.tree().dump()
}

fn stopped(page: &GuestPage) -> Option<StopReason> {
    page.state().stopped().cloned()
}

/// A guest that shows "0" and counts clicks, one patch per click.
fn counter() -> Fake {
    let mut count = 0;
    Fake::new(move |export, records| match export {
        Export::Start => out(snap("0"), vec![]),
        Export::Input => {
            let mut batch = None;
            for r in records {
                match r {
                    Input::Events(e) => {
                        count += decode_events(&e, &Default::default()).unwrap().len();
                        batch = Some((BatchKind::Patch, patch(&count.to_string())));
                    }
                    Input::Resync => batch = snap(&count.to_string()),
                    _ => {}
                }
            }
            out(batch, vec![])
        }
    })
}

// ---- identity and interface -----------------------------------------------------------------

#[test]
fn bytes_are_verified_against_their_hash_and_size_before_an_engine_sees_them() {
    let hash = ModuleHash::of(MODULE);
    assert_eq!(
        VerifiedModule::verify(hash, MODULE.to_vec(), 8)
            .unwrap()
            .hash(),
        hash
    );
    let mut other = MODULE.to_vec();
    other.push(0);
    assert!(matches!(
        VerifiedModule::verify(hash, other, 64),
        Err(StopReason::HashMismatch { .. })
    ));
    assert_eq!(
        VerifiedModule::verify(hash, MODULE.to_vec(), 7).unwrap_err(),
        StopReason::TooLarge {
            limit: 7,
            actual: 8
        }
    );
    assert_eq!(ModuleHash::parse(&hash.to_string()), Some(hash));
    assert_eq!(ModuleHash::parse("00"), None);
}

#[test]
fn the_interface_check_allows_only_the_contracts_import_and_requires_its_exports() {
    use ValKind::I32;
    let f = |p: &[ValKind], r: &[ValKind]| ExternKind::Func {
        params: p.to_vec(),
        results: r.to_vec(),
    };
    let exports = vec![
        ("memory".to_owned(), ExternKind::Memory),
        ("rweb_alloc".to_owned(), f(&[I32], &[I32])),
        ("rweb_start".to_owned(), f(&[I32, I32], &[I32])),
        ("rweb_input".to_owned(), f(&[I32, I32], &[I32])),
    ];
    let output = ("rweb".to_owned(), "output".to_owned(), f(&[I32, I32], &[]));
    assert_eq!(
        check_interface(std::slice::from_ref(&output), &exports),
        Ok(())
    );
    assert_eq!(check_interface(&[], &exports), Ok(()));
    let wasi = (
        "wasi_snapshot_preview1".to_owned(),
        "fd_write".to_owned(),
        f(&[I32], &[I32]),
    );
    assert_eq!(
        check_interface(&[output, wasi], &exports),
        Err(StopReason::RefusedImport {
            module: "wasi_snapshot_preview1".into(),
            name: "fd_write".into()
        })
    );
    let memory = ("rweb".to_owned(), "memory".to_owned(), ExternKind::Memory);
    assert!(matches!(
        check_interface(&[memory], &exports),
        Err(StopReason::RefusedImport { .. })
    ));
    let wrong_output = ("rweb".to_owned(), "output".to_owned(), f(&[I32], &[]));
    assert!(matches!(
        check_interface(&[wrong_output], &exports),
        Err(StopReason::RefusedImport { .. })
    ));
    assert_eq!(
        check_interface(&[], &exports[1..]),
        Err(StopReason::MissingExport("memory".into()))
    );
    let mut wrong = exports.clone();
    wrong[3].1 = f(&[I32], &[I32]);
    assert_eq!(
        check_interface(&[], &wrong),
        Err(StopReason::WrongExport("rweb_input".into()))
    );
}

// ---- the lifecycle --------------------------------------------------------------------------

#[test]
fn each_state_takes_only_its_own_moves_and_a_stopped_guest_stays_stopped() {
    use GuestEvent as E;
    use GuestState as S;
    let path = [
        (S::Verified, E::Compile, S::Compiling),
        (S::Compiling, E::Compiled, S::Compiled),
        (S::Compiled, E::Instantiated, S::Starting),
        (S::Starting, E::Returned, S::Idle),
        (S::Idle, E::Call, S::Handling),
        (S::Handling, E::Returned, S::Idle),
    ];
    for (from, event, to) in path {
        assert_eq!(
            from.clone().apply(event.clone()),
            (to, Moved::Yes),
            "{from:?} {event:?}"
        );
    }
    // Out of order: dropped.
    for (from, event) in [
        (S::Verified, E::Call),
        (S::Idle, E::Compile),
        (S::Starting, E::Call),
        (S::Handling, E::Call),
        (S::Idle, E::Returned),
    ] {
        assert_eq!(from.clone().apply(event), (from, Moved::Dropped));
    }
    let stopped = S::Stopped(StopReason::Budget);
    for event in [E::Compile, E::Call, E::Returned, E::Stop(StopReason::Ended)] {
        assert_eq!(
            stopped.clone().apply(event),
            (stopped.clone(), Moved::Dropped)
        );
    }
    assert_eq!(
        S::Handling.apply(E::Stop(StopReason::Memory)),
        (S::Stopped(StopReason::Memory), Moved::Yes)
    );
}

#[test]
fn starting_compiles_instantiates_and_calls_start_with_the_page_then_draws_its_snapshot() {
    let s = setup();
    let fake = counter();
    let page = open(&s, &fake, &[Capability::OriginKvStore]);
    assert_eq!(page.state(), GuestState::Verified);
    assert_eq!(fake.calls(), 0, "nothing runs before settle");
    run(page.settle());
    assert_eq!(page.state(), GuestState::Idle);
    assert_eq!(fake.compiles.get(), 1);
    let log = fake.log.borrow();
    let (export, records) = &log[0];
    assert_eq!(*export, Export::Start);
    let [Input::Start(start)] = records.as_slice() else {
        panic!("{records:?}")
    };
    assert_eq!(start.origin.as_deref(), Some(ORIGIN));
    assert_eq!(start.route.as_deref(), Some("/counter/{id}"));
    assert_eq!(start.path.as_deref(), Some("/counter/7"));
    assert_eq!(
        start.params.as_deref(),
        Some(&[("id".to_owned(), "7".to_owned())][..])
    );
    assert_eq!(
        start.grants.as_deref(),
        Some(&[u32::from(Capability::OriginKvStore.bit())][..])
    );
    assert_eq!(start.input.as_deref(), Some(&[1, 2, 3][..]));
    assert_eq!(start.level, Some(rweb_view::vocab::LEVEL));
    assert!(text_of(&page).contains("\"0\""), "{}", text_of(&page));
    let limits = fake.limits.get().unwrap();
    assert_eq!(
        limits.time_per_call,
        RuntimeLimits::default().guest.time_per_call
    );
    assert_eq!(page.banner(), None);
}

#[test]
fn a_click_is_delivered_as_an_event_record_and_its_patch_drawn() {
    let s = setup();
    let fake = counter();
    let page = open(&s, &fake, &[]);
    run(page.settle());
    assert!(page.click(NodeId::new(2).unwrap()));
    assert!(page.click(NodeId::new(2).unwrap()));
    run(page.settle());
    // Both clicks went in one call, which gave one patch.
    assert_eq!(fake.calls(), 2);
    let (export, records) = fake.log.borrow()[1].clone();
    assert_eq!(export, Export::Input);
    assert_eq!(records.len(), 2);
    let Input::Events(e) = &records[0] else {
        panic!()
    };
    assert_eq!(
        decode_events(e, &Default::default()).unwrap(),
        [Event::Click {
            node: NodeId::new(2).unwrap()
        }]
    );
    assert!(text_of(&page).contains("\"2\""), "{}", text_of(&page));
}

#[test]
fn the_start_call_must_give_a_snapshot() {
    let s = setup();
    let fake = Fake::new(|_, _| out(None, vec![]));
    let page = open(&s, &fake, &[]);
    run(page.settle());
    assert!(matches!(
        stopped(&page),
        Some(StopReason::MalformedOutput(_))
    ));
    let patching = Fake::new(|_, _| out(Some((BatchKind::Patch, patch("x"))), vec![]));
    let page = open(&s, &patching, &[]);
    run(page.settle());
    assert!(matches!(
        stopped(&page),
        Some(StopReason::MalformedOutput(_))
    ));
}

#[test]
fn a_refused_patch_keeps_the_last_frame_and_the_guest_is_asked_for_a_snapshot() {
    let s = setup();
    let fake = Fake::new(move |export, records| match export {
        Export::Start => out(snap("first"), vec![]),
        Export::Input if records.contains(&Input::Resync) => out(snap("again"), vec![]),
        // A patch on a node that does not exist.
        Export::Input => out(Some((BatchKind::Patch, ops("text 9 \"x\""))), vec![]),
    });
    let page = open(&s, &fake, &[]);
    run(page.settle());
    page.click(NodeId::new(2).unwrap());
    let mut settle = Box::pin(page.settle());
    // The refused patch's call returns; the resync call follows in the same settle.
    assert!(poll_once(&mut settle).is_some());
    assert_eq!(page.state(), GuestState::Idle);
    let log = fake.log.borrow();
    assert_eq!(log.len(), 3, "start, the click, the resync");
    assert_eq!(log[2].1, [Input::Resync]);
    assert!(text_of(&page).contains("\"again\""), "{}", text_of(&page));
    assert_eq!(page.banner(), None, "the snapshot was drawn");
}

#[test]
fn a_guest_that_answers_a_resync_without_a_snapshot_stops_and_the_frame_stays() {
    let s = setup();
    let fake = Fake::new(move |export, _| match export {
        Export::Start => out(snap("first"), vec![]),
        Export::Input => out(Some((BatchKind::Patch, ops("text 9 \"x\""))), vec![]),
    });
    let page = open(&s, &fake, &[]);
    run(page.settle());
    page.click(NodeId::new(2).unwrap());
    run(page.settle());
    assert!(matches!(
        stopped(&page),
        Some(StopReason::MalformedOutput(_))
    ));
    assert!(
        text_of(&page).contains("\"first\""),
        "the last good frame stays"
    );
    assert!(page.banner().is_some());
    assert!(
        !page.click(NodeId::new(2).unwrap()),
        "a stopped guest takes no input"
    );
}

#[test]
fn a_refused_snapshot_stops_the_guest_rather_than_asking_again() {
    let s = setup();
    let fake = Fake::new(|export, _| match export {
        Export::Start => out(snap("first"), vec![]),
        // A snapshot whose root does not exist.
        Export::Input => out(Some((BatchKind::Snapshot, ops("root 5"))), vec![]),
    });
    let page = open(&s, &fake, &[]);
    run(page.settle());
    page.click(NodeId::new(2).unwrap());
    run(page.settle());
    assert!(matches!(
        stopped(&page),
        Some(StopReason::RefusedSnapshot(_))
    ));
    assert!(text_of(&page).contains("\"first\""));
    assert_eq!(fake.calls(), 2);
}

#[test]
fn an_engine_stop_ends_the_guest_for_good_and_keeps_its_frame() {
    for reason in [
        StopReason::Budget,
        StopReason::Memory,
        StopReason::Trap("unreachable".into()),
        StopReason::OutputTooLarge,
    ] {
        let s = setup();
        let r = reason.clone();
        let fake = Fake::new(move |export, _| match export {
            Export::Start => out(snap("shown"), vec![]),
            Export::Input => Err(r.clone()),
        });
        let page = open(&s, &fake, &[]);
        run(page.settle());
        page.click(NodeId::new(2).unwrap());
        run(page.settle());
        assert_eq!(stopped(&page), Some(reason.clone()));
        assert!(text_of(&page).contains("\"shown\""));
        assert_eq!(page.banner(), Some(reason.to_string()));
        run(page.settle());
        assert_eq!(fake.calls(), 2, "never called again");
    }
}

#[test]
fn a_nonzero_result_is_the_guest_giving_up() {
    let s = setup();
    let fake = Fake::new(|_, _| {
        Ok(CallOutput {
            code: 3,
            output: Vec::new(),
        })
    });
    let page = open(&s, &fake, &[]);
    run(page.settle());
    assert_eq!(stopped(&page), Some(StopReason::GuestFailed(3)));
}

#[test]
fn output_that_is_too_large_or_malformed_stops_the_guest() {
    let mut limits = RuntimeLimits::default();
    limits.guest.max_output_bytes = 64;
    let s = setup_with(limits);
    let fake = Fake::new(|_, _| out(snap(&"x".repeat(100)), vec![]));
    let page = open(&s, &fake, &[]);
    run(page.settle());
    assert_eq!(stopped(&page), Some(StopReason::OutputTooLarge));

    let s = setup();
    for bytes in [vec![0x10, 0x00], vec![0x02, 0x05, 0x00], {
        let mut two = Vec::new();
        encode_batch(&mut two, BatchKind::Snapshot, &snapshot("a"));
        encode_batch(&mut two, BatchKind::Snapshot, &snapshot("b"));
        two
    }] {
        let b = bytes.clone();
        let fake = Fake::new(move |_, _| {
            Ok(CallOutput {
                code: 0,
                output: b.clone(),
            })
        });
        let page = open(&s, &fake, &[]);
        run(page.settle());
        assert!(
            matches!(stopped(&page), Some(StopReason::MalformedOutput(_))),
            "{bytes:?}: {:?}",
            page.state()
        );
    }
}

// ---- requests -------------------------------------------------------------------------------

/// A guest that makes `requests` at start and records every response it gets.
fn requester(requests: Vec<Request>) -> (Fake, Rc<RefCell<Vec<rweb_view::guest::Response>>>) {
    let got = Rc::new(RefCell::new(Vec::new()));
    let g = got.clone();
    let mut pending = Some(requests);
    let fake = Fake::new(move |export, records| {
        for r in records {
            if let Input::Response(resp) = r {
                g.borrow_mut().push(resp);
            }
        }
        match export {
            Export::Start => out(snap("s"), pending.take().unwrap_or_default()),
            Export::Input => out(None, vec![]),
        }
    });
    (fake, got)
}

#[test]
fn a_request_for_a_capability_that_was_not_granted_stops_the_guest_before_anything_runs() {
    let s = setup();
    let (fake, got) = requester(vec![
        req(
            1,
            Command::StoreSet {
                key: "k".into(),
                value: "v".into(),
            },
        ),
        req(
            2,
            Command::OriginGet {
                path: "/secret".into(),
            },
        ),
    ]);
    let page = open(&s, &fake, &[Capability::OriginKvStore]);
    run(page.settle());
    assert_eq!(
        stopped(&page),
        Some(StopReason::Ungranted(Capability::OriginHttp))
    );
    assert!(s.server.requests.borrow().is_empty());
    assert!(got.borrow().is_empty());
    // The store was not written either: the whole output was refused before any of it ran.
    let (reader, got) = requester(vec![req(1, Command::StoreGet { key: "k".into() })]);
    let page = open(&s, &reader, &[Capability::OriginKvStore]);
    run(page.settle());
    assert_eq!(got.borrow()[0].body, [0], "absent");
}

#[test]
fn the_store_and_navigation_requests_are_answered() {
    let s = setup();
    let (fake, got) = requester(vec![
        req(
            1,
            Command::StoreSet {
                key: "k".into(),
                value: "v".into(),
            },
        ),
        req(2, Command::StoreGet { key: "k".into() }),
        req(3, Command::StoreRemove { key: "k".into() }),
        req(4, Command::StoreGet { key: "k".into() }),
        req(
            5,
            Command::Navigate {
                target: "/next".into(),
            },
        ),
        req(
            9,
            Command::Navigate {
                target: "javascript:alert(1)".into(),
            },
        ),
    ]);
    let page = open(
        &s,
        &fake,
        &[Capability::OriginKvStore, Capability::Navigator],
    );
    run(page.settle());
    assert_eq!(page.state(), GuestState::Idle);
    let got = got.borrow();
    let outcomes: Vec<_> = got
        .iter()
        .map(|r| (r.request.get(), r.known_outcome()))
        .collect();
    assert_eq!(
        outcomes,
        [
            (1, Some(Outcome::Ok)),
            (2, Some(Outcome::Ok)),
            (3, Some(Outcome::Ok)),
            (4, Some(Outcome::Ok)),
            (5, Some(Outcome::Ok)),
            (9, Some(Outcome::Error)),
        ]
    );
    assert_eq!(got[1].body, b"\x01v");
    assert_eq!(got[3].body, [0]);
    let navs = page.take_navigation_requests();
    assert_eq!(navs.len(), 1);
    assert_eq!(navs[0].target, "/next");
}

#[test]
fn an_elevated_capability_the_user_has_not_allowed_is_answered_refused() {
    let s = setup();
    let (fake, got) = requester(vec![req(1, Command::ClipboardRead)]);
    let page = open(&s, &fake, &[Capability::ClipboardRead]);
    run(page.settle());
    assert_eq!(page.state(), GuestState::Idle);
    assert_eq!(got.borrow()[0].known_outcome(), Some(Outcome::Refused));
}

#[test]
fn an_unknown_skippable_command_is_answered_unsupported() {
    let s = setup();
    let (fake, got) = requester(vec![req(
        1,
        Command::Unknown {
            tag: 301,
            payload: vec![1],
        },
    )]);
    let page = open(&s, &fake, &[]);
    run(page.settle());
    assert_eq!(got.borrow()[0].known_outcome(), Some(Outcome::Unsupported));
}

#[test]
fn request_numbers_must_increase() {
    let s = setup();
    let (fake, _) = requester(vec![
        req(
            2,
            Command::Unknown {
                tag: 301,
                payload: vec![],
            },
        ),
        req(
            2,
            Command::Unknown {
                tag: 301,
                payload: vec![],
            },
        ),
    ]);
    let page = open(&s, &fake, &[]);
    run(page.settle());
    assert!(matches!(
        stopped(&page),
        Some(StopReason::MalformedOutput(_))
    ));
}

#[test]
fn requests_are_bounded_per_call_and_in_flight() {
    let mut limits = RuntimeLimits::default();
    limits.guest.max_requests_per_call = 2;
    limits.guest.max_in_flight = 3;
    let s = setup_with(limits);
    let get = |i: u32| {
        req(
            i,
            Command::OriginGet {
                path: format!("/{i}"),
            },
        )
    };
    let (fake, _) = requester((1..=3).map(get).collect());
    let page = open(&s, &fake, &[Capability::OriginHttp]);
    run(page.settle());
    assert_eq!(stopped(&page), Some(StopReason::TooManyRequests));

    // Two at start (their answers held), two more at the first click: four waiting.
    let (body, _pipe) = Answer::fed();
    s.server.answer("/1", body);
    let (body, _pipe2) = Answer::fed();
    s.server.answer("/2", body);
    let mut next = 0;
    let fake = Fake::new(move |export, _| {
        next += 2;
        let reqs = vec![get(next - 1), get(next)];
        match export {
            Export::Start => out(snap("s"), reqs),
            Export::Input => out(None, reqs),
        }
    });
    let page = open(&s, &fake, &[Capability::OriginHttp]);
    let mut settle = Box::pin(page.settle());
    assert!(poll_once(&mut settle).is_none(), "waiting for the answers");
    assert_eq!(page.in_flight(), 2);
    page.click(NodeId::new(2).unwrap());
    let _ = poll_once(&mut settle);
    assert_eq!(stopped(&page), Some(StopReason::TooManyInFlight));
    assert_eq!(page.in_flight(), 0, "their answers go nowhere");
}

#[test]
fn a_server_function_call_is_exchanged_with_the_origin_and_answered() {
    let s = setup();
    let schema = 0x0123_4567_89ab_cdefu64;
    s.server.answer(
        "/_rweb/rpc/orders/load",
        Answer::full(200, rweb_protocol::http::MEDIA_RPC, &[0, 7]),
    );
    // A `409` names the current schema; its body is not read for anything.
    s.server.answer(
        "/_rweb/rpc/orders/load",
        Answer::full(409, "text/plain", b"the function changed")
            .header(rweb_protocol::http::HEADER_SCHEMA, "0x00000000000000AA"),
    );
    s.server.answer(
        "/_rweb/rpc/orders/load",
        Answer::full(500, "text/plain", b"boom"),
    );
    let call = |i: u32| {
        req(
            i,
            Command::Call {
                name: "orders::load".into(),
                schema,
                body: vec![i as u8],
            },
        )
    };
    let (fake, got) = requester(vec![call(1), call(2), call(3)]);
    let page = open(&s, &fake, &[]);
    run(page.settle());
    let got = got.borrow();
    assert_eq!(got.len(), 3, "{got:?}");
    let by = |i: u32| got.iter().find(|r| r.request.get() == i).unwrap();
    assert_eq!(by(1).known_outcome(), Some(Outcome::Ok));
    assert_eq!(by(1).body, [0, 7]);
    assert_eq!(by(2).known_outcome(), Some(Outcome::Stale), "{:?}", by(2));
    assert_eq!(by(2).body, 0xAAu64.to_le_bytes());
    assert_eq!(by(3).known_outcome(), Some(Outcome::Status));
    assert_eq!(by(3).status_parts().map(|p| p.0), Some(500));
    // The page counts the `stale` answer, for its embedder to load the page again.
    assert_eq!(page.stale_answers(), 1);
    let sent = s.server.requests.borrow();
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[0].url, format!("{ORIGIN}/_rweb/rpc/orders/load"));
    assert_eq!(sent[0].body, [1]);
}

// ---- the generation guard -------------------------------------------------------------------

#[test]
fn an_answer_that_arrives_after_the_guest_stopped_is_dropped() {
    let s = setup();
    let (body, pipe) = Answer::fed();
    s.server.answer("/slow", body);
    let (fake, got) = requester(vec![req(
        1,
        Command::OriginGet {
            path: "/slow".into(),
        },
    )]);
    let page = open(&s, &fake, &[Capability::OriginHttp]);
    let mut settle = Box::pin(page.settle());
    assert!(poll_once(&mut settle).is_none());
    assert_eq!(page.in_flight(), 1);
    assert!(page.stop(StopReason::Budget));
    pipe.push(b"late");
    pipe.close();
    assert!(poll_once(&mut settle).is_some(), "the stop ends the wait");
    run(page.settle());
    assert!(got.borrow().is_empty());
    assert_eq!(fake.calls(), 1, "the guest is not called with the answer");
    assert_eq!(stopped(&page), Some(StopReason::Budget));
}

#[test]
fn a_call_that_returns_after_the_guest_stopped_is_dropped() {
    let s = setup();
    let fake = counter();
    let page = open(&s, &fake, &[]);
    run(page.settle());
    fake.gate.held.set(true);
    page.click(NodeId::new(2).unwrap());
    let mut settle = Box::pin(page.settle());
    assert!(poll_once(&mut settle).is_none(), "the call is held");
    assert_eq!(page.state(), GuestState::Handling);
    page.stop(StopReason::Ended);
    fake.gate.release();
    assert!(poll_once(&mut settle).is_some());
    assert!(
        text_of(&page).contains("\"0\""),
        "the late patch is not drawn"
    );
    assert_eq!(stopped(&page), Some(StopReason::Ended));
    assert_eq!(page.banner(), None, "a closed page has nothing to say");
}

#[test]
fn a_second_settle_while_one_drives_resolves_at_once_and_the_mark_clears() {
    let s = setup();
    let fake = counter();
    let page = open(&s, &fake, &[]);
    run(page.settle());
    fake.gate.held.set(true);
    page.click(NodeId::new(2).unwrap());
    let mut first = Box::pin(page.settle());
    assert!(poll_once(&mut first).is_none());
    assert!(poll_once(&mut Box::pin(page.settle())).is_some());
    fake.gate.release();
    assert!(poll_once(&mut first).is_some());
    drop(first);
    // The mark cleared with the first: the next settle drives again.
    page.click(NodeId::new(2).unwrap());
    run(page.settle());
    assert!(text_of(&page).contains("\"2\""), "{}", text_of(&page));
}

#[test]
fn starting_a_guest_leaves_the_answers_to_its_requests_for_settle() {
    let s = setup();
    let (fake, got) = requester(vec![req(1, Command::StoreGet { key: "k".into() })]);
    let page = open(&s, &fake, &[Capability::OriginKvStore]);
    let mut start = Box::pin(page.start());
    assert!(
        poll_once(&mut start).is_some(),
        "the start call is all it waits for"
    );
    drop(start);
    // The store answers at once, but nothing called the guest again yet.
    assert_eq!((page.state(), fake.calls()), (GuestState::Idle, 1));
    assert!(page.started() && page.has_work());
    // Started once: a second start does nothing.
    run(page.start());
    assert_eq!(fake.calls(), 1);
    run(page.settle());
    assert_eq!((page.state(), fake.calls()), (GuestState::Idle, 2));
    assert_eq!(got.borrow().len(), 1);
    assert!(!page.has_work());
}

#[test]
fn a_driver_dropped_in_the_middle_of_a_call_stops_the_guest() {
    let s = setup();
    let fake = counter();
    let page = open(&s, &fake, &[]);
    fake.gate.held.set(true);
    let mut first = Box::pin(page.settle());
    assert!(poll_once(&mut first).is_none());
    assert_eq!(page.state(), GuestState::Starting);
    // What the call does is lost with the future: the guest cannot be trusted to go on.
    drop(first);
    assert_eq!(stopped(&page), Some(StopReason::Abandoned));
    fake.gate.release();
    run(page.settle());
    assert_eq!(fake.calls(), 0);
}

#[test]
fn events_are_bounded_while_the_guest_is_busy() {
    let mut limits = RuntimeLimits::default();
    limits.guest.max_queued_events = 2;
    let s = setup_with(limits);
    let fake = counter();
    let page = open(&s, &fake, &[]);
    run(page.settle());
    let node = NodeId::new(2).unwrap();
    assert!(page.click(node));
    assert!(page.click(node));
    assert!(!page.click(node));
    run(page.settle());
    assert!(text_of(&page).contains("\"2\""));
}

#[test]
fn closing_the_page_stops_the_guest_and_ends_its_grants() {
    let s = setup();
    let fake = counter();
    let page = open(&s, &fake, &[Capability::OriginKvStore]);
    run(page.settle());
    let tab = page.context().tab;
    assert!(s.rt.grants().iter().any(|g| g.tab == tab), "minted");
    page.close();
    assert_eq!(stopped(&page), Some(StopReason::Ended));
}

// ---- controls -------------------------------------------------------------------------------

/// A form: a text input that reports each edit (3), a checkbox (5) and a submitting button (4).
const FORM: &str = "create 1 form fallback=box\nroot 1\n\
    create 3 text_input fallback=text\nset 3 name=\"name\" report=edit\ninsert 1 0 3\n\
    create 5 checkbox fallback=box\nset 5 name=\"gift\"\ninsert 1 1 5\n\
    create 4 button fallback=box\nset 4 submits=true\ninsert 1 2 4";

/// A guest of [`FORM`] that answers each input call holding a value by writing that value in
/// upper case, based on the count it came with.
fn shouting(form: &'static str) -> Fake {
    Fake::new(move |export, records| match export {
        Export::Start => out(Some((BatchKind::Snapshot, ops(form))), vec![]),
        Export::Input => {
            let mut last = None;
            for r in records {
                if let Input::Events(e) = r {
                    for e in decode_events(&e, &Limits::DEFAULT).unwrap() {
                        if let Event::Value { edits, value, .. } = e {
                            last = Some((edits, value));
                        }
                    }
                }
            }
            let batch = last.map(|(edits, value)| {
                let text = format!("text 3 \"{}\"\nset 3 edits={edits}", value.to_uppercase());
                (BatchKind::Patch, ops(&text))
            });
            out(batch, vec![])
        }
    })
}

fn typed(page: &GuestPage, node: NodeId, text: &str) -> bool {
    page.driver()
        .act(Action::Edit {
            node,
            text: text.to_owned(),
        })
        .unwrap()
}

fn shown(page: &GuestPage, node: NodeId) -> String {
    match page.driver().shown(node) {
        Some(ControlValue::Text(t)) => t,
        other => panic!("{other:?}"),
    }
}

/// Every event the guest got, in order.
fn events_of(fake: &Fake) -> Vec<Event> {
    fake.log
        .borrow()
        .iter()
        .flat_map(|(_, records)| records.clone())
        .filter_map(|r| match r {
            Input::Events(e) => Some(decode_events(&e, &Limits::DEFAULT).unwrap()),
            _ => None,
        })
        .flatten()
        .collect()
}

#[test]
fn typing_goes_on_while_an_answer_is_held_and_the_late_write_is_dropped() {
    let s = setup();
    let fake = shouting(FORM);
    let page = open(&s, &fake, &[]);
    run(page.settle());
    let name = NodeId::new(3).unwrap();
    // One edit goes to the guest, whose call is held; the user types on.
    fake.gate.held.set(true);
    assert!(typed(&page, name, "a"));
    let mut settling = Box::pin(page.settle());
    assert!(poll_once(&mut settling).is_none());
    let mut text = "a".to_owned();
    for c in "bcde".chars() {
        text.push(c);
        assert!(typed(&page, name, &text));
        assert_eq!(shown(&page, name), text);
    }
    // The answer to the first edit comes back based on one edit of five: dropped. The answer
    // to the rest is based on all of them, and the input does not have the focus: applied.
    let mut seen = Vec::new();
    fake.gate.release();
    fake.gate.held.set(false);
    run(async {
        settling.await;
        seen.push(shown(&page, name));
    });
    assert_eq!(seen, ["ABCDE"]);
    // The guest got the first edit, then the newest: a value is state, so what waited while the
    // call ran was one report.
    let values: Vec<(u32, String)> = events_of(&fake)
        .into_iter()
        .map(|e| match e {
            Event::Value { edits, value, .. } => (edits, value),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(values, [(1, "a".to_owned()), (5, "abcde".to_owned())]);

    // With the focus, even a write based on every edit leaves the text alone.
    page.driver().act(Action::Focus(name)).unwrap();
    assert!(typed(&page, name, "ABCDEf"));
    run(page.settle());
    assert_eq!(shown(&page, name), "ABCDEf");
    assert!(text_of(&page).contains("ABCDEF"), "the write arrived");
}

#[test]
fn a_full_queue_loses_no_typing_and_refuses_what_it_cannot_send() {
    let mut limits = RuntimeLimits::default();
    limits.guest.max_queued_events = 2;
    let s = setup_with(limits);
    let fake = shouting(FORM);
    let page = open(&s, &fake, &[]);
    run(page.settle());
    let (name, gift, send) = (
        NodeId::new(3).unwrap(),
        NodeId::new(5).unwrap(),
        NodeId::new(4).unwrap(),
    );
    assert_eq!(page.driver().act(Action::Toggle(gift)), Ok(true));
    assert_eq!(page.driver().act(Action::Toggle(gift)), Ok(true));
    // Two wait: a toggle and a submit do nothing rather than change what the page never hears.
    assert_eq!(page.driver().act(Action::Toggle(gift)), Ok(false));
    assert_eq!(
        page.driver().shown(gift),
        Some(ControlValue::Checked(false))
    );
    assert!(!page.click(send));
    // Typing goes on: at most one record more for each input.
    for text in ["a", "ab", "abc", "abcd"] {
        assert!(typed(&page, name, text));
    }
    run(page.settle());
    let events = events_of(&fake);
    let toggled = |edits, on| Event::Change {
        node: gift,
        edits,
        value: ControlValue::Checked(on),
    };
    let typed = Event::Value {
        node: name,
        edits: 4,
        value: "abcd".to_owned(),
    };
    assert_eq!(events, [toggled(1, true), toggled(2, false), typed]);
    assert!(page.click(send));
    run(page.settle());
    assert!(
        matches!(events_of(&fake).last(), Some(Event::Submit { fields, .. }) if fields.len() == 2)
    );
}

#[test]
fn text_typed_into_the_frame_before_the_guest_runs_stays_and_is_reported_once_then_the_submit() {
    let s = setup();
    let fake = shouting(FORM);
    let page = open(&s, &fake, &[]);
    let (name, send) = (NodeId::new(3).unwrap(), NodeId::new(4).unwrap());
    let mut tree = Tree::new();
    let mut controls = Controls::waiting();
    controls
        .apply(&mut tree, BatchKind::Snapshot, &ops(FORM), &Limits::DEFAULT)
        .unwrap();
    assert!(page.driver().adopt_frame(Rc::new(tree), controls));
    page.driver().act(Action::Focus(name)).unwrap();
    assert!(typed(&page, name, "ea"));
    assert!(typed(&page, name, "early"));
    // The submit waits for the guest.
    assert_eq!(page.driver().act(Action::Activate(send)), Ok(true));
    assert_eq!(fake.calls(), 0);
    run(page.settle());
    assert_eq!(shown(&page, name), "early");
    let events = events_of(&fake);
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(
        events[0],
        Event::Value {
            node: name,
            edits: 2,
            value: "early".to_owned()
        }
    );
    let Event::Submit { fields, .. } = &events[1] else {
        panic!("{events:?}")
    };
    assert_eq!(fields[0].value, ControlValue::Text("early".to_owned()));
    assert_eq!(fields[0].edits, 2);
    // A frame is taken over once.
    assert!(
        !page
            .driver()
            .adopt_frame(Rc::new(Tree::new()), Controls::waiting())
    );
}
