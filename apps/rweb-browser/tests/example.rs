//! A browser tab without a window against the orders example's real server on a loopback
//! port, over the browser's network thread: typed addresses, document links, the interactive
//! page run as its guest module, and back; every page of the example loaded with no code asked
//! for or held; and a long list scrolled in a page that took over a frame shown before it ran.

#[allow(dead_code)]
#[path = "../../../examples/orders/tests/support/mod.rs"]
mod support;

use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use rweb::scene::Scene3dDesc;
use rweb_browser::embedder::BrowserEmbedder;
use rweb_browser::guest::{FramePhase, TakenBy, Takeover};
use rweb_browser::net::ThreadedFetcher;
use rweb_browser::page::PageFrame;
use rweb_browser::tab::PageOutput;
use rweb_browser::tab::{BrowserTab, LoadState, Nav, PageView};
use rweb_example_orders::showroom::showroom_page;
use rweb_protocol::frame::{Frame, FrameDecoder, FrameEncoder, FrameLimits};
use rweb_protocol::http::HEADER_PURPOSE;
use rweb_runtime::RuntimeLimits;
use rweb_runtime::ahead::AheadPhase;
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::native::NativeConfig;
use rweb_runtime::transport::{FetchError, Fetcher, LocalFuture, Request, Response, next_chunk};
use rweb_server::http::ServerConfig;
use rweb_view::{Limits, Op, RowRange, decode, encode};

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
    running: support::Running,
}

fn serve() -> Served {
    serve_on(support::On::Guest)
}

/// The example, its interactive pages run `on`.
fn serve_on(on: support::On) -> Served {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let running = rt.block_on(support::Running::start(support::server_with(
        on.config(ServerConfig::default()),
    )));
    Served {
        origin: running.origin(),
        _rt: rt,
        running,
    }
}

fn tab() -> BrowserTab {
    tab_over(Rc::new(network()))
}

fn network() -> ThreadedFetcher {
    ThreadedFetcher::native(NativeConfig::default(), CookieJar::default()).unwrap()
}

fn tab_over(fetcher: Rc<dyn Fetcher>) -> BrowserTab {
    let runtime = rweb_browser::runtime(
        fetcher,
        Rc::new(BrowserEmbedder::new()),
        RuntimeLimits::DEFAULT,
        None,
    )
    .with_guest_engine(Rc::new(
        rweb_guest::WasmtimeEngine::with_time_held().unwrap(),
    ));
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
    assert!(
        lines.iter().any(|l| l.contains(" route header ")),
        "{lines:#?}"
    );
    // The browser draws documents from data: the handbook came as its content, in parts, to the
    // end.
    let parts = |what: &str| {
        let kinds = lines.iter().map(|l| l.split("  ").nth(1).unwrap_or(""));
        let handbook = lines.iter().position(|l| l.contains("/handbook"));
        kinds
            .skip(handbook.unwrap_or(0))
            .filter(|k| *k == what)
            .count()
    };
    assert!(parts("content") > 1, "{lines:#?}");
    assert_eq!(parts("content end"), 1, "{lines:#?}");
    assert_eq!(
        snapshot.page.as_deref(),
        Some(format!("{}/handbook", served.origin).as_str())
    );
    assert_eq!(
        snapshot.producer_line().as_deref(),
        Some("page: drawn from the server's data (no code)")
    );
}

fn scene(tab: &mut BrowserTab) -> Scene3dDesc {
    match tab.render() {
        PageView::Page {
            output: PageOutput::Scene(s),
            banner: None,
            ..
        } => *s,
        other => panic!("not a clean scene page: {other:?}"),
    }
}

#[test]
fn the_showroom_is_one_page_whatever_forms_its_scene_comes_in() {
    let router = rweb_example_orders::router(&support::server());
    let older = support::without_written_scenes(router.clone());
    // What answers the fetch ahead and what answers the load: a server of either age, and one that
    // is replaced between the two.
    for (ahead, load) in [
        (&router, &router),
        (&older, &older),
        (&older, &router),
        (&router, &older),
    ] {
        let served = serve();
        let mut tab = tab();
        let nav = tab.submit(&format!("{}/orders", served.origin));
        drive(&mut tab, nav);
        served.running.swap_router(ahead.clone());
        let held = block_on(tab.fetch_ahead("/showroom").unwrap());
        assert!(matches!(held, AheadPhase::Held { .. }), "{held:?}");
        served.running.swap_router(load.clone());
        // It is drawn before the load is driven at all, and the load changes nothing.
        let nav = tab.follow_link("/showroom").ok();
        assert_eq!(scene(&mut tab), showroom_page());
        assert_eq!(tab.frame_phase(), Some(FramePhase::Ahead { waiting: 0 }));
        drive(&mut tab, nav);
        assert_eq!(scene(&mut tab), showroom_page());
        assert_eq!(
            tab.frame_phase(),
            Some(FramePhase::TakenOver(Takeover::Matched {
                by: TakenBy::Load,
                delivered: 0
            }))
        );
        assert_eq!(tab.frames_replaced(), 0);
    }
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
        // code item from the endpoint that once served them.
        assert!(
            !lines.iter().any(|l| l.contains("/_rweb/sym/")),
            "{path}: {lines:#?}"
        );
        // Received: only the frames of protocol major 2.
        const KINDS: [&str; 10] = [
            "route header",
            "guest module",
            "guest input",
            "first frame",
            "document",
            "scene",
            "content",
            "content end",
            "guest bytes",
            "server error",
        ];
        for line in &lines {
            let kind = line.split("  ").nth(1).unwrap_or("");
            assert!(
                ["request", "answer", "module"].contains(&kind) || KINDS.contains(&kind),
                "{path}: {line}"
            );
        }
    }
}

/// Which of the server's frames of a page says something else than the page does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Other {
    None,
    /// The one fetched ahead.
    Ahead,
    /// The one its load brings.
    Loaded,
}

/// The browser's network, with another title in one frame of the archive.
struct Retitled {
    network: ThreadedFetcher,
    other: Other,
}

impl Fetcher for Retitled {
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
        let page = request.url.ends_with("/archive");
        let ahead = request.headers.iter().any(|(n, _)| n == HEADER_PURPOSE);
        let other = if ahead { Other::Ahead } else { Other::Loaded };
        let answer = self.network.fetch(request);
        if !page || other != self.other {
            return answer;
        }
        Box::pin(async move {
            let mut answer = answer.await?;
            let mut bytes = Vec::new();
            while let Some(chunk) = next_chunk(&mut answer.body).await {
                bytes.extend(chunk?);
            }
            answer.body = Box::pin(Whole(Some(retitled(&bytes))));
            Ok(answer)
        })
    }
}

/// A body that came whole.
struct Whole(Option<Vec<u8>>);

impl futures_core::Stream for Whole {
    type Item = Result<Vec<u8>, FetchError>;

    fn poll_next(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Poll::Ready(self.0.take().map(Ok))
    }
}

/// The page's stream `bytes`, its first frame with another title.
fn retitled(bytes: &[u8]) -> Vec<u8> {
    let (mut decoder, mut input) = (FrameDecoder::new(FrameLimits::DEFAULT), bytes);
    let mut frames = Vec::new();
    while let Some(mut frame) = decoder.feed(&mut input).unwrap() {
        if let Frame::FirstFrame(c) = &mut frame {
            let raw = zstd::bulk::decompress(&c.bytes, c.uncompressed_len as usize).unwrap();
            let mut ops = decode(&raw, &Limits::DEFAULT).unwrap();
            let title = ops.iter_mut().find_map(|op| match op {
                Op::Text { text, .. } if text == "The archive" => Some(text),
                _ => None,
            });
            *title.expect("its title") = "Last year's archive".into();
            let raw = encode(&ops);
            c.uncompressed_len = raw.len() as u32;
            c.bytes = zstd::bulk::compress(&raw, 3).unwrap();
        }
        frames.push(frame);
    }
    let mut encoder = FrameEncoder::new(decoder.flags());
    for frame in &frames {
        encoder.push(frame).unwrap();
    }
    encoder.finish().unwrap()
}

#[test]
fn the_first_scroll_of_a_page_that_took_a_frame_over_is_one_call() {
    // How often another frame of the page takes the place of the one shown.
    for (on, other, replaced) in [
        (support::On::Guest, Other::None, 0),
        (support::On::Guest, Other::Ahead, 1),
        (support::On::Guest, Other::Loaded, 2),
        (support::On::Server, Other::None, 0),
        // (The frame its load brings is the page's own.)
        (support::On::Server, Other::Ahead, 1),
    ] {
        let served = serve_on(on);
        let network = network();
        let mut tab = tab_over(Rc::new(Retitled { network, other }));
        let nav = tab.submit(&format!("{}/orders", served.origin));
        drive(&mut tab, nav);
        block_on(tab.fetch_ahead("/archive").unwrap());
        let nav = tab.follow_link("/archive").ok();
        assert!(tab.frame_phase().is_some(), "the frame fetched ahead shows");
        drive(&mut tab, nav);

        let what = format!("{on:?}, {other:?}");
        let page = tab.guest_page().expect("it runs");
        assert_eq!(tab.frames_replaced(), replaced, "{what}");
        let matched = matches!(
            tab.frame_phase(),
            Some(FramePhase::TakenOver(Takeover::Matched {
                by: TakenBy::Guest,
                ..
            }))
        );
        assert_eq!(matched, other != Other::Loaded, "{what}");
        assert_eq!(page.calls(), 1, "{what}");
        assert!(page.tree().templates().len() > 0, "{what}: plain rows");

        // The next rows are uses of the templates it began with. A page whose tree could not take
        // them is called again, for the whole of it.
        scrolls_to(&tab, 10);

        // And when it is shown again, after the user was elsewhere.
        let nav = tab.follow_link("/orders/1").ok();
        drive(&mut tab, nav);
        let nav = tab.back();
        drive(&mut tab, nav);
        scrolls_to(&tab, 20);
    }
}

/// The page shown is asked for the archive's rows from `first` on: one call, which brings them.
fn scrolls_to(tab: &BrowserTab, first: u32) {
    use rweb_example_orders::archive::{Archived, FIRST_ROWS};
    let page = tab.guest_page().expect("it runs");
    let calls = page.calls();
    let last = first + FIRST_ROWS - 1;
    let list = support::keyed(&page.tree(), "orders");
    let tasks = tab.viewport(list, RowRange { first, last });
    block_on(tasks.expect("it is asked").future).unwrap();
    assert_eq!((page.calls(), page.banner()), (calls + 1, None));
    let html = rweb_view::html::tree(&page.tree());
    for (row, there) in [(first - 1, false), (first, true), (last, true)] {
        let link = format!(">Order #{}</a>", Archived::at(row).number);
        assert_eq!(html.contains(&link), there, "row {row}");
    }
}
