//! The wgpu renderer (feature `wgpu`): forward PBR with MSAA, instanced draws, the shader
//! canvas, and the surfaces frames are presented through.
//!
//! - [`GpuContext`]: an adapter, a device and a queue of rweb's own, with the device's
//!   failures (loss, uncaptured errors) recorded instead of panicking.
//! - [`Renderer`]: pipelines, every model's GPU copy (keyed by content, so a new scene with
//!   the same models uploads nothing), render targets; every buffer and texture is created
//!   through the quota ([`QuotaAllocator`]), so a scene over budget is refused before anything
//!   is created on the GPU.
//! - [`WgpuSurface`]: where a frame is resolved and how it reaches the screen. Two
//!   implementations are provided. [`ReadbackSurface`]: the frame is rendered offscreen, read
//!   back, and painted by the embedder as an image (what the GPUI view uses; it waits for the
//!   mapped buffer by polling the device, so it does not work on WebGPU, where that wait never
//!   completes). [`PresentSurface`]: the frame is rendered into a `wgpu::Surface` (a web
//!   canvas, or a window) and presented, with no copy; [`GpuContext::request_presenting`]
//!   makes both, the adapter chosen for that surface. A shared-device surface (rendering into
//!   a texture the window's compositor samples directly) needs a hook GPUI does not offer; see
//!   `docs/THREE_D.md`.
//!
//! Output is sRGB-correct: shading is linear, base color and emissive textures are decoded
//! from sRGB in the shader, and frames are resolved into an `Rgba8UnormSrgb` target.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

pub use wgpu;

use bytemuck::{Pod, Zeroable};
use glam::Mat4;

use crate::draw::DrawList;
use crate::loader::{AlphaMode, ContentHash, ImageState, Material, ModelData, Vertex};
use crate::loading::ModelStore;
use crate::quota::{
    Accounted, BufferKind, GpuAccount, GpuAlloc, GpuBackend, QuotaAllocator, QuotaError,
    Reservation, TextureFormat, TextureUse,
};
use crate::view::FrameInput;
use crate::wgsl_guard::{GuardedShader, ShaderUniforms};

/// Why a frame was not drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenderError {
    /// The quota refused the frame's targets or buffers (nothing was created).
    Quota(QuotaError),
    /// The device was lost or failed; a new [`GpuContext`] and [`Renderer`] are needed.
    Device(String),
    /// The surface could not present (a readback failed).
    Surface(String),
}

impl std::fmt::Display for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Quota(e) => write!(f, "{e}"),
            Self::Device(m) => write!(f, "the GPU device failed: {m}"),
            Self::Surface(m) => write!(f, "the frame could not be presented: {m}"),
        }
    }
}

impl std::error::Error for RenderError {}

impl From<QuotaError> for RenderError {
    fn from(e: QuotaError) -> Self {
        Self::Quota(e)
    }
}

// --- Context -----------------------------------------------------------------------------------

/// rweb's own wgpu device.
#[derive(Debug, Clone)]
pub struct GpuContext {
    /// The device.
    pub device: wgpu::Device,
    /// Its queue.
    pub queue: wgpu::Queue,
    /// What the adapter is.
    pub adapter: wgpu::AdapterInfo,
    /// The MSAA sample count used: 4, or 1 where the adapter cannot.
    pub samples: u32,
    failure: Arc<Mutex<Option<String>>>,
}

impl GpuContext {
    /// Asks for an adapter and a device (any backend wgpu was built with, high performance
    /// preferred). Fails with a reason when there is none.
    pub async fn request() -> Result<Self, String> {
        let instance = instance().await;
        Self::on(&instance, None, wgpu::TextureFormat::Rgba8UnormSrgb)
            .await
            .map(|(ctx, _)| ctx)
    }

    /// A device for presenting to `target` (on the web a canvas:
    /// `wgpu::SurfaceTarget::Canvas` or `OffscreenCanvas`), and the [`PresentSurface`] over it.
    /// The surface is made first and the adapter is one that can present to it (on WebGL the
    /// canvas's own context). On the web, WebGPU is used where the browser has it, WebGL 2
    /// otherwise. Fails with a reason when there is no such adapter or the surface supports no
    /// format the renderer can draw into.
    pub async fn request_presenting(
        target: impl Into<wgpu::SurfaceTarget<'static>>,
    ) -> Result<(Self, PresentSurface), String> {
        let instance = instance().await;
        let surface = instance
            .create_surface(target)
            .map_err(|e| format!("no surface: {e}"))?;
        // The format the renderer draws into decides the multisampling support; the adapter
        // is not known yet, so it is asked again once it is.
        let probe = wgpu::TextureFormat::Rgba8UnormSrgb;
        let (mut ctx, adapter) = Self::on(&instance, Some(&surface), probe).await?;
        let plan = SurfacePlan::choose(&surface.get_capabilities(&adapter))?;
        if plan.view_format != probe {
            ctx.samples = msaa_samples(&adapter, plan.view_format);
        }
        let present = PresentSurface {
            surface,
            device: ctx.device.clone(),
            plan,
            size: (0, 0),
            charge: None,
            frame: None,
            unavailable: None,
            frames: 0,
        };
        Ok((ctx, present))
    }

    /// An adapter compatible with `surface` (if any) on `instance`, and its device.
    async fn on(
        instance: &wgpu::Instance,
        surface: Option<&wgpu::Surface<'_>>,
        color: wgpu::TextureFormat,
    ) -> Result<(Self, wgpu::Adapter), String> {
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                force_fallback_adapter: false,
                compatible_surface: surface,
                apply_limit_buckets: false,
            })
            .await
            .map_err(|e| format!("no GPU adapter: {e}"))?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                label: Some("rweb-3d"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::downlevel_webgl2_defaults()
                    .using_resolution(adapter.limits()),
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                trace: wgpu::Trace::Off,
            })
            .await
            .map_err(|e| format!("no GPU device: {e}"))?;
        let failure: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let lost = failure.clone();
        device.set_device_lost_callback(move |reason, message| {
            if let Ok(mut f) = lost.lock() {
                f.get_or_insert_with(|| format!("device lost ({reason:?}): {message}"));
            }
        });
        let errors = failure.clone();
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
            if let Ok(mut f) = errors.lock() {
                f.get_or_insert_with(|| e.to_string());
            }
        }));
        let samples = msaa_samples(&adapter, color);
        Ok((
            Self {
                device,
                queue,
                adapter: adapter.get_info(),
                samples,
                failure,
            },
            adapter,
        ))
    }

    /// [`GpuContext::request`], blocking (not on the web, where the browser's event loop must
    /// run).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn blocking() -> Result<Self, String> {
        pollster::block_on(Self::request())
    }

    /// Why the device failed, if it did. Once failed it stays failed.
    pub fn failure(&self) -> Option<String> {
        self.failure.lock().ok().and_then(|f| f.clone())
    }

    /// With MSAA off (for tests, and for embedders that want it off).
    #[must_use]
    pub fn without_msaa(mut self) -> Self {
        self.samples = 1;
        self
    }
}

/// A wgpu instance with every back end wgpu was built with. On the web, WebGPU only where the
/// browser has it (otherwise WebGL 2): a WebGPU instance without WebGPU finds no adapter.
async fn instance() -> wgpu::Instance {
    let desc = wgpu::InstanceDescriptor::new_without_display_handle();
    #[cfg(target_arch = "wasm32")]
    {
        wgpu::util::new_instance_with_webgpu_detection(desc).await
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        wgpu::Instance::new(desc)
    }
}

/// 4 when the adapter can multisample `color` and the depth format four times, else 1.
fn msaa_samples(adapter: &wgpu::Adapter, color: wgpu::TextureFormat) -> u32 {
    let msaa = |format| {
        adapter
            .get_texture_format_features(format)
            .flags
            .sample_count_supported(4)
    };
    if msaa(color) && msaa(wgpu::TextureFormat::Depth32Float) {
        4
    } else {
        1
    }
}

/// Creates wgpu resources for the quota allocator.
#[derive(Debug)]
pub struct WgpuBackend {
    device: wgpu::Device,
}

impl WgpuBackend {
    /// A backend on `device`.
    pub fn new(device: wgpu::Device) -> Self {
        Self { device }
    }
}

/// The quota's name for a color format the renderer can draw into, if it has one.
fn quota_format(f: wgpu::TextureFormat) -> Option<TextureFormat> {
    Some(match f {
        wgpu::TextureFormat::Rgba8Unorm => TextureFormat::Rgba8Unorm,
        wgpu::TextureFormat::Rgba8UnormSrgb => TextureFormat::Rgba8UnormSrgb,
        wgpu::TextureFormat::Bgra8Unorm => TextureFormat::Bgra8Unorm,
        wgpu::TextureFormat::Bgra8UnormSrgb => TextureFormat::Bgra8UnormSrgb,
        wgpu::TextureFormat::Rgba16Float => TextureFormat::Rgba16Float,
        _ => return None,
    })
}

fn wgpu_format(f: TextureFormat) -> wgpu::TextureFormat {
    match f {
        TextureFormat::R8Unorm => wgpu::TextureFormat::R8Unorm,
        TextureFormat::Rg8Unorm => wgpu::TextureFormat::Rg8Unorm,
        TextureFormat::Rgba8Unorm => wgpu::TextureFormat::Rgba8Unorm,
        TextureFormat::Rgba8UnormSrgb => wgpu::TextureFormat::Rgba8UnormSrgb,
        TextureFormat::Bgra8Unorm => wgpu::TextureFormat::Bgra8Unorm,
        TextureFormat::Bgra8UnormSrgb => wgpu::TextureFormat::Bgra8UnormSrgb,
        TextureFormat::Rgba16Float => wgpu::TextureFormat::Rgba16Float,
        TextureFormat::Rgba32Float => wgpu::TextureFormat::Rgba32Float,
        TextureFormat::Depth32Float => wgpu::TextureFormat::Depth32Float,
    }
}

impl GpuBackend for WgpuBackend {
    type Buffer = wgpu::Buffer;
    type Texture = wgpu::Texture;

    fn create_buffer(&mut self, alloc: &GpuAlloc, label: &str) -> wgpu::Buffer {
        let (kind, bytes) = match *alloc {
            GpuAlloc::Buffer { kind, bytes } => (kind, bytes),
            GpuAlloc::Texture { .. } => (BufferKind::Storage, 4),
        };
        use wgpu::BufferUsages as U;
        let usage = match kind {
            BufferKind::Vertex | BufferKind::Instance => U::VERTEX | U::COPY_DST,
            BufferKind::Index => U::INDEX | U::COPY_DST,
            BufferKind::Uniform => U::UNIFORM | U::COPY_DST,
            BufferKind::Storage => U::STORAGE | U::COPY_DST,
            BufferKind::Readback => U::MAP_READ | U::COPY_DST,
        };
        self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            // wgpu copies in 4-byte units; every size rweb asks for already is one.
            size: bytes.max(4).next_multiple_of(4),
            usage,
            mapped_at_creation: false,
        })
    }

    fn create_texture(&mut self, alloc: &GpuAlloc, label: &str) -> wgpu::Texture {
        let GpuAlloc::Texture {
            format,
            width,
            height,
            layers,
            mip_levels,
            samples,
            usage,
        } = *alloc
        else {
            return self.create_texture(
                &GpuAlloc::texture_2d(TextureFormat::Rgba8Unorm, 1, 1, TextureUse::Sampled),
                label,
            );
        };
        use wgpu::TextureUsages as U;
        let usage = match usage {
            TextureUse::Sampled => U::TEXTURE_BINDING | U::COPY_DST,
            TextureUse::RenderTarget => U::RENDER_ATTACHMENT | U::COPY_SRC | U::TEXTURE_BINDING,
            TextureUse::MultisampleTarget | TextureUse::Depth => U::RENDER_ATTACHMENT,
        };
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: layers,
            },
            mip_level_count: mip_levels,
            sample_count: samples,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu_format(format),
            usage,
            view_formats: &[],
        })
    }
}

// --- Surfaces ----------------------------------------------------------------------------------

/// Where a frame is resolved, and how it reaches the screen. See the module documentation.
pub trait WgpuSurface {
    /// The format frames are resolved into.
    fn format(&self) -> wgpu::TextureFormat;

    /// Makes sure the targets for `width` × `height` exist, through `alloc` (the new ones are
    /// created before the old ones are released).
    fn prepare(
        &mut self,
        alloc: &mut QuotaAllocator<WgpuBackend>,
        width: u32,
        height: u32,
    ) -> Result<(), QuotaError>;

    /// The view the frame is resolved into (after [`WgpuSurface::prepare`]).
    fn target(&self) -> Option<&wgpu::TextureView>;

    /// Records what follows the scene pass (a copy out, for a readback).
    fn after_pass(&mut self, encoder: &mut wgpu::CommandEncoder);

    /// After the frame was submitted: makes it available to whoever presents it.
    fn finish(&mut self, ctx: &GpuContext) -> Result<(), RenderError>;

    /// Why [`WgpuSurface::target`] has no view after [`WgpuSurface::prepare`], when the surface
    /// knows (a presented surface that was lost, say).
    fn unavailable(&self) -> Option<String> {
        None
    }
}

/// The surface that works everywhere: frames are rendered offscreen and read back into
/// [`ReadbackSurface::pixels`] (BGRA, 8 bits per channel, sRGB, top row first, straight
/// alpha, as GPUI's images are), for the embedder to paint as an image. The readback buffer and pixel
/// vector are reused between frames of the same size.
#[derive(Debug, Default)]
pub struct ReadbackSurface {
    size: (u32, u32),
    color: Option<(Accounted<wgpu::Texture>, wgpu::TextureView)>,
    readback: Option<Accounted<wgpu::Buffer>>,
    padded_row: u32,
    pixels: Vec<u8>,
    frames: u64,
}

impl ReadbackSurface {
    /// An empty surface.
    pub fn new() -> Self {
        Self::default()
    }

    /// The last frame's pixels: BGRA, `width × height × 4` bytes.
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// The last frame's size.
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Frames read back so far.
    pub fn frames(&self) -> u64 {
        self.frames
    }
}

impl WgpuSurface for ReadbackSurface {
    fn format(&self) -> wgpu::TextureFormat {
        wgpu::TextureFormat::Rgba8UnormSrgb
    }

    fn prepare(
        &mut self,
        alloc: &mut QuotaAllocator<WgpuBackend>,
        width: u32,
        height: u32,
    ) -> Result<(), QuotaError> {
        if self.size == (width, height) && self.color.is_some() {
            return Ok(());
        }
        let padded_row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        // New first, then the old are dropped: the quota sees both for a moment.
        let color = alloc.texture(
            GpuAlloc::texture_2d(
                TextureFormat::Rgba8UnormSrgb,
                width,
                height,
                TextureUse::RenderTarget,
            ),
            "rweb-3d resolve",
        )?;
        let readback = alloc.buffer(
            BufferKind::Readback,
            u64::from(padded_row) * u64::from(height),
            "rweb-3d readback",
        )?;
        let view = color.create_view(&wgpu::TextureViewDescriptor::default());
        self.color = Some((color, view));
        self.readback = Some(readback);
        self.padded_row = padded_row;
        self.size = (width, height);
        Ok(())
    }

    fn target(&self) -> Option<&wgpu::TextureView> {
        self.color.as_ref().map(|(_, v)| v)
    }

    fn after_pass(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let (Some((color, _)), Some(buf)) = (&self.color, &self.readback) else {
            return;
        };
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: color,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.padded_row),
                    rows_per_image: Some(self.size.1),
                },
            },
            wgpu::Extent3d {
                width: self.size.0,
                height: self.size.1,
                depth_or_array_layers: 1,
            },
        );
    }

    fn finish(&mut self, ctx: &GpuContext) -> Result<(), RenderError> {
        let Some(buf) = &self.readback else {
            return Err(RenderError::Surface("no readback buffer".into()));
        };
        let result: Arc<Mutex<Option<Result<(), String>>>> = Arc::new(Mutex::new(None));
        let slot = result.clone();
        buf.map_async(wgpu::MapMode::Read, .., move |r| {
            if let Ok(mut s) = slot.lock() {
                *s = Some(r.map_err(|e| e.to_string()));
            }
        });
        ctx.device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| RenderError::Device(e.to_string()))?;
        let mapped = result.lock().ok().and_then(|mut r| r.take());
        match mapped {
            Some(Ok(())) => {}
            Some(Err(e)) => return Err(RenderError::Surface(e)),
            None => return Err(RenderError::Surface("the readback did not complete".into())),
        }
        let (w, h) = self.size;
        let row = (w * 4) as usize;
        self.pixels.resize(row * h as usize, 0);
        {
            let data = buf
                .get_mapped_range(..)
                .map_err(|e| RenderError::Surface(e.to_string()))?;
            for y in 0..h as usize {
                let src = &data[y * self.padded_row as usize..][..row];
                let dst = &mut self.pixels[y * row..][..row];
                for (d, s) in dst
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(src.as_chunks::<4>().0)
                {
                    let a = s[3];
                    // Rendered premultiplied; images are straight alpha.
                    let un = |c: u8| match a {
                        0 => 0,
                        255 => c,
                        _ => {
                            ((u16::from(c) * 255 + u16::from(a) / 2) / u16::from(a)).min(255) as u8
                        }
                    };
                    d.copy_from_slice(&[un(s[2]), un(s[1]), un(s[0]), a]);
                }
            }
        }
        buf.unmap();
        self.frames += 1;
        Ok(())
    }
}

/// How a [`PresentSurface`] is configured, chosen once from the surface's capabilities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfacePlan {
    /// The format of the surface's textures.
    pub surface_format: wgpu::TextureFormat,
    /// The format frames are drawn through: always sRGB, so shading stays linear. It is
    /// `surface_format` itself when that is sRGB, else its sRGB view (a WebGPU canvas offers only
    /// `rgba8unorm` and `bgra8unorm`, and takes their sRGB views).
    pub view_format: wgpu::TextureFormat,
    /// Premultiplied when the surface composites it (frames are drawn premultiplied), else
    /// what the surface offers.
    pub alpha_mode: wgpu::CompositeAlphaMode,
    /// `Fifo` (vsync, always available) when offered, else the surface's first mode.
    pub present_mode: wgpu::PresentMode,
}

impl SurfacePlan {
    /// The formats a surface may have, in order of preference, with the view each is drawn
    /// through: RGBA first (the renderer's own targets are RGBA), sRGB formats as themselves.
    const FORMATS: [(wgpu::TextureFormat, wgpu::TextureFormat); 4] = [
        (
            wgpu::TextureFormat::Rgba8UnormSrgb,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        ),
        (
            wgpu::TextureFormat::Bgra8UnormSrgb,
            wgpu::TextureFormat::Bgra8UnormSrgb,
        ),
        (
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        ),
        (
            wgpu::TextureFormat::Bgra8Unorm,
            wgpu::TextureFormat::Bgra8UnormSrgb,
        ),
    ];

    /// The plan for a surface with `caps`, or why there is none (the surface cannot present
    /// with this adapter, or offers no 8-bit RGBA or BGRA format).
    pub fn choose(caps: &wgpu::SurfaceCapabilities) -> Result<Self, String> {
        if caps.formats.is_empty() {
            return Err("the surface cannot present with this GPU adapter".into());
        }
        let (surface_format, view_format) = Self::FORMATS
            .into_iter()
            .find(|(f, _)| caps.formats.contains(f))
            .ok_or_else(|| {
                format!(
                    "the surface offers no 8-bit RGBA or BGRA format ({:?})",
                    caps.formats
                )
            })?;
        let alpha_mode = if caps
            .alpha_modes
            .contains(&wgpu::CompositeAlphaMode::PreMultiplied)
        {
            wgpu::CompositeAlphaMode::PreMultiplied
        } else {
            caps.alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Auto)
        };
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Fifo) {
            wgpu::PresentMode::Fifo
        } else {
            caps.present_modes
                .first()
                .copied()
                .unwrap_or(wgpu::PresentMode::AutoVsync)
        };
        Ok(Self {
            surface_format,
            view_format,
            alpha_mode,
            present_mode,
        })
    }

    /// The configuration for `width` × `height` (both at least 1).
    pub fn config(&self, width: u32, height: u32) -> wgpu::SurfaceConfiguration {
        wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: self.surface_format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: width.max(1),
            height: height.max(1),
            present_mode: self.present_mode,
            desired_maximum_frame_latency: 2,
            alpha_mode: self.alpha_mode,
            view_formats: if self.view_format == self.surface_format {
                Vec::new()
            } else {
                vec![self.view_format]
            },
        }
    }

    /// What the surface's textures at `width` × `height` are charged to the quota: as many
    /// as [`PresentSurface::IMAGES`] (the swap chain's images, which the compositor holds).
    pub fn charge(&self, width: u32, height: u32) -> GpuAlloc {
        GpuAlloc::Texture {
            format: quota_format(self.view_format).unwrap_or(TextureFormat::Rgba8UnormSrgb),
            width,
            height,
            layers: PresentSurface::IMAGES,
            mip_levels: 1,
            samples: 1,
            usage: TextureUse::RenderTarget,
        }
    }
}

/// Frames drawn into a `wgpu::Surface` and presented, with no copy: on the web a canvas, so
/// the 3D view works where [`ReadbackSurface`] cannot (WebGPU never completes its wait). Made
/// with its device by [`GpuContext::request_presenting`].
///
/// [`WgpuSurface::prepare`] configures the surface when the size changes (the swap chain's
/// images are charged to the quota first, and a refusal configures nothing) and acquires the
/// next texture; [`WgpuSurface::finish`] presents it. A surface that is outdated is
/// configured again once; one that is lost, timed out or occluded draws nothing, and
/// [`WgpuSurface::unavailable`] says why (a lost surface needs a new one from its target).
pub struct PresentSurface {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    plan: SurfacePlan,
    size: (u32, u32),
    charge: Option<Reservation>,
    frame: Option<(wgpu::SurfaceTexture, wgpu::TextureView)>,
    unavailable: Option<String>,
    frames: u64,
}

impl std::fmt::Debug for PresentSurface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PresentSurface")
            .field("plan", &self.plan)
            .field("size", &self.size)
            .field("frames", &self.frames)
            .finish_non_exhaustive()
    }
}

impl PresentSurface {
    /// The swap chain images charged per surface: the frame being drawn and the two the
    /// configuration lets the compositor hold.
    pub const IMAGES: u32 = 3;

    /// How it is configured.
    pub fn plan(&self) -> SurfacePlan {
        self.plan
    }

    /// The configured size (zero before the first frame).
    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Frames presented so far.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    fn configure(&mut self) {
        self.surface
            .configure(&self.device, &self.plan.config(self.size.0, self.size.1));
    }

    /// The next texture, configuring the surface again once if it is outdated.
    fn acquire(&mut self) -> Result<wgpu::SurfaceTexture, String> {
        for retry in [true, false] {
            match self.surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(t)
                | wgpu::CurrentSurfaceTexture::Suboptimal(t) => return Ok(t),
                wgpu::CurrentSurfaceTexture::Outdated if retry => self.configure(),
                wgpu::CurrentSurfaceTexture::Outdated => {
                    return Err("the surface stays outdated after configuring it".into());
                }
                wgpu::CurrentSurfaceTexture::Lost => {
                    return Err("the surface was lost; it needs a new one".into());
                }
                wgpu::CurrentSurfaceTexture::Timeout => {
                    return Err("the surface timed out; the frame was skipped".into());
                }
                wgpu::CurrentSurfaceTexture::Occluded => {
                    return Err("the surface is not visible; the frame was skipped".into());
                }
                wgpu::CurrentSurfaceTexture::Validation => {
                    return Err("the surface refused the frame (a validation error)".into());
                }
            }
        }
        Err("the surface has no texture".into())
    }
}

impl WgpuSurface for PresentSurface {
    fn format(&self) -> wgpu::TextureFormat {
        self.plan.view_format
    }

    fn prepare(
        &mut self,
        alloc: &mut QuotaAllocator<WgpuBackend>,
        width: u32,
        height: u32,
    ) -> Result<(), QuotaError> {
        // A texture of the last frame that was not presented must go before configuring.
        self.frame = None;
        self.unavailable = None;
        if self.size != (width, height) || self.charge.is_none() {
            // New first, then the old is released: the quota sees both for a moment.
            let charge = alloc.account().reserve(self.plan.charge(width, height))?;
            self.size = (width, height);
            self.configure();
            self.charge = Some(charge);
        }
        match self.acquire() {
            Ok(texture) => {
                let view = texture.texture.create_view(&wgpu::TextureViewDescriptor {
                    format: Some(self.plan.view_format),
                    ..Default::default()
                });
                self.frame = Some((texture, view));
            }
            Err(why) => self.unavailable = Some(why),
        }
        Ok(())
    }

    fn target(&self) -> Option<&wgpu::TextureView> {
        self.frame.as_ref().map(|(_, v)| v)
    }

    fn after_pass(&mut self, _encoder: &mut wgpu::CommandEncoder) {}

    fn finish(&mut self, ctx: &GpuContext) -> Result<(), RenderError> {
        let Some((texture, _)) = self.frame.take() else {
            return Err(RenderError::Surface(
                self.unavailable
                    .clone()
                    .unwrap_or_else(|| "no frame to present".into()),
            ));
        };
        ctx.queue.present(texture);
        self.frames += 1;
        Ok(())
    }

    fn unavailable(&self) -> Option<String> {
        self.unavailable.clone()
    }
}

// --- GPU data layouts --------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CameraRaw {
    view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
    ambient: [f32; 4],
    light_count: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
struct LightRaw {
    color: [f32; 4],
    /// xyz position, w kind.
    position: [f32; 4],
    /// xyz direction, w range.
    direction: [f32; 4],
    cone: [f32; 4],
}

const LIGHTS: usize = crate::draw::MAX_LIGHTS;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MaterialRaw {
    base_color: [f32; 4],
    /// rgb emissive, w alpha cutoff (negative: no cutoff).
    emissive: [f32; 4],
    /// metallic, roughness, normal scale, occlusion strength.
    params: [f32; 4],
    /// Which textures are present: base, metallic-roughness, normal, occlusion.
    has: [u32; 4],
    /// Emissive texture present, then padding.
    has2: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct InstanceRaw {
    model: [[f32; 4]; 4],
    normal: [[f32; 4]; 3],
}

impl InstanceRaw {
    fn new(m: &Mat4) -> Self {
        let n = glam::Mat3::from_mat4(*m).inverse().transpose();
        let n = if n.is_finite() {
            n
        } else {
            glam::Mat3::IDENTITY
        };
        Self {
            model: m.to_cols_array_2d(),
            normal: [
                n.x_axis.extend(0.0).to_array(),
                n.y_axis.extend(0.0).to_array(),
                n.z_axis.extend(0.0).to_array(),
            ],
        }
    }
}

const INSTANCE_BYTES: u64 = std::mem::size_of::<InstanceRaw>() as u64;

const PBR_WGSL: &str = include_str!("pbr.wgsl");

const CANVAS_VERTEX_WGSL: &str = "
struct Out { @builtin(position) position: vec4<f32>, @location(0) uv: vec2<f32> }
@vertex fn main(@builtin(vertex_index) i: u32) -> Out {
    let uv = vec2<f32>(f32((i << 1u) & 2u), f32(i & 2u));
    var out: Out;
    out.position = vec4<f32>(uv * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0), 0.0, 1.0);
    out.uv = uv;
    return out;
}
";

// --- Renderer ----------------------------------------------------------------------------------

struct PrimitiveGpu {
    vertices: Accounted<wgpu::Buffer>,
    indices: Accounted<wgpu::Buffer>,
    index_count: u32,
}

struct ModelGpu {
    /// By mesh, then primitive.
    primitives: Vec<Vec<Option<PrimitiveGpu>>>,
    textures: Vec<Option<(Accounted<wgpu::Texture>, wgpu::TextureView)>>,
    /// By material index; the last one is the default material.
    materials: Vec<(Accounted<wgpu::Buffer>, wgpu::BindGroup)>,
    /// Textures uploaded when the material bind groups were made.
    bound_textures: usize,
}

struct CanvasPipeline {
    hash: [u8; 32],
    pipeline: wgpu::RenderPipeline,
    uniforms: Accounted<wgpu::Buffer>,
    bind_group: wgpu::BindGroup,
}

struct Targets {
    size: (u32, u32),
    msaa: Option<(Accounted<wgpu::Texture>, wgpu::TextureView)>,
    depth: (Accounted<wgpu::Texture>, wgpu::TextureView),
}

/// Draws [`FrameInput`]s. See the module documentation.
pub struct Renderer {
    ctx: GpuContext,
    alloc: QuotaAllocator<WgpuBackend>,
    format: wgpu::TextureFormat,
    /// `format` as the quota names it (the multisampled target has the surface's format).
    color_format: TextureFormat,
    frame_layout: wgpu::BindGroupLayout,
    material_layout: wgpu::BindGroupLayout,
    canvas_layout: wgpu::BindGroupLayout,
    /// (blend, double sided) → pipeline.
    pipelines: HashMap<(bool, bool), wgpu::RenderPipeline>,
    canvas_vertex: wgpu::ShaderModule,
    canvas: Option<CanvasPipeline>,
    camera: Accounted<wgpu::Buffer>,
    lights: Accounted<wgpu::Buffer>,
    frame_group: wgpu::BindGroup,
    instances: Option<Accounted<wgpu::Buffer>>,
    sampler: wgpu::Sampler,
    white: (Accounted<wgpu::Texture>, wgpu::TextureView),
    models: HashMap<ContentHash, ModelGpu>,
    targets: Option<Targets>,
    /// The sample count the targets and pipelines use: the context's, or 1 when the
    /// multisampled targets would not fit the quota.
    samples: u32,
    frames: u64,
}

impl std::fmt::Debug for Renderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Renderer")
            .field("adapter", &self.ctx.adapter.name)
            .field("samples", &self.samples)
            .field("models", &self.models.len())
            .field("frames", &self.frames)
            .finish_non_exhaustive()
    }
}

impl Renderer {
    /// A renderer on `ctx`, resolving into `format` (an 8-bit RGBA or BGRA format, or
    /// `Rgba16Float`; another is a [`RenderError::Surface`]), charging `account`.
    pub fn new(
        ctx: GpuContext,
        account: GpuAccount,
        format: wgpu::TextureFormat,
    ) -> Result<Self, RenderError> {
        let color_format = quota_format(format).ok_or_else(|| {
            RenderError::Surface(format!("the renderer cannot draw into {format:?}"))
        })?;
        let device = ctx.device.clone();
        let ctx_samples = ctx.samples;
        let mut alloc = QuotaAllocator::new(WgpuBackend::new(device.clone()), account);
        let uniform = |binding, visibility| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let vf = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rweb-3d frame"),
            entries: &[uniform(0, vf), uniform(1, wgpu::ShaderStages::FRAGMENT)],
        });
        let material_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rweb-3d material"),
            entries: &[
                uniform(0, wgpu::ShaderStages::FRAGMENT),
                texture(1),
                texture(2),
                texture(3),
                texture(4),
                texture(5),
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let canvas_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rweb-3d canvas"),
            entries: &[uniform(0, wgpu::ShaderStages::FRAGMENT)],
        });
        let camera = alloc.buffer(
            BufferKind::Uniform,
            std::mem::size_of::<CameraRaw>() as u64,
            "rweb-3d camera",
        )?;
        let lights = alloc.buffer(
            BufferKind::Uniform,
            (std::mem::size_of::<LightRaw>() * LIGHTS) as u64,
            "rweb-3d lights",
        )?;
        let frame_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rweb-3d frame"),
            layout: &frame_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: camera.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: lights.as_entire_binding(),
                },
            ],
        });
        let white_tex = alloc.texture(
            GpuAlloc::texture_2d(TextureFormat::Rgba8Unorm, 1, 1, TextureUse::Sampled),
            "rweb-3d white",
        )?;
        ctx.queue.write_texture(
            white_tex.as_image_copy(),
            &[255, 255, 255, 255],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let white_view = white_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rweb-3d sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let canvas_vertex = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rweb-3d canvas vertex"),
            source: wgpu::ShaderSource::Wgsl(CANVAS_VERTEX_WGSL.into()),
        });
        let mut r = Self {
            ctx,
            alloc,
            format,
            color_format,
            frame_layout,
            material_layout,
            canvas_layout,
            pipelines: HashMap::new(),
            canvas_vertex,
            canvas: None,
            camera,
            lights,
            frame_group,
            instances: None,
            sampler,
            white: (white_tex, white_view),
            models: HashMap::new(),
            targets: None,
            samples: ctx_samples,
            frames: 0,
        };
        r.build_pipelines();
        if let Some(f) = r.ctx.failure() {
            return Err(RenderError::Device(f));
        }
        Ok(r)
    }

    /// The context.
    pub fn context(&self) -> &GpuContext {
        &self.ctx
    }

    /// The account resources are charged to.
    pub fn account(&self) -> &GpuAccount {
        self.alloc.account()
    }

    /// The sample count frames are drawn with: the context's, or 1 while multisampled
    /// targets of the current size would not fit the quota.
    pub fn samples(&self) -> u32 {
        self.samples
    }

    /// Models with a GPU copy.
    pub fn model_count(&self) -> usize {
        self.models.len()
    }

    /// Frames drawn.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    fn build_pipelines(&mut self) {
        let device = &self.ctx.device;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rweb-3d pbr"),
            source: wgpu::ShaderSource::Wgsl(PBR_WGSL.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rweb-3d pbr"),
            bind_group_layouts: &[Some(&self.frame_layout), Some(&self.material_layout)],
            immediate_size: 0,
        });
        let vertex_attrs = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2];
        let instance_attrs = wgpu::vertex_attr_array![
            3 => Float32x4, 4 => Float32x4, 5 => Float32x4, 6 => Float32x4,
            7 => Float32x4, 8 => Float32x4, 9 => Float32x4
        ];
        for blend in [false, true] {
            for double_sided in [false, true] {
                let p = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some("rweb-3d pbr"),
                    layout: Some(&layout),
                    vertex: wgpu::VertexState {
                        module: &module,
                        entry_point: Some("vs_main"),
                        compilation_options: Default::default(),
                        buffers: &[
                            Some(wgpu::VertexBufferLayout {
                                array_stride: Vertex::BYTES,
                                step_mode: wgpu::VertexStepMode::Vertex,
                                attributes: &vertex_attrs,
                            }),
                            Some(wgpu::VertexBufferLayout {
                                array_stride: INSTANCE_BYTES,
                                step_mode: wgpu::VertexStepMode::Instance,
                                attributes: &instance_attrs,
                            }),
                        ],
                    },
                    primitive: wgpu::PrimitiveState {
                        topology: wgpu::PrimitiveTopology::TriangleList,
                        front_face: wgpu::FrontFace::Ccw,
                        cull_mode: (!double_sided).then_some(wgpu::Face::Back),
                        ..Default::default()
                    },
                    depth_stencil: Some(wgpu::DepthStencilState {
                        format: wgpu::TextureFormat::Depth32Float,
                        depth_write_enabled: Some(!blend),
                        depth_compare: Some(wgpu::CompareFunction::Less),
                        stencil: Default::default(),
                        bias: Default::default(),
                    }),
                    multisample: wgpu::MultisampleState {
                        count: self.samples,
                        mask: !0,
                        alpha_to_coverage_enabled: false,
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &module,
                        entry_point: Some("fs_main"),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: self.format,
                            blend: Some(if blend {
                                wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING
                            } else {
                                wgpu::BlendState::REPLACE
                            }),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    multiview_mask: None,
                    cache: None,
                });
                self.pipelines.insert((blend, double_sided), p);
            }
        }
    }

    fn canvas_pipeline(&mut self, shader: &GuardedShader) -> Result<(), RenderError> {
        if self
            .canvas
            .as_ref()
            .is_some_and(|c| c.hash == shader.source_hash())
        {
            return Ok(());
        }
        let device = self.ctx.device.clone();
        let uniforms = self.alloc.buffer(
            BufferKind::Uniform,
            ShaderUniforms::BYTES as u64,
            "rweb-3d canvas uniforms",
        )?;
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rweb-3d page shader"),
            source: wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(shader.module().clone())),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rweb-3d canvas"),
            bind_group_layouts: &[Some(&self.canvas_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("rweb-3d canvas"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &self.canvas_vertex,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: self.samples,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(shader.entry_point()),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: self.format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rweb-3d canvas"),
            layout: &self.canvas_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniforms.as_entire_binding(),
            }],
        });
        self.canvas = Some(CanvasPipeline {
            hash: shader.source_hash(),
            pipeline,
            uniforms,
            bind_group,
        });
        Ok(())
    }

    fn targets(&mut self, width: u32, height: u32) -> Result<(), QuotaError> {
        if self
            .targets
            .as_ref()
            .is_some_and(|t| t.size == (width, height))
        {
            return Ok(());
        }
        // Targets of another size are no use: release them before charging the new ones.
        self.targets = None;
        let color_format = self.color_format;
        let color = |samples| GpuAlloc::Texture {
            format: color_format,
            width,
            height,
            layers: 1,
            mip_levels: 1,
            samples,
            usage: TextureUse::MultisampleTarget,
        };
        let depth = |samples| GpuAlloc::Texture {
            format: TextureFormat::Depth32Float,
            width,
            height,
            layers: 1,
            mip_levels: 1,
            samples,
            usage: TextureUse::Depth,
        };
        // Multisampling when it fits the quota, one sample when it does not: a big view on a
        // small budget loses its antialiasing before it is refused.
        let mut samples = self.ctx.samples;
        if samples > 1 {
            let need = color(samples)
                .bytes()
                .zip(depth(samples).bytes())
                .and_then(|(a, b)| a.checked_add(b));
            let fits = need.is_some_and(|n| {
                self.alloc
                    .account()
                    .would_fit(&GpuAlloc::buffer(BufferKind::Vertex, n))
            });
            if !fits {
                samples = 1;
            }
        }
        if samples != self.samples {
            self.samples = samples;
            self.pipelines.clear();
            self.canvas = None;
            self.build_pipelines();
        }
        let msaa = if samples > 1 {
            let t = self.alloc.texture(color(samples), "rweb-3d msaa")?;
            let v = t.create_view(&wgpu::TextureViewDescriptor::default());
            Some((t, v))
        } else {
            None
        };
        let depth = self.alloc.texture(depth(samples), "rweb-3d depth")?;
        let dv = depth.create_view(&wgpu::TextureViewDescriptor::default());
        self.targets = Some(Targets {
            size: (width, height),
            msaa,
            depth: (depth, dv),
        });
        Ok(())
    }

    /// Uploads what is new in `store`: geometry of models seen for the first time, images
    /// decoded since. Drops the GPU copies of models no longer in the store.
    fn upload(&mut self, store: &mut ModelStore) -> Result<(), RenderError> {
        let mut live = HashSet::new();
        for (_, model) in store.models_mut() {
            live.insert(model.content);
            if let Some(gpu) = self.models.get(&model.content) {
                // Another source with the same bytes: share the GPU copy, release this one's
                // reservations.
                if gpu.textures.len() == model.images.len() {
                    for p in model.meshes.iter_mut().flat_map(|m| &mut m.primitives) {
                        p.vertices = None;
                        p.reserved = None;
                    }
                }
            } else {
                let gpu = self.upload_geometry(model);
                self.models.insert(model.content, gpu);
            }
            self.upload_images(model)?;
        }
        self.models.retain(|k, _| live.contains(k));
        Ok(())
    }

    fn upload_geometry(&mut self, model: &mut ModelData) -> ModelGpu {
        let queue = self.ctx.queue.clone();
        let mut primitives = Vec::with_capacity(model.meshes.len());
        for mesh in &mut model.meshes {
            let mut out = Vec::with_capacity(mesh.primitives.len());
            for p in &mut mesh.primitives {
                let (Some(vertices), Some((vr, ir))) = (p.vertices.take(), p.reserved.take())
                else {
                    out.push(None);
                    continue;
                };
                let vb = self.alloc.buffer_reserved(vr, "rweb-3d vertices");
                let ib = self.alloc.buffer_reserved(ir, "rweb-3d indices");
                let raw: Vec<[f32; 8]> = vertices
                    .iter()
                    .map(|v| {
                        [
                            v.position[0],
                            v.position[1],
                            v.position[2],
                            v.normal[0],
                            v.normal[1],
                            v.normal[2],
                            v.uv[0],
                            v.uv[1],
                        ]
                    })
                    .collect();
                if !raw.is_empty() {
                    queue.write_buffer(&vb, 0, bytemuck::cast_slice(&raw));
                }
                if !p.indices.is_empty() {
                    queue.write_buffer(&ib, 0, bytemuck::cast_slice(&p.indices));
                }
                out.push(Some(PrimitiveGpu {
                    vertices: vb,
                    indices: ib,
                    index_count: p.indices.len() as u32,
                }));
            }
            primitives.push(out);
        }
        ModelGpu {
            primitives,
            textures: (0..model.images.len()).map(|_| None).collect(),
            materials: Vec::new(),
            bound_textures: usize::MAX,
        }
    }

    fn upload_images(&mut self, model: &mut ModelData) -> Result<(), RenderError> {
        let Some(gpu) = self.models.get_mut(&model.content) else {
            return Ok(());
        };
        for (i, img) in model.images.iter_mut().enumerate() {
            if !matches!(img, ImageState::Decoded(_)) {
                continue;
            }
            let ImageState::Decoded(d) = std::mem::replace(
                img,
                ImageState::Uploaded {
                    width: 0,
                    height: 0,
                },
            ) else {
                continue;
            };
            *img = ImageState::Uploaded {
                width: d.width,
                height: d.height,
            };
            if gpu.textures.get(i).is_some_and(Option::is_some) {
                continue;
            }
            let tex = self.alloc.texture_reserved(d.reserved, "rweb-3d texture");
            self.ctx.queue.write_texture(
                tex.as_image_copy(),
                &d.rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(d.width * 4),
                    rows_per_image: Some(d.height),
                },
                wgpu::Extent3d {
                    width: d.width,
                    height: d.height,
                    depth_or_array_layers: 1,
                },
            );
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            if let Some(slot) = gpu.textures.get_mut(i) {
                *slot = Some((tex, view));
            }
        }
        let uploaded = gpu.textures.iter().filter(|t| t.is_some()).count();
        if gpu.bound_textures != uploaded {
            let mut materials = Vec::with_capacity(model.materials.len() + 1);
            for m in model
                .materials
                .iter()
                .chain(std::iter::once(&Material::default()))
            {
                let buf = self.alloc.buffer(
                    BufferKind::Uniform,
                    std::mem::size_of::<MaterialRaw>() as u64,
                    "rweb-3d material",
                )?;
                let gpu = &self.models[&model.content];
                let tex = |r: Option<crate::loader::TextureRef>| -> (u32, &wgpu::TextureView) {
                    match r
                        .and_then(|r| gpu.textures.get(r.image))
                        .and_then(Option::as_ref)
                    {
                        Some((_, v)) => (1, v),
                        None => (0, &self.white.1),
                    }
                };
                let (hb, base) = tex(m.base_color_texture);
                let (hm, mr) = tex(m.metallic_roughness_texture);
                let (hn, normal) = tex(m.normal_texture.map(|t| t.0));
                let (ho, occ) = tex(m.occlusion_texture.map(|t| t.0));
                let (he, emissive) = tex(m.emissive_texture);
                let raw = MaterialRaw {
                    base_color: m.base_color,
                    emissive: [
                        m.emissive[0],
                        m.emissive[1],
                        m.emissive[2],
                        match m.alpha {
                            AlphaMode::Mask(c) => c,
                            _ => -1.0,
                        },
                    ],
                    params: [
                        m.metallic,
                        m.roughness,
                        m.normal_texture.map_or(1.0, |t| t.1),
                        m.occlusion_texture.map_or(1.0, |t| t.1),
                    ],
                    has: [hb, hm, hn, ho],
                    has2: [he, u32::from(m.alpha == AlphaMode::Blend), 0, 0],
                };
                self.ctx
                    .queue
                    .write_buffer(&buf, 0, bytemuck::bytes_of(&raw));
                let group = self
                    .ctx
                    .device
                    .create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("rweb-3d material"),
                        layout: &self.material_layout,
                        entries: &[
                            wgpu::BindGroupEntry {
                                binding: 0,
                                resource: buf.as_entire_binding(),
                            },
                            wgpu::BindGroupEntry {
                                binding: 1,
                                resource: wgpu::BindingResource::TextureView(base),
                            },
                            wgpu::BindGroupEntry {
                                binding: 2,
                                resource: wgpu::BindingResource::TextureView(mr),
                            },
                            wgpu::BindGroupEntry {
                                binding: 3,
                                resource: wgpu::BindingResource::TextureView(normal),
                            },
                            wgpu::BindGroupEntry {
                                binding: 4,
                                resource: wgpu::BindingResource::TextureView(occ),
                            },
                            wgpu::BindGroupEntry {
                                binding: 5,
                                resource: wgpu::BindingResource::TextureView(emissive),
                            },
                            wgpu::BindGroupEntry {
                                binding: 6,
                                resource: wgpu::BindingResource::Sampler(&self.sampler),
                            },
                        ],
                    });
                materials.push((buf, group));
            }
            if let Some(gpu) = self.models.get_mut(&model.content) {
                gpu.materials = materials;
                gpu.bound_textures = uploaded;
            }
        }
        Ok(())
    }

    /// Draws `frame` into `surface`, uploading what `store` has new first.
    ///
    /// Quota refusals create nothing and leave the previous frame's resources in place; a
    /// device failure means this renderer is done.
    pub fn render<S: WgpuSurface>(
        &mut self,
        frame: &FrameInput,
        store: &mut ModelStore,
        surface: &mut S,
    ) -> Result<(), RenderError> {
        if let Some(f) = self.ctx.failure() {
            return Err(RenderError::Device(f));
        }
        let draw = &frame.draw;
        let (w, h) = (draw.width, draw.height);
        if w == 0 || h == 0 {
            return Ok(());
        }
        let max = self.ctx.device.limits().max_texture_dimension_2d;
        if w > max || h > max {
            return Err(RenderError::Surface(format!(
                "{w} × {h} is larger than the GPU allows ({max})"
            )));
        }
        // The surface first: it is needed whatever the sample count, the targets can fall
        // back to one sample.
        surface.prepare(&mut self.alloc, w, h)?;
        self.targets(w, h)?;
        self.upload(store)?;
        if let Some((shader, _)) = &frame.shader {
            self.canvas_pipeline(shader)?;
        }
        self.write_frame_uniforms(draw);
        let ranges = self.write_instances(draw)?;
        if let (Some((_, uniforms)), Some(c)) = (&frame.shader, &self.canvas) {
            self.ctx
                .queue
                .write_buffer(&c.uniforms, 0, &uniforms.to_bytes());
        }

        let mut encoder = self
            .ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("rweb-3d frame"),
            });
        {
            let Some(target) = surface.target() else {
                return Err(RenderError::Surface(
                    surface
                        .unavailable()
                        .unwrap_or_else(|| "the surface has no target".into()),
                ));
            };
            let Some(targets) = &self.targets else {
                return Ok(());
            };
            let clear = draw
                .background
                .map_or(wgpu::Color::TRANSPARENT, |c| wgpu::Color {
                    r: f64::from(c[0] * c[3]),
                    g: f64::from(c[1] * c[3]),
                    b: f64::from(c[2] * c[3]),
                    a: f64::from(c[3]),
                });
            let (view, resolve) = match &targets.msaa {
                Some((_, v)) => (v, Some(target)),
                None => (target, None),
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("rweb-3d scene"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: resolve,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear),
                        store: if resolve.is_some() {
                            wgpu::StoreOp::Discard
                        } else {
                            wgpu::StoreOp::Store
                        },
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth.1,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if frame.shader.is_some()
                && let Some(c) = &self.canvas
            {
                pass.set_pipeline(&c.pipeline);
                pass.set_bind_group(0, &c.bind_group, &[]);
                pass.draw(0..3, 0..1);
            }
            if let Some(instances) = &self.instances {
                pass.set_bind_group(0, &self.frame_group, &[]);
                for (batch, range) in draw.batches.iter().zip(&ranges) {
                    let Some(model) = self.models.get(&batch.content) else {
                        continue;
                    };
                    let Some(Some(prim)) = model
                        .primitives
                        .get(batch.mesh)
                        .and_then(|m| m.get(batch.primitive))
                    else {
                        continue;
                    };
                    let default = model.materials.len().saturating_sub(1);
                    let Some((_, group)) = model
                        .materials
                        .get(batch.material.unwrap_or(default))
                        .or_else(|| model.materials.last())
                    else {
                        continue;
                    };
                    let double_sided = store
                        .model(&batch.src)
                        .and_then(|m| batch.material.and_then(|i| m.materials.get(i)))
                        .is_some_and(|m| m.double_sided);
                    let Some(pipeline) = self.pipelines.get(&(batch.blend, double_sided)) else {
                        continue;
                    };
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(1, group, &[]);
                    pass.set_vertex_buffer(0, prim.vertices.slice(..));
                    pass.set_vertex_buffer(1, instances.slice(..));
                    pass.set_index_buffer(prim.indices.slice(..), wgpu::IndexFormat::Uint32);
                    pass.draw_indexed(0..prim.index_count, 0, range.clone());
                }
            }
        }
        surface.after_pass(&mut encoder);
        self.ctx.queue.submit([encoder.finish()]);
        let finished = surface.finish(&self.ctx);
        // A readback fails when the device does; report the device.
        if let Some(f) = self.ctx.failure() {
            return Err(RenderError::Device(f));
        }
        finished?;
        if let Some(f) = self.ctx.failure() {
            return Err(RenderError::Device(f));
        }
        self.frames += 1;
        Ok(())
    }

    fn write_frame_uniforms(&self, draw: &DrawList) {
        let camera = CameraRaw {
            view_proj: draw.camera.view_proj.to_cols_array_2d(),
            eye: draw.camera.eye.extend(1.0).to_array(),
            ambient: [draw.ambient[0], draw.ambient[1], draw.ambient[2], 0.0],
            light_count: [draw.lights.len().min(LIGHTS) as u32, 0, 0, 0],
        };
        self.ctx
            .queue
            .write_buffer(&self.camera, 0, bytemuck::bytes_of(&camera));
        let mut lights = [LightRaw::default(); LIGHTS];
        for (raw, l) in lights.iter_mut().zip(&draw.lights) {
            *raw = LightRaw {
                color: [l.color[0], l.color[1], l.color[2], 0.0],
                position: [l.position[0], l.position[1], l.position[2], l.kind as f32],
                direction: [l.direction[0], l.direction[1], l.direction[2], l.range],
                cone: [l.cone[0], l.cone[1], 0.0, 0.0],
            };
        }
        self.ctx
            .queue
            .write_buffer(&self.lights, 0, bytemuck::cast_slice(&lights));
    }

    /// Writes every batch's instances into one buffer (grown by doubling, reused); returns
    /// each batch's range.
    fn write_instances(
        &mut self,
        draw: &DrawList,
    ) -> Result<Vec<std::ops::Range<u32>>, QuotaError> {
        let mut raw = Vec::with_capacity(draw.instance_count());
        let mut ranges = Vec::with_capacity(draw.batches.len());
        for b in &draw.batches {
            let start = raw.len() as u32;
            raw.extend(b.instances.iter().map(InstanceRaw::new));
            ranges.push(start..raw.len() as u32);
        }
        let needed = (raw.len() as u64).max(1) * INSTANCE_BYTES;
        if self.instances.as_ref().is_none_or(|b| b.bytes() < needed) {
            let bytes = needed.next_power_of_two().max(64 * INSTANCE_BYTES);
            self.instances = Some(self.alloc.buffer(
                BufferKind::Instance,
                bytes,
                "rweb-3d instances",
            )?);
        }
        if let Some(buf) = &self.instances
            && !raw.is_empty()
        {
            self.ctx
                .queue
                .write_buffer(buf, 0, bytemuck::cast_slice(&raw));
        }
        Ok(ranges)
    }
}
