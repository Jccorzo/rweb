//! The short way through the window with the keyboard: from one part of it to the next ([`Part`]).

/// A part of the window that the keyboard can be in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The page of the active square.
    Page,
    /// The row of find, above that page.
    Find,
    /// What the page asks for, with the answers.
    Prompt,
    /// The header of the active square, with the address, and what else is above its page.
    Header,
    /// The bar, with the tabs.
    Bar,
}

impl Part {
    /// All of them in the order a key goes through them: from the page up to the bar, and from there to
    /// the page again.
    pub const ALL: [Self; 5] = [
        Self::Page,
        Self::Find,
        Self::Prompt,
        Self::Header,
        Self::Bar,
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
        assert_eq!(round(&Part::ALL, true), [Find, Prompt, Header, Bar, Page]);
        assert_eq!(round(&Part::ALL, false), [Bar, Header, Prompt, Find, Page]);
        assert_eq!(round(&[Page, Header, Bar], true), [Header, Bar, Page]);
        assert_eq!(round(&[Page, Header, Bar], false), [Bar, Header, Page]);
        // From one that is not there any more, to the only one, and to none.
        assert_eq!(Prompt.next(true, |part| part != Prompt), Some(Header));
        assert_eq!(Prompt.next(false, |part| part != Prompt), Some(Find));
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
}
