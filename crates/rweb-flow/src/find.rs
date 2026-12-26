//! Find: substring search over the blocks' raw UTF-8 with `memchr::memmem`.
//!
//! # What matches
//!
//! Every occurrence of the query in a block's flattened text ([`crate::flat`]), overlapping
//! ones included ("aa" occurs three times in "aaaa", at 0, 1 and 2), in document order. A
//! match never spans two blocks; it can span inline style runs, and segments of one block
//! only if the query contains the `\n` that separates them.
//!
//! [`CaseMode`] says what "the same" means:
//!
//! - [`CaseMode::Sensitive`]: the same bytes.
//! - [`CaseMode::AsciiInsensitive`]: the same bytes after mapping `A`..`Z` to `a`..`z`; every
//!   other byte (all non-ASCII text) must be identical.
//! - [`CaseMode::UnicodeInsensitive`]: the same characters after replacing each character
//!   of both texts by its Unicode lowercase mapping (`char::to_lowercase`, the full default
//!   mapping, so `İ` becomes `i̇`). This is lowercasing, not case folding: `ß` does not match
//!   `ss`, and final `ς` does not match `σ`. A match starts and ends on character boundaries
//!   of the original text.
//!
//! The description of an image is not searched: the image is drawn over it, so a match there would be
//! one that nobody sees. Nor is it once the image is known not to load, for what is found is not to
//! change with that.
//!
//! At most [`MAX_MATCHES`] are kept, the first there are.
//!
//! # State
//!
//! [`Finder`] holds the find state ([`FindState`]): idle, a query whose results are pending,
//! or a query with its matches and current match. Starting a query bumps a generation and
//! returns a [`FindTicket`]; [`search`] is a pure function of the document and the ticket, so
//! it can run anywhere (inline, in chunks, on another thread); [`Finder::apply`] accepts
//! results only for the newest ticket, so a slow search for an older query never replaces a
//! newer one's results. When the query grows (the new one starts with the old one, same case
//! mode, same document), the ticket carries the old matches and [`search`] only re-checks their
//! starts: every occurrence of the longer query starts where the shorter one occurred. Two times that
//! is not so, and it searches again: when the matches are not all there are, and when the longer query
//! goes on inside of what is one character in the text (`i` is no match of `İ`, and `i̇` is).
//!
//! Results come without a current match: whoever goes to one says which ([`Finder::go_to`],
//! [`Finder::step`]), so matches can also be marked and nothing more. Where the last one gone to begins
//! is known on ([`Finder::place`]) when the query changes or is cleared, so that who types a word can
//! go on from where its first letters are.
//!
//! A document that changes is searched again. One that grows at its end keeps what was found in it:
//! [`Finder::grow`] adds the matches of the new blocks. After any other change ([`Finder::remap`]) the
//! current match is the same one if its block stayed, and none otherwise. A query that was still
//! pending then has a new ticket, over all of the document.

use core::ops::Range;

use memchr::memmem;

use crate::flat::{DocIndex, FlatBlock, SegmentKind, moved_block, unicode_folded};
use crate::selection::DocPos;

/// How many matches of a query are kept in one document, and in one page of a caller that searches
/// texts of its own ([`search_text`]). One letter can be found more often than there is any use for, and
/// who wrote the text decides how often.
pub const MAX_MATCHES: usize = 100_000;

/// Whether there may be more matches than the `found` ones, after the last of them: as many were found as
/// are kept.
pub fn may_be_more(found: usize) -> bool {
    found >= MAX_MATCHES
}

/// What counts as the same text. See the module documentation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum CaseMode {
    /// Byte for byte.
    #[default]
    Sensitive,
    /// ASCII letters regardless of case.
    AsciiInsensitive,
    /// Characters by their lowercase mapping.
    UnicodeInsensitive,
}

/// Find options.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FindOptions {
    /// The case mode.
    pub case: CaseMode,
}

/// One match: a block and a byte range of its text.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FindMatch {
    /// The block.
    pub block: usize,
    /// The bytes.
    pub range: Range<u32>,
}

impl FindMatch {
    /// Where it begins.
    pub fn start(&self) -> DocPos {
        DocPos::new(self.block, self.range.start)
    }
}

/// A query to run, from [`Finder::begin`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindTicket {
    /// The query.
    pub query: String,
    /// The options.
    pub options: FindOptions,
    /// The finder's generation when it was made.
    pub generation: u64,
    /// The document generation it searches.
    pub document: u64,
    /// The matches of a shorter query this one extends, to re-check instead of searching.
    pub refine: Option<Vec<FindMatch>>,
}

/// What [`search`] found for a ticket.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindResults {
    /// The ticket's generation.
    pub generation: u64,
    /// The ticket's document generation.
    pub document: u64,
    /// The matches, in document order, [`MAX_MATCHES`] at most.
    pub matches: Vec<FindMatch>,
    /// Whether they came from re-checking a shorter query's matches.
    pub refined: bool,
}

/// The find state. See the module documentation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FindState {
    /// No query.
    #[default]
    Idle,
    /// A query whose results have not arrived; the previous results stay shown.
    Pending {
        /// The ticket.
        ticket: FindTicket,
        /// The previous matches, still highlighted.
        shown: Vec<FindMatch>,
    },
    /// A query and its matches.
    Ready {
        /// The query.
        query: String,
        /// The options.
        options: FindOptions,
        /// The document generation searched.
        document: u64,
        /// The matches, in document order, [`MAX_MATCHES`] at most.
        matches: Vec<FindMatch>,
        /// The current match: none until one is gone to.
        current: Option<usize>,
    },
}

/// Results that arrived for a ticket that is no longer the newest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stale;

/// The find state and its generation. See the module documentation.
#[derive(Clone, Debug, Default)]
pub struct Finder {
    generation: u64,
    state: FindState,
    /// Where the last match gone to begins, once it is not the current one because its query is not
    /// the one searched for any more.
    left: Option<DocPos>,
}

impl Finder {
    /// An idle finder.
    pub fn new() -> Self {
        Self::default()
    }

    /// The state.
    pub fn state(&self) -> &FindState {
        &self.state
    }

    /// Changes with every query that is started or cleared.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The matches shown (the pending query's predecessor's while it runs).
    pub fn matches(&self) -> &[FindMatch] {
        match &self.state {
            FindState::Idle => &[],
            FindState::Pending { shown, .. } => shown,
            FindState::Ready { matches, .. } => matches,
        }
    }

    /// The current match.
    pub fn current(&self) -> Option<usize> {
        match &self.state {
            FindState::Ready { current, .. } => *current,
            _ => None,
        }
    }

    /// Where the last match gone to begins: the current one, or that of a query before this one while
    /// none was gone to since. None once the current match was let go of ([`Finder::go_to`]).
    pub fn place(&self) -> Option<DocPos> {
        let current = self.current().and_then(|c| self.matches().get(c));
        current.map(FindMatch::start).or(self.left)
    }

    /// The active query and options (pending or ready).
    pub fn query(&self) -> Option<(&str, FindOptions)> {
        match &self.state {
            FindState::Idle => None,
            FindState::Pending { ticket, .. } => Some((&ticket.query, ticket.options)),
            FindState::Ready { query, options, .. } => Some((query, *options)),
        }
    }

    /// Starts `query` over document generation `document`; the previous results stay shown
    /// until [`Finder::apply`] takes this ticket's. An empty query goes idle (and returns
    /// `None`).
    pub fn begin(
        &mut self,
        query: &str,
        options: FindOptions,
        document: u64,
    ) -> Option<FindTicket> {
        if query.is_empty() {
            self.clear();
            return None;
        }
        self.generation += 1;
        self.left = self.place();
        let (refine, shown) = match &self.state {
            FindState::Ready {
                query: old,
                options: old_options,
                document: old_document,
                matches,
                ..
            } => {
                let added = query.strip_prefix(old.as_str());
                let refine = (*old_options == options
                    && *old_document == document
                    && added.is_some_and(|added| begins_a_character(added, options.case))
                    && !may_be_more(matches.len()))
                .then(|| matches.clone());
                (refine, matches.clone())
            }
            FindState::Pending { shown, .. } => (None, shown.clone()),
            FindState::Idle => (None, Vec::new()),
        };
        let ticket = FindTicket {
            query: query.to_owned(),
            options,
            generation: self.generation,
            document,
            refine,
        };
        self.state = FindState::Pending {
            ticket: ticket.clone(),
            shown,
        };
        Some(ticket)
    }

    /// Takes the results of the newest ticket; results of any other are [`Stale`] and change
    /// nothing. None of the matches is the current one.
    pub fn apply(&mut self, results: FindResults) -> Result<(), Stale> {
        let FindState::Pending { ticket, .. } = &self.state else {
            return Err(Stale);
        };
        if results.generation != self.generation || ticket.generation != results.generation {
            return Err(Stale);
        }
        self.state = FindState::Ready {
            query: ticket.query.clone(),
            options: ticket.options,
            document: results.document,
            matches: results.matches,
            current: None,
        };
        Ok(())
    }

    /// The document grew: `index` has new blocks from `from` on, and `document` is its new
    /// generation. A query with its matches finds those in the new blocks too, and its current
    /// match stays what it was. For one whose results are pending, the ticket to run in its place.
    pub fn grow(&mut self, index: &DocIndex, from: usize, document: u64) -> Option<FindTicket> {
        match &mut self.state {
            FindState::Idle => None,
            FindState::Ready {
                query,
                options,
                document: searched,
                matches,
                ..
            } => {
                search_blocks(index, from, query, options.case, matches);
                *searched = document;
                None
            }
            FindState::Pending { ticket, .. } => {
                let (query, options) = (ticket.query.clone(), ticket.options);
                self.begin(&query, options, document)
            }
        }
    }

    /// The document changed: blocks `old` were replaced by `new_len` others, `index` is what it has
    /// now, and `document` is its new generation. A query with its matches is searched for again, and
    /// its current match stays the same one; there is none if its block was one of those replaced. For
    /// a query whose results are pending, the ticket to run in its place.
    pub fn remap(
        &mut self,
        index: &DocIndex,
        old: Range<usize>,
        new_len: usize,
        document: u64,
    ) -> Option<FindTicket> {
        self.left = self.left.and_then(|at| {
            let block = moved_block(at.block, &old, new_len)?;
            Some(DocPos::new(block, at.offset))
        });
        match &mut self.state {
            FindState::Idle => None,
            FindState::Ready {
                query,
                options,
                document: searched,
                matches,
                current,
            } => {
                let kept = current.take().and_then(|c| {
                    let m = matches.get(c)?;
                    let block = moved_block(m.block, &old, new_len)?;
                    Some(DocPos::new(block, m.range.start))
                });
                matches.clear();
                search_blocks(index, 0, query, options.case, matches);
                *current =
                    kept.and_then(|at| matches.binary_search_by_key(&at, FindMatch::start).ok());
                *searched = document;
                None
            }
            FindState::Pending { ticket, .. } => {
                let (query, options) = (ticket.query.clone(), ticket.options);
                self.begin(&query, options, document)
            }
        }
    }

    /// The first match that begins at `from` or after it.
    pub fn first_from(&self, from: DocPos) -> Option<usize> {
        let matches = self.matches();
        let at = matches.partition_point(|m| m.start() < from);
        (at < matches.len()).then_some(at)
    }

    /// Which matches are in `block`.
    pub fn matches_in(&self, block: usize) -> Range<usize> {
        let matches = self.matches();
        let from = matches.partition_point(|m| m.block < block);
        from..from + matches[from..].partition_point(|m| m.block == block)
    }

    /// Makes match `to` the current one: none is with `None`, or when there is no such match, and there
    /// is no [`place`](Finder::place) to go on from then. While results are pending there is none to go
    /// to.
    pub fn go_to(&mut self, to: Option<usize>) {
        if let FindState::Ready {
            matches, current, ..
        } = &mut self.state
        {
            *current = to.filter(|n| *n < matches.len());
            self.left = None;
        } else if to.is_none() {
            self.left = None;
        }
    }

    /// Moves the current match forward (or back), wrapping around; returns it.
    pub fn step(&mut self, forward: bool) -> Option<usize> {
        let FindState::Ready {
            matches, current, ..
        } = &mut self.state
        else {
            return None;
        };
        if matches.is_empty() {
            return None;
        }
        let n = matches.len();
        let next = match (*current, forward) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(c), true) => (c + 1) % n,
            (Some(c), false) => (c + n - 1) % n,
        };
        *current = Some(next);
        self.left = None;
        Some(next)
    }

    /// Clears the query.
    pub fn clear(&mut self) {
        self.generation += 1;
        self.left = self.place();
        self.state = FindState::Idle;
    }
}

/// Whether `added` is something at the end of a query whose matches are among those of the query without
/// it. It is not when there is nothing of it, nor where the text can have the end of that and the
/// beginning of this in one character, whose lowercase is several: only `İ` is such a one.
fn begins_a_character(added: &str, mode: CaseMode) -> bool {
    !added.is_empty() && !(mode == CaseMode::UnicodeInsensitive && added.starts_with('\u{307}'))
}

/// Lowercases each character (the haystack side of [`CaseMode::UnicodeInsensitive`]).
fn unicode_lower(s: &str) -> String {
    s.chars().flat_map(char::to_lowercase).collect()
}

fn next_char(text: &str, at: usize) -> usize {
    text[at..]
        .chars()
        .next()
        .map_or(at + 1, |c| at + c.len_utf8())
}

/// Every occurrence (overlapping) of `needle` in `hay`, as byte starts.
fn occurrences<'t>(hay: &'t str, needle: &'t str) -> impl Iterator<Item = usize> + 't {
    let finder = memmem::Finder::new(needle.as_bytes());
    let mut pos = 0;
    core::iter::from_fn(move || {
        let at = pos + finder.find(hay.as_bytes().get(pos..)?)?;
        pos = next_char(hay, at);
        Some(at)
    })
}

/// A text as it is searched in [`CaseMode::UnicodeInsensitive`]: `hay` has every character of one of
/// `len` bytes by its lowercase, and `map` where each byte of that came from. The matches of `needle`.
fn occurrences_folded<'t>(
    (hay, map): (&'t str, &'t [u32]),
    len: usize,
    needle: &'t str,
) -> impl Iterator<Item = Range<u32>> + 't {
    let original = move |i: usize| -> Option<u32> {
        // A folded offset is a character boundary of the original text when it starts the expansion
        // of a character.
        if i == hay.len() {
            Some(len as u32)
        } else if i == 0 || map[i] != map[i - 1] {
            Some(map[i])
        } else {
            None
        }
    };
    occurrences(hay, needle).filter_map(move |at| Some(original(at)?..original(at + needle.len())?))
}

/// The matches in one block.
fn search_block<'t>(
    block: &'t FlatBlock,
    needle: &'t str,
    mode: CaseMode,
) -> Box<dyn Iterator<Item = Range<u32>> + 't> {
    let bytes = |at: usize| at as u32..(at + needle.len()) as u32;
    let found: Box<dyn Iterator<Item = Range<u32>>> = match mode {
        CaseMode::Sensitive => Box::new(occurrences(&block.text, needle).map(bytes)),
        CaseMode::AsciiInsensitive => {
            Box::new(occurrences(block.ascii_folded(), needle).map(bytes))
        }
        CaseMode::UnicodeInsensitive => Box::new(occurrences_folded(
            block.unicode_folded(),
            block.text.len(),
            needle,
        )),
    };
    Box::new(found.filter(|range| !describes_an_image(block, range)))
}

/// Whether `range` of the block's text has something of the description of an image in it.
fn describes_an_image(block: &FlatBlock, range: &Range<u32>) -> bool {
    let from = (block.segments).partition_point(|s| s.range.end <= range.start);
    let mut meets = (block.segments[from..].iter()).take_while(|s| s.range.start < range.end);
    meets.any(|s| matches!(s.kind, SegmentKind::ImageAlt { .. }))
}

/// Every occurrence of `query` in `text` by the rules of this module, in order, and at most `max` of
/// them: for a caller whose texts are no document. None of an empty query.
pub fn search_text(text: &str, query: &str, options: FindOptions, max: usize) -> Vec<Range<u32>> {
    let needle = folded(query, options.case);
    if needle.is_empty() {
        return Vec::new();
    }
    let bytes = |at: usize| at as u32..(at + needle.len()) as u32;
    match options.case {
        CaseMode::Sensitive => occurrences(text, &needle).map(bytes).take(max).collect(),
        CaseMode::AsciiInsensitive => {
            let hay = text.to_ascii_lowercase();
            occurrences(&hay, &needle).map(bytes).take(max).collect()
        }
        CaseMode::UnicodeInsensitive => {
            let (hay, map) = unicode_folded(text);
            let found = occurrences_folded((&hay, &map), text.len(), &needle);
            found.take(max).collect()
        }
    }
}

fn matches_at(block: &FlatBlock, needle: &str, mode: CaseMode, start: u32) -> Option<Range<u32>> {
    let s = start as usize;
    match mode {
        CaseMode::Sensitive => block.text.as_bytes()[s..]
            .starts_with(needle.as_bytes())
            .then(|| start..start + needle.len() as u32),
        CaseMode::AsciiInsensitive => block.ascii_folded().as_bytes()[s..]
            .starts_with(needle.as_bytes())
            .then(|| start..start + needle.len() as u32),
        CaseMode::UnicodeInsensitive => {
            // Fold forward from `start` until the needle is consumed.
            let mut folded = String::new();
            for (i, c) in block.text[s..].char_indices() {
                folded.extend(c.to_lowercase());
                if folded.len() >= needle.len() {
                    return (folded == needle).then(|| start..(s + i + c.len_utf8()) as u32);
                }
                if !needle.starts_with(folded.as_str()) {
                    return None;
                }
            }
            None
        }
    }
}

/// `query` as [`search_block`] and [`matches_at`] take it.
fn folded(query: &str, mode: CaseMode) -> String {
    match mode {
        CaseMode::Sensitive => query.to_owned(),
        CaseMode::AsciiInsensitive => query.to_ascii_lowercase(),
        CaseMode::UnicodeInsensitive => unicode_lower(query),
    }
}

/// Adds the matches of `query` in the blocks from `from` on to `matches`, in document order, until there
/// are [`MAX_MATCHES`].
fn search_blocks(
    index: &DocIndex,
    from: usize,
    query: &str,
    mode: CaseMode,
    matches: &mut Vec<FindMatch>,
) {
    let needle = folded(query, mode);
    if needle.is_empty() {
        return;
    }
    for (block, text) in index.blocks.iter().enumerate().skip(from) {
        let room = MAX_MATCHES.saturating_sub(matches.len());
        if room == 0 {
            break;
        }
        let found = search_block(text, &needle, mode).take(room);
        matches.extend(found.map(|range| FindMatch { block, range }));
    }
}

/// Runs `ticket` over `index`. See the module documentation.
pub fn search(index: &DocIndex, ticket: &FindTicket) -> FindResults {
    let mode = ticket.options.case;
    let mut matches = Vec::new();
    if let Some(candidates) = &ticket.refine {
        let needle = folded(&ticket.query, mode);
        for m in candidates {
            if let Some(block) = index.blocks.get(m.block)
                && let Some(r) = matches_at(block, &needle, mode, m.range.start)
                && !describes_an_image(block, &r)
            {
                matches.push(FindMatch {
                    block: m.block,
                    range: r,
                });
            }
        }
    } else {
        search_blocks(index, 0, &ticket.query, mode, &mut matches);
    }
    FindResults {
        generation: ticket.generation,
        document: ticket.document,
        matches,
        refined: ticket.refine.is_some(),
    }
}
