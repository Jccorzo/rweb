//! What stands where a tab has no page to show: that one is on its way, that the user stopped it, or
//! why there is none. What is said, and when, is [`crate::trouble`]'s; this draws it, with the buttons
//! that go with it, and the line of a header that says how far a load has come.
//!
//! All of it is as large as the texts of the tab are, as a page in its place is ([`TextSize`]).
//!
//! All of it can be read and used in the smallest square: it scrolls there, a button the keyboard goes
//! to is scrolled into sight, and the keys that scroll a page scroll it.
//!
//! # What moves by itself
//!
//! A load that nothing comes back for looks different after a while, though nothing tells the window
//! to draw. Where that is on screen its tab has one timer ([`BrowserWindow::await_look`]), set by the
//! frame that was just made to when the next one will differ. What a frame shows is a function of how
//! long the load has run, so it does not matter which other frames are drawn between.

use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Div, FocusHandle, FontWeight, Role, ScrollHandle, SharedString,
    TestSupportExt as _, Window, div, point, px, relative,
};

use super::BrowserWindow;
use super::keys::{Command, SearchOrAsk};
use super::overlays::written;
use super::theme::{button_at, goes_on, of_chrome, on_paper};
use crate::scroll::{Key, LINE};
use crate::tab::{BrowserTab, LoadState, PageView};
use crate::text_size::TextSize;
use crate::trouble::{PIECE, Trouble, Waiting};
use crate::urlbar::{Progress, UrlBar};
use crate::web::TabKey;

/// What the browser says in the place of the page of one tab, as the user left it.
pub(super) struct Said {
    /// The navigation it is about. What is said of another one starts at its top, closed.
    generation: u64,
    /// Whether the text of the error is open.
    open: bool,
    scroll: ScrollHandle,
    /// The stops of Tab, in their order: the button that goes on, the other one, and the line that opens
    /// the text of the error.
    focus: [FocusHandle; 3],
    /// Which of them had the focus when it was last drawn.
    focused: Option<usize>,
}

impl Said {
    pub(super) fn new(cx: &App) -> Self {
        Self {
            generation: 0,
            open: false,
            scroll: ScrollHandle::new(),
            focus: [(); 3].map(|()| cx.focus_handle().tab_index(1).tab_stop(true)),
            focused: None,
        }
    }

    /// Whether `handle` is that of one of its stops of Tab. The one it is of may not be there now: the
    /// window takes the focus back from what the next frame leaves out.
    pub(super) fn has(&self, handle: &FocusHandle) -> bool {
        self.focus.contains(handle)
    }

    /// The browser gave the focus back to what had it here: nothing scrolls for that.
    pub(super) fn focus_returned(&mut self, window: &Window) {
        self.focused = self.focus.iter().position(|f| f.is_focused(window));
    }

    /// It is about navigation `generation` from now on.
    fn about(&mut self, generation: u64) {
        if self.generation != generation {
            self.generation = generation;
            self.open = false;
            self.scroll.set_offset(point(px(0.), px(0.)));
        }
    }

    /// Scrolls a stop of Tab into sight that the focus came to since the last frame: `children` says
    /// which child of what scrolls each of them is in. Once, so that who scrolls on after that can.
    fn follow_focus(&mut self, children: [Option<usize>; 3], window: &Window) {
        let focused = self.focus.iter().position(|f| f.is_focused(window));
        if self.focused != focused {
            self.focused = focused;
            if let Some(child) = focused.and_then(|at| children[at]) {
                self.scroll.scroll_to_item(child);
            }
        }
    }
}

impl BrowserWindow {
    /// What the page area of tab `id` shows while there is no page in it: `view` says why.
    pub(super) fn no_page(
        &mut self,
        id: TabKey,
        view: PageView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (Some(tab), Some(ui)) = (self.tabs.tab(id), self.ui.get_mut(&id)) else {
            return div().into_any_element();
        };
        ui.said.about(tab.generation());
        let trouble = match (&view, tab.asked()) {
            (PageView::Stopped { address }, _) => Trouble::stopped(address),
            (PageView::Error(error), Some(address)) => Trouble::failed(address, error),
            (PageView::Crashed(reason), _) => Trouble::crashed(reason),
            (PageView::Blocked { url, reason }, _) => Trouble::blocked(url, reason),
            (PageView::Blank, Some(address)) if tab.waits() => {
                let asks = self.tabs.asks_a_search(id, &self.services.registry);
                Trouble::waits(address, asks)
            }
            _ => return self.nothing_yet(id, window, cx),
        };
        self.trouble(id, trouble, window, cx)
    }

    /// A tab without a page, which may be loading its first.
    fn nothing_yet(
        &mut self,
        id: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (Some(tab), Some(ui)) = (self.tabs.tab(id), self.ui.get_mut(&id)) else {
            return div().into_any_element();
        };
        let (words, stop) = match (tab.load_state(), tab.asked()) {
            (LoadState::Loading { .. }, Some(asked)) => {
                let says = tab.wait().map_or(Waiting::Quiet, |wait| wait.says());
                (says.words(asked), says.offers_stop())
            }
            _ => return self.nothing_asked(id, window, cx),
        };
        let (colors, size) = (on_paper(), tab.text_size());
        let [button, ..] = &ui.said.focus;
        let stop = stop.then(|| {
            button_at("page-stop", "Stop", "Stop", colors, size)
                .role(Role::Button)
                .track_focus(button)
                .border_color(colors.line_strong)
                .text_color(colors.text)
                .on_click(cx.listener(move |this, click, _, cx| {
                    // The first click of a double click was on what was here before.
                    if !goes_on(click) {
                        this.stop_in(id, cx);
                    }
                }))
        });
        ui.said.follow_focus([Some(1), None, None], window);
        let words = words.map(SharedString::from);
        scrolls("page-blank", &ui.said.scroll, size)
            .items_center()
            .text_center()
            .text_color(colors.faint)
            .when_some(words, |d, words| {
                d.role(Role::Status).aria_label(words.clone()).child(
                    // In the middle, and from the top where there is no room for that.
                    div()
                        .flex_none()
                        .max_w_full()
                        .mt_auto()
                        .when(stop.is_none(), |d| d.mb_auto())
                        .child(words),
                )
            })
            .children(stop.map(|stop| div().flex_none().mb_auto().child(stop)))
            .into_any_element()
    }

    /// A tab that was asked for nothing: the button that opens the composer.
    fn nothing_asked(
        &mut self,
        id: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let size = self.text_size(id);
        let Some(ui) = self.ui.get_mut(&id) else {
            return div().into_any_element();
        };
        let colors = on_paper();
        let says = "Search, ask or open an address";
        let keys = Command::of(&SearchOrAsk).and_then(|command| command.keys.first());
        let keys = SharedString::from(written(keys.copied(), cx));
        let [button, ..] = &ui.said.focus;
        let compose = div()
            .id("blank-compose")
            .test_support()
            .role(Role::Button)
            .aria_label(says);
        let compose = of_chrome(compose, colors)
            .track_focus(button)
            .flex_none()
            .max_w_full()
            .my_auto()
            .h(px(size.length(36.)))
            .px(px(size.length(14.)))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(size.length(12.)))
            .rounded(px(size.length(8.)))
            .border_color(colors.line_strong)
            .text_color(colors.text)
            .hover(move |s| s.bg(colors.line))
            .on_click(cx.listener(|this, _, _, cx| this.open_composer(cx)))
            .child(div().min_w_0().truncate().child(says))
            .child(div().flex_none().text_color(colors.faint).child(keys));
        ui.said.follow_focus([Some(0), None, None], window);
        scrolls("page-blank", &ui.said.scroll, size)
            .items_center()
            // The address being typed goes on.
            .on_any_mouse_down(cx.listener(move |this, _, window, _| {
                this.address_pressed(id);
                window.prevent_default();
            }))
            .child(compose)
            .into_any_element()
    }

    /// Why there is no page in tab `id`, and what can be done about it.
    fn trouble(
        &mut self,
        id: TabKey,
        trouble: Trouble,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (Some(tab), Some(ui)) = (self.tabs.tab(id), self.ui.get_mut(&id)) else {
            return div().into_any_element();
        };
        let (colors, size) = (on_paper(), tab.text_size());
        let small = px(size.length(12.));
        let said = &mut ui.said;
        let [first, second, line] = said.focus.clone();
        let button = |id, says, focus| {
            button_at(id, says, says, colors, size)
                .role(Role::Button)
                .track_focus(&focus)
                .border_color(colors.line_strong)
        };
        let mut buttons = Vec::new();
        if let Some(says) = trouble.button() {
            let go = cx.listener(move |this, click, _, cx| {
                // The first click of a double click may have stopped the load.
                if !goes_on(click) {
                    this.navigate_with(id, cx, BrowserTab::reload);
                }
            });
            let again = button("page-retry", says, first).on_click(go);
            buttons.push(again.into_any_element());
        }
        if trouble.back && tab.history().can_go_back() {
            let go = cx.listener(move |this, _, _, cx| {
                this.navigate_with(id, cx, BrowserTab::back);
            });
            buttons.push(
                button("page-back", "Back", second)
                    .on_click(go)
                    .into_any_element(),
            );
        }
        let spoken = SharedString::from(trouble.spoken());
        let server = trouble.quoted();
        let mut lines = vec![
            heading(trouble.title, size).into_any_element(),
            div().child(trouble.sentence).into_any_element(),
        ];
        if let Some(server) = server.map(SharedString::from) {
            let line = div().id("page-server").test_support().role(Role::Paragraph);
            let line = line.aria_label(server.clone()).text_color(colors.faint);
            lines.push(line.child(server).into_any_element());
        }
        let row = (!buttons.is_empty()).then(|| {
            let row = div().flex().flex_row().flex_wrap();
            let row = row.gap(px(size.length(6.)));
            lines.push(row.children(buttons).into_any_element());
            lines.len() - 1
        });
        let details = trouble.details.map(|text| {
            let sign = if said.open {
                "▾ Details"
            } else {
                "▸ Details"
            };
            let line = button_at("page-details", sign, "Details", colors, size)
                .role(Role::Button)
                .aria_expanded(said.open)
                .track_focus(&line)
                .text_size(small)
                .text_color(colors.faint)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(ui) = this.ui.get_mut(&id) {
                        ui.said.open = !ui.said.open;
                    }
                    cx.notify();
                }));
            lines.push(line.into_any_element());
            let at = lines.len() - 1;
            if said.open {
                let text = SharedString::from(text);
                let shown = div()
                    .id("page-details-text")
                    .test_support()
                    .role(Role::Paragraph);
                let shown = shown.aria_label(text.clone()).text_size(small);
                lines.push(
                    shown
                        .text_color(colors.faint)
                        .child(text)
                        .into_any_element(),
                );
            }
            at
        });
        said.follow_focus([row, row, details], window);
        scrolls("page-error", &said.scroll, size)
            .items_start()
            .role(Role::Alert)
            .aria_label(spoken)
            .children(
                lines
                    .into_iter()
                    .map(|line| div().flex_none().max_w_full().child(line)),
            )
            .into_any_element()
    }

    /// The user pressed a key that scrolls: what the browser says in the place of the page in front
    /// takes it, when the focus is on the window or in the page area. Whether it moved. Space presses a
    /// button that has the focus.
    pub(super) fn scroll_said(
        &self,
        key: Key,
        space: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(id) = self.front() else { return false };
        let Some(ui) = self.ui.get(&id).filter(|ui| ui.shown.is_none()) else {
            return false;
        };
        let on_button = ui.said.focus.iter().any(|f| f.is_focused(window));
        let here = self.focus_is_free(window) || ui.page_focus.contains_focused(window, cx);
        if !here || space && on_button {
            return false;
        }
        let scroll = &ui.said.scroll;
        let line = px(LINE.to_px());
        let page = (scroll.bounds().size.height - line * 2.).max(line);
        let (at, end) = (-scroll.offset().y, scroll.max_offset().y);
        let to = match key {
            Key::LineUp => at - line,
            Key::LineDown => at + line,
            Key::PageUp => at - page,
            Key::PageDown => at + page,
            Key::Start => px(0.),
            Key::End => end,
        };
        let to = to.min(end).max(px(0.));
        if to == at {
            return false;
        }
        scroll.set_offset(point(px(0.), -to));
        cx.notify();
        true
    }

    /// How far the load of tab `id` has come, along the lower edge of its header. While nothing came back
    /// there is no telling, and a piece runs along the line instead; with less motion it stands.
    pub(super) fn progress_line(&self, id: TabKey, progress: Progress, cx: &App) -> AnyElement {
        let (at, share) = match progress {
            Progress::Fetching => {
                let wait = self.tabs.tab(id).and_then(BrowserTab::wait);
                let wait = wait.filter(|_| !cx.reduce_motion());
                (wait.map_or(0., |wait| wait.piece_at()), PIECE)
            }
            progress => (0., f32::from(progress.percent()) / 100.),
        };
        div()
            .id("url-progress")
            .test_support()
            .role(Role::ProgressIndicator)
            .aria_label(progress.label())
            .when(progress != Progress::Fetching, |d| {
                d.aria_min_numeric_value(0.)
                    .aria_max_numeric_value(100.)
                    .aria_numeric_value(progress.percent().into())
            })
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .h(px(2.))
            .overflow_hidden()
            .child(
                div()
                    .id("url-progress-piece")
                    .test_support()
                    .absolute()
                    .top_0()
                    .left(relative(at))
                    .h_full()
                    .w(relative(share))
                    .bg(self.colors().text),
            )
            .into_any_element()
    }

    /// Has each tab drawn again when it will look different though nothing more of its load came, by one
    /// timer for each that will. Called by every frame, after its pages were made: a tab that is not on
    /// screen, whose load ended, or that will stay as it is has none from then on.
    pub(super) fn await_look(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<TabKey> = self.work.keys().copied().collect();
        for id in ids {
            let next = self.next_look(id, cx);
            let Some(work) = self.work.get_mut(&id) else {
                continue;
            };
            work.look = next.map(|left| {
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(left).await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                })
            });
        }
    }

    /// How long from now tab `id` looks different though nothing more of its load came: what stands in
    /// the place of its page says something else, or the piece on its header is moved on.
    fn next_look(&self, id: TabKey, cx: &App) -> Option<Duration> {
        let on_screen = self.tabs.desks().is_on_screen(id);
        let tab = self.tabs.tab(id).filter(|_| on_screen)?;
        let wait = tab.wait()?;
        let says_it = self.ui.get(&id).is_some_and(|ui| ui.shown.is_none());
        let words = wait.says_more_in().filter(|_| says_it);
        let runs = matches!(
            tab.url_bar(),
            UrlBar::Loading {
                progress: Progress::Fetching
            }
        );
        let piece = (runs && !cx.reduce_motion()).then(|| wait.piece_moves_in());
        words.into_iter().chain(piece).min()
    }
}

/// The element `id` with what the browser itself says in the place of a page, in lines from its top,
/// which scrolls where there is little room.
fn scrolls(
    id: &'static str,
    scroll: &ScrollHandle,
    size: TextSize,
) -> impl StatefulInteractiveElement + Styled + ParentElement + IntoElement {
    said_on_paper(size)
        .id(id)
        .test_support()
        .overflow_x_hidden()
        .overflow_y_scroll()
        .track_scroll(scroll)
}

/// What the browser itself says in the place of a page, from its top, where texts are of `size`.
pub(super) fn said_on_paper(size: TextSize) -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(size.length(10.)))
        .p(px(size.length(24.)))
        .overflow_hidden()
}

pub(super) fn heading(text: impl Into<SharedString>, size: TextSize) -> impl IntoElement {
    div()
        .text_size(px(size.length(18.)))
        .font_weight(FontWeight::BOLD)
        .child(text.into())
}
