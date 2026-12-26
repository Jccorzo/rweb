//! What runs for a tab: what is done ahead of a navigation, its navigations, the tasks and timers of
//! its page, and the requests of pages and web views the window serves.

use std::future::Future;
use std::task::Poll;
use std::time::Duration;

use gpui_kit::component::input::InputEvent;
use gpui_kit::{ClipboardItem, Context, Task, Window};
use rweb_runtime::TabId;
use rweb_runtime::caps::{Answer, Ask, PromptId};
use rweb_runtime::tab::yield_now;
use rweb_view::behaviour;

use super::{BrowserWindow, TabUi};
use crate::ahead::MayGo;
use crate::embedder::ServiceRequest;
use crate::tab::{BrowserTab, Finished, Nav, Tasks};
use crate::tabs::{Followed, Launched};
use crate::web::TabKey;

/// How long the pointer rests on a link before the browser acts ahead on it.
const HOVER_REST: Duration = Duration::from_millis(80);
/// How long after a page loads its links in view are fetched ahead.
const IDLE_AFTER: Duration = Duration::from_millis(500);
/// How many links in view are fetched ahead at idle, one after the other.
const IDLE_LINKS: usize = 4;

impl BrowserWindow {
    // --- Ahead of a navigation ---------------------------------------------------------------

    /// The user may go to `to` next: whatever sees that calls this, and [`Tabs::may_go_with`]
    /// decides what is done about it. The returned task is what it started (dropping it
    /// abandons that), and devtools redraw when it ends. `None` when nothing was started.
    pub(super) fn may_go(&mut self, to: MayGo<'_>, cx: &mut Context<Self>) -> Option<Task<()>> {
        let ahead = self.tabs.may_go_with(to, &self.services.registry).ok()?;
        Some(cx.spawn(async move |this, cx| {
            ahead.done().await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }))
    }

    /// The pointer came to rest on link `href` of tab `id`'s page (or left the links): after
    /// [`HOVER_REST`] still there, the user may follow it.
    pub(super) fn link_hovered(&mut self, id: u64, href: Option<String>, cx: &mut Context<Self>) {
        let tab = self.tabs.tab(id);
        if tab.is_some_and(|tab| tab.conversation().is_some()) {
            // Nothing is done ahead for one of an answer. The next frame says where it leads.
            return cx.notify();
        }
        let Some(work) = self.work_of(id) else {
            return;
        };
        work.hover = href.map(|href| {
            let target = href.clone();
            let wait = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(HOVER_REST).await;
                // Once started, it runs to its end whatever the pointer does.
                let link = |w: &mut Self, cx: &mut Context<Self>| {
                    let href = &href;
                    w.may_go(MayGo::Link { tab: id, href }, cx)
                };
                if let Ok(Some(ahead)) = this.update(cx, link) {
                    ahead.detach();
                }
            });
            (target, wait)
        });
    }

    /// The pointer came over link `href` of tab `id`'s interactive page, or left it. Each of
    /// the page's links says so by itself, so one the pointer left may say it after the next
    /// one: only the link the pointer rests on ends its wait.
    pub(super) fn page_link_hovered(
        &mut self,
        id: u64,
        href: &str,
        over: bool,
        cx: &mut Context<Self>,
    ) {
        if over {
            self.link_hovered(id, Some(href.to_owned()), cx);
        } else if self
            .work
            .get(&id)
            .and_then(|work| work.hover.as_ref())
            .is_some_and(|(at, _)| at == href)
        {
            self.link_hovered(id, None, cx);
        }
    }

    /// Tab `id`'s navigation ended: once it shows a page, after [`IDLE_AFTER`] the first
    /// [`IDLE_LINKS`] links in view are fetched ahead, one after the other.
    pub(super) fn schedule_idle(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(work) = self.work_of(id) else {
            return;
        };
        work.idle = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(IDLE_AFTER).await;
            let links = this
                .update(cx, |w, cx| {
                    let tab = w.tabs.tab(id)?;
                    if tab.is_hidden() || !tab.is_settled() {
                        return None;
                    }
                    let ui = w.ui.get(&id)?;
                    Some(match ui.links.first(IDLE_LINKS) {
                        Some(links) => links,
                        None => ui.document.read(cx).visible_links(IDLE_LINKS),
                    })
                })
                .ok()
                .flatten()
                .unwrap_or_default();
            for href in links {
                let view = |w: &mut Self, cx: &mut Context<Self>| {
                    let href = &href;
                    w.may_go(MayGo::InView { tab: id, href }, cx)
                };
                let Ok(Some(ahead)) = this.update(cx, view) else {
                    continue;
                };
                ahead.await;
            }
        }));
    }

    // --- Navigation ------------------------------------------------------------------------

    /// Opens the address `text` in the active tab. One that is refused is in the URL bar then, with why,
    /// for the user to go on from.
    pub fn submit(&mut self, text: &str, cx: &mut Context<Self>) {
        let id = self.active_id();
        self.navigate_with(id, cx, |tab| tab.submit(text));
        self.refocus |= self.tabs.active().typing().is_text();
    }

    /// Goes back in the active tab.
    pub fn back(&mut self, cx: &mut Context<Self>) {
        self.navigate_with(self.active_id(), cx, BrowserTab::back);
    }

    /// Goes forward in the active tab.
    pub fn forward(&mut self, cx: &mut Context<Self>) {
        self.navigate_with(self.active_id(), cx, BrowserTab::forward);
    }

    /// Reloads (or retries) the active tab. In a conversation the last question is asked again, where a
    /// reload does that ([`Tabs::can_reload`](crate::tabs::Tabs::can_reload)).
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.reload_in(self.active_id(), cx);
    }

    /// The same in tab `id`.
    pub(super) fn reload_in(&mut self, id: TabKey, cx: &mut Context<Self>) {
        match self.tabs.tab(id).and_then(BrowserTab::conversation) {
            Some(_) if self.tabs.can_reload(id) => self.ask_again(id, cx),
            Some(_) => {}
            None => self.navigate_with(id, cx, BrowserTab::reload),
        }
    }

    /// Stops the active tab's load, or the answer under way in it.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.stop_in(self.active_id(), cx);
    }

    pub(super) fn stop_in(&mut self, id: TabKey, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.tab_mut(id) {
            tab.stop();
        }
        if let Some(work) = self.work.get_mut(&id) {
            work.nav = None;
            work.answer = None;
        }
        // What loads it or asks again comes to the place of what stopped it.
        self.presses.done();
        cx.notify();
    }

    /// Has tab `id` go somewhere: `f` says where, if anywhere.
    pub(super) fn navigate_with(
        &mut self,
        id: TabKey,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut BrowserTab) -> Option<Nav>,
    ) {
        self.before_leaving(id, cx);
        // What was not loaded yet is not loaded again.
        let waits = self.tabs.tab(id).is_some_and(BrowserTab::waits);
        let was_at = self.place_of(id).filter(|_| !waits);
        if let Some(nav) = self.tabs.tab_mut(id).and_then(f) {
            self.site_icon_after_navigation(id, was_at);
            self.run_nav(id, nav, cx);
        }
        cx.notify();
    }

    /// Follows a link of the active tab's page (what clicking it does).
    pub fn click_link(&mut self, href: &str, cx: &mut Context<Self>) {
        let id = self.active_id();
        self.follow_link(id, href, cx);
    }

    /// Clicks the element with id `element` of the active tab's interactive page: a link is
    /// followed, anything else is the page's.
    pub fn click_active_page(&mut self, element: &str, cx: &mut Context<Self>) {
        let id = self.active_id();
        if let Some(href) = self.tabs.active().link(element) {
            self.follow_link(id, &href, cx);
            return;
        }
        let clicked = self.tabs.active_mut().click(element);
        self.after_page_click(id, clicked, cx);
    }

    pub(super) fn follow_link(&mut self, id: u64, href: &str, cx: &mut Context<Self>) {
        self.follow(id, href, false, cx);
    }

    /// Follows link `href` of what tab `id` shows: every link of the window, however the user followed it.
    /// `split`: they want it beside. Where it opens is [`Tabs::follow`](crate::tabs::Tabs::follow)'s to
    /// say; when it opens nowhere, the notice line of its square says why.
    pub(super) fn follow(&mut self, id: TabKey, href: &str, split: bool, cx: &mut Context<Self>) {
        // While what it leaves is still there; and if it stays, nothing is lost by it.
        self.before_leaving(id, cx);
        let before = self.before();
        match self.tabs.follow(id, href, split, &self.services.registry) {
            Ok(Followed::Here(nav)) => self.run_nav(id, nav, cx),
            Ok(Followed::Moved(moved)) => {
                let opens = Vec::new();
                // It loads by the last of the moves' effects.
                let _ = self.opened(Ok(Launched { moved, opens }), before, cx);
            }
            Err(why) => {
                if let Some(tab) = self.tabs.tab_mut(id) {
                    tab.set_notice(why);
                }
            }
        }
        cx.notify();
    }

    /// Tab `id` is about to leave what it shows, or to be closed: its history keeps where the page is
    /// scrolled to. Nothing leads back to a conversation.
    pub(super) fn before_leaving(&mut self, id: TabKey, cx: &Context<Self>) {
        let frame = self.interactive_page(id);
        let Some(ui) = self.ui.get(&id) else { return };
        if let Some((_, page)) = ui.shown {
            let at = ui.left_at(frame.as_ref(), cx);
            if let Some(tab) = self.tabs.tab_mut(id) {
                tab.note_scroll(page, at);
            }
        }
    }

    /// Tells the servers of pages they drove that those pages went (best effort: nothing
    /// waits for it, and a window that closes sends none).
    pub(super) fn send_departures(&self, cx: &mut Context<Self>) {
        for leave in self.tabs.runtime().take_departures() {
            cx.spawn(async move |_, _| leave.await).detach();
        }
    }

    pub(super) fn run_nav(&mut self, id: u64, mut nav: Nav, cx: &mut Context<Self>) {
        self.send_departures(cx);
        self.tabs.note_search(id, &self.services.registry);
        let generation = nav.generation;
        let mut future = std::mem::replace(&mut nav.future, Box::pin(async { Ok(()) }));
        let task = cx.spawn(async move |this, cx| {
            loop {
                let mut changed = Box::pin(nav.changed());
                let done = std::future::poll_fn(|cx| {
                    if let Poll::Ready(r) = future.as_mut().poll(cx) {
                        return Poll::Ready(Some(r));
                    }
                    match changed.as_mut().poll(cx) {
                        Poll::Ready(()) => Poll::Ready(None),
                        Poll::Pending => Poll::Pending,
                    }
                })
                .await;
                let finished = done.is_some();
                let gone = this
                    .update(cx, |w, cx| match done {
                        Some(result) => w.nav_done(id, generation, result, cx),
                        None => {
                            w.check_smoke(cx);
                            cx.notify();
                        }
                    })
                    .is_err();
                if gone || finished {
                    return;
                }
                // The window draws what changed before the load goes on.
                yield_now().await;
            }
        });
        if let Some(work) = self.work_of(id) {
            work.nav = Some(task);
            work.idle = None;
            work.hover = None;
            work.answer = None;
        }
    }

    fn nav_done(
        &mut self,
        id: u64,
        generation: u64,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.tabs.tab_mut(id) {
            match tab.finished(generation, result) {
                Finished::Continue(next) => self.run_nav(id, next, cx),
                Finished::Taken => {
                    self.schedule_idle(id, cx);
                    self.await_changes(id, cx);
                }
                Finished::Overtaken => {}
            }
            // It may have led to results, or from them to somewhere else.
            self.tabs.note_search(id, &self.services.registry);
        }
        self.check_smoke(cx);
        cx.notify();
    }

    // --- Page events and tasks ---------------------------------------------------------------

    /// Clicks node `node` of the page of tab `id` (what a click in the page area does).
    pub fn click_page(&mut self, id: u64, node: rweb_view::NodeId, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.tab_mut(id) else {
            return;
        };
        let clicked = tab.click_node(node);
        self.page_used(id);
        self.after_page_click(id, clicked, cx);
    }

    /// What the user did with a control of the page of tab `id` (an edit, the focus, a
    /// choice): carried out by the tab, the one path every input of the page area takes
    /// ([`BrowserTab::act`]).
    pub fn act_page(&mut self, id: u64, action: rweb_view::Action, cx: &mut Context<Self>) {
        // The browser gives the focus too, to a page that comes.
        let is_used = !matches!(
            action,
            rweb_view::Action::Focus(_) | rweb_view::Action::Blur
        );
        let Some(tab) = self.tabs.tab_mut(id) else {
            return;
        };
        let acted = tab.act(action);
        if is_used {
            self.page_used(id);
        }
        self.after_page_click(id, acted, cx);
    }

    /// The user did something in the interactive page of tab `id`: what comes of it does not have it go
    /// elsewhere.
    fn page_used(&self, id: TabKey) {
        if let Some(page) = self.ui.get(&id).and_then(|ui| ui.scrolls.as_ref()) {
            page.stay();
        }
    }

    /// An event of the text field of node `node` of tab `id`'s page, which holds `text`. A
    /// change is an edit; Enter in a single-line field submits; the focus moves with the
    /// field's. An edit the page refuses is taken back out of the field.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn page_input(
        &mut self,
        id: u64,
        node: rweb_view::NodeId,
        single_line: bool,
        ev: &InputEvent,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use rweb_view::Action;
        let composes = |ui: &TabUi| ui.inputs.is_composing(window, cx);
        if single_line
            && matches!(ev, InputEvent::PressEnter { .. })
            && self.ui.get(&id).is_some_and(composes)
        {
            // It says that what an input method composes is as it is to be. The page gets that as an edit.
            self.end_composition(window, cx);
            return;
        }
        let action = match ev {
            InputEvent::Change => Action::Edit { node, text },
            // The page bound it: `page_key` has it.
            InputEvent::PressEnter { secondary, shift }
                if self.tabs.tab_mut(id).is_some_and(|tab| {
                    let enter = behaviour::Keystroke {
                        key: "enter",
                        secondary: *secondary,
                        shift: *shift,
                        other: false,
                    };
                    tab.shortcut(&enter).is_some()
                }) =>
            {
                return;
            }
            InputEvent::PressEnter { .. } if single_line => Action::Enter(node),
            InputEvent::PressEnter { .. } => return,
            InputEvent::Focus => Action::Focus(node),
            // A blur reported after another field took the focus is not this one's.
            InputEvent::Blur => match self.tabs.tab(id).and_then(BrowserTab::control_focus) {
                Some(n) if n == node => Action::Blur,
                _ => return,
            },
        };
        let edit = matches!(action, Action::Edit { .. });
        let Some(tab) = self.tabs.tab_mut(id) else {
            return;
        };
        // Typing is the focus's: a field that kept the keyboard while the page's controls lost
        // the focus (the input was disabled for a while) takes it again first.
        if edit && tab.control_focus() != Some(node) {
            let focused = tab.act(Action::Focus(node));
            self.after_page_click(id, focused, cx);
        }
        let Some(tab) = self.tabs.tab_mut(id) else {
            return;
        };
        let acted = tab.act(action);
        if edit && let Some(ui) = self.ui.get(&id) {
            if acted.is_err() {
                let shown = tab.control_text(node).unwrap_or_default();
                ui.inputs.revert(node, &shown, window, cx);
            }
            if let Some(page) = &ui.scrolls {
                page.typed();
            }
        }
        self.after_page_click(id, acted, cx);
    }

    fn after_page_click(
        &mut self,
        id: u64,
        clicked: Result<Tasks, rweb_runtime::Diagnostic>,
        cx: &mut Context<Self>,
    ) {
        if let Ok(tasks) = clicked {
            self.run_tasks(id, tasks, cx);
        }
        let tab = self.tabs.tab_mut(id);
        let nav = tab.and_then(BrowserTab::take_page_navigation);
        if let Some(nav) = nav {
            self.before_leaving(id, cx);
            self.run_nav(id, nav, cx);
        }
        self.await_due(id, cx);
        cx.notify();
    }

    /// Has what waits for its time in the page of tab `id` done once it is due: a report after its
    /// quiet time, a timer of the page. Called after everything that can change when that is: what
    /// the user does, what the page draws and asks for, and whether the tab is on screen. The tab
    /// alone knows what is due.
    pub(super) fn await_due(&mut self, id: u64, cx: &mut Context<Self>) {
        let left = self.tabs.tab(id).and_then(BrowserTab::next_due);
        let Some(work) = self.work_of(id) else {
            return;
        };
        work.report = left.map(|left| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(left).await;
                let _ = this.update(cx, |w, cx| {
                    if let Some(tasks) = w.tabs.tab(id).and_then(BrowserTab::due) {
                        w.run_tasks(id, tasks, cx);
                    }
                    w.await_due(id, cx);
                });
            })
        });
    }

    /// Has the page of tab `id` heard when it draws by itself, while it watches something on its
    /// server. Called after everything that can change whether it does: a page that was loaded, and
    /// tasks of it that ended. Once it drew, its tasks run, and it is heard again after them.
    fn await_changes(&mut self, id: u64, cx: &mut Context<Self>) {
        let changes = self.tabs.tab(id).and_then(BrowserTab::changes);
        let Some(work) = self.work_of(id) else {
            return;
        };
        let Some((page, future)) = changes.and_then(|c| Some((c.tab?, c.future))) else {
            work.changes = None;
            return;
        };
        if matches!(&work.changes, Some((heard, _)) if *heard == page) {
            return;
        }
        let wait = cx.spawn(async move |this, cx| {
            let result = future.await;
            let _ = this.update(cx, |w, cx| {
                if let Some(work) = w.work.get_mut(&id) {
                    work.changes = None;
                }
                match (result, w.tabs.tab(id)) {
                    (Ok(_), Some(tab)) => {
                        let tasks = tab.tasks();
                        w.run_tasks(id, tasks, cx);
                    }
                    (result, _) => w.tasks_done(id, Some(page), result, cx),
                }
                cx.notify();
            });
        });
        work.changes = Some((page, wait));
    }

    pub(super) fn run_tasks(&mut self, id: u64, tasks: Tasks, cx: &mut Context<Self>) {
        let Tasks { tab, mut future } = tasks;
        // The page's guest, watched while its tasks run: what it draws before they end (each
        // batch of an answer from the page's server, say) is painted as it comes.
        let page = self.tabs.tab(id).and_then(BrowserTab::guest_page);
        cx.spawn(async move |this, cx| {
            let mut seen = page.as_ref().map(|p| p.revision());
            let result = loop {
                let step = std::future::poll_fn(|cx| {
                    if let Poll::Ready(r) = future.as_mut().poll(cx) {
                        return Poll::Ready(Some(r));
                    }
                    let now = page.as_ref().map(|p| p.revision());
                    if now != seen {
                        seen = now;
                        return Poll::Ready(None);
                    }
                    Poll::Pending
                })
                .await;
                match step {
                    Some(result) => break result,
                    None => {
                        let shown = this.update(cx, |w, cx| {
                            w.await_due(id, cx);
                            cx.notify();
                        });
                        if shown.is_err() {
                            return;
                        }
                        // The window draws it, and hears the user, before the work goes on.
                        yield_now().await;
                    }
                }
            };
            // A page left while its server's answer was on its way goes only now.
            drop((page, future));
            let _ = this.update(cx, |w, cx| {
                w.tasks_done(id, tab, result, cx);
                w.send_departures(cx);
            });
        })
        .detach();
    }

    fn tasks_done(
        &mut self,
        id: u64,
        runtime_tab: Option<TabId>,
        result: Result<Vec<rweb_runtime::Diagnostic>, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.tab_mut(id) else {
            return;
        };
        let nav = tab.tasks_done(runtime_tab, result);
        if let Some(nav) = nav {
            self.before_leaving(id, cx);
            self.run_nav(id, nav, cx);
        }
        self.await_due(id, cx);
        self.await_changes(id, cx);
        self.check_smoke_click(cx);
        cx.notify();
    }

    // --- The embedder's requests -------------------------------------------------------------

    pub(super) fn serve_requests(&mut self, cx: &mut Context<Self>) {
        for request in self.embedder.take_requests() {
            match request {
                ServiceRequest::ClipboardRead(tx) => {
                    let text = cx
                        .read_from_clipboard()
                        .and_then(|c| c.text())
                        .ok_or_else(|| "the clipboard has no text".to_owned());
                    let _ = tx.send(text);
                }
                ServiceRequest::ClipboardWrite(text) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                ServiceRequest::PickFile(tx) => {
                    let pick = self.picker.pick(cx);
                    cx.spawn(async move |_, _| {
                        let _ = tx.send(pick.await);
                    })
                    .detach();
                }
                ServiceRequest::OpenExternally(url) => cx.open_url(&url),
            }
        }
        let navs = self.tabs.serve_web();
        self.tabs
            .note_searches_in_web_views(&self.services.registry);
        for (id, nav) in navs {
            self.run_nav(id, nav, cx);
        }
        // Prompts changed, or a request was queued: draw again.
        cx.notify();
    }

    /// Answers the permission prompt the active tab shows.
    pub fn answer_prompt(&mut self, answer: Answer, cx: &mut Context<Self>) {
        self.answer_prompt_of(self.active_id(), answer, cx);
    }

    /// Answers the permission prompt tab `id` shows.
    pub fn answer_prompt_of(&mut self, id: TabKey, answer: Answer, cx: &mut Context<Self>) {
        if let Some(prompt) = self.tabs.tab(id).and_then(BrowserTab::prompt) {
            self.answer(prompt.id, answer, cx);
        }
    }

    /// Answers the permission prompt `prompt`, the one an answer was given to, and says whether that
    /// did anything. It does nothing when the prompt went meanwhile (its page was left, or it was
    /// answered already), whatever is asked for in its place.
    pub(super) fn answer(
        &mut self,
        prompt: PromptId,
        answer: Answer,
        cx: &mut Context<Self>,
    ) -> bool {
        cx.notify();
        self.tabs.runtime().answer_prompt(prompt, answer)
    }

    /// Revokes the active tab's granted permission pill `index`.
    pub fn revoke_pill(&mut self, index: usize, cx: &mut Context<Self>) {
        self.revoke_pill_of(self.active_id(), index, cx);
    }

    /// Revokes tab `id`'s granted permission pill `index`.
    pub fn revoke_pill_of(&mut self, id: TabKey, index: usize, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.tab(id)
            && let Some((ask, _)) = tab.grants().get(index)
        {
            tab.revoke(ask);
        }
        cx.notify();
    }

    /// Revokes `ask` for the pages of `origin`, whatever else they were granted meanwhile and whatever
    /// page is there now.
    pub(super) fn revoke(&mut self, origin: &str, ask: &Ask, cx: &mut Context<Self>) {
        // `false`: it was gone already; nothing to do.
        let _ = self.tabs.runtime().revoke_grant(origin, ask);
        cx.notify();
    }
}
