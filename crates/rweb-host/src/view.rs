//! The drawing side of a page's view batches (`docs/VIEW.md`): a [`ViewReader`] keeps the
//! retained [`Tree`] the batches build, with the user's side of its controls ([`Controls`]),
//! and is the one place that decides what is shown when a batch cannot be. Only bytes reach it
//! (a batch's encoding), whoever produced them: a guest or a server.

use std::rc::Rc;
use std::time::Duration;

use rweb_view::{Action, Applied, BatchKind, ControlError, Controls, Event, Limits, Tree};

use crate::PageId;
use crate::diag::Diagnostic;

/// One render of an element page, as the view format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ViewBatch {
    /// The producer it came from. A new page instance (a navigation, a reload, back or forward,
    /// a page shown again after an error) and a producer that resynced get a new one.
    pub instance: u64,
    /// Its place in that producer's batches: the snapshot is 0, each patch one more.
    pub seq: u64,
    /// A snapshot or a patch.
    pub kind: BatchKind,
    /// The batch's bytes.
    pub bytes: Vec<u8>,
}

/// Where a reader's tree came from: the page, and the producer and batch that last changed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ReadAt {
    page: PageId,
    instance: u64,
    seq: u64,
}

/// What a reader shows after [`ViewReader::show`].
#[derive(Debug)]
pub enum Shown {
    /// The batch was applied: draw the tree. What it changed, for a reader that mirrors the
    /// tree elsewhere (a DOM).
    Drawn(Applied),
    /// The render cannot be shown, and the tree still holds the last good frame of the same
    /// page: draw it, with the error as a banner.
    Kept {
        /// Why.
        error: Diagnostic,
        /// Whether the reader refused the producer's batch (rather than the producer failing to
        /// make one): the producer must then send a whole snapshot, since the tree no longer follows it.
        refused: bool,
    },
    /// Nothing of this page can be shown (its first frame cannot): the error view. The tree is
    /// now empty.
    Failed {
        /// Why.
        error: Diagnostic,
        /// As in [`Shown::Kept`].
        refused: bool,
    },
}

/// The drawing side of an element page: the retained tree the batches build, and the one place
/// that decides what is shown when a batch cannot be (see [`ViewReader::show`]).
///
/// The tree is behind an [`Rc`] so a frame handed out for drawing ([`ViewReader::tree`]) costs
/// nothing; a batch applied while a frame is still held copies the tree first.
#[derive(Debug)]
pub struct ViewReader {
    tree: Rc<Tree>,
    /// The user's side of the tree's controls: every batch reaches the tree through them.
    controls: Controls,
    at: Option<ReadAt>,
    limits: Limits,
}

impl Default for ViewReader {
    fn default() -> Self {
        Self::new(Limits::DEFAULT)
    }
}

impl ViewReader {
    /// An empty reader whose batches are applied with `limits`.
    pub fn new(limits: Limits) -> Self {
        Self {
            tree: Rc::new(Tree::new()),
            controls: Controls::new(),
            at: None,
            limits,
        }
    }

    /// A reader of page `page` that starts from a frame the user may already have changed:
    /// `tree`, shown before the page's logic ran, and `controls`, the user's side of it
    /// (in [`rweb_view::Phase::Waiting`]). The page's first snapshot is applied over them as
    /// any snapshot is (what the user changed stays), and [`ViewReader::takeover`] then gives
    /// the reports due.
    pub fn from_frame(page: PageId, tree: Rc<Tree>, controls: Controls, limits: Limits) -> Self {
        Self {
            tree,
            controls,
            at: Some(ReadAt {
                page,
                instance: u64::MAX,
                seq: 0,
            }),
            limits,
        }
    }

    /// The user's side of the tree's controls: what each control shows.
    pub fn controls(&self) -> &Controls {
        &self.controls
    }

    /// Carries out what the user did on the tree shown ([`Controls::act`]): returns the
    /// events to send the page.
    pub fn act(&mut self, action: Action) -> Result<Vec<Event>, ControlError> {
        self.controls.act(&self.tree, action, &self.limits)
    }

    /// [`ViewReader::act`] for what waited for the page to run ([`Controls::act_late`]).
    pub fn act_late(&mut self, action: Action) -> Result<Vec<Event>, ControlError> {
        self.controls.act_late(&self.tree, action, &self.limits)
    }

    /// The reader's clock says `now` ([`Controls::tick`]): returns the report that is due.
    pub fn tick(&mut self, now: Duration) -> Vec<Event> {
        self.controls.tick(&self.tree, now)
    }

    /// When the report that waits is due, on the same clock ([`Controls::next_report`]).
    pub fn next_report(&self) -> Option<Duration> {
        self.controls.next_report(&self.tree)
    }

    /// The page's logic takes over the frame shown ([`Controls::takeover`]): returns the
    /// reports due, once.
    pub fn takeover(&mut self) -> Vec<Event> {
        self.controls.takeover(&self.tree)
    }

    /// Carries `controls`, the user's side of a frame shown before the page's logic ran
    /// ([`Controls::waiting`]), over to the tree shown now, the page's first frame: the tree's
    /// snapshot is applied through them as any snapshot is, so what the user changed stays
    /// where the node and its kind did. The tree is the same one after it, with the templates its
    /// producer goes on using, which no snapshot of a tree holds. On error nothing changes.
    pub fn carry_over(&mut self, mut controls: Controls) -> Result<(), rweb_view::Error> {
        let bytes = self.tree.snapshot();
        controls.apply(&mut Tree::new(), BatchKind::Snapshot, &bytes, &self.limits)?;
        self.controls = controls;
        Ok(())
    }

    /// The limits batches are applied with.
    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// Sets the limits later batches are applied with.
    pub fn set_limits(&mut self, limits: Limits) {
        self.limits = limits;
    }

    /// The tree: the last good frame, or empty.
    pub fn tree(&self) -> &Rc<Tree> {
        &self.tree
    }

    /// The page the tree shows, while it shows one.
    pub fn page(&self) -> Option<PageId> {
        self.at.map(|a| a.page)
    }

    /// Forgets the tree: what the page area shows is no longer an element page.
    pub fn clear(&mut self) {
        self.at = None;
        self.controls.clear();
        if !self.tree.is_empty() {
            self.tree = Rc::new(Tree::new());
        }
    }

    /// Shows what a render of page `page` produced: applies the batch, or decides what stays.
    ///
    /// - A snapshot replaces the tree.
    /// - A patch applies only to the tree of the same page, producer and the batch just before
    ///   it (a generation guard: a batch out of order is refused, never applied to the wrong
    ///   tree).
    /// - A batch the tree refuses leaves it as it was.
    ///
    /// When a render cannot be shown (the producer failed, or the batch is refused), the last
    /// good frame stays if it is of the same page ([`Shown::Kept`]); otherwise the page has no
    /// frame to show ([`Shown::Failed`]) and the tree is emptied.
    pub fn show(&mut self, page: PageId, produced: Result<&ViewBatch, &Diagnostic>) -> Shown {
        let batch = match produced {
            Ok(b) => b,
            Err(d) => return self.not_shown(page, d.clone(), false),
        };
        let at = ReadAt {
            page,
            instance: batch.instance,
            seq: batch.seq,
        };
        if self.page() != Some(page) {
            // Another page's controls are not this one's.
            self.controls.clear();
        }
        let result = match batch.kind {
            BatchKind::Snapshot => {
                let mut fresh = Tree::new();
                let applied = self.controls.apply(
                    &mut fresh,
                    BatchKind::Snapshot,
                    &batch.bytes,
                    &self.limits,
                );
                if applied.is_ok() {
                    self.tree = Rc::new(fresh);
                }
                applied
            }
            BatchKind::Patch => {
                let follows = self.at.is_some_and(|a| {
                    a.page == page && a.instance == batch.instance && a.seq + 1 == batch.seq
                });
                if !follows {
                    let error = Diagnostic::general(
                        "view",
                        "a patch arrived that does not follow the frame shown",
                    );
                    return self.not_shown(page, error, true);
                }
                self.controls.apply(
                    Rc::make_mut(&mut self.tree),
                    BatchKind::Patch,
                    &batch.bytes,
                    &self.limits,
                )
            }
        };
        match result {
            Ok(applied) => {
                self.at = Some(at);
                Shown::Drawn(applied)
            }
            Err(e) => {
                let error = Diagnostic::general("view", format!("the page cannot be drawn: {e}"));
                self.not_shown(page, error, true)
            }
        }
    }

    fn not_shown(&mut self, page: PageId, error: Diagnostic, refused: bool) -> Shown {
        if self.page() == Some(page) {
            Shown::Kept { error, refused }
        } else {
            self.clear();
            Shown::Failed { error, refused }
        }
    }
}
