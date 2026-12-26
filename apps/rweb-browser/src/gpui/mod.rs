//! The browser window on GPUI (feature `gpui`).
//!
//! [`BrowserWindow`] is the window's root view. It holds the tabs' model ([`Tabs`]) and, per
//! tab, what draws its page: a `DocumentFlow` for documents (kept for the tab's life, so the
//! reader's place survives re-renders), a `Scene3dView` while the page shows a scene, and the
//! tasks that run its navigation and its page tasks on GPUI's foreground executor.
//!
//! # Layout
//!
//! The bar at its edge of the window ([`crate::desks::Desks::bar_edge`]), with the desks, the
//! tabs of the one in front and the button of the menu, and in the rest, from the top, the find row,
//! while find is open, the stage, the comparison of answers and the devtools drawer. On the stage is one
//! square for each tab on screen ([`crate::desks::Desks::on_screen`]). In a square, from the top: its
//! header, with as much as its width has room for ([`crate::header`]): back, forward, reload or stop, the
//! engine's badge, how the page came, the address with the host in bold (of a conversation the badge of its
//! service and its first question), how large its texts are where that is not as usual, how much find found in
//! it, and what is done with the square (the lock, and of several alone, into the bar, away); while the user types an address, what Enter does with it; the
//! permission prompt; what went wrong while a page still shows ([`crate::strip`]); what the page may do; the
//! notice line; the page area; and below a conversation its footer. Where a square is low the page area gives
//! way to those rows, then all but the prompt do, and that scrolls in what is left, with "Deny" in sight; and
//! of a footer the rows that matter less are not there ([`crate::footer`]). The chrome is drawn by the browser
//! only. The page area comes after it and clips what the page draws, its open dialogs, popovers and menus too,
//! and a page's styles have no positioning, so a page cannot draw over the chrome or imitate a prompt there.
//!
//! # The stage
//!
//! [`BrowserWindow::apply_stage`] changes which tabs there are and which are on screen, and has all that
//! hangs on it follow. What the user asks and the links they follow take several such moves, which
//! [`Tabs::launch`] and [`Tabs::follow`] make as one, and what hangs on those follows in the same way. It
//! needs no window and draws nothing, so what a tab does (its navigation, its timers) goes on whether or not
//! it was ever drawn. What draws a page is kept by tab, and found by tab: a method of the window that takes
//! no tab is about the active one.
//!
//! What the pointer drags (a tab, a square, the bar, a gutter) is a state without a window
//! ([`crate::drag`]), as are the moves of the stage that come of it. The window's last child hears where
//! the pointer goes and the release, wherever that is and before anything else, so a drag goes on when
//! what was pressed is not under the pointer any more, or not there. While something is dragged no page
//! hears of the pointer.
//!
//! Of a tab that is closed the window keeps its history, for the user to have it again
//! ([`crate::closed`]). [`BrowserWindow::apply_stage`] notes where its page is scrolled to before that goes,
//! whatever closes it, and loads the page of one that comes back.
//!
//! A window can begin with the desks and tabs that another run of the browser left, and keeps its own for the
//! next one ([`BrowserWindow::with_session`]). A tab that was left waits ([`BrowserTab::waits`]) until
//! [`BrowserWindow::apply_stage`] has it on screen, whatever the move is, and loads then.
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
//! hands the surfaces' events to their tabs ([`Tabs::serve_web`]). While a load has nothing to show,
//! what the window says of it changes with nothing but the time: each tab on screen that waits so has
//! one timer for that, set by the frame that was made last.
//!
//! # HTML pages
//!
//! A tab whose page is HTML holds a web surface of the window's [`WebSurfaces`] (see
//! [`BrowserWindow::with_web`]). Each page area reports where it is on every frame
//! ([`WebSurfaces::place_many`]); web views move only when it or the display's scale changed. On
//! macOS the web views are WebKit views of this window ([`NativeWebViews`], given with
//! [`BrowserWindow::with_native_web_views`]): the service task builds each one waiting for the
//! window, and clicking the browser's own chrome takes the keyboard focus back from them. So does an
//! overlay, which gives it back when it closes.
//! Under a web view the window draws a placeholder naming the page (what shows while an
//! overlay hides it). Without a backend the page area says the page is HTML and this build
//! cannot show it. A blocked page says why ([`crate::trouble`] has the words).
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
//! next one, over that what goes along, and below it a line on who gets what. The header names the service and
//! the first question: a conversation has no address and no history. Each question is a request of its own,
//! which goes on in the bar and behind another desk, and ends with what wanted it. A window that asks nothing
//! has no network for this.
//!
//! The text of the squares beside it can go with a question typed there: the footer has a chip for each,
//! which says whether it does and which the user presses to change that ([`Tabs::press_chip`]). Over the
//! internet nothing of a page goes that they did not pick there. A passage selected in a document can be
//! looked for, or taken to a conversation to be asked about there, with the buttons at it. That picks the
//! passage and nothing else of its page.
//!
//! While several on screen were asked the same, a strip below the stage compares what they answered
//! ([`BrowserWindow::compare_answers`]): by their words, for which nobody is asked, and by a service when
//! the user presses the button for it.
//!
//! # Links
//!
//! A link of a document, of an interactive page or of an answer opens where [`Tabs::follow`] says: in its
//! square, or in another one beside it. Beside it open the results of a search, the links of an answer, and
//! what the user clicks with the middle button or with the secondary key held, or opens with Enter and that
//! key. After these the square they read stays the active one, as that of a search does.
//!
//! # Overlays
//!
//! An overlay of the browser's ([`Overlay`]: the engine popover of the URL bar's badge, the menu, the
//! sheet of shortcuts, the composer, the menu of what the right button was pressed on, the question before
//! it quits) is drawn from the window's root over all the squares, and there is at most one.
//! It has the keyboard from its first frame until it is closed: Tab stays in it, no page hears a key,
//! and nothing a page does takes the focus from it. A click beside it closes it and does nothing else.
//! Then what had the keyboard has it again: something in the page or the web view of the active square, the
//! field of find, an answer to a prompt, a tab in the bar or a button, or an address that was being typed.
//! A command closes it too, before it does anything.
//!
//! A web view is a native view above everything the window draws, so all of them are hidden while
//! the window draws anything over the squares, which what is dragged is too:
//! [`BrowserWindow::overlays`] counts that for [`WebSurfaces::set_overlays`]. A gutter is dragged
//! between the squares and hides none. The permission prompt, the notice line, the find row, the
//! comparison and the devtools drawer are rows beside the page area (they make it smaller, the web view
//! follows),
//! and the context menus of the text fields and the file dialog are native windows, which
//! AppKit puts above the web view itself.
//!
//! # Keys
//!
//! What the user can have the browser do is one list, [`COMMANDS`]: the browser's shortcuts, which are
//! bound in the window's key context, the application's menus on macOS and the sheet of shortcuts are made
//! from it, and the browser's own menu shows a few of it. A command that cannot be done now does nothing,
//! wherever it came from. What one does to a page it does to that of the active tab, and brings that on the
//! stage if the stage is empty.
//!
//! GPUI's view sees every key with the command key before the web view does, so the shortcuts work while a
//! web view has the keyboard focus, whose tab is made the active one first. Cut, copy,
//! paste and select all on an HTML page go on to the menu's edit items, which AppKit sends to
//! the web view. Keys without the command key (typing, arrows, escape) belong to the page.
//!
//! The shortcuts are bound from the one list of keys a page may not bind
//! ([`rweb_view::vocab::RESERVED_KEYS`]), so an interactive page's own keys (`docs/VIEW.md`,
//! section 17) are never one of them. The browser's keys that are not on it are ones no page can name (one
//! with `alt`, a function key, plus, minus and equals, control with Tab or with a key that scrolls), and are
//! taken before any binding: a text field binds two of them on some platforms. A page's key counts only
//! while the page has the focus, and does what a click on its node does. One key of the browser's is on no such list and
//! can be named, `secondary-k` for the composer: it is not bound, and the browser takes it only after the
//! page did not.
//!
//! While something is dragged, Escape gives that up, the commands work, and no other key does anything.
//! A key that a second press undoes is one press however long it is held down.
//!
//! Escape closes one thing at a time, before anything that has the focus hears of it
//! ([`crate::layers::Open::first`] says which): what is dragged is given up, the overlay closes, what the
//! page with the focus has open, find, the comparison, an address being typed. With nothing open it gives the
//! page the keyboard back from a button of the browser's, and else goes on to what has the focus.
//!
//! A document has the focus as soon as it is there and nothing else has. F6 goes from there round the parts
//! of the window ([`crate::around::Part`]), and in the bar the arrows go along the desks and along the tabs,
//! of each of which Tab stops at one. The square with the focus is the active one, also while a button in its
//! header has it, so a command is for that.
//!
//! After everything in the pages Tab goes through the browser's own buttons, which do nothing with the
//! keys that scroll. What the window's fields and pages hold meanwhile stays, an address half typed too.
//!
//! While a dialog, popover or menu of the page is open and the page has the focus, the keys that do
//! something in one (section 18) do that first, before any shortcut: what they do is
//! [`rweb_view::Controls::overlay_key`]'s to say. The window's own shortcuts all hold command or
//! control, or are function keys, and none of those keys does or is, so the way out of a page is always
//! there.

mod about;
mod around;
mod asking;
mod comparison;
mod composer;
mod elsewhere;
mod find;
mod footer;
mod gestures;
mod images;
mod keeping;
mod keys;
mod marks;
mod no_page;
mod overlay;
mod overlays;
pub mod page;
mod quitting;
mod run;
mod scroll;
mod session;
mod site_icons;
mod smoke;
mod stage;
mod standing;
mod stops;
mod text_size;
mod theme;
mod tile;
mod tips;
mod tools;
mod topbar;
mod typed;

use std::cell::RefCell;
use std::collections::HashMap;
use std::mem::Discriminant;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::ai::AskRefused;
use crate::bsp::TileRect;
use crate::tab::{PageOutput, PageView};
#[cfg(feature = "gpui-test")]
use gpui_kit::component::input::TextareaState;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, Context, Entity, EntityInputHandler, FocusHandle, Focusable,
    PathPromptOptions, Pixels, Point, ScrollHandle, SharedString, Subscription, Task, Window, div,
    px,
};
use rweb_3d::gpui::{FetchFuture, ModelSource, Scene3dOptions, Scene3dView};
use rweb_flow::fenwick::ScrollAnchor;
use rweb_flow::gpui::{
    DocumentFlow, DocumentFlowEvent, ScrollLineDown, ScrollLineUp, ScrollPageDown, ScrollPageUp,
    ScrollToBottom, ScrollToTop, TextViews,
};
use rweb_flow::units::Lu;
use rweb_runtime::caps::PromptId;
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::tab::TabError;
use rweb_runtime::transport::LocalFuture;
use rweb_runtime::{PageId, Runtime, TabContext, TabId};
use rweb_webview::surface::SurfaceGeneration;

use crate::about::About;
use crate::ahead::MayGo;
use crate::bsp::StageLayout;
use crate::desks::{DockEdge, MAX_DESKS, StageMove};
use crate::devtools::{Devtools, DevtoolsEvent, bytes_text};
use crate::drag::StageDrag;
use crate::embedder::BrowserEmbedder;
use crate::find::PageFind;
use crate::flight::{Flyer, StageMotion};
use crate::history::{LeftAt, Place};
use crate::layers::{Overlay, covers};
use crate::page::PageFrame;
use crate::press::Presses;
use crate::scroll::Key;
use crate::tab::{BrowserTab, Revision, Slot};
use crate::tabs::Tabs;
use crate::text_size::TextSize;
use crate::urlbar::TypingEvent;
use crate::web::{TabKey, WebSurfaces};

use asking::{Question, Talk};
use comparison::Comparison;
use composer::{Composer, Services};
pub use keeping::window_options;
pub use keys::{
    AskAbout, AskSelection, Back, COMMANDS, CloseTab, Command, CompareAnswers, CopySelection, Cut,
    Dismiss, Find, FocusUrl, Forward, GoToPrompt, Group, KEY_CONTEXT, NewTab, NextPart, OnStage,
    PLAIN_KEYS, Paste, PlainKey, PreviousPart, Quit, Reload, ReopenTab, ScrollBack, ScrollOn,
    SearchOrAsk, SearchSelection, SelectAll, SetLook, SizeText, Stop, ToggleDevtools,
    ToggleEngineInfo, ToggleMenu, ToggleShortcuts, init, menus, shortcut, shortcuts,
};
use overlays::{Held, Rows};
pub use session::WRITE_LATER_AFTER;
use smoke::Smoke;
pub use smoke::SmokeReport;
use standing::Answer;
use stops::Stops;
use theme::Colors;
pub use theme::Look;
pub use tips::TipDrawn;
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
    /// The wait until its load looks different though nothing more of it came, while it is on screen
    /// ([`BrowserWindow::await_look`]).
    look: Option<Task<()>>,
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
    /// Its address while that is not being typed.
    address_focus: FocusHandle,
    /// The answers to what its page asks for, "Deny" first.
    prompt_focus: [FocusHandle; 3],
    /// How far what it asks for is scrolled, where there is little room for that.
    prompt_scroll: ScrollHandle,
    /// What it asked for when it was last drawn, and which of the answers had the focus.
    prompt_seen: Option<(PromptId, Option<usize>)>,
    /// What it asks for that is in sight, in a square at which place, and from when on that was
    /// ([`BrowserWindow::note_prompts`]).
    prompt_since: Option<(PromptId, TileRect, Duration)>,
    /// When the pointer was pressed on one of the answers last.
    prompt_pressed: Duration,
    /// The last of what it asked for of which an answer had the focus.
    prompt_reached: Option<PromptId>,
    /// Its pill in the bar.
    pill_focus: FocusHandle,
    /// What says how large its texts are.
    size_focus: FocusHandle,
    document: Entity<DocumentFlow>,
    /// How large the texts of that view are ([`TabUi::size_document`]).
    document_size: TextSize,
    scene: Option<(TabId, Entity<Scene3dView>)>,
    /// What the tab showed when its page was last drawn: what a find in what is drawn is of.
    drawn: Option<Revision>,
    shown: Option<(TabId, PageId)>,
    /// What stands there where that is no page, by its kind and its navigation.
    instead: Option<(Discriminant<PageView>, u64)>,
    /// What its pages load in: another one once it went to another site.
    lives_in: Option<TabId>,
    /// What went wrong since the page that shows came ([`crate::tab::BrowserTab::strip`]), as last drawn.
    banner: Option<TabError>,
    /// The ground the page says it has ([`crate::tab::PageOutput::ground`]), as last drawn.
    ground: Option<u32>,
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
    /// The place in the document gone back to whose block has not arrived yet: the view is held to it once
    /// that has ([`DocumentFlow::show_at`]), unless the user scrolls or goes to a link before. Moved by
    /// [`TabUi::show_document`].
    awaited: Option<LeftAt>,
    /// Whether an earlier run of the browser left its page where it is shown.
    is_earlier: bool,
    /// How wide the window and its page area were when its page was last drawn ([`TabUi::fit`]).
    widths: Option<(f32, f32)>,
    /// What find found in the interactive page shown, as it is marked there, and where it is in that.
    find: PageFind,
    /// What the browser says where there is no page.
    said: no_page::Said,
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
        self.find = PageFind::default();
        self.awaited = None;
        self.overs.begin();
        self.tips.take();
        self.follow = Follow::default();
    }

    /// Shows the document `output` is in the document view, or adds what is new of the one it shows:
    /// then what the user does in it goes on. A `new_page` starts at its top, or at `restore` once the block
    /// of that is here (all there will be, when it is not `growing`), and is held there as more comes. The
    /// page area is `size` pixels wide and high.
    fn show_document(
        &mut self,
        output: PageOutput,
        new_page: Option<Option<LeftAt>>,
        growing: bool,
        size: (f32, f32),
        cx: &mut App,
    ) {
        let is_new = new_page.is_some();
        if let Some(restore) = new_page {
            self.awaited = restore;
        }
        let awaited = &mut self.awaited;
        self.document.update(cx, |d, cx| {
            if d.flow().viewport_height() == Lu::ZERO {
                // One that was never drawn does not know how long its lines are, and a place is in them.
                d.flow_mut().set_viewport(Lu::px(size.0), Lu::px(size.1));
            }
            match output {
                PageOutput::Document(doc) => {
                    d.set_document(doc, cx);
                }
                PageOutput::More(blocks) => d.append(blocks, cx),
                // No text: each has a view of its own.
                PageOutput::Scene(_) | PageOutput::Element(_) => return,
            }
            if is_new {
                // No match of the page before is one of this, though both may have the same block.
                d.find_to(None, cx);
                // The keyboard begins at the top too, also where the page before had the same links.
                d.leave_link(cx);
                let theme = d.flow().theme().clone();
                d.show_at(ScrollAnchor::default(), theme, cx);
            } else if d.flow().scroll_offset() != Lu::ZERO || d.keyboard_link_target().is_some() {
                *awaited = None;
            }
            let here = d.flow().block_count();
            if let Some(left) = awaited.take_if(|left| left.anchor.block < here || !growing) {
                // It is a place in the lines there were at the size it was left at.
                d.show_at(left.anchor, theme::of_document(left.text_size), cx);
            }
        });
    }

    /// Its page area is `page` pixels wide now, in a window that is `window` wide. When that is another width
    /// the user goes on from the line they read. But a window can get another width by itself as the browser
    /// starts, as one that fills the screen does only once it is open: then a page that an earlier run left at a
    /// place is where that is in the new width.
    fn fit(&mut self, window: f32, page: f32, growing: bool, cx: &mut App) {
        let was = self.widths.replace((window, page));
        let by_itself = |was: f32| was != window && self.is_earlier;
        if was.is_some_and(|was| was != (window, page) && !by_itself(was.0)) {
            self.document.update(cx, |d, _| {
                // What the user waits for still comes.
                if !growing || !d.is_on_its_way() {
                    d.stay();
                }
            });
        }
    }

    /// Where the page shown is scrolled to, as far as that is kept when the browser quits. Of one that is on
    /// its way to the place it was left at that is this place.
    fn place(&self, cx: &App) -> Place {
        let (anchor, text_size) = match (&self.scrolls, &self.awaited) {
            (Some(scrolls), _) => scrolls.place(),
            (None, Some(awaited)) => (awaited.anchor, awaited.text_size),
            (None, None) => self.place_in_document(cx),
        };
        Place::Document(anchor, text_size)
    }

    /// Where the reader of the document view is, and at which size of its texts that is a place.
    fn place_in_document(&self, cx: &App) -> (ScrollAnchor, TextSize) {
        let (anchor, theme) = self.document.read(cx).place();
        (anchor, theme::size_of(theme))
    }

    /// Where the reader of the page shown is, as its history entry keeps it: `page`, if that is an
    /// interactive one. Of a page on its way it is the same place.
    fn left_at(&self, page: Option<&PageFrame>, cx: &App) -> LeftAt {
        match (&self.scrolls, &self.awaited) {
            (Some(scrolls), _) => scrolls.left_at(page),
            (None, Some(awaited)) => awaited.clone(),
            (None, None) => {
                let (anchor, text_size) = self.place_in_document(cx);
                LeftAt {
                    anchor,
                    text_size,
                    spot: None,
                }
            }
        }
    }

    /// Whether the page area shows a document: that of a page, or a conversation.
    fn shows_document(&self) -> bool {
        let of_page = self.shown.is_some() && self.scrolls.is_none() && self.scene.is_none();
        of_page || self.talk.is_some()
    }

    /// Whether `handle` is that of something its page shows, or of what the browser says where there is
    /// none.
    fn holds(&self, handle: &FocusHandle, cx: &App) -> bool {
        self.focus.has(handle)
            || self.shown.is_none() && self.said.has(handle)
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
    fn focus_returned(&mut self, window: &Window, cx: &App) {
        self.said.focus_returned(window);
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
    /// The row of find, with that field and the buttons beside it.
    find_focus: FocusHandle,
    /// Where find goes once the frame is drawn that says where things are ([`BrowserWindow::go`]).
    find_goes: Vec<find::Goes>,
    /// What assistive technology is told of what find found.
    find_told: find::Telling,
    devtools: Devtools,
    look: Look,
    /// The window's root.
    focus: FocusHandle,
    /// The next frame gives the active square the focus ([`BrowserWindow::settle_focus`]).
    refocus: bool,
    /// The user asked for something that they go on in, and not only for a move of the stage: find gives
    /// the focus up for that.
    leaves_find: bool,
    /// What had the focus when the last frame was made.
    seen: Option<FocusHandle>,
    /// That was a button beside the field of find.
    seen_in_find: bool,
    /// The key that goes through the window now ([`BrowserWindow::key_first`]).
    key_now: keys::KeyNow,
    /// What has it since, where the window or a command moved it after that frame.
    seen_since: Option<FocusHandle>,
    scene_options: Scene3dOptions,
    cookies: Option<CookieJar>,
    native: Option<Rc<dyn NativeWebViews>>,
    /// How wide the window was when the stage was last told ([`BrowserWindow::fit`]).
    width: Option<f32>,
    /// What the user drags over the stage.
    drag: StageDrag,
    /// What else is known of the pointer.
    pointer: gestures::Pointer,
    /// The tips of the browser's buttons.
    tips: tips::Tips,
    /// The browser's overlay that is open ([`BrowserWindow::set_overlay`]).
    overlay: Option<Overlay>,
    /// What holds all of that overlay. Another one has another.
    overlay_focus: FocusHandle,
    /// What had the keyboard when it opened.
    held: Option<Held>,
    /// What lay over the squares is gone and they moved: no web view is in its place before the next
    /// frame ([`BrowserWindow::uncover`]).
    unplaced: bool,
    /// The rows of the menu or of the sheet of shortcuts, while that is open.
    rows: Rows,
    /// The key that went down last and when it came last, until one is released, where the platform tells that.
    down: Option<(String, Duration)>,
    /// When the window was made: all that moves is by the time since ([`BrowserWindow::clock`]).
    began: Instant,
    /// Where the squares go, as of the last frame ([`BrowserWindow::stage_layout`]).
    layout: StageLayout,
    /// The stage that is on. Of another one, the squares have their places at once.
    stage_was: Option<stage::StageWas>,
    /// Everything that moves on it, and between it and the bar.
    motion: StageMotion,
    /// The tabs that begin to fly with the next frame.
    flyers: Vec<Flyer>,
    /// The searches and AI services the user can ask.
    services: Services,
    /// What several of these answered to one question.
    comparison: Comparison,
    /// Where the left button of the pointer was let go last ([`asking::releases`]).
    released: Option<Point<Pixels>>,
    /// Which presses of it are for what is there ([`asking::first_presses`]).
    presses: Presses,
    /// The links of answers of which the user saw where they lead, with their tabs, when they pressed a button
    /// of the pointer or a key last ([`BrowserWindow::link_pressed`]).
    told_links: Vec<(TabKey, String)>,
    /// The one that they pressed before they were told where it leads, and its tab: they are told now, until
    /// they press something else.
    pressed_link: Option<(TabKey, String)>,
    /// Where the bar and its pills were ([`BrowserWindow::bar_places`]): written as they are drawn.
    places: Rc<RefCell<BarPlaces>>,
    /// How far the row of pills is scrolled.
    bar_scroll: ScrollHandle,
    /// What it was last scrolled for.
    in_sight: Option<topbar::InSight>,
    /// The focus of each desk in the bar.
    desk_focus: [FocusHandle; MAX_DESKS],
    /// The row of pills as the last frame made it.
    row_was: topbar::Row,
    /// Whether the pointer is on the bar, and on which pill.
    is_on_bar: bool,
    pill_pointed: Option<TabKey>,
    /// How wide the pills stay until it left ([`BrowserWindow::hold_pills`]).
    pill_held: Option<f32>,
    /// What it keeps from one run to the next, if anything ([`BrowserWindow::with_file`]).
    keeping: Option<keeping::Keeping>,
    /// The same of the desks and tabs ([`BrowserWindow::with_session`]).
    session: Option<session::Session>,
    quitting: quitting::Quitting,
    /// What the keyboard goes through in what the engine badge says, while that is open.
    stops: Stops,
    /// What is in the composer, from the first frame that shows it, and while something is typed in it
    /// that the user left.
    composer: Option<Composer>,
    smoke: Option<Smoke>,
    /// The icons of the sites in the pills ([`BrowserWindow::with_site_icons`]).
    site_icons: site_icons::Icons,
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
        let find_input = cx.new(|cx| InputState::new(window, cx));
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
        // The release of a key is another window's then. And the user may have been where the system's
        // settings are: not every system tells of a change.
        let activation = cx.observe_window_activation(window, |w, window, cx| {
            w.down = None;
            if window.is_window_active() {
                gpui_kit::base::apply_system_reduce_motion(cx);
            } else {
                // The user is elsewhere, wherever the pointer still is.
                w.button_tip_sent_away(cx);
            }
        });
        let subscriptions = vec![
            cx.subscribe_in(&find_input, window, Self::on_find_event),
            keys,
            activation,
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
            find_focus: cx.focus_handle(),
            find_goes: Vec::new(),
            find_told: find::Telling::default(),
            devtools: Devtools::Closed,
            look: Look::default(),
            focus: cx.focus_handle(),
            refocus: false,
            leaves_find: false,
            seen: None,
            seen_since: None,
            seen_in_find: false,
            key_now: keys::KeyNow::default(),
            scene_options: Scene3dOptions::default(),
            cookies: None,
            native: None,
            width: None,
            drag: StageDrag::default(),
            pointer: gestures::Pointer::default(),
            tips: tips::Tips::default(),
            overlay: None,
            overlay_focus: cx.focus_handle(),
            held: None,
            unplaced: false,
            rows: Rows::default(),
            down: None,
            began: cx.background_executor().now(),
            presses: Presses::default(),
            told_links: Vec::new(),
            pressed_link: None,
            layout: StageLayout::default(),
            stage_was: None,
            motion: StageMotion::default(),
            flyers: Vec::new(),
            places: Rc::default(),
            bar_scroll: ScrollHandle::new(),
            in_sight: None,
            desk_focus: [(); MAX_DESKS].map(|()| cx.focus_handle().tab_index(1)),
            row_was: topbar::Row::default(),
            is_on_bar: false,
            pill_pointed: None,
            pill_held: None,
            keeping: None,
            session: None,
            quitting: quitting::Quitting::new(window, cx),
            services: Services::default(),
            comparison: Comparison::new(cx),
            released: None,
            stops: Stops::default(),
            composer: None,
            smoke: None,
            site_icons: site_icons::Icons::default(),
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
    /// whenever it changes. When one goes and the squares move, it counts until the next frame.
    pub fn overlays(&self) -> usize {
        covers(self.overlay.as_ref(), &self.drag) + usize::from(self.unplaced)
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
                tab.set_notice(format!("The web inspector did not open: {e}."));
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

    /// The text field of one line that node `node` of the active tab's page is.
    #[cfg(feature = "gpui-test")]
    pub fn text_line(&self, node: rweb_view::NodeId) -> Option<Entity<InputState>> {
        self.ui.get(&self.active_id())?.inputs.line_of(node)
    }

    /// The text field of several lines that node `node` of the active tab's page is.
    #[cfg(feature = "gpui-test")]
    pub fn text_area(&self, node: rweb_view::NodeId) -> Option<Entity<TextareaState>> {
        self.ui.get(&self.active_id())?.inputs.lines_of(node)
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
    /// history entry will keep, in the page's own lengths, whatever the size of its text is.
    pub fn page_scroll(&self) -> Option<ScrollAnchor> {
        self.page_scroll_of(self.active_id())
    }

    /// Where the interactive page of tab `id` is scrolled to, on whatever desk the tab is.
    pub fn page_scroll_of(&self, id: TabKey) -> Option<ScrollAnchor> {
        let page = self.ui.get(&id)?.scrolls.as_ref()?;
        Some(page.place().0)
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
            // The first frame that shows it has it as large as the tab's texts are.
            let document_size = TextSize::NORMAL;
            let theme = theme::of_document(document_size);
            let document = cx.new(|cx| DocumentFlow::with_theme(theme, window, cx));
            let read = cx.subscribe(
                &document,
                move |this, _, ev: &DocumentFlowEvent, cx| match ev {
                    DocumentFlowEvent::LinkClicked { href, split } => {
                        this.link_pressed(id, href, *split, cx)
                    }
                    DocumentFlowEvent::LinkHovered { href } => {
                        this.link_hovered(id, href.clone(), cx)
                    }
                    DocumentFlowEvent::FindUpdated(_) => this.document_searched(id, cx),
                    DocumentFlowEvent::MenuAsked { position, link } => {
                        let about = match link {
                            Some(href) => About::Link {
                                tab: id,
                                href: href.clone(),
                            },
                            None => About::Page(id),
                        };
                        this.show_about(about, *position, cx)
                    }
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
                    address_focus: cx.focus_handle().tab_index(1).tab_stop(true),
                    prompt_focus: [(); 3].map(|()| cx.focus_handle().tab_index(1).tab_stop(true)),
                    prompt_scroll: ScrollHandle::new(),
                    prompt_seen: None,
                    prompt_since: None,
                    prompt_pressed: Duration::ZERO,
                    prompt_reached: None,
                    pill_focus: cx.focus_handle().tab_index(1),
                    size_focus: cx.focus_handle().tab_stop(true),
                    document,
                    document_size,
                    scene: None,
                    drawn: None,
                    shown: None,
                    instead: None,
                    lives_in: None,
                    banner: None,
                    ground: None,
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
                    is_earlier: false,
                    widths: None,
                    find: PageFind::default(),
                    said: no_page::Said::new(cx),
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
    }

    /// Opens the tab that was closed last again, if there is one: where it was, with its history, and
    /// loading the page it showed.
    pub fn reopen_tab(&mut self, cx: &mut Context<Self>) {
        self.set_overlay(None, cx);
        if let Some(mv) = self.tabs.to_reopen() {
            // It is the move for the tab closed last, which is never refused.
            let _ = self.apply_stage(mv, cx);
        }
    }

    /// Makes tab `index` active, alone on the stage unless it is a square there already.
    pub fn select_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        self.set_overlay(None, cx);
        if let Some(mv) = self.tabs.to_select(index) {
            let _ = self.apply_stage(mv, cx);
        }
        cx.notify();
    }

    /// The pointer was pressed on a row of the browser's, and on nothing in it that takes the focus:
    /// that stays where it is.
    fn chrome_pressed(&mut self, window: &mut Window, _: &mut Context<Self>) {
        window.prevent_default();
    }

    /// Whether a button of the browser's has the focus: something has, and it is neither what stands for
    /// the window or a square, nor in a page, nor one of the browser's fields.
    fn is_on_button(&self, window: &Window, cx: &App) -> bool {
        let in_tab = |ui: &TabUi| {
            ui.square_focus.is_focused(window)
                || ui.focused(window, cx).is_some()
                || has_focus(&ui.url, window, cx)
        };
        window.focused(cx).is_some()
            && !self.focus.is_focused(window)
            && !self.find_focus.is_focused(window)
            && !has_focus(&self.find_input, window, cx)
            && !self.is_in_menu(window)
            && !self.ui.values().any(in_tab)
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
        self.focus_is_placed();
        self.call_down(id);
        let (Some(tab), Some(ui)) = (self.tabs.tab_mut(id), self.ui.get(&id)) else {
            return;
        };
        let current = tab.asked().map(|a| a.url()).unwrap_or_default();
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
            // The user may go on typing when the field has the focus again. What ends that is a key
            // ([`BrowserWindow::close_first`]) or a press beside it ([`gestures`]).
            InputEvent::Blur | InputEvent::Focus => {}
        }
        cx.notify();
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

    // --- Devtools -------------------------------------------------------------------------

    /// Shows or hides devtools.
    pub fn toggle_devtools(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.devtools.apply(DevtoolsEvent::Toggle);
        cx.notify();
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
        // The one time of this frame.
        let now = self.clock(cx);
        self.begin_tips(now);
        // Which squares show depends on it, and what a question goes with on those.
        self.fit(window, cx);
        self.ensure_ui(window, cx);
        self.ensure_composer(window, cx);
        self.watch_window(window, cx);
        self.watch_session(cx);
        self.over_ground(window, |drag, ground| drag.look_again(ground));
        self.look_at_answers();
        self.settle_stage(now, window, cx);
        self.settle_comparison(window, cx);
        self.settle_focus(window, cx);
        // Before anything around them, for a page is made by a function that calls itself for each level
        // of it: what is on the stack meanwhile is little.
        let pages = self.render_pages(now, window, cx);
        self.render_window(pages, now, window, cx)
    }
}

impl BrowserWindow {
    /// All of the window, with these `pages` in their squares, as it is at `now`.
    fn render_window(
        &mut self,
        pages: Vec<(TabKey, AnyElement)>,
        now: Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let edge = self.tabs.desks().bar_edge();
        let stage = self.render_stage(pages, now, window, cx);
        self.sync_site_icons(window, cx);
        let bar = self.render_bar(now, window, cx);
        let rest = div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .children(self.render_find(window, cx))
            .child(stage)
            .children(self.render_comparison(window, cx))
            .children(self.render_devtools(now, window, cx))
            .into_any_element();
        let parts = match edge {
            DockEdge::Top | DockEdge::Left => [bar, rest],
            DockEdge::Bottom | DockEdge::Right => [rest, bar],
        };
        // A tab on its way is over the squares, and under what the user opened or drags.
        let mut over = self.render_cards(now, window, cx);
        over.extend(self.render_overlay(window, cx));
        // The buttons of that have tips too, and what is under it hears nothing of the pointer.
        over.push(self.render_tip(now, window, cx));
        over.extend(self.render_drag(window));
        if self.motion.is_moving(now) {
            window.request_animation_frame();
        }
        // What this frame leaves out may be what has the focus.
        self.seen = window.focused(cx);
        self.seen_since = None;
        self.seen_in_find = self.find_focus.contains_focused(window, cx);
        if !self.focus.is_focused(window) {
            cx.on_next_frame(window, |this, window, cx| this.bring_focus_back(window, cx));
        }
        self.render_root(edge, parts, over, cx)
    }
}

impl BrowserWindow {
    /// All of the window: the bar and the rest as `parts` in their order, what lies `over` them, and what the
    /// window hears.
    fn render_root(
        &mut self,
        edge: DockEdge,
        parts: [AnyElement; 2],
        over: Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = self.colors();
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
                    // With an empty stage the active tab is one in the bar, which is not known to the user.
                    if let Some(id) = this.front() {
                        this.close_tab_of(id, window, cx);
                    }
                })
            }))
            .on_action(cx.listener(|this, a: &ReopenTab, window, cx| {
                this.command(a, window, cx, |this, _, cx| this.reopen_tab(cx))
            }))
            .on_action(cx.listener(|this, a: &Reload, window, cx| {
                this.travel_command(a, window, cx, Self::reload)
            }))
            .on_action(cx.listener(|this, a: &Stop, window, cx| {
                this.command(a, window, cx, |this, _, cx| this.stop(cx))
            }))
            .on_action(cx.listener(|this, a: &Back, window, cx| {
                this.travel_command(a, window, cx, Self::back)
            }))
            .on_action(cx.listener(|this, a: &Forward, window, cx| {
                this.travel_command(a, window, cx, Self::forward)
            }))
            .on_action(cx.listener(|this, a: &FocusUrl, window, cx| {
                this.page_command(a, window, cx, Self::focus_url)
            }))
            .on_action(cx.listener(|this, a: &Find, window, cx| {
                this.page_command(a, window, cx, Self::open_find)
            }))
            .on_action(cx.listener(|this, a: &SizeText, window, cx| {
                this.page_command(a, window, cx, |this, window, cx| {
                    this.step_text_size(a.0, window, cx)
                })
            }))
            .on_action(cx.listener(|this, a: &ToggleDevtools, window, cx| {
                this.command(a, window, cx, Self::toggle_devtools)
            }))
            .on_action(cx.listener(|this, a: &GoToPrompt, window, cx| {
                this.command(a, window, cx, Self::focus_prompt)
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
            .on_action(cx.listener(|this, a: &SetLook, window, cx| {
                this.command(a, window, cx, |this, _, cx| this.set_look(a.0, cx))
            }))
            .on_action(
                cx.listener(|this, _: &AskAbout, window, cx| this.ask_about_focus(window, cx)),
            )
            .on_action(cx.listener(|this, a: &OnStage, window, cx| this.on_stage(a.0, window, cx)))
            .on_action(cx.listener(|this, a: &CopySelection, window, cx| this.edit(a, window, cx)))
            .on_action(cx.listener(|this, a: &Cut, window, cx| this.edit(a, window, cx)))
            .on_action(cx.listener(|this, a: &Paste, window, cx| this.edit(a, window, cx)))
            .on_action(cx.listener(|this, a: &SelectAll, window, cx| this.edit(a, window, cx)))
            // What opens an overlay takes the place of the one that is open, or closes it.
            .on_action(cx.listener(|this, _: &ToggleEngineInfo, _, cx| this.toggle_engine_info(cx)))
            .on_action(cx.listener(|this, _: &ToggleMenu, _, cx| {
                this.adopt_native_focus(cx);
                this.toggle_overlay(Overlay::Menu, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleShortcuts, _, cx| {
                this.adopt_native_focus(cx);
                this.toggle_overlay(Overlay::Shortcuts, cx)
            }))
            .on_action(
                cx.listener(|this, _: &NextPart, window, cx| this.go_round(true, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &PreviousPart, window, cx| this.go_round(false, window, cx)),
            )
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
            .capture_key_down(cx.listener(Self::key_down))
            .capture_key_up(cx.listener(|this, _, _, _| this.down = None))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                if !this.close_first(window, cx) {
                    cx.propagate();
                }
            }))
            .on_mouse_move(cx.listener(|this, _, _, cx| this.adopt_native_focus(cx)))
            // The first child, so that nothing hears a press before it.
            .child(asking::first_presses(cx))
            .children(parts)
            .children(over)
            .child(stage::when_placed(cx))
            .child(asking::releases(cx))
            // The last child, so that it hears of the pointer whatever that is on.
            .child(gestures::ears(cx))
    }
}
