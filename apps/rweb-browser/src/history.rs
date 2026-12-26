//! A browser tab's history: the addresses it visited, across origins and engines, with where
//! each page was scrolled to.
//!
//! The runtime keeps a history per runtime tab, which is per origin; a browser tab moves
//! between origins by closing its runtime tab and opening another, and between engines (the
//! Rust engine and a web surface for an HTML page), so the history the user goes back and
//! forward in is this one. Each entry remembers what showed it ([`Shown`]): the runtime tab
//! and page (while that page lives) and the document's scroll anchor when the page was left,
//! or a web surface and its scroll offset. Going back to a document puts the reader where they
//! were; going back to an HTML page opens a surface scrolled where it was. Which engine shows
//! an entry is decided again on every visit (the server may have changed what it serves).
//!
//! A clone shares the entries with what it was made of until one of the two changes, so to take one
//! costs next to nothing, and one taken before says by [`PartialEq`] whether anything was changed since.

use std::sync::Arc;

use rweb_flow::fenwick::ScrollAnchor;
use rweb_runtime::{PageId, TabId};
use rweb_webview::surface::Scroll;

use crate::address::Address;

/// The most entries a tab's history keeps (the oldest go first).
pub const MAX_ENTRIES: usize = 100;

/// Which engine showed a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Engine {
    /// The Rust engine: rweb frames, run by the runtime.
    Rust,
    /// A web surface: an HTML page.
    Web,
}

impl Engine {
    /// Its name, as devtools show it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Web => "web",
        }
    }
}

/// Where a page was scrolled to when it was left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// A page of the Rust engine.
    Document(ScrollAnchor),
    /// An HTML page.
    Web(Scroll),
}

/// What last showed an entry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shown {
    /// Nothing yet (it is loading, or failed).
    Nothing,
    /// A page of the Rust engine.
    Rust {
        /// The runtime tab and page, while that page lives.
        page: Option<(TabId, PageId)>,
        /// Where the document was scrolled to, last seen.
        scroll: Option<ScrollAnchor>,
    },
    /// A web surface.
    Web {
        /// Where the page was scrolled to, last seen.
        scroll: Scroll,
    },
    /// Nothing yet since the browser was started: an earlier run of it showed the page, and left it here.
    /// Nobody was heard from in this one, so it counts as not shown but for the place.
    Earlier(Place),
}

/// One visited address.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Where.
    pub address: Address,
    /// What showed it.
    pub shown: Shown,
}

impl Entry {
    fn new(address: Address) -> Self {
        Self {
            address,
            shown: Shown::Nothing,
        }
    }

    /// The engine that last showed it, if one did.
    pub fn engine(&self) -> Option<Engine> {
        match self.shown {
            Shown::Nothing | Shown::Earlier(_) => None,
            Shown::Rust { .. } => Some(Engine::Rust),
            Shown::Web { .. } => Some(Engine::Web),
        }
    }

    /// The runtime tab and page that showed it, while that page lives.
    pub fn page(&self) -> Option<(TabId, PageId)> {
        match self.shown {
            Shown::Rust { page, .. } => page,
            _ => None,
        }
    }

    /// Where a document page was scrolled to, last seen.
    pub fn scroll(&self) -> Option<ScrollAnchor> {
        match self.shown {
            Shown::Rust { scroll, .. } => scroll,
            Shown::Earlier(Place::Document(anchor)) => Some(anchor),
            _ => None,
        }
    }

    /// Where an HTML page was scrolled to, last seen (zero for the top).
    pub fn web_scroll(&self) -> Scroll {
        match self.shown {
            Shown::Web { scroll } | Shown::Earlier(Place::Web(scroll)) => scroll,
            _ => Scroll::default(),
        }
    }

    /// Where it was scrolled to, last seen, whatever kind of page it is; `None` when that is not known.
    pub fn place(&self) -> Option<Place> {
        match self.shown {
            Shown::Nothing => None,
            Shown::Rust { scroll, .. } => scroll.map(Place::Document),
            Shown::Web { scroll } => Some(Place::Web(scroll)),
            Shown::Earlier(place) => Some(place),
        }
    }
}

/// The entries and the current one.
#[derive(Clone, Debug, Default)]
pub struct History {
    entries: Arc<Vec<Entry>>,
    cursor: Option<usize>,
}

impl PartialEq for History {
    fn eq(&self, other: &Self) -> bool {
        let shared = Arc::ptr_eq(&self.entries, &other.entries);
        self.cursor == other.cursor && (shared || self.entries == other.entries)
    }
}

impl History {
    /// An empty history.
    pub fn new() -> Self {
        Self::default()
    }

    /// The history of a tab an earlier run of the browser left: its `pages`, oldest first, and where each
    /// was scrolled to. The current one is the one at `cursor`, or the last one when there are not so many.
    /// Of more than [`MAX_ENTRIES`] those around it are kept.
    pub fn earlier(
        pages: impl IntoIterator<Item = (Address, Option<Place>)>,
        cursor: usize,
    ) -> Self {
        let entry = |(address, place): (Address, Option<Place>)| Entry {
            address,
            shown: place.map_or(Shown::Nothing, Shown::Earlier),
        };
        let mut entries: Vec<Entry> = pages.into_iter().map(entry).collect();
        let Some(last) = entries.len().checked_sub(1) else {
            return Self::default();
        };
        let cursor = cursor.min(last);
        let excess = entries.len().saturating_sub(MAX_ENTRIES);
        let before = excess.min(cursor.saturating_sub(MAX_ENTRIES / 2));
        entries.drain(..before);
        entries.truncate(MAX_ENTRIES);
        Self {
            entries: Arc::new(entries),
            cursor: Some(cursor - before),
        }
    }

    fn entries_mut(&mut self) -> &mut Vec<Entry> {
        Arc::make_mut(&mut self.entries)
    }

    /// The entries, oldest first.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The current entry.
    pub fn current(&self) -> Option<&Entry> {
        self.entries.get(self.cursor?)
    }

    /// The index of the current entry.
    pub fn cursor(&self) -> Option<usize> {
        self.cursor
    }

    /// Adds `address` after the current entry, dropping the entries forward of it.
    pub fn push(&mut self, address: Address) {
        let keep = self.cursor.map_or(0, |c| c + 1);
        let entries = self.entries_mut();
        entries.truncate(keep);
        entries.push(Entry::new(address));
        let excess = entries.len().saturating_sub(MAX_ENTRIES);
        entries.drain(..excess);
        self.cursor = Some(entries.len() - 1);
    }

    /// Replaces the current entry's address (a redirect, a reload of something else), or adds
    /// one if there is none.
    pub fn replace(&mut self, address: Address) {
        match self.cursor {
            Some(c) => self.entries_mut()[c] = Entry::new(address),
            None => self.push(address),
        }
    }

    /// The current entry's page is at `address` after all (the redirects its load followed
    /// ended there): what it shows is kept.
    pub fn landed(&mut self, address: Address) {
        if let Some(c) = self.cursor {
            self.entries_mut()[c].address = address;
        }
    }

    /// Removes the current entry (one just pushed for a navigation that went elsewhere: out
    /// of the browser); the one before becomes current.
    pub fn discard_current(&mut self) {
        let Some(c) = self.cursor else { return };
        self.entries_mut().remove(c);
        self.cursor = match c {
            0 if self.entries.is_empty() => None,
            0 => Some(0),
            c => Some(c - 1),
        };
    }

    /// What is left of it when its tab is closed: the pages that showed the entries are gone, and where
    /// each was scrolled to stays.
    pub fn without_pages(&self) -> Self {
        let mut left = self.clone();
        for entry in left.entries_mut() {
            if let Shown::Rust { page, .. } = &mut entry.shown {
                *page = None;
            }
        }
        left
    }

    /// Whether an entry on `origin` was shown: the user was there (an address that is loading
    /// for the first time, or that failed, was not, nor one only an earlier run of the browser
    /// showed).
    pub fn has_shown(&self, origin: &str) -> bool {
        self.entries
            .iter()
            .any(|e| e.address.origin == origin && e.engine().is_some())
    }

    /// Whether there is an entry before the current one.
    pub fn can_go_back(&self) -> bool {
        self.cursor.is_some_and(|c| c > 0)
    }

    /// Whether there is an entry after the current one.
    pub fn can_go_forward(&self) -> bool {
        self.cursor.is_some_and(|c| c + 1 < self.entries.len())
    }

    /// Moves to the entry `delta` away (`-1` back, `1` forward); the entry, if there is one.
    pub fn go(&mut self, delta: isize) -> Option<&Entry> {
        let c = self.cursor?;
        let i = c.checked_add_signed(delta)?;
        if i >= self.entries.len() {
            return None;
        }
        self.cursor = Some(i);
        self.entries.get(i)
    }

    /// Records that the current entry is shown by `page` of runtime tab `tab` (the document
    /// scroll anchor it had is kept).
    pub fn shown_by(&mut self, tab: TabId, page: PageId) {
        if let Some(c) = self.cursor {
            let e = &mut self.entries_mut()[c];
            let scroll = e.scroll();
            e.shown = Shown::Rust {
                page: Some((tab, page)),
                scroll,
            };
        }
    }

    /// Records that the current entry is shown by a web surface (the offset it had is kept).
    pub fn shown_on_web(&mut self) {
        if let Some(c) = self.cursor {
            let e = &mut self.entries_mut()[c];
            e.shown = Shown::Web {
                scroll: e.web_scroll(),
            };
        }
    }

    /// The index of the entry that `page` of runtime tab `tab` shows, if one does.
    pub fn entry_of(&self, tab: TabId, page: PageId) -> Option<usize> {
        let shows = |e: &Entry| e.page() == Some((tab, page));
        self.entries.iter().rposition(shows)
    }

    /// Records the scroll anchor of the document `page` of runtime tab `tab` shows, on the
    /// entry that page shows (if any still does).
    pub fn note_scroll(&mut self, tab: TabId, page: PageId, anchor: ScrollAnchor) {
        if let Some(at) = self.entry_of(tab, page)
            && self.entries[at].scroll() != Some(anchor)
            && let Shown::Rust { scroll, .. } = &mut self.entries_mut()[at].shown
        {
            *scroll = Some(anchor);
        }
    }

    /// Records the scroll offset of the HTML page the current entry shows.
    pub fn note_web_scroll(&mut self, offset: Scroll) {
        if let Some(c) = self.cursor
            && let Shown::Web { scroll } = self.entries[c].shown
            && scroll != offset
            && let Shown::Web { scroll } = &mut self.entries_mut()[c].shown
        {
            *scroll = offset;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rweb_flow::units::Lu;

    fn a(path: &str) -> Address {
        Address::parse(&format!("https://a.test{path}")).unwrap()
    }

    #[test]
    fn push_back_forward_and_truncate() {
        let mut h = History::new();
        assert!(h.current().is_none() && !h.can_go_back() && h.go(-1).is_none());
        h.push(a("/1"));
        h.push(a("/2"));
        h.push(Address::parse("https://b.test/3").unwrap());
        assert_eq!(h.go(-1).unwrap().address, a("/2"));
        assert_eq!(h.go(-1).unwrap().address, a("/1"));
        assert!(h.go(-1).is_none() && h.cursor() == Some(0));
        assert!(h.can_go_forward());
        assert_eq!(h.go(1).unwrap().address, a("/2"));
        // A new visit drops what was forward.
        h.push(a("/4"));
        assert!(!h.can_go_forward());
        assert_eq!(
            h.entries()
                .iter()
                .map(|e| e.address.path.as_str())
                .collect::<Vec<_>>(),
            ["/1", "/2", "/4"]
        );
        h.replace(a("/5"));
        assert_eq!(h.current().unwrap().address, a("/5"));
    }

    #[test]
    fn bounded() {
        let mut h = History::new();
        for i in 0..MAX_ENTRIES + 5 {
            h.push(a(&format!("/{i}")));
        }
        assert_eq!(h.entries().len(), MAX_ENTRIES);
        assert_eq!(h.entries()[0].address, a("/5"));
        assert_eq!(h.cursor(), Some(MAX_ENTRIES - 1));
    }

    #[test]
    fn scroll_goes_to_the_entry_its_page_shows() {
        let mut h = History::new();
        h.push(a("/doc"));
        h.shown_by(TabId(1), PageId(1));
        h.push(a("/next"));
        let anchor = ScrollAnchor {
            block: 40,
            offset: Lu::whole_px(12),
        };
        // The old page is still on screen while the next one loads: its scroll lands on its
        // own entry, not on the new current one.
        h.note_scroll(TabId(1), PageId(1), anchor);
        assert_eq!(h.current().unwrap().scroll(), None);
        assert_eq!(h.go(-1).unwrap().scroll(), Some(anchor));
        // An unknown page changes nothing.
        h.note_scroll(TabId(2), PageId(1), ScrollAnchor::default());
        assert_eq!(h.current().unwrap().scroll(), Some(anchor));
        // Shown by another page later, the entry keeps where it was scrolled.
        h.shown_by(TabId(3), PageId(1));
        assert_eq!(h.current().unwrap().scroll(), Some(anchor));
    }

    #[test]
    fn an_entry_remembers_its_engine_and_where_each_scrolled() {
        let mut h = History::new();
        h.push(a("/doc"));
        assert_eq!(h.current().unwrap().engine(), None);
        h.shown_by(TabId(1), PageId(1));
        assert_eq!(h.current().unwrap().engine(), Some(Engine::Rust));
        h.push(Address::parse("https://idp.test/login").unwrap());
        // A scroll before the surface showed the entry has nowhere to go.
        h.note_web_scroll(Scroll { x: 0.0, y: 5.0 });
        assert_eq!(h.current().unwrap().web_scroll(), Scroll::default());
        h.shown_on_web();
        let offset = Scroll { x: 0.0, y: 300.0 };
        h.note_web_scroll(offset);
        assert_eq!(h.current().unwrap().engine(), Some(Engine::Web));
        assert_eq!(h.current().unwrap().web_scroll(), offset);
        assert_eq!(h.current().unwrap().page(), None);
        // Shown again by a surface (back to it), the offset stays for it.
        h.shown_on_web();
        assert_eq!(h.current().unwrap().web_scroll(), offset);
        // The redirects ended elsewhere: the address changes, what showed it stays.
        h.landed(Address::parse("https://idp.test/login/form").unwrap());
        assert_eq!(h.current().unwrap().address.path, "/login/form");
        assert_eq!(h.current().unwrap().engine(), Some(Engine::Web));
        // The same address served by the other engine on a later visit.
        h.shown_by(TabId(2), PageId(4));
        assert_eq!(h.current().unwrap().engine(), Some(Engine::Rust));
        assert_eq!(h.current().unwrap().web_scroll(), Scroll::default());
    }

    #[test]
    fn without_its_pages_it_has_the_place_in_each() {
        let mut h = History::new();
        let anchor = ScrollAnchor {
            block: 3,
            offset: Lu::whole_px(7),
        };
        h.push(a("/doc"));
        h.shown_by(TabId(1), PageId(1));
        h.note_scroll(TabId(1), PageId(1), anchor);
        h.push(a("/html"));
        h.shown_on_web();
        let offset = Scroll { x: 0.0, y: 300.0 };
        h.note_web_scroll(offset);
        h.push(a("/never-came"));
        h.go(-1);
        let mut left = h.without_pages();
        assert_eq!((left.cursor(), left.entries().len()), (Some(1), 3));
        assert_eq!(left.current().unwrap().web_scroll(), offset);
        assert_eq!(left.go(1).unwrap().engine(), None);
        let doc = left.go(-2).unwrap();
        assert_eq!((doc.scroll(), doc.page()), (Some(anchor), None));
        assert_eq!(doc.engine(), Some(Engine::Rust));
        // The page of another tab takes the place over when it shows the entry.
        left.shown_by(TabId(2), PageId(1));
        assert_eq!(left.current().unwrap().scroll(), Some(anchor));
    }

    #[test]
    fn a_page_an_earlier_run_showed_has_its_place_and_counts_as_not_shown() {
        let anchor = ScrollAnchor {
            block: 3,
            offset: Lu::whole_px(7),
        };
        let offset = Scroll { x: 1.0, y: 300.0 };
        let places = [
            Some(Place::Document(anchor)),
            Some(Place::Web(offset)),
            None,
        ];
        let pages = ["/doc", "/html", "/never-came"].map(a);
        let mut h = History::earlier(pages.into_iter().zip(places), 1);
        assert_eq!((h.cursor(), h.entries().len()), (Some(1), 3));
        assert!(!h.has_shown("https://a.test"));
        assert!(
            h.entries()
                .iter()
                .all(|e| e.engine().is_none() && e.page().is_none())
        );
        let kept: Vec<_> = h.entries().iter().map(Entry::place).collect();
        assert_eq!(kept, places);
        // What shows it takes the place over, if it is of its kind.
        h.shown_on_web();
        assert_eq!(h.current().unwrap().web_scroll(), offset);
        assert!(h.has_shown("https://a.test"));
        h.go(-1);
        h.shown_by(TabId(1), PageId(1));
        assert_eq!(h.current().unwrap().scroll(), Some(anchor));
        h.shown_on_web();
        assert_eq!(h.current().unwrap().web_scroll(), Scroll::default());
    }

    #[test]
    fn an_earlier_history_is_bounded_around_its_current_page() {
        let of = |n: usize, cursor: usize| {
            let h = History::earlier((0..n).map(|i| (a(&format!("/{i}")), None)), cursor);
            assert_eq!(h.entries().len(), n.min(MAX_ENTRIES), "{n} {cursor}");
            h.current().map(|e| e.address.path.clone())
        };
        assert_eq!(of(0, 0), None);
        assert_eq!(of(0, 9), None);
        for n in [1, 2, MAX_ENTRIES, MAX_ENTRIES + 1, 5 * MAX_ENTRIES] {
            for cursor in 0..n {
                assert_eq!(of(n, cursor), Some(format!("/{cursor}")), "{n}");
            }
            assert_eq!(of(n, usize::MAX), Some(format!("/{}", n - 1)));
        }
    }

    #[test]
    fn a_clone_is_the_same_until_something_changes() {
        let mut h = History::new();
        h.push(a("/1"));
        h.shown_by(TabId(1), PageId(1));
        h.note_scroll(TabId(1), PageId(1), ScrollAnchor::default());
        let before = h.clone();
        // What says nothing new copies nothing.
        h.note_scroll(TabId(1), PageId(1), ScrollAnchor::default());
        h.note_web_scroll(Scroll { x: 0.0, y: 9.0 });
        assert!(Arc::ptr_eq(&h.entries, &before.entries));
        h.push(a("/2"));
        assert_ne!(h, before);
        assert_eq!(before.entries().len(), 1);
        h.go(-1);
        assert_ne!(h, before);
        // What says the same is the same, whoever made it.
        let mut again = History::new();
        again.push(a("/1"));
        again.shown_by(TabId(1), PageId(1));
        again.note_scroll(TabId(1), PageId(1), ScrollAnchor::default());
        assert_eq!(again, before);
    }

    #[test]
    fn a_discarded_entry_leaves_the_one_before_current() {
        let mut h = History::new();
        h.discard_current();
        assert_eq!(h.cursor(), None);
        h.push(a("/1"));
        h.push(a("/2"));
        h.discard_current();
        assert_eq!(h.current().unwrap().address, a("/1"));
        assert_eq!(h.entries().len(), 1);
        h.discard_current();
        assert_eq!((h.cursor(), h.entries().len()), (None, 0));
    }
}
