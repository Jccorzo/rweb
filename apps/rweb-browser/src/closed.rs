//! The tabs of a window that were closed last, to be had again ([`ClosedTabs`]).
//!
//! What is kept of one is what the user would miss ([`Kept`]), how large its texts were, whether it was
//! locked, what it was told to leave out, and where it was. All that ran in it went when it was closed (its
//! pages and their code, its web view, what it was allowed, an answer that was under way), so having it
//! again is a new tab that loads its page as going back to that does
//! ([`crate::tab::BrowserTab::reopen`]). A conversation is there as it was, and its service is asked
//! nothing for it.
//!
//! It is in memory only and goes with the window. Nothing reads it but what opens such a tab again
//! ([`crate::tabs::Tabs::to_reopen`]): nothing is loaded for a tab that stays closed, and nothing of a
//! locked one is handed on.

use std::collections::{BTreeSet, VecDeque};

use crate::ai::AiConversation;
use crate::history::History;
use crate::text_size::TextSize;
use crate::web::TabKey;

/// The most closed tabs a window keeps (the oldest go first).
pub const MAX_CLOSED: usize = 10;

/// What a tab had that the user would miss.
#[derive(Clone, Debug, PartialEq)]
pub enum Kept {
    /// Where it went, with the place in each page it was left at, without the pages
    /// ([`History::without_pages`]).
    History(History),
    /// The conversation it showed, in which no answer is under way.
    Conversation(Box<AiConversation>),
}

impl Kept {
    /// Whether there is nothing to come back to: it never went anywhere, or nothing was asked in it, in an
    /// earlier run of the browser neither.
    fn is_nothing(&self) -> bool {
        match self {
            Self::History(history) => history.current().is_none(),
            Self::Conversation(conversation) => conversation.began_with().is_none(),
        }
    }
}

/// What is kept of a closed tab. Whatever else of one is to be had again has its place here.
#[derive(Clone, Debug, PartialEq)]
pub struct ClosedTab {
    /// The key it had.
    pub tab: TabKey,
    /// What it had.
    pub kept: Kept,
    /// How large its texts were.
    pub text_size: TextSize,
    /// Whether it was locked.
    pub locked: bool,
    /// The squares it was told to leave out ([`crate::desks::TabMeta::muted_context`]).
    pub leaves_out: BTreeSet<TabKey>,
    /// The index of its desk, while that is there ([`ClosedTabs::desk_gone`]).
    pub desk: Option<usize>,
    /// Where it was in the bar of that desk.
    pub index: usize,
}

/// The closed tabs of a window, at most [`MAX_CLOSED`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClosedTabs {
    /// The newest last.
    tabs: VecDeque<ClosedTab>,
}

impl ClosedTabs {
    /// Keeps `tab`, which was closed just now. One that never went anywhere has nothing to come back
    /// to, nor has a conversation in which nothing was asked: they are not kept.
    pub fn keep(&mut self, tab: ClosedTab) {
        if tab.kept.is_nothing() {
            return;
        }
        if self.tabs.len() == MAX_CLOSED {
            self.tabs.pop_front();
        }
        self.tabs.push_back(tab);
    }

    /// The one that was closed last.
    pub fn last(&self) -> Option<&ClosedTab> {
        self.tabs.back()
    }

    /// Takes that one out: the one closed before it is the last then.
    pub fn take(&mut self) -> Option<ClosedTab> {
        self.tabs.pop_back()
    }

    /// The conversations that are kept.
    pub(crate) fn conversations(&mut self) -> impl Iterator<Item = &mut AiConversation> {
        self.tabs.iter_mut().filter_map(|tab| match &mut tab.kept {
            Kept::Conversation(conversation) => Some(&mut **conversation),
            Kept::History(_) => None,
        })
    }

    /// Desk `gone` is not there any more, and those after it are one further to the front. A tab of it
    /// has no desk to come back to, but comes back all the same.
    pub fn desk_gone(&mut self, gone: usize) {
        for tab in &mut self.tabs {
            tab.desk = tab.desk.filter(|desk| *desk != gone);
            tab.desk = tab.desk.map(|desk| desk - usize::from(desk > gone));
        }
    }

    /// How many there are.
    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    /// Whether there is none.
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::Address;

    fn closed(n: usize) -> ClosedTab {
        let mut history = History::new();
        history.push(Address::parse(&format!("https://a.test/{n}")).unwrap());
        ClosedTab {
            tab: n as TabKey,
            kept: Kept::History(history),
            text_size: TextSize::NORMAL.larger(),
            locked: n.is_multiple_of(2),
            leaves_out: BTreeSet::new(),
            desk: Some(n),
            index: n,
        }
    }

    #[test]
    fn the_last_ten_come_back_the_newest_first() {
        let mut tabs = ClosedTabs::default();
        assert!(tabs.is_empty() && tabs.last().is_none() && tabs.take().is_none());
        for n in 0..MAX_CLOSED + 1 {
            tabs.keep(closed(n));
        }
        assert_eq!(tabs.len(), 10);
        for n in (1..=MAX_CLOSED).rev() {
            assert_eq!(tabs.last(), Some(&closed(n)));
            assert_eq!(tabs.take(), Some(closed(n)));
        }
        assert!(tabs.is_empty(), "the first one went for the eleventh");
    }

    #[test]
    fn a_closed_tab_follows_its_desk_when_one_before_it_goes() {
        let mut tabs = ClosedTabs::default();
        for n in 3..6 {
            tabs.keep(closed(n));
        }
        tabs.desk_gone(4);
        let desks = |tabs: &ClosedTabs| tabs.tabs.iter().map(|t| t.desk).collect::<Vec<_>>();
        assert_eq!(desks(&tabs), [Some(3), None, Some(4)]);
        tabs.desk_gone(0);
        assert_eq!(desks(&tabs), [Some(2), None, Some(3)]);
        assert_eq!(tabs.len(), 3, "none is lost with its desk");
    }

    #[test]
    fn one_that_never_went_anywhere_is_not_kept() {
        let mut tabs = ClosedTabs::default();
        tabs.keep(closed(1));
        tabs.keep(ClosedTab {
            kept: Kept::History(History::new()),
            ..closed(2)
        });
        let service = crate::providers::ProviderRegistry::default();
        let service = service.get(crate::providers::ProviderId::Local);
        let unasked = AiConversation::new(service.and_then(|s| s.ai()).unwrap());
        let with = |conversation: &AiConversation| ClosedTab {
            kept: Kept::Conversation(Box::new(conversation.clone())),
            ..closed(2)
        };
        tabs.keep(with(&unasked));
        assert_eq!((tabs.len(), tabs.last()), (1, Some(&closed(1))));
        // One that has the question of an earlier run is what the user would miss.
        let left = with(&unasked.begun_with(Some("Who?".to_owned())));
        tabs.keep(left.clone());
        assert_eq!((tabs.len(), tabs.last()), (2, Some(&left)));
    }
}
