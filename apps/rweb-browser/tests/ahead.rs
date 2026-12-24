//! Following a link whose answer was fetched ahead, in a browser tab without a window, over
//! the browser's network thread against a loopback server that answers with prepared frame
//! streams: the held page drawn at once, before the load's answer arrives; the same page from
//! the load changing nothing, a different one replacing it (counted); a hidden tab, a reload
//! and the switch fetching or using nothing ahead; devtools saying what is held; and every
//! request of it on the one connection kept open. And what is done where the user may go next
//! (`Tabs::may_go`): a connection opened to the origin of a link that leaves the page's, or of
//! a typed address the user was at before, carrying nothing until the navigation takes it; and
//! nothing where the user was not, may not go, or does not want it.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use hyper::body::{Body, Bytes, Incoming};
use hyper_util::rt::TokioIo;
use rweb::data::PageData;
use rweb::doc::content::Content;
use rweb::doc::{DocBlock, Document, InlineSpan};
use rweb_browser::address::Address;
use rweb_browser::ahead::{Ahead, MayGo, NotAhead};
use rweb_browser::devtools::Snapshot;
use rweb_browser::embedder::BrowserEmbedder;
use rweb_browser::guest::{FramePhase, TakenBy, Takeover};
use rweb_browser::net::ThreadedFetcher;
use rweb_browser::tab::PageOutput;
use rweb_browser::tab::{BrowserTab, LoadState, Nav, PageView};
use rweb_browser::tabs::Tabs;
use rweb_browser::web::{WebProfile, WebSurfaces};
use rweb_protocol::frame::{Compressed, StreamFlags};
use rweb_protocol::http::{self, MEDIA_FRAME};
use rweb_protocol::payload::RouteHeader;
use rweb_protocol::{CapabilityMask, Frame, FrameEncoder};
use rweb_runtime::RuntimeLimits;
use rweb_runtime::ahead::{AheadLimits, AheadPhase, NotFetched};
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::native::NativeConfig;
use rweb_runtime::transport::{LocalFuture, NotConnected};
use rweb_webview::{UnlistedHtml, WebFallbackMode};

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
        capabilities: CapabilityMask::EMPTY,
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

/// What a server sends of `d` as content, cut after `first` blocks: the stream up to and with its
/// first part, and what comes after that, which a fetch ahead (a frame-only stream) does not get.
fn content(flags: StreamFlags, target: &str, d: &Document, first: usize) -> [Vec<u8>; 2] {
    let content = Content::new(d).unwrap();
    let frame = |raw: &[u8]| {
        Frame::Content(Compressed {
            uncompressed_len: raw.len() as u32,
            bytes: zstd::encode_all(raw, 3).unwrap(),
        })
    };
    let mut enc = FrameEncoder::new(flags);
    enc.push(&header(target)).unwrap();
    enc.push(&frame(content.first(first))).unwrap();
    let start = enc.take_bytes();
    if flags != StreamFlags::FRAME_ONLY {
        enc.push(&frame(content.more(first, content.blocks())))
            .unwrap();
        enc.push(&Frame::ContentEnd).unwrap();
    }
    [start, enc.finish().unwrap()]
}

/// An answer's body in parts, each after the first sent once the door is open.
struct Parts {
    parts: VecDeque<Bytes>,
    door: Arc<Gate>,
    passing: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
}

impl Parts {
    fn new(parts: impl IntoIterator<Item = Vec<u8>>, door: Arc<Gate>) -> Self {
        let parts = parts.into_iter().filter(|p| !p.is_empty());
        Self {
            parts: parts.map(Bytes::from).collect(),
            door,
            passing: None,
        }
    }
}

impl Body for Parts {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Bytes>, Self::Error>>> {
        if let Some(passing) = &mut self.passing {
            std::task::ready!(passing.as_mut().poll(cx));
        }
        let part = self.parts.pop_front();
        let door = self.door.clone();
        self.passing = Some(Box::pin(async move { door.pass().await }));
        Poll::Ready(part.map(|p| Ok(hyper::body::Frame::data(p))))
    }

    fn is_end_stream(&self) -> bool {
        self.parts.is_empty()
    }

    /// The answer has its length, so its connection is free again once its bytes are in.
    fn size_hint(&self) -> hyper::body::SizeHint {
        hyper::body::SizeHint::with_exact(self.parts.iter().map(|p| p.len() as u64).sum())
    }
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
/// gate), and `/long` with `parts` as content (cut after that many blocks: what follows them
/// waits at the gate, and all of it that a navigation gets at the first gate); counting its
/// connections and logging its requests.
struct Served {
    _rt: tokio::runtime::Runtime,
    origin: String,
    accepts: Arc<AtomicUsize>,
    seen: Arc<Mutex<Vec<Seen>>>,
    gate: Arc<Gate>,
    first: Arc<Gate>,
    next: Arc<Mutex<Document>>,
    parts: Arc<Mutex<Option<(Document, usize)>>>,
}

impl Served {
    fn start() -> Self {
        Self::keeping(true)
    }

    /// One that keeps its connections open after an answer (`keep`), or closes each.
    fn keeping(keep: bool) -> Self {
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
        let first = Arc::new(Gate::default());
        first.set(true);
        let next = Arc::new(Mutex::new(doc("Next", None)));
        let parts = Arc::new(Mutex::new(None::<(Document, usize)>));
        let (count, log, door, page) = (accepts.clone(), seen.clone(), gate.clone(), next.clone());
        let (long, begins) = (parts.clone(), first.clone());
        rt.spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                count.fetch_add(1, Ordering::SeqCst);
                let (log, door, page) = (log.clone(), door.clone(), page.clone());
                let (long, begins) = (long.clone(), begins.clone());
                let service = hyper::service::service_fn(move |req: hyper::Request<Incoming>| {
                    let path = req.uri().path().to_owned();
                    let ahead = req.headers().get(http::HEADER_PURPOSE).is_some();
                    log.lock().unwrap().push(Seen {
                        path: path.clone(),
                        ahead,
                    });
                    let next = page.lock().unwrap().clone();
                    let long = long.lock().unwrap().clone();
                    let (door, begins) = (door.clone(), begins.clone());
                    async move {
                        let flags = match ahead {
                            true => StreamFlags::FRAME_ONLY,
                            false => StreamFlags::PAGE_DATA,
                        };
                        let whole = |bytes: Vec<u8>| [bytes, Vec::new()];
                        let parts = match (path.as_str(), long) {
                            ("/", _) => whole(stream(flags, "/", &doc("Home", Some("/next")))),
                            ("/next", _) => {
                                if !ahead {
                                    door.pass().await;
                                }
                                whole(stream(flags, "/next", &next))
                            }
                            ("/long", Some((d, first))) => {
                                if !ahead {
                                    begins.pass().await;
                                }
                                content(flags, "/long", &d, first)
                            }
                            _ => whole(Vec::new()),
                        };
                        let body = Parts::new(parts, door);
                        Ok::<_, std::convert::Infallible>(
                            hyper::Response::builder()
                                .status(if body.is_end_stream() { 404 } else { 200 })
                                .header("content-type", MEDIA_FRAME)
                                .body(body)
                                .unwrap(),
                        )
                    }
                });
                tokio::spawn(
                    hyper::server::conn::http1::Builder::new()
                        .keep_alive(keep)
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
            first,
            next,
            parts,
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
    // (It is on its way: it may or may not be there yet.)
    let so_far = served.seen();
    assert_eq!(
        so_far,
        [seen("/", false), seen("/next", true), seen("/next", false)][..so_far.len()]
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
fn a_held_first_part_of_a_document_goes_on_with_the_load_and_replaces_nothing() {
    use rweb_browser::urlbar::Progress;
    let long = (0..5).fold(doc("Long", None), |d, i| {
        d.block(DocBlock::text(format!("Paragraph {i}.")))
    });
    let blocks = |tab: &mut BrowserTab| match tab.render() {
        PageView::Page {
            output: PageOutput::Document(d),
            banner: None,
            ..
        } => d.blocks.len(),
        other => panic!("{other:?}"),
    };
    // The rest of the page waits, or is in before the load is looked at.
    for waits in [true, false] {
        let served = Served::start();
        *served.parts.lock().unwrap() = Some((long.clone(), 2));
        let mut tab = tab_at_home(&served, true);
        assert!(matches!(
            fetch_ahead(&tab, "/long"),
            AheadPhase::Held { .. }
        ));

        // What was held shows at once, before anything of the load is there.
        served.gate.set(!waits);
        served.first.set(false);
        let mut nav = tab.follow_link("/long").unwrap();
        assert_eq!(blocks(&mut tab), 2);
        assert_eq!(tab.frame_phase(), Some(FramePhase::Ahead { waiting: 0 }));
        served.first.set(true);
        if waits {
            // The load's first part is the same: the page is the load's from here on, and still
            // the page that was drawn.
            assert!(poll_until(&mut nav.future, || tab.is_growing()).is_none());
            assert_eq!(blocks(&mut tab), 2);
            let state = tab.load_state();
            assert!(
                matches!(
                    state,
                    LoadState::Loading {
                        progress: Progress::Rest,
                        ..
                    }
                ),
                "{state:?}"
            );
            served.gate.set(true);
        }
        let result = poll_until(&mut nav.future, || false).unwrap();
        assert!(tab.finished(nav.generation, result).next().is_none());
        assert_eq!(blocks(&mut tab), long.blocks.len());
        assert!(matches!(tab.load_state(), LoadState::Ready { .. }));
        assert_eq!(
            tab.frame_phase(),
            Some(FramePhase::TakenOver(Takeover::Matched {
                by: TakenBy::Load,
                delivered: 0
            })),
            "{waits}"
        );
        assert_eq!(tab.frames_replaced(), 0);
    }
}

#[test]
fn whoever_drew_a_document_is_given_what_is_new_of_it() {
    let long = (0..5).fold(doc("Long", None), |d, i| {
        d.block(DocBlock::text(format!("Paragraph {i}.")))
    });
    let served = Served::start();
    *served.parts.lock().unwrap() = Some((long.clone(), 2));
    let mut tab = tab_at_home(&served, false);
    served.gate.set(false);
    let mut nav = tab.follow_link("/long").unwrap();
    assert!(poll_until(&mut nav.future, || tab.is_growing()).is_none());
    let PageView::Page {
        page,
        output: PageOutput::Document(d),
        ..
    } = tab.render()
    else {
        panic!("{:?}", tab.render());
    };
    assert_eq!(d.blocks, long.blocks[..2]);
    let at = tab.loads_in().unwrap();
    let new = |tab: &mut BrowserTab, have| match tab.render_after(Some((at, page, have))) {
        PageView::Page {
            page: same,
            output: PageOutput::More(blocks),
            banner: None,
        } if same == page => blocks,
        other => panic!("{other:?}"),
    };
    assert_eq!(new(&mut tab, 2), []);
    served.gate.set(true);
    let result = poll_until(&mut nav.future, || false).unwrap();
    assert!(tab.finished(nav.generation, result).next().is_none());
    assert_eq!(new(&mut tab, 2), long.blocks[2..]);
    // Who drew another page, or more than there is of this one, gets all of it.
    let elsewhere = rweb_runtime::PageId(page.0 + 100);
    for have in [(at, elsewhere, 2), (at, page, 99)] {
        assert!(matches!(
            tab.render_after(Some(have)),
            PageView::Page { output: PageOutput::Document(d), .. } if d == long
        ));
    }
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

// ---- where the user may go next ---------------------------------------------------------------

/// A window's tabs under `mode`, the first showing `served`'s `/`.
fn tabs_at_home(served: &Served, mode: WebFallbackMode, connect_ahead: bool) -> Tabs {
    let fetcher = ThreadedFetcher::native(NativeConfig::default(), CookieJar::default()).unwrap();
    let embedder = Rc::new(BrowserEmbedder::new());
    let runtime = rweb_browser::runtime(
        Rc::new(fetcher),
        embedder.clone(),
        RuntimeLimits::DEFAULT,
        None,
    )
    .with_connect_ahead(connect_ahead);
    let profile = WebProfile::new(mode, [""; 0], CookieJar::default()).unwrap();
    let web = WebSurfaces::new(Rc::new(profile), embedder);
    let mut tabs = Tabs::with_web(Rc::new(runtime), Rc::new(web));
    visit(&mut tabs, &served.url("/"));
    assert_eq!(title(&tabs.active_mut().render()), Some("Home".into()));
    tabs
}

/// Types `url` in the active tab, enters it and sees its load to the end.
fn visit(tabs: &mut Tabs, url: &str) {
    let nav = tabs.active_mut().submit(url);
    drive(tabs.active_mut(), nav);
}

fn link<'a>(tabs: &Tabs, href: &'a str) -> MayGo<'a> {
    let tab = tabs.id(tabs.active_index()).unwrap();
    MayGo::Link { tab, href }
}

/// How the connection opened ahead for `to` went.
fn connected(tabs: &Tabs, to: MayGo<'_>) -> Result<(), NotConnected> {
    match tabs.may_go(to) {
        Ok(Ahead::Connection(opening)) => block_on(opening),
        other => panic!("a connection, not {other:?}"),
    }
}

#[test]
fn a_link_to_another_origin_is_connected_to_ahead_and_carries_the_navigation() {
    let (served, other) = (Served::start(), Served::start());
    let mut tabs = tabs_at_home(&served, WebFallbackMode::UnrestrictedPublic, true);
    let href = other.url("/next");
    assert_eq!(connected(&tabs, link(&tabs, &href)), Ok(()));
    // Resting there again opens no second one.
    let again = connected(&tabs, link(&tabs, &href));
    assert_eq!(again, Err(NotConnected::Connected));
    // The navigation's request is the first thing the server hears, on that one connection.
    let nav = tabs.active_mut().follow_link(&href).unwrap();
    drive(tabs.active_mut(), Some(nav));
    assert_eq!(title(&tabs.active_mut().render()), Some("Next".into()));
    assert_eq!(other.seen(), [seen("/next", false)]);
    assert_eq!(other.accepts.load(Ordering::SeqCst), 1);

    // A link on the page's own origin is fetched ahead instead.
    let ahead = tabs.may_go(link(&tabs, "/"));
    assert!(matches!(ahead, Ok(Ahead::Page(_))), "{ahead:?}");
}

#[test]
fn a_typed_address_is_connected_to_ahead_only_where_the_user_was() {
    let served = Served::start();
    // Each answer closes its connection: only one opened ahead can be open.
    let other = Served::keeping(false);
    let mut tabs = tabs_at_home(&served, WebFallbackMode::UnrestrictedPublic, true);
    let typed = other.url("/next");
    let nothing = |tabs: &Tabs, text: &str| tabs.may_go(MayGo::Typed(text)).unwrap_err();
    assert_eq!(nothing(&tabs, &typed), NotAhead::NeverShown);
    // An address that never showed anything was not visited.
    let mut address = Address::parse(&typed).unwrap();
    address.path = "/missing".into();
    let nav = tabs.active_mut().open(address);
    drive(tabs.active_mut(), Some(nav));
    assert_eq!(nothing(&tabs, &typed), NotAhead::NeverShown);
    assert_eq!(other.accepts.load(Ordering::SeqCst), 1);

    // The user was there, in any tab of the window: what is typed so far goes there.
    visit(&mut tabs, &typed);
    assert_eq!(other.accepts.load(Ordering::SeqCst), 2);
    tabs.new_tab();
    let host = typed.trim_start_matches("http://").to_owned();
    assert_eq!(connected(&tabs, MayGo::Typed(&host)), Ok(()));
    visit(&mut tabs, &host);
    assert_eq!(title(&tabs.active_mut().render()), Some("Next".into()));
    assert_eq!(other.accepts.load(Ordering::SeqCst), 3);
    assert_eq!(other.seen().len(), 3);

    // Not another port of the host, nor what is no address.
    let port = other.origin.rsplit(':').next().unwrap();
    let less = other.origin.strip_suffix(&port[1..]).unwrap();
    assert_eq!(nothing(&tabs, less), NotAhead::NeverShown);
    for text in ["", "two words", "http://example.com/", "file:///etc/passwd"] {
        let why = nothing(&tabs, text);
        assert!(matches!(why, NotAhead::NoAddress(_)), "{text:?}: {why}");
    }
}

#[test]
fn nothing_is_connected_to_ahead_where_the_page_may_not_go_or_when_switched_off() {
    let (served, other) = (Served::start(), Served::start());
    let href = other.url("/next");
    let mut tabs = tabs_at_home(&served, WebFallbackMode::UnrestrictedPublic, true);
    for bad in ["http://example.com/", "mailto:a@b.example", "https://"] {
        let why = tabs.may_go(link(&tabs, bad)).unwrap_err();
        assert!(matches!(why, NotAhead::BadLink(_)), "{bad}: {why}");
    }
    tabs.active_mut().set_hidden(true);
    let why = tabs.may_go(link(&tabs, &href)).unwrap_err();
    assert_eq!(why, NotAhead::Hidden);
    let gone = MayGo::Link {
        tab: 99,
        href: &href,
    };
    assert_eq!(tabs.may_go(gone).unwrap_err(), NotAhead::NotShowing);

    // The policy sends the link out of this browser.
    let mode = WebFallbackMode::BrandedAppShell {
        primary_rust_origin: served.origin.clone(),
        allowed_html_hosts: Vec::new(),
        unlisted: UnlistedHtml::OpenExternally,
    };
    let tabs = tabs_at_home(&served, mode, true);
    let why = tabs.may_go(link(&tabs, &href)).unwrap_err();
    assert_eq!(why, NotAhead::NotAllowed);

    // Off, for a link and for an address the user was at; devtools say so.
    let mut tabs = tabs_at_home(&served, WebFallbackMode::UnrestrictedPublic, false);
    let off = Err(NotConnected::Off);
    assert_eq!(connected(&tabs, link(&tabs, &href)), off);
    assert_eq!(connected(&tabs, MayGo::Typed(&served.origin)), off);
    let lines = Snapshot::of(tabs.active()).ahead_lines();
    assert_eq!(lines, ["connect ahead: off", "fetch ahead: nothing held"]);

    // The server has heard of none of it: this visit's connection is its first.
    visit(&mut tabs, &href);
    assert_eq!(other.seen(), [seen("/next", false)]);
    assert_eq!(other.accepts.load(Ordering::SeqCst), 1);
}
