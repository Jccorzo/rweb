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
//! key, is not taken for the new one's. When a square comes on a full stage, the one that
//! has been on it for longest is docked for it ([`StageEffect::AutoDocked`]): never the active one, nor the
//! one it is put beside.
//!
//! # What is on screen
//!
//! [`Desks::on_screen`]: the squares of the desk in front, and in a narrow window only those its
//! [`MobileStageMode`] shows. What is drawn, whose web view shows, what is fetched ahead for the pointer, what
//! find looks through and what may be read across squares all follow it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::bsp::{
    BspNode, DropAction, MAX_STAGE_TILES, SplitAxis, SplitSide, StageFrameMode, StageLayout,
    TileRect, spatial_neighbor, split_ratio,
};
use crate::tab::PageLink;
use crate::web::TabKey;

/// How many desks a window starts with.
pub const DEFAULT_DESKS: usize = 3;

/// The most desks a window has.
pub const MAX_DESKS: usize = 9;

/// The share of the room a search square keeps when a result opens beside it.
pub const SEARCH_SHARE: f32 = 0.44;

/// The widest a window is narrow, in pixels.
pub const NARROW_PX: f32 = 740.0;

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
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabMeta {
    /// No other square, and nothing that acts for the user, reads what it shows
    /// ([`Desks::may_read`]).
    pub locked: bool,
    /// The square its search results open in, while that is on the stage.
    pub companion: Option<TabKey>,
    /// The squares it does not read, though they are not locked.
    pub muted_context: BTreeSet<TabKey>,
    /// When it last came on the stage, by its desk's count.
    arrived: u64,
}

/// A desk: its tabs, in the bar's order, and its stage.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Desk {
    tabs: Vec<(TabKey, TabMeta)>,
    tree: Option<BspNode>,
    active: Option<TabKey>,
    /// The first of the squares a narrow window showed last ([`Desks::on_screen`]).
    first: Option<TabKey>,
    arrivals: u64,
}

/// Where a tab goes that comes on a stage with squares on it.
#[derive(Clone, Copy)]
struct At {
    /// The square it is split from: the active one when `None`.
    beside: Option<TabKey>,
    /// On which side of it: where [`BspNode::open_side`] says when `None`.
    side: Option<SplitSide>,
    /// How much of the room the first of the two gets.
    ratio: f32,
}

impl At {
    /// Beside `beside`, half and half.
    fn beside(beside: Option<TabKey>) -> Self {
        Self {
            beside,
            side: None,
            ratio: 0.5,
        }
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

    /// The docked tabs [`StageMove::Spread`] would bring on the stage: the first ones, as many as
    /// there is room for.
    pub fn waiting(&self) -> Vec<TabKey> {
        let room = MAX_STAGE_TILES - self.squares().len().min(MAX_STAGE_TILES);
        let docked = self.tabs().filter(|t| !self.is_on_stage(*t));
        docked.take(room).collect()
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
        self.arrivals += 1;
        let arrivals = self.arrivals;
        if let Some(meta) = self.meta_mut(tab) {
            meta.arrived = arrivals;
        }
    }

    /// Puts docked `tab` on the stage, at `at`, or by itself when the stage is empty: the square
    /// docked for it, when the stage was full. The active tab is still the one before.
    fn enter(&mut self, tab: TabKey, at: At) -> Option<TabKey> {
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
        let tree = match evicted {
            Some(evicted) => tree.remove(evicted),
            None => Some(tree),
        };
        self.tree = tree.and_then(|tree| {
            let side = at.side.unwrap_or_else(|| tree.open_side(target));
            tree.insert_at(target, tab, side, at.ratio)
        });
        evicted
    }

    /// Takes `tab` off the stage. If it was active, the next square is, while there is one.
    fn leave(&mut self, tab: TabKey) {
        let before = self.squares();
        self.tree = self.tree.take().and_then(|t| t.remove(tab));
        if self.active == Some(tab) && self.tree.is_some() {
            let at = before.iter().position(|t| *t == tab).unwrap_or(0);
            // The one after it, else the one before.
            let next = before.get(at + 1).or(before.get(at.wrapping_sub(1)));
            self.active = next.copied();
        }
    }
}

/// What the user, or a page, does to the stage. The tabs it names are those of the desk in front.
#[derive(Clone, Debug, PartialEq)]
pub enum StageMove {
    /// Opens an empty tab as a square beside square `beside`, or beside the active one, and makes it
    /// active.
    Open {
        /// The square it is split from.
        beside: Option<TabKey>,
    },
    /// Docks every square and opens this many empty tabs (1 to [`MAX_STAGE_TILES`]) in their
    /// place, spread evenly, the first one active.
    OpenGroup(usize),
    /// Closes a tab. If it was the active one of several squares, the next square is active. If it
    /// was the only square, the tab after it in the bar (else the one before) comes on the stage;
    /// if it was the last tab, an empty one is opened.
    Close(TabKey),
    /// Opens an empty tab where one was that was closed ([`crate::tabs::Tabs::to_reopen`]), locked from
    /// the start if that was, and shows it as a click on it in the bar does ([`Desks::to_show`]).
    Reopen {
        /// Its desk, which comes to the front.
        desk: usize,
        /// Its place in the bar there: the last one when there are not so many tabs any more.
        index: usize,
        /// Whether it is locked.
        locked: bool,
    },
    /// Makes a square the active one. One that is on screen changes nothing of what is.
    Focus(TabKey),
    /// Puts a tab on the stage: a docked one comes out of the bar, a square goes elsewhere. It
    /// becomes active.
    PullToStage {
        /// The tab.
        tab: TabKey,
        /// The square it is dropped on and what that does. Nothing said: a docked tab goes beside
        /// the square that was active, a square stays where it is.
        drop: Option<(TabKey, DropAction)>,
        /// How much of the room the first of the two halves gets (a half when not said).
        ratio: Option<f32>,
    },
    /// Docks a square. If it was active, the next square is, else the bar's first tab.
    DockToBar(TabKey),
    /// Docks every other square: the tab, which may be docked, has the stage alone and is active.
    Solo(TabKey),
    /// Brings the bar's first docked tabs on the stage, as many as there is room for
    /// ([`Desk::waiting`]), and spreads the squares evenly.
    Spread,
    /// Spreads the squares evenly.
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

/// What a move has the window carry out, in this order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StageEffect {
    /// An empty tab was opened, last in the bar, and is on the stage.
    Opened(TabKey),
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
    /// A tab that has been on the stage, or was just opened there, is to load a search result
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
    edge: DockEdge,
    mobile: MobileStageMode,
    narrow: bool,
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
            edge: DockEdge::default(),
            mobile: MobileStageMode::default(),
            narrow: false,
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
        self.narrow
    }

    /// Which squares it shows while it is narrow.
    pub fn mobile_mode(&self) -> MobileStageMode {
        self.mobile
    }

    /// The edge the tab bar is drawn at: where the user moved it, but in a narrow window, which
    /// has no room beside the stage, at the top instead of a side.
    pub fn bar_edge(&self) -> DockEdge {
        match self.edge {
            DockEdge::Left | DockEdge::Right if self.narrow => DockEdge::Top,
            edge => edge,
        }
    }

    /// The squares on screen, from left to right and from top to bottom. See the module
    /// documentation.
    pub fn on_screen(&self) -> Vec<TabKey> {
        let desk = self.current();
        let mut squares = desk.squares();
        if self.narrow {
            let most = match self.mobile {
                MobileStageMode::OneUp => 1,
                MobileStageMode::TwoUpSplit => 2,
            };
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
        let others = self.narrow && self.current().squares().len() > 1;
        StageFrameMode::of(self.on_screen().len(), pulling, others)
    }

    /// Where the squares on screen are on `stage`, and the gutters that can be dragged: none in a
    /// narrow window.
    pub fn layout(&self, stage: TileRect, pulling: bool) -> StageLayout {
        let Some(tree) = self.current().tree() else {
            return StageLayout::default();
        };
        let mode = self.frame_mode(pulling);
        if !self.narrow {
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
    /// comes in the place of the one square there is, or beside several.
    pub fn to_show(&self, tab: TabKey) -> StageMove {
        let desk = self.current();
        if !desk.is_on_stage(tab) && desk.squares().len() <= 1 {
            return StageMove::Solo(tab);
        }
        self.to_show_beside(tab)
    }

    /// What a click on tab `tab` in the bar does with the secondary modifier held: a docked tab comes
    /// beside what is on the stage, also when that is one square.
    pub fn to_show_beside(&self, tab: TabKey) -> StageMove {
        if self.current().is_on_stage(tab) {
            StageMove::Focus(tab)
        } else {
            pull(tab, None)
        }
    }

    /// What goes along the bar from the active tab to the one after it, or to the one before (not
    /// `forward`), and round at its end. A square becomes the active one, and a docked tab takes the place
    /// of the active square, so the stage stays arranged as it is. With an empty stage it comes alone.
    pub fn to_step(&self, forward: bool) -> Option<StageMove> {
        let desk = self.current();
        let active = desk.active()?;
        let by = if forward { 1 } else { desk.len() - 1 };
        let tab = desk
            .tabs()
            .nth((desk.index_of(active)? + by) % desk.len())?;
        if desk.is_on_stage(tab) {
            return Some(StageMove::Focus(tab));
        }
        let place = desk.is_on_stage(active);
        Some(pull(tab, place.then_some((active, DropAction::Swap))))
    }

    /// What docks the active square, or brings a tab back: with an empty stage the active tab, and
    /// beside a square alone the first one in the bar, for the stage is not emptied while a tab
    /// waits.
    pub fn dock_or_pull(&self) -> Option<StageMove> {
        let desk = self.current();
        let active = desk.active()?;
        let mut docked = desk.tabs().filter(|tab| !desk.is_on_stage(*tab));
        Some(match desk.squares().len() {
            0 => pull(active, None),
            1 => docked
                .next()
                .map_or(StageMove::DockToBar(active), |tab| pull(tab, None)),
            _ => StageMove::DockToBar(active),
        })
    }

    /// What a double click on the header of square `tab` does: it has the stage alone, or, when it
    /// has already, those in the bar come beside it.
    pub fn solo_or_spread(&self, tab: TabKey) -> Option<StageMove> {
        let desk = self.current();
        desk.known(tab).ok()?;
        if desk.squares() != [tab] {
            return Some(StageMove::Solo(tab));
        }
        (!desk.waiting().is_empty()).then_some(StageMove::Spread)
    }

    /// What the bar's button for the whole stage does: the tabs in the bar come on it while there is
    /// room for one, else the active square has it alone.
    pub fn spread_or_solo(&self) -> Option<StageMove> {
        let desk = self.current();
        if !desk.waiting().is_empty() {
            return Some(StageMove::Spread);
        }
        let several = desk.squares().len() > 1;
        desk.active().filter(|_| several).map(StageMove::Solo)
    }

    /// What the bar's button of a narrow window does: it shows two squares instead of one, or one
    /// instead of two, where the desk has several.
    pub fn one_or_two(&self) -> Option<StageMove> {
        let several = self.current().squares().len() > 1;
        let other = match self.mobile {
            MobileStageMode::OneUp => MobileStageMode::TwoUpSplit,
            MobileStageMode::TwoUpSplit => MobileStageMode::OneUp,
        };
        (self.narrow && several).then_some(StageMove::SetMobileMode(other))
    }

    /// What moves the active square `toward` a side: it changes places with its neighbour there, or,
    /// with none there, goes to that side of the nearest square there is. `rects` is where the squares
    /// on screen are ([`Desks::layout`]).
    pub fn carry(
        &self,
        toward: SplitSide,
        rects: &BTreeMap<TabKey, TileRect>,
    ) -> Option<StageMove> {
        let desk = self.current();
        let tab = desk.active().filter(|tab| desk.is_on_stage(*tab))?;
        let drop = match spatial_neighbor(tab, toward, rects) {
            Some(neighbor) => (neighbor, DropAction::Swap),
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
        let tab = desk.active().filter(|_| !self.narrow)?;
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
    /// conversation with a service for one ([`crate::synthesis`], [`crate::ai`]).
    pub fn is_locked(&self, tab: TabKey) -> bool {
        let mut metas = self.desks.iter().filter_map(|desk| desk.meta(tab));
        metas.any(|m| m.locked) || self.closed_locked.contains(&tab)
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
            Some(meta) if meta.muted_context.contains(&square) => Err(ContextRefused::Muted),
            Some(_) => Ok(()),
        }
    }

    /// The transition function. A move that is refused changes nothing.
    pub fn apply(&mut self, mv: StageMove) -> Result<Vec<StageEffect>, StageRefused> {
        use StageEffect::{
            AutoDocked, Closed, FlyToBar, FlyToStage, LockChanged, Navigate, Opened, Reopened,
        };
        let desk = &mut self.desks[self.current];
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
                effects.extend(desk.squares().into_iter().map(FlyToBar));
                let group: Vec<TabKey> = (0..n).map(|_| self.new_tab()).collect();
                let desk = self.current_mut();
                desk.tree = BspNode::balanced(&group);
                desk.active = group.first().copied();
                effects.extend(group.into_iter().map(Opened));
            }
            StageMove::Close(tab) => {
                let index = desk.index_of(tab).ok_or(StageRefused::NoSuchTab(tab))?;
                let was_square = desk.is_on_stage(tab);
                desk.leave(tab);
                let (_, meta) = desk.tabs.remove(index);
                if meta.locked {
                    self.closed_locked.insert(tab);
                }
                for (_, meta) in &mut desk.tabs {
                    meta.companion = meta.companion.filter(|c| *c != tab);
                    meta.muted_context.remove(&tab);
                }
                effects.push(Closed { tab, index });
                // The tab after it, else the one before.
                let next = desk.tabs().nth(index).or(desk.tabs().last());
                match next {
                    None => self.open_alone(&mut effects),
                    Some(next) if was_square && desk.tree.is_none() => {
                        desk.enter(next, At::beside(None));
                        desk.active = Some(next);
                        effects.push(FlyToStage(next));
                    }
                    Some(next) if desk.active == Some(tab) => desk.active = Some(next),
                    Some(_) => {}
                }
            }
            StageMove::Reopen {
                desk,
                index,
                locked,
            } => {
                if desk >= self.desks.len() {
                    return Err(StageRefused::NoSuchDesk(desk));
                }
                self.bring_to_front(desk, &mut effects);
                let index = index.min(self.current().len());
                let meta = TabMeta {
                    locked,
                    ..TabMeta::default()
                };
                let tab = self.new_tab_at(index, meta);
                effects.push(Reopened { tab, index });
                // It is never refused, and what follows from any move follows from that one.
                effects.extend(self.apply(self.to_show(tab))?);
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
                        let (beside, side) = match drop {
                            Some((target, DropAction::Split(side))) => (Some(target), Some(side)),
                            // The square that was active: this one is only after it.
                            _ => (None, None),
                        };
                        let at = At {
                            beside,
                            side,
                            ratio,
                        };
                        effects.extend(desk.enter(tab, at).map(AutoDocked));
                    }
                }
                desk.active = Some(tab);
                effects.extend(docked.then_some(FlyToStage(tab)));
            }
            StageMove::DockToBar(tab) => {
                desk.square(tab)?;
                desk.leave(tab);
                if desk.tree.is_none() {
                    let first = desk.tabs().next();
                    desk.active = first;
                }
                effects.push(FlyToBar(tab));
            }
            StageMove::Solo(tab) => {
                desk.known(tab)?;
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
                let mut squares = desk.squares();
                squares.extend(&waiting);
                desk.tree = BspNode::balanced(&squares);
                if !desk.active.is_some_and(|t| squares.contains(&t)) {
                    desk.active = squares.first().copied();
                }
                effects.extend(waiting.into_iter().map(FlyToStage));
            }
            StageMove::ResetBalancedGrid => desk.tree = BspNode::balanced(&desk.squares()),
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
                            side: Some(SplitSide::Right),
                            ratio: SEARCH_SHARE,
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
                let meta = desk.meta_mut(reader);
                let meta = meta.ok_or(StageRefused::NoSuchTab(reader))?;
                if !meta.muted_context.remove(&square) {
                    meta.muted_context.insert(square);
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
            StageMove::Resized(width) => self.narrow = width <= NARROW_PX,
        }
        // Whatever brought them there, these came on the stage just now, in this order.
        for effect in &effects {
            if let Opened(tab) | FlyToStage(tab) = effect {
                self.current_mut().arrive(*tab);
            }
        }
        // What a narrow window shows now is where the next move starts from.
        let shown = self.narrow.then(|| self.on_screen());
        self.current_mut().first = shown.and_then(|shown| shown.first().copied());
        Ok(effects)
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
        let tab = self.new_tab();
        let evicted = self.current_mut().enter(tab, at);
        effects.extend(evicted.map(StageEffect::AutoDocked));
        effects.push(StageEffect::Opened(tab));
        tab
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
        AutoDocked, Closed, FlyToBar, FlyToStage, LockChanged, Navigate, Opened, Reopened,
    };
    use rweb_protocol::cookie::SiteContext;

    const STAGE: TileRect = TileRect::new(0.0, 0.0, 1000.0, 600.0);

    /// Makes a move that is made, and checks what always holds after it.
    fn go(desks: &mut Desks, mv: StageMove) -> Vec<StageEffect> {
        let name = format!("{mv:?}");
        let effects = desks.apply(mv);
        holds(desks);
        effects.unwrap_or_else(|why| panic!("{name}: {why}"))
    }

    /// A desk whose stage has squares 1 to `n`, opened one after the other, the last one active.
    fn with_squares(n: TabKey) -> Desks {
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
        }
    }

    fn result(search: TabKey, path: &str, force_split: bool) -> StageMove {
        StageMove::OpenSearchResult {
            search,
            link: link(path),
            force_split,
        }
    }

    fn reopen(desk: usize, index: usize, locked: bool) -> StageMove {
        StageMove::Reopen {
            desk,
            index,
            locked,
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
    fn holds(desks: &Desks) {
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
                for other in meta.companion.iter().chain(&meta.muted_context) {
                    assert!(*other != tab && desk.index_of(*other).is_some());
                }
            }
        }
        let shown = desks.on_screen();
        let layout = desks.layout(STAGE, false);
        assert_eq!(layout.rects.len(), shown.len());
        assert!(shown.iter().all(|t| layout.rects.contains_key(t)));
        assert!(shown.is_empty() || shown.contains(&active(desks)));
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

        // The bar's first tabs come, as many as there is room for.
        go(&mut desks, StageMove::Open { beside: None });
        go(&mut desks, StageMove::Solo(4));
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
        // The only square: the tab after it in the bar comes on the stage, else the one before.
        go(&mut desks, StageMove::Open { beside: None });
        go(&mut desks, StageMove::Solo(3));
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
            (StageMove::Solo(9), NoSuchTab(9)),
            (result(3, "/a", false), NotOnStage(3)),
            (StageMove::ToggleLock(9), NoSuchTab(9)),
            (context(1, 1), OntoItself(1)),
            (context(1, 9), NoSuchTab(9)),
            (context(9, 1), NoSuchTab(9)),
            (reopen(3, 0, false), StageRefused::NoSuchDesk(3)),
        ] {
            let before = desks.clone();
            assert_eq!(desks.apply(mv.clone()), Err(why), "{mv:?}");
            assert_eq!(desks, before, "{mv:?}");
        }
        let why = StageRefused::NoSuchDesk(3).to_string();
        assert_eq!(why, "there is no desk 4");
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
                let mv = match any(25) {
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
                    23 => reopen(any(6) as usize, any(5) as usize, any(2) == 0),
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
                        Navigate { tab, .. } => stage.contains(&tab),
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
    fn a_tab_reopened_is_another_one_where_the_closed_one_was() {
        let bar = |desks: &Desks| desks.current().tabs().collect::<Vec<_>>();
        let mut desks = with_squares(3);
        go(&mut desks, StageMove::Close(2));
        // Beside the others, as a docked tab that is clicked comes.
        let effects = go(&mut desks, reopen(0, 1, false));
        assert_eq!(effects, [Reopened { tab: 4, index: 1 }, FlyToStage(4)]);
        assert_eq!((bar(&desks), active(&desks)), (vec![1, 4, 3], 4));
        assert_eq!(on_stage(&desks), [1, 3, 4]);
        // One that was locked is from the start, and nobody can read it. The closed one stays locked too.
        go(&mut desks, StageMove::ToggleLock(4));
        go(&mut desks, StageMove::Close(4));
        go(&mut desks, reopen(0, 1, true));
        assert_eq!(bar(&desks), [1, 5, 3]);
        assert!(desks.is_locked(4) && desks.is_locked(5));
        assert_eq!(
            desks.may_read(Some(1), 5),
            Err(ContextRefused::SquareLocked)
        );
        go(&mut desks, StageMove::ToggleLock(5));
        assert!(!desks.is_locked(5));
        // The bar has got shorter: as near as there is.
        let effects = go(&mut desks, reopen(0, 9, false));
        assert_eq!(effects[0], Reopened { tab: 6, index: 3 });
        assert_eq!(bar(&desks), [1, 5, 3, 6]);
        // On a full stage it takes the room of the square that has been there for longest.
        let effects = go(&mut desks, reopen(0, 0, false));
        let came = [Reopened { tab: 7, index: 0 }, AutoDocked(1), FlyToStage(7)];
        assert_eq!(effects, came);

        // On its own desk, in the place of the one square there.
        go(&mut desks, StageMove::SwitchDesk(1));
        assert_eq!((bar(&desks), on_stage(&desks)), (vec![8], vec![8]));
        go(&mut desks, StageMove::SwitchDesk(2));
        let effects = go(&mut desks, reopen(1, 0, false));
        let came = [Reopened { tab: 10, index: 0 }, FlyToBar(8), FlyToStage(10)];
        assert_eq!(effects, came);
        assert_eq!((desks.current_index(), bar(&desks)), (1, vec![10, 8]));
        assert_eq!((on_stage(&desks), active(&desks)), (vec![10], 10));

        // A narrow window shows it.
        go(&mut desks, StageMove::Resized(NARROW_PX));
        go(&mut desks, reopen(0, 2, false));
        assert_eq!(desks.on_screen(), [11]);
    }

    /// How a stage is split, whatever squares are on it.
    fn shape(desks: &Desks) -> String {
        fn say(node: &BspNode) -> String {
            match node {
                BspNode::Leaf(_) => "x".into(),
                BspNode::Split { axis, ratio, a, b } => {
                    format!("{axis:?} {ratio} ({} {})", say(a), say(b))
                }
            }
        }
        desks.current().tree().map(say).unwrap_or_default()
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
        assert_eq!(step(&mut desks, true), pull(2));
        assert_eq!(on_stage(&desks), [2]);
        let mut desks = Desks::new();
        go(&mut desks, StageMove::DockToBar(1));
        assert_eq!(step(&mut desks, false), pull(1));
        assert_eq!(desks.to_step(true), Some(StageMove::Focus(1)));
    }

    #[test]
    fn the_short_gestures_mean_what_the_stage_allows() {
        use StageMove::{DockToBar, Focus, Solo, Spread};
        // One tab: it can be docked, and brought back.
        let mut desks = Desks::new();
        assert_eq!(desks.to_show(1), Focus(1));
        assert_eq!(desks.dock_or_pull(), Some(DockToBar(1)));
        assert_eq!(desks.solo_or_spread(1), None);
        assert_eq!(desks.spread_or_solo(), None);
        go(&mut desks, DockToBar(1));
        assert_eq!(desks.to_show(1), Solo(1));
        assert_eq!(desks.to_show_beside(1), pull(1));
        assert_eq!(desks.dock_or_pull(), Some(pull(1)));
        assert_eq!(desks.solo_or_spread(1), Some(Solo(1)));
        assert_eq!(desks.spread_or_solo(), Some(Spread));

        // A square alone and one in the bar: that comes in its place by a click, and beside it by the
        // others.
        let mut desks = with_squares(2);
        go(&mut desks, Solo(2));
        assert_eq!(desks.to_show(1), Solo(1));
        assert_eq!(desks.to_show_beside(1), pull(1));
        assert_eq!(desks.dock_or_pull(), Some(pull(1)));
        assert_eq!(desks.solo_or_spread(2), Some(Spread));
        assert_eq!(desks.spread_or_solo(), Some(Spread));

        // Several, and one in the bar.
        let mut desks = with_squares(3);
        go(&mut desks, DockToBar(1));
        assert_eq!(
            (desks.to_show(2), desks.to_show_beside(2)),
            (Focus(2), Focus(2))
        );
        assert_eq!(
            (desks.to_show(1), desks.to_show_beside(1)),
            (pull(1), pull(1))
        );
        assert_eq!(desks.dock_or_pull(), Some(DockToBar(3)));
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
        let mut desks = Desks::new();
        assert_eq!(desks.carry(Left, &rects(&desks)), None);
        go(&mut desks, StageMove::DockToBar(1));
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
        let mut empty = Desks::new();
        go(&mut empty, StageMove::DockToBar(1));
        assert_eq!(empty.grow(Row, 0.25), None);
    }
}
