//! An interactive page's [`PageFrame`] as GPUI elements: a walk of its tree, each node drawn
//! as [`crate::page::draw`] says.
//!
//! Every style comes from [`crate::page::BoxStyle`], whose set has no positioning: a page's
//! elements are laid out in the page area's flow and clipped to it, so nothing a page draws
//! can reach the browser's chrome above it (the URL bar, the permission prompt, the pills).
//!
//! The controls are the browser's own components. A text input is a GPUI text field
//! (`PageInputs`: one field state per node, kept across frames): what the user types,
//! the caret, the selection and an input method's uncommitted text are the field's, and each
//! committed change goes to the page as [`Action::Edit`]; the field takes what the page wrote
//! only while the frame's controls say it does not have the focus (`PageInputs::sync`). A
//! checkbox, switch or radio group shows its state from the frame's controls
//! ([`PageFrame::shown`]) and sends [`Action::Activate`] or [`Action::Choose`]; a select is the
//! list of its options.
//!
//! What can be clicked can be reached with Tab, in tree order, and pressed with Enter or
//! Space; disabled controls are skipped.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::Disableable as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{
    IndentInline, Input, InputState, OutdentInline, Textarea, TextareaState,
};
use gpui_kit::component::radio::Radio;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, ElementId, Entity, FontWeight, Role, SharedString, StyleRefinement,
    Subscription, TestSupportExt as _, Window, div, px, rgba,
};
use rweb_view::{Action, ControlValue, Node, NodeId, Tree};

use crate::page::{BoxStyle, Draw, Flow, Justify, PageFrame, draw, text_under};

use super::BrowserWindow;

/// Brings field `$state` in line with what the page gives it. Setting a value emits no change,
/// so nothing goes back to the page. A macro: the two field states share no trait that names
/// these.
macro_rules! sync_state {
    ($state:expr, $given:expr, $window:expr, $cx:expr) => {
        $state.update($cx, |s, cx| {
            if s.presentation().placeholder() != &$given.placeholder {
                s.set_placeholder($given.placeholder.clone(), $window, cx);
            }
            s.set_disabled($given.disabled, cx);
            s.set_readonly($given.read_only, cx);
            if !$given.focused && s.value().as_ref() != $given.value.as_str() {
                s.set_value($given.value.clone(), $window, cx);
            }
        })
    };
}

/// The text field of one text input node.
enum Field {
    /// A single-line input.
    Line(Entity<InputState>),
    /// A multi-line input.
    Lines(Entity<TextareaState>),
}

/// A text input's field, and the node it is of now: what the user does in it goes to that node.
struct Held {
    field: Field,
    node: Rc<Cell<NodeId>>,
    _events: Subscription,
}

/// The text fields of the page shown, by node, kept across frames so a field keeps its caret,
/// selection and focus while the page changes around it.
#[derive(Default)]
pub(super) struct PageInputs {
    fields: HashMap<NodeId, Held>,
}

/// What the page says of one text input, as [`sync_state`] gives it to its field.
struct Given {
    value: String,
    placeholder: SharedString,
    disabled: bool,
    read_only: bool,
    /// The user's: the field keeps what it holds.
    focused: bool,
    /// The most characters it takes.
    max_length: Option<usize>,
}

impl PageInputs {
    /// Forgets every field: another page shows.
    pub(super) fn clear(&mut self) {
        self.fields.clear();
    }

    /// The page was started again, and `moved` says where each of its controls is now (its node
    /// before, and its node): the fields go along, with the caret, the focus and an input
    /// method's uncommitted text. Those of the other inputs go.
    pub(super) fn follow(&mut self, moved: &[(NodeId, NodeId)]) {
        let mut before = std::mem::take(&mut self.fields);
        for (was, now) in moved {
            if let Some(held) = before.remove(was) {
                held.node.set(*now);
                self.fields.insert(*now, held);
            }
        }
    }

    /// Makes a field for each text input of `frame` (of browser tab `tab`) that has none, and
    /// forgets those of nodes gone. A field takes the value the frame shows only while it does
    /// not have the focus. Which input has it is the frame's controls' to say, as it is for
    /// the page's writes ([`rweb_view::control::decide`]), so the two cannot disagree.
    pub(super) fn sync(
        &mut self,
        frame: &PageFrame,
        tab: u64,
        window: &mut Window,
        cx: &mut Context<BrowserWindow>,
    ) {
        let tree = frame.tree();
        self.fields.retain(|id, held| {
            tree.get(*id).and_then(text_field) == Some(matches!(held.field, Field::Lines(_)))
        });
        for (id, n, _) in tree.walk() {
            let Draw::Input {
                multi_line,
                placeholder,
                disabled,
                read_only,
                ..
            } = draw(n)
            else {
                continue;
            };
            let given = Given {
                value: match frame.shown(id) {
                    Some(ControlValue::Text(t)) => t,
                    _ => String::new(),
                },
                placeholder: SharedString::from(placeholder.unwrap_or("").to_owned()),
                disabled,
                read_only: read_only || !frame.is_interactive(),
                focused: frame.controls().focus().node() == Some(id),
                max_length: n.props().max_length().and_then(|m| usize::try_from(m).ok()),
            };
            let held = self.fields.entry(id).or_insert_with(|| {
                let node = Rc::new(Cell::new(id));
                let of = node.clone();
                let (field, events) = if multi_line {
                    let state = cx.new(|cx| TextareaState::new(window, cx));
                    let sub = cx.subscribe_in(&state, window, move |this, s, ev, window, cx| {
                        let text = s.read(cx).value().to_string();
                        this.page_input(tab, of.get(), false, ev, text, window, cx);
                    });
                    (Field::Lines(state), sub)
                } else {
                    let state = cx.new(|cx| InputState::new(window, cx));
                    let sub = cx.subscribe_in(&state, window, move |this, s, ev, window, cx| {
                        let text = s.read(cx).value().to_string();
                        this.page_input(tab, of.get(), true, ev, text, window, cx);
                    });
                    (Field::Line(state), sub)
                };
                Held {
                    field,
                    node,
                    _events: events,
                }
            });
            match &held.field {
                Field::Line(s) => {
                    s.update(cx, |s, cx| {
                        // The field itself takes no character past the bound: the caret and
                        // the undo history stay as they were.
                        let max = given.max_length.unwrap_or(usize::MAX);
                        s.set_validator(move |t, _| t.chars().count() <= max, cx);
                    });
                    sync_state!(s, given, window, cx);
                }
                Field::Lines(s) => sync_state!(s, given, window, cx),
            }
        }
    }

    /// Puts what the page holds for node `id` back in its field, with the caret where the
    /// refused edit began: an edit the page refused (a value past its bounds) does not stay
    /// on screen.
    pub(super) fn revert(
        &self,
        id: NodeId,
        value: &str,
        window: &mut Window,
        cx: &mut Context<BrowserWindow>,
    ) {
        macro_rules! revert {
            ($state:expr) => {
                $state.update(cx, |s, cx| {
                    let caret = common_prefix(s.value().as_ref(), value);
                    s.set_value(value.to_owned(), window, cx);
                    s.set_selected_range(caret..caret, cx);
                })
            };
        }
        match self.fields.get(&id).map(|held| &held.field) {
            Some(Field::Line(s)) => revert!(s),
            Some(Field::Lines(s)) => revert!(s),
            None => {}
        }
    }
}

/// How many bytes `a` and `b` start with alike, ending between characters.
fn common_prefix(a: &str, b: &str) -> usize {
    a.char_indices()
        .zip(b.chars())
        .find(|((_, x), y)| x != y)
        .map_or(a.len().min(b.len()), |((i, _), _)| i)
}

/// Whether node `n` is a text input, and whether it holds several lines.
fn text_field(n: &Node) -> Option<bool> {
    match draw(n) {
        Draw::Input { multi_line, .. } => Some(multi_line),
        _ => None,
    }
}

/// The GPUI element for `frame` of browser tab `tab`, its text inputs drawn with `inputs`'
/// fields; what the user does goes to [`BrowserWindow::click_page`] or
/// [`BrowserWindow::act_page`] with its node.
pub(super) fn element(
    frame: &PageFrame,
    inputs: &PageInputs,
    tab: u64,
    cx: &Context<BrowserWindow>,
) -> AnyElement {
    let tree = frame.tree();
    let mut out = Vec::new();
    let page = Page {
        frame,
        inputs,
        tab,
        cx,
    };
    if let Some(root) = tree.root() {
        page.node(tree, root, &mut out);
    }
    match out.len() {
        1 => out.pop().unwrap_or_else(|| div().into_any_element()),
        _ => div().children(out).into_any_element(),
    }
}

struct Page<'a> {
    frame: &'a PageFrame,
    inputs: &'a PageInputs,
    tab: u64,
    cx: &'a Context<'a, BrowserWindow>,
}

impl Page<'_> {
    /// Draws node `id` into `out`. Recurses once per level of the tree, which the tree's
    /// limits keep within [`rweb_view::Limits::max_depth`].
    fn node(&self, tree: &Tree, id: NodeId, out: &mut Vec<AnyElement>) {
        let Some(n) = tree.get(id) else { return };
        let tab = self.tab;
        let cx = self.cx;
        let children = |out: &mut Vec<AnyElement>| {
            for &c in n.children() {
                self.node(tree, c, out);
            }
        };
        match draw(n) {
            Draw::Text(t) => out.push(
                div()
                    .child(SharedString::from(t.to_owned()))
                    .into_any_element(),
            ),
            Draw::Children => children(out),
            Draw::Box(style) => {
                let mut kids = Vec::with_capacity(n.children().len());
                children(&mut kids);
                out.push(page_box(n, id, &style, kids, tab, cx));
            }
            Draw::Button {
                style,
                disabled,
                pending,
            } => {
                let mut kids = Vec::with_capacity(n.children().len());
                children(&mut kids);
                let inert = disabled || pending;
                let mut d = styled(div(), &style)
                    .id(element_id(n, id))
                    .test_support()
                    .role(Role::Button)
                    // Still focusable while busy, so the focus is there when it is done.
                    .tab_index(0)
                    .tab_stop(!inert)
                    .focus_visible(focus_ring)
                    .px(px(10.))
                    .py(px(4.))
                    .border(px(1.))
                    .rounded(px(4.))
                    .border_color(rgba(0x8a8a_8aff))
                    .children(kids);
                if style.background.is_none() {
                    d = d.bg(rgba(0xf0f0_f0ff));
                }
                if let Some(label) = n.props().label() {
                    d = d.aria_label(SharedString::from(label.to_owned()));
                }
                if inert {
                    d = d.opacity(0.55);
                } else {
                    d = d
                        .cursor_pointer()
                        .hover(|s| s.bg(rgba(0xe2e2_e2ff)))
                        .active(|s| s.bg(rgba(0xd0d0_d0ff)))
                        .on_click(cx.listener(move |this, _, _, cx| this.click_page(tab, id, cx)));
                }
                if pending {
                    // Busy: shown so, and it takes no click.
                    d = d.child(div().pl(px(6.)).child("…"));
                }
                out.push(d.into_any_element());
            }
            Draw::Input {
                style, required, ..
            } => {
                // What assistive technology calls it: the mark beside it says the same.
                let name = n.props().label().map(|label| {
                    SharedString::from(if required {
                        format!("{label}, required")
                    } else {
                        label.to_owned()
                    })
                });
                let field: AnyElement = match self.inputs.fields.get(&id).map(|held| &held.field) {
                    Some(Field::Line(s)) => match name {
                        Some(name) => Input::new(s).aria_label(name).into_any_element(),
                        None => Input::new(s).into_any_element(),
                    },
                    Some(Field::Lines(s)) => {
                        let t = Textarea::new(s).h(px(72.));
                        let t = match name {
                            Some(name) => t.aria_label(name),
                            None => t,
                        };
                        // Tab leaves the field, as it leaves any control: the text field's
                        // own answer is to type one.
                        div()
                            .capture_action(|_: &IndentInline, window, cx| {
                                cx.stop_propagation();
                                window.focus_next(cx);
                            })
                            .capture_action(|_: &OutdentInline, window, cx| {
                                cx.stop_propagation();
                                window.focus_prev(cx);
                            })
                            .child(t)
                            .into_any_element()
                    }
                    // Not made yet (the frame before the fields are synced): its text.
                    None => div()
                        .child(SharedString::from(n.text().unwrap_or("").to_owned()))
                        .into_any_element(),
                };
                let mut d = styled(div(), &style)
                    .id(element_id(n, id))
                    .test_support()
                    .flex()
                    .flex_row()
                    .gap(px(4.))
                    .child(div().flex_1().min_w_0().child(field));
                if required {
                    d = d.child(div().text_color(rgba(crate::page::ALERT_TEXT)).child("*"));
                }
                out.push(d.into_any_element());
            }
            Draw::Check {
                style,
                switch,
                disabled,
            } => {
                let mut kids = Vec::with_capacity(n.children().len());
                children(&mut kids);
                let checked = matches!(self.frame.shown(id), Some(ControlValue::Checked(true)));
                let mark = ElementId::NamedInteger("rweb-check".into(), u64::from(id.get()));
                let name = SharedString::from(match n.props().label() {
                    Some(label) => label.to_owned(),
                    None => text_under(tree, id),
                });
                // The mark takes the focus and the keys; a click on it is not also one on the
                // row around it.
                let flip = cx.listener(move |this, _: &bool, _, cx| {
                    cx.stop_propagation();
                    this.click_page(tab, id, cx);
                });
                let mark: AnyElement = if switch {
                    Switch::new(mark)
                        .checked(checked)
                        .disabled(disabled)
                        .accessibility_label(name)
                        .on_click(flip)
                        .into_any_element()
                } else {
                    Checkbox::new(mark)
                        .checked(checked)
                        .disabled(disabled)
                        .accessibility_label(name)
                        .on_click(flip)
                        .into_any_element()
                };
                let mut d = styled(div(), &style)
                    .id(element_id(n, id))
                    .test_support()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(mark)
                    .children(kids);
                if !disabled {
                    d = d
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| this.click_page(tab, id, cx)));
                }
                out.push(d.into_any_element());
            }
            Draw::List {
                style,
                select,
                disabled,
            } => {
                let chosen = match self.frame.shown(id) {
                    Some(ControlValue::Chosen(c)) => c,
                    _ => None,
                };
                let mut rows = Vec::with_capacity(n.children().len());
                for &c in n.children() {
                    let Some(o) = tree.get(c) else { continue };
                    let Draw::Option {
                        label,
                        value,
                        disabled: off,
                    } = draw(o)
                    else {
                        continue;
                    };
                    let on = chosen.as_deref() == Some(value);
                    let off = off || disabled;
                    let label = SharedString::from(label.to_owned());
                    let mut row = div()
                        .id(ElementId::NamedInteger(
                            "rweb-option".into(),
                            u64::from(c.get()),
                        ))
                        .test_support()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .px(px(6.))
                        .py(px(2.));
                    let choose =
                        move |this: &mut BrowserWindow,
                              value: &str,
                              cx: &mut Context<BrowserWindow>| {
                            let action = Action::Choose {
                                node: id,
                                value: value.to_owned(),
                            };
                            this.act_page(tab, action, cx);
                        };
                    row = if select {
                        let row = row
                            .role(Role::ListBoxOption)
                            .aria_label(label.clone())
                            .aria_selected(on)
                            .child(label);
                        let row = if on { row.bg(rgba(0xd6e4_ffff)) } else { row };
                        if off {
                            row
                        } else {
                            row.tab_index(0).focus_visible(focus_ring)
                        }
                    } else {
                        let mark = ElementId::NamedInteger("rweb-radio".into(), u64::from(c.get()));
                        let mut mark = Radio::new(mark)
                            .checked(on)
                            .disabled(off)
                            .accessibility_label(label.clone());
                        if !off {
                            let value = value.to_owned();
                            mark = mark.on_click(cx.listener(move |this, _: &bool, _, cx| {
                                cx.stop_propagation();
                                choose(this, &value, cx);
                            }));
                        }
                        row.child(mark).child(label)
                    };
                    if off {
                        row = row.opacity(0.55);
                    } else {
                        let value = value.to_owned();
                        row = row
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| choose(this, &value, cx)));
                    }
                    rows.push(row.into_any_element());
                }
                let mut d = styled(div(), &style)
                    .id(element_id(n, id))
                    .test_support()
                    .role(if select {
                        Role::ListBox
                    } else {
                        Role::RadioGroup
                    })
                    .flex()
                    .flex_col();
                if select {
                    d = d
                        .border(px(1.))
                        .rounded(px(4.))
                        .border_color(rgba(0x8a8a_8aff));
                }
                if let Some(label) = n.props().label() {
                    d = d.aria_label(SharedString::from(label.to_owned()));
                }
                out.push(d.children(rows).into_any_element());
            }
            // Drawn by their list; an option elsewhere cannot be in a tree.
            Draw::Option { label, .. } => out.push(
                div()
                    .child(SharedString::from(label.to_owned()))
                    .into_any_element(),
            ),
        }
    }
}

/// How an element the keyboard moved the focus to is drawn.
fn focus_ring(s: StyleRefinement) -> StyleRefinement {
    s.bg(rgba(0xdbe9_ffff))
}

/// The GPUI id of node `id`'s element: its author's id, or its node.
fn element_id(n: &Node, id: NodeId) -> ElementId {
    match n.props().key() {
        Some(key) => ElementId::Name(SharedString::from(key.to_owned())),
        None => ElementId::Integer(u64::from(id.get())),
    }
}

/// `d` with box style `s`.
fn styled(mut d: gpui_kit::Div, s: &BoxStyle) -> gpui_kit::Div {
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
    d
}

fn page_box(
    n: &Node,
    id: NodeId,
    s: &BoxStyle,
    children: Vec<AnyElement>,
    tab: u64,
    cx: &Context<BrowserWindow>,
) -> AnyElement {
    let d = styled(div(), s);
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
        d = d
            .tab_index(0)
            .focus_visible(focus_ring)
            .on_click(cx.listener(move |this, _, _, cx| this.click_page(tab, id, cx)));
    }
    d.into_any_element()
}
