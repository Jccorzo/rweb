//! Benches for the 3D view, reported and never asserted. Run in release:
//!
//! ```text
//! cargo bench -p rweb-3d --features wgpu
//! ```
//!
//! Without `wgpu` (or without an adapter) the renderer benches are skipped with the reason.

use std::hint::black_box;
use std::time::{Duration, Instant};

use glam::Vec3;
use rweb::scene::{Camera3d, Model3d, Scene3dDesc};
use rweb_3d::bvh::{Bvh, intersect_brute};
use rweb_3d::camera::{OrbitCamera, Ray};
use rweb_3d::draw::{CleanScene, DrawList};
use rweb_3d::glb::{GlbBuilder, cube, uv_sphere};
use rweb_3d::loader::{GltfLimits, load};
use rweb_3d::loading::ModelStore;
use rweb_3d::quota::GpuAccount;

fn time<T>(runs: u32, mut f: impl FnMut() -> T) -> Duration {
    let start = Instant::now();
    for _ in 0..runs {
        black_box(f());
    }
    start.elapsed() / runs
}

fn rays(n: usize) -> Vec<Ray> {
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0
    };
    (0..n)
        .map(|_| {
            let origin = Vec3::new(next(), next(), next()).normalize_or(Vec3::Z) * 3.0;
            let target = Vec3::new(next(), next(), next()) * 0.5;
            Ray {
                origin,
                dir: (target - origin).normalize(),
            }
        })
        .collect()
}

fn bvh_bench() {
    let (p, _, _, i) = uv_sphere(1.0, 500, 1000);
    let tris = i.len() / 3;
    let build = time(3, || Bvh::build(&p, &i));
    let bvh = Bvh::build(&p, &i);
    let rays = rays(10_000);
    let start = Instant::now();
    let mut hits = 0;
    for r in &rays {
        hits += usize::from(bvh.intersect(&p, &i, r, f32::INFINITY).is_some());
    }
    let pick = start.elapsed() / rays.len() as u32;
    let brute = time(5, || intersect_brute(&p, &i, &rays[0]));
    println!(
        "bvh: {tris} triangles, {} nodes; build {build:?}; pick {pick:?} per ray ({hits} of {} hit); brute force {brute:?} per ray",
        bvh.node_count(),
        rays.len()
    );
}

fn draw_list_bench() {
    let mut b = GlbBuilder::new();
    let (p, n, uv, i) = cube(1.0);
    let mesh = b.mesh(&p, Some(&n), Some(&uv), &i, None);
    let node = b.node(Some(mesh), [0.0; 3], 1.0, &[]);
    let glb = b.finish(&[node]);
    let mut store = ModelStore::new(GpuAccount::standalone(64 << 20), GltfLimits::DEFAULT);
    let f = store.want(["/c.glb"]);
    store.deliver("/c.glb", f[0].generation, Ok(glb));
    for count in [100usize, 1000] {
        let mut desc = Scene3dDesc::new(Camera3d::perspective(45.0).eye([0.0, 0.0, 50.0]));
        for k in 0..count {
            desc = desc.model(Model3d::new(format!("m{k}"), "/c.glb").translation([
                (k % 32) as f32,
                (k / 32) as f32,
                0.0,
            ]));
        }
        let clean = time(20, || CleanScene::new(&desc));
        let scene = CleanScene::new(&desc);
        let cam = OrbitCamera::new(scene.camera).matrices(1280, 720);
        let build = time(50, || DrawList::build(&scene, &store, cam, 1280, 720));
        println!("draw list: {count} instances; clean {clean:?}; build {build:?}");
    }
}

#[cfg(feature = "wgpu")]
mod gpu_bench {
    use super::*;
    use rweb_3d::gpu::{
        GpuContext, ReadbackSurface, RenderError, Renderer, WgpuBackend, WgpuSurface, wgpu,
    };
    use rweb_3d::quota::{
        Accounted, GpuAlloc, QuotaAllocator, QuotaError, TextureFormat, TextureUse,
    };
    use rweb_3d::view::Viewport;
    use rweb_3d::wgsl_guard::ShaderPolicy;

    /// Renders and waits for the GPU, without reading back: the readback's share of a frame
    /// is the difference.
    #[derive(Default)]
    struct NoReadback {
        size: (u32, u32),
        color: Option<(Accounted<wgpu::Texture>, wgpu::TextureView)>,
    }

    impl WgpuSurface for NoReadback {
        fn format(&self) -> wgpu::TextureFormat {
            wgpu::TextureFormat::Rgba8UnormSrgb
        }
        fn prepare(
            &mut self,
            alloc: &mut QuotaAllocator<WgpuBackend>,
            w: u32,
            h: u32,
        ) -> Result<(), QuotaError> {
            if self.size != (w, h) {
                let t = alloc.texture(
                    GpuAlloc::texture_2d(
                        TextureFormat::Rgba8UnormSrgb,
                        w,
                        h,
                        TextureUse::RenderTarget,
                    ),
                    "bench",
                )?;
                let v = t.create_view(&Default::default());
                self.color = Some((t, v));
                self.size = (w, h);
            }
            Ok(())
        }
        fn target(&self) -> Option<&wgpu::TextureView> {
            self.color.as_ref().map(|c| &c.1)
        }
        fn after_pass(&mut self, _: &mut wgpu::CommandEncoder) {}
        fn finish(&mut self, ctx: &GpuContext) -> Result<(), RenderError> {
            ctx.device
                .poll(wgpu::PollType::wait_indefinitely())
                .map(|_| ())
                .map_err(|e| RenderError::Device(e.to_string()))
        }
    }

    pub fn run() {
        let ctx = match GpuContext::blocking() {
            Ok(c) => c,
            Err(e) => {
                println!("renderer: skipped ({e})");
                return;
            }
        };
        println!(
            "renderer: {} ({:?}), msaa {}",
            ctx.adapter.name, ctx.adapter.backend, ctx.samples
        );
        let mut b = GlbBuilder::new();
        let (p, n, uv, i) = uv_sphere(0.4, 32, 64);
        let mesh = b.mesh(&p, Some(&n), Some(&uv), &i, None);
        let node = b.node(Some(mesh), [0.0; 3], 1.0, &[]);
        let glb = b.finish(&[node]);
        let default = rweb_3d::quota::DEFAULT_BUDGET_BYTES;
        for (w, h, budget) in [
            (640u32, 360u32, 256u64 << 20),
            (1280, 720, 256 << 20),
            (1920, 1080, 256 << 20),
            (1920, 1080, default),
        ] {
            let account = GpuAccount::standalone(budget);
            let mut view =
                Viewport::new(account.clone(), GltfLimits::DEFAULT, ShaderPolicy::DEFAULT);
            view.resize(w, h, 1.0);
            view.device_ready();
            let mut desc = Scene3dDesc::new(Camera3d::perspective(45.0).eye([0.0, 0.0, 20.0]))
                .light(rweb::scene::Light3d::ambient(
                    rweb::scene::Color::WHITE,
                    0.2,
                ))
                .light(rweb::scene::Light3d::directional(
                    [0.0, -1.0, -1.0],
                    rweb::scene::Color::WHITE,
                    2.0,
                ));
            for k in 0..400 {
                desc = desc.model(Model3d::new(format!("s{k}"), "/s.glb").translation([
                    (k % 20) as f32 - 10.0,
                    (k / 20) as f32 - 10.0,
                    0.0,
                ]));
            }
            for r in view.set_scene(&desc) {
                view.deliver(&r.src, r.generation, Ok(glb.clone()));
            }
            let mut renderer = Renderer::new(
                ctx.clone(),
                account.clone(),
                wgpu::TextureFormat::Rgba8UnormSrgb,
            )
            .unwrap();
            let frame = view.frame_input().unwrap();
            let mut readback = ReadbackSurface::new();
            let mut plain = NoReadback::default();
            // Warm up (pipelines, uploads).
            renderer
                .render(&frame, view.store_mut(), &mut readback)
                .unwrap();
            renderer
                .render(&frame, view.store_mut(), &mut plain)
                .unwrap();
            let runs = 30;
            let with = time(runs, || {
                renderer
                    .render(&frame, view.store_mut(), &mut readback)
                    .unwrap()
            });
            let without = time(runs, || {
                renderer
                    .render(&frame, view.store_mut(), &mut plain)
                    .unwrap()
            });
            let tris = 400 * i.len() / 3;
            println!(
                "renderer: {w}x{h}, {} samples, budget {} MiB, 400 instances ({tris} triangles): frame with readback {with:?}, without {without:?}, readback ~{:?}; GPU memory {:.1} MiB",
                renderer.samples(),
                budget >> 20,
                with.saturating_sub(without),
                account.bytes() as f64 / (1024.0 * 1024.0)
            );
        }
    }
}

fn main() {
    if cfg!(debug_assertions) {
        println!("(debug build: numbers are not meaningful; run `cargo bench`)");
    }
    bvh_bench();
    draw_list_bench();
    let mut b = GlbBuilder::new();
    let (p, n, uv, i) = uv_sphere(1.0, 200, 400);
    let mesh = b.mesh(&p, Some(&n), Some(&uv), &i, None);
    let node = b.node(Some(mesh), [0.0; 3], 1.0, &[]);
    let glb = b.finish(&[node]);
    let acc = GpuAccount::standalone(64 << 20);
    let t = time(5, || load(&glb, &GltfLimits::DEFAULT, &acc).unwrap());
    println!(
        "glTF load: {} KiB, {} triangles: {t:?}",
        glb.len() / 1024,
        i.len() / 3
    );
    #[cfg(feature = "wgpu")]
    gpu_bench::run();
    #[cfg(not(feature = "wgpu"))]
    println!("renderer: skipped (built without the `wgpu` feature)");
}
