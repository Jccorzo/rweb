//! What a tab does with an interactive page: holds the guest module's announcement, first
//! frame and input for the embedder that runs the guest, counting them in the tab's memory;
//! or fails with why the page cannot run (no module offered, no engine to run it, a stream
//! that ends before the input or is of another protocol major). And what it does with a cache directory an older version of the runtime filled.

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};

use rweb_protocol::frame::VersionSkew;
use rweb_runtime::cache::{MAX_SWEPT, OLD_LAYOUT, partition_name};
use rweb_runtime::guest::{GuestEngine, StopReason, VerifiedModule};
use rweb_runtime::tab::{NoGuest, TabError, TabState, View};
use rweb_runtime::transport::LocalFuture;
use rweb_runtime::{DefaultEmbedder, MemoryLimits, Runtime, RuntimeLimits, TabHandle};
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

/// A runtime with `limits`, and a guest engine when `engine`.
fn runtime_with(server: &Server, engine: bool, limits: RuntimeLimits) -> Runtime {
    let rt = Runtime::new(Rc::new(server.clone()), Rc::new(DefaultEmbedder), limits);
    if engine {
        rt.with_guest_engine(Rc::new(NoEngine))
    } else {
        rt
    }
}

fn runtime(server: &Server, engine: bool) -> Runtime {
    runtime_with(server, engine, RuntimeLimits::DEFAULT)
}

/// Loads `/about/ada`, answered with `stream`, in a new tab of `rt`.
fn load(server: &Server, rt: &Runtime, stream: Vec<u8>) -> TabHandle {
    server.answer("/about/ada", Answer::frames(&stream));
    let t = rt.open_tab(ORIGIN).unwrap();
    run(t.navigate("/about/ada"));
    t
}

fn failed_with(t: &TabHandle) -> NoGuest {
    match t.borrow().state() {
        TabState::Failed {
            error: TabError::NoGuest(why),
            ..
        } => why.clone(),
        other => panic!("not a page that cannot run: {other:?}"),
    }
}

#[test]
fn a_page_with_a_module_is_held_with_its_input_and_route_values() {
    let server = Server::default();
    let rt = runtime(&server, true);
    let t = load(
        &server,
        &rt,
        GuestSpec::page("/about/{name}").encode().all(),
    );
    {
        let tab = t.borrow();
        let TabState::Held { held, .. } = tab.state() else {
            panic!("not held: {:?}", tab.state())
        };
        assert_eq!(held.input(), Some(&b"input"[..]));
        assert_eq!(held.module().unwrap().module, MODULE);
        assert_eq!(held.path, "/about/ada");
        assert_eq!(held.route, [("name".to_owned(), "ada".to_owned())]);
    }
    // One request, the page's.
    assert_eq!(server.requests.borrow().len(), 1);
    // Its history entry keeps no page: going back to it loads it again.
    let tab = t.borrow();
    let (history, cursor) = tab.history();
    assert_eq!(cursor, Some(0));
    assert_eq!(history[0].path, "/about/ada");
    assert_eq!(history[0].page, None);
}

/// What the user left for a held page is not what is left when the held page is left in turn.
#[test]
fn a_page_before_the_held_one_does_not_come_back_for_the_next_load() {
    let server = Server::default();
    let rt = runtime(&server, true);
    let before = rweb::doc::Document::new().title("Before");
    let before = data_page("/before", &rweb::data::PageData::Document(before));
    server.answer("/before", Answer::frames(&before));
    let t = rt.open_tab(ORIGIN).unwrap();
    run(t.navigate("/before"));
    let hold = || {
        let page = GuestSpec::page("/held").encode().all();
        server.answer("/held", Answer::frames(&page));
        run(t.navigate("/held"));
        assert_eq!(t.state_name(), "held");
    };
    hold();
    let (slow, _pipe) = Answer::fed();
    server.answer("/slow", slow);
    let mut nav = Box::pin(t.navigate("/slow"));
    assert!(poll_once(&mut nav).is_none());
    assert!(matches!(t.view(), View::Blank), "{:?}", t.view());
    t.cancel();
    assert_eq!(t.state_name(), "idle");
    // It is where the user left it: in the history.
    let requests = server.requests.borrow().len();
    assert!(run(t.back()));
    assert!(matches!(t.view(), View::Page { banner: None, .. }));
    assert_eq!(server.requests.borrow().len(), requests);
    // Nor does a load that fails show it as if it were the last good version of the held page.
    hold();
    server.answer("/down", Answer::full(500, "text/plain", b"down"));
    run(t.navigate("/down"));
    assert!(matches!(t.view(), View::Error(_)), "{:?}", t.view());
}

#[test]
fn a_page_with_no_module_fails_as_not_offered() {
    let server = Server::default();
    let rt = runtime(&server, true);
    let t = load(
        &server,
        &rt,
        GuestSpec::page("/about/{name}")
            .without_module()
            .without_input()
            .encode()
            .all(),
    );
    assert_eq!(failed_with(&t), NoGuest::NotOffered);
    assert_eq!(server.requests.borrow().len(), 1);
    let text = TabError::NoGuest(NoGuest::NotOffered).to_string();
    assert!(text.contains("offered no module"), "{text}");
}

#[test]
fn a_stream_that_ends_before_the_module_s_input_fails_to_load() {
    let server = Server::default();
    let rt = runtime(&server, true);
    let t = load(
        &server,
        &rt,
        GuestSpec::page("/about/{name}")
            .without_input()
            .encode()
            .all(),
    );
    let tab = t.borrow();
    let TabState::Failed {
        error: TabError::Load { error, .. },
        ..
    } = tab.state()
    else {
        panic!("{:?}", tab.state())
    };
    assert!(error.to_string().contains("stream ended"), "{error}");
    // What its stream announced stays known after the load failed, for an embedder to end.
    assert!(tab.announced_module().is_none());
    assert!(tab.last_announced().is_some());
}

#[test]
fn a_stream_of_another_major_fails_saying_which_side_is_out_of_date() {
    for (major, skew) in [
        (1, VersionSkew::SiteOutOfDate),
        (3, VersionSkew::ClientOutOfDate),
    ] {
        let server = Server::default();
        let rt = runtime(&server, true);
        let mut stream = GuestSpec::page("/about/{name}")
            .frame(b"not a batch")
            .encode()
            .all();
        stream[4] = major;
        let t = load(&server, &rt, stream);
        let tab = t.borrow();
        assert!(
            matches!(
                tab.state(),
                TabState::Failed { error: TabError::Version(s), .. } if *s == skew
            ),
            "major {major}: {:?}",
            tab.state()
        );
        // Nothing of the page was shown: no module announced, no first frame, only the error.
        assert!(tab.announced_module().is_none() && tab.first_frame().is_none());
        assert!(tab.last_announced().is_none());
        assert!(
            matches!(tab.view(), View::Error(TabError::Version(s)) if s == skew),
            "major {major}"
        );
        assert!(TabError::Version(skew).to_string().contains("out of date"));
    }
}

#[test]
fn a_module_with_no_engine_to_run_it_fails_as_no_engine() {
    let server = Server::default();
    let rt = runtime(&server, false);
    let t = load(
        &server,
        &rt,
        GuestSpec::page("/about/{name}").encode().all(),
    );
    assert_eq!(failed_with(&t), NoGuest::NoEngine);
    assert_eq!(server.requests.borrow().len(), 1);
}

#[test]
fn a_server_failure_after_the_header_is_the_server_s_error() {
    let server = Server::default();
    let rt = runtime(&server, true);
    let t = load(
        &server,
        &rt,
        GuestSpec::page("/about/{name}")
            .error(503, "down for a moment")
            .encode()
            .all(),
    );
    match t.borrow().state() {
        TabState::Failed {
            error:
                TabError::Server {
                    path,
                    status,
                    message,
                },
            ..
        } => assert_eq!(
            (path.as_str(), *status, message.as_str()),
            ("/about/ada", 503, "down for a moment")
        ),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_held_page_s_input_and_frame_count_in_the_tab_s_memory_and_a_hard_bound_fails_it() {
    let frame = vec![1u8; 3000];
    let input = vec![2u8; 5000];
    let stream = || {
        let mut spec = GuestSpec::page("/about/{name}").frame(&frame);
        spec.input = Some(input.clone());
        spec.encode().all()
    };
    let server = Server::default();
    let rt = runtime(&server, true);
    let t = load(&server, &rt, stream());
    assert_eq!(t.state_name(), "held");
    let used = t.borrow().memory();
    assert_eq!(used.page, frame.len() + input.len(), "{used:?}");
    assert_eq!((used.history, used.ahead), (0, 0));

    // Under a hard bound smaller than the page: the tab fails it, with the numbers.
    let limits = RuntimeLimits::DEFAULT.with_memory(MemoryLimits::new(1000, 4000));
    let server = Server::default();
    let rt = runtime_with(&server, true, limits);
    let t = load(&server, &rt, stream());
    match t.borrow().state() {
        TabState::Failed {
            error: TabError::OutOfMemory { used, limit },
            last_good: None,
        } => assert_eq!((*used, *limit), (frame.len() + input.len(), 4000)),
        other => panic!("{other:?}"),
    }
    assert_eq!(t.borrow().memory().page, 0);
}

/// A directory of its own under the system's temporary directory, removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "rweb-held-{name}-{}-{}",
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

/// Writes an item file of the older layout under `root` for `origin`, named by `seed`.
fn old_item(root: &Path, origin: &str, seed: u32) -> PathBuf {
    let name: String = blake3::hash(&seed.to_le_bytes()).to_hex().to_string();
    let dir = root
        .join(OLD_LAYOUT)
        .join(partition_name(origin))
        .join(&name[..2]);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(&name);
    fs::write(&path, b"pub fn page() {}").unwrap();
    path
}

/// Every file under `dir`, relative to it.
fn files_under(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                todo.push(p);
            } else {
                out.push(p.strip_prefix(dir).unwrap().to_string_lossy().into_owned());
            }
        }
    }
    out.sort();
    out
}

#[test]
fn an_older_runtime_s_files_in_the_cache_directory_are_removed_and_nothing_else() {
    let dir = TempDir::new("old");
    let a = old_item(dir.path(), ORIGIN, 1);
    let b = old_item(dir.path(), "http://other.test", 2);
    let sub = a.parent().unwrap().to_path_buf();
    fs::write(sub.join(".tmp-1-0"), b"half").unwrap();
    // Not the older layout's: kept, with the directories that hold it.
    let other = sub.join("notes.txt");
    fs::write(&other, b"mine").unwrap();
    fs::write(dir.path().join("elsewhere"), b"kept").unwrap();

    let server = Server::default();
    let rt = runtime(&server, true).with_cache_dir(dir.path());
    assert!(!a.exists() && !b.exists());
    assert!(!sub.join(".tmp-1-0").exists());
    assert!(other.exists());
    assert!(!b.parent().unwrap().exists(), "an emptied directory goes");
    assert!(
        dir.path().join("elsewhere").exists(),
        "{:?}",
        files_under(dir.path())
    );
    // The runtime works over the directory, and writes nothing to the older layout.
    let t = load(
        &server,
        &rt,
        GuestSpec::page("/about/{name}").encode().all(),
    );
    assert_eq!(t.state_name(), "held");
    let left: Vec<String> = files_under(&dir.path().join(OLD_LAYOUT));
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(left[0].ends_with("notes.txt"), "{left:?}");
}

#[test]
fn a_large_older_tree_is_swept_over_several_starts() {
    let dir = TempDir::new("large");
    let count = MAX_SWEPT as u32 + 50;
    for seed in 0..count {
        old_item(dir.path(), ORIGIN, seed);
    }
    let server = Server::default();
    let mut starts = 0;
    while dir.path().join(OLD_LAYOUT).exists() {
        drop(runtime(&server, true).with_cache_dir(dir.path()));
        starts += 1;
        assert!(starts <= 3, "{:?}", files_under(dir.path()).len());
    }
    assert!(starts >= 2, "one sweep looks at no more than its bound");
    assert!(
        files_under(dir.path())
            .iter()
            .all(|f| !f.starts_with(OLD_LAYOUT))
    );
}
