//! What an interactive page's element tree becomes in the DOM, as plain data: the entry module
//! builds exactly this with the browser's DOM calls, and tests read it natively.
//!
//! Every node is a `div` or a text node. Text is always a text node (never markup). Attributes
//! come from a fixed list, with values the page cannot turn into markup or URLs: `class` (the
//! node kind, `rweb-div`, `rweb-h-flex` or `rweb-v-flex`), `style` (only declarations this
//! module writes, from the style methods the tree recorded; colors only in hex form),
//! `data-rweb-id`, `aria-label`, and `role="button"` with `tabindex="0"` on nodes with a click
//! handler, so they are reachable from the keyboard. Unknown style methods are left out.
//!
//! The description is bounded: nodes nested deeper than [`MAX_DEPTH`] or past [`MAX_NODES`]
//! become one `role="alert"` node saying so, so a hostile page cannot exhaust the stack or the
//! DOM.

use rweb_runtime::tree::{TreeElement, TreeNode};

/// The deepest nesting described.
pub const MAX_DEPTH: usize = 256;
/// The most nodes described.
pub const MAX_NODES: usize = 50_000;

/// A DOM node to build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DomNode {
    /// An element.
    Element(DomElement),
    /// A text node.
    Text(String),
}

/// An element to build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DomElement {
    /// Its tag: always `div`.
    pub tag: &'static str,
    /// Its attributes, in this order.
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

/// The DOM for `root`.
pub fn describe(root: &TreeElement) -> DomNode {
    let mut budget = MAX_NODES;
    let mut children = Vec::new();
    element(root, 0, &mut budget, &mut children);
    match children.len() {
        1 => children.pop().unwrap_or(DomNode::Text(String::new())),
        _ => DomNode::Element(DomElement {
            tag: "div",
            attrs: vec![("class", "rweb-div".into())],
            children,
        }),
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

fn element(el: &TreeElement, depth: usize, budget: &mut usize, out: &mut Vec<DomNode>) {
    if *budget == 0 {
        return;
    }
    match el {
        TreeElement::Empty => {}
        TreeElement::Text(t) => {
            *budget -= 1;
            out.push(DomNode::Text(t.clone()));
        }
        TreeElement::Error(m) => {
            *budget -= 1;
            out.push(alert(m));
        }
        TreeElement::Node(n) => {
            *budget -= 1;
            if depth >= MAX_DEPTH {
                out.push(alert(&format!(
                    "the page is nested deeper than {MAX_DEPTH} elements"
                )));
                return;
            }
            let mut children = Vec::new();
            for c in &n.children {
                if *budget == 0 {
                    children.push(alert(&format!(
                        "the page has more than {MAX_NODES} elements"
                    )));
                    break;
                }
                element(c, depth + 1, budget, &mut children);
            }
            out.push(DomNode::Element(DomElement {
                tag: "div",
                attrs: attrs(n),
                children,
            }));
        }
    }
}

fn attrs(n: &TreeNode) -> Vec<(&'static str, String)> {
    let mut attrs = vec![(
        "class",
        match n.kind {
            "h_flex" => "rweb-h-flex",
            "v_flex" => "rweb-v-flex",
            _ => "rweb-div",
        }
        .to_owned(),
    )];
    let style = style(n.kind, &n.styles);
    if !style.is_empty() {
        attrs.push(("style", style));
    }
    if let Some(id) = &n.id {
        attrs.push(("data-rweb-id", id.clone()));
    }
    if n.on_click.is_some() {
        attrs.push(("role", "button".into()));
        attrs.push(("tabindex", "0".into()));
    }
    if let Some(label) = &n.label {
        attrs.push(("aria-label", label.clone()));
    }
    attrs
}

/// The inline style of a node of `kind` with style methods `styles` (as the tree records them:
/// `p_2`, `bg(#ff0000)`).
pub fn style(kind: &str, styles: &[String]) -> String {
    let mut out = String::new();
    match kind {
        "h_flex" => out.push_str("display:flex;flex-direction:row;align-items:center;"),
        "v_flex" => out.push_str("display:flex;flex-direction:column;"),
        _ => {}
    }
    for s in styles {
        let (name, arg) = match s.split_once('(') {
            Some((name, rest)) => (name, rest.strip_suffix(')')),
            None => (s.as_str(), None),
        };
        let decl: Option<String> = match (name, arg) {
            ("bg", Some(c)) => color(c).map(|c| format!("background-color:{c};")),
            ("text_color", Some(c)) => color(c).map(|c| format!("color:{c};")),
            ("border_color", Some(c)) => color(c).map(|c| format!("border-color:{c};")),
            (name, None) => fixed(name).map(str::to_owned),
            _ => None,
        };
        if let Some(d) = decl {
            out.push_str(&d);
        }
    }
    out
}

/// The declarations of a style method without arguments (GPUI's sizes: one unit is 4px).
fn fixed(name: &str) -> Option<&'static str> {
    Some(match name {
        "p_1" => "padding:4px;",
        "p_2" => "padding:8px;",
        "p_4" => "padding:16px;",
        "px_2" => "padding-left:8px;padding-right:8px;",
        "py_1" => "padding-top:4px;padding-bottom:4px;",
        "gap_1" => "gap:4px;",
        "gap_2" => "gap:8px;",
        "gap_4" => "gap:16px;",
        "flex" => "display:flex;",
        "flex_col" => "flex-direction:column;",
        "flex_row" => "flex-direction:row;",
        "flex_1" => "flex:1 1 0%;",
        "size_full" => "width:100%;height:100%;",
        "w_full" => "width:100%;",
        "h_full" => "height:100%;",
        "items_center" => "align-items:center;",
        "justify_between" => "justify-content:space-between;",
        "justify_center" => "justify-content:center;",
        "text_sm" => "font-size:14px;",
        "text_lg" => "font-size:18px;",
        "text_xl" => "font-size:20px;",
        "font_bold" => "font-weight:700;",
        "border_1" => "border-width:1px;border-style:solid;",
        "rounded_md" => "border-radius:6px;",
        "cursor_pointer" => "cursor:pointer;",
        _ => return None,
    })
}

/// A color argument as CSS: `#rgb`, `#rrggbb` or `#rrggbbaa` as written, or a whole number
/// `0xRRGGBB` (as `rgb(0x336699)`'s argument prints) as `#rrggbb`. Anything else is `None`.
fn color(arg: &str) -> Option<String> {
    let arg = arg.trim();
    if let Some(hex) = arg.strip_prefix('#') {
        return (matches!(hex.len(), 3 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| format!("#{}", hex.to_ascii_lowercase()));
    }
    let n: u32 = arg.parse().ok()?;
    (n <= 0xff_ffff).then(|| format!("#{n:06x}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    fn node(kind: &'static str, styles: &[&str], children: Vec<TreeElement>) -> TreeNode {
        TreeNode {
            kind,
            id: None,
            label: None,
            styles: styles.iter().map(|s| (*s).to_owned()).collect(),
            children,
            on_click: None,
        }
    }

    fn el(n: TreeNode) -> TreeElement {
        TreeElement::Node(Rc::new(n))
    }

    #[test]
    fn styles_become_inline_css() {
        assert_eq!(
            style("h_flex", &["gap_2".into(), "p_4".into()]),
            "display:flex;flex-direction:row;align-items:center;gap:8px;padding:16px;"
        );
        assert_eq!(
            style(
                "div",
                &[
                    "bg(#FF0000)".into(),
                    "text_color(3355443)".into(),
                    "border_color(#abc)".into(),
                ]
            ),
            "background-color:#ff0000;color:#333333;border-color:#abc;"
        );
        for hostile in [
            "bg(red;position:fixed)",
            "bg(#12345)",
            "bg(#ggg)",
            "bg(16777216)",
            "bg(-1)",
            "bg(url(javascript:1))",
            "bg",
            "p_2(1)",
            "position:fixed",
            "unknown",
            "text_color(#fff\"onload=\")",
        ] {
            assert_eq!(style("div", &[hostile.into()]), "", "{hostile}");
        }
    }

    #[test]
    fn nodes_text_ids_labels_and_handlers() {
        let mut button = node(
            "div",
            &["cursor_pointer"],
            vec![TreeElement::Text("<b>Go</b>".into())],
        );
        button.id = Some("go\" onclick=\"x".into());
        button.label = Some("Go now".into());
        button.on_click = None;
        let mut status = node("div", &[], vec![TreeElement::Text("idle".into())]);
        status.id = Some("status".into());
        let root = el(node(
            "v_flex",
            &["gap_2"],
            vec![
                el(status),
                el(button),
                TreeElement::Empty,
                TreeElement::Error("boom".into()),
            ],
        ));
        let dom = describe(&root);
        let DomNode::Element(root_el) = &dom else {
            panic!("{dom:?}")
        };
        assert_eq!(root_el.attr("class"), Some("rweb-v-flex"));
        assert_eq!(
            root_el.attr("style"),
            Some("display:flex;flex-direction:column;gap:8px;")
        );
        assert_eq!(root_el.children.len(), 3, "the empty element adds nothing");
        let go = dom.find("go\" onclick=\"x").unwrap();
        assert_eq!(go.attr("aria-label"), Some("Go now"));
        assert_eq!(go.attr("role"), None, "no handler, not a button");
        assert_eq!(
            go.children,
            [DomNode::Text("<b>Go</b>".into())],
            "text stays text"
        );
        let DomNode::Element(error) = &root_el.children[2] else {
            panic!()
        };
        assert_eq!(error.attr("role"), Some("alert"));
        assert_eq!(dom.text(), "idle <b>Go</b> boom");
        assert_eq!(
            describe(&TreeElement::Text("hi".into())),
            DomNode::Text("hi".into())
        );
        assert_eq!(
            describe(&TreeElement::Empty),
            DomNode::Element(DomElement {
                tag: "div",
                attrs: vec![("class", "rweb-div".into())],
                children: vec![]
            })
        );
    }

    #[test]
    fn deep_and_wide_trees_are_bounded() {
        let mut deep = TreeElement::Text("bottom".into());
        for _ in 0..MAX_DEPTH + 10 {
            deep = el(node("div", &[], vec![deep]));
        }
        let dom = describe(&deep);
        assert!(dom.text().contains("nested deeper"), "{}", dom.text());
        assert!(!dom.text().contains("bottom"));

        let wide = el(node(
            "div",
            &[],
            (0..MAX_NODES + 5)
                .map(|i| TreeElement::Text(i.to_string()))
                .collect(),
        ));
        let dom = describe(&wide);
        let DomNode::Element(e) = &dom else { panic!() };
        assert_eq!(e.children.len(), MAX_NODES);
        assert!(
            dom.text()
                .ends_with(&format!("more than {MAX_NODES} elements"))
        );
    }
}
