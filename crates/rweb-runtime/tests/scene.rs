//! Scene pages: page code builds a 3D scene with the host's builders, models load from the
//! page's own origin only, and GPU memory is the tab's share of its origin's budget.

mod support;

use std::rc::Rc;

use rweb::scene::{Camera3d, Model3d, OrbitControls, Scene3dDesc, ShaderCanvas};
use rweb_3d::glb::{GlbBuilder, cube};
use rweb_3d::quota::{BufferKind, GpuAlloc, QuotaError};
use rweb_runtime::tab::{PageOutput, View};
use rweb_runtime::transport::{asset_url, fetch_asset};
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use support::*;

const SCENE_PAGE: &str = "\
use rweb::prelude::*;
// item
pub fn spin() -> Scene3dDesc {
    let camera = Camera3d::perspective(50.0)
        .eye([0.0, 2.0, 6.0])
        .orbit(OrbitControls::new().distance(2.0, 20.0).auto_rotate(15.0));
    Scene3dDesc::new(camera)
        .light(Light3d::ambient(Color::WHITE, 0.3))
        .light(Light3d::directional([0.0, -1.0, -1.0], Color::WHITE, 2.0))
        .model(Model3d::new(\"box\", \"/models/box.glb\").translation([1.0, 0.0, 0.0]).pickable(true))
        .shader(ShaderCanvas::new(\"@fragment fn main() -> @location(0) vec4<f32> { return rweb.params[1]; }\").param(1, [0.1, 0.2, 0.3, 1.0]))
}
// item
pub fn canvas() -> Scene3dDesc {
    shader_canvas_3d(\"@fragment fn main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }\")
}";

/// Every spelling of the orbit controls' defaults page code may write.
const DEFAULT_ORBIT_PAGE: &str = "\
use rweb::prelude::*;
// item
pub fn short() -> Scene3dDesc {
    Scene3dDesc::new(Camera3d::perspective(50.0).orbit(OrbitControls::default().auto_rotate(15.0)))
}
// item
pub fn full() -> Scene3dDesc {
    Scene3dDesc::new(Camera3d::perspective(50.0).orbit(rweb::scene::OrbitControls::default().auto_rotate(15.0)))
}";

fn scene(view: &View<rweb_runtime::tree::TreeElement>) -> &Scene3dDesc {
    match view {
        View::Page {
            output: PageOutput::Scene(s),
            ..
        } => s,
        other => panic!("not a scene: {other:?}"),
    }
}

#[test]
fn page_code_builds_scenes_with_orbit_controls_and_shader_canvases() {
    let server = Server::default();
    for (path, function) in [("/spin", "spin"), ("/canvas", "canvas")] {
        server.answer(
            path,
            Answer::frames(
                &PageSpec::page(path, ("pages", function), &[("pages", SCENE_PAGE)])
                    .props(vec![])
                    .encode()
                    .all(),
            ),
        );
    }
    let rt = Runtime::new(
        Rc::new(server),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    );
    let mut t = rt.open_tree_tab(ORIGIN).unwrap();
    run(t.handle().navigate("/spin"));
    let view = t.render();
    let s = scene(&view);
    let expected = Scene3dDesc::new(
        Camera3d::perspective(50.0)
            .eye([0.0, 2.0, 6.0])
            .orbit(OrbitControls::new().distance(2.0, 20.0).auto_rotate(15.0)),
    );
    assert_eq!(s.camera, expected.camera);
    assert_eq!(s.lights.len(), 2);
    assert_eq!(
        s.models,
        [Model3d::new("box", "/models/box.glb")
            .translation([1.0, 0.0, 0.0])
            .pickable(true)]
    );
    let shader = s.shader.as_ref().unwrap();
    assert_eq!(shader.params[1], [0.1, 0.2, 0.3, 1.0]);
    assert!(shader.source.contains("rweb.params[1]"));

    run(t.handle().navigate("/canvas"));
    let view = t.render();
    let s = scene(&view);
    assert_eq!(s.models.len(), 0);
    assert_eq!(
        s.shader,
        Some(ShaderCanvas::new(
            "@fragment fn main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }"
        ))
    );
}

#[test]
fn page_code_builds_orbit_controls_with_default() {
    let server = Server::default();
    let functions = ["short", "full"];
    for function in functions {
        let path = format!("/{function}");
        server.answer(
            &path,
            Answer::frames(
                &PageSpec::page(&path, ("pages", function), &[("pages", DEFAULT_ORBIT_PAGE)])
                    .props(vec![])
                    .encode()
                    .all(),
            ),
        );
    }
    let rt = Runtime::new(
        Rc::new(server),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    );
    let mut t = rt.open_tree_tab(ORIGIN).unwrap();
    let expected = Camera3d::perspective(50.0).orbit(OrbitControls::default().auto_rotate(15.0));
    for function in functions {
        run(t.handle().navigate(&format!("/{function}")));
        let view = t.render();
        assert_eq!(scene(&view).camera, expected, "{function}");
    }
}

#[test]
fn models_load_from_the_pages_origin_only_and_within_the_bound() {
    assert_eq!(
        asset_url(ORIGIN, "/models/a.glb").unwrap(),
        format!("{ORIGIN}/models/a.glb")
    );
    for bad in [
        "models/a.glb",
        "//evil.example/a.glb",
        "https://evil.example/a.glb",
        "/a b.glb",
        "/a\n.glb",
        "/a\\b",
        "",
    ] {
        assert!(asset_url(ORIGIN, bad).is_err(), "{bad:?}");
    }
    let mut b = GlbBuilder::new();
    let (p, n, uv, i) = cube(1.0);
    let mesh = b.mesh(&p, Some(&n), Some(&uv), &i, None);
    let node = b.node(Some(mesh), [0.0; 3], 1.0, &[]);
    let glb = b.finish(&[node]);
    let server = Server::default();
    for _ in 0..2 {
        server.answer(
            "/models/box.glb",
            Answer::full(200, "model/gltf-binary", &glb),
        );
    }
    let stats = Default::default();
    let got = run(fetch_asset(
        &server,
        ORIGIN,
        "/models/box.glb",
        1 << 20,
        &stats,
    ))
    .unwrap();
    assert_eq!(got, glb);
    assert!(run(fetch_asset(&server, ORIGIN, "/models/box.glb", 100, &stats)).is_err());
    assert!(
        run(fetch_asset(
            &server,
            ORIGIN,
            "/models/none.glb",
            1 << 20,
            &stats
        ))
        .is_err()
    );
    let before = server.requests.borrow().len();
    assert!(
        run(fetch_asset(
            &server,
            ORIGIN,
            "https://x.example/a",
            1 << 20,
            &stats
        ))
        .is_err()
    );
    assert_eq!(
        server.requests.borrow().len(),
        before,
        "refused before any request"
    );
}

#[test]
fn tabs_share_their_origins_gpu_budget_and_closing_a_tab_stops_its_share() {
    let server = Server::default();
    let limits = RuntimeLimits::DEFAULT.with_gpu_budget_bytes(10 << 20);
    let rt = Runtime::new(Rc::new(server), Rc::new(DefaultEmbedder), limits);
    let a = rt.open_tree_tab(ORIGIN).unwrap();
    let b = rt.open_tree_tab(ORIGIN).unwrap();
    let other = rt.open_tree_tab("http://other.test").unwrap();
    let buf = |mib: u64| GpuAlloc::buffer(BufferKind::Vertex, mib << 20);
    let ra = a.handle().context().gpu.reserve(buf(6)).unwrap();
    // The same origin: 6 + 6 > 10.
    assert!(matches!(
        b.handle().context().gpu.reserve(buf(6)),
        Err(QuotaError::Exceeded { .. })
    ));
    // Another origin has its own budget.
    let _ro = other.handle().context().gpu.reserve(buf(6)).unwrap();
    // The tab's memory shows its GPU class, apart from the CPU total.
    let used = a.handle().borrow().memory();
    assert_eq!(used.gpu, 6 << 20);
    assert!(used.total() < 6 << 20);
    a.handle().close();
    assert_eq!(
        a.handle().context().gpu.reserve(buf(1)).unwrap_err(),
        QuotaError::Closed
    );
    drop(ra);
    assert_eq!(rt.gpu_ledger(ORIGIN).borrow().used(), 0);
    b.handle().context().gpu.reserve(buf(6)).unwrap();
}
