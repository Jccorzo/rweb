//! The rows of `vectors/frames.json`: what an `Accept` header asks for, and frame streams as
//! bytes. Every server and reader of the protocol, in any language, must agree with them; the
//! TypeScript server reads the same file.

use rweb_protocol::caps::CapabilityMask;
use rweb_protocol::frame::{
    Compressed, Frame, FrameDecoder, FrameEncoder, FrameKind, FrameLimits, StreamFlags,
};
use rweb_protocol::http::{
    ACCEPT_PLAIN_FRAMES, MEDIA_FRAME, Payloads, Representation, accept_frames, accept_level,
    accept_plain_level, asked_level, asked_scene,
};
use rweb_protocol::payload::{RouteHeader, ServerError, ServerPage};
use rweb_protocol::server_page::PageToken;
use serde_json::Value;

fn rows(of: &str) -> Vec<Value> {
    let file: Value = serde_json::from_str(include_str!("../vectors/frames.json")).unwrap();
    let rows = file[of].as_array().unwrap().clone();
    assert!(!rows.is_empty(), "no `{of}`");
    rows
}

fn hex(v: &Value) -> Vec<u8> {
    let text = v.as_str().unwrap();
    assert!(text.len().is_multiple_of(2), "{text}");
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

/// A frame as a row writes it.
fn frame(v: &Value) -> Frame {
    let n = |k: &str| u32::try_from(v[k].as_u64().unwrap()).unwrap();
    let text = |k: &str| v[k].as_str().unwrap().to_owned();
    match v["kind"].as_str().unwrap() {
        "ROUTE_HEADER" => Frame::RouteHeader(RouteHeader {
            target: text("target"),
            capabilities: CapabilityMask::from_bits(n("capabilities")).unwrap(),
        }),
        "FIRST_FRAME_ZSTD" => Frame::FirstFrame(Compressed {
            uncompressed_len: n("uncompressed"),
            bytes: hex(&v["payload"]),
        }),
        "FIRST_FRAME" => Frame::FirstFramePlain(hex(&v["payload"])),
        "DOCUMENT" => Frame::DocumentPlain(hex(&v["payload"])),
        "SCENE" => Frame::ScenePlain(hex(&v["payload"])),
        "CONTENT_ZSTD" => Frame::Content(Compressed {
            uncompressed_len: n("uncompressed"),
            bytes: hex(&v["payload"]),
        }),
        "CONTENT" => Frame::ContentPlain(hex(&v["payload"])),
        "CONTENT_END" => Frame::ContentEnd,
        "SCENE_DESC_ZSTD" => Frame::SceneDesc(Compressed {
            uncompressed_len: n("uncompressed"),
            bytes: hex(&v["payload"]),
        }),
        "SCENE_DESC" => Frame::SceneDescPlain(hex(&v["payload"])),
        "SERVER_PAGE" => Frame::ServerPage(ServerPage {
            token: PageToken::parse(&text("token")).unwrap(),
            busy: v["busy"].as_bool().unwrap(),
        }),
        "SERVER_ERROR" => Frame::ServerError(ServerError {
            status: u16::try_from(n("status")).unwrap(),
            message: text("message"),
        }),
        other => panic!("a frame of kind `{other}`"),
    }
}

fn decode(bytes: &[u8]) -> Result<Vec<Frame>, rweb_protocol::frame::FrameError> {
    let mut decoder = FrameDecoder::new(FrameLimits::DEFAULT);
    let mut input = bytes;
    let mut out = Vec::new();
    while let Some(frame) = decoder.feed(&mut input)? {
        out.push(frame);
    }
    decoder.finish()?;
    Ok(out)
}

#[test]
fn an_accept_header_picks_the_representation_and_how_its_frames_travel() {
    for row in rows("accept") {
        let accept = row["accept"].as_str();
        let gets = Representation::negotiate(accept).map(|r| match r {
            Representation::Html => "html",
            Representation::Markdown => "markdown",
            Representation::Frame => "frame",
        });
        assert_eq!(gets, row["gets"].as_str(), "{accept:?}");
        let frames = match Payloads::asked(accept) {
            Payloads::Zstd => "zstd",
            Payloads::Plain => "plain",
        };
        assert_eq!(Some(frames), row["frames"].as_str(), "{accept:?}");
        let level = row.get("level").and_then(Value::as_u64);
        assert_eq!(asked_level(accept).map(u64::from), level, "{accept:?}");
        let scene = row.get("scene").and_then(Value::as_u64);
        assert_eq!(asked_scene(accept).map(u64::from), scene, "{accept:?}");
    }
    assert_eq!(Payloads::asked(Some(ACCEPT_PLAIN_FRAMES)), Payloads::Plain);
    assert_eq!(Payloads::asked(Some(MEDIA_FRAME)), Payloads::Zstd);
    // What a client writes says what it is.
    for (accept, frames, scene) in [
        (accept_level(7), Payloads::Zstd, None),
        (accept_plain_level(7), Payloads::Plain, None),
        (accept_frames(7, 1), Payloads::Zstd, Some(1)),
    ] {
        let accept = Some(accept.as_str());
        assert_eq!(
            Representation::negotiate(accept),
            Some(Representation::Frame)
        );
        assert_eq!(Payloads::asked(accept), frames);
        assert_eq!(asked_level(accept), Some(7));
        assert_eq!(asked_scene(accept), scene);
    }
}

#[test]
fn a_stream_is_written_as_its_row_and_read_back() {
    for row in rows("streams") {
        let name = row["name"].as_str().unwrap();
        let flags = u8::try_from(row["flags"].as_u64().unwrap()).unwrap();
        let frames: Vec<Frame> = row["frames"]
            .as_array()
            .unwrap()
            .iter()
            .map(frame)
            .collect();
        let bytes = hex(&row["bytes"]);
        let mut encoder = FrameEncoder::new(StreamFlags::from_bits(flags).unwrap());
        for f in &frames {
            encoder.push(f).unwrap_or_else(|e| panic!("{name}: {e}"));
        }
        assert_eq!(encoder.finish().unwrap(), bytes, "{name}");
        assert_eq!(decode(&bytes), Ok(frames), "{name}");
    }
}

#[test]
fn a_reader_refuses_the_rows_it_must() {
    for row in rows("refused") {
        let read = decode(&hex(&row["bytes"]));
        assert!(read.is_err(), "{}: read {read:?}", row["name"]);
    }
}

#[test]
fn every_compressed_kind_but_a_module_s_has_a_plain_one() {
    for kind in FrameKind::ALL {
        let plain = kind.plain();
        assert_eq!(
            plain.is_some(),
            kind.is_compressed() && kind != FrameKind::GuestBytes,
            "{kind:?}"
        );
        assert!(plain.is_none_or(|p| !p.is_compressed()), "{kind:?}");
    }
}
