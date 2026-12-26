//! What of a square can go to another service, as the browser offers it with what it says of the page
//! ([`Tabs::elsewhere`]): the words of a search to another search, and the question a conversation began
//! with to another AI service.
//!
//! [`Tabs::is_off_limits`] is asked before anything of the square is read, when it is offered and again
//! when the user takes it ([`Tabs::go_elsewhere`]): of such a square nothing is offered, and nothing goes.

use super::typed::quoted;
use super::{Launched, NotLaunched, Tabs};
use crate::address::Address;
use crate::ai::{AiConversation, AiPrompt};
use crate::providers::{LaunchRefused, ProviderId, ProviderRegistry, ProviderSpec};
use crate::web::TabKey;

/// What of a square can go elsewhere.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Elsewhere {
    /// Nothing: it is off limits.
    Locked,
    /// Each of these, when the user takes it.
    Offers(Vec<Offer>),
}

/// Something of a square that goes to a service when the user takes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Offer {
    /// This web search looks for what the one looked for whose results the square shows, in that square.
    Search {
        /// The search.
        with: ProviderId,
        /// What is looked for.
        query: String,
    },
    /// This AI service is asked what the conversation began with, in a new square.
    Same {
        /// The service.
        of: ProviderId,
        /// The question.
        question: String,
        /// The passage it is about goes with it.
        passage: bool,
    },
    /// A conversation with this AI service opens beside the square. Nothing is asked.
    Beside(ProviderId),
}

impl Offer {
    /// The service it is of.
    pub fn service(&self) -> ProviderId {
        match self {
            Self::Search { with: id, .. } | Self::Same { of: id, .. } | Self::Beside(id) => *id,
        }
    }

    /// What the user reads before they take it: what goes, to whom, and `way`, which is where that is
    /// ([`ProviderSpec::way`]).
    pub fn says(&self, way: &str) -> String {
        let id = self.service();
        let name = id.name();
        match self {
            Self::Search { query, .. } => {
                format!("Search {}, {way}, for {}", id.searched(), quoted(query))
            }
            Self::Same {
                question, passage, ..
            } => {
                let passage = if *passage { " and the passage" } else { "" };
                let question = quoted(question);
                format!("Ask {name} the same, {way}: {question}{passage}")
            }
            Self::Beside(_) => format!("Open {name} beside, {way}"),
        }
    }
}

impl Tabs {
    /// What of tab `tab` can go elsewhere: when it shows the results of a web search the other searches,
    /// when it shows a conversation that was asked something the other AI services, and with any tab a
    /// conversation beside it with each AI service.
    pub fn elsewhere(&self, tab: TabKey, registry: &ProviderRegistry) -> Elsewhere {
        if self.is_off_limits(tab) {
            return Elsewhere::Locked;
        }
        let mut offers = Vec::new();
        let Some(shows) = self.tab(tab) else {
            return Elsewhere::Offers(offers);
        };
        let address = shows.address();
        let search_of = |address: &Address| registry.search_of(address);
        if let Some((search, query)) = address.and_then(search_of) {
            let others = registry.specs().filter(|spec| spec.ai().is_none());
            let others = others.map(ProviderSpec::id).filter(|id| *id != search);
            offers.extend(others.map(|with| Offer::Search {
                with,
                query: query.clone(),
            }));
        }
        let ais = || {
            let ais = registry.specs().filter(|spec| spec.ai().is_some());
            ais.map(ProviderSpec::id)
        };
        if let Some(same) = self.same_question(tab) {
            let asked = shows.conversation().map(AiConversation::provider);
            let others = ais().filter(|id| Some(*id) != asked);
            offers.extend(others.map(|of| Offer::Same {
                of,
                question: same.question.clone(),
                passage: same.passage.is_some(),
            }));
        }
        offers.extend(ais().map(Offer::Beside));
        Elsewhere::Offers(offers)
    }

    /// The user took `offer` of tab `tab`: what opens for it, and what is to be asked there. Refused when
    /// it is not offered any more, as it is not once the square is locked: what was read a moment ago is
    /// not what goes.
    pub fn go_elsewhere(
        &mut self,
        tab: TabKey,
        offer: &Offer,
        registry: &ProviderRegistry,
    ) -> Result<(Launched, Option<AiPrompt>), NotLaunched> {
        match self.elsewhere(tab, registry) {
            Elsewhere::Locked => return Err(NotLaunched::Locked),
            Elsewhere::Offers(offers) if offers.contains(offer) => {}
            Elsewhere::Offers(_) => return Err(NotLaunched::NotThere),
        }
        let asks = match offer {
            Offer::Search { with, .. } => {
                return Ok((self.search_again(tab, *with, registry)?, None));
            }
            Offer::Same { .. } => self.same_question(tab),
            Offer::Beside(_) => None,
        };
        let id = offer.service();
        let service = registry.get(id).and_then(ProviderSpec::ai);
        let service = service.ok_or(LaunchRefused::NotOffered(id))?;
        Ok((self.open_ai_beside(Some(tab), service)?, asks))
    }
}
