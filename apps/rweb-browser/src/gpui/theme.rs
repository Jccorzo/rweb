//! How the browser's own rows look: the two looks and their colours ([`Look`], [`Colors`]), the sizes
//! of what the window is made of, the buttons all of them have ([`chrome_button`], [`sign_button`]),
//! and the signs that are drawn ([`Icon`]).
//!
//! A page is dark on paper whatever the look is, and so are the browser's text fields: their
//! component takes its colours from one theme for the whole program, which the fields of pages use
//! too.

use std::rc::Rc;

use gpui_kit::prelude::*;
use gpui_kit::{
    AccessibleAction, App, BorderStyle, Bounds, ClickEvent, Corners, Element, ElementId, Entity,
    Focusable, Hsla, MouseDownEvent, Pixels, Rgba, Role, ScrollHandle, SharedString,
    TestSupportExt as _, Window, canvas, div, fill, linear_color_stop, linear_gradient, outline,
    point, px, rgba, size,
};
use rweb_flow::units::Lu;

use crate::bsp::TILE_BORDER_PX;
use crate::header::{BUTTON_PX, INSET_PX};
use crate::text_size::TextSize;

/// How high the bar is while it is above or below the stage, in pixels.
pub(super) const BAR_PX: f32 = 40.0;

/// How wide the fade is at an end of a row that hides something, in pixels.
const FADE_PX: f32 = 24.0;

/// How high the find row is, in pixels.
pub(super) const FIND_PX: f32 = 36.0;

/// How wide the bar is while it is a rail left or right of the stage, in pixels.
pub(super) const RAIL_PX: f32 = crate::desks::RAIL_PX;

/// How high the header of a square is, in pixels.
pub(super) const HEADER_PX: f32 = 34.0;

/// How high a square is at least for what its page asks to be answered there, in pixels: below its header
/// an answer shows whole.
pub(super) const ASKING_PX: f32 = HEADER_PX + 2.0 * TILE_BORDER_PX + 26.0;

/// How high the devtools drawer is where there is room for it, in pixels.
pub(super) const DEVTOOLS_PX: f32 = 300.0;

/// How wide the column of a document's text is at most, in pixels.
const TEXT_COLUMN_PX: i64 = 820;

/// What a document is laid out by whose texts are `size` large: all of it is, its column too.
pub(super) fn of_document(size: TextSize) -> rweb_flow::Theme {
    let theme = rweb_flow::Theme {
        max_content_width: Some(Lu::whole_px(TEXT_COLUMN_PX)),
        ..Default::default()
    };
    theme.scaled(size.percent().into(), 100)
}

/// How large the texts are of a document that is laid out by `theme`, one of [`of_document`].
pub(super) fn size_of(theme: &rweb_flow::Theme) -> TextSize {
    let is_it = |size: &TextSize| of_document(*size).body_size == theme.body_size;
    TextSize::all().find(is_it).unwrap_or_default()
}

/// How far what is in one of the browser's rows is from its sides, how large its text is, and how high a button
/// with a word on it, in pixels.
pub(super) const ROW_INSET_PX: f32 = INSET_PX;
pub(super) const ROW_TEXT_PX: f32 = 12.0;
pub(super) const WORD_BUTTON_PX: f32 = 24.0;

/// How large the text of a page is that says nothing of it, in pixels.
pub(super) const PAGE_TEXT_PX: f32 = 14.0;

/// How round the corners of a button are, in pixels.
const BUTTON_RADIUS_PX: f32 = 5.0;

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
                header: rgba(0x1010_13ff),
                line: rgba(0xffff_ff1f),
                line_strong: rgba(0xffff_ff61),
                active: rgba(0xffff_ff99),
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
                header: rgba(0xf0f0_f4ff),
                line: rgba(0x0909_0b21),
                line_strong: rgba(0x0909_0b80),
                active: rgba(0x0909_0b8c),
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
    /// The ground of the header of a square.
    pub header: Rgba,
    /// What stands out from it: a prompt, a popover, what the pointer is on.
    pub raised: Rgba,
    /// A hairline.
    pub line: Rgba,
    /// The line around what can be pressed or asks for something, and below a header.
    pub line_strong: Rgba,
    /// The frame of the active square. That of any other is a hairline, and that of the one whose tab the
    /// pointer or the keyboard is on has the colour of the text.
    pub active: Rgba,
    /// Text.
    pub text: Rgba,
    /// Text that matters less.
    pub faint: Rgba,
    /// The label of a connection that is protected.
    pub secure: Rgba,
    /// What went wrong.
    pub error: Rgba,
}

/// Has the text fields and checkboxes of the component library, which are on paper in both looks, have edges
/// that can be seen there: the library's own are close to the colour of paper.
pub(super) fn fields(cx: &mut App) {
    gpui_kit::component::Theme::update(cx, |theme| {
        theme.input = rgba(FIELD).into();
        theme.ring = rgba(FIELD_WITH_FOCUS).into();
    });
}

/// The edge of a text field and of a checkbox, and of one with the focus.
const FIELD: u32 = 0x8080_80ff;
const FIELD_WITH_FOCUS: u32 = 0x7373_73ff;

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

/// Has `line` be what it `says` in words to who cannot see it. Without a role nobody is told of it, and a label
/// is called what its value is.
pub(super) fn told<E: StatefulInteractiveElement>(line: E, says: impl Into<SharedString>) -> E {
    let says = says.into();
    line.role(Role::Label)
        .aria_label(says.clone())
        .aria_value(says)
}

/// Has `button` do what it `does` for assistive technology too, wherever it is. GPUI presses it for that with
/// the pointer, in the middle of it: where that is scrolled or cut out of sight, something else is there.
pub(super) fn does<E, F>(button: E, does: F) -> E
where
    E: StatefulInteractiveElement,
    F: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    let does = Rc::new(does);
    let told = does.clone();
    button
        .on_click(move |click, window, cx| does(click, window, cx))
        .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
            // As with a key: where the pointer is does not matter, and it is no double click.
            told(&ClickEvent::default(), window, cx);
        })
}

/// Whether `click` was made with a key, and so by who had the focus on the button. What assistive technology
/// does ([`does`]) comes as one of a key too, but from no place: the focus can be anywhere then.
pub(super) fn is_by_key(click: &ClickEvent) -> bool {
    matches!(click, ClickEvent::Keyboard(key) if key.bounds != Bounds::default())
}

/// Whether `click` goes on with the one before it, as the second one of a double click does. A button
/// whose first click puts another one in its place has that one do nothing for the second: nobody has
/// read it yet.
pub(super) fn goes_on(click: &ClickEvent) -> bool {
    click.click_count() > 1
}

/// For an element that has `field` and nothing else in it: a press beside the text of the field is one in it
/// too. The field alone gives the keyboard to a frame of its own then, which takes no text.
pub(super) fn has_the_keyboard_go_to<F: Focusable>(
    field: &Entity<F>,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + use<F> {
    let field = field.clone();
    move |_, window, cx| {
        let field = field.focus_handle(cx);
        if !field.is_focused(window) {
            window.focus(&field, cx);
        }
    }
}

/// What lies over the ends of a row that is scrolled with `scroll` and hides something there: it fades into its
/// `ground`. The room `around` what is in the row is nothing hidden.
pub(super) fn fades(scroll: ScrollHandle, ground: Rgba, around: Pixels) -> impl IntoElement {
    let paint = move |row: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
        let (offset, most) = (scroll.offset().x, scroll.max_offset().x);
        let clear = Rgba { a: 0., ..ground };
        let width = px(FADE_PX).min(row.size.width);
        let mut fade = |from: Pixels, angle: f32| {
            let at = Bounds::new(point(from, row.top()), size(width, row.size.height));
            let [whole, clear] =
                [(ground, 0.), (clear, 1.)].map(|(color, at)| linear_color_stop(color, at));
            window.paint_quad(fill(at, linear_gradient(angle, whole, clear)));
        };
        if -offset > around {
            fade(row.left(), 90.);
        }
        if most + offset > around {
            fade(row.right() - width, 270.);
        }
    };
    let fades = canvas(|_, _, _| (), paint);
    fades.absolute().top_0().left_0().size_full()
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
) -> impl StatefulInteractiveElement + Styled + ParentElement + Element {
    // Without a role nobody is told of it who cannot see it, whatever its label is.
    let button = div().id(id).test_support().role(Role::Button);
    of_chrome(button.aria_label(label.into()), colors)
        .flex_none()
        .rounded(px(BUTTON_RADIUS_PX))
}

/// The button `id` of the browser's that shows `text`, and is `label` to who cannot see it.
pub(super) fn chrome_button(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    label: impl Into<SharedString>,
    colors: Colors,
) -> impl StatefulInteractiveElement + Styled + ParentElement + Element {
    button_at(id, text, label, colors, TextSize::NORMAL)
}

/// The same where the texts around it are of `size`: in the place of a page.
pub(super) fn button_at(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    label: impl Into<SharedString>,
    colors: Colors,
    size: TextSize,
) -> impl StatefulInteractiveElement + Styled + ParentElement + Element {
    button(id, label, colors)
        .hover(move |s| s.bg(colors.line))
        .rounded(px(size.length(BUTTON_RADIUS_PX)))
        .px(px(size.length(7.)))
        .py(px(size.length(1.)))
        .child(text.into())
}

/// The button `id` of the browser's that answers something, or does something about what the row it is in says:
/// with an outline, so that it is told from that.
pub(super) fn word_button(
    id: impl Into<ElementId>,
    text: &'static str,
    colors: Colors,
) -> impl StatefulInteractiveElement + Styled + ParentElement + IntoElement {
    button(id, text, colors)
        .hover(move |s| s.bg(colors.line))
        .h(px(WORD_BUTTON_PX))
        .px(px(8.))
        .flex()
        .items_center()
        .text_size(px(ROW_TEXT_PX))
        .border_color(colors.line_strong)
        .child(text)
}

/// The button `id` of the browser's that shows one sign, a character or an [`icon`], in the middle of a
/// square, and is `label` to who cannot see it.
pub(super) fn sign_button(
    id: impl Into<ElementId>,
    sign: impl IntoElement,
    label: impl Into<SharedString>,
    colors: Colors,
) -> impl StatefulInteractiveElement + Styled + ParentElement + Element {
    plain_sign(id, sign, label, colors).hover(move |s| s.bg(colors.line))
}

/// The same that looks as before with the pointer on it: whoever has it says what else it does then.
pub(super) fn plain_sign(
    id: impl Into<ElementId>,
    sign: impl IntoElement,
    label: impl Into<SharedString>,
    colors: Colors,
) -> impl StatefulInteractiveElement + Styled + ParentElement + Element {
    button(id, label, colors)
        .size(px(BUTTON_PX))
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
                Icon::Shield { on } => paint_shield(bounds, on, color, window),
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

/// A box that is round below. It is no path: the first one of a window has its graphics made ready for
/// paths, which the first page would wait for.
fn paint_shield(bounds: Bounds<Pixels>, filled: bool, color: Hsla, window: &mut Window) {
    let at = bounds.origin + point(px(1.5), px(1.));
    let at = Bounds::new(at, size(px(11.), px(12.)));
    let corners = Corners {
        top_left: px(2.),
        top_right: px(2.),
        bottom_right: px(5.5),
        bottom_left: px(5.5),
    };
    let shield = match filled {
        true => fill(at, color),
        false => outline(at, color, BorderStyle::Solid),
    };
    window.paint_quad(shield.corner_radii(corners));
}

#[cfg(test)]
mod tests {
    use gpui_kit::KeyboardClickEvent;

    use super::*;

    #[test]
    fn assistive_technology_does_not_press_with_the_focus() {
        let bounds = Bounds::new(point(px(8.), px(8.)), size(px(24.), px(24.)));
        let of_key = KeyboardClickEvent {
            bounds,
            ..Default::default()
        };
        assert!(is_by_key(&ClickEvent::Keyboard(of_key)));
        assert!(!is_by_key(&ClickEvent::default()));
        assert!(
            ClickEvent::default().is_keyboard(),
            "it comes as one of a key"
        );
        assert!(!is_by_key(&ClickEvent::Mouse(Default::default())));
    }

    /// `color` as it is seen on `ground`.
    fn over(color: Rgba, ground: Rgba) -> Rgba {
        let mix = |c: f32, g: f32| c * color.a + g * (1. - color.a);
        Rgba {
            r: mix(color.r, ground.r),
            g: mix(color.g, ground.g),
            b: mix(color.b, ground.b),
            a: 1.,
        }
    }

    /// How far two colours are apart to the eye, as the guidelines for the web's contents have it: 3 is the
    /// least for what has to be made out, 4.5 for text.
    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let light = |c: Rgba| {
            let part = |c: f32| match c {
                c if c <= 0.04045 => c / 12.92,
                c => ((c + 0.055) / 1.055).powf(2.4),
            };
            0.2126 * part(c.r) + 0.7152 * part(c.g) + 0.0722 * part(c.b) + 0.05
        };
        let (a, b) = (light(a), light(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn what_says_how_something_stands_can_be_made_out() {
        for look in [Look::Dark, Look::Light] {
            let c = look.colors();
            let lines = [
                ("the active frame on the stage", c.active, c.stage),
                ("the active frame beside its header", c.active, c.header),
                ("a pill in the bar", c.line_strong, c.chrome),
                ("the line below a header", c.line_strong, c.header),
                ("a button in a row", c.line_strong, c.raised),
                ("an empty desk", c.line_strong, c.chrome),
                ("a sign on a pill", c.faint, c.chrome),
                ("what went wrong", c.error, c.raised),
            ];
            for (what, line, ground) in lines {
                let is = contrast(over(line, ground), ground);
                assert!(is >= 3., "{what}, {look:?}: {is}");
            }
            for (what, text, ground) in [
                ("a title in the bar", c.faint, c.chrome),
                ("a header", c.faint, c.header),
                ("a row", c.text, c.raised),
                ("https", c.secure, c.header),
                ("not loaded", c.error, c.header),
            ] {
                let is = contrast(over(text, ground), ground);
                assert!(is >= 4.5, "{what}, {look:?}: {is}");
            }
            // The three frames are told from each other.
            let of = |line| over(line, c.stage);
            assert!(contrast(of(c.active), of(c.line)) >= 2.);
            assert!(contrast(of(c.text), of(c.active)) >= 2.);
        }
        for edge in [FIELD, FIELD_WITH_FOCUS] {
            assert!(contrast(rgba(edge), rgba(PAPER)) >= 3.);
        }
    }
}
