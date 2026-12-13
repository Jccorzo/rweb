//! glTF loading against well-formed and hostile files, the loading state machine, draw lists
//! and picking.

use rweb::scene::{Camera3d, Model3d, Scene3dDesc};
use rweb_3d::bvh::{Bvh, intersect_brute};
use rweb_3d::camera::Ray;
use rweb_3d::draw::{CleanScene, DrawList, pick};
use rweb_3d::glb::{GlbBuilder, MaterialSpec, cube, uv_sphere};
use rweb_3d::loader::{GltfLimits, ImageState, LoadError, load};
use rweb_3d::loading::{Delivered, Generation, ModelStore, Phase};
use rweb_3d::quota::{GpuAccount, QuotaError};
use serde_json::{Value, json};

const MIB: u64 = 1024 * 1024;

fn account() -> GpuAccount {
    GpuAccount::standalone(64 * MIB)
}

/// A cube drawn by two nodes, red.
fn two_cubes() -> Vec<u8> {
    let mut b = GlbBuilder::new();
    let red = b.material(MaterialSpec {
        base_color: [1.0, 0.0, 0.0, 1.0],
        ..Default::default()
    });
    let (p, n, uv, i) = cube(1.0);
    let mesh = b.mesh(&p, Some(&n), Some(&uv), &i, Some(red));
    let a = b.node(Some(mesh), [-2.0, 0.0, 0.0], 1.0, &[]);
    let c = b.node(Some(mesh), [2.0, 0.0, 0.0], 1.0, &[]);
    b.finish(&[a, c])
}

/// A textured quad with a `w` × `h` image.
fn textured(w: u32, h: u32) -> Vec<u8> {
    let mut b = GlbBuilder::new();
    let rgba: Vec<u8> = (0..w * h)
        .flat_map(|i| [(i % 256) as u8, 0, 255, 255])
        .collect();
    let img = b.image_png(w, h, &rgba);
    let m = b.material(MaterialSpec {
        base_color_image: Some(img),
        ..Default::default()
    });
    let p = [
        [0.0, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [1.0, 1.0, 0.0],
        [0.0, 1.0, 0.0],
    ];
    let uv = [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]];
    let mesh = b.mesh(&p, None, Some(&uv), &[0, 1, 2, 0, 2, 3], Some(m));
    let n = b.node(Some(mesh), [0.0; 3], 1.0, &[]);
    b.finish(&[n])
}

/// The JSON and BIN chunks of a `.glb` this test wrote.
fn split(glb: &[u8]) -> (Value, Vec<u8>) {
    let jl = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let json: Value = serde_json::from_slice(&glb[20..20 + jl]).unwrap();
    let bin = glb[20 + jl + 8..].to_vec();
    (json, bin)
}

/// A `.glb` from JSON and BIN.
fn pack(json: &Value, bin: &[u8]) -> Vec<u8> {
    let mut j = serde_json::to_vec(json).unwrap();
    while !j.len().is_multiple_of(4) {
        j.push(b' ');
    }
    let total = 12 + 8 + j.len() + 8 + bin.len();
    let mut out = Vec::new();
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(j.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&j);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(bin);
    out
}

/// `glb` with its JSON edited.
fn edit(glb: &[u8], f: impl FnOnce(&mut Value)) -> Vec<u8> {
    let (mut json, bin) = split(glb);
    f(&mut json);
    pack(&json, &bin)
}

fn base64(bytes: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in bytes.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for k in 0..4 {
            if k <= c.len() {
                s.push(A[(n >> (18 - 6 * k)) as usize & 63] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

/// The same model as a `.gltf` with its buffer in a `data:` URI.
fn as_gltf(glb: &[u8]) -> Vec<u8> {
    let (mut json, bin) = split(glb);
    json["buffers"][0]["uri"] = json!(format!(
        "data:application/octet-stream;base64,{}",
        base64(&bin)
    ));
    serde_json::to_vec(&json).unwrap()
}

#[test]
fn a_mesh_drawn_twice_is_one_mesh_with_two_instances() {
    let acc = account();
    let m = load(&two_cubes(), &GltfLimits::DEFAULT, &acc).unwrap();
    assert_eq!(m.meshes.len(), 1);
    assert_eq!(m.instances.len(), 2);
    assert_eq!(m.triangle_count(), 12);
    assert_eq!(m.materials[0].base_color, [1.0, 0.0, 0.0, 1.0]);
    assert_eq!(m.materials[0].roughness, 0.5);
    assert_eq!(m.bounds.min.x, -2.5);
    assert_eq!(m.bounds.max.x, 2.5);
    // Geometry is charged once, as vertex and index buffers: 24 × 32 + 36 × 4 bytes.
    assert_eq!(acc.bytes(), 24 * 32 + 36 * 4);
    drop(m);
    assert_eq!(
        acc.bytes(),
        0,
        "dropping the model releases its reservations"
    );
}

#[test]
fn embedded_gltf_loads_like_glb_and_external_uris_are_refused() {
    let glb = two_cubes();
    let a = load(&glb, &GltfLimits::DEFAULT, &account()).unwrap();
    let b = load(&as_gltf(&glb), &GltfLimits::DEFAULT, &account()).unwrap();
    assert_eq!(
        a.meshes[0].primitives[0].positions,
        b.meshes[0].primitives[0].positions
    );
    assert_eq!(
        a.meshes[0].primitives[0].indices,
        b.meshes[0].primitives[0].indices
    );

    let (mut json, _) = split(&glb);
    json["buffers"][0]["uri"] = json!("cube.bin");
    let e = load(
        &serde_json::to_vec(&json).unwrap(),
        &GltfLimits::DEFAULT,
        &account(),
    )
    .unwrap_err();
    assert!(
        matches!(e, LoadError::Unsupported(ref m) if m.contains("external URI")),
        "{e}"
    );
    json["buffers"][0]["uri"] = json!("https://example.com/cube.bin");
    assert!(matches!(
        load(
            &serde_json::to_vec(&json).unwrap(),
            &GltfLimits::DEFAULT,
            &account()
        ),
        Err(LoadError::Unsupported(_))
    ));
}

#[test]
fn normals_are_computed_when_missing() {
    let mut b = GlbBuilder::new();
    let p = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let mesh = b.mesh(&p, None, None, &[0, 1, 2], None);
    let n = b.node(Some(mesh), [0.0; 3], 1.0, &[]);
    let m = load(&b.finish(&[n]), &GltfLimits::DEFAULT, &account()).unwrap();
    let v = m.meshes[0].primitives[0].vertices.as_ref().unwrap();
    for vert in v {
        assert_eq!(vert.normal, [0.0, 0.0, 1.0]);
    }
}

#[test]
fn bad_structure_is_an_error() {
    let glb = two_cubes();
    let check = |bytes: Vec<u8>, want: &str| {
        let e = load(&bytes, &GltfLimits::DEFAULT, &account()).unwrap_err();
        assert!(e.to_string().contains(want), "{e} (wanted `{want}`)");
    };
    // A node that is its own child, two nodes that are each other's, a node with two parents.
    check(
        edit(&glb, |j| j["nodes"][0]["children"] = json!([0])),
        "more than one parent",
    );
    check(
        edit(&glb, |j| {
            j["nodes"][0]["children"] = json!([1]);
            j["nodes"][1]["children"] = json!([0]);
        }),
        "cycle",
    );
    check(
        edit(&glb, |j| {
            j["nodes"]
                .as_array_mut()
                .unwrap()
                .push(json!({"children": [0]}));
            j["nodes"]
                .as_array_mut()
                .unwrap()
                .push(json!({"children": [0]}));
        }),
        "more than one parent",
    );
    // A cycle that does not pass through a root: 2 -> 3 -> 2, nobody's root.
    check(
        edit(&glb, |j| {
            let n = j["nodes"].as_array_mut().unwrap();
            n.push(json!({"children": [3]}));
            n.push(json!({"children": [2]}));
        }),
        "cycle",
    );
    // Index out of range, accessor past its view, a view past its buffer, a stride too small.
    check(
        edit(&glb, |j| j["accessors"][0]["count"] = json!(10_000)),
        "runs past",
    );
    check(
        edit(&glb, |j| {
            j["bufferViews"][0]["byteLength"] = json!(1_000_000)
        }),
        "runs past",
    );
    check(
        edit(&glb, |j| {
            j["bufferViews"][0]["byteStride"] = json!(4);
        }),
        "malformed",
    );
    check(
        edit(&glb, |j| j["buffers"][0]["byteLength"] = json!(10_000_000)),
        "buffer 0",
    );
    // A sparse accessor.
    check(
        edit(&glb, |j| {
            j["accessors"][0]["sparse"] = json!({"count": 1,
                "indices": {"bufferView": 3, "componentType": 5125},
                "values": {"bufferView": 0}});
        }),
        "sparse",
    );
    // Indices that name vertices that do not exist.
    let mut b = GlbBuilder::new();
    let mesh = b.mesh(
        &[[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        None,
        None,
        &[0, 1, 7],
        None,
    );
    let n = b.node(Some(mesh), [0.0; 3], 1.0, &[]);
    check(b.finish(&[n]), "index 7 with only 3 vertices");
    // Positions that are not numbers.
    let mut b = GlbBuilder::new();
    let mesh = b.mesh(
        &[[f32::NAN; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        None,
        None,
        &[0, 1, 2],
        None,
    );
    let n = b.node(Some(mesh), [0.0; 3], 1.0, &[]);
    check(b.finish(&[n]), "malformed");
}

#[test]
fn limits_are_enforced_before_the_work_they_bound() {
    let glb = two_cubes();
    // The file size.
    let small = GltfLimits::DEFAULT.with_max_file_bytes(100);
    assert!(matches!(
        load(&glb, &small, &account()),
        Err(LoadError::Limit(_))
    ));
    // 5000 nodes: refused by the JSON scan, before deserializing.
    let e = load(
        &edit(&glb, |j| j["nodes"] = json!(vec![json!({}); 5000])),
        &GltfLimits::DEFAULT,
        &account(),
    )
    .unwrap_err();
    assert!(
        matches!(e, LoadError::Limit(ref m) if m.contains("nodes")),
        "{e}"
    );
    // 40 levels of nodes.
    let deep = edit(&glb, |j| {
        let n = j["nodes"].as_array_mut().unwrap();
        let first = n.len();
        for k in 0..40 {
            n.push(json!({"children": [first + k + 1]}));
        }
        n.push(json!({"mesh": 0}));
        j["scenes"][0]["nodes"] = json!([first]);
    });
    let e = load(&deep, &GltfLimits::DEFAULT, &account()).unwrap_err();
    assert!(e.to_string().contains("deeper than 32"), "{e}");
    // A GPU budget smaller than the geometry.
    let tiny = GpuAccount::standalone(100);
    assert!(matches!(
        load(&glb, &GltfLimits::DEFAULT, &tiny),
        Err(LoadError::Quota(QuotaError::Exceeded { .. }))
    ));
    assert_eq!(tiny.bytes(), 0, "a refused model keeps nothing");
}

#[test]
fn a_glb_header_that_lies_is_an_error() {
    let glb = two_cubes();
    for total in [0u32, 4, 11, 12, u32::MAX, glb.len() as u32 + 1] {
        let mut b = glb.clone();
        b[8..12].copy_from_slice(&total.to_le_bytes());
        assert!(
            load(&b, &GltfLimits::DEFAULT, &account()).is_err(),
            "total {total}"
        );
    }
    let mut b = glb.clone();
    b[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(load(&b, &GltfLimits::DEFAULT, &account()).is_err());
    let mut b = glb.clone();
    b[4..8].copy_from_slice(&1u32.to_le_bytes());
    assert!(matches!(
        load(&b, &GltfLimits::DEFAULT, &account()),
        Err(LoadError::Unsupported(_))
    ));
}

#[test]
fn images_decode_one_at_a_time_and_are_charged_before_they_are_kept() {
    let acc = account();
    let mut m = load(&textured(64, 32), &GltfLimits::DEFAULT, &acc).unwrap();
    let geometry = acc.bytes();
    assert_eq!(m.pending_images(), 1);
    assert!(m.decode_next_image(&GltfLimits::DEFAULT, &acc));
    let ImageState::Decoded(img) = &m.images[0] else {
        panic!("{:?}", m.images[0]);
    };
    assert_eq!((img.width, img.height), (64, 32));
    assert_eq!(img.rgba[..4], [0, 0, 255, 255]);
    assert_eq!(acc.bytes(), geometry + 64 * 32 * 4);
    assert!(
        !m.decode_next_image(&GltfLimits::DEFAULT, &acc),
        "nothing left"
    );

    // An image wider than the limit fails alone; the model stays.
    let small = GltfLimits::DEFAULT.with_max_texture_dim(16);
    let mut m = load(&textured(64, 32), &small, &acc).unwrap();
    m.decode_next_image(&small, &acc);
    assert!(
        matches!(
            &m.images[0],
            ImageState::Failed(LoadError::Limit(_)) | ImageState::Failed(LoadError::Malformed(_))
        ),
        "{:?}",
        m.images[0]
    );

    // Over the GPU budget: fails before decoding the pixels.
    let tight = GpuAccount::standalone(geometry + 100);
    let mut m = load(&textured(64, 32), &GltfLimits::DEFAULT, &tight).unwrap();
    m.decode_next_image(&GltfLimits::DEFAULT, &tight);
    assert!(matches!(
        &m.images[0],
        ImageState::Failed(LoadError::Quota(_))
    ));
    assert_eq!(tight.bytes(), geometry);
}

#[test]
fn images_that_are_not_png_or_jpeg_or_are_corrupt_fail_alone() {
    let glb = textured(8, 8);
    let (json, mut bin) = split(&glb);
    // The image's view is the first one.
    let off = json["bufferViews"][0]["byteOffset"].as_u64().unwrap_or(0) as usize;
    let len = json["bufferViews"][0]["byteLength"].as_u64().unwrap() as usize;
    let acc = account();
    // A GIF header.
    let mut gif = bin.clone();
    gif[off..off + 6].copy_from_slice(b"GIF89a");
    let mut m = load(&pack(&json, &gif), &GltfLimits::DEFAULT, &acc).unwrap();
    m.decode_next_image(&GltfLimits::DEFAULT, &acc);
    assert!(matches!(
        &m.images[0],
        ImageState::Failed(LoadError::Unsupported(_))
    ));
    drop(m);
    // A PNG cut short.
    for b in &mut bin[off + len / 2..off + len] {
        *b = 0;
    }
    let mut m = load(&pack(&json, &bin), &GltfLimits::DEFAULT, &acc).unwrap();
    m.decode_next_image(&GltfLimits::DEFAULT, &acc);
    assert!(matches!(&m.images[0], ImageState::Failed(_)));
    drop(m);
    assert_eq!(acc.bytes(), 0);
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(256))]

    /// Truncated files never panic.
    #[test]
    fn truncated_files_are_errors_not_panics(cut in 0usize..2000) {
        let glb = textured(4, 4);
        let cut = cut.min(glb.len());
        let acc = account();
        if let Ok(mut m) = load(&glb[..cut], &GltfLimits::DEFAULT, &acc) {
            while m.decode_next_image(&GltfLimits::DEFAULT, &acc) {}
        }
    }

    /// Files with bytes changed never panic, and whatever loads stays within its limits.
    #[test]
    fn mutated_files_are_errors_or_models(edits in proptest::collection::vec((0usize..4096, proptest::num::u8::ANY), 1..16)) {
        let mut glb = textured(4, 4);
        let n = glb.len();
        for (at, v) in edits {
            glb[at % n] = v;
        }
        let acc = account();
        if let Ok(mut m) = load(&glb, &GltfLimits::DEFAULT, &acc) {
            while m.decode_next_image(&GltfLimits::DEFAULT, &acc) {}
            proptest::prop_assert!(acc.bytes() <= 64 * MIB);
        }
    }

    /// JSON with numbers changed (counts, offsets, indices, strides) never panics.
    #[test]
    fn mutated_json_numbers_are_errors_or_models(seed in proptest::collection::vec((0usize..64, 0u64..u64::MAX), 1..6)) {
        let glb = two_cubes();
        let (mut json, bin) = split(&glb);
        // Every number in the document, by JSON pointer.
        let mut paths = Vec::new();
        fn paths_of(v: &Value, at: String, out: &mut Vec<String>) {
            match v {
                Value::Number(_) => out.push(at),
                Value::Array(a) => a.iter().enumerate().for_each(|(i, x)| paths_of(x, format!("{at}/{i}"), out)),
                Value::Object(o) => o.iter().for_each(|(k, x)| paths_of(x, format!("{at}/{k}"), out)),
                _ => {}
            }
        }
        paths_of(&json, String::new(), &mut paths);
        for (i, v) in seed {
            let p = &paths[i % paths.len()];
            let value = match v % 5 {
                0 => json!(0),
                1 => json!(v % 100),
                2 => json!(v),
                3 => json!(u32::MAX),
                _ => json!(-1),
            };
            if let Some(slot) = json.pointer_mut(p) {
                *slot = value;
            }
        }
        let _ = load(&pack(&json, &bin), &GltfLimits::DEFAULT, &account());
    }

    /// The BVH finds the same nearest hit as testing every triangle.
    #[test]
    fn bvh_picks_agree_with_brute_force(
        tris in proptest::collection::vec(proptest::array::uniform9(-10.0f32..10.0), 1..200),
        origin in proptest::array::uniform3(-20.0f32..20.0),
        target in proptest::array::uniform3(-5.0f32..5.0),
    ) {
        let positions: Vec<[f32; 3]> = tris.iter().flat_map(|t| [[t[0], t[1], t[2]], [t[3], t[4], t[5]], [t[6], t[7], t[8]]]).collect();
        let indices: Vec<u32> = (0..positions.len() as u32).collect();
        let bvh = Bvh::build(&positions, &indices);
        let o = glam::Vec3::from(origin);
        let dir = (glam::Vec3::from(target) - o).normalize_or_zero();
        proptest::prop_assume!(dir != glam::Vec3::ZERO);
        let ray = Ray { origin: o, dir };
        let a = bvh.intersect(&positions, &indices, &ray, f32::INFINITY);
        let b = intersect_brute(&positions, &indices, &ray);
        match (a, b) {
            (None, None) => {}
            (Some(a), Some(b)) => {
                proptest::prop_assert!((a.t - b.t).abs() <= 1e-4 * b.t.max(1.0), "{a:?} {b:?}");
            }
            (a, b) => proptest::prop_assert!(false, "bvh {a:?} brute {b:?}"),
        }
    }
}

// --- The loading state machine -----------------------------------------------------------------

#[test]
fn the_store_fetches_new_sources_keeps_known_ones_and_drops_late_results() {
    let acc = account();
    let mut store = ModelStore::new(acc.clone(), GltfLimits::DEFAULT);
    let f = store.want(["/a.glb", "/b.glb"]);
    assert_eq!(f.len(), 2);
    assert_eq!(store.phase("/a.glb"), Some(Phase::Fetching));
    // The same sources again: nothing new to fetch.
    assert!(store.want(["/a.glb", "/b.glb"]).is_empty());
    let ga = f.iter().find(|r| r.src == "/a.glb").unwrap().generation;
    let gb = f.iter().find(|r| r.src == "/b.glb").unwrap().generation;
    assert_eq!(
        store.deliver("/a.glb", ga, Ok(two_cubes())),
        Delivered::Applied
    );
    assert_eq!(store.phase("/a.glb"), Some(Phase::Ready));
    // A second delivery for the same fetch is stale.
    assert_eq!(
        store.deliver("/a.glb", ga, Ok(two_cubes())),
        Delivered::Stale
    );
    // `b` is dropped while it loads; its late bytes are dropped too.
    store.want(["/a.glb"]);
    assert_eq!(
        store.deliver("/b.glb", gb, Ok(two_cubes())),
        Delivered::Stale
    );
    assert_eq!(store.phase("/b.glb"), None);
    // `b` wanted again: a new fetch, and the old generation stays stale.
    let f = store.want(["/a.glb", "/b.glb"]);
    assert_eq!(f.len(), 1);
    assert_ne!(f[0].generation, gb);
    assert_eq!(
        store.deliver("/b.glb", gb, Ok(two_cubes())),
        Delivered::Stale
    );
    assert_eq!(
        store.deliver("/b.glb", f[0].generation, Err("404 Not Found".into())),
        Delivered::Applied
    );
    assert_eq!(store.phase("/b.glb"), Some(Phase::Failed));
    assert!(store.error("/b.glb").unwrap().to_string().contains("404"));
    // A generation never issued is stale.
    assert_eq!(
        store.deliver("/a.glb", Generation(999), Ok(vec![])),
        Delivered::Stale
    );
    // Dropping a loaded model releases its GPU memory.
    assert!(acc.bytes() > 0);
    store.want([]);
    assert_eq!(acc.bytes(), 0);
}

#[test]
fn textures_arrive_after_geometry_one_per_pump() {
    let mut store = ModelStore::new(account(), GltfLimits::DEFAULT);
    let f = store.want(["/t.glb", "/u.glb"]);
    for r in &f {
        store.deliver(&r.src, r.generation, Ok(textured(8, 8)));
    }
    assert_eq!(
        store.phase("/t.glb"),
        Some(Phase::Geometry { pending_images: 1 })
    );
    assert_eq!(store.pending_images(), 2);
    assert!(store.pump());
    assert_eq!(store.pending_images(), 1);
    assert!(!store.pump());
    assert_eq!(store.phase("/t.glb"), Some(Phase::Ready));
    assert_eq!(store.phase("/u.glb"), Some(Phase::Ready));
}

#[test]
fn restarting_issues_new_generations() {
    let mut store = ModelStore::new(account(), GltfLimits::DEFAULT);
    let f = store.want(["/a.glb"]);
    store.deliver("/a.glb", f[0].generation, Ok(two_cubes()));
    let again = store.restart_all();
    assert_eq!(again.len(), 1);
    assert_eq!(store.phase("/a.glb"), Some(Phase::Fetching));
    assert_eq!(
        store.deliver("/a.glb", f[0].generation, Ok(two_cubes())),
        Delivered::Stale
    );
    assert_eq!(
        store.deliver("/a.glb", again[0].generation, Ok(two_cubes())),
        Delivered::Applied
    );
}

// --- Draw lists and picking --------------------------------------------------------------------

fn scene_with(models: Vec<Model3d>) -> Scene3dDesc {
    let mut s = Scene3dDesc::new(
        Camera3d::perspective(45.0)
            .eye([0.0, 0.0, 10.0])
            .target([0.0; 3]),
    );
    for m in models {
        s = s.model(m);
    }
    s
}

fn loaded_store(srcs: &[(&str, Vec<u8>)]) -> ModelStore {
    let mut store = ModelStore::new(account(), GltfLimits::DEFAULT);
    let f = store.want(srcs.iter().map(|(s, _)| *s));
    for r in f {
        let bytes = srcs.iter().find(|(s, _)| *s == r.src).unwrap().1.clone();
        store.deliver(&r.src, r.generation, Ok(bytes));
    }
    store
}

#[test]
fn draw_lists_instance_repeated_meshes_and_skip_broken_transforms() {
    let store = loaded_store(&[("/c.glb", two_cubes())]);
    let desc = scene_with(vec![
        Model3d::new("a", "/c.glb"),
        Model3d::new("b", "/c.glb").translation([0.0, 3.0, 0.0]),
        Model3d::new("c", "/c.glb").translation([f32::NAN, 0.0, 0.0]),
        Model3d::new("d", "/missing.glb"),
    ]);
    let scene = CleanScene::new(&desc);
    assert_eq!(scene.models.len(), 3);
    assert!(scene.warnings.iter().any(|w| w.contains("`c`")));
    let cam = rweb_3d::camera::OrbitCamera::new(scene.camera).matrices(200, 100);
    let list = DrawList::build(&scene, &store, cam, 200, 100);
    assert_eq!(list.batches.len(), 1, "one primitive, drawn instanced");
    assert_eq!(list.instance_count(), 4, "two models × two nodes");
}

#[test]
fn picking_finds_the_nearest_pickable_model_where_it_is_drawn() {
    let mut b = GlbBuilder::new();
    let (p, n, uv, i) = uv_sphere(1.0, 16, 24);
    let mesh = b.mesh(&p, Some(&n), Some(&uv), &i, None);
    let node = b.node(Some(mesh), [0.0; 3], 1.0, &[]);
    let sphere = b.finish(&[node]);
    let store = loaded_store(&[("/s.glb", sphere)]);
    let desc = scene_with(vec![
        Model3d::new("front", "/s.glb")
            .translation([0.0, 0.0, 2.0])
            .pickable(true),
        Model3d::new("back", "/s.glb").pickable(true),
        Model3d::new("left", "/s.glb").translation([-3.0, 0.0, 0.0]),
        Model3d::new("right", "/s.glb")
            .translation([3.0, 0.0, 0.0])
            .scale(0.5)
            .pickable(true),
    ]);
    let scene = CleanScene::new(&desc);
    let cam = rweb_3d::camera::OrbitCamera::new(scene.camera).matrices(400, 300);
    // The center: the front sphere, hit at z = 3.
    let hit = pick(&scene, &store, &cam, 200.0, 150.0, 400, 300).unwrap();
    assert_eq!(hit.model, "front");
    assert!((hit.point[2] - 3.0).abs() < 0.02, "{hit:?}");
    assert!((hit.distance - 7.0).abs() < 0.2, "{hit:?}");
    let bsum: f32 = hit.barycentric.iter().sum();
    assert!((bsum - 1.0).abs() < 1e-4);
    // Where the right sphere's center is drawn, it is picked (scaled, distance in world units).
    let at = cam
        .project(glam::Vec3::new(3.0, 0.0, 0.0), 400, 300)
        .unwrap();
    let hit = pick(&scene, &store, &cam, at.x, at.y, 400, 300).unwrap();
    assert_eq!(hit.model, "right");
    let on_surface = glam::Vec3::from(hit.point).distance(glam::Vec3::new(3.0, 0.0, 0.0));
    assert!((on_surface - 0.5).abs() < 0.01, "{hit:?}");
    // The left sphere is not pickable; nothing behind it.
    let at = cam
        .project(glam::Vec3::new(-3.0, 0.0, 0.0), 400, 300)
        .unwrap();
    assert_eq!(pick(&scene, &store, &cam, at.x, at.y, 400, 300), None);
    // A corner: nothing.
    assert_eq!(pick(&scene, &store, &cam, 1.0, 1.0, 400, 300), None);
}
