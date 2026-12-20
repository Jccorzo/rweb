//! What a node of an interactive page's view tree (`docs/VIEW.md`) is in the DOM, and which
//! DOM calls replay an accepted batch ([`replay`]).
//!
//! A node that draws a box is a `div`; a node that draws text is a text node (never markup); an
//! element the shell does not know and has no fallback for is a `div` with `display:contents`,
//! so its children stand in its place. Attributes come from a fixed list, each one function of
//! the node's properties ([`attrs`]), with values the page cannot turn into markup or URLs:
//! `class` (`rweb-box`, `rweb-error` for an alert, `rweb-unknown`), `style` (only declarations
//! [`css`] writes; colors only in hex form), `data-rweb-id` (the author's id), `role`,
//! `tabindex="0"` on a node with a click handler (so it is reachable from the keyboard) and
//! `aria-label`. The mount also gives every element `data-rweb-node`, its node id, which clicks
//! carry back.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use rweb_view::vocab::{Align, Cursor, Flow, Justify, Prop, Role};
use rweb_view::{Applied, Color, Element, Length, Node, NodeId, Op, PropEntry, Props, Tree};

use crate::mount::Mount;

/// The attributes [`attrs`] may give an element, in the order it gives them.
pub const ATTRIBUTES: [&str; 6] = [
    "class",
    "style",
    "data-rweb-id",
    "role",
    "tabindex",
    "aria-label",
];

/// The attributes of the element for `node`, in [`ATTRIBUTES`] order (`None` for a node that
/// is a text node).
pub fn attrs(node: &Node) -> Option<Vec<(&'static str, String)>> {
    match node.kind().drawn() {
        Some(Element::Text) => None,
        None => Some(vec![
            ("class", "rweb-unknown".to_owned()),
            ("style", "display:contents;".to_owned()),
        ]),
        Some(Element::Box) => Some(box_attrs(node.props())),
    }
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
    out
}

/// The attributes a change to property `prop` can change.
fn affected(prop: Prop) -> &'static [&'static str] {
    match prop {
        Prop::Key => &["data-rweb-id"],
        Prop::Label => &["aria-label"],
        Prop::Role => &["class", "role"],
        Prop::Clickable => &["class", "role", "tabindex"],
        _ => &["style"],
    }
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

/// Replays `applied`, a batch `tree` accepted (and now shows), on `mount`: what changes in the
/// DOM. A snapshot starts from an empty page area. Structure is replayed in order (create,
/// insert, remove, root); a node created in the batch gets its final attributes and text at
/// once; a node that was there before gets only the attributes its changed properties affect,
/// and its final text, once each. The removed nodes' ids are forgotten last.
pub fn replay(mount: &mut dyn Mount, tree: &Tree, applied: &Applied, snapshot: bool) {
    if snapshot {
        mount.reset();
    }
    let mut created = BTreeSet::new();
    let mut changed: BTreeMap<NodeId, BTreeSet<&'static str>> = BTreeMap::new();
    let mut texts = BTreeSet::new();
    for op in &applied.ops {
        match op {
            Op::Create { id, .. } => {
                let Some(node) = tree.get(*id) else { continue };
                created.insert(*id);
                match attrs(node) {
                    None => mount.create_text(*id, node.text().unwrap_or("")),
                    Some(attrs) => {
                        mount.create_element(*id);
                        for (name, value) in attrs {
                            mount.set_attribute(*id, name, &value);
                        }
                    }
                }
            }
            Op::Set { id, props } => {
                let names = changed.entry(*id).or_default();
                for p in props {
                    let prop = match p {
                        PropEntry::Value(prop, _) => Some(*prop),
                        PropEntry::Raw { tag, .. } => Prop::from_tag(*tag),
                    };
                    names.extend(prop.map_or(&[][..], affected));
                }
            }
            Op::Clear { id, tags } => {
                let names = changed.entry(*id).or_default();
                for tag in tags {
                    names.extend(Prop::from_tag(*tag).map_or(&[][..], affected));
                }
            }
            Op::Text { id, .. } => {
                texts.insert(*id);
            }
            Op::Insert {
                parent,
                index,
                child,
            } => mount.insert(*parent, *index as usize, *child),
            Op::Remove { id } => mount.remove(*id),
            Op::Root { id } => mount.set_root(*id),
            Op::Unknown { .. } => {}
        }
    }
    for (id, names) in changed {
        if created.contains(&id) {
            continue;
        }
        let Some(attrs) = tree.get(id).and_then(attrs) else {
            continue;
        };
        for name in ATTRIBUTES.iter().filter(|n| names.contains(*n)) {
            match attrs.iter().find(|(n, _)| n == name) {
                Some((_, value)) => mount.set_attribute(id, name, value),
                None => mount.remove_attribute(id, name),
            }
        }
    }
    for id in texts {
        if created.contains(&id) {
            continue;
        }
        if let Some(t) = tree.get(id).and_then(Node::text) {
            mount.set_text(id, t);
        }
    }
    if !applied.removed.is_empty() {
        mount.forget(&applied.removed);
    }
}

/// A DOM node, as plain data: what [`alert`] builds, and what a test mount holds.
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
    /// Its tag: always `div`.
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

/// A `role="alert"` element with `message`.
pub fn alert(message: &str) -> DomNode {
    DomNode::Element(DomElement {
        tag: "div",
        attrs: vec![("class", "rweb-error".into()), ("role", "alert".into())],
        children: vec![DomNode::Text(message.to_owned())],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rweb_view::style::{box_props, element_props};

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
        attrs(t.get(t.root().unwrap()).unwrap()).unwrap()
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
