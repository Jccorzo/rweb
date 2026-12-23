//! The guest module's bytes in its page's own stream: sent to a client that says which of the
//! origin's modules it holds (`X-Rweb-Guests`) and lacks this one, as the stream's last frame
//! (after the page's input, in a chunk of its own), compressed once at startup and only within the
//! configured bound; never to a client that lists it or says nothing (whose stream stays byte
//! for byte what it was), and never in frame-only or page-data streams.

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use http_body_util::BodyExt;
use rweb_protocol::frame::{Frame, FrameDecoder, FrameLimits};
use rweb_protocol::http::{HEADER_GUESTS, HeldGuests, MEDIA_FRAME};
use rweb_protocol::payload::GuestBytes;
use rweb_server::AppBundle;
use rweb_server::guest::GuestModule;
use rweb_server::http::{DEFAULT_MODULE_IN_STREAM_LIMIT, Server, ServerConfig};
use rweb_view::guest::section::{Description, NAME};
use tower::ServiceExt;

const ACTIONS: &str = "/orders/{id}/actions";
const DELIVERY: &str = "/orders/{id}/delivery";
const ABOUT: &str = "/orders/{id}/about";
const ITEMS: &str = "/orders/{id}/items";
const SHIPPING: &str = "/orders/{id}/shipping";
const ARCHIVE: &str = "/archive";
const PAGE: &str = "/orders/1/actions";

fn bundle() -> AppBundle {
    rweb_example_orders::bundle().unwrap()
}

fn leb(out: &mut Vec<u8>, mut v: usize) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// The build identity of the example's pages, as the example's guest module carries it.
fn app_build() -> Option<Vec<u8>> {
    rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.route == ACTIONS)
        .and_then(|p| p.build)
        .map(|b| b.as_bytes().to_vec())
}

/// A minimal WebAssembly binary holding only a self-description serving the interactive pages,
/// padded with a custom section of `padding` bytes that compress poorly (the server reads the
/// bytes and the description, never compiles them).
fn module(padding: usize) -> GuestModule {
    let d = Description {
        contract: rweb_view::guest::CONTRACT,
        level: Some(rweb_view::vocab::LEVEL),
        routes: vec![
            ACTIONS.to_owned(),
            DELIVERY.to_owned(),
            ABOUT.to_owned(),
            ITEMS.to_owned(),
            SHIPPING.to_owned(),
            ARCHIVE.to_owned(),
        ],
        build: app_build(),
    };
    let mut m = b"\0asm\x01\0\0\0".to_vec();
    for (name, payload) in [
        (NAME, d.encode()),
        ("padding", {
            // xorshift: bytes that do not compress.
            let mut x: u64 = 0x2545_F491_4F6C_DD1D;
            (0..padding)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    (x >> 56) as u8
                })
                .collect()
        }),
    ] {
        let mut section = Vec::new();
        leb(&mut section, name.len());
        section.extend_from_slice(name.as_bytes());
        section.extend_from_slice(&payload);
        m.push(0);
        leb(&mut m, section.len());
        m.extend_from_slice(&section);
    }
    GuestModule::from_bytes(m, &bundle()).unwrap()
}

fn server(config: ServerConfig) -> Server {
    Server::new(bundle(), config).unwrap()
}

/// What a page answer brought: its status, headers, and its body chunk by chunk.
struct Answer {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    chunks: Vec<Vec<u8>>,
}

impl Answer {
    fn body(&self) -> Vec<u8> {
        self.chunks.concat()
    }
}

async fn get(server: &Server, path: &str, headers: &[(&str, &[u8])]) -> Answer {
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
    let headers = res.headers().clone();
    let mut body = res.into_body();
    let mut chunks = Vec::new();
    while let Some(frame) = body.frame().await {
        if let Ok(data) = frame.unwrap().into_data() {
            chunks.push(data.to_vec());
        }
    }
    Answer {
        status,
        headers,
        chunks,
    }
}

fn decode(bytes: &[u8]) -> Vec<Frame> {
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    let mut input = bytes;
    let mut frames = Vec::new();
    while let Some(f) = dec.feed(&mut input).unwrap() {
        frames.push(f);
    }
    dec.finish().unwrap();
    frames
}

fn kinds(frames: &[Frame]) -> Vec<u8> {
    frames.iter().map(|f| f.kind().as_u8()).collect()
}

/// The header value listing `modules`.
fn listing(modules: &[&GuestModule]) -> String {
    let mut held = HeldGuests::new();
    for m in modules {
        held.push(m.hash());
    }
    held.to_header()
}

#[tokio::test]
async fn a_client_that_lacks_the_module_gets_its_bytes_last_after_the_input() {
    let module = module(0);
    let server = server(ServerConfig::default().with_guest(module.clone()));
    assert_eq!(server.modules_in_stream(), 0);
    let other = module_with_other_hash();
    for value in [String::new(), listing(&[&other])] {
        let answer = get(&server, PAGE, &[(HEADER_GUESTS, value.as_bytes())]).await;
        assert_eq!(answer.status, StatusCode::OK);
        let frames = decode(&answer.body());
        assert_eq!(kinds(&frames), [0x40, 0x01, 0x42, 0x41, 0x45]);
        let (Frame::GuestModule(g), Some(Frame::GuestBytes(c))) = (&frames[0], frames.last())
        else {
            panic!("{frames:?}")
        };
        assert_eq!(
            g.bytes,
            GuestBytes::Stream,
            "the announcement says they follow"
        );
        assert_eq!(&g.module, module.hash());
        assert_eq!(g.size as usize, module.bytes().len());
        assert_eq!(c.uncompressed_len, g.size);
        assert_eq!(Some(c.bytes.len()), server.module_in_stream_size());
        assert_eq!(
            zstd::decode_all(&c.bytes[..]).unwrap(),
            module.bytes().to_vec()
        );
        // The module's bytes are a chunk of their own, the last: everything before them,
        // the first frame included, went first.
        let last = answer.chunks.last().unwrap();
        assert_eq!(last[0], 0x45);
        assert_eq!(decode_tail(last), 1);
        let first_frame_at = position(&answer.body(), 0x42);
        assert!(first_frame_at < answer.body().len() - last.len());
    }
    assert_eq!(server.modules_in_stream(), 2);
}

/// Another module serving the same page (its hash differs).
fn module_with_other_hash() -> GuestModule {
    module(1)
}

/// How many frames `chunk`, a run of whole frames, holds.
fn decode_tail(chunk: &[u8]) -> usize {
    let mut at = 0;
    let mut n = 0;
    while at < chunk.len() {
        let len = u32::from_le_bytes(chunk[at + 5..at + 9].try_into().unwrap()) as usize;
        at += 9 + len;
        n += 1;
    }
    assert_eq!(at, chunk.len());
    n
}

/// Where the first frame of kind `kind` starts in `stream`.
fn position(stream: &[u8], kind: u8) -> usize {
    let mut at = rweb_protocol::frame::STREAM_HEADER_LEN;
    while at < stream.len() {
        if stream[at] == kind {
            return at;
        }
        let len = u32::from_le_bytes(stream[at + 5..at + 9].try_into().unwrap()) as usize;
        at += 9 + len;
    }
    panic!("no frame {kind:#x}")
}

#[tokio::test]
async fn a_client_that_lists_it_or_says_nothing_gets_the_stream_it_always_got() {
    let module = module(0);
    let server = server(ServerConfig::default().with_guest(module.clone()));
    let plain = get(&server, PAGE, &[]).await;
    let frames = decode(&plain.body());
    assert_eq!(kinds(&frames), [0x40, 0x01, 0x42, 0x41]);
    let Frame::GuestModule(g) = &frames[0] else {
        panic!()
    };
    assert_eq!(g.bytes, GuestBytes::Address);
    for value in [
        listing(&[&module]),
        listing(&[&module_with_other_hash(), &module]),
    ] {
        let listed = get(&server, PAGE, &[(HEADER_GUESTS, value.as_bytes())]).await;
        assert_eq!(listed.body(), plain.body(), "{value}");
    }
    // A server whose bound sends nothing answers a client that lacks it as before, too.
    let never = self::server(
        ServerConfig::default()
            .with_guest(module.clone())
            .with_module_in_stream_limit(0),
    );
    let lacking = get(&never, PAGE, &[(HEADER_GUESTS, b"")]).await;
    assert_eq!(lacking.body(), plain.body());
    assert_eq!(server.modules_in_stream() + never.modules_in_stream(), 0);
    // Shared caches key on the header.
    assert!(
        plain.headers["vary"]
            .to_str()
            .unwrap()
            .contains("X-Rweb-Guests")
    );
    assert_eq!(
        ServerConfig::default().module_in_stream_limit,
        DEFAULT_MODULE_IN_STREAM_LIMIT
    );
}

#[tokio::test]
async fn a_module_over_the_bound_is_announced_only() {
    let module = module(64 * 1024);
    let compressed = {
        let probe = server(ServerConfig::default().with_guest(module.clone()));
        probe.module_in_stream_size().unwrap()
    };
    assert!(
        compressed > 32 * 1024,
        "the padding does not compress: {compressed}"
    );
    for (limit, sent) in [(compressed - 1, false), (compressed, true)] {
        let server = server(
            ServerConfig::default()
                .with_guest(module.clone())
                .with_module_in_stream_limit(limit),
        );
        let answer = get(&server, PAGE, &[(HEADER_GUESTS, b"")]).await;
        let frames = decode(&answer.body());
        let Frame::GuestModule(g) = &frames[0] else {
            panic!()
        };
        assert_eq!(g.bytes == GuestBytes::Stream, sent, "limit {limit}");
        assert_eq!(kinds(&frames).contains(&0x45), sent, "limit {limit}");
        assert_eq!(server.modules_in_stream(), u64::from(sent));
    }
}

/// A load whose output is larger than any frame may carry, so the page's input cannot go.
fn too_large(
    _: rweb::meta::RouteParams,
    _: rweb::meta::Wants,
) -> rweb::meta::BoxFuture<Result<rweb::meta::Loaded, rweb::meta::LoadError>> {
    Box::pin(async {
        Ok(rweb::meta::Loaded {
            props: vec![0; rweb_protocol::frame::MAX_FRAME_BYTES as usize + 1],
            rendered: None,
        })
    })
}

#[tokio::test]
async fn a_page_whose_input_cannot_go_ends_with_a_server_error_and_never_the_bytes() {
    let mut page = *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.function == "order_actions")
        .unwrap();
    page.load = too_large;
    page.first_frame = None;
    let module = module(0);
    let server = Server::new(
        bundle().with_page(page),
        ServerConfig::default().with_guest(module),
    )
    .unwrap();
    let answer = get(&server, PAGE, &[(HEADER_GUESTS, b"")]).await;
    assert_eq!(answer.status, StatusCode::OK);
    let frames = decode(&answer.body());
    // The announcement said the bytes follow; without the input they stay home.
    let Frame::GuestModule(g) = &frames[0] else {
        panic!("{frames:?}")
    };
    assert_eq!(g.bytes, GuestBytes::Stream);
    assert_eq!(kinds(&frames), [0x40, 0x01, 0x7F]);
    let Some(Frame::ServerError(e)) = frames.last() else {
        panic!("{frames:?}")
    };
    assert_eq!(e.status, 500);
    assert_eq!(server.modules_in_stream(), 0);
}

#[tokio::test]
async fn other_pages_and_frame_only_and_page_data_streams_never_carry_it() {
    let server = server(ServerConfig::default().with_guest(module(0)));
    let lacking: (&str, &[u8]) = (HEADER_GUESTS, b"");
    for (path, extra) in [
        ("/orders", None),
        ("/orders/1", None),
        ("/orders/1", Some(("x-rweb-mode", &b"frame"[..]))),
        (PAGE, Some(("x-rweb-mode", &b"frame"[..]))),
    ] {
        let mut headers = vec![lacking];
        headers.extend(extra);
        let answer = get(&server, path, &headers).await;
        assert_eq!(answer.status, StatusCode::OK, "{path} {extra:?}");
        let frames = decode(&answer.body());
        assert!(
            !kinds(&frames).contains(&0x45),
            "{path} {extra:?}: {frames:?}"
        );
    }
    // A fetch ahead is a frame-only request.
    let ahead = get(
        &server,
        PAGE,
        &[
            lacking,
            ("x-rweb-mode", b"frame"),
            ("x-rweb-purpose", b"ahead"),
        ],
    )
    .await;
    assert!(!kinds(&decode(&ahead.body())).contains(&0x45));
    assert_eq!(server.modules_in_stream(), 0);
}

#[tokio::test]
async fn hostile_guest_headers_are_ignored_or_refused_never_a_panic() {
    let module = module(0);
    let server = server(ServerConfig::default().with_guest(module.clone()));
    let plain = get(&server, PAGE, &[]).await.body();
    let bytes_follow = |body: &[u8]| kinds(&decode(body)).contains(&0x45);
    let mine = listing(&[&module]);

    // Too long: ignored whole, as if absent (today's stream), even with the module in it.
    let long = format!("{mine},{}", " ".repeat(HeldGuests::MAX_HEADER_BYTES));
    let answer = get(&server, PAGE, &[(HEADER_GUESTS, long.as_bytes())]).await;
    assert_eq!(answer.body(), plain);

    // Too many: only the first 16 are read, so the module 17th is not seen as held.
    let mut many: Vec<String> = (0..16u8).map(|n| format!("{n:02x}").repeat(8)).collect();
    many.push(mine.clone());
    let answer = get(&server, PAGE, &[(HEADER_GUESTS, many.join(",").as_bytes())]).await;
    assert!(bytes_follow(&answer.body()));
    // Within the first 16, it is.
    many.rotate_right(1);
    let answer = get(&server, PAGE, &[(HEADER_GUESTS, many.join(",").as_bytes())]).await;
    assert_eq!(answer.body(), plain);

    // Not hashes: ignored, the rest read.
    for value in [
        "nope".to_owned(),
        format!("{}, zz", mine.to_uppercase()),
        format!("{}0", mine),
        ",,,".to_owned(),
    ] {
        let answer = get(&server, PAGE, &[(HEADER_GUESTS, value.as_bytes())]).await;
        assert_eq!(answer.status, StatusCode::OK, "{value}");
        assert!(bytes_follow(&answer.body()), "{value}");
    }
    let answer = get(
        &server,
        PAGE,
        &[(HEADER_GUESTS, format!("x, {mine}").as_bytes())],
    )
    .await;
    assert_eq!(answer.body(), plain);

    // Repeated, or not text: refused, as every other request header is.
    let answer = get(&server, PAGE, &[(HEADER_GUESTS, b""), (HEADER_GUESTS, b"")]).await;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    let answer = get(&server, PAGE, &[(HEADER_GUESTS, b"\xff\xfe")]).await;
    assert_eq!(answer.status, StatusCode::BAD_REQUEST);
    // And the server still answers.
    assert_eq!(get(&server, PAGE, &[]).await.body(), plain);
}
