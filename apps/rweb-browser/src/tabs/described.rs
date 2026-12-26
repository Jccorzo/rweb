//! What is worth keeping of the tabs when the window goes ([`Holds`]), beside what the desks say of them
//! ([`crate::desks::Described`]).

use rweb_flow::fenwick::ScrollAnchor;

use crate::history::History;
use crate::providers::ProviderId;

/// What is in a tab, as far as that is kept.
#[derive(Clone, Debug, PartialEq)]
pub enum Holds {
    /// Nothing: the tab was nowhere yet.
    Nothing,
    /// It went somewhere.
    Page {
        /// Where, with the place each page was left at.
        history: History,
        /// Where the page that shows is scrolled to now, and the index of its entry in `history`, which has
        /// the place it was left at before.
        now: Option<(usize, ScrollAnchor)>,
        /// What the page calls itself, where the tab is called that ([`crate::tab::BrowserTab::title`]).
        title: Option<String>,
    },
    /// A conversation with an AI service.
    Conversation {
        /// The service.
        service: ProviderId,
        /// Its first question, in the user's words. Nothing of what went with it, of the answers or of the
        /// questions after it is kept.
        question: Option<String>,
    },
}
