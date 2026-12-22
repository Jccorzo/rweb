//! The interactive pages (`/orders/{id}/actions`, `/orders/{id}/delivery`) as guest pages (the
//! example's client build compiled to WebAssembly, on the Wasmtime engine) against the
//! example's server over loopback: every interactive page's first frame as the server renders it (a frame-only
//! request) is, byte for byte, the guest's first snapshot.

// Only the server and the runtime are used here; the rest serves the other client tests.
#[allow(dead_code)]
mod support;

use std::rc::Rc;

use rweb_runtime::native::NativeFetcher;
use support::{Running, order_guest, runtime, server};

/// The server's first frame of `path`, asked for alone (`X-Rweb-Mode: frame`), decompressed.
async fn server_frame(server: &rweb_server::http::Server, path: &str) -> Option<Vec<u8>> {
    use http_body_util::BodyExt;
    use rweb_protocol::frame::{Frame, FrameDecoder, FrameLimits};
    use tower::ServiceExt;
    let req = axum::http::Request::get(path)
        .header("accept", rweb_protocol::http::MEDIA_FRAME)
        .header("x-rweb-mode", "frame")
        .body(axum::body::Body::empty())
        .unwrap();
    let res = server.router().oneshot(req).await.unwrap();
    assert_eq!(res.status(), 200, "{path}");
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    let mut input = &bytes[..];
    let mut frame = None;
    while let Some(f) = dec.feed(&mut input).unwrap() {
        match f {
            Frame::FirstFrame(c) => {
                frame = Some(zstd::bulk::decompress(&c.bytes, c.uncompressed_len as usize).unwrap())
            }
            // A document or scene page's frame is its value.
            Frame::RouteHeader(_) | Frame::Document(_) | Frame::Scene(_) => {}
            other => panic!("{path}: a frame-only stream carried {other:?}"),
        }
    }
    dec.finish().unwrap();
    frame
}

#[tokio::test]
async fn every_interactive_page_s_server_frame_is_its_guest_s_first_snapshot() {
    let running = Running::start(server()).await;
    let origin = running.origin();
    let rt = runtime(Rc::new(NativeFetcher::default()));
    let server = server();
    // The interactive pages, and a path of each to compare at. A new interactive page fails
    // here until it is added.
    let covered = [
        (
            "/orders/{id}/actions",
            ["/orders/1/actions", "/orders/2/actions"],
        ),
        (
            "/orders/{id}/delivery",
            ["/orders/1/delivery", "/orders/2/delivery"],
        ),
    ];
    let interactive: Vec<&str> = rweb_example_orders::manifest()
        .pages()
        .iter()
        .filter(|p| p.first_frame.is_some())
        .map(|p| p.route)
        .collect();
    assert_eq!(
        interactive,
        covered.iter().map(|(r, _)| *r).collect::<Vec<_>>()
    );
    for (route, paths) in covered {
        for path in paths {
            let id: u64 = path.split('/').nth(2).unwrap().parse().unwrap();
            let frame = server_frame(&server, path).await.expect("a first frame");
            let guest = order_guest(&rt, &origin, route, id).await;
            assert_eq!(
                frame,
                guest.tree().snapshot(),
                "{path}: the server's frame is not the guest's first snapshot:\nguest\n{}",
                guest.tree().dump()
            );
        }
    }
    // Document pages have no first frame (their frame is the document).
    assert_eq!(server_frame(&server, "/orders/1").await, None);
}
