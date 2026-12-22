//! What an interactive page shows in the browser: the retained tree of the view format
//! (`docs/VIEW.md`) its renders built, and how each node is drawn.
//!
//! Pages run as their guest modules ([`crate::guest`]). Each render arrives
//! as a batch (a snapshot, then patches) that the tab's [`rweb_runtime::view::ViewReader`]
//! applies to its tree, within the format's limits; a [`PageFrame`] is that tree as last
//! applied, which the window draws. What a node draws is one function of its properties,
//! [`draw`]: a box with its [`BoxStyle`] (sizes in pixels, the same set the web shell turns into
//! CSS, `docs/WEB.md`, so a page looks the same in both), text drawn as text (never markup), or,
//! for an element this browser does not know and has no fallback for, its children in its
//! place. A property it does not know is ignored.
//!
//! The controls (`docs/VIEW.md`, section 14) are drawn as the browser's own: a form as a box,
//! a button as a box that is pressed (or busy, while the page says it is pending), a text input
//! as the browser's text field, a checkbox, switch or radio group as the browser's, and a
//! select as a list of its options. What a control shows is the user's state, which the
//! browser owns ([`rweb_view::Controls`]): a frame carries it with the tree
//! ([`PageFrame::shown`]).
//!
//! The tree enforces the bounds (depth, nodes, text and bytes), so a hostile page cannot
//! exhaust the stack or the layout engine: a render past one never reaches the tree.

use std::rc::Rc;

use rweb_view::vocab::{self, Align, Cursor, Role};
use rweb_view::{
    BatchKind, ControlKind, ControlValue, Controls, Element, Limits, Node, NodeId, NodeKind, Props,
    Tree,
};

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
    /// The user's side of its controls.
    controls: Controls,
    /// Whether what produces the page takes what the user does.
    interactive: bool,
}

impl PageFrame {
    /// The frame of `tree`, whose controls show what the page wrote (built from the tree's
    /// snapshot, as any reader of it builds them).
    pub fn new(tree: Rc<Tree>) -> Self {
        let mut controls = Controls::new();
        // On error the controls are as they were: none, and the controls draw empty.
        let _ = controls.apply(
            &mut Tree::new(),
            BatchKind::Snapshot,
            &tree.snapshot(),
            &Limits::DEFAULT,
        );
        Self::with_controls(tree, controls)
    }

    /// The frame of `tree`, whose controls show `controls`: the user's state.
    pub fn with_controls(tree: Rc<Tree>, controls: Controls) -> Self {
        Self {
            tree,
            controls,
            interactive: true,
        }
    }

    /// Says whether the page takes what the user does. One that does not (its guest could not
    /// run, or stopped) keeps showing its controls as the user left them, and none changes.
    pub fn interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    /// Whether the page takes what the user does.
    pub fn is_interactive(&self) -> bool {
        self.interactive
    }

    /// The tree.
    pub fn tree(&self) -> &Tree {
        &self.tree
    }

    /// The user's side of its controls.
    pub fn controls(&self) -> &Controls {
        &self.controls
    }

    /// What control `node` shows ([`Controls::shown`], the one definition every reader
    /// uses): the user's state, or the page's where it wrote last.
    pub fn shown(&self, node: NodeId) -> Option<ControlValue> {
        self.controls.shown(&self.tree, node)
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
    /// Its node.
    pub fn node(&self) -> NodeId {
        self.id
    }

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

    /// Its text: every text under it, in document order, joined with spaces. A text input's
    /// is what the page wrote; [`PageFrame::shown`] is what the user sees.
    pub fn text(&self) -> String {
        text_under(self.tree, self.id)
    }

    /// Whether it is disabled.
    pub fn disabled(&self) -> bool {
        self.props().disabled() == Some(true)
    }

    /// Whether it is a pending button.
    pub fn pending(&self) -> bool {
        self.props().pending() == Some(true)
    }
}

static EMPTY_PROPS: Props = Props::new();

pub(crate) fn text_under(tree: &Tree, top: NodeId) -> String {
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
    /// A box of this style around its children (a form is one too).
    Box(BoxStyle),
    /// Text.
    Text(&'a str),
    /// Nothing of its own: its children, in its place (an unknown element with no fallback
    /// this browser knows).
    Children,
    /// A button around its children (its label).
    Button {
        /// Its box.
        style: BoxStyle,
        /// It takes no click.
        disabled: bool,
        /// It is busy: shown so, and it takes no click.
        pending: bool,
    },
    /// A text field.
    Input {
        /// Its box.
        style: BoxStyle,
        /// It holds several lines.
        multi_line: bool,
        /// What it shows while empty.
        placeholder: Option<&'a str>,
        /// It takes no focus or input.
        disabled: bool,
        /// Its text cannot be changed.
        read_only: bool,
        /// The page needs a value: shown so, never enforced.
        required: bool,
    },
    /// A checkbox or switch before its children (its label).
    Check {
        /// Its box.
        style: BoxStyle,
        /// A switch, not a checkbox.
        switch: bool,
        /// It cannot be changed.
        disabled: bool,
    },
    /// A radio group or select: its children are its options.
    List {
        /// Its box.
        style: BoxStyle,
        /// A select, not a radio group.
        select: bool,
        /// It cannot be changed.
        disabled: bool,
    },
    /// An option of a radio group or select.
    Option {
        /// Its label.
        label: &'a str,
        /// Its value: what choosing it chooses.
        value: &'a str,
        /// It cannot be chosen.
        disabled: bool,
    },
}

/// What `node` draws: the one function of a node's kind and properties the window uses.
pub fn draw(node: &Node) -> Draw<'_> {
    let p = node.props();
    let style = || BoxStyle::of(p);
    let disabled = p.disabled() == Some(true);
    match node.kind().drawn() {
        Some(Element::Box | Element::Form) => Draw::Box(style()),
        Some(Element::Text) => Draw::Text(node.text().unwrap_or("")),
        Some(Element::Button) => Draw::Button {
            style: style(),
            disabled,
            pending: p.pending() == Some(true),
        },
        Some(kind @ (Element::TextInput | Element::TextArea)) => Draw::Input {
            style: style(),
            multi_line: kind == Element::TextArea,
            placeholder: p.placeholder(),
            disabled,
            read_only: p.read_only() == Some(true),
            required: p.required() == Some(true),
        },
        Some(kind @ (Element::Checkbox | Element::Switch)) => Draw::Check {
            style: style(),
            switch: kind == Element::Switch,
            disabled,
        },
        Some(kind @ (Element::RadioGroup | Element::Select)) => Draw::List {
            style: style(),
            select: kind == Element::Select,
            disabled,
        },
        Some(Element::Option) => Draw::Option {
            label: node.text().unwrap_or(""),
            value: p.value().unwrap_or(""),
            disabled,
        },
        // As a browser of an older level draws them.
        Some(kind) => match node.text() {
            Some(text) => Draw::Text(text),
            None => {
                debug_assert_eq!(kind.fallback(), Some(Element::Box));
                Draw::Box(style())
            }
        },
        None => Draw::Children,
    }
}

/// Whether node `kind` takes what the user does as a control or button (rather than as a
/// click on a box).
pub fn is_control(kind: NodeKind) -> bool {
    ControlKind::of(kind).is_some() || kind == NodeKind::Known(Element::Button)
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
             create 2 ?40 fallback=box\nset 2 gap=8px ?1001=x\"00\"\ninsert 1 0 2\n\
             create 3 text\ntext 3 \"in a box\"\ninsert 2 0 3\n\
             create 4 ?42\ninsert 1 1 4\n\
             create 5 text\ntext 5 \"in place\"\ninsert 4 0 5\n\
             create 6 ?44 fallback=text\ntext 6 \"as text\"\ninsert 1 2 6\n\
             set 1 flow=row ?1003=x\"\"",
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

    const FORM: &str = "create 1 form fallback=box\nset 1 key=\"f\" gap=8px\nroot 1\n\
        create 2 button fallback=box\nset 2 key=\"send\" pending=true submits=true\ninsert 1 0 2\n\
        create 3 text_input fallback=text\n\
        set 3 key=\"name\" read_only=true required=true placeholder=\"Your name\"\ntext 3 \"Ada\"\ninsert 1 1 3\n\
        create 4 text_area fallback=text\nset 4 disabled=true\ninsert 1 2 4\n\
        create 5 checkbox fallback=box\nset 5 key=\"gift\" checked=true\ninsert 1 3 5\n\
        create 6 switch fallback=box\nset 6 checked=false disabled=true\ninsert 1 4 6\n\
        create 7 radio_group fallback=box\nset 7 key=\"size\" value=\"none\"\ninsert 1 5 7\n\
        create 8 option fallback=text\nset 8 value=\"s\" disabled=true\ntext 8 \"Small\"\ninsert 7 0 8\n\
        create 9 select fallback=box\nset 9 key=\"colour\"\ninsert 1 6 9\n\
        create 10 option fallback=text\nset 10 value=\"red\"\ntext 10 \"Red\"\ninsert 9 0 10";

    #[test]
    fn each_control_is_drawn_as_its_own_with_its_state() {
        let t = tree(FORM);
        let node = |id: u32| t.get(NodeId::new(id).unwrap()).unwrap();
        let style = BoxStyle::default();
        assert_eq!(
            draw(node(1)),
            Draw::Box(BoxStyle {
                gap: 8.0,
                ..BoxStyle::default()
            })
        );
        assert_eq!(
            draw(node(2)),
            Draw::Button {
                style: style.clone(),
                disabled: false,
                pending: true
            }
        );
        let input = |multi_line, placeholder, disabled, read_only, required| Draw::Input {
            style: BoxStyle::default(),
            multi_line,
            placeholder,
            disabled,
            read_only,
            required,
        };
        assert_eq!(
            draw(node(3)),
            input(false, Some("Your name"), false, true, true)
        );
        assert_eq!(draw(node(4)), input(true, None, true, false, false));
        for (id, switch) in [(5, false), (6, true)] {
            let expected = Draw::Check {
                style: style.clone(),
                switch,
                disabled: switch,
            };
            assert_eq!(draw(node(id)), expected);
        }
        for (id, select) in [(7, false), (9, true)] {
            let expected = Draw::List {
                style: style.clone(),
                select,
                disabled: false,
            };
            assert_eq!(draw(node(id)), expected);
        }
        assert_eq!(
            draw(node(8)),
            Draw::Option {
                label: "Small",
                value: "s",
                disabled: true
            }
        );
        // What is acted on as a control: not the form, not an option.
        let controls = [2, 3, 4, 5, 6, 7, 9];
        for id in 1..=10 {
            assert_eq!(is_control(node(id).kind()), controls.contains(&id), "{id}");
        }
    }

    #[test]
    fn a_frame_shows_the_page_s_values_until_the_user_changes_them() {
        let t = Rc::new(tree(FORM));
        let f = PageFrame::new(t.clone());
        let shown = |f: &PageFrame, key: &str| f.shown(f.find(key).unwrap().id);
        let text = |s: &str| Some(ControlValue::Text(s.into()));
        let chosen = |s: Option<&str>| Some(ControlValue::Chosen(s.map(str::to_owned)));
        assert_eq!(shown(&f, "name"), text("Ada"));
        assert_eq!(shown(&f, "gift"), Some(ControlValue::Checked(true)));
        // A radio group whose value names no option chooses none; a select its first.
        assert_eq!(shown(&f, "size"), chosen(None));
        assert_eq!(shown(&f, "colour"), chosen(Some("red")));
        assert_eq!(shown(&f, "f"), None);
        assert!(f.is_interactive());
        assert!(f.find("send").unwrap().pending() && !f.find("send").unwrap().disabled());

        let mut controls = f.controls().clone();
        let gift = f.find("gift").unwrap().id;
        controls
            .act(&t, rweb_view::Action::Toggle(gift), &Limits::DEFAULT)
            .unwrap();
        let f = PageFrame::with_controls(t, controls).interactive(false);
        assert_eq!(shown(&f, "gift"), Some(ControlValue::Checked(false)));
        assert!(!f.is_interactive());
    }
}
