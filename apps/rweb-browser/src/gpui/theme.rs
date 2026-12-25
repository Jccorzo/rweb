//! How the browser's own rows look: the two looks and their colours ([`Look`], [`Colors`]), the sizes
//! of what the window is made of, and the button all of them have ([`chrome_button`]).
//!
//! A page is dark on paper whatever the look is, and so are the browser's text fields: their
//! component takes its colours from one theme for the whole program, which the fields of pages use
//! too.

use gpui_kit::prelude::*;
use gpui_kit::{ElementId, Rgba, SharedString, TestSupportExt as _, div, px, rgba};

/// How high the bar is while it is above or below the stage, in pixels.
pub(super) const BAR_PX: f32 = 40.0;

/// How high the find row is, in pixels.
pub(super) const FIND_PX: f32 = 36.0;

/// How high the devtools drawer is where there is room for it, in pixels.
pub(super) const DEVTOOLS_PX: f32 = 300.0;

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

/// The button `id` of the browser's that shows `text`, and is `label` to who cannot see it.
pub(super) fn chrome_button(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    label: impl Into<SharedString>,
    colors: Colors,
) -> impl StatefulInteractiveElement + Styled + ParentElement + IntoElement {
    let button = div().id(id).test_support().aria_label(label.into());
    of_chrome(button, colors)
        .flex_none()
        .px(px(7.))
        .py(px(1.))
        .rounded(px(4.))
        .hover(move |s| s.bg(colors.line))
        .child(text.into())
}
