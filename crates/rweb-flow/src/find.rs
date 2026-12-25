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
//! # State
//!
//! [`Finder`] holds the find state ([`FindState`]): idle, a query whose results are pending,
//! or a query with its matches and current match. Starting a query bumps a generation and
//! returns a [`FindTicket`]; [`search`] is a pure function of the document and the ticket, so
//! it can run anywhere (inline, in chunks, on another thread); [`Finder::apply`] accepts
//! results only for the newest ticket, so a slow search for an older query never replaces a
//! newer one's results. When the query grows (the new one starts with the old one, same case
//! mode, same document), the ticket carries the old matches and [`search`] only re-checks their
//! starts: every occurrence of the longer query starts where the shorter one occurred.
//!
//! Results come without a current match: whoever goes to one says which ([`Finder::go_to`],
//! [`Finder::step`]), so matches can also be marked and nothing more.
//!
//! A document that changes is searched again. One that grows at its end keeps what was found in it:
//! [`Finder::grow`] adds the matches of the new blocks. After any other change ([`Finder::remap`]) the
//! current match is the same one if its block stayed, and none otherwise. A query that was still
//! pending then has a new ticket, over all of the document.

use core::ops::Range;

use memchr::memmem;

use crate::flat::{DocIndex, FlatBlock, moved_block};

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
    /// The matches, in document order.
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
        /// The matches, in document order.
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
        self.generation += 1;
        if query.is_empty() {
            self.state = FindState::Idle;
            return None;
        }
        let (refine, shown) = match &self.state {
            FindState::Ready {
                query: old,
                options: old_options,
                document: old_document,
                matches,
                ..
            } => {
                let refine = (*old_options == options
                    && *old_document == document
                    && query.len() > old.len()
                    && query.starts_with(old.as_str()))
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
                    Some((block, m.range.start))
                });
                matches.clear();
                search_blocks(index, 0, query, options.case, matches);
                *current = kept.and_then(|at| {
                    let found = matches.binary_search_by_key(&at, |m| (m.block, m.range.start));
                    found.ok()
                });
                *searched = document;
                None
            }
            FindState::Pending { ticket, .. } => {
                let (query, options) = (ticket.query.clone(), ticket.options);
                self.begin(&query, options, document)
            }
        }
    }

    /// The first match at or after block `from`, or else the first of all.
    pub fn first_from(&self, from: usize) -> Option<usize> {
        let matches = self.matches();
        let at = matches.partition_point(|m| m.block < from);
        (!matches.is_empty()).then(|| at % matches.len())
    }

    /// Makes match `to` the current one: none is with `None`, or when there is no such match. While
    /// results are pending there is none to go to.
    pub fn go_to(&mut self, to: Option<usize>) {
        if let FindState::Ready {
            matches, current, ..
        } = &mut self.state
        {
            *current = to.filter(|n| *n < matches.len());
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
        Some(next)
    }

    /// Clears the query.
    pub fn clear(&mut self) {
        self.generation += 1;
        self.state = FindState::Idle;
    }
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
fn occurrences(
    hay: &str,
    finder: &memmem::Finder<'_>,
    needle_len: usize,
    mut f: impl FnMut(usize),
) {
    let mut pos = 0;
    while pos + needle_len <= hay.len() {
        let Some(i) = finder.find(&hay.as_bytes()[pos..]) else {
            break;
        };
        let at = pos + i;
        f(at);
        pos = next_char(hay, at);
    }
}

/// The matches in one block.
fn search_block(block: &FlatBlock, needle: &str, mode: CaseMode, out: &mut Vec<Range<u32>>) {
    match mode {
        CaseMode::Sensitive | CaseMode::AsciiInsensitive => {
            let hay = if mode == CaseMode::Sensitive {
                block.text.as_str()
            } else {
                block.ascii_folded()
            };
            let finder = memmem::Finder::new(needle.as_bytes());
            occurrences(hay, &finder, needle.len(), |at| {
                out.push(at as u32..(at + needle.len()) as u32);
            });
        }
        CaseMode::UnicodeInsensitive => {
            let (hay, map) = block.unicode_folded();
            let finder = memmem::Finder::new(needle.as_bytes());
            let original = |i: usize| -> Option<u32> {
                // A folded offset is a character boundary of the original text when it starts
                // the expansion of a character.
                if i == hay.len() {
                    Some(block.text.len() as u32)
                } else if i == 0 || map[i] != map[i - 1] {
                    Some(map[i])
                } else {
                    None
                }
            };
            occurrences(hay, &finder, needle.len(), |at| {
                if let (Some(s), Some(e)) = (original(at), original(at + needle.len())) {
                    out.push(s..e);
                }
            });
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

/// Adds the matches of `query` in the blocks from `from` on to `matches`, in document order.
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
    let mut ranges = Vec::new();
    for (block, text) in index.blocks.iter().enumerate().skip(from) {
        ranges.clear();
        search_block(text, &needle, mode, &mut ranges);
        matches.extend(ranges.drain(..).map(|range| FindMatch { block, range }));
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
