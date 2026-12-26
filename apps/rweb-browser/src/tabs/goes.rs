//! What goes to the service of a conversation with the next question, said before the user asks it.
//!
//! It is counted once ([`Tabs::goes`]), from the questions and answers there are, the squares beside the
//! conversation as their chips say it ([`Tabs::chips`]) and the passage that waits, which is all that
//! [`Tabs::follow_up`] makes the request of. The words are made of that count and nothing else, so that they
//! cannot say less than what goes.

use std::collections::BTreeSet;

use super::typed::quoted;
use super::{Chip, ChipState, Tabs};
use crate::ai::{AskRefused, EXPLAIN, Passage, Piece, PromptSource};
use crate::providers::{AiService, ProviderId};
use crate::tab::{BrowserTab, shown_title};
use crate::web::TabKey;

/// How many of the pages are named that a service has from before, or that an answer can quote.
const MAX_NAMED: usize = 3;

/// What goes to a service with the next question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Goes {
    /// Everything that was asked and answered before goes again: it is not the first question.
    pub conversation: bool,
    /// The passage that waits does.
    pub passage: Option<Extent>,
    /// The text of how many squares it gets that it did not get before: of those beside the conversation
    /// that go with this question, and of those that went with one before that it is not known to have.
    pub squares: usize,
    /// What it has from before and gets again with the conversation, though none of it goes with a
    /// question now: the oldest first.
    pub had: Vec<Had>,
    /// It needs a key that is not there. The question waits for that, and nothing goes.
    pub lacks_key: bool,
}

/// How much of a passage there is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extent {
    /// All that the user selected.
    Whole,
    /// Its start ([`Passage::is_cut`]).
    Start,
}

/// Something a service was told of before, which the user may think it does not get any more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Had {
    /// The text of the page at this host and path. Its square is locked or left out now, is not beside the
    /// conversation, or shows another page.
    Page(String),
    /// What was said in the conversation with this first question. So it is with its square.
    Conversation(String),
    /// The same where another one that it has began with that question too: whose this one is.
    ConversationWith(ProviderId, String),
    /// A passage of the page at this host and path, or of what was said in a conversation, when the text of
    /// that is not among these. Its square is locked now. (While it is not the passage is no more than what
    /// the conversation shows, whatever goes of the square.)
    Passage(String),
}

impl Had {
    /// What it is, in the words of a line about it.
    fn says(&self) -> String {
        match self {
            Self::Page(at) => format!("the text of {}", shown_title(at)),
            Self::Conversation(question) => format!("the conversation {}", quoted(question)),
            Self::ConversationWith(service, question) => {
                format!(
                    "the conversation {} with {}",
                    quoted(question),
                    service.name()
                )
            }
            Self::Passage(of) => format!("a passage of {}", shown_title(of)),
        }
    }
}

impl Goes {
    /// What the user reads before they ask `service`: who gets what, and where that is.
    pub fn says(&self, service: &AiService) -> String {
        if self.lacks_key {
            return "Nothing is sent while the key is missing.".to_owned();
        }
        let mut all = vec!["your question".to_owned()];
        all.extend(self.conversation.then(|| "this conversation".to_owned()));
        all.extend(self.passage.map(|extent| match extent {
            Extent::Whole => "the passage you selected".to_owned(),
            Extent::Start => "the start of the passage you selected".to_owned(),
        }));
        match self.squares {
            0 => {}
            1 => all.push("the text of 1 square".to_owned()),
            n => all.push(format!("the text of {n} squares")),
        }
        let (name, way) = (service.id().name(), service.way());
        format!("Goes to {name}, {way}: {}.", listed(all))
    }

    /// The same in a few words, for a square with no room for all of it: who gets the question, and what goes
    /// with it that is of another square.
    pub fn says_in_short(&self, service: &AiService) -> Option<String> {
        if self.lacks_key {
            return None;
        }
        let passage = self.passage.map(|_| "the passage".to_owned());
        let squares = match self.squares {
            0 => None,
            1 => Some("1 square".to_owned()),
            n => Some(format!("{n} squares")),
        };
        let with: Vec<String> = passage.into_iter().chain(squares).collect();
        let name = service.id().name();
        Some(match with.is_empty() {
            true => format!("to {name}"),
            false => format!("to {name}, with {}", listed(with)),
        })
    }

    /// What `service` has from before, if there is something to say of that.
    pub fn says_had(&self, service: &AiService) -> Option<String> {
        if self.lacks_key || self.had.is_empty() {
            return None;
        }
        let it = if self.had.len() > 1 { "them" } else { "it" };
        let all = listed_first(self.had.iter().map(Had::says).collect());
        let name = service.id().name();
        Some(format!(
            "{name} has {all} from before, and gets {it} again."
        ))
    }
}

/// `all` as they stand in a sentence.
pub(super) fn listed(mut all: Vec<String>) -> String {
    let last = all.pop().unwrap_or_default();
    match all.is_empty() {
        true => last,
        false => format!("{} and {last}", all.join(", ")),
    }
}

/// The first of `all` as they stand in a sentence, [`MAX_NAMED`] at the most, and how many more there are.
pub(super) fn listed_first(mut all: Vec<String>) -> String {
    let more = all.len().saturating_sub(MAX_NAMED);
    all.truncate(MAX_NAMED);
    all.extend((more > 0).then(|| format!("{more} more")));
    listed(all)
}

impl Tabs {
    /// What goes to the service of the conversation in tab `reader` with its next question, when `chips`
    /// are the squares beside it ([`Tabs::chips`]). `lacks_key`: it cannot be asked for want of a key
    /// ([`AiService::lacks`]). When it takes no question now nothing goes, and it is said why: the user has
    /// to start another ([`Tabs::start_another`]), or, for a square that was locked or taken out since, take
    /// that back.
    pub fn goes(
        &self,
        reader: TabKey,
        chips: &[Chip],
        lacks_key: bool,
    ) -> Result<Goes, AskRefused> {
        // What of the squares beside it does not go keeps no question back.
        let conversation = self.takes(reader)?;
        let go = chips.iter().filter(|chip| chip.state == ChipState::Goes);
        let now: BTreeSet<Piece> = go.map(|chip| self.shows(chip.tab)).collect();
        let waiting = conversation.waiting().flat_map(|prompt| &prompt.sources);
        let waiting = waiting.filter_map(|source| source.of.as_ref());
        let squares: BTreeSet<&Piece> = now.iter().chain(waiting).collect();

        let of_all = conversation.had().flat_map(|prompt| &prompt.sources);
        let of_all: Vec<&PromptSource> = of_all.collect();
        // Whose a conversation is, where its first question does not tell it from another one.
        let whose = |source: &PromptSource| {
            let mut others = of_all.iter();
            let alike =
                |other: &&PromptSource| other.title == source.title && other.of != source.of;
            let tab = others.any(alike).then_some(source.of.as_ref()?.square())?;
            Some(self.tab(tab)?.conversation()?.provider())
        };
        let mut had = Vec::new();
        for prompt in conversation.had() {
            let is_away = |source: &&PromptSource| !source.of.iter().all(|of| squares.contains(of));
            let name = |source: &PromptSource| match (source.url.is_empty(), whose(source)) {
                (true, Some(service)) => Had::ConversationWith(service, source.title.clone()),
                (true, None) => Had::Conversation(source.title.clone()),
                (false, _) => Had::Page(source.title.clone()),
            };
            had.extend(prompt.sources.iter().filter(is_away).map(name));
            let is_locked = |square: &TabKey| self.desks.is_locked(*square);
            let passage = prompt.passage.iter();
            let passage = passage.filter(|passage| passage.squares.iter().any(is_locked));
            had.extend(passage.map(|passage| Had::Passage(passage.title.clone())));
        }
        let mut all = Vec::new();
        for one in &had {
            let is_part = match one {
                Had::Passage(of) => had.iter().any(|whole| match whole {
                    Had::Page(is) | Had::Conversation(is) | Had::ConversationWith(_, is) => {
                        is == of
                    }
                    Had::Passage(_) => false,
                }),
                _ => false,
            };
            if !is_part && !all.contains(one) {
                all.push(one.clone());
            }
        }
        let passage = self.passage_that_waits(reader);
        let passage = passage.filter(|(_, state)| *state == ChipState::Goes);
        Ok(Goes {
            conversation: !conversation.turns().is_empty(),
            passage: passage.map(|(passage, _)| extent(passage)),
            squares: squares.len(),
            had: all,
            lacks_key,
        })
    }

    /// What the field for the next question of the conversation in tab `reader` says while it is empty:
    /// what Enter asks then, or whom and about how much.
    pub fn hint(&self, reader: TabKey, chips: &[Chip]) -> String {
        let passage = self.passage_that_waits(reader);
        if passage.is_some_and(|(_, state)| state == ChipState::Goes) {
            return EXPLAIN.to_owned();
        }
        let conversation = self.tab(reader).and_then(BrowserTab::conversation);
        let name = conversation.map_or("", |conversation| conversation.provider().name());
        let go = chips.iter().filter(|chip| chip.state == ChipState::Goes);
        match go.count() {
            0 => format!("Ask {name}"),
            1 => format!("Ask {name} about 1 square"),
            n => format!("Ask {name} about {n} squares"),
        }
    }
}

fn extent(passage: &Passage) -> Extent {
    match passage.is_cut() {
        true => Extent::Start,
        false => Extent::Whole,
    }
}
