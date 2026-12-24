//! Find in page: the find bar's state ([`FindBar`]), moved by [`FindBar::apply`], and that of a
//! find through every square on screen at once ([`StageFind`], moved by [`StageFind::apply`]).
//!
//! In a document the matching, highlighting and scrolling are the document view's
//! (`rweb_flow`'s find). The bar keeps the query and the last summary the view reported
//! (`3 of 12`), and goes back to `Closed` when the user closes it or the tab navigates.
//!
//! The view tree of an interactive page is searched here ([`find_in_page`]), by the same rules as
//! a document: a match is within one text the page shows, over the runs of a paragraph. An HTML
//! page and a scene are not searched.
//!
//! A find through the stage has one query and what was found of it in each square, with what the
//! square showed then ([`Revision`]). Whether that still counts is not kept but seen when it is
//! read, by what the squares on screen show at the time: of one that shows something else since, or
//! is not on screen, it does not. The squares left are the ones to search
//! ([`StageFind::to_search`]), and what comes of a search that is not one of these any more, of an
//! older query or an older page, is dropped. The window's find is [`crate::tabs::Tabs`]'s, which
//! knows what the squares show.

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
        /// What came of searching each square for it, and what the square showed then.
        per_tab: BTreeMap<TabKey, (Revision, Option<FindSummary>)>,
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
                }
            }
            (_, StageFindEvent::Close) => *self = Self::Closed,
            (Self::Closed, _) | (Self::Open { .. }, StageFindEvent::Open) => {}
            (Self::Open { query, per_tab }, StageFindEvent::Query(new)) => {
                if new != *query {
                    *query = new;
                    per_tab.clear();
                }
            }
            (Self::Open { query, per_tab }, StageFindEvent::Summary { search, summary }) => {
                let of = (search.tab, search.revision);
                if search.query == *query && shown.contains(&of) {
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

    /// `7 hits · 2 squares` (those with a hit in them), `no matches`, or nothing for an empty query
    /// and while no square was searched, or none can be.
    pub fn total_label(&self, shown: &[(TabKey, Revision)]) -> String {
        let found = shown
            .iter()
            .filter_map(|(tab, _)| self.found_in(*tab, shown));
        let found: Vec<usize> = found.map(|s| s.matches).collect();
        if found.is_empty() || self.query() == Some("") {
            return String::new();
        }
        let hits: usize = found.iter().sum();
        let squares = found.iter().filter(|matches| **matches > 0).count();
        let plural = |n: usize| if n == 1 { "" } else { "s" };
        match hits {
            0 => "no matches".into(),
            _ => format!(
                "{hits} hit{} · {squares} square{}",
                plural(hits),
                plural(squares)
            ),
        }
    }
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
        .into_iter()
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
        assert_eq!((f.query(), f.total_label(&shown).as_str()), (Some(""), ""));
        assert!(f.to_search(&shown).is_empty(), "for nothing");

        let f = go(StageFindEvent::Query("order".into()));
        assert_eq!(to_search(&f, &shown), [1, 2, 3]);
        assert_eq!(f.total_label(&shown), "", "no square was searched yet");
        let f = go(summary(2, 0, "order", found(0)));
        assert_eq!(f.total_label(&shown), "no matches");
        assert_eq!(to_search(&f, &shown), [1, 3]);
        let f = go(summary(1, 0, "order", found(1)));
        assert_eq!(f.total_label(&shown), "1 hit · 1 square");
        let f = go(summary(3, 0, "order", found(6)));
        assert_eq!(f.total_label(&shown), "7 hits · 2 squares");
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
        assert_eq!((f.query(), f.total_label(&shown).as_str()), (None, ""));
    }

    #[test]
    fn what_was_found_counts_for_what_was_searched_and_nothing_after_it() {
        let mut f = StageFind::default();
        let before = [(1, revision(0)), (2, revision(0))];
        f.apply(StageFindEvent::Open, &before);
        f.apply(StageFindEvent::Query("x".into()), &before);
        f.apply(summary(1, 0, "x", found(9)), &before);
        f.apply(summary(2, 0, "x", found(1)), &before);
        assert_eq!(f.total_label(&before), "10 hits · 2 squares");
        // One is not on screen.
        assert_eq!(f.total_label(&before[1..]), "1 hit · 1 square");
        assert_eq!(f.found_in(1, &before[1..]), None);
        // The first shows something else, and the search of what it showed before ends late:
        // before the one of what it shows now, and after it.
        let after = [(1, revision(1)), (2, revision(0))];
        let old = summary(1, 0, "x", found(9));
        f.apply(old.clone(), &after);
        assert_eq!(f.total_label(&after), "1 hit · 1 square");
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
        assert_eq!(f.total_label(&shown), "", "nothing was searched");
        assert_eq!(f.found_in(1, &shown), None);
        f.apply(summary(2, 0, "x", found(1)), &shown);
        assert_eq!(f.total_label(&shown), "1 hit · 1 square");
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
