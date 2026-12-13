//! A browser tab: the runtime tab that shows its page, the history the user goes back and
//! forward in, and how the load stands.
//!
//! # One runtime tab per origin
//!
//! The runtime runs pages in tabs bound to one origin each (their code, cache, grants and GPU
//! account belong to that origin). A browser tab holds one at a time in its [`Slot`]: a
//! navigation to the same origin goes through it (keeping back and forward pages and their
//! state); a navigation to another origin closes it, which releases its pages, grants,
//! prompts and GPU memory, and opens a new one. The browser's [`History`] spans the origins.
//!
//! # The navigation generation
//!
//! Each navigation the browser starts ([`BrowserTab::submit`], a link, a page's `Navigator`,
//! back, forward, reload) bumps the tab's generation and returns a [`Nav`] for the window to
//! run. When it resolves, the window calls [`BrowserTab::finished`] with the generation it
//! carried: a navigation that was overtaken changes nothing, however late its response comes.
//! (The runtime guards its own events the same way with its navigation ids; this guard covers
//! what the browser does on completion: the history entry's page, the notices.)
//!
//! # One load state
//!
//! How the load stands ([`LoadState`]) is computed by [`BrowserTab::load_state`] from the
//! slot and the runtime tab's own state, every time it is read; the URL bar
//! ([`crate::urlbar::UrlBar::of`]) and the window's page area read it, so neither keeps a
//! copy that could drift.
//!
//! # Crashes
//!
//! Rendering, clicking and running a page's tasks are guarded: a panic in the runtime or in
//! page code (which the runtime should turn into errors, but a bug is a bug) closes that
//! runtime tab and leaves the slot [`Slot::Crashed`] with the reason, shown as an error page.
//! The window and the other tabs carry on; reload opens a fresh runtime tab.

use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};

use rweb_flow::fenwick::ScrollAnchor;
use rweb_runtime::caps::{Ask, GrantScope, Prompt};
use rweb_runtime::nav::NavTarget;
use rweb_runtime::tab::{Notice, PageOutput, TabError, TabState, View};
use rweb_runtime::transport::LocalFuture;
use rweb_runtime::tree::{TreeElement, TreeTab};
use rweb_runtime::{Diagnostic, PageId, Runtime, TabId};

use crate::address::Address;
use crate::history::History;
use crate::page::{self, PageNode};
use crate::urlbar::{Progress, Typing, TypingEvent, UrlBar};

/// The most diagnostics a tab keeps for devtools (the oldest go first).
pub const MAX_DIAGNOSTICS: usize = 64;

/// What holds the browser tab's page.
pub enum Slot {
    /// Nothing opened yet (a new tab), or the tab was closed.
    Empty,
    /// The runtime tab of the current entry's origin.
    Open(TreeTab),
    /// The runtime tab panicked and was closed; why.
    Crashed {
        /// The panic's message.
        reason: String,
    },
}

/// How the tab's load stands. Computed by [`BrowserTab::load_state`]; never stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadState {
    /// Nothing loaded.
    Blank,
    /// A page is loading (the last good page, if any, shows meanwhile).
    Loading {
        /// Where.
        address: Address,
        /// How far it came.
        progress: Progress,
    },
    /// The page shows.
    Ready {
        /// Where.
        address: Address,
    },
    /// The load, a render or an update failed.
    Failed {
        /// Where.
        address: Address,
        /// Why.
        error: TabError,
        /// Whether the last good page still shows (with a banner) rather than an error page.
        last_good: bool,
    },
    /// The page crashed its runtime tab.
    Crashed {
        /// Where.
        address: Address,
        /// Why.
        reason: String,
    },
}

impl LoadState {
    /// A short name for the state, for logs and the smoke line.
    pub fn label(&self) -> String {
        match self {
            Self::Blank => "blank".into(),
            Self::Loading { progress, .. } => format!("loading: {}", progress.label()),
            Self::Ready { .. } => "ready".into(),
            Self::Failed { error, .. } => format!("failed: {error}"),
            Self::Crashed { reason, .. } => format!("crashed: {reason}"),
        }
    }
}

/// What the page area shows, translated from the runtime's view.
#[derive(Debug)]
pub enum PageView {
    /// Nothing.
    Blank,
    /// A page, possibly the last good one with a banner saying what failed since.
    Page {
        /// The page.
        page: PageId,
        /// What it built: a document, a scene, or an element tree as [`PageNode`]s.
        output: PageOutput<PageNode>,
        /// What failed since it rendered, if anything.
        banner: Option<TabError>,
    },
    /// An error page: the load or render failed and there is no good page to fall back on.
    Error(TabError),
    /// The tab crashed: why.
    Crashed(String),
}

/// A navigation for the window to run: drive [`Nav::future`] to its end, then call
/// [`BrowserTab::finished`] with [`Nav::generation`] and the output. Dropping it cancels it.
pub struct Nav {
    /// The generation it belongs to.
    pub generation: u64,
    /// The runtime's work: the load, or back and forward; `Err` if it panicked.
    pub future: LocalFuture<Result<(), String>>,
    handle: Option<rweb_runtime::TabHandle<rweb_runtime::tree::TreeBackend>>,
}

impl std::fmt::Debug for Nav {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Nav")
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl Nav {
    /// Resolves when the runtime tab's state next changes (fetching → compiling → …): the
    /// window redraws the progress then. Never resolves for a navigation with no runtime tab.
    pub fn changed(&self) -> impl Future<Output = ()> + use<> {
        let handle = self.handle.clone();
        let now = handle.as_ref().map(|h| h.state_name());
        async move {
            match (handle, now) {
                (Some(h), Some(now)) => h.wait_until(move |s| s.name() != now).await,
                _ => std::future::pending().await,
            }
        }
    }
}

/// How a navigation moves the history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum How {
    Push,
    Traverse(isize),
    Reload,
}

/// A browser tab. See the module documentation.
pub struct BrowserTab {
    runtime: Rc<Runtime>,
    slot: Slot,
    history: History,
    generation: u64,
    typing: Typing,
    view: Option<View<TreeElement>>,
    scroll_restore: Option<ScrollAnchor>,
    notice: Option<String>,
    diagnostics: Vec<Diagnostic>,
}

impl std::fmt::Debug for BrowserTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserTab")
            .field("generation", &self.generation)
            .field("load", &self.load_state())
            .finish_non_exhaustive()
    }
}

impl BrowserTab {
    /// An empty tab on `runtime`.
    pub fn new(runtime: Rc<Runtime>) -> Self {
        Self {
            runtime,
            slot: Slot::Empty,
            history: History::new(),
            generation: 0,
            typing: Typing::Off,
            view: None,
            scroll_restore: None,
            notice: None,
            diagnostics: Vec::new(),
        }
    }

    /// The runtime.
    pub fn runtime(&self) -> &Rc<Runtime> {
        &self.runtime
    }

    /// What holds the page.
    pub fn slot(&self) -> &Slot {
        &self.slot
    }

    /// The runtime tab, while one is open.
    pub fn runtime_tab(&self) -> Option<&TreeTab> {
        match &self.slot {
            Slot::Open(t) => Some(t),
            _ => None,
        }
    }

    /// The history.
    pub fn history(&self) -> &History {
        &self.history
    }

    /// The generation of the latest navigation.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The current entry's address.
    pub fn address(&self) -> Option<&Address> {
        self.history.current().map(|e| &e.address)
    }

    /// The page's title for the tab strip: the host and path.
    pub fn title(&self) -> String {
        match self.address() {
            Some(a) => format!("{}{}", a.host(), a.path),
            None => "New tab".into(),
        }
    }

    /// How the load stands: the one definition every reader uses. See the module
    /// documentation.
    pub fn load_state(&self) -> LoadState {
        let Some(address) = self.address().cloned() else {
            return LoadState::Blank;
        };
        let t = match &self.slot {
            Slot::Empty => return LoadState::Blank,
            Slot::Crashed { reason } => {
                return LoadState::Crashed {
                    address,
                    reason: reason.clone(),
                };
            }
            Slot::Open(t) => t,
        };
        let tab = t.handle().borrow();
        match tab.state() {
            TabState::Idle | TabState::Closed => LoadState::Blank,
            TabState::Fetching { .. } => LoadState::Loading {
                address,
                progress: Progress::Fetching,
            },
            TabState::Compiling { .. } => LoadState::Loading {
                address,
                progress: Progress::Code,
            },
            TabState::AwaitingProps { .. } => LoadState::Loading {
                address,
                progress: Progress::Props,
            },
            TabState::Ready { .. } | TabState::Rendering { .. } | TabState::Upgrading { .. } => {
                LoadState::Ready { address }
            }
            TabState::Failed { error, last_good } => LoadState::Failed {
                address,
                error: error.clone(),
                last_good: last_good.is_some(),
            },
        }
    }

    /// What the URL bar shows.
    pub fn url_bar(&self) -> UrlBar {
        UrlBar::of(&self.typing, &self.load_state())
    }

    /// What the user is doing with the URL bar.
    pub fn typing(&self) -> &Typing {
        &self.typing
    }

    /// Moves the URL bar's own state.
    pub fn type_event(&mut self, event: TypingEvent) {
        self.typing.apply(event);
    }

    /// Opens what the user typed: a navigation, or `None` (and the bar shows why) when the
    /// address is refused.
    pub fn submit(&mut self, text: &str) -> Option<Nav> {
        match Address::parse(text) {
            Ok(address) => Some(self.go(address, How::Push)),
            Err(refused) => {
                self.typing.apply(TypingEvent::Refused(refused.0));
                None
            }
        }
    }

    /// Opens `address` as a new entry.
    pub fn open(&mut self, address: Address) -> Nav {
        self.go(address, How::Push)
    }

    /// Follows a link of the shown page (a document's `href`): resolved against the page's
    /// path; a link the runtime refuses (another scheme, plain HTTP off loopback) is `Err`.
    pub fn follow_link(&mut self, href: &str) -> Result<Nav, String> {
        let t = self.runtime_tab().ok_or("no page is open")?;
        let origin = t.handle().context().origin.clone();
        let target = t.handle().resolve_link(href).map_err(|e| e.to_string())?;
        Ok(self.go(Address::of_target(&origin, &target), How::Push))
    }

    /// Navigates where the shown page last asked to go with its `Navigator` since the last
    /// call, if it asked. Call it after every click and every batch of tasks.
    pub fn take_page_navigation(&mut self) -> Option<Nav> {
        let t = self.runtime_tab()?;
        let origin = t.handle().context().origin.clone();
        let target: NavTarget = t.handle().take_navigation_requests().pop()?;
        Some(self.go(Address::of_target(&origin, &target), How::Push))
    }

    /// Goes back one entry, if there is one.
    pub fn back(&mut self) -> Option<Nav> {
        self.traverse(-1)
    }

    /// Goes forward one entry, if there is one.
    pub fn forward(&mut self) -> Option<Nav> {
        self.traverse(1)
    }

    fn traverse(&mut self, delta: isize) -> Option<Nav> {
        let address = self.history.go(delta)?.address.clone();
        Some(self.go(address, How::Traverse(delta)))
    }

    /// Loads the current entry again (the retry of a failed or crashed load).
    pub fn reload(&mut self) -> Option<Nav> {
        let address = self.address()?.clone();
        Some(self.go(address, How::Reload))
    }

    /// Stops the load in flight: the runtime abandons it and the last good page stays. The
    /// window drops the [`Nav`] it was running.
    pub fn stop(&mut self) {
        self.generation += 1;
        if let Slot::Open(t) = &self.slot {
            t.handle().cancel();
        }
    }

    fn go(&mut self, address: Address, how: How) -> Nav {
        self.generation += 1;
        self.typing.apply(TypingEvent::Navigated);
        self.notice = None;
        if how == How::Push {
            self.history.push(address.clone());
        }
        let entry = self.history.current().cloned();
        self.scroll_restore = match how {
            How::Traverse(_) => entry.as_ref().and_then(|e| e.scroll),
            _ => None,
        };
        let same_origin = self
            .runtime_tab()
            .is_some_and(|t| t.handle().context().origin == address.origin);
        if !same_origin {
            self.close_runtime_tab();
            self.slot = match self.runtime.open_tree_tab(&address.origin) {
                Ok(t) => Slot::Open(t),
                Err(e) => Slot::Crashed {
                    reason: e.to_string(),
                },
            };
        }
        let generation = self.generation;
        let Slot::Open(t) = &self.slot else {
            return Nav {
                generation,
                future: Box::pin(async { Ok(()) }),
                handle: None,
            };
        };
        let h = t.handle().clone();
        let path = address.path.clone();
        let runtime_step = match how {
            How::Push => None,
            How::Reload => {
                let has_entry = h.borrow().history().1.is_some();
                (same_origin && has_entry).then_some(0)
            }
            How::Traverse(delta) => {
                // The runtime's own back and forward keep the page and its state, without the
                // network; they apply when the entry's page is the runtime's neighbour.
                let tab_id = h.context().tab;
                let runtime = h.borrow();
                let (entries, cursor) = runtime.history();
                let neighbour = cursor
                    .and_then(|c| c.checked_add_signed(delta))
                    .and_then(|i| entries.get(i))
                    .and_then(|e| e.page);
                let wanted = entry.as_ref().and_then(|e| e.page);
                (same_origin && neighbour.is_some() && wanted == neighbour.map(|p| (tab_id, p)))
                    .then_some(delta)
            }
        };
        let handle = h.clone();
        let future: LocalFuture<()> = Box::pin(async move {
            match runtime_step {
                Some(0) => h.reload().await,
                Some(d) if d < 0 => {
                    h.back().await;
                }
                Some(_) => {
                    h.forward().await;
                }
                None => h.navigate(&path).await,
            }
        });
        // Started here, not at the window's first poll: the runtime tab is fetching (or back
        // on a kept page) when this returns, so what the tab shows never lags the user's
        // action. The window's executor polls it again (with its own waker) from here on.
        let mut future: LocalFuture<Result<(), String>> = Box::pin(Guarded(future));
        let mut cx = Context::from_waker(std::task::Waker::noop());
        if let Poll::Ready(result) = future.as_mut().poll(&mut cx) {
            future = Box::pin(std::future::ready(result));
        }
        Nav {
            generation,
            future,
            handle: Some(handle),
        }
    }

    /// A navigation of generation `generation` resolved with `result` (its future's output).
    /// Returns `false` (and changes nothing) when a newer one started since.
    pub fn finished(&mut self, generation: u64, result: Result<(), String>) -> bool {
        if generation != self.generation {
            return false;
        }
        if let Err(reason) = result {
            self.crash(reason);
            return true;
        }
        let Slot::Open(t) = &self.slot else {
            return true;
        };
        let tab_id = t.handle().context().tab;
        let shown = match t.handle().borrow().state() {
            TabState::Ready { page, .. }
            | TabState::Rendering { page, .. }
            | TabState::Upgrading { page, .. } => Some(*page),
            _ => None,
        };
        if let Some(page) = shown {
            self.history.shown_by(tab_id, page);
        }
        self.take_notices();
        true
    }

    /// Takes the runtime's notices (a server update applied in place) into the tab's notice
    /// line.
    pub fn take_notices(&mut self) {
        let Slot::Open(t) = &self.slot else { return };
        for n in t.handle().borrow_mut().take_notices() {
            self.notice = Some(match n {
                Notice::Updated => {
                    "The site was updated; this page now runs the new version.".to_owned()
                }
                Notice::UpdatedNotRetried { function } => format!(
                    "The site was updated during `{function}`, which was not repeated; \
                     check its result."
                ),
                Notice::StateReset(d) => {
                    format!("The site was updated and some page state was reset: {d}")
                }
            });
        }
    }

    /// The notice line, if any (cleared by the next navigation or [`BrowserTab::dismiss_notice`]).
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Clears the notice line.
    pub fn dismiss_notice(&mut self) {
        self.notice = None;
    }

    /// Where a document page should scroll to after a back or forward, taken once.
    pub fn take_scroll_restore(&mut self) -> Option<ScrollAnchor> {
        self.scroll_restore.take()
    }

    /// Records where the shown document page is scrolled to, for back and forward.
    pub fn note_scroll(&mut self, page: PageId, anchor: ScrollAnchor) {
        if let Some(t) = self.runtime_tab() {
            let tab = t.handle().context().tab;
            self.history.note_scroll(tab, page, anchor);
        }
    }

    /// Renders the page: what the page area shows. A panic closes the runtime tab (see the
    /// module documentation).
    pub fn render(&mut self) -> PageView {
        let result = match &mut self.slot {
            Slot::Empty => return PageView::Blank,
            Slot::Crashed { reason } => return PageView::Crashed(reason.clone()),
            Slot::Open(t) => catch_unwind(AssertUnwindSafe(|| t.render())),
        };
        let view = match result {
            Ok(v) => v,
            Err(panic) => {
                self.crash(panic_message(&*panic));
                return self.render();
            }
        };
        let out = match &view {
            View::Blank => PageView::Blank,
            View::Error(e) => PageView::Error(e.clone()),
            View::Page {
                page,
                output,
                banner,
            } => PageView::Page {
                page: *page,
                output: match output {
                    PageOutput::Document(d) => PageOutput::Document(d.clone()),
                    PageOutput::Scene(s) => PageOutput::Scene(s.clone()),
                    PageOutput::Element(e) => PageOutput::Element(page::translate(e)),
                },
                banner: banner.clone(),
            },
        };
        self.view = Some(view);
        out
    }

    /// Whether the page asked to be drawn again (state changed in an event or task).
    pub fn needs_render(&self) -> bool {
        self.runtime_tab().is_some_and(TreeTab::needs_render)
    }

    /// Clicks the element `id` of the page last rendered; the tasks it spawned, as a future
    /// for the window to drive (then call [`BrowserTab::tasks_done`]).
    pub fn click(&mut self, id: &str) -> Result<Tasks, Diagnostic> {
        let view = self
            .view
            .take()
            .ok_or_else(|| Diagnostic::general("view", "the page has not rendered"))?;
        let Slot::Open(t) = &mut self.slot else {
            return Err(Diagnostic::general("view", "no page is open"));
        };
        let result = catch_unwind(AssertUnwindSafe(|| t.click(&view, id)));
        self.view = Some(view);
        match result {
            Ok(Ok(())) => Ok(self.tasks()),
            Ok(Err(d)) => {
                self.diagnose([d.clone()]);
                Err(d)
            }
            Err(panic) => {
                let reason = panic_message(&*panic);
                self.crash(reason.clone());
                Err(Diagnostic::general("page", reason))
            }
        }
    }

    /// The tasks the page queued and nobody drives yet, as a future for the window.
    pub fn tasks(&self) -> Tasks {
        match self.runtime_tab() {
            Some(t) => Tasks {
                tab: Some(t.handle().context().tab),
                future: Box::pin(Guarded(t.tasks_detached())),
            },
            None => Tasks {
                tab: None,
                future: Box::pin(async { Ok(Vec::new()) }),
            },
        }
    }

    /// A batch of tasks of runtime tab `tab` ended with `result`: their diagnostics are kept
    /// for devtools (when the tab still runs that runtime tab), a panic crashes the tab, and
    /// a navigation the page asked for meanwhile starts.
    pub fn tasks_done(
        &mut self,
        tab: Option<TabId>,
        result: Result<Vec<Diagnostic>, String>,
    ) -> Option<Nav> {
        let current = self.runtime_tab().map(|t| t.handle().context().tab);
        if tab.is_none() || tab != current {
            return None;
        }
        match result {
            Ok(diags) => self.diagnose(diags),
            Err(reason) => {
                self.crash(reason);
                return None;
            }
        }
        self.take_notices();
        self.take_page_navigation()
    }

    fn diagnose(&mut self, diags: impl IntoIterator<Item = Diagnostic>) {
        self.diagnostics.extend(diags);
        if self.diagnostics.len() > MAX_DIAGNOSTICS {
            let excess = self.diagnostics.len() - MAX_DIAGNOSTICS;
            self.diagnostics.drain(..excess);
        }
    }

    /// Diagnostics from the page's events and tasks, oldest first.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// Runs code edited in devtools in the shown page (see
    /// [`rweb_runtime::TabHandle::edit_locally`]): here only, dropped on reload.
    pub fn edit_locally(&mut self, module: &str, source: &str) -> Result<(), TabError> {
        let t = self
            .runtime_tab()
            .ok_or_else(|| TabError::Load(Diagnostic::general(module, "no page is open")))?;
        let page = t.handle().borrow().current_page().ok_or_else(|| {
            TabError::Load(Diagnostic::general(module, "the tab has no current page"))
        })?;
        t.handle().edit_locally(page, module, source)
    }

    /// The permission prompt this tab's page raised, if any: what the window shows below its
    /// URL bar.
    pub fn prompt(&self) -> Option<Prompt> {
        let tab = self.runtime_tab()?.handle().context().tab;
        self.runtime.grants().visible_for(tab).cloned()
    }

    /// What the user granted the page's origin, as this tab sees it: the revocable pills.
    pub fn grants(&self) -> Vec<(Ask, GrantScope)> {
        let Some(t) = self.runtime_tab() else {
            return Vec::new();
        };
        let ctx = t.handle().context();
        self.runtime.grants().granted(&ctx.origin, ctx.tab)
    }

    /// Revokes `ask` for the page's origin: tokens already handed out stop working.
    pub fn revoke(&self, ask: &Ask) -> bool {
        match self.runtime_tab() {
            Some(t) => self.runtime.revoke_grant(&t.handle().context().origin, ask),
            None => false,
        }
    }

    /// Closes the tab: its runtime tab (pages, grants, prompts, GPU account) goes.
    pub fn close(&mut self) {
        self.generation += 1;
        self.close_runtime_tab();
        self.slot = Slot::Empty;
    }

    fn close_runtime_tab(&mut self) {
        self.view = None;
        if let Slot::Open(t) = &self.slot {
            t.handle().close();
        }
    }

    fn crash(&mut self, reason: String) {
        self.close_runtime_tab();
        self.slot = Slot::Crashed {
            reason: format!("the page crashed: {reason}"),
        };
    }
}

impl Drop for BrowserTab {
    fn drop(&mut self) {
        self.close_runtime_tab();
    }
}

/// A batch of a page's tasks for the window to drive; then call [`BrowserTab::tasks_done`]
/// with [`Tasks::tab`] and the output.
pub struct Tasks {
    /// The runtime tab they belong to.
    pub tab: Option<TabId>,
    /// The tasks; `Err` if they panicked.
    pub future: LocalFuture<Result<Vec<Diagnostic>, String>>,
}

impl std::fmt::Debug for Tasks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tasks").field("tab", &self.tab).finish()
    }
}

/// A future whose panics become `Err(message)`.
struct Guarded<T>(LocalFuture<T>);

impl<T> Future for Guarded<T> {
    type Output = Result<T, String>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let f = &mut self.0;
        match catch_unwind(AssertUnwindSafe(|| f.as_mut().poll(cx))) {
            Ok(Poll::Ready(v)) => Poll::Ready(Ok(v)),
            Ok(Poll::Pending) => Poll::Pending,
            Err(panic) => Poll::Ready(Err(panic_message(&*panic))),
        }
    }
}

fn panic_message(panic: &(dyn std::any::Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "an unknown panic".to_owned())
}
