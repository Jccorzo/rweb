//! The short ways of the keyboard through the window ([`crate::around`]): the key that goes from one part
//! of it to the next, those that go along the tabs and the desks in the bar, Escape on a button of the
//! browser's, and Tab to what a page asks for.

use gpui_kit::{App, Context, FocusHandle, Focusable as _, Keystroke, Window};

use super::asking::Question;
use super::keys::{Once, is_pressed};
use super::overlays::Held;
use super::{BrowserWindow, TabUi};
use crate::around::{Part, Step, after_one_went};
use crate::desks::StageMove;
use crate::tab::Slot;
use crate::web::TabKey;

impl BrowserWindow {
    // --- From one part to the next ----------------------------------------------------------------

    /// The part of the window that has the focus. While nothing has it, it is the page's: that has the
    /// keys then.
    pub(super) fn part_with_focus(&self, window: &Window, cx: &App) -> Part {
        let ui = self.front().and_then(|id| self.ui.get(&id));
        let in_page = ui.is_some_and(|ui| ui.focused(window, cx).is_some());
        if in_page || self.focus_is_free(window) || self.edit_goes_to_web_view() {
            return Part::Page;
        }
        if self.find_focus.contains_focused(window, cx) {
            return Part::Find;
        }
        let below = |ui: &TabUi| {
            let question = ui.question.as_ref();
            question.is_some_and(|q| q.around.contains_focused(window, cx))
        };
        match ui {
            Some(ui) if below(ui) => Part::Question,
            Some(ui) if ui.prompt_focus.iter().any(|f| f.is_focused(window)) => Part::Prompt,
            Some(ui) if ui.square_focus.contains_focused(window, cx) => Part::Header,
            _ => Part::Bar,
        }
    }

    /// Gives the focus to the next part of the window, or to the one before it unless it goes `forward`:
    /// the page, "Deny" of what the page asks for, the address, find, the active tab in the bar, or the field
    /// for the next question of a conversation. As a command does, it closes the overlay that is open first, and goes on from where the focus is without
    /// one. While something is dragged it does nothing.
    pub(super) fn go_round(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.drag.is_moving() {
            return;
        }
        self.leave_overlay(window, cx);
        // An empty tab has no page: its address is asked for in the place of one, and is one part with it.
        let is_empty = self.active().is_blank();
        let at = match self.part_with_focus(window, cx) {
            Part::Header if is_empty => Part::Page,
            part => part,
        };
        let next = at.next(forward, |part| match part {
            Part::Page => self.front().is_some(),
            Part::Header => self.front().is_some() && !is_empty,
            Part::Find => self.find_has_row(window),
            Part::Prompt => self.asks(),
            Part::Bar => true,
            Part::Question => self.question_in_front().is_some(),
        });
        if let Some(Part::Prompt | Part::Header | Part::Question) = next {
            self.call_down(self.active_id());
        }
        let (Some(next), Some(ui)) = (next, self.ui.get(&self.active_id())) else {
            return;
        };
        let to = match next {
            // The address of an empty tab is as it was left, half typed.
            Part::Page if is_empty && self.active().typing().is_text() => ui.url.focus_handle(cx),
            Part::Page => return self.go_to_page(window, cx),
            Part::Find => self.find_input.focus_handle(cx),
            Part::Prompt => ui.prompt_focus[0].clone(),
            Part::Header if self.active().typing().is_text() => ui.url.focus_handle(cx),
            Part::Header => ui.address_focus.clone(),
            Part::Bar => ui.pill_focus.clone(),
            Part::Question => match &ui.question {
                Some(question) => question.field.focus_handle(cx),
                None => return,
            },
        };
        self.release_native_focus();
        self.focus_is_placed();
        self.take_focus(&to, window, cx);
        cx.notify();
    }

    /// The field for the next question, while the active square shows a conversation.
    fn question_in_front(&self) -> Option<&Question> {
        self.ui.get(&self.front()?)?.question.as_ref()
    }

    /// Gives the keyboard to the page of the active square. In a conversation that is what was said, though
    /// the field below had it there last.
    fn go_to_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.front().filter(|_| self.question_in_front().is_some());
        let said = id.and_then(|id| Some((id, self.ui.get(&id)?.document.focus_handle(cx))));
        let Some((id, said)) = said else {
            return self.back_to_page(window, cx);
        };
        self.focus_is_placed();
        self.end_typing(id);
        self.release_native_focus();
        self.take_focus(&said, window, cx);
        cx.notify();
    }

    /// Gives the keyboard back to the page of the active square: to what had it there last, or to its web
    /// view. The address of that square is not typed any more.
    fn back_to_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_is_placed();
        let Some(id) = self.front() else {
            return self.take_focus(&self.focus.clone(), window, cx);
        };
        self.end_typing(id);
        self.hand_to_web_view();
        self.give_focus(id, window, cx);
        cx.notify();
    }

    /// If the active tab shows an HTML page, its web view is given the keyboard with the next frame.
    pub(super) fn hand_to_web_view(&mut self) {
        if matches!(self.active().slot(), Slot::Web(_)) {
            let tab = self.active_id();
            self.held = Some(Held::Web { tab, edit: None });
        }
    }

    /// Escape was pressed with nothing open: whether something of the browser's had the focus. The page of
    /// the active square has it then, and nothing was pressed, answered or asked.
    pub(super) fn leave_chrome(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match self.part_with_focus(window, cx) {
            Part::Page => return false,
            Part::Question => self.go_to_page(window, cx),
            Part::Prompt | Part::Header | Part::Find | Part::Bar => self.back_to_page(window, cx),
        }
        true
    }

    /// Key `k` was pressed: whether it is Tab and goes to "Deny" of what the page of the active square asks
    /// for. It does so while nothing has the focus, and once for each question: who leaves the answers gets
    /// into the page with the next one. From anything in the page Tab goes where it would if that asked for
    /// nothing.
    pub(super) fn tab_to_prompt(
        &mut self,
        k: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(ui) = self.front().and_then(|id| self.ui.get(&id)) else {
            return false;
        };
        let asks = self.active().prompt().map(|prompt| prompt.id);
        let goes = k.key == "tab"
            && !k.modifiers.modified()
            && (self.focus_is_free(window) || self.find_focus.is_focused(window))
            && asks != ui.prompt_reached
            && asks.is_some();
        if goes {
            self.focus_prompt(window, cx);
        }
        goes
    }

    // --- In the bar -------------------------------------------------------------------------------

    /// The tab of the desk in front whose pill has the focus.
    pub(super) fn pill_with_focus(&self, window: &Window) -> Option<TabKey> {
        let mut tabs = self.tabs.desks().current().tabs();
        tabs.find(|tab| {
            let ui = self.ui.get(tab);
            ui.is_some_and(|ui| ui.pill_focus.is_focused(window))
        })
    }

    fn desk_with_focus(&self, window: &Window) -> Option<usize> {
        self.desk_focus.iter().position(|f| f.is_focused(window))
    }

    /// The tab whose pill Tab goes to, the one of its row that it stops at: the one the keyboard is on, or
    /// else the active one.
    pub(super) fn stop_of_tabs(&self, window: &Window) -> TabKey {
        self.pill_with_focus(window).unwrap_or(self.active_id())
    }

    /// The focus of desk `desk`, of which there is one stop of Tab in the same way.
    pub(super) fn focus_of_desk(&self, desk: usize, window: &Window) -> FocusHandle {
        let front = self.tabs.desks().current_index();
        let stop = self.desk_with_focus(window).unwrap_or(front);
        self.desk_focus[desk].clone().tab_stop(desk == stop)
    }

    /// Key `k` was pressed: whether a tab or a desk in the bar has the focus, and the key is one of theirs.
    /// The arrows, Home and End go along them. Delete closes the tab and goes to the one after it, one tab
    /// for each press, and Enter with command or control shows it beside what is on the stage. Enter alone
    /// presses either.
    pub(super) fn key_in_bar(
        &mut self,
        k: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let step = Step::of_key(&k.key).filter(|_| !k.modifiers.modified());
        if let (Some(at), Some(step)) = (self.desk_with_focus(window), step) {
            let to = step.from(at, self.tabs.desks().all().len());
            self.take_focus(&self.desk_focus[to].clone(), window, cx);
            return true;
        }
        let Some(id) = self.pill_with_focus(window) else {
            return false;
        };
        if is_pressed("secondary-enter", k, cx) {
            self.show_tab(id, true, cx);
            return true;
        }
        if let Some(step) = step {
            let desk = self.tabs.desks().current();
            let all: Vec<TabKey> = desk.tabs().collect();
            let at = desk.index_of(id).unwrap_or_default();
            self.focus_pill(all[step.from(at, all.len())], window, cx);
        } else if deletes(k) {
            self.key_now.waits = Some(Once::Closes(id));
        } else {
            return false;
        }
        true
    }

    /// Closes tab `id`, whose pill has the focus.
    pub(super) fn close_from_bar(
        &mut self,
        id: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stay_in_bar(id, window, cx, |w, cx| {
            let _ = w.apply_stage(StageMove::Close(id), cx);
        });
    }

    fn focus_pill(&mut self, id: TabKey, window: &mut Window, cx: &mut Context<Self>) {
        // Its row goes there also where it is the one it was at, and the user scrolled away from it.
        self.in_sight = None;
        cx.notify();
        if let Some(ui) = self.ui.get(&id) {
            self.take_focus(&ui.pill_focus.clone(), window, cx);
        }
    }

    /// Does `act` with tab `id`, whose pill has the focus. The keyboard stays in the bar, whatever is on the
    /// stage after that: at the pill, or, if that tab is gone from the bar, at the next one.
    pub(super) fn stay_in_bar(
        &mut self,
        id: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
        act: impl FnOnce(&mut Self, &mut Context<Self>),
    ) {
        let at = self.tabs.desks().current().index_of(id);
        act(self, cx);
        let desk = self.tabs.desks().current();
        let to = match desk.index_of(id) {
            Some(_) => id,
            None => {
                // There is one always.
                let left: Vec<TabKey> = desk.tabs().collect();
                left[after_one_went(at.unwrap_or_default(), left.len())]
            }
        };
        self.focus_is_placed();
        // That tab may be a new one.
        self.ensure_ui(window, cx);
        self.focus_pill(to, window, cx);
    }
}

/// The key that is called Delete. On the keyboards of Macs that is the one that goes back in a text.
pub(super) const DELETE: &str = match cfg!(target_os = "macos") {
    true => "backspace",
    false => "delete",
};

fn deletes(k: &Keystroke) -> bool {
    (k.key == DELETE || k.key == "delete") && !k.modifiers.modified()
}
