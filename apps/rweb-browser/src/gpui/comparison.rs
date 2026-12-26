//! What several conversations on screen answered to the same question, side by side: a strip below the
//! stage, which opens to a panel there.
//!
//! What there is to compare, who compared it and what of it is shown is [`Consensus`]' to say. It is
//! shown the squares in each frame and after each move of the stage. The browser compares the answers by
//! their words, and asks nobody for that. A service does it when the user presses the button that names
//! it, says where it is and what it gets.
//!
//! | [`ConsensusState`] | Below the stage |
//! |---|---|
//! | `Hidden` | Nothing: the squares have all the room |
//! | `Ready` | The strip, with the button that opens the panel |
//! | `Open` | The panel, with the comparison |
//! | `Loading` | The panel, with the browser's own until the service has answered |
//!
//! It takes its room from the stage ([`BrowserWindow::comparison_px`]) and lies over no page, so no web
//! view hides for it.
//!
//! # What ends the request
//!
//! It goes on while its task is kept, and that is kept only while the state is `Loading`. So a lock on a
//! square that is compared ends it at once, as do another answer, the panel closed, and a square that
//! leaves the stage.

use std::mem::{Discriminant, discriminant};

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Div, FocusHandle, FontWeight, HighlightStyle, KeyDownEvent, Role,
    ScrollHandle, SharedString, StyledText, Task, TestSupportExt as _, Window, div, point, px,
};

use super::BrowserWindow;
use super::theme::{Colors, chrome_button, goes_on, told};
use crate::bsp::TileRect;
use crate::press::Stood;
use crate::providers::AiService;
use crate::scroll::LINE;
use crate::synthesis::{
    Answerer, ComparedBy, Consensus, ConsensusState, ConsensusSummary, MAX_SUMMARY_ENTRIES,
};
use crate::tabs::ToCompare;
use crate::web::TabKey;

/// How high the strip is, and the first row of the panel, in pixels.
const STRIP_PX: f32 = 36.0;

/// How high the panel is where there is room for it, in pixels.
const PANEL_PX: f32 = 320.0;

/// How much of what the bar leaves of the window either takes at the most.
const MOST_OF_ROOM: f32 = 0.4;

/// How wide the line on what a service gets is at the least, beside the button that asks it, in pixels. With
/// less room than that the button is below the line.
const LINE_PX: f32 = 280.0;

/// How much room there is on the left and on the right of a row, in pixels.
const PAD_PX: f32 = 10.0;

/// How wide a conversation is at the least to have the button in its footer too, in pixels: the field of
/// its next question goes before.
const FOOTER_FROM_PX: f32 = 480.0;

/// What it is called, wherever it is offered.
pub(super) const TITLE: &str = "Compare the Answers";

/// The comparison of the answers on screen, and what the window needs to show it.
pub(super) struct Comparison {
    consensus: Consensus,
    /// The request to the service that compares them, while one does.
    request: Option<Task<()>>,
    /// All of it: whether the focus is in it.
    focus: FocusHandle,
    /// What there is to read, which the keys scroll while it has the focus.
    text: FocusHandle,
    /// The button that closes it.
    close: FocusHandle,
    scroll: ScrollHandle,
    /// The button that has a service compare the answers, behind the line on what that gets: how far the two
    /// are scrolled, and whether the button had the focus in the last frame.
    ask: FocusHandle,
    who: ScrollHandle,
    was_on_ask: bool,
    /// What the service gets that can compare the answers, as the panel says it, and since when.
    gets: Stood<ToCompare>,
    /// The state it was drawn in last.
    drawn: Option<Discriminant<ConsensusState>>,
}

impl Comparison {
    pub(super) fn new(cx: &App) -> Self {
        let stop = || cx.focus_handle().tab_index(1).tab_stop(true);
        Self {
            consensus: Consensus::default(),
            request: None,
            focus: cx.focus_handle().tab_stop(false),
            text: stop(),
            close: stop(),
            scroll: ScrollHandle::new(),
            ask: stop(),
            who: ScrollHandle::new(),
            was_on_ask: false,
            gets: Stood::default(),
            drawn: None,
        }
    }

    /// Whether the panel is open: also while a service compares the answers.
    pub(super) fn is_open(&self) -> bool {
        self.consensus.to_read().is_some()
    }

    /// The state may have moved: a request that it does not wait for any more ends.
    fn moved(&mut self) {
        if !matches!(self.consensus.state(), ConsensusState::Loading { .. }) {
            self.request = None;
        }
    }

    /// Scrolls what there is to read as key `key` scrolls a page: whether it does.
    fn scroll(&self, key: &str) -> bool {
        let line = px(LINE.to_px());
        let page = self.scroll.bounds().size.height - 2. * line;
        let (at, end) = (self.scroll.offset().y, -self.scroll.max_offset().y);
        let to = match key {
            "up" => at + line,
            "down" => at - line,
            "pageup" => at + page,
            "pagedown" => at - page,
            "home" => px(0.),
            "end" => end,
            _ => return false,
        };
        // The next frame draws it no further than it goes.
        self.scroll.set_offset(point(px(0.), to));
        true
    }
}

impl BrowserWindow {
    /// The comparison of the answers on screen.
    pub fn consensus(&self) -> &Consensus {
        &self.comparison.consensus
    }

    /// Compares the answers on screen by their words, or closes the comparison that is open. Nobody is
    /// asked. While no two of the conversations that were asked the same have answered nothing opens.
    pub fn compare_answers(&mut self, cx: &mut Context<Self>) {
        if self.comparison.is_open() {
            self.comparison.consensus.close();
            self.comparison.moved();
        } else {
            self.compare_by_words();
        }
        self.presses.done();
        cx.notify();
    }

    /// Whether that would do anything.
    pub(super) fn can_compare(&self, _: &App) -> bool {
        self.comparison.is_open() || self.tabs.can_compare()
    }

    /// The same, as a command: who used the keyboard for that goes on in what there is to read.
    pub(super) fn compare_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.compare_answers(cx);
        if self.comparison.is_open() && window.last_input_was_keyboard() {
            self.release_native_focus();
            self.focus_is_placed();
            self.take_focus(&self.comparison.text.clone(), window, cx);
        }
    }

    /// Opens the browser's own comparison.
    fn compare_by_words(&mut self) {
        let squares = self.tabs.ai_squares();
        self.comparison.consensus.open(&squares);
        self.comparison.moved();
    }

    /// Shows the comparison the squares on screen: it is of these, and what is of others is gone, with the
    /// request for it. Asked before each frame, and when a move of the stage was made.
    pub(super) fn look_at_answers(&mut self) {
        let squares = self.tabs.ai_squares();
        self.comparison.consensus.look(&squares);
        self.comparison.moved();
    }

    /// Asks the service the user has for that to compare the answers. `told` is what they read that it
    /// gets, and it gets that or is not asked ([`crate::tabs::Tabs::ask_to_compare`]). They did not when that
    /// came only a moment ago: nobody is asked then either.
    fn ask_to_compare(&mut self, told: &ToCompare, cx: &mut Context<Self>) {
        cx.notify();
        let now = cx.background_executor().now();
        if !self.comparison.gets.is_meant(told, now) {
            return;
        }
        let Some(service) = self.comparing_service() else {
            return;
        };
        self.presses.done();
        let secrets = self.services.secrets();
        let consensus = &mut self.comparison.consensus;
        let ask = self
            .tabs
            .ask_to_compare(consensus, service, told, &*secrets);
        let Some(ask) = ask else {
            // The next frame says what there is now, or why the service cannot be asked.
            return self.comparison.moved();
        };
        self.comparison.request =
            self.hear(ask, |w, event| w.comparison.consensus.apply(event), cx);
    }

    /// The service that compares the answers, when the user wants one to.
    fn comparing_service(&self) -> Option<AiService> {
        let registry = &self.services.registry;
        registry.get(registry.ai())?.ai()
    }

    /// The service the panel offers to have the answers compared by, with what it gets for that: while the
    /// panel is open and none is doing it.
    fn who_can_compare(&self) -> Option<(ToCompare, AiService)> {
        if !matches!(
            self.comparison.consensus.state(),
            ConsensusState::Open { .. }
        ) {
            return None;
        }
        let service = self.comparing_service()?;
        Some((self.tabs.to_compare(&service)?, service))
    }

    /// What there is to read begins at its top, whenever it came. The focus stays in the comparison when
    /// what had it there goes with what was shown, and goes back to the active square when the panel
    /// closed. A button that the keyboard comes to is scrolled into sight. Once per frame, before that square
    /// is given the focus.
    pub(super) fn settle_comparison(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_on_ask = self.comparison.ask.is_focused(window);
        if is_on_ask && !self.comparison.was_on_ask {
            // The end of the line is there with it.
            self.comparison.who.scroll_to_item(1);
        }
        self.comparison.was_on_ask = is_on_ask;
        let gets = self.who_can_compare().map(|(gets, _)| gets);
        let time = cx.background_executor().now();
        self.comparison.gets.is_now(gets, time);
        let state = self.comparison.consensus.state();
        let now = discriminant(state);
        let came = matches!(state, ConsensusState::Open { .. });
        if self.comparison.drawn.replace(now) == Some(now) {
            return;
        }
        if came {
            self.comparison.scroll.set_offset(point(px(0.), px(0.)));
        }
        if !self.comparison.focus.contains_focused(window, cx) {
            return;
        }
        if !self.comparison.is_open() {
            self.refocus = true;
        } else if !self.comparison.close.is_focused(window) {
            self.take_focus(&self.comparison.text.clone(), window, cx);
        }
    }

    // --- Rendering ------------------------------------------------------------------------------

    /// How high what is drawn of it is. In a low window it gives way to the squares, and the devtools drawer
    /// below it to both.
    pub(super) fn comparison_px(&self, window: &Window) -> f32 {
        self.comparison_in(self.bar_and_room(window).1)
    }

    /// The same where the bar and the row of find leave this `room`.
    pub(super) fn comparison_in(&self, room: TileRect) -> f32 {
        let most = room.h * MOST_OF_ROOM;
        match self.comparison.consensus.state() {
            ConsensusState::Hidden => 0.0,
            ConsensusState::Ready { .. } => STRIP_PX.min(most),
            ConsensusState::Loading { .. } | ConsensusState::Open { .. } => PANEL_PX.min(most),
        }
    }

    /// The strip or the panel below the stage.
    pub(super) fn render_comparison(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let colors = self.colors();
        let consensus = &self.comparison.consensus;
        let asked = match consensus.state() {
            ConsensusState::Hidden => return None,
            ConsensusState::Ready { asked }
            | ConsensusState::Loading { asked, .. }
            | ConsensusState::Open { asked, .. } => asked,
        };
        let rows = match consensus.to_read() {
            Some(summary) => vec![
                self.render_comparison_head(asked.len(), summary, cx),
                self.render_what_is_compared(summary, cx),
                self.render_who_compares(window, cx),
            ],
            None => vec![self.render_strip(asked, cx)],
        };
        Some(
            div()
                .id("comparison")
                .test_support()
                .role(Role::Group)
                .aria_label("Comparison of the answers")
                .track_focus(&self.comparison.focus)
                .flex_none()
                .h(px(self.comparison_px(window)))
                .overflow_hidden()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(colors.line)
                .text_size(px(12.))
                .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
                .children(rows)
                .into_any_element(),
        )
    }

    fn render_strip(&self, asked: &[Answerer], cx: &mut Context<Self>) -> AnyElement {
        let colors = self.colors();
        let says = match self.tabs.can_compare() {
            true => format!("Asked the same: {}", named(asked)),
            false => "Waiting for two answers".to_owned(),
        };
        row()
            .h(px(STRIP_PX))
            .child(
                chrome_button("compare", TITLE, TITLE, colors)
                    .border_color(colors.line_strong)
                    .on_click(cx.listener(|this, _, _, cx| this.compare_answers(cx))),
            )
            .child(said("comparison-says", says).text_color(colors.faint))
            .into_any_element()
    }

    /// What it is, of whose answers, and the way out of it. `asked` is how many were asked the same.
    fn render_comparison_head(
        &self,
        asked: usize,
        summary: &ConsensusSummary,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = self.colors();
        let (answered, names) = (summary.compared.len(), named(&summary.compared));
        let says = match answered < asked {
            true => format!("{answered} of {asked} answers: {names}"),
            false => names,
        };
        let title = div().flex_none().font_weight(FontWeight::BOLD).child(TITLE);
        row()
            .flex_none()
            .h(px(STRIP_PX))
            .child(title)
            .child(
                said("comparison-says", says)
                    .flex_1()
                    .text_color(colors.faint),
            )
            .child(
                chrome_button("comparison-close", "Close", "Close the comparison", colors)
                    .track_focus(&self.comparison.close)
                    .on_click(cx.listener(|this, _, _, cx| this.compare_answers(cx))),
            )
            .into_any_element()
    }

    /// How the answers were compared, and what came of it: it scrolls in what it has.
    fn render_what_is_compared(
        &self,
        summary: &ConsensusSummary,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let colors = self.colors();
        let (how, [all, not_all], [no_shared, no_differing]) = match summary.by {
            ComparedBy::Words => (
                "Compared by their words, on this computer. The same thing said in other words shows \
                 as different."
                    .to_owned(),
                ["In all answers, nearly word for word", "Not in all answers"],
                ["No sentence is in all of them.", "Nothing shows as different."],
            ),
            ComparedBy::Provider(id) => {
                let service = self.services.registry.get(id).and_then(|spec| spec.ai());
                let way = service.map(|service| format!(", {}", service.way()));
                (
                    format!("Compared by {}{}.", id.name(), way.unwrap_or_default()),
                    ["What all say", "Where they differ"],
                    ["It named nothing.", "It named nothing."],
                )
            }
        };
        let shared = summary.shared.iter();
        let shared = shared.map(|text| (named(&summary.compared), text.as_str()));
        let differing = summary.differing.iter();
        let differing = differing.map(|difference| {
            let of = difference.by.map(|by| by.to_string());
            (of.unwrap_or_default(), difference.text.as_str())
        });
        let instead = summary.instead.as_ref().map(|why| {
            let line = said_in_full("comparison-instead", format!("{why}."));
            line.flex_none().text_color(colors.error)
        });
        div()
            .id("comparison-text")
            .test_support()
            .role(Role::Group)
            .aria_label("What was compared")
            .track_focus(&self.comparison.text)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.comparison.scroll)
            .border_1()
            .focus_visible(|s| s.border_color(colors.text))
            .on_any_mouse_down(|_, window, _| window.prevent_default())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let key = &event.keystroke;
                if !key.modifiers.modified() && this.comparison.scroll(&key.key) {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(9.))
            .pb(px(6.))
            .children(instead)
            .child(
                said_in_full("comparison-how", how)
                    .flex_none()
                    .text_color(colors.faint),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(16.))
                    .child(column("shared", all, no_shared, shared.collect(), colors))
                    .child(column(
                        "differs",
                        not_all,
                        no_differing,
                        differing.collect(),
                        colors,
                    )),
            )
            .into_any_element()
    }

    /// The service that can compare the answers, and what it gets for that; or the one that does. All that
    /// it gets is there to read, on as many lines as that takes: what is compared gives way to it. Where
    /// there is not room enough all the same it scrolls, and who comes to the button came past the line.
    fn render_who_compares(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let colors = self.colors();
        let row = row()
            .id("comparison-who")
            .test_support()
            .flex_wrap()
            .gap_y(px(4.))
            .py(px(4.))
            .min_h(px(STRIP_PX))
            .overflow_y_scroll()
            .track_scroll(&self.comparison.who)
            .border_t_1()
            .border_color(colors.line);
        let room = self.bar_and_room(window).1.w - 2.0 * PAD_PX;
        let goes = |service: &AiService, text: String| {
            // Where it goes stands out from the rest, and what is said behind that: what can be quoted there.
            let style = HighlightStyle {
                color: Some(colors.text.into()),
                ..Default::default()
            };
            let way = text.find(service.way());
            let way = way.map(|at| (at..text.len(), style));
            let text = SharedString::from(text);
            told(div().id("comparison-goes").test_support(), text.clone())
                .flex_1()
                .min_w(px(LINE_PX.min(room)))
                .whitespace_normal()
                .text_color(colors.faint)
                .child(StyledText::new(text).with_highlights(way))
        };
        if let Some(service) = self.comparison.consensus.asks() {
            let (who, way) = (service.id().name(), service.way());
            let stop = chrome_button("stop-comparing", "Stop", "Stop the comparison", colors)
                .border_color(colors.line_strong)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.compare_by_words();
                    this.presses.done();
                    cx.notify();
                }));
            return row
                .child(goes(service, format!("{who} compares the answers, {way}.")))
                .child(stop)
                .into_any_element();
        }
        let Some((told, service)) = self.who_can_compare() else {
            return row.into_any_element();
        };
        let says = format!("Ask {} to compare", service.id().name());
        let gets = told.says(&service);
        let ask = chrome_button("ask-to-compare", says.clone(), says, colors)
            .track_focus(&self.comparison.ask)
            .border_color(colors.line_strong)
            .on_click(cx.listener(move |this, event, _, cx| {
                // The second click of a double click is for what the first one was on.
                if !goes_on(event) {
                    this.ask_to_compare(&told, cx);
                }
            }));
        // It is at the right, behind what its service gets, or below that where they are not on one line. At
        // the left was the button that opened all this.
        row.child(goes(&service, gets))
            .child(div().flex_none().ml_auto().child(ask))
            .into_any_element()
    }

    /// The button for the comparison in the footer of the conversation in tab `id`, `width` pixels wide:
    /// where that is one of those that were asked the same, and wide enough. The strip has it always.
    pub(super) fn compare_button(
        &self,
        id: TabKey,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if width < FOOTER_FROM_PX || !self.comparison.consensus.is_about(id) {
            return None;
        }
        let colors = self.colors();
        let button = chrome_button("compare-open", TITLE, TITLE, colors)
            .border_color(colors.line_strong)
            .when(self.comparison.is_open(), |d| d.bg(colors.line))
            .aria_expanded(self.comparison.is_open())
            .on_click(cx.listener(|this, _, _, cx| this.compare_answers(cx)));
        Some(button.into_any_element())
    }
}

/// The names of `answers`.
fn named(answers: &[Answerer]) -> String {
    let names: Vec<String> = answers.iter().map(Answerer::to_string).collect();
    names.join(", ")
}

/// A row of the browser's below the stage.
fn row() -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .px(px(PAD_PX))
}

/// Element `id`, which says `text` on one line, as much of it as there is room for.
fn said(
    id: &'static str,
    text: String,
) -> impl StatefulInteractiveElement + Styled + ParentElement + IntoElement {
    said_in_full(id, text).truncate()
}

/// Element `id`, which says all of `text`, on as many lines as that takes.
fn said_in_full(
    id: &'static str,
    text: String,
) -> impl StatefulInteractiveElement + Styled + ParentElement + IntoElement {
    let text = SharedString::from(text);
    told(div().id(id).test_support(), text.clone())
        .min_w_0()
        .whitespace_normal()
        .child(text)
}

/// A column of the comparison under `title`: each of `entries` is whose it is and what it says, or `none`
/// when there are none. The words are a service's, so whose they are stands above them in the browser's own
/// ink.
fn column(
    id: &'static str,
    title: &'static str,
    none: &'static str,
    entries: Vec<(String, &str)>,
    colors: Colors,
) -> AnyElement {
    let heading = said_whole(title).font_weight(FontWeight::BOLD);
    let note = |text: String| said_whole(text).text_color(colors.faint);
    let is_empty = entries.is_empty();
    let is_full = entries.len() >= MAX_SUMMARY_ENTRIES;
    let entries = entries.into_iter().enumerate().map(|(n, (of, text))| {
        let text = SharedString::from(text.to_owned());
        let label = match of.is_empty() {
            true => text.clone(),
            false => format!("{of}: {text}").into(),
        };
        div()
            .id((id, n))
            .test_support()
            .role(Role::Paragraph)
            .aria_label(label)
            .pl(px(8.))
            .border_l_1()
            .border_color(colors.line_strong)
            .flex()
            .flex_col()
            .children((!of.is_empty()).then(|| note(of).text_size(px(11.))))
            .child(said_whole(text).text_size(px(13.)))
    });
    div()
        .id(id)
        .test_support()
        .role(Role::Group)
        .aria_label(title)
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(heading)
        .children(entries)
        .children(is_empty.then(|| note(none.to_owned())))
        .children(is_full.then(|| {
            let says = format!("No more than {MAX_SUMMARY_ENTRIES} show here.");
            said("full", says).flex_none().text_color(colors.faint)
        }))
        .into_any_element()
}

/// `text` on as many lines as it takes.
fn said_whole(text: impl Into<SharedString>) -> Div {
    div().min_w_0().whitespace_normal().child(text.into())
}
