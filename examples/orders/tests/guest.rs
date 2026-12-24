//! The interactive pages (`/orders/{id}/actions` and the others) as guest pages (the
//! example's client build compiled to WebAssembly, on the Wasmtime engine) against the
//! example's server over loopback: every interactive page's first frame as the server renders it (a frame-only
//! request) is, byte for byte, the guest's first snapshot, and the same page in the shorter form a
//! client that reads templates gets. And what the two modules they are in say of themselves.

// Only the server and the runtime are used here; the rest serves the other client tests.
#[allow(dead_code)]
mod support;

use std::rc::Rc;

use rweb::meta::Runs;
use rweb_example_orders::GUESTS;
use rweb_protocol::http::{MEDIA_FRAME, accept_level};
use rweb_runtime::native::NativeFetcher;
use rweb_server::http::{Server, ServerConfig};
use rweb_view::guest::section::{Description, find};
use support::{Running, order_guest, runtime, server};

/// The server's first frame of `path`, asked for alone (`X-Rweb-Mode: frame`) by a client that says
/// `accept`, decompressed.
async fn server_frame(server: &Server, path: &str, accept: &str) -> Option<Vec<u8>> {
    use http_body_util::BodyExt;
    use rweb_protocol::frame::{Frame, FrameDecoder, FrameLimits};
    use tower::ServiceExt;
    let req = axum::http::Request::get(path)
        .header("accept", accept)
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
    // here until it is added. (One that always runs on the server has no guest to compare.)
    let covered = [
        (
            "/orders/{id}/actions",
            ["/orders/1/actions", "/orders/2/actions"],
        ),
        (
            "/orders/{id}/delivery",
            ["/orders/1/delivery", "/orders/2/delivery"],
        ),
        ("/orders/{id}/about", ["/orders/1/about", "/orders/2/about"]),
        ("/orders/{id}/items", ["/orders/1/items", "/orders/2/items"]),
        (
            "/orders/{id}/shipping",
            ["/orders/1/shipping", "/orders/2/shipping"],
        ),
        ("/archive", ["/archive", "/archive?from=mail"]),
    ];
    let interactive: Vec<&str> = rweb_example_orders::manifest()
        .pages()
        .iter()
        .filter(|p| p.first_frame.is_some() && p.runs != Runs::Server)
        .map(|p| p.route)
        .collect();
    assert_eq!(
        interactive,
        covered.iter().map(|(r, _)| *r).collect::<Vec<_>>()
    );
    for (route, paths) in covered {
        for path in paths {
            let id = path.split('/').nth(2).map_or(0, |id| id.parse().unwrap());
            let frame = server_frame(&server, path, MEDIA_FRAME).await;
            let frame = frame.expect("a first frame");
            let guest = order_guest(&rt, &origin, route, id).await;
            assert_eq!(
                frame,
                guest.tree().snapshot(),
                "{path}: the server's frame is not the guest's first snapshot:\nguest\n{}",
                guest.tree().dump()
            );
            let newest = accept_level(rweb_view::vocab::LEVEL);
            let short = server_frame(&server, path, &newest).await.unwrap();
            let mut tree = rweb_view::Tree::new();
            tree.apply_snapshot(&short, &rweb_view::Limits::DEFAULT)
                .unwrap();
            assert_eq!(tree.snapshot(), frame, "{path}");
            // Of these pages one has a long list.
            if route == "/archive" {
                assert!(short.len() < frame.len(), "{path}");
            } else {
                assert_eq!(short, frame, "{path}");
            }
        }
    }
    // Document pages have no first frame (their frame is the document).
    assert_eq!(server_frame(&server, "/orders/1", MEDIA_FRAME).await, None);
}

/// The server build (this test's, with `ssr`) and the guest builds (the modules, compiled for
/// `wasm32-unknown-unknown` without `ssr`) of the example are compiled from one source, so each
/// module carries the identity of the build the server's pages carry.
#[test]
fn each_guest_module_carries_the_build_identity_of_the_server_s_pages() {
    let manifest = rweb_example_orders::manifest();
    let builds: Vec<_> = manifest.pages().iter().map(|p| p.build).collect();
    let build = builds[0].expect("the example's pages carry a build identity");
    // One crate, one identity: every page carries it, interactive or not.
    assert!(builds.iter().all(|b| *b == Some(build)), "{builds:?}");
    for (guest, description) in GUESTS.iter().zip(descriptions()) {
        assert_eq!(
            description.build.as_deref(),
            Some(&build.as_bytes()[..]),
            "{}",
            guest.package
        );
    }
    // And so the server starts with them.
    let bundle = rweb_example_orders::bundle().unwrap();
    let config = support::with_modules(ServerConfig::default(), &bundle);
    assert!(Server::new(bundle, config).is_ok());
}

/// What each module says of itself, in the order of [`GUESTS`].
fn descriptions() -> [Description; 2] {
    support::example_modules()
        .map(|module| Description::decode(find(&module).unwrap().unwrap()).unwrap())
}

/// The pages a module holds are what its guest crate declares; the list the example's server
/// names a missing module by must say the same.
#[test]
fn the_example_knows_which_of_its_modules_runs_each_page() {
    for (guest, description) in GUESTS.iter().zip(descriptions()) {
        assert_eq!(description.routes, guest.routes, "{}", guest.package);
    }
    let manifest = rweb_example_orders::manifest();
    let interactive = manifest
        .pages()
        .iter()
        .filter(|p| p.first_frame.is_some() && p.runs != Runs::Server);
    for page in interactive {
        let with_it = GUESTS.iter().filter(|g| g.routes.contains(&page.route));
        assert_eq!(with_it.count(), 1, "{} is in one module", page.route);
    }
}
