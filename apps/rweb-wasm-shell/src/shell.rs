//! The shell's driver: starts the page from its boot data, decides what the browser shows, and
//! runs clicks and tasks. It is generic over the [`Mount`] and the runtime's fetcher, so it
//! runs natively in tests exactly as in the browser.
//!
//! Its life is one [`ShellState`], changed only in `Shell::apply`:
//!
//! ```text
//! Idle ──boot──▶ Loading ──element page──▶ Interactive ◀──click / tasks──┐
//!   │               │                          │  └────────────────────────┘
//!   │               └─document, scene, error──▶ Kept (the server's HTML stays)
//!   └─no or bad boot data, wrong location────▶ Kept
//!                                     Interactive ──render error, no page──▶ Broken
//! ```
//!
//! Document pages stay the server's HTML: it is the same document, already laid out, and it
//! works without the shell. Scene pages stay HTML too, with a notice (the shell does not draw
//! scenes yet; see `docs/WEB.md`). Only element pages, which are interactive, are mounted.
//!
//! An element page's renders arrive as view batches (`docs/VIEW.md`): a snapshot, then
//! patches. The shell applies each to its own tree first ([`ViewReader`]); only a batch the
//! tree accepts is replayed on the mount ([`dom::replay`]), so a refused one changes nothing on
//! the page (a notice says why, and the next render is a whole frame).

use std::cell::RefCell;

use rweb_runtime::diag::Diagnostic;
use rweb_runtime::tab::{PageOutput, View};
use rweb_runtime::transport::LocalFuture;
use rweb_runtime::tree::TreeTab;
use rweb_runtime::view::{Shown, ViewBatch, ViewReader};
use rweb_runtime::{BadOrigin, Runtime};
use rweb_view::{BatchKind, Event as ViewEvent, Limits, NodeId, encode_events};

use crate::boot::{BootData, BootError};
use crate::dom;
use crate::mount::Mount;

/// Why the server's HTML stays the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    /// The page has no boot data (an error page).
    NoBootData,
    /// The boot data is not valid, or not for this location.
    BadBootData(BootError),
    /// A document page: its HTML is the page.
    Document,
    /// A 3D scene page: shown as its HTML.
    Scene,
    /// The page could not start (why).
    Failed(String),
}

/// Where the shell is. See the module documentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellState {
    /// Not started.
    Idle,
    /// Loading the page's code.
    Loading,
    /// An element page is mounted and takes clicks.
    Interactive,
    /// The server's HTML stays the page.
    Kept(Kept),
    /// The mounted page can no longer render; its error shows.
    Broken(String),
}

/// What the embedder does next after a click or finished tasks.
#[must_use]
#[derive(Default)]
pub struct Next {
    /// Tasks the page spawned: spawn this on the event loop and call
    /// [`Shell::tasks_finished`] with its output.
    pub tasks: Option<LocalFuture<Vec<Diagnostic>>>,
    /// Where page code asked to navigate (the last, if it asked more than once): a path on
    /// this origin or an absolute URL of another, already checked. A full page load, so the
    /// new page arrives as HTML with its own boot data.
    pub navigate: Option<String>,
}

impl std::fmt::Debug for Next {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Next")
            .field("tasks", &self.tasks.is_some())
            .field("navigate", &self.navigate)
            .finish()
    }
}

/// What moves the shell.
enum Event {
    /// The boot data is good: the load starts.
    Boot,
    /// The boot data cannot start the page.
    Refuse(Kept),
    /// The tab rendered.
    Shown(View<Result<ViewBatch, Diagnostic>>),
}

/// The shell: one tab on the runtime's headless backend, and what shows it.
pub struct Shell<M: Mount> {
    _runtime: Runtime,
    tab: RefCell<TreeTab>,
    state: RefCell<ShellState>,
    /// The mounted page's tree, as the batches built it: what the mount shows.
    reader: RefCell<ViewReader>,
    mount: RefCell<M>,
}

impl<M: Mount> std::fmt::Debug for Shell<M> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shell")
            .field("state", &self.state.borrow())
            .finish_non_exhaustive()
    }
}

impl<M: Mount> Shell<M> {
    /// A shell for a page of `origin` (`https://host[:port]`), on `runtime`, showing in
    /// `mount`.
    pub fn new(runtime: Runtime, origin: &str, mount: M) -> Result<Self, BadOrigin> {
        let tab = runtime.open_tree_tab(origin)?;
        Ok(Self {
            _runtime: runtime,
            tab: RefCell::new(tab),
            state: RefCell::new(ShellState::Idle),
            reader: RefCell::new(ViewReader::default()),
            mount: RefCell::new(mount),
        })
    }

    /// Where the shell is.
    pub fn state(&self) -> ShellState {
        self.state.borrow().clone()
    }

    /// The mount.
    pub fn mount(&self) -> std::cell::Ref<'_, M> {
        self.mount.borrow()
    }

    /// The tab.
    pub fn tab(&self) -> std::cell::Ref<'_, TreeTab> {
        self.tab.borrow()
    }

    /// The mounted page's tree: what the mount shows.
    pub fn tree(&self) -> std::rc::Rc<rweb_view::Tree> {
        self.reader.borrow().tree().clone()
    }

    /// Sets the limits the page's batches are applied with (by default the view format's,
    /// [`Limits::DEFAULT`]). A render past them is not shown.
    pub fn set_view_limits(&self, limits: Limits) {
        self.reader.borrow_mut().set_limits(limits);
    }

    /// Starts the page at `path` (the location's path, without query) from `boot`, the text of
    /// its boot element (`None` when it has none). Only the code is fetched; the props are the
    /// boot data's. Resolves when the page shows or the HTML is kept.
    pub async fn boot(&self, boot: Option<&str>, path: &str) {
        if *self.state.borrow() != ShellState::Idle {
            return;
        }
        let data = match boot {
            None => Err(Kept::NoBootData),
            Some(text) => BootData::parse(text)
                .and_then(|b| b.check_location(path).map(|()| b))
                .map_err(Kept::BadBootData),
        };
        let data = match data {
            Ok(data) => data,
            Err(kept) => {
                self.apply(Event::Refuse(kept));
                return;
            }
        };
        self.apply(Event::Boot);
        let handle = self.tab.borrow().handle().clone();
        handle.open_with_props(path, data.props).await;
        let view = self.tab.borrow_mut().render_view();
        self.apply(Event::Shown(view));
    }

    /// Clicks the element with `data-rweb-id` `id` on the mounted page (the first in document
    /// order) as [`Shell::click_node`] does. Ignored unless the page is interactive.
    pub fn click(&self, id: &str) -> Next {
        if *self.state.borrow() != ShellState::Interactive {
            return Next::default();
        }
        let node = self
            .reader
            .borrow()
            .tree()
            .walk()
            .find(|(_, n, _)| n.props().key() == Some(id))
            .map(|(node, _, _)| node);
        match node {
            Some(node) => self.click_node(node),
            None => {
                let d = Diagnostic::general("view", format!("no element has id `{id}`"));
                self.mount.borrow_mut().show_notice(Some(&d.to_string()));
                Next::default()
            }
        }
    }

    /// Clicks node `node` (an element's `data-rweb-node`) on the mounted page: the click goes to
    /// the page as event bytes, and the render that follows shows. A node no longer in the page,
    /// or one without a handler, runs nothing and shows a notice. Ignored unless the page is
    /// interactive.
    pub fn click_node(&self, node: NodeId) -> Next {
        if *self.state.borrow() != ShellState::Interactive {
            return Next::default();
        }
        let events = encode_events(&[ViewEvent::Click { node }]);
        let clicked = self.tab.borrow_mut().dispatch_events(&events);
        let view = self.tab.borrow_mut().render_view();
        self.apply(Event::Shown(view));
        if let Err(d) = clicked {
            self.mount.borrow_mut().show_notice(Some(&d.to_string()));
        }
        self.next()
    }

    /// The tasks of a [`Next`] finished with `diagnostics` (of tasks that failed): shows the
    /// page as they left it.
    pub fn tasks_finished(&self, diagnostics: Vec<Diagnostic>) -> Next {
        if *self.state.borrow() != ShellState::Interactive {
            return Next::default();
        }
        let view = self.tab.borrow_mut().render_view();
        self.apply(Event::Shown(view));
        if let Some(d) = diagnostics.first() {
            self.mount.borrow_mut().show_notice(Some(&d.to_string()));
        }
        self.next()
    }

    fn next(&self) -> Next {
        let tab = self.tab.borrow();
        let tasks = (tab.queued_tasks() > 0).then(|| tab.tasks_detached());
        // Only requests of the page still shown, resolved against it and checked (https, or
        // http to this machine); the last one wins.
        let navigate = tab
            .handle()
            .take_navigation_requests()
            .pop()
            .map(|t| match t {
                rweb_runtime::nav::NavTarget::Path(p) => p,
                rweb_runtime::nav::NavTarget::External { origin, path } => {
                    format!("{origin}{path}")
                }
            });
        Next { tasks, navigate }
    }

    /// The one place the state changes, and what the mount shows with it.
    fn apply(&self, event: Event) {
        let current = self.state.borrow().clone();
        let mut mount = self.mount.borrow_mut();
        let next = match (current, event) {
            (ShellState::Idle, Event::Boot) => ShellState::Loading,
            (ShellState::Idle, Event::Refuse(kept)) => {
                if let Kept::BadBootData(e) = &kept {
                    mount.show_notice(Some(&e.to_string()));
                }
                ShellState::Kept(kept)
            }
            (state @ (ShellState::Loading | ShellState::Interactive), Event::Shown(view)) => {
                let mounted = state == ShellState::Interactive;
                let next = match view {
                    View::Page {
                        page,
                        output: PageOutput::Element(produced),
                        banner,
                    } => self.show_frame(&mut *mount, mounted, page, produced, banner),
                    View::Page {
                        output: PageOutput::Document(_),
                        ..
                    } if !mounted => ShellState::Kept(Kept::Document),
                    View::Page {
                        output: PageOutput::Scene(_),
                        ..
                    } if !mounted => {
                        mount.show_notice(Some(
                            "This page is a 3D scene, which the web shell does not draw yet.",
                        ));
                        ShellState::Kept(Kept::Scene)
                    }
                    View::Error(e) if !mounted => {
                        let message = e.to_string();
                        mount
                            .show_notice(Some(&format!("This page is not interactive: {message}")));
                        ShellState::Kept(Kept::Failed(message))
                    }
                    View::Blank if !mounted => {
                        ShellState::Kept(Kept::Failed("nothing loaded".into()))
                    }
                    View::Error(e) => {
                        let message = e.to_string();
                        mount.show_error(&message);
                        ShellState::Broken(message)
                    }
                    // A mounted element page turned into another kind of output without a
                    // navigation: it cannot be shown in place.
                    View::Page { .. } | View::Blank => {
                        let message = "the page no longer renders an element".to_owned();
                        mount.show_error(&message);
                        ShellState::Broken(message)
                    }
                };
                if next != ShellState::Interactive {
                    self.reader.borrow_mut().clear();
                }
                next
            }
            // Anything else is late or out of order (a click's render after the page broke):
            // nothing changes.
            (state, _) => state,
        };
        *self.state.borrow_mut() = next;
    }

    /// An element page's render: the batch goes to the tree first, and only an accepted one
    /// reaches the mount.
    fn show_frame(
        &self,
        mount: &mut M,
        mounted: bool,
        page: rweb_runtime::PageId,
        produced: Result<ViewBatch, Diagnostic>,
        banner: Option<rweb_runtime::tab::TabError>,
    ) -> ShellState {
        let snapshot = matches!(&produced, Ok(b) if b.kind == BatchKind::Snapshot);
        let mut reader = self.reader.borrow_mut();
        let (error, refused) = match reader.show(page, produced.as_ref()) {
            Shown::Drawn(applied) => {
                dom::replay(mount, reader.tree(), &applied, snapshot);
                mount.show_notice(banner.as_ref().map(|b| b.to_string()).as_deref());
                return ShellState::Interactive;
            }
            Shown::Kept { error, refused } | Shown::Failed { error, refused } => (error, refused),
        };
        if refused {
            // The tree no longer follows the page's producer: the next render is a whole frame.
            self.tab.borrow_mut().resync_view();
        }
        let message = error.to_string();
        if reader.page() == Some(page) {
            mount.show_notice(Some(&message));
            ShellState::Interactive
        } else if mounted {
            mount.show_error(&message);
            ShellState::Broken(message)
        } else {
            mount.show_notice(Some(&format!("This page is not interactive: {message}")));
            ShellState::Kept(Kept::Failed(message))
        }
    }
}
