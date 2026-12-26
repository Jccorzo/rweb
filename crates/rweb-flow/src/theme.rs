//! The theme: fonts, sizes, spacing and colours, as data. The layout reads nothing else.

use crate::units::Lu;

/// A colour, `0xRRGGBBAA`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Color(pub u32);

impl Color {
    /// From red, green, blue and alpha bytes.
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
        Color((r as u32) << 24 | (g as u32) << 16 | (b as u32) << 8 | a as u32)
    }

    /// The four bytes: red, green, blue, alpha.
    pub const fn bytes(self) -> [u8; 4] {
        self.0.to_be_bytes()
    }
}

/// A font as the theme names it; a [`Shaper`](crate::shaper::Shaper) resolves it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FontSpec {
    /// The family name.
    pub family: String,
    /// The weight, 100 to 900 (400 regular, 700 bold).
    pub weight: u16,
    /// Italic.
    pub italic: bool,
}

impl FontSpec {
    /// A regular font of `family`.
    pub fn new(family: impl Into<String>) -> Self {
        Self {
            family: family.into(),
            weight: 400,
            italic: false,
        }
    }

    /// This family at `weight` and `italic`.
    #[must_use]
    pub fn styled(&self, weight: u16, italic: bool) -> Self {
        Self {
            family: self.family.clone(),
            weight,
            italic,
        }
    }
}

/// How code blocks treat lines longer than the column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CodeWrap {
    /// Lines wrap at the column (at break opportunities, else anywhere).
    Soft,
    /// Lines run past the column and are clipped at the block's edge.
    None,
}

/// The colours.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Colors {
    /// The page background.
    pub background: Color,
    /// Body text.
    pub text: Color,
    /// Secondary text (list markers, captions, image descriptions).
    pub muted: Color,
    /// Links.
    pub link: Color,
    /// Behind the text of the link the keyboard is at.
    pub link_ground: Color,
    /// The ring around that ground.
    pub link_ring: Color,
    /// Inline code text.
    pub code: Color,
    /// Code block and inline code backgrounds.
    pub code_background: Color,
    /// The bar beside quotations.
    pub quote_bar: Color,
    /// Horizontal rules and table borders.
    pub rule: Color,
    /// The table header background.
    pub table_header: Color,
    /// Image placeholders.
    pub image_placeholder: Color,
    /// The selection.
    pub selection: Color,
    /// Find matches.
    pub find_match: Color,
    /// The current find match.
    pub find_current: Color,
    /// The scrollbar thumb.
    pub scrollbar: Color,
}

/// Everything the layout reads. [`Theme::default`] is a light theme with system fonts.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Theme {
    /// Body text font (its bold and italic come from the same family).
    pub body_font: FontSpec,
    /// Code font.
    pub mono_font: FontSpec,
    /// Body text size.
    pub body_size: Lu,
    /// Code size (code blocks and inline code).
    pub code_size: Lu,
    /// Heading sizes, level 1 to 6.
    pub heading_sizes: [Lu; 6],
    /// Line height as a percentage of the font size.
    pub line_height_percent: u16,
    /// Space below each block.
    pub block_spacing: Lu,
    /// Extra space above headings.
    pub heading_spacing: Lu,
    /// Horizontal space around the content.
    pub page_padding: Lu,
    /// The widest the text column gets (centered when the viewport is wider); `None` for none.
    pub max_content_width: Option<Lu>,
    /// Indent per list level.
    pub list_indent: Lu,
    /// Space between a list marker and the text it is beside.
    pub marker_gap: Lu,
    /// Indent per quotation level.
    pub quote_indent: Lu,
    /// Width of the quotation bar.
    pub quote_bar_width: Lu,
    /// Padding inside code blocks.
    pub code_padding: Lu,
    /// Padding inside table cells.
    pub cell_padding: Lu,
    /// Width of rules and table borders.
    pub rule_width: Lu,
    /// Width of the line under a link, and of the one through struck text.
    pub underline_width: Lu,
    /// How far below the baseline the line under a link begins.
    pub underline_offset: Lu,
    /// Width of the ring around the link the keyboard is at.
    pub link_ring_width: Lu,
    /// How code blocks wrap.
    pub code_wrap: CodeWrap,
    /// The distance between tab stops (a tab advances to the next one).
    pub tab_width: Lu,
    /// Height of an image whose size is not known yet.
    pub image_placeholder_height: Lu,
    /// The average character width as a percentage of the font size, for estimating the height
    /// of blocks that are not laid out.
    pub estimate_char_width_percent: u16,
    /// The colours.
    pub colors: Colors,
}

impl Default for Theme {
    fn default() -> Self {
        let px = Lu::whole_px;
        Self {
            body_font: FontSpec::new(".SystemUIFont"),
            mono_font: FontSpec::new("Menlo"),
            body_size: px(16),
            code_size: px(14),
            heading_sizes: [px(32), px(26), px(22), px(19), px(17), px(16)],
            line_height_percent: 150,
            block_spacing: px(14),
            heading_spacing: px(10),
            page_padding: px(24),
            max_content_width: Some(px(760)),
            list_indent: px(26),
            marker_gap: px(6),
            quote_indent: px(18),
            quote_bar_width: px(3),
            code_padding: px(12),
            cell_padding: px(8),
            rule_width: px(1),
            underline_width: px(1),
            underline_offset: px(2),
            link_ring_width: px(2),
            code_wrap: CodeWrap::Soft,
            tab_width: px(32),
            image_placeholder_height: px(180),
            estimate_char_width_percent: 50,
            colors: Colors {
                background: Color(0xFFFF_FFFF),
                text: Color(0x1F23_28FF),
                muted: Color(0x6E76_81FF),
                link: Color(0x0969_DAFF),
                link_ground: Color(0xDBE9_FFFF),
                link_ring: Color(0x2F6F_EBFF),
                code: Color(0x2F36_3DFF),
                code_background: Color(0xF2F4_F7FF),
                quote_bar: Color(0xD0D7_DEFF),
                rule: Color(0xD0D7_DEFF),
                table_header: Color(0xF6F8_FAFF),
                image_placeholder: Color(0xEAEE_F2FF),
                selection: Color(0xB4D5_FEFF),
                find_match: Color(0xFFF1_76FF),
                find_current: Color(0xFF96_32FF),
                scrollbar: Color(0x0000_0040),
            },
        }
    }
}

impl Theme {
    /// The line height of text at `size`.
    pub fn line_height(&self, size: Lu) -> Lu {
        size.scale(i64::from(self.line_height_percent), 100)
    }

    /// This theme at another size: every length times `num / den`, the width of the column with the rest,
    /// so 5 / 4 is the same page a quarter larger. A line that is there never gets thinner than a pixel, or
    /// than it was if that was less: one that vanished would take what it says with it. One that is a whole
    /// number of pixels thick stays that, or some of the lines of a table would be drawn thicker than others,
    /// as they fall between the pixels of the display.
    #[must_use]
    pub fn scaled(&self, num: i64, den: i64) -> Theme {
        let by = |length: Lu| length.scale(num, den);
        let line = |width: Lu| {
            let thick = match width.is_whole_px() {
                true => by(width).round_px(),
                false => by(width),
            };
            thick.max(width.min(Lu::whole_px(1)))
        };
        // Every field by its name: who adds a length to the theme has to say here what becomes of it.
        let Theme {
            body_font,
            mono_font,
            body_size,
            code_size,
            heading_sizes,
            line_height_percent,
            block_spacing,
            heading_spacing,
            page_padding,
            max_content_width,
            list_indent,
            marker_gap,
            quote_indent,
            quote_bar_width,
            code_padding,
            cell_padding,
            rule_width,
            underline_width,
            underline_offset,
            link_ring_width,
            code_wrap,
            tab_width,
            image_placeholder_height,
            estimate_char_width_percent,
            colors,
        } = self;
        Theme {
            body_font: body_font.clone(),
            mono_font: mono_font.clone(),
            body_size: by(*body_size),
            code_size: by(*code_size),
            heading_sizes: heading_sizes.map(by),
            line_height_percent: *line_height_percent,
            block_spacing: by(*block_spacing),
            heading_spacing: by(*heading_spacing),
            page_padding: by(*page_padding),
            max_content_width: max_content_width.map(by),
            list_indent: by(*list_indent),
            marker_gap: by(*marker_gap),
            quote_indent: by(*quote_indent),
            quote_bar_width: line(*quote_bar_width),
            code_padding: by(*code_padding),
            cell_padding: by(*cell_padding),
            rule_width: line(*rule_width),
            underline_width: line(*underline_width),
            underline_offset: by(*underline_offset),
            link_ring_width: line(*link_ring_width),
            code_wrap: *code_wrap,
            tab_width: by(*tab_width),
            image_placeholder_height: by(*image_placeholder_height),
            estimate_char_width_percent: *estimate_char_width_percent,
            colors: colors.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The numbers of a theme's lengths in the order of its fields, and all else it says. Each length says
    /// of itself that it is one, so one that is added to the theme is among them.
    fn lengths(theme: &Theme) -> (Vec<i64>, String) {
        let said = format!("{theme:?}");
        let mut rest = String::new();
        let mut lengths = Vec::new();
        let mut parts = said.split("lu(");
        let mut part = parts.next().unwrap_or_default();
        for next in parts {
            let start = part.trim_end_matches(|c: char| c.is_ascii_digit()).len();
            lengths.push(part[start..].parse().expect("a length is a number"));
            rest.push_str(&part[..start]);
            part = next.split_once(')').expect("with its pixels after it").1;
        }
        (lengths, rest + part)
    }

    #[test]
    fn every_length_of_a_theme_is_at_the_other_size() {
        // No other length of it is as long as a line is thick.
        let theme = Theme {
            underline_offset: Lu::whole_px(5),
            ..Theme::default()
        };
        let (at_100, rest) = lengths(&theme);
        // They are read: the first and the last that is written there, and the column that may be none.
        let column = theme.max_content_width.expect("a column");
        for length in [theme.body_size, theme.image_placeholder_height, column] {
            assert!(at_100.contains(&length.0), "{theme:#?}");
        }
        for (num, den) in [(2, 1), (5, 4), (67, 100), (1, 2), (1, 1)] {
            let (there, other) = lengths(&theme.scaled(num, den));
            // Its lines are a whole number of pixels thick, and one at the least.
            let lines = [
                theme.rule_width,
                theme.underline_width,
                theme.quote_bar_width,
                theme.link_ring_width,
            ];
            let thick = at_100.iter().filter(|at| lines.contains(&Lu(**at)));
            assert_eq!(thick.count(), lines.len());
            let expected = at_100.iter().map(|at| {
                let is = Lu(at * num / den);
                match lines.contains(&Lu(*at)) {
                    true => is.round_px().max(Lu::whole_px(1)).0,
                    false => is.0,
                }
            });
            assert_eq!(there, expected.collect::<Vec<i64>>(), "times {num} / {den}");
            // Nothing else is another one: what is a share of a length follows it by itself.
            assert_eq!(other, rest);
        }
    }

    #[test]
    fn a_line_that_is_there_stays_and_none_appears() {
        let theme = Theme {
            rule_width: Lu::ZERO,
            underline_width: Lu::px(0.5),
            ..Theme::default()
        };
        let small = theme.scaled(1, 4);
        let of = |theme: &Theme| {
            [
                theme.rule_width,
                theme.underline_width,
                theme.quote_bar_width,
                theme.link_ring_width,
            ]
        };
        let one = Lu::whole_px(1);
        assert_eq!(of(&small), [Lu::ZERO, Lu::px(0.5), one, one]);
        let large = [Lu::ZERO, one, Lu::whole_px(6), Lu::whole_px(4)];
        assert_eq!(of(&theme.scaled(2, 1)), large);
        // As many whole pixels as are nearest, of a line that was so many.
        let thick = |percent| of(&Theme::default().scaled(percent, 100)).map(Lu::floor_px);
        assert_eq!(thick(125), [1, 1, 4, 3]);
        assert_eq!(thick(150), [2, 2, 5, 3]);
        assert_eq!(theme.scaled(3, 1).underline_width, Lu::px(1.5));
    }
}
