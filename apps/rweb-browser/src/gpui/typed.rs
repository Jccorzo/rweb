//! The address field of a square: what Enter does with what is typed in it, and the line below the header
//! that says so.
//!
//! An address, a search and a question can all be typed there. What the text means is
//! [`ComposerInput::parse`]'s to say, for the line and for Enter alike, and where it opens is
//! [`crate::tabs::Tabs`]' ([`Place::Here`]). While the user types nobody is told anything of it. When
//! nothing comes of it the field stays, with what was typed, and the line says why.

use gpui_kit::component::input::InputState;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, Entity, Window, div, px};

use super::composer::line;
use super::theme::chrome_button;
use super::{BrowserWindow, is_composing};
use crate::address::{Address, Refused};
use crate::providers::{ComposerInput, ComposerRefused};
use crate::tab::BrowserTab;
use crate::tabs::Place;
use crate::urlbar::{Typing, TypingEvent};
use crate::web::TabKey;

/// How high the line is at least, in pixels.
pub(super) const LINE_PX: f32 = 20.0;

impl BrowserWindow {
    /// What `text` means in an address field: the user's own search gets it, where it is no address and
    /// names no service.
    fn typed_as_address(&self, text: &str) -> Result<ComposerInput, ComposerRefused> {
        ComposerInput::parse(text, &[self.services.registry.search()])
    }

    /// Enter was pressed in `field`, the address field of tab `id`.
    pub(super) fn enter_address(
        &mut self,
        id: TabKey,
        field: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_composing(field, window, cx) {
            // It says that what an input method composes is as it is to be.
            self.end_composition(window, cx);
            return;
        }
        let text = field.read(cx).value().to_string();
        let opened = match self.typed_as_address(&text) {
            Err(ComposerRefused::Empty) => {
                // There is nothing to do, and nothing to go on with.
                self.take_focus(&self.focus.clone(), window, cx);
                Ok(())
            }
            Err(why) => Err(why.to_string()),
            Ok(typed) => self.open_typed(&typed, Place::Here(id), cx),
        };
        if self.typed_is_done(id, text, opened) {
            return cx.notify();
        }
        field.update(cx, |s, cx| {
            let end = s.text().len();
            s.set_selected_range(end..end, cx);
        });
        cx.notify();
    }

    /// `text` was typed in the address field of tab `id`, and what it is for was `opened`, or why not: then
    /// it is still there for the user to go on from. Returns whether it was.
    fn typed_is_done(&mut self, id: TabKey, text: String, opened: Result<(), String>) -> bool {
        let event = match opened {
            Ok(()) => TypingEvent::Escape,
            Err(error) => TypingEvent::Refused { text, error },
        };
        let is_done = event == TypingEvent::Escape;
        // It may be gone: what is for several services takes the place of an empty tab.
        if let Some(tab) = self.tabs.tab_mut(id) {
            tab.type_event(event);
        }
        is_done
    }

    /// The line below the header of square `id`, while the user types in its address field: what Enter
    /// does, or why nothing came of it. A press elsewhere ends the typing at once, and this with the release
    /// ([`super::gestures::Pointer::typed`]).
    pub(super) fn render_typed(&self, id: TabKey, cx: &mut Context<Self>) -> Option<AnyElement> {
        let colors = self.colors();
        let typing = self.tabs.tab(id)?.typing();
        let mut pressed = self.pointer.typed.iter();
        let typing = match pressed.find(|(tab, _)| *tab == id) {
            Some((_, typed)) if !typing.is_text() => typed,
            _ => typing,
        };
        let typed = self.typed_as_address(typing.text()?);
        let registry = &self.services.registry;
        let says = match (typing, &typed) {
            (Typing::Refused { error, .. }, _) => Err(error.clone()),
            (_, Err(ComposerRefused::Empty)) => return None,
            (_, Err(why)) => Ok(why.to_string()),
            (_, Ok(typed)) => Ok(match self.tabs.says(typed, Place::Here(id), registry) {
                Ok(says) => format!("{says}{}", self.lacking(typed)),
                Err(why) => why.to_string(),
            }),
        };
        let is_refused = says.is_err();
        let (says, color) = match says {
            Ok(says) => (says, colors.text),
            Err(why) => (why, colors.error),
        };
        let https = match typed {
            Err(ComposerRefused::Address(Refused::PlainHttp(https))) if is_refused => Some(https),
            _ => None,
        };
        let row = div()
            .flex_shrink(1000.)
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_x(px(8.))
            .px(px(10.))
            .bg(colors.raised)
            .border_b_1()
            .border_color(colors.line)
            // A press on it is none beside the field: what is typed there stays.
            .on_any_mouse_down(cx.listener(move |this, _, window, cx| {
                this.address_pressed(id);
                window.prevent_default();
                cx.stop_propagation();
            }))
            .child(
                line("url-says", says, color)
                    .min_w_0()
                    .min_h(px(LINE_PX))
                    .py(px(2.))
                    .text_size(px(12.))
                    .line_height(px(LINE_PX - 4.0)),
            )
            .children(https.map(|https| {
                chrome_button("url-https", "Open with https", "Open with https", colors)
                    .tab_index(self.stop_in_header(id))
                    .text_size(px(12.))
                    .border_color(colors.line_strong)
                    .my(px(2.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_with_https(id, https.clone(), cx)
                    }))
            }));
        Some(row.into_any_element())
    }

    /// The user pressed the button that opens `https` in place of the address they typed in tab `id`.
    fn open_with_https(&mut self, id: TabKey, https: Address, cx: &mut Context<Self>) {
        let typed = self.tabs.tab(id).map(BrowserTab::typing);
        let text = typed.and_then(Typing::text).unwrap_or_default().to_owned();
        let opened = self.open_typed(&ComposerInput::Open(https), Place::Here(id), cx);
        self.typed_is_done(id, text, opened);
        cx.notify();
    }

    /// What of the services `typed` is for lacks something, as a sentence for each.
    fn lacking(&self, typed: &ComposerInput) -> String {
        let ComposerInput::Launch(launch) = typed else {
            return String::new();
        };
        let lacks = |id| Some((id, self.services.lacks(id)?));
        let lacking = launch.providers().iter().copied().filter_map(lacks);
        lacking
            .map(|(id, lacks)| format!(". {} {lacks}", id.name()))
            .collect()
    }

    /// An empty tab is asked where to go as soon as it is the one the user sees: its address field opens
    /// ([`BrowserWindow::give_focus`]).
    pub(super) fn open_empty_address(&mut self, id: TabKey) {
        if let Some(tab) = self.tabs.tab_mut(id).filter(|tab| tab.is_blank()) {
            let current = String::new();
            tab.type_event(TypingEvent::Focus { current });
            self.services.look_up_again();
        }
    }

    /// The field of tab `id`'s address has what the tab says is typed there: that was moved without the
    /// field, unless the user is in it.
    pub(super) fn fill_address(&mut self, id: TabKey, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.tabs.tab(id).map(BrowserTab::typing);
        let typed = typed.and_then(Typing::text).map(str::to_owned);
        if let (Some(text), Some(ui)) = (typed, self.ui.get(&id))
            && !super::has_focus(&ui.url, window, cx)
            && ui.url.read(cx).value() != text
        {
            ui.url.clone().update(cx, |s, cx| {
                s.set_value(text, window, cx);
                let end = s.text().len();
                s.set_selected_range(end..end, cx);
            });
        }
    }
}
