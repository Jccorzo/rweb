//! What goes to a service that is asked to compare the answers on screen, said before the user has it do
//! that.
//!
//! It is counted once ([`Tabs::to_compare`]), and the words are made of that count ([`ToCompare::says`]).
//! The service is asked for just what the user read ([`Tabs::ask_to_compare`]): when it would get anything
//! else by then, nobody is asked.
//!
//! # What an answer can quote
//!
//! An answer can say anything that its service was told. A service on this computer is told of the pages on
//! screen without the user picking them, and over the internet nothing goes of a page they did not pick
//! ([`AiConversation::takes_unasked`]). So where the answers go there to be compared, the user reads of which
//! pages and conversations there can be something in them that was not picked for that. By asking the service
//! all the same they pick it.
//!
//! - What counts is what went with the question that is answered: as a whole, as a passage, which counts as
//!   what it is of, and through another conversation that was told of it. What a conversation was told of
//!   later is not in that answer, and does not go.
//! - What is picked for one of the conversations that are compared is picked, if that one is over the internet
//!   itself. So is a passage it was asked about, and what was said in it.

use std::collections::BTreeSet;

use super::Tabs;
use super::goes::{listed, listed_first};
use super::typed::quoted;
use crate::address::host_and_path;
use crate::ai::{AiConversation, Ask, Piece, PromptSource};
use crate::providers::{AiService, SecretLookup};
use crate::synthesis::{self, AiSquare, Answerer, Consensus};
use crate::tab::{BrowserTab, shown_title};
use crate::web::TabKey;

/// What goes to a service that is asked to compare the answers on screen, beside the question they are to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToCompare {
    /// The tabs of the conversations whose answers it gets: two at the least.
    pub answers: Vec<TabKey>,
    /// Whether it gets a passage: the one the question is about.
    pub passage: bool,
    /// What the answers can quote that the user did not pick to go over the internet, when it does now: for
    /// each answer that can quote something of that, in their order.
    pub quotes: Vec<Quotes>,
}

/// What an answer can quote that nobody picked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Quotes {
    /// Whose answer it is.
    pub by: Answerer,
    /// What it can quote: something at the least, and each thing once.
    pub of: Vec<Quotable>,
}

/// Something a service was told of, by what the user calls it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Quotable {
    /// The page at this host and path, or a passage of it.
    Page(String),
    /// What was said in the conversation with this first question. One that another one was told of can be
    /// closed by now, and then nobody knows its question.
    Conversation(Option<String>),
}

impl Quotable {
    /// What it is called in a line of the browser's.
    fn says(&self) -> String {
        match self {
            Self::Page(at) => shown_title(at),
            Self::Conversation(Some(question)) => format!("the conversation {}", quoted(question)),
            Self::Conversation(None) => "a conversation that is closed".to_owned(),
        }
    }
}

impl ToCompare {
    /// What the user reads before they have `service` compare the answers: what it gets, where that is, and
    /// what they can quote.
    pub fn says(&self, service: &AiService) -> String {
        let question = match self.passage {
            true => "the question, the passage it is about",
            false => "the question",
        };
        let (answers, way) = (self.answers.len(), service.way());
        let gets = format!("It gets {question} and the {answers} answers, {way}.");
        let by = self.quotes.iter().map(|quotes| quotes.by.to_string());
        let the_answers = match self.quotes.len() {
            0 => return gets,
            1 => "The answer",
            _ => "The answers",
        };
        let mut of: Vec<String> = Vec::new();
        for one in self.quotes.iter().flat_map(|quotes| &quotes.of) {
            let says = one.says();
            if !of.contains(&says) {
                of.push(says);
            }
        }
        let (by, of) = (listed(by.collect()), listed_first(of));
        format!("{gets} {the_answers} of {by} can quote {of}.")
    }
}

impl Tabs {
    /// The conversations on screen, to compare their answers ([`Consensus`]). One that is off limits is
    /// compared with none.
    pub fn ai_squares(&self) -> Vec<AiSquare<'_>> {
        let on_screen = self.desks.on_screen().into_iter();
        let squares = on_screen.filter_map(|tab| {
            let locked = |square| self.desks.is_locked(square);
            Some(AiSquare::new(tab, self.conversation(tab)?, locked))
        });
        squares.collect()
    }

    fn conversation(&self, tab: TabKey) -> Option<&AiConversation> {
        self.tab(tab).and_then(BrowserTab::conversation)
    }

    /// Whether there are answers on screen to compare: two at the least of the conversations that were asked
    /// the same have one.
    pub fn can_compare(&self) -> bool {
        !synthesis::compared(&self.ai_squares()).is_empty()
    }

    /// What `service` gets when it is asked to compare the answers on screen: `None` while there are none to
    /// compare.
    pub fn to_compare(&self, service: &AiService) -> Option<ToCompare> {
        let compared = synthesis::compared(&self.ai_squares()).into_iter();
        let compared = compared.filter_map(|(by, tab)| Some((by, tab, self.conversation(tab)?)));
        let compared: Vec<_> = compared.collect();
        let (_, _, first) = compared.first()?;
        let is_picked = |piece: &Piece| {
            compared.iter().any(|(_, tab, conversation)| {
                !conversation.takes_unasked() && conversation.may_be_told(*tab, [piece])
            })
        };
        let quotes = compared.iter().filter_map(|(by, _, conversation)| {
            let mut of = Vec::new();
            for source in conversation.told_for_query() {
                let told = source.told.iter();
                // Of results the page says what they are for.
                let told = told.filter(|piece| !is_picked(piece) && !piece.goes_with_its_page());
                for one in told.map(|piece| self.quotable(source, piece)) {
                    if !of.contains(&one) {
                        of.push(one);
                    }
                }
            }
            (!of.is_empty()).then_some(Quotes { by: *by, of })
        });
        Some(ToCompare {
            answers: compared.iter().map(|(_, tab, _)| *tab).collect(),
            passage: first.first()?.passage.is_some(),
            quotes: match service.stays_here() {
                true => Vec::new(),
                false => quotes.collect(),
            },
        })
    }

    /// What `piece` is called, which a service was told of with `source`.
    fn quotable(&self, source: &PromptSource, piece: &Piece) -> Quotable {
        if let Some(url) = piece.page_url() {
            return Quotable::Page(host_and_path(url).to_owned());
        }
        // It is a conversation: the one that `source` is, or one that this was told of.
        let is_source = source.of.as_ref() == Some(piece);
        let question = || self.conversation(piece.square())?.query();
        let question = is_source.then_some(&*source.title).or_else(question);
        Quotable::Conversation(question.map(str::to_owned))
    }

    /// Asks `service` to compare the answers on screen: what the window has to send ([`Consensus::ask`]).
    /// `told` is what the user read that it gets ([`Tabs::to_compare`]). When that is something else by now,
    /// for another answer came, a square was locked, or a page is not picked any more, nobody is asked.
    ///
    /// The user has just these answers go to it, so it does not matter that one of the conversations leaves
    /// out another of them. What does is a square that any of them was told of and that is locked, or left
    /// out by any of them, for an answer can say what it held: then the service is not asked, and the
    /// browser's own comparison says so. One of which they were told no more than a passage is not left out
    /// with that: the user selected it for them.
    pub fn ask_to_compare(
        &self,
        consensus: &mut Consensus,
        service: AiService,
        told: &ToCompare,
        secrets: &dyn SecretLookup,
    ) -> Option<Ask> {
        let squares = self.ai_squares();
        consensus.look(&squares);
        if self.to_compare(&service).as_ref() != Some(told) {
            return None;
        }
        let conversations = told
            .answers
            .iter()
            .filter_map(|tab| self.conversation(*tab));
        let whole = conversations.flat_map(AiConversation::squares_told_whole);
        let whole: BTreeSet<TabKey> = whole.collect();
        let left_out = |square| {
            let mut compared = told.answers.iter();
            whole.contains(&square) && compared.any(|tab| self.desks.leaves_out(*tab, square))
        };
        let kept = |square| {
            self.desks.is_locked(square) || (!told.answers.contains(&square) && left_out(square))
        };
        consensus.ask(&squares, service, secrets, &kept)
    }
}
