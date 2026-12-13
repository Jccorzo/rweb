//! What an interactive page's element tree becomes in the browser, as plain data the window
//! draws: the runtime's headless [`TreeElement`] translated into [`PageNode`]s with typed
//! styles.
//!
//! Pages run on the runtime's headless backend ([`rweb_runtime::tree`]), which records what
//! page code built: `div`, `h_flex` and `v_flex` nodes with an id, an accessible label, a click
//! handler and the style methods it called, by name (`p_2`, `bg(#ff0000)`). This module reads
//! that record back into [`BoxStyle`] (sizes in GPUI's units: one step is 4 px), the same set
//! the web shell turns into CSS (`docs/WEB.md`), so a page looks the same in both. Unknown or
//! malformed style calls are left out. Colors are accepted only as `#rgb`, `#rrggbb`,
//! `#rrggbbaa` or a whole number `0xRRGGBB`.
//!
//! The translation is bounded: nodes nested deeper than [`MAX_DEPTH`] or past [`MAX_NODES`]
//! become one [`PageNode::Error`] saying so, so a hostile page cannot exhaust the stack or the
//! layout engine.

use rweb_runtime::tree::{TreeElement, TreeNode};

/// The deepest nesting drawn.
pub const MAX_DEPTH: usize = 128;
/// The most nodes drawn.
pub const MAX_NODES: usize = 20_000;

/// One node to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageNode {
    /// A box (`div`, `h_flex`, `v_flex`).
    Box(PageBox),
    /// Text, drawn as text (never markup).
    Text(String),
    /// A failure shown in place (from page code, or a bound).
    Error(String),
}

/// A box and its children.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageBox {
    /// Its id (`.id(..)`): what a click names.
    pub id: Option<String>,
    /// Its accessible label.
    pub label: Option<String>,
    /// Whether it has a click handler (only boxes with an id can be clicked).
    pub clickable: bool,
    /// How it is drawn.
    pub style: BoxStyle,
    /// Its children.
    pub children: Vec<PageNode>,
}

/// How children are laid out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Flow {
    /// One after another, top to bottom (a plain `div`).
    #[default]
    Block,
    /// A flex row.
    Row,
    /// A flex column.
    Column,
}

/// How a flex container spreads its children along its main axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Justify {
    /// `justify_between`.
    Between,
    /// `justify_center`.
    Center,
}

/// The style of a box, from the style methods page code called, in GPUI's units.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BoxStyle {
    /// How children are laid out.
    pub flow: Flow,
    /// Padding in pixels: top, right, bottom, left.
    pub padding: [u8; 4],
    /// The gap between children, in pixels.
    pub gap: u8,
    /// `flex_1`: grows and shrinks from a zero basis.
    pub grow: bool,
    /// `w_full`.
    pub full_width: bool,
    /// `h_full`.
    pub full_height: bool,
    /// `items_center`.
    pub center_items: bool,
    /// Main-axis spreading.
    pub justify: Option<Justify>,
    /// Text size in pixels (`text_sm`, `text_lg`, `text_xl`).
    pub text_px: Option<u8>,
    /// `font_bold`.
    pub bold: bool,
    /// `border_1`.
    pub border: bool,
    /// `rounded_md`: corner radius in pixels.
    pub radius: u8,
    /// `cursor_pointer`.
    pub pointer: bool,
    /// Background, `0xRRGGBBAA`.
    pub background: Option<u32>,
    /// Text color, `0xRRGGBBAA`.
    pub text_color: Option<u32>,
    /// Border color, `0xRRGGBBAA`.
    pub border_color: Option<u32>,
}

impl BoxStyle {
    /// The style of a node of `kind` (`div`, `h_flex`, `v_flex`) with the style calls `styles`
    /// as the tree records them.
    pub fn of(kind: &str, styles: &[String]) -> Self {
        let mut s = Self::default();
        match kind {
            "h_flex" => {
                s.flow = Flow::Row;
                s.center_items = true;
            }
            "v_flex" => s.flow = Flow::Column,
            _ => {}
        }
        for call in styles {
            let (name, arg) = match call.split_once('(') {
                Some((name, rest)) => (name, rest.strip_suffix(')')),
                None => (call.as_str(), None),
            };
            match (name, arg) {
                ("bg", Some(c)) => s.background = color(c).or(s.background),
                ("text_color", Some(c)) => s.text_color = color(c).or(s.text_color),
                ("border_color", Some(c)) => s.border_color = color(c).or(s.border_color),
                (name, None) => s.fixed(name),
                _ => {}
            }
        }
        s
    }

    fn fixed(&mut self, name: &str) {
        match name {
            "p_1" => self.padding = [4; 4],
            "p_2" => self.padding = [8; 4],
            "p_4" => self.padding = [16; 4],
            "px_2" => {
                self.padding[1] = 8;
                self.padding[3] = 8;
            }
            "py_1" => {
                self.padding[0] = 4;
                self.padding[2] = 4;
            }
            "gap_1" => self.gap = 4,
            "gap_2" => self.gap = 8,
            "gap_4" => self.gap = 16,
            "flex" | "flex_row" if self.flow == Flow::Block => self.flow = Flow::Row,
            "flex_row" => self.flow = Flow::Row,
            "flex_col" => self.flow = Flow::Column,
            "flex_1" => self.grow = true,
            "size_full" => {
                self.full_width = true;
                self.full_height = true;
            }
            "w_full" => self.full_width = true,
            "h_full" => self.full_height = true,
            "items_center" => self.center_items = true,
            "justify_between" => self.justify = Some(Justify::Between),
            "justify_center" => self.justify = Some(Justify::Center),
            "text_sm" => self.text_px = Some(14),
            "text_lg" => self.text_px = Some(18),
            "text_xl" => self.text_px = Some(20),
            "font_bold" => self.bold = true,
            "border_1" => self.border = true,
            "rounded_md" => self.radius = 6,
            "cursor_pointer" => self.pointer = true,
            _ => {}
        }
    }
}

/// A color argument as `0xRRGGBBAA`: `#rgb`, `#rrggbb`, `#rrggbbaa`, or a whole number
/// `0xRRGGBB` (as `rgb(0x336699)`'s argument prints). Anything else is `None`.
pub fn color(arg: &str) -> Option<u32> {
    let arg = arg.trim();
    if let Some(hex) = arg.strip_prefix('#') {
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let v = u32::from_str_radix(hex, 16).ok();
        return match hex.len() {
            3 => v.map(|v| {
                let (r, g, b) = ((v >> 8) & 0xf, (v >> 4) & 0xf, v & 0xf);
                (r * 0x11) << 24 | (g * 0x11) << 16 | (b * 0x11) << 8 | 0xff
            }),
            6 => v.map(|v| v << 8 | 0xff),
            8 => v,
            _ => None,
        };
    }
    let n: u32 = arg.parse().ok()?;
    (n <= 0xff_ffff).then_some(n << 8 | 0xff)
}

/// The nodes for `root`.
pub fn translate(root: &TreeElement) -> PageNode {
    let mut budget = MAX_NODES;
    let mut out = Vec::new();
    element(root, 0, &mut budget, &mut out);
    match out.len() {
        1 => out.pop().unwrap_or(PageNode::Text(String::new())),
        _ => PageNode::Box(PageBox {
            id: None,
            label: None,
            clickable: false,
            style: BoxStyle::default(),
            children: out,
        }),
    }
}

fn element(el: &TreeElement, depth: usize, budget: &mut usize, out: &mut Vec<PageNode>) {
    if *budget == 0 {
        return;
    }
    match el {
        TreeElement::Empty => {}
        TreeElement::Text(t) => {
            *budget -= 1;
            out.push(PageNode::Text(t.clone()));
        }
        TreeElement::Error(m) => {
            *budget -= 1;
            out.push(PageNode::Error(m.clone()));
        }
        TreeElement::Node(n) => {
            *budget -= 1;
            if depth >= MAX_DEPTH {
                out.push(PageNode::Error(format!(
                    "the page is nested deeper than {MAX_DEPTH} elements"
                )));
                return;
            }
            let mut children = Vec::new();
            for c in &n.children {
                if *budget == 0 {
                    children.push(PageNode::Error(format!(
                        "the page has more than {MAX_NODES} elements"
                    )));
                    break;
                }
                element(c, depth + 1, budget, &mut children);
            }
            out.push(PageNode::Box(page_box(n, children)));
        }
    }
}

fn page_box(n: &TreeNode, children: Vec<PageNode>) -> PageBox {
    PageBox {
        id: n.id.clone(),
        label: n.label.clone(),
        clickable: n.on_click.is_some() && n.id.is_some(),
        style: BoxStyle::of(n.kind, &n.styles),
        children,
    }
}

impl PageNode {
    /// The box with id `id`, depth first.
    pub fn find(&self, id: &str) -> Option<&PageBox> {
        match self {
            Self::Box(b) => {
                if b.id.as_deref() == Some(id) {
                    return Some(b);
                }
                b.children.iter().find_map(|c| c.find(id))
            }
            _ => None,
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
            Self::Box(b) => b.children.iter().for_each(|c| c.collect_text(out)),
            Self::Text(t) | Self::Error(t) => out.push(t.clone()),
        }
    }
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
    fn styles_become_typed_values() {
        let s = BoxStyle::of("h_flex", &["gap_2".into(), "p_4".into(), "px_2".into()]);
        assert_eq!(s.flow, Flow::Row);
        assert!(s.center_items);
        assert_eq!(s.gap, 8);
        assert_eq!(s.padding, [16, 8, 16, 8]);
        let s = BoxStyle::of(
            "div",
            &[
                "bg(#FF0000)".into(),
                "text_color(3355443)".into(),
                "border_color(#abc)".into(),
                "flex".into(),
                "flex_col".into(),
                "text_xl".into(),
                "font_bold".into(),
                "rounded_md".into(),
                "justify_between".into(),
                "size_full".into(),
            ],
        );
        assert_eq!(s.background, Some(0xff00_00ff));
        assert_eq!(s.text_color, Some(0x3333_33ff));
        assert_eq!(s.border_color, Some(0xaabb_ccff));
        assert_eq!(s.flow, Flow::Column);
        assert_eq!(s.text_px, Some(20));
        assert!(s.bold && s.full_width && s.full_height);
        assert_eq!(s.radius, 6);
        assert_eq!(s.justify, Some(Justify::Between));
        assert_eq!(BoxStyle::of("v_flex", &[]).flow, Flow::Column);
        assert_eq!(color("#11223344"), Some(0x1122_3344));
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
            "bg(#+1f)",
        ] {
            assert_eq!(
                BoxStyle::of("div", &[hostile.into()]),
                BoxStyle::default(),
                "{hostile}"
            );
        }
    }

    #[test]
    fn nodes_text_ids_labels_and_handlers() {
        let mut button = node(
            "div",
            &["cursor_pointer"],
            vec![TreeElement::Text("<b>Go</b>".into())],
        );
        button.id = Some("go".into());
        button.label = Some("Go now".into());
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
        let page = translate(&root);
        let PageNode::Box(b) = &page else {
            panic!("{page:?}")
        };
        assert_eq!(b.children.len(), 3, "the empty element adds nothing");
        let go = page.find("go").unwrap();
        assert_eq!(go.label.as_deref(), Some("Go now"));
        assert!(!go.clickable, "no handler");
        assert_eq!(go.children, [PageNode::Text("<b>Go</b>".into())]);
        assert_eq!(b.children[2], PageNode::Error("boom".into()));
        assert_eq!(page.text(), "idle <b>Go</b> boom");
        assert_eq!(
            translate(&TreeElement::Text("hi".into())),
            PageNode::Text("hi".into())
        );
    }

    #[test]
    fn deep_and_wide_trees_are_bounded() {
        let mut deep = TreeElement::Text("bottom".into());
        for _ in 0..MAX_DEPTH + 10 {
            deep = el(node("div", &[], vec![deep]));
        }
        let page = translate(&deep);
        assert!(page.text().contains("nested deeper"), "{}", page.text());
        assert!(!page.text().contains("bottom"));

        let wide = el(node(
            "div",
            &[],
            (0..MAX_NODES + 5)
                .map(|i| TreeElement::Text(i.to_string()))
                .collect(),
        ));
        let page = translate(&wide);
        let PageNode::Box(b) = &page else { panic!() };
        assert_eq!(b.children.len(), MAX_NODES);
        assert!(
            page.text()
                .ends_with(&format!("more than {MAX_NODES} elements"))
        );
    }
}
