//! What the browser says of a page to who asks: the engine popover and the devtools drawer.

use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, FontWeight, Role, SharedString, TestSupportExt as _, Window, div, px,
};

use super::BrowserWindow;
use super::stops::Parts;
use super::theme::chrome_button;
use crate::devtools::{Snapshot, bytes_text};
use crate::urlbar::{Badge, EngineBadge};
use crate::web::TabKey;

/// How wide the second column of the developer tools is beside the first one, which has no less, in pixels.
const SIDE_PX: f32 = 360.0;

impl BrowserWindow {
    /// The engine popover of tab `id`: which engine shows the page and under which policy, and below that
    /// what of it can go to another service ([`BrowserWindow::add_elsewhere`]).
    pub(super) fn render_engine_info(
        &mut self,
        id: TabKey,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tab = self.tabs.tab(id)?;
        let badge = tab.badge();
        let what = badge.map_or("No page".to_owned(), |badge| {
            badge.meaning(tab.is_reached())
        });
        let line = Snapshot::of(tab).engine_line();
        let colors = self.colors();
        let inspector = cfg!(debug_assertions)
            && badge == Some(Badge::Engine(EngineBadge::Html))
            && self.native.is_some();
        let label = SharedString::from(format!("{what}\n{line}"));
        let mut parts = Parts::default();
        let what = div().flex_none().font_weight(FontWeight::BOLD).child(what);
        parts.push(what, &[]);
        parts.push(div().flex_none().child(SharedString::from(line)), &[]);
        let [inspect, close] = ["open-web-inspector", "engine-info-close"].map(SharedString::from);
        let inspector = inspector.then(|| {
            let says = "Open web inspector";
            chrome_button(inspect.clone(), says, says, colors)
                .track_focus(&self.stops.focus(&inspect, cx))
                .on_click(cx.listener(move |this, _, _, cx| this.open_web_inspector_of(id, cx)))
        });
        let closes = chrome_button(close.clone(), "Close", "Close", colors)
            .track_focus(&self.stops.focus(&close, cx))
            .on_click(cx.listener(|this, _, _, cx| this.set_overlay(None, cx)));
        let row = div().flex_none().flex().flex_row().gap(px(6.));
        parts.push(row.children(inspector).child(closes), &[inspect, close]);
        self.add_elsewhere(id, &mut parts, cx);
        let parts = self.stops.of(parts, window);
        let popover = div()
            .id("engine-info")
            .test_support()
            .role(Role::Dialog)
            .aria_label(label)
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(10.))
            .rounded(px(6.))
            .border_1()
            .border_color(colors.line_strong)
            .bg(colors.raised)
            .text_color(colors.text)
            .text_size(px(12.))
            .overflow_y_scroll()
            .track_scroll(&self.stops.scroll)
            .occlude()
            .children(parts);
        self.below_header(id, popover, window)
    }

    pub(super) fn render_devtools(
        &self,
        now: Duration,
        window: &Window,
        cx: &mut Context<Self>,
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
        stats.extend(self.no_site_icon(self.active_id()));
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
        // Where there is no room for one beside the other, the second column is below the first, and they
        // scroll as one.
        let beside = self.stage_rect(window).w >= 2.0 * SIDE_PX;
        let column = |id: &'static str| {
            let column = div().id(id).flex().flex_col().gap(px(6.));
            match beside {
                true => column.overflow_y_scroll(),
                false => column.flex_none(),
            }
        };
        Some(
            div()
                .id("devtools")
                .test_support()
                .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
                .h(px(self.drawer_px(window)))
                // It gives way to the rows of a square that is alone.
                .when(self.is_framed(now), |d| d.flex_none())
                .flex()
                .map(|d| match beside {
                    true => d.flex_row(),
                    false => d.flex_col().overflow_y_scroll(),
                })
                .gap(px(8.))
                .p(px(8.))
                .border_t_1()
                .border_color(self.colors().line)
                .child(
                    column("devtools-panels")
                        .when(beside, |d| d.flex_1().min_w_0())
                        .child(lines("devtools-stats", "Page and resources", stats))
                        .child(lines("devtools-console", "Console", s.console_lines()))
                        .child(lines("devtools-network", "Network", s.transfer_lines())),
                )
                .child(
                    column("devtools-side")
                        .when(beside, |d| d.flex_none().w(px(SIDE_PX)))
                        .child(lines("devtools-cookies", "Cookies", s.cookie_lines()))
                        .child(lines("devtools-diagnostics", "Diagnostics", diagnostics)),
                )
                .into_any_element(),
        )
    }
}
