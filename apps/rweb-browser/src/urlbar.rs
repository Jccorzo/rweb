//! The URL bar: what it shows ([`UrlBar`]), computed by one function ([`UrlBar::of`]) from the
//! two things it depends on: what the user is doing with it ([`Typing`], the bar's only state
//! of its own, moved by [`Typing::apply`]) and how the tab's page load stands
//! ([`LoadState`]).
//!
//! ```text
//!   Typing:  Off ── focus ──▶ Text{text} ── edit ──▶ Text{text}
//!             ▲                 │     │ ▲
//!             │◀─ escape/blur ──┤     │ └───────── edit ──────────┐
//!             │◀─ navigation ───┘     └── enter, refused ─▶ Refused{text, error}
//!             │◀──────────── escape/blur/navigation ──────────────┘
//!
//!   UrlBar = Editing{text}  while typing (a load in the background does not replace it), also
//!                           when what was typed was refused: it is all still there
//!          | Failed{error}  for a load that failed or crashed
//!          | Loading{progress} while the page loads (fetching → code → props, or an HTML
//!                           page loading in a web surface)
//!          | Idle           otherwise: the page's address, origin first (a conversation has none)
//! ```
//!
//! Because the bar is derived, it cannot disagree with the tab: there is no "loading" flag to
//! forget to clear when a load is overtaken, stopped or crashes.

use crate::history::Engine;
use crate::synthesis::Answerer;
use crate::tab::LoadState;

/// The URL bar's badge: what shows in the tab. Derived from the tab's slot (see
/// [`crate::tab::BrowserTab::badge`]), the same slot its load state is derived from, so the badge
/// cannot disagree with the page: there is no copy to keep in step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Badge {
    /// A page, by the engine that shows it.
    Engine(EngineBadge),
    /// A conversation, by the AI service it is with, and which of those that were asked the same it is.
    Service(Answerer),
}

impl Badge {
    /// What the badge says.
    pub fn label(self) -> String {
        match self {
            Self::Engine(engine) => engine.label().to_owned(),
            Self::Service(by) => by.to_string(),
        }
    }

    /// What it means, for its popover and screen readers.
    pub fn description(self) -> String {
        match self {
            Self::Engine(engine) => engine.description().to_owned(),
            Self::Service(by) => format!("Conversation with {by}, an AI service"),
        }
    }

    /// What it means on a tab that `is_reached` or not ([`EngineBadge::meaning`]).
    pub fn meaning(self, is_reached: bool) -> String {
        match self {
            Self::Engine(engine) => engine.meaning(is_reached).to_owned(),
            Self::Service(_) => self.description(),
        }
    }
}

/// Which engine shows a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineBadge {
    /// A Rust page: rweb frames, run by the runtime.
    Rust,
    /// An HTML page, in the operating system's web view.
    Html,
}

impl EngineBadge {
    /// The badge for a tab whose page `engine` shows, if any shows one.
    pub fn of(engine: Option<Engine>) -> Option<Self> {
        engine.map(|e| match e {
            Engine::Rust => Self::Rust,
            Engine::Web => Self::Html,
        })
    }

    /// What the badge says.
    pub fn label(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::Html => "HTML",
        }
    }

    /// What it means, for its popover and screen readers.
    pub fn description(self) -> &'static str {
        match self {
            Self::Rust => "Rust page, shown by the Rust engine",
            Self::Html => "HTML page, shown by the system web view",
        }
    }

    /// What it means on a tab that `is_reached` or not ([`crate::tab::BrowserTab::is_reached`]): before
    /// that there is no page, and it only says which engine is asked for one.
    pub fn meaning(self, is_reached: bool) -> &'static str {
        match self {
            _ if is_reached => self.description(),
            Self::Rust => "No page yet: the Rust engine is asked first",
            Self::Html => "No page yet: the system web view is asked for it",
        }
    }
}

/// How far a page load has come, from the runtime tab's states.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Progress {
    /// The request is out; nothing has come back yet.
    Fetching,
    /// The server has answered; nothing of the page has come yet.
    Answered,
    /// The route header is in; the page is on its way: an interactive page's first frame and
    /// input, or a document or scene page's data.
    Page,
    /// The page shows, and the rest of it is on its way.
    Rest,
    /// The answer was an HTML page: a web surface is loading it.
    WebPage,
    /// The page announced a guest module: it is being fetched.
    GuestModule,
    /// The guest module is compiling and starting.
    GuestStart,
    /// A page driven by its server sent its events up: its answer is on its way.
    ServerAnswer,
}

impl Progress {
    /// The share of the bar to fill, out of 100.
    pub fn percent(self) -> u8 {
        match self {
            Self::Fetching => 20,
            Self::Answered => 35,
            Self::Page => 50,
            Self::Rest => 55,
            Self::WebPage => 60,
            Self::GuestModule => 85,
            Self::GuestStart => 92,
            Self::ServerAnswer => 96,
        }
    }

    /// What the bar says.
    pub fn label(self) -> &'static str {
        match self {
            Self::Fetching => "connecting",
            Self::Answered | Self::Page => "loading the page",
            Self::Rest => "loading the rest of the page",
            Self::WebPage => "loading the HTML page",
            Self::GuestModule => "loading the page's module",
            Self::GuestStart => "starting the page's module",
            Self::ServerAnswer => "waiting for the page's server",
        }
    }
}

/// What the URL bar shows. See the module documentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UrlBar {
    /// The address of the page, with its origin and security state.
    Idle,
    /// The user is typing.
    Editing {
        /// What they typed so far.
        text: String,
    },
    /// A page is loading.
    Loading {
        /// How far it has come.
        progress: Progress,
    },
    /// The load failed.
    Failed {
        /// Why.
        error: String,
    },
}

impl UrlBar {
    /// What the bar shows, given what the user is doing and how the load stands.
    pub fn of(typing: &Typing, load: &LoadState) -> Self {
        match typing {
            Typing::Text { text } | Typing::Refused { text, .. } => {
                Self::Editing { text: text.clone() }
            }
            Typing::Off => match load {
                LoadState::Loading { progress, .. } => Self::Loading {
                    progress: *progress,
                },
                LoadState::Failed { error, .. } => Self::Failed {
                    error: sentence(&error.to_string()),
                },
                LoadState::Crashed { reason, .. } => Self::Failed {
                    error: sentence(reason),
                },
                LoadState::Blocked { reason, .. } => Self::Failed {
                    error: sentence(&reason.to_string()),
                },
                LoadState::Blank
                | LoadState::Conversation
                | LoadState::Stopped { .. }
                | LoadState::Ready { .. } => Self::Idle,
            },
        }
    }
}

/// What the user is doing with the bar: its only state of its own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Typing {
    /// Nothing: the bar shows the page.
    #[default]
    Off,
    /// Typing.
    Text {
        /// What they typed so far.
        text: String,
    },
    /// They pressed Enter and nothing came of it: they go on from what they typed. Why is shown until
    /// they do.
    Refused {
        /// What they typed.
        text: String,
        /// Why.
        error: String,
    },
}

/// What moves [`Typing`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypingEvent {
    /// The user focused the bar; editing starts from `current` (the page's URL).
    Focus {
        /// The text to start from.
        current: String,
    },
    /// The user changed the text.
    Edit(String),
    /// The user pressed escape, or left the bar without submitting.
    Escape,
    /// The user had the tab go somewhere: they submitted and the address was accepted, or went back, or
    /// loaded the page again. Where a page goes by itself, or the server sends the load on, they go on
    /// typing.
    Navigated,
    /// The user submitted something that nothing came of.
    Refused {
        /// What they typed.
        text: String,
        /// Why.
        error: String,
    },
}

impl Typing {
    /// What the user typed so far, while they are typing.
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Off => None,
            Self::Text { text } | Self::Refused { text, .. } => Some(text),
        }
    }

    /// Whether the user is typing.
    pub fn is_text(&self) -> bool {
        self.text().is_some()
    }

    /// The transition function: the only place the bar's own state changes.
    pub fn apply(&mut self, event: TypingEvent) {
        use TypingEvent as E;
        let next = match (std::mem::take(self), event) {
            (Self::Off, E::Focus { current }) => Self::Text { text: current },
            (Self::Text { .. } | Self::Refused { .. }, E::Edit(text)) => Self::Text { text },
            (Self::Text { .. } | Self::Refused { .. }, E::Escape) => Self::Off,
            (_, E::Navigated) => Self::Off,
            (_, E::Refused { text, error }) => Self::Refused { text, error },
            (s, _) => s,
        };
        *self = next;
    }
}

/// What went wrong, as the browser says it to the user: `why` as a sentence, without the marks around what
/// is code to who wrote it.
pub fn sentence(why: &str) -> String {
    let why = why.trim();
    let first = why.split(' ').next().unwrap_or_default();
    let mut said = why.replace('`', "");
    // An address, or a name, stays as it is written.
    if first.chars().all(|c| c.is_ascii_lowercase())
        && let Some(letter) = said.get_mut(..1)
    {
        letter.make_ascii_uppercase();
    }
    if !said.is_empty() && !said.ends_with(['.', '!', '?', ':']) {
        said.push('.');
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_went_wrong_is_said_in_a_sentence() {
        for (why, said) in [
            (
                "the page did not load: no route",
                "The page did not load: no route.",
            ),
            ("`a b` is no host", "a b is no host."),
            (
                "https://a.test/ has a bad port",
                "https://a.test/ has a bad port.",
            ),
            ("It was not shown.", "It was not shown."),
            ("  ", ""),
        ] {
            assert_eq!(sentence(why), said);
        }
    }
    use crate::address::Address;
    use crate::providers::ProviderId;
    use rweb_runtime::tab::TabError;
    use rweb_runtime::transport::{FetchError, FetchErrorKind, LoadError};

    fn addr() -> Address {
        Address::parse("https://a.test/x").unwrap()
    }

    #[test]
    fn the_bar_is_derived_from_typing_and_the_load() {
        let loading = LoadState::Loading {
            address: addr(),
            progress: Progress::Page,
        };
        let failed = LoadState::Failed {
            address: addr(),
            error: TabError::Load {
                path: "/x".into(),
                error: LoadError::Fetch(FetchError::new(FetchErrorKind::Other, "no route")),
            },
            last_good: false,
        };
        let mut t = Typing::default();
        assert_eq!(UrlBar::of(&t, &LoadState::Blank), UrlBar::Idle);
        assert_eq!(
            UrlBar::of(&t, &loading),
            UrlBar::Loading {
                progress: Progress::Page
            }
        );
        let bar = UrlBar::of(&t, &failed);
        assert!(matches!(&bar, UrlBar::Failed { error } if error.contains("no route")));

        // Typing wins over the load; focusing again keeps what was typed.
        t.apply(TypingEvent::Focus {
            current: "https://a.test/x".into(),
        });
        t.apply(TypingEvent::Edit("b.test".into()));
        t.apply(TypingEvent::Focus {
            current: "https://a.test/x".into(),
        });
        assert_eq!(
            UrlBar::of(&t, &loading),
            UrlBar::Editing {
                text: "b.test".into()
            }
        );
        // What is refused stays, also when the field is focused again, until the user goes on.
        let refused = Typing::Refused {
            text: "file://b".into(),
            error: "no file".into(),
        };
        for next in [
            TypingEvent::Edit("b.test".into()),
            TypingEvent::Escape,
            TypingEvent::Navigated,
        ] {
            t.apply(TypingEvent::Refused {
                text: "file://b".into(),
                error: "no file".into(),
            });
            t.apply(TypingEvent::Focus {
                current: "https://a.test/x".into(),
            });
            assert_eq!(t, refused);
            assert!(t.is_text());
            assert_eq!(
                UrlBar::of(&t, &failed),
                UrlBar::Editing {
                    text: "file://b".into()
                }
            );
            let edited = matches!(next, TypingEvent::Edit(_)).then_some("b.test");
            t.apply(next);
            assert_eq!(t.text(), edited);
        }

        t.apply(TypingEvent::Focus {
            current: "u".into(),
        });
        t.apply(TypingEvent::Navigated);
        assert_eq!(t, Typing::Off);
        // Edits only count while typing.
        t.apply(TypingEvent::Edit("x".into()));
        assert_eq!(t, Typing::Off);
        assert!(Progress::Fetching < Progress::Page);
    }

    #[test]
    fn the_badge_names_the_engine_of_the_page() {
        assert_eq!(EngineBadge::of(None), None);
        assert_eq!(EngineBadge::of(Some(Engine::Rust)), Some(EngineBadge::Rust));
        assert_eq!(EngineBadge::of(Some(Engine::Web)), Some(EngineBadge::Html));
        assert_eq!(EngineBadge::Html.label(), "HTML");
        assert!(EngineBadge::Html.description().contains("web view"));
        for badge in [EngineBadge::Rust, EngineBadge::Html] {
            assert_eq!(badge.meaning(true), badge.description());
            assert!(badge.meaning(false).starts_with("No page yet"));
        }
        assert!(Progress::Page.percent() > Progress::Fetching.percent());
    }

    #[test]
    fn the_badge_names_the_service_of_a_conversation() {
        let badge = Badge::Service(ProviderId::ChatGpt.into());
        assert_eq!(badge.label(), "ChatGPT");
        assert!(badge.description().contains("ChatGPT"));
        let second = Badge::Service(Answerer {
            service: ProviderId::Local,
            number: Some(2),
        });
        assert_eq!(second.label(), "Local 2");
        assert!(second.description().contains("Local 2"));
        let page = Badge::Engine(EngineBadge::Html);
        assert_eq!(page.label(), EngineBadge::Html.label());
        assert_eq!(page.description(), EngineBadge::Html.description());
    }
}
