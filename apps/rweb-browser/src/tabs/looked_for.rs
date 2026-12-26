//! What was looked for that the user selected in a square ([`LookedFor`]).
//!
//! The results of such a search have that passage in them, in their address and in what they show. So they
//! hold text of the square it is from, as a conversation holds that of the squares it was told of, and are
//! off limits with it ([`Tabs::is_off_limits`](super::Tabs::is_off_limits)), also when the user locks it
//! only later. That goes by what the results are for and not by the tab they opened in: it holds for the
//! next page of them, for those of another search, and in whatever tab they are.

use std::collections::BTreeSet;

use crate::address::Address;
use crate::providers::ProviderRegistry;
use crate::web::TabKey;

/// The passages that were looked for, each with the tabs whose text is in it.
#[derive(Debug, Default)]
pub(super) struct LookedFor {
    passages: Vec<(String, BTreeSet<TabKey>)>,
    /// The searches there are.
    services: Option<ProviderRegistry>,
}

impl LookedFor {
    /// `query`, which has text of the tabs `squares`, is looked for with one of `services`.
    pub(super) fn keep(
        &mut self,
        query: String,
        squares: BTreeSet<TabKey>,
        services: &ProviderRegistry,
    ) {
        self.services = Some(services.clone());
        let mut known = self.passages.iter_mut();
        match known.find(|(passage, _)| *passage == query) {
            Some((_, of)) => of.extend(squares),
            None => self.passages.push((query, squares)),
        }
    }

    /// The tabs whose text is in the results at `address`.
    pub(super) fn squares(&self, address: &Address) -> impl Iterator<Item = TabKey> + '_ {
        let search = self.services.as_ref();
        let results = search.and_then(|services| services.search_of(address));
        let query = results.map(|(_, query)| query);
        let of = self.passages.iter();
        of.filter(move |(passage, _)| Some(passage) == query.as_ref())
            .flat_map(|(_, squares)| squares.iter().copied())
    }
}
