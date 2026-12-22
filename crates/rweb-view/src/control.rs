//! Controls: the reader's side of text inputs, checkboxes, switches, radio groups, selects,
//! buttons and forms (`docs/VIEW.md`, section 14).
//!
//! The reader owns what the user does with a control: a text input's value, caret, selection
//! and composition, every control's state, and the focus. A producer writes a control's value
//! too (a text input's text, a checkbox's `checked`, a list's `value`), and each write carries
//! the edit count the producer last saw for the control (its `edits` property). [`Controls`]
//! holds the user's side, and [`Controls::apply`] is the one place a batch reaches a reader's
//! tree and its controls together, so the one rule ([`decide`]) applies to every write:
//!
//! | The control | The write's count | Outcome |
//! |---|---|---|
//! | any | lower than a count the producer wrote before | the batch is refused (`edits_backwards`) |
//! | any | higher than the user's count | the batch is refused (`edits_ahead`) |
//! | any | lower than the user's count | dropped: the user changed it since ([`Write::Stale`]) |
//! | a text input with the focus | the user's count | dropped: never overwritten while focused ([`Write::Focused`]) |
//! | otherwise | the user's count | applied ([`Write::Applied`]) |
//!
//! A dropped write changes nothing else: the rest of its batch applies. Creating a control
//! sets its state from the producer's value, with no edits (a reader that joins a page the
//! user already changed starts each control at the count its first snapshot carries). The edit count starts at 0, goes
//! up by one per user edit and never goes down while the node lives; a snapshot keeps the
//! state of every control whose node and kind it keeps.
//!
//! What the user does reaches the controls as an [`Action`] ([`Controls::act`]), which
//! returns the events to send: a value report as the input's `report` mode says, a change,
//! a submit with every named control's state. [`taken`] is the other side of that: what the page
//! takes of an event that came up.
//!
//! An input that reports at each edit may ask for a **quiet time** (`docs/VIEW.md`, section 17):
//! its report then waits until the user has not typed for that long. The controls have no clock:
//! the reader says what time it is ([`Controls::tick`], which returns the report once it is due)
//! and asks when to say it next ([`Controls::next_report`]). When a report is due is worked out
//! from the time of the last edit whenever it is asked, never kept. A report that waits goes
//! before anything else the user does that the page hears of, and with the focus.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::Duration;

use crate::behaviour::{Keystroke, Shortcut};
use crate::error::{Error, ErrorKind};
use crate::event::Event;
use crate::limits::Limits;
use crate::op::{NodeId, Op, PropEntry, decode_located};
use crate::produce::BatchKind;
use crate::tree::{Applied, NodeKind, Tree};
use crate::vocab::{Element, Prop, Report, Value};
use crate::wire::{Reader, len_u32, put_uleb};

/// What kind of control a node is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ControlKind {
    /// A single-line text input.
    TextInput,
    /// A multi-line text input.
    TextArea,
    /// A checkbox.
    Checkbox,
    /// A switch.
    Switch,
    /// A group of radio choices.
    RadioGroup,
    /// A select.
    Select,
    /// A disclosure: on while the node it toggles is shown. It is no control of a form.
    Disclosure,
}

impl ControlKind {
    /// The control a node of `kind` is, if it is one.
    pub fn of(kind: NodeKind) -> Option<Self> {
        match kind {
            NodeKind::Known(Element::TextInput) => Some(Self::TextInput),
            NodeKind::Known(Element::TextArea) => Some(Self::TextArea),
            NodeKind::Known(Element::Checkbox) => Some(Self::Checkbox),
            NodeKind::Known(Element::Switch) => Some(Self::Switch),
            NodeKind::Known(Element::RadioGroup) => Some(Self::RadioGroup),
            NodeKind::Known(Element::Select) => Some(Self::Select),
            NodeKind::Known(Element::Disclosure) => Some(Self::Disclosure),
            _ => None,
        }
    }

    /// Whether its value is text the user types.
    pub fn is_text(self) -> bool {
        matches!(self, Self::TextInput | Self::TextArea)
    }

    /// Whether it is a checkbox or switch.
    pub fn is_check(self) -> bool {
        matches!(self, Self::Checkbox | Self::Switch)
    }

    /// Whether its state is on or off: a checkbox's, a switch's or a disclosure's.
    pub fn is_on_off(self) -> bool {
        self.is_check() || self == Self::Disclosure
    }

    /// Whether what the user enters in it may be written down for the page that is started again
    /// ([`Controls::entered`]). It may in every control there is; one that takes a secret, such as
    /// a password, would answer no.
    pub fn may_be_kept(self) -> bool {
        match self {
            Self::TextInput
            | Self::TextArea
            | Self::Checkbox
            | Self::Switch
            | Self::RadioGroup
            | Self::Select
            | Self::Disclosure => true,
        }
    }

    /// Whether its state is one of its options.
    pub fn is_list(self) -> bool {
        matches!(self, Self::RadioGroup | Self::Select)
    }
}

/// A control's state: what the user sees, and what a change and a submit carry.
///
/// On the wire (`docs/VIEW.md`, section 14): one byte, `0` off, `1` on, `2` text, `3` an
/// option chosen, `4` none chosen; text and a chosen option's value follow as a length and
/// UTF-8 bytes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ControlValue {
    /// A checkbox or switch: on or off. A disclosure: on while what it toggles is shown.
    Checked(bool),
    /// A text input's text.
    Text(String),
    /// A radio group or select: the `value` of the option chosen, if one is.
    Chosen(Option<String>),
}

impl ControlValue {
    /// Appends its bytes.
    pub(crate) fn encode_into(&self, out: &mut Vec<u8>) {
        match self {
            Self::Checked(false) => out.push(0),
            Self::Checked(true) => out.push(1),
            Self::Text(t) => {
                out.push(2);
                put_uleb(out, len_u32(t.len()));
                out.extend_from_slice(t.as_bytes());
            }
            Self::Chosen(Some(v)) => {
                out.push(3);
                put_uleb(out, len_u32(v.len()));
                out.extend_from_slice(v.as_bytes());
            }
            Self::Chosen(None) => out.push(4),
        }
    }

    pub(crate) fn decode(p: &mut Reader<'_>, limits: &Limits) -> Result<Self, Error> {
        let at = p.offset();
        Ok(match p.byte()? {
            0 => Self::Checked(false),
            1 => Self::Checked(true),
            2 => {
                let n = p.uleb()? as usize;
                Self::Text(crate::event::string(
                    p,
                    Some(n),
                    limits.max_input_bytes,
                    true,
                )?)
            }
            3 => {
                let n = p.uleb()? as usize;
                Self::Chosen(Some(crate::event::string(
                    p,
                    Some(n),
                    limits.max_value_bytes,
                    false,
                )?))
            }
            4 => Self::Chosen(None),
            _ => {
                return Err(Error {
                    offset: at,
                    kind: ErrorKind::BadState,
                });
            }
        })
    }

    /// Its text, for a text input.
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text(t) => Some(t),
            _ => None,
        }
    }

    /// Whether it is on, for a checkbox or switch.
    pub fn checked(&self) -> Option<bool> {
        match self {
            Self::Checked(c) => Some(*c),
            _ => None,
        }
    }

    /// The option chosen, for a radio group or select.
    pub fn chosen(&self) -> Option<&str> {
        match self {
            Self::Chosen(c) => c.as_deref(),
            _ => None,
        }
    }
}

/// One control of a form, as a submit carries it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    /// The control's node.
    pub node: NodeId,
    /// Its name.
    pub name: String,
    /// Its edit count.
    pub edits: u32,
    /// Its state.
    pub value: ControlValue,
}

impl Field {
    pub(crate) fn encode_into(&self, out: &mut Vec<u8>) {
        put_uleb(out, self.node.get());
        put_uleb(out, len_u32(self.name.len()));
        out.extend_from_slice(self.name.as_bytes());
        put_uleb(out, self.edits);
        self.value.encode_into(out);
    }

    pub(crate) fn decode(p: &mut Reader<'_>, limits: &Limits) -> Result<Self, Error> {
        let at = p.offset();
        let node = NodeId::new(p.uleb()?).ok_or(Error {
            offset: at,
            kind: ErrorKind::ZeroId,
        })?;
        let n = p.uleb()? as usize;
        let name = crate::event::string(p, Some(n), limits.max_value_bytes, false)?;
        let edits = p.uleb()?;
        let value = ControlValue::decode(p, limits)?;
        Ok(Self {
            node,
            name,
            edits,
            value,
        })
    }
}

/// Where the keyboard focus is in a page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Focus {
    /// Nowhere in the page.
    #[default]
    None,
    /// On a node.
    On(NodeId),
    /// On a text input whose input method holds uncommitted text: it is never reported and
    /// never overwritten.
    Composing(NodeId),
}

impl Focus {
    /// The node that has the focus.
    pub fn node(self) -> Option<NodeId> {
        match self {
            Self::None => None,
            Self::On(n) | Self::Composing(n) => Some(n),
        }
    }
}

/// The user's side of one control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Control {
    kind: ControlKind,
    value: ControlValue,
    /// The user's edits: up by one per edit, never down.
    edits: u32,
    /// The highest count the producer wrote.
    written: u32,
    /// The edit count of the last value the page was sent.
    reported: u32,
}

impl Control {
    /// What it is.
    pub fn kind(&self) -> ControlKind {
        self.kind
    }

    /// Its state, as the user sees it (a list's as given; [`Controls::shown`] is what is
    /// drawn and submitted).
    pub fn value(&self) -> &ControlValue {
        &self.value
    }

    /// The user's edit count.
    pub fn edits(&self) -> u32 {
        self.edits
    }

    /// Whether it holds something the user entered: they changed it, and it is more than whether
    /// they have a part of the page open.
    fn is_entry(&self) -> bool {
        self.edits > 0 && self.kind != ControlKind::Disclosure
    }
}

/// What became of a producer's write to a control.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Write {
    /// The control shows the producer's value.
    Applied,
    /// Dropped: the user changed the control after the state the write was based on.
    Stale,
    /// Dropped: the text input has the focus.
    Focused,
}

/// The rule for a producer's write to a control of `kind` based on `seen` edits, when the
/// user made `edits` and the control has the focus or not. The one decision every reader
/// makes ([`Controls::apply`] calls it); a count the producer cannot have seen is refused
/// before it gets here.
pub fn decide(kind: ControlKind, edits: u32, focused: bool, seen: u32) -> Write {
    if seen < edits {
        Write::Stale
    } else if kind.is_text() && focused {
        Write::Focused
    } else {
        Write::Applied
    }
}

/// What the user did, as [`Controls::act`] takes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// The focus moved to a node.
    Focus(NodeId),
    /// The focus left the page.
    Blur,
    /// An input method began (`true`) or ended (`false`) composing in the focused text input.
    Compose {
        /// The text input.
        node: NodeId,
        /// Whether it composes now.
        active: bool,
    },
    /// The user changed a text input's text (committed text only: while composing nothing
    /// counts).
    Edit {
        /// The text input.
        node: NodeId,
        /// Its whole text after the edit.
        text: String,
    },
    /// Enter in a single-line text input.
    Enter(NodeId),
    /// The user flipped a checkbox or switch, or opened or closed a disclosure.
    Toggle(NodeId),
    /// The user chose an option of a radio group or select.
    Choose {
        /// The radio group or select.
        node: NodeId,
        /// The option's `value`.
        value: String,
    },
    /// The user clicked or activated a node: a button, a clickable box or a disclosure.
    Activate(NodeId),
}

/// Why an action did nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlError {
    /// The node is not in the tree (the action raced a batch).
    NoSuchNode(NodeId),
    /// The node is not a control the action applies to.
    WrongKind(NodeId),
    /// The control or button is disabled.
    Disabled(NodeId),
    /// The text input is read-only.
    ReadOnly(NodeId),
    /// The button is pending.
    Pending(NodeId),
    /// The node cannot take the focus.
    NotFocusable(NodeId),
    /// The text input does not have the focus.
    NotFocused(NodeId),
    /// The text would be longer than the input's `max_length` characters.
    TooManyChars {
        /// Its characters.
        chars: usize,
        /// The input's `max_length`.
        limit: u32,
    },
    /// The text would be longer than [`Limits::max_input_bytes`].
    TooLong {
        /// Its bytes.
        bytes: usize,
        /// The limit.
        limit: usize,
    },
    /// A single-line input's text with a line break.
    LineBreak(NodeId),
    /// The list has no option with that value.
    NoSuchOption(NodeId),
    /// A submitting button outside any form.
    NoForm(NodeId),
    /// The submit would be larger than [`Limits::max_submit_bytes`].
    SubmitTooLarge {
        /// Its payload's size.
        bytes: usize,
        /// The limit.
        limit: usize,
    },
    /// The control's edit count is at its largest value.
    TooManyEdits(NodeId),
    /// No page's logic runs yet to take the submit or click ([`Phase::Waiting`]): the
    /// reader keeps the action and repeats it after [`Controls::takeover`].
    NotRunning(NodeId),
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoSuchNode(n) => write!(f, "node {n} is not in the page"),
            Self::WrongKind(n) => write!(f, "node {n} is not a control this applies to"),
            Self::Disabled(n) => write!(f, "node {n} is disabled"),
            Self::ReadOnly(n) => write!(f, "node {n} is read-only"),
            Self::Pending(n) => write!(f, "node {n} is busy"),
            Self::NotFocusable(n) => write!(f, "node {n} cannot take the focus"),
            Self::NotFocused(n) => write!(f, "node {n} does not have the focus"),
            Self::TooManyChars { chars, limit } => {
                write!(f, "{chars} characters is more than the {limit} allowed")
            }
            Self::TooLong { bytes, limit } => {
                write!(
                    f,
                    "{bytes} bytes is more than the {limit} a text input holds"
                )
            }
            Self::LineBreak(n) => write!(f, "node {n} holds a single line"),
            Self::NoSuchOption(n) => write!(f, "node {n} has no such option"),
            Self::NoForm(n) => write!(f, "node {n} submits, and is in no form"),
            Self::SubmitTooLarge { bytes, limit } => {
                write!(
                    f,
                    "the form's {bytes} bytes are more than the {limit} a submit holds"
                )
            }
            Self::TooManyEdits(n) => write!(f, "node {n} cannot count more edits"),
            Self::NotRunning(n) => write!(f, "node {n} waits for the page to run"),
        }
    }
}

impl std::error::Error for ControlError {}

/// Whether a page's logic runs to take what the user does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Phase {
    /// It runs: reports and submits are sent as they happen.
    #[default]
    Running,
    /// Not yet: the reader shows a frame the page's logic has not taken over. The user can
    /// type, toggle and choose; nothing is sent, and what changed is reported at
    /// [`Controls::takeover`]. A submit or click waits ([`ControlError::NotRunning`]).
    Waiting,
}

/// What a page that was started again keeps of the one before: see [`Controls::restarted`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Restarted {
    /// The controls of the fresh frame, waiting for its page to run ([`Phase::Waiting`]).
    pub controls: Controls,
    /// Each control of the page before that the fresh frame has too: its node there, and its
    /// node now. In the fresh frame's tree order.
    pub moved: Vec<(NodeId, NodeId)>,
    /// What the user entered that has no place in the fresh frame, in tree order.
    pub left: Vec<Left>,
}

/// What the user entered in a control that the page has no more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Left {
    /// What the control was called: its name, else its key.
    pub label: Option<String>,
    /// What it showed.
    pub value: ControlValue,
}

/// What a control is known by in a page that was started again, whose nodes are numbered anew:
/// its form, its kind and its name. A form goes by its name, else its key; a control without a
/// name goes by its key, and a disclosure by what it toggles.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Known {
    /// `None` outside any form; `Some(None)` in a form that has neither.
    form: Option<Option<String>>,
    kind: ControlKind,
    name: Option<String>,
    key: Option<String>,
}

impl Known {
    fn of(tree: &Tree, id: NodeId, kind: ControlKind) -> Self {
        let props = |n: NodeId| tree.get(n).map(|n| n.props());
        let name = |n: NodeId| props(n).and_then(|p| p.name()).map(str::to_owned);
        let key = |n: NodeId| props(n).and_then(|p| p.key()).map(str::to_owned);
        let named = match kind {
            ControlKind::Disclosure => props(id).and_then(|p| p.toggles()).map(str::to_owned),
            _ => name(id),
        };
        Self {
            form: form_of(tree, id).map(|f| name(f).or_else(|| key(f))),
            kind,
            key: if named.is_some() { None } else { key(id) },
            name: named,
        }
    }

    /// The controls of `tree` by what they are known by, except those known by the same: which
    /// of them is which, nothing says.
    fn all(tree: &Tree) -> BTreeMap<Self, NodeId> {
        let mut found: BTreeMap<Self, Vec<NodeId>> = BTreeMap::new();
        for (id, n, _) in tree.walk() {
            if let Some(kind) = ControlKind::of(n.kind()) {
                found.entry(Self::of(tree, id, kind)).or_default().push(id);
            }
        }
        found
            .into_iter()
            .filter_map(|(known, ids)| match ids[..] {
                [id] => Some((known, id)),
                _ => None,
            })
            .collect()
    }
}

/// The operations of the snapshot [`Controls::entered`] writes, its nodes numbered from 1.
#[derive(Default)]
struct Kept {
    ops: Vec<Op>,
    last: Option<NodeId>,
    children: BTreeMap<NodeId, u32>,
}

impl Kept {
    /// A new node, in nothing yet.
    fn node(&mut self, element: u32, fallback: u32, mut props: Vec<PropEntry>) -> NodeId {
        let id = NodeId::after(self.last);
        self.last = Some(id);
        self.ops.push(Op::Create {
            id,
            element,
            fallback,
        });
        if !props.is_empty() {
            props.sort_by_key(PropEntry::tag);
            self.ops.push(Op::Set { id, props });
        }
        id
    }

    /// Puts `child` last in `parent`.
    fn put(&mut self, parent: NodeId, child: NodeId) {
        let index = self.children.entry(parent).or_default();
        self.ops.push(Op::Insert {
            parent,
            index: *index,
            child,
        });
        *index += 1;
    }
}

/// The user's side of a page's controls, and the focus. See the module documentation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Controls {
    controls: BTreeMap<NodeId, Control>,
    focus: Focus,
    phase: Phase,
    /// The reader's time when it last said it; `None` when it never did, and then no report
    /// waits.
    now: Option<Duration>,
    /// The report that waits for its input's quiet time: at most one, the input's the user types
    /// in.
    waits: Option<Waits>,
}

/// A text input's report that waits until the user has not typed for the input's quiet time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Waits {
    node: NodeId,
    /// When the last edit was.
    since: Duration,
}

/// The state a producer gives node `id` of `tree`, a control of `kind`: its text, `checked`
/// or `value`.
fn written_value(tree: &Tree, id: NodeId, kind: ControlKind) -> ControlValue {
    let node = tree.get(id);
    match kind {
        ControlKind::TextInput | ControlKind::TextArea => {
            ControlValue::Text(node.and_then(|n| n.text()).unwrap_or("").to_owned())
        }
        ControlKind::Checkbox | ControlKind::Switch | ControlKind::Disclosure => {
            ControlValue::Checked(node.and_then(|n| n.props().checked()).unwrap_or(false))
        }
        ControlKind::RadioGroup | ControlKind::Select => {
            ControlValue::Chosen(node.and_then(|n| n.props().value()).map(str::to_owned))
        }
    }
}

/// The count a producer's write to node `id` of `tree` is based on.
fn seen(tree: &Tree, id: NodeId) -> u32 {
    tree.get(id).and_then(|n| n.props().edits()).unwrap_or(0)
}

/// The control whose value a batch operation writes, if it writes one: its text, `checked`
/// or `value`. A write of the count alone (`edits`) is not one: it changes what later writes
/// are based on, and nothing the user sees.
fn writes_value(op: &Op) -> Option<NodeId> {
    let touches = |tag: u32| matches!(Prop::from_tag(tag), Some(Prop::Value | Prop::Checked));
    match op {
        Op::Text { id, .. } => Some(*id),
        Op::Set { id, props } if props.iter().any(|p| touches(p.tag())) => Some(*id),
        Op::Clear { id, tags } if tags.iter().any(|t| touches(*t)) => Some(*id),
        _ => None,
    }
}

impl Controls {
    /// No controls, no focus, and a page that runs.
    pub fn new() -> Self {
        Self::default()
    }

    /// No controls and no focus, for a frame no page's logic runs for yet ([`Phase::Waiting`]).
    pub fn waiting() -> Self {
        Self {
            phase: Phase::Waiting,
            ..Self::default()
        }
    }

    /// Whether a page's logic takes what the user does.
    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// The user's side of control `node`.
    pub fn get(&self, node: NodeId) -> Option<&Control> {
        self.controls.get(&node)
    }

    /// Every control, by node.
    pub fn iter(&self) -> impl Iterator<Item = (NodeId, &Control)> + '_ {
        self.controls.iter().map(|(n, c)| (*n, c))
    }

    /// Where the focus is.
    pub fn focus(&self) -> Focus {
        self.focus
    }

    /// Forgets every control and the focus: the page they were of is gone. The phase stays.
    pub fn clear(&mut self) {
        *self = Self {
            phase: self.phase,
            now: self.now,
            ..Self::default()
        };
    }

    /// These controls once the logic of their page is gone, while the page is started again:
    /// the user goes on, nothing is sent, and what they enter is reported to the page that
    /// takes over ([`Phase::Waiting`]).
    pub fn without_page(self) -> Self {
        Self {
            phase: Phase::Waiting,
            waits: None,
            ..self
        }
    }

    /// The controls of `fresh`, the first frame of a page that was started again, when these
    /// are the controls of `before`, the tree of the page that is gone.
    ///
    /// The frame is a write like any other, by a page that saw none of the user's edits, and
    /// the one rule ([`decide`]) says what becomes of it: a control the user changed keeps what
    /// it shows, a text input with the focus is not overwritten, and every other control is as
    /// the frame says. The nodes are new, so a control is found by its form, kind and name (see
    /// [`Restarted::moved`]); one that several share is not guessed at. A kept control's edit
    /// count goes on from the old one, above the frame's, and is due to be reported. What has
    /// no place (the control is gone, or the choice is none of the list's options) is in
    /// [`Restarted::left`], for the reader to show.
    pub fn restarted(&self, before: &Tree, fresh: &Tree) -> Restarted {
        let mut out = Restarted {
            controls: Self::waiting(),
            ..Restarted::default()
        };
        let old = Known::all(before);
        let before_of: BTreeMap<NodeId, NodeId> = Known::all(fresh)
            .into_iter()
            .filter_map(|(known, now)| Some((now, *old.get(&known)?)))
            .collect();
        let mut kept = BTreeSet::new();
        for (id, n, _) in fresh.walk() {
            let Some(kind) = ControlKind::of(n.kind()) else {
                continue;
            };
            let count = seen(fresh, id);
            let mut control = Control {
                kind,
                value: written_value(fresh, id, kind),
                edits: count,
                written: count,
                reported: count,
            };
            if let Some(was) = before_of.get(&id)
                && let Some(c) = self.controls.get(was)
            {
                out.moved.push((*was, id));
                let focused = self.focus.node() == Some(*was);
                if focused && focusable(fresh, id) {
                    out.controls.focus = match self.focus {
                        Focus::Composing(_) => Focus::Composing(id),
                        _ => Focus::On(id),
                    };
                }
                let shown = self.shown(before, *was).unwrap_or_else(|| c.value.clone());
                match decide(kind, c.edits, focused, 0) {
                    Write::Applied => {}
                    Write::Focused => control.value = shown,
                    Write::Stale => {
                        let fits = shown
                            .chosen()
                            .is_none_or(|v| options(fresh, id).iter().any(|(_, o)| o == v));
                        // Counted above what the frame says, so the page is told of it.
                        if let Some(next) = count.checked_add(1).filter(|_| fits) {
                            control.value = shown;
                            control.edits = c.edits.max(next);
                            kept.insert(*was);
                        }
                    }
                }
            }
            out.controls.controls.insert(id, control);
        }
        for (id, _, _) in before.walk() {
            let Some(c) = self.controls.get(&id).filter(|c| c.is_entry()) else {
                continue;
            };
            let value = self.shown(before, id).unwrap_or_else(|| c.value.clone());
            // A text input the user emptied holds nothing to lose.
            if kept.contains(&id) || value.text() == Some("") {
                continue;
            }
            let props = before.get(id).map(|n| n.props());
            let label = props.and_then(|p| p.name().or_else(|| p.key()));
            out.left.push(Left {
                label: label.map(str::to_owned),
                value,
            });
        }
        out
    }

    /// Whether the user entered anything in these controls. What they opened or closed is
    /// nothing they entered: it is kept where it can be, and nobody is told when it is not.
    pub fn has_entries(&self) -> bool {
        self.controls.values().any(Control::is_entry)
    }

    /// What the user entered in these controls, those of `tree`, as a snapshot: each control
    /// they changed, with what it shows and its edit count, in its form, and nothing else of the
    /// page. A disclosure they opened or closed is there too, with an empty box for what it
    /// toggles ([`Controls::has_entries`] is false when there is nothing else). `None` when they
    /// changed none. For a page that is started again where neither the
    /// tree nor these controls can be kept (another document):
    /// [`Controls::restarted_from`] reads it there.
    ///
    /// A control known by the same as a changed one ([`Restarted::moved`]) is there too, without
    /// its state: which of the two it was has to stay unsaid.
    pub fn entered(&self, tree: &Tree) -> Option<Vec<u8>> {
        let mut same: BTreeMap<Known, Vec<NodeId>> = BTreeMap::new();
        for (id, n, _) in tree.walk() {
            if let Some(kind) = ControlKind::of(n.kind()).filter(|k| k.may_be_kept()) {
                same.entry(Known::of(tree, id, kind)).or_default().push(id);
            }
        }
        let changed = |id: &NodeId| self.controls.get(id).is_some_and(|c| c.edits > 0);
        same.retain(|_, ids| ids.iter().any(changed));
        if same.is_empty() {
            return None;
        }
        let kept: BTreeSet<NodeId> = same.into_values().flatten().collect();
        let mut out = Kept::default();
        let root = out.node(Element::Box.tag(), 0, Vec::new());
        let mut forms: BTreeMap<NodeId, NodeId> = BTreeMap::new();
        for (id, n, _) in tree.walk().filter(|(id, ..)| kept.contains(id)) {
            let named = |n: NodeId| {
                let props = tree.get(n).map(|n| n.props());
                let of = |prop, v: Option<&str>| {
                    v.map(|v| PropEntry::Value(prop, Value::String(v.to_owned())))
                };
                [
                    of(Prop::Key, props.and_then(|p| p.key())),
                    of(Prop::Name, props.and_then(|p| p.name())),
                    of(Prop::Toggles, props.and_then(|p| p.toggles())),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
            };
            let parent = match form_of(tree, id) {
                None => root,
                Some(form) => *forms.entry(form).or_insert_with(|| {
                    let node = out.node(Element::Form.tag(), 0, named(form));
                    out.put(root, node);
                    node
                }),
            };
            let mut props = named(id);
            let (mut text, mut option) = (None, None);
            if let Some(c) = self.controls.get(&id).filter(|c| c.edits > 0) {
                match self.shown(tree, id).unwrap_or_else(|| c.value.clone()) {
                    ControlValue::Text(t) => text = Some(t),
                    ControlValue::Checked(on) => {
                        props.push(PropEntry::Value(Prop::Checked, Value::Bool(on)));
                    }
                    ControlValue::Chosen(None) => {}
                    ControlValue::Chosen(Some(v)) => {
                        let value = PropEntry::Value(Prop::Value, Value::String(v));
                        props.push(value.clone());
                        option = Some(value);
                    }
                }
                props.push(PropEntry::Value(Prop::Edits, Value::Count(c.edits)));
            }
            let (element, fallback) = n.kind().tags();
            let control = out.node(element, fallback, props);
            if let Some(text) = text {
                out.ops.push(Op::Text { id: control, text });
            }
            // What a list shows is one of its options.
            if let Some(value) = option {
                let option = out.node(Element::Option.tag(), 0, vec![value]);
                out.put(control, option);
            }
            out.put(parent, control);
        }
        // A disclosure names a node of its page: one that is not there for its own sake.
        for target in kept.iter().filter_map(|id| tree.toggled(*id)) {
            let key = tree.get(target).and_then(|n| n.props().key());
            if let Some(key) = key.filter(|_| !kept.contains(&target))
                && !forms.contains_key(&target)
            {
                let key = PropEntry::Value(Prop::Key, Value::String(key.to_owned()));
                let node = out.node(Element::Box.tag(), 0, vec![key]);
                out.put(root, node);
            }
        }
        out.ops.push(Op::Root { id: root });
        Some(crate::op::encode(&out.ops))
    }

    /// [`Controls::restarted`] for `fresh`, when what the user entered in the page before is
    /// known by the snapshot `entered` alone ([`Controls::entered`]), read within `limits`.
    pub fn restarted_from(
        entered: &[u8],
        fresh: &Tree,
        limits: &Limits,
    ) -> Result<Restarted, Error> {
        let (mut before, mut controls) = (Tree::new(), Self::waiting());
        controls.apply(&mut before, BatchKind::Snapshot, entered, limits)?;
        Ok(controls.restarted(&before, fresh))
    }

    /// Applies batch `bytes` to `tree` and these controls together: the one place a batch
    /// reaches a reader (see the module documentation). A snapshot replaces `tree`. On
    /// error neither changes. Returns what the batch did, with what became of each write to a
    /// control ([`Applied::writes`]).
    pub fn apply(
        &mut self,
        tree: &mut Tree,
        kind: BatchKind,
        bytes: &[u8],
        limits: &Limits,
    ) -> Result<Applied, Error> {
        let (offsets, ops): (Vec<usize>, Vec<Op>) =
            decode_located(bytes, limits)?.into_iter().unzip();
        self.check_counts(tree, kind, &ops, |i| offsets[i])?;
        let mut applied = tree.apply_decoded(kind, ops, &offsets, bytes.len(), limits)?;
        applied.writes = self.sync(tree, kind, &applied);
        Ok(applied)
    }

    /// [`Controls::apply`] for operations in memory, checked as their bytes would be.
    pub fn apply_ops(
        &mut self,
        tree: &mut Tree,
        kind: BatchKind,
        ops: &[Op],
        limits: &Limits,
    ) -> Result<Applied, Error> {
        self.check_counts(tree, kind, ops, |i| {
            ops[..i].iter().map(Op::encoded_len).sum()
        })?;
        let mut applied = tree.apply_ops_located(kind, ops, limits)?;
        applied.writes = self.sync(tree, kind, &applied);
        Ok(applied)
    }

    /// Refuses a batch whose writes to controls carry a count the producer cannot have:
    /// lower than one it wrote before (in this batch too), or higher than the user's.
    fn check_counts(
        &self,
        tree: &Tree,
        kind: BatchKind,
        ops: &[Op],
        offset: impl Fn(usize) -> usize,
    ) -> Result<(), Error> {
        // The controls the batch creates, with the operation that does.
        let mut created: BTreeMap<NodeId, (ControlKind, usize)> = BTreeMap::new();
        // The last count the batch wrote for each control.
        let mut counted: BTreeMap<NodeId, u32> = BTreeMap::new();
        let refuse = |i: usize, kind: ErrorKind| {
            Err(Error {
                offset: offset(i),
                kind,
            })
        };
        for (i, op) in ops.iter().enumerate() {
            let (id, count) = match op {
                Op::Create {
                    id,
                    element,
                    fallback,
                } => {
                    if let Some(c) = ControlKind::of(NodeKind::from_tags(*element, *fallback)) {
                        created.insert(*id, (c, i));
                    }
                    continue;
                }
                Op::Set { id, props } => {
                    let count = props.iter().find_map(|p| match p {
                        PropEntry::Value(Prop::Edits, Value::Count(n)) => Some(*n),
                        _ => None,
                    });
                    match count {
                        Some(n) => (*id, n),
                        None => continue,
                    }
                }
                Op::Clear { id, tags } if tags.contains(&Prop::Edits.tag()) => (*id, 0),
                _ => continue,
            };
            let control = match (created.get(&id), kind) {
                (Some((c, _)), _) => Some(*c),
                (None, BatchKind::Patch) => tree.get(id).and_then(|n| ControlKind::of(n.kind())),
                (None, BatchKind::Snapshot) => None,
            };
            let Some(control) = control else {
                continue;
            };
            let known = self
                .kept(id, control, kind, created.contains_key(&id))
                .map(|c| (c.edits, c.written));
            let before = counted
                .insert(id, count)
                .unwrap_or(0)
                .max(known.map_or(0, |(_, written)| written));
            if count < before {
                return refuse(
                    i,
                    ErrorKind::EditsBackwards {
                        node: id,
                        edits: count,
                        before,
                    },
                );
            }
            // A control this reader starts with a snapshot starts at the count it carries.
            let user = match (known, kind) {
                (Some((edits, _)), _) => edits,
                (None, BatchKind::Snapshot) => continue,
                (None, BatchKind::Patch) => 0,
            };
            if count > user {
                return refuse(
                    i,
                    ErrorKind::EditsAhead {
                        node: id,
                        edits: count,
                        user,
                    },
                );
            }
        }
        // A snapshot that keeps a control the producer wrote counts for, without a count,
        // takes the count back to 0.
        if kind == BatchKind::Snapshot {
            for (id, (control, i)) in &created {
                if counted.contains_key(id) {
                    continue;
                }
                if let Some(c) = self.kept(*id, *control, kind, true)
                    && c.written > 0
                {
                    return refuse(
                        *i,
                        ErrorKind::EditsBackwards {
                            node: *id,
                            edits: 0,
                            before: c.written,
                        },
                    );
                }
            }
        }
        Ok(())
    }

    /// The state control `id` of `control`'s kind keeps through a batch of `kind`: none when a
    /// patch creates it (it is new), what the user did when a snapshot creates it again.
    fn kept(
        &self,
        id: NodeId,
        control: ControlKind,
        kind: BatchKind,
        created: bool,
    ) -> Option<&Control> {
        self.controls
            .get(&id)
            .filter(|c| c.kind == control && !(created && kind == BatchKind::Patch))
    }

    /// Brings the controls in line with `tree` after `applied`: forgets the controls that
    /// left, starts the new ones from the producer's value, and decides every write.
    fn sync(&mut self, tree: &Tree, kind: BatchKind, applied: &Applied) -> Vec<(NodeId, Write)> {
        let mut created: BTreeSet<NodeId> = BTreeSet::new();
        // The nodes created or written, in the order of their first operation.
        let mut touched: Vec<NodeId> = Vec::new();
        for op in &applied.ops {
            if let Op::Create { id, .. } = op {
                created.insert(*id);
                touched.push(*id);
            } else if let Some(id) = writes_value(op) {
                touched.push(id);
            }
        }
        match kind {
            BatchKind::Snapshot => self.controls.retain(|id, c| {
                tree.get(*id)
                    .and_then(|n| ControlKind::of(n.kind()))
                    .is_some_and(|k| k == c.kind)
            }),
            BatchKind::Patch => {
                for id in &applied.removed {
                    self.controls.remove(id);
                }
            }
        }
        for op in &applied.ops {
            if let Op::Set { id, .. } = op
                && let Some(c) = self.controls.get_mut(id)
            {
                c.written = c.written.max(seen(tree, *id));
            }
        }
        let mut writes = Vec::new();
        let mut done = BTreeSet::new();
        for id in &touched {
            if !done.insert(*id) {
                continue;
            }
            let Some(control) = tree.get(*id).and_then(|n| ControlKind::of(n.kind())) else {
                continue;
            };
            let count = seen(tree, *id);
            let value = written_value(tree, *id, control);
            let fresh = kind == BatchKind::Patch && created.contains(id);
            match self.controls.get_mut(id) {
                Some(c) if !fresh => {
                    let focused = self.focus.node() == Some(*id);
                    let outcome = decide(control, c.edits, focused, count);
                    c.written = c.written.max(count);
                    if outcome == Write::Applied {
                        c.value = value;
                    }
                    writes.push((*id, outcome));
                }
                _ => {
                    self.controls.insert(
                        *id,
                        Control {
                            kind: control,
                            value,
                            edits: count,
                            written: count,
                            reported: count,
                        },
                    );
                    writes.push((*id, Write::Applied));
                }
            }
        }
        // A report waits only for a control that is there and has something to report.
        self.waits = self.waits.filter(|w| {
            self.controls
                .get(&w.node)
                .is_some_and(|c| c.edits > c.reported)
        });
        // The focus leaves a node that went, or that cannot have it any more.
        if let Some(f) = self.focus.node()
            && !self.can_focus(tree, f)
        {
            self.focus = Focus::None;
        }
        writes
    }

    /// What control `node` shows and submits: its state, except that a select whose value
    /// names none of its options shows its first, and a radio group's chooses none. The one
    /// definition the drawing, the DOM and a submit use.
    pub fn shown(&self, tree: &Tree, node: NodeId) -> Option<ControlValue> {
        let c = self.controls.get(&node)?;
        if !c.kind.is_list() {
            return Some(c.value.clone());
        }
        let options = options(tree, node);
        let chosen = c.value.chosen();
        let found = chosen.and_then(|v| options.iter().find(|(_, o)| o == v));
        Some(ControlValue::Chosen(match (found, c.kind) {
            (Some((_, v)), _) => Some(v.clone()),
            (None, ControlKind::Select) => options.first().map(|(_, v)| v.clone()),
            (None, _) => None,
        }))
    }

    /// The nodes of `tree` that are hidden, each with everything in it: what a disclosure that
    /// is closed toggles. The one definition the drawing, the DOM and the focus use. It is of
    /// the disclosures' states alone, so two that toggle around each other are both closed, and
    /// nothing goes round.
    pub fn hidden(&self, tree: &Tree) -> BTreeSet<NodeId> {
        tree.toggles()
            .filter(|(d, _)| self.controls.get(d).and_then(|c| c.value.checked()) == Some(false))
            .map(|(_, target)| target)
            .collect()
    }

    /// Whether the user can see where node `id` of `tree` is: neither it nor a node around it is
    /// [`hidden`](Self::hidden).
    pub fn is_shown(&self, tree: &Tree, id: NodeId) -> bool {
        let hidden = self.hidden(tree);
        hidden.is_empty() || !crate::behaviour::within(tree, id, |n| hidden.contains(&n))
    }

    /// Whether node `id` of `tree` can take the focus now: it is [`focusable`], and shown.
    pub fn can_focus(&self, tree: &Tree, id: NodeId) -> bool {
        focusable(tree, id) && self.is_shown(tree, id)
    }

    /// The nodes of `tree` that can take the focus now, in tree order: the order it moves in. A
    /// scroll container is not among them: whether it takes the focus too, to be scrolled with the
    /// keyboard, follows from how it is laid out, and is its reader's to say.
    pub fn focus_order(&self, tree: &Tree) -> Vec<NodeId> {
        let hidden = self.hidden(tree);
        let mut out = Vec::new();
        // The depth of the hidden node the walk is in.
        let mut under: Option<usize> = None;
        for (id, _, depth) in tree.walk() {
            if under.is_some_and(|d| depth > d) {
                continue;
            }
            under = hidden.contains(&id).then_some(depth);
            if under.is_none() && focusable(tree, id) {
                out.push(id);
            }
        }
        out
    }

    /// The node of `tree` that key `stroke` activates now, if any: the first in tree order that
    /// binds it, of those the user can use and see. The one definition the browser and the shell
    /// use, for a key pressed while the page has the focus. In a text input or a select a key is
    /// typed, so only one with `secondary` held activates anything, and none while an input
    /// method composes.
    pub fn shortcut(&self, tree: &Tree, stroke: &Keystroke<'_>) -> Option<NodeId> {
        if tree.shortcuts() == 0 {
            return None;
        }
        let typed_in = match self.focus {
            Focus::None => None,
            Focus::Composing(_) => return None,
            Focus::On(node) => tree.get(node).and_then(|n| ControlKind::of(n.kind())),
        };
        if typed_in.is_some_and(|k| k.is_text() || k == ControlKind::Select) && !stroke.secondary {
            return None;
        }
        self.focus_order(tree).into_iter().find(|id| {
            tree.get(*id).is_some_and(|n| {
                crate::behaviour::takes_shortcut(n.kind())
                    && !crate::behaviour::unusable(n.kind(), n.props())
                    && n.props()
                        .shortcut()
                        .and_then(|s| Shortcut::parse(s).ok())
                        .is_some_and(|s| s.is(stroke))
            })
        })
    }

    /// Carries out `action` on `tree`'s controls: the one place a user's action moves them.
    /// Returns the events to send the page, in order. On error nothing changed.
    pub fn act(
        &mut self,
        tree: &Tree,
        action: Action,
        limits: &Limits,
    ) -> Result<Vec<Event>, ControlError> {
        if self.phase == Phase::Waiting {
            return self.act_waiting(tree, action, limits);
        }
        self.act_running(tree, action, limits)
    }

    /// [`Controls::act`] before a page runs: the state moves, nothing is sent or counted as
    /// reported, and what would submit or click waits.
    fn act_waiting(
        &mut self,
        tree: &Tree,
        action: Action,
        limits: &Limits,
    ) -> Result<Vec<Event>, ControlError> {
        match &action {
            Action::Activate(node) | Action::Enter(node) => {
                let sends = match &action {
                    Action::Activate(_) => tree.get(*node).is_some_and(|n| {
                        n.kind() == NodeKind::Known(Element::Button)
                            || (n.props().clickable() == Some(true)
                                && ControlKind::of(n.kind()).is_none())
                    }),
                    _ => submitter(tree, *node).is_some(),
                };
                if sends {
                    return Err(ControlError::NotRunning(*node));
                }
            }
            _ => {}
        }
        let reported: Vec<(NodeId, u32)> = self
            .controls
            .iter()
            .map(|(n, c)| (*n, c.reported))
            .collect();
        self.act_running(tree, action, limits)?;
        for (n, r) in reported {
            if let Some(c) = self.controls.get_mut(&n) {
                c.reported = r;
            }
        }
        Ok(Vec::new())
    }

    /// [`Controls::act`] while a page runs: carries the action out, and before anything the page
    /// hears of it, sends the report that waits. So the page hears what the user did in the order
    /// they did it, and Enter, or leaving the input, sends the report at once.
    fn act_running(
        &mut self,
        tree: &Tree,
        action: Action,
        limits: &Limits,
    ) -> Result<Vec<Event>, ControlError> {
        let waited = self.waits.filter(|w| {
            // Another edit of the same input: the wait starts again.
            !matches!(&action, Action::Edit { node, .. } if *node == w.node)
                && report_of(tree, w.node) == Report::Edit
        });
        let report = waited.and_then(|w| self.report_as_it_stands(w.node));
        let done = matches!((&action, waited), (Action::Enter(n), Some(w)) if *n == w.node);
        let mut events = self.carry_out(tree, action, limits)?;
        if let (Some(w), Some(report)) = (waited, report)
            && (done || !events.is_empty() || self.focus.node() != Some(w.node))
        {
            self.told(w.node);
            events.insert(0, report);
        }
        Ok(events)
    }

    fn carry_out(
        &mut self,
        tree: &Tree,
        action: Action,
        limits: &Limits,
    ) -> Result<Vec<Event>, ControlError> {
        match action {
            Action::Focus(node) => {
                if self.focus.node() == Some(node) {
                    return Ok(Vec::new());
                }
                if tree.get(node).is_none() {
                    return Err(ControlError::NoSuchNode(node));
                }
                if !self.can_focus(tree, node) {
                    return Err(ControlError::NotFocusable(node));
                }
                let events = self.leave(tree);
                self.focus = Focus::On(node);
                Ok(events)
            }
            Action::Blur => {
                let events = self.leave(tree);
                self.focus = Focus::None;
                Ok(events)
            }
            Action::Compose { node, active } => {
                if self.focus.node() != Some(node) {
                    return Err(ControlError::NotFocused(node));
                }
                self.text_control(tree, node)?;
                self.focus = if active {
                    Focus::Composing(node)
                } else {
                    Focus::On(node)
                };
                Ok(Vec::new())
            }
            Action::Edit { node, text } => self.edit(tree, node, text, limits),
            Action::Enter(node) => self.enter(tree, node, limits),
            Action::Toggle(node) => self.toggle(tree, node),
            Action::Choose { node, value } => self.choose(tree, node, value),
            Action::Activate(node) => self.activate(tree, node, limits),
        }
    }

    /// A text control the user can type into, or why not.
    fn text_control(&self, tree: &Tree, node: NodeId) -> Result<ControlKind, ControlError> {
        let n = tree.get(node).ok_or(ControlError::NoSuchNode(node))?;
        let kind = ControlKind::of(n.kind())
            .filter(|k| k.is_text())
            .ok_or(ControlError::WrongKind(node))?;
        if !self.controls.contains_key(&node) {
            return Err(ControlError::NoSuchNode(node));
        }
        if n.props().disabled() == Some(true) {
            return Err(ControlError::Disabled(node));
        }
        Ok(kind)
    }

    fn edit(
        &mut self,
        tree: &Tree,
        node: NodeId,
        text: String,
        limits: &Limits,
    ) -> Result<Vec<Event>, ControlError> {
        let kind = self.text_control(tree, node)?;
        let props = tree.get(node).map(|n| n.props());
        if props.and_then(|p| p.read_only()) == Some(true) {
            return Err(ControlError::ReadOnly(node));
        }
        // An input method's uncommitted text is the platform's: nothing counts until it ends.
        if self.focus == Focus::Composing(node) {
            return Ok(Vec::new());
        }
        if kind == ControlKind::TextInput && text.contains(['\n', '\r']) {
            return Err(ControlError::LineBreak(node));
        }
        if let Some(limit) = props.and_then(|p| p.max_length()) {
            let chars = text.chars().count();
            if chars > limit as usize {
                return Err(ControlError::TooManyChars { chars, limit });
            }
        }
        if text.len() > limits.max_input_bytes {
            return Err(ControlError::TooLong {
                bytes: text.len(),
                limit: limits.max_input_bytes,
            });
        }
        let report = report_of(tree, node);
        let Some(c) = self.controls.get_mut(&node) else {
            return Err(ControlError::NoSuchNode(node));
        };
        if c.value.text() == Some(text.as_str()) {
            return Ok(Vec::new());
        }
        c.edits = c
            .edits
            .checked_add(1)
            .ok_or(ControlError::TooManyEdits(node))?;
        c.value = ControlValue::Text(text);
        if report != Report::Edit {
            return Ok(Vec::new());
        }
        // Only the input the user is in waits: nothing would say that they are done with another.
        if let Some(since) = self.now
            && self.phase == Phase::Running
            && self.focus.node() == Some(node)
            && !quiet_time(tree, node).is_zero()
        {
            self.waits = Some(Waits { node, since });
            return Ok(Vec::new());
        }
        Ok(self.report(node).into_iter().collect())
    }

    /// The reader's clock says `now` (the time since a start of its own; it never goes back).
    /// Returns the report that waited for its quiet time, once it is due. The reader calls this
    /// before each [`Controls::act`], and at [`Controls::next_report`].
    pub fn tick(&mut self, tree: &Tree, now: Duration) -> Vec<Event> {
        let now = self.now.map_or(now, |before| before.max(now));
        self.now = Some(now);
        match (self.waits, self.next_report(tree)) {
            (Some(w), Some(due)) if due <= now => self.report(w.node).into_iter().collect(),
            _ => Vec::new(),
        }
    }

    /// When the report that waits is due, on the reader's clock; `None` when none waits. What
    /// `tree` says now counts: a page that took the quiet time away has the report due at once,
    /// as has an input that lost the focus to what the page drew. None is due while an input
    /// method composes in the input: the user is typing.
    pub fn next_report(&self, tree: &Tree) -> Option<Duration> {
        let w = self.waits?;
        if report_of(tree, w.node) != Report::Edit || self.focus == Focus::Composing(w.node) {
            return None;
        }
        Some(if self.focus.node() == Some(w.node) {
            w.since.saturating_add(quiet_time(tree, w.node))
        } else {
            w.since
        })
    }

    /// The report of text input `node` as it stands, counted as sent.
    fn report(&mut self, node: NodeId) -> Option<Event> {
        let event = self.report_as_it_stands(node)?;
        self.told(node);
        Some(event)
    }

    /// The report of text input `node` as it stands, if the page was not told of all of it.
    fn report_as_it_stands(&self, node: NodeId) -> Option<Event> {
        let c = self.controls.get(&node)?;
        (c.edits > c.reported).then(|| Event::Value {
            node,
            edits: c.edits,
            value: c.value.text().unwrap_or("").to_owned(),
        })
    }

    /// The page is told of control `node` as it stands: the one place that counts it, and that
    /// ends the wait of its report.
    fn told(&mut self, node: NodeId) {
        if let Some(c) = self.controls.get_mut(&node) {
            c.reported = c.edits;
        }
        if self.waits.is_some_and(|w| w.node == node) {
            self.waits = None;
        }
    }

    /// The value report due when the user is done with the focused input, if its mode asks
    /// for one and it changed since the last.
    fn leave(&mut self, tree: &Tree) -> Vec<Event> {
        let Some(node) = self.focus.node() else {
            return Vec::new();
        };
        self.report_done(tree, node).into_iter().collect()
    }

    fn report_done(&mut self, tree: &Tree, node: NodeId) -> Option<Event> {
        if report_of(tree, node) != Report::Done {
            return None;
        }
        self.controls.get(&node).filter(|c| c.kind.is_text())?;
        self.report(node)
    }

    fn enter(
        &mut self,
        tree: &Tree,
        node: NodeId,
        limits: &Limits,
    ) -> Result<Vec<Event>, ControlError> {
        let kind = self.text_control(tree, node)?;
        if kind != ControlKind::TextInput {
            return Ok(Vec::new());
        }
        // Made before the report is counted: a submit refused leaves the report due.
        let submit = match submitter(tree, node).and_then(|b| form_of(tree, b)) {
            Some(form) => Some(self.submit_of(tree, form, limits)?),
            None => None,
        };
        let mut events: Vec<Event> = self.report_done(tree, node).into_iter().collect();
        if let Some(submit) = submit {
            self.sent(&submit);
            events.push(submit);
        }
        Ok(events)
    }

    fn toggle(&mut self, tree: &Tree, node: NodeId) -> Result<Vec<Event>, ControlError> {
        let n = tree.get(node).ok_or(ControlError::NoSuchNode(node))?;
        if !ControlKind::of(n.kind()).is_some_and(ControlKind::is_on_off) {
            return Err(ControlError::WrongKind(node));
        }
        if n.props().disabled() == Some(true) {
            return Err(ControlError::Disabled(node));
        }
        let told = reports_change(tree, node);
        let c = self
            .controls
            .get_mut(&node)
            .ok_or(ControlError::NoSuchNode(node))?;
        c.edits = c
            .edits
            .checked_add(1)
            .ok_or(ControlError::TooManyEdits(node))?;
        c.value = ControlValue::Checked(!c.value.checked().unwrap_or(false));
        let mut events = Vec::new();
        if told {
            events.push(Event::Change {
                node,
                edits: c.edits,
                value: c.value.clone(),
            });
            self.told(node);
        }
        // What was hidden cannot keep the focus: the user is done with an input in it.
        if let Some(f) = self.focus.node()
            && !self.is_shown(tree, f)
        {
            let left = self.leave(tree);
            events.splice(0..0, left);
            self.focus = Focus::None;
        }
        Ok(events)
    }

    fn choose(
        &mut self,
        tree: &Tree,
        node: NodeId,
        value: String,
    ) -> Result<Vec<Event>, ControlError> {
        let n = tree.get(node).ok_or(ControlError::NoSuchNode(node))?;
        if !ControlKind::of(n.kind()).is_some_and(ControlKind::is_list) {
            return Err(ControlError::WrongKind(node));
        }
        if n.props().disabled() == Some(true) {
            return Err(ControlError::Disabled(node));
        }
        if !options(tree, node).iter().any(|(_, v)| *v == value) {
            return Err(ControlError::NoSuchOption(node));
        }
        if self
            .shown(tree, node)
            .as_ref()
            .and_then(ControlValue::chosen)
            == Some(value.as_str())
        {
            return Ok(Vec::new());
        }
        let c = self
            .controls
            .get_mut(&node)
            .ok_or(ControlError::NoSuchNode(node))?;
        c.edits = c
            .edits
            .checked_add(1)
            .ok_or(ControlError::TooManyEdits(node))?;
        c.value = ControlValue::Chosen(Some(value));
        let change = Event::Change {
            node,
            edits: c.edits,
            value: c.value.clone(),
        };
        self.told(node);
        Ok(vec![change])
    }

    fn activate(
        &mut self,
        tree: &Tree,
        node: NodeId,
        limits: &Limits,
    ) -> Result<Vec<Event>, ControlError> {
        let n = tree.get(node).ok_or(ControlError::NoSuchNode(node))?;
        let p = n.props();
        match n.kind() {
            NodeKind::Known(Element::Button) => {
                if p.disabled() == Some(true) {
                    return Err(ControlError::Disabled(node));
                }
                if p.pending() == Some(true) {
                    return Err(ControlError::Pending(node));
                }
                if p.submits() == Some(true) {
                    let form = form_of(tree, node).ok_or(ControlError::NoForm(node))?;
                    return Ok(vec![self.submit(tree, form, limits)?]);
                }
                Ok(if p.clickable() == Some(true) {
                    vec![Event::Click { node }]
                } else {
                    Vec::new()
                })
            }
            kind if ControlKind::of(kind).is_some_and(ControlKind::is_on_off) => {
                self.toggle(tree, node)
            }
            _ if p.clickable() == Some(true) => Ok(vec![Event::Click { node }]),
            _ => Ok(Vec::new()),
        }
    }

    /// The submit of `form`: every named control in it, in tree order, with its edit count
    /// and its state as shown. Each is then counted as reported.
    pub fn submit(
        &mut self,
        tree: &Tree,
        form: NodeId,
        limits: &Limits,
    ) -> Result<Event, ControlError> {
        let event = self.submit_of(tree, form, limits)?;
        self.sent(&event);
        Ok(event)
    }

    /// The submit of `form` as it stands, if it is within the limit.
    fn submit_of(&self, tree: &Tree, form: NodeId, limits: &Limits) -> Result<Event, ControlError> {
        let mut fields = Vec::new();
        for id in form_controls(tree, form) {
            let (Some(c), Some(name)) = (
                self.controls.get(&id),
                tree.get(id).and_then(|n| n.props().name()),
            ) else {
                continue;
            };
            fields.push(Field {
                node: id,
                name: name.to_owned(),
                edits: c.edits,
                value: self.shown(tree, id).unwrap_or_else(|| c.value.clone()),
            });
        }
        let event = Event::Submit { node: form, fields };
        let bytes = event.payload_len();
        if bytes > limits.max_submit_bytes {
            return Err(ControlError::SubmitTooLarge {
                bytes,
                limit: limits.max_submit_bytes,
            });
        }
        Ok(event)
    }

    /// Counts what `submit` carries as reported.
    fn sent(&mut self, submit: &Event) {
        if let Event::Submit { fields, .. } = submit {
            for f in fields {
                self.told(f.node);
            }
        }
    }

    /// A page's logic takes over the frame the user may have changed ([`Phase::Running`]
    /// from here on). Returns the reports due, once each, in tree order: each text input that
    /// reports edits (when done or at each edit) and each other control the user changed, except
    /// a disclosure whose page does not ask.
    pub fn takeover(&mut self, tree: &Tree) -> Vec<Event> {
        self.phase = Phase::Running;
        let mut events = Vec::new();
        for (id, _, _) in tree.walk() {
            let shown = self.shown(tree, id);
            let Some(c) = self.controls.get(&id) else {
                continue;
            };
            if c.edits <= c.reported {
                continue;
            }
            if c.kind.is_text() {
                if report_of(tree, id) == Report::Submit {
                    continue;
                }
                events.push(Event::Value {
                    node: id,
                    edits: c.edits,
                    value: c.value.text().unwrap_or("").to_owned(),
                });
            } else if reports_change(tree, id) {
                events.push(Event::Change {
                    node: id,
                    edits: c.edits,
                    value: shown.unwrap_or_else(|| c.value.clone()),
                });
            }
            self.told(id);
        }
        events
    }
}

/// How long the user must not have typed before text input `id` reports an edit: its
/// `quiet_time`, none when it has none.
fn quiet_time(tree: &Tree, id: NodeId) -> Duration {
    let ms = tree.get(id).and_then(|n| n.props().quiet_time());
    Duration::from_millis(u64::from(ms.unwrap_or(0)))
}

/// The `report` mode of node `id` (`submit` when it has none).
fn report_of(tree: &Tree, id: NodeId) -> Report {
    tree.get(id)
        .and_then(|n| n.props().report())
        .unwrap_or(Report::Submit)
}

/// Whether the page hears of it when the user changes node `node` of `tree`, a control that is no
/// text input: a disclosure's page only when it asks, in its `report`. What it does not hear of
/// need not wait for it, nor for room among the events that wait.
pub fn reports_change(tree: &Tree, node: NodeId) -> bool {
    tree.get(node)
        .and_then(|n| ControlKind::of(n.kind()))
        .is_some_and(|k| k != ControlKind::Disclosure || report_of(tree, node) != Report::Submit)
}

/// The options of list `node`: each option's node and value (its `value`, else empty), in
/// order.
pub fn options(tree: &Tree, node: NodeId) -> Vec<(NodeId, String)> {
    tree.get(node)
        .map(|n| {
            n.children()
                .iter()
                .filter_map(|c| {
                    let o = tree.get(*c)?;
                    (o.kind() == NodeKind::Known(Element::Option))
                        .then(|| (*c, o.props().value().unwrap_or("").to_owned()))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Whether node `id` is one that takes the focus: a control, a button, a disclosure, a link or a
/// clickable box, not disabled (a link cannot be). Whether it can now is
/// [`Controls::can_focus`]: what is hidden cannot.
pub fn focusable(tree: &Tree, id: NodeId) -> bool {
    let Some(n) = tree.get(id) else {
        return false;
    };
    let p = n.props();
    if matches!(n.kind().drawn(), Some(Element::Link | Element::LinkBox)) {
        return true;
    }
    if p.disabled() == Some(true) {
        return false;
    }
    ControlKind::of(n.kind()).is_some()
        || n.kind() == NodeKind::Known(Element::Button)
        || (p.clickable() == Some(true) && n.kind() == NodeKind::Known(Element::Box))
}

/// The form node `id` is in: its nearest form ancestor.
pub fn form_of(tree: &Tree, id: NodeId) -> Option<NodeId> {
    let mut cur = tree.get(id)?.parent();
    while let Some(p) = cur {
        let n = tree.get(p)?;
        if n.kind() == NodeKind::Known(Element::Form) {
            return Some(p);
        }
        cur = n.parent();
    }
    None
}

/// The controls of `form`, in tree order. Iterative.
fn form_controls(tree: &Tree, form: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut stack: Vec<NodeId> = tree
        .get(form)
        .map(|n| n.children().iter().rev().copied().collect())
        .unwrap_or_default();
    while let Some(id) = stack.pop() {
        let Some(n) = tree.get(id) else { continue };
        if ControlKind::of(n.kind()).is_some_and(|k| k != ControlKind::Disclosure) {
            out.push(id);
        }
        stack.extend(n.children().iter().rev().copied());
    }
    out
}

/// The button Enter in single-line input `input` submits with: the first submitting button
/// of its form that is neither disabled nor pending.
pub fn submitter(tree: &Tree, input: NodeId) -> Option<NodeId> {
    submitter_in(tree, form_of(tree, input)?)
}

/// The first submitting button of `form` that is neither disabled nor pending.
fn submitter_in(tree: &Tree, form: NodeId) -> Option<NodeId> {
    let mut stack: Vec<NodeId> = tree.get(form)?.children().iter().rev().copied().collect();
    while let Some(id) = stack.pop() {
        let Some(n) = tree.get(id) else { continue };
        let p = n.props();
        if n.kind() == NodeKind::Known(Element::Button)
            && p.submits() == Some(true)
            && p.disabled() != Some(true)
            && p.pending() != Some(true)
        {
            return Some(id);
        }
        stack.extend(n.children().iter().rev().copied());
    }
    None
}

/// What the page that drew `tree` takes of `event`, which came up from its reader: `None` when
/// the user can do no such thing to the node now. The reader may have drawn an older tree when
/// the user acted, and one that is not this crate may say anything, so an event not taken is
/// late, never an error (`docs/GUEST.md`, section 2). It is what [`Controls::act`] sends for,
/// asked from the other side:
///
/// | Event | Taken when |
/// |---|---|
/// | `click` | the node is `clickable`, and no button that is disabled or pending |
/// | `value` | the node is a text input the user can type in, its text one the input can hold, its count no lower than the tree's |
/// | `change` | the node is another control the user can use, for a disclosure one that asks for reports, its state one of its own (no disabled option), its count no lower than the tree's |
/// | `submit` | the node is a form with a submitting button that is neither disabled nor pending |
/// | `viewport` | the node is a list that has every row asked for, first to last, and they are no more than a list holds at once ([`Limits::max_list_rows`]) |
///
/// A submit comes back with every named control the form has in `tree`, in order, under the name
/// it has there: in the state the event gives it, or, where it gives none, one with a lower
/// count or one the control cannot be in, the state the tree holds.
pub fn taken(tree: &Tree, event: Event) -> Option<Event> {
    let props = tree.get(event.node())?.props();
    let usable = props.disabled() != Some(true) && props.read_only() != Some(true);
    match event {
        Event::Click { node } => {
            let kind = tree.get(node)?.kind();
            let off = kind == NodeKind::Known(Element::Button)
                && (props.disabled() == Some(true) || props.pending() == Some(true));
            (props.clickable() == Some(true) && ControlKind::of(kind).is_none() && !off)
                .then_some(Event::Click { node })
        }
        Event::Value { node, edits, value } => {
            let value = ControlValue::Text(value);
            if !usable || edits < seen(tree, node) || !can_be(tree, node, &value) {
                return None;
            }
            match value {
                ControlValue::Text(value) => Some(Event::Value { node, edits, value }),
                _ => None,
            }
        }
        Event::Change { node, edits, value } => {
            let off = value
                .chosen()
                .and_then(|v| option_of(tree, node, v))
                .and_then(|o| tree.get(o))
                .is_some_and(|o| o.props().disabled() == Some(true));
            (usable
                && !off
                && reports_change(tree, node)
                && value.text().is_none()
                && edits >= seen(tree, node)
                && can_be(tree, node, &value))
            .then_some(Event::Change { node, edits, value })
        }
        Event::Submit { node, fields } => {
            if tree.get(node)?.kind() != NodeKind::Known(Element::Form) {
                return None;
            }
            submitter_in(tree, node)?;
            let mut given: BTreeMap<NodeId, Field> =
                fields.into_iter().map(|f| (f.node, f)).collect();
            let fields = form_controls(tree, node)
                .into_iter()
                .filter_map(|id| {
                    let n = tree.get(id)?;
                    let kind = ControlKind::of(n.kind())?;
                    let name = n.props().name()?.to_owned();
                    let field = given
                        .remove(&id)
                        .filter(|f| f.edits >= seen(tree, id) && can_be(tree, id, &f.value));
                    Some(match field {
                        Some(f) => Field { name, ..f },
                        None => Field {
                            node: id,
                            name,
                            edits: seen(tree, id),
                            value: written_value(tree, id, kind),
                        },
                    })
                })
                .collect();
            Some(Event::Submit { node, fields })
        }
        Event::Viewport { node, rows } => {
            let list = tree.get(node)?.kind() == NodeKind::Known(Element::List);
            let total = props.total_rows()?;
            let has = list
                && rows.first <= rows.last
                && rows.last < total
                && rows.count() as usize <= Limits::DEFAULT.max_list_rows;
            has.then_some(Event::Viewport { node, rows })
        }
        Event::Unknown { .. } => None,
    }
}

/// Whether `value` is a state control `node` can be in: of its own kind, within what the page
/// declared for it.
fn can_be(tree: &Tree, node: NodeId, value: &ControlValue) -> bool {
    let Some(n) = tree.get(node) else {
        return false;
    };
    let Some(kind) = ControlKind::of(n.kind()) else {
        return false;
    };
    match value {
        ControlValue::Checked(_) => kind.is_on_off(),
        ControlValue::Chosen(None) => kind.is_list(),
        ControlValue::Chosen(Some(v)) => kind.is_list() && option_of(tree, node, v).is_some(),
        ControlValue::Text(t) => {
            kind.is_text()
                && !(kind == ControlKind::TextInput && t.contains(['\n', '\r']))
                && n.props()
                    .max_length()
                    .is_none_or(|max| t.len() <= max as usize || t.chars().count() <= max as usize)
        }
    }
}

/// The option of list `node` whose value is `value` (an option without one has the empty value).
fn option_of(tree: &Tree, node: NodeId, value: &str) -> Option<NodeId> {
    tree.get(node)?.children().iter().copied().find(|c| {
        tree.get(*c).is_some_and(|o| {
            o.kind() == NodeKind::Known(Element::Option) && o.props().value().unwrap_or("") == value
        })
    })
}
