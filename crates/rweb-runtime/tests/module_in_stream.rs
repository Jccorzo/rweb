//! A guest page's module in the page's own stream, as the runtime has it: the modules a page
//! request lists, the bytes a held page's stream carries after its input (handed out once,
//! for the navigation that brought them only, and ended when the stream ends without them),
//! and the checks they pass before they are held.

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use rweb_protocol::frame::Compressed;
use rweb_protocol::http::{HEADER_GUESTS, HeldGuests};
use rweb_protocol::payload::{GuestBytes, GuestModule};
use rweb_runtime::guest::{
    GuestEngine, ModuleFetchError, ModuleFrom, ModuleHash, StopReason, VerifiedModule,
};
use rweb_runtime::tab::TabState;
use rweb_runtime::transport::{LocalFuture, TransferKind, TransferStats};
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits, TabHandle};
use support::*;

/// An engine that is never asked for anything: the runtime tab only holds pages for it.
struct NoEngine;

impl GuestEngine for NoEngine {
    fn compile(
        &self,
        _: VerifiedModule,
    ) -> LocalFuture<Result<Rc<dyn rweb_runtime::guest::GuestModule>, StopReason>> {
        unreachable!("the tab never compiles a module")
    }
}

fn runtime(server: &Server, guests: bool) -> Runtime {
    let rt = Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    );
    if guests {
        rt.with_guest_engine(Rc::new(NoEngine))
    } else {
        rt
    }
}

/// Some module bytes (the tab never reads them; the runtime checks them against their hash).
fn module_bytes(seed: u8) -> Vec<u8> {
    (0..300u32)
        .map(|i| seed.wrapping_add((i % 7) as u8))
        .collect()
}

fn compressed(bytes: &[u8]) -> Compressed {
    compress(bytes)
}

/// A guest page's stream for module `bytes`, in three chunks: the announcement (saying the
/// bytes follow when `follow`) and header; the input; and, when the bytes follow, the
/// `GUEST_BYTES_ZSTD` frame with the stream's end.
fn guest_stream(bytes: &[u8], follow: bool) -> [Vec<u8>; 3] {
    let spec = GuestSpec::page("/about/{name}");
    let spec = if follow {
        spec.streamed(bytes)
    } else {
        spec.module(GuestModule {
            module: ModuleHash::of(bytes).0,
            size: bytes.len() as u32,
            contract: rweb_view::guest::CONTRACT,
            level: rweb_view::vocab::LEVEL,
            bytes: GuestBytes::Address,
        })
    };
    let parts = spec.encode();
    let rest = [&parts.frame[..], &parts.input].concat();
    if follow {
        [parts.head, rest, parts.tail]
    } else {
        [parts.head, [rest, parts.tail].concat(), Vec::new()]
    }
}

fn is_held(t: &TabHandle) -> bool {
    matches!(t.borrow().state(), TabState::Held { .. })
}

/// The `X-Rweb-Guests` values of the page requests to `path`, in order (`None`: no header).
fn listed(server: &Server, path: &str) -> Vec<Option<String>> {
    let url = format!("{ORIGIN}{path}");
    server
        .requests
        .borrow()
        .iter()
        .filter(|r| r.url == url)
        .map(|r| r.header(HEADER_GUESTS).map(str::to_owned))
        .collect()
}

fn header_of(modules: &[&[u8]]) -> String {
    let mut held = HeldGuests::new();
    for m in modules {
        held.push(&ModuleHash::of(m).0);
    }
    held.to_header()
}

#[test]
fn a_held_page_s_module_bytes_arrive_after_its_input_and_are_handed_out_once() {
    let module = module_bytes(1);
    let hash = ModuleHash::of(&module);
    let server = Server::default();
    let (answer, pipe) = Answer::fed();
    server.answer("/about/ada", answer);
    let rt = runtime(&server, true);
    let t = rt.open_tab(ORIGIN).unwrap();
    let h = t.clone();
    let mut nav = Box::pin(t.navigate("/about/ada"));
    let h2 = h.clone();
    let mut bytes = Box::pin(async move { h2.streamed_module(&hash.0).await });
    assert!(poll_once(&mut nav).is_none());

    let [head, rest, last] = guest_stream(&module, true);
    pipe.push(&head);
    assert!(poll_once(&mut nav).is_none());
    assert!(
        poll_once(&mut bytes).is_none(),
        "announced: they are expected"
    );
    pipe.push(&rest);
    // Held at the input, and still reading: the bytes come after it.
    assert!(poll_once(&mut nav).is_none());
    assert!(is_held(&t));
    assert!(poll_once(&mut bytes).is_none());
    // The held page's module is the one announced, for an embedder that comes late to it.
    assert_eq!(run(h.announced_module()).map(|g| g.module), Some(hash.0));

    pipe.push(&last);
    pipe.close();
    assert!(poll_once(&mut nav).is_some());
    let got = poll_once(&mut bytes).unwrap().expect("the bytes");
    assert_eq!(got, compressed(&module));
    assert!(is_held(&t), "the held page is as it was");
    assert_eq!(run(h.streamed_module(&hash.0)), None, "handed out once");

    // The runtime checks them and holds the module, as a fetched one.
    let stats = &h.context().stats;
    let verified = rt
        .accept_streamed_module(ORIGIN, hash, module.len(), &got, stats)
        .unwrap();
    assert_eq!(&verified.bytes()[..], &module[..]);
    let (again, from) = rt
        .kept_guest_module(ORIGIN, hash, module.len(), stats)
        .unwrap();
    assert_eq!((again.hash(), from), (hash, ModuleFrom::Memory));
    let logged: Vec<String> = stats
        .log()
        .into_iter()
        .filter_map(|e| match e.kind {
            TransferKind::Module { from, bytes } => Some(format!("module {} {bytes}", from.name())),
            TransferKind::Frame {
                kind: "guest bytes",
                ..
            } => Some("frame guest bytes".to_owned()),
            _ => None,
        })
        .collect();
    let len = module.len();
    assert_eq!(
        logged,
        [
            "frame guest bytes".to_owned(),
            format!("module in the stream {len}"),
            format!("module from memory {len}"),
        ]
    );
    // No request but the page's.
    assert_eq!(server.requests.borrow().len(), 1);
}

#[test]
fn bytes_whoever_waited_for_them_does_not_need_any_more_are_not_kept() {
    let module = module_bytes(8);
    let hash = ModuleHash::of(&module).0;
    // Whether they were waited for (else the module was there before), and arrived.
    for (polled, arrived) in [(true, false), (true, true), (false, false), (false, true)] {
        let server = Server::default();
        let (answer, pipe) = Answer::fed();
        server.answer("/about/ada", answer);
        let rt = runtime(&server, true);
        let t = rt.open_tab(ORIGIN).unwrap();
        let h = t.clone();
        let mut nav = Box::pin(t.navigate("/about/ada"));
        let [head, rest, last] = guest_stream(&module, true);
        pipe.push(&head);
        pipe.push(&rest);
        assert!(poll_once(&mut nav).is_none());
        let mut bytes = Box::pin(h.streamed_module(&hash));
        assert!(!polled || poll_once(&mut bytes).is_none());
        if !arrived {
            drop(bytes);
            pipe.push(&last);
            pipe.close();
            assert!(poll_once(&mut nav).is_some());
        } else {
            pipe.push(&last);
            pipe.close();
            assert!(poll_once(&mut nav).is_some());
            drop(bytes);
        }
        assert!(is_held(&t), "the page is as it was");
        assert_eq!(
            run(h.streamed_module(&hash)),
            None,
            "polled: {polled}, arrived: {arrived}"
        );
    }
}

#[test]
fn an_older_wait_that_is_dropped_declines_nothing_of_a_newer_navigation() {
    let (older, newer) = (module_bytes(4), module_bytes(5));
    let server = Server::default();
    let (slow, slow_pipe) = Answer::fed();
    let (fast, fast_pipe) = Answer::fed();
    server.answer("/about/ada", slow);
    server.answer("/about/bo", fast);
    let rt = runtime(&server, true);
    let h = rt.open_tab(ORIGIN).unwrap();
    let (h1, h2) = (h.clone(), h.clone());
    let mut first = Box::pin(async move { h1.navigate("/about/ada").await });
    assert!(poll_once(&mut first).is_none());
    let [head, rest, _] = guest_stream(&older, true);
    slow_pipe.push(&head);
    slow_pipe.push(&rest);
    assert!(poll_once(&mut first).is_none());
    let older_hash = ModuleHash::of(&older).0;
    let mut first_bytes = Box::pin(h.streamed_module(&older_hash));
    assert!(poll_once(&mut first_bytes).is_none());
    // A newer navigation, whose stream says that its module's bytes follow.
    let mut second = Box::pin(async move { h2.navigate("/about/bo").await });
    assert!(poll_once(&mut second).is_none());
    let [head, rest, last] = guest_stream(&newer, true);
    fast_pipe.push(&head);
    fast_pipe.push(&rest);
    assert!(poll_once(&mut second).is_none());
    // Whoever waited for the older one's goes only now.
    drop(first_bytes);
    fast_pipe.push(&last);
    fast_pipe.close();
    assert!(poll_once(&mut second).is_some());
    assert_eq!(
        run(h.streamed_module(&ModuleHash::of(&newer).0)),
        Some(compressed(&newer))
    );
}

#[test]
fn a_stream_that_ends_without_the_promised_bytes_resolves_none_and_the_page_stays_held() {
    let module = module_bytes(2);
    let hash = ModuleHash::of(&module);
    for cut in [false, true] {
        let server = Server::default();
        let [head, rest, last] = guest_stream(&module, true);
        let mut body = [head, rest].concat();
        if cut {
            // Cut inside the bytes frame: a truncated stream.
            body.extend_from_slice(&last[..last.len() / 2]);
        }
        let (answer, pipe) = Answer::fed();
        server.answer("/about/ada", answer);
        let rt = runtime(&server, true);
        let t = rt.open_tab(ORIGIN).unwrap();
        let h = t.clone();
        let mut nav = Box::pin(t.navigate("/about/ada"));
        pipe.push(&body);
        assert!(poll_once(&mut nav).is_none());
        assert!(is_held(&t));
        let h2 = h.clone();
        let mut bytes = Box::pin(async move { h2.streamed_module(&hash.0).await });
        assert!(poll_once(&mut bytes).is_none(), "they are expected");
        pipe.close();
        assert!(poll_once(&mut nav).is_some());
        assert_eq!(poll_once(&mut bytes), Some(None), "cut: {cut}");
        assert!(is_held(&t), "cut: {cut}");
        assert_eq!(run(h.streamed_module(&hash.0)), None);
    }
}

#[test]
fn bytes_the_announcement_did_not_promise_or_for_another_module_are_never_handed_out() {
    let module = module_bytes(3);
    let server = Server::default();
    let [head, rest, _] = guest_stream(&module, false);
    server.answer("/about/ada", Answer::frames(&[head, rest].concat()));
    let rt = runtime(&server, true);
    let t = rt.open_tab(ORIGIN).unwrap();
    run(t.navigate("/about/ada"));
    assert!(is_held(&t));
    assert_eq!(run(t.streamed_module(&ModuleHash::of(&module).0)), None);

    let server = Server::default();
    let [head, rest, last] = guest_stream(&module, true);
    server.answer("/about/ada", Answer::frames(&[head, rest, last].concat()));
    let rt = runtime(&server, true);
    let t = rt.open_tab(ORIGIN).unwrap();
    run(t.navigate("/about/ada"));
    assert_eq!(run(t.streamed_module(&[0; 32])), None, "another module");
    assert!(run(t.streamed_module(&ModuleHash::of(&module).0)).is_some());
}

#[test]
fn an_overtaken_navigation_s_bytes_land_nowhere_and_never_a_newer_one_s() {
    let (older, newer) = (module_bytes(4), module_bytes(5));
    let server = Server::default();
    let (slow, slow_pipe) = Answer::fed();
    let (fast, fast_pipe) = Answer::fed();
    server.answer("/about/ada", slow);
    server.answer("/about/bo", fast);
    let rt = runtime(&server, true);
    let t = rt.open_tab(ORIGIN).unwrap();
    let h = t.clone();
    let (h1, h2, h3) = (h.clone(), h.clone(), h.clone());
    let mut first = Box::pin(async move { h1.navigate("/about/ada").await });
    assert!(poll_once(&mut first).is_none());
    let [head, rest, last] = guest_stream(&older, true);
    slow_pipe.push(&head);
    slow_pipe.push(&rest);
    assert!(poll_once(&mut first).is_none());
    assert!(is_held(&t), "held, its bytes on their way");
    let older_hash = ModuleHash::of(&older).0;
    let mut first_bytes = Box::pin(async move { h2.streamed_module(&older_hash).await });
    assert!(poll_once(&mut first_bytes).is_none());

    // A newer navigation begins: the older one's waiter is not about it.
    let mut second = Box::pin(async move { h3.navigate("/about/bo").await });
    assert!(poll_once(&mut second).is_none());
    assert_eq!(poll_once(&mut first_bytes), Some(None));
    let [new_head, new_rest, new_last] = guest_stream(&newer, true);
    fast_pipe.push(&new_head);
    fast_pipe.push(&new_rest);
    assert!(poll_once(&mut second).is_none());

    // The older stream's bytes arrive late: they land nowhere.
    slow_pipe.push(&last);
    slow_pipe.close();
    assert!(poll_once(&mut first).is_some());
    assert_eq!(run(h.streamed_module(&older_hash)), None);
    let newer_hash = ModuleHash::of(&newer).0;
    let h4 = h.clone();
    let mut second_bytes = Box::pin(async move { h4.streamed_module(&newer_hash).await });
    assert!(
        poll_once(&mut second_bytes).is_none(),
        "the newer's are not in yet"
    );
    fast_pipe.push(&new_last);
    fast_pipe.close();
    assert!(poll_once(&mut second).is_some());
    assert_eq!(poll_once(&mut second_bytes), Some(Some(compressed(&newer))));
}

#[test]
fn closing_the_tab_ends_the_wait_for_the_bytes() {
    let module = module_bytes(6);
    let hash = ModuleHash::of(&module).0;
    let server = Server::default();
    let (answer, pipe) = Answer::fed();
    server.answer("/about/ada", answer);
    let rt = runtime(&server, true);
    let t = rt.open_tab(ORIGIN).unwrap();
    let h = t.clone();
    let mut nav = Box::pin(t.navigate("/about/ada"));
    let [head, rest, last] = guest_stream(&module, true);
    pipe.push(&head);
    pipe.push(&rest);
    assert!(poll_once(&mut nav).is_none());
    let h2 = h.clone();
    let mut bytes = Box::pin(async move { h2.streamed_module(&hash).await });
    assert!(poll_once(&mut bytes).is_none());
    h.close();
    assert_eq!(poll_once(&mut bytes), Some(None));
    pipe.push(&last);
    pipe.close();
    assert!(poll_once(&mut nav).is_some());
    assert_eq!(run(h.streamed_module(&hash)), None);
}

#[test]
fn a_page_request_lists_the_origin_s_modules_only_from_a_runtime_that_runs_guests() {
    let module = module_bytes(7);
    let hash = ModuleHash::of(&module);
    let server = Server::default();
    let [head, rest, _] = guest_stream(&module, false);
    let body = [head, rest].concat();
    for _ in 0..2 {
        server.answer("/about/ada", Answer::frames(&body));
    }
    let rt = runtime(&server, true);
    let t = rt.open_tab(ORIGIN).unwrap();
    run(t.navigate("/about/ada"));
    // Nothing held yet: an empty list, which asks for the bytes.
    assert_eq!(listed(&server, "/about/ada"), [Some(String::new())]);
    let stats = TransferStats::default();
    rt.accept_streamed_module(ORIGIN, hash, module.len(), &compressed(&module), &stats)
        .unwrap();
    run(t.navigate("/about/ada"));
    assert_eq!(
        listed(&server, "/about/ada"),
        [Some(String::new()), Some(header_of(&[&module]))]
    );
    // Another origin's tab lists none of this one's.
    let other = "http://other.test";
    server.answer_url(&format!("{other}/about/ada"), Answer::frames(&body));
    let o = rt.open_tab(other).unwrap();
    run(o.navigate("/about/ada"));
    let last = server.requests.borrow().last().cloned().unwrap();
    assert_eq!(last.header(HEADER_GUESTS), Some(""));

    // A runtime that runs no guests never sends the header.
    let server = Server::default();
    server.answer("/about/ada", Answer::frames(&body));
    let rt = runtime(&server, false);
    let t = rt.open_tab(ORIGIN).unwrap();
    run(t.navigate("/about/ada"));
    assert_eq!(listed(&server, "/about/ada"), [None]);
}

#[test]
fn streamed_bytes_pass_the_fetch_s_checks_or_are_refused_and_not_held() {
    let module = module_bytes(8);
    let hash = ModuleHash::of(&module);
    let size = module.len();
    let server = Server::default();
    let rt = runtime(&server, true);
    let stats = TransferStats::default();
    let refused = |c: &Compressed, size: usize, hash: ModuleHash| {
        rt.accept_streamed_module(ORIGIN, hash, size, c, &stats)
            .unwrap_err()
    };
    // Not the announced size: refused before decompressing.
    let mut wrong_size = compressed(&module);
    wrong_size.uncompressed_len += 1;
    assert!(matches!(
        refused(&wrong_size, size, hash),
        ModuleFetchError::Fetch(_)
    ));
    // Declares the size but decompresses to less, or more.
    let short = Compressed {
        uncompressed_len: size as u32,
        bytes: zstd::encode_all(&module[..size - 1], 3).unwrap(),
    };
    assert!(matches!(
        refused(&short, size, hash),
        ModuleFetchError::Fetch(_)
    ));
    let mut longer = module.clone();
    longer.push(0);
    let long = Compressed {
        uncompressed_len: size as u32,
        bytes: zstd::encode_all(&longer[..], 3).unwrap(),
    };
    assert!(matches!(
        refused(&long, size, hash),
        ModuleFetchError::Fetch(_)
    ));
    // Not zstd at all.
    let garbage = Compressed {
        uncompressed_len: size as u32,
        bytes: vec![0xAB; 40],
    };
    assert!(matches!(
        refused(&garbage, size, hash),
        ModuleFetchError::Fetch(_)
    ));
    // Bytes of another module.
    assert!(matches!(
        refused(&compressed(&module_bytes(9)), size, hash),
        ModuleFetchError::Verify(_)
    ));
    // Announced over the module limit: refused, nothing decompressed.
    let max = RuntimeLimits::DEFAULT.guest.max_module_bytes;
    assert!(matches!(
        refused(&compressed(&module), max + 1, hash),
        ModuleFetchError::TooLarge { .. }
    ));
    // None of them is held, or listed.
    assert!(rt.kept_guest_module(ORIGIN, hash, size, &stats).is_none());
    assert!(
        !stats
            .log()
            .iter()
            .any(|e| matches!(e.kind, TransferKind::Module { .. }))
    );
    // The right bytes are.
    rt.accept_streamed_module(ORIGIN, hash, size, &compressed(&module), &stats)
        .unwrap();
    assert!(rt.kept_guest_module(ORIGIN, hash, size, &stats).is_some());
}

/// A directory of its own under the system's temporary directory, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "rweb-module-in-stream-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_module_from_the_stream_is_on_disk_for_a_new_process_which_lists_it() {
    let dir = TempDir::new("disk");
    let module = module_bytes(10);
    let hash = ModuleHash::of(&module);
    let stats = TransferStats::default();
    {
        let server = Server::default();
        let rt = runtime(&server, true).with_cache_dir(dir.path());
        rt.accept_streamed_module(ORIGIN, hash, module.len(), &compressed(&module), &stats)
            .unwrap();
    }
    // A new runtime on the same directory: listed, and read back from disk.
    let server = Server::default();
    let [head, rest, _] = guest_stream(&module, false);
    server.answer("/about/ada", Answer::frames(&[head, rest].concat()));
    let rt = runtime(&server, true).with_cache_dir(dir.path());
    let t = rt.open_tab(ORIGIN).unwrap();
    run(t.navigate("/about/ada"));
    assert_eq!(listed(&server, "/about/ada"), [Some(header_of(&[&module]))]);
    let (found, from) = rt
        .kept_guest_module(ORIGIN, hash, module.len(), &stats)
        .unwrap();
    assert_eq!((found.hash(), from), (hash, ModuleFrom::Disk));
    // Then it is in memory too.
    let (_, from) = rt
        .kept_guest_module(ORIGIN, hash, module.len(), &stats)
        .unwrap();
    assert_eq!(from, ModuleFrom::Memory);
}
