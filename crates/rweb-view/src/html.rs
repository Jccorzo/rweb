//! What a node of a view tree is in HTML, defined once: the wasm shell builds the DOM from it
//! one call at a time, and a server writes a page's first frame as HTML from it, so the two
//! are the same elements with the same attributes.
//!
//! A node that draws a box is a `div` ([`TAG`]); a node that draws text is text (never
//! markup); an element this definition does not know and has no fallback for is a `div` with
//! `display:contents`, so its children stand in its place. Attributes come from a fixed list
//! ([`ATTRIBUTES`]), each one function of the node's properties ([`attrs`]), with values the
//! page cannot turn into markup or URLs: `class` (`rweb-box`, `rweb-error` for an alert,
//! `rweb-unknown`), `style` (only declarations [`css`] writes; colors only in hex form),
//! `data-rweb-id` (the author's id), `role`, `tabindex="0"` on a node with a click handler (so
//! it is reachable from the keyboard) and `aria-label`. Every element also has
//! [`NODE_ATTRIBUTE`], its node id, first.
//!
//! [`tree`] writes a whole tree as HTML. Escaping is its job, and every value goes through
//! [`escape_text`] or [`escape_attribute`] for the position it lands in. It walks the tree
//! without recursion, so a deep tree cannot exhaust the stack.

use std::fmt::Write as _;

use crate::vocab::{Align, Cursor, Element, Flow, Justify, Prop, Role};
use crate::{Color, Length, Node, NodeId, Props, Tree};

/// The tag of every element.
pub const TAG: &str = "div";

/// The attribute holding an element's node id, which clicks carry back.
pub const NODE_ATTRIBUTE: &str = "data-rweb-node";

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
/// is text). [`NODE_ATTRIBUTE`] is not among them: it is the node's id, not a property.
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
pub fn affected(prop: Prop) -> &'static [&'static str] {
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

/// Writes the start tag of an element with `attrs`, in order. Names are written as given
/// (they come from this module's fixed lists); values are escaped.
pub fn start_tag<'a>(out: &mut String, attrs: impl IntoIterator<Item = (&'a str, &'a str)>) {
    out.push('<');
    out.push_str(TAG);
    for (name, value) in attrs {
        let _ = write!(out, " {name}=\"{}\"", escape_attribute(value));
    }
    out.push('>');
}

/// Writes the end tag of an element.
pub fn end_tag(out: &mut String) {
    out.push_str("</");
    out.push_str(TAG);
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
    // Elements opened and not yet closed, with their depths.
    let mut open: Vec<usize> = Vec::new();
    for (id, node, depth) in tree.walk() {
        while open.last().is_some_and(|d| *d >= depth) {
            open.pop();
            end_tag(&mut out);
        }
        match attrs(node) {
            None => text(&mut out, node.text().unwrap_or("")),
            Some(attrs) => {
                start(&mut out, id, &attrs);
                open.push(depth);
            }
        }
    }
    for _ in open {
        end_tag(&mut out);
    }
    out
}

fn start(out: &mut String, id: NodeId, attrs: &[(&'static str, String)]) {
    let id = id.to_string();
    start_tag(
        out,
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
