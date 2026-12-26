//! The rows of the footer of a conversation, below each other and each as high as [`crate::footer`] says where
//! the frame leaves less room than all of them need. How high each is by itself is known once it is laid out:
//! what they say takes several lines in a narrow square.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId,
    InspectorElementId, LayoutId, Pixels, Style, WeakEntity, Window, div, point, px, relative,
    size,
};

use super::BrowserWindow;
use crate::footer::{FooterRow, heights};

/// See the module documentation.
pub(super) struct FooterRows {
    width: Pixels,
    rows: Vec<(FooterRow, AnyElement)>,
    window: WeakEntity<BrowserWindow>,
    was: Rc<Cell<Below>>,
    held: Option<f32>,
}

/// What a frame drew below the field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Below {
    /// There was room for the row on who gets what.
    pub(super) has_goes: bool,
    /// How high all of it was, in pixels.
    pub(super) high: f32,
}

impl Default for Below {
    /// Before the first frame.
    fn default() -> Self {
        Self {
            has_goes: true,
            high: 0.0,
        }
    }
}

impl FooterRows {
    /// Of a footer of `window` that is `width` wide. `was` is what the last frame drew below the field: it is
    /// set anew, and another frame is drawn when there is room for the row on who gets what and there was none,
    /// or the other way round. With `held` all below the field is that high.
    pub(super) fn new(
        width: Pixels,
        window: WeakEntity<BrowserWindow>,
        was: Rc<Cell<Below>>,
        held: Option<f32>,
    ) -> Self {
        let rows = Vec::new();
        Self {
            width,
            rows,
            window,
            was,
            held,
        }
    }

    /// With `row` below the others, if there is one. It is as high as it has room for, and what gives way in it
    /// is cut.
    pub(super) fn row<E: Styled + IntoElement>(mut self, of: FooterRow, row: Option<E>) -> Self {
        // Of one without room not even that is seen which it has around its text.
        let row = row.map(|row| {
            let room = div().size_full().overflow_hidden();
            (of, room.child(row.h_full()).into_any_element())
        });
        self.rows.extend(row);
        self
    }
}

impl IntoElement for FooterRows {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for FooterRows {
    /// How high each row is with all that it says.
    type RequestLayoutState = Vec<(FooterRow, f32)>;
    /// How high it is now.
    type PrepaintState = Vec<f32>;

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
    ) -> (LayoutId, Vec<(FooterRow, f32)>) {
        let room = size(self.width.into(), AvailableSpace::MinContent);
        let whole = self.rows.iter_mut().map(|(of, row)| {
            let high = row.layout_as_root(room, window, cx).height;
            (*of, f32::from(high))
        });
        let whole: Vec<_> = whole.collect();
        let kept = whole.iter().filter(|(of, _)| match self.held {
            Some(_) => !of.is_below_field(),
            None => true,
        });
        let all = kept.map(|(_, high)| high).sum::<f32>() + self.held.unwrap_or_default();
        let mut style = Style {
            size: size(relative(1.).into(), px(all).into()),
            ..Style::default()
        };
        style.min_size.height = px(0.).into();
        (window.request_layout(style, None, cx), whole)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        whole: &mut Vec<(FooterRow, f32)>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<f32> {
        let mut at = bounds.origin;
        let heights = heights(whole, bounds.size.height.into(), self.held);
        let below = self.rows.iter().zip(&heights);
        let below = below.filter(|((of, _), _)| of.is_below_field());
        let now = below.fold(
            Below {
                has_goes: false,
                high: 0.,
            },
            |now, ((of, _), high)| Below {
                has_goes: now.has_goes || *of == FooterRow::Goes && *high > 0.,
                high: now.high + high,
            },
        );
        if self.was.replace(now).has_goes != now.has_goes {
            let browser = self.window.clone();
            cx.defer(move |cx| {
                let _ = browser.update(cx, |_, cx| cx.notify());
            });
        }
        for ((_, row), high) in self.rows.iter_mut().zip(&heights) {
            let room = size(self.width.into(), px(*high).into());
            row.prepaint_as_root(at, room, window, cx);
            at += point(px(0.), px(*high));
        }
        heights
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Vec<(FooterRow, f32)>,
        heights: &mut Vec<f32>,
        window: &mut Window,
        cx: &mut App,
    ) {
        // The keyboard comes to nothing that nobody sees: enter there would do something unseen.
        let rows = self.rows.iter_mut().zip(heights);
        for ((_, row), _) in rows.filter(|(_, high)| **high > 0.) {
            row.paint(window, cx);
        }
    }
}
