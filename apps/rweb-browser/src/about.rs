//! What the user asks for a menu about, with the right button or its key ([`About`]), and what each row of
//! that menu does ([`Act`]).
//!
//! A row acts on what the menu is about: that tab, whichever the active one is by then. One that would
//! change nothing now, or be refused, is not offered ([`Act::is_offered`]) and keeps its place all the
//! same, so that a hand finds every row where it was.

use std::borrow::Cow;

use crate::address::Address;
use crate::desks::{Desks, StageMove};
use crate::tab::BrowserTab;
use crate::tabs::Tabs;
use crate::web::TabKey;

/// What a menu is about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum About {
    /// A tab, by its pill in the bar.
    Tab(TabKey),
    /// The page of a tab on screen.
    Page(TabKey),
    /// A link in the page of a tab on screen.
    Link {
        /// The tab.
        tab: TabKey,
        /// The link's target, as the page has it.
        href: String,
    },
}

/// What a row of such a menu does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Has the docked tab come beside what is on the stage.
    ShowBeside,
    /// Puts the square in the bar.
    PutInBar,
    /// Has the tab alone on the stage.
    ShowOnly,
    /// Locks the tab.
    Lock,
    /// Unlocks it.
    Unlock,
    /// Takes the tab to desk `0`, `1`, ...
    MoveToDesk(usize),
    /// Closes the tab.
    Close,
    /// Copies what is selected in the page.
    Copy,
    /// Goes back in the tab.
    Back,
    /// Goes forward in it.
    Forward,
    /// Loads its page again.
    Reload,
    /// Copies its address, whole.
    CopyAddress,
    /// Opens the link in a square beside the one it is in.
    OpenBeside,
    /// Opens the link in the bar, and leaves the stage as it is.
    OpenInBar,
    /// Copies where the link leads, whole.
    CopyLink,
}

impl About {
    /// The tab it is about, or in the page of which it is.
    pub fn tab(&self) -> TabKey {
        match self {
            Self::Tab(tab) | Self::Page(tab) | Self::Link { tab, .. } => *tab,
        }
    }

    /// Whether that is still where the user pressed it: a tab in the bar of the desk in front, a page or a
    /// link on screen.
    pub fn is_there(&self, desks: &Desks) -> bool {
        match self {
            Self::Tab(tab) => desks.current().index_of(*tab).is_some(),
            Self::Page(tab) | Self::Link { tab, .. } => desks.is_on_screen(*tab),
        }
    }

    /// What its menu says it is, to who cannot see it.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Tab(_) => "Menu of this tab",
            Self::Page(_) => "Menu of this page",
            Self::Link { .. } => "Menu of this link",
        }
    }

    /// The rows of its menu, in their groups. `selected`: something is selected in the page.
    pub fn acts(&self, desks: &Desks, selected: bool) -> Vec<Vec<Act>> {
        match self {
            Self::Tab(tab) => {
                // By what the user sees: a narrow window may not show a square.
                let to_stage = match desks.is_on_screen(*tab) {
                    true => Act::PutInBar,
                    false => Act::ShowBeside,
                };
                let lock = match desks.is_locked(*tab) {
                    true => Act::Unlock,
                    false => Act::Lock,
                };
                let to_desk = (0..desks.all().len()).map(Act::MoveToDesk);
                vec![
                    vec![to_stage, Act::ShowOnly],
                    vec![lock],
                    to_desk.collect(),
                    vec![Act::Close],
                ]
            }
            Self::Page(_) if selected => vec![vec![Act::Copy]],
            Self::Page(_) => vec![
                vec![Act::Back, Act::Forward, Act::Reload],
                vec![Act::CopyAddress],
            ],
            Self::Link { .. } => vec![vec![Act::OpenBeside, Act::OpenInBar], vec![Act::CopyLink]],
        }
    }
}

impl Act {
    /// What it is called.
    pub fn title(self) -> Cow<'static, str> {
        Cow::Borrowed(match self {
            Self::ShowBeside => "Show Beside",
            Self::PutInBar => "Put in Bar",
            Self::ShowOnly => "Show Only This",
            Self::Lock => "Lock",
            Self::Unlock => "Unlock",
            Self::MoveToDesk(desk) => return format!("Move to Desk {}", desk + 1).into(),
            Self::Close => "Close",
            Self::Copy => "Copy",
            Self::Back => "Back",
            Self::Forward => "Forward",
            Self::Reload => "Reload",
            Self::CopyAddress => "Copy Address",
            Self::OpenBeside => "Open Beside",
            Self::OpenInBar => "Open in the Bar",
            Self::CopyLink => "Copy Link",
        })
    }

    /// The move of the stage it is for tab `tab`. `None` when it is none, or nothing would come of it.
    pub fn to_move(self, tab: TabKey, desks: &Desks) -> Option<StageMove> {
        let mv = match self {
            Self::ShowBeside => desks.to_show_beside(tab),
            // The only page of a desk stays where the user sees it.
            Self::PutInBar if desks.current().len() == 1 => return None,
            Self::PutInBar => StageMove::DockToBar(tab),
            Self::ShowOnly => StageMove::Solo(tab),
            Self::Lock | Self::Unlock => StageMove::ToggleLock(tab),
            Self::MoveToDesk(desk) => StageMove::MoveToDesk { tab, desk },
            Self::Close => StageMove::Close(tab),
            _ => return None,
        };
        desks.changes(&mv).then_some(mv)
    }

    /// Whether it would do now what it is called, for what `about` is about.
    pub fn is_offered(self, about: &About, tabs: &Tabs) -> bool {
        let id = about.tab();
        let Some(tab) = tabs.tab(id) else {
            return false;
        };
        match self {
            // It is a row only while something is selected.
            Self::Copy => true,
            Self::Back => tab.history().can_go_back(),
            Self::Forward => tab.history().can_go_forward(),
            Self::Reload => tabs.can_reload(id),
            Self::CopyAddress => tab.asked().is_some(),
            Self::OpenBeside | Self::OpenInBar | Self::CopyLink => leads_to(about, tab).is_some(),
            _ => self.to_move(id, tabs.desks()).is_some(),
        }
    }
}

/// Where the link that `about` is about leads, in the page of `tab`. `None` when it is about none, or one
/// that no page may name.
pub fn leads_to(about: &About, tab: &BrowserTab) -> Option<Address> {
    match about {
        About::Link { href, .. } => tab.link_address(href).ok(),
        About::Tab(_) | About::Page(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1 beside 2, the active one, and 3 in the bar.
    fn desks() -> Desks {
        let mut desks = Desks::new();
        for mv in [
            StageMove::Open { beside: None },
            StageMove::Open { beside: None },
            StageMove::DockToBar(3),
            StageMove::Focus(2),
        ] {
            desks.apply(mv).unwrap();
        }
        desks
    }

    /// The titles of the rows about tab `tab`, a group a line, those that would do nothing in brackets.
    fn rows(desks: &Desks, tab: TabKey) -> String {
        let says = |act: Act| match act.to_move(tab, desks) {
            Some(_) => act.title().into_owned(),
            None => format!("({})", act.title()),
        };
        let groups = About::Tab(tab).acts(desks, false).into_iter();
        let groups = groups.map(|acts| acts.into_iter().map(says).collect::<Vec<_>>().join(", "));
        groups.collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn the_rows_of_a_tab_keep_their_place_whatever_can_be_done() {
        let mut desks = desks();
        let of_square = "Put in Bar, Show Only This\nLock\n(Move to Desk 1), Move to Desk 2, \
                         Move to Desk 3\nClose";
        assert_eq!(rows(&desks, 1), of_square);
        assert_eq!(rows(&desks, 2), of_square);
        let docked = of_square.replace("Put in Bar", "Show Beside");
        assert_eq!(rows(&desks, 3), docked);
        // Alone already. In the bar it goes all the same, for there is another tab to look at.
        desks.apply(StageMove::Solo(1)).unwrap();
        desks.apply(StageMove::ToggleLock(1)).unwrap();
        let alone = "Put in Bar, (Show Only This)\nUnlock\n";
        assert!(rows(&desks, 1).starts_with(alone), "{}", rows(&desks, 1));
        // The only page of a desk stays, and there is one more desk to go to.
        desks.apply(StageMove::AddDesk).unwrap();
        let only = desks.current().active().unwrap();
        let expected = "(Put in Bar), (Show Only This)\nLock\nMove to Desk 1, Move to Desk 2, \
                        Move to Desk 3, (Move to Desk 4)\nClose";
        assert_eq!(rows(&desks, only), expected);
    }

    #[test]
    fn a_square_that_a_narrow_window_does_not_show_is_one_to_show() {
        let mut desks = desks();
        desks.apply(StageMove::Resized(500.0)).unwrap();
        assert_eq!(desks.on_screen(), [2]);
        assert!(rows(&desks, 2).starts_with("Put in Bar, "));
        for tab in [1, 3] {
            assert!(rows(&desks, tab).starts_with("Show Beside, "), "{tab}");
            let mut after = desks.clone();
            let mv = Act::ShowBeside.to_move(tab, &desks).unwrap();
            after.apply(mv).unwrap();
            assert_eq!(after.on_screen(), [tab]);
        }
    }

    #[test]
    fn a_row_moves_the_tab_it_is_about_and_no_other() {
        let before = desks();
        for (tab, other) in [(1, 2), (3, 1)] {
            for act in About::Tab(tab).acts(&before, false).concat() {
                let Some(mv) = act.to_move(tab, &before) else {
                    continue;
                };
                let mut after = before.clone();
                after.apply(mv).unwrap();
                let is =
                    |desks: &Desks, tab| (desks.current().is_on_stage(tab), desks.is_locked(tab));
                let (on_stage, locked) = is(&after, tab);
                let done = match act {
                    Act::ShowBeside => on_stage && after.current().squares().len() == 3,
                    Act::PutInBar => !on_stage && after.current().index_of(tab).is_some(),
                    Act::ShowOnly => after.current().squares() == [tab],
                    Act::Lock => locked,
                    Act::MoveToDesk(desk) => after.all()[desk].index_of(tab).is_some(),
                    Act::Close => after.find(tab).is_none(),
                    act => panic!("{act:?} is no row of a tab"),
                };
                assert!(done, "{act:?} of {tab}");
                if act != Act::ShowOnly {
                    assert_eq!(is(&after, other), is(&before, other), "{act:?} of {tab}");
                }
            }
        }
    }

    #[test]
    fn a_page_has_a_copy_of_what_is_selected_and_else_its_history() {
        let desks = desks();
        let titles = |about: &About, selected| {
            let acts = about.acts(&desks, selected).concat().into_iter();
            acts.map(|act| act.title().into_owned()).collect::<Vec<_>>()
        };
        let page = About::Page(1);
        assert_eq!(titles(&page, true), ["Copy"]);
        let of_page = ["Back", "Forward", "Reload", "Copy Address"];
        assert_eq!(titles(&page, false), of_page);
        let link = About::Link {
            tab: 1,
            href: "/a".into(),
        };
        // Whatever is selected beside it.
        for selected in [true, false] {
            let of_link = ["Open Beside", "Open in the Bar", "Copy Link"];
            assert_eq!(titles(&link, selected), of_link);
        }
    }
}
