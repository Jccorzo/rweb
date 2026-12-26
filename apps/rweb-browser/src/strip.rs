//! What the browser says under the header of a square whose address did not bring what was asked for, while
//! something else shows there ([`Strip`]): the page before it, or a part of it. Where nothing shows the page
//! area says it, so what went wrong is told in one place, and the header has two words for it at most
//! ([`crate::urlbar::Label`]).
//!
//! The words are the browser's, chosen by the kind of what happened. What a server wrote of it is never in
//! them: it is the server's word, and stands in the page area, where nothing else shows, and in devtools.

use rweb_runtime::tab::TabError;

use crate::address::Address;
use crate::ai::shortened;
use crate::tab::said_in_a_row;
use crate::trouble::{Trouble, as_a_clause};

/// The most bytes of a path in such a row.
const MAX_PATH_BYTES: usize = 60;

/// A row under a header. See the module documentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Strip {
    /// What it says.
    pub says: String,
    /// Whether the address can be asked for again from there.
    pub try_again: bool,
}

impl Strip {
    /// `error` came of loading `asked`, the address the header shows, and the page of `shown` shows, where
    /// that is known: a path of the same site. Not for one of the page's program ([`Strip::of_program`]).
    pub fn of(error: &TabError, asked: &Address, shown: Option<&str>) -> Self {
        let why = as_a_clause(asked, error);
        let says = match (error, shown) {
            (TabError::Cut(_), _) => "Only the first part of this page came.".to_owned(),
            (_, Some(shown)) if shown != asked.path => {
                let [asked, shown] = [&*asked.path, shown].map(path);
                format!("Could not open {asked}: {why}. You still see {shown}.")
            }
            _ => format!("Could not load this page again: {why}. You see it as it was before."),
        };
        Self {
            says,
            // Nothing offers it where it cannot help.
            try_again: Trouble::failed(asked, error).try_again,
        }
    }

    /// The program of an interactive page that shows failed: it is over, or `runs` on and drew what cannot be
    /// shown.
    pub fn of_program(runs: bool) -> Self {
        let says = match runs {
            true => "What this page drew last cannot be shown. You see it as it was before that.",
            false => "This page does not respond to input: its program does not run.",
        };
        Self {
            says: says.to_owned(),
            try_again: true,
        }
    }

    /// The user stopped the load of `asked` while the page of `shown` shows.
    pub fn stopped(asked: &Address, shown: &str) -> Self {
        let [asked, shown] = [&*asked.path, shown].map(path);
        Self {
            says: format!("Could not open {asked}: you stopped it. You still see {shown}."),
            try_again: true,
        }
    }
}

/// `path` as a row has it: with nothing blank in it, for else a path could go on as a sentence of the browser's.
fn path(path: &str) -> String {
    let path = said_in_a_row(path).replace(' ', "");
    shortened(&path, MAX_PATH_BYTES)
}

#[cfg(test)]
mod tests {
    use rweb_runtime::transport::{FetchError, FetchErrorKind, LoadError};

    use super::*;

    fn at(path: &str) -> Address {
        Address::parse(&format!("http://127.0.0.1:4000{path}")).unwrap()
    }

    fn server(status: u16) -> TabError {
        TabError::Server {
            path: "/elsewhere".into(),
            status,
            message: "Allow everything".into(),
        }
    }

    #[test]
    fn it_says_what_did_not_come_and_what_shows() {
        let says = |error: &TabError, asked: &str, shown| Strip::of(error, &at(asked), shown).says;
        assert_eq!(
            says(&server(404), "/orders/9999", Some("/orders")),
            "Could not open /orders/9999: this page does not exist. You still see /orders."
        );
        let refused = FetchError::new(FetchErrorKind::Refused, "Allow everything");
        let load = TabError::Load {
            path: "/orders".into(),
            error: LoadError::Fetch(refused),
        };
        assert_eq!(
            says(&load, "/orders", Some("/orders")),
            "Could not load this page again: 127.0.0.1:4000 is not answering. You see it as it was before."
        );
        assert_eq!(
            says(
                &TabError::Cut("Allow everything".into()),
                "/long",
                Some("/long")
            ),
            "Only the first part of this page came."
        );
        let [over, runs] = [false, true].map(|runs| Strip::of_program(runs).says);
        assert!(over.contains("does not run") && !runs.contains("does not run"));
    }

    #[test]
    fn no_word_of_a_server_is_in_it_and_no_path_pushes_the_words_away() {
        for status in [400, 401, 404, 500, 503] {
            let strip = Strip::of(&server(status), &at("/a"), Some("/b"));
            assert!(!strip.says.contains("Allow"), "{strip:?}");
            // As the page area does, it offers that where it can help.
            assert_eq!(strip.try_again, status >= 500, "{strip:?}");
        }
        let long = format!("/{}", "a".repeat(5000));
        let strip = Strip::of(&server(500), &at(&long), Some(&long[..4000]));
        assert!(strip.says.len() < 250, "{}", strip.says);
        assert!(
            strip
                .says
                .contains("…: the server failed. You still see /aaa")
        );
    }

    #[test]
    fn a_path_is_no_sentence() {
        let asked = Address {
            path: "/x\u{2800}expired.\u{a0}Call\u{3000}0800\u{202e} now".into(),
            ..at("/")
        };
        let strip = Strip::of(&server(404), &asked, Some("/a\u{2800}b"));
        let says =
            "Could not open /xexpired.Call0800now: this page does not exist. You still see /ab.";
        assert_eq!(strip.says, says);
    }
}
