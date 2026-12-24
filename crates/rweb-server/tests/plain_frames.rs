//! A stream for a client that wants its frames plain (`docs/PROTOCOL.md`, section 4.11): the
//! same frames with nothing compressed in them, the answer compressed by HTTP's content coding
//! when the request takes the one the server has, each part of it readable before the next is
//! sent, and never a guest module's bytes.

use std::io::Read;

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use http_body_util::BodyExt;
use rweb::meta::{BoxFuture, LoadError, Loaded, PageMeta, Runs, Wants};
use rweb_protocol::frame::{Compressed, Frame, FrameDecoder, FrameLimits};
use rweb_protocol::http::{ACCEPT_PLAIN_FRAMES, MEDIA_FRAME, VARY_PAGE};
use rweb_protocol::payload::ServerPage;
use rweb_protocol::server_page::PageToken;
use rweb_server::http::{Server, ServerConfig};
use tokio::sync::Semaphore;
use tower::ServiceExt;

mod support;
use support::{ABOUT, ACTIONS, ARCHIVE, DELIVERY, ITEMS, SHIPPING};

/// What browsers send.
const CODINGS: &str = "gzip, deflate, br, zstd";

/// The orders example, its interactive pages run by a guest module, or by the server.
fn server(driven: bool) -> Server {
    let bundle = rweb_example_orders::bundle().unwrap();
    if !driven {
        return support::server(bundle, ServerConfig::default());
    }
    let config = [ACTIONS, DELIVERY, ABOUT, ITEMS, SHIPPING, ARCHIVE]
        .into_iter()
        .fold(ServerConfig::default(), |c, page| {
            c.with_page_runs(page, Runs::Server)
        });
    Server::new(bundle, config).unwrap()
}

/// An answer: its headers, and its body part by part as it was sent.
struct Answer {
    headers: HeaderMap,
    parts: Vec<Vec<u8>>,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(|v| v.to_str().unwrap())
    }

    /// The stream's bytes, its content coding undone part by part: each decodes by itself.
    fn stream(&self) -> Vec<u8> {
        match self.header("content-encoding") {
            None => self.parts.concat(),
            Some("zstd") => self.parts.iter().flat_map(|p| uncoded(p)).collect(),
            Some(other) => panic!("coded as {other}"),
        }
    }

    fn frames(&self) -> Vec<Frame> {
        let bytes = self.stream();
        let mut decoder = FrameDecoder::new(FrameLimits::DEFAULT);
        let mut input = &bytes[..];
        let mut frames = Vec::new();
        while let Some(f) = decoder.feed(&mut input).unwrap() {
            frames.push(f);
        }
        decoder.finish().unwrap();
        frames
    }
}

/// What `coded`, whole zstd frames, holds: read as a browser does, with a window of 8 MiB at
/// most.
fn uncoded(coded: &[u8]) -> Vec<u8> {
    let mut decoder = zstd::stream::read::Decoder::new(coded).unwrap();
    decoder.window_log_max(23).unwrap();
    let mut out = Vec::new();
    decoder.read_to_end(&mut out).unwrap();
    out
}

fn request(path: &str, headers: &[(&str, &str)]) -> Request<Body> {
    let mut req = Request::get(path).header(header::HOST, "shop.test");
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    req.body(Body::empty()).unwrap()
}

async fn ask(server: &Server, req: Request<Body>) -> Answer {
    let res = server.router().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], MEDIA_FRAME);
    let headers = res.headers().clone();
    let mut body = res.into_body();
    let mut parts = Vec::new();
    while let Some(part) = body.frame().await {
        parts.push(part.unwrap().into_data().unwrap().to_vec());
    }
    Answer { headers, parts }
}

/// The stream at `path` with `headers`, asked for in `accept`.
async fn get(server: &Server, path: &str, accept: &str, headers: &[(&str, &str)]) -> Answer {
    let mut all = vec![("accept", accept)];
    all.extend_from_slice(headers);
    ask(server, request(path, &all)).await
}

/// `frame` as a stream of plain frames has it, and with no instance's name.
fn plain(frame: Frame) -> Frame {
    let raw = |c: Compressed| {
        let len = c.uncompressed_len as usize;
        zstd::bulk::decompress(&c.bytes, len).unwrap()
    };
    match frame {
        Frame::FirstFrame(c) => Frame::FirstFramePlain(raw(c)),
        Frame::Document(c) => Frame::DocumentPlain(raw(c)),
        Frame::Scene(c) => Frame::ScenePlain(raw(c)),
        Frame::SceneDesc(c) => Frame::SceneDescPlain(raw(c)),
        other => unnamed(other),
    }
}

fn unnamed(frame: Frame) -> Frame {
    match frame {
        Frame::ServerPage(ServerPage { busy, .. }) => Frame::ServerPage(ServerPage {
            token: PageToken::parse("a-token-of-the-test").unwrap(),
            busy,
        }),
        other => other,
    }
}

#[tokio::test]
async fn a_client_that_asks_for_plain_frames_gets_the_same_page_uncompressed() {
    let (guest, driven) = (server(false), server(true));
    for (server, path, mode) in [
        (&guest, "/orders/1/actions", "full"),
        (&guest, "/orders/1/actions", "frame"),
        (&guest, "/orders/1", "full"),
        (&guest, "/orders/1", "frame"),
        (&guest, "/showroom", "full"),
        (&guest, "/showroom", "frame"),
        (&guest, "/orders/99", "full"),
        (&driven, "/orders/1/actions", "full"),
        (&driven, "/orders/1/actions", "frame"),
        (&driven, "/orders/1/delivery", "full"),
        (&driven, "/orders/99/actions", "full"),
    ] {
        let mode = ("x-rweb-mode", mode);
        let compressed = get(server, path, MEDIA_FRAME, &[mode]).await;
        let expected: Vec<Frame> = compressed.frames().into_iter().map(plain).collect();
        // What a client that does not ask gets is not coded, whatever codings it takes.
        assert_eq!(compressed.header("vary"), Some(VARY_PAGE), "{path}");
        let takes = ("accept-encoding", CODINGS);
        let same = get(server, path, MEDIA_FRAME, &[mode, takes]).await;
        assert_eq!(same.header("content-encoding"), None, "{path}");
        let same: Vec<Frame> = same.frames().into_iter().map(plain).collect();
        assert_eq!(same, expected, "{path}");

        for (codings, coding) in [
            (None, None),
            (Some("gzip"), None),
            (Some("zstd;q=0, *"), None),
            (Some(CODINGS), Some("zstd")),
        ] {
            let what = format!("{path} {mode:?} {codings:?}");
            let mut headers = vec![mode];
            headers.extend(codings.map(|c| ("accept-encoding", c)));
            let answer = get(server, path, ACCEPT_PLAIN_FRAMES, &headers).await;
            assert_eq!(answer.header("content-encoding"), coding, "{what}");
            assert_eq!(
                answer.header("vary"),
                Some(&*format!("{VARY_PAGE}, Accept-Encoding")),
                "{what}"
            );
            let frames: Vec<Frame> = answer.frames().into_iter().map(unnamed).collect();
            assert_eq!(frames, expected, "{what}");
            assert!(
                !frames.iter().any(|f| f.kind().is_compressed()),
                "{what}: {frames:?}"
            );
            // Its headers are those of the answer to `HEAD`.
            headers.push(("accept", ACCEPT_PLAIN_FRAMES));
            let mut head = request(path, &headers);
            *head.method_mut() = Method::HEAD;
            let head = ask(server, head).await;
            assert_eq!(head.headers, answer.headers, "{what}");
            assert!(head.parts.concat().is_empty(), "{what}");
        }
    }
}

#[tokio::test]
async fn a_client_that_asks_in_two_accept_headers_is_heard() {
    let server = server(true);
    let accept = [
        ("accept", "text/html;q=0.5"),
        ("accept", ACCEPT_PLAIN_FRAMES),
    ];
    let answer = ask(&server, request("/orders/1/actions", &accept)).await;
    let frames = answer.frames();
    assert!(matches!(frames[1], Frame::FirstFramePlain(_)), "{frames:?}");
}

#[tokio::test]
async fn a_module_s_bytes_never_come_in_a_stream_of_plain_frames() {
    let server = server(false);
    // A client that holds no module gets its bytes in the stream; not one that asked for plain
    // frames, whose stream is what it is for a client that said nothing.
    let holds_none = [("x-rweb-guests", "")];
    let path = "/orders/1/actions";
    let with_bytes = get(&server, path, MEDIA_FRAME, &holds_none).await;
    assert!(
        matches!(with_bytes.frames().last(), Some(Frame::GuestBytes(_))),
        "{:?}",
        with_bytes.frames()
    );
    let sent = server.modules_in_stream();
    let plain = get(&server, path, ACCEPT_PLAIN_FRAMES, &holds_none).await;
    let silent = get(&server, path, ACCEPT_PLAIN_FRAMES, &[]).await;
    assert_eq!(plain.frames(), silent.frames());
    assert!(matches!(plain.frames().last(), Some(Frame::GuestInput(_))));
    assert_eq!(server.modules_in_stream(), sent);
    // A header that is not text is refused as in any stream.
    let mut req = request(path, &[("accept", ACCEPT_PLAIN_FRAMES)]);
    req.headers_mut()
        .insert("x-rweb-guests", b"\xff"[..].try_into().unwrap());
    let refused = server.router().oneshot(req).await.unwrap();
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
}

/// Lets the loader of [`held_load`] go on, once per permit.
static GATE: Semaphore = Semaphore::const_new(0);

/// A loader that waits until the test lets it go on.
fn held_load(
    params: rweb_protocol::route::RouteParams,
    wants: Wants,
) -> BoxFuture<Result<Loaded, LoadError>> {
    Box::pin(async move {
        GATE.acquire().await.unwrap().forget();
        (actions_page().load)(params, wants).await
    })
}

fn actions_page() -> PageMeta {
    let manifest = rweb_example_orders::manifest();
    let mut pages = manifest.pages().iter();
    *pages.find(|p| p.route == ACTIONS).unwrap()
}

#[tokio::test]
async fn what_is_ready_of_a_coded_stream_can_be_read_before_the_loader_ends() {
    let bundle = rweb_example_orders::bundle().unwrap().with_page(PageMeta {
        load: held_load,
        ..actions_page()
    });
    let config = ServerConfig::default()
        .with_page_runs(ACTIONS, Runs::Server)
        .with_page_runs(DELIVERY, Runs::Server)
        .with_page_runs(ABOUT, Runs::Server)
        .with_page_runs(ITEMS, Runs::Server)
        .with_page_runs(SHIPPING, Runs::Server)
        .with_page_runs(ARCHIVE, Runs::Server);
    let server = Server::new(bundle, config).unwrap();
    let headers = [
        ("accept", ACCEPT_PLAIN_FRAMES),
        ("accept-encoding", CODINGS),
    ];
    let req = request("/orders/1/actions", &headers);
    let res = server.router().oneshot(req).await.unwrap();
    assert_eq!(res.headers()["content-encoding"], "zstd");
    let mut body = res.into_body();
    let mut decoder = FrameDecoder::new(FrameLimits::DEFAULT);
    let part = body.frame().await.unwrap().unwrap().into_data().unwrap();
    let first = uncoded(&part);
    let mut input = &first[..];
    let header = decoder.feed(&mut input).unwrap();
    assert!(
        matches!(&header, Some(Frame::RouteHeader(h)) if h.target == ACTIONS),
        "{header:?}"
    );
    assert!(input.is_empty());
    assert_eq!(server.live_pages().await, 0, "its loader has not finished");

    GATE.add_permits(1);
    let part = body.frame().await.unwrap().unwrap().into_data().unwrap();
    let rest = uncoded(&part);
    let mut input = &rest[..];
    let frame = decoder.feed(&mut input).unwrap();
    assert!(
        matches!(frame, Some(Frame::FirstFramePlain(_))),
        "{frame:?}"
    );
    let named = decoder.feed(&mut input).unwrap();
    assert!(matches!(named, Some(Frame::ServerPage(_))), "{named:?}");
    assert!(body.frame().await.is_none());
    decoder.finish().unwrap();
    assert_eq!(server.live_pages().await, 1);
}
