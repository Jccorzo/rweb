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

impl Colors {
    /// The colour of a find match: the current one's, or any other's.
    pub(crate) fn found(&self, current: bool) -> Color {
        if current {
            self.find_current
        } else {
            self.find_match
        }
    }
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
            quote_indent: px(18),
            quote_bar_width: px(3),
            code_padding: px(12),
            cell_padding: px(8),
            rule_width: px(1),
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
}
