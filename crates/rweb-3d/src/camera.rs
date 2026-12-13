//! Cameras: matrices from a scene's [`Camera3d`], and the orbit controller.
//!
//! [`OrbitCamera`] is a pure function of the input events it is given and the elapsed time its
//! caller supplies to [`OrbitCamera::advance`]: there is no clock in it. Dragging rotates (or,
//! with the secondary button, pans) at once; the drag speed seen between two `advance` calls
//! becomes the velocity that keeps the camera moving after release, decaying exponentially
//! (framerate-independent), and the scene's auto-rotation turns it while idle.
//!
//! Hostile numbers from a page (NaN, infinities, a zero field of view, a far plane before the
//! near one, an eye on its target) never reach a matrix: [`sanitize`] replaces each with a
//! usable value, and input with non-finite deltas is ignored.

use glam::{Mat4, Quat, Vec2, Vec3, Vec4};
use rweb::scene::{Camera3d, OrbitControls, Projection};

/// Radians of rotation per logical pixel dragged.
pub const ROTATE_PER_PIXEL: f32 = 0.008;
/// Distance factor per scroll line: each line scales the distance by `exp(-ZOOM_PER_LINE)`.
pub const ZOOM_PER_LINE: f32 = 0.1;
/// How fast inertia decays, per second (velocity times `exp(-DAMPING * dt)`).
pub const DAMPING: f32 = 6.0;
/// The largest elapsed time one `advance` takes into account, seconds.
pub const MAX_STEP_SECONDS: f32 = 0.25;
/// The steepest pitch, radians (just under straight up or down).
pub const MAX_PITCH: f32 = 89.0 * std::f32::consts::PI / 180.0;

/// A camera description with every number usable.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CleanCamera {
    /// The projection: perspective field of view in radians (in `1°..=179°`) or orthographic
    /// height (positive), with `0 < near < far`.
    pub projection: CleanProjection,
    /// The eye.
    pub eye: Vec3,
    /// The target (not the eye).
    pub target: Vec3,
    /// Unit up, not parallel to the view direction.
    pub up: Vec3,
    /// Orbit limits, if the user may move the camera.
    pub orbit: Option<OrbitLimits>,
}

/// A usable projection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CleanProjection {
    /// Perspective.
    Perspective {
        /// Vertical field of view, radians.
        fov_y: f32,
        /// Near plane.
        near: f32,
        /// Far plane.
        far: f32,
    },
    /// Orthographic.
    Orthographic {
        /// Visible height.
        height: f32,
        /// Near plane.
        near: f32,
        /// Far plane.
        far: f32,
    },
}

/// Usable orbit limits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OrbitLimits {
    /// Closest distance (positive).
    pub min_distance: f32,
    /// Farthest distance (at least `min_distance`).
    pub max_distance: f32,
    /// Whether panning is allowed.
    pub pan: bool,
    /// Idle rotation, radians per second.
    pub auto_rotate: f32,
}

fn finite_or(x: f32, or: f32) -> f32 {
    if x.is_finite() { x } else { or }
}

fn vec3_or(v: [f32; 3], or: Vec3) -> Vec3 {
    let v = Vec3::from(v);
    if v.is_finite() { v } else { or }
}

/// A camera every matrix can be built from. See the module documentation.
pub fn sanitize(c: &Camera3d) -> CleanCamera {
    let clip = |near: f32, far: f32| {
        let near = finite_or(near, 0.1).clamp(1e-4, 1e6);
        let far = finite_or(far, 1000.0).clamp(near * 1.0001 + 1e-4, 1e7);
        (near, far)
    };
    let projection = match c.projection {
        Projection::Perspective {
            fov_y_degrees,
            near,
            far,
        } => {
            let (near, far) = clip(near, far);
            CleanProjection::Perspective {
                fov_y: finite_or(fov_y_degrees, 45.0)
                    .clamp(1.0, 179.0)
                    .to_radians(),
                near,
                far,
            }
        }
        Projection::Orthographic { height, near, far } => {
            let (near, far) = clip(near, far);
            CleanProjection::Orthographic {
                height: finite_or(height, 10.0).clamp(1e-4, 1e6),
                near,
                far,
            }
        }
    };
    let eye = vec3_or(c.eye, Vec3::new(0.0, 0.0, 5.0)).clamp(Vec3::splat(-1e6), Vec3::splat(1e6));
    let mut target = vec3_or(c.target, Vec3::ZERO).clamp(Vec3::splat(-1e6), Vec3::splat(1e6));
    if (eye - target).length_squared() < 1e-12 {
        target = eye - Vec3::Z;
    }
    let dir = (target - eye).normalize();
    let mut up = vec3_or(c.up, Vec3::Y).normalize_or(Vec3::Y);
    if up.cross(dir).length_squared() < 1e-8 {
        up = if dir.cross(Vec3::Y).length_squared() > 1e-8 {
            Vec3::Y
        } else {
            Vec3::Z
        };
    }
    let orbit = c.orbit.map(|o: OrbitControls| {
        let min = finite_or(o.min_distance, 0.5).clamp(1e-3, 1e6);
        let max = finite_or(o.max_distance, 50.0).clamp(min, 1e6);
        OrbitLimits {
            min_distance: min,
            max_distance: max,
            pan: o.pan,
            auto_rotate: finite_or(o.auto_rotate_degrees_per_second, 0.0)
                .clamp(-3600.0, 3600.0)
                .to_radians(),
        }
    });
    CleanCamera {
        projection,
        eye,
        target,
        up,
        orbit,
    }
}

/// The matrices one frame is drawn with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraMatrices {
    /// World to view.
    pub view: Mat4,
    /// View to clip (wgpu's depth range, `0..1`).
    pub proj: Mat4,
    /// World to clip.
    pub view_proj: Mat4,
    /// The eye, in world space.
    pub eye: Vec3,
}

impl CameraMatrices {
    /// The matrices for `eye` looking at `target` with `projection`, on a surface `width` ×
    /// `height` (aspect from the surface; a zero size is treated as square).
    pub fn new(
        eye: Vec3,
        target: Vec3,
        up: Vec3,
        projection: CleanProjection,
        ortho_scale: f32,
        width: u32,
        height: u32,
    ) -> Self {
        let aspect = if width == 0 || height == 0 {
            1.0
        } else {
            width as f32 / height as f32
        };
        let view = glam::camera::rh::view::look_at_mat4(eye, target, up);
        let proj = match projection {
            CleanProjection::Perspective { fov_y, near, far } => {
                glam::camera::rh::proj::directx::perspective(fov_y, aspect, near, far)
            }
            CleanProjection::Orthographic { height, near, far } => {
                let h = height * ortho_scale / 2.0;
                let w = h * aspect;
                glam::camera::rh::proj::directx::orthographic(-w, w, -h, h, near, far)
            }
        };
        Self {
            view,
            proj,
            view_proj: proj * view,
            eye,
        }
    }

    /// The ray through surface pixel `(x, y)` (physical pixels from the top left) of a
    /// `width` × `height` surface, from the near plane outwards.
    pub fn ray(&self, x: f32, y: f32, width: u32, height: u32) -> Option<Ray> {
        if width == 0 || height == 0 || !x.is_finite() || !y.is_finite() {
            return None;
        }
        let nx = 2.0 * x / width as f32 - 1.0;
        let ny = 1.0 - 2.0 * y / height as f32;
        let inv = self.view_proj.inverse();
        let unproject = |z: f32| {
            let p = inv * Vec4::new(nx, ny, z, 1.0);
            (p.w.abs() > 1e-12).then(|| p.truncate() / p.w)
        };
        let near = unproject(0.0)?;
        let far = unproject(1.0)?;
        let dir = (far - near).normalize_or_zero();
        (dir != Vec3::ZERO && near.is_finite()).then_some(Ray { origin: near, dir })
    }

    /// Where world point `p` lands on a `width` × `height` surface, in physical pixels from
    /// the top left, if it is in front of the camera.
    pub fn project(&self, p: Vec3, width: u32, height: u32) -> Option<Vec2> {
        let c = self.view_proj * p.extend(1.0);
        if c.w <= 0.0 {
            return None;
        }
        let ndc = c.truncate() / c.w;
        Some(Vec2::new(
            (ndc.x + 1.0) / 2.0 * width as f32,
            (1.0 - ndc.y) / 2.0 * height as f32,
        ))
    }
}

/// A ray: an origin and a unit direction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ray {
    /// Where it starts.
    pub origin: Vec3,
    /// Its direction (unit length).
    pub dir: Vec3,
}

/// Which drag the pointer is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragKind {
    /// Rotating around the target.
    Rotate,
    /// Moving the target in the view plane.
    Pan,
}

/// What the user did. Pixel amounts are logical pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OrbitInput {
    /// A drag started.
    DragStart(DragKind),
    /// The pointer moved by `(dx, dy)` during a drag.
    DragMove {
        /// Right is positive.
        dx: f32,
        /// Down is positive.
        dy: f32,
    },
    /// The drag ended (the camera keeps its velocity).
    DragEnd,
    /// Scrolled by `lines` (positive towards the user: zooms out).
    Scroll {
        /// Lines (track pads give fractions).
        lines: f32,
    },
    /// A pinch: `scale` above 1 zooms in.
    Pinch {
        /// The pinch's scale factor since the last event.
        scale: f32,
    },
}

/// The orbit controller. See the module documentation.
#[derive(Clone, Debug, PartialEq)]
pub struct OrbitCamera {
    camera: CleanCamera,
    basis: Quat,
    target: Vec3,
    yaw: f32,
    pitch: f32,
    distance: f32,
    initial_distance: f32,
    drag: Option<DragKind>,
    /// Movement since the last `advance` (yaw, pitch radians) during a drag.
    pending: Vec2,
    /// Radians per second.
    velocity: Vec2,
}

impl OrbitCamera {
    /// A controller starting where `camera` looks.
    pub fn new(camera: CleanCamera) -> Self {
        let basis = Quat::from_rotation_arc(Vec3::Y, camera.up);
        let offset = basis.inverse() * (camera.eye - camera.target);
        let distance = offset.length().max(1e-4);
        let pitch = (offset.y / distance).clamp(-1.0, 1.0).asin();
        let yaw = offset.x.atan2(offset.z);
        let mut s = Self {
            camera,
            basis,
            target: camera.target,
            yaw,
            pitch: pitch.clamp(-MAX_PITCH, MAX_PITCH),
            distance,
            initial_distance: distance,
            drag: None,
            pending: Vec2::ZERO,
            velocity: Vec2::ZERO,
        };
        if let Some(l) = camera.orbit {
            s.distance = s.distance.clamp(l.min_distance, l.max_distance);
        }
        s
    }

    /// The description it started from.
    pub fn camera(&self) -> &CleanCamera {
        &self.camera
    }

    /// Where the eye is now.
    pub fn eye(&self) -> Vec3 {
        let (sy, cy) = self.yaw.sin_cos();
        let (sp, cp) = self.pitch.sin_cos();
        let offset = Vec3::new(sy * cp, sp, cy * cp) * self.distance;
        self.target + self.basis * offset
    }

    /// Where it looks.
    pub fn target(&self) -> Vec3 {
        self.target
    }

    /// Distance from eye to target.
    pub fn distance(&self) -> f32 {
        self.distance
    }

    /// Yaw and pitch, radians.
    pub fn angles(&self) -> (f32, f32) {
        (self.yaw, self.pitch)
    }

    /// Whether the camera is still moving on its own (inertia or auto-rotation): the caller
    /// should keep calling [`OrbitCamera::advance`] each frame.
    pub fn is_animating(&self) -> bool {
        self.velocity != Vec2::ZERO
            || self
                .camera
                .orbit
                .is_some_and(|l| l.auto_rotate != 0.0 && self.drag.is_none())
    }

    /// The matrices for a `width` × `height` surface.
    pub fn matrices(&self, width: u32, height: u32) -> CameraMatrices {
        let scale = self.distance / self.initial_distance;
        CameraMatrices::new(
            self.eye(),
            self.target,
            self.camera.up,
            self.camera.projection,
            scale,
            width,
            height,
        )
    }

    /// World units per logical pixel at the target, for panning on a surface `height`
    /// logical pixels tall.
    fn world_per_pixel(&self, height: f32) -> f32 {
        let h = height.max(1.0);
        match self.camera.projection {
            CleanProjection::Perspective { fov_y, .. } => {
                2.0 * self.distance * (fov_y / 2.0).tan() / h
            }
            CleanProjection::Orthographic { height: oh, .. } => {
                oh * self.distance / self.initial_distance / h
            }
        }
    }

    /// Applies one input on a surface `height` logical pixels tall. Returns whether the
    /// camera moved. Without orbit controls nothing moves.
    pub fn apply(&mut self, input: OrbitInput, height: f32) -> bool {
        let Some(limits) = self.camera.orbit else {
            return false;
        };
        match input {
            OrbitInput::DragStart(kind) => {
                let kind = if kind == DragKind::Pan && !limits.pan {
                    DragKind::Rotate
                } else {
                    kind
                };
                self.drag = Some(kind);
                self.velocity = Vec2::ZERO;
                self.pending = Vec2::ZERO;
                false
            }
            OrbitInput::DragMove { dx, dy } => {
                if !dx.is_finite() || !dy.is_finite() {
                    return false;
                }
                let (dx, dy) = (dx.clamp(-1e4, 1e4), dy.clamp(-1e4, 1e4));
                match self.drag {
                    Some(DragKind::Rotate) => {
                        let d = Vec2::new(-dx, dy) * ROTATE_PER_PIXEL;
                        self.rotate(d);
                        self.pending += d;
                        d != Vec2::ZERO
                    }
                    Some(DragKind::Pan) => {
                        let k = self.world_per_pixel(height);
                        let right = self.basis * Vec3::new(self.yaw.cos(), 0.0, -self.yaw.sin());
                        let up = (self.eye() - self.target).cross(right).normalize_or_zero();
                        self.target += (-right * dx + up * dy) * k;
                        self.target = self.target.clamp(Vec3::splat(-1e6), Vec3::splat(1e6));
                        dx != 0.0 || dy != 0.0
                    }
                    None => false,
                }
            }
            OrbitInput::DragEnd => {
                self.drag = None;
                self.pending = Vec2::ZERO;
                false
            }
            OrbitInput::Scroll { lines } => {
                if !lines.is_finite() {
                    return false;
                }
                self.zoom_by((lines.clamp(-100.0, 100.0) * ZOOM_PER_LINE).exp(), limits)
            }
            OrbitInput::Pinch { scale } => {
                if !scale.is_finite() || scale <= 0.0 {
                    return false;
                }
                self.zoom_by(1.0 / scale.clamp(0.01, 100.0), limits)
            }
        }
    }

    fn zoom_by(&mut self, factor: f32, limits: OrbitLimits) -> bool {
        let before = self.distance;
        self.distance = (self.distance * factor).clamp(limits.min_distance, limits.max_distance);
        self.distance != before
    }

    fn rotate(&mut self, d: Vec2) {
        self.yaw = (self.yaw + d.x).rem_euclid(std::f32::consts::TAU);
        self.pitch = (self.pitch + d.y).clamp(-MAX_PITCH, MAX_PITCH);
    }

    /// Lets `dt` seconds pass: during a drag, measures the drag's speed; after one, moves by
    /// the remaining velocity and decays it; when idle, auto-rotates. Returns whether the
    /// camera moved.
    pub fn advance(&mut self, dt: f32) -> bool {
        let Some(limits) = self.camera.orbit else {
            return false;
        };
        let dt = if dt.is_finite() {
            dt.clamp(0.0, MAX_STEP_SECONDS)
        } else {
            0.0
        };
        if dt == 0.0 {
            return false;
        }
        if self.drag.is_some() {
            self.velocity = self.pending / dt;
            self.pending = Vec2::ZERO;
            return false;
        }
        let mut moved = false;
        if self.velocity != Vec2::ZERO {
            self.rotate(self.velocity * dt);
            moved = true;
            self.velocity *= (-DAMPING * dt).exp();
            if self.velocity.length() < 1e-3 {
                self.velocity = Vec2::ZERO;
            }
        }
        if limits.auto_rotate != 0.0 {
            self.rotate(Vec2::new(limits.auto_rotate * dt, 0.0));
            moved = true;
        }
        moved
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cam() -> CleanCamera {
        sanitize(
            &Camera3d::perspective(45.0)
                .eye([0.0, 0.0, 5.0])
                .orbit(OrbitControls::default()),
        )
    }

    #[test]
    fn hostile_numbers_become_usable() {
        let mut c = Camera3d::perspective(f32::NAN).eye([f32::INFINITY, 0.0, 0.0]);
        c.target = [f32::NAN; 3];
        c.up = [0.0, 0.0, 0.0];
        c.projection = Projection::Perspective {
            fov_y_degrees: 0.0,
            near: -1.0,
            far: -5.0,
        };
        let s = sanitize(&c);
        let m = OrbitCamera::new(s).matrices(0, 0);
        assert!(m.view_proj.is_finite());
        let CleanProjection::Perspective { fov_y, near, far } = s.projection else {
            panic!()
        };
        assert!(fov_y > 0.0 && near > 0.0 && far > near);
        // Eye on target, up along the view direction.
        let c = Camera3d::perspective(45.0)
            .eye([1.0; 3])
            .target([1.0; 3])
            .up([0.0, 0.0, -1.0]);
        let m = OrbitCamera::new(sanitize(&c)).matrices(100, 50);
        assert!(m.view_proj.is_finite());
    }

    #[test]
    fn the_orbit_starts_where_the_camera_is() {
        let c = sanitize(
            &Camera3d::perspective(45.0)
                .eye([3.0, 4.0, 0.0])
                .target([0.0; 3]),
        );
        let o = OrbitCamera::new(c);
        assert!(
            (o.eye() - Vec3::new(3.0, 4.0, 0.0)).length() < 1e-4,
            "{}",
            o.eye()
        );
        assert!((o.distance() - 5.0).abs() < 1e-5);
    }

    #[test]
    fn dragging_rotates_and_releasing_keeps_moving_then_stops() {
        let mut o = OrbitCamera::new(cam());
        let start = o.eye();
        o.apply(OrbitInput::DragStart(DragKind::Rotate), 600.0);
        assert!(o.apply(OrbitInput::DragMove { dx: 50.0, dy: 0.0 }, 600.0));
        assert!(
            !o.advance(1.0 / 60.0),
            "measuring during a drag does not move"
        );
        o.apply(OrbitInput::DragEnd, 600.0);
        let after_drag = o.eye();
        assert!((after_drag - start).length() > 0.1);
        assert!(o.is_animating());
        assert!(o.advance(1.0 / 60.0));
        assert!((o.eye() - after_drag).length() > 1e-4, "inertia moves it");
        for _ in 0..600 {
            o.advance(1.0 / 60.0);
        }
        assert!(!o.is_animating(), "inertia decays to rest");
        assert!(!o.advance(1.0 / 60.0));
    }

    #[test]
    fn pitch_and_distance_are_limited() {
        let mut o = OrbitCamera::new(cam());
        o.apply(OrbitInput::DragStart(DragKind::Rotate), 600.0);
        o.apply(OrbitInput::DragMove { dx: 0.0, dy: 1e9 }, 600.0);
        assert!(o.angles().1 <= MAX_PITCH + 1e-6);
        for _ in 0..1000 {
            o.apply(OrbitInput::Scroll { lines: 10.0 }, 600.0);
        }
        assert!((o.distance() - 50.0).abs() < 1e-3);
        for _ in 0..1000 {
            o.apply(OrbitInput::Pinch { scale: 2.0 }, 600.0);
        }
        assert!((o.distance() - 0.5).abs() < 1e-4);
        assert!(!o.apply(OrbitInput::Scroll { lines: f32::NAN }, 600.0));
        assert!(!o.apply(OrbitInput::Pinch { scale: -1.0 }, 600.0));
    }

    #[test]
    fn panning_moves_the_target_and_without_controls_nothing_moves() {
        let mut o = OrbitCamera::new(cam());
        o.apply(OrbitInput::DragStart(DragKind::Pan), 600.0);
        o.apply(OrbitInput::DragMove { dx: 100.0, dy: 0.0 }, 600.0);
        assert!(o.target().x < -0.1, "{}", o.target());
        let mut fixed = OrbitCamera::new(sanitize(&Camera3d::perspective(45.0)));
        assert!(!fixed.apply(OrbitInput::Scroll { lines: 1.0 }, 600.0));
        assert!(!fixed.advance(1.0));
    }

    #[test]
    fn auto_rotation_is_a_function_of_elapsed_time() {
        let c = Camera3d::perspective(45.0).orbit(OrbitControls {
            auto_rotate_degrees_per_second: 90.0,
            ..OrbitControls::default()
        });
        let mut a = OrbitCamera::new(sanitize(&c));
        let mut b = a.clone();
        a.advance(0.2);
        b.advance(0.1);
        b.advance(0.1);
        assert!((a.angles().0 - b.angles().0).abs() < 1e-5);
        assert!((a.angles().0 - b.angles().0).abs() < 1e-5);
    }

    #[test]
    fn a_ray_through_the_center_hits_the_target() {
        let o = OrbitCamera::new(cam());
        let m = o.matrices(640, 480);
        let r = m.ray(320.0, 240.0, 640, 480).unwrap();
        let to_target = (o.target() - r.origin).normalize();
        assert!(r.dir.dot(to_target) > 0.9999);
        let p = m.project(Vec3::ZERO, 640, 480).unwrap();
        assert!((p - Vec2::new(320.0, 240.0)).length() < 1e-2);
        // Orthographic too.
        let c = sanitize(&Camera3d::orthographic(4.0).orbit(OrbitControls::default()));
        let m = OrbitCamera::new(c).matrices(200, 100);
        let r = m.ray(150.0, 50.0, 200, 100).unwrap();
        assert!((r.dir - Vec3::NEG_Z).length() < 1e-4);
        assert!((r.origin.x - 2.0).abs() < 1e-3, "{}", r.origin);
    }
}
