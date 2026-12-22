//! A small `.glb` writer, for models built in code: test fixtures, benches and examples that
//! need a model without shipping a binary asset.
//!
//! ```
//! use rweb_3d::glb::{GlbBuilder, MaterialSpec, cube};
//!
//! let mut b = GlbBuilder::new();
//! let red = b.material(MaterialSpec { base_color: [1.0, 0.0, 0.0, 1.0], ..Default::default() });
//! let (p, n, uv, i) = cube(1.0);
//! let mesh = b.mesh(&p, Some(&n), Some(&uv), &i, Some(red));
//! let node = b.node(Some(mesh), [0.0; 3], 1.0, &[]);
//! let bytes = b.finish(&[node]);
//! assert_eq!(&bytes[..4], b"glTF");
//! ```

use serde_json::{Value, json};

/// A material to write.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaterialSpec {
    /// Base color factor.
    pub base_color: [f32; 4],
    /// Metallic factor.
    pub metallic: f32,
    /// Roughness factor.
    pub roughness: f32,
    /// Emissive factor.
    pub emissive: [f32; 3],
    /// Base color image (from [`GlbBuilder::image_png`]).
    pub base_color_image: Option<usize>,
}

impl Default for MaterialSpec {
    fn default() -> Self {
        Self {
            base_color: [1.0; 4],
            metallic: 0.0,
            roughness: 0.5,
            emissive: [0.0; 3],
            base_color_image: None,
        }
    }
}

/// A PNG file of `width` × `height` RGBA8 pixels; empty when `rgba` is not that many.
pub fn png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    use image::ImageEncoder;
    let mut png = Vec::new();
    let ok = image::codecs::png::PngEncoder::new(&mut png)
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .is_ok();
    if !ok {
        png.clear();
    }
    png
}

/// Builds a `.glb` in memory. See the module documentation.
#[derive(Debug, Default)]
pub struct GlbBuilder {
    bin: Vec<u8>,
    views: Vec<Value>,
    accessors: Vec<Value>,
    meshes: Vec<Value>,
    nodes: Vec<Value>,
    materials: Vec<Value>,
    images: Vec<Value>,
    textures: Vec<Value>,
}

impl GlbBuilder {
    /// An empty model.
    pub fn new() -> Self {
        Self::default()
    }

    fn view(&mut self, bytes: &[u8], target: Option<u32>) -> usize {
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0);
        }
        let mut v = json!({ "buffer": 0, "byteOffset": self.bin.len(), "byteLength": bytes.len() });
        if let Some(t) = target {
            v["target"] = json!(t);
        }
        self.bin.extend_from_slice(bytes);
        self.views.push(v);
        self.views.len() - 1
    }

    fn floats<const N: usize>(&mut self, data: &[[f32; N]], kind: &str, bounds: bool) -> usize {
        let bytes: Vec<u8> = data
            .iter()
            .flatten()
            .flat_map(|f| f.to_le_bytes())
            .collect();
        let view = self.view(&bytes, Some(34962));
        let mut a = json!({
            "bufferView": view, "componentType": 5126, "count": data.len(), "type": kind,
        });
        if bounds && !data.is_empty() {
            let mut min = [f32::INFINITY; N];
            let mut max = [f32::NEG_INFINITY; N];
            for v in data {
                for k in 0..N {
                    min[k] = min[k].min(v[k]);
                    max[k] = max[k].max(v[k]);
                }
            }
            a["min"] = json!(min.to_vec());
            a["max"] = json!(max.to_vec());
        }
        self.accessors.push(a);
        self.accessors.len() - 1
    }

    /// Adds an RGBA8 image, encoded as PNG. Returns its image index.
    pub fn image_png(&mut self, width: u32, height: u32, rgba: &[u8]) -> usize {
        let view = self.view(&png(width, height, rgba), None);
        self.images
            .push(json!({ "bufferView": view, "mimeType": "image/png" }));
        self.textures
            .push(json!({ "source": self.images.len() - 1 }));
        self.images.len() - 1
    }

    /// Adds a material. Returns its index.
    pub fn material(&mut self, m: MaterialSpec) -> usize {
        let mut pbr = json!({
            "baseColorFactor": m.base_color.to_vec(),
            "metallicFactor": m.metallic,
            "roughnessFactor": m.roughness,
        });
        if let Some(img) = m.base_color_image {
            pbr["baseColorTexture"] = json!({ "index": img });
        }
        self.materials.push(json!({
            "pbrMetallicRoughness": pbr,
            "emissiveFactor": m.emissive.to_vec(),
        }));
        self.materials.len() - 1
    }

    /// Adds a mesh of one triangle-list primitive. Returns its index.
    pub fn mesh(
        &mut self,
        positions: &[[f32; 3]],
        normals: Option<&[[f32; 3]]>,
        uvs: Option<&[[f32; 2]]>,
        indices: &[u32],
        material: Option<usize>,
    ) -> usize {
        let pos = self.floats(positions, "VEC3", true);
        let mut attributes = json!({ "POSITION": pos });
        if let Some(n) = normals {
            attributes["NORMAL"] = json!(self.floats(n, "VEC3", false));
        }
        if let Some(t) = uvs {
            attributes["TEXCOORD_0"] = json!(self.floats(t, "VEC2", false));
        }
        let bytes: Vec<u8> = indices.iter().flat_map(|i| i.to_le_bytes()).collect();
        let view = self.view(&bytes, Some(34963));
        self.accessors.push(json!({
            "bufferView": view, "componentType": 5125, "count": indices.len(), "type": "SCALAR",
        }));
        let mut prim = json!({ "attributes": attributes, "indices": self.accessors.len() - 1 });
        if let Some(m) = material {
            prim["material"] = json!(m);
        }
        self.meshes.push(json!({ "primitives": [prim] }));
        self.meshes.len() - 1
    }

    /// Adds a node. Returns its index.
    pub fn node(
        &mut self,
        mesh: Option<usize>,
        translation: [f32; 3],
        scale: f32,
        children: &[usize],
    ) -> usize {
        let mut n = json!({ "translation": translation.to_vec(), "scale": [scale, scale, scale] });
        if let Some(m) = mesh {
            n["mesh"] = json!(m);
        }
        if !children.is_empty() {
            n["children"] = json!(children);
        }
        self.nodes.push(n);
        self.nodes.len() - 1
    }

    /// The `.glb` bytes, with one scene whose roots are `roots`.
    pub fn finish(mut self, roots: &[usize]) -> Vec<u8> {
        while !self.bin.len().is_multiple_of(4) {
            self.bin.push(0);
        }
        let mut doc = json!({
            "asset": { "version": "2.0", "generator": "rweb-3d glb writer" },
            "scene": 0,
            "scenes": [{ "nodes": roots }],
            "nodes": self.nodes,
            "meshes": self.meshes,
            "accessors": self.accessors,
            "bufferViews": self.views,
            "buffers": [{ "byteLength": self.bin.len() }],
        });
        if !self.materials.is_empty() {
            doc["materials"] = json!(self.materials);
        }
        if !self.images.is_empty() {
            doc["images"] = json!(self.images);
            doc["textures"] = json!(self.textures);
        }
        let mut json = serde_json::to_vec(&doc).unwrap_or_default();
        while !json.len().is_multiple_of(4) {
            json.push(b' ');
        }
        let total = 12 + 8 + json.len() + 8 + self.bin.len();
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(json.len() as u32).to_le_bytes());
        out.extend_from_slice(b"JSON");
        out.extend_from_slice(&json);
        out.extend_from_slice(&(self.bin.len() as u32).to_le_bytes());
        out.extend_from_slice(b"BIN\0");
        out.extend_from_slice(&self.bin);
        out
    }
}

/// Vertex data of a mesh: positions, normals, texture coordinates, triangle indices.
pub type MeshArrays = (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[f32; 2]>, Vec<u32>);

/// An axis-aligned cube centered on the origin with edge `size`: 24 vertices (flat faces),
/// 12 triangles, counter-clockwise from outside.
pub fn cube(size: f32) -> MeshArrays {
    let h = size / 2.0;
    let faces: [([f32; 3], [f32; 3], [f32; 3]); 6] = [
        ([1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
        ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
        ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]),
        ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ([0.0, 0.0, -1.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
    ];
    let (mut p, mut n, mut t, mut i) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (normal, u, v) in faces {
        let base = p.len() as u32;
        for (su, sv) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            p.push([
                (normal[0] + u[0] * su + v[0] * sv) * h,
                (normal[1] + u[1] * su + v[1] * sv) * h,
                (normal[2] + u[2] * su + v[2] * sv) * h,
            ]);
            n.push(normal);
            t.push([(su + 1.0) / 2.0, (1.0 - sv) / 2.0]);
        }
        i.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (p, n, t, i)
}

/// A UV sphere of `radius` with `rings` × `segments` quads.
pub fn uv_sphere(radius: f32, rings: u32, segments: u32) -> MeshArrays {
    let rings = rings.max(2);
    let segments = segments.max(3);
    let (mut p, mut n, mut t, mut i) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for r in 0..=rings {
        let v = r as f32 / rings as f32;
        let theta = v * std::f32::consts::PI;
        for s in 0..=segments {
            let u = s as f32 / segments as f32;
            let phi = u * std::f32::consts::TAU;
            let dir = [
                theta.sin() * phi.cos(),
                theta.cos(),
                -theta.sin() * phi.sin(),
            ];
            p.push(dir.map(|c| c * radius));
            n.push(dir);
            t.push([u, v]);
        }
    }
    let w = segments + 1;
    for r in 0..rings {
        for s in 0..segments {
            let a = r * w + s;
            let b = a + w;
            i.extend([a, b, a + 1, a + 1, b, b + 1]);
        }
    }
    (p, n, t, i)
}
