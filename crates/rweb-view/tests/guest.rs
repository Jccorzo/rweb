//! The guest contract's records: the conformance vectors of every command, response, input and
//! log record and of a self-description section (`vectors/06-guest.json`, generated here and
//! checked from the file alone), and
//! property tests: arbitrary bytes never panic either decoder, and arbitrary outputs and inputs
//! round-trip.

use std::fmt::Write as _;
use std::num::NonZeroU32;
use std::path::PathBuf;

use proptest::prelude::*;
use rweb_view::guest::section::Description;
use rweb_view::guest::{
    CONTRACT, Command, Input, LogLine, Output, Request, Response, Start, decode_input, decode_logs,
    decode_output, encode_input, encode_log, log,
};
use rweb_view::vocab::Outcome;
use rweb_view::{BatchKind, Event, NodeId, encode_events};
use serde_json::Value as Json;

fn n(v: u32) -> NonZeroU32 {
    NonZeroU32::new(v).unwrap()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn q(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}

// ---- the vectors ----------------------------------------------------------------------------

fn commands() -> Vec<Command> {
    vec![
        Command::Call {
            name: "orders::load_order".into(),
            schema: 0x1122_3344_5566_7788,
            body: vec![0x07],
        },
        Command::OriginGet {
            path: "/api/orders?open=1".into(),
        },
        Command::StoreGet {
            key: "draft".into(),
        },
        Command::StoreSet {
            key: "draft".into(),
            value: "hello".into(),
        },
        Command::StoreRemove {
            key: "draft".into(),
        },
        Command::Navigate {
            target: "/orders/2".into(),
        },
        Command::ClipboardRead,
        Command::ClipboardWrite {
            text: "copied".into(),
        },
        Command::PickFile,
        Command::CrossOriginGet {
            url: "https://api.example.com/rates".into(),
        },
        Command::StartTimer {
            after_ms: 1500,
            repeats: true,
        },
        Command::StopTimer { timer: n(11) },
        Command::Unknown {
            tag: 301,
            payload: vec![0xab],
        },
    ]
}

fn command_json(c: &Command) -> String {
    let mut fields = vec![format!("\"command\": {}", q(&c.name()))];
    match c {
        Command::Call { name, schema, body } => {
            fields.push(format!("\"name\": {}", q(name)));
            fields.push(format!("\"schema\": \"{schema:016x}\""));
            fields.push(format!("\"body\": \"{}\"", hex(body)));
        }
        Command::OriginGet { path } => fields.push(format!("\"path\": {}", q(path))),
        Command::StoreGet { key } | Command::StoreRemove { key } => {
            fields.push(format!("\"key\": {}", q(key)));
        }
        Command::StoreSet { key, value } => {
            fields.push(format!("\"key\": {}", q(key)));
            fields.push(format!("\"value\": {}", q(value)));
        }
        Command::Navigate { target } => fields.push(format!("\"target\": {}", q(target))),
        Command::ClipboardWrite { text } => fields.push(format!("\"text\": {}", q(text))),
        Command::CrossOriginGet { url } => fields.push(format!("\"url\": {}", q(url))),
        Command::ClipboardRead | Command::PickFile => {}
        Command::StartTimer { after_ms, repeats } => {
            fields.push(format!("\"after_ms\": {after_ms}, \"repeats\": {repeats}"));
        }
        Command::StopTimer { timer } => fields.push(format!("\"timer\": {timer}")),
        Command::Unknown { payload, .. } => {
            fields.push(format!("\"payload\": \"{}\"", hex(payload)));
        }
    }
    fields.join(", ")
}

fn command_from_json(v: &Json) -> Command {
    let s = |k: &str| {
        v[k].as_str()
            .unwrap_or_else(|| panic!("`{k}` in {v}"))
            .to_owned()
    };
    match s("command").as_str() {
        "call" => Command::Call {
            name: s("name"),
            schema: u64::from_str_radix(&s("schema"), 16).unwrap(),
            body: unhex(&s("body")),
        },
        "origin_get" => Command::OriginGet { path: s("path") },
        "store_get" => Command::StoreGet { key: s("key") },
        "store_set" => Command::StoreSet {
            key: s("key"),
            value: s("value"),
        },
        "store_remove" => Command::StoreRemove { key: s("key") },
        "navigate" => Command::Navigate {
            target: s("target"),
        },
        "clipboard_read" => Command::ClipboardRead,
        "clipboard_write" => Command::ClipboardWrite { text: s("text") },
        "pick_file" => Command::PickFile,
        "cross_origin_get" => Command::CrossOriginGet { url: s("url") },
        "start_timer" => Command::StartTimer {
            after_ms: v["after_ms"].as_u64().unwrap().try_into().unwrap(),
            repeats: v["repeats"].as_bool().unwrap(),
        },
        "stop_timer" => Command::StopTimer {
            timer: n(v["timer"].as_u64().unwrap().try_into().unwrap()),
        },
        other => Command::Unknown {
            tag: other.strip_prefix('?').unwrap().parse().unwrap(),
            payload: unhex(&s("payload")),
        },
    }
}

fn responses() -> Vec<(&'static str, Response)> {
    vec![
        (
            "a call's result",
            Response::new(n(1), Outcome::Ok, vec![0x00, 0x07]),
        ),
        (
            "a stored value",
            Response::new(n(3), Outcome::Ok, b"\x01hello".to_vec()),
        ),
        (
            "an absent key",
            Response::new(n(4), Outcome::Ok, vec![0x00]),
        ),
        (
            "a failure",
            Response::message(n(2), Outcome::Error, "the server answered 500"),
        ),
        (
            "a refusal",
            Response::message(
                n(7),
                Outcome::Refused,
                "the `ClipboardRead` capability was not granted",
            ),
        ),
        (
            "an unsupported command",
            Response::new(n(13), Outcome::Unsupported, Vec::new()),
        ),
        (
            "a stale call",
            Response::new(
                n(1),
                Outcome::Stale,
                0x8877_6655_4433_2211u64.to_le_bytes().to_vec(),
            ),
        ),
        (
            "an error status",
            Response::status(n(1), 404, "there is no order 99"),
        ),
    ]
}

fn inputs() -> Vec<(&'static str, Input)> {
    vec![
        (
            "start",
            Input::Start(Start {
                contract: CONTRACT,
                level: Some(rweb_view::vocab::LEVEL),
                origin: Some("https://example.com".into()),
                route: Some("/orders/{id}/actions".into()),
                path: Some("/orders/7/actions".into()),
                params: Some(vec![("id".into(), "7".into())]),
                grants: Some(vec![0, 2]),
                input: Some(vec![0x00, 0x00]),
            }),
        ),
        (
            "start with only the contract level and a route",
            Input::Start(Start {
                contract: CONTRACT,
                route: Some("/".into()),
                ..Start::default()
            }),
        ),
        (
            "a click",
            Input::Events(encode_events(&[Event::Click {
                node: NodeId::new(4).unwrap(),
            }])),
        ),
        ("resync", Input::Resync),
        ("an unknown skippable record", Input::Unknown { tag: 9 }),
    ]
}

fn logs() -> Vec<(&'static str, u32, &'static str)> {
    vec![
        ("a line", log::OUT, "loaded order 7"),
        ("an error line", log::ERR, "no such order"),
        ("a panic's message", log::PANIC, "index out of bounds"),
    ]
}

fn description() -> Description {
    Description {
        contract: CONTRACT,
        level: Some(rweb_view::vocab::LEVEL),
        routes: vec!["/orders/{id}/actions".into(), "/".into()],
        build: None,
    }
}

/// The same self-description with a build identity: the 32 bytes 0, 1, ..., 31.
fn built_description() -> Description {
    Description {
        build: Some((0..32).collect()),
        ..description()
    }
}

fn generate() -> String {
    let mut out = String::new();
    out.push_str("{\n  \"about\": \"The guest contract (docs/GUEST.md): each command as a request record (number, command tag, payload) inside a guest's output, each kind of response record and each input record a host sends, with their bytes. A request numbered 1, 2, ... in order; the last command is one this reader does not know (skippable: a host answers it as unsupported). Every `bytes`, `body` and `payload` is bytes in hex; a call's `schema` is the hash as a 16-digit hexadecimal number, which its bytes hold little-endian.\",\n");
    out.push_str("  \"requests\": [\n");
    let commands = commands();
    for (i, c) in commands.iter().enumerate() {
        let r = Request {
            number: n(i as u32 + 1),
            command: c.clone(),
        };
        let bytes = Output {
            batch: None,
            requests: vec![r],
        }
        .encode();
        let comma = if i + 1 < commands.len() { "," } else { "" };
        writeln!(
            out,
            "    {{ \"number\": {}, {}, \"bytes\": \"{}\" }}{comma}",
            i + 1,
            command_json(c),
            hex(&bytes)
        )
        .unwrap();
    }
    out.push_str("  ],\n  \"responses\": [\n");
    let responses = responses();
    for (i, (name, r)) in responses.iter().enumerate() {
        let comma = if i + 1 < responses.len() { "," } else { "" };
        writeln!(
            out,
            "    {{ \"name\": {}, \"request\": {}, \"outcome\": {}, \"body\": \"{}\", \"bytes\": \"{}\" }}{comma}",
            q(name),
            r.request,
            q(r.known_outcome().unwrap().name()),
            hex(&r.body),
            hex(&encode_input(&[Input::Response(r.clone())]))
        )
        .unwrap();
    }
    out.push_str("  ],\n  \"inputs\": [\n");
    let inputs = inputs();
    for (i, (name, input)) in inputs.iter().enumerate() {
        let comma = if i + 1 < inputs.len() { "," } else { "" };
        writeln!(
            out,
            "    {{ \"name\": {}, \"bytes\": \"{}\" }}{comma}",
            q(name),
            hex(&encode_input(std::slice::from_ref(input)))
        )
        .unwrap();
    }
    out.push_str("  ],\n  \"output\": {\n");
    let output = Output {
        batch: Some((BatchKind::Snapshot, vec![0x02, 0x03, 0x01, 0x02, 0x00])),
        requests: vec![Request {
            number: n(5),
            command: Command::Navigate {
                target: "/orders".into(),
            },
        }],
    };
    writeln!(
        out,
        "    \"about\": \"A whole output: a snapshot record whose batch is `create 1 text` (only the framing: a reader would refuse that batch, its node being in no tree), then a request numbered 5 to navigate to /orders.\",\n    \"bytes\": \"{}\"\n  }},",
        hex(&output.encode())
    )
    .unwrap();
    out.push_str("  \"logs\": [\n");
    let logs = logs();
    for (i, (name, kind, text)) in logs.iter().enumerate() {
        let comma = if i + 1 < logs.len() { "," } else { "" };
        let mut bytes = Vec::new();
        encode_log(&mut bytes, *kind, text);
        writeln!(
            out,
            "    {{ \"name\": {}, \"kind\": {kind}, \"text\": {}, \"bytes\": \"{}\" }}{comma}",
            q(name),
            q(text),
            hex(&bytes)
        )
        .unwrap();
    }
    let d = description();
    writeln!(
        out,
        "  ],\n  \"section\": {{\n    \"about\": \"The payload of a module's `rweb.guest` custom section: contract level {}, vocabulary level {}, two routes.\",\n    \"routes\": [{}],\n    \"bytes\": \"{}\"\n  }},",
        d.contract,
        d.level.unwrap_or_default(),
        d.routes.iter().map(|r| q(r)).collect::<Vec<_>>().join(", "),
        hex(&d.encode())
    )
    .unwrap();
    let b = built_description();
    writeln!(
        out,
        "  \"built_section\": {{\n    \"about\": \"The same payload with the optional build field last: the identity of the app build the module belongs to, here the 32 bytes 0 to 31.\",\n    \"routes\": [{}],\n    \"build\": \"{}\",\n    \"bytes\": \"{}\"\n  }}\n}}",
        b.routes.iter().map(|r| q(r)).collect::<Vec<_>>().join(", "),
        hex(b.build.as_deref().unwrap_or_default()),
        hex(&b.encode())
    )
    .unwrap();
    out
}

fn path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vectors/06-guest.json")
}

#[test]
fn the_guest_vectors_are_current() {
    let generated = generate();
    if std::env::var_os("RWEB_VIEW_BLESS").is_some() {
        std::fs::write(path(), &generated).unwrap();
        return;
    }
    let current = std::fs::read_to_string(path()).unwrap_or_default();
    assert!(
        current == generated,
        "vectors/06-guest.json is stale: run `RWEB_VIEW_BLESS=1 cargo test -p rweb-view --test guest`"
    );
}

#[test]
fn the_guest_vectors_decode_from_the_file_alone() {
    let v: Json = serde_json::from_str(&std::fs::read_to_string(path()).unwrap()).unwrap();
    let requests = v["requests"].as_array().unwrap();
    for r in requests {
        let bytes = unhex(r["bytes"].as_str().unwrap());
        let expected = Request {
            number: n(u32::try_from(r["number"].as_u64().unwrap()).unwrap()),
            command: command_from_json(r),
        };
        let out = decode_output(&bytes, 1).unwrap();
        assert_eq!(out.requests, std::slice::from_ref(&expected), "{r}");
        assert_eq!(
            Output {
                batch: None,
                requests: vec![expected]
            }
            .encode(),
            bytes,
            "{r}"
        );
    }
    assert_eq!(requests.len(), 13);
    for r in v["responses"].as_array().unwrap() {
        let bytes = unhex(r["bytes"].as_str().unwrap());
        let outcome = Outcome::from_name(r["outcome"].as_str().unwrap()).unwrap();
        let expected = Response::new(
            n(u32::try_from(r["request"].as_u64().unwrap()).unwrap()),
            outcome,
            unhex(r["body"].as_str().unwrap()),
        );
        assert_eq!(
            decode_input(&bytes).unwrap(),
            [Input::Response(expected)],
            "{r}"
        );
    }
    for (r, (_, expected)) in v["inputs"].as_array().unwrap().iter().zip(inputs()) {
        let bytes = unhex(r["bytes"].as_str().unwrap());
        assert_eq!(decode_input(&bytes).unwrap(), [expected], "{r}");
    }
    let out = decode_output(&unhex(v["output"]["bytes"].as_str().unwrap()), 1).unwrap();
    assert_eq!(out.batch.map(|b| b.0), Some(BatchKind::Snapshot));
    for l in v["logs"].as_array().unwrap() {
        let bytes = unhex(l["bytes"].as_str().unwrap());
        let expected = LogLine {
            kind: u32::try_from(l["kind"].as_u64().unwrap()).unwrap(),
            text: l["text"].as_str().unwrap().to_owned(),
            cut: false,
        };
        assert_eq!(decode_logs(&bytes).lines, [expected], "{l}");
        // Skippable: an output reader that does not show logs takes the rest unchanged.
        assert_eq!(decode_output(&bytes, 0).unwrap(), Output::default(), "{l}");
    }
    let section = unhex(v["section"]["bytes"].as_str().unwrap());
    let d = Description::decode(&section).unwrap();
    let routes: Vec<&str> = v["section"]["routes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r.as_str().unwrap())
        .collect();
    assert_eq!(d.routes, routes);
    assert_eq!(d.contract, CONTRACT);
    assert_eq!(d.build, None);
    let built = unhex(v["built_section"]["bytes"].as_str().unwrap());
    let b = Description::decode(&built).unwrap();
    assert_eq!(b.routes, routes);
    assert_eq!(
        b.build,
        Some(unhex(v["built_section"]["build"].as_str().unwrap()))
    );
    // The field is appended: the payload without it is the plain section's.
    assert_eq!(built[..section.len()], section[..]);
}

#[test]
fn log_lines_are_bounded_and_kept_up_to_a_malformed_record() {
    let mut bytes = Vec::new();
    for i in 0..log::MAX_LINES + 3 {
        encode_log(&mut bytes, log::OUT, &format!("line {i}"));
    }
    let logs = decode_logs(&bytes);
    assert_eq!(logs.lines.len(), log::MAX_LINES);
    assert_eq!(logs.dropped, 3);

    let mut long = Vec::new();
    let text = "é".repeat(log::MAX_LINE_BYTES);
    encode_log(&mut long, log::ERR, &text);
    let line = &decode_logs(&long).lines[0];
    assert!(line.cut);
    assert!(line.text.len() <= log::MAX_LINE_BYTES);
    assert!(line.text.starts_with("éé"));

    // A panic message, then a record cut short (the guest trapped while writing): the line
    // before it is still read.
    let mut trapped = Vec::new();
    encode_log(&mut trapped, log::PANIC, "boom");
    trapped.extend_from_slice(&[0x02, 0x7f, 0x01]);
    assert_eq!(decode_logs(&trapped).lines[0].text, "boom");
}

// ---- properties -----------------------------------------------------------------------------

fn text() -> impl Strategy<Value = String> {
    "[a-z/é?=]{0,12}"
}

fn command() -> impl Strategy<Value = Command> {
    prop_oneof![
        (
            text(),
            any::<u64>(),
            proptest::collection::vec(any::<u8>(), 0..8)
        )
            .prop_map(|(name, schema, body)| Command::Call { name, schema, body }),
        text().prop_map(|path| Command::OriginGet { path }),
        text().prop_map(|key| Command::StoreGet { key }),
        (text(), text()).prop_map(|(key, value)| Command::StoreSet { key, value }),
        text().prop_map(|key| Command::StoreRemove { key }),
        text().prop_map(|target| Command::Navigate { target }),
        Just(Command::ClipboardRead),
        text().prop_map(|text| Command::ClipboardWrite { text }),
        Just(Command::PickFile),
        text().prop_map(|url| Command::CrossOriginGet { url }),
        (any::<u32>(), any::<bool>())
            .prop_map(|(after_ms, repeats)| Command::StartTimer { after_ms, repeats }),
        (1u32..).prop_map(|timer| Command::StopTimer { timer: n(timer) }),
        (0u32..1000, proptest::collection::vec(any::<u8>(), 0..8)).prop_map(|(t, payload)| {
            Command::Unknown {
                tag: 2 * t + 1001,
                payload,
            }
        }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..256)) {
        let _ = decode_output(&bytes, 16);
        let _ = decode_input(&bytes);
        let _ = decode_logs(&bytes);
        let _ = Description::decode(&bytes);
        let _ = rweb_view::guest::section::find(&bytes);
        let mut module = b"\0asm\x01\0\0\0".to_vec();
        module.extend_from_slice(&bytes);
        let _ = rweb_view::guest::section::find(&module);
    }

    #[test]
    fn outputs_round_trip(
        batch in proptest::option::of((any::<bool>(), proptest::collection::vec(any::<u8>(), 0..16))),
        commands in proptest::collection::vec(command(), 0..8),
    ) {
        let out = Output {
            batch: batch.map(|(s, b)| (if s { BatchKind::Snapshot } else { BatchKind::Patch }, b)),
            requests: commands
                .into_iter()
                .enumerate()
                .map(|(i, command)| Request { number: n(i as u32 * 300 + 1), command })
                .collect(),
        };
        prop_assert_eq!(decode_output(&out.encode(), 8).unwrap(), out);
    }

    #[test]
    fn starts_round_trip(
        level in proptest::option::of(any::<u32>()),
        origin in proptest::option::of(text()),
        route in proptest::option::of(text()),
        path in proptest::option::of(text()),
        params in proptest::option::of(proptest::collection::vec((text(), text()), 0..4)),
        grants in proptest::option::of(proptest::collection::vec(any::<u32>(), 0..4)),
        input in proptest::option::of(proptest::collection::vec(any::<u8>(), 0..16)),
    ) {
        let s = Input::Start(Start { contract: CONTRACT, level, origin, route, path, params, grants, input });
        prop_assert_eq!(decode_input(&encode_input(std::slice::from_ref(&s))).unwrap(), [s]);
    }

    #[test]
    fn responses_round_trip(
        request in 1u32..,
        outcome in 0u32..12,
        body in proptest::collection::vec(any::<u8>(), 0..16),
    ) {
        let r = Input::Response(Response { request: n(request), outcome, body });
        prop_assert_eq!(decode_input(&encode_input(std::slice::from_ref(&r))).unwrap(), [r]);
    }
}
