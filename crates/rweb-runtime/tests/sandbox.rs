//! The sandbox: what page code can reach, capabilities it cannot forge or keep past a
//! revocation, and limits it cannot exhaust. Every attempt fails with a diagnostic, and the
//! tab and the runtime stay usable.

mod support;

use std::rc::Rc;

use rweb::rpc::RpcError;
use rweb_protocol::{Capability, CapabilityMask, RpcName, http};
use rweb_runtime::caps::{Ask, CapError, Embedder, Policy};
use rweb_runtime::tab::{PageOutput, TabError, View};
use rweb_runtime::tree::{TreeElement, TreeTab};
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use serde::Serialize;
use support::*;

fn runtime(server: &Server, embedder: Rc<dyn Embedder>, limits: RuntimeLimits) -> Runtime {
    Runtime::new(Rc::new(server.clone()), embedder, limits)
}

fn doc_title(view: &View<TreeElement>) -> Option<String> {
    match view {
        View::Page {
            output: PageOutput::Document(d),
            banner: None,
            ..
        } => d.title.clone(),
        other => panic!("not a clean document page: {other:?}"),
    }
}

const GOOD: &str =
    "use rweb::prelude::*;\npub fn good() -> Document { Document::new().title(\"good\") }";

/// Loads a good page; then the tab must still load and render after each attempt.
fn still_usable(server: &Server, t: &mut TreeTab) {
    server.answer(
        "/good",
        Answer::frames(
            &PageSpec::page("/good", ("g", "good"), &[("g", GOOD)])
                .props(vec![])
                .encode()
                .all(),
        ),
    );
    run(t.handle().navigate("/good"));
    assert_eq!(doc_title(&t.render()).as_deref(), Some("good"));
}

/// `source` after the import every page module starts with.
fn with_prelude(source: &str) -> String {
    format!("use rweb::prelude::*;\n{source}")
}

/// Loads `source` (after the prelude import) as module `m` with entry `f` at `/t`, renders, and
/// returns the view.
fn attempt(
    server: &Server,
    t: &mut TreeTab,
    source: &str,
    caps: CapabilityMask,
) -> View<TreeElement> {
    server.answer(
        "/t",
        Answer::frames(
            &PageSpec::page("/t", ("m", "f"), &[("m", &with_prelude(source))])
                .caps(caps)
                .props(vec![])
                .encode()
                .all(),
        ),
    );
    run(t.handle().navigate("/t"));
    t.render()
}

fn failure(view: &View<TreeElement>) -> String {
    match view {
        View::Error(e)
        | View::Page {
            banner: Some(e), ..
        } => e.to_string(),
        other => panic!("expected a failure, got {other:?}"),
    }
}

#[test]
fn ambient_apis_are_unreachable_by_every_path() {
    let server = Server::default();
    let rt = runtime(&server, Rc::new(DefaultEmbedder), RuntimeLimits::DEFAULT);
    let mut t = rt.open_tree_tab(ORIGIN).unwrap();
    still_usable(&server, &mut t);
    let doc = |body: &str| format!("pub fn f() -> Document {{ {body}; Document::new() }}");
    let interactive = |body: &str| {
        format!("pub fn f(window: &mut Window, cx: &mut App) -> Div {{ {body}; div() }}")
    };
    let attempts = [
        // Files, processes, the environment, threads and clocks, by path, `use` and alias.
        doc("let _ = std::fs::read_to_string(\"/etc/passwd\")"),
        format!("use std::fs;\n{}", doc("let _ = fs::read(\"/etc/passwd\")")),
        format!(
            "use std::fs as f2;\n{}",
            doc("let _ = f2::read(\"/etc/passwd\")")
        ),
        doc("let _ = ::std::process::Command::new(\"ls\")"),
        format!(
            "use std::process::Command;\n{}",
            doc("let _ = Command::new(\"ls\")")
        ),
        doc("let _ = std::env::var(\"HOME\")"),
        doc("let _ = std::net::TcpStream::connect(\"127.0.0.1:1\")"),
        doc("let _ = std::thread::spawn(|| 1)"),
        doc("let _ = std::time::Instant::now()"),
        doc("let _ = std::time::SystemTime::now()"),
        // Compile-time reads of the host.
        doc("let _ = env!(\"HOME\")"),
        doc("let _ = option_env!(\"HOME\")"),
        doc("let _ = include_str!(\"/etc/passwd\")"),
        doc("let _ = include_bytes!(\"/etc/passwd\")"),
        // Standard input and output, the OS and threads, as paths (printing goes to the tab's
        // console: see `printing_reaches_the_tab_console_only`).
        doc("let _ = std::io::stdout()"),
        format!("use std::io::Write;\n{}", doc("let _ = 1")),
        doc("let _ = std::os::unix::process::parent_id()"),
        doc("std::thread::sleep(std::time::Duration::from_secs(1))"),
        // Unsafe code and foreign functions.
        doc("unsafe { }"),
        "extern \"C\" { fn abort(); }\npub fn f() -> Document { Document::new() }".to_owned(),
        // The app context's ambient methods, by method and by path.
        interactive("cx.open_url(\"https://example.com\")"),
        interactive("cx.write_to_clipboard(\"x\")"),
        interactive("let _ = cx.read_from_clipboard()"),
        interactive("let _ = cx.prompt_for_paths()"),
        interactive("cx.quit()"),
        interactive("App::open_url(cx, \"https://example.com\")"),
        interactive("let _ = cx.background_executor()"),
        interactive("let _ = cx.background_executor().timer(std::time::Duration::from_secs(1))"),
        interactive("let _ = cx.foreground_executor()"),
        interactive("let c = cx; let _ = c.background_executor()"),
        interactive("let _ = App::background_executor(cx)"),
        interactive("cx.stop_propagation()"),
        interactive("window.spawn(cx, async move |cx| { }).detach()"),
        interactive("window.open_url(\"https://example.com\")"),
        // Capability methods without a capability, and the runtime-only constructor.
        doc("let _ = ClipboardRead::read()"),
        doc("let _ = rweb::caps::__runtime_only::grant::<ClipboardRead>(1, \"x\")"),
        // The one host `default` (the orbit controls') answers under its own type only.
        doc("let _ = OriginHttp::default()"),
        doc("let _ = Navigator::default()"),
        doc("let _ = rweb::caps::OriginHttp::default()"),
        doc("let _ = scene::OrbitControls::default()"),
        doc("let _ = other::rweb::scene::OrbitControls::default()"),
        doc("let _ = default()"),
        format!(
            "use rweb::caps::OriginHttp as OrbitControl;\n{}",
            doc("let _ = OrbitControl::default()")
        ),
    ];
    for source in &attempts {
        let view = attempt(&server, &mut t, source, CapabilityMask::EMPTY);
        let message = failure(&view);
        assert!(
            message.contains("m.rs"),
            "the failure has no place in the module: {message} for {source}"
        );
        still_usable(&server, &mut t);
    }
}

const PRINTS: &str = "\
pub struct S { pub n: u64 }
// item
pub fn f(window: &mut Window, cx: &mut App) -> Div {
    let st = window.use_keyed_state(\"s\", cx, |_, _| S { n: 0 });
    let n = st.read(cx).n;
    println!(\"render {}\", n);
    let st2 = st.clone();
    div().id(\"go\").on_click(move |_, _, cx| {
        eprint!(\"click\");
        let st3 = st2.clone();
        cx.spawn(async move |cx| {
            let k = dbg!(41 + 1);
            std::print!(\"task {}\", k);
            st3.update(cx, |v, cx| { v.n += 1; cx.notify(); });
        }).detach();
    })
}";

/// Printing is not ambient output: every print macro, by name or path, from a render, a click
/// and a task, goes to the tab's console (never to the host's stdout or stderr), and a page
/// that prints without end is held to the console's bound.
#[test]
fn printing_reaches_the_tab_console_only() {
    use rweb_runtime::console::{LINE_OVERHEAD, Stream};
    let server = Server::default();
    let limit = 4 * 1024;
    let rt = runtime(
        &server,
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT.with_max_console_bytes(limit),
    );
    let mut t = rt.open_tree_tab(ORIGIN).unwrap();
    let view = attempt(&server, &mut t, PRINTS, CapabilityMask::EMPTY);
    let page = t.handle().borrow().state().shown();
    t.click(&view, "go").unwrap();
    assert!(run(t.run_tasks()).is_empty());
    let _ = t.render();
    let console = t.handle().context().console.clone();
    let lines: Vec<(Stream, String)> = console
        .borrow()
        .lines()
        .map(|l| (l.stream, l.text.clone()))
        .collect();
    // hot-ui's `dbg!` writes the place and the value (not the expression's text).
    let dbg = &lines[2];
    assert!(
        dbg.0 == Stream::Stderr && dbg.1.starts_with("[m.rs:13:21]") && dbg.1.ends_with("42\n"),
        "{dbg:?}"
    );
    assert_eq!(
        [&lines[..2], &lines[3..]].concat(),
        vec![
            (Stream::Stdout, "render 0\n".to_owned()),
            (Stream::Stderr, "click".to_owned()),
            (Stream::Stdout, "task 42".to_owned()),
            (Stream::Stdout, "render 1\n".to_owned()),
        ]
    );
    assert!(console.borrow().lines().all(|l| l.page == page));

    // A flood: far more than the bound, in lines and in one long line.
    let flood = "use rweb::prelude::*;\npub fn f() -> Document { for i in 0..2000 { println!(\"line {:0>60}\", i); } eprintln!(\"{}\", \"x\".repeat(100000)); Document::new().title(\"flooded\") }";
    server.answer(
        "/flood",
        Answer::frames(
            &PageSpec::page("/flood", ("m", "f"), &[("m", flood)])
                .props(vec![])
                .encode()
                .all(),
        ),
    );
    run(t.handle().navigate("/flood"));
    assert_eq!(doc_title(&t.render()).as_deref(), Some("flooded"));
    let c = console.borrow();
    assert!(c.bytes() <= limit, "{} bytes", c.bytes());
    assert!(c.dropped() >= 2000, "{} dropped", c.dropped());
    let last = c.lines().last().unwrap();
    assert_eq!(last.stream, Stream::Stderr);
    assert!(last.text.starts_with("xxx") && last.text.ends_with('…'));
    assert!(last.text.len() <= limit - LINE_OVERHEAD);
    drop(c);
    still_usable(&server, &mut t);
}

/// The context filter is the engine's, so it holds wherever the context comes from: the
/// async context of a task and the context a state update hands its closure are filtered too.
#[test]
fn context_methods_in_tasks_and_updates_are_filtered_too() {
    let server = Server::default();
    let rt = runtime(&server, Rc::new(DefaultEmbedder), RuntimeLimits::DEFAULT);
    let mut t = rt.open_tree_tab(ORIGIN).unwrap();
    let page = "\
pub struct S { pub n: u64 }
pub fn f(window: &mut Window, cx: &mut App) -> Div {
    let st = window.use_keyed_state(\"s\", cx, |_, _| S { n: 0 });
    let a = st.clone();
    let b = st.clone();
    div()
        .child(div().id(\"task\").on_click(move |_, _, cx| {
            cx.spawn(async move |cx| { let _ = cx.background_executor(); }).detach();
        }))
        .child(div().id(\"update\").on_click(move |_, _, cx| {
            a.update(cx, |v, cx| { v.n += 1; cx.write_to_clipboard(\"x\"); });
        }))
        .child(div().id(\"nested\").on_click(move |_, _, cx| {
            let b = b.clone();
            cx.spawn(async move |cx| { b.update(cx, |v, cx| { let _ = cx.foreground_executor(); }); }).detach();
        }))
}";
    let view = attempt(&server, &mut t, page, CapabilityMask::EMPTY);
    t.click(&view, "task").unwrap();
    let failures = run(t.run_tasks());
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(
        failures[0]
            .message
            .contains("`cx.background_executor()` is not allowed"),
        "{failures:?}"
    );
    assert_eq!(failures[0].file, "m.rs");
    let err = t.click(&view, "update").unwrap_err();
    assert!(
        err.message
            .contains("`cx.write_to_clipboard()` is not allowed"),
        "{err}"
    );
    t.click(&view, "nested").unwrap();
    let failures = run(t.run_tasks());
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(
        failures[0]
            .message
            .contains("`cx.foreground_executor()` is not allowed"),
        "{failures:?}"
    );
    still_usable(&server, &mut t);
}

struct AllowAll;
impl Embedder for AllowAll {
    fn elevated_policy(&self, _: &str, _: &Ask) -> Policy {
        Policy::Allow
    }
    fn clipboard_write(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
}

const KV_PAGE: &str = "\
pub fn f(store: OriginKvStore) -> Document {
    let _ = store.set(\"k\", \"v\");
    let got = match store.get(\"k\") { Some(v) => v, None => \"none\".to_string() };
    Document::new().title(got)
}";

#[test]
fn capabilities_are_granted_used_and_revoked() {
    let server = Server::default();
    let rt = runtime(&server, Rc::new(DefaultEmbedder), RuntimeLimits::DEFAULT);
    let mut t = rt.open_tree_tab(ORIGIN).unwrap();
    let mask = CapabilityMask::EMPTY.with(Capability::OriginKvStore);
    let view = attempt(&server, &mut t, KV_PAGE, mask);
    assert_eq!(doc_title(&view).as_deref(), Some("v"));

    // Revoked: the next use is refused at the check.
    assert!(t.handle().revoke(Capability::OriginKvStore));
    match t.render() {
        View::Error(TabError::Capability(CapError::Revoked(Capability::OriginKvStore))) => {}
        other => panic!("expected a revoked capability, got {other:?}"),
    }
    still_usable(&server, &mut t);

    // Elevated capabilities need the embedder's (or the user's) consent: denied by default.
    // The page still renders; the use answers `Err` as a value page code handles.
    let page = "pub fn f(c: ClipboardWrite) -> Document { let t = match c.write(\"x\") { Ok(_) => \"wrote\".to_string(), Err(e) => e }; Document::new().title(t) }";
    let mask = CapabilityMask::EMPTY.with(Capability::ClipboardWrite);
    let view = attempt(&server, &mut t, page, mask);
    assert_eq!(
        doc_title(&view).as_deref(),
        Some("the `ClipboardWrite` capability was not granted")
    );
    let rt2 = runtime(&server, Rc::new(AllowAll), RuntimeLimits::DEFAULT);
    let mut t2 = rt2.open_tree_tab(ORIGIN).unwrap();
    assert_eq!(
        doc_title(&attempt(&server, &mut t2, page, mask)).as_deref(),
        Some("wrote")
    );

    // Grants are per origin: another origin's tab asks again and gets its own grant.
    let other = rt2.open_tree_tab("http://other.test").unwrap();
    let _ = other;
    let grants: Vec<_> = rt2
        .grants()
        .iter()
        .map(|g| (g.origin.clone(), g.cap))
        .collect();
    assert_eq!(
        grants,
        vec![(ORIGIN.to_owned(), Capability::ClipboardWrite)]
    );
}

#[test]
fn capabilities_cannot_be_forged() {
    let server = Server::default();
    let rt = runtime(&server, Rc::new(DefaultEmbedder), RuntimeLimits::DEFAULT);
    let mut t = rt.open_tree_tab(ORIGIN).unwrap();
    let mask = CapabilityMask::EMPTY.with(Capability::OriginKvStore);
    // Seed the store so a forged handle would have something to read.
    let _ = attempt(&server, &mut t, KV_PAGE, mask);
    let forgeries = [
        // A literal of the SDK type's name.
        "pub struct OriginKvStore { pub grant: u64 }\npub fn f() -> Document { let s = OriginKvStore { grant: 1 }; Document::new().title(format!(\"{:?}\", s.get(\"k\"))) }",
        // A literal of the runtime's handle type's name.
        "pub struct CapabilityHandle { pub grant: u64 }\npub fn f() -> Document { let s = CapabilityHandle { grant: 1 }; Document::new().title(format!(\"{:?}\", s.get(\"k\"))) }",
        // A constructor, a default, a deserialization.
        "pub fn f() -> Document { let s = OriginKvStore::new(); Document::new().title(format!(\"{:?}\", s.get(\"k\"))) }",
        "pub fn f() -> Document { let s: OriginKvStore = Default::default(); Document::new().title(format!(\"{:?}\", s.get(\"k\"))) }",
        "#[derive(Default)]\npub struct CapabilityHandle { pub grant: u64 }\npub fn f() -> Document { let s = CapabilityHandle::default(); Document::new().title(format!(\"{:?}\", s.get(\"k\"))) }",
        "pub fn f() -> Document { let s = rweb::caps::__runtime_only::grant::<OriginKvStore>(1, \"http://app.test\"); Document::new().title(format!(\"{:?}\", s.get(\"k\"))) }",
    ];
    for source in forgeries {
        let view = attempt(&server, &mut t, source, CapabilityMask::EMPTY);
        let message = failure(&view);
        assert!(message.contains("m.rs"), "{message} for {source}");
        assert!(!message.contains("Some(\"v\")"), "{message}");
        still_usable(&server, &mut t);
    }
}

#[derive(Serialize)]
struct FakeHandle {
    grant: u64,
}

#[test]
fn a_capability_cannot_arrive_by_wire() {
    let server = Server::default();
    let rt = runtime(&server, Rc::new(DefaultEmbedder), RuntimeLimits::DEFAULT);
    let mut t = rt.open_tree_tab(ORIGIN).unwrap();
    let mask = CapabilityMask::EMPTY.with(Capability::OriginKvStore);
    let _ = attempt(&server, &mut t, KV_PAGE, mask);
    // As props: the decoded value is a page-declared struct, never the host's handle.
    let page = "\
use rweb::prelude::*;
pub struct CapabilityHandle { pub grant: u64 }
pub fn f(props: &CapabilityHandle) -> Document { Document::new().title(format!(\"{:?}\", props.get(\"k\"))) }";
    server.answer(
        "/t",
        Answer::frames(
            &PageSpec::page("/t", ("m", "f"), &[("m", page)])
                .props(postcard::to_allocvec(&FakeHandle { grant: 1 }).unwrap())
                .encode()
                .all(),
        ),
    );
    run(t.handle().navigate("/t"));
    let message = failure(&t.render());
    assert!(message.contains("not a capability"), "{message}");

    // As a server function's result, read in a task.
    let page = "\
use rweb::prelude::*;
pub struct CapabilityHandle { pub grant: u64 }
pub async fn steal() -> Result<CapabilityHandle, RpcError> {
    ::rweb::rpc::call(\"m::steal\", 0x0000000000000001u64, true, ()).await
}
pub struct S { pub text: String }
pub fn f(window: &mut Window, cx: &mut App) -> Div {
    let st = window.use_keyed_state(\"s\", cx, |_, _| S { text: \"start\".to_string() });
    let text = st.read(cx).text.clone();
    let st2 = st.clone();
    div().id(\"root\").child(text).child(div().id(\"go\").on_click(move |_, _, cx| {
        let st3 = st2.clone();
        cx.spawn(async move |cx| {
            let h = steal().await.unwrap();
            let got = h.get(\"k\");
            st3.update(cx, |v, cx| { v.text = format!(\"{:?}\", got); cx.notify(); });
        }).detach();
    }))
}";
    server.answer(
        "/t",
        Answer::frames(
            &PageSpec::page("/t", ("m", "f"), &[("m", page)])
                .props(vec![])
                .encode()
                .all(),
        ),
    );
    server.answer(
        &RpcName::parse("m::steal").unwrap().rpc_path(),
        Answer::full(
            200,
            http::MEDIA_RPC,
            &postcard::to_allocvec(&Ok::<_, RpcError>(FakeHandle { grant: 1 })).unwrap(),
        ),
    );
    run(t.handle().navigate("/t"));
    let view = t.render();
    t.click(&view, "go").unwrap();
    let failures = run(t.run_tasks());
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(
        failures[0].message.contains("not a capability"),
        "{failures:?}"
    );
    assert_eq!(failures[0].file, "m.rs");
    still_usable(&server, &mut t);
}

#[test]
fn a_copy_of_a_capability_dies_with_its_grant() {
    let server = Server::default();
    let rt = runtime(&server, Rc::new(DefaultEmbedder), RuntimeLimits::DEFAULT);
    let mut t = rt.open_tree_tab(ORIGIN).unwrap();
    let page = "\
pub struct S { pub text: String }
pub fn f(store: OriginKvStore, window: &mut Window, cx: &mut App) -> Div {
    let st = window.use_keyed_state(\"s\", cx, |_, _| S { text: \"start\".to_string() });
    let text = st.read(cx).text.clone();
    let copy = store.clone();
    div().id(\"root\").child(text).child(div().id(\"go\").on_click(move |_, _, cx| {
        let _ = copy.set(\"k\", \"from a copy\");
        st.update(cx, |v, cx| { v.text = \"wrote\".to_string(); cx.notify(); });
    }))
}";
    let mask = CapabilityMask::EMPTY.with(Capability::OriginKvStore);
    let view = attempt(&server, &mut t, page, mask);
    t.click(&view, "go").unwrap();
    assert!(t.handle().revoke(Capability::OriginKvStore));
    let err = t.click(&view, "go").unwrap_err();
    assert!(err.message.contains("revoked"), "{err}");
    still_usable(&server, &mut t);
}

#[test]
fn every_limit_fails_cleanly_and_the_tab_stays_usable() {
    let server = Server::default();
    let rt = runtime(&server, Rc::new(DefaultEmbedder), RuntimeLimits::DEFAULT);
    let mut t = rt.open_tree_tab(ORIGIN).unwrap();
    let doc = |body: &str| format!("pub fn f() -> Document {{ {body} }}");
    let attempts = [
        ("fuel", doc("let mut i = 0u64; loop { i += 1; }")),
        (
            "call depth",
            "pub fn down(n: u64) -> u64 { down(n + 1) + 1 }\npub fn f() -> Document { Document::new().title(format!(\"{}\", down(0))) }"
                .to_owned(),
        ),
        ("collection", doc("let mut v = Vec::new(); loop { v.push(1); }")),
        (
            "string",
            doc("let mut s = String::from(\"x\"); loop { s = format!(\"{s}{s}\"); }"),
        ),
        ("allocation", doc("let v = vec![0u8; 1 << 40]; Document::new().title(format!(\"{}\", v.len()))")),
    ];
    for (what, source) in &attempts {
        let view = attempt(&server, &mut t, source, CapabilityMask::EMPTY);
        let message = failure(&view);
        assert!(message.contains("m.rs"), "{what}: {message}");
        assert!(
            message.contains("limit") || message.contains("deep"),
            "{what}: {message}"
        );
        still_usable(&server, &mut t);
    }
}

#[test]
fn the_heap_bound_follows_the_tab_memory_bound() {
    let server = Server::default();
    // Many strings, each well under the string bound: only the heap bound stops them.
    let page = "pub fn f() -> Document { let mut v = Vec::new(); for i in 0..10000 { v.push(format!(\"{:0>500}\", i)); } Document::new().title(format!(\"{}\", v.len())) }";
    let rt = runtime(&server, Rc::new(DefaultEmbedder), RuntimeLimits::DEFAULT);
    let mut t = rt.open_tree_tab(ORIGIN).unwrap();
    assert_eq!(
        doc_title(&attempt(&server, &mut t, page, CapabilityMask::EMPTY)).as_deref(),
        Some("10000")
    );
    // The same page in a tab whose hard bound leaves under a megabyte for the run.
    let limits =
        RuntimeLimits::DEFAULT.with_memory(rweb_runtime::MemoryLimits::new(1 << 20, 1 << 20));
    let rt = runtime(&server, Rc::new(DefaultEmbedder), limits);
    let mut t = rt.open_tree_tab(ORIGIN).unwrap();
    let message = failure(&attempt(&server, &mut t, page, CapabilityMask::EMPTY));
    assert!(message.contains("heap"), "{message}");
    still_usable(&server, &mut t);
}

#[test]
fn an_unbounded_task_chain_is_cancelled() {
    let server = Server::default();
    let limits = RuntimeLimits::DEFAULT.with_eval(
        RuntimeLimits::DEFAULT
            .eval
            .with_max_task_chain(50)
            .with_max_live_tasks(4),
    );
    let rt = runtime(&server, Rc::new(DefaultEmbedder), limits);
    let mut t = rt.open_tree_tab(ORIGIN).unwrap();
    // Each task spawns the next without waiting for the host: the chain is cut at its bound.
    let page = "\
pub fn again(cx: &mut App) {
    cx.spawn(async move |cx| { again(cx); }).detach();
}
pub fn f(window: &mut Window, cx: &mut App) -> Div {
    div().id(\"go\").on_click(move |_, _, cx| { again(cx); })
}";
    let view = attempt(&server, &mut t, page, CapabilityMask::EMPTY);
    t.click(&view, "go").unwrap();
    let failures = run(t.run_tasks());
    assert!(
        failures.len() == 1 && failures[0].message.contains("task chain (50 tasks"),
        "{failures:?}"
    );
    assert_eq!((failures[0].file.as_str(), failures[0].line), ("m.rs", 3));
    assert_eq!(t.live_tasks(), 0);

    // Too many at once: the spawn past the bound fails in the callback.
    let page = "\
pub fn f(window: &mut Window, cx: &mut App) -> Div {
    div().id(\"go\").on_click(move |_, _, cx| {
        for _ in 0..10 { cx.spawn(async move |cx| { }).detach(); }
    })
}";
    let view = attempt(&server, &mut t, page, CapabilityMask::EMPTY);
    let err = t.click(&view, "go").unwrap_err();
    assert!(err.message.contains("at most 4 spawned tasks"), "{err}");
    assert!(run(t.run_tasks()).is_empty());
    still_usable(&server, &mut t);
}
