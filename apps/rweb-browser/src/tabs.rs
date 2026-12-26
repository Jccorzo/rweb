//! The window's tabs: the pages of its desks' tabs, and the one place that asks for changes to
//! which there are and which show.
//!
//! What tabs there are, in what order, on which desk, which is active and which are squares on
//! the stage is [`Desks`]'. A move of it goes through [`Tabs::apply`], which has the pages and the web
//! surfaces follow: a page is made for a tab that was opened, closed with one that was closed, and
//! hidden exactly while its tab is not on screen ([`BrowserTab::set_hidden`]); and the window's
//! [`WebSurfaces`] are told which tabs are on screen, whose surfaces their pool shows, hiding (or
//! hibernating) the others. Of a page that is closed what it takes to have its tab again is kept
//! ([`crate::closed`]). The find through the stage ([`StageFind`]) is asked with what the
//! squares on screen show at the time, so it follows by itself.
//!
//! What the other methods say of tabs by index is of the desk in front, in its bar's order; a
//! navigation or an answer that comes later finds its tab by id, on whatever desk it is
//! ([`Tabs::tab`], [`Tabs::tab_mut`]). [`Tabs::new_tab`] and [`Tabs::select`] show one tab at a
//! time, as a window without a stage does.
//!
//! What asks a search or an AI service something, and what opens a tab for an answer, a result or a
//! link, is in a part of its own (`asking`), with the one rule on what no service is told
//! ([`Tabs::is_off_limits`]). What is said before that is in others, each beside the rule by which it is
//! done: what goes with the next question of a conversation (`goes`: [`Tabs::goes`]), what of a square can
//! go to another service (`elsewhere`: [`Tabs::elsewhere`]), what Enter does where the user types (`typed`:
//! [`Tabs::says`]), and what a service gets that compares answers (`comparing`: [`Tabs::to_compare`]). What is
//! worth keeping of the tabs when the window goes, and how another window begins with that, is in one more
//! (`described`: [`Tabs::described`]).

mod asking;
mod comparing;
mod described;
mod elsewhere;
mod goes;
mod looked_for;
mod typed;

use std::cell::RefCell;
use std::rc::Rc;

use rweb_flow::flow::FindSummary;
use rweb_runtime::Runtime;
use rweb_webview::surface::SurfaceGeneration;

use crate::ahead::{Ahead, MayGo, NotAhead};
use crate::ai::AiExchange;
use crate::bsp::TileRect;
use crate::closed::{ClosedTab, ClosedTabs};
use crate::desks::{ContextRefused, Desks, StageEffect, StageMove, StageRefused};
use crate::embedder::BrowserEmbedder;
use crate::find::{Searched, StageFind, StageFindEvent, StageHits, StageSearch, StepTo};
use crate::flight::{FlightDir, flights};
use crate::providers::{ComposerInput, ComposerRefused};
use crate::tab::{BrowserTab, LoadState, Nav, Revision, Slot};
use crate::text_size::TextSize;
use crate::web::{TabKey, WebProfile, WebSurfaces};
use looked_for::{LookedFor, Whose};

pub use asking::{AsksASearch, Chip, ChipState, Followed, Has, Launched, NotLaunched, Place};
pub use comparing::{Quotable, Quotes, ToCompare};
pub use described::Holds;
pub use elsewhere::{Elsewhere, Offer};
pub use goes::{Extent, Goes, Had};
pub use typed::{Opens, says_instead};

/// What came of a move ([`Tabs::apply_flying`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Moved {
    /// What the window has to carry out, in order.
    pub effects: Vec<StageEffect>,
    /// The tabs that fly for it, and which way ([`flights`]).
    pub flights: Vec<(TabKey, FlightDir)>,
    /// Whether another desk is in front now.
    pub to_desk: bool,
}

impl Moved {
    /// A move for which nothing flies.
    pub fn still(effects: Vec<StageEffect>) -> Self {
        Self {
            effects,
            ..Self::default()
        }
    }
}

/// What goes on in a tab that is not on screen, and is to be seen in the bar ([`Tabs::meanwhile`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Meanwhile {
    /// Its page asks for a permission, and waits until the user answers.
    Asks,
    /// Its page did not load, or its program ended, or the service of its conversation failed.
    Failed,
    /// Its page loads.
    Loads,
    /// The service of its conversation answers.
    Answers,
    /// A page came since it was on screen.
    Done,
    /// An answer came to its end since it was on screen.
    Answered,
}

/// The tabs of a window. The desk in front always has one: closing its last tab leaves one empty
/// tab.
#[derive(Debug)]
pub struct Tabs {
    runtime: Rc<Runtime>,
    web: Rc<WebSurfaces>,
    desks: Desks,
    /// The tabs' pages: of each desk, in its bar's order.
    pages: Vec<Vec<BrowserTab>>,
    closed: ClosedTabs,
    looked_for: LookedFor,
    /// What follows from the histories and from that, as [`Tabs::described`] worked it out last.
    whose: RefCell<Whose>,
    find: StageFind,
}

impl Tabs {
    /// One empty tab on `runtime`, with a web profile of their own and no web view.
    pub fn new(runtime: Rc<Runtime>) -> Self {
        let web = WebSurfaces::new(
            Rc::new(WebProfile::default()),
            Rc::new(BrowserEmbedder::new()),
        );
        Self::with_web(runtime, Rc::new(web))
    }

    /// One empty tab on `runtime`, whose HTML pages go to `web`.
    pub fn with_web(runtime: Rc<Runtime>, web: Rc<WebSurfaces>) -> Self {
        let desks = Desks::new();
        let page = |_| BrowserTab::with_web(runtime.clone(), web.clone());
        let pages = desks.all().iter().map(|d| d.tabs().map(page).collect());
        let t = Self {
            pages: pages.collect(),
            desks,
            closed: ClosedTabs::default(),
            looked_for: LookedFor::default(),
            whose: RefCell::default(),
            find: StageFind::Closed,
            runtime,
            web,
        };
        t.front();
        t
    }

    /// Moves every tab to `web` (see [`BrowserTab::set_web`]).
    pub fn set_web(&mut self, web: Rc<WebSurfaces>) {
        for tab in self.pages.iter_mut().flatten() {
            tab.set_web(web.clone());
        }
        self.web = web;
        self.front();
    }

    /// The runtime.
    pub fn runtime(&self) -> &Rc<Runtime> {
        &self.runtime
    }

    /// The window's web surfaces.
    pub fn web(&self) -> &Rc<WebSurfaces> {
        &self.web
    }

    /// The desks: which tabs there are, and where.
    pub fn desks(&self) -> &Desks {
        &self.desks
    }

    /// Makes a move of the desks, and has the pages and the web surfaces follow. What is left to the
    /// window is what it returns, in order: what a tab has to load, for one. A move that is refused
    /// changes nothing. Every tab is in its new place at once ([`Tabs::apply_flying`]).
    pub fn apply(&mut self, mv: StageMove) -> Result<Vec<StageEffect>, StageRefused> {
        self.apply_at_once(mv).map(|moved| moved.effects)
    }

    /// The same, with all that came of the move. Nothing flies.
    pub fn apply_at_once(&mut self, mv: StageMove) -> Result<Moved, StageRefused> {
        self.make(mv, None)
    }

    /// The same for a window that draws the tabs flying between the bar and the stage: which do is
    /// in what it returns. The web view of one that flies to the stage does not show until the window
    /// says that it [`landed`](Tabs::landed). The user may have `dropped` a tab where it is now: then it
    /// flies there also where one page alone takes the place of another.
    pub fn apply_flying(&mut self, mv: StageMove, dropped: bool) -> Result<Moved, StageRefused> {
        self.make(mv, Some(dropped))
    }

    /// Tab `tab` is where it flew to ([`Tabs::apply_flying`]), or does not fly after all.
    pub fn landed(&self, tab: TabKey) {
        self.hold_web_view(tab, false);
    }

    /// Whether the web view of tab `tab` waits though the tab is on screen: its square is not drawn, or it
    /// crosses another one on its way ([`crate::flight::StageMotion::crossing`]). One that waited shows
    /// when the window places it next ([`WebSurfaces::set_in_flight`]).
    pub fn hold_web_view(&self, tab: TabKey, waits: bool) {
        if let Some(page) = self.tab(tab) {
            self.web.set_in_flight(page.web_key(), waits);
        }
    }

    /// Makes `mv`. What flies is said to a window that draws that, which says whether the user dropped a
    /// tab with it.
    fn make(&mut self, mv: StageMove, dropped: Option<bool>) -> Result<Moved, StageRefused> {
        let (before, from) = (self.desks.on_screen(), self.desks.current_index());
        // A tab comes back as it was closed, with its lock, or not at all.
        if matches!(mv, StageMove::Reopen { .. }) && self.to_reopen().as_ref() != Some(&mv) {
            return Err(StageRefused::NothingToReopen);
        }
        // Where a link leads can say what its square held: a conversation can have been told of a page that
        // is locked, and is not locked itself.
        let off_limits =
            matches!(&mv, StageMove::OpenLink { from, .. } if self.is_off_limits(*from));
        // Who needs larger text in the one needs it in what they open from there.
        let opener = mv.opens_from().and_then(|tab| self.tab(tab));
        let text_size = opener.map(BrowserTab::text_size).unwrap_or_default();
        let was = match &mv {
            StageMove::Reopen { was, .. } => Some(*was),
            _ => None,
        };
        let leaves_out = match &mv {
            StageMove::Close(tab) => self.desks.current().meta(*tab),
            _ => None,
        };
        let leaves_out = leaves_out.map(|meta| (*meta.muted_context).clone());
        let mut effects = self.desks.apply(mv)?;
        let opened = effects.iter().find_map(|effect| match effect {
            StageEffect::Opened(tab) | StageEffect::OpenedInBar(tab) => Some(*tab),
            _ => None,
        });
        if let Some(tab) = opened.filter(|tab| off_limits && !self.desks.is_locked(*tab)) {
            // It is locked before anything loads there.
            effects.extend(self.desks.apply(StageMove::ToggleLock(tab))?);
        }
        self.pages.resize_with(self.desks.all().len(), Vec::new);
        let desk = self.desks.current_index();
        let new = |size: TextSize| {
            let mut page = BrowserTab::with_web(self.runtime.clone(), self.web.clone());
            page.set_text_size(size);
            page
        };
        for effect in &effects {
            let pages = &mut self.pages[desk];
            match effect {
                StageEffect::Opened(_) | StageEffect::OpenedInBar(_) => pages.push(new(text_size)),
                StageEffect::MovedToDesk { index, desk, .. } => {
                    let page = pages.remove(*index);
                    self.pages[*desk].push(page);
                }
                StageEffect::Reopened { index, .. } => {
                    let page = match self.closed.take() {
                        Some(closed) => new(closed.text_size).again(closed.kept),
                        None => new(TextSize::NORMAL),
                    };
                    pages.insert(*index, page);
                }
                StageEffect::Closed { tab, index } => {
                    let mut page = pages.remove(*index);
                    self.closed.keep(ClosedTab {
                        tab: *tab,
                        text_size: page.text_size(),
                        kept: page.close_and_keep(),
                        locked: self.desks.is_locked(*tab),
                        leaves_out: leaves_out.clone().unwrap_or_default(),
                        desk: Some(desk),
                        index: *index,
                    });
                }
                _ => {}
            }
        }
        let comes_back = effects.iter().find_map(|effect| match effect {
            StageEffect::Reopened { tab, .. } => Some(*tab),
            _ => None,
        });
        if let (Some(was), Some(now)) = (was, comes_back) {
            // It has another key. The conversations that were told of it go by that from now on.
            let open = self.pages.iter_mut().flatten();
            let open = open.filter_map(BrowserTab::conversation_mut);
            let told = open.chain(self.closed.conversations());
            told.for_each(|conversation| conversation.came_back(was, now));
        }
        let shown = self.desks.on_screen();
        let mut moved = Moved::still(effects);
        moved.to_desk = desk != from;
        if let Some(dropped) = dropped {
            moved.flights = flights(&moved.effects, &before, &shown, dropped);
        }
        self.leave(from, &mut moved.effects);
        // Before the surfaces are told that these are on screen, or one shows for a moment.
        for (tab, direction) in &moved.flights {
            if *direction == FlightDir::ToStage
                && let Some(page) = self.tab(*tab)
            {
                self.web.set_in_flight(page.web_key(), true);
            }
        }
        self.follow_the_desks();
        Ok(moved)
    }

    /// Tells the surfaces and the pages which tabs are on screen now.
    fn follow_the_desks(&mut self) {
        self.front();
        let shown = self.desks.on_screen();
        for (desk, pages) in self.desks.all().iter().zip(&mut self.pages) {
            for (id, tab) in desk.tabs().zip(pages) {
                let hidden = !shown.contains(&id);
                if tab.is_hidden() != hidden {
                    tab.set_hidden(hidden);
                }
            }
        }
    }

    /// Desk `from` was in front before a move that had these `effects`. One that was added goes when it is left
    /// with nothing but an empty tab.
    fn leave(&mut self, from: usize, effects: &mut Vec<StageEffect>) {
        if !matches!(&self.pages[from][..], [tab] if tab.is_empty()) {
            return;
        }
        let Some(gone) = self.desks.remove(from) else {
            return;
        };
        effects.extend(
            gone.into_iter()
                .map(|tab| StageEffect::Closed { tab, index: 0 }),
        );
        let mut pages = self.pages.remove(from);
        pages.iter_mut().for_each(BrowserTab::close);
        self.closed.desk_gone(from);
    }

    /// The squares on screen, and what each shows: what the find through the stage is asked with.
    fn shown(&self) -> Vec<(TabKey, Revision)> {
        let on_screen = self.desks.on_screen().into_iter();
        on_screen
            .filter_map(|tab| Some((tab, self.tab(tab)?.revision())))
            .collect()
    }

    /// The find through the stage: its query, while it is open.
    pub fn stage_find(&self) -> &StageFind {
        &self.find
    }

    /// Moves the find through the stage. What was found of an older query, in a tab that is not on
    /// screen, or in what a square does not show any more, is dropped.
    pub fn apply_find(&mut self, event: StageFindEvent) {
        let shown = self.shown();
        self.find.apply(event, &shown);
    }

    /// The searches the window still has to make for the find through the stage: of each square on
    /// screen that was not searched for the query since what it shows may have changed. It answers
    /// each with [`StageFindEvent::Summary`], also where there is nothing to search.
    pub fn to_search(&self) -> Vec<StageSearch> {
        self.find.to_search(&self.shown())
    }

    /// What the find through the stage found in square `tab`, by what it shows now.
    pub fn found_in(&self, tab: TabKey) -> Option<FindSummary> {
        self.find.found_in(tab, &self.shown())
    }

    /// What came of searching square `tab` as it is now, once it was ([`StageFind::searched`]).
    pub fn searched(&self, tab: TabKey) -> Option<Searched> {
        self.find.searched(tab, &self.shown())
    }

    /// What the find through the stage found in all of it ([`StageFind::total`]).
    pub fn find_total(&self) -> Option<StageHits> {
        self.find.total(&self.shown())
    }

    /// The same in words; nothing while there is nothing to say.
    pub fn find_label(&self) -> String {
        self.find_total().map(|t| t.to_string()).unwrap_or_default()
    }

    /// Whether the find row gives its height up to a page that asks for something: where one of the
    /// squares is `least` high, with which its prompt can be answered, on the stage `without` the row and
    /// not on the one `with` it. In a square that is too low either way the row would give way for nothing.
    pub fn find_gives_way(&self, with: TileRect, without: TileRect, least: f32) -> bool {
        let [with, without] = [with, without].map(|stage| self.desks.layout(stage, false).rects);
        let mut asks = without.into_iter().filter(|(id, _)| {
            let tab = self.tab(*id);
            tab.is_some_and(|tab| tab.prompt().is_some())
        });
        asks.any(|(id, rect)| rect.h >= least && with.get(&id).is_none_or(|rect| rect.h < least))
    }

    /// The match the find through the stage goes to next, or before that when not `forward`, and
    /// the square it is in ([`StageFind::step`]).
    pub fn find_step(&self, forward: bool) -> Option<(TabKey, StepTo)> {
        let active = self.desks.current().active();
        self.find.step(forward, active, &self.shown())
    }

    /// Opens an empty tab after the others and makes it active, alone on the stage; its index.
    pub fn new_tab(&mut self) -> usize {
        // A group of one is never refused.
        let _ = self.apply(StageMove::OpenGroup(1));
        self.active_index()
    }

    /// The tabs on screen as the surfaces know them ([`BrowserTab::web_key`]), the active one first.
    pub fn web_on_screen(&self) -> Vec<TabKey> {
        let active = self.desks.current().active();
        let mut shown = self.desks.on_screen();
        shown.sort_by_key(|tab| Some(*tab) != active);
        let tabs = shown.into_iter().filter_map(|tab| self.tab(tab));
        tabs.map(BrowserTab::web_key).collect()
    }

    /// Tells the surfaces which tabs are on screen: none while the stage is empty.
    fn front(&self) {
        // There are never more than may show, and a web view that cannot be made again is closed:
        // there is nothing to show instead.
        let _ = self.web.set_shown(&self.web_on_screen());
    }

    /// Hands what the web surfaces sent to their tabs, on every desk (see
    /// [`BrowserTab::serve_web`]): the navigations they started, by tab id, for the window to run.
    /// What no tab's surface sent any more is dropped.
    pub fn serve_web(&mut self) -> Vec<(u64, Nav)> {
        let mut navs = Vec::new();
        for (desk, pages) in self.desks.all().iter().zip(&mut self.pages) {
            for (id, tab) in desk.tabs().zip(pages) {
                if let Some(nav) = tab.serve_web() {
                    navs.push((id, nav));
                }
            }
        }
        let held: Vec<_> = self
            .pages
            .iter()
            .flatten()
            .filter_map(|t| match t.slot() {
                Slot::Web(w) => Some(w.surface),
                _ => None,
            })
            .collect();
        self.web.discard_unclaimed(|id| held.contains(&id));
        navs
    }

    /// Closes tab `index` (its runtime tab and everything it held go, but for what it takes to have it
    /// again, [`Tabs::to_reopen`]). If it was active, the next square on the stage is, and with no other
    /// square there what was on it before ([`StageMove::Close`]); the last tab closed leaves an empty
    /// one. Returns whether `index` was a tab.
    pub fn close(&mut self, index: usize) -> bool {
        let tab = self.id(index);
        tab.is_some_and(|tab| self.apply(StageMove::Close(tab)).is_ok())
    }

    /// The tabs that were closed, and can be had again.
    pub fn closed(&self) -> &ClosedTabs {
        &self.closed
    }

    /// The move that opens the tab closed last again where it was, if there is one: on the desk in front
    /// when its own is gone. Its page is loaded then ([`StageEffect::Reopened`]).
    pub fn to_reopen(&self) -> Option<StageMove> {
        let tab = self.closed.last()?;
        Some(StageMove::Reopen {
            was: tab.tab,
            desk: tab.desk.unwrap_or(self.desks.current_index()),
            index: tab.index,
            locked: tab.locked,
            leaves_out: tab.leaves_out.clone(),
        })
    }

    /// Makes tab `index` active, alone on the stage unless it is a square already; whether it
    /// exists.
    pub fn select(&mut self, index: usize) -> bool {
        self.to_select(index)
            .is_some_and(|mv| self.apply(mv).is_ok())
    }

    /// The move that makes tab `index` active, if it exists ([`Tabs::select`]).
    pub fn to_select(&self, index: usize) -> Option<StageMove> {
        let tab = self.id(index)?;
        Some(if self.desks.current().is_on_stage(tab) {
            StageMove::Focus(tab)
        } else {
            StageMove::Solo(tab)
        })
    }

    /// The active tab's index.
    pub fn active_index(&self) -> usize {
        let desk = self.desks.current();
        let index = desk.active().and_then(|tab| desk.index_of(tab));
        index.unwrap_or(0)
    }

    /// The active tab.
    pub fn active(&self) -> &BrowserTab {
        &self.all()[self.active_index()]
    }

    /// The active tab, to change.
    pub fn active_mut(&mut self) -> &mut BrowserTab {
        let index = self.active_index();
        &mut self.pages[self.desks.current_index()][index]
    }

    /// Every tab of the desk in front, in its bar's order.
    pub fn all(&self) -> &[BrowserTab] {
        &self.pages[self.desks.current_index()]
    }

    /// Tab `index`, to change.
    pub fn get_mut(&mut self, index: usize) -> Option<&mut BrowserTab> {
        self.pages[self.desks.current_index()].get_mut(index)
    }

    /// The tab with id `id`, on whatever desk it is.
    pub fn tab(&self, id: TabKey) -> Option<&BrowserTab> {
        let (desk, index) = self.desks.find(id)?;
        self.pages.get(desk)?.get(index)
    }

    /// The tab with id `id`, on whatever desk it is, to change.
    pub fn tab_mut(&mut self, id: TabKey) -> Option<&mut BrowserTab> {
        let (desk, index) = self.desks.find(id)?;
        self.pages.get_mut(desk)?.get_mut(index)
    }

    /// What the tabs of the desk in front are called beside each other, in the bar's order: by their
    /// titles, and where some are the same by the end of their paths too ([`crate::title::told_apart`]).
    pub fn titles(&self) -> Vec<(TabKey, String)> {
        let tabs = self.desks.current().tabs();
        let tabs: Vec<_> = tabs.filter_map(|tab| Some((tab, self.tab(tab)?))).collect();
        let titles = tabs.iter().map(|(_, page)| (page.title(), page.asked()));
        let mut titles: Vec<_> = titles.collect();
        crate::title::told_apart(&mut titles);
        let titles = titles.into_iter().map(|(title, _)| title);
        tabs.iter().map(|(tab, _)| *tab).zip(titles).collect()
    }

    /// What goes on in tab `id`, on whatever desk it is, while it is not on screen: the first of these
    /// that holds. A square on screen shows it itself.
    pub fn meanwhile(&self, id: TabKey) -> Option<Meanwhile> {
        let tab = self.tab(id).filter(|_| !self.desks.is_on_screen(id))?;
        if tab.prompt().is_some() {
            return Some(Meanwhile::Asks);
        }
        if tab.answering() {
            return Some(Meanwhile::Answers);
        }
        if tab.is_busy() {
            return Some(Meanwhile::Loads);
        }
        match tab.load_state() {
            LoadState::Failed { .. } | LoadState::Crashed { .. } | LoadState::Blocked { .. } => {
                Some(Meanwhile::Failed)
            }
            LoadState::Conversation => {
                let exchange = tab.conversation()?.exchange();
                match exchange {
                    AiExchange::Failed { .. } => Some(Meanwhile::Failed),
                    _ => tab.has_news().then_some(Meanwhile::Answered),
                }
            }
            LoadState::Ready { .. } => tab.has_news().then_some(Meanwhile::Done),
            _ => None,
        }
    }

    /// Whether a page was opened on desk `desk`: one that was never in front has no tab, and one that was has
    /// an empty one at least.
    pub fn is_in_use(&self, desk: usize) -> bool {
        let pages = self.pages.get(desk).into_iter().flatten();
        pages.into_iter().any(|tab| !tab.is_empty())
    }

    /// Whether a page of a tab on desk `desk` asks for a permission.
    pub fn asks_on(&self, desk: usize) -> bool {
        let pages = self.pages.get(desk).into_iter().flatten();
        pages.into_iter().any(|tab| tab.prompt().is_some())
    }

    /// The tab whose web view is the one of `generation`, on whatever desk it is.
    pub fn tab_of_surface(&self, generation: SurfaceGeneration) -> Option<TabKey> {
        self.ids()
            .find(|id| match self.tab(*id).map(BrowserTab::slot) {
                Some(Slot::Web(w)) => self.web.generation(w.surface) == Some(generation),
                _ => false,
            })
    }

    /// Square `square`, to be read for square `reader` or for something that acts for the user and
    /// is no square (`None`). Everything that reads one square for another asks here: a square the
    /// user locked is never handed out ([`Desks::may_read`]).
    pub fn read_square(
        &mut self,
        reader: Option<TabKey>,
        square: TabKey,
    ) -> Result<&mut BrowserTab, ContextRefused> {
        self.desks.may_read(reader, square)?;
        self.tab_mut(square).ok_or(ContextRefused::NotOnScreen)
    }

    /// The user may go to `to` next: what is worth doing ahead of it is started. The one place
    /// that decides (see [`crate::ahead`]): whoever sees where the user may go calls this, and
    /// polls what it returns.
    pub fn may_go(&self, to: MayGo<'_>) -> Result<Ahead, NotAhead> {
        match to {
            MayGo::Typed(text) => {
                let address = match ComposerInput::parse(text, &[]) {
                    Ok(ComposerInput::Open(address)) => address,
                    // Nobody is told of a query before it is asked.
                    Ok(ComposerInput::Launch(_)) | Err(ComposerRefused::NoProvider) => {
                        return Err(NotAhead::NoAddress("it is a query".to_owned()));
                    }
                    Err(why) => return Err(NotAhead::NoAddress(why.to_string())),
                };
                let shown = |tab: &BrowserTab| tab.history().has_shown(&address.origin);
                if !self.pages.iter().flatten().any(shown) {
                    return Err(NotAhead::NeverShown);
                }
                let opening = self.runtime.connect_ahead(&address.origin);
                Ok(Ahead::Connection(opening))
            }
            MayGo::Link { tab, href } => self.links_of(tab)?.may_follow(href),
            MayGo::InView { tab, href } => {
                let page = self.links_of(tab)?;
                if self.desks.current().active() != Some(tab) {
                    return Err(NotAhead::NotActive);
                }
                let fetch = page.fetch_ahead(href).map_err(NotAhead::NotFetched)?;
                Ok(Ahead::Page(fetch))
            }
        }
    }

    /// Tab `tab`, if something may be done ahead of its links: a square on screen, for only from there
    /// does the user go anywhere, that shows no conversation.
    fn links_of(&self, tab: TabKey) -> Result<&BrowserTab, NotAhead> {
        let page = self.tab(tab).ok_or(NotAhead::NotShowing)?;
        if page.conversation().is_some() {
            return Err(NotAhead::OfAnAnswer);
        }
        if self.desks.is_on_screen(tab) {
            Ok(page)
        } else {
            Err(NotAhead::Hidden)
        }
    }

    /// The ids of the tabs of every desk, a desk's in its bar's order.
    pub fn ids(&self) -> impl Iterator<Item = TabKey> + '_ {
        self.desks.all().iter().flat_map(|desk| desk.tabs())
    }

    /// A stable id per tab (not reused): what the window keys its per-tab views by, and the
    /// [`Desks`] their squares.
    pub fn id(&self, index: usize) -> Option<u64> {
        self.desks.current().tabs().nth(index)
    }

    /// The index of the tab with id `id`.
    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.desks.current().index_of(id)
    }

    /// How many tabs.
    pub fn len(&self) -> usize {
        self.all().len()
    }

    /// Never: there is always a tab. (For the lint's sake.)
    pub fn is_empty(&self) -> bool {
        self.all().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rweb_runtime::{DefaultEmbedder, RuntimeLimits};

    struct NoNet;
    impl rweb_runtime::Fetcher for NoNet {
        fn fetch(
            &self,
            _: rweb_runtime::transport::Request,
        ) -> rweb_runtime::transport::LocalFuture<
            Result<rweb_runtime::transport::Response, rweb_runtime::transport::FetchError>,
        > {
            let kind = rweb_runtime::transport::FetchErrorKind::Other;
            let offline = rweb_runtime::transport::FetchError::new(kind, "offline");
            Box::pin(async { Err(offline) })
        }
    }

    fn tabs() -> Tabs {
        Tabs::new(Rc::new(Runtime::new(
            Rc::new(NoNet),
            Rc::new(DefaultEmbedder),
            RuntimeLimits::DEFAULT,
        )))
    }

    #[test]
    fn a_closed_tab_whose_desk_is_gone_comes_back_on_the_one_in_front() {
        let mut t = tabs();
        t.apply(StageMove::SwitchDesk(1)).unwrap();
        let mut history = crate::history::History::new();
        history.push(crate::address::Address::parse("https://a.test/kept").unwrap());
        t.closed.keep(ClosedTab {
            tab: 0,
            kept: crate::closed::Kept::History(history.clone()),
            text_size: TextSize::NORMAL,
            locked: true,
            leaves_out: [1].into(),
            desk: Some(2),
            index: 4,
        });
        t.closed.desk_gone(2);
        t.apply(t.to_reopen().unwrap()).unwrap();
        let tab = t.desks().current().active().unwrap();
        assert_eq!(t.desks().find(tab), Some((1, 1)));
        assert_eq!(*t.active().history(), history);
        assert!(t.desks().is_locked(tab) && t.closed().is_empty());
        let meta = t.desks().current().meta(tab).unwrap();
        assert!(meta.muted_context.iter().eq(&[1]));
    }

    #[test]
    fn open_select_and_close() {
        let mut t = tabs();
        assert_eq!((t.len(), t.active_index()), (1, 0));
        assert_eq!(t.new_tab(), 1);
        assert_eq!(t.new_tab(), 2);
        let ids: Vec<_> = (0..3).map(|i| t.id(i).unwrap()).collect();
        assert!(t.select(0));
        assert!(!t.select(3));
        // Closing a tab before the active one keeps the same tab active.
        assert!(t.select(2));
        assert!(t.close(0));
        assert_eq!(t.active_index(), 1);
        assert_eq!(t.id(1), Some(ids[2]));
        assert_eq!(t.index_of(ids[2]), Some(1));
        assert_eq!(t.index_of(ids[0]), None);
        // Closing the active last tab activates the one before.
        assert!(t.close(1));
        assert_eq!(t.active_index(), 0);
        assert!(!t.close(5));
        // The last tab closed leaves a new empty one.
        assert!(t.close(0));
        assert_eq!(t.len(), 1);
        assert!(t.active().address().is_none());
        assert!(!t.is_empty());
    }
}
