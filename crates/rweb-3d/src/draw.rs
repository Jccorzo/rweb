//! From a scene description to what one frame draws, and picking against the same data.
//!
//! [`CleanScene::new`] turns a page's [`Scene3dDesc`] into numbers a renderer can use: every
//! transform finite (a model whose transform is not is left out, with a warning), rotations
//! normalized, scales bounded, light colors and intensities clamped, at most [`MAX_MODELS`]
//! models and [`MAX_LIGHTS`] lights (the rest are left out, with a warning). A page cannot make
//! the renderer allocate in proportion to a number it wrote.
//!
//! [`DrawList::build`] groups every loaded mesh primitive with all the places it is drawn
//! (scene models × the model's own mesh instances), so each primitive is one instanced draw.
//! [`pick`] casts the ray under a pointer against the same instances, through each
//! primitive's BVH, and reports the nearest pickable hit.

use glam::{Mat4, Quat, Vec3};
use rweb::scene::{Color, Light3d, Scene3dDesc, ShaderCanvas};

use crate::bvh::Aabb;
use crate::camera::{CameraMatrices, CleanCamera, Ray, sanitize};
use crate::loader::{AlphaMode, ContentHash};
use crate::loading::ModelStore;

/// Most models a scene may name; more are left out.
pub const MAX_MODELS: usize = 1024;
/// Most lights besides ambient light; more are left out.
pub const MAX_LIGHTS: usize = 8;
/// Most instances one frame draws; more are left out.
pub const MAX_DRAW_INSTANCES: usize = 65_536;

/// A model of the scene, cleaned.
#[derive(Clone, Debug, PartialEq)]
pub struct CleanModel {
    /// The page's id for it.
    pub id: String,
    /// Where it loads from.
    pub src: String,
    /// Its world transform.
    pub matrix: Mat4,
    /// Whether picks report it.
    pub pickable: bool,
}

/// A light the shader uses.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightData {
    /// 1 directional, 2 point, 3 spot.
    pub kind: u32,
    /// Linear color times intensity.
    pub color: [f32; 3],
    /// Position (point and spot).
    pub position: [f32; 3],
    /// Unit direction the light travels (directional and spot).
    pub direction: [f32; 3],
    /// Range (point and spot; 0 for none).
    pub range: f32,
    /// Cosines of the spot's inner and outer angles.
    pub cone: [f32; 2],
}

/// A scene with every number usable. See the module documentation.
#[derive(Clone, Debug, PartialEq)]
pub struct CleanScene {
    /// The camera.
    pub camera: CleanCamera,
    /// The models.
    pub models: Vec<CleanModel>,
    /// Ambient light (linear color times intensity, summed).
    pub ambient: [f32; 3],
    /// The other lights.
    pub lights: Vec<LightData>,
    /// The clear color (linear RGBA), or transparent.
    pub background: Option<[f32; 4]>,
    /// The shader canvas.
    pub shader: Option<ShaderCanvas>,
    /// What was left out or changed, for the page's developer.
    pub warnings: Vec<String>,
}

fn color(c: Color, intensity: f32) -> [f32; 3] {
    let k = if intensity.is_finite() {
        intensity.clamp(0.0, 1e5)
    } else {
        0.0
    };
    [c.r, c.g, c.b].map(|x| {
        if x.is_finite() {
            x.clamp(0.0, 1.0) * k
        } else {
            0.0
        }
    })
}

fn dir(d: [f32; 3]) -> Option<[f32; 3]> {
    let v = Vec3::from(d);
    v.is_finite()
        .then(|| v.normalize_or_zero())
        .filter(|v| *v != Vec3::ZERO)
        .map(|v| v.to_array())
}

fn pos(p: [f32; 3]) -> Option<[f32; 3]> {
    Vec3::from(p).is_finite().then_some(p)
}

fn range(r: f32) -> f32 {
    if r.is_finite() {
        r.clamp(0.0, 1e6)
    } else {
        0.0
    }
}

impl CleanScene {
    /// The cleaned form of `desc`.
    pub fn new(desc: &Scene3dDesc) -> Self {
        let mut warnings = Vec::new();
        let mut models = Vec::new();
        for (i, m) in desc.models.iter().enumerate() {
            if i >= MAX_MODELS {
                warnings.push(format!(
                    "{} models; only the first {MAX_MODELS} are shown",
                    desc.models.len()
                ));
                break;
            }
            let t = &m.transform;
            let q = Quat::from_array(t.rotation);
            let q = if q.is_finite() && q.length_squared() > 1e-12 {
                q.normalize()
            } else {
                Quat::IDENTITY
            };
            let s = Vec3::from(t.scale);
            let tr = Vec3::from(t.translation);
            if !s.is_finite() || !tr.is_finite() {
                warnings.push(format!(
                    "model `{}` has a transform that is not finite; it is not shown",
                    m.id
                ));
                continue;
            }
            let s = s.clamp(Vec3::splat(-1e4), Vec3::splat(1e4));
            let tr = tr.clamp(Vec3::splat(-1e6), Vec3::splat(1e6));
            models.push(CleanModel {
                id: m.id.clone(),
                src: m.src.clone(),
                matrix: Mat4::from_scale_rotation_translation(s, q, tr),
                pickable: m.pickable,
            });
        }
        let mut ambient = [0.0f32; 3];
        let mut lights = Vec::new();
        for l in &desc.lights {
            let data = match *l {
                Light3d::Ambient {
                    color: c,
                    intensity,
                } => {
                    let c = color(c, intensity);
                    for k in 0..3 {
                        ambient[k] = (ambient[k] + c[k]).min(1e5);
                    }
                    continue;
                }
                Light3d::Directional {
                    direction,
                    color: c,
                    intensity,
                } => dir(direction).map(|d| LightData {
                    kind: 1,
                    color: color(c, intensity),
                    position: [0.0; 3],
                    direction: d,
                    range: 0.0,
                    cone: [1.0, 1.0],
                }),
                Light3d::Point {
                    position,
                    color: c,
                    intensity,
                    range: r,
                } => pos(position).map(|p| LightData {
                    kind: 2,
                    color: color(c, intensity),
                    position: p,
                    direction: [0.0, -1.0, 0.0],
                    range: range(r),
                    cone: [1.0, 1.0],
                }),
                Light3d::Spot {
                    position,
                    direction,
                    color: c,
                    intensity,
                    range: r,
                    inner_degrees,
                    outer_degrees,
                } => match (pos(position), dir(direction)) {
                    (Some(p), Some(d)) => {
                        let ang = |a: f32| {
                            if a.is_finite() {
                                a.clamp(0.0, 90.0)
                            } else {
                                45.0
                            }
                        };
                        let outer = ang(outer_degrees);
                        let inner = ang(inner_degrees).min(outer);
                        Some(LightData {
                            kind: 3,
                            color: color(c, intensity),
                            position: p,
                            direction: d,
                            range: range(r),
                            cone: [inner.to_radians().cos(), outer.to_radians().cos()],
                        })
                    }
                    _ => None,
                },
            };
            match data {
                Some(d) if lights.len() < MAX_LIGHTS => lights.push(d),
                Some(_) => {
                    if !warnings.iter().any(|w: &String| w.contains("lights")) {
                        warnings.push(format!(
                            "more than {MAX_LIGHTS} lights; the rest are not used"
                        ));
                    }
                }
                None => warnings.push(
                    "a light with a position or direction that is not usable is not used".into(),
                ),
            }
        }
        let background = desc.background.map(|c| {
            [c.r, c.g, c.b, c.a].map(|x| {
                if x.is_finite() {
                    x.clamp(0.0, 1.0)
                } else {
                    0.0
                }
            })
        });
        Self {
            camera: sanitize(&desc.camera),
            models,
            ambient,
            lights,
            background,
            shader: desc.shader.clone(),
            warnings,
        }
    }

    /// Every model source the scene names, once each.
    pub fn sources(&self) -> Vec<&str> {
        let mut v: Vec<&str> = self.models.iter().map(|m| m.src.as_str()).collect();
        v.sort_unstable();
        v.dedup();
        v
    }
}

/// One instanced draw: a primitive of a loaded model, and everywhere it is drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawBatch {
    /// The model's source.
    pub src: String,
    /// Its content hash (the renderer's key for GPU data).
    pub content: ContentHash,
    /// The mesh.
    pub mesh: usize,
    /// The primitive in it.
    pub primitive: usize,
    /// Its material, if any.
    pub material: Option<usize>,
    /// Whether it blends (drawn after opaque batches).
    pub blend: bool,
    /// World matrices, one per instance.
    pub instances: Vec<Mat4>,
}

/// Everything one frame draws.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawList {
    /// Surface width, physical pixels.
    pub width: u32,
    /// Surface height, physical pixels.
    pub height: u32,
    /// The camera.
    pub camera: CameraMatrices,
    /// Ambient light.
    pub ambient: [f32; 3],
    /// Lights.
    pub lights: Vec<LightData>,
    /// The clear color.
    pub background: Option<[f32; 4]>,
    /// Batches, opaque first, then blended.
    pub batches: Vec<DrawBatch>,
    /// Instances left out over [`MAX_DRAW_INSTANCES`].
    pub dropped_instances: usize,
}

impl DrawList {
    /// The draws for `scene` with the models in `store`, seen through `camera` on a `width` ×
    /// `height` surface.
    pub fn build(
        scene: &CleanScene,
        store: &ModelStore,
        camera: CameraMatrices,
        width: u32,
        height: u32,
    ) -> Self {
        let mut batches: Vec<DrawBatch> = Vec::new();
        let mut index: std::collections::HashMap<(String, usize, usize), usize> =
            std::collections::HashMap::new();
        let mut total = 0usize;
        let mut dropped = 0usize;
        for m in &scene.models {
            let Some(model) = store.model(&m.src) else {
                continue;
            };
            for inst in &model.instances {
                let Some(mesh) = model.meshes.get(inst.mesh) else {
                    continue;
                };
                let world = m.matrix * inst.matrix;
                for (pi, prim) in mesh.primitives.iter().enumerate() {
                    if total >= MAX_DRAW_INSTANCES {
                        dropped += 1;
                        continue;
                    }
                    total += 1;
                    let key = (m.src.clone(), inst.mesh, pi);
                    let b = *index.entry(key).or_insert_with(|| {
                        let blend = prim
                            .material
                            .and_then(|i| model.materials.get(i))
                            .is_some_and(|mat| mat.alpha == AlphaMode::Blend);
                        batches.push(DrawBatch {
                            src: m.src.clone(),
                            content: model.content,
                            mesh: inst.mesh,
                            primitive: pi,
                            material: prim.material,
                            blend,
                            instances: Vec::new(),
                        });
                        batches.len() - 1
                    });
                    batches[b].instances.push(world);
                }
            }
        }
        batches.sort_by_key(|b| b.blend);
        Self {
            width,
            height,
            camera,
            ambient: scene.ambient,
            lights: scene.lights.clone(),
            background: scene.background,
            batches,
            dropped_instances: dropped,
        }
    }

    /// Instances drawn.
    pub fn instance_count(&self) -> usize {
        self.batches.iter().map(|b| b.instances.len()).sum()
    }
}

/// What a pick hit.
#[derive(Clone, Debug, PartialEq)]
pub struct PickHit {
    /// The scene model's id.
    pub model: String,
    /// The mesh in the model's file.
    pub mesh: usize,
    /// The primitive in the mesh.
    pub primitive: usize,
    /// The triangle in the primitive.
    pub triangle: u32,
    /// Weights of the triangle's vertices.
    pub barycentric: [f32; 3],
    /// The world-space point hit.
    pub point: [f32; 3],
    /// Distance from the ray's origin.
    pub distance: f32,
}

/// The nearest pickable model under surface pixel `(x, y)` (physical pixels from the top
/// left of a `width` × `height` surface).
pub fn pick(
    scene: &CleanScene,
    store: &ModelStore,
    camera: &CameraMatrices,
    x: f32,
    y: f32,
    width: u32,
    height: u32,
) -> Option<PickHit> {
    let ray = camera.ray(x, y, width, height)?;
    pick_ray(scene, store, &ray)
}

/// The nearest pickable hit of a world-space `ray`.
pub fn pick_ray(scene: &CleanScene, store: &ModelStore, ray: &Ray) -> Option<PickHit> {
    let mut best: Option<PickHit> = None;
    for m in scene.models.iter().filter(|m| m.pickable) {
        let Some(model) = store.model(&m.src) else {
            continue;
        };
        for inst in &model.instances {
            let Some(mesh) = model.meshes.get(inst.mesh) else {
                continue;
            };
            let world = m.matrix * inst.matrix;
            let det = world.determinant();
            if !det.is_finite() || det.abs() < 1e-12 {
                continue;
            }
            let inv = world.inverse();
            // The ray in mesh space, direction not renormalized: distances stay world
            // distances.
            let local = Ray {
                origin: inv.transform_point3(ray.origin),
                dir: inv.transform_vector3(ray.dir),
            };
            for (pi, prim) in mesh.primitives.iter().enumerate() {
                let limit = best.as_ref().map_or(f32::INFINITY, |b| b.distance);
                let inv_dir = local.dir.recip();
                if prim.bounds.hit(&local, inv_dir, limit).is_none() {
                    continue;
                }
                if let Some(h) = prim
                    .bvh
                    .intersect(&prim.positions, &prim.indices, &local, limit)
                {
                    let point = ray.origin + ray.dir * h.t;
                    best = Some(PickHit {
                        model: m.id.clone(),
                        mesh: inst.mesh,
                        primitive: pi,
                        triangle: h.triangle,
                        barycentric: h.barycentric,
                        point: point.to_array(),
                        distance: h.t,
                    });
                }
            }
        }
    }
    best
}

/// The world-space bounds of everything loaded in the scene.
pub fn scene_bounds(scene: &CleanScene, store: &ModelStore) -> Aabb {
    let mut b = Aabb::EMPTY;
    for m in &scene.models {
        if let Some(model) = store.model(&m.src) {
            b.union(&model.bounds.transformed(&m.matrix));
        }
    }
    b
}
