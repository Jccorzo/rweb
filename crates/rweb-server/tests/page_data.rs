//! Document and scene pages as data: their stream is the route header and the page's value,
//! rendered natively from the loader's props. A loader that fails ends the stream with its
//! error alone, and so does a render that fails (a `500` that says nothing of why). A
//! frame-only request gets each kind's frame.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use rweb::data::{DataKind, PageData};
use rweb::meta::{BoxFuture, LoadError, Loaded, PageMeta, RenderError, Wants};
use rweb_protocol::frame::{Frame, FrameDecoder, FrameKind, FrameLimits, StreamFlags};
use rweb_protocol::http::{MEDIA_FRAME, VARY_PAGE};
use rweb_server::AppBundle;
use rweb_server::first_frame::{FIRST_FLIGHT_BUDGET, FirstFrameOutcome};
use rweb_server::http::{Server, ServerConfig};
use tower::ServiceExt;

mod support;

fn bundle() -> AppBundle {
    rweb_example_orders::bundle().unwrap()
}

fn server() -> Server {
    support::server(bundle(), ServerConfig::default())
}

/// The raw answer to a frame request for `path` with these extra headers.
async fn answer(server: &Server, path: &str, headers: &[(&str, &str)]) -> (StatusCode, Vec<u8>) {
    let mut req = Request::get(path).header(header::ACCEPT, MEDIA_FRAME);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let res = server
        .router()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    if status == StatusCode::OK {
        assert_eq!(res.headers()["content-type"], MEDIA_FRAME);
        assert_eq!(res.headers()["vary"], VARY_PAGE);
    }
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (status, bytes.to_vec())
}

/// A stream's flags and frames.
fn frames(bytes: &[u8]) -> (StreamFlags, Vec<Frame>) {
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    let mut input = bytes;
    let mut frames = Vec::new();
    while let Some(f) = dec.feed(&mut input).unwrap() {
        frames.push(f);
    }
    dec.finish().unwrap();
    (dec.flags(), frames)
}

fn kinds(frames: &[Frame]) -> Vec<u8> {
    frames.iter().map(|f| f.kind().as_u8()).collect()
}

/// The page data in `frames`, decompressed and decoded.
fn data(frames: &[Frame]) -> Option<PageData> {
    frames.iter().find_map(|f| {
        let (kind, c) = match f {
            Frame::Document(c) => (DataKind::Document, c),
            Frame::Scene(c) => (DataKind::Scene, c),
            _ => return None,
        };
        let raw = zstd::bulk::decompress(&c.bytes, c.uncompressed_len as usize).unwrap();
        Some(PageData::decode(kind, &raw).unwrap())
    })
}

/// What the page at `path` renders natively from its loader's result, as HTML gets it.
async fn rendered(path: &str) -> PageData {
    let manifest = rweb_example_orders::manifest();
    let (page, params) = manifest
        .pages()
        .iter()
        .find_map(|p| p.pattern().unwrap().matches(path).map(|m| (p, m)))
        .unwrap();
    let loaded = (page.load)(params, Wants::PropsAndRender).await.unwrap();
    loaded.rendered.unwrap().unwrap().into_data().unwrap()
}

/// Every document and scene page of the example app, with its kind.
const DATA_PAGES: [(&str, DataKind); 4] = [
    ("/orders", DataKind::Document),
    ("/orders/2", DataKind::Document),
    ("/handbook", DataKind::Document),
    ("/showroom", DataKind::Scene),
];

#[tokio::test]
async fn a_document_or_scene_page_s_stream_is_its_route_header_and_its_value() {
    let server = server();
    for (path, kind) in DATA_PAGES {
        let (status, bytes) = answer(&server, path, &[]).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        let (flags, frames) = frames(&bytes);
        assert_eq!(flags, StreamFlags::PAGE_DATA, "{path}");
        assert_eq!(kinds(&frames), [0x01, kind.frame_kind().as_u8()], "{path}");
        let Frame::RouteHeader(h) = &frames[0] else {
            unreachable!()
        };
        assert_eq!(h.target, server_route(path), "{path}");
        // The value is the page's own, from the same loader result HTML gets.
        assert_eq!(data(&frames).unwrap(), rendered(path).await, "{path}");
    }
}

/// The route pattern `path` matches in the example app.
fn server_route(path: &str) -> String {
    rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.pattern().unwrap().matches(path).is_some())
        .unwrap()
        .route
        .to_owned()
}

fn frames_of(bytes: &[u8]) -> Vec<Frame> {
    frames(bytes).1
}

#[tokio::test]
async fn the_older_data_header_changes_nothing() {
    // Clients once said which kinds of page they drew from data; every page of a kind is now
    // data, and the header is one this server does not read.
    let server = server();
    for path in [
        "/orders",
        "/orders/2",
        "/orders/2/actions",
        "/handbook",
        "/showroom",
        "/orders/99",
    ] {
        let (_, plain) = answer(&server, path, &[]).await;
        for value in ["document, scene", "document", "scene", "hologram"] {
            let (_, with) = answer(&server, path, &[("x-rweb-data", value)]).await;
            assert_eq!(with, plain, "{path} {value}");
        }
    }
}

#[tokio::test]
async fn a_loader_that_fails_ends_the_stream_with_its_error_alone() {
    let server = server();
    let (_, bytes) = answer(&server, "/orders/99", &[]).await;
    let (flags, frames) = frames(&bytes);
    assert_eq!(flags, StreamFlags::NONE);
    assert_eq!(
        kinds(&frames),
        [0x7F],
        "nothing for a page that did not load"
    );
    let Some(Frame::ServerError(e)) = frames.last() else {
        unreachable!()
    };
    assert_eq!(e.status, 404);
}

fn detail_page() -> PageMeta {
    *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.function == "order_detail")
        .unwrap()
}

/// A load whose props are fine and whose render panicked.
fn render_panics(_: rweb::meta::RouteParams, wants: Wants) -> BoxFuture<Result<Loaded, LoadError>> {
    Box::pin(async move {
        Ok(Loaded {
            props: vec![7, 7, 7],
            rendered: (wants == Wants::PropsAndRender).then(|| {
                Err(RenderError::Panicked(
                    "the render touched db.internal".into(),
                ))
            }),
        })
    })
}

/// A load whose route value did not parse as the page takes it.
fn render_bad_param(
    _: rweb::meta::RouteParams,
    wants: Wants,
) -> BoxFuture<Result<Loaded, LoadError>> {
    Box::pin(async move {
        Ok(Loaded {
            props: vec![1],
            rendered: (wants == Wants::PropsAndRender).then(|| {
                Err(RenderError::BadParam {
                    name: "id".into(),
                    message: "not a number".into(),
                })
            }),
        })
    })
}

/// The stream of a page whose render failed: its `500`, alone, saying nothing of why.
fn assert_render_failed(bytes: &[u8]) {
    let (flags, frames) = frames(bytes);
    assert_eq!(flags, StreamFlags::NONE);
    let [Frame::ServerError(e)] = &frames[..] else {
        panic!("{frames:?}")
    };
    assert_eq!(
        (e.status, e.message.as_str()),
        (500, "the server could not render this page")
    );
}

#[tokio::test]
async fn a_render_that_fails_ends_the_stream_with_a_server_error() {
    for load in [render_panics as rweb::meta::LoadFn, render_bad_param] {
        let page = PageMeta {
            load,
            ..detail_page()
        };
        let server = support::server(bundle().with_page(page), ServerConfig::default());
        // Twice: each fails the same way (the failure is logged once).
        for _ in 0..2 {
            let (status, bytes) = answer(&server, "/orders/2", &[]).await;
            assert_eq!(status, StatusCode::OK, "the status went out first");
            assert_render_failed(&bytes);
        }
        let Some(FirstFrameOutcome::Failed(why)) = server.first_frame("/orders/{id}") else {
            panic!("{:?}", server.first_frame("/orders/{id}"))
        };
        assert!(why.contains("render"), "{why}");
        // A frame-only request gets the route header alone.
        let (_, bytes) = answer(&server, "/orders/2", &[("x-rweb-mode", "frame")]).await;
        assert_eq!(kinds(&frames_of(&bytes)), [0x01]);
    }
}

fn showroom_page() -> PageMeta {
    *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.function == "showroom_page")
        .unwrap()
}

#[tokio::test]
async fn a_scene_page_whose_render_fails_ends_the_stream_with_a_server_error() {
    let page = PageMeta {
        load: render_panics,
        ..showroom_page()
    };
    let server = support::server(bundle().with_page(page), ServerConfig::default());
    let (_, bytes) = answer(&server, "/showroom", &[]).await;
    assert_render_failed(&bytes);
    assert!(matches!(
        server.first_frame("/showroom"),
        Some(FirstFrameOutcome::Failed(_))
    ));
}

#[tokio::test]
async fn a_frame_only_request_gets_each_kind_s_frame() {
    let server = server();
    for (path, kind) in [
        ("/orders/2", FrameKind::Document),
        ("/showroom", FrameKind::Scene),
        ("/orders/2/actions", FrameKind::FirstFrame),
        ("/orders/2/delivery", FrameKind::FirstFrame),
    ] {
        let (_, bytes) = answer(&server, path, &[("x-rweb-mode", "frame")]).await;
        let (flags, frames) = frames(&bytes);
        assert_eq!(flags, StreamFlags::FRAME_ONLY, "{path}");
        assert_eq!(kinds(&frames), [0x01, kind.as_u8()], "{path}");
        if kind != FrameKind::FirstFrame {
            assert_eq!(data(&frames).unwrap(), rendered(path).await, "{path}");
        }
    }
}

#[tokio::test]
async fn the_data_s_size_is_on_record_raw_and_compressed() {
    let server = server();
    for (path, route, kind) in [
        ("/orders/2", "/orders/{id}", FrameKind::Document),
        ("/handbook", "/handbook", FrameKind::Document),
        ("/showroom", "/showroom", FrameKind::Scene),
    ] {
        assert_eq!(server.first_frame(route), None, "nothing rendered yet");
        let (_, bytes) = answer(&server, path, &[]).await;
        let frames = frames_of(&bytes);
        let Some(FirstFrameOutcome::Sent(size)) = server.first_frame(route) else {
            panic!("{path}: {:?}", server.first_frame(route))
        };
        let (Frame::Document(c) | Frame::Scene(c)) = &frames[1] else {
            panic!("{path}: {frames:?}")
        };
        assert_eq!(size.kind, kind);
        assert_eq!(size.raw, c.uncompressed_len as usize);
        assert_eq!(size.compressed, c.bytes.len());
        assert_eq!(
            size.within_first_flight(),
            c.bytes.len() <= FIRST_FLIGHT_BUDGET
        );
    }
}

#[tokio::test]
async fn a_head_request_answers_with_the_headers_only() {
    let server = server();
    let req = Request::head("/orders")
        .header(header::ACCEPT, MEDIA_FRAME)
        .body(Body::empty())
        .unwrap();
    let res = server.router().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(
        res.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .is_empty()
    );
}
