//! How large the texts of a tab are ([`TextSize`]), one of ten fixed steps, and what the user does with that
//! ([`TextStep`]).
//!
//! The size is the tab's ([`crate::tab::BrowserTab::text_size`]), and not that of the page it shows: whatever
//! it goes to, wherever it is put and while it is in the bar it stays, and a tab that was closed has it again
//! when it is reopened ([`crate::closed`]), as each tab does at the next start ([`crate::session`]).
//!
//! | A new tab | Its size |
//! |---|---|
//! | for a link of another one, wherever it opens | that one's |
//! | for something else of another one: a passage of it that is looked for or asked about, the same question to another service, a question or a search that is typed in its address field and opens beside it | that one's |
//! | from the composer, empty, or for several services at once | 100 % |
//!
//! Who needs larger text in the one needs it in what they open from there. An empty tab that is there already is
//! no new one: what the composer opens in it, or an address, has the size the tab has. Which tab a move of the
//! stage opens another one from is said by [`crate::desks::StageMove::opens_from`], and
//! [`crate::tabs::Tabs::apply`] is the one place that makes a tab.
//!
//! Not every page follows it: whether the one of a tab does is
//! [`crate::tab::BrowserTab::follows_text_size`]'s to say. While it does not nothing is offered for it, and the
//! tab keeps its size for the next page.

use std::fmt;

use rweb_flow::units::Lu;

/// The steps, in percent of the size that texts have by themselves.
const PERCENTS: [u16; 10] = [50, 67, 80, 90, 100, 110, 125, 150, 175, 200];

/// No length of a page is longer than this in the window, in pixels, whatever the page says: with one that is
/// much longer, the heights of the lines of a text are more than the numbers hold that count them.
const LONGEST: f32 = 1e7;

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

    /// How long in the window a length of a page is that is `px` pixels long by itself.
    pub fn length(self, px: f32) -> f32 {
        (px * self.factor()).min(LONGEST)
    }

    /// How thick in the window a line is that is `px` pixels thick by itself: one that is there is never
    /// thinner than a pixel, or than it is by itself where that is less.
    pub fn line(self, px: f32) -> f32 {
        self.length(px).max(px.min(1.0))
    }

    /// How long in the window is what is `page` long in the page's own lengths, which are those it has with
    /// texts as large as by themselves.
    pub fn in_window(self, page: Lu) -> Lu {
        share(page, self.percent(), 100)
    }

    /// How long in the page's own lengths is what is `window` long in the window.
    pub fn in_page(self, window: Lu) -> Lu {
        share(window, 100, self.percent())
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

/// So many parts of `length` as it has `of`. To the nearest unit, so that there and back again it is the same
/// after the first time.
fn share(length: Lu, parts: u16, of: u16) -> Lu {
    let (parts, of) = (i128::from(parts), i128::from(of));
    let twice = 2 * i128::from(length.0) * parts + of;
    Lu(twice.div_euclid(2 * of) as i64)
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
    fn a_length_of_a_page_is_as_much_larger_and_a_line_never_gone() {
        let at = |percent| TextSize::of_percent(percent).unwrap();
        assert_eq!((at(200).length(7.0), at(50).length(7.0)), (14.0, 3.5));
        assert_eq!(TextSize::NORMAL.length(7.3), 7.3);
        assert_eq!(
            [50, 100, 200].map(|percent| at(percent).length(f32::MAX)),
            [LONGEST; 3]
        );
        let lines = |percent| [0.0, 0.5, 1.0, 3.0].map(|px| at(percent).line(px));
        assert_eq!(lines(50), [0.0, 0.5, 1.0, 1.5]);
        assert_eq!(lines(200), [0.0, 1.0, 2.0, 6.0]);
        for size in TextSize::all() {
            for n in (-70..70).chain([12_345, -98_765, 1 << 40]) {
                let page = Lu(n);
                let window = size.in_window(page);
                // As near as whole units are, whatever side of zero it is.
                let exact = n as f64 * f64::from(size.percent()) / 100.0;
                assert!((window.0 as f64 - exact).abs() <= 0.5, "{size}: {n}");
                // What is worked out anew with each frame is the same in all of them.
                let again = size.in_window(size.in_page(window));
                assert_eq!(again, window, "{size}: {n}");
            }
        }
        assert_eq!(at(200).in_window(Lu::whole_px(3)), Lu::whole_px(6));
        assert_eq!(at(200).in_page(Lu::whole_px(3)), Lu::px(1.5));
    }

    #[test]
    fn its_words_say_how_large_it_is() {
        let size = TextSize::of_percent(125).unwrap();
        assert_eq!(size.to_string(), "125%");
        assert_eq!(size.undoing(), "Text 125%, back to normal");
    }
}
