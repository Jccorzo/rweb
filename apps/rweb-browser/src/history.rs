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
//!
//! An entry an earlier run of the browser had keeps what that left it at, address, place and title, until that
//! page came in this one ([`Left`]). A site can lead elsewhere from there: whoever is signed in no more gets the
//! page to sign in at. The entry is where it led then, for that is what shows, and what is worth keeping of it,
//! and what is loaded when the user comes back to it, is what it was left at.
//!
//! A clone shares the entries with what it was made of until one of the two changes, so to take one
//! costs next to nothing, and one taken before says by [`PartialEq`] whether anything was changed since.

use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;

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

/// Where a page was scrolled to when it was left: as much of that as is worth keeping when the browser quits,
/// which is nothing of what the page says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// A page of the Rust engine, and how large its texts were then ([`LeftAt`]).
    Document(ScrollAnchor, TextSize),
    /// An HTML page.
    Web(Scroll),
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
    pub shows: Arc<str>,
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

/// What an earlier run of the browser left an entry at.
#[derive(Clone, Debug, PartialEq)]
pub struct Left {
    /// Where.
    pub address: Address,
    /// Where the page there was scrolled to, when that is known: it may never have come.
    pub place: Option<Place>,
    /// What the page there called itself, when that is known: of the current entry alone ([`History::called`]).
    pub title: Option<String>,
}

/// One visited address.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Where: the address of what shows, or is to.
    pub address: Address,
    /// What showed it, in this run of the browser.
    pub shown: Shown,
    /// What an earlier run left it at, as long as the page there did not come in this one.
    pub left: Option<Left>,
    /// The passages of other squares that were looked for there: their words are in the address, and in
    /// what the page says.
    pub(crate) words: Arc<BTreeSet<Piece>>,
    /// What a search has to do with it.
    pub(crate) search: OfSearch,
}

/// What a search has to do with the page of an entry, as far as the tab knows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OfSearch {
    /// Nothing, or its address says it to whoever has the search.
    #[default]
    Nothing,
    /// It was asked for the page, as its address says.
    Asked,
    /// It was asked, and the page is at an address that does not say so: its site led there, or the browser has
    /// that search no more.
    LedThere,
    /// The results for a passage led on to the page, on their site.
    LedOn,
}

impl OfSearch {
    /// Whether the page is what a search was asked for.
    pub fn is_results(self) -> bool {
        matches!(self, Self::Asked | Self::LedThere)
    }

    /// What the search of a page at `from` has to do with the one at `to`, which is gone to from there. Where an
    /// address says itself what it is a result of nothing has to be known of the next one. Else more results
    /// are the same page, asked for something else, and all that results for a passage led on to can have its
    /// words, on their site.
    fn goes_along(self, from: &Address, to: &Address) -> Self {
        let goes = match self {
            Self::Nothing | Self::Asked => false,
            Self::LedThere => is_same_page(from, to),
            Self::LedOn => from.origin == to.origin,
        };
        if goes { self } else { Self::Nothing }
    }

    /// The same where that page is not there yet and its site has led to `from`.
    pub(crate) fn led_to(self, from: &Address, to: &Address) -> Self {
        let there = match self {
            Self::Asked => Self::LedThere,
            there => there,
        };
        there.goes_along(from, to)
    }
}

/// A page of the history of a tab that an earlier run of the browser left.
#[derive(Clone, Debug, PartialEq)]
pub struct Earlier {
    /// Where it is.
    pub address: Address,
    /// Where it was scrolled to, when that is known.
    pub place: Option<Place>,
    /// What a search had to do with it. Whether its address says so is for whoever has the searches to say.
    pub search: OfSearch,
}

impl From<(Address, Option<Place>)> for Earlier {
    fn from((address, place): (Address, Option<Place>)) -> Self {
        Self {
            address,
            place,
            search: OfSearch::Nothing,
        }
    }
}

impl Entry {
    fn new(address: Address, words: Arc<BTreeSet<Piece>>) -> Self {
        Self {
            address,
            shown: Shown::Nothing,
            left: None,
            words,
            search: OfSearch::Nothing,
        }
    }

    /// What a search has to do with its page, as far as the tab knows.
    pub fn search(&self) -> OfSearch {
        self.search
    }

    /// What of it is worth keeping, as [`Entry::kept`] says, for the next run of the browser.
    pub fn as_earlier(&self, now: Option<Place>) -> Earlier {
        let (address, place) = self.kept(now);
        Earlier {
            address: address.clone(),
            place,
            search: self.search_to_keep(),
        }
    }

    /// The same of what a search has to do with it. Whose words it has is kept beside that, for as long as these
    /// tabs are there.
    pub(crate) fn search_to_keep(&self) -> OfSearch {
        match self.search {
            OfSearch::Asked => OfSearch::LedThere,
            OfSearch::Nothing if !self.words.is_empty() => OfSearch::LedOn,
            search => search,
        }
    }

    /// Whether the site led elsewhere from what an earlier run left it at.
    pub fn is_led_elsewhere(&self) -> bool {
        let left = self.left.as_ref();
        left.is_some_and(|left| left.address != self.address)
    }

    /// Where an earlier run left the page that is to come here: of no other page it is the place.
    fn left_place(&self) -> Option<Place> {
        let left = self.left.as_ref().filter(|_| !self.is_led_elsewhere());
        left.and_then(|left| left.place)
    }

    /// What of it is worth keeping: its address, and where its page is scrolled to, which is at `now` if that
    /// is known better than here. Where the site led elsewhere it is what an earlier run left it at: the
    /// user did not choose to go on from there.
    pub fn kept(&self, now: Option<Place>) -> (&Address, Option<Place>) {
        match &self.left {
            Some(left) if self.is_led_elsewhere() => (&left.address, left.place),
            _ => (&self.address, now.or(self.place())),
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
    pub fn scroll(&self) -> Option<LeftAt> {
        match &self.shown {
            Shown::Rust { scroll, .. } => scroll.clone(),
            Shown::Nothing => match self.left_place()? {
                Place::Document(anchor, text_size) => Some(LeftAt {
                    anchor,
                    text_size,
                    spot: None,
                }),
                Place::Web(_) => None,
            },
            Shown::Web { .. } => None,
        }
    }

    /// Where an HTML page was scrolled to, last seen (zero for the top).
    pub fn web_scroll(&self) -> Scroll {
        match self.shown {
            Shown::Web { scroll } => scroll,
            Shown::Nothing => match self.left_place() {
                Some(Place::Web(scroll)) => scroll,
                _ => Scroll::default(),
            },
            Shown::Rust { .. } => Scroll::default(),
        }
    }

    /// Where it was scrolled to, last seen, whatever kind of page it is; `None` when that is not known.
    pub fn place(&self) -> Option<Place> {
        match &self.shown {
            Shown::Nothing => self.left_place(),
            Shown::Rust { scroll, .. } => {
                let place = |at: &LeftAt| Place::Document(at.anchor, at.text_size);
                scroll.as_ref().map(place)
            }
            Shown::Web { scroll } => Some(Place::Web(*scroll)),
        }
    }
}

/// Whether `a` and `b` are the same page of the same site, whatever each asks it for.
pub(crate) fn is_same_page(a: &Address, b: &Address) -> bool {
    let page = |address: &Address| address.path.find('?').unwrap_or(address.path.len());
    a.origin == b.origin && a.path[..page(a)] == b.path[..page(b)]
}

/// The entries and the current one.
#[derive(Clone, Debug, Default)]
pub struct History {
    entries: Arc<Vec<Entry>>,
    cursor: Option<usize>,
}

impl PartialEq for History {
    fn eq(&self, other: &Self) -> bool {
        let shared = self.has_entries_of(other);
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
    pub fn earlier(pages: impl IntoIterator<Item = impl Into<Earlier>>, cursor: usize) -> Self {
        let entry = |page: Earlier| {
            let Earlier {
                address,
                place,
                search,
            } = page;
            let left = address.clone();
            let mut entry = Entry::new(address, Arc::default());
            entry.left = Some(Left {
                address: left,
                place,
                title: None,
            });
            entry.search = search;
            entry
        };
        let mut entries: Vec<Entry> = pages.into_iter().map(|page| entry(page.into())).collect();
        let Some(last) = entries.len().checked_sub(1) else {
            return Self::default();
        };
        let cursor = cursor.min(last);
        let around = Self::around(entries.len(), cursor);
        entries.truncate(around.end);
        entries.drain(..around.start);
        Self {
            entries: Arc::new(entries),
            cursor: Some(cursor - around.start),
        }
    }

    /// The same, where the page that an earlier run left the current entry at called itself `title`. That goes
    /// with the rest of what was left: wherever the entry goes, and until that page came.
    pub fn called(mut self, title: Option<String>) -> Self {
        let current = self.cursor.map(|c| &mut self.entries_mut()[c]);
        if let Some(left) = current.and_then(|entry| entry.left.as_mut()) {
            left.title = title;
        }
        self
    }

    /// Which of `len` pages a history keeps that is at the one at `cursor` ([`History::earlier`]).
    pub(crate) fn around(len: usize, cursor: usize) -> Range<usize> {
        let excess = len.saturating_sub(MAX_ENTRIES);
        let before = excess.min(cursor.saturating_sub(MAX_ENTRIES / 2));
        before..len.min(before + MAX_ENTRIES)
    }

    /// Whether its entries are those of `other`, of which one is a clone of the other: that takes no look at
    /// them. Where it is not so, they can be equal all the same.
    pub(crate) fn has_entries_of(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.entries, &other.entries)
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

    /// Adds `address` after the current entry, dropping the entries forward of it. What was looked for
    /// there goes along while that is on the same site.
    pub fn push(&mut self, address: Address) {
        let words = self.words_at(None, &address);
        let search = self.leads_on(None, &address);
        let keep = self.cursor.map_or(0, |c| c + 1);
        let entries = self.entries_mut();
        entries.truncate(keep);
        entries.push(Entry {
            search,
            ..Entry::new(address, Arc::new(words))
        });
        let excess = entries.len().saturating_sub(MAX_ENTRIES);
        entries.drain(..excess);
        self.cursor = Some(entries.len() - 1);
    }

    /// The entries that one goes on from: the current one, and the one whose page shows while that is on its way,
    /// which is at `shown`.
    fn gone_on_from(&self, shown: Option<&Address>) -> impl Iterator<Item = &Entry> {
        let entries = self.entries.iter().enumerate();
        let of = entries
            .filter(move |(at, entry)| Some(*at) == self.cursor || Some(&entry.address) == shown);
        of.map(|(_, entry)| entry)
    }

    /// What the search of one of these has to do with `to`, which is gone to from there.
    pub(crate) fn leads_on(&self, shown: Option<&Address>, to: &Address) -> OfSearch {
        let from = self.gone_on_from(shown);
        let mut goes = from.map(|entry| entry.search.goes_along(&entry.address, to));
        goes.find(|search| *search != OfSearch::Nothing)
            .unwrap_or_default()
    }

    /// The page of the current entry has that to do with a search.
    pub(crate) fn is_of(&mut self, search: OfSearch) {
        if let Some(c) = self.cursor
            && self.entries[c].search != search
        {
            self.entries_mut()[c].search = search;
        }
    }

    /// Whoever has the searches says by `is_results` whether an address is that of results: of every entry of
    /// which nothing else is known that counts.
    pub(crate) fn note_results(&mut self, is_results: &dyn Fn(&Address) -> bool) {
        let entries = self.entries.iter().enumerate();
        let new = entries.filter(|(_, e)| e.search == OfSearch::Nothing && is_results(&e.address));
        let new: Vec<usize> = new.map(|(at, _)| at).collect();
        if !new.is_empty() {
            let entries = self.entries_mut();
            new.into_iter()
                .for_each(|at| entries[at].search = OfSearch::Asked);
        }
    }

    /// The same of the current entry alone, by whether a search is asked for its page, and whether its address
    /// says so.
    pub(crate) fn asks_a_search(&mut self, is_asked: bool, says_so: bool) {
        let Some(entry) = self.current() else { return };
        if says_so {
            self.is_of(OfSearch::Asked);
        } else if is_asked || entry.search == OfSearch::Asked {
            self.is_of(OfSearch::LedThere);
        }
    }

    /// Replaces the current entry's address (a redirect, a reload of something else), or adds
    /// one if there is none.
    pub fn replace(&mut self, address: Address) {
        match self.cursor {
            Some(c) => {
                let entry = &mut self.entries_mut()[c];
                *entry = Entry {
                    search: entry.search,
                    ..Entry::new(address, std::mem::take(&mut entry.words))
                };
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
        let of = self.gone_on_from(shown);
        of.flat_map(|entry| entry.words.iter().map(|piece| (&entry.address, piece)))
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
            self.entries_mut()[c].words = Arc::new(words);
        }
    }

    /// The page of entry `at` has `words`, as an earlier run of the browser knew.
    pub(crate) fn had_words(&mut self, at: usize, words: Arc<BTreeSet<Piece>>) {
        if let Some(entry) = self.entries_mut().get_mut(at) {
            entry.words = words;
        }
    }

    /// The current entry's page is at `address` after all (the redirects its load followed
    /// ended there): what shows it is kept, and what an earlier run left it at. Where another page was
    /// scrolled to says nothing of the one that is there.
    pub fn landed(&mut self, address: Address) {
        if let Some(c) = self.cursor
            && self.entries[c].address != address
        {
            let e = &mut self.entries_mut()[c];
            e.address = address;
            if e.search == OfSearch::Asked {
                e.search = OfSearch::LedThere;
            }
            match &mut e.shown {
                Shown::Nothing => {}
                Shown::Rust { scroll, .. } => *scroll = None,
                Shown::Web { scroll } => *scroll = Scroll::default(),
            }
        }
    }

    /// The page of the current entry came: what an earlier run left there is over. So it is for an entry from
    /// which the site led elsewhere, once the tab is where that was left all the same.
    pub fn came(&mut self) {
        let Some(c) = self.cursor else { return };
        let here = &self.entries[c].address;
        let is_over = |(at, e): (usize, &Entry)| {
            let left = e.left.as_ref().filter(|left| left.address == *here);
            left.is_some() && (at == c || e.is_led_elsewhere())
        };
        let over: Vec<usize> = (0..)
            .zip(&*self.entries)
            .filter(|e| is_over(*e))
            .map(|(at, _)| at)
            .collect();
        if !over.is_empty() {
            let entries = self.entries_mut();
            over.into_iter().for_each(|at| entries[at].left = None);
        }
    }

    /// The address to load when the user comes to the current entry, or has it loaded again. Where the site
    /// led elsewhere it is what an earlier run left it at, and the entry is there from then on, until that
    /// leads elsewhere again.
    pub fn to_load(&mut self) -> Option<Address> {
        let c = self.cursor?;
        if self.entries[c].is_led_elsewhere() {
            let e = &mut self.entries_mut()[c];
            e.shown = Shown::Nothing;
            if let Some(left) = &e.left {
                e.address = left.address.clone();
            }
        }
        self.current().map(|e| e.address.clone())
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
            let e = &mut self.entries_mut()[c];
            let scroll = e.scroll();
            e.shown = Shown::Rust {
                page: Some((tab, page)),
                scroll,
            };
            self.came();
        }
    }

    /// Records that the current entry is shown by a web surface (the offset it had is kept). Whether its page
    /// came is for that to say ([`History::came`]): it asks the site once more, and may be led elsewhere.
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

    /// Records where the reader of `page` of runtime tab `tab` is, on the entry that page shows (if any
    /// still does).
    pub fn note_scroll(&mut self, tab: TabId, page: PageId, at: LeftAt) {
        let at = Some(at);
        if let Some(entry) = self.entry_of(tab, page)
            && self.entries[entry].scroll() != at
            && let Shown::Rust { scroll, .. } = &mut self.entries_mut()[entry].shown
        {
            *scroll = at;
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
        let left = LeftAt {
            anchor,
            text_size: TextSize::NORMAL.larger(),
            spot: None,
        };
        // The old page is still on screen while the next one loads: its scroll lands on its
        // own entry, not on the new current one.
        h.note_scroll(TabId(1), PageId(1), left.clone());
        assert_eq!(h.current().unwrap().scroll(), None);
        assert_eq!(h.go(-1).unwrap().scroll(), Some(left.clone()));
        // An unknown page changes nothing.
        h.note_scroll(TabId(2), PageId(1), LeftAt::default());
        assert_eq!(h.current().unwrap().scroll(), Some(left.clone()));
        // Shown by another page later, the entry keeps where it was scrolled.
        h.shown_by(TabId(3), PageId(1));
        assert_eq!(h.current().unwrap().scroll(), Some(left.clone()));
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
        // The redirects ended elsewhere: the address changes, what showed it stays, and it is at its top.
        h.landed(Address::parse("https://idp.test/login/form").unwrap());
        assert_eq!(h.current().unwrap().address.path, "/login/form");
        assert_eq!(h.current().unwrap().engine(), Some(Engine::Web));
        assert_eq!(h.current().unwrap().web_scroll(), Scroll::default());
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
        assert_eq!((doc.scroll(), doc.page()), (Some(at.clone()), None));
        assert_eq!(doc.engine(), Some(Engine::Rust));
        // The page of another tab takes the place over when it shows the entry.
        left.shown_by(TabId(2), PageId(1));
        assert_eq!(left.current().unwrap().scroll(), Some(at.clone()));
    }

    #[test]
    fn a_page_an_earlier_run_showed_has_its_place_and_counts_as_not_shown() {
        let anchor = ScrollAnchor {
            block: 3,
            offset: Lu::whole_px(7),
        };
        let offset = Scroll { x: 1.0, y: 300.0 };
        let places = [
            Some(Place::Document(anchor, TextSize::NORMAL.larger())),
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
        h.came();
        assert_eq!(h.current().unwrap().left, None);
        h.go(-1);
        h.shown_by(TabId(1), PageId(1));
        let left = LeftAt {
            anchor,
            text_size: TextSize::NORMAL.larger(),
            spot: None,
        };
        assert_eq!(h.current().unwrap().scroll(), Some(left));
        h.shown_on_web();
        assert_eq!(h.current().unwrap().web_scroll(), Scroll::default());
    }

    /// The entry the tab is at: where it is, what is worth keeping of it, and where the page there is
    /// scrolled to.
    fn now(h: &History) -> (Address, (Address, Option<Place>), Option<Place>) {
        let e = h.current().unwrap();
        let (address, place) = e.kept(None);
        (e.address.clone(), (address.clone(), place), e.place())
    }

    #[test]
    fn what_an_earlier_run_left_is_kept_when_the_site_leads_elsewhere() {
        let at = |block| ScrollAnchor {
            block,
            offset: Lu::ZERO,
        };
        let document = |block| Place::Document(at(block), TextSize::NORMAL);
        let place = Some(document(40));
        let left = (a("/report"), place);
        let mut h = History::earlier([(a("/"), None), left.clone()], 1);
        assert_eq!(now(&h), (a("/report"), left.clone(), place));
        assert!(!h.current().unwrap().is_led_elsewhere());

        // What is there begins at its top, and where it is scrolled to then is worth nothing.
        h.landed(a("/login"));
        assert!(h.current().unwrap().is_led_elsewhere());
        assert_eq!(now(&h), (a("/login"), left.clone(), None));
        h.shown_by(TabId(1), PageId(1));
        assert_eq!(now(&h), (a("/login"), left.clone(), None));
        let there = LeftAt {
            anchor: at(2),
            ..LeftAt::default()
        };
        h.note_scroll(TabId(1), PageId(1), there.clone());
        assert_eq!(h.current().unwrap().scroll(), Some(there));
        let kept = h.current().unwrap().kept(Some(document(3)));
        assert_eq!(kept, (&left.0, left.1));
        // It is noted again and again as long as the page is there.
        let before = h.clone();
        h.landed(a("/login"));
        h.shown_by(TabId(1), PageId(1));
        assert_eq!(h, before);

        // Loaded again it is what was left, and led elsewhere again, to a web view this time.
        assert_eq!(h.to_load(), Some(a("/report")));
        assert_eq!(now(&h), (a("/report"), left.clone(), place));
        assert_eq!(h.current().unwrap().page(), None);
        assert_eq!(h.to_load(), Some(a("/report")));
        h.shown_on_web();
        h.landed(a("/login"));
        h.came();
        let top = Some(Place::Web(Scroll::default()));
        assert_eq!(now(&h), (a("/login"), left.clone(), top));
        // Whoever goes on from there comes back to what was left.
        h.push(a("/home"));
        h.shown_by(TabId(1), PageId(2));
        assert!(h.entries()[1].is_led_elsewhere());
        h.go(-1);
        assert_eq!(h.to_load(), Some(a("/report")));

        // Once it comes that is over: it is an entry as any.
        h.landed(a("/report"));
        h.shown_by(TabId(1), PageId(3));
        assert_eq!(now(&h), (a("/report"), left.clone(), place));
        assert_eq!(h.current().unwrap().left, None);
        h.landed(a("/login"));
        assert_eq!(now(&h).1, (a("/login"), None));
        assert_eq!(h.to_load(), Some(a("/login")));
        assert_eq!(History::new().to_load(), None);
    }

    #[test]
    fn what_was_left_comes_in_another_entry_too() {
        let offset = Some(Place::Web(Scroll { x: 0.0, y: 300.0 }));
        let pages = [
            (a("/report"), offset),
            (a("/2"), None),
            (a("/report"), None),
        ];
        let mut h = History::earlier(pages, 2);
        h.landed(a("/login"));
        h.shown_by(TabId(1), PageId(1));
        // To go there is not to be there: it can lead elsewhere as before.
        h.push(a("/report"));
        assert!(h.entries()[2].is_led_elsewhere());
        h.landed(a("/login"));
        h.shown_by(TabId(1), PageId(2));
        assert!(h.entries()[2].is_led_elsewhere());
        assert_eq!(now(&h).1, (a("/login"), None), "nobody left that");
        h.push(a("/report"));
        h.shown_by(TabId(1), PageId(3));
        assert_eq!(h.entries()[2].left, None);
        assert_eq!(h.entries()[2].kept(None).0, &a("/login"));
        // Those that wait are as they were left.
        assert_eq!(h.entries()[0].kept(None), (&a("/report"), offset));
        assert!(h.entries()[1].left.is_some());
        // Nothing is copied where that says nothing new.
        let before = h.clone();
        h.came();
        assert!(h.has_entries_of(&before));
        History::new().came();
    }

    #[test]
    fn an_earlier_history_is_bounded_around_its_current_page() {
        let of = |n: usize, cursor: usize| {
            let h = History::earlier((0..n).map(|i| (a(&format!("/{i}")), None)), cursor);
            assert_eq!(h.entries().len(), n.min(MAX_ENTRIES), "{n} {cursor}");
            if let Some(last) = n.checked_sub(1) {
                let paths = h.entries().iter().map(|e| e.address.path.clone());
                let around = History::around(n, cursor.min(last));
                assert!(paths.eq(around.map(|i| format!("/{i}"))), "{n} {cursor}");
            }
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
    fn a_page_a_search_was_asked_for_is_known_as_that_wherever_it_leads() {
        let is_search = |h: &History| -> Vec<bool> {
            let entries = h.entries().iter();
            entries.map(|e| e.search().is_results()).collect()
        };
        let mut h = History::new();
        h.push(a("/"));
        h.push(a("/find?q=tide"));
        h.asks_a_search(true, true);
        assert_eq!(h.current().unwrap().search(), OfSearch::Asked);
        // Whether another page is results its address says too, also one that is at the same path: some sites have
        // all their pages at one.
        let mut wiki = h.clone();
        wiki.push(a("/find?page=start"));
        wiki.asks_a_search(false, false);
        assert_eq!(is_search(&wiki), [false, true, false]);
        // The site has its results elsewhere.
        h.landed(Address::parse("https://www.a.test/?of=tide").unwrap());
        h.shown_by(TabId(1), PageId(1));
        assert_eq!(is_search(&h), [false, true]);
        // More of them are the same page, asked for something else; an article they lead to is none.
        for (to, is) in [
            ("https://www.a.test/?of=tide&page=2", true),
            ("https://www.a.test/", true),
            ("https://www.a.test/article?of=tide", false),
            ("https://a.test/?of=tide", false),
        ] {
            let mut h = h.clone();
            h.push(Address::parse(to).unwrap());
            assert_eq!(is_search(&h), [false, true, is], "{to}");
        }
        // Nor is what comes after a page that is no results.
        let mut other = h.clone();
        other.go(-1);
        other.push(a("/?page=2"));
        assert_eq!(is_search(&other), [false, false]);
        // The next run knows it, and the one after that, also when the site leads elsewhere again.
        for _ in 0..2 {
            let pages = h.entries().iter().map(|e| e.as_earlier(None));
            h = History::earlier(pages.collect::<Vec<_>>(), 1);
            assert_eq!(is_search(&h), [false, true]);
            h.landed(a("/login"));
            assert_eq!(is_search(&h), [false, true]);
        }
        assert_eq!(
            h.to_load(),
            Address::parse("https://www.a.test/?of=tide").ok()
        );
        assert_eq!(is_search(&h), [false, true]);
        // An address that leads to results is a search that was asked, and says so itself once it is there.
        let mut h = History::new();
        h.push(a("/go"));
        h.asks_a_search(true, false);
        assert_eq!(h.current().unwrap().search(), OfSearch::LedThere);
        h.landed(a("/find?q=tide"));
        h.asks_a_search(true, true);
        assert_eq!(h.current().unwrap().search(), OfSearch::Asked);
        // Of pages that came by themselves it is found out later, and not of one of which more is known.
        h.push(a("/find?q=moon"));
        h.landed(a("/of-the-moon"));
        h.push(a("/find?q=sun"));
        h.note_results(&|address| address.path.contains("?q="));
        assert_eq!(is_search(&h), [true, false, true]);
    }

    /// What results for a passage led on to has its words, on their site, for as long as anybody knows whose they
    /// are. A search led to it also after that.
    #[test]
    fn what_a_search_led_on_to_is_known_as_that_also_once_nobody_knows_of_which_passage() {
        let mut h = History::new();
        h.push(a("/find?q=tide"));
        h.asks_a_search(true, true);
        h.looks_for([Piece::before(1)].into());
        h.push(a("/item"));
        let kept = |h: &History| -> Vec<OfSearch> {
            let entries = h.entries().iter();
            entries.map(Entry::search_to_keep).collect()
        };
        assert_eq!(kept(&h), [OfSearch::LedThere, OfSearch::LedOn]);
        let pages = h.entries().iter().map(|e| e.as_earlier(None));
        let mut h = History::earlier(pages.collect::<Vec<_>>(), 1);
        assert!(h.entries().iter().all(|e| e.words.is_empty()));
        for (to, is) in [
            (a("/item/2"), OfSearch::LedOn),
            (a("/other?q=1"), OfSearch::LedOn),
            (
                Address::parse("https://b.test/item").unwrap(),
                OfSearch::Nothing,
            ),
        ] {
            h.push(to);
            assert_eq!(kept(&h).last(), Some(&is));
        }
    }

    #[test]
    fn a_clone_is_the_same_until_something_changes() {
        let mut h = History::new();
        h.push(a("/1"));
        h.shown_by(TabId(1), PageId(1));
        h.note_scroll(TabId(1), PageId(1), LeftAt::default());
        let before = h.clone();
        // What says nothing new copies nothing.
        h.note_scroll(TabId(1), PageId(1), LeftAt::default());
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
        again.note_scroll(TabId(1), PageId(1), LeftAt::default());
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
