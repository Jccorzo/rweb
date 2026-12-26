//! The URL bar: what it shows ([`UrlBar`]), computed by one function ([`UrlBar::of`]) from the
//! two things it depends on: what the user is doing with it ([`Typing`], the bar's only state
//! of its own, moved by [`Typing::apply`]) and how the tab's page load stands
//! ([`LoadState`]).
//!
//! ```text
//!   Typing:  Off ── focus ──▶ Text{text} ── edit ──▶ Text{text}
//!             ▲                 │  │
//!             │◀─ escape/blur ──┘  └─ submit ─▶ Off (accepted) or Refused{error}
//!             │◀──────── focus/navigation ─────────────────────────┘
//!
//!   UrlBar = Editing{text}  while typing (a load in the background does not replace it)
//!          | Failed{error}  for a refused address, or a load that failed or crashed
//!          | Loading{progress} while the page loads (fetching → code → props, or an HTML
//!                           page loading in a web surface)
//!          | Idle           otherwise: the page's address, origin first
//! ```
//!
//! Because the bar is derived, it cannot disagree with the tab: there is no "loading" flag to
//! forget to clear when a load is overtaken, stopped or crashes.

use crate::address::Security;
use crate::history::Engine;
use crate::tab::LoadState;

/// The URL bar's engine badge: which engine shows the page. Derived from the tab's slot (see
/// [`crate::tab::BrowserTab::engine_badge`]), the same slot its load state is derived from, so
/// the badge cannot disagree with the page: there is no copy to keep in step.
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

    /// The same on a tab that `is_reached` or not: until something answered it is only a page.
    pub fn shown(self, is_reached: bool) -> &'static str {
        if is_reached { self.label() } else { "Page" }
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

/// What a header says of the address it shows, in a place of its own before that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Label {
    /// How the connection to it is protected.
    Connection {
        /// How.
        security: Security,
        /// Whether its page came over it. Until then this is only how it would be.
        came: bool,
    },
    /// No page came from it, or it ended.
    Failed(&'static str),
}

impl Label {
    /// The word for a load that brought no page, or a page that ended; `None` for any other. The one place
    /// that chooses it.
    pub fn of_failure(load: &LoadState) -> Option<&'static str> {
        match load {
            LoadState::Failed { .. } | LoadState::Crashed { .. } | LoadState::Blocked { .. } => {
                Some("Not loaded")
            }
            LoadState::Blank | LoadState::Loading { .. } | LoadState::Ready { .. } => None,
        }
    }

    /// What it says.
    pub fn says(self) -> &'static str {
        match self {
            Self::Connection { security, .. } => security.label(),
            Self::Failed(word) => word,
        }
    }
}

/// How far a page load has come, from the runtime tab's states.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Progress {
    /// The request is out; nothing has come back yet.
    Fetching,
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
            Self::Page => "loading the page",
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
    /// The typed address was refused, or the load failed: why, with a retry.
    Failed {
        /// Why.
        error: String,
    },
}

impl UrlBar {
    /// What the bar shows, given what the user is doing and how the load stands.
    pub fn of(typing: &Typing, load: &LoadState) -> Self {
        match typing {
            Typing::Text { text } => Self::Editing { text: text.clone() },
            Typing::Refused { error } => Self::Failed {
                error: error.clone(),
            },
            Typing::Off => match load {
                LoadState::Loading { progress, .. } => Self::Loading {
                    progress: *progress,
                },
                LoadState::Failed { error, .. } => Self::Failed {
                    error: error.to_string(),
                },
                LoadState::Crashed { reason, .. } => Self::Failed {
                    error: reason.clone(),
                },
                LoadState::Blocked { reason, .. } => Self::Failed {
                    error: reason.to_string(),
                },
                LoadState::Blank | LoadState::Ready { .. } => Self::Idle,
            },
        }
    }

    /// Whether the bar offers a retry (a load failed or crashed; not a refused address).
    pub fn offers_retry(&self, typing: &Typing) -> bool {
        matches!(self, Self::Failed { .. }) && matches!(typing, Typing::Off)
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
    /// They submitted an address the browser refuses; shown until they type or navigate.
    Refused {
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
    /// The user submitted and the address was accepted, or the tab navigated by other means
    /// (a link, back, a page's `Navigator`).
    Navigated,
    /// The user submitted an address the browser refuses.
    Refused(String),
}

impl Typing {
    /// Whether the user is typing.
    pub fn is_text(&self) -> bool {
        matches!(self, Self::Text { .. })
    }

    /// The transition function: the only place the bar's own state changes.
    pub fn apply(&mut self, event: TypingEvent) {
        use TypingEvent as E;
        let next = match (std::mem::take(self), event) {
            (Self::Text { text }, E::Focus { .. }) => Self::Text { text },
            (_, E::Focus { current }) => Self::Text { text: current },
            (Self::Text { .. }, E::Edit(text)) => Self::Text { text },
            (Self::Text { .. } | Self::Refused { .. }, E::Escape) => Self::Off,
            (_, E::Navigated) => Self::Off,
            (_, E::Refused(error)) => Self::Refused { error },
            (s, _) => s,
        };
        *self = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address::Address;
    use rweb_runtime::Diagnostic;
    use rweb_runtime::tab::TabError;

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
            error: TabError::Load(Diagnostic::general("x", "no route")),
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
        assert!(bar.offers_retry(&t));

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
        t.apply(TypingEvent::Refused("plain HTTP".into()));
        let bar = UrlBar::of(&t, &LoadState::Blank);
        assert_eq!(
            bar,
            UrlBar::Failed {
                error: "plain HTTP".into()
            }
        );
        assert!(!bar.offers_retry(&t), "a refused address is not retried");
        t.apply(TypingEvent::Escape);
        assert_eq!(t, Typing::Off);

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
}
