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
//! A paragraph or heading is one text of the document engine ([`TextView`]): its runs wrap as
//! one flow. A link in it, or a box that is one, is the browser's: a click or Enter follows it
//! as a document's link is followed (`BrowserWindow::follow_link`), the pointer resting on it
//! fetches it ahead, and the page is sent nothing. An image has its box from its first frame,
//! and shows in it its pixels or, when it cannot, the text that stands for it.
//!
//! What can be clicked can be reached with Tab, in tree order, and pressed with Enter or
//! Space; disabled controls are skipped.
//!
//! What a page declares for a node's states ([`StateLooks`]) is given to the toolkit, which knows
//! what is under the pointer, pressed and focused: the page is told of none of it. It lies over
//! what the browser itself shows, and the ring around what has the focus stays. What a closed
//! disclosure hides ([`PageFrame::hides`]) is not drawn, so it takes no room, no key and no focus.

use std::cell::{Cell, RefCell};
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
    AnyElement, BoxShadow, Context, ElementId, Entity, FocusHandle, FontWeight, MouseButton,
    ObjectFit, Role, SharedString, StyleRefinement, Subscription, TestSupportExt as _, WeakEntity,
    Window, canvas, div, img, px, rgba,
};
use rweb_flow::flat::style as text_style;
use rweb_flow::gpui::{TextView, TextViews};
use rweb_view::behaviour::{Shortcut, StateStyle};
use rweb_view::{Action, ControlValue, Element, Node, NodeId, Tree};

use super::images::{Look, PageImages};
use crate::page::{BoxStyle, Draw, Flow, Justify, PageFrame, StateLooks, draw, runs, text_under};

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
    /// For each control whose focus is on a part of it (a checkbox's mark, a select's row) and
    /// whose page says how it looks then: what is around that part, and whether the focus is in
    /// it and shows.
    around: HashMap<NodeId, (FocusHandle, bool)>,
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
        *self = Self::default();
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
        self.sync_around(tree, window, cx);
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

    fn sync_around(&mut self, tree: &Tree, window: &Window, cx: &mut Context<BrowserWindow>) {
        let mut before = std::mem::take(&mut self.around);
        for (id, n, _) in tree.walk() {
            let has_parts = matches!(
                draw(n),
                Draw::Check { .. } | Draw::List { select: true, .. }
            );
            if !has_parts || StateLooks::of(n).focus.is_empty() {
                continue;
            }
            let handle = match before.remove(&id) {
                Some((handle, _)) => handle,
                None => cx.focus_handle(),
            };
            let shows = window.last_input_was_keyboard() && handle.contains_focused(window, cx);
            self.around.insert(id, (handle, shows));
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

/// Which links are in view: what may be fetched ahead at idle. For an interactive page, those
/// the last frame drew in view, in its order, each once; a link counts when any of it is inside
/// what clips the page. `None` while a document shows: its view knows its own. Cheap to clone:
/// every clone is the same one.
#[derive(Clone)]
pub(super) struct LinksInView(Rc<RefCell<Option<Vec<String>>>>);

impl Default for LinksInView {
    fn default() -> Self {
        Self(Rc::new(RefCell::new(Some(Vec::new()))))
    }
}

impl LinksInView {
    /// None: what shows has no links, or a frame is about to note its own.
    pub(super) fn none(&self) {
        *self.0.borrow_mut() = Some(Vec::new());
    }

    /// The document view's.
    pub(super) fn document(&self) {
        *self.0.borrow_mut() = None;
    }

    /// The first `max`; `None` when the document view is to be asked.
    pub(super) fn first(&self, max: usize) -> Option<Vec<String>> {
        let links = self.0.borrow();
        Some(links.as_ref()?.iter().take(max).cloned().collect())
    }

    /// An element, as large as the one it is put in, that notes link `href` when it is in view.
    fn note(&self, href: &str) -> impl IntoElement + use<> {
        let (links, href) = (self.0.clone(), href.to_owned());
        canvas(
            move |bounds, window, _| {
                let seen = bounds.intersect(&window.content_mask().bounds);
                if seen.is_empty() {
                    return;
                }
                if let Some(links) = links.borrow_mut().as_mut()
                    && !links.contains(&href)
                {
                    links.push(href);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

/// The sources of the images in `tree`, in its order.
pub(super) fn image_sources(tree: &Tree) -> Vec<&str> {
    tree.walk()
        .filter_map(|(_, n, _)| match draw(n) {
            Draw::Image { src, .. } => Some(src),
            _ => None,
        })
        .collect()
}

/// What the window keeps for a page across its frames, which each frame draws with.
#[derive(Clone, Copy)]
pub(super) struct Drawn<'a> {
    /// Its text inputs' fields.
    pub(super) inputs: &'a PageInputs,
    /// Its images.
    pub(super) images: &'a PageImages,
    /// What lays out its texts.
    pub(super) texts: &'a TextViews,
    /// Its links in view, which the frame notes.
    pub(super) links: &'a LinksInView,
}

/// The GPUI element for `frame` of browser tab `tab`, drawn with `drawn`; what the user does
/// with a control or a clickable box goes to [`BrowserWindow::click_page`] or
/// [`BrowserWindow::act_page`] with its node, and a link is followed by the window.
pub(super) fn element(
    frame: &PageFrame,
    drawn: Drawn<'_>,
    tab: u64,
    cx: &Context<BrowserWindow>,
) -> AnyElement {
    let tree = frame.tree();
    let mut out = Vec::new();
    drawn.links.none();
    let page = Page {
        frame,
        drawn,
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
    drawn: Drawn<'a>,
    tab: u64,
    cx: &'a Context<'a, BrowserWindow>,
}

impl Page<'_> {
    /// Draws node `id` into `out`. Recurses once per level of the tree, which the tree's
    /// limits keep within [`rweb_view::Limits::max_depth`].
    fn node(&self, tree: &Tree, id: NodeId, out: &mut Vec<AnyElement>) {
        let Some(n) = tree.get(id) else { return };
        if self.frame.hides(id) {
            return;
        }
        let looks = StateLooks::of(n);
        let tab = self.tab;
        let cx = self.cx;
        let children = |out: &mut Vec<AnyElement>| {
            for &c in n.children() {
                self.node(tree, c, out);
            }
        };
        match draw(n) {
            Draw::Runs(style, heading) => {
                let d = self.text(tree, n, id, &style, heading);
                out.push(in_states(d, &looks, Own::default()).into_any_element());
            }
            Draw::Link { style, href } => {
                let mut kids = Vec::with_capacity(n.children().len());
                children(&mut kids);
                let name = match n.props().label() {
                    Some(label) => label.to_owned(),
                    None => text_under(tree, id),
                };
                let d = styled(div(), &style)
                    .relative()
                    .id(element_id(n, id))
                    .test_support()
                    .tab_index(0)
                    .children(kids);
                let own = Own {
                    focus: true,
                    ..Own::default()
                };
                let d = in_states(keyed(d, n), &looks, own);
                out.push(self.link(href, name).on(d).into_any_element());
            }
            Draw::Image {
                style,
                src,
                size: (width, height),
                alt,
            } => {
                let name = n.props().label().unwrap_or(alt);
                let mut d = styled(div(), &style)
                    .id(element_id(n, id))
                    .test_support()
                    .flex_none()
                    .w(px(width as f32))
                    .max_w_full()
                    .h(px(height as f32))
                    .overflow_hidden();
                if !name.is_empty() {
                    d = d
                        .role(Role::Image)
                        .aria_label(SharedString::from(name.to_owned()));
                }
                let d = in_states(d, &looks, Own::default());
                out.push(match self.drawn.images.look(src) {
                    Look::Coming => d.into_any_element(),
                    Look::Pixels(image) => d
                        .child(
                            img(image)
                                .object_fit(ObjectFit::Contain)
                                .size_full()
                                .id("rweb-pixels")
                                .test_support(),
                        )
                        .into_any_element(),
                    Look::Alt => d
                        .child(
                            div()
                                .id("rweb-alt")
                                .test_support()
                                .child(SharedString::from(alt.to_owned())),
                        )
                        .into_any_element(),
                });
            }
            Draw::Text(t) => out.push(
                div()
                    .child(SharedString::from(t.to_owned()))
                    .into_any_element(),
            ),
            Draw::Children => children(out),
            Draw::Box(style) => {
                let mut kids = Vec::with_capacity(n.children().len());
                children(&mut kids);
                out.push(page_box(n, id, &style, &looks, kids, tab, cx));
            }
            Draw::Button {
                style,
                disabled,
                pending,
            } => {
                let mut kids = Vec::with_capacity(n.children().len());
                children(&mut kids);
                let mut d = self.button(n, id, &style, disabled || pending, kids);
                if pending {
                    // Busy: shown so, and it takes no click.
                    d = d.child(div().pl(px(6.)).child("…"));
                }
                out.push(d.into_any_element());
            }
            Draw::Disclosure { style, disabled } => {
                let mut kids = Vec::with_capacity(n.children().len());
                children(&mut kids);
                let open = self.frame.shown(id) == Some(ControlValue::Checked(true));
                let d = self.button(n, id, &style, disabled, kids);
                out.push(d.aria_expanded(open).into_any_element());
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
                let held = self.drawn.inputs.fields.get(&id);
                let field: AnyElement = match held.map(|held| &held.field) {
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
                // The focus is the field's in it, and a text input always shows it.
                let focused = self.frame.controls().focus().node() == Some(id);
                out.push(
                    in_states(lay_if(d, focused, &looks.focus), &looks, Own::default())
                        .into_any_element(),
                );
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
                let d = self.around(d, id, &looks);
                out.push(in_states(d, &looks, Own::default()).into_any_element());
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
                let d = self.around(d.children(rows), id, &looks);
                out.push(in_states(d, &looks, Own::default()).into_any_element());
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

/// A link of a page: what makes an element it, wherever it is drawn. The window follows it, as
/// it follows a document's; the page is told of nothing.
struct Link {
    window: WeakEntity<BrowserWindow>,
    tab: u64,
    href: Rc<str>,
    name: SharedString,
    links: LinksInView,
}

impl Link {
    /// `d` as the link: followed with a click or Enter, noted while in view, and a link to
    /// assistive technology.
    fn on<E>(&self, d: E) -> E
    where
        E: StatefulInteractiveElement + ParentElement + Styled,
    {
        self.pointer(d)
            .role(Role::Link)
            .aria_label(self.name.clone())
            .child(self.links.note(&self.href))
    }

    /// `d` as a part of the link under the pointer: a click follows it, and resting on it
    /// fetches it ahead.
    fn pointer<E>(&self, d: E) -> E
    where
        E: StatefulInteractiveElement + ParentElement + Styled,
    {
        let tab = self.tab;
        let (window, href) = (self.window.clone(), self.href.clone());
        let (hovered, rests_on) = (self.window.clone(), self.href.clone());
        d.cursor_pointer()
            .on_click(move |_, _, cx| {
                // A clickable box around it is not clicked.
                cx.stop_propagation();
                let _ = window.update(cx, |w, cx| w.follow_link(tab, &href, cx));
            })
            .on_hover(move |over, _, cx| {
                let _ = hovered.update(cx, |w, cx| {
                    w.page_link_hovered(tab, &rests_on, *over, cx);
                });
            })
    }
}

impl Page<'_> {
    /// `d`, the element of control `id`, around the part of it that takes the focus: as its page
    /// says it looks while that part has it.
    fn around<E>(&self, d: E, id: NodeId, looks: &StateLooks) -> E
    where
        E: StatefulInteractiveElement + Styled,
    {
        let Some((handle, shows)) = self.drawn.inputs.around.get(&id) else {
            return d;
        };
        // It only knows whether the focus is in it: a press on it moves none to it.
        let d = d
            .track_focus(handle)
            .tab_stop(false)
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default());
        lay_if(d, *shows, &looks.focus)
    }

    /// Node `id` as a button around `kids`; one that is `inert` takes no click.
    fn button(
        &self,
        n: &Node,
        id: NodeId,
        style: &BoxStyle,
        inert: bool,
        kids: Vec<AnyElement>,
    ) -> impl StatefulInteractiveElement + ParentElement + Styled + IntoElement + use<> {
        let tab = self.tab;
        let mut d = styled(div(), style)
            .id(element_id(n, id))
            .test_support()
            .role(Role::Button)
            // Still focusable while busy, so the focus is there when it is done.
            .tab_index(0)
            .tab_stop(!inert)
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
        let d = keyed(d, n);
        let looks = StateLooks::of(n);
        let own = Own {
            focus: true,
            // A button whose page gave it a background keeps it.
            button: !inert && style.background.is_none(),
        };
        if inert {
            return in_states(d.opacity(0.55), &looks, own);
        }
        in_states(d, &looks, own).cursor_pointer().on_click(
            self.cx
                .listener(move |this, _, _, cx| this.click_page(tab, id, cx)),
        )
    }

    fn link(&self, href: &str, name: String) -> Link {
        Link {
            window: self.cx.weak_entity(),
            tab: self.tab,
            href: Rc::from(href),
            name: SharedString::from(name),
            links: self.drawn.links.clone(),
        }
    }

    /// Paragraph or heading `id`: its runs as one text, with each link's box over its words.
    fn text(
        &self,
        tree: &Tree,
        n: &Node,
        id: NodeId,
        style: &BoxStyle,
        heading: Option<u8>,
    ) -> impl StatefulInteractiveElement + ParentElement + Styled + IntoElement + use<> {
        let runs = runs(tree, id);
        let mut view = TextView::new(
            self.drawn.texts,
            heading,
            runs.iter().map(|r| {
                let style = match r.kind {
                    Some(Element::Strong) => text_style::STRONG,
                    Some(Element::Emphasis) => text_style::EMPHASIS,
                    Some(Element::Code) => text_style::CODE,
                    Some(Element::Link) => text_style::LINK,
                    _ => 0,
                };
                (r.text.as_str(), style)
            }),
        )
        // A size of its own is the text's, whatever the level.
        .sized(style.text_px.is_some());
        for (i, r) in runs.iter().enumerate() {
            let (Some(href), Some(link)) = (r.href, tree.get(r.node)) else {
                continue;
            };
            let name = link.props().label().unwrap_or(&r.text).to_owned();
            let (key, node) = (element_id(link, r.node), r.node);
            let link = self.link(href, name);
            view = view.over(i, move |part, size| {
                let d = div().relative().w(size.width).h(size.height);
                if part == 0 {
                    let d = d.id(key.clone()).test_support();
                    link.on(d.tab_index(0).focus_visible(focus_ring))
                        .into_any_element()
                } else {
                    // The rest of a link on several lines: the pointer's, not another link.
                    let part = SharedString::from(format!("rweb-link-{node}-{part}"));
                    link.pointer(d.id(part).test_support()).into_any_element()
                }
            });
        }
        let name: String = runs.iter().map(|r| r.text.as_str()).collect();
        let d = styled(div(), style)
            .id(element_id(n, id))
            .test_support()
            .aria_label(match n.props().label() {
                Some(label) => SharedString::from(label.to_owned()),
                None => SharedString::from(name),
            });
        match heading {
            Some(level) => d.role(Role::Heading).aria_level(usize::from(level)),
            None => d.role(Role::Paragraph),
        }
        .child(view)
    }
}

/// How an element the keyboard moved the focus to is drawn. A page can give it another
/// background, and has no style that takes the ring away.
fn focus_ring(s: StyleRefinement) -> StyleRefinement {
    let ring = BoxShadow::new(px(0.), px(0.), rgba(0x2f6f_ebff).into()).spread_radius(px(2.));
    s.bg(rgba(0xdbe9_ffff)).shadow(vec![ring])
}

/// What the browser itself shows of the states of an element, under what its page declares.
#[derive(Clone, Copy, Debug, Default)]
struct Own {
    /// It takes the focus: the ring.
    focus: bool,
    /// It is a button of the browser's look: darker under the pointer, and pressed.
    button: bool,
}

/// `d` as it looks in each state: what the browser shows (`own`), and over it what the page
/// declares (`looks`). The toolkit lays them in the vocabulary's order.
fn in_states<E>(d: E, looks: &StateLooks, own: Own) -> E
where
    E: StatefulInteractiveElement + Styled,
{
    let StateLooks {
        always,
        focus,
        hover,
        pressed,
    } = *looks;
    let mut d = lay(d, &always);
    if own.focus {
        d = d.focus_visible(move |s| lay(focus_ring(s), &focus));
    }
    if own.button || !hover.is_empty() {
        d = d.hover(move |s| {
            let s = if own.button {
                s.bg(rgba(0xe2e2_e2ff))
            } else {
                s
            };
            lay(s, &hover)
        });
    }
    // What is pressed is under the pointer too: the page's background for that stays.
    let darker = own.button && hover.background.is_none();
    if darker || !pressed.is_empty() {
        d = d.active(move |s| {
            let s = if darker { s.bg(rgba(0xd0d0_d0ff)) } else { s };
            lay(s, &pressed)
        });
    }
    d
}

/// `d` with style `s` of a state laid over its own.
fn lay<E: Styled>(mut d: E, s: &StateStyle) -> E {
    if let Some(c) = s.background {
        d = d.bg(rgba(c.rgba()));
    }
    if let Some(c) = s.text_color {
        d = d.text_color(rgba(c.rgba()));
    }
    if let Some(c) = s.border_color {
        d = d.border_color(rgba(c.rgba()));
    }
    if let Some(percent) = s.opacity {
        d = d.opacity(percent as f32 / 100.0);
    }
    d
}

/// [`lay`], while the state holds.
fn lay_if<E: Styled>(d: E, holds: bool, s: &StateStyle) -> E {
    if holds { lay(d, s) } else { d }
}

/// `d`, which the user activates, saying the key that does it to assistive technology.
fn keyed<E: StatefulInteractiveElement>(d: E, n: &Node) -> E {
    let key = n.props().shortcut().and_then(|s| Shortcut::parse(s).ok());
    let secondary = if cfg!(target_os = "macos") {
        "Meta"
    } else {
        "Control"
    };
    match key {
        Some(key) => d.aria_keyshortcuts(SharedString::from(key.aria(secondary))),
        None => d,
    }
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
    looks: &StateLooks,
    children: Vec<AnyElement>,
    tab: u64,
    cx: &Context<BrowserWindow>,
) -> AnyElement {
    let d = styled(div(), s);
    let p = n.props();
    let clickable = p.clickable() == Some(true);
    let label = p.label();
    // A box with an id is findable by it; a box without one gets its node as its GPUI id only
    // when it needs one (for a label, a click or a state).
    let element_id = match p.key() {
        Some(key) => ElementId::Name(SharedString::from(key.to_owned())),
        None if clickable || label.is_some() || !looks.is_empty() => {
            ElementId::Integer(u64::from(id.get()))
        }
        None => return d.children(children).into_any_element(),
    };
    let mut d = d.id(element_id).test_support().children(children);
    if let Some(label) = label {
        d = d.aria_label(SharedString::from(label.to_owned()));
    }
    let own = Own {
        focus: clickable,
        ..Own::default()
    };
    d = in_states(d, looks, own);
    if clickable {
        d = keyed(d, n)
            .tab_index(0)
            .on_click(cx.listener(move |this, _, _, cx| this.click_page(tab, id, cx)));
    }
    d.into_any_element()
}
