//! Which DOM calls replay an accepted batch of an interactive page's view tree
//! (`docs/VIEW.md`) ([`replay`]), and which DOM nodes the server's HTML of a frame holds for
//! its nodes ([`adoption`]).
//!
//! What a node is in the DOM (its element, attributes and style) is not defined here but in
//! [`rweb_view::html`] ([`html::shape`]), which a server also writes a page's first frame as
//! HTML from, so the server's HTML and the shell's DOM are the same elements. The shell owns
//! the replay: a snapshot builds the elements, a patch changes only what it touched, and the
//! mount gives every element [`html::NODE_ATTRIBUTE`], its node id, which events carry back.
//!
//! A control's element is the platform's own (`input`, `textarea`, `select`, `button`,
//! `form`, a `label` led by an `input`): its attributes are what the page wrote, and what the
//! user changed since lives in the element's properties (`value`, `checked`), which the replay
//! does not touch. The shell sets those from the user's side of the controls
//! ([`rweb_view::Controls`]) where a write applied ([`replay`]'s result).
//!
//! A link is an `a` with its `href`, and an image an `img` with its `src`: the browser follows
//! the one and loads the other by itself, as in a page without the shell.

use std::collections::{BTreeMap, BTreeSet};

use rweb_view::html::{self, INNER_ATTRIBUTES, Shape, TextAt};
use rweb_view::vocab::{Element, Prop};
use rweb_view::{Applied, NodeId, NodeKind, Op, PropEntry, Tree};

use crate::mount::Mount;

pub use rweb_view::html::{ATTRIBUTES, LEAD_ATTRIBUTES, attrs, css, shape};

/// Whether a node of `kind` holds options: a change to its `value` or `disabled` changes its
/// options' attributes.
fn is_list(kind: NodeKind) -> bool {
    matches!(kind, NodeKind::Known(Element::RadioGroup | Element::Select))
}

/// Whether node `id` is a `list`, whose rows say how many rows it has in all.
fn holds_rows(tree: &Tree, id: NodeId) -> bool {
    tree.get(id).and_then(|n| n.kind().drawn()) == Some(Element::List)
}

/// The nodes whose elements may be others once property `prop` of node `id` changed.
fn retags(tree: &Tree, id: NodeId, prop: Option<Prop>) -> Vec<NodeId> {
    match prop {
        Some(prop) if html::retags(prop) => vec![id],
        Some(prop) if html::retags_children(prop) => {
            tree.get(id).map_or(Vec::new(), |n| n.children().to_vec())
        }
        _ => Vec::new(),
    }
}

/// The DOM index of view child `index` of `parent`: after its lead element, if it has one.
fn dom_index(tree: &Tree, parent: NodeId, index: usize) -> usize {
    index + shape(tree, parent).map_or(0, |s| s.offset())
}

/// Writes every attribute of `shape` on `id`'s element, and its lead's and inner element's, as a
/// node created now.
fn create(mount: &mut dyn Mount, tree: &Tree, id: NodeId, shape: &Shape) {
    mount.create_element(id, shape.tag);
    for (name, value) in &shape.attrs {
        mount.set_attribute(id, name, value);
    }
    if let Some(lead) = &shape.lead {
        mount.set_lead(id, lead);
    }
    if let Some(inner) = &shape.inner {
        mount.set_inner(id, inner);
    }
    if shape.text == Some(TextAt::Child) {
        mount.set_text(id, tree.get(id).and_then(|n| n.text()).unwrap_or(""));
    }
}

/// Puts a new element, of `shape`'s tag, in the place of node `id`'s: with its attributes, and
/// around the DOM nodes of its children, which stay the same nodes.
fn replace(mount: &mut dyn Mount, tree: &Tree, id: NodeId, shape: &Shape) {
    let Some(node) = tree.get(id) else { return };
    mount.remove(id);
    create(mount, tree, id, shape);
    for (i, c) in node.children().iter().enumerate() {
        mount.insert(id, i + shape.offset(), *c);
    }
    match node.parent() {
        Some(parent) => {
            let siblings = tree.get(parent).map_or(&[][..], |p| p.children());
            if let Some(i) = siblings.iter().position(|c| *c == id) {
                mount.insert(parent, dom_index(tree, parent, i), id);
            }
        }
        None => mount.set_root(id),
    }
}

/// Replays `applied`, a batch `tree` accepted (and now shows), on `mount`: what changes in the
/// DOM. A snapshot starts from an empty page area. Structure is replayed in order (create,
/// insert, remove, root); a node created in the batch gets its final attributes, lead and text
/// at once; a node that was there before gets only the attributes its changed properties
/// affect, its lead's and inner element's attributes when they may have changed, and its final
/// text, once each. A single-line input's text is its `value` attribute, an image's its `alt`. A
/// node whose element is another one now (a heading's level changed, a row became its table's
/// header, a paragraph moved into a figure) gets a new element around the same children. The
/// removed nodes' ids are forgotten last.
///
/// Returns the controls whose elements' live state the batch may have moved: those it wrote,
/// whatever became of the write (a browser selects an option whose `selected` attribute
/// appears, also for a write that came too late), and the lists that got options; for a
/// snapshot replayed from scratch, every control. The caller sets it from the one place that
/// says what a control shows ([`rweb_view::Controls::shown`]).
pub fn replay(
    mount: &mut dyn Mount,
    tree: &Tree,
    applied: &Applied,
    snapshot: bool,
) -> Vec<NodeId> {
    if snapshot {
        mount.reset();
    }
    let mut created = BTreeSet::new();
    let mut changed: BTreeMap<NodeId, BTreeSet<&'static str>> = BTreeMap::new();
    let mut texts = BTreeSet::new();
    // The nodes whose elements may be others now.
    let mut retagged = BTreeSet::new();
    let mut counted = BTreeSet::new();
    let mut touched: BTreeSet<NodeId> = applied.writes.iter().map(|(id, _)| *id).collect();
    for op in &applied.ops {
        match op {
            Op::Create { id, .. } => {
                let Some(node) = tree.get(*id) else { continue };
                created.insert(*id);
                match shape(tree, *id) {
                    None => mount.create_text(*id, node.text().unwrap_or("")),
                    Some(s) => create(mount, tree, *id, &s),
                }
            }
            Op::Set { id, props } => {
                let names = changed.entry(*id).or_default();
                for p in props {
                    let prop = match p {
                        PropEntry::Value(prop, _) => Some(*prop),
                        PropEntry::Raw { tag, .. } => Prop::from_tag(*tag),
                    };
                    names.extend(prop.map_or(&[][..], html::affected));
                    retagged.extend(retags(tree, *id, prop));
                    if prop == Some(Prop::TotalRows) {
                        counted.insert(*id);
                    }
                }
            }
            Op::Clear { id, tags } => {
                let names = changed.entry(*id).or_default();
                for tag in tags {
                    let prop = Prop::from_tag(*tag);
                    names.extend(prop.map_or(&[][..], html::affected));
                    retagged.extend(retags(tree, *id, prop));
                    if prop == Some(Prop::TotalRows) {
                        counted.insert(*id);
                    }
                }
            }
            Op::Text { id, .. } => {
                texts.insert(*id);
            }
            Op::Insert {
                parent,
                index,
                child,
            } => {
                mount.insert(*parent, dom_index(tree, *parent, *index as usize), *child);
                // An option's lead names its group: it may have moved to another.
                changed.entry(*child).or_default().insert("name");
                let kind = tree.get(*child).map(|n| n.kind());
                if kind.is_some_and(|k| html::tag_by_parent(k.drawn())) {
                    retagged.insert(*child);
                }
                if holds_rows(tree, *parent) {
                    changed.entry(*child).or_default().insert("aria-setsize");
                }
                if tree.get(*parent).is_some_and(|n| is_list(n.kind())) {
                    touched.insert(*parent);
                }
            }
            Op::Remove { id } => mount.remove(*id),
            Op::Root { id } => mount.set_root(*id),
            // A use of a template was written out before the tree took it: it is the operations above.
            Op::Template { .. } | Op::UseTemplate(_) | Op::Unknown { .. } => {}
        }
    }
    for list in counted.iter().filter(|id| holds_rows(tree, **id)) {
        for row in tree.get(*list).map_or(&[][..], |n| n.children()) {
            changed.entry(*row).or_default().insert("aria-setsize");
        }
    }
    // A list's options show its value and its `disabled`.
    let lists: Vec<NodeId> = changed
        .iter()
        .filter(|(id, names)| {
            tree.get(**id).is_some_and(|n| is_list(n.kind()))
                && names
                    .iter()
                    .any(|n| ["value", "selected", "disabled"].contains(n))
        })
        .map(|(id, _)| *id)
        .collect();
    for list in lists {
        let options = tree.get(list).map_or(&[][..], |n| n.children());
        for o in options {
            changed
                .entry(*o)
                .or_default()
                .extend(["selected", "disabled", "checked"]);
        }
    }
    for id in &texts {
        // A single-line input's text is an attribute, and so is an image's.
        let name = match shape(tree, *id).and_then(|s| s.text) {
            Some(TextAt::Value) => "value",
            Some(TextAt::Alt) => "alt",
            Some(TextAt::Child) | None => continue,
        };
        changed.entry(*id).or_default().insert(name);
    }
    let mut replaced = BTreeSet::new();
    for id in retagged {
        if !created.contains(&id)
            && let Some(s) = shape(tree, id)
            && !mount.is_a(id, s.tag)
        {
            replace(mount, tree, id, &s);
            replaced.insert(id);
        }
    }
    for (id, names) in changed {
        if created.contains(&id) || replaced.contains(&id) {
            continue;
        }
        let Some(s) = shape(tree, id) else {
            continue;
        };
        for name in ATTRIBUTES.iter().filter(|n| names.contains(*n)) {
            match s.attrs.iter().find(|(n, _)| n == name) {
                Some((_, value)) => mount.set_attribute(id, name, value),
                None => mount.remove_attribute(id, name),
            }
        }
        if let Some(lead) = &s.lead
            && LEAD_ATTRIBUTES.iter().any(|n| names.contains(n))
        {
            mount.set_lead(id, lead);
        }
        if let Some(inner) = &s.inner
            && INNER_ATTRIBUTES.iter().any(|n| names.contains(n))
        {
            mount.set_inner(id, inner);
        }
    }
    for id in texts {
        if created.contains(&id) || replaced.contains(&id) {
            continue;
        }
        let Some(node) = tree.get(id) else { continue };
        match shape(tree, id) {
            None => mount.set_text(id, node.text().unwrap_or("")),
            Some(s) if s.text == Some(TextAt::Child) => {
                mount.set_text(id, node.text().unwrap_or(""))
            }
            Some(_) => {}
        }
    }
    if !applied.removed.is_empty() {
        mount.forget(&applied.removed);
    }
    if snapshot {
        return tree
            .walk()
            .filter(|(_, n, _)| rweb_view::ControlKind::of(n.kind()).is_some())
            .map(|(id, _, _)| id)
            .collect();
    }
    touched.into_iter().collect()
}

/// A DOM node, as plain data, as a test mount may hold it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DomNode {
    /// An element.
    Element(DomElement),
    /// A text node.
    Text(String),
}

/// An element, as plain data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DomElement {
    /// Its tag.
    pub tag: &'static str,
    /// Its attributes, in the order they were set.
    pub attrs: Vec<(&'static str, String)>,
    /// Its children.
    pub children: Vec<DomNode>,
}

impl DomElement {
    /// The value of attribute `name`.
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }
}

impl DomNode {
    /// The element with `data-rweb-id` `id`, depth first.
    pub fn find(&self, id: &str) -> Option<&DomElement> {
        match self {
            Self::Element(e) => {
                if e.attr("data-rweb-id") == Some(id) {
                    return Some(e);
                }
                e.children.iter().find_map(|c| c.find(id))
            }
            Self::Text(_) => None,
        }
    }

    /// Its HTML, written with [`rweb_view::html`]'s writer: for a node the shell built from a
    /// view tree, what the server writes for that tree ([`html::tree`]).
    pub fn html(&self) -> String {
        let mut out = String::new();
        self.write_html(&mut out);
        out
    }

    fn write_html(&self, out: &mut String) {
        match self {
            Self::Text(t) => html::text(out, t),
            Self::Element(e) => {
                html::start_tag_named(out, e.tag, e.attrs.iter().map(|(n, v)| (*n, v.as_str())));
                if html::is_void(e.tag) {
                    return;
                }
                for c in &e.children {
                    c.write_html(out);
                }
                html::end_tag_named(out, e.tag);
            }
        }
    }

    /// All text, depth first, joined with spaces.
    pub fn text(&self) -> String {
        let mut out = Vec::new();
        self.collect_text(&mut out);
        out.join(" ")
    }

    fn collect_text(&self, out: &mut Vec<String>) {
        match self {
            Self::Element(e) => e.children.iter().for_each(|c| c.collect_text(out)),
            Self::Text(t) => out.push(t.clone()),
        }
    }
}

/// What a DOM node is, as [`adoption`] reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DomItem {
    /// An element, with its [`html::NODE_ATTRIBUTE`] if it has one.
    Element(Option<String>),
    /// A text node, with its text.
    Text(String),
    /// Anything else (a comment).
    Other,
}

/// What [`adoption`] reads of a DOM.
pub trait DomRead {
    /// A DOM node.
    type Node: Clone;
    /// Its children, in order.
    fn children(&self, node: &Self::Node) -> Vec<Self::Node>;
    /// What it is.
    fn item(&self, node: &Self::Node) -> DomItem;
}

/// The server's DOM of a frame, node by node ([`adoption`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adoption<N> {
    /// The DOM node each view node has.
    pub bound: Vec<(NodeId, N)>,
    /// The empty texts, which HTML has no way to write: in no DOM an HTML parser builds. In the
    /// order [`fill`] inserts them.
    pub empty: Vec<NodeId>,
}

/// Creates the empty texts an [`Adoption`] found missing, each at its place, once `mount` holds
/// the rest: they show nothing, and later writes find them.
pub fn fill(mount: &mut dyn Mount, tree: &Tree, empty: &[NodeId]) {
    for id in empty {
        let Some(parent) = tree.get(*id).and_then(|n| n.parent()) else {
            continue;
        };
        let children = tree.get(parent).map_or(&[][..], |p| p.children());
        let Some(index) = children.iter().position(|c| c == id) else {
            continue;
        };
        mount.create_text(*id, "");
        mount.insert(parent, dom_index(tree, parent, index), *id);
    }
}

/// The DOM node for each node of `tree` under `main` (the page's content area), if the DOM there
/// is exactly what [`html::tree`] writes for `tree` as an HTML parser builds it: `main` holds
/// the root's node and nothing else but white space; each element has the node's id in
/// [`html::NODE_ATTRIBUTE`]; a control led by an `input` has that lead first (an element
/// without a node id), and an element with an inner one holds that alone (without a node id
/// either), which holds the rest; then an element has exactly one child per child node, in order, or,
/// for a node whose text is a child ([`TextAt::Child`]), that text (none when it is empty),
/// or nothing, for a single-line input or an image; each text node has exactly the node's text, and an
/// empty text no DOM node ([`Adoption::empty`]). `None` otherwise: adjacent texts the parser
/// merged, a character it replaced (`\0`, `\r`), a node a script added or changed. Only the
/// structure is read: the attributes are the server's, written from the same frame. Walked
/// without recursion.
pub fn adoption<D: DomRead>(dom: &D, main: &D::Node, tree: &Tree) -> Option<Adoption<D::Node>> {
    let root = tree.root()?;
    let mut top = dom
        .children(main)
        .into_iter()
        .filter(|c| match dom.item(c) {
            DomItem::Text(t) => !t.chars().all(|c| c.is_ascii_whitespace()),
            _ => true,
        });
    let first = top.next()?;
    if top.next().is_some() {
        return None;
    }
    let mut bound = Vec::new();
    let mut empty = Vec::new();
    let mut stack = vec![(root, first)];
    while let Some((id, node)) = stack.pop() {
        let view = tree.get(id)?;
        match (shape(tree, id), dom.item(&node)) {
            (None, DomItem::Text(t)) if Some(t.as_str()) == view.text() => {}
            (Some(s), DomItem::Element(Some(attr))) if attr == id.to_string() => {
                let mut children = dom.children(&node).into_iter();
                if s.lead.is_some() && dom.item(&children.next()?) != DomItem::Element(None) {
                    return None;
                }
                let mut children: Vec<D::Node> = children.collect();
                if s.inner.is_some() {
                    let [inner] = children.as_slice() else {
                        return None;
                    };
                    if dom.item(inner) != DomItem::Element(None) {
                        return None;
                    }
                    children = dom.children(inner);
                }
                match s.text {
                    Some(TextAt::Value | TextAt::Alt) => {
                        if !children.is_empty() {
                            return None;
                        }
                    }
                    Some(TextAt::Child) => {
                        let text = view.text().unwrap_or("");
                        let ok = match children.as_slice() {
                            [] => text.is_empty(),
                            [one] => {
                                dom.item(one) == DomItem::Text(text.to_owned()) && !text.is_empty()
                            }
                            _ => false,
                        };
                        if !ok {
                            return None;
                        }
                    }
                    None => {
                        let mut written = Vec::with_capacity(children.len());
                        for c in view.children() {
                            let n = tree.get(*c)?;
                            if shape(tree, *c).is_none() && n.text() == Some("") {
                                empty.push(*c);
                            } else {
                                written.push(*c);
                            }
                        }
                        if children.len() != written.len() {
                            return None;
                        }
                        stack.extend(written.into_iter().zip(children).rev());
                    }
                }
            }
            _ => return None,
        }
        bound.push((id, node));
    }
    Some(Adoption { bound, empty })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rweb_view::Props;
    use rweb_view::style::{box_props, element_props};
    use rweb_view::vocab::Role;

    fn declarations(css: &str) -> BTreeSet<&str> {
        css.split_terminator(';').collect()
    }

    /// Every style method on a box, and the CSS the shell wrote for it before it drew from the
    /// view tree: the same declarations (now in the properties' order, not the calls'), except
    /// the fixes listed after the table.
    #[test]
    fn the_css_of_each_style_method_is_what_it_was() {
        let table: &[(&str, &[&str], &str)] = &[
            ("div", &[], ""),
            (
                "h_flex",
                &[],
                "display:flex;flex-direction:row;align-items:center;",
            ),
            ("v_flex", &[], "display:flex;flex-direction:column;"),
            (
                "h_flex",
                &["gap_2", "p_4"],
                "display:flex;flex-direction:row;align-items:center;gap:8px;padding:16px;",
            ),
            ("div", &["p_1"], "padding:4px;"),
            ("div", &["p_2"], "padding:8px;"),
            ("div", &["p_4"], "padding:16px;"),
            ("div", &["px_2"], "padding-left:8px;padding-right:8px;"),
            ("div", &["py_1"], "padding-top:4px;padding-bottom:4px;"),
            ("div", &["gap_1"], "gap:4px;"),
            ("div", &["gap_2"], "gap:8px;"),
            ("div", &["gap_4"], "gap:16px;"),
            (
                "div",
                &["flex", "flex_col"],
                "display:flex;flex-direction:column;",
            ),
            ("div", &["flex_1"], "flex:1 1 0%;"),
            ("div", &["size_full"], "width:100%;height:100%;"),
            ("div", &["w_full"], "width:100%;"),
            ("div", &["h_full"], "height:100%;"),
            ("div", &["items_center"], "align-items:center;"),
            (
                "div",
                &["justify_between"],
                "justify-content:space-between;",
            ),
            ("div", &["justify_center"], "justify-content:center;"),
            ("div", &["text_sm"], "font-size:14px;"),
            ("div", &["text_lg"], "font-size:18px;"),
            ("div", &["text_xl"], "font-size:20px;"),
            ("div", &["font_bold"], "font-weight:700;"),
            ("div", &["border_1"], "border-width:1px;border-style:solid;"),
            ("div", &["rounded_md"], "border-radius:6px;"),
            ("div", &["cursor_pointer"], "cursor:pointer;"),
            (
                "div",
                &["bg(#FF0000)", "text_color(3355443)"],
                "background-color:#ff0000;color:#333333;",
            ),
            ("div", &["bg(#11223344)"], "background-color:#11223344;"),
            (
                "v_flex",
                &["gap_2"],
                "display:flex;flex-direction:column;gap:8px;",
            ),
        ];
        for (kind, styles, before) in table {
            let now = css(&box_props(kind, styles));
            assert_eq!(
                declarations(&now),
                declarations(before),
                "{kind} {styles:?}"
            );
        }
        // The fixes: `flex` alone was `display:flex` without a direction (a row either way);
        // `flex_col` and `flex_row` alone set a direction without `display:flex`, which the
        // desktop browser lays out as flex; a short color is written whole.
        for (styles, before, now) in [
            (
                &["flex"][..],
                "display:flex;",
                "display:flex;flex-direction:row;",
            ),
            (
                &["flex_col"][..],
                "flex-direction:column;",
                "display:flex;flex-direction:column;",
            ),
            (
                &["flex_row"][..],
                "flex-direction:row;",
                "display:flex;flex-direction:row;",
            ),
            (
                &["border_color(#abc)"][..],
                "border-color:#abc;",
                "border-color:#aabbcc;",
            ),
        ] {
            assert_eq!(
                css(&box_props("div", styles)),
                now,
                "{styles:?} was {before}"
            );
        }
        // The order is the properties'.
        assert_eq!(
            css(&box_props("h_flex", &["gap_2", "p_4"])),
            "display:flex;flex-direction:row;padding:16px;gap:8px;align-items:center;"
        );
        for hostile in [
            "bg(red;position:fixed)",
            "bg(url(javascript:1))",
            "position:fixed",
            "text_color(#fff\"onload=\")",
        ] {
            assert_eq!(css(&box_props("div", &[hostile])), "", "{hostile}");
        }
    }

    fn node_attrs(props: Props) -> Vec<(&'static str, String)> {
        let mut t = Tree::new();
        let mut p = rweb_view::Producer::new(rweb_view::Limits::DEFAULT);
        p.render(&rweb_view::Desc::boxed(props, vec![])).unwrap();
        t.apply_snapshot_ops(&p.tree().snapshot_ops(), &rweb_view::Limits::DEFAULT)
            .unwrap();
        attrs(&t, t.root().unwrap()).unwrap()
    }

    #[test]
    fn attributes_come_from_the_properties_in_a_fixed_order() {
        assert_eq!(
            node_attrs(element_props(
                "div",
                &["cursor_pointer"],
                Some("go\" onclick=\"x"),
                Some("Go now"),
                true
            )),
            [
                ("class", "rweb-box".to_owned()),
                ("style", "cursor:pointer;".to_owned()),
                ("data-rweb-id", "go\" onclick=\"x".to_owned()),
                ("role", "button".to_owned()),
                ("tabindex", "0".to_owned()),
                ("aria-label", "Go now".to_owned()),
            ]
        );
        assert_eq!(
            node_attrs(element_props::<&str>("div", &[], Some("n"), None, false)),
            [
                ("class", "rweb-box".to_owned()),
                ("data-rweb-id", "n".to_owned()),
            ]
        );
        let mut alert = Props::new();
        alert.set_role(Role::Alert);
        assert_eq!(
            node_attrs(alert),
            [
                ("class", "rweb-error".to_owned()),
                ("role", "alert".to_owned()),
            ]
        );
    }
}
