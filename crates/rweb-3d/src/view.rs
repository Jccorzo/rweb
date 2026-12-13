//! A 3D view's state, without a GPU: the scene, its models, the camera, the surface, the
//! device, and whether a new frame is needed.
//!
//! [`Viewport`] is the one place each of these changes:
//!
//! - the **scene** ([`Viewport::set_scene`]): cleaned, its models wanted from the
//!   [`ModelStore`] (fetches are returned to the embedder), its shader canvas guarded once per
//!   distinct source, the orbit camera kept unless the scene's camera changed;
//! - the **device** ([`DeviceState`]): not started, ready, lost (every model loads again: the
//!   GPU copies are gone), or unavailable (no adapter: the view still loads models, orbits and
//!   picks, it only cannot draw);
//! - the **surface targets** ([`TargetsState`]): the size they were made for, or refused by
//!   the quota at a size (the view shows the error; a different size tries again);
//! - the **frame**: every change that alters what would be drawn bumps a version; a frame is
//!   needed only when the version differs from the last one presented, so a static scene
//!   costs nothing per frame.
//!
//! There is no clock: [`Viewport::advance`] takes the elapsed time from the caller.

use std::rc::Rc;

use rweb::scene::{Camera3d, Scene3dDesc};

use crate::camera::{OrbitCamera, OrbitInput};
use crate::draw::{CleanScene, DrawList, PickHit, pick};
use crate::loader::GltfLimits;
use crate::loading::{Delivered, FetchRequest, Generation, ModelStore, Phase};
use crate::quota::{GpuAccount, QuotaError};
use crate::wgsl_guard::{GuardedShader, ShaderError, ShaderPolicy, ShaderUniforms, guard};

/// The GPU device's state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceState {
    /// Not asked for yet.
    NotStarted,
    /// Ready to draw.
    Ready,
    /// Lost (a driver reset, a timeout): models load again when a new device is ready.
    Lost(String),
    /// No adapter or device could be had.
    Unavailable(String),
}

/// The surface's render targets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TargetsState {
    /// None made yet.
    Unsized,
    /// Made for this size.
    Ready {
        /// Width.
        width: u32,
        /// Height.
        height: u32,
    },
    /// The quota refused them at this size.
    Refused {
        /// Width.
        width: u32,
        /// Height.
        height: u32,
        /// Why.
        error: QuotaError,
    },
}

/// The shader canvas's state.
#[derive(Clone, Debug)]
pub enum ShaderState {
    /// The scene has none.
    None,
    /// Guarded and ready.
    Ready(Rc<GuardedShader>),
    /// Refused by the guard.
    Refused(ShaderError),
}

/// What the view shows, derived from the states above.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViewStatus {
    /// No scene.
    Empty,
    /// Models still loading.
    Loading {
        /// Models not loaded yet.
        models: usize,
    },
    /// Drawn (or drawable).
    Ready,
    /// Something the user should see instead of (or over) the scene.
    Error(String),
}

/// What one frame needs.
#[derive(Clone, Debug)]
pub struct FrameInput {
    /// The draws.
    pub draw: DrawList,
    /// The shader canvas and its uniforms.
    pub shader: Option<(Rc<GuardedShader>, ShaderUniforms)>,
    /// The version this frame shows.
    pub version: u64,
}

/// A 3D view's state. See the module documentation.
#[derive(Debug)]
pub struct Viewport {
    scene: Option<CleanScene>,
    camera_desc: Option<Camera3d>,
    orbit: Option<OrbitCamera>,
    store: ModelStore,
    shader: ShaderState,
    shader_hash: Option<[u8; 32]>,
    shader_params: [[f32; 4]; 4],
    policy: ShaderPolicy,
    width: u32,
    height: u32,
    scale: f32,
    device: DeviceState,
    targets: TargetsState,
    version: u64,
    presented: Option<u64>,
    time: f32,
    frames: u32,
    pointer: Option<[f32; 2]>,
    pointer_down: bool,
}

impl Viewport {
    /// An empty view whose GPU memory is charged to `account`.
    pub fn new(account: GpuAccount, limits: GltfLimits, policy: ShaderPolicy) -> Self {
        Self {
            scene: None,
            camera_desc: None,
            orbit: None,
            store: ModelStore::new(account, limits),
            shader: ShaderState::None,
            shader_hash: None,
            shader_params: [[0.0; 4]; 4],
            policy,
            width: 0,
            height: 0,
            scale: 1.0,
            device: DeviceState::NotStarted,
            targets: TargetsState::Unsized,
            version: 1,
            presented: None,
            time: 0.0,
            frames: 0,
            pointer: None,
            pointer_down: false,
        }
    }

    fn bump(&mut self) {
        self.version += 1;
    }

    /// Shows `desc`. Returns the model fetches the embedder should make.
    pub fn set_scene(&mut self, desc: &Scene3dDesc) -> Vec<FetchRequest> {
        let clean = CleanScene::new(desc);
        if self.camera_desc.as_ref() != Some(&desc.camera) || self.orbit.is_none() {
            self.orbit = Some(OrbitCamera::new(clean.camera));
            self.camera_desc = Some(desc.camera);
        }
        let fetches = self.store.want(clean.sources());
        match &clean.shader {
            None => {
                self.shader = ShaderState::None;
                self.shader_hash = None;
            }
            Some(canvas) => {
                let hash = *blake3::hash(canvas.source.as_bytes()).as_bytes();
                if self.shader_hash != Some(hash) {
                    self.shader = match guard(&canvas.source, &self.policy) {
                        Ok(g) => ShaderState::Ready(Rc::new(g)),
                        Err(e) => ShaderState::Refused(e),
                    };
                    self.shader_hash = Some(hash);
                }
                self.shader_params = canvas.params;
            }
        }
        if self.scene.as_ref() != Some(&clean) {
            self.scene = Some(clean);
            self.bump();
        }
        fetches
    }

    /// The scene shown, cleaned.
    pub fn scene(&self) -> Option<&CleanScene> {
        self.scene.as_ref()
    }

    /// The models.
    pub fn store(&self) -> &ModelStore {
        &self.store
    }

    /// The models, mutably (the renderer uploads from them).
    pub fn store_mut(&mut self) -> &mut ModelStore {
        &mut self.store
    }

    /// The orbit camera.
    pub fn orbit(&self) -> Option<&OrbitCamera> {
        self.orbit.as_ref()
    }

    /// The shader canvas's state.
    pub fn shader(&self) -> &ShaderState {
        &self.shader
    }

    /// The surface is `width` × `height` physical pixels, `scale` physical per logical.
    pub fn resize(&mut self, width: u32, height: u32, scale: f32) {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale.min(8.0)
        } else {
            1.0
        };
        if (width, height) != (self.width, self.height) || scale != self.scale {
            self.width = width;
            self.height = height;
            self.scale = scale;
            self.bump();
        }
    }

    /// The surface size, physical pixels.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Physical pixels per logical pixel.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Applies orbit input. Returns whether the camera moved.
    pub fn orbit_input(&mut self, input: OrbitInput) -> bool {
        let h = self.height as f32 / self.scale;
        let moved = self.orbit.as_mut().is_some_and(|o| o.apply(input, h));
        if moved {
            self.bump();
        }
        moved
    }

    /// Lets `dt` seconds pass (inertia, auto-rotation, shader time). Returns whether the view
    /// changed.
    pub fn advance(&mut self, dt: f32) -> bool {
        let dt = if dt.is_finite() {
            dt.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let moved = self.orbit.as_mut().is_some_and(|o| o.advance(dt));
        self.time += dt;
        let shader_moves =
            dt > 0.0 && matches!(&self.shader, ShaderState::Ready(g) if g.reads_time());
        if moved || shader_moves {
            self.bump();
        }
        moved || shader_moves
    }

    /// Whether the view changes by itself (camera inertia or auto-rotation, a shader that
    /// reads the time, images still decoding): the caller should keep advancing and pumping.
    pub fn is_animating(&self) -> bool {
        self.orbit.as_ref().is_some_and(OrbitCamera::is_animating)
            || matches!(&self.shader, ShaderState::Ready(g) if g.reads_time())
            || self.store.pending_images() > 0
    }

    /// The pointer is at `pos` (physical pixels), or outside; the primary button is `down`.
    pub fn set_pointer(&mut self, pos: Option<[f32; 2]>, down: bool) {
        let pos = pos.filter(|p| p[0].is_finite() && p[1].is_finite());
        if pos != self.pointer || down != self.pointer_down {
            self.pointer = pos;
            self.pointer_down = down;
            if matches!(&self.shader, ShaderState::Ready(g) if g.reads_pointer()) {
                self.bump();
            }
        }
    }

    /// A fetch result: see [`ModelStore::deliver`].
    pub fn deliver(
        &mut self,
        src: &str,
        generation: Generation,
        result: Result<Vec<u8>, String>,
    ) -> Delivered {
        let d = self.store.deliver(src, generation, result);
        if d == Delivered::Applied {
            self.bump();
        }
        d
    }

    /// Decodes one pending image. Returns whether more remain.
    pub fn pump(&mut self) -> bool {
        let before = self.store.pending_images();
        let more = self.store.pump();
        if self.store.pending_images() != before {
            self.bump();
        }
        more
    }

    /// The device.
    pub fn device(&self) -> &DeviceState {
        &self.device
    }

    /// A device is ready.
    pub fn device_ready(&mut self) {
        self.device = DeviceState::Ready;
        self.targets = TargetsState::Unsized;
        self.presented = None;
        self.bump();
    }

    /// The device was lost. Every model loads again (the returned fetches).
    pub fn device_lost(&mut self, reason: impl Into<String>) -> Vec<FetchRequest> {
        self.device = DeviceState::Lost(reason.into());
        self.targets = TargetsState::Unsized;
        self.presented = None;
        self.bump();
        self.store.restart_all()
    }

    /// No device can be had.
    pub fn device_unavailable(&mut self, reason: impl Into<String>) {
        self.device = DeviceState::Unavailable(reason.into());
        self.targets = TargetsState::Unsized;
    }

    /// Ask for a device again (after a loss).
    pub fn retry_device(&mut self) {
        if matches!(self.device, DeviceState::Lost(_)) {
            self.device = DeviceState::NotStarted;
        }
    }

    /// The targets.
    pub fn targets(&self) -> &TargetsState {
        &self.targets
    }

    /// Targets were made for `width` × `height`.
    pub fn targets_ready(&mut self, width: u32, height: u32) {
        self.targets = TargetsState::Ready { width, height };
    }

    /// The quota refused targets for `width` × `height`.
    pub fn targets_refused(&mut self, width: u32, height: u32, error: QuotaError) {
        self.targets = TargetsState::Refused {
            width,
            height,
            error,
        };
    }

    /// Whether a frame should be drawn now.
    pub fn needs_frame(&self) -> bool {
        let refused_here = matches!(
            self.targets,
            TargetsState::Refused { width, height, .. } if (width, height) == (self.width, self.height)
        );
        self.device == DeviceState::Ready
            && self.width > 0
            && self.height > 0
            && self.scene.is_some()
            && !refused_here
            && self.presented != Some(self.version)
    }

    /// What the next frame draws.
    pub fn frame_input(&self) -> Option<FrameInput> {
        let scene = self.scene.as_ref()?;
        let orbit = self.orbit.as_ref()?;
        let camera = orbit.matrices(self.width, self.height);
        let draw = DrawList::build(scene, &self.store, camera, self.width, self.height);
        let shader = match &self.shader {
            ShaderState::Ready(g) => Some((
                g.clone(),
                ShaderUniforms {
                    resolution: [self.width as f32, self.height as f32],
                    pointer: self.pointer.unwrap_or([-1.0, -1.0]),
                    time: self.time,
                    frame: self.frames,
                    pointer_down: u32::from(self.pointer_down),
                    reserved: 0,
                    params: self.shader_params,
                },
            )),
            _ => None,
        };
        Some(FrameInput {
            draw,
            shader,
            version: self.version,
        })
    }

    /// The frame for `version` is on screen.
    pub fn presented(&mut self, version: u64) {
        self.presented = Some(version);
        self.frames = self.frames.wrapping_add(1);
    }

    /// The version the next frame would show.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The nearest pickable model under `(x, y)`, physical pixels from the surface's top left.
    pub fn pick(&self, x: f32, y: f32) -> Option<PickHit> {
        let scene = self.scene.as_ref()?;
        let camera = self.orbit.as_ref()?.matrices(self.width, self.height);
        pick(scene, &self.store, &camera, x, y, self.width, self.height)
    }

    /// What the view shows.
    pub fn status(&self) -> ViewStatus {
        if let TargetsState::Refused { error, .. } = &self.targets {
            return ViewStatus::Error(error.to_string());
        }
        if let ShaderState::Refused(e) = &self.shader {
            return ViewStatus::Error(e.to_string());
        }
        let Some(scene) = &self.scene else {
            return ViewStatus::Empty;
        };
        let mut loading = 0;
        let mut errors = Vec::new();
        for src in scene.sources() {
            match self.store.phase(src) {
                Some(Phase::Fetching) => loading += 1,
                Some(Phase::Failed) => {
                    if let Some(e) = self.store.error(src) {
                        errors.push(format!("{src}: {e}"));
                    }
                }
                _ => {}
            }
        }
        if !errors.is_empty() {
            return ViewStatus::Error(errors.join("\n"));
        }
        if let DeviceState::Lost(r) | DeviceState::Unavailable(r) = &self.device {
            return ViewStatus::Error(format!("3D is not available: {r}"));
        }
        if loading > 0 {
            ViewStatus::Loading { models: loading }
        } else {
            ViewStatus::Ready
        }
    }
}
