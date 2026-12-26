//! What is worth keeping of the tabs when the window goes ([`Holds`]), beside what the desks say of them
//! ([`crate::desks::Described`]): [`Tabs::described`] says it of a window, and [`Tabs::have_again`] has a
//! window that just started begin with it.
//!
//! Nothing runs in the tabs that are had again, and nothing is asked for: a page waits until its tab is told
//! to load it ([`BrowserTab::waits`]), and a conversation has the question it began with, for the user to ask
//! or not ([`AiConversation::earlier_question`]). Nobody was heard from yet, so nothing is said of a site as
//! if somebody were, and nothing is opened ahead for one.

use std::collections::{BTreeMap, BTreeSet};

use rweb_flow::fenwick::ScrollAnchor;
use rweb_runtime::PageId;

use super::Tabs;
use super::looked_for::LookedFor;
use crate::ai::AiConversation;
use crate::desks::{Described, Desk};
use crate::history::History;
use crate::providers::{ProviderId, ProviderRegistry, ProviderSpec};
use crate::tab::BrowserTab;
use crate::web::TabKey;

/// What is in a tab, as far as that is kept.
#[derive(Clone, Debug, PartialEq)]
pub enum Holds {
    /// Nothing: the tab was nowhere yet.
    Nothing,
    /// It went somewhere.
    Page {
        /// Where, with the place each page was left at.
        history: History,
        /// Where the page that shows is scrolled to now, and the index of its entry in `history`, which has
        /// the place it was left at before.
        now: Option<(usize, ScrollAnchor)>,
        /// What the page calls itself, where the tab is called that ([`crate::tab::BrowserTab::title`]).
        title: Option<String>,
    },
    /// A conversation with an AI service.
    Conversation {
        /// The service.
        service: ProviderId,
        /// Its first question, in the user's words, if they said any. Nothing of what went with it, of the
        /// answers or of the questions after it is kept.
        question: Option<String>,
    },
}

impl Tabs {
    /// What is worth keeping of the tabs. `now` says which page of its runtime tab a tab shows, and where
    /// that is scrolled to now, if the window has it on a surface that scrolls: the history knows only where
    /// it was when the tab went on from there. It copies no history, so a window can ask on each frame.
    ///
    /// A conversation that was told of a tab the user locked is not among them. What is said in it, by the user
    /// too, can say what that tab does, and another window would not know that it is off limits
    /// ([`Tabs::is_off_limits`]).
    pub fn described(
        &self,
        now: &dyn Fn(TabKey) -> Option<(PageId, ScrollAnchor)>,
    ) -> Described<Holds> {
        let mut described = self.desks.described();
        self.say_whose_text(&mut described);
        // Both go through the tabs desk by desk, in the bar's order.
        let mut pages = self.pages.iter().flatten();
        described.pick(|tab| {
            let page = pages.next()?;
            if let Some(conversation) = page.conversation() {
                let told_of = conversation.squares();
                if told_of.into_iter().any(|tab| self.desks.is_locked(tab)) {
                    return None;
                }
                return Some(Holds::Conversation {
                    service: conversation.provider(),
                    question: conversation.first_words().map(str::to_owned),
                });
            }
            if page.address().is_none() {
                return Some(Holds::Nothing);
            }
            let place = |(page_id, anchor)| Some((page.entry_to_keep(page_id)?, anchor));
            Some(Holds::Page {
                history: page.history().clone(),
                now: now(tab).and_then(place),
                title: page.kept_title(),
            })
        })
    }

    /// Says of each tab that is `described` whose text is in it: of those that have the results for a passage
    /// anywhere in their history ([`Tabs::is_off_limits`]), as the user can go back to them. Where such a
    /// passage is from a tab that is locked and is not described, since it was closed, the results are locked.
    fn say_whose_text(&self, described: &mut Described<TabKey>) {
        if self.looked_for.is_empty() {
            return;
        }
        let keys = described.tabs().map(|tab| tab.holds).zip(0..);
        let numbers: BTreeMap<TabKey, usize> = keys.collect();
        let tabs = described.desks.iter_mut().flat_map(|desk| &mut desk.tabs);
        for (tab, page) in tabs.zip(self.pages.iter().flatten()) {
            let entries = page.history().entries().iter();
            let of = entries.flat_map(|entry| self.looked_for.squares(&entry.address));
            let of: BTreeSet<TabKey> = of.map(|of| self.desks.by_now(of)).collect();
            let number = |of: &TabKey| numbers.get(of).copied();
            let is_gone = |of: &TabKey| number(of).is_none() && self.desks.is_locked(*of);
            tab.locked |= of.iter().any(is_gone);
            let of = of.iter().filter(|of| **of != tab.holds);
            tab.text_of = of.filter_map(number).collect();
        }
    }

    /// Has the tabs that are `described` in the place of those there are, in a window that just started: see
    /// the module documentation. A locked tab is locked from the start. A conversation with a service that
    /// `registry` does not offer is left out, and what else makes no sense as
    /// [`crate::desks::Desks::have_again`] says.
    ///
    /// What is described as the results for a passage is off limits with the tab that is from, as it was: what
    /// they are for is in their address. Where no search of `registry` has such results, nothing would say so
    /// any more, and they are locked if that tab is.
    pub fn have_again(&mut self, mut described: Described<Holds>, registry: &ProviderRegistry) {
        let passages = take_passages(&mut described, registry);
        let blank = || BrowserTab::with_web(self.runtime.clone(), self.web.clone());
        let mut numbers = 0..;
        let page_of = |holds| match holds {
            Holds::Nothing => Some(blank()),
            Holds::Page {
                history,
                now,
                title,
            } => {
                let page = blank().with_history(left(&history, now));
                Some(page.with_earlier_title(title))
            }
            Holds::Conversation { service, question } => {
                let service = registry.get(service).and_then(ProviderSpec::ai)?;
                let mut page = blank();
                page.have_conversation(AiConversation::new(service).begun_with(question));
                Some(page)
            }
        };
        let described = described.pick(|holds| numbers.next().zip(page_of(holds)));
        let there = self.desks.have_again(described, || (usize::MAX, blank()));
        // The key each tab has now. The passages are of these.
        let mut keys = BTreeMap::new();
        let mut number_of = |desk: Vec<(usize, BrowserTab)>, tabs: &Desk| {
            let pages = desk.into_iter().zip(tabs.tabs());
            let pages = pages.map(|((number, page), key)| {
                keys.insert(number, key);
                page
            });
            pages.collect()
        };
        // The pages there were are closed with this.
        let desks = there.into_iter().zip(self.desks.all());
        self.pages = desks.map(|(desk, tabs)| number_of(desk, tabs)).collect();
        self.looked_for = LookedFor::default();
        for (query, of) in passages {
            let of = of.iter().filter_map(|of| keys.get(of).copied()).collect();
            self.looked_for.keep(query, of, registry);
        }
        self.follow_the_desks();
    }
}

/// The passages for which the tabs that are `described` have the results, each with the numbers of the tabs it
/// is from. A tab that has none though it is said to is locked, if one of these tabs is.
fn take_passages(
    described: &mut Described<Holds>,
    registry: &ProviderRegistry,
) -> Vec<(String, Vec<usize>)> {
    let locked: Vec<bool> = described.tabs().map(|tab| tab.locked).collect();
    let mut passages = Vec::new();
    for tab in described.desks.iter_mut().flat_map(|desk| &mut desk.tabs) {
        let Holds::Page { history, .. } = &tab.holds else {
            continue;
        };
        if tab.text_of.is_empty() {
            continue;
        }
        let entries = history.entries().iter();
        let results = entries.filter_map(|entry| registry.search_of(&entry.address));
        let before = passages.len();
        passages.extend(results.map(|(_, query)| (query, tab.text_of.clone())));
        let is_locked = |of: &usize| locked.get(*of) == Some(&true);
        tab.locked |= passages.len() == before && tab.text_of.iter().any(is_locked);
    }
    passages
}

/// `history` as the run of the browser that had it left it: with the place of each page, `now` for the entry
/// that it is of, and nothing of what showed them.
fn left(history: &History, now: Option<(usize, ScrollAnchor)>) -> History {
    let entries = history.entries().iter().enumerate();
    let pages = entries.map(|(at, entry)| {
        let now = now.filter(|(of, _)| *of == at);
        let (address, place) = entry.kept(now.map(|(_, anchor)| anchor));
        (address.clone(), place)
    });
    History::earlier(pages, history.cursor().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use rweb_flow::units::Lu;
    use rweb_runtime::transport::{
        FetchError, Fetcher, LocalFuture, NotConnected, Request, Response,
    };
    use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits, TabId};
    use rweb_webview::surface::Scroll;

    use super::*;
    use crate::address::Address;
    use crate::ahead::{MayGo, NotAhead};
    use crate::ai::{AiPrompt, AiTurn, EXPLAIN, PromptSource};
    use crate::bsp::BspNode;
    use crate::desks::{DescribedDesk, DescribedTab, StageMove};
    use crate::history::Place;
    use crate::providers::{LaunchTarget, Secret, SecretLookup, vars};
    use crate::session::{from_text, to_text};
    use crate::tabs::{ChipState, Elsewhere, Offer};

    /// A network where nobody ever answers. It keeps where a request went, or a connection was opened to.
    #[derive(Clone, Default)]
    struct Net(Rc<RefCell<Vec<String>>>);

    impl Fetcher for Net {
        fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
            self.0.borrow_mut().push(request.url);
            Box::pin(std::future::pending())
        }

        fn connect_ahead(&self, url: &str) -> LocalFuture<Result<(), NotConnected>> {
            self.0.borrow_mut().push(url.into());
            Box::pin(std::future::pending())
        }
    }

    impl Net {
        fn tabs(&self) -> Tabs {
            let (net, embedder) = (Rc::new(self.clone()), Rc::new(DefaultEmbedder));
            let runtime = Runtime::new(net, embedder, RuntimeLimits::DEFAULT);
            Tabs::new(Rc::new(runtime))
        }

        /// A window that just started, with the tabs that are `described`.
        fn started(&self, described: Described<Holds>) -> Tabs {
            let mut tabs = self.tabs();
            tabs.have_again(described, &ProviderRegistry::default());
            tabs
        }
    }

    struct NoKeys;

    impl SecretLookup for NoKeys {
        fn secret(&self, _: &str) -> Option<Secret> {
            None
        }
    }

    fn anchor(block: usize) -> ScrollAnchor {
        ScrollAnchor {
            block,
            offset: Lu::whole_px(7),
        }
    }

    fn at(url: &str) -> Address {
        Address::parse(url).unwrap()
    }

    /// The history of a tab that went to `pages` of a site and is at the last of them but one.
    fn went(pages: &[(&str, Option<Place>)]) -> History {
        let page = |(path, place): &(&str, _)| (at(&format!("https://a.test{path}")), *place);
        History::earlier(pages.iter().map(page), pages.len().saturating_sub(2))
    }

    fn page(history: History, title: Option<&str>) -> Holds {
        Holds::Page {
            history,
            now: None,
            title: title.map(str::to_owned),
        }
    }

    fn talk(service: ProviderId, question: &str) -> Holds {
        Holds::Conversation {
            service,
            question: Some(question.to_owned()),
        }
    }

    fn tab(holds: Holds) -> DescribedTab<Holds> {
        DescribedTab {
            holds,
            locked: false,
            leaves_out: Vec::new(),
            text_of: Vec::new(),
        }
    }

    /// A desk with `tabs`, of which those before `docked` are squares.
    fn desk(tabs: Vec<DescribedTab<Holds>>, docked: usize) -> DescribedDesk<Holds> {
        let squares: Vec<TabKey> = (0..docked as TabKey).collect();
        DescribedDesk {
            tabs,
            tree: BspNode::balanced(&squares),
            active: Some(0),
        }
    }

    fn one_desk(tabs: Vec<Holds>) -> Described<Holds> {
        let squares = tabs.len();
        Described {
            desks: vec![desk(tabs.into_iter().map(tab).collect(), squares)],
            front: 0,
        }
    }

    fn nowhere(_: TabKey) -> Option<(PageId, ScrollAnchor)> {
        None
    }

    #[test]
    fn a_window_begins_with_the_tabs_there_were_and_asks_nobody_for_anything() {
        let net = Net::default();
        let read = went(&[
            ("/1", Some(Place::Document(anchor(3)))),
            ("/2", Some(Place::Web(Scroll { x: 0.0, y: 812.5 }))),
            ("/3", None),
        ]);
        let mut locked = tab(page(went(&[("/docked", None)]), None));
        locked.locked = true;
        let mut asks = tab(talk(ProviderId::Claude, "When is high tide?"));
        asks.leaves_out = vec![0, 3];
        let nobody = Holds::Conversation {
            service: ProviderId::Local,
            question: None,
        };
        let front = vec![tab(page(read.clone(), Some("Orders"))), asks, locked];
        let behind = vec![tab(nobody), tab(page(went(&[("/behind", None)]), None))];
        let described = Described {
            desks: vec![
                desk(behind, 2),
                desk(vec![tab(Holds::Nothing)], 1),
                desk(front, 2),
            ],
            front: 2,
        };
        let tabs = net.started(described.clone());
        assert_eq!(tabs.described(&nowhere), described);

        // The first window had tab 1.
        assert_eq!(tabs.ids().collect::<Vec<_>>(), [2, 3, 4, 5, 6, 7]);
        assert_eq!(tabs.desks().on_screen(), [5, 6]);
        let tab = |id| tabs.tab(id).unwrap();
        for id in tabs.ids() {
            assert_eq!(tab(id).is_hidden(), ![5, 6].contains(&id), "{id}");
            assert_eq!(tab(id).waits(), [3, 5, 7].contains(&id), "{id}");
        }
        assert_eq!(*tab(5).history(), read);
        assert_eq!(tab(5).address(), Some(&at("https://a.test/2")));
        let titles: Vec<String> = tabs.ids().map(|id| tab(id).title()).collect();
        let expected = [
            "Local",
            "a.test/behind",
            "New tab",
            "Orders",
            "When is high tide?",
            "a.test/docked",
        ];
        assert_eq!(titles, expected);
        assert!(tabs.desks().is_locked(7) && !tabs.desks().is_locked(5));
        assert!(tabs.is_off_limits(7), "before anything loads there");
        assert!(net.0.borrow().is_empty());
        // No conversation knows of a tab that it was told of in the window before: none here has its key.
        let talks = tabs.ids().filter_map(|id| tab(id).conversation());
        let of: Vec<_> = talks.map(AiConversation::squares).collect();
        assert_eq!(of, [BTreeSet::new(), BTreeSet::new()]);
        // The surfaces follow too, and what there was is gone.
        assert_eq!(tabs.web_on_screen(), [5, 6].map(|id| tab(id).web_key()));
        assert!(tabs.closed().is_empty());
        assert!(!tabs.has_nothing());
    }

    #[test]
    fn a_page_is_asked_for_when_its_tab_loads_it_and_no_site_was_heard_from_before() {
        let net = Net::default();
        let history = went(&[("/1", None), ("/2", Some(Place::Document(anchor(3))))]);
        let two = vec![page(history.clone(), None), page(history, None)];
        let mut tabs = net.started(one_desk(two));
        let typed = |tabs: &Tabs| tabs.may_go(MayGo::Typed("https://a.test/2")).unwrap_err();
        assert_eq!(typed(&tabs), NotAhead::NeverShown);
        let href = "/2";
        for to in [MayGo::Link { tab: 2, href }, MayGo::InView { tab: 2, href }] {
            assert!(tabs.may_go(to).is_err(), "{to:?}");
        }
        assert!(
            tabs.follow(2, href, true, &ProviderRegistry::default())
                .is_err()
        );
        assert!(net.0.borrow().is_empty());

        // Told to, it asks for the one page. Whoever answers there, or nobody, did not do so yet.
        let tab = tabs.tab_mut(2).unwrap();
        assert!(!tab.is_reached());
        let _nav = tab.reopen().unwrap();
        assert!(tab.is_busy() && !tab.waits() && !tab.is_reached());
        assert_eq!(*net.0.borrow(), ["https://a.test/1"]);
        assert_eq!(typed(&tabs), NotAhead::NeverShown);
        assert!(tabs.tab(3).unwrap().waits());
        assert_eq!(net.0.borrow().len(), 1);
    }

    /// Whoever has the question an earlier run left, it is told to no service by any way there is.
    #[test]
    fn no_service_is_told_of_the_question_of_an_earlier_run() {
        const SAID: &str = "the winter offer";
        let net = Net::default();
        let left = talk(ProviderId::Claude, SAID);
        let mut tabs = net.started(one_desk(vec![left, talk(ProviderId::Local, "Who?")]));
        let registry = ProviderRegistry::default();
        let (talk, other) = (2, 3);
        assert_eq!(tabs.tab(talk).unwrap().title(), SAID);

        // For the user, the chip of its square says it, and that there is nothing to read.
        let chips = tabs.chips(other, &[]);
        assert_eq!(
            (chips[0].title.as_str(), chips[0].state),
            (SAID, ChipState::NoText)
        );
        assert!(!tabs.goes(other, &chips, false).unwrap().conversation);
        // As in any conversation in which nothing was asked: there is nothing to ask elsewhere, and what
        // is selected in it is said to be from its service.
        assert!(tabs.same_question(talk).is_none());
        let Elsewhere::Offers(offers) = tabs.elsewhere(talk, &registry) else {
            panic!("it is not locked");
        };
        assert!(offers.iter().all(|offer| matches!(offer, Offer::Beside(_))));
        let passage = tabs.passage(talk, || "Some words of it".to_owned());
        assert_eq!(passage.unwrap().from(), "Claude");
        assert!(!tabs.can_compare());

        // What each service gets is what the user asks it now.
        let told = |tabs: &Tabs, tab| match tabs.tab(tab).unwrap().conversation().unwrap().turns() {
            [AiTurn::Question(prompt)] => prompt.clone(),
            turns => panic!("{turns:?}"),
        };
        for tab in [other, talk] {
            let asked = tabs.follow_up(tab, "What is open?", &NoKeys);
            assert_eq!(
                asked.is_ok(),
                tab == other,
                "one has no key, and keeps the question"
            );
            assert_eq!(told(&tabs, tab).question, "What is open?");
        }
        assert_eq!(told(&tabs, other), AiPrompt::new("What is open?"));
        let sources = told(&tabs, talk).sources;
        let texts = sources
            .iter()
            .flat_map(|PromptSource { title, text, .. }| [title, text]);
        assert!(
            texts.into_iter().all(|text| !text.contains("Who?")),
            "{sources:?}"
        );
        assert_eq!(tabs.tab(talk).unwrap().title(), "What is open?");
        assert!(net.0.borrow().is_empty());
    }

    /// Asks `prompt` in the conversation of tab `tab`, whose service has no key: the question stays.
    fn ask(tabs: &mut Tabs, tab: TabKey, prompt: AiPrompt) {
        assert!(tabs.ask(tab, prompt, &NoKeys).is_err());
        let asked = tabs.tab(tab).unwrap().conversation().unwrap();
        assert_eq!(asked.turns().len(), 1);
    }

    /// What tab `n` of the desk in front is described as.
    fn held_by(tabs: &Tabs, n: usize) -> Option<Holds> {
        let desk = tabs.described(&nowhere).desks.swap_remove(0);
        desk.tabs.into_iter().nth(n).map(|tab| tab.holds)
    }

    #[test]
    fn a_conversation_that_was_told_of_a_locked_tab_is_not_kept() {
        let net = Net::default();
        let asks = || Holds::Conversation {
            service: ProviderId::Claude,
            question: None,
        };
        let history = went(&[("/1", None)]);
        let mut tabs = net.started(one_desk(vec![asks(), page(history, None), asks()]));
        let (told, square) = (2, 3);
        let source = PromptSource {
            title: "hidden-title".into(),
            url: "https://hidden.test/".into(),
            text: "hidden-text".into(),
            squares: [square].into(),
            ..PromptSource::default()
        };
        let prompt = AiPrompt::new("Who won?").with(vec![source]);
        let conversation = tabs.tab_mut(told).unwrap().conversation_mut().unwrap();
        let _ = conversation.ask(prompt, &NoKeys, &|_| false);
        // Only the question is, and nothing of what went with it.
        assert_eq!(
            held_by(&tabs, 0),
            Some(talk(ProviderId::Claude, "Who won?"))
        );
        let all = format!("{:?}", tabs.described(&nowhere));
        assert!(!all.contains("hidden"), "{all}");
        assert_eq!(tabs.described(&nowhere).len(), 3);

        tabs.apply(StageMove::ToggleLock(square)).unwrap();
        let described = tabs.described(&nowhere);
        assert_eq!(described.len(), 2, "{described:?}");
        assert!(!format!("{described:?}").contains("Who won?"));
        // Nor once that tab is closed, for it was locked then. The other conversation knows nothing of it.
        tabs.apply(StageMove::Close(square)).unwrap();
        assert_eq!((tabs.len(), tabs.described(&nowhere).len()), (2, 1));
        assert_eq!(held_by(&tabs, 0), Some(asks()));
        // One that is only locked itself comes back locked.
        tabs.apply(StageMove::ToggleLock(4)).unwrap();
        let desk = tabs.described(&nowhere).desks.swap_remove(0);
        assert!(desk.tabs.len() == 1 && desk.tabs[0].locked);
    }

    /// Has the passage `words`, selected in tab `of`, looked for with the user's search; the tab that is at
    /// the results, which nobody sends.
    fn look_for(tabs: &mut Tabs, of: TabKey, words: &str, registry: &ProviderRegistry) -> TabKey {
        let found = tabs.search_passage(of, || words.to_owned(), registry);
        let [(results, LaunchTarget::Results(address))] = &found.unwrap().opens[..] else {
            panic!("a search");
        };
        let _nav = tabs.tab_mut(*results).unwrap().open(address.clone());
        *results
    }

    #[test]
    fn the_results_for_a_passage_are_locked_with_its_tab_in_another_window_too() {
        let registry = ProviderRegistry::default();
        let net = Net::default();
        let a_page = || page(went(&[("/1", None)]), None);
        let mut tabs = net.started(one_desk(vec![a_page(), a_page()]));
        let [square, typed] = [2, 3];
        let results = look_for(&mut tabs, square, "the winter offer", &registry);
        // What the user looked for in their own words is of no tab, and the results can be behind another page.
        let own = registry.target(registry.search(), "high tide").unwrap();
        let LaunchTarget::Results(own) = own else {
            panic!("a search");
        };
        let _nav = tabs.tab_mut(typed).unwrap().open(own);
        let _nav = tabs.tab_mut(results).unwrap().open(at("https://a.test/on"));
        let whose = |tabs: &Tabs| -> Vec<Vec<usize>> {
            let described = tabs.described(&nowhere);
            described.tabs().map(|tab| tab.text_of.clone()).collect()
        };
        assert_eq!(whose(&tabs), [vec![], vec![], vec![0]]);
        let _nav = tabs.tab_mut(results).unwrap().back();

        // As the file has it.
        let text = to_text(&tabs.described(&nowhere));
        let described = from_text(text.as_bytes()).unwrap();
        let mut again = net.started(described);
        let [square, typed, results] = again.ids().collect::<Vec<_>>()[..] else {
            panic!("three tabs");
        };
        let off_limits = |tabs: &Tabs| [square, typed, results].map(|tab| tabs.is_off_limits(tab));
        assert_eq!(off_limits(&again), [false; 3]);
        again.apply(StageMove::ToggleLock(square)).unwrap();
        assert_eq!(off_limits(&again), [true, false, true]);
        assert!(!again.desks().is_locked(results), "that is the square's");
        // It goes on from window to window, and by the key a tab has when it was closed and had again.
        assert_eq!(whose(&again), [vec![], vec![], vec![0]]);
        again.apply(StageMove::ToggleLock(square)).unwrap();
        again.apply(StageMove::Close(square)).unwrap();
        assert!(whose(&again).iter().all(Vec::is_empty), "it was not locked");
        assert!(again.described(&nowhere).tabs().all(|tab| !tab.locked));
        again.apply(again.to_reopen().unwrap()).unwrap();
        assert_eq!(whose(&again), [vec![], vec![], vec![0]]);
    }

    #[test]
    fn the_results_for_a_passage_are_locked_where_nothing_else_would_say_that_they_are_to_be() {
        let registry = ProviderRegistry::default();
        let net = Net::default();
        let a_page = || page(went(&[("/1", None)]), None);
        let locks = |described: &Described<Holds>| -> Vec<bool> {
            described.tabs().map(|tab| tab.locked).collect()
        };
        let mut tabs = net.started(one_desk(vec![a_page(), a_page()]));
        look_for(&mut tabs, 2, "the winter offer", &registry);
        tabs.apply(StageMove::ToggleLock(2)).unwrap();
        let described = tabs.described(&nowhere);
        assert_eq!(locks(&described), [true, false, false]);
        // The tab it is from has no room in the file, or cannot be opened again.
        let mut first = true;
        let picked = described.pick(|holds| (!std::mem::take(&mut first)).then_some(holds));
        assert_eq!(locks(&picked), [false, true]);
        // It was closed.
        tabs.apply(StageMove::Close(2)).unwrap();
        assert_eq!(locks(&tabs.described(&nowhere)), [false, true]);

        // The search was the user's own, and is not there the next time.
        let own =
            |name: &str| (name == vars::SEARCH_URL).then(|| "https://find.test/?q={q}".into());
        let own = ProviderRegistry::configured(&own).unwrap();
        for is_locked in [false, true] {
            let mut tabs = net.started(one_desk(vec![a_page(), a_page()]));
            look_for(&mut tabs, 2, "the winter offer", &own);
            if is_locked {
                tabs.apply(StageMove::ToggleLock(2)).unwrap();
            }
            let described = tabs.described(&nowhere);
            let mut same = net.tabs();
            same.have_again(described.clone(), &own);
            assert_eq!(locks(&same.described(&nowhere)), [is_locked, false, false]);
            assert_eq!(same.is_off_limits(4), is_locked);
            let without = net.started(described);
            let locked = locks(&without.described(&nowhere));
            assert_eq!(locked, [is_locked, false, is_locked]);
        }
    }

    #[test]
    fn the_browser_s_own_words_are_no_question_of_the_user_s() {
        let about = || PromptSource {
            text: "hidden-text".into(),
            ..PromptSource::default()
        };
        for (prompt, kept) in [
            (AiPrompt::new(EXPLAIN).about(about()), None),
            (AiPrompt::new("Why?").about(about()), Some("Why?")),
            // The user can type these too.
            (AiPrompt::new(EXPLAIN), Some(EXPLAIN)),
        ] {
            let nobody = Holds::Conversation {
                service: ProviderId::Claude,
                question: None,
            };
            let mut tabs = Net::default().started(one_desk(vec![nobody]));
            ask(&mut tabs, 2, prompt);
            let Some(Holds::Conversation { question, .. }) = held_by(&tabs, 0) else {
                panic!("a conversation");
            };
            assert_eq!(question.as_deref(), kept);
        }
    }

    #[test]
    fn a_conversation_with_a_service_that_is_not_offered_is_left_out() {
        // One is a search, and one is offered only where the user says where it is.
        for service in [ProviderId::DuckDuckGo, ProviderId::Custom] {
            let there = page(went(&[("/1", None)]), None);
            let both = vec![talk(service, "Who?"), there.clone()];
            let tabs = Net::default().started(one_desk(both));
            assert_eq!(
                tabs.described(&nowhere).desks[0],
                one_desk(vec![there]).desks[0]
            );
            // Where that was the only one, the window begins as ever.
            let tabs = Net::default().started(one_desk(vec![talk(service, "Who?")]));
            assert!(tabs.has_nothing() && tabs.active().is_blank());
        }
    }

    #[test]
    fn a_history_is_had_again_with_its_places_and_without_what_showed_it() {
        // As it is in the window that goes: pages that ran, one where it is now and not where it was.
        let mut history = History::new();
        for (n, path) in ["/1", "/2", "/3"].into_iter().enumerate() {
            history.push(at(&format!("https://a.test{path}")));
            history.shown_by(TabId(1), PageId(n as u64));
            history.note_scroll(TabId(1), PageId(n as u64), anchor(n));
        }
        history.push(at("https://a.test/html"));
        history.shown_on_web();
        history.go(-2);
        let now = Some((1, anchor(40)));
        let holds = Holds::Page {
            history,
            now,
            title: None,
        };
        let net = Net::default();
        let tabs = net.started(one_desk(vec![holds]));
        let left = tabs.active().history();
        assert_eq!((left.cursor(), left.entries().len()), (Some(1), 4));
        let places: Vec<_> = left.entries().iter().map(|entry| entry.place()).collect();
        let document = |block| Some(Place::Document(anchor(block)));
        let html = Some(Place::Web(Scroll::default()));
        assert_eq!(places, [document(0), document(40), document(2), html]);
        assert!(!left.has_shown("https://a.test"));
        assert!(left.entries().iter().all(|entry| entry.page().is_none()));
        // One with nothing in it is an empty tab.
        let tabs = net.started(one_desk(vec![page(History::new(), Some("Orders"))]));
        assert!(tabs.active().is_blank() && tabs.active().title() == "New tab");
    }

    #[test]
    fn the_tabs_that_were_there_go() {
        let net = Net::default();
        let mut tabs = net.tabs();
        let _nav = tabs.active_mut().open(at("https://b.test/"));
        let ran = tabs.active().runtime_tab().unwrap().clone();
        tabs.apply(StageMove::ToggleLock(1)).unwrap();
        let there = one_desk(vec![page(went(&[("/1", None)]), None)]);
        tabs.have_again(there, &ProviderRegistry::default());
        assert!(matches!(
            ran.borrow().state(),
            rweb_runtime::tab::TabState::Closed
        ));
        assert!(tabs.tab(1).is_none() && tabs.active().waits());
        // A conversation can still have what it was told of one that was locked.
        assert!(tabs.desks().is_locked(1));
    }
}
