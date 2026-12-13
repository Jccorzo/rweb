//! A 3D page: the parcels of the day on a floor, under a shader sky. The page code builds the
//! scene; the browser fetches the models from this server's `/models/...` paths, checks the
//! shader, and draws.

use rweb::prelude::*;

/// The sky: a vertical gradient between two colors the page sets, with a slow shimmer.
pub const SKY: &str = "@fragment
fn main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    let shimmer = 0.02 * sin(rweb.time * 0.5 + uv.x * 6.0);
    let t = clamp(uv.y + shimmer, 0.0, 1.0);
    return mix(rweb.params[0], rweb.params[1], t);
}
";

/// The showroom.
#[page("/showroom")]
pub fn showroom_page() -> Scene3dDesc {
    let camera = Camera3d::perspective(45.0)
        .eye([0.0, 3.0, 8.0])
        .target([0.0, 0.5, 0.0])
        .orbit(
            OrbitControls::default()
                .distance(3.0, 20.0)
                .auto_rotate(8.0),
        );
    let mut scene = Scene3dDesc::new(camera)
        .light(Light3d::ambient(Color::WHITE, 0.3))
        .light(Light3d::directional(
            [-0.4, -1.0, -0.6],
            Color::rgb(1.0, 0.95, 0.9),
            3.0,
        ))
        .model(Model3d::new("floor", "/models/floor.glb"))
        .shader(
            ShaderCanvas::new(SKY)
                .param(0, [0.55, 0.65, 0.8, 1.0])
                .param(1, [0.05, 0.1, 0.25, 1.0]),
        );
    // Positions and sizes as written (the same numbers natively and in the sandbox).
    let xs = [-3.2, -1.6, 0.0, 1.6, 3.2];
    let sizes = [0.6, 0.7, 0.8, 0.9, 1.0];
    let mut i = 0;
    while i < 5 {
        scene = scene.model(
            Model3d::new(format!("parcel-{}", i + 1), "/models/parcel.glb")
                .translation([xs[i], 0.5, 0.0])
                .scale(sizes[i])
                .pickable(true),
        );
        i += 1;
    }
    scene
}
