//! Pages drawn from data: a runtime that draws document and scene pages from their data says
//! so in its page requests, and keeps such a page's value as it came: nothing requested,
//! compiled or run for it. The tab's states, its navigation guard, history and memory account
//! treat it as any other page.

mod support;

use std::rc::Rc;

use rweb::data::PageData;
use rweb::doc::{DocBlock, Document};
use rweb::scene::{Camera3d, Scene3dDesc};
use rweb_protocol::frame::{Compressed, StreamFlags};
use rweb_protocol::http::{self, DataKinds};
use rweb_protocol::payload::{EntryPoint, RouteHeader, ServerError};
use rweb_protocol::{CapabilityMask, Frame, FrameEncoder};
use rweb_runtime::tab::{PageOutput, TabError, View};
use rweb_runtime::tree::{TreeElement, TreeTab};
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use support::*;

const PAGES: &str = "\
use rweb::prelude::*;
// item
pub fn detail(id: u64) -> Document {
    Document::new().title(format!(\"Order #{}\", id))
}";

fn doc(title: &str) -> Document {
    Document::new()
        .title(title)
        .block(DocBlock::heading(1, title))
        .block(DocBlock::text("Drawn from data."))
}

fn scene() -> Scene3dDesc {
    Scene3dDesc::new(Camera3d::perspective(45.0).eye([0.0, 2.0, 6.0]))
}

/// A page-data stream for `target`: the route header, then (if given) the data frame, split
/// so a test can feed them one by one.
fn data_stream(target: &str, data: Option<&PageData>) -> (Vec<u8>, Vec<u8>) {
    let mut enc = FrameEncoder::new(StreamFlags::PAGE_DATA);
    enc.push(&Frame::RouteHeader(RouteHeader {
        target: target.to_owned(),
        entry: Some(EntryPoint {
            module: "pages".into(),
            function: "detail".into(),
        }),
        capabilities: CapabilityMask::EMPTY,
        modules: Vec::new(),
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

fn runtime(server: &Server) -> Runtime {
    Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    )
    .with_page_data(DataKinds::ALL)
}

fn tab(rt: &Runtime) -> TreeTab {
    rt.open_tree_tab(ORIGIN).unwrap()
}

fn shown(view: &View<TreeElement>) -> String {
    match view {
        View::Page {
            output: PageOutput::Document(d),
            banner: None,
            ..
        } => format!("document {}", d.title.as_deref().unwrap_or("")),
        View::Page {
            output: PageOutput::Scene(_),
            banner: None,
            ..
        } => "scene".into(),
        View::Page {
            output: PageOutput::Element(_),
            banner: None,
            ..
        } => "element".into(),
        other => format!("{other:?}"),
    }
}

#[test]
fn a_document_page_comes_as_its_value_and_no_code_is_requested_or_compiled() {
    let server = Server::default();
    let (answer, pipe) = Answer::fed();
    server.answer("/orders/7", answer);
    let rt = runtime(&server);
    let mut t = tab(&rt);
    let data = PageData::Document(doc("Order #7"));
    let (head, rest) = data_stream("/orders/{id}", Some(&data));
    let h = t.handle().clone();
    let mut nav = Box::pin(async move { h.navigate("/orders/7").await });
    assert!(poll_once(&mut nav).is_none());
    assert_eq!(t.handle().state_name(), "fetching");
    pipe.push(&head);
    assert!(poll_once(&mut nav).is_none());
    // The header said the page comes as data: no code is on its way, none is compiled.
    assert_eq!(t.handle().state_name(), "awaiting-data");
    pipe.push(&rest);
    pipe.close();
    assert!(poll_once(&mut nav).is_some());
    assert_eq!(t.handle().state_name(), "ready");

    // The request said which kinds this runtime draws from data.
    let requests = server.requests.borrow().clone();
    assert_eq!(requests.len(), 1, "one request: no symbol fetch");
    assert_eq!(
        requests[0].header(http::HEADER_DATA),
        Some("document, scene")
    );
    assert_eq!(requests[0].header(http::HEADER_MODE), Some("full"));

    let view = t.render();
    assert_eq!(shown(&view), "document Order #7");
    let View::Page {
        page,
        output: PageOutput::Document(d),
        ..
    } = &view
    else {
        unreachable!()
    };
    assert_eq!(d, &doc("Order #7"));
    let instance = t.handle().borrow();
    assert!(instance.page(*page).is_none(), "no compiled page");
    let kept = instance.data_page(*page).unwrap();
    assert_eq!(kept.path, "/orders/7");
    assert_eq!(kept.data, data);
    assert_eq!(kept.bytes, data.encode().unwrap().len());
    assert_eq!(
        instance.cache().borrow().len(),
        0,
        "no item came or was cached"
    );
    // The data counts as the shown page's, as props do.
    assert_eq!(instance.memory().code, 0);
    assert_eq!(instance.memory().props, kept.bytes);
}

#[test]
fn a_scene_page_comes_as_its_scene() {
    let server = Server::default();
    let data = PageData::Scene(Box::new(scene()));
    server.answer("/showroom", Answer::frames(&whole("/showroom", &data)));
    let rt = runtime(&server);
    let mut t = tab(&rt);
    run(t.handle().navigate("/showroom"));
    let view = t.render();
    assert_eq!(shown(&view), "scene");
    let View::Page {
        output: PageOutput::Scene(s),
        ..
    } = view
    else {
        unreachable!()
    };
    assert_eq!(*s, scene());
}

#[test]
fn a_runtime_that_does_not_draw_data_sends_no_header() {
    let server = Server::default();
    server.answer(
        "/orders/7",
        Answer::frames(
            &PageSpec::page("/orders/{id}", ("pages", "detail"), &[("pages", PAGES)])
                .props(Vec::new())
                .encode()
                .all(),
        ),
    );
    let rt = Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    );
    assert_eq!(rt.page_data(), DataKinds::NONE);
    let mut t = tab(&rt);
    run(t.handle().navigate("/orders/7"));
    assert_eq!(server.requests.borrow()[0].header(http::HEADER_DATA), None);
    // It runs the page's code, as before.
    assert_eq!(shown(&t.render()), "document Order #7");
}

#[test]
fn back_forward_and_reload_treat_a_data_page_as_any_other() {
    let server = Server::default();
    let first = PageData::Document(doc("Orders"));
    server.answer("/orders", Answer::frames(&whole("/orders", &first)));
    server.answer(
        "/orders/7",
        Answer::frames(
            &PageSpec::page("/orders/{id}", ("pages", "detail"), &[("pages", PAGES)])
                .props(Vec::new())
                .encode()
                .all(),
        ),
    );
    let rt = runtime(&server);
    let mut t = tab(&rt);
    run(t.handle().navigate("/orders"));
    assert_eq!(shown(&t.render()), "document Orders");
    // A page whose server sent its code still runs it.
    run(t.handle().navigate("/orders/7"));
    assert_eq!(shown(&t.render()), "document Order #7");
    // Back to the kept data page: no request.
    assert!(run(t.handle().back()));
    assert_eq!(server.requests_to("/orders"), 1);
    assert_eq!(shown(&t.render()), "document Orders");
    assert!(run(t.handle().forward()));
    assert_eq!(shown(&t.render()), "document Order #7");
    assert!(run(t.handle().back()));
    // Reload asks again, as data again.
    let again = PageData::Document(doc("Orders, again"));
    server.answer("/orders", Answer::frames(&whole("/orders", &again)));
    run(t.handle().reload());
    assert_eq!(server.requests_to("/orders"), 2);
    assert_eq!(shown(&t.render()), "document Orders, again");
    let (history, cursor) = {
        let tab = t.handle().borrow();
        let (h, c) = tab.history();
        (h.iter().map(|e| e.path.clone()).collect::<Vec<_>>(), c)
    };
    assert_eq!(history, ["/orders", "/orders/7"]);
    assert_eq!(cursor, Some(0));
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
    let mut t = tab(&rt);
    let h = t.handle().clone();
    let mut first = Box::pin(async move { h.navigate("/orders/1").await });
    assert!(poll_once(&mut first).is_none());
    run(t.handle().navigate("/orders/2"));
    pipe.push(&whole("/orders/{id}", &PageData::Document(doc("Order #1"))));
    pipe.close();
    assert!(poll_once(&mut first).is_some());
    assert_eq!(shown(&t.render()), "document Order #2");
    assert_eq!(t.handle().borrow().history().0.len(), 1);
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
        entry: Some(EntryPoint {
            module: "pages".into(),
            function: "detail".into(),
        }),
        capabilities: CapabilityMask::EMPTY,
        modules: Vec::new(),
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
    let mut t = tab(&rt);
    run(t.handle().navigate("/orders/99"));
    assert_eq!(
        t.render_view_error(),
        Some(TabError::Server {
            status: 404,
            message: "there is no order 99".into()
        })
    );
    for path in ["/orders/5", "/orders/6"] {
        run(t.handle().navigate(path));
        assert!(
            matches!(t.render_view_error(), Some(TabError::Load(_))),
            "{path}: {:?}",
            t.render_view_error()
        );
    }
    assert_eq!(t.handle().state_name(), "failed");
}

#[test]
fn a_code_only_request_never_asks_for_data_and_refuses_it() {
    let server = Server::default();
    server.answer(
        "/orders/7",
        Answer::frames(&whole("/orders/{id}", &PageData::Document(doc("x")))),
    );
    let rt = runtime(&server);
    let mut t = tab(&rt);
    run(t.handle().open_with_props("/orders/7", Vec::new()));
    let req = &server.requests.borrow()[0];
    assert_eq!(req.header(http::HEADER_MODE), Some("code"));
    assert_eq!(req.header(http::HEADER_DATA), None);
    assert!(matches!(t.render_view_error(), Some(TabError::Load(_))));
}

/// A small extension for these tests: the error a tab's view shows, if any.
trait ViewError {
    fn render_view_error(&mut self) -> Option<TabError>;
}

impl ViewError for TreeTab {
    fn render_view_error(&mut self) -> Option<TabError> {
        match self.render() {
            View::Error(e) => Some(e),
            View::Page {
                banner: Some(e), ..
            } => Some(e),
            _ => None,
        }
    }
}
