//! Document and scene pages as data: a client that says it draws such pages from data
//! (`X-Rweb-Data`) gets the route header and the page's value, rendered natively from the
//! loader's props, and no code; every other client gets the stream it always got. A loader that
//! fails ends the stream with its error alone; a render that fails falls back to the stream any
//! other client gets. A frame-only request gets each kind's frame.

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

const DATA: (&str, &str) = ("x-rweb-data", "document, scene");

/// Every document and scene page of the example app, with its kind.
const DATA_PAGES: [(&str, DataKind); 4] = [
    ("/orders", DataKind::Document),
    ("/orders/2", DataKind::Document),
    ("/handbook", DataKind::Document),
    ("/showroom", DataKind::Scene),
];

#[tokio::test]
async fn a_data_client_gets_the_route_header_and_the_page_s_value_and_no_code() {
    let server = server();
    for (path, kind) in DATA_PAGES {
        let (status, bytes) = answer(&server, path, &[DATA]).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        let (flags, frames) = frames(&bytes);
        assert_eq!(flags, StreamFlags::PAGE_DATA, "{path}");
        assert_eq!(
            kinds(&frames),
            [0x01, kind.frame_kind().as_u8()],
            "{path}: no code, no props"
        );
        let Frame::RouteHeader(h) = &frames[0] else {
            unreachable!()
        };
        assert!(h.modules.is_empty(), "{path}: the header names no code");
        assert!(h.entry.is_some());
        // The value is the page's own, from the same loader result HTML gets.
        assert_eq!(data(&frames).unwrap(), rendered(path).await, "{path}");
    }
    // A client that draws only documents gets the scene page's code.
    let (_, bytes) = answer(&server, "/showroom", &[("x-rweb-data", "document")]).await;
    let (flags, frames) = frames(&bytes);
    assert_eq!(flags, StreamFlags::NONE);
    assert_eq!(kinds(&frames), [0x01, 0x02, 0x03]);
    let (_, bytes) = answer(&server, "/orders", &[("x-rweb-data", "scene")]).await;
    assert_eq!(kinds(&frames_of(&bytes)), [0x01, 0x02, 0x03]);
}

fn frames_of(bytes: &[u8]) -> Vec<Frame> {
    frames(bytes).1
}

#[tokio::test]
async fn every_other_request_gets_the_same_bytes_as_without_the_header() {
    let server = server();
    let digest = rweb_protocol::cuckoo::CacheDigest::default().to_header();
    for path in [
        "/orders",
        "/orders/2",
        "/orders/2/actions",
        "/handbook",
        "/showroom",
        "/orders/99",
    ] {
        let (_, plain) = answer(&server, path, &[]).await;
        // A header naming kinds this server does not know means nothing to it.
        let (_, unknown) = answer(&server, path, &[("x-rweb-data", "hologram")]).await;
        assert_eq!(unknown, plain, "{path}");
        // A data client's request for an interactive page, a code-only request, and a
        // frame-only request do not depend on the header.
        for mode in ["code", "frame"] {
            let (_, without) = answer(&server, path, &[("x-rweb-mode", mode)]).await;
            let (_, with) = answer(&server, path, &[("x-rweb-mode", mode), DATA]).await;
            assert_eq!(with, without, "{path} in mode {mode}");
        }
        let (_, sliced) = answer(&server, path, &[("x-rweb-cache", &digest)]).await;
        let (_, sliced_unknown) = answer(
            &server,
            path,
            &[("x-rweb-cache", &digest), ("x-rweb-data", "hologram")],
        )
        .await;
        assert_eq!(sliced_unknown, sliced, "{path}");
    }
    let (_, plain) = answer(&server, "/orders/2/actions", &[]).await;
    let (_, with) = answer(&server, "/orders/2/actions", &[DATA]).await;
    assert_eq!(with, plain, "an interactive page comes with its code");
    // Without the header, a document page is the stream it always was: code, then props.
    let (flags, frames) = frames(&answer(&server, "/orders/2", &[]).await.1);
    assert_eq!(flags, StreamFlags::NONE);
    assert_eq!(kinds(&frames), [0x01, 0x02, 0x03]);
}

#[tokio::test]
async fn a_loader_that_fails_ends_a_data_client_s_stream_with_its_error_alone() {
    let server = server();
    let (_, old) = answer(&server, "/orders/99", &[]).await;
    let (_, new) = answer(&server, "/orders/99", &[DATA]).await;
    let old = frames_of(&old);
    let (flags, new) = frames(&new);
    assert_eq!(kinds(&old), [0x01, 0x02, 0x7F]);
    assert_eq!(flags, StreamFlags::NONE);
    assert_eq!(kinds(&new), [0x7F], "no code for a page that did not load");
    // The same error the code stream ends with.
    assert_eq!(new.last(), old.last());
    let Some(Frame::ServerError(e)) = new.last() else {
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

#[tokio::test]
async fn a_render_that_fails_gives_a_data_client_the_stream_any_other_client_gets() {
    for load in [render_panics as rweb::meta::LoadFn, render_bad_param] {
        let page = PageMeta {
            load,
            ..detail_page()
        };
        let server = support::server(bundle().with_page(page), ServerConfig::default());
        // Twice: each falls back (the failure is logged once).
        for _ in 0..2 {
            let (_, plain) = answer(&server, "/orders/2", &[]).await;
            let (_, data) = answer(&server, "/orders/2", &[DATA]).await;
            assert_eq!(data, plain, "byte for byte");
            assert_eq!(kinds(&frames_of(&data)), [0x01, 0x02, 0x03]);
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
async fn a_scene_page_whose_render_fails_gives_the_stream_any_other_client_gets() {
    let page = PageMeta {
        load: render_panics,
        ..showroom_page()
    };
    let server = support::server(bundle().with_page(page), ServerConfig::default());
    let (_, plain) = answer(&server, "/showroom", &[]).await;
    let (_, data) = answer(&server, "/showroom", &[DATA]).await;
    assert_eq!(data, plain, "byte for byte");
    assert_eq!(kinds(&frames_of(&data)), [0x01, 0x02, 0x03]);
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
        let (_, bytes) = answer(&server, path, &[DATA]).await;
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
async fn the_header_must_be_one_header_of_text() {
    let server = server();
    let req = Request::get("/orders")
        .header(header::ACCEPT, MEDIA_FRAME)
        .header("x-rweb-data", "document")
        .header("x-rweb-data", "scene")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        server.router().oneshot(req).await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    // HEAD answers with the headers only, as for any frame request.
    let req = Request::head("/orders")
        .header(header::ACCEPT, MEDIA_FRAME)
        .header("x-rweb-data", "document")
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
