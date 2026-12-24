//! The Zig page's module (`counter.wasm`, built from `page/counter.zig`) on the Wasmtime
//! engine, the desktop browser's: first call by call, the host's side played by the test
//! (the start, clicks, the store's answers, a resync, input it cannot read), the tree a reader
//! keeps compared at each step; then as a page of the native runtime, whose store keeps the
//! count across a reload.
//!
//! The module is committed (`zig build update` in this folder writes it; `zig build check`
//! fails when it is stale), so these tests need no Zig compiler.

use std::num::NonZeroU32;
use std::rc::Rc;

use rweb_guest::WasmtimeEngine;
use rweb_host::guest::{
    CallOutput, Export, GuestEngine, GuestInstance, GuestLimits, ModuleHash, VerifiedModule,
};
use rweb_protocol::Capability;
use rweb_runtime::guest::{GuestPage, GuestPageInfo, GuestState};
use rweb_runtime::native::NativeFetcher;
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use rweb_view::guest::{
    Command, Input, Output, Request, Response, Start, decode_logs, decode_output, encode_input,
};
use rweb_view::vocab::Outcome;
use rweb_view::{BatchKind, Event, Limits, NodeId, Op, Tree, encode_events};

const ORIGIN: &str = "http://counter.test";

fn module_bytes() -> Vec<u8> {
    std::fs::read(rweb_example_zig_guest::MODULE).unwrap_or_else(|e| {
        panic!(
            "{}: {e}; it is built with `{}`",
            rweb_example_zig_guest::MODULE,
            rweb_example_zig_guest::BUILD_COMMAND
        )
    })
}

fn verified() -> VerifiedModule {
    let bytes = module_bytes();
    VerifiedModule::verify(
        ModuleHash::of(&bytes),
        bytes,
        GuestLimits::DEFAULT.max_module_bytes,
    )
    .unwrap()
}

/// The page's input as the server gives it: no props, no server functions.
fn page_input() -> Vec<u8> {
    postcard::to_allocvec(&rweb::guest::PageInput {
        props: Vec::new(),
        schemas: Vec::new(),
    })
    .unwrap()
}

fn start_record(grants: &[Capability]) -> Vec<u8> {
    start_record_at(rweb_view::vocab::LEVEL, grants)
}

/// The start of a page whose host reads the vocabulary up to `level`.
fn start_record_at(level: u32, grants: &[Capability]) -> Vec<u8> {
    encode_input(&[Input::Start(Start {
        contract: rweb_view::guest::CONTRACT,
        level: Some(level),
        origin: Some(ORIGIN.into()),
        route: Some(rweb_example_zig_guest::ROUTE.into()),
        path: Some(rweb_example_zig_guest::ROUTE.into()),
        params: Some(Vec::new()),
        grants: Some(grants.iter().map(|c| u32::from(c.bit())).collect()),
        input: Some(page_input()),
    })])
}

fn number(n: u32) -> NonZeroU32 {
    NonZeroU32::new(n).unwrap()
}

/// A host played by the test: one instance of the module, and the tree a reader keeps from
/// its batches.
struct Host {
    instance: Rc<dyn GuestInstance>,
    tree: Tree,
}

impl Host {
    async fn new() -> Self {
        let engine = WasmtimeEngine::with_time_held().unwrap();
        let module = engine.compile(verified()).await.unwrap();
        let instance = module
            .instantiate(GuestLimits::DEFAULT.instance(1 << 20))
            .await
            .unwrap();
        Self {
            instance,
            tree: Tree::new(),
        }
    }

    async fn call(&self, export: Export, input: Vec<u8>) -> CallOutput {
        self.instance.call(export, input).await.unwrap()
    }

    /// Calls `export` with `input`, which the guest must handle: applies its batch, checks it
    /// logged nothing, and returns its batch's operations and its requests.
    async fn handled(&mut self, export: Export, input: Vec<u8>) -> (Vec<Op>, Vec<Request>) {
        let out = self.call(export, input).await;
        let logs = decode_logs(&out.output);
        assert_eq!(out.code, 0, "{:?}", logs.lines);
        assert!(logs.lines.is_empty(), "{:?}", logs.lines);
        let Output { batch, requests } = decode_output(&out.output, 64).unwrap();
        let ops = match batch {
            Some((BatchKind::Snapshot, bytes)) => {
                let ops = rweb_view::decode(&bytes, &Limits::DEFAULT).unwrap();
                let mut fresh = Tree::new();
                fresh.apply_snapshot(&bytes, &Limits::DEFAULT).unwrap();
                // A snapshot is canonical: exactly the bytes of the tree it builds, but for uses
                // of templates.
                if !ops.iter().any(|op| matches!(op, Op::UseTemplate(_))) {
                    assert_eq!(fresh.snapshot(), bytes);
                }
                self.tree = fresh;
                ops
            }
            Some((BatchKind::Patch, bytes)) => {
                self.tree.apply_patch(&bytes, &Limits::DEFAULT).unwrap();
                rweb_view::decode(&bytes, &Limits::DEFAULT).unwrap()
            }
            None => Vec::new(),
        };
        (ops, requests)
    }

    async fn input(&mut self, inputs: &[Input]) -> (Vec<Op>, Vec<Request>) {
        self.handled(Export::Input, encode_input(inputs)).await
    }

    async fn click(&mut self, key: &str) -> (Vec<Op>, Vec<Request>) {
        let node = keyed(&self.tree, key);
        let events = encode_events(&[Event::Click { node }]);
        self.input(&[Input::Events(events)]).await
    }

    async fn answer(&mut self, request: u32, outcome: Outcome, body: &[u8]) -> Vec<Op> {
        let r = Response::new(number(request), outcome, body.to_vec());
        let (ops, requests) = self.input(&[Input::Response(r)]).await;
        assert!(requests.is_empty(), "{requests:?}");
        ops
    }

    fn outline(&self) -> String {
        outline(&self.tree)
    }
}

/// The node of `tree` whose `key` property is `key`.
fn keyed(tree: &Tree, key: &str) -> NodeId {
    tree.walk()
        .find(|(_, n, _)| n.props().key() == Some(key))
        .map(|(id, _, _)| id)
        .unwrap_or_else(|| panic!("no `{key}` in\n{}", tree.dump()))
}

/// The tree as indented lines: each keyed box's key, each text quoted; unkeyed boxes are
/// left out and their children shown at their place.
fn outline(tree: &Tree) -> String {
    let mut out = String::new();
    let mut keyed_depths: Vec<usize> = Vec::new();
    for (_, node, depth) in tree.walk() {
        while keyed_depths.last().is_some_and(|d| *d >= depth) {
            keyed_depths.pop();
        }
        let indent = "  ".repeat(keyed_depths.len());
        if let Some(key) = node.props().key() {
            out.push_str(&format!("{indent}{key}\n"));
            keyed_depths.push(depth);
        } else if let Some(text) = node.text() {
            out.push_str(&format!("{indent}{text:?}\n"));
        }
    }
    out
}

const START: &str = r#"counter
  title
    "A counter and a list, in Zig"
  count
    "Count: 0"
  increment
    "+1"
  reset
    "Reset"
  store
    "Reading the saved count…"
  add
    "Add a row"
  rows
"#;

/// The tree after the first call, whole, with every property: what any reader draws first.
const START_DUMP: &str = include_str!("start.dump");

fn store_get() -> Command {
    Command::StoreGet {
        key: "count".into(),
    }
}

fn store_set(value: &str) -> Command {
    Command::StoreSet {
        key: "count".into(),
        value: value.into(),
    }
}

#[tokio::test]
async fn the_page_call_by_call_with_the_store_the_list_and_a_resync() {
    call_by_call(rweb_view::vocab::LEVEL).await;
}

#[tokio::test]
async fn a_host_that_reads_no_templates_gets_the_same_page() {
    call_by_call(rweb_view::template::LEVEL - 1).await;
}

/// The page on a host that reads the vocabulary up to `level`: which decides how the rows go to it,
/// and nothing else.
async fn call_by_call(level: u32) {
    let mut host = Host::new().await;
    let templates = level >= rweb_view::template::LEVEL;

    // The start: a snapshot, and the stored count asked for.
    let grants = [Capability::OriginKvStore];
    let (_, requests) = host
        .handled(Export::Start, start_record_at(level, &grants))
        .await;
    assert_eq!(
        requests,
        [Request {
            number: number(1),
            command: store_get()
        }]
    );
    assert_eq!(host.outline(), START);
    assert_eq!(host.tree.dump(), START_DUMP);

    // A click before the answer: the page's count wins, and is written when the answer
    // comes.
    let (_, requests) = host.click("increment").await;
    assert!(requests.is_empty(), "{requests:?}");
    assert!(host.outline().contains("\"Count: 1\""));
    let mut stored = vec![1];
    stored.extend_from_slice(b"41");
    let r = Response::new(number(1), Outcome::Ok, stored);
    let (_, requests) = host.input(&[Input::Response(r)]).await;
    assert_eq!(
        requests,
        [Request {
            number: number(2),
            command: store_set("1")
        }]
    );
    assert!(host.outline().contains("\"Count: 1\"\n  increment"));
    assert!(host.outline().contains("\"Saving…\""));
    host.answer(2, Outcome::Ok, &[]).await;
    assert!(host.outline().contains("\"Kept in this origin's store.\""));

    // Two clicks in one call: the first count is written, the second waits for that write;
    // a reset while it is in flight too. When it is answered, the last count is written.
    let both = encode_events(&[
        Event::Click {
            node: keyed(&host.tree, "increment"),
        },
        Event::Click {
            node: keyed(&host.tree, "increment"),
        },
    ]);
    let (_, requests) = host.input(&[Input::Events(both)]).await;
    assert_eq!(
        requests,
        [Request {
            number: number(3),
            command: store_set("2")
        }]
    );
    let (_, requests) = host.click("reset").await;
    assert!(requests.is_empty(), "{requests:?}");
    let r = Response::new(number(3), Outcome::Ok, Vec::new());
    let (_, requests) = host.input(&[Input::Response(r)]).await;
    assert_eq!(
        requests,
        [Request {
            number: number(4),
            command: store_set("0")
        }]
    );
    // A failed write is shown, with the host's message.
    let ops = host.answer(4, Outcome::Error, b"the disk is full").await;
    assert_eq!(ops.len(), 1, "{ops:?}");
    assert!(
        host.outline()
            .contains("\"Count: 0\"\n  increment\n    \"+1\"\n  reset\n    \"Reset\"\n  store\n    \"Not saved: the disk is full\"")
    );

    // The list: three rows, the third moved up, the first removed.
    for i in 0..3 {
        let (ops, _) = host.click("add").await;
        if templates {
            // The first says what all rows share, and then it is one use for each.
            assert_eq!(uses(&ops), (usize::from(i == 0), 1), "{ops:?}");
            assert_eq!(ops.len(), 1 + usize::from(i == 0), "{ops:?}");
        } else {
            assert_eq!(uses(&ops), (0, 0), "{ops:?}");
            assert!(matches!(ops.last(), Some(Op::Insert { .. })), "{ops:?}");
        }
    }
    let row3 = keyed(&host.tree, "row-3");
    let (ops, _) = host.click("up-3").await;
    let rows = keyed(&host.tree, "rows");
    assert_eq!(
        ops,
        [Op::Insert {
            parent: rows,
            index: 1,
            child: row3
        }],
        "a move is one insert of the same node"
    );
    let row1 = keyed(&host.tree, "row-1");
    let (ops, _) = host.click("remove-1").await;
    assert_eq!(ops, [Op::Remove { id: row1 }], "a removal is one remove");
    assert_eq!(
        keyed(&host.tree, "row-3"),
        row3,
        "the moved row is the same node"
    );
    let tail = host.outline();
    let tail = &tail[tail.find("  rows").unwrap()..];
    assert_eq!(
        tail,
        "  rows\n    row-3\n      \"Row 3\"\n      up-3\n        \"Up\"\n      remove-3\n        \"Remove\"\n    row-2\n      \"Row 2\"\n      up-2\n        \"Up\"\n      remove-2\n        \"Remove\"\n"
    );

    // A click on a node that answers nothing, and one on a node that no longer exists: no
    // batch, no request.
    let gone = encode_events(&[
        Event::Click {
            node: keyed(&host.tree, "title"),
        },
        Event::Click { node: row1 },
    ]);
    let (ops, requests) = host.input(&[Input::Events(gone)]).await;
    assert!(ops.is_empty() && requests.is_empty());

    // A resync: the whole tree again, as the reader has it.
    let before = host.tree.snapshot();
    let (ops, _) = host.input(&[Input::Resync]).await;
    assert!(!ops.is_empty());
    assert_eq!(uses(&ops), if templates { (1, 2) } else { (0, 0) });
    assert_eq!(host.tree.snapshot(), before);
    // The page goes on from there.
    let (ops, _) = host.click("add").await;
    assert_eq!(uses(&ops), if templates { (0, 1) } else { (0, 0) });
    assert!(host.outline().ends_with("remove-4\n        \"Remove\"\n"));
}

/// How many templates `ops` declare, and how many uses they have.
fn uses(ops: &[Op]) -> (usize, usize) {
    let count = |kind: fn(&Op) -> bool| ops.iter().filter(|op| kind(op)).count();
    (
        count(|op| matches!(op, Op::Template { .. })),
        count(|op| matches!(op, Op::UseTemplate(_))),
    )
}

#[tokio::test]
async fn without_the_store_the_count_is_not_kept() {
    let mut host = Host::new().await;
    let (_, requests) = host.handled(Export::Start, start_record(&[])).await;
    assert!(requests.is_empty(), "{requests:?}");
    assert!(
        host.outline()
            .contains("\"The count is not kept: this page has no store.\"")
    );
    let (_, requests) = host.click("increment").await;
    assert!(requests.is_empty(), "{requests:?}");
    assert!(host.outline().contains("\"Count: 1\""));
}

/// Calls `export` with `input` on a fresh instance (started first, for `rweb_input`) and
/// checks the guest gave up the documented way: a non-zero result, and one error log line.
async fn gives_up(export: Export, input: Vec<u8>, what: &str) {
    let mut host = Host::new().await;
    if export == Export::Input {
        host.handled(Export::Start, start_record(&[Capability::OriginKvStore]))
            .await;
    }
    let out = host.call(export, input).await;
    assert_ne!(out.code, 0, "{what}: handled");
    let logs = decode_logs(&out.output);
    assert_eq!(logs.lines.len(), 1, "{what}: {:?}", logs.lines);
    assert_eq!(logs.lines[0].kind, rweb_view::guest::log::ERR, "{what}");
    assert!(
        logs.lines[0].text.starts_with("the guest gave up"),
        "{what}: {}",
        logs.lines[0].text
    );
    // Only the log line: no batch, no request.
    assert_eq!(
        decode_output(&out.output, 64).unwrap(),
        Output::default(),
        "{what}"
    );
}

#[tokio::test]
async fn input_it_cannot_read_makes_it_give_up() {
    let cut = {
        let mut s = start_record(&[]);
        s.pop();
        s
    };
    for (bytes, what) in [
        (Vec::new(), "no start record"),
        (vec![0x04, 0x00], "events before the start"),
        (cut, "a start record cut short"),
        (
            encode_input(&[Input::Start(Start {
                contract: 1,
                ..Start::default()
            })]),
            "a start without a route",
        ),
    ] {
        gives_up(Export::Start, bytes, what).await;
    }
    for (bytes, what) in [
        (
            vec![0x04, 0x05, 0x01, 0x01],
            "an event running past its record",
        ),
        (vec![0x04, 0x03, 0x01, 0x01, 0x00], "a click on node 0"),
        (
            vec![0x04, 0x04, 0x02, 0x02, 0x01, 0x00],
            "an event it must know",
        ),
        (vec![0x0a, 0x00], "an input record it must know"),
        (vec![0x08, 0x01, 0x00], "a resync with a payload"),
        (start_record(&[]), "a second start"),
        (
            encode_input(&[Input::Response(Response::new(
                number(7),
                Outcome::Ok,
                Vec::new(),
            ))]),
            "an answer to a request never made",
        ),
        (
            encode_input(&[Input::Response(Response::new(
                number(1),
                Outcome::Ok,
                vec![2],
            ))]),
            "a store answer of the wrong shape",
        ),
        (
            vec![0x80, 0x80, 0x80, 0x80, 0x10],
            "an integer past 32 bits",
        ),
    ] {
        gives_up(Export::Input, bytes, what).await;
    }
}

#[tokio::test]
async fn the_module_has_the_contract_s_interface_and_nothing_else() {
    use rweb_host::guest::{ExternKind, MAX_TABLE_ELEMENTS, MAX_TABLES, ValKind::I32};
    let bytes = module_bytes();
    let i = rweb_host::module::read_interface(&bytes).unwrap();
    let func = |params: &[_], results: &[_]| ExternKind::Func {
        params: params.to_vec(),
        results: results.to_vec(),
    };
    assert_eq!(
        i.imports,
        [(
            "rweb".to_owned(),
            "output".to_owned(),
            func(&[I32, I32], &[])
        )]
    );
    let mut exports = i.exports.clone();
    exports.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        exports,
        [
            ("memory".to_owned(), ExternKind::Memory),
            ("rweb_alloc".to_owned(), func(&[I32], &[I32])),
            ("rweb_input".to_owned(), func(&[I32, I32], &[I32])),
            ("rweb_start".to_owned(), func(&[I32, I32], &[I32])),
        ]
    );
    rweb_host::guest::check_interface(&i.imports, &i.exports).unwrap();
    assert_eq!(i.memories, 1);
    assert!(i.initial_memory_bytes.unwrap() <= GuestLimits::DEFAULT.max_memory_bytes as u64);
    assert!(i.tables <= MAX_TABLES);
    assert!(i.initial_table_elements <= MAX_TABLE_ELEMENTS as u64);
    // The engine compiles it with exactly the contract's feature set.
    WasmtimeEngine::new()
        .unwrap()
        .compile(verified())
        .await
        .unwrap();
}

// ---- as a page of the native runtime --------------------------------------------------------

fn runtime() -> Runtime {
    Runtime::new(
        Rc::new(NativeFetcher::default()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    )
}

async fn open(rt: &Runtime) -> GuestPage {
    let page = rt
        .open_guest_page(
            ORIGIN,
            Rc::new(WasmtimeEngine::with_time_held().unwrap()),
            verified(),
            GuestPageInfo {
                route: rweb_example_zig_guest::ROUTE.into(),
                path: rweb_example_zig_guest::ROUTE.into(),
                params: Vec::new(),
                capabilities: vec![Capability::OriginKvStore],
                input: page_input(),
            },
        )
        .unwrap();
    page.settle().await;
    assert_eq!(page.state(), GuestState::Idle, "{:?}", page.banner());
    page
}

async fn click(page: &GuestPage, key: &str) {
    assert!(
        page.click(keyed(&page.tree(), key)),
        "the click was not taken"
    );
    page.settle().await;
    assert_eq!(page.state(), GuestState::Idle, "{:?}", page.banner());
}

#[tokio::test]
async fn in_the_runtime_the_count_survives_a_reload() {
    let rt = runtime();
    let page = open(&rt).await;
    assert!(outline(&page.tree()).contains("\"Count: 0\""));
    click(&page, "increment").await;
    click(&page, "increment").await;
    click(&page, "add").await;
    assert!(outline(&page.tree()).contains("\"Count: 2\""));
    assert!(outline(&page.tree()).contains("\"Kept in this origin's store.\""));
    page.close();

    // The same origin, a new page: the stored count; the list starts empty.
    let page = open(&rt).await;
    let shown = outline(&page.tree());
    assert!(shown.contains("\"Count: 2\""), "{shown}");
    assert!(shown.ends_with("  rows\n"), "{shown}");
}
