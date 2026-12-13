//! Find in page: the find bar's state ([`FindBar`]), moved by [`FindBar::apply`].
//!
//! Find works on document pages; the matching, highlighting and scrolling are the document
//! view's (`rweb_flow`'s find). The bar keeps the query and the last summary the view reported
//! (`3 of 12`), and goes back to `Closed` when the user closes it or the tab navigates.

use rweb_flow::flow::FindSummary;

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

#[cfg(test)]
mod tests {
    use super::*;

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
