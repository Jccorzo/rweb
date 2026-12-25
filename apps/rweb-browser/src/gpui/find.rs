//! Find in the window: one row with one field, whose query is searched for in every square on the
//! stage. What was found is the tabs' to know ([`crate::find::StageFind`]); here are the row, and
//! what is searched and marked in the pages.
//!
//! A square is searched once its page is drawn, whenever what it shows may have changed
//! ([`BrowserWindow::search_stage`]), so whatever comes on the stage is searched while find is open.
//! Only the user closes it. All that is found is marked, and what scrolls is one square at a time:
//! the active one to its first match while the user types, and the one a step goes to. In that
//! square is the current match, the only one there is ([`BrowserWindow::searched`]).

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, SharedString, TestSupportExt as _, Window, div, px, rgba,
};
use rweb_flow::flow::FindSummary;
use rweb_flow::gpui::DocumentFlow;

use super::BrowserWindow;
use super::theme::{FIND_PX, INK, chrome_button};
use crate::find::{STAGE_FIND, StageFindEvent, StageSearch, find_in_page, hits};
use crate::web::TabKey;

impl BrowserWindow {
    /// Whether find is open.
    pub(super) fn find_is_open(&self) -> bool {
        self.tabs.stage_find().query().is_some()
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
        self.tabs.apply_find(StageFindEvent::Open);
        self.tabs
            .apply_find(StageFindEvent::Query(query.to_owned()));
        if query.is_empty() {
            self.unmark(cx);
        } else {
            self.search_stage(cx);
            if let Some(id) = self.front() {
                self.go_to_match(id, DocumentFlow::find_from_here, cx);
            }
        }
        cx.notify();
    }

    /// Goes to the next (`forward`) or previous match, in whatever square it is. The active one
    /// stays that, and the focus where it is.
    pub fn find_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some((tab, n)) = self.tabs.find_step(forward) {
            self.go_to_match(tab, |d, cx| d.find_to(Some(n), cx), cx);
        }
        cx.notify();
    }

    /// Closes find, and what it marked goes with its row, on every desk: this is the one way find
    /// closes. If its field had the focus, the active square has it with the next frame
    /// ([`BrowserWindow::settle_focus`]).
    pub fn close_find(&mut self, cx: &mut Context<Self>) {
        self.tabs.apply_find(StageFindEvent::Close);
        self.unmark(cx);
        cx.notify();
    }

    fn unmark(&self, cx: &mut Context<Self>) {
        for ui in self.ui.values() {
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
            let summary = if ui.shows_document() {
                let mark = |d: &mut DocumentFlow, cx: &mut Context<DocumentFlow>| {
                    d.mark_find(&search.query, STAGE_FIND, cx)
                };
                Some(ui.document.update(cx, mark))
            } else {
                // An HTML page, a scene and an empty tab have nothing to search.
                let page = self.interactive_page(search.tab);
                page.map(|page| FindSummary {
                    matches: find_in_page(&page, &search.query).len(),
                    current: None,
                })
            };
            self.searched(search, summary, cx);
        }
    }

    /// Has the document of tab `id` go to one of its matches, as `go` does.
    fn go_to_match(
        &mut self,
        id: TabKey,
        go: impl FnOnce(&mut DocumentFlow, &mut Context<DocumentFlow>) -> FindSummary,
        cx: &mut Context<Self>,
    ) {
        let query = self.tabs.stage_find().query();
        let query = query.unwrap_or_default().to_owned();
        let Some(ui) = self.ui.get(&id).filter(|ui| ui.shows_document()) else {
            return;
        };
        let Some(revision) = ui.drawn else { return };
        let summary = ui.document.update(cx, |d, cx| {
            // Marked already, unless its page changed and is not drawn yet: then this is about what
            // the user still sees.
            d.mark_find(&query, STAGE_FIND, cx);
            go(d, cx)
        });
        let search = StageSearch {
            tab: id,
            query,
            revision,
        };
        self.searched(search, Some(summary), cx);
    }

    /// The document of tab `id` says that what is found in it is something else, or which match is the
    /// current one: it grew, or the user went to a match with a key of the document's own.
    pub(super) fn document_searched(&mut self, id: TabKey, cx: &mut Context<Self>) {
        let query = self.tabs.stage_find().query();
        let (Some(query), Some(ui)) = (query, self.ui.get(&id)) else {
            return;
        };
        let flow = ui.document.read(cx).flow();
        let summary = Some(flow.find_summary());
        if flow.finder().query() != Some((query, STAGE_FIND)) || self.tabs.found_in(id) == summary {
            return;
        }
        let Some(revision) = ui.drawn else { return };
        let search = StageSearch {
            tab: id,
            query: query.to_owned(),
            revision,
        };
        self.searched(search, summary, cx);
        cx.notify();
    }

    /// `summary` came of `search`. Everything found in a square goes through here, for of all matches
    /// one at most is the current one: when it is in this square, no other page has one any more, on
    /// whatever desk its tab is.
    fn searched(
        &mut self,
        search: StageSearch,
        summary: Option<FindSummary>,
        cx: &mut Context<Self>,
    ) {
        if summary.is_some_and(|s| s.current.is_some()) {
            for (_, ui) in self.ui.iter().filter(|(id, _)| **id != search.tab) {
                if ui.document.read(cx).flow().finder().current().is_some() {
                    ui.document.update(cx, |d, cx| d.find_to(None, cx));
                }
            }
        }
        self.tabs
            .apply_find(StageFindEvent::Summary { search, summary });
    }

    /// An event of the find field.
    pub(super) fn on_find_event(
        &mut self,
        state: &Entity<InputState>,
        ev: &InputEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            InputEvent::Change => {
                let q = state.read(cx).value().to_string();
                self.find_text(&q, cx);
            }
            InputEvent::PressEnter { shift, .. } => self.find_step(!shift, cx),
            _ => {}
        }
    }

    /// The find row, while find is open: between the bar and the stage, of the same height always.
    pub(super) fn render_find(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.find_is_open() {
            return None;
        }
        let colors = self.colors();
        let label = SharedString::from(self.tabs.find_label());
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
                        .w(px(240.))
                        // A field is dark on paper in both looks.
                        .text_color(rgba(INK))
                        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                        .child(Input::new(&self.find_input)),
                )
                .child(
                    div()
                        .id("find-count")
                        .test_support()
                        .aria_label(label.clone())
                        .text_size(px(12.))
                        .child(label),
                )
                .child(
                    chrome_button("find-previous", "↑", "Previous match", colors)
                        .on_click(cx.listener(|this, _, _, cx| this.find_step(false, cx))),
                )
                .child(
                    chrome_button("find-next", "↓", "Next match", colors)
                        .on_click(cx.listener(|this, _, _, cx| this.find_step(true, cx))),
                )
                .child(
                    chrome_button("find-close", "×", "Close find", colors)
                        .on_click(cx.listener(|this, _, _, cx| this.close_find(cx))),
                )
                .into_any_element(),
        )
    }

    /// How much was found in the square of tab `id`: nothing while it was not searched for anything,
    /// or cannot be.
    pub(super) fn render_hits(&self, id: TabKey) -> Option<AnyElement> {
        let found = self.tabs.found_in(id)?;
        let text = SharedString::from(hits(found.matches));
        Some(
            div()
                .id("hits")
                .test_support()
                .aria_label(text.clone())
                .flex_none()
                .text_size(px(12.))
                .text_color(self.colors().faint)
                .child(text)
                .into_any_element(),
        )
    }
}
