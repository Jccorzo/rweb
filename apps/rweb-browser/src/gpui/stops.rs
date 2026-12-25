//! What of an overlay the keyboard goes through, where what is in it scrolls for want of room ([`Stops`]).

use std::collections::HashMap;

use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, FocusHandle, ScrollHandle, SharedString, Window};

/// The stops of Tab in an overlay that scrolls, by their ids.
#[derive(Default)]
pub(super) struct Stops {
    /// How far it is scrolled.
    pub(super) scroll: ScrollHandle,
    focus: HashMap<SharedString, FocusHandle>,
    /// The child of what scrolls that had the focus in the last frame.
    at: Option<usize>,
}

/// What such an overlay has in it: the children of what scrolls, and the stops in each.
#[derive(Default)]
pub(super) struct Parts {
    children: Vec<AnyElement>,
    stops: Vec<(SharedString, usize)>,
}

impl Parts {
    /// Adds `child`, with the stops `stops` in it.
    pub(super) fn push(&mut self, child: impl IntoElement, stops: &[SharedString]) {
        let at = self.children.len();
        self.stops
            .extend(stops.iter().map(|stop| (stop.clone(), at)));
        self.children.push(child.into_any_element());
    }
}

impl Stops {
    /// What has the focus while the stop `id` does.
    pub(super) fn focus(&mut self, id: &SharedString, cx: &App) -> FocusHandle {
        let focus = self.focus.entry(id.clone());
        let focus = focus.or_insert_with(|| cx.focus_handle().tab_index(1).tab_stop(true));
        focus.clone()
    }

    /// The children to draw, once what the focus came to since the last frame is scrolled into sight.
    pub(super) fn of(&mut self, parts: Parts, window: &Window) -> Vec<AnyElement> {
        let mut stops = parts.stops.iter();
        let has_focus = |id| self.focus.get(id).is_some_and(|f| f.is_focused(window));
        let at = stops.find(|(id, _)| has_focus(id)).map(|(_, at)| *at);
        if at != self.at {
            self.at = at;
            if let Some(at) = at {
                self.scroll.scroll_to_item(at);
            }
        }
        parts.children
    }
}
