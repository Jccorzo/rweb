//! Find through the stage: one query, and what was found of it in each of the squares on screen
//! ([`StageFind`], moved by [`StageFind::apply`]).
//!
//! In a document the matching, highlighting and scrolling are the document view's
//! (`rweb_flow`'s find). The view tree of an interactive page is searched here ([`find_in_page`]),
//! by the same rules as a document: a match is within one text the page shows, over the runs of a
//! paragraph, and no more than [`MAX_MATCHES`] are kept. What was found in it and where find is in that
//! ([`PageFind`]) the window marks and scrolls to. An HTML page and a scene are not searched.
//!
//! What was found in a square is kept with what the square showed then ([`Revision`]). Whether
//! that still counts is not kept but seen when it is read, by what the squares on screen show at
//! the time: of one that shows something else since, or is not on screen, it does not. The squares
//! left are the ones to search ([`StageFind::to_search`]), and what comes of a search that is not
//! one of these any more, of an older query or an older page, is dropped. So find goes on through
//! whatever comes on the stage, until the user closes it. The window's find is
//! [`crate::tabs::Tabs`]'s, which knows what the squares show.
//!
//! Of all matches one at most is the current one: the last that was gone to. To the next goes
//! [`StageFind::step`], through the squares in their order and round. In a square that has none it says
//! only that ([`StepTo::FromHere`]): where the reader is in a page is its window's to know.
//!
//! What the user is told is worked out here too, for the whole stage ([`StageHits`]) and for each
//! square ([`Searched::label`]), a square that find has to leave out among them: nobody is to take a
//! page that was not searched for one without a hit. To the user a match is a hit. Where as many were
//! found in a page as are kept there may be more, and a number that this is about says so with a `+`: it is
//! that or more. Who has it read out hears it once they have stopped typing ([`HitsTold`]).

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;
use std::time::{Duration, Instant};

use rweb_flow::find::{CaseMode, FindOptions, MAX_MATCHES, may_be_more, search_text};
use rweb_flow::flow::FindSummary;
use rweb_view::NodeId;

use crate::page::PageFrame;
use crate::tab::Revision;
use crate::web::TabKey;

/// What counts as the same text in a find through the stage: characters whatever their case, in
/// documents ([`rweb_flow`]'s find takes this) and in the view trees of pages.
pub const STAGE_FIND: FindOptions = FindOptions {
    case: CaseMode::UnicodeInsensitive,
};

/// A find through the squares on screen. What it is asked takes these squares, each with what it
/// shows now ([`crate::tab::BrowserTab::revision`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum StageFind {
    /// Not shown.
    #[default]
    Closed,
    /// Shown.
    Open {
        /// The query.
        query: String,
        /// What came of searching each square for it, and what the square showed then. One at most
        /// has a current match.
        per_tab: BTreeMap<TabKey, (Revision, Searched)>,
        /// The square of the last match gone to, for this query.
        at: Option<TabKey>,
    },
}

/// What came of searching a square.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Searched {
    /// This was found in its page.
    Found(FindSummary),
    /// It shows a page that cannot be searched.
    LeftOut(NotSearched),
    /// It shows no page: none was opened, none came yet, or none could be shown.
    NoPage,
}

/// A page that find leaves out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotSearched {
    /// An HTML page: what it says is the web view's to know.
    HtmlPage,
    /// A 3D scene, which has no text.
    Scene,
}

impl Searched {
    /// What was found, if it was searched.
    pub fn found(self) -> Option<FindSummary> {
        match self {
            Self::Found(found) => Some(found),
            Self::LeftOut(_) | Self::NoPage => None,
        }
    }

    /// Whether the current match is in it.
    pub fn is_current(self) -> bool {
        self.found().is_some_and(|found| found.current.is_some())
    }

    /// What the square says of it: `2 of 3` where the current match is in it, `3 hits` where it is
    /// not, `not searched` where it is left out, and nothing where there is no page.
    pub fn label(self) -> Option<String> {
        match self {
            Self::Found(FindSummary { matches, current }) => Some(match current {
                Some(n) => format!("{} of {}", n + 1, number(matches, may_be_more(matches))),
                None => hits(matches, may_be_more(matches)),
            }),
            Self::LeftOut(_) => Some("not searched".into()),
            Self::NoPage => None,
        }
    }
}

/// A square to search ([`StageFind::to_search`]). What came of it goes back with it
/// ([`StageFindEvent::Summary`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageSearch {
    /// The square.
    pub tab: TabKey,
    /// What for.
    pub query: String,
    /// What it showed when it was to be searched.
    pub revision: Revision,
}

/// Which match of a square a step goes to ([`StageFind::step`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepTo {
    /// This one of its matches.
    Match(usize),
    /// The next (or the previous) one from where the reader is: none of its matches is the current one.
    FromHere,
}

/// What moves a find through the stage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StageFindEvent {
    /// Show it (keeping the query if it is shown).
    Open,
    /// The query changed: every square is to be searched for it.
    Query(String),
    /// A square was searched.
    Summary {
        /// Which, and for what.
        search: StageSearch,
        /// What came of it.
        searched: Searched,
    },
    /// Close it.
    Close,
}

impl StageFind {
    /// The transition function, while the squares on screen are `shown`.
    pub fn apply(&mut self, event: StageFindEvent, shown: &[(TabKey, Revision)]) {
        match (&mut *self, event) {
            (Self::Closed, StageFindEvent::Open) => {
                *self = Self::Open {
                    query: String::new(),
                    per_tab: BTreeMap::new(),
                    at: None,
                }
            }
            (_, StageFindEvent::Close) => *self = Self::Closed,
            (Self::Closed, _) | (Self::Open { .. }, StageFindEvent::Open) => {}
            (Self::Open { query, per_tab, at }, StageFindEvent::Query(new)) => {
                if new != *query {
                    *query = new;
                    per_tab.clear();
                    *at = None;
                }
            }
            (Self::Open { query, per_tab, at }, StageFindEvent::Summary { search, searched }) => {
                if search.query != *query {
                    return;
                }
                if searched.is_current() {
                    // The match another square had is not the current one any more, also where that
                    // square is not on screen now and is back later, or where this one is not or
                    // changed since: what counts for nothing then is how much is in it.
                    for (_, other) in per_tab.values_mut() {
                        if let Searched::Found(other) = other {
                            other.current = None;
                        }
                    }
                    *at = Some(search.tab);
                }
                if shown.contains(&(search.tab, search.revision)) {
                    per_tab.insert(search.tab, (search.revision, searched));
                }
            }
        }
    }

    /// The query, while open.
    pub fn query(&self) -> Option<&str> {
        match self {
            Self::Open { query, .. } => Some(query),
            Self::Closed => None,
        }
    }

    /// What came of searching square `tab` as it is in `shown`, once it was.
    pub fn searched(&self, tab: TabKey, shown: &[(TabKey, Revision)]) -> Option<Searched> {
        let Self::Open { per_tab, .. } = self else {
            return None;
        };
        let (revision, searched) = per_tab.get(&tab)?;
        shown.contains(&(tab, *revision)).then_some(*searched)
    }

    /// What was found in square `tab`, once it was searched and if it can be.
    pub fn found_in(&self, tab: TabKey, shown: &[(TabKey, Revision)]) -> Option<FindSummary> {
        self.searched(tab, shown)?.found()
    }

    /// The squares still to be searched for the query. None for an empty one.
    pub fn to_search(&self, shown: &[(TabKey, Revision)]) -> Vec<StageSearch> {
        let query = self.query().unwrap_or_default();
        if query.is_empty() {
            return Vec::new();
        }
        let left = shown
            .iter()
            .filter(|(tab, _)| self.searched(*tab, shown).is_none());
        left.map(|(tab, revision)| StageSearch {
            tab: *tab,
            query: query.to_owned(),
            revision: *revision,
        })
        .collect()
    }

    /// The match after the current one, or before it when not `forward`: its square, and which of
    /// that square's it is. It goes through the matches of all squares in their order, and round.
    ///
    /// It starts in the square of the last match gone to, else in the `active` one, else in the
    /// first: from its current match, or from where the reader is there while it has none. Into another
    /// square it goes at its first (last) match. `None` when nothing was found.
    pub fn step(
        &self,
        forward: bool,
        active: Option<TabKey>,
        shown: &[(TabKey, Revision)],
    ) -> Option<(TabKey, StepTo)> {
        let Self::Open { at, .. } = self else {
            return None;
        };
        let place = |of: Option<TabKey>| shown.iter().position(|(tab, _)| Some(*tab) == of);
        let start = place(*at).or_else(|| place(active)).unwrap_or(0);
        let found = |index: usize| {
            let (tab, _) = *shown.get(index)?;
            let found = self.found_in(tab, shown)?;
            (found.matches > 0).then_some((tab, found))
        };
        if let Some((tab, FindSummary { matches, current })) = found(start) {
            let next = match current {
                None => return Some((tab, StepTo::FromHere)),
                Some(n) if forward => Some(n + 1).filter(|n| *n < matches),
                Some(n) => n.checked_sub(1),
            };
            if let Some(next) = next {
                return Some((tab, StepTo::Match(next)));
            }
        }
        // Then the squares after it, and it again as the last of them.
        let count = shown.len();
        (1..=count)
            .map(|by| start + if forward { by } else { count - by })
            .find_map(|index| found(index % count))
            .map(|(tab, found)| {
                let end = if forward { 0 } else { found.matches - 1 };
                (tab, StepTo::Match(end))
            })
    }

    /// What came of it on the whole stage, for the find row. `None` while find is closed, for an empty
    /// query, and until the first square was searched.
    pub fn total(&self, shown: &[(TabKey, Revision)]) -> Option<StageHits> {
        self.query().filter(|query| !query.is_empty())?;
        let squares = shown.iter().map(|(tab, _)| self.searched(*tab, shown));
        let squares: Vec<Searched> = squares.flatten().collect();
        let mut total = StageHits {
            several: shown.len() > 1,
            ..StageHits::default()
        };
        for searched in &squares {
            match searched {
                Searched::Found(found) => {
                    if let Some(n) = found.current {
                        total.current = Some(total.hits + n);
                        total.current_or_later = total.or_more;
                    }
                    total.hits += found.matches;
                    total.or_more |= may_be_more(found.matches);
                    total.squares += usize::from(found.matches > 0);
                    total.searched += 1;
                }
                Searched::LeftOut(page) => {
                    total.left_out += 1;
                    total.scenes |= *page == NotSearched::Scene;
                }
                Searched::NoPage => {}
            }
        }
        (!squares.is_empty()).then_some(total)
    }
}

/// What a find found on the whole stage ([`StageFind::total`]), in the words of the find row: `3 of 7
/// hits · 2 squares`, or `3 of 7` where one square is on screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StageHits {
    /// How many hits were found.
    pub hits: usize,
    /// Which of them is the current one, counted through the squares in their order.
    pub current: Option<usize>,
    /// Whether there may be more than those: a page has as many as are kept of one.
    or_more: bool,
    /// Whether the current one may come later than that: it is in a square after such a page.
    current_or_later: bool,
    /// How many squares have any.
    squares: usize,
    /// How many squares could be searched.
    searched: usize,
    /// How many show a page that could not.
    left_out: usize,
    /// Whether a scene is among those: they are no web pages then.
    scenes: bool,
    /// Whether there are several squares on screen.
    several: bool,
}

impl StageHits {
    /// Whether what was looked for is in none of the squares, though some could be searched.
    pub fn is_nothing(&self) -> bool {
        self.hits == 0 && self.searched > 0
    }

    /// What was found, or why there was nothing to search.
    pub fn found(&self) -> String {
        if self.searched == 0 {
            return match (self.left_out, self.several) {
                (0, _) => "No page to search.".into(),
                (1, _) => "This page cannot be searched.".into(),
                _ => "These pages cannot be searched.".into(),
            };
        }
        let place = self.current.map(|n| number(n + 1, self.current_or_later));
        let hits = match place {
            _ if self.hits == 0 => return "No hits".into(),
            Some(place) if self.several => format!("{place} of {}", hits(self.hits, self.or_more)),
            Some(place) => format!("{place} of {}", number(self.hits, self.or_more)),
            None => hits(self.hits, self.or_more),
        };
        match self.several {
            true => format!("{hits} · {} square{}", self.squares, plural(self.squares)),
            false => hits,
        }
    }

    /// The pages find had to leave out while it searched others: `2 web pages not searched`.
    pub fn left_out(&self) -> Option<String> {
        let page = if self.scenes { "page" } else { "web page" };
        let (n, s) = (self.left_out, plural(self.left_out));
        (n > 0 && self.searched > 0).then(|| format!("{n} {page}{s} not searched"))
    }
}

impl fmt::Display for StageHits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.found())?;
        match self.left_out() {
            Some(left_out) => write!(f, " · {left_out}"),
            None => Ok(()),
        }
    }
}

/// How long the user has typed nothing when they are taken to have stopped ([`HitsTold`]).
pub const TYPING_RESTS: Duration = Duration::from_secs(1);

/// What assistive technology is told of what the find row says ([`StageHits`]). It reads that out whenever it
/// is something else, and a count for every letter would be read out over what the user types: while they do
/// it is told nothing new. It knows no clock.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HitsTold {
    /// What it was told last.
    told: String,
    /// When the user typed last.
    typed: Option<Instant>,
}

impl HitsTold {
    /// The user changed the query.
    pub fn typed(&mut self, now: Instant) {
        self.typed = Some(now);
    }

    /// What it is told at `now`, where the row says `label`.
    pub fn at(&mut self, now: Instant, label: String) -> &str {
        let typing = |at| now.saturating_duration_since(at) < TYPING_RESTS;
        if !self.typed.is_some_and(typing) {
            self.told = label;
        }
        &self.told
    }
}

/// `3 hits`, `1 hit`, `No hits`; `3+ hits` where there may be more.
fn hits(matches: usize, or_more: bool) -> String {
    match matches {
        0 => "No hits".into(),
        n => format!("{} hit{}", number(n, or_more), plural(n)),
    }
}

/// `3`, or `3+` where it is that `or_more`, since others may be there that were not counted.
fn number(n: usize, or_more: bool) -> String {
    format!("{n}{}", if or_more { "+" } else { "" })
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// A match in the view tree of a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageMatch {
    /// The node that draws the text ([`crate::page::ShownText`]).
    pub node: NodeId,
    /// The bytes of its text.
    pub range: Range<usize>,
}

/// Every occurrence of `query` in the texts `page` shows ([`PageFrame::shown_texts`]), in document
/// order, by [`STAGE_FIND`]: the first [`MAX_MATCHES`] of them. None of an empty one.
pub fn find_in_page(page: &PageFrame, query: &str) -> Vec<PageMatch> {
    let mut found = Vec::new();
    if query.is_empty() {
        return found;
    }
    for shown in page.shown_texts() {
        let room = MAX_MATCHES - found.len();
        if room == 0 {
            break;
        }
        let ranges = search_text(&shown.text, query, STAGE_FIND, room).into_iter();
        found.extend(ranges.map(|range| PageMatch {
            node: shown.node,
            range: range.start as usize..range.end as usize,
        }));
    }
    found
}

/// What was found in an interactive page, and where find is in that. A document's view knows both of
/// itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PageFind {
    matches: Vec<PageMatch>,
    at: At,
}

/// Where find is in a page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum At {
    /// Nowhere: no match was gone to, or the last one is not to count any more.
    #[default]
    Nowhere,
    /// At this one of the matches, the current one.
    Match(usize),
    /// Where this match was, of a query that is not searched for any more: who types goes on from there.
    Left(PageMatch),
}

impl PageFind {
    /// The matches, in document order.
    pub fn matches(&self) -> &[PageMatch] {
        &self.matches
    }

    /// Which of them is the current one.
    pub fn current(&self) -> Option<usize> {
        match self.at {
            At::Match(n) => Some(n),
            At::Nowhere | At::Left(_) => None,
        }
    }

    /// The last match gone to: the current one, or that of a query before this one while none was gone to
    /// since.
    pub fn place(&self) -> Option<&PageMatch> {
        match &self.at {
            At::Nowhere => None,
            At::Match(n) => self.matches.get(*n),
            At::Left(place) => Some(place),
        }
    }

    /// How much was found.
    pub fn summary(&self) -> FindSummary {
        FindSummary {
            matches: self.matches.len(),
            current: self.current(),
        }
    }

    /// Searches `page` as it is now for `query`, the one it was searched for before if it was. The current
    /// match stays that where it is still found in the same place, and else there is none.
    pub fn search(&mut self, page: &PageFrame, query: &str) {
        let current = self.current().and_then(|n| self.matches.get(n)).cloned();
        self.matches = find_in_page(page, query);
        if let Some(current) = current {
            let same = self.matches.iter().position(|m| *m == current);
            self.at = same.map_or(At::Nowhere, At::Match);
        }
    }

    /// Its query is searched for no more: nothing is found, and typing goes on from where the current
    /// match was.
    pub fn leave(&mut self) {
        if let Some(place) = self.place().cloned() {
            self.at = At::Left(place);
        }
        self.matches.clear();
    }

    /// Match `to` is the current one now. With `None`, or where there is no such match, none is, and find
    /// is nowhere in the page.
    pub fn go_to(&mut self, to: Option<usize>) {
        let to = to.filter(|n| *n < self.matches.len());
        self.at = to.map_or(At::Nowhere, At::Match);
    }

    /// The match a step goes to while none is the current one: the first from where the reader is, or the
    /// last before that when not `forward`, and round. `ahead` says where they are of each text: the byte the
    /// first line begins with that they have not scrolled past ([`crate::scroll::Scrolls::ahead`]), or that
    /// there is none.
    pub fn step(&self, forward: bool, ahead: impl Fn(NodeId) -> Option<usize>) -> Option<usize> {
        let all = self.matches.len();
        let back = if forward { 0 } else { 1 };
        (all > 0).then(|| (self.passed(ahead) + all - back) % all)
    }

    /// The match typing goes to in `page`, the one searched last: the first that begins at the
    /// [`place`](PageFind::place) find is at or after it, while the reader sees that (`shows_place`), and
    /// else the first from where they are, which `ahead` says as for a [`step`](PageFind::step). After the
    /// last one comes the first of all, but none where there may be others after it that are not kept
    /// ([`may_be_more`]).
    pub fn typed(
        &self,
        page: &PageFrame,
        shows_place: bool,
        ahead: impl Fn(NodeId) -> Option<usize>,
    ) -> Option<usize> {
        let before = shows_place.then(|| self.before_place(page)).flatten();
        let next = before.unwrap_or_else(|| self.passed(ahead));
        let all = self.matches.len();
        match next < all {
            true => Some(next),
            false => (all > 0 && !may_be_more(all)).then_some(0),
        }
    }

    /// How many matches are before the first line that is `ahead` of the reader.
    fn passed(&self, ahead: impl Fn(NodeId) -> Option<usize>) -> usize {
        let is_ahead = |m: &PageMatch| ahead(m.node).is_some_and(|from| m.range.start >= from);
        let first = self.matches.iter().position(is_ahead);
        first.unwrap_or(self.matches.len())
    }

    /// How many matches begin before the place find is at in `page`. None while it is at no place there.
    fn before_place(&self, page: &PageFrame) -> Option<usize> {
        let place = self.place()?;
        let mut from = 0;
        for shown in page.shown_texts() {
            let here = shown.node == place.node;
            let passed = |m: &PageMatch| {
                m.node == shown.node && (!here || m.range.start < place.range.start)
            };
            from += self.matches[from..]
                .iter()
                .take_while(|m| passed(m))
                .count();
            if here {
                return Some(from);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::rc::Rc;

    use rweb_view::{Limits, Tree, encode, parse_ops};

    fn found(matches: usize) -> Option<FindSummary> {
        Some(FindSummary {
            matches,
            current: None,
        })
    }

    /// What find says of all squares.
    fn label(f: &StageFind, shown: &[(TabKey, Revision)]) -> String {
        f.total(shown).map(|t| t.to_string()).unwrap_or_default()
    }

    /// What a square shows after `n` changes.
    fn revision(n: u64) -> Revision {
        Revision {
            runtime: Some(n),
            ..Revision::default()
        }
    }

    /// What came of searching `tab` for `query`, when it had changed `n` times: `None` of an HTML page.
    fn summary(tab: TabKey, n: u64, query: &str, summary: Option<FindSummary>) -> StageFindEvent {
        let search = StageSearch {
            tab,
            query: query.into(),
            revision: revision(n),
        };
        let left_out = Searched::LeftOut(NotSearched::HtmlPage);
        let searched = summary.map_or(left_out, Searched::Found);
        StageFindEvent::Summary { search, searched }
    }

    /// The same, where match `current` of `matches` was gone to.
    fn gone_to(tab: TabKey, n: u64, matches: usize, current: usize) -> StageFindEvent {
        let current = Some(current);
        summary(tab, n, "x", Some(FindSummary { matches, current }))
    }

    /// A find for `x` through squares 1, 2, ... that never changed, with as many matches in each as
    /// `matches` says; and the squares.
    fn searched(matches: &[Option<usize>]) -> (StageFind, Vec<(TabKey, Revision)>) {
        let tabs = 1..=matches.len() as TabKey;
        let shown: Vec<_> = tabs.map(|tab| (tab, revision(0))).collect();
        let mut f = StageFind::default();
        f.apply(StageFindEvent::Open, &shown);
        f.apply(StageFindEvent::Query("x".into()), &shown);
        for ((tab, _), matches) in shown.iter().zip(matches) {
            f.apply(summary(*tab, 0, "x", matches.and_then(found)), &shown);
        }
        (f, shown)
    }

    fn to_search(f: &StageFind, shown: &[(TabKey, Revision)]) -> Vec<TabKey> {
        f.to_search(shown).into_iter().map(|s| s.tab).collect()
    }

    #[test]
    fn a_find_through_the_stage_counts_each_square_once_searched() {
        let mut f = StageFind::default();
        let shown = [1, 2, 3].map(|tab| (tab, revision(0)));
        let mut go = |event| {
            f.apply(event, &shown);
            f.clone()
        };
        go(StageFindEvent::Query("x".into()));
        let f = go(summary(1, 0, "", found(3)));
        assert_eq!(f, StageFind::Closed, "nothing while closed");
        let f = go(StageFindEvent::Open);
        assert_eq!((f.query(), label(&f, &shown).as_str()), (Some(""), ""));
        assert!(f.to_search(&shown).is_empty(), "for nothing");

        let f = go(StageFindEvent::Query("order".into()));
        assert_eq!(to_search(&f, &shown), [1, 2, 3]);
        assert_eq!(label(&f, &shown), "", "no square was searched yet");
        let f = go(summary(2, 0, "order", found(0)));
        assert_eq!(label(&f, &shown), "No hits");
        assert_eq!(to_search(&f, &shown), [1, 3]);
        let f = go(summary(1, 0, "order", found(1)));
        assert_eq!(label(&f, &shown), "1 hit · 1 square");
        let f = go(summary(3, 0, "order", found(6)));
        assert_eq!(label(&f, &shown), "7 hits · 2 squares");
        assert_eq!(f.found_in(3, &shown), found(6));
        assert_eq!(f.found_in(4, &shown), None);
        // Asked for again, it stays as it is.
        go(StageFindEvent::Open);
        assert_eq!(go(StageFindEvent::Query("order".into())), f);

        // A search for the query before ends late.
        let f = go(StageFindEvent::Query("orders".into()));
        assert_eq!(to_search(&f, &shown), [1, 2, 3]);
        let f = go(summary(1, 0, "order", found(9)));
        assert_eq!(f.found_in(1, &shown), None);
        let f = go(StageFindEvent::Close);
        assert_eq!((f.query(), label(&f, &shown).as_str()), (None, ""));
    }

    #[test]
    fn what_was_found_counts_for_what_was_searched_and_nothing_after_it() {
        let mut f = StageFind::default();
        let before = [(1, revision(0)), (2, revision(0))];
        f.apply(StageFindEvent::Open, &before);
        f.apply(StageFindEvent::Query("x".into()), &before);
        f.apply(summary(1, 0, "x", found(9)), &before);
        f.apply(summary(2, 0, "x", found(1)), &before);
        assert_eq!(label(&f, &before), "10 hits · 2 squares");
        // One is not on screen.
        assert_eq!(label(&f, &before[1..]), "1 hit");
        assert_eq!(f.found_in(1, &before[1..]), None);
        // The first shows something else, and the search of what it showed before ends late:
        // before the one of what it shows now, and after it.
        let after = [(1, revision(1)), (2, revision(0))];
        let old = summary(1, 0, "x", found(9));
        f.apply(old.clone(), &after);
        assert_eq!(label(&f, &after), "1 hit · 1 square");
        assert_eq!(to_search(&f, &after), [1]);
        f.apply(summary(1, 1, "x", found(3)), &after);
        f.apply(old, &after);
        assert_eq!(f.found_in(1, &after), found(3));
        assert!(f.to_search(&after).is_empty());
    }

    #[test]
    fn a_square_that_cannot_be_searched_is_asked_once_and_not_counted() {
        let mut f = StageFind::default();
        let shown = [(1, revision(0)), (2, revision(0))];
        f.apply(StageFindEvent::Open, &shown);
        f.apply(StageFindEvent::Query("x".into()), &shown);
        f.apply(summary(1, 0, "x", None), &shown);
        assert_eq!(to_search(&f, &shown), [2]);
        assert_eq!(label(&f, &shown), "This page cannot be searched.");
        assert_eq!(f.found_in(1, &shown), None);
        f.apply(summary(2, 0, "x", found(1)), &shown);
        assert_eq!(
            label(&f, &shown),
            "1 hit · 1 square · 1 web page not searched"
        );
    }

    /// The page that `ops` make.
    fn page(ops: &str) -> PageFrame {
        let mut t = Tree::new();
        t.apply_snapshot(&encode(&parse_ops(ops).unwrap()), &Limits::DEFAULT)
            .unwrap();
        PageFrame::new(Rc::new(t))
    }

    /// A page with these texts, each a node of its own from 2 on.
    fn texts(texts: &[&str]) -> PageFrame {
        let mut ops = String::from("create 1 box\nroot 1");
        for (n, text) in texts.iter().enumerate() {
            let id = n + 2;
            ops += &format!("\ncreate {id} text\ntext {id} \"{text}\"\ninsert 1 {n} {id}");
        }
        page(&ops)
    }

    #[test]
    fn no_more_than_so_many_matches_are_kept_of_a_page() {
        let half = "e".repeat(MAX_MATCHES / 2 + 1);
        let page = texts(&[&half, &half, &half]);
        let found = find_in_page(&page, "E");
        assert_eq!(found.len(), MAX_MATCHES);
        // They are the first ones.
        let last = found.last().unwrap();
        assert_eq!((last.node.get(), last.range.end), (3, half.len() - 2));
        // Where there may be more, that is said.
        let of = |matches, current| {
            let found = Searched::Found(FindSummary { matches, current });
            found.label().unwrap()
        };
        let most = MAX_MATCHES;
        assert_eq!(of(most - 1, None), format!("{} hits", most - 1));
        assert_eq!(of(most, None), format!("{most}+ hits"));
        assert_eq!(of(most, Some(2)), format!("3 of {most}+"));
    }

    /// No place is said that is beyond the number beside it, and none that is not known.
    #[test]
    fn a_number_that_may_be_higher_says_so() {
        let most = MAX_MATCHES;
        let says = |squares: [usize; 2], at: Option<(TabKey, usize)>, says: &str| {
            let (mut f, shown) = searched(&squares.map(Some));
            if let Some((tab, n)) = at {
                f.apply(gone_to(tab, 0, squares[tab as usize - 1], n), &shown);
            }
            assert_eq!(label(&f, &shown), says);
        };
        let all = format!("{}+ hits · 2 squares", most + 7);
        says([most, 7], None, &all);
        says(
            [most - 1, 7],
            None,
            &format!("{} hits · 2 squares", most + 6),
        );
        // There may be others before those of the second square.
        says([most, 7], Some((2, 1)), &format!("{}+ of {all}", most + 2));
        // Not before those of the first one.
        says([most, 7], Some((1, 1)), &format!("2 of {all}"));
        says([7, most], Some((1, 1)), &format!("2 of {all}"));
        says(
            [7, most],
            Some((2, most - 1)),
            &format!("{} of {all}", most + 7),
        );
        // Of one square alone.
        let (mut f, shown) = searched(&[Some(most)]);
        assert_eq!(label(&f, &shown), format!("{most}+ hits"));
        f.apply(gone_to(1, 0, most, most - 1), &shown);
        assert_eq!(label(&f, &shown), format!("{most} of {most}+"));
    }

    #[test]
    fn what_was_found_is_told_once_the_user_has_stopped_typing() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let rests = TYPING_RESTS.as_millis() as u64;
        let mut told = HitsTold::default();
        // Nothing for a letter, nor for the one after it.
        told.typed(at(0));
        assert_eq!(told.at(at(0), "19 hits".into()), "");
        told.typed(at(rests - 1));
        assert_eq!(told.at(at(rests - 1), "3 hits".into()), "");
        assert_eq!(
            told.at(at(rests), "3 hits".into()),
            "",
            "the last one counts"
        );
        let then = 2 * rests - 1;
        assert_eq!(told.at(at(then), "3 hits".into()), "3 hits");
        // At once what comes of anything else, and what was told stays while the user types again.
        assert_eq!(told.at(at(then), "1 of 3".into()), "1 of 3");
        told.typed(at(then + 5));
        assert_eq!(told.at(at(then + 5), "No hits".into()), "1 of 3");
        assert_eq!(told.at(at(then + 5 + rests), "No hits".into()), "No hits");
    }

    /// Who types goes on from the match they are at, in the order of the page, whatever is found there.
    #[test]
    fn typing_goes_on_in_a_page_from_the_match_gone_to() {
        let page = texts(&["a row", "or two rows, or a row", "none", "row", "no"]);
        let mut find = PageFind::default();
        // The reader is at the last but one, where the place is not in view.
        let from = |find: &PageFind, shows_place| {
            find.typed(&page, shows_place, |node| (node.get() >= 5).then_some(0))
        };
        assert_eq!(from(&find, true), None);
        let query = |find: &mut PageFind, query: &str| {
            find.leave();
            assert_eq!((find.matches(), find.current()), (&[][..], None));
            find.search(&page, query);
            from(find, true)
        };
        // Nothing was gone to yet.
        assert_eq!(query(&mut find, "none"), Some(0), "round: none is there");
        assert_eq!(query(&mut find, "row"), Some(3));
        assert_eq!(find.summary().matches, 4);
        // The last in the second text.
        find.go_to(Some(2));
        assert_eq!(
            [true, false].map(|shows| from(&find, shows)),
            [Some(2), Some(3)]
        );
        assert_eq!(query(&mut find, "ro"), Some(2));
        assert_eq!(
            query(&mut find, "o"),
            Some(5),
            "after those before it there"
        );
        // It is still about the match gone to, though nothing was found for a while.
        assert_eq!(query(&mut find, "rox"), None);
        assert_eq!(query(&mut find, ""), None);
        assert_eq!(
            query(&mut find, "a"),
            Some(0),
            "round: none begins after it"
        );
        assert_eq!(query(&mut find, "no"), Some(0), "in a text after it");
        assert_eq!(query(&mut find, "row"), Some(2));
        // Nor is one gone to that is before it, though that is ahead of where the page is scrolled to.
        find.go_to(Some(3));
        find.leave();
        find.search(&page, "a");
        let seen = |node: NodeId| (node.get() >= 3).then_some(0);
        assert_eq!(
            [true, false].map(|shows| find.typed(&page, shows, seen)),
            [Some(0), Some(1)]
        );
        find.go_to(None);
        assert_eq!(query(&mut find, "row"), Some(3));
        // Let go of, it is nowhere, and so it is with one that is not there.
        for none in [None, Some(4)] {
            find.go_to(Some(1));
            find.go_to(none);
            assert_eq!((find.current(), find.place()), (None, None));
            assert_eq!(query(&mut find, "row"), Some(3));
        }
    }

    /// Who types where as many matches as are kept are all before them stays there, for the next one may be
    /// one that is not kept. A step goes to one that is.
    #[test]
    fn typing_after_all_matches_that_are_kept_goes_nowhere() {
        let page = |before: usize| texts(&[&"e".repeat(before), "seven swans", "each"]);
        let ahead = |node: NodeId| (node.get() >= 3).then_some(0);
        // `s` and all that begins with it is found, and `e` alone is not.
        let mut find = PageFind::default();
        let many = page(MAX_MATCHES);
        find.search(&many, "s");
        find.go_to(find.typed(&many, false, ahead));
        assert_eq!(find.place().map(|m| m.range.clone()), Some(0..1));
        for (query, shows_place, to) in [
            ("e", true, None),
            ("e", false, None),
            ("ev", true, Some(0)),
            ("ea", false, Some(0)),
        ] {
            find.leave();
            find.search(&many, query);
            assert_eq!(find.typed(&many, shows_place, ahead), to, "{query}");
        }
        find.search(&many, "e");
        let steps = [true, false].map(|forward| find.step(forward, ahead));
        assert_eq!(steps, [Some(0), Some(MAX_MATCHES - 1)]);
        // With one less all of them are known, and the reader is past those before.
        let fewer = page(MAX_MATCHES - 4);
        find.search(&fewer, "e");
        assert_eq!(find.typed(&fewer, false, ahead), Some(MAX_MATCHES - 4));
        assert_eq!(find.typed(&fewer, false, |_| None), Some(0), "round");
    }

    #[test]
    fn a_match_from_where_the_reader_is_is_on_a_line_not_scrolled_past() {
        let mut find = PageFind::default();
        assert_eq!(find.step(false, |_| Some(0)), None);
        find.search(&texts(&["row, row, row", "row"]), "row");
        // The reader is at a place of the first text, past that, or past everything.
        let at = |first: Option<usize>, second: Option<usize>| {
            let ahead = |node: NodeId| if node.get() == 2 { first } else { second };
            [true, false].map(|forward| find.step(forward, ahead).unwrap())
        };
        assert_eq!(at(Some(0), Some(0)), [0, 3]);
        assert_eq!(at(Some(5), Some(0)), [1, 0]);
        assert_eq!(at(Some(6), Some(0)), [2, 1]);
        assert_eq!(at(None, Some(0)), [3, 2]);
        assert_eq!(at(None, None), [0, 3]);
    }

    #[test]
    fn a_page_is_searched_as_it_is_shown_whatever_the_case() {
        let ops = "create 1 box\nroot 1\n\
             create 2 paragraph\ninsert 1 0 2\n\
             create 3 text\ntext 3 \"An  Or\"\ninsert 2 0 3\n\
             create 4 strong\ntext 4 \"der of ÄPFEL\"\ninsert 2 1 4\n\
             create 5 text\ntext 5 \"order\"\ninsert 1 1 5\n\
             create 6 dialog fallback=box\nset 6 key=\"ask\"\ninsert 1 2 6\n\
             create 7 text\ntext 7 \"order\"\ninsert 6 0 7\n\
             create 8 disclosure fallback=box\nset 8 checked=false toggles=\"ask\"\ninsert 1 3 8\n\
             create 9 text\ntext 9 \"aaa\"\ninsert 8 0 9";
        let page = page(ops);
        let find = |query: &str| {
            let found = find_in_page(&page, query).into_iter();
            found
                .map(|m| (m.node.get(), m.range))
                .collect::<Vec<(u32, Range<usize>)>>()
        };
        // Over the runs of a paragraph; not in the dialog, which is closed.
        assert_eq!(find("oRDer"), [(2, 3..8), (5, 0..5)]);
        assert_eq!(find("an o"), [(2, 0..4)]);
        assert_eq!(find("äpfel"), [(2, 12..18)]);
        assert_eq!(find("aa"), [(9, 0..2), (9, 1..3)]);
        assert_eq!(find("aporder"), [], "not from one text into the next");
        assert_eq!(find(""), []);
    }

    #[test]
    fn the_next_match_goes_through_the_squares_and_round() {
        // None in the third, and the fourth cannot be searched.
        let all = [Some(2), Some(1), Some(0), None, Some(3)];
        let walk = |f: &StageFind, shown: &[(TabKey, Revision)], forward, active, steps| {
            let mut f = f.clone();
            let mut went = Vec::new();
            for _ in 0..steps {
                let (tab, to) = f.step(forward, active, shown).expect("a next match");
                let matches = f.found_in(tab, shown).unwrap().matches;
                let n = match to {
                    StepTo::Match(n) => n,
                    // The reader is at the top of each page.
                    StepTo::FromHere if forward => 0,
                    StepTo::FromHere => matches - 1,
                };
                f.apply(gone_to(tab, 0, matches, n), shown);
                went.push((tab, n));
            }
            went
        };
        let (f, shown) = searched(&all);
        let round = [(1, 0), (1, 1), (2, 0), (5, 0), (5, 1), (5, 2), (1, 0)];
        assert_eq!(walk(&f, &shown, true, Some(1), 7), round);
        let back = [(1, 1), (1, 0), (5, 2), (5, 1), (5, 0), (2, 0), (1, 1)];
        assert_eq!(walk(&f, &shown, false, Some(1), 7), back);
        // It begins in the active square: from its first there or from its last, or in the next
        // with any. With none active, in the first.
        assert_eq!(walk(&f, &shown, true, Some(5), 1), [(5, 0)]);
        assert_eq!(walk(&f, &shown, false, Some(5), 1), [(5, 2)]);
        for of_none in [Some(3), Some(4)] {
            assert_eq!(walk(&f, &shown, true, of_none, 1), [(5, 0)]);
            assert_eq!(walk(&f, &shown, false, of_none, 1), [(2, 0)]);
        }
        assert_eq!(f.step(true, Some(5), &shown), Some((5, StepTo::FromHere)));
        let into = |tab, n| Some((tab, StepTo::Match(n)));
        assert_eq!(f.step(true, Some(3), &shown), into(5, 0));
        assert_eq!(f.step(false, Some(3), &shown), into(2, 0));
        assert_eq!(walk(&f, &shown, true, None, 1), [(1, 0)]);
        assert_eq!(walk(&f, &shown, true, Some(9), 1), [(1, 0)]);
        // Once a match was gone to it goes on from there, whichever is active.
        let mut on = f.clone();
        on.apply(gone_to(5, 0, 3, 1), &shown);
        assert_eq!(on.step(true, Some(1), &shown), into(5, 2));
        assert_eq!(on.step(false, Some(1), &shown), into(5, 0));
        // For another query nothing was gone to yet.
        on.apply(StageFindEvent::Query("y".into()), &shown);
        for tab in [1, 5] {
            on.apply(summary(tab, 0, "y", found(1)), &shown);
        }
        assert_eq!(on.step(true, Some(1), &shown), Some((1, StepTo::FromHere)));

        // One square goes round in itself.
        let one = &shown[4..];
        let round = [(5, 0), (5, 1), (5, 2), (5, 0)];
        assert_eq!(walk(&f, one, true, Some(5), 4), round);
        assert_eq!(walk(&f, one, false, Some(5), 2), [(5, 2), (5, 1)]);
        // Nothing to go to.
        assert_eq!(f.step(true, Some(3), &shown[2..4]), None);
        assert_eq!(f.step(true, Some(1), &[]), None);
        assert_eq!(StageFind::Closed.step(true, Some(1), &shown), None);
    }

    #[test]
    fn a_place_goes_with_what_its_square_showed() {
        let (mut f, mut shown) = searched(&[Some(3), Some(3)]);
        let current = |f: &StageFind, shown: &[(TabKey, Revision)]| {
            [1, 2].map(|tab| f.found_in(tab, shown).and_then(|s| s.current))
        };
        f.apply(gone_to(2, 0, 3, 1), &shown);
        assert_eq!(current(&f, &shown), [None, Some(1)]);
        // Its square shows something else, which is searched after a while.
        shown[1].1 = revision(1);
        assert_eq!(current(&f, &shown), [None, None]);
        let into = |tab, n| Some((tab, StepTo::Match(n)));
        assert_eq!(f.step(true, Some(1), &shown), into(1, 0));
        f.apply(summary(2, 1, "x", found(5)), &shown);
        assert_eq!(f.step(true, Some(1), &shown), Some((2, StepTo::FromHere)));
        // What says that it is still there, or where it is now, comes with the search.
        f.apply(gone_to(2, 1, 5, 3), &shown);
        assert_eq!(f.step(true, Some(1), &shown), into(2, 4));

        // It goes off the stage with its square, and is there again with it.
        let without = &shown[..1];
        assert_eq!(f.step(true, Some(1), without), Some((1, StepTo::FromHere)));
        assert_eq!(f.step(true, Some(1), &shown), into(2, 4));
        // Unless another was gone to meanwhile: there is one on the whole stage.
        f.apply(gone_to(1, 0, 3, 0), without);
        assert_eq!(current(&f, &shown), [Some(0), None]);
        assert_eq!(label(&f, &shown[1..]), "5 hits");
        assert_eq!(f.step(true, Some(2), &shown), into(1, 1));
        f.apply(gone_to(2, 1, 5, 0), &shown);
        assert_eq!(current(&f, &shown), [None, Some(0)]);
        // Also where its square changed since, or went: how much is in that is not known then, but the
        // match before is not the current one.
        f.apply(gone_to(1, 0, 3, 2), &shown);
        for stale in [&shown[..], without] {
            f.apply(gone_to(2, 0, 3, 1), stale);
            assert_eq!(current(&f, &shown), [None, None]);
            assert_eq!(f.found_in(2, &shown).unwrap().matches, 5);
            f.apply(gone_to(1, 0, 3, 2), &shown);
        }
    }

    #[test]
    fn find_says_where_the_user_is_and_what_it_left_out() {
        use NotSearched::{HtmlPage, Scene};
        let (seven, two) = (Searched::Found(found(7).unwrap()), found(2).unwrap());
        let none = Searched::Found(found(0).unwrap());
        let at = |n| {
            let current = Some(n);
            Searched::Found(FindSummary { current, ..two })
        };
        let (two, html, scene) = (Searched::Found(two), LeftOut(HtmlPage), LeftOut(Scene));
        use Searched::{LeftOut, NoPage};
        let said = |squares: &[Searched]| {
            let tabs = 1..=squares.len() as TabKey;
            let shown: Vec<_> = tabs.map(|tab| (tab, revision(0))).collect();
            let mut f = StageFind::default();
            f.apply(StageFindEvent::Open, &shown);
            f.apply(StageFindEvent::Query("x".into()), &shown);
            assert_eq!(f.total(&shown), None, "no square was searched yet");
            for ((tab, revision), searched) in shown.iter().zip(squares) {
                let search = StageSearch {
                    tab: *tab,
                    query: "x".into(),
                    revision: *revision,
                };
                let searched = *searched;
                f.apply(StageFindEvent::Summary { search, searched }, &shown);
            }
            let total = f.total(&shown).unwrap();
            assert_eq!(total.is_nothing(), total.to_string().starts_with("No hits"));
            f.apply(StageFindEvent::Query(String::new()), &shown);
            assert_eq!(f.total(&shown), None, "nothing was looked for");
            total.to_string()
        };
        let cases: [(&[Searched], &str); 18] = [
            // One square.
            (&[seven], "7 hits"),
            (&[at(1)], "2 of 2"),
            (&[none], "No hits"),
            (&[html], "This page cannot be searched."),
            (&[scene], "This page cannot be searched."),
            (&[NoPage], "No page to search."),
            // Several: the place is counted through those before it.
            (&[seven, two], "9 hits · 2 squares"),
            (&[at(1), seven], "2 of 9 hits · 2 squares"),
            (&[seven, none, at(1)], "9 of 9 hits · 2 squares"),
            (&[none, none], "No hits"),
            // What was left out is named, whatever was found.
            (
                &[seven, html],
                "7 hits · 1 square · 1 web page not searched",
            ),
            (
                &[at(0), html, html],
                "1 of 2 hits · 1 square · 2 web pages not searched",
            ),
            (&[none, scene], "No hits · 1 page not searched"),
            (
                &[two, scene, html],
                "2 hits · 1 square · 2 pages not searched",
            ),
            (&[html, scene], "These pages cannot be searched."),
            // A tab without a page is no page that was left out.
            (&[NoPage, two], "2 hits · 1 square"),
            (&[NoPage, html], "This page cannot be searched."),
            (&[NoPage, NoPage], "No page to search."),
        ];
        for (squares, says) in cases {
            assert_eq!(said(squares), says);
        }
        // And in each square.
        let of = |searched: Searched| searched.label().unwrap_or_default();
        assert_eq!(
            [at(1), seven, none, html, scene, NoPage].map(of),
            [
                "2 of 2",
                "7 hits",
                "No hits",
                "not searched",
                "not searched",
                ""
            ]
        );
    }
}
