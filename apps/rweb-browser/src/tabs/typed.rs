//! What Enter does with what the user typed, where a search, a question and an address can all be
//! typed: said before, in the words of one function ([`Tabs::says`]).
//!
//! What the text means is [`ComposerInput::parse`]'s to say, and where it opens is asked of the rule by
//! which it does ([`Tabs::launch`], [`Tabs::open`]), so what is said and what Enter does cannot
//! disagree.

use super::{Place, Tabs};
use crate::address::PATH_CHARS;
use crate::ai::{one_line, seen};
use crate::providers::{
    ComposerInput, LaunchRefused, ProviderClass, ProviderLaunch, ProviderRegistry,
};
use crate::tab::shown_title;

/// Where what was typed opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opens {
    /// In the tab that is there.
    Here,
    /// In a new square beside the one that is there.
    Beside,
    /// In a new square for each service.
    Each,
}

impl Tabs {
    /// Whether the desk in front has nothing but an empty tab: the user is asked what is to be there.
    pub fn has_nothing(&self) -> bool {
        self.is_fresh(self.desks.current())
    }

    /// Where `typed` opens at `place`.
    pub fn opens(&self, typed: &ComposerInput, place: Place) -> Opens {
        let is_page = match typed {
            ComposerInput::Open(_) => true,
            ComposerInput::Launch(launch) => match launch.providers() {
                [service] => service.class() == ProviderClass::Web,
                _ => return Opens::Each,
            },
        };
        match self.gives_way(place, is_page) {
            Some(_) => Opens::Here,
            None => Opens::Beside,
        }
    }

    /// What Enter does with `typed` at `place`: "Opens `https://shop.test/`, in a new square", "Asks
    /// Claude, over the internet". Why it does nothing, when a service it is for cannot be asked.
    pub fn says(
        &self,
        typed: &ComposerInput,
        place: Place,
        registry: &ProviderRegistry,
    ) -> Result<String, LaunchRefused> {
        let (what, is_address) = match typed {
            ComposerInput::Open(address) => (format!("Opens {}", address.cut_to(PATH_CHARS)), true),
            ComposerInput::Launch(launch) => match registry.refusal(launch) {
                None => (registry.who(launch), false),
                Some(why) => return Err(why),
            },
        };
        let place = match (place, self.opens(typed, place)) {
            (Place::FreshDesk, Opens::Each) => ", each in a square on a fresh desk",
            (Place::FreshDesk, _) => ", on a fresh desk",
            (_, Opens::Each) => ", each in a new square",
            (Place::Here(_), Opens::Beside) => ", in a new square",
            (Place::Beside, Opens::Beside) if is_address => ", beside the active square",
            (Place::Beside, Opens::Here) if is_address => ", in the empty tab",
            (Place::Here(_) | Place::Beside, _) => "",
        };
        Ok(format!("{what}{place}"))
    }
}

/// `text` in quotation marks, as a row of the browser's can show it.
pub(super) fn quoted(text: &str) -> String {
    let shown = shown_title(text);
    let more = shown.len() < one_line(&seen(text)).len();
    format!("“{shown}{}”", if more { "…" } else { "" })
}

/// What the button says that asks `launch` in place of opening the address it reads as
/// ([`ComposerInput::instead`]): "Search DuckDuckGo for “main.rs” instead".
pub fn says_instead(launch: &ProviderLaunch) -> String {
    let query = quoted(launch.query());
    let services = launch.providers().iter();
    let says = services.map(|id| match id.class() {
        ProviderClass::Web => format!("Search {} for {query} instead", id.searched()),
        _ => format!("Ask {} {query} instead", id.name()),
    });
    says.collect::<Vec<_>>().join(", ")
}
