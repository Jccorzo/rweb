//! What an AI service is told of the squares the user has on screen, and what several of them
//! answered to one question, side by side.
//!
//! - [`collect_screen_context`] reads the squares beside the one that asks, and
//!   [`build_highlight_prompt`] asks about a passage of one. Both keep the user's privacy lock: a
//!   locked square is never read, whatever asks. The rule is here, where the text is taken, and
//!   not in what draws the lock.
//! - [`Consensus`] knows which conversations on screen were asked the same. [`compare`] sets their
//!   answers side by side by their words, on this machine; [`consensus_prompt`] asks a service to
//!   do it by what they mean, and when that fails the first stands in for it. [`ConsensusState`]
//!   is what the window shows.

use std::collections::BTreeSet;

use rweb::doc::{DocBlock, Document};
use rweb_flow::flat::{FlatBlock, plain_text};

use crate::ai::{self, AiConversation, AiEvent, AiExchange, AiPrompt, Ask, PromptSource};
use crate::providers::{AiService, ProviderId, SecretLookup};
use crate::tab::PageOutput;

/// The most text taken of one square, in bytes.
pub const MAX_SQUARE_BYTES: usize = 16 * 1024;

/// The most text taken of all squares, in bytes.
pub const MAX_SCREEN_BYTES: usize = 64 * 1024;

/// The shortest passage the user can ask about, in bytes.
pub const MIN_QUOTE_BYTES: usize = 4;

/// The longest passage that is asked about, in bytes: a longer one is cut.
pub const MAX_QUOTE_BYTES: usize = 1024;

/// The most bytes of a title, or of an address.
const MAX_TITLE_BYTES: usize = 200;

// --- Reading the squares ----------------------------------------------------------------------

/// A square on screen, as it can be read. Its text is taken only when it is asked for.
pub struct ScreenSquareSource<'a> {
    /// Its tab's id.
    pub id: u64,
    /// Its title.
    pub title: String,
    /// Its page's address, or nothing.
    pub url: String,
    /// The user locked it: no AI service gets anything of it.
    pub locked: bool,
    /// The user left it out of what the asking square is told.
    pub muted: bool,
    text: Box<dyn Fn() -> String + 'a>,
}

impl std::fmt::Debug for ScreenSquareSource<'_> {
    /// Without its text, which is not read for this.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScreenSquareSource")
            .field("id", &self.id)
            .field("title", &self.title)
            .field("url", &self.url)
            .field("locked", &self.locked)
            .field("muted", &self.muted)
            .finish_non_exhaustive()
    }
}

impl<'a> ScreenSquareSource<'a> {
    /// The square of tab `id`, whose text is what `text` says when it is read ([`page_text`],
    /// [`document_text`]; nothing when the browser cannot read it, as a page in a web view).
    pub fn new(
        id: u64,
        title: impl Into<String>,
        url: impl Into<String>,
        text: impl Fn() -> String + 'a,
    ) -> Self {
        Self {
            id,
            title: title.into(),
            url: url.into(),
            locked: false,
            muted: false,
            text: Box::new(text),
        }
    }

    /// Whether it is locked.
    #[must_use]
    pub fn locked(mut self, locked: bool) -> Self {
        self.locked = locked;
        self
    }

    /// Whether it is left out.
    #[must_use]
    pub fn muted(mut self, muted: bool) -> Self {
        self.muted = muted;
        self
    }

    /// Its title on one line, as a list of titles shows it.
    fn shown_title(&self) -> String {
        let title = one_line(&self.title);
        ai::cut(&title, MAX_TITLE_BYTES).to_owned()
    }

    /// What a service is told of where it is. The query stays here: it can hold what signs the
    /// user in.
    fn told_url(&self) -> String {
        let url = self.url.split(['?', '#']).next().unwrap_or("");
        ai::cut(&one_line(url), MAX_TITLE_BYTES).to_owned()
    }

    /// At most `max` bytes of its text. The one place it is read, and never when it is locked.
    fn read(&self, max: usize) -> Result<String, ContextRefused> {
        if self.locked {
            return Err(ContextRefused::SquareLocked);
        }
        if max == 0 {
            return Ok(String::new());
        }
        let text = (self.text)();
        Ok(ai::cut(text.trim(), max).trim_end().to_owned())
    }

    fn source(&self, text: String) -> PromptSource {
        PromptSource {
            title: self.shown_title(),
            url: self.told_url(),
            text,
        }
    }
}

/// Why a square is not read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextRefused {
    /// The user locked it.
    SquareLocked,
    /// The passage is shorter than [`MIN_QUOTE_BYTES`].
    TooShort,
}

impl std::fmt::Display for ContextRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::SquareLocked => "this square is locked: no AI service gets anything of it",
            Self::TooShort => "select more text to ask about",
        })
    }
}

impl std::error::Error for ContextRefused {}

/// What the squares on screen held when a question was asked, and which were left out. It is made
/// for one question, and a square locked since is not read for the next. What went with a question
/// stays in its conversation, whose service gets it again with every later one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScreenContextSnapshot {
    /// The squares read, in the order they were given: what goes with the question
    /// ([`AiPrompt::with`]).
    pub sources: Vec<PromptSource>,
    /// The titles of the locked ones, of which nothing was read.
    pub excluded_locked: Vec<String>,
    /// The titles of those the user left out.
    pub muted_titles: Vec<String>,
    /// The titles of those with no text the browser can read, or none left room for.
    pub unread_titles: Vec<String>,
}

/// Reads the squares `visible` for the one of tab `requester`: at most [`MAX_SQUARE_BYTES`] of
/// each, and [`MAX_SCREEN_BYTES`] in all.
pub fn collect_screen_context(
    requester: u64,
    visible: &[ScreenSquareSource<'_>],
) -> ScreenContextSnapshot {
    let mut snapshot = ScreenContextSnapshot::default();
    let mut room = MAX_SCREEN_BYTES;
    for square in visible.iter().filter(|s| s.id != requester) {
        if square.locked {
            snapshot.excluded_locked.push(square.shown_title());
        } else if square.muted {
            snapshot.muted_titles.push(square.shown_title());
        } else {
            let text = square.read(room.min(MAX_SQUARE_BYTES)).unwrap_or_default();
            if text.is_empty() {
                snapshot.unread_titles.push(square.shown_title());
            } else {
                room -= text.len();
                snapshot.sources.push(square.source(text));
            }
        }
    }
    snapshot
}

/// The question about the passage `quote` the user selected in `source`: refused when it is
/// locked, and cut at [`MAX_QUOTE_BYTES`].
pub fn build_highlight_prompt(
    source: &ScreenSquareSource<'_>,
    quote: &str,
) -> Result<AiPrompt, ContextRefused> {
    if source.locked {
        return Err(ContextRefused::SquareLocked);
    }
    let quote: String = quote
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect();
    let quote = ai::cut(quote.trim(), MAX_QUOTE_BYTES).trim_end();
    if quote.len() < MIN_QUOTE_BYTES {
        return Err(ContextRefused::TooShort);
    }
    let question = format!(
        "Explain the passage “{}”",
        shortened(quote, MAX_TITLE_BYTES)
    );
    Ok(AiPrompt::new(question).with(vec![source.source(quote.to_owned())]))
}

/// The text of what a tab shows, when the browser can read it: a document's, or an interactive
/// page's.
pub fn page_text(output: &PageOutput) -> String {
    match output {
        PageOutput::Document(document) => document_text(document),
        PageOutput::More(blocks) => blocks_text(blocks),
        PageOutput::Element(frame) => frame.text(),
        PageOutput::Scene(_) => String::new(),
    }
}

/// The text of `document`, as copying all of it gives, as far as a square is read. A conversation's
/// is that of [`AiConversation::to_document`].
pub fn document_text(document: &Document) -> String {
    blocks_text(&document.blocks)
}

fn blocks_text(blocks: &[DocBlock]) -> String {
    let mut out = String::new();
    for block in blocks {
        if out.len() > MAX_SQUARE_BYTES {
            break;
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        let block = FlatBlock::new(block);
        plain_text(&block, 0..block.text.len() as u32 + 1, &mut out);
    }
    out
}

/// `text` with every run of white space as one space.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

// --- What several answered ----------------------------------------------------------------------

/// The most entries of each side of a [`ConsensusSummary`].
pub const MAX_SUMMARY_ENTRIES: usize = 8;

/// The most bytes of one entry.
const MAX_ENTRY_BYTES: usize = 400;

/// The most statements of one answer that are compared.
const MAX_STATEMENTS: usize = 64;

/// The words that say no, beside those that end in "n't".
const NEGATIONS: [&str; 7] = ["no", "not", "never", "none", "nor", "cannot", "without"];

/// A conversation in a square on screen.
#[derive(Clone, Copy, Debug)]
pub struct AiSquare<'a> {
    /// Its tab's id.
    pub id: u64,
    /// The user locked it: it is compared with none.
    pub locked: bool,
    /// The conversation.
    pub conversation: &'a AiConversation,
}

/// The squares of `visible` whose conversations started with the same question, but for its case
/// and its spaces: the largest such set, the first of two as large. A locked one is in none.
fn sharing<'a>(visible: &[AiSquare<'a>]) -> Vec<AiSquare<'a>> {
    let asked: Vec<_> = visible
        .iter()
        .filter(|s| !s.locked)
        .filter_map(|s| Some((*s, one_line(s.conversation.query()?).to_lowercase())))
        .collect();
    let mut best = Vec::new();
    for (_, query) in &asked {
        let same: Vec<_> = asked
            .iter()
            .filter(|(_, q)| q == query)
            .map(|(s, _)| *s)
            .collect();
        if same.len() > best.len() {
            best = same;
        }
    }
    if best.len() < 2 { Vec::new() } else { best }
}

/// Who answered the question the squares share, and what: none, or two at the least.
fn answers<'a>(visible: &[AiSquare<'a>]) -> Vec<(ProviderId, &'a str)> {
    let answers: Vec<_> = sharing(visible)
        .into_iter()
        .filter_map(|s| {
            let answer = s.conversation.answer_to_query()?;
            Some((s.conversation.provider(), answer))
        })
        .collect();
    if answers.len() < 2 {
        Vec::new()
    } else {
        answers
    }
}

/// Who compared the answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComparedBy {
    /// The browser, by the words of the answers ([`compare`]): it knows which statements are said
    /// alike, not which mean the same.
    Words,
    /// A service.
    Provider(ProviderId),
}

/// Something one answer says and not all do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Difference {
    /// Whose answer, when it is known.
    pub provider: Option<ProviderId>,
    /// What it says.
    pub text: String,
}

/// What several answers to one question have in common, and where they differ.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsensusSummary {
    /// What all of them say.
    pub shared: Vec<String>,
    /// What not all of them say.
    pub differing: Vec<Difference>,
    /// Who compared them.
    pub by: ComparedBy,
    /// Why the service that was asked to compare them did not, when one was asked.
    pub instead: Option<String>,
}

/// One thing an answer says.
struct Statement {
    text: String,
    words: BTreeSet<String>,
    /// Its numbers, in order.
    numbers: Vec<String>,
    /// How often it says no.
    negations: usize,
}

impl Statement {
    /// `text`, as much of it as is shown: no more is compared than can be read.
    fn new(text: &str) -> Option<Self> {
        let text = shortened(text, MAX_ENTRY_BYTES);
        let words: Vec<String> = text
            .split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '’')
            .map(|w| w.trim_matches(['\'', '’']).replace('’', "'").to_lowercase())
            .filter(|w| !w.is_empty())
            .collect();
        if words.is_empty() {
            return None;
        }
        Some(Self {
            numbers: words
                .iter()
                .filter(|w| w.contains(|c: char| c.is_numeric()))
                .cloned()
                .collect(),
            negations: words
                .iter()
                .filter(|w| NEGATIONS.contains(&w.as_str()) || w.ends_with("n't"))
                .count(),
            words: words.into_iter().collect(),
            text,
        })
    }

    /// Whether the two say the same, by their words: three of five that either has are in both,
    /// and the numbers and negations are the same.
    fn says_the_same(&self, other: &Self) -> bool {
        let both = self.words.intersection(&other.words).count();
        let either = self.words.len() + other.words.len() - both;
        both * 5 >= either * 3 && self.numbers == other.numbers && self.negations == other.negations
    }
}

/// `text` on one line, and when that has more than `max` bytes its start with an ellipsis.
fn shortened(text: &str, max: usize) -> String {
    let line = one_line(text);
    if line.len() <= max {
        return line;
    }
    format!("{}…", ai::cut(&line, max).trim_end())
}

/// What an answer says: each sentence, item of a list and row of a table, without its headings
/// and code.
fn statements(answer: &str) -> Vec<Statement> {
    ai::blocks(answer)
        .iter()
        .filter(|b| !matches!(b, DocBlock::Heading { .. } | DocBlock::Code(_)))
        .flat_map(|b| {
            blocks_text(std::slice::from_ref(b))
                .lines()
                .flat_map(sentences)
                .filter_map(|s| Statement::new(&s))
                .collect::<Vec<_>>()
        })
        .take(MAX_STATEMENTS)
        .collect()
}

/// The sentences of `line`: one ends at a full stop, or a mark that is one, before a space and
/// what is not a small letter (`e.g. this` goes on).
fn sentences(line: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(sentence) = out.last_mut() {
            sentence.push(c);
        }
        let ends = match c {
            '。' | '！' | '？' => true,
            '.' | '!' | '?' if chars.peek().is_some_and(|n| n.is_whitespace()) => {
                let mut rest = chars.clone();
                !rest
                    .find(|n| !n.is_whitespace())
                    .is_some_and(char::is_lowercase)
            }
            _ => false,
        };
        if ends {
            out.push(String::new());
        }
    }
    out
}

/// Compares the answers to the question the squares `visible` share by their words, with no
/// request to anyone. `None` while fewer than two have come.
///
/// A statement is shared when every other answer has one with most of the same words, the same
/// numbers and as many negations (the English ones). The same answers always compare the same.
pub fn compare(visible: &[AiSquare<'_>]) -> Option<ConsensusSummary> {
    let said: Vec<(ProviderId, Vec<Statement>)> = answers(visible)
        .into_iter()
        .map(|(id, text)| (id, statements(text)))
        .collect();
    let (_, first) = said.first()?;
    let by_all = |of: usize, statement: &Statement| {
        said.iter()
            .enumerate()
            .filter(|(other, _)| *other != of)
            .all(|(_, (_, theirs))| theirs.iter().any(|s| s.says_the_same(statement)))
    };
    let shared = first
        .iter()
        .filter(|s| by_all(0, s))
        .map(|s| s.text.clone())
        .take(MAX_SUMMARY_ENTRIES)
        .collect();
    let own: Vec<Vec<Difference>> = said
        .iter()
        .enumerate()
        .map(|(i, (id, statements))| {
            statements
                .iter()
                .filter(|s| !by_all(i, s))
                .map(|s| Difference {
                    provider: Some(*id),
                    text: s.text.clone(),
                })
                .take(MAX_SUMMARY_ENTRIES)
                .collect()
        })
        .collect();
    // One of each in turn, so that a long answer leaves room for the others.
    let differing = (0..MAX_SUMMARY_ENTRIES)
        .flat_map(|n| own.iter().filter_map(move |d| d.get(n).cloned()))
        .take(MAX_SUMMARY_ENTRIES)
        .collect();
    Some(ConsensusSummary {
        shared,
        differing,
        by: ComparedBy::Words,
        instead: None,
    })
}

/// What a service is asked, to compare the answers to the question the squares `visible` share:
/// `None` while fewer than two have come. Nothing of a locked square is in it.
pub fn consensus_prompt(visible: &[AiSquare<'_>]) -> Option<AiPrompt> {
    let answers = answers(visible);
    let question = sharing(visible).first()?.conversation.query()?.to_owned();
    if answers.is_empty() {
        return None;
    }
    let question = shortened(&question, MAX_QUOTE_BYTES);
    let room = MAX_SCREEN_BYTES / answers.len();
    let prompt = AiPrompt::new(format!(
        "Several AI services were asked: “{question}”\n\n\
         Compare their answers, which follow, in the language of the question. Write two Markdown \
         lists of short sentences and nothing else. Under the heading `## Shared`: what all of \
         them say. Under the heading `## Different`: where they disagree, and what matters that \
         only some say, each item beginning with the service's name and a colon."
    ));
    let sources = answers
        .into_iter()
        .map(|(id, text)| PromptSource {
            title: id.name().to_owned(),
            url: String::new(),
            text: ai::cut(text, room).to_owned(),
        })
        .collect();
    Some(prompt.with(sources))
}

/// What service `by` answered to [`consensus_prompt`]: `None` when it did not keep to the form.
fn read_comparison(answer: &str, by: ProviderId) -> Option<ConsensusSummary> {
    let (mut shared, mut different) = (Vec::new(), Vec::new());
    let mut under: Option<&mut Vec<String>> = None;
    for block in ai::blocks(answer) {
        let text = blocks_text(std::slice::from_ref(&block));
        match block {
            DocBlock::Heading { .. } => {
                let heading = text.to_lowercase();
                under = if heading.contains("shared") {
                    Some(&mut shared)
                } else if heading.contains("different") {
                    Some(&mut different)
                } else {
                    None
                };
            }
            DocBlock::List(list) => {
                if let Some(entries) = &mut under {
                    let room = MAX_SUMMARY_ENTRIES.saturating_sub(entries.len());
                    entries.extend(
                        list.items
                            .iter()
                            .map(|item| shortened(&blocks_text(item), MAX_ENTRY_BYTES))
                            .filter(|item| !item.is_empty())
                            .take(room),
                    );
                }
            }
            _ => {}
        }
    }
    if shared.is_empty() && different.is_empty() {
        return None;
    }
    let differing = different
        .into_iter()
        .map(|entry| {
            let named = entry.split_once(':').and_then(|(name, text)| {
                let id = ProviderId::ALL
                    .into_iter()
                    .find(|id| id.name().eq_ignore_ascii_case(name.trim()))?;
                Some((id, text.trim().to_owned()))
            });
            match named {
                Some((id, text)) => Difference {
                    provider: Some(id),
                    text,
                },
                None => Difference {
                    provider: None,
                    text: entry,
                },
            }
        })
        .collect();
    Some(ConsensusSummary {
        shared,
        differing,
        by: ComparedBy::Provider(by),
        instead: None,
    })
}

/// What the window shows of the comparison. [`ConsensusState::apply`] is the only thing that
/// moves it.
///
/// ```text
///   any ──the squares changed──▶ Ready, or Hidden when no two share a question
///   Ready, Open ──compared──▶ Open
///   Ready, Open ──asked(n)──▶ Loading(n) ──answered(n)──▶ Open
///   Open, Loading ──closed──▶ Ready
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ConsensusState {
    /// No two squares on screen share a question.
    #[default]
    Hidden,
    /// These services were asked the same: their answers can be compared.
    Ready {
        /// The services, in the order of their squares.
        providers: Vec<ProviderId>,
    },
    /// A service compares them.
    Loading {
        /// The services compared.
        providers: Vec<ProviderId>,
        /// The request's generation.
        generation: u64,
    },
    /// The comparison is shown.
    Open {
        /// The services compared.
        providers: Vec<ProviderId>,
        /// The comparison.
        summary: ConsensusSummary,
    },
}

/// What moves a [`ConsensusState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConsensusEvent {
    /// Other squares share a question, or none do, or one of them has answered.
    Changed(Vec<ProviderId>),
    /// The browser compared the answers.
    Compared(ConsensusSummary),
    /// A service was asked to.
    Asked {
        /// The request's generation.
        generation: u64,
    },
    /// The service answered, or the browser compared them when it did not.
    Answered {
        /// The request's generation.
        generation: u64,
        /// The comparison.
        summary: ConsensusSummary,
    },
    /// The user closed it.
    Closed,
}

impl ConsensusState {
    /// The transition function.
    pub fn apply(&mut self, event: ConsensusEvent) {
        *self = match (std::mem::take(self), event) {
            (_, ConsensusEvent::Changed(providers)) if providers.len() < 2 => Self::Hidden,
            (_, ConsensusEvent::Changed(providers)) => Self::Ready { providers },
            (
                Self::Loading {
                    providers,
                    generation,
                },
                ConsensusEvent::Answered {
                    generation: of,
                    summary,
                },
            ) if of == generation => Self::Open { providers, summary },
            // Of a request that is over, or overtaken; and nothing is compared while nothing is
            // shared.
            (was, ConsensusEvent::Answered { .. }) | (was @ Self::Hidden, _) => was,
            (
                Self::Ready { providers }
                | Self::Loading { providers, .. }
                | Self::Open { providers, .. },
                event,
            ) => match event {
                ConsensusEvent::Compared(summary) => Self::Open { providers, summary },
                ConsensusEvent::Asked { generation } => Self::Loading {
                    providers,
                    generation,
                },
                _ => Self::Ready { providers },
            },
        };
    }
}

/// The comparison of the AI squares on screen: what is shown of it ([`Consensus::state`]) and the
/// request that brings a service's.
#[derive(Debug, Default)]
pub struct Consensus {
    state: ConsensusState,
    /// The squares that share a question, and which of them have answered: while this is the
    /// same, so are the answers.
    squares: Vec<(u64, bool)>,
    /// The generation of the last request.
    generation: u64,
    /// The service that is comparing them, and the browser's own comparison, for when it fails.
    asked: Option<(AiConversation, ConsensusSummary)>,
}

impl Consensus {
    /// What is shown.
    pub fn state(&self) -> &ConsensusState {
        &self.state
    }

    /// Takes the squares on screen, whenever they or their conversations change. A comparison of
    /// others, or of fewer answers, is gone.
    pub fn look(&mut self, visible: &[AiSquare<'_>]) {
        let sharing = sharing(visible);
        let squares: Vec<_> = sharing
            .iter()
            .map(|s| (s.id, s.conversation.answer_to_query().is_some()))
            .collect();
        if squares != self.squares {
            self.squares = squares;
            self.asked = None;
            let providers = sharing.iter().map(|s| s.conversation.provider()).collect();
            self.state.apply(ConsensusEvent::Changed(providers));
        }
    }

    /// Shows the browser's own comparison. Returns whether there are two answers to compare.
    pub fn open(&mut self, visible: &[AiSquare<'_>]) -> bool {
        self.look(visible);
        let Some(summary) = compare(visible) else {
            return false;
        };
        self.asked = None;
        self.state.apply(ConsensusEvent::Compared(summary));
        true
    }

    /// Asks `service` ([`ProviderRegistry::ai`](crate::providers::ProviderRegistry::ai), unless
    /// the user names another) to compare the answers. The window sends what it returns, and gives
    /// [`Consensus::apply`] what the stream brings. When the service cannot be asked, the
    /// browser's own comparison is shown and says why. `None` too while there are no two answers.
    pub fn ask(
        &mut self,
        visible: &[AiSquare<'_>],
        service: AiService,
        secrets: &dyn SecretLookup,
    ) -> Option<Ask> {
        self.look(visible);
        let (own, prompt) = (compare(visible)?, consensus_prompt(visible)?);
        let mut conversation = AiConversation::after(service, self.generation);
        match conversation.ask(prompt, secrets) {
            Ok(ask) => {
                self.generation = ask.generation();
                self.asked = Some((conversation, own));
                self.state.apply(ConsensusEvent::Asked {
                    generation: self.generation,
                });
                Some(ask)
            }
            Err(refused) => {
                self.asked = None;
                self.state.apply(ConsensusEvent::Compared(ConsensusSummary {
                    instead: Some(refused.to_string()),
                    ..own
                }));
                None
            }
        }
    }

    /// Takes what the service's stream brought. Returns whether it takes more, as
    /// [`AiConversation::apply`] does.
    pub fn apply(&mut self, event: AiEvent) -> bool {
        let Some((conversation, _)) = &mut self.asked else {
            return false;
        };
        let more = conversation.apply(event);
        if conversation.exchange().streaming().is_some() {
            return more;
        }
        if let Some((conversation, own)) = self.asked.take() {
            let by = conversation.provider();
            let why = match conversation.exchange() {
                AiExchange::Failed { error, .. } => error.to_string(),
                _ => format!("{} did not answer with a comparison", by.name()),
            };
            let summary = conversation
                .answer_to_query()
                .and_then(|answer| read_comparison(answer, by))
                .unwrap_or(ConsensusSummary {
                    instead: Some(why),
                    ..own
                });
            self.state.apply(ConsensusEvent::Answered {
                generation: self.generation,
                summary,
            });
        }
        false
    }

    /// Closes the comparison, and stops the service.
    pub fn close(&mut self) {
        self.asked = None;
        self.state.apply(ConsensusEvent::Closed);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::ai::{AiError, Ending};
    use crate::providers::{ProviderRegistry, Secret};
    use ProviderId::{Claude, Gemini, Local};

    struct Keys;

    impl SecretLookup for Keys {
        fn secret(&self, name: &str) -> Option<Secret> {
            (name == "ANTHROPIC_API_KEY").then(|| Secret::new("key-1234"))
        }
    }

    fn square(id: u64, title: &str, text: &'static str) -> ScreenSquareSource<'static> {
        ScreenSquareSource::new(id, title, "https://a.test/x?token=1#y", move || text.into())
    }

    #[test]
    fn a_locked_square_is_never_read() {
        let read = Cell::new(0);
        let spy = |id, title: &str| {
            ScreenSquareSource::new(id, title, "", || {
                read.set(read.get() + 1);
                "secret".into()
            })
        };
        let squares = [
            spy(1, "Bank").locked(true),
            spy(2, "Mail").locked(true).muted(true),
        ];
        let snapshot = collect_screen_context(9, &squares);
        assert_eq!(snapshot.excluded_locked, ["Bank", "Mail"]);
        assert_eq!(
            snapshot,
            ScreenContextSnapshot {
                excluded_locked: snapshot.excluded_locked.clone(),
                ..Default::default()
            }
        );
        assert_eq!(
            build_highlight_prompt(&squares[0], "a passage of it"),
            Err(ContextRefused::SquareLocked)
        );
        // It is locked before the passage is looked at.
        assert_eq!(
            build_highlight_prompt(&squares[0], ""),
            Err(ContextRefused::SquareLocked)
        );
        assert!(!format!("{squares:?}").contains("secret"));
        assert_eq!(read.get(), 0);
        // One that is only left out is not read either, and one that is neither is, once.
        let muted = [spy(1, "News").muted(true)];
        assert_eq!(collect_screen_context(9, &muted).muted_titles, ["News"]);
        assert_eq!(read.get(), 0);
        assert_eq!(
            collect_screen_context(9, &[spy(1, "News")]).sources.len(),
            1
        );
        assert_eq!(read.get(), 1);
    }

    #[test]
    fn the_squares_beside_the_one_that_asks_are_read() {
        let squares = [
            square(1, "Hats", " a hat \n"),
            square(2, "Asks", "a question"),
            square(3, "Web", ""),
            square(4, " Two\n lines ", "a coat"),
        ];
        let snapshot = collect_screen_context(2, &squares);
        let read: Vec<_> = snapshot
            .sources
            .iter()
            .map(|s| (s.title.as_str(), s.url.as_str(), s.text.as_str()))
            .collect();
        // What signs the user in stays here.
        assert_eq!(
            read,
            [
                ("Hats", "https://a.test/x", "a hat"),
                ("Two lines", "https://a.test/x", "a coat"),
            ]
        );
        assert_eq!(snapshot.unread_titles, ["Web"]);
    }

    #[test]
    fn what_is_read_is_bounded_and_no_character_is_cut() {
        let long: &'static str = "a€".repeat(MAX_SQUARE_BYTES).leak();
        let squares: Vec<_> = (1..=6).map(|id| square(id, "T", long)).collect();
        let snapshot = collect_screen_context(9, &squares);
        let sizes: Vec<_> = snapshot.sources.iter().map(|s| s.text.len()).collect();
        assert!(snapshot.sources.iter().all(|s| long.starts_with(&s.text)));
        assert!(sizes.iter().all(|n| *n <= MAX_SQUARE_BYTES), "{sizes:?}");
        assert!(sizes[0] > MAX_SQUARE_BYTES - 4, "{sizes:?}");
        let all = sizes.iter().sum::<usize>();
        assert!(
            all <= MAX_SCREEN_BYTES && all > MAX_SCREEN_BYTES - 4,
            "{all}"
        );
        assert_eq!(sizes.len() + snapshot.unread_titles.len(), 6);
        // One with no room left for it is not read at all.
        let read = Cell::new(false);
        let mut squares = squares;
        squares.push(ScreenSquareSource::new(7, "Last", "", || {
            read.set(true);
            "a".into()
        }));
        assert_eq!(
            collect_screen_context(9, &squares)
                .unread_titles
                .last()
                .unwrap(),
            "Last"
        );
        assert!(!read.get());
    }

    #[test]
    fn a_passage_is_asked_about_with_where_it_is_from() {
        let source = square(1, "Hats", "never read for this");
        let prompt = build_highlight_prompt(&source, "  a\u{7} felt\n hat\u{0} ").unwrap();
        assert_eq!(prompt.question, "Explain the passage “a felt hat”");
        assert_eq!(
            prompt.sources,
            [PromptSource {
                title: "Hats".into(),
                url: "https://a.test/x".into(),
                text: "a felt\n hat".into(),
            }]
        );
        for short in ["", "abc", " a\0b\0c ", "\n\n\n\n\n"] {
            assert_eq!(
                build_highlight_prompt(&source, short),
                Err(ContextRefused::TooShort)
            );
        }
        assert!(build_highlight_prompt(&source, "abcd").is_ok());
        let long = "€".repeat(MAX_QUOTE_BYTES);
        let prompt = build_highlight_prompt(&source, &long).unwrap();
        assert_eq!(prompt.sources[0].text.len(), MAX_QUOTE_BYTES / 3 * 3);
        assert!(prompt.question.len() < MAX_TITLE_BYTES + 40);
    }

    #[test]
    fn a_page_s_text_is_what_it_shows() {
        let document = Document::new().title("T").blocks(ai::blocks(
            "# Hats\n\nA *felt* hat.\n\n- one\n- two\n\n| a | b |\n|--|--|\n| 1 | 2 |",
        ));
        let text = "Hats\n\nA felt hat.\n\none\ntwo\n\na\tb\n1\t2";
        assert_eq!(document_text(&document), text);
        assert_eq!(page_text(&PageOutput::Document(document.clone())), text);
        assert_eq!(page_text(&PageOutput::More(document.blocks)), text);
        // No more is made of it than is read.
        let long = Document::new().blocks((0..10_000).map(|_| DocBlock::text("a".repeat(100))));
        assert!(document_text(&long).len() < MAX_SQUARE_BYTES + 200);
    }

    /// A conversation with `id` that was asked `query`, and answered `answer` when it says
    /// anything.
    fn asked(id: ProviderId, query: &str, answer: &str) -> AiConversation {
        let mut c = AiConversation::new(service(id));
        let _ = c.ask(AiPrompt::new(query), &AnyKey);
        if !answer.is_empty() {
            let generation = c.exchange().streaming().unwrap();
            let text = answer.to_owned();
            c.apply(AiEvent::Text { generation, text });
            let ending = Ending::Whole;
            c.apply(AiEvent::Ended { generation, ending });
        }
        c
    }

    struct AnyKey;

    impl SecretLookup for AnyKey {
        fn secret(&self, _: &str) -> Option<Secret> {
            Some(Secret::new("key-1234"))
        }
    }

    fn service(id: ProviderId) -> AiService {
        ProviderRegistry::default().get(id).unwrap().ai().unwrap()
    }

    fn on_screen(conversations: &[AiConversation]) -> Vec<AiSquare<'_>> {
        conversations
            .iter()
            .zip(1..)
            .map(|(conversation, id)| AiSquare {
                id,
                locked: false,
                conversation,
            })
            .collect()
    }

    #[test]
    fn squares_that_were_asked_the_same_are_compared_by_their_words() {
        let all = [
            asked(
                Claude,
                "When is high tide?",
                "## Tides\n\nHigh tide is at noon today. It is 4.2 m high, e.g. at the pier.\n\n- Bring a hat.",
            ),
            asked(Local, "something else", "High tide is at noon today."),
            asked(
                Gemini,
                " when is  HIGH tide?",
                "Today, high tide is at noon. It is 4.5 m high, e.g. at the pier. Do not bring a hat.",
            ),
        ];
        let squares = on_screen(&all);
        let summary = compare(&squares).unwrap();
        assert_eq!(summary.shared, ["High tide is at noon today."]);
        let differing: Vec<_> = summary
            .differing
            .iter()
            .map(|d| (d.provider.unwrap(), d.text.as_str()))
            .collect();
        // The numbers differ, and the other says no: they are not the same for having the same
        // words.
        assert_eq!(
            differing,
            [
                (Claude, "It is 4.2 m high, e.g. at the pier."),
                (Gemini, "It is 4.5 m high, e.g. at the pier."),
                (Claude, "Bring a hat."),
                (Gemini, "Do not bring a hat."),
            ]
        );
        assert_eq!((summary.by, &summary.instead), (ComparedBy::Words, &None));
        assert_eq!(compare(&squares), Some(summary));
        // Not with one that is locked, or has not answered.
        let mut locked = squares.clone();
        locked[2].locked = true;
        assert_eq!(compare(&locked), None);
        assert_eq!(consensus_prompt(&locked), None);
        let waiting = [asked(Claude, "a", "b"), asked(Gemini, "a", "")];
        assert_eq!(compare(&on_screen(&waiting)), None);
        assert_eq!(consensus_prompt(&on_screen(&waiting)), None);
    }

    #[test]
    fn a_comparison_is_bounded_and_every_answer_has_its_part() {
        let many = |word: &str| -> String {
            (0..200)
                .map(|n| format!("- {word} {word}s item {n} {}\n", "long ".repeat(200)))
                .collect()
        };
        let all = [
            asked(Claude, "a", &many("hat")),
            asked(Gemini, "a", &many("coat")),
            asked(Local, "a", "Nothing."),
        ];
        let summary = compare(&on_screen(&all)).unwrap();
        assert_eq!(summary.shared, [""; 0]);
        assert_eq!(summary.differing.len(), MAX_SUMMARY_ENTRIES);
        assert!(
            summary
                .differing
                .iter()
                .all(|d| d.text.len() <= MAX_ENTRY_BYTES + '…'.len_utf8())
        );
        for id in [Claude, Gemini, Local] {
            assert!(summary.differing.iter().any(|d| d.provider == Some(id)));
        }
        let prompt = consensus_prompt(&on_screen(&all)).unwrap();
        assert!(prompt.sources.iter().map(|s| s.text.len()).sum::<usize>() <= MAX_SCREEN_BYTES);
        assert_eq!(prompt.sources[2].title, "Local");
        // And what a service makes of them.
        let long = format!("## Shared\n{}\n## Different\n{0}", many("hat"));
        let summary = read_comparison(&long, Claude).unwrap();
        assert_eq!(summary.shared.len(), MAX_SUMMARY_ENTRIES);
        assert_eq!(summary.differing.len(), MAX_SUMMARY_ENTRIES);
        assert!(summary.shared[0].len() <= MAX_ENTRY_BYTES + '…'.len_utf8());
    }

    #[test]
    fn the_state_moves_only_as_it_says() {
        use ConsensusEvent::{Answered, Asked, Changed, Closed, Compared};
        let summary = |text: &str| ConsensusSummary {
            shared: vec![text.into()],
            differing: vec![],
            by: ComparedBy::Words,
            instead: None,
        };
        let two = vec![Claude, Gemini];
        let answered = |generation, text: &str| Answered {
            generation,
            summary: summary(text),
        };
        let ready = ConsensusState::Ready {
            providers: two.clone(),
        };
        let loading = |generation| ConsensusState::Loading {
            providers: two.clone(),
            generation,
        };
        let open = |text: &str| ConsensusState::Open {
            providers: two.clone(),
            summary: summary(text),
        };
        let mut state = ConsensusState::default();
        for (event, then) in [
            // Nothing is compared while nothing is shared.
            (Changed(vec![Claude]), ConsensusState::Hidden),
            (Compared(summary("a")), ConsensusState::Hidden),
            (Asked { generation: 1 }, ConsensusState::Hidden),
            (Closed, ConsensusState::Hidden),
            (Changed(two.clone()), ready.clone()),
            (answered(1, "late"), ready.clone()),
            (Compared(summary("a")), open("a")),
            (Asked { generation: 2 }, loading(2)),
            // Of the request before.
            (answered(1, "late"), loading(2)),
            (answered(2, "b"), open("b")),
            (answered(2, "again"), open("b")),
            (Closed, ready.clone()),
            (Asked { generation: 3 }, loading(3)),
            (Closed, ready.clone()),
            (answered(3, "late"), ready.clone()),
            (Compared(summary("a")), open("a")),
            // Other squares: what was said of the last is gone.
            (Changed(two.clone()), ready),
            (Changed(vec![]), ConsensusState::Hidden),
        ] {
            let was = state.clone();
            state.apply(event.clone());
            assert_eq!(state, then, "{event:?} from {was:?}");
        }
    }

    fn brings(consensus: &mut Consensus, generation: u64, text: &str) {
        let text = text.to_owned();
        assert!(consensus.apply(AiEvent::Text { generation, text }));
        let ending = Ending::Whole;
        assert!(!consensus.apply(AiEvent::Ended { generation, ending }));
    }

    fn shown(consensus: &Consensus) -> &ConsensusSummary {
        match consensus.state() {
            ConsensusState::Open { summary, .. } => summary,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_service_compares_the_answers_and_the_browser_when_it_does_not() {
        let all = [
            asked(Gemini, "a", "It is so."),
            asked(Local, "a", "It is so. Or not."),
        ];
        let squares = on_screen(&all);
        let mut c = Consensus::default();
        let n = c
            .ask(&squares, service(Claude), &Keys)
            .unwrap()
            .generation();
        assert!(
            matches!(c.state(), ConsensusState::Loading { generation, .. } if *generation == n)
        );
        brings(
            &mut c,
            n,
            "## Shared\n\n- It is **so**.\n- Yes: it is\n\n## Different\n- Local: or not\n- Neither says why.\n",
        );
        assert_eq!(
            shown(&c),
            &ConsensusSummary {
                shared: vec!["It is so.".into(), "Yes: it is".into()],
                differing: vec![
                    Difference {
                        provider: Some(Local),
                        text: "or not".into()
                    },
                    Difference {
                        provider: None,
                        text: "Neither says why.".into()
                    },
                ],
                by: ComparedBy::Provider(Claude),
                instead: None,
            }
        );
        let own = |why: &str| ConsensusSummary {
            instead: Some(why.into()),
            ..compare(&squares).unwrap()
        };
        // It does not keep to the form.
        let later = c
            .ask(&squares, service(Claude), &Keys)
            .unwrap()
            .generation();
        assert!(later > n);
        assert!(!c.apply(AiEvent::Text {
            generation: n,
            text: "late".into()
        }));
        brings(&mut c, later, "They agree.");
        assert_eq!(shown(&c), &own("Claude did not answer with a comparison"));
        // It fails.
        let n = c
            .ask(&squares, service(Claude), &Keys)
            .unwrap()
            .generation();
        assert!(!c.apply(AiEvent::Failed {
            generation: n,
            error: AiError::Cut
        }));
        assert_eq!(shown(&c), &own("the answer stopped before its end"));
        // It has no key.
        assert!(c.ask(&squares, service(Gemini), &Keys).is_none());
        assert_eq!(shown(&c), &own("Gemini needs a key: set GEMINI_API_KEY"));
    }

    #[test]
    fn a_comparison_of_other_squares_is_gone() {
        let mut all = [
            asked(Gemini, "a", "It is so."),
            asked(Local, "a", "It is so."),
            asked(Claude, "a", ""),
        ];
        let mut c = Consensus::default();
        let ready = |providers: &[ProviderId]| ConsensusState::Ready {
            providers: providers.to_vec(),
        };
        c.look(&on_screen(&all[..1]));
        assert_eq!(c.state(), &ConsensusState::Hidden);
        assert!(!c.open(&on_screen(&all[..1])));
        assert!(c.open(&on_screen(&all[..2])));
        // The same squares: it stays.
        c.look(&on_screen(&all[..2]));
        assert_eq!(shown(&c).shared, ["It is so."]);
        // One more, which then answers.
        c.look(&on_screen(&all));
        assert_eq!(c.state(), &ready(&[Gemini, Local, Claude]));
        assert!(c.open(&on_screen(&all)));
        all[2] = asked(Claude, "a", "It is not.");
        c.look(&on_screen(&all));
        assert_eq!(c.state(), &ready(&[Gemini, Local, Claude]));
        // A service that compares them is given up with them, and when it is closed.
        let n = c
            .ask(&on_screen(&all), service(Local), &Keys)
            .unwrap()
            .generation();
        let mut locked = on_screen(&all);
        locked[0].locked = true;
        c.look(&locked);
        assert_eq!(c.state(), &ready(&[Local, Claude]));
        let late = AiEvent::Ended {
            generation: n,
            ending: Ending::Whole,
        };
        assert!(!c.apply(late.clone()));
        assert_eq!(c.state(), &ready(&[Local, Claude]));
        assert!(c.ask(&locked, service(Local), &Keys).is_some());
        c.close();
        assert!(!c.apply(late));
        assert_eq!(c.state(), &ready(&[Local, Claude]));
    }
}
