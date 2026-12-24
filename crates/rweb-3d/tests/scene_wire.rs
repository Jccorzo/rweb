//! The written form of a scene (`docs/SCENE.md`) and the view that draws it: the form takes as many
//! models and as long a shader as the view, and more lights than the eight the view draws besides
//! ambient ones; and the view draws the scenes of the vectors without a warning.

use rweb::scene::{Scene3dDesc, wire};
use rweb_3d::draw::{self, CleanScene};
use rweb_3d::wgsl_guard::ShaderPolicy;

#[test]
fn the_form_takes_as_many_models_and_as_long_a_shader_as_the_view() {
    assert_eq!(wire::MAX_MODELS, draw::MAX_MODELS);
    // So many the view draws besides ambient light, of which it adds up all there is.
    const { assert!(wire::MAX_LIGHTS > draw::MAX_LIGHTS) };
    assert_eq!(
        wire::MAX_SHADER_BYTES,
        ShaderPolicy::DEFAULT.max_source_bytes
    );
}

#[test]
fn the_scenes_of_the_vectors_are_drawn_without_a_warning() {
    let file = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../rweb-protocol/vectors/scene.json"
    );
    let file: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    let rows = file["scenes"].as_array().unwrap();
    assert!(!rows.is_empty());
    for row in rows {
        let hex = row["bytes"].as_str().unwrap();
        let bytes: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect();
        let scene: Scene3dDesc = wire::decode(&bytes).unwrap();
        let clean = CleanScene::new(&scene);
        assert_eq!(clean.warnings, Vec::<String>::new(), "{}", row["name"]);
        assert_eq!(clean.models.len(), scene.models.len(), "{}", row["name"]);
        assert_eq!(clean.background.is_some(), scene.background.is_some());
        // The shader is as it came: the gate has not read it yet.
        assert_eq!(clean.shader, scene.shader, "{}", row["name"]);
    }
}
