//! The GPUI element in a headless window. Runs with `cargo test --features gpui-test`.

#![cfg(feature = "gpui-test")]

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Context, Entity, InputEvent as _, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Render, ScrollDelta,
    ScrollEvent, Styled as _, TestAppContext, TouchPhase, Window, WindowHandle, div, point, px,
    size,
};
use rweb::scene::{Camera3d, Model3d, OrbitControls, Scene3dDesc};
use rweb_3d::glb::{GlbBuilder, cube};
use rweb_3d::gpui::{FetchFuture, ModelSource, Scene3dEvent, Scene3dOptions, Scene3dView};
use rweb_3d::quota::GpuAccount;
use rweb_3d::view::ViewStatus;

/// Serves fixed bytes and counts what was asked.
#[derive(Default)]
struct Source {
    files: HashMap<String, Vec<u8>>,
    asked: RefCell<Vec<String>>,
}

impl ModelSource for Source {
    fn fetch(&self, src: &str) -> FetchFuture {
        self.asked.borrow_mut().push(src.to_owned());
        let r = self
            .files
            .get(src)
            .cloned()
            .ok_or_else(|| format!("404 Not Found: {src}"));
        Box::pin(async move { r })
    }
}

fn cube_glb() -> Vec<u8> {
    let mut b = GlbBuilder::new();
    let (p, n, uv, i) = cube(2.0);
    let mesh = b.mesh(&p, Some(&n), Some(&uv), &i, None);
    let node = b.node(Some(mesh), [0.0; 3], 1.0, &[]);
    b.finish(&[node])
}

struct Harness {
    view: Entity<Scene3dView>,
    events: Vec<Scene3dEvent>,
}

impl Render for Harness {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.view.clone())
    }
}

const W: f32 = 400.;
const H: f32 = 300.;

fn scene() -> Scene3dDesc {
    Scene3dDesc::new(
        Camera3d::perspective(45.0)
            .eye([0.0, 0.0, 8.0])
            .orbit(OrbitControls::default()),
    )
    .model(Model3d::new("cube", "/cube.glb").pickable(true))
}

fn open(
    cx: &mut TestAppContext,
    source: Rc<Source>,
    budget: u64,
    gpu: bool,
) -> (WindowHandle<Harness>, Entity<Scene3dView>) {
    let handle = cx.open_window(size(px(W), px(H)), |_, cx| {
        let options = Scene3dOptions {
            gpu,
            ..Default::default()
        };
        let view = cx.new(|_| Scene3dView::new(GpuAccount::standalone(budget), source, options));
        cx.subscribe(&view, |h: &mut Harness, _, ev: &Scene3dEvent, _| {
            h.events.push(ev.clone())
        })
        .detach();
        Harness {
            view,
            events: Vec::new(),
        }
    });
    let view = cx.read(|cx| handle.read(cx).unwrap().view.clone());
    (handle, view)
}

fn any(handle: WindowHandle<Harness>) -> AnyWindowHandle {
    handle.into()
}

fn frame(cx: &mut TestAppContext, handle: WindowHandle<Harness>) {
    cx.run_until_parked();
    cx.update_window(any(handle), |_, window, cx| window.render_frame(cx))
        .unwrap();
}

fn source() -> Rc<Source> {
    let mut s = Source::default();
    s.files.insert("/cube.glb".into(), cube_glb());
    Rc::new(s)
}

#[gpui_kit::test]
fn the_view_lays_out_to_its_bounds_and_loads_the_scene(cx: &mut TestAppContext) {
    let src = source();
    let (handle, view) = open(cx, src.clone(), 64 << 20, false);
    view.update(cx, |v, cx| v.set_scene(&scene(), cx));
    frame(cx, handle);
    view.read_with(cx, |v, _| {
        let (w, h) = v.viewport().size();
        let s = v.viewport().scale();
        assert_eq!((w, h), ((W * s) as u32, (H * s) as u32));
        assert_eq!(v.fetches_in_flight(), 0);
        assert_eq!(
            v.viewport().store().phase("/cube.glb"),
            Some(rweb_3d::loading::Phase::Ready)
        );
        // Drawing is off in this test; the view says so instead of drawing nothing quietly.
        assert!(matches!(v.status(), ViewStatus::Error(ref m) if m.contains("turned off")));
    });
    assert_eq!(*src.asked.borrow(), ["/cube.glb"]);
}

#[gpui_kit::test]
fn dragging_orbits_the_camera(cx: &mut TestAppContext) {
    let (handle, view) = open(cx, source(), 64 << 20, false);
    view.update(cx, |v, cx| v.set_scene(&scene(), cx));
    frame(cx, handle);
    let before = view.read_with(cx, |v, _| v.viewport().orbit().unwrap().eye());
    cx.update_window(any(handle), |_, window, cx| {
        let from = point(px(W / 2.), px(H / 2.));
        window.dispatch_event(
            MouseDownEvent {
                button: MouseButton::Left,
                position: from,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        for k in 1..=5 {
            window.dispatch_event(
                MouseMoveEvent {
                    position: point(px(W / 2. + 10. * k as f32), px(H / 2.)),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Default::default(),
                }
                .to_platform_input(),
                cx,
            );
        }
        window.dispatch_event(
            MouseUpEvent {
                button: MouseButton::Left,
                position: point(px(W / 2. + 50.), px(H / 2.)),
                modifiers: Default::default(),
                click_count: 1,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    })
    .unwrap();
    let (after, angles) = view.read_with(cx, |v, _| {
        let o = v.viewport().orbit().unwrap();
        (o.eye(), o.angles())
    });
    assert_ne!(after, before);
    assert!(angles.0.abs() > 0.1, "{angles:?}");
    // Scrolling zooms.
    let d0 = view.read_with(cx, |v, _| v.viewport().orbit().unwrap().distance());
    cx.update_window(any(handle), |_, window, cx| {
        window.dispatch_event(
            ScrollEvent {
                position: point(px(W / 2.), px(H / 2.)),
                delta: ScrollDelta::Lines(point(0., 3.)),
                modifiers: Default::default(),
                touch_phase: TouchPhase::Moved,
                ..Default::default()
            }
            .to_platform_input(),
            cx,
        );
    })
    .unwrap();
    let d1 = view.read_with(cx, |v, _| v.viewport().orbit().unwrap().distance());
    assert!(d1 < d0, "{d0} -> {d1}");
}

/// An embedder that stops drawing the view while a button is held ends the drag: the release is not
/// heard, and the pointer goes on over something else.
#[gpui_kit::test]
fn a_drag_that_was_ended_turns_and_picks_nothing_more(cx: &mut TestAppContext) {
    let (handle, view) = open(cx, source(), 64 << 20, false);
    view.update(cx, |v, cx| v.set_scene(&scene(), cx));
    frame(cx, handle);
    let middle = point(px(W / 2.), px(H / 2.));
    let press = |cx: &mut TestAppContext| {
        let press = MouseDownEvent {
            button: MouseButton::Left,
            position: middle,
            click_count: 1,
            ..Default::default()
        };
        cx.update_window(any(handle), |_, window, cx| {
            window.dispatch_event(press.to_platform_input(), cx);
        })
        .unwrap();
    };
    let to = |cx: &mut TestAppContext, x: f32| {
        let moves = MouseMoveEvent {
            position: middle + point(px(x), px(0.)),
            pressed_button: Some(MouseButton::Left),
            ..Default::default()
        };
        cx.update_window(any(handle), |_, window, cx| {
            window.dispatch_event(moves.to_platform_input(), cx);
        })
        .unwrap();
        view.read_with(cx, |v, _| v.viewport().orbit().unwrap().eye())
    };
    let still = to(cx, 0.);
    press(cx);
    let turned = to(cx, 40.);
    assert_ne!(turned, still);
    view.update(cx, |v, cx| v.end_drag(cx));
    assert_eq!(to(cx, 80.), turned);
    // Ended before it was a drag, it is no click either.
    press(cx);
    view.update(cx, |v, cx| v.end_drag(cx));
    let release = MouseUpEvent {
        button: MouseButton::Left,
        position: middle,
        click_count: 1,
        ..Default::default()
    };
    cx.update_window(any(handle), |_, window, cx| {
        window.dispatch_event(release.to_platform_input(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    let events = cx.read(|cx| handle.read(cx).unwrap().events.clone());
    assert!(events.is_empty(), "{events:?}");
}

#[gpui_kit::test]
fn a_click_picks_the_model_under_the_pointer(cx: &mut TestAppContext) {
    let (handle, view) = open(cx, source(), 64 << 20, false);
    view.update(cx, |v, cx| v.set_scene(&scene(), cx));
    frame(cx, handle);
    let click = |cx: &mut TestAppContext, x: f32, y: f32| {
        cx.update_window(any(handle), |_, window, cx| {
            let at = point(px(x), px(y));
            window.dispatch_event(
                MouseDownEvent {
                    button: MouseButton::Left,
                    position: at,
                    modifiers: Default::default(),
                    click_count: 1,
                    first_mouse: false,
                }
                .to_platform_input(),
                cx,
            );
            window.dispatch_event(
                MouseUpEvent {
                    button: MouseButton::Left,
                    position: at,
                    modifiers: Default::default(),
                    click_count: 1,
                }
                .to_platform_input(),
                cx,
            );
        })
        .unwrap();
        cx.run_until_parked();
    };
    click(cx, W / 2., H / 2.);
    click(cx, 2., 2.);
    let events = cx.read(|cx| handle.read(cx).unwrap().events.clone());
    assert_eq!(events.len(), 2, "{events:?}");
    let Scene3dEvent::Picked(Some(hit)) = &events[0] else {
        panic!("{events:?}");
    };
    assert_eq!(hit.model, "cube");
    assert!(
        (hit.point[2] - 1.0).abs() < 1e-3,
        "the front face, z = 1: {hit:?}"
    );
    assert_eq!(events[1], Scene3dEvent::Picked(None));
    // The camera did not move: a click is not a drag.
    let angles = view.read_with(cx, |v, _| v.viewport().orbit().unwrap().angles());
    assert_eq!(angles.0, 0.0);
}

#[gpui_kit::test]
fn replacing_the_scene_fetches_only_new_models(cx: &mut TestAppContext) {
    let mut s = Source::default();
    s.files.insert("/cube.glb".into(), cube_glb());
    s.files.insert("/other.glb".into(), cube_glb());
    let src = Rc::new(s);
    let (handle, view) = open(cx, src.clone(), 64 << 20, false);
    view.update(cx, |v, cx| v.set_scene(&scene(), cx));
    frame(cx, handle);
    view.update(cx, |v, cx| {
        v.set_scene(
            &scene()
                .model(Model3d::new("other", "/other.glb").translation([3.0, 0.0, 0.0]))
                .model(Model3d::new("again", "/cube.glb").translation([-3.0, 0.0, 0.0])),
            cx,
        )
    });
    frame(cx, handle);
    assert_eq!(*src.asked.borrow(), ["/cube.glb", "/other.glb"]);
    view.read_with(cx, |v, _| {
        assert_eq!(v.viewport().frame_input().unwrap().draw.instance_count(), 3);
    });
}

#[gpui_kit::test]
fn a_model_over_the_quota_shows_an_error(cx: &mut TestAppContext) {
    let (handle, view) = open(cx, source(), 256, false);
    view.update(cx, |v, cx| v.set_scene(&scene(), cx));
    frame(cx, handle);
    view.read_with(cx, |v, _| match v.status() {
        ViewStatus::Error(m) => assert!(m.contains("quota exceeded"), "{m}"),
        other => panic!("{other:?}"),
    });
}

#[gpui_kit::test]
fn a_missing_model_shows_the_fetch_error(cx: &mut TestAppContext) {
    let (handle, view) = open(cx, Rc::new(Source::default()), 64 << 20, false);
    view.update(cx, |v, cx| v.set_scene(&scene(), cx));
    frame(cx, handle);
    view.read_with(cx, |v, _| match v.status() {
        ViewStatus::Error(m) => assert!(m.contains("404"), "{m}"),
        other => panic!("{other:?}"),
    });
}

#[gpui_kit::test]
fn with_a_gpu_the_view_paints_a_frame(cx: &mut TestAppContext) {
    let (handle, view) = open(cx, source(), 64 << 20, true);
    view.update(cx, |v, cx| v.set_scene(&scene(), cx));
    frame(cx, handle);
    frame(cx, handle);
    view.read_with(cx, |v, _| match v.viewport().device() {
        rweb_3d::view::DeviceState::Ready => {
            assert_eq!(v.status(), ViewStatus::Ready);
            assert!(v.image().is_some(), "a frame was painted");
        }
        other => println!("skipping: {other:?}"),
    });
    // A static scene is not drawn again.
    let image = view.read_with(cx, |v, _| v.image().map(|i| i.id));
    frame(cx, handle);
    assert_eq!(view.read_with(cx, |v, _| v.image().map(|i| i.id)), image);
}
