//! The short ways of the keyboard through the window ([`crate::around`]): the key that goes from one part
//! of it to the next, Escape on a button of the browser's, and Tab to what a page asks for.

use gpui_kit::{App, Context, Focusable as _, Keystroke, Window};

use super::BrowserWindow;
use super::overlays::Held;
use crate::around::Part;
use crate::find::FindBar;
use crate::tab::Slot;

impl BrowserWindow {
    // --- From one part to the next ----------------------------------------------------------------

    /// The part of the window that has the focus. While nothing has it, it is the page's: that has the
    /// keys then.
    fn part_with_focus(&self, window: &Window, cx: &App) -> Part {
        let ui = self.front().and_then(|id| self.ui.get(&id));
        let in_page = ui.is_some_and(|ui| ui.focused(window, cx).is_some());
        if in_page || self.focus_is_free(window) || self.edit_goes_to_web_view() {
            return Part::Page;
        }
        if self.find_focus.contains_focused(window, cx) {
            return Part::Find;
        }
        match ui {
            Some(ui) if ui.prompt_focus.iter().any(|f| f.is_focused(window)) => Part::Prompt,
            Some(ui) if ui.square_focus.contains_focused(window, cx) => Part::Header,
            _ => Part::Bar,
        }
    }

    /// Gives the focus to the next part of the window, or to the one before it unless it goes `forward`:
    /// the page, find, "Deny" of what the page asks for, the address, or the active tab in the bar. As a
    /// command does, it closes the overlay that is open first, and goes on from where the focus is without
    /// one. While something is dragged it does nothing.
    pub(super) fn go_round(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.drag.is_moving() {
            return;
        }
        self.leave_overlay(window, cx);
        let at = self.part_with_focus(window, cx);
        let next = at.next(forward, |part| match part {
            Part::Page | Part::Header => self.front().is_some(),
            Part::Find => matches!(self.find, FindBar::Open { .. }),
            Part::Prompt => self.asks(),
            Part::Bar => true,
        });
        let (Some(next), Some(ui)) = (next, self.ui.get(&self.active_id())) else {
            return;
        };
        let to = match next {
            Part::Page => return self.back_to_page(window, cx),
            Part::Find => self.find_input.focus_handle(cx),
            Part::Prompt => ui.prompt_focus[0].clone(),
            Part::Header if self.active().typing().is_text() => ui.url.focus_handle(cx),
            Part::Header => ui.address_focus.clone(),
            Part::Bar => ui.pill_focus[0].clone(),
        };
        self.release_native_focus();
        self.focus_is_placed();
        self.take_focus(&to, window, cx);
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
        if matches!(self.active().slot(), Slot::Web(_)) {
            // It is handed on to that with the next frame.
            self.held = Some(Held::Web {
                tab: id,
                edit: None,
            });
        }
        self.give_focus(id, window, cx);
        cx.notify();
    }

    /// Escape was pressed with nothing open: whether something of the browser's had the focus. The page of
    /// the active square has it then, and nothing was pressed or answered.
    pub(super) fn leave_chrome(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let leaves = self.part_with_focus(window, cx) != Part::Page;
        if leaves {
            self.back_to_page(window, cx);
        }
        leaves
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
            && self.focus_is_free(window)
            && asks != ui.prompt_reached
            && asks.is_some();
        if goes {
            self.focus_prompt(window, cx);
        }
        goes
    }
}
