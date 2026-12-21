//! Fetches ahead of a navigation (`X-Rweb-Purpose: ahead`): answered as frame-only requests
//! and counted, declined with `503` (before the page's loader runs) when the app says so, and
//! refused on any request that is not frame-only.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use rweb_protocol::frame::{FrameDecoder, FrameLimits, StreamFlags};
use rweb_protocol::http::{
    HEADER_MODE, HEADER_PURPOSE, MEDIA_FRAME, PURPOSE_AHEAD, STATUS_AHEAD_DECLINED, VARY_PAGE,
};
use rweb_server::http::{FetchAhead, FetchAheadCount, Server, ServerConfig};
use tower::ServiceExt;

mod support;

fn server(fetch_ahead: FetchAhead) -> Server {
    support::server(
        rweb_example_orders::bundle().unwrap(),
        ServerConfig::default().with_fetch_ahead(fetch_ahead),
    )
}

async fn ask(
    server: &Server,
    path: &str,
    mode: Option<&str>,
    purpose: Option<&str>,
) -> (StatusCode, Vec<u8>) {
    let mut req = Request::get(path).header(header::ACCEPT, MEDIA_FRAME);
    if let Some(mode) = mode {
        req = req.header(HEADER_MODE, mode);
    }
    if let Some(purpose) = purpose {
        req = req.header(HEADER_PURPOSE, purpose);
    }
    let res = server
        .router()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.headers()[header::VARY], VARY_PAGE);
    let status = res.status();
    (
        status,
        res.into_body().collect().await.unwrap().to_bytes().to_vec(),
    )
}

fn flags(bytes: &[u8]) -> StreamFlags {
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    let mut input = bytes;
    while dec.feed(&mut input).unwrap().is_some() {}
    dec.finish().unwrap();
    dec.flags()
}

#[tokio::test]
async fn a_fetch_ahead_is_answered_as_a_frame_only_request_and_counted() {
    let server = server(FetchAhead::default());
    let (status, ahead) = ask(&server, "/orders/1", Some("frame"), Some(PURPOSE_AHEAD)).await;
    assert_eq!(status, StatusCode::OK);
    let (_, plain) = ask(&server, "/orders/1", Some("frame"), None).await;
    assert!(flags(&ahead).contains(StreamFlags::FRAME_ONLY));
    assert_eq!(ahead, plain, "the same answer as any frame-only request");
    assert_eq!(
        server.fetch_ahead(),
        FetchAheadCount {
            served: 1,
            declined: 0
        }
    );
}

#[tokio::test]
async fn an_app_declines_fetches_ahead_with_503_and_still_serves_the_page() {
    let server = server(FetchAhead::Decline);
    let (status, _) = ask(&server, "/orders/1", Some("frame"), Some(PURPOSE_AHEAD)).await;
    assert_eq!(status.as_u16(), STATUS_AHEAD_DECLINED);
    // The navigation itself is served as always.
    let (status, _) = ask(&server, "/orders/1", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = ask(&server, "/orders/1", Some("frame"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        server.fetch_ahead(),
        FetchAheadCount {
            served: 0,
            declined: 1
        }
    );
}

#[tokio::test]
async fn the_marker_is_refused_on_anything_but_a_frame_only_request() {
    let server = server(FetchAhead::default());
    for (mode, purpose) in [
        (None, PURPOSE_AHEAD),
        (Some("full"), PURPOSE_AHEAD),
        (Some("code"), PURPOSE_AHEAD),
        (Some("frame"), "later"),
    ] {
        let (status, _) = ask(&server, "/orders/1", mode, Some(purpose)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{mode:?} {purpose}");
    }
    assert_eq!(server.fetch_ahead(), FetchAheadCount::default());
}
