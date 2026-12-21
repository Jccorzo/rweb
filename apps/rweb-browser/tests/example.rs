//! A browser tab without a window against the orders example's real server on a loopback
//! port, over the browser's network thread: typed addresses, document links, the interactive
//! page run as its guest module, and back; and every page of the example loaded with no code
//! asked for or held.

#[allow(dead_code)]
#[path = "../../../examples/orders/tests/support/mod.rs"]
mod support;

use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use rweb_browser::embedder::BrowserEmbedder;
use rweb_browser::net::ThreadedFetcher;
use rweb_browser::page::PageFrame;
use rweb_browser::tab::{BrowserTab, LoadState, Nav, PageView};
use rweb_runtime::RuntimeLimits;
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::native::NativeConfig;
use rweb_runtime::tab::PageOutput;

/// Drives `f` on this thread, parking between wakes. The deadline is a deadlock guard only.
fn block_on<F: Future>(f: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut f = std::pin::pin!(f);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        assert!(
            Instant::now() < deadline,
            "deadlock guard: the server never answered"
        );
        std::thread::park_timeout(Duration::from_secs(1));
    }
}

struct Served {
    _rt: tokio::runtime::Runtime,
    origin: String,
}

fn serve() -> Served {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let running = rt.block_on(support::Running::start(support::server()));
    Served {
        origin: running.origin(),
        _rt: rt,
    }
}

fn tab() -> BrowserTab {
    let fetcher = ThreadedFetcher::native(NativeConfig::default(), CookieJar::default()).unwrap();
    let runtime = rweb_browser::runtime(
        Rc::new(fetcher),
        Rc::new(BrowserEmbedder::new()),
        RuntimeLimits::DEFAULT,
        None,
    )
    .with_guest_engine(Rc::new(rweb_guest::WasmtimeEngine::new().unwrap()));
    BrowserTab::new(Rc::new(runtime))
}

/// Runs the navigation to its end, then the page's tasks (a guest's fetch, compile, start and
/// the calls it starts with), as the window does.
fn drive(tab: &mut BrowserTab, nav: Option<Nav>) {
    let nav = nav.expect("a navigation");
    let result = block_on(nav.future);
    assert!(tab.finished(nav.generation, result).taken());
    while tab.has_tasks() {
        let tasks = tab.tasks();
        let result = block_on(tasks.future);
        assert!(tab.tasks_done(tasks.tab, result).is_none());
    }
    let state = tab.load_state();
    assert!(matches!(state, LoadState::Ready { .. }), "{state:?}");
}

fn document_title(tab: &mut BrowserTab) -> String {
    match tab.render() {
        PageView::Page {
            output: PageOutput::Document(d),
            banner: None,
            ..
        } => d.title.unwrap_or_default(),
        other => panic!("not a clean document page: {other:?}"),
    }
}

fn element(tab: &mut BrowserTab) -> PageFrame {
    match tab.render() {
        PageView::Page {
            output: PageOutput::Element(root),
            banner: None,
            ..
        } => root,
        other => panic!("not a clean element page: {other:?}"),
    }
}

#[test]
fn browse_the_orders_example() {
    let served = serve();
    let mut tab = tab();
    let host = served.origin.trim_start_matches("http://").to_owned();

    // Typed without a scheme: a loopback host gets plain http.
    let nav = tab.submit(&format!("{host}/orders/1"));
    drive(&mut tab, nav);
    let title = document_title(&mut tab);
    assert!(title.contains("Order"), "{title}");
    assert_eq!(
        tab.address().unwrap().security(),
        rweb_browser::address::Security::LoopbackHttp
    );

    // The order links back to the list.
    let nav = tab.follow_link("/orders").ok();
    drive(&mut tab, nav);
    assert_eq!(tab.address().unwrap().path, "/orders");

    // The interactive actions page: its guest draws its buttons.
    let nav = tab.submit(&format!("{}/orders/1/actions", served.origin));
    drive(&mut tab, nav);
    let root = element(&mut tab);
    for id in ["status", "refresh", "cancel"] {
        assert!(root.find(id).is_some(), "{id} in {root:?}");
    }
    assert!(root.find("refresh").unwrap().clickable());
    let producer = rweb_browser::devtools::Snapshot::of(&tab).producer_line();
    assert!(
        producer
            .as_deref()
            .is_some_and(|p| p.contains("guest module")),
        "{producer:?}"
    );

    // Back to the list, then the handbook, the long document.
    let nav = tab.back();
    drive(&mut tab, nav);
    assert_eq!(tab.address().unwrap().path, "/orders");
    let nav = tab.submit(&format!("{}/handbook", served.origin));
    drive(&mut tab, nav);
    let PageView::Page {
        output: PageOutput::Document(doc),
        ..
    } = tab.render()
    else {
        panic!("the handbook is a document")
    };
    assert!(doc.blocks.len() > 100, "{} blocks", doc.blocks.len());

    // Devtools saw the requests and the frames.
    let snapshot = rweb_browser::devtools::Snapshot::of(&tab);
    let lines = snapshot.transfer_lines();
    assert!(lines.iter().any(|l| l.contains("/handbook")), "{lines:#?}");
    assert!(lines.iter().any(|l| l.contains(" props ")), "{lines:#?}");
    // The browser draws documents from data: the handbook came as its document.
    assert!(lines.iter().any(|l| l.contains(" document ")), "{lines:#?}");
    assert_eq!(
        snapshot.page.as_deref(),
        Some(format!("{}/handbook", served.origin).as_str())
    );
    assert_eq!(
        snapshot.producer_line().as_deref(),
        Some("page: drawn from the server's data (no code)")
    );
}

#[test]
fn no_page_of_the_example_asks_for_or_holds_code() {
    let served = serve();
    for path in [
        "/orders",
        "/orders/1",
        "/orders/1/actions",
        "/handbook",
        "/showroom",
    ] {
        let mut tab = tab();
        let nav = tab.submit(&format!("{}{path}", served.origin));
        drive(&mut tab, nav);
        let snapshot = rweb_browser::devtools::Snapshot::of(&tab);
        let lines = snapshot.transfer_lines();
        // Asked for: the page, and for the interactive page its module and its calls; never a
        // code item.
        assert!(
            !lines
                .iter()
                .any(|l| l.contains(rweb_protocol::http::SYMBOL_PATH_PREFIX)),
            "{path}: {lines:#?}"
        );
        // Received: a data page brings no code frame. The interactive page's stream still
        // carries its code bundle (the stream format puts it there for every client); the
        // browser reads past it and drops it unread.
        let code_frames = lines
            .iter()
            .filter(|l| l.contains("  code  ") || l.contains("  deferred code  "))
            .count();
        let expected = usize::from(path.ends_with("/actions"));
        assert_eq!(code_frames, expected, "{path}: {lines:#?}");
        // Held: no code, no code cache.
        let memory = tab.runtime_tab().unwrap().handle().borrow().memory();
        assert_eq!(memory.code + memory.cache, 0, "{path}: {memory:?}");
    }
}
