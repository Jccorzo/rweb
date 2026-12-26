//! The short ways through the window with the keyboard: from one part of it to the next ([`Part`]), and
//! from one to another of those that are one stop of Tab together ([`Step`]).

/// A part of the window that the keyboard can be in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The page of the active square.
    Page,
    /// What the page asks for, with the answers.
    Prompt,
    /// The header of the active square, with the address, and what else is above its page.
    Header,
    /// The row of find, above the stage.
    Find,
    /// The bar, with the tabs.
    Bar,
    /// What is below a conversation: the field for the next question, and what goes with that.
    Question,
}

impl Part {
    /// All of them in the order a key goes through them: from the page up to the bar, and from there to
    /// what is below the page and to the page again.
    pub const ALL: [Self; 6] = [
        Self::Page,
        Self::Prompt,
        Self::Header,
        Self::Find,
        Self::Bar,
        Self::Question,
    ];

    /// The part after this one, or the one before it unless it goes `forward`, of those that are there.
    /// This one comes last.
    pub fn next(self, forward: bool, is_there: impl Fn(Self) -> bool) -> Option<Self> {
        let (at, all) = (self as usize, Self::ALL.len());
        let mut others = (1..=all).map(|n| match forward {
            true => Self::ALL[(at + n) % all],
            false => Self::ALL[(at + all - n) % all],
        });
        others.find(|part| is_there(*part))
    }
}

/// How a key goes on in a group of which Tab stops at one only: the desks, or the tabs in the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// To the one before.
    Back,
    /// To the next one.
    Forward,
    /// To the first one.
    First,
    /// To the last one.
    Last,
}

impl Step {
    /// What `key` does. The bar is a row or a column, and both pairs of arrows go along either.
    pub fn of_key(key: &str) -> Option<Self> {
        Some(match key {
            "left" | "up" => Self::Back,
            "right" | "down" => Self::Forward,
            "home" => Self::First,
            "end" => Self::Last,
            _ => return None,
        })
    }

    /// Where it goes from the one at `at` of `count`: round at both ends.
    pub fn from(self, at: usize, count: usize) -> usize {
        match self {
            Self::Back => (at + count - 1) % count,
            Self::Forward => (at + 1) % count,
            Self::First => 0,
            Self::Last => count - 1,
        }
    }
}

/// Which one of the `left` that are left has the keyboard once the one at `at` is gone that had it: the
/// one after it, or the last.
pub fn after_one_went(at: usize, left: usize) -> usize {
    at.min(left.saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_goes_through_the_parts_that_are_there_and_round() {
        let round = |there: &[Part], forward| {
            let mut at = Part::Page;
            let mut went = Vec::new();
            for _ in there {
                at = at.next(forward, |part| there.contains(&part)).unwrap();
                went.push(at);
            }
            went
        };
        use Part::*;
        let all = [Prompt, Header, Find, Bar, Question, Page];
        assert_eq!(round(&Part::ALL, true), all);
        let all = [Question, Bar, Find, Header, Prompt, Page];
        assert_eq!(round(&Part::ALL, false), all);
        assert_eq!(round(&[Page, Header, Bar], true), [Header, Bar, Page]);
        assert_eq!(round(&[Page, Header, Bar], false), [Bar, Header, Page]);
        // From one that is not there any more, to the only one, and to none.
        assert_eq!(Prompt.next(true, |part| part != Prompt), Some(Header));
        assert_eq!(Prompt.next(false, |part| part != Prompt), Some(Page));
        assert_eq!(Page.next(true, |part| part == Bar), Some(Bar));
        assert_eq!(Bar.next(true, |part| part == Bar), Some(Bar));
        assert_eq!(Bar.next(true, |_| false), None);
    }

    #[test]
    fn each_part_is_where_its_number_says() {
        for (n, part) in Part::ALL.into_iter().enumerate() {
            assert_eq!(part as usize, n);
        }
    }

    #[test]
    fn a_key_goes_to_the_next_of_a_group_and_round() {
        let to = |key, at| Step::of_key(key).unwrap().from(at, 3);
        for (back, forward) in [("left", "right"), ("up", "down")] {
            assert_eq!([0, 1, 2].map(|at| to(forward, at)), [1, 2, 0]);
            assert_eq!([0, 1, 2].map(|at| to(back, at)), [2, 0, 1]);
        }
        assert_eq!([0, 1, 2].map(|at| to("home", at)), [0; 3]);
        assert_eq!([0, 1, 2].map(|at| to("end", at)), [2; 3]);
        for key in ["left", "right", "home", "end"] {
            assert_eq!(Step::of_key(key).unwrap().from(0, 1), 0, "{key}");
        }
        assert_eq!(Step::of_key("tab"), None);
    }

    #[test]
    fn the_one_after_it_has_the_keyboard_once_one_went() {
        assert_eq!([0, 1, 2].map(|at| after_one_went(at, 2)), [0, 1, 1]);
        assert_eq!(after_one_went(0, 1), 0);
    }
}
