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
//! What a page declares and the browser carries out (section 17) is drawn from the same two: what
//! differs in a node's look while the pointer is over it, while it is pressed, has the focus or is
//! disabled ([`StateLooks`]), and which nodes a closed disclosure hides ([`PageFrame::hides`]).
//!
//! A dialog, popover or menu (section 18) is drawn over the page while it is open ([`Draw::Over`]),
//! in the order they were opened ([`rweb_view::Controls::open_overlays`]).
//!
//! A paragraph or heading (section 15) is one text: its runs flow and wrap together
//! ([`runs`]), with white space collapsed as HTML collapses it. A link says where it leads
//! ([`Draw::Link`], [`Run::href`]): the browser follows it as it follows a document's, with
//! nothing sent to the page. An image has its size before its bytes ([`Draw::Image`]).
//!
//! The blocks of a text (section 19) are drawn as what they are: an item list with a mark before each
//! item ([`Draw::Items`]), a table as wide as its longest row ([`Draw::Table`]), code as it is
//! written. A content page, which is nothing but a text, is not drawn here: the document view draws
//! it (the `gpui` module).
//!
//! A scroll container (section 16) is a box around a scroll area ([`Draw::Scroll`]), and a long
//! list its rows, each at its place among all the list has ([`Draw::Rows`]). Where they are
//! scrolled to is the browser's alone ([`crate::scroll`]).
//!
//! Every length of what a node draws goes with the size of the tab's texts, in one place
//! ([`Draw::at`]): a page at another size is the same page, larger or smaller. What else the window draws of
//! it (the paddings of a button, a tooltip) it takes at that size too.
//!
//! The tree enforces the bounds (depth, nodes, text and bytes), so a hostile page cannot
//! exhaust the stack or the layout engine: a render past one never reaches the tree.

use std::collections::BTreeSet;
use std::rc::Rc;

use rweb_view::behaviour::StateStyle;
use rweb_view::control::takes_clicks;
use rweb_view::overlay::OverlayKind;
use rweb_view::vocab::{self, Align, Cursor, Role, State, TextAlign};
use rweb_view::{
    BatchKind, ControlKind, ControlValue, Controls, Element, Limits, Node, NodeId, NodeKind, Props,
    Tree,
};

use crate::scroll::{Axis, axis};
use crate::text_size::TextSize;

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
    /// What its closed disclosures hide.
    hidden: Rc<BTreeSet<NodeId>>,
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
            hidden: Rc::new(controls.hidden(&tree)),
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

    /// Whether node `node`, with everything in it, is not drawn: the disclosure that toggles it
    /// is closed ([`Controls::hidden`], the one definition every reader uses).
    pub fn hides(&self, node: NodeId) -> bool {
        self.hidden.contains(&node)
    }

    /// The nodes it [`hides`](Self::hides), each with everything in it.
    pub fn hidden(&self) -> &BTreeSet<NodeId> {
        &self.hidden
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

    /// The texts it shows, in document order: each paragraph or heading as one, with its white
    /// space as it is drawn, and each text that is by itself, code and options among them. Not
    /// what is not drawn: what a closed disclosure hides, a dialog, popover or menu that is not open
    /// among it. Nor what the user typed, what stands for an image, and what a long list says of the
    /// rows it does not hold.
    pub fn shown_texts(&self) -> impl Iterator<Item = ShownText> + '_ {
        self.texts(false)
    }

    /// Those of its texts that somebody can read who looks at it: not one so small that it is not there to
    /// the eye, and none in a scroll container that is lower than a line ([`LEAST_TEXT_PX`]).
    pub(crate) fn legible_texts(&self) -> impl Iterator<Item = ShownText> + '_ {
        self.texts(true)
    }

    fn texts(&self, legible: bool) -> impl Iterator<Item = ShownText> + '_ {
        // Each with how large its text is, where something around it says so.
        let mut stack: Vec<(NodeId, Option<f32>)> = Vec::new();
        stack.extend(self.tree.root().map(|root| (root, None)));
        std::iter::from_fn(move || {
            while let Some((id, around)) = stack.pop() {
                let Some(n) = self.tree.get(id).filter(|_| !self.hides(id)) else {
                    continue;
                };
                let size = n.props().text_size().map(|size| size.value()).or(around);
                let text = match draw(n) {
                    Draw::Runs(..) => runs(&self.tree, id).into_iter().map(|r| r.text).collect(),
                    Draw::Text(t) | Draw::Code(_, t) | Draw::Option { label: t, .. } => {
                        t.to_owned()
                    }
                    Draw::Picture { src: None, alt, .. } => alt.to_owned(),
                    Draw::Image { .. }
                    | Draw::Picture { .. }
                    | Draw::Input { .. }
                    | Draw::Rest(_) => continue,
                    Draw::Scroll {
                        max_height: Some(high),
                        ..
                    } if legible && high < LEAST_TEXT_PX => continue,
                    _ => {
                        stack.extend(n.children().iter().rev().map(|child| (*child, size)));
                        continue;
                    }
                };
                let is_legible = size.is_none_or(|size| size >= LEAST_TEXT_PX);
                if !text.is_empty() && (is_legible || !legible) {
                    return Some(ShownText { node: id, text });
                }
            }
            None
        })
    }

    /// What node `id` shows that a reader can be at: its text, as [`PageFrame::shown_texts`] has it, or where
    /// its picture is from.
    pub fn shows(&self, id: NodeId) -> Option<String> {
        let text = self.shown_texts().find(|text| text.node == id);
        text.map(|text| text.text).or_else(|| {
            let n = self.tree.get(id).filter(|_| !self.hides(id))?;
            picture_of(n).map(str::to_owned)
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

/// Where the picture that node `n` is comes from. `None` of what is none, and of one that is only its text.
pub(crate) fn picture_of(n: &Node) -> Option<&str> {
    match draw(n) {
        Draw::Image { src, .. } => Some(src),
        Draw::Picture { src, .. } => src,
        _ => None,
    }
}
/// How large a text is at the least for somebody to read it, and how high what it is seen through, in pixels.
const LEAST_TEXT_PX: f32 = 4.0;

/// A text a page shows ([`PageFrame::shown_texts`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShownText {
    /// The node that draws it: of a paragraph or heading the paragraph, whose [`runs`] make it up.
    pub node: NodeId,
    /// The text.
    pub text: String,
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

    /// Whether the user can click it.
    pub fn clickable(&self) -> bool {
        self.tree.get(self.id).is_some_and(takes_clicks)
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

/// One run of a paragraph or heading: a text in one style.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run<'a> {
    /// Its node.
    pub node: NodeId,
    /// Its text, as it is shown.
    pub text: String,
    /// Strong, emphasized, struck, code or a link; `None` for plain text (and for a run of a kind
    /// this browser does not know, which is its text).
    pub kind: Option<Element>,
    /// Where a link leads.
    pub href: Option<&'a str>,
}

/// The runs of paragraph or heading `id`, in order, their white space collapsed over the whole
/// text or kept as written ([`rweb_view::text::runs`]).
pub fn runs(tree: &Tree, id: NodeId) -> Vec<Run<'_>> {
    rweb_view::text::runs(tree, id)
        .into_iter()
        .filter_map(|(node, text)| {
            let n = tree.get(node)?;
            Some(Run {
                node,
                text: text.into_owned(),
                kind: match n.kind().drawn() {
                    Some(Element::Text) | None => None,
                    kind => kind,
                },
                href: link(n),
            })
        })
        .collect()
}

/// Where `node` leads, when it is a link (a run of a text, or a box): the window follows it,
/// and the page is told nothing of it.
pub fn link(node: &Node) -> Option<&str> {
    match node.kind().drawn() {
        Some(Element::Link | Element::LinkBox) => node.props().href().map(|u| u.as_str()),
        _ => None,
    }
}

/// How a run looks: what its element says, and what its properties say besides.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunLooks {
    /// Bold.
    pub strong: bool,
    /// Italic.
    pub emphasis: bool,
    /// Monospaced.
    pub code: bool,
    /// Struck through.
    pub struck: bool,
    /// As a link.
    pub link: bool,
}

impl RunLooks {
    /// The looks of run `n`.
    pub fn of(n: &Node) -> Self {
        let kind = n.kind().drawn();
        let p = n.props();
        Self {
            strong: kind == Some(Element::Strong) || p.bold() == Some(true),
            emphasis: kind == Some(Element::Emphasis) || p.italic() == Some(true),
            code: kind == Some(Element::Code) || p.monospace() == Some(true),
            struck: kind == Some(Element::Struck) || p.strikethrough() == Some(true),
            link: kind == Some(Element::Link),
        }
    }
}

/// The mark before item `index` (counted from 0) of an item list that is numbered from `start`, or
/// bulleted.
pub fn item_mark(start: Option<u32>, index: usize) -> String {
    match start {
        Some(first) => format!("{}.", u64::from(first) + index as u64),
        None => "•".to_owned(),
    }
}

/// How many columns table `n` of `tree` has: as many as its longest row has cells.
pub fn columns(tree: &Tree, n: &Node) -> usize {
    n.children()
        .iter()
        .filter_map(|&row| tree.get(row))
        .map(|row| row.children().len())
        .max()
        .unwrap_or(0)
}

/// What a node draws.
#[derive(Clone, Debug, PartialEq)]
pub enum Draw<'a> {
    /// A paragraph (`None`) or a heading of a level (1 to 6): one text, of its [`runs`].
    Runs(BoxStyle, Option<u8>),
    /// A box that is a link, around its children.
    Link {
        /// Its box.
        style: BoxStyle,
        /// Where it leads.
        href: &'a str,
    },
    /// An image.
    Image {
        /// Its box.
        style: BoxStyle,
        /// Where its bytes are.
        src: &'a str,
        /// Its width and height, in pixels, before its bytes are there.
        size: (f32, f32),
        /// The text that stands for it.
        alt: &'a str,
    },
    /// An image that takes the room its bytes ask for, and until they are there that of the text
    /// that stands for it.
    Picture {
        /// Its box.
        style: BoxStyle,
        /// Where its bytes are (nowhere: it is its text).
        src: Option<&'a str>,
        /// The text that stands for it.
        alt: &'a str,
    },
    /// Code: its text as it is written.
    Code(BoxStyle, &'a str),
    /// A list of its children, each with its [`item_mark`] before it.
    Items {
        /// Its box.
        style: BoxStyle,
        /// The number of its first item; bulleted when `None`.
        start: Option<u32>,
    },
    /// An item of a list: a box.
    Item(BoxStyle),
    /// A quotation: a box with a line beside it.
    Quote(BoxStyle),
    /// A table: its children are its rows, all as long as its [`columns`] say.
    Table(BoxStyle),
    /// A row of a table.
    TableRow {
        /// Its box.
        style: BoxStyle,
        /// Its cells say what is in the columns below them.
        header: bool,
    },
    /// A cell of a row.
    Cell {
        /// Its box.
        style: BoxStyle,
        /// Where its text is.
        align: TextAlign,
    },
    /// A line across the page.
    Rule(BoxStyle),
    /// A box of this style around its children (a form is one too).
    Box(BoxStyle),
    /// A plain text (or a run by itself, which a tree holds only in a paragraph).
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
    /// A button around its children that shows and hides another node of the page.
    Disclosure {
        /// Its box.
        style: BoxStyle,
        /// It takes no click.
        disabled: bool,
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
    /// A scroll container: a box around what scrolls in it.
    Scroll {
        /// Its box, without how its content is laid out.
        style: BoxStyle,
        /// How its content is laid out, with the padding around it, which scrolls too.
        content: BoxStyle,
        /// The one direction it scrolls in.
        axis: Axis,
        /// The most it is high, in pixels.
        max_height: Option<f32>,
    },
    /// A long list, its children one below the other, with room for the rows it does not hold.
    Rows(BoxStyle),
    /// Row `index` (counted from 0) of a long list: a box.
    Row(BoxStyle, u32),
    /// What a long list says of the rows it does not hold: a box, drawn only where nobody is
    /// asked for them.
    Rest(BoxStyle),
    /// A dialog, popover or menu: nothing where it is in the page, and over it while it is open.
    Over {
        /// What it is.
        kind: OverlayKind,
        /// Its box, without how its content is laid out.
        style: BoxStyle,
        /// How its content is laid out, with the padding around it, which scrolls too.
        content: BoxStyle,
    },
}

impl Draw<'_> {
    /// The same with texts of `size`: the one place where the lengths of a page become those of the window.
    /// Each field is named, so that whoever adds one decides here whether it is a length.
    #[must_use]
    pub fn at(self, size: TextSize) -> Self {
        match self {
            Self::Runs(style, level) => Self::Runs(style.at(size), level),
            Self::Link { style, href } => Self::Link {
                style: style.at(size),
                href,
            },
            Self::Image {
                style,
                src,
                size: (width, height),
                alt,
            } => Self::Image {
                style: style.at(size),
                src,
                size: (size.length(width), size.length(height)),
                alt,
            },
            Self::Picture { style, src, alt } => Self::Picture {
                style: style.at(size),
                src,
                alt,
            },
            Self::Code(style, text) => Self::Code(style.at(size), text),
            Self::Items { style, start } => Self::Items {
                style: style.at(size),
                start,
            },
            Self::Item(style) => Self::Item(style.at(size)),
            Self::Quote(style) => Self::Quote(style.at(size)),
            Self::Table(style) => Self::Table(style.at(size)),
            Self::TableRow { style, header } => Self::TableRow {
                style: style.at(size),
                header,
            },
            Self::Cell { style, align } => Self::Cell {
                style: style.at(size),
                align,
            },
            Self::Rule(style) => Self::Rule(style.at(size)),
            Self::Box(style) => Self::Box(style.at(size)),
            Self::Text(text) => Self::Text(text),
            Self::Children => Self::Children,
            Self::Button {
                style,
                disabled,
                pending,
            } => Self::Button {
                style: style.at(size),
                disabled,
                pending,
            },
            Self::Disclosure { style, disabled } => Self::Disclosure {
                style: style.at(size),
                disabled,
            },
            Self::Input {
                style,
                multi_line,
                placeholder,
                disabled,
                read_only,
                required,
            } => Self::Input {
                style: style.at(size),
                multi_line,
                placeholder,
                disabled,
                read_only,
                required,
            },
            Self::Check {
                style,
                switch,
                disabled,
            } => Self::Check {
                style: style.at(size),
                switch,
                disabled,
            },
            Self::List {
                style,
                select,
                disabled,
            } => Self::List {
                style: style.at(size),
                select,
                disabled,
            },
            Self::Option {
                label,
                value,
                disabled,
            } => Self::Option {
                label,
                value,
                disabled,
            },
            Self::Scroll {
                style,
                content,
                axis,
                max_height,
            } => Self::Scroll {
                style: style.at(size),
                content: content.at(size),
                axis,
                max_height: max_height.map(|most| size.length(most)),
            },
            Self::Rows(style) => Self::Rows(style.at(size)),
            Self::Row(style, index) => Self::Row(style.at(size), index),
            Self::Rest(style) => Self::Rest(style.at(size)),
            Self::Over {
                kind,
                style,
                content,
            } => Self::Over {
                kind,
                style: style.at(size),
                content: content.at(size),
            },
        }
    }
}

/// What `node` draws: the one function of a node's kind and properties the window uses.
pub fn draw(node: &Node) -> Draw<'_> {
    let p = node.props();
    let style = || BoxStyle::of(p);
    let disabled = p.disabled() == Some(true);
    match node.kind().drawn() {
        Some(Element::Box | Element::Form | Element::Article | Element::Figure) => {
            Draw::Box(style())
        }
        Some(
            Element::Text
            | Element::Strong
            | Element::Emphasis
            | Element::Struck
            | Element::Code
            | Element::Link,
        ) => Draw::Text(node.text().unwrap_or("")),
        Some(Element::Paragraph) => Draw::Runs(style(), None),
        Some(Element::Heading) => {
            let level = p.heading_level().unwrap_or(1).clamp(1, 6);
            Draw::Runs(style(), Some(level as u8))
        }
        Some(Element::LinkBox) => Draw::Link {
            style: style(),
            href: p.href().map_or("", |u| u.as_str()),
        },
        Some(Element::Image) => Draw::Image {
            style: style(),
            src: p.src().map_or("", |u| u.as_str()),
            size: (
                p.image_width().unwrap_or(0) as f32,
                p.image_height().unwrap_or(0) as f32,
            ),
            alt: node.text().unwrap_or(""),
        },
        Some(Element::Picture) => Draw::Picture {
            style: style(),
            src: p.src().map(|u| u.as_str()),
            alt: node.text().unwrap_or(""),
        },
        Some(Element::CodeBlock) => Draw::Code(style(), node.text().unwrap_or("")),
        Some(Element::ItemList) => Draw::Items {
            style: style(),
            start: p.list_start(),
        },
        Some(Element::Item) => Draw::Item(style()),
        Some(Element::Quote) => Draw::Quote(style()),
        Some(Element::Table) => Draw::Table(style()),
        Some(Element::TableRow) => Draw::TableRow {
            style: style(),
            header: p.header_row() == Some(true),
        },
        Some(Element::TableCell) => Draw::Cell {
            style: style(),
            align: p.text_align().unwrap_or(TextAlign::Left),
        },
        Some(Element::Rule) => Draw::Rule(style()),
        Some(Element::Button) => Draw::Button {
            style: style(),
            disabled,
            pending: p.pending() == Some(true),
        },
        Some(Element::Disclosure) => Draw::Disclosure {
            style: style(),
            disabled,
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
        Some(Element::Scroll) => {
            let axis = axis(p.scroll_axis());
            let (style, content) = style().around_content(axis);
            Draw::Scroll {
                style,
                content,
                axis,
                max_height: p.max_height().map(|l| l.value()),
            }
        }
        Some(Element::List) => Draw::Rows(style().around_rows()),
        Some(Element::Row) => Draw::Row(style(), p.row_index().unwrap_or(0)),
        Some(Element::ListRest) => Draw::Rest(style()),
        Some(Element::Dialog | Element::Popover | Element::Menu) => {
            match OverlayKind::of(node.kind()) {
                Some(kind) => {
                    let (style, content) = style().around_content(Axis::Vertical);
                    Draw::Over {
                        kind,
                        style,
                        content,
                    }
                }
                // Of an element that falls back to one: nothing opens it.
                None => Draw::Box(style()),
            }
        }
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

    /// The same with texts of `size` ([`Draw::at`]). A border that is there does not go away.
    #[must_use]
    pub fn at(self, size: TextSize) -> Self {
        let Self {
            flow,
            padding,
            gap,
            grow,
            full_width,
            full_height,
            center_items,
            justify,
            text_px,
            bold,
            border_width,
            radius,
            pointer,
            background,
            text_color,
            border_color,
        } = self;
        Self {
            flow,
            padding: padding.map(|side| size.length(side)),
            gap: size.length(gap),
            grow,
            full_width,
            full_height,
            center_items,
            justify,
            text_px: text_px.map(|text| size.length(text)),
            bold,
            border_width: size.line(border_width),
            radius: size.length(radius),
            pointer,
            background,
            text_color,
            border_color,
        }
    }

    /// A scroll container's box, and how what is in it is laid out: from side to side it is one
    /// row, whatever its flow says.
    fn around_content(self, axis: Axis) -> (Self, Self) {
        let horizontal = axis == Axis::Horizontal;
        let content = Self {
            flow: if horizontal { Flow::Row } else { self.flow },
            padding: self.padding,
            gap: self.gap,
            center_items: self.center_items,
            justify: self.justify.filter(|_| !horizontal),
            ..Self::default()
        };
        let style = Self {
            flow: Flow::Column,
            padding: [0.0; 4],
            gap: 0.0,
            center_items: false,
            justify: None,
            ..self
        };
        (style, content)
    }

    /// A long list's box: its rows are one below the other, and the room around and between them
    /// is theirs.
    fn around_rows(self) -> Self {
        Self {
            flow: Flow::Column,
            padding: [0.0; 4],
            gap: 0.0,
            center_items: false,
            justify: None,
            ..self
        }
    }
}

/// How a node's look differs in each state, over its [`BoxStyle`] (`docs/VIEW.md`, section 17):
/// what the window gives its toolkit, which knows when each holds and lays them over each other in
/// the vocabulary's order ([`State::ALL`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StateLooks {
    /// Always: what the page declares for the disabled state, on a node the user cannot use.
    pub always: StateStyle,
    /// While it has the focus and the browser shows that.
    pub focus: StateStyle,
    /// While the pointer is over it.
    pub hover: StateStyle,
    /// While it is pressed.
    pub pressed: StateStyle,
}

impl StateLooks {
    /// The looks of `node`.
    pub fn of(node: &Node) -> Self {
        let laid = |state: Option<State>| {
            StateStyle::laid(node.kind(), node.props(), |s| Some(s) == state)
        };
        Self {
            always: laid(None),
            focus: laid(Some(State::Focus)),
            hover: laid(Some(State::Hover)),
            pressed: laid(Some(State::Pressed)),
        }
    }

    /// Whether the node looks the same in every state.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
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
             create 2 ?1040 fallback=box\nset 2 gap=8px ?1001=x\"00\"\ninsert 1 0 2\n\
             create 3 text\ntext 3 \"in a box\"\ninsert 2 0 3\n\
             create 4 ?1042\ninsert 1 1 4\n\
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

    const TEXT: &str = "create 1 box\nroot 1\n\
        create 2 heading fallback=box\nset 2 gap=8px heading_level=3\ninsert 1 0 2\n\
        create 3 text\ntext 3 \" Order\\n \\t7 \"\ninsert 2 0 3\n\
        create 4 paragraph fallback=box\ninsert 1 1 4\n\
        create 5 text\ntext 5 \"It is \"\ninsert 4 0 5\n\
        create 6 strong fallback=text\ntext 6 \" paid\"\ninsert 4 1 6\n\
        create 7 emphasis fallback=text\ntext 7 \"!\"\ninsert 4 2 7\n\
        create 8 code fallback=text\ntext 8 \" A-7\"\ninsert 4 3 8\n\
        create 9 link fallback=text\nset 9 href=\"/orders\"\ntext 9 \" all\\n\"\ninsert 4 4 9\n\
        create 10 ?46 fallback=text\ntext 10 \" later\"\ninsert 4 5 10\n\
        create 11 image fallback=text\n\
        set 11 src=\"/chair.png\" image_width=320 image_height=200\ntext 11 \"A chair\"\ninsert 1 2 11\n\
        create 12 link_box fallback=box\nset 12 padding_top=8px href=\"/orders/7\"\ninsert 1 3 12";

    #[test]
    fn a_text_is_its_runs_and_links_and_images_say_where_they_lead() {
        let t = tree(TEXT);
        let id = |id: u32| NodeId::new(id).unwrap();
        let node = |n: u32| t.get(id(n)).unwrap();
        assert_eq!(draw(node(4)), Draw::Runs(BoxStyle::default(), None));
        let Draw::Runs(style, Some(3)) = draw(node(2)) else {
            panic!("a heading")
        };
        assert_eq!(style.gap, 8.0);
        // White space is collapsed over the whole text, across its runs.
        let run = |node: u32, text: &str, kind, href| Run {
            node: id(node),
            text: text.to_owned(),
            kind,
            href,
        };
        assert_eq!(runs(&t, id(2)), [run(3, "Order 7 ", None, None)]);
        assert_eq!(
            runs(&t, id(4)),
            [
                run(5, "It is ", None, None),
                run(6, "paid", Some(Element::Strong), None),
                run(7, "!", Some(Element::Emphasis), None),
                run(8, " A-7", Some(Element::Code), None),
                run(9, " all ", Some(Element::Link), Some("/orders")),
                run(10, "later", None, None),
            ]
        );
        assert_eq!(
            draw(node(11)),
            Draw::Image {
                style: BoxStyle::default(),
                src: "/chair.png",
                size: (320.0, 200.0),
                alt: "A chair"
            }
        );
        let Draw::Link { style, href } = draw(node(12)) else {
            panic!("a link")
        };
        assert_eq!((style.padding[0], href), (8.0, "/orders/7"));
        assert_eq!(draw(node(6)), Draw::Text(" paid"));
        // None of them is a control: the page is told of nothing the user does with them.
        assert!((1..=12).all(|n| !is_control(node(n).kind())));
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
    fn the_blocks_of_a_text_are_drawn_as_what_they_are() {
        let t = tree(
            "create 1 article\nroot 1\n\
             create 2 item_list\nset 2 list_start=3\ninsert 1 0 2\n\
             create 3 item\ninsert 2 0 3\n\
             create 4 quote\ninsert 1 1 4\n\
             create 5 code_block\ntext 5 \"a  b\\nc\"\ninsert 1 2 5\n\
             create 6 table\ninsert 1 3 6\n\
             create 7 table_row\nset 7 header_row=true\ninsert 6 0 7\n\
             create 8 table_cell\ninsert 7 0 8\n\
             create 9 table_row\ninsert 6 1 9\n\
             create 10 table_cell\nset 10 text_align=right\ninsert 9 0 10\n\
             create 11 table_cell\ninsert 9 1 11\n\
             create 12 rule\ninsert 1 4 12\n\
             create 13 figure\ninsert 1 5 13\n\
             create 14 picture\nset 14 src=\"/a.png\"\ntext 14 \"A\"\ninsert 13 0 14\n\
             create 15 picture\ntext 15 \"B\"\ninsert 13 1 15",
        );
        let n = |id: u32| t.get(NodeId::new(id).unwrap()).unwrap();
        let plain = BoxStyle::default;
        let is = |id: u32, as_: Draw<'_>| assert_eq!(draw(n(id)), as_, "{id}");
        is(1, Draw::Box(plain()));
        let numbered = Draw::Items {
            style: plain(),
            start: Some(3),
        };
        is(2, numbered);
        is(3, Draw::Item(plain()));
        is(4, Draw::Quote(plain()));
        is(5, Draw::Code(plain(), "a  b\nc"));
        is(6, Draw::Table(plain()));
        for (id, header) in [(7, true), (9, false)] {
            let style = plain();
            is(id, Draw::TableRow { style, header });
        }
        for (id, align) in [(8, TextAlign::Left), (10, TextAlign::Right)] {
            let style = plain();
            is(id, Draw::Cell { style, align });
        }
        is(12, Draw::Rule(plain()));
        is(13, Draw::Box(plain()));
        for (id, src, alt) in [(14, Some("/a.png"), "A"), (15, None, "B")] {
            let style = plain();
            is(id, Draw::Picture { style, src, alt });
        }
        // As wide as its longest row, whichever that is.
        assert_eq!(columns(&t, n(6)), 2);
        assert_eq!(item_mark(Some(3), 0), "3.");
        assert_eq!(item_mark(Some(u32::MAX), 1), "4294967296.");
        assert_eq!(item_mark(None, 7), "•");
    }

    #[test]
    fn a_run_looks_as_its_element_and_its_properties_say() {
        let t = tree(
            "create 1 paragraph\nset 1 as_written=true\nroot 1\n\
             create 2 struck\ntext 2 \"a \"\ninsert 1 0 2\n\
             create 3 link\nset 3 bold=true href=\"/x\" italic=true\ntext 3 \" b\"\ninsert 1 1 3\n\
             create 4 code\nset 4 strikethrough=true\ntext 4 \"c\"\ninsert 1 2 4\n\
             create 5 text\nset 5 monospace=true\ntext 5 \"d\"\ninsert 1 3 5",
        );
        let runs = runs(&t, NodeId::new(1).unwrap());
        // Kept as written: collapsed, the second space would be gone.
        assert_eq!(format!("{}{}", runs[0].text, runs[1].text), "a  b");
        let looks = |id: u32| RunLooks::of(t.get(NodeId::new(id).unwrap()).unwrap());
        let none = RunLooks::default;
        let struck = RunLooks {
            struck: true,
            ..none()
        };
        assert_eq!(looks(2), struck);
        let link = RunLooks {
            strong: true,
            emphasis: true,
            link: true,
            ..none()
        };
        assert_eq!(looks(3), link);
        assert_eq!(
            looks(4),
            RunLooks {
                code: true,
                ..struck
            }
        );
        assert_eq!(
            looks(5),
            RunLooks {
                code: true,
                ..none()
            }
        );
    }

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
    fn a_node_looks_as_its_page_declared_in_the_states_it_can_be_in() {
        let t = tree(
            "create 1 box\nroot 1\nset 1 hover_background=#eeeeeeff pressed_opacity=80\n\
             create 2 button fallback=box\nset 2 focus_text_color=#0000ffff \
             disabled_opacity=40\ninsert 1 0 2\n\
             create 3 button fallback=box\nset 3 pending=true hover_background=#eeeeeeff \
             disabled_opacity=40\ninsert 1 1 3\n\
             create 4 box\ninsert 1 2 4",
        );
        let looks = |id: u32| StateLooks::of(t.get(NodeId::new(id).unwrap()).unwrap());
        let color = |c| Some(rweb_view::Color::from_rgba(c));
        let none = StateStyle::default();
        let one = looks(1);
        assert_eq!(one.hover.background, color(0xeeee_eeff));
        assert_eq!(one.pressed.opacity, Some(80));
        assert_eq!((one.always, one.focus), (none, none));
        // Declared for a state it is not in: not drawn.
        let two = looks(2);
        assert_eq!(two.focus.text_color, color(0x0000_ffff));
        assert_eq!(two.always, none);
        // Busy: the disabled state, whatever else is said to hold.
        let three = looks(3);
        assert_eq!(three.always.opacity, Some(40));
        for look in [three.focus, three.hover, three.pressed] {
            assert_eq!(look, three.always);
        }
        assert!(looks(4).is_empty() && !three.is_empty());
    }

    #[test]
    fn a_closed_disclosure_hides_what_it_toggles() {
        let t = Rc::new(tree(
            "create 1 box\nroot 1\n\
             create 2 disclosure fallback=box\nset 2 checked=true toggles=\"more\"\ninsert 1 0 2\n\
             create 3 box\nset 3 key=\"more\"\ninsert 1 1 3",
        ));
        let (button, more) = (NodeId::new(2).unwrap(), NodeId::new(3).unwrap());
        assert_eq!(
            draw(t.get(button).unwrap()),
            Draw::Disclosure {
                style: BoxStyle::default(),
                disabled: false
            }
        );
        assert!(is_control(t.get(button).unwrap().kind()));
        let f = PageFrame::new(t.clone());
        assert!(!f.hides(more) && !f.hides(button));
        let mut controls = f.controls().clone();
        controls
            .act(&t, rweb_view::Action::Toggle(button), &Limits::DEFAULT)
            .unwrap();
        let f = PageFrame::with_controls(t, controls);
        assert!(f.hides(more) && !f.hides(button));
    }

    /// Every kind of node there is, where one can be, as nodes 1 to 40, and what opens three of them.
    const EVERYTHING: &str = "create 1 box\nroot 1\n\
        create 2 text\ninsert 1 0 2\ncreate 3 form fallback=box\ninsert 1 1 3\n\
        create 4 button fallback=box\ninsert 3 0 4\ncreate 5 text_input fallback=text\ninsert 3 1 5\n\
        create 6 text_area fallback=text\ninsert 3 2 6\ncreate 7 checkbox fallback=box\ninsert 3 3 7\n\
        create 8 switch fallback=box\ninsert 3 4 8\ncreate 9 radio_group fallback=box\ninsert 3 5 9\n\
        create 10 option fallback=text\nset 10 value=\"a\"\ninsert 9 0 10\n\
        create 11 select fallback=box\ninsert 3 6 11\n\
        create 12 option fallback=text\nset 12 value=\"b\"\ninsert 11 0 12\n\
        create 13 paragraph fallback=box\ninsert 1 2 13\ncreate 14 strong fallback=text\ninsert 13 0 14\n\
        create 15 emphasis fallback=text\ninsert 13 1 15\ncreate 16 code fallback=text\ninsert 13 2 16\n\
        create 17 link fallback=text\nset 17 href=\"/a\"\ninsert 13 3 17\n\
        create 18 struck\ninsert 13 4 18\ncreate 19 heading fallback=box\nset 19 heading_level=2\ninsert 1 3 19\n\
        create 20 image fallback=text\nset 20 src=\"/a.png\" image_width=321 image_height=123\ninsert 1 4 20\n\
        create 21 link_box fallback=box\nset 21 href=\"/b\"\ninsert 1 5 21\n\
        create 22 disclosure fallback=box\nset 22 checked=true toggles=\"it\"\ninsert 1 6 22\n\
        create 23 scroll fallback=box\nset 23 key=\"it\"\ninsert 1 7 23\n\
        create 24 list fallback=box\nset 24 total_rows=9 row_height=20\ninsert 1 8 24\n\
        create 25 row fallback=box\nset 25 row_index=0\ninsert 24 0 25\n\
        create 26 list_rest fallback=box\ninsert 24 1 26\n\
        create 27 dialog fallback=box\nset 27 key=\"d\"\ninsert 1 9 27\n\
        create 28 popover fallback=box\nset 28 key=\"p\"\ninsert 1 10 28\n\
        create 29 menu fallback=box\nset 29 key=\"m\"\ninsert 1 11 29\n\
        create 30 article\ninsert 1 12 30\ncreate 31 item_list\ninsert 30 0 31\n\
        create 32 item\ninsert 31 0 32\ncreate 33 quote\ninsert 30 1 33\n\
        create 34 code_block\ninsert 30 2 34\ncreate 35 table\ninsert 30 3 35\n\
        create 36 table_row\ninsert 35 0 36\ncreate 37 table_cell\ninsert 36 0 37\n\
        create 38 rule\ninsert 30 4 38\ncreate 39 figure\ninsert 30 5 39\n\
        create 40 picture\ninsert 39 0 40\n\
        create 41 disclosure fallback=box\nset 41 checked=false toggles=\"d\"\ninsert 1 13 41\n\
        create 42 disclosure fallback=box\nset 42 checked=false toggles=\"p\"\ninsert 1 14 42\n\
        create 43 disclosure fallback=box\nset 43 checked=false toggles=\"m\"\ninsert 1 15 43\n";

    /// The lengths of a page are the only numbers with a point in what a node draws: at another size each
    /// of them is another one, and nothing else is.
    #[test]
    fn every_length_a_node_draws_is_at_the_other_size() {
        use rweb_view::vocab::{Prop, ValueType};
        use std::collections::BTreeSet;
        let lengths = Prop::ALL.map(|p| (p, p.ty()));
        let lengths = lengths.into_iter().filter(|(_, t)| *t == ValueType::Length);
        // Each with a number of its own.
        let set: Vec<(&str, f32)> = lengths
            .enumerate()
            .map(|(n, (prop, _))| (prop.name(), 3.25 + n as f32))
            .collect();
        assert!(!set.is_empty());
        let all: String = set.iter().map(|(p, n)| format!(" {p}={n}px")).collect();
        let ops: String = (1..=40).map(|id| format!("set {id}{all}\n")).collect();
        let t = tree(&format!("{EVERYTHING}{ops}"));
        let numbers = |d: Draw<'_>| -> (Vec<f32>, String) {
            let text = format!("{d:?}");
            let is_number = |part: &&str| part.contains('.') && part.parse::<f32>().is_ok();
            let parts = text.split(|c: char| !c.is_ascii_digit() && c != '.');
            let numbers: Vec<_> = parts.filter(is_number).collect();
            let rest = (numbers.iter()).fold(text.clone(), |rest, n| rest.replacen(n, "_", 1));
            let numbers = numbers.iter().map(|n| n.parse().unwrap()).collect();
            (numbers, rest)
        };
        let twice = TextSize::of_percent(200).unwrap();
        let (mut kinds, mut drawn) = (BTreeSet::new(), Vec::new());
        for (_, node, _) in t.walk() {
            kinds.extend(node.kind().drawn().map(Element::tag));
            let (by_itself, rest) = numbers(draw(node));
            let (larger, same) = numbers(draw(node).at(twice));
            let doubled: Vec<f32> = by_itself.iter().map(|n| n * 2.0).collect();
            assert_eq!(larger, doubled, "{:?}", draw(node));
            assert_eq!(rest, same);
            assert_eq!(draw(node).at(TextSize::NORMAL), draw(node));
            drawn.extend(by_itself);
        }
        let every: BTreeSet<_> = Element::ALL.iter().map(|e| e.tag()).collect();
        assert_eq!(kinds, every, "a kind of node that is not looked at");
        // Each length is drawn by some of them.
        for (prop, n) in set {
            assert!(drawn.contains(&n), "{prop}");
        }
        assert!(drawn.contains(&321.0) && drawn.contains(&123.0));
        // A border that is there is seen at each size.
        let half = TextSize::of_percent(50).unwrap();
        let border = |border_width| {
            let style = BoxStyle {
                border_width,
                ..BoxStyle::default()
            };
            style.at(half).border_width
        };
        assert_eq!([0.0, 1.0, 4.0].map(border), [0.0, 1.0, 2.0]);
    }

    #[test]
    fn a_page_s_texts_are_those_it_draws() {
        let t = Rc::new(tree(
            "create 1 box\nroot 1\n\
             create 2 paragraph\ninsert 1 0 2\n\
             create 3 text\ntext 3 \" Two \"\ninsert 2 0 3\n\
             create 4 strong\ntext 4 \" words\"\ninsert 2 1 4\n\
             create 5 button fallback=box\ninsert 1 1 5\n\
             create 6 text\ntext 6 \"Go\"\ninsert 5 0 6\n\
             create 7 disclosure fallback=box\nset 7 checked=false toggles=\"more\"\ninsert 1 2 7\n\
             create 8 text\ntext 8 \"More\"\ninsert 7 0 8\n\
             create 9 box\nset 9 key=\"more\"\ninsert 1 3 9\n\
             create 10 text\ntext 10 \"hidden\"\ninsert 9 0 10\n\
             create 11 dialog fallback=box\nset 11 key=\"ask\"\ninsert 1 4 11\n\
             create 12 text\ntext 12 \"Sure?\"\ninsert 11 0 12\n\
             create 13 text_input fallback=text\ntext 13 \"typed\"\ninsert 1 5 13\n\
             create 14 select fallback=box\ninsert 1 6 14\n\
             create 15 option fallback=text\nset 15 value=\"r\"\ntext 15 \"Red\"\ninsert 14 0 15\n\
             create 16 code_block\ntext 16 \"a  b\"\ninsert 1 7 16\n\
             create 17 picture\ntext 17 \"A chair\"\ninsert 1 8 17\n\
             create 18 picture\nset 18 src=\"/a.png\"\ntext 18 \"A lamp\"\ninsert 1 9 18\n\
             create 19 paragraph\ninsert 1 10 19\n\
             create 20 disclosure fallback=box\nset 20 checked=false toggles=\"ask\"\ninsert 1 11 20\n\
             create 21 list fallback=box\nset 21 total_rows=9 row_height=20\ninsert 1 12 21\n\
             create 22 row fallback=box\nset 22 row_index=0\ninsert 21 0 22\n\
             create 23 text\ntext 23 \"A row\"\ninsert 22 0 23\n\
             create 24 list_rest fallback=box\ninsert 21 1 24\n\
             create 25 text\ntext 25 \"8 more\"\ninsert 24 0 25",
        ));
        let f = PageFrame::new(t.clone());
        let texts = |f: &PageFrame| {
            let shown = f.shown_texts();
            shown
                .map(|s| (s.node.get(), s.text))
                .collect::<Vec<(u32, String)>>()
        };
        let mut expected: Vec<_> = [
            (2, "Two words"),
            (6, "Go"),
            (8, "More"),
            (15, "Red"),
            (16, "a  b"),
            (17, "A chair"),
            (23, "A row"),
        ]
        .map(|(id, text)| (id, text.to_owned()))
        .into();
        assert_eq!(texts(&f), expected);

        // What the user opens is shown, and found.
        let mut controls = f.controls().clone();
        let disclosure = NodeId::new(7).unwrap();
        controls
            .act(&t, rweb_view::Action::Toggle(disclosure), &Limits::DEFAULT)
            .unwrap();
        let f = PageFrame::with_controls(t, controls);
        expected.insert(3, (10, "hidden".to_owned()));
        assert_eq!(texts(&f), expected);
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
