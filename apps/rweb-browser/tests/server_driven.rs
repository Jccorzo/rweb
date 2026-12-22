//! Pages driven by their server in a browser tab without a window, against the orders
//! example's real server on a loopback port, over the browser's network thread: the actions
//! page shown and clicked with no module asked for or compiled, the tab saying it waits while
//! an answer is on its way, an answer that comes after the user left landing nowhere, the
//! server told when the page goes, and a page its server no longer has loaded again once per
//! navigation, then left as it is, not interactive. The delivery form shows what such a
//! restart keeps: what the user entered, where they are in it, and what is said when some of it
//! has no place or the page does not come back. Where a test needs an answer to be on its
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

use rweb::guest::{PageArgs, PageError};
use rweb::meta::{PageMeta, Runs};
use rweb::prelude::*;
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
use rweb_runtime::{PageId, Runtime, RuntimeLimits};
use rweb_server::http::{Server, ServerConfig};
use rweb_server::pages::{ManualClock, PageLimits};
use rweb_view::{Action, ControlValue, NodeId};
use tokio::sync::watch;

const ACTIONS: &str = "/orders/1/actions";
const DELIVERY: &str = "/orders/1/delivery";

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

/// What becomes of the answer to a page load.
#[derive(Clone, Copy, PartialEq)]
enum Loads {
    /// It reaches the browser.
    Come,
    /// It waits.
    Wait,
    /// It is lost: the load fails.
    Fail,
}

/// The browser's fetcher, with a gate: while it is shut, the answer to an events request has
/// left the server and reaches nothing; and one for what becomes of a page's load.
struct Gated {
    inner: Rc<dyn Fetcher>,
    open: watch::Receiver<bool>,
    loads: watch::Receiver<Loads>,
}

impl Fetcher for Gated {
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
        let events = request.method == Method::Post
            && request.url.ends_with(rweb_protocol::server_page::PAGE_PATH);
        let load = request.method == Method::Get;
        let answer = self.inner.fetch(request);
        let mut open = self.open.clone();
        let mut loads = self.loads.clone();
        Box::pin(async move {
            let answer = answer.await;
            if load {
                let _ = loads.wait_for(|l| *l != Loads::Wait).await;
                if *loads.borrow() == Loads::Fail {
                    return Err(FetchError("no route to the server".into()));
                }
            }
            if events {
                // A world that is gone holds nothing: its sender's end opens the gate.
                let _ = open.wait_for(|open| *open).await;
            }
            answer
        })
    }
}

/// The example, driving its two interactive pages, with a clock the test turns and gates it
/// shuts; and a tab.
struct World {
    rt: tokio::runtime::Runtime,
    server: Server,
    running: support::Running,
    origin: String,
    clock: Arc<ManualClock>,
    gate: watch::Sender<bool>,
    loads: watch::Sender<Loads>,
    runtime: Rc<Runtime>,
    tab: BrowserTab,
}

impl World {
    fn new() -> Self {
        let clock = ManualClock::new();
        let config = ServerConfig::default().with_page_clock(clock.clone());
        let config = rweb_example_orders::driven_by_server(config);
        let server = support::server_with(config);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let running = rt.block_on(support::Running::start(server.clone()));
        let origin = running.origin();
        let (gate, open) = watch::channel(true);
        let (loads, loading) = watch::channel(Loads::Come);
        let fetcher = ThreadedFetcher::spawn(move || {
            let inner =
                NativeFetcher::new(NativeConfig::default()).with_cookies(CookieJar::default());
            Rc::new(Gated {
                inner: Rc::new(inner),
                open,
                loads: loading,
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
            running,
            origin,
            clock,
            gate,
            loads,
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

    /// Carries out what the user does to control `key`, then drives what it sends.
    fn act(&mut self, action: impl FnOnce(NodeId) -> Action, key: &str) -> Option<Nav> {
        let node = self.tab.page_node(key).unwrap_or_else(|| panic!("{key}"));
        let tasks = self.tab.act(action(node)).unwrap_or_else(|d| panic!("{d}"));
        self.finish(tasks)
    }

    /// The user goes to text input `key` and types `text`.
    fn types(&mut self, key: &str, text: &str) -> Option<Nav> {
        let nav = self.act(Action::Focus, key);
        assert!(nav.is_none());
        let text = text.to_owned();
        self.act(move |node| Action::Edit { node, text }, key)
    }

    /// What control `key` shows.
    fn shown(&mut self, key: &str) -> ControlValue {
        let node = self.tab.page_node(key).unwrap_or_else(|| panic!("{key}"));
        self.element().shown(node).unwrap()
    }

    /// What the delivery form says of its save.
    fn outcome(&mut self) -> String {
        self.element().find("outcome").unwrap().text()
    }

    /// The key of the control with the focus.
    fn focus(&mut self) -> Option<String> {
        let node = self.tab.control_focus()?;
        let frame = self.element();
        let node = frame.tree().get(node)?;
        node.props().key().map(str::to_owned)
    }

    /// The id the page area shows its page by.
    fn page(&mut self) -> PageId {
        match self.tab.render() {
            PageView::Page { page, .. } => page,
            other => panic!("no page: {other:?}"),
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

// ---- a form on a page that starts again -----------------------------------------------------

fn text(t: &str) -> ControlValue {
    ControlValue::Text(t.to_owned())
}

/// Order 1's delivery form with something entered in every control, the user in the note.
fn filled() -> World {
    filled_of(1)
}

/// [`filled`], for order `id`.
fn filled_of(id: u64) -> World {
    let mut w = World::new();
    w.open(&DELIVERY.replace('1', &id.to_string()));
    assert!(w.types("recipient", "Ada").is_none());
    assert!(w.click("gift").is_none());
    let choose = |node| Action::Choose {
        node,
        value: "evening".to_owned(),
    };
    assert!(w.act(choose, "window").is_none());
    // The note is reported with a submit only: its server never hears of it.
    assert!(w.types("note", "Ring").is_none());
    w
}

#[test]
fn a_page_started_again_keeps_what_the_user_entered_and_where_they_are() {
    let mut w = filled();
    w.expire();
    // The load of the page is held: the user goes on in the frame that shows.
    w.loads.send_replace(Loads::Wait);
    let nav = w.click("gift").expect("the page is loaded again");
    assert_eq!(w.shown("recipient"), text("Ada"));
    assert_eq!(w.focus().as_deref(), Some("note"));
    assert_eq!(w.tab.notice(), None, "it was not started again yet");
    let before = w.page();
    assert!(w.types("note", "Ring twice").is_none());
    assert_eq!(w.shown("note"), text("Ring twice"));

    w.loads.send_replace(Loads::Come);
    w.drive(Some(nav));
    assert_eq!(w.tab.notice(), Some(STARTED_AGAIN));
    assert_eq!(w.tab.guest_phase(), Some(GuestPhase::Running));
    assert_eq!(w.shown("recipient"), text("Ada"));
    assert_eq!(w.shown("note"), text("Ring twice"));
    assert_eq!(w.shown("gift"), ControlValue::Checked(false));
    let evening = ControlValue::Chosen(Some("evening".to_owned()));
    assert_eq!(w.shown("window"), evening);
    assert_eq!(w.focus().as_deref(), Some("note"));
    // The window goes on with the page: its fields keep the keyboard and the caret.
    let after = w.page();
    assert_ne!(before, after);
    assert!(w.tab.page_continues(before, after));
    // The fresh page knows all of it: the form is sent as it shows, once.
    let row = rweb_example_orders::db::delivery_row(1);
    let saves = row.blocking_lock().saves;
    assert!(w.click("save").is_none());
    assert_eq!(w.outcome(), "Saved.");
    let kept = row.blocking_lock();
    assert_eq!(kept.saves, saves + 1);
    let saved = kept.details.as_ref().unwrap();
    assert_eq!(
        (&*saved.recipient, &*saved.note, saved.gift, &*saved.window),
        ("Ada", "Ring twice", false, "evening")
    );
}

#[test]
fn a_submit_its_server_never_took_is_not_sent_by_the_page_started_again() {
    let mut w = filled_of(3);
    let row = rweb_example_orders::db::delivery_row(3);
    w.expire();
    let nav = w.click("save").expect("the page is loaded again");
    w.drive(Some(nav));
    // Only the server that is gone knew whether it ran, so the user is told and decides.
    assert_eq!(w.tab.notice(), Some(STARTED_AGAIN));
    assert_eq!(w.outcome(), "");
    assert_eq!(row.blocking_lock().saves, 0);
    assert_eq!(w.shown("note"), text("Ring"));
    assert!(w.click("save").is_none());
    assert_eq!(w.outcome(), "Saved.");
    assert_eq!(row.blocking_lock().saves, 1);
}

#[test]
fn what_has_no_place_in_the_page_started_again_is_said() {
    let mut w = filled();
    // The next version of the site asks for no note, and offers no delivery in the evening.
    let config = rweb_example_orders::driven_by_server(ServerConfig::default());
    let delivery = *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.function == "delivery_form")
        .unwrap();
    let bundle = rweb_example_orders::bundle().unwrap().with_page(PageMeta {
        first_frame: Some(shorter_form),
        ..delivery
    });
    w.running.swap(Server::new(bundle, config).unwrap());
    let nav = w.click("gift").expect("the page is loaded again");
    w.drive(Some(nav));
    assert_eq!(w.shown("recipient"), text("Ada"));
    assert_eq!(w.shown("window"), ControlValue::Chosen(None));
    let notice = w.tab.notice().unwrap_or_default().to_owned();
    assert!(notice.starts_with(STARTED_AGAIN), "{notice}");
    assert!(
        notice.contains("note") && notice.contains("Ring"),
        "{notice}"
    );
    assert!(
        notice.contains("window") && notice.contains("evening"),
        "{notice}"
    );
    assert!(!notice.contains("Ada"), "{notice}");
}

/// The delivery form of the next version: a recipient and a morning.
fn shorter_form(_: &PageArgs, _: &mut Window, _: &mut App) -> Result<Div, PageError> {
    Ok(form()
        .id("delivery")
        .child(div().id("news").child("Deliveries in the morning only."))
        .child(text_input("").id("recipient").name("recipient"))
        .child(
            radio_group(None)
                .id("window")
                .name("window")
                .option("morning", "Morning"),
        ))
}

#[test]
fn a_page_that_cannot_be_started_again_keeps_the_text_on_screen() {
    for stopped in [false, true] {
        let mut w = filled();
        w.expire();
        w.loads
            .send_replace(if stopped { Loads::Wait } else { Loads::Fail });
        let nav = w.click("gift").expect("the page is loaded again");
        if stopped {
            // The user stops the load.
            drop(nav);
            w.tab.stop();
        } else {
            w.drive(Some(nav));
        }
        assert_eq!(w.shown("recipient"), text("Ada"));
        assert_eq!(w.shown("note"), text("Ring"));
        assert!(!w.element().is_interactive());
        assert!(w.tab.click("gift").is_err(), "it takes no input");
        let notice = w.tab.notice().unwrap_or_default().to_owned();
        assert!(notice.contains("could not be started again"), "{notice}");
        assert!(
            matches!(
                w.tab.load_state(),
                LoadState::Failed {
                    last_good: true,
                    ..
                }
            ),
            "{:?}",
            w.tab.load_state()
        );
        // The user loads it: a navigation of its own, with a page of its own.
        w.loads.send_replace(Loads::Come);
        let nav = w.tab.reload();
        w.drive(nav);
        assert_eq!(w.tab.notice(), None);
        assert_eq!(w.shown("recipient"), text(""));
        assert!(w.click("gift").is_none());
    }
}

#[test]
fn what_was_entered_is_said_when_the_address_brings_something_else() {
    // Another page of data, a page of HTML, or somewhere else altogether: the form is gone from
    // the page area, and what the user had entered is on the notice line.
    let html = || axum::response::Html("<p>Closed for the winter.</p>");
    let away = || axum::response::Redirect::to("http://127.0.0.1:9/elsewhere");
    let pages = rweb_example_orders::manifest();
    let page = |name| *pages.pages().iter().find(|p| p.function == name).unwrap();
    let next = rweb::meta::AppManifest::new()
        .page(page("order_actions"))
        .page(PageMeta {
            route: "/orders/{id}/delivery",
            ..page("order_detail")
        });
    let config = ServerConfig::default().with_page_runs("/orders/{id}/actions", Runs::Server);
    let data = Server::new(rweb_server::AppBundle::new(next).unwrap(), config)
        .unwrap()
        .router();
    for router in [
        data,
        // Neither has a page of any token.
        axum::Router::new()
            .route(DELIVERY, axum::routing::get(async move || html()))
            .fallback(gone),
        axum::Router::new()
            .route(DELIVERY, axum::routing::get(async move || away()))
            .fallback(gone),
    ] {
        let mut w = filled();
        w.running.swap_router(router);
        let nav = w.click("gift").expect("the page is loaded again");
        w.drive(Some(nav));
        let notice = w.tab.notice().unwrap_or_default().to_owned();
        for entered in ["recipient: “Ada”", "note: “Ring”", "window: “evening”"] {
            assert!(notice.contains(entered), "{notice}");
        }
        let kept = w.tab.diagnostics().iter();
        let kept = kept.filter(|d| d.to_string().contains("Ring")).count();
        assert_eq!(kept, 1, "whole in the diagnostics");
    }
}

async fn gone() -> axum::http::StatusCode {
    axum::http::StatusCode::GONE
}

#[test]
fn every_page_that_runs_is_a_page_of_its_own_to_the_window() {
    // The window keeps a page's fields, caret and scroll by the page's id: two pages never
    // share one, whatever runs them.
    let mut w = World::new();
    let mut seen = Vec::new();
    for path in ["/orders/1", DELIVERY, "/orders/2/delivery", ACTIONS] {
        w.open(path);
        let page = w.page();
        assert!(!seen.contains(&page), "{path} is {page:?}, after {seen:?}");
        seen.push(page);
    }
}
