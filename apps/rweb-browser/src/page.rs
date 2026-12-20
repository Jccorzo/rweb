//! What an interactive page shows in the browser: the retained tree of the view format
//! (`docs/VIEW.md`) its renders built, and how each node is drawn.
//!
//! Pages run on the runtime's headless backend ([`rweb_runtime::tree`]). Each render arrives
//! as a batch (a snapshot, then patches) that the tab's [`rweb_runtime::view::ViewReader`]
//! applies to its tree, within the format's limits; a [`PageFrame`] is that tree as last
//! applied, which the window draws. What a node draws is one function of its properties,
//! [`draw`]: a box with its [`BoxStyle`] (sizes in pixels, the same set the web shell turns into
//! CSS, `docs/WEB.md`, so a page looks the same in both), text drawn as text (never markup), or,
//! for an element this browser does not know and has no fallback for, its children in its
//! place. A property it does not know is ignored.
//!
//! The tree enforces the bounds (depth, nodes, text and bytes), so a hostile page cannot
//! exhaust the stack or the layout engine: a render past one never reaches the tree.

use std::rc::Rc;

use rweb_view::vocab::{self, Align, Cursor, Role};
use rweb_view::{Element, Node, NodeId, Props, Tree};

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
    /// Space between.
    Between,
    /// Centered.
    Center,
}

/// The tree an interactive page's renders built, as last applied: what the window draws.
#[derive(Clone, Debug)]
pub struct PageFrame {
    tree: Rc<Tree>,
}

impl PageFrame {
    /// The frame of `tree`.
    pub fn new(tree: Rc<Tree>) -> Self {
        Self { tree }
    }

    /// The tree.
    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    /// The box with id `key` (`.id(..)`), the first in document order.
    pub fn find(&self, key: &str) -> Option<PageBox<'_>> {
        self.tree
            .walk()
            .find(|(_, n, _)| n.props().key() == Some(key))
            .map(|(id, _, _)| PageBox {
                tree: &self.tree,
                id,
            })
    }

    /// All text, in document order, joined with spaces.
    pub fn text(&self) -> String {
        match self.tree.root() {
            Some(root) => text_under(&self.tree, root),
            None => String::new(),
        }
    }
}

/// A node of a [`PageFrame`], seen as a box.
#[derive(Clone, Copy, Debug)]
pub struct PageBox<'a> {
    tree: &'a Tree,
    id: NodeId,
}

impl<'a> PageBox<'a> {
    fn props(&self) -> &'a Props {
        self.tree
            .get(self.id)
            .map_or(&EMPTY_PROPS, |n: &'a Node| n.props())
    }

    /// Its node: what a click names.
    pub fn id(&self) -> NodeId {
        self.id
    }

    /// Its id (`.id(..)`).
    pub fn key(&self) -> Option<&'a str> {
        self.props().key()
    }

    /// Its accessible label.
    pub fn label(&self) -> Option<&'a str> {
        self.props().label()
    }

    /// Whether it has a click handler.
    pub fn clickable(&self) -> bool {
        self.props().clickable() == Some(true)
    }

    /// How it is drawn.
    pub fn style(&self) -> BoxStyle {
        BoxStyle::of(self.props())
    }

    /// Its text: every text under it, in document order, joined with spaces.
    pub fn text(&self) -> String {
        text_under(self.tree, self.id)
    }
}

static EMPTY_PROPS: Props = Props::new();

fn text_under(tree: &Tree, top: NodeId) -> String {
    let mut out = Vec::new();
    let mut stack = vec![top];
    while let Some(id) = stack.pop() {
        let Some(n) = tree.get(id) else { continue };
        if let Some(t) = n.text() {
            out.push(t);
        }
        stack.extend(n.children().iter().rev());
    }
    out.join(" ")
}

/// What a node draws.
#[derive(Clone, Debug, PartialEq)]
pub enum Draw<'a> {
    /// A box of this style around its children.
    Box(BoxStyle),
    /// Text.
    Text(&'a str),
    /// Nothing of its own: its children, in its place (an unknown element with no fallback
    /// this browser knows).
    Children,
}

/// What `node` draws: the one function of a node's kind and properties the window uses.
pub fn draw(node: &Node) -> Draw<'_> {
    match node.kind().drawn() {
        Some(Element::Box) => Draw::Box(BoxStyle::of(node.props())),
        Some(Element::Text) => Draw::Text(node.text().unwrap_or("")),
        None => Draw::Children,
    }
}

/// The color a failure shown in place (a box with the `alert` role) is drawn in, unless it sets
/// its own.
pub const ALERT_TEXT: u32 = 0xb0_20_20_ff;

/// The style of a box, from its properties, in pixels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BoxStyle {
    /// How children are laid out.
    pub flow: Flow,
    /// Padding: top, right, bottom, left.
    pub padding: [f32; 4],
    /// The gap between children.
    pub gap: f32,
    /// Grows and shrinks from a zero basis.
    pub grow: bool,
    /// Full width.
    pub full_width: bool,
    /// Full height.
    pub full_height: bool,
    /// Children centered on the cross axis.
    pub center_items: bool,
    /// Main-axis spreading.
    pub justify: Option<Justify>,
    /// Text size.
    pub text_px: Option<f32>,
    /// Bold text.
    pub bold: bool,
    /// Border width (0: none).
    pub border_width: f32,
    /// Corner radius.
    pub radius: f32,
    /// A pointer cursor.
    pub pointer: bool,
    /// Background, `0xRRGGBBAA`.
    pub background: Option<u32>,
    /// Text color, `0xRRGGBBAA`.
    pub text_color: Option<u32>,
    /// Border color, `0xRRGGBBAA`.
    pub border_color: Option<u32>,
}

impl BoxStyle {
    /// The style a box with properties `p` is drawn with.
    pub fn of(p: &Props) -> Self {
        let px = |l: Option<rweb_view::Length>| l.map_or(0.0, |l| l.value());
        let alert = p.role() == Some(Role::Alert);
        Self {
            flow: match p.flow() {
                None | Some(vocab::Flow::Block) => Flow::Block,
                Some(vocab::Flow::Row) => Flow::Row,
                Some(vocab::Flow::Column) => Flow::Column,
            },
            padding: [
                px(p.padding_top()),
                px(p.padding_right()),
                px(p.padding_bottom()),
                px(p.padding_left()),
            ],
            gap: px(p.gap()),
            grow: p.grow() == Some(true),
            full_width: p.full_width() == Some(true),
            full_height: p.full_height() == Some(true),
            center_items: p.align() == Some(Align::Center),
            justify: p.justify().map(|j| match j {
                vocab::Justify::Between => Justify::Between,
                vocab::Justify::Center => Justify::Center,
            }),
            text_px: p.text_size().map(|l| l.value()),
            bold: p.bold() == Some(true),
            border_width: px(p.border_width()),
            radius: px(p.corner_radius()),
            pointer: p.cursor() == Some(Cursor::Pointer),
            background: p.background().map(|c| c.rgba()),
            text_color: p
                .text_color()
                .map(|c| c.rgba())
                .or(alert.then_some(ALERT_TEXT)),
            border_color: p.border_color().map(|c| c.rgba()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rweb_view::style::{element_props, failure};
    use rweb_view::{Desc, Limits, Producer, encode, parse_ops};

    fn tree(ops: &str) -> Tree {
        let mut t = Tree::new();
        t.apply_snapshot(&encode(&parse_ops(ops).unwrap()), &Limits::DEFAULT)
            .unwrap();
        t
    }

    fn frame(d: &Desc) -> PageFrame {
        let mut p = Producer::new(Limits::DEFAULT);
        p.render(d).unwrap();
        PageFrame::new(Rc::new(p.tree().clone()))
    }

    #[test]
    fn properties_become_a_box_style() {
        let s = BoxStyle::of(&element_props(
            "h_flex",
            &["gap_2", "p_4", "px_2"],
            None,
            None,
            false,
        ));
        assert_eq!(s.flow, Flow::Row);
        assert!(s.center_items);
        assert_eq!(s.gap, 8.0);
        assert_eq!(s.padding, [16.0, 8.0, 16.0, 8.0]);
        let s = BoxStyle::of(&element_props(
            "div",
            &[
                "bg(#FF0000)",
                "text_color(3355443)",
                "border_color(#abc)",
                "border_1",
                "text_xl",
                "font_bold",
                "rounded_md",
                "justify_between",
                "size_full",
                "cursor_pointer",
            ],
            None,
            None,
            false,
        ));
        assert_eq!(s.background, Some(0xff00_00ff));
        assert_eq!(s.text_color, Some(0x3333_33ff));
        assert_eq!(s.border_color, Some(0xaabb_ccff));
        assert_eq!(
            (s.border_width, s.radius, s.text_px),
            (1.0, 6.0, Some(20.0))
        );
        assert!(s.bold && s.full_width && s.full_height && s.pointer);
        assert_eq!(s.justify, Some(Justify::Between));
        assert_eq!(BoxStyle::of(&Props::new()), BoxStyle::default());
    }

    #[test]
    fn a_failure_in_place_is_drawn_in_the_alert_color() {
        let f = frame(&failure("boom"));
        let root = f.tree().get(f.tree().root().unwrap()).unwrap();
        let Draw::Box(style) = draw(root) else {
            panic!("a box")
        };
        assert_eq!(style.text_color, Some(ALERT_TEXT));
        assert_eq!(f.text(), "boom");
    }

    #[test]
    fn boxes_are_found_by_id_with_their_label_text_and_handler() {
        let f = frame(&Desc::boxed(
            element_props("v_flex", &["gap_2"], None, None, false),
            vec![
                Desc::boxed(
                    element_props::<&str>("div", &[], Some("status"), None, false),
                    vec![Desc::text("idle")],
                ),
                Desc::boxed(
                    element_props("div", &["cursor_pointer"], Some("go"), Some("Go now"), true),
                    vec![Desc::text("<b>Go</b>")],
                ),
                failure("boom"),
            ],
        ));
        let go = f.find("go").unwrap();
        assert_eq!((go.key(), go.label()), (Some("go"), Some("Go now")));
        assert!(go.clickable());
        assert_eq!(go.text(), "<b>Go</b>");
        assert!(go.style().pointer);
        assert!(!f.find("status").unwrap().clickable());
        assert!(f.find("nope").is_none());
        assert_eq!(f.text(), "idle <b>Go</b> boom");
    }

    #[test]
    fn an_unknown_element_draws_its_fallback_else_its_children_and_unknown_properties_are_ignored()
    {
        let t = tree(
            "create 1 box\nroot 1\n\
             create 2 ?40 fallback=box\nset 2 gap=8px ?47=x\"00\"\ninsert 1 0 2\n\
             create 3 text\ntext 3 \"in a box\"\ninsert 2 0 3\n\
             create 4 ?42\ninsert 1 1 4\n\
             create 5 text\ntext 5 \"in place\"\ninsert 4 0 5\n\
             create 6 ?44 fallback=text\ntext 6 \"as text\"\ninsert 1 2 6\n\
             set 1 flow=row ?49=x\"\"",
        );
        let node = |id: u32| t.get(NodeId::new(id).unwrap()).unwrap();
        let mut expected = BoxStyle {
            gap: 8.0,
            ..BoxStyle::default()
        };
        assert_eq!(draw(node(2)), Draw::Box(expected.clone()));
        assert_eq!(draw(node(4)), Draw::Children);
        assert_eq!(draw(node(6)), Draw::Text("as text"));
        expected = BoxStyle {
            flow: Flow::Row,
            ..BoxStyle::default()
        };
        assert_eq!(draw(node(1)), Draw::Box(expected));
        let f = PageFrame::new(Rc::new(t.clone()));
        assert_eq!(f.text(), "in a box in place as text");
    }
}
