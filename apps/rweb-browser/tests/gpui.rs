//! The browser window, headless: against the orders example's server on a loopback port
//! (over the browser's network thread) and against the runtime's scripted server. Runs with
//! `cargo test -p rweb-browser --all-features`.
//!
//! Waits are on the window's notifications, each with a guard that fails with a message
//! (never reached when the code works).

#![cfg(feature = "gpui-test")]

#[allow(dead_code)]
#[path = "../../../examples/orders/tests/support/mod.rs"]
mod orders;

#[path = "../../../crates/rweb-runtime/tests/support/mod.rs"]
mod scripted;

use std::cell::{Cell, RefCell};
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
use rweb_browser::find::FindBar;
use rweb_browser::gpui::{BrowserWindow, FilePicker, NativeWebViews};
use rweb_browser::net::ThreadedFetcher;
use rweb_browser::tab::{LoadState, PageView};
use rweb_flow::gpui::DocumentFlowEvent;
use rweb_protocol::{Capability, CapabilityMask};
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::native::NativeConfig;
use rweb_runtime::tab::PageOutput;
use rweb_runtime::transport::{Fetcher, LocalFuture};
use rweb_runtime::{Runtime, RuntimeLimits};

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

fn open(cx: &mut TestAppContext, fetcher: Rc<dyn Fetcher>) -> Harness {
    open_with(cx, fetcher, false)
}

/// A window over `fetcher`, whose runtime runs guest pages when `guests`.
fn open_with(cx: &mut TestAppContext, fetcher: Rc<dyn Fetcher>, guests: bool) -> Harness {
    open_limited(cx, fetcher, guests, RuntimeLimits::DEFAULT)
}

/// [`open_with`], the runtime bounded by `limits`.
fn open_limited(
    cx: &mut TestAppContext,
    fetcher: Rc<dyn Fetcher>,
    guests: bool,
    limits: RuntimeLimits,
) -> Harness {
    cx.executor().allow_parking();
    let embedder = Rc::new(BrowserEmbedder::new());
    let runtime = rweb_browser::runtime(fetcher, embedder.clone(), limits, None);
    let runtime = Rc::new(if guests {
        runtime.with_guest_engine(rweb_browser::guest_engine().unwrap())
    } else {
        runtime
    });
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
                BrowserWindow::new(rt, embedder, Rc::new(NoPicker), window, cx).with_scene_options(
                    Scene3dOptions {
                        gpu: false,
                        ..Scene3dOptions::default()
                    },
                )
            })
        })
        .expect("the window opens")
    });
    let (window, view) = window;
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
    /// drawing a frame, which starts page tasks). Fails after a guard of 30 s.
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
        let mut guard = pin!(cx.executor().timer(Duration::from_secs(30)));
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
            assert!(woke, "deadlock guard: waited 30 s for {what}");
        }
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

fn network() -> Rc<dyn Fetcher> {
    Rc::new(ThreadedFetcher::native(NativeConfig::default(), CookieJar::default()).unwrap())
}

#[gpui_kit::test]
async fn browse_find_devtools_and_hot_edit_against_the_example(cx: &mut TestAppContext) {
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
    let (matches, current) = h.update(cx, |w, _| match w.find_bar() {
        FindBar::Open { summary, .. } => (summary.matches, summary.current),
        FindBar::Closed => panic!("find is open"),
    });
    let current = current.expect("a current match");
    assert!(matches > 1, "{matches}");
    h.frame(cx, |w, cx| w.click("find-next", cx));
    let label = h.update(cx, |w, _| w.find_bar().label());
    assert_eq!(
        label,
        format!("{} of {matches}", (current + 1) % matches + 1)
    );
    h.frame(cx, |w, cx| {
        assert_eq!(w.find("find-count").label(), Some(&*label));
        w.click("find-close", cx);
    });
    assert_eq!(h.update(cx, |w, _| w.find_bar().clone()), FindBar::Closed);

    // Devtools on a document page: it came as its document, so the frames received show the
    // document, and there is no source.
    h.update(cx, |w, cx| w.submit(&format!("{origin}/orders/3"), cx));
    h.ready(cx).await;
    h.frame(cx, |w, cx| w.click("devtools-toggle", cx));
    h.frame(cx, |w, _| {
        let network = w.find("devtools-network").label().unwrap_or("").to_owned();
        assert!(network.contains("/orders/3"), "{network}");
        assert!(network.contains(" document "), "{network}");
        assert!(!network.contains(" code "), "{network}");
        let stats = w.find("devtools-stats").label().unwrap_or("").to_owned();
        assert!(
            stats.contains("symbols:") && stats.contains("gpu:"),
            "{stats}"
        );
    });
    let modules = h.update(cx, |w, _| {
        rweb_browser::devtools::Snapshot::of(w.active())
            .modules
            .len()
    });
    assert_eq!(modules, 0, "no code came for a document page");
    h.frame(cx, |w, cx| w.click("devtools-toggle", cx));

    // The interactive actions page comes with its code: devtools shows its source.
    h.update(cx, |w, cx| {
        w.submit(&format!("{origin}/orders/1/actions"), cx)
    });
    h.ready(cx).await;
    assert_eq!(h.update(cx, |w, _| status(w)), "Order #1");
    h.frame(cx, |w, cx| w.click("devtools-toggle", cx));
    let source = h.update(cx, |w, cx| w.editor().read(cx).value().to_string());
    assert!(source.contains("fn "), "{source}");
    h.frame(cx, |w, _| {
        let network = w.find("devtools-network").label().unwrap_or("").to_owned();
        assert!(network.contains("/orders/1/actions"), "{network}");
        assert!(
            network.contains(" code ") || network.contains(" props "),
            "{network}"
        );
    });

    // Hot edit: the page's code changes here, the page shows it, reload drops it.
    let label = "\"Refresh\"";
    let module = h.update(cx, |w, _| {
        let s = rweb_browser::devtools::Snapshot::of(w.active());
        s.modules
            .iter()
            .position(|m| m.source.contains(label))
            .expect("the module of the actions page")
    });
    cx.update_window(h.window, |_, window, cx| {
        h.view
            .update(cx, |w, cx| w.select_module(module, window, cx))
    })
    .unwrap();
    h.frame(cx, |w, cx| w.click("devtools-edit", cx));
    let edited = h
        .update(cx, |w, cx| w.editor().read(cx).value().to_string())
        .replace(label, "\"Edited refresh\"");
    cx.update_window(h.window, |_, window, cx| {
        h.view
            .update(cx, |w, cx| w.set_edit_text(&edited, window, cx))
    })
    .unwrap();
    h.frame(cx, |w, cx| w.click("devtools-apply", cx));
    h.frame(cx, |_, _| ());
    assert_eq!(h.update(cx, |w, _| button(w, "refresh")), "Edited refresh");
    h.frame(cx, |w, _| {
        assert_eq!(
            w.find("devtools-modified").label(),
            Some("locally modified")
        );
    });
    h.update(cx, |w, cx| w.reload(cx));
    h.ready(cx).await;
    h.frame(cx, |_, _| ());
    assert_eq!(h.update(cx, |w, _| button(w, "refresh")), "Refresh");

    // A real click in the page area runs its task.
    assert_eq!(h.update(cx, |w, _| status(w)), "Order #1");
    h.frame(cx, |w, cx| w.within("page").click("refresh", cx));
    h.until(cx, "the refresh to finish", |w, _| status(w) != "Order #1")
        .await;
    let text = h.update(cx, |w, _| status(w));
    assert!(text.contains("for $"), "{text}");
}

/// The orders example's guest module, built once per test process: two tests building it at
/// once would race on the build tool's output file.
fn orders_module() -> Vec<u8> {
    static MODULE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    MODULE
        .get_or_init(|| {
            let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            rweb_guest_build::build("rweb-example-orders-guest", &workspace)
                .unwrap_or_else(|e| panic!("{e}"))
                .bytes
        })
        .clone()
}

/// The example's server offering its guest module (built by the build tool), on a loopback
/// port.
fn serve_guest_example() -> (tokio::runtime::Runtime, String) {
    let module = orders_module();
    let bundle = orders::server().bundle().clone();
    let module = rweb_server::guest::GuestModule::from_bytes(module, &bundle).unwrap();
    let server = rweb_server::http::Server::new(
        bundle,
        rweb_server::http::ServerConfig::default().with_guest(module),
    );
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let running = rt.block_on(orders::Running::start(server));
    let origin = running.origin();
    (rt, origin)
}

#[gpui_kit::test]
async fn the_actions_page_runs_as_a_guest_in_the_window(cx: &mut TestAppContext) {
    let (_server, origin) = serve_guest_example();
    let h = open_with(cx, network(), true);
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

/// [`serve_guest_example`] whose module requests wait until the returned gate gets permits.
fn serve_gated_guest_example() -> (
    tokio::runtime::Runtime,
    String,
    std::sync::Arc<tokio::sync::Semaphore>,
) {
    use hyper_util::rt::TokioIo;
    use tower::ServiceExt;
    let module = orders_module();
    let bundle = orders::server().bundle().clone();
    let module = rweb_server::guest::GuestModule::from_bytes(module, &bundle).unwrap();
    let server = rweb_server::http::Server::new(
        bundle,
        rweb_server::http::ServerConfig::default().with_guest(module),
    );
    let router = rweb_example_orders::router(&server);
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
                    if req.uri().path().starts_with("/_rweb/guest/") {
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
    let h = open_with(cx, network(), true);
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

fn doc_bytes(path: &str, title: &str) -> Vec<u8> {
    let source = format!(
        "use rweb::prelude::*;\npub fn page() -> Document {{ Document::new().title(\"{title}\").block(DocBlock::heading(1, \"{title}\")) }}"
    );
    scripted::PageSpec::page(path, ("m", "page"), &[("m", &source)])
        .props(vec![])
        .encode()
        .all()
}

fn cap_page(cap: &str, id: &str, body: &str) -> String {
    format!(
        "\
use rweb::prelude::*;
pub struct Status {{ pub text: String }}
pub fn f(c: {cap}, window: &mut Window, cx: &mut App) -> Div {{
    let state = window.use_keyed_state(\"status\", cx, |_, _| Status {{ text: \"idle\".to_string() }});
    let st = state.clone();
    div().id(\"root\")
        .child(div().id(\"status\").aria_label(state.read(cx).text.clone()).child(state.read(cx).text.clone()))
        .child(div().id(\"{id}\").child(\"{id}\").on_click(move |_, _, cx| {{
            let st = st.clone();
            let c = c.clone();
            cx.spawn(async move |cx| {{
                let text: String = {{ {body} }};
                st.update(cx, |v, cx| {{ v.text = text; cx.notify(); }});
            }}).detach();
        }}))
}}"
    )
}

fn serve_cap(server: &scripted::Server, path: &str, cap: Capability, source: &str) {
    server.answer(
        path,
        scripted::Answer::frames(
            &scripted::PageSpec::page(path, ("m", "f"), &[("m", source)])
                .caps(CapabilityMask::EMPTY.with(cap))
                .props(vec![])
                .encode()
                .all(),
        ),
    );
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
        let error = w.find("url-error").label().unwrap_or("").to_owned();
        assert!(error.contains("500") || error.contains("down"), "{error}");
        assert!(w.try_find("page-error").is_some());
    });
    server.answer("/x", scripted::Answer::frames(&doc_bytes("/x", "Back up")));
    h.frame(cx, |w, cx| w.click("retry", cx));
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "Back up");
    h.frame(cx, |w, _| assert!(w.try_find("url-error").is_none()));
}

#[gpui_kit::test]
async fn a_slow_response_after_another_navigation_is_dropped(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let (answer, pipe) = scripted::Answer::fed();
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
    let read = "match c.read().await { Ok(t) => t, Err(e) => format!(\"err: {}\", e) }";
    let source = cap_page("ClipboardRead", "read", read);
    serve_cap(&server, "/p", Capability::ClipboardRead, &source);
    cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string("from the clipboard".into())));
    go(&h, cx, "/p");
    h.ready(cx).await;

    // The prompt names the origin and the ask, above the page area.
    h.frame(cx, |w, _| {
        let prompt = w.find("prompt");
        assert_eq!(
            prompt.label(),
            Some("http://app.test wants to read your clipboard")
        );
        let page = w.find("page");
        assert!(prompt.bounds().bottom() <= page.bounds().top());
    });

    // Denied: the page gets an error.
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
    serve_cap(&server, "/p", Capability::ClipboardRead, &source);
    h.update(cx, |w, cx| w.reload(cx));
    h.ready(cx).await;
    h.frame(cx, |w, cx| w.click("prompt-allow-session", cx));
    h.frame(cx, |w, cx| w.within("page").click("read", cx));
    h.until(cx, "the clipboard read", |w, _| status(w) != "idle")
        .await;
    assert_eq!(page_status(&h, cx), "from the clipboard");

    // The pill revokes; the token the page holds stops working.
    h.frame(cx, |w, cx| {
        assert!(
            w.find("pill-0")
                .label()
                .unwrap_or("")
                .contains("read your clipboard")
        );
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

#[gpui_kit::test]
async fn navigator_go_moves_the_tab_to_another_origin(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let go_body = "match c.go(\"http://localhost:4000/elsewhere\") { Ok(_) => \"asked\".to_string(), Err(e) => e }";
    serve_cap(
        &server,
        "/nav",
        Capability::Navigator,
        &cap_page("Navigator", "go", go_body),
    );
    server.answer_url(
        "http://localhost:4000/elsewhere",
        scripted::Answer::frames(&doc_bytes("/elsewhere", "Elsewhere")),
    );
    go(&h, cx, "/nav");
    h.ready(cx).await;
    let first = h.update(cx, |w, _| {
        w.active().runtime_tab().unwrap().handle().context().tab
    });
    h.frame(cx, |w, cx| w.within("page").click("go", cx));
    h.until(cx, "the other origin's page", |w, _| {
        w.active().address().map(|a| a.origin.as_str()) == Some("http://localhost:4000")
            && matches!(w.active().load_state(), LoadState::Ready { .. })
    })
    .await;
    h.frame(cx, |_, _| ());
    assert_eq!(h.document_title(cx), "Elsewhere");
    let second = h.update(cx, |w, _| {
        w.active().runtime_tab().unwrap().handle().context().tab
    });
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
    assert!(matches!(
        h.update(cx, |w, _| w.find_bar().clone()),
        FindBar::Open { .. }
    ));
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
    h.frame(cx, |w, cx| w.press("secondary-t", cx));
    h.frame(cx, |w, cx| w.press("secondary-w", cx));
    assert_eq!(h.update(cx, |w, _| w.tabs().len()), 1);
    h.frame(cx, |w, cx| w.press("secondary-t", cx));
    assert_eq!(
        h.update(cx, |w, _| w.tabs().len()),
        2,
        "a shortcut after closing a tab from its URL bar"
    );
    h.frame(cx, |w, cx| w.press("secondary-w", cx));
    assert_eq!(h.update(cx, |w, _| w.tabs().len()), 1);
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
    // the page): command-T still opens a tab, and the new tab's bar is being edited.
    h.frame(cx, |w, cx| w.press("secondary-l", cx));
    assert!(!native.focused.get(), "the URL bar takes the focus back");
    h.frame(cx, |_, _| {});
    native.focused.set(true);
    h.frame(cx, |w, cx| w.press("secondary-t", cx));
    h.frame(cx, |_, _| {});
    assert_eq!(h.update(cx, |w, _| w.tabs().len()), 2);
    assert!(
        h.update(cx, |w, _| w.active().typing().is_text()),
        "the new tab's URL bar is being edited"
    );
    // The new tab hides the web view (here: by hand).
    native.focused.set(false);
    h.frame(cx, |w, cx| w.press("secondary-w", cx));
    assert_eq!(h.update(cx, |w, _| w.tabs().len()), 1);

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
    use rweb_protocol::payload::{EntryPoint, RouteHeader};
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
        entry: Some(EntryPoint {
            module: "pages".into(),
            function: "page".into(),
        }),
        capabilities: CapabilityMask::EMPTY,
        modules: Vec::new(),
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
    let h = open_limited(cx, Rc::new(server.clone()), false, limits);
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
