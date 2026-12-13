//! Page code names the SDK the way Rust code does: by the prelude, by an item's own module
//! (`use rweb::scene::OrbitControls;`), renamed, by glob, or by its full path. An import of
//! something the SDK does not have is a diagnostic at the import.

mod support;

use std::rc::Rc;

use rweb::doc::{DocBlock, Document};
use rweb::scene::{Camera3d, OrbitControls, Scene3dDesc};
use rweb_protocol::CapabilityMask;
use rweb_runtime::tab::{PageOutput, View};
use rweb_runtime::tree::TreeElement;
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use support::*;

/// Loads `source` as module `m` and renders its function `f`.
fn load(source: &str) -> View<TreeElement> {
    let server = Server::default();
    server.answer(
        "/t",
        Answer::frames(
            &PageSpec::page("/t", ("m", "f"), &[("m", source)])
                .caps(CapabilityMask::EMPTY)
                .props(vec![])
                .encode()
                .all(),
        ),
    );
    let rt = Runtime::new(
        Rc::new(server),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    );
    let mut t = rt.open_tree_tab(ORIGIN).unwrap();
    run(t.handle().navigate("/t"));
    t.render()
}

fn document(source: &str) -> Document {
    match load(source) {
        View::Page {
            output: PageOutput::Document(d),
            banner: None,
            ..
        } => d,
        other => panic!("not a clean document page: {other:?}\nfor\n{source}"),
    }
}

fn scene(source: &str) -> Scene3dDesc {
    match load(source) {
        View::Page {
            output: PageOutput::Scene(s),
            banner: None,
            ..
        } => *s,
        other => panic!("not a clean scene page: {other:?}\nfor\n{source}"),
    }
}

fn failure(source: &str) -> String {
    match load(source) {
        View::Error(e)
        | View::Page {
            banner: Some(e), ..
        } => e.to_string(),
        other => panic!("expected a failure, got {other:?}\nfor\n{source}"),
    }
}

#[test]
fn scene_types_import_by_their_module() {
    let expected = Scene3dDesc::new(
        Camera3d::perspective(50.0).orbit(OrbitControls::default().auto_rotate(15.0)),
    );
    let body = "Scene3dDesc::new(Camera3d::perspective(50.0).orbit(ORBIT.auto_rotate(15.0)))";
    let pages = [
        // By name, with each constructor.
        (
            "use rweb::scene::{Camera3d, OrbitControls, Scene3dDesc};",
            "OrbitControls::new()",
        ),
        (
            "use rweb::scene::{Camera3d, OrbitControls, Scene3dDesc};",
            "OrbitControls::default()",
        ),
        (
            "use rweb::scene::Camera3d;\nuse rweb::scene::OrbitControls;\nuse rweb::scene::Scene3dDesc;",
            "OrbitControls::default()",
        ),
        // Renamed.
        (
            "use rweb::scene::{Camera3d, OrbitControls as Orbit, Scene3dDesc};",
            "Orbit::new()",
        ),
        (
            "use rweb::scene::{Camera3d, OrbitControls as Orbit, Scene3dDesc};",
            "Orbit::default()",
        ),
        // By glob, by the module, and from the prelude by name.
        ("use rweb::scene::*;", "OrbitControls::default()"),
        (
            "use rweb::scene::{self, Camera3d, Scene3dDesc};",
            "scene::OrbitControls::default()",
        ),
        (
            "use rweb::scene;\nuse rweb::scene::{Camera3d, Scene3dDesc};",
            "scene::OrbitControls::new()",
        ),
        (
            "use rweb::prelude::{Camera3d, OrbitControls, Scene3dDesc};",
            "OrbitControls::default()",
        ),
        (
            "use rweb::prelude::{Camera3d, OrbitControls, Scene3dDesc};",
            "OrbitControls::new()",
        ),
        // Both ways at once, as a page that imports the prelude and names one type does.
        (
            "use rweb::prelude::*;\nuse rweb::scene::OrbitControls;",
            "OrbitControls::default()",
        ),
        // The crate root's leading colons.
        (
            "use ::rweb::scene::{Camera3d, OrbitControls, Scene3dDesc};",
            "OrbitControls::default()",
        ),
    ];
    for (imports, orbit) in pages {
        let source = format!(
            "{imports}\n// item\npub fn f() -> Scene3dDesc {{ {} }}",
            body.replace("ORBIT", orbit)
        );
        assert_eq!(scene(&source), expected, "{source}");
    }
    // Without any import, by full paths.
    let source = "pub fn f() -> rweb::scene::Scene3dDesc { \
        rweb::scene::Scene3dDesc::new(rweb::scene::Camera3d::perspective(50.0)\
        .orbit(rweb::scene::OrbitControls::new().auto_rotate(15.0))) }";
    assert_eq!(scene(source), expected);
    // A free function of the module.
    let source = "use rweb::scene::shader_canvas_3d;\n// item\n\
        pub fn f() -> rweb::scene::Scene3dDesc { shader_canvas_3d(\"@fragment fn main() -> @location(0) vec4<f32> { return vec4<f32>(1.0); }\") }";
    assert!(scene(source).shader.is_some());
}

#[test]
fn document_types_import_by_their_module() {
    let expected = Document::new().title("t").block(DocBlock::text("b"));
    let pages = [
        "use rweb::doc::{DocBlock, Document};\n// item\n\
         pub fn f() -> Document { Document::new().title(\"t\").block(DocBlock::text(\"b\")) }",
        "use rweb::doc::*;\n// item\n\
         pub fn f() -> Document { Document::new().title(\"t\").block(DocBlock::text(\"b\")) }",
        "use rweb::doc::{DocBlock as Block, Document as Page};\n// item\n\
         pub fn f() -> Page { Page::new().title(\"t\").block(Block::text(\"b\")) }",
        "use rweb::doc;\n// item\n\
         pub fn f() -> doc::Document { doc::Document::new().title(\"t\").block(doc::DocBlock::text(\"b\")) }",
        "use rweb::prelude::Document;\nuse rweb::doc::DocBlock;\n// item\n\
         pub fn f() -> Document { Document::new().title(\"t\").block(DocBlock::text(\"b\")) }",
        "pub fn f() -> rweb::doc::Document { \
         rweb::doc::Document::new().title(\"t\").block(rweb::doc::DocBlock::text(\"b\")) }",
        "pub fn f() -> rweb::prelude::Document { \
         rweb::prelude::Document::new().title(\"t\").block(rweb::prelude::DocBlock::text(\"b\")) }",
    ];
    for source in pages {
        assert_eq!(document(source), expected, "{source}");
    }
}

/// `RpcError` is the one SDK type the interpreter declares: by every path it is the same type,
/// so a value made under one name matches patterns written under another.
#[test]
fn the_rpc_error_is_one_type_by_every_path() {
    let pages = [
        "use rweb::rpc::RpcError;",
        "use rweb::prelude::RpcError;",
        "use rweb::prelude::*;",
        "use rweb::rpc::*;",
        "use rweb::rpc::RpcError as Failure;\nuse rweb::prelude::RpcError;",
        "use rweb::rpc;\nuse rweb::rpc::RpcError;",
    ];
    for imports in pages {
        let source = format!(
            "use rweb::doc::Document;\n{imports}\n// item\n\
             fn made() -> rweb::rpc::RpcError {{ rweb::prelude::RpcError::Server {{ status: 503, message: \"down\".to_string() }} }}\n\
             // item\n\
             pub fn f() -> Document {{\n\
                 let title = match made() {{\n\
                     RpcError::Server {{ status, message }} => format!(\"{{}} {{}}\", status, message),\n\
                     RpcError::NoTransport => \"none\".to_string(),\n\
                     _ => \"other\".to_string(),\n\
                 }};\n\
                 Document::new().title(title)\n\
             }}"
        );
        assert_eq!(
            document(&source).title.as_deref(),
            Some("503 down"),
            "{source}"
        );
    }
}

#[test]
fn interactive_and_capability_types_import_by_their_module() {
    let sources = [
        "use rweb::ui::{App, Div, Window, div};\n// item\n\
         pub fn f(window: &mut Window, cx: &mut App) -> Div { div() }",
        "use rweb::ui::*;\n// item\n\
         pub fn f(window: &mut Window, cx: &mut App) -> Div { div() }",
        "use rweb::ui;\n// item\n\
         pub fn f(window: &mut ui::Window, cx: &mut ui::App) -> ui::Div { ui::div() }",
        "use rweb::caps::OriginKvStore;\nuse rweb::ui::{App, Div, Window, div};\n// item\n\
         pub fn f(window: &mut Window, cx: &mut App) -> Div { div() }\n// item\n\
         pub fn unused(store: OriginKvStore) -> u64 { 1 }",
        // The attribute macros and derives a page may still name after projection.
        "use rweb::{page, server};\nuse rweb::prelude::{HotValue, HotAction};\nuse rweb::ui::{App, Div, Window, div};\n// item\n\
         pub fn f(window: &mut Window, cx: &mut App) -> Div { div() }",
        "use rweb::serde::{Deserialize, Serialize};\nuse rweb::hot_ui::HotValue;\nuse rweb::ui::{App, Div, Window, div};\n// item\n\
         #[derive(Clone, Serialize, Deserialize, HotValue)]\npub struct Row { pub n: u64 }\n// item\n\
         pub fn f(window: &mut Window, cx: &mut App) -> Div { let _ = Row { n: 1 }; div() }",
    ];
    for source in sources {
        match load(source) {
            View::Page {
                output: PageOutput::Element(_),
                banner: None,
                ..
            } => {}
            other => panic!("not a clean interactive page: {other:?}\nfor\n{source}"),
        }
    }
}

#[test]
fn an_import_the_sdk_does_not_have_fails_at_the_import() {
    let body = "pub fn f() -> rweb::doc::Document { rweb::doc::Document::new() }";
    let attempts = [
        ("use rweb::scene::Nothing;", "Nothing"),
        ("use rweb::nothing::Thing;", "nothing"),
        ("use rweb::scene::Document;", "Document"),
        ("use rweb::doc::OrbitControls;", "OrbitControls"),
        ("use rweb::Document;", "Document"),
        ("use rweb::prelude::Nothing;", "Nothing"),
        ("use rweb::caps::__runtime_only::grant;", "__runtime_only"),
        (
            "use rweb::rpc::__runtime_only_set_transport;",
            "__runtime_only_set_transport",
        ),
        ("use rweb::protocol::CapabilityMask;", "protocol"),
        ("use rweb::meta::PageMeta;", "meta"),
        ("use rweb::nothing::*;", "nothing"),
    ];
    for (import, name) in attempts {
        let message = failure(&format!("{import}\n// item\n{body}"));
        assert!(
            message.contains("m.rs:1:"),
            "not at the import: {message} for {import}"
        );
        assert!(message.contains(name), "{message} for {import}");
    }
    // A path into an SDK module that names nothing there fails where it is written.
    for body in [
        "pub fn f() -> rweb::doc::Document { let _ = rweb::doc::OrbitControls::default(); rweb::doc::Document::new() }",
        "pub fn f() -> rweb::doc::Document { let _ = rweb::scene::default(); rweb::doc::Document::new() }",
    ] {
        let message = failure(body);
        assert!(message.contains("m.rs"), "{message} for {body}");
    }
}

/// An SDK item answers under its own module's path and no other: not under another SDK
/// module, not under a made-up qualifier, and not without an import.
#[test]
fn an_sdk_item_answers_only_under_its_own_path() {
    let doc = |body: &str| {
        format!(
            "pub fn f() -> rweb::doc::Document {{ let _ = {body}; rweb::doc::Document::new() }}"
        )
    };
    let attempts = [
        // Another SDK module's path.
        doc("rweb::scene::Document::new()"),
        doc("rweb::doc::Camera3d::perspective(50.0)"),
        doc("rweb::doc::OrbitControls::new()"),
        doc("rweb::ui::Document::new()"),
        doc("rweb::doc::Document::new().block(rweb::scene::DocBlock::Rule)"),
        doc("rweb::scene::Light3d::ambient(rweb::doc::Color::WHITE, 0.3)"),
        doc("rweb::doc::TableBlock::new([\"a\"]).align([rweb::scene::Alignment::Left])"),
        doc("rweb::doc::shader_canvas_3d(\"x\")"),
        doc("rweb::Document::new()"),
        // A qualifier that is not the SDK's.
        doc("other::Document::new()"),
        doc("other::doc::Document::new()"),
        doc("other::rweb::doc::Document::new()"),
        doc("rweb::scene::Light3d::ambient(other::Color::WHITE, 0.3)"),
        doc("other::rpc::call(\"m::f\", 1u64, true, ())"),
        // No import: these are not names in the module.
        doc("Document::new()"),
        doc("DocBlock::text(\"x\")"),
        doc("Camera3d::perspective(50.0)"),
        // (A capitalized path nothing names reads as a unit variant of a type of the page's
        // own; it is not the SDK's value, so no host function takes it.)
        doc("rweb::scene::Light3d::ambient(Color::WHITE, 0.3)"),
        doc("rweb::doc::Document::new().block(DocBlock::Rule)"),
        doc("rweb::doc::TableBlock::new([\"a\"]).align([Alignment::Left])"),
        doc("new()"),
        doc("text(\"x\")"),
        doc("perspective(50.0)"),
        doc("shader_canvas_3d(\"x\")"),
        doc("call(\"m::f\", 1u64, true, ())"),
        // An import from the wrong module, used under the right type name.
        format!("use other::Document;\n// item\n{}", doc("Document::new()")),
        format!("use other::doc::*;\n// item\n{}", doc("Document::new()")),
    ];
    for source in &attempts {
        let message = failure(source);
        assert!(message.contains("m.rs"), "{message} for {source}");
    }
    // The same items by their own paths.
    for body in [
        "rweb::doc::Document::new()",
        "rweb::prelude::Document::new()",
        "rweb::scene::Camera3d::perspective(50.0)",
        "rweb::scene::Color::WHITE",
        "rweb::prelude::Color::BLACK",
        "rweb::doc::DocBlock::Rule",
        "rweb::doc::Alignment::Left",
        "rweb::doc::InlineSpan::LineBreak",
        "rweb::doc::InlineSpan::strong(\"x\")",
        "rweb::scene::Light3d::ambient(rweb::scene::Color::WHITE, 0.3)",
        "rweb::doc::Document::new().block(rweb::doc::DocBlock::Rule)",
        "rweb::doc::TableBlock::new([\"a\"]).align([rweb::doc::Alignment::Left])",
        "rweb::scene::shader_canvas_3d(\"x\")",
    ] {
        document(&doc(body));
    }
}
