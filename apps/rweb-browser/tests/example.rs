//! A browser tab without a window against the orders example's real server on a loopback
//! port, over the browser's network thread: typed addresses, document links, interactive
//! pages and back.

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
    );
    BrowserTab::new(Rc::new(runtime))
}

fn drive(tab: &mut BrowserTab, nav: Option<Nav>) {
    let nav = nav.expect("a navigation");
    let result = block_on(nav.future);
    assert!(tab.finished(nav.generation, result).taken());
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

    // The interactive actions page draws its buttons.
    let nav = tab.submit(&format!("{}/orders/1/actions", served.origin));
    drive(&mut tab, nav);
    let root = element(&mut tab);
    for id in ["status", "refresh", "cancel"] {
        assert!(root.find(id).is_some(), "{id} in {root:?}");
    }
    assert!(root.find("refresh").unwrap().clickable());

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
    // The browser draws documents from data: the handbook came as its document, and no code
    // item came, was fetched or was looked up for it.
    assert!(lines.iter().any(|l| l.contains(" document ")), "{lines:#?}");
    assert_eq!(snapshot.cache.hits + snapshot.cache.misses(), 0);
    assert_eq!(
        snapshot.page.as_deref(),
        Some(format!("{}/handbook", served.origin).as_str())
    );
    assert!(snapshot.modules.is_empty());
    assert_eq!(
        snapshot.producer_line().as_deref(),
        Some("page: drawn from the server's data (no code)")
    );
}
