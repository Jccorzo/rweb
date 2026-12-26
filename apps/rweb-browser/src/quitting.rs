//! What the browser asks before it quits: to quit closes every tab, and one that is lost by a slip of
//! the hand is not opened again by itself.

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

#[cfg(test)]
mod tests {
    use super::*;

    use std::rc::Rc;

    use rweb_runtime::transport::{FetchError, FetchErrorKind, LocalFuture, Request, Response};
    use rweb_runtime::{DefaultEmbedder, Fetcher, Runtime, RuntimeLimits};

    use crate::address::Address;
    use crate::desks::StageMove;

    struct NoNet;

    impl Fetcher for NoNet {
        fn fetch(&self, _: Request) -> LocalFuture<Result<Response, FetchError>> {
            Box::pin(async { Err(FetchError::new(FetchErrorKind::Other, "offline")) })
        }
    }

    #[test]
    fn it_asks_for_the_tabs_of_every_desk_that_hold_something() {
        let limits = RuntimeLimits::DEFAULT;
        let runtime = Runtime::new(Rc::new(NoNet), Rc::new(DefaultEmbedder), limits);
        let mut tabs = Tabs::new(Rc::new(runtime));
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
