//! What a text is of that goes to a service ([`Piece`]), and what the user picked for a conversation.
//!
//! What a conversation is asked goes over the internet unless its service is on this computer
//! ([`AiService::stays_here`]). Over the internet it is told nothing of a square that the user did not pick
//! for it ([`AiConversation::pick`]). They pick what they see: the page a square shows then, at its address,
//! and not whatever that square shows later. What another conversation was told of is in what that one says,
//! so with that goes only what was picked here as well.
//!
//! A pick is of one conversation and goes with it. It holds until the user takes it back, whether the square
//! is on screen or not, and is there again when the square goes back to that page. What was told already
//! stays told: that is in the turns.

use std::collections::BTreeSet;
use std::fmt;

use super::{AiConversation, AiPrompt, AiTurn, PromptSource};

/// What a text is of. It stays with the text wherever that goes: into a question, and with the conversation
/// that has the question into one of another conversation ([`PromptSource::told`]).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Piece {
    /// The id of the tab it was taken of.
    square: u64,
    what: What,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum What {
    /// The page at this address, which has its query: another query is another page.
    Page(String),
    /// The conversation. A tab has no more than one in its life.
    Conversation,
    /// This passage of that. The user selected it, and it is no more than what it says.
    Passage(Box<What>, String),
    /// A passage that the user selected there and looked for, as a page has it that shows the results of
    /// that. It is not to be picked apart from the page: who picks that sees what the results are for.
    LookedFor,
    /// What a conversation was told of it in an earlier run of the browser. Of that there is no more than the
    /// question the user typed then, and nobody knows any more what page it was: who picks the conversation
    /// sees all there is.
    Before,
}

impl fmt::Debug for Piece {
    /// Without the query of an address, which can hold what signs the user in.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut f = f.debug_struct("Piece");
        f.field("square", &self.square);
        match &self.what {
            What::Page(url) => f.field("page", &url.split(['?', '#']).next().unwrap_or("")),
            What::Conversation => f.field("is", &"conversation"),
            What::Passage(_, text) => f.field("passage", text),
            What::LookedFor => f.field("is", &"what was looked for"),
            What::Before => f.field("is", &"what was told before"),
        };
        f.finish()
    }
}

impl Piece {
    /// The page at `url` in the square of tab `square`; `url` is empty for one without an address.
    pub fn page(square: u64, url: impl Into<String>) -> Self {
        let what = What::Page(url.into());
        Self { square, what }
    }

    /// The conversation in the square of tab `square`.
    pub fn conversation(square: u64) -> Self {
        let what = What::Conversation;
        Self { square, what }
    }

    /// What the user selected in the square of tab `square` and looked for.
    pub(crate) fn looked_for(square: u64) -> Self {
        let what = What::LookedFor;
        Self { square, what }
    }

    /// What a conversation was told of the square of tab `square` in an earlier run of the browser.
    pub(super) fn before(square: u64) -> Self {
        let what = What::Before;
        Self { square, what }
    }

    /// Whether the user picks it with the page or the conversation that has it.
    pub(crate) fn goes_with_its_page(&self) -> bool {
        let what = match &self.what {
            What::Passage(of, _) => of,
            what => what,
        };
        matches!(what, What::LookedFor | What::Before)
    }

    /// The passage `text` of it.
    pub(crate) fn passage(&self, text: &str) -> Self {
        let of = match &self.what {
            What::Passage(of, _) => of.clone(),
            what => Box::new(what.clone()),
        };
        Self {
            square: self.square,
            what: What::Passage(of, text.to_owned()),
        }
    }

    /// What it is a passage of, if it is one.
    fn whole(&self) -> Option<Self> {
        let What::Passage(of, _) = &self.what else {
            return None;
        };
        Some(Self {
            square: self.square,
            what: (**of).clone(),
        })
    }

    fn came_back(mut self, was: u64, now: u64) -> Self {
        if self.square == was {
            self.square = now;
        }
        self
    }

    /// The id of the tab it was taken of.
    pub fn square(&self) -> u64 {
        self.square
    }

    /// What tells it, or what it is a passage of, from another thing the user sees: a page at its whole
    /// address, in however many squares that shows, or the square of a conversation.
    pub(crate) fn thing(&self) -> Result<&str, u64> {
        let url = self.page_url().filter(|url| !url.is_empty());
        url.ok_or(self.square)
    }

    /// The whole address of the page it is, or is a passage of. Nothing for what is of a conversation.
    pub(crate) fn page_url(&self) -> Option<&str> {
        let what = match &self.what {
            What::Passage(of, _) => of,
            what => what,
        };
        match what {
            What::Page(url) => Some(url),
            What::Conversation | What::Passage(..) | What::LookedFor | What::Before => None,
        }
    }
}

impl AiConversation {
    /// Whether a square goes with a question before the user said anything of it.
    pub fn takes_unasked(&self) -> bool {
        self.service.stays_here()
    }

    /// The user has `piece` go with the questions here. That is for this conversation alone.
    pub(crate) fn pick(&mut self, piece: Piece) {
        self.picked.insert(piece);
    }

    /// The user has nothing of square `square` go with them any more, whatever page of it they picked.
    pub(crate) fn unpick(&mut self, square: u64) {
        self.picked.retain(|piece| piece.square != square);
    }

    /// The tab `was`, which was closed, is had again as `now`: what is said here of the one is of the other.
    /// So what the user picked of it, and what went of it, is that of the square they see.
    pub(crate) fn came_back(&mut self, was: u64, now: u64) {
        for turn in &mut self.turns {
            if let AiTurn::Question(prompt) = turn {
                let sources = prompt.passage.iter_mut().chain(&mut prompt.sources);
                sources.for_each(|source| source.came_back(was, now));
            }
        }
        if let Some(passage) = &mut self.passage {
            passage.came_back(was, now);
        }
        self.picked = came_back(std::mem::take(&mut self.picked), was, now);
        self.told_before = came_back(std::mem::take(&mut self.told_before), was, now);
    }

    /// Whether a text that is of `pieces` may go with a question, as far as that is for the user to pick:
    /// all of them were, with the whole that a passage is of or by itself, or need not be. `own` is the tab
    /// this conversation is in: what another one was told of it, its service said or heard, and so it did
    /// the passages asked about here.
    pub(crate) fn may_be_told<'a>(
        &self,
        own: u64,
        pieces: impl IntoIterator<Item = &'a Piece>,
    ) -> bool {
        let is_its_own = |piece: &Piece| match piece.what {
            What::Conversation => piece.square == own,
            What::Passage(..) => self.passages().any(|p| p.told.contains(piece)),
            What::Page(_) => false,
            What::LookedFor | What::Before => true,
        };
        let is_picked = |piece: &Piece| self.picked.contains(piece) || is_its_own(piece);
        let mut pieces = pieces.into_iter();
        self.takes_unasked()
            || pieces.all(|piece| {
                is_picked(piece) || piece.whole().is_some_and(|whole| is_picked(&whole))
            })
    }

    /// Whether what goes whole with `prompt` may, and with the questions that go to the service with it
    /// because it is not known to have them. Of each text it is said what that is of, the user picked it as
    /// far as that is needed ([`AiConversation::may_be_told`]), and it has nothing of a square that they
    /// have this conversation leave out, which `left_out` says of a tab's id.
    ///
    /// A passage is no such text. The user selected it to be asked about, which picks it by itself: what
    /// they say of its square is of the rest of that. Only a lock keeps it back, as it does everything
    /// ([`AiConversation::ask`]).
    pub(crate) fn may_be_asked(
        &self,
        own: u64,
        prompt: Option<&AiPrompt>,
        left_out: &dyn Fn(u64) -> bool,
    ) -> bool {
        let questions = self.waiting().chain(prompt);
        let mut sources = questions.flat_map(|prompt| &prompt.sources);
        sources.all(|source| {
            let is_left_out = source.squares.iter().copied().any(left_out);
            !is_left_out && source.is_known() && self.may_be_told(own, &source.told)
        })
    }

    fn passages(&self) -> impl Iterator<Item = &PromptSource> {
        self.questions()
            .filter_map(|prompt| prompt.passage.as_ref())
    }

    /// What the texts are of that went with its questions, in this run of the browser and in earlier ones.
    pub(crate) fn told(&self) -> impl Iterator<Item = &Piece> {
        let questions = self.turns.iter().filter_map(AiTurn::question);
        questions
            .flat_map(AiPrompt::told)
            .flat_map(|source| &source.told)
            .chain(&self.told_before)
    }
}

fn came_back(pieces: BTreeSet<Piece>, was: u64, now: u64) -> BTreeSet<Piece> {
    let pieces = pieces.into_iter();
    pieces.map(|piece| piece.came_back(was, now)).collect()
}

impl PromptSource {
    /// See [`AiConversation::came_back`].
    pub(super) fn came_back(&mut self, was: u64, now: u64) {
        if self.squares.remove(&was) {
            self.squares.insert(now);
        }
        self.told = came_back(std::mem::take(&mut self.told), was, now);
        self.of = self.of.take().map(|of| of.came_back(was, now));
    }

    /// Whether it says of each square it has text of what that is of.
    fn is_known(&self) -> bool {
        let of: BTreeSet<u64> = self.told.iter().map(Piece::square).collect();
        self.squares.is_subset(&of)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_text_is_of_is_shown_without_what_its_address_asks_for() {
        let page = Piece::page(1, "https://shop.test/orders?token=T0KEN#two");
        let shown = format!("{page:?}");
        assert!(shown.contains("https://shop.test/orders"), "{shown}");
        assert!(
            !shown.contains("T0KEN") && !shown.contains("two"),
            "{shown}"
        );
        // It is part of what it is, all the same.
        assert_ne!(page, Piece::page(1, "https://shop.test/orders"));
        assert_ne!(
            page,
            Piece::page(2, "https://shop.test/orders?token=T0KEN#two")
        );
    }
}
