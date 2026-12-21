//! Interactive pages' first frames, rendered by the server: the frame in a guest page's stream
//! (the page's first render from its route values and props, compressed), its size on record,
//! the frame-only request (the route header and the frame, nothing else; a document page's
//! document), and a page whose render fails or panics, which loads without a frame.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use rweb::guest::{PageArgs, PageError};
use rweb::meta::PageMeta;
use rweb::ui::{App, Div, Window};
use rweb_protocol::frame::{Frame, FrameDecoder, FrameLimits, StreamFlags};
use rweb_protocol::http::MEDIA_FRAME;
use rweb_server::AppBundle;
use rweb_server::first_frame::{FIRST_FLIGHT_BUDGET, FirstFrameOutcome};
use rweb_server::guest::GuestModule;
use rweb_server::http::{Server, ServerConfig};
use rweb_view::guest::section::{Description, NAME};
use tower::ServiceExt;

const ACTIONS: &str = "/orders/{id}/actions";

fn bundle() -> AppBundle {
    rweb_example_orders::bundle().unwrap()
}

/// A minimal module describing itself as serving the actions page (the server never runs it).
fn module() -> GuestModule {
    let payload = Description {
        contract: rweb_view::guest::CONTRACT,
        level: Some(rweb_view::vocab::LEVEL),
        routes: vec![ACTIONS.into()],
    }
    .encode();
    let mut section = Vec::new();
    section.push(NAME.len() as u8);
    section.extend_from_slice(NAME.as_bytes());
    section.extend_from_slice(&payload);
    let mut m = b"\0asm\x01\0\0\0".to_vec();
    m.push(0);
    m.push(section.len() as u8);
    m.extend_from_slice(&section);
    GuestModule::from_bytes(m, &bundle()).unwrap()
}

fn guest_server(bundle: AppBundle) -> Server {
    Server::new(bundle, ServerConfig::default().with_guest(module()))
}

/// The frame stream at `path`, asked for in `mode` (none: a full load): its flags and frames.
async fn stream(server: &Server, path: &str, mode: Option<&str>) -> (StreamFlags, Vec<Frame>) {
    let mut req = Request::get(path).header(header::ACCEPT, MEDIA_FRAME);
    if let Some(mode) = mode {
        req = req.header("x-rweb-mode", mode);
    }
    let res = server
        .router()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{path}");
    assert_eq!(res.headers()["content-type"], MEDIA_FRAME);
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    let mut input = &bytes[..];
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

/// The first frame in `frames`, decompressed.
fn first_frame(frames: &[Frame]) -> Option<Vec<u8>> {
    frames.iter().find_map(|f| match f {
        Frame::FirstFrame(c) => {
            let raw = zstd::bulk::decompress(&c.bytes, c.uncompressed_len as usize).unwrap();
            assert_eq!(raw.len(), c.uncompressed_len as usize);
            Some(raw)
        }
        _ => None,
    })
}

/// The actions page's first render, as the guest makes it from the same arguments.
fn actions_render(id: &str) -> Vec<u8> {
    rweb::guest::first_frame(
        rweb_example_orders::orders::__rweb_guest_page_order_actions.render,
        vec![("id".into(), id.into())],
        postcard::to_allocvec(&()).unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn a_guest_page_s_stream_carries_its_first_render_before_the_input() {
    let server = guest_server(bundle());
    let (_, frames) = stream(&server, "/orders/7/actions", None).await;
    assert_eq!(kinds(&frames), [0x40, 0x01, 0x02, 0x42, 0x41, 0x03]);
    let frame = first_frame(&frames).unwrap();
    assert_eq!(frame, actions_render("7"));
    let mut tree = rweb_view::Tree::new();
    tree.apply_snapshot(&frame, &rweb_view::Limits::DEFAULT)
        .unwrap();
    assert!(tree.dump().contains("Order #7"), "{}", tree.dump());

    // Its size is on record, raw and compressed, against the first-flight budget.
    let Some(FirstFrameOutcome::Sent(size)) = server.first_frame(ACTIONS) else {
        panic!("{:?}", server.first_frame(ACTIONS))
    };
    assert_eq!(size.raw, frame.len());
    let Some(Frame::FirstFrame(c)) = frames.iter().find(|f| f.kind().as_u8() == 0x42) else {
        unreachable!()
    };
    assert_eq!(size.compressed, c.bytes.len());
    assert_eq!(
        size.within_first_flight(),
        c.bytes.len() <= FIRST_FLIGHT_BUDGET
    );
}

#[tokio::test]
async fn pages_without_a_guest_module_and_document_pages_get_no_frame() {
    // Interpreted readers draw from their own code: no frame without a module.
    let plain = Server::new(bundle(), ServerConfig::default());
    let (_, frames) = stream(&plain, "/orders/1/actions", None).await;
    assert_eq!(kinds(&frames), [0x01, 0x02, 0x03]);
    let server = guest_server(bundle());
    for path in ["/orders", "/orders/1", "/handbook", "/showroom"] {
        let (_, frames) = stream(&server, path, None).await;
        assert!(first_frame(&frames).is_none(), "{path}: {frames:?}");
    }
    assert_eq!(server.first_frame("/orders/{id}"), None);
    // A code-only stream never has one.
    let (flags, frames) = stream(&server, "/orders/1/actions", Some("code")).await;
    assert!(flags.contains(StreamFlags::CODE_ONLY));
    assert!(first_frame(&frames).is_none());
}

#[tokio::test]
async fn a_frame_only_request_gets_the_route_header_and_the_frame_and_nothing_else() {
    for server in [
        guest_server(bundle()),
        Server::new(bundle(), ServerConfig::default()),
    ] {
        let (flags, frames) = stream(&server, "/orders/3/actions", Some("frame")).await;
        assert_eq!(flags, StreamFlags::FRAME_ONLY);
        assert_eq!(kinds(&frames), [0x01, 0x42]);
        let Frame::RouteHeader(h) = &frames[0] else {
            unreachable!()
        };
        assert_eq!(h.target, ACTIONS);
        assert!(h.entry.is_some());
        // No code: the manifest names the page's items, none of them bundled.
        assert!(!h.modules.is_empty());
        assert!(!h.bundles_code());
        assert_eq!(first_frame(&frames).unwrap(), actions_render("3"));
    }
    // With a cache digest it is the same: nothing is sliced, since nothing is sent.
    let server = guest_server(bundle());
    let digest = rweb_protocol::cuckoo::CacheDigest::default();
    let req = Request::get("/orders/3/actions")
        .header(header::ACCEPT, MEDIA_FRAME)
        .header("x-rweb-mode", "frame")
        .header("x-rweb-cache", digest.to_header())
        .body(Body::empty())
        .unwrap();
    let res = server.router().oneshot(req).await.unwrap();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(bytes[5], StreamFlags::FRAME_ONLY.bits());

    // A document page has no first frame: the route header and its document instead.
    let (flags, frames) = stream(&server, "/orders/1", Some("frame")).await;
    assert_eq!(flags, StreamFlags::FRAME_ONLY);
    assert_eq!(kinds(&frames), [0x01, 0x43]);

    // A loader that fails: its error, as in a load.
    let (_, frames) = stream(&server, "/orders/99", Some("frame")).await;
    assert_eq!(kinds(&frames), [0x01, 0x7F]);

    // An unknown mode is still refused.
    let req = Request::get("/orders/3/actions")
        .header(header::ACCEPT, MEDIA_FRAME)
        .header("x-rweb-mode", "frames")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        server.router().oneshot(req).await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
}

fn actions_page() -> PageMeta {
    *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.function == "order_actions")
        .unwrap()
}

fn panicking(_: &PageArgs, _: &mut Window, _: &mut App) -> Result<Div, PageError> {
    panic!("the first render panicked at db.internal")
}

fn failing(_: &PageArgs, _: &mut Window, _: &mut App) -> Result<Div, PageError> {
    Err(PageError::MissingParam("nope".into()))
}

#[tokio::test]
async fn a_page_whose_render_panics_or_fails_loads_without_a_frame() {
    for render in [panicking as rweb::guest::RenderFn, failing] {
        let page = PageMeta {
            first_frame: Some(render),
            ..actions_page()
        };
        let server = guest_server(bundle().with_page(page));
        // Twice: each load goes on without the frame (the failure is logged once).
        for _ in 0..2 {
            let (_, frames) = stream(&server, "/orders/1/actions", None).await;
            assert_eq!(kinds(&frames), [0x40, 0x01, 0x02, 0x41, 0x03]);
        }
        let Some(FirstFrameOutcome::Failed(why)) = server.first_frame(ACTIONS) else {
            panic!("{:?}", server.first_frame(ACTIONS))
        };
        assert!(!why.contains("db.internal"), "{why}");
        // The frame-only answer is the route header alone.
        let (_, frames) = stream(&server, "/orders/1/actions", Some("frame")).await;
        assert_eq!(kinds(&frames), [0x01]);
    }
}
