//! Property tests: the frame codec under arbitrary chunking and arbitrary input, and the cache
//! digest.

use proptest::prelude::*;
use rweb_protocol::caps::CapabilityMask;
use rweb_protocol::cuckoo::{CacheDigest, DigestFull};
use rweb_protocol::frame::{
    Compressed, Frame, FrameDecoder, FrameEncoder, FrameError, FrameLimits, StreamFlags,
};
use rweb_protocol::hash::SymbolHash;
use rweb_protocol::payload::{EntryPoint, ManifestItem, ModuleManifest, RouteHeader, ServerError};

fn config() -> ProptestConfig {
    ProptestConfig {
        cases: 96,
        ..ProptestConfig::default()
    }
}

// ---- frames ---------------------------------------------------------------------------------

fn hash() -> impl Strategy<Value = SymbolHash> {
    any::<[u8; 32]>().prop_map(SymbolHash::from_bytes)
}

fn name() -> impl Strategy<Value = String> {
    "[a-z_][a-z0-9_:/{}]{0,12}"
}

fn route_header() -> impl Strategy<Value = RouteHeader> {
    let module =
        (name(), prop::collection::vec((hash(), any::<bool>()), 0..6)).prop_map(|(name, items)| {
            ModuleManifest {
                name,
                items: items
                    .into_iter()
                    .map(|(hash, bundled)| ManifestItem { hash, bundled })
                    .collect(),
            }
        });
    (
        name(),
        prop::option::of((name(), name())),
        0u32..128,
        prop::collection::vec(module, 0..4),
    )
        .prop_map(|(target, entry, caps, modules)| RouteHeader {
            target,
            entry: entry.map(|(module, function)| EntryPoint { module, function }),
            capabilities: CapabilityMask::from_bits(caps).unwrap(),
            modules,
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

/// A valid stream: its flags and its frames, in an order the rules allow.
fn stream() -> impl Strategy<Value = (StreamFlags, Vec<Frame>)> {
    (
        0u8..16,
        route_header(),
        compressed(),
        bytes(64),
        prop::collection::vec(
            prop_oneof![compressed().prop_map(Some), bytes(32).prop_map(|_| None)],
            0..4,
        ),
        prop::collection::vec(bytes(32), 0..4),
        prop::option::of(server_error()),
        0usize..4,
    )
        .prop_map(
            |(flag_bits, header, code, props, deferred, deltas, error, error_at)| {
                let flags = StreamFlags::from_bits(flag_bits).unwrap();
                let mut frames = vec![Frame::RouteHeader(header.clone())];
                if header.bundles_code() {
                    frames.push(Frame::CodeBundle(code));
                }
                if !flags.contains(StreamFlags::CODE_ONLY) {
                    frames.push(Frame::InitialProps(props));
                }
                if flags.contains(StreamFlags::HAS_DEFERRED_CODE) {
                    frames.extend(deferred.into_iter().flatten().map(Frame::DeferredCode));
                }
                if flags.contains(StreamFlags::LIVE_STREAM) {
                    frames.extend(deltas.into_iter().map(Frame::StreamDelta));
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
        let mut input = if valid_prefix { b"RWEB\x01\x00".to_vec() } else { Vec::new() };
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

// ---- cache digest -----------------------------------------------------------------------------

proptest! {
    #![proptest_config(config())]

    #[test]
    fn digest_has_no_false_negatives_and_round_trips(
        items in prop::collection::vec(hash(), 0..160),
    ) {
        let mut digest = CacheDigest::new();
        let mut kept = Vec::new();
        for item in &items {
            let before = digest.clone();
            match digest.insert(item) {
                Ok(_) => kept.push(*item),
                Err(DigestFull) => prop_assert_eq!(&digest, &before),
            }
        }
        for item in &kept {
            prop_assert!(digest.contains(item));
        }
        let from_bytes = CacheDigest::from_bytes(&digest.to_bytes());
        prop_assert_eq!(&from_bytes, &digest);
        let header = digest.to_header();
        prop_assert_eq!(header.len(), CacheDigest::HEADER_LEN);
        prop_assert_eq!(CacheDigest::from_header(&header).unwrap(), digest);
    }

    #[test]
    fn any_256_bytes_are_a_digest(raw in prop::collection::vec(any::<u8>(), 256)) {
        let bytes: [u8; 256] = raw.try_into().unwrap();
        let digest = CacheDigest::from_bytes(&bytes);
        prop_assert_eq!(digest.to_bytes(), bytes);
    }
}
