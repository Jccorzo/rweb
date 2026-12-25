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
//!
//! # A selected passage
//!
//! Over a document, that of a page or a conversation, are two buttons while a passage of it is selected:
//! one asks an AI service about it, and one looks for it ([`crate::offer`] says where they are). Of a
//! square that is off limits ([`crate::tabs::Tabs::is_off_limits`]) the selection is not read, not even
//! to see whether it is a passage: a line in their place says that nothing of it goes anywhere. The
//! models are asked again when a button is pressed, so what was locked since the last frame stays here.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::Duration;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, ClickEvent, Context, DispatchPhase, Element, ElementId, Entity,
    EntityInputHandler as _, FocusHandle, Focusable as _, GlobalElementId, InspectorElementId,
    LayoutId, MouseButton, MouseUpEvent, Pixels, Position, ScrollHandle, SharedString, Style,
    Subscription, TestSupportExt as _, Window, canvas, div, point, px, relative, rgba, size,
};
use rweb::doc::Document;
use rweb_flow::fenwick::{ScrollAlign, ScrollAnchor};
use rweb_flow::gpui::{DocumentFlow, DragState};
use rweb_flow::selection::{DocPos, SelectionRange};
use rweb_flow::units::{Lu, Rect};
use rweb_runtime::tab::yield_now;

use super::keys::Dismiss;
use super::theme::{Colors, INK, Icon, chrome_button, icon, of_chrome};
use super::{BrowserWindow, TabUi, has_focus};
use crate::ai::{self, AiConversation, AiError, AiEvent, AiPrompt, Ask, AskRefused};
use crate::bsp::TileRect;
use crate::desks::StageMove;
use crate::offer;
use crate::providers::{AiService, ProviderId};
use crate::synthesis::ContextRefused;
use crate::tab::BrowserTab;
use crate::tabs::{Chip, ChipState, Goes, NotLaunched};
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

/// The most bytes of a selection that is looked at to see whether it is a passage: one that is longer is
/// none, whatever of it shows.
const MAX_MEASURED_BYTES: usize = 8 * 1024;

/// The conversation in a tab's document view, as it was drawn there last.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Talk {
    /// How far it had come ([`crate::tab::Revision`]).
    at: u64,
    /// The block its last question begins with.
    question: Option<usize>,
    /// The view is on its way to that block: there was not enough below it yet to have it at the top.
    on_its_way: bool,
    /// Where its reader was left.
    left_at: ScrollAnchor,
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
            let place = flow.anchor();
            // What is below the view may have taken room from it since, or given it some.
            let stayed = is_at_end || place == drawn.left_at;
            let goes_on = drawn.on_its_way && stayed;
            let to = question.filter(|_| goes_on || question != drawn.question);
            if let Some(question) = question.filter(|_| question != drawn.question) {
                // What a new question changes before it goes first. Of both at once the view would take all
                // that is between them for new, and what is selected there would not be any more.
                let mut before = document.clone();
                before.blocks.truncate(question);
                d.set_document(before, cx);
            }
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
                left_at: flow.anchor(),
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
        let typed = !question.field.read(cx).value().trim().is_empty();
        // That it is full is said below, with what can be done about it.
        let stands = Some(conversation.standing());
        let stands = stands.filter(|stands| *stands != ai::Standing::Full);
        let stands =
            stands.and_then(|stands| stands.says(conversation.service(), Duration::ZERO, typed));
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
                .children(stands.map(|says| line("answer-stands", says).text_color(colors.text)))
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

    // --- A selected passage ----------------------------------------------------------------------

    /// What is offered for the selection in the document that tab `id` shows, if anything is.
    fn offer(&self, id: TabKey, cx: &App) -> Option<Offer> {
        let ui = self.ui.get(&id)?;
        let document = ui.document.read(cx);
        let is_still = *document.drag_state() == DragState::Idle && !self.drag.is_moving();
        document.flow().selection().non_empty()?;
        if !is_still || ui.offer_taken {
            return None;
        }
        // Before anything of it is read.
        if self.tabs.is_off_limits(id) {
            return Some(Offer::Locked);
        }
        self.has_passage(id, cx).then(|| Offer::Passage {
            ask: self.asks_at(id).map(|(_, service)| service),
            search: self.services.registry.search(),
        })
    }

    /// Whether a passage is selected in the document that tab `id` shows, which can go to a service. The
    /// models have it read ([`crate::tabs::Tabs::has_passage`]).
    fn has_passage(&self, id: TabKey, cx: &App) -> bool {
        let ui = self.ui.get(&id).filter(|ui| ui.shows_document());
        let flow = ui.map(|ui| ui.document.read(cx).flow());
        let range = flow.and_then(|flow| flow.selection().non_empty());
        let (Some(flow), Some(range)) = (flow, range) else {
            return false;
        };
        self.tabs.has_passage(id, || {
            let blocks = flow.index().blocks.iter().enumerate();
            let blocks = blocks.take(range.end().block + 1).skip(range.start().block);
            let mut length = 0;
            for (block, flat) in blocks {
                let part = range.block_range(block, flat.text.len() as u32);
                length += part.map_or(0, |part| part.len());
                if length > MAX_MEASURED_BYTES {
                    return String::new();
                }
            }
            flow.selected_passage()
        })
    }

    /// Where a question about a passage of tab `id` goes, and to which service
    /// ([`crate::tabs::Tabs::ask_place`]): what the button says, and what it does.
    fn asks_at(&self, id: TabKey) -> Option<(Option<TabKey>, ProviderId)> {
        self.tabs.ask_place(id, &self.services.registry)
    }

    /// Whether the user can ask about what is selected in the active square.
    pub(super) fn can_ask_selection(&self, cx: &App) -> bool {
        let id = self.front();
        id.is_some_and(|id| self.has_passage(id, cx) && self.asks_at(id).is_some())
    }

    /// Whether they can look for it.
    pub(super) fn can_search_selection(&self, cx: &App) -> bool {
        self.front().is_some_and(|id| self.has_passage(id, cx))
    }

    /// Asks an AI service about the passage selected in the active square, in the conversation beside it
    /// that takes it, or in a new one.
    pub fn ask_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.front() {
            self.ask_about(id, None, cx);
        }
    }

    /// Looks for the passage selected in the active square with the user's web search, beside it.
    pub fn search_selection(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.front() {
            self.search_for(id, cx);
        }
    }

    /// Asks about the passage selected in tab `id`. `named` is the service the user was told, if one was:
    /// no other gets it.
    fn ask_about(&mut self, id: TabKey, named: Option<ProviderId>, cx: &mut Context<Self>) {
        cx.notify();
        let place = self.asks_at(id);
        let place = place.filter(|(_, service)| named.is_none_or(|named| named == *service));
        let Some((there, service)) = place else {
            // The next frame says what there is now.
            return;
        };
        let Some(document) = self.document_of(id) else {
            return;
        };
        let quote = || document.read(cx).selected_passage();
        let prompt = match self.tabs.passage(id, quote) {
            Ok(prompt) => prompt,
            // As above.
            Err(ContextRefused::SquareLocked) => return,
            Err(why) => return self.say(id, why.to_string(), cx),
        };
        let there = match there {
            Some(there) => {
                // It is on screen.
                let _ = self.apply_stage(StageMove::Focus(there), cx);
                Ok(there)
            }
            None => {
                let before = self.before();
                let service = self.services.registry.get(service).and_then(|s| s.ai());
                let Some(service) = service else { return };
                let launched = self.tabs.open_ai_beside(Some(id), service);
                let opened = self.opened(launched, before, cx);
                opened.map(|opened| opened.first().copied().unwrap_or(id))
            }
        };
        match there {
            Ok(there) => {
                self.offer_taken(id);
                self.ask(there, prompt, cx);
            }
            Err(why) => self.say(id, why, cx),
        }
    }

    /// Looks for the passage selected in tab `id`.
    fn search_for(&mut self, id: TabKey, cx: &mut Context<Self>) {
        cx.notify();
        let before = self.before();
        let Some(document) = self.document_of(id).cloned() else {
            return;
        };
        let quote = || document.read(cx).selected_passage();
        let registry = &self.services.registry;
        let launched = self.tabs.search_passage(id, quote, registry);
        if launched == Err(NotLaunched::Locked) {
            // The next frame says so in the place of the buttons.
            return;
        }
        match self.opened(launched, before, cx) {
            Ok(_) => self.offer_taken(id),
            Err(why) => self.say(id, why, cx),
        }
    }

    /// The user did something with the selection in tab `id`: the buttons are away until they select
    /// something else.
    fn offer_taken(&mut self, id: TabKey) {
        if let Some(ui) = self.ui.get_mut(&id) {
            ui.offer_taken = true;
        }
    }

    /// The document view of tab `id`, and over it what is offered for the selection in it.
    pub(super) fn with_offer(
        &self,
        id: TabKey,
        document: Entity<DocumentFlow>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let offer = self.offer(id, cx);
        let offer = offer.map(|offer| OverText {
            document: document.clone(),
            released: self.released,
            content: self.render_offer(id, offer, cx),
        });
        div()
            .size_full()
            .relative()
            .child(document)
            .children(offer)
            .into_any_element()
    }

    /// The buttons for the selection in tab `id`, or why there are none.
    fn render_offer(&self, id: TabKey, offer: Offer, cx: &mut Context<Self>) -> AnyElement {
        let colors = self.colors();
        let row = div()
            .id("offer")
            .test_support()
            // A press on it is none on the text, which would end the selection.
            .occlude()
            // As wide as it needs, or as the page is.
            .min_w_0()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(6.))
            .bg(colors.chrome)
            .border_1()
            .border_color(colors.line_strong)
            .text_color(colors.text)
            .text_size(px(12.))
            .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)));
        let row = match offer {
            Offer::Locked => row
                .aria_label(OFF_LIMITS)
                .flex_nowrap()
                .gap(px(6.))
                .px(px(8.))
                .py(px(3.))
                .child(div().flex_none().child(icon(Icon::Shield { on: true })))
                .child(div().min_w_0().child(OFF_LIMITS)),
            Offer::Passage { ask, search } => row
                .children(ask.map(|service| {
                    let says = format!("Ask {} beside", service.name());
                    chrome_button("offer-ask", says.clone(), says, colors).on_click(
                        cx.listener(move |this, _, _, cx| this.ask_about(id, Some(service), cx)),
                    )
                }))
                .child({
                    let says = match search {
                        // The user's own has no name but that.
                        ProviderId::Custom => search.name().to_owned(),
                        named => format!("Search {}", named.name()),
                    };
                    chrome_button("offer-search", says.clone(), says, colors)
                        .on_click(cx.listener(move |this, _, _, cx| this.search_for(id, cx)))
                }),
        };
        row.into_any_element()
    }
}

/// What a selection in a square that is off limits comes with.
const OFF_LIMITS: &str = "Locked: nothing of it goes to a service";

/// What is offered for a selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Offer {
    /// Nothing: its square is off limits.
    Locked,
    /// It is a passage.
    Passage {
        /// To ask this service about it, if one can be asked.
        ask: Option<ProviderId>,
        /// To look for it with this search.
        search: ProviderId,
    },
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

// --- Over a selection ----------------------------------------------------------------------------

/// What is offered for the selection of a document, over the view of it: where [`offer::place`] says, by
/// how the frame laid out both. Nothing of the text is looked at for that, only where it is.
struct OverText {
    document: Entity<DocumentFlow>,
    /// Where the button of the pointer was let go last, in the window.
    released: Option<gpui_kit::Point<Pixels>>,
    content: AnyElement,
}

impl OverText {
    /// Where the highest and the lowest line of the selection are, in the window, when the document is at
    /// `at`. Of a long one only the blocks at its ends are laid out for it.
    fn selected(&self, at: gpui_kit::Point<Pixels>, cx: &mut App) -> Option<(TileRect, TileRect)> {
        let [first, last] = self.document.update(cx, |d, _| {
            let flow = d.flow_mut();
            let range = flow.selection().non_empty()?;
            let (start, end) = (range.start(), range.end());
            let mut lines = |block| {
                let from = start.max(DocPos::new(block, 0));
                let to = end.min(DocPos::new(block, u32::MAX));
                flow.range_rects(SelectionRange::new(from, to))
            };
            // It can begin behind the last letter of a block, and end before the first of one. The lines of a
            // block are not all below each other: a table has several beside each other.
            let mut blocks = start.block..=end.block;
            let highest = |lines: Vec<Rect>| lines.into_iter().min_by_key(|line| line.y);
            let first = blocks.find_map(|block| highest(lines(block)))?;
            let mut blocks = (start.block..=end.block).rev();
            let lowest = |lines: Vec<Rect>| lines.into_iter().max_by_key(|line| line.bottom());
            let last = blocks.find_map(|block| lowest(lines(block)))?;
            let column = (flow.column_x(), -flow.scroll_offset());
            Some([first, last].map(|line| line.offset(column.0, column.1)))
        })?;
        let line = |line: Rect| {
            TileRect::new(
                f32::from(at.x) + line.x.to_px(),
                f32::from(at.y) + line.y.to_px(),
                line.w.to_px(),
                line.h.to_px(),
            )
        };
        Some((line(first), line(last)))
    }
}

impl IntoElement for OverText {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for OverText {
    type RequestLayoutState = LayoutId;
    /// Whether it has a place.
    type PrepaintState = bool;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, LayoutId) {
        let content = self.content.request_layout(window, cx);
        let mut style = Style {
            position: Position::Absolute,
            display: gpui_kit::Display::Flex,
            align_items: Some(gpui_kit::AlignItems::FlexStart),
            size: size(relative(1.).into(), relative(1.).into()),
            ..Style::default()
        };
        style.inset.left = px(0.).into();
        style.inset.top = px(0.).into();
        (window.request_layout(style, [content], cx), content)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        content: &mut LayoutId,
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        // The document is before it, so it is laid out for this frame.
        let Some(selected) = self.selected(bounds.origin, cx) else {
            return false;
        };
        let laid = window.layout_bounds(*content);
        let page = TileRect::new(
            bounds.origin.x.into(),
            bounds.origin.y.into(),
            bounds.size.width.into(),
            bounds.size.height.into(),
        );
        let released = self.released.map(|at| (at.x.into(), at.y.into()));
        let extent = (laid.size.width.into(), laid.size.height.into());
        let Some((x, y)) = offer::place(extent, selected, page, released) else {
            return false;
        };
        let by = point(px(x), px(y)) - laid.origin;
        window.with_element_offset(by, |window| self.content.prepaint(window, cx));
        true
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut LayoutId,
        placed: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if *placed {
            self.content.paint(window, cx);
        }
    }
}

/// Notes where the left button of the pointer was let go, wherever in the window and whoever hears of it
/// ([`BrowserWindow::released`]).
pub(super) fn releases(cx: &mut Context<BrowserWindow>) -> impl IntoElement + use<> {
    let view = cx.weak_entity();
    canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                    let _ = view.update(cx, |w, _| w.released = Some(event.position));
                }
            });
        },
    )
    .absolute()
    .size_0()
}
