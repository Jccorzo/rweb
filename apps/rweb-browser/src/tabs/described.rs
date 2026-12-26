//! What is worth keeping of the tabs when the window goes ([`Holds`]), beside what the desks say of them
//! ([`crate::desks::Described`]): [`Tabs::described`] says it of a window, and [`Tabs::have_again`] has a
//! window that just started begin with it.
//!
//! Nothing runs in the tabs that are had again, and nothing is asked for: a page waits until its tab is told
//! to load it ([`BrowserTab::waits`]), and a conversation has the question it began with, for the user to ask
//! or not ([`AiConversation::earlier_question`]). Nobody was heard from yet, so nothing is said of a site as
//! if somebody were, and nothing is opened ahead for one.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use rweb_runtime::PageId;

use super::Tabs;
use super::looked_for::Whose;
use crate::ai::{AiConversation, Piece};
use crate::desks::{Described, Desk, MAX_DESCRIBED, MAX_DESKS, TextOf};
use crate::history::{History, OfSearch, Place};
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
        now: Option<(usize, Place)>,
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
    /// it was when the tab went on from there. It copies no history, and what follows from one is worked out
    /// again only when that changed, so a window can ask on each frame.
    ///
    /// A conversation that was told of a tab the user locked is not among them. What is said in it, by the user
    /// too, can say what that tab does ([`Tabs::is_off_limits`]).
    pub fn described(&self, now: &dyn Fn(TabKey) -> Option<(PageId, Place)>) -> Described<Holds> {
        let mut whose = self.whose.borrow_mut();
        whose.look_at(&self.looked_for, &self.desks);
        let (mut keys, mut told_of) = (Vec::new(), Vec::new());
        // Both go through the tabs desk by desk, in the bar's order.
        let mut pages = self.pages.iter().flatten();
        let mut lists = self.desks.left_out();
        let (mut left_out, mut text_sizes) = (Vec::new(), Vec::new());
        let mut described = self.desks.outlined().pick(|tab| {
            let (page, list) = (pages.next()?, lists.next()?);
            let of = page.conversation();
            let of = of.map(|talk| whose.told_of(tab, page.talks(), talk, &self.desks));
            if of.as_ref().is_some_and(|(_, is_locked)| *is_locked) {
                return None;
            }
            let holds = match page.conversation() {
                Some(conversation) => Holds::Conversation {
                    service: conversation.provider(),
                    question: conversation.first_words().map(str::to_owned),
                },
                None if page.address().is_none() => Holds::Nothing,
                None => {
                    let place = |(page_id, place)| Some((page.entry_to_keep(page_id)?, place));
                    Holds::Page {
                        history: page.history().clone(),
                        now: now(tab).and_then(place),
                        title: page.kept_title(),
                    }
                }
            };
            left_out.push(list);
            text_sizes.push(page.text_size());
            keys.push(tab);
            told_of.push(of.map(|(told_of, _)| told_of));
            Some(holds)
        });
        self.say_whose_text(&mut described, &mut whose, &keys, &told_of);
        let tabs = described.desks.iter_mut().flat_map(|desk| &mut desk.tabs);
        for ((tab, left_out), text_size) in tabs.zip(left_out).zip(text_sizes) {
            tab.leaves_out = whose.numbers_of(left_out, &self.desks);
            tab.text_size = text_size;
        }
        described
    }

    /// Whether tab `tab` has a conversation that was told of a tab the user locked, so that nothing of it is
    /// kept.
    pub fn is_told_of_locked(&self, tab: TabKey) -> bool {
        let mut whose = self.whose.borrow_mut();
        whose.look_at(&self.looked_for, &self.desks);
        let page = self.tab(tab);
        let talk = page.and_then(|page| Some((page.talks(), page.conversation()?)));
        talk.is_some_and(|(changes, talk)| whose.told_of(tab, changes, talk, &self.desks).1)
    }

    /// Says of each tab that is `described` what of it has text of which tabs ([`Tabs::is_off_limits`]): the
    /// results for a passage and what they led on to, anywhere in its history, as the user can go back to them,
    /// and a conversation with its question. `keys` are their keys, and `told_of` is of which tabs a
    /// conversation was told. A passage can be from a tab that was closed.
    fn say_whose_text(
        &self,
        described: &mut Described<Holds>,
        whose: &mut Whose,
        keys: &[TabKey],
        told_of: &[Option<Arc<BTreeSet<TabKey>>>],
    ) {
        described.closed = whose.look(&self.looked_for, &self.desks, keys);
        let tabs = described.desks.iter_mut().flat_map(|desk| &mut desk.tabs);
        for ((tab, key), told_of) in tabs.zip(keys).zip(told_of) {
            match &tab.holds {
                Holds::Page { history, .. } => {
                    tab.text_of = whose.text_in(*key, history, &self.looked_for, &self.desks);
                }
                Holds::Conversation {
                    question: Some(_), ..
                } => {
                    let Some(told_of) = told_of else { continue };
                    let tabs = whose.numbers_of(told_of, &self.desks);
                    let text_of = TextOf {
                        page: 0,
                        tabs,
                        is_led_to: false,
                    };
                    tab.text_of = vec![text_of];
                    tab.text_of.retain(|of| !of.tabs.is_empty());
                }
                // Without a question a conversation says nothing of them.
                Holds::Conversation { .. } | Holds::Nothing => {}
            }
        }
    }

    /// Has the tabs that are `described` in the place of those there are, in a window that just started: see
    /// the module documentation. A locked tab is locked from the start. A conversation with a service that
    /// `registry` does not offer is left out, and what else makes no sense as
    /// [`crate::desks::Desks::have_again`] says.
    ///
    /// What has text of other tabs is off limits with these, as it was: a conversation, and each page of a
    /// history with what it leads on to on its site. Of the results for a passage it is the passage too that has
    /// it, in whatever tab they open: what they are for is in their address. Where no search of `registry` has
    /// such results, it is the page at that very address.
    pub fn have_again(&mut self, described: Described<Holds>, registry: &ProviderRegistry) {
        let blank = || BrowserTab::with_web(self.runtime.clone(), self.web.clone());
        let page_of = |holds| match holds {
            Holds::Nothing => Some(blank()),
            Holds::Page {
                history,
                now,
                title,
            } => {
                let history = left(&history, now, registry).called(title);
                Some(blank().with_history(history))
            }
            Holds::Conversation { service, question } => {
                let service = registry.get(service).and_then(ProviderSpec::ai)?;
                let mut page = blank();
                page.have_conversation(AiConversation::new(service).begun_with(question));
                Some(page)
            }
        };
        // There is no room for more on the desks. What has text of one that is over is to know.
        let on_desks = described.desks.iter().take(MAX_DESKS);
        let on_desks: usize = on_desks.map(|desk| desk.tabs.len()).sum();
        let mut room = 0..on_desks.min(MAX_DESCRIBED);
        let described = described.pick(|holds| room.next().and_then(|_| page_of(holds)));
        // Before anything of it is laid out: where a page was scrolled to is at that size.
        let mut described = described;
        for tab in described.desks.iter_mut().flat_map(|desk| &mut desk.tabs) {
            tab.holds.set_text_size(tab.text_size);
        }
        let mut with_words = Vec::new();
        let mut told = Vec::new();
        for (number, tab) in described.tabs().enumerate() {
            for TextOf {
                page,
                tabs,
                is_led_to,
            } in &tab.text_of
            {
                let entry = tab.holds.history().entries().get(*page);
                match entry {
                    Some(entry) => {
                        // What results only led on to is known of that tab alone.
                        let address = (!is_led_to).then(|| entry.address.clone());
                        with_words.push((number, *page, address, tabs.clone()));
                    }
                    None => told.push((number, tabs.clone())),
                }
            }
        }
        let mut numbers = 0..;
        let described = described.pick(|page| numbers.next().zip(Some(page)));
        let first_closed = described.len();
        let blank_tab = || (usize::MAX, blank());
        let (there, closed) = self.desks.have_again(described, blank_tab);
        // The key each tab has now, by its number.
        let mut keys: BTreeMap<usize, TabKey> = (first_closed..).zip(closed).collect();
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
        // One that was added is gone once it is left with nothing, also when what was on it is left out here.
        for desk in (0..self.pages.len()).rev() {
            let is_empty = match &self.pages[desk][..] {
                [] => true,
                // The lock of a tab is to know for what has text of it.
                [tab] => {
                    let mut keys = self.desks.all()[desk].tabs();
                    tab.is_empty() && !keys.any(|tab| self.desks.is_locked(tab))
                }
                _ => false,
            };
            if is_empty && self.desks.remove(desk).is_some() {
                self.pages.remove(desk);
            }
        }
        let squares = |tabs: &[usize]| -> BTreeSet<TabKey> {
            tabs.iter().filter_map(|of| keys.get(of).copied()).collect()
        };
        (self.looked_for, self.whose) = Default::default();
        // Pages that have text of the same tabs share what says so.
        let mut known: HashMap<Arc<Vec<usize>>, Arc<BTreeSet<Piece>>> = HashMap::new();
        let mut results = Vec::new();
        for (number, page, address, tabs) in with_words {
            let words = known.entry(tabs).or_insert_with_key(|tabs| {
                let words = squares(tabs).into_iter().map(Piece::before);
                Arc::new(words.collect())
            });
            if let Some(tab) = keys.get(&number).and_then(|key| self.tab_mut(*key)) {
                tab.had_words(page, words.clone());
            }
            results.extend(address.map(|address| (address, words.clone())));
        }
        self.looked_for.keep_results(results, registry);
        for (number, tabs) in told {
            let tab = keys.get(&number).and_then(|key| self.tab_mut(*key));
            if let Some(conversation) = tab.and_then(BrowserTab::conversation_mut) {
                conversation.was_told_of(squares(&tabs));
            }
        }
        self.follow_the_desks();
    }
}

/// `history` as the run of the browser that had it left it: with the place of each page, `now` for the entry
/// that it is of, and nothing of what showed them. Of a page a search was asked for the searches of `registry`
/// say whether its address says so.
fn left(history: &History, now: Option<(usize, Place)>, registry: &ProviderRegistry) -> History {
    let entries = history.entries().iter().enumerate();
    let pages = entries.map(|(at, entry)| {
        let now = now.filter(|(of, _)| *of == at);
        let mut page = entry.as_earlier(now.map(|(_, place)| place));
        if page.search.is_results() && registry.search_of(&page.address).is_some() {
            page.search = OfSearch::Asked;
        }
        page
    });
    History::earlier(pages, history.cursor().unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use rweb_flow::fenwick::ScrollAnchor;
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
    use crate::history::LeftAt;
    use crate::providers::{LaunchTarget, Secret, SecretLookup, vars};
    use crate::session::{fitting, from_text, to_text};
    use crate::tabs::{ChipState, Elsewhere, Offer};
    use crate::text_size::TextSize;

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

    /// What says that the first page of a tab, or its conversation, has text of `tabs`.
    fn of(tabs: Arc<Vec<usize>>) -> TextOf {
        TextOf {
            page: 0,
            tabs,
            is_led_to: false,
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
            text_size: TextSize::NORMAL,
            leaves_out: Arc::default(),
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
            closed: Vec::new(),
        }
    }

    fn nowhere(_: TabKey) -> Option<(PageId, Place)> {
        None
    }

    #[test]
    fn a_window_begins_with_the_tabs_there_were_and_asks_nobody_for_anything() {
        let net = Net::default();
        let read = went(&[
            ("/1", Some(Place::Document(anchor(3), TextSize::NORMAL))),
            ("/2", Some(Place::Web(Scroll { x: 0.0, y: 812.5 }))),
            ("/3", None),
        ]);
        let read = read.called(Some("Orders".to_owned()));
        let mut locked = tab(page(went(&[("/docked", None)]), None));
        locked.locked = true;
        let mut asks = tab(talk(ProviderId::Claude, "When is high tide?"));
        asks.leaves_out = vec![0, 3].into();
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
            closed: Vec::new(),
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
            "behind · a.test",
            "New tab",
            "Orders",
            "When is high tide?",
            "docked · a.test",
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
        let history = went(&[
            ("/1", None),
            ("/2", Some(Place::Document(anchor(3), TextSize::NORMAL))),
        ]);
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

    /// Which pages of each tab have text of which tabs.
    fn whose(tabs: &Tabs) -> Vec<Vec<(usize, Vec<usize>)>> {
        let described = tabs.described(&nowhere);
        let of = |tab: &DescribedTab<Holds>| {
            let of = tab.text_of.iter();
            of.map(|of| (of.page, of.tabs.to_vec())).collect()
        };
        described.tabs().map(of).collect()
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
        assert_eq!(whose(&tabs), [vec![], vec![], vec![(0, vec![0])]]);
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
        assert_eq!(whose(&again), [vec![], vec![], vec![(0, vec![0])]]);
        again.apply(StageMove::ToggleLock(square)).unwrap();
        again.apply(StageMove::Close(square)).unwrap();
        assert!(whose(&again).iter().all(Vec::is_empty), "it was not locked");
        assert!(again.described(&nowhere).tabs().all(|tab| !tab.locked));
        again.apply(again.to_reopen().unwrap()).unwrap();
        assert_eq!(whose(&again), [vec![], vec![], vec![(0, vec![0])]]);
    }

    #[test]
    fn the_results_for_a_passage_are_off_limits_where_the_tab_it_is_from_is_gone() {
        let registry = ProviderRegistry::default();
        let net = Net::default();
        let a_page = || page(went(&[("/1", None)]), None);
        // Of each tab whether the user locked it, and whether it is off limits.
        let locks = |tabs: &Tabs| -> Vec<(bool, bool)> {
            let of = |tab| (tabs.desks().is_locked(tab), tabs.is_off_limits(tab));
            tabs.ids().map(of).collect()
        };
        let mut tabs = net.started(one_desk(vec![a_page(), a_page()]));
        let results = look_for(&mut tabs, 2, "the winter offer", &registry);
        tabs.apply(StageMove::ToggleLock(2)).unwrap();
        let described = tabs.described(&nowhere);
        let expected = [(true, true), (false, false), (false, true)];
        assert_eq!(locks(&net.started(described.clone())), expected);
        // The tab it is from has no room in the file, or cannot be opened again.
        let mut first = true;
        let picked = described.pick(|holds| (!std::mem::take(&mut first)).then_some(holds));
        assert_eq!(locks(&net.started(picked)), expected[1..]);
        // It was closed. That is said of the results, and of nothing else in the tab that has them.
        tabs.apply(StageMove::Close(2)).unwrap();
        assert_eq!(locks(&tabs), expected[1..]);
        let _nav = tabs.tab_mut(results).unwrap().open(at("https://a.test/on"));
        assert_eq!(locks(&tabs), [(false, false); 2]);
        // From window to window, for as long as somebody can go back to them.
        for _ in 0..3 {
            let text = to_text(&fitting(tabs.described(&nowhere)));
            assert!(text.contains(r#""closed":[{"locked":true}]"#), "{text}");
            tabs = net.started(from_text(text.as_bytes()).unwrap());
            assert_eq!(locks(&tabs), [(false, false); 2]);
            let results = tabs.ids().nth(1).unwrap();
            let _nav = tabs.tab_mut(results).unwrap().back();
            assert_eq!(locks(&tabs), expected[1..]);
            let _nav = tabs.tab_mut(results).unwrap().forward();
        }
        let results = tabs.ids().nth(1).unwrap();
        tabs.apply(StageMove::Close(results)).unwrap();
        let text = to_text(&fitting(tabs.described(&nowhere)));
        assert!(!text.contains("closed"), "{text}");
    }

    /// The searches of a browser that has one of the user's own beside the others.
    fn with_own_search() -> ProviderRegistry {
        let own =
            |name: &str| (name == vars::SEARCH_URL).then(|| "https://find.test/?q={q}".into());
        ProviderRegistry::configured(&own).unwrap()
    }

    #[test]
    fn the_results_of_a_search_that_is_gone_are_known_by_their_address() {
        let (own, without) = (with_own_search(), ProviderRegistry::default());
        let net = Net::default();
        let a_page = || page(went(&[("/1", None)]), None);
        let mut tabs = net.started(one_desk(vec![a_page(), a_page()]));
        let [square, typed] = [2, 3];
        let results = look_for(&mut tabs, square, "the winter offer", &own);
        // Another search of the user's in the same tab, which is still there, changes nothing.
        let tide = without.target(without.search(), "high tide").unwrap();
        let LaunchTarget::Results(tide) = tide else {
            panic!("a search");
        };
        let _nav = tabs.tab_mut(results).unwrap().open(tide.clone());
        let _nav = tabs.tab_mut(typed).unwrap().open(tide);
        assert_eq!(whose(&tabs), [vec![], vec![], vec![(0, vec![0])]]);
        let _nav = tabs.tab_mut(results).unwrap().back();

        // Whenever the user locks the tab, in one start after the other, with the search and without it.
        for services in [&without, &without, &own, &without, &own] {
            let text = to_text(&tabs.described(&nowhere));
            tabs = net.tabs();
            tabs.have_again(from_text(text.as_bytes()).unwrap(), services);
            assert_eq!(to_text(&tabs.described(&nowhere)), text);
            let ids: Vec<_> = tabs.ids().collect();
            let off_limits = |tabs: &Tabs| -> Vec<bool> {
                ids.iter().map(|tab| tabs.is_off_limits(*tab)).collect()
            };
            assert_eq!(off_limits(&tabs), [false; 3]);
            tabs.apply(StageMove::ToggleLock(ids[0])).unwrap();
            assert_eq!(off_limits(&tabs), [true, false, true]);
            assert!(
                !tabs.desks().is_locked(ids[2]),
                "nothing has to be locked for it"
            );
            tabs.apply(StageMove::ToggleLock(ids[0])).unwrap();
        }
    }

    /// What results lead on to on their site has the words in its address too, or on it.
    #[test]
    fn what_the_results_for_a_passage_led_on_to_is_locked_with_its_tab_in_that_tab_alone() {
        let (own, without) = (with_own_search(), ProviderRegistry::default());
        let net = Net::default();
        let a_page = || page(went(&[("/1", None)]), None);
        let mut tabs = net.started(one_desk(vec![a_page(), a_page()]));
        let results = look_for(&mut tabs, 2, "the winter offer", &own);
        let go = |tabs: &mut Tabs, tab: TabKey, to: &str| {
            let _nav = tabs.tab_mut(tab).unwrap().open(at(to));
        };
        let more = "https://find.test/more?of=the%20winter%20offer";
        go(&mut tabs, results, more);
        // The same page in another tab came there in another way.
        go(&mut tabs, 3, more);
        let text = to_text(&tabs.described(&nowhere));
        assert!(text.contains(r#""text_of":[0]"#) && text.contains(r#""led_from":[0]"#));
        // With the search or without it, over and over.
        for services in [&own, &without, &without, &own] {
            let text = to_text(&tabs.described(&nowhere));
            tabs = net.tabs();
            tabs.have_again(from_text(text.as_bytes()).unwrap(), services);
            assert_eq!(to_text(&tabs.described(&nowhere)), text);
            let ids: Vec<_> = tabs.ids().collect();
            let off_limits = |tabs: &mut Tabs| -> Vec<bool> {
                tabs.apply(StageMove::ToggleLock(ids[0])).unwrap();
                let off = ids.iter().map(|tab| tabs.is_off_limits(*tab)).collect();
                tabs.apply(StageMove::ToggleLock(ids[0])).unwrap();
                off
            };
            assert_eq!(off_limits(&mut tabs), [true, false, true]);
            // And so is what it leads on to now, but nothing on another site.
            go(&mut tabs, ids[2], "https://find.test/even/more");
            assert_eq!(off_limits(&mut tabs), [true, false, true]);
            go(&mut tabs, ids[2], "https://a.test/found");
            assert_eq!(off_limits(&mut tabs), [true, false, false]);
            for _ in 0..2 {
                let _nav = tabs.tab_mut(ids[2]).unwrap().back();
            }
            assert_eq!(off_limits(&mut tabs), [true, false, true]);
            tabs = net.tabs();
            tabs.have_again(from_text(text.as_bytes()).unwrap(), services);
        }
    }

    /// Over the internet the results go only when the user picks them, as they do before a start.
    #[test]
    fn the_results_for_a_passage_are_picked_as_one_thing_after_a_start() {
        let net = Net::default();
        let a_page = || page(went(&[("/1", None)]), None);
        let asks = || talk(ProviderId::Claude, "Why?");
        let mut tabs = net.started(one_desk(vec![a_page(), asks()]));
        look_for(
            &mut tabs,
            2,
            "the winter offer",
            &ProviderRegistry::default(),
        );
        let mut tabs = net.started(tabs.described(&nowhere));
        let [square, asks, results] = tabs.ids().collect::<Vec<_>>()[..] else {
            panic!("three tabs");
        };
        let of_results = |tabs: &Tabs| {
            let all = tabs.picked_with(results);
            let may = |tab| tabs.tab(tab).unwrap().conversation().unwrap();
            (all.len(), may(asks).may_be_told(asks, &all))
        };
        assert_eq!(of_results(&tabs), (2, false));
        let all = tabs.picked_with(results);
        let conversation = tabs.tab_mut(asks).unwrap().conversation_mut().unwrap();
        conversation.pick(all);
        assert_eq!(of_results(&tabs), (2, true));
        // That picks nothing else of the square the passage is from.
        let conversation = tabs.tab(asks).unwrap().conversation().unwrap();
        assert!(!conversation.may_be_told(asks, &tabs.picked_with(square)));
    }

    #[test]
    fn a_desk_that_was_added_is_not_there_with_nothing_on_it() {
        let page_tab = || page(went(&[("/1", None)]), None);
        let with = |holds: Vec<Holds>| {
            let tree = (!holds.is_empty()).then_some(BspNode::Leaf(0));
            DescribedDesk {
                active: tree.as_ref().map(|_| 0),
                tree,
                tabs: holds.into_iter().map(tab).collect(),
            }
        };
        let gone = || talk(ProviderId::DuckDuckGo, "Who?");
        let desks = |last: Vec<Holds>, front| {
            // The first three are always there.
            let mut desks: Vec<_> = (0..3).map(|_| with(vec![Holds::Nothing])).collect();
            let more = [vec![Holds::Nothing], vec![page_tab()], vec![], vec![gone()]];
            desks.extend(more.into_iter().chain([last]).map(with));
            Net::default().started(Described {
                desks,
                front,
                closed: Vec::new(),
            })
        };
        let tabs = desks(vec![page_tab()], 7);
        assert_eq!(
            (tabs.desks().all().len(), tabs.desks().current_index()),
            (5, 4)
        );
        let at = |tabs: &Tabs| tabs.active().address().map(Address::url);
        assert_eq!(at(&tabs).as_deref(), Some("https://a.test/1"));
        assert_eq!(tabs.desks().all().iter().map(Desk::len).sum::<usize>(), 5);
        // The one in front is there, whatever is on it.
        let tabs = desks(vec![Holds::Nothing], 7);
        assert_eq!(
            (tabs.desks().all().len(), tabs.desks().current_index()),
            (5, 4)
        );
        assert!(tabs.has_nothing());
    }

    #[test]
    fn what_has_text_of_a_locked_tab_there_is_no_room_for_is_off_limits() {
        // The locked tab is on the desk after the last one there can be.
        let mut results = tab(page(went(&[("/1", None)]), None));
        let tabs = Arc::new(vec![1, 2]);
        results.text_of = vec![of(tabs)];
        let mut over = tab(Holds::Nothing);
        over.locked = true;
        let mut desks = vec![desk(vec![results, tab(Holds::Nothing)], 1)];
        desks.resize(MAX_DESKS, desk(Vec::new(), 0));
        for is_over in [false, true] {
            desks.truncate(MAX_DESKS - 1);
            desks.extend(is_over.then(|| desk(Vec::new(), 0)));
            desks.push(desk(vec![over.clone()], 0));
            let desks = desks.clone();
            let tabs = Net::default().started(Described {
                desks,
                front: 0,
                closed: Vec::new(),
            });
            let described = tabs.described(&nowhere);
            assert!(!described.desks[0].tabs[0].locked);
            let expected = match is_over {
                true => (2, vec![true]),
                false => (3, vec![]),
            };
            assert_eq!((described.len(), described.closed), expected);
            assert!(tabs.is_off_limits(2) && !tabs.is_off_limits(3));
        }
    }

    #[test]
    fn what_else_was_looked_for_is_not_tied_to_the_tab_of_a_passage() {
        let registry = ProviderRegistry::default();
        let search = |tabs: &mut Tabs, tab: TabKey, words: &str| {
            let target = registry.target(registry.search(), words).unwrap();
            let LaunchTarget::Results(address) = target else {
                panic!("a search");
            };
            // As for a query that the user typed.
            let page = tabs.tab_mut(tab).unwrap();
            page.looks_for(BTreeSet::new());
            let _nav = page.open(address);
        };
        let net = Net::default();
        let a_page = || page(went(&[("/1", None)]), None);
        let mut tabs = net.started(one_desk(vec![a_page(), a_page(), a_page()]));
        // In the tab with the results the user looks for something of their own, and for that and something
        // else in tabs that have nothing to do with it.
        let results = look_for(&mut tabs, 2, "the winter offer", &registry);
        search(&mut tabs, results, "weather");
        search(&mut tabs, 3, "weather");
        search(&mut tabs, 3, "trains");
        search(&mut tabs, 4, "trains");
        let _nav = tabs.tab_mut(3).unwrap().back();
        tabs.apply(StageMove::ToggleLock(2)).unwrap();
        let before = whose(&tabs);
        assert_eq!(before, [vec![], vec![], vec![], vec![(0, vec![0])]]);
        for _ in 0..3 {
            tabs = net.started(tabs.described(&nowhere));
            assert_eq!(whose(&tabs), before);
            let off_limits: Vec<_> = tabs.ids().map(|tab| tabs.is_off_limits(tab)).collect();
            assert_eq!(off_limits, [true, false, false, false]);
        }
        // To look for the passage itself is another thing.
        let ids: Vec<_> = tabs.ids().collect();
        search(&mut tabs, ids[2], "the winter offer");
        assert!(tabs.is_off_limits(ids[2]));
        let there = vec![(2, vec![0])];
        assert_eq!(whose(&tabs), [vec![], vec![], there, vec![(0, vec![0])]]);
    }

    /// What goes of the square of tab `of` with a question in tab `reader`.
    fn state(tabs: &Tabs, reader: TabKey, of: TabKey) -> ChipState {
        let chips = tabs.chips(reader, &[]);
        chips.iter().find(|chip| chip.tab == of).unwrap().state
    }

    /// It is the tab's, whatever is in it.
    #[test]
    fn how_large_the_texts_of_a_tab_are_goes_on() {
        let size = |percent| TextSize::of_percent(percent).unwrap();
        let net = Net::default();
        let there = vec![
            page(went(&[("/1", None), ("/2", None)]), None),
            talk(ProviderId::Claude, "Why?"),
            Holds::Nothing,
            page(went(&[("/1", None)]), None),
        ];
        let mut tabs = net.started(one_desk(there));
        let ids: Vec<_> = tabs.ids().collect();
        let percents = [150, 67, 200, 100];
        for (tab, percent) in ids.iter().zip(percents) {
            let page = tabs.tab_mut(*tab).unwrap();
            assert_eq!(page.set_text_percent(percent), Ok(()));
        }
        for _ in 0..3 {
            let text = to_text(&fitting(tabs.described(&nowhere)));
            assert_eq!(text.matches("text_size").count(), 3, "{text}");
            tabs = net.started(from_text(text.as_bytes()).unwrap());
            let now = tabs.ids().map(|tab| tabs.tab(tab).unwrap().text_size());
            assert!(now.eq(percents.map(size)));
        }
        // Of a size there is not it is as usual.
        for says in [
            "99", "0", "-150", "1e9", "150.5", "\"150\"", "null", "[150]",
        ] {
            let tab = format!(r#"{{"text_size":{says}}}"#);
            let text = format!(r#"{{"version":1,"desks":[{{"tabs":[{tab}]}}]}}"#);
            let tabs = net.started(from_text(text.as_bytes()).unwrap());
            assert!(tabs.active().text_size().is_normal(), "{says}");
        }
    }

    /// Two conversations beside each other are each told what the other says, and so of themselves.
    #[test]
    fn a_locked_conversation_that_was_told_what_it_says_itself_is_kept() {
        let net = Net::default();
        let a_page = || page(went(&[("/1", None)]), None);
        let there = vec![a_page(), talk(ProviderId::Local, "Why?")];
        let mut tabs = net.started(one_desk(there));
        let [square, told] = [2, 3];
        let conversation = |tabs: &mut Tabs| {
            let page = tabs.tab_mut(told).unwrap();
            page.conversation_mut().unwrap().was_told_of([square, told]);
        };
        conversation(&mut tabs);
        tabs.apply(StageMove::ToggleLock(told)).unwrap();
        assert!(!tabs.is_told_of_locked(told) && tabs.is_off_limits(told));
        for _ in 0..2 {
            let text = to_text(&fitting(tabs.described(&nowhere)));
            assert!(text.contains(r#""locked":true"#) && text.contains("Why?"));
            tabs = net.started(from_text(text.as_bytes()).unwrap());
            assert!(!tabs.is_told_of_locked(told) && tabs.is_off_limits(told));
        }
        // The lock of the page is another matter.
        tabs.apply(StageMove::ToggleLock(square)).unwrap();
        assert!(tabs.is_told_of_locked(told));
        assert_eq!(tabs.described(&nowhere).len(), 1);
    }

    /// What has text of a square that is left out is left out with it, also once that is closed.
    #[test]
    fn what_is_left_out_of_a_conversation_stays_so_when_it_is_closed() {
        let net = Net::default();
        let a_page = || page(went(&[("/1", None)]), None);
        let there = vec![a_page(), talk(ProviderId::Local, "Why?")];
        let mut tabs = net.started(one_desk(there));
        let (square, reader) = (2, 3);
        stage_of_all(&mut tabs);
        let left_out = StageMove::ToggleContext { reader, square };
        tabs.apply(left_out).unwrap();
        let registry = ProviderRegistry::default();
        let results = look_for(&mut tabs, square, "the winter offer", &registry);
        stage_of_all(&mut tabs);
        assert_eq!(state(&tabs, reader, results), ChipState::HoldsMuted);
        tabs.apply(StageMove::Close(square)).unwrap();
        assert_eq!(state(&tabs, reader, results), ChipState::HoldsMuted);
        for _ in 0..3 {
            let text = to_text(&fitting(tabs.described(&nowhere)));
            assert!(text.contains(r#""closed":[{}]"#), "{text}");
            tabs = net.started(from_text(text.as_bytes()).unwrap());
            stage_of_all(&mut tabs);
            let ids: Vec<_> = tabs.ids().collect();
            let [reader, results] = ids[..] else {
                panic!("{ids:?}")
            };
            assert_eq!(state(&tabs, reader, results), ChipState::HoldsMuted);
            assert!(!tabs.is_off_limits(results), "nobody locked it");
        }
    }

    /// Has every tab of the desk in front on its stage.
    fn stage_of_all(tabs: &mut Tabs) {
        let docked: Vec<_> = tabs.desks().current().tabs().collect();
        for tab in docked {
            let _ = tabs.apply(StageMove::BringBack(tab));
        }
    }

    #[test]
    fn a_conversation_is_off_limits_with_what_it_was_told_of_in_an_earlier_window() {
        let net = Net::default();
        let a_page = || page(went(&[("/1", None)]), None);
        let asks = |service| Holds::Conversation {
            service,
            question: None,
        };
        let all = vec![
            a_page(),
            asks(ProviderId::Claude),
            asks(ProviderId::Local),
            asks(ProviderId::Claude),
        ];
        let mut tabs = net.started(one_desk(all));
        let about = |square| PromptSource {
            text: "hidden-text".into(),
            squares: [square].into(),
            told: [crate::ai::Piece::page(square, "https://hidden.test/")].into(),
            ..PromptSource::default()
        };
        ask(&mut tabs, 3, AiPrompt::new("Why so low?").about(about(2)));
        // Of the browser's own words there is no question, which could say something of it.
        ask(&mut tabs, 5, AiPrompt::new(EXPLAIN).about(about(2)));
        let (none, first) = (vec![], vec![(0, vec![0])]);
        let expected = [none.clone(), first.clone(), none.clone(), none.clone()];
        for run in 0..4 {
            assert_eq!(whose(&tabs), expected, "{run}");
            let text = to_text(&tabs.described(&nowhere));
            assert!(!text.contains("hidden"), "{text}");
            tabs = net.started(from_text(text.as_bytes()).unwrap());
            assert_eq!(to_text(&tabs.described(&nowhere)), text);
            let [square, told, other, blank] = tabs.ids().collect::<Vec<_>>()[..] else {
                panic!("four tabs");
            };
            // It goes on so once something is asked in it.
            if run == 2 {
                ask(&mut tabs, told, AiPrompt::new("And now?"));
            }
            let is_locked = |tabs: &Tabs| [told, other, blank].map(|tab| tabs.is_off_limits(tab));
            assert_eq!(is_locked(&tabs), [false; 3]);
            tabs.apply(StageMove::ToggleLock(square)).unwrap();
            assert_eq!(is_locked(&tabs), [true, false, false]);
            assert_eq!(tabs.described(&nowhere).len(), 3, "it is not among them");
            assert_eq!(state(&tabs, other, told), ChipState::Locked);
            // Also by the key the tab has when it was closed and had again.
            tabs.apply(StageMove::Close(square)).unwrap();
            assert_eq!(is_locked(&tabs), [true, false, false]);
            tabs.apply(tabs.to_reopen().unwrap()).unwrap();
            let square = tabs.ids().next().unwrap();
            tabs.apply(StageMove::ToggleLock(square)).unwrap();
            assert_eq!(is_locked(&tabs), [false; 3]);
            let of = tabs.tab(told).unwrap().conversation().unwrap().squares();
            assert_eq!(of, [square].into());
        }
        assert_eq!(whose(&tabs), expected);
    }

    #[test]
    fn a_conversation_that_was_told_of_a_tab_before_is_asked_and_told_of_as_any_other() {
        let net = Net::default();
        let a_page = || page(went(&[("/1", None)]), None);
        let mut told = tab(talk(ProviderId::Claude, "Why so low?"));
        let tabs = Arc::new(vec![0]);
        told.text_of = vec![of(tabs)];
        let [other, away] = [ProviderId::Local, ProviderId::Gemini].map(|id| tab(talk(id, "Who?")));
        let there = vec![tab(a_page()), told, other, away];
        let mut tabs = net.started(Described {
            desks: vec![desk(there, 4)],
            front: 0,
            closed: Vec::new(),
        });
        let [square, told, other, away] = [2, 3, 4, 5];
        // What its own service is asked goes by what is told now: nothing of a tab that is locked.
        tabs.apply(StageMove::ToggleLock(square)).unwrap();
        ask(&mut tabs, told, AiPrompt::new("Why so low?"));
        // Another service gets what is said there, once it may.
        assert_eq!(state(&tabs, other, told), ChipState::Locked);
        tabs.apply(StageMove::ToggleLock(square)).unwrap();
        assert_eq!(state(&tabs, other, told), ChipState::Goes);
        // Over the internet it does when the user picks it: that is all there is to pick.
        assert_eq!(state(&tabs, away, told), ChipState::Unpicked);
        let chips = tabs.chips(away, &[]);
        let chip = chips.iter().find(|chip| chip.tab == told).unwrap();
        tabs.press_chip(away, chip);
        assert_eq!(state(&tabs, away, told), ChipState::Goes);
        let (reader, left_out) = (other, square);
        let leave_out = StageMove::ToggleContext {
            reader,
            square: left_out,
        };
        tabs.apply(leave_out.clone()).unwrap();
        assert_eq!(state(&tabs, other, told), ChipState::HoldsMuted);
        tabs.apply(leave_out).unwrap();
        assert!(tabs.follow_up(other, "What is it about?", &NoKeys).is_ok());
        let asked = tabs.tab(other).unwrap().conversation().unwrap();
        let [AiTurn::Question(asked)] = asked.turns() else {
            panic!("a question");
        };
        assert_eq!(asked.sources.len(), 1);
        assert!(asked.sources[0].text.contains("Why so low?"));
        // And so that one was told of the tab too.
        let squares = tabs.tab(other).unwrap().conversation().unwrap().squares();
        assert_eq!(squares, BTreeSet::from([square, told]));
    }

    /// A window asks on each frame. A file can say of a thousand conversations that each was told of every tab.
    #[test]
    fn what_conversations_were_told_of_is_worked_out_once_and_again_when_that_can_be_another() {
        let net = Net::default();
        let a_page = || page(went(&[("/1", None)]), None);
        let mut described = one_desk(vec![a_page(), a_page()]);
        for _ in 0..3 {
            let mut told = tab(talk(ProviderId::Claude, "Why?"));
            told.text_of = vec![of(Arc::new(vec![0, 1]))];
            described.desks[0].tabs.push(told);
        }
        described.desks[0].tabs[0].leaves_out = vec![1, 2].into();
        let mut tabs = net.started(described);
        let ids: Vec<_> = tabs.ids().collect();
        // So is what a tab leaves out.
        let [left_out, again] = [(); 2].map(|()| {
            let described = tabs.described(&nowhere);
            described.desks[0].tabs[0].leaves_out.clone()
        });
        assert!(*left_out == [1, 2] && Arc::ptr_eq(&left_out, &again));
        let lists = |tabs: &Tabs| -> Vec<(TabKey, Arc<Vec<usize>>)> {
            let described = tabs.described(&nowhere);
            let talks = described.tabs().filter(|tab| !tab.text_of.is_empty());
            let lists = talks.map(|tab| tab.text_of[0].tabs.clone());
            let told = ids[2..].iter().filter(|tab| !tabs.is_told_of_locked(**tab));
            told.copied().zip(lists).collect()
        };
        let is_same = |a: &(TabKey, Arc<_>), b: &(TabKey, Arc<_>)| Arc::ptr_eq(&a.1, &b.1);
        let first = lists(&tabs);
        assert!(first.len() == 3 && first.iter().all(|(_, of)| ***of == [0, 1]));
        let again = lists(&tabs);
        assert!(first.iter().zip(&again).all(|(a, b)| is_same(a, b)));
        // One is asked something: the others are what they were.
        ask(&mut tabs, ids[3], AiPrompt::new("And now?"));
        let asked = lists(&tabs);
        let same: Vec<_> = first
            .iter()
            .zip(&asked)
            .map(|(a, b)| is_same(a, b))
            .collect();
        assert_eq!(same, [true, false, true]);
        assert_eq!(*asked[1].1, [0, 1]);
        // A lock takes all of them out, and back; and by the key the tab has once it was closed and had again.
        for _ in 0..2 {
            tabs.apply(StageMove::ToggleLock(ids[1])).unwrap();
            assert!(lists(&tabs).is_empty());
            tabs.apply(StageMove::ToggleLock(ids[1])).unwrap();
            assert_eq!(lists(&tabs).len(), 3);
        }
        tabs.apply(StageMove::Close(ids[1])).unwrap();
        // The first tab leaves it out: it is counted after the others.
        assert!(lists(&tabs).iter().all(|(_, of)| ***of == [0, 4]));
        tabs.apply(tabs.to_reopen().unwrap()).unwrap();
        assert!(lists(&tabs).iter().all(|(_, of)| ***of == [0, 1]));
        let back = tabs.desks().current().active().unwrap();
        tabs.apply(StageMove::ToggleLock(back)).unwrap();
        assert!(lists(&tabs).is_empty());
    }

    /// What has text of which tabs in `tabs`, of those that are described: each by its place, and by the
    /// number the tab `tab` has there. A conversation has no page.
    type Relations = BTreeSet<(TabKey, Option<usize>, TabKey)>;

    /// The relations of the tabs `described`, with each tab as `now` says.
    fn relations(tabs: &Tabs, now: &BTreeMap<TabKey, TabKey>) -> Relations {
        let mut all = Relations::new();
        for (tab, called) in now {
            let page = tabs.tab(*tab).unwrap();
            let mut has = |page, of: BTreeSet<TabKey>| {
                let of = of.into_iter().map(|of| tabs.desks().by_now(of));
                let of = of.filter_map(|of| now.get(&of));
                all.extend(of.map(|of| (*called, page, *of)));
            };
            match page.conversation() {
                Some(told) if told.began_with().is_some() => has(None, told.squares()),
                Some(_) => {}
                None => {
                    for (n, entry) in page.history().entries().iter().enumerate() {
                        let results = tabs.looked_for.words(&entry.address);
                        let words = results.chain(entry.words.iter().cloned());
                        has(Some(n), words.map(|piece| piece.square()).collect());
                    }
                }
            }
        }
        all
    }

    /// A window whose user does anything, is closed and opened again, with the search of their own and
    /// without it, over and over.
    #[test]
    fn whatever_the_user_does_each_window_goes_on_from_the_one_before() {
        let services = [with_own_search(), ProviderRegistry::default()];
        let words = ["the winter offer", "weather", "trains", "a hat"];
        let (mut related, mut locked, mut told) = (0, 0, 0);
        for seed in 1..=WALKS {
            let mut state = seed;
            let mut any = |n: usize| {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (state >> 33) as usize % n
            };
            let net = Net::default();
            let mut tabs = net.tabs();
            let mut with = 0;
            for _ in 0..8 {
                let registry = &services[with];
                for _ in 0..any(14) {
                    let ids: Vec<_> = tabs.desks().current().tabs().collect();
                    let tab = ids[any(ids.len())];
                    let is_talk = tabs.tab(tab).unwrap().conversation().is_some();
                    let word = words[any(words.len())];
                    match any(13) {
                        0 => drop(tabs.apply(StageMove::Open { beside: None })),
                        1 => drop(tabs.apply(StageMove::ToggleLock(tab))),
                        2 => drop(tabs.apply(StageMove::Close(tab))),
                        3 => drop(tabs.to_reopen().map(|back| tabs.apply(back))),
                        4 => drop(tabs.apply(StageMove::SwitchDesk(any(3)))),
                        5 => {
                            let desk = any(3);
                            drop(tabs.apply(StageMove::MoveToDesk { tab, desk }));
                        }
                        // A passage of what is there, or of what was looked for with one.
                        6 | 7 => {
                            let _ = tabs.apply(StageMove::Solo(tab));
                            let found = tabs.search_passage(tab, || word.to_owned(), registry);
                            let found = found.ok().and_then(|mut found| found.opens.pop());
                            if let Some((opened, LaunchTarget::Results(address))) = found {
                                drop(tabs.tab_mut(opened).unwrap().open(address));
                            }
                        }
                        // The user's own words, with any search.
                        8 | 9 if !is_talk => {
                            let searches = registry.specs().filter(|spec| spec.ai().is_none());
                            let searches: Vec<_> = searches.map(ProviderSpec::id).collect();
                            let search = searches[any(searches.len())];
                            if let Ok(LaunchTarget::Results(address)) =
                                registry.target(search, word)
                            {
                                let page = tabs.tab_mut(tab).unwrap();
                                page.looks_for(BTreeSet::new());
                                drop(page.open(address));
                            }
                        }
                        // On to another page of the site, and to other results there.
                        12 if !is_talk => {
                            let page = tabs.tab_mut(tab).unwrap();
                            let more = |at: &Address| match any(2) {
                                0 => Address::parse(&format!("{}/more", at.origin)),
                                _ => Address::parse(&at.url().replace("q=", "q=more%20")),
                            };
                            if let Some(Ok(more)) = page.address().map(more) {
                                drop(page.open(more));
                            }
                        }
                        10 if !is_talk => {
                            let page = tabs.tab_mut(tab).unwrap();
                            drop(if any(2) == 0 {
                                page.back()
                            } else {
                                page.forward()
                            });
                        }
                        // A conversation that is told of the tab, or asked something more.
                        _ if is_talk => {
                            let page = tabs.tab_mut(tab).unwrap().conversation_mut().unwrap();
                            let _ = page.ask(AiPrompt::new(word), &NoKeys, &|_| false);
                        }
                        _ => {
                            let _ = tabs.apply(StageMove::Solo(tab));
                            let passage = tabs.passage(tab, || format!("{word}, it says"));
                            let claude = registry.get(ProviderId::Claude).unwrap().ai();
                            let opened = tabs.open_ai_beside(Some(tab), claude.unwrap());
                            if let (Ok(passage), Ok(opened)) = (passage, opened) {
                                let talk = opened.opens[0].0;
                                tabs.have_wait(talk, Some(passage));
                                let _ = tabs.follow_up(talk, word, &NoKeys);
                            }
                        }
                    }
                    // As the window does with whatever loads.
                    let ids: Vec<_> = tabs.ids().collect();
                    ids.iter().for_each(|tab| tabs.note_search(*tab, registry));
                }

                // As it is written.
                let described = fitting(tabs.described(&nowhere));
                let text = to_text(&described);
                let before = with;
                with = any(2);
                let mut again = net.tabs();
                again.have_again(from_text(text.as_bytes()).unwrap(), &services[with]);
                // Each tab that is described is there, on its desk and in its place.
                let is_described = |tab: &TabKey| {
                    let page = tabs.tab(*tab).unwrap().conversation();
                    let told_of = page.map(AiConversation::squares).unwrap_or_default();
                    // It can have been told what it says itself.
                    let mut others = told_of
                        .iter()
                        .filter(|of| tabs.desks().by_now(**of) != *tab);
                    !others.any(|of| tabs.desks().is_locked(*of))
                };
                let mut now = BTreeMap::new();
                for (was, is) in tabs.desks().all().iter().zip(again.desks().all()) {
                    now.extend(was.tabs().filter(is_described).zip(is.tabs()));
                }
                assert_eq!(now.len(), described.len(), "{seed}: {text}");
                let there = again
                    .ids()
                    .filter(|tab| again.tab(*tab).unwrap().holds_something());
                let holds_something = |tab: &&TabKey| tabs.tab(**tab).unwrap().holds_something();
                let kept = now.keys().filter(holds_something).count();
                // One in which only a passage was explained is there without a question.
                assert!(there.count() <= kept, "{seed}: {text}");
                assert_eq!(crate::session::lost(&described), 0, "{seed}: {text}");
                // Whichever tab is locked next, the same is off limits as before. A search that is there again
                // knows its other results too, and may say more.
                let is_there_again = with < before;
                let [was, is] = [
                    relations(&tabs, &now),
                    relations(&again, &now.values().map(|key| (*key, *key)).collect()),
                ];
                assert!(was.is_subset(&is), "{seed}: {text}");
                assert!(was == is || is_there_again, "{seed}: {text}");
                related += was.len();
                told += was.iter().filter(|(_, page, _)| page.is_none()).count();
                // Off limits is what was, also for a locked tab that is gone, and no other tab is locked.
                for (was, here) in &now {
                    let is_locked = again.desks().is_locked(*here);
                    assert_eq!(tabs.desks().is_locked(*was), is_locked, "{seed}: {text}");
                    let [was_off, is_off] = [tabs.is_off_limits(*was), again.is_off_limits(*here)];
                    assert!(
                        was_off == is_off || is_off && is_there_again,
                        "{seed}: {text}"
                    );
                    locked += usize::from(was_off);
                }
                // The next start is as this one. But where tabs were left out another one is active, or a
                // blank one is in front: then soon.
                let start = |text: &str| {
                    let mut tabs = net.tabs();
                    tabs.have_again(from_text(text.as_bytes()).unwrap(), &services[with]);
                    to_text(&fitting(tabs.described(&nowhere)))
                };
                let there = to_text(&fitting(again.described(&nowhere)));
                let is_whole = described.len() == tabs.ids().count();
                let mut as_there = described.clone();
                for desk in &mut as_there.desks {
                    // The only tab of a desk is on its stage at a start.
                    let is_only = desk.tabs.len() == 1;
                    desk.tree = desk.tree.take().or(is_only.then_some(BspNode::Leaf(0)));
                }
                assert!(
                    there == to_text(&as_there) || !is_whole || is_there_again,
                    "{seed}: {text}"
                );
                let mut starts = std::iter::successors(Some(there), |text| Some(start(text)));
                let mut last = starts.next();
                let is_steady = starts.take(4).any(|text| last.replace(text) == last);
                assert!(is_steady, "{seed}: {text}");
                tabs = again;
            }
        }
        assert!(related > WALKS as usize && locked > WALKS as usize && told > WALKS as usize / 4);
    }

    /// How many windows that goes through.
    const WALKS: u64 = 100;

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
            let left = LeftAt {
                anchor: anchor(n),
                ..LeftAt::default()
            };
            history.note_scroll(TabId(1), PageId(n as u64), left);
        }
        history.push(at("https://a.test/html"));
        history.shown_on_web();
        history.go(-2);
        let document = |block| Place::Document(anchor(block), TextSize::NORMAL);
        let now = Some((1, document(40)));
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
        let html = Place::Web(Scroll::default());
        let kept = [document(0), document(40), document(2), html];
        assert_eq!(places, kept.map(Some));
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
