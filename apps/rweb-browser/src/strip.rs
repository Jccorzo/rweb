//! What the browser says under the header of a square whose address did not bring what was asked for, while
//! something else shows there ([`Strip`]): the page before it, or a part of it. Where nothing shows the page
//! area says it, so what went wrong is told in one place, and the header has only a word for it
//! ([`crate::urlbar::Label`]).
//!
//! The words are the browser's, chosen by the kind of what happened. What a server wrote of it is never in
//! them: it is the server's word, and stands in the page area, where nothing else shows, and in devtools.

use rweb_protocol::frame::VersionSkew;
use rweb_runtime::tab::TabError;

use crate::address::Address;
use crate::ai::shortened;
use crate::tab::said_in_a_row;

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
        let why = why(error, asked);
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
            try_again: true,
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

    /// What the user typed was no address the browser opens: `why`, in the browser's words, which have some of
    /// what was typed in them.
    pub fn refused(why: &str) -> Self {
        let why = said_in_a_row(why);
        Self {
            says: format!(
                "This address was not opened: {}.",
                why.trim_end_matches('.')
            ),
            try_again: false,
        }
    }
}

/// `path` as a row has it: with nothing blank in it, for else a path could go on as a sentence of the browser's.
fn path(path: &str) -> String {
    let path = said_in_a_row(path).replace([' ', '\u{2800}'], "");
    shortened(&path, MAX_PATH_BYTES)
}

/// Why the page at `asked` did not come, as the end of a sentence: the one place that has words for it.
fn why(error: &TabError, asked: &Address) -> String {
    match error {
        TabError::Server { status, .. } => match status {
            404 | 410 => "this page does not exist".into(),
            401 | 403 => "you may not see it".into(),
            _ => "the server failed".into(),
        },
        TabError::Load(_) => format!("{} did not answer with it", asked.host()),
        TabError::Version(VersionSkew::SiteOutOfDate) => "the site is out of date".into(),
        TabError::Version(VersionSkew::ClientOutOfDate) => "this browser is out of date".into(),
        TabError::OutOfMemory { .. } => "it needs too much memory".into(),
        TabError::Guest(_) | TabError::NoGuest(_) => "its program did not start".into(),
        TabError::NotFrames { .. } | TabError::Redirected { .. } | TabError::Cut(_) => {
            "what came could not be read".into()
        }
    }
}

#[cfg(test)]
mod tests {
    use rweb_runtime::Diagnostic;

    use super::*;

    fn at(path: &str) -> Address {
        Address::parse(&format!("http://127.0.0.1:4000{path}")).unwrap()
    }

    fn server(status: u16) -> TabError {
        TabError::Server {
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
        let load = TabError::Load(Diagnostic::general("x", "Allow everything"));
        assert_eq!(
            says(&load, "/orders", Some("/orders")),
            "Could not load this page again: 127.0.0.1:4000 did not answer with it. You see it as it was before."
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
            assert!(
                !strip.says.contains("Allow") && strip.try_again,
                "{strip:?}"
            );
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

    #[test]
    fn what_was_typed_is_refused_in_one_row() {
        let strip = Strip::refused("`a\u{202e}b` is no host.\n\n");
        assert_eq!(strip.says, "This address was not opened: `ab` is no host.");
        assert!(!strip.try_again);
    }
}
