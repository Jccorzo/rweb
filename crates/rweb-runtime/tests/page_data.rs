//! Pages drawn from data: a tab keeps a document or scene page's value as it came, with
//! nothing else requested for it. The tab's states, its navigation guard, history and memory
//! account treat it as any other page.

mod support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::task::Poll;
use std::time::Duration;

use rweb::data::PageData;
use rweb::doc::{DocBlock, Document};
use rweb::scene::{Camera3d, Color, Light3d, Model3d, Scene3dDesc, wire};
use rweb_protocol::cookie::SiteContext;
use rweb_protocol::frame::{Compressed, StreamFlags};
use rweb_protocol::http::{self, Representation, RequestMode};
use rweb_protocol::payload::{RouteHeader, ServerError};
use rweb_protocol::{CapabilityMask, Frame, FrameEncoder};
use rweb_runtime::guest::{GuestEngine, StopReason, VerifiedModule};
use rweb_runtime::tab::{TabError, TabState, View};
use rweb_runtime::transport::{
    FetchError, FetchErrorKind, Fetcher, LoadError, LocalFuture, Request, Response, TransferStats,
    ahead_request, page_request,
};
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits, TabHandle};
use support::*;

fn doc(title: &str) -> Document {
    Document::new()
        .title(title)
        .block(DocBlock::heading(1, title))
        .block(DocBlock::text("Drawn from data."))
}

fn scene() -> Scene3dDesc {
    Scene3dDesc::new(Camera3d::perspective(45.0).eye([0.0, 2.0, 6.0]))
        .light(Light3d::ambient(Color::WHITE, 0.3))
}

/// A page-data stream for `target`: the route header, then (if given) the data frame, split
/// so a test can feed them one by one.
fn data_stream(target: &str, data: Option<&PageData>) -> (Vec<u8>, Vec<u8>) {
    let mut enc = FrameEncoder::new(StreamFlags::PAGE_DATA);
    enc.push(&Frame::RouteHeader(RouteHeader {
        target: target.to_owned(),
        capabilities: CapabilityMask::EMPTY,
    }))
    .unwrap();
    let head = enc.take_bytes();
    let Some(data) = data else {
        return (head, Vec::new());
    };
    let raw = data.encode().unwrap();
    let c = Compressed {
        uncompressed_len: raw.len() as u32,
        bytes: zstd::encode_all(&raw[..], 3).unwrap(),
    };
    enc.push(&match data {
        PageData::Document(_) => Frame::Document(c),
        PageData::Scene(_) => Frame::Scene(c),
    })
    .unwrap();
    let mut rest = enc.take_bytes();
    rest.extend(enc.finish().unwrap());
    (head, rest)
}

fn whole(target: &str, data: &PageData) -> Vec<u8> {
    let (mut head, rest) = data_stream(target, Some(data));
    head.extend(rest);
    head
}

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

fn runtime(server: &Server) -> Runtime {
    Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    )
    .with_guest_engine(Rc::new(NoEngine))
}

fn tab(rt: &Runtime) -> TabHandle {
    rt.open_tab(ORIGIN).unwrap()
}

/// What `t` shows: a data page, or `held` for a page held for its guest.
fn shown(t: &TabHandle) -> String {
    match t.view() {
        View::Page {
            data: PageData::Document(d),
            banner: None,
            ..
        } => format!("document {}", d.title.as_deref().unwrap_or("")),
        View::Page {
            data: PageData::Scene(_),
            banner: None,
            ..
        } => "scene".into(),
        View::Blank if t.state_name() == "held" => "held".into(),
        other => format!("{other:?}"),
    }
}

#[test]
fn a_document_page_comes_as_its_value_and_nothing_else_is_requested() {
    let server = Server::default();
    let (answer, pipe) = Answer::fed();
    server.answer("/orders/7", answer);
    let rt = runtime(&server);
    let t = tab(&rt);
    let data = PageData::Document(doc("Order #7"));
    let (head, rest) = data_stream("/orders/{id}", Some(&data));
    let h = t.clone();
    let mut nav = Box::pin(async move { h.navigate("/orders/7").await });
    assert!(poll_once(&mut nav).is_none());
    assert_eq!(t.state_name(), "fetching");
    pipe.push(&head);
    assert!(poll_once(&mut nav).is_none());
    // The header said the page comes as data.
    assert_eq!(t.state_name(), "awaiting-data");
    pipe.push(&rest);
    pipe.close();
    assert!(poll_once(&mut nav).is_some());
    assert_eq!(t.state_name(), "ready");

    let requests = server.requests.borrow().clone();
    assert_eq!(requests.len(), 1, "one request");
    assert_eq!(requests[0].header(http::HEADER_MODE), Some("full"));

    assert_eq!(shown(&t), "document Order #7");
    let View::Page {
        page,
        data: PageData::Document(d),
        ..
    } = t.view()
    else {
        unreachable!()
    };
    assert_eq!(d, doc("Order #7"));
    let instance = t.borrow();
    let kept = instance.data_page(page).unwrap();
    assert_eq!(kept.path, "/orders/7");
    assert_eq!(kept.data, data);
    assert_eq!(kept.bytes, data.encode().unwrap().len());
    // The data counts as the shown page's.
    assert_eq!(instance.memory().page, kept.bytes);
    assert_eq!(instance.memory().history, 0);
}

#[test]
fn a_scene_page_comes_as_its_scene() {
    let server = Server::default();
    let data = PageData::Scene(Box::new(scene()));
    server.answer("/showroom", Answer::frames(&whole("/showroom", &data)));
    let rt = runtime(&server);
    let t = tab(&rt);
    run(t.navigate("/showroom"));
    assert_eq!(shown(&t), "scene");
    let View::Page {
        data: PageData::Scene(s),
        ..
    } = t.view()
    else {
        unreachable!()
    };
    assert_eq!(*s, scene());
    // The server knows no other form: it was told of one, and did not have to understand it.
    let requests = server.requests.borrow();
    let accept = requests[0].header("accept");
    assert_eq!(http::asked_scene(accept), Some(wire::FORMAT_VERSION));
}

#[test]
fn every_request_for_a_page_says_which_form_of_a_scene_the_runtime_reads() {
    let page = |mode| page_request(ORIGIN, "/showroom", mode, None, SiteContext::SameSite);
    for request in [
        page(RequestMode::Full),
        page(RequestMode::FrameOnly),
        ahead_request(ORIGIN, "/showroom", SiteContext::SameSite),
    ] {
        let accept = request.header("accept");
        assert_eq!(http::asked_scene(accept), Some(wire::FORMAT_VERSION));
        assert_eq!(http::asked_level(accept), Some(rweb_view::vocab::LEVEL));
        assert_eq!(
            Representation::negotiate(accept),
            Some(Representation::Frame)
        );
        assert_eq!(http::Payloads::asked(accept), http::Payloads::Zstd);
    }
}

/// A stream whose data is a scene in the form of `docs/SCENE.md`, in the frame `frame` makes of it.
fn described(raw: Vec<u8>, frame: fn(Vec<u8>) -> Frame) -> Vec<u8> {
    streamed(&frame(raw))
}

/// The showroom's stream, its data in `frame`.
fn streamed(frame: &Frame) -> Vec<u8> {
    let mut enc = FrameEncoder::new(StreamFlags::PAGE_DATA);
    enc.push(&Frame::RouteHeader(RouteHeader {
        target: "/showroom".into(),
        capabilities: CapabilityMask::EMPTY,
    }))
    .unwrap();
    enc.push(frame).unwrap();
    enc.finish().unwrap()
}

fn compressed(raw: Vec<u8>) -> Frame {
    Frame::SceneDesc(Compressed {
        uncompressed_len: raw.len() as u32,
        bytes: zstd::encode_all(&raw[..], 3).unwrap(),
    })
}

#[test]
fn a_scene_any_language_can_write_is_the_same_page() {
    let raw = wire::encode(&scene()).unwrap();
    for frame in [compressed, Frame::SceneDescPlain] {
        let server = Server::default();
        server.answer("/showroom", Answer::frames(&described(raw.clone(), frame)));
        let rt = runtime(&server);
        let t = tab(&rt);
        run(t.navigate("/showroom"));
        assert_eq!(shown(&t), "scene");
        let View::Page {
            page,
            data: PageData::Scene(s),
            ..
        } = t.view()
        else {
            unreachable!()
        };
        assert_eq!(*s, scene());
        assert_eq!(t.borrow().data_page(page).unwrap().bytes, raw.len());
    }
}

#[test]
fn a_scene_that_breaks_its_form_is_a_frame_error() {
    // The old encoding in the new frame, and a model of another origin.
    let old = PageData::Scene(Box::new(scene())).encode().unwrap();
    let mut elsewhere = wire::encode(&scene().model(Model3d::new("m", "/m.glb"))).unwrap();
    let at = elsewhere.len() - b"/m.glb".len();
    elsewhere[at + 1] = b'/';
    for (raw, message) in [
        (old, "version"),
        (elsewhere, "models[0]: `src` is not a path"),
    ] {
        for frame in [compressed, Frame::SceneDescPlain] {
            let server = Server::default();
            server.answer("/showroom", Answer::frames(&described(raw.clone(), frame)));
            let rt = runtime(&server);
            let t = tab(&rt);
            run(t.navigate("/showroom"));
            let said = t.render_view_error().unwrap().to_string();
            assert!(said.contains(message), "{said}");
        }
    }
}

#[test]
fn a_scene_declared_larger_than_any_is_refused_before_it_is_decompressed() {
    for (len, message) in [
        (
            wire::MAX_SCENE_BYTES + 1,
            "declared length is larger than 1048576 bytes",
        ),
        (wire::MAX_SCENE_BYTES, "does not decompress"),
    ] {
        let server = Server::default();
        // What it holds is not a zstd frame, which only shows once it is looked at.
        let frame = Frame::SceneDesc(Compressed {
            uncompressed_len: len as u32,
            bytes: b"not zstd".to_vec(),
        });
        server.answer("/showroom", Answer::frames(&streamed(&frame)));
        let rt = runtime(&server);
        let t = tab(&rt);
        run(t.navigate("/showroom"));
        let said = t.render_view_error().unwrap().to_string();
        assert!(said.contains(message), "{said}");
    }
}

#[test]
fn back_forward_and_reload_treat_a_data_page_as_any_other() {
    let server = Server::default();
    let first = PageData::Document(doc("Orders"));
    server.answer("/orders", Answer::frames(&whole("/orders", &first)));
    let guest = GuestSpec::page("/orders/{id}").encode().all();
    for _ in 0..2 {
        server.answer("/orders/7", Answer::frames(&guest));
    }
    let rt = runtime(&server);
    let t = tab(&rt);
    run(t.navigate("/orders"));
    assert_eq!(shown(&t), "document Orders");
    // An interactive page between: held for its guest.
    run(t.navigate("/orders/7"));
    assert_eq!(shown(&t), "held");
    // Back to the kept data page: no request.
    assert!(run(t.back()));
    assert_eq!(server.requests_to("/orders"), 1);
    assert_eq!(shown(&t), "document Orders");
    // Forward to the held page: it is loaded again (a tab keeps no guest page).
    assert!(run(t.forward()));
    assert_eq!(server.requests_to("/orders/7"), 2);
    assert_eq!(shown(&t), "held");
    assert!(run(t.back()));
    // Reload asks again, as data again.
    let again = PageData::Document(doc("Orders, again"));
    server.answer("/orders", Answer::frames(&whole("/orders", &again)));
    run(t.reload());
    assert_eq!(server.requests_to("/orders"), 2);
    assert_eq!(shown(&t), "document Orders, again");
    let (history, cursor) = {
        let tab = t.borrow();
        let (h, c) = tab.history();
        (h.iter().map(|e| e.path.clone()).collect::<Vec<_>>(), c)
    };
    assert_eq!(history, ["/orders", "/orders/7"]);
    assert_eq!(cursor, Some(0));
}

#[test]
fn the_last_data_page_shows_again_without_a_request() {
    let server = Server::default();
    let orders = PageData::Document(doc("Orders"));
    server.answer("/orders", Answer::frames(&whole("/orders", &orders)));
    let rt = runtime(&server);
    let t = tab(&rt);
    assert!(!t.show_last(), "there is none");
    run(t.navigate("/orders"));
    // Over it stands what did not come, and then what is on its way.
    run(t.navigate("/nobody/answers"));
    assert_eq!(t.state_name(), "failed");
    assert!(t.show_last());
    assert_eq!(shown(&t), "document Orders");
    assert_eq!(t.render_view_error(), None);
    let (slow, pipe) = Answer::fed();
    server.answer("/slow", slow);
    let h = t.clone();
    let mut load = Box::pin(async move { h.navigate("/slow").await });
    assert!(poll_once(&mut load).is_none());
    assert!(t.show_last());
    // What comes of that load is late.
    pipe.push(&whole("/slow", &PageData::Document(doc("Slow"))));
    pipe.close();
    assert!(poll_once(&mut load).is_some());
    assert_eq!(shown(&t), "document Orders");
    assert_eq!(server.requests_to("/orders"), 1);
    assert_eq!(t.borrow().history().0.len(), 1);
}

#[test]
fn a_late_data_page_of_an_older_navigation_is_dropped() {
    let server = Server::default();
    let (slow, pipe) = Answer::fed();
    server.answer("/orders/1", slow);
    server.answer(
        "/orders/2",
        Answer::frames(&whole("/orders/{id}", &PageData::Document(doc("Order #2")))),
    );
    let rt = runtime(&server);
    let t = tab(&rt);
    let h = t.clone();
    let mut first = Box::pin(async move { h.navigate("/orders/1").await });
    assert!(poll_once(&mut first).is_none());
    run(t.navigate("/orders/2"));
    pipe.push(&whole("/orders/{id}", &PageData::Document(doc("Order #1"))));
    pipe.close();
    assert!(poll_once(&mut first).is_some());
    assert_eq!(shown(&t), "document Order #2");
    assert_eq!(t.borrow().history().0.len(), 1);
}

#[test]
fn a_failed_load_or_bad_data_fails_the_navigation() {
    let server = Server::default();
    // The loader failed: the server's error alone.
    let mut enc = FrameEncoder::new(StreamFlags::NONE);
    enc.push(&Frame::ServerError(ServerError {
        status: 404,
        message: "there is no order 99".into(),
    }))
    .unwrap();
    server.answer("/orders/99", Answer::frames(&enc.finish().unwrap()));
    // Data that does not decode as its kind.
    let (head, _) = data_stream("/orders/{id}", None);
    let mut bad = head.clone();
    let mut enc = FrameEncoder::new(StreamFlags::PAGE_DATA);
    enc.push(&Frame::RouteHeader(RouteHeader {
        target: "/orders/{id}".into(),
        capabilities: CapabilityMask::EMPTY,
    }))
    .unwrap();
    enc.take_bytes();
    let garbage = [0xFF; 16];
    enc.push(&Frame::Scene(Compressed {
        uncompressed_len: garbage.len() as u32,
        bytes: zstd::encode_all(&garbage[..], 3).unwrap(),
    }))
    .unwrap();
    bad.extend(enc.finish().unwrap());
    server.answer("/orders/5", Answer::frames(&bad));
    // A page-data stream that ends after its header.
    server.answer("/orders/6", Answer::frames(&head));

    let rt = runtime(&server);
    let t = tab(&rt);
    run(t.navigate("/orders/99"));
    assert_eq!(
        t.render_view_error(),
        Some(TabError::Server {
            path: "/orders/99".into(),
            status: 404,
            message: "there is no order 99".into()
        })
    );
    for path in ["/orders/5", "/orders/6"] {
        run(t.navigate(path));
        assert!(
            matches!(
                t.render_view_error(),
                Some(TabError::Load {
                    error: LoadError::Frames(_),
                    ..
                })
            ),
            "{path}: {:?}",
            t.render_view_error()
        );
    }
    assert_eq!(t.state_name(), "failed");
}

/// Every request to it is refused.
struct Refuses;

impl Fetcher for Refuses {
    fn fetch(&self, _: Request) -> LocalFuture<Result<Response, FetchError>> {
        let refused = FetchError::new(FetchErrorKind::Refused, "nobody listens");
        Box::pin(std::future::ready(Err(refused)))
    }
}

/// Who tells the user why there is no page goes by the types in the tab's error; its text is the one of
/// what happened.
#[test]
fn a_tab_s_error_keeps_what_kind_of_failure_it_was() {
    let server = Server::default();
    let mut gone = Answer::frames(&says(404, "there is no order 7"));
    gone.status = 404;
    server.answer("/orders/7", gone);
    server.answer("/orders/8", Answer::full(503, "text/plain", b"later"));
    let served = runtime(&server);
    let limits = RuntimeLimits::DEFAULT;
    let refused = Runtime::new(Rc::new(Refuses), Rc::new(DefaultEmbedder), limits);
    let status = |status, path: &str, message: Option<&str>| LoadError::Status {
        status,
        url: format!("{ORIGIN}{path}"),
        message: message.map(str::to_owned),
    };
    let nobody = FetchError::new(FetchErrorKind::Refused, "nobody listens");
    for (rt, path, error, text) in [
        (
            &served,
            "/orders/7",
            status(404, "/orders/7", Some("there is no order 7")),
            "the page did not load: /orders/7: http://app.test/orders/7 answered 404",
        ),
        (
            &served,
            "/orders/8",
            status(503, "/orders/8", None),
            "the page did not load: /orders/8: http://app.test/orders/8 answered 503",
        ),
        (
            &refused,
            "/orders/9",
            LoadError::Fetch(nobody),
            "the page did not load: /orders/9: the request failed: nobody listens",
        ),
    ] {
        let t = tab(rt);
        run(t.navigate(path));
        let shown = t.render_view_error().unwrap();
        assert_eq!(shown.to_string(), text);
        let path = path.to_owned();
        assert_eq!(shown, TabError::Load { path, error });
    }
}

/// `status` in the place of a page, with what the server says of it, in frames.
fn says(status: u16, message: &str) -> Vec<u8> {
    let mut enc = FrameEncoder::new(StreamFlags::NONE);
    let message = message.to_owned();
    enc.push(&Frame::ServerError(ServerError { status, message }))
        .unwrap();
    enc.finish().unwrap()
}

/// What the server says with the status of the load that failed in `t`, if that came.
fn said_of(t: &TabHandle) -> Option<String> {
    match t.render_view_error() {
        Some(TabError::Load {
            error: LoadError::Status { message, .. },
            ..
        }) => message,
        other => panic!("not a status: {other:?}"),
    }
}

#[test]
fn a_tab_knows_that_its_server_answered_before_anything_of_the_page_is_here() {
    let server = Server::default();
    let rt = runtime(&server);
    let t = tab(&rt);
    let answered = || match t.borrow().state() {
        TabState::Fetching { answered, .. } => *answered,
        other => panic!("{other:?}"),
    };
    let (answer, nothing) = Answer::awaited();
    server.answer("/a", answer);
    let mut nav = Box::pin(t.navigate("/a"));
    assert!(poll_once(&mut nav).is_none());
    assert!(!answered());
    drop((nav, nothing));

    let (answer, _body) = Answer::fed();
    server.answer("/a", answer);
    let mut nav = Box::pin(t.navigate("/a"));
    assert!(!answered(), "that was another load");
    let moves = t.borrow().moves();
    assert!(poll_once(&mut nav).is_none());
    assert!(answered() && t.borrow().moves() > moves);
}

/// A page that is not there is known by its status: what the server says of it is waited for, but not
/// for long.
#[test]
fn a_status_ends_the_load_though_what_the_server_says_of_it_does_not_come() {
    let server = Server::default();
    let stalled = || {
        let (mut gone, pipe) = Answer::fed();
        gone.status = 404;
        server.answer("/orders/7", gone);
        pipe
    };
    // Without a timer it is not waited for at all.
    let _pipe = stalled();
    let rt = runtime(&server);
    let t = tab(&rt);
    assert!(poll_once(&mut Box::pin(t.navigate("/orders/7"))).is_some());
    assert_eq!(said_of(&t), None);

    let (asked, over) = (Rc::new(RefCell::new(Vec::new())), Rc::new(Cell::new(false)));
    let (log, ends) = (asked.clone(), over.clone());
    rt.set_timer(Rc::new(move |after| {
        log.borrow_mut().push(after);
        let ends = ends.clone();
        Box::pin(std::future::poll_fn(move |_| match ends.get() {
            true => Poll::Ready(()),
            false => Poll::Pending,
        }))
    }));
    let pipe = stalled();
    let mut nav = Box::pin(t.navigate("/orders/7"));
    assert!(poll_once(&mut nav).is_none());
    assert_eq!(*asked.borrow(), [Duration::from_secs(1)]);
    pipe.push(&says(404, "there is no order 7"));
    assert!(poll_once(&mut nav).is_some());
    assert_eq!(said_of(&t).as_deref(), Some("there is no order 7"));

    let _pipe = stalled();
    let mut nav = Box::pin(t.navigate("/orders/7"));
    assert!(poll_once(&mut nav).is_none());
    over.set(true);
    assert!(poll_once(&mut nav).is_some());
    assert_eq!(said_of(&t), None);
}

/// Nobody hears what a server says of a page that was only fetched ahead.
#[test]
fn a_fetch_ahead_ends_with_a_status() {
    let server = Server::default();
    server.answer(
        "/a",
        Answer::frames(&data_page("/a", &PageData::Document(doc("A")))),
    );
    let (mut gone, pipe) = Answer::fed();
    gone.status = 404;
    server.answer("/gone", gone);
    let rt = runtime(&server).with_clock(Rc::new(|| Duration::ZERO));
    rt.set_timer(Rc::new(|_| Box::pin(std::future::pending())));
    rt.set_fetch_ahead(true);
    let t = tab(&rt);
    run(t.navigate("/a"));
    let ahead = t.fetch_ahead("/gone").unwrap();
    run(ahead);
    assert!(!pipe.wanted(), "the rest of it is dropped");
}

/// Answers with the first bytes of a page and then fails, as when no more of it came in time.
struct Dries(Vec<u8>);

struct Then(std::vec::IntoIter<Result<Vec<u8>, FetchError>>);

impl futures_core::Stream for Then {
    type Item = Result<Vec<u8>, FetchError>;
    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> Poll<Option<Self::Item>> {
        Poll::Ready(self.0.next())
    }
}

impl Fetcher for Dries {
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
        let dry = FetchError::new(FetchErrorKind::TimedOut, "no more came");
        let body = vec![Ok(self.0.clone()), Err(dry)].into_iter();
        Box::pin(std::future::ready(Ok(Response {
            reused: None,
            url: request.url,
            status: 200,
            headers: vec![("content-type".into(), http::MEDIA_FRAME.into())],
            body: Box::pin(Then(body)),
        })))
    }
}

fn dries(page: Vec<u8>) -> TabHandle {
    let limits = RuntimeLimits::DEFAULT;
    let rt = Runtime::new(Rc::new(Dries(page)), Rc::new(DefaultEmbedder), limits);
    let t = tab(&rt);
    run(t.navigate("/long"));
    t
}

#[test]
fn a_tab_s_error_keeps_the_kind_of_a_failure_that_came_after_the_answer_began() {
    let (head, _) = data_stream("/long", None);
    let error = dries(head).render_view_error().unwrap();
    let TabError::Load {
        error: LoadError::Fetch(e),
        ..
    } = &error
    else {
        panic!("{error:?}")
    };
    assert_eq!(e.kind(), FetchErrorKind::TimedOut);
    assert_eq!(
        error.to_string(),
        "the page did not load: /long: the request failed: no more came"
    );
}

/// So does what kept a guest module from coming.
#[test]
fn a_module_that_stops_coming_keeps_the_kind_of_that_failure() {
    use rweb_runtime::guest::{ModuleFetchError, ModuleHash, fetch_module};
    let limits = RuntimeLimits::DEFAULT.guest;
    let stats = TransferStats::default();
    let fetch = |fetcher: &dyn Fetcher, size| {
        let hash = ModuleHash::of(b"module");
        run(fetch_module(fetcher, ORIGIN, hash, size, &limits, &stats))
    };
    for (fetcher, size, kind, text) in [
        (
            &Refuses as &dyn Fetcher,
            6,
            FetchErrorKind::Refused,
            "the module could not be fetched: nobody listens",
        ),
        (
            &Dries(b"mod".to_vec()),
            6,
            FetchErrorKind::TimedOut,
            "the module could not be fetched: the request failed: no more came",
        ),
        // More of it than was announced.
        (
            &Dries(b"mod".to_vec()),
            2,
            FetchErrorKind::Unreadable,
            "the module could not be fetched: a guest module is larger than 2 bytes",
        ),
    ] {
        let error = fetch(fetcher, size).unwrap_err();
        assert_eq!(error.to_string(), text);
        let ModuleFetchError::Fetch(e) = error else {
            panic!("{error:?}")
        };
        assert_eq!(e.kind(), kind, "{text}");
    }
}

/// Why a page that was arriving in parts was cut names the path once, and what failed.
#[test]
fn what_cut_a_page_says_what_failed() {
    let page = ["two", "three"]
        .into_iter()
        .fold(doc("Long"), |d, text| d.block(DocBlock::text(text)));
    let parts = content_parts("/long", &page, &[2]);
    let cut = dries(parts[..2].concat());
    let View::Page { banner, .. } = cut.view() else {
        panic!("{:?}", cut.view())
    };
    let why = "/long: the request failed: no more came";
    assert_eq!(banner, Some(TabError::Cut(why.to_owned())));
}

/// A small extension for these tests: the error a tab's view shows, if any.
trait ViewError {
    fn render_view_error(&self) -> Option<TabError>;
}

impl ViewError for TabHandle {
    fn render_view_error(&self) -> Option<TabError> {
        match self.view() {
            View::Error(e) => Some(e),
            View::Page {
                banner: Some(e), ..
            } => Some(e),
            _ => None,
        }
    }
}
