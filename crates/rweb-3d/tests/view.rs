//! A view's state: when it needs a frame, what survives a new scene, and what it shows.

use rweb::scene::{Camera3d, Model3d, OrbitControls, Scene3dDesc, ShaderCanvas, shader_canvas_3d};
use rweb_3d::camera::{DragKind, OrbitInput};
use rweb_3d::glb::{GlbBuilder, cube};
use rweb_3d::loader::GltfLimits;
use rweb_3d::loading::Phase;
use rweb_3d::quota::{GpuAccount, QuotaError};
use rweb_3d::view::{DeviceState, ShaderState, ViewStatus, Viewport};
use rweb_3d::wgsl_guard::ShaderPolicy;

fn cube_glb() -> Vec<u8> {
    let mut b = GlbBuilder::new();
    let (p, n, uv, i) = cube(1.0);
    let mesh = b.mesh(&p, Some(&n), Some(&uv), &i, None);
    let node = b.node(Some(mesh), [0.0; 3], 1.0, &[]);
    b.finish(&[node])
}

fn camera() -> Camera3d {
    Camera3d::perspective(45.0)
        .eye([0.0, 0.0, 6.0])
        .orbit(OrbitControls::default())
}

fn view() -> Viewport {
    let mut v = Viewport::new(
        GpuAccount::standalone(64 << 20),
        GltfLimits::DEFAULT,
        ShaderPolicy::DEFAULT,
    );
    v.resize(320, 200, 2.0);
    v.device_ready();
    v
}

#[test]
fn a_static_scene_needs_one_frame_and_then_none() {
    let mut v = view();
    assert!(!v.needs_frame(), "no scene yet");
    let fetches = v.set_scene(&Scene3dDesc::new(camera()).model(Model3d::new("a", "/a.glb")));
    assert_eq!(fetches.len(), 1);
    assert_eq!(v.status(), ViewStatus::Loading { models: 1 });
    assert!(v.needs_frame());
    let frame = v.frame_input().unwrap();
    v.presented(frame.version);
    assert!(!v.needs_frame(), "nothing changed since");
    assert!(!v.advance(0.016), "a static camera does not move");
    assert!(!v.needs_frame());
    v.deliver("/a.glb", fetches[0].generation, Ok(cube_glb()));
    assert_eq!(v.status(), ViewStatus::Ready);
    assert!(v.needs_frame(), "the model arrived");
    let frame = v.frame_input().unwrap();
    assert_eq!(frame.draw.instance_count(), 1);
    v.presented(frame.version);
    // The same scene again changes nothing.
    v.set_scene(&Scene3dDesc::new(camera()).model(Model3d::new("a", "/a.glb")));
    assert!(!v.needs_frame());
    // A resize does.
    v.resize(640, 400, 2.0);
    assert!(v.needs_frame());
}

#[test]
fn orbit_input_moves_the_camera_and_asks_for_frames_until_it_settles() {
    let mut v = view();
    v.set_scene(&Scene3dDesc::new(camera()));
    let f = v.frame_input().unwrap();
    v.presented(f.version);
    let before = v.orbit().unwrap().eye();
    v.orbit_input(OrbitInput::DragStart(DragKind::Rotate));
    assert!(v.orbit_input(OrbitInput::DragMove { dx: 40.0, dy: 0.0 }));
    v.orbit_input(OrbitInput::DragEnd);
    assert!(v.needs_frame());
    let mut frames = 0;
    while v.is_animating() && frames < 10_000 {
        v.advance(1.0 / 60.0);
        frames += 1;
    }
    assert!(frames < 10_000, "the camera settles");
    assert_ne!(v.orbit().unwrap().eye(), before);
    // A new scene with the same camera keeps where the user orbited to; a different camera
    // starts over.
    let moved = v.orbit().unwrap().eye();
    v.set_scene(&Scene3dDesc::new(camera()).model(Model3d::new("a", "/a.glb")));
    assert_eq!(v.orbit().unwrap().eye(), moved);
    v.set_scene(&Scene3dDesc::new(camera().eye([0.0, 0.0, 7.0])));
    assert!((v.orbit().unwrap().eye().z - 7.0).abs() < 1e-4);
}

#[test]
fn replacing_the_scene_keeps_unchanged_models_loaded() {
    let mut v = view();
    let f = v.set_scene(
        &Scene3dDesc::new(camera())
            .model(Model3d::new("a", "/a.glb"))
            .model(Model3d::new("b", "/b.glb")),
    );
    for r in &f {
        v.deliver(&r.src, r.generation, Ok(cube_glb()));
    }
    let gen_a = v.store().generation_of("/a.glb");
    // `a` moves, `b` goes, `c` comes.
    let f = v.set_scene(
        &Scene3dDesc::new(camera())
            .model(Model3d::new("a", "/a.glb").translation([1.0, 0.0, 0.0]))
            .model(Model3d::new("c", "/c.glb")),
    );
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].src, "/c.glb");
    assert_eq!(
        v.store().generation_of("/a.glb"),
        gen_a,
        "not fetched again"
    );
    assert_eq!(v.store().phase("/a.glb"), Some(Phase::Ready));
    assert_eq!(v.store().phase("/b.glb"), None);
}

#[test]
fn losing_the_device_loads_every_model_again() {
    let mut v = view();
    let f = v.set_scene(&Scene3dDesc::new(camera()).model(Model3d::new("a", "/a.glb")));
    v.deliver("/a.glb", f[0].generation, Ok(cube_glb()));
    let again = v.device_lost("the GPU was reset");
    assert_eq!(again.len(), 1);
    assert!(matches!(v.device(), DeviceState::Lost(_)));
    assert!(!v.needs_frame());
    assert!(matches!(v.status(), ViewStatus::Error(ref m) if m.contains("reset")));
    v.retry_device();
    v.device_ready();
    v.deliver("/a.glb", again[0].generation, Ok(cube_glb()));
    assert_eq!(v.status(), ViewStatus::Ready);
    assert!(v.needs_frame());
}

#[test]
fn refused_targets_show_the_quota_error_until_the_size_changes() {
    let mut v = view();
    v.set_scene(&Scene3dDesc::new(camera()));
    v.targets_refused(
        320,
        200,
        QuotaError::Exceeded {
            requested: 10,
            used: 64 << 20,
            budget: 64 << 20,
        },
    );
    assert!(!v.needs_frame());
    assert!(matches!(v.status(), ViewStatus::Error(ref m) if m.contains("quota")));
    v.resize(100, 100, 2.0);
    assert!(v.needs_frame(), "a new size tries again");
}

#[test]
fn shaders_are_guarded_once_and_refusals_are_shown() {
    let mut v = view();
    let good = "@fragment fn main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {\n  return vec4<f32>(uv, sin(rweb.time), 1.0);\n}\n";
    v.set_scene(&shader_canvas_3d(good));
    let ShaderState::Ready(g) = v.shader() else {
        panic!("{:?}", v.shader());
    };
    assert!(g.reads_time());
    assert!(v.is_animating(), "a shader that reads the time animates");
    let f = v.frame_input().unwrap();
    v.presented(f.version);
    assert!(v.advance(0.5));
    let (_, uniforms) = v.frame_input().unwrap().shader.unwrap();
    assert_eq!(uniforms.time, 0.5);
    assert_eq!(uniforms.resolution, [320.0, 200.0]);

    // A shader that does not read the time does not ask for frames.
    let still = "@fragment fn main() -> @location(0) vec4<f32> {\n  return rweb.params[0];\n}\n";
    v.set_scene(
        &Scene3dDesc::new(Camera3d::orthographic(2.0))
            .shader(ShaderCanvas::new(still).param(0, [1.0, 0.0, 0.0, 1.0])),
    );
    let f = v.frame_input().unwrap();
    assert_eq!(f.shader.as_ref().unwrap().1.params[0], [1.0, 0.0, 0.0, 1.0]);
    v.presented(f.version);
    assert!(!v.advance(0.5));
    assert!(!v.needs_frame());

    let bad =
        "@fragment fn main() -> @location(0) vec4<f32> {\n  loop {}\n  return vec4<f32>(1.0);\n}\n";
    v.set_scene(&shader_canvas_3d(bad));
    assert!(
        matches!(v.status(), ViewStatus::Error(ref m) if m.starts_with("shader:2:")),
        "{:?}",
        v.status()
    );
}

#[test]
fn hostile_sizes_and_times_are_harmless() {
    let mut v = view();
    v.set_scene(&Scene3dDesc::new(camera()));
    v.resize(0, 0, f32::NAN);
    assert!(!v.needs_frame(), "nothing to draw into");
    v.advance(f32::INFINITY);
    v.advance(-1.0);
    v.set_pointer(Some([f32::NAN, 1.0]), true);
    assert_eq!(v.pick(f32::NAN, 0.0), None);
    v.resize(10, 10, 1.0);
    assert!(v.frame_input().is_some());
}
