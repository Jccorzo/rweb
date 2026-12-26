//! How the browser quits: by its command, wherever that comes from, and with its window, which the
//! frame around it closes. Both ask first while several tabs hold something ([`crate::quitting`]). The
//! question is an overlay as the others are, and to say yes to it is the one way past it: what brought
//! it up, done again, changes nothing.
//!
//! A platform can end the program by itself, as macOS does from the Dock and when the user logs out.
//! GPUI only tells of that then, and nothing is asked.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::actions::Cancel;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, ClickEvent, Context, FocusHandle, Role, SharedString, Window};
use gpui_kit::{TestSupportExt as _, div, px};

use super::BrowserWindow;
use super::keys::Quit;
use super::overlay::{Said, Told};
use super::theme::chrome_button;
use crate::layers::Overlay;
use crate::quitting::{afterwards, asks, question};

/// How wide the question is at most, in pixels: what becomes of the tabs is on two lines or three then.
const WIDE_PX: f32 = 400.0;

/// What of the window is about quitting.
pub(super) struct Quitting {
    /// The answers to the question, "Cancel" first.
    focus: [FocusHandle; 2],
    /// The program was told to end.
    ends: Rc<Cell<bool>>,
}

impl Quitting {
    /// Has `window` hear of both ways to quit.
    pub(super) fn new(window: &Window, cx: &mut Context<BrowserWindow>) -> Self {
        let (view, own) = (cx.weak_entity(), window.window_handle());
        let closed = view.clone();
        window.on_window_should_close(cx, move |window, cx| {
            let may = closed.update(cx, |w, cx| w.may_close(window, cx));
            may.unwrap_or(true)
        });
        // The command is the application's: a menu of the system may send it while no window is in front.
        // Who hears of it first after this ends the program (`super::keys::init`), and does as soon as
        // there is nothing to ask, or no window for it.
        let ends = Rc::new(Cell::new(false));
        let is_answered = ends.clone();
        let app: &mut App = cx;
        app.on_action(move |_: &Quit, cx: &mut App| {
            let is_open = !is_answered.get() && cx.windows().contains(&own);
            let Some(view) = view.upgrade().filter(|_| is_open) else {
                cx.propagate();
                return;
            };
            cx.stop_propagation();
            // The window may be the one that sends it now.
            cx.defer(move |cx| {
                let _ = own.update(cx, |_, window, cx| {
                    view.update(cx, |w, cx| w.quit(window, cx));
                });
            });
        });
        Self {
            focus: [(); 2].map(|()| cx.focus_handle().tab_index(1).tab_stop(true)),
            ends,
        }
    }

    /// What has the focus first while it asks.
    pub(super) fn cancel(&self) -> &FocusHandle {
        &self.focus[0]
    }
}

impl BrowserWindow {
    /// Whether the program was told to end.
    pub fn is_quitting(&self) -> bool {
        self.quitting.ends.get()
    }

    /// Quits the browser, or asks first.
    fn quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.asks_first(window, cx) {
            self.end(cx);
        }
    }

    /// Whether the window may be closed, as the frame around it wants to: the browser quits with it.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.asks_first(window, cx) {
            return false;
        }
        self.keep_window(window, cx);
        self.keep_session(cx);
        true
    }

    /// Whether the question is open now. It opens if there is something to ask, and stays open until it
    /// is answered.
    fn asks_first(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.is_quitting() || self.smoke.is_some() {
            return false;
        }
        let is_open = self.overlay == Some(Overlay::Quit);
        if !is_open && !asks(&self.tabs) {
            return false;
        }
        if !is_open {
            self.adopt_native_focus(cx);
            if self.is_in_menu(window) {
                // That of a text field would lie over the question and have its keys.
                window.dispatch_action(Box::new(Cancel), cx);
            }
            self.set_overlay(Some(Overlay::Quit), cx);
            // It says what is there at the next start, and that is of the disk as it is now.
            self.write_session(cx);
        }
        // Nobody would see it in a window that is put away.
        window.activate_window();
        true
    }

    /// Ends the program, by the same command, which nothing keeps now. What is still to be written is
    /// written then ([`BrowserWindow::with_file`], [`BrowserWindow::with_session`]).
    fn end(&mut self, cx: &mut Context<Self>) {
        self.quitting.ends.set(true);
        cx.defer(|cx| cx.dispatch_action(&Quit));
    }

    /// The question, in the middle of the window, with what becomes of the tabs below it. Where there is little
    /// room the words give way to the answers.
    pub(super) fn render_quit(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let colors = self.colors();
        let asked = SharedString::from(question(&self.tabs));
        let after = afterwards(&self.tabs, self.keeps()).map(SharedString::from);
        let [cancel, quit] = &self.quitting.focus;
        let button = |id: &'static str, says: &'static str, focus: &FocusHandle| {
            // Enter is for the one with the focus, also when a pointer brought the question up.
            let line = match focus.is_focused(window) {
                true => colors.text,
                false => colors.line_strong,
            };
            chrome_button(id, says, says, colors)
                .role(Role::Button)
                .track_focus(focus)
                .border_color(line)
                .h(px(24.))
                .flex()
                .items_center()
        };
        // The second click of two at the place where the first brought the question up is no answer.
        let cancel = button("quit-cancel", "Cancel", cancel).on_click(cx.listener(
            |this, click: &ClickEvent, _, cx| {
                if click.click_count() == 1 {
                    this.set_overlay(None, cx);
                }
            },
        ));
        let quit = button("quit-now", "Quit", quit).on_click(cx.listener(
            |this, click: &ClickEvent, _, cx| {
                if click.click_count() == 1 {
                    this.end(cx);
                }
            },
        ));
        let below = after.clone().map(|after| {
            let line = div().id("quit-after").test_support();
            line.text_color(colors.faint).child(after)
        });
        let words = div()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(asked.clone())
            .children(below);
        let answers = div()
            .flex_none()
            .flex()
            .flex_row()
            .justify_end()
            .gap(px(8.))
            .child(cancel)
            .child(quit);
        let panel = div()
            .id("quit")
            .test_support()
            .role(Role::Dialog)
            .aria_label(asked.clone())
            .when_some(after, |d, after| d.aria_description(after))
            .flex()
            .flex_col()
            .min_w_0()
            .max_w(px(WIDE_PX))
            .max_h_full()
            .gap(px(14.))
            .p(px(14.))
            .rounded(px(8.))
            .border_1()
            .border_color(colors.line_strong)
            .bg(colors.raised)
            .text_color(colors.text)
            .text_size(px(13.))
            .occlude()
            .child(words)
            .child(answers);
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p(px(8.))
            .child(Told {
                element: panel,
                said: Said::Modal,
            })
            .into_any_element()
    }
}
