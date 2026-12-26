//! What the browser asks before it quits, and what it says becomes of the tabs. To quit closes every one of
//! them. Where they are kept ([`crate::session_file`]) they open again at the next start, but what ran in them
//! and was typed there is gone all the same, and so are the answers of conversations.

use crate::desks::MAX_DESCRIBED;
use crate::tabs::Tabs;

/// How many tabs hold something, on all desks together ([`crate::tab::BrowserTab::holds_something`]). One in which
/// nothing was opened or asked yet holds nothing: every desk begins with one.
pub fn held(tabs: &Tabs) -> usize {
    let pages = tabs.ids().filter_map(|id| tabs.tab(id));
    pages.filter(|tab| tab.holds_something()).count()
}

/// Whether the browser asks before it quits: more than one tab holds something.
pub fn asks(tabs: &Tabs) -> bool {
    held(tabs) > 1
}

/// What it asks, by the tabs there are now: one may go while it asks.
pub fn question(tabs: &Tabs) -> String {
    match held(tabs) {
        0 => "Quit rweb?".to_owned(),
        1 => "Quit and close 1 tab?".to_owned(),
        n => format!("Quit and close {n} tabs?"),
    }
}

/// What the browser keeps of its tabs when it quits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keeps {
    /// Nothing: it was started for one page, another browser has the tabs that are kept, or the file with these
    /// is left as it is ([`crate::session_file`]).
    Nothing,
    /// It would, but it could not write that when it tried last.
    Failing,
    /// The tabs, but for conversations that were told of a locked one, and but for so many that hold something and
    /// have no room there ([`crate::session::lost`]).
    AllBut(usize),
}

/// What it says below that: whether the tabs are there again when it starts the next time, and what is lost
/// of them then. Nothing while no tab holds anything.
pub fn afterwards(tabs: &Tabs, keeps: Keeps) -> Option<String> {
    let held = held(tabs);
    let is_one = held == 1;
    let pages = tabs.ids().filter_map(|id| Some((id, tabs.tab(id)?)));
    let pages = pages.filter(|(_, tab)| tab.holds_something());
    let talks = pages.filter_map(|(id, tab)| Some((id, tab.conversation()?)));
    let (gone, kept): (Vec<_>, Vec<_>) = talks.partition(|(id, _)| tabs.is_told_of_locked(*id));
    let is_kept = match keeps {
        Keeps::AllBut(lost) => {
            // Those are of the first tabs, as many as are kept at the most.
            let over = tabs.ids().skip(MAX_DESCRIBED);
            let over = over.filter(|id| !tabs.is_told_of_locked(*id));
            let over = over.filter_map(|id| tabs.tab(id));
            let over = over.filter(|tab| tab.holds_something()).count();
            held.saturating_sub(lost + over + gone.len())
        }
        Keeps::Nothing | Keeps::Failing => 0,
    };
    let again = match is_kept {
        _ if held == 0 => return None,
        _ if keeps == Keeps::Failing => {
            let what = if is_one { "It" } else { "They" };
            return Some(format!(
                "{what} may not open again: what is open could not be saved."
            ));
        }
        0 => {
            let what = if is_one { "It is" } else { "They are" };
            return Some(format!("{what} closed for good."));
        }
        _ if is_one => "It opens again".to_owned(),
        n if n == held => "They open again".to_owned(),
        1 => "Only 1 of them opens again".to_owned(),
        n => format!("Only {n} of them open again"),
    };
    let answers = kept.iter().filter(|(_, talk)| talk.has_answers());
    let answers = match answers.count() {
        0 => String::new(),
        1 => " 1 conversation loses its answers.".to_owned(),
        n => format!(" {n} conversations lose their answers."),
    };
    let gone = match gone.len() {
        0 => String::new(),
        1 => " 1 conversation is closed for good: it was told of a locked tab.".to_owned(),
        n => format!(" {n} conversations are closed for good: they were told of a locked tab."),
    };
    Some(format!(
        "{again} the next time you start rweb.{answers}{gone}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::rc::Rc;

    use rweb_runtime::transport::{FetchError, FetchErrorKind, LocalFuture, Request, Response};
    use rweb_runtime::{DefaultEmbedder, Fetcher, Runtime, RuntimeLimits};

    use crate::address::Address;
    use crate::ai::{AiError, AiEvent, AiPrompt, EXPLAIN, PromptSource};
    use crate::desks::StageMove;
    use crate::providers::{ProviderId, ProviderRegistry, Secret, SecretLookup};

    struct NoKeys;

    impl SecretLookup for NoKeys {
        fn secret(&self, _: &str) -> Option<Secret> {
            None
        }
    }

    struct NoNet;

    impl Fetcher for NoNet {
        fn fetch(&self, _: Request) -> LocalFuture<Result<Response, FetchError>> {
            Box::pin(async { Err(FetchError::new(FetchErrorKind::Other, "offline")) })
        }
    }

    fn blank() -> Tabs {
        let limits = RuntimeLimits::DEFAULT;
        let runtime = Runtime::new(Rc::new(NoNet), Rc::new(DefaultEmbedder), limits);
        Tabs::new(Rc::new(runtime))
    }

    #[test]
    fn it_says_what_becomes_of_the_tabs() {
        let mut tabs = blank();
        let says =
            |tabs: &Tabs, keeps| afterwards(tabs, keeps).expect("a tab that holds something");
        for keeps in [Keeps::Nothing, Keeps::Failing, Keeps::AllBut(0)] {
            assert_eq!(afterwards(&tabs, keeps), None, "nothing is closed");
        }
        // One after the other: a page, and conversations with an answer.
        let address = Address::parse("http://127.0.0.1:1/a").unwrap();
        let _ = tabs.active_mut().open(address);
        for (keeps, words) in [
            (
                Keeps::AllBut(0),
                "It opens again the next time you start rweb.",
            ),
            (Keeps::AllBut(1), "It is closed for good."),
            (Keeps::Nothing, "It is closed for good."),
            (
                Keeps::Failing,
                "It may not open again: what is open could not be saved.",
            ),
        ] {
            assert_eq!(says(&tabs, keeps), words);
        }
        let registry = ProviderRegistry::default();
        let service = registry
            .get(ProviderId::Local)
            .and_then(|s| s.ai())
            .unwrap();
        let talk = |tabs: &mut Tabs, comes: &dyn Fn(u64) -> AiEvent| {
            tabs.new_tab();
            assert!(tabs.active_mut().begin_conversation(service.clone()));
            let tab = tabs.desks().current().active().unwrap();
            let ask = tabs.ask(tab, AiPrompt::new("Who?"), &NoKeys).unwrap();
            tabs.apply_answer(tab, comes(ask.generation()));
            Keeps::AllBut(0)
        };
        let fails = |generation| AiEvent::Failed {
            generation,
            error: AiError::Empty,
        };
        let answers = |generation| AiEvent::Text {
            generation,
            text: "She did.".to_owned(),
        };
        // Its question is there again, and nothing else was said.
        let all = talk(&mut tabs, &fails);
        let again = "They open again the next time you start rweb.";
        assert_eq!(says(&tabs, all), again);
        let all = talk(&mut tabs, &answers);
        let one = format!("{again} 1 conversation loses its answers.");
        assert_eq!(says(&tabs, all), one);
        let all = talk(&mut tabs, &answers);
        let two = "2 conversations lose their answers.";
        assert_eq!(says(&tabs, all), format!("{again} {two}"));
        for (keeps, words) in [
            // All but one.
            (Keeps::AllBut(1), "Only 3 of them open again the next time"),
            (Keeps::AllBut(2), "Only 2 of them open again the next time"),
            (Keeps::AllBut(3), "Only 1 of them opens again the next time"),
        ] {
            assert_eq!(says(&tabs, keeps), format!("{words} you start rweb. {two}"));
        }
        for keeps in [Keeps::Nothing, Keeps::AllBut(4)] {
            assert_eq!(says(&tabs, keeps), "They are closed for good.");
        }
        // Those that were told of a tab which is locked do not come back, with an answer or without one.
        let page = tabs.ids().next().unwrap();
        let all: Vec<_> = tabs.ids().skip(1).collect();
        for (told, kept, answers, gone) in [
            (
                all[2],
                "Only 3 of them open",
                " 1 conversation loses its answers.",
                "1 conversation is closed for good: it was",
            ),
            (
                all[0],
                "Only 2 of them open",
                " 1 conversation loses its answers.",
                "2 conversations are closed for good: they were",
            ),
            (
                all[1],
                "Only 1 of them opens",
                "",
                "3 conversations are closed for good: they were",
            ),
        ] {
            let source = PromptSource {
                text: "What it says.".to_owned(),
                squares: [page].into(),
                ..PromptSource::default()
            };
            let prompt = AiPrompt::new("And now?").with(vec![source]);
            let conversation = tabs.tab_mut(told).unwrap().conversation_mut().unwrap();
            let _ = conversation.ask(prompt, &NoKeys, &|_| false);
            tabs.apply(StageMove::ToggleLock(page)).unwrap();
            assert_eq!(
                says(&tabs, Keeps::AllBut(0)),
                format!(
                    "{kept} again the next time you start rweb.{answers} {gone} told of a locked tab."
                )
            );
            tabs.apply(StageMove::ToggleLock(page)).unwrap();
        }
        let failing = "They may not open again: what is open could not be saved.";
        assert_eq!(says(&tabs, Keeps::Failing), failing);
    }

    /// The words are the browser's, and are not kept, but the conversation is there again.
    #[test]
    fn a_conversation_in_which_a_passage_was_explained_opens_again_as_any_other() {
        let mut tabs = blank();
        let registry = ProviderRegistry::default();
        let service = registry
            .get(ProviderId::Local)
            .and_then(|s| s.ai())
            .unwrap();
        for answered in 1..=2 {
            tabs.new_tab();
            let begins = tabs.active_mut().begin_conversation(service.clone());
            assert!(begins);
            let tab = tabs.desks().current().active().unwrap();
            let passage = PromptSource {
                text: "The tide is low.".to_owned(),
                ..PromptSource::default()
            };
            let ask = AiPrompt::new(EXPLAIN).about(passage);
            let ask = tabs.ask(tab, ask, &NoKeys).unwrap();
            let answer = AiEvent::Text {
                generation: ask.generation(),
                text: "It is.".to_owned(),
            };
            tabs.apply_answer(tab, answer);
            let described = tabs.described(&|_| None);
            assert_eq!(held(&tabs), answered);
            let lost = crate::session::lost(&described);
            let says = afterwards(&tabs, Keeps::AllBut(lost)).unwrap();
            let expected = match answered {
                1 => {
                    "It opens again the next time you start rweb. 1 conversation loses its answers."
                }
                _ => {
                    "They open again the next time you start rweb. 2 conversations lose their answers."
                }
            };
            assert_eq!(says, expected);
        }
    }

    #[test]
    fn of_more_tabs_than_are_kept_it_says_how_many_open_again() {
        let mut tabs = blank();
        let address = Address::parse("http://127.0.0.1:1/a").unwrap();
        for n in 0..MAX_DESCRIBED + 3 {
            if n > 0 {
                tabs.apply(StageMove::OpenGroup(1)).unwrap();
            }
            let _ = tabs.active_mut().open(address.clone());
        }
        let described = tabs.described(&|_| None);
        assert_eq!(described.len(), MAX_DESCRIBED);
        let lost = crate::session::lost(&described);
        let says = afterwards(&tabs, Keeps::AllBut(lost)).unwrap();
        let expected =
            format!("Only {MAX_DESCRIBED} of them open again the next time you start rweb.");
        assert_eq!(says, expected);
    }

    #[test]
    fn it_asks_for_the_tabs_of_every_desk_that_hold_something() {
        let mut tabs = blank();
        let says = |tabs: &Tabs| (held(tabs), asks(tabs), question(tabs));
        assert_eq!(says(&tabs), (0, false, "Quit rweb?".to_owned()));
        // Blank ones, and what is only typed.
        tabs.apply(StageMove::OpenGroup(3)).unwrap();
        tabs.active_mut()
            .type_event(crate::urlbar::TypingEvent::Edit("example.com".to_owned()));
        assert_eq!(says(&tabs), (0, false, "Quit rweb?".to_owned()));
        let open = |tabs: &mut Tabs| {
            let address = Address::parse("http://127.0.0.1:1/a").unwrap();
            let _ = tabs.active_mut().open(address);
        };
        open(&mut tabs);
        assert_eq!(says(&tabs), (1, false, "Quit and close 1 tab?".to_owned()));
        let first = tabs.desks().current().active().unwrap();
        // One on another desk, which is not in front any more, and one in the bar.
        tabs.apply(StageMove::SwitchDesk(2)).unwrap();
        assert_eq!(held(&tabs), 1, "a desk begins with a blank one");
        open(&mut tabs);
        assert_eq!(says(&tabs), (2, true, "Quit and close 2 tabs?".to_owned()));
        tabs.apply(StageMove::SwitchDesk(0)).unwrap();
        tabs.apply(StageMove::DockToBar(first)).unwrap();
        assert_eq!(held(&tabs), 2);
        tabs.apply(StageMove::Close(first)).unwrap();
        assert_eq!(says(&tabs), (1, false, "Quit and close 1 tab?".to_owned()));
    }
}
