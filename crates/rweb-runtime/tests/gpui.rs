//! The GPUI binding in a headless window: a document page comes out as the same value as on
//! every backend, and an interactive page renders, takes a click and calls a server function
//! from a task on GPUI's executor. Runs with `cargo +stable test --features gpui-test`.

#![cfg(feature = "gpui-test")]

mod support;

use std::rc::Rc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyElement, AnyWindowHandle, AppContext as _, Bounds, Context, Entity, InputEvent as _,
    IntoElement, ParentElement as _, Point, Render, Styled as _, TestAppContext, Window,
    WindowBounds, WindowOptions, div, px, size,
};
use rweb::doc::{DocBlock, Document, InlineSpan};
use rweb::rpc::RpcError;
use rweb_3d::glb::{GlbBuilder, cube};
use rweb_3d::gpui::Scene3dOptions;
use rweb_flow::gpui::init as init_document_keys;
use rweb_flow::selection::{DocPos, SelectionRange};
use rweb_protocol::{RpcName, http};
use rweb_runtime::gpui::{GpuiBackend, TabView, TabViewEvent};
use rweb_runtime::tab::{PageOutput, View};
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits, TabHandle};
use support::*;

const DOC_PAGE: &str = "\
use rweb::prelude::*;
pub fn page() -> Document {
    Document::new()
        .title(\"Hello\")
        .block(DocBlock::heading(1, \"Hello\"))
        .block(DocBlock::paragraph([InlineSpan::text(\"from \"), InlineSpan::strong(\"GPUI\")]))
}";

const UI_PAGE: &str = "\
use rweb::prelude::*;
pub async fn bump(n: u64) -> Result<u64, RpcError> {
    ::rweb::rpc::call(\"m::bump\", 0xF000000000000001u64, true, (n,)).await
}
pub struct Count { pub n: u64, pub text: String }
pub fn page(window: &mut Window, cx: &mut App) -> Div {
    let state = window.use_keyed_state(\"count\", cx, |_, _| Count { n: 0, text: \"start\".to_string() });
    let s = state.read(cx);
    let label = format!(\"{} {}\", s.n, s.text);
    let h = state.clone();
    div()
        .id(\"root\")
        .test_support()
        .aria_label(label)
        .child(div().id(\"go\").test_support().aria_label(\"go\").child(\"Go\").on_click(move |_, _, cx| {
            let st = h.clone();
            cx.spawn(async move |cx| {
                let r = bump(1).await;
                st.update(cx, |v, cx| {
                    match r {
                        Ok(n) => v.n = n,
                        Err(e) => v.text = format!(\"{:?}\", e),
                    }
                    cx.notify();
                });
            }).detach();
        }))
}";

/// Shows one tab's page; documents are kept for the test to read.
struct Harness {
    tab: TabHandle<GpuiBackend>,
    documents: Vec<Document>,
    errors: Vec<String>,
}

impl Render for Harness {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view: View<AnyElement> = self.tab.borrow_mut().render(Some(window), cx);
        match view {
            View::Page {
                output: PageOutput::Element(el),
                banner: None,
                ..
            } => div().size_full().child(el),
            View::Page {
                output: PageOutput::Document(d),
                banner: None,
                ..
            } => {
                self.documents.push(d);
                div()
            }
            View::Page {
                banner: Some(e), ..
            }
            | View::Error(e) => {
                self.errors.push(e.to_string());
                div()
            }
            View::Page { .. } | View::Blank => {
                self.errors.push("nothing to show".to_owned());
                div()
            }
        }
    }
}

fn open(
    cx: &mut TestAppContext,
    server: &Server,
    path: &str,
) -> (AnyWindowHandle, Entity<Harness>) {
    cx.executor().allow_parking();
    let server = server.clone();
    let path = path.to_owned();
    cx.update(move |cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: Point::default(),
                size: size(px(600.), px(400.)),
            })),
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, move |window, cx| {
            let rt = Runtime::new(
                Rc::new(server),
                Rc::new(DefaultEmbedder),
                RuntimeLimits::DEFAULT,
            );
            let tab = rt.open_gpui_tab(ORIGIN, window, cx).unwrap();
            run(tab.navigate(&path));
            cx.new(|_| Harness {
                tab,
                documents: Vec::new(),
                errors: Vec::new(),
            })
        })
        .expect("the window opens")
    })
}

#[gpui_kit::test]
fn a_document_page_is_the_sdk_value(cx: &mut TestAppContext) {
    let server = Server::default();
    server.answer(
        "/doc",
        Answer::frames(
            &PageSpec::page("/doc", ("m", "page"), &[("m", DOC_PAGE)])
                .props(vec![])
                .encode()
                .all(),
        ),
    );
    let (window, harness) = open(cx, &server, "/doc");
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .unwrap();
    let (docs, errors) = harness.read_with(cx, |h, _| (h.documents.clone(), h.errors.clone()));
    assert!(errors.is_empty(), "{errors:?}");
    let expected = Document::new()
        .title("Hello")
        .block(DocBlock::heading(1, "Hello"))
        .block(DocBlock::paragraph([
            InlineSpan::text("from "),
            InlineSpan::strong("GPUI"),
        ]));
    assert_eq!(docs.last(), Some(&expected));
}

#[gpui_kit::test]
fn an_interactive_page_calls_a_server_function_from_a_click(cx: &mut TestAppContext) {
    let server = Server::default();
    server.answer(
        "/ui",
        Answer::frames(
            &PageSpec::page("/ui", ("m", "page"), &[("m", UI_PAGE)])
                .props(vec![])
                .encode()
                .all(),
        ),
    );
    server.answer(
        &RpcName::parse("m::bump").unwrap().rpc_path(),
        Answer::full(
            200,
            http::MEDIA_RPC,
            &postcard::to_allocvec(&Ok::<u64, RpcError>(41)).unwrap(),
        ),
    );
    let (window, harness) = open(cx, &server, "/ui");
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .unwrap();
    let errors = harness.read_with(cx, |h, _| h.errors.clone());
    assert!(errors.is_empty(), "{errors:?}");
    cx.update_window(window, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("root").label(), Some("0 start"));
        window.click("go", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let label = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.find("root").label().map(str::to_owned)
        })
        .unwrap();
    assert_eq!(label.as_deref(), Some("41 start"));
    assert_eq!(
        server.requests_to(&RpcName::parse("m::bump").unwrap().rpc_path()),
        1
    );
    let errors = harness.read_with(cx, |h, _| h.errors.clone());
    assert!(errors.is_empty(), "{errors:?}");
}

const LINK_PAGE: &str = "\
use rweb::prelude::*;
pub fn page() -> Document {
    let mut doc = Document::new().title(\"Long\");
    let mut i = 0;
    while i < 40 {
        doc = doc.block(DocBlock::paragraph([
            InlineSpan::text(\"Paragraph about an order and its card. \"),
            InlineSpan::link(\"/orders/7\", \"Order seven\"),
        ]));
        i += 1;
    }
    doc
}";

/// Holds a `TabView` and the events it emitted.
struct ViewHarness {
    view: Entity<TabView>,
    events: Vec<TabViewEvent>,
}

impl Render for ViewHarness {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.view.clone())
    }
}

#[gpui_kit::test]
fn a_document_page_is_shown_by_the_document_view(cx: &mut TestAppContext) {
    let server = Server::default();
    server.answer(
        "/long",
        Answer::frames(
            &PageSpec::page("/long", ("m", "page"), &[("m", LINK_PAGE)])
                .props(vec![])
                .encode()
                .all(),
        ),
    );
    cx.executor().allow_parking();
    cx.update(init_document_keys);
    let srv = server.clone();
    let handle = cx.open_window(size(px(600.), px(400.)), move |window, cx| {
        let rt = Runtime::new(
            Rc::new(srv),
            Rc::new(DefaultEmbedder),
            RuntimeLimits::DEFAULT,
        );
        let tab = rt.open_gpui_tab(ORIGIN, window, cx).unwrap();
        run(tab.navigate("/long"));
        let view = cx.new(|cx| TabView::new(tab, window, cx));
        cx.subscribe(&view, |h: &mut ViewHarness, _, ev, _| {
            h.events.push(ev.clone())
        })
        .detach();
        ViewHarness {
            view,
            events: Vec::new(),
        }
    });
    let window: AnyWindowHandle = handle.into();
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .unwrap();
    let flow = cx.read(|cx| {
        handle
            .read(cx)
            .unwrap()
            .view
            .read(cx)
            .document_view()
            .clone()
    });
    let (blocks, laid, at) = flow.update(cx, |f, _| {
        let f = f.flow_mut();
        let r = f.range_rects(SelectionRange::new(DocPos::new(0, 41), DocPos::new(0, 45)))[0];
        let x = r.x + f.column_x() + r.w / 2;
        let y = r.y + r.h / 2 - f.scroll_offset();
        (
            f.block_count(),
            f.stats().blocks_laid_out,
            Point::new(px(x.to_px()), px(y.to_px())),
        )
    });
    assert_eq!(blocks, 40);
    // Only what is on screen (and the overscan) is laid out.
    assert!(laid > 0 && laid < 40, "{laid}");
    // Rendering again does not lay anything out again.
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .unwrap();
    assert_eq!(
        flow.read_with(cx, |f, _| f.flow().stats().blocks_laid_out),
        laid
    );
    // A link click reaches the embedder; the tab does not navigate.
    cx.update_window(window, |_, window, cx| {
        for ev in [
            gpui_kit::MouseDownEvent {
                button: gpui_kit::MouseButton::Left,
                position: at,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            gpui_kit::MouseUpEvent {
                button: gpui_kit::MouseButton::Left,
                position: at,
                modifiers: Default::default(),
                click_count: 1,
            }
            .to_platform_input(),
        ] {
            window.dispatch_event(ev, cx);
            window.render_frame(cx);
        }
    })
    .unwrap();
    let events = cx.read(|cx| handle.read(cx).unwrap().events.clone());
    assert_eq!(
        events,
        [TabViewEvent::LinkClicked {
            href: "/orders/7".into()
        }]
    );
    assert_eq!(server.requests_to("/orders/7"), 0);
}

const SCENE_PAGE: &str = "\
use rweb::prelude::*;
// item
pub fn scene() -> Scene3dDesc {
    let camera = Camera3d::perspective(45.0).eye([0.0, 0.0, 6.0]).orbit(OrbitControls::new());
    Scene3dDesc::new(camera)
        .light(Light3d::ambient(Color::WHITE, 1.0))
        .model(Model3d::new(\"box\", \"/models/box.glb\").pickable(true))
}
// item
pub fn text() -> Document {
    Document::new().title(\"Text\")
}";

#[gpui_kit::test]
fn a_scene_page_is_shown_by_the_scene_view_and_releases_its_gpu_memory(cx: &mut TestAppContext) {
    let mut b = GlbBuilder::new();
    let (p, n, uv, i) = cube(2.0);
    let mesh = b.mesh(&p, Some(&n), Some(&uv), &i, None);
    let node = b.node(Some(mesh), [0.0; 3], 1.0, &[]);
    let glb = b.finish(&[node]);
    let server = Server::default();
    for (path, function) in [("/scene", "scene"), ("/text", "text")] {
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
    server.answer(
        "/models/box.glb",
        Answer::full(200, "model/gltf-binary", &glb),
    );
    cx.executor().allow_parking();
    cx.update(init_document_keys);
    let srv = server.clone();
    let handle = cx.open_window(size(px(600.), px(400.)), move |window, cx| {
        let rt = Runtime::new(
            Rc::new(srv),
            Rc::new(DefaultEmbedder),
            RuntimeLimits::DEFAULT,
        );
        let tab = rt.open_gpui_tab(ORIGIN, window, cx).unwrap();
        run(tab.navigate("/scene"));
        let options = Scene3dOptions {
            gpu: false,
            ..Default::default()
        };
        let view = cx.new(|cx| TabView::new(tab, window, cx).with_scene_options(options));
        cx.subscribe(&view, |h: &mut ViewHarness, _, ev, _| {
            h.events.push(ev.clone())
        })
        .detach();
        ViewHarness {
            view,
            events: Vec::new(),
        }
    });
    let window: AnyWindowHandle = handle.into();
    let frame = |cx: &mut TestAppContext| {
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| window.render_frame(cx))
            .unwrap();
        cx.run_until_parked();
    };
    frame(cx);
    frame(cx);
    let view = cx.read(|cx| handle.read(cx).unwrap().view.clone());
    let scene = view
        .read_with(cx, |v, _| v.scene_view().cloned())
        .expect("a scene view");
    scene.read_with(cx, |s, _| {
        assert_eq!(
            s.viewport().store().phase("/models/box.glb"),
            Some(rweb_3d::loading::Phase::Ready),
            "{:?}",
            s.status()
        );
    });
    assert_eq!(server.requests_to("/models/box.glb"), 1);
    let tab = view.read_with(cx, |v, _| v.tab().clone());
    let gpu = tab.borrow().memory().gpu;
    assert!(gpu > 0, "the model is charged to the tab");

    // A click on the box reaches the embedder as a pick.
    cx.update_window(window, |_, window, cx| {
        let at = Point::new(px(300.), px(200.));
        for ev in [
            gpui_kit::MouseDownEvent {
                button: gpui_kit::MouseButton::Left,
                position: at,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            gpui_kit::MouseUpEvent {
                button: gpui_kit::MouseButton::Left,
                position: at,
                modifiers: Default::default(),
                click_count: 1,
            }
            .to_platform_input(),
        ] {
            window.dispatch_event(ev, cx);
        }
    })
    .unwrap();
    let events = cx.read(|cx| handle.read(cx).unwrap().events.clone());
    assert_eq!(
        events,
        [TabViewEvent::ScenePicked {
            model: Some("box".into())
        }]
    );

    // Navigating to a document drops the scene view and its GPU memory.
    run(tab.navigate("/text"));
    drop(scene);
    frame(cx);
    assert!(view.read_with(cx, |v, _| v.scene_view().is_none()));
    assert_eq!(tab.borrow().memory().gpu, 0);
}

/// Renders `source` (module `m`, function `page`) in a fresh window, runs what it spawned,
/// renders again, and returns every failure the tab reported: the render's and those of
/// handlers and tasks GPUI ran.
fn failures_of(cx: &mut TestAppContext, source: &str) -> Vec<String> {
    run_page(cx, source, false, false).0
}

/// [`shown`], with a click on the element `go` between the two renders.
fn shown_after_click(cx: &mut TestAppContext, source: &str) -> (Vec<String>, Option<String>) {
    run_page(cx, source, true, true)
}

/// [`failures_of`], and the label of the element `root` at the last render.
fn shown(cx: &mut TestAppContext, source: &str) -> (Vec<String>, Option<String>) {
    run_page(cx, source, true, false)
}

fn run_page(
    cx: &mut TestAppContext,
    source: &str,
    read_root: bool,
    click: bool,
) -> (Vec<String>, Option<String>) {
    let server = Server::default();
    server.answer(
        "/t",
        Answer::frames(
            &PageSpec::page("/t", ("m", "page"), &[("m", source)])
                .props(vec![])
                .encode()
                .all(),
        ),
    );
    let (window, harness) = open(cx, &server, "/t");
    cx.update_window(window, |_, window, cx| window.render_frame(cx))
        .unwrap();
    cx.run_until_parked();
    if click {
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("go", cx);
        })
        .unwrap();
        cx.run_until_parked();
    }
    let label = cx
        .update_window(window, |_, window, cx| {
            window.render_frame(cx);
            if read_root {
                window.find("root").label().map(str::to_owned)
            } else {
                None
            }
        })
        .unwrap();
    let failures = harness.update(cx, |h, _| {
        let mut out = std::mem::take(&mut h.errors);
        out.extend(
            h.tab
                .borrow_mut()
                .take_page_errors()
                .iter()
                .map(ToString::to_string),
        );
        out
    });
    (failures, label)
}

/// The bridge GPUI's backend is generated from answers `cx.background_executor()` (and its
/// host timers) and more; the tab's engines let page code reach only the allowed context
/// methods, from a render, a task's async context and a state update alike.
#[gpui_kit::test]
fn ambient_context_methods_are_unreachable_on_the_gpui_bridge(cx: &mut TestAppContext) {
    let page = |body: &str| {
        format!("pub fn page(window: &mut Window, cx: &mut App) -> Div {{ {body}; div() }}")
    };
    let attempts = [
        page("let _ = cx.background_executor()"),
        page("let _ = cx.background_executor().timer(Duration::from_millis(1))"),
        page("let _ = cx.foreground_executor()"),
        page("let c = cx; let _ = c.background_executor()"),
        page("let _ = App::background_executor(cx)"),
        page("cx.stop_propagation()"),
        page("cx.open_url(\"https://example.com\")"),
        page("let _ = cx.read_from_clipboard()"),
        page("cx.quit()"),
        page("window.spawn(cx, async move |cx| { }).detach()"),
        page("window.open_url(\"https://example.com\")"),
        page(
            "cx.spawn(async move |cx| { cx.background_executor().timer(Duration::from_millis(1)).await; }).detach()",
        ),
        "pub struct S { pub n: u64 }\n\
         pub fn page(window: &mut Window, cx: &mut App) -> Div {\n\
             let st = window.use_keyed_state(\"s\", cx, |_, _| S { n: 0 });\n\
             cx.spawn(async move |cx| { st.update(cx, |v, cx| { let _ = cx.background_executor(); }); }).detach();\n\
             div()\n\
         }"
        .to_owned(),
    ];
    for source in &attempts {
        let failures = failures_of(cx, source);
        // A path call is not a context method: nothing answers it (the bridge answers
        // methods called on the context only).
        let refusal = if source.contains("App::background_executor") {
            "unknown function `App::background_executor`"
        } else {
            "is not allowed"
        };
        assert!(
            failures
                .iter()
                .any(|f| f.contains("m.rs") && f.contains(refusal)),
            "{source}: {failures:?}"
        );
    }
    // The allowed ones still work: keyed state, a spawned task, an update and a notify.
    let allowed = "pub struct S { pub n: u64 }\n\
        pub fn page(window: &mut Window, cx: &mut App) -> Div {\n\
            let st = window.use_keyed_state(\"s\", cx, |_, _| S { n: 0 });\n\
            let n = st.read(cx).n;\n\
            if n == 0 { cx.spawn(async move |cx| { st.update(cx, |v, cx| { v.n = 1; cx.notify(); }); }).detach(); }\n\
            div().id(\"root\").test_support().aria_label(format!(\"{}\", n))\n\
        }";
    assert_eq!(failures_of(cx, allowed), Vec::<String>::new());
}

/// The bridge GPUI's backend is generated from answers far more than the sandbox profile:
/// every style, hover and active styles, mouse, key and scroll handlers, roles, lengths,
/// durations, and (with the kit's extensions, in these test builds) the kit's widgets. The
/// tab's engines let page code reach the profile and nothing else, here as on the tree
/// backend.
#[gpui_kit::test]
fn page_code_reaches_only_the_profile_on_the_gpui_bridge(cx: &mut TestAppContext) {
    let page = |body: &str| {
        format!(
            "use rweb::prelude::*;\n\
             pub fn page(window: &mut Window, cx: &mut App) -> Div {{ {body}; div() }}"
        )
    };
    let attempts = [
        // Element methods outside the profile.
        "let _ = div().occlude()",
        "let _ = div().hover(|s| s)",
        "let _ = div().id(\"a\").active(|s| s)",
        "let _ = div().on_mouse_down(MouseButton::Left, |_, _, _| {})",
        "let _ = div().on_mouse_up(MouseButton::Left, |_, _, _| {})",
        "let _ = div().capture_any_mouse_down(|_, _, _| {})",
        "let _ = div().on_key_down(|_, _, _| {})",
        "let _ = div().id(\"a\").on_hover(|_, _, _| {})",
        "let _ = div().id(\"a\").overflow_y_scroll()",
        "let _ = div().id(\"a\").aria_selected(true)",
        "let _ = div().id(\"a\").role(Role::Button)",
        // Styles outside the profile.
        "let _ = div().absolute()",
        "let _ = div().opacity(0.5)",
        "let _ = div().text_2xl()",
        "let _ = div().overflow_hidden()",
        "let _ = div().w(px(10.0))",
        "let _ = div().font_weight(FontWeight::BOLD)",
        // In a chain of allowed styles, where the engine may fold them into one batch.
        "let _ = div().flex().flex_col().absolute().gap_2().p_2()",
        // The bridge's own functions and values.
        "let _ = px(1.0)",
        "let _ = rems(1.0)",
        "let _ = relative(0.5)",
        "let _ = Duration::from_secs(1)",
        "let _ = Duration::from_millis(1)",
        "let _ = SharedString::from(\"x\")",
        "let _ = ElementId::from(\"x\")",
        // The kit's widgets and wrappers.
        "let _ = Button::new(\"b\")",
        "let _ = Badge::new()",
        "let _ = Label::new(\"l\")",
        "let _ = div().id(\"a\").tooltip(|_, _| div())",
        // Other ways to the same items: inside the engine's own combinators, as path calls,
        // under a qualifier, through a function value, and in a pattern.
        "let _ = div().when(true, |d| d.occlude())",
        "let _ = div().map(|d| d.absolute())",
        "let _ = div().when_some(Some(1), |d, _| d.opacity(0.5))",
        "let _ = Div::occlude(div())",
        "let _ = Styled::absolute(div())",
        "let _ = gpui::px(1.0)",
        "let _ = ui::px(1.0)",
        "let _ = rweb::ui::px(1.0)",
        "let f = px; let _ = f(1.0)",
        "let _ = [1.0].iter().map(|n| px(*n)).collect::<Vec<_>>()",
        // From a task.
        "cx.spawn(async move |cx| { let _ = px(1.0); }).detach()",
    ];
    let mut reached = Vec::new();
    for body in attempts {
        let failures = failures_of(cx, &page(body));
        if !failures.iter().any(|f| f.contains("m.rs")) {
            reached.push(body);
        }
    }
    assert!(
        reached.is_empty(),
        "outside the profile, yet answered: {reached:#?}"
    );

    // From a click handler, when it runs.
    let in_handler = |body: &str| {
        format!(
            "use rweb::prelude::*;\n\
             pub fn page(window: &mut Window, cx: &mut App) -> Div {{\n\
                 div().id(\"root\").test_support().aria_label(\"r\").child(\n\
                     div().id(\"go\").test_support().aria_label(\"go\").child(\"Go\").on_click(|_, _, _| {{ {body}; }}))\n\
             }}"
        )
    };
    for body in [
        "let _ = div().occlude()",
        "let _ = px(1.0)",
        "let _ = Button::new(\"b\")",
    ] {
        let (failures, _) = shown_after_click(cx, &in_handler(body));
        assert!(
            failures.iter().any(|f| f.contains("m.rs")),
            "{body}: {failures:?}"
        );
    }

    // The bridge's values: a path to one names nothing, so it reads as any unknown
    // capitalized path does (a plain variant), not as the bridge's value.
    let mut value = |path: &str| {
        let page = format!(
            "use rweb::prelude::*;\n\
             pub fn page(window: &mut Window, cx: &mut App) -> Div {{\n\
                 div().id(\"root\").test_support().aria_label(format!(\"{{:?}}\", {path}))\n\
             }}"
        );
        let (failures, label) = shown(cx, &page);
        assert_eq!(failures, Vec::<String>::new(), "{path}");
        label.unwrap_or_default()
    };
    for (ty, member) in [
        ("FontWeight", "BOLD"),
        ("MouseButton", "Left"),
        ("Role", "Button"),
    ] {
        let unknown = value(&format!("Nowhere::{member}"));
        assert_eq!(
            value(&format!("{ty}::{member}")),
            unknown.replace("Nowhere", ty),
            "{ty}::{member}"
        );
    }

    // The profile itself: the constructors, the listed element methods and styles, keyed
    // state, and a click handler.
    let allowed = "use rweb::prelude::*;\n\
        pub struct S { pub n: u64 }\n\
        pub fn page(window: &mut Window, cx: &mut App) -> Div {\n\
            let st = window.use_keyed_state(\"s\", cx, |_, _| S { n: 0 });\n\
            let n = st.read(cx).n;\n\
            let st2 = st.clone();\n\
            v_flex().id(\"root\").test_support().aria_label(format!(\"{}\", n))\n\
                .p_1().p_2().p_4().px_2().py_1().gap_1().gap_2().gap_4()\n\
                .flex().flex_col().flex_row().flex_1().size_full().w_full().h_full()\n\
                .items_center().justify_between().justify_center()\n\
                .text_sm().text_lg().text_xl().font_bold().border_1().rounded_md().cursor_pointer()\n\
                .child(h_flex().child(\"text\"))\n\
                .children([div().child(\"a\"), div().child(\"b\")])\n\
                .child(div().id(\"go\").test_support().aria_label(\"go\").child(\"Go\")\n\
                    .on_click(move |_, _, cx| { st2.update(cx, |v, cx| { v.n += 1; cx.notify(); }); }))\n\
        }";
    assert_eq!(shown(cx, allowed), (Vec::new(), Some("0".to_owned())));
    assert_eq!(
        shown_after_click(cx, allowed),
        (Vec::new(), Some("1".to_owned()))
    );
}

/// GPUI runs a page's tasks on its own executor; the bounds on them are the engine's, so they
/// hold there too: a page that spawns tasks without end is stopped with a diagnostic in its
/// file, and the tab keeps rendering it.
#[gpui_kit::test]
fn tasks_spawned_without_bound_are_stopped_on_gpui(cx: &mut TestAppContext) {
    let page = |spawn: &str| {
        format!(
            "pub struct S {{ pub n: u64 }}\n\
             pub fn again(cx: &mut App) {{ cx.spawn(async move |cx| {{ again(cx); }}).detach(); }}\n\
             pub fn page(window: &mut Window, cx: &mut App) -> Div {{\n\
                 let st = window.use_keyed_state(\"s\", cx, |_, _| S {{ n: 0 }});\n\
                 let n = st.read(cx).n;\n\
                 if n == 0 {{\n\
                     cx.spawn(async move |cx| {{ st.update(cx, |v, cx| {{ v.n = 1; cx.notify(); }}); {spawn} }}).detach();\n\
                 }}\n\
                 div().id(\"root\").test_support().aria_label(format!(\"n={{}}\", n))\n\
             }}"
        )
    };
    // Each task spawns the next without waiting: the chain is cut at its bound.
    // (The window renders twice before its tasks run, so the page starts two chains.)
    let (failures, label) = shown(cx, &page("again(cx);"));
    assert!(!failures.is_empty());
    assert!(
        failures
            .iter()
            .all(|f| f.contains("m.rs:2:") && f.contains("task chain (10000 tasks")),
        "{failures:?}"
    );
    assert_eq!(label.as_deref(), Some("n=1"));

    // A task spawns many at once: the spawn past the live bound fails.
    let (failures, label) = shown(
        cx,
        &page("for _ in 0..1000 { cx.spawn(async move |cx| { }).detach(); }"),
    );
    assert!(!failures.is_empty());
    assert!(
        failures
            .iter()
            .all(|f| f.contains("m.rs:7:") && f.contains("at most 64 spawned tasks")),
        "{failures:?}"
    );
    assert_eq!(label.as_deref(), Some("n=1"));
}
