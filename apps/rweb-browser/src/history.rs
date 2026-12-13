//! A browser tab's history: the addresses it visited, across origins, with the scroll position
//! of each document page.
//!
//! The runtime keeps a history per runtime tab, which is per origin; a browser tab moves
//! between origins by closing its runtime tab and opening another, so the history the user
//! goes back and forward in is this one. Each entry remembers the page that showed it (the
//! runtime tab and page ids, while that page lives) and the document's scroll anchor when the
//! page was left, so going back to a document puts the reader where they were.

use rweb_flow::fenwick::ScrollAnchor;
use rweb_runtime::{PageId, TabId};

use crate::address::Address;

/// The most entries a tab's history keeps (the oldest go first).
pub const MAX_ENTRIES: usize = 100;

/// One visited address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Where.
    pub address: Address,
    /// The runtime tab and page that showed it, once it loaded.
    pub page: Option<(TabId, PageId)>,
    /// Where a document page was scrolled to, last seen.
    pub scroll: Option<ScrollAnchor>,
}

impl Entry {
    fn new(address: Address) -> Self {
        Self {
            address,
            page: None,
            scroll: None,
        }
    }
}

/// The entries and the current one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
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

    /// Adds `address` after the current entry, dropping the entries forward of it.
    pub fn push(&mut self, address: Address) {
        let keep = self.cursor.map_or(0, |c| c + 1);
        self.entries.truncate(keep);
        self.entries.push(Entry::new(address));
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
            Some(c) => self.entries[c] = Entry::new(address),
            None => self.push(address),
        }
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

    /// Records that the current entry is shown by `page` of runtime tab `tab`.
    pub fn shown_by(&mut self, tab: TabId, page: PageId) {
        if let Some(c) = self.cursor {
            let e = &mut self.entries[c];
            if e.page != Some((tab, page)) {
                e.page = Some((tab, page));
            }
        }
    }

    /// Records the scroll anchor of the document `page` of runtime tab `tab` shows, on the
    /// entry that page shows (if any still does).
    pub fn note_scroll(&mut self, tab: TabId, page: PageId, anchor: ScrollAnchor) {
        if let Some(e) = self
            .entries
            .iter_mut()
            .rev()
            .find(|e| e.page == Some((tab, page)))
        {
            e.scroll = Some(anchor);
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
        assert_eq!(h.current().unwrap().scroll, None);
        assert_eq!(h.go(-1).unwrap().scroll, Some(anchor));
        // An unknown page changes nothing.
        h.note_scroll(TabId(2), PageId(1), ScrollAnchor::default());
        assert_eq!(h.current().unwrap().scroll, Some(anchor));
    }
}
