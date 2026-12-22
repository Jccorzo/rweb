//! glTF 2.0 loading: `.glb`, and `.gltf` with embedded (`data:`) buffers and images.
//!
//! The input is hostile. [`load`] never touches the network or the file system (a URI that is
//! not a `data:` URI is an error: the embedder fetches bytes and passes them in), and checks,
//! in order:
//!
//! 1. the file size, then the GLB container (header, chunk lengths, alignment) with checked
//!    arithmetic;
//! 2. the JSON, **before** it is deserialized, with a scan that allocates nothing: size,
//!    nesting depth, the total number of values, and the length of every top-level array
//!    (nodes, meshes, accessors, ...), so deserializing allocates a bounded amount;
//! 3. everything rweb reads, by itself, with checked bounds: every index (nodes, meshes,
//!    accessors, views, buffers, materials, textures, images, samplers), buffers (lengths,
//!    `data:` URIs), buffer views and accessors (offset, stride, count, component type and size,
//!    within the view and the buffer), index values (below the vertex count), vertex and
//!    triangle counts, the node graph (every node at most one parent, no cycles, depth
//!    bounded), mesh instances;
//! 4. images when they are decoded ([`decode_image`]): format sniffed (PNG or JPEG only),
//!    dimensions read from the header and bounded before any pixel is decoded, the decoder's
//!    allocation bounded, and a panic inside a decoder caught.
//!
//! Everything decoded is charged to the GPU quota ([`GpuAccount`]) before it is kept:
//! geometry when the model is loaded, each image when it is decoded. A model over budget is an
//! error ([`LoadError::Quota`]), not a partial model.
//!
//! Supported: triangle-list primitives with positions, normals (computed when missing),
//! first texture coordinates (float, or normalized 8/16-bit), and 8/16/32-bit indices (or
//! none); nodes with matrices or TRS; meshes used by several nodes become instances of one
//! mesh; PBR metallic-roughness materials with base color, metallic-roughness, normal,
//! occlusion and emissive textures, their factors, alpha mode (opaque, mask, blend) and
//! double-sidedness; samplers' wrap modes and filters. Not supported (ignored): skins,
//! animations, morph targets, cameras, lights in the file, vertex colors, sparse accessors,
//! texture transforms, texture coordinate sets other than the first, non-triangle modes.

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};

use glam::{Mat4, Vec3};

use crate::bvh::{Aabb, Bvh};
use crate::quota::{
    BufferKind, GpuAccount, GpuAlloc, QuotaError, Reservation, TextureFormat, TextureUse,
};

/// Bounds on what one model may contain. [`GltfLimits::DEFAULT`] is what pages get.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct GltfLimits {
    /// Largest file.
    pub max_file_bytes: usize,
    /// Largest JSON part.
    pub max_json_bytes: usize,
    /// Deepest JSON nesting.
    pub max_json_depth: usize,
    /// Most JSON values (objects, arrays, strings, numbers, literals).
    pub max_json_values: usize,
    /// Most entries of any top-level array except those below.
    pub max_array: usize,
    /// Most nodes.
    pub max_nodes: usize,
    /// Most meshes.
    pub max_meshes: usize,
    /// Most primitives over all meshes.
    pub max_primitives: usize,
    /// Most buffers.
    pub max_buffers: usize,
    /// Most textures, and most images.
    pub max_textures: usize,
    /// Most vertices in one primitive.
    pub max_vertices: usize,
    /// Most vertices over the whole model.
    pub max_total_vertices: usize,
    /// Most triangles over the whole model, instances counted once.
    pub max_total_triangles: usize,
    /// Most mesh instances (node references to meshes, through the node graph).
    pub max_instances: usize,
    /// Deepest node.
    pub max_node_depth: usize,
    /// Widest or tallest texture.
    pub max_texture_dim: u32,
}

impl GltfLimits {
    /// 32 MiB files with up to 2 MiB of JSON (depth 64, 200,000 values, arrays of 4,096),
    /// 4,096 nodes, 256 meshes, 1,024 primitives, 16 buffers, 64 textures, 1,000,000 vertices
    /// per primitive and 2,000,000 in all, 2,000,000 triangles, 16,384 instances, node depth
    /// 32, textures up to 4,096 × 4,096.
    pub const DEFAULT: Self = Self {
        max_file_bytes: 32 * 1024 * 1024,
        max_json_bytes: 2 * 1024 * 1024,
        max_json_depth: 64,
        max_json_values: 200_000,
        max_array: 4096,
        max_nodes: 4096,
        max_meshes: 256,
        max_primitives: 1024,
        max_buffers: 16,
        max_textures: 64,
        max_vertices: 1_000_000,
        max_total_vertices: 2_000_000,
        max_total_triangles: 2_000_000,
        max_instances: 16_384,
        max_node_depth: 32,
        max_texture_dim: 4096,
    };

    /// With a different file size bound.
    #[must_use]
    pub const fn with_max_file_bytes(mut self, n: usize) -> Self {
        self.max_file_bytes = n;
        self
    }

    /// With a different texture dimension bound.
    #[must_use]
    pub const fn with_max_texture_dim(mut self, n: u32) -> Self {
        self.max_texture_dim = n;
        self
    }
}

impl Default for GltfLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Why a model did not load.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadError {
    /// Over a [`GltfLimits`] bound.
    Limit(String),
    /// Not a well-formed glTF file.
    Malformed(String),
    /// Something rweb does not load (an external URI, an image format).
    Unsupported(String),
    /// The GPU memory quota refused it.
    Quota(QuotaError),
    /// The embedder could not fetch it.
    Fetch(String),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Limit(m) => write!(f, "model too large: {m}"),
            Self::Malformed(m) => write!(f, "malformed model: {m}"),
            Self::Unsupported(m) => write!(f, "unsupported model: {m}"),
            Self::Quota(e) => write!(f, "{e}"),
            Self::Fetch(m) => write!(f, "model could not be fetched: {m}"),
        }
    }
}

impl std::error::Error for LoadError {}

impl From<QuotaError> for LoadError {
    fn from(e: QuotaError) -> Self {
        Self::Quota(e)
    }
}

fn limit(msg: impl Into<String>) -> LoadError {
    LoadError::Limit(msg.into())
}

fn malformed(msg: impl Into<String>) -> LoadError {
    LoadError::Malformed(msg.into())
}

/// One vertex as the renderer draws it (32 bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(C)]
pub struct Vertex {
    /// Position.
    pub position: [f32; 3],
    /// Unit normal.
    pub normal: [f32; 3],
    /// First texture coordinates.
    pub uv: [f32; 2],
}

impl Vertex {
    /// Bytes per vertex.
    pub const BYTES: u64 = 32;
}

/// A content hash (BLAKE3 of a model's bytes): how models are shared and kept across scene
/// updates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContentHash(pub [u8; 32]);

impl ContentHash {
    /// The hash of `bytes`.
    pub fn of(bytes: &[u8]) -> Self {
        Self(*blake3::hash(bytes).as_bytes())
    }
}

/// How a material's alpha is used.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AlphaMode {
    /// Opaque.
    Opaque,
    /// Cut out below the cutoff.
    Mask(f32),
    /// Blended (drawn after opaque geometry).
    Blend,
}

/// A texture reference in a material.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextureRef {
    /// The image (index into [`ModelData::images`]).
    pub image: usize,
    /// How it is sampled.
    pub sampler: SamplerDesc,
}

/// Wrap modes and filters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct SamplerDesc {
    /// Repeat (`0`), mirrored repeat (`1`) or clamp (`2`) along U.
    pub wrap_u: u8,
    /// The same along V.
    pub wrap_v: u8,
    /// Nearest magnification.
    pub mag_nearest: bool,
    /// Nearest minification.
    pub min_nearest: bool,
}

/// A PBR metallic-roughness material.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    /// Base color factor (linear RGBA).
    pub base_color: [f32; 4],
    /// Base color texture (sRGB).
    pub base_color_texture: Option<TextureRef>,
    /// Metallic factor.
    pub metallic: f32,
    /// Roughness factor.
    pub roughness: f32,
    /// Metallic (blue) and roughness (green) texture.
    pub metallic_roughness_texture: Option<TextureRef>,
    /// Normal map and its scale.
    pub normal_texture: Option<(TextureRef, f32)>,
    /// Occlusion map (red) and its strength.
    pub occlusion_texture: Option<(TextureRef, f32)>,
    /// Emissive factor (linear RGB).
    pub emissive: [f32; 3],
    /// Emissive texture (sRGB).
    pub emissive_texture: Option<TextureRef>,
    /// Alpha mode.
    pub alpha: AlphaMode,
    /// Whether back faces are drawn.
    pub double_sided: bool,
}

impl Default for Material {
    /// What a primitive without a material is drawn with: white, fully rough, not metallic
    /// (glTF's own default is metallic; a plain grey-white surface reads better).
    fn default() -> Self {
        Self {
            base_color: [1.0; 4],
            base_color_texture: None,
            metallic: 0.0,
            roughness: 1.0,
            metallic_roughness_texture: None,
            normal_texture: None,
            occlusion_texture: None,
            emissive: [0.0; 3],
            emissive_texture: None,
            alpha: AlphaMode::Opaque,
            double_sided: false,
        }
    }
}

/// One drawable piece of a mesh.
#[derive(Debug)]
pub struct Primitive {
    /// Positions (kept for picking).
    pub positions: Vec<[f32; 3]>,
    /// Triangle indices into the vertices.
    pub indices: Vec<u32>,
    /// The vertices, until uploaded.
    pub vertices: Option<Vec<Vertex>>,
    /// The material (index into [`ModelData::materials`]), or the default.
    pub material: Option<usize>,
    /// The picking tree.
    pub bvh: Bvh,
    /// Bounds in mesh space.
    pub bounds: Aabb,
    /// The GPU memory reserved for its vertex and index buffers, until they are created.
    pub reserved: Option<(Reservation, Reservation)>,
}

/// A mesh.
#[derive(Debug, Default)]
pub struct Mesh {
    /// Its primitives.
    pub primitives: Vec<Primitive>,
}

/// One place a mesh is drawn: the mesh and its world matrix in the model.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeshInstance {
    /// The mesh.
    pub mesh: usize,
    /// Model-space transform.
    pub matrix: Mat4,
}

/// An image of the model: its encoded bytes until decoded, then pixels until uploaded.
#[derive(Debug)]
pub enum ImageState {
    /// Not decoded yet.
    Pending {
        /// The encoded bytes.
        bytes: Vec<u8>,
    },
    /// Decoded: RGBA8 pixels and the GPU memory reserved for them.
    Decoded(DecodedImage),
    /// Uploaded (the pixels are on the GPU only).
    Uploaded {
        /// Width.
        width: u32,
        /// Height.
        height: u32,
    },
    /// Decoding failed; materials using it fall back to their factors.
    Failed(LoadError),
}

/// Decoded pixels.
#[derive(Debug)]
pub struct DecodedImage {
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
    /// RGBA8, row-major, top row first.
    pub rgba: Vec<u8>,
    /// The GPU memory reserved for its texture.
    pub reserved: Reservation,
}

/// A loaded model: geometry and materials ready to draw, images decoding.
#[derive(Debug)]
pub struct ModelData {
    /// Hash of the bytes it was loaded from.
    pub content: ContentHash,
    /// Meshes.
    pub meshes: Vec<Mesh>,
    /// Materials.
    pub materials: Vec<Material>,
    /// Images.
    pub images: Vec<ImageState>,
    /// Where meshes are drawn.
    pub instances: Vec<MeshInstance>,
    /// Bounds of every instance, in model space.
    pub bounds: Aabb,
}

impl ModelData {
    /// Images still to decode.
    pub fn pending_images(&self) -> usize {
        self.images
            .iter()
            .filter(|i| matches!(i, ImageState::Pending { .. }))
            .count()
    }

    /// Decodes the next pending image (charging it to `account`); returns whether one was
    /// decoded (or failed). A failure leaves that image failed and the model usable.
    pub fn decode_next_image(&mut self, limits: &GltfLimits, account: &GpuAccount) -> bool {
        let Some(slot) = self
            .images
            .iter_mut()
            .find(|i| matches!(i, ImageState::Pending { .. }))
        else {
            return false;
        };
        let ImageState::Pending { bytes } = std::mem::replace(
            slot,
            ImageState::Uploaded {
                width: 0,
                height: 0,
            },
        ) else {
            return false;
        };
        *slot = match decode_image(&bytes, limits, account) {
            Ok(d) => ImageState::Decoded(d),
            Err(e) => ImageState::Failed(e),
        };
        true
    }

    /// Triangles in all primitives (instances counted once).
    pub fn triangle_count(&self) -> usize {
        self.meshes
            .iter()
            .flat_map(|m| &m.primitives)
            .map(|p| p.indices.len() / 3)
            .sum()
    }
}

// --- GLB container -----------------------------------------------------------------------------

const GLB_MAGIC: &[u8; 4] = b"glTF";
const CHUNK_JSON: u32 = 0x4E4F_534A;
const CHUNK_BIN: u32 = 0x004E_4942;

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// The JSON and BIN chunks of a `.glb`.
fn split_glb(bytes: &[u8]) -> Result<(&[u8], Option<&[u8]>), LoadError> {
    let version = u32_at(bytes, 4).ok_or_else(|| malformed("truncated GLB header"))?;
    if version != 2 {
        return Err(LoadError::Unsupported(format!("GLB version {version}")));
    }
    let total = u32_at(bytes, 8).ok_or_else(|| malformed("truncated GLB header"))? as usize;
    if total < 12 || total > bytes.len() {
        return Err(malformed(format!(
            "the GLB header says {total} bytes; the file has {}",
            bytes.len()
        )));
    }
    let body = &bytes[..total];
    let mut at = 12usize;
    let mut json = None;
    let mut bin = None;
    while at < body.len() {
        let len = u32_at(body, at).ok_or_else(|| malformed("truncated GLB chunk header"))? as usize;
        let kind = u32_at(body, at + 4).ok_or_else(|| malformed("truncated GLB chunk header"))?;
        let start = at + 8;
        let end = start
            .checked_add(len)
            .filter(|e| *e <= body.len())
            .ok_or_else(|| malformed("a GLB chunk runs past the end of the file"))?;
        let data = &body[start..end];
        match kind {
            CHUNK_JSON if json.is_none() => json = Some(data),
            CHUNK_JSON => return Err(malformed("two JSON chunks")),
            CHUNK_BIN if bin.is_none() && json.is_some() => bin = Some(data),
            CHUNK_BIN => return Err(malformed("a BIN chunk out of place")),
            _ => {} // Unknown chunks are skipped, as the format says.
        }
        // Chunks are 4-byte aligned.
        at = end.checked_add(3).map(|e| e & !3).unwrap_or(usize::MAX);
    }
    let json = json.ok_or_else(|| malformed("no JSON chunk"))?;
    Ok((json, bin))
}

// --- JSON pre-scan -----------------------------------------------------------------------------

/// The top-level arrays whose length is bounded, and by which limit.
fn array_limit(key: &[u8], l: &GltfLimits) -> usize {
    match key {
        b"nodes" => l.max_nodes,
        b"meshes" => l.max_meshes,
        b"buffers" => l.max_buffers,
        b"textures" | b"images" | b"samplers" => l.max_textures,
        _ => l.max_array,
    }
}

/// Checks size, depth, value count and top-level array lengths of `json` without allocating.
pub fn scan_json(json: &[u8], l: &GltfLimits) -> Result<(), LoadError> {
    if json.len() > l.max_json_bytes {
        return Err(limit(format!(
            "{} bytes of JSON; at most {} are allowed",
            json.len(),
            l.max_json_bytes
        )));
    }
    // Per level: whether it is an object, and whether a key is expected next.
    let mut stack: Vec<(bool, bool)> = Vec::new();
    let mut values = 0usize;
    // The top-level key being read, and the length of its array if it is one.
    let mut key: &[u8] = &[];
    let mut top_count = 0usize;
    let mut i = 0usize;
    let n = json.len();
    let mut value_start = |stack: &Vec<(bool, bool)>, top_count: &mut usize, key: &[u8]| {
        values += 1;
        if values > l.max_json_values {
            return Err(limit(format!(
                "more than {} JSON values",
                l.max_json_values
            )));
        }
        if stack.len() == 2 && !stack[1].0 {
            *top_count += 1;
            let max = array_limit(key, l);
            if *top_count > max {
                return Err(limit(format!(
                    "more than {max} entries in `{}`",
                    String::from_utf8_lossy(key)
                )));
            }
        }
        Ok(())
    };
    while i < n {
        let c = json[i];
        match c {
            b' ' | b'\t' | b'\n' | b'\r' | b',' | b':' => {
                if c == b','
                    && let Some(top) = stack.last_mut()
                    && top.0
                {
                    top.1 = true;
                }
                i += 1;
            }
            b'{' | b'[' => {
                let is_key = stack.last().is_some_and(|t| t.0 && t.1);
                if is_key {
                    return Err(malformed("a JSON key that is not a string"));
                }
                value_start(&stack, &mut top_count, key)?;
                if stack.len() >= l.max_json_depth {
                    return Err(limit(format!(
                        "JSON nested deeper than {}",
                        l.max_json_depth
                    )));
                }
                if stack.len() == 1 {
                    top_count = 0;
                }
                stack.push((c == b'{', c == b'{'));
                i += 1;
            }
            b'}' | b']' => {
                if stack.pop().is_none() {
                    return Err(malformed("unbalanced JSON"));
                }
                i += 1;
            }
            b'"' => {
                let start = i + 1;
                i += 1;
                while i < n && json[i] != b'"' {
                    if json[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                if i >= n {
                    return Err(malformed("unterminated JSON string"));
                }
                let s = &json[start..i];
                i += 1;
                match stack.last_mut() {
                    Some(top) if top.0 && top.1 => {
                        top.1 = false;
                        if stack.len() == 1 {
                            key = s;
                        }
                    }
                    _ => value_start(&stack, &mut top_count, key)?,
                }
            }
            _ => {
                // A number or literal: up to the next delimiter.
                value_start(&stack, &mut top_count, key)?;
                while i < n
                    && !matches!(
                        json[i],
                        b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r' | b':'
                    )
                {
                    i += 1;
                }
            }
        }
    }
    if !stack.is_empty() {
        return Err(malformed("unbalanced JSON"));
    }
    Ok(())
}

// --- data: URIs --------------------------------------------------------------------------------

/// The bytes of a `data:...;base64,` URI, at most `max` of them.
fn data_uri(uri: &str, max: usize) -> Result<Vec<u8>, LoadError> {
    let Some(rest) = uri.strip_prefix("data:") else {
        return Err(LoadError::Unsupported(
            "an external URI: models must embed their buffers and images (the page's embedder \
             fetches the model file itself; the loader never fetches)"
                .into(),
        ));
    };
    let (_, b64) = rest
        .split_once(";base64,")
        .ok_or_else(|| LoadError::Unsupported("a `data:` URI that is not base64".into()))?;
    if b64.len() / 4 * 3 > max {
        return Err(limit("an embedded buffer larger than the file limit"));
    }
    base64_decode(b64.as_bytes()).ok_or_else(|| malformed("invalid base64 in a `data:` URI"))
}

fn base64_decode(s: &[u8]) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    }
    let s: Vec<u8> = s
        .iter()
        .copied()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let s = s
        .strip_suffix(b"==")
        .or_else(|| s.strip_suffix(b"="))
        .unwrap_or(&s);
    let mut out = Vec::with_capacity(s.len() / 4 * 3 + 3);
    for chunk in s.chunks(4) {
        let mut acc = 0u32;
        for (k, c) in chunk.iter().enumerate() {
            acc |= val(*c)? << (18 - 6 * k);
        }
        match chunk.len() {
            4 => out.extend([(acc >> 16) as u8, (acc >> 8) as u8, acc as u8]),
            3 => out.extend([(acc >> 16) as u8, (acc >> 8) as u8]),
            2 => out.push((acc >> 16) as u8),
            _ => return None,
        }
    }
    Some(out)
}

// --- The document ------------------------------------------------------------------------------

/// The parts of a glTF document rweb reads. Unknown fields are ignored; every index is a plain
/// number checked where it is used.
mod doc {
    use std::collections::BTreeMap;

    use serde::Deserialize;

    #[derive(Debug, Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct Root {
        pub asset: Asset,
        pub extensions_required: Vec<String>,
        pub scene: Option<usize>,
        pub scenes: Vec<Scene>,
        pub nodes: Vec<Node>,
        pub meshes: Vec<Mesh>,
        pub accessors: Vec<Accessor>,
        pub buffer_views: Vec<BufferView>,
        pub buffers: Vec<Buffer>,
        pub materials: Vec<Material>,
        pub textures: Vec<Texture>,
        pub images: Vec<Image>,
        pub samplers: Vec<Sampler>,
    }

    #[derive(Debug, Default, Deserialize)]
    #[serde(default)]
    pub struct Asset {
        pub version: String,
    }

    #[derive(Debug, Default, Deserialize)]
    #[serde(default)]
    pub struct Scene {
        pub nodes: Vec<usize>,
    }

    #[derive(Debug, Default, Deserialize)]
    #[serde(default)]
    pub struct Node {
        pub children: Vec<usize>,
        pub mesh: Option<usize>,
        pub matrix: Option<[f32; 16]>,
        pub translation: Option<[f32; 3]>,
        pub rotation: Option<[f32; 4]>,
        pub scale: Option<[f32; 3]>,
    }

    #[derive(Debug, Default, Deserialize)]
    #[serde(default)]
    pub struct Mesh {
        pub primitives: Vec<Primitive>,
    }

    #[derive(Debug, Default, Deserialize)]
    #[serde(default)]
    pub struct Primitive {
        pub attributes: BTreeMap<String, usize>,
        pub indices: Option<usize>,
        pub material: Option<usize>,
        pub mode: Option<u32>,
    }

    #[derive(Debug, Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct Accessor {
        pub buffer_view: Option<usize>,
        pub byte_offset: usize,
        pub component_type: u32,
        pub normalized: bool,
        pub count: usize,
        #[serde(rename = "type")]
        pub kind: String,
        pub sparse: Option<serde::de::IgnoredAny>,
    }

    #[derive(Debug, Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct BufferView {
        pub buffer: usize,
        pub byte_offset: usize,
        pub byte_length: usize,
        pub byte_stride: Option<usize>,
    }

    #[derive(Debug, Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct Buffer {
        pub byte_length: usize,
        pub uri: Option<String>,
    }

    #[derive(Debug, Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct Material {
        pub pbr_metallic_roughness: Pbr,
        pub normal_texture: Option<TextureInfo>,
        pub occlusion_texture: Option<TextureInfo>,
        pub emissive_texture: Option<TextureInfo>,
        pub emissive_factor: Option<[f32; 3]>,
        pub alpha_mode: Option<String>,
        pub alpha_cutoff: Option<f32>,
        pub double_sided: bool,
    }

    #[derive(Debug, Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct Pbr {
        pub base_color_factor: Option<[f32; 4]>,
        pub base_color_texture: Option<TextureInfo>,
        pub metallic_factor: Option<f32>,
        pub roughness_factor: Option<f32>,
        pub metallic_roughness_texture: Option<TextureInfo>,
    }

    /// A texture reference; `scale` is the normal map's, `strength` the occlusion map's.
    #[derive(Debug, Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct TextureInfo {
        pub index: usize,
        pub tex_coord: u32,
        pub scale: Option<f32>,
        pub strength: Option<f32>,
    }

    #[derive(Debug, Default, Deserialize)]
    #[serde(default)]
    pub struct Texture {
        pub source: Option<usize>,
        pub sampler: Option<usize>,
    }

    #[derive(Debug, Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct Image {
        pub uri: Option<String>,
        pub buffer_view: Option<usize>,
    }

    #[derive(Debug, Default, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct Sampler {
        pub mag_filter: Option<u32>,
        pub min_filter: Option<u32>,
        pub wrap_s: Option<u32>,
        pub wrap_t: Option<u32>,
    }
}

/// `list[i]`, or an error naming what was missing.
fn at<'a, T>(list: &'a [T], i: usize, what: &str) -> Result<&'a T, LoadError> {
    list.get(i)
        .ok_or_else(|| malformed(format!("{what} {i} does not exist")))
}

// --- Accessors ---------------------------------------------------------------------------------

/// Component type sizes, by glTF's codes.
fn component_size(code: u32) -> Option<usize> {
    match code {
        5120 | 5121 => Some(1),
        5122 | 5123 => Some(2),
        5125 | 5126 => Some(4),
        _ => None,
    }
}

fn components(kind: &str) -> Option<usize> {
    match kind {
        "SCALAR" => Some(1),
        "VEC2" => Some(2),
        "VEC3" => Some(3),
        "VEC4" | "MAT2" => Some(4),
        "MAT3" => Some(9),
        "MAT4" => Some(16),
        _ => None,
    }
}

/// The bytes accessor `index` covers (from its first element) and its stride, after checking
/// every bound, and its component type code.
fn accessor_bytes<'b>(
    root: &doc::Root,
    buffers: &'b [Vec<u8>],
    index: usize,
    want_components: usize,
    max_count: usize,
) -> Result<(&'b [u8], usize, u32, usize), LoadError> {
    let a = at(&root.accessors, index, "accessor")?;
    if a.sparse.is_some() {
        return Err(LoadError::Unsupported("sparse accessors".into()));
    }
    let n = components(&a.kind)
        .ok_or_else(|| malformed(format!("accessor {index} has type `{}`", a.kind)))?;
    if n != want_components {
        return Err(malformed(format!(
            "accessor {index} has {n} components; {want_components} expected"
        )));
    }
    let comp = component_size(a.component_type).ok_or_else(|| {
        malformed(format!(
            "accessor {index} has component type {}",
            a.component_type
        ))
    })?;
    let elem = n * comp;
    let count = a.count;
    if count > max_count {
        return Err(limit(format!("accessor {index} has {count} elements")));
    }
    let view_index = a
        .buffer_view
        .ok_or_else(|| LoadError::Unsupported(format!("accessor {index} has no buffer view")))?;
    let view = at(&root.buffer_views, view_index, "buffer view")?;
    let buf = buffers
        .get(view.buffer)
        .ok_or_else(|| malformed(format!("buffer {} does not exist", view.buffer)))?;
    let stride = view.byte_stride.unwrap_or(elem);
    if stride < elem || stride > 252 {
        return Err(malformed(format!(
            "accessor {index} has stride {stride} for {elem}-byte elements"
        )));
    }
    let view_end = view
        .byte_offset
        .checked_add(view.byte_length)
        .filter(|e| *e <= buf.len())
        .ok_or_else(|| malformed(format!("buffer view {view_index} runs past its buffer")))?;
    if count == 0 {
        return Ok((&[], stride, a.component_type, n));
    }
    let span = (count - 1)
        .checked_mul(stride)
        .and_then(|x| x.checked_add(elem))
        .ok_or_else(|| malformed("accessor size overflows"))?;
    let start = view.byte_offset.checked_add(a.byte_offset);
    let end = start.and_then(|s| s.checked_add(span));
    match (start, end) {
        (Some(s), Some(e)) if e <= view_end => Ok((&buf[s..e], stride, a.component_type, n)),
        _ => Err(malformed(format!(
            "accessor {index} runs past its buffer view"
        ))),
    }
}

/// Reads accessor `index` as `N`-component floats, applying normalization.
fn read_floats<const N: usize>(
    root: &doc::Root,
    buffers: &[Vec<u8>],
    index: usize,
    max_count: usize,
) -> Result<Vec<[f32; N]>, LoadError> {
    let (bytes, stride, ty, _) = accessor_bytes(root, buffers, index, N, max_count)?;
    let normalized = root.accessors[index].normalized;
    if ty != 5126 && !(normalized && matches!(ty, 5120..=5123)) {
        return Err(malformed(format!(
            "accessor {index} has an unsupported component type"
        )));
    }
    let comp = component_size(ty).unwrap_or(4);
    let count = root.accessors[index].count;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let mut v = [0.0f32; N];
        for (k, slot) in v.iter_mut().enumerate() {
            let p = i * stride + k * comp;
            let b = &bytes[p..p + comp];
            *slot = match ty {
                5126 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                5121 => f32::from(b[0]) / 255.0,
                5120 => (f32::from(b[0] as i8) / 127.0).max(-1.0),
                5123 => f32::from(u16::from_le_bytes([b[0], b[1]])) / 65535.0,
                _ => (f32::from(i16::from_le_bytes([b[0], b[1]])) / 32767.0).max(-1.0),
            };
        }
        out.push(v);
    }
    Ok(out)
}

fn read_indices(
    root: &doc::Root,
    buffers: &[Vec<u8>],
    index: usize,
    vertex_count: usize,
    max_count: usize,
) -> Result<Vec<u32>, LoadError> {
    let (bytes, stride, ty, _) = accessor_bytes(root, buffers, index, 1, max_count)?;
    let comp = match ty {
        5121 => 1,
        5123 => 2,
        5125 => 4,
        _ => return Err(malformed("indices must be unsigned integers")),
    };
    let count = root.accessors[index].count;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let b = &bytes[i * stride..i * stride + comp];
        let v = match comp {
            1 => u32::from(b[0]),
            2 => u32::from(u16::from_le_bytes([b[0], b[1]])),
            _ => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        };
        if v as usize >= vertex_count {
            return Err(malformed(format!(
                "index {v} with only {vertex_count} vertices"
            )));
        }
        out.push(v);
    }
    Ok(out)
}

// --- Loading -----------------------------------------------------------------------------------

/// Loads a model from `bytes` (a `.glb` or a `.gltf` with embedded data), charging its
/// geometry to `account`. Images are left pending: decode them with
/// [`ModelData::decode_next_image`].
pub fn load(
    bytes: &[u8],
    limits: &GltfLimits,
    account: &GpuAccount,
) -> Result<ModelData, LoadError> {
    if bytes.len() > limits.max_file_bytes {
        return Err(limit(format!(
            "{} bytes; at most {} are allowed",
            bytes.len(),
            limits.max_file_bytes
        )));
    }
    let content = ContentHash::of(bytes);
    let (json, bin) = if bytes.starts_with(GLB_MAGIC) {
        split_glb(bytes)?
    } else {
        (bytes, None)
    };
    scan_json(json, limits)?;
    let root: doc::Root =
        serde_json::from_slice(json).map_err(|e| malformed(format!("JSON: {e}")))?;
    if !root.asset.version.starts_with("2.") {
        return Err(LoadError::Unsupported(format!(
            "glTF version `{}` (2.x is supported)",
            root.asset.version
        )));
    }
    if let Some(ext) = root.extensions_required.first() {
        return Err(LoadError::Unsupported(format!(
            "the required extension `{ext}`"
        )));
    }

    // Counts the scan could not see.
    let primitives: usize = root.meshes.iter().map(|m| m.primitives.len()).sum();
    if primitives > limits.max_primitives {
        return Err(limit(format!("{primitives} primitives")));
    }

    // Buffers.
    let mut buffers: Vec<Vec<u8>> = Vec::with_capacity(root.buffers.len());
    for (i, b) in root.buffers.iter().enumerate() {
        let data = match &b.uri {
            None => bin
                .ok_or_else(|| malformed("a buffer refers to a missing BIN chunk"))?
                .to_vec(),
            Some(uri) => data_uri(uri, limits.max_file_bytes)?,
        };
        if data.len() < b.byte_length {
            return Err(malformed(format!(
                "buffer {i} has {} bytes; it says {}",
                data.len(),
                b.byte_length
            )));
        }
        buffers.push(data);
    }

    // Images: encoded bytes, decoded later.
    let mut images = Vec::with_capacity(root.images.len());
    for img in &root.images {
        let bytes = match (&img.buffer_view, &img.uri) {
            (Some(v), _) => {
                let view = at(&root.buffer_views, *v, "buffer view")?;
                let buf = buffers
                    .get(view.buffer)
                    .ok_or_else(|| malformed(format!("buffer {} does not exist", view.buffer)))?;
                let end = view
                    .byte_offset
                    .checked_add(view.byte_length)
                    .filter(|e| *e <= buf.len())
                    .ok_or_else(|| malformed("an image's buffer view runs past its buffer"))?;
                buf[view.byte_offset..end].to_vec()
            }
            (None, Some(uri)) => data_uri(uri, limits.max_file_bytes)?,
            (None, None) => return Err(malformed("an image with neither a URI nor a buffer view")),
        };
        images.push(ImageState::Pending { bytes });
    }

    let texture_ref = |info: &Option<doc::TextureInfo>| -> Result<Option<TextureRef>, LoadError> {
        let Some(info) = info else {
            return Ok(None);
        };
        let t = at(&root.textures, info.index, "texture")?;
        let Some(source) = t.source else {
            return Ok(None);
        };
        if source >= root.images.len() {
            return Err(malformed(format!("image {source} does not exist")));
        }
        if info.tex_coord != 0 {
            // Only the first coordinate set is read: the material uses its factors.
            return Ok(None);
        }
        let s = match t.sampler {
            Some(i) => Some(at(&root.samplers, i, "sampler")?),
            None => None,
        };
        let wrap = |w: Option<u32>| match w {
            Some(33648) => 1,
            Some(33071) => 2,
            _ => 0,
        };
        Ok(Some(TextureRef {
            image: source,
            sampler: SamplerDesc {
                wrap_u: wrap(s.and_then(|s| s.wrap_s)),
                wrap_v: wrap(s.and_then(|s| s.wrap_t)),
                mag_nearest: s.and_then(|s| s.mag_filter) == Some(9728),
                min_nearest: matches!(s.and_then(|s| s.min_filter), Some(9728 | 9984 | 9986)),
            },
        }))
    };
    let unit = |x: Option<f32>, default: f32| match x {
        Some(x) if x.is_finite() => x.clamp(0.0, 1.0),
        _ => default,
    };
    let mut materials = Vec::with_capacity(root.materials.len());
    for m in &root.materials {
        let pbr = &m.pbr_metallic_roughness;
        let bc = pbr.base_color_factor.unwrap_or([1.0; 4]);
        let em = m.emissive_factor.unwrap_or([0.0; 3]);
        materials.push(Material {
            base_color: bc.map(|x| unit(Some(x), 0.0)),
            base_color_texture: texture_ref(&pbr.base_color_texture)?,
            metallic: unit(pbr.metallic_factor, 1.0),
            roughness: unit(pbr.roughness_factor, 1.0),
            metallic_roughness_texture: texture_ref(&pbr.metallic_roughness_texture)?,
            normal_texture: texture_ref(&m.normal_texture)?.map(|t| {
                let s = m
                    .normal_texture
                    .as_ref()
                    .and_then(|n| n.scale)
                    .unwrap_or(1.0);
                (
                    t,
                    if s.is_finite() {
                        s.clamp(-10.0, 10.0)
                    } else {
                        1.0
                    },
                )
            }),
            occlusion_texture: texture_ref(&m.occlusion_texture)?.map(|t| {
                let s = m.occlusion_texture.as_ref().and_then(|o| o.strength);
                (t, unit(s, 1.0))
            }),
            emissive: em.map(|x| {
                if x.is_finite() {
                    x.clamp(0.0, 1000.0)
                } else {
                    0.0
                }
            }),
            emissive_texture: texture_ref(&m.emissive_texture)?,
            alpha: match m.alpha_mode.as_deref() {
                Some("MASK") => AlphaMode::Mask(unit(m.alpha_cutoff, 0.5)),
                Some("BLEND") => AlphaMode::Blend,
                _ => AlphaMode::Opaque,
            },
            double_sided: m.double_sided,
        });
    }

    // Meshes.
    let mut total_vertices = 0usize;
    let mut total_triangles = 0usize;
    let mut meshes = Vec::with_capacity(root.meshes.len());
    for mesh in &root.meshes {
        let mut out = Mesh::default();
        for prim in &mesh.primitives {
            // 4 is TRIANGLES, the default; other modes are not drawn.
            if prim.mode.unwrap_or(4) != 4 {
                continue;
            }
            let Some(&pos) = prim.attributes.get("POSITION") else {
                continue;
            };
            if let Some(m) = prim.material
                && m >= materials.len()
            {
                return Err(malformed(format!("material {m} does not exist")));
            }
            let positions: Vec<[f32; 3]> =
                read_floats::<3>(&root, &buffers, pos, limits.max_vertices)?;
            if positions.iter().flatten().any(|x| !x.is_finite()) {
                return Err(malformed("a position that is not a finite number"));
            }
            let n = positions.len();
            total_vertices += n;
            if total_vertices > limits.max_total_vertices {
                return Err(limit(format!(
                    "more than {} vertices",
                    limits.max_total_vertices
                )));
            }
            let mut indices = match prim.indices {
                Some(a) => {
                    read_indices(&root, &buffers, a, n, limits.max_vertices.saturating_mul(3))?
                }
                None => (0..n as u32).collect(),
            };
            indices.truncate(indices.len() / 3 * 3);
            total_triangles += indices.len() / 3;
            if total_triangles > limits.max_total_triangles {
                return Err(limit(format!(
                    "more than {} triangles",
                    limits.max_total_triangles
                )));
            }
            let normals = match prim.attributes.get("NORMAL") {
                Some(&a) => {
                    let ns = read_floats::<3>(&root, &buffers, a, limits.max_vertices)?;
                    if ns.len() != n {
                        return Err(malformed("normals and positions differ in count"));
                    }
                    ns.into_iter()
                        .map(|v| {
                            let v = Vec3::from(v);
                            if v.is_finite() {
                                v.normalize_or(Vec3::Y)
                            } else {
                                Vec3::Y
                            }
                        })
                        .collect()
                }
                None => smooth_normals(&positions, &indices),
            };
            let uvs = match prim.attributes.get("TEXCOORD_0") {
                Some(&a) => {
                    let t = read_floats::<2>(&root, &buffers, a, limits.max_vertices)?;
                    if t.len() != n {
                        return Err(malformed(
                            "texture coordinates and positions differ in count",
                        ));
                    }
                    t.into_iter()
                        .map(|v| {
                            if v[0].is_finite() && v[1].is_finite() {
                                v
                            } else {
                                [0.0; 2]
                            }
                        })
                        .collect()
                }
                None => vec![[0.0f32; 2]; n],
            };
            let vertices: Vec<Vertex> = (0..n)
                .map(|i| Vertex {
                    position: positions[i],
                    normal: normals[i].to_array(),
                    uv: uvs[i],
                })
                .collect();
            let vb = account.reserve(GpuAlloc::buffer(
                BufferKind::Vertex,
                (n as u64).max(1) * Vertex::BYTES,
            ))?;
            let ib = account.reserve(GpuAlloc::buffer(
                BufferKind::Index,
                (indices.len() as u64).max(1) * 4,
            ))?;
            let bvh = Bvh::build(&positions, &indices);
            let bounds = bvh.bounds();
            out.primitives.push(Primitive {
                positions,
                indices,
                vertices: Some(vertices),
                material: prim.material,
                bvh,
                bounds,
                reserved: Some((vb, ib)),
            });
        }
        meshes.push(out);
    }

    let instances = mesh_instances(&root, limits)?;
    let mut bounds = Aabb::EMPTY;
    for inst in &instances {
        for p in &meshes[inst.mesh].primitives {
            bounds.union(&p.bounds.transformed(&inst.matrix));
        }
    }
    Ok(ModelData {
        content,
        meshes,
        materials,
        images,
        instances,
        bounds,
    })
}

/// Vertex normals from the faces around each vertex (area-weighted).
fn smooth_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<Vec3> {
    let mut acc = vec![Vec3::ZERO; positions.len()];
    for t in indices.as_chunks::<3>().0 {
        let [a, b, c] = t.map(|i| Vec3::from(positions[i as usize]));
        let n = (b - a).cross(c - a);
        if n.is_finite() {
            for &i in t {
                acc[i as usize] += n;
            }
        }
    }
    acc.into_iter().map(|n| n.normalize_or(Vec3::Y)).collect()
}

/// A node's local matrix: its `matrix`, or translation × rotation × scale.
fn local_matrix(node: &doc::Node) -> Mat4 {
    if let Some(m) = node.matrix {
        return Mat4::from_cols_array(&m);
    }
    let t = Vec3::from(node.translation.unwrap_or([0.0; 3]));
    let r = glam::Quat::from_array(node.rotation.unwrap_or([0.0, 0.0, 0.0, 1.0]));
    let r = if r.is_finite() && r.length_squared() > 1e-12 {
        r.normalize()
    } else {
        glam::Quat::IDENTITY
    };
    let s = Vec3::from(node.scale.unwrap_or([1.0; 3]));
    Mat4::from_scale_rotation_translation(s, r, t)
}

/// Every mesh instance reachable from the scene's roots, with the node graph checked: each
/// node has at most one parent, there are no cycles, depth and instance count are bounded.
fn mesh_instances(root: &doc::Root, limits: &GltfLimits) -> Result<Vec<MeshInstance>, LoadError> {
    let n = root.nodes.len();
    let mut parent: Vec<Option<usize>> = vec![None; n];
    for (i, node) in root.nodes.iter().enumerate() {
        if let Some(m) = node.mesh
            && m >= root.meshes.len()
        {
            return Err(malformed(format!("mesh {m} does not exist")));
        }
        for &c in &node.children {
            if c >= n {
                return Err(malformed(format!("node {c} does not exist")));
            }
            if c == i || parent[c].is_some() {
                return Err(malformed(format!(
                    "node {c} has more than one parent (the node graph must be a forest)"
                )));
            }
            parent[c] = Some(i);
        }
    }
    // With one parent each, a cycle is a chain of parents that does not end within `n` steps.
    for start in 0..n {
        let mut at = start;
        let mut steps = 0;
        while let Some(p) = parent[at] {
            at = p;
            steps += 1;
            if steps > n {
                return Err(malformed("the node graph has a cycle"));
            }
        }
    }
    let scene = match root.scene {
        Some(s) => Some(at(&root.scenes, s, "scene")?),
        None => root.scenes.first(),
    };
    let roots: Vec<usize> = match scene {
        Some(s) => {
            if let Some(&bad) = s.nodes.iter().find(|i| **i >= n) {
                return Err(malformed(format!("node {bad} does not exist")));
            }
            s.nodes.clone()
        }
        None => (0..n).filter(|i| parent[*i].is_none()).collect(),
    };
    let mut out = Vec::new();
    // Explicit stack: (node, parent matrix, depth).
    let mut stack: Vec<(usize, Mat4, usize)> = roots
        .into_iter()
        .rev()
        .map(|r| (r, Mat4::IDENTITY, 1))
        .collect();
    let mut visited = vec![false; n];
    while let Some((i, m, depth)) = stack.pop() {
        if depth > limits.max_node_depth {
            return Err(limit(format!(
                "nodes nested deeper than {}",
                limits.max_node_depth
            )));
        }
        if std::mem::replace(&mut visited[i], true) {
            // A scene listing a node twice, or a root that is also a child.
            continue;
        }
        let node = &root.nodes[i];
        let world = m * local_matrix(node);
        if let Some(mesh) = node.mesh {
            if world.is_finite() {
                out.push(MeshInstance {
                    mesh,
                    matrix: world,
                });
            }
            if out.len() > limits.max_instances {
                return Err(limit(format!(
                    "more than {} mesh instances",
                    limits.max_instances
                )));
            }
        }
        for &c in &node.children {
            stack.push((c, world, depth + 1));
        }
    }
    Ok(out)
}

// --- Images ------------------------------------------------------------------------------------

/// What an image's first bytes say it is: a format this loader reads, and a size within its
/// limits. Read before anything is allocated for its pixels, so they can be charged first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageHead {
    format: image::ImageFormat,
    max: u32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

impl ImageHead {
    fn reader(
        bytes: &[u8],
        format: image::ImageFormat,
        max: u32,
    ) -> image::ImageReader<std::io::Cursor<&[u8]>> {
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(max);
        limits.max_image_height = Some(max);
        // The decoder's own buffers: the RGBA8 result plus as much again for conversion.
        limits.max_alloc = Some(u64::from(max) * u64::from(max) * 8);
        let mut r = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
        r.limits(limits);
        r
    }

    /// Reads it from `bytes`: a PNG or JPEG of at most [`GltfLimits::max_texture_dim`] pixels
    /// on each side.
    pub fn read(bytes: &[u8], limits: &GltfLimits) -> Result<Self, LoadError> {
        use image::ImageFormat;
        let format = image::guess_format(bytes)
            .ok()
            .filter(|f| matches!(f, ImageFormat::Png | ImageFormat::Jpeg))
            .ok_or_else(|| LoadError::Unsupported("an image that is not PNG or JPEG".into()))?;
        let max = limits.max_texture_dim;
        let (width, height) = guarded(|| {
            Self::reader(bytes, format, max)
                .into_dimensions()
                .map_err(|e| malformed(format!("image: {e}")))
        })?;
        if width == 0 || height == 0 || width > max || height > max {
            return Err(limit(format!(
                "a {width} × {height} image; at most {max} × {max}"
            )));
        }
        Ok(Self {
            format,
            max,
            width,
            height,
        })
    }

    /// The texture its pixels take, to charge an account with.
    pub fn alloc(&self) -> GpuAlloc {
        GpuAlloc::texture_2d(
            TextureFormat::Rgba8Unorm,
            self.width,
            self.height,
            TextureUse::Sampled,
        )
    }

    /// Decodes `bytes`, which it was read from, to RGBA8. Needs no account, so it may run on
    /// another thread than the one that charged it.
    pub fn decode(&self, bytes: &[u8]) -> Result<Vec<u8>, LoadError> {
        guarded(|| {
            let img = Self::reader(bytes, self.format, self.max)
                .decode()
                .map_err(|e| malformed(format!("image: {e}")))?;
            let rgba = img.into_rgba8();
            if rgba.width() != self.width || rgba.height() != self.height {
                return Err(malformed("an image whose size changed while decoding"));
            }
            Ok(rgba.into_raw())
        })
    }
}

/// Runs the image decoder, whose panics on a hostile input are errors.
fn guarded<T>(f: impl FnOnce() -> Result<T, LoadError>) -> Result<T, LoadError> {
    catch_unwind(AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err(malformed("the image decoder failed on this input")))
}

/// Decodes one image (PNG or JPEG) to RGBA8, bounded by `limits` and charged to `account`
/// before its pixels are kept.
pub fn decode_image(
    bytes: &[u8],
    limits: &GltfLimits,
    account: &GpuAccount,
) -> Result<DecodedImage, LoadError> {
    let head = ImageHead::read(bytes, limits)?;
    let reserved = account.reserve(head.alloc())?;
    Ok(DecodedImage {
        width: head.width,
        height: head.height,
        rgba: head.decode(bytes)?,
        reserved,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips_the_standard_alphabet() {
        assert_eq!(base64_decode(b"aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode(b"aGVsbG8h").unwrap(), b"hello!");
        assert_eq!(base64_decode(b"aGk").unwrap(), b"hi");
        assert!(base64_decode(b"a$==").is_none());
        assert!(base64_decode(b"a").is_none());
    }

    #[test]
    fn the_json_scan_bounds_depth_values_and_arrays() {
        let l = GltfLimits::DEFAULT;
        scan_json(br#"{"asset":{"version":"2.0"},"nodes":[{},{}]}"#, &l).unwrap();
        let deep = format!("{}{}", "[".repeat(100), "]".repeat(100));
        assert!(matches!(
            scan_json(deep.as_bytes(), &l),
            Err(LoadError::Limit(_))
        ));
        let nodes = format!(r#"{{"nodes":[{}{{}}]}}"#, "{},".repeat(5000));
        let e = scan_json(nodes.as_bytes(), &l).unwrap_err();
        assert!(e.to_string().contains("nodes"), "{e}");
        // Other top-level arrays get the general bound; nested arrays do not count.
        let ok = format!(r#"{{"accessors":[{{"max":[{}1]}}]}}"#, "1,".repeat(5000));
        scan_json(ok.as_bytes(), &l).unwrap();
        assert!(scan_json(b"{\"a\":\"unterminated", &l).is_err());
        assert!(scan_json(b"]", &l).is_err());
        assert!(scan_json(b"{[1]:2}", &l).is_err());
    }
}
