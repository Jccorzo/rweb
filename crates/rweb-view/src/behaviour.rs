//! What a page declares ahead of time and the browser carries out by itself (`docs/VIEW.md`,
//! section 17). None of it runs page code, and none of it sends the page anything by itself.
//!
//! **State styles**: how a node's look differs while the pointer is over it, while it has the
//! focus, while it is pressed and while it is disabled ([`State`]). A drawing asks
//! [`StateStyle::laid`] for what to lay over the node's own style, and an HTML writer turns the
//! same properties into CSS for the real pseudo-classes ([`crate::html::stylesheet`]).
//!
//! **Disclosures**: a node that shows or hides another ([`crate::Element::Disclosure`]). Which
//! node each one toggles is settled when a batch is applied, and kept with the tree
//! ([`Tree::toggled`]), so a tree never holds one that toggles nothing. Whether the node is shown
//! is the disclosure's state, which the user moves and the page writes like any control's
//! ([`crate::Controls`]); what is hidden is [`crate::Controls::hidden`]. One that toggles a dialog,
//! popover or menu opens and closes it: [`crate::overlay`].
//!
//! **Shortcuts**: a key that activates a node while the page has the focus ([`Shortcut`]). The
//! keys a page may not bind are one list, [`crate::vocab::RESERVED_KEYS`], which the check of a
//! batch reads and the browser binds its own shortcuts from. Which node a key activates now is
//! [`crate::Controls::shortcut`].

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

use crate::control::ControlKind;
use crate::error::ErrorKind;
use crate::op::NodeId;
use crate::overlay::{Overlay, OverlayKind};
use crate::tree::{Node, NodeKind, Tree};
use crate::value::{Color, Props};
use crate::vocab::{Element, RESERVED_KEYS, SHORTCUT_KEYS, State, TYPED_SHORTCUT_KEYS, Value};

/// What a node's look is in a state, where it differs: each style the page declared.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StateStyle {
    /// The background color.
    pub background: Option<Color>,
    /// The color of text in the node and its descendants.
    pub text_color: Option<Color>,
    /// The border color.
    pub border_color: Option<Color>,
    /// How opaque the node and all in it are, 0 to 100 percent.
    pub opacity: Option<u32>,
}

impl StateStyle {
    /// What a node with properties `p` declares for `state`.
    pub fn of(p: &Props, state: State) -> Self {
        let color = |prop| match p.get(prop) {
            Some(Value::Color(c)) => Some(*c),
            _ => None,
        };
        Self {
            background: color(state.background()),
            text_color: color(state.text_color()),
            border_color: color(state.border_color()),
            opacity: match p.get(state.opacity()) {
                Some(Value::Count(n)) => Some(*n),
                _ => None,
            },
        }
    }

    /// Declares this as the look of a node with properties `p` in `state`: what [`StateStyle::of`]
    /// reads. A style it leaves out stays as `p` has it.
    pub fn declare(&self, p: &mut Props, state: State) {
        for (prop, color) in [
            (state.background(), self.background),
            (state.text_color(), self.text_color),
            (state.border_color(), self.border_color),
        ] {
            if let Some(c) = color {
                p.put(prop, Value::Color(c));
            }
        }
        if let Some(percent) = self.opacity {
            p.put(state.opacity(), Value::Count(percent));
        }
    }

    /// With this background color.
    pub fn bg(self, color: Color) -> Self {
        Self {
            background: Some(color),
            ..self
        }
    }

    /// With this color of text, in the node and its descendants.
    pub fn text_color(self, color: Color) -> Self {
        Self {
            text_color: Some(color),
            ..self
        }
    }

    /// With this border color.
    pub fn border_color(self, color: Color) -> Self {
        Self {
            border_color: Some(color),
            ..self
        }
    }

    /// As opaque as this, 0 to 100 percent, with all in it.
    pub fn opacity(self, percent: u32) -> Self {
        Self {
            opacity: Some(percent),
            ..self
        }
    }

    /// Whether it changes nothing.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// This style with `over` laid over it: what `over` declares shows, and the rest stays.
    pub fn with(self, over: Self) -> Self {
        Self {
            background: over.background.or(self.background),
            text_color: over.text_color.or(self.text_color),
            border_color: over.border_color.or(self.border_color),
            opacity: over.opacity.or(self.opacity),
        }
    }

    /// What a node of `kind` with properties `p` lays over its own style while the states `on`
    /// says hold: each one's style over the one before ([`State::ALL`]'s order). A node the user
    /// cannot use ([`unusable`]) is in the disabled state and in no other, whatever `on` says.
    pub fn laid(kind: NodeKind, p: &Props, on: impl Fn(State) -> bool) -> Self {
        if unusable(kind, p) {
            return Self::of(p, State::Disabled);
        }
        State::ALL
            .into_iter()
            .filter(|s| *s != State::Disabled && on(*s))
            .fold(Self::default(), |laid, s| laid.with(Self::of(p, s)))
    }
}

/// Whether the user cannot use a node of `kind` with properties `p`: it is disabled, or a button
/// that is pending. What the disabled state of a node is, wherever it is asked.
pub fn unusable(kind: NodeKind, p: &Props) -> bool {
    p.disabled() == Some(true)
        || (kind == NodeKind::Known(Element::Button) && p.pending() == Some(true))
}

/// How many styles of states `p` declares ([`crate::Limits::max_state_styles`] counts them over
/// a whole tree).
pub(crate) fn state_styles(p: &Props) -> usize {
    p.iter()
        .filter(|(prop, _)| State::of(*prop).is_some())
        .count()
}

/// Why a disclosure cannot toggle what it names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToggleError {
    /// No node has the key.
    Missing,
    /// Several nodes have it.
    Ambiguous,
    /// The node is text, a run of text or an option, which has no box to hide.
    NoBox,
    /// The node is the disclosure itself, or around it: hiding it would hide what shows it.
    Around,
    /// Another disclosure toggles the node: which of the two says whether it is shown?
    Shared,
}

impl fmt::Display for ToggleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Missing => "no node has that key",
            Self::Ambiguous => "several nodes have that key",
            Self::NoBox => "the node has no box of its own",
            Self::Around => "the node is the disclosure itself, or around it",
            Self::Shared => "another disclosure toggles the node",
        })
    }
}

/// Whether a node of `kind` has a box of its own, which can be shown or hidden.
pub(crate) fn has_box(kind: NodeKind) -> bool {
    !matches!(
        kind.drawn(),
        Some(
            Element::Text
                | Element::Strong
                | Element::Emphasis
                | Element::Code
                | Element::Link
                | Element::Struck
                | Element::Option
        )
    )
}

/// Nodes by what they are called: their key, or their name in a form.
#[derive(Default)]
pub(crate) struct Names<'a>(HashMap<&'a str, Option<NodeId>>);

impl<'a> Names<'a> {
    /// `id` is called `name`; whether no other was.
    pub(crate) fn add(&mut self, name: &'a str, id: NodeId) -> bool {
        let first = !self.0.contains_key(name);
        self.0.insert(name, first.then_some(id));
        first
    }

    /// The node called `name`: `Some(None)` when several are.
    pub(crate) fn get(&self, name: &str) -> Option<Option<NodeId>> {
        self.0.get(name).copied()
    }

    /// How many names there are.
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }
}

/// The nodes of a tree that others name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Named {
    /// The node each disclosure toggles.
    pub(crate) toggles: BTreeMap<NodeId, NodeId>,
    /// What each dialog, popover and menu is.
    pub(crate) overlays: BTreeMap<NodeId, Overlay>,
}

/// The node each disclosure of `tree` toggles, and what each overlay is, or what is wrong with the
/// first one in document order that names none it may: disclosures first. Each node of the tree is
/// looked at once.
pub(crate) fn resolve(tree: &Tree) -> Result<Named, ErrorKind> {
    let mut named: Vec<(NodeId, &str)> = Vec::new();
    let mut overlays: Vec<(NodeId, OverlayKind)> = Vec::new();
    let mut keyed = Names::default();
    for (id, node, _) in tree.walk() {
        if let Some(key) = node.props().key() {
            keyed.add(key, id);
        }
        if node.kind() == NodeKind::Known(Element::Disclosure) {
            named.push((id, node.props().toggles().unwrap_or("")));
        }
        overlays.extend(OverlayKind::of(node.kind()).map(|kind| (id, kind)));
    }
    let (toggles, openers) = resolve_toggles(tree, named, &keyed)
        .map_err(|(node, why)| ErrorKind::BadToggle { node, why })?;
    let overlays = crate::overlay::resolve(tree, &overlays, &toggles, &openers, &keyed)
        .map_err(|(node, why)| ErrorKind::BadOverlay { node, why })?;
    Ok(Named { toggles, overlays })
}

/// Nodes by a node each of them is about.
type ByNode = BTreeMap<NodeId, NodeId>;

/// The node each disclosure of `tree`, `named` with the key it names, toggles; and the disclosure
/// of each such node.
fn resolve_toggles(
    tree: &Tree,
    named: Vec<(NodeId, &str)>,
    keyed: &Names<'_>,
) -> Result<(ByNode, ByNode), (NodeId, ToggleError)> {
    let mut toggles = ByNode::new();
    let mut openers = ByNode::new();
    for (id, key) in named {
        let target = match keyed.get(key) {
            None => return Err((id, ToggleError::Missing)),
            Some(Some(one)) => one,
            Some(None) => return Err((id, ToggleError::Ambiguous)),
        };
        if !tree.get(target).is_some_and(|n| has_box(n.kind())) {
            return Err((id, ToggleError::NoBox));
        }
        if within(tree, id, |n| n == target) {
            return Err((id, ToggleError::Around));
        }
        if openers.insert(target, id).is_some() {
            return Err((id, ToggleError::Shared));
        }
        toggles.insert(id, target);
    }
    Ok((toggles, openers))
}

/// The nodes of `tree` as [`Tree::walk`] gives them, each with whether it shows: neither it nor
/// what it is in is one of `hidden`, which [`Controls::hidden`](crate::Controls::hidden) says.
pub fn walk<'a>(
    tree: &'a Tree,
    hidden: &'a BTreeSet<NodeId>,
) -> impl Iterator<Item = (NodeId, &'a Node, usize, bool)> {
    // The depth of the hidden node the walk is in.
    let mut under: Option<usize> = None;
    tree.walk().map(move |(id, n, depth)| {
        if under.is_none_or(|d| depth <= d) {
            under = hidden.contains(&id).then_some(depth);
        }
        (id, n, depth, under.is_none())
    })
}

/// Follows a [`walk`] and says of each node whether it is `top` or in it, without going up from
/// it: a page may hold very many nodes, all of them deep.
pub(crate) struct Within {
    top: NodeId,
    /// How deep `top` is, while the walk is in it.
    at: Option<usize>,
}

impl Within {
    pub(crate) fn new(top: NodeId) -> Self {
        Self { top, at: None }
    }

    /// The walk is at node `id`, this deep.
    pub(crate) fn has(&mut self, id: NodeId, depth: usize) -> bool {
        if id == self.top {
            self.at = Some(depth);
        } else if self.at.is_some_and(|top| depth <= top) {
            self.at = None;
        }
        self.at.is_some()
    }
}

/// Whether `node` of `tree`, or a node around it, is one `is` says.
pub(crate) fn within(tree: &Tree, node: NodeId, is: impl Fn(NodeId) -> bool) -> bool {
    let mut cur = Some(node);
    while let Some(id) = cur {
        if is(id) {
            return true;
        }
        cur = tree.get(id).and_then(|n| n.parent());
    }
    false
}

/// Who does something of its own with a key a page may not bind
/// ([`crate::vocab::RESERVED_KEYS`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KeyOwner {
    /// The browser: the key is one of its shortcuts.
    Browser,
    /// The browser, in a page: the key scrolls, moves the focus or edits text.
    Page,
    /// The web browsers that show the same pages.
    Web,
}

/// Why a page may not bind a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShortcutError {
    /// It is not written as a key a shortcut may name.
    Malformed,
    /// Somebody else does something with it.
    Reserved(KeyOwner),
}

impl fmt::Display for ShortcutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Malformed => "it is no key a shortcut may name",
            Self::Reserved(KeyOwner::Browser) => "it is a shortcut of the browser's",
            Self::Reserved(KeyOwner::Page) => "the browser does something with it in every page",
            Self::Reserved(KeyOwner::Web) => "web browsers do something with it",
        })
    }
}

/// A key the user pressed, with the modifiers they held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Keystroke<'a> {
    /// The character it types, in either case; or its name, for one that types none (`enter`).
    pub key: &'a str,
    /// Whether command (on macOS) or control (elsewhere) was held.
    pub secondary: bool,
    /// Whether shift was held.
    pub shift: bool,
    /// Whether any other modifier was held.
    pub other: bool,
}

/// A key a page binds: the value of a node's `shortcut` (`docs/VIEW.md`, section 17).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Shortcut {
    secondary: bool,
    /// Whether shift is held; `None` for a key named by the character it types, which says so
    /// itself on the keyboards that need it.
    shift: Option<bool>,
    key: &'static str,
}

impl Shortcut {
    /// The key `chord` names, or why a page may not bind it. There is one way to write each key,
    /// so two pages that bind the same one say the same.
    pub fn parse(chord: &str) -> Result<Self, ShortcutError> {
        if let Some((_, owner)) = RESERVED_KEYS.iter().find(|(c, _)| *c == chord) {
            return Err(ShortcutError::Reserved(*owner));
        }
        let held = |rest: &mut &str, modifier: &str| {
            let without = rest.strip_prefix(modifier);
            *rest = without.unwrap_or(rest);
            without.is_some()
        };
        let mut rest = chord;
        let secondary = held(&mut rest, "secondary-");
        let shift = held(&mut rest, "shift-");
        let named = |keys: &[&'static str]| keys.iter().copied().find(|k| *k == rest);
        if let Some(key) = named(&SHORTCUT_KEYS) {
            return Ok(Self {
                secondary,
                shift: Some(shift),
                key,
            });
        }
        match named(&TYPED_SHORTCUT_KEYS) {
            Some(key) if !shift => Ok(Self {
                secondary,
                shift: None,
                key,
            }),
            _ => Err(ShortcutError::Malformed),
        }
    }

    /// Whether `stroke` is this key.
    pub fn is(&self, stroke: &Keystroke<'_>) -> bool {
        !stroke.other
            && self.secondary == stroke.secondary
            && self.shift.is_none_or(|shift| shift == stroke.shift)
            && self.key.eq_ignore_ascii_case(stroke.key)
    }

    /// This key as `aria-keyshortcuts` says it, with `secondary` the name of the modifier that
    /// `secondary-` is (`Control`, or `Meta` for command).
    pub fn aria(&self, secondary: &str) -> String {
        let mut out = String::new();
        if self.secondary {
            out.push_str(secondary);
            out.push('+');
        }
        if self.shift == Some(true) {
            out.push_str("Shift+");
        }
        let mut key = self.key.chars();
        out.extend(key.next().map(|c| c.to_ascii_uppercase()));
        out.push_str(key.as_str());
        out
    }
}

/// How many keys `p` binds ([`crate::Limits::max_shortcuts`] counts them over a whole tree).
pub(crate) fn shortcuts(p: &Props) -> usize {
    usize::from(p.shortcut().is_some())
}

/// Whether a key may activate a node of `kind`: what the user activates by a press, so not a
/// text input or a list of options, which are used in other ways.
pub(crate) fn takes_shortcut(kind: NodeKind) -> bool {
    match ControlKind::of(kind) {
        Some(ControlKind::Checkbox | ControlKind::Switch | ControlKind::Disclosure) => true,
        Some(_) => false,
        // What of the rest takes a press is what takes the focus.
        None => true,
    }
}
