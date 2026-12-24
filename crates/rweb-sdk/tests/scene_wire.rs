//! The written form of a scene (`rweb::scene::wire`, `docs/SCENE.md`): the vectors every language
//! shares, both ways; what is written is read back; a reader takes any bytes without a panic, and what
//! it takes can be written.
//!
//! The vectors in `crates/rweb-protocol/vectors/scene.json` are made from the scenes and the bytes
//! below. After a change on purpose, write them again with
//!
//! ```text
//! RWEB_SCENE_BLESS=1 cargo test -p rweb-sdk --test scene_wire
//! ```

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::PathBuf;

use proptest::prelude::*;
use rweb::scene::wire::{self, SceneErrorKind, ScenePart, decode, encode};
use rweb::scene::{
    Camera3d, Color, Light3d, Model3d, OrbitControls, Projection, Scene3dDesc, ShaderCanvas,
    Transform3d,
};
use serde_json::Value;

// ---- bytes by hand --------------------------------------------------------------------------

fn integer(mut n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let more = n > 0x7f;
        out.push((n & 0x7f) as u8 | if more { 0x80 } else { 0 });
        n >>= 7;
        if !more {
            return out;
        }
    }
}

/// A record, or a field.
fn item(tag: usize, payload: &[u8]) -> Vec<u8> {
    [&integer(tag), &integer(payload.len()), payload].concat()
}

fn floats(numbers: &[f32]) -> Vec<u8> {
    numbers.iter().flat_map(|n| n.to_le_bytes()).collect()
}

fn field(tag: usize, numbers: &[f32]) -> Vec<u8> {
    item(tag, &floats(numbers))
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// The version and a camera with these fields after its `fov_y`, whose first is at byte 9.
fn camera(fields: &[u8]) -> Vec<u8> {
    cat(&[&[1], &item(2, &cat(&[&field(2, &[45.0]), fields]))])
}

/// The version, the shortest camera, and records whose first is at byte 9.
fn after_camera(records: &[u8]) -> Vec<u8> {
    cat(&[&camera(&[]), records])
}

/// A light of a kind, whose next field is at byte 14.
fn light(kind: u8, fields: &[u8]) -> Vec<u8> {
    after_camera(&item(4, &cat(&[&[2, 1, kind], fields])))
}

/// A model with an id of one byte, whose next field is at byte 14.
fn model(fields: &[u8]) -> Vec<u8> {
    after_camera(&item(6, &cat(&[&[2, 1, b'm'], fields])))
}

/// A model with an address of two bytes, whose next field is at byte 18.
fn placed(fields: &[u8]) -> Vec<u8> {
    model(&cat(&[&item(4, b"/m"), fields]))
}

fn at(src: &str) -> Vec<u8> {
    model(&item(4, src.as_bytes()))
}

/// A shader canvas, whose first field is at byte 11.
fn shader(fields: &[u8]) -> Vec<u8> {
    after_camera(&item(10, fields))
}

/// A record of `fields` and of one more, whose `n` bytes are yet to come.
fn open(record: usize, fields: &[u8], tag: usize, n: usize) -> Vec<u8> {
    let fields = cat(&[fields, &integer(tag), &integer(n)]);
    cat(&[&integer(record), &integer(fields.len() + n), &fields])
}

// ---- the scenes -----------------------------------------------------------------------------

fn plain() -> Scene3dDesc {
    Scene3dDesc::new(Camera3d::perspective(45.0))
}

/// A spot light with the angles of its cone.
fn spot(position: [f32; 3], direction: [f32; 3], inner: f32, outer: f32) -> Light3d {
    Light3d::Spot {
        position,
        direction,
        color: Color::WHITE,
        intensity: 40.0,
        range: 0.0,
        inner_degrees: inner,
        outer_degrees: outer,
    }
}

/// Scenes and their one encoding: `scenes` in the file.
fn scenes() -> Vec<(&'static str, Scene3dDesc)> {
    let cone = |inner, outer| spot([0.0, 4.0, 0.0], [0.0, -1.0, 0.0], inner, outer);
    let crate_at = |n: u8, x, scale| {
        Model3d::new(format!("crate-{n}"), "/models/crate.glb")
            .translation([x, 0.5, 0.0])
            .scale(scale)
            .pickable(true)
    };
    vec![
        ("a camera and nothing else", plain()),
        (
            "every field of a camera",
            Scene3dDesc::new(Camera3d {
                projection: Projection::Perspective {
                    fov_y_degrees: 60.0,
                    near: 0.25,
                    far: 50.0,
                },
                eye: [1.0, 2.0, 3.0],
                target: [0.0, 0.5, 0.0],
                up: [0.0, 0.0, 1.0],
                orbit: Some(OrbitControls {
                    min_distance: 0.0,
                    max_distance: 12.5,
                    pan: false,
                    auto_rotate_degrees_per_second: -8.0,
                }),
            }),
        ),
        (
            "a camera without perspective, with the usual orbit",
            Scene3dDesc::new(
                Camera3d::orthographic(10.0)
                    .eye([0.0, 0.0, -5.0])
                    .orbit(OrbitControls::default()),
            ),
        ),
        (
            "a camera that looks along its up",
            Scene3dDesc::new(Camera3d::perspective(45.0).eye([0.0, 9.0, 0.0])),
        ),
        (
            "every kind of light",
            plain()
                .light(Light3d::ambient(Color::WHITE, 0.3))
                .light(Light3d::directional(
                    [-0.4, -1.0, -0.6],
                    Color::rgb(1.0, 0.95, 0.9),
                    3.0,
                ))
                .light(Light3d::point([1.0, 2.0, 3.0], Color::WHITE, 100.0))
                .light(Light3d::Point {
                    position: [0.0; 3],
                    color: Color::rgba(1.0, 0.5, 0.0, 0.5),
                    intensity: 0.0,
                    range: 7.5,
                })
                .light(cone(20.0, 30.0))
                .light(cone(0.0, 90.0))
                .light(Light3d::Spot {
                    position: [0.0, 2.0, 0.0],
                    direction: [1.0, 0.0, 0.0],
                    color: Color::WHITE,
                    intensity: 5.0,
                    range: 20.0,
                    inner_degrees: 15.0,
                    outer_degrees: 25.0,
                }),
        ),
        (
            "models placed, turned and sized",
            plain()
                .model(Model3d::new("floor", "/models/floor.glb"))
                .model(
                    Model3d::new("", "/m\u{e9}n\u{fa}/a.glb?v=2#lid")
                        .translation([-1.0, 0.0, 2.5])
                        .rotation([0.0, 0.70710677, 0.0, 0.70710677])
                        .scale(2.0)
                        .pickable(true),
                )
                .model(Model3d {
                    transform: Transform3d {
                        scale: [1.0, -2.0, 0.0],
                        ..Transform3d::default()
                    },
                    cast_shadows: false,
                    ..Model3d::new("floor", "/")
                }),
        ),
        (
            "an id that starts with U+FEFF, which is a character like any other",
            plain().model(Model3d::new("\u{feff}a", "/m.glb")),
        ),
        (
            "a background and a shader canvas",
            plain()
                .background(Color::rgba(0.05, 0.05, 0.08, 0.0))
                .shader(ShaderCanvas::new("// \u{1f343}\n").param(1, [0.0, 0.5, 0.0, 0.0])),
        ),
        (
            "an opaque background and a shader without parameters",
            plain()
                .background(Color::BLACK)
                .shader(ShaderCanvas::new("")),
        ),
        (
            "a showroom",
            Scene3dDesc::new(
                Camera3d::perspective(45.0)
                    .eye([0.0, 3.0, 8.0])
                    .target([0.0, 0.5, 0.0])
                    .orbit(OrbitControls {
                        min_distance: 3.0,
                        max_distance: 20.0,
                        pan: true,
                        auto_rotate_degrees_per_second: 8.0,
                    }),
            )
            .light(Light3d::ambient(Color::WHITE, 0.3))
            .light(Light3d::directional(
                [-0.4, -1.0, -0.6],
                Color::rgb(1.0, 0.95, 0.9),
                3.0,
            ))
            .model(Model3d::new("floor", "/models/floor.glb"))
            .model(crate_at(1, -1.6, 0.6))
            .model(crate_at(2, 0.0, 0.8))
            .model(crate_at(3, 1.6, 1.0))
            .shader(
                ShaderCanvas::new(
                    "@fragment\nfn main() -> @location(0) vec4f {\n    return u.params[0];\n}\n",
                )
                .param(0, [0.05, 0.07, 0.12, 1.0])
                .param(1, [0.35, 0.45, 0.6, 1.0]),
            ),
        ),
    ]
}

/// Bytes that are a scene though a writer writes others for it: `read` in the file.
fn read() -> Vec<(&'static str, Vec<u8>, Scene3dDesc)> {
    let lit = plain().light(Light3d::point([0.0; 3], Color::WHITE, 1.0));
    vec![
        (
            "a camera that says what it would be without saying",
            camera(&cat(&[
                &field(6, &[0.1, 1000.0]),
                &field(8, &[0.0, 0.0, 5.0]),
                &field(10, &[0.0; 3]),
                &field(12, &[0.0, 1.0, 0.0]),
            ])),
            plain(),
        ),
        (
            "a light that says its color and its range",
            light(
                3,
                &cat(&[
                    &field(4, &[1.0; 4]),
                    &field(6, &[1.0]),
                    &field(8, &[0.0; 3]),
                    &field(12, &[20.0]),
                ]),
            ),
            lit,
        ),
        (
            "a spot light that says its range",
            light(
                4,
                &cat(&[
                    &field(6, &[40.0]),
                    &field(8, &[0.0; 3]),
                    &field(10, &[0.0, -1.0, 0.0]),
                    &field(12, &[20.0]),
                    &field(14, &[20.0, 30.0]),
                ]),
            ),
            plain().light(Light3d::Spot {
                position: [0.0; 3],
                direction: [0.0, -1.0, 0.0],
                color: Color::WHITE,
                intensity: 40.0,
                range: 20.0,
                inner_degrees: 20.0,
                outer_degrees: 30.0,
            }),
        ),
        (
            "a model that says all of its place",
            placed(&cat(&[
                &field(6, &[0.0; 3]),
                &field(8, &[0.0, 0.0, 0.0, 1.0]),
                &field(10, &[1.0; 3]),
                &item(12, &[0]),
                &item(14, &[1]),
            ])),
            plain().model(Model3d::new("m", "/m")),
        ),
        (
            "an opaque background with its alpha, and parameters that are zero",
            after_camera(&cat(&[
                &field(8, &[0.0, 0.0, 0.0, 1.0]),
                &item(10, &cat(&[&item(2, b"//"), &field(4, &[0.0; 16])])),
            ])),
            plain()
                .background(Color::BLACK)
                .shader(ShaderCanvas::new("//")),
        ),
        (
            "records and fields of a later writer that may be skipped",
            cat(&[
                &[1],
                &item(1, b""),
                &item(2, &cat(&[&field(2, &[45.0]), &item(3, b"new")])),
                &item(
                    4,
                    &cat(&[
                        &[2, 1, 1],
                        &item(3, b"new"),
                        &field(6, &[1.0]),
                        &item(17, b""),
                    ]),
                ),
                &item(5, &[0xff]),
                &item(5, b"again"),
                &item(
                    6,
                    &cat(&[
                        &item(1, &[]),
                        &item(2, b"m"),
                        &item(4, b"/m"),
                        &item(15, &[0x20; 32]),
                    ]),
                ),
                &item(
                    10,
                    &cat(&[&item(1, b"new"), &item(2, b"//"), &item(5, b"")]),
                ),
                &item(1001, b"last"),
            ]),
            plain()
                .light(Light3d::ambient(Color::WHITE, 1.0))
                .model(Model3d::new("m", "/m"))
                .shader(ShaderCanvas::new("//")),
        ),
    ]
}

/// What follows the bytes of a row, and how many times.
type Repeat = Option<(Vec<u8>, usize)>;

/// Bytes that are as much as a limit allows: `taken` in the file.
fn taken() -> Vec<(&'static str, Vec<u8>, Repeat)> {
    let ambient = item(4, &cat(&[&[2, 1, 1], &field(6, &[1.0])]));
    let small = item(6, &cat(&[&item(2, b""), &item(4, b"/")]));
    let address = open(6, &item(2, b"m"), 4, wire::MAX_ADDRESS_BYTES);
    vec![
        ("the most lights", camera(&[]), Some((ambient, 64))),
        ("the most models", camera(&[]), Some((small, 1024))),
        (
            "the longest id",
            after_camera(&item(6, &cat(&[&item(2, &[b'a'; 1024]), &item(4, b"/m")]))),
            None,
        ),
        (
            "the longest address",
            after_camera(&cat(&[&address, b"/"])),
            Some((b"a".to_vec(), 8191)),
        ),
        (
            "the longest shader",
            after_camera(&open(10, &[], 2, wire::MAX_SHADER_BYTES)),
            Some((b" ".to_vec(), 65536)),
        ),
        (
            "the most bytes",
            after_camera(&item(11, &[0; 5])),
            Some((item(11, &[0; 1017]), 1028)),
        ),
    ]
}

/// Bytes that are no scene, with the offset and the name of the error: `refused` in the file.
type Refused = (&'static str, Vec<u8>, Repeat, usize, &'static str);

#[rustfmt::skip] // a table: one row a line
fn refused() -> Vec<Refused> {
    const NAN: f32 = f32::NAN;
    const INF: f32 = f32::INFINITY;
    let ambient = item(4, &cat(&[&[2, 1, 1], &field(6, &[1.0])]));
    let small = item(6, &cat(&[&item(2, b""), &item(4, b"/")]));
    let ground = field(8, &[0.0; 3]);
    let one = |name, bytes, offset, code| (name, bytes, None, offset, code);
    let many = |name, bytes, again: &[u8], times, offset, code| {
        (name, bytes, Some((again.to_vec(), times)), offset, code)
    };
    vec![
        // The bytes.
        one("nothing", vec![], 0, "unexpected_end"),
        one("version 0", vec![0], 0, "unsupported_version"),
        one("a later version", cat(&[&[2], &camera(&[])[1..]]), 0, "unsupported_version"),
        one("a version cut", vec![0x81], 1, "unexpected_end"),
        one("a version in two bytes", vec![0x81, 0], 0, "overlong_integer"),
        one("a version past 32 bits", vec![0xff, 0xff, 0xff, 0xff, 0x1f], 0, "integer_too_large"),
        one("a version of six bytes", vec![0x80, 0x80, 0x80, 0x80, 0x80, 1], 0, "integer_too_large"),
        one("a tag in three bytes", vec![1, 0x82, 0x80, 0], 1, "overlong_integer"),
        one("a record without a length", vec![1, 2], 2, "unexpected_end"),
        one("a length in two bytes", vec![1, 2, 0x80, 0], 2, "overlong_integer"),
        one("a record longer than the bytes", vec![1, 2, 7, 2, 4, 0, 0, 0x34, 0x42], 2, "length_past_end"),
        one("a record of 4 GiB", vec![1, 2, 0xff, 0xff, 0xff, 0xff, 0x0f], 2, "length_past_end"),
        one(
            "a field longer than its record",
            cat(&[&[1, 2, 6, 2, 5, 0, 0, 0x34, 0x42], &ambient]),
            4,
            "length_past_end",
        ),
        one("a field cut in its tag", vec![1, 2, 1, 0x82], 4, "unexpected_end"),
        one("a byte after the last record", after_camera(&[0]), 10, "unexpected_end"),
        one("zeros after the last record", after_camera(&[0, 0]), 9, "records_out_of_order"),
        one("a record 0", vec![1, 0, 0], 1, "unknown_record"),
        one("a record that must be understood", after_camera(&item(12, b"")), 9, "unknown_record"),
        one(
            "a light before the camera",
            cat(&[&[1], &ambient, &camera(&[])[1..]]),
            12,
            "records_out_of_order",
        ),
        one(
            "a model after the background",
            after_camera(&cat(&[&ground, &small])),
            23,
            "records_out_of_order",
        ),
        one("a record that may be skipped, after a later one", after_camera(&item(1, b"")), 9, "records_out_of_order"),
        one("two cameras", after_camera(&camera(&[])[1..]), 9, "duplicate_record"),
        one("two backgrounds", after_camera(&cat(&[&ground, &ground])), 23, "duplicate_record"),
        one(
            "two shader canvases",
            after_camera(&cat(&[&item(10, &item(2, b"")), &item(10, &item(2, b""))])),
            13,
            "duplicate_record",
        ),
        one("a field of a camera that must be understood", camera(&item(16, b"")), 9, "unknown_field"),
        one("a field of a light that must be understood", light(1, &item(16, b"")), 14, "unknown_field"),
        one("a field of a model that must be understood", model(&item(16, b"")), 14, "unknown_field"),
        one("a field of a shader that must be understood", shader(&item(6, b"")), 11, "unknown_field"),
        one("a field 0", vec![1, 2, 2, 0, 0], 3, "unknown_field"),
        one("a field twice", camera(&field(2, &[45.0])), 9, "fields_out_of_order"),
        one(
            "a field twice, longer than its record",
            vec![1, 2, 8, 2, 4, 0, 0, 0x34, 0x42, 2, 9],
            10,
            "length_past_end",
        ),
        one(
            "a field after a later one",
            camera(&cat(&[&field(10, &[0.0; 3]), &field(8, &[0.0, 0.0, 5.0])])),
            23,
            "fields_out_of_order",
        ),
        one(
            "a field to skip, twice",
            camera(&cat(&[&item(9, b""), &item(9, b"")])),
            11,
            "fields_out_of_order",
        ),
        // The shape of a value.
        one("an angle of three bytes", vec![1, 2, 5, 2, 3, 0, 0, 0x34], 5, "bad_value"),
        one("an angle that is two numbers", vec![1, 2, 10, 2, 8, 0, 0, 0x34, 0x42, 0, 0, 0x34, 0x42], 5, "bad_value"),
        one("a clip of one number", camera(&field(6, &[1.0])), 11, "bad_value"),
        one("an eye of two numbers", camera(&field(8, &[1.0; 2])), 11, "bad_value"),
        one("an orbit without its flag", camera(&field(14, &[1.0, 2.0, 0.0])), 11, "bad_value"),
        one("an orbit of four numbers and a flag", camera(&item(14, &[&floats(&[1.0; 4])[..], &[1]].concat())), 11, "bad_value"),
        one(
            "an orbit whose flag is 2",
            camera(&item(14, &cat(&[&floats(&[1.0, 2.0, 0.0]), &[2]]))),
            23,
            "bad_value",
        ),
        one(
            "an orbit whose flag is 2 and that ends before it begins",
            camera(&item(14, &cat(&[&floats(&[2.0, 1.0, 0.0]), &[2]]))),
            23,
            "bad_value",
        ),
        one("a kind of light that is empty", after_camera(&item(4, &[2, 0])), 13, "unexpected_end"),
        one("a kind of light of two bytes", after_camera(&item(4, &[2, 2, 1, 1])), 13, "bad_value"),
        one("a color of two numbers", light(1, &field(4, &[1.0; 2])), 16, "bad_value"),
        one("a background of five numbers", after_camera(&field(8, &[1.0; 5])), 11, "bad_value"),
        one("a scale of two numbers", placed(&field(10, &[1.0; 2])), 20, "bad_value"),
        one("a rotation of three numbers", placed(&field(8, &[1.0; 3])), 20, "bad_value"),
        one("a flag that is 2", placed(&item(12, &[2])), 20, "bad_value"),
        one("a flag that is empty", placed(&item(12, &[])), 20, "bad_value"),
        one("a flag of two bytes", placed(&item(14, &[1, 0])), 20, "bad_value"),
        one("no parameters", shader(&cat(&[&item(2, b""), &item(4, b"")])), 15, "bad_value"),
        one("half a parameter", shader(&cat(&[&item(2, b""), &field(4, &[1.0; 6])])), 15, "bad_value"),
        one("five parameters", shader(&cat(&[&item(2, b""), &field(4, &[1.0; 20])])), 15, "bad_value"),
        one("an id that is not UTF-8", after_camera(&item(6, &item(2, &[0xff]))), 13, "invalid_utf8"),
        one("an address that is not UTF-8", model(&item(4, &[b'/', 0xc3])), 16, "invalid_utf8"),
        one("a source that is not UTF-8", shader(&item(2, &[0xed, 0xa0, 0x80])), 13, "invalid_utf8"),
        // Numbers.
        one("an angle that is no number", vec![1, 2, 6, 2, 4, 0, 0, 0xc0, 0x7f], 5, "not_finite"),
        one("an endless clip", camera(&field(6, &[0.1, INF])), 15, "not_finite"),
        one("an eye that is nowhere", camera(&field(8, &[0.0, NAN, 0.0])), 15, "not_finite"),
        one("a target that is nowhere", camera(&field(10, &[0.0, 0.0, -INF])), 19, "not_finite"),
        one("an up that is no number", camera(&field(12, &[NAN; 3])), 11, "not_finite"),
        one(
            "an orbit that turns endlessly fast",
            camera(&item(14, &cat(&[&floats(&[1.0, 2.0, INF]), &[1]]))),
            19,
            "not_finite",
        ),
        one(
            "an orbit that is no number and whose flag is 2",
            camera(&item(14, &cat(&[&floats(&[f32::NAN, 1.0, 0.0]), &[2]]))),
            11,
            "not_finite",
        ),
        one("a color that is no number", light(1, &field(4, &[1.0, 1.0, NAN])), 24, "not_finite"),
        one("an endless intensity", light(1, &field(6, &[INF])), 16, "not_finite"),
        one(
            "a light that is nowhere",
            light(3, &cat(&[&field(6, &[1.0]), &field(8, &[NAN, 0.0, 0.0])])),
            22,
            "not_finite",
        ),
        one("a direction that is endless", light(2, &field(10, &[0.0, -INF, 0.0])), 20, "not_finite"),
        one("an endless range", light(3, &field(12, &[INF])), 16, "not_finite"),
        one("a cone that is no number", light(4, &field(14, &[NAN, 30.0])), 16, "not_finite"),
        one("a model that is nowhere", placed(&field(6, &[0.0, 0.0, INF])), 28, "not_finite"),
        one("a rotation that is no number", placed(&field(8, &[0.0, 0.0, 0.0, NAN])), 32, "not_finite"),
        one("an endless scale", placed(&field(10, &[INF])), 20, "not_finite"),
        one("a background that is no number", after_camera(&field(8, &[NAN; 4])), 11, "not_finite"),
        one(
            "a second parameter that is endless",
            shader(&cat(&[&item(2, b""), &field(4, &[0.0, 0.0, 0.0, 0.0, 1.0, INF, 0.0, 0.0])])),
            35,
            "not_finite",
        ),
        one("a zero below zero in an eye", camera(&field(8, &[1.0, -0.0, 0.0])), 15, "negative_zero"),
        one("a zero below zero in a light", light(1, &field(6, &[-0.0])), 16, "negative_zero"),
        one("a zero below zero in a model", placed(&field(6, &[-0.0; 3])), 20, "negative_zero"),
        // Limits.
        many("one light too many", camera(&[]), &ambient, 65, 9 + 64 * 11, "too_many_lights"),
        one(
            "a light too many, without a kind",
            cat(&[&camera(&[]), &ambient.repeat(64), &item(4, b"")]),
            9 + 64 * 11,
            "too_many_lights",
        ),
        many("one model too many", camera(&[]), &small, 1025, 9 + 1024 * 7, "too_many_models"),
        many(
            "an id one byte too long",
            after_camera(&[6, 0x84, 8, 2, 0x81, 8]),
            b"a",
            1025,
            15,
            "too_long",
        ),
        many(
            "an id one byte too long, though not in characters",
            after_camera(&[6, 0x84, 8, 2, 0x81, 8, b'a']),
            "\u{e9}".as_bytes(),
            512,
            15,
            "too_long",
        ),
        many(
            "an id one byte too long that is not UTF-8",
            after_camera(&[6, 0x84, 8, 2, 0x81, 8]),
            &[0xff],
            1025,
            15,
            "too_long",
        ),
        many(
            "an address one byte too long",
            after_camera(&[6, 0x87, 0x40, 2, 1, b'm', 4, 0x81, 0x40]),
            b"/",
            8193,
            18,
            "too_long",
        ),
        many(
            "a shader one byte too long",
            after_camera(&[10, 0x85, 0x80, 4, 2, 0x81, 0x80, 4]),
            b" ",
            65537,
            17,
            "too_long",
        ),
        many(
            "a scene one byte too long",
            after_camera(&item(11, &[0; 6])),
            &item(11, &[0; 1017]),
            1028,
            0,
            "scene_too_large",
        ),
        // What a scene may say.
        one("a version alone", vec![1], 1, "missing_camera"),
        one("a light and no camera", cat(&[&[1], &ambient]), 12, "missing_camera"),
        one("a camera without an angle or a height", vec![1, 2, 0], 1, "missing_field"),
        one("a camera with both an angle and a height", camera(&field(4, &[10.0])), 9, "misplaced_field"),
        one(
            "a camera with both an angle and a height, at what it looks at",
            camera(&cat(&[&field(4, &[10.0]), &field(8, &[0.0; 3])])),
            9,
            "misplaced_field",
        ),
        one("an angle of zero", vec![1, 2, 6, 2, 4, 0, 0, 0, 0], 5, "out_of_range"),
        one("an angle of 180 degrees", vec![1, 2, 6, 2, 4, 0, 0, 0x34, 0x43], 5, "out_of_range"),
        one("an angle below zero", vec![1, 2, 6, 2, 4, 0, 0, 0x34, 0xc2], 5, "out_of_range"),
        one("a height of zero", vec![1, 2, 6, 4, 4, 0, 0, 0, 0], 5, "out_of_range"),
        one("a height below zero", vec![1, 2, 6, 4, 4, 0, 0, 0x80, 0xbf], 5, "out_of_range"),
        one("a clip from zero", camera(&field(6, &[0.0, 10.0])), 11, "out_of_range"),
        one("a clip from below zero", camera(&field(6, &[-1.0, 10.0])), 11, "out_of_range"),
        one("a clip of no depth", camera(&field(6, &[10.0, 10.0])), 11, "out_of_range"),
        one("a clip that ends before it begins", camera(&field(6, &[10.0, 1.0])), 11, "out_of_range"),
        one("an up that is no direction", camera(&field(12, &[0.0; 3])), 11, "zero_vector"),
        one("a camera at what it looks at", camera(&field(8, &[0.0; 3])), 1, "eye_on_target"),
        one("a target at the usual eye", camera(&field(10, &[0.0, 0.0, 5.0])), 1, "eye_on_target"),
        one(
            "an orbit nearer than nothing",
            camera(&item(14, &cat(&[&floats(&[-1.0, 2.0, 0.0]), &[1]]))),
            11,
            "out_of_range",
        ),
        one(
            "an orbit that ends before it begins",
            camera(&item(14, &cat(&[&floats(&[3.0, 2.0, 0.0]), &[1]]))),
            11,
            "out_of_range",
        ),
        one("an orbit of no distance", camera(&item(14, &[&[0; 12][..], &[1]].concat())), 11, "out_of_range"),
        one("a light of no kind", after_camera(&item(4, &field(6, &[1.0]))), 9, "missing_field"),
        one("a kind of light 0", light(0, &[]), 13, "unknown_light"),
        one("a kind of light to come", light(5, &field(6, &[1.0])), 13, "unknown_light"),
        one("a light without its intensity", light(1, &[]), 9, "missing_field"),
        one("a light that takes light away", light(1, &field(6, &[-1.0])), 16, "out_of_range"),
        one("a color past one", light(1, &field(4, &[1.0, 1.5, 1.0])), 16, "out_of_range"),
        one("a background below zero", after_camera(&field(8, &[0.0, 0.0, -0.5])), 11, "out_of_range"),
        one(
            "an ambient light with a place",
            light(1, &cat(&[&field(6, &[1.0]), &field(8, &[0.0; 3])])),
            20,
            "misplaced_field",
        ),
        one(
            "an ambient light with a direction",
            light(1, &cat(&[&field(6, &[1.0]), &field(10, &[1.0; 3])])),
            20,
            "misplaced_field",
        ),
        one(
            "an ambient light with the range a light has when it says none",
            light(1, &cat(&[&field(6, &[1.0]), &field(12, &[20.0])])),
            20,
            "misplaced_field",
        ),
        one(
            "an ambient light with a cone",
            light(1, &cat(&[&field(6, &[1.0]), &field(14, &[20.0, 30.0])])),
            20,
            "misplaced_field",
        ),
        one("an ambient light with a place and no intensity", light(1, &field(8, &[0.0; 3])), 9, "missing_field"),
        one(
            "an ambient light with a place and a cone",
            light(1, &cat(&[&field(6, &[1.0]), &field(8, &[0.0; 3]), &field(14, &[20.0, 30.0])])),
            20,
            "misplaced_field",
        ),
        one("a directional light without its direction", light(2, &field(6, &[1.0])), 9, "missing_field"),
        one(
            "a directional light with a range and without its direction",
            light(2, &cat(&[&field(6, &[1.0]), &field(12, &[1.0])])),
            9,
            "missing_field",
        ),
        one("a direction of no length", light(2, &field(10, &[0.0; 3])), 16, "zero_vector"),
        one(
            "a directional light with a range",
            light(2, &cat(&[&field(6, &[1.0]), &field(10, &[1.0; 3]), &field(12, &[1.0])])),
            34,
            "misplaced_field",
        ),
        one(
            "a directional light with a place",
            light(2, &cat(&[&field(6, &[1.0]), &field(8, &[0.0; 3]), &field(10, &[1.0; 3])])),
            20,
            "misplaced_field",
        ),
        one(
            "a directional light with a cone",
            light(2, &cat(&[&field(6, &[1.0]), &field(10, &[1.0; 3]), &field(14, &[20.0, 30.0])])),
            34,
            "misplaced_field",
        ),
        one("a point light without its place", light(3, &field(6, &[1.0])), 9, "missing_field"),
        one(
            "a point light with a direction and without its place",
            light(3, &cat(&[&field(6, &[1.0]), &field(10, &[1.0; 3])])),
            9,
            "missing_field",
        ),
        one(
            "a point light with a direction",
            light(3, &cat(&[&field(6, &[1.0]), &field(8, &[0.0; 3]), &field(10, &[1.0; 3])])),
            34,
            "misplaced_field",
        ),
        one(
            "a point light with a cone",
            light(3, &cat(&[&field(6, &[1.0]), &field(8, &[0.0; 3]), &field(14, &[20.0, 30.0])])),
            34,
            "misplaced_field",
        ),
        one("a range below zero", light(3, &field(12, &[-1.0])), 16, "out_of_range"),
        one(
            "a spot light without its cone",
            light(4, &cat(&[&field(6, &[1.0]), &field(8, &[0.0; 3]), &field(10, &[1.0; 3])])),
            9,
            "missing_field",
        ),
        one(
            "a spot light without its place",
            light(4, &cat(&[&field(6, &[1.0]), &field(10, &[1.0; 3]), &field(14, &[20.0, 30.0])])),
            9,
            "missing_field",
        ),
        one(
            "a spot light without its direction",
            light(4, &cat(&[&field(6, &[1.0]), &field(8, &[0.0; 3]), &field(14, &[20.0, 30.0])])),
            9,
            "missing_field",
        ),
        one("a cone that is wider inside", light(4, &field(14, &[30.0, 20.0])), 16, "out_of_range"),
        one("a cone that starts below zero", light(4, &field(14, &[-10.0, 30.0])), 16, "out_of_range"),
        one("a cone past a right angle", light(4, &field(14, &[30.0, 90.5])), 16, "out_of_range"),
        one("a model without an id", after_camera(&item(6, &item(4, b"/m"))), 9, "missing_field"),
        one("a model without an address", model(&[]), 9, "missing_field"),
        one("a rotation of no length", placed(&field(8, &[0.0; 4])), 20, "zero_vector"),
        one("an empty address", at(""), 16, "bad_address"),
        one("another origin's model", at("https://elsewhere.test/m.glb"), 16, "bad_address"),
        one("another host's model", at("//elsewhere.test/m.glb"), 16, "bad_address"),
        one("a model in its own address", at("data:model/gltf-binary;base64,Z2xURg=="), 16, "bad_address"),
        one("a file of the reader's machine", at("file:///m.glb"), 16, "bad_address"),
        one("an address relative to the page's", at("models/m.glb"), 16, "bad_address"),
        one("an address with a backslash", at("/\\elsewhere.test/m.glb"), 16, "bad_address"),
        one("an address with a space", at("/m n.glb"), 16, "bad_address"),
        one("an address with a wide space", at("/m\u{3000}n.glb"), 16, "bad_address"),
        one("an address with a line break", at("/m\r\nn.glb"), 16, "bad_address"),
        one("an address with a next line", at("/m\u{85}"), 16, "bad_address"),
        one("an address with a zero byte", at("/m\u{0}.glb"), 16, "bad_address"),
        one("an address with the last control character of ASCII", at("/m\u{7f}.glb"), 16, "bad_address"),
        one("an address with a control character past ASCII", at("/m\u{9f}.glb"), 16, "bad_address"),
        one("an address that starts with U+FEFF", at("\u{feff}/m"), 16, "bad_address"),
        one("a shader without a source", shader(&field(4, &[1.0; 4])), 9, "missing_field"),
    ]
}

/// Scenes that have no bytes, with the name of the error: `unwritten` in the file.
fn unwritten() -> Vec<(&'static str, Scene3dDesc, &'static str)> {
    let shot = |edit: fn(&mut Camera3d)| {
        let mut scene = plain();
        edit(&mut scene.camera);
        scene
    };
    let lit = |light| plain().light(light);
    let placed = |edit: fn(&mut Model3d)| {
        let mut m = Model3d::new("m", "/m.glb");
        edit(&mut m);
        plain().model(m)
    };
    let down = [0.0, -1.0, 0.0];
    vec![
        (
            "a number that is past an f32",
            shot(|c| c.eye[0] = f32::INFINITY),
            "not_finite",
        ),
        (
            "an angle of 180 degrees",
            Scene3dDesc::new(Camera3d::perspective(180.0)),
            "out_of_range",
        ),
        (
            "a height of zero",
            Scene3dDesc::new(Camera3d::orthographic(0.0)),
            "out_of_range",
        ),
        (
            "a clip that ends before it begins",
            shot(|c| {
                c.projection = Projection::Perspective {
                    fov_y_degrees: 45.0,
                    near: 1.0,
                    far: 0.5,
                }
            }),
            "out_of_range",
        ),
        (
            "a camera at what it looks at",
            shot(|c| c.target = c.eye),
            "eye_on_target",
        ),
        (
            "an up that is no direction",
            shot(|c| c.up = [0.0; 3]),
            "zero_vector",
        ),
        (
            "an orbit that ends before it begins",
            shot(|c| {
                c.orbit = Some(OrbitControls {
                    min_distance: 5.0,
                    max_distance: 1.0,
                    ..OrbitControls::default()
                })
            }),
            "out_of_range",
        ),
        (
            "a color past one",
            lit(Light3d::ambient(Color::rgb(2.0, 1.0, 1.0), 1.0)),
            "out_of_range",
        ),
        (
            "a light that takes light away",
            lit(Light3d::ambient(Color::WHITE, -1.0)),
            "out_of_range",
        ),
        (
            "a direction of no length",
            lit(Light3d::directional([0.0; 3], Color::WHITE, 1.0)),
            "zero_vector",
        ),
        (
            "a range below zero",
            lit(Light3d::Point {
                position: [0.0; 3],
                color: Color::WHITE,
                intensity: 1.0,
                range: -1.0,
            }),
            "out_of_range",
        ),
        (
            "a cone that is wider inside",
            lit(spot([0.0; 3], down, 30.0, 20.0)),
            "out_of_range",
        ),
        (
            "a rotation of no length",
            placed(|m| m.transform.rotation = [0.0; 4]),
            "zero_vector",
        ),
        (
            "an endless scale",
            placed(|m| m.transform.scale = [1.0, f32::NEG_INFINITY, 1.0]),
            "not_finite",
        ),
        (
            "another origin's model",
            placed(|m| m.src = "https://elsewhere.test/m.glb".into()),
            "bad_address",
        ),
        (
            "another host's model",
            placed(|m| m.src = "//elsewhere.test/m.glb".into()),
            "bad_address",
        ),
        (
            "an address with a backslash",
            placed(|m| m.src = "/\\elsewhere.test/m.glb".into()),
            "bad_address",
        ),
        (
            "an address with a space",
            placed(|m| m.src = "/m n.glb".into()),
            "bad_address",
        ),
        (
            "an address with a control character",
            placed(|m| m.src = "/m\u{0}.glb".into()),
            "bad_address",
        ),
        (
            "an id one byte too long, though not in characters",
            placed(|m| m.id = format!("a{}", "\u{e9}".repeat(512))),
            "too_long",
        ),
        (
            "one light too many",
            Scene3dDesc {
                lights: vec![Light3d::ambient(Color::WHITE, 1.0); 65],
                ..plain()
            },
            "too_many_lights",
        ),
        (
            "an address relative to the page's",
            placed(|m| m.src = "m.glb".into()),
            "bad_address",
        ),
        (
            "a background below zero",
            plain().background(Color::rgba(0.0, 0.0, 0.0, -1.0)),
            "out_of_range",
        ),
        (
            "a parameter that is past an f32",
            plain().shader(ShaderCanvas::new("").param(3, [0.0, 0.0, 0.0, f32::INFINITY])),
            "not_finite",
        ),
    ]
}

/// Scenes whose numbers no [`Scene3dDesc`] holds as they are, as the file has them, and the bytes a
/// writer gives them: `written` in the file. A number is rounded, and zero without a sign, before a
/// writer looks at it.
fn written() -> Vec<(&'static str, String, Vec<u8>)> {
    let lit = plain().light(Light3d::ambient(Color::WHITE, 1.0));
    let model = |scale| plain().model(Model3d::new("m", "/m").scale(scale));
    let canvas = ShaderCanvas::new("//").param(0, [1.0, 0.0, 0.0, 0.0]);
    vec![
        (
            "an eye with a zero below zero",
            with(
                &Scene3dDesc::new(Camera3d::perspective(45.0).eye([0.0, 0.0, 4.0])),
                r#""eye": [0, 0, 4]"#,
                r#""eye": [-0.0, 0, 4]"#,
            ),
            camera(&field(8, &[0.0, 0.0, 4.0])),
        ),
        (
            "parameters with zeros below zero, of which the last are left out",
            with(
                &plain().shader(canvas),
                r#""params": [[1, 0, 0, 0], [0, 0, 0, 0]"#,
                r#""params": [[1, -0.0, 0, 0], [0, -0.0, 0, 0]"#,
            ),
            shader(&cat(&[&item(2, b"//"), &field(4, &[1.0, 0.0, 0.0, 0.0])])),
        ),
        (
            "a far plane that is the usual one once it is rounded",
            with(&plain(), r#""far": 1000"#, r#""far": 1000.00001"#),
            camera(&[]),
        ),
        (
            "a light that is white once its color is rounded",
            with(
                &lit,
                r#""color": [1, 1, 1, 1]"#,
                r#""color": [1, 1, 0.99999999999, 1]"#,
            ),
            light(1, &field(6, &[1.0])),
        ),
        (
            "a background that is opaque once it is rounded",
            with(
                &plain().background(Color::BLACK),
                r#""background": [0, 0, 0, 1]"#,
                r#""background": [0, 0, 0, 0.99999999999]"#,
            ),
            after_camera(&field(8, &[0.0; 3])),
        ),
        (
            "a scale that is the same on every axis once it is rounded",
            with(
                &model(2.0),
                r#""scale": [2, 2, 2]"#,
                r#""scale": [2, 2.00000000001, 2]"#,
            ),
            placed(&field(10, &[2.0])),
        ),
        (
            "a place that is no place once it is rounded",
            with(
                &model(1.0),
                r#""translation": [0, 0, 0]"#,
                r#""translation": [1e-50, 0, -1e-50]"#,
            ),
            placed(&[]),
        ),
    ]
}

/// Scenes that have no bytes once their numbers are rounded: more of `unwritten` in the file.
fn unwritten_once_rounded() -> Vec<(&'static str, String, &'static str)> {
    let near = Camera3d::perspective(45.0).target([0.0, 0.0, 1.0]);
    vec![
        (
            "an angle that is 180 degrees once it is rounded",
            with(&plain(), r#""fov_y": 45"#, r#""fov_y": 179.9999999"#),
            "out_of_range",
        ),
        (
            "an up that is no direction once it is rounded",
            with(&plain(), r#""up": [0, 1, 0]"#, r#""up": [1e-50, 0, 0]"#),
            "zero_vector",
        ),
        (
            "a camera that is at what it looks at once it is rounded",
            with(
                &Scene3dDesc::new(near),
                r#""eye": [0, 0, 5]"#,
                r#""eye": [0, 0, 1.00000001]"#,
            ),
            "eye_on_target",
        ),
    ]
}

/// `scene` as the file has it, with `text` in the place of `here`.
fn with(scene: &Scene3dDesc, here: &str, text: &str) -> String {
    let scene = scene_json(scene);
    assert_eq!(scene.matches(here).count(), 1, "`{here}` in {scene}");
    scene.replace(here, text)
}

// ---- the file -------------------------------------------------------------------------------

/// A number of the file: the shortest that is this one as an `f32`, and `1e39` past the greatest.
fn number(n: f32) -> String {
    let text = if n.is_infinite() {
        format!("{}1e39", if n < 0.0 { "-" } else { "" })
    } else {
        n.to_string()
    };
    assert_eq!(text.parse::<f64>().unwrap() as f32, n, "{text}");
    text
}

fn numbers(numbers: &[f32]) -> String {
    let all: Vec<_> = numbers.iter().copied().map(number).collect();
    format!("[{}]", all.join(", "))
}

fn text(text: &str) -> String {
    let text = serde_json::to_string(text).unwrap();
    // One that nobody sees in a file.
    text.replace('\u{feff}', "\\ufeff")
}

fn color(c: Color) -> String {
    numbers(&[c.r, c.g, c.b, c.a])
}

fn scene_json(scene: &Scene3dDesc) -> String {
    let camera = &scene.camera;
    let (extent, value, near, far) = match camera.projection {
        Projection::Perspective {
            fov_y_degrees,
            near,
            far,
        } => ("fov_y", fov_y_degrees, near, far),
        Projection::Orthographic { height, near, far } => ("height", height, near, far),
    };
    let orbit = camera.orbit.map_or("null".to_owned(), |o| {
        format!(
            r#"{{"min": {}, "max": {}, "auto_rotate": {}, "pan": {}}}"#,
            number(o.min_distance),
            number(o.max_distance),
            number(o.auto_rotate_degrees_per_second),
            o.pan
        )
    });
    let lights: Vec<_> = scene.lights.iter().map(light_json).collect();
    let models: Vec<_> = scene.models.iter().map(model_json).collect();
    let background = scene.background.map_or("null".to_owned(), color);
    let shader = scene.shader.as_ref().map_or("null".to_owned(), |s| {
        let params: Vec<_> = s.params.iter().map(|p| numbers(p)).collect();
        let source = text(&s.source);
        format!(
            r#"{{"source": {source}, "params": [{}]}}"#,
            params.join(", ")
        )
    });
    format!(
        r#"{{"camera": {{"{extent}": {}, "near": {}, "far": {}, "eye": {}, "target": {}, "up": {}, "orbit": {orbit}}}, "lights": [{}], "models": [{}], "background": {background}, "shader": {shader}}}"#,
        number(value),
        number(near),
        number(far),
        numbers(&camera.eye),
        numbers(&camera.target),
        numbers(&camera.up),
        lights.join(", "),
        models.join(", "),
    )
}

fn light_json(light: &Light3d) -> String {
    let (kind, tint, intensity, rest) = match *light {
        Light3d::Ambient { color, intensity } => ("ambient", color, intensity, String::new()),
        Light3d::Directional {
            direction,
            color,
            intensity,
        } => (
            "directional",
            color,
            intensity,
            format!(r#", "direction": {}"#, numbers(&direction)),
        ),
        Light3d::Point {
            position,
            color,
            intensity,
            range,
        } => (
            "point",
            color,
            intensity,
            format!(
                r#", "position": {}, "range": {}"#,
                numbers(&position),
                number(range)
            ),
        ),
        Light3d::Spot {
            position,
            direction,
            color,
            intensity,
            range,
            inner_degrees,
            outer_degrees,
        } => (
            "spot",
            color,
            intensity,
            format!(
                r#", "position": {}, "direction": {}, "range": {}, "inner": {}, "outer": {}"#,
                numbers(&position),
                numbers(&direction),
                number(range),
                number(inner_degrees),
                number(outer_degrees)
            ),
        ),
    };
    format!(
        r#"{{"kind": "{kind}", "color": {}, "intensity": {}{rest}}}"#,
        color(tint),
        number(intensity)
    )
}

fn model_json(model: &Model3d) -> String {
    let t = &model.transform;
    format!(
        r#"{{"id": {}, "src": {}, "translation": {}, "rotation": {}, "scale": {}, "pickable": {}, "cast_shadows": {}}}"#,
        text(&model.id),
        text(&model.src),
        numbers(&t.translation),
        numbers(&t.rotation),
        numbers(&t.scale),
        model.pickable,
        model.cast_shadows
    )
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        write!(out, "{b:02x}").unwrap();
        out
    })
}

const ABOUT: &str = "The written form of a 3D scene, docs/SCENE.md, which every writer and reader \
must agree on. A `scene` says every value, as section 7 of that document describes; `bytes` are in \
hex, and where there is a `repeat`, its bytes follow them that many times. `scenes`: a scene and the \
one encoding a writer gives it, which is read as that scene. `written`: a scene with numbers wider \
than the format's, and the bytes a writer gives it. `read`: bytes that are read as the scene though a \
writer gives it others. `taken`: bytes that are as much as a limit allows, which a reader takes. \
`refused`: bytes a reader refuses, with the offset and the name of the error. `unwritten`: scenes a \
writer refuses, with the name of the error.";

fn rendered() -> String {
    let scenes: Vec<_> = scenes()
        .iter()
        .map(|(name, scene)| {
            let bytes = to_hex(&encode(scene).unwrap_or_else(|e| panic!("{name}: {e}")));
            let (name, scene) = (text(name), scene_json(scene));
            format!(r#"{{"name": {name}, "scene": {scene}, "bytes": "{bytes}"}}"#)
        })
        .collect();
    let written: Vec<_> = written()
        .iter()
        .map(|(name, scene, bytes)| {
            let (name, bytes) = (text(name), to_hex(bytes));
            format!(r#"{{"name": {name}, "scene": {scene}, "bytes": "{bytes}"}}"#)
        })
        .collect();
    let read: Vec<_> = read()
        .iter()
        .map(|(name, bytes, scene)| {
            let (name, scene, bytes) = (text(name), scene_json(scene), to_hex(bytes));
            format!(r#"{{"name": {name}, "bytes": "{bytes}", "scene": {scene}}}"#)
        })
        .collect();
    let repeated = |bytes: &[u8], repeat: &Repeat| {
        let repeat = repeat.as_ref().map_or(String::new(), |(bytes, times)| {
            let bytes = to_hex(bytes);
            format!(r#", "repeat": {{"bytes": "{bytes}", "times": {times}}}"#)
        });
        format!(r#""bytes": "{}"{repeat}"#, to_hex(bytes))
    };
    let taken: Vec<_> = taken()
        .iter()
        .map(|(name, bytes, repeat)| {
            format!(r#"{{"name": {}, {}}}"#, text(name), repeated(bytes, repeat))
        })
        .collect();
    let refused: Vec<_> = refused()
        .iter()
        .map(|(name, bytes, repeat, offset, code)| {
            let (name, bytes) = (text(name), repeated(bytes, repeat));
            format!(r#"{{"name": {name}, {bytes}, "offset": {offset}, "code": "{code}"}}"#)
        })
        .collect();
    let unwritten: Vec<_> = unwritten()
        .iter()
        .map(|(name, scene, code)| (*name, scene_json(scene), *code))
        .chain(unwritten_once_rounded())
        .map(|(name, scene, code)| {
            let name = text(name);
            format!(r#"{{"name": {name}, "scene": {scene}, "code": "{code}"}}"#)
        })
        .collect();
    let rows =
        |name: &str, rows: &[String]| format!("  \"{name}\": [\n    {}\n  ]", rows.join(",\n    "));
    format!(
        "{{\n  \"about\": {},\n  \"version\": {},\n  \"limits\": {{\"scene_bytes\": {}, \"lights\": \
         {}, \"models\": {}, \"id_bytes\": {}, \"src_bytes\": {}, \"source_bytes\": {}}},\n{},\n{},\n{},\n{},\n{},\n{}\n}}\n",
        text(ABOUT),
        wire::FORMAT_VERSION,
        wire::MAX_SCENE_BYTES,
        wire::MAX_LIGHTS,
        wire::MAX_MODELS,
        wire::MAX_ID_BYTES,
        wire::MAX_ADDRESS_BYTES,
        wire::MAX_SHADER_BYTES,
        rows("scenes", &scenes),
        rows("written", &written),
        rows("read", &read),
        rows("taken", &taken),
        rows("refused", &refused),
        rows("unwritten", &unwritten),
    )
}

fn repo(path: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

fn file() -> Value {
    let path = repo("crates/rweb-protocol/vectors/scene.json");
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn the_vectors_are_what_these_scenes_and_bytes_give() {
    let path = repo("crates/rweb-protocol/vectors/scene.json");
    let now = rendered();
    if std::env::var_os("RWEB_SCENE_BLESS").is_some() {
        std::fs::write(&path, &now).unwrap();
    }
    assert!(
        std::fs::read_to_string(&path).is_ok_and(|there| there == now),
        "vectors/scene.json is stale: run `RWEB_SCENE_BLESS=1 cargo test -p rweb-sdk --test scene_wire`"
    );
}

// ---- the vectors, as any language reads them ------------------------------------------------

fn from_hex(v: &Value) -> Vec<u8> {
    let s = v.as_str().unwrap();
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn list<'a>(v: &'a Value, name: &str) -> &'a Vec<Value> {
    v[name].as_array().unwrap()
}

/// All the bytes of a row, those that are repeated among them.
fn bytes_of(row: &Value) -> Vec<u8> {
    let mut bytes = from_hex(&row["bytes"]);
    if let Some(repeat) = row.get("repeat") {
        let again = from_hex(&repeat["bytes"]);
        bytes.extend(again.repeat(repeat["times"].as_u64().unwrap() as usize));
    }
    bytes
}

fn f(v: &Value) -> f32 {
    v.as_f64().unwrap() as f32
}

fn fs<const N: usize>(v: &Value) -> [f32; N] {
    let all: Vec<f32> = v.as_array().unwrap().iter().map(f).collect();
    all.try_into().unwrap()
}

fn color_of(v: &Value) -> Color {
    let [r, g, b, a] = fs(v);
    Color { r, g, b, a }
}

fn scene_of(v: &Value) -> Scene3dDesc {
    let c = &v["camera"];
    let (near, far) = (f(&c["near"]), f(&c["far"]));
    let projection = match c.get("fov_y") {
        Some(degrees) => Projection::Perspective {
            fov_y_degrees: f(degrees),
            near,
            far,
        },
        None => Projection::Orthographic {
            height: f(&c["height"]),
            near,
            far,
        },
    };
    let orbit = c["orbit"].as_object().map(|o| OrbitControls {
        min_distance: f(&o["min"]),
        max_distance: f(&o["max"]),
        pan: o["pan"].as_bool().unwrap(),
        auto_rotate_degrees_per_second: f(&o["auto_rotate"]),
    });
    let light = |l: &Value| {
        let (color, intensity) = (color_of(&l["color"]), f(&l["intensity"]));
        match l["kind"].as_str().unwrap() {
            "ambient" => Light3d::Ambient { color, intensity },
            "directional" => Light3d::Directional {
                direction: fs(&l["direction"]),
                color,
                intensity,
            },
            "point" => Light3d::Point {
                position: fs(&l["position"]),
                color,
                intensity,
                range: f(&l["range"]),
            },
            "spot" => Light3d::Spot {
                position: fs(&l["position"]),
                direction: fs(&l["direction"]),
                color,
                intensity,
                range: f(&l["range"]),
                inner_degrees: f(&l["inner"]),
                outer_degrees: f(&l["outer"]),
            },
            other => panic!("unknown light `{other}`"),
        }
    };
    let model = |m: &Value| Model3d {
        id: m["id"].as_str().unwrap().to_owned(),
        src: m["src"].as_str().unwrap().to_owned(),
        transform: Transform3d {
            translation: fs(&m["translation"]),
            rotation: fs(&m["rotation"]),
            scale: fs(&m["scale"]),
        },
        pickable: m["pickable"].as_bool().unwrap(),
        cast_shadows: m["cast_shadows"].as_bool().unwrap(),
    };
    Scene3dDesc {
        camera: Camera3d {
            projection,
            eye: fs(&c["eye"]),
            target: fs(&c["target"]),
            up: fs(&c["up"]),
            orbit,
        },
        lights: list(v, "lights").iter().map(light).collect(),
        models: list(v, "models").iter().map(model).collect(),
        background: Some(&v["background"])
            .filter(|b| !b.is_null())
            .map(color_of),
        shader: v["shader"].as_object().map(|s| {
            let params: Vec<[f32; 4]> = s["params"].as_array().unwrap().iter().map(fs).collect();
            ShaderCanvas {
                source: s["source"].as_str().unwrap().to_owned(),
                params: params.try_into().unwrap(),
            }
        }),
    }
}

#[test]
fn the_vectors_of_scenes_both_ways() {
    let file = file();
    for row in list(&file, "scenes") {
        let (name, bytes) = (&row["name"], from_hex(&row["bytes"]));
        let scene = scene_of(&row["scene"]);
        assert_eq!(to_hex(&encode(&scene).unwrap()), to_hex(&bytes), "{name}");
        assert_eq!(decode(&bytes).unwrap(), scene, "{name}");
        // A scene cut short is no other scene, unless whole records are what is gone.
        for cut in 0..bytes.len() {
            if let Ok(part) = decode(&bytes[..cut]) {
                assert_eq!(encode(&part).unwrap(), bytes[..cut], "{name} cut at {cut}");
            }
        }
    }
    for row in list(&file, "written") {
        let (name, bytes) = (&row["name"], from_hex(&row["bytes"]));
        let written = encode(&scene_of(&row["scene"])).unwrap();
        assert_eq!(to_hex(&written), to_hex(&bytes), "{name}");
        // What is read is the scene as it was rounded.
        assert_eq!(encode(&decode(&bytes).unwrap()).unwrap(), bytes, "{name}");
    }
    for row in list(&file, "read") {
        let (name, bytes) = (&row["name"], from_hex(&row["bytes"]));
        let scene = scene_of(&row["scene"]);
        assert_eq!(decode(&bytes).unwrap(), scene, "{name}");
        let written = encode(&scene).unwrap();
        assert_ne!(written, bytes, "{name}");
        assert_eq!(decode(&written).unwrap(), scene, "{name}");
    }
    for row in list(&file, "taken") {
        let name = row["name"].as_str().unwrap();
        let scene = decode(&bytes_of(row)).unwrap_or_else(|e| panic!("{name}: {e}"));
        // A writer takes as much.
        let written = encode(&scene).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(decode(&written).unwrap(), scene, "{name}");
    }
}

#[test]
fn the_vectors_of_what_is_refused() {
    let file = file();
    for row in list(&file, "refused") {
        let name = &row["name"];
        let e = decode(&bytes_of(row)).expect_err(name.as_str().unwrap());
        let said = (Value::from(e.code()), Value::from(e.offset));
        assert_eq!(
            said,
            (row["code"].clone(), row["offset"].clone()),
            "{name}: {e}"
        );
    }
    for row in list(&file, "unwritten") {
        let name = row["name"].as_str().unwrap();
        let e = encode(&scene_of(&row["scene"])).expect_err(name);
        assert_eq!(Value::from(e.code()), row["code"], "{name}: {e}");
    }
}

// ---- docs/SCENE.md --------------------------------------------------------------------------

/// Every error has a row in the document's table and one among the refused vectors, every list of the
/// vectors is one the document tells of, and the document's example is a scene.
#[test]
fn the_document_names_every_error_and_its_example_is_a_scene() {
    let doc = std::fs::read_to_string(repo("docs/SCENE.md")).unwrap();
    let (_, errors) = doc.split_once("\n## 6. Errors\n").unwrap();
    let (errors, _) = errors.split_once("\n## ").unwrap();
    let in_doc: BTreeSet<&str> = errors
        .lines()
        .filter_map(|l| l.strip_prefix("| `")?.split('`').next())
        .collect();
    let file = file();
    let in_vectors: BTreeSet<&str> = list(&file, "refused")
        .iter()
        .map(|row| row["code"].as_str().unwrap())
        .collect();
    assert_eq!(in_doc, in_vectors);
    assert_eq!(in_doc.len(), 26);

    let (_, vectors) = doc.split_once("\n## 7. The vectors\n").unwrap();
    let (vectors, _) = vectors.split_once("\n## ").unwrap();
    for (name, rows) in file.as_object().unwrap() {
        if rows.is_array() {
            assert!(vectors.contains(&format!("\n- `{name}`: ")), "{name}");
        }
    }

    let (_, example) = doc.split_once("\n## 8. An example\n").unwrap();
    let block = example.split("```").nth(1).unwrap();
    let hex: String = block
        .lines()
        .skip(1)
        .flat_map(|line| line.split("  ").next().unwrap().split(' '))
        .collect();
    let bytes = from_hex(&Value::from(hex));
    let scene = Scene3dDesc::new(Camera3d::perspective(45.0).target([0.0, 0.5, 0.0]))
        .light(Light3d::ambient(Color::WHITE, 0.5))
        .model(
            Model3d::new("chair", "/chair.glb")
                .scale(2.0)
                .pickable(true),
        )
        .background(Color::BLACK);
    assert_eq!(decode(&bytes).unwrap(), scene);
    assert_eq!(encode(&scene).unwrap(), bytes);
}

// ---- limits ---------------------------------------------------------------------------------

#[test]
fn every_limit_is_the_last_that_is_taken() {
    let long = |n: usize| "a".repeat(n);
    let chair = |id: String, src: String| plain().model(Model3d::new(id, src));
    let lights = |n| {
        let mut scene = plain();
        scene.lights = vec![Light3d::ambient(Color::WHITE, 1.0); n];
        scene
    };
    let models = |n| {
        let mut scene = plain();
        scene.models = vec![Model3d::new("m", "/m"); n];
        scene
    };
    let shader = |n| plain().shader(ShaderCanvas::new(long(n)));
    let taken = [
        lights(wire::MAX_LIGHTS),
        models(wire::MAX_MODELS),
        chair(long(wire::MAX_ID_BYTES), "/m".into()),
        chair(
            "m".into(),
            format!("/{}", long(wire::MAX_ADDRESS_BYTES - 1)),
        ),
        shader(wire::MAX_SHADER_BYTES),
    ];
    for scene in taken {
        let bytes = encode(&scene).unwrap();
        assert_eq!(decode(&bytes).unwrap(), scene);
    }
    // Models with long addresses fill a scene before there are too many of them.
    let mut heavy = plain();
    let row = Model3d::new("m", format!("/{}", long(8000)));
    heavy.models = vec![row.clone(); 130];
    let bytes = encode(&heavy).unwrap();
    assert!(bytes.len() <= wire::MAX_SCENE_BYTES);
    assert_eq!(decode(&bytes).unwrap(), heavy);
    heavy.models.push(row);

    let refused = [
        (lights(wire::MAX_LIGHTS + 1), "too_many_lights"),
        (models(wire::MAX_MODELS + 1), "too_many_models"),
        (chair(long(wire::MAX_ID_BYTES + 1), "/m".into()), "too_long"),
        (
            chair("m".into(), format!("/{}", long(wire::MAX_ADDRESS_BYTES))),
            "too_long",
        ),
        (shader(wire::MAX_SHADER_BYTES + 1), "too_long"),
        (heavy, "scene_too_large"),
    ];
    for (scene, code) in refused {
        assert_eq!(encode(&scene).unwrap_err().code(), code);
    }
    // A scene of as many bytes as there may be is read.
    let mut bytes = after_camera(&[]);
    let left = wire::MAX_SCENE_BYTES - bytes.len();
    bytes.extend(item(11, &vec![0; left - 4]));
    assert_eq!(bytes.len(), wire::MAX_SCENE_BYTES);
    assert_eq!(decode(&bytes).unwrap(), plain());
    bytes.push(0);
    assert_eq!(decode(&bytes).unwrap_err().code(), "scene_too_large");
}

#[test]
fn an_error_says_which_part_and_which_field() {
    let mut scene = plain()
        .light(Light3d::ambient(Color::WHITE, 1.0))
        .light(Light3d::ambient(Color::WHITE, f32::NAN));
    let e = encode(&scene).unwrap_err();
    assert_eq!(e.part, ScenePart::Light(1));
    assert_eq!(e.kind, SceneErrorKind::NotFinite { field: "intensity" });
    assert_eq!(
        e.to_string(),
        "lights[1]: `intensity` holds a number that is not finite (at byte 27)"
    );
    scene.lights.pop();
    for src in ["/a.glb", "/b.glb", "b.glb"] {
        scene.models.push(Model3d::new("m", src));
    }
    let e = encode(&scene).unwrap_err();
    assert_eq!(
        (e.part, e.kind),
        (ScenePart::Model(2), SceneErrorKind::BadAddress)
    );
    scene.models.clear();
    let e = encode(&scene.clone().background(Color::rgb(0.0, 0.0, 2.0))).unwrap_err();
    assert_eq!(e.part, ScenePart::Background);
    scene.camera.up = [0.0; 3];
    let e = encode(&scene).unwrap_err();
    assert_eq!(
        (e.part, e.kind),
        (
            ScenePart::Camera,
            SceneErrorKind::ZeroVector { field: "up" }
        )
    );
}

#[test]
fn zero_has_one_sign_in_the_bytes() {
    let at = |x: f32| {
        plain()
            .background(Color::rgba(0.0, 0.0, x, 1.0))
            .model(Model3d::new("m", "/m").translation([x, 1.0, x]))
            .shader(ShaderCanvas::new("").param(2, [x, x, 1.0, x]))
    };
    let bytes = encode(&at(-0.0)).unwrap();
    assert_eq!(bytes, encode(&at(0.0)).unwrap());
    let read = decode(&bytes).unwrap();
    assert!(read.models[0].transform.translation[0].is_sign_positive());
    // Nothing but zeros is nothing to say.
    let zeros = plain().shader(ShaderCanvas::new("").param(0, [-0.0; 4]));
    assert_eq!(
        encode(&zeros).unwrap(),
        encode(&plain().shader(ShaderCanvas::new(""))).unwrap()
    );
}

// ---- any scene, any bytes -------------------------------------------------------------------

// The strategies of whole parts are boxed: a test's thread has a small stack.

/// Numbers in a range, its ends among them.
fn within(low: f32, high: f32) -> impl Strategy<Value = f32> {
    prop_oneof![
        1 => Just(low),
        1 => Just(high),
        6 => (0u32..=1000).prop_map(move |n| low + (high - low) * (n as f32 / 1000.0)),
    ]
}

/// Any number that is finite.
fn finite() -> impl Strategy<Value = f32> {
    prop_oneof![
        2 => prop::sample::select(vec![0.0, 1.0, -1.0, 5.0, f32::MAX, f32::MIN_POSITIVE, 1e-45]),
        2 => any::<f32>().prop_filter("finite", |n| n.is_finite()),
    ]
}

fn three() -> impl Strategy<Value = [f32; 3]> {
    prop::array::uniform3(finite())
}

fn direction() -> impl Strategy<Value = [f32; 3]> {
    three().prop_filter("not all zero", |d| *d != [0.0; 3])
}

fn any_color() -> BoxedStrategy<Color> {
    let c = || within(0.0, 1.0);
    (c(), c(), c(), prop_oneof![Just(1.0), c()])
        .prop_map(|(r, g, b, a)| Color { r, g, b, a })
        .boxed()
}

fn any_camera() -> BoxedStrategy<Camera3d> {
    let clip = (within(0.001, 1.0), within(1.5, 1e6));
    let projection = (any::<bool>(), within(0.5, 179.5), clip).prop_map(|(flat, x, clip)| {
        let (near, far) = clip;
        if flat {
            Projection::Orthographic {
                height: x,
                near,
                far,
            }
        } else {
            Projection::Perspective {
                fov_y_degrees: x,
                near,
                far,
            }
        }
    });
    let orbit = (within(0.0, 5.0), within(5.0, 50.0), finite(), any::<bool>()).prop_map(
        |(min_distance, max_distance, turn, pan)| OrbitControls {
            min_distance,
            max_distance,
            pan,
            auto_rotate_degrees_per_second: turn,
        },
    );
    (
        projection,
        three(),
        three(),
        direction(),
        prop::option::of(orbit),
    )
        .prop_map(|(projection, eye, target, up, orbit)| Camera3d {
            projection,
            eye,
            target,
            up,
            orbit,
        })
        .prop_filter("sees something", |c| c.eye != c.target)
        .boxed()
}

fn any_light() -> BoxedStrategy<Light3d> {
    let strength = || within(0.0, 1e5);
    let cone = (within(0.0, 45.0), within(45.0, 90.0));
    prop_oneof![
        (any_color(), strength())
            .prop_map(|(color, intensity)| Light3d::Ambient { color, intensity }),
        (direction(), any_color(), strength())
            .prop_map(|(direction, color, i)| Light3d::directional(direction, color, i)),
        (three(), any_color(), strength(), strength()).prop_map(
            |(position, color, intensity, range)| Light3d::Point {
                position,
                color,
                intensity,
                range,
            }
        ),
        (
            three(),
            direction(),
            any_color(),
            strength(),
            strength(),
            cone
        )
            .prop_map(|(position, direction, color, intensity, range, cone)| {
                Light3d::Spot {
                    position,
                    direction,
                    color,
                    intensity,
                    range,
                    inner_degrees: cone.0,
                    outer_degrees: cone.1,
                }
            }),
    ]
    .boxed()
}

fn any_model() -> BoxedStrategy<Model3d> {
    let id = prop::sample::select(vec!["", "chair", "\u{0}", "\u{e9}\u{1f343}", "chair"]);
    let src = prop::sample::select(vec!["/", "/models/a.glb", "/a//b?c#d", "/\u{e9}.glb"]);
    let scale = prop_oneof![finite().prop_map(|s| [s; 3]), three()];
    let rotation = prop::array::uniform4(finite()).prop_filter("not all zero", |r| *r != [0.0; 4]);
    (id, src, three(), rotation, scale, any::<(bool, bool)>())
        .prop_map(
            |(id, src, translation, rotation, scale, (pickable, cast_shadows))| Model3d {
                transform: Transform3d {
                    translation,
                    rotation,
                    scale,
                },
                pickable,
                cast_shadows,
                ..Model3d::new(id, src)
            },
        )
        .boxed()
}

fn any_scene() -> BoxedStrategy<Scene3dDesc> {
    let params =
        prop::array::uniform4(prop_oneof![Just([0.0; 4]), prop::array::uniform4(finite())]);
    let shader =
        (prop::sample::select(vec!["", "// \u{e9}"]), params).prop_map(|(source, params)| {
            ShaderCanvas {
                source: source.to_owned(),
                params,
            }
        });
    (
        any_camera(),
        prop::collection::vec(any_light(), 0..4),
        prop::collection::vec(any_model(), 0..4),
        prop::option::of(any_color()),
        prop::option::of(shader),
    )
        .prop_map(|(camera, lights, models, background, shader)| Scene3dDesc {
            camera,
            lights,
            models,
            background,
            shader,
        })
        .boxed()
}

/// Scenes whose numbers are any bits at all, put in the places of one that is right.
fn odd_scene() -> impl Strategy<Value = Scene3dDesc> {
    let odd = prop_oneof![
        prop::sample::select(vec![-1.0, -0.0, 0.0, 2.0, 180.0, f32::NAN, f32::INFINITY]),
        any::<u32>().prop_map(f32::from_bits),
    ];
    (any_scene(), 0u8..12, odd).prop_map(|(mut scene, place, n)| {
        let camera = &mut scene.camera;
        match place {
            0 => camera.eye[1] = n,
            1 => camera.target = camera.eye,
            2 => camera.up = [n; 3],
            3 => {
                camera.projection = Projection::Perspective {
                    fov_y_degrees: n,
                    near: 1.0,
                    far: 2.0,
                }
            }
            4 => {
                camera.projection = Projection::Orthographic {
                    height: 1.0,
                    near: 1.0,
                    far: n,
                }
            }
            5 => scene.background = Some(Color::rgb(0.0, n, 0.0)),
            6 => scene.lights.push(Light3d::ambient(Color::WHITE, n)),
            7 => scene.lights.push(spot([n; 3], [0.0, n, 0.0], n, 30.0)),
            8 => scene
                .models
                .push(Model3d::new("m", "/m").translation([n; 3]).scale(n)),
            9 => scene.models.push(Model3d::new("m", "/m").rotation([n; 4])),
            10 => scene.models.push(Model3d::new("m", n.to_string())),
            _ => scene.shader = Some(ShaderCanvas::new("").param(3, [0.0, 0.0, 0.0, n])),
        }
        scene
    })
}

/// Bytes with the shape of a scene and anything in it: tags of every record and field, values of
/// every length one may have.
fn soup() -> impl Strategy<Value = Vec<u8>> {
    let word = prop_oneof![
        4 => prop::sample::select(vec![0.0f32, 1.0, 5.0, 45.0, 0.5]).prop_map(f32::to_le_bytes),
        1 => any::<[u8; 4]>(),
        1 => Just(*b"/m/m"),
    ];
    let value = (prop::collection::vec(word, 0..5), prop::option::of(0u8..5))
        .prop_map(|(words, byte)| [words.concat(), byte.into_iter().collect()].concat());
    let fields = prop::collection::btree_map(1usize..17, value.clone(), 0..5)
        .prop_map(|fields| fields.iter().flat_map(|(t, v)| item(*t, v)).collect());
    let record = (
        prop::sample::select(vec![4usize, 4, 6, 6, 8, 10, 5, 7, 12]),
        prop_oneof![5 => fields, 1 => value],
    );
    (any::<bool>(), prop::collection::vec(record, 0..5)).prop_map(|(sorted, mut records)| {
        if sorted {
            records.sort_by_key(|(tag, _)| *tag);
        }
        let records: Vec<u8> = records.iter().flat_map(|(t, p)| item(*t, p)).collect();
        after_camera(&records)
    })
}

/// A scene that is read can be written, and is the same when it is read again.
fn check_read(bytes: &[u8]) -> Result<bool, TestCaseError> {
    let scene = match decode(bytes) {
        Ok(scene) => scene,
        Err(e) => {
            prop_assert!(e.offset <= bytes.len(), "{}", e);
            return Ok(false);
        }
    };
    let written = encode(&scene).map_err(|e| TestCaseError::fail(e.to_string()))?;
    prop_assert!(written.len() <= bytes.len());
    prop_assert_eq!(decode(&written).unwrap(), scene);
    Ok(true)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 512,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn what_is_written_is_read_back(scene in any_scene()) {
        let bytes = encode(&scene).map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(decode(&bytes).unwrap(), scene);
    }

    #[test]
    fn a_scene_is_written_as_it_is_or_refused(scene in odd_scene()) {
        if let Ok(bytes) = encode(&scene) {
            prop_assert_eq!(decode(&bytes).unwrap(), scene);
        }
    }

    #[test]
    fn any_bytes_are_a_scene_or_an_error(bytes in prop::collection::vec(any::<u8>(), 0..200)) {
        check_read(&bytes)?;
        check_read(&after_camera(&bytes))?;
    }

    #[test]
    fn any_records_are_a_scene_or_an_error(bytes in soup()) {
        check_read(&bytes)?;
    }

    #[test]
    fn a_scene_with_a_byte_changed_is_a_scene_or_an_error(
        scene in any_scene(),
        at in any::<prop::sample::Index>(),
        byte in any::<u8>(),
        cut in any::<bool>(),
    ) {
        let mut bytes = encode(&scene).unwrap();
        let at = at.index(bytes.len());
        if cut {
            bytes.remove(at);
        } else {
            bytes[at] = byte;
        }
        check_read(&bytes)?;
    }
}
