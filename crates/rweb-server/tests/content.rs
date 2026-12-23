//! Content pages: a document page as a view tree, for a client that says it reads the elements
//! of a text. Its first screen's worth of blocks goes first and is written to the connection
//! before the rest is made; the rest follows on the same stream, and the stream says when that
//! was all. Any other client gets the document's value in one frame, as before, and so does
//! everyone when no reader would take the document as a view. The page's HTML goes the same way.

use std::pin::Pin;
use std::task::Poll;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use hyper::body::{Body as _, Bytes};
use rweb::data::{DataKind, PageData};
use rweb::doc::content::{Content, ContentReader};
use rweb::doc::{DocBlock, Document, ImageBlock};
use rweb::meta::{BoxFuture, LoadError, Loaded, PageMeta, Rendered, RouteParams, Wants};
use rweb_protocol::frame::{Frame, FrameDecoder, FrameLimits, StreamFlags};
use rweb_protocol::http::{MEDIA_FRAME, accept_level};
use rweb_server::content::FIRST_PART_BYTES;
use rweb_server::first_frame::{FIRST_FLIGHT_BUDGET, FirstFrameOutcome};
use rweb_server::http::{Server, ServerConfig};
use tower::ServiceExt;

mod support;

const HEADER: u8 = 0x01;
const DOCUMENT_ZSTD: u8 = 0x43;
const CONTENT_ZSTD: u8 = 0x4A;
const CONTENT: u8 = 0x4B;
const CONTENT_END: u8 = 0x4C;

/// A text of about 100,000 words.
fn long() -> Document {
    use rweb_example_orders::article::{handbook, handbook_page};
    handbook_page(&handbook(100_000))
}

fn load_long(_: RouteParams, wants: Wants) -> BoxFuture<Result<Loaded, LoadError>> {
    Box::pin(async move { loaded(wants, long) })
}

/// More pictures than one view may hold.
fn pictures() -> Document {
    (0..300).fold(Document::new(), |doc, i| {
        doc.block(DocBlock::Image(ImageBlock::new(format!("/{i}.png"), "")))
    })
}

fn load_pictures(_: RouteParams, wants: Wants) -> BoxFuture<Result<Loaded, LoadError>> {
    Box::pin(async move { loaded(wants, pictures) })
}

fn loaded(wants: Wants, render: fn() -> Document) -> Result<Loaded, LoadError> {
    Ok(Loaded {
        props: Vec::new(),
        rendered: (wants == Wants::PropsAndRender).then(|| Ok(Rendered::Document(render()))),
    })
}

/// The example's server, whose handbook is what `load` gives.
fn server_with(load: rweb::meta::LoadFn) -> Server {
    let bundle = rweb_example_orders::bundle().unwrap();
    let page = *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.route == "/handbook")
        .unwrap();
    support::server(
        bundle.with_page(PageMeta { load, ..page }),
        ServerConfig::default(),
    )
}

fn server() -> Server {
    support::server(
        rweb_example_orders::bundle().unwrap(),
        ServerConfig::default(),
    )
}

/// What a body gave each time it was polled.
#[derive(Debug)]
enum Polled {
    Part(Bytes),
    /// Nothing was there: the connection writes what it has.
    Pending,
}

/// Polls the answer to `GET path` to its end.
async fn polled(server: &Server, path: &str, headers: &[(&str, &str)]) -> Vec<Polled> {
    let mut req = Request::get(path);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let res = server
        .router()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let mut body = res.into_body();
    let mut out = Vec::new();
    loop {
        let poll = std::future::poll_fn(|cx| Poll::Ready(Pin::new(&mut body).poll_frame(cx))).await;
        match poll {
            Poll::Ready(Some(part)) => out.push(Polled::Part(part.unwrap().into_data().unwrap())),
            Poll::Ready(None) => return out,
            Poll::Pending => {
                out.push(Polled::Pending);
                // The page's load runs.
                tokio::task::yield_now().await;
            }
        }
    }
}

fn whole(polled: &[Polled]) -> Vec<u8> {
    let mut out = Vec::new();
    for p in polled {
        if let Polled::Part(b) = p {
            out.extend_from_slice(b);
        }
    }
    out
}

async fn answer(server: &Server, path: &str, headers: &[(&str, &str)]) -> Vec<u8> {
    whole(&polled(server, path, headers).await)
}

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

/// The batches of the content frames in `frames`.
fn batches(frames: &[Frame]) -> Vec<Vec<u8>> {
    frames
        .iter()
        .filter_map(|f| match f {
            Frame::Content(c) => {
                Some(zstd::bulk::decompress(&c.bytes, c.uncompressed_len as usize).unwrap())
            }
            Frame::ContentPlain(b) => Some(b.clone()),
            _ => None,
        })
        .collect()
}

/// The document a reader has after `batches`.
fn read(batches: &[Vec<u8>]) -> Document {
    let (mut reader, mut doc) = ContentReader::first(&batches[0]).unwrap();
    for b in &batches[1..] {
        doc.blocks.extend(reader.more(b).unwrap());
    }
    doc
}

/// The same document, whatever its spans are cut into.
fn assert_same(got: &Document, want: &Document) {
    assert!(Content::new(got).unwrap() == Content::new(want).unwrap());
}

#[tokio::test]
async fn a_client_that_reads_the_elements_of_a_text_gets_a_document_page_as_a_view() {
    let server = server();
    let accept = accept_level(6);
    for path in ["/orders", "/orders/2", "/handbook"] {
        let bytes = answer(&server, path, &[("accept", &accept)]).await;
        let (flags, frames) = frames(&bytes);
        assert_eq!(flags, StreamFlags::PAGE_DATA, "{path}");
        let kinds = kinds(&frames);
        assert_eq!(kinds[..2], [HEADER, CONTENT_ZSTD], "{path}");
        assert_eq!(kinds.last(), Some(&CONTENT_END), "{path}");
        assert_eq!(
            kinds.iter().filter(|k| **k == CONTENT_ZSTD).count(),
            kinds.len() - 2
        );
        // The document it always was.
        let old = answer(&server, path, &[("accept", MEDIA_FRAME)]).await;
        let (_, old) = self::frames(&old);
        let Frame::Document(c) = &old[1] else {
            panic!("{old:?}")
        };
        let value = zstd::bulk::decompress(&c.bytes, c.uncompressed_len as usize).unwrap();
        let PageData::Document(value) = PageData::decode(DataKind::Document, &value).unwrap()
        else {
            unreachable!()
        };
        assert_same(&read(&batches(&frames)), &value);
    }
    // A scene is no text.
    let bytes = answer(&server, "/showroom", &[("accept", &accept)]).await;
    assert_eq!(kinds(&frames(&bytes).1), [HEADER, 0x44]);
}

#[tokio::test]
async fn a_client_that_does_not_say_so_gets_the_document_s_value_in_one_frame() {
    let server = server_with(load_long);
    let below = accept_level(5);
    for accept in [MEDIA_FRAME, below.as_str()] {
        for mode in ["full", "frame"] {
            let headers = [("accept", accept), ("x-rweb-mode", mode)];
            let bytes = answer(&server, "/handbook", &headers).await;
            let kinds = kinds(&frames(&bytes).1);
            assert_eq!(kinds, [HEADER, DOCUMENT_ZSTD], "{accept} {mode}");
        }
    }
}

#[tokio::test]
async fn the_first_screen_of_a_long_text_is_on_its_way_before_the_rest_is_made() {
    let server = server_with(load_long);
    let accept = accept_level(6);
    let polled = polled(&server, "/handbook", &[("accept", &accept)]).await;
    // Everything up to the first content is a stream a reader draws from.
    let first = polled
        .iter()
        .position(|p| matches!(p, Polled::Part(_)))
        .unwrap();
    let Polled::Part(start) = &polled[first] else {
        unreachable!()
    };
    assert!(start.len() <= FIRST_FLIGHT_BUDGET, "{}", start.len());
    let mut dec = FrameDecoder::new(FrameLimits::DEFAULT);
    let mut input = &start[..];
    let header = dec.feed(&mut input).unwrap();
    assert!(matches!(header, Some(Frame::RouteHeader(_))));
    let Some(Frame::Content(c)) = dec.feed(&mut input).unwrap() else {
        panic!("the first part holds the first content");
    };
    assert!(c.bytes.len() <= FIRST_PART_BYTES);
    assert!(input.is_empty(), "and nothing after it");
    assert!(
        matches!(polled[first + 1], Polled::Pending),
        "the connection writes it before it is asked to hold more"
    );
    let bytes = whole(&polled);
    let (_, frames) = frames(&bytes);
    assert!(frames.len() > 5, "{}", frames.len());
    assert_same(&read(&batches(&frames)), &long());
    // What is on record is the first part, whatever comes after it.
    let Some(FirstFrameOutcome::Sent(size)) = server.first_frame("/handbook") else {
        panic!("{:?}", server.first_frame("/handbook"))
    };
    assert_eq!(size.compressed, c.bytes.len());
    assert!(size.within_first_flight());
}

#[tokio::test]
async fn a_frame_only_answer_is_the_first_part_and_says_when_that_is_all() {
    let server = server_with(load_long);
    let accept = accept_level(6);
    for (path, kinds) in [
        ("/handbook", &[HEADER, CONTENT_ZSTD][..]),
        ("/orders/2", &[HEADER, CONTENT_ZSTD, CONTENT_END]),
    ] {
        for extra in [None, Some(("x-rweb-purpose", "ahead"))] {
            let mut headers = vec![("accept", accept.as_str()), ("x-rweb-mode", "frame")];
            headers.extend(extra);
            let bytes = answer(&server, path, &headers).await;
            let (flags, frames) = frames(&bytes);
            assert_eq!(flags, StreamFlags::FRAME_ONLY, "{path}");
            assert_eq!(self::kinds(&frames), kinds, "{path}");
        }
    }
}

#[tokio::test]
async fn plain_frames_hold_the_same_parts() {
    let server = server_with(load_long);
    let accept = format!("{};frames=plain", accept_level(6));
    let bytes = answer(&server, "/handbook", &[("accept", &accept)]).await;
    let (_, frames) = frames(&bytes);
    let kinds = kinds(&frames);
    assert_eq!(kinds.last(), Some(&CONTENT_END));
    assert!(kinds[1..kinds.len() - 1].iter().all(|k| *k == CONTENT));
    assert_same(&read(&batches(&frames)), &long());
}

#[tokio::test]
async fn a_document_no_reader_takes_as_a_view_goes_as_its_value() {
    let server = server_with(load_pictures);
    assert!(Content::new(&pictures()).is_err());
    let accept = accept_level(6);
    for mode in ["full", "frame"] {
        let headers = [("accept", accept.as_str()), ("x-rweb-mode", mode)];
        let bytes = answer(&server, "/handbook", &headers).await;
        assert_eq!(kinds(&frames(&bytes).1), [HEADER, DOCUMENT_ZSTD], "{mode}");
    }
}

#[tokio::test]
async fn the_html_of_a_long_text_goes_a_screen_first_too() {
    let server = server_with(load_long);
    let polled = polled(&server, "/handbook", &[("accept", "text/html")]).await;
    let [Polled::Part(first), Polled::Pending, rest @ ..] = &polled[..] else {
        panic!("{} parts", polled.len());
    };
    let first = std::str::from_utf8(first).unwrap();
    assert!(first.len() < 2 * FIRST_FLIGHT_BUDGET, "{}", first.len());
    assert!(first.starts_with("<!DOCTYPE html>") && first.contains("<h2>1. "));
    assert!(rest.len() > 3);
    let html = String::from_utf8(whole(&polled)).unwrap();
    assert!(html.contains("<ul>") && html.ends_with("</body>\n</html>\n"));
    assert!(!html.contains("<script"), "nothing runs a text");
    // A page that fits is one part.
    let res = self::polled(&server, "/orders/2", &[("accept", "text/html")]).await;
    assert_eq!(res.len(), 1);
}

#[tokio::test]
async fn a_head_request_for_a_content_page_has_no_body() {
    let server = server_with(load_long);
    let accept = accept_level(6);
    let req = Request::head("/handbook")
        .header(header::ACCEPT, accept)
        .body(Body::empty())
        .unwrap();
    let res = server.router().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.into_body().is_end_stream());
}
