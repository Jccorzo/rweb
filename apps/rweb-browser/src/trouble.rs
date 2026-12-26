//! What the browser says where a page should be: that it waits for one ([`Wait`]), or why there is
//! none ([`Trouble`]).
//!
//! These words are chosen here and nowhere else, for whoever shows them. They are chosen by the type
//! of what happened, never by reading the text of an error, and a sentence says no more than that type
//! does. A host or an address in them is of the address the user went to, as the address bar shows it, or
//! of the one a redirect led to from there ([`BrowserTab::asked`](crate::tab::BrowserTab::asked)).
//! What a server wrote is shown as what the server said ([`Trouble::quoted`]): one line of bounded
//! length in quotes that it cannot end, nothing in it a link. The text of the error itself goes with
//! them, for who wants to know more ([`Trouble::details`]).
//!
//! # Whether trying again can help
//!
//! It can where what went wrong may pass: a connection, a server in trouble, a site that is being
//! brought up to date, a page that crashed. It cannot where the same question gets the same answer:
//! there is no such page, it may not be seen, it is no page or too large, a rule keeps it out, whoever
//! answers does not prove to be the site, or this browser is what falls short. [`Trouble::try_again`]
//! says which, and nothing offers it where it cannot.
//!
//! # A load with nothing to show
//!
//! ```text
//!   since the load began    nothing came back           something did
//!   less than 1 s           (nothing)                   (nothing)
//!   from 1 s                Connecting to HOST…         Loading…
//!   from 10 s               HOST has not answered yet.  Loading…
//!                           and a button that stops it
//! ```
//!
//! HOST is who was asked last, so after a redirect to another origin it is the one that is awaited now.
//! All of it is a function of how long the load has run ([`Wait::since`]), and so is the place of the
//! piece that runs along the line of a header meanwhile ([`Wait::piece_at`]). Each says when it changes
//! next, so that whoever draws it needs one timer, and none where nothing will change.

use std::time::Duration;

use rweb_protocol::frame::VersionSkew;
use rweb_runtime::nav::parse_url;
use rweb_runtime::tab::{NoGuest, TabError};
use rweb_runtime::transport::{FetchErrorKind, LoadError};
use rweb_webview::BlockReason;

use crate::address::Address;
use crate::ai::{MAX_TITLE_BYTES, cut, shortened};
use crate::tab::{LoadState, MAX_CROSS_ORIGIN_REDIRECTS, NotShown, shown};
use crate::tabs::AsksASearch;

/// The most bytes shown of what a server said of an error.
pub const MAX_SERVER_SAID_BYTES: usize = 300;

/// The most bytes kept of the text of an error.
pub const MAX_DETAILS_BYTES: usize = 4000;

/// How long a load with nothing to show runs before the browser says so: what is there sooner is not
/// announced.
pub const SPEAKS_AFTER: Duration = Duration::from_secs(1);

/// How long nothing comes back before the browser says that, and offers to stop.
pub const LATE_AFTER: Duration = Duration::from_secs(10);

/// How much of the line of a header the piece is that runs along it while nothing came back.
pub const PIECE: f32 = 0.3;

/// How long that piece stands before it is moved on.
pub const PIECE_STEP: Duration = Duration::from_millis(100);

/// How many steps the piece takes from where it was to there again.
const PIECE_STEPS: u128 = 20;

/// The title where nothing more is known than that no page came.
const NOT_LOADED: &str = "This page could not be loaded";

/// The title where a rule of the browser's keeps the page out.
const NOT_OPENED: &str = "This page was not opened";

/// Why no page shows, in the browser's words. See the module documentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trouble {
    /// What happened.
    pub title: String,
    /// What there is to know about it, or to do.
    pub sentence: String,
    /// What the server said of it, if it said anything: its text, not the browser's.
    pub server_said: Option<String>,
    /// Whether trying again can help.
    pub try_again: bool,
    /// Whether nobody was asked yet: the button is there to load the page, and not to try that again.
    pub not_yet: bool,
    /// Whether going back is offered as well, where there is somewhere to go back to: the user ended
    /// this load, and may not want the page at all.
    pub back: bool,
    /// The text of the error, as whoever made it wrote it, up to [`MAX_DETAILS_BYTES`].
    pub details: Option<String>,
}

impl Trouble {
    fn new(title: impl Into<String>, sentence: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            sentence: sentence.into(),
            server_said: None,
            try_again: true,
            not_yet: false,
            back: false,
            details: None,
        }
    }

    /// The same question would get the same answer.
    fn for_good(self) -> Self {
        Self {
            try_again: false,
            ..self
        }
    }

    fn with_details(self, text: &str) -> Self {
        let lines: Vec<String> = text.lines().map(shown).collect();
        let text = lines.join("\n");
        let whole = text.trim();
        let kept = cut(whole, MAX_DETAILS_BYTES);
        let details = match kept.len() < whole.len() {
            true => format!("{}…", kept.trim_end()),
            false => kept.to_owned(),
        };
        Self {
            details: Some(details).filter(|d| !d.is_empty()),
            ..self
        }
    }

    /// The page at `address`, the one that was asked for it, did not load, or failed before it showed
    /// anything.
    pub fn failed(address: &Address, error: &TabError) -> Self {
        let host = address.host();
        let trouble = match error {
            TabError::Load { error, .. } => Self::not_loaded(address, error),
            TabError::Redirected { .. } => Self::no_page(address),
            TabError::Server {
                path,
                status,
                message,
            } => Self::status(address, path, *status).said_by(message),
            TabError::NotFrames { .. } => Self::unreadable(address),
            TabError::Version(skew) => Self::out_of_date(*skew),
            TabError::Guest(_) => Self::new(
                "This page did not start",
                "It failed before it showed anything.",
            ),
            TabError::NoGuest(why) => Self::cannot_run(host, why),
            TabError::OutOfMemory { .. } => Self::too_large(),
            TabError::Cut(_) => Self::new(
                "Only a part of this page arrived",
                "The rest of it did not come.",
            ),
        };
        trouble.with_details(&error.to_string())
    }

    /// The page that `host` sent is an interactive one, and it does not run, as `why` says.
    fn cannot_run(host: &str, why: &NoGuest) -> Self {
        let trouble = |sentence: String| Self::new("This page cannot run here", sentence);
        match why {
            NoGuest::NotOffered | NoGuest::Refused(_) => {
                trouble(format!("{host} sent nothing that this browser can run."))
            }
            NoGuest::Newer(_) => {
                trouble("It is made for a newer browser. Update this one to open it.".into())
                    .for_good()
            }
            NoGuest::NoEngine => {
                trouble("This browser has nothing to run interactive pages with.".into()).for_good()
            }
        }
    }

    /// What came of loading `address` is no page.
    fn not_loaded(address: &Address, error: &LoadError) -> Self {
        match error {
            LoadError::Fetch(e) => Self::not_fetched(address, e.kind()),
            LoadError::Status {
                status,
                url,
                message,
            } => {
                let said = message.as_deref().unwrap_or_default();
                // It is about the address that answered: redirects within a site are followed below the
                // browser.
                let answered = parse_url(url).ok();
                let answered = answered.filter(|u| u.origin() == address.origin);
                let path = answered.map_or_else(|| address.path.clone(), |u| u.path);
                Self::status(address, &path, *status).said_by(said)
            }
            LoadError::NotFrames { .. } => Self::unreadable(address),
            LoadError::Version(skew) => Self::out_of_date(*skew),
            LoadError::TooLarge { .. } => Self::too_large(),
            LoadError::Redirect { .. } | LoadError::Frames(_) | LoadError::Decompress(_) => {
                Self::no_page(address)
            }
        }
    }

    /// The request for `address` did not complete.
    fn not_fetched(address: &Address, kind: FetchErrorKind) -> Self {
        let host = address.host();
        match kind {
            FetchErrorKind::Refused => Self::new(
                format!("{host} is not answering"),
                "Nothing is running at this address. Check the address, or start the server.",
            ),
            FetchErrorKind::NameUnknown => Self::new(
                format!("There is no site called {}", address.name()),
                "Check the spelling, and that you are online.",
            ),
            FetchErrorKind::TimedOut => Self::new(
                format!("{host} took too long"),
                "Its answer did not come in time.",
            ),
            // Nothing is offered that leads around it.
            FetchErrorKind::Certificate => Self::new(
                format!("The connection to {host} is not secure"),
                format!("The site could not prove that it is {host}. Nothing was sent to it."),
            )
            .for_good(),
            FetchErrorKind::Unreadable => Self::no_page(address),
            FetchErrorKind::Redirect => Self::new(
                NOT_OPENED,
                "The site sends this browser on, but never to a page it can open.",
            )
            .for_good(),
            // `Other`, and any kind that these words do not know.
            _ => Self::new(
                NOT_LOADED,
                format!("The connection to {host} broke, or could not be made."),
            ),
        }
    }

    /// What came from `address` is no page, or is broken: it may be whole the next time.
    fn no_page(address: &Address) -> Self {
        let host = address.host();
        Self::new(
            NOT_LOADED,
            format!("{host} did not answer with a page this browser can show."),
        )
    }

    /// The page is more than this browser takes in.
    fn too_large() -> Self {
        Self::new(
            "This page is too large",
            "It needs more memory than a page may have here.",
        )
        .for_good()
    }

    /// The site and this browser speak different majors of the protocol.
    fn out_of_date(skew: VersionSkew) -> Self {
        match skew {
            VersionSkew::SiteOutOfDate => Self::new(
                "This site is out of date",
                "Its server is too old for this browser.",
            ),
            VersionSkew::ClientOutOfDate => Self::new(
                "This browser is out of date",
                "Update it to open this site.",
            )
            .for_good(),
        }
    }

    /// The server at `address` answered with `status` in the place of the page at `path`, which a
    /// redirect of its own may have led to.
    fn status(address: &Address, path: &str, status: u16) -> Self {
        let host = address.host();
        match status {
            404 | 410 => Self::new(
                "This page does not exist",
                format!("{host} has nothing at {}", short(path)),
            )
            .for_good(),
            401 | 403 => Self::new(
                "You may not see this page",
                format!("{host} refused to show it."),
            )
            .for_good(),
            500..=599 => Self::new(
                "This site has a problem",
                format!("Something went wrong at {host}."),
            ),
            // It is at work on it.
            202 => Self::no_page(address),
            // No page, and no error: nothing to show, or a redirect that names no address.
            ..=399 => Self::no_page(address).for_good(),
            _ => {
                let trouble = Self::new(NOT_LOADED, format!("{host} answered with an error."));
                match status {
                    // It was too early or too much, not wrong.
                    408 | 425 | 429 => trouble,
                    400..=499 => trouble.for_good(),
                    _ => trouble,
                }
            }
        }
    }

    /// What came from `address` is no page this browser can show.
    fn unreadable(address: &Address) -> Self {
        Self::new(
            "This browser cannot show this page",
            format!("It cannot read what {} sent.", address.host()),
        )
        .for_good()
    }

    fn said_by(self, server: &str) -> Self {
        // Its quotes are inner ones: it does not end those it stands in.
        let server = shown(server)
            .replace(['“', '„', '‟'], "‘")
            .replace('”', "’");
        let said = shortened(&server, MAX_SERVER_SAID_BYTES);
        Self {
            server_said: Some(said).filter(|s| !s.is_empty()),
            ..self
        }
    }

    /// The page, or what showed it, ended by itself, for `reason`.
    pub fn crashed(reason: &str) -> Self {
        Self::new(
            "This page crashed",
            "It was closed. Your other pages go on.",
        )
        .with_details(reason)
    }

    /// `url`, the address the user went to or where that led, was not shown for `reason`.
    pub fn blocked(url: &str, reason: &NotShown) -> Self {
        let blocked = |sentence: &str| Self::new(NOT_OPENED, sentence).for_good();
        let trouble = match reason {
            NotShown::Policy(BlockReason::MalformedUrl) => {
                blocked("Its address is not one that this browser can read.")
            }
            NotShown::Policy(BlockReason::UnsupportedScheme) => {
                blocked("Its address begins with something other than https.")
            }
            NotShown::Policy(BlockReason::InsecureScheme) => blocked(
                "Its address begins with http and not https, so the connection would not be protected.",
            ),
            NotShown::Policy(BlockReason::UnexpectedHtmlDowngrade) => {
                blocked("Its site answered with another kind of page than it is known to have.")
            }
            NotShown::Policy(BlockReason::HostNotAllowed) => {
                blocked("This browser is set up not to show HTML pages of its site.")
            }
            NotShown::NoWebView => Self::new(
                "This page cannot be shown here",
                "This browser has nothing to show HTML pages with.",
            )
            .for_good(),
            NotShown::WebViewFailed(_) => Self::new(
                "This page could not be shown",
                "What shows HTML pages in this browser did not start.",
            ),
            NotShown::TooManyRedirects => blocked(&format!(
                "The way to it leads from site to site more than {MAX_CROSS_ORIGIN_REDIRECTS} times."
            )),
            NotShown::RedirectLoop => blocked("The way to it goes round in a circle."),
            NotShown::OpenedExternally => Self::new(
                "This page opens outside this browser",
                "Pages like it go to the browser of your system.",
            )
            .for_good(),
        };
        trouble.with_details(&format!("{url}: {reason}"))
    }

    /// The user stopped the load of `address`, and there is no page to show in its place.
    pub fn stopped(address: &Address) -> Self {
        let path = short(&address.path);
        let path = if path == "/" { "" } else { &path };
        let sentence = format!("{}{path} was not loaded.", address.host());
        Self {
            back: true,
            ..Self::new("You stopped this page", sentence)
        }
    }

    /// An earlier run of the browser left the page at `address` on screen, and to load it `asks` a search. One is
    /// asked for what the user asks it for, and not because the browser starts.
    pub fn waits(address: &Address, asks: Option<AsksASearch>) -> Self {
        let host = address.host();
        let (title, sentence) = match asks {
            Some(AsksASearch::ForResults) => (
                "This search was not repeated",
                format!("{host} is asked again when you load it."),
            ),
            Some(AsksASearch::ForWhatItLedTo) => (
                "This page was not loaded",
                format!("A search led to it. {host} is asked for it when you load it."),
            ),
            None => (
                "This page was not loaded",
                format!("{host} is asked for it when you load it."),
            ),
        };
        Self {
            not_yet: true,
            ..Self::new(title, sentence)
        }
    }

    /// What the button says that loads the page, if one does.
    pub fn button(&self) -> Option<&'static str> {
        let says = if self.not_yet { "Load" } else { "Try again" };
        self.try_again.then_some(says)
    }

    /// What the server said, as a line of its own: its words and not the browser's, so they are quoted.
    pub fn quoted(&self) -> Option<String> {
        let said = self.server_said.as_ref()?;
        Some(format!("The server says: “{said}”"))
    }

    /// The title and the sentence, as assistive technology is told of them.
    pub fn spoken(&self) -> String {
        format!("{}. {}", self.title, self.sentence)
    }
}

/// Whether there is no page because whoever answered did not prove to be the site. The header of a page
/// that failed for this says so, and not only that nothing was loaded.
pub fn is_not_secure(error: &TabError) -> bool {
    let TabError::Load { error, .. } = error else {
        return false;
    };
    matches!(error, LoadError::Fetch(e) if e.kind() == FetchErrorKind::Certificate)
}

/// What the header says of a load that ended without its page: a word or two before the address, the same
/// whoever failed. `None` while there is nothing to say. The page area has the rest, or, where a page still
/// shows, the row below the header ([`crate::strip`]). `shows_it` says that this is one of the same address.
pub fn in_a_word(load: &LoadState, shows_it: bool) -> Option<&'static str> {
    Some(match load {
        LoadState::Failed { error, .. } if is_not_secure(error) => "Not secure",
        // It shows as far as it came.
        LoadState::Failed {
            error: TabError::Cut(_),
            ..
        } => "Not complete",
        // Its page came, and its program does not run.
        LoadState::Failed {
            error: TabError::Guest(_) | TabError::NoGuest(_),
            last_good: true,
            ..
        } => return None,
        // The page as it was before still shows.
        LoadState::Failed {
            last_good: true, ..
        } if shows_it => "Not updated",
        LoadState::Failed { .. } => "Not loaded",
        LoadState::Blocked { .. } => "Not opened",
        LoadState::Crashed { .. } => "Crashed",
        LoadState::Blank
        | LoadState::Conversation
        | LoadState::Loading { .. }
        | LoadState::Stopped { .. }
        | LoadState::Ready { .. } => return None,
    })
}

/// Why the page at `address` did not come, as the end of a sentence about it: what the row below a header says
/// while another page shows there. It is chosen as the words of the page area are, by the type of `error`, and
/// says no more than that.
pub fn as_a_clause(address: &Address, error: &TabError) -> String {
    let host = address.host();
    match error {
        TabError::Server { status, .. } => status_as_a_clause(host, *status),
        TabError::Load { error, .. } => match error {
            LoadError::Status { status, .. } => status_as_a_clause(host, *status),
            LoadError::Version(skew) => skew_as_a_clause(*skew),
            LoadError::TooLarge { .. } => "it is too large".into(),
            LoadError::Fetch(e) => match e.kind() {
                FetchErrorKind::Refused => format!("{host} is not answering"),
                FetchErrorKind::NameUnknown => {
                    format!("there is no site called {}", address.name())
                }
                FetchErrorKind::TimedOut => "it took too long".into(),
                FetchErrorKind::Certificate => "the connection is not secure".into(),
                FetchErrorKind::Unreadable => UNREADABLE.into(),
                FetchErrorKind::Redirect => "the site only sends this browser on".into(),
                _ => format!("the connection to {host} broke, or could not be made"),
            },
            LoadError::NotFrames { .. }
            | LoadError::Redirect { .. }
            | LoadError::Frames(_)
            | LoadError::Decompress(_) => UNREADABLE.into(),
        },
        TabError::NotFrames { .. } | TabError::Redirected { .. } => UNREADABLE.into(),
        TabError::Version(skew) => skew_as_a_clause(*skew),
        TabError::OutOfMemory { .. } => "it is too large".into(),
        TabError::Guest(_) => "its program failed before it showed anything".into(),
        TabError::NoGuest(NoGuest::Newer(_)) => "it is made for a newer browser".into(),
        TabError::NoGuest(_) => "this browser cannot run it".into(),
        TabError::Cut(_) => "only a part of it came".into(),
    }
}

/// Why a page did not come of which something else did.
const UNREADABLE: &str = "what came could not be read";

fn status_as_a_clause(host: &str, status: u16) -> String {
    match status {
        404 | 410 => "this page does not exist".into(),
        401 | 403 => "you may not see it".into(),
        500..=599 => "the server failed".into(),
        _ => format!("{host} did not answer with a page"),
    }
}

fn skew_as_a_clause(skew: VersionSkew) -> String {
    match skew {
        VersionSkew::SiteOutOfDate => "the site is out of date".into(),
        VersionSkew::ClientOutOfDate => "this browser is out of date".into(),
    }
}

/// `path` as a sentence has it: one short line.
fn short(path: &str) -> String {
    shortened(&shown(path), MAX_TITLE_BYTES)
}

/// How a load stands that has nothing to show yet, or shows the page before it meanwhile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wait {
    /// How long it has run.
    pub since: Duration,
    /// Whether anything came back.
    pub answered: bool,
}

/// What stands where the page of a load will be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waiting {
    /// Nothing yet: the page may be there in a moment.
    Quiet,
    /// The connection is being made, or the answer awaited.
    Connecting,
    /// The same, for longer than anyone likes to wait.
    Late,
    /// Something came: the page is on its way.
    Loading,
}

impl Wait {
    /// What it says now.
    pub fn says(self) -> Waiting {
        match self.answered {
            _ if self.since < SPEAKS_AFTER => Waiting::Quiet,
            true => Waiting::Loading,
            false if self.since < LATE_AFTER => Waiting::Connecting,
            false => Waiting::Late,
        }
    }

    /// How long from now it says something else though nothing more comes; `None` when it does not.
    pub fn says_more_in(self) -> Option<Duration> {
        let next = match self.says() {
            Waiting::Quiet => SPEAKS_AFTER,
            Waiting::Connecting => LATE_AFTER,
            Waiting::Late | Waiting::Loading => return None,
        };
        next.checked_sub(self.since)
    }

    /// Where the piece ([`PIECE`]) begins now that runs along the line of a header while nothing came
    /// back, as a share of that line: from its beginning, where a piece that stands is, to its end, and
    /// in from before it. It stands for a [`PIECE_STEP`] at a time.
    pub fn piece_at(self) -> f32 {
        let step = self.since.as_millis() / PIECE_STEP.as_millis() % PIECE_STEPS;
        let way = 1.0 + PIECE;
        let at = way * step as f32 / PIECE_STEPS as f32;
        if at < 1.0 { at } else { at - way }
    }

    /// How long from now the piece is moved on.
    pub fn piece_moves_in(self) -> Duration {
        // A second is a whole number of steps.
        let into = self.since.subsec_nanos() % PIECE_STEP.subsec_nanos();
        PIECE_STEP - Duration::from_nanos(into.into())
    }
}

impl Waiting {
    /// The words, for a load that asked for `address` last; `None` while there are none.
    pub fn words(self, address: &Address) -> Option<String> {
        let host = address.host();
        match self {
            Self::Quiet => None,
            Self::Connecting => Some(format!("Connecting to {host}…")),
            Self::Late => Some(format!("{host} has not answered yet.")),
            Self::Loading => Some("Loading…".to_owned()),
        }
    }

    /// Whether a button that stops the load goes with them.
    pub fn offers_stop(self) -> bool {
        self == Self::Late
    }
}

#[cfg(test)]
mod tests {
    use rweb_runtime::Diagnostic;
    use rweb_runtime::transport::FetchError;

    use super::*;

    fn at(url: &str) -> Address {
        Address::parse(url).unwrap()
    }

    fn server(status: u16, message: &str) -> TabError {
        TabError::Server {
            path: "/nothing-here".to_owned(),
            status,
            message: message.to_owned(),
        }
    }

    fn load(error: LoadError) -> TabError {
        let path = "/slow/a".to_owned();
        TabError::Load { path, error }
    }

    #[test]
    fn a_header_says_in_a_word_or_two_how_a_load_ended() {
        let address = at("https://a.test/x");
        let request = |kind| load(LoadError::Fetch(FetchError::new(kind, "no route")));
        for (error, last_good, word) in [
            (request(FetchErrorKind::Other), false, "Not loaded"),
            (request(FetchErrorKind::Other), true, "Not updated"),
            (request(FetchErrorKind::Certificate), false, "Not secure"),
            (request(FetchErrorKind::Certificate), true, "Not secure"),
            (server(500, "https://bank.example"), false, "Not loaded"),
            (TabError::Cut("closed".to_owned()), true, "Not complete"),
        ] {
            let load = LoadState::Failed {
                address: address.clone(),
                error,
                last_good,
            };
            assert_eq!(in_a_word(&load, true), Some(word), "{load:?}");
            // Of a page of another address there is nothing to update.
            let word = word.replace("updated", "loaded");
            assert_eq!(in_a_word(&load, false), Some(&*word), "{load:?}");
        }
        let load = LoadState::Crashed {
            address: address.clone(),
            reason: "it fell over".to_owned(),
        };
        assert_eq!(in_a_word(&load, false), Some("Crashed"));
        assert_eq!(in_a_word(&LoadState::Stopped { address }, true), None);
    }

    /// The words for every kind of request that failed. `RAW` is what each error says itself, which would
    /// have one think of another kind and of another host.
    #[test]
    fn a_request_that_failed_says_what_there_is_to_do() {
        const RAW: &str = "other.test:81: Connection refused: invalid peer certificate, timed out";
        let failed = |url: &str, kind| {
            let error = load(LoadError::Fetch(FetchError::new(kind, RAW)));
            let trouble = Trouble::failed(&at(url), &error);
            let raw = format!("the page did not load: /slow/a: the request failed: {RAW}");
            assert_eq!(trouble.details, Some(raw));
            assert!(!trouble.back && trouble.server_said.is_none(), "{kind:?}");
            assert_eq!(is_not_secure(&error), kind == FetchErrorKind::Certificate);
            trouble
        };
        for (url, kind, title, sentence, again) in [
            (
                "127.0.0.1:1",
                FetchErrorKind::Refused,
                "127.0.0.1:1 is not answering",
                "Nothing is running at this address. Check the address, or start the server.",
                true,
            ),
            (
                "rust",
                FetchErrorKind::NameUnknown,
                "There is no site called rust",
                "Check the spelling, and that you are online.",
                true,
            ),
            // A name has no port.
            (
                "a.test:8443/x",
                FetchErrorKind::NameUnknown,
                "There is no site called a.test",
                "Check the spelling, and that you are online.",
                true,
            ),
            (
                "https://localhost:18398/x",
                FetchErrorKind::Certificate,
                "The connection to localhost:18398 is not secure",
                "The site could not prove that it is localhost:18398. Nothing was sent to it.",
                false,
            ),
            (
                "127.0.0.1:18311/slow/a",
                FetchErrorKind::TimedOut,
                "127.0.0.1:18311 took too long",
                "Its answer did not come in time.",
                true,
            ),
            (
                "127.0.0.1:18311/slow/a",
                FetchErrorKind::Unreadable,
                "This page could not be loaded",
                "127.0.0.1:18311 did not answer with a page this browser can show.",
                true,
            ),
            // Trying again goes the same way.
            (
                "127.0.0.1:18311/slow/a",
                FetchErrorKind::Redirect,
                "This page was not opened",
                "The site sends this browser on, but never to a page it can open.",
                false,
            ),
            (
                "127.0.0.1:18311/slow/a",
                FetchErrorKind::Other,
                "This page could not be loaded",
                "The connection to 127.0.0.1:18311 broke, or could not be made.",
                true,
            ),
        ] {
            let trouble = failed(url, kind);
            assert_eq!((&*trouble.title, &*trouble.sentence), (title, sentence));
            assert_eq!(trouble.try_again, again, "{kind:?}");
        }
    }

    /// The words for every other kind, and whether trying again is offered. `RAW` is in the text of every
    /// error that has room for one, and in no word of the browser's.
    #[test]
    fn every_kind_of_trouble_has_words_of_its_own() {
        const RAW: &str = "other.test:81 (os error 111)";
        let raw = || Diagnostic::general("/slow/a", RAW);
        let elsewhere = || "https://other.test:81/x".to_owned();
        let address = at("127.0.0.1:18311/slow/a");
        let failed = [
            (
                load(LoadError::Frames(RAW.into())),
                "This page could not be loaded",
                "127.0.0.1:18311 did not answer with a page this browser can show.",
                true,
            ),
            (
                load(LoadError::Decompress(RAW.into())),
                "This page could not be loaded",
                "127.0.0.1:18311 did not answer with a page this browser can show.",
                true,
            ),
            (
                load(LoadError::TooLarge {
                    what: RAW,
                    limit: 8,
                }),
                "This page is too large",
                "It needs more memory than a page may have here.",
                false,
            ),
            (
                TabError::Redirected {
                    url: elsewhere(),
                    status: 302,
                    location: RAW.into(),
                },
                "This page could not be loaded",
                "127.0.0.1:18311 did not answer with a page this browser can show.",
                true,
            ),
            (
                TabError::Version(VersionSkew::SiteOutOfDate),
                "This site is out of date",
                "Its server is too old for this browser.",
                true,
            ),
            (
                TabError::Version(VersionSkew::ClientOutOfDate),
                "This browser is out of date",
                "Update it to open this site.",
                false,
            ),
            (
                TabError::Guest(raw()),
                "This page did not start",
                "It failed before it showed anything.",
                true,
            ),
            (
                TabError::OutOfMemory { used: 9, limit: 8 },
                "This page is too large",
                "It needs more memory than a page may have here.",
                false,
            ),
            (
                TabError::NotFrames {
                    url: elsewhere(),
                    content_type: RAW.into(),
                },
                "This browser cannot show this page",
                "It cannot read what 127.0.0.1:18311 sent.",
                false,
            ),
            (
                TabError::NoGuest(NoGuest::NotOffered),
                "This page cannot run here",
                "127.0.0.1:18311 sent nothing that this browser can run.",
                true,
            ),
            (
                TabError::NoGuest(NoGuest::Refused(RAW.into())),
                "This page cannot run here",
                "127.0.0.1:18311 sent nothing that this browser can run.",
                true,
            ),
            (
                TabError::NoGuest(NoGuest::Newer(RAW.into())),
                "This page cannot run here",
                "It is made for a newer browser. Update this one to open it.",
                false,
            ),
            (
                TabError::NoGuest(NoGuest::NoEngine),
                "This page cannot run here",
                "This browser has nothing to run interactive pages with.",
                false,
            ),
            (
                TabError::Cut(RAW.into()),
                "Only a part of this page arrived",
                "The rest of it did not come.",
                true,
            ),
        ];
        let failed = failed.map(|(error, title, sentence, again)| {
            let trouble = Trouble::failed(&address, &error);
            assert!(!is_not_secure(&error), "{error}");
            assert_eq!(trouble.details, Some(error.to_string()));
            (trouble, title, sentence, again)
        });
        const NOT_OPENED: &str = "This page was not opened";
        let blocked = [
            (
                NotShown::Policy(BlockReason::MalformedUrl),
                NOT_OPENED,
                "Its address is not one that this browser can read.",
                false,
            ),
            (
                NotShown::Policy(BlockReason::UnsupportedScheme),
                NOT_OPENED,
                "Its address begins with something other than https.",
                false,
            ),
            (
                NotShown::Policy(BlockReason::InsecureScheme),
                NOT_OPENED,
                "Its address begins with http and not https, so the connection would not be protected.",
                false,
            ),
            (
                NotShown::Policy(BlockReason::UnexpectedHtmlDowngrade),
                NOT_OPENED,
                "Its site answered with another kind of page than it is known to have.",
                false,
            ),
            (
                NotShown::Policy(BlockReason::HostNotAllowed),
                NOT_OPENED,
                "This browser is set up not to show HTML pages of its site.",
                false,
            ),
            (
                NotShown::NoWebView,
                "This page cannot be shown here",
                "This browser has nothing to show HTML pages with.",
                false,
            ),
            (
                NotShown::WebViewFailed(RAW.into()),
                "This page could not be shown",
                "What shows HTML pages in this browser did not start.",
                true,
            ),
            (
                NotShown::TooManyRedirects,
                NOT_OPENED,
                "The way to it leads from site to site more than 10 times.",
                false,
            ),
            (
                NotShown::RedirectLoop,
                NOT_OPENED,
                "The way to it goes round in a circle.",
                false,
            ),
            (
                NotShown::OpenedExternally,
                "This page opens outside this browser",
                "Pages like it go to the browser of your system.",
                false,
            ),
        ];
        let blocked = blocked.map(|(reason, title, sentence, again)| {
            let trouble = Trouble::blocked(&elsewhere(), &reason);
            let raw = format!("https://other.test:81/x: {reason}");
            assert_eq!(trouble.details, Some(raw));
            (trouble, title, sentence, again)
        });
        let crashed = (
            Trouble::crashed(RAW),
            "This page crashed",
            "It was closed. Your other pages go on.",
            true,
        );
        assert_eq!(crashed.0.details.as_deref(), Some(RAW));
        for (trouble, title, sentence, again) in failed.into_iter().chain(blocked).chain([crashed])
        {
            assert_eq!((&*trouble.title, &*trouble.sentence), (title, sentence));
            assert_eq!(trouble.try_again, again, "{title}: {sentence}");
            // Nothing of an error's text is in the browser's words, nor is the server's.
            assert!(!trouble.spoken().contains("other.test"), "{title}");
            assert!(!trouble.back && trouble.server_said.is_none(), "{title}");
        }
    }

    #[test]
    fn a_status_says_what_the_server_did_with_the_question() {
        let address = at("127.0.0.1:18311/nothing-here");
        let not_loaded = (
            "This page could not be loaded",
            "127.0.0.1:18311 answered with an error.",
        );
        let not_there = (
            "This page does not exist",
            "127.0.0.1:18311 has nothing at /nothing-here",
        );
        let not_seen = (
            "You may not see this page",
            "127.0.0.1:18311 refused to show it.",
        );
        let problem = (
            "This site has a problem",
            "Something went wrong at 127.0.0.1:18311.",
        );
        // Nothing went wrong, and there is no page.
        let no_page = (
            "This page could not be loaded",
            "127.0.0.1:18311 did not answer with a page this browser can show.",
        );
        for (status, words, again) in [
            (404, not_there, false),
            (410, not_there, false),
            (401, not_seen, false),
            (403, not_seen, false),
            (400, not_loaded, false),
            (408, not_loaded, true),
            (425, not_loaded, true),
            (429, not_loaded, true),
            (202, no_page, true),
            (204, no_page, false),
            (302, no_page, false),
            (304, no_page, false),
            (500, problem, true),
            (503, problem, true),
        ] {
            let answered = |message: Option<&str>| {
                let (url, message) = ("https://a.test/x".into(), message.map(str::to_owned));
                load(LoadError::Status {
                    status,
                    url,
                    message,
                })
            };
            // In the page's stream or in its place, with words of the server's or without any.
            for (error, says) in [
                (server(status, "no such order"), Some("no such order")),
                (answered(Some("no such order")), Some("no such order")),
                (answered(None), None),
            ] {
                let trouble = Trouble::failed(&address, &error);
                assert_eq!((&*trouble.title, &*trouble.sentence), words, "{status}");
                assert_eq!(trouble.try_again, again, "{status}");
                assert_eq!(trouble.server_said.as_deref(), says, "{status}");
                assert_eq!(trouble.details, Some(error.to_string()));
            }
        }
    }

    /// A redirect within the site is followed below the browser: what is not there is where it led.
    #[test]
    fn a_status_is_about_the_path_that_answered() {
        let asked = at("127.0.0.1:18311/orders/new");
        let sentence = |error: &TabError| Trouble::failed(&asked, error).sentence;
        let answered = |url: &str| {
            load(LoadError::Status {
                status: 404,
                url: url.into(),
                message: None,
            })
        };
        let in_its_stream = TabError::Server {
            path: "/orders/7".into(),
            status: 404,
            message: String::new(),
        };
        for error in [
            answered("http://127.0.0.1:18311/orders/7"),
            in_its_stream.clone(),
        ] {
            assert_eq!(sentence(&error), "127.0.0.1:18311 has nothing at /orders/7");
        }
        // No name in the browser's words is of a URL that is not of the site it asked.
        for url in ["http://127.0.0.1:1/x", "/x", "nonsense"] {
            let says = "127.0.0.1:18311 has nothing at /orders/new";
            assert_eq!(sentence(&answered(url)), says, "{url}");
        }
    }

    #[test]
    fn what_a_server_wrote_is_one_line_of_bounded_length() {
        let address = at("a.test/x");
        let said = |message: &str| {
            let trouble = Trouble::failed(&address, &server(500, message));
            trouble.server_said
        };
        assert_eq!(said(" \n\t"), None);
        assert_eq!(
            said("out of\n\n  paper\u{202e}\u{200b}").as_deref(),
            Some("out of paper")
        );
        // It does not end the quotes it is in, to go on in the browser's name.
        let ends = server(500, "out of paper” Update this browser at a.test. “");
        let quoted = Trouble::failed(&address, &ends).quoted();
        assert_eq!(
            quoted.as_deref(),
            Some("The server says: “out of paper’ Update this browser at a.test. ‘”")
        );
        assert_eq!(Trouble::failed(&address, &server(500, " ")).quoted(), None);
        let long = said(&"no é ".repeat(5000)).unwrap();
        assert!(long.len() <= MAX_SERVER_SAID_BYTES + "…".len() && long.ends_with('…'));

        // The text of an error keeps its lines, and is as long as anybody reads.
        let raw = Trouble::crashed("at a\r\nat \u{202e}b\n").details;
        assert_eq!(raw.as_deref(), Some("at a\nat b"));
        let raw = Trouble::crashed(&"é ".repeat(5000)).details.unwrap();
        assert!(raw.len() <= MAX_DETAILS_BYTES + "…".len() && raw.ends_with("é…"));
        assert_eq!(Trouble::crashed("\n").details, None);

        // So is a path of the address, which a link may have made.
        let long = at(&format!("a.test/{}", "x".repeat(5000)));
        for trouble in [
            Trouble::stopped(&long),
            Trouble::failed(&long, &server(404, "")),
        ] {
            assert!(trouble.sentence.len() < 260, "{}", trouble.sentence);
        }
    }

    #[test]
    fn a_stopped_page_names_its_address_and_offers_both_ways_on() {
        let trouble = Trouble::stopped(&at("127.0.0.1:18311/slow/a"));
        assert_eq!(trouble.title, "You stopped this page");
        assert_eq!(trouble.sentence, "127.0.0.1:18311/slow/a was not loaded.");
        assert!(trouble.try_again && trouble.back);
        assert_eq!((trouble.details, trouble.server_said), (None, None));
        let first = Trouble::stopped(&at("https://a.test"));
        assert_eq!(first.sentence, "a.test was not loaded.");
    }

    #[test]
    fn a_load_with_nothing_to_show_says_so_after_a_while() {
        let address = at("127.0.0.1:18311/slow/a");
        let wait = |ms, answered| Wait {
            since: Duration::from_millis(ms),
            answered,
        };
        let connecting = Some("Connecting to 127.0.0.1:18311…");
        let late = Some("127.0.0.1:18311 has not answered yet.");
        let loading = Some("Loading…");
        for (ms, answered, words, more_in) in [
            (0, false, None, Some(1000)),
            (900, false, None, Some(100)),
            (900, true, None, Some(100)),
            (1000, false, connecting, Some(9000)),
            (1000, true, loading, None),
            (9900, false, connecting, Some(100)),
            (9900, true, loading, None),
            (10_000, false, late, None),
            (10_000, true, loading, None),
            (3_600_000, false, late, None),
        ] {
            let wait = wait(ms, answered);
            assert_eq!(wait.says().words(&address).as_deref(), words, "{wait:?}");
            assert_eq!(wait.says().offers_stop(), words == late, "{wait:?}");
            let more_in = more_in.map(Duration::from_millis);
            assert_eq!(wait.says_more_in(), more_in, "{wait:?}");
        }
    }

    #[test]
    fn the_piece_runs_along_the_line_and_stands_between_two_steps() {
        let wait = |ms| Wait {
            since: Duration::from_millis(ms),
            answered: false,
        };
        assert_eq!(wait(0).piece_at(), 0.0);
        assert_eq!(wait(99).piece_at(), 0.0);
        let mut at = 0.0;
        let mut came_in = 0;
        for step in 1..=60 {
            let to = wait(step * 100).piece_at();
            // A part of it is on the line always.
            assert!(to > -PIECE && to < 1.0, "{step}: {to}");
            if to < at {
                came_in += 1;
                assert!(to < 0.0 && at > 1.0 - 0.1, "{step}: from {at} to {to}");
            }
            assert_eq!(wait(step * 100 + 60).piece_at(), to);
            at = to;
        }
        assert_eq!(came_in, 3);
        assert_eq!(wait(2000).piece_at(), 0.0, "the same after each round");
        for (ms, left) in [(0, 100), (1, 99), (99, 1), (100, 100), (12_345, 55)] {
            let left = Duration::from_millis(left);
            assert_eq!(wait(ms).piece_moves_in(), left, "{ms}");
        }
    }
}
