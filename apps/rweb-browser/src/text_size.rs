//! How large the texts of a tab are ([`TextSize`]), one of ten fixed steps, and what the user does with that
//! ([`TextStep`]).
//!
//! The size is the tab's ([`crate::tab::BrowserTab::text_size`]), and not that of the page it shows: whatever
//! it goes to, wherever it is put and while it is in the bar it stays, and a tab that was closed has it again
//! when it is reopened ([`crate::closed`]).
//!
//! | A new tab | Its size |
//! |---|---|
//! | for a link of another one, wherever it opens | that one's |
//! | for something else of another one: a passage of it that is looked for or asked about, the same question to another service, what is typed in the address field of a conversation | that one's |
//! | from the composer, empty, or for several services at once | 100 % |
//!
//! Who needs larger text in the one needs it in what they open from there. Which tab a move of the stage opens
//! another one from is said by [`crate::desks::StageMove::opens_from`], and
//! [`crate::tabs::Tabs::apply`] is the one place that makes a tab.
//!
//! Not every page follows it: whether the one of a tab does is
//! [`crate::tab::BrowserTab::follows_text_size`]'s to say. While it does not nothing is offered for it, and the
//! tab keeps its size for the next page. Nothing of it is written to a file.

use std::fmt;

/// The steps, in percent of the size that texts have by themselves.
const PERCENTS: [u16; 10] = [50, 67, 80, 90, 100, 110, 125, 150, 175, 200];

/// Which of them is 100.
const NORMAL: u8 = 4;

/// How large the texts of a tab are: one of the steps, and nothing between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TextSize {
    /// Which one of [`PERCENTS`].
    step: u8,
}

impl TextSize {
    /// The size that texts have by themselves.
    pub const NORMAL: Self = Self { step: NORMAL };

    /// Every one, the smallest first.
    pub fn all() -> impl DoubleEndedIterator<Item = Self> {
        (0..PERCENTS.len() as u8).map(|step| Self { step })
    }

    /// The one that is `percent` of the usual size, if that is one of the steps.
    pub fn of_percent(percent: u16) -> Option<Self> {
        Self::all().find(|size| size.percent() == percent)
    }

    /// The next one; the largest is that itself.
    pub fn larger(self) -> Self {
        Self::all().find(|size| *size > self).unwrap_or(self)
    }

    /// The one before it; the smallest is that itself.
    pub fn smaller(self) -> Self {
        Self::all().rfind(|size| *size < self).unwrap_or(self)
    }

    /// How large it is, in percent.
    pub fn percent(self) -> u16 {
        PERCENTS[usize::from(self.step)]
    }

    /// How many times as large as by itself a length is with it.
    pub fn factor(self) -> f32 {
        f32::from(self.percent()) / 100.0
    }

    /// Whether texts are as large as they are by themselves.
    pub fn is_normal(self) -> bool {
        self == Self::NORMAL
    }

    /// What the button is called that shows it and undoes it: "Text 125%, back to normal".
    pub fn undoing(self) -> String {
        format!("Text {self}, back to normal")
    }
}

impl Default for TextSize {
    fn default() -> Self {
        Self::NORMAL
    }
}

/// "125%".
impl fmt::Display for TextSize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}%", self.percent())
    }
}

/// What was to be the size of a tab's texts is none of the steps, and it stays as it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoSuchSize {
    /// In percent.
    pub percent: u16,
}

impl fmt::Display for NoSuchSize {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "text cannot be {}% as large", self.percent)
    }
}

impl std::error::Error for NoSuchSize {}

/// What the user does with the size of a tab's texts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextStep {
    /// Goes to the next larger one.
    Larger,
    /// Goes to the next smaller one.
    Smaller,
    /// Goes back to the usual one.
    Normal,
}

impl TextStep {
    /// What it makes of `size`. `None` when that would be the same.
    pub fn from(self, size: TextSize) -> Option<TextSize> {
        let to = match self {
            Self::Larger => size.larger(),
            Self::Smaller => size.smaller(),
            Self::Normal => TextSize::NORMAL,
        };
        (to != size).then_some(to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_steps_go_from_half_the_size_to_twice_that_and_no_further() {
        let mut size = TextSize::NORMAL;
        assert_eq!((size.percent(), size.factor()), (100, 1.0));
        assert!(size.is_normal() && size == TextSize::default());
        let mut came = Vec::new();
        for _ in 0..7 {
            size = size.larger();
            came.push(size.percent());
        }
        assert_eq!(came, [110, 125, 150, 175, 200, 200, 200]);
        assert_eq!((size.factor(), size.is_normal()), (2.0, false));
        came.clear();
        for _ in 0..11 {
            size = size.smaller();
            came.push(size.percent());
        }
        assert_eq!(came, [175, 150, 125, 110, 100, 90, 80, 67, 50, 50, 50]);
        assert_eq!(size.factor(), 0.5);
        // As many as there are, one after the other.
        let all: Vec<_> = TextSize::all().collect();
        assert!(all.is_sorted_by(|a, b| a < b && a.percent() < b.percent()));
        assert_eq!(all.len(), 10);
    }

    #[test]
    fn a_step_is_none_where_nothing_would_come_of_it() {
        use TextStep::{Larger, Normal, Smaller};
        let after = |percent: u16| {
            let size = TextSize::of_percent(percent).unwrap();
            [Larger, Smaller, Normal].map(|step| step.from(size).map(TextSize::percent))
        };
        assert_eq!(after(100), [Some(110), Some(90), None]);
        assert_eq!(after(50), [Some(67), None, Some(100)]);
        assert_eq!(after(200), [None, Some(175), Some(100)]);
        assert_eq!(after(67), [Some(80), Some(50), Some(100)]);
    }

    #[test]
    fn a_size_is_a_step_or_none() {
        for percent in 0..=u16::MAX {
            let size = TextSize::of_percent(percent);
            assert_eq!(size.is_some(), PERCENTS.contains(&percent), "{percent}");
            assert!(size.is_none_or(|size| size.percent() == percent));
        }
        let why = NoSuchSize { percent: 120 }.to_string();
        assert_eq!(why, "text cannot be 120% as large");
    }

    #[test]
    fn its_words_say_how_large_it_is() {
        let size = TextSize::of_percent(125).unwrap();
        assert_eq!(size.to_string(), "125%");
        assert_eq!(size.undoing(), "Text 125%, back to normal");
    }
}
