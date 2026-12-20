//! An interactive page's [`PageFrame`] as GPUI elements: a walk of its tree, each node drawn
//! as [`crate::page::draw`] says.
//!
//! Every style comes from [`crate::page::BoxStyle`], whose set has no positioning: a page's
//! elements are laid out in the page area's flow and clipped to it, so nothing a page draws
//! can reach the browser's chrome above it (the URL bar, the permission prompt, the pills).

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, ElementId, FontWeight, SharedString, TestSupportExt as _, div, px, rgba,
};
use rweb_view::{Node, NodeId, Tree};

use crate::page::{BoxStyle, Draw, Flow, Justify, PageFrame, draw};

use super::BrowserWindow;

/// The GPUI element for `frame` of browser tab `tab`; a click on a box with a handler goes to
/// [`BrowserWindow::click_page`] with its node.
pub(super) fn element(frame: &PageFrame, tab: u64, cx: &Context<BrowserWindow>) -> AnyElement {
    let tree = frame.tree();
    let mut out = Vec::new();
    if let Some(root) = tree.root() {
        node(tree, root, tab, cx, &mut out);
    }
    match out.len() {
        1 => out.pop().unwrap_or_else(|| div().into_any_element()),
        _ => div().children(out).into_any_element(),
    }
}

/// Draws node `id` into `out`. Recurses once per level of the tree, which the tree's limits
/// keep within [`rweb_view::Limits::max_depth`].
fn node(tree: &Tree, id: NodeId, tab: u64, cx: &Context<BrowserWindow>, out: &mut Vec<AnyElement>) {
    let Some(n) = tree.get(id) else { return };
    match draw(n) {
        Draw::Text(t) => out.push(
            div()
                .child(SharedString::from(t.to_owned()))
                .into_any_element(),
        ),
        Draw::Children => {
            for &c in n.children() {
                node(tree, c, tab, cx, out);
            }
        }
        Draw::Box(style) => {
            let mut children = Vec::with_capacity(n.children().len());
            for &c in n.children() {
                node(tree, c, tab, cx, &mut children);
            }
            out.push(page_box(n, id, &style, children, tab, cx));
        }
    }
}

fn page_box(
    n: &Node,
    id: NodeId,
    s: &BoxStyle,
    children: Vec<AnyElement>,
    tab: u64,
    cx: &Context<BrowserWindow>,
) -> AnyElement {
    let mut d = div();
    match s.flow {
        Flow::Block => {}
        Flow::Row => d = d.flex().flex_row(),
        Flow::Column => d = d.flex().flex_col(),
    }
    let [t, r, b, l] = s.padding;
    d = d.pt(px(t)).pr(px(r)).pb(px(b)).pl(px(l));
    if s.gap > 0.0 {
        d = d.gap(px(s.gap));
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
        d = d.text_size(px(size));
    }
    if s.bold {
        d = d.font_weight(FontWeight::BOLD);
    }
    if s.border_width > 0.0 {
        d = d.border(px(s.border_width));
    }
    if s.radius > 0.0 {
        d = d.rounded(px(s.radius));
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
    let p = n.props();
    let clickable = p.clickable() == Some(true);
    let label = p.label();
    // A box with an id is findable by it; a box without one gets its node as its GPUI id only
    // when it needs one (for a label or a click).
    let element_id = match p.key() {
        Some(key) => ElementId::Name(SharedString::from(key.to_owned())),
        None if clickable || label.is_some() => ElementId::Integer(u64::from(id.get())),
        None => return d.children(children).into_any_element(),
    };
    let mut d = d.id(element_id).test_support().children(children);
    if let Some(label) = label {
        d = d.aria_label(SharedString::from(label.to_owned()));
    }
    if clickable {
        d = d.on_click(cx.listener(move |this, _, _, cx| this.click_page(tab, id, cx)));
    }
    d.into_any_element()
}
