//! The window's tabs: an ordered list with one active, never empty.
//!
//! The list also says which tab's web surface is shown: every select, new tab and close tells
//! the window's [`WebSurfaces`] which tab is in front, and its pool shows that tab's surface
//! and hides (or hibernates) the others.

use std::rc::Rc;

use rweb_runtime::Runtime;

use crate::address::Address;
use crate::ahead::{Ahead, MayGo, NotAhead};
use crate::embedder::BrowserEmbedder;
use crate::tab::{BrowserTab, Nav, Slot};
use crate::web::{WebProfile, WebSurfaces};

/// The tab strip's model. Closing the last tab leaves one empty tab.
#[derive(Debug)]
pub struct Tabs {
    runtime: Rc<Runtime>,
    web: Rc<WebSurfaces>,
    tabs: Vec<BrowserTab>,
    active: usize,
    next_id: u64,
    ids: Vec<u64>,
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
        let mut t = Self {
            runtime,
            web,
            tabs: Vec::new(),
            active: 0,
            next_id: 0,
            ids: Vec::new(),
        };
        t.new_tab();
        t
    }

    /// Moves every tab to `web` (see [`BrowserTab::set_web`]).
    pub fn set_web(&mut self, web: Rc<WebSurfaces>) {
        for tab in &mut self.tabs {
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

    /// Opens an empty tab after the others and makes it active; its index.
    pub fn new_tab(&mut self) -> usize {
        self.tabs
            .push(BrowserTab::with_web(self.runtime.clone(), self.web.clone()));
        self.next_id += 1;
        self.ids.push(self.next_id);
        self.active = self.tabs.len() - 1;
        self.front();
        self.active
    }

    /// Tells the surfaces which tab is in front.
    fn front(&self) {
        self.web
            .set_active(self.tabs.get(self.active).map(BrowserTab::web_key));
    }

    /// Hands what the web surfaces sent to their tabs (see [`BrowserTab::serve_web`]): the
    /// navigations they started, by tab id, for the window to run. What no tab's surface sent
    /// any more is dropped.
    pub fn serve_web(&mut self) -> Vec<(u64, Nav)> {
        let mut navs = Vec::new();
        for (tab, id) in self.tabs.iter_mut().zip(&self.ids) {
            if let Some(nav) = tab.serve_web() {
                navs.push((*id, nav));
            }
        }
        let held: Vec<_> = self
            .tabs
            .iter()
            .filter_map(|t| match t.slot() {
                Slot::Web(w) => Some(w.surface),
                _ => None,
            })
            .collect();
        self.web.discard_unclaimed(|id| held.contains(&id));
        navs
    }

    /// Closes tab `index` (its runtime tab and everything it held go). The tab to its right
    /// becomes active if it was, else the one before; the last tab closed leaves an empty
    /// one. Returns whether `index` was a tab.
    pub fn close(&mut self, index: usize) -> bool {
        if index >= self.tabs.len() {
            return false;
        }
        let mut tab = self.tabs.remove(index);
        tab.close();
        self.ids.remove(index);
        if self.tabs.is_empty() {
            self.new_tab();
        } else if index < self.active || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1).min(self.tabs.len() - 1);
        }
        self.front();
        true
    }

    /// Makes tab `index` active; whether it exists.
    pub fn select(&mut self, index: usize) -> bool {
        if index < self.tabs.len() {
            self.active = index;
            self.front();
            true
        } else {
            false
        }
    }

    /// The active tab's index.
    pub fn active_index(&self) -> usize {
        self.active
    }

    /// The active tab.
    pub fn active(&self) -> &BrowserTab {
        &self.tabs[self.active]
    }

    /// The active tab, to change.
    pub fn active_mut(&mut self) -> &mut BrowserTab {
        &mut self.tabs[self.active]
    }

    /// Every tab, in strip order.
    pub fn all(&self) -> &[BrowserTab] {
        &self.tabs
    }

    /// Tab `index`, to change.
    pub fn get_mut(&mut self, index: usize) -> Option<&mut BrowserTab> {
        self.tabs.get_mut(index)
    }

    /// The user may go to `to` next: what is worth doing ahead of it is started. The one place
    /// that decides (see [`crate::ahead`]): whoever sees where the user may go calls this, and
    /// polls what it returns.
    pub fn may_go(&self, to: MayGo<'_>) -> Result<Ahead, NotAhead> {
        match to {
            MayGo::Typed(text) => {
                let address = Address::parse(text).map_err(|e| NotAhead::NoAddress(e.0))?;
                let shown = |tab: &BrowserTab| tab.history().has_shown(&address.origin);
                if !self.tabs.iter().any(shown) {
                    return Err(NotAhead::NeverShown);
                }
                let opening = self.runtime.connect_ahead(&address.origin);
                Ok(Ahead::Connection(opening))
            }
            MayGo::Link { tab, href } => self
                .index_of(tab)
                .and_then(|i| self.tabs.get(i))
                .ok_or(NotAhead::NotShowing)?
                .may_follow(href),
        }
    }

    /// A stable id per tab (not reused): what the window keys its per-tab views by.
    pub fn id(&self, index: usize) -> Option<u64> {
        self.ids.get(index).copied()
    }

    /// The index of the tab with id `id`.
    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.ids.iter().position(|&i| i == id)
    }

    /// How many tabs.
    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    /// Never: there is always a tab. (For the lint's sake.)
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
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
            Box::pin(async { Err(rweb_runtime::transport::FetchError("offline".into())) })
        }
    }

    #[test]
    fn open_select_and_close() {
        let rt = Rc::new(Runtime::new(
            Rc::new(NoNet),
            Rc::new(DefaultEmbedder),
            RuntimeLimits::DEFAULT,
        ));
        let mut t = Tabs::new(rt);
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
