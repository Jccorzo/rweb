//! The showroom's models, generated when the server starts (no binary files in the
//! repository, nothing downloaded): a parcel with a taped, textured top and a floor.

use rweb_3d::glb::{GlbBuilder, MaterialSpec, cube};

/// Every model the server serves, by path.
pub fn models() -> Vec<(&'static str, Vec<u8>)> {
    vec![
        ("/models/parcel.glb", parcel()),
        ("/models/floor.glb", floor()),
    ]
}

/// A cardboard box with a strip of tape: a 64 × 64 texture.
fn parcel() -> Vec<u8> {
    let mut b = GlbBuilder::new();
    let (w, h) = (64u32, 64u32);
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let tape = (28..36).contains(&x);
            let grain = ((x * 7 + y * 13) % 11) as u8;
            let px = if tape {
                [200, 190, 160, 255]
            } else {
                [170 + grain, 120 + grain, 70, 255]
            };
            rgba.extend_from_slice(&px);
        }
    }
    let image = b.image_png(w, h, &rgba);
    let material = b.material(MaterialSpec {
        roughness: 0.8,
        base_color_image: Some(image),
        ..Default::default()
    });
    let (p, n, uv, i) = cube(1.0);
    let mesh = b.mesh(&p, Some(&n), Some(&uv), &i, Some(material));
    let node = b.node(Some(mesh), [0.0; 3], 1.0, &[]);
    b.finish(&[node])
}

/// A flat grey slab.
fn floor() -> Vec<u8> {
    let mut b = GlbBuilder::new();
    let material = b.material(MaterialSpec {
        base_color: [0.35, 0.35, 0.38, 1.0],
        roughness: 0.9,
        ..Default::default()
    });
    let (mut p, n, uv, i) = cube(1.0);
    for v in &mut p {
        v[0] *= 12.0;
        v[1] *= 0.1;
        v[2] *= 8.0;
    }
    let mesh = b.mesh(&p, Some(&n), Some(&uv), &i, Some(material));
    let node = b.node(Some(mesh), [0.0, -0.05, 0.0], 1.0, &[]);
    b.finish(&[node])
}

/// `router` with the models served at their paths (`model/gltf-binary`).
pub fn with_models(router: axum::Router) -> axum::Router {
    let mut r = axum::Router::new();
    for (path, bytes) in models() {
        r = r.route(
            path,
            axum::routing::get(move || {
                let bytes = bytes.clone();
                async move {
                    (
                        [(axum::http::header::CONTENT_TYPE, "model/gltf-binary")],
                        bytes,
                    )
                }
            }),
        );
    }
    r.merge(router)
}
