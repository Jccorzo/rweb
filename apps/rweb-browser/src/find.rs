//! Find through the stage: one query, and what was found of it in each of the squares on screen
//! ([`StageFind`], moved by [`StageFind::apply`]).
//!
//! In a document the matching, highlighting and scrolling are the document view's
//! (`rweb_flow`'s find). The view tree of an interactive page is searched here ([`find_in_page`]),
//! by the same rules as a document: a match is within one text the page shows, over the runs of a
//! paragraph. The window marks what is found in it, and scrolls to it. An HTML page and a scene are not
//! searched.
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
//! [`StageFind::step`], through the squares in their order and round.
//!
//! What the user is told is worked out here too, for the whole stage ([`StageHits`]) and for each
//! square ([`Searched::label`]), a square that find has to leave out among them: nobody is to take a
//! page that was not searched for one without a hit. To the user a match is a hit.

use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;

use rweb::doc::{DocBlock, InlineSpan};
use rweb_flow::find::{CaseMode, FindOptions, FindTicket, search};
use rweb_flow::flat::DocIndex;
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
                Some(n) => format!("{} of {matches}", n + 1),
                None => hits(matches),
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
                let of = (search.tab, search.revision);
                if search.query == *query && shown.contains(&of) {
                    if searched.is_current() {
                        // The match another square had is not the current one any more, also
                        // where that square is not on screen now and is back later.
                        for (_, other) in per_tab.values_mut() {
                            if let Searched::Found(other) = other {
                                other.current = None;
                            }
                        }
                        *at = Some(search.tab);
                    }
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
    /// first: from its current match, or with its first (last) one while it has none. `None` when
    /// nothing was found.
    pub fn step(
        &self,
        forward: bool,
        active: Option<TabKey>,
        shown: &[(TabKey, Revision)],
    ) -> Option<(TabKey, usize)> {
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
        let end = |matches: usize| if forward { 0 } else { matches - 1 };
        if let Some((tab, FindSummary { matches, current })) = found(start) {
            let next = match current {
                None => Some(end(matches)),
                Some(n) if forward => Some(n + 1).filter(|n| *n < matches),
                Some(n) => n.checked_sub(1),
            };
            if let Some(next) = next {
                return Some((tab, next));
            }
        }
        // Then the squares after it, and it again as the last of them.
        let count = shown.len();
        (1..=count)
            .map(|by| start + if forward { by } else { count - by })
            .find_map(|index| found(index % count))
            .map(|(tab, found)| (tab, end(found.matches)))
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
                    let before = total.hits;
                    total.current = total.current.or(found.current.map(|n| before + n));
                    total.hits += found.matches;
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
    /// How many hits there are.
    pub hits: usize,
    /// Which of them is the current one, counted through the squares in their order.
    pub current: Option<usize>,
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
        let hits = match self.current {
            _ if self.hits == 0 => return "No hits".into(),
            Some(n) if self.several => format!("{} of {}", n + 1, hits(self.hits)),
            Some(n) => format!("{} of {}", n + 1, self.hits),
            None => hits(self.hits),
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

/// `3 hits`, `1 hit`, `No hits`.
fn hits(matches: usize) -> String {
    match matches {
        0 => "No hits".into(),
        n => format!("{n} hit{}", plural(n)),
    }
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
/// order, by [`STAGE_FIND`]. None of an empty one.
pub fn find_in_page(page: &PageFrame, query: &str) -> Vec<PageMatch> {
    if query.is_empty() {
        return Vec::new();
    }
    let (nodes, blocks): (Vec<NodeId>, Vec<DocBlock>) = page
        .shown_texts()
        .map(|shown| {
            let text = InlineSpan::Text(shown.text);
            (shown.node, DocBlock::Paragraph(vec![text]))
        })
        .unzip();
    let ticket = FindTicket {
        query: query.to_owned(),
        options: STAGE_FIND,
        generation: 0,
        document: 0,
        refine: None,
    };
    let found = search(&DocIndex::new(&blocks), &ticket).matches.into_iter();
    found
        .filter_map(|m| {
            Some(PageMatch {
                node: *nodes.get(m.block)?,
                range: m.range.start as usize..m.range.end as usize,
            })
        })
        .collect()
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

    #[test]
    fn a_page_is_searched_as_it_is_shown_whatever_the_case() {
        let mut t = Tree::new();
        let ops = "create 1 box\nroot 1\n\
             create 2 paragraph\ninsert 1 0 2\n\
             create 3 text\ntext 3 \"An  Or\"\ninsert 2 0 3\n\
             create 4 strong\ntext 4 \"der of ÄPFEL\"\ninsert 2 1 4\n\
             create 5 text\ntext 5 \"order\"\ninsert 1 1 5\n\
             create 6 dialog fallback=box\nset 6 key=\"ask\"\ninsert 1 2 6\n\
             create 7 text\ntext 7 \"order\"\ninsert 6 0 7\n\
             create 8 disclosure fallback=box\nset 8 checked=false toggles=\"ask\"\ninsert 1 3 8\n\
             create 9 text\ntext 9 \"aaa\"\ninsert 8 0 9";
        t.apply_snapshot(&encode(&parse_ops(ops).unwrap()), &Limits::DEFAULT)
            .unwrap();
        let page = PageFrame::new(Rc::new(t));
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
                let (tab, n) = f.step(forward, active, shown).expect("a next match");
                let matches = f.found_in(tab, shown).unwrap().matches;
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
        assert_eq!(walk(&f, &shown, true, None, 1), [(1, 0)]);
        assert_eq!(walk(&f, &shown, true, Some(9), 1), [(1, 0)]);
        // Once a match was gone to it goes on from there, whichever is active.
        let mut on = f.clone();
        on.apply(gone_to(5, 0, 3, 1), &shown);
        assert_eq!(on.step(true, Some(1), &shown), Some((5, 2)));
        assert_eq!(on.step(false, Some(1), &shown), Some((5, 0)));
        // For another query nothing was gone to yet.
        on.apply(StageFindEvent::Query("y".into()), &shown);
        for tab in [1, 5] {
            on.apply(summary(tab, 0, "y", found(1)), &shown);
        }
        assert_eq!(on.step(true, Some(1), &shown), Some((1, 0)));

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
        assert_eq!(f.step(true, Some(1), &shown), Some((1, 0)));
        f.apply(summary(2, 1, "x", found(5)), &shown);
        assert_eq!(f.step(true, Some(1), &shown), Some((2, 0)));
        // What says that it is still there, or where it is now, comes with the search.
        f.apply(gone_to(2, 1, 5, 3), &shown);
        assert_eq!(f.step(true, Some(1), &shown), Some((2, 4)));

        // It goes off the stage with its square, and is there again with it.
        let without = &shown[..1];
        assert_eq!(f.step(true, Some(1), without), Some((1, 0)));
        assert_eq!(f.step(true, Some(1), &shown), Some((2, 4)));
        // Unless another was gone to meanwhile: there is one on the whole stage.
        f.apply(gone_to(1, 0, 3, 0), without);
        assert_eq!(current(&f, &shown), [Some(0), None]);
        assert_eq!(label(&f, &shown[1..]), "5 hits");
        assert_eq!(f.step(true, Some(2), &shown), Some((1, 1)));
        f.apply(gone_to(2, 1, 5, 0), &shown);
        assert_eq!(current(&f, &shown), [None, Some(0)]);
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
