//! The showroom's models and the order pages' picture, generated when the server starts (no
//! binary files in the repository, nothing downloaded): a parcel with a taped, textured top, a
//! floor, and the parcel's top as an image. And the site's icon, a parcel too.

use crate::orders::PARCEL;
use rweb_3d::glb::{GlbBuilder, MaterialSpec, cube, png};

/// Every file the server serves, by path, with its content type.
pub fn files() -> Vec<(&'static str, &'static str, Vec<u8>)> {
    const GLB: &str = "model/gltf-binary";
    let (src, width, height) = PARCEL;
    vec![
        ("/models/parcel.glb", GLB, parcel()),
        ("/models/floor.glb", GLB, floor()),
        (
            src,
            "image/png",
            png(width, height, &cardboard(width, height)),
        ),
    ]
}

/// The pixels of cardboard with a strip of tape down its middle.
fn cardboard(w: u32, h: u32) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    let tape = (w * 7 / 16)..(w * 9 / 16);
    for y in 0..h {
        for x in 0..w {
            let tape = tape.contains(&x);
            let grain = ((x * 7 + y * 13) % 11) as u8;
            let px = if tape {
                [200, 190, 160, 255]
            } else {
                [170 + grain, 120 + grain, 70, 255]
            };
            rgba.extend_from_slice(&px);
        }
    }
    rgba
}

/// A cardboard box with a strip of tape: a 64 × 64 texture.
fn parcel() -> Vec<u8> {
    let mut b = GlbBuilder::new();
    let (w, h) = (64u32, 64u32);
    let rgba = cardboard(w, h);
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

/// The icon of the site, as a browser has it beside a page's title: a taped parcel in two colours, of 16
/// and of 32 pixels a side, in one ICO.
fn icon() -> Vec<u8> {
    const SIDES: [u32; 2] = [16, 32];
    // Blue, green and red of the cardboard, and of the tape and the edge of the lid.
    const COLOURS: [[u8; 4]; 2] = [[0x4e, 0x8f, 0xcf, 0], [0x24, 0x48, 0x74, 0]];
    let mut directory = vec![0, 0, 1, 0, SIDES.len() as u8, 0];
    let mut pictures = Vec::new();
    for side in SIDES {
        // What is where, on 32 × 32 squares, of which a pixel of this picture is `one` wide.
        let one = 32 / side;
        let clear = |x: u32, y: u32| {
            let from_side = |at: u32, side: u32| at.min(31 - at).saturating_sub(side) / one;
            let at_corner = (from_side(x, 2) + from_side(y, 4)) * one < 2;
            !(2..30).contains(&x) || !(4..28).contains(&y) || at_corner
        };
        let dark = |x: u32, y: u32| {
            let lid = (2..30).contains(&x) && (12..14).contains(&y);
            lid || (14..18).contains(&x) && (4..18).contains(&y)
        };
        let from = pictures.len();
        // Its header, whose height counts the mask as well: one plane, and one bit for a pixel.
        pictures.extend(40u32.to_le_bytes());
        pictures.extend(side.to_le_bytes());
        pictures.extend((side * 2).to_le_bytes());
        pictures.extend([1, 0, 1, 0]);
        pictures.extend([0; 24]);
        pictures.extend(COLOURS.as_flattened());
        // Which pixels have the second colour, and then which are clear: from the bottom up, each row in
        // whole four bytes.
        for is in [&dark as &dyn Fn(u32, u32) -> bool, &clear] {
            for y in (0..side).rev() {
                let bit = |x| u32::from(is(x * one, y * one)) << (31 - x);
                let row = (0..side).fold(0, |row, x| row | bit(x));
                pictures.extend(row.to_be_bytes());
            }
        }
        directory.extend([side as u8, side as u8, 2, 0, 1, 0, 1, 0]);
        directory.extend(((pictures.len() - from) as u32).to_le_bytes());
        directory.extend(((6 + 16 * SIDES.len() + from) as u32).to_le_bytes());
    }
    [directory, pictures].concat()
}

/// `router` with the files served at their paths, and the icon at the one every browser asks for.
pub fn with_files(router: axum::Router) -> axum::Router {
    use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
    let icon = icon();
    let icon = axum::routing::get(move || {
        let kept_a_day = (CACHE_CONTROL, "public, max-age=86400");
        async move { ([(CONTENT_TYPE, "image/x-icon"), kept_a_day], icon) }
    });
    let mut r = axum::Router::new().route("/favicon.ico", icon);
    for (path, content_type, bytes) in files() {
        r = r.route(
            path,
            axum::routing::get(move || {
                let bytes = bytes.clone();
                async move { ([(axum::http::header::CONTENT_TYPE, content_type)], bytes) }
            }),
        );
    }
    r.merge(router)
}
