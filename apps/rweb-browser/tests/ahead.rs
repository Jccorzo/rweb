//! Following a link whose answer was fetched ahead, in a browser tab without a window, over
//! the browser's network thread against a loopback server that answers with prepared frame
//! streams: the held page drawn at once, before the load's answer arrives; the same page from
//! the load changing nothing, a different one replacing it (counted); a hidden tab, a reload
//! and the switch fetching or using nothing ahead; devtools saying what is held; and every
//! request of it on the one connection kept open.

use std::future::Future;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper_util::rt::TokioIo;
use rweb::data::PageData;
use rweb::doc::{DocBlock, Document, InlineSpan};
use rweb_browser::devtools::Snapshot;
use rweb_browser::embedder::BrowserEmbedder;
use rweb_browser::guest::{FramePhase, TakenBy, Takeover};
use rweb_browser::net::ThreadedFetcher;
use rweb_browser::tab::{BrowserTab, Nav, PageView};
use rweb_protocol::frame::{Compressed, StreamFlags};
use rweb_protocol::http::{self, MEDIA_FRAME};
use rweb_protocol::payload::{EntryPoint, RouteHeader};
use rweb_protocol::{CapabilityMask, Frame, FrameEncoder};
use rweb_runtime::RuntimeLimits;
use rweb_runtime::ahead::{AheadLimits, AheadPhase, NotFetched};
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::native::NativeConfig;
use rweb_runtime::tab::PageOutput;
use rweb_runtime::transport::LocalFuture;

// ---- driving futures ------------------------------------------------------------------------

struct Unpark(std::thread::Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Polls `f` on this thread, parking between wakes, until it resolves or `until` holds while it
/// is pending (then `None`). The deadline is a deadlock guard only.
fn poll_until<T>(f: &mut LocalFuture<T>, mut until: impl FnMut() -> bool) -> Option<T> {
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return Some(v);
        }
        if until() {
            return None;
        }
        assert!(Instant::now() < deadline, "deadlock guard: nothing moved");
        std::thread::park_timeout(Duration::from_secs(1));
    }
}

fn block_on<T>(f: impl Future<Output = T> + 'static) -> T {
    let mut f: LocalFuture<T> = Box::pin(f);
    poll_until(&mut f, || false).expect("it resolves")
}

fn drive(tab: &mut BrowserTab, nav: Option<Nav>) {
    let mut next = nav;
    while let Some(nav) = next.take() {
        let result = block_on(nav.future);
        next = tab.finished(nav.generation, result).next();
    }
}

// ---- the server -----------------------------------------------------------------------------

fn doc(title: &str, link: Option<&str>) -> Document {
    let mut d = Document::new()
        .title(title)
        .block(DocBlock::heading(1, title));
    if let Some(href) = link {
        d = d.block(DocBlock::paragraph([InlineSpan::link(href, "next")]));
    }
    d
}

fn header(target: &str) -> Frame {
    Frame::RouteHeader(RouteHeader {
        target: target.to_owned(),
        entry: Some(EntryPoint {
            module: "pages".into(),
            function: "page".into(),
        }),
        capabilities: CapabilityMask::EMPTY,
        modules: Vec::new(),
    })
}

/// A stream carrying `d` with `flags`: a page-data stream (what a navigation of a runtime
/// that draws documents gets) or a frame-only one (what a fetch ahead gets).
fn stream(flags: StreamFlags, target: &str, d: &Document) -> Vec<u8> {
    let mut enc = FrameEncoder::new(flags);
    enc.push(&header(target)).unwrap();
    let raw = PageData::Document(d.clone()).encode().unwrap();
    enc.push(&Frame::Document(Compressed {
        uncompressed_len: raw.len() as u32,
        bytes: zstd::encode_all(&raw[..], 3).unwrap(),
    }))
    .unwrap();
    enc.finish().unwrap()
}

/// A request as the server saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Seen {
    path: String,
    ahead: bool,
}

/// A door the answers to navigations wait at until the test opens it.
#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    opened: tokio::sync::Notify,
}

impl Gate {
    fn set(&self, open: bool) {
        *self.open.lock().unwrap() = open;
        if open {
            self.opened.notify_waiters();
        }
    }

    async fn pass(&self) {
        loop {
            let opened = self.opened.notified();
            if *self.open.lock().unwrap() {
                return;
            }
            opened.await;
        }
    }
}

/// A loopback HTTP/1.1 server answering `/` with a document linking to `/next`, and `/next`
/// with `next` (frame-only to a fetch ahead, page data to a navigation, which waits at the
/// gate); counting its connections and logging its requests.
struct Served {
    _rt: tokio::runtime::Runtime,
    origin: String,
    accepts: Arc<AtomicUsize>,
    seen: Arc<Mutex<Vec<Seen>>>,
    gate: Arc<Gate>,
    next: Arc<Mutex<Document>>,
}

impl Served {
    fn start() -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let listener = rt
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let accepts = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let gate = Arc::new(Gate::default());
        gate.set(true);
        let next = Arc::new(Mutex::new(doc("Next", None)));
        let (count, log, door, page) = (accepts.clone(), seen.clone(), gate.clone(), next.clone());
        rt.spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                count.fetch_add(1, Ordering::SeqCst);
                let (log, door, page) = (log.clone(), door.clone(), page.clone());
                let service = hyper::service::service_fn(move |req: hyper::Request<Incoming>| {
                    let path = req.uri().path().to_owned();
                    let ahead = req.headers().get(http::HEADER_PURPOSE).is_some();
                    log.lock().unwrap().push(Seen {
                        path: path.clone(),
                        ahead,
                    });
                    let next = page.lock().unwrap().clone();
                    let door = door.clone();
                    async move {
                        let body = match (path.as_str(), ahead) {
                            ("/", _) => {
                                stream(StreamFlags::PAGE_DATA, "/", &doc("Home", Some("/next")))
                            }
                            ("/next", true) => stream(StreamFlags::FRAME_ONLY, "/next", &next),
                            ("/next", false) => {
                                door.pass().await;
                                stream(StreamFlags::PAGE_DATA, "/next", &next)
                            }
                            _ => Vec::new(),
                        };
                        Ok::<_, std::convert::Infallible>(
                            hyper::Response::builder()
                                .status(if body.is_empty() { 404 } else { 200 })
                                .header("content-type", MEDIA_FRAME)
                                .body(Full::new(Bytes::from(body)))
                                .unwrap(),
                        )
                    }
                });
                tokio::spawn(
                    hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(tcp), service),
                );
            }
        });
        Self {
            _rt: rt,
            origin,
            accepts,
            seen,
            gate,
            next,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.origin)
    }

    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

fn seen(path: &str, ahead: bool) -> Seen {
    Seen {
        path: path.into(),
        ahead,
    }
}

/// A tab (its runtime holding answers for a day: nothing here expires by time) showing `/`.
fn tab_at_home(served: &Served, fetch_ahead: bool) -> BrowserTab {
    let fetcher = ThreadedFetcher::native(NativeConfig::default(), CookieJar::default()).unwrap();
    let limits = RuntimeLimits::DEFAULT
        .with_ahead(AheadLimits::DEFAULT.with_lifetime(Duration::from_secs(86_400)));
    let runtime = rweb_browser::runtime(
        Rc::new(fetcher),
        Rc::new(BrowserEmbedder::new()),
        limits,
        None,
    )
    .with_fetch_ahead(fetch_ahead);
    let mut tab = BrowserTab::new(Rc::new(runtime));
    let nav = tab.submit(&served.url("/"));
    drive(&mut tab, nav);
    assert_eq!(title(&tab.render()), Some("Home".into()));
    tab
}

fn title(view: &PageView) -> Option<String> {
    match view {
        PageView::Page {
            output: PageOutput::Document(d),
            banner: None,
            ..
        } => d.title.clone(),
        _ => None,
    }
}

fn fetch_ahead(tab: &BrowserTab, href: &str) -> AheadPhase {
    block_on(tab.fetch_ahead(href).unwrap())
}

#[test]
fn a_held_link_draws_at_once_and_the_same_page_from_the_load_changes_nothing() {
    let served = Served::start();
    let mut tab = tab_at_home(&served, true);
    assert!(matches!(
        fetch_ahead(&tab, "/next"),
        AheadPhase::Held { .. }
    ));
    let lines = Snapshot::of(&tab).ahead_lines();
    assert!(
        lines
            .iter()
            .any(|l| l.contains("/next") && l.contains("held")),
        "{lines:?}"
    );

    // The load's answer waits: the held page shows before it, the one request since the
    // click being the load's own.
    served.gate.set(false);
    let mut nav = tab.follow_link("/next").unwrap();
    assert_eq!(title(&tab.render()), Some("Next".into()));
    assert_eq!(tab.frame_phase(), Some(FramePhase::Ahead { waiting: 0 }));
    let before = served.seen().len();
    assert_eq!(
        served.seen(),
        [seen("/", false), seen("/next", true), seen("/next", false)][..before]
    );
    served.gate.set(true);
    let result = poll_until(&mut nav.future, || false).unwrap();
    assert!(tab.finished(nav.generation, result).next().is_none());
    assert_eq!(title(&tab.render()), Some("Next".into()));
    assert_eq!(
        tab.frame_phase(),
        Some(FramePhase::TakenOver(Takeover::Matched {
            by: TakenBy::Load,
            delivered: 0
        }))
    );
    assert_eq!(tab.frames_replaced(), 0);
    assert_eq!(
        served.seen(),
        [seen("/", false), seen("/next", true), seen("/next", false)]
    );
    // Every request went on the one connection the first opened, and the transfer log says
    // so of the load's answer (the fetch ahead is not in it).
    assert_eq!(served.accepts.load(Ordering::SeqCst), 1);
    let log = Snapshot::of(&tab).transfer_lines();
    assert!(
        log.iter()
            .any(|l| l.contains("answer  200  reused connection")),
        "{log:?}"
    );
    // Leaving the page dropped what was fetched from it.
    assert!(tab.ahead().is_empty());
}

#[test]
fn a_stale_held_page_is_replaced_by_the_load_and_counted() {
    let served = Served::start();
    let mut tab = tab_at_home(&served, true);
    assert!(matches!(
        fetch_ahead(&tab, "/next"),
        AheadPhase::Held { .. }
    ));
    *served.next.lock().unwrap() = doc("Next, updated", None);
    served.gate.set(false);
    let mut nav = tab.follow_link("/next").unwrap();
    assert_eq!(title(&tab.render()), Some("Next".into()));
    served.gate.set(true);
    let result = poll_until(&mut nav.future, || false).unwrap();
    assert!(tab.finished(nav.generation, result).next().is_none());
    assert_eq!(title(&tab.render()), Some("Next, updated".into()));
    assert_eq!(
        tab.frame_phase(),
        Some(FramePhase::TakenOver(Takeover::Replaced {
            by: TakenBy::Load,
            dropped: 0
        }))
    );
    assert_eq!(tab.frames_replaced(), 1);
}

#[test]
fn a_hidden_tab_a_reload_and_the_switch_use_nothing_ahead() {
    let served = Served::start();
    let mut tab = tab_at_home(&served, true);
    tab.set_hidden(true);
    assert_eq!(tab.fetch_ahead("/next").err(), Some(NotFetched::Hidden));
    tab.set_hidden(false);
    assert!(matches!(
        fetch_ahead(&tab, "/next"),
        AheadPhase::Held { .. }
    ));
    // A reload shows nothing held, and leaves the page the answer came from.
    let nav = tab.reload();
    assert_eq!(tab.frame_phase(), None);
    drive(&mut tab, nav);
    assert!(tab.ahead().is_empty());
    // Following the link after it loads the page as always.
    let nav = tab.follow_link("/next").unwrap();
    assert_eq!(tab.frame_phase(), None);
    drive(&mut tab, Some(nav));
    assert_eq!(title(&tab.render()), Some("Next".into()));
    let aheads = served.seen().iter().filter(|s| s.ahead).count();
    assert_eq!(aheads, 1);

    // Off: nothing is fetched ahead, and devtools say so.
    let served = Served::start();
    let tab = tab_at_home(&served, false);
    assert_eq!(tab.fetch_ahead("/next").err(), Some(NotFetched::Off));
    assert_eq!(
        Snapshot::of(&tab).ahead_lines(),
        ["fetch ahead: off".to_owned()]
    );
    assert!(served.seen().iter().all(|s| !s.ahead));
}
