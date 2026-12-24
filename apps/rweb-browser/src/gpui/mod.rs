//! The browser window on GPUI (feature `gpui`).
//!
//! [`BrowserWindow`] is the window's root view. It holds the tabs' model ([`Tabs`]) and, per
//! tab, what draws its page: a `DocumentFlow` for documents (kept for the tab's life, so the
//! reader's place survives re-renders), a `Scene3dView` while the page shows a scene, and the
//! tasks that run its navigation and its page tasks on GPUI's foreground executor.
//!
//! # Layout
//!
//! From the top: the tab strip; the toolbar (back, forward, reload or stop, the security
//! state, the URL bar with the origin in bold, find and devtools); the permission prompt and
//! the granted-permission pills; the notice line; the find bar; the page area; the devtools
//! drawer. The chrome is drawn by the browser only. The page area comes after it and clips
//! what the page draws, its open dialogs, popovers and menus too, and a page's styles have no
//! positioning, so a page cannot draw over the chrome or imitate a prompt there.
//!
//! # Runs and redraws
//!
//! A navigation runs as one task per tab; starting another drops (cancels) it. While it runs
//! it redraws on every state change of the runtime tab (fetching, code, props). When it ends,
//! [`BrowserTab::finished`] decides whether it still counts, and what the answer was (a
//! redirect to another origin comes back as the next navigation to run). Page tasks run as
//! detached tasks and report to [`BrowserTab::tasks_done`]. The embedder's requests
//! (clipboard, file picker, an address for the system browser), prompt changes and what web
//! surfaces sent wake one service task, which answers them with the window's services and
//! hands the surfaces' events to their tabs ([`Tabs::serve_web`]).
//!
//! # HTML pages
//!
//! A tab whose page is HTML holds a web surface of the window's [`WebSurfaces`] (see
//! [`BrowserWindow::with_web`]). The page area reports where it is on every frame
//! ([`WebSurfaces::place`]); web views move only when it or the display's scale changed. On
//! macOS the web views are WebKit views of this window ([`NativeWebViews`], given with
//! [`BrowserWindow::with_native_web_views`]): the service task builds each one waiting for the
//! window, and clicking the browser's own chrome takes the keyboard focus back from them.
//! Under a web view the window draws a placeholder naming the page (what shows while an
//! overlay hides it). Without a backend the page area says the page is HTML and this build
//! cannot show it. A blocked page says why.
//!
//! # Overlays
//!
//! A web view is a native view above everything the window draws, so anything the window
//! draws over the page area must hide it: the engine popover of the URL bar's badge is the
//! one such overlay, and [`BrowserWindow::overlays`] counts it for
//! [`WebSurfaces::set_overlays`]. The permission prompt, the notice line, the find bar and the
//! devtools drawer are rows beside the page area (they make it smaller, the web view follows),
//! and the context menus of the text fields and the file dialog are native windows, which
//! AppKit puts above the web view itself.
//!
//! # Keys
//!
//! The browser's shortcuts are bound in the window's key context, and on macOS the same
//! actions are in the application menu. GPUI's view sees every key with the command key
//! before the web view does, so they work while a web view has the keyboard focus. Cut, copy,
//! paste and select all on an HTML page go on to the menu's edit items, which AppKit sends to
//! the web view. Keys without the command key (typing, arrows, escape) belong to the page.
//!
//! The shortcuts are bound from the one list of keys a page may not bind
//! ([`rweb_view::vocab::RESERVED_KEYS`]), so an interactive page's own keys (`docs/VIEW.md`,
//! section 17) are never one of them. A page's key counts only while the page has the focus, and
//! does what a click on its node does.
//!
//! While a dialog, popover or menu of the page is open and the page has the focus, the keys that do
//! something in one (section 18) do that first, before any shortcut: what they do is
//! [`rweb_view::Controls::overlay_key`]'s to say. The window's own shortcuts all hold command or
//! control, and none of those keys does, so the way out of a page is always there.

mod images;
mod keys;
mod overlay;
pub mod page;
mod run;
mod scroll;
mod smoke;
mod tile;
mod tools;

use std::collections::HashMap;
use std::rc::Rc;

use crate::tab::PageOutput;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, Context, Entity, FocusHandle, PathPromptOptions,
    SharedString, Subscription, Task, TestSupportExt as _, Window, div, px, rgba,
};
use rweb_3d::gpui::{FetchFuture, ModelSource, Scene3dOptions, Scene3dView};
use rweb_flow::fenwick::{ScrollAlign, ScrollAnchor};
use rweb_flow::flow::FindSummary;
use rweb_flow::gpui::{
    DocumentFlow, DocumentFlowEvent, ScrollLineDown, ScrollLineUp, ScrollPageDown, ScrollPageUp,
    ScrollToBottom, ScrollToTop, TextViews,
};
use rweb_flow::units::Lu;
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::transport::LocalFuture;
use rweb_runtime::{PageId, Runtime, TabContext, TabId};

use crate::ahead::MayGo;
use crate::devtools::{Devtools, DevtoolsEvent, bytes_text};
use crate::embedder::BrowserEmbedder;
use crate::find::{FindBar, FindEvent};
use crate::scroll::Key;
use crate::tab::{BrowserTab, Slot};
use crate::tabs::Tabs;
use crate::urlbar::{Typing, TypingEvent};
use crate::web::{TabKey, WebSurfaces};

use keys::edit_command;
pub use keys::{
    Back, CloseTab, CopySelection, Cut, Dismiss, Find, FocusUrl, Forward, KEY_CONTEXT, NewTab,
    Paste, Quit, Reload, ScrollBack, ScrollOn, SelectAll, Stop, ToggleDevtools, ToggleEngineInfo,
    init, menus, shortcut,
};
use smoke::Smoke;
pub use smoke::SmokeReport;
use tile::page_area_reporter;

/// A window's native web views, when its web view backend puts them in the window (macOS):
/// what the window does with them beyond the [`WebSurfaces`] seam.
pub trait NativeWebViews {
    /// Builds the web view of every surface waiting for this window, as views of `window`.
    /// Returns how many were built.
    fn attach(&self, window: &Window) -> usize;
    /// Whether one of them has the keyboard focus.
    fn has_focus(&self) -> bool;
    /// Gives the keyboard focus back to the window.
    fn release_focus(&self);
    /// Sends the Edit menu's item `command` (for example "Copy") to whichever view has the
    /// keyboard focus; `false` when it could not.
    fn edit(&self, command: &str) -> bool;
}

#[cfg(target_os = "macos")]
impl NativeWebViews for rweb_webview::os::MacWebViews {
    fn attach(&self, window: &Window) -> usize {
        self.attach_pending(window).built
    }

    fn has_focus(&self) -> bool {
        rweb_webview::os::MacWebViews::has_focus(self)
    }

    fn release_focus(&self) {
        rweb_webview::os::MacWebViews::release_focus(self);
    }

    fn edit(&self, command: &str) -> bool {
        rweb_webview::os::perform_menu_item("Edit", command)
    }
}

/// How the window picks files for a page's `FilePickerRead` (tests use a fake).
pub trait FilePicker {
    /// Lets the user pick a file: its name and text, or `None` when they cancel.
    fn pick(&self, cx: &mut App) -> LocalFuture<Result<Option<(String, String)>, String>>;
}

/// The most bytes of a picked file handed to a page.
pub const MAX_PICKED_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// The platform's open-file dialog.
#[derive(Clone, Copy, Debug, Default)]
pub struct PlatformFilePicker;

impl FilePicker for PlatformFilePicker {
    fn pick(&self, cx: &mut App) -> LocalFuture<Result<Option<(String, String)>, String>> {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        Box::pin(async move {
            let paths = rx
                .await
                .map_err(|_| "the file dialog closed".to_owned())?
                .map_err(|e| e.to_string())?;
            let Some(path) = paths.and_then(|p| p.into_iter().next()) else {
                return Ok(None);
            };
            let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
            if meta.len() > MAX_PICKED_FILE_BYTES {
                return Err(format!(
                    "the file is larger than {}",
                    bytes_text(MAX_PICKED_FILE_BYTES)
                ));
            }
            let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            Ok(Some((name, text)))
        })
    }
}

/// Model bytes for a tab's scene: from the page's origin, through the runtime's fetcher and
/// limits, counted in the tab's transfer log.
struct TabModels(Rc<TabContext>);

impl ModelSource for TabModels {
    fn fetch(&self, src: &str) -> FetchFuture {
        let ctx = self.0.clone();
        let src = src.to_owned();
        Box::pin(async move {
            let shared = ctx.shared.clone();
            rweb_runtime::transport::fetch_asset(
                &*shared.fetcher,
                &ctx.origin,
                &src,
                shared.limits.max_model_bytes,
                &ctx.stats,
            )
            .await
            .map_err(|e| e.to_string())
        })
    }
}

/// What runs for one tab, whether or not it was ever drawn: a tab can load before its first frame.
/// It ends with the tab, on whatever desk that is.
#[derive(Default)]
struct TabWork {
    nav: Option<Task<()>>,
    /// The link the pointer rests on, and the wait before acting ahead on it: replaced (so
    /// cancelled) when the pointer moves to another link or off the links. What it started is
    /// not.
    hover: Option<(String, Task<()>)>,
    /// The wait before fetching ahead the links in view, once a page loaded: cancelled by the
    /// next navigation.
    idle: Option<Task<()>>,
    /// The wait until the report of a text input of the page is due, while one waits for its
    /// quiet time: replaced (so cancelled) whenever what is left may have changed.
    report: Option<Task<()>>,
    /// The wait for what the page draws by itself, while it watches something on its server, and
    /// the runtime tab of that page: one for as long as the page is shown.
    changes: Option<(TabId, Task<()>)>,
    /// The wait for the pointer to rest on what has a tooltip.
    tip_wait: Option<Task<()>>,
}

impl TabWork {
    /// Forgets what waited for something of a page: it was left, or none is shown.
    fn page_left(&mut self) {
        self.report = None;
        self.tip_wait = None;
    }
}

/// What draws one tab's page.
struct TabUi {
    /// Its page area: whether the focus is in it.
    page_focus: FocusHandle,
    /// The field of its address, with the caret and what is half typed.
    url: Entity<InputState>,
    document: Entity<DocumentFlow>,
    scene: Option<(TabId, Entity<Scene3dView>)>,
    shown: Option<(TabId, PageId)>,
    /// The text fields of the interactive page shown.
    inputs: page::PageInputs,
    /// The images of the page shown.
    images: images::PageImages,
    /// What lays out the texts of interactive pages.
    texts: TextViews,
    /// The links in view of the page shown, as last drawn.
    links: page::LinksInView,
    /// Where the interactive page shown is scrolled to; `None` while none is shown.
    scrolls: Option<scroll::PageScrolls>,
    /// The place in the document gone back to that has not arrived yet: it is scrolled to once it
    /// has, unless the user scrolls before. Moved by [`TabUi::show_document`].
    awaited: Option<ScrollAnchor>,
    /// The focus of its elements.
    focus: scroll::PageFocus,
    /// What the last frame drew of its dialogs, popovers and menus.
    overs: overlay::Overs,
    /// Which of its tooltips shows.
    tips: overlay::SharedTips,
    /// The window's focus goes where the page's controls have it, when the page is drawn next.
    follow: Follow,
    _subscriptions: [Subscription; 2],
}

/// Whether the focus is to go where the page's controls have it ([`rweb_view::Controls::focus`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Follow {
    /// A key moved it there.
    asked: bool,
    /// The moves the controls had made of themselves when it last did
    /// ([`rweb_view::Controls::focus_moves`]).
    moves: u32,
}

impl TabUi {
    /// Forgets what belongs to a page: it was left, or none is shown.
    fn page_left(&mut self) {
        self.inputs.clear();
        self.images.clear();
        self.focus.clear();
        self.scrolls = None;
        self.awaited = None;
        self.overs.begin();
        self.tips.take();
        self.follow = Follow::default();
    }

    /// Shows the document `output` is in the document view, or adds what is new of the one it shows:
    /// then what the user does in it goes on. A `new_page` starts at its top, or at `restore` once
    /// that much of it is here (all there will be, when it is not `growing`).
    fn show_document(
        &mut self,
        output: PageOutput,
        new_page: Option<Option<ScrollAnchor>>,
        growing: bool,
        cx: &mut App,
    ) {
        if let Some(restore) = new_page {
            self.awaited = restore;
        }
        let awaited = &mut self.awaited;
        self.document.update(cx, |d, cx| {
            match output {
                PageOutput::Document(doc) => {
                    d.set_document(doc, cx);
                }
                PageOutput::More(blocks) => d.append(blocks, cx),
                // No text: each has a view of its own.
                PageOutput::Scene(_) | PageOutput::Element(_) => return,
            }
            if new_page.is_some() {
                d.flow_mut().scroll_to(Lu::ZERO);
            } else if d.flow().scroll_offset() != Lu::ZERO {
                *awaited = None;
            }
            let here = d.flow().block_count();
            if let Some(anchor) = awaited.take_if(|a| a.block < here || !growing) {
                d.flow_mut()
                    .reveal(anchor.block, anchor.offset, Lu::ZERO, ScrollAlign::Top);
            }
        });
    }

    /// Where the page shown is scrolled to, as its history entry keeps it.
    fn anchor(&self, cx: &App) -> ScrollAnchor {
        match &self.scrolls {
            Some(page) => page.anchor(),
            None => match self.awaited {
                Some(awaited) => awaited,
                None => self.document.read(cx).flow().anchor(),
            },
        }
    }

    /// The tab shows no page of its own (a failure, a web view, nothing).
    fn no_page(&mut self) {
        self.scene = None;
        self.shown = None;
        self.links.none();
        self.page_left();
    }
}

/// The browser window's root view. See the module documentation.
pub struct BrowserWindow {
    tabs: Tabs,
    /// What draws each tab, of every desk: made by the first frame after the tab was opened.
    ui: HashMap<TabKey, TabUi>,
    /// What runs for each tab ([`BrowserWindow::work_of`]).
    work: HashMap<TabKey, TabWork>,
    embedder: Rc<BrowserEmbedder>,
    picker: Rc<dyn FilePicker>,
    find_input: Entity<InputState>,
    find: FindBar,
    devtools: Devtools,
    focus: FocusHandle,
    /// Whether the focus was in the active tab's page area when last checked
    /// ([`BrowserWindow::keep_page_focus`]).
    page_had_focus: bool,
    scene_options: Scene3dOptions,
    cookies: Option<CookieJar>,
    native: Option<Rc<dyn NativeWebViews>>,
    /// The tab whose engine popover is open.
    engine_info: Option<TabKey>,
    smoke: Option<Smoke>,
    handle: AnyWindowHandle,
    _service: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl BrowserWindow {
    /// A window over `runtime`, whose embedder must be `embedder`, picking files with
    /// `picker`. Call [`init`] once first.
    pub fn new(
        runtime: Rc<Runtime>,
        embedder: Rc<BrowserEmbedder>,
        picker: Rc<dyn FilePicker>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let find_input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in page"));
        let (view, own) = (cx.weak_entity(), window.window_handle());
        // Before any binding: what is open in a page has its keys first.
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != own {
                return;
            }
            let taken = view.update(cx, |w, cx| {
                w.tip_sent_away(cx);
                w.overlay_key(&event.keystroke, window, cx)
            });
            if taken.unwrap_or(false) {
                cx.stop_propagation();
            }
        });
        let subscriptions = vec![
            cx.subscribe_in(&find_input, window, Self::on_find_event),
            keys,
        ];
        // Answers of pages driven by their server are bounded by the window's timer.
        let executor = cx.background_executor().clone();
        runtime.set_timer(Rc::new(move |after| Box::pin(executor.timer(after))));
        let signal = embedder.signal();
        let service = cx.spawn_in(window, async move |this, cx| {
            loop {
                signal.fired().await;
                let served = this.update_in(cx, |w, window, cx| {
                    // Web views waiting for the window are built first: a surface made while
                    // the last turn served the tabs is in its place before what it sends is
                    // served.
                    if let Some(native) = w.native.clone() {
                        native.attach(window);
                    }
                    w.serve_requests(cx)
                });
                if served.is_err() {
                    return;
                }
            }
        });
        let mut w = Self {
            tabs: Tabs::new(runtime),
            ui: HashMap::new(),
            work: HashMap::new(),
            embedder,
            picker,
            find_input,
            find: FindBar::Closed,
            devtools: Devtools::Closed,
            focus: cx.focus_handle(),
            page_had_focus: false,
            scene_options: Scene3dOptions::default(),
            cookies: None,
            native: None,
            engine_info: None,
            smoke: None,
            handle: window.window_handle(),
            _service: service,
            _subscriptions: subscriptions,
        };
        w.ensure_ui(window, cx);
        window.focus(&w.focus, cx);
        w
    }

    /// With different options for scene pages (tests turn the GPU off).
    pub fn with_scene_options(mut self, options: Scene3dOptions) -> Self {
        self.scene_options = options;
        self
    }

    /// Listing the current origin's cookies from `jar` (the profile's, which the network
    /// thread applies) in devtools.
    pub fn with_cookies(mut self, jar: CookieJar) -> Self {
        self.cookies = Some(jar);
        self
    }

    /// With `web` for its tabs' HTML pages: the profile's policy, known Rust origins and jar,
    /// and the web view backend, if any. `web` must wake this window's embedder (be made with
    /// it). Call it before the first navigation.
    pub fn with_web(mut self, web: WebSurfaces) -> Self {
        self.tabs.set_web(Rc::new(web));
        self
    }

    /// With `native`, the web views its [`WebSurfaces`]' backend puts in this window (the same
    /// backend's: on macOS, the `rweb_webview::os::MacWebViews` given to
    /// [`WebSurfaces::with_backend`]). The window builds them on its turns, takes the keyboard
    /// focus back from them when its chrome is used, and keeps its shortcuts working while one
    /// has the focus.
    pub fn with_native_web_views(
        mut self,
        native: Rc<dyn NativeWebViews>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        self.set_native_web_views(native, window, cx);
        self
    }

    /// The same, on a window already open (see [`BrowserWindow::with_native_web_views`]);
    /// once per window.
    pub fn set_native_web_views(
        &mut self,
        native: Rc<dyn NativeWebViews>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = self.focus.clone();
        let handle = self.handle;
        let watch = native.clone();
        // A web view took the keyboard focus from one of the window's text fields (a click in
        // the page): GPUI's focus is still in that field, and the shortcuts would go there. The
        // key goes to the window's root instead, and the edit keys on to the web view.
        let interceptor = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != handle
                || !event.keystroke.modifiers.secondary(cx)
                || root.is_focused(window)
                || !watch.has_focus()
            {
                return;
            }
            window.focus(&root, cx);
            cx.stop_propagation();
            match edit_command(&event.keystroke, cx) {
                Some(command) => {
                    let native = watch.clone();
                    cx.spawn(async move |_| {
                        native.edit(command);
                    })
                    .detach();
                }
                None => {
                    let keystroke = event.keystroke.clone();
                    window.defer(cx, move |window, cx| {
                        window.dispatch_keystroke(keystroke, cx);
                    });
                }
            }
        });
        self._subscriptions.push(interceptor);
        self.native = Some(native);
        window.refresh();
        cx.notify();
    }

    /// The window's native web views, if its backend has them.
    pub fn native_web_views(&self) -> Option<&Rc<dyn NativeWebViews>> {
        self.native.as_ref()
    }

    /// How many overlays the window draws over the page area now (no web view shows while
    /// one does): the engine popover. Computed from the window's state, and handed to
    /// [`WebSurfaces::set_overlays`] whenever it changes.
    pub fn overlays(&self) -> usize {
        usize::from(self.engine_info.is_some())
    }

    fn sync_overlays(&self) {
        self.tabs.web().set_overlays(self.overlays());
    }

    /// Whether the engine popover is open.
    pub fn engine_info_open(&self) -> bool {
        self.engine_info.is_some()
    }

    /// Opens or closes what the engine badge of the active tab's URL bar says (an overlay over the
    /// page area).
    pub fn toggle_engine_info(&mut self, cx: &mut Context<Self>) {
        self.toggle_engine_info_of(self.active_id(), cx);
    }

    fn toggle_engine_info_of(&mut self, id: TabKey, cx: &mut Context<Self>) {
        let open = self.engine_info != Some(id);
        self.set_engine_info(open.then_some(id), cx);
    }

    fn set_engine_info(&mut self, open: Option<TabKey>, cx: &mut Context<Self>) {
        if self.engine_info != open {
            self.engine_info = open;
            self.sync_overlays();
            self.release_native_focus();
        }
        cx.notify();
    }

    /// Opens the web inspector of the active tab's HTML page (debug builds allow it).
    pub fn open_web_inspector(&mut self, cx: &mut Context<Self>) {
        self.open_web_inspector_of(self.active_id(), cx);
    }

    fn open_web_inspector_of(&mut self, id: TabKey, cx: &mut Context<Self>) {
        if let Some(Slot::Web(w)) = self.tabs.tab(id).map(BrowserTab::slot) {
            let surface = w.surface;
            let result = self.tabs.web().with_surface(surface, |s| s.open_devtools());
            if let Some(Err(e)) = result
                && let Some(tab) = self.tabs.tab_mut(id)
            {
                tab.set_notice(format!("the web inspector did not open: {e}"));
            }
        }
        self.set_engine_info(None, cx);
    }

    fn release_native_focus(&self) {
        if let Some(native) = &self.native {
            native.release_focus();
        }
    }

    /// An edit key on an HTML page whose web view has the keyboard focus goes on to it (the
    /// platform sends it through the Edit menu); `true` when it does.
    fn edit_goes_to_web_view(&self) -> bool {
        matches!(self.tabs.active().slot(), Slot::Web(_))
            && self.native.as_ref().is_some_and(|n| n.has_focus())
    }

    /// The URL bar's field is drawn only while the user types in it, and the find field only
    /// while find is open: a field that is not drawn cannot keep the keyboard focus (closing
    /// or switching tabs while typing would leave it focused and gone, and every shortcut with
    /// it). The focus goes back to the window's root.
    fn keep_focus_drawn(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url_gone = self
            .typing_in(window, cx)
            .is_some_and(|id| id != self.active_id() || !self.tabs.active().typing().is_text());
        let find_gone =
            !matches!(self.find, FindBar::Open { .. }) && has_focus(&self.find_input, window, cx);
        if url_gone || find_gone {
            window.focus(&self.focus, cx);
        }
        self.keep_page_focus(window, cx);
    }

    /// Brings the focus back to the window when the page's element that had it is no longer
    /// drawn (the page changed, or another shows): key events go nowhere from an element that
    /// is not there. The frame that drops the element is the one being made, so the check
    /// runs again after it.
    fn keep_page_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ui = self.ui.get(&self.active_id());
        let on_page = ui.is_some_and(|ui| ui.page_focus.contains_focused(window, cx));
        let elsewhere = self.focus.contains_focused(window, cx)
            || self.typing_in(window, cx).is_some()
            || has_focus(&self.find_input, window, cx);
        if self.page_had_focus && !on_page && !elsewhere {
            window.focus(&self.focus, cx);
        }
        self.page_had_focus = on_page;
    }

    /// The tab the focus is in the address field of.
    fn typing_in(&self, window: &Window, cx: &App) -> Option<TabKey> {
        let mut fields = self.ui.iter();
        let (id, _) = fields.find(|(_, ui)| has_focus(&ui.url, window, cx))?;
        Some(*id)
    }

    /// The tabs.
    pub fn tabs(&self) -> &Tabs {
        &self.tabs
    }

    /// The active tab.
    pub fn active(&self) -> &BrowserTab {
        self.tabs.active()
    }

    /// The active tab, to change (tests, embedders).
    pub fn active_mut(&mut self) -> &mut BrowserTab {
        self.tabs.active_mut()
    }

    /// Opens `path` on `origin` in the active tab, bypassing the URL bar's parsing (an
    /// embedder that already holds an [`crate::address::Address`]'s parts).
    pub fn open_address(&mut self, origin: &str, path: &str, cx: &mut Context<Self>) {
        let id = self.active_id();
        self.before_leaving(id, cx);
        let nav = self.tabs.active_mut().open(crate::address::Address {
            origin: origin.to_owned(),
            path: path.to_owned(),
        });
        self.run_nav(id, nav, cx);
        cx.notify();
    }

    /// The find bar.
    pub fn find_bar(&self) -> &FindBar {
        &self.find
    }

    /// The devtools drawer.
    pub fn devtools(&self) -> &Devtools {
        &self.devtools
    }

    /// The active tab's document view.
    pub fn document_view(&self) -> Option<&Entity<DocumentFlow>> {
        self.document_of(self.active_id())
    }

    /// The document view of tab `id`, on whatever desk it is, once a frame was drawn since it was
    /// opened.
    pub fn document_of(&self, id: TabKey) -> Option<&Entity<DocumentFlow>> {
        self.ui.get(&id).map(|u| &u.document)
    }

    /// The active tab's scene view, while it shows a scene.
    pub fn scene_view(&self) -> Option<&Entity<Scene3dView>> {
        self.ui
            .get(&self.active_id())?
            .scene
            .as_ref()
            .map(|(_, s)| s)
    }

    /// Where the active tab's interactive page is scrolled to, while it shows one: what its
    /// history entry will keep.
    pub fn page_scroll(&self) -> Option<ScrollAnchor> {
        self.page_scroll_of(self.active_id())
    }

    /// Where the interactive page of tab `id` is scrolled to, on whatever desk the tab is.
    pub fn page_scroll_of(&self, id: TabKey) -> Option<ScrollAnchor> {
        let page = self.ui.get(&id)?.scrolls.as_ref()?;
        Some(page.anchor())
    }

    fn active_id(&self) -> TabKey {
        self.tabs.id(self.tabs.active_index()).unwrap_or(0)
    }

    /// What runs for tab `id`; `None` once it was closed, and then what was to run for it is
    /// dropped.
    fn work_of(&mut self, id: TabKey) -> Option<&mut TabWork> {
        self.tabs.desks().find(id)?;
        Some(self.work.entry(id).or_default())
    }

    /// Makes what draws the tabs that were opened, and drops all there is of those that were
    /// closed.
    fn ensure_ui(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<TabKey> = self.tabs.ids().collect();
        for id in ids {
            if self.ui.contains_key(&id) {
                continue;
            }
            let url =
                cx.new(|cx| InputState::new(window, cx).placeholder("Search or type an address"));
            let typed = cx.subscribe_in(&url, window, move |this, url, ev, window, cx| {
                this.on_url_event(id, url, ev, window, cx)
            });
            let document = cx.new(|cx| DocumentFlow::new(window, cx));
            let read = cx.subscribe(
                &document,
                move |this, _, ev: &DocumentFlowEvent, cx| match ev {
                    DocumentFlowEvent::LinkClicked { href } => this.follow_link(id, href, cx),
                    DocumentFlowEvent::LinkHovered { href } => {
                        this.link_hovered(id, href.clone(), cx)
                    }
                    DocumentFlowEvent::FindUpdated(s) if id == this.active_id() => {
                        this.find.apply(FindEvent::Summary(*s));
                        cx.notify();
                    }
                    DocumentFlowEvent::FindUpdated(_) | DocumentFlowEvent::SelectionChanged => {}
                },
            );
            self.ui.insert(
                id,
                TabUi {
                    page_focus: cx.focus_handle().tab_stop(false),
                    url,
                    document,
                    scene: None,
                    shown: None,
                    inputs: page::PageInputs::default(),
                    images: images::PageImages::default(),
                    texts: TextViews::new(window),
                    links: page::LinksInView::default(),
                    scrolls: None,
                    awaited: None,
                    focus: scroll::PageFocus::default(),
                    overs: overlay::Overs::default(),
                    tips: overlay::SharedTips::default(),
                    follow: Follow::default(),
                    _subscriptions: [typed, read],
                },
            );
        }
        let desks = self.tabs.desks();
        self.ui.retain(|id, _| desks.find(*id).is_some());
        self.work.retain(|id, _| desks.find(*id).is_some());
    }

    /// Other tabs may be on screen now: the timers of a page wait while its tab is not, and go on
    /// once it is.
    fn await_shown(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<TabKey> = self.tabs.ids().collect();
        for id in ids {
            self.await_due(id, cx);
        }
    }

    // --- Tabs ---------------------------------------------------------------------------------

    /// Opens a new tab.
    pub fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_engine_info(None, cx);
        self.tabs.new_tab();
        self.ensure_ui(window, cx);
        self.await_shown(cx);
        self.find.apply(FindEvent::Close);
        self.focus_url(window, cx);
        cx.notify();
    }

    /// Closes tab `index`: its page, runtime tab, views and tasks go.
    pub fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.set_engine_info(None, cx);
        // Its address field goes with it.
        if self
            .typing_in(window, cx)
            .is_some_and(|id| self.tabs.id(index) == Some(id))
        {
            window.focus(&self.focus, cx);
        }
        self.tabs.close(index);
        self.send_departures(cx);
        self.ensure_ui(window, cx);
        self.await_shown(cx);
        self.find.apply(FindEvent::Close);
        cx.notify();
    }

    /// Makes tab `index` active.
    pub fn select_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        self.set_engine_info(None, cx);
        if self.tabs.select(index) {
            self.await_shown(cx);
            self.find.apply(FindEvent::Close);
        }
        cx.notify();
    }

    // --- URL bar --------------------------------------------------------------------------

    /// Focuses the URL bar, starting from the page's address.
    pub fn focus_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_url_of(self.active_id(), window, cx);
    }

    fn focus_url_of(&mut self, id: TabKey, window: &mut Window, cx: &mut Context<Self>) {
        self.release_native_focus();
        let (Some(tab), Some(ui)) = (self.tabs.tab_mut(id), self.ui.get(&id)) else {
            return;
        };
        let current = tab.address().map(|a| a.url()).unwrap_or_default();
        tab.type_event(TypingEvent::Focus {
            current: current.clone(),
        });
        let text = match tab.typing() {
            Typing::Text { text } => text.clone(),
            _ => current,
        };
        ui.url.update(cx, |s, cx| {
            s.set_value(text, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    /// An event of the field of tab `id`'s address.
    fn on_url_event(
        &mut self,
        id: TabKey,
        state: &Entity<InputState>,
        ev: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match ev {
            InputEvent::Change => {
                let text = state.read(cx).value().to_string();
                // It runs to its end whatever is typed next.
                if let Some(ahead) = self.may_go(MayGo::Typed(&text), cx) {
                    ahead.detach();
                }
                if let Some(tab) = self.tabs.tab_mut(id) {
                    tab.type_event(TypingEvent::Edit(text));
                }
            }
            InputEvent::PressEnter { .. } => {
                let text = state.read(cx).value().to_string();
                self.submit_in(id, &text, cx);
                window.focus(&self.focus, cx);
            }
            InputEvent::Blur => {
                // A blur is reported after the fact: when the bar has the focus again by now
                // (a new tab focuses it right after a shortcut moved the focus away), it is
                // not the user leaving the bar. Nor is it when the tab left the screen.
                if !has_focus(state, window, cx)
                    && self.tabs.desks().is_on_screen(id)
                    && let Some(tab) = self.tabs.tab_mut(id)
                    && tab.typing().is_text()
                {
                    tab.type_event(TypingEvent::Escape);
                }
            }
            InputEvent::Focus => {}
        }
        cx.notify();
    }

    // --- Find -----------------------------------------------------------------------------

    /// Opens find in page (documents only).
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_native_focus();
        self.find.apply(FindEvent::Open);
        self.find_input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    /// Searches the active document for `query`.
    pub fn find_text(&mut self, query: &str, cx: &mut Context<Self>) {
        self.find.apply(FindEvent::Open);
        self.find.apply(FindEvent::Query(query.to_owned()));
        if let Some(doc) = self.document_view().cloned() {
            let summary = doc.update(cx, |d, cx| {
                if query.is_empty() {
                    d.clear_find(cx);
                    FindSummary::default()
                } else {
                    d.find(query, Default::default(), cx)
                }
            });
            self.find.apply(FindEvent::Summary(summary));
        }
        cx.notify();
    }

    /// Goes to the next (`forward`) or previous match.
    pub fn find_step(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some(doc) = self.document_view().cloned() {
            let s = doc.update(cx, |d, cx| {
                if forward {
                    d.find_next(cx)
                } else {
                    d.find_previous(cx)
                }
            });
            self.find.apply(FindEvent::Summary(s));
        }
        cx.notify();
    }

    /// Closes find.
    pub fn close_find(&mut self, cx: &mut Context<Self>) {
        self.find.apply(FindEvent::Close);
        if let Some(doc) = self.document_view().cloned() {
            doc.update(cx, |d, cx| d.clear_find(cx));
        }
        cx.notify();
    }

    fn on_find_event(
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

    /// Copies the page's selection to the clipboard (documents; an HTML page's goes through
    /// the platform: the key goes on to the web view that has the keyboard focus).
    pub fn copy_selection(&mut self, cx: &mut Context<Self>) {
        if self.edit_goes_to_web_view() {
            cx.propagate();
            return;
        }
        if let Some(doc) = self.document_view().cloned() {
            doc.update(cx, |d, cx| d.copy(cx));
        }
    }

    /// Cut, paste or select all with the window's root focused: on an HTML page whose web view
    /// has the keyboard focus the key goes on (unhandled) to the platform, whose Edit menu
    /// sends it to the web view; a Rust page has nothing to cut or paste into here.
    fn edit_key(&mut self, cx: &mut Context<Self>) {
        cx.propagate();
    }

    // --- Devtools -------------------------------------------------------------------------

    /// Shows or hides devtools.
    pub fn toggle_devtools(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.devtools.apply(DevtoolsEvent::Toggle);
        cx.notify();
    }

    // --- Rendering ------------------------------------------------------------------------

    fn render_tab_strip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.tabs.active_index();
        let tabs: Vec<AnyElement> = self
            .tabs
            .all()
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let title = t.title();
                div()
                    .id(SharedString::from(format!("tab-{i}")))
                    .test_support()
                    .aria_label(SharedString::from(title.clone()))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
                    .py(px(4.))
                    .max_w(px(220.))
                    .rounded(px(6.))
                    .when(i == active, |d| d.bg(rgba(0xffff_ffff)))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.select_tab(i, cx)))
                    .child(div().overflow_hidden().text_size(px(12.)).child(title))
                    .child(
                        div()
                            .id(SharedString::from(format!("tab-close-{i}")))
                            .test_support()
                            .aria_label("Close tab")
                            .text_size(px(12.))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(i, window, cx)
                            }))
                            .child("×"),
                    )
                    .into_any_element()
            })
            .collect();
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .px(px(6.))
            .py(px(4.))
            .bg(rgba(0xe4e4_e7ff))
            .children(tabs)
            .child(
                chrome_button("new-tab", "+", "New tab")
                    .on_click(cx.listener(|this, _, window, cx| this.new_tab(window, cx))),
            )
    }

    fn render_find(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !matches!(self.find, FindBar::Open { .. }) {
            return None;
        }
        Some(
            div()
                .id("find-bar")
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .py(px(4.))
                .bg(rgba(0xf4f4_f5ff))
                .child(div().w(px(240.)).child(Input::new(&self.find_input)))
                .child(
                    div()
                        .id("find-count")
                        .test_support()
                        .aria_label(SharedString::from(self.find.label()))
                        .text_size(px(12.))
                        .child(self.find.label()),
                )
                .child(
                    chrome_button("find-previous", "↑", "Previous match")
                        .on_click(cx.listener(|this, _, _, cx| this.find_step(false, cx))),
                )
                .child(
                    chrome_button("find-next", "↓", "Next match")
                        .on_click(cx.listener(|this, _, _, cx| this.find_step(true, cx))),
                )
                .child(
                    chrome_button("find-close", "×", "Close find")
                        .on_click(cx.listener(|this, _, _, cx| this.close_find(cx))),
                )
                .into_any_element(),
        )
    }
}

/// Whether the focus is in the text field `field`.
fn has_focus(field: &Entity<InputState>, window: &Window, cx: &App) -> bool {
    gpui_kit::Focusable::focus_handle(field.read(cx), cx).is_focused(window)
}

fn chrome_button(
    id: &str,
    text: &str,
    label: &str,
) -> impl StatefulInteractiveElement + Styled + ParentElement + IntoElement {
    div()
        .id(SharedString::from(id.to_owned()))
        .test_support()
        .aria_label(SharedString::from(label.to_owned()))
        .px(px(8.))
        .py(px(2.))
        .rounded(px(4.))
        .cursor_pointer()
        .hover(|s| s.bg(rgba(0xd4d4_d8ff)))
        .child(SharedString::from(text.to_owned()))
}

impl Render for BrowserWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_ui(window, cx);
        self.keep_focus_drawn(window, cx);
        if self.page_had_focus {
            cx.on_next_frame(window, |this, window, cx| this.keep_page_focus(window, cx));
        }
        let id = self.active_id();
        let page = self.render_page(id, window, cx);
        let page_focus = self.ui.get(&id).map(|ui| ui.page_focus.clone());
        div()
            .id("browser")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgba(0xffff_ffff))
            .text_color(rgba(0x1818_1bff))
            .text_size(px(14.))
            .on_action(cx.listener(|this, _: &NewTab, window, cx| this.new_tab(window, cx)))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                let i = this.tabs.active_index();
                this.close_tab(i, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Reload, _, cx| this.reload(cx)))
            .on_action(cx.listener(|this, _: &Stop, _, cx| this.stop(cx)))
            .on_action(cx.listener(|this, _: &Back, _, cx| this.back(cx)))
            .on_action(cx.listener(|this, _: &Forward, _, cx| this.forward(cx)))
            .on_action(cx.listener(|this, _: &FocusUrl, window, cx| this.focus_url(window, cx)))
            .on_action(cx.listener(|this, _: &Find, window, cx| this.open_find(window, cx)))
            .on_action(
                cx.listener(|this, _: &ToggleDevtools, window, cx| {
                    this.toggle_devtools(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &CopySelection, _, cx| this.copy_selection(cx)))
            .on_action(cx.listener(|this, _: &Cut, _, cx| this.edit_key(cx)))
            .on_action(cx.listener(|this, _: &Paste, _, cx| this.edit_key(cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.edit_key(cx)))
            .on_action(cx.listener(|this, _: &ToggleEngineInfo, _, cx| this.toggle_engine_info(cx)))
            .on_action(cx.listener(|this, _: &ScrollLineUp, window, cx| {
                this.scroll_key(Key::LineUp, false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ScrollLineDown, window, cx| {
                this.scroll_key(Key::LineDown, false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ScrollPageUp, window, cx| {
                this.scroll_key(Key::PageUp, false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ScrollPageDown, window, cx| {
                this.scroll_key(Key::PageDown, false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ScrollBack, window, cx| {
                this.scroll_key(Key::PageUp, true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ScrollOn, window, cx| {
                this.scroll_key(Key::PageDown, true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ScrollToTop, window, cx| {
                this.scroll_key(Key::Start, false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ScrollToBottom, window, cx| {
                this.scroll_key(Key::End, false, window, cx)
            }))
            // A click anywhere the window draws is a click outside every web view (AppKit
            // gives clicks on a web view to the web view): the keyboard focus comes back.
            .capture_any_mouse_down(cx.listener(|this, _, window, cx| {
                this.release_native_focus();
                this.tip_sent_away(cx);
                this.page_pressed(window, cx);
            }))
            .capture_key_down(cx.listener(|this, event, window, cx| {
                this.page_key(event, window, cx);
            }))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                if this.engine_info.is_some() {
                    this.set_engine_info(None, cx);
                    return;
                }
                if this.tabs.active().typing().is_text() {
                    this.tabs.active_mut().type_event(TypingEvent::Escape);
                    window.focus(&this.focus, cx);
                } else {
                    this.close_find(cx);
                }
                cx.notify();
            }))
            .child(self.render_tab_strip(cx))
            .children(self.render_toolbar(id, cx))
            .children(self.render_permissions(id, cx))
            .children(self.render_notice(id, cx))
            .children(self.render_find(cx))
            .child(
                div()
                    .id("page")
                    .test_support()
                    .when_some(page_focus, |d, focus| d.track_focus(&focus))
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(page)
                    .child(page_area_reporter(self.tabs.web().clone()))
                    .children(self.render_engine_info(id, cx)),
            )
            .children(self.render_devtools(cx))
    }
}
