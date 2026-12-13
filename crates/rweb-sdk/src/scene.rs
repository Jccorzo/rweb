//! Declarative 3D scene descriptions: a camera, lights and models, as plain data.
//!
//! A page describes what to show; the browser's 3D view loads the models and renders it.
//! Nothing here renders or loads anything. Like the document model, these types use serde's
//! default representations only.
//!
//! Units: meters for positions and distances, degrees for angles, linear RGB in `0.0..=1.0`
//! for colors. Rotations are unit quaternions `[x, y, z, w]`. The coordinate system is
//! right-handed with +Y up (as in glTF).
//!
//! ```
//! use rweb::scene::{Camera3d, Color, Light3d, Model3d, OrbitControls, Scene3dDesc};
//!
//! let scene = Scene3dDesc::new(
//!     Camera3d::perspective(45.0)
//!         .eye([0.0, 1.5, 4.0])
//!         .target([0.0, 0.5, 0.0])
//!         .orbit(OrbitControls::default()),
//! )
//! .background(Color::rgb(0.05, 0.05, 0.08))
//! .light(Light3d::ambient(Color::WHITE, 0.2))
//! .light(Light3d::directional([-1.0, -1.0, -0.5], Color::WHITE, 3.0))
//! .model(Model3d::new("chair", "/models/chair.glb").translation([0.0, 0.0, 0.0]).pickable(true));
//! assert_eq!(scene.models.len(), 1);
//! ```

use serde::{Deserialize, Serialize};

/// A linear RGBA color, components in `0.0..=1.0`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Color {
    /// Red.
    pub r: f32,
    /// Green.
    pub g: f32,
    /// Blue.
    pub b: f32,
    /// Alpha (1 is opaque).
    pub a: f32,
}

impl Color {
    /// Opaque white.
    pub const WHITE: Self = Self::rgb(1.0, 1.0, 1.0);
    /// Opaque black.
    pub const BLACK: Self = Self::rgb(0.0, 0.0, 0.0);

    /// An opaque color.
    pub const fn rgb(r: f32, g: f32, b: f32) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    /// A color with alpha.
    pub const fn rgba(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }
}

/// A whole scene.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scene3dDesc {
    /// The camera.
    pub camera: Camera3d,
    /// The lights.
    pub lights: Vec<Light3d>,
    /// The models.
    pub models: Vec<Model3d>,
    /// The clear color; `None` is transparent, showing the page behind.
    pub background: Option<Color>,
    /// A fragment shader drawn over the whole surface behind the models.
    pub shader: Option<ShaderCanvas>,
}

impl Scene3dDesc {
    /// A scene seen from `camera`, with no lights or models yet.
    pub fn new(camera: Camera3d) -> Self {
        Self {
            camera,
            lights: Vec::new(),
            models: Vec::new(),
            background: None,
            shader: None,
        }
    }

    /// With one more light.
    #[must_use]
    pub fn light(mut self, light: Light3d) -> Self {
        self.lights.push(light);
        self
    }

    /// With one more model.
    #[must_use]
    pub fn model(mut self, model: Model3d) -> Self {
        self.models.push(model);
        self
    }

    /// With a background color.
    #[must_use]
    pub fn background(mut self, color: Color) -> Self {
        self.background = Some(color);
        self
    }

    /// With a shader canvas behind the models.
    #[must_use]
    pub fn shader(mut self, canvas: ShaderCanvas) -> Self {
        self.shader = Some(canvas);
        self
    }
}

/// A scene that is only a shader canvas: an orthographic camera, no lights, no models.
pub fn shader_canvas_3d(source: impl Into<String>) -> Scene3dDesc {
    Scene3dDesc::new(Camera3d::orthographic(2.0)).shader(ShaderCanvas::new(source))
}

/// A WGSL fragment shader over the whole surface.
///
/// The source is one `@fragment` function; the browser declares its only input, the uniform
/// block `rweb` (`resolution`, `pointer`, `time`, `frame`, `pointer_down`, and `params`, the
/// four values set here), and checks the shader before it reaches a GPU: see the 3D view's
/// documentation for the interface and the limits.
///
/// ```
/// use rweb::scene::{ShaderCanvas, shader_canvas_3d};
///
/// let scene = shader_canvas_3d(
///     "@fragment fn main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
///          return vec4<f32>(uv, rweb.params[0].x, 1.0);
///      }",
/// );
/// let canvas = scene.shader.unwrap().param(0, [0.5, 0.0, 0.0, 0.0]);
/// assert_eq!(canvas.params[0][0], 0.5);
/// ```
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ShaderCanvas {
    /// The WGSL source.
    pub source: String,
    /// Four values the shader reads as `rweb.params`.
    pub params: [[f32; 4]; 4],
}

impl ShaderCanvas {
    /// A canvas running `source`, its parameters zero.
    pub fn new(source: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            params: [[0.0; 4]; 4],
        }
    }

    /// With parameter `index` (0 to 3) set to `value`; other indices change nothing.
    #[must_use]
    pub fn param(mut self, index: usize, value: [f32; 4]) -> Self {
        if let Some(p) = self.params.get_mut(index) {
            *p = value;
        }
        self
    }
}

/// How the camera projects the scene.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Projection {
    /// Perspective with a vertical field of view.
    Perspective {
        /// Vertical field of view, degrees.
        fov_y_degrees: f32,
        /// Near plane distance.
        near: f32,
        /// Far plane distance.
        far: f32,
    },
    /// Orthographic, `height` meters tall.
    Orthographic {
        /// Visible height.
        height: f32,
        /// Near plane distance.
        near: f32,
        /// Far plane distance.
        far: f32,
    },
}

/// Mouse and touch orbiting around the camera's target.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct OrbitControls {
    /// Closest the camera may get to its target.
    pub min_distance: f32,
    /// Farthest the camera may get from its target.
    pub max_distance: f32,
    /// Whether dragging with the secondary button pans the target.
    pub pan: bool,
    /// Rotation around the target when idle, degrees per second (0 for none).
    pub auto_rotate_degrees_per_second: f32,
}

impl Default for OrbitControls {
    fn default() -> Self {
        Self {
            min_distance: 0.5,
            max_distance: 50.0,
            pan: true,
            auto_rotate_degrees_per_second: 0.0,
        }
    }
}

impl OrbitControls {
    /// The defaults: distance 0.5 to 50, panning on, no auto-rotation. The same as
    /// `OrbitControls::default()`; page code running in the browser's sandbox uses `new`.
    pub fn new() -> Self {
        Self::default()
    }

    /// With the camera kept between `min` and `max` from its target.
    #[must_use]
    pub fn distance(mut self, min: f32, max: f32) -> Self {
        self.min_distance = min;
        self.max_distance = max;
        self
    }

    /// With panning on or off.
    #[must_use]
    pub fn pan(mut self, pan: bool) -> Self {
        self.pan = pan;
        self
    }

    /// Turning around the target when idle, `degrees_per_second` (0 for still).
    #[must_use]
    pub fn auto_rotate(mut self, degrees_per_second: f32) -> Self {
        self.auto_rotate_degrees_per_second = degrees_per_second;
        self
    }
}

/// The camera.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Camera3d {
    /// The projection.
    pub projection: Projection,
    /// Where the camera is.
    pub eye: [f32; 3],
    /// The point it looks at.
    pub target: [f32; 3],
    /// Which way is up.
    pub up: [f32; 3],
    /// Orbit controls, if the user may move the camera.
    pub orbit: Option<OrbitControls>,
}

impl Camera3d {
    /// A perspective camera at `(0, 0, 5)` looking at the origin, near 0.1, far 1000.
    pub fn perspective(fov_y_degrees: f32) -> Self {
        Self {
            projection: Projection::Perspective {
                fov_y_degrees,
                near: 0.1,
                far: 1000.0,
            },
            eye: [0.0, 0.0, 5.0],
            target: [0.0; 3],
            up: [0.0, 1.0, 0.0],
            orbit: None,
        }
    }

    /// An orthographic camera `height` meters tall, otherwise as [`Camera3d::perspective`].
    pub fn orthographic(height: f32) -> Self {
        Self {
            projection: Projection::Orthographic {
                height,
                near: 0.1,
                far: 1000.0,
            },
            ..Self::perspective(45.0)
        }
    }

    /// At `eye`.
    #[must_use]
    pub fn eye(mut self, eye: [f32; 3]) -> Self {
        self.eye = eye;
        self
    }

    /// Looking at `target`.
    #[must_use]
    pub fn target(mut self, target: [f32; 3]) -> Self {
        self.target = target;
        self
    }

    /// With `up` as up.
    #[must_use]
    pub fn up(mut self, up: [f32; 3]) -> Self {
        self.up = up;
        self
    }

    /// With orbit controls.
    #[must_use]
    pub fn orbit(mut self, orbit: OrbitControls) -> Self {
        self.orbit = Some(orbit);
        self
    }
}

/// A light.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Light3d {
    /// Light from everywhere.
    Ambient {
        /// Color.
        color: Color,
        /// Intensity.
        intensity: f32,
    },
    /// Parallel light, like the sun.
    Directional {
        /// The direction the light travels.
        direction: [f32; 3],
        /// Color.
        color: Color,
        /// Illuminance, lux.
        intensity: f32,
    },
    /// Light from a point in all directions.
    Point {
        /// Where it is.
        position: [f32; 3],
        /// Color.
        color: Color,
        /// Luminous intensity, candela.
        intensity: f32,
        /// Distance where it fades out.
        range: f32,
    },
    /// A cone of light.
    Spot {
        /// Where it is.
        position: [f32; 3],
        /// The direction of the cone's axis.
        direction: [f32; 3],
        /// Color.
        color: Color,
        /// Luminous intensity, candela.
        intensity: f32,
        /// Distance where it fades out.
        range: f32,
        /// Angle from the axis where the falloff starts, degrees.
        inner_degrees: f32,
        /// Angle from the axis where it ends, degrees.
        outer_degrees: f32,
    },
}

impl Light3d {
    /// Ambient light.
    pub fn ambient(color: Color, intensity: f32) -> Self {
        Self::Ambient { color, intensity }
    }

    /// Directional light.
    pub fn directional(direction: [f32; 3], color: Color, intensity: f32) -> Self {
        Self::Directional {
            direction,
            color,
            intensity,
        }
    }

    /// A point light with a 20 m range.
    pub fn point(position: [f32; 3], color: Color, intensity: f32) -> Self {
        Self::Point {
            position,
            color,
            intensity,
            range: 20.0,
        }
    }
}

/// Position, rotation and scale.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Transform3d {
    /// Translation.
    pub translation: [f32; 3],
    /// Rotation as a unit quaternion `[x, y, z, w]`.
    pub rotation: [f32; 4],
    /// Scale per axis.
    pub scale: [f32; 3],
}

impl Default for Transform3d {
    /// The identity.
    fn default() -> Self {
        Self {
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        }
    }
}

/// A model loaded from a glTF binary (`.glb`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Model3d {
    /// The model's id in the scene, reported when it is picked.
    pub id: String,
    /// Where to load it from (same origin as the page, unless a capability says otherwise).
    pub src: String,
    /// Where it is.
    pub transform: Transform3d,
    /// Whether clicking it reports a pick.
    pub pickable: bool,
    /// Whether it casts shadows.
    pub cast_shadows: bool,
}

impl Model3d {
    /// A model at the origin, not pickable, casting shadows.
    pub fn new(id: impl Into<String>, src: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            src: src.into(),
            transform: Transform3d::default(),
            pickable: false,
            cast_shadows: true,
        }
    }

    /// Moved to `translation`.
    #[must_use]
    pub fn translation(mut self, translation: [f32; 3]) -> Self {
        self.transform.translation = translation;
        self
    }

    /// Rotated by the unit quaternion `[x, y, z, w]`.
    #[must_use]
    pub fn rotation(mut self, rotation: [f32; 4]) -> Self {
        self.transform.rotation = rotation;
        self
    }

    /// Scaled by `scale` on every axis.
    #[must_use]
    pub fn scale(mut self, scale: f32) -> Self {
        self.transform.scale = [scale; 3];
        self
    }

    /// Pickable or not.
    #[must_use]
    pub fn pickable(mut self, pickable: bool) -> Self {
        self.pickable = pickable;
        self
    }

    /// Casting shadows or not.
    #[must_use]
    pub fn cast_shadows(mut self, cast: bool) -> Self {
        self.cast_shadows = cast;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scene_round_trips() {
        let scene = Scene3dDesc::new(Camera3d::orthographic(10.0).orbit(OrbitControls::default()))
            .light(Light3d::point(
                [1.0, 2.0, 3.0],
                Color::rgba(1.0, 0.5, 0.0, 1.0),
                100.0,
            ))
            .model(
                Model3d::new("a", "/a.glb")
                    .scale(2.0)
                    .rotation([0.0, 1.0, 0.0, 0.0]),
            )
            .background(Color::BLACK)
            .shader(ShaderCanvas::new("@fragment fn main() {}").param(3, [1.0; 4]));
        let bytes = postcard::to_allocvec(&scene).unwrap();
        assert_eq!(postcard::from_bytes::<Scene3dDesc>(&bytes).unwrap(), scene);
        let json = serde_json::to_string(&scene).unwrap();
        assert_eq!(serde_json::from_str::<Scene3dDesc>(&json).unwrap(), scene);
        assert_eq!(scene.models[0].transform.scale, [2.0; 3]);
        assert!(matches!(
            scene.camera.projection,
            Projection::Orthographic { height, .. } if height == 10.0
        ));
    }
}
