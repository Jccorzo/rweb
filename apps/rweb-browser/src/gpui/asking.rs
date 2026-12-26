//! A conversation with an AI service in the window: the request of each question and what ends it, the
//! document it is drawn as, and below that the field of the next question. How it stands is said in a strip
//! between the two ([`super::standing`]).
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
//! | A program opens an address in the tab ([`BrowserWindow::open_address`]): what the user types opens beside it | The navigation takes the place of the conversation |
//! | The window goes | Its tasks go with it |
//! | The answer is over, or past what is kept of one | The conversation takes no more |
//!
//! In the bar, behind another desk and locked it goes on, and what came is drawn once the square is on
//! screen again. After a failure nothing is asked again unless the user does it.
//!
//! # What goes with a question
//!
//! Over the field of the next question is a chip for each square beside the conversation, which says
//! whether its text goes with that question: a press has it go, or not any more. Below the field is what the
//! service gets, and what it has from before. All of it is made of the same answers of the models
//! ([`crate::tabs::Tabs::chips`], [`crate::tabs::Tabs::goes`]), for which nothing is read.
//!
//! # Where its reader is
//!
//! A new question goes to the top of the view, and an answer that comes moves nobody. Nor does what comes and
//! goes below the view: the strip, a line, a field that has fewer lines. The view gets the room it had again
//! without the text coming down for that ([`Reading`]). While an answer comes a mark stands behind the last
//! word of it. It is drawn over the document and is not in it, so that nobody copies it.
//!
//! # A selected passage
//!
//! Over a document, that of a page or a conversation, are two buttons while a passage of it is selected
//! ([`crate::offer`] says where they are). One looks for it. The other asks nobody anything yet: it has the
//! passage wait over the field of a conversation ([`crate::tabs::Tabs::have_wait`]), with the caret there,
//! and it goes with the question that the user asks then. Of a square that is off limits
//! ([`crate::tabs::Tabs::is_off_limits`]) the selection is not read, not even to see whether it is a
//! passage: in the place of the buttons it says that it is locked. The models are asked again when a button
//! is pressed, so what was locked since the last frame stays here.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Bounds, ClickEvent, Context, DispatchPhase, Div, Element, ElementId, Entity,
    EntityInputHandler as _, FocusHandle, Focusable as _, GlobalElementId, HighlightStyle, Hitbox,
    HitboxBehavior, InspectorElementId, LayoutId, MouseButton, MouseDownEvent, MouseUpEvent,
    Pixels, Position, Role, ScrollHandle, SharedString, Style, StyledText, Subscription, Task,
    TestSupportExt as _, WeakEntity, Window, canvas, div, point, px, relative, rgba, size,
};
use rweb::doc::Document;
use rweb_flow::fenwick::{ScrollAlign, ScrollAnchor};
use rweb_flow::gpui::{DocumentFlow, DragState};
use rweb_flow::selection::{DocPos, SelectionRange};
use rweb_flow::units::{Lu, Rect};
use rweb_runtime::tab::yield_now;
use rweb_runtime::transport::{FetchError, FetchErrorKind};

use super::footer::{Below, FooterRows};
use super::theme::{
    Colors, INK, Icon, does, fades, goes_on, has_the_keyboard_go_to, icon, is_by_key, of_chrome,
    on_paper, told,
};
use super::topbar::ring;
use super::{BrowserWindow, TabUi, has_focus, is_composing};
use crate::ai::{
    self, Act, AiConversation, AiError, AiEvent, AiPrompt, Ask, AskRefused, Passage, Standing,
};
use crate::bsp::TileRect;
use crate::desks::StageMove;
use crate::footer::FooterRow;
use crate::offer;
use crate::press::Stood;
use crate::providers::ProviderId;
use crate::synthesis::{ContextRefused, Selected};
use crate::tab::{BrowserTab, shown_title};
use crate::tabs::{Chip, ChipState, Has, NotLaunched};
use crate::text_size::TextSize;
use crate::web::TabKey;

/// How high the footer of a conversation is at the least, in pixels: its field is in it, with the line that is
/// over all of it.
const FOOTER_PX: f32 = FIELD_PX + 2.0 * GAP_PX + 1.0;

/// How much room there is on the left and on the right of what is in it.
pub(super) const FOOTER_PAD_PX: f32 = 8.0;

/// How much there is below each of its rows, and above the first one that is not how the conversation stands.
const GAP_PX: f32 = 6.0;

/// How high the field is with one line, how high each line of it is and how large its text, in pixels, and
/// how many lines it shows where the square is high enough.
const FIELD_PX: f32 = 32.0;
const FIELD_LINE_PX: f32 = 18.0;
const FIELD_TEXT_PX: f32 = 14.0;
const FIELD_LINES: usize = 6;

/// How much of a square below its header the field can have, however many lines are typed. The rest is for what
/// is read, and for what is said around the field.
const FIELD_SHARE: f32 = 1.0 / 3.0;

/// How high a chip over the field is, and how wide at most, in pixels.
const CHIP_PX: f32 = 24.0;
const CHIP_WIDE_PX: f32 = 260.0;

/// How wide it is at most when it says something of its square beside the title, or has a passage in it.
const CHIP_SAYS_PX: f32 = 340.0;

/// How narrow it gets where several have little room, before they scroll. One that says what tells it from
/// another has the room for that besides.
const CHIP_NARROW_PX: f32 = 152.0;
const CHIP_APART_PX: f32 = 216.0;

/// How much of it is empty at each end, beside its edge.
const CHIP_PAD_PX: f32 = 9.0;

/// How wide the host in it is at most, and what is left of the title before the host gives way too: two
/// letters, however wide, and what stands for the others.
const HOST_WIDE_PX: f32 = 120.0;
const TITLE_NARROW_PX: f32 = 40.0;

/// How faint the host in a chip is, on whatever ground.
const HOST_OPACITY: f32 = 0.65;

/// How much sooner the title in a chip gives way than what the browser says there, where there is little room.
/// So much that the other loses nothing by it, for with a hair less than it needs it is cut.
const GIVES_WAY: f32 = 1e9;

/// The same of the host in a chip, which gives way after the title.
const HOST_GIVES_WAY: f32 = 1e4;

/// The most bytes of a selection that is read to see what can be done with it. Of a longer one that is
/// known, for nobody looks for that much, and it would be read in each frame.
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
    /// How far the conversation had come when the view went on that way last.
    went_at: Option<u64>,
    /// Where its reader was when it was laid out last.
    left_at: ScrollAnchor,
    /// How large its square was then.
    square: (f32, f32),
}

impl Talk {
    /// The place the reader is at was `was` and is `now`, though they did not move: the text has another size.
    pub(super) fn laid_out_anew(&mut self, was: ScrollAnchor, now: ScrollAnchor) {
        if self.left_at == was {
            self.left_at = now;
        }
    }
}

/// The field for the next question of a conversation, and what the chips over it are drawn with.
pub(super) struct Question {
    pub(super) field: Entity<TextareaState>,
    /// How many lines that shows at most.
    lines: Cell<usize>,
    /// It, and all that goes with it below the conversation.
    pub(super) around: FocusHandle,
    /// What the last frame drew below the field.
    below: Rc<Cell<Below>>,
    /// How high all that stays once a chip was pressed, until the pointer has left the footer or the user types
    /// ([`crate::footer`]).
    held: Cell<Option<f32>>,
    /// How far the chips are scrolled, where there is little room for them.
    scroll: ScrollHandle,
    /// Where all of this was.
    pub(super) foot: ScrollHandle,
    /// What has the focus while a chip does: that of a square, or, with no tab, that of the passage.
    chips: RefCell<HashMap<Option<TabKey>, FocusHandle>>,
    /// Which of them had it when they were drawn last.
    chip_seen: Cell<Option<usize>>,
    /// What has it while one of the buttons does that stop the answer: the one in the strip, and the one in
    /// the header.
    pub(super) stops: [FocusHandle; 2],
    /// What is offered about how the conversation stands, and since when.
    offers: Stood<Act>,
    /// The link of an answer that is under the pointer, as the last frame was painted. A pointer is over
    /// nothing from the time that a key was pressed until it moves.
    under: Option<String>,
    /// Where the footer said that a link leads, when it was made last.
    told: RefCell<Option<String>>,
    /// The same as the user has seen it: of a frame that was shown. One that is made for a key while that is
    /// handled is not yet.
    seen: Option<String>,
    _events: Subscription,
}

impl Question {
    /// What has the focus while each of `chips` does. One that the keyboard brought it to is scrolled into
    /// sight, once, so that who scrolls on after that can.
    fn chip_focus(&self, chips: &[Option<TabKey>], window: &Window, cx: &App) -> Vec<FocusHandle> {
        let mut held = self.chips.borrow_mut();
        held.retain(|of, _| chips.contains(of));
        let made = || cx.focus_handle().tab_index(1).tab_stop(true);
        let of = |chip: &Option<TabKey>| held.entry(*chip).or_insert_with(made).clone();
        let focus: Vec<_> = chips.iter().map(of).collect();
        let seen = focus.iter().position(|focus| focus.is_focused(window));
        if self.chip_seen.replace(seen) != seen
            && let Some(at) = seen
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
        let goes_on = self.is_on_its_way(cx);
        if let Some(talk) = self.talk.as_mut().filter(|talk| talk.at == at) {
            talk.on_its_way = goes_on;
            return;
        }
        // A conversation begins in a tab that showed nothing before.
        let drawn = self.talk.unwrap_or_default();
        self.document.update(cx, |d, cx| {
            if *d.drag_state() != DragState::Idle {
                // The user selects in it, or clicks a link: another document would end that. The release
                // draws again.
                return;
            }
            let (document, question) = conversation.drawn();
            let place = d.flow().anchor();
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
            // An open find goes to its match again with each document, and one that got longer may be taken for
            // a shorter one until it is laid out. How far the view goes to the question is for the frame to
            // say, which knows how high it is by then ([`Reading`]).
            flow.reveal(place.block, place.offset, Lu::ZERO, ScrollAlign::Top);
            self.talk = Some(Talk {
                at,
                question,
                on_its_way: to.is_some(),
                went_at: drawn.went_at,
                left_at: flow.anchor(),
                square: drawn.square,
            });
        });
    }

    /// Whether the view shows a conversation as it was at `at` ([`crate::tab::Revision`]).
    pub(super) fn shows_talk(&self, at: u64) -> bool {
        self.talk.is_some_and(|talk| talk.at == at)
    }

    /// Whether the document view still goes to the last question of the conversation in it: it is not there
    /// yet, and the user did not scroll since it was laid out last.
    fn is_on_its_way(&self, cx: &App) -> bool {
        let Some(talk) = self.talk.filter(|talk| talk.on_its_way) else {
            return false;
        };
        let flow = self.document.read(cx).flow();
        let (at, all) = (flow.scroll_offset(), flow.virtualizer());
        let is_above = |block| at < all.block_top(block);
        talk.question.is_some_and(is_above)
            && (flow.anchor() == talk.left_at || at >= all.max_scroll())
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
    /// ([`crate::tabs::Tabs::start_another`]). What is typed for that one goes over to it.
    pub(super) fn start_another(
        &mut self,
        id: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.end_composition(window, cx);
        let before = self.before();
        let launched = self.tabs.start_another(id);
        let opened = match self.opened(launched, before, cx) {
            Ok(opened) => opened,
            Err(why) => return self.say(id, why, cx),
        };
        let question = self.ui.get(&id).and_then(|ui| ui.question.as_ref());
        let field = question.map(|question| question.field.clone());
        let typed = field.map(|field| {
            let typed = field.read(cx).value();
            field.update(cx, |field, cx| field.set_value("", window, cx));
            typed
        });
        if let Some(work) = opened.first().and_then(|another| self.work_of(*another)) {
            work.typed = typed;
        }
        self.leaves_find = true;
    }

    /// Says `why` on the notice line of square `id`: something the user wanted there did not happen.
    fn say(&mut self, id: TabKey, why: String, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.tab_mut(id) {
            tab.set_notice(why);
        }
        cx.notify();
    }

    /// The button that stops the answer in tab `id` was pressed, or the load of its page. As for the one
    /// that asks again, nothing comes of the second click of a double click: the two stand in one place, and
    /// the first one may have put the other there.
    pub(super) fn stop_pressed(
        &mut self,
        id: TabKey,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if goes_on(event) {
            return;
        }
        self.stop_in(id, cx);
        self.go_on_in_field(id, event, window, cx);
    }

    /// The button that asks the last question in tab `id` again was pressed. It is where the one is that
    /// stops an answer: a press right after that ended was meant for the other, and so was the second click of
    /// a double click, whatever the first one was on.
    pub(super) fn again_pressed(
        &mut self,
        id: TabKey,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if goes_on(event) {
            return;
        }
        let now = cx.background_executor().now();
        let question = self.ui.get(&id).and_then(|ui| ui.question.as_ref());
        let is_meant = |question: &Question| question.offers.is_meant(&Act::TryAgain, now);
        // The keyboard is where it was seen to be, wherever that is.
        if !event.is_keyboard() && !question.is_some_and(is_meant) {
            return;
        }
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
        if let Some(question) = question.filter(|_| is_by_key(event)) {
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
        // What there is to say of that has its room.
        self.let_go_of_footer(id, cx);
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
        self.presses.done();
        // Its key was looked for just now, and the line about what goes is to say what was found.
        self.services.look_up_again();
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
        let asked_at = cx.background_executor().now();
        let takes = move |w: &mut Self, event| {
            let takes_more = w.tabs.apply_answer(id, event);
            w.answer_came(id);
            takes_more
        };
        let request = self.hear(ask, takes, cx);
        self.keep_answer(id, asked_at, request, cx);
    }

    /// Sends `ask`, and gives `takes` what comes of it until that wants no more. The request is the task,
    /// and ends with it. `None` when there is no network for it: `takes` was told so.
    pub(super) fn hear(
        &mut self,
        ask: Ask,
        takes: impl Fn(&mut Self, AiEvent) -> bool + 'static,
        cx: &mut Context<Self>,
    ) -> Option<Task<()>> {
        let generation = ask.generation();
        let mut stream = match self.services.net() {
            Ok(net) => ask.send(&*net),
            Err(why) => {
                let error = AiError::Network(FetchError::new(FetchErrorKind::Other, why));
                takes(self, AiEvent::Failed { generation, error });
                return None;
            }
        };
        Some(cx.spawn(async move |this, cx| {
            while let Some(event) = stream.next().await {
                let takes_more = this.update(cx, |w, cx| {
                    cx.notify();
                    takes(w, event)
                });
                if !takes_more.unwrap_or(false) {
                    return;
                }
                // The window draws what came before the next part is taken.
                yield_now().await;
            }
        }))
    }

    // --- The field of the next question ----------------------------------------------------------

    /// Makes the field of the next question for each tab that shows a conversation, and drops that of one
    /// that does not any more. Who has the focus on what stops an answer goes on in the field once there is
    /// nothing to stop.
    pub(super) fn ensure_questions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut goes_on = None;
        let drawn = self.tabs.desks().on_screen().into_iter();
        let drawn: Vec<_> = drawn.filter(|id| self.is_drawn(*id)).collect();
        let now = cx.background_executor().now();
        for (id, ui) in &mut self.ui {
            let id = *id;
            if let Some(question) = ui.question.as_ref().filter(|_| !drawn.contains(&id)) {
                // The pointer is not on it, and nothing else says so of what is not drawn.
                question.held.take();
            }
            let conversation = self.tabs.tab(id).and_then(BrowserTab::conversation);
            let Some(conversation) = conversation else {
                ui.question = None;
                continue;
            };
            let hint = self.tabs.hint(id, &self.tabs.chips(id, &ui.unread));
            if let Some(question) = &ui.question {
                question.field.update(cx, |field, cx| {
                    if *field.presentation().placeholder() != hint {
                        field.set_placeholder(hint, window, cx);
                    }
                });
                let is_on_stop = question.stops.iter().any(|stop| stop.is_focused(window));
                if is_on_stop && conversation.exchange().streaming().is_none() {
                    goes_on = Some(question.field.focus_handle(cx));
                }
            } else {
                let field = cx.new(|cx| {
                    // Shift and Enter make a line, and what is pasted keeps its own.
                    TextareaState::new(window, cx)
                        .placeholder(hint)
                        .auto_grow(1, FIELD_LINES)
                        .submit_on_enter(true)
                });
                let typed = self.work.get_mut(&id).and_then(|work| work.typed.take());
                // What an earlier run of the browser asked is there to be asked again, if the user wants
                // that. They read what is sent, without what does not show or turns text round.
                let earlier = || Some(ai::seen(conversation.earlier_question()?).into());
                if let Some(typed) = typed.or_else(earlier) {
                    field.update(cx, |field, cx| {
                        field.set_value(typed, window, cx);
                        let end = field.text().len();
                        // It scrolls to where the caret is.
                        field.set_selected_range(end..end, cx);
                    });
                }
                let stop = || cx.focus_handle().tab_index(1).tab_stop(true);
                let stops = [stop(), stop()];
                let events = cx.subscribe_in(&field, window, move |this, field, ev, window, cx| {
                    this.on_question_event(id, field, ev, window, cx)
                });
                ui.question = Some(Question {
                    field,
                    lines: Cell::new(FIELD_LINES),
                    around: cx.focus_handle(),
                    below: Rc::default(),
                    foot: ScrollHandle::new(),
                    held: Cell::default(),
                    scroll: ScrollHandle::new(),
                    chips: RefCell::default(),
                    chip_seen: Cell::default(),
                    stops,
                    offers: Stood::default(),
                    under: None,
                    told: RefCell::default(),
                    seen: None,
                    _events: events,
                });
            }
            if let Some(question) = &mut ui.question {
                let refused = self.work.get(&id).and_then(|work| work.refused.as_ref());
                let stands = self.tabs.standing(id, refused);
                question.offers.is_now(stands.and_then(Standing::act), now);
            }
        }
        if let Some(field) = goes_on {
            self.take_focus(&field, window, cx);
        }
    }

    /// What has the focus while the button in the header of tab `id` does that stops its answer.
    pub(super) fn stop_focus(&self, id: TabKey) -> Option<FocusHandle> {
        let question = self.ui.get(&id)?.question.as_ref()?;
        let [_, of_header] = &question.stops;
        Some(of_header.clone())
    }

    /// An event of the field of the next question in tab `id`.
    fn on_question_event(
        &mut self,
        id: TabKey,
        field: &Entity<TextareaState>,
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
                self.let_go_of_footer(id, cx);
                cx.notify();
            }
            // It made a line.
            InputEvent::PressEnter { shift: true, .. } => {}
            InputEvent::PressEnter { .. } => {
                if is_composing(field, window, cx) {
                    // It says that what an input method composes is as it is to be.
                    self.end_composition(window, cx);
                    return;
                }
                let text = field.read(cx).value().to_string();
                if self.follow_up(id, &text, cx) {
                    field.update(cx, |s, cx| s.set_value("", window, cx));
                }
            }
            // It would go on composing once the focus is back, and what is typed then would take the place
            // of what was.
            InputEvent::Blur => field.update(cx, |s, cx| s.unmark_text(window, cx)),
            InputEvent::Focus => {}
        }
    }

    /// The link of an answer in tab `id` that a press or Enter would follow now, if there is one: by what
    /// the user did last the one under the pointer, or the one the keyboard is at. While they type it is
    /// none, wherever the pointer lies.
    fn link_to_follow(&self, id: TabKey, window: &Window, cx: &App) -> Option<String> {
        if let Some((_, href)) = self.pressed_link.as_ref().filter(|(tab, _)| *tab == id) {
            return Some(href.clone());
        }
        let ui = self.ui.get(&id)?;
        let document = ui.document.read(cx);
        let has_keys = document.focus_handle(cx).is_focused(window);
        let ringed = document.keyboard_link_target().filter(|_| has_keys);
        let ringed = ringed.map(str::to_owned);
        ui.question.as_ref()?.under.clone().or(ringed)
    }

    /// The user presses a button of the pointer, or a key: whatever comes of that, it is of what they saw.
    pub(super) fn note_told_links(&mut self) {
        let seen = self.ui.iter().filter_map(|(id, ui)| {
            let seen = ui.question.as_ref()?.seen.clone();
            Some((*id, seen?))
        });
        self.told_links = seen.collect();
        self.pressed_link = None;
    }

    /// The user pressed link `href` of what tab `id` shows. One of an answer is followed only when it was
    /// said where it leads ([`link_line`]) before they did: what the service calls it can say anything, and
    /// the text can change or go on under a pointer that lies still. Else they are told now, and the next
    /// press follows it.
    pub(super) fn link_pressed(
        &mut self,
        id: TabKey,
        href: &str,
        split: bool,
        cx: &mut Context<Self>,
    ) {
        let link = (id, href.to_owned());
        let is_of_an_answer = self.ui.get(&id).is_some_and(|ui| ui.talk.is_some());
        let was_told = self.told_links.contains(&link) || self.pressed_link.as_ref() == Some(&link);
        // One that leads nowhere opens nothing, and it is said why.
        if is_of_an_answer && !was_told && ai::address_of_link(href).is_ok() {
            self.pressed_link = Some(link);
            return cx.notify();
        }
        self.pressed_link = None;
        self.follow(id, href, split, cx);
    }

    /// What is below the conversation of tab `id`, `width` pixels wide, if it shows one: how that stands, a
    /// chip for the passage that waits and one for each square beside it, the field of the next question, and
    /// who gets what. Where the square is low the conversation gives way to it, and then its rows go, as
    /// [`crate::footer`] says.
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
        let service = conversation.service();
        let name = service.id().name();
        let chips = self.tabs.chips(id, &ui.unread);
        let lacks_key = self.services.lacks(service.id()).is_some();
        let goes = self.tabs.goes(id, &chips, lacks_key);
        let who = match &goes {
            Ok(goes) => goes.says(service),
            Err(_) => format!("Nothing goes to {name} now."),
        };
        // With all that the user can have go along: there is room for that line from the start.
        let mut most = chips.clone();
        for chip in &mut most {
            if matches!(chip.state, ChipState::Unpicked | ChipState::Muted) {
                chip.state = ChipState::Goes;
            }
        }
        let longest = self.tabs.goes(id, &most, lacks_key);
        let longest = longest.map_or_else(|_| who.clone(), |goes| goes.says(service));
        let had = goes.as_ref().ok().and_then(|goes| goes.says_had(service));
        let work = self.work.get(&id);
        // What it says of every question holds until it takes one again, and what it said of the last one
        // until the user types.
        let kept = goes.as_ref().err();
        let refused = work.and_then(|work| work.refused.as_ref());
        let stands = self.tabs.standing(id, refused)?;
        let passage = self.tabs.passage_that_waits(id);
        let typed = !question.field.read(cx).value().trim().is_empty();
        let asks = typed || passage.is_some_and(|(_, state)| state == ChipState::Goes);
        let strip = self.render_standing(id, stands, asks, cx);
        let said = refused.filter(|why| !matches!(why, AskRefused::Full | AskRefused::Locked));
        let refused = kept.or(said).filter(|why| !stands.says_why(why));
        let refused = refused.map(AskRefused::says);
        let link = self.link_to_follow(id, window, cx);
        // A low square has no row for it.
        let is_said = |_: &_| question.below.get().has_goes;
        question.told.replace(link.clone().filter(is_said));
        let line = |id: &'static str, text: String| {
            let text = SharedString::from(text);
            // Where it goes stands out from the rest.
            let way = text.find(service.way());
            let way = way.map(|at| {
                let color = Some(colors.text.into());
                let style = HighlightStyle {
                    color,
                    ..Default::default()
                };
                (at..at + service.way().len(), style)
            });
            told(div().id(id).test_support(), text.clone())
                .child(StyledText::new(text).with_highlights(way))
        };
        let most = self.page_size(id).1 * FIELD_SHARE;
        let lines = 1.0 + (most - FIELD_PX) / FIELD_LINE_PX;
        let lines = (lines.max(1.0) as usize).min(FIELD_LINES);
        if question.lines.replace(lines) != lines {
            (question.field).update(cx, |s, cx| s.set_auto_grow(1, lines, cx));
        }
        // As high with one line as the browser's other fields are.
        let field = Textarea::new(&question.field)
            .small()
            .py(px(4.))
            .text_size(px(FIELD_TEXT_PX))
            .line_height(px(FIELD_LINE_PX));
        let in_short = goes
            .as_ref()
            .ok()
            .filter(|_| !question.below.get().has_goes);
        let in_short = in_short.and_then(|goes| goes.says_in_short(service));
        let compare = self.compare_button(id, width, cx);
        let row = |row: Div| row.px(px(FOOTER_PAD_PX)).pb(px(GAP_PX));
        let first = |row: Div| row.px(px(FOOTER_PAD_PX)).pt(px(GAP_PX));
        let field = first(div())
            .pb(px(GAP_PX))
            .flex()
            .flex_row()
            .items_end()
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
                    .on_any_mouse_down(has_the_keyboard_go_to(&question.field))
                    .child(field),
            )
            .children(in_short.map(|says| {
                let says = line("question-goes-in-short", says).text_color(colors.text);
                let says = says.min_w_0().line_height(px(FIELD_PX / 2.));
                let beside = div().flex_none().max_w(relative(0.5)).h(px(FIELD_PX));
                beside.flex().items_center().child(says)
            }))
            .children(compare.map(|button| {
                let beside = div().flex_none().h(px(FIELD_PX)).flex().items_center();
                beside.child(button)
            }));
        let of = passage.iter().map(|_| None);
        let of: Vec<_> = of.chain(chips.iter().map(|chip| Some(chip.tab))).collect();
        let mut focus = question.chip_focus(&of, window, cx).into_iter();
        let passage = passage.and_then(|passage| Some((passage, focus.next()?)));
        let look = ChipLook {
            most: width - 2. * FOOTER_PAD_PX,
            name,
            colors,
        };
        let passage = passage
            .map(|((passage, state), focus)| render_passage(id, passage, state, focus, &look, cx));
        let squares = chips.into_iter().zip(focus);
        let squares = squares.map(|(chip, focus)| render_chip(id, chip, focus, &look, cx));
        let with_it: Vec<_> = passage.into_iter().chain(squares).collect();
        let with_it = (!with_it.is_empty()).then(|| {
            let row = div()
                .id("chips")
                .test_support()
                .w_full()
                .overflow_x_scroll()
                .track_scroll(&question.scroll)
                .flex()
                .flex_row()
                .gap(px(4.))
                .children(with_it);
            first(div()).child(div().relative().child(row).child(fades(
                question.scroll.clone(),
                colors.chrome,
                px(CHIP_PAD_PX + 1.),
            )))
        });
        // Nothing moves away under the pointer: the one takes the room of the other, and that is the room of
        // the longest that the line can come to say.
        let goes = line("question-goes", who).text_color(colors.faint);
        let goes = goes.absolute().top_0().left_0().w_full();
        let goes = div()
            .relative()
            .child(div().invisible().child(longest))
            .child(goes.when(link.is_some(), |line| line.invisible()))
            .children(link.and_then(|href| link_line(&href, colors)));
        let had = had.map(|had| {
            row(div())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .child(line("question-had", had).flex_1().min_w_0())
                .child(self.act_button(id, Act::StartAnother, cx))
        });
        let refused = refused.map(|why| {
            let why = line("question-refused", why).text_color(colors.error);
            row(div()).child(why)
        });
        let was = question.below.clone();
        let mut rows = FooterRows::new(px(width), cx.weak_entity(), was, question.held.get());
        if let Some((of, strip)) = strip {
            rows = rows.row(of, Some(strip));
        }
        let rows = rows
            .row(FooterRow::Chips, with_it)
            .row(FooterRow::Field, Some(field))
            .row(FooterRow::Refused, refused)
            .row(FooterRow::Goes, Some(row(div()).child(goes)))
            .row(FooterRow::Had, had);
        Some(
            div()
                .id("footer")
                .test_support()
                .min_h(px(FOOTER_PX))
                .overflow_hidden()
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(colors.line)
                // In a square that is not alone it lies on paper, in both looks.
                .bg(colors.chrome)
                .track_scroll(&question.foot)
                .on_hover(cx.listener(move |this, is_on: &bool, _, cx| {
                    if !is_on {
                        this.let_go_of_footer(id, cx);
                    }
                }))
                .track_focus(&question.around)
                // Also of its buttons. The field has its own.
                .text_size(px(12.))
                .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
                .child(rows)
                .into_any_element(),
        )
    }

    /// A chip over the field of tab `id` was pressed: what is said of that has the room that there is
    /// ([`Question::held`]).
    fn hold_footer(&self, id: TabKey, click: &ClickEvent) {
        let question = self.ui.get(&id).and_then(|ui| ui.question.as_ref());
        if let (ClickEvent::Mouse(_), Some(question)) = (click, question) {
            let high = question.below.get().high;
            question.held.set(question.held.get().or(Some(high)));
        }
    }

    /// The user pressed `chip`, of a square beside the conversation of tab `id`.
    fn chip_pressed(
        &mut self,
        id: TabKey,
        chip: &Chip,
        click: &ClickEvent,
        cx: &mut Context<Self>,
    ) {
        // The first click of a double click may have brought it here. Two on this one are another thing, and
        // the second takes back what the first did, but has no square go that did not.
        let is_off = matches!(chip.state, ChipState::Unpicked | ChipState::Muted);
        if goes_on(click) && (is_off || !self.is_meant(click)) {
            return;
        }
        self.tabs.press_chip(id, chip);
        self.hold_footer(id, click);
        cx.notify();
    }

    fn let_go_of_footer(&self, id: TabKey, cx: &mut Context<Self>) {
        let question = self.ui.get(&id).and_then(|ui| ui.question.as_ref());
        if question.is_some_and(|question| question.held.take().is_some()) {
            cx.notify();
        }
    }

    /// The user pressed the chip of the passage that waits below the conversation of tab `id`: it is out,
    /// and goes nowhere. With the keyboard they go on in the field.
    fn take_passage_out(
        &mut self,
        id: TabKey,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The first click of a double click may have put it here: the chips move as the rows above them go.
        if goes_on(event) {
            return;
        }
        self.tabs.have_wait(id, None);
        self.hold_footer(id, event);
        self.presses.done();
        self.go_on_in_field(id, event, window, cx);
        cx.notify();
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
        let selected = self.selected(id, cx);
        let ask = self.asks_at(id).map(|(_, service)| service);
        let ask = ask.filter(|_| selected.can_be_asked_about());
        let search = selected.can_be_looked_for();
        let search = search.then(|| self.services.registry.search());
        (ask.is_some() || search.is_some()).then_some(Offer::Passage { ask, search })
    }

    /// The document view of tab `id`, while what it has is what the tab shows. A page that came since the
    /// last frame is not in it yet, and what is selected there would be told as of that page.
    fn document_shown(&self, id: TabKey) -> Option<&Entity<DocumentFlow>> {
        let ui = self.ui.get(&id).filter(|ui| ui.shows_document())?;
        let tab = self.tabs.tab(id)?;
        let is_there = match (tab.conversation(), ui.talk, ui.shown) {
            (Some(_), talk, _) => talk.is_some(),
            (None, None, Some(drawn)) => tab.still_shows(drawn),
            (None, ..) => false,
        };
        is_there.then_some(&ui.document)
    }

    /// What can be done with what is selected in the document that tab `id` shows. The models have it read
    /// ([`crate::tabs::Tabs::selected`]).
    fn selected(&self, id: TabKey, cx: &App) -> Selected {
        let flow = self.document_shown(id).map(|view| view.read(cx).flow());
        let range = flow.and_then(|flow| flow.selection().non_empty());
        let (Some(flow), Some(range)) = (flow, range) else {
            return Selected::TooShort;
        };
        self.tabs.selected(id, || {
            let blocks = flow.index().blocks.iter().enumerate();
            let blocks = blocks.take(range.end().block + 1).skip(range.start().block);
            let mut length = 0;
            for (block, flat) in blocks {
                let part = range.block_range(block, flat.text.len() as u32);
                length += part.map_or(0, |part| part.len());
                if length > MAX_MEASURED_BYTES {
                    return None;
                }
            }
            Some(flow.selected_passage())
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
        let can = |id| self.selected(id, cx).can_be_asked_about() && self.asks_at(id).is_some();
        id.is_some_and(can)
    }

    /// Whether they can look for it.
    pub(super) fn can_search_selection(&self, cx: &App) -> bool {
        let can = |id| self.selected(id, cx).can_be_looked_for();
        self.front().is_some_and(can)
    }

    /// Has the passage selected in the active square wait for a question about it, in the conversation beside
    /// it that takes it or in a new one, where the user goes on. Nothing is asked before they press Enter.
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

    /// Has the passage selected in tab `id` wait for a question ([`crate::tabs::Tabs::have_wait`]). `named`
    /// is the service the user was told, if one was: no other gets it.
    fn ask_about(&mut self, id: TabKey, named: Option<ProviderId>, cx: &mut Context<Self>) {
        cx.notify();
        let place = self.asks_at(id);
        let place = place.filter(|(_, service)| named.is_none_or(|named| named == *service));
        let (Some((there, service)), Some(document)) = (place, self.document_shown(id)) else {
            // The next frame says what there is now.
            return;
        };
        let quote = || document.read(cx).selected_passage();
        let passage = match self.tabs.passage(id, quote) {
            Ok(passage) => passage,
            // As above.
            Err(ContextRefused::SquareLocked) => return,
            Err(why) => return self.say(id, why.to_string(), cx),
        };
        let there = match there {
            Some(there) => {
                // It is on screen.
                let _ = self.apply_stage(StageMove::Focus(there), cx);
                there
            }
            None => {
                let before = self.before();
                let service = self.services.registry.get(service).and_then(|s| s.ai());
                let Some(service) = service else { return };
                let launched = self.tabs.open_ai_beside(Some(id), service);
                match self.opened(launched, before, cx) {
                    Ok(opened) => opened.first().copied().unwrap_or(id),
                    Err(why) => return self.say(id, why, cx),
                }
            }
        };
        self.offer_taken(id);
        self.presses.done();
        self.tabs.have_wait(there, Some(passage));
        // They go on in its field, whatever they did there last, and wherever else they typed.
        self.end_typing(there);
        if let Some(ui) = self.ui.get_mut(&there) {
            ui.had_focus = None;
        }
        (self.refocus, self.leaves_find) = (true, true);
    }

    /// Looks for the passage selected in tab `id`.
    fn search_for(&mut self, id: TabKey, cx: &mut Context<Self>) {
        cx.notify();
        let before = self.before();
        let Some(document) = self.document_shown(id).cloned() else {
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
            Ok(_) => {
                self.offer_taken(id);
                self.leaves_find = true;
            }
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

    /// The document view of tab `id`, by the title of what that shows, and over it what is offered for the
    /// selection in it.
    pub(super) fn with_offer(
        &self,
        id: TabKey,
        document: Entity<DocumentFlow>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(tab) = self.tabs.tab(id) {
            document.update(cx, |d, cx| d.set_name(tab.content_title(), cx));
        }
        let offer = self.offer(id, cx).map(|offer| OverText {
            document: document.clone(),
            at: At::Selection {
                released: self.released,
            },
            content: self.render_offer(id, offer, cx),
        });
        let view = div().size_full().relative().child(document);
        view.children(offer).into_any_element()
    }

    /// The conversation in tab `id`, whose reader stays where they are when the room for it changes below,
    /// and while its service answers a mark behind the last word.
    pub(super) fn render_talk(&mut self, id: TabKey, cx: &mut Context<Self>) -> AnyElement {
        let square = self.layout.rects.get(&id);
        let square = square.map_or((0.0, 0.0), |rect| (rect.w, rect.h));
        let size = self.text_size(id);
        let Some(ui) = self.ui.get_mut(&id) else {
            return div().into_any_element();
        };
        let document = ui.document.clone();
        let tab = self.tabs.tab(id);
        let is_over = !tab.is_some_and(BrowserTab::answering);
        let conversation = tab.and_then(BrowserTab::conversation);
        let comes = conversation.is_some_and(|c| c.standing() == Standing::Answering);
        let (mut to, mut is_new) = (None, true);
        if let Some(talk) = &mut ui.talk {
            // Once the answer is over the view goes as far as that leads, and there it stays, whatever room it
            // has after that.
            let has_more = talk.went_at.replace(talk.at) != Some(talk.at);
            to = (talk.question).filter(|_| talk.on_its_way && (has_more || !is_over));
            is_new = std::mem::replace(&mut talk.square, square) != square;
        }
        let reading = Reading {
            window: cx.weak_entity(),
            tab: id,
            to,
            fills: is_new,
            document: document.clone(),
            view: self.with_offer(id, document.clone(), cx),
        };
        let (w, h) = offer::mark_px(size);
        let mark = div().id("answer-goes-on").test_support();
        // On paper, as the page is.
        let mark = mark.w(px(w)).h(px(h)).bg(on_paper().faint);
        let mark = comes.then(|| OverText {
            document: document.clone(),
            at: At::End(size),
            content: mark.into_any_element(),
        });
        // What the view leaves empty is of the page all the same: only what it did not take comes here.
        let (scrolled, pressed) = (document.clone(), document);
        div()
            .size_full()
            .relative()
            .on_scroll(move |event, _, cx| {
                scrolled.update(cx, |d, cx| {
                    let line = px(d.flow().line_step().to_px());
                    let by = event.delta.pixel_delta(line).y;
                    d.scroll_by(Lu::px(-f32::from(by)), cx);
                });
            })
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                window.focus(&pressed.focus_handle(cx), cx);
                cx.stop_propagation();
            })
            .child(reading)
            .children(mark)
            .into_any_element()
    }

    /// The buttons for the selection in tab `id`, or why there are none, on one pill. Where the square is
    /// narrow one is below the other.
    fn render_offer(&self, id: TabKey, offer: Offer, cx: &mut Context<Self>) -> AnyElement {
        let colors = self.colors();
        let pill = div()
            .id("offer")
            .test_support()
            // A press on it is none on the text, which would end the selection.
            .occlude()
            // As wide as it needs, or as the page is.
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .rounded(px(OFFER_PX / 2.))
            .bg(colors.raised)
            .border_1()
            .border_color(colors.line_strong)
            .text_color(colors.text)
            .text_size(px(12.))
            .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)));
        // The line around it is of its height.
        let part = |part: Div| {
            let part = part.h(px(OFFER_PX - 2.)).flex().flex_row().items_center();
            part.px(px(11.)).flex_grow(1.)
        };
        let button = |id: &'static str, says: String| {
            let says = SharedString::from(says);
            let button = part(div()).id(id).test_support();
            let button = button.role(Role::Button).aria_label(says.clone());
            of_chrome(button, colors)
                .border_color(rgba(0))
                .rounded(px(OFFER_PX / 2.))
                .hover(move |s| s.bg(colors.line))
                .focus_visible(move |s| s.border_color(colors.text))
                .whitespace_nowrap()
                .child(says)
        };
        let pill = match offer {
            Offer::Locked => {
                let says = part(div()).gap(px(6.)).child(shield()).child(OFF_LIMITS);
                told(pill, OFF_LIMITS).child(says)
            }
            Offer::Passage { ask, search } => {
                let both = ask.is_some() && search.is_some();
                let line = || div().w(px(1.)).h(px(14.)).bg(colors.line_strong);
                pill.children(ask.map(|service| {
                    let says = format!("Ask {}…", service.name());
                    button("offer-ask", says).on_click(cx.listener(move |this, _, _, cx| {
                        this.ask_about(id, Some(service), cx);
                    }))
                }))
                .children(both.then(line))
                .children(search.map(|search| {
                    let says = match search {
                        // The user's own has no name but that.
                        ProviderId::Custom => search.name().to_owned(),
                        named => format!("Search {}", named.name()),
                    };
                    button("offer-search", says)
                        .on_click(cx.listener(move |this, _, _, cx| this.search_for(id, cx)))
                }))
            }
        };
        pill.into_any_element()
    }
}

/// How high the pill of buttons for a selection is, in pixels.
const OFFER_PX: f32 = 28.0;

/// What a selection in a square that is off limits comes with.
const OFF_LIMITS: &str = "Locked";

/// What is offered for a selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Offer {
    /// Nothing: its square is off limits.
    Locked,
    /// It is a passage.
    Passage {
        /// To ask this service about it, if one can be asked.
        ask: Option<ProviderId>,
        /// To look for it with this search, unless it is too long for one.
        search: Option<ProviderId>,
    },
}

/// Where the link `href` of an answer leads, on one line over all of the element it is in: the site in
/// full, and the path without its middle where there is no room for all of it. What the user reads of it is
/// the address itself, and not what the service calls it.
fn link_line(href: &str, colors: Colors) -> Option<AnyElement> {
    let address = ai::address_of_link(href).ok()?;
    let path = SharedString::from(ai::seen(&address.path));
    let origin = SharedString::from(address.origin);
    Some(
        told(
            div().id("link-leads").test_support(),
            format!("{origin}{path}"),
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .flex_row()
        .text_size(px(12.))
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

/// What the chips over one field have in common.
struct ChipLook {
    /// How wide one is at most, in pixels, where the square is narrow.
    most: f32,
    /// The name of the service.
    name: &'static str,
    colors: Colors,
}

impl ChipLook {
    /// A chip of the browser's, `widest` pixels wide at most: filled when what it is about goes.
    fn chip(
        &self,
        id: ElementId,
        widest: f32,
        label: String,
        goes: bool,
    ) -> impl StatefulInteractiveElement + Styled + ParentElement + IntoElement + use<> {
        let colors = self.colors;
        let (ground, line, text) = match goes {
            true => (Some(colors.text), colors.text, colors.chrome),
            false => (None, colors.faint, colors.text),
        };
        div()
            .id(id)
            .test_support()
            .aria_label(SharedString::from(label))
            .h(px(CHIP_PX))
            .max_w(px(widest.min(self.most)))
            .min_w(px(CHIP_NARROW_PX.min(self.most)))
            // It writes over no other one.
            .overflow_hidden()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.))
            .px(px(CHIP_PAD_PX))
            .rounded(px(CHIP_PX / 2.))
            .border_1()
            .border_color(line)
            .when_some(ground, |chip, ground| chip.bg(ground))
            .text_color(text)
            .text_size(px(12.))
    }

    /// Has `chip` look as one does whose square cannot go, whatever is done to it here.
    fn dead<E: Styled>(&self, chip: E) -> E {
        let colors = self.colors;
        chip.border_dashed()
            .border_color(colors.line_strong)
            .text_color(colors.faint)
    }

    /// Something the browser says in a chip. It begins with what matters most.
    fn state(&self, says: String) -> impl IntoElement + use<> {
        // It is cut only where there is no title left beside it, and no host.
        part("chip-state", says).flex_shrink(1.).italic()
    }

    /// The host of what a chip is about. It is fainter than the title, whatever is behind both, and there also
    /// where little is left of that: a page can call itself anything.
    fn host(&self, host: Option<String>) -> Option<impl IntoElement + use<>> {
        let host = part("chip-host", host?).max_w(px(HOST_WIDE_PX));
        // The end of a host says whose it is, and anyone can choose how theirs begins.
        let host = host.text_ellipsis_start().opacity(HOST_OPACITY);
        Some(host.flex_shrink(HOST_GIVES_WAY))
    }

    /// The same of a page that is called nothing else: all of the chip is for that.
    fn host_alone(&self, host: Option<String>) -> Option<impl IntoElement + use<>> {
        Some(part("chip-host", host?).text_ellipsis_start())
    }
}

/// The sign of what is locked.
fn shield() -> impl IntoElement {
    div().flex_none().child(icon(Icon::Shield { on: true }))
}

/// Text in a chip, which is cut where it has no room.
fn part(id: &'static str, text: String) -> impl Styled + IntoElement + use<> {
    let text = SharedString::from(text);
    let part = told(div().id(id).test_support(), text.clone());
    part.min_w_0().truncate().child(text)
}

/// `chip`, a square beside the conversation of tab `reader`, which has `focus` while the keyboard is on it.
/// Its title is what its page makes of it, so what the browser says of it stands apart: before all of it for
/// who cannot see it, and as a sign or behind it in its own letters.
fn render_chip(
    reader: TabKey,
    chip: Chip,
    focus: FocusHandle,
    look: &ChipLook,
    cx: &mut Context<BrowserWindow>,
) -> AnyElement {
    let name = look.name;
    let (is_off, goes) = match chip.state {
        ChipState::Goes => (false, true),
        ChipState::Unpicked | ChipState::Muted => (true, false),
        _ => (false, false),
    };
    let has = match chip.had {
        Has::Not => None,
        Has::Maybe => Some(format!("{name} may have it")),
        Has::Yes => Some(format!("{name} has it")),
    };
    let (says, state) = match (chip.state, has) {
        (ChipState::Goes, _) => ("Goes along".to_owned(), None),
        (ChipState::Unpicked | ChipState::Muted, Some(has)) => {
            (format!("Does not go along, but {has}"), Some(has))
        }
        (ChipState::Unpicked | ChipState::Muted, None) => ("Does not go along".to_owned(), None),
        (ChipState::HoldsUnpicked | ChipState::HoldsMuted, _) => (
            "Does not go along, for it was told of a page that does not".to_owned(),
            Some("told of a page that is off".to_owned()),
        ),
        (ChipState::Locked, Some(has)) => (
            format!("Locked, but {has}"),
            Some(format!("locked, but {has}")),
        ),
        (ChipState::Locked, None) => ("Locked".to_owned(), Some("locked".to_owned())),
        (ChipState::NoText, _) => ("No text to go along".to_owned(), Some("no text".to_owned())),
    };
    let pressed = chip.clone();
    let square = chip.tab;
    // Whose answers they are comes before the question that several can have been asked.
    let service = chip.service.map(|service| format!("{service}: "));
    let whose = service.as_deref().unwrap_or_default();
    let is_named = !chip.title.is_empty();
    let name = [is_named.then_some(&chip.title), chip.apart.as_ref()];
    let name: Vec<_> = name.into_iter().flatten().map(String::as_str).collect();
    let name = Some(name.join(" ")).filter(|name| !name.is_empty());
    let name: Vec<_> = name.into_iter().chain(chip.host.clone()).collect();
    let label = format!("{says}: {whose}{}", name.join(", "));
    let widest = match state {
        Some(_) => CHIP_SAYS_PX,
        None => CHIP_WIDE_PX,
    };
    let element = look
        .chip(("chip", square).into(), widest, label.clone(), goes)
        .children(goes.then_some("✓"))
        .children(is_off.then_some("+"))
        .children((chip.state == ChipState::Locked).then(shield))
        // What else is on it has its room before the next chip has any: the row is scrolled.
        .when(chip.service.is_some() || state.is_some(), |d| d.flex_none())
        .when(chip.apart.is_some(), |d| {
            d.min_w(px(CHIP_APART_PX.min(look.most)))
        })
        // Several of these can have one title, so this is not cut.
        .children(service.map(|service| part("chip-service", service).flex_none()))
        .children(is_named.then(|| {
            part("chip-title", chip.title)
                .flex_shrink(GIVES_WAY)
                .when(state.is_none(), |title| title.min_w(px(TITLE_NARROW_PX)))
        }))
        .children(
            chip.apart
                .map(|apart| part("chip-apart", apart).flex_none()),
        )
        .map(|element| match is_named {
            true => element.children(look.host(chip.host)),
            false => element.children(look.host_alone(chip.host)),
        })
        .children(state.map(|state| look.state(state)));
    if !goes && !is_off {
        return told(look.dead(element), label).into_any_element();
    }
    let element = element.role(Role::CheckBox).aria_toggled(goes.into());
    let colors = look.colors;
    let element = of_chrome(element, colors)
        .track_focus(&focus)
        .focus_visible(move |s| s.border_color(colors.text).shadow(ring(colors)))
        .when(is_off, |chip| chip.hover(move |s| s.bg(colors.line)))
        .on_any_mouse_down(
            cx.listener(move |this, event, _, _| this.chip_held(square, reader, event)),
        );
    does(
        element,
        cx.listener(move |this, click, _, cx| this.chip_pressed(reader, &pressed, click, cx)),
    )
    .into_any_element()
}

/// The chip of `passage`, which waits below the conversation of tab `id` and stands as `state` says. A press
/// takes it out, whatever else is with it.
fn render_passage(
    id: TabKey,
    passage: &Passage,
    state: ChipState,
    focus: FocusHandle,
    look: &ChipLook,
    cx: &mut Context<BrowserWindow>,
) -> AnyElement {
    let goes = state == ChipState::Goes;
    let state = match goes {
        true => passage.is_cut().then_some("cut"),
        false => Some("locked"),
    };
    let what = match passage.is_cut() {
        true => "The start of the passage you selected",
        false => "The passage you selected",
    };
    let text = ai::one_line(passage.text());
    let is = state.map_or_else(String::new, |state| format!(", {state}"));
    let from = shown_title(passage.from());
    let label = format!("{what}{is}. Press to take it out. From {from}: “{text}”");
    let element = look
        .chip("chip-passage".into(), CHIP_SAYS_PX, label, goes)
        .when(state.is_some(), |chip| chip.flex_none())
        .children((!goes).then(shield))
        .child(
            part("chip-title", format!("“{text}”"))
                .flex_shrink(GIVES_WAY)
                // It is what this one is about.
                .when(state.is_none(), |text| text.min_w(px(2. * TITLE_NARROW_PX))),
        )
        .children(look.host(passage.host().map(shown_title)))
        .children(state.map(|state| look.state(state.to_owned())))
        .child(div().flex_none().child("×"))
        .role(Role::Button);
    let colors = look.colors;
    let element = match goes {
        true => element,
        false => look.dead(element),
    };
    let element = of_chrome(element, colors)
        .track_focus(&focus)
        .focus_visible(move |s| s.border_color(colors.text).shadow(ring(colors)));
    does(
        element,
        cx.listener(move |this, event, window, cx| this.take_passage_out(id, event, window, cx)),
    )
    .into_any_element()
}

// --- A conversation in its page area ---------------------------------------------------------------

/// The document view of a conversation, as high as its page area is, or less. That area grows when
/// something below it goes, and for who reads the end of the conversation the text would come down with that.
/// So the view is as high as there is text for below where they are, and what is below it stays empty until
/// they scroll. When its whole square changed it is filled again.
struct Reading {
    window: WeakEntity<BrowserWindow>,
    tab: TabKey,
    /// The block the view is on its way to: as far up as there is something below it.
    to: Option<usize>,
    fills: bool,
    document: Entity<DocumentFlow>,
    view: AnyElement,
}

impl IntoElement for Reading {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Reading {
    type RequestLayoutState = ();
    /// All of it, below what is over the text.
    type PrepaintState = Hitbox;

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
    ) -> (LayoutId, ()) {
        let style = Style {
            size: size(relative(1.).into(), relative(1.).into()),
            ..Style::default()
        };
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        let all = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let (w, h) = (bounds.size.width, bounds.size.height);
        let high = self.document.update(cx, |d, _| {
            let flow = d.flow_mut();
            if !self.fills && flow.scroll_offset() > Lu::ZERO {
                // How high what is there is: else it is a guess.
                flow.prepare();
                let below = (flow.content_height() - flow.scroll_offset()).to_px();
                if px(below) < h {
                    return px(below.floor());
                }
            }
            if let Some(block) = self.to {
                flow.set_viewport(Lu::px(w.into()), Lu::px(h.into()));
                flow.reveal(block, Lu::ZERO, Lu::ZERO, ScrollAlign::Top);
            }
            h
        });
        let area = size(w.into(), high.into());
        self.view.prepaint_as_root(bounds.origin, area, window, cx);
        let left_at = self.document.read(cx).flow().anchor();
        let _ = self.window.update(cx, |w, _| {
            let ui = w.ui.get_mut(&self.tab);
            if let Some(talk) = ui.and_then(|ui| ui.talk.as_mut()) {
                talk.left_at = left_at;
            }
        });
        all
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        all: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.view.paint(window, cx);
        // Asked in each frame: the text can change or go on while the pointer lies still.
        let at = window.mouse_position();
        let is_over = all.is_hovered(window) && bounds.contains(&at);
        let at = at - bounds.origin;
        let under = is_over.then(|| {
            self.document.update(cx, |d, _| {
                let hit = d.flow_mut();
                hit.hit_test(Lu::px(at.x.into()), Lu::px(at.y.into()))?.link
            })
        });
        let (under, id) = (under.flatten(), self.tab);
        let _ = self.window.update(cx, |w, cx| {
            let question = w.ui.get_mut(&id).and_then(|ui| ui.question.as_mut());
            let Some(question) = question else { return };
            // The footer of this frame says what was there in the one before.
            let is_another = question.under != under;
            if is_another {
                question.under = under;
                w.pressed_link.take_if(|(tab, _)| *tab == id);
            }
            if is_another || question.seen != *question.told.borrow() {
                // Not before whatever this frame is made for is done.
                cx.defer_in(window, move |w, _, cx| {
                    let question = w.ui.get_mut(&id).and_then(|ui| ui.question.as_mut());
                    if let Some(question) = question {
                        question.seen = question.told.borrow().clone();
                    }
                    if is_another {
                        cx.notify();
                    }
                });
            }
        });
    }
}

// --- Over a document -------------------------------------------------------------------------------

/// Something of the browser's over the view of a document, by how the frame laid out both. Nothing of the text
/// is told for that, only where it is.
struct OverText {
    document: Entity<DocumentFlow>,
    at: At,
    content: AnyElement,
}

/// Where that is.
enum At {
    /// At the selection, where [`offer::place`] says.
    Selection {
        /// Where the button of the pointer was let go last, in the window.
        released: Option<gpui_kit::Point<Pixels>>,
    },
    /// Behind the last letter of a text of this size, as [`offer::mark`] says.
    End(TextSize),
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
        Some((in_window(first, at), in_window(last, at)))
    }

    /// Where the mark behind the last letter goes when the document is at `at`, while that letter is in view.
    fn end(&self, at: gpui_kit::Point<Pixels>, size: TextSize, cx: &mut App) -> Option<(f32, f32)> {
        let (x, y) = (self.document).update(cx, |d, _| offer::mark(d.flow_mut(), size))?;
        Some((f32::from(at.x) + x, f32::from(at.y) + y))
    }
}

/// `rect` of a document, which is at `at` in the window.
fn in_window(rect: Rect, at: gpui_kit::Point<Pixels>) -> TileRect {
    TileRect::new(
        f32::from(at.x) + rect.x.to_px(),
        f32::from(at.y) + rect.y.to_px(),
        rect.w.to_px(),
        rect.h.to_px(),
    )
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
        let laid = window.layout_bounds(*content);
        let place = match self.at {
            At::End(size) => self.end(bounds.origin, size, cx),
            At::Selection { released } => {
                let page = TileRect::new(
                    bounds.origin.x.into(),
                    bounds.origin.y.into(),
                    bounds.size.width.into(),
                    bounds.size.height.into(),
                );
                let released = released.map(|at| (at.x.into(), at.y.into()));
                let extent = (laid.size.width.into(), laid.size.height.into());
                let selected = self.selected(bounds.origin, cx);
                selected.and_then(|selected| offer::place(extent, selected, page, released))
            }
        };
        let Some((x, y)) = place else {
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

/// Keeps the presses that follow a click, at the place where that was, from what came there for it: they are
/// for what the first one was on ([`Presses`](crate::press::Presses)).
pub(super) fn first_presses(cx: &mut Context<BrowserWindow>) -> impl IntoElement + use<> {
    let view = cx.weak_entity();
    canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let is_heard = view.update(cx, |w, _| {
                    w.note_told_links();
                    w.presses.press(event.click_count)
                });
                if !is_heard.unwrap_or(true) {
                    // Nor does it move the focus.
                    window.prevent_default();
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .size_0()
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
