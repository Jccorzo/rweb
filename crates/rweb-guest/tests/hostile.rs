//! Guests on the real engine: one written without the SDK that works, and hostile ones written
//! as WebAssembly text. Each hostile guest ends in its documented stopped state, keeps the
//! last good frame where it had one, and leaves a well-behaved page beside it unaffected.
//!
//! Tests that wait for a time budget assert only that and why the guest stopped, never how
//! long it took. The clock the budgets are on is held, and runs only while a test waits for a
//! call that never ends ([`out_of_time`]): a call that ends is never stopped for being slow.

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use rweb_guest::WasmtimeEngine;
use rweb_protocol::Capability;
use rweb_runtime::guest::{
    GuestPage, GuestPageInfo, GuestState, ModuleHash, StopReason, VerifiedModule,
};
use rweb_runtime::transport::{FetchError, Fetcher, LocalFuture, Request, Response};
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use rweb_view::NodeId;

const ORIGIN: &str = "http://app.test";
const TOGGLE: &str = include_str!("guests/toggle.wat");

// ---- driving futures that other threads wake ------------------------------------------------

struct Unpark(std::thread::Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Polls `f` on this thread, parking between polls until something wakes it.
fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::park();
    }
}

// ---- a fetcher whose answers the test releases ----------------------------------------------

#[derive(Default)]
struct Held {
    released: bool,
    waker: Option<Waker>,
    requests: Vec<String>,
}

/// Answers every request `200` with body `late`, once the test releases it.
#[derive(Clone, Default)]
struct Gated(Rc<RefCell<Held>>);

impl Gated {
    fn release(&self) {
        let mut h = self.0.borrow_mut();
        h.released = true;
        if let Some(w) = h.waker.take() {
            w.wake();
        }
    }
}

impl Fetcher for Gated {
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
        self.0.borrow_mut().requests.push(request.url.clone());
        let held = self.0.clone();
        Box::pin(async move {
            std::future::poll_fn(|cx| {
                let mut h = held.borrow_mut();
                if h.released {
                    Poll::Ready(())
                } else {
                    h.waker = Some(cx.waker().clone());
                    Poll::Pending
                }
            })
            .await;
            Ok(Response {
                reused: None,
                url: request.url,
                status: 200,
                headers: vec![("content-type".into(), "text/plain".into())],
                body: Box::pin(OneChunk(Some(b"late".to_vec()))),
            })
        })
    }
}

/// A body of one chunk.
struct OneChunk(Option<Vec<u8>>);

impl futures_core::Stream for OneChunk {
    type Item = Result<Vec<u8>, FetchError>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Self::Item>> {
        Poll::Ready(self.0.take().map(Ok))
    }
}

// ---- helpers --------------------------------------------------------------------------------

struct Setup {
    rt: Runtime,
    engine: Rc<WasmtimeEngine>,
    fetcher: Gated,
}

fn setup_with(f: impl FnOnce(&mut RuntimeLimits)) -> Setup {
    let mut limits = RuntimeLimits::default();
    limits.guest.time_per_call = Duration::from_millis(50);
    f(&mut limits);
    let fetcher = Gated::default();
    Setup {
        rt: Runtime::new(Rc::new(fetcher.clone()), Rc::new(DefaultEmbedder), limits),
        engine: Rc::new(WasmtimeEngine::with_time_held().unwrap()),
        fetcher,
    }
}

fn setup() -> Setup {
    setup_with(|_| {})
}

fn open(s: &Setup, wat: &str, caps: &[Capability]) -> GuestPage {
    let bytes = wat::parse_str(wat).unwrap();
    let module = VerifiedModule::verify(ModuleHash::of(&bytes), bytes, 1 << 20).unwrap();
    s.rt.open_guest_page(
        ORIGIN,
        s.engine.clone(),
        module,
        GuestPageInfo {
            route: "/".into(),
            path: "/".into(),
            capabilities: caps.to_vec(),
            ..Default::default()
        },
    )
    .unwrap()
}

fn shown(page: &GuestPage) -> String {
    page.tree().dump()
}

fn stopped(page: &GuestPage) -> Option<StopReason> {
    page.state().stopped().cloned()
}

fn click(page: &GuestPage) {
    assert!(page.click(NodeId::new(2).unwrap()));
    block_on(page.settle());
}

/// Settles `page`, whose next call never ends: time passes until its budget stops it.
fn out_of_time(s: &Setup, page: &GuestPage) {
    s.engine.let_time_pass();
    block_on(page.settle());
    s.engine.hold_time();
}

/// A click whose call never ends.
fn endless_click(s: &Setup, page: &GuestPage) {
    assert!(page.click(NodeId::new(2).unwrap()));
    out_of_time(s, page);
}

/// A good page beside the hostile one still starts and answers clicks.
fn neighbour_still_works(s: &Setup) {
    let good = open(s, TOGGLE, &[]);
    block_on(good.settle());
    click(&good);
    assert!(shown(&good).contains("\"on\""), "{}", shown(&good));
    assert_eq!(good.state(), GuestState::Idle);
}

/// The text of a module exporting what the contract needs, with `start` and `input` as the
/// bodies of `rweb_start` and `rweb_input` (both must leave an i32), and `extra` at module
/// level. Memory page 0 holds a snapshot showing "ok" at 0 (26 bytes, as `$snapshot`).
fn guest(extra: &str, start: &str, input: &str) -> String {
    format!(
        r#"(module
  (import "rweb" "output" (func $output (param i32 i32)))
  (memory (export "memory") 1)
  (data (i32.const 0) "\02\17\02\03\01\01\00\0e\01\01\02\03\02\02\00\08\03\02ok\0a\03\01\00\02")
  (func $snapshot (call $output (i32.const 0) (i32.const 25)))
  (func (export "rweb_alloc") (param i32) (result i32) (i32.const 1024))
  {extra}
  (func (export "rweb_start") (param $ptr i32) (param $len i32) (result i32) {start})
  (func (export "rweb_input") (param $ptr i32) (param $len i32) (result i32) {input}))"#
    )
}

const SNAPSHOT_OK: &str = "(call $snapshot) (i32.const 0)";

// ---- a guest without the SDK ----------------------------------------------------------------

#[test]
fn a_guest_written_by_hand_shows_a_text_that_changes_on_click() {
    let s = setup();
    let page = open(&s, TOGGLE, &[]);
    block_on(page.settle());
    assert_eq!(page.state(), GuestState::Idle);
    assert!(shown(&page).contains("\"off\""), "{}", shown(&page));
    click(&page);
    assert!(shown(&page).contains("\"on\""), "{}", shown(&page));
    click(&page);
    assert!(shown(&page).contains("\"off\""), "{}", shown(&page));
    assert_eq!(page.calls(), 3);
}

#[test]
fn a_module_is_compiled_once_and_kept_by_hash() {
    let s = setup();
    let a = open(&s, TOGGLE, &[]);
    let b = open(&s, TOGGLE, &[]);
    block_on(a.settle());
    block_on(b.settle());
    assert_eq!(s.engine.cached_modules(), 1);
    // Instances are separate: a click on one leaves the other.
    click(&a);
    assert!(shown(&a).contains("\"on\""));
    assert!(shown(&b).contains("\"off\""));
}

#[test]
fn the_guest_example_in_the_docs_is_this_guest() {
    let doc = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/GUEST.md"))
        .unwrap();
    let begin =
        "<!-- guest-example: generated from crates/rweb-guest/tests/guests/toggle.wat -->\n";
    let end = "<!-- /guest-example -->";
    let generated = format!("{begin}\n```wat\n{TOGGLE}```\n\n{end}");
    let (Some(a), Some(b)) = (doc.find(begin), doc.find(end)) else {
        panic!("docs/GUEST.md has no guest example markers")
    };
    let current = &doc[a..b + end.len()];
    if std::env::var_os("RWEB_GUEST_BLESS").is_some() {
        let blessed = format!("{}{generated}{}", &doc[..a], &doc[b + end.len()..]);
        std::fs::write(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/GUEST.md"),
            blessed,
        )
        .unwrap();
        return;
    }
    assert!(
        current == generated,
        "docs/GUEST.md's example is stale: run `RWEB_GUEST_BLESS=1 cargo test -p rweb-guest --test hostile`"
    );
}

// ---- hostile guests -------------------------------------------------------------------------

#[test]
fn an_endless_loop_is_stopped_by_the_time_budget() {
    let s = setup();
    let page = open(
        &s,
        &guest("", "(loop $l (br $l)) (i32.const 0)", "(i32.const 0)"),
        &[],
    );
    out_of_time(&s, &page);
    assert_eq!(stopped(&page), Some(StopReason::Budget));
    neighbour_still_works(&s);
}

#[test]
fn an_endless_loop_in_a_click_keeps_the_last_good_frame() {
    let s = setup();
    let page = open(
        &s,
        &guest("", SNAPSHOT_OK, "(loop $l (br $l)) (i32.const 0)"),
        &[],
    );
    block_on(page.settle());
    endless_click(&s, &page);
    assert_eq!(stopped(&page), Some(StopReason::Budget));
    assert!(shown(&page).contains("\"ok\""), "{}", shown(&page));
    assert!(page.banner().is_some());
    neighbour_still_works(&s);
}

#[test]
fn a_start_function_that_never_ends_is_stopped_too() {
    let s = setup();
    let page = open(
        &s,
        &guest(
            "(func $forever (loop $l (br $l))) (start $forever)",
            SNAPSHOT_OK,
            "(i32.const 0)",
        ),
        &[],
    );
    out_of_time(&s, &page);
    assert_eq!(stopped(&page), Some(StopReason::Budget));
}

#[test]
fn unbounded_memory_growth_is_stopped_at_the_limit() {
    let s = setup_with(|l| l.guest.max_memory_bytes = 4 << 20);
    let grow = "(loop $l (drop (memory.grow (i32.const 16))) (br $l)) (i32.const 0)";
    let page = open(&s, &guest("", SNAPSHOT_OK, grow), &[]);
    block_on(page.settle());
    click(&page);
    assert_eq!(stopped(&page), Some(StopReason::Memory));
    assert!(shown(&page).contains("\"ok\""));
    neighbour_still_works(&s);
}

#[test]
fn an_initial_memory_over_the_limit_is_refused() {
    let s = setup_with(|l| l.guest.max_memory_bytes = 1 << 20);
    let wat = guest("", SNAPSHOT_OK, "(i32.const 0)").replace(
        "(memory (export \"memory\") 1)",
        "(memory (export \"memory\") 32)",
    );
    let page = open(&s, &wat, &[]);
    block_on(page.settle());
    assert_eq!(stopped(&page), Some(StopReason::Memory));
}

#[test]
fn output_larger_than_the_limit_is_stopped_while_it_is_handed_over() {
    let s = setup_with(|l| l.guest.max_output_bytes = 4096);
    let flood = "(loop $l (call $output (i32.const 0) (i32.const 1024)) (br $l)) (i32.const 0)";
    let page = open(&s, &guest("", SNAPSHOT_OK, flood), &[]);
    block_on(page.settle());
    click(&page);
    assert_eq!(stopped(&page), Some(StopReason::OutputTooLarge));
    assert!(shown(&page).contains("\"ok\""));
    neighbour_still_works(&s);
}

#[test]
fn output_out_of_bounds_traps() {
    let s = setup();
    let page = open(
        &s,
        &guest(
            "",
            "(call $output (i32.const 65530) (i32.const 100)) (i32.const 0)",
            "(i32.const 0)",
        ),
        &[],
    );
    block_on(page.settle());
    assert!(
        matches!(stopped(&page), Some(StopReason::Trap(_))),
        "{:?}",
        page.state()
    );
}

#[test]
fn malformed_output_stops_the_guest() {
    let s = setup();
    // An unknown record with an even tag, after the snapshot.
    let page = open(
        &s,
        &guest(
            r#"(data (i32.const 100) "\10\00")"#,
            "(call $snapshot) (call $output (i32.const 100) (i32.const 2)) (i32.const 0)",
            "(i32.const 0)",
        ),
        &[],
    );
    block_on(page.settle());
    assert!(
        matches!(stopped(&page), Some(StopReason::MalformedOutput(_))),
        "{:?}",
        page.state()
    );
    neighbour_still_works(&s);
}

#[test]
fn an_import_the_host_does_not_offer_is_refused_before_anything_runs() {
    let s = setup();
    let wat = guest("", SNAPSHOT_OK, "(i32.const 0)").replace(
        "(memory (export",
        "(import \"env\" \"abort\" (func $abort))\n  (memory (export",
    );
    let page = open(&s, &wat, &[]);
    block_on(page.settle());
    assert_eq!(
        stopped(&page),
        Some(StopReason::RefusedImport {
            module: "env".into(),
            name: "abort".into()
        })
    );
    assert_eq!(page.calls(), 0);
    assert_eq!(s.engine.cached_modules(), 0, "a refused module is not kept");
}

#[test]
fn an_imported_memory_is_refused() {
    let s = setup();
    let wat = guest("", SNAPSHOT_OK, "(i32.const 0)").replace(
        "(memory (export \"memory\") 1)",
        "(import \"rweb\" \"memory\" (memory 1))\n  (export \"memory\" (memory 0))",
    );
    let page = open(&s, &wat, &[]);
    block_on(page.settle());
    assert!(
        matches!(stopped(&page), Some(StopReason::RefusedImport { .. })),
        "{:?}",
        page.state()
    );
}

#[test]
fn a_missing_export_is_refused() {
    let s = setup();
    let wat = r#"(module
      (memory (export "memory") 1)
      (func (export "rweb_alloc") (param i32) (result i32) (i32.const 1024))
      (func (export "rweb_start") (param i32 i32) (result i32) (i32.const 0)))"#;
    let page = open(&s, wat, &[]);
    block_on(page.settle());
    assert_eq!(
        stopped(&page),
        Some(StopReason::MissingExport("rweb_input".into()))
    );
    assert_eq!(page.calls(), 0);
}

#[test]
fn bytes_that_are_not_a_module_are_invalid() {
    let s = setup();
    let bytes = b"\0asm\x01\0\0\0\x01\xff".to_vec();
    let module = VerifiedModule::verify(ModuleHash::of(&bytes), bytes, 1024).unwrap();
    let page =
        s.rt.open_guest_page(ORIGIN, s.engine.clone(), module, GuestPageInfo::default())
            .unwrap();
    block_on(page.settle());
    assert!(
        matches!(stopped(&page), Some(StopReason::Invalid(_))),
        "{:?}",
        page.state()
    );
}

#[test]
fn a_request_for_a_capability_without_a_grant_stops_the_guest() {
    let s = setup();
    // A request numbered 1 for `origin_get` (tag 17) of "/x".
    let page = open(
        &s,
        &guest(
            r#"(data (i32.const 100) "\06\04\01\11/x")"#,
            "(call $snapshot) (call $output (i32.const 100) (i32.const 6)) (i32.const 0)",
            "(i32.const 0)",
        ),
        &[],
    );
    block_on(page.settle());
    assert_eq!(
        stopped(&page),
        Some(StopReason::Ungranted(Capability::OriginHttp))
    );
    assert!(
        s.fetcher.0.borrow().requests.is_empty(),
        "nothing was fetched"
    );
    neighbour_still_works(&s);
}

#[test]
fn a_trap_in_the_middle_of_an_input_keeps_the_last_good_frame() {
    let s = setup();
    let page = open(&s, &guest("", SNAPSHOT_OK, "(unreachable)"), &[]);
    block_on(page.settle());
    click(&page);
    assert!(
        matches!(stopped(&page), Some(StopReason::Trap(_))),
        "{:?}",
        page.state()
    );
    assert!(shown(&page).contains("\"ok\""));
    assert!(!page.click(NodeId::new(2).unwrap()));
    neighbour_still_works(&s);
}

#[test]
fn a_response_delivered_after_the_guest_stopped_is_dropped() {
    let s = setup();
    // At start: the snapshot and a request (number 1, `origin_get` of "/x"); any input traps.
    let page = open(
        &s,
        &guest(
            r#"(data (i32.const 100) "\06\04\01\11/x")"#,
            "(call $snapshot) (call $output (i32.const 100) (i32.const 6)) (i32.const 0)",
            "(unreachable)",
        ),
        &[Capability::OriginHttp],
    );
    let settle = page.settle();
    let mut settle = std::pin::pin!(settle);
    let mut cx = Context::from_waker(Waker::noop());
    // Drive it until the request is waiting.
    while page.in_flight() == 0 {
        assert!(settle.as_mut().poll(&mut cx).is_pending());
        std::thread::yield_now();
    }
    assert_eq!(s.fetcher.0.borrow().requests, [format!("{ORIGIN}/x")]);
    assert!(page.stop(StopReason::Ended));
    s.fetcher.release();
    assert!(settle.as_mut().poll(&mut cx).is_ready());
    block_on(page.settle());
    assert_eq!(
        page.calls(),
        1,
        "the answer never reached the guest (it would have trapped)"
    );
    assert_eq!(stopped(&page), Some(StopReason::Ended));
}

#[test]
fn more_requests_than_allowed_in_one_call_stop_the_guest() {
    let s = setup_with(|l| l.guest.max_requests_per_call = 8);
    // Nine requests numbered 1..=9 for an unknown skippable command (tag 301).
    let nine = r#"(local $n i32)
      (call $snapshot)
      (local.set $n (i32.const 1))
      (loop $l
        (i32.store8 (i32.const 102) (local.get $n))
        (call $output (i32.const 100) (i32.const 5))
        (local.set $n (i32.add (local.get $n) (i32.const 1)))
        (br_if $l (i32.le_u (local.get $n) (i32.const 9))))
      (i32.const 0)"#;
    let page = open(
        &s,
        &guest(
            r#"(data (i32.const 100) "\06\03\00\ad\02")"#,
            nine,
            "(i32.const 0)",
        ),
        &[],
    );
    block_on(page.settle());
    assert_eq!(stopped(&page), Some(StopReason::TooManyRequests));
    // Eight are allowed, and each is answered `unsupported`.
    let s = setup_with(|l| l.guest.max_requests_per_call = 9);
    let page = open(
        &s,
        &guest(
            r#"(data (i32.const 100) "\06\03\00\ad\02")"#,
            nine,
            "(i32.const 0)",
        ),
        &[],
    );
    block_on(page.settle());
    assert_eq!(page.state(), GuestState::Idle);
    assert_eq!(
        page.calls(),
        2,
        "the start, then one call with the nine answers"
    );
}

#[test]
fn a_buffer_outside_memory_from_rweb_alloc_traps() {
    let s = setup();
    let wat = guest("", SNAPSHOT_OK, "(i32.const 0)").replace(
        "(func (export \"rweb_alloc\") (param i32) (result i32) (i32.const 1024))",
        "(func (export \"rweb_alloc\") (param i32) (result i32) (i32.const 65535))",
    );
    let page = open(&s, &wat, &[]);
    block_on(page.settle());
    assert!(
        matches!(stopped(&page), Some(StopReason::Trap(_))),
        "{:?}",
        page.state()
    );
}

/// `log` records at offset 200: an ordinary line "hello" (8 bytes), then a panic's message
/// "boom" (7 bytes).
const LOGS: &str = r#"(data (i32.const 200) "\01\06\00hello\01\05\02boom")"#;

#[test]
fn log_lines_reach_the_console_and_a_panic_message_survives_its_trap() {
    let s = setup();
    let wat = guest(
        LOGS,
        "(call $output (i32.const 200) (i32.const 8)) (call $snapshot) (i32.const 0)",
        "(call $output (i32.const 208) (i32.const 7)) (unreachable)",
    );
    let page = open(&s, &wat, &[]);
    block_on(page.settle());
    assert_eq!(page.state(), GuestState::Idle);
    click(&page);
    assert!(matches!(stopped(&page), Some(StopReason::Trap(_))));
    // The frame from before the trap stays.
    assert!(shown(&page).contains("\"ok\""), "{}", shown(&page));
    let console = page.context().console.borrow();
    let lines: Vec<(rweb_runtime::console::Stream, String)> = console
        .lines()
        .map(|l| (l.stream, l.text.clone()))
        .collect();
    assert_eq!(
        lines,
        [
            (rweb_runtime::console::Stream::Stdout, "hello\n".to_owned()),
            (
                rweb_runtime::console::Stream::Stderr,
                "panicked: boom\n".to_owned()
            ),
        ]
    );
    assert!(console.lines().all(|l| l.page == Some(page.page())));
}

#[test]
fn a_nonzero_result_stops_the_guest() {
    let s = setup();
    let page = open(
        &s,
        &guest("", "(call $snapshot) (i32.const 7)", "(i32.const 0)"),
        &[],
    );
    block_on(page.settle());
    assert_eq!(stopped(&page), Some(StopReason::GuestFailed(7)));
}

#[test]
fn deep_recursion_traps_instead_of_crashing() {
    let s = setup();
    let page = open(
        &s,
        &guest(
            "(func $down (call $down))",
            "(call $down) (i32.const 0)",
            "(i32.const 0)",
        ),
        &[],
    );
    block_on(page.settle());
    assert!(
        matches!(stopped(&page), Some(StopReason::Trap(_))),
        "{:?}",
        page.state()
    );
    neighbour_still_works(&s);
}

// ---- memories and tables: bounds on the whole instance --------------------------------------

/// `wat` with its one memory declaration replaced by `memory`.
fn with_memory(wat: &str, memory: &str) -> String {
    wat.replace("(memory (export \"memory\") 1)", memory)
}

#[test]
fn a_second_memory_is_refused_before_anything_runs() {
    // Each memory under the limit, together over it: the bound is on the instance.
    let s = setup_with(|l| l.guest.max_memory_bytes = 1 << 20);
    let page = open(
        &s,
        &guest("(memory $second 16)", SNAPSHOT_OK, "(i32.const 0)"),
        &[],
    );
    block_on(page.settle());
    assert!(
        matches!(stopped(&page), Some(StopReason::Invalid(_))),
        "{:?}",
        page.state()
    );
    neighbour_still_works(&s);
}

#[test]
fn a_64_bit_memory_is_refused_before_anything_runs() {
    let s = setup();
    let wat = with_memory(
        &guest("", SNAPSHOT_OK, "(i32.const 0)"),
        "(memory (export \"memory\") i64 1)",
    )
    .replace("(data (i32.const 0)", "(data (i64.const 0)");
    let page = open(&s, &wat, &[]);
    block_on(page.settle());
    assert!(
        matches!(stopped(&page), Some(StopReason::Invalid(_))),
        "{:?}",
        page.state()
    );
}

#[test]
fn more_tables_than_the_contract_allows_are_refused_before_anything_runs() {
    let s = setup();
    let tables = "(table 1 funcref)".repeat(5);
    let page = open(&s, &guest(&tables, SNAPSHOT_OK, "(i32.const 0)"), &[]);
    block_on(page.settle());
    assert!(
        matches!(&stopped(&page), Some(StopReason::Invalid(m)) if m.contains("tables")),
        "{:?}",
        page.state()
    );
    // As many as it allows are fine.
    let tables = "(table 1 funcref)".repeat(4);
    let page = open(&s, &guest(&tables, SNAPSHOT_OK, "(i32.const 0)"), &[]);
    block_on(page.settle());
    assert_eq!(page.state(), GuestState::Idle);
}

#[test]
fn a_table_declared_larger_than_the_bound_is_refused() {
    let s = setup();
    let page = open(
        &s,
        &guest("(table 100001 funcref)", SNAPSHOT_OK, "(i32.const 0)"),
        &[],
    );
    block_on(page.settle());
    assert_eq!(
        stopped(&page),
        Some(StopReason::Memory),
        "{:?}",
        page.state()
    );
    neighbour_still_works(&s);
}

#[test]
fn tables_are_bounded_together_and_while_they_grow() {
    let s = setup();
    // Two tables, each under the bound, together over it.
    let page = open(
        &s,
        &guest(
            "(table 60000 funcref) (table 60000 funcref)",
            SNAPSHOT_OK,
            "(i32.const 0)",
        ),
        &[],
    );
    block_on(page.settle());
    assert_eq!(
        stopped(&page),
        Some(StopReason::Memory),
        "{:?}",
        page.state()
    );

    // Growth past the bound, in a click, keeps the last good frame.
    let grow = "(loop $l (drop (table.grow $t (ref.null func) (i32.const 10000))) (br $l)) \
                (i32.const 0)";
    let page = open(&s, &guest("(table $t 1 funcref)", SNAPSHOT_OK, grow), &[]);
    block_on(page.settle());
    click(&page);
    assert_eq!(
        stopped(&page),
        Some(StopReason::Memory),
        "{:?}",
        page.state()
    );
    assert!(shown(&page).contains("\"ok\""));
}

// ---- the epoch ticks only while a deadline runs ---------------------------------------------

/// Polls both futures on this thread until both are done.
fn join_both(a: impl Future<Output = ()>, b: impl Future<Output = ()>) {
    let (mut a, mut b) = (std::pin::pin!(a), std::pin::pin!(b));
    let (mut a_done, mut b_done) = (false, false);
    block_on(std::future::poll_fn(|cx| {
        if !a_done {
            a_done = a.as_mut().poll(cx).is_ready();
        }
        if !b_done {
            b_done = b.as_mut().poll(cx).is_ready();
        }
        if a_done && b_done {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }));
}

#[test]
fn a_budget_still_stops_an_endless_guest_after_the_engine_sat_idle() {
    let s = setup();
    // The engine runs a guest, then nothing runs: the epoch stops.
    let good = open(&s, TOGGLE, &[]);
    block_on(good.settle());
    assert_eq!(s.engine.running_deadlines(), 0);
    // The next deadline counts from where the epoch stopped.
    let page = open(
        &s,
        &guest("", SNAPSHOT_OK, "(loop $l (br $l)) (i32.const 0)"),
        &[],
    );
    block_on(page.settle());
    endless_click(&s, &page);
    assert_eq!(stopped(&page), Some(StopReason::Budget));
    assert_eq!(s.engine.running_deadlines(), 0);
}

#[test]
fn two_instances_with_overlapping_calls_both_meet_their_budget() {
    // One engine, two pages: one with a short budget, one with a longer one.
    let short = setup();
    let long = Setup {
        engine: short.engine.clone(),
        ..setup_with(|l| l.guest.time_per_call = Duration::from_millis(400))
    };
    let endless = guest("", SNAPSHOT_OK, "(loop $l (br $l)) (i32.const 0)");
    let a = open(&short, &endless, &[]);
    let b = open(&long, &endless, &[]);
    join_both(a.settle(), b.settle());
    // Both clicks run at once on their own threads; the first to stop must not stop the
    // clock for the other, which is still running.
    assert!(a.click(NodeId::new(2).unwrap()));
    assert!(b.click(NodeId::new(2).unwrap()));
    let (mut on_a, mut on_b) = (Box::pin(a.settle()), Box::pin(b.settle()));
    let mut cx = Context::from_waker(Waker::noop());
    while short.engine.running_deadlines() < 2 {
        assert!(on_a.as_mut().poll(&mut cx).is_pending());
        assert!(on_b.as_mut().poll(&mut cx).is_pending());
        std::thread::yield_now();
    }
    short.engine.let_time_pass();
    join_both(on_a, on_b);
    assert_eq!(stopped(&a), Some(StopReason::Budget));
    assert_eq!(stopped(&b), Some(StopReason::Budget));
    assert_eq!(short.engine.running_deadlines(), 0);
}

#[test]
fn the_running_deadlines_return_to_zero_on_every_outcome() {
    let s = setup_with(|l| {
        l.guest.max_memory_bytes = 4 << 20;
        l.guest.max_output_bytes = 4096;
    });
    let cases: &[(&str, String)] = &[
        ("a call that returns", TOGGLE.to_owned()),
        ("a trap", guest("", SNAPSHOT_OK, "(unreachable)")),
        (
            "the budget",
            guest("", SNAPSHOT_OK, "(loop $l (br $l)) (i32.const 0)"),
        ),
        (
            "the memory limit",
            guest(
                "",
                SNAPSHOT_OK,
                "(loop $l (drop (memory.grow (i32.const 16))) (br $l)) (i32.const 0)",
            ),
        ),
        (
            "the output limit",
            guest(
                "",
                SNAPSHOT_OK,
                "(loop $l (call $output (i32.const 0) (i32.const 1024)) (br $l)) (i32.const 0)",
            ),
        ),
        ("giving up", guest("", SNAPSHOT_OK, "(i32.const 3)")),
        (
            "a failed instantiation",
            guest("(table 100001 funcref)", SNAPSHOT_OK, "(i32.const 0)"),
        ),
        (
            "a trap in a start function",
            guest(
                "(func $boom (unreachable)) (start $boom)",
                SNAPSHOT_OK,
                "(i32.const 0)",
            ),
        ),
    ];
    for (name, wat) in cases {
        let page = open(&s, wat, &[]);
        block_on(page.settle());
        if *name == "the budget" {
            endless_click(&s, &page);
        } else if page.state() == GuestState::Idle {
            click(&page);
        }
        assert_eq!(
            s.engine.running_deadlines(),
            0,
            "after {name}: {:?}",
            page.state()
        );
    }
}

#[test]
fn a_call_after_its_instance_thread_ended_runs_no_deadline() {
    use rweb_runtime::guest::{Export, GuestEngine, InstanceLimits};
    let engine = WasmtimeEngine::with_time_held().unwrap();
    let bytes = wat::parse_str(guest("", SNAPSHOT_OK, "(unreachable)")).unwrap();
    let module = VerifiedModule::verify(ModuleHash::of(&bytes), bytes, 1 << 20).unwrap();
    let compiled = block_on(engine.compile(module)).unwrap();
    let limits = InstanceLimits {
        time_per_call: Duration::from_millis(50),
        max_memory_bytes: 1 << 20,
        max_output_bytes: 1 << 16,
        max_input_bytes: 1 << 16,
    };
    let instance = block_on(compiled.instantiate(limits)).unwrap();
    assert!(block_on(instance.call(Export::Start, Vec::new())).is_ok());
    // The trap ends the call and the instance's thread.
    assert!(matches!(
        block_on(instance.call(Export::Input, Vec::new())).map_err(|f| f.reason),
        Err(StopReason::Trap(_))
    ));
    assert_eq!(engine.running_deadlines(), 0);
    assert!(matches!(
        block_on(instance.call(Export::Input, Vec::new())).map_err(|f| f.reason),
        Err(StopReason::Engine(_))
    ));
    assert_eq!(engine.running_deadlines(), 0);
}

#[test]
fn the_self_description_annotation_in_the_docs_reads_back() {
    use rweb_view::guest::section::{self, Description};
    let wat = guest(
        r#"(@custom "rweb.guest" "\01\01\01\02\03\08/counter")"#,
        SNAPSHOT_OK,
        "(i32.const 0)",
    );
    let bytes = wat::parse_str(wat).unwrap();
    let payload = section::find(&bytes).unwrap().expect("the section");
    assert_eq!(
        Description::decode(payload).unwrap(),
        Description {
            contract: 1,
            level: Some(2),
            routes: vec!["/counter".into()],
            build: None,
        }
    );
    // The module runs as before: the section is for servers.
    let s = setup();
    let page = open(
        &s,
        &guest(
            r#"(@custom "rweb.guest" "\01\01\01\02\03\08/counter")"#,
            SNAPSHOT_OK,
            "(i32.const 0)",
        ),
        &[],
    );
    block_on(page.settle());
    assert_eq!(page.state(), GuestState::Idle);
}
