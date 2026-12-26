//! The strip on top of the footer of a conversation: how it stands ([`Standing`]), in the browser's own words
//! and with the one thing the user can do about that ([`Act`]). It is the one place below the conversation
//! where that is said, and there is none while there is nothing to say.
//!
//! While the service has said nothing yet the strip says how long that has been. The clock is the executor's,
//! and a timer has it drawn anew each time the words change ([`Standing::changes_in`]). It goes with the
//! waiting, and draws nothing while the square is not on screen.
//!
//! What the strip says is said aloud too, as it changes, to who has their screen read to them, once they have
//! heard what they were told before. The seconds are not: nobody wants to hear each of them.

use std::time::{Duration, Instant};

use gpui_kit::accesskit::{Live, Node, Role};
use gpui_kit::prelude::*;
use gpui_kit::{
    A11ySubtreeBuilder, AnyElement, App, Context, SharedString, Task, TestSupportExt as _, div, px,
};

use super::BrowserWindow;
use super::asking::FOOTER_PAD_PX;
use super::composer::line;
use super::theme::{chrome_button, goes_on};
use super::tile::side_mark;
use crate::ai::{Act, Standing};
use crate::footer::{FooterRow, STANDS_LINE_PX, STANDS_PX};
use crate::tab::BrowserTab;
use crate::web::TabKey;

/// How high its button is, in pixels, and how much room there is above and below that. A line of what it says
/// is in the middle of the button.
const BUTTON_PX: f32 = 24.0;
const PAD_PX: f32 = (STANDS_PX - BUTTON_PX) / 2.0;

/// The request for the last question of a conversation, as long as it is wanted: it ends with this.
pub(super) struct Answer {
    _request: Task<()>,
    /// When the service was asked, by the executor's clock.
    asked_at: Instant,
    /// Has it drawn how long that has been, until the first word comes.
    wait: Option<Task<()>>,
}

impl BrowserWindow {
    /// Keeps `request` for the last question in the conversation of tab `id`, which was made at `asked_at`.
    /// The one before it, if one is under way, ends.
    pub(super) fn keep_answer(
        &mut self,
        id: TabKey,
        asked_at: Instant,
        request: Option<Task<()>>,
        cx: &mut Context<Self>,
    ) {
        let answer = request.map(|request| Answer {
            _request: request,
            asked_at,
            wait: Some(self.count_wait(id, asked_at, cx)),
        });
        if let Some(work) = self.work_of(id) {
            work.answer = answer;
        }
    }

    /// Something came of the last question in the conversation of tab `id`: once that is a word, or that
    /// there will be none, nobody waits any more.
    pub(super) fn answer_came(&mut self, id: TabKey) {
        if self.standing_of(id) != Some(Standing::Waiting)
            && let Some(answer) = self.work.get_mut(&id).and_then(|w| w.answer.as_mut())
        {
            answer.wait = None;
        }
    }

    fn standing_of(&self, id: TabKey) -> Option<Standing> {
        let conversation = self.tabs.tab(id).and_then(BrowserTab::conversation)?;
        Some(conversation.standing())
    }

    /// Draws the window each time that what is said of the waiting changes.
    fn count_wait(&self, id: TabKey, asked_at: Instant, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let clock = cx.background_executor().clone();
            loop {
                let waited = clock.now().duration_since(asked_at);
                let changes = |w: &mut Self, _: &mut Context<Self>| {
                    w.standing_of(id)
                        .and_then(|stands| stands.changes_in(waited))
                };
                let Ok(Some(after)) = this.update(cx, changes) else {
                    return;
                };
                clock.timer(after).await;
                let drawn = this.update(cx, |w, cx| {
                    if w.tabs.desks().is_on_screen(id) {
                        cx.notify();
                    }
                });
                if drawn.is_err() {
                    return;
                }
            }
        })
    }

    /// How long ago the last question in the conversation of tab `id` was asked.
    fn waited(&self, id: TabKey, cx: &App) -> Duration {
        let answer = self.work.get(&id).and_then(|work| work.answer.as_ref());
        answer.map_or(Duration::ZERO, |answer| {
            let now = cx.background_executor().now();
            now.duration_since(answer.asked_at)
        })
    }

    /// The strip of the conversation in tab `id`, which stands as `stands` says, and which row of the footer
    /// that is. `asks` is whether Enter in the field below it asks something. `None` when there is nothing to
    /// say. Where it has no room nothing of it is seen. It is there all the same for who hears it.
    pub(super) fn render_standing(
        &self,
        id: TabKey,
        stands: Standing,
        asks: bool,
        cx: &mut Context<Self>,
    ) -> Option<(FooterRow, impl Styled + IntoElement + use<>)> {
        let colors = self.colors();
        let service = self.tabs.tab(id)?.conversation()?.service();
        let says = stands.says(service, self.waited(id, cx), asks)?;
        let aloud = stands.says(service, Duration::ZERO, asks)?;
        let aloud = SharedString::from(aloud);
        let says = div()
            .id("answer-told")
            .test_support()
            .role(Role::Status)
            // Which of the two is said aloud is not the same on every system.
            .aria_label(aloud.clone())
            .aria_value(aloud)
            .a11y_synthetic_children(|node: &mut A11ySubtreeBuilder| {
                said_when_it_changes(node.parent_node())
            })
            .flex_1()
            .min_w_0()
            // Where there is little room the lines at its end are cut off, and not the room below them.
            .flex()
            .flex_col()
            .py(px((BUTTON_PX - STANDS_LINE_PX) / 2.))
            .line_height(px(STANDS_LINE_PX))
            .child(
                line("answer-stands", says, colors.text)
                    .min_h_0()
                    .overflow_hidden(),
            );
        let act = stands.act();
        let row = match act {
            Some(_) => FooterRow::Act,
            None => FooterRow::Stands,
        };
        let button = act.map(|act| self.act_button(id, act, cx));
        let all = div()
            .h_full()
            .flex()
            .flex_row()
            .gap(px(8.))
            .px(px(FOOTER_PAD_PX))
            .py(px(PAD_PX))
            .child(says)
            .children(button);
        // As the row above a page that did not come has.
        let mark = match stands {
            Standing::Settled | Standing::Waiting | Standing::Answering => None,
            Standing::Full | Standing::KeptBack => None,
            Standing::Stopped => Some(colors.line_strong),
            _ => Some(colors.error),
        };
        let mark = mark.map(|mark| side_mark(mark).id("standing-mark").test_support());
        let strip = div().id("standing").test_support().bg(colors.raised);
        Some((row, strip.relative().child(all).children(mark)))
    }

    /// The button that does `act` about the conversation in tab `id`.
    pub(super) fn act_button(&self, id: TabKey, act: Act, cx: &mut Context<Self>) -> AnyElement {
        let colors = self.colors();
        let of = match act {
            Act::Stop => "stop-answer",
            Act::TryAgain => "ask-again",
            Act::StartAnother => "start-another",
        };
        let question = self.ui.get(&id).and_then(|ui| ui.question.as_ref());
        let stop = question.filter(|_| act == Act::Stop);
        chrome_button(of, act.label(), act.label(), colors)
            .when_some(stop, |button, question| {
                button.track_focus(&question.stops[0])
            })
            .h(px(BUTTON_PX))
            .px(px(10.))
            .flex()
            .items_center()
            .whitespace_nowrap()
            .border_color(colors.line_strong)
            .on_click(cx.listener(move |this, event, window, cx| match act {
                Act::Stop => this.stop_pressed(id, event, window, cx),
                Act::TryAgain => this.again_pressed(id, event, window, cx),
                // The other square makes this one narrower, and the button may be under the pointer again.
                Act::StartAnother if goes_on(event) => {}
                Act::StartAnother => this.start_another(id, window, cx),
            }))
            .into_any_element()
    }
}

/// Has assistive technology say what `node` is called when that changes, after what it is saying.
fn said_when_it_changes(node: &mut Node) {
    node.set_live(Live::Polite);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_strip_says_is_said_when_nothing_else_is() {
        let mut node = Node::new(Role::Status);
        assert_eq!(node.live(), None);
        said_when_it_changes(&mut node);
        assert_eq!(node.live(), Some(Live::Polite));
    }
}
