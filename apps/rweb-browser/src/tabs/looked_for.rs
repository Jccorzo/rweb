//! What was looked for that the user selected in a square ([`LookedFor`]).
//!
//! The results of such a search have that passage in them, in their address and in what they show. So they
//! hold text of the square it is from, as a conversation holds that of the squares it was told of, and are
//! off limits with it ([`Tabs::is_off_limits`](super::Tabs::is_off_limits)), also when the user locks it
//! only later. A tab knows that of the pages it opened for one, and of what they lead on to on the same site
//! ([`crate::history::Entry`]). What is known here goes by what the results are for and not by the tab they
//! opened in: it holds for the next page of them, for those of another search, and in whatever tab they are.
//!
//! An earlier run of the browser can have had a search that is not there any more. Then nobody knows what its
//! results are for, and what is known is of the page at that very address.
//!
//! A window asks for all of it on each frame, for what is worth keeping of its tabs. So which pages have such
//! text, and of which tabs, is worked out once ([`Whose`]) and again when something it follows from changed.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use crate::address::Address;
use crate::ai::{AiConversation, Piece};
use crate::desks::{Desks, TextOf};
use crate::history::{Entry, History};
use crate::providers::{LaunchTarget, ProviderRegistry};
use crate::web::TabKey;

/// Which of the passages it is, by when it was looked for first.
type Number = usize;

/// What a passage is of.
#[derive(Debug, Default)]
struct Passage {
    of: BTreeSet<Piece>,
    /// The squares of these.
    squares: BTreeSet<TabKey>,
}

/// The passages that were looked for, each with what it is of, in the squares whose text can be in it.
#[derive(Debug, Default)]
pub(super) struct LookedFor {
    /// What each is of.
    of: Vec<Passage>,
    /// The passages.
    passages: HashMap<String, Number>,
    /// The addresses of the results of those of which the passage is not known.
    addresses: HashMap<Address, Number>,
    /// The searches there are.
    services: Option<ProviderRegistry>,
    /// The sites of these. What is at another one is no result, which is known without a closer look.
    sites: BTreeSet<String>,
    /// How often any of this was changed.
    changes: u64,
}

impl LookedFor {
    /// `query`, which is the passages `words`, is looked for with one of `services`.
    pub(super) fn keep(
        &mut self,
        query: String,
        words: BTreeSet<Piece>,
        services: &ProviderRegistry,
    ) {
        self.look_with(services);
        let next = self.of.len();
        let number = *self.passages.entry(query).or_insert(next);
        self.is_of(number, words);
    }

    /// The page at each of `results` has text of these squares, as an earlier run of the browser knew: it is
    /// the results of a search, of one of `services` if that is still there, or what those led on to.
    pub(super) fn keep_results(
        &mut self,
        results: impl IntoIterator<Item = (Address, Arc<BTreeSet<Piece>>)>,
        services: &ProviderRegistry,
    ) {
        self.look_with(services);
        for (address, words) in results {
            let next = self.of.len();
            let number = match self.query_of(&address) {
                Some(query) => self.passages.entry(query).or_insert(next),
                None => self.addresses.entry(address).or_insert(next),
            };
            let number = *number;
            self.is_of(number, Arc::unwrap_or_clone(words));
        }
    }

    /// Passage `number` is of `words`, beside what it is known to be of.
    fn is_of(&mut self, number: Number, words: BTreeSet<Piece>) {
        if number == self.of.len() {
            self.of.push(Passage::default());
        }
        let passage = &mut self.of[number];
        passage.squares.extend(words.iter().map(Piece::square));
        passage.of.extend(words);
        self.changes += 1;
    }

    fn look_with(&mut self, services: &ProviderRegistry) {
        if self.services.as_ref() == Some(services) {
            return;
        }
        let results = services.specs().map(|spec| services.target(spec.id(), "a"));
        self.sites = results
            .filter_map(|target| match target {
                Ok(LaunchTarget::Results(address)) => Some(address.origin),
                _ => None,
            })
            .collect();
        self.services = Some(services.clone());
        self.changes += 1;
    }

    /// What the page at `address` is the results for, if it is a page of results.
    fn query_of(&self, address: &Address) -> Option<String> {
        let search = self.services.as_ref();
        let search = search.filter(|_| self.sites.contains(&address.origin));
        search?.search_of(address).map(|(_, query)| query)
    }

    /// The passages of which the page at `address` has text.
    fn passages_at(&self, address: &Address) -> impl Iterator<Item = Number> + use<> {
        let there = self.addresses.get(address);
        let query = self.query_of(address);
        let passage = query.and_then(|query| self.passages.get(&query));
        there.copied().into_iter().chain(passage.copied())
    }

    /// The passages whose results are at `address`.
    pub(super) fn words(&self, address: &Address) -> impl Iterator<Item = Piece> + '_ {
        let passages = self.passages_at(address);
        passages.flat_map(|number| self.of[number].of.iter().cloned())
    }

    /// What of page `entry` says whose text it has: the passages it is the results for, and the words the tab
    /// knows of it where these are of more than that.
    fn sources_of(&self, entry: &Entry) -> Vec<Source> {
        let passages: Vec<Number> = self.passages_at(entry.kept(None).0).collect();
        let is_known = |piece: &Piece| {
            let mut of = passages.iter().map(|passage| &self.of[*passage]);
            of.any(|of| of.squares.contains(&piece.square()))
        };
        let more = Some(&entry.words).filter(|words| !words.iter().all(is_known));
        let words = more.map(|words| Source::Words(words.clone()));
        let passages = passages.iter().map(|passage| Source::Passage(*passage));
        passages.chain(words).collect()
    }
}

/// What says whose text is in a page.
#[derive(Clone, Debug)]
enum Source {
    /// This passage: that is the same for all pages of its results.
    Passage(Number),
    /// What the tab knows of the page. Pages that lead on from one to the next have the same.
    Words(Arc<BTreeSet<Piece>>),
    /// The tabs a conversation was told of, or a tab leaves out.
    Told(Arc<BTreeSet<TabKey>>),
}

/// The same for two sources that are one: of which kind it is, and which of these.
type Key = (u8, usize);

/// What follows from a source.
#[derive(Debug)]
struct Says {
    /// The numbers of the tabs whose text it has.
    tabs: Arc<Vec<usize>>,
    /// The source, so that no other one gets its key meanwhile.
    _source: Source,
}

impl Source {
    fn key(&self) -> Key {
        match self {
            Self::Passage(number) => (0, *number),
            Self::Words(words) => (1, Arc::as_ptr(words) as usize),
            Self::Told(tabs) => (2, Arc::as_ptr(tabs) as usize),
        }
    }
}

/// What follows from a conversation.
#[derive(Debug)]
struct Talk {
    /// How often it had changed.
    changes: u64,
    /// The tabs it was told of.
    told_of: Arc<BTreeSet<TabKey>>,
    /// Whether one of these is locked, once that was asked.
    of_locked: Option<bool>,
}

/// Which pages of the tabs have text of which tabs, as it was worked out last. Each part of it goes with what
/// it follows from, and is worked out again once that is not the same any more.
#[derive(Debug, Default)]
pub(super) struct Whose {
    /// How often what was looked for had been changed.
    changes: u64,
    /// Of each tab the history it had, and what says of which of its pages whose text it has.
    pages: HashMap<TabKey, (History, Vec<(usize, Source)>)>,
    /// What follows from each conversation, by its tab.
    talks: HashMap<TabKey, Talk>,
    /// The tabs there were, and which of them were locked.
    locks: Vec<(TabKey, bool)>,
    /// What each of them left out.
    left_out: Vec<Arc<BTreeSet<TabKey>>>,
    /// By any key a tab had: the one it has by now, and whether it is locked.
    known: HashMap<TabKey, (TabKey, bool)>,
    /// Those that were described, in the order of their numbers. `None` once these say something else.
    described: Option<Vec<TabKey>>,
    /// The number of each of these, and of those that are closed and matter ([`Desks::count_closed`]).
    numbers: BTreeMap<TabKey, usize>,
    /// Whether each of the closed ones was locked.
    closed: Vec<bool>,
    /// What follows from each of these.
    of: HashMap<Key, Says>,
}

impl Whose {
    /// Has it say what is so of the tabs there are on `desks`, with the locks these have.
    pub(super) fn look_at(&mut self, looked_for: &LookedFor, desks: &Desks) {
        let is_other = self.changes != looked_for.changes;
        if is_other {
            self.changes = looked_for.changes;
            self.pages.clear();
        }
        let has_other_locks = !desks.locks().eq(self.locks.iter().copied());
        if has_other_locks {
            self.locks = desks.locks().collect();
            self.known.clear();
            self.talks.retain(|tab, talk| {
                talk.of_locked = None;
                self.locks.iter().any(|(there, _)| there == tab)
            });
        }
        let left_out = desks.left_out();
        let is_as_left = left_out.zip(&self.left_out).all(|(a, b)| Arc::ptr_eq(a, b));
        let leaves_out_others = has_other_locks || !is_as_left;
        if leaves_out_others {
            self.left_out = desks.left_out().cloned().collect();
        }
        if is_other || leaves_out_others {
            self.of.clear();
            // Who is counted after those that are described is another one too.
            self.described = None;
        }
    }

    /// The same for `described`, those of them that are described, in this order. Returns of those that are closed
    /// and matter whether each was locked ([`crate::desks::Described::closed`]).
    pub(super) fn look(
        &mut self,
        looked_for: &LookedFor,
        desks: &Desks,
        described: &[TabKey],
    ) -> Vec<bool> {
        self.look_at(looked_for, desks);
        if self.described.as_deref() != Some(described) {
            self.described = Some(described.to_vec());
            self.numbers = described.iter().copied().zip(0..).collect();
            self.pages.retain(|tab, _| self.numbers.contains_key(tab));
            self.closed = desks.count_closed(&mut self.numbers);
            self.of.clear();
        }
        self.closed.clone()
    }

    /// The tabs that `conversation` was told of, the one of `tab`, which had changed `changes` times; and
    /// whether the user locked one of them. It can have been told what it says itself, by a conversation or
    /// results beside it: its own lock keeps nothing from it.
    pub(super) fn told_of(
        &mut self,
        tab: TabKey,
        changes: u64,
        conversation: &AiConversation,
        desks: &Desks,
    ) -> (Arc<BTreeSet<TabKey>>, bool) {
        let work_out = || Talk {
            changes,
            told_of: Arc::new(conversation.squares()),
            of_locked: None,
        };
        let talk = self.talks.entry(tab).or_insert_with(work_out);
        if talk.changes != changes {
            *talk = work_out();
        }
        let of_locked = *talk.of_locked.get_or_insert_with(|| {
            let mut told_of = talk.told_of.iter();
            told_of.any(|square| {
                let (now, is_locked) = by_now(*square, &mut self.known, desks);
                is_locked && now != tab
            })
        });
        (talk.told_of.clone(), of_locked)
    }

    /// The numbers of those of `tabs` that have one.
    pub(super) fn numbers_of(
        &mut self,
        tabs: &Arc<BTreeSet<TabKey>>,
        desks: &Desks,
    ) -> Arc<Vec<usize>> {
        if tabs.is_empty() {
            return Arc::default();
        }
        let source = Source::Told(tabs.clone());
        let says = self.of.entry(source.key()).or_insert_with(|| {
            Says::of(
                source,
                tabs.iter().copied(),
                &self.numbers,
                &mut self.known,
                desks,
            )
        });
        says.tabs.clone()
    }

    /// Which pages of `tab`, which has this `history`, have text of which tabs.
    pub(super) fn text_in(
        &mut self,
        tab: TabKey,
        history: &History,
        looked_for: &LookedFor,
        desks: &Desks,
    ) -> Vec<TextOf> {
        let Self {
            pages,
            numbers,
            known: tabs,
            of,
            ..
        } = self;
        let work_out = || {
            let entries = history.entries().iter().enumerate();
            let with_text = entries.flat_map(|(page, entry)| {
                let sources = looked_for.sources_of(entry).into_iter();
                sources.map(move |source| (page, source))
            });
            (history.clone(), with_text.collect())
        };
        let known = pages.entry(tab).or_insert_with(work_out);
        if !known.0.has_entries_of(history) {
            *known = work_out();
        }
        let mut text_of = Vec::new();
        for (page, source) in &known.1 {
            let says = of.entry(source.key()).or_insert_with(|| {
                let squares = match source {
                    Source::Passage(passage) => looked_for.of[*passage].squares.clone(),
                    Source::Words(words) => words.iter().map(Piece::square).collect(),
                    Source::Told(tabs) => BTreeSet::clone(tabs),
                };
                Says::of(source.clone(), squares, numbers, tabs, desks)
            });
            if !says.tabs.is_empty() {
                text_of.push(TextOf {
                    page: *page,
                    tabs: says.tabs.clone(),
                    is_led_to: matches!(source, Source::Words(_)),
                });
            }
        }
        text_of
    }
}

impl Says {
    /// What `source` says, which has text of `squares`: which of `numbers` these have, by the key each tab has by
    /// now.
    fn of(
        source: Source,
        squares: impl IntoIterator<Item = TabKey>,
        numbers: &BTreeMap<TabKey, usize>,
        known: &mut HashMap<TabKey, (TabKey, bool)>,
        desks: &Desks,
    ) -> Self {
        let squares = squares.into_iter();
        let there = squares.filter_map(|square| numbers.get(&by_now(square, known, desks).0));
        let there: BTreeSet<usize> = there.copied().collect();
        Self {
            tabs: Arc::new(there.into_iter().collect()),
            _source: source,
        }
    }
}

/// The key that tab `tab` has by now, and whether it is locked. To ask the desks takes a look at every tab, and
/// the same ones are asked for by whatever has text of them.
fn by_now(
    tab: TabKey,
    known: &mut HashMap<TabKey, (TabKey, bool)>,
    desks: &Desks,
) -> (TabKey, bool) {
    let ask = || (desks.by_now(tab), desks.is_locked(tab));
    *known.entry(tab).or_insert_with(ask)
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::desks::StageMove;
    use crate::providers::vars;

    /// The history of a tab that looked for these, the last of them now.
    fn searches(services: &ProviderRegistry, all: &[&str]) -> History {
        let mut history = History::new();
        for words in all {
            history.push(results(services, words));
        }
        history
    }

    fn results(services: &ProviderRegistry, words: &str) -> Address {
        match services.target(services.search(), words).unwrap() {
            LaunchTarget::Results(address) => address,
            target => panic!("{target:?}"),
        }
    }

    /// What an earlier run knew of these squares.
    fn of<const N: usize>(squares: [TabKey; N]) -> BTreeSet<Piece> {
        squares.map(Piece::before).into()
    }

    #[test]
    fn a_page_of_results_is_known_by_what_it_is_for_or_else_by_its_address() {
        let own =
            |name: &str| (name == vars::SEARCH_URL).then(|| "https://find.test/?q={q}".into());
        let own = ProviderRegistry::configured(&own).unwrap();
        let without = ProviderRegistry::default();
        let mut looked_for = LookedFor::default();
        looked_for.keep("tide".into(), of([1]), &without);
        let known = |looked_for: &LookedFor, address: &Address| -> Vec<TabKey> {
            looked_for
                .words(address)
                .map(|piece| piece.square())
                .collect()
        };
        let [here, there] = [&without, &own].map(|services| results(services, "tide"));
        let next = Address::parse(&format!("{there}&page=2")).unwrap();
        assert_eq!(
            (known(&looked_for, &here), known(&looked_for, &there)),
            (vec![1], vec![])
        );
        // Of a search nobody knows it is that page and no other; of one there is, what it is for.
        let kept = [
            (there.clone(), Arc::new(of([2]))),
            (here.clone(), Arc::new(of([3]))),
        ];
        looked_for.keep_results(kept.clone(), &without);
        assert_eq!(
            (known(&looked_for, &here), known(&looked_for, &there)),
            (vec![1, 3], vec![2])
        );
        assert!(known(&looked_for, &next).is_empty());
        assert!(known(&looked_for, &results(&without, "high tide")).is_empty());
        let mut looked_for = LookedFor::default();
        looked_for.keep_results(kept, &own);
        for address in [here, there, next] {
            assert_eq!(known(&looked_for, &address), [2, 3], "{address}");
        }
    }

    /// A window asks on each frame, and most of the time nothing changed since the last one.
    #[test]
    fn whose_text_is_in_a_page_is_worked_out_once_and_again_when_that_can_be_another() {
        let services = ProviderRegistry::default();
        let mut desks = Desks::new();
        for _ in 0..3 {
            desks.apply(StageMove::Open { beside: None }).unwrap();
        }
        let mut looked_for = LookedFor::default();
        looked_for.keep("tide".into(), of([1, 2]), &services);
        let mut histories = [
            searches(&services, &["tide", "moon"]),
            searches(&services, &["moon", "tide", "tide"]),
        ];
        let mut whose = Whose::default();
        // What it says of tabs 3 and 4 when those of `described` are, and what it has worked out.
        let mut look = |looked_for: &LookedFor,
                        desks: &Desks,
                        described: &[TabKey],
                        histories: &[History; 2]| {
            whose.look(looked_for, desks, described);
            let mut says = Vec::new();
            for (tab, history) in [3, 4].into_iter().zip(histories) {
                let text_of = whose.text_in(tab, history, looked_for, desks);
                let pages = text_of.iter().map(|of| (of.page, of.tabs.to_vec()));
                let worked_out = (
                    whose.pages[&tab].1.as_ptr() as usize,
                    text_of.first().map(|of| of.tabs.clone()),
                );
                says.push((pages.collect::<Vec<_>>(), worked_out));
            }
            says
        };
        let is_same = |a: &(usize, Option<Arc<Vec<usize>>>),
                       b: &(usize, Option<Arc<Vec<usize>>>)| {
            let is_numbered_once = match (&a.1, &b.1) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            };
            (a.0 == b.0, is_numbered_once)
        };
        let all = [1, 2, 3, 4];
        let first = look(&looked_for, &desks, &all, &histories);
        let both = vec![0, 1];
        assert_eq!(first[0].0, [(0, both.clone())]);
        assert_eq!(first[1].0, [(1, both.clone()), (2, both.clone())]);
        assert!(Arc::ptr_eq(
            first[0].1.1.as_ref().unwrap(),
            first[1].1.1.as_ref().unwrap()
        ));
        // Another frame, and one after the tab went back.
        histories[1].go(-1);
        for _ in 0..2 {
            let again = look(&looked_for, &desks, &all, &histories);
            for (first, again) in first.iter().zip(&again) {
                assert_eq!(first.0, again.0);
                assert_eq!(is_same(&first.1, &again.1), (true, true));
            }
        }
        // One tab goes on: only what is in its history is looked at.
        histories[0].push(results(&services, "tide"));
        let on = look(&looked_for, &desks, &all, &histories);
        assert_eq!(on[0].0, [(0, both.clone()), (2, both.clone())]);
        assert_eq!(is_same(&first[0].1, &on[0].1), (false, true));
        assert_eq!(is_same(&first[1].1, &on[1].1), (true, true));

        // Other tabs, or in another order: other numbers, of the same pages.
        let fewer = look(&looked_for, &desks, &[2, 4, 3], &histories);
        assert_eq!(fewer[1].0, [(1, vec![0]), (2, vec![0])]);
        assert_eq!(is_same(&first[1].1, &fewer[1].1), (true, false));
        // One that is not described is locked, and counted after the others then, or is not any more.
        for of in [vec![0, 3], vec![0]] {
            desks.apply(StageMove::ToggleLock(1)).unwrap();
            let locked = look(&looked_for, &desks, &[2, 4, 3], &histories);
            assert_eq!(locked[0].0[0], (0, of.clone()));
            assert_eq!(locked[1].0[0], (1, of));
        }
        // It was closed, and is there again with another key.
        desks.apply(StageMove::Close(1)).unwrap();
        assert_eq!(
            look(&looked_for, &desks, &[2, 3, 4], &histories)[1].0[0],
            (1, vec![0])
        );
        let back = StageMove::Reopen {
            was: 1,
            desk: 0,
            index: 0,
            locked: false,
            leaves_out: BTreeSet::new(),
        };
        desks.apply(back).unwrap();
        assert_eq!(
            look(&looked_for, &desks, &[5, 2, 3, 4], &histories)[1].0[0],
            (1, both)
        );

        // A tab leaves out one that is not described, and nothing else changed.
        let reader = 3;
        desks
            .apply(StageMove::ToggleContext { reader, square: 2 })
            .unwrap();
        let before = look(&looked_for, &desks, &[5, 3, 4], &histories);
        assert_eq!(before[1].0[0], (1, vec![0, 3]));
        desks
            .apply(StageMove::ToggleContext { reader, square: 2 })
            .unwrap();
        let after = look(&looked_for, &desks, &[5, 3, 4], &histories);
        assert_eq!(after[1].0[0], (1, vec![0]));

        // Something else is looked for.
        looked_for.keep("moon".into(), of([4]), &services);
        let moon = look(&looked_for, &desks, &[5, 2, 3, 4], &histories);
        assert_eq!(moon[1].0[0], (0, vec![3]));
        looked_for.keep("moon".into(), of([2]), &services);
        assert_eq!(
            look(&looked_for, &desks, &[5, 2, 3, 4], &histories)[1].0[0],
            (0, vec![1, 3])
        );
        // Nothing stays of a tab that is not described.
        whose.look(&looked_for, &desks, &[2, 4]);
        assert!(whose.pages.keys().eq(&[4]));
    }
}
