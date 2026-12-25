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

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, EntityInputHandler as _, FocusHandle, Focusable as _,
    SharedString, Subscription, TestSupportExt as _, Window, div, px, rgba,
};
use rweb::doc::Document;
use rweb_flow::fenwick::{ScrollAlign, ScrollAnchor};
use rweb_flow::gpui::DragState;
use rweb_flow::units::Lu;
use rweb_runtime::tab::yield_now;

use super::keys::Dismiss;
use super::theme::{INK, chrome_button};
use super::{BrowserWindow, TabUi, has_focus};
use crate::ai::{AiConversation, AiError, AiEvent, AiPrompt, Ask, AskRefused};
use crate::tab::BrowserTab;
use crate::web::TabKey;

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

/// The field for the next question of a conversation.
pub(super) struct Question {
    pub(super) field: Entity<InputState>,
    _events: Subscription,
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
        self.asked(id, asked, cx)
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
                if self.ask(id, AiPrompt::new(text), cx) {
                    field.update(cx, |s, cx| s.set_value("", window, cx));
                }
            }
            InputEvent::Focus | InputEvent::Blur => {}
        }
    }

    /// The row below the conversation of tab `id`, if it shows one: the field of the next question, what
    /// can be done about the last one, and who gets what of it.
    pub(super) fn render_footer(&self, id: TabKey, cx: &mut Context<Self>) -> Option<AnyElement> {
        let colors = self.colors();
        let conversation = self.tabs.tab(id)?.conversation()?;
        let question = self.ui.get(&id)?.question.as_ref()?;
        let service = conversation.service();
        let goes = format!(
            "Goes to {}, {}: your question",
            service.id().name(),
            service.way()
        );
        let answering = conversation.exchange().streaming().is_some();
        let refused = self.work.get(&id).and_then(|work| work.refused.as_ref());
        let line = |id: &'static str, text: String| {
            let text = SharedString::from(text);
            div()
                .id(id)
                .test_support()
                .aria_label(text.clone())
                .text_size(px(11.))
                .child(text)
        };
        let row = div()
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
                chrome_button("ask-again", "Try again", "Try again", colors)
                    .on_click(cx.listener(move |this, _, _, cx| this.ask_again(id, cx)))
            }))
            .children(answering.then(|| {
                chrome_button("stop-answer", "Stop", "Stop the answer", colors)
                    .on_click(cx.listener(move |this, _, _, cx| this.stop_in(id, cx)))
            }));
        Some(
            div()
                .id("footer")
                .test_support()
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(4.))
                .px(px(8.))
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
                .child(line("question-goes", goes).text_color(colors.faint))
                .into_any_element(),
        )
    }
}
