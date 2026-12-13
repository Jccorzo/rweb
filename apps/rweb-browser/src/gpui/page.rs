//! An interactive page's [`PageNode`]s as GPUI elements.
//!
//! Every style comes from [`crate::page::BoxStyle`], whose set has no positioning: a page's
//! elements are laid out in the page area's flow and clipped to it, so nothing a page draws
//! can reach the browser's chrome above it (the URL bar, the permission prompt, the pills).

use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, FontWeight, SharedString, TestSupportExt as _, div, px, rgba};

use crate::page::{Flow, Justify, PageBox, PageNode};

use super::BrowserWindow;

/// The GPUI element for `node` of browser tab `tab`; a click on a box with a handler goes to
/// [`BrowserWindow::click_page`].
pub(super) fn element(node: &PageNode, tab: u64, cx: &Context<BrowserWindow>) -> AnyElement {
    match node {
        PageNode::Text(t) => div()
            .child(SharedString::from(t.clone()))
            .into_any_element(),
        PageNode::Error(m) => div()
            .text_color(rgba(0xb0_20_20_ff))
            .child(SharedString::from(m.clone()))
            .into_any_element(),
        PageNode::Box(b) => page_box(b, tab, cx),
    }
}

fn page_box(b: &PageBox, tab: u64, cx: &Context<BrowserWindow>) -> AnyElement {
    let s = &b.style;
    let mut d = div();
    match s.flow {
        Flow::Block => {}
        Flow::Row => d = d.flex().flex_row(),
        Flow::Column => d = d.flex().flex_col(),
    }
    let [t, r, bm, l] = s.padding;
    d = d
        .pt(px(f32::from(t)))
        .pr(px(f32::from(r)))
        .pb(px(f32::from(bm)))
        .pl(px(f32::from(l)));
    if s.gap > 0 {
        d = d.gap(px(f32::from(s.gap)));
    }
    if s.grow {
        d = d.flex_1();
    }
    if s.full_width {
        d = d.w_full();
    }
    if s.full_height {
        d = d.h_full();
    }
    if s.center_items {
        d = d.items_center();
    }
    match s.justify {
        Some(Justify::Between) => d = d.justify_between(),
        Some(Justify::Center) => d = d.justify_center(),
        None => {}
    }
    if let Some(size) = s.text_px {
        d = d.text_size(px(f32::from(size)));
    }
    if s.bold {
        d = d.font_weight(FontWeight::BOLD);
    }
    if s.border {
        d = d.border_1();
    }
    if s.radius > 0 {
        d = d.rounded(px(f32::from(s.radius)));
    }
    if s.pointer {
        d = d.cursor_pointer();
    }
    if let Some(c) = s.background {
        d = d.bg(rgba(c));
    }
    if let Some(c) = s.text_color {
        d = d.text_color(rgba(c));
    }
    if let Some(c) = s.border_color {
        d = d.border_color(rgba(c));
    }
    let children: Vec<AnyElement> = b.children.iter().map(|c| element(c, tab, cx)).collect();
    let Some(id) = &b.id else {
        return d.children(children).into_any_element();
    };
    let mut d = d
        .id(SharedString::from(id.clone()))
        .test_support()
        .children(children);
    if let Some(label) = &b.label {
        d = d.aria_label(SharedString::from(label.clone()));
    }
    if b.clickable {
        let id = id.clone();
        d = d.on_click(cx.listener(move |this, _, _, cx| this.click_page(tab, &id, cx)));
    }
    d.into_any_element()
}
