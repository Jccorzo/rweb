//! The scroll areas of an interactive page as GPUI elements: [`Area`] draws its content at the
//! offset [`Scrolls`] gives, which is worked out in the frame's own layout, so what the user
//! reads does not move by a frame when something above it turns out taller.
//!
//! What a frame draws is noted while it is drawn ([`PageScrolls`]): the areas on screen, and
//! where the element with the focus is. The keys and the wheel move the areas of the last frame,
//! and an element that got the focus with the keyboard is brought into view after the frame that
//! first draws it so.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, ContentMask, Context, DispatchPhase, Display, Element, ElementId,
    FlexDirection, FocusHandle, GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId,
    LayoutId, Overflow, Pixels, Point, ScrollEvent, Style, WeakEntity, Window, canvas, fill, point,
    px, relative, rgba, size,
};
use rweb_flow::fenwick::ScrollAnchor;
use rweb_flow::units::{Lu, Rect};
use rweb_view::{NodeId, Tree};

use super::BrowserWindow;
use super::page::{Holds, holds_focus};
use crate::scroll::{AreaId, Key, LINE, Scrolls};

fn lu(p: Pixels) -> Lu {
    Lu::px(p.into())
}

fn to_px(l: Lu) -> Pixels {
    px(l.to_px())
}

fn rect(b: Bounds<Pixels>) -> Rect {
    Rect::new(
        lu(b.origin.x),
        lu(b.origin.y),
        lu(b.size.width),
        lu(b.size.height),
    )
}

/// The element of the page with the focus, as the last frame drew it.
#[derive(Clone, Debug)]
struct Focused {
    node: NodeId,
    at: Rect,
    /// The areas it is in, the innermost first.
    within: Vec<AreaId>,
}

#[derive(Default)]
struct State {
    scrolls: Scrolls,
    /// The areas the frame being drawn is inside of, the innermost last.
    drawing: Vec<AreaId>,
    /// The areas the last frame drew, each before those in it.
    drawn: Vec<(AreaId, Hitbox)>,
    focused: Option<Focused>,
    /// The element whose focus was dealt with: brought into view, or left where the pointer
    /// gave it the focus.
    seen: Option<NodeId>,
}

/// Where the page shown is scrolled to, and what its last frame drew. Cheap to clone: every
/// clone is the same one.
#[derive(Clone, Default)]
pub(super) struct PageScrolls(Rc<RefCell<State>>);

impl PageScrolls {
    /// A page, at the place its history entry kept, or at its top.
    pub(super) fn new(at: Option<ScrollAnchor>) -> Self {
        let new = Self::default();
        if let Some(at) = at {
            new.0.borrow_mut().scrolls.restore(at);
        }
        new
    }

    /// Where the page is scrolled to, as its history entry keeps it.
    pub(super) fn anchor(&self) -> ScrollAnchor {
        self.0.borrow().scrolls.anchor()
    }

    /// The user pressed `key`, with the focus where the last frame drew it: whether something
    /// moved.
    pub(super) fn key(&self, key: Key) -> bool {
        let state = &mut *self.0.borrow_mut();
        let page = [AreaId::Page];
        let within = state.focused.as_ref().map_or(&page[..], |f| &f.within);
        state.scrolls.key(key, within)
    }

    /// The user typed in the element with the focus: it is brought into view again if it was
    /// scrolled away.
    pub(super) fn typed(&self) {
        self.0.borrow_mut().seen = None;
    }

    /// The last frame is drawn, and the last thing the user did was with the keyboard or not.
    /// Whatever got the focus since the frame before is brought into view, unless the pointer
    /// gave it: what was clicked stays under it. Returns whether something moved.
    fn drawn(&self, keyboard: bool) -> bool {
        let state = &mut *self.0.borrow_mut();
        let Some(f) = &state.focused else {
            state.seen = None;
            return false;
        };
        if state.seen.replace(f.node) == Some(f.node) {
            return false;
        }
        keyboard && state.scrolls.reveal(f.at, &f.within)
    }

    /// An element, as large as the one it is put in, that notes where node `id`, which has the
    /// focus, is drawn.
    pub(super) fn focused(&self, id: NodeId) -> impl IntoElement + use<> {
        let state = self.0.clone();
        canvas(
            move |bounds, _, _| {
                let state = &mut *state.borrow_mut();
                // A scroll container with the focus is the first its keys move.
                let within = std::iter::once(AreaId::Node(id));
                state.focused = Some(Focused {
                    node: id,
                    at: rect(bounds),
                    within: within.chain(state.drawing.iter().rev().copied()).collect(),
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

/// What a frame needs to draw an area, beside its content.
#[derive(Clone)]
pub(super) struct Around {
    pub(super) scrolls: PageScrolls,
    pub(super) window: WeakEntity<BrowserWindow>,
    pub(super) tab: u64,
}

/// A scroll area: its content, as long as it is, seen through the room the area has. The page's
/// takes all the room there is; a container's is a part of the box it is put in, a flex column.
pub(super) struct Area {
    id: AreaId,
    around: Around,
    content: AnyElement,
}

impl Area {
    pub(super) fn new(id: AreaId, around: Around, content: impl IntoElement) -> Self {
        Self {
            id,
            around,
            content: content.into_any_element(),
        }
    }
}

impl IntoElement for Area {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Area {
    type RequestLayoutState = LayoutId;
    /// The thumb of its scroll bar.
    type PrepaintState = Option<Bounds<Pixels>>;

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
        let mut style = Style {
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            // Its content's length is not its own.
            overflow: Point {
                x: Overflow::Hidden,
                y: Overflow::Hidden,
            },
            ..Style::default()
        };
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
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
    ) -> Option<Bounds<Pixels>> {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let long = window.layout_bounds(*content).size.height;
        let (at, thumb) = {
            let state = &mut *self.around.scrolls.0.borrow_mut();
            if self.id == AreaId::Page {
                state.drawing.clear();
                state.drawn.clear();
                state.focused = None;
            }
            state.drawing.push(self.id);
            state.drawn.push((self.id, hitbox));
            let at = state.scrolls.laid(self.id, rect(bounds), lu(long));
            (at, state.scrolls.thumb(self.id))
        };
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.with_element_offset(point(px(0.), -to_px(at)), |window| {
                self.content.prepaint(window, cx);
            });
        });
        self.around.scrolls.0.borrow_mut().drawing.pop();
        if self.id == AreaId::Page {
            let Around {
                scrolls,
                window: browser,
                tab,
            } = self.around.clone();
            // The focus moves once per press, so most frames move nothing.
            window.defer(cx, move |window, cx| {
                if scrolls.drawn(window.last_input_was_keyboard()) {
                    let _ = browser.update(cx, |w, cx| w.page_scrolled(tab, cx));
                }
            });
        }
        thumb.map(|(from, long)| {
            let thick = px(6.);
            Bounds::new(
                point(bounds.right() - thick - px(2.), bounds.top() + to_px(from)),
                size(thick, to_px(long)),
            )
        })
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut LayoutId,
        thumb: &mut Option<Bounds<Pixels>>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.id == AreaId::Page {
            // Before the content's own listeners are added, so after them when an event bubbles:
            // a text field that scrolls has taken what it uses.
            let around = self.around.clone();
            window.on_mouse_event(move |ev: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                let moved = {
                    let state = &mut *around.scrolls.0.borrow_mut();
                    let over = state.drawn.iter().rev();
                    let over: Vec<AreaId> = over
                        .filter(|(_, hitbox)| hitbox.should_handle_scroll(window))
                        .map(|(area, _)| *area)
                        .collect();
                    let by = ev.delta.pixel_delta(to_px(LINE));
                    state.scrolls.wheel(&over, (-lu(by.x), -lu(by.y)))
                };
                if moved {
                    cx.stop_propagation();
                    let _ = around
                        .window
                        .update(cx, |w, cx| w.page_scrolled(around.tab, cx));
                }
            });
        }
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            self.content.paint(window, cx);
            if let Some(thumb) = thumb {
                window.paint_quad(fill(*thumb, rgba(0x0000_0040)));
            }
        });
    }
}

/// The focus of the page's elements: each that takes it has a handle of its own, so the window
/// knows which one has it.
#[derive(Default)]
pub(super) struct PageFocus {
    held: HashMap<NodeId, Held>,
}

/// The focus of one node.
struct Held {
    holds: Holds,
    /// Its author's id.
    key: Option<Rc<str>>,
    handle: FocusHandle,
}

impl PageFocus {
    /// Forgets every handle: another page shows.
    pub(super) fn clear(&mut self) {
        self.held.clear();
    }

    /// Gives each node of `tree` that takes the focus a handle, and forgets those of nodes gone.
    /// A page that was started again may name its nodes otherwise: the handle goes with the
    /// author's id then, and the focus with it.
    pub(super) fn sync(&mut self, tree: &Tree, cx: &mut Context<BrowserWindow>) {
        let mut before = std::mem::take(&mut self.held);
        let mut new = Vec::new();
        for (id, n, _) in tree.walk() {
            let Some(holds) = holds_focus(n) else {
                continue;
            };
            let key = n.props().key();
            match before.remove(&id) {
                Some(held) if held.key.as_deref() == key => {
                    self.held.insert(id, Held { holds, ..held });
                }
                held => {
                    before.extend(held.map(|held| (id, held)));
                    new.push((id, holds, key));
                }
            }
        }
        let mut named: HashMap<Rc<str>, FocusHandle> = before
            .into_values()
            .filter_map(|held| Some((held.key?, held.handle)))
            .collect();
        for (id, holds, key) in new {
            let handle = key.and_then(|key| named.remove(key));
            let held = Held {
                holds,
                key: key.map(Rc::from),
                handle: handle.unwrap_or_else(|| cx.focus_handle()),
            };
            self.held.insert(id, held);
        }
    }

    /// The handle of node `id`.
    pub(super) fn get(&self, id: NodeId) -> Option<&FocusHandle> {
        self.held.get(&id).map(|held| &held.handle)
    }

    /// The node with the focus.
    pub(super) fn node(&self, window: &Window, cx: &App) -> Option<NodeId> {
        let has_it = |held: &Held| match held.holds {
            Holds::Itself => held.handle.is_focused(window),
            Holds::Within => held.handle.contains_focused(window, cx),
        };
        let mut held = self.held.iter();
        held.find(|(_, held)| has_it(held)).map(|(id, _)| *id)
    }
}
