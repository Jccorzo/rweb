//! What the browser says of a page to who asks: the engine popover and the devtools drawer.

use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, FontWeight, Role, SharedString, TestSupportExt as _, Window, div, px,
};

use super::BrowserWindow;
use super::theme::{DEVTOOLS_PX, chrome_button};
use crate::devtools::{Snapshot, bytes_text};
use crate::urlbar::EngineBadge;
use crate::web::TabKey;

impl BrowserWindow {
    /// The engine popover of tab `id`, while it is open: which engine shows the page and under
    /// which policy. Drawn over the page area (an overlay: see [`BrowserWindow::overlays`]).
    pub(super) fn render_engine_info(
        &self,
        id: TabKey,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.engine_info != Some(id) {
            return None;
        }
        let tab = self.tabs.tab(id)?;
        let badge = tab.engine_badge();
        let what = badge.map_or("No page", |badge| badge.meaning(tab.is_reached()));
        let line = Snapshot::of(tab).engine_line();
        let colors = self.colors();
        let inspector =
            cfg!(debug_assertions) && badge == Some(EngineBadge::Html) && self.native.is_some();
        Some(
            div()
                .id("engine-info")
                .test_support()
                .role(Role::Dialog)
                .aria_label(SharedString::from(format!("{what}\n{line}")))
                .absolute()
                .top(px(8.))
                .left(px(8.))
                .max_w(px(520.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .p(px(10.))
                .rounded(px(6.))
                .border_1()
                .border_color(colors.line_strong)
                .bg(colors.raised)
                .text_color(colors.text)
                .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
                .text_size(px(12.))
                .occlude()
                .child(div().font_weight(FontWeight::BOLD).child(what))
                .child(SharedString::from(line))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(6.))
                        .when(inspector, |d| {
                            d.child(
                                chrome_button(
                                    "open-web-inspector",
                                    "Open web inspector",
                                    "Open web inspector",
                                    colors,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| this.open_web_inspector_of(id, cx),
                                )),
                            )
                        })
                        .child(
                            chrome_button("engine-info-close", "Close", "Close", colors).on_click(
                                cx.listener(|this, _, _, cx| this.set_engine_info(None, cx)),
                            ),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_devtools(
        &self,
        now: Duration,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        if !self.devtools.is_open() {
            return None;
        }
        let mut s = Snapshot::of(self.tabs.active());
        if let Some(jar) = &self.cookies {
            s = s.with_cookies(jar);
        }
        // What produces the page (and where its module came from) comes first.
        let mut stats: Vec<String> = s.producer_line().into_iter().collect();
        stats.extend([
            format!(
                "memory: {} of {} (soft) / {} (hard)",
                bytes_text(s.memory.0 as u64),
                bytes_text(s.memory.1 as u64),
                bytes_text(s.memory.2 as u64)
            ),
            format!(
                "gpu: {} for this tab, {} for the origin, budget {}",
                bytes_text(s.gpu.0),
                bytes_text(s.gpu.1),
                bytes_text(s.gpu.2)
            ),
            format!("received: {}", bytes_text(s.bytes_received)),
            s.engine_line(),
        ]);
        stats.extend(s.first_frame_line());
        stats.extend(s.module_lines());
        stats.extend(s.ahead_lines());
        if let Some(ui) = self.ui.get(&self.active_id()) {
            stats.extend(ui.images.failures());
        }
        let mut diagnostics: Vec<String> = s.error.iter().cloned().collect();
        diagnostics.extend(s.diagnostics.iter().map(|d| d.to_string()));
        let lines = |id: &'static str, label: &'static str, items: Vec<String>| {
            div()
                .id(id)
                .test_support()
                .role(Role::Group)
                .aria_label(SharedString::from(items.join("\n")))
                .flex()
                .flex_col()
                .text_size(px(11.))
                .child(div().font_weight(FontWeight::BOLD).child(label))
                .children(
                    items
                        .into_iter()
                        .map(|l| div().child(SharedString::from(l))),
                )
        };
        Some(
            div()
                .id("devtools")
                .test_support()
                .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
                .map(|d| match self.is_framed(now) {
                    true => d.flex_none().h(px(self.drawer_px(window))),
                    // It gives way to the rows of the one square.
                    false => d.h(px(DEVTOOLS_PX)),
                })
                .flex()
                .flex_row()
                .gap(px(8.))
                .p(px(8.))
                .border_t_1()
                .border_color(self.colors().line)
                .child(
                    div()
                        .id("devtools-panels")
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .overflow_y_scroll()
                        .child(lines("devtools-stats", "Page and resources", stats))
                        .child(lines("devtools-console", "Console", s.console_lines()))
                        .child(lines("devtools-network", "Network", s.transfer_lines())),
                )
                .child(
                    div()
                        .id("devtools-side")
                        .w(px(360.))
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .overflow_y_scroll()
                        .child(lines("devtools-cookies", "Cookies", s.cookie_lines()))
                        .child(lines("devtools-diagnostics", "Diagnostics", diagnostics)),
                )
                .into_any_element(),
        )
    }
}
