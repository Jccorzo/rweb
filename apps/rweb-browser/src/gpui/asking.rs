//! A conversation with an AI service in the window: the request of each question and what ends it, the
//! document it is drawn as, and below that the field of the next question.
//!
//! What may be asked and what goes with it is [`crate::tabs::Tabs`]' to decide, and the conversation keeps
//! what was said ([`AiConversation`]). The window sends the [`Ask`] it gets and hands back what comes of
//! it. It never looks at whether an answer is still wanted: the conversation says so
//! ([`crate::tabs::Tabs::apply_answer`]).
//!
//! # What ends a request
//!
//! A request goes on while its task is kept ([`TabWork::answer`](super::TabWork)), and ends with it.
//!
//! | What happens | What ends the request |
//! |---|---|
//! | The tab is closed | What runs for it goes at once |
//! | Another question, or the last one again | The next request takes its place, or none does when there is no key for it |
//! | The user stops the answer | [`BrowserWindow::stop`] |
//! | An address is opened in the tab | The navigation takes the place of the conversation |
//! | The window goes | Its tasks go with it |
//! | The answer is over, or past what is kept of one | The conversation takes no more |
//!
//! In the bar, behind another desk and locked it goes on, and what came is drawn once the square is on
//! screen again. After a failure nothing is asked again unless the user does it.
//!
//! # What goes with a question
//!
//! Below a conversation is a chip for each square beside it, which says whether its text goes with the
//! next question and leaves it out or takes it in again, and one line about who gets what. Both are
//! made of the same answer of the models ([`crate::tabs::Tabs::chips`]), for which nothing is read.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Entity, EntityInputHandler as _, FocusHandle,
    Focusable as _, ScrollHandle, SharedString, Subscription, TestSupportExt as _, Window, div, px,
    rgba,
};
use rweb::doc::Document;
use rweb_flow::fenwick::{ScrollAlign, ScrollAnchor};
use rweb_flow::gpui::DragState;
use rweb_flow::units::Lu;
use rweb_runtime::tab::yield_now;

use super::keys::Dismiss;
use super::theme::{Colors, INK, Icon, chrome_button, icon, of_chrome};
use super::{BrowserWindow, TabUi, has_focus};
use crate::ai::{self, AiConversation, AiError, AiEvent, AiPrompt, Ask, AskRefused};
use crate::desks::StageMove;
use crate::providers::AiService;
use crate::tab::BrowserTab;
use crate::tabs::{Chip, ChipState, Goes};
use crate::web::TabKey;

/// How high the footer of a conversation is at the least, in pixels: its field is in it.
const FOOTER_PX: f32 = 45.0;

/// How much room there is on the left and on the right of what is in it.
const FOOTER_PAD_PX: f32 = 8.0;

/// How wide the chip of a square below a conversation is at most, and how high it is, in pixels.
const CHIP_WIDE_PX: f32 = 260.0;
const CHIP_PX: f32 = 20.0;

/// The room between two chips.
const CHIP_GAP_PX: f32 = 4.0;

/// How high all of the chips are at most: two rows of them. More of them scroll.
const CHIPS_PX: f32 = 2.0 * CHIP_PX + CHIP_GAP_PX;

/// The conversation in a tab's document view, as it was drawn there last.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Talk {
    /// How far it had come ([`crate::tab::Revision`]).
    at: u64,
    /// The block that is the heading of its last question.
    question: Option<usize>,
    /// The view is on its way to that heading: there was not enough below it yet to have it at the top.
    on_its_way: bool,
}

/// The field for the next question of a conversation, and what the chips below it are drawn with.
pub(super) struct Question {
    pub(super) field: Entity<InputState>,
    /// How far the chips are scrolled, where there is little room for them.
    scroll: ScrollHandle,
    /// What has the focus while the chip of a square does.
    chips: RefCell<HashMap<TabKey, FocusHandle>>,
    /// Which of them had it when they were drawn last.
    chip_seen: Cell<Option<TabKey>>,
    _events: Subscription,
}

impl Question {
    /// What has the focus while the chip of each of `chips` does. One that the keyboard brought it to is
    /// scrolled into sight, once, so that who scrolls on after that can.
    fn chip_focus(&self, chips: &[Chip], window: &Window, cx: &App) -> Vec<FocusHandle> {
        let mut held = self.chips.borrow_mut();
        held.retain(|square, _| chips.iter().any(|chip| chip.tab == *square));
        let made = || cx.focus_handle().tab_index(1).tab_stop(true);
        let of = |chip: &Chip| held.entry(chip.tab).or_insert_with(made).clone();
        let focus: Vec<_> = chips.iter().map(of).collect();
        let at = focus.iter().position(|focus| focus.is_focused(window));
        let seen = at.and_then(|at| chips.get(at)).map(|chip| chip.tab);
        if self.chip_seen.replace(seen) != seen
            && let Some(at) = at
        {
            self.scroll.scroll_to_item(at);
        }
        focus
    }
}

impl TabUi {
    /// Shows `conversation` in the document view, when it moved since it was drawn there last: `at` says
    /// how far it is.
    ///
    /// A new question goes to the top of the view, as soon as there is enough below it for that and
    /// unless the user scrolls meanwhile. Else nothing that comes moves what the user reads.
    pub(super) fn show_conversation(
        &mut self,
        conversation: &AiConversation,
        at: u64,
        cx: &mut App,
    ) {
        let drawn = self.talk;
        if drawn.is_none() {
            // Whatever the view showed was of a page.
            self.no_page();
            self.clear_document(cx);
        }
        if drawn.is_some_and(|talk| talk.at == at) {
            return;
        }
        let drawn = drawn.unwrap_or_default();
        self.document.update(cx, |d, cx| {
            if *d.drag_state() != DragState::Idle {
                // The user selects in it, or clicks a link: another document would end that. The release
                // draws again.
                return;
            }
            let (document, question) = conversation.drawn();
            let flow = d.flow();
            let is_at_end = flow.scroll_offset() >= flow.virtualizer().max_scroll();
            let goes_on = drawn.on_its_way && is_at_end;
            let to = question.filter(|_| goes_on || question != drawn.question);
            let place = flow.anchor();
            d.set_document(document, cx);
            let flow = d.flow_mut();
            let anchor = to.map_or(place, |block| ScrollAnchor {
                block,
                offset: Lu::ZERO,
            });
            // Also where nothing goes anywhere: an open find goes to its match again with each document,
            // and one that got longer may be taken for a shorter one until it is laid out.
            flow.reveal(anchor.block, anchor.offset, Lu::ZERO, ScrollAlign::Top);
            let is_above = |block| flow.scroll_offset() < flow.virtualizer().block_top(block);
            self.talk = Some(Talk {
                at,
                question,
                on_its_way: to.is_some_and(is_above),
            });
        });
    }

    /// The tab shows no conversation any more: what it said does not show for a moment in what comes,
    /// and what was selected in it is not selected there.
    pub(super) fn leave_conversation(&mut self, cx: &mut App) {
        if self.talk.take().is_some() {
            self.clear_document(cx);
        }
    }

    fn clear_document(&mut self, cx: &mut App) {
        self.document.update(cx, |d, cx| {
            d.set_document(Document::new(), cx);
        });
    }

    /// The field for the next question, if it has the focus.
    pub(super) fn question_focused(&self, window: &Window, cx: &App) -> Option<FocusHandle> {
        let field = &self.question.as_ref()?.field;
        has_focus(field, window, cx).then(|| field.focus_handle(cx))
    }
}

impl BrowserWindow {
    // --- Asking --------------------------------------------------------------------------------

    /// Asks `prompt` in the conversation of tab `id`, as the user's next question. Returns whether the
    /// conversation has it now: also when there is no key for its service, which it says. When it does
    /// not take the question, the footer says why.
    pub(super) fn ask(&mut self, id: TabKey, prompt: AiPrompt, cx: &mut Context<Self>) -> bool {
        let secrets = self.services.secrets();
        let asked = self.tabs.ask(id, prompt, &*secrets);
        let taken = self.asked(id, asked, cx);
        if let Some(ui) = self.ui.get_mut(&id).filter(|_| taken) {
            ui.unread.clear();
        }
        taken
    }

    /// The same for `text`, with the text of the squares beside it ([`crate::tabs::Tabs::follow_up`]).
    fn follow_up(&mut self, id: TabKey, text: &str, cx: &mut Context<Self>) -> bool {
        let secrets = self.services.secrets();
        let (asked, unread) = match self.tabs.follow_up(id, text, &*secrets) {
            Ok((ask, unread)) => (Ok(ask), unread),
            Err(why) => (Err(why), Vec::new()),
        };
        let taken = self.asked(id, asked, cx);
        if let Some(ui) = self.ui.get_mut(&id).filter(|_| taken) {
            ui.unread = unread;
        }
        taken
    }

    /// Opens another conversation with the service of the one in tab `id`, which takes no more questions
    /// ([`crate::tabs::Tabs::start_another`]).
    fn start_another(&mut self, id: TabKey, cx: &mut Context<Self>) {
        let before = self.before();
        let launched = self.tabs.start_another(id);
        if let Err(why) = self.opened(launched, before, cx) {
            self.say(id, why, cx);
        }
    }

    /// Says `why` on the notice line of square `id`: something the user wanted there did not happen.
    fn say(&mut self, id: TabKey, why: String, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.tab_mut(id) {
            tab.set_notice(why);
        }
        cx.notify();
    }

    /// The button that stops the answer in tab `id` was pressed, or the load of its page.
    pub(super) fn stop_pressed(
        &mut self,
        id: TabKey,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stop_in(id, cx);
        self.go_on_in_field(id, event, window, cx);
    }

    /// The button that asks the last question in tab `id` again was pressed.
    pub(super) fn again_pressed(
        &mut self,
        id: TabKey,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask_again(id, cx);
        let conversation = self.tabs.tab(id).and_then(BrowserTab::conversation);
        // Else the button is still there.
        if conversation.is_some_and(|conversation| !conversation.can_retry()) {
            self.go_on_in_field(id, event, window, cx);
        }
    }

    /// A button about the answer in tab `id` goes with this press of it: who used the keyboard for that,
    /// and so had the focus on it, goes on in the field of the next question.
    fn go_on_in_field(
        &mut self,
        id: TabKey,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let question = self.ui.get(&id).and_then(|ui| ui.question.as_ref());
        if let (ClickEvent::Keyboard(_), Some(question)) = (event, question) {
            let field = question.field.focus_handle(cx);
            self.take_focus(&field, window, cx);
        }
    }

    /// Asks the last question in the conversation of tab `id` again, when it has no answer and none is on
    /// its way ([`AiConversation::can_retry`]).
    pub(super) fn ask_again(&mut self, id: TabKey, cx: &mut Context<Self>) {
        let conversation = self.tabs.tab(id).and_then(BrowserTab::conversation);
        if conversation.is_some_and(AiConversation::can_retry) {
            let secrets = self.services.secrets();
            let asked = self.tabs.retry(id, &*secrets);
            self.asked(id, asked, cx);
        }
    }

    fn asked(
        &mut self,
        id: TabKey,
        asked: Result<Ask, AskRefused>,
        cx: &mut Context<Self>,
    ) -> bool {
        let refused = match asked {
            Ok(ask) => {
                self.hear_answer(id, ask, cx);
                None
            }
            Err(AskRefused::Unconfigured(_)) => {
                // The question took the place of the one before, and what was on its way for that ends.
                if let Some(work) = self.work.get_mut(&id) {
                    work.answer = None;
                }
                None
            }
            Err(why) => Some(why),
        };
        let taken = refused.is_none();
        if let Some(work) = self.work_of(id) {
            work.refused = refused;
        }
        cx.notify();
        taken
    }

    /// Sends `ask`, and has what comes of it added to the conversation of tab `id` as long as that takes
    /// it. The request before it, if one is under way, ends.
    fn hear_answer(&mut self, id: TabKey, ask: Ask, cx: &mut Context<Self>) {
        let generation = ask.generation();
        let mut stream = match self.services.net() {
            Ok(net) => ask.send(&*net),
            Err(why) => {
                let error = AiError::Network(why);
                let failed = AiEvent::Failed { generation, error };
                self.tabs.apply_answer(id, failed);
                return;
            }
        };
        let task = cx.spawn(async move |this, cx| {
            while let Some(event) = stream.next().await {
                let takes_more = this.update(cx, |w, cx| {
                    cx.notify();
                    w.tabs.apply_answer(id, event)
                });
                if !takes_more.unwrap_or(false) {
                    return;
                }
                // The window draws what came before the next part is taken.
                yield_now().await;
            }
        });
        if let Some(work) = self.work_of(id) {
            work.answer = Some(task);
        }
    }

    // --- The field of the next question ----------------------------------------------------------

    /// Makes the field of the next question for each tab that shows a conversation, and drops that of one
    /// that does not any more.
    pub(super) fn ensure_questions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for (id, ui) in &mut self.ui {
            let id = *id;
            let conversation = self.tabs.tab(id).and_then(BrowserTab::conversation);
            let Some(service) = conversation.map(AiConversation::provider) else {
                ui.question = None;
                continue;
            };
            if ui.question.is_none() {
                let ask = format!("Ask {}", service.name());
                let field = cx.new(|cx| InputState::new(window, cx).placeholder(ask));
                let events = cx.subscribe_in(&field, window, move |this, field, ev, window, cx| {
                    this.on_question_event(id, field, ev, window, cx)
                });
                ui.question = Some(Question {
                    field,
                    scroll: ScrollHandle::new(),
                    chips: RefCell::default(),
                    chip_seen: Cell::default(),
                    _events: events,
                });
            }
        }
    }

    /// An event of the field of the next question in tab `id`.
    fn on_question_event(
        &mut self,
        id: TabKey,
        field: &Entity<InputState>,
        ev: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            InputEvent::Change => {
                // It was of what the field had before.
                if let Some(work) = self.work.get_mut(&id) {
                    work.refused = None;
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                let composing = |s: &mut InputState, cx: &mut Context<InputState>| {
                    s.marked_text_range(window, cx).is_some()
                };
                if field.update(cx, composing) {
                    // It says that what an input method composes is as it is to be.
                    self.end_composition(window, cx);
                    return;
                }
                let text = field.read(cx).value().to_string();
                if self.follow_up(id, &text, cx) {
                    field.update(cx, |s, cx| s.set_value("", window, cx));
                }
            }
            InputEvent::Focus | InputEvent::Blur => {}
        }
    }

    /// What is below the conversation of tab `id`, `width` pixels wide, if it shows one: the field of the next question, what can
    /// be done about the last one, the squares beside it, and who gets what. Where the square is low the
    /// conversation gives way to it, then the squares scroll in one row, then the lines go. The field is
    /// always there.
    pub(super) fn render_footer(
        &self,
        id: TabKey,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let colors = self.colors();
        let conversation = self.tabs.tab(id)?.conversation()?;
        let ui = self.ui.get(&id)?;
        let question = ui.question.as_ref()?;
        let service = conversation.service().id().name();
        let chips = self.tabs.chips(id, &ui.unread);
        let goes = self.tabs.goes(id, &chips);
        let who = who_gets_what(conversation.service(), &goes);
        let answering = conversation.exchange().streaming().is_some();
        let work = self.work.get(&id);
        // What it says of every question holds until it takes one again, and what it said of the last one
        // until the user types.
        let goes_no_further = goes.is_err();
        let said = work.and_then(|work| work.refused.clone());
        let said = said.filter(|why| !matches!(why, AskRefused::Full | AskRefused::Locked));
        let refused = goes.err().or(said);
        let link = work.and_then(|work| Some(work.hover.as_ref()?.0.as_str()));
        let line = |id: &'static str, text: String| {
            let text = SharedString::from(text);
            div()
                .id(id)
                .test_support()
                .aria_label(text.clone())
                .min_h_0()
                .overflow_hidden()
                .text_size(px(11.))
                .child(text)
        };
        let row = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .id("question")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    // A field is paper in both looks.
                    .text_color(rgba(INK))
                    .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                    .child(Input::new(&question.field)),
            )
            .children(conversation.can_retry().then(|| {
                chrome_button("ask-again", "Try again", "Try again", colors).on_click(cx.listener(
                    move |this, event, window, cx| this.again_pressed(id, event, window, cx),
                ))
            }))
            .children(answering.then(|| {
                chrome_button("stop-answer", "Stop", "Stop the answer", colors).on_click(
                    cx.listener(move |this, event, window, cx| {
                        this.stop_pressed(id, event, window, cx)
                    }),
                )
            }))
            .children(goes_no_further.then(|| {
                let says = format!("Start another conversation with {service}");
                chrome_button("start-another", "Start another", says, colors)
                    .border_color(colors.line_strong)
                    .on_click(cx.listener(move |this, _, _, cx| this.start_another(id, cx)))
            }));
        let focus = question.chip_focus(&chips, window, cx);
        let beside = (!chips.is_empty()).then(|| {
            let chips = chips.into_iter().zip(focus);
            let widest = CHIP_WIDE_PX.min(width - 2. * FOOTER_PAD_PX);
            div()
                .id("chips")
                .test_support()
                .flex_shrink(1000.)
                // One row of them.
                .min_h(px(CHIP_PX))
                .max_h(px(CHIPS_PX))
                .overflow_y_scroll()
                .track_scroll(&question.scroll)
                .flex()
                .flex_row()
                .flex_wrap()
                .content_start()
                .gap(px(CHIP_GAP_PX))
                .children(
                    chips.map(|(chip, focus)| render_chip(id, chip, focus, widest, colors, cx)),
                )
        });
        // The one takes the room of the other, so that nothing moves away under the pointer.
        let goes = line("question-goes", who).text_color(colors.faint);
        let says = div()
            .relative()
            .min_h_0()
            .overflow_hidden()
            .child(goes.when(link.is_some(), |line| line.invisible()))
            .children(link.and_then(|href| link_line(href, colors)));
        Some(
            div()
                .id("footer")
                .test_support()
                .min_h(px(FOOTER_PX))
                .overflow_hidden()
                .flex()
                .flex_col()
                .gap(px(6.))
                .px(px(FOOTER_PAD_PX))
                .py(px(6.))
                .border_t_1()
                .border_color(colors.line)
                .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
                // Everything that can be open went before this.
                .on_action(cx.listener(move |this, _: &Dismiss, window, cx| {
                    if let Some(ui) = this.ui.get(&id) {
                        this.take_focus(&ui.document.focus_handle(cx), window, cx);
                    }
                }))
                .child(row)
                .children(
                    refused.map(|why| {
                        line("question-refused", why.to_string()).text_color(colors.error)
                    }),
                )
                .children(beside)
                .child(says)
                .into_any_element(),
        )
    }
}

/// Who gets what of the next question in a conversation with `service`: in the browser's own words and
/// numbers alone.
fn who_gets_what(service: &AiService, goes: &Result<Goes, AskRefused>) -> String {
    let (who, way) = (service.id().name(), service.way());
    let Ok(goes) = goes else {
        return format!("Nothing goes to {who} now");
    };
    let question = match goes.questions {
        0 | 1 => "your question".to_owned(),
        n => format!("your {n} questions"),
    };
    let along = match goes.squares {
        0 => "nothing else".to_owned(),
        1 => "the text of 1 square".to_owned(),
        n => format!("the text of {n} squares"),
    };
    format!("Goes to {who} {way}: {question} and {along}")
}

/// Where the link `href` of an answer leads, on one line over all of the element it is in: the site in
/// full, and the path without its middle where there is no room for all of it. What the user reads of it is
/// the address itself, and not what the service calls it.
fn link_line(href: &str, colors: Colors) -> Option<AnyElement> {
    let address = ai::address_of_link(href).ok()?;
    let path = SharedString::from(ai::seen(&address.path));
    let origin = SharedString::from(address.origin);
    Some(
        div()
            .id("link-leads")
            .test_support()
            .aria_label(SharedString::from(format!("{origin}{path}")))
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .flex_row()
            .text_size(px(11.))
            .text_color(colors.text)
            .whitespace_nowrap()
            // The end of a name says whose it is: that is the last to go.
            .child(
                div()
                    .id("link-site")
                    .test_support()
                    .flex_shrink(1.)
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis_start()
                    .child(origin),
            )
            .child(
                div()
                    .id("link-path")
                    .test_support()
                    .flex_shrink(100_000.)
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis_middle()
                    .child(path),
            )
            .into_any_element(),
    )
}

/// `chip`, a square beside the conversation of tab `reader`, `widest` pixels wide at most, which has `focus`
/// while the keyboard is on it. Its title is what its page makes of it, so
/// what the browser says of it stands apart: before all of it for who cannot see it, and behind it in
/// its own ink.
fn render_chip(
    reader: TabKey,
    chip: Chip,
    focus: FocusHandle,
    widest: f32,
    colors: Colors,
    cx: &mut Context<BrowserWindow>,
) -> AnyElement {
    let (says, state) = match chip.state {
        ChipState::Goes => ("Goes along", None),
        ChipState::Muted => ("Left out", Some("left out")),
        ChipState::HoldsMuted => (
            "Left out, for it was told of a square that is",
            Some("told of one left out"),
        ),
        ChipState::Locked => ("Locked", Some("locked")),
        ChipState::NoText => ("No text to go along", Some("no text")),
    };
    let square = chip.tab;
    let of = chip.host.as_ref().map(|host| format!(", {host}"));
    let label = format!("{says}: {}{}", chip.title, of.unwrap_or_default());
    let goes = chip.state == ChipState::Goes;
    let part = |id: &'static str, text: SharedString| {
        let part = div().id(id).test_support().aria_label(text.clone());
        part.min_w_0().truncate().child(text)
    };
    let element = div()
        .id(("chip", square))
        .test_support()
        .aria_label(SharedString::from(label))
        .h(px(CHIP_PX))
        .max_w(px(widest))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.))
        .px(px(7.))
        .rounded(px(CHIP_PX / 2.))
        .border_1()
        .border_color(if goes {
            colors.line_strong
        } else {
            colors.line
        })
        .text_size(px(11.))
        .text_color(if goes { colors.text } else { colors.faint })
        .children((chip.state == ChipState::Locked).then(|| icon(Icon::Shield { on: true })))
        .child(part("chip-title", chip.title.into()))
        .children((chip.host).map(|host| part("chip-host", host.into()).text_color(colors.faint)))
        .children(state.map(|state| part("chip-state", state.into()).flex_none().italic()));
    match chip.state {
        // Nothing that is done to it here changes anything.
        ChipState::Locked | ChipState::HoldsMuted => element
            .border_dashed()
            .border_color(colors.line_strong)
            .into_any_element(),
        ChipState::Goes | ChipState::Muted | ChipState::NoText => of_chrome(element, colors)
            .track_focus(&focus)
            .hover(move |s| s.bg(colors.line))
            .on_click(cx.listener(move |this, _, _, cx| {
                // The stage may have changed under a press.
                let _ = this.apply_stage(StageMove::ToggleContext { reader, square }, cx);
            }))
            .into_any_element(),
    }
}
