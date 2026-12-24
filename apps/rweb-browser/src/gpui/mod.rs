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
mod overlay;
pub mod page;
mod scroll;

use std::collections::HashMap;
use std::future::Future;
use std::rc::Rc;
use std::task::Poll;
use std::time::{Duration, Instant};

use crate::tab::PageOutput;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, ClipboardItem, Context, Entity, FocusHandle, FontWeight,
    KeyBinding, KeyBindingContextPredicate, KeyDownEvent, Keystroke, Menu, MenuItem, OsAction,
    PathPromptOptions, SharedString, Subscription, Task, TestSupportExt as _, Window, actions,
    canvas, div, px, rgba,
};
use rweb_3d::gpui::{FetchFuture, ModelSource, Scene3dOptions, Scene3dView};
use rweb_flow::fenwick::{ScrollAlign, ScrollAnchor};
use rweb_flow::flow::FindSummary;
use rweb_flow::gpui::{
    DocumentFlow, DocumentFlowEvent, ScrollLineDown, ScrollLineUp, ScrollPageDown, ScrollPageUp,
    ScrollToBottom, ScrollToTop, TextViews,
};
use rweb_flow::units::Lu;
use rweb_runtime::caps::Answer;
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::tab::{TabError, yield_now};
use rweb_runtime::transport::LocalFuture;
use rweb_runtime::{PageId, Runtime, TabContext, TabId};
use rweb_view::behaviour;
use rweb_view::overlay::{OverlayKey, OverlayKind};
use rweb_webview::surface::SurfaceBounds;

use crate::ahead::MayGo;
use crate::cli::{SmokeLine, SmokeLoads, SmokeNext, SmokeRun};
use crate::devtools::{Devtools, DevtoolsEvent, Snapshot, bytes_text};
use crate::embedder::{BrowserEmbedder, ServiceRequest};
use crate::find::{FindBar, FindEvent};
use crate::page::PageFrame;
use crate::scroll::{AreaId, Axis, Key};
use crate::tab::{BrowserTab, Finished, LoadState, Nav, PageView, Slot, Tasks};
use crate::tabs::Tabs;
use crate::urlbar::{EngineBadge, Typing, TypingEvent, UrlBar};
use crate::web::WebSurfaces;

actions!(
    rweb_browser,
    [
        /// Opens a new tab.
        NewTab,
        /// Closes the active tab.
        CloseTab,
        /// Reloads the page.
        Reload,
        /// Stops the load.
        Stop,
        /// Goes back.
        Back,
        /// Goes forward.
        Forward,
        /// Focuses the URL bar.
        FocusUrl,
        /// Opens find in page.
        Find,
        /// Shows or hides devtools.
        ToggleDevtools,
        /// Copies the page's selection.
        CopySelection,
        /// Closes find, or leaves the URL bar.
        Dismiss,
        /// Cuts the selection (an HTML page's, through the menu).
        Cut,
        /// Pastes (into an HTML page, through the menu).
        Paste,
        /// Selects all (an HTML page's, through the menu).
        SelectAll,
        /// Shows or hides what the URL bar's engine badge says.
        ToggleEngineInfo,
        /// Quits the browser.
        Quit,
        /// Scrolls an interactive page down by what is in view.
        ScrollOn,
        /// Scrolls an interactive page up by what is in view.
        ScrollBack,
    ]
);

/// The application menu: every browser action, with its shortcut. The edit items are the
/// platform's own (on macOS AppKit sends them to whichever view has the keyboard focus, a web
/// view included). Its titles are what [`NativeWebViews::edit`] names.
pub fn menus() -> Vec<Menu> {
    vec![
        Menu::new("rweb").items([MenuItem::action("Quit rweb", Quit)]),
        Menu::new("File").items([
            MenuItem::action("New Tab", NewTab),
            MenuItem::action("Close Tab", CloseTab),
            MenuItem::separator(),
            MenuItem::action("Open Location", FocusUrl),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", CopySelection, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
            MenuItem::separator(),
            MenuItem::action("Find", Find),
        ]),
        Menu::new("View").items([
            MenuItem::action("Reload", Reload),
            MenuItem::action("Stop", Stop),
            MenuItem::separator(),
            MenuItem::action("Page Engine", ToggleEngineInfo),
            MenuItem::action("Developer Tools", ToggleDevtools),
        ]),
        Menu::new("History").items([
            MenuItem::action("Back", Back),
            MenuItem::action("Forward", Forward),
        ]),
    ]
}

/// The edit command a keystroke names (the title of its item in the Edit menu), for keys
/// that must reach a web view.
fn edit_command(keystroke: &Keystroke, cx: &App) -> Option<&'static str> {
    let m = keystroke.modifiers;
    if !m.secondary(cx) || m.alt || m.shift || (m.control && m.platform) {
        return None;
    }
    match keystroke.key.as_str() {
        "x" => Some("Cut"),
        "c" => Some("Copy"),
        "v" => Some("Paste"),
        "a" => Some("Select All"),
        _ => None,
    }
}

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

/// The key context the window sets.
pub const KEY_CONTEXT: &str = "Browser";

/// Binds the browser's keys (and the document view's), and initializes GPUI Kit. `secondary`
/// is the command key on macOS and control elsewhere.
pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    rweb_flow::gpui::init(cx);
    let context = KeyBindingContextPredicate::parse(KEY_CONTEXT)
        .ok()
        .map(Rc::new);
    let bindings: Vec<KeyBinding> = rweb_view::vocab::RESERVED_KEYS
        .iter()
        .filter_map(|(keys, _)| {
            let action = shortcut(keys)?;
            // Quitting is the application's, whatever window is open.
            let context = context.clone().filter(|_| *keys != QUIT);
            KeyBinding::load(keys, action, context, false, None, cx).ok()
        })
        .collect();
    cx.bind_keys(bindings);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.set_menus(menus());
}

const QUIT: &str = "secondary-q";

/// What the browser binds key `keys` to: a shortcut of its own, or scrolling a page. `None` for a
/// key it leaves to what has the focus.
pub fn shortcut(keys: &str) -> Option<Box<dyn gpui_kit::Action>> {
    Some(match keys {
        "secondary-t" => Box::new(NewTab),
        "secondary-w" => Box::new(CloseTab),
        "secondary-r" => Box::new(Reload),
        "secondary-." => Box::new(Stop),
        "secondary-[" | "alt-left" => Box::new(Back),
        "secondary-]" | "alt-right" => Box::new(Forward),
        "secondary-l" => Box::new(FocusUrl),
        "secondary-f" => Box::new(Find),
        "secondary-alt-i" => Box::new(ToggleDevtools),
        "secondary-c" => Box::new(CopySelection),
        "secondary-x" => Box::new(Cut),
        "secondary-v" => Box::new(Paste),
        "secondary-a" => Box::new(SelectAll),
        "escape" => Box::new(Dismiss),
        QUIT => Box::new(Quit),
        // An interactive page's: a document has its own, bound to the same keys.
        "up" => Box::new(ScrollLineUp),
        "down" => Box::new(ScrollLineDown),
        "pageup" => Box::new(ScrollPageUp),
        "pagedown" => Box::new(ScrollPageDown),
        "space" => Box::new(ScrollOn),
        "shift-space" => Box::new(ScrollBack),
        "home" | "secondary-up" => Box::new(ScrollToTop),
        "end" | "secondary-down" => Box::new(ScrollToBottom),
        _ => return None,
    })
}

/// The key pressed as the view format names one: a letter or a named key is itself, and any
/// other key the character it types.
fn stroke<'a>(k: &'a Keystroke, cx: &App) -> behaviour::Keystroke<'a> {
    let m = &k.modifiers;
    let secondary = m.secondary(cx);
    let typed = k.key_char.as_deref().filter(|c| {
        c.chars()
            .all(|c| !c.is_alphanumeric() || c.is_ascii_digit())
    });
    behaviour::Keystroke {
        key: match typed {
            Some(c) if k.key.chars().count() == 1 => c,
            _ => &k.key,
        },
        secondary,
        shift: m.shift,
        // Control on macOS and the platform's key elsewhere are no `secondary`.
        other: m.alt
            || m.function
            || (m.control && m.platform)
            || m.control != m.platform && !secondary,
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

/// What draws one tab's page, and the tasks running for it.
struct TabUi {
    document: Entity<DocumentFlow>,
    scene: Option<(TabId, Entity<Scene3dView>)>,
    shown: Option<(TabId, PageId)>,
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
    /// Which of its tooltips shows, and what waits for the pointer to rest.
    tips: overlay::SharedTips,
    tip_wait: Option<Task<()>>,
    /// The window's focus goes where the page's controls have it, when the page is drawn next.
    follow: Follow,
    _subscription: Subscription,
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
        self.report = None;
        self.inputs.clear();
        self.images.clear();
        self.focus.clear();
        self.scrolls = None;
        self.awaited = None;
        self.overs.begin();
        self.tips.take();
        self.tip_wait = None;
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

/// How long the pointer rests on a link before the browser acts ahead on it.
const HOVER_REST: Duration = Duration::from_millis(80);
/// How long after a page loads its links in view are fetched ahead.
const IDLE_AFTER: Duration = Duration::from_millis(500);
/// How many links in view are fetched ahead at idle, one after the other.
const IDLE_LINKS: usize = 4;

/// Where a smoke run's lines go, one per URL in order (the binary prints each and exits after
/// the one whose `next` is [`SmokeNext::Exit`]).
pub type SmokeReport = Box<dyn FnMut(&SmokeLine)>;

/// A smoke run in progress: the run's own state ([`SmokeRun`]), how long each load may take,
/// and where its lines go.
struct Smoke {
    run: SmokeRun,
    guard: Duration,
    report: SmokeReport,
}

/// The browser window's root view. See the module documentation.
pub struct BrowserWindow {
    tabs: Tabs,
    ui: HashMap<u64, TabUi>,
    embedder: Rc<BrowserEmbedder>,
    picker: Rc<dyn FilePicker>,
    url: Entity<InputState>,
    find_input: Entity<InputState>,
    find: FindBar,
    devtools: Devtools,
    focus: FocusHandle,
    /// The page area: whether the focus is in it.
    page_focus: FocusHandle,
    /// Whether the focus was in the page area when last checked
    /// ([`BrowserWindow::keep_page_focus`]).
    page_had_focus: bool,
    scene_options: Scene3dOptions,
    cookies: Option<CookieJar>,
    native: Option<Rc<dyn NativeWebViews>>,
    engine_info: bool,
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
        let url = cx.new(|cx| InputState::new(window, cx).placeholder("Search or type an address"));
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
            cx.subscribe_in(&url, window, Self::on_url_event),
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
            embedder,
            picker,
            url,
            find_input,
            find: FindBar::Closed,
            devtools: Devtools::Closed,
            focus: cx.focus_handle(),
            page_focus: cx.focus_handle().tab_stop(false),
            page_had_focus: false,
            scene_options: Scene3dOptions::default(),
            cookies: None,
            native: None,
            engine_info: false,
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
        usize::from(self.engine_info)
    }

    fn sync_overlays(&self) {
        self.tabs.web().set_overlays(self.overlays());
    }

    /// Whether the engine popover is open.
    pub fn engine_info_open(&self) -> bool {
        self.engine_info
    }

    /// Opens or closes what the URL bar's engine badge says (an overlay over the page area).
    pub fn toggle_engine_info(&mut self, cx: &mut Context<Self>) {
        self.set_engine_info(!self.engine_info, cx);
    }

    fn set_engine_info(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.engine_info != open {
            self.engine_info = open;
            self.sync_overlays();
            self.release_native_focus();
        }
        cx.notify();
    }

    /// Opens the web inspector of the active tab's HTML page (debug builds allow it).
    pub fn open_web_inspector(&mut self, cx: &mut Context<Self>) {
        if let Slot::Web(w) = self.tabs.active().slot() {
            let surface = w.surface;
            let result = self.tabs.web().with_surface(surface, |s| s.open_devtools());
            if let Some(Err(e)) = result {
                self.tabs
                    .active_mut()
                    .set_notice(format!("the web inspector did not open: {e}"));
            }
        }
        self.set_engine_info(false, cx);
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
        let url_gone = !self.tabs.active().typing().is_text()
            && gpui_kit::Focusable::focus_handle(self.url.read(cx), cx).is_focused(window);
        let find_gone = !matches!(self.find, FindBar::Open { .. })
            && gpui_kit::Focusable::focus_handle(self.find_input.read(cx), cx).is_focused(window);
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
        let on_page = self.page_focus.contains_focused(window, cx);
        let elsewhere = self.focus.contains_focused(window, cx)
            || gpui_kit::Focusable::focus_handle(self.url.read(cx), cx).is_focused(window)
            || gpui_kit::Focusable::focus_handle(self.find_input.read(cx), cx).is_focused(window);
        if self.page_had_focus && !on_page && !elsewhere {
            window.focus(&self.focus, cx);
        }
        self.page_had_focus = on_page;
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
        let id = self.tabs.id(self.tabs.active_index())?;
        self.ui.get(&id).map(|u| &u.document)
    }

    /// The active tab's scene view, while it shows a scene.
    pub fn scene_view(&self) -> Option<&Entity<Scene3dView>> {
        let id = self.tabs.id(self.tabs.active_index())?;
        self.ui.get(&id)?.scene.as_ref().map(|(_, s)| s)
    }

    /// Where the active tab's interactive page is scrolled to, while it shows one: what its
    /// history entry will keep.
    pub fn page_scroll(&self) -> Option<ScrollAnchor> {
        let page = self.ui.get(&self.active_id())?.scrolls.as_ref()?;
        Some(page.anchor())
    }

    fn active_id(&self) -> u64 {
        self.tabs.id(self.tabs.active_index()).unwrap_or(0)
    }

    fn ensure_ui(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for i in 0..self.tabs.len() {
            let Some(id) = self.tabs.id(i) else { continue };
            if self.ui.contains_key(&id) {
                continue;
            }
            let document = cx.new(|cx| DocumentFlow::new(window, cx));
            let subscription = cx.subscribe(
                &document,
                move |this, _, ev: &DocumentFlowEvent, cx| match ev {
                    DocumentFlowEvent::LinkClicked { href } => this.follow_link(id, href, cx),
                    DocumentFlowEvent::LinkHovered { href } => {
                        this.link_hovered(id, href.clone(), cx)
                    }
                    DocumentFlowEvent::FindUpdated(s) => {
                        this.find.apply(FindEvent::Summary(*s));
                        cx.notify();
                    }
                    DocumentFlowEvent::SelectionChanged => {}
                },
            );
            self.ui.insert(
                id,
                TabUi {
                    document,
                    scene: None,
                    shown: None,
                    nav: None,
                    hover: None,
                    idle: None,
                    report: None,
                    changes: None,
                    inputs: page::PageInputs::default(),
                    images: images::PageImages::default(),
                    texts: TextViews::new(window),
                    links: page::LinksInView::default(),
                    scrolls: None,
                    awaited: None,
                    focus: scroll::PageFocus::default(),
                    overs: overlay::Overs::default(),
                    tips: overlay::SharedTips::default(),
                    tip_wait: None,
                    follow: Follow::default(),
                    _subscription: subscription,
                },
            );
        }
        let live: Vec<u64> = (0..self.tabs.len())
            .filter_map(|i| self.tabs.id(i))
            .collect();
        self.ui.retain(|id, _| live.contains(id));
        // Only the tab in front is shown: the others do nothing ahead, and their pages' timers
        // wait.
        let active = self.tabs.active_index();
        for i in 0..self.tabs.len() {
            let Some(tab) = self.tabs.get_mut(i) else {
                continue;
            };
            let hidden = i != active;
            if tab.is_hidden() != hidden {
                tab.set_hidden(hidden);
                if let Some(id) = self.tabs.id(i) {
                    self.await_due(id, cx);
                }
            }
        }
    }

    // --- Ahead of a navigation ---------------------------------------------------------------

    /// The user may go to `to` next: whatever sees that calls this, and [`Tabs::may_go`]
    /// decides what is done about it. The returned task is what it started (dropping it
    /// abandons that), and devtools redraw when it ends. `None` when nothing was started.
    fn may_go(&mut self, to: MayGo<'_>, cx: &mut Context<Self>) -> Option<Task<()>> {
        let ahead = self.tabs.may_go(to).ok()?;
        Some(cx.spawn(async move |this, cx| {
            ahead.done().await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }))
    }

    /// The pointer came to rest on link `href` of tab `id`'s page (or left the links): after
    /// [`HOVER_REST`] still there, the user may follow it.
    fn link_hovered(&mut self, id: u64, href: Option<String>, cx: &mut Context<Self>) {
        let Some(ui) = self.ui.get_mut(&id) else {
            return;
        };
        ui.hover = href.map(|href| {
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
    fn page_link_hovered(&mut self, id: u64, href: &str, over: bool, cx: &mut Context<Self>) {
        if over {
            self.link_hovered(id, Some(href.to_owned()), cx);
        } else if self
            .ui
            .get(&id)
            .and_then(|ui| ui.hover.as_ref())
            .is_some_and(|(at, _)| at == href)
        {
            self.link_hovered(id, None, cx);
        }
    }

    /// Starts fetching ahead the answer of tab `id`'s link `href`, if the runtime agrees (see
    /// `rweb_runtime::ahead`): the returned task is the fetch (dropping it abandons it), and
    /// devtools redraw when it ends. `None` when nothing was started.
    fn fetch_ahead(&mut self, id: u64, href: &str, cx: &mut Context<Self>) -> Option<Task<()>> {
        let tab = self.tabs.all().get(self.tabs.index_of(id)?)?;
        let future = tab.fetch_ahead(href).ok()?;
        let task = cx.spawn(async move |this, cx| {
            future.await;
            let _ = this.update(cx, |_, cx| cx.notify());
        });
        Some(task)
    }

    /// Tab `id`'s navigation ended: once it shows a page, after [`IDLE_AFTER`] the first
    /// [`IDLE_LINKS`] links in view are fetched ahead, one after the other.
    fn schedule_idle(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(ui) = self.ui.get_mut(&id) else {
            return;
        };
        ui.idle = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(IDLE_AFTER).await;
            let links = this
                .update(cx, |w, cx| {
                    let tab = w.tabs.all().get(w.tabs.index_of(id)?)?;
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
                let Ok(Some(task)) = this.update(cx, |w, cx| w.fetch_ahead(id, &href, cx)) else {
                    continue;
                };
                task.await;
            }
        }));
    }

    // --- Navigation ------------------------------------------------------------------------

    /// Opens what was typed in the active tab (as the URL bar's enter does).
    pub fn submit(&mut self, text: &str, cx: &mut Context<Self>) {
        let id = self.active_id();
        self.before_leaving(id, cx);
        let nav = self.tabs.active_mut().submit(text);
        if let Some(nav) = nav {
            self.run_nav(id, nav, cx);
        }
        cx.notify();
    }

    /// Goes back in the active tab.
    pub fn back(&mut self, cx: &mut Context<Self>) {
        self.navigate_with(cx, BrowserTab::back);
    }

    /// Goes forward in the active tab.
    pub fn forward(&mut self, cx: &mut Context<Self>) {
        self.navigate_with(cx, BrowserTab::forward);
    }

    /// Reloads (or retries) the active tab.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.navigate_with(cx, BrowserTab::reload);
    }

    /// Stops the active tab's load.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        let id = self.active_id();
        self.tabs.active_mut().stop();
        if let Some(ui) = self.ui.get_mut(&id) {
            ui.nav = None;
        }
        cx.notify();
    }

    fn navigate_with(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut BrowserTab) -> Option<Nav>,
    ) {
        let id = self.active_id();
        self.before_leaving(id, cx);
        if let Some(nav) = f(self.tabs.active_mut()) {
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
        let Some(index) = self.tabs.index_of(id) else {
            return;
        };
        if let Some(href) = self.tabs.active().link(element) {
            self.follow_link(id, &href, cx);
            return;
        }
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        let clicked = tab.click(element);
        self.after_page_click(id, index, clicked, cx);
    }

    fn follow_link(&mut self, id: u64, href: &str, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.index_of(id) else {
            return;
        };
        self.before_leaving(id, cx);
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        if let Ok(nav) = tab.follow_link(href) {
            self.run_nav(id, nav, cx);
        }
        cx.notify();
    }

    /// Records where the tab's page is scrolled to before it navigates away.
    fn before_leaving(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(ui) = self.ui.get(&id) else { return };
        let Some((_, page)) = ui.shown else { return };
        let anchor = ui.anchor(cx);
        let Some(index) = self.tabs.index_of(id) else {
            return;
        };
        if let Some(tab) = self.tabs.get_mut(index) {
            tab.note_scroll(page, anchor);
        }
        self.find.apply(FindEvent::Close);
    }

    /// Tells the servers of pages they drove that those pages went (best effort: nothing
    /// waits for it, and a window that closes sends none).
    fn send_departures(&self, cx: &mut Context<Self>) {
        for leave in self.tabs.runtime().take_departures() {
            cx.spawn(async move |_, _| leave.await).detach();
        }
    }

    fn run_nav(&mut self, id: u64, mut nav: Nav, cx: &mut Context<Self>) {
        self.send_departures(cx);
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
        if let Some(ui) = self.ui.get_mut(&id) {
            ui.nav = Some(task);
            ui.idle = None;
            ui.hover = None;
        }
    }

    fn nav_done(
        &mut self,
        id: u64,
        generation: u64,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.tabs.index_of(id)
            && let Some(tab) = self.tabs.get_mut(index)
        {
            match tab.finished(generation, result) {
                Finished::Continue(next) => self.run_nav(id, next, cx),
                Finished::Taken => {
                    self.schedule_idle(id, cx);
                    self.await_changes(id, cx);
                }
                Finished::Overtaken => {}
            }
        }
        self.check_smoke(cx);
        cx.notify();
    }

    // --- Scrolling an interactive page -------------------------------------------------------

    /// The user pressed a key that scrolls: the interactive page in front takes it, when the
    /// focus is on the window or in the page. One that scrolls nothing goes on, to whatever else
    /// it means where the focus is: a text field keeps every one of its keys, and Space presses
    /// what has the focus.
    fn scroll_key(&mut self, key: Key, space: bool, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.active_id();
        let moved = self.ui.get(&id).is_some_and(|ui| {
            let Some(page) = &ui.scrolls else {
                return false;
            };
            let here =
                self.focus.is_focused(window) || self.page_focus.contains_focused(window, cx);
            let pressed = space && ui.focus.takes_space(window, cx);
            here && !pressed && ui.inputs.focused(window, cx).is_none() && page.key(key)
        });
        if moved {
            self.page_scrolled(id, cx);
        } else {
            cx.propagate();
        }
    }

    /// The interactive page of tab `id` was scrolled: it is drawn again, and once it rests, the
    /// links in view are fetched ahead.
    fn page_scrolled(&mut self, id: u64, cx: &mut Context<Self>) {
        self.schedule_idle(id, cx);
        cx.notify();
    }

    /// The page of tab `id` is asked for `rows` of its long list `list`, by where the last frame
    /// drew it. One that cannot be asked yet is asked after a later frame.
    fn page_viewport(
        &mut self,
        id: u64,
        list: rweb_view::NodeId,
        rows: rweb_view::RowRange,
        cx: &mut Context<Self>,
    ) {
        let tab = self
            .tabs
            .index_of(id)
            .and_then(|index| self.tabs.all().get(index));
        let Some(tasks) = tab.and_then(|t| t.viewport(list, rows)) else {
            return;
        };
        if let Some(page) = self.ui.get(&id).and_then(|ui| ui.scrolls.as_ref()) {
            page.asked(list, rows);
        }
        self.run_tasks(id, tasks, cx);
        // Another list of it may need rows too: it is asked for after the next frame.
        cx.notify();
    }

    // --- Page events and tasks ---------------------------------------------------------------

    /// Clicks node `node` of the page of tab `id` (what a click in the page area does).
    pub fn click_page(&mut self, id: u64, node: rweb_view::NodeId, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.index_of(id) else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        let clicked = tab.click_node(node);
        self.after_page_click(id, index, clicked, cx);
    }

    /// A key pressed in the window: when the page has the focus and bound it, its node is
    /// activated as a click activates it, and the key goes no further. One held down does so
    /// once.
    fn page_key(&mut self, event: &KeyDownEvent, window: &Window, cx: &mut Context<Self>) {
        // The page has the keys while the focus is in it, or nowhere: not while it is in a field
        // or a button of the browser's, or what the browser shows lies over the page.
        if !self.has_keys(window, cx) {
            return;
        }
        let id = self.active_id();
        let tab = self.tabs.active_mut();
        let Some(node) = tab.shortcut(&stroke(&event.keystroke, cx)) else {
            return;
        };
        cx.stop_propagation();
        if event.is_held {
            return;
        }
        match tab.link_at(node) {
            Some(href) => self.follow_page_link(id, node, &href, cx),
            None => self.click_page(id, node, cx),
        }
    }

    /// Whether the page has the keys: the focus is in it, or nowhere, and nothing the browser shows
    /// lies over it.
    fn has_keys(&self, window: &Window, cx: &App) -> bool {
        let on_page = self.page_focus.contains_focused(window, cx) || self.focus.is_focused(window);
        on_page && !self.engine_info
    }

    // --- Dialogs, popovers and menus of the page ---------------------------------------------

    /// The page in front, when it is interactive and has a dialog, popover or menu open.
    fn page_with_open(&mut self) -> Option<PageFrame> {
        match self.tabs.active_mut().render() {
            PageView::Page {
                output: PageOutput::Element(frame),
                ..
            } if frame.controls().open_overlays().next().is_some() => Some(frame),
            _ => None,
        }
    }

    /// Key `k` was pressed, before anything else is made of it: whether it did something in what
    /// the page has open. In a dialog, Tab goes round what can take the focus in it.
    fn overlay_key(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let m = &k.modifiers;
        if m.control || m.alt || m.platform || m.function || !self.has_keys(window, cx) {
            return false;
        }
        let id = self.active_id();
        let Some(frame) = self.page_with_open() else {
            return false;
        };
        // The controls hear where the focus is before they are asked what the key does with it.
        if let Some(action) = self.focus_to_tell(id, &frame, window, cx) {
            self.act_page(id, action, cx);
        }
        let Some(frame) = self.page_with_open() else {
            return false;
        };
        let (tree, controls) = (frame.tree(), frame.controls());
        let typed = k.key_char.as_deref();
        let typed = typed.filter(|_| k.key.chars().count() == 1);
        let action = OverlayKey::named(typed.unwrap_or(&k.key))
            .and_then(|key| controls.overlay_key(tree, key))
            .or_else(|| {
                let modal = controls.modal(tree).filter(|_| k.key == "tab")?;
                let ui = self.ui.get(&id)?;
                let stops = page::stops(&frame, modal, ui.scrolls.as_ref()?);
                let last = stops.len().checked_sub(1)?;
                let has_it = ui.inputs.focused(window, cx);
                let has_it = has_it.or_else(|| ui.focus.node(window, cx));
                let at = stops.iter().position(|n| Some(*n) == has_it);
                let to = match (at, m.shift) {
                    (Some(at), false) if at < last => at + 1,
                    (_, false) => 0,
                    (Some(at), true) if at > 0 => at - 1,
                    (_, true) => last,
                };
                // An option is not a control: the window alone knows which one has the focus.
                self.focus_node(id, stops[to], window, cx);
                None
            });
        let tabbed = k.key == "tab" && controls.modal(tree).is_some();
        let Some(action) = action else {
            return tabbed;
        };
        self.act_page(id, action, cx);
        if let Some(ui) = self.ui.get_mut(&id) {
            ui.follow.asked = true;
        }
        true
    }

    /// Gives the focus to node `node` of the page of tab `id`.
    fn focus_node(
        &self,
        id: u64,
        node: rweb_view::NodeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ui) = self.ui.get(&id) else { return };
        if !ui.inputs.focus(node, window, cx)
            && let Some(handle) = ui.focus.get(node).cloned()
        {
            window.focus(&handle, cx);
        }
    }

    /// What the controls of the page `frame` of tab `id` are to be told of the focus the window
    /// has, if it is not what they say. They need to know only while something is open: a text
    /// input says it by itself.
    fn focus_to_tell(
        &self,
        id: u64,
        frame: &PageFrame,
        window: &Window,
        cx: &App,
    ) -> Option<rweb_view::Action> {
        use rweb_view::Action;
        let ui = self.ui.get(&id)?;
        let (tree, controls) = (frame.tree(), frame.controls());
        let node = ui.inputs.focused(window, cx);
        let node = node.or_else(|| ui.focus.node(window, cx)).map(|node| {
            // An option's is its list's.
            match tree.get(node).map(|n| (n.kind(), n.parent())) {
                Some((rweb_view::NodeKind::Known(rweb_view::Element::Option), Some(list))) => list,
                _ => node,
            }
        });
        let node = node.filter(|node| controls.can_focus(tree, *node));
        if node == controls.focus().node() {
            return None;
        }
        Some(node.map_or(Action::Blur, Action::Focus))
    }

    /// Brings the window's focus and the one the controls of the page `frame` of tab `id` have in
    /// line, as the page is drawn. The controls move it when something opens or closes; else the
    /// window does, but not out of a dialog.
    fn sync_focus(
        &mut self,
        id: u64,
        frame: &PageFrame,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (tree, controls) = (frame.tree(), frame.controls());
        let has_keys = self.has_keys(window, cx);
        let Some(ui) = self.ui.get_mut(&id) else {
            return;
        };
        let moves = controls.focus_moves();
        let follow = std::mem::take(&mut ui.follow.asked) || ui.follow.moves != moves;
        ui.follow.moves = moves;
        let node = ui.inputs.focused(window, cx);
        let node = node.or_else(|| ui.focus.node(window, cx));
        let outside = node.is_some_and(|node| controls.is_inert(tree, node));
        if has_keys && (follow || outside) {
            let to = controls.focus().node();
            let to = to.filter(|to| controls.can_focus(tree, *to));
            if let Some(to) = to.or(controls.modal(tree)) {
                self.focus_node(id, to, window, cx);
            }
            return;
        }
        if controls.open_overlays().next().is_some()
            && let Some(action) = self.focus_to_tell(id, frame, window, cx)
        {
            let window = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = window.update(cx, |w, cx| w.act_page(id, action, cx));
            });
        }
    }

    /// The pointer was pressed anywhere in the window, before what is under it hears of it: what
    /// the page has open and it is outside of closes.
    fn page_pressed(&mut self, window: &Window, cx: &mut Context<Self>) {
        let id = self.active_id();
        let Some(frame) = self.page_with_open() else {
            return;
        };
        let closes = frame.controls().open_overlays().any(|o| {
            let overlay = frame.tree().overlay(o);
            overlay.is_some_and(|o| o.kind != OverlayKind::Dialog)
        });
        if !closes {
            return;
        }
        let node = self.ui.get(&id).and_then(|ui| ui.overs.pressed(window));
        self.act_page(id, rweb_view::Action::Press(node), cx);
    }

    /// The pointer came onto a node with a tooltip of the page of tab `id`, or left one: another
    /// shows, now or once it rested there.
    fn tip_moved(&mut self, id: u64, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let Some(ui) = self.ui.get_mut(&id) else {
            return;
        };
        let left = ui.tips.borrow().due(now);
        ui.tip_wait = left.map(|left| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(left).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
        });
        cx.notify();
    }

    /// The user pressed a key or a button of the pointer: a tooltip is in the way.
    fn tip_sent_away(&mut self, cx: &mut Context<Self>) {
        let id = self.active_id();
        if let Some(ui) = self.ui.get_mut(&id)
            && ui.tips.borrow_mut().send_away()
        {
            ui.tip_wait = None;
            cx.notify();
        }
    }

    /// Follows link `href`, which is node `node` of the page of tab `id`. In a menu it closes it.
    fn follow_page_link(
        &mut self,
        id: u64,
        node: rweb_view::NodeId,
        href: &str,
        cx: &mut Context<Self>,
    ) {
        if self.page_with_open().is_some() {
            self.act_page(id, rweb_view::Action::Activate(node), cx);
        }
        self.follow_link(id, href, cx);
    }

    /// What the user did with a control of the page of tab `id` (an edit, the focus, a
    /// choice): carried out by the tab, the one path every input of the page area takes
    /// ([`BrowserTab::act`]).
    pub fn act_page(&mut self, id: u64, action: rweb_view::Action, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.index_of(id) else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        let acted = tab.act(action);
        self.after_page_click(id, index, acted, cx);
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
        let Some(index) = self.tabs.index_of(id) else {
            return;
        };
        let action = match ev {
            InputEvent::Change => Action::Edit { node, text },
            // The page bound it: `page_key` has it.
            InputEvent::PressEnter { secondary, shift }
                if self.tabs.get_mut(index).is_some_and(|tab| {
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
            InputEvent::Blur => match self
                .tabs
                .all()
                .get(index)
                .and_then(BrowserTab::control_focus)
            {
                Some(n) if n == node => Action::Blur,
                _ => return,
            },
        };
        let edit = matches!(action, Action::Edit { .. });
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        // Typing is the focus's: a field that kept the keyboard while the page's controls lost
        // the focus (the input was disabled for a while) takes it again first.
        if edit && tab.control_focus() != Some(node) {
            let focused = tab.act(Action::Focus(node));
            self.after_page_click(id, index, focused, cx);
        }
        let Some(tab) = self.tabs.get_mut(index) else {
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
        self.after_page_click(id, index, acted, cx);
    }

    fn after_page_click(
        &mut self,
        id: u64,
        index: usize,
        clicked: Result<Tasks, rweb_runtime::Diagnostic>,
        cx: &mut Context<Self>,
    ) {
        if let Ok(tasks) = clicked {
            self.run_tasks(id, tasks, cx);
        }
        let nav = self
            .tabs
            .get_mut(index)
            .and_then(BrowserTab::take_page_navigation);
        if let Some(nav) = nav {
            self.before_leaving(id, cx);
            self.run_nav(id, nav, cx);
        }
        self.await_due(id, cx);
        cx.notify();
    }

    /// Has what waits for its time in the page of tab `id` done once it is due: a report after its
    /// quiet time, a timer of the page. Called after everything that can change when that is: what
    /// the user does, what the page draws and asks for, and whether the tab is in front. The tab
    /// alone knows what is due.
    fn await_due(&mut self, id: u64, cx: &mut Context<Self>) {
        let tab = self.tabs.index_of(id).and_then(|i| self.tabs.all().get(i));
        let left = tab.and_then(BrowserTab::next_due);
        let Some(ui) = self.ui.get_mut(&id) else {
            return;
        };
        ui.report = left.map(|left| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(left).await;
                let _ = this.update(cx, |w, cx| {
                    let tab = w.tabs.index_of(id).and_then(|i| w.tabs.all().get(i));
                    if let Some(tasks) = tab.and_then(BrowserTab::due) {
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
        let tab = self.tabs.index_of(id).and_then(|i| self.tabs.all().get(i));
        let changes = tab.and_then(BrowserTab::changes);
        let Some(ui) = self.ui.get_mut(&id) else {
            return;
        };
        let Some((page, future)) = changes.and_then(|c| Some((c.tab?, c.future))) else {
            ui.changes = None;
            return;
        };
        if matches!(&ui.changes, Some((heard, _)) if *heard == page) {
            return;
        }
        let wait = cx.spawn(async move |this, cx| {
            let result = future.await;
            let _ = this.update(cx, |w, cx| {
                if let Some(ui) = w.ui.get_mut(&id) {
                    ui.changes = None;
                }
                let tab = w.tabs.index_of(id).and_then(|i| w.tabs.all().get(i));
                match (result, tab) {
                    (Ok(_), Some(tab)) => {
                        let tasks = tab.tasks();
                        w.run_tasks(id, tasks, cx);
                    }
                    (result, _) => w.tasks_done(id, Some(page), result, cx),
                }
                cx.notify();
            });
        });
        ui.changes = Some((page, wait));
    }

    fn run_tasks(&mut self, id: u64, tasks: Tasks, cx: &mut Context<Self>) {
        let Tasks { tab, mut future } = tasks;
        // The page's guest, watched while its tasks run: what it draws before they end (each
        // batch of an answer from the page's server, say) is painted as it comes.
        let page = self
            .tabs
            .index_of(id)
            .and_then(|i| self.tabs.all().get(i))
            .and_then(BrowserTab::guest_page);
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
        let Some(index) = self.tabs.index_of(id) else {
            return;
        };
        let nav = self
            .tabs
            .get_mut(index)
            .and_then(|t| t.tasks_done(runtime_tab, result));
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

    fn serve_requests(&mut self, cx: &mut Context<Self>) {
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
        for (id, nav) in self.tabs.serve_web() {
            self.run_nav(id, nav, cx);
        }
        // Prompts changed, or a request was queued: draw again.
        cx.notify();
    }

    /// Answers the permission prompt the active tab shows.
    pub fn answer_prompt(&mut self, answer: Answer, cx: &mut Context<Self>) {
        if let Some(prompt) = self.tabs.active().prompt() {
            // `false`: the prompt went meanwhile (its page was left); nothing to do.
            let _ = self.tabs.runtime().answer_prompt(prompt.id, answer);
        }
        cx.notify();
    }

    /// Revokes the active tab's granted permission pill `index`.
    pub fn revoke_pill(&mut self, index: usize, cx: &mut Context<Self>) {
        let grants = self.tabs.active().grants();
        if let Some((ask, _)) = grants.get(index) {
            self.tabs.active().revoke(ask);
        }
        cx.notify();
    }

    // --- Tabs ---------------------------------------------------------------------------------

    /// Opens a new tab.
    pub fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_engine_info(false, cx);
        self.tabs.new_tab();
        self.ensure_ui(window, cx);
        self.find.apply(FindEvent::Close);
        self.focus_url(window, cx);
        cx.notify();
    }

    /// Closes tab `index`: its page, runtime tab, views and tasks go.
    pub fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.set_engine_info(false, cx);
        self.tabs.close(index);
        self.send_departures(cx);
        self.ensure_ui(window, cx);
        self.find.apply(FindEvent::Close);
        cx.notify();
    }

    /// Makes tab `index` active.
    pub fn select_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        self.set_engine_info(false, cx);
        if self.tabs.select(index) {
            self.find.apply(FindEvent::Close);
        }
        cx.notify();
    }

    // --- URL bar --------------------------------------------------------------------------

    /// Focuses the URL bar, starting from the page's address.
    pub fn focus_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_native_focus();
        let current = self
            .tabs
            .active()
            .address()
            .map(|a| a.url())
            .unwrap_or_default();
        self.tabs.active_mut().type_event(TypingEvent::Focus {
            current: current.clone(),
        });
        let text = match self.tabs.active().typing() {
            Typing::Text { text } => text.clone(),
            _ => current,
        };
        self.url.update(cx, |s, cx| {
            s.set_value(text, window, cx);
            s.focus(window, cx);
        });
        cx.notify();
    }

    fn on_url_event(
        &mut self,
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
                self.tabs.active_mut().type_event(TypingEvent::Edit(text));
            }
            InputEvent::PressEnter { .. } => {
                let text = state.read(cx).value().to_string();
                self.submit(&text, cx);
                window.focus(&self.focus, cx);
            }
            InputEvent::Blur => {
                // A blur is reported after the fact: when the bar has the focus again by now
                // (a new tab focuses it right after a shortcut moved the focus away), it is
                // not the user leaving the bar.
                let refocused =
                    gpui_kit::Focusable::focus_handle(state.read(cx), cx).is_focused(window);
                if !refocused && self.tabs.active().typing().is_text() {
                    self.tabs.active_mut().type_event(TypingEvent::Escape);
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

    // --- Smoke ----------------------------------------------------------------------------

    /// Loads `urls` one after another in the active tab and, once each load settles, draws a
    /// frame and hands its line to `report`; then loads the next. If a load does not settle
    /// within `guard`, its line is a failure saying how far it came, and the run ends there
    /// (as at any failure). The frame is drawn here rather than waiting for the display,
    /// which does not draw a window that is hidden or covered. Without a URL nothing happens.
    /// With `click`, each page's node of that key is clicked once the page is drawn, and its
    /// line waits for the frame drawn once the page has nothing left to do.
    pub fn smoke(
        &mut self,
        urls: Vec<String>,
        loads: SmokeLoads,
        click: Option<String>,
        guard: Duration,
        report: SmokeReport,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = SmokeRun::new(urls, Instant::now()) else {
            return;
        };
        let run = run.with_loads(loads).with_click(click);
        self.smoke = Some(Smoke { run, guard, report });
        self.start_smoke_load(cx);
    }

    /// Starts the smoke run's current load, with its guard; what the pointer resting on a link
    /// to follow would have started is done first (its clock starts once that ended).
    fn start_smoke_load(&mut self, cx: &mut Context<Self>) {
        let Some(smoke) = &self.smoke else { return };
        if let Some((index, url)) = smoke.run.preparing() {
            let url = url.to_owned();
            let (tab, href) = (self.active_id(), url.as_str());
            match self.may_go(MayGo::Link { tab, href }, cx) {
                Some(ahead) => cx
                    .spawn(async move |this, cx| {
                        ahead.await;
                        let _ = this.update(cx, |w, cx| w.begin_smoke_link(index, cx));
                    })
                    .detach(),
                None => self.begin_smoke_link(index, cx),
            }
            return;
        }
        let Some((index, url)) = smoke.run.loading() else {
            return;
        };
        let (url, guard) = (url.to_owned(), smoke.guard);
        if index > 0 && smoke.run.loads() == SmokeLoads::Links {
            let id = self.active_id();
            self.follow_link(id, &url, cx);
        } else {
            self.submit(&url, cx);
        }
        if self.tabs.active().address().is_none() {
            let error = match self.tabs.active().url_bar() {
                UrlBar::Failed { error } => error,
                other => format!("{other:?}"),
            };
            self.smoke_settled(index, Err(error), cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(guard).await;
            let _ = this.update(cx, |w, cx| {
                let stage = w.tabs.active().load_state().label();
                let reason = format!("no frame after {}s: {stage}", guard.as_secs());
                w.smoke_settled(index, Err(reason), cx);
            });
        })
        .detach();
        self.check_smoke(cx);
    }

    /// Load `index` of the smoke run ended: report its line, then load the next URL or stop.
    /// A late word about an earlier load does nothing ([`SmokeRun::settled`]).
    /// The smoke run's link `index` is prepared: its load starts now.
    fn begin_smoke_link(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(smoke) = &mut self.smoke else { return };
        if smoke.run.begin(index, Instant::now()) {
            self.start_smoke_load(cx);
        }
    }

    fn smoke_settled(
        &mut self,
        index: usize,
        result: Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(smoke) = &mut self.smoke else { return };
        let Some(line) = smoke.run.settled(index, result, Instant::now()) else {
            self.smoke_click(index, cx);
            return;
        };
        (smoke.report)(&line);
        if let SmokeNext::Load { .. } = line.next {
            self.start_smoke_load(cx);
        }
        cx.notify();
    }

    /// Makes the smoke run's click on page `index`, if it was drawn just now.
    fn smoke_click(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(smoke) = &self.smoke else { return };
        let Some((_, key)) = smoke.run.clicking().filter(|(i, _)| *i == index) else {
            return;
        };
        let node = self.tabs.active().guest_page().and_then(|p| {
            p.tree()
                .walk()
                .find(|(_, n, _)| n.props().key() == Some(key))
                .map(|(id, _, _)| id)
        });
        match node {
            Some(node) => self.click_page(self.active_id(), node, cx),
            None => {
                let reason = format!("the page has no node keyed `{key}` to click");
                self.smoke_settled(index, Err(reason), cx);
            }
        }
    }

    /// Once the page the smoke run clicked has nothing left to do: draw a frame, then report.
    fn check_smoke_click(&mut self, cx: &mut Context<Self>) {
        let Some((index, _)) = self.smoke.as_ref().and_then(|s| s.run.clicking()) else {
            return;
        };
        let result = match self.tabs.active().guest_page() {
            Some(p) => match p.state() {
                rweb_runtime::guest::GuestState::Idle if !p.has_work() => Ok(()),
                rweb_runtime::guest::GuestState::Stopped(why) => Err(why.to_string()),
                _ => return,
            },
            None => Err("the page went away".to_owned()),
        };
        match result {
            Ok(()) => self.draw_for_smoke(index, cx),
            Err(reason) => self.smoke_settled(index, Err(reason), cx),
        }
    }

    /// Once the smoke run's current load shows its page (the server's first frame, before the
    /// page is interactive, or the first part of a page that is still arriving): draw a frame and
    /// note when. Once it settles: draw a frame, then report.
    fn check_smoke(&mut self, cx: &mut Context<Self>) {
        let Some(smoke) = &mut self.smoke else { return };
        let Some((index, _)) = smoke.run.loading() else {
            return;
        };
        let framed = matches!(
            self.tabs.active().frame_phase(),
            Some(crate::guest::FramePhase::Shown { .. } | crate::guest::FramePhase::Ahead { .. })
        ) || self.tabs.active().is_growing();
        if framed && !smoke.run.page_shown_at(index) {
            let handle = self.handle;
            cx.spawn(async move |this, cx| {
                let drawn = cx.update_window(handle, |_, window, cx| {
                    window.refresh();
                    window.draw(cx).clear(cx);
                });
                let _ = this.update(cx, |w, _| {
                    if let (Ok(()), Some(smoke)) = (drawn, &mut w.smoke) {
                        smoke.run.page_drawn(index, Instant::now());
                    }
                });
            })
            .detach();
        }
        let failure = match self.tabs.active().load_state() {
            LoadState::Loading { .. } | LoadState::Blank => return,
            LoadState::Ready { .. } => None,
            LoadState::Failed { error, .. } => Some(error.to_string()),
            LoadState::Crashed { reason, .. } => Some(reason),
            LoadState::Blocked { url, reason, .. } => Some(format!("{url}: {reason}")),
        };
        if let Some(reason) = failure {
            self.smoke_settled(index, Err(reason), cx);
            return;
        }
        if !smoke.run.begin_drawing(index) {
            return;
        }
        self.draw_for_smoke(index, cx);
    }

    /// Draws a frame of the smoke run's page `index`, then settles it.
    fn draw_for_smoke(&mut self, index: usize, cx: &mut Context<Self>) {
        let handle = self.handle;
        cx.spawn(async move |this, cx| {
            let drawn = cx.update_window(handle, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            let _ = this.update(cx, |w, cx| {
                let result = match drawn {
                    Err(e) => Err(format!("the frame was not drawn: {e}")),
                    Ok(()) => Ok(w.tabs.active().state_word().to_owned()),
                };
                w.smoke_settled(index, result, cx);
            });
        })
        .detach();
    }

    // --- Rendering ------------------------------------------------------------------------

    fn render_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let id = self.active_id();
        let index = self.tabs.active_index();
        // The document page drawn before, and how much of it.
        let drawn = self.ui.get(&id).and_then(|ui| {
            let (tab, page) = ui.shown?;
            Some((tab, page, ui.document.read(cx).flow().block_count()))
        });
        let view = self.tabs.active_mut().render_after(drawn);
        // The page's context: a running guest's, or the runtime tab's.
        let runtime_ctx = self.tabs.active().page_context();
        let queued = self.tabs.active().has_tasks();
        if queued {
            let tasks = self.tabs.active().tasks();
            self.run_tasks(id, tasks, cx);
        }
        let Some(ui) = self.ui.get_mut(&id) else {
            return div().into_any_element();
        };
        let (page, output, banner) = match view {
            PageView::Blank => {
                ui.scene = None;
                ui.shown = None;
                ui.page_left();
                return blank_page().into_any_element();
            }
            PageView::Error(e) => {
                ui.no_page();
                let (title, retry) = crate::tab::error_heading(&e);
                return error_page(title, &e.to_string(), retry, cx).into_any_element();
            }
            PageView::Crashed(reason) => {
                ui.no_page();
                return error_page("The page crashed", &reason, true, cx).into_any_element();
            }
            PageView::Blocked { url, reason } => {
                ui.no_page();
                let title = format!("{url} was not shown");
                return error_page(&title, &reason.to_string(), false, cx).into_any_element();
            }
            PageView::Web {
                url,
                title,
                loading,
                ..
            } => {
                ui.no_page();
                return web_placeholder(&url, title.as_deref(), loading).into_any_element();
            }
            PageView::Page {
                page,
                output,
                banner,
            } => (page, output, banner),
        };
        let runtime_tab = runtime_ctx.as_ref().map(|c| c.tab);
        let shown = self.tabs.active().loads_in().map(|t| (t, page));
        // The load's page that continues data fetched ahead, or the page before that was started
        // again, is the same page to the reader.
        let continued = match (ui.shown, shown) {
            (Some((t0, from)), Some((t1, to))) if t0 == t1 => {
                self.tabs.active().page_moved(from, to)
            }
            _ => None,
        };
        let new_page = ui.shown != shown && continued.is_none();
        if let Some(moved) = &continued {
            ui.inputs.follow(moved);
            if let Some(scrolls) = &ui.scrolls {
                scrolls.restarted();
            }
        }
        ui.shown = shown;
        // Where the history entry gone back to was left. The page before it may show while it
        // loads: that one keeps its own place.
        let mut restore = None;
        if new_page {
            ui.page_left();
            let tab = self.tabs.get_mut(index);
            restore = tab.and_then(|t| t.take_scroll_restore(page));
        }
        if !matches!(output, PageOutput::Scene(_)) {
            // Its models and frames go with the view.
            ui.scene = None;
        }
        if !matches!(output, PageOutput::Element(_)) {
            ui.scrolls = None;
        }
        match output {
            PageOutput::Document(_) | PageOutput::More(_) => ui.links.document(),
            // An element's frame notes its own; a scene has none.
            PageOutput::Scene(_) | PageOutput::Element(_) => ui.links.none(),
        }
        let body = match output {
            text @ (PageOutput::Document(_) | PageOutput::More(_)) => {
                let growing = self.tabs.active().is_growing();
                ui.show_document(text, new_page.then_some(restore), growing, cx);
                let document = ui.document.clone();
                let all = document.read(cx).image_sources();
                let over = all.len().saturating_sub(images::MAX_IMAGES);
                let sources = all[..all.len() - over].to_vec();
                let sources: Vec<&str> = sources.iter().map(String::as_str).collect();
                ui.images
                    .sync(&sources, over, id, self.tabs.active(), window, cx);
                document.update(cx, |d, cx| d.set_images(ui.images.shown(), cx));
                document.into_any_element()
            }
            PageOutput::Scene(desc) => {
                let tab_id = runtime_tab.unwrap_or(TabId(0));
                let scene = match &ui.scene {
                    Some((t, s)) if *t == tab_id => s.clone(),
                    _ => {
                        let Some(ctx) = runtime_ctx.clone() else {
                            return div().into_any_element();
                        };
                        let mut options = self.scene_options;
                        options.limits = options
                            .limits
                            .with_max_file_bytes(ctx.shared.limits.max_model_bytes);
                        let account = ctx.gpu.clone();
                        let source: Rc<dyn ModelSource> = Rc::new(TabModels(ctx));
                        let view = cx.new(|_| Scene3dView::new(account, source, options));
                        ui.scene = Some((tab_id, view.clone()));
                        view
                    }
                };
                scene.update(cx, |s, cx| s.set_scene(&desc, cx));
                scene.into_any_element()
            }
            PageOutput::Element(frame) => {
                ui.inputs.sync(&frame, id, window, cx);
                ui.focus.sync(frame.tree(), cx);
                self.sync_focus(id, &frame, window, cx);
                let Some(ui) = self.ui.get_mut(&id) else {
                    return div().into_any_element();
                };
                let sources = page::image_sources(frame.tree());
                // Its tree holds no more than may load.
                ui.images
                    .sync(&sources, 0, id, self.tabs.active(), window, cx);
                let scrolls = ui
                    .scrolls
                    .get_or_insert_with(|| scroll::PageScrolls::new(restore));
                scrolls.sync(&frame);
                let focused = ui.inputs.focused(window, cx);
                let focused = focused.or_else(|| ui.focus.node(window, cx));
                let focus_shows = window.last_input_was_keyboard();
                let tip = {
                    let mut tips = ui.tips.borrow_mut();
                    tips.keep(|node| page::tooltip_of(&frame, node).is_some());
                    tips.focus(focused.filter(|_| focus_shows));
                    tips.shown(cx.background_executor().now())
                };
                let drawn = page::Drawn {
                    inputs: &ui.inputs,
                    images: &ui.images,
                    texts: &ui.texts,
                    links: &ui.links,
                    scrolls,
                    focus: &ui.focus,
                    focused,
                    focus_shows,
                    overs: &ui.overs,
                    tips: &ui.tips,
                    tip,
                };
                let around = scroll::Around {
                    scrolls: scrolls.clone(),
                    window: cx.weak_entity(),
                    tab: id,
                };
                let page::Elements { page, layers } = page::element(&frame, drawn, id, cx);
                let content = div().flex_none().w_full().p(px(8.)).child(page);
                div()
                    .size_full()
                    .relative()
                    .child(scroll::Area::new(
                        AreaId::Page,
                        Axis::Vertical,
                        around,
                        content,
                    ))
                    .children(layers)
                    .into_any_element()
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(banner.map(|b| {
                div()
                    .id("page-banner")
                    .test_support()
                    .aria_label(SharedString::from(b.to_string()))
                    .px(px(8.))
                    .py(px(4.))
                    .bg(rgba(0xfff3_cdff))
                    .text_size(px(12.))
                    .child(match &b {
                        // It is this page, as far as it came.
                        TabError::Cut(_) => format!("{b}."),
                        _ => format!("Showing the last good version. {b}"),
                    })
            }))
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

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

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = self.tabs.active();
        let bar = tab.url_bar();
        let loading = matches!(bar, UrlBar::Loading { .. })
            || matches!(tab.load_state(), LoadState::Loading { .. });
        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .py(px(6.))
            .child(
                chrome_button("back", "‹", "Back")
                    .when(!tab.history().can_go_back(), |d| d.opacity(0.4))
                    .on_click(cx.listener(|this, _, _, cx| this.back(cx))),
            )
            .child(
                chrome_button("forward", "›", "Forward")
                    .when(!tab.history().can_go_forward(), |d| d.opacity(0.4))
                    .on_click(cx.listener(|this, _, _, cx| this.forward(cx))),
            );
        row = if loading {
            row.child(
                chrome_button("stop", "✕", "Stop")
                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
            )
        } else {
            row.child(
                chrome_button("reload", "↻", "Reload")
                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
            )
        };
        row.child(self.render_url_bar(&bar, cx))
            .child(
                chrome_button("find", "Find", "Find in page")
                    .on_click(cx.listener(|this, _, window, cx| this.open_find(window, cx))),
            )
            .child(
                chrome_button("devtools-toggle", "Devtools", "Devtools")
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_devtools(window, cx))),
            )
    }

    fn render_url_bar(&self, bar: &UrlBar, cx: &mut Context<Self>) -> AnyElement {
        let tab = self.tabs.active();
        let typing = tab.typing().clone();
        if let UrlBar::Editing { .. } = bar {
            return div()
                .id("url-editing")
                .flex_1()
                .child(Input::new(&self.url))
                .into_any_element();
        }
        let (security, host, path, full) = match tab.address() {
            Some(a) => (
                a.security().label(),
                a.host().to_owned(),
                a.path.clone(),
                a.url(),
            ),
            None => ("", String::new(), String::new(), String::new()),
        };
        let status: Option<AnyElement> = match bar {
            UrlBar::Loading { progress } => Some(
                div()
                    .id("url-progress")
                    .test_support()
                    .aria_label(SharedString::from(progress.label()))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .text_size(px(11.))
                    .child(
                        div().w(px(40.)).h(px(4.)).bg(rgba(0xd4d4_d8ff)).child(
                            div()
                                .h_full()
                                .w(px(f32::from(progress.percent()) * 0.4))
                                .bg(rgba(0x2563_ebff)),
                        ),
                    )
                    .child(progress.label())
                    .into_any_element(),
            ),
            UrlBar::Failed { error } => {
                let retry = bar.offers_retry(&typing);
                Some(
                    div()
                        .id("url-error")
                        .test_support()
                        .aria_label(SharedString::from(error.clone()))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(11.))
                        .text_color(rgba(0xb0_20_20_ff))
                        .child(
                            div()
                                .max_w(px(360.))
                                .overflow_hidden()
                                .child(SharedString::from(error.clone())),
                        )
                        .when(retry, |d| {
                            d.child(
                                chrome_button("retry", "Retry", "Retry")
                                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                            )
                        })
                        .into_any_element(),
                )
            }
            UrlBar::Idle | UrlBar::Editing { .. } => None,
        };
        div()
            .id("url")
            .test_support()
            .aria_label(SharedString::from(full))
            .flex_1()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(rgba(0xf4f4_f5ff))
            .cursor_text()
            .on_click(cx.listener(|this, _, window, cx| this.focus_url(window, cx)))
            .children(tab.engine_badge().map(|badge| {
                div()
                    .id("engine-badge")
                    .test_support()
                    .aria_label(SharedString::from(badge.description()))
                    .text_size(px(11.))
                    .px(px(4.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .bg(match badge {
                        EngineBadge::Rust => rgba(0xffed_d5ff),
                        EngineBadge::Html => rgba(0xe0e7_ffff),
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_engine_info(cx);
                    }))
                    .child(badge.label())
            }))
            .when(!security.is_empty(), |d| {
                d.child(
                    div()
                        .id("security")
                        .test_support()
                        .aria_label(security)
                        .text_size(px(11.))
                        .px(px(4.))
                        .rounded(px(4.))
                        .bg(if security == "https" {
                            rgba(0xdcfc_e7ff)
                        } else {
                            rgba(0xfef3_c7ff)
                        })
                        .child(security),
                )
            })
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .child(SharedString::from(host)),
            )
            .child(
                div()
                    .text_color(rgba(0x7171_7aff))
                    .overflow_hidden()
                    .child(SharedString::from(path)),
            )
            .children(status)
            .into_any_element()
    }

    fn render_permissions(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tab = self.tabs.active();
        let prompt = tab.prompt();
        let grants = tab.grants();
        if prompt.is_none() && grants.is_empty() {
            return None;
        }
        let mut col = div().flex().flex_col().gap(px(4.)).px(px(8.)).pb(px(6.));
        if let Some(p) = prompt {
            let text = p.to_string();
            col = col.child(
                div()
                    .id("prompt")
                    .test_support()
                    .aria_label(SharedString::from(text.clone()))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .p(px(8.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgba(0x2563_ebff))
                    .bg(rgba(0xeff6_ffff))
                    .child(div().flex_1().child(SharedString::from(text)))
                    .child(
                        chrome_button(
                            "prompt-allow-page",
                            "Allow on this page",
                            "Allow on this page",
                        )
                        .on_click(
                            cx.listener(|this, _, _, cx| this.answer_prompt(Answer::AllowPage, cx)),
                        ),
                    )
                    .child(
                        chrome_button(
                            "prompt-allow-session",
                            "Allow until quit",
                            "Allow until quit",
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.answer_prompt(Answer::AllowSession, cx)
                        })),
                    )
                    .child(chrome_button("prompt-deny", "Deny", "Deny").on_click(
                        cx.listener(|this, _, _, cx| this.answer_prompt(Answer::Deny, cx)),
                    )),
            );
        }
        if !grants.is_empty() {
            let pills: Vec<AnyElement> = grants
                .iter()
                .enumerate()
                .map(|(i, (ask, scope))| {
                    let label = format!("Can {ask} ({scope:?}) — revoke");
                    div()
                        .id(SharedString::from(format!("pill-{i}")))
                        .test_support()
                        .aria_label(SharedString::from(label.clone()))
                        .px(px(8.))
                        .py(px(2.))
                        .rounded(px(10.))
                        .bg(rgba(0xe0e7_ffff))
                        .text_size(px(11.))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| this.revoke_pill(i, cx)))
                        .child(SharedString::from(label))
                        .into_any_element()
                })
                .collect();
            col = col.child(div().flex().flex_row().gap(px(6.)).children(pills));
        }
        Some(col.into_any_element())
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

    /// The engine popover: which engine shows the page and under which policy. Drawn over the
    /// page area (an overlay: see [`BrowserWindow::overlays`]).
    fn render_engine_info(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.engine_info {
            return None;
        }
        let tab = self.tabs.active();
        let badge = tab.engine_badge();
        let what = badge.map_or("No page", EngineBadge::description);
        let line = Snapshot::of(tab).engine_line();
        let inspector =
            cfg!(debug_assertions) && badge == Some(EngineBadge::Html) && self.native.is_some();
        Some(
            div()
                .id("engine-info")
                .test_support()
                .aria_label(SharedString::from(format!("{what}\n{line}")))
                .absolute()
                .top(px(8.))
                .left(px(8.))
                .max_w(px(520.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .p(px(10.))
                .rounded(px(6.))
                .border_1()
                .border_color(rgba(0xd4d4_d8ff))
                .bg(rgba(0xffff_ffff))
                .text_size(px(12.))
                .occlude()
                .child(div().font_weight(FontWeight::BOLD).child(what))
                .child(SharedString::from(line))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(6.))
                        .when(inspector, |d| {
                            d.child(
                                chrome_button(
                                    "open-web-inspector",
                                    "Open web inspector",
                                    "Open web inspector",
                                )
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.open_web_inspector(cx)),
                                ),
                            )
                        })
                        .child(
                            chrome_button("engine-info-close", "Close", "Close").on_click(
                                cx.listener(|this, _, _, cx| this.set_engine_info(false, cx)),
                            ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn render_devtools(&self, _cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.devtools.is_open() {
            return None;
        }
        let mut s = Snapshot::of(self.tabs.active());
        if let Some(jar) = &self.cookies {
            s = s.with_cookies(jar);
        }
        // What produces the page (and where its module came from) comes first.
        let mut stats: Vec<String> = s.producer_line().into_iter().collect();
        stats.extend([
            format!(
                "memory: {} of {} (soft) / {} (hard)",
                bytes_text(s.memory.0 as u64),
                bytes_text(s.memory.1 as u64),
                bytes_text(s.memory.2 as u64)
            ),
            format!(
                "gpu: {} for this tab, {} for the origin, budget {}",
                bytes_text(s.gpu.0),
                bytes_text(s.gpu.1),
                bytes_text(s.gpu.2)
            ),
            format!("received: {}", bytes_text(s.bytes_received)),
            s.engine_line(),
        ]);
        stats.extend(s.first_frame_line());
        stats.extend(s.module_lines());
        stats.extend(s.ahead_lines());
        if let Some(ui) = self.ui.get(&self.active_id()) {
            stats.extend(ui.images.failures());
        }
        let mut diagnostics: Vec<String> = s.error.iter().cloned().collect();
        diagnostics.extend(s.diagnostics.iter().map(|d| d.to_string()));
        let lines = |id: &'static str, label: &'static str, items: Vec<String>| {
            div()
                .id(id)
                .test_support()
                .aria_label(SharedString::from(items.join("\n")))
                .flex()
                .flex_col()
                .text_size(px(11.))
                .child(div().font_weight(FontWeight::BOLD).child(label))
                .children(
                    items
                        .into_iter()
                        .map(|l| div().child(SharedString::from(l))),
                )
        };
        Some(
            div()
                .id("devtools")
                .h(px(300.))
                .flex()
                .flex_row()
                .gap(px(8.))
                .p(px(8.))
                .border_t_1()
                .border_color(rgba(0xd4d4_d8ff))
                .child(
                    div()
                        .id("devtools-panels")
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .overflow_y_scroll()
                        .child(lines("devtools-stats", "Page and resources", stats))
                        .child(lines("devtools-console", "Console", s.console_lines()))
                        .child(lines("devtools-network", "Network", s.transfer_lines())),
                )
                .child(
                    div()
                        .id("devtools-side")
                        .w(px(360.))
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .overflow_y_scroll()
                        .child(lines("devtools-cookies", "Cookies", s.cookie_lines()))
                        .child(lines("devtools-diagnostics", "Diagnostics", diagnostics)),
                )
                .into_any_element(),
        )
    }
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

fn blank_page() -> impl IntoElement {
    div()
        .id("page-blank")
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgba(0x7171_7aff))
        .child("Type an address above.")
}

/// Where a web surface shows an HTML page: the page area names the address while the web
/// view (a backend's, placed over this area) draws it.
fn web_placeholder(url: &str, title: Option<&str>, loading: bool) -> impl IntoElement {
    let state = if loading { "loading" } else { "shown" };
    let label = format!("HTML page ({state}): {url}");
    div()
        .id("page-web")
        .test_support()
        .aria_label(SharedString::from(label))
        .size_full()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(24.))
        .text_color(rgba(0x5252_5bff))
        .child(
            div()
                .font_weight(FontWeight::BOLD)
                .child(SharedString::from(title.unwrap_or("HTML page").to_owned())),
        )
        .child(SharedString::from(format!(
            "This page is HTML, shown by the web view: {url}"
        )))
}

/// Reports where the page area is to the window's web surfaces on every frame (they move
/// only when it, or the display's scale, changed).
fn page_area_reporter(web: Rc<WebSurfaces>) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let area = SurfaceBounds {
                x: f64::from(bounds.origin.x),
                y: f64::from(bounds.origin.y),
                width: f64::from(bounds.size.width),
                height: f64::from(bounds.size.height),
            };
            web.place(area, f64::from(window.scale_factor()));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn error_page(
    title: &str,
    detail: &str,
    retry: bool,
    cx: &mut Context<BrowserWindow>,
) -> impl IntoElement {
    div()
        .id("page-error")
        .test_support()
        .aria_label(SharedString::from(format!("{title}: {detail}")))
        .size_full()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(24.))
        .child(
            div()
                .text_size(px(18.))
                .font_weight(FontWeight::BOLD)
                .child(SharedString::from(title.to_owned())),
        )
        .child(SharedString::from(detail.to_owned()))
        .when(retry, |d| {
            d.child(
                chrome_button("page-retry", "Try again", "Try again")
                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
            )
        })
}

impl Render for BrowserWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_ui(window, cx);
        self.keep_focus_drawn(window, cx);
        if self.page_had_focus {
            cx.on_next_frame(window, |this, window, cx| this.keep_page_focus(window, cx));
        }
        let page = self.render_page(window, cx);
        let engine_info = self.render_engine_info(cx);
        let notice = self.tabs.active().notice().map(|n| {
            div()
                .id("notice")
                .test_support()
                .aria_label(SharedString::from(n.to_owned()))
                .flex()
                .flex_row()
                .gap(px(8.))
                .px(px(8.))
                .py(px(4.))
                .bg(rgba(0xecfd_f5ff))
                .text_size(px(12.))
                .child(div().flex_1().child(SharedString::from(n.to_owned())))
                .child(
                    chrome_button("notice-dismiss", "×", "Dismiss").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.tabs.active_mut().dismiss_notice();
                            cx.notify();
                        },
                    )),
                )
        });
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
                if this.engine_info {
                    this.set_engine_info(false, cx);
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
            .child(self.render_toolbar(cx))
            .children(self.render_permissions(cx))
            .children(notice)
            .children(self.render_find(cx))
            .child(
                div()
                    .id("page")
                    .test_support()
                    .track_focus(&self.page_focus)
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(page)
                    .child(page_area_reporter(self.tabs.web().clone()))
                    .children(engine_info),
            )
            .children(self.render_devtools(cx))
    }
}
