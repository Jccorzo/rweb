//! A browser tab's history: the addresses it visited, across origins and engines, with where
//! each page was scrolled to.
//!
//! The runtime keeps a history per runtime tab, which is per origin; a browser tab moves
//! between origins by closing its runtime tab and opening another, and between engines (the
//! Rust engine and a web surface for an HTML page), so the history the user goes back and
//! forward in is this one. Each entry remembers what showed it ([`Shown`]): the runtime tab
//! and page (while that page lives) and the document's scroll anchor when the page was left,
//! or a web surface and its scroll offset. Going back to a document puts the reader where they
//! were, also when its texts have another size since ([`LeftAt`]); going back to an HTML page opens a
//! surface scrolled where it was. Which engine shows an entry is decided again on every visit (the server may
//! have changed what it serves).

use std::rc::Rc;

use std::collections::BTreeSet;

use rweb_flow::fenwick::ScrollAnchor;
use rweb_runtime::{PageId, TabId};
use rweb_webview::surface::Scroll;

use crate::address::Address;
use crate::ai::Piece;
use crate::scroll::Spot;
use crate::text_size::TextSize;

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

/// Where the reader of a page was when they left it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LeftAt {
    /// Where it was scrolled to, with its texts as large as they were.
    pub anchor: ScrollAnchor,
    /// How large they were. At another size the same place is somewhere else, for the lines break elsewhere.
    pub text_size: TextSize,
    /// In an interactive page the line they were at, or the part of a picture. A document has it in the anchor.
    pub spot: Option<LeftSpot>,
}

/// What the reader of an interactive page was at.
#[derive(Clone, Debug, PartialEq)]
pub struct LeftSpot {
    /// Which it was.
    pub spot: Spot,
    /// What its node showed ([`PageFrame::shows`]). That may be something else when the page is loaded again.
    ///
    /// [`PageFrame::shows`]: crate::page::PageFrame::shows
    pub shows: Rc<str>,
}

/// What last showed an entry.
#[derive(Clone, Debug, PartialEq)]
pub enum Shown {
    /// Nothing yet (it is loading, or failed).
    Nothing,
    /// A page of the Rust engine.
    Rust {
        /// The runtime tab and page, while that page lives.
        page: Option<(TabId, PageId)>,
        /// Where its reader was, last seen.
        scroll: Option<LeftAt>,
    },
    /// A web surface.
    Web {
        /// Where the page was scrolled to, last seen.
        scroll: Scroll,
    },
}

/// One visited address.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Where.
    pub address: Address,
    /// What showed it.
    pub shown: Shown,
    /// The passages of other squares that were looked for there: their words are in the address, and in
    /// what the page says.
    pub(crate) words: BTreeSet<Piece>,
}

impl Entry {
    fn new(address: Address, words: BTreeSet<Piece>) -> Self {
        Self {
            address,
            shown: Shown::Nothing,
            words,
        }
    }

    /// The engine that last showed it, if one did.
    pub fn engine(&self) -> Option<Engine> {
        match self.shown {
            Shown::Nothing => None,
            Shown::Rust { .. } => Some(Engine::Rust),
            Shown::Web { .. } => Some(Engine::Web),
        }
    }

    /// Whether its page was ever shown: not while it loads for the first time, nor when that failed.
    pub fn was_shown(&self) -> bool {
        self.shown != Shown::Nothing
    }

    /// The runtime tab and page that showed it, while that page lives.
    pub fn page(&self) -> Option<(TabId, PageId)> {
        match self.shown {
            Shown::Rust { page, .. } => page,
            _ => None,
        }
    }

    /// Where the reader of a page of the Rust engine was, last seen.
    pub fn scroll(&self) -> Option<&LeftAt> {
        match &self.shown {
            Shown::Rust { scroll, .. } => scroll.as_ref(),
            _ => None,
        }
    }

    /// Where an HTML page was scrolled to, last seen (zero for the top).
    pub fn web_scroll(&self) -> Scroll {
        match self.shown {
            Shown::Web { scroll } => scroll,
            _ => Scroll::default(),
        }
    }
}

/// The entries and the current one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct History {
    entries: Vec<Entry>,
    cursor: Option<usize>,
}

impl History {
    /// An empty history.
    pub fn new() -> Self {
        Self::default()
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

    /// Adds `address` after the current entry, dropping the entries forward of it. What was looked for
    /// there goes along while that is on the same site.
    pub fn push(&mut self, address: Address) {
        let words = self.words_at(None, &address);
        let keep = self.cursor.map_or(0, |c| c + 1);
        self.entries.truncate(keep);
        self.entries.push(Entry::new(address, words));
        if self.entries.len() > MAX_ENTRIES {
            let excess = self.entries.len() - MAX_ENTRIES;
            self.entries.drain(..excess);
        }
        self.cursor = Some(self.entries.len() - 1);
    }

    /// Replaces the current entry's address (a redirect, a reload of something else), or adds
    /// one if there is none.
    pub fn replace(&mut self, address: Address) {
        match self.cursor {
            Some(c) => {
                let words = std::mem::take(&mut self.entries[c].words);
                self.entries[c] = Entry::new(address, words);
            }
            None => self.push(address),
        }
    }

    /// The passages of other squares that were looked for in the current entry, or in the one whose page
    /// shows while that is on its way, which is at `shown`.
    pub(crate) fn words(
        &self,
        shown: Option<&Address>,
    ) -> impl Iterator<Item = (&Address, &Piece)> {
        let entries = self.entries.iter().enumerate();
        let of = entries
            .filter(move |(at, entry)| Some(*at) == self.cursor || Some(&entry.address) == shown);
        of.flat_map(|(_, entry)| entry.words.iter().map(|piece| (&entry.address, piece)))
    }

    /// Those of them that `to` can have, which is gone to from there. More results of a search, and
    /// whatever leads out of them, are on its site and have the words in their address too. Another site
    /// was only found with them.
    pub(crate) fn words_at(&self, shown: Option<&Address>, to: &Address) -> BTreeSet<Piece> {
        let on_the_site = self.words(shown).filter(|(at, _)| at.origin == to.origin);
        on_the_site.map(|(_, piece)| piece.clone()).collect()
    }

    /// The current entry was opened to look for `words`.
    pub(crate) fn looks_for(&mut self, words: BTreeSet<Piece>) {
        if let Some(c) = self.cursor {
            self.entries[c].words = words;
        }
    }

    /// The current entry's page is at `address` after all (the redirects its load followed
    /// ended there): what it shows is kept.
    pub fn landed(&mut self, address: Address) {
        if let Some(c) = self.cursor {
            self.entries[c].address = address;
        }
    }

    /// Removes the current entry (one just pushed for a navigation that went elsewhere: out
    /// of the browser); the one before becomes current.
    pub fn discard_current(&mut self) {
        let Some(c) = self.cursor else { return };
        self.entries.remove(c);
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
        for entry in &mut left.entries {
            if let Shown::Rust { page, .. } = &mut entry.shown {
                *page = None;
            }
        }
        left
    }

    /// Whether an entry on `origin` was shown: the user was there (an address that is loading
    /// for the first time, or that failed, was not).
    pub fn has_shown(&self, origin: &str) -> bool {
        self.entries
            .iter()
            .any(|e| e.address.origin == origin && e.was_shown())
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

    /// Records that the current entry is shown by `page` of runtime tab `tab` (where its reader was is
    /// kept).
    pub fn shown_by(&mut self, tab: TabId, page: PageId) {
        if let Some(c) = self.cursor {
            let e = &mut self.entries[c];
            let scroll = e.scroll().cloned();
            e.shown = Shown::Rust {
                page: Some((tab, page)),
                scroll,
            };
        }
    }

    /// Records that the current entry is shown by a web surface (the offset it had is kept).
    pub fn shown_on_web(&mut self) {
        if let Some(c) = self.cursor {
            let e = &mut self.entries[c];
            e.shown = Shown::Web {
                scroll: e.web_scroll(),
            };
        }
    }

    /// Records where the reader of `page` of runtime tab `tab` is, on the entry that page shows (if any
    /// still does).
    pub fn note_scroll(&mut self, tab: TabId, page: PageId, at: LeftAt) {
        if let Some(e) = self
            .entries
            .iter_mut()
            .rev()
            .find(|e| e.page() == Some((tab, page)))
            && let Shown::Rust { scroll, .. } = &mut e.shown
        {
            *scroll = Some(at);
        }
    }

    /// Records the scroll offset of the HTML page the current entry shows.
    pub fn note_web_scroll(&mut self, offset: Scroll) {
        if let Some(c) = self.cursor
            && let Shown::Web { scroll } = &mut self.entries[c].shown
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
        let left = LeftAt {
            anchor,
            text_size: TextSize::NORMAL.larger(),
            spot: None,
        };
        // The old page is still on screen while the next one loads: its scroll lands on its
        // own entry, not on the new current one.
        h.note_scroll(TabId(1), PageId(1), left.clone());
        assert_eq!(h.current().unwrap().scroll(), None);
        assert_eq!(h.go(-1).unwrap().scroll(), Some(&left));
        // An unknown page changes nothing.
        h.note_scroll(TabId(2), PageId(1), LeftAt::default());
        assert_eq!(h.current().unwrap().scroll(), Some(&left));
        // Shown by another page later, the entry keeps where it was scrolled.
        h.shown_by(TabId(3), PageId(1));
        assert_eq!(h.current().unwrap().scroll(), Some(&left));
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
        let at = LeftAt {
            anchor,
            text_size: TextSize::NORMAL.smaller(),
            spot: None,
        };
        h.push(a("/doc"));
        h.shown_by(TabId(1), PageId(1));
        h.note_scroll(TabId(1), PageId(1), at.clone());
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
        assert_eq!((doc.scroll(), doc.page()), (Some(&at), None));
        assert_eq!(doc.engine(), Some(Engine::Rust));
        // The page of another tab takes the place over when it shows the entry.
        left.shown_by(TabId(2), PageId(1));
        assert_eq!(left.current().unwrap().scroll(), Some(&at));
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
