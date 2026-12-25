//! The browser's own overlays: what it draws over all of the window, until it is closed. There is at
//! most one ([`Overlay`]), and while it is open it has the keyboard, whatever the pages do meanwhile.
//!
//! [`BrowserWindow::set_overlay`] is the one way one opens, gives way to another and closes, and
//! [`BrowserWindow::render_overlay`] draws it: a function for each says what is in it.

use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, FocusHandle, Window, anchored, div, point, px, rgba};

use super::stage::window_rect;
use super::{BrowserWindow, chrome_button};
use crate::layers::Overlay;
use crate::web::TabKey;

/// How far below the top of a square what is said of its page is shown, in pixels: below the badge in
/// its toolbar, also where one square shows and the title of a tab above it takes two lines
/// ([`super::stage::BAR_PX`]).
const TOOLBAR_PX: f32 = 64.0;

/// How far an overlay is from the left edge of its square, and from an edge of the window that it would
/// go over, in pixels.
const MARGIN_PX: f32 = 8.0;

/// How wide what an overlay says in words is at most, in pixels.
const MOST_PX: f32 = 520.0;

/// How wide it may be where its square is at the right edge of the window, in pixels: it begins before
/// its square then, rather than be narrower.
const LEAST_PX: f32 = 240.0;

impl BrowserWindow {
    /// Opens overlay `open` in place of what is open, or closes that. It needs no window: the next
    /// frame gives the overlay the focus, or gives it back to the active square
    /// ([`BrowserWindow::settle_focus`]).
    pub(super) fn set_overlay(&mut self, open: Option<Overlay>, cx: &mut Context<Self>) {
        if self.overlay != open {
            self.overlay = open;
            self.sync_overlays();
            if open.is_some() {
                // What had the focus in the one before is in none any more.
                self.overlay_focus = cx.focus_handle();
                self.release_native_focus();
                self.tip_sent_away(cx);
            } else {
                self.refocus = true;
            }
        }
        cx.notify();
    }

    /// The field of the open overlay, which has the focus first. One without has it as a whole.
    pub(super) fn overlay_field(&self, _: &App) -> Option<FocusHandle> {
        match self.overlay? {
            Overlay::Engine(_) | Overlay::Menu | Overlay::Shortcuts | Overlay::Composer => None,
        }
    }

    /// The open overlay: what is in it, and a backdrop over all of the window that keeps the pointer from
    /// what is behind and closes the overlay when it is clicked. The focus stays in it.
    pub(super) fn render_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let panel = match self.overlay? {
            Overlay::Engine(tab) => self.render_engine_info(tab, window, cx),
            // Nothing opens these.
            Overlay::Menu | Overlay::Shortcuts | Overlay::Composer => None,
        };
        let held = div()
            .size_full()
            .children(panel)
            .focus_trap("overlay-focus", &self.overlay_focus);
        let backdrop = div()
            .id("overlay")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_click(cx.listener(|this, _, _, cx| this.set_overlay(None, cx)))
            .child(held);
        Some(backdrop.into_any_element())
    }

    /// `panel` below the toolbar of the square of tab `id`, or as near to that as it can be: it stays
    /// inside the window, however small that is.
    pub(super) fn below_toolbar(
        &self,
        id: TabKey,
        panel: impl IntoElement + Styled,
        window: &Window,
    ) -> Option<AnyElement> {
        let square = self.square_rect(id, window)?;
        let all = window_rect(window);
        let inside = |room: f32| (room - 2.0 * MARGIN_PX).max(0.0);
        let right_of_it = inside(all.x + all.w - square.x).clamp(LEAST_PX, MOST_PX);
        let panel = panel
            .max_w(px(right_of_it.min(inside(all.w))))
            .max_h(px(inside(all.h)));
        Some(
            anchored()
                .position(point(px(square.x + MARGIN_PX), px(square.y + TOOLBAR_PX)))
                .snap_to_window_with_margin(px(MARGIN_PX))
                .child(panel)
                .into_any_element(),
        )
    }
}

/// A button in an overlay: Tab goes to it.
pub(super) fn overlay_button(
    id: &str,
    text: &str,
    label: &str,
) -> impl StatefulInteractiveElement + Styled + ParentElement + IntoElement {
    chrome_button(id, text, label)
        .tab_index(0)
        .focus_visible(|s| s.bg(rgba(0xd4d4_d8ff)))
}
