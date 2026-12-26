//! Which tabs the window has, on which desk, and which of them are squares on its stage: the
//! state ([`Desks`]) and the one function that changes it ([`Desks::apply`]).
//!
//! A desk is an ordered list of tabs, some of which are on its stage as squares, at most
//! [`MAX_STAGE_TILES`]; the others are docked in the bar. Where the squares are is the desk's tree
//! ([`crate::bsp`]): a tab is on the stage when it is in the tree, and nothing else says so.
//!
//! # What always holds
//!
//! - The desk in front has a tab. One that has none yet gets an empty one when it comes to the
//!   front, and closing the last one leaves an empty one.
//! - One tab of a desk is active. While there are squares on the stage, it is one of them.
//! - A tab is on one desk, and its key is never used again.
//!
//! # Moves
//!
//! Whatever the user or a page does to the stage is a [`StageMove`]. One that cannot be done
//! changes nothing and says why ([`StageRefused`]); one that is done says what the window has to
//! carry out ([`StageEffect`]): what flies, which tabs came and went, what a tab has to load.
//!
//! What a short gesture means (a click on a tab in the bar, a double click on a square's header, a key
//! for either) depends on what is on the stage: [`Desks::to_show`] and those after it say which move
//! it is.
//!
//! No move closes a tab but [`StageMove::Close`]. [`StageMove::Reopen`] has one that was closed again,
//! which is another tab in its place, with a key of its own: what is still held of the closed one, by its
//! key, is not taken for the new one's. [`StageMove::MoveToDesk`] takes a tab to the bar of another desk:
//! it is the same tab there, and the desk it left is as if the tab was closed.
//!
//! What a locked square opens is locked from the start: where that leads, and what it shows, can say what
//! the square held.
//!
//! # Where a square comes
//!
//! A tab that the user puts on a side of a square goes there. One for which nobody says where is split from
//! the active square, but on a stage of at least [`WIDE_PX`] that has two side by side it is a third column.
//!
//! When a square comes on a full stage, the one that has been on it for longest is docked for it
//! ([`StageEffect::AutoDocked`]): never the active one, nor the one it is put beside. The new one takes
//! the very place of that when nobody says where, so the others stay as they are.
//! [`Desks::would_dock`] says which it will be.
//!
//! # What is remembered
//!
//! A desk remembers its stage when all but one of several squares go at once: one has it alone
//! ([`StageMove::Solo`]), or a new tab does ([`StageMove::OpenGroup`]). [`Desk::before`] is how it was then,
//! as long as there is one square, whichever that is, or none. [`StageMove::Spread`] puts it back, and so
//! does closing the only square, unless another one had the stage alone right before that: then this one has
//! it again. With several squares there again it is forgotten, and a tab that is closed is taken out of it.
//!
//! A docked tab remembers the stage it was taken from last. [`StageMove::BringBack`] puts it where it stood
//! there, on the same side of the same squares and with the same share of the room, unless a square is on
//! the stage that was not then: that may stand in its place.
//!
//! What a narrow window showed of a stage is remembered with it.
//!
//! # Another window with the same desks
//!
//! [`Desks::described`] says what there is without a key, so that it can be kept, and [`Desks::have_again`]
//! has desks that are what was described, or as near to that as desks can be.
//!
//! # What is on screen
//!
//! [`Desks::on_screen`]: the squares of the desk in front, and in a narrow window only those its
//! [`MobileStageMode`] shows. What is drawn, whose web view shows, what is fetched ahead for the pointer, what
//! find looks through and what may be read across squares all follow it.

mod described;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use crate::bsp::{
    BspNode, DropAction, MAX_STAGE_TILES, SplitAxis, SplitSide, StageFrameMode, StageLayout,
    TileRect, spatial_neighbor, split_ratio,
};
use crate::tab::PageLink;
use crate::web::TabKey;

pub use described::{Described, DescribedDesk, DescribedTab, MAX_DESCRIBED, TextOf};

/// How many desks a window starts with.
pub const DEFAULT_DESKS: usize = 3;

/// The most desks a window has.
pub const MAX_DESKS: usize = 9;

/// The share of the room a search square keeps when a result opens beside it.
pub const SEARCH_SHARE: f32 = 0.44;

/// The widest a window is narrow, in pixels.
pub const NARROW_PX: f32 = 740.0;

/// The least width of a stage on which three squares are three columns, in pixels.
pub const WIDE_PX: f32 = 2140.0;

/// How wide the tab bar is as a rail at a side of the window, in pixels.
pub const RAIL_PX: f32 = 210.0;

/// The edge of the window the tab bar is at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DockEdge {
    /// Above the stage.
    #[default]
    Top,
    /// Left of it, as a rail.
    Left,
    /// Right of it, as a rail.
    Right,
    /// Below it.
    Bottom,
}

impl DockEdge {
    /// Whether the bar is a rail there, beside the stage and not above or below it.
    pub fn is_side(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }

    /// What a bar takes of `all` at this edge, `px` pixels high, or wide as a rail, and what it
    /// leaves. It takes no more than there is.
    pub fn cut(self, all: TileRect, px: f32) -> (TileRect, TileRect) {
        let TileRect { x, y, w, h } = all;
        let bar = px.clamp(0.0, if self.is_side() { w } else { h }.max(0.0));
        let (wide, high) = (w - bar, h - bar);
        match self {
            Self::Top => (
                TileRect::new(x, y, w, bar),
                TileRect::new(x, y + bar, w, high),
            ),
            Self::Bottom => (
                TileRect::new(x, y + high, w, bar),
                TileRect::new(x, y, w, high),
            ),
            Self::Left => (
                TileRect::new(x, y, bar, h),
                TileRect::new(x + bar, y, wide, h),
            ),
            Self::Right => (
                TileRect::new(x + wide, y, bar, h),
                TileRect::new(x, y, wide, h),
            ),
        }
    }
}

/// Which squares a narrow window shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum MobileStageMode {
    /// The active one.
    #[default]
    OneUp,
    /// The active one and one beside it, one above the other, each half as high as the stage.
    TwoUpSplit,
}

/// What is known of a tab besides its page. Whether it is on the stage is its desk's to say
/// ([`Desk::is_on_stage`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TabMeta {
    /// No other square, and nothing that acts for the user, reads what it shows
    /// ([`Desks::may_read`]).
    pub locked: bool,
    /// The square its search results open in, while that is on the stage.
    pub companion: Option<TabKey>,
    /// The squares it does not read, though they are not locked. One that was closed stays among
    /// them: what was read of it before can still be held, by a conversation that is on screen. So one
    /// that was had again since is there by the key it had: [`Desks::leaves_out`] knows both.
    pub muted_context: Arc<BTreeSet<TabKey>>,
    /// When it last came on the stage, by its desk's count.
    arrived: u64,
    /// When it was last put in the bar, by the same count.
    left: u64,
    /// The stage it was taken from then. Tabs of it that were closed since count for nothing.
    stood: Option<Stood>,
}

/// A stage as it was before squares went from it.
#[derive(Clone, Debug, PartialEq)]
struct Stood {
    tree: BspNode,
    active: Option<TabKey>,
    /// [`Desk::first`], in a window that was narrow.
    first: Option<TabKey>,
}

/// A desk: its tabs, in the bar's order, and its stage.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Desk {
    tabs: Vec<(TabKey, TabMeta)>,
    tree: Option<BspNode>,
    active: Option<TabKey>,
    /// The stage before all but one of several squares went.
    before: Option<Stood>,
    /// The first of the squares a narrow window showed last ([`Desks::on_screen`]).
    first: Option<TabKey>,
    /// How often a tab came on its stage, or left it.
    count: u64,
}

/// Where a tab goes that comes on a stage with squares on it.
#[derive(Clone, Copy)]
struct At {
    /// The square it goes beside: the active one when `None`.
    beside: Option<TabKey>,
    /// On which side of it, and how much of the room the first of the two gets. `None` when nobody
    /// said.
    side: Option<(SplitSide, f32)>,
}

impl At {
    /// Beside `beside`, wherever that is.
    fn beside(beside: Option<TabKey>) -> Self {
        Self { beside, side: None }
    }
}

impl Desk {
    /// Its tabs, in the bar's order.
    pub fn tabs(&self) -> impl ExactSizeIterator<Item = TabKey> + '_ {
        self.tabs.iter().map(|(tab, _)| *tab)
    }

    /// How many tabs it has.
    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    /// Whether it has no tab: it was never in front.
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    /// Where `tab` is in the bar's order, if it is on this desk.
    pub fn index_of(&self, tab: TabKey) -> Option<usize> {
        self.tabs().position(|t| t == tab)
    }

    /// What is known of `tab`, if it is on this desk.
    pub fn meta(&self, tab: TabKey) -> Option<&TabMeta> {
        self.tabs.iter().find(|(t, _)| *t == tab).map(|(_, m)| m)
    }

    /// Its active tab: what the URL bar, the keys and the browser's commands are for. `None` only
    /// while it has no tab.
    pub fn active(&self) -> Option<TabKey> {
        self.active
    }

    /// How its stage is split, unless it is empty.
    pub fn tree(&self) -> Option<&BspNode> {
        self.tree.as_ref()
    }

    /// The squares on its stage, from left to right and from top to bottom. In a narrow window
    /// not all of them show ([`Desks::on_screen`]).
    pub fn squares(&self) -> Vec<TabKey> {
        self.tree.as_ref().map(BspNode::leaves).unwrap_or_default()
    }

    /// Whether `tab` is a square on its stage. One that is not is docked in the bar.
    pub fn is_on_stage(&self, tab: TabKey) -> bool {
        self.tree.as_ref().is_some_and(|t| t.contains(tab))
    }

    /// How its stage was split before all but one of several squares went: what [`StageMove::Spread`]
    /// puts back. `None` when it would bring the first docked tabs instead.
    pub fn before(&self) -> Option<&BspNode> {
        self.before.as_ref().map(|stood| &stood.tree)
    }

    /// The docked tabs [`StageMove::Spread`] would bring on the stage: those that were on it before, or
    /// the first ones, as many as there is room for.
    pub fn waiting(&self) -> Vec<TabKey> {
        if let Some(before) = self.before() {
            let squares = before.leaves().into_iter();
            return squares.filter(|t| !self.is_on_stage(*t)).collect();
        }
        let room = MAX_STAGE_TILES - self.squares().len().min(MAX_STAGE_TILES);
        self.docked().take(room).collect()
    }

    /// The docked tab that was put in the bar last.
    pub fn put_away_last(&self) -> Option<TabKey> {
        let left = |tab: &TabKey| self.meta(*tab).map(|m| m.left);
        self.docked().max_by_key(left)
    }

    fn docked(&self) -> impl Iterator<Item = TabKey> + '_ {
        self.tabs().filter(|t| !self.is_on_stage(*t))
    }

    fn meta_mut(&mut self, tab: TabKey) -> Option<&mut TabMeta> {
        let held = self.tabs.iter_mut().find(|(t, _)| *t == tab);
        held.map(|(_, m)| m)
    }

    /// `tab`, if it is on this desk.
    fn known(&self, tab: TabKey) -> Result<TabKey, StageRefused> {
        match self.index_of(tab) {
            Some(_) => Ok(tab),
            None => Err(StageRefused::NoSuchTab(tab)),
        }
    }

    /// `tab`, if it is a square on this desk's stage.
    fn square(&self, tab: TabKey) -> Result<TabKey, StageRefused> {
        self.known(tab)?;
        if self.is_on_stage(tab) {
            Ok(tab)
        } else {
            Err(StageRefused::NotOnStage(tab))
        }
    }

    /// `tab` came on the stage just now.
    fn arrive(&mut self, tab: TabKey) {
        self.count += 1;
        let count = self.count;
        if let Some(meta) = self.meta_mut(tab) {
            meta.arrived = count;
        }
    }

    /// `tab` went to the bar just now, from the stage `stood`.
    fn depart(&mut self, tab: TabKey, stood: Option<&Stood>) {
        self.count += 1;
        let count = self.count;
        if let Some(meta) = self.meta_mut(tab) {
            meta.left = count;
            meta.stood = stood.cloned();
        }
    }

    /// The stage as it is, to be remembered.
    fn stage(&self) -> Option<Stood> {
        self.tree.clone().map(|tree| Stood {
            tree,
            active: self.active,
            first: self.first,
        })
    }

    /// All squares but one are about to go: the stage is remembered, if it has several.
    fn remember(&mut self) {
        if self.squares().len() > 1 {
            self.before = self.stage();
        }
    }

    /// Puts the stage back as it was before all but one of its squares went, if it is remembered: whether
    /// it was, and what flew.
    fn put_back(&mut self, effects: &mut Vec<StageEffect>) -> bool {
        let Some(stood) = self.before.take() else {
            return false;
        };
        let (here, there) = (self.squares(), stood.tree.leaves());
        let gone = here.iter().filter(|t| !there.contains(t));
        effects.extend(gone.copied().map(StageEffect::FlyToBar));
        let came = there.iter().filter(|t| !here.contains(t));
        effects.extend(came.copied().map(StageEffect::FlyToStage));
        self.tree = Some(stood.tree);
        self.active = stood.active;
        self.first = stood.first.or(self.first);
        true
    }

    /// Takes `tab`, which was closed or left the desk, out of what is remembered of the stage. One square is
    /// none to go back to.
    fn forget(&mut self, tab: TabKey) {
        self.before = self.before.take().and_then(|mut stood| {
            if stood.active == Some(tab) {
                stood.active = next_to(&stood.tree.leaves(), tab);
            }
            stood.tree = stood.tree.remove(tab)?;
            (stood.tree.leaves().len() > 1).then_some(stood)
        });
    }

    /// The stage with docked `tab` on it where it stood when it was put away: beside those of the squares
    /// it left that are there now. `None` when there is none of them, or one that was not there then.
    fn as_it_stood(&self, tab: TabKey) -> Option<Stood> {
        let (tree, was) = (self.tree.as_ref()?, self.meta(tab)?.stood.as_ref()?);
        let (squares, mut stood) = (tree.leaves(), was.tree.clone());
        if !squares.iter().all(|t| stood.contains(*t)) {
            return None;
        }
        for gone in stood.leaves() {
            if gone != tab && !squares.contains(&gone) {
                stood = stood.remove(gone)?;
            }
        }
        let (beside, side, ratio) = stood.place_of(tab)?;
        Some(Stood {
            tree: tree.insert_beside(&beside, tab, side, ratio)?,
            active: Some(tab),
            first: was.first.or(self.first),
        })
    }

    /// The docked tab that left the stage last, if it had that alone until then. One that came to the bar
    /// from another desk since then left another one.
    fn was_alone(&self) -> Option<TabKey> {
        let left = self.docked().filter_map(|tab| {
            let meta = self.meta(tab)?;
            Some((meta.left, tab, &meta.stood.as_ref()?.tree))
        });
        let (_, tab, stood) = left.max_by_key(|(left, ..)| *left)?;
        (*stood == BspNode::Leaf(tab)).then_some(tab)
    }

    /// The docked tab that was put in the bar last. One that was never on a stage was not put there.
    fn went_last(&self) -> Option<TabKey> {
        let tab = self.put_away_last()?;
        self.meta(tab).filter(|meta| meta.left > 0)?;
        Some(tab)
    }

    /// Puts docked `tab` on the stage, at `at`, or by itself when the stage is empty: the square
    /// docked for it, when the stage was full. The active tab is still the one before. `wide`: three
    /// squares are three columns.
    fn enter(&mut self, tab: TabKey, at: At, wide: bool) -> Option<TabKey> {
        let Some((tree, target)) = self.tree.take().zip(at.beside.or(self.active)) else {
            self.tree = Some(BspNode::Leaf(tab));
            return None;
        };
        let squares = tree.leaves();
        let mut evicted = None;
        if squares.len() >= MAX_STAGE_TILES {
            let others = squares.into_iter();
            evicted = others
                .filter(|t| *t != target && Some(*t) != self.active)
                .min_by_key(|t| self.meta(*t).map(|m| m.arrived));
        }
        self.tree = match (evicted, at.side) {
            (Some(evicted), None) => Some(tree.swap(evicted, tab)),
            (Some(evicted), Some((side, ratio))) => tree
                .remove(evicted)
                .and_then(|tree| tree.insert_at(target, tab, side, ratio)),
            (None, Some((side, ratio))) => tree.insert_at(target, tab, side, ratio),
            (None, None) => {
                let column = wide.then(|| tree.with_third_column(tab)).flatten();
                let beside = || tree.insert_at(target, tab, tree.open_side(target), 0.5);
                column.or_else(beside)
            }
        };
        evicted
    }

    /// Takes `tab` off the desk, and out of all that is known of it here.
    fn take_out(&mut self, tab: TabKey) -> Result<TakenOut, StageRefused> {
        let index = self.index_of(tab).ok_or(StageRefused::NoSuchTab(tab))?;
        let was_square = self.is_on_stage(tab);
        self.leave(tab);
        let (_, meta) = self.tabs.remove(index);
        for (_, meta) in &mut self.tabs {
            meta.companion = meta.companion.filter(|c| *c != tab);
        }
        self.forget(tab);
        Ok(TakenOut {
            tab,
            index,
            was_square,
            meta,
        })
    }

    /// Takes `tab` off the stage. If it was active, the next square is, while there is one.
    fn leave(&mut self, tab: TabKey) {
        let before = self.squares();
        self.tree = self.tree.take().and_then(|t| t.remove(tab));
        if self.active == Some(tab) && self.tree.is_some() {
            self.active = next_to(&before, tab);
        }
    }
}

/// A tab that was taken off a desk ([`Desk::take_out`]).
struct TakenOut {
    tab: TabKey,
    /// Where it was in the bar.
    index: usize,
    was_square: bool,
    meta: TabMeta,
}

/// The square after `tab` in `squares`, else the one before it.
fn next_to(squares: &[TabKey], tab: TabKey) -> Option<TabKey> {
    let at = squares.iter().position(|t| *t == tab)?;
    let next = squares.get(at + 1).or(squares.get(at.wrapping_sub(1)));
    next.copied()
}

/// What the user, or a page, does to the stage. The tabs it names are those of the desk in front.
#[derive(Clone, Debug, PartialEq)]
pub enum StageMove {
    /// Opens an empty tab as a square beside square `beside`, or beside the active one, and makes it
    /// active. On which side is for the stage to say (see the module documentation).
    Open {
        /// The square it goes beside, which is not docked for it.
        beside: Option<TabKey>,
    },
    /// Docks every square and opens this many empty tabs (1 to [`MAX_STAGE_TILES`]) in their
    /// place, spread evenly, the first one active. For one tab the stage is remembered
    /// ([`Desk::before`]).
    OpenGroup(usize),
    /// Closes a tab. If it was the active one of several squares, the next square is active. If it
    /// was the only square, the one that had the stage alone before it has it again. Else the stage is put
    /// back as it was before all but one of its squares went, if that is remembered ([`Desk::before`]), or
    /// the tab comes that was put in the bar last. When none was, the one after it in the bar does (or the
    /// one before). If it was the last tab, an empty one is opened.
    Close(TabKey),
    /// Opens an empty tab where one was that was closed ([`crate::tabs::Tabs::to_reopen`]), locked from
    /// the start if that was, and shows it: beside several squares, or in the place of the only one.
    Reopen {
        /// The key it had. It gets one of its own, and what is locked or left out goes by both
        /// ([`Desks::is_locked`], [`Desks::leaves_out`]).
        was: TabKey,
        /// Its desk, which comes to the front.
        desk: usize,
        /// Its place in the bar there: the last one when there are not so many tabs any more.
        index: usize,
        /// Whether it is locked.
        locked: bool,
        /// The squares it leaves out ([`TabMeta::muted_context`]).
        leaves_out: BTreeSet<TabKey>,
    },
    /// Opens a link of a square in a tab of its own, which is locked if the square is: beside that and
    /// active, or, `docked`, in the bar, and then the stage stays as it is.
    OpenLink {
        /// The square.
        from: TabKey,
        /// The link.
        link: PageLink,
        /// The user wants it in the bar.
        docked: bool,
    },
    /// Takes a tab to another desk, where it is docked, the last one in the bar. Its key, its page, its lock
    /// and what it does not read stay; what it was to the squares it leaves is forgotten. The desk in
    /// front stays in front, with what [`StageMove::Close`] leaves on its stage. A tab that is there
    /// already stays as it is.
    MoveToDesk {
        /// The tab.
        tab: TabKey,
        /// Which desk: `0`, `1`, ...
        desk: usize,
    },
    /// Makes a square the active one. One that is on screen changes nothing of what is.
    Focus(TabKey),
    /// Puts a tab on the stage: a docked one comes out of the bar, a square goes elsewhere. It
    /// becomes active.
    PullToStage {
        /// The tab.
        tab: TabKey,
        /// The square it is dropped on and what that does. Nothing said: a docked tab goes where one
        /// does for which nobody says where (see the module documentation), a square stays where it is.
        drop: Option<(TabKey, DropAction)>,
        /// How much of the room the first of the two halves of a square that is split gets (a half when
        /// not said).
        ratio: Option<f32>,
    },
    /// Puts a docked tab on the stage where it stood when it was put in the bar, with the share of the
    /// room it had, as long as only squares are there that it left there; else as
    /// [`StageMove::PullToStage`] does with nothing said. It becomes active, as a square does that is on
    /// the stage already.
    BringBack(TabKey),
    /// Docks a square. If it was active, the next square is, else the bar's first tab. The only tab of a
    /// desk stays where the user sees it.
    DockToBar(TabKey),
    /// Docks every other square: the tab, which may be docked, has the stage alone and is active. The
    /// stage of several squares is remembered ([`Desk::before`]).
    Solo(TabKey),
    /// Puts the stage back as it was before all but one of its squares went, sizes and active square
    /// too, if that is remembered ([`Desk::before`]). Else it brings the bar's first docked tabs on the
    /// stage, as many as there is room for, and spreads the squares evenly.
    Spread,
    /// Spreads the squares evenly: three as columns where the stage is wide enough ([`WIDE_PX`]).
    ResetBalancedGrid,
    /// Gives the first half of a split this much of its room: its gutter is dragged.
    Resize {
        /// Which split ([`crate::bsp::Gutter::path`]).
        path: Vec<bool>,
        /// How much of the room ([`crate::bsp::Gutter::ratio_at`]).
        ratio: f32,
    },
    /// Opens a result of a search square beside it. The next one opens in the same square, its
    /// companion, whose history goes back to the one before. The search square stays active, as the
    /// user goes on in its list, unless the window is too narrow to show both.
    OpenSearchResult {
        /// The search square.
        search: TabKey,
        /// The result.
        link: PageLink,
        /// The user asked for a square of its own: the companion keeps what it shows.
        force_split: bool,
    },
    /// Locks a tab, or unlocks it ([`TabMeta::locked`]).
    ToggleLock(TabKey),
    /// Has a square read another or not ([`TabMeta::muted_context`]).
    ToggleContext {
        /// The one that reads.
        reader: TabKey,
        /// The one that is read.
        square: TabKey,
    },
    /// Brings desk `0`, `1`, ... to the front.
    SwitchDesk(usize),
    /// Adds a desk after the others and brings it to the front.
    AddDesk,
    /// Moves the tab bar to an edge.
    SetDockEdge(DockEdge),
    /// Says which squares a narrow window shows.
    SetMobileMode(MobileStageMode),
    /// The window is this wide now, in pixels.
    Resized(f32),
}

impl StageMove {
    /// Whether a tab that it opens ([`StageEffect::Opened`]) is there only because no desk is without
    /// one: the user closed the last one or took it to another desk, or went to a desk that had none, and
    /// asked for no empty tab.
    pub fn opens_by_itself(&self) -> bool {
        matches!(
            self,
            Self::Close(_) | Self::MoveToDesk { .. } | Self::SwitchDesk(_) | Self::AddDesk
        )
    }

    /// The tab that one which it opens is opened from: for a link of that, or for something else in it. An
    /// empty tab, and what the user asks for in the composer, are opened from none.
    pub fn opens_from(&self) -> Option<TabKey> {
        match self {
            Self::Open { beside } => *beside,
            Self::OpenLink { from, .. } => Some(*from),
            Self::OpenSearchResult { search, .. } => Some(*search),
            _ => None,
        }
    }

    /// The tab that is there already and that the user asks to see with it. What else comes on screen by it
    /// comes with its desk or its stage, or for one that went.
    pub fn asks_for(&self) -> Option<TabKey> {
        match self {
            Self::Focus(tab) | Self::Solo(tab) | Self::BringBack(tab) => Some(*tab),
            Self::PullToStage { tab, .. } => Some(*tab),
            _ => None,
        }
    }
}

/// What a move has the window carry out, in this order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StageEffect {
    /// An empty tab was opened, last in the bar, and is on the stage.
    Opened(TabKey),
    /// An empty tab was opened, last in the bar, and is docked there.
    OpenedInBar(TabKey),
    /// A tab went to another desk: the last one in the bar there.
    MovedToDesk {
        /// The tab.
        tab: TabKey,
        /// Where it was in the bar of the desk in front.
        index: usize,
        /// The desk it is on now.
        desk: usize,
    },
    /// A tab was closed: it was at this place in the bar.
    Closed {
        /// The tab.
        tab: TabKey,
        /// Its index.
        index: usize,
    },
    /// A tab was opened for one that was closed, at this place in the bar, and is to load the page that
    /// one showed ([`crate::tab::BrowserTab::reopen`]).
    Reopened {
        /// The tab.
        tab: TabKey,
        /// Its index.
        index: usize,
    },
    /// A tab goes from the bar to its place on the stage.
    FlyToStage(TabKey),
    /// A square goes to its place in the bar.
    FlyToBar(TabKey),
    /// A square goes to its place in the bar because the stage was full: it had been on it for
    /// longest.
    AutoDocked(TabKey),
    /// A tab that has been on the stage, or was just opened, is to load a link of another one
    /// ([`crate::tab::BrowserTab::open_link`]).
    Navigate {
        /// The tab.
        tab: TabKey,
        /// What it loads.
        link: PageLink,
    },
    /// A tab was locked or unlocked. What was read of it before and is still held goes.
    LockChanged {
        /// The tab.
        tab: TabKey,
        /// Whether it is locked now.
        locked: bool,
    },
}

/// Why a move was not made. Nothing changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageRefused {
    /// The desk in front has no such tab.
    NoSuchTab(TabKey),
    /// The tab is docked, and the move is for a square.
    NotOnStage(TabKey),
    /// The desk has no other tab: without this one there would be nothing to see.
    OnlyTab(TabKey),
    /// The move names one tab where it takes two.
    OntoItself(TabKey),
    /// There is no such desk.
    NoSuchDesk(usize),
    /// There are [`MAX_DESKS`] already.
    TooManyDesks,
    /// A group is of 1 to [`MAX_STAGE_TILES`] tabs.
    GroupSize(usize),
    /// No docked tab waits, or there is no room for one.
    NothingToSpread,
    /// The stage has no such split.
    NoSuchGutter,
    /// No tab was closed, or the one closed last was another one.
    NothingToReopen,
}

impl fmt::Display for StageRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSuchTab(tab) => write!(f, "this desk has no tab {tab}"),
            Self::NotOnStage(tab) => write!(f, "tab {tab} is in the bar, not on the stage"),
            Self::OnlyTab(tab) => write!(f, "tab {tab} is the only one of this desk"),
            Self::OntoItself(tab) => write!(f, "tab {tab} was put on itself"),
            Self::NoSuchDesk(desk) => write!(f, "there is no desk {}", desk.saturating_add(1)),
            Self::TooManyDesks => write!(f, "there are {MAX_DESKS} desks, the most there can be"),
            Self::GroupSize(n) => {
                write!(f, "a group is of 1 to {MAX_STAGE_TILES} tabs, not {n}")
            }
            Self::NothingToSpread => {
                f.write_str("no tab waits in the bar, or the stage has no room for one")
            }
            Self::NoSuchGutter => f.write_str("the stage has no such gutter"),
            Self::NothingToReopen => f.write_str("no such tab was closed last"),
        }
    }
}

impl std::error::Error for StageRefused {}

/// Why a square may not be read for another, or for something that acts for the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextRefused {
    /// The user locked it.
    SquareLocked,
    /// The user has the square that asked leave it out.
    Muted,
    /// It is not on screen.
    NotOnScreen,
    /// The square that asked was closed, or is on a desk that is not in front.
    ReaderGone,
}

impl fmt::Display for ContextRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::SquareLocked => "the square is locked",
            Self::Muted => "the square is left out here",
            Self::NotOnScreen => "the square is not on screen",
            Self::ReaderGone => "the square that asked is not on this desk any more",
        })
    }
}

impl std::error::Error for ContextRefused {}

/// A window's desks. See the module documentation.
#[derive(Clone, Debug, PartialEq)]
pub struct Desks {
    desks: Vec<Desk>,
    current: usize,
    last_key: TabKey,
    /// The tabs that were locked when they were closed. No other tab ever has their keys.
    closed_locked: BTreeSet<TabKey>,
    /// The tabs that were closed and had again, each with the key it got then.
    again: BTreeMap<TabKey, TabKey>,
    edge: DockEdge,
    mobile: MobileStageMode,
    /// How wide the window is, once that is known.
    width: Option<f32>,
}

impl Default for Desks {
    fn default() -> Self {
        Self::new()
    }
}

impl Desks {
    /// [`DEFAULT_DESKS`] desks, the first in front with one empty tab on its stage.
    pub fn new() -> Self {
        let mut desks = Self {
            desks: vec![Desk::default(); DEFAULT_DESKS],
            current: 0,
            last_key: 0,
            closed_locked: BTreeSet::new(),
            again: BTreeMap::new(),
            edge: DockEdge::default(),
            mobile: MobileStageMode::default(),
            width: None,
        };
        desks.open_alone(&mut Vec::new());
        desks
    }

    /// Every desk, in order.
    pub fn all(&self) -> &[Desk] {
        &self.desks
    }

    /// The index of the desk in front.
    pub fn current_index(&self) -> usize {
        self.current
    }

    /// The desk in front.
    pub fn current(&self) -> &Desk {
        &self.desks[self.current]
    }

    /// Where `tab` is: its desk's index, and its own in that desk's bar.
    pub fn find(&self, tab: TabKey) -> Option<(usize, usize)> {
        let mut desks = self.desks.iter().enumerate();
        desks.find_map(|(at, desk)| Some((at, desk.index_of(tab)?)))
    }

    /// Whether the window is narrow: at most [`NARROW_PX`] wide.
    pub fn is_narrow(&self) -> bool {
        self.width.is_some_and(|width| width <= NARROW_PX)
    }

    /// Whether three squares are three columns: the stage, which is all of the window's width but for a
    /// bar at its side, is at least [`WIDE_PX`] wide.
    fn is_wide(&self) -> bool {
        let rail = if self.bar_edge().is_side() {
            RAIL_PX
        } else {
            0.0
        };
        self.width.is_some_and(|width| width - rail >= WIDE_PX)
    }

    /// Which squares it shows while it is narrow.
    pub fn mobile_mode(&self) -> MobileStageMode {
        self.mobile
    }

    /// The edge the tab bar is drawn at: where the user moved it, but in a narrow window, which
    /// has no room beside the stage, at the top instead of a side.
    pub fn bar_edge(&self) -> DockEdge {
        match self.edge {
            DockEdge::Left | DockEdge::Right if self.is_narrow() => DockEdge::Top,
            edge => edge,
        }
    }

    /// The edge the user moved it to, whether or not the window has room for it there now.
    pub fn chosen_edge(&self) -> DockEdge {
        self.edge
    }

    /// How many squares can be on screen.
    fn most_on_screen(&self) -> usize {
        match self.mobile {
            _ if !self.is_narrow() => MAX_STAGE_TILES,
            MobileStageMode::OneUp => 1,
            MobileStageMode::TwoUpSplit => 2,
        }
    }

    /// The squares on screen, from left to right and from top to bottom. See the module
    /// documentation.
    pub fn on_screen(&self) -> Vec<TabKey> {
        let desk = self.current();
        let mut squares = desk.squares();
        if self.is_narrow() {
            let most = self.most_on_screen();
            let at = |tab: Option<TabKey>| squares.iter().position(|t| Some(*t) == tab);
            let active = at(desk.active).unwrap_or(0);
            // From the first one shown before, but for as far as the active one is not among them;
            // or as many of the last ones as it takes.
            let first = at(desk.first).unwrap_or(active);
            let first = first.clamp((active + 1).saturating_sub(most), active);
            let first = first.min(squares.len().saturating_sub(most));
            squares.drain(..first);
            squares.truncate(most);
        }
        squares
    }

    /// Whether `tab` is on screen.
    pub fn is_on_screen(&self, tab: TabKey) -> bool {
        self.on_screen().contains(&tab)
    }

    /// How the squares on screen are framed. `pulling`: a tab is being pulled out of the bar. In a
    /// narrow window one is framed while there are others on the stage, which do not show; one that
    /// has the stage alone goes from edge to edge in a window of any width.
    pub fn frame_mode(&self, pulling: bool) -> StageFrameMode {
        let others = self.is_narrow() && self.current().squares().len() > 1;
        StageFrameMode::of(self.on_screen().len(), pulling, others)
    }

    /// Where the squares on screen are on `stage`, and the gutters that can be dragged: none in a
    /// narrow window.
    pub fn layout(&self, stage: TileRect, pulling: bool) -> StageLayout {
        let Some(tree) = self.current().tree() else {
            return StageLayout::default();
        };
        let mode = self.frame_mode(pulling);
        if !self.is_narrow() {
            return tree.layout(stage, mode);
        }
        let shown = self.on_screen().into_iter().map(BspNode::Leaf);
        let column = shown.reduce(|a, b| BspNode::split(SplitAxis::Col, 0.5, a, b));
        let mut layout = column.map_or_else(StageLayout::default, |t| t.layout(stage, mode));
        // They are of this column, not of the desk's tree.
        layout.gutters.clear();
        layout
    }

    // --- What the short gestures mean ----------------------------------------------------------

    /// What a click on tab `tab` in the bar does: a square becomes the active one, and a docked tab
    /// takes the place of the active square, so the stage stays arranged as it is. On an empty stage it
    /// comes alone.
    pub fn to_show(&self, tab: TabKey) -> StageMove {
        let desk = self.current();
        let several = desk.squares().len() > 1;
        match desk.active().filter(|_| several) {
            _ if desk.is_on_stage(tab) => StageMove::Focus(tab),
            Some(active) => pull(tab, Some((active, DropAction::Swap))),
            None => StageMove::Solo(tab),
        }
    }

    /// What a click on tab `tab` in the bar does with the secondary modifier held: a docked tab comes
    /// beside what is on the stage.
    pub fn to_show_beside(&self, tab: TabKey) -> StageMove {
        if self.current().is_on_stage(tab) {
            StageMove::Focus(tab)
        } else {
            pull(tab, None)
        }
    }

    /// What goes along the bar from the active tab to the one after it, or to the one before (not
    /// `forward`), and round at its end: it shows that as a click on it does.
    pub fn to_step(&self, forward: bool) -> Option<StageMove> {
        let desk = self.current();
        let active = desk.active()?;
        let by = if forward { 1 } else { desk.len() - 1 };
        let at = (desk.index_of(active)? + by) % desk.len();
        desk.tabs().nth(at).map(|tab| self.to_show(tab))
    }

    /// Whether `mv` would change anything, and is not refused.
    pub fn changes(&self, mv: &StageMove) -> bool {
        let mut after = self.clone();
        after.apply(mv.clone()).is_ok() && after != *self
    }

    /// The square that `mv` would send to the bar because the stage is full, if it would.
    pub fn would_dock(&self, mv: &StageMove) -> Option<TabKey> {
        let effects = self.clone().apply(mv.clone()).ok()?;
        effects.into_iter().find_map(|effect| match effect {
            StageEffect::AutoDocked(tab) => Some(tab),
            _ => None,
        })
    }

    /// What docks the active one of several squares, or brings back the tab that was put away last: it does
    /// not empty the stage.
    pub fn dock_or_pull(&self) -> Option<StageMove> {
        let desk = self.current();
        match desk.squares().len() {
            0 | 1 => self.bring_back_last(),
            _ => desk.active().map(StageMove::DockToBar),
        }
    }

    /// What brings back the tab that was put in the bar last, if there is one.
    pub fn bring_back_last(&self) -> Option<StageMove> {
        self.current().put_away_last().map(StageMove::BringBack)
    }

    /// What puts the stage back as it was before one square had it alone, or has tabs from the bar come on it
    /// while more squares can show. A narrow window may show as many as it does: then nothing would be seen
    /// of those that come.
    pub fn to_spread(&self) -> Option<StageMove> {
        let desk = self.current();
        let is_seen = desk.before().is_some() || self.on_screen().len() < self.most_on_screen();
        (is_seen && !desk.waiting().is_empty()).then_some(StageMove::Spread)
    }

    /// What a double click on the header of square `tab` does: it has the stage alone, or, when it
    /// has already, the stage is as it was before, or those in the bar come beside it.
    pub fn solo_or_spread(&self, tab: TabKey) -> Option<StageMove> {
        let desk = self.current();
        desk.known(tab).ok()?;
        if desk.squares() != [tab] {
            return Some(StageMove::Solo(tab));
        }
        self.to_spread()
    }

    /// What the bar's button for the whole stage does: the tabs in the bar come on it while more of them
    /// can show, else the active square has it alone.
    pub fn spread_or_solo(&self) -> Option<StageMove> {
        let desk = self.current();
        let several = desk.squares().len() > 1;
        let solo = desk.active().filter(|_| several).map(StageMove::Solo);
        self.to_spread().or(solo)
    }

    /// What the bar's button of a narrow window does: it shows two squares instead of one, or one
    /// instead of two, where the desk has several.
    pub fn one_or_two(&self) -> Option<StageMove> {
        let several = self.current().squares().len() > 1;
        let other = match self.mobile {
            MobileStageMode::OneUp => MobileStageMode::TwoUpSplit,
            MobileStageMode::TwoUpSplit => MobileStageMode::OneUp,
        };
        (self.is_narrow() && several).then_some(StageMove::SetMobileMode(other))
    }

    /// What moves the active square `toward` a side: it changes places with its neighbour there, or,
    /// with none there, goes to that side of the nearest square there is. A narrow window shows the
    /// squares one above the other however they lie, so there it only changes places. `rects` is where
    /// the squares on screen are ([`Desks::layout`]).
    pub fn carry(
        &self,
        toward: SplitSide,
        rects: &BTreeMap<TabKey, TileRect>,
    ) -> Option<StageMove> {
        let desk = self.current();
        let tab = desk.active().filter(|tab| desk.is_on_stage(*tab))?;
        let drop = match spatial_neighbor(tab, toward, rects) {
            Some(neighbor) => (neighbor, DropAction::Swap),
            None if self.is_narrow() => return None,
            None => {
                let (x, y) = rects.get(&tab)?.center();
                let far = |rect: &TileRect| (rect.center().0 - x).hypot(rect.center().1 - y);
                let others = rects.iter().filter(|(other, _)| **other != tab);
                let nearest = others.min_by(|(_, a), (_, b)| far(a).total_cmp(&far(b)));
                (*nearest?.0, DropAction::Split(toward))
            }
        };
        let mv = pull(tab, Some(drop));
        // Where it is at that side already, there is nothing to do.
        let mut after = self.clone();
        after.apply(mv.clone()).ok()?;
        (after.current().tree() != desk.tree()).then_some(mv)
    }

    /// What gives the active square `by` more of its room along `axis`, as a share of the split (less,
    /// when `by` is below nothing): the nearest gutter that way moves. `None` when it has none, can go
    /// no further, or does not show.
    pub fn grow(&self, axis: SplitAxis, by: f32) -> Option<StageMove> {
        let desk = self.current();
        let tab = desk.active().filter(|_| !self.is_narrow())?;
        let split = desk.tree()?.split_of(tab, axis)?;
        let (path, ratio) = (split.path, split.ratio);
        let grown = split_ratio(if split.is_first {
            ratio + by
        } else {
            ratio - by
        });
        (grown != ratio).then_some(StageMove::Resize { path, ratio: grown })
    }

    /// Whether the user locked `tab`, on whatever desk it is, on its stage or not. One that was
    /// closed while it was locked stays so: what was read of it before can still be held, by a
    /// conversation with a service for one ([`crate::synthesis`], [`crate::ai`]). Of one that was had
    /// again since it is what the user makes of that.
    pub fn is_locked(&self, tab: TabKey) -> bool {
        let tab = self.by_now(tab);
        let mut metas = self.desks.iter().filter_map(|desk| desk.meta(tab));
        metas.any(|m| m.locked) || self.closed_locked.contains(&tab)
    }

    /// The key that tab `tab` has by now: it can have been closed and had again, more than once.
    pub(crate) fn by_now(&self, mut tab: TabKey) -> TabKey {
        while let Some(again) = self.again.get(&tab) {
            tab = *again;
        }
        tab
    }

    /// Whether the user has square `reader` leave out `square`, wherever the two are and also when that
    /// one was closed ([`TabMeta::muted_context`]).
    pub fn leaves_out(&self, reader: TabKey, square: TabKey) -> bool {
        let reader = self.desks.iter().find_map(|desk| desk.meta(reader));
        reader.is_some_and(|meta| self.is_among(square, &meta.muted_context))
    }

    /// Whether `square` is one of `squares`, by whichever key it had.
    fn is_among(&self, square: TabKey, squares: &BTreeSet<TabKey>) -> bool {
        let square = self.by_now(square);
        squares.iter().any(|other| self.by_now(*other) == square)
    }

    /// Whether `square` may be read for square `reader`, or for something that acts for the user
    /// and is no square (`None`): the one guard on reading across squares. A locked square never
    /// is, and none is for a reader the desk in front does not have: what the user told that one to
    /// leave out is not known any more. [`crate::tabs::Tabs::read_square`] reads.
    pub fn may_read(&self, reader: Option<TabKey>, square: TabKey) -> Result<(), ContextRefused> {
        let desk = self.current();
        if self.is_locked(square) {
            return Err(ContextRefused::SquareLocked);
        }
        if !self.is_on_screen(square) {
            return Err(ContextRefused::NotOnScreen);
        }
        let Some(reader) = reader else {
            return Ok(());
        };
        match desk.meta(reader) {
            None => Err(ContextRefused::ReaderGone),
            Some(_) if self.leaves_out(reader, square) => Err(ContextRefused::Muted),
            Some(_) => Ok(()),
        }
    }

    /// Has tab `to`, which takes the place of `from` as another conversation, leave out every square
    /// that one leaves out, beside those it leaves out itself. The tabs may be on any desk. Nothing
    /// of a stage changes; when there is no such tab, nothing at all does.
    pub fn leave_out_as(&mut self, from: TabKey, to: TabKey) -> Result<(), StageRefused> {
        let meta = self.desks.iter().find_map(|desk| desk.meta(from));
        let meta = meta.ok_or(StageRefused::NoSuchTab(from))?;
        let left_out = meta.muted_context.clone();
        let meta = self.desks.iter_mut().find_map(|desk| desk.meta_mut(to));
        let meta = meta.ok_or(StageRefused::NoSuchTab(to))?;
        // No tab leaves itself out.
        let others = left_out.iter().copied().filter(|square| *square != to);
        Arc::make_mut(&mut meta.muted_context).extend(others);
        Ok(())
    }

    /// The transition function. A move that is refused changes nothing.
    pub fn apply(&mut self, mv: StageMove) -> Result<Vec<StageEffect>, StageRefused> {
        use StageEffect::{
            AutoDocked, Closed, FlyToBar, FlyToStage, LockChanged, MovedToDesk, Navigate, Opened,
            OpenedInBar, Reopened,
        };
        let wide = self.is_wide();
        let desk = &mut self.desks[self.current];
        let (stood, was_active) = (desk.stage(), desk.active);
        let mut effects = Vec::new();
        match mv {
            StageMove::Open { beside } => {
                let beside = beside.map(|t| desk.square(t)).transpose()?;
                let tab = self.open_at(At::beside(beside), &mut effects);
                self.current_mut().active = Some(tab);
            }
            StageMove::OpenGroup(n) => {
                if !(1..=MAX_STAGE_TILES).contains(&n) {
                    return Err(StageRefused::GroupSize(n));
                }
                desk.remember();
                effects.extend(desk.squares().into_iter().map(FlyToBar));
                let group: Vec<TabKey> = (0..n).map(|_| self.new_tab()).collect();
                let desk = self.current_mut();
                desk.tree = even(&group, wide);
                desk.active = group.first().copied();
                effects.extend(group.into_iter().map(Opened));
            }
            StageMove::Close(tab) => {
                let out = desk.take_out(tab)?;
                if out.meta.locked {
                    self.closed_locked.insert(tab);
                }
                let index = out.index;
                effects.push(Closed { tab, index });
                self.fill_in_for(&out, &mut effects);
            }
            StageMove::MoveToDesk { tab, desk: to } => {
                desk.known(tab)?;
                if to >= self.desks.len() {
                    return Err(StageRefused::NoSuchDesk(to));
                }
                if to == self.current {
                    return Ok(effects);
                }
                let out = self.current_mut().take_out(tab)?;
                let meta = TabMeta {
                    locked: out.meta.locked,
                    muted_context: out.meta.muted_context.clone(),
                    ..TabMeta::default()
                };
                let there = &mut self.desks[to];
                there.tabs.push((tab, meta));
                there.active.get_or_insert(tab);
                there.depart(tab, None);
                let (index, desk) = (out.index, to);
                effects.push(MovedToDesk { tab, index, desk });
                self.fill_in_for(&out, &mut effects);
            }
            StageMove::OpenLink { from, link, docked } => {
                desk.square(from)?;
                let tab = if docked {
                    let tab = self.new_tab();
                    effects.push(OpenedInBar(tab));
                    tab
                } else {
                    let tab = self.open_at(At::beside(Some(from)), &mut effects);
                    self.current_mut().active = Some(tab);
                    tab
                };
                let locked = self.is_locked(from);
                if let Some(meta) = self.current_mut().meta_mut(tab) {
                    meta.locked = locked;
                }
                effects.push(Navigate { tab, link });
            }
            StageMove::Reopen {
                was,
                desk,
                index,
                locked,
                leaves_out,
            } => {
                if desk >= self.desks.len() {
                    return Err(StageRefused::NoSuchDesk(desk));
                }
                if was > self.last_key || self.find(was).is_some() {
                    return Err(StageRefused::NothingToReopen);
                }
                self.bring_to_front(desk, &mut effects);
                let index = index.min(self.current().len());
                let meta = TabMeta {
                    locked,
                    muted_context: Arc::new(leaves_out),
                    ..TabMeta::default()
                };
                let tab = self.new_tab_at(index, meta);
                self.again.insert(was, tab);
                effects.push(Reopened { tab, index });
                // One that comes back sends none of several squares away for it.
                let show = if self.current().squares().len() > 1 {
                    self.to_show_beside(tab)
                } else {
                    self.to_show(tab)
                };
                // It is never refused, and what follows from any move follows from that one.
                effects.extend(self.apply(show)?);
                return Ok(effects);
            }
            StageMove::Focus(tab) => desk.active = Some(desk.square(tab)?),
            StageMove::PullToStage { tab, drop, ratio } => {
                desk.known(tab)?;
                if let Some((target, _)) = drop {
                    desk.square(target)?;
                    if target == tab {
                        return Err(StageRefused::OntoItself(tab));
                    }
                }
                let docked = !desk.is_on_stage(tab);
                let ratio = ratio.unwrap_or(0.5);
                // A narrow window shows the same places as before where two change theirs, and both squares
                // where the upper one goes below the other.
                match drop {
                    Some((target, _)) if desk.first == Some(tab) => desk.first = Some(target),
                    Some((target, DropAction::Swap)) if desk.first == Some(target) => {
                        desk.first = Some(tab);
                    }
                    _ => {}
                }
                match drop {
                    Some((target, DropAction::Swap)) => {
                        desk.tree = desk.tree.take().map(|t| t.swap(target, tab));
                        effects.extend(docked.then_some(FlyToBar(target)));
                    }
                    Some((target, DropAction::Split(side))) if !docked => {
                        let without = desk.tree.take().and_then(|t| t.remove(tab));
                        desk.tree = without.and_then(|t| t.insert_at(target, tab, side, ratio));
                    }
                    None if !docked => {}
                    drop => {
                        let at = match drop {
                            Some((target, DropAction::Split(side))) => At {
                                beside: Some(target),
                                side: Some((side, ratio)),
                            },
                            // The square that was active: this one is only after it.
                            _ => At::beside(None),
                        };
                        let evicted = desk.enter(tab, at, wide);
                        // A narrow window goes on from the square it was dropped by, once the one before that
                        // is in the bar.
                        if let Some(target) = at.beside
                            && evicted.is_some()
                            && evicted == desk.first
                        {
                            desk.first = Some(target);
                        }
                        effects.extend(evicted.map(AutoDocked));
                    }
                }
                desk.active = Some(tab);
                effects.extend(docked.then_some(FlyToStage(tab)));
            }
            StageMove::BringBack(tab) => {
                desk.known(tab)?;
                if !desk.is_on_stage(tab) {
                    match desk.as_it_stood(tab) {
                        Some(stood) => {
                            desk.tree = Some(stood.tree);
                            desk.first = stood.first;
                        }
                        None => {
                            let evicted = desk.enter(tab, At::beside(None), wide);
                            effects.extend(evicted.map(AutoDocked));
                        }
                    }
                    effects.push(FlyToStage(tab));
                }
                desk.active = Some(tab);
            }
            StageMove::DockToBar(tab) => {
                desk.square(tab)?;
                if desk.len() == 1 {
                    return Err(StageRefused::OnlyTab(tab));
                }
                desk.leave(tab);
                if desk.tree.is_none() {
                    let first = desk.tabs().next();
                    desk.active = first;
                }
                effects.push(FlyToBar(tab));
            }
            StageMove::Solo(tab) => {
                desk.known(tab)?;
                desk.remember();
                let docked = !desk.is_on_stage(tab);
                let others = desk.squares().into_iter().filter(|t| *t != tab);
                effects.extend(others.map(FlyToBar));
                effects.extend(docked.then_some(FlyToStage(tab)));
                desk.tree = Some(BspNode::Leaf(tab));
                desk.active = Some(tab);
            }
            StageMove::Spread => {
                let waiting = desk.waiting();
                if waiting.is_empty() {
                    return Err(StageRefused::NothingToSpread);
                }
                if !desk.put_back(&mut effects) {
                    let mut squares = desk.squares();
                    squares.extend(&waiting);
                    desk.tree = even(&squares, wide);
                    if !desk.active.is_some_and(|t| squares.contains(&t)) {
                        desk.active = squares.first().copied();
                    }
                    effects.extend(waiting.into_iter().map(FlyToStage));
                }
            }
            StageMove::ResetBalancedGrid => desk.tree = even(&desk.squares(), wide),
            StageMove::Resize { path, ratio } => {
                let tree = desk.tree.as_mut();
                if !tree.is_some_and(|t| t.set_gutter_ratio(&path, ratio)) {
                    return Err(StageRefused::NoSuchGutter);
                }
            }
            StageMove::OpenSearchResult {
                search,
                link,
                force_split,
            } => {
                desk.square(search)?;
                let companion = desk.meta(search).and_then(|m| m.companion);
                let companion = companion.filter(|c| desk.is_on_stage(*c));
                desk.active = Some(search);
                let tab = match companion {
                    Some(companion) if !force_split => companion,
                    Some(_) => self.open_at(At::beside(companion), &mut effects),
                    None => {
                        let at = At {
                            beside: Some(search),
                            side: Some((SplitSide::Right, SEARCH_SHARE)),
                        };
                        self.open_at(at, &mut effects)
                    }
                };
                if !force_split && let Some(meta) = self.current_mut().meta_mut(search) {
                    meta.companion = Some(tab);
                }
                self.current_mut().first = Some(search);
                if !self.is_on_screen(tab) {
                    self.current_mut().active = Some(tab);
                }
                effects.push(Navigate { tab, link });
            }
            StageMove::ToggleLock(tab) => {
                let meta = desk.meta_mut(tab).ok_or(StageRefused::NoSuchTab(tab))?;
                meta.locked = !meta.locked;
                let locked = meta.locked;
                effects.push(LockChanged { tab, locked });
            }
            StageMove::ToggleContext { reader, square } => {
                desk.known(square)?;
                if reader == square {
                    return Err(StageRefused::OntoItself(square));
                }
                let meta = desk.meta(reader);
                let meta = meta.ok_or(StageRefused::NoSuchTab(reader))?;
                let mut left_out = BTreeSet::clone(&meta.muted_context);
                if self.is_among(square, &left_out) {
                    let now = self.by_now(square);
                    left_out.retain(|other| self.by_now(*other) != now);
                } else {
                    left_out.insert(square);
                }
                if let Some(meta) = self.current_mut().meta_mut(reader) {
                    meta.muted_context = Arc::new(left_out);
                }
            }
            StageMove::SwitchDesk(to) => {
                if to >= self.desks.len() {
                    return Err(StageRefused::NoSuchDesk(to));
                }
                self.bring_to_front(to, &mut effects);
            }
            StageMove::AddDesk => {
                if self.desks.len() >= MAX_DESKS {
                    return Err(StageRefused::TooManyDesks);
                }
                self.desks.push(Desk::default());
                self.bring_to_front(self.desks.len() - 1, &mut effects);
            }
            StageMove::SetDockEdge(edge) => self.edge = edge,
            StageMove::SetMobileMode(mode) => self.mobile = mode,
            StageMove::Resized(width) => self.width = Some(width),
        }
        let desk = self.current_mut();
        // Whatever took them there, these went to the bar just now, the one that was active last.
        let gone = effects.iter().filter_map(|effect| match effect {
            FlyToBar(tab) | AutoDocked(tab) => Some(*tab),
            _ => None,
        });
        let (last, others): (Vec<_>, Vec<_>) = gone.partition(|tab| Some(*tab) == was_active);
        for tab in others.into_iter().chain(last) {
            desk.depart(tab, stood.as_ref());
        }
        // The user put away the one that was alone too: no other one takes its place after that.
        if desk.tree.is_none() {
            for (_, meta) in &mut desk.tabs {
                meta.stood
                    .take_if(|stood| matches!(stood.tree, BspNode::Leaf(_)));
            }
        }
        // Whatever brought them there, these came on the stage just now, in this order.
        for effect in &effects {
            if let Opened(tab) | FlyToStage(tab) = effect {
                desk.arrive(*tab);
            }
        }
        // The user made another stage of several, or has the one before.
        if desk.squares().len() > 1 {
            desk.before = None;
        }
        self.note_first();
        Ok(effects)
    }

    /// What a narrow window shows now is where the next move starts from.
    fn note_first(&mut self) {
        let shown = self.is_narrow().then(|| self.on_screen());
        self.current_mut().first = shown.and_then(|shown| shown.first().copied());
    }

    /// Takes desk `desk` away, with the tabs it has, one that was added and is not in front; its tabs. The
    /// desks after it move up. `None`, and nothing changes, for any other.
    pub fn remove(&mut self, desk: usize) -> Option<Vec<TabKey>> {
        let is_added = (DEFAULT_DESKS..self.desks.len()).contains(&desk);
        if !is_added || desk == self.current {
            return None;
        }
        let gone = self.desks.remove(desk);
        if self.current > desk {
            self.current -= 1;
        }
        Some(gone.tabs().collect())
    }

    fn current_mut(&mut self) -> &mut Desk {
        &mut self.desks[self.current]
    }

    /// Adds a tab to the desk in front, last in the bar; its key.
    fn new_tab(&mut self) -> TabKey {
        self.new_tab_at(self.current().len(), TabMeta::default())
    }

    /// Adds a tab to the desk in front, at place `index` in the bar; its key.
    fn new_tab_at(&mut self, index: usize, meta: TabMeta) -> TabKey {
        self.last_key += 1;
        let tab = self.last_key;
        self.current_mut().tabs.insert(index, (tab, meta));
        tab
    }

    /// Opens a tab on the stage of the desk in front, at `at`; its key. The active tab is still
    /// the one before.
    fn open_at(&mut self, at: At, effects: &mut Vec<StageEffect>) -> TabKey {
        let (tab, wide) = (self.new_tab(), self.is_wide());
        let evicted = self.current_mut().enter(tab, at, wide);
        effects.extend(evicted.map(StageEffect::AutoDocked));
        effects.push(StageEffect::Opened(tab));
        tab
    }

    /// The desk in front lost the tab `out`: has it have a tab and an active one, and squares if it had only
    /// that one.
    fn fill_in_for(&mut self, out: &TakenOut, effects: &mut Vec<StageEffect>) {
        let wide = self.is_wide();
        let desk = self.current_mut();
        // The tab after it, else the one before.
        let next = desk.tabs().nth(out.index).or(desk.tabs().last());
        match next {
            None => self.open_alone(effects),
            Some(next) if out.was_square && desk.tree.is_none() => {
                let was_alone = desk.was_alone();
                if was_alone.is_some() || !desk.put_back(effects) {
                    let next = was_alone.or_else(|| desk.went_last()).unwrap_or(next);
                    desk.enter(next, At::beside(None), wide);
                    desk.active = Some(next);
                    effects.push(StageEffect::FlyToStage(next));
                }
            }
            Some(next) if desk.active == Some(out.tab) => desk.active = Some(next),
            Some(_) => {}
        }
    }

    /// Opens the only tab of the desk in front, which has none.
    fn open_alone(&mut self, effects: &mut Vec<StageEffect>) {
        let tab = self.open_at(At::beside(None), effects);
        self.current_mut().active = Some(tab);
    }

    /// Brings desk `to` to the front, with an empty tab if it has none.
    fn bring_to_front(&mut self, to: usize, effects: &mut Vec<StageEffect>) {
        self.current = to;
        if self.current().is_empty() {
            self.open_alone(effects);
        }
    }
}

/// `squares` spread evenly over a stage, a `wide` one or not.
fn even(squares: &[TabKey], wide: bool) -> Option<BspNode> {
    match *squares {
        [a, b, c] if wide => BspNode::columns([a, b, c]),
        _ => BspNode::balanced(squares),
    }
}

/// Puts `tab` on the stage, as `drop` says.
fn pull(tab: TabKey, drop: Option<(TabKey, DropAction)>) -> StageMove {
    StageMove::PullToStage {
        tab,
        drop,
        ratio: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::address::Address;
    use StageEffect::{
        AutoDocked, Closed, FlyToBar, FlyToStage, LockChanged, MovedToDesk, Navigate, Opened,
        OpenedInBar, Reopened,
    };
    use rweb_protocol::cookie::SiteContext;

    const STAGE: TileRect = TileRect::new(0.0, 0.0, 1000.0, 600.0);

    /// Makes a move that is made, and checks what always holds after it.
    pub(super) fn go(desks: &mut Desks, mv: StageMove) -> Vec<StageEffect> {
        let name = format!("{mv:?}");
        let effects = desks.apply(mv);
        holds(desks);
        effects.unwrap_or_else(|why| panic!("{name}: {why}"))
    }

    /// The same with the active tab.
    fn go_active(desks: &mut Desks, mv: fn(TabKey) -> StageMove) -> Vec<StageEffect> {
        let tab = active(desks);
        go(desks, mv(tab))
    }

    /// A desk whose stage has squares 1 to `n`, opened one after the other, the last one active.
    pub(super) fn with_squares(n: TabKey) -> Desks {
        let mut desks = Desks::new();
        for _ in 1..n {
            go(&mut desks, StageMove::Open { beside: None });
        }
        assert_eq!(on_stage(&desks), (1..=n).collect::<Vec<_>>());
        desks
    }

    fn on_stage(desks: &Desks) -> Vec<TabKey> {
        let mut squares = desks.current().squares();
        squares.sort_unstable();
        squares
    }

    fn active(desks: &Desks) -> TabKey {
        desks.current().active().unwrap()
    }

    fn pull(tab: TabKey) -> StageMove {
        StageMove::PullToStage {
            tab,
            drop: None,
            ratio: None,
        }
    }

    fn drop_on(tab: TabKey, target: TabKey, action: DropAction) -> StageMove {
        StageMove::PullToStage {
            tab,
            drop: Some((target, action)),
            ratio: None,
        }
    }

    fn link(path: &str) -> PageLink {
        PageLink {
            address: Address {
                origin: "https://found.example".into(),
                path: path.into(),
            },
            from: "https://search.example/?q=x".into(),
            site: SiteContext::CrossSiteNavigation,
            words: BTreeSet::new(),
        }
    }

    fn result(search: TabKey, path: &str, force_split: bool) -> StageMove {
        StageMove::OpenSearchResult {
            search,
            link: link(path),
            force_split,
        }
    }

    fn follow(from: TabKey, path: &str, docked: bool) -> StageMove {
        let link = link(path);
        StageMove::OpenLink { from, link, docked }
    }

    fn to_desk(tab: TabKey, desk: usize) -> StageMove {
        StageMove::MoveToDesk { tab, desk }
    }

    pub(super) fn reopen(was: TabKey, desk: usize, index: usize, locked: bool) -> StageMove {
        StageMove::Reopen {
            was,
            desk,
            index,
            locked,
            leaves_out: BTreeSet::new(),
        }
    }

    fn leaf(tab: TabKey) -> BspNode {
        BspNode::Leaf(tab)
    }

    fn row(a: BspNode, b: BspNode) -> BspNode {
        BspNode::split(SplitAxis::Row, 0.5, a, b)
    }

    fn col(a: BspNode, b: BspNode) -> BspNode {
        BspNode::split(SplitAxis::Col, 0.5, a, b)
    }

    /// What the module documentation says always holds.
    pub(super) fn holds(desks: &Desks) {
        assert!((DEFAULT_DESKS..=MAX_DESKS).contains(&desks.all().len()));
        assert!(!desks.current().is_empty());
        let mut seen = BTreeSet::new();
        for desk in desks.all() {
            assert!(desk.tabs().all(|t| seen.insert(t)), "a tab twice");
            let squares = desk.squares();
            assert!(squares.len() <= MAX_STAGE_TILES, "{squares:?}");
            for (i, tab) in squares.iter().enumerate() {
                assert!(desk.index_of(*tab).is_some() && !squares[..i].contains(tab));
            }
            match desk.active() {
                None => assert!(desk.is_empty()),
                Some(tab) if squares.is_empty() => assert!(desk.index_of(tab).is_some()),
                Some(tab) => assert!(squares.contains(&tab), "{tab} is not on {squares:?}"),
            }
            for tab in desk.tabs() {
                let meta = desk.meta(tab).unwrap();
                let companion = meta.companion;
                assert!(companion.is_none_or(|c| c != tab && desk.index_of(c).is_some()));
                assert!(!meta.muted_context.contains(&tab));
            }
            if let Some(Stood { tree, active, .. }) = &desk.before {
                assert!(squares.len() <= 1, "{squares:?} {tree:?}");
                let before = tree.leaves();
                assert!((2..=MAX_STAGE_TILES).contains(&before.len()));
                assert!(active.is_some_and(|active| before.contains(&active)));
                assert!(desk.active().is_some());
                assert!(before.iter().all(|t| desk.index_of(*t).is_some()));
            }
        }
        let shown = desks.on_screen();
        let layout = desks.layout(STAGE, false);
        assert_eq!(layout.rects.len(), shown.len());
        assert!(shown.iter().all(|t| layout.rects.contains_key(t)));
        assert!(shown.is_empty() || shown.contains(&active(desks)));
    }

    /// The keys of the tabs, by desk and place.
    pub(super) fn keys(desks: &Desks) -> Vec<Vec<TabKey>> {
        desks.all().iter().map(|d| d.tabs().collect()).collect()
    }

    /// Desks made of what `desks` are described as are the same, but for their keys, and hold together.
    pub(super) fn are_had_again(desks: &Desks) {
        let mut described = desks.described();
        for desk in &mut described.desks {
            // The only tab of a desk can be in the bar once the others were closed, and is not there again.
            let is_only = desk.tabs.len() == 1;
            desk.tree = desk.tree.take().or(is_only.then_some(leaf(0)));
        }
        let mut again = Desks::new();
        let (was_in, _) = again.have_again(described.clone(), || 0);
        holds(&again);
        assert_eq!(was_in, keys(desks), "each tab has what was in it");
        let mut same = again.described();
        let tabs = same.desks.iter_mut().flat_map(|desk| &mut desk.tabs);
        for (tab, was_in) in tabs.zip(was_in.into_iter().flatten()) {
            tab.holds = was_in;
        }
        assert_eq!(same, described);
    }

    #[test]
    fn a_window_starts_with_three_desks_and_one_square_from_edge_to_edge() {
        let desks = Desks::new();
        holds(&desks);
        assert_eq!((desks.all().len(), desks.current_index()), (3, 0));
        assert_eq!((on_stage(&desks), active(&desks)), (vec![1], 1));
        assert!(desks.all()[1..].iter().all(Desk::is_empty));
        assert_eq!(desks.frame_mode(false), StageFrameMode::SoloBleed);
        assert_eq!(desks.layout(STAGE, false).rects[&1], STAGE);
        // One is being pulled out of the bar: framed, to show where it can go.
        let rect = desks.layout(STAGE, true).rects[&1];
        assert_eq!(rect, TileRect::new(10.0, 10.0, 980.0, 580.0));
        assert_eq!(desks.bar_edge(), DockEdge::Top);
    }

    #[test]
    fn a_square_opened_goes_beside_the_active_one_or_the_one_named() {
        let mut desks = Desks::new();
        let open = |beside| StageMove::Open { beside };
        assert_eq!(go(&mut desks, open(None)), [Opened(2)]);
        assert_eq!(active(&desks), 2);
        assert_eq!(desks.frame_mode(false), StageFrameMode::FramedTiles);
        go(&mut desks, open(None));
        let tree = row(leaf(1), col(leaf(2), leaf(3)));
        assert_eq!(desks.current().tree(), Some(&tree));
        go(&mut desks, open(Some(1)));
        let tree = row(col(leaf(1), leaf(4)), col(leaf(2), leaf(3)));
        assert_eq!(desks.current().tree(), Some(&tree));
        assert_eq!(desks.current().tabs().collect::<Vec<_>>(), [1, 2, 3, 4]);
    }

    #[test]
    fn a_fifth_square_docks_the_one_on_the_stage_for_longest() {
        let mut desks = with_squares(4);
        // Not the active one, which is the oldest.
        go(&mut desks, StageMove::Focus(1));
        let effects = go(&mut desks, StageMove::Open { beside: None });
        assert_eq!(effects, [AutoDocked(2), Opened(5)]);
        assert_eq!(on_stage(&desks), [1, 3, 4, 5]);
        // Nor the one it is dropped on, which is the oldest after it.
        go(&mut desks, StageMove::Focus(1));
        let split = DropAction::Split(SplitSide::Left);
        let effects = go(&mut desks, drop_on(2, 3, split));
        assert_eq!(effects, [AutoDocked(4), FlyToStage(2)]);
        assert_eq!((on_stage(&desks), active(&desks)), (vec![1, 2, 3, 5], 2));
        // For longest since it last came on: 3 came before 5, and 1 before both.
        go(&mut desks, StageMove::DockToBar(1));
        assert_eq!(go(&mut desks, pull(1)), [FlyToStage(1)]);
        assert_eq!(go(&mut desks, pull(4)), [AutoDocked(3), FlyToStage(4)]);
        // No tab was closed.
        assert_eq!(desks.current().len(), 5);
    }

    #[test]
    fn a_newcomer_takes_the_very_place_of_the_square_that_goes_for_it() {
        let mut desks = uneven(0);
        go(&mut desks, StageMove::Open { beside: Some(2) });
        go(&mut desks, StageMove::Focus(4));
        let right = BspNode::split(SplitAxis::Col, 0.3, row(leaf(2), leaf(4)), leaf(3));
        let with = |first| BspNode::split(SplitAxis::Row, 0.7, leaf(first), right.clone());
        assert_eq!(desks.current().tree(), Some(&with(1)));
        // Opened, brought beside, and brought back: 1 goes, the oldest, and the others stay as they are.
        let open = StageMove::Open { beside: None };
        assert_eq!(desks.would_dock(&open), Some(1));
        assert_eq!(go(&mut desks, open), [AutoDocked(1), Opened(5)]);
        assert_eq!(desks.current().tree(), Some(&with(5)));
        go(&mut desks, StageMove::DockToBar(5));
        go(&mut desks, StageMove::BringBack(5));
        assert_eq!(desks.current().tree(), Some(&with(5)));
        go(&mut desks, StageMove::Focus(4));
        for mv in [desks.to_show_beside(1), StageMove::BringBack(1)] {
            // Not the square it goes beside, which is the active one, nor one that came after 2.
            assert_eq!(desks.would_dock(&mv), Some(2));
            let mut desks = desks.clone();
            go(&mut desks, mv);
            let tree = desks.current().tree().unwrap();
            assert_eq!(tree.leaves(), [5, 1, 4, 3]);
            assert_eq!(shape(&desks), shape_of(&with(5)));
        }
        // On a side it goes there, and the others have the room of the one that went.
        let mv = drop_on(1, 5, DropAction::Split(SplitSide::Top));
        assert_eq!(desks.would_dock(&mv), Some(2));
        go(&mut desks, mv);
        let right = BspNode::split(SplitAxis::Col, 0.3, leaf(4), leaf(3));
        let tree = BspNode::split(SplitAxis::Row, 0.7, col(leaf(1), leaf(5)), right);
        assert_eq!(desks.current().tree(), Some(&tree));
        // One that takes the place of a square sends that away, whether there is room or not, and none
        // goes where there is room, or for a move that is refused.
        assert_eq!(desks.would_dock(&drop_on(2, 1, DropAction::Swap)), None);
        assert_eq!(desks.would_dock(&StageMove::BringBack(9)), None);
        go(&mut desks, StageMove::DockToBar(1));
        assert_eq!(desks.would_dock(&pull(1)), None);
    }

    #[test]
    fn three_squares_are_three_columns_where_the_stage_is_wide() {
        let columns = |tabs| BspNode::columns(tabs).unwrap();
        let open = StageMove::Open { beside: None };
        let mut desks = with_squares(2);
        go(&mut desks, StageMove::Resized(WIDE_PX));
        // A third one is a column at the right edge, whichever of the two it goes beside.
        for mv in [open.clone(), StageMove::Open { beside: Some(1) }] {
            let mut desks = desks.clone();
            go(&mut desks, mv);
            assert_eq!(desks.current().tree(), Some(&columns([1, 2, 3])));
            // They are even.
            go(&mut desks, StageMove::ResetBalancedGrid);
            assert_eq!(desks.current().tree(), Some(&columns([1, 2, 3])));
            // The next one is split from the active one, as on any stage.
            go(&mut desks, StageMove::Focus(3));
            go(&mut desks, open.clone());
            let rects = desks.layout(STAGE, false).rects;
            assert_eq!((rects[&3].x, rects[&3].w), (rects[&4].x, rects[&4].w));
            // Brought back it has the place it had.
            go(&mut desks, StageMove::DockToBar(4));
            go(&mut desks, StageMove::DockToBar(1));
            go(&mut desks, StageMove::BringBack(1));
            assert_eq!(desks.current().tree(), Some(&columns([1, 2, 3])));
        }
        // On a side of one it goes there.
        let mut dropped = desks.clone();
        go(&mut dropped, open.clone());
        go(&mut dropped, StageMove::DockToBar(3));
        let mv = drop_on(3, 1, DropAction::Split(SplitSide::Bottom));
        go(&mut dropped, mv);
        let tree = row(col(leaf(1), leaf(3)), leaf(2));
        assert_eq!(dropped.current().tree(), Some(&tree));
        // Brought from the bar, and opened, all at once.
        go(&mut dropped, StageMove::DockToBar(1));
        go(&mut dropped, StageMove::DockToBar(2));
        go(&mut dropped, StageMove::Spread);
        assert_eq!(dropped.current().tree(), Some(&columns([3, 1, 2])));
        go(&mut dropped, StageMove::OpenGroup(3));
        assert_eq!(dropped.current().tree(), Some(&columns([4, 5, 6])));

        // A bar at the side takes its room of the stage first.
        go(&mut desks, StageMove::SetDockEdge(DockEdge::Left));
        for (width, wide) in [(WIDE_PX + RAIL_PX, true), (WIDE_PX + RAIL_PX - 1.0, false)] {
            go(&mut desks, StageMove::Resized(width));
            let mut desks = desks.clone();
            go(&mut desks, open.clone());
            let tree = match wide {
                true => columns([1, 2, 3]),
                false => row(leaf(1), col(leaf(2), leaf(3))),
            };
            assert_eq!(desks.current().tree(), Some(&tree), "{width}");
        }
        go(&mut desks, StageMove::SetDockEdge(DockEdge::Bottom));
        go(&mut desks, StageMove::Resized(WIDE_PX - 1.0));
        go(&mut desks, open);
        go(&mut desks, StageMove::ResetBalancedGrid);
        assert_eq!(
            desks.current().tree(),
            BspNode::balanced(&[1, 2, 3]).as_ref()
        );
    }

    /// However a tab came on the stage, it is there for less long than those that were there.
    #[test]
    fn who_is_on_the_stage_for_longest_is_known_however_they_came() {
        // The square a full stage docks for one more, with `active` the active one.
        let docked = |desks: &mut Desks, active| {
            go(desks, StageMove::Focus(active));
            match go(desks, StageMove::Open { beside: None })[..] {
                [AutoDocked(tab), Opened(_)] => tab,
                ref other => panic!("{other:?}"),
            }
        };
        // 1 comes back in the place of 2, by a swap.
        let mut desks = with_squares(4);
        go(&mut desks, StageMove::DockToBar(1));
        go(&mut desks, drop_on(1, 2, DropAction::Swap));
        go(&mut desks, pull(2));
        assert_eq!(docked(&mut desks, 4), 3);
        assert_eq!(docked(&mut desks, 5), 4);
        assert_eq!(docked(&mut desks, 6), 1);

        // 1, 2 and 3 come out of the bar at once, to 4, which was there.
        let mut desks = with_squares(4);
        go(&mut desks, StageMove::Solo(4));
        go(&mut desks, StageMove::Spread);
        assert_eq!(docked(&mut desks, 1), 4);
        assert_eq!(docked(&mut desks, 5), 1);

        // 3, 4 and 5 are opened at once, in this order, and 1 was there before them.
        let mut desks = with_squares(2);
        go(&mut desks, StageMove::OpenGroup(3));
        go(&mut desks, drop_on(3, 5, DropAction::Swap));
        go(&mut desks, pull(1));
        assert_eq!(docked(&mut desks, 1), 3);
    }

    #[test]
    fn a_tab_pulled_out_of_the_bar_goes_beside_the_square_that_was_active() {
        let mut desks = with_squares(3);
        go(&mut desks, StageMove::DockToBar(3));
        assert_eq!(desks.current().tree(), Some(&row(leaf(1), leaf(2))));
        go(&mut desks, StageMove::Focus(1));
        assert_eq!(go(&mut desks, pull(3)), [FlyToStage(3)]);
        let tree = row(col(leaf(1), leaf(3)), leaf(2));
        assert_eq!(desks.current().tree(), Some(&tree));
        assert_eq!(active(&desks), 3);
        // Whichever that is.
        go(&mut desks, StageMove::DockToBar(3));
        go(&mut desks, StageMove::Focus(2));
        go(&mut desks, pull(3));
        let tree = row(leaf(1), col(leaf(2), leaf(3)));
        assert_eq!(desks.current().tree(), Some(&tree));
        // A square pulled nowhere stays where it is, and is active.
        assert_eq!(go(&mut desks, pull(2)), []);
        assert_eq!(desks.current().tree(), Some(&tree));
        assert_eq!(active(&desks), 2);
    }

    #[test]
    fn a_tab_dropped_on_a_square_splits_it_or_changes_places_with_it() {
        let split = |side| DropAction::Split(side);
        let mut desks = with_squares(3);
        go(&mut desks, StageMove::DockToBar(3));
        let mv = StageMove::PullToStage {
            tab: 3,
            drop: Some((1, split(SplitSide::Top))),
            ratio: Some(0.25),
        };
        assert_eq!(go(&mut desks, mv), [FlyToStage(3)]);
        let above = BspNode::split(SplitAxis::Col, 0.25, leaf(3), leaf(1));
        assert_eq!(desks.current().tree(), Some(&row(above.clone(), leaf(2))));
        // A square goes elsewhere, and nothing flies.
        let moved = go(&mut desks, drop_on(2, 1, split(SplitSide::Left)));
        assert_eq!(moved, []);
        let tree = BspNode::split(SplitAxis::Col, 0.25, leaf(3), row(leaf(2), leaf(1)));
        assert_eq!(desks.current().tree(), Some(&tree));
        // Two squares change places.
        assert_eq!(go(&mut desks, drop_on(3, 1, DropAction::Swap)), []);
        let tree = BspNode::split(SplitAxis::Col, 0.25, leaf(1), row(leaf(2), leaf(3)));
        assert_eq!(desks.current().tree(), Some(&tree));
        assert_eq!(active(&desks), 3);
        // A docked one takes the square's place, and the square goes to the bar.
        go(&mut desks, StageMove::DockToBar(2));
        let swapped = go(&mut desks, drop_on(2, 1, DropAction::Swap));
        assert_eq!(swapped, [FlyToBar(1), FlyToStage(2)]);
        let tree = BspNode::split(SplitAxis::Col, 0.25, leaf(2), leaf(3));
        assert_eq!(desks.current().tree(), Some(&tree));
        assert_eq!(active(&desks), 2);
    }

    #[test]
    fn a_docked_square_leaves_the_next_one_active_and_the_last_one_an_empty_stage() {
        let mut desks = with_squares(3);
        // On the stage: 1, then 2 above 3.
        assert_eq!(go(&mut desks, StageMove::DockToBar(1)), [FlyToBar(1)]);
        assert_eq!(active(&desks), 3, "it was not the active one");
        assert_eq!(go(&mut desks, StageMove::DockToBar(3)), [FlyToBar(3)]);
        assert_eq!(active(&desks), 2);
        go(&mut desks, StageMove::DockToBar(2));
        assert_eq!((on_stage(&desks), active(&desks)), (vec![], 1));
        assert!(desks.on_screen().is_empty());
        assert_eq!(desks.layout(STAGE, false), StageLayout::default());
        // Back on an empty stage, it has it alone.
        assert_eq!(go(&mut desks, pull(2)), [FlyToStage(2)]);
        assert_eq!(desks.frame_mode(false), StageFrameMode::SoloBleed);

        // The one after it, not the one before.
        let mut desks = with_squares(3);
        go(&mut desks, StageMove::Focus(2));
        go(&mut desks, StageMove::DockToBar(2));
        assert_eq!(active(&desks), 3);
    }

    #[test]
    fn one_square_alone_and_back_to_several() {
        let mut desks = with_squares(4);
        let effects = go(&mut desks, StageMove::Solo(2));
        assert_eq!(effects, [FlyToBar(1), FlyToBar(3), FlyToBar(4)]);
        assert_eq!((on_stage(&desks), active(&desks)), (vec![2], 2));
        assert_eq!(go(&mut desks, StageMove::Solo(2)), []);
        // A docked one takes the stage.
        let effects = go(&mut desks, StageMove::Solo(4));
        assert_eq!(effects, [FlyToBar(2), FlyToStage(4)]);

        // With nothing to go back to the bar's first tabs come, as many as there is room for.
        go(&mut desks, StageMove::Open { beside: None });
        go(&mut desks, StageMove::DockToBar(5));
        assert_eq!(desks.current().before(), None);
        assert_eq!(desks.current().waiting(), [1, 2, 3]);
        let effects = go(&mut desks, StageMove::Spread);
        assert_eq!(effects, [FlyToStage(1), FlyToStage(2), FlyToStage(3)]);
        let grid = BspNode::balanced(&[4, 1, 2, 3]).unwrap();
        assert_eq!(desks.current().tree(), Some(&grid));
        assert_eq!(active(&desks), 4);
        assert!(desks.current().waiting().is_empty(), "5 has no room");
        let refused = desks.apply(StageMove::Spread);
        assert_eq!(refused, Err(StageRefused::NothingToSpread));

        // On an empty stage the first of them is active.
        let mut desks = with_squares(2);
        for tab in [1, 2] {
            go(&mut desks, StageMove::DockToBar(tab));
        }
        go(&mut desks, StageMove::Spread);
        assert_eq!((on_stage(&desks), active(&desks)), (vec![1, 2], 1));
    }

    /// How the stage in front is, and what is known of its tabs.
    fn arranged(desks: &Desks) -> (Option<BspNode>, Option<TabKey>) {
        let desk = desks.current();
        (desk.tree().cloned(), desk.active())
    }

    /// However the stage of `desks` is, what puts squares away has something that puts them back, and in a
    /// narrow window the same of them show then.
    fn comes_back(desks: &Desks) {
        let squares = desks.current().squares();
        if squares.is_empty() {
            return;
        }
        let as_it_was = arranged(desks);
        let shown = desks.on_screen();
        let mut other = desks.clone();
        go(&mut other, StageMove::OpenGroup(1));
        go_active(&mut other, StageMove::Close);
        assert_eq!(arranged(&other), as_it_was, "a new tab, closed again");
        assert_eq!(other.on_screen(), shown, "a new tab, closed again");
        assert_eq!(other.current().before(), desks.current().before());
        if squares.len() < 2 {
            return;
        }
        for tab in desks.current().tabs() {
            let mut alone = desks.clone();
            go(&mut alone, StageMove::Solo(tab));
            go(&mut alone, StageMove::Spread);
            assert_eq!(arranged(&alone), as_it_was, "{tab} alone, and back");
            assert_eq!(alone.on_screen(), shown, "{tab} alone, and back");
        }
        for by in 0..squares.len() {
            let mut fewer = desks.clone();
            for n in 0..squares.len() {
                let square = squares[(by + n) % squares.len()];
                go(&mut fewer, StageMove::DockToBar(square));
            }
            for _ in 0..squares.len() {
                let last = fewer.bring_back_last().expect("one is in the bar");
                go(&mut fewer, last);
            }
            assert_eq!(arranged(&fewer).0, as_it_was.0, "docked, and brought back");
            // The one that came last is active, and shows.
            if shown.contains(&active(&fewer)) {
                assert_eq!(fewer.on_screen(), shown, "docked, and brought back");
            }
        }
    }

    /// Three squares of different sizes, 1 the active one, and `others` docked tabs.
    fn uneven(others: usize) -> Desks {
        let mut desks = with_squares(3);
        let resize = |path: &[bool], ratio| StageMove::Resize {
            path: path.to_vec(),
            ratio,
        };
        go(&mut desks, resize(&[], 0.7));
        go(&mut desks, resize(&[true], 0.3));
        for _ in 0..others {
            go(&mut desks, StageMove::Open { beside: None });
            go_active(&mut desks, StageMove::DockToBar);
        }
        go(&mut desks, StageMove::Focus(1));
        let right = BspNode::split(SplitAxis::Col, 0.3, leaf(2), leaf(3));
        let tree = BspNode::split(SplitAxis::Row, 0.7, leaf(1), right);
        assert_eq!(arranged(&desks), (Some(tree), Some(1)));
        desks
    }

    #[test]
    fn a_stage_of_which_one_square_was_left_is_put_back_as_it_was() {
        let mut desks = uneven(2);
        let as_it_was = arranged(&desks);
        go(&mut desks, StageMove::Solo(2));
        assert_eq!(desks.current().before(), as_it_was.0.as_ref());
        assert_eq!(desks.current().waiting(), [1, 3]);
        // The same square, and not the tabs that were in the bar all along.
        let effects = go(&mut desks, StageMove::Spread);
        assert_eq!(effects, [FlyToStage(1), FlyToStage(3)]);
        assert_eq!(arranged(&desks), as_it_was);
        assert_eq!(desks.current().before(), None);
        assert_eq!(desks.current().waiting(), [4]);

        // Whichever square it is meanwhile, and with none. One that was not there goes to the bar.
        go(&mut desks, StageMove::Solo(2));
        for mv in [
            StageMove::Solo(1),
            pull(1),
            StageMove::DockToBar(1),
            StageMove::ResetBalancedGrid,
            pull(3),
            drop_on(5, 3, DropAction::Swap),
            StageMove::OpenGroup(1),
            StageMove::DockToBar(6),
            StageMove::ToggleLock(3),
            StageMove::Solo(4),
        ] {
            go(&mut desks, mv.clone());
            assert_eq!(desks.current().before(), as_it_was.0.as_ref(), "{mv:?}");
        }
        let effects = go(&mut desks, StageMove::Spread);
        let came = [1, 2, 3].map(FlyToStage);
        assert_eq!(effects, [&[FlyToBar(4)][..], &came].concat());
        assert_eq!(arranged(&desks), as_it_was);
    }

    #[test]
    fn a_new_tab_that_is_closed_again_leaves_the_stage_as_it_was() {
        let mut desks = uneven(1);
        let as_it_was = arranged(&desks);
        go(&mut desks, StageMove::OpenGroup(1));
        assert_eq!((on_stage(&desks), active(&desks)), (vec![5], 5));
        let effects = go(&mut desks, StageMove::Close(5));
        let came = [1, 2, 3].map(FlyToStage);
        let closed = Closed { tab: 5, index: 4 };
        assert_eq!(effects, [&[closed][..], &came].concat());
        assert_eq!(arranged(&desks), as_it_was);
        // One of the squares themselves: the others come back.
        go(&mut desks, StageMove::Solo(1));
        go(&mut desks, StageMove::Close(1));
        let right = BspNode::split(SplitAxis::Col, 0.3, leaf(2), leaf(3));
        assert_eq!(arranged(&desks), (Some(right), Some(2)));
        // A docked one that is closed brings none of them.
        go(&mut desks, StageMove::Solo(2));
        assert_eq!(go(&mut desks, StageMove::Close(4)).len(), 1);
        assert_eq!(on_stage(&desks), [2]);
    }

    /// What came to the bar from another desk was on no stage of this one.
    #[test]
    fn a_tab_from_another_desk_is_none_that_was_alone_here() {
        for with_two in [false, true] {
            let mut desks = with_squares(if with_two { 2 } else { 1 });
            go(&mut desks, StageMove::Solo(1));
            let before = desks.current().before().cloned();
            assert_eq!(before.is_some(), with_two);
            go(&mut desks, StageMove::SwitchDesk(1));
            go(&mut desks, StageMove::Open { beside: None });
            let moved = active(&desks);
            go(&mut desks, StageMove::SwitchDesk(0));
            go(&mut desks, StageMove::OpenGroup(1));
            let new = active(&desks);
            go(&mut desks, StageMove::SwitchDesk(1));
            let (tab, desk) = (moved, 0);
            go(&mut desks, StageMove::MoveToDesk { tab, desk });
            go(&mut desks, StageMove::SwitchDesk(0));
            assert_eq!(on_stage(&desks), [new]);
            go(&mut desks, StageMove::Close(new));
            assert_eq!(on_stage(&desks), [1]);
            assert_eq!(desks.current().before(), before.as_ref());
            // Where no other one was alone it is the one put there last.
            go(&mut desks, StageMove::Close(1));
            assert_eq!(on_stage(&desks), [moved]);
        }
    }

    #[test]
    fn a_tab_that_was_alone_is_alone_again_once_the_one_after_it_is_closed() {
        // One shows, and tabs are on both sides of it in the bar.
        let mut desks = with_squares(4);
        for tab in [1, 3, 4] {
            go(&mut desks, StageMove::DockToBar(tab));
        }
        assert_eq!(
            (arranged(&desks).0, arranged(&desks).1),
            (Some(leaf(2)), Some(2))
        );
        let closed = |tab, index| Closed { tab, index };
        go(&mut desks, StageMove::OpenGroup(1));
        go(&mut desks, StageMove::OpenGroup(1));
        assert_eq!(
            go(&mut desks, StageMove::Close(6)),
            [closed(6, 5), FlyToStage(5)]
        );
        assert_eq!(
            go(&mut desks, StageMove::Close(5)),
            [closed(5, 4), FlyToStage(2)]
        );
        assert_eq!(arranged(&desks), (Some(leaf(2)), Some(2)));
        // From one tab to another, in the bar.
        let click = desks.to_show(3);
        go(&mut desks, click);
        go(&mut desks, StageMove::Close(3));
        assert_eq!(on_stage(&desks), [2]);
        // Then those that went before it, the last one first.
        go(&mut desks, StageMove::Close(2));
        assert_eq!(on_stage(&desks), [4]);
        // One that never was on the stage was not put away: here it is the next one all the same.
        let mut desks = Desks::new();
        go(&mut desks, follow(1, "/a", true));
        go(&mut desks, follow(1, "/b", true));
        go(&mut desks, StageMove::Close(1));
        assert_eq!(on_stage(&desks), [2]);

        // A stage that is remembered waits until the tab that had it alone after that is closed too.
        let mut desks = uneven(1);
        let as_it_was = arranged(&desks);
        go(&mut desks, StageMove::Solo(2));
        go(&mut desks, StageMove::OpenGroup(1));
        go(&mut desks, StageMove::Close(5));
        assert_eq!(arranged(&desks), (Some(leaf(2)), Some(2)));
        assert_eq!(desks.current().before(), as_it_was.0.as_ref());
        go(&mut desks, StageMove::Solo(4));
        go(&mut desks, StageMove::Close(4));
        assert_eq!(on_stage(&desks), [2]);
        go(&mut desks, StageMove::Close(2));
        assert_eq!(on_stage(&desks), [1, 3]);

        // It does not wait for one that was alone and was put away itself: the stage was empty since.
        let mut desks = uneven(1);
        go(&mut desks, StageMove::Solo(2));
        go(&mut desks, StageMove::DockToBar(2));
        assert_eq!(arranged(&desks).0, None);
        go(&mut desks, StageMove::OpenGroup(1));
        go(&mut desks, StageMove::Close(5));
        assert_eq!(arranged(&desks), as_it_was);
        // With nothing remembered it is the one that was put away last, as before.
        let mut desks = with_squares(3);
        for tab in [1, 3, 2] {
            go(&mut desks, StageMove::DockToBar(tab));
        }
        go(&mut desks, StageMove::OpenGroup(1));
        go(&mut desks, StageMove::Close(4));
        assert_eq!(on_stage(&desks), [2]);
    }

    #[test]
    fn a_narrow_window_shows_the_same_squares_of_a_stage_that_is_back() {
        let narrow = |squares| {
            let mut desks = with_squares(squares);
            go(&mut desks, StageMove::Resized(NARROW_PX));
            let two = StageMove::SetMobileMode(MobileStageMode::TwoUpSplit);
            go(&mut desks, two);
            go(&mut desks, StageMove::Focus(2));
            go(&mut desks, StageMove::Focus(3));
            assert_eq!((desks.on_screen(), active(&desks)), (vec![2, 3], 3));
            desks
        };
        for (squares, back) in [
            (4, [StageMove::Solo(3), StageMove::Spread]),
            (4, [StageMove::Solo(1), StageMove::Spread]),
            (4, [StageMove::OpenGroup(1), StageMove::Close(5)]),
            (3, [StageMove::DockToBar(2), StageMove::BringBack(2)]),
        ] {
            let mut desks = narrow(squares);
            for mv in back.clone() {
                go(&mut desks, mv);
            }
            assert_eq!(desks.on_screen(), [2, 3], "{back:?}");
        }
        let mut desks = narrow(4);
        // Of a stage from when the window was wide it shows what is nearest to what it showed since.
        go(&mut desks, StageMove::Resized(1000.0));
        go(&mut desks, StageMove::DockToBar(2));
        go(&mut desks, StageMove::Resized(NARROW_PX));
        go(&mut desks, StageMove::Focus(1));
        assert_eq!(desks.on_screen(), [1, 3]);
        go(&mut desks, StageMove::BringBack(2));
        assert_eq!(desks.on_screen(), [1, 2]);
    }

    #[test]
    fn a_closed_tab_is_taken_out_of_the_stage_that_is_remembered() {
        let mut desks = uneven(0);
        go(&mut desks, StageMove::OpenGroup(1));
        // It was the active one there: the one after it is instead.
        go(&mut desks, StageMove::Close(1));
        let right = BspNode::split(SplitAxis::Col, 0.3, leaf(2), leaf(3));
        assert_eq!(desks.current().before(), Some(&right));
        let mut back = desks.clone();
        go(&mut back, StageMove::Spread);
        assert_eq!(arranged(&back), (Some(right), Some(2)));
        // One square is no stage to go back to.
        go(&mut desks, StageMove::Close(3));
        assert_eq!(desks.current().before(), None);
        go(&mut desks, StageMove::Spread);
        assert_eq!(arranged(&desks), (Some(row(leaf(4), leaf(2))), Some(4)));
        // One that is had again is another tab.
        let mut desks = uneven(0);
        go(&mut desks, StageMove::Solo(1));
        go(&mut desks, StageMove::Close(3));
        go(&mut desks, reopen(0, 0, 2, false));
        assert_eq!(on_stage(&desks), [4]);
        go(&mut desks, StageMove::Spread);
        assert_eq!(on_stage(&desks), [1, 2]);
    }

    #[test]
    fn another_stage_of_several_takes_the_place_of_the_one_remembered() {
        for mv in [
            StageMove::Open { beside: None },
            pull(4),
            drop_on(2, 1, DropAction::Split(SplitSide::Left)),
            StageMove::BringBack(3),
            StageMove::OpenGroup(2),
            result(1, "/a", false),
        ] {
            let mut desks = uneven(1);
            go(&mut desks, StageMove::Solo(1));
            assert!(desks.current().before().is_some());
            go(&mut desks, mv.clone());
            assert_eq!(desks.current().before(), None, "{mv:?}");
            // It is the one that is remembered next.
            let as_it_was = arranged(&desks);
            go_active(&mut desks, StageMove::Solo);
            go(&mut desks, StageMove::Spread);
            assert_eq!(arranged(&desks), as_it_was, "{mv:?}");
        }
        // Two squares of which one is docked: nobody asked for one alone.
        let mut desks = with_squares(2);
        go(&mut desks, StageMove::DockToBar(1));
        assert_eq!(desks.current().before(), None);
        go(&mut desks, StageMove::Solo(2));
        assert_eq!(desks.current().before(), None, "it was alone already");
    }

    #[test]
    fn each_desk_remembers_its_own_stage() {
        let mut desks = uneven(0);
        let first = arranged(&desks);
        go(&mut desks, StageMove::Solo(3));
        go(&mut desks, StageMove::SwitchDesk(1));
        assert_eq!(desks.current().before(), None);
        go(&mut desks, StageMove::Open { beside: None });
        let second = arranged(&desks);
        go(&mut desks, StageMove::OpenGroup(1));
        go(&mut desks, StageMove::SwitchDesk(0));
        go(&mut desks, StageMove::Spread);
        assert_eq!(arranged(&desks), first);
        go(&mut desks, StageMove::SwitchDesk(1));
        go_active(&mut desks, StageMove::Close);
        assert_eq!(arranged(&desks), second);
    }

    #[test]
    fn the_tab_put_away_last_comes_back_to_its_side_and_size() {
        let mut desks = uneven(2);
        let as_it_was = arranged(&desks).0;
        // 1 is left of the two others, which stay as they are.
        go(&mut desks, StageMove::DockToBar(1));
        let mv = desks.bring_back_last();
        assert_eq!(mv, Some(StageMove::BringBack(1)), "4 and 5 were before it");
        assert_eq!(go(&mut desks, mv.unwrap()), [FlyToStage(1)]);
        assert_eq!((arranged(&desks).0, active(&desks)), (as_it_was, 1));

        // Of what it stood beside only 2 is there: 3 is as much of the room as 2 and 3 had.
        go(&mut desks, StageMove::DockToBar(3));
        go(&mut desks, StageMove::DockToBar(2));
        go(&mut desks, StageMove::BringBack(3));
        let two = BspNode::split(SplitAxis::Row, 0.7, leaf(1), leaf(3));
        assert_eq!(desks.current().tree(), Some(&two));
        // One that is a square already stays where it is.
        assert_eq!(go(&mut desks, StageMove::BringBack(1)), []);
        assert_eq!(arranged(&desks), (Some(two), Some(1)));

        // Of several that went at once the last one is that which was active.
        let mut desks = with_squares(4);
        go(&mut desks, StageMove::Focus(2));
        go(&mut desks, StageMove::OpenGroup(1));
        let mut back = Vec::new();
        for _ in 0..3 {
            back.push(desks.current().put_away_last().unwrap());
            go(&mut desks, StageMove::BringBack(*back.last().unwrap()));
        }
        assert_eq!(back, [2, 4, 3]);
    }

    #[test]
    fn a_tab_whose_place_another_may_have_comes_beside_the_active_square() {
        // 3 took the place of 2.
        let mut desks = with_squares(3);
        go(&mut desks, StageMove::DockToBar(3));
        go(&mut desks, drop_on(3, 2, DropAction::Swap));
        assert_eq!(desks.bring_back_last(), Some(StageMove::BringBack(2)));
        go(&mut desks, StageMove::BringBack(2));
        let tree = row(leaf(1), col(leaf(3), leaf(2)));
        assert_eq!(desks.current().tree(), Some(&tree));
        // Once 3 is gone again, the place is there.
        let mut desks = with_squares(3);
        go(&mut desks, StageMove::DockToBar(3));
        let wide = StageMove::Resize {
            path: vec![],
            ratio: 0.7,
        };
        go(&mut desks, wide);
        go(&mut desks, drop_on(3, 2, DropAction::Swap));
        go(&mut desks, StageMove::Close(3));
        go(&mut desks, StageMove::BringBack(2));
        let tree = BspNode::split(SplitAxis::Row, 0.7, leaf(1), leaf(2));
        assert_eq!(desks.current().tree(), Some(&tree));
        // It had the stage alone: there is no place it was at.
        let mut desks = with_squares(2);
        go(&mut desks, StageMove::DockToBar(1));
        go(&mut desks, StageMove::Solo(1));
        assert_eq!(desks.bring_back_last(), Some(StageMove::BringBack(2)));
        go(&mut desks, StageMove::BringBack(2));
        assert_eq!(desks.current().tree(), Some(&row(leaf(1), leaf(2))));
        // On an empty stage it is alone.
        let mut desks = with_squares(2);
        go(&mut desks, StageMove::DockToBar(1));
        go(&mut desks, StageMove::DockToBar(2));
        assert_eq!(active(&desks), 1);
        let mv = desks.dock_or_pull().unwrap();
        assert_eq!(go(&mut desks, mv), [FlyToStage(2)]);
        assert_eq!(arranged(&desks), (Some(leaf(2)), Some(2)));
    }

    #[test]
    fn a_gutter_is_dragged_and_the_grid_made_even_again() {
        let mut desks = with_squares(3);
        let gutter = desks.layout(STAGE, false).gutters[1].clone();
        let mv = |path: &[bool], ratio| StageMove::Resize {
            path: path.to_vec(),
            ratio,
        };
        go(&mut desks, mv(&gutter.path, 0.7));
        let right = BspNode::split(SplitAxis::Col, 0.7, leaf(2), leaf(3));
        assert_eq!(desks.current().tree(), Some(&row(leaf(1), right)));
        let refused = desks.apply(mv(&[false], 0.7));
        assert_eq!(refused, Err(StageRefused::NoSuchGutter));
        go(&mut desks, StageMove::ResetBalancedGrid);
        assert_eq!(
            desks.current().tree(),
            BspNode::balanced(&[1, 2, 3]).as_ref()
        );
        assert_eq!(active(&desks), 3);
    }

    #[test]
    fn a_group_takes_the_place_of_the_squares() {
        let mut desks = with_squares(2);
        let effects = go(&mut desks, StageMove::OpenGroup(3));
        let flown = [FlyToBar(1), FlyToBar(2)];
        assert_eq!(effects[..2], flown);
        assert_eq!(effects[2..], [Opened(3), Opened(4), Opened(5)]);
        assert_eq!(
            desks.current().tree(),
            BspNode::balanced(&[3, 4, 5]).as_ref()
        );
        assert_eq!((active(&desks), desks.current().len()), (3, 5));
        for n in [0, 5] {
            let refused = desks.apply(StageMove::OpenGroup(n));
            assert_eq!(refused, Err(StageRefused::GroupSize(n)));
        }
    }

    #[test]
    fn a_closed_tab_leaves_another_in_its_place() {
        // A square among others: the next one is active.
        let mut desks = with_squares(3);
        let closed = |tab, index| Closed { tab, index };
        go(&mut desks, StageMove::Focus(2));
        assert_eq!(go(&mut desks, StageMove::Close(2)), [closed(2, 1)]);
        assert_eq!((on_stage(&desks), active(&desks)), (vec![1, 3], 3));
        // The only square: the tab that was put in the bar last comes on the stage.
        go(&mut desks, StageMove::Open { beside: None });
        go(&mut desks, StageMove::DockToBar(1));
        go(&mut desks, StageMove::DockToBar(4));
        let effects = go(&mut desks, StageMove::Close(3));
        assert_eq!(effects, [closed(3, 1), FlyToStage(4)]);
        assert_eq!((on_stage(&desks), active(&desks)), (vec![4], 4));
        let effects = go(&mut desks, StageMove::Close(4));
        assert_eq!(effects, [closed(4, 1), FlyToStage(1)]);
        // The last tab: an empty one is there instead, with a key of its own.
        let effects = go(&mut desks, StageMove::Close(1));
        assert_eq!(effects, [closed(1, 0), Opened(5)]);
        assert_eq!((on_stage(&desks), active(&desks)), (vec![5], 5));

        // Docked ones come and go without the stage.
        let mut desks = with_squares(3);
        go(&mut desks, StageMove::Solo(2));
        assert_eq!(go(&mut desks, StageMove::Close(1)), [closed(1, 0)]);
        assert_eq!((on_stage(&desks), active(&desks)), (vec![2], 2));
        go(&mut desks, StageMove::DockToBar(2));
        assert_eq!(go(&mut desks, StageMove::Close(2)), [closed(2, 0)]);
        assert_eq!((on_stage(&desks), active(&desks)), (vec![], 3));
    }

    #[test]
    fn search_results_open_in_one_square_beside_the_search() {
        let mut desks = Desks::new();
        let navigate = |tab, path: &str| Navigate {
            tab,
            link: link(path),
        };
        let effects = go(&mut desks, result(1, "/a", false));
        assert_eq!(effects, [Opened(2), navigate(2, "/a")]);
        let two = BspNode::split(SplitAxis::Row, 0.44, leaf(1), leaf(2));
        assert_eq!(desks.current().tree(), Some(&two));
        // The search keeps the keys, and the next result opens in the same square.
        assert_eq!(active(&desks), 1);
        go(&mut desks, StageMove::Focus(2));
        assert_eq!(go(&mut desks, result(1, "/b", false)), [navigate(2, "/b")]);
        assert_eq!(desks.current().tree(), Some(&two));
        assert_eq!(active(&desks), 1);

        // Asked for by itself, one opens in a square of its own, and the companion stays.
        let effects = go(&mut desks, result(1, "/c", true));
        assert_eq!(effects, [Opened(3), navigate(3, "/c")]);
        let tree = BspNode::split(SplitAxis::Row, 0.44, leaf(1), col(leaf(2), leaf(3)));
        assert_eq!(desks.current().tree(), Some(&tree));
        assert_eq!(go(&mut desks, result(1, "/d", false)), [navigate(2, "/d")]);

        // The user put the companion away, or closed it: what it shows stays, and the next result
        // has a new one.
        for (mv, new) in [(StageMove::DockToBar(2), 4), (StageMove::Close(4), 5)] {
            go(&mut desks, mv);
            let effects = go(&mut desks, result(1, "/e", false));
            assert_eq!(effects, [Opened(new), navigate(new, "/e")]);
        }
    }

    #[test]
    fn a_result_opened_on_a_full_stage_docks_neither_the_search_nor_its_companion() {
        let mut desks = Desks::new();
        go(&mut desks, result(1, "/a", false));
        for _ in 0..2 {
            go(&mut desks, StageMove::Open { beside: None });
        }
        // 1 is the oldest, then its companion, 2; neither is active.
        assert_eq!((on_stage(&desks), active(&desks)), (vec![1, 2, 3, 4], 4));
        let effects = go(&mut desks, result(1, "/b", true));
        assert_eq!(effects[..2], [AutoDocked(3), Opened(5)]);
        // With no companion there, the oldest but the search goes.
        go(&mut desks, StageMove::DockToBar(2));
        go(&mut desks, StageMove::Open { beside: None });
        assert_eq!(on_stage(&desks), [1, 4, 5, 6]);
        let effects = go(&mut desks, result(1, "/c", false));
        assert_eq!(effects[..2], [AutoDocked(4), Opened(7)]);
        assert_eq!(desks.current().meta(1).unwrap().companion, Some(7));
    }

    #[test]
    fn a_locked_square_is_read_by_none_and_a_muted_one_not_by_that_reader() {
        let mut desks = with_squares(3);
        assert_eq!(desks.may_read(Some(1), 2), Ok(()));
        assert_eq!(desks.may_read(None, 2), Ok(()));
        let locked = |tab, locked| [LockChanged { tab, locked }];
        assert_eq!(go(&mut desks, StageMove::ToggleLock(2)), locked(2, true));
        for reader in [Some(1), Some(3), None] {
            let refused = desks.may_read(reader, 2);
            assert_eq!(refused, Err(ContextRefused::SquareLocked));
        }
        // Wherever it is, as long as it is locked.
        go(&mut desks, StageMove::DockToBar(2));
        assert_eq!(desks.may_read(None, 2), Err(ContextRefused::SquareLocked));
        assert_eq!(go(&mut desks, StageMove::ToggleLock(2)), locked(2, false));
        assert_eq!(desks.may_read(None, 2), Err(ContextRefused::NotOnScreen));
        go(&mut desks, pull(2));
        assert_eq!(desks.may_read(None, 2), Ok(()));

        let mute = StageMove::ToggleContext {
            reader: 1,
            square: 2,
        };
        go(&mut desks, mute.clone());
        assert_eq!(desks.may_read(Some(1), 2), Err(ContextRefused::Muted));
        assert_eq!(desks.may_read(Some(3), 2), Ok(()));
        go(&mut desks, mute.clone());
        assert_eq!(desks.may_read(Some(1), 2), Ok(()));
        // A reader that was closed takes what it was to leave out with it: it reads nothing. A
        // docked one reads on.
        go(&mut desks, mute);
        go(&mut desks, StageMove::DockToBar(3));
        assert_eq!(desks.may_read(Some(3), 2), Ok(()));
        go(&mut desks, StageMove::Close(1));
        for gone in [1, 99] {
            let refused = desks.may_read(Some(gone), 2);
            assert_eq!(refused, Err(ContextRefused::ReaderGone));
        }
        // On another desk, nothing of this one is on screen, and nothing of this one reads.
        go(&mut desks, StageMove::SwitchDesk(1));
        assert_eq!(desks.may_read(None, 2), Err(ContextRefused::NotOnScreen));
        assert_eq!(on_stage(&desks), [4]);
        assert_eq!(desks.may_read(None, 4), Ok(()));
        assert_eq!(desks.may_read(Some(2), 4), Err(ContextRefused::ReaderGone));
    }

    #[test]
    fn a_tab_is_locked_wherever_it_is_and_after_it_was_closed() {
        let mut desks = with_squares(3);
        assert!((1..=3).all(|tab| !desks.is_locked(tab)));
        go(&mut desks, StageMove::ToggleLock(1));
        go(&mut desks, StageMove::ToggleLock(2));
        go(&mut desks, StageMove::DockToBar(1));
        go(&mut desks, StageMove::SwitchDesk(1));
        assert!(desks.is_locked(1) && desks.is_locked(2) && !desks.is_locked(3));
        // On another desk it is not on screen either: that it is locked is what is said.
        assert_eq!(desks.may_read(None, 2), Err(ContextRefused::SquareLocked));
        go(&mut desks, StageMove::SwitchDesk(0));
        go(&mut desks, StageMove::ToggleLock(1));
        for tab in 1..=3 {
            go(&mut desks, StageMove::Close(tab));
        }
        assert!(!desks.is_locked(1) && desks.is_locked(2) && !desks.is_locked(3));
    }

    #[test]
    fn an_empty_tab_was_asked_for_or_is_there_by_itself() {
        let mut desks = with_squares(1);
        let search = StageMove::OpenSearchResult {
            search: 1,
            link: link("/a"),
            force_split: false,
        };
        for (mv, by_itself) in [
            (StageMove::Open { beside: None }, false),
            (search, false),
            (StageMove::OpenGroup(1), false),
            (StageMove::SwitchDesk(1), true),
            (StageMove::Close(5), true),
            (StageMove::AddDesk, true),
            (to_desk(7, 0), true),
        ] {
            assert_eq!(mv.opens_by_itself(), by_itself, "{mv:?}");
            let effects = go(&mut desks, mv);
            assert!(effects.iter().any(|effect| matches!(effect, Opened(_))));
        }
    }

    #[test]
    fn each_desk_keeps_its_own_tabs_and_stage() {
        let mut desks = with_squares(2);
        let first = desks.current().clone();
        // One that was never in front gets an empty tab.
        assert_eq!(go(&mut desks, StageMove::SwitchDesk(2)), [Opened(3)]);
        assert_eq!((on_stage(&desks), desks.current_index()), (vec![3], 2));
        assert_eq!(desks.find(3), Some((2, 0)));
        assert_eq!(desks.find(2), Some((0, 1)));
        assert!(!desks.is_on_screen(2));
        // Its moves are for its own tabs.
        let refused = desks.apply(pull(1));
        assert_eq!(refused, Err(StageRefused::NoSuchTab(1)));
        assert_eq!(desks.all()[0], first);
        assert_eq!(go(&mut desks, StageMove::SwitchDesk(0)), []);
        assert_eq!((on_stage(&desks), active(&desks)), (vec![1, 2], 2));
        // Back on it, no second one is opened.
        assert_eq!(go(&mut desks, StageMove::SwitchDesk(2)), []);

        for n in DEFAULT_DESKS..MAX_DESKS {
            assert_eq!(go(&mut desks, StageMove::AddDesk).len(), 1);
            assert_eq!((desks.all().len(), desks.current_index()), (n + 1, n));
        }
        let refused = desks.apply(StageMove::AddDesk);
        assert_eq!(refused, Err(StageRefused::TooManyDesks));
        let refused = desks.apply(StageMove::SwitchDesk(9));
        assert_eq!(refused, Err(StageRefused::NoSuchDesk(9)));
    }

    #[test]
    fn a_narrow_window_shows_the_active_square_or_two() {
        let mut desks = with_squares(4);
        go(&mut desks, StageMove::SetDockEdge(DockEdge::Left));
        go(&mut desks, StageMove::Resized(NARROW_PX + 1.0));
        assert_eq!(desks.on_screen().len(), 4);
        assert_eq!(desks.bar_edge(), DockEdge::Left);
        go(&mut desks, StageMove::Resized(NARROW_PX));
        assert_eq!(desks.on_screen(), [4]);
        assert_eq!(desks.bar_edge(), DockEdge::Top);
        assert_eq!(desks.frame_mode(false), StageFrameMode::FramedTiles);
        let layout = desks.layout(STAGE, false);
        assert_eq!(layout.rects[&4], TileRect::new(10.0, 10.0, 980.0, 580.0));
        assert!(layout.gutters.is_empty());

        go(
            &mut desks,
            StageMove::SetMobileMode(MobileStageMode::TwoUpSplit),
        );
        // From left to right and from top to bottom: 1, 2, 3, 4.
        assert_eq!(desks.current().squares(), [1, 2, 3, 4]);
        for (active, shown) in [(1, [1, 2]), (2, [1, 2]), (3, [2, 3]), (4, [3, 4])] {
            go(&mut desks, StageMove::Focus(active));
            assert_eq!(desks.on_screen(), shown);
            assert!(desks.is_on_screen(active));
        }
        let layout = desks.layout(STAGE, false);
        assert_eq!(layout.rects[&3], TileRect::new(10.0, 10.0, 980.0, 285.0));
        assert_eq!(layout.rects[&4], TileRect::new(10.0, 305.0, 980.0, 285.0));
        // A gutter of it would be one of the desk's splits.
        assert!(layout.gutters.is_empty());
        // A result that would not show beside its search is active instead of it.
        go(&mut desks, StageMove::Focus(1));
        go(&mut desks, StageMove::Solo(1));
        go(&mut desks, result(1, "/a", false));
        assert_eq!((active(&desks), desks.on_screen()), (1, vec![1, 5]));
        go(&mut desks, StageMove::SetMobileMode(MobileStageMode::OneUp));
        go(&mut desks, result(1, "/b", false));
        assert_eq!((active(&desks), desks.on_screen()), (5, vec![5]));
    }

    #[test]
    fn what_a_narrow_window_shows_moves_only_when_the_active_square_would_not_show() {
        let mut desks = with_squares(4);
        go(&mut desks, StageMove::Focus(2));
        go(&mut desks, StageMove::Resized(NARROW_PX));
        let two = StageMove::SetMobileMode(MobileStageMode::TwoUpSplit);
        go(&mut desks, two.clone());
        assert_eq!(desks.on_screen(), [2, 3]);
        let layout = desks.layout(STAGE, false);
        for (tab, shown) in [
            (3, [2, 3]),
            (2, [2, 3]),
            (1, [1, 2]),
            (2, [1, 2]),
            (4, [3, 4]),
        ] {
            go(&mut desks, StageMove::Focus(tab));
            assert_eq!(desks.on_screen(), shown, "{tab}");
        }
        go(&mut desks, StageMove::Focus(3));
        go(&mut desks, StageMove::Focus(2));
        assert_eq!(desks.on_screen(), [2, 3]);
        assert_eq!(desks.layout(STAGE, false), layout, "where they were");
        // Whatever else is done with the ones that show.
        go(&mut desks, StageMove::ToggleLock(3));
        go(&mut desks, StageMove::Focus(3));
        go(&mut desks, drop_on(3, 2, DropAction::Swap));
        assert_eq!((active(&desks), desks.on_screen()), (3, vec![3, 2]));
        go(&mut desks, StageMove::DockToBar(1));
        assert_eq!(desks.on_screen(), [3, 2]);
        // With one shown it is the active one.
        go(&mut desks, StageMove::SetMobileMode(MobileStageMode::OneUp));
        for tab in [2, 4, 3] {
            go(&mut desks, StageMove::Focus(tab));
            assert_eq!(desks.on_screen(), [tab]);
        }
        // What showed before the window was wide is forgotten.
        go(&mut desks, two);
        go(&mut desks, StageMove::Resized(1200.0));
        go(&mut desks, StageMove::Focus(2));
        go(&mut desks, StageMove::Resized(NARROW_PX));
        assert_eq!(desks.on_screen(), [2, 4]);
        // The upper one goes below the other, and one that did not show takes the place of the upper one.
        let mut desks = with_squares(4);
        go(&mut desks, StageMove::Resized(NARROW_PX));
        let two = StageMove::SetMobileMode(MobileStageMode::TwoUpSplit);
        go(&mut desks, two);
        go(&mut desks, StageMove::Focus(2));
        assert_eq!(desks.on_screen(), [2, 3]);
        let below = DropAction::Split(SplitSide::Bottom);
        go(&mut desks, drop_on(2, 3, below));
        assert_eq!(desks.on_screen(), [3, 2]);
        go(&mut desks, drop_on(1, 3, DropAction::Swap));
        assert_eq!(desks.on_screen(), [1, 2]);
    }

    #[test]
    fn one_tab_alone_has_no_frame_in_a_narrow_window() {
        let mut desks = with_squares(2);
        go(&mut desks, StageMove::Resized(NARROW_PX));
        assert_eq!(desks.on_screen(), [2]);
        assert_eq!(desks.frame_mode(false), StageFrameMode::FramedTiles);
        go(&mut desks, StageMove::Solo(2));
        assert_eq!(desks.frame_mode(false), StageFrameMode::SoloBleed);
        assert_eq!(desks.layout(STAGE, false).rects[&2], STAGE);
        assert_eq!(desks.frame_mode(true), StageFrameMode::FramedTiles);
    }

    #[test]
    fn what_a_narrow_window_does_not_show_is_not_read_and_comes_back_in_a_wide_one() {
        let mut desks = with_squares(4);
        go(&mut desks, StageMove::SetDockEdge(DockEdge::Left));
        go(&mut desks, StageMove::Resized(NARROW_PX));
        assert_eq!(desks.may_read(None, 4), Ok(()));
        assert_eq!(desks.may_read(None, 1), Err(ContextRefused::NotOnScreen));
        go(&mut desks, StageMove::Resized(1200.0));
        assert_eq!(desks.on_screen(), [1, 2, 3, 4]);
        assert_eq!(desks.bar_edge(), DockEdge::Left);
    }

    /// What `tab` leaves out.
    fn left_out(desks: &Desks, tab: TabKey) -> Vec<TabKey> {
        let meta = desks.all().iter().find_map(|desk| desk.meta(tab));
        meta.unwrap().muted_context.iter().copied().collect()
    }

    #[test]
    fn a_square_left_out_stays_left_out_when_it_is_closed() {
        let mut desks = with_squares(4);
        let context = |square| StageMove::ToggleContext { reader: 1, square };
        for square in [2, 3] {
            go(&mut desks, context(square));
        }
        // A conversation that was told of it can still be on screen.
        go(&mut desks, StageMove::Close(2));
        assert_eq!(left_out(&desks, 1), [2, 3]);
        // Another tab is another square, and one that is gone is not given back.
        go(&mut desks, StageMove::Open { beside: None });
        assert_eq!(desks.may_read(Some(1), active(&desks)), Ok(()));
        let gone = desks.apply(context(2));
        assert_eq!(gone, Err(StageRefused::NoSuchTab(2)));
        go(&mut desks, context(3));
        assert_eq!(left_out(&desks, 1), [2]);
    }

    #[test]
    fn a_tab_that_is_had_again_is_locked_and_left_out_by_each_key_it_had() {
        let mut desks = with_squares(3);
        let context = |square| StageMove::ToggleContext { reader: 1, square };
        go(&mut desks, context(2));
        go(&mut desks, StageMove::Close(2));
        go(&mut desks, reopen(2, 0, 1, false));
        go(&mut desks, StageMove::Close(4));
        go(&mut desks, reopen(4, 0, 1, false));
        // What was told of it before knows it by a key it had.
        for square in [2, 4, 5] {
            assert!(desks.leaves_out(1, square) && !desks.leaves_out(3, square));
        }
        assert_eq!(desks.may_read(Some(1), 5), Err(ContextRefused::Muted));
        go(&mut desks, StageMove::ToggleLock(5));
        assert!([2, 4, 5].iter().all(|square| desks.is_locked(*square)));
        go(&mut desks, StageMove::ToggleLock(5));
        assert!(![2, 4, 5].iter().any(|square| desks.is_locked(*square)));
        // Once it is not left out, nothing of it is.
        go(&mut desks, context(5));
        assert!(![2, 4, 5].iter().any(|square| desks.leaves_out(1, *square)));
        assert!(left_out(&desks, 1).is_empty());
        go(&mut desks, context(5));
        assert!([2, 4, 5].iter().all(|square| desks.leaves_out(1, *square)));
        // It leaves out itself what it did.
        let mv = StageMove::Reopen {
            was: 3,
            desk: 0,
            index: 2,
            locked: false,
            leaves_out: [1].into(),
        };
        go(&mut desks, StageMove::Close(3));
        go(&mut desks, mv);
        assert_eq!(desks.may_read(Some(6), 1), Err(ContextRefused::Muted));
        assert_eq!(desks.may_read(Some(6), 5), Ok(()));
    }

    #[test]
    fn a_tab_leaves_out_what_the_one_it_takes_the_place_of_did() {
        let mut desks = with_squares(4);
        for (reader, square) in [(1, 2), (1, 3), (4, 1), (4, 3)] {
            go(&mut desks, StageMove::ToggleContext { reader, square });
        }
        go(&mut desks, StageMove::Close(2));
        let before = desks.clone();
        assert_eq!(desks.leave_out_as(1, 4), Ok(()));
        // What it left out itself it leaves out still, and the closed one too.
        assert_eq!(left_out(&desks, 4), [1, 2, 3]);
        assert_eq!(left_out(&desks, 1), [2, 3]);
        // It is this alone that changed: with the same said again, everything is as before.
        let meta = desks.desks[0].meta_mut(4).unwrap();
        assert!(Arc::make_mut(&mut meta.muted_context).remove(&2));
        assert_eq!(desks, before);
        // The other way round it does not leave itself out.
        assert_eq!(desks.leave_out_as(4, 1), Ok(()));
        assert_eq!(left_out(&desks, 1), [2, 3]);
        // Wherever the two are.
        go(&mut desks, StageMove::SwitchDesk(1));
        assert_eq!(on_stage(&desks), [5]);
        assert_eq!(desks.leave_out_as(1, 5), Ok(()));
        assert_eq!(left_out(&desks, 5), [2, 3]);
        assert_eq!(desks.leave_out_as(5, 5), Ok(()));
        holds(&desks);
        // One that is closed, or never was, neither takes nor gives.
        for (from, to) in [(1, 2), (1, 9), (2, 1), (9, 1)] {
            let gone = if from == 1 { to } else { from };
            let before = desks.clone();
            let refused = desks.leave_out_as(from, to);
            assert_eq!(refused, Err(StageRefused::NoSuchTab(gone)));
            assert_eq!(desks, before);
        }
    }

    #[test]
    fn a_move_that_cannot_be_made_says_why_and_changes_nothing() {
        use StageRefused::{NoSuchTab, NotOnStage, OntoItself};
        let mut desks = with_squares(3);
        go(&mut desks, StageMove::DockToBar(3));
        let split = DropAction::Split(SplitSide::Left);
        let context = |reader, square| StageMove::ToggleContext { reader, square };
        let open = |tab| StageMove::Open { beside: Some(tab) };
        for (mv, why) in [
            (open(3), NotOnStage(3)),
            (open(9), NoSuchTab(9)),
            (StageMove::Close(9), NoSuchTab(9)),
            (StageMove::Focus(3), NotOnStage(3)),
            (StageMove::Focus(9), NoSuchTab(9)),
            (pull(9), NoSuchTab(9)),
            (drop_on(1, 3, split), NotOnStage(3)),
            (drop_on(3, 9, DropAction::Swap), NoSuchTab(9)),
            (drop_on(1, 1, DropAction::Swap), OntoItself(1)),
            (StageMove::DockToBar(3), NotOnStage(3)),
            (StageMove::BringBack(9), NoSuchTab(9)),
            (StageMove::Solo(9), NoSuchTab(9)),
            (result(3, "/a", false), NotOnStage(3)),
            (StageMove::ToggleLock(9), NoSuchTab(9)),
            (context(1, 1), OntoItself(1)),
            (context(1, 9), NoSuchTab(9)),
            (context(9, 1), NoSuchTab(9)),
            (reopen(0, 3, 0, false), StageRefused::NoSuchDesk(3)),
            (reopen(1, 0, 0, false), StageRefused::NothingToReopen),
            (reopen(99, 0, 0, false), StageRefused::NothingToReopen),
        ] {
            let before = desks.clone();
            assert_eq!(desks.apply(mv.clone()), Err(why), "{mv:?}");
            assert_eq!(desks, before, "{mv:?}");
        }
        let why = StageRefused::NoSuchDesk(3).to_string();
        assert_eq!(why, "there is no desk 4");
    }

    /// A desk with tab 1 alone, and that in the bar: both of two were put there, and the other was closed.
    fn one_in_the_bar() -> Desks {
        let mut desks = with_squares(2);
        go(&mut desks, StageMove::DockToBar(2));
        go(&mut desks, StageMove::DockToBar(1));
        go(&mut desks, StageMove::Close(2));
        assert_eq!((active(&desks), desks.current().len()), (1, 1));
        assert!(on_stage(&desks).is_empty());
        desks
    }

    #[test]
    fn the_only_tab_of_a_desk_stays_on_its_stage() {
        let mut desks = with_squares(1);
        let before = desks.clone();
        let dock = StageMove::DockToBar(1);
        assert_eq!(desks.apply(dock.clone()), Err(StageRefused::OnlyTab(1)));
        assert_eq!(desks, before);
        // With another one in the bar there is something to go to.
        go(&mut desks, StageMove::Open { beside: None });
        go(&mut desks, StageMove::Solo(1));
        go(&mut desks, dock);
        assert!(on_stage(&desks).is_empty());
    }

    /// Any moves, one after the other: what always holds does, a refused one changes nothing, and
    /// what a move has the window carry out says what came on the stage and what left it.
    #[test]
    fn whatever_moves_are_made_the_desks_hold_together() {
        let (mut made, mut full, mut refused) = (0, 0, 0);
        for seed in 1..=8u64 {
            let mut state = seed;
            let mut any = |n: u64| {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (state >> 33) % n
            };
            let mut desks = Desks::new();
            for _ in 0..3000 {
                // Mostly tabs of the desk in front; now and then one of another, or none.
                let tabs: Vec<TabKey> = desks.current().tabs().collect();
                let mut tab = || match any(12) {
                    0 => any(40),
                    n => tabs[(any(64) + n) as usize % tabs.len()],
                };
                let (one, other) = (tab(), tab());
                let side = [
                    SplitSide::Left,
                    SplitSide::Right,
                    SplitSide::Top,
                    SplitSide::Bottom,
                ][any(4) as usize];
                let mv = match any(28) {
                    0 | 1 => StageMove::Open { beside: None },
                    2 => StageMove::Open { beside: Some(one) },
                    3 => StageMove::OpenGroup(any(6) as usize),
                    4..=7 => StageMove::Close(one),
                    8 => StageMove::Focus(one),
                    9 | 10 => pull(one),
                    11 | 12 => drop_on(one, other, DropAction::Split(side)),
                    13 => drop_on(one, other, DropAction::Swap),
                    14 => StageMove::DockToBar(one),
                    15 => StageMove::Solo(one),
                    16 => StageMove::Spread,
                    17 => StageMove::ResetBalancedGrid,
                    18 => StageMove::Resize {
                        path: (0..any(3)).map(|_| any(2) == 0).collect(),
                        ratio: any(100) as f32 / 90.0,
                    },
                    19 | 20 => result(one, "/r", any(3) == 0),
                    21 => StageMove::ToggleContext {
                        reader: one,
                        square: other,
                    },
                    22 => match any(8) {
                        0 => StageMove::AddDesk,
                        n => StageMove::SwitchDesk(n as usize),
                    },
                    23 => reopen(one, any(6) as usize, any(5) as usize, any(2) == 0),
                    24 => StageMove::BringBack(one),
                    25 => follow(one, "/l", any(2) == 0),
                    26 => to_desk(one, any(5) as usize),
                    _ => match any(3) {
                        0 => StageMove::Resized(700.0 + any(80) as f32),
                        1 => StageMove::SetMobileMode(MobileStageMode::TwoUpSplit),
                        _ => StageMove::ToggleLock(one),
                    },
                };
                let before = desks.clone();
                let name = format!("{mv:?}");
                let stays = matches!(mv, StageMove::Focus(tab) if before.is_on_screen(tab));
                let Ok(effects) = desks.apply(mv) else {
                    refused += 1;
                    assert_eq!(desks, before, "{name}");
                    continue;
                };
                holds(&desks);
                are_had_again(&desks);
                // It takes long, and what comes next is much like this.
                if made % 16 == 0 {
                    comes_back(&desks);
                }
                if stays {
                    assert_eq!(desks.on_screen(), before.on_screen(), "{name}");
                }
                made += 1;
                full += usize::from(effects.iter().any(|e| matches!(e, AutoDocked(_))));
                let was = before.all().get(desks.current_index());
                let mut stage: BTreeSet<TabKey> = was
                    .map(Desk::squares)
                    .unwrap_or_default()
                    .into_iter()
                    .collect();
                for effect in effects {
                    let told = match effect {
                        Opened(tab) | FlyToStage(tab) => stage.insert(tab),
                        Reopened { tab, index } => {
                            let is_new = before.find(tab).is_none();
                            is_new && desks.current().index_of(tab) == Some(index)
                        }
                        FlyToBar(tab) | AutoDocked(tab) => stage.remove(&tab),
                        Closed { tab, .. } => {
                            stage.remove(&tab);
                            desks.find(tab).is_none()
                        }
                        MovedToDesk { tab, desk, .. } => {
                            stage.remove(&tab);
                            desks.all()[desk].tabs().last() == Some(tab)
                        }
                        OpenedInBar(tab) => before.find(tab).is_none(),
                        Navigate { tab, .. } => desks.current().index_of(tab).is_some(),
                        LockChanged { .. } => true,
                    };
                    assert!(told, "{name}: {effect:?}");
                }
                assert!(stage.into_iter().eq(on_stage(&desks)), "{name}");
            }
        }
        // The walk went where it should.
        assert!(
            made > 10_000 && full > 200 && refused > 1000,
            "{made} {full} {refused}"
        );
    }

    fn rects(desks: &Desks) -> BTreeMap<TabKey, TileRect> {
        desks.layout(STAGE, false).rects
    }

    #[test]
    fn a_link_opens_beside_its_square_or_in_the_bar_and_as_locked_as_that() {
        let navigate = |tab| Navigate {
            tab,
            link: link("/a"),
        };
        for locked in [false, true] {
            let mut desks = with_squares(2);
            if locked {
                go(&mut desks, StageMove::ToggleLock(1));
            }
            // The other square is active, and is not asked.
            let stage = desks.current().tree().cloned();
            let effects = go(&mut desks, follow(1, "/a", true));
            assert_eq!(effects, [OpenedInBar(3), navigate(3)]);
            assert_eq!(desks.current().tree(), stage.as_ref());
            assert_eq!((active(&desks), desks.is_locked(3)), (2, locked));
            assert_eq!(desks.current().index_of(3), Some(2));
            let effects = go(&mut desks, follow(1, "/a", false));
            assert_eq!(effects, [Opened(4), navigate(4)]);
            let tree = row(col(leaf(1), leaf(4)), leaf(2));
            assert_eq!(desks.current().tree(), Some(&tree));
            assert_eq!((active(&desks), desks.is_locked(4)), (4, locked));
            assert!(!desks.is_locked(2));
            // What was put away last is what comes back, and that is no link in the bar.
            go(&mut desks, StageMove::DockToBar(2));
            go(&mut desks, follow(1, "/a", true));
            assert_eq!(desks.bring_back_last(), Some(StageMove::BringBack(2)));
            let docked = desks.apply(follow(3, "/a", true));
            assert_eq!(docked, Err(StageRefused::NotOnStage(3)));
        }
    }

    #[test]
    fn a_tab_that_goes_to_another_desk_is_the_same_one_in_the_bar_there() {
        let moved = |tab, index, desk| MovedToDesk { tab, index, desk };
        let bar = |desks: &Desks, desk: usize| desks.all()[desk].tabs().collect::<Vec<_>>();
        let mut desks = with_squares(3);
        go(&mut desks, StageMove::ToggleLock(2));
        for (reader, square) in [(1, 2), (2, 3)] {
            go(&mut desks, StageMove::ToggleContext { reader, square });
        }
        go(&mut desks, StageMove::Focus(2));
        // A square among others: the desk in front stays there, and the next square is active.
        assert_eq!(go(&mut desks, to_desk(2, 1)), [moved(2, 1, 1)]);
        assert_eq!((desks.current_index(), active(&desks)), (0, 3));
        assert_eq!((bar(&desks, 0), on_stage(&desks)), (vec![1, 3], vec![1, 3]));
        assert_eq!(bar(&desks, 1), [2]);
        assert!(desks.is_locked(2));
        // Docked ones too, and after those that are there.
        go(&mut desks, StageMove::DockToBar(3));
        assert_eq!(go(&mut desks, to_desk(3, 1)), [moved(3, 1, 1)]);
        assert_eq!(bar(&desks, 1), [2, 3]);
        assert_eq!(on_stage(&desks), [1]);

        // There it is in the bar, the one that came last is the one put away last, and what was not to be
        // read of a tab is not on any desk.
        go(&mut desks, StageMove::SwitchDesk(1));
        assert_eq!((on_stage(&desks), active(&desks)), (vec![], 2));
        assert_eq!(desks.bring_back_last(), Some(StageMove::BringBack(3)));
        go(&mut desks, StageMove::Spread);
        assert_eq!(desks.may_read(Some(2), 3), Err(ContextRefused::Muted));
        // It is where it is already.
        let before = desks.clone();
        assert_eq!(go(&mut desks, to_desk(3, 1)), []);
        assert_eq!(desks, before);

        for (mv, why) in [
            (to_desk(1, 1), StageRefused::NoSuchTab(1)),
            (to_desk(3, 3), StageRefused::NoSuchDesk(3)),
        ] {
            assert_eq!(desks.apply(mv), Err(why));
            assert_eq!(desks, before);
        }
        // It came after what was put in that bar before.
        go(&mut desks, StageMove::DockToBar(2));
        go(&mut desks, StageMove::SwitchDesk(0));
        go(&mut desks, to_desk(1, 1));
        assert_eq!(desks.all()[1].put_away_last(), Some(1));
    }

    /// Whichever tab goes, and whatever is on the stage and in the bar: what is left is what is left when it
    /// is closed.
    #[test]
    fn a_desk_that_a_tab_left_is_as_if_that_was_closed() {
        let several = with_squares(3);
        let mut alone = several.clone();
        go(&mut alone, StageMove::Solo(2));
        let mut with_docked = several.clone();
        go(&mut with_docked, StageMove::DockToBar(1));
        go(&mut with_docked, StageMove::DockToBar(3));
        for before in [several, alone, with_docked, Desks::new()] {
            for tab in before.current().tabs().collect::<Vec<_>>() {
                let (mut left, mut closed) = (before.clone(), before.clone());
                let effects = go(&mut left, to_desk(tab, 2));
                assert_eq!(effects[1..], go(&mut closed, StageMove::Close(tab))[1..]);
                let (left, closed) = (left.current(), closed.current());
                assert!(left.tabs().eq(closed.tabs()));
                assert_eq!(
                    (left.tree(), left.active()),
                    (closed.tree(), closed.active())
                );
                assert_eq!(left.before(), closed.before());
            }
        }
        // A result went: the next one opens in a square of its own.
        let mut desks = Desks::new();
        go(&mut desks, result(1, "/a", false));
        go(&mut desks, to_desk(2, 1));
        assert_eq!(go(&mut desks, result(1, "/b", false))[0], Opened(3));
        // Closed there, what was told not to read it leaves it out as before.
        let muted = StageMove::ToggleContext {
            reader: 1,
            square: 3,
        };
        go(&mut desks, muted);
        go(&mut desks, to_desk(3, 1));
        go(&mut desks, StageMove::SwitchDesk(1));
        go(&mut desks, StageMove::Close(3));
        let reads = &desks.all()[0].meta(1).unwrap().muted_context;
        assert_eq!(reads.iter().collect::<Vec<_>>(), [&3]);
    }

    #[test]
    fn a_tab_reopened_is_another_one_where_the_closed_one_was() {
        let bar = |desks: &Desks| desks.current().tabs().collect::<Vec<_>>();
        let mut desks = with_squares(3);
        go(&mut desks, StageMove::Close(2));
        // Beside the others, as a docked tab that is clicked comes.
        let effects = go(&mut desks, reopen(2, 0, 1, false));
        assert_eq!(effects, [Reopened { tab: 4, index: 1 }, FlyToStage(4)]);
        assert_eq!((bar(&desks), active(&desks)), (vec![1, 4, 3], 4));
        assert_eq!(on_stage(&desks), [1, 3, 4]);
        // One that was locked is from the start, and nobody can read it. By the key it had it is too.
        go(&mut desks, StageMove::ToggleLock(4));
        go(&mut desks, StageMove::Close(4));
        go(&mut desks, reopen(4, 0, 1, true));
        assert_eq!(bar(&desks), [1, 5, 3]);
        assert!(desks.is_locked(2) && desks.is_locked(4) && desks.is_locked(5));
        assert_eq!(
            desks.may_read(Some(1), 5),
            Err(ContextRefused::SquareLocked)
        );
        go(&mut desks, StageMove::ToggleLock(5));
        assert!(!desks.is_locked(2) && !desks.is_locked(4) && !desks.is_locked(5));
        // The bar has got shorter: as near as there is.
        let effects = go(&mut desks, reopen(0, 0, 9, false));
        assert_eq!(effects[0], Reopened { tab: 6, index: 3 });
        assert_eq!(bar(&desks), [1, 5, 3, 6]);
        // On a full stage it takes the room of the square that has been there for longest.
        let effects = go(&mut desks, reopen(0, 0, 0, false));
        let came = [Reopened { tab: 7, index: 0 }, AutoDocked(1), FlyToStage(7)];
        assert_eq!(effects, came);

        // On its own desk, in the place of the one square there.
        go(&mut desks, StageMove::SwitchDesk(1));
        assert_eq!((bar(&desks), on_stage(&desks)), (vec![8], vec![8]));
        go(&mut desks, StageMove::SwitchDesk(2));
        let effects = go(&mut desks, reopen(0, 1, 0, false));
        let came = [Reopened { tab: 10, index: 0 }, FlyToBar(8), FlyToStage(10)];
        assert_eq!(effects, came);
        assert_eq!((desks.current_index(), bar(&desks)), (1, vec![10, 8]));
        assert_eq!((on_stage(&desks), active(&desks)), (vec![10], 10));

        // A narrow window shows it.
        go(&mut desks, StageMove::Resized(NARROW_PX));
        go(&mut desks, reopen(0, 0, 2, false));
        assert_eq!(desks.on_screen(), [11]);
    }

    /// How a stage is split, whatever squares are on it.
    fn shape(desks: &Desks) -> String {
        desks.current().tree().map(shape_of).unwrap_or_default()
    }

    fn shape_of(tree: &BspNode) -> String {
        match tree {
            BspNode::Leaf(_) => "x".into(),
            BspNode::Split { axis, ratio, a, b } => {
                format!("{axis:?} {ratio} ({} {})", shape_of(a), shape_of(b))
            }
        }
    }

    #[test]
    fn a_step_along_the_bar_goes_round_and_leaves_the_stage_arranged() {
        let step = |desks: &mut Desks, forward| {
            let mv = desks.to_step(forward).expect("a tab to go to");
            go(desks, mv.clone());
            mv
        };
        // Two squares, and a tab in the bar.
        let mut desks = with_squares(3);
        go(&mut desks, StageMove::DockToBar(3));
        go(&mut desks, StageMove::Focus(1));
        let swap = |tab, at| drop_on(tab, at, DropAction::Swap);
        assert_eq!(step(&mut desks, true), StageMove::Focus(2));
        assert_eq!(step(&mut desks, true), swap(3, 2));
        assert_eq!(on_stage(&desks), [1, 3]);
        assert_eq!(step(&mut desks, true), StageMove::Focus(1), "round");
        assert_eq!(step(&mut desks, true), swap(2, 1));
        assert_eq!(step(&mut desks, false), swap(1, 2));
        assert_eq!(step(&mut desks, false), StageMove::Focus(3), "and back");

        // All the way round and back, with one square to four, in a wide window and in a narrow one.
        for squares in 1..=MAX_STAGE_TILES as TabKey {
            for width in [1000.0, NARROW_PX] {
                let mut desks = with_squares(squares);
                go(&mut desks, StageMove::Resized(width));
                while desks.current().len() < 6 {
                    let back = StageMove::Solo(active(&desks));
                    go(&mut desks, StageMove::OpenGroup(1));
                    go(&mut desks, back);
                }
                while on_stage(&desks).len() < squares as usize {
                    let docked = desks.current().waiting()[0];
                    go(&mut desks, pull(docked));
                }
                let arranged = shape(&desks);
                let shown = desks.on_screen().len();
                for forward in [true, false] {
                    let from = desks.current().index_of(active(&desks)).unwrap();
                    for n in 1..=6 {
                        step(&mut desks, forward);
                        let at = if forward { from + n } else { from + 6 - n } % 6;
                        assert_eq!(desks.current().index_of(active(&desks)), Some(at));
                        assert!(desks.is_on_screen(active(&desks)));
                        assert_eq!(desks.on_screen().len(), shown);
                        assert_eq!(shape(&desks), arranged);
                    }
                }
            }
        }

        // An empty stage: the next one comes alone, and so does the only one there is.
        let mut desks = with_squares(2);
        go(&mut desks, StageMove::DockToBar(1));
        go(&mut desks, StageMove::DockToBar(2));
        assert_eq!(active(&desks), 1);
        assert_eq!(step(&mut desks, true), StageMove::Solo(2));
        assert_eq!(on_stage(&desks), [2]);
        let mut desks = one_in_the_bar();
        assert_eq!(step(&mut desks, false), StageMove::Solo(1));
        assert_eq!(desks.to_step(true), Some(StageMove::Focus(1)));
    }

    #[test]
    fn the_short_gestures_mean_what_the_stage_allows() {
        use StageMove::{BringBack, DockToBar, Focus, Solo, Spread};
        // One tab: there is nothing to do with it. In the bar, it is brought back.
        let desks = Desks::new();
        assert_eq!(desks.to_show(1), Focus(1));
        assert_eq!(
            (desks.dock_or_pull(), desks.bring_back_last()),
            (None, None)
        );
        assert_eq!(desks.solo_or_spread(1), None);
        assert_eq!(desks.spread_or_solo(), None);
        let desks = one_in_the_bar();
        assert_eq!(desks.to_show(1), Solo(1));
        assert_eq!(desks.to_show_beside(1), pull(1));
        assert_eq!(desks.dock_or_pull(), Some(BringBack(1)));
        assert_eq!(desks.solo_or_spread(1), Some(Solo(1)));
        assert_eq!(desks.spread_or_solo(), Some(Spread));

        // A square alone and one in the bar: that comes in its place by a click, and beside it by the
        // others.
        let mut desks = with_squares(2);
        go(&mut desks, Solo(2));
        assert_eq!(desks.to_show(1), Solo(1));
        assert_eq!(desks.to_show_beside(1), pull(1));
        assert_eq!(desks.dock_or_pull(), Some(BringBack(1)));
        assert_eq!(desks.solo_or_spread(2), Some(Spread));
        assert_eq!(desks.spread_or_solo(), Some(Spread));

        // Several, and one in the bar: that takes the place of the active one by a click.
        let mut desks = with_squares(3);
        go(&mut desks, DockToBar(1));
        assert_eq!(
            (desks.to_show(2), desks.to_show_beside(2)),
            (Focus(2), Focus(2))
        );
        assert_eq!(desks.to_show(1), drop_on(1, 3, DropAction::Swap));
        assert_eq!(desks.to_show_beside(1), pull(1));
        assert_eq!(desks.dock_or_pull(), Some(DockToBar(3)));
        assert_eq!(desks.bring_back_last(), Some(BringBack(1)));
        assert_eq!(desks.solo_or_spread(2), Some(Solo(2)));
        assert_eq!(desks.spread_or_solo(), Some(Spread));
        // No room for more of them, or none there.
        for desks in [with_squares(4), with_squares(3)] {
            assert_eq!(desks.spread_or_solo(), Some(Solo(active(&desks))));
        }
        let mut desks = with_squares(4);
        go(&mut desks, StageMove::Open { beside: None });
        assert_eq!(desks.spread_or_solo(), Some(Solo(5)));
        // Of a tab this desk does not have, nothing.
        assert_eq!(desks.solo_or_spread(99), None);
        // All that is offered can be done.
        for mv in [desks.dock_or_pull(), desks.spread_or_solo()] {
            assert!(desks.clone().apply(mv.unwrap()).is_ok());
        }
    }

    #[test]
    fn a_narrow_window_with_several_squares_shows_one_or_two_of_them() {
        use MobileStageMode::{OneUp, TwoUpSplit};
        let mut desks = with_squares(2);
        assert_eq!(desks.one_or_two(), None, "both show");
        go(&mut desks, StageMove::Resized(NARROW_PX));
        let two = StageMove::SetMobileMode(TwoUpSplit);
        assert_eq!(desks.one_or_two(), Some(two.clone()));
        go(&mut desks, two);
        assert_eq!(desks.on_screen(), [1, 2]);
        let one = StageMove::SetMobileMode(OneUp);
        assert_eq!(desks.one_or_two(), Some(one.clone()));
        go(&mut desks, one);
        assert_eq!(desks.on_screen(), [2]);
        // With one there is nothing to choose, and with none.
        go(&mut desks, StageMove::Solo(2));
        assert_eq!(desks.one_or_two(), None);
        go(&mut desks, StageMove::DockToBar(2));
        assert_eq!(desks.one_or_two(), None);
    }

    #[test]
    fn a_bar_takes_its_room_at_its_edge() {
        let all = TileRect::new(10.0, 20.0, 1000.0, 600.0);
        let rect = TileRect::new;
        let edges = [
            (
                DockEdge::Top,
                rect(10.0, 20.0, 1000.0, 40.0),
                rect(10.0, 60.0, 1000.0, 560.0),
            ),
            (
                DockEdge::Bottom,
                rect(10.0, 580.0, 1000.0, 40.0),
                rect(10.0, 20.0, 1000.0, 560.0),
            ),
            (
                DockEdge::Left,
                rect(10.0, 20.0, 40.0, 600.0),
                rect(50.0, 20.0, 960.0, 600.0),
            ),
            (
                DockEdge::Right,
                rect(970.0, 20.0, 40.0, 600.0),
                rect(10.0, 20.0, 960.0, 600.0),
            ),
        ];
        for (edge, bar, left) in edges {
            assert_eq!(edge.cut(all, 40.0), (bar, left), "{edge:?}");
            assert_eq!(edge.is_side(), bar.h == all.h);
            // A window with less room than that has nothing but the bar.
            for px in [5000.0, f32::INFINITY] {
                let (bar, left) = edge.cut(all, px);
                assert_eq!(bar, all, "{edge:?}");
                assert_eq!(left.w * left.h, 0.0, "{edge:?}");
            }
            let nothing = rect(0.0, 0.0, 0.0, 0.0);
            assert_eq!(edge.cut(nothing, 40.0), (nothing, nothing));
        }
    }

    #[test]
    fn every_arrangement_of_three_can_be_reached_by_carrying() {
        use SplitSide::{Bottom, Left, Right, Top};
        // Where the squares are, as the user sees it: how the splits are nested is not to be seen
        // while all are even.
        let seen = |desks: &Desks| {
            let places = rects(desks).into_iter();
            let place = |r: TileRect| [r.x, r.y, r.w, r.h].map(|v| v.round() as i32);
            places
                .map(|(tab, rect)| (tab, place(rect)))
                .collect::<Vec<_>>()
        };
        let mut found = vec![with_squares(3)];
        let mut at = 0;
        while let Some(from) = found.get(at).cloned() {
            at += 1;
            for tab in 1..=3 {
                for toward in [Left, Right, Top, Bottom] {
                    let mut desks = from.clone();
                    go(&mut desks, StageMove::Focus(tab));
                    let Some(mv) = desks.carry(toward, &rects(&desks)) else {
                        continue;
                    };
                    let before = desks.current().tree().cloned();
                    go(&mut desks, mv);
                    assert_ne!(desks.current().tree().cloned(), before, "it does something");
                    assert_eq!(active(&desks), tab);
                    if !found.iter().any(|d| seen(d) == seen(&desks)) {
                        found.push(desks);
                    }
                }
            }
        }
        // One split in another: four ways to lay the two out, times which half is split again, times
        // the orders of three squares.
        assert_eq!(found.len(), 2 * 2 * 2 * 6);

        // A square alone goes nowhere, nor does one that is in the bar.
        let desks = Desks::new();
        assert_eq!(desks.carry(Left, &rects(&desks)), None);
        let desks = one_in_the_bar();
        assert_eq!(desks.carry(Left, &rects(&desks)), None);
    }

    #[test]
    fn a_square_grows_by_the_gutter_it_has() {
        use SplitAxis::{Col, Row};
        let resize = |path: &[bool], ratio| {
            Some(StageMove::Resize {
                path: path.to_vec(),
                ratio,
            })
        };
        // 1 on the left, 2 above 3 on the right.
        let mut desks = with_squares(3);
        go(&mut desks, StageMove::Focus(1));
        assert_eq!(desks.grow(Row, 0.25), resize(&[], 0.75));
        assert_eq!(desks.grow(Row, -0.25), resize(&[], 0.25));
        assert_eq!(desks.grow(Col, 0.25), None, "it is as high as the stage");
        // The second half grows as the first shrinks.
        go(&mut desks, StageMove::Focus(3));
        assert_eq!(desks.grow(Row, 0.25), resize(&[], 0.25));
        assert_eq!(desks.grow(Col, 0.25), resize(&[true], 0.25));
        go(&mut desks, StageMove::Focus(2));
        assert_eq!(desks.grow(Col, 0.25), resize(&[true], 0.75));
        // Of two gutters that way, the one next to it: 4 beside 3, both right of 1.
        go(
            &mut desks,
            drop_on(2, 3, DropAction::Split(SplitSide::Right)),
        );
        assert_eq!(desks.grow(Row, 0.25), resize(&[true], 0.25));
        // As far as a split goes, and no further.
        let wider = |desks: &Desks| desks.grow(Row, 0.25);
        for _ in 0..2 {
            let mv = wider(&desks).unwrap();
            go(&mut desks, mv);
        }
        assert_eq!(wider(&desks), None);
        // None of its gutters show in a narrow window, nor any while it is in the bar.
        assert!(desks.grow(Row, -0.25).is_some());
        let mut narrow = desks.clone();
        go(&mut narrow, StageMove::Resized(NARROW_PX));
        assert_eq!(narrow.grow(Row, -0.25), None);
        let empty = one_in_the_bar();
        assert_eq!(empty.grow(Row, 0.25), None);
    }
}
