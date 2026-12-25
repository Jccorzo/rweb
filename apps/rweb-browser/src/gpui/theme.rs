//! How the browser's own rows look: the two looks and their colours ([`Look`], [`Colors`]), the sizes
//! of what the window is made of, the buttons all of them have ([`chrome_button`], [`sign_button`]),
//! and the signs that are drawn ([`Icon`]).
//!
//! A page is dark on paper whatever the look is, and so are the browser's text fields: their
//! component takes its colours from one theme for the whole program, which the fields of pages use
//! too.

use gpui_kit::prelude::*;
use gpui_kit::{
    BorderStyle, Bounds, ClickEvent, ElementId, Hsla, Path, PathBuilder, Pixels, Point, Rgba, Role,
    SharedString, TestSupportExt as _, Window, canvas, div, outline, point, px, rgba, size,
};

/// How high the bar is while it is above or below the stage, in pixels.
pub(super) const BAR_PX: f32 = 40.0;

/// How wide it is while it is a rail left or right of the stage, in pixels.
pub(super) const RAIL_PX: f32 = 210.0;

/// How high the header of a square is, in pixels.
pub(super) const HEADER_PX: f32 = 34.0;

/// How high the devtools drawer is where there is room for it, in pixels.
pub(super) const DEVTOOLS_PX: f32 = 300.0;

/// How wide the column of a document's text is at most, in pixels.
pub(super) const TEXT_COLUMN_PX: i64 = 820;

/// How large the text of a page is that says nothing of it, in pixels.
pub(super) const PAGE_TEXT_PX: f32 = 14.0;

/// What a page is drawn on, in both looks.
pub(super) const PAPER: u32 = 0xffff_ffff;

/// What a page is written with, in both looks, where it says nothing else.
pub(super) const INK: u32 = 0x0909_0bff;

/// How the browser's own rows look: the bar, the headers of the squares, and what else is not a page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Look {
    /// Light on black.
    #[default]
    Dark,
    /// Black on light.
    Light,
}

impl Look {
    /// The other one.
    pub fn inverted(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::Dark,
        }
    }

    pub(super) fn colors(self) -> Colors {
        match self {
            Self::Dark => Colors {
                stage: rgba(0x0808_0aff),
                dots: rgba(0xffff_ff14),
                chrome: rgba(0x1010_13ff),
                raised: rgba(0x1919_1eff),
                line: rgba(0xffff_ff1f),
                line_strong: rgba(0xffff_ff61),
                text: rgba(0xfafa_faff),
                faint: rgba(0xfafa_faa6),
                secure: rgba(0x7ddc_9aff),
                error: rgba(0xff8f_8fff),
            },
            Self::Light => Colors {
                stage: rgba(0xeaea_efff),
                dots: rgba(0x0909_0b1f),
                chrome: rgba(0xffff_ffff),
                raised: rgba(0xf0f0_f4ff),
                line: rgba(0x0909_0b21),
                line_strong: rgba(0x0909_0b61),
                text: rgba(0x0909_0bff),
                faint: rgba(0x0909_0ba6),
                secure: rgba(0x166b_33ff),
                error: rgba(0xb020_20ff),
            },
        }
    }
}

/// The colours of a look. Everything of the browser's is made of these, and nothing else in the
/// window names a colour for it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Colors {
    /// What the squares lie on.
    pub stage: Rgba,
    /// The dots on that.
    pub dots: Rgba,
    /// The ground of the bar and of the browser's rows.
    pub chrome: Rgba,
    /// What stands out from it: a prompt, a popover, what the pointer is on.
    pub raised: Rgba,
    /// A hairline.
    pub line: Rgba,
    /// The line around what is active, or asks for something.
    pub line_strong: Rgba,
    /// Text.
    pub text: Rgba,
    /// Text that matters less.
    pub faint: Rgba,
    /// The label of a connection that is protected.
    pub secure: Rgba,
    /// What went wrong.
    pub error: Rgba,
}

/// Makes `element` a button of the browser's: it is reached with Tab after everything in the pages, shows
/// when the keyboard brought the focus to it, and leaves the focus where it is when it is pressed,
/// so that what the user was doing in a page goes on.
pub(super) fn of_chrome<E>(element: E, colors: Colors) -> E
where
    E: InteractiveElement + Styled,
{
    element
        .tab_index(1)
        .focus_visible(|s| s.border_color(colors.text))
        .on_any_mouse_down(|_, window, _| window.prevent_default())
        .border_1()
        .cursor_pointer()
}

/// Whether `click` goes on with the one before it, as the second one of a double click does. A button
/// whose first click puts another one in its place has that one do nothing for the second: nobody has
/// read it yet.
pub(super) fn goes_on(click: &ClickEvent) -> bool {
    click.click_count() > 1
}

/// The colours of what the browser itself says in the place of a page: dark on paper in both looks, as
/// a page is.
pub(super) fn on_paper() -> Colors {
    Look::Light.colors()
}

/// The button `id` of the browser's, which is `label` to who cannot see it, with nothing on it yet.
fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    colors: Colors,
) -> impl StatefulInteractiveElement + Styled + ParentElement + IntoElement {
    // Without a role nobody is told of it who cannot see it, whatever its label is.
    let button = div().id(id).test_support().role(Role::Button);
    of_chrome(button.aria_label(label.into()), colors)
        .flex_none()
        .rounded(px(5.))
        .hover(move |s| s.bg(colors.line))
}

/// The button `id` of the browser's that shows `text`, and is `label` to who cannot see it.
pub(super) fn chrome_button(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    label: impl Into<SharedString>,
    colors: Colors,
) -> impl StatefulInteractiveElement + Styled + ParentElement + IntoElement {
    button(id, label, colors)
        .px(px(7.))
        .py(px(1.))
        .child(text.into())
}

/// The button `id` of the browser's that shows one sign, a character or an [`icon`], in the middle of a
/// square, and is `label` to who cannot see it.
pub(super) fn sign_button(
    id: impl Into<ElementId>,
    sign: impl IntoElement,
    label: impl Into<SharedString>,
    colors: Colors,
) -> impl StatefulInteractiveElement + Styled + ParentElement + IntoElement {
    button(id, label, colors)
        .size(px(24.))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(14.))
        .child(sign)
}

/// A sign that few fonts have a character for, so it is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Icon {
    /// Several squares: two by two.
    Spread,
    /// One square alone.
    Alone,
    /// A shield: whether what a square shows is kept from the services. It is no padlock, which
    /// beside an address would say that the connection is protected.
    Shield {
        /// It is: the shield is filled.
        on: bool,
    },
}

impl Icon {
    /// The id of what it is drawn on.
    fn id(self) -> &'static str {
        match self {
            Self::Spread => "icon-spread",
            Self::Alone => "icon-alone",
            Self::Shield { on: true } => "icon-shield-on",
            Self::Shield { on: false } => "icon-shield",
        }
    }
}

/// `icon` in the colour of the text around it.
pub(super) fn icon(icon: Icon) -> impl IntoElement {
    let sign = canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let color = window.text_style().color;
            match icon {
                Icon::Spread => {
                    for (x, y) in [(1., 1.), (8., 1.), (1., 8.), (8., 8.)] {
                        paint_square(bounds, (x, y), 5., color, window);
                    }
                }
                Icon::Alone => paint_square(bounds, (1., 1.), 12., color, window),
                // One that cannot be made is a sign less, and the button is there all the same.
                Icon::Shield { on } => {
                    if let Some(shield) = shield(bounds.origin, on) {
                        window.paint_path(shield, color);
                    }
                }
            }
        },
    );
    let drawn_on = div().id(icon.id()).test_support().size(px(14.));
    drawn_on.child(sign.size_full())
}

/// The outline of a square with sides of `side` pixels, at `at` in `bounds`.
fn paint_square(
    bounds: Bounds<Pixels>,
    at: (f32, f32),
    side: f32,
    color: Hsla,
    window: &mut Window,
) {
    let origin = bounds.origin + point(px(at.0), px(at.1));
    let square = Bounds::new(origin, size(px(side), px(side)));
    let line = outline(square, color, BorderStyle::Solid);
    window.paint_quad(line.corner_radii(px(side / 5.)));
}

/// A shield from `origin` on, `filled` or its outline.
fn shield(origin: Point<Pixels>, filled: bool) -> Option<Path<Pixels>> {
    let mut shield = match filled {
        true => PathBuilder::fill(),
        false => PathBuilder::stroke(px(1.2)),
    };
    let at = |x: f32, y: f32| origin + point(px(x), px(y));
    shield.move_to(at(7., 0.8));
    shield.line_to(at(12.4, 2.8));
    shield.line_to(at(12.4, 6.8));
    shield.curve_to(at(7., 13.4), at(12., 11.2));
    shield.curve_to(at(1.6, 6.8), at(2., 11.2));
    shield.line_to(at(1.6, 2.8));
    shield.close();
    shield.build().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shield_of_what_is_locked_is_filled() {
        // Whether there is anything of it at `at`: in one of the triangles it is made of.
        let covers = |filled, at: (f32, f32)| {
            let shield = shield(Point::default(), filled).expect("a shield");
            let corners = shield.vertices.iter();
            let corners = corners.map(|v| (f32::from(v.xy_position.x), f32::from(v.xy_position.y)));
            let corners: Vec<_> = corners.collect();
            corners.as_chunks::<3>().0.iter().any(|c| {
                let side = |a: (f32, f32), b: (f32, f32)| {
                    (b.0 - a.0) * (at.1 - a.1) - (b.1 - a.1) * (at.0 - a.0)
                };
                let sides = [side(c[0], c[1]), side(c[1], c[2]), side(c[2], c[0])];
                sides.iter().all(|s| *s >= 0.) || sides.iter().all(|s| *s <= 0.)
            })
        };
        for (at, filled, outlined) in [
            ((7., 7.), true, false),
            ((1.6, 5.), true, true),
            ((0.2, 13.), false, false),
        ] {
            assert_eq!(
                (covers(true, at), covers(false, at)),
                (filled, outlined),
                "{at:?}"
            );
        }
    }
}
