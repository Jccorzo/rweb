//! The 3D view as a GPUI element (feature `gpui`).
//!
//! [`Scene3dView`] is an entity holding a [`Viewport`] and, once a device is ready, a
//! [`Renderer`] with a [`ReadbackSurface`]. It shows a page's [`Scene3dDesc`]:
//!
//! - models are fetched by the embedder through [`ModelSource`] (the view never fetches by
//!   itself; it asks for bytes by the scene's source string), each result delivered under its
//!   generation so a late answer for a model that was replaced is dropped;
//! - the mouse and track pad orbit the camera (left drag rotates, right drag or shift-drag
//!   pans, scroll and pinch zoom); a click that did not drag picks, and the view emits
//!   [`Scene3dEvent::Picked`];
//! - frames are drawn only when something changed (the scene, a model, the camera, the size,
//!   a shader that reads the time) and painted as an image; while the camera glides or a
//!   shader animates, the view asks for the next animation frame, with the elapsed time from
//!   GPUI's clock.
//!
//! Status (loading, quota refusals, model and shader errors, no GPU) is drawn over the view
//! and is [`Scene3dView::status`].

use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{
    App, Bounds, Context, DispatchPhase, Element, ElementId, EventEmitter, GlobalElementId, Hitbox,
    HitboxBehavior, InspectorElementId, IntoElement, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, PinchEvent, Pixels, Point, Render,
    RenderImage, ScrollEvent, Style, Styled as _, Window, div, px,
};
use rweb::scene::Scene3dDesc;

use crate::camera::{DragKind, OrbitInput};
use crate::draw::PickHit;
use crate::gpu::{GpuContext, ReadbackSurface, RenderError, Renderer, wgpu};
use crate::loader::{GltfLimits, ImageHead, LoadError};
use crate::loading::{FetchRequest, Generation};
use crate::quota::GpuAccount;
use crate::view::{DeviceState, ViewStatus, Viewport};
use crate::wgsl_guard::ShaderPolicy;

/// What a fetch resolves to: the model's bytes, or why there are none.
pub type FetchFuture = Pin<Box<dyn Future<Output = Result<Vec<u8>, String>>>>;

/// Where model bytes come from: the embedder (which knows the page's origin, its fetcher
/// and its limits). `src` is the scene's string as the page wrote it.
pub trait ModelSource {
    /// Starts fetching `src`.
    fn fetch(&self, src: &str) -> FetchFuture;
}

/// Pixels as a window paints them: `width` × `height`, blue, green, red, alpha.
fn painted(width: u32, height: u32, bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    let buf = image::RgbaImage::from_raw(width, height, bgra)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(buf)])))
}

/// Decodes the image `bytes`, whose head is `head`, for a window to paint: the pictures of a
/// page are read by the same bounded decoder as a model's textures. It holds nothing of the
/// window, so it may run on another thread; the caller has charged [`ImageHead::alloc`].
pub fn decode_for_window(head: &ImageHead, bytes: &[u8]) -> Result<Arc<RenderImage>, LoadError> {
    let mut pixels = head.decode(bytes)?;
    for [r, _, b, _] in pixels.as_chunks_mut::<4>().0 {
        std::mem::swap(r, b);
    }
    painted(head.width, head.height, pixels)
        .ok_or_else(|| LoadError::Malformed("an image without all its pixels".into()))
}

/// Options for a [`Scene3dView`].
#[derive(Clone, Copy, Debug)]
pub struct Scene3dOptions {
    /// Whether to ask for a GPU device (off: models load, the camera orbits and picks work,
    /// nothing is drawn).
    pub gpu: bool,
    /// glTF limits.
    pub limits: GltfLimits,
    /// Shader policy.
    pub policy: ShaderPolicy,
}

impl Default for Scene3dOptions {
    fn default() -> Self {
        Self {
            gpu: true,
            limits: GltfLimits::DEFAULT,
            policy: ShaderPolicy::DEFAULT,
        }
    }
}

/// What the view tells its parent.
#[derive(Clone, Debug, PartialEq)]
pub enum Scene3dEvent {
    /// A click picked this model (or nothing).
    Picked(Option<PickHit>),
}

/// A pointer gesture in progress.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Gesture {
    Idle,
    /// Pressed at `start` (window coordinates); `dragged` once it moved past the click slop.
    Pressed {
        start: Point<Pixels>,
        last: Point<Pixels>,
        kind: DragKind,
        dragged: bool,
    },
}

/// How far the pointer may move and still click, in logical pixels.
const CLICK_SLOP: f32 = 3.0;

/// The 3D view entity. See the module documentation.
pub struct Scene3dView {
    viewport: Viewport,
    source: Rc<dyn ModelSource>,
    options: Scene3dOptions,
    account: GpuAccount,
    /// Some exactly when the viewport's device is [`DeviceState::Ready`].
    gpu: Option<(Renderer, ReadbackSurface)>,
    /// The device request in flight; a context arriving for an older one is dropped.
    device_request: u64,
    image: Option<Arc<RenderImage>>,
    retired: Vec<Arc<RenderImage>>,
    last_frame: Option<web_time::Instant>,
    gesture: Gesture,
    fetches: Vec<(String, Generation)>,
}

impl EventEmitter<Scene3dEvent> for Scene3dView {}

impl Scene3dView {
    /// A view charging `account`, fetching through `source`.
    pub fn new(account: GpuAccount, source: Rc<dyn ModelSource>, options: Scene3dOptions) -> Self {
        let mut viewport = Viewport::new(account.clone(), options.limits, options.policy);
        if !options.gpu {
            viewport.device_unavailable("3D drawing is turned off");
        }
        Self {
            viewport,
            source,
            options,
            account,
            gpu: None,
            device_request: 0,
            image: None,
            retired: Vec::new(),
            last_frame: None,
            gesture: Gesture::Idle,
            fetches: Vec::new(),
        }
    }

    /// The view's state.
    pub fn viewport(&self) -> &Viewport {
        &self.viewport
    }

    /// What the view shows.
    pub fn status(&self) -> ViewStatus {
        self.viewport.status()
    }

    /// The image painted last (the last frame drawn).
    pub fn image(&self) -> Option<&Arc<RenderImage>> {
        self.image.as_ref()
    }

    /// Fetches started and not yet delivered.
    pub fn fetches_in_flight(&self) -> usize {
        self.fetches.len()
    }

    /// Shows `desc`: models it names for the first time are fetched, the others are kept.
    pub fn set_scene(&mut self, desc: &Scene3dDesc, cx: &mut Context<Self>) {
        let before = self.viewport.version();
        let fetches = self.viewport.set_scene(desc);
        let changed = self.viewport.version() != before || !fetches.is_empty();
        self.start_fetches(fetches, cx);
        if changed {
            cx.notify();
        }
    }

    fn start_fetches(&mut self, fetches: Vec<FetchRequest>, cx: &mut Context<Self>) {
        for FetchRequest { src, generation } in fetches {
            let future = self.source.fetch(&src);
            self.fetches.push((src.clone(), generation));
            cx.spawn(async move |this, cx| {
                let result = future.await;
                let _ = this.update(cx, |view, cx| {
                    view.fetches
                        .retain(|(s, g)| !(s == &src && *g == generation));
                    view.viewport.deliver(&src, generation, result);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// Applies orbit input (also what the mouse handlers call).
    pub fn orbit(&mut self, input: OrbitInput, cx: &mut Context<Self>) {
        if self.viewport.orbit_input(input) {
            cx.notify();
        }
    }

    /// Ends what the pointer is doing, as if its button had been released where no release counts:
    /// the camera is turned no further, and nothing is picked. For an embedder that stops drawing the
    /// view while a button is held: the release is heard only while the view is drawn.
    pub fn end_drag(&mut self, cx: &mut Context<Self>) {
        let gesture = std::mem::replace(&mut self.gesture, Gesture::Idle);
        if let Gesture::Pressed { dragged: true, .. } = gesture {
            self.orbit(OrbitInput::DragEnd, cx);
        }
    }

    /// Picks at `(x, y)` in logical pixels from the view's top left, and emits the result.
    pub fn pick_at(&mut self, x: f32, y: f32, cx: &mut Context<Self>) -> Option<PickHit> {
        let s = self.viewport.scale();
        let hit = self.viewport.pick(x * s, y * s);
        cx.emit(Scene3dEvent::Picked(hit.clone()));
        hit
    }

    /// The transition into a device state, keeping `gpu` and the viewport's device together.
    fn device_arrived(
        &mut self,
        request: u64,
        ctx: Result<GpuContext, String>,
        cx: &mut Context<Self>,
    ) {
        if request != self.device_request || self.viewport.device() != &DeviceState::NotStarted {
            return;
        }
        let renderer = ctx.and_then(|ctx| {
            Renderer::new(
                ctx,
                self.account.clone(),
                wgpu::TextureFormat::Rgba8UnormSrgb,
            )
            .map_err(|e| e.to_string())
        });
        match renderer {
            Ok(r) => {
                self.gpu = Some((r, ReadbackSurface::new()));
                self.viewport.device_ready();
            }
            Err(reason) => {
                self.gpu = None;
                self.viewport.device_unavailable(reason);
            }
        }
        cx.notify();
    }

    fn device_failed(&mut self, reason: String, cx: &mut Context<Self>) {
        self.gpu = None;
        let fetches = self.viewport.device_lost(reason);
        self.start_fetches(fetches, cx);
        // One new attempt; a device that fails again is reported as lost.
        self.viewport.retry_device();
    }

    fn ensure_device(&mut self, cx: &mut Context<Self>) {
        if !self.options.gpu || self.viewport.device() != &DeviceState::NotStarted {
            return;
        }
        self.device_request += 1;
        let request = self.device_request;
        cx.spawn(async move |this, cx| {
            let ctx = GpuContext::request().await;
            let _ = this.update(cx, |view, cx| view.device_arrived(request, ctx, cx));
        })
        .detach();
    }

    /// One frame's work before painting: size, time, images, drawing.
    fn tick(
        &mut self,
        size: (u32, u32),
        scale: f32,
        now: web_time::Instant,
        cx: &mut Context<Self>,
    ) -> bool {
        self.viewport.resize(size.0, size.1, scale);
        let dt = self
            .last_frame
            .map_or(0.0, |t| now.saturating_duration_since(t).as_secs_f32());
        self.viewport.advance(dt);
        self.last_frame = Some(now);
        self.viewport.pump();
        if self.viewport.device() == &DeviceState::NotStarted {
            self.ensure_device(cx);
        }
        if self.viewport.needs_frame()
            && let Some(frame) = self.viewport.frame_input()
            && let Some((renderer, surface)) = &mut self.gpu
        {
            match renderer.render(&frame, self.viewport.store_mut(), surface) {
                Ok(()) => {
                    self.viewport.presented(frame.version);
                    let (w, h) = surface.size();
                    if let Some(img) = painted(w, h, surface.pixels().to_vec())
                        && let Some(old) = self.image.replace(img)
                    {
                        self.retired.push(old);
                    }
                }
                Err(RenderError::Quota(e)) => self.viewport.targets_refused(size.0, size.1, e),
                Err(RenderError::Device(reason)) => self.device_failed(reason, cx),
                Err(RenderError::Surface(reason)) => self.device_failed(reason, cx),
            }
        }
        let animating = self.viewport.is_animating();
        if !animating {
            self.last_frame = None;
        }
        animating
    }

    fn mouse_down(&mut self, pos: Point<Pixels>, button: MouseButton, shift: bool) {
        let kind = match button {
            MouseButton::Left if !shift => DragKind::Rotate,
            MouseButton::Left | MouseButton::Right | MouseButton::Middle => DragKind::Pan,
            _ => return,
        };
        self.gesture = Gesture::Pressed {
            start: pos,
            last: pos,
            kind,
            dragged: false,
        };
    }

    fn mouse_move(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let Gesture::Pressed {
            start,
            last,
            kind,
            dragged,
        } = self.gesture
        else {
            return;
        };
        let far = f32::from(pos.x - start.x).hypot(f32::from(pos.y - start.y)) > CLICK_SLOP;
        if !dragged && far {
            self.orbit(OrbitInput::DragStart(kind), cx);
        }
        let dragged = dragged || far;
        if dragged {
            self.orbit(
                OrbitInput::DragMove {
                    dx: f32::from(pos.x - last.x),
                    dy: f32::from(pos.y - last.y),
                },
                cx,
            );
        }
        self.gesture = Gesture::Pressed {
            start,
            last: pos,
            kind,
            dragged,
        };
    }

    fn mouse_up(&mut self, local: Point<Pixels>, cx: &mut Context<Self>) {
        let gesture = std::mem::replace(&mut self.gesture, Gesture::Idle);
        match gesture {
            Gesture::Pressed { dragged: true, .. } => self.orbit(OrbitInput::DragEnd, cx),
            Gesture::Pressed {
                dragged: false,
                kind: DragKind::Rotate,
                ..
            } => {
                self.pick_at(f32::from(local.x), f32::from(local.y), cx);
            }
            _ => {}
        }
    }
}

impl Render for Scene3dView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let overlay = match self.viewport.status() {
            ViewStatus::Error(m) => Some(m),
            ViewStatus::Loading { models } => Some(format!(
                "Loading {models} model{}…",
                if models == 1 { "" } else { "s" }
            )),
            ViewStatus::Empty | ViewStatus::Ready => None,
        };
        let mut root = div()
            .relative()
            .size_full()
            .child(Scene3dElement { view: cx.entity() });
        if let Some(text) = overlay {
            root = root.child(
                div()
                    .absolute()
                    .top(px(8.))
                    .left(px(8.))
                    .text_sm()
                    .child(text),
            );
        }
        root
    }
}

struct Scene3dElement {
    view: gpui_kit::Entity<Scene3dView>,
}

impl IntoElement for Scene3dElement {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Scene3dElement {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(ElementId::Name("scene-3d".into()))
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = gpui_kit::relative(1.).into();
        style.size.height = gpui_kit::relative(1.).into();
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        let scale = window.scale_factor();
        let size = (
            (f32::from(bounds.size.width) * scale).round().max(0.0) as u32,
            (f32::from(bounds.size.height) * scale).round().max(0.0) as u32,
        );
        let now = cx.background_executor().now();
        let animating = self
            .view
            .update(cx, |view, cx| view.tick(size, scale, now, cx));
        if animating {
            window.request_animation_frame();
        }
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (image, retired) = self.view.update(cx, |view, _| {
            (view.image.clone(), std::mem::take(&mut view.retired))
        });
        for old in retired {
            let _ = window.drop_image(old);
        }
        if let Some(img) = image {
            let _ = window.paint_image(bounds, bounds, Default::default(), img, 0, false);
        }
        let origin = bounds.origin;
        let view = self.view.clone();
        let hb = hitbox.clone();
        window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !hb.is_hovered(window) {
                return;
            }
            window.capture_pointer(hb.id);
            let shift = ev.modifiers.shift;
            view.update(cx, |v, _| v.mouse_down(ev.position, ev.button, shift));
            cx.stop_propagation();
        });
        let view = self.view.clone();
        window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _window, cx| {
            if phase != DispatchPhase::Bubble || ev.pressed_button.is_none() {
                return;
            }
            view.update(cx, |v, cx| v.mouse_move(ev.position, cx));
        });
        let view = self.view.clone();
        window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let pressed = !matches!(view.read(cx).gesture, Gesture::Idle);
            if pressed {
                window.release_pointer();
                view.update(cx, |v, cx| v.mouse_up(ev.position - origin, cx));
            }
        });
        let view = self.view.clone();
        let hb = hitbox.clone();
        window.on_mouse_event(move |ev: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !hb.should_handle_scroll(window) {
                return;
            }
            let line = px(20.);
            let d = ev.delta.pixel_delta(line);
            let lines = -f32::from(d.y) / f32::from(line);
            view.update(cx, |v, cx| v.orbit(OrbitInput::Scroll { lines }, cx));
            cx.stop_propagation();
        });
        let view = self.view.clone();
        let hb = hitbox.clone();
        window.on_mouse_event(move |ev: &PinchEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || !hb.is_hovered(window) {
                return;
            }
            let scale = 1.0 + ev.delta;
            view.update(cx, |v, cx| v.orbit(OrbitInput::Pinch { scale }, cx));
            cx.stop_propagation();
        });
    }
}
