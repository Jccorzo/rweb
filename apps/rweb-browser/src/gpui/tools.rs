//! What the browser says of a page to who asks: the engine popover and the devtools drawer.

use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, FontWeight, Role, SharedString, TestSupportExt as _, Window, div, px,
};

use super::BrowserWindow;
use super::theme::{ROW_INSET_PX, ROW_TEXT_PX, sign_button, word_button};
use crate::address::{Address, Security};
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
        let (what, more) = match badge.filter(|_| tab.is_reached()) {
            Some(EngineBadge::Rust) => (
                "Made for rweb",
                "rweb draws this page itself. It is not HTML.",
            ),
            Some(EngineBadge::Html) => ("Web page", "Shown by the web view of your system."),
            None => ("No page yet", "Nothing has answered from this address."),
        };
        let connection = tab.address().filter(|_| tab.is_reached());
        let connection = connection.map(|address| match address.security() {
            Security::Https => "Connection: https, checked",
            Security::LoopbackHttp => "Connection: this computer only",
        });
        let says = [Some(what), Some(more), connection].into_iter().flatten();
        let says = says.collect::<Vec<_>>().join("\n");
        let colors = self.colors();
        let inspector =
            cfg!(debug_assertions) && badge == Some(EngineBadge::Html) && self.native.is_some();
        let inspector = inspector.then(|| {
            word_button("open-web-inspector", "Open web inspector", colors)
                .on_click(cx.listener(move |this, _, _, cx| this.open_web_inspector_of(id, cx)))
        });
        let close = sign_button("engine-info-close", "×", "Close", colors)
            .on_click(cx.listener(|this, _, _, cx| this.set_engine_info(None, cx)));
        Some(
            div()
                .id("engine-info")
                .test_support()
                .role(Role::Dialog)
                .aria_label(SharedString::from(says))
                .absolute()
                .top(px(4.))
                .left(px(ROW_INSET_PX))
                .max_w(px(360.))
                .flex()
                .flex_col()
                .items_start()
                .gap(px(6.))
                .p(px(ROW_INSET_PX))
                .rounded(px(8.))
                .border_1()
                .border_color(colors.line_strong)
                .bg(colors.raised)
                .text_color(colors.text)
                .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
                .text_size(px(ROW_TEXT_PX))
                .occlude()
                .child(div().absolute().top(px(4.)).right(px(4.)).child(close))
                // The button is beside it.
                .child(div().mr(px(28.)).font_weight(FontWeight::BOLD).child(what))
                .child(more)
                .children(connection)
                .children(inspector)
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
        let colors = self.colors();
        let lines = |id: &'static str, label: &'static str, items: Vec<String>| {
            let said = match items.is_empty() {
                true => vec!["None".to_owned()],
                false => items,
            };
            div()
                .id(id)
                .test_support()
                .role(Role::Group)
                .aria_label(SharedString::from(format!("{label}\n{}", said.join("\n"))))
                .flex()
                .flex_col()
                .child(div().text_color(colors.faint).child(label))
                .children(said.into_iter().map(|l| div().child(SharedString::from(l))))
        };
        // Beside each other where there is room for that, and else below each other.
        let is_wide = self.bar_and_room(window).1.w >= WIDE_PX;
        let column = |id: &'static str| {
            let column = div().id(id).flex().flex_col().gap(px(10.)).min_w_0();
            match is_wide {
                true => column.flex_1().flex_basis(px(0.)).overflow_y_scroll(),
                false => column.flex_none().w_full(),
            }
        };
        let columns = [
            column("devtools-page").child(lines("devtools-stats", "Page and resources", stats)),
            column("devtools-net").child(lines("devtools-network", "Network", s.transfer_lines())),
            column("devtools-side")
                .child(lines("devtools-console", "Console", s.console_lines()))
                .child(lines("devtools-diagnostics", "Diagnostics", diagnostics))
                .child(lines("devtools-cookies", "Cookies", s.cookie_lines())),
        ];
        let columns = div()
            .id("devtools-columns")
            .flex_1()
            .min_h_0()
            .flex()
            .gap(px(16.))
            .px(px(ROW_INSET_PX))
            .pb(px(8.))
            .map(|d| match is_wide {
                true => d.flex_row(),
                false => d.flex_col().overflow_y_scroll(),
            })
            .children(columns);
        // Which page all of it is about.
        let address = self.tabs.active().address();
        let host = address.map_or("No page", Address::host).to_owned();
        let path = address.map(|address| {
            let path = div()
                .id("devtools-path")
                .test_support()
                .min_w_0()
                .truncate();
            path.text_color(colors.faint)
                .child(SharedString::from(address.path.clone()))
        });
        let close = sign_button("devtools-close", "×", "Close Developer Tools", colors)
            .on_click(cx.listener(|this, _, window, cx| this.toggle_devtools(window, cx)));
        let about = div()
            .flex_none()
            .h(px(28.))
            .flex()
            .flex_row()
            .items_center()
            .pl(px(ROW_INSET_PX))
            .pr(px(4.))
            .child(
                div()
                    .id("devtools-host")
                    .test_support()
                    .flex_none()
                    .font_weight(FontWeight::BOLD)
                    .child(SharedString::from(host)),
            )
            .children(path)
            .child(div().flex_1())
            .child(close);
        Some(
            div()
                .id("devtools")
                .test_support()
                .role(Role::Group)
                .aria_label("Developer Tools")
                .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
                .h(px(self.drawer_px(window)))
                // It gives way to the rows of a square that is alone.
                .when(self.is_framed(now), |d| d.flex_none())
                .flex()
                .flex_col()
                .bg(colors.chrome)
                .border_t_1()
                .border_color(colors.line_strong)
                .text_size(px(ROW_TEXT_PX))
                .child(about)
                .child(columns)
                .into_any_element(),
        )
    }
}

/// How wide the drawer is at least with its lists beside each other, in pixels.
const WIDE_PX: f32 = 740.0;
