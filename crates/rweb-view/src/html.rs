//! What a node of a view tree is in HTML, defined once: the wasm shell builds the DOM from it
//! one call at a time, and a server writes a page's first frame as HTML from it, so the two
//! are the same elements with the same attributes.
//!
//! A node that draws a box is a `div` ([`TAG`]); a node that draws text is text (never
//! markup); an element this definition does not know and has no fallback for is a `div` with
//! `display:contents`, so its children stand in its place. The controls are the platform's own
//! elements ([`shape`]): a form is a `form` (with `method="dialog"`, so without scripts a
//! submit goes nowhere), a button a `button`, a text input an `input` (its text is its
//! `value`), a multi-line input a `textarea`, a select a `select` of `option`s, a radio group a
//! `div` of `label`s each led by an `input type="radio"`, a disclosure a `button`, and a checkbox or switch a `label`
//! led by an `input type="checkbox"` (a switch's with `role="switch"`) before its children.
//! The lead `input` is part of its node's element: it has no node id of its own.
//!
//! Text is the platform's own too: a paragraph is a `p`, a heading an `h1` to `h6` by its
//! level, strong text a `strong`, emphasis an `em`, code a `code`, a link in text an `a`; an
//! image is an `img` whose text is its `alt`, and a box that is a link is an `a` around its
//! children. So a page's links work without any script. A scroll container is a `div` whose
//! `overflow` scrolls it, and a list a `div` with the `list` role and the rows it holds, each
//! saying which of how many it is (`aria-posinset`, `aria-setsize`). A dialog is a `dialog`, open
//! where it is in the page, and a popover or menu a `div`: what makes them more than that needs a
//! script, which says so itself. The blocks of a text are the platform's: an article an `article`,
//! an item list a `ul` or `ol` of `li`s, a quote a `blockquote`, a code block a `pre` around a
//! `code`, a table a `table` (its rows in a `tbody`) of `tr`s of `th`s and `td`s, a rule an `hr`,
//! and a figure a `figure` whose paragraphs are its `figcaption`. A `href` or `src` holds a
//! [`crate::url::Url`], which only a check makes: this module cannot write a URL a reader
//! would refuse.
//!
//! Attributes come from a fixed list ([`ATTRIBUTES`], [`LEAD_ATTRIBUTES`]), each one function
//! of the node's properties (and, for an option, its list's), with values the page cannot turn
//! into markup: `class` (`rweb-box`, `rweb-error` for an alert, `rweb-unknown`, or the
//! element's own), `style` (only declarations [`css`] writes; colors only in hex form),
//! `data-rweb-id` (the author's id), `role`, `tabindex="0"` on a box with a click handler (so
//! it is reachable from the keyboard), `aria-label`, `aria-keyshortcuts` (the key that
//! activates it, which a shell carries out), `title` (its tooltip), and the controls' own (`type`, `name`,
//! `value`, `placeholder`, `maxlength`, `required`, `readonly`, `disabled`, `checked`,
//! `selected`, `aria-busy`, `method`), a dialog's `open`, a link's `href`, an image's `src`, `alt`, `width`
//! and `height`, and a row's `aria-setsize` and `aria-posinset`. They are what the producer wrote: what the user
//! changed since lives in the elements' properties (`value`, `checked`), never in markup.
//! Every element also has [`NODE_ATTRIBUTE`], its node id, first.
//!
//! What a page declares of a node's look in a state (`docs/VIEW.md`, section 17) is in its
//! `style` too, as custom properties ([`css`]), which one fixed style sheet ([`stylesheet`])
//! puts on the element while the platform's own pseudo-class holds: the page that holds these
//! elements has it in its head, and no script takes part.
//!
//! [`tree`] writes a whole tree as HTML. Escaping is its job, and every value goes through
//! [`escape_text`] or [`escape_attribute`] for the position it lands in. It walks the tree
//! without recursion, so a deep tree cannot exhaust the stack.

use std::fmt::Write as _;

use crate::behaviour::Shortcut;
use crate::vocab::{
    Align, Cursor, Element, Flow, Justify, Prop, Role, ScrollAxis, State, TextAlign, Value,
};
use crate::{Color, Length, NodeId, NodeKind, Props, Tree};

/// The tag of a box's element.
pub const TAG: &str = "div";

/// The tag of a checkbox's, switch's or radio option's lead element.
pub const LEAD_TAG: &str = "input";

/// The attribute holding an element's node id, which events carry back.
pub const NODE_ATTRIBUTE: &str = "data-rweb-node";

/// The attribute a shell gives the element of a popover or menu while it is open: its place is then
/// the shell's to say ([`stylesheet`]). No HTML a server writes has it.
pub const OVER_ATTRIBUTE: &str = "data-rweb-over";

/// The attributes [`shape`] may give an element, in the order it gives them.
pub const ATTRIBUTES: [&str; 30] = [
    "class",
    "style",
    "data-rweb-id",
    "role",
    "tabindex",
    "aria-label",
    "aria-keyshortcuts",
    "title",
    "method",
    "type",
    "name",
    "value",
    "placeholder",
    "maxlength",
    "required",
    "readonly",
    "disabled",
    "selected",
    "aria-busy",
    "checked",
    "href",
    "src",
    "alt",
    "width",
    "height",
    "aria-setsize",
    "aria-posinset",
    "open",
    "start",
    "scope",
];

/// The attributes [`shape`] may give a lead element, in the order it gives them.
pub const LEAD_ATTRIBUTES: [&str; 9] = [
    "type",
    "role",
    "name",
    "value",
    "required",
    "disabled",
    "checked",
    "aria-keyshortcuts",
    "title",
];

/// The attributes [`shape`] may give an inner element, in the order it gives them.
pub const INNER_ATTRIBUTES: [&str; 1] = ["class"];

/// The attributes that are on or off: [`shape`] gives them an empty value, and HTML writes
/// them as their names alone.
pub const BOOLEAN_ATTRIBUTES: [&str; 6] = [
    "required", "readonly", "disabled", "selected", "checked", "open",
];

/// Where a node's text goes in its element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAt {
    /// Its `value` attribute (a single-line input: an `input` holds no content).
    Value,
    /// Its `alt` attribute (an image).
    Alt,
    /// A text node, its only child (a multi-line input, an option, a run of a paragraph), or
    /// its inner element's (a code block).
    Child,
}

/// An element that the platform wants between a node's element and what the node holds: a code
/// block's `code`, a table's `tbody` (which an HTML parser makes where it is not written). Like a
/// lead, it is part of its node's element and has no node id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inner {
    /// Its tag.
    pub tag: &'static str,
    /// Its attributes, in [`INNER_ATTRIBUTES`] order.
    pub attrs: Vec<(&'static str, String)>,
}

/// What a node is in HTML.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shape {
    /// Its tag.
    pub tag: &'static str,
    /// Its attributes, in [`ATTRIBUTES`] order.
    pub attrs: Vec<(&'static str, String)>,
    /// Its lead element's attributes, in [`LEAD_ATTRIBUTES`] order, if it has one: the first
    /// child of its element, before the node's own children or text.
    pub lead: Option<Vec<(&'static str, String)>>,
    /// The element in its element that holds the node's children or text, if it is not the
    /// element itself: its only child.
    pub inner: Option<Inner>,
    /// Where its text goes, for a node whose content is text.
    pub text: Option<TextAt>,
}

impl Shape {
    /// Whether its element has no content and no end tag.
    pub fn is_void(&self) -> bool {
        is_void(self.tag)
    }

    /// How many DOM children come before the node's own children: one for a lead element.
    pub fn offset(&self) -> usize {
        usize::from(self.lead.is_some())
    }
}

/// Whether an element of `tag`, one of this module's, has no content and no end tag.
pub fn is_void(tag: &str) -> bool {
    matches!(tag, "input" | "img" | "hr")
}

/// The tag of the [`Inner`] element that an element of `tag`, one of this module's, holds its
/// children or text in, if it has one.
pub fn inner_tag(tag: &str) -> Option<&'static str> {
    match tag {
        "pre" => Some("code"),
        "table" => Some("tbody"),
        _ => None,
    }
}

/// What node `id` of `tree` is in HTML (`None` for a node that is text, or not in the tree).
/// [`NODE_ATTRIBUTE`] is not among the attributes: it is the node's id, not a property.
pub fn shape(tree: &Tree, id: NodeId) -> Option<Shape> {
    let node = tree.get(id)?;
    let p = node.props();
    let parent = node.parent().and_then(|p| tree.get(p));
    let plain = |tag, attrs| Shape {
        tag,
        attrs,
        lead: None,
        inner: None,
        text: None,
    };
    Some(match node.kind().drawn() {
        Some(Element::Text) => return None,
        None => plain(
            TAG,
            vec![
                ("class", "rweb-unknown".to_owned()),
                ("style", "display:contents;".to_owned()),
            ],
        ),
        Some(Element::Box) => plain(TAG, box_attrs(p)),
        Some(Element::Form) => {
            let mut a = control_attrs(p, "rweb-form", Some(Role::Form));
            a.push(("method", "dialog".to_owned()));
            plain("form", a)
        }
        Some(Element::Button) => {
            let mut a = control_attrs(p, "rweb-button", None);
            shortcut(&mut a, p);
            title(&mut a, node.kind(), p);
            let submits = p.submits() == Some(true);
            a.push(("type", if submits { "submit" } else { "button" }.to_owned()));
            flag(
                &mut a,
                "disabled",
                p.disabled() == Some(true) || p.pending() == Some(true),
            );
            flag_value(&mut a, "aria-busy", p.pending() == Some(true), "true");
            plain("button", a)
        }
        Some(Element::Disclosure) => {
            // Whether what it toggles is shown is the user's, and no HTML says it: without a
            // script everything is shown.
            let mut a = control_attrs(p, "rweb-disclosure", None);
            shortcut(&mut a, p);
            title(&mut a, node.kind(), p);
            a.push(("type", "button".to_owned()));
            flag(&mut a, "disabled", p.disabled() == Some(true));
            plain("button", a)
        }
        Some(Element::TextInput) => {
            let mut a = control_attrs(p, "rweb-input", None);
            a.push(("type", "text".to_owned()));
            input_attrs(&mut a, p);
            a.insert(
                a.iter()
                    .position(|(n, _)| *n == "placeholder")
                    .unwrap_or(a.len()),
                ("value", node.text().unwrap_or("").to_owned()),
            );
            sort(&mut a);
            Shape {
                tag: "input",
                attrs: a,
                lead: None,
                inner: None,
                text: Some(TextAt::Value),
            }
        }
        Some(Element::TextArea) => {
            let mut a = control_attrs(p, "rweb-textarea", None);
            input_attrs(&mut a, p);
            Shape {
                tag: "textarea",
                attrs: a,
                lead: None,
                inner: None,
                text: Some(TextAt::Child),
            }
        }
        Some(check @ (Element::Checkbox | Element::Switch)) => {
            let (switch, kind) = (check == Element::Switch, node.kind());
            let mut a = control_attrs(p, if switch { "rweb-switch" } else { "rweb-check" }, None);
            title(&mut a, kind, p);
            let mut lead = vec![("type", "checkbox".to_owned())];
            if switch {
                lead.push(("role", "switch".to_owned()));
            }
            if let Some(name) = p.name() {
                lead.push(("name", name.to_owned()));
            }
            flag(&mut lead, "required", p.required() == Some(true));
            flag(&mut lead, "disabled", p.disabled() == Some(true));
            flag(&mut lead, "checked", p.checked() == Some(true));
            shortcut(&mut lead, p);
            // What is read aloud is the lead, and the pointer may rest on the rest of the label.
            title(&mut lead, kind, p);
            Shape {
                tag: "label",
                attrs: a,
                lead: Some(lead),
                inner: None,
                text: None,
            }
        }
        Some(Element::RadioGroup) => {
            plain(TAG, control_attrs(p, "rweb-radios", Some(Role::Radiogroup)))
        }
        Some(Element::Select) => {
            let mut a = control_attrs(p, "rweb-select", None);
            if let Some(name) = p.name() {
                a.push(("name", name.to_owned()));
            }
            flag(&mut a, "required", p.required() == Some(true));
            flag(&mut a, "disabled", p.disabled() == Some(true));
            plain("select", a)
        }
        Some(Element::Paragraph) => {
            // A figure's paragraphs are what it says of itself.
            let caption = parent.is_some_and(|p| p.kind().drawn() == Some(Element::Figure));
            let tag = if caption { "figcaption" } else { "p" };
            plain(tag, text_attrs(p, "rweb-text", written(p)))
        }
        Some(Element::Heading) => {
            let tag = match p.heading_level() {
                Some(1) | None => "h1",
                Some(2) => "h2",
                Some(3) => "h3",
                Some(4) => "h4",
                Some(5) => "h5",
                Some(_) => "h6",
            };
            plain(tag, text_attrs(p, "rweb-heading", written(p)))
        }
        Some(kind @ (Element::Strong | Element::Emphasis | Element::Code | Element::Struck)) => {
            run(
                match kind {
                    Element::Strong => "strong",
                    Element::Emphasis => "em",
                    Element::Code => "code",
                    _ => "s",
                },
                run_attrs(p, "line-through"),
            )
        }
        Some(Element::Link) => {
            let mut a = vec![("class", "rweb-link".to_owned())];
            a.extend(run_attrs(p, "underline line-through"));
            if let Some(label) = p.label() {
                a.push(("aria-label", label.to_owned()));
            }
            shortcut(&mut a, p);
            href(&mut a, p);
            run("a", a)
        }
        Some(Element::LinkBox) => {
            // A box that leads somewhere looks like a box: its text is not a link's.
            let base = "display:block;color:inherit;text-decoration:none;";
            let mut a = text_attrs(p, "rweb-link-box", base);
            shortcut(&mut a, p);
            title(&mut a, node.kind(), p);
            href(&mut a, p);
            plain("a", a)
        }
        Some(Element::Image) => {
            // Its box is there before its bytes, and stays when they do not come.
            let base = "display:block;max-width:100%;object-fit:contain;";
            let mut a = text_attrs(p, "rweb-image", base);
            if let Some(src) = p.src() {
                a.push(("src", src.to_string()));
            }
            a.push(("alt", node.text().unwrap_or("").to_owned()));
            for (name, side) in [("width", p.image_width()), ("height", p.image_height())] {
                if let Some(px) = side {
                    a.push((name, px.to_string()));
                }
            }
            Shape {
                tag: "img",
                attrs: a,
                lead: None,
                inner: None,
                text: Some(TextAt::Alt),
            }
        }
        Some(Element::Scroll) => plain(
            TAG,
            text_attrs(&scroll_props(p), "rweb-scroll", &overflow(p)),
        ),
        Some(Element::List) => {
            // Its rows are where it puts them, one below the other.
            let base = "display:flex;flex-direction:column;";
            let p = without(p, &[ROOM, &[Prop::Flow, Prop::Align, Prop::Justify]]);
            let mut a = text_attrs(&p, "rweb-list", base);
            list_role(&mut a, &p, "list");
            plain(TAG, a)
        }
        Some(Element::Row) => {
            let mut a = control_attrs(p, "rweb-row", None);
            list_role(&mut a, p, "listitem");
            let total = parent
                .filter(|l| l.kind().drawn() == Some(Element::List))
                .and_then(|l| l.props().total_rows());
            if let (Some(total), Some(index)) = (total, p.row_index()) {
                a.push(("aria-setsize", total.to_string()));
                a.push(("aria-posinset", index.saturating_add(1).to_string()));
            }
            plain(TAG, a)
        }
        // What is open is the user's, and no HTML says it: without a script a dialog is where it is
        // in the page, and what a popover or menu holds too.
        Some(Element::Dialog) => {
            let mut a = control_attrs(p, "rweb-dialog", None);
            a.push(("open", String::new()));
            plain("dialog", a)
        }
        Some(Element::Popover) => plain(TAG, control_attrs(p, "rweb-popover", None)),
        Some(Element::Menu) => plain(TAG, control_attrs(p, "rweb-menu", None)),
        Some(Element::ListRest) => {
            let mut a = control_attrs(p, "rweb-rest", None);
            list_role(&mut a, p, "listitem");
            plain(TAG, a)
        }
        Some(Element::Article) => {
            let base = "display:flex;flex-direction:column;gap:12px;";
            plain("article", text_attrs(p, "rweb-article", base))
        }
        Some(Element::ItemList) => {
            let mut a = text_attrs(p, "rweb-items", "margin:0;");
            if let Some(n) = p.list_start().filter(|n| *n != 1) {
                a.push(("start", n.to_string()));
            }
            plain(if p.list_start().is_some() { "ol" } else { "ul" }, a)
        }
        Some(Element::Item) => plain("li", control_attrs(p, "rweb-item", None)),
        Some(Element::Quote) => {
            let base = "margin:0;padding-left:16px;border-left:3px solid;\
                        display:flex;flex-direction:column;gap:12px;";
            plain("blockquote", text_attrs(p, "rweb-quote", base))
        }
        Some(Element::CodeBlock) => {
            let language = p.language().map(|l| ("class", format!("language-{l}")));
            Shape {
                inner: Some(Inner {
                    tag: "code",
                    attrs: language.into_iter().collect(),
                }),
                text: Some(TextAt::Child),
                ..plain("pre", text_attrs(p, "rweb-code", "margin:0;overflow:auto;"))
            }
        }
        Some(Element::Table) => Shape {
            inner: Some(Inner {
                tag: "tbody",
                attrs: Vec::new(),
            }),
            ..plain(
                "table",
                text_attrs(p, "rweb-table", "border-collapse:collapse;"),
            )
        },
        Some(Element::TableRow) => plain("tr", control_attrs(p, "rweb-table-row", None)),
        Some(Element::TableCell) => {
            let heads = parent.is_some_and(|r| r.props().header_row() == Some(true));
            let base = match p.text_align() {
                Some(TextAlign::Left) => "padding:4px 8px;text-align:left;",
                Some(TextAlign::Center) => "padding:4px 8px;text-align:center;",
                Some(TextAlign::Right) => "padding:4px 8px;text-align:right;",
                None => "padding:4px 8px;",
            };
            let mut a = text_attrs(p, "rweb-cell", base);
            if heads {
                a.push(("scope", "col".to_owned()));
            }
            plain(if heads { "th" } else { "td" }, a)
        }
        Some(Element::Rule) => plain("hr", text_attrs(p, "rweb-rule", "margin:0;")),
        Some(Element::Figure) => plain("figure", text_attrs(p, "rweb-figure", "margin:0;")),
        Some(Element::Picture) => {
            let mut a = text_attrs(p, "rweb-picture", "display:block;max-width:100%;");
            if let Some(src) = p.src() {
                a.push(("src", src.to_string()));
            }
            a.push(("alt", node.text().unwrap_or("").to_owned()));
            Shape {
                text: Some(TextAt::Alt),
                ..plain("img", a)
            }
        }
        Some(Element::Option) => {
            let value = p.value().unwrap_or("");
            let list = parent.filter(|l| {
                matches!(
                    l.kind(),
                    NodeKind::Known(Element::Select | Element::RadioGroup)
                )
            });
            let chosen = list.is_some_and(|l| l.props().value() == Some(value));
            let disabled = p.disabled() == Some(true)
                || list.is_some_and(|l| l.props().disabled() == Some(true));
            if list.is_some_and(|l| l.kind() == NodeKind::Known(Element::Select)) {
                let mut a = control_attrs(p, "rweb-option", None);
                a.push(("value", value.to_owned()));
                flag(&mut a, "disabled", disabled);
                flag(&mut a, "selected", chosen);
                Shape {
                    tag: "option",
                    attrs: a,
                    lead: None,
                    inner: None,
                    text: Some(TextAt::Child),
                }
            } else {
                let group = node.parent().map_or(0, NodeId::get);
                let mut lead = vec![
                    ("type", "radio".to_owned()),
                    ("name", format!("rweb-{group}")),
                    ("value", value.to_owned()),
                ];
                flag(&mut lead, "disabled", disabled);
                flag(&mut lead, "checked", chosen);
                Shape {
                    tag: "label",
                    attrs: control_attrs(p, "rweb-option", None),
                    lead: Some(lead),
                    inner: None,
                    text: Some(TextAt::Child),
                }
            }
        }
    })
}

/// The attributes of the element for node `id` of `tree`, in [`ATTRIBUTES`] order (`None`
/// for a node that is text): [`shape`]'s.
pub fn attrs(tree: &Tree, id: NodeId) -> Option<Vec<(&'static str, String)>> {
    shape(tree, id).map(|s| s.attrs)
}

/// An inline run: its text in a `tag`.
fn run(tag: &'static str, attrs: Vec<(&'static str, String)>) -> Shape {
    Shape {
        tag,
        attrs,
        lead: None,
        inner: None,
        text: Some(TextAt::Child),
    }
}

/// An inline run's attributes: what its text is besides what its element says, and its author's
/// id. It draws no box, so no other style is its own. `struck` is how its element's text is
/// decorated once it is struck through too.
fn run_attrs(p: &Props, struck: &str) -> Vec<(&'static str, String)> {
    let mut style = String::new();
    if p.bold() == Some(true) {
        style.push_str("font-weight:700;");
    }
    if p.italic() == Some(true) {
        style.push_str("font-style:italic;");
    }
    if p.monospace() == Some(true) {
        style.push_str("font-family:monospace;");
    }
    if p.strikethrough() == Some(true) {
        let _ = write!(style, "text-decoration:{struck};");
    }
    let style = (!style.is_empty()).then_some(("style", style));
    let key = p.key().map(|key| ("data-rweb-id", key.to_owned()));
    style.into_iter().chain(key).collect()
}

/// What makes the platform's paragraph or heading look as the view format says.
fn written(p: &Props) -> &'static str {
    if p.as_written() == Some(true) {
        "margin:0;white-space:pre-wrap;"
    } else {
        "margin:0;"
    }
}

/// The key that activates the node, for a page read aloud. Which key `secondary-` is depends on
/// where the page is read, so both are said.
fn shortcut(a: &mut Vec<(&'static str, String)>, p: &Props) {
    let Some(key) = p.shortcut().and_then(|s| Shortcut::parse(s).ok()) else {
        return;
    };
    let (control, command) = (key.aria("Control"), key.aria("Meta"));
    let said = if control == command {
        control
    } else {
        format!("{control} {command}")
    };
    a.push(("aria-keyshortcuts", said));
}

/// Its tooltip, which the platform shows while the pointer rests on it, and the style sheet while it
/// has the keyboard focus ([`stylesheet`]).
fn title(a: &mut Vec<(&'static str, String)>, kind: NodeKind, p: &Props) {
    if let Some(says) = crate::overlay::tooltip(kind, p) {
        a.push(("title", says.to_owned()));
    }
}

/// Where a link leads.
fn href(a: &mut Vec<(&'static str, String)>, p: &Props) {
    if let Some(url) = p.href() {
        a.push(("href", url.to_string()));
    }
}

/// What a control has ([`control_attrs`]), with `base` before the node's own style: what makes
/// the platform's element look as the view format says.
fn text_attrs(p: &Props, class: &str, base: &str) -> Vec<(&'static str, String)> {
    let mut a = control_attrs(p, class, None);
    match a.iter_mut().find(|(n, _)| *n == "style") {
        Some((_, style)) => style.insert_str(0, base),
        None => a.insert(1, ("style", base.to_owned())),
    }
    a
}

/// What a list's own room would be made of: its rows' room is theirs.
const ROOM: &[Prop] = &[
    Prop::PaddingTop,
    Prop::PaddingRight,
    Prop::PaddingBottom,
    Prop::PaddingLeft,
    Prop::Gap,
];

/// `p` without the properties an element does not have, though it is given them.
fn without(p: &Props, props: &[&[Prop]]) -> Props {
    let mut p = p.clone();
    for prop in props.iter().copied().flatten() {
        p.remove(*prop);
    }
    p
}

/// The properties a scroll container's box has: how a horizontal one lays out its children is
/// settled ([`overflow`]).
fn scroll_props(p: &Props) -> Props {
    match p.scroll_axis() {
        Some(ScrollAxis::Horizontal) => without(p, &[&[Prop::Flow, Prop::Justify]]),
        Some(ScrollAxis::Vertical) | None => p.clone(),
    }
}

/// How a scroll container scrolls: in its one direction, with what does not fit in the other
/// cut off. The children of a horizontal one are in a row, each as wide as it asks to be
/// (columns of a grid: they need no style of their own for it).
fn overflow(p: &Props) -> String {
    let mut out = match p.scroll_axis() {
        Some(ScrollAxis::Horizontal) => {
            "overflow:auto hidden;display:grid;grid-auto-flow:column;grid-auto-columns:max-content;"
        }
        Some(ScrollAxis::Vertical) | None => "overflow:hidden auto;",
    }
    .to_owned();
    if let Some(l) = p.max_height() {
        px(&mut out, "max-height", l);
    }
    out
}

/// A list's or row's role, unless its author gave it one the format has.
fn list_role(a: &mut Vec<(&'static str, String)>, p: &Props, role: &str) {
    if p.role().is_none() {
        a.push(("role", role.to_owned()));
        sort(a);
    }
}

/// Puts `a` in [`ATTRIBUTES`] order.
fn sort(a: &mut [(&'static str, String)]) {
    a.sort_by_key(|(n, _)| ATTRIBUTES.iter().position(|x| x == n).unwrap_or(usize::MAX));
}

/// A boolean attribute, present when `on`.
fn flag(a: &mut Vec<(&'static str, String)>, name: &'static str, on: bool) {
    flag_value(a, name, on, "");
}

fn flag_value(a: &mut Vec<(&'static str, String)>, name: &'static str, on: bool, value: &str) {
    if on {
        a.push((name, value.to_owned()));
    }
}

/// What every control's element has: its class, style, author's id, role and label.
fn control_attrs(p: &Props, class: &str, role: Option<Role>) -> Vec<(&'static str, String)> {
    let mut out = vec![("class", class.to_owned())];
    let style = css(p);
    if !style.is_empty() {
        out.push(("style", style));
    }
    if let Some(key) = p.key() {
        out.push(("data-rweb-id", key.to_owned()));
    }
    if let Some(role) = p.role().or(role) {
        out.push(("role", role.name().to_owned()));
    }
    if let Some(label) = p.label() {
        out.push(("aria-label", label.to_owned()));
    }
    out
}

/// A text input's: its name and the bounds on what the user types.
fn input_attrs(a: &mut Vec<(&'static str, String)>, p: &Props) {
    if let Some(name) = p.name() {
        a.push(("name", name.to_owned()));
    }
    if let Some(ph) = p.placeholder() {
        a.push(("placeholder", ph.to_owned()));
    }
    if let Some(n) = p.max_length() {
        a.push(("maxlength", n.to_string()));
    }
    flag(a, "required", p.required() == Some(true));
    flag(a, "readonly", p.read_only() == Some(true));
    flag(a, "disabled", p.disabled() == Some(true));
}

fn box_attrs(p: &Props) -> Vec<(&'static str, String)> {
    let clickable = p.clickable() == Some(true);
    let role = p.role().or(clickable.then_some(Role::Button));
    let class = if role == Some(Role::Alert) {
        "rweb-error"
    } else {
        "rweb-box"
    };
    let mut out = vec![("class", class.to_owned())];
    let style = css(p);
    if !style.is_empty() {
        out.push(("style", style));
    }
    if let Some(key) = p.key() {
        out.push(("data-rweb-id", key.to_owned()));
    }
    if let Some(role) = role {
        out.push(("role", role.name().to_owned()));
    }
    if clickable {
        out.push(("tabindex", "0".to_owned()));
    }
    if let Some(label) = p.label() {
        out.push(("aria-label", label.to_owned()));
    }
    if clickable {
        shortcut(&mut out, p);
        title(&mut out, NodeKind::Known(Element::Box), p);
    }
    out
}

/// The attributes a change to property `prop` can change, on the node's element and its lead
/// element. A change to a select's or radio group's `value` or `disabled` also changes its
/// options' ([`shape`] of each), and one to a list's `total_rows` its rows'.
pub fn affected(prop: Prop) -> &'static [&'static str] {
    match prop {
        Prop::Key => &["data-rweb-id"],
        Prop::Label => &["aria-label"],
        Prop::Role => &["class", "role"],
        Prop::Clickable => &["class", "role", "tabindex", "aria-keyshortcuts", "title"],
        Prop::Name => &["name"],
        Prop::Value => &["value", "selected", "checked"],
        Prop::Checked => &["checked"],
        Prop::Disabled => &["disabled"],
        Prop::ReadOnly => &["readonly"],
        Prop::Required => &["required"],
        Prop::Placeholder => &["placeholder"],
        Prop::MaxLength => &["maxlength"],
        Prop::Pending => &["disabled", "aria-busy"],
        Prop::Submits => &["type"],
        Prop::Edits | Prop::Report | Prop::Toggles => &[],
        Prop::Href => &["href"],
        Prop::Src => &["src"],
        Prop::Shortcut => &["aria-keyshortcuts"],
        Prop::Tooltip => &["title"],
        Prop::ImageWidth => &["width"],
        Prop::ImageHeight => &["height"],
        // Where it is and what closes it is for the reader that shows it over the page.
        Prop::Anchor | Prop::Side | Prop::SideAlign | Prop::MustAnswer | Prop::Closes => &[],
        // Its element: see [`retags`].
        Prop::HeadingLevel => &[],
        Prop::RowIndex => &["aria-posinset"],
        // A list's rows say it; about how high they are is for a reader that leaves room.
        Prop::TotalRows | Prop::RowHeight => &[],
        Prop::ListStart => &["start"],
        // Its inner element's.
        Prop::Language => &["class"],
        // An article's title is its page's, and a header row's cells say that they head columns:
        // see [`retags_children`].
        Prop::Title | Prop::HeaderRow => &[],
        _ => &["style"],
    }
}

/// Whether a change to property `prop` changes the tag of the node's element: a DOM replaces
/// the element, keeping its children.
pub fn retags(prop: Prop) -> bool {
    matches!(prop, Prop::HeadingLevel | Prop::ListStart)
}

/// Whether a change to property `prop` changes the tags of the elements of the node's children: a
/// table's row that becomes its header, or no longer is.
pub fn retags_children(prop: Prop) -> bool {
    prop == Prop::HeaderRow
}

/// Whether the tag of the element of a node drawn as `element` depends on what the node is in (a
/// caption, a cell of a header): a DOM replaces the element of one that moves to another parent.
pub fn tag_by_parent(element: Option<Element>) -> bool {
    matches!(element, Some(Element::Paragraph | Element::TableCell))
}

/// The inline style of a box with properties `p`: one declaration group per property, in tag
/// order, in pixels.
pub fn css(p: &Props) -> String {
    let mut out = String::new();
    match p.flow() {
        Some(Flow::Row) => out.push_str("display:flex;flex-direction:row;"),
        Some(Flow::Column) => out.push_str("display:flex;flex-direction:column;"),
        Some(Flow::Block) | None => {}
    }
    let sides = [
        p.padding_top(),
        p.padding_right(),
        p.padding_bottom(),
        p.padding_left(),
    ];
    if sides.iter().all(|s| *s == sides[0]) {
        if let Some(l) = sides[0] {
            px(&mut out, "padding", l);
        }
    } else {
        for (side, l) in ["top", "right", "bottom", "left"].iter().zip(sides) {
            if let Some(l) = l {
                px(&mut out, &format!("padding-{side}"), l);
            }
        }
    }
    if let Some(l) = p.gap() {
        px(&mut out, "gap", l);
    }
    if p.grow() == Some(true) {
        out.push_str("flex:1 1 0%;");
    }
    if p.full_width() == Some(true) {
        out.push_str("width:100%;");
    }
    if p.full_height() == Some(true) {
        out.push_str("height:100%;");
    }
    if p.align() == Some(Align::Center) {
        out.push_str("align-items:center;");
    }
    match p.justify() {
        Some(Justify::Between) => out.push_str("justify-content:space-between;"),
        Some(Justify::Center) => out.push_str("justify-content:center;"),
        None => {}
    }
    if let Some(l) = p.text_size() {
        px(&mut out, "font-size", l);
    }
    if p.bold() == Some(true) {
        out.push_str("font-weight:700;");
    }
    if let Some(l) = p.border_width() {
        px(&mut out, "border-width", l);
        out.push_str("border-style:solid;");
    }
    if let Some(l) = p.corner_radius() {
        px(&mut out, "border-radius", l);
    }
    if p.cursor() == Some(Cursor::Pointer) {
        out.push_str("cursor:pointer;");
    }
    for (name, c) in [
        ("background-color", p.background()),
        ("color", p.text_color()),
        ("border-color", p.border_color()),
    ] {
        if let Some(c) = c {
            let _ = write!(out, "{name}:{};", hex(c));
        }
    }
    state_css(&mut out, p);
    out
}

/// The styles `p` declares for states, as the custom properties [`stylesheet`] reads, in tag
/// order: `--rweb-hover-background:#rrggbb;`.
fn state_css(out: &mut String, p: &Props) {
    for (prop, v) in p.iter() {
        if State::of(prop).is_none() {
            continue;
        }
        let name = prop.name().replace('_', "-");
        match v {
            Value::Color(c) => {
                let _ = write!(out, "--rweb-{name}:{};", hex(*c));
            }
            Value::Count(n) => {
                let _ = write!(out, "--rweb-{name}:{n}%;");
            }
            _ => {}
        }
    }
}

/// The style sheet of a page that holds these elements: what a node declares for a state
/// ([`crate::behaviour`]) shows on its element while the platform's pseudo-class for the state
/// holds, over the element's own style. A control in a `label` is in a state when its lead is.
/// One text for every page: what differs is in each element's `style`, as custom properties
/// ([`css`]), and a rule applies to an element that has its property itself, not to one inside
/// it. A state the user's pointer or keyboard brings never shows on a disabled element. Every
/// rule weighs the same, so of two states that hold the later of [`State::ALL`] shows.
///
/// One rule is for what the shell hides ([`crate::Controls::hidden`]): the platform's `hidden` says
/// nothing to an element whose own style gives it a `display`.
///
/// The others are for what a page shows over itself ([`crate::overlay`]). Without a script a dialog
/// is a box where it is in the page, and looks like one. The dialog the shell opened is in the
/// middle of the window, and the popover or menu it did ([`OVER_ATTRIBUTE`]) where it puts it; each
/// is as large as what it holds, no larger than the window, and what does not fit scrolls. It hides
/// what is under it unless its own style says otherwise.
///
/// The last are for tooltips: the platform shows a `title` to the pointer alone, so while its element
/// has the keyboard focus the same text is below it. In what scrolls, which would cut that off, it
/// is after what the element holds. It is no part of the element's name, which a `title` describes
/// already.
pub fn stylesheet() -> String {
    const DISABLED: &str = ":disabled,:has(>input:disabled)";
    let mut out = String::new();
    for state in State::ALL {
        let when = match state {
            State::Hover => format!(":hover:not({DISABLED})"),
            State::Focus => ":is(:focus-visible,:has(>input:focus-visible))".to_owned(),
            State::Pressed => format!(":active:not({DISABLED})"),
            State::Disabled => format!(":is({DISABLED})"),
        };
        for (declaration, prop) in [
            ("background-color", state.background()),
            ("color", state.text_color()),
            ("border-color", state.border_color()),
            ("opacity", state.opacity()),
        ] {
            let var = format!("--rweb-{}", prop.name().replace('_', "-"));
            let _ = writeln!(
                out,
                ":where([style*=\"{var}:\"]{when}){{{declaration}:var({var})!important}}"
            );
        }
    }
    let _ = writeln!(
        out,
        ":where([{NODE_ATTRIBUTE}][hidden]){{display:none!important}}"
    );
    const OVER: &str = "box-sizing:border-box;position:fixed;width:fit-content;\
                        height:fit-content;max-width:100%;max-height:100%;overflow:auto;\
                        background:Canvas;color:CanvasText;\
                        box-shadow:0 2px 12px rgba(0,0,0,.25)";
    let _ = writeln!(
        out,
        ":where(dialog[{NODE_ATTRIBUTE}]){{position:static;width:auto;height:auto;max-width:none;\
         max-height:none;margin:0;border:0 solid;padding:0;background:none;color:inherit}}"
    );
    let _ = writeln!(
        out,
        ":where(dialog[{NODE_ATTRIBUTE}]:modal){{{OVER};margin:auto!important}}"
    );
    let _ = writeln!(
        out,
        ":where(dialog[{NODE_ATTRIBUTE}])::backdrop{{background:rgba(0,0,0,.3)}}"
    );
    let _ = writeln!(
        out,
        ":where([{OVER_ATTRIBUTE}]){{{OVER};inset:0 auto auto 0;margin:0!important;\
         border:0 solid;padding:0;z-index:1}}"
    );
    const TIP: &str = ":is(:focus-visible,:has(>input:focus-visible))";
    let tip = format!("[{NODE_ATTRIBUTE}][title]{TIP}");
    let _ = writeln!(out, ":where({tip}){{position:relative}}");
    let _ = writeln!(
        out,
        ":where({tip})::after{{content:attr(title);content:attr(title)/\"\";position:absolute;\
         z-index:2;inset:100% auto auto 0;box-sizing:border-box;width:max-content;max-width:20rem;\
         margin:4px 0;border-radius:4px;padding:4px 8px;background:CanvasText;color:Canvas;\
         font:400 13px/1.4 system-ui,sans-serif;text-align:start;pointer-events:none}}"
    );
    let _ = writeln!(
        out,
        ":where(:is([{OVER_ATTRIBUTE}],dialog,.rweb-scroll) {tip})::after{{position:static;\
         display:inline-block;margin:0 0 0 8px}}"
    );
    out
}

fn px(out: &mut String, name: &str, l: Length) {
    let _ = write!(out, "{name}:{}px;", l.value());
}

/// A color as CSS hex: `#rrggbb` when opaque, `#rrggbbaa` otherwise.
fn hex(c: Color) -> String {
    let v = c.rgba();
    if v & 0xff == 0xff {
        format!("#{:06x}", v >> 8)
    } else {
        format!("#{v:08x}")
    }
}

/// `s` as the text content of an HTML element: `&`, `<` and `>` as references, NUL as U+FFFD.
pub fn escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\0' => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

/// `s` as an HTML attribute value written between double quotes: besides the text escapes,
/// both quotes and the backtick as references.
pub fn escape_attribute(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '`' => out.push_str("&#96;"),
            '\0' => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

/// Writes the start tag of a `div` with `attrs`, in order. Names are written as given (they
/// come from this module's fixed lists); values are escaped.
pub fn start_tag<'a>(out: &mut String, attrs: impl IntoIterator<Item = (&'a str, &'a str)>) {
    start_tag_named(out, TAG, attrs);
}

/// Writes the start tag of a `tag` element with `attrs`, in order: [`start_tag`] for any of
/// this module's tags. A boolean attribute ([`BOOLEAN_ATTRIBUTES`]) is written as its name
/// alone.
pub fn start_tag_named<'a>(
    out: &mut String,
    tag: &str,
    attrs: impl IntoIterator<Item = (&'a str, &'a str)>,
) {
    out.push('<');
    out.push_str(tag);
    for (name, value) in attrs {
        if value.is_empty() && BOOLEAN_ATTRIBUTES.contains(&name) {
            let _ = write!(out, " {name}");
        } else {
            let _ = write!(out, " {name}=\"{}\"", escape_attribute(value));
        }
    }
    out.push('>');
}

/// Writes the end tag of a `div`.
pub fn end_tag(out: &mut String) {
    end_tag_named(out, TAG);
}

/// Writes the end tag of a `tag` element.
pub fn end_tag_named(out: &mut String, tag: &str) {
    out.push_str("</");
    out.push_str(tag);
    out.push('>');
}

/// Writes `text` as text.
pub fn text(out: &mut String, text: &str) {
    out.push_str(&escape_text(text));
}

/// The HTML of `tree`: its root's element (or text) and everything under it, as the shell
/// builds them in the DOM. Empty for an empty tree.
pub fn tree(tree: &Tree) -> String {
    let mut out = String::new();
    // Elements opened and not yet closed, with their depths and tags.
    let mut open: Vec<(usize, &'static str)> = Vec::new();
    for (id, node, depth) in tree.walk() {
        while open.last().is_some_and(|(d, _)| *d >= depth) {
            if let Some((_, tag)) = open.pop() {
                end_tag_named(&mut out, tag);
            }
        }
        match shape(tree, id) {
            None => text(&mut out, node.text().unwrap_or("")),
            Some(shape) => {
                start(&mut out, id, shape.tag, &shape.attrs);
                if let Some(lead) = &shape.lead {
                    start_tag_named(
                        &mut out,
                        LEAD_TAG,
                        lead.iter().map(|(n, v)| (*n, v.as_str())),
                    );
                }
                if shape.is_void() {
                    continue;
                }
                open.push((depth, shape.tag));
                if let Some(inner) = &shape.inner {
                    start_tag_named(
                        &mut out,
                        inner.tag,
                        inner.attrs.iter().map(|(n, v)| (*n, v.as_str())),
                    );
                    open.push((depth, inner.tag));
                }
                if shape.text == Some(TextAt::Child) {
                    let t = node.text().unwrap_or("");
                    // An HTML parser drops a line break right after `<textarea>`.
                    if shape.tag == "textarea" && t.starts_with('\n') {
                        out.push('\n');
                    }
                    text(&mut out, t);
                }
            }
        }
    }
    while let Some((_, tag)) = open.pop() {
        end_tag_named(&mut out, tag);
    }
    out
}

fn start(out: &mut String, id: NodeId, tag: &str, attrs: &[(&'static str, String)]) {
    let id = id.to_string();
    start_tag_named(
        out,
        tag,
        std::iter::once((NODE_ATTRIBUTE, id.as_str()))
            .chain(attrs.iter().map(|(n, v)| (*n, v.as_str()))),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::element_props;
    use crate::{Desc, Limits, Producer};

    fn tree_of(desc: &Desc) -> Tree {
        let mut p = Producer::new(Limits::DEFAULT);
        p.render(desc).unwrap();
        let mut t = Tree::new();
        t.apply_snapshot_ops(&p.tree().snapshot_ops(), &Limits::DEFAULT)
            .unwrap();
        t
    }

    const EVIL: &str = "</div><script>alert(\"x\")</script>' ` & \0 <!-- ]]>";

    #[test]
    fn a_tree_is_its_elements_with_every_value_escaped() {
        let t = tree_of(&Desc::boxed(
            element_props("v_flex", &["gap_2"], Some(EVIL), Some(EVIL), true),
            vec![
                Desc::text(EVIL),
                Desc::boxed(
                    element_props::<&str>(
                        "div",
                        &["bg(red;x:url(javascript:1))"],
                        None,
                        None,
                        false,
                    ),
                    vec![Desc::text("plain")],
                ),
            ],
        ));
        let out = tree(&t);
        let root = t.root().unwrap();
        let kids = t.get(root).unwrap().children();
        assert_eq!(
            out,
            format!(
                "<div data-rweb-node=\"{root}\" class=\"rweb-box\" \
                 style=\"display:flex;flex-direction:column;gap:8px;\" \
                 data-rweb-id=\"{a}\" role=\"button\" tabindex=\"0\" aria-label=\"{a}\">\
                 {t}<div data-rweb-node=\"{k}\" class=\"rweb-box\">plain</div></div>",
                a = "&lt;/div&gt;&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt;&#39; &#96; &amp; \u{FFFD} &lt;!-- ]]&gt;",
                t = "&lt;/div&gt;&lt;script&gt;alert(\"x\")&lt;/script&gt;' ` &amp; \u{FFFD} &lt;!-- ]]&gt;",
                k = kids[1],
            )
        );
        // Nothing the page wrote became markup: the only tags are this module's.
        assert_eq!(out.matches('<').count(), 4, "{out}");
        assert!(!out.contains("javascript"), "{out}");
        assert_eq!(tree(&Tree::new()), "");
    }

    #[test]
    fn a_deep_tree_is_written_without_recursion() {
        let mut desc = Desc::text("bottom");
        let depth = Limits::DEFAULT.max_depth - 1;
        for _ in 0..depth {
            desc = Desc::boxed(Props::new(), vec![desc]);
        }
        let out = tree(&tree_of(&desc));
        assert_eq!(out.matches("<div ").count(), depth);
        assert_eq!(out.matches("</div>").count(), depth);
        assert!(out.contains(">bottom</"));
    }
}
