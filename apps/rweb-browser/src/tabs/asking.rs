//! What the user asks from the window: queries for searches and AI services, questions in a
//! conversation, a passage of a page, a link; and the squares that open for what comes of it.
//!
//! Nothing here sends anything. What opens has an address or a service, for the window to load or to
//! ask. Only [`Tabs::ask`], [`Tabs::follow_up`], [`Tabs::retry`] and [`Tabs::ask_to_compare`] give an
//! [`Ask`], which the window sends, and each of them is something the user does.
//!
//! # What no service is told
//!
//! - A square is off limits while the user has it locked, and a conversation also while one it was told
//!   of is ([`Tabs::is_off_limits`]). Nothing new of it goes to a service or to a search, and nothing of it
//!   is read to find that out: whatever would tell of a square asks this first. The results of a search for
//!   a passage have its words in their address and in their text, so they are off limits while the square of
//!   the passage is locked, as is what of the same site leads on from them.
//! - A square the user has a conversation leave out counts like a locked one for whatever else is sent to
//!   that conversation's service, but for a passage of it, and so does another conversation that was told of
//!   it.
//! - A service that is reached over the internet gets nothing of a square that the user did not pick for
//!   that conversation ([`AiConversation::takes_unasked`]). They pick the page that is in it then. To a
//!   service on this computer a square goes unless they leave it out.
//! - A passage the user selected is one they picked, by itself and for one question. It waits for that where
//!   they see it ([`Tabs::have_wait`]). Whether its square goes has nothing to do with it, for a service on
//!   this computer as for one over the internet: only a lock keeps it back.
//! - Whether a square goes with a question is one answer ([`ChipState`]), which [`Tabs::chips`] says before
//!   and by which [`Tabs::follow_up`] reads. What is sent is looked at once more as it is
//!   ([`Tabs::ask`]).
//! - A service that is told of a square gets its address without the query, its text, and as its title
//!   the host and the path, or the first question of a conversation: never what a page calls itself.
//! - One that compares answers gets what these say, and with that what the pages said that they were told
//!   of. Where it is over the internet the user reads which of these they did not pick
//!   ([`Tabs::to_compare`]), and it is asked for what they read and nothing else.
//!
//! The lock keeps a square from everybody else. In a conversation that is locked itself the user goes
//! on asking: its own service said and heard all that is in it, and gets their question, with the other
//! squares on screen as ever. No other service gets anything of it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use super::typed::quoted;
use super::{Moved, Tabs};
use crate::address::{Address, host_and_path};
use crate::ahead::{Ahead, MayGo, NotAhead};
use crate::ai::{
    Act, AiConversation, AiEvent, AiPrompt, Ask, AskRefused, Passage, Piece, Standing, seen,
};
use crate::bsp::MAX_STAGE_TILES;
use crate::desks::{Desk, Desks, StageEffect, StageMove, StageRefused};
use crate::history::{Engine, OfSearch};
use crate::providers::{
    AiService, LaunchRefused, LaunchTarget, MAX_LAUNCH_PROVIDERS, MAX_SEARCH_QUERY_BYTES,
    ProviderClass, ProviderId, ProviderLaunch, ProviderRegistry, SecretLookup,
};
use crate::synthesis::{
    self, Answerer, ContextRefused, MAX_SEARCHED_CHARS, ScreenSquareSource, Selected,
    collect_screen_context, select_passage,
};
use crate::tab::{BrowserTab, Nav, PageView, Revision};
use crate::web::TabKey;

// There is a square for each service of a query, and a search takes every selection that is looked for.
const _: () = assert!(MAX_LAUNCH_PROVIDERS <= MAX_STAGE_TILES);
const _: () = assert!(MAX_SEARCHED_CHARS * char::MAX_LEN_UTF8 <= MAX_SEARCH_QUERY_BYTES);

/// Where what the user asked for opens. What is for several services takes the stage in every case, and
/// the squares that were there go to the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Beside the active square, or in the active tab while that is blank.
    Beside,
    /// In this square, whose own field it was typed in. Only a page gives way there: a conversation
    /// stays, for the user was told something in it, and one with a service begins only in a blank tab.
    /// What has no place there opens beside it.
    Here(TabKey),
    /// On the first desk that has nothing but an empty tab, where the user types no address either, or on a
    /// new one.
    FreshDesk,
}

/// What a query, an address or a conversation opened.
#[derive(Clone, Debug, PartialEq)]
pub struct Launched {
    /// What the window has to carry out, of all the moves it took.
    pub moved: Moved,
    /// The tabs it opens in, and what each is to load ([`BrowserTab::open`]) or to ask
    /// ([`Tabs::ask`]): the conversation is there and empty.
    pub opens: Vec<(TabKey, LaunchTarget)>,
}

/// Why nothing was opened. Nothing changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotLaunched {
    /// One of the services cannot be asked.
    Service(LaunchRefused),
    /// The stage has no place for it.
    Stage(StageRefused),
    /// It is about a square that is off limits ([`Tabs::is_off_limits`]).
    Locked,
    /// What is selected cannot be looked for.
    Passage(ContextRefused),
    /// The tab does not show, or not any more, what it was asked about: a conversation, or the results
    /// of a search.
    NotThere,
}

impl fmt::Display for NotLaunched {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Service(why) => why.fmt(f),
            Self::Stage(why) => why.fmt(f),
            Self::Locked => f.write_str(
                "this square is locked, or was told of one that is: nothing new of it goes elsewhere",
            ),
            Self::Passage(why) => why.fmt(f),
            Self::NotThere => f.write_str("the tab shows something else now"),
        }
    }
}

impl std::error::Error for NotLaunched {}

impl From<LaunchRefused> for NotLaunched {
    fn from(why: LaunchRefused) -> Self {
        Self::Service(why)
    }
}

impl From<StageRefused> for NotLaunched {
    fn from(why: StageRefused) -> Self {
        Self::Stage(why)
    }
}

impl From<ContextRefused> for NotLaunched {
    fn from(why: ContextRefused) -> Self {
        match why {
            ContextRefused::SquareLocked => Self::Locked,
            why => Self::Passage(why),
        }
    }
}

/// What a search is asked for when the page of a tab is loaded ([`Tabs::asks_a_search`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsksASearch {
    /// Its results.
    ForResults,
    /// A page on its site that its results led on to.
    ForWhatItLedTo,
}

/// Where a link opens.
#[derive(Debug)]
pub enum Followed {
    /// In the square that shows it: the navigation to run there.
    Here(Nav),
    /// In another square: what the window has to carry out, the last of it that this one loads the link
    /// ([`StageEffect::Navigate`]).
    Moved(Moved),
}

/// What of a square beside a conversation goes with its next question. Of several reasons why nothing does
/// it is the first here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChipState {
    /// Its text does.
    Goes,
    /// Nothing: the user did not pick the page it shows, and the question goes over the internet.
    Unpicked,
    /// Nothing: it is a conversation that was told of a page the user did not pick here, and what it says
    /// can say what that page did. It can go once they picked that page too.
    HoldsUnpicked,
    /// Nothing: the user has the conversation leave it out.
    Muted,
    /// Nothing: it is a conversation that was told of a square the user has this one leave out. It goes
    /// with a question again once that square does, and nothing else brings it back.
    HoldsMuted,
    /// Nothing: it is off limits ([`Tabs::is_off_limits`]).
    Locked,
    /// Nothing: what it shows has no text the browser reads.
    NoText,
}

/// The most letters of the last part of a path that tell a page from another in a chip, where a wide one counts
/// as two: a site chooses them, and what they take of the chip the host does not get ([`is_short`]).
const MAX_APART: usize = 8;

/// So many letters at the beginning of a title, and at the end of a host, are in sight in a chip however little
/// room it has. What is alike in these can look alike there. No sign is in sight that would be the last of a
/// title that is cut, and nothing of the title where the browser says something in the chip
/// ([`Chip::says_more`]).
const TITLE_SEEN: usize = 2;
const HOST_SEEN: usize = 10;

/// A square beside a conversation, as the conversation's footer names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chip {
    /// Its tab.
    pub tab: TabKey,
    /// What it shows: what the user picks when they press this.
    pub of: Piece,
    /// Whose conversation it shows, with a number where the same service was asked the same in another
    /// square too: the titles of those are one.
    pub service: Option<Answerer>,
    /// The title of what it shows ([`BrowserTab::title`]), for the user alone, and of a page without one the
    /// end of its path: empty where its host is all there is to say. While another page is on its way it
    /// names the one that is there. Of a conversation that began with a passage it has the start of that too:
    /// the browser's own question about one is always the same.
    pub title: String,
    /// What tells a page from another one beside it that would look the same here: the last part of its path,
    /// behind a slash, or else a number behind a dot.
    pub apart: Option<String>,
    /// The host of the page it shows, whatever that calls itself.
    pub host: Option<String>,
    /// What of it goes with a question.
    pub state: ChipState,
    /// Whether the service has the text of what it shows from before.
    pub had: Has,
}

/// Whether a service has a text already.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Has {
    /// It was not sent there, or did not arrive.
    Not,
    /// It went there with a question that was stopped before a word came of it, that failed, or that is under
    /// way. Nobody knows whether it arrived.
    Maybe,
    /// It has, and gets it again with every question.
    Yes,
}

impl Chip {
    /// Whether the browser says something in it beside what the page is called.
    fn says_more(&self) -> bool {
        match self.state {
            ChipState::Goes => false,
            ChipState::Unpicked | ChipState::Muted => self.had != Has::Not,
            _ => true,
        }
    }
}

/// Whether the `end` of a path has the room in a chip that is kept for it ([`MAX_APART`]). How wide a letter of
/// another alphabet is nobody knows here.
fn is_short(end: &str) -> bool {
    let is_narrow =
        |c| matches!(c, 'a'..='l' | 'n'..='v' | 'x'..='z' | '0'..='9' | '-' | '_' | '.');
    let wide = end.chars().map(|c| if is_narrow(c) { 1 } else { 2 });
    end.is_ascii() && wide.sum::<usize>() <= MAX_APART
}

impl Tabs {
    // --- What no service is told ---------------------------------------------------------------

    /// Whether nothing new of what tab `tab` shows goes elsewhere: the user locked it, or it shows a
    /// conversation that was told of a square they locked, or the results of a search for a passage of one,
    /// on whatever desk that is, and also when it was closed since. Every way from a square to a service or a
    /// search asks this, before anything of the square is read.
    pub fn is_off_limits(&self, tab: TabKey) -> bool {
        let mut held = self.held_by(tab).into_iter();
        held.any(|square| self.desks.is_locked(square))
    }

    /// Whether tab `tab` is off limits whatever its own lock is: another square is locked whose text can be in
    /// what it shows. To lock or to unlock `tab` itself changes nothing of that.
    pub fn is_held_back(&self, tab: TabKey) -> bool {
        let mut held = self.held_by(tab).into_iter();
        held.any(|square| square != tab && self.desks.is_locked(square))
    }

    /// The tabs whose text can be in what `tab` shows: its own, those a conversation was told of, and those
    /// a passage of which was looked for there.
    fn held_by(&self, tab: TabKey) -> BTreeSet<TabKey> {
        let mut held = BTreeSet::from([tab]);
        let conversation = self.tab(tab).and_then(BrowserTab::conversation);
        held.extend(conversation.into_iter().flat_map(AiConversation::squares));
        held.extend(self.looked_for_in(tab).iter().map(Piece::square));
        held
    }

    /// The passages of other squares that were looked for in tab `tab`: the page there has their words. The
    /// tab knows it of what it went on to from there, and [`LookedFor`](super::looked_for::LookedFor) of the
    /// results for one in whatever tab they are.
    fn looked_for_in(&self, tab: TabKey) -> BTreeSet<Piece> {
        let Some(page) = self.tab(tab) else {
            return BTreeSet::new();
        };
        let mut words = page.looked_for();
        // While another page is on its way what shows is still the one before it.
        let addresses = page.address().cloned().into_iter();
        for address in addresses.chain(page.shown_address()) {
            words.extend(self.looked_for.words(&address));
        }
        words
    }

    /// The other squares on screen, for the one of tab `reader`: none while its desk is not in front.
    fn beside(&self, reader: TabKey) -> Vec<TabKey> {
        if self.desks.current().index_of(reader).is_none() {
            return Vec::new();
        }
        let mut squares = self.desks.on_screen();
        squares.retain(|square| *square != reader);
        squares
    }

    /// What a service is told that `tab` is called. Never [`BrowserTab::title`]: that is what a page
    /// calls itself, where it does. Nor the query of its address, which can hold what signs the user in.
    fn told_title(&self, tab: TabKey) -> String {
        let Some(page) = self.tab(tab) else {
            return String::new();
        };
        if let Some(conversation) = page.conversation() {
            let service = || conversation.provider().name();
            return conversation.query().unwrap_or_else(service).to_owned();
        }
        let address = page.shown_address();
        address.map_or_else(String::new, |address| {
            host_and_path(&address.url()).to_owned()
        })
    }

    /// Square `tab` as a service is told of it. `text` is what was read of its page; a conversation is read
    /// later, when nothing it was told of is locked or left out either
    /// ([`ScreenSquareSource::conversation`]).
    fn source(&self, tab: TabKey, text: String) -> ScreenSquareSource<'_> {
        let title = self.told_title(tab);
        let source = match self.tab(tab).and_then(BrowserTab::conversation) {
            Some(conversation) => ScreenSquareSource::conversation(tab, title, conversation),
            None => ScreenSquareSource::new(tab, title, self.url_of(tab), move || text.clone())
                .looked_for(self.looked_for_in(tab)),
        };
        source.locked(|square| self.desks.is_locked(square))
    }

    /// The whole address of the page that square `tab` shows, or nothing. It is not for a service: it has
    /// the query.
    fn url_of(&self, tab: TabKey) -> String {
        let address = self.tab(tab).and_then(BrowserTab::shown_address);
        address.map(|address| address.url()).unwrap_or_default()
    }

    /// What square `tab` shows, as the user picks it for a conversation.
    pub(super) fn shows(&self, tab: TabKey) -> Piece {
        match self.tab(tab).and_then(BrowserTab::conversation) {
            Some(_) => Piece::conversation(tab),
            None => Piece::page(tab, self.url_of(tab)),
        }
    }

    /// All that the user picks with what square `square` shows: that, and the passages that were looked for
    /// there, for they are in it.
    pub(super) fn picked_with(&self, square: TabKey) -> BTreeSet<Piece> {
        let mut pieces = self.looked_for_in(square);
        pieces.insert(self.shows(square));
        pieces
    }

    // --- What goes with a question -------------------------------------------------------------

    /// What of square `square` goes with the next question in the conversation of tab `reader`: the one
    /// answer to that. It goes by what kind of thing is in the square and what the user said of it, and
    /// reads nothing.
    fn stands(&self, reader: TabKey, square: TabKey) -> ChipState {
        let asks = self.tab(reader).and_then(BrowserTab::conversation);
        let (Some(asks), Some(shows)) = (asks, self.tab(square)) else {
            // Nobody asks there, or there is no such square.
            return ChipState::Unpicked;
        };
        let left_out = |square| self.desks.leaves_out(reader, square);
        let another = shows.conversation();
        if self.is_off_limits(square) {
            ChipState::Locked
        } else if left_out(square) {
            ChipState::Muted
        } else if self.held_by(square).into_iter().any(left_out) {
            ChipState::HoldsMuted
        } else if another.is_some_and(|another| !asks.may_be_told(reader, another.told())) {
            ChipState::HoldsUnpicked
        } else if !shows.may_have_text() {
            ChipState::NoText
        } else if !asks.may_be_told(reader, &self.picked_with(square)) {
            ChipState::Unpicked
        } else {
            ChipState::Goes
        }
    }

    /// The user pressed `chip` below the conversation of tab `reader`, one of [`Tabs::chips`] as they saw it:
    /// what it said goes with the questions there does not any more, and what it said does not goes from now
    /// on. What they pick is the page it named, and not one that the square shows meanwhile. Taking a square
    /// out takes out every page of it, also for a question that waits with the text of one. Nothing comes of
    /// a chip that says why nothing of its square can go.
    pub fn press_chip(&mut self, reader: TabKey, chip: &Chip) {
        let square = chip.tab;
        let asks = self.tab(reader).and_then(BrowserTab::conversation);
        let Some(asks) = asks.filter(|_| self.beside(reader).contains(&square)) else {
            return;
        };
        let picks = match chip.state {
            ChipState::Goes => false,
            ChipState::Unpicked | ChipState::Muted => true,
            ChipState::Locked
            | ChipState::HoldsMuted
            | ChipState::HoldsUnpicked
            | ChipState::NoText => return,
        };
        // One that does not go unless it is picked need not be left out as well.
        let has_to_be_picked = !asks.takes_unasked();
        let is_left_out = self.desks.leaves_out(reader, square);
        let is_to_be = !picks && (is_left_out || !has_to_be_picked);
        if is_left_out != is_to_be {
            // Both are on the desk in front.
            let _ = self.apply(StageMove::ToggleContext { reader, square });
        }
        // Of a page that is not there any more it is not known what was looked for in it.
        let with_it = self.picked_with(square);
        let with_it = with_it.contains(&chip.of).then_some(with_it);
        let with_it = with_it.unwrap_or_else(|| BTreeSet::from([chip.of.clone()]));
        let asks = self.tab_mut(reader).and_then(BrowserTab::conversation_mut);
        match asks.filter(|_| has_to_be_picked) {
            Some(asks) if picks => asks.pick(with_it),
            Some(asks) => asks.unpick(square, &with_it),
            None => {}
        }
    }

    // --- Questions and answers -----------------------------------------------------------------

    /// Asks `prompt` in the conversation of tab `tab`, as the user's next question: what the window has
    /// to send. Refused when text of a square goes with it, or waits in the conversation for a service
    /// that never had it, that the user locked ([`AiConversation::ask`]) or left out here, or that they had
    /// to pick for it and did not. Of a passage only the lock is asked: the user asks about just that.
    pub fn ask(
        &mut self,
        tab: TabKey,
        prompt: AiPrompt,
        secrets: &dyn SecretLookup,
    ) -> Result<Ask, AskRefused> {
        self.talk(tab, |conversation, desks| {
            let left_out = |square| desks.leaves_out(tab, square);
            match conversation.may_be_asked(tab, Some(&prompt), &left_out) {
                true => conversation.ask(prompt, secrets, &|square| desks.is_locked(square)),
                false => Err(AskRefused::Locked),
            }
        })
    }

    /// Asks the last question in tab `tab` again, to which no whole answer came ([`AiConversation::retry`]):
    /// what the window has to send. Refused as [`Tabs::ask`] is.
    pub fn retry(&mut self, tab: TabKey, secrets: &dyn SecretLookup) -> Result<Ask, AskRefused> {
        self.talk(tab, |conversation, desks| {
            let left_out = |square| desks.leaves_out(tab, square);
            match conversation.may_be_asked(tab, None, &left_out) {
                true => conversation.retry(secrets, &|square| desks.is_locked(square)),
                false => Err(AskRefused::Locked),
            }
        })
    }

    /// Has `say` ask something in the conversation of tab `tab`, with the desks that say what is kept from
    /// its service.
    fn talk(
        &mut self,
        tab: TabKey,
        say: impl FnOnce(&mut AiConversation, &Desks) -> Result<Ask, AskRefused>,
    ) -> Result<Ask, AskRefused> {
        let Self { desks, pages, .. } = self;
        let at = desks.find(tab);
        let page = at.and_then(|(desk, index)| pages.get_mut(desk)?.get_mut(index));
        let conversation = page.and_then(BrowserTab::conversation_mut);
        say(conversation.ok_or(AskRefused::NoConversation)?, desks)
    }

    /// Asks `text` in the conversation of tab `tab`, with the text of the other squares on screen that go
    /// with it, and about the passage that waits there ([`Tabs::have_wait`]), which goes with this one
    /// question: what the window has to send, and the squares that had no text to go along, with what they
    /// showed then ([`Tabs::chips`]). No other square is read. A passage that may not go now stays where it
    /// is, and the question goes without it. With no text it is asked what the passage says
    /// ([`Passage::asked`]).
    pub fn follow_up(
        &mut self,
        tab: TabKey,
        text: &str,
        secrets: &dyn SecretLookup,
    ) -> Result<(Ask, Vec<(TabKey, Revision)>), AskRefused> {
        let page = self.tab(tab);
        if page.and_then(BrowserTab::conversation).is_none() {
            return Err(AskRefused::NoConversation);
        }
        let passage = self.passage_that_waits(tab);
        let passage = passage.filter(|(_, state)| *state == ChipState::Goes);
        let passage = passage.map(|(passage, _)| passage.clone());
        // Nothing is read for no question.
        if passage.is_none() && seen(text).trim().is_empty() {
            return Err(AskRefused::Nothing);
        }
        // A square that has no text goes on the list of those: there is nothing to read of it.
        let mut read = Vec::new();
        for square in self.beside(tab) {
            let text = match self.stands(tab, square) {
                ChipState::Goes => self
                    .read_square(Some(tab), square)
                    .ok()
                    .map(|page| match page.render() {
                        PageView::Page { output, .. } => synthesis::page_text(&output),
                        _ => String::new(),
                    }),
                ChipState::NoText => Some(String::new()),
                _ => None,
            };
            read.extend(text.map(|text| (square, text)));
        }
        let sources = read.into_iter().map(|(square, text)| {
            let source = self.source(square, text);
            source.muted(|square| self.desks.leaves_out(tab, square))
        });
        let sources: Vec<_> = sources.collect();
        let context = collect_screen_context(tab, &sources);
        drop(sources);
        let unread = context.unread.into_iter();
        let unread = unread.filter_map(|square| Some((square, self.tab(square)?.revision())));
        let unread = unread.collect();
        let is_about_it = passage.is_some();
        let prompt = match passage {
            Some(passage) => passage.asked(text),
            None => AiPrompt::new(text),
        };
        let asked = self.ask(tab, prompt.with(context.sources), secrets);
        // Without a key the conversation has the question too, and its passage.
        let is_taken = matches!(asked, Ok(_) | Err(AskRefused::Unconfigured(_)));
        if is_about_it && is_taken {
            self.have_wait(tab, None);
        }
        Ok((asked?, unread))
    }

    /// Stops the answer under way in the conversation of tab `tab`: what had come of it stays.
    pub fn stop_answer(&mut self, tab: TabKey) {
        if let Some(conversation) = self.tab_mut(tab).and_then(BrowserTab::conversation_mut) {
            conversation.stop();
        }
    }

    /// Gives the conversation of tab `tab`, on whatever desk it is, what the stream of its answer
    /// brought. Returns whether it takes more: not once the tab was closed, or shows something else, or
    /// the answer is over or overtaken. The window drops the stream then, which ends its request.
    pub fn apply_answer(&mut self, tab: TabKey, event: AiEvent) -> bool {
        let conversation = self.tab_mut(tab).and_then(BrowserTab::conversation_mut);
        conversation.is_some_and(|conversation| conversation.apply(event))
    }

    /// The other squares on screen, and what of each goes with the next question in the conversation of
    /// tab `reader`. No text is read for this. `unread` is what the last [`Tabs::follow_up`] found no text
    /// in: a square of these has none as long as it shows the same.
    pub fn chips(&self, reader: TabKey, unread: &[(TabKey, Revision)]) -> Vec<Chip> {
        let conversation = self.tab(reader).and_then(BrowserTab::conversation);
        let Some(conversation) = conversation else {
            return Vec::new();
        };
        fn of<'a>(asked: impl Iterator<Item = &'a AiPrompt>) -> Vec<&'a Piece> {
            let sources = asked.flat_map(|prompt| &prompt.sources);
            sources.filter_map(|source| source.of.as_ref()).collect()
        }
        let (had, may_have) = (of(conversation.had()), of(conversation.may_have()));
        let asked_the_same = synthesis::asked_the_same(&self.ai_squares());
        let chip = |tab| {
            let page = self.tab(tab)?;
            // One that was asked nothing yet has the name of its service for a title.
            let asked = page.conversation().filter(|c| c.query().is_some());
            let service = asked.map(|c| synthesis::called(&asked_the_same, tab, c.provider()));
            let state = match self.stands(reader, tab) {
                ChipState::Goes if unread.contains(&(tab, page.revision())) => ChipState::NoText,
                state => state,
            };
            let (mut title, host) = page.content_name();
            let about = page
                .conversation()
                .and_then(|c| c.first()?.passage.as_ref());
            if let Some(passage) = about {
                // Whatever was asked about it, that alone does not say which one it is.
                title = format!("{title} {}", quoted(&passage.text));
            }
            let of = self.shows(tab);
            Some(Chip {
                tab,
                service,
                title,
                apart: None,
                host,
                state,
                had: match () {
                    () if had.contains(&&of) => Has::Yes,
                    () if may_have.contains(&&of) => Has::Maybe,
                    () => Has::Not,
                },
                of,
            })
        };
        let mut chips: Vec<_> = self.beside(reader).into_iter().filter_map(chip).collect();
        self.tell_apart(&mut chips);
        chips
    }

    /// What the conversation in tab `tab` is called wherever the browser names it, as its chips do: by its
    /// service, with a number where that was asked the same in another square on screen. `None` for a page.
    pub fn name_of(&self, tab: TabKey) -> Option<Answerer> {
        let service = self.tab(tab)?.conversation()?.provider();
        let asked_the_same = synthesis::asked_the_same(&self.ai_squares());
        Some(synthesis::called(&asked_the_same, tab, service))
    }

    /// Has each of the `chips` whose pages have titles and hosts that can look the same there say which it is
    /// ([`Chip::apart`]): the last part of its path where that is short and no two have the same, and else a
    /// number, in the order of the squares.
    fn tell_apart(&self, chips: &mut [Chip]) {
        let end = |chip: &Chip| crate::title::end_of(&self.tab(chip.tab)?.shown_address()?);
        let seen = |chip: &Chip| {
            let title: String = chip.title.chars().take(TITLE_SEEN).collect();
            let title = title.trim_end_matches(|c: char| !c.is_alphanumeric());
            let host = chip.host.iter().flat_map(|host| host.chars().rev());
            (host.take(HOST_SEEN).collect::<String>(), title.to_owned())
        };
        // One without its title looks like any other one without it, and like those that are called the same.
        let untitled = chips.iter().filter(|chip| chip.says_more()).map(seen);
        let untitled: BTreeSet<_> = untitled.collect();
        let mut same: BTreeMap<_, Vec<usize>> = BTreeMap::new();
        for (index, chip) in chips.iter().enumerate() {
            let page = self.tab(chip.tab).and_then(BrowserTab::shown_address);
            if page.is_some() {
                let seen = seen(chip);
                let has_title = !untitled.contains(&seen);
                let (host, title) = seen;
                let looks = (host, has_title.then_some(title));
                same.entry(looks).or_default().push(index);
            }
        }
        for same in same.into_values().filter(|same| same.len() > 1) {
            let ends = same.iter().filter_map(|index| end(&chips[*index]));
            let ends: Vec<_> = ends.filter(|end| is_short(end)).collect();
            let are_all = ends.iter().collect::<BTreeSet<_>>().len() == same.len();
            let apart: Vec<_> = match are_all {
                true => ends.iter().map(|end| format!("/{end}")).collect(),
                false => (1..=same.len()).map(|n| format!("· {n}")).collect(),
            };
            for (index, apart) in same.into_iter().zip(apart) {
                chips[index].apart = Some(apart);
            }
        }
    }

    /// How the conversation of tab `tab` stands for who may ask in it, if there is one
    /// ([`Standing::for_who_asks`]): what is said of it, and what can be done about that. `asked` is why the
    /// question was not taken that was asked last.
    pub fn standing(&self, tab: TabKey, asked: Option<&AskRefused>) -> Option<Standing> {
        let conversation = self.tab(tab)?.conversation()?;
        let now = self.takes(tab).err();
        Some(conversation.standing().for_who_asks(now.as_ref(), asked))
    }

    /// Whether a reload does something in tab `tab`: it loads the page again, or asks the last question of a
    /// conversation again ([`AiConversation::can_reload`]). Not when that would be refused for a square that is
    /// locked or left out since.
    pub fn can_reload(&self, tab: TabKey) -> bool {
        let Some(shown) = self.tab(tab) else {
            return false;
        };
        match shown.conversation() {
            Some(conversation) => {
                let stands = self.standing(tab, None).and_then(Standing::act);
                stands == Some(Act::TryAgain) && conversation.can_reload()
            }
            None => shown.address().is_some(),
        }
    }

    /// The conversation of tab `tab`, when it takes another question now, and why not.
    pub(super) fn takes(&self, tab: TabKey) -> Result<&AiConversation, AskRefused> {
        let conversation = self.tab(tab).and_then(BrowserTab::conversation);
        let conversation = conversation.ok_or(AskRefused::NoConversation)?;
        let nothing = std::iter::empty();
        conversation.takes(nothing, &|square| self.desks.is_locked(square))?;
        let left_out = |square| self.desks.leaves_out(tab, square);
        match conversation.may_be_asked(tab, None, &left_out) {
            true => Ok(conversation),
            false => Err(AskRefused::Locked),
        }
    }

    // --- A passage -----------------------------------------------------------------------------

    /// The passage the user selected in square `tab`, to be asked about. `quote` reads the selection, and
    /// is called only when the square is on screen and not off limits.
    pub fn passage(
        &self,
        tab: TabKey,
        quote: impl FnOnce() -> String,
    ) -> Result<Passage, ContextRefused> {
        let quote = self.selection(tab, quote)?;
        select_passage(&self.source(tab, String::new()), &quote)
    }

    /// What `quote` reads of what is selected in square `tab`, if anything may be told of that.
    fn selection<T>(&self, tab: TabKey, quote: impl FnOnce() -> T) -> Result<T, ContextRefused> {
        if self.is_off_limits(tab) {
            return Err(ContextRefused::SquareLocked);
        }
        let may = self.desks.may_read(None, tab);
        may.map_err(|_| ContextRefused::NotOnScreen)?;
        Ok(quote())
    }

    /// What can be done with the text the user selected in square `tab`. `quote` reads the selection, or
    /// gives nothing for one that is longer than anybody would look for, and is called as for the passage
    /// itself ([`Tabs::passage`]): of a square that is off limits nobody is told even how long it is.
    pub fn selected(&self, tab: TabKey, quote: impl FnOnce() -> Option<String>) -> Selected {
        match self.selection(tab, quote) {
            Ok(Some(quote)) => Selected::of(&quote),
            Ok(None) => Selected::Long,
            Err(_) => Selected::TooShort,
        }
    }

    /// Has `passage` wait in the conversation of tab `tab` for the user's next question there, in the place
    /// of the one that does, or takes that out. Nothing goes to a service before they ask.
    pub fn have_wait(&mut self, tab: TabKey, passage: Option<Passage>) {
        if let Some(conversation) = self.tab_mut(tab).and_then(BrowserTab::conversation_mut) {
            conversation.have_wait(passage);
        }
    }

    /// The passage that waits in the conversation of tab `tab`, and whether it goes with the next question:
    /// it does, whatever goes of its square, unless that is locked or, for a passage of a conversation,
    /// a square that one was told of. It is one of [`ChipState::Goes`] and [`ChipState::Locked`].
    pub fn passage_that_waits(&self, tab: TabKey) -> Option<(&Passage, ChipState)> {
        let passage = self.tab(tab)?.conversation()?.passage()?;
        let is_locked = passage.squares().any(|square| self.desks.is_locked(square));
        let state = if is_locked {
            ChipState::Locked
        } else {
            ChipState::Goes
        };
        Some((passage, state))
    }

    /// Looks for what the user selected in square `tab` with their web search, in a square beside it. As
    /// for a question about it ([`Tabs::passage`]), nothing of a square off limits is looked for.
    pub fn search_passage(
        &mut self,
        tab: TabKey,
        quote: impl FnOnce() -> String,
        registry: &ProviderRegistry,
    ) -> Result<Launched, NotLaunched> {
        // All of it is what to look for: a prefix in it names no service.
        let query = synthesis::searched(&self.selection(tab, quote)?)?;
        let target = registry.target(registry.search(), &query)?;
        let words = self.source(tab, String::new()).passage_of(&query);
        let launched = self.open_beside(tab, target, words.clone())?;
        self.looked_for.keep(query, words, registry);
        Ok(launched)
    }

    /// Where a question about a passage of square `source` is asked, and with which service: in the first
    /// other conversation on screen that takes a question, else in a new one (`None`) with the service the
    /// user has for that. Whether that one leaves the square out does not matter to a passage of it. One that
    /// is answering is passed over, for another question would stop the answer the user waits for. `None`
    /// when nothing new of the square goes elsewhere. A button that offers it and what the button does ask
    /// the same.
    pub fn ask_place(
        &self,
        source: TabKey,
        registry: &ProviderRegistry,
    ) -> Option<(Option<TabKey>, ProviderId)> {
        if self.is_off_limits(source) || self.desks.may_read(None, source).is_err() {
            return None;
        }
        let takes = |tab: TabKey| {
            let conversation = self.takes(tab).ok()?;
            let is_free = conversation.exchange().streaming().is_none();
            let takes = is_free && !self.is_off_limits(tab);
            takes.then_some((Some(tab), conversation.provider()))
        };
        let there = self.beside(source).into_iter().find_map(takes);
        there.or_else(|| Some((None, registry.get(registry.ai())?.ai()?.id())))
    }

    // --- Opening -------------------------------------------------------------------------------

    /// Opens a square for each service of `launch`, at `place`: a search's results, or an empty
    /// conversation that the query is to be asked in. A blank tab that is there is used, or closed when
    /// another took its place; no other tab is closed. When one of the services cannot be asked, or
    /// there can be no more desks, nothing changes. A search looks for a query of several lines on one.
    pub fn launch(
        &mut self,
        launch: &ProviderLaunch,
        place: Place,
        registry: &ProviderRegistry,
    ) -> Result<Launched, NotLaunched> {
        let targets = launch.providers().iter();
        let targets = targets.map(|id| registry.target(*id, launch.query()));
        // The user typed it: no other square has a part in it.
        let words = Some(BTreeSet::new());
        Ok(self.open_all(targets.collect::<Result<_, _>>()?, place, words)?)
    }

    /// Opens `address` at `place`, as the user typed it.
    pub fn open(&mut self, address: Address, place: Place) -> Result<Launched, NotLaunched> {
        Ok(self.open_all(vec![LaunchTarget::Results(address)], place, None)?)
    }

    /// Runs the query of the search whose results tab `tab` shows with another web search, `id`, in the
    /// same square.
    pub fn search_again(
        &mut self,
        tab: TabKey,
        id: ProviderId,
        registry: &ProviderRegistry,
    ) -> Result<Launched, NotLaunched> {
        if self.is_off_limits(tab) {
            return Err(NotLaunched::Locked);
        }
        if id.class() != ProviderClass::Web {
            return Err(LaunchRefused::NotOffered(id).into());
        }
        // As it was offered: where a redirect led.
        let address = self.tab(tab).and_then(BrowserTab::asked);
        let results = address.and_then(|address| registry.search_of(address));
        let (_, query) = results.ok_or(NotLaunched::NotThere)?;
        let target = registry.target(id, &query)?;
        let words = self.looked_for_in(tab);
        Ok(self.open_all(vec![target], Place::Here(tab), Some(words))?)
    }

    /// Opens an empty conversation with `service` in a square beside the one of tab `about`, or beside
    /// the active one. It leaves out what `about` leaves out. Refused when that is off limits: what the
    /// user asks beside it is about it.
    pub fn open_ai_beside(
        &mut self,
        about: Option<TabKey>,
        service: AiService,
    ) -> Result<Launched, NotLaunched> {
        let target = LaunchTarget::Ask(service);
        let Some(about) = about else {
            return Ok(self.open_all(vec![target], Place::Beside, None)?);
        };
        if self.is_off_limits(about) {
            return Err(NotLaunched::Locked);
        }
        self.open_after(about, target)
    }

    /// Opens an empty conversation with the service of the one in tab `tab`, in a square beside it, for
    /// when that one takes no more questions. It begins anew: it leaves out what that one leaves out, and
    /// that one too, until the user has it take that in ([`Tabs::press_chip`]). What the user picked for that
    /// one is not picked for this. The passage that waits for the next question goes over to it. `tab` may be
    /// of a conversation that is off limits.
    pub fn start_another(&mut self, tab: TabKey) -> Result<Launched, NotLaunched> {
        let conversation = self.tab(tab).and_then(BrowserTab::conversation);
        let service = conversation.ok_or(NotLaunched::NotThere)?.service().clone();
        let mut launched = self.open_after(tab, LaunchTarget::Ask(service))?;
        for (reader, _) in &launched.opens {
            let leave_out = StageMove::ToggleContext {
                reader: *reader,
                square: tab,
            };
            self.go_on(leave_out, &mut launched.moved)?;
            let asked_in = self.tab_mut(tab).and_then(BrowserTab::conversation_mut);
            let waits = asked_in.and_then(|conversation| conversation.have_wait(None));
            self.have_wait(*reader, waits);
        }
        Ok(launched)
    }

    /// The question the conversation of tab `tab` began with, to be asked of another service
    /// ([`Tabs::open_ai_beside`], then [`Tabs::ask`]): the user's words and the passage they are about,
    /// without the text of other squares that went with it. `None` for one that is off limits, as it is while
    /// the square of the passage is locked.
    pub fn same_question(&self, tab: TabKey) -> Option<AiPrompt> {
        if self.is_off_limits(tab) {
            return None;
        }
        let first = self.tab(tab)?.conversation()?.first()?;
        Some(AiPrompt {
            sources: Vec::new(),
            ..first.clone()
        })
    }

    /// Opens `target` for `tab`, in a square of its own beside it, which leaves out what it leaves out.
    fn open_after(&mut self, tab: TabKey, target: LaunchTarget) -> Result<Launched, NotLaunched> {
        let launched = self.open_beside(tab, target, BTreeSet::new())?;
        for (opened, _) in &launched.opens {
            // Both are there: the one was just opened beside the other.
            let _ = self.desks.leave_out_as(tab, *opened);
        }
        Ok(launched)
    }

    /// Opens `target` in a square of its own beside the one of tab `tab`. `words` are the passages of other
    /// squares that it looks for.
    fn open_beside(
        &mut self,
        tab: TabKey,
        target: LaunchTarget,
        words: BTreeSet<Piece>,
    ) -> Result<Launched, StageRefused> {
        let mut moved = Moved::default();
        let opened = self.square_beside(Some(tab), &mut moved)?;
        Ok(self.launched(moved, opened, vec![target], Some(words)))
    }

    /// Opens `targets` at `place`, each in a tab of its own. `words` are the passages of other squares that
    /// they look for, or nothing for an address that the user typed: that can still be of the same search
    /// ([`BrowserTab::looked_for`]).
    fn open_all(
        &mut self,
        targets: Vec<LaunchTarget>,
        place: Place,
        words: Option<BTreeSet<Piece>>,
    ) -> Result<Launched, StageRefused> {
        let mut moved = Moved::default();
        if place == Place::FreshDesk {
            let desks = self.desks.all();
            // Nor one where the user began to type an address.
            let is_fresh = |n: &usize| self.is_fresh(&desks[*n]) && !self.is_in_use(*n);
            let fresh = (0..desks.len()).find(is_fresh);
            let to_it = fresh.map_or(StageMove::AddDesk, StageMove::SwitchDesk);
            self.go_on(to_it, &mut moved)?;
        }
        let opened = match &targets[..] {
            [target] => self.square_for(target, place, &mut moved)?,
            _ => self.squares_in_place(targets.len(), &mut moved)?,
        };
        Ok(self.launched(moved, opened, targets, words))
    }

    /// `targets` open in the tabs `opened`, which were made ready for them, and look for `words`.
    fn launched(
        &mut self,
        moved: Moved,
        opened: Vec<TabKey>,
        targets: Vec<LaunchTarget>,
        words: Option<BTreeSet<Piece>>,
    ) -> Launched {
        let opens: Vec<_> = opened.into_iter().zip(targets).collect();
        for (tab, target) in &opens {
            let Some(page) = self.tab_mut(*tab) else {
                continue;
            };
            match (target, &words) {
                // It does: the tab is a blank one.
                (LaunchTarget::Ask(service), _) => {
                    page.begin_conversation(service.clone());
                }
                (LaunchTarget::Results(_), Some(words)) => page.looks_for(words.clone()),
                (LaunchTarget::Results(_), None) => {}
            }
        }
        Launched { moved, opens }
    }

    /// The tab that one target opens in at `place`, when what it shows gives way to it: see [`Place`].
    /// `is_page`: it is one, and no conversation. Else it opens in a new square.
    pub(super) fn gives_way(&self, place: Place, is_page: bool) -> Option<TabKey> {
        let here = match place {
            Place::Here(tab) => Some(tab),
            Place::Beside | Place::FreshDesk => None,
        };
        let there = here.or(self.desks.current().active())?;
        let shows = self.tab(there)?;
        let of_page = here.is_some() && shows.conversation().is_none();
        (shows.is_blank() || of_page && is_page).then_some(there)
    }

    /// The square one target opens in: see [`Place`].
    fn square_for(
        &mut self,
        target: &LaunchTarget,
        place: Place,
        moved: &mut Moved,
    ) -> Result<Vec<TabKey>, StageRefused> {
        let here = match place {
            Place::Here(tab) => Some(tab),
            Place::Beside | Place::FreshDesk => None,
        };
        let is_page = matches!(target, LaunchTarget::Results(_));
        let Some(tab) = self.gives_way(place, is_page) else {
            return self.square_beside(here, moved);
        };
        // The active tab is in the bar while the stage is empty; what was typed was typed in a square.
        let to_it = match here {
            Some(tab) => StageMove::Focus(tab),
            None => self.desks.to_show(tab),
        };
        self.go_on(to_it, moved)?;
        Ok(vec![tab])
    }

    /// A new square beside square `beside`, or the active one. On a full stage it takes the place of the
    /// one that has been there for longest, which is neither of these.
    fn square_beside(
        &mut self,
        beside: Option<TabKey>,
        moved: &mut Moved,
    ) -> Result<Vec<TabKey>, StageRefused> {
        self.go_on(StageMove::Open { beside }, moved)
    }

    /// `n` new squares in place of those on the stage. Of these a blank one is closed, or an empty tab
    /// would be left in the bar each time.
    fn squares_in_place(
        &mut self,
        n: usize,
        moved: &mut Moved,
    ) -> Result<Vec<TabKey>, StageRefused> {
        let desk = self.desks.current();
        let mut blank = BTreeSet::from_iter(desk.squares().into_iter().chain(desk.active()));
        blank.retain(|tab| self.tab(*tab).is_some_and(BrowserTab::is_blank));
        let opened = self.go_on(StageMove::OpenGroup(n), moved)?;
        for tab in &blank {
            self.go_on(StageMove::Close(*tab), moved)?;
        }
        // There is nothing left of them to fly to the bar.
        moved.flights.retain(|(tab, _)| !blank.contains(tab));
        Ok(opened)
    }

    /// Whether `desk` has nothing but a blank tab, if that.
    pub(super) fn is_fresh(&self, desk: &Desk) -> bool {
        let blank = |tab| self.tab(tab).is_some_and(BrowserTab::is_blank);
        desk.len() <= 1 && desk.tabs().all(blank)
    }

    /// Makes the next move of several, and adds what comes of it to `moved`: the tabs it opened.
    fn go_on(&mut self, mv: StageMove, moved: &mut Moved) -> Result<Vec<TabKey>, StageRefused> {
        let next = self.apply_flying(mv, false)?;
        let opened = next.effects.iter().filter_map(|effect| match effect {
            StageEffect::Opened(tab) => Some(*tab),
            _ => None,
        });
        let opened = opened.collect();
        moved.effects.extend(next.effects);
        moved.flights.extend(next.flights);
        moved.to_desk |= next.to_desk;
        Ok(opened)
    }

    // --- Links ---------------------------------------------------------------------------------

    /// What is done ahead of `to` ([`Tabs::may_go`]) in a browser with the searches of `registry`: nothing for
    /// a link in the results of one. A search is a service, and is asked for what the user asks it for: not for
    /// more results because they are in view, nor for the address by which it counts what was chosen.
    pub fn may_go_with(
        &self,
        to: MayGo<'_>,
        registry: &ProviderRegistry,
    ) -> Result<Ahead, NotAhead> {
        if let MayGo::Link { tab, .. } | MayGo::InView { tab, .. } = &to
            && let Some(page) = self.tab(*tab)
            && let Some(shown) = page.shown_address()
            && (page.shows_a_search() || registry.search_of(&shown).is_some())
        {
            return Err(NotAhead::OfResults);
        }
        self.may_go(to)
    }

    /// Whether to load what tab `tab` is at asks a search something: whatever became of that search, and
    /// wherever it led.
    pub fn asks_a_search(&self, tab: TabKey, registry: &ProviderRegistry) -> Option<AsksASearch> {
        let entry = self.tab(tab)?.history().current()?;
        let address = entry.kept(None).0;
        let is_results = entry.search().is_results()
            || registry.search_of(address).is_some()
            || self.looked_for.words(address).next().is_some();
        match is_results {
            true => Some(AsksASearch::ForResults),
            // It can have the words of a passage that was looked for.
            false => {
                let is_led_on = entry.search() == OfSearch::LedOn;
                let is_led_on = is_led_on || !self.looked_for_in(tab).is_empty();
                is_led_on.then_some(AsksASearch::ForWhatItLedTo)
            }
        }
    }

    /// Tab `tab` is on its way somewhere, or has come there. If one of `registry` is asked for that, the tab knows
    /// from now on that it is results of a search, wherever that leads.
    pub fn note_search(&mut self, tab: TabKey, registry: &ProviderRegistry) {
        if let Some(page) = self.tab_mut(tab) {
            page.note_search(&|address| registry.search_of(address).is_some());
        }
    }

    /// The same of every tab with a web view, which goes to other pages by itself. It does not say of one that
    /// another led to it.
    pub fn note_searches_in_web_views(&mut self, registry: &ProviderRegistry) {
        let pages = self.pages.iter_mut().flatten();
        for page in pages.filter(|page| page.engine() == Some(Engine::Web)) {
            page.note_results(&|address| registry.search_of(address).is_some());
        }
    }

    /// Follows link `href` of what square `tab` shows. `split`: the user wants it in a square of its own.
    ///
    /// | The square shows | The link | It opens |
    /// |---|---|---|
    /// | results of a search | more results of that search | in the same square, or with `split` in a new one |
    /// | results of a search | anything else | beside them, where the last one did, or with `split` in a new one ([`StageMove::OpenSearchResult`]) |
    /// | a conversation | anything | in a new square beside it, as the link of a site nobody knows ([`BrowserTab::read_link`]) |
    /// | any other page | anything | in the same square, or with `split` in a new one beside it |
    ///
    /// With `split` the square stays the active one: the user goes on reading in it, and looks at the other
    /// when they want to.
    ///
    /// Where it leads can say what the square held. So when the square is off limits, another one that it
    /// opens in is locked too, before anything loads there.
    ///
    /// When the link leads nowhere, or out of the browser, that is what comes back, for the user to read.
    pub fn follow(
        &mut self,
        tab: TabKey,
        href: &str,
        split: bool,
        registry: &ProviderRegistry,
    ) -> Result<Followed, String> {
        let off_limits = self.is_off_limits(tab);
        let page = self.tab_mut(tab).ok_or("the tab is closed")?;
        let search_at = |address: &Address| registry.search_of(address).map(|(id, _)| id);
        let search = page.asked().and_then(search_at);
        if search.is_none() && !split && page.conversation().is_none() {
            return page.follow_link(href).map(Followed::Here);
        }
        let link = page.read_link(href)?;
        if search.is_some() && !split && search_at(&link.address) == search {
            return page.follow_link(href).map(Followed::Here);
        }
        let mv = match search {
            Some(_) => StageMove::OpenSearchResult {
                search: tab,
                link: link.clone(),
                force_split: split,
            },
            None => StageMove::Open { beside: Some(tab) },
        };
        let mut moved = Moved::default();
        let refused = |why: StageRefused| why.to_string();
        let opened = self.go_on(mv, &mut moved).map_err(refused)?;
        // The square it opens in, a new one or the one of the last result, loads it at the very end.
        let mut to = opened.first().copied();
        moved.effects.retain(|effect| match effect {
            StageEffect::Navigate { tab, .. } => {
                to = Some(*tab);
                false
            }
            _ => true,
        });
        if split {
            // It is a square still: what opens beside one docks another, if any.
            let stays = StageMove::Focus(tab);
            self.go_on(stays, &mut moved).map_err(refused)?;
        }
        if let Some(tab) = to {
            if off_limits && !self.desks.is_locked(tab) {
                let lock = StageMove::ToggleLock(tab);
                self.go_on(lock, &mut moved).map_err(refused)?;
            }
            moved.effects.push(StageEffect::Navigate { tab, link });
        }
        Ok(Followed::Moved(moved))
    }
}
