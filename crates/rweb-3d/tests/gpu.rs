//! The renderer on a real GPU. Without an adapter (most CI machines) every test prints why
//! and passes without drawing.

use rweb::scene::{Camera3d, Color, Light3d, Model3d, Scene3dDesc, ShaderCanvas};
use rweb_3d::glb::{GlbBuilder, MaterialSpec, cube};
use rweb_3d::gpu::{GpuContext, ReadbackSurface, RenderError, Renderer, wgpu};
use rweb_3d::loader::GltfLimits;
use rweb_3d::quota::{GpuAccount, QuotaError};
use rweb_3d::view::Viewport;
use rweb_3d::wgsl_guard::ShaderPolicy;

fn context() -> Option<GpuContext> {
    match GpuContext::blocking() {
        Ok(c) => Some(c),
        Err(reason) => {
            println!("skipping: {reason}");
            None
        }
    }
}

/// A unit cube that shows `color` exactly, whatever the lights (black base, emissive color).
fn glowing_cube(color: [f32; 3]) -> Vec<u8> {
    let mut b = GlbBuilder::new();
    let m = b.material(MaterialSpec {
        base_color: [0.0, 0.0, 0.0, 1.0],
        emissive: color,
        roughness: 1.0,
        ..Default::default()
    });
    let (p, n, uv, i) = cube(1.0);
    let mesh = b.mesh(&p, Some(&n), Some(&uv), &i, Some(m));
    let node = b.node(Some(mesh), [0.0; 3], 1.0, &[]);
    b.finish(&[node])
}

fn camera() -> Camera3d {
    Camera3d::perspective(45.0)
        .eye([0.0, 0.0, 6.0])
        .target([0.0; 3])
}

struct Rig {
    view: Viewport,
    renderer: Renderer,
    surface: ReadbackSurface,
}

impl Rig {
    fn new(ctx: GpuContext, budget: u64, w: u32, h: u32) -> Self {
        let account = GpuAccount::standalone(budget);
        let mut view = Viewport::new(account.clone(), GltfLimits::DEFAULT, ShaderPolicy::DEFAULT);
        view.resize(w, h, 1.0);
        view.device_ready();
        let renderer =
            Renderer::new(ctx, account, wgpu::TextureFormat::Rgba8UnormSrgb).expect("renderer");
        Self {
            view,
            renderer,
            surface: ReadbackSurface::new(),
        }
    }

    fn show(&mut self, desc: &Scene3dDesc, models: &[(&str, Vec<u8>)]) {
        for r in self.view.set_scene(desc) {
            let bytes = models.iter().find(|(s, _)| *s == r.src).unwrap().1.clone();
            self.view.deliver(&r.src, r.generation, Ok(bytes));
        }
        while self.view.pump() {}
    }

    fn render(&mut self) -> Result<(), RenderError> {
        let frame = self.view.frame_input().unwrap();
        self.renderer
            .render(&frame, self.view.store_mut(), &mut self.surface)?;
        self.view.presented(frame.version);
        Ok(())
    }

    /// RGBA at `(x, y)`.
    fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let (w, _) = self.surface.size();
        let i = ((y * w + x) * 4) as usize;
        let p = &self.surface.pixels()[i..i + 4];
        [p[2], p[1], p[0], p[3]]
    }
}

fn near(a: [u8; 4], b: [u8; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 8)
}

#[test]
fn a_known_scene_renders_its_colors() {
    let Some(ctx) = context() else { return };
    println!(
        "adapter: {} ({:?}), msaa {}",
        ctx.adapter.name, ctx.adapter.backend, ctx.samples
    );
    let mut rig = Rig::new(ctx, 64 << 20, 64, 64);
    let desc = Scene3dDesc::new(camera())
        .background(Color::rgb(0.0, 0.0, 1.0))
        .light(Light3d::ambient(Color::WHITE, 1.0))
        .model(Model3d::new("red", "/red.glb"));
    rig.show(&desc, &[("/red.glb", glowing_cube([1.0, 0.0, 0.0]))]);
    rig.render().unwrap();
    assert_eq!(rig.surface.size(), (64, 64));
    assert!(
        near(rig.pixel(32, 32), [255, 0, 0, 255]),
        "{:?}",
        rig.pixel(32, 32)
    );
    assert!(
        near(rig.pixel(1, 1), [0, 0, 255, 255]),
        "{:?}",
        rig.pixel(1, 1)
    );
    // sRGB: an emissive of linear 0.2 is stored as about 124, not 51.
    let desc = Scene3dDesc::new(camera()).model(Model3d::new("grey", "/grey.glb"));
    rig.show(&desc, &[("/grey.glb", glowing_cube([0.2, 0.2, 0.2]))]);
    rig.render().unwrap();
    let p = rig.pixel(32, 32);
    assert!(p[0].abs_diff(124) <= 3, "{p:?}");
    // No background: transparent.
    assert_eq!(rig.pixel(0, 0)[3], 0);
}

#[test]
fn picking_agrees_with_what_is_drawn() {
    let Some(ctx) = context() else { return };
    let mut rig = Rig::new(ctx, 64 << 20, 96, 64);
    let desc = Scene3dDesc::new(camera())
        .model(
            Model3d::new("red", "/red.glb")
                .translation([-1.0, 0.0, 0.0])
                .pickable(true),
        )
        .model(
            Model3d::new("green", "/green.glb")
                .translation([1.0, 0.3, -1.0])
                .rotation([0.0, 0.38, 0.0, 0.92])
                .pickable(true),
        );
    rig.show(
        &desc,
        &[
            ("/red.glb", glowing_cube([1.0, 0.0, 0.0])),
            ("/green.glb", glowing_cube([0.0, 1.0, 0.0])),
        ],
    );
    rig.render().unwrap();
    let (mut red, mut green, mut empty) = (0, 0, 0);
    for y in 0..64 {
        for x in 0..96 {
            let p = rig.pixel(x, y);
            let hit = rig.view.pick(x as f32 + 0.5, y as f32 + 0.5);
            let id = hit.as_ref().map(|h| h.model.as_str());
            if near(p, [255, 0, 0, 255]) {
                assert_eq!(id, Some("red"), "({x}, {y})");
                red += 1;
            } else if near(p, [0, 255, 0, 255]) {
                assert_eq!(id, Some("green"), "({x}, {y})");
                green += 1;
            } else if p == [0, 0, 0, 0] {
                assert_eq!(id, None, "({x}, {y})");
                empty += 1;
            }
            // Edge pixels (blends of two) are not checked.
        }
    }
    println!("red {red}, green {green}, empty {empty} of {}", 96 * 64);
    assert!(red > 100 && green > 100 && empty > 1000);
}

#[test]
fn a_scene_over_the_quota_is_refused_and_creates_nothing() {
    let Some(ctx) = context() else { return };
    // Enough for the renderer's own buffers, not for a 1024 × 1024 frame.
    let mut rig = Rig::new(ctx, 1 << 20, 1024, 1024);
    let before = rig.renderer.account().bytes();
    let refused_before = rig.renderer.account().ledger().borrow().refused();
    rig.show(&Scene3dDesc::new(camera()), &[]);
    let e = rig.render().unwrap_err();
    assert!(
        matches!(e, RenderError::Quota(QuotaError::Exceeded { .. })),
        "{e}"
    );
    assert_eq!(rig.renderer.account().bytes(), before, "nothing kept");
    assert!(rig.renderer.account().ledger().borrow().refused() > refused_before);
    assert_eq!(rig.surface.frames(), 0);
    // A model whose geometry is over the quota fails to load; nothing reaches the GPU.
    let mut b = GlbBuilder::new();
    let (p, n, uv, i) = rweb_3d::glb::uv_sphere(1.0, 200, 400);
    let mesh = b.mesh(&p, Some(&n), Some(&uv), &i, None);
    let node = b.node(Some(mesh), [0.0; 3], 1.0, &[]);
    let big = b.finish(&[node]);
    rig.view.resize(32, 32, 1.0);
    rig.show(
        &Scene3dDesc::new(camera()).model(Model3d::new("big", "/big.glb")),
        &[("/big.glb", big)],
    );
    assert!(
        matches!(rig.view.status(), rweb_3d::view::ViewStatus::Error(ref m) if m.contains("quota"))
    );
    rig.render().unwrap();
    assert_eq!(rig.renderer.model_count(), 0);
}

#[test]
fn the_shader_canvas_draws_its_parameters_and_resizes_reuse_nothing_stale() {
    let Some(ctx) = context() else { return };
    let mut rig = Rig::new(ctx, 64 << 20, 40, 30);
    let src = "@fragment fn main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {\n  if uv.x < 0.5 { return rweb.params[0]; }\n  return vec4<f32>(rweb.resolution / 100.0, 0.0, 1.0);\n}\n";
    let desc = Scene3dDesc::new(Camera3d::orthographic(2.0))
        .shader(ShaderCanvas::new(src).param(0, [0.0, 1.0, 0.0, 1.0]));
    rig.show(&desc, &[]);
    rig.render().unwrap();
    assert!(
        near(rig.pixel(5, 15), [0, 255, 0, 255]),
        "{:?}",
        rig.pixel(5, 15)
    );
    // resolution / 100 = (0.4, 0.3) linear, sRGB-encoded.
    let p = rig.pixel(35, 15);
    assert!(p[0].abs_diff(170) <= 3 && p[1].abs_diff(149) <= 3, "{p:?}");
    let small = rig.renderer.account().bytes();
    rig.view.resize(80, 60, 1.0);
    rig.render().unwrap();
    assert_eq!(rig.surface.size(), (80, 60));
    let p = rig.pixel(75, 30);
    assert!(p[0].abs_diff(231) <= 3, "{p:?}");
    assert!(
        rig.renderer.account().bytes() > small,
        "the bigger targets are charged"
    );
    rig.view.resize(40, 30, 1.0);
    rig.render().unwrap();
    assert_eq!(
        rig.renderer.account().bytes(),
        small,
        "and released when smaller again"
    );
}

#[test]
fn a_view_too_big_for_multisampling_on_its_budget_drops_to_one_sample() {
    let Some(ctx) = context() else { return };
    if ctx.samples == 1 {
        println!("skipping: no multisampling on this adapter");
        return;
    }
    // 512 × 512: one-sample targets and the readback take about 3 MiB, four samples 8 MiB more.
    let mut rig = Rig::new(ctx, 6 << 20, 512, 512);
    let desc = Scene3dDesc::new(camera()).model(Model3d::new("red", "/red.glb"));
    rig.show(&desc, &[("/red.glb", glowing_cube([1.0, 0.0, 0.0]))]);
    let refused = rig.renderer.account().ledger().borrow().refused();
    rig.render().unwrap();
    assert_eq!(rig.renderer.samples(), 1);
    assert!(near(rig.pixel(256, 256), [255, 0, 0, 255]));
    assert_eq!(
        rig.renderer.account().ledger().borrow().refused(),
        refused,
        "the fallback is not a refusal"
    );
    // Small enough again: multisampling comes back.
    rig.view.resize(128, 128, 1.0);
    rig.render().unwrap();
    assert!(rig.renderer.samples() > 1);
    assert!(near(rig.pixel(64, 64), [255, 0, 0, 255]));
}

#[test]
fn without_msaa_the_scene_renders_the_same() {
    let Some(ctx) = context() else { return };
    let mut rig = Rig::new(ctx.without_msaa(), 64 << 20, 64, 64);
    let desc = Scene3dDesc::new(camera()).model(Model3d::new("red", "/red.glb"));
    rig.show(&desc, &[("/red.glb", glowing_cube([1.0, 0.0, 0.0]))]);
    rig.render().unwrap();
    assert!(near(rig.pixel(32, 32), [255, 0, 0, 255]));
}

#[test]
fn a_textured_model_samples_its_texture_in_srgb() {
    let Some(ctx) = context() else { return };
    let mut rig = Rig::new(ctx, 64 << 20, 64, 64);
    let mut b = GlbBuilder::new();
    // A 2 × 2 texture, all sRGB 128 grey; emissive white × texture would need an emissive
    // texture, so light it with ambient 1 on a white base: color = texture (linear).
    let img = b.image_png(2, 2, &[128; 16]);
    let m = b.material(MaterialSpec {
        base_color_image: Some(img),
        roughness: 1.0,
        ..Default::default()
    });
    let (p, n, uv, i) = cube(1.0);
    let mesh = b.mesh(&p, Some(&n), Some(&uv), &i, Some(m));
    let node = b.node(Some(mesh), [0.0; 3], 1.0, &[]);
    let desc = Scene3dDesc::new(camera())
        .light(Light3d::ambient(Color::WHITE, 1.0))
        .model(Model3d::new("t", "/t.glb"));
    rig.show(&desc, &[("/t.glb", b.finish(&[node]))]);
    rig.render().unwrap();
    let p = rig.pixel(32, 32);
    // 128 in, 128 out: decoded to linear, shaded by ambient 1 (diffuse, not metallic), encoded.
    assert!(p[0].abs_diff(128) <= 4, "{p:?}");
}

#[test]
fn a_new_scene_with_the_same_models_uploads_nothing() {
    let Some(ctx) = context() else { return };
    let mut rig = Rig::new(ctx, 64 << 20, 32, 32);
    let models = [("/red.glb", glowing_cube([1.0, 0.0, 0.0]))];
    rig.show(
        &Scene3dDesc::new(camera()).model(Model3d::new("a", "/red.glb")),
        &models,
    );
    rig.render().unwrap();
    let bytes = rig.renderer.account().bytes();
    assert_eq!(rig.renderer.model_count(), 1);
    // Moved, and drawn twice: the same GPU copy.
    rig.show(
        &Scene3dDesc::new(camera())
            .model(Model3d::new("a", "/red.glb").translation([1.0, 0.0, 0.0]))
            .model(Model3d::new("b", "/red.glb").translation([-1.0, 0.0, 0.0])),
        &models,
    );
    rig.render().unwrap();
    assert_eq!(rig.renderer.model_count(), 1);
    assert_eq!(rig.renderer.account().bytes(), bytes);
    // Gone from the scene: the GPU copy goes too.
    rig.show(&Scene3dDesc::new(camera()), &[]);
    rig.render().unwrap();
    assert_eq!(rig.renderer.model_count(), 0);
    assert!(rig.renderer.account().bytes() < bytes);
}

#[test]
fn a_lost_device_is_reported_not_panicked() {
    let Some(ctx) = context() else { return };
    let mut rig = Rig::new(ctx.clone(), 64 << 20, 32, 32);
    rig.show(&Scene3dDesc::new(camera()), &[]);
    rig.render().unwrap();
    ctx.device.destroy();
    rig.view.resize(16, 16, 1.0);
    let e = rig.render().unwrap_err();
    assert!(matches!(e, RenderError::Device(_)), "{e}");
    // The view's transition: everything loads again on a new device.
    rig.view.device_lost(e.to_string());
    assert!(!rig.view.needs_frame());
}

/// A surface that resolves into a BGRA texture and presents nothing: what a window or canvas
/// surface with a BGRA format looks like to the renderer.
#[derive(Default)]
struct BgraSurface {
    color: Option<(rweb_3d::quota::Accounted<wgpu::Texture>, wgpu::TextureView)>,
}

impl rweb_3d::gpu::WgpuSurface for BgraSurface {
    fn format(&self) -> wgpu::TextureFormat {
        wgpu::TextureFormat::Bgra8UnormSrgb
    }

    fn prepare(
        &mut self,
        alloc: &mut rweb_3d::quota::QuotaAllocator<rweb_3d::gpu::WgpuBackend>,
        width: u32,
        height: u32,
    ) -> Result<(), QuotaError> {
        use rweb_3d::quota::{GpuAlloc, TextureFormat, TextureUse};
        let t = alloc.texture(
            GpuAlloc::texture_2d(
                TextureFormat::Bgra8UnormSrgb,
                width,
                height,
                TextureUse::RenderTarget,
            ),
            "test bgra",
        )?;
        let v = t.create_view(&wgpu::TextureViewDescriptor::default());
        self.color = Some((t, v));
        Ok(())
    }

    fn target(&self) -> Option<&wgpu::TextureView> {
        self.color.as_ref().map(|(_, v)| v)
    }

    fn after_pass(&mut self, _encoder: &mut wgpu::CommandEncoder) {}

    fn finish(&mut self, _ctx: &GpuContext) -> Result<(), RenderError> {
        Ok(())
    }
}

#[test]
fn a_bgra_surface_renders_with_multisampling() {
    let Some(ctx) = context() else { return };
    if ctx.samples == 1 {
        println!("skipping: the adapter does not multisample");
        return;
    }
    let account = GpuAccount::standalone(64 << 20);
    let mut view = Viewport::new(account.clone(), GltfLimits::DEFAULT, ShaderPolicy::DEFAULT);
    view.resize(32, 32, 1.0);
    view.device_ready();
    let mut renderer = Renderer::new(ctx, account, wgpu::TextureFormat::Bgra8UnormSrgb).unwrap();
    let desc = Scene3dDesc::new(camera()).model(Model3d::new("red", "/red.glb"));
    for r in view.set_scene(&desc) {
        view.deliver(&r.src, r.generation, Ok(glowing_cube([1.0, 0.0, 0.0])));
    }
    while view.pump() {}
    let frame = view.frame_input().unwrap();
    let mut surface = BgraSurface::default();
    // The multisampled target must have the surface's format to resolve into it.
    renderer
        .render(&frame, view.store_mut(), &mut surface)
        .unwrap();
    assert_eq!(renderer.samples(), 4);
    assert!(renderer.context().failure().is_none());
}

#[test]
fn a_format_the_renderer_cannot_draw_into_is_refused() {
    let Some(ctx) = context() else { return };
    let account = GpuAccount::standalone(64 << 20);
    assert!(matches!(
        Renderer::new(ctx, account, wgpu::TextureFormat::R8Unorm),
        Err(RenderError::Surface(_))
    ));
}

// --- Presenting to a surface (no GPU needed) ---------------------------------------------------

use rweb_3d::gpu::{PresentSurface, SurfacePlan};

fn caps(
    formats: &[wgpu::TextureFormat],
    alpha: &[wgpu::CompositeAlphaMode],
) -> wgpu::SurfaceCapabilities {
    wgpu::SurfaceCapabilities {
        formats: formats.to_vec(),
        present_modes: vec![wgpu::PresentMode::Fifo],
        alpha_modes: alpha.to_vec(),
        ..Default::default()
    }
}

#[test]
fn a_webgpu_canvas_is_drawn_through_an_srgb_view_premultiplied() {
    use wgpu::TextureFormat as F;
    // What a browser's WebGPU canvas offers: no sRGB formats, opaque or premultiplied.
    let plan = SurfacePlan::choose(&caps(
        &[F::Bgra8Unorm, F::Rgba8Unorm, F::Rgba16Float],
        &[
            wgpu::CompositeAlphaMode::Opaque,
            wgpu::CompositeAlphaMode::PreMultiplied,
        ],
    ))
    .unwrap();
    assert_eq!(plan.surface_format, F::Rgba8Unorm);
    assert_eq!(plan.view_format, F::Rgba8UnormSrgb);
    assert_eq!(plan.alpha_mode, wgpu::CompositeAlphaMode::PreMultiplied);
    assert_eq!(plan.present_mode, wgpu::PresentMode::Fifo);
    let config = plan.config(640, 0);
    assert_eq!(config.format, F::Rgba8Unorm);
    assert_eq!(config.view_formats, vec![F::Rgba8UnormSrgb]);
    assert_eq!((config.width, config.height), (640, 1), "never zero");
    // The swap chain's images are charged in the view's format.
    assert_eq!(
        plan.charge(640, 480).bytes(),
        Some(640 * 480 * 4 * u64::from(PresentSurface::IMAGES))
    );
}

#[test]
fn an_srgb_surface_format_is_used_as_itself() {
    use wgpu::TextureFormat as F;
    // A window on Metal: BGRA, sRGB first, opaque only.
    let plan = SurfacePlan::choose(&caps(
        &[F::Bgra8UnormSrgb, F::Bgra8Unorm, F::Rgba16Float],
        &[wgpu::CompositeAlphaMode::Opaque],
    ))
    .unwrap();
    assert_eq!(plan.surface_format, F::Bgra8UnormSrgb);
    assert_eq!(plan.view_format, F::Bgra8UnormSrgb);
    assert!(plan.config(8, 8).view_formats.is_empty());
    assert_eq!(plan.alpha_mode, wgpu::CompositeAlphaMode::Opaque);
}

#[test]
fn a_surface_without_a_usable_format_has_no_plan() {
    use wgpu::TextureFormat as F;
    let err = SurfacePlan::choose(&caps(&[], &[wgpu::CompositeAlphaMode::Opaque])).unwrap_err();
    assert!(err.contains("cannot present"), "{err}");
    let err = SurfacePlan::choose(&caps(
        &[F::Rgba16Float],
        &[wgpu::CompositeAlphaMode::Opaque],
    ))
    .unwrap_err();
    assert!(err.contains("no 8-bit"), "{err}");
}
