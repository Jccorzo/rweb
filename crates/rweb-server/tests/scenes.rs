//! Scene pages in the form each client reads: the written form of a scene (`docs/SCENE.md`) to one
//! that says it reads it, and to any other the scene's value, byte for byte as before. A scene that
//! has no written form goes to everyone as its value, and the log says why. HTML and Markdown are the
//! same for all.

use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use http_body_util::BodyExt;
use rweb::data::{DataKind, PageData};
use rweb::doc::{DocBlock, Document};
use rweb::meta::{
    BoxFuture, LoadError, Loaded, PageMeta, RenderError, Rendered, RouteParams, Wants,
};
use rweb::scene::{Camera3d, Color, Light3d, Model3d, Scene3dDesc, wire};
use rweb_example_orders::showroom;
use rweb_protocol::CapabilityMask;
use rweb_protocol::frame::{
    Compressed, Frame, FrameDecoder, FrameEncoder, FrameKind, FrameLimits, StreamFlags,
};
use rweb_protocol::http::{MEDIA_FRAME, VARY_PAGE, accept_frames, accept_level};
use rweb_protocol::payload::RouteHeader;
use rweb_server::first_frame::{FirstFrameOutcome, FrameSize};
use rweb_server::http::{Server, ServerConfig};
use tower::ServiceExt;
use tracing::Level;

mod support;
use support::log;

const SHOWROOM: &str = "/showroom";

/// The example's server, whose showroom is what `load` gives, if anything. Its log is kept.
fn server_with(load: Option<rweb::meta::LoadFn>) -> Server {
    log::keep();
    let bundle = rweb_example_orders::bundle().unwrap();
    let page = *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.route == SHOWROOM)
        .unwrap();
    let bundle = match load {
        Some(load) => bundle.with_page(PageMeta { load, ..page }),
        None => bundle,
    };
    support::server(bundle, ServerConfig::default())
}

fn server() -> Server {
    server_with(None)
}

/// A scene the 3D view mends and no reader of the written form takes: a light brighter than any
/// number, and one model from another host.
fn unwritten() -> Scene3dDesc {
    Scene3dDesc::new(Camera3d::perspective(45.0))
        .light(Light3d::ambient(Color::WHITE, f32::INFINITY))
        .model(Model3d::new("elsewhere", "https://other.test/m.glb"))
}

fn load_unwritten(_: RouteParams, wants: Wants) -> BoxFuture<Result<Loaded, LoadError>> {
    load_scene(wants, unwritten)
}

/// A light whose red is past one, as no other scene here has.
fn load_too_red(_: RouteParams, wants: Wants) -> BoxFuture<Result<Loaded, LoadError>> {
    load_scene(wants, || {
        let red = Color::rgb(1.5, 1.0, 1.0);
        Scene3dDesc::new(Camera3d::perspective(45.0)).light(Light3d::ambient(red, 1.0))
    })
}

fn load_scene(wants: Wants, scene: fn() -> Scene3dDesc) -> BoxFuture<Result<Loaded, LoadError>> {
    Box::pin(async move {
        Ok(Loaded {
            props: Vec::new(),
            rendered: (wants == Wants::PropsAndRender).then(|| {
                Ok(Rendered::Scene {
                    scene: Box::new(scene()),
                    described: Document::new()
                        .title("Showroom")
                        .block(DocBlock::text("Two shelves and a lamp.")),
                })
            }),
        })
    })
}

fn load_failing(_: RouteParams, wants: Wants) -> BoxFuture<Result<Loaded, LoadError>> {
    Box::pin(async move {
        Ok(Loaded {
            props: Vec::new(),
            rendered: (wants == Wants::PropsAndRender)
                .then(|| Err(RenderError::Panicked("the render touched a secret".into()))),
        })
    })
}

/// An answer: its headers and its body.
struct Answer {
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(|v| v.to_str().unwrap())
    }

    /// Its stream, any content coding undone.
    fn stream(&self) -> (StreamFlags, Vec<Frame>) {
        let bytes = match self.header("content-encoding") {
            None => self.body.clone(),
            Some("zstd") => zstd::stream::decode_all(&self.body[..]).unwrap(),
            Some(other) => panic!("coded as {other}"),
        };
        let mut decoder = FrameDecoder::new(FrameLimits::DEFAULT);
        let mut input = &bytes[..];
        let mut frames = Vec::new();
        while let Some(f) = decoder.feed(&mut input).unwrap() {
            frames.push(f);
        }
        decoder.finish().unwrap();
        (decoder.flags(), frames)
    }

    /// The scene page it is: the frame its scene came in.
    fn scene(&self, flags: StreamFlags) -> Frame {
        let (is, mut frames) = self.stream();
        assert_eq!(is, flags);
        assert_eq!(frames.len(), 2, "{frames:?}");
        assert!(matches!(&frames[0], Frame::RouteHeader(h) if h.target == SHOWROOM));
        frames.remove(1)
    }
}

async fn ask(server: &Server, method: Method, headers: &[(&str, &str)]) -> Answer {
    let mut req = Request::builder().method(method).uri(SHOWROOM);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let req = req.body(Body::empty()).unwrap();
    let res = server.router().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let headers = res.headers().clone();
    let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    Answer { headers, body }
}

/// A frame's kind and payload, and how many bytes the payload is without its compression.
fn payload(frame: Frame) -> (FrameKind, Vec<u8>, FrameSize) {
    let kind = frame.kind();
    let (raw, compressed) = match frame {
        Frame::Scene(c) | Frame::SceneDesc(c) => (
            zstd::bulk::decompress(&c.bytes, c.uncompressed_len as usize).unwrap(),
            c.bytes.len(),
        ),
        Frame::ScenePlain(raw) | Frame::SceneDescPlain(raw) => {
            let len = raw.len();
            (raw, len)
        }
        other => panic!("not a scene: {other:?}"),
    };
    let size = FrameSize {
        kind,
        raw: raw.len(),
        compressed,
    };
    (kind, raw, size)
}

/// What asks for a scene page's stream in each way there is, and the flag of what it gets.
const MODES: [(&[(&str, &str)], StreamFlags); 3] = [
    (&[], StreamFlags::PAGE_DATA),
    (&[("x-rweb-mode", "frame")], StreamFlags::FRAME_ONLY),
    (
        &[("x-rweb-mode", "frame"), ("x-rweb-purpose", "ahead")],
        StreamFlags::FRAME_ONLY,
    ),
];

#[tokio::test]
async fn a_client_that_reads_the_written_form_of_a_scene_gets_it() {
    let server = server();
    let expected = wire::encode(&showroom::showroom_page()).unwrap();
    for accept in [
        accept_frames(6, wire::FORMAT_VERSION),
        accept_frames(rweb_view::vocab::LEVEL, wire::FORMAT_VERSION),
        accept_frames(0, 1),
        // A later client reads this version too.
        accept_frames(60, 60),
        format!("{MEDIA_FRAME};scene=1"),
    ] {
        for (mode, flags) in MODES {
            for plain in [false, true] {
                let accept = match plain {
                    false => accept.clone(),
                    true => format!("{accept};frames=plain"),
                };
                let headers = [&[("accept", accept.as_str())], mode].concat();
                let answer = ask(&server, Method::GET, &headers).await;
                let (kind, raw, size) = payload(answer.scene(flags));
                let due = match plain {
                    false => FrameKind::SceneDesc,
                    true => FrameKind::SceneDescPlain,
                };
                assert_eq!(kind, due, "{headers:?}");
                assert_eq!(raw, expected, "{headers:?}");
                // It is on record as what it was.
                assert_eq!(
                    server.first_frame(SHOWROOM),
                    Some(FirstFrameOutcome::Sent(size)),
                    "{headers:?}"
                );
                assert_eq!(size.compressed < size.raw, !plain, "{headers:?}");
            }
        }
    }
}

/// The stream a client that reads only the scene's value has always got.
fn as_its_value(scene: Scene3dDesc, flags: StreamFlags) -> Vec<u8> {
    let raw = PageData::Scene(Box::new(scene)).encode().unwrap();
    let mut encoder = FrameEncoder::new(flags);
    encoder
        .push(&Frame::RouteHeader(RouteHeader {
            target: SHOWROOM.into(),
            capabilities: CapabilityMask::EMPTY,
        }))
        .unwrap();
    encoder
        .push(&Frame::Scene(Compressed {
            uncompressed_len: raw.len() as u32,
            bytes: zstd::bulk::compress(&raw, ServerConfig::default().zstd_level).unwrap(),
        }))
        .unwrap();
    encoder.take_bytes()
}

#[tokio::test]
async fn any_other_client_gets_the_bytes_it_always_got() {
    let server = server();
    for accept in [
        MEDIA_FRAME.to_owned(),
        accept_level(6),
        accept_frames(6, 0),
        format!("{MEDIA_FRAME};level=6;scene=one"),
        // Of several the last counts, and only on the type itself.
        format!("{MEDIA_FRAME};scene=1;scene=0"),
        format!("*/*;scene=1, {MEDIA_FRAME}"),
    ] {
        for (mode, flags) in MODES {
            let headers = [&[("accept", accept.as_str())], mode].concat();
            let answer = ask(&server, Method::GET, &headers).await;
            let expected = as_its_value(showroom::showroom_page(), flags);
            assert_eq!(answer.body, expected, "{headers:?}");
        }
    }
}

#[tokio::test]
async fn a_scene_without_a_written_form_goes_to_everyone_as_its_value() {
    let server = server_with(Some(load_unwritten));
    assert!(wire::encode(&unwritten()).is_err());
    for accept in [accept_level(6), accept_frames(6, 1)] {
        for (mode, flags) in MODES {
            let headers = [&[("accept", accept.as_str())], mode].concat();
            let answer = ask(&server, Method::GET, &headers).await;
            assert_eq!(answer.body, as_its_value(unwritten(), flags), "{headers:?}");
            let (_, raw, size) = payload(answer.scene(flags));
            assert_eq!(size.kind, FrameKind::Scene);
            assert_eq!(
                PageData::decode(DataKind::Scene, &raw).unwrap(),
                PageData::Scene(Box::new(unwritten()))
            );
            assert_eq!(
                server.first_frame(SHOWROOM),
                Some(FirstFrameOutcome::Sent(size)),
                "the page did not fail"
            );
            // Plain, too.
            let accept = format!("{accept};frames=plain");
            let headers = [&[("accept", accept.as_str())], mode].concat();
            let answer = ask(&server, Method::GET, &headers).await;
            let (kind, plain, _) = payload(answer.scene(flags));
            assert_eq!((kind, plain), (FrameKind::ScenePlain, raw), "{headers:?}");
        }
    }
}

#[tokio::test]
async fn the_log_says_why_a_scene_has_no_written_form_and_warns_of_it_once() {
    const WHY: &str = "lights[0]: `color` is out of its range";
    let server = server_with(Some(load_too_red));
    // A client that does not read the form gets what it always got: there is nothing to say.
    let old = accept_level(6);
    ask(&server, Method::GET, &[("accept", &old)]).await;
    assert_eq!(log::lines(WHY), []);

    let accept = accept_frames(6, 1);
    let mut due = vec![Level::WARN];
    for (mode, flags) in MODES {
        let headers = [&[("accept", accept.as_str())], mode].concat();
        let answer = ask(&server, Method::GET, &headers).await;
        let (kind, _, size) = payload(answer.scene(flags));
        assert_eq!(kind, FrameKind::Scene);
        let lines = log::lines(WHY);
        let levels: Vec<Level> = lines.iter().map(|(level, _)| *level).collect();
        assert_eq!(levels, due, "{headers:?}");
        for (_, line) in &lines {
            assert!(line.contains("route=\"/showroom\""), "{line}");
            assert!(line.contains("not in its written form"), "{line}");
        }
        // The page did not fail: what is on record is the frame that went.
        let sent = FirstFrameOutcome::Sent(size);
        assert_eq!(server.first_frame(SHOWROOM), Some(sent));
        due.push(Level::DEBUG);
    }

    // What was said is the server's to know: another one says it again.
    let server = server_with(Some(load_too_red));
    ask(&server, Method::GET, &[("accept", &accept)]).await;
    let last = log::lines(WHY).pop().unwrap();
    assert_eq!(last.0, Level::WARN);
}

#[tokio::test]
async fn an_answer_says_what_it_depends_on_in_both_forms() {
    let server = server();
    for accept in [accept_level(6), accept_frames(6, 1)] {
        for (mode, _) in MODES {
            // Compressed frames are never coded again, and `Accept` tells the forms apart.
            let headers = [
                &[
                    ("accept", accept.as_str()),
                    ("accept-encoding", "gzip, zstd"),
                ],
                mode,
            ]
            .concat();
            let answer = ask(&server, Method::GET, &headers).await;
            assert_eq!(answer.header("content-type"), Some(MEDIA_FRAME));
            assert_eq!(answer.header("vary"), Some(VARY_PAGE));
            assert_eq!(answer.header("content-encoding"), None);
            // Nothing in it is one client's: any cache may do with it what it did before.
            assert_eq!(answer.header("cache-control"), None);
            let head = ask(&server, Method::HEAD, &headers).await;
            assert_eq!(head.headers, answer.headers, "{headers:?}");
            assert!(head.body.is_empty());

            let plain = format!("{accept};frames=plain");
            for (codings, coding) in [("gzip", None), ("gzip, zstd", Some("zstd"))] {
                let headers = [
                    &[("accept", plain.as_str()), ("accept-encoding", codings)],
                    mode,
                ]
                .concat();
                let answer = ask(&server, Method::GET, &headers).await;
                assert_eq!(answer.header("content-encoding"), coding, "{headers:?}");
                assert_eq!(
                    answer.header("vary"),
                    Some(&*format!("{VARY_PAGE}, Accept-Encoding")),
                );
                let head = ask(&server, Method::HEAD, &headers).await;
                assert_eq!(head.headers, answer.headers, "{headers:?}");
            }
        }
    }
}

#[tokio::test]
async fn a_scene_page_that_does_not_render_fails_the_same_in_both_forms() {
    let server = server_with(Some(load_failing));
    let old = accept_level(6);
    let new = accept_frames(6, 1);
    for (mode, _) in MODES {
        let mut bodies = Vec::new();
        for accept in [&old, &new] {
            let headers = [&[("accept", accept.as_str())], mode].concat();
            bodies.push(ask(&server, Method::GET, &headers).await.body);
        }
        assert_eq!(bodies[0], bodies[1], "{mode:?}");
        let failed = server.first_frame(SHOWROOM);
        assert!(
            matches!(failed, Some(FirstFrameOutcome::Failed(_))),
            "{failed:?}"
        );
    }
}

#[tokio::test]
async fn an_ordinary_browser_s_page_is_what_it_was_for_every_scene() {
    let example = "<title>/showroom</title>";
    let described = "<p>Two shelves and a lamp.</p>";
    for (server, says) in [
        (server(), example),
        (server_with(Some(load_unwritten)), described),
    ] {
        for media in ["text/html", "text/markdown"] {
            let page = ask(&server, Method::GET, &[("accept", media)]).await;
            assert_eq!(page.header("vary"), Some(VARY_PAGE));
            let text = String::from_utf8(page.body.clone()).unwrap();
            if media == "text/html" {
                assert!(text.contains(says), "{text}");
                assert!(!text.contains("<script"), "{text}");
            } else {
                assert_eq!(text.contains("Two shelves"), says == described, "{text}");
            }
            // Whatever it says of a stream it would rather not have.
            for scene in [0, 1] {
                let accept = format!("{media}, {};q=0.5", accept_frames(6, scene));
                let same = ask(&server, Method::GET, &[("accept", &accept)]).await;
                assert_eq!(same.headers, page.headers, "{accept}");
                assert_eq!(same.body, page.body, "{accept}");
            }
        }
        assert_eq!(server.first_frame(SHOWROOM), None, "no frame was made");
    }
}
