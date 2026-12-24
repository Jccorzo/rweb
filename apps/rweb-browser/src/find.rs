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
//! A find through the stage has one query and what was found of it in each square. A summary says
//! which query it is of, so one of an older query counts for nothing; what was found in a square
//! goes when the square shows something else or is not on screen any more. The squares that have
//! none yet are the ones to search ([`StageFind::to_search`]). The window's is
//! [`crate::tabs::Tabs`]'s, which knows what is on screen.

use std::collections::BTreeMap;
use std::ops::Range;

use rweb::doc::{DocBlock, InlineSpan};
use rweb_flow::find::{CaseMode, FindOptions, FindTicket, search};
use rweb_flow::flat::DocIndex;
use rweb_flow::flow::FindSummary;
use rweb_view::NodeId;

use crate::page::PageFrame;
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

/// A find through the squares on screen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum StageFind {
    /// Not shown.
    #[default]
    Closed,
    /// Shown.
    Open {
        /// The query.
        query: String,
        /// What was found of it, in each square searched.
        per_tab: BTreeMap<TabKey, FindSummary>,
    },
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
        /// The square.
        tab: TabKey,
        /// What for.
        query: String,
        /// What was found.
        summary: FindSummary,
    },
    /// What a square shows changed: it is to be searched again.
    Changed(TabKey),
    /// These squares are on screen now.
    OnScreen(Vec<TabKey>),
    /// Close it.
    Close,
}

impl StageFind {
    /// The transition function.
    pub fn apply(&mut self, event: StageFindEvent) {
        match (&mut *self, event) {
            (Self::Closed, StageFindEvent::Open) => {
                *self = Self::Open {
                    query: String::new(),
                    per_tab: BTreeMap::new(),
                }
            }
            (_, StageFindEvent::Close) => *self = Self::Closed,
            (Self::Closed, _) | (Self::Open { .. }, StageFindEvent::Open) => {}
            (Self::Open { query, per_tab }, event) => match event {
                StageFindEvent::Query(new) if new != *query => {
                    *query = new;
                    per_tab.clear();
                }
                StageFindEvent::Summary {
                    tab,
                    query: of,
                    summary,
                } if of == *query => {
                    per_tab.insert(tab, summary);
                }
                StageFindEvent::Changed(tab) => {
                    per_tab.remove(&tab);
                }
                StageFindEvent::OnScreen(tabs) => per_tab.retain(|tab, _| tabs.contains(tab)),
                _ => {}
            },
        }
    }

    /// The query, while open.
    pub fn query(&self) -> Option<&str> {
        match self {
            Self::Open { query, .. } => Some(query),
            Self::Closed => None,
        }
    }

    /// What was found in square `tab`, once it was searched.
    pub fn found_in(&self, tab: TabKey) -> Option<FindSummary> {
        match self {
            Self::Open { per_tab, .. } => per_tab.get(&tab).copied(),
            Self::Closed => None,
        }
    }

    /// Which of the squares `on_screen` are still to be searched for the query. None for an empty
    /// one.
    pub fn to_search(&self, on_screen: &[TabKey]) -> Vec<TabKey> {
        match self {
            Self::Open { query, per_tab } if !query.is_empty() => {
                let left = on_screen.iter().filter(|t| !per_tab.contains_key(t));
                left.copied().collect()
            }
            _ => Vec::new(),
        }
    }

    /// `7 hits · 2 squares` (those with a hit in them), `no matches`, or nothing for an empty query
    /// and while no square was searched.
    pub fn total_label(&self) -> String {
        let per_tab = match self {
            Self::Open { query, per_tab } if !query.is_empty() && !per_tab.is_empty() => per_tab,
            _ => return String::new(),
        };
        let hits: usize = per_tab.values().map(|s| s.matches).sum();
        let squares = per_tab.values().filter(|s| s.matches > 0).count();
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

    fn found(matches: usize) -> FindSummary {
        FindSummary {
            matches,
            current: None,
        }
    }

    #[test]
    fn a_find_through_the_stage_counts_each_square_once_searched() {
        let mut f = StageFind::default();
        let summary = |tab, query: &str, matches| StageFindEvent::Summary {
            tab,
            query: query.into(),
            summary: found(matches),
        };
        f.apply(StageFindEvent::Query("x".into()));
        f.apply(summary(1, "", 3));
        assert_eq!(f, StageFind::Closed, "nothing while closed");
        f.apply(StageFindEvent::Open);
        assert_eq!((f.query(), f.total_label().as_str()), (Some(""), ""));
        assert!(f.to_search(&[1, 2]).is_empty(), "for nothing");

        f.apply(StageFindEvent::Query("order".into()));
        assert_eq!(f.to_search(&[1, 2, 3]), [1, 2, 3]);
        assert_eq!(f.total_label(), "", "no square was searched yet");
        f.apply(summary(2, "order", 0));
        assert_eq!(f.total_label(), "no matches");
        assert_eq!(f.to_search(&[1, 2, 3]), [1, 3]);
        f.apply(summary(1, "order", 1));
        assert_eq!(f.total_label(), "1 hit · 1 square");
        f.apply(summary(3, "order", 6));
        assert_eq!(f.total_label(), "7 hits · 2 squares");
        assert_eq!(f.found_in(3), Some(found(6)));
        assert_eq!(f.found_in(4), None);
        // Asked for again, it stays as it is.
        let before = f.clone();
        f.apply(StageFindEvent::Open);
        f.apply(StageFindEvent::Query("order".into()));
        assert_eq!(f, before);

        // What a square shows now is not what was searched, and one off the screen is not counted.
        f.apply(StageFindEvent::Changed(1));
        assert_eq!(f.to_search(&[1, 2, 3]), [1]);
        f.apply(StageFindEvent::OnScreen(vec![1, 2]));
        assert_eq!(f.total_label(), "no matches");
        assert_eq!(f.found_in(3), None);

        // A search for the query before ends late.
        f.apply(StageFindEvent::Query("orders".into()));
        assert_eq!(f.to_search(&[1, 2]), [1, 2]);
        f.apply(summary(1, "order", 9));
        assert_eq!(f.found_in(1), None);
        f.apply(StageFindEvent::Close);
        assert_eq!((f.query(), f.total_label().as_str()), (None, ""));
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
