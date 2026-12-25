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
//! A document keeps its own matches. Those of an interactive page are the window's (`TabUi::marks`):
//! they are searched for before the page's elements are made, which show them (`marks.rs`), and where
//! they are is known of the last frame (`scroll.rs`).

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, EntityInputHandler as _, FontWeight, Role, SharedString,
    TestSupportExt as _, Window, div, px,
};
use rweb_flow::flow::FindSummary;
use rweb_flow::gpui::DocumentFlow;

use super::theme::{FIND_PX, chrome_button, on_paper};
use super::{BrowserWindow, TabUi};
use crate::find::{NotSearched, STAGE_FIND, Searched, StageFindEvent, StageSearch, find_in_page};
use crate::header::{HANDLE_PX, HeaderPart, HeaderRoom};
use crate::page::PageFrame;
use crate::tab::{BrowserTab, Slot};
use crate::urlbar::UrlBar;
use crate::web::TabKey;

/// Where find goes in a page.
#[derive(Clone, Copy)]
enum Goes {
    /// To the first match from where the reader is.
    FromHere,
    /// To this one of its matches.
    To(usize),
}

impl TabUi {
    /// Marks what is found of `query` in `page`, the interactive one the tab shows: the one place its
    /// marks come from. The current match stays that where it is still found in the same place, and
    /// else there is none.
    fn mark(&mut self, page: &PageFrame, query: &str) {
        let current = self.at_mark.and_then(|n| self.marks.get(n)).cloned();
        self.marks = find_in_page(page, query);
        self.at_mark = current.and_then(|c| self.marks.iter().position(|m| *m == c));
    }

    /// Takes the marks out of the interactive page shown.
    pub(super) fn unmark(&mut self) {
        self.marks.clear();
        self.at_mark = None;
    }

    /// How much is marked in the interactive page shown.
    fn marked(&self) -> FindSummary {
        FindSummary {
            matches: self.marks.len(),
            current: self.at_mark,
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
        self.end_composition(window, cx);
        self.find_input.update(cx, |s, cx| {
            s.focus(window, cx);
            s.select_all(window, cx);
        });
        if !self.find_is_open() {
            let query = self.find_input.read(cx).value().to_string();
            self.find_text(&query, cx);
        }
        cx.notify();
    }

    /// Searches every square on the stage for `query`, and has the active one go to its first match
    /// from where the reader is. No other one scrolls. Opens find if it is closed.
    pub fn find_text(&mut self, query: &str, cx: &mut Context<Self>) {
        if self.tabs.stage_find().query() != Some(query) {
            // Those of another query are no match of this one, also where no square shows them now.
            self.ui.values_mut().for_each(TabUi::unmark);
        }
        self.tabs.apply_find(StageFindEvent::Open);
        self.tabs
            .apply_find(StageFindEvent::Query(query.to_owned()));
        if query.is_empty() {
            self.unmark(cx);
        } else {
            self.search_stage(cx);
            if let Some(id) = self.front() {
                self.go_to_match(id, Goes::FromHere, cx);
            }
        }
        cx.notify();
    }

    /// Goes to the next (`forward`) or previous match, in whatever square it is. The active one
    /// stays that, and the focus where it is.
    pub fn find_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some((tab, n)) = self.tabs.find_step(forward) {
            self.go_to_match(tab, Goes::To(n), cx);
        }
        cx.notify();
    }

    /// Closes find, and what it marked goes with its row, on every desk: this is the one way find
    /// closes. If its field had the focus, the active square has it with the next frame.
    pub fn close_find(&mut self, cx: &mut Context<Self>) {
        self.tabs.apply_find(StageFindEvent::Close);
        self.unmark(cx);
        cx.notify();
    }

    fn unmark(&mut self, cx: &mut Context<Self>) {
        for ui in self.ui.values_mut() {
            ui.unmark();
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
        ui.mark(page, &search.query);
        let summary = ui.marked();
        self.searched(search, Searched::Found(summary), cx);
    }

    /// A frame noted where the texts of the interactive page of tab `id` are, which find waited for to
    /// go to its first match from where the reader is.
    pub(super) fn find_from_here(&mut self, id: TabKey, cx: &mut Context<Self>) {
        self.go_to_match(id, Goes::FromHere, cx);
        cx.notify();
    }

    /// Goes to a match in the page of tab `id`: it is the current one, and comes into view.
    fn go_to_match(&mut self, id: TabKey, goes: Goes, cx: &mut Context<Self>) {
        let query = self.tabs.stage_find().query();
        let query = query.unwrap_or_default().to_owned();
        let changed = self.tabs.to_search().iter().any(|s| s.tab == id);
        let Some(ui) = self.ui.get_mut(&id) else {
            return;
        };
        let Some(revision) = ui.drawn else { return };
        let summary = if ui.shows_document() {
            ui.document.update(cx, |d, cx| {
                // Marked already, unless its page changed and is not drawn yet: then this is about
                // what the user still sees.
                d.mark_find(&query, STAGE_FIND, cx);
                match goes {
                    Goes::FromHere => d.find_from_here(cx),
                    Goes::To(n) => d.find_to(Some(n), cx),
                }
            })
        } else if let Some(page) = &ui.scrolls {
            let to = match goes {
                Goes::FromHere if changed || !page.knows_texts() => {
                    // The page changed and is not drawn yet, or find was closed until now: the next
                    // frame tells where the reader is.
                    page.go_from_here();
                    return;
                }
                Goes::FromHere => page.first_ahead(&ui.marks),
                Goes::To(n) => Some(n),
            };
            ui.at_mark = to.filter(|n| *n < ui.marks.len());
            if ui.at_mark.is_some() {
                page.go_to_current();
            }
            ui.marked()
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
    /// whatever desk its tab is.
    fn searched(&mut self, search: StageSearch, searched: Searched, cx: &mut Context<Self>) {
        if searched.is_current() {
            for (_, ui) in self.ui.iter_mut().filter(|(id, _)| **id != search.tab) {
                ui.at_mark = None;
                if ui.document.read(cx).flow().finder().current().is_some() {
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
                self.find_text(&q, cx);
            }
            InputEvent::PressEnter { shift, .. } => self.find_step(!shift, cx),
            // A press or Tab takes the focus by itself, and what is composed is searched for then.
            InputEvent::Blur => state.update(cx, |s, cx| s.unmark_text(window, cx)),
            _ => {}
        }
    }

    /// The find row, while find has one: above the stage, of the same height always. What was found is
    /// said before the field, so that this stays where it is while it is typed in; both give way in a
    /// narrow window, and the buttons do not.
    pub(super) fn render_find(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.find_has_row(window) {
            return None;
        }
        self.hint_find(window, cx);
        let colors = self.colors();
        let total = self.tabs.find_total();
        let hits = total.is_some_and(|total| total.hits > 0);
        let said = total.map(|total| {
            div()
                .flex()
                .flex_row()
                .justify_end()
                .child(
                    div()
                        .when(total.is_nothing(), |d| d.text_color(colors.error))
                        .child(total.found()),
                )
                .children(total.left_out().map(|pages| format!("\u{a0}· {pages}")))
        });
        // Where there is no hit to go to they are no stops of Tab.
        let step = |id, sign, label, forward| {
            let button = chrome_button(id, sign, label, colors).role(Role::Button);
            let go = cx.listener(move |this, _, _, cx| this.find_step(forward, cx));
            match hits {
                true => button.on_click(go).into_any_element(),
                false => button.tab_stop(false).opacity(0.35).into_any_element(),
            }
        };
        Some(
            div()
                .id("find-bar")
                .test_support()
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
                .child(
                    div()
                        .id("find-count")
                        .test_support()
                        .role(Role::Status)
                        .aria_label(self.tabs.find_label())
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(12.))
                        .children(said),
                )
                .child(
                    div()
                        .id("find-field")
                        .test_support()
                        .w(px(240.))
                        .min_w(px(60.))
                        .text_color(on_paper().text)
                        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                        .child(Input::new(&self.find_input)),
                )
                .child(step(
                    "find-previous",
                    "↑",
                    "Previous hit (Shift+Enter)",
                    false,
                ))
                .child(step("find-next", "↓", "Next hit (Enter)", true))
                .child(
                    chrome_button("find-close", "×", "Close find (Esc)", colors)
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
                .role(Role::Label)
                .aria_label(text.clone())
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
    /// how much find found there. For that the path gives way and nothing else does: where the room it has
    /// is not enough, it is as if find had nothing to say. The host never gets shorter for it.
    pub(super) fn hits_beside(
        &self,
        id: TabKey,
        tab: &BrowserTab,
        bar: &UrlBar,
        room: HeaderRoom,
        address: impl IntoIterator<Item = AnyElement>,
    ) -> AnyElement {
        // What went wrong stands where the path was, and keeps that room.
        let has_path = room.has(HeaderPart::Path) && !matches!(bar, UrlBar::Failed { .. });
        // All of the address but the path is as wide as this, which is not seen: its words, and what is
        // around them. By that it is seen what fits beside it.
        let words = tab.address().map(|address| {
            let security = address.security().label();
            div()
                .invisible()
                .h(px(0.))
                .whitespace_nowrap()
                .font_weight(FontWeight::BOLD)
                .pr(px(28. + HANDLE_PX))
                .when(!room.has(HeaderPart::History), |d| d.pl(px(28.)))
                .child(format!("{security}{}", address.host()))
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
