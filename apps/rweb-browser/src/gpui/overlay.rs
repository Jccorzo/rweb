//! The dialogs, popovers and menus of an interactive page as GPUI elements (`docs/VIEW.md`,
//! section 18): each open one is a [`Layer`] over the page, in the order they were opened.
//!
//! A layer is as large as the page area and clipped to it, as the page is, so nothing in one is
//! ever over the browser's own controls or outside the window (`docs/SECURITY.md`). A dialog is in
//! its middle, over a backdrop that takes every press and turn of the wheel; a popover or menu is
//! beside its anchor, where [`rweb_view::overlay::place`] puts it by what this very frame laid out.
//!
//! What is open, and what has the focus then, is the page's controls' to say
//! ([`rweb_view::Controls`]); what a key or a press does with it too. Here is what those need to
//! know of a frame ([`Overs`]): where the anchors are, and what is under the pointer.
//!
//! The tooltip that shows ([`crate::tip`]) is a layer too, the last.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use gpui_kit::prelude::*;
use gpui_kit::{
    AlignItems, AnyElement, App, Bounds, ContentMask, DispatchPhase, Element, ElementId,
    GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, JustifyContent, LayoutId,
    MouseMoveEvent, Pixels, Point, Position, Role, Style, Window, accesskit, canvas, fill, point,
    px, relative, rgba, size,
};
use rweb_view::NodeId;
use rweb_view::overlay::{Rect, place};
use rweb_view::vocab::{Side, SideAlign};

use super::scroll::Around;
use crate::tip::Tips;

/// What dims the page behind a dialog.
const BACKDROP: u32 = 0x0000_004d;

/// An anchor as a frame drew it.
#[derive(Clone, Copy, Debug)]
struct Anchor {
    at: Bounds<Pixels>,
    /// Whether any of it can be seen, through all it scrolls in.
    seen: bool,
}

#[derive(Default)]
struct State {
    /// The anchors of what is open.
    anchors: BTreeMap<NodeId, Anchor>,
    /// Those of the frame before: an anchor may be in a layer that is drawn after what is beside it.
    before: BTreeMap<NodeId, Anchor>,
    /// What had no anchor in the last frame.
    lost: BTreeSet<NodeId>,
    /// The layers' boxes, the last opened last, each before what in it takes no press.
    boxes: Vec<(NodeId, Hitbox)>,
    /// The disclosures of what is open.
    openers: Vec<(NodeId, Hitbox)>,
    /// The square is on its way to another size ([`Overs::moves`]).
    moving: bool,
}

/// What the last frame drew of what is open. Cheap to clone: every clone is the same one.
#[derive(Clone, Default)]
pub(super) struct Overs(Rc<RefCell<State>>);

impl Overs {
    /// A frame begins.
    pub(super) fn begin(&self) {
        let state = &mut *self.0.borrow_mut();
        state.before = std::mem::take(&mut state.anchors);
        state.boxes.clear();
        state.openers.clear();
    }

    /// Whether the square of the page is on its way to another size in the frame that begins. It shows
    /// less of the page then than it will, so what is beside something out of sight stays open, and is
    /// only not drawn.
    pub(super) fn moves(&self, moving: bool) {
        self.0.borrow_mut().moving = moving;
    }

    /// What of the page is under the pointer, as far as what is open goes: a disclosure that opened
    /// something, or the dialog, popover or menu the pointer is in.
    pub(super) fn pressed(&self, window: &Window) -> Option<NodeId> {
        let state = self.0.borrow();
        let under = |all: &[(NodeId, Hitbox)]| {
            let mut all = all.iter().rev();
            all.find(|(_, h)| h.is_hovered(window)).map(|(id, _)| *id)
        };
        under(&state.openers).or_else(|| under(&state.boxes))
    }

    /// `element`, which draws node `node`, noted as this frame draws it.
    pub(super) fn noted(&self, node: NodeId, element: AnyElement) -> AnyElement {
        Noted {
            overs: self.clone(),
            node,
            element,
        }
        .into_any_element()
    }

    /// What is over control `node` that takes no press, where the toolkit would keep one from all of the
    /// window: the press is on that node, and goes on to who hears of each.
    pub(super) fn cover(&self, node: NodeId) -> impl IntoElement + use<> {
        let overs = self.clone();
        canvas(
            move |bounds, window, _| {
                let behavior = HitboxBehavior::BlockMouseExceptScroll;
                let hitbox = window.insert_hitbox(bounds, behavior);
                overs.0.borrow_mut().boxes.push((node, hitbox));
            },
            |_, (), _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// Node `node`, which something may be beside, is at `at` in this frame.
    fn at(&self, node: NodeId, at: Bounds<Pixels>, window: &Window) {
        let mask = window.content_mask().bounds;
        let seen = rect(at, mask.origin).shows_in(extent(mask));
        let state = &mut *self.0.borrow_mut();
        state.anchors.insert(node, Anchor { at, seen });
    }

    /// The anchor `node` of what is open as `of`: `Err` says whether it was missing in the frame
    /// before too.
    fn anchor(&self, of: NodeId, node: NodeId) -> Result<Anchor, bool> {
        let state = &mut *self.0.borrow_mut();
        let found = state.anchors.get(&node).or_else(|| state.before.get(&node));
        match found {
            Some(anchor) => {
                state.lost.remove(&of);
                Ok(*anchor)
            }
            None => Err(!state.lost.insert(of)),
        }
    }
}

/// An element, as it is, whose place in the frame is noted: it opened something, or something is
/// beside it.
struct Noted {
    overs: Overs,
    node: NodeId,
    element: AnyElement,
}

impl IntoElement for Noted {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Noted {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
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
        (self.element.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.overs.0.borrow_mut().openers.push((self.node, hitbox));
        self.overs.at(self.node, bounds, window);
        self.element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element.paint(window, cx);
    }
}

fn rect(b: Bounds<Pixels>, from: Point<Pixels>) -> Rect {
    Rect {
        x: f64::from(b.origin.x - from.x),
        y: f64::from(b.origin.y - from.y),
        width: f64::from(b.size.width),
        height: f64::from(b.size.height),
    }
}

fn extent(b: Bounds<Pixels>) -> (f64, f64) {
    (f64::from(b.size.width), f64::from(b.size.height))
}

/// What says which tooltip of a page shows. Cheap to clone: every clone is the same one.
pub(super) type SharedTips = Rc<RefCell<Tips>>;

/// An element of a node with a tooltip, as it is: it says when the pointer comes onto it and leaves
/// it, and where it is for the tooltip to be beside.
pub(super) struct Tipped {
    pub(super) node: NodeId,
    pub(super) overs: Overs,
    pub(super) tips: SharedTips,
    pub(super) around: Around,
    pub(super) element: AnyElement,
}

impl IntoElement for Tipped {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Tipped {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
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
        (self.element.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        self.overs.at(self.node, bounds, window);
        self.element.prepaint(window, cx);
        // Over what is in it, which the pointer rests on too.
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (hitbox, node, tips) = (hitbox.clone(), self.node, self.tips.clone());
        let (browser, tab) = (self.around.window.clone(), self.around.tab);
        window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let now = cx.background_executor().now();
            let on_it = hitbox.is_hovered(window);
            if tips.borrow_mut().pointer(node, on_it, now) {
                let _ = browser.update(cx, |w, cx| w.tip_moved(tab, cx));
            }
        });
        self.element.paint(window, cx);
    }
}

/// Where what is open goes.
#[derive(Clone, Copy, Debug)]
pub(super) enum Where {
    /// In the middle, over a backdrop.
    Middle,
    /// Beside a node.
    Beside {
        anchor: NodeId,
        side: Side,
        align: SideAlign,
    },
}

/// One open dialog, popover or menu over the page: its box, as large as its content and at most as
/// the page area. Or a tooltip, which nothing in is to be used: the pointer goes through it.
pub(super) struct Layer {
    /// The dialog, popover or menu; or the node whose tooltip it is.
    node: NodeId,
    at: Where,
    tip: bool,
    overs: Overs,
    around: Around,
    content: AnyElement,
}

impl Layer {
    pub(super) fn new(
        node: NodeId,
        at: Where,
        overs: Overs,
        around: Around,
        content: impl IntoElement,
    ) -> Self {
        Self {
            node,
            at,
            tip: false,
            overs,
            around,
            content: content.into_any_element(),
        }
    }

    /// The tooltip `content` of node `node`, below it.
    pub(super) fn tip(
        node: NodeId,
        overs: Overs,
        around: Around,
        content: impl IntoElement,
    ) -> Self {
        let at = Where::Beside {
            anchor: node,
            side: Side::Bottom,
            align: SideAlign::Start,
        };
        Self {
            tip: true,
            ..Self::new(node, at, overs, around, content)
        }
    }

    /// How far from the top left corner of `area` a box of `size` goes; `None` when nobody can say
    /// yet. One whose anchor went out of sight, or is not drawn, closes.
    fn offset(
        &self,
        area: Bounds<Pixels>,
        size: (f64, f64),
        window: &Window,
        cx: &mut App,
    ) -> Option<Point<Pixels>> {
        let Where::Beside {
            anchor,
            side,
            align,
        } = self.at
        else {
            return Some(Point::default());
        };
        if self.tip {
            let at = self.overs.0.borrow().anchors.get(&anchor).copied();
            let anchor = rect(at.filter(|a| a.seen)?.at, area.origin);
            let (x, y) = place(anchor, size, extent(area), side, align);
            return Some(point(px(x as f32), px(y as f32)));
        }
        let (browser, tab, node) = (self.around.window.clone(), self.around.tab, self.node);
        let anchor = self.overs.anchor(node, anchor);
        let gone = match anchor {
            Ok(anchor) => !anchor.seen,
            Err(again) => again,
        };
        if gone && self.overs.0.borrow().moving {
            return None;
        }
        if gone || anchor.is_err() {
            window.defer(cx, move |_, cx| {
                let _ = browser.update(cx, |w, cx| {
                    if gone {
                        w.act_page(tab, rweb_view::Action::Dismiss(node), cx);
                    }
                    cx.notify();
                });
            });
        }
        let anchor = rect(anchor.ok()?.at, area.origin);
        let (x, y) = place(anchor, size, extent(area), side, align);
        Some(point(px(x as f32), px(y as f32)))
    }
}

impl IntoElement for Layer {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Layer {
    type RequestLayoutState = LayoutId;
    /// Whether it has a place.
    type PrepaintState = bool;

    fn id(&self) -> Option<ElementId> {
        None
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
    ) -> (LayoutId, LayoutId) {
        let content = self.content.request_layout(window, cx);
        let middle = matches!(self.at, Where::Middle);
        let mut style = Style {
            position: Position::Absolute,
            align_items: Some(if middle {
                AlignItems::Center
            } else {
                AlignItems::FlexStart
            }),
            justify_content: Some(if middle {
                JustifyContent::Center
            } else {
                JustifyContent::FlexStart
            }),
            display: gpui_kit::Display::Flex,
            size: size(relative(1.).into(), relative(1.).into()),
            ..Style::default()
        };
        style.inset.left = px(0.).into();
        style.inset.top = px(0.).into();
        (window.request_layout(style, [content], cx), content)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        content: &mut LayoutId,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let laid = window.layout_bounds(*content);
        let Some(to) = self.offset(bounds, extent(laid), window, cx) else {
            return false;
        };
        let by = match self.at {
            Where::Middle => Point::default(),
            Where::Beside { .. } => bounds.origin + to - laid.origin,
        };
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if matches!(self.at, Where::Middle) {
                window.insert_hitbox(bounds, HitboxBehavior::BlockMouse);
            }
            if !self.tip {
                let at = Bounds::new(laid.origin + by, laid.size);
                let hitbox = window.insert_hitbox(at, HitboxBehavior::BlockMouse);
                self.overs.0.borrow_mut().boxes.push((self.node, hitbox));
            }
            window.with_element_offset(by, |window| {
                self.content.prepaint(window, cx);
            });
        });
        true
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut LayoutId,
        placed: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !*placed {
            return;
        }
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if matches!(self.at, Where::Middle) {
                window.paint_quad(fill(bounds, rgba(BACKDROP)));
            }
            self.content.paint(window, cx);
        });
    }
}

/// What assistive technology is told of an element beside what the element says itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Said {
    /// It is a dialog, and nothing else can be used while it is there.
    Modal,
    /// It is not there, with all that is in it.
    Hidden,
    /// What it says is read out when it is something else, wherever the user is: its label, and its value,
    /// which macOS takes.
    Live,
}

/// An element, as it is, with more said of it to assistive technology.
pub(super) struct Told<E> {
    pub(super) element: E,
    pub(super) said: Said,
}

impl<E: Element> IntoElement for Told<E> {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl<E: Element> Element for Told<E> {
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        self.element.id()
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        self.element.source_location()
    }

    fn a11y_role(&self) -> Option<Role> {
        match self.said {
            Said::Modal => Some(Role::Dialog),
            Said::Hidden => Some(Role::Group),
            Said::Live => Some(Role::Status),
        }
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        self.element.write_a11y_info(node);
        match self.said {
            Said::Modal => node.set_modal(),
            Said::Hidden => node.set_hidden(),
            Said::Live => node.set_live(accesskit::Live::Polite),
        }
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.element.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        laid: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.element
            .prepaint(id, inspector_id, bounds, laid, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        laid: &mut Self::RequestLayoutState,
        ready: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element
            .paint(id, inspector_id, bounds, laid, ready, window, cx);
    }
}
