//! Find in the window: one row with one field, whose query is searched for in every square on the
//! stage. What was found is the tabs' to know ([`crate::find::StageFind`]); here are the row, and
//! what is searched and marked in the pages.
//!
//! A square is searched once its page is drawn, whenever what it shows may have changed
//! ([`BrowserWindow::search_stage`]), so whatever comes on the stage is searched while find is open.
//! Only the user closes it; its row alone goes while a page needs the room for what it asks
//! ([`BrowserWindow::find_has_row`]). All that is found is marked, and what scrolls is one square
//! at a time: the active one to its first match while the user types, and the one a step goes to. In
//! that square is the current match, the only one there is ([`BrowserWindow::searched`]).
//!
//! A document keeps its own matches. Those of an interactive page are the window's (`TabUi::find`):
//! they are searched for before the page's elements are made, which show them (`marks.rs`), and where
//! they are is known of the last frame (`scroll.rs`). What changed since a frame was drawn is not known
//! yet, neither what is in it nor where the reader is there, so find goes nowhere before the next one
//! ([`BrowserWindow::go`]).

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Element, Entity, EntityInputHandler as _, FontWeight, Role, SharedString,
    Task, TestSupportExt as _, Window, div, px,
};
use rweb_flow::gpui::DocumentFlow;

use super::overlay::{Said, Told};
use super::scroll::PageScrolls;
use super::theme::{FIND_PX, chrome_button, has_the_keyboard_go_to, on_paper};
use super::{BrowserWindow, TabUi, has_focus, is_composing};
use crate::find::{
    HitsTold, NotSearched, STAGE_FIND, Searched, StageFindEvent, StageSearch, StepTo, TYPING_RESTS,
};
use crate::header::{ADDRESS_PX, HeaderPart, HeaderRoom, LEAST_HANDLE_PX};
use crate::page::PageFrame;
use crate::tab::{BrowserTab, Slot};
use crate::tips::Tip;
use crate::web::TabKey;

/// How much room the find row has for what was found in one page, in pixels, where the field gives way for
/// nothing: "1 of 200+".
const COUNT_PX: f32 = 60.0;

/// Where find goes.
#[derive(Clone, Copy, Debug)]
pub(super) enum Goes {
    /// In the page of this tab to the first match from where the reader is, for they typed.
    Typed(TabKey),
    /// To the next match through the squares, or to the previous one.
    Step {
        /// To the next.
        forward: bool,
    },
}

/// To which match of a page.
#[derive(Clone, Copy)]
enum To {
    /// The first from where the reader is, for they typed.
    Typed,
    /// This one of its matches.
    Match(usize),
    /// The next from where the reader is, or the previous one: none is the current one.
    Step { forward: bool },
}

/// What assistive technology is told of what find found.
#[derive(Default)]
pub(super) struct Telling {
    told: HitsTold,
    /// Has it told once the user has stopped typing.
    rest: Option<Task<()>>,
}

/// `count`, which assistive technology reads out whenever it says something else, wherever the user is.
fn read_out<E: Element>(count: E) -> Told<E> {
    Told {
        element: count,
        said: Said::Live,
    }
}

impl TabUi {
    /// The interactive page shown is searched for something else from now on, or for nothing.
    fn leave_query(&mut self) {
        self.find.leave();
        if let Some(page) = &self.scrolls {
            page.match_left();
        }
    }
}

impl BrowserWindow {
    /// Whether find is open.
    pub(super) fn find_is_open(&self) -> bool {
        self.tabs.stage_find().query().is_some()
    }

    /// The find field.
    #[cfg(feature = "gpui-test")]
    pub fn find_field(&self) -> &Entity<InputState> {
        &self.find_input
    }

    /// Opens find and gives its field the focus, with what it holds from before selected: that is
    /// searched for, until something else is typed in its place.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_native_focus();
        self.set_overlay(None, cx);
        self.end_composition(window, cx);
        self.find_input.update(cx, |s, cx| {
            s.focus(window, cx);
            s.select_all(window, cx);
        });
        if !self.find_is_open() {
            let query = self.find_input.read(cx).value().to_string();
            self.find_text(&query, cx);
        }
        self.focus_is_placed();
        cx.notify();
    }

    /// Searches every square on the stage for `query`, and has the active one go to its first match
    /// from where the reader is. No other one scrolls. Opens find if it is closed. The field of the row
    /// keeps what it holds.
    pub fn find_text(&mut self, query: &str, cx: &mut Context<Self>) {
        self.look_for(query, cx);
        if let Some(id) = self.front().filter(|_| !query.is_empty()) {
            self.go(Goes::Typed(id), cx);
        }
    }

    /// Searches every square on the stage for `query` and marks what is found, with find open from now on.
    /// None scrolls.
    fn look_for(&mut self, query: &str, cx: &mut Context<Self>) {
        self.find_goes.clear();
        self.find_told.told.typed(cx.background_executor().now());
        self.find_told.rest = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TYPING_RESTS).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
        if self.tabs.stage_find().query() != Some(query) {
            // Those of another query are no match of this one, also where no square shows them now.
            self.ui.values_mut().for_each(TabUi::leave_query);
        }
        self.tabs.apply_find(StageFindEvent::Open);
        self.tabs
            .apply_find(StageFindEvent::Query(query.to_owned()));
        if query.is_empty() {
            self.unmark(cx);
        } else {
            self.search_stage(cx);
        }
        cx.notify();
    }

    /// Goes to the next (`forward`) or previous match, in whatever square it is. The active one
    /// stays that, and the focus where it is.
    pub fn find_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.go(Goes::Step { forward }, cx);
        cx.notify();
    }

    /// Closes find, and what it marked goes with its row, on every desk: this is the one way find
    /// closes. If its field or a button beside that had the focus, the active square has it with the next
    /// frame.
    pub fn close_find(&mut self, cx: &mut Context<Self>) {
        self.tabs.apply_find(StageFindEvent::Close);
        self.refocus |= self.seen_in_find;
        self.find_told = Telling::default();
        self.unmark(cx);
        cx.notify();
    }

    fn unmark(&mut self, cx: &mut Context<Self>) {
        for ui in self.ui.values_mut() {
            ui.leave_query();
            if ui.document.read(cx).flow().finder().query().is_some() {
                ui.document.update(cx, |d, cx| d.clear_find(cx));
            }
        }
    }

    /// Searches the squares that are still to be searched for the query, and marks what is found in
    /// them. One whose page was not drawn since it changed is left to the frame that draws it.
    pub(super) fn search_stage(&mut self, cx: &mut Context<Self>) {
        for search in self.tabs.to_search() {
            let ui = self.ui.get(&search.tab);
            let Some(ui) = ui.filter(|ui| ui.drawn == Some(search.revision)) else {
                continue;
            };
            let scene = ui.scene.is_some();
            if ui.shows_document() {
                let mark = |d: &mut DocumentFlow, cx: &mut Context<DocumentFlow>| {
                    d.mark_find(&search.query, STAGE_FIND, cx)
                };
                let summary = ui.document.update(cx, mark);
                self.searched(search, Searched::Found(summary), cx);
            } else if let Some(page) = self.interactive_page(search.tab) {
                self.search_page(search.tab, &page, cx);
            } else {
                let slot = self.tabs.tab(search.tab).map(BrowserTab::slot);
                let searched = match slot {
                    Some(Slot::Web(_)) => Searched::LeftOut(NotSearched::HtmlPage),
                    _ if scene => Searched::LeftOut(NotSearched::Scene),
                    _ => Searched::NoPage,
                };
                self.searched(search, searched, cx);
            }
        }
    }

    /// Searches `page`, the interactive one tab `id` shows now, if it is still to be searched, and
    /// marks what is found in it. The frame that draws the page does so before it makes its elements.
    pub(super) fn search_page(&mut self, id: TabKey, page: &PageFrame, cx: &mut Context<Self>) {
        let search = self.tabs.to_search().into_iter().find(|s| s.tab == id);
        let (Some(search), Some(ui)) = (search, self.ui.get_mut(&id)) else {
            return;
        };
        ui.find.search(page, &search.query);
        let summary = ui.find.summary();
        self.searched(search, Searched::Found(summary), cx);
    }

    /// Has find go there: now, or once the next frame is drawn if that is to say first where the reader
    /// is, or what is found in a page that changed.
    fn go(&mut self, goes: Goes, cx: &mut Context<Self>) {
        if self.find_goes.is_empty() && self.can_go(goes) {
            self.go_now(goes, cx);
        } else {
            self.find_goes.push(goes);
        }
    }

    /// Has find go where it is still to go, once the frame being made is drawn.
    pub(super) fn go_after_frame(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.find_goes.is_empty() {
            cx.defer_in(window, |this, _, cx| {
                for goes in std::mem::take(&mut this.find_goes) {
                    this.go_now(goes, cx);
                }
                cx.notify();
            });
        }
    }

    /// Whether the last frame says all that is to be known for it.
    fn can_go(&self, goes: Goes) -> bool {
        let left = self.tabs.to_search();
        let (from, searched) = match goes {
            Goes::Typed(id) => (Some(id), left.iter().all(|s| s.tab != id)),
            Goes::Step { forward } => {
                let to = self.tabs.find_step(forward);
                let from_here = to.filter(|(_, to)| *to == StepTo::FromHere);
                (from_here.map(|(tab, _)| tab), left.is_empty())
            }
        };
        let page = from.and_then(|id| self.ui.get(&id)?.scrolls.as_ref());
        searched && page.is_none_or(PageScrolls::is_known)
    }

    fn go_now(&mut self, goes: Goes, cx: &mut Context<Self>) {
        match goes {
            Goes::Typed(id) => self.go_to_match(id, To::Typed, cx),
            Goes::Step { forward } => match self.tabs.find_step(forward) {
                Some((id, StepTo::Match(n))) => self.go_to_match(id, To::Match(n), cx),
                Some((id, StepTo::FromHere)) => self.go_to_match(id, To::Step { forward }, cx),
                None => {}
            },
        }
    }

    /// Goes to a match in the page of tab `id`, if that is still on the stage: it is the current one, and
    /// comes into view.
    fn go_to_match(&mut self, id: TabKey, to: To, cx: &mut Context<Self>) {
        let Some(query) = self.tabs.stage_find().query().map(str::to_owned) else {
            return;
        };
        let frame = self.interactive_page(id);
        let on_screen = self.tabs.desks().is_on_screen(id);
        let Some(ui) = self.ui.get_mut(&id).filter(|_| on_screen) else {
            return;
        };
        let Some(revision) = ui.drawn else { return };
        let summary = if ui.shows_document() {
            let summary = ui.document.update(cx, |d, cx| {
                // It is marked already, unless its page could not be searched since it changed.
                d.mark_find(&query, STAGE_FIND, cx);
                match to {
                    To::Typed => d.find_from_here(cx),
                    To::Match(n) => d.find_to(Some(n), cx),
                    To::Step { forward: true } => d.find_next(cx),
                    To::Step { forward: false } => d.find_previous(cx),
                }
            });
            if summary.current.is_some() {
                // That is where the reader is now, not where they left the page before.
                ui.awaited = None;
            }
            summary
        } else if let Some((page, frame)) = ui.scrolls.as_ref().zip(frame) {
            let ahead = |node| page.ahead(node);
            let to = match to {
                To::Typed => ui.find.typed(&frame, page.shows_place(), ahead),
                To::Match(n) => Some(n),
                To::Step { forward } => ui.find.step(forward, ahead),
            };
            if to.is_some() {
                ui.find.go_to(to);
                page.match_gone_to();
            }
            ui.find.summary()
        } else {
            return;
        };
        let search = StageSearch {
            tab: id,
            query,
            revision,
        };
        self.searched(search, Searched::Found(summary), cx);
    }

    /// The document of tab `id` says that what is found in it is something else, or which match is the
    /// current one: it grew, or the user went to a match with a key of the document's own.
    pub(super) fn document_searched(&mut self, id: TabKey, cx: &mut Context<Self>) {
        let query = self.tabs.stage_find().query();
        let (Some(query), Some(ui)) = (query, self.ui.get(&id)) else {
            return;
        };
        let flow = ui.document.read(cx).flow();
        let summary = flow.find_summary();
        if flow.finder().query() != Some((query, STAGE_FIND))
            || self.tabs.found_in(id) == Some(summary)
        {
            return;
        }
        let Some(revision) = ui.drawn else { return };
        let search = StageSearch {
            tab: id,
            query: query.to_owned(),
            revision,
        };
        self.searched(search, Searched::Found(summary), cx);
        cx.notify();
    }

    /// `searched` came of `search`. Everything found in a square goes through here, for of all matches
    /// one at most is the current one: when it is in this square, no other page has one any more, on
    /// whatever desk its tab is, nor a place typing would go on from.
    fn searched(&mut self, search: StageSearch, searched: Searched, cx: &mut Context<Self>) {
        if searched.is_current() {
            for (_, ui) in self.ui.iter_mut().filter(|(id, _)| **id != search.tab) {
                ui.find.go_to(None);
                if ui.document.read(cx).flow().finder().place().is_some() {
                    ui.document.update(cx, |d, cx| d.find_to(None, cx));
                }
            }
        }
        self.tabs
            .apply_find(StageFindEvent::Summary { search, searched });
    }

    /// An event of the find field.
    pub(super) fn on_find_event(
        &mut self,
        state: &Entity<InputState>,
        ev: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            // Closed, find stays closed: what was being composed stands once its field is left.
            InputEvent::Change if self.find_is_open() => {
                let q = state.read(cx).value().to_string();
                // What was being composed stands once the field is left, by a press in a page as well: what is
                // under the pointer then stays there.
                match has_focus(state, window, cx) {
                    true => self.find_text(&q, cx),
                    false => self.look_for(&q, cx),
                }
            }
            // It says that what an input method composes is as it is to be, and that is searched for.
            InputEvent::PressEnter { .. } if is_composing(state, window, cx) => {
                self.end_composition(window, cx);
            }
            InputEvent::PressEnter { shift, .. } => self.find_step(!shift, cx),
            // A press or Tab takes the focus by itself, and what is composed is searched for then.
            InputEvent::Blur => state.update(cx, |s, cx| s.unmark_text(window, cx)),
            _ => {}
        }
    }

    /// The find row, while find has one: above the stage, of the same height always. What was found is
    /// said before the field, which stays where it is while it is typed in, whatever is found, as long as
    /// that is no more than there is room for ([`COUNT_PX`]). For more, and in a narrow window, the field gives
    /// way first, then what is said, from its end, and the buttons do not.
    pub(super) fn render_find(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.find_has_row(window) {
            // What has the focus for it meanwhile (`BrowserWindow::bring_focus_back`).
            let place = || div().track_focus(&self.find_focus).into_any_element();
            return self.find_is_open().then(place);
        }
        self.hint_find(window, cx);
        let colors = self.colors();
        let now = cx.background_executor().now();
        let told = self.find_told.told.at(now, self.tabs.find_label());
        let told = Some(SharedString::from(told.to_owned())).filter(|told| !told.is_empty());
        let total = self.tabs.find_total();
        let hits = total.is_some_and(|total| total.hits > 0);
        // As wide as the room for it at the least, so that it goes on beyond the end of that, and not
        // beyond its beginning, where there is more of it.
        let said = total.map(|total| {
            div()
                .id("find-said")
                .test_support()
                .flex()
                .flex_row()
                .justify_end()
                .min_w_full()
                .child(
                    div()
                        .when(total.is_nothing(), |d| d.text_color(colors.error))
                        .child(total.found()),
                )
                .children(total.left_out().map(|pages| format!("\u{a0}· {pages}")))
        });
        // The buttons follow the field in the order of Tab. Where there is no hit to go to they are no
        // stops of it.
        let step = |tip, id, sign, label, forward| {
            let button = self
                .tipped(tip, chrome_button(id, sign, label, colors))
                .tab_index(0)
                .role(Role::Button);
            let go = cx.listener(move |this, _, _, cx| this.find_step(forward, cx));
            match hits {
                true => button.on_click(go).into_any_element(),
                false => button.tab_stop(false).opacity(0.35).into_any_element(),
            }
        };
        let close = chrome_button("find-close", "×", "Close find (Esc)", colors);
        Some(
            div()
                .id("find-bar")
                .test_support()
                .track_focus(&self.find_focus)
                .flex_none()
                .h(px(FIND_PX))
                .overflow_hidden()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .bg(colors.raised)
                .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
                .child(read_out(
                    div()
                        .id("find-count")
                        .test_support()
                        .role(Role::Status)
                        .when_some(told, |d, told| d.aria_label(told.clone()).aria_value(told))
                        .flex_grow(1.)
                        .flex_shrink(1.)
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(12.))
                        .flex()
                        .flex_col()
                        .items_start()
                        .child(div().w(px(COUNT_PX)))
                        .children(said),
                ))
                .child(
                    div()
                        .id("find-field")
                        .test_support()
                        .w(px(240.))
                        .min_w(px(60.))
                        .flex_shrink(1000.)
                        .text_color(on_paper().text)
                        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                        .on_any_mouse_down(has_the_keyboard_go_to(&self.find_input))
                        // So its menu is wherever it is pressed.
                        .child(Input::new(&self.find_input).py_0()),
                )
                .child(step(
                    Tip::FindPrevious,
                    "find-previous",
                    "↑",
                    "Previous hit (Shift+Enter)",
                    false,
                ))
                .child(step(
                    Tip::FindNext,
                    "find-next",
                    "↓",
                    "Next hit (Enter)",
                    true,
                ))
                .child(
                    self.tipped(Tip::FindClose, close)
                        .tab_index(0)
                        .role(Role::Button)
                        .on_click(cx.listener(|this, _, _, cx| this.close_find(cx))),
                )
                .into_any_element(),
        )
    }

    /// What find says of the square of tab `id`: how much was found in it, and which of that is the
    /// current match, where it stands out from the other squares; or that it was not searched.
    fn render_hits(&self, id: TabKey) -> Option<AnyElement> {
        let searched = self.tabs.searched(id)?;
        let text = SharedString::from(searched.label()?);
        let colors = self.colors();
        Some(
            div()
                .id("hits")
                .test_support()
                // What one is called is its value.
                .role(Role::Label)
                .aria_value(text.clone())
                .flex_none()
                .text_size(px(12.))
                .map(|d| match searched.is_current() {
                    true => d
                        .px(px(5.))
                        .rounded(px(4.))
                        .bg(colors.line)
                        .text_color(colors.text),
                    false => d.text_color(colors.faint),
                })
                .child(text)
                .into_any_element(),
        )
    }

    /// The `address` in the header of square `id`, with the room to take hold of the header, and beside it
    /// how large the texts of its page are, where that is not as usual, and how much find found there. For
    /// these the path gives way and nothing else does: where the room it has is not enough for one, it is as if
    /// there was nothing to say of that. The host never gets shorter for them.
    pub(super) fn beside_address(
        &self,
        id: TabKey,
        tab: &BrowserTab,
        room: HeaderRoom,
        address: impl IntoIterator<Item = AnyElement>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let has_path = room.has(HeaderPart::Path);
        // A narrow header keeps no room to be taken hold of, whatever is said in it.
        let handle = match room.has(HeaderPart::Handle) {
            true => LEAST_HANDLE_PX,
            false => 0.0,
        };
        // All of the address but the path is as wide as this, which is not seen: its words, and what is
        // around them. By that it is seen what fits beside it.
        let words = tab.asked().zip(tab.label()).map(|(address, label)| {
            let label = label.says();
            div()
                .invisible()
                .h(px(0.))
                .whitespace_nowrap()
                .font_weight(FontWeight::BOLD)
                .pr(px(ADDRESS_PX + handle))
                .child(format!("{label}{}", address.host()))
        });
        let address = div()
            .relative()
            .flex_grow(1.)
            .flex_shrink(1.)
            .min_w_0()
            .h_full()
            .children(words)
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .children(address),
            );
        let size = self.text_size_button(id, tab, window, cx);
        // What does not fit goes on a second line, which is out of sight.
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_x(px(4.))
            .child(address)
            .children(size.filter(|_| has_path))
            .children(self.render_hits(id).filter(|_| has_path))
            .into_any_element()
    }

    /// Has the empty find field say what is searched: this page, or these.
    fn hint_find(&self, window: &mut Window, cx: &mut Context<Self>) {
        let hint = match self.tabs.desks().on_screen().len() > 1 {
            true => "Find in these pages",
            false => "Find in this page",
        };
        self.find_input.update(cx, |s, cx| {
            if s.presentation().placeholder() != hint {
                s.set_placeholder(hint, window, cx);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::accesskit::{Live, Node};

    use super::*;

    /// A status is not read out for being one, but for being live.
    #[test]
    fn what_was_found_is_read_out() {
        let count = read_out(div().id("count").aria_label("1 of 3").aria_value("1 of 3"));
        assert_eq!(count.a11y_role(), Some(Role::Status));
        let mut node = Node::new(Role::Status);
        count.write_a11y_info(&mut node);
        assert_eq!(node.live(), Some(Live::Polite));
        assert_eq!(
            (node.label(), node.value()),
            (Some("1 of 3"), Some("1 of 3"))
        );
    }
}
