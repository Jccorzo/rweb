//! Pages driven by their server in a browser tab without a window, against the orders
//! example's real server on a loopback port, over the browser's network thread: the actions
//! page shown and clicked with no module asked for or compiled, the tab saying it waits while
//! an answer is on its way, an answer that comes after the user left landing nowhere, the
//! server told when the page goes, and a page its server no longer has loaded again once per
//! navigation, then left as it is, not interactive. Where a test needs an answer to be on its
//! way, it holds that answer at a gate on the network thread: nothing depends on how fast the
//! server is.

#[allow(dead_code)]
#[path = "../../../examples/orders/tests/support/mod.rs"]
mod support;

use std::future::Future;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use rweb::meta::Runs;
use rweb_browser::devtools::Snapshot;
use rweb_browser::embedder::BrowserEmbedder;
use rweb_browser::guest::GuestPhase;
use rweb_browser::net::ThreadedFetcher;
use rweb_browser::page::PageFrame;
use rweb_browser::tab::{BrowserTab, LoadState, Nav, PageOutput, PageView, Producer, Tasks};
use rweb_browser::urlbar::Progress;
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::guest::{
    GuestEngine, GuestModule, NOT_LIVE, STARTED_AGAIN, StopReason, VerifiedModule,
};
use rweb_runtime::native::{NativeConfig, NativeFetcher};
use rweb_runtime::transport::{FetchError, Fetcher, LocalFuture, Method, Request, Response};
use rweb_runtime::{Runtime, RuntimeLimits};
use rweb_server::http::{Server, ServerConfig};
use rweb_server::pages::{ManualClock, PageLimits};
use tokio::sync::watch;

const ACTIONS: &str = "/orders/1/actions";

struct Unpark(std::thread::Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Runs `f` on this thread, parking between wakes. The deadline is a deadlock guard only.
fn block_on<T>(f: impl Future<Output = T>) -> T {
    let mut f = std::pin::pin!(f);
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        assert!(Instant::now() < deadline, "deadlock guard: waited 30 s");
        std::thread::park_timeout(Duration::from_secs(1));
    }
}

/// An engine for a browser that runs guests: a page driven by its server never asks it.
struct Untouched;

impl GuestEngine for Untouched {
    fn compile(&self, _: VerifiedModule) -> LocalFuture<Result<Rc<dyn GuestModule>, StopReason>> {
        panic!("a module was compiled for a page driven by its server")
    }
}

/// The browser's fetcher, with a gate: while it is shut, the answer to an events request has
/// left the server and reaches nothing.
struct Gated {
    inner: Rc<dyn Fetcher>,
    open: watch::Receiver<bool>,
}

impl Fetcher for Gated {
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
        let events = request.method == Method::Post
            && request.url.ends_with(rweb_protocol::server_page::PAGE_PATH);
        let answer = self.inner.fetch(request);
        let mut open = self.open.clone();
        Box::pin(async move {
            let answer = answer.await;
            if events {
                // A world that is gone holds nothing: its sender's end opens the gate.
                let _ = open.wait_for(|open| *open).await;
            }
            answer
        })
    }
}

/// The example, driving its actions page, with a clock the test turns and a gate it shuts;
/// and a tab.
struct World {
    rt: tokio::runtime::Runtime,
    server: Server,
    origin: String,
    clock: Arc<ManualClock>,
    gate: watch::Sender<bool>,
    runtime: Rc<Runtime>,
    tab: BrowserTab,
}

impl World {
    fn new() -> Self {
        let clock = ManualClock::new();
        let config = ServerConfig::default()
            .with_page_runs("/orders/{id}/actions", Runs::Server)
            .with_page_clock(clock.clone());
        let server = support::server_with(config);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let origin = rt
            .block_on(support::Running::start(server.clone()))
            .origin();
        let (gate, open) = watch::channel(true);
        let fetcher = ThreadedFetcher::spawn(move || {
            let inner =
                NativeFetcher::new(NativeConfig::default()).with_cookies(CookieJar::default());
            Rc::new(Gated {
                inner: Rc::new(inner),
                open,
            })
        })
        .unwrap();
        let runtime = Rc::new(
            rweb_browser::runtime(
                Rc::new(fetcher),
                Rc::new(BrowserEmbedder::new()),
                RuntimeLimits::DEFAULT,
                None,
            )
            .with_guest_engine(Rc::new(Untouched)),
        );
        let tab = BrowserTab::new(runtime.clone());
        Self {
            rt,
            server,
            origin,
            clock,
            gate,
            runtime,
            tab,
        }
    }

    /// Runs `nav` (and what it continues as) to its end, then the page's tasks.
    fn drive(&mut self, nav: Option<Nav>) {
        let mut next = nav;
        while let Some(nav) = next.take() {
            let result = block_on(nav.future);
            next = self.tab.finished(nav.generation, result).next();
        }
        while self.tab.has_tasks() {
            let tasks = self.tab.tasks();
            if let Some(nav) = self.finish(tasks) {
                self.drive(Some(nav));
            }
        }
    }

    /// Drives `tasks` and hands their end to the tab: the navigation it starts, if any.
    fn finish(&mut self, tasks: Tasks) -> Option<Nav> {
        let Tasks { tab, future } = tasks;
        let result = block_on(future);
        self.tab.tasks_done(tab, result)
    }

    fn open(&mut self, path: &str) {
        let nav = self.tab.submit(&format!("{}{path}", self.origin));
        self.drive(nav);
    }

    fn click(&mut self, key: &str) -> Option<Nav> {
        let tasks = self.tab.click(key).unwrap_or_else(|d| panic!("{d}"));
        self.finish(tasks)
    }

    fn element(&mut self) -> PageFrame {
        match self.tab.render() {
            PageView::Page {
                output: PageOutput::Element(root),
                ..
            } => root,
            other => panic!("not an element page: {other:?}"),
        }
    }

    fn status(&mut self) -> String {
        self.element().find("status").unwrap().text()
    }

    fn live(&self) -> usize {
        self.rt.block_on(self.server.live_pages())
    }

    /// Clicks `key` and polls its tasks once: the events are at the server, and their answer
    /// waits at the gate until [`World::release`].
    fn click_held(&mut self, key: &str) -> Tasks {
        self.gate.send_replace(false);
        let Tasks { tab, mut future } = self.tab.click(key).unwrap_or_else(|d| panic!("{d}"));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(future.as_mut().poll(&mut cx).is_pending());
        Tasks { tab, future }
    }

    /// Lets the held answer through.
    fn release(&self) {
        self.gate.send_replace(true);
    }

    /// The server's pages all sit idle past their expiry.
    fn expire(&self) {
        self.clock
            .advance(PageLimits::DEFAULT.idle_expiry + Duration::from_secs(1));
    }
}

#[test]
fn the_actions_page_driven_by_its_server_needs_no_module() {
    let mut w = World::new();
    w.open(ACTIONS);
    assert_eq!(w.tab.guest_phase(), Some(GuestPhase::Running));
    assert_eq!(w.tab.state_word(), "ready");
    assert!(matches!(w.tab.load_state(), LoadState::Ready { .. }));
    assert_eq!(
        w.tab.producer(),
        Some(Producer::Server {
            phase: GuestPhase::Running
        })
    );
    let line = Snapshot::of(&w.tab).producer_line().unwrap_or_default();
    assert!(line.contains("driven by its server"), "{line}");
    assert_eq!(w.status(), "Order #1");
    for _ in 0..2 {
        assert!(w.click("refresh").is_none());
        assert!(w.status().contains("Ada"), "{}", w.status());
    }
    assert_eq!(w.tab.notice(), None);
    assert_eq!(w.live(), 1);
    // The network log: the page's stream, then an exchange with its sizes per click; no
    // module and no server function call.
    let lines = Snapshot::of(&w.tab).transfer_lines();
    assert_eq!(
        lines.iter().filter(|l| l.contains("  events  ")).count(),
        2,
        "{lines:#?}"
    );
    for l in &lines {
        assert!(!l.contains("/_rweb/guest/"), "{l}");
        assert!(!l.contains("/_rweb/rpc/"), "{l}");
    }
}

#[test]
fn the_tab_loads_while_an_answer_is_on_its_way() {
    let mut w = World::new();
    w.open(ACTIONS);
    let Tasks { tab, future } = w.click_held("refresh");
    assert!(
        matches!(
            w.tab.load_state(),
            LoadState::Loading {
                progress: Progress::ServerAnswer,
                ..
            }
        ),
        "{:?}",
        w.tab.load_state()
    );
    w.release();
    let result = block_on(future);
    assert!(w.tab.tasks_done(tab, result).is_none());
    assert!(matches!(w.tab.load_state(), LoadState::Ready { .. }));
}

#[test]
fn an_answer_after_the_user_left_lands_nowhere_and_the_server_is_told() {
    let mut w = World::new();
    w.open(ACTIONS);
    let Tasks { tab, future } = w.click_held("refresh");
    w.open("/orders/2");
    w.release();
    let result = block_on(future);
    assert!(w.tab.tasks_done(tab, result).is_none());
    assert_eq!(w.tab.producer(), Some(Producer::Data));
    assert!(matches!(
        w.tab.render(),
        PageView::Page {
            output: PageOutput::Document(_),
            banner: None,
            ..
        }
    ));
    // What the window sends for a page that went.
    let leaves = w.runtime.take_departures();
    assert_eq!(leaves.len(), 1);
    for leave in leaves {
        block_on(leave);
    }
    assert_eq!(w.live(), 0);
}

#[test]
fn a_page_its_server_no_longer_has_is_loaded_again_once_per_navigation() {
    let mut w = World::new();
    w.open(ACTIONS);
    w.click("refresh");
    assert!(w.status().contains("Ada"));

    // It expired on the server: the page is loaded again, says so, and works.
    w.expire();
    let nav = w.click("refresh").expect("the page is loaded again");
    w.drive(Some(nav));
    assert_eq!(w.tab.notice(), Some(STARTED_AGAIN));
    assert_eq!(w.status(), "Order #1", "a fresh first frame");
    assert_eq!(w.tab.guest_phase(), Some(GuestPhase::Running));
    assert!(w.click("refresh").is_none());
    assert!(w.status().contains("Ada"));

    // It went again: in this navigation, nothing reloads by itself any more.
    w.expire();
    assert!(w.click("refresh").is_none(), "a second reload");
    assert_eq!(w.tab.notice(), Some(NOT_LIVE));
    assert!(matches!(w.tab.guest_phase(), Some(GuestPhase::Stopped(_))));
    assert!(w.status().contains("Ada"), "the last frame stays");
    assert!(w.tab.click("refresh").is_err(), "it takes no input");
    assert!(!w.tab.has_tasks());

    // The user loads it: a navigation of its own.
    let nav = w.tab.reload();
    w.drive(nav);
    assert_eq!(w.tab.notice(), None);
    w.expire();
    assert!(w.click("refresh").is_some());
}
