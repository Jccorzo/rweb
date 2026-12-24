//! Property tests: the frame codec under arbitrary chunking and arbitrary input.

use proptest::prelude::*;
use rweb_protocol::caps::CapabilityMask;
use rweb_protocol::frame::{
    Compressed, Frame, FrameDecoder, FrameEncoder, FrameError, FrameLimits, StreamFlags,
};
use rweb_protocol::payload::{GuestBytes, GuestInput, GuestModule, RouteHeader, ServerError};

fn config() -> ProptestConfig {
    ProptestConfig {
        cases: 96,
        ..ProptestConfig::default()
    }
}

// ---- frames ---------------------------------------------------------------------------------

fn name() -> impl Strategy<Value = String> {
    "[a-z_][a-z0-9_:/{}]{0,12}"
}

fn route_header() -> impl Strategy<Value = RouteHeader> {
    (name(), 0u32..128).prop_map(|(target, caps)| RouteHeader {
        target,
        capabilities: CapabilityMask::from_bits(caps).unwrap(),
    })
}

fn bytes(max: usize) -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(any::<u8>(), 0..max)
}

fn compressed() -> impl Strategy<Value = Compressed> {
    (0u32..100_000, bytes(64)).prop_map(|(uncompressed_len, bytes)| Compressed {
        uncompressed_len,
        bytes,
    })
}

fn server_error() -> impl Strategy<Value = ServerError> {
    (any::<u16>(), ".{0,20}").prop_map(|(status, message)| ServerError { status, message })
}

fn guest_module() -> impl Strategy<Value = GuestModule> {
    (
        any::<[u8; 32]>(),
        any::<u32>(),
        any::<u32>(),
        any::<u32>(),
        any::<bool>(),
    )
        .prop_map(|(module, size, contract, level, follow)| GuestModule {
            module,
            size,
            contract,
            level,
            bytes: if follow {
                GuestBytes::Stream
            } else {
                GuestBytes::Address
            },
        })
}

/// A valid stream: its flags and its frames, in an order the rules allow.
fn stream() -> impl Strategy<Value = (StreamFlags, Vec<Frame>)> {
    (
        (0u8..3, any::<bool>()),
        route_header(),
        prop::option::of(guest_module()),
        prop::option::of(compressed()),
        bytes(64),
        compressed(),
        0u8..3,
        prop::option::of(server_error()),
        0usize..6,
    )
        .prop_map(
            |((shape, plain), header, module, frame, input, data, value, error, error_at)| {
                let mut frames = Vec::new();
                let flags = match shape {
                    // An interactive page, with or without a module.
                    0 => {
                        if let Some(m) = &module {
                            frames.push(Frame::GuestModule(m.clone()));
                        }
                        frames.push(Frame::RouteHeader(header));
                        frames.extend(frame.map(Frame::FirstFrame));
                        if let Some(m) = module {
                            frames.push(Frame::GuestInput(GuestInput { input }));
                            if m.bytes == GuestBytes::Stream {
                                frames.push(Frame::GuestBytes(data));
                            }
                        }
                        StreamFlags::NONE
                    }
                    // Frame-only: the header and at most one frame.
                    1 => {
                        frames.push(Frame::RouteHeader(header));
                        frames.extend(frame.map(Frame::FirstFrame));
                        StreamFlags::FRAME_ONLY
                    }
                    // A document or scene page.
                    _ => {
                        frames.push(Frame::RouteHeader(header));
                        frames.push(match value {
                            0 => Frame::Document(data),
                            1 => Frame::Scene(data),
                            _ => Frame::SceneDesc(data),
                        });
                        StreamFlags::PAGE_DATA
                    }
                };
                if plain {
                    // For a client that asked for plain frames, but for a module's bytes.
                    for frame in &mut frames {
                        *frame = match frame.clone() {
                            Frame::FirstFrame(c) => Frame::FirstFramePlain(c.bytes),
                            Frame::Document(c) => Frame::DocumentPlain(c.bytes),
                            Frame::Scene(c) => Frame::ScenePlain(c.bytes),
                            Frame::SceneDesc(c) => Frame::SceneDescPlain(c.bytes),
                            other => other,
                        };
                    }
                }
                if let Some(error) = error {
                    // An error may replace any frame and ends the stream.
                    frames.truncate(error_at.min(frames.len()));
                    frames.push(Frame::ServerError(error));
                }
                (flags, frames)
            },
        )
}

/// Splits `bytes` at the given (sorted, deduplicated) cut points.
fn chunks(bytes: &[u8], mut cuts: Vec<usize>) -> Vec<&[u8]> {
    cuts.iter_mut().for_each(|c| *c %= bytes.len() + 1);
    cuts.sort_unstable();
    cuts.dedup();
    let mut out = Vec::new();
    let mut start = 0;
    for cut in cuts {
        out.push(&bytes[start..cut]);
        start = cut;
    }
    out.push(&bytes[start..]);
    out
}

fn decode_chunked(chunks: &[&[u8]], limits: FrameLimits) -> Result<Vec<Frame>, FrameError> {
    let mut dec = FrameDecoder::new(limits);
    let mut frames = Vec::new();
    for chunk in chunks {
        let mut input = *chunk;
        while let Some(frame) = dec.feed(&mut input)? {
            frames.push(frame);
        }
        assert!(
            input.is_empty(),
            "feed returns None only when the chunk is used up"
        );
    }
    dec.finish()?;
    Ok(frames)
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn frames_round_trip_under_any_chunking(
        (flags, frames) in stream(),
        cuts in prop::collection::vec(any::<usize>(), 0..12),
    ) {
        let mut enc = FrameEncoder::new(flags);
        for frame in &frames {
            enc.push(frame).unwrap();
        }
        let bytes = enc.finish().unwrap();
        let decoded = decode_chunked(&chunks(&bytes, cuts), FrameLimits::DEFAULT).unwrap();
        prop_assert_eq!(decoded, frames);
    }

    #[test]
    fn decoder_survives_arbitrary_bytes(
        valid_prefix in any::<bool>(),
        body in bytes(512),
        cuts in prop::collection::vec(any::<usize>(), 0..8),
    ) {
        let mut input = if valid_prefix { b"RWEB\x02\x00".to_vec() } else { Vec::new() };
        input.extend_from_slice(&body);
        let limits = FrameLimits::DEFAULT;
        let mut dec = FrameDecoder::new(limits);
        let mut received = 0usize;
        for chunk in chunks(&input, cuts) {
            let mut rest = chunk;
            loop {
                let before = rest.len();
                let result = dec.feed(&mut rest);
                received += before - rest.len();
                // Memory follows what arrived, not what a header claims.
                prop_assert!(dec.buffered_capacity() <= 2 * received + 16);
                match result {
                    Ok(Some(_)) => continue,
                    Ok(None) | Err(_) => break,
                }
            }
        }
        let _ = dec.finish();
    }

    #[test]
    fn decoder_survives_mutated_valid_streams(
        (flags, frames) in stream(),
        flips in prop::collection::vec((any::<usize>(), any::<u8>()), 1..6),
        cuts in prop::collection::vec(any::<usize>(), 0..6),
    ) {
        let mut enc = FrameEncoder::new(flags);
        for frame in &frames {
            enc.push(frame).unwrap();
        }
        let mut bytes = enc.finish().unwrap();
        for (at, value) in flips {
            let len = bytes.len();
            bytes[at % len] = value;
        }
        // Any outcome but a panic is acceptable.
        let _ = decode_chunked(&chunks(&bytes, cuts), FrameLimits::DEFAULT.with_max_stream_bytes(1 << 20));
    }
}
