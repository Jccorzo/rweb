//! A scene as bytes that any language can write, and back: the form of `docs/SCENE.md`.
//!
//! [`encode`] is the server's side and [`decode`] the browser's. The bytes are a version and then
//! records of tag, length and payload: one for the camera, one for each light and each model, one for
//! the background and one for the shader canvas. A record's payload is fields of the same shape, and a
//! field that is left out has the value the page author's API starts with ([`Camera3d::perspective`],
//! [`Model3d::new`]). A mesh or a texture is never in the bytes: a model names the address of its
//! glTF file, which the browser fetches under its own limits.
//!
//! What a scene may be is said once, by the reader: [`encode`] refuses exactly what [`decode`] does.
//! That is less than a [`Scene3dDesc`] can hold, and less than the 3D view draws, which takes any value
//! and mends what it cannot use. A number that is not finite, a camera that can see nothing, a light
//! that shines nowhere, a model that is not on the page's own origin and whatever is past a limit are
//! errors here, each with its place. The limits are part of the form, the same for every writer and
//! reader.
//!
//! ```
//! use rweb::prelude::*;
//! use rweb::scene::wire;
//!
//! let scene = Scene3dDesc::new(Camera3d::perspective(45.0).eye([0.0, 1.5, 4.0]))
//!     .light(Light3d::ambient(Color::WHITE, 0.3))
//!     .model(Model3d::new("chair", "/models/chair.glb"));
//! let bytes = wire::encode(&scene).unwrap();
//! assert_eq!(wire::decode(&bytes).unwrap(), scene);
//!
//! // Another origin's model is no part of a scene.
//! let e = wire::encode(&scene.model(Model3d::new("lamp", "https://elsewhere.test/lamp.glb")));
//! assert_eq!(e.unwrap_err().code(), "bad_address");
//! ```

use core::fmt;

use super::{
    Camera3d, Color, Light3d, Model3d, OrbitControls, Projection, Scene3dDesc, ShaderCanvas,
    Transform3d,
};

/// The version of the form this module writes, and the highest it reads: what a client says it reads
/// in its `Accept` header ([`accept_frames`](rweb_protocol::http::accept_frames)).
pub const FORMAT_VERSION: u32 = 1;
/// The most bytes a scene takes.
pub const MAX_SCENE_BYTES: usize = 1024 * 1024;
/// The most lights in a scene, of all kinds.
pub const MAX_LIGHTS: usize = 64;
/// The most models in a scene.
pub const MAX_MODELS: usize = 1024;
/// The most bytes of a model's id.
pub const MAX_ID_BYTES: usize = 1024;
/// The most bytes of a model's address.
pub const MAX_ADDRESS_BYTES: usize = rweb_protocol::url::MAX_URL_BYTES;
/// The most bytes of a shader's source: as many as the gate for page shaders takes.
pub const MAX_SHADER_BYTES: usize = 64 * 1024;

/// The tags of the records, and of the fields in each. An even tag must be understood; a reader skips
/// an odd one that it does not know.
mod tag {
    pub const CAMERA: u32 = 2;
    pub const LIGHT: u32 = 4;
    pub const MODEL: u32 = 6;
    pub const BACKGROUND: u32 = 8;
    pub const SHADER: u32 = 10;

    pub mod camera {
        pub const FOV_Y: u32 = 2;
        pub const HEIGHT: u32 = 4;
        pub const CLIP: u32 = 6;
        pub const EYE: u32 = 8;
        pub const TARGET: u32 = 10;
        pub const UP: u32 = 12;
        pub const ORBIT: u32 = 14;
    }

    pub mod light {
        pub const KIND: u32 = 2;
        pub const COLOR: u32 = 4;
        pub const INTENSITY: u32 = 6;
        pub const POSITION: u32 = 8;
        pub const DIRECTION: u32 = 10;
        pub const RANGE: u32 = 12;
        pub const CONE: u32 = 14;
    }

    pub mod model {
        pub const ID: u32 = 2;
        pub const SRC: u32 = 4;
        pub const TRANSLATION: u32 = 6;
        pub const ROTATION: u32 = 8;
        pub const SCALE: u32 = 10;
        pub const PICKABLE: u32 = 12;
        pub const CAST_SHADOWS: u32 = 14;
    }

    pub mod shader {
        pub const SOURCE: u32 = 2;
        pub const PARAMS: u32 = 4;
    }
}

/// The values of a light's `kind`.
mod light_kind {
    pub const AMBIENT: u32 = 1;
    pub const DIRECTIONAL: u32 = 2;
    pub const POINT: u32 = 3;
    pub const SPOT: u32 = 4;
}

/// What a field that is left out says.
mod default {
    pub const CLIP: [f32; 2] = [0.1, 1000.0];
    pub const EYE: [f32; 3] = [0.0, 0.0, 5.0];
    pub const TARGET: [f32; 3] = [0.0; 3];
    pub const UP: [f32; 3] = [0.0, 1.0, 0.0];
    pub const RANGE: f32 = 20.0;
}

/// Why a scene is refused, by its reader or by its writer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneError {
    /// Where in the scene's bytes: `docs/SCENE.md` says for each error which byte that is. For a scene
    /// that is not written, the bytes are those it would have had.
    pub offset: usize,
    /// Which part of the scene.
    pub part: ScenePart,
    /// What is wrong.
    pub kind: SceneErrorKind,
}

/// A part of a scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScenePart {
    /// No part of its own: the version, or a record as a whole.
    Scene,
    /// The camera.
    Camera,
    /// The light with this index.
    Light(usize),
    /// The model with this index.
    Model(usize),
    /// The background.
    Background,
    /// The shader canvas.
    Shader,
}

/// What is wrong with a scene. A `field` is named as in `docs/SCENE.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SceneErrorKind {
    // ---- bytes
    /// The bytes end inside an integer or a value.
    UnexpectedEnd,
    /// An integer in a longer form than it needs.
    OverlongInteger,
    /// An integer past 32 bits.
    IntegerTooLarge,
    /// A length runs past the bytes left.
    LengthPastEnd {
        /// The declared length.
        length: u32,
    },
    /// A version this module does not read.
    UnsupportedVersion {
        /// The version.
        version: u32,
    },
    /// A record with a tag that this reader does not know and may not skip.
    UnknownRecord {
        /// The tag.
        tag: u32,
    },
    /// A record after one with a higher tag.
    RecordsOutOfOrder {
        /// Its tag.
        tag: u32,
    },
    /// A second camera, background or shader canvas.
    DuplicateRecord {
        /// Its tag.
        tag: u32,
    },
    /// A field with a tag that this reader does not know and may not skip.
    UnknownField {
        /// The tag.
        tag: u32,
    },
    /// The fields of a record are not in strictly ascending order of their tags, or one is there twice.
    FieldsOutOfOrder {
        /// The tag out of order.
        tag: u32,
    },
    /// A value that does not have its field's shape.
    BadValue {
        /// The field.
        field: &'static str,
    },
    /// A text that is not UTF-8.
    InvalidUtf8 {
        /// The field.
        field: &'static str,
    },
    /// A number that is an infinity or not a number.
    NotFinite {
        /// The field.
        field: &'static str,
    },
    /// Negative zero, which is written as zero.
    NegativeZero {
        /// The field.
        field: &'static str,
    },

    // ---- limits
    /// More than [`MAX_SCENE_BYTES`].
    SceneTooLarge {
        /// How many bytes.
        bytes: usize,
    },
    /// More than [`MAX_LIGHTS`].
    TooManyLights,
    /// More than [`MAX_MODELS`].
    TooManyModels,
    /// A text longer than its field may be ([`MAX_ID_BYTES`], [`MAX_ADDRESS_BYTES`],
    /// [`MAX_SHADER_BYTES`]).
    TooLong {
        /// The field.
        field: &'static str,
        /// How many bytes.
        bytes: usize,
        /// The most it may have.
        limit: usize,
    },

    // ---- what a scene may say
    /// No camera.
    MissingCamera,
    /// A field that its record needs.
    MissingField {
        /// The field.
        field: &'static str,
    },
    /// A field that a light of this kind, or a camera of this projection, does not have.
    MisplacedField {
        /// The field.
        field: &'static str,
    },
    /// A kind of light this reader does not know.
    UnknownLight {
        /// Its number.
        kind: u32,
    },
    /// A number that its field cannot be.
    OutOfRange {
        /// The field.
        field: &'static str,
    },
    /// A direction or a rotation whose numbers are all zero.
    ZeroVector {
        /// The field.
        field: &'static str,
    },
    /// A camera at the point it looks at.
    EyeOnTarget,
    /// A model's address that is not a path on the page's own origin.
    BadAddress,
}

impl SceneError {
    /// The error's name in `docs/SCENE.md` and in the vectors.
    pub const fn code(&self) -> &'static str {
        match self.kind {
            SceneErrorKind::UnexpectedEnd => "unexpected_end",
            SceneErrorKind::OverlongInteger => "overlong_integer",
            SceneErrorKind::IntegerTooLarge => "integer_too_large",
            SceneErrorKind::LengthPastEnd { .. } => "length_past_end",
            SceneErrorKind::UnsupportedVersion { .. } => "unsupported_version",
            SceneErrorKind::UnknownRecord { .. } => "unknown_record",
            SceneErrorKind::RecordsOutOfOrder { .. } => "records_out_of_order",
            SceneErrorKind::DuplicateRecord { .. } => "duplicate_record",
            SceneErrorKind::UnknownField { .. } => "unknown_field",
            SceneErrorKind::FieldsOutOfOrder { .. } => "fields_out_of_order",
            SceneErrorKind::BadValue { .. } => "bad_value",
            SceneErrorKind::InvalidUtf8 { .. } => "invalid_utf8",
            SceneErrorKind::NotFinite { .. } => "not_finite",
            SceneErrorKind::NegativeZero { .. } => "negative_zero",
            SceneErrorKind::SceneTooLarge { .. } => "scene_too_large",
            SceneErrorKind::TooManyLights => "too_many_lights",
            SceneErrorKind::TooManyModels => "too_many_models",
            SceneErrorKind::TooLong { .. } => "too_long",
            SceneErrorKind::MissingCamera => "missing_camera",
            SceneErrorKind::MissingField { .. } => "missing_field",
            SceneErrorKind::MisplacedField { .. } => "misplaced_field",
            SceneErrorKind::UnknownLight { .. } => "unknown_light",
            SceneErrorKind::OutOfRange { .. } => "out_of_range",
            SceneErrorKind::ZeroVector { .. } => "zero_vector",
            SceneErrorKind::EyeOnTarget => "eye_on_target",
            SceneErrorKind::BadAddress => "bad_address",
        }
    }
}

impl fmt::Display for ScenePart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Scene => f.write_str("the scene"),
            Self::Camera => f.write_str("the camera"),
            Self::Light(i) => write!(f, "lights[{i}]"),
            Self::Model(i) => write!(f, "models[{i}]"),
            Self::Background => f.write_str("the background"),
            Self::Shader => f.write_str("the shader"),
        }
    }
}

impl fmt::Display for SceneErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedEnd => f.write_str("the bytes end too early"),
            Self::OverlongInteger => f.write_str("an integer in a longer form than it needs"),
            Self::IntegerTooLarge => f.write_str("an integer past 32 bits"),
            Self::LengthPastEnd { length } => {
                write!(f, "a length of {length} runs past the bytes left")
            }
            Self::UnsupportedVersion { version } => write!(
                f,
                "version {version} is not supported (this side reads up to {FORMAT_VERSION})"
            ),
            Self::UnknownRecord { tag } => {
                write!(f, "record {tag} is not known and must be understood")
            }
            Self::RecordsOutOfOrder { tag } => write!(f, "record {tag} is out of order"),
            Self::DuplicateRecord { tag } => write!(f, "record {tag} is there twice"),
            Self::UnknownField { tag } => {
                write!(f, "field {tag} is not known and must be understood")
            }
            Self::FieldsOutOfOrder { tag } => write!(f, "field {tag} is out of order"),
            Self::BadValue { field } => write!(f, "`{field}` does not have the shape it must"),
            Self::InvalidUtf8 { field } => write!(f, "`{field}` is not UTF-8"),
            Self::NotFinite { field } => write!(f, "`{field}` holds a number that is not finite"),
            Self::NegativeZero { field } => write!(f, "`{field}` holds a negative zero"),
            Self::SceneTooLarge { bytes } => {
                write!(
                    f,
                    "{bytes} bytes are over the limit of {MAX_SCENE_BYTES} for a scene"
                )
            }
            Self::TooManyLights => write!(f, "more than {MAX_LIGHTS} lights"),
            Self::TooManyModels => write!(f, "more than {MAX_MODELS} models"),
            Self::TooLong {
                field,
                bytes,
                limit,
            } => write!(f, "`{field}` has {bytes} bytes, over the limit of {limit}"),
            Self::MissingCamera => f.write_str("there is no camera"),
            Self::MissingField { field } => write!(f, "`{field}` is missing"),
            Self::MisplacedField { field } => write!(f, "`{field}` does not belong there"),
            Self::UnknownLight { kind } => write!(f, "{kind} is no kind of light"),
            Self::OutOfRange { field } => write!(f, "`{field}` is out of its range"),
            Self::ZeroVector { field } => write!(f, "`{field}` is all zeros"),
            Self::EyeOnTarget => f.write_str("`eye` and `target` are the same point"),
            Self::BadAddress => {
                f.write_str("`src` is not a path on the page's origin (`/models/a.glb`)")
            }
        }
    }
}

impl fmt::Display for SceneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {} (at byte {})", self.part, self.kind, self.offset)
    }
}

impl std::error::Error for SceneError {}

// ---- writing --------------------------------------------------------------------------------

/// The one encoding of `scene`, or why it has none: what a reader of it would say ([`decode`]).
///
/// A field whose value is the one it has when it is left out is left out, a color without
/// transparency is three numbers and a scale that is the same on every axis is one. Negative zero is
/// written as zero, so equal scenes have equal bytes.
pub fn encode(scene: &Scene3dDesc) -> Result<Vec<u8>, SceneError> {
    let mut out = Vec::with_capacity(1024);
    put_integer(&mut out, FORMAT_VERSION);
    let mut fields = Vec::with_capacity(256);

    write_camera(&mut fields, &scene.camera);
    put_record(&mut out, tag::CAMERA, &mut fields);
    for light in &scene.lights {
        write_light(&mut fields, light);
        put_record(&mut out, tag::LIGHT, &mut fields);
    }
    for model in &scene.models {
        write_model(&mut fields, model);
        put_record(&mut out, tag::MODEL, &mut fields);
    }
    if let Some(color) = scene.background {
        put_numbers(
            &mut fields,
            color_numbers(&[color.r, color.g, color.b, color.a]),
        );
        put_record(&mut out, tag::BACKGROUND, &mut fields);
    }
    if let Some(canvas) = &scene.shader {
        write_shader(&mut fields, canvas);
        put_record(&mut out, tag::SHADER, &mut fields);
    }
    // What may not be said is the reader's to say.
    let read = decode(&out)?;
    debug_assert_eq!(&read, scene, "what was written is what is read");
    Ok(out)
}

fn write_camera(out: &mut Vec<u8>, camera: &Camera3d) {
    let (at, extent, clip) = match camera.projection {
        Projection::Perspective {
            fov_y_degrees,
            near,
            far,
        } => (tag::camera::FOV_Y, fov_y_degrees, [near, far]),
        Projection::Orthographic { height, near, far } => {
            (tag::camera::HEIGHT, height, [near, far])
        }
    };
    put_field(out, at, &[extent]);
    put_unless(out, tag::camera::CLIP, &clip, &default::CLIP);
    put_unless(out, tag::camera::EYE, &camera.eye, &default::EYE);
    put_unless(out, tag::camera::TARGET, &camera.target, &default::TARGET);
    put_unless(out, tag::camera::UP, &camera.up, &default::UP);
    if let Some(orbit) = &camera.orbit {
        put_integer(out, tag::camera::ORBIT);
        put_integer(out, 13);
        put_numbers(
            out,
            &[
                orbit.min_distance,
                orbit.max_distance,
                orbit.auto_rotate_degrees_per_second,
            ],
        );
        out.push(u8::from(orbit.pan));
    }
}

fn write_light(out: &mut Vec<u8>, light: &Light3d) {
    let (kind, color, intensity) = match *light {
        Light3d::Ambient { color, intensity } => (light_kind::AMBIENT, color, intensity),
        Light3d::Directional {
            color, intensity, ..
        } => (light_kind::DIRECTIONAL, color, intensity),
        Light3d::Point {
            color, intensity, ..
        } => (light_kind::POINT, color, intensity),
        Light3d::Spot {
            color, intensity, ..
        } => (light_kind::SPOT, color, intensity),
    };
    put_integer(out, tag::light::KIND);
    put_integer(out, 1);
    put_integer(out, kind);
    if color != Color::WHITE {
        let color = [color.r, color.g, color.b, color.a];
        put_field(out, tag::light::COLOR, color_numbers(&color));
    }
    put_field(out, tag::light::INTENSITY, &[intensity]);
    match *light {
        Light3d::Ambient { .. } => {}
        Light3d::Directional { direction, .. } => {
            put_field(out, tag::light::DIRECTION, &direction);
        }
        Light3d::Point {
            position, range, ..
        } => {
            put_field(out, tag::light::POSITION, &position);
            put_unless(out, tag::light::RANGE, &[range], &[default::RANGE]);
        }
        Light3d::Spot {
            position,
            direction,
            range,
            inner_degrees,
            outer_degrees,
            ..
        } => {
            put_field(out, tag::light::POSITION, &position);
            put_field(out, tag::light::DIRECTION, &direction);
            put_unless(out, tag::light::RANGE, &[range], &[default::RANGE]);
            put_field(out, tag::light::CONE, &[inner_degrees, outer_degrees]);
        }
    }
}

fn write_model(out: &mut Vec<u8>, model: &Model3d) {
    let Transform3d {
        translation,
        rotation,
        scale,
    } = &model.transform;
    let same = Transform3d::default();
    put_text(out, tag::model::ID, &model.id);
    put_text(out, tag::model::SRC, &model.src);
    put_unless(out, tag::model::TRANSLATION, translation, &same.translation);
    put_unless(out, tag::model::ROTATION, rotation, &same.rotation);
    match scale {
        s if *s == same.scale => {}
        [x, y, z] if x == y && y == z => put_field(out, tag::model::SCALE, &[*x]),
        s => put_field(out, tag::model::SCALE, s),
    }
    for (at, value, left_out) in [
        (tag::model::PICKABLE, model.pickable, false),
        (tag::model::CAST_SHADOWS, model.cast_shadows, true),
    ] {
        if value != left_out {
            put_integer(out, at);
            put_integer(out, 1);
            out.push(u8::from(value));
        }
    }
}

fn write_shader(out: &mut Vec<u8>, canvas: &ShaderCanvas) {
    put_text(out, tag::shader::SOURCE, &canvas.source);
    let params = canvas.params.as_flattened();
    let said = canvas
        .params
        .iter()
        .rposition(|p| *p != [0.0; 4])
        .map_or(0, |last| 4 * (last + 1));
    if said > 0 {
        put_field(out, tag::shader::PARAMS, &params[..said]);
    }
}

/// The numbers of a color as they are written: its alpha only when it is not opaque.
fn color_numbers(color: &[f32; 4]) -> &[f32] {
    if color[3] == 1.0 { &color[..3] } else { color }
}

/// Appends `v` as unsigned LEB128, in its shortest form.
fn put_integer(out: &mut Vec<u8>, mut v: u32) {
    while v > 0x7f {
        out.push((v & 0x7f) as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// Appends a length. One past 32 bits is of a scene that is far past its limit, whatever is written.
fn put_length(out: &mut Vec<u8>, len: usize) {
    put_integer(out, u32::try_from(len).unwrap_or(u32::MAX));
}

fn put_numbers(out: &mut Vec<u8>, numbers: &[f32]) {
    for n in numbers {
        // Zero has a sign, which is not written.
        let n = if *n == 0.0 { 0.0 } else { *n };
        out.extend_from_slice(&n.to_le_bytes());
    }
}

fn put_field(out: &mut Vec<u8>, at: u32, numbers: &[f32]) {
    put_integer(out, at);
    put_length(out, 4 * numbers.len());
    put_numbers(out, numbers);
}

/// A field, unless it says what it says when it is left out.
fn put_unless(out: &mut Vec<u8>, at: u32, numbers: &[f32], left_out: &[f32]) {
    if numbers != left_out {
        put_field(out, at, numbers);
    }
}

fn put_text(out: &mut Vec<u8>, at: u32, text: &str) {
    put_integer(out, at);
    put_length(out, text.len());
    out.extend_from_slice(text.as_bytes());
}

/// A record whose payload is `payload`, which is left empty for the next one.
fn put_record(out: &mut Vec<u8>, at: u32, payload: &mut Vec<u8>) {
    put_integer(out, at);
    put_length(out, payload.len());
    out.append(payload);
}

// ---- reading --------------------------------------------------------------------------------

/// The scene that all of `bytes` are, or why they are none. The bytes are hostile: every length is
/// checked against the bytes left and against its limit before anything is allocated for it, and what
/// is allocated is bounded by the bytes there are.
pub fn decode(bytes: &[u8]) -> Result<Scene3dDesc, SceneError> {
    let mut r = Reader {
        bytes,
        base: 0,
        part: ScenePart::Scene,
    };
    if bytes.len() > MAX_SCENE_BYTES {
        return Err(r.error(SceneErrorKind::SceneTooLarge { bytes: bytes.len() }));
    }
    let start = r;
    let version = r.integer()?;
    if version != FORMAT_VERSION {
        return Err(start.error(SceneErrorKind::UnsupportedVersion { version }));
    }
    let mut camera = None;
    let mut lights = Vec::new();
    let mut models = Vec::new();
    let mut background = None;
    let mut shader = None;
    let mut last = 0;
    while !r.bytes.is_empty() {
        let mut record = r.item()?;
        let tag = record.tag;
        if tag < last {
            return Err(record.error(SceneErrorKind::RecordsOutOfOrder { tag }));
        }
        last = tag;
        let once = |there: bool| {
            if there {
                Err(record.error(SceneErrorKind::DuplicateRecord { tag }))
            } else {
                Ok(())
            }
        };
        match tag {
            tag::CAMERA => {
                once(camera.is_some())?;
                record.is(ScenePart::Camera);
                camera = Some(read_camera(record)?);
            }
            tag::LIGHT => {
                if lights.len() == MAX_LIGHTS {
                    return Err(record.error(SceneErrorKind::TooManyLights));
                }
                record.is(ScenePart::Light(lights.len()));
                lights.push(read_light(record)?);
            }
            tag::MODEL => {
                if models.len() == MAX_MODELS {
                    return Err(record.error(SceneErrorKind::TooManyModels));
                }
                record.is(ScenePart::Model(models.len()));
                models.push(read_model(record)?);
            }
            tag::BACKGROUND => {
                once(background.is_some())?;
                record.is(ScenePart::Background);
                background = Some(record.value.color("color")?);
            }
            tag::SHADER => {
                once(shader.is_some())?;
                record.is(ScenePart::Shader);
                shader = Some(read_shader(record)?);
            }
            tag if skippable(tag) => {}
            tag => return Err(record.error(SceneErrorKind::UnknownRecord { tag })),
        }
    }
    Ok(Scene3dDesc {
        camera: camera.ok_or_else(|| r.error(SceneErrorKind::MissingCamera))?,
        lights,
        models,
        background,
        shader,
    })
}

/// Whether a reader that does not know this tag may skip what it is the tag of.
const fn skippable(tag: u32) -> bool {
    tag & 1 == 1
}

fn read_camera(record: Item<'_>) -> Result<Camera3d, SceneError> {
    let mut fov_y = Field::none("fov_y");
    let mut height = Field::none("height");
    let mut clip = default::CLIP;
    let mut eye = default::EYE;
    let mut target = default::TARGET;
    let mut up = default::UP;
    let mut orbit = None;
    let mut fields = record.fields();
    while let Some(f) = fields.next()? {
        let v = f.value;
        match f.tag {
            tag::camera::FOV_Y => {
                let [degrees] = v.numbers_that("fov_y", |[d]| d > 0.0 && d < 180.0)?;
                fov_y.set(f, degrees);
            }
            tag::camera::HEIGHT => {
                let [meters] = v.numbers_that("height", |[h]| h > 0.0)?;
                height.set(f, meters);
            }
            tag::camera::CLIP => {
                clip = v.numbers_that("clip", |[near, far]| near > 0.0 && far > near)?;
            }
            tag::camera::EYE => eye = v.numbers("eye")?,
            tag::camera::TARGET => target = v.numbers("target")?,
            tag::camera::UP => up = v.vector("up")?,
            tag::camera::ORBIT => orbit = Some(read_orbit(v)?),
            _ => f.skip()?,
        }
    }
    let [near, far] = clip;
    let projection = if fov_y.is_there() {
        height.not_there()?;
        Projection::Perspective {
            fov_y_degrees: fov_y.need(record)?,
            near,
            far,
        }
    } else if height.is_there() {
        Projection::Orthographic {
            height: height.need(record)?,
            near,
            far,
        }
    } else {
        return Err(record.error(SceneErrorKind::MissingField { field: "fov_y" }));
    };
    if eye == target {
        return Err(record.error(SceneErrorKind::EyeOnTarget));
    }
    Ok(Camera3d {
        projection,
        eye,
        target,
        up,
        orbit,
    })
}

/// Three numbers and then a flag.
fn read_orbit(mut value: Reader<'_>) -> Result<OrbitControls, SceneError> {
    let at = value;
    if value.bytes.len() != 13 {
        return Err(at.error(SceneErrorKind::BadValue { field: "orbit" }));
    }
    let [min, max, turn] = value.take(12)?.numbers("orbit")?;
    let pan = value.flag("orbit")?;
    if min < 0.0 || max < min || max == 0.0 {
        return Err(at.error(SceneErrorKind::OutOfRange { field: "orbit" }));
    }
    Ok(OrbitControls {
        min_distance: min,
        max_distance: max,
        pan,
        auto_rotate_degrees_per_second: turn,
    })
}

fn read_light(record: Item<'_>) -> Result<Light3d, SceneError> {
    let mut kind = Field::none("kind");
    let mut color = Color::WHITE;
    let mut intensity = Field::none("intensity");
    let mut position = Field::none("position");
    let mut direction = Field::none("direction");
    let mut range = Field::none("range");
    let mut cone = Field::none("cone");
    let mut fields = record.fields();
    while let Some(f) = fields.next()? {
        let v = f.value;
        match f.tag {
            tag::light::KIND => {
                let mut rest = v;
                let number = rest.integer()?;
                if !rest.bytes.is_empty() {
                    return Err(v.error(SceneErrorKind::BadValue { field: "kind" }));
                }
                if !(light_kind::AMBIENT..=light_kind::SPOT).contains(&number) {
                    return Err(v.error(SceneErrorKind::UnknownLight { kind: number }));
                }
                kind.set(f, number);
            }
            tag::light::COLOR => color = v.color("color")?,
            tag::light::INTENSITY => {
                let [i] = v.numbers_that("intensity", |[i]| i >= 0.0)?;
                intensity.set(f, i);
            }
            tag::light::POSITION => position.set(f, v.numbers("position")?),
            tag::light::DIRECTION => direction.set(f, v.vector("direction")?),
            tag::light::RANGE => {
                let [meters] = v.numbers_that("range", |[r]| r >= 0.0)?;
                range.set(f, meters);
            }
            tag::light::CONE => {
                let is_cone =
                    |[inner, outer]: [f32; 2]| inner >= 0.0 && outer >= inner && outer <= 90.0;
                cone.set(f, v.numbers_that("cone", is_cone)?);
            }
            _ => f.skip()?,
        }
    }
    let kind = kind.need(record)?;
    let intensity = intensity.need(record)?;
    Ok(match kind {
        light_kind::AMBIENT => {
            position.not_there()?;
            direction.not_there()?;
            range.not_there()?;
            cone.not_there()?;
            Light3d::Ambient { color, intensity }
        }
        light_kind::DIRECTIONAL => {
            position.not_there()?;
            let direction = direction.need(record)?;
            range.not_there()?;
            cone.not_there()?;
            Light3d::Directional {
                direction,
                color,
                intensity,
            }
        }
        light_kind::POINT => {
            let position = position.need(record)?;
            direction.not_there()?;
            cone.not_there()?;
            Light3d::Point {
                position,
                color,
                intensity,
                range: range.or(default::RANGE),
            }
        }
        // The last there is: another number was refused where it was read.
        _ => {
            let position = position.need(record)?;
            let direction = direction.need(record)?;
            let [inner_degrees, outer_degrees] = cone.need(record)?;
            Light3d::Spot {
                position,
                direction,
                color,
                intensity,
                range: range.or(default::RANGE),
                inner_degrees,
                outer_degrees,
            }
        }
    })
}

fn read_model(record: Item<'_>) -> Result<Model3d, SceneError> {
    let mut id = Field::none("id");
    let mut src = Field::none("src");
    let mut transform = Transform3d::default();
    let mut pickable = false;
    let mut cast_shadows = true;
    let mut fields = record.fields();
    while let Some(f) = fields.next()? {
        let v = f.value;
        match f.tag {
            tag::model::ID => id.set(f, v.text("id", MAX_ID_BYTES)?),
            tag::model::SRC => {
                let address = v.text("src", MAX_ADDRESS_BYTES)?;
                if !rweb_protocol::url::is_origin_path(address) {
                    return Err(v.error(SceneErrorKind::BadAddress));
                }
                src.set(f, address);
            }
            tag::model::TRANSLATION => transform.translation = v.numbers("translation")?,
            tag::model::ROTATION => transform.rotation = v.vector("rotation")?,
            tag::model::SCALE => {
                transform.scale = if v.bytes.len() == 4 {
                    let [same] = v.numbers("scale")?;
                    [same; 3]
                } else {
                    v.numbers("scale")?
                };
            }
            tag::model::PICKABLE => pickable = v.only_flag("pickable")?,
            tag::model::CAST_SHADOWS => cast_shadows = v.only_flag("cast_shadows")?,
            _ => f.skip()?,
        }
    }
    Ok(Model3d {
        id: id.need(record)?.to_owned(),
        src: src.need(record)?.to_owned(),
        transform,
        pickable,
        cast_shadows,
    })
}

fn read_shader(record: Item<'_>) -> Result<ShaderCanvas, SceneError> {
    let mut source = Field::none("source");
    let mut params = [[0.0; 4]; 4];
    let mut fields = record.fields();
    while let Some(f) = fields.next()? {
        let mut v = f.value;
        match f.tag {
            tag::shader::SOURCE => source.set(f, v.text("source", MAX_SHADER_BYTES)?),
            tag::shader::PARAMS => {
                let len = v.bytes.len();
                if len == 0 || len > 64 || !len.is_multiple_of(16) {
                    return Err(v.error(SceneErrorKind::BadValue { field: "params" }));
                }
                for p in &mut params[..len / 16] {
                    *p = v.take(16)?.numbers("params")?;
                }
            }
            _ => f.skip()?,
        }
    }
    Ok(ShaderCanvas {
        source: source.need(record)?.to_owned(),
        params,
    })
}

/// A field that its record may need, or may not have: its value and the offset of its tag, once it is
/// read.
struct Field<T> {
    name: &'static str,
    read: Option<(Reader<'static>, T)>,
}

impl<T> Field<T> {
    fn none(name: &'static str) -> Self {
        Self { name, read: None }
    }

    fn set(&mut self, item: Item<'_>, value: T) {
        self.read = Some((item.start(), value));
    }

    fn is_there(&self) -> bool {
        self.read.is_some()
    }

    /// Its value, which `record` does not go without.
    fn need(self, record: Item<'_>) -> Result<T, SceneError> {
        match self.read {
            Some((_, value)) => Ok(value),
            None => Err(record.error(SceneErrorKind::MissingField { field: self.name })),
        }
    }

    fn or(self, left_out: T) -> T {
        self.read.map_or(left_out, |(_, value)| value)
    }

    /// Refuses it in a record that has no such field.
    fn not_there(&self) -> Result<(), SceneError> {
        match &self.read {
            Some((at, _)) => Err(at.error(SceneErrorKind::MisplacedField { field: self.name })),
            None => Ok(()),
        }
    }
}

/// Bytes not read yet, where they are in the scene and which part of it they belong to.
#[derive(Clone, Copy, Debug)]
struct Reader<'a> {
    bytes: &'a [u8],
    /// The offset of the first of them.
    base: usize,
    part: ScenePart,
}

impl<'a> Reader<'a> {
    /// An error at the first of the bytes.
    fn error(&self, kind: SceneErrorKind) -> SceneError {
        SceneError {
            offset: self.base,
            part: self.part,
            kind,
        }
    }

    /// The next `n` bytes, which are there.
    fn take(&mut self, n: usize) -> Result<Self, SceneError> {
        let Some((taken, rest)) = self.bytes.split_at_checked(n) else {
            return Err(self.error(SceneErrorKind::UnexpectedEnd));
        };
        let taken = Self {
            bytes: taken,
            ..*self
        };
        self.bytes = rest;
        self.base += n;
        Ok(taken)
    }

    /// An unsigned LEB128 integer: at most 32 bits, and in the shortest form.
    fn integer(&mut self) -> Result<u32, SceneError> {
        let start = *self;
        let mut value = 0;
        for shift in (0..35).step_by(7) {
            let Some((&byte, rest)) = self.bytes.split_first() else {
                return Err(self.error(SceneErrorKind::UnexpectedEnd));
            };
            self.bytes = rest;
            self.base += 1;
            // The fifth byte has the last four bits, and none follows it.
            if shift == 28 && byte > 0x0f {
                break;
            }
            value |= u32::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                if shift > 0 && byte == 0 {
                    return Err(start.error(SceneErrorKind::OverlongInteger));
                }
                return Ok(value);
            }
        }
        Err(start.error(SceneErrorKind::IntegerTooLarge))
    }

    /// The next record, or the next field of one: its tag, its length and its payload.
    fn item(&mut self) -> Result<Item<'a>, SceneError> {
        let at = self.base;
        let tag = self.integer()?;
        let before = *self;
        let length = self.integer()?;
        let Ok(value) = self.take(length as usize) else {
            return Err(before.error(SceneErrorKind::LengthPastEnd { length }));
        };
        Ok(Item { at, tag, value })
    }

    /// The whole value, as `N` numbers.
    fn numbers<const N: usize>(self, field: &'static str) -> Result<[f32; N], SceneError> {
        let (numbers, rest) = self.bytes.as_chunks::<4>();
        if numbers.len() != N || !rest.is_empty() {
            return Err(self.error(SceneErrorKind::BadValue { field }));
        }
        let mut out = [0.0; N];
        for (i, (slot, bytes)) in out.iter_mut().zip(numbers).enumerate() {
            let n = f32::from_le_bytes(*bytes);
            let wrong = if !n.is_finite() {
                SceneErrorKind::NotFinite { field }
            } else if n == 0.0 && n.is_sign_negative() {
                SceneErrorKind::NegativeZero { field }
            } else {
                *slot = n;
                continue;
            };
            let at = Self {
                base: self.base + 4 * i,
                ..self
            };
            return Err(at.error(wrong));
        }
        Ok(out)
    }

    /// The whole value, as `N` numbers for which `is` holds.
    fn numbers_that<const N: usize>(
        self,
        field: &'static str,
        is: impl FnOnce([f32; N]) -> bool,
    ) -> Result<[f32; N], SceneError> {
        let numbers = self.numbers(field)?;
        if is(numbers) {
            Ok(numbers)
        } else {
            Err(self.error(SceneErrorKind::OutOfRange { field }))
        }
    }

    /// The whole value, as `N` numbers that are not all zero.
    fn vector<const N: usize>(self, field: &'static str) -> Result<[f32; N], SceneError> {
        let numbers = self.numbers(field)?;
        if numbers == [0.0; N] {
            return Err(self.error(SceneErrorKind::ZeroVector { field }));
        }
        Ok(numbers)
    }

    /// The whole value, as a color: three numbers, or four.
    fn color(self, field: &'static str) -> Result<Color, SceneError> {
        let [r, g, b, a] = if self.bytes.len() == 12 {
            let [r, g, b] = self.numbers(field)?;
            [r, g, b, 1.0]
        } else {
            self.numbers(field)?
        };
        if [r, g, b, a].iter().any(|c| !(0.0..=1.0).contains(c)) {
            return Err(self.error(SceneErrorKind::OutOfRange { field }));
        }
        Ok(Color { r, g, b, a })
    }

    /// The next byte, as yes or no.
    fn flag(&mut self, field: &'static str) -> Result<bool, SceneError> {
        let byte = self.take(1)?;
        match byte.bytes {
            [0] => Ok(false),
            [1] => Ok(true),
            _ => Err(byte.error(SceneErrorKind::BadValue { field })),
        }
    }

    /// The whole value, as yes or no.
    fn only_flag(mut self, field: &'static str) -> Result<bool, SceneError> {
        if self.bytes.len() != 1 {
            return Err(self.error(SceneErrorKind::BadValue { field }));
        }
        self.flag(field)
    }

    /// The whole value, as a text of at most `limit` bytes.
    fn text(self, field: &'static str, limit: usize) -> Result<&'a str, SceneError> {
        let bytes = self.bytes.len();
        if bytes > limit {
            return Err(self.error(SceneErrorKind::TooLong {
                field,
                bytes,
                limit,
            }));
        }
        core::str::from_utf8(self.bytes)
            .map_err(|_| self.error(SceneErrorKind::InvalidUtf8 { field }))
    }
}

/// A record, or a field of one.
#[derive(Clone, Copy, Debug)]
struct Item<'a> {
    /// The offset of its tag.
    at: usize,
    tag: u32,
    value: Reader<'a>,
}

impl<'a> Item<'a> {
    /// Says which part of the scene it is.
    fn is(&mut self, part: ScenePart) {
        self.value.part = part;
    }

    /// Where it starts, for an error about it.
    fn start(&self) -> Reader<'static> {
        Reader {
            bytes: &[],
            base: self.at,
            part: self.value.part,
        }
    }

    /// An error at its tag.
    fn error(&self, kind: SceneErrorKind) -> SceneError {
        self.start().error(kind)
    }

    /// Its payload, as fields.
    fn fields(self) -> Fields<'a> {
        Fields {
            rest: self.value,
            last: None,
        }
    }

    /// Passes over a field this reader does not know, if it may.
    fn skip(self) -> Result<(), SceneError> {
        if skippable(self.tag) {
            Ok(())
        } else {
            Err(self.error(SceneErrorKind::UnknownField { tag: self.tag }))
        }
    }
}

/// The fields of a record not read yet.
struct Fields<'a> {
    rest: Reader<'a>,
    last: Option<u32>,
}

impl<'a> Fields<'a> {
    /// The next, whose tag is above that of the one before it.
    fn next(&mut self) -> Result<Option<Item<'a>>, SceneError> {
        if self.rest.bytes.is_empty() {
            return Ok(None);
        }
        let field = self.rest.item()?;
        if self.last.is_some_and(|last| field.tag <= last) {
            return Err(field.error(SceneErrorKind::FieldsOutOfOrder { tag: field.tag }));
        }
        self.last = Some(field.tag);
        Ok(Some(field))
    }
}
