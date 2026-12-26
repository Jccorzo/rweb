//! A passage the user selected to ask about ([`Passage`]).
//!
//! It waits in the conversation it is to be asked in, with the next question ([`AiConversation::passage`]):
//! the conversation has one or none, and nothing else says so. It goes to the service when the user asks,
//! with that one question, and until then it is where they can take it out again.
//! [`Tabs`](crate::tabs::Tabs) knows whether it may go then.

use super::{AiConversation, AiPrompt, PromptSource, seen};

/// What a service is asked about a passage when the user types nothing.
pub const EXPLAIN: &str = "Explain this passage";

/// A passage of what a square showed, as it was when the user selected it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Passage {
    of: PromptSource,
    is_cut: bool,
}

impl Passage {
    /// The text of `of`. `is_cut`: it is the start of what the user selected, and says so itself.
    pub(crate) fn new(of: PromptSource, is_cut: bool) -> Self {
        Self { of, is_cut }
    }

    /// Its text.
    pub fn text(&self) -> &str {
        &self.of.text
    }

    /// Where it is from, as a service is told it: the host and the path of a page, or the first question of
    /// a conversation.
    pub fn from(&self) -> &str {
        &self.of.title
    }

    /// The host it is from, when that is a page.
    pub fn host(&self) -> Option<&str> {
        let is_of_page = !self.of.url.is_empty();
        is_of_page.then(|| self.from().split('/').next().unwrap_or(""))
    }

    /// Whether it is only the start of what the user selected.
    pub fn is_cut(&self) -> bool {
        self.is_cut
    }

    /// The ids of the tabs whose text can be in it.
    pub(crate) fn squares(&self) -> impl Iterator<Item = u64> + '_ {
        self.of.squares.iter().copied()
    }

    /// See [`AiConversation::came_back`].
    pub(super) fn came_back(&mut self, was: u64, now: u64) {
        self.of.came_back(was, now);
    }

    /// The question about it: `words`, or, when there are none that anybody sees, [`EXPLAIN`].
    pub fn asked(self, words: &str) -> AiPrompt {
        let has_words = !seen(words).trim().is_empty();
        AiPrompt::new(if has_words { words } else { EXPLAIN }).about(self.of)
    }
}

impl AiConversation {
    /// The passage that goes with the next question, when the user put one there.
    pub fn passage(&self) -> Option<&Passage> {
        self.passage.as_ref()
    }

    /// Has `passage` wait for the next question in the place of the one that does, or none: that one.
    pub(crate) fn have_wait(&mut self, passage: Option<Passage>) -> Option<Passage> {
        std::mem::replace(&mut self.passage, passage)
    }
}
