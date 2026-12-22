//! What the browser does ahead of a navigation the user may be about to make. The window calls
//! one function, [`Tabs::may_go`](crate::tabs::Tabs::may_go), with where the user may go next
//! ([`MayGo`]), and only that function decides what is done about it:
//!
//! | The user | Where | What is done |
//! |---|---|---|
//! | rests the pointer on a link | the page's own origin | its page is fetched ahead ([`rweb_runtime::ahead`]) |
//! | rests the pointer on a link | another origin the policy lets the link go to in this browser | a connection to it is opened ([`rweb_runtime::Runtime::connect_ahead`]) |
//! | types an address | an origin a tab of the window has shown a page of | a connection to it is opened |
//! | anything else | | nothing ([`NotAhead`] says why) |
//!
//! A connection opened ahead carries the handshake and nothing else, and the runtime's switch,
//! the fetcher's bounds and its pool decide whether one is opened at all (see
//! [`rweb_runtime::transport::NotConnected`]).

use std::fmt;

use rweb_runtime::ahead::{AheadPhase, NotFetched};
use rweb_runtime::transport::{LocalFuture, NotConnected};

/// Where the user may go next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MayGo<'a> {
    /// To what is typed in the URL bar so far, as Enter would open it now.
    Typed(&'a str),
    /// To a link of a page: the pointer rests on it.
    Link {
        /// The tab that shows the page ([`crate::tabs::Tabs::id`]).
        tab: u64,
        /// The link, as the page wrote it.
        href: &'a str,
    },
}

/// What is being done ahead of a navigation: a future to poll, which abandons it when dropped.
pub enum Ahead {
    /// The link's page is being fetched.
    Page(LocalFuture<AheadPhase>),
    /// A connection to its origin is being opened.
    Connection(LocalFuture<Result<(), NotConnected>>),
}

impl Ahead {
    /// Sees it to its end, however it ends: a navigation needs none of it.
    pub async fn done(self) {
        match self {
            Self::Page(fetch) => drop(fetch.await),
            Self::Connection(opening) => drop(opening.await),
        }
    }
}

impl fmt::Debug for Ahead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Page(_) => "Page",
            Self::Connection(_) => "Connection",
        })
    }
}

/// Why nothing is done ahead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotAhead {
    /// The text typed is not an address the browser opens (why).
    NoAddress(String),
    /// No tab of the window has shown a page of the origin typed.
    NeverShown,
    /// The tab is hidden.
    Hidden,
    /// The tab shows no page of the Rust engine.
    NotShowing,
    /// The link does not resolve (why).
    BadLink(String),
    /// The policy does not let the link go there in this browser.
    NotAllowed,
    /// The link's page is not fetched ahead.
    NotFetched(NotFetched),
}

impl fmt::Display for NotAhead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoAddress(why) => write!(f, "it is not an address to open: {why}"),
            Self::NeverShown => f.write_str("no tab has shown a page of that origin"),
            Self::Hidden => f.write_str("the tab is hidden"),
            Self::NotShowing => f.write_str("the tab shows no page"),
            Self::BadLink(why) => write!(f, "the link does not resolve: {why}"),
            Self::NotAllowed => f.write_str("the policy does not let the link go there"),
            Self::NotFetched(why) => why.fmt(f),
        }
    }
}

impl std::error::Error for NotAhead {}
