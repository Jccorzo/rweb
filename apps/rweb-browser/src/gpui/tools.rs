//! What the browser says of a page to who asks: the engine popover and the devtools drawer.

use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, FontWeight, Role, SharedString, TestSupportExt as _, Window, div, px,
};

use super::BrowserWindow;
use super::stops::Parts;
use super::theme::{ROW_INSET_PX, ROW_TEXT_PX, sign_button, told, word_button};
use crate::address::{Address, Security};
use crate::devtools::{Snapshot, bytes_text};
use crate::tips::Tip;
use crate::urlbar::{Badge, EngineBadge};
use crate::web::TabKey;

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
        let badge = self.badge_of(id);
        let (what, more) = match badge.filter(|_| tab.is_reached()) {
            Some(Badge::Engine(EngineBadge::Rust)) => (
                "Made for rweb".to_owned(),
                "rweb draws this page itself. It is not HTML.",
            ),
            Some(Badge::Engine(EngineBadge::Html)) => (
                "Web page".to_owned(),
                "Shown by the web view of your system.",
            ),
            Some(service) => (
                service.description(),
                "The browser draws it, and not the service.",
            ),
            None if tab.waits() => (
                "No page yet".to_owned(),
                "It was open before, and is loaded when you ask for it.",
            ),
            None => ("No page yet".to_owned(), "No page came from this address."),
        };
        let connection = tab.asked().filter(|_| tab.is_reached());
        let connection = connection.map(|address| match address.security() {
            Security::Https => "Connection: https, checked",
            Security::LoopbackHttp => "Connection: this computer only",
        });
        let says = [Some(&*what), Some(more), connection].into_iter().flatten();
        let label = SharedString::from(says.collect::<Vec<_>>().join("\n"));
        let colors = self.colors();
        let inspector = cfg!(debug_assertions)
            && badge == Some(Badge::Engine(EngineBadge::Html))
            && self.native.is_some();
        let mut parts = Parts::default();
        let [inspect, close] = ["open-web-inspector", "engine-info-close"].map(SharedString::from);
        let closes = sign_button(close.clone(), "×", "Close", colors);
        let closes = self
            .tipped(Tip::CloseBadge, closes)
            .track_focus(&self.stops.focus(&close, cx))
            .on_click(cx.listener(|this, _, _, cx| this.set_overlay(None, cx)));
        // What closes it is at the end of the first line, in the corner of all of it.
        let first = div().flex_none().w_full().flex().flex_row().items_start();
        let words = div().flex_1().min_w_0().font_weight(FontWeight::BOLD);
        let first = first.child(words.child(SharedString::from(what)));
        parts.push(first.child(closes), &[close]);
        parts.push(div().flex_none().child(more), &[]);
        if let Some(says) = connection {
            parts.push(div().flex_none().child(says), &[]);
        }
        if inspector {
            let button = word_button(inspect.clone(), "Open web inspector", colors)
                .track_focus(&self.stops.focus(&inspect, cx))
                .on_click(cx.listener(move |this, _, _, cx| this.open_web_inspector_of(id, cx)));
            parts.push(div().flex_none().child(button), &[inspect]);
        }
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
            .p(px(ROW_INSET_PX))
            .rounded(px(8.))
            .border_1()
            .border_color(colors.line_strong)
            .bg(colors.raised)
            .text_color(colors.text)
            .text_size(px(ROW_TEXT_PX))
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
            .test_support()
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
        // Which page all of it is about, or whose conversation.
        let active = self.tabs.active();
        let (address, with) = (active.asked(), self.tabs.name_of(self.active_id()));
        let host = match with {
            Some(service) => format!("Conversation with {service}"),
            None => address.map_or("No page", Address::host).to_owned(),
        };
        let path = address.map(|address| {
            let path = div()
                .id("devtools-path")
                .test_support()
                .min_w_0()
                .truncate();
            path.text_color(colors.faint)
                .child(SharedString::from(address.path.clone()))
        });
        let close = sign_button("devtools-close", "×", "Close Developer Tools", colors);
        let close = self
            .tipped(Tip::CloseDevtools, close)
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
                told(div().id("devtools-host").test_support(), host.clone())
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
