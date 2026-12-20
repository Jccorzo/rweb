//! Today's element surface as properties: the three box kinds (`div`, `h_flex`, `v_flex`) and
//! the style methods page code calls, as the runtime's headless tree records them (`p_2`,
//! `bg(#ff0000)`).
//!
//! [`box_props`] carries exactly what the browser computes from the same record today: the
//! same names, the same order rules (a later call wins; `flex` after `flex_col` keeps the
//! column; a malformed color keeps the earlier one), the same color forms. Unknown or
//! malformed calls are left out. A property is set only when it differs from its default, so
//! two records that look the same give the same properties.

use crate::value::{Color, Length, Props};
use crate::vocab::{Align, Cursor, Flow, Justify};

/// What the style calls of one node compute, before it becomes properties.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Computed {
    flow: Option<Flow>,
    /// Pixels: top, right, bottom, left.
    padding: [u8; 4],
    gap: u8,
    grow: bool,
    full_width: bool,
    full_height: bool,
    center_items: bool,
    justify: Option<Justify>,
    text_px: Option<u8>,
    bold: bool,
    border: bool,
    radius: u8,
    pointer: bool,
    background: Option<u32>,
    text_color: Option<u32>,
    border_color: Option<u32>,
}

impl Computed {
    fn flow(&self) -> Flow {
        self.flow.unwrap_or(Flow::Block)
    }

    fn fixed(&mut self, name: &str) {
        match name {
            "p_1" => self.padding = [4; 4],
            "p_2" => self.padding = [8; 4],
            "p_4" => self.padding = [16; 4],
            "px_2" => {
                self.padding[1] = 8;
                self.padding[3] = 8;
            }
            "py_1" => {
                self.padding[0] = 4;
                self.padding[2] = 4;
            }
            "gap_1" => self.gap = 4,
            "gap_2" => self.gap = 8,
            "gap_4" => self.gap = 16,
            "flex" | "flex_row" if self.flow() == Flow::Block => self.flow = Some(Flow::Row),
            "flex_row" => self.flow = Some(Flow::Row),
            "flex_col" => self.flow = Some(Flow::Column),
            "flex_1" => self.grow = true,
            "size_full" => {
                self.full_width = true;
                self.full_height = true;
            }
            "w_full" => self.full_width = true,
            "h_full" => self.full_height = true,
            "items_center" => self.center_items = true,
            "justify_between" => self.justify = Some(Justify::Between),
            "justify_center" => self.justify = Some(Justify::Center),
            "text_sm" => self.text_px = Some(14),
            "text_lg" => self.text_px = Some(18),
            "text_xl" => self.text_px = Some(20),
            "font_bold" => self.bold = true,
            "border_1" => self.border = true,
            "rounded_md" => self.radius = 6,
            "cursor_pointer" => self.pointer = true,
            _ => {}
        }
    }

    fn props(&self) -> Props {
        let mut p = Props::new();
        if self.flow() != Flow::Block {
            p.set_flow(self.flow());
        }
        let px = |v: u8| Length::whole_px(u16::from(v));
        let [top, right, bottom, left] = self.padding;
        if top > 0 {
            p.set_padding_top(px(top));
        }
        if right > 0 {
            p.set_padding_right(px(right));
        }
        if bottom > 0 {
            p.set_padding_bottom(px(bottom));
        }
        if left > 0 {
            p.set_padding_left(px(left));
        }
        if self.gap > 0 {
            p.set_gap(px(self.gap));
        }
        if self.grow {
            p.set_grow(true);
        }
        if self.full_width {
            p.set_full_width(true);
        }
        if self.full_height {
            p.set_full_height(true);
        }
        if self.center_items {
            p.set_align(Align::Center);
        }
        if let Some(j) = self.justify {
            p.set_justify(j);
        }
        if let Some(size) = self.text_px {
            p.set_text_size(px(size));
        }
        if self.bold {
            p.set_bold(true);
        }
        if self.border {
            p.set_border_width(px(1));
        }
        if self.radius > 0 {
            p.set_corner_radius(px(self.radius));
        }
        if self.pointer {
            p.set_cursor(Cursor::Pointer);
        }
        if let Some(c) = self.background {
            p.set_background(Color::from_rgba(c));
        }
        if let Some(c) = self.text_color {
            p.set_text_color(Color::from_rgba(c));
        }
        if let Some(c) = self.border_color {
            p.set_border_color(Color::from_rgba(c));
        }
        p
    }
}

/// The properties of a box of `kind` (`div`, `h_flex` or `v_flex`; anything else is a `div`)
/// with the style calls `styles`, in the order page code made them.
pub fn box_props<S: AsRef<str>>(kind: &str, styles: &[S]) -> Props {
    let mut s = Computed::default();
    match kind {
        "h_flex" => {
            s.flow = Some(Flow::Row);
            s.center_items = true;
        }
        "v_flex" => s.flow = Some(Flow::Column),
        _ => {}
    }
    for call in styles {
        let call = call.as_ref();
        let (name, arg) = match call.split_once('(') {
            Some((name, rest)) => (name, rest.strip_suffix(')')),
            None => (call, None),
        };
        match (name, arg) {
            ("bg", Some(c)) => s.background = color(c).or(s.background),
            ("text_color", Some(c)) => s.text_color = color(c).or(s.text_color),
            ("border_color", Some(c)) => s.border_color = color(c).or(s.border_color),
            (name, None) => s.fixed(name),
            _ => {}
        }
    }
    s.props()
}

/// A color argument as `0xRRGGBBAA`: `#rgb`, `#rrggbb`, `#rrggbbaa`, or a whole number
/// `0xRRGGBB` (as `rgb(0x336699)`'s argument prints). Anything else is `None`.
pub fn color(arg: &str) -> Option<u32> {
    let arg = arg.trim();
    if let Some(hex) = arg.strip_prefix('#') {
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let v = u32::from_str_radix(hex, 16).ok();
        return match hex.len() {
            3 => v.map(|v| {
                let (r, g, b) = ((v >> 8) & 0xf, (v >> 4) & 0xf, v & 0xf);
                (r * 0x11) << 24 | (g * 0x11) << 16 | (b * 0x11) << 8 | 0xff
            }),
            6 => v.map(|v| v << 8 | 0xff),
            8 => v,
            _ => None,
        };
    }
    let n: u32 = arg.parse().ok()?;
    (n <= 0xff_ffff).then_some(n << 8 | 0xff)
}
