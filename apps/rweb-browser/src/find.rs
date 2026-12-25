//! Find through the stage: one query, and what was found of it in each of the squares on screen
//! ([`StageFind`], moved by [`StageFind::apply`]).
//!
//! In a document the matching, highlighting and scrolling are the document view's
//! (`rweb_flow`'s find). The view tree of an interactive page is searched here ([`find_in_page`]),
//! by the same rules as a document: a match is within one text the page shows, over the runs of a
//! paragraph. An HTML page and a scene are not searched.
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
//! The window's find bar is of the active tab's document alone ([`FindBar`]).

use std::collections::BTreeMap;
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

/// The find bar.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FindBar {
    /// Not shown.
    #[default]
    Closed,
    /// Shown.
    Open {
        /// The query.
        query: String,
        /// What the document view last reported.
        summary: FindSummary,
    },
}

/// What moves the find bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FindEvent {
    /// Show it (keeping the query if it is shown).
    Open,
    /// The query changed.
    Query(String),
    /// The document view reported matches.
    Summary(FindSummary),
    /// Close it.
    Close,
}

impl FindBar {
    /// The transition function.
    pub fn apply(&mut self, event: FindEvent) {
        let next = match (std::mem::take(self), event) {
            (s @ Self::Open { .. }, FindEvent::Open) => s,
            (Self::Closed, FindEvent::Open) => Self::Open {
                query: String::new(),
                summary: FindSummary::default(),
            },
            (Self::Open { summary, .. }, FindEvent::Query(query)) => Self::Open { query, summary },
            (Self::Open { query, .. }, FindEvent::Summary(summary)) => {
                Self::Open { query, summary }
            }
            (_, FindEvent::Close) => Self::Closed,
            (s, _) => s,
        };
        *self = next;
    }

    /// `3 of 12`, `no matches`, or nothing for an empty query.
    pub fn label(&self) -> String {
        match self {
            Self::Open { query, .. } if query.is_empty() => String::new(),
            Self::Open { summary, .. } => match (summary.matches, summary.current) {
                (0, _) => "no matches".into(),
                (n, Some(c)) => format!("{} of {n}", c + 1),
                (n, None) => format!("{n} matches"),
            },
            Self::Closed => String::new(),
        }
    }

    /// The query, while open.
    pub fn query(&self) -> Option<&str> {
        match self {
            Self::Open { query, .. } => Some(query),
            Self::Closed => None,
        }
    }
}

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
        per_tab: BTreeMap<TabKey, (Revision, Option<FindSummary>)>,
        /// The square of the last match gone to, for this query.
        at: Option<TabKey>,
    },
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
        /// What was found; `None` where nothing can be searched: an HTML page, a scene, no page.
        summary: Option<FindSummary>,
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
            (Self::Open { query, per_tab, at }, StageFindEvent::Summary { search, summary }) => {
                let of = (search.tab, search.revision);
                if search.query == *query && shown.contains(&of) {
                    if summary.is_some_and(|s| s.current.is_some()) {
                        // The match another square had is not the current one any more, also
                        // where that square is not on screen now and is back later.
                        for (_, other) in per_tab.values_mut() {
                            if let Some(other) = other {
                                other.current = None;
                            }
                        }
                        *at = Some(search.tab);
                    }
                    per_tab.insert(search.tab, (search.revision, summary));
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
    fn searched(&self, tab: TabKey, shown: &[(TabKey, Revision)]) -> Option<Option<FindSummary>> {
        let Self::Open { per_tab, .. } = self else {
            return None;
        };
        let (revision, summary) = per_tab.get(&tab)?;
        shown.contains(&(tab, *revision)).then_some(*summary)
    }

    /// What was found in square `tab`, once it was searched and if it can be.
    pub fn found_in(&self, tab: TabKey, shown: &[(TabKey, Revision)]) -> Option<FindSummary> {
        self.searched(tab, shown)?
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

    /// What was found, for the find row. With one square on screen `2 of 7`, or `7 matches` while
    /// none is the current one; with several `7 hits · 2 squares` (those with a hit in them). `no
    /// matches` where there are none, and nothing for an empty query and while no square was
    /// searched, or none can be.
    pub fn label(&self, shown: &[(TabKey, Revision)]) -> String {
        let found = shown
            .iter()
            .filter_map(|(tab, _)| self.found_in(*tab, shown));
        let found: Vec<FindSummary> = found.collect();
        if found.is_empty() || self.query() == Some("") {
            return String::new();
        }
        let all: usize = found.iter().map(|s| s.matches).sum();
        let current = found.iter().find_map(|s| s.current);
        let squares = found.iter().filter(|s| s.matches > 0).count();
        match (all, current) {
            (0, _) => "no matches".into(),
            _ if shown.len() > 1 => format!("{} · {squares} square{}", hits(all), plural(squares)),
            (_, Some(n)) => format!("{} of {all}", n + 1),
            (1, None) => "1 match".into(),
            (_, None) => format!("{all} matches"),
        }
    }
}

/// `3 hits`: how a square says how much was found in it.
pub fn hits(matches: usize) -> String {
    format!("{matches} hit{}", plural(matches))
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

    /// What a square shows after `n` changes.
    fn revision(n: u64) -> Revision {
        Revision {
            runtime: Some(n),
            ..Revision::default()
        }
    }

    /// What came of searching `tab` for `query`, when it had changed `n` times.
    fn summary(tab: TabKey, n: u64, query: &str, summary: Option<FindSummary>) -> StageFindEvent {
        let search = StageSearch {
            tab,
            query: query.into(),
            revision: revision(n),
        };
        StageFindEvent::Summary { search, summary }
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
        assert_eq!((f.query(), f.label(&shown).as_str()), (Some(""), ""));
        assert!(f.to_search(&shown).is_empty(), "for nothing");

        let f = go(StageFindEvent::Query("order".into()));
        assert_eq!(to_search(&f, &shown), [1, 2, 3]);
        assert_eq!(f.label(&shown), "", "no square was searched yet");
        let f = go(summary(2, 0, "order", found(0)));
        assert_eq!(f.label(&shown), "no matches");
        assert_eq!(to_search(&f, &shown), [1, 3]);
        let f = go(summary(1, 0, "order", found(1)));
        assert_eq!(f.label(&shown), "1 hit · 1 square");
        let f = go(summary(3, 0, "order", found(6)));
        assert_eq!(f.label(&shown), "7 hits · 2 squares");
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
        assert_eq!((f.query(), f.label(&shown).as_str()), (None, ""));
    }

    #[test]
    fn what_was_found_counts_for_what_was_searched_and_nothing_after_it() {
        let mut f = StageFind::default();
        let before = [(1, revision(0)), (2, revision(0))];
        f.apply(StageFindEvent::Open, &before);
        f.apply(StageFindEvent::Query("x".into()), &before);
        f.apply(summary(1, 0, "x", found(9)), &before);
        f.apply(summary(2, 0, "x", found(1)), &before);
        assert_eq!(f.label(&before), "10 hits · 2 squares");
        // One is not on screen.
        assert_eq!(f.label(&before[1..]), "1 match");
        assert_eq!(f.found_in(1, &before[1..]), None);
        // The first shows something else, and the search of what it showed before ends late:
        // before the one of what it shows now, and after it.
        let after = [(1, revision(1)), (2, revision(0))];
        let old = summary(1, 0, "x", found(9));
        f.apply(old.clone(), &after);
        assert_eq!(f.label(&after), "1 hit · 1 square");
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
        assert_eq!(f.label(&shown), "", "nothing was searched");
        assert_eq!(f.found_in(1, &shown), None);
        f.apply(summary(2, 0, "x", found(1)), &shown);
        assert_eq!(f.label(&shown), "1 hit · 1 square");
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
        assert_eq!(f.label(&shown[1..]), "5 matches");
        assert_eq!(f.step(true, Some(2), &shown), Some((1, 1)));
        f.apply(gone_to(2, 1, 5, 0), &shown);
        assert_eq!(current(&f, &shown), [None, Some(0)]);
    }

    #[test]
    fn the_label_of_one_square_says_which_match_is_the_current_one() {
        let label = |matches: Option<usize>, current: Option<usize>| {
            let (mut f, shown) = searched(&[matches]);
            if let (Some(matches), Some(current)) = (matches, current) {
                f.apply(gone_to(1, 0, matches, current), &shown);
            }
            f.label(&shown)
        };
        assert_eq!(label(Some(7), Some(1)), "2 of 7");
        assert_eq!(label(Some(7), None), "7 matches");
        assert_eq!(label(Some(1), None), "1 match");
        assert_eq!(label(Some(1), Some(0)), "1 of 1");
        assert_eq!(label(Some(0), None), "no matches");
        assert_eq!(label(None, None), "", "it cannot be searched");
        // With another beside it, how many there are and in how many squares.
        let (mut f, shown) = searched(&[Some(7), None]);
        f.apply(gone_to(1, 0, 7, 1), &shown);
        assert_eq!(f.label(&shown), "7 hits · 1 square");
        assert_eq!(f.label(&shown[..1]), "2 of 7");
        f.apply(StageFindEvent::Query(String::new()), &shown);
        assert_eq!(f.label(&shown[..1]), "");
        assert_eq!([0, 1, 3].map(hits), ["0 hits", "1 hit", "3 hits"]);
    }

    #[test]
    fn open_query_summary_close() {
        let mut f = FindBar::default();
        f.apply(FindEvent::Query("x".into()));
        assert_eq!(f, FindBar::Closed, "no query while closed");
        f.apply(FindEvent::Open);
        assert_eq!(f.label(), "");
        f.apply(FindEvent::Query("order".into()));
        f.apply(FindEvent::Summary(FindSummary {
            matches: 0,
            current: None,
        }));
        assert_eq!(f.label(), "no matches");
        f.apply(FindEvent::Summary(FindSummary {
            matches: 12,
            current: Some(2),
        }));
        f.apply(FindEvent::Open);
        assert_eq!(f.label(), "3 of 12");
        assert_eq!(f.query(), Some("order"));
        f.apply(FindEvent::Close);
        assert_eq!(f.query(), None);
        f.apply(FindEvent::Summary(FindSummary::default()));
        assert_eq!(f, FindBar::Closed);
    }
}
