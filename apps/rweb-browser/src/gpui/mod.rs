//! The browser window on GPUI (feature `gpui`).
//!
//! [`BrowserWindow`] is the window's root view. It holds the tabs' model ([`Tabs`]) and, per
//! tab, what draws its page: a `DocumentFlow` for documents (kept for the tab's life, so the
//! reader's place survives re-renders), a `Scene3dView` while the page shows a scene, and the
//! tasks that run its navigation and its page tasks on GPUI's foreground executor.
//!
//! # Layout
//!
//! The bar at its edge of the window ([`crate::desks::Desks::bar_edge`]), with the desks and the
//! tabs of the one in front, and in the rest, from the top, the stage, the comparison of answers and
//! the devtools drawer. On the stage is one square for each tab on screen
//! ([`crate::desks::Desks::on_screen`]). In a
//! square, from the top: its header, with as much as its width has room for ([`crate::header`]):
//! back, forward, reload or stop, the engine's badge, the security state, the address with the host
//! in bold, find and devtools, and what is done with the square (the lock, alone or spread, into
//! the bar); while the user types an address, what Enter does with it; the permission prompt; the
//! granted-permission pills; the notice line; the find bar, in
//! the active one; the page area. Where a square is low the page area gives way to those rows, then
//! the pills and the notice do, and the prompt scrolls in what is left. The chrome is drawn by the
//! browser only. The page area comes after it and clips what the page draws, its open dialogs,
//! popovers and menus too, and a page's styles have no positioning, so a page cannot draw over the
//! chrome or imitate a prompt there.
//!
//! # The stage
//!
//! [`BrowserWindow::apply_stage`] is the one place that changes which tabs there are and which are on
//! screen, and has all that hangs on it follow. It needs no window and draws nothing, so what a tab
//! does (its navigation, its timers) goes on whether or not it was ever drawn. What draws a page is
//! kept by tab, and found by tab: a method of the window that takes no tab is about the active one.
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
//! [`BrowserWindow::with_web`]). Each page area reports where it is on every frame
//! ([`WebSurfaces::place_many`]); web views move only when it or the display's scale changed. On
//! macOS the web views are WebKit views of this window ([`NativeWebViews`], given with
//! [`BrowserWindow::with_native_web_views`]): the service task builds each one waiting for the
//! window, and clicking the browser's own chrome takes the keyboard focus back from them.
//! Under a web view the window draws a placeholder naming the page (what shows while an
//! overlay hides it). Without a backend the page area says the page is HTML and this build
//! cannot show it. A blocked page says why.
//!
//! # Conversations
//!
//! The user asks web searches and AI services in the composer ([`BrowserWindow::open_composer`]), an overlay
//! with a text field, and in the address field of a square. Both say who gets what is typed, by the function
//! that Enter goes by ([`Tabs::says`]), and nobody is asked anything before that. The popover of a badge
//! offers what of its square can go to another service ([`Tabs::elsewhere`]).
//!
//! A tab can show a conversation with an AI service in place of a page ([`BrowserWindow::launch`]). The
//! tab's `DocumentFlow` draws it as a document. The footer below that says in a strip how the last question
//! stands ([`crate::ai::Standing`]), with the button for what can be done about it, and has the field of the
//! next one and a line on who gets what. The header names the service and the first question: a conversation
//! has no address and no history. Each question is a request of its own, which goes on in the bar and behind
//! another desk, and ends with what wanted it. A window that asks nothing has no network for this.
//!
//! The text of the squares beside it can go with a question typed there: the footer has a chip for each,
//! which says whether it does and which the user presses to change that ([`Tabs::press_chip`]). Over the
//! internet nothing goes that they did not pick there. A passage selected in a document can be looked for,
//! or taken to a conversation to be asked about there, with the buttons over it.
//!
//! While several on screen were asked the same, a strip below the stage compares what they answered
//! ([`BrowserWindow::compare_answers`]): by their words, for which nobody is asked, and by a service when
//! the user presses the button for it.
//!
//! # Links
//!
//! A link of a document, of an interactive page or of an answer opens where [`Tabs::follow`] says: in its
//! square, or in another one beside it, as a result of a search and what the user clicks with the middle
//! button or with the secondary key held, or opens with Enter and that key: then the square they read stays
//! the active one.
//!
//! # Overlays
//!
//! An overlay of the browser's ([`Overlay`]: the engine popover of the URL bar's badge, the menu, the
//! sheet of shortcuts, the composer) is drawn from the window's root over all the squares, and there is
//! at most one. It has the keyboard from its first frame until it is closed: Tab stays in it, no page
//! hears a key, and nothing a page does takes the focus from it. A click beside it closes it and does
//! nothing else. Then the active square has the focus where it had it, and an address that was being
//! typed goes on.
//! A command closes it too, before it does anything.
//!
//! A web view is a native view above everything the window draws, so all of them are hidden while
//! the window draws anything over the squares: [`BrowserWindow::overlays`] counts that for
//! [`WebSurfaces::set_overlays`]. The permission prompt, the notice line, the find bar, the comparison
//! and the devtools drawer are rows beside the page area (they make it smaller, the web view follows),
//! and the context menus of the text fields and the file dialog are native windows, which
//! AppKit puts above the web view itself.
//!
//! # Keys
//!
//! What the user can have the browser do is one list, [`COMMANDS`]: the browser's shortcuts, which are
//! bound in the window's key context, the application's menus on macOS, the browser's own menu and the
//! sheet of shortcuts are made from it. A command that cannot be done now does nothing, wherever it
//! came from. What one does to a page it does to that of the active tab, and brings that on the stage
//! first if the stage is empty.
//!
//! GPUI's view sees every key with the command key before the web view does, so the shortcuts work while a
//! web view has the keyboard focus, whose tab is made the active one first. Cut, copy,
//! paste and select all on an HTML page go on to the menu's edit items, which AppKit sends to
//! the web view. Keys without the command key (typing, arrows, escape) belong to the page.
//!
//! The shortcuts are bound from the one list of keys a page may not bind
//! ([`rweb_view::vocab::RESERVED_KEYS`]), so an interactive page's own keys (`docs/VIEW.md`,
//! section 17) are never one of them. Those that go to the square on a side hold `alt`, which no key
//! of a page does, and are taken before any binding: a text field binds two of them on some platforms.
//! A page's key counts only while the page has the focus, and does what a click on its node does. One key
//! of the browser's is on no such list, `secondary-k` for the composer: it is not bound, and the browser
//! takes it only after the page did not.
//!
//! While something is dragged, Escape gives that up, the commands work, and no other key does anything.
//!
//! Escape closes one thing at a time, before anything that has the focus hears of it
//! ([`crate::layers::Open::first`] says which): what the page with the focus has open, the overlay,
//! find, the comparison, an address being typed. With nothing open it goes on to what has the focus.
//!
//! While a dialog, popover or menu of the page is open and the page has the focus, the keys that do
//! something in one (section 18) do that first, before any shortcut: what they do is
//! [`rweb_view::Controls::overlay_key`]'s to say. The window's own shortcuts all hold command or
//! control, and none of those keys does, so the way out of a page is always there.

mod asking;
mod comparison;
mod composer;
mod elsewhere;
mod footer;
mod images;
mod keys;
mod overlay;
mod overlays;
pub mod page;
mod run;
mod scroll;
mod smoke;
mod stage;
mod standing;
mod stops;
mod theme;
mod tile;
mod tools;
mod topbar;
mod typed;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::ai::AskRefused;
use crate::tab::PageOutput;
#[cfg(feature = "gpui-test")]
use gpui_kit::component::input::TextareaState;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    Action, AnyElement, AnyWindowHandle, App, Context, Entity, EntityInputHandler, FocusHandle,
    Focusable, PathPromptOptions, Pixels, Point, ScrollHandle, SharedString, Subscription, Task,
    TestSupportExt as _, Window, div, px,
};
use rweb_3d::gpui::{FetchFuture, ModelSource, Scene3dOptions, Scene3dView};
use rweb_flow::fenwick::{ScrollAlign, ScrollAnchor};
use rweb_flow::flow::FindSummary;
use rweb_flow::gpui::{
    DocumentFlow, DocumentFlowEvent, ScrollLineDown, ScrollLineUp, ScrollPageDown, ScrollPageUp,
    ScrollToBottom, ScrollToTop, TextViews,
};
use rweb_flow::units::Lu;
use rweb_runtime::caps::PromptId;
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::transport::LocalFuture;
use rweb_runtime::{PageId, Runtime, TabContext, TabId};
use rweb_webview::surface::SurfaceGeneration;

use crate::ahead::MayGo;
use crate::bsp::{StageLayout, TileRect};
use crate::desks::{DockEdge, StageMove};
use crate::devtools::{Devtools, DevtoolsEvent, bytes_text};
use crate::drag::StageDrag;
use crate::embedder::BrowserEmbedder;
use crate::find::{FindBar, FindEvent};
use crate::layers::{Overlay, covers};
use crate::scroll::Key;
use crate::tab::{BrowserTab, Revision, Slot};
use crate::tabs::Tabs;
use crate::urlbar::TypingEvent;
use crate::web::{TabKey, WebSurfaces};

use asking::{Question, Talk};
use comparison::Comparison;
use composer::{Composer, Services};
pub use keys::{
    AskSelection, Back, COMMANDS, CloseTab, Command, CompareAnswers, CopySelection, Cut, Dismiss,
    Find, FocusUrl, Forward, Group, InvertLook, KEY_CONTEXT, NewTab, OnStage, PLAIN_KEYS, Paste,
    PlainKey, Quit, Reload, ScrollBack, ScrollOn, SearchOrAsk, SearchSelection, SelectAll, Stop,
    ToggleDevtools, ToggleEngineInfo, ToggleMenu, ToggleShortcuts, init, menus, shortcut,
    shortcuts,
};
use overlays::Rows;
use smoke::Smoke;
pub use smoke::SmokeReport;
use standing::Answer;
use stops::Stops;
pub use theme::Look;
use theme::{Colors, chrome_button};
pub use topbar::BarPlaces;

/// A window's native web views, when its web view backend puts them in the window (macOS):
/// what the window does with them beyond the [`WebSurfaces`] seam.
pub trait NativeWebViews {
    /// Builds the web view of every surface waiting for this window, as views of `window`.
    /// Returns how many were built.
    fn attach(&self, window: &Window) -> usize;
    /// Whether one of them has the keyboard focus.
    fn has_focus(&self) -> bool;
    /// Which one has it, when that can be told: the window makes its square the active one.
    fn focused(&self) -> Option<SurfaceGeneration> {
        None
    }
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

    fn focused(&self) -> Option<SurfaceGeneration> {
        let surfaces = self.surfaces();
        let mut focused = surfaces
            .iter()
            .filter(|s| s.native_state().is_some_and(|state| state.focused));
        focused.next()?.generation()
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
    /// The request for the last question of its conversation, as long as it is wanted (see
    /// [`asking`]).
    answer: Option<Answer>,
    /// Why that conversation did not take what was to be asked last.
    refused: Option<AskRefused>,
    /// What the user typed for it before it had a field ([`asking`]).
    typed: Option<SharedString>,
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
    /// Its square, which has the focus while nothing in it does and it is the active one of several
    /// ([`BrowserWindow::free_focus`]).
    square_focus: FocusHandle,
    /// Its page area: whether the focus is in it.
    page_focus: FocusHandle,
    /// What in its page area had the focus last.
    had_focus: Option<FocusHandle>,
    /// The field of its address, with the caret and what is half typed.
    url: Entity<InputState>,
    /// The answers to what its page asks for, "Deny" first.
    prompt_focus: [FocusHandle; 3],
    /// How far what it asks for is scrolled, where there is little room for that.
    prompt_scroll: ScrollHandle,
    /// What it asked for when it was last drawn, and which of the answers had the focus.
    prompt_seen: Option<(PromptId, Option<usize>)>,
    /// Its pill in the bar, and the button on that which closes it.
    pill_focus: [FocusHandle; 2],
    document: Entity<DocumentFlow>,
    scene: Option<(TabId, Entity<Scene3dView>)>,
    shown: Option<(TabId, PageId)>,
    /// The conversation in the document view, while the tab shows one and no page.
    talk: Option<Talk>,
    /// The field for its next question.
    question: Option<Question>,
    /// The squares that had no text to go with its last question, with what they showed then
    /// ([`Tabs::chips`]).
    unread: Vec<(TabKey, Revision)>,
    /// The user did something with what is selected in the document view: no buttons for it any more.
    offer_taken: bool,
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

    /// Whether the page area shows a document: that of a page, or a conversation.
    fn shows_document(&self) -> bool {
        let of_page = self.shown.is_some() && self.scrolls.is_none() && self.scene.is_none();
        of_page || self.talk.is_some()
    }

    /// Whether `handle` is that of something its page shows.
    fn holds(&self, handle: &FocusHandle, cx: &App) -> bool {
        self.focus.has(handle)
            || self.inputs.has(handle, cx)
            || self.shows_document() && self.document.focus_handle(cx) == *handle
    }

    /// What in its page area has the focus.
    fn focused(&self, window: &Window, cx: &App) -> Option<FocusHandle> {
        let focused = window.focused(cx)?;
        if let Some(node) = self.focus.node(window, cx) {
            return self.focus.get(node).cloned();
        }
        // What was given the focus since the last frame is not known to be in the page area by that
        // frame.
        let here = self.page_focus.contains_focused(window, cx) || self.holds(&focused, cx);
        here.then_some(focused)
    }

    /// The browser gave the focus back to what had it in the page. That is no step of the user's: the
    /// page does not scroll for it, and no tooltip shows.
    fn focus_returned(&self, window: &Window, cx: &App) {
        let node = self.inputs.focused(window, cx);
        let Some(node) = node.or_else(|| self.focus.node(window, cx)) else {
            return;
        };
        if let Some(page) = &self.scrolls {
            page.focus_returned(node);
        }
        self.tips.borrow_mut().focus_returned(node);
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
    look: Look,
    /// The window's root.
    focus: FocusHandle,
    /// The next frame gives the active square the focus ([`BrowserWindow::settle_focus`]).
    refocus: bool,
    /// What had the focus when the last frame was made.
    seen: Option<FocusHandle>,
    scene_options: Scene3dOptions,
    cookies: Option<CookieJar>,
    native: Option<Rc<dyn NativeWebViews>>,
    /// How wide the window was when the stage was last told ([`BrowserWindow::fit`]).
    width: Option<f32>,
    /// Where the stage was in the last frame.
    stage: TileRect,
    /// What the user drags over the stage.
    drag: StageDrag,
    /// The browser's overlay that is open ([`BrowserWindow::set_overlay`]).
    overlay: Option<Overlay>,
    /// What holds all of that overlay. Another one has another.
    overlay_focus: FocusHandle,
    /// The searches and AI services the user can ask.
    services: Services,
    /// What several of these answered to one question.
    comparison: Comparison,
    /// Where the left button of the pointer was let go last ([`asking::releases`]).
    released: Option<Point<Pixels>>,
    /// Where the squares were in the last frame ([`BrowserWindow::stage_layout`]).
    layout: StageLayout,
    /// Where the bar and its pills were ([`BrowserWindow::bar_places`]): written as they are drawn.
    places: Rc<RefCell<BarPlaces>>,
    /// How far the row of pills is scrolled.
    bar_scroll: ScrollHandle,
    /// What it was last scrolled for.
    in_sight: Option<topbar::InSight>,
    /// The rows of the menu or of the sheet of shortcuts, while that is open.
    rows: Rows,
    /// What the keyboard goes through in what the engine badge says, while that is open.
    stops: Stops,
    /// What is in the composer, from the first frame that shows it, and while something is typed in it
    /// that the user left.
    composer: Option<Composer>,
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
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != own {
                return;
            }
            let taken = view.update(cx, |w, cx| w.key_first(event, window, cx));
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
                    w.adopt_native_focus(cx);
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
            look: Look::default(),
            focus: cx.focus_handle(),
            refocus: false,
            seen: None,
            scene_options: Scene3dOptions::default(),
            cookies: None,
            native: None,
            width: None,
            stage: TileRect::default(),
            drag: StageDrag::default(),
            overlay: None,
            overlay_focus: cx.focus_handle(),
            services: Services::default(),
            comparison: Comparison::new(cx),
            released: None,
            layout: StageLayout::default(),
            places: Rc::default(),
            bar_scroll: ScrollHandle::new(),
            in_sight: None,
            rows: Rows::default(),
            stops: Stops::default(),
            composer: None,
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
        self.native = Some(native);
        window.refresh();
        cx.notify();
    }

    /// The window's native web views, if its backend has them.
    pub fn native_web_views(&self) -> Option<&Rc<dyn NativeWebViews>> {
        self.native.as_ref()
    }

    /// How the browser's own rows look.
    pub fn look(&self) -> Look {
        self.look
    }

    /// Has the browser's own rows look as `look`. Pages stay as they are.
    pub fn set_look(&mut self, look: Look, cx: &mut Context<Self>) {
        self.look = look;
        cx.notify();
    }

    fn colors(&self) -> Colors {
        self.look.colors()
    }

    /// How many overlays the window draws over the squares now (no web view shows while one
    /// does). Computed from the window's state, and handed to [`WebSurfaces::set_overlays`]
    /// whenever it changes.
    pub fn overlays(&self) -> usize {
        covers(self.overlay, &self.drag)
    }

    fn sync_overlays(&self) {
        self.tabs.web().set_overlays(self.overlays());
    }

    /// Whether the engine popover is open.
    pub fn engine_info_open(&self) -> bool {
        matches!(self.overlay, Some(Overlay::Engine(_)))
    }

    /// Opens or closes what the engine badge of the active tab's URL bar says. A tab that is only in
    /// the bar comes on the stage for it.
    pub fn toggle_engine_info(&mut self, cx: &mut Context<Self>) {
        self.adopt_native_focus(cx);
        self.show_active(cx);
        self.toggle_engine_info_of(self.active_id(), cx);
    }

    fn toggle_engine_info_of(&mut self, id: TabKey, cx: &mut Context<Self>) {
        if self.tabs.desks().is_on_screen(id) {
            self.toggle_overlay(Overlay::Engine(id), cx);
        }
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
        self.set_overlay(None, cx);
    }

    fn release_native_focus(&self) {
        if let Some(native) = &self.native {
            native.release_focus();
        }
    }

    /// An edit key while a web view has the keyboard focus goes on to it (the platform sends it
    /// through the Edit menu); `true` when it does.
    fn edit_goes_to_web_view(&self) -> bool {
        self.native.as_ref().is_some_and(|n| n.has_focus())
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

    /// The one-line text field with the keyboard focus, of a page or of an address: what an input method
    /// writes in.
    #[cfg(feature = "gpui-test")]
    pub fn field_with_focus(&self, window: &Window, cx: &App) -> Option<Entity<InputState>> {
        let of_page = |ui: &TabUi| ui.inputs.line_with_focus(window, cx);
        let mut addresses = self.ui.values().map(|ui| &ui.url);
        let of_browser = addresses.find(|field| has_focus(field, window, cx));
        let of_browser = of_browser.cloned();
        self.ui.values().find_map(of_page).or(of_browser)
    }

    /// The same for the field of the next question of a conversation, which has several lines.
    #[cfg(feature = "gpui-test")]
    pub fn question_with_focus(&self, window: &Window, cx: &App) -> Option<Entity<TextareaState>> {
        let questions = self.ui.values().filter_map(|ui| ui.question.as_ref());
        let mut fields = questions.map(|question| &question.field);
        fields.find(|field| has_focus(field, window, cx)).cloned()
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

    /// Makes what draws the tabs that were opened, and drops that of those that were closed.
    fn ensure_ui(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<TabKey> = self.tabs.ids().collect();
        for id in ids {
            if self.ui.contains_key(&id) {
                continue;
            }
            let url = cx.new(|cx| InputState::new(window, cx).placeholder(tile::ADDRESS_HINT));
            let typed = cx.subscribe_in(&url, window, move |this, url, ev, window, cx| {
                this.on_url_event(id, url, ev, window, cx)
            });
            let document = cx.new(|cx| {
                let theme = rweb_flow::Theme {
                    max_content_width: Some(Lu::whole_px(theme::TEXT_COLUMN_PX)),
                    ..Default::default()
                };
                DocumentFlow::with_theme(theme, window, cx)
            });
            let read = cx.subscribe(
                &document,
                move |this, _, ev: &DocumentFlowEvent, cx| match ev {
                    DocumentFlowEvent::LinkClicked { href, split } => {
                        this.follow(id, href, *split, cx)
                    }
                    DocumentFlowEvent::LinkHovered { href } => {
                        this.link_hovered(id, href.clone(), cx)
                    }
                    DocumentFlowEvent::FindUpdated(s) if id == this.active_id() => {
                        this.find.apply(FindEvent::Summary(*s));
                        cx.notify();
                    }
                    DocumentFlowEvent::FindUpdated(_) => {}
                    DocumentFlowEvent::SelectionChanged => {
                        if let Some(ui) = this.ui.get_mut(&id) {
                            ui.offer_taken = false;
                        }
                        cx.notify();
                    }
                },
            );
            self.ui.insert(
                id,
                TabUi {
                    square_focus: cx.focus_handle().tab_stop(false),
                    page_focus: cx.focus_handle().tab_stop(false),
                    had_focus: None,
                    url,
                    prompt_focus: [(); 3].map(|()| cx.focus_handle().tab_index(1).tab_stop(true)),
                    prompt_scroll: ScrollHandle::new(),
                    prompt_seen: None,
                    pill_focus: [(); 2].map(|()| cx.focus_handle().tab_index(1).tab_stop(true)),
                    document,
                    scene: None,
                    shown: None,
                    talk: None,
                    question: None,
                    unread: Vec::new(),
                    offer_taken: false,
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
        self.ensure_questions(window, cx);
    }

    // --- Tabs ---------------------------------------------------------------------------------

    /// Opens a new tab, alone on the stage.
    pub fn new_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_overlay(None, cx);
        // A group of one is never refused.
        let _ = self.apply_stage(StageMove::OpenGroup(1), cx);
        self.ensure_ui(window, cx);
        self.focus_url(window, cx);
        cx.notify();
    }

    /// Closes tab `index`: its page, runtime tab, views and tasks go.
    pub fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.id(index) {
            self.close_tab_of(id, window, cx);
        }
    }

    fn close_tab_of(&mut self, id: TabKey, window: &mut Window, cx: &mut Context<Self>) {
        self.set_overlay(None, cx);
        // One that is gone already is not closed again.
        let _ = self.apply_stage(StageMove::Close(id), cx);
        self.ensure_ui(window, cx);
        self.close_find(cx);
    }

    /// Makes tab `index` active, alone on the stage unless it is a square there already.
    pub fn select_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        self.set_overlay(None, cx);
        if let Some(mv) = self.tabs.to_select(index)
            && self.apply_stage(mv, cx).is_ok()
        {
            self.close_find(cx);
        }
        cx.notify();
    }

    /// The pointer was pressed on a row of the browser's, and on nothing in it that takes the focus:
    /// that stays where it is. An address being typed is left, as by a press anywhere beside it.
    fn chrome_pressed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.prevent_default();
        if (self.ui.values()).any(|ui| has_focus(&ui.url, window, cx)) {
            self.take_focus(&self.focus.clone(), window, cx);
        }
    }

    // --- URL bar --------------------------------------------------------------------------

    /// Focuses the URL bar, starting from the page's address or from what is typed there: all of it is
    /// selected, so that what is typed next takes its place.
    pub fn focus_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_url_of(self.active_id(), window, cx);
    }

    fn focus_url_of(&mut self, id: TabKey, window: &mut Window, cx: &mut Context<Self>) {
        self.release_native_focus();
        self.set_overlay(None, cx);
        let (Some(tab), Some(ui)) = (self.tabs.tab_mut(id), self.ui.get(&id)) else {
            return;
        };
        let current = tab.address().map(|a| a.url()).unwrap_or_default();
        tab.type_event(TypingEvent::Focus {
            current: current.clone(),
        });
        let text = tab.typing().text().map_or(current, str::to_owned);
        let url = ui.url.clone();
        self.services.look_up_again();
        self.end_composition(window, cx);
        url.update(cx, |s, cx| {
            s.set_value(text, window, cx);
            s.focus(window, cx);
            s.select_all(window, cx);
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
            InputEvent::PressEnter { .. } => self.enter_address(id, state, window, cx),
            InputEvent::Blur => {
                // A blur is reported after the fact: when the bar has the focus again by now
                // (a new tab focuses it right after a shortcut moved the focus away), it is
                // not the user leaving the bar. Nor is it when the tab left the screen, or when
                // an overlay has the focus: the user goes on typing once that closes.
                if !has_focus(state, window, cx)
                    && self.overlay.is_none()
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
        self.set_overlay(None, cx);
        self.find.apply(FindEvent::Open);
        self.end_composition(window, cx);
        self.find_input.update(cx, |s, cx| s.focus(window, cx));
        // Its field has the focus now, and not the square that an overlay left it to.
        self.refocus = false;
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

    /// Closes find, and what it marked goes with its bar: this is the one way find closes. The document
    /// that was searched may not be the active tab's any more, and still show beside it. The focus goes
    /// back to the active square, if the field of find had it.
    pub fn close_find(&mut self, cx: &mut Context<Self>) {
        self.find.apply(FindEvent::Close);
        self.refocus |= self.seen == Some(self.find_input.focus_handle(cx));
        for ui in self.ui.values() {
            if ui.document.read(cx).flow().finder().query().is_some() {
                ui.document.update(cx, |d, cx| d.clear_find(cx));
            }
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
        let document = self.front().and_then(|id| self.document_of(id)).cloned();
        if let Some(doc) = document {
            doc.update(cx, |d, cx| d.copy(cx));
        }
    }

    /// Cut, paste or select all with the window's root focused: on an HTML page whose web view
    /// has the keyboard focus the key goes on (unhandled) to the platform, whose Edit menu
    /// sends it to the web view; a Rust page has nothing to cut or paste into here.
    fn edit_key(&mut self, action: &dyn Action, window: &mut Window, cx: &mut Context<Self>) {
        if !self.edit_behind_overlay(action, window, cx) {
            cx.propagate();
        }
    }

    // --- Devtools -------------------------------------------------------------------------

    /// Shows or hides devtools.
    pub fn toggle_devtools(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.devtools.apply(DevtoolsEvent::Toggle);
        cx.notify();
    }

    // --- Rendering ------------------------------------------------------------------------

    fn render_find(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !matches!(self.find, FindBar::Open { .. }) {
            return None;
        }
        let colors = self.colors();
        Some(
            div()
                .id("find-bar")
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .py(px(4.))
                .bg(colors.raised)
                .on_any_mouse_down(cx.listener(|w, _, window, cx| w.chrome_pressed(window, cx)))
                .child(
                    div()
                        .w(px(240.))
                        .text_color(theme::on_paper().text)
                        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
                        .child(Input::new(&self.find_input)),
                )
                .child(
                    div()
                        .id("find-count")
                        .test_support()
                        .aria_label(SharedString::from(self.find.label()))
                        .text_size(px(12.))
                        .child(self.find.label()),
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
}

/// Whether the focus is in the text field `field`.
fn has_focus<F: Focusable>(field: &Entity<F>, window: &Window, cx: &App) -> bool {
    field.focus_handle(cx).is_focused(window)
}

/// Whether an input method is composing in the text field `field`: then Enter is its own.
fn is_composing<F: EntityInputHandler>(
    field: &Entity<F>,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    field.update(cx, |field, cx| {
        field.marked_text_range(window, cx).is_some()
    })
}

impl Render for BrowserWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_ui(window, cx);
        self.ensure_composer(window, cx);
        self.fit(window, cx);
        self.look_at_answers();
        self.settle_comparison(window, cx);
        self.settle_focus(window, cx);
        let colors = self.colors();
        let edge = self.tabs.desks().bar_edge();
        let stage = self.render_stage(window, cx);
        let bar = self.render_bar(window, cx);
        let rest = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(stage)
            .children(self.render_comparison(window, cx))
            .children(self.render_devtools(window))
            .into_any_element();
        let parts = match edge {
            DockEdge::Top | DockEdge::Left => [bar, rest],
            DockEdge::Bottom | DockEdge::Right => [rest, bar],
        };
        let overlay = self.render_overlay(window, cx);
        self.sync_overlays();
        // What this frame leaves out may be what has the focus.
        self.seen = window.focused(cx);
        if !self.focus.is_focused(window) {
            cx.on_next_frame(window, |this, window, cx| this.bring_focus_back(window, cx));
        }
        div()
            .id("browser")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .map(|d| match edge.is_side() {
                true => d.flex_row(),
                false => d.flex_col(),
            })
            .bg(colors.chrome)
            .text_color(colors.text)
            .text_size(px(14.))
            .on_action(
                cx.listener(|this, _: &SearchOrAsk, window, cx| this.search_or_ask(window, cx)),
            )
            .on_action(cx.listener(|this, a: &NewTab, window, cx| {
                this.command(a, window, cx, Self::new_tab)
            }))
            .on_action(cx.listener(|this, a: &CloseTab, window, cx| {
                this.command(a, window, cx, |this, window, cx| {
                    this.close_tab_of(this.active_id(), window, cx)
                })
            }))
            .on_action(cx.listener(|this, a: &Reload, window, cx| {
                this.page_command(a, window, cx, |this, _, cx| this.reload(cx))
            }))
            .on_action(cx.listener(|this, a: &Stop, window, cx| {
                this.command(a, window, cx, |this, _, cx| this.stop(cx))
            }))
            .on_action(cx.listener(|this, a: &Back, window, cx| {
                this.page_command(a, window, cx, |this, _, cx| this.back(cx))
            }))
            .on_action(cx.listener(|this, a: &Forward, window, cx| {
                this.page_command(a, window, cx, |this, _, cx| this.forward(cx))
            }))
            .on_action(cx.listener(|this, a: &FocusUrl, window, cx| {
                this.page_command(a, window, cx, Self::focus_url)
            }))
            .on_action(cx.listener(|this, a: &Find, window, cx| {
                this.page_command(a, window, cx, Self::open_find)
            }))
            .on_action(cx.listener(|this, a: &ToggleDevtools, window, cx| {
                this.command(a, window, cx, Self::toggle_devtools)
            }))
            .on_action(cx.listener(|this, a: &AskSelection, window, cx| {
                this.command(a, window, cx, |this, _, cx| this.ask_selection(cx))
            }))
            .on_action(cx.listener(|this, a: &SearchSelection, window, cx| {
                this.command(a, window, cx, |this, _, cx| this.search_selection(cx))
            }))
            .on_action(cx.listener(|this, a: &CompareAnswers, window, cx| {
                this.command(a, window, cx, Self::compare_command)
            }))
            .on_action(cx.listener(|this, a: &InvertLook, window, cx| {
                this.command(a, window, cx, |this, _, cx| {
                    this.set_look(this.look.inverted(), cx)
                })
            }))
            .on_action(cx.listener(|this, a: &OnStage, window, cx| this.on_stage(a.0, window, cx)))
            .on_action(cx.listener(|this, a: &CopySelection, window, cx| {
                if !this.edit_behind_overlay(a, window, cx) {
                    this.copy_selection(cx)
                }
            }))
            .on_action(cx.listener(|this, a: &Cut, window, cx| this.edit_key(a, window, cx)))
            .on_action(cx.listener(|this, a: &Paste, window, cx| this.edit_key(a, window, cx)))
            .on_action(cx.listener(|this, a: &SelectAll, window, cx| this.edit_key(a, window, cx)))
            // What opens an overlay takes the place of the one that is open, or closes it.
            .on_action(cx.listener(|this, _: &ToggleEngineInfo, _, cx| this.toggle_engine_info(cx)))
            .on_action(
                cx.listener(|this, _: &ToggleMenu, _, cx| this.toggle_overlay(Overlay::Menu, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleShortcuts, _, cx| {
                this.toggle_overlay(Overlay::Shortcuts, cx)
            }))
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
            .capture_key_down(cx.listener(|this, event, window, cx| {
                if !this.page_key(event, window, cx) {
                    this.key_after_page(event, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                if !this.close_first(window, cx) {
                    cx.propagate();
                }
            }))
            .on_mouse_move(cx.listener(|this, _, _, cx| this.adopt_native_focus(cx)))
            .children(parts)
            .children(overlay)
            .child(asking::releases(cx))
            // The last child, so that it hears a press whatever it is on.
            .child(stage::presses(cx, Self::pressed))
    }
}
