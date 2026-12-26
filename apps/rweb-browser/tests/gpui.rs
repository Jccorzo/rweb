//! The browser window, headless: against the orders example's server on a loopback port
//! (over the browser's network thread) and against the runtime's scripted server, whose
//! interactive pages are `tests/fixture-guest`'s guest module. Every window runs guests, as
//! the browser does. Runs with `cargo test -p rweb-browser --all-features`.
//!
//! Waits are on the window's notifications, each with a guard that fails with a message
//! (never reached when the code works).

#![cfg(feature = "gpui-test")]

#[allow(dead_code)]
#[path = "../../../examples/orders/tests/support/mod.rs"]
mod orders;

#[path = "../../../crates/rweb-runtime/tests/support/mod.rs"]
mod scripted;

use orders::On;

// The fixture's pages are served by the scripted server, under the name it uses.
mod blocks;
mod fixture;
mod growing;
mod node;
mod overlays;
mod scrolling;
mod service;
mod tiling;
use scripted as support;

use std::cell::{Cell, RefCell};
use std::num::NonZeroU32;
use std::pin::pin;
use std::rc::Rc;
use std::task::Poll;
use std::time::Duration;

use futures_core::Stream;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, ClipboardItem, Context, Entity, Point,
    TestAppContext, WindowBounds, WindowOptions, px, size,
};
use rweb_3d::gpui::Scene3dOptions;
use rweb_browser::embedder::BrowserEmbedder;
use rweb_browser::find::{StageFind, TYPING_RESTS};
use rweb_browser::gpui::{BrowserWindow, FilePicker, NativeWebViews};
use rweb_browser::net::ThreadedFetcher;
use rweb_browser::tab::PageOutput;
use rweb_browser::tab::{LoadState, PageView};
use rweb_flow::gpui::DocumentFlowEvent;
use rweb_protocol::server_page::{MEDIA_OUTPUT, PAGE_PATH};
use rweb_protocol::{Capability, CapabilityMask};
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::native::NativeConfig;
use rweb_runtime::transport::{Fetcher, LocalFuture};
use rweb_runtime::{Runtime, RuntimeLimits};
use rweb_view::BatchKind;
use rweb_view::guest::answer::AnswerRecord;
use rweb_view::guest::{Command, Output, Request};

/// A picker that is never asked in these tests.
struct NoPicker;

impl FilePicker for NoPicker {
    fn pick(&self, _: &mut gpui_kit::App) -> LocalFuture<Result<Option<(String, String)>, String>> {
        Box::pin(async { Ok(None) })
    }
}

struct Harness {
    window: AnyWindowHandle,
    view: Entity<BrowserWindow>,
    runtime: Rc<Runtime>,
}

/// A window over `fetcher`, whose runtime runs guest pages (their time budgets' clock held).
fn open(cx: &mut TestAppContext, fetcher: Rc<dyn Fetcher>) -> Harness {
    open_limited(cx, fetcher, RuntimeLimits::DEFAULT)
}

/// [`open`], the runtime bounded by `limits`.
fn open_limited(
    cx: &mut TestAppContext,
    fetcher: Rc<dyn Fetcher>,
    limits: RuntimeLimits,
) -> Harness {
    open_with(cx, fetcher, limits, |rt| rt)
}

/// [`open`], the runtime's clock the executor's, which a test turns
/// (`cx.executor().advance_clock`) and the window's timers wait for.
fn open_clocked(cx: &mut TestAppContext, fetcher: Rc<dyn Fetcher>) -> Harness {
    let executor = cx.executor();
    let start = executor.now();
    let clock = Rc::new(move || executor.now().duration_since(start));
    open_with(cx, fetcher, RuntimeLimits::DEFAULT, |rt| {
        rt.with_clock(clock)
    })
}

/// [`open_limited`], the runtime as `with` makes it.
fn open_with(
    cx: &mut TestAppContext,
    fetcher: Rc<dyn Fetcher>,
    limits: RuntimeLimits,
    with: impl FnOnce(Runtime) -> Runtime,
) -> Harness {
    open_made(cx, fetcher, limits, with, |w, _| w)
}

/// [`open_with`], its window as `made` makes it.
fn open_made(
    cx: &mut TestAppContext,
    fetcher: Rc<dyn Fetcher>,
    limits: RuntimeLimits,
    with: impl FnOnce(Runtime) -> Runtime,
    made: impl FnOnce(BrowserWindow, Rc<BrowserEmbedder>) -> BrowserWindow + 'static,
) -> Harness {
    open_begun(cx, fetcher, limits, with, made, |_, _, _| ())
}

/// [`open_made`], and before its first frame it does what `begins` has it do.
fn open_begun(
    cx: &mut TestAppContext,
    fetcher: Rc<dyn Fetcher>,
    limits: RuntimeLimits,
    with: impl FnOnce(Runtime) -> Runtime,
    made: impl FnOnce(BrowserWindow, Rc<BrowserEmbedder>) -> BrowserWindow + 'static,
    begins: impl FnOnce(&mut BrowserWindow, &mut gpui_kit::Window, &mut Context<BrowserWindow>)
    + 'static,
) -> Harness {
    cx.executor().allow_parking();
    let embedder = Rc::new(BrowserEmbedder::new());
    let runtime = rweb_browser::runtime(fetcher, embedder.clone(), limits, None).with_guest_engine(
        Rc::new(rweb_guest::WasmtimeEngine::with_time_held().unwrap()),
    );
    let runtime = Rc::new(with(runtime));
    let rt = runtime.clone();
    let window = cx.update(move |cx| {
        rweb_browser::gpui::init(cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(1000.), px(700.)),
            })),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| {
                let w = BrowserWindow::new(rt, embedder.clone(), Rc::new(NoPicker), window, cx);
                let without_gpu = Scene3dOptions {
                    gpu: false,
                    ..Scene3dOptions::default()
                };
                let mut w = made(w.with_scene_options(without_gpu), embedder);
                begins(&mut w, window, cx);
                w
            })
        })
        .expect("the window opens")
    });
    let (window, view) = window;
    // In front, as the window a person types into: focus moves are told only there.
    cx.update_window(window, |_, w, _| w.activate_window())
        .expect("the window is open");
    cx.run_until_parked();
    Harness {
        window,
        view,
        runtime,
    }
}

impl Harness {
    fn update<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut BrowserWindow, &mut Context<BrowserWindow>) -> R,
    ) -> R {
        self.view.update(cx, f)
    }

    /// Draws a frame and runs `f` on the window.
    fn frame<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::App) -> R,
    ) -> R {
        cx.update_window(self.window, |_, window, cx| {
            window.render_frame(cx);
            f(window, cx)
        })
        .expect("the window is open")
    }

    /// Waits until `pred` holds, checking at each notification of the window's view (and
    /// drawing a frame, which starts page tasks). What it waits for must last, or be held by
    /// a gate: a state that passes may have passed before it is looked at, and nothing
    /// notifies of it again. Fails after a guard of 60 s, which only a deadlock reaches.
    async fn until(
        &self,
        cx: &mut TestAppContext,
        what: &str,
        pred: impl FnMut(&mut BrowserWindow, &mut Context<BrowserWindow>) -> bool,
    ) {
        let view = self.view.clone();
        self.until_notified(cx, &view, what, pred).await;
    }

    /// [`Harness::until`], waking at each notification of `entity`.
    async fn until_notified<T: 'static>(
        &self,
        cx: &mut TestAppContext,
        entity: &Entity<T>,
        what: &str,
        mut pred: impl FnMut(&mut BrowserWindow, &mut Context<BrowserWindow>) -> bool,
    ) {
        let mut notes = pin!(cx.notifications(entity));
        // GPUI fails a test that is parked for 15 s and nothing wakes, without a word on what
        // it waited for: in steps shorter than that, this guard is the one that speaks.
        let executor = cx.executor();
        let mut guard = pin!(async move {
            for _ in 0..6 {
                executor.timer(Duration::from_secs(10)).await;
            }
        });
        loop {
            self.frame(cx, |_, _| ());
            if self.view.update(cx, &mut pred) {
                return;
            }
            let woke = std::future::poll_fn(|c| {
                if notes.as_mut().poll_next(c).is_ready() {
                    return Poll::Ready(true);
                }
                guard.as_mut().poll(c).map(|_| false)
            })
            .await;
            assert!(
                woke,
                "deadlock guard: waited 60 s for {what}; {}",
                self.view.update(cx, |w, _| {
                    let tab = w.active();
                    format!(
                        "the page is {:?}, its first frame {:?}, its guest {:?}, its notice {:?}",
                        tab.load_state(),
                        tab.frame_phase(),
                        tab.guest_phase(),
                        tab.notice()
                    )
                })
            );
        }
    }

    /// Leaves what pages ask for in sight for as long as it takes until an answer to it counts.
    fn read_prompts(&self, cx: &mut TestAppContext) {
        self.frame(cx, |_, _| ());
        cx.executor().advance_clock(Duration::from_millis(500));
        cx.run_until_parked();
        self.frame(cx, |_, _| ());
    }

    /// Clicks the page's element `id`. What the click tells the window (the focus) has reached
    /// it when this returns, as it has before the next key a user presses.
    fn click(&self, cx: &mut TestAppContext, id: impl Into<gpui_kit::ElementId>) {
        self.frame(cx, |w, cx| w.within("page").click(id, cx));
        self.frame(cx, |_, _| ());
    }

    /// Types `text`, one key at a time, into what has the focus.
    fn types(&self, cx: &mut TestAppContext, text: &str) {
        for c in text.chars() {
            self.frame(cx, |w, cx| w.input(&c.to_string(), cx));
        }
    }

    /// Presses `key` `times` times.
    fn press(&self, cx: &mut TestAppContext, key: &str, times: usize) {
        for _ in 0..times {
            self.frame(cx, |w, cx| w.press(key, cx));
        }
        self.frame(cx, |_, _| ());
    }

    /// Shows the devtools drawer, or hides it: a command of the menu, with a key of its own.
    fn toggle_devtools(&self, cx: &mut TestAppContext) {
        self.press(cx, "secondary-alt-i", 1);
    }

    /// Opens an empty tab, as its row in the menu does.
    fn new_tab(&self, cx: &mut TestAppContext) {
        let new_tab = Box::new(rweb_browser::gpui::NewTab);
        self.frame(cx, |w, cx| w.dispatch_action(new_tab, cx));
        self.frame(cx, |_, _| ());
    }

    async fn ready(&self, cx: &mut TestAppContext) {
        self.until(cx, "the page to load", |w, _| {
            matches!(
                w.active().load_state(),
                LoadState::Ready { .. } | LoadState::Failed { .. } | LoadState::Crashed { .. }
            )
        })
        .await;
        let state = self.update(cx, |w, _| w.active().load_state());
        assert!(matches!(state, LoadState::Ready { .. }), "{state:?}");
    }

    /// What find found in the page of the active tab: how many matches, and which is the current one.
    fn found(&self, cx: &mut TestAppContext) -> (usize, Option<usize>) {
        self.update(cx, |w, _| {
            let tab = w.tabs().desks().current().active().expect("a tab");
            let found = w.tabs().found_in(tab).expect("a page that was searched");
            (found.matches, found.current)
        })
    }

    fn document_title(&self, cx: &mut TestAppContext) -> String {
        self.update(cx, |w, cx| {
            w.document_view()
                .expect("a document view")
                .read(cx)
                .document()
                .title
                .clone()
                .unwrap_or_default()
        })
    }
}

fn serve_example() -> (tokio::runtime::Runtime, String) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let running = rt.block_on(orders::Running::start(orders::server()));
    let origin = running.origin();
    (rt, origin)
}

/// The example, its interactive pages' logic running `on`.
fn serve_on(on: On) -> (tokio::runtime::Runtime, String) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let config = on.config(rweb_server::http::ServerConfig::default());
    let running = rt.block_on(orders::Running::start(orders::server_with(config)));
    let origin = running.origin();
    (rt, origin)
}

/// The example driving its interactive pages itself, on a clock the test turns.
fn serve_driving() -> (
    tokio::runtime::Runtime,
    orders::Running,
    std::sync::Arc<rweb_server::pages::ManualClock>,
) {
    let clock = rweb_server::pages::ManualClock::new();
    let config = On::Server
        .config(rweb_server::http::ServerConfig::default().with_page_clock(clock.clone()));
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let running = rt.block_on(orders::Running::start(orders::server_with(config)));
    (rt, running, clock)
}

fn network() -> Rc<dyn Fetcher> {
    Rc::new(ThreadedFetcher::native(NativeConfig::default(), CookieJar::default()).unwrap())
}

#[gpui_kit::test]
async fn browse_find_and_devtools_against_the_example(cx: &mut TestAppContext) {
    let (_server, origin) = serve_example();
    let h = open(cx, network());

    // An order: a document, its address in the bar with the origin, loopback http.
    h.update(cx, |w, cx| w.submit(&format!("{origin}/orders/1"), cx));
    h.ready(cx).await;
    assert!(h.document_title(cx).contains("Order #1"));
    h.frame(cx, |w, _| {
        assert_eq!(w.find("url").label(), Some(&*format!("{origin}/orders/1")));
        assert_eq!(w.find("security").label(), Some("dev http"));
    });

    // The handbook, scrolled down; a link from it, then back: the place is restored.
    h.update(cx, |w, cx| w.submit(&format!("{origin}/handbook"), cx));
    h.ready(cx).await;
    h.frame(cx, |_, _| ());
    let anchor = h.update(cx, |w, cx| {
        let doc = w.document_view().unwrap().clone();
        doc.update(cx, |d, cx| {
            d.scroll_by(rweb_flow::units::Lu::whole_px(6000), cx)
        });
        doc.read(cx).flow().anchor()
    });
    let (viewport, content) = h.update(cx, |w, cx| {
        let f = w.document_view().unwrap().read(cx);
        (f.flow().viewport_height(), f.flow().content_height())
    });
    assert!(
        anchor.block > 0,
        "{anchor:?} viewport {viewport:?} content {content:?}"
    );
    h.update(cx, |w, cx| w.click_link("/orders/2", cx));
    h.ready(cx).await;
    assert!(h.document_title(cx).contains("Order #2"));
    h.update(cx, |w, cx| w.back(cx));
    h.ready(cx).await;
    h.frame(cx, |_, _| ());
    let restored = h.update(cx, |w, cx| {
        w.document_view().unwrap().read(cx).flow().anchor()
    });
    assert_eq!(restored.block, anchor.block, "{restored:?} vs {anchor:?}");
    h.update(cx, |w, cx| w.forward(cx));
    h.ready(cx).await;
    h.frame(cx, |_, _| ());
    let top = h.update(cx, |w, cx| {
        w.document_view().unwrap().read(cx).flow().anchor()
    });
    assert_eq!(
        top.block, 0,
        "a page that was not scrolled starts at the top"
    );
    h.update(cx, |w, cx| w.back(cx));
    h.ready(cx).await;

    // Find in the handbook: a count, then the next match.
    h.update(cx, |w, cx| w.find_text("order", cx));
    // The first match is the one at the reader's place (the restored scroll), not the top.
    let (matches, current) = h.found(cx);
    let current = current.expect("a current match");
    assert!(matches > 1, "{matches}");
    h.frame(cx, |w, cx| w.click("find-next", cx));
    let label = h.update(cx, |w, _| w.tabs().find_label());
    assert_eq!(
        label,
        format!("{} of {matches}", (current + 1) % matches + 1)
    );
    // Who cannot see it is told once nobody types.
    cx.executor().advance_clock(TYPING_RESTS);
    h.frame(cx, |w, cx| {
        assert_eq!(w.find("find-count").label(), Some(&*label));
        w.click("find-close", cx);
    });
    let find = h.update(cx, |w, _| w.tabs().stage_find().clone());
    assert_eq!(find, StageFind::Closed);

    // Devtools on a document page: it came as its content, drawn from its data.
    h.update(cx, |w, cx| w.submit(&format!("{origin}/orders/3"), cx));
    h.ready(cx).await;
    h.toggle_devtools(cx);
    h.frame(cx, |w, _| {
        let network = w.find("devtools-network").label().unwrap_or("").to_owned();
        assert!(network.contains("/orders/3"), "{network}");
        assert!(network.contains(" content "), "{network}");
        assert!(!network.contains(" code "), "{network}");
        let stats = w.find("devtools-stats").label().unwrap_or("").to_owned();
        assert!(
            stats.contains("page: drawn from the server's data") && stats.contains("gpu:"),
            "{stats}"
        );
        // No page source to show or edit.
        assert!(w.try_find("devtools-edit").is_none());
        assert!(w.try_find("devtools-source").is_none());
    });
    h.toggle_devtools(cx);

    // The interactive actions page runs as its guest: devtools say so, and where its module
    // came from; there is still no source.
    h.update(cx, |w, cx| {
        w.submit(&format!("{origin}/orders/1/actions"), cx)
    });
    h.ready(cx).await;
    assert_eq!(h.update(cx, |w, _| status(w)), "Order #1");
    h.toggle_devtools(cx);
    h.frame(cx, |w, _| {
        let network = w.find("devtools-network").label().unwrap_or("").to_owned();
        assert!(network.contains("/orders/1/actions"), "{network}");
        assert!(network.contains(" guest input "), "{network}");
        let stats = w.find("devtools-stats").label().unwrap_or("").to_owned();
        assert!(
            stats.contains("page: guest module ") && stats.contains("running"),
            "{stats}"
        );
        assert!(w.try_find("devtools-edit").is_none());
        assert!(w.try_find("devtools-console").is_some());
    });
    h.toggle_devtools(cx);

    // A real click in the page area goes to the guest; its server function's answer shows.
    h.frame(cx, |w, cx| w.within("page").click("refresh", cx));
    h.until(cx, "the refresh to finish", |w, _| status(w) != "Order #1")
        .await;
    let text = h.update(cx, |w, _| status(w));
    assert!(text.contains("for $"), "{text}");
}

/// The example's server (which offers its guest modules), on a loopback port.
fn serve_guest_example() -> (tokio::runtime::Runtime, String) {
    serve_example()
}

#[gpui_kit::test]
async fn the_actions_page_runs_as_a_guest_in_the_window(cx: &mut TestAppContext) {
    let (_server, origin) = serve_guest_example();
    let h = open(cx, network());
    h.update(cx, |w, cx| {
        w.submit(&format!("{origin}/orders/1/actions"), cx)
    });
    h.ready(cx).await;
    assert_eq!(
        h.update(cx, |w, _| w.active().guest_phase()),
        Some(rweb_browser::guest::GuestPhase::Running)
    );
    assert_eq!(h.update(cx, |w, _| status(w)), "Order #1");
    // A real click in the page area goes to the guest; its server function's answer is drawn.
    h.frame(cx, |w, cx| w.within("page").click("refresh", cx));
    h.until(cx, "the refresh to finish", |w, _| status(w) != "Order #1")
        .await;
    let text = h.update(cx, |w, _| status(w));
    assert!(text.contains("for $"), "{text}");
    let producer = h.update(cx, |w, _| {
        rweb_browser::devtools::Snapshot::of(w.active()).producer_line()
    });
    // A first visit: the server sent the module in the page's stream.
    assert!(
        producer
            .as_deref()
            .is_some_and(|p| p.starts_with("page: guest module ")
                && p.ends_with("(running; module in the stream)")),
        "{producer:?}"
    );
}

/// The Zig guest example's server (`examples/zig-guest`), offering its committed module, on a
/// loopback port.
fn serve_zig_example() -> (tokio::runtime::Runtime, String) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let origin = rt.block_on(async {
        let bundle = rweb_example_zig_guest::bundle().unwrap();
        let bytes = std::fs::read(rweb_example_zig_guest::MODULE).unwrap_or_else(|e| {
            panic!(
                "{}: {e}; it is built with `{}`",
                rweb_example_zig_guest::MODULE,
                rweb_example_zig_guest::BUILD_COMMAND
            )
        });
        let module = rweb_server::guest::GuestModule::from_bytes(bytes, &bundle).unwrap();
        let server = rweb_server::http::Server::new(
            bundle,
            rweb_server::http::ServerConfig::default().with_guest(module),
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = server.router();
        tokio::spawn(async move { axum::serve(listener, router).await });
        format!("http://{addr}")
    });
    (rt, origin)
}

#[gpui_kit::test]
async fn the_zig_page_runs_as_a_guest_in_the_window(cx: &mut TestAppContext) {
    let (_server, origin) = serve_zig_example();
    let h = open(cx, network());
    h.update(cx, |w, cx| w.submit(&format!("{origin}/counter"), cx));
    h.ready(cx).await;
    assert_eq!(
        h.update(cx, |w, _| w.active().guest_phase()),
        Some(rweb_browser::guest::GuestPhase::Running)
    );
    h.until(cx, "the stored count to be read", |w, _| {
        button(w, "store") == "Kept in this origin's store."
    })
    .await;
    assert_eq!(h.update(cx, |w, _| button(w, "count")), "Count: 0");
    // Real clicks in the page area: the count goes up, and is kept in the origin's store.
    for n in 1..=2 {
        h.frame(cx, |w, cx| w.within("page").click("increment", cx));
        h.until(cx, "the count to go up", |w, _| {
            button(w, "count") == format!("Count: {n}")
                && button(w, "store") == "Kept in this origin's store."
        })
        .await;
    }
    // Rows: added, the second moved up, the first removed.
    for n in 1..=2 {
        h.frame(cx, |w, cx| w.within("page").click("add", cx));
        h.until(cx, "a row to be added", |w, _| {
            button(w, "rows").contains(&format!("Row {n}"))
        })
        .await;
    }
    h.frame(cx, |w, cx| w.within("page").click("up-2", cx));
    h.until(cx, "the second row to move up", |w, _| {
        button(w, "rows").starts_with("Row 2")
    })
    .await;
    h.frame(cx, |w, cx| w.within("page").click("remove-1", cx));
    h.until(cx, "the first row to go", |w, _| {
        !button(w, "rows").contains("Row 1")
    })
    .await;
    let producer = h.update(cx, |w, _| {
        rweb_browser::devtools::Snapshot::of(w.active()).producer_line()
    });
    assert!(
        producer
            .as_deref()
            .is_some_and(|p| p.starts_with("page: guest module ")
                && p.ends_with("(running; module in the stream)")),
        "{producer:?}"
    );
    // Loaded again: the count the store kept; the list starts empty.
    h.update(cx, |w, cx| w.submit(&format!("{origin}/counter"), cx));
    h.ready(cx).await;
    h.until(cx, "the stored count to be shown", |w, _| {
        button(w, "count") == "Count: 2"
    })
    .await;
    assert!(!h.update(cx, |w, _| button(w, "rows")).contains("Row"));
}

/// [`serve_guest_example`] whose module requests wait until the returned gate gets permits.
fn serve_gated_guest_example() -> (
    tokio::runtime::Runtime,
    String,
    std::sync::Arc<tokio::sync::Semaphore>,
) {
    serve_gated_example(On::Guest, "/_rweb/guest/")
}

/// The example, its interactive pages' logic running `on`, whose requests to addresses under
/// `gated` wait as [`serve_gated`] says.
fn serve_gated_example(
    on: On,
    gated: &'static str,
) -> (
    tokio::runtime::Runtime,
    String,
    std::sync::Arc<tokio::sync::Semaphore>,
) {
    // A module comes only from its own address, where the gate can hold it: in the page's stream
    // it would pass by the gate.
    let config = rweb_server::http::ServerConfig::default().with_module_in_stream_limit(0);
    let router = rweb_example_orders::router(&orders::server_with(on.config(config)));
    serve_gated(router, gated)
}

/// What `router` answers, whose requests to addresses under `gated` wait for a permit of the
/// returned gate each, and give it back when answered.
fn serve_gated(
    router: axum::Router,
    gated: &'static str,
) -> (
    tokio::runtime::Runtime,
    String,
    std::sync::Arc<tokio::sync::Semaphore>,
) {
    use hyper_util::rt::TokioIo;
    use tower::ServiceExt;
    let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let listener = rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let g = gate.clone();
    rt.spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (router, g) = (router.clone(), g.clone());
            let service = hyper::service::service_fn(move |req: hyper::Request<_>| {
                let (router, g) = (router.clone(), g.clone());
                async move {
                    if req.uri().path().starts_with(gated) {
                        let _pass = g.acquire().await;
                    }
                    router.oneshot(req.map(axum::body::Body::new)).await
                }
            });
            tokio::spawn(
                hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service),
            );
        }
    });
    (rt, origin, gate)
}

#[gpui_kit::test]
async fn the_server_s_first_frame_shows_until_the_guest_takes_over(cx: &mut TestAppContext) {
    use rweb_browser::guest::{FramePhase, TakenBy, Takeover};
    let (_server, origin, gate) = serve_gated_guest_example();
    let h = open(cx, network());
    h.update(cx, |w, cx| {
        w.submit(&format!("{origin}/orders/1/actions"), cx)
    });
    // The module's answer waits: the server's frame shows, and the page area draws it.
    h.until(cx, "the server's first frame", |w, _| {
        w.active().frame_phase() == Some(FramePhase::Shown { waiting: 0 })
    })
    .await;
    assert!(matches!(
        h.update(cx, |w, _| w.active().load_state()),
        LoadState::Loading { .. }
    ));
    assert_eq!(h.update(cx, |w, _| status(w)), "Order #1");
    // A real click on it waits for the guest.
    h.frame(cx, |w, cx| w.within("page").click("refresh", cx));
    assert_eq!(
        h.update(cx, |w, _| w.active().frame_phase()),
        Some(FramePhase::Shown { waiting: 1 })
    );

    gate.add_permits(1024);
    h.until(cx, "the guest to take over", |w, _| {
        matches!(w.active().frame_phase(), Some(FramePhase::TakenOver(_)))
    })
    .await;
    assert_eq!(
        h.update(cx, |w, _| w.active().frame_phase()),
        Some(FramePhase::TakenOver(Takeover::Matched {
            by: TakenBy::Guest,
            delivered: 1
        }))
    );
    // The gate is what held the guest back: its module came by the address the gate holds.
    let producer = h.update(cx, |w, _| {
        rweb_browser::devtools::Snapshot::of(w.active()).producer_line()
    });
    assert!(
        producer
            .as_deref()
            .is_some_and(|p| p.ends_with("(running; module fetched)")),
        "{producer:?}"
    );
    // The click reached the guest: its server function's answer is drawn.
    h.until(cx, "the refresh to finish", |w, _| status(w) != "Order #1")
        .await;
    let text = h.update(cx, |w, _| status(w));
    assert!(text.contains("for $"), "{text}");
    let line = h.update(cx, |w, _| {
        rweb_browser::devtools::Snapshot::of(w.active()).first_frame_line()
    });
    assert!(
        line.as_deref()
            .is_some_and(|l| l.contains("taken over by the guest")),
        "{line:?}"
    );
}

#[gpui_kit::test]
async fn a_guest_that_cannot_run_leaves_its_first_frame_not_interactive(cx: &mut TestAppContext) {
    use rweb_browser::guest::{FramePhase, GuestPhase, GuestStep};
    // The module's address answers 404: the page's first frame stays, not interactive.
    let (_server, origin) = serve_without_module_bytes();
    let h = open(cx, network());
    h.update(cx, |w, cx| {
        w.submit(&format!("{origin}/orders/1/actions"), cx)
    });
    // The load reports back after the page is known not to run, and says so on the notice line then.
    h.until(cx, "the guest to fail and the page to say so", |w, _| {
        let tab = w.active();
        matches!(tab.load_state(), LoadState::Failed { .. }) && tab.notice().is_some()
    })
    .await;
    assert!(matches!(
        h.update(cx, |w, _| w.active().guest_phase()),
        Some(GuestPhase::Failed {
            step: GuestStep::Fetch,
            ..
        })
    ));
    assert_eq!(
        h.update(cx, |w, _| w.active().frame_phase()),
        Some(FramePhase::Inert)
    );
    assert_eq!(h.update(cx, |w, _| status(w)), "Order #1");
    h.frame(cx, |w, _| {
        let notice = w.find("notice").label().unwrap_or("").to_owned();
        assert!(notice.contains("does not respond to input"), "{notice}");
        assert!(w.within("page").try_find("refresh").is_some());
    });
    // A real click on it does nothing, and waits for nothing.
    h.frame(cx, |w, cx| w.within("page").click("refresh", cx));
    cx.run_until_parked();
    h.frame(cx, |_, _| ());
    assert!(!h.update(cx, |w, _| w.active().has_tasks()));
    assert_eq!(h.update(cx, |w, _| status(w)), "Order #1");
    assert_eq!(
        h.update(cx, |w, _| w.active().frame_phase()),
        Some(FramePhase::Inert)
    );
}

/// The text the field of the page's input `id` holds, as it is drawn.
fn field_text(w: &mut gpui_kit::Window, id: &'static str) -> String {
    let page = w.within("page");
    let page = page.elements();
    page.iter()
        .filter(|e| e.path().contains(&gpui_kit::ElementId::from(id)))
        .find_map(|e| e.value().map(str::to_owned))
        .unwrap_or_else(|| panic!("no field in {id}"))
}

/// Whether the field of the page's input `id` has the keyboard focus.
fn field_focused(w: &mut gpui_kit::Window, id: &'static str) -> bool {
    let page = w.within("page");
    page.elements()
        .iter()
        .filter(|e| e.path().contains(&gpui_kit::ElementId::from(id)))
        .any(|e| e.focused() == Some(true))
}

/// What the page's control `id` shows, by the frame drawn.
fn shown(w: &mut BrowserWindow, id: &str) -> Option<rweb_view::ControlValue> {
    match w.active_mut().render() {
        PageView::Page {
            output: PageOutput::Element(f),
            ..
        } => f.shown(f.find(id)?.node()),
        _ => None,
    }
}

/// The element of option `value` of the page's radio group or select `id`.
fn option_id(w: &mut BrowserWindow, id: &str, value: &str) -> gpui_kit::ElementId {
    let PageView::Page {
        output: PageOutput::Element(f),
        ..
    } = w.active_mut().render()
    else {
        panic!("a page")
    };
    let list = f.find(id).expect("the list").node();
    let (node, _) = rweb_view::control::options(f.tree(), list)
        .into_iter()
        .find(|(_, v)| v == value)
        .expect("the option");
    gpui_kit::ElementId::NamedInteger("rweb-option".into(), u64::from(node.get()))
}

/// Opens order `id`'s delivery form, running.
async fn open_delivery(cx: &mut TestAppContext, origin: &str, id: u64) -> Harness {
    let h = open(cx, network());
    h.update(cx, |w, cx| {
        w.submit(&format!("{origin}/orders/{id}/delivery"), cx)
    });
    h.ready(cx).await;
    assert_eq!(
        h.update(cx, |w, _| w.active().guest_phase()),
        Some(rweb_browser::guest::GuestPhase::Running)
    );
    h
}

#[gpui_kit::test]
async fn a_form_is_filled_submitted_and_checked_by_its_server(cx: &mut TestAppContext) {
    for on in On::BOTH {
        fill_submit_and_check(cx, on).await;
    }
}

/// The delivery form as a user fills it in and sends it, its logic running `on`.
async fn fill_submit_and_check(cx: &mut TestAppContext, on: On) {
    use rweb_view::ControlValue;
    let (_server, origin) = serve_on(on);
    let h = open_delivery(cx, &origin, 1).await;

    // Real typing goes to the field and the page's control, no further than the field's bound.
    h.click(cx, "recipient");
    h.types(cx, &"x".repeat(81));
    h.frame(cx, |w, _| {
        assert_eq!(field_text(w, "recipient"), "x".repeat(80))
    });
    h.press(cx, "backspace", 80);
    h.types(cx, "Ada");
    h.frame(cx, |w, _| assert_eq!(field_text(w, "recipient"), "Ada"));
    assert_eq!(
        h.update(cx, |w, _| shown(w, "recipient")),
        Some(ControlValue::Text("Ada".into()))
    );

    // Submitted. The server's answer: what is wrong, shown on the page; what was typed stays.
    h.click(cx, "save");
    h.until(cx, "the server's problems", |w, _| {
        button(w, "outcome") == "Choose a delivery window."
    })
    .await;
    assert_eq!(h.update(cx, |w, _| button(w, "save")), "Save");
    h.frame(cx, |w, _| assert_eq!(field_text(w, "recipient"), "Ada"));

    // A click on a checkbox's label changes it once, and so does one on its mark.
    let gift = h.update(cx, |w, _| w.active().page_node("gift")).unwrap();
    let mark = gpui_kit::ElementId::NamedInteger("rweb-check".into(), u64::from(gift.get()));
    h.click(cx, "gift");
    assert_eq!(
        h.update(cx, |w, _| shown(w, "gift")),
        Some(ControlValue::Checked(true))
    );
    h.click(cx, mark.clone());
    assert_eq!(
        h.update(cx, |w, _| shown(w, "gift")),
        Some(ControlValue::Checked(false))
    );
    h.click(cx, mark);

    // A choice, a note of two lines, and Enter in the single-line field submits.
    let evening = h.update(cx, |w, _| option_id(w, "window", "evening"));
    h.click(cx, evening);
    h.click(cx, "note");
    h.types(cx, "Ring");
    h.press(cx, "enter", 1);
    h.types(cx, "twice");
    h.frame(cx, |w, _| assert_eq!(field_text(w, "note"), "Ring\ntwice"));
    h.click(cx, "recipient");
    let row = rweb_example_orders::db::delivery_row(1);
    let held = row.lock().await;
    h.press(cx, "enter", 1);
    assert_eq!(
        h.update(cx, |w, _| shown(w, "window")),
        Some(ControlValue::Chosen(Some("evening".into())))
    );

    // The button is busy while the server function runs, and takes no click.
    h.until(cx, "the save to start", |w, _| {
        button(w, "save") == "Saving"
    })
    .await;
    assert_eq!(h.update(cx, |w, _| button(w, "outcome")), "Saving…");
    h.click(cx, "save");
    let refused = h.update(cx, |w, _| w.active_mut().click("save").err());
    assert!(refused.is_some_and(|d| d.to_string().contains("busy")));
    drop(held);
    h.until(cx, "the save", |w, _| button(w, "outcome") == "Saved.")
        .await;
    h.frame(cx, |w, _| {
        assert_eq!(field_text(w, "recipient"), "Ada");
        assert_eq!(field_text(w, "note"), "Ring\ntwice");
    });
    assert_eq!(
        h.update(cx, |w, _| shown(w, "gift")),
        Some(ControlValue::Checked(true))
    );
}

#[gpui_kit::test]
async fn what_a_page_draws_while_its_call_waits_is_shown(cx: &mut TestAppContext) {
    for on in On::BOTH {
        let (_server, origin) = serve_on(on);
        let h = open_delivery(cx, &origin, 3).await;
        h.click(cx, "recipient");
        h.types(cx, "Edsger");
        let morning = h.update(cx, |w, _| option_id(w, "window", "morning"));
        h.click(cx, morning);
        // What the button says at the window's last notification: what its next frame draws.
        let said = Rc::new(RefCell::new(String::new()));
        let at_notice = said.clone();
        let _observing = cx.update(|cx| {
            cx.observe(&h.view, move |view, cx| {
                *at_notice.borrow_mut() = view.update(cx, |w, _| button(w, "save"));
            })
        });
        // The save waits until this drops: what is drawn before that, the page drew while its
        // call waits.
        let row = rweb_example_orders::db::delivery_row(3);
        let held = row.lock().await;
        h.click(cx, "save");
        let seen = said.clone();
        h.until(cx, "the busy button", move |_, _| {
            *seen.borrow() == "Saving"
        })
        .await;
        drop(held);
        h.until(cx, "the save", |w, _| button(w, "outcome") == "Saved.")
            .await;
        assert_eq!(h.update(cx, |w, _| button(w, "save")), "Save");
    }
}

#[gpui_kit::test]
async fn a_page_s_write_that_comes_after_more_typing_is_dropped(cx: &mut TestAppContext) {
    // What the server is to answer: the guest's call, or the page's events themselves.
    for (on, gated) in [(On::Guest, "/_rweb/rpc/"), (On::Server, "/_rweb/page")] {
        let (_server, origin, gate) = serve_gated_example(on, gated);
        let h = open_delivery(cx, &origin, 1).await;
        // The submit gives the page the note, which writes it back with its next render. Before
        // that render, the user types on and leaves the field: only the edit count can tell.
        h.click(cx, "note");
        h.types(cx, "Ring");
        h.click(cx, "save");
        h.click(cx, "note");
        h.press(cx, "end", 1);
        h.types(cx, " twice");
        h.click(cx, "title");
        h.frame(cx, |w, _| assert!(!field_focused(w, "note")));
        assert_eq!(h.update(cx, |w, _| button(w, "save")), "Save", "not yet");
        gate.add_permits(1024);
        h.until(cx, "the server's problems", |w, _| {
            button(w, "outcome").starts_with("Say who receives the order.")
        })
        .await;
        h.frame(cx, |w, _| assert_eq!(field_text(w, "note"), "Ring twice"));
        assert_eq!(
            h.update(cx, |w, _| shown(w, "note")),
            Some(rweb_view::ControlValue::Text("Ring twice".into()))
        );
    }
}

#[gpui_kit::test]
async fn text_typed_into_the_server_s_first_frame_is_the_guest_s(cx: &mut TestAppContext) {
    use rweb_browser::guest::{FramePhase, TakenBy, Takeover};
    let (_server, origin, gate) = serve_gated_guest_example();
    let h = open(cx, network());
    h.update(cx, |w, cx| {
        w.submit(&format!("{origin}/orders/1/delivery"), cx)
    });
    h.until(cx, "the server's first frame", |w, _| {
        w.active().frame_phase() == Some(FramePhase::Shown { waiting: 0 })
    })
    .await;
    h.click(cx, "recipient");
    h.types(cx, "Ad");
    h.frame(cx, |w, _| assert_eq!(field_text(w, "recipient"), "Ad"));
    gate.add_permits(1024);
    h.until(cx, "the guest to take over", |w, _| {
        matches!(w.active().frame_phase(), Some(FramePhase::TakenOver(_)))
    })
    .await;
    assert_eq!(
        h.update(cx, |w, _| w.active().frame_phase()),
        Some(FramePhase::TakenOver(Takeover::Matched {
            by: TakenBy::Guest,
            delivered: 0
        }))
    );
    // The same field, with the focus and the caret where they were.
    h.frame(cx, |w, _| assert!(field_focused(w, "recipient")));
    h.types(cx, "a");
    h.frame(cx, |w, _| assert_eq!(field_text(w, "recipient"), "Ada"));
    h.press(cx, "enter", 1);
    // The server was sent a recipient: only the delivery window is missing.
    h.until(cx, "the server's problems", |w, _| {
        button(w, "outcome").contains("Choose a delivery window.")
    })
    .await;
    assert_eq!(
        h.update(cx, |w, _| button(w, "outcome")),
        "Choose a delivery window."
    );
}

#[gpui_kit::test]
async fn a_form_is_filled_with_the_keyboard_alone(cx: &mut TestAppContext) {
    for on in On::BOTH {
        fill_with_the_keyboard(cx, on).await;
    }
}

/// The delivery form filled in and sent with no pointer after its first field, its logic
/// running `on`.
async fn fill_with_the_keyboard(cx: &mut TestAppContext, on: On) {
    use rweb_view::ControlValue;
    let (_server, origin) = serve_on(on);
    let h = open_delivery(cx, &origin, 42).await;
    // Tab goes through the controls in the page's order; Space presses the one it is on.
    h.click(cx, "recipient");
    h.types(cx, "Ada");
    h.press(cx, "tab", 1);
    h.frame(cx, |w, _| {
        assert!(field_focused(w, "note"), "Tab leaves the first field");
    });
    h.press(cx, "tab", 1);
    h.frame(cx, |w, _| {
        assert!(field_focused(w, "gift"), "and a field of several lines");
        assert_eq!(field_text(w, "note"), "");
    });
    h.press(cx, "shift-tab", 1);
    h.frame(cx, |w, _| assert!(field_focused(w, "note"), "and back"));
    h.press(cx, "shift-tab", 1);
    h.frame(cx, |w, _| assert!(field_focused(w, "recipient")));
    h.press(cx, "tab", 2);
    h.press(cx, "space", 1);
    h.press(cx, "tab", 1);
    h.press(cx, "space", 1);
    assert_eq!(
        h.update(cx, |w, _| (shown(w, "gift"), shown(w, "window"))),
        (
            Some(ControlValue::Checked(true)),
            Some(ControlValue::Chosen(Some("morning".into())))
        )
    );
    // The other two windows, then the button. Space, since Enter in a field submits too.
    h.press(cx, "tab", 3);
    h.press(cx, "space", 1);
    h.until(cx, "the save", |w, _| button(w, "outcome") == "Saved.")
        .await;
}

/// The next version of the example, driving its pages: its delivery page starts with a line of
/// news.
fn next_version() -> rweb_server::http::Server {
    use rweb::guest::{PageArgs, PageError};
    use rweb::prelude::*;
    fn with_news(args: &PageArgs, window: &mut Window, cx: &mut App) -> Result<Div, PageError> {
        let form = rweb_example_orders::orders::delivery_form(args.route_param("id")?, window, cx);
        let news = div().id("news").child("No deliveries on Sunday.");
        Ok(v_flex().child(news).child(form))
    }
    let pages = rweb_example_orders::manifest();
    let mut pages = pages.pages().iter();
    let page = *pages.find(|p| p.function == "delivery_form").unwrap();
    let bundle = rweb_example_orders::bundle().unwrap();
    let bundle = bundle.with_page(rweb::meta::PageMeta {
        first_frame: Some(with_news),
        ..page
    });
    let config = rweb_example_orders::driven_by_server(Default::default());
    rweb_server::http::Server::new(bundle, config).unwrap()
}

#[gpui_kit::test]
async fn a_field_keeps_the_keyboard_and_the_caret_when_its_page_is_started_again(
    cx: &mut TestAppContext,
) {
    let (_rt, server, _clock) = serve_driving();
    let h = open_delivery(cx, &server.origin(), 1).await;
    h.click(cx, "recipient");
    h.types(cx, "Ada");
    h.click(cx, "note");
    h.types(cx, "Ring twice");
    h.press(cx, "left", " twice".len());
    // Its server is another one now, which never had the page: the next thing it hears of starts
    // the page again. Every control of the fresh page is another node.
    server.swap(next_version());
    let note = h.update(cx, |w, cx| {
        let gift = w.active().page_node("gift").unwrap();
        w.click_page(w.tabs().id(0).unwrap(), gift, cx);
        w.active().page_node("note")
    });
    h.until(cx, "the page started again", |w, _| {
        w.active().notice() == Some(rweb_runtime::guest::STARTED_AGAIN)
            && matches!(w.active().load_state(), LoadState::Ready { .. })
    })
    .await;
    assert_ne!(h.update(cx, |w, _| w.active().page_node("note")), note);
    // The user is where they were, in the fresh page's note.
    h.frame(cx, |w, _| {
        assert!(field_focused(w, "note"));
        assert_eq!(field_text(w, "note"), "Ring twice");
        assert_eq!(field_text(w, "recipient"), "Ada");
    });
    h.types(cx, ",");
    h.frame(cx, |w, _| assert_eq!(field_text(w, "note"), "Ring, twice"));
    let text = |t: &str| Some(rweb_view::ControlValue::Text(t.into()));
    assert_eq!(h.update(cx, |w, _| shown(w, "note")), text("Ring, twice"));
    assert_eq!(
        h.update(cx, |w, _| shown(w, "gift")),
        Some(rweb_view::ControlValue::Checked(true)),
        "it was checked when the page went"
    );
    // The page the server runs now has it all: only the delivery window is missing.
    h.click(cx, "save");
    h.until(cx, "the server's problems", |w, _| {
        button(w, "outcome") == "Choose a delivery window."
    })
    .await;
}

#[gpui_kit::test]
async fn a_field_typed_in_before_its_page_runs_keeps_the_keyboard_on_a_tab_s_second_page(
    cx: &mut TestAppContext,
) {
    use rweb_browser::guest::FramePhase;
    let (_server, origin, gate) = serve_gated_guest_example();
    let h = open(cx, network());
    h.update(cx, |w, cx| w.submit(&format!("{origin}/orders/1"), cx));
    h.ready(cx).await;
    h.update(cx, |w, cx| {
        w.submit(&format!("{origin}/orders/1/delivery"), cx)
    });
    h.until(cx, "the server's first frame", |w, _| {
        w.active().frame_phase() == Some(FramePhase::Shown { waiting: 0 })
    })
    .await;
    h.click(cx, "recipient");
    h.types(cx, "Ad");
    gate.add_permits(1024);
    h.until(cx, "the guest to take over", |w, _| {
        matches!(w.active().frame_phase(), Some(FramePhase::TakenOver(_)))
    })
    .await;
    h.frame(cx, |w, _| assert!(field_focused(w, "recipient")));
    h.types(cx, "a");
    h.frame(cx, |w, _| assert_eq!(field_text(w, "recipient"), "Ada"));
}

/// The example's server, its modules' addresses answering `404` and their bytes never in a
/// page's stream, on a loopback port.
fn serve_without_module_bytes() -> (tokio::runtime::Runtime, String) {
    use hyper_util::rt::TokioIo;
    use tower::ServiceExt;
    let router = rweb_example_orders::router(&orders::server_with(
        rweb_server::http::ServerConfig::default().with_module_in_stream_limit(0),
    ));
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let listener = rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    rt.spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let router = router.clone();
            let service = hyper::service::service_fn(move |req: hyper::Request<_>| {
                let router = router.clone();
                async move {
                    if req.uri().path().starts_with("/_rweb/guest/") {
                        return Ok(axum::http::Response::builder()
                            .status(404)
                            .body(axum::body::Body::empty())
                            .unwrap());
                    }
                    router.oneshot(req.map(axum::body::Body::new)).await
                }
            });
            tokio::spawn(
                hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service),
            );
        }
    });
    (rt, origin)
}

/// The text of the active page's `status` element.
fn status(w: &mut BrowserWindow) -> String {
    button(w, "status")
}

/// The text of the element with id `id` on an interactive page.
fn button(w: &mut BrowserWindow, id: &str) -> String {
    match w.active_mut().render() {
        PageView::Page {
            output: PageOutput::Element(root),
            ..
        } => root.find(id).map(|b| b.text()).unwrap_or_default(),
        _ => String::new(),
    }
}

#[gpui_kit::test]
async fn closing_a_scene_tab_releases_its_gpu_memory(cx: &mut TestAppContext) {
    let (_server, origin) = serve_example();
    let h = open(cx, network());
    h.update(cx, |w, cx| w.submit(&format!("{origin}/showroom"), cx));
    h.ready(cx).await;
    let ledger = h.runtime.gpu_ledger(&origin);
    h.frame(cx, |_, _| ());
    let scene = h
        .update(cx, |w, _| w.scene_view().cloned())
        .expect("a scene view");
    h.until_notified(cx, &scene, "the showroom's models to load", |_, _| {
        ledger.borrow().used() > 0
    })
    .await;
    assert!(ledger.borrow().used() > 0);
    drop(scene);
    let index = h.update(cx, |w, _| w.tabs().active_index());
    cx.update_window(h.window, |_, window, cx| {
        h.view.update(cx, |w, cx| w.close_tab(index, window, cx))
    })
    .unwrap();
    h.frame(cx, |_, _| ());
    assert_eq!(
        ledger.borrow().used(),
        0,
        "the scene's models went with the tab"
    );
    assert_eq!(h.update(cx, |w, _| w.tabs().len()), 1);
}

// --- Against the scripted server ------------------------------------------------------------

const ORIGIN: &str = scripted::ORIGIN;

fn address(path: &str) -> String {
    format!("{ORIGIN}{path}")
}

/// Opens `path` on the scripted origin (plain http off loopback, which the URL bar refuses:
/// tests reach it through the tab directly).
fn go(h: &Harness, cx: &mut TestAppContext, path: &str) {
    h.update(cx, |w, cx| w.open_address(ORIGIN, path, cx));
}

/// A document page titled `title`, as its data.
fn doc_bytes(path: &str, title: &str) -> Vec<u8> {
    use rweb::data::PageData;
    use rweb::doc::{DocBlock, Document};
    let doc = Document::new()
        .title(title)
        .block(DocBlock::heading(1, title));
    scripted::data_page(path, &PageData::Document(doc))
}

/// Serves the fixture's page of route `route` at `path`, asking for `cap`, and its module.
fn serve_cap(server: &scripted::Server, path: &str, route: &str, cap: Capability) {
    fixture::serve(server, path, route, CapabilityMask::EMPTY.with(cap));
}

fn page_status(h: &Harness, cx: &mut TestAppContext) -> String {
    h.frame(cx, |w, _| {
        w.within("page")
            .find("status")
            .label()
            .unwrap_or_default()
            .to_owned()
    })
}

#[gpui_kit::test]
async fn a_failed_page_shows_why_and_retry_recovers(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    server.answer("/x", scripted::Answer::full(500, "text/plain", b"down"));
    go(&h, cx, "/x");
    h.until(cx, "the failure", |w, _| {
        matches!(w.active().load_state(), LoadState::Failed { .. })
    })
    .await;
    h.frame(cx, |w, _| {
        // The header has two words for it, the page area the rest, and nothing between them says it again.
        assert_eq!(w.find("security").label(), Some("Not loaded"));
        assert!(w.try_find("strip").is_none());
        let error = w.find("page-error").label().unwrap_or("").to_owned();
        assert!(error.contains("app.test"), "{error}");
    });
    h.frame(cx, |w, cx| w.click("page-details", cx));
    h.frame(cx, |w, _| {
        let error = w.find("page-details-text").label().unwrap_or("").to_owned();
        assert!(error.contains("500") || error.contains("down"), "{error}");
    });
    server.answer("/x", scripted::Answer::frames(&doc_bytes("/x", "Back up")));
    h.frame(cx, |w, cx| w.click("page-retry", cx));
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "Back up");
    h.frame(cx, |w, _| {
        assert_eq!(w.find("security").label(), Some("dev http"));
    });
}

#[gpui_kit::test]
async fn a_slow_response_after_another_navigation_is_dropped(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let (answer, pipe) = scripted::Answer::awaited();
    server.answer("/slow", answer);
    server.answer(
        "/fast",
        scripted::Answer::frames(&doc_bytes("/fast", "Fast")),
    );
    go(&h, cx, "/slow");
    cx.run_until_parked();
    h.frame(cx, |w, _| {
        assert_eq!(w.find("url-progress").label(), Some("connecting"));
    });
    go(&h, cx, "/fast");
    h.ready(cx).await;
    pipe.push(&doc_bytes("/slow", "Slow"));
    pipe.close();
    cx.run_until_parked();
    h.frame(cx, |_, _| ());
    assert_eq!(h.document_title(cx), "Fast");
    let url = h.update(cx, |w, _| w.active().address().map(|a| a.url()));
    assert_eq!(url.as_deref(), Some(&*address("/fast")));
}

#[gpui_kit::test]
async fn prompts_sit_in_the_chrome_and_pills_revoke(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    serve_cap(&server, "/p", "/clipboard", Capability::ClipboardRead);
    cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("from the clipboard".into())));
    go(&h, cx, "/p");
    h.ready(cx).await;

    // The prompt names the origin and the ask, above the page area.
    h.frame(cx, |w, _| {
        let prompt = w.find("prompt");
        assert_eq!(
            prompt.label(),
            Some("app.test wants to read your clipboard")
        );
        let page = w.find("page");
        assert!(prompt.bounds().bottom() <= page.bounds().top());
    });

    // Denied: the page gets an error.
    h.read_prompts(cx);
    h.frame(cx, |w, cx| w.click("prompt-deny", cx));
    h.frame(cx, |w, _| assert!(w.try_find("prompt").is_none()));
    h.frame(cx, |w, cx| w.within("page").click("read", cx));
    h.until(cx, "the denied read", |w, _| status(w).starts_with("err"))
        .await;
    assert_eq!(
        page_status(&h, cx),
        "err: the `ClipboardRead` capability was not granted"
    );

    // Asked again on the next load; allowed until quit, the read comes from the window's
    // clipboard.
    fixture::serve_page(
        &server,
        "/p",
        "/clipboard",
        CapabilityMask::EMPTY.with(Capability::ClipboardRead),
    );
    h.update(cx, |w, cx| w.reload(cx));
    h.ready(cx).await;
    h.read_prompts(cx);
    h.frame(cx, |w, cx| w.click("prompt-allow-session", cx));
    h.frame(cx, |w, cx| w.within("page").click("read", cx));
    h.until(cx, "the clipboard read", |w, _| status(w) != "idle")
        .await;
    assert_eq!(page_status(&h, cx), "from the clipboard");

    // The pill revokes; the token the page holds stops working.
    h.frame(cx, |w, cx| {
        let stop = w.find("pill-0");
        assert_eq!(stop.label(), Some("Stop allowing"));
        let says = "app.test can read your clipboard until you quit";
        assert_eq!(stop.description(), Some(says));
        w.click("pill-0", cx);
    });
    h.frame(cx, |w, _| assert!(w.try_find("pill-0").is_none()));
    h.frame(cx, |w, cx| w.within("page").click("read", cx));
    h.until(cx, "the revoked read", |w, _| status(w).starts_with("err"))
        .await;
    assert_eq!(
        page_status(&h, cx),
        "err: the `ClipboardRead` capability was revoked"
    );
}

/// The fixture's draft page, open, its logic running `on`: as its guest from the scripted
/// server, or driven by a server of the fixture's app. Also the address of its counter, and
/// what serves them.
async fn open_draft(
    cx: &mut TestAppContext,
    on: On,
) -> (Harness, String, Option<tokio::runtime::Runtime>) {
    let (h, origin, serving) = match on {
        On::Guest => {
            let server = scripted::Server::default();
            let h = open(cx, Rc::new(server.clone()));
            for path in ["/draft", "/counter"] {
                fixture::serve_page(&server, path, path, CapabilityMask::EMPTY);
            }
            fixture::serve_module(&server);
            (h, ORIGIN.to_owned(), None)
        }
        On::Server => {
            let app = rweb::manifest! {
                pages: [rweb_fixture_guest::draft, rweb_fixture_guest::counter],
                server_fns: [],
            };
            let runs = rweb::meta::Runs::Server;
            let config = rweb_server::http::ServerConfig::default()
                .with_page_runs("/draft", runs)
                .with_page_runs("/counter", runs);
            let app = rweb_server::AppBundle::new(app).unwrap();
            let server = rweb_server::http::Server::new(app, config).unwrap();
            let rt = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let origin = rt.block_on(orders::Running::start(server)).origin();
            (open(cx, network()), origin, Some(rt))
        }
    };
    h.update(cx, |w, cx| w.open_address(&origin, "/draft", cx));
    h.ready(cx).await;
    (h, origin, serving)
}

#[gpui_kit::test]
async fn a_page_writes_a_field_only_while_the_user_is_not_in_it(cx: &mut TestAppContext) {
    for on in On::BOTH {
        write_while_the_user_is_in_it(cx, on).await;
    }
}

/// The fixture's draft page, its logic running `on`, the user in its field and out of it.
async fn write_while_the_user_is_in_it(cx: &mut TestAppContext, on: On) {
    let (h, _, _server) = open_draft(cx, on).await;
    // The field starts with the page's value, and takes what the page writes next.
    h.frame(cx, |w, _| assert_eq!(field_text(w, "draft"), "first"));
    h.click(cx, "upper");
    h.until(cx, "the page's write", |w, _| button(w, "held") == "FIRST")
        .await;
    h.frame(cx, |w, _| assert_eq!(field_text(w, "draft"), "FIRST"));

    // The user is in it: what the page writes, having seen every edit, does not change it.
    h.click(cx, "draft");
    h.press(cx, "end", 1);
    h.types(cx, " one");
    h.until(cx, "the edits", |w, _| button(w, "held") == "FIRST one")
        .await;
    h.update(cx, |w, cx| {
        let upper = w.active().page_node("upper").unwrap();
        w.click_page(w.tabs().id(0).unwrap(), upper, cx);
    });
    h.until(cx, "the page's write", |w, _| {
        button(w, "held") == "FIRST ONE"
    })
    .await;
    h.frame(cx, |w, _| {
        assert!(field_focused(w, "draft"));
        assert_eq!(field_text(w, "draft"), "FIRST one");
    });
    // The caret did not move either.
    h.types(cx, "!");
    h.frame(cx, |w, _| assert_eq!(field_text(w, "draft"), "FIRST one!"));

    // A select shows its options as a list; a click chooses one.
    let large = h.update(cx, |w, _| option_id(w, "size", "l"));
    h.click(cx, large);
    assert_eq!(
        h.update(cx, |w, _| shown(w, "size")),
        Some(rweb_view::ControlValue::Chosen(Some("l".into())))
    );
}

#[gpui_kit::test]
async fn a_disabled_field_takes_no_typing_and_the_window_keeps_its_shortcuts(
    cx: &mut TestAppContext,
) {
    for on in On::BOTH {
        turn_the_field_off(cx, on).await;
    }
}

/// The fixture's draft page, its logic running `on`, turning off the field the user is in.
async fn turn_the_field_off(cx: &mut TestAppContext, on: On) {
    let (h, origin, _server) = open_draft(cx, on).await;
    // The page turns its input off while the user is in it.
    h.click(cx, "draft");
    h.press(cx, "end", 1);
    h.press(cx, "backspace", 5);
    let view = h.view.clone();
    let field = h.frame(cx, |w, cx| view.read(cx).field_with_focus(w, cx));
    let field = field.expect("the field the user is in");
    h.types(cx, "OFF");
    h.until(cx, "the input to be off", |w, _| button(w, "held") == "OFF")
        .await;
    // It is off for as long as the page has it so, and no frame asks for another one.
    let told = Rc::new(Cell::new(0));
    let count = told.clone();
    h.frame(cx, |_, _| ());
    cx.run_until_parked();
    let watch = cx.update(|cx| cx.observe(&field, move |_, _| count.set(count.get() + 1)));
    for _ in 0..3 {
        let is_off = h.frame(cx, |_, cx| field.read(cx).presentation().is_disabled());
        assert!(is_off);
        cx.run_until_parked();
    }
    assert_eq!(told.get(), 0);
    drop(watch);
    h.types(cx, "x");
    h.frame(cx, |w, _| assert_eq!(field_text(w, "draft"), "OFF"));
    // Nor does it take the caret from where that went meanwhile, wherever it is pressed.
    let all = h.frame(cx, |w, _| w.within("page").find("draft").bounds());
    let rim = gpui_kit::point(all.center().x, all.top() + px(1.5));
    for at in [all.center(), rim] {
        h.press(cx, "secondary-f", 1);
        h.frame(cx, |w, cx| {
            let button = gpui_kit::MouseButton::Left;
            let press = gpui_kit::MouseDownEvent {
                button,
                position: at,
                click_count: 1,
                ..Default::default()
            };
            let release = gpui_kit::MouseUpEvent {
                button,
                position: at,
                click_count: 1,
                ..Default::default()
            };
            w.dispatch_event(gpui_kit::InputEvent::to_platform_input(press), cx);
            w.dispatch_event(gpui_kit::InputEvent::to_platform_input(release), cx);
        });
        h.frame(cx, |w, _| assert!(!field_focused(w, "draft"), "{at:?}"));
        h.types(cx, "x");
        h.frame(cx, |w, _| assert_eq!(field_text(w, "draft"), "OFF"));
        h.press(cx, "escape", 1);
    }
    // Another page: the field that had the focus is gone, and the window's keys still work.
    h.update(cx, |w, cx| w.open_address(&origin, "/counter", cx));
    h.ready(cx).await;
    h.press(cx, "secondary-t", 1);
    assert!(h.update(cx, |w, _| w.composer_open()));
}

#[gpui_kit::test]
async fn navigator_go_moves_the_tab_to_another_origin(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    serve_cap(
        &server,
        "/nav/elsewhere",
        "/nav/{place}",
        Capability::Navigator,
    );
    server.answer_url(
        "http://localhost:4000/elsewhere",
        scripted::Answer::frames(&doc_bytes("/elsewhere", "Elsewhere")),
    );
    go(&h, cx, "/nav/elsewhere");
    h.ready(cx).await;
    let first = h.update(cx, |w, _| w.active().runtime_tab().unwrap().context().tab);
    h.frame(cx, |w, cx| w.within("page").click("go", cx));
    h.until(cx, "the other origin's page", |w, _| {
        w.active().address().map(|a| a.origin.as_str()) == Some("http://localhost:4000")
            && matches!(w.active().load_state(), LoadState::Ready { .. })
    })
    .await;
    h.frame(cx, |_, _| ());
    assert_eq!(h.document_title(cx), "Elsewhere");
    let second = h.update(cx, |w, _| w.active().runtime_tab().unwrap().context().tab);
    assert_ne!(first, second, "a new runtime tab for the new origin");
    h.frame(cx, |w, _| {
        assert_eq!(
            w.find("url").label(),
            Some("http://localhost:4000/elsewhere")
        );
    });
}

#[gpui_kit::test]
async fn shortcuts_drive_the_chrome(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    server.answer("/a", scripted::Answer::frames(&doc_bytes("/a", "A")));
    go(&h, cx, "/a");
    h.ready(cx).await;

    h.frame(cx, |w, cx| w.press("secondary-t", cx));
    assert!(h.update(cx, |w, _| w.composer_open()));
    h.frame(cx, |w, cx| w.press("escape", cx));
    assert!(!h.update(cx, |w, _| w.composer_open()));
    h.new_tab(cx);
    assert_eq!(h.update(cx, |w, _| w.tabs().len()), 2);
    // The new tab starts in the URL bar; escape leaves it.
    let typing = h.update(cx, |w, _| w.active().typing().is_text());
    assert!(typing, "a new tab focuses the URL bar");
    h.frame(cx, |w, cx| w.press("escape", cx));
    assert!(!h.update(cx, |w, _| w.active().typing().is_text()));
    h.frame(cx, |w, cx| w.press("secondary-w", cx));
    assert_eq!(h.update(cx, |w, _| w.tabs().len()), 1);
    assert_eq!(h.document_title(cx), "A");

    h.frame(cx, |w, cx| w.press("secondary-l", cx));
    let bar = h.update(cx, |w, _| w.active().url_bar());
    assert_eq!(
        bar,
        rweb_browser::urlbar::UrlBar::Editing {
            text: address("/a")
        }
    );
    h.frame(cx, |w, cx| w.press("escape", cx));

    h.frame(cx, |w, cx| w.press("secondary-alt-i", cx));
    assert!(h.update(cx, |w, _| w.devtools().is_open()));
    h.frame(cx, |w, _| assert!(w.try_find("devtools-network").is_some()));
    h.frame(cx, |w, cx| w.press("secondary-alt-i", cx));
    assert!(!h.update(cx, |w, _| w.devtools().is_open()));

    h.frame(cx, |w, cx| w.press("secondary-f", cx));
    let query = h.update(cx, |w, _| w.tabs().stage_find().query().map(str::to_owned));
    assert_eq!(query.as_deref(), Some(""), "find is open");
}

/// Native web views that stand for a backend's: whether one has the keyboard focus is set by
/// the test, and the edit commands sent to them are recorded.
#[derive(Default)]
struct FakeWebViews {
    focused: Cell<bool>,
    edits: RefCell<Vec<String>>,
}

impl NativeWebViews for FakeWebViews {
    fn attach(&self, _: &gpui_kit::Window) -> usize {
        0
    }
    fn has_focus(&self) -> bool {
        self.focused.get()
    }
    fn release_focus(&self) {
        self.focused.set(false);
    }
    fn edit(&self, command: &str) -> bool {
        self.edits.borrow_mut().push(command.to_owned());
        true
    }
}

#[gpui_kit::test]
async fn the_keyboard_focus_never_stays_in_a_field_that_is_not_drawn(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    server.answer("/a", scripted::Answer::frames(&doc_bytes("/a", "A")));
    go(&h, cx, "/a");
    h.ready(cx).await;

    // A new tab focuses its URL bar; closing it while typing there leaves the first tab, whose
    // bar is not being edited: the shortcuts still work.
    h.new_tab(cx);
    h.frame(cx, |w, cx| w.press("secondary-w", cx));
    assert_eq!(h.update(cx, |w, _| w.tabs().len()), 1);
    h.frame(cx, |w, cx| w.press("secondary-t", cx));
    assert!(
        h.update(cx, |w, _| w.composer_open()),
        "a shortcut after closing a tab from its URL bar"
    );
    // The composer's field is not drawn either once it is closed.
    h.frame(cx, |w, cx| w.press("escape", cx));
    h.frame(cx, |w, cx| w.press("secondary-w", cx));
    assert!(h.update(cx, |w, _| w.active().address().is_none()));
}

#[gpui_kit::test]
async fn shortcuts_reach_the_browser_while_a_web_view_has_the_keyboard_focus(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    server.answer("/a", scripted::Answer::frames(&doc_bytes("/a", "A")));
    go(&h, cx, "/a");
    h.ready(cx).await;
    let native = Rc::new(FakeWebViews::default());
    let n: Rc<dyn NativeWebViews> = native.clone();
    let view = h.view.clone();
    cx.update_window(h.window, |_, window, cx| {
        view.update(cx, |w, cx| w.set_native_web_views(n, window, cx))
    })
    .unwrap();

    // GPUI's focus is in the URL bar when the web view takes the keyboard focus (a click in
    // the page): command-T still opens the composer, and its field has the focus.
    h.frame(cx, |w, cx| w.press("secondary-l", cx));
    assert!(!native.focused.get(), "the URL bar takes the focus back");
    h.frame(cx, |_, _| {});
    native.focused.set(true);
    h.frame(cx, |w, cx| w.press("secondary-t", cx));
    h.frame(cx, |_, _| {});
    assert!(h.update(cx, |w, _| w.composer_open()));
    assert!(!native.focused.get(), "it takes the focus back too");
    let field = h.update(cx, |w, _| w.composer_field()).expect("it is open");
    let focus = cx.update(|cx| gpui_kit::Focusable::focus_handle(&field, cx));
    let has_it = h.frame(cx, |w, _| focus.is_focused(w));
    assert!(has_it, "what is typed next is typed in it");
    h.frame(cx, |w, cx| w.press("escape", cx));
    assert!(!h.update(cx, |w, _| w.composer_open()));

    // An edit key goes on to the web view.
    h.frame(cx, |w, cx| w.press("secondary-l", cx));
    h.frame(cx, |_, _| {});
    native.focused.set(true);
    h.frame(cx, |w, cx| w.press("secondary-c", cx));
    cx.run_until_parked();
    assert_eq!(*native.edits.borrow(), ["Copy"]);
    // The chrome takes the focus back on a click: the next key is the browser's own.
    h.frame(cx, |w, cx| w.press("escape", cx));
    assert!(!h.update(cx, |w, _| w.active().typing().is_text()));
}

#[gpui_kit::test]
async fn a_smoke_run_reports_once_after_drawing_the_settled_page(cx: &mut TestAppContext) {
    use rweb_browser::cli::{SmokeLine, SmokeNext, SmokeOutcome};
    use std::cell::RefCell;

    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    server.answer("/a", scripted::Answer::frames(&doc_bytes("/a", "A")));
    let lines: Rc<RefCell<Vec<SmokeLine>>> = Rc::default();
    let sink = lines.clone();
    h.update(cx, |w, cx| {
        // The scripted origin is plain http off loopback, which the URL bar refuses: that is
        // reported at once.
        w.smoke(
            vec![address("/a")],
            rweb_browser::cli::SmokeLoads::Typed,
            None,
            Duration::from_secs(30),
            Box::new(move |l| sink.borrow_mut().push(l.clone())),
            cx,
        )
    });
    let refused = lines.borrow().clone();
    assert!(
        matches!(&refused[..], [SmokeLine { outcome: SmokeOutcome::Failed(reason), next: SmokeNext::Exit(1), .. }] if reason.contains("http")),
        "{refused:?}"
    );

    // A served page: reported once, after the load settles, as drawn.
    let h = open(cx, Rc::new(server.clone()));
    server.answer_url(
        "http://localhost:4000/a",
        scripted::Answer::frames(&doc_bytes("/a", "A")),
    );
    let lines: Rc<RefCell<Vec<SmokeLine>>> = Rc::default();
    let sink = lines.clone();
    h.update(cx, |w, cx| {
        w.smoke(
            vec!["localhost:4000/a".into()],
            rweb_browser::cli::SmokeLoads::Typed,
            None,
            Duration::from_secs(30),
            Box::new(move |l| sink.borrow_mut().push(l.clone())),
            cx,
        )
    });
    h.ready(cx).await;
    cx.run_until_parked();
    let drawn = lines.borrow().clone();
    assert!(
        matches!(&drawn[..], [SmokeLine { outcome: SmokeOutcome::Drawn { state, .. }, next: SmokeNext::Exit(0), .. }] if state == "ready"),
        "{drawn:?}"
    );
    // The line names the URL as it was given.
    let line = drawn[0].text();
    assert!(line.starts_with("ok localhost:4000/a ready "), "{line}");
}

#[gpui_kit::test]
async fn a_smoke_run_over_several_urls_loads_each_in_turn_in_one_tab(cx: &mut TestAppContext) {
    use rweb_browser::cli::{SmokeLine, SmokeNext, SmokeOutcome};
    use std::cell::RefCell;

    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    for (path, title) in [("/a", "A"), ("/b", "B")] {
        server.answer_url(
            &format!("http://localhost:4000{path}"),
            scripted::Answer::frames(&doc_bytes(path, title)),
        );
    }
    let lines: Rc<RefCell<Vec<SmokeLine>>> = Rc::default();
    let sink = lines.clone();
    h.update(cx, |w, cx| {
        w.smoke(
            vec!["localhost:4000/a".into(), "localhost:4000/b".into()],
            rweb_browser::cli::SmokeLoads::Typed,
            None,
            Duration::from_secs(30),
            Box::new(move |l| sink.borrow_mut().push(l.clone())),
            cx,
        )
    });
    let seen = lines.clone();
    h.until(cx, "both smoke lines", move |_, _| seen.borrow().len() == 2)
        .await;
    let lines = lines.borrow().clone();
    let texts: Vec<String> = lines.iter().map(SmokeLine::text).collect();
    assert!(
        texts[0].starts_with("ok localhost:4000/a ready "),
        "{texts:?}"
    );
    assert!(
        texts[1].starts_with("ok localhost:4000/b ready "),
        "{texts:?}"
    );
    assert!(
        matches!(&lines[0].next, SmokeNext::Load { index: 1, url } if url == "localhost:4000/b"),
        "{lines:?}"
    );
    assert_eq!(lines[1].next, SmokeNext::Exit(0));
    assert!(
        lines
            .iter()
            .all(|l| matches!(l.outcome, SmokeOutcome::Drawn { .. }))
    );
    // One tab, now showing the second page.
    assert_eq!(h.update(cx, |w, _| w.tabs().len()), 1);
    assert_eq!(h.document_title(cx), "B");
}

/// A document's stream with `flags`: page data (what a navigation of a runtime that draws
/// documents gets) or frame-only (what a fetch ahead gets).
fn data_stream(
    flags: rweb_protocol::frame::StreamFlags,
    path: &str,
    title: &str,
    link: Option<&str>,
) -> Vec<u8> {
    use rweb::data::PageData;
    use rweb::doc::{DocBlock, Document, InlineSpan};
    use rweb_protocol::frame::Compressed;
    use rweb_protocol::payload::RouteHeader;
    use rweb_protocol::{Frame, FrameEncoder};
    let mut doc = Document::new()
        .title(title)
        .block(DocBlock::heading(1, title));
    if let Some(href) = link {
        doc = doc.block(DocBlock::paragraph([InlineSpan::link(href, "next")]));
    }
    let mut enc = FrameEncoder::new(flags);
    enc.push(&Frame::RouteHeader(RouteHeader {
        target: path.to_owned(),
        capabilities: CapabilityMask::EMPTY,
    }))
    .unwrap();
    let raw = PageData::Document(doc).encode().unwrap();
    enc.push(&Frame::Document(Compressed {
        uncompressed_len: raw.len() as u32,
        bytes: zstd::encode_all(&raw[..], 3).unwrap(),
    }))
    .unwrap();
    enc.finish().unwrap()
}

#[gpui_kit::test]
async fn following_a_link_fetched_ahead_draws_it_before_its_load_answers(cx: &mut TestAppContext) {
    use rweb_browser::guest::{FramePhase, TakenBy, Takeover};
    use rweb_protocol::frame::StreamFlags;
    use rweb_protocol::http;
    use rweb_runtime::ahead::{AheadLimits, AheadPhase};

    let server = scripted::Server::default();
    server.answer(
        "/a",
        scripted::Answer::frames(&data_stream(StreamFlags::PAGE_DATA, "/a", "A", Some("/b"))),
    );
    // The fetch ahead's answer, then the load's, which the test feeds.
    server.answer(
        "/b",
        scripted::Answer::frames(&data_stream(StreamFlags::FRAME_ONLY, "/b", "B", None)),
    );
    let (load, body) = scripted::Answer::fed();
    server.answer("/b", load);
    // Nothing held here expires by time.
    let limits = RuntimeLimits::DEFAULT
        .with_ahead(AheadLimits::DEFAULT.with_lifetime(Duration::from_secs(86_400)));
    let h = open_limited(cx, Rc::new(server.clone()), limits);
    go(&h, cx, "/a");
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "A");

    // The pointer rests on the link (as the document view reports it): after the rest, its
    // answer is fetched ahead, marked as such.
    let document = h.update(cx, |w, _| w.document_view().cloned().unwrap());
    document.update(cx, |_, cx| {
        cx.emit(DocumentFlowEvent::LinkHovered {
            href: Some("/b".into()),
        })
    });
    // The window's wait starts (its timer is set when its task first runs).
    cx.run_until_parked();
    assert_eq!(server.requests_to("/b"), 0, "nothing before the rest");
    cx.executor().advance_clock(Duration::from_millis(100));
    h.until(cx, "the link's answer to be held", |w, _| {
        w.active()
            .ahead()
            .iter()
            .any(|e| matches!(e.phase, AheadPhase::Held { .. }))
    })
    .await;
    let ahead = server.requests.borrow().last().cloned().unwrap();
    assert!(ahead.url.ends_with("/b"));
    assert!(
        ahead
            .headers
            .iter()
            .any(|(k, v)| k == http::HEADER_PURPOSE && v == http::PURPOSE_AHEAD),
        "{:?}",
        ahead.headers
    );

    // Following it draws the held page at once; the one request since is the load's own,
    // still unanswered.
    h.update(cx, |w, cx| w.click_link("/b", cx));
    h.frame(cx, |_, _| ());
    assert_eq!(h.document_title(cx), "B");
    assert_eq!(server.requests_to("/b"), 2);
    assert_eq!(
        h.update(cx, |w, _| w.active().frame_phase()),
        Some(FramePhase::Ahead { waiting: 0 })
    );

    // The load answers the same page: it takes over, nothing replaced.
    body.push(&data_stream(StreamFlags::PAGE_DATA, "/b", "B", None));
    body.close();
    h.until(cx, "the load to take over", |w, _| {
        matches!(w.active().frame_phase(), Some(FramePhase::TakenOver(_)))
    })
    .await;
    assert_eq!(
        h.update(cx, |w, _| w.active().frame_phase()),
        Some(FramePhase::TakenOver(Takeover::Matched {
            by: TakenBy::Load,
            delivered: 0
        }))
    );
    assert_eq!(h.update(cx, |w, _| w.active().frames_replaced()), 0);
    assert_eq!(h.document_title(cx), "B");
    assert_eq!(server.requests_to("/b"), 2);
}

/// The scripted server's fetcher, writing down the origins the window connects to ahead.
#[derive(Clone, Default)]
struct Connects {
    server: scripted::Server,
    ahead: Rc<RefCell<Vec<String>>>,
}

impl Fetcher for Connects {
    fn fetch(
        &self,
        request: rweb_runtime::transport::Request,
    ) -> LocalFuture<Result<rweb_runtime::transport::Response, rweb_runtime::transport::FetchError>>
    {
        self.server.fetch(request)
    }

    fn connect_ahead(
        &self,
        url: &str,
    ) -> LocalFuture<Result<(), rweb_runtime::transport::NotConnected>> {
        self.ahead.borrow_mut().push(url.to_owned());
        Box::pin(async { Ok(()) })
    }
}

#[gpui_kit::test]
async fn resting_on_a_link_elsewhere_and_typing_a_known_address_connect_ahead(
    cx: &mut TestAppContext,
) {
    let net = Connects::default();
    net.server.answer_url(
        "http://localhost:4000/a",
        scripted::Answer::frames(&doc_bytes("/a", "A")),
    );
    let h = open(cx, Rc::new(net.clone()));
    h.update(cx, |w, cx| w.submit("localhost:4000/a", cx));
    h.ready(cx).await;
    let hover = |cx: &mut TestAppContext, href: Option<&str>| {
        let href = href.map(str::to_owned);
        let document = h.update(cx, |w, _| w.document_view().cloned().unwrap());
        document.update(cx, |_, cx| cx.emit(DocumentFlowEvent::LinkHovered { href }));
        // The window's wait starts (its timer is set when its task first runs).
        cx.run_until_parked();
    };
    let rest = |cx: &mut TestAppContext| {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
    };

    // The pointer passes over a link, then rests on it.
    hover(cx, Some("https://other.example/x"));
    hover(cx, None);
    rest(cx);
    assert!(net.ahead.borrow().is_empty(), "it only passed over");
    hover(cx, Some("https://other.example/x"));
    assert!(net.ahead.borrow().is_empty(), "nothing before the rest");
    rest(cx);
    assert_eq!(net.ahead.take(), ["https://other.example"]);

    // Focusing the URL bar says nothing of where the user goes; typing an address does, once
    // it is one the user was at.
    h.frame(cx, |w, cx| w.press("secondary-l", cx));
    h.frame(cx, |w, cx| w.press("secondary-a", cx));
    assert!(net.ahead.borrow().is_empty(), "nothing is typed yet");
    h.types(cx, "localhost:400");
    assert!(net.ahead.borrow().is_empty(), "no page of it was shown");
    h.types(cx, "0");
    assert_eq!(net.ahead.take(), ["http://localhost:4000"]);
    let typed = h.update(cx, |w, _| w.active().typing().clone());
    let text = "localhost:4000".to_owned();
    assert_eq!(typed, rweb_browser::urlbar::Typing::Text { text });
}

#[gpui_kit::test]
async fn a_page_driven_by_its_server_end_to_end(cx: &mut TestAppContext) {
    let (_rt, server, clock) = serve_driving();
    let origin = server.origin();
    let h = open(cx, network());
    h.update(cx, |w, cx| {
        w.submit(&format!("{origin}/orders/1/actions"), cx)
    });
    h.ready(cx).await;
    assert_eq!(h.update(cx, |w, _| status(w)), "Order #1");

    // A real click goes up to the server; what it draws shows.
    h.frame(cx, |w, cx| w.within("page").click("refresh", cx));
    h.until(cx, "the server's answer", |w, _| status(w).contains("Ada"))
        .await;
    h.ready(cx).await;

    // Devtools say who drives it, and the exchange; no module came or was asked for.
    h.toggle_devtools(cx);
    h.frame(cx, |w, _| {
        let network = w.find("devtools-network").label().unwrap_or("").to_owned();
        assert!(network.contains("  events  "), "{network}");
        assert!(!network.contains(" guest module "), "{network}");
        assert!(!network.contains("/_rweb/guest/"), "{network}");
        let stats = w.find("devtools-stats").label().unwrap_or("").to_owned();
        assert!(stats.contains("page: driven by its server"), "{stats}");
    });
    h.toggle_devtools(cx);

    // Its server lets it go: a click loads it again, with a notice, and it works.
    clock.advance(Duration::from_secs(60 * 60));
    h.frame(cx, |w, cx| w.within("page").click("refresh", cx));
    h.until(cx, "the page started again", |w, _| {
        w.active().notice() == Some(rweb_runtime::guest::STARTED_AGAIN)
            && matches!(w.active().load_state(), LoadState::Ready { .. })
    })
    .await;
    assert_eq!(h.update(cx, |w, _| status(w)), "Order #1");
    h.frame(cx, |w, cx| w.within("page").click("refresh", cx));
    h.until(cx, "the server's answer", |w, _| status(w).contains("Ada"))
        .await;
}

#[gpui_kit::test]
async fn a_page_changes_in_the_window_with_nothing_done_in_it(cx: &mut TestAppContext) {
    static NEXT_PARCEL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(821);
    let id = NEXT_PARCEL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (_rt, server, clock) = serve_driving();
    let url = format!("{}/orders/{id}/parcel", server.origin());
    let h = open(cx, network());
    h.update(cx, |w, cx| w.submit(&url, cx));
    h.ready(cx).await;
    // Wait until the page's initial exchange ended and it watches on a held request, so the
    // change below cannot arrive inside that first answer.
    h.until(cx, "the page watches", |w, _| {
        w.active().guest_page().is_some_and(|p| p.watches())
            && matches!(w.active().load_state(), LoadState::Ready { .. })
    })
    .await;
    let says = |w: &mut BrowserWindow, step: &str| page_text(w).contains(step);
    assert!(h.update(cx, |w, _| says(w, "Waiting to be packed.")));
    rweb_example_orders::db::move_parcel(id);
    h.until(cx, "the parcel's step", |w, _| says(w, "Packed."))
        .await;
    // It is no work of the page's: the tab does not load.
    assert!(matches!(
        h.update(cx, |w, _| w.active().load_state()),
        LoadState::Ready { .. }
    ));

    // Behind another tab it is left as it is; in front again it shows what it missed.
    h.new_tab(cx);
    clock.advance(Duration::from_secs(1));
    rweb_example_orders::db::move_parcel(id);
    h.press(cx, "secondary-w", 1);
    h.until(cx, "the parcel's next step", |w, _| says(w, "On its way."))
        .await;

    // Its button works while a request waits for the next change.
    h.click(cx, "move");
    h.until(cx, "the click's answer", |w, _| says(w, "Delivered."))
        .await;
}

/// The text the active page shows, in the tree's order.
fn page_text(w: &BrowserWindow) -> String {
    let Some(page) = w.active().guest_page() else {
        return String::new();
    };
    let tree = page.tree();
    let texts = tree.walk().filter_map(|(_, n, _)| n.text());
    texts.collect::<Vec<_>>().join("|")
}

/// A page written in TypeScript and driven by a Node server (`examples/node-pages`): the window
/// draws it, and clicks and keys act on it as on any other. `tests/node_pages.rs` says how to
/// run it.
#[gpui_kit::test]
#[ignore = "needs Node and the built TypeScript package; see tests/node_pages.rs"]
async fn a_page_driven_by_a_node_server_in_the_window(cx: &mut TestAppContext) {
    let server = node::NodeServer::start(&[]);
    let h = open(cx, network());
    h.update(cx, |w, cx| {
        w.submit(&format!("http://{}/basket", server.addr), cx)
    });
    h.ready(cx).await;
    assert!(
        h.update(cx, |w, _| page_text(w))
            .contains("Clicked 0 times")
    );

    h.click(cx, "add-one");
    h.until(cx, "the click's answer", |w, _| {
        page_text(w).contains("Clicked 1 times")
    })
    .await;

    // Typed into the form, sent by Enter.
    h.click(cx, "name");
    h.types(cx, "Milk");
    h.press(cx, "enter", 1);
    h.until(cx, "the new item", |w, _| page_text(w).contains("Milk"))
        .await;
    // The same again: the page says what is wrong with it.
    h.press(cx, "enter", 1);
    h.until(cx, "what is wrong", |w, _| {
        page_text(w).contains("Milk is in the basket already.")
    })
    .await;

    h.toggle_devtools(cx);
    h.frame(cx, |w, _| {
        let network = w.find("devtools-network").label().unwrap_or("").to_owned();
        assert!(!network.contains(" guest module "), "{network}");
        let stats = w.find("devtools-stats").label().unwrap_or("").to_owned();
        assert!(stats.contains("page: driven by its server"), "{stats}");
    });
    h.toggle_devtools(cx);

    // It refuses someone who is not signed in, and says so.
    h.click(cx, "empty");
    h.until(cx, "the refusal", |w, _| {
        matches!(
            w.active().guest_phase(),
            Some(rweb_browser::guest::GuestPhase::Stopped(_))
        )
    })
    .await;
    let phase = h.update(cx, |w, _| format!("{:?}", w.active().guest_phase()));
    assert!(phase.contains("Sign in to empty the basket."), "{phase}");

    // A link is the browser's to follow, also on a page that stopped.
    h.frame(cx, |w, cx| w.within("page").click("to-note", cx));
    h.until(cx, "the page the link leads to", |w, _| {
        page_text(w).contains("Nothing kept yet.")
    })
    .await;
}

/// The 3D page of the same server: the window takes its scene, and loads the models it names from
/// that server.
#[gpui_kit::test]
#[ignore = "needs Node and the built TypeScript package; see tests/node_pages.rs"]
async fn a_scene_of_a_node_server_in_the_window(cx: &mut TestAppContext) {
    use rweb_3d::loading::Phase;

    let server = node::NodeServer::start(&[]);
    let h = open(cx, network());
    h.update(cx, |w, cx| {
        w.submit(&format!("http://{}/showroom", server.addr), cx)
    });
    h.ready(cx).await;
    h.frame(cx, |_, _| ());
    let scene = h
        .update(cx, |w, _| w.scene_view().cloned())
        .expect("a scene view");
    let phases = |cx: &gpui_kit::App| scene.read(cx).viewport().store().phases();
    h.until_notified(cx, &scene, "the showroom's models to load", |_, cx| {
        phases(cx)
            .iter()
            .all(|(_, phase)| matches!(phase, Phase::Ready | Phase::Failed))
    })
    .await;
    let ready = |src: &str| (src.to_owned(), Phase::Ready);
    assert_eq!(
        cx.read(phases),
        [ready("/models/floor.glb"), ready("/models/parcel.glb")]
    );
    let clean = cx.read(|cx| scene.read(cx).viewport().scene().cloned());
    let written = rweb_example_orders::showroom::showroom_page();
    assert_eq!(clean, Some(rweb_3d::draw::CleanScene::new(&written)));
}

#[gpui_kit::test]
async fn a_smoke_run_that_clicks_waits_for_the_answer(cx: &mut TestAppContext) {
    use rweb_browser::cli::{SmokeLine, SmokeOutcome};

    let (_rt, server, _clock) = serve_driving();
    let origin = server.origin();
    let h = open(cx, network());
    let lines: Rc<RefCell<Vec<SmokeLine>>> = Rc::default();
    let sink = lines.clone();
    h.update(cx, |w, cx| {
        w.smoke(
            vec![format!("{origin}/orders/1/actions")],
            rweb_browser::cli::SmokeLoads::Typed,
            Some("refresh".into()),
            Duration::from_secs(30),
            Box::new(move |l| sink.borrow_mut().push(l.clone())),
            cx,
        )
    });
    let seen = lines.clone();
    h.until(cx, "the smoke line", move |_, _| !seen.borrow().is_empty())
        .await;
    let lines = lines.borrow().clone();
    assert!(
        matches!(
            &lines[..],
            [SmokeLine {
                outcome: SmokeOutcome::Drawn { click: Some(_), .. },
                ..
            }]
        ),
        "{lines:?}"
    );
    assert!(h.update(cx, |w, _| status(w)).contains("Ada"));
}

// --- Text, links and images of an interactive page --------------------------------------------

/// Whether an element of the page's image `id` with id `part` is drawn: `rweb-pixels`, or
/// `rweb-alt`.
fn image_draws(w: &mut gpui_kit::Window, id: &'static str, part: &'static str) -> bool {
    w.within("page").within(id).try_find(part).is_some()
}

/// Opens the fixture's page of links and pictures on `server`, which answers every request but
/// the page's as the test told it to.
async fn open_links(cx: &mut TestAppContext, server: &scripted::Server) -> Harness {
    open_links_over(cx, server, Rc::new(server.clone())).await
}

/// [`open_links`], through `fetcher`, which asks `server`.
async fn open_links_over(
    cx: &mut TestAppContext,
    server: &scripted::Server,
    fetcher: Rc<dyn Fetcher>,
) -> Harness {
    use rweb_runtime::ahead::AheadLimits;
    fixture::serve(server, "/links", "/links", CapabilityMask::EMPTY);
    // Nothing held here expires by time.
    let limits = RuntimeLimits::DEFAULT
        .with_ahead(AheadLimits::DEFAULT.with_lifetime(Duration::from_secs(86_400)));
    let h = open_limited(cx, fetcher, limits);
    go(&h, cx, "/links");
    h.ready(cx).await;
    // The frame that shows it asks for its images: what this server answers at once is there.
    h.frame(cx, |_, _| ());
    cx.run_until_parked();
    h
}

/// The paths asked for ahead, in order; every request made was to the page's origin.
fn asked_ahead(server: &scripted::Server) -> Vec<String> {
    use rweb_protocol::http;
    let requests = server.requests.borrow();
    for r in requests.iter() {
        assert!(r.url.starts_with(ORIGIN), "{} was asked for", r.url);
    }
    requests
        .iter()
        .filter(|r| {
            r.headers
                .iter()
                .any(|(k, v)| k == http::HEADER_PURPOSE && v == http::PURPOSE_AHEAD)
        })
        .map(|r| r.url[ORIGIN.len()..].to_owned())
        .collect()
}

#[gpui_kit::test]
async fn a_link_of_a_page_is_followed_by_the_window_and_the_page_is_told_nothing(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let h = open_links(cx, &server).await;
    let guest = h.update(cx, |w, _| w.active().guest_page().unwrap());

    // A click on the box around the text is the page's: an event waits for it.
    h.frame(cx, |w, cx| {
        w.within("page")
            .click_at("box", gpui_kit::point(px(2.), px(2.)), cx);
        assert!(guest.has_work(), "the click is sent to the page");
    });
    h.until(cx, "the count", |w, _| button(w, "n") == "1").await;
    assert!(!guest.has_work());

    // A click on a link in it is not, also on one that leads nowhere: the page stays, and is
    // told nothing.
    h.frame(cx, |w, cx| {
        w.within("page").click("write", cx);
        assert!(!guest.has_work(), "the page is told nothing");
    });
    assert_eq!(h.update(cx, |w, _| button(w, "n")), "1");

    // One that leads somewhere is followed, and nothing is sent.
    let (answer, body) = scripted::Answer::fed();
    server.answer("/b", answer);
    h.frame(cx, |w, cx| {
        w.within("page").click("next", cx);
        assert!(!guest.has_work(), "the page is told nothing");
    });
    body.push(&doc_bytes("/b", "B"));
    body.close();
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "B");

    // It is a navigation as any other: it has its place in the history.
    fixture::serve_page(&server, "/links", "/links", CapabilityMask::EMPTY);
    h.update(cx, |w, cx| w.back(cx));
    h.ready(cx).await;
    assert_eq!(h.update(cx, |w, _| button(w, "n")), "0");
    let guest = h.update(cx, |w, _| w.active().guest_page().unwrap());

    // With the keyboard: Tab reaches the links in their order, and Enter follows one.
    h.frame(cx, |w, cx| {
        w.within("page")
            .click_at("box", gpui_kit::point(px(2.), px(2.)), cx)
    });
    h.until(cx, "the count", |w, _| button(w, "n") == "1").await;
    // The three links in the text, and the card.
    h.press(cx, "tab", 4);
    server.answer("/c", scripted::Answer::frames(&doc_bytes("/c", "C")));
    h.frame(cx, |w, cx| {
        w.press("enter", cx);
        assert!(!guest.has_work(), "the page is told nothing");
    });
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "C");

    // Clicked by its name, as a smoke run clicks, it is followed too.
    fixture::serve_page(&server, "/links", "/links", CapabilityMask::EMPTY);
    h.update(cx, |w, cx| w.back(cx));
    h.ready(cx).await;
    server.answer("/b", scripted::Answer::frames(&doc_bytes("/b", "B again")));
    h.update(cx, |w, cx| w.click_active_page("next", cx));
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "B again");
}

#[gpui_kit::test]
async fn the_links_in_view_of_a_page_are_fetched_ahead_and_followed_at_once(
    cx: &mut TestAppContext,
) {
    use rweb_browser::guest::{FramePhase, TakenBy, Takeover};
    use rweb_protocol::frame::StreamFlags;
    use rweb_runtime::ahead::AheadPhase;

    let server = scripted::Server::default();
    for path in ["/b", "/c"] {
        let ahead = data_stream(StreamFlags::FRAME_ONLY, path, path, None);
        server.answer(path, scripted::Answer::frames(&ahead));
    }
    let (load, body) = scripted::Answer::fed();
    server.answer("/b", load);
    let h = open_links(cx, &server).await;
    assert_eq!(asked_ahead(&server), Vec::<String>::new());

    // Once the page was left alone, its links in view on its own origin are fetched ahead, in
    // its order; the one to another origin never is, nor the one below what is in view.
    cx.executor().advance_clock(Duration::from_millis(500));
    h.until(cx, "both answers to be held", |w, _| {
        let held = |e: &rweb_runtime::ahead::AheadEntry| matches!(e.phase, AheadPhase::Held { .. });
        w.active().ahead().iter().filter(|e| held(e)).count() == 2
    })
    .await;
    assert_eq!(asked_ahead(&server), ["/b", "/c"]);

    // Following one draws it at once: the one request since is the load's own, unanswered.
    h.frame(cx, |w, cx| w.within("page").click("next", cx));
    h.frame(cx, |_, _| ());
    assert_eq!(h.document_title(cx), "/b");
    assert_eq!(server.requests_to("/b"), 2);
    assert_eq!(
        h.update(cx, |w, _| w.active().frame_phase()),
        Some(FramePhase::Ahead { waiting: 0 })
    );
    body.push(&data_stream(StreamFlags::PAGE_DATA, "/b", "/b", None));
    body.close();
    h.until(cx, "the load to take over", |w, _| {
        matches!(w.active().frame_phase(), Some(FramePhase::TakenOver(_)))
    })
    .await;
    assert_eq!(
        h.update(cx, |w, _| w.active().frame_phase()),
        Some(FramePhase::TakenOver(Takeover::Matched {
            by: TakenBy::Load,
            delivered: 0
        }))
    );
}

#[gpui_kit::test]
async fn a_scene_has_no_links_of_the_document_before_it(cx: &mut TestAppContext) {
    use rweb::data::PageData;
    use rweb_protocol::frame::StreamFlags;
    let server = scripted::Server::default();
    let doc = data_stream(StreamFlags::PAGE_DATA, "/doc", "Doc", Some("/b"));
    server.answer("/doc", scripted::Answer::frames(&doc));
    let camera = rweb::scene::Camera3d::perspective(45.0);
    let scene = PageData::Scene(Box::new(rweb::scene::Scene3dDesc::new(camera)));
    server.answer(
        "/scene",
        scripted::Answer::frames(&scripted::data_page("/scene", &scene)),
    );
    let h = open(cx, Rc::new(server.clone()));
    for path in ["/doc", "/scene"] {
        go(&h, cx, path);
        h.ready(cx).await;
        h.frame(cx, |_, _| ());
    }
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    assert_eq!(asked_ahead(&server), Vec::<String>::new());
}

#[gpui_kit::test]
async fn a_link_the_pointer_rests_on_is_fetched_ahead_or_connected_to(cx: &mut TestAppContext) {
    use rweb_protocol::frame::StreamFlags;
    use rweb_runtime::ahead::AheadPhase;

    let server = scripted::Server::default();
    server.answer(
        "/c",
        scripted::Answer::frames(&data_stream(StreamFlags::FRAME_ONLY, "/c", "C", None)),
    );
    let net = Connects {
        server: server.clone(),
        ahead: Rc::default(),
    };
    let h = open_links_over(cx, &server, Rc::new(net.clone())).await;

    // Passing over a link is not resting on it.
    let hover = |cx: &mut TestAppContext, id: &'static str| {
        h.frame(cx, |w, cx| w.within("page").hover(id, cx));
        cx.run_until_parked();
    };
    let wait = |cx: &mut TestAppContext, ms| {
        cx.executor().advance_clock(Duration::from_millis(ms));
        cx.run_until_parked();
    };
    hover(cx, "next");
    wait(cx, 40);
    hover(cx, "away");
    wait(cx, 40);
    assert!(net.ahead.borrow().is_empty(), "nothing before the rest");
    // Resting on one to another origin opens a connection to it: nothing is asked of it.
    wait(cx, 60);
    assert_eq!(net.ahead.take(), ["https://elsewhere.test"]);
    hover(cx, "next");
    wait(cx, 40);
    // The wait is for the link the pointer is on, whichever of the two says so first.
    hover(cx, "card");
    wait(cx, 60);
    assert_eq!(asked_ahead(&server), Vec::<String>::new());
    wait(cx, 40);
    assert_eq!(asked_ahead(&server), ["/c"]);
    h.until(cx, "the card's answer to be held", |w, _| {
        w.active()
            .ahead()
            .iter()
            .any(|e| e.path == "/c" && matches!(e.phase, AheadPhase::Held { .. }))
    })
    .await;
    assert!(
        net.ahead.borrow().is_empty(),
        "the page's own origin is asked"
    );
}

#[gpui_kit::test]
async fn an_image_has_its_box_before_its_bytes_and_its_text_when_it_cannot_be_shown(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let (dot, body) = scripted::Answer::fed();
    server.answer("/dot.png", dot);
    server.answer(
        "/broken.png",
        scripted::Answer::full(200, "image/png", b"<svg onload='x()'/>"),
    );
    let h = open_links(cx, &server).await;
    let ledger = h.runtime.gpu_ledger(ORIGIN);
    let bounds = |cx: &mut TestAppContext| {
        h.frame(cx, |w, _| {
            ["dot", "broken", "elsewhere", "card"].map(|id| w.within("page").find(id).bounds())
        })
    };
    // Its box is there, empty, and it is an image to assistive technology.
    assert_eq!(server.requests_to("/broken.png"), 1);
    assert_eq!(server.requests_to("/dot.png"), 1);
    let before = bounds(cx);
    for b in &before[..3] {
        assert_eq!(b.size, size(px(60.), px(40.)));
    }
    h.frame(cx, |w, _| {
        let image = w.within("page").find("dot");
        assert_eq!(image.role(), Some(gpui_kit::Role::Image));
        assert_eq!(image.label(), Some("A dot"));
        assert!(!image_draws(w, "dot", "rweb-pixels"));
        assert!(!image_draws(w, "dot", "rweb-alt"));
        // One on another origin is never asked for: its text stands in its box.
        assert!(image_draws(w, "elsewhere", "rweb-alt"));
    });
    assert_eq!(ledger.borrow().used(), 0);

    // Its bytes come: its pixels are drawn in the same box, and charged for.
    body.push(&rweb_3d::glb::png(6, 4, &[200; 6 * 4 * 4]));
    body.close();
    cx.run_until_parked();
    assert!(ledger.borrow().used() > 0);
    h.frame(cx, |w, _| {
        assert!(image_draws(w, "dot", "rweb-pixels"));
        assert!(!image_draws(w, "dot", "rweb-alt"));
        assert!(image_draws(w, "broken", "rweb-alt"));
        assert!(!image_draws(w, "broken", "rweb-pixels"));
    });
    assert_eq!(bounds(cx), before, "nothing moved");
    asked_ahead(&server);

    // Devtools say which could not be shown, and why.
    h.toggle_devtools(cx);
    h.frame(cx, |w, _| {
        let stats = w.find("devtools-stats").label().unwrap_or("").to_owned();
        assert!(stats.contains("image /broken.png: not shown: "), "{stats}");
        assert!(
            stats.contains("image https://elsewhere.test/dot.png: not shown: "),
            "{stats}"
        );
        assert!(!stats.contains("image /dot.png"), "{stats}");
    });
    h.toggle_devtools(cx);

    // The page no longer shows it: its memory is given back.
    h.frame(cx, |w, cx| {
        w.within("page")
            .click_at("box", gpui_kit::point(px(2.), px(2.)), cx)
    });
    h.until(cx, "the count", |w, _| button(w, "n") == "1").await;
    h.frame(cx, |_, _| ());
    assert_eq!(ledger.borrow().used(), 0);
}

#[gpui_kit::test]
async fn an_image_over_a_bound_is_its_text_and_a_page_left_takes_its_images_with_it(
    cx: &mut TestAppContext,
) {
    // Its bytes are over the limit.
    let server = scripted::Server::default();
    let png = rweb_3d::glb::png(6, 4, &[200; 6 * 4 * 4]);
    server.answer("/dot.png", scripted::Answer::full(200, "image/png", &png));
    fixture::serve(&server, "/links", "/links", CapabilityMask::EMPTY);
    let mut limits = RuntimeLimits::DEFAULT;
    limits.max_image_bytes = png.len() - 1;
    let h = open_limited(cx, Rc::new(server.clone()), limits);
    go(&h, cx, "/links");
    h.ready(cx).await;
    h.frame(cx, |_, _| ());
    cx.run_until_parked();
    assert_eq!(server.requests_to("/dot.png"), 1);
    assert!(h.frame(cx, |w, _| image_draws(w, "dot", "rweb-alt")));

    // One that is loading when its page is left arrives nowhere.
    let server = scripted::Server::default();
    let (dot, body) = scripted::Answer::fed();
    server.answer("/dot.png", dot);
    let h = open_links(cx, &server).await;
    let ledger = h.runtime.gpu_ledger(ORIGIN);
    assert_eq!(server.requests_to("/dot.png"), 1);
    server.answer("/b", scripted::Answer::frames(&doc_bytes("/b", "B")));
    h.frame(cx, |w, cx| w.within("page").click("next", cx));
    h.ready(cx).await;
    body.push(&png);
    body.close();
    cx.run_until_parked();
    h.frame(cx, |_, _| ());
    assert_eq!(ledger.borrow().used(), 0);
}

#[gpui_kit::test]
async fn the_images_of_a_document_load_as_a_page_s_do(cx: &mut TestAppContext) {
    use rweb::data::PageData;
    use rweb::doc::{DocBlock, Document, ImageBlock};
    let server = scripted::Server::default();
    let doc = Document::new()
        .title("Pictures")
        .block(DocBlock::heading(1, "Pictures"))
        .block(DocBlock::Image(ImageBlock::new("/dot.png", "A dot")))
        .block(DocBlock::Image(ImageBlock::new(
            "https://elsewhere.test/dot.png",
            "Elsewhere",
        )));
    server.answer(
        "/doc",
        scripted::Answer::frames(&scripted::data_page("/doc", &PageData::Document(doc))),
    );
    server.answer(
        "/dot.png",
        scripted::Answer::full(
            200,
            "image/png",
            &rweb_3d::glb::png(6, 4, &[200; 6 * 4 * 4]),
        ),
    );
    let h = open(cx, Rc::new(server.clone()));
    let ledger = h.runtime.gpu_ledger(ORIGIN);
    go(&h, cx, "/doc");
    h.ready(cx).await;
    h.until(cx, "the pixels", |_, _| ledger.borrow().used() > 0)
        .await;
    // An image is charged for before it is decoded: run its decoding to the end.
    cx.run_until_parked();
    h.frame(cx, |_, _| ());
    let shown = h.update(cx, |w, cx| {
        let doc = w.document_view().unwrap().read(cx);
        assert_eq!(
            doc.image_sources(),
            ["/dot.png", "https://elsewhere.test/dot.png"]
        );
        ["/dot.png", "https://elsewhere.test/dot.png"].map(|src| doc.has_image(src))
    });
    assert_eq!(shown, [true, false]);
    asked_ahead(&server);

    // Left, it gives their memory back.
    server.answer("/b", scripted::Answer::frames(&doc_bytes("/b", "B")));
    h.update(cx, |w, cx| w.click_link("/b", cx));
    h.ready(cx).await;
    h.frame(cx, |_, _| ());
    assert_eq!(ledger.borrow().used(), 0);
}

#[gpui_kit::test]
async fn a_document_with_very_many_images_loads_the_first_ones_a_few_at_a_time_and_says_so(
    cx: &mut TestAppContext,
) {
    use rweb::data::PageData;
    use rweb::doc::{DocBlock, Document, ImageBlock};
    let most = rweb_view::Limits::DEFAULT.max_images;
    let server = scripted::Server::default();
    let mut doc = Document::new().block(DocBlock::heading(1, "Pictures"));
    // Each twice: an image is one, however often the page names it.
    for i in (0..most + 3).chain(0..most + 3) {
        let image = ImageBlock::new(format!("/{i}.png"), "A picture");
        doc = doc.block(DocBlock::Image(image));
    }
    server.answer(
        "/doc",
        scripted::Answer::frames(&scripted::data_page("/doc", &PageData::Document(doc))),
    );
    // The first six are answered when the test says; the rest have no answer, and fail.
    let bodies: Vec<_> = (0..6)
        .map(|i| {
            let (answer, body) = scripted::Answer::fed();
            server.answer(&format!("/{i}.png"), answer);
            body
        })
        .collect();
    let h = open(cx, Rc::new(server.clone()));
    go(&h, cx, "/doc");
    h.ready(cx).await;
    h.toggle_devtools(cx);
    cx.run_until_parked();
    h.frame(cx, |_, _| ());
    assert_eq!(server.requests.borrow().len(), 1 + 6);
    // Each that ends leaves its place to the next.
    for body in &bodies {
        body.close();
    }
    h.until(cx, "the images to be asked for", |_, _| {
        server.requests.borrow().len() == 1 + most
    })
    .await;
    cx.run_until_parked();
    h.frame(cx, |_, _| ());
    h.frame(cx, |w, _| {
        let stats = w.find("devtools-stats").label().unwrap_or("").to_owned();
        let last = format!("image /{}.png: not shown: ", most - 1);
        assert!(stats.contains(&last), "{stats}");
        let over = format!("images: the first {most} of the page load, 3 more do not");
        assert!(stats.contains(&over), "{stats}");
    });
    for i in 0..most + 3 {
        let asked = server.requests_to(&format!("/{i}.png"));
        assert_eq!(asked, usize::from(i < most), "{i}");
    }
}

/// What the page about an order shows and does, whoever runs it.
async fn use_the_page_about_an_order(h: &Harness, cx: &mut TestAppContext, origin: &str) {
    use gpui_kit::Role;
    let ledger = h.runtime.gpu_ledger(origin);
    h.frame(cx, |w, _| {
        let page = w.within("page");
        let title = page.find("title");
        assert_eq!(title.role(), Some(Role::Heading));
        assert_eq!(title.label(), Some("Order #1"));
        // One text, with its runs; its links are links with their words' names.
        let words = page.find("words");
        assert_eq!(words.role(), Some(Role::Paragraph));
        let label = words.label().unwrap().to_owned();
        assert!(
            label.contains("Keep the box: a return is free of charge while the label, RW-0001,"),
            "{label}"
        );
        let link = page.find("handbook");
        assert_eq!(link.role(), Some(Role::Link));
        assert_eq!(link.label(), Some("handbook on packing and returns"));
        // It is where its words are, inside the text.
        let (text, at) = (words.bounds(), link.bounds());
        assert!(
            text.contains(&at.origin) && at.size.width < text.size.width,
            "{at:?}"
        );
        assert_eq!(page.find("card").role(), Some(Role::Link));
        let picture = page.find("picture");
        assert_eq!(picture.bounds().size, size(px(240.), px(150.)));
    });
    h.until(cx, "the picture", |_, _| ledger.borrow().used() > 0)
        .await;
    // An image is charged for before it is decoded: run its decoding to the end.
    cx.run_until_parked();
    h.frame(cx, |_, _| ());
    h.frame(cx, |w, _| assert!(image_draws(w, "picture", "rweb-pixels")));

    // Its handlers run beside the text: a click on the box, and a checkbox that adds to it.
    h.frame(cx, |w, cx| {
        w.within("page")
            .click_at("note", gpui_kit::point(px(1.), px(1.)), cx)
    });
    h.until(cx, "the note", |w, _| {
        button(w, "opened") == "Opened 1 times."
    })
    .await;
    h.click(cx, "details");
    h.until(cx, "the details", |w, _| {
        button(w, "packing") == "How it was packed"
    })
    .await;

    // The link in the clickable box leads to the order.
    h.frame(cx, |w, cx| w.within("page").click("order", cx));
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "Order #1");
}

#[gpui_kit::test]
async fn the_page_about_an_order_runs_as_a_guest(cx: &mut TestAppContext) {
    let (_server, origin) = serve_guest_example();
    let h = open(cx, network());
    h.update(cx, |w, cx| {
        w.submit(&format!("{origin}/orders/1/about"), cx)
    });
    h.ready(cx).await;
    use_the_page_about_an_order(&h, cx, &origin).await;
}

#[gpui_kit::test]
async fn the_page_about_an_order_is_driven_by_its_server(cx: &mut TestAppContext) {
    let (_rt, server, _clock) = serve_driving();
    let origin = server.origin();
    let h = open(cx, network());
    h.update(cx, |w, cx| {
        w.submit(&format!("{origin}/orders/1/about"), cx)
    });
    h.ready(cx).await;
    use_the_page_about_an_order(&h, cx, &origin).await;
}

/// The stream of a page of the scripted server that is driven by it: a button, and the text
/// `shown`, which says 0.
fn driven_page(path: &str) -> Vec<u8> {
    let view = "create 1 box\ncreate 3 box\nset 3 key=\"go\" clickable=true\ninsert 1 0 3\n\
                create 4 text\ntext 4 \"Go\"\ninsert 3 0 4\n\
                create 5 text\nset 5 key=\"shown\"\ntext 5 \"0\"\ninsert 1 1 5\nroot 1";
    interactive_page(path, view)
}

/// The stream of a page of the scripted server that is driven by it and shows what the operations
/// `view` make.
fn interactive_page(path: &str, view: &str) -> Vec<u8> {
    use rweb_protocol::frame::{Frame, FrameEncoder, StreamFlags};
    use rweb_protocol::payload::{RouteHeader, ServerPage};
    use rweb_protocol::server_page::PageToken;
    let view = rweb_view::encode(&rweb_view::parse_ops(view).unwrap());
    let mut stream = FrameEncoder::new(StreamFlags::NONE);
    for frame in [
        Frame::RouteHeader(RouteHeader {
            target: path.to_owned(),
            capabilities: CapabilityMask::EMPTY,
        }),
        Frame::FirstFrame(scripted::compress(&view)),
        Frame::ServerPage(ServerPage {
            token: PageToken::parse("a-token-of-the-test").unwrap(),
            busy: false,
        }),
    ] {
        stream.push(&frame).unwrap();
    }
    let mut bytes = stream.take_bytes();
    bytes.extend(stream.finish().unwrap());
    bytes
}

/// An answer of a page's server of five outputs, which show 1 to 5.
fn long_answer() -> Vec<u8> {
    answer_of((1..=5).map(|n| format!("text 5 \"{n}\"")))
}

/// An answer of a page's server with an output for each of `patches`, which are operations.
fn answer_of(patches: impl IntoIterator<Item = String>) -> Vec<u8> {
    let mut answer = Vec::new();
    for ops in patches {
        let ops = rweb_view::parse_ops(&ops).unwrap();
        let ops = rweb_view::encode(&ops);
        let output = Output {
            batch: Some((BatchKind::Patch, ops)),
            requests: Vec::new(),
        };
        AnswerRecord::Output(output.encode()).encode(&mut answer);
    }
    AnswerRecord::End { busy: false }.encode(&mut answer);
    answer
}

/// What the window shows whenever it has the thread after a click on the page `server` drives, all
/// of whose `answers` are there from the start.
async fn turns_of_the_window(
    cx: &mut TestAppContext,
    server: scripted::Server,
    answers: &[Vec<u8>],
) -> Vec<String> {
    server.answer("/driven", scripted::Answer::frames(&driven_page("/driven")));
    for answer in answers {
        let answer = scripted::Answer::full(200, MEDIA_OUTPUT, answer);
        server.answer(PAGE_PATH, answer);
    }
    let h = open(cx, Rc::new(server));
    go(&h, cx, "/driven");
    h.ready(cx).await;
    cx.run_until_parked();
    h.click(cx, "go");
    let mut seen = vec![h.update(cx, |w, _| button(w, "shown"))];
    while cx.executor().tick() {
        let shown = h.update(cx, |w, _| button(w, "shown"));
        if seen.last() != Some(&shown) {
            seen.push(shown);
        }
    }
    seen
}

#[gpui_kit::test]
async fn a_long_answer_of_a_page_s_server_leaves_the_window_its_turns(cx: &mut TestAppContext) {
    let seen = turns_of_the_window(cx, scripted::Server::default(), &[long_answer()]).await;
    assert_eq!(seen, ["0", "1", "2", "3", "4", "5"]);
}

#[gpui_kit::test]
async fn a_long_answer_beside_a_call_that_is_never_answered_leaves_the_window_its_turns(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    // The page calls a function whose answer begins and does not end, and watches: so its server
    // holds a request, whose answer is the long one.
    let (never, _open) = scripted::Answer::fed();
    server.answer("/_rweb/rpc/a/b", never);
    let call = Request {
        number: NonZeroU32::new(1).unwrap(),
        command: Command::Call {
            name: "a::b".into(),
            schema: 0,
            body: Vec::new(),
        },
    };
    let calls = Output {
        batch: None,
        requests: vec![call],
    };
    let mut answer = Vec::new();
    for record in [
        AnswerRecord::Output(calls.encode()),
        AnswerRecord::Watching,
        AnswerRecord::End { busy: false },
    ] {
        record.encode(&mut answer);
    }
    let answers = [answer, long_answer()];
    let seen = turns_of_the_window(cx, server.clone(), &answers).await;
    assert_eq!(server.requests_to("/_rweb/rpc/a/b"), 1);
    assert_eq!(server.requests_to(PAGE_PATH), 2);
    assert_eq!(seen, ["0", "1", "2", "3", "4", "5"]);
}

#[gpui_kit::test]
async fn a_link_from_a_page_of_one_module_to_a_page_of_the_other_is_followed(
    cx: &mut TestAppContext,
) {
    use rweb_browser::devtools::Snapshot;
    use rweb_browser::guest::GuestPhase;
    let line = |module: Vec<u8>, state: &str| {
        let hash = rweb_runtime::guest::ModuleHash::of(&module);
        format!("module {hash}: {state}")
    };
    let about = line(orders::orders_module(), "ready");
    let delivery = line(orders::fulfillment_module(), "ready");
    let (_server, origin) = serve_guest_example();
    let h = open(cx, network());
    let running = |cx: &mut TestAppContext| {
        h.update(cx, |w, _| {
            assert_eq!(w.active().guest_phase(), Some(GuestPhase::Running));
            Snapshot::of(w.active()).module_lines()
        })
    };
    h.update(cx, |w, cx| {
        w.submit(&format!("{origin}/orders/1/about"), cx)
    });
    h.ready(cx).await;
    assert_eq!(running(cx), std::slice::from_ref(&about));

    // A click on the card, whose link the browser follows: the form runs, by its own module.
    h.click(cx, "card");
    h.until(cx, "the delivery form", |w, _| {
        button(w, "save") == "Save" && w.active().guest_phase() == Some(GuestPhase::Running)
    })
    .await;
    assert_eq!(running(cx), [delivery.clone(), about.clone()]);
    h.frame(cx, |w, _| {
        let url = format!("{origin}/orders/1/delivery");
        assert_eq!(w.find("url").label(), Some(&*url));
    });
    h.click(cx, "save");
    h.until(cx, "the server's problems", |w, _| {
        button(w, "outcome") == "Say who receives the order. Choose a delivery window."
    })
    .await;

    // Back on the first: its module is still there. Devtools show both.
    h.update(cx, |w, cx| w.back(cx));
    h.until(cx, "the page about the order", |w, _| {
        button(w, "opened") == "Opened 0 times."
            && w.active().guest_phase() == Some(GuestPhase::Running)
    })
    .await;
    assert_eq!(running(cx), [about.clone(), delivery.clone()]);
    h.toggle_devtools(cx);
    h.frame(cx, |w, _| {
        let stats = w.find("devtools-stats").label().unwrap_or("").to_owned();
        assert!(
            stats.contains(&about) && stats.contains(&delivery),
            "{stats}"
        );
    });
}

#[gpui_kit::test]
async fn a_link_of_the_server_s_first_frame_is_followed_before_the_page_runs(
    cx: &mut TestAppContext,
) {
    use rweb_browser::guest::FramePhase;
    let (_server, origin, _gate) = serve_gated_guest_example();
    let h = open(cx, network());
    h.update(cx, |w, cx| {
        w.submit(&format!("{origin}/orders/1/about"), cx)
    });
    h.until(cx, "the server's first frame", |w, _| {
        w.active().frame_phase() == Some(FramePhase::Shown { waiting: 0 })
    })
    .await;
    h.frame(cx, |w, cx| w.within("page").click("order", cx));
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "Order #1");
}

// --- What a page declares and the window carries out --------------------------------------------

/// Whether a box of about the size of the page's element `id`, over it, is drawn with the
/// background `color`.
fn has_background(w: &mut gpui_kit::Window, id: &'static str, color: u32) -> bool {
    let color = gpui_kit::Background::from(gpui_kit::rgba(color));
    boxes_of(w, id).iter().any(|q| q.background == color)
}

/// [`has_background`], of its border.
fn has_border(w: &mut gpui_kit::Window, id: &'static str, color: u32) -> bool {
    let color = gpui_kit::Hsla::from(gpui_kit::rgba(color));
    boxes_of(w, id).iter().any(|q| q.border_color == color)
}

/// The boxes drawn where the page's element `id` is, of its size to a pixel.
fn boxes_of(w: &mut gpui_kit::Window, id: &'static str) -> Vec<gpui_kit::Quad> {
    let scale = w.scale_factor();
    let at = w.within("page").find(id).bounds().scale(scale);
    let near = |a: gpui_kit::ScaledPixels, b: gpui_kit::ScaledPixels| (a - b).0.abs() <= 1.0;
    w.painted_quads()
        .into_iter()
        .filter(|q| {
            near(q.bounds.origin.x, at.origin.x)
                && near(q.bounds.origin.y, at.origin.y)
                && near(q.bounds.size.width, at.size.width)
                && near(q.bounds.size.height, at.size.height)
        })
        .collect()
}

/// Opens an order's items, running, on a clock the test turns.
async fn open_items(cx: &mut TestAppContext, on: On) -> (Harness, tokio::runtime::Runtime) {
    let (server, origin) = serve_on(on);
    let h = open_clocked(cx, network());
    h.update(cx, |w, cx| {
        w.submit(&format!("{origin}/orders/1/items"), cx)
    });
    h.ready(cx).await;
    (h, server)
}

/// How often the page's code was called.
fn calls(h: &Harness, cx: &mut TestAppContext) -> u64 {
    let page = h.update(cx, |w, _| w.active().guest_page().unwrap());
    assert!(!page.has_work(), "nothing waits for the page");
    page.driver().calls()
}

#[gpui_kit::test]
async fn a_node_looks_as_its_page_declared_with_no_call_of_the_page(cx: &mut TestAppContext) {
    use gpui_kit::{InputEvent as _, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent};
    const HOVERED: u32 = 0xe8f0_feff;
    const PRESSED: u32 = 0xc6da_fcff;
    const MARKED: u32 = 0x1a73_e8ff;
    for on in On::BOTH {
        let (h, _server) = open_items(cx, on).await;
        let start = calls(&h, cx);
        h.frame(cx, |w, _| {
            assert!(!has_background(w, "pack", HOVERED));
            assert!(!has_border(w, "pack", MARKED));
        });
        h.frame(cx, |w, cx| w.within("page").hover("pack", cx));
        h.frame(cx, |w, cx| {
            assert!(has_background(w, "pack", HOVERED));
            assert!(has_border(w, "pack", MARKED));
            assert!(!has_background(w, "pack-all", HOVERED), "that one only");
            let position = w.within("page").find("pack").bounds().center();
            let down = MouseDownEvent {
                button: MouseButton::Left,
                position,
                click_count: 1,
                ..Default::default()
            };
            w.dispatch_event(down.to_platform_input(), cx);
        });
        h.frame(cx, |w, cx| {
            assert!(has_background(w, "pack", PRESSED));
            // Let go elsewhere: it is no click.
            let position = w.within("page").find("title").bounds().center();
            let away = MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                ..Default::default()
            };
            w.dispatch_event(away.to_platform_input(), cx);
            let up = MouseUpEvent {
                button: MouseButton::Left,
                position,
                click_count: 1,
                ..Default::default()
            };
            w.dispatch_event(up.to_platform_input(), cx);
        });
        h.frame(cx, |w, _| {
            assert!(!has_background(w, "pack", HOVERED));
            assert!(!has_background(w, "pack", PRESSED));
        });
        // The focus, moved there with the keyboard.
        h.click(cx, "find");
        h.press(cx, "tab", 1);
        h.frame(cx, |w, _| assert!(has_border(w, "pack", MARKED)));
        assert_eq!(calls(&h, cx), start);

        // Disabled, it is in no other state.
        h.press(cx, "secondary-enter", 1);
        h.until(cx, "all of them", |w, _| {
            button(w, "packed") == "Packed 5 of 5."
        })
        .await;
        h.frame(cx, |w, cx| w.within("page").hover("pack", cx));
        h.frame(cx, |w, _| {
            assert!(!has_background(w, "pack", HOVERED));
            let faint = |q: &gpui_kit::Quad| (q.border_color.a - 0.5).abs() < 0.01;
            // Half as opaque, under the pointer or not.
            for id in ["pack", "pack-all"] {
                assert!(boxes_of(w, id).iter().any(faint), "{id}");
            }
        });
    }
}

#[gpui_kit::test]
async fn a_disclosure_opens_by_mouse_and_keyboard_with_no_call_of_the_page(
    cx: &mut TestAppContext,
) {
    for on in On::BOTH {
        let (h, _server) = open_items(cx, on).await;
        let start = calls(&h, cx);
        let is_open = |h: &Harness, cx: &mut TestAppContext, open: bool| {
            h.frame(cx, |_, _| ());
            h.frame(cx, |w, _| {
                let page = w.within("page");
                assert_eq!(page.find("more").role(), Some(gpui_kit::Role::Button));
                assert_eq!(page.find("more").expanded(), Some(open));
                assert_eq!(page.try_find("returns").is_some(), open);
            });
        };
        is_open(&h, cx, false);
        h.click(cx, "more");
        is_open(&h, cx, true);
        // It has the focus now.
        h.press(cx, "enter", 1);
        is_open(&h, cx, false);
        h.press(cx, "space", 1);
        is_open(&h, cx, true);
        assert_eq!(calls(&h, cx), start);
    }
}

#[gpui_kit::test]
async fn a_text_input_reports_once_its_quiet_time_passed(cx: &mut TestAppContext) {
    use rweb_example_orders::orders::QUIET;
    let step = Duration::from_millis(1);
    for on in On::BOTH {
        let (h, _server) = open_items(cx, on).await;
        h.click(cx, "find");
        cx.run_until_parked();
        let start = calls(&h, cx);
        for text in ["c", "u", "p"] {
            h.types(cx, text);
            cx.executor().advance_clock(QUIET - step);
            cx.run_until_parked();
        }
        h.frame(cx, |w, _| assert_eq!(field_text(w, "find"), "cup"));
        assert_eq!(calls(&h, cx), start);
        cx.executor().advance_clock(step);
        h.until(cx, "what was found", |w, _| {
            button(w, "found") == "Blue cup Red cup"
        })
        .await;
        assert_eq!(
            h.update(cx, |w, _| button(w, "looked")),
            "Looked 1 times.",
            "one report"
        );
        // Left before it is due, it is sent at once.
        h.types(cx, "s");
        h.click(cx, "title");
        h.until(cx, "the second look", |w, _| {
            button(w, "looked") == "Looked 2 times."
        })
        .await;
    }
}

/// What the fixture's page of keys was told, in order.
fn told(h: &Harness, cx: &mut TestAppContext) -> String {
    cx.run_until_parked();
    h.update(cx, |w, _| button(w, "told"))
}

#[gpui_kit::test]
async fn a_key_of_the_page_clicks_its_node_while_the_page_has_the_focus(cx: &mut TestAppContext) {
    use gpui_kit::{InputEvent as _, KeyDownEvent, Keystroke, Modifiers};
    use rweb_view::ControlValue;
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    fixture::serve(&server, "/keys", "/keys", CapabilityMask::EMPTY);
    go(&h, cx, "/keys");
    h.ready(cx).await;

    // Nothing in the window has the focus yet: the keys are the page's.
    h.press(cx, "b", 1);
    h.until(cx, "the box", |w, _| button(w, "told") == "box ")
        .await;
    h.press(cx, "x", 1);
    h.until(cx, "the mark", |w, _| button(w, "told") == "box mark ")
        .await;
    assert_eq!(
        h.update(cx, |w, _| shown(w, "mark")),
        Some(ControlValue::Checked(true))
    );
    // One named by the character it types, as a keyboard that needs shift for it sends it. The
    // page is not told of a disclosure.
    h.frame(cx, |w, cx| {
        assert!(w.within("page").try_find("more").is_none());
        let key = Keystroke {
            modifiers: Modifiers::shift(),
            key: "/".into(),
            key_char: Some("?".into()),
        };
        assert!(w.dispatch_keystroke(key, cx), "it goes no further");
    });
    h.frame(cx, |_, _| ());
    h.frame(cx, |w, _| {
        assert!(w.within("page").try_find("more").is_some())
    });
    // Held down, it clicks once.
    for is_held in [false, true, true] {
        h.frame(cx, |w, cx| {
            let held = KeyDownEvent {
                keystroke: Keystroke::parse("b").unwrap(),
                is_held,
                prefer_character_input: false,
            };
            w.dispatch_event(held.to_platform_input(), cx);
        });
    }
    h.press(cx, "x", 1);
    h.until(cx, "the mark again", |w, _| {
        button(w, "told").matches("mark").count() == 2
    })
    .await;
    assert_eq!(told(&h, cx), "box mark box mark ");

    // In the browser's own fields a key types.
    h.press(cx, "secondary-l", 1);
    h.types(cx, "bx");
    let bar = h.update(cx, |w, _| w.active().url_bar());
    assert!(
        matches!(&bar, rweb_browser::urlbar::UrlBar::Editing { text } if text == "bx"),
        "{bar:?}"
    );
    h.press(cx, "escape", 1);
    assert_eq!(told(&h, cx), "box mark box mark ");

    // Where the user types in the page only one that types nothing clicks, and does no more than
    // that: Enter with the modifier does not submit too.
    h.click(cx, "words");
    h.types(cx, "bx?g");
    h.frame(cx, |w, _| assert_eq!(field_text(w, "words"), "bx?g"));
    h.press(cx, "secondary-enter", 1);
    h.until(cx, "the button", |w, _| {
        button(w, "told").ends_with("send ")
    })
    .await;
    h.press(cx, "enter", 1);
    h.until(cx, "the submit", |w, _| {
        button(w, "told").ends_with("submit ")
    })
    .await;
    assert_eq!(told(&h, cx), "box mark box mark send submit ");
    h.frame(cx, |w, _| assert_eq!(field_text(w, "words"), "bx?g"));

    // A link's key follows it.
    h.click(cx, "told");
    server.answer("/b", scripted::Answer::frames(&doc_bytes("/b", "B")));
    h.press(cx, "g", 1);
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "B");
}

#[test]
fn every_key_the_browser_binds_is_one_a_page_may_not() {
    use rweb_view::behaviour::{KeyOwner, ShortcutError};
    let scrolls = [
        "up",
        "down",
        "pageup",
        "pagedown",
        "space",
        "shift-space",
        "home",
        "end",
        "secondary-up",
        "secondary-down",
    ];
    // What the other web browsers do something with, and this one too.
    let web = ["?", "d", "shift-d", "shift-t"].map(|key| format!("secondary-{key}"));
    let desks = (1..=9).map(|n| format!("secondary-{n}"));
    let size = "secondary-0".to_owned();
    let web: Vec<String> = web.into_iter().chain([size]).chain(desks).collect();
    // They are bound from this list, so one that is not on it would do nothing.
    let reserved = rweb_view::vocab::RESERVED_KEYS;
    for keys in scrolls {
        assert!(reserved.contains(&(keys, KeyOwner::Page)), "{keys}");
    }
    for keys in &web {
        assert!(reserved.contains(&(keys, KeyOwner::Web)), "{keys}");
    }
    for (keys, owner) in reserved {
        let bound = rweb_browser::gpui::shortcut(keys).is_some();
        let its =
            owner == KeyOwner::Browser || scrolls.contains(&keys) || web.iter().any(|k| k == keys);
        assert_eq!(bound, its, "{keys}");
    }
    // The others are taken before a page hears of them, and no page can name one: not as it is written
    // here, nor where control is what `secondary` stands for.
    let unnamed = [
        "ctrl-tab",
        "ctrl-pagedown",
        "ctrl-shift-tab",
        "ctrl-pageup",
        "f5",
        "secondary-=",
        "secondary-+",
        "secondary--",
        "f12",
        "secondary-alt-left",
        "secondary-alt-right",
        "secondary-alt-up",
        "secondary-alt-down",
        "secondary-alt-enter",
        "f6",
        "shift-f6",
        "shift-f10",
    ];
    let parse = rweb_view::behaviour::Shortcut::parse;
    let mut others = Vec::new();
    for (keys, does) in rweb_browser::gpui::shortcuts() {
        if keys == "secondary-k" {
            // But for this one, by which many pages have the user look for something: it is not bound, and
            // is the browser's only when the page with the focus did not bind it.
            assert!(parse(keys).is_ok());
            continue;
        }
        match parse(keys).expect_err(does) {
            ShortcutError::Reserved(_) => assert!(reserved.iter().any(|(k, _)| *k == keys)),
            ShortcutError::Malformed => others.push(keys),
        }
        let as_secondary = keys.replace("ctrl-", "secondary-");
        assert!(parse(&as_secondary).is_err(), "{keys}");
    }
    assert_eq!(others, unnamed);
    // A page can have the one with Enter without `alt`, and that is another key.
    let enter = parse("secondary-enter").expect("a key of a page's");
    let pressed = |other| rweb_view::behaviour::Keystroke {
        key: "enter",
        secondary: true,
        shift: false,
        other,
    };
    assert!(enter.is(&pressed(false)) && !enter.is(&pressed(true)));
}
