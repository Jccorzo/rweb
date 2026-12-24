//! Templates: a subtree declared once, with numbered holes for what differs from use to use, and
//! the uses that fill them (`docs/VIEW.md`, section 20).
//!
//! A list of a thousand rows holds the same boxes, styles and links a thousand times. With a
//! template a batch says them once ([`Op::Template`]), then for each row only what is its own
//! ([`Op::UseTemplate`]).
//!
//! **A reader writes every use out before anything else**, in one place, here (`Plain`): it
//! becomes the plain operations it stands for, the same ones, in the same order, as if the row had
//! been sent by itself. The checks on the tree, the tree, the controls and whoever mirrors them see
//! those ([`crate::Applied::ops`]) and cannot tell that there was a template. The nodes have ids
//! like any others, counted up from the one the use names, in document order, so a later patch
//! changes one of them by its id.
//!
//! **A template lives as long as the tree.** The tree keeps the templates its batches declared
//! ([`crate::Tree::templates`]): a patch adds to them, a snapshot starts again with its own, and a
//! refused batch leaves them as they were.
//!
//! **What a use writes out is bounded as it grows**: by the operations and the bytes a batch may
//! have, as if they had been sent.
//!
//! A [`crate::Producer`] sends the rows of lists so by itself, to a reader that knows how
//! ([`crate::Producer::for_level`]). For one that is written by hand, [`Template::of`] finds the
//! template several described nodes are uses of, and [`Template::values`] what a use fills it with
//! to give one of them.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::num::NonZeroU32;
use std::sync::Arc;

use crate::error::{Error, ErrorKind};
use crate::limits::Limits;
use crate::op::{
    NodeId, Op, PropEntry, parse_element, parse_entry, parse_id, parse_number, parse_prop,
    prop_text, read_entry, read_text, write_element, write_entry,
};
use crate::produce::{Desc, DescContent};
use crate::url::Url;
use crate::value::{Color, Content, Length, read_hex, read_quoted, write_hex, write_quoted};
use crate::vocab::{Prop, Unit, Value, ValueType};
use crate::wire::{Reader, len_u32, put_uleb, skippable, uleb_len};

/// The level of the vocabulary that has templates: a producer sends none to a reader below it.
pub const LEVEL: u32 = 7;

/// A template's id: non-zero, chosen by the producer, and no other template's while the tree
/// lasts. The ids of nodes are others.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TemplateId(NonZeroU32);

impl TemplateId {
    /// The id `id`, if it is not zero.
    pub const fn new(id: u32) -> Option<Self> {
        match NonZeroU32::new(id) {
            Some(n) => Some(Self(n)),
            None => None,
        }
    }

    /// Its number.
    pub const fn get(self) -> u32 {
        self.0.get()
    }
}

impl fmt::Display for TemplateId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// The type of a value that fills a hole: that of the property it goes into, or a string for a
/// text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HoleType {
    /// True or false.
    Bool,
    /// A unit and a number.
    Length,
    /// Red, green, blue and alpha.
    Color,
    /// UTF-8 text.
    String,
    /// A URL a page may lead to or load.
    Url,
    /// The number of an enumerated value, of whichever enum the property takes.
    Enum,
    /// A whole number.
    Count,
}

impl HoleType {
    /// Every one, in the order of their bytes on the wire, which count from 1.
    pub const ALL: [Self; 7] = [
        Self::Bool,
        Self::Length,
        Self::Color,
        Self::String,
        Self::Url,
        Self::Enum,
        Self::Count,
    ];

    /// The type of what fills a hole in a property that takes a `ty`.
    pub const fn of(ty: ValueType) -> Self {
        match ty {
            ValueType::Bool => Self::Bool,
            ValueType::Length => Self::Length,
            ValueType::Color => Self::Color,
            ValueType::String => Self::String,
            ValueType::Url => Self::Url,
            ValueType::Count => Self::Count,
            _ => Self::Enum,
        }
    }

    /// Its name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Length => "length",
            Self::Color => "color",
            Self::String => "string",
            Self::Url => "url",
            Self::Enum => "enum",
            Self::Count => "count",
        }
    }

    /// Its byte on the wire.
    const fn byte(self) -> u8 {
        match self {
            Self::Bool => 1,
            Self::Length => 2,
            Self::Color => 3,
            Self::String => 4,
            Self::Url => 5,
            Self::Enum => 6,
            Self::Count => 7,
        }
    }

    fn from_byte(byte: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.byte() == byte)
    }
}

/// What a use fills one hole with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HoleValue {
    /// A `bool`.
    Bool(bool),
    /// A `length`.
    Length(Length),
    /// A `length` in a unit this reader does not know (from a later vocabulary): its five bytes.
    /// The property it goes into has no value, as in a [`Op::Set`].
    LaterLength([u8; 5]),
    /// A `color`.
    Color(Color),
    /// A `string`, or a text.
    String(String),
    /// A `url`.
    Url(Url),
    /// The number of an enumerated value.
    Enum(u32),
    /// A `count`.
    Count(u32),
}

impl From<&Value> for HoleValue {
    fn from(value: &Value) -> Self {
        match value {
            Value::Bool(b) => Self::Bool(*b),
            Value::Length(l) => Self::Length(*l),
            Value::Color(c) => Self::Color(*c),
            Value::String(s) => Self::String(s.clone()),
            Value::Url(u) => Self::Url(u.clone()),
            Value::Count(n) => Self::Count(*n),
            // Every other one is of an enum, so it has a number.
            other => Self::Enum(other.enum_code().unwrap_or(0)),
        }
    }
}

impl HoleValue {
    /// Its type.
    pub const fn ty(&self) -> HoleType {
        match self {
            Self::Bool(_) => HoleType::Bool,
            Self::Length(_) | Self::LaterLength(_) => HoleType::Length,
            Self::Color(_) => HoleType::Color,
            Self::String(_) => HoleType::String,
            Self::Url(_) => HoleType::Url,
            Self::Enum(_) => HoleType::Enum,
            Self::Count(_) => HoleType::Count,
        }
    }

    /// Whether its bytes come after their number: the others end by themselves.
    const fn is_sized(&self) -> bool {
        matches!(self, Self::String(_) | Self::Url(_))
    }

    /// How many bytes it takes as the value of a property.
    fn len(&self) -> usize {
        match self {
            Self::Bool(_) => 1,
            Self::Length(_) | Self::LaterLength(_) => 5,
            Self::Color(_) => 4,
            Self::String(s) => s.len(),
            Self::Url(u) => u.as_str().len(),
            Self::Enum(n) | Self::Count(n) => uleb_len(*n),
        }
    }

    /// Appends the bytes it has as the value of a property.
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            Self::Bool(b) => crate::value::put_value(out, &Value::Bool(*b)),
            Self::Length(l) => crate::value::put_value(out, &Value::Length(*l)),
            Self::LaterLength(bytes) => out.extend_from_slice(bytes),
            Self::Color(c) => crate::value::put_value(out, &Value::Color(*c)),
            Self::String(s) => out.extend_from_slice(s.as_bytes()),
            Self::Url(u) => out.extend_from_slice(u.as_str().as_bytes()),
            Self::Enum(n) | Self::Count(n) => put_uleb(out, *n),
        }
    }

    /// The property record it makes of property `tag`, as a [`Op::Set`] would carry it: bytes where
    /// this reader knows no such property, or no such value of it.
    fn entry(&self, tag: u32) -> PropEntry {
        let prop = Prop::from_tag(tag);
        let value = prop.and_then(|prop| match self {
            Self::Bool(b) => Some(Value::Bool(*b)),
            Self::Length(l) => Some(Value::Length(*l)),
            Self::LaterLength(_) => None,
            Self::Color(c) => Some(Value::Color(*c)),
            Self::String(s) => Some(Value::String(s.clone())),
            Self::Url(u) => Some(Value::Url(u.clone())),
            Self::Enum(n) => Value::from_enum_code(prop.ty(), *n),
            Self::Count(n) => Some(Value::Count(*n)),
        });
        match (prop, value) {
            (Some(prop), Some(value)) => PropEntry::Value(prop, value),
            _ => {
                let mut payload = Vec::new();
                self.put(&mut payload);
                PropEntry::Raw { tag, payload }
            }
        }
    }
}

/// The text of a template's node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextSlot {
    /// This one, in every use.
    Fixed(String),
    /// What the use fills this hole with, a string.
    Hole(u32),
}

/// A property of a template's node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PropSlot {
    /// This one, in every use.
    Fixed(PropEntry),
    /// One whose value is what the use fills a hole with.
    Hole {
        /// The property's tag.
        tag: u32,
        /// The hole.
        hole: u32,
    },
}

impl PropSlot {
    /// Its property's tag.
    pub fn tag(&self) -> u32 {
        match self {
            Self::Fixed(p) => p.tag(),
            Self::Hole { tag, .. } => *tag,
        }
    }
}

/// A node of a template.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateNode {
    /// How deep it is in the template. The first node is at 0, and is the only one that is; any
    /// other is at most one deeper than the node before it, and its parent is the last node before
    /// it that is one less deep.
    pub depth: u32,
    /// Its element tag (not zero).
    pub element: u32,
    /// The element tag to draw instead when the reader does not know `element`; 0 for none.
    pub fallback: u32,
    /// Its text, if the template says one.
    pub text: Option<TextSlot>,
    /// Its properties, in ascending tag order.
    pub props: Vec<PropSlot>,
}

/// Why nodes are no template.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemplateError {
    /// There are none.
    Empty,
    /// A node is not where it can be: the first not at depth 0, or a later one at depth 0 or more
    /// than one deeper than the node before it.
    Depth {
        /// Its depth.
        depth: u32,
    },
    /// No node has the hole.
    UnusedHole {
        /// The hole.
        hole: u32,
    },
    /// A hole is in places that take values of different types.
    MixedHole {
        /// The hole.
        hole: u32,
    },
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("it has no nodes"),
            Self::Depth { depth } => write!(f, "no node can be at depth {depth} there"),
            Self::UnusedHole { hole } => write!(f, "no node has hole {hole}"),
            Self::MixedHole { hole } => {
                write!(f, "hole {hole} is in places that take different types")
            }
        }
    }
}

impl std::error::Error for TemplateError {}

/// A subtree declared once, with numbered holes for what differs from use to use.
///
/// Its nodes make one subtree and its holes are numbered from 1 with none left out, each of one
/// type, however it was made: read from a batch, by [`Template::new`] or by [`Template::of`].
/// Cloning one is cheap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Template(Arc<Parts>);

#[derive(Debug, PartialEq, Eq)]
struct Parts {
    nodes: Vec<TemplateNode>,
    /// Where each node goes: its parent, by its place among the nodes, and its index there. The
    /// first node's is not looked at.
    places: Vec<(u32, u32)>,
    /// The type of each hole; `None` for one that only properties this reader does not know have.
    holes: Vec<Option<HoleType>>,
}

/// The type a hole in property `tag` has, or in the text for [`TEXT`].
fn type_in(tag: u32) -> Option<HoleType> {
    if tag == TEXT {
        return Some(HoleType::String);
    }
    Prop::from_tag(tag).map(|p| HoleType::of(p.ty()))
}

/// What stands for the text where a template's node has its properties' tags: no property's tag,
/// and before every one.
const TEXT: u32 = 0;

/// What makes nodes a template, checked as they come: for the reader of a template's bytes, which
/// knows where in them each thing is, and for [`Template::new`].
#[derive(Default)]
struct Shape {
    /// The nodes the next one can go under, by their places, each with how many children it has:
    /// the last node and those it is in.
    open: Vec<(u32, u32)>,
    places: Vec<(u32, u32)>,
    holes: BTreeMap<u32, Option<HoleType>>,
}

impl Shape {
    /// Takes in the next node, at `depth`.
    fn node(&mut self, depth: u32) -> Result<(), ErrorKind> {
        let first = self.places.is_empty();
        let at = depth as usize;
        if first != (depth == 0) || at > self.open.len() {
            let why = TemplateError::Depth { depth };
            return Err(ErrorKind::BadTemplate { why });
        }
        self.open.truncate(at);
        let place = self.open.last_mut().map_or((0, 0), |(parent, children)| {
            let place = (*parent, *children);
            *children += 1;
            place
        });
        self.open.push((len_u32(self.places.len()), 0));
        self.places.push(place);
        Ok(())
    }

    /// Takes in that `hole` is where a `ty` goes (`None`: this reader cannot tell).
    fn hole(&mut self, hole: u32, ty: Option<HoleType>) -> Result<(), ErrorKind> {
        let known = self.holes.entry(hole).or_insert(ty);
        match (*known, ty) {
            (Some(a), Some(b)) if a != b => {
                let why = TemplateError::MixedHole { hole };
                return Err(ErrorKind::BadTemplate { why });
            }
            (None, _) => *known = ty,
            _ => {}
        }
        Ok(())
    }

    /// The template of `nodes`, which were taken in, with `holes` holes, none of which was past
    /// that.
    fn template(self, nodes: Vec<TemplateNode>, holes: u32) -> Result<Template, ErrorKind> {
        if nodes.is_empty() {
            let why = TemplateError::Empty;
            return Err(ErrorKind::BadTemplate { why });
        }
        // The first number that is no hole of a node: looked for no further than those that are.
        let used = self.holes.keys().map(Some).chain(std::iter::repeat(None));
        if let Some((hole, _)) = (1..=holes).zip(used).find(|(n, used)| *used != Some(n)) {
            let why = TemplateError::UnusedHole { hole };
            return Err(ErrorKind::BadTemplate { why });
        }
        Ok(Template(Arc::new(Parts {
            nodes,
            places: self.places,
            holes: self.holes.into_values().collect(),
        })))
    }
}

impl Template {
    /// The template of `nodes`, in document order, with as many holes as the highest they have. An
    /// error says what a reader would refuse of it.
    pub fn new(nodes: Vec<TemplateNode>) -> Result<Self, ErrorKind> {
        let mut shape = Shape::default();
        let take = |shape: &mut Shape, tag: u32, hole: u32| {
            if hole == 0 {
                return Err(ErrorKind::HoleOutOfRange { hole, holes: 0 });
            }
            shape.hole(hole, type_in(tag))
        };
        for node in &nodes {
            shape.node(node.depth)?;
            if node.element == 0 {
                return Err(ErrorKind::ZeroElement);
            }
            if let Some(TextSlot::Hole(hole)) = node.text {
                take(&mut shape, TEXT, hole)?;
            }
            let mut last = TEXT;
            for slot in &node.props {
                let tag = slot.tag();
                if tag <= last {
                    return Err(ErrorKind::PropertiesOutOfOrder { tag });
                }
                last = tag;
                if Prop::from_tag(tag).is_none() && !skippable(tag) {
                    return Err(ErrorKind::UnknownProperty { tag });
                }
                match slot {
                    PropSlot::Hole { hole, .. } => take(&mut shape, tag, *hole)?,
                    PropSlot::Fixed(PropEntry::Value(prop, value)) if value.ty() != prop.ty() => {
                        return Err(ErrorKind::BadValue { prop: *prop });
                    }
                    PropSlot::Fixed(_) => {}
                }
            }
        }
        let holes = shape.holes.last_key_value().map_or(0, |(hole, _)| *hole);
        shape.template(nodes, holes)
    }

    /// Its nodes, in document order.
    pub fn nodes(&self) -> &[TemplateNode] {
        &self.0.nodes
    }

    /// The type of the value each hole takes, the first being hole 1; `None` for a hole only
    /// properties this reader does not know have, which takes any.
    pub fn holes(&self) -> &[Option<HoleType>] {
        &self.0.holes
    }

    /// Whether a page may declare it as `id` within `limits`: what a reader of its bytes checks as
    /// it reads them.
    fn within(&self, id: TemplateId, limits: &Limits) -> Result<(), ErrorKind> {
        if self.nodes().len() > limits.max_template_nodes {
            return Err(ErrorKind::TooManyTemplateNodes {
                limit: limits.max_template_nodes,
            });
        }
        if self.holes().len() > limits.max_template_holes {
            return Err(ErrorKind::TooManyHoles {
                limit: limits.max_template_holes,
            });
        }
        let bytes = payload_len(id, self);
        if bytes > limits.max_template_bytes {
            return Err(ErrorKind::TemplateTooLarge {
                bytes,
                limit: limits.max_template_bytes,
            });
        }
        for node in self.nodes() {
            if let Some(TextSlot::Fixed(text)) = &node.text
                && text.len() > limits.max_text_bytes
            {
                return Err(ErrorKind::TextTooLong {
                    bytes: text.len(),
                    limit: limits.max_text_bytes,
                });
            }
            for slot in &node.props {
                match slot {
                    PropSlot::Fixed(PropEntry::Value(_, Value::String(s)))
                        if s.len() > limits.max_value_bytes =>
                    {
                        return Err(ErrorKind::ValueTooLong {
                            bytes: s.len(),
                            limit: limits.max_value_bytes,
                        });
                    }
                    PropSlot::Fixed(PropEntry::Value(_, Value::Url(u)))
                        if u.as_str().len() > limits.max_url_bytes =>
                    {
                        return Err(ErrorKind::UrlTooLong {
                            bytes: u.as_str().len(),
                            limit: limits.max_url_bytes,
                        });
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }
}

/// Where a new subtree goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attach {
    /// It is the tree: its first node becomes the root.
    Root,
    /// Under a node.
    Under {
        /// The node.
        parent: NodeId,
        /// Where among its children.
        index: u32,
    },
}

impl Attach {
    /// The operation that puts node `id` there.
    pub(crate) fn op(self, id: NodeId) -> Op {
        match self {
            Self::Root => Op::Root { id },
            Self::Under { parent, index } => Op::Insert {
                parent,
                index,
                child: id,
            },
        }
    }
}

/// A use of a template: the nodes it creates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TemplateUse {
    /// The template.
    pub template: TemplateId,
    /// The id of the template's first node. The others have the ids after it, in the order of the
    /// template's nodes, which is document order.
    pub first: NodeId,
    /// Where the first node goes.
    pub attach: Attach,
    /// What fills each hole, the first being hole 1.
    pub values: Vec<HoleValue>,
}

impl From<TemplateUse> for Op {
    fn from(u: TemplateUse) -> Self {
        Self::UseTemplate(Box::new(u))
    }
}

// ---- making one from described nodes -----------------------------------------------------------

/// A subtree in two halves: what its nodes are, and what they have.
///
/// Two subtrees with the same `shape` have the same elements in the same places, and each node of
/// one has a value for the same properties as that node of the other. So their `given` go side by
/// side, and a template of both says what is the same there and has holes for the rest.
#[derive(Default)]
pub(crate) struct Flat<'a> {
    /// For each node, in document order: its depth, its element and fallback tags, how many
    /// properties it has, and the tag of each.
    pub(crate) shape: Vec<u32>,
    /// For each node its text, empty when it has none, then the value of each of its properties.
    pub(crate) given: Vec<Given<'a>>,
}

/// What a node has in one place of a [`Flat`].
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Given<'a> {
    /// Its text.
    Text(&'a str),
    /// The value of a property.
    Value(&'a Value),
}

impl From<Given<'_>> for HoleValue {
    fn from(given: Given<'_>) -> Self {
        match given {
            Given::Text(text) => Self::String(text.to_owned()),
            Given::Value(value) => Self::from(value),
        }
    }
}

impl<'a> Flat<'a> {
    /// Takes in the next node: its depth, its element and fallback tags, its text (empty for none)
    /// and its properties, in ascending tag order.
    pub(crate) fn node(
        &mut self,
        depth: u32,
        (element, fallback): (u32, u32),
        text: &'a str,
        props: impl Iterator<Item = (Prop, &'a Value)>,
    ) {
        self.shape.extend([depth, element, fallback, 0]);
        let count = self.shape.len() - 1;
        self.given.push(Given::Text(text));
        for (prop, value) in props {
            self.shape[count] += 1;
            self.shape.push(prop.tag());
            self.given.push(Given::Value(value));
        }
    }

    /// `desc`, but for the count a control's writes are based on, which is the producer's to keep
    /// ([`crate::Producer::saw`]), never a description's. `None` past `most` nodes, or when the
    /// content of one is not what its element holds.
    fn of(desc: &'a Desc, most: usize) -> Option<Self> {
        let mut out = Self::default();
        let mut stack = vec![(0, desc)];
        let mut nodes = 0;
        while let Some((depth, d)) = stack.pop() {
            let text = match (&d.content, d.kind.content()) {
                (DescContent::Text(text), Content::Text) => text,
                (DescContent::Children(_), Content::Children) => "",
                _ => return None,
            };
            if nodes >= most {
                return None;
            }
            nodes += 1;
            let props = d.props.iter().filter(|(p, _)| *p != Prop::Edits);
            out.node(depth, d.kind.tags(), text, props);
            stack.extend(d.children().iter().rev().map(|c| (depth + 1, c)));
        }
        Some(out)
    }
}

/// What a template says of one place of a [`Flat`].
enum Slot<'a> {
    /// The same in every use.
    Fixed(Given<'a>),
    /// What a use fills this hole with.
    Hole(u32),
    /// A property or a value this crate does not know: nothing it describes has it.
    Later,
}

impl Template {
    /// The shape of what its uses are ([`Flat::shape`]).
    pub(crate) fn shape(&self) -> Vec<u32> {
        let mut shape = Vec::new();
        for node in self.nodes() {
            let props = len_u32(node.props.len());
            shape.extend([node.depth, node.element, node.fallback, props]);
            shape.extend(node.props.iter().map(PropSlot::tag));
        }
        shape
    }

    /// What it says of each place of one with its shape.
    fn slots(&self) -> impl Iterator<Item = Slot<'_>> {
        self.nodes().iter().flat_map(|node| {
            let text = match &node.text {
                None => Slot::Fixed(Given::Text("")),
                Some(TextSlot::Fixed(text)) => Slot::Fixed(Given::Text(text)),
                Some(TextSlot::Hole(hole)) => Slot::Hole(*hole),
            };
            let props = node.props.iter().map(|slot| match slot {
                PropSlot::Hole { hole, .. } => Slot::Hole(*hole),
                PropSlot::Fixed(PropEntry::Value(_, value)) => Slot::Fixed(Given::Value(value)),
                PropSlot::Fixed(PropEntry::Raw { .. }) => Slot::Later,
            });
            std::iter::once(text).chain(props)
        })
    }

    /// The template each of `descs` is a use of: what is the same in all of them is fixed, and what
    /// differs is a hole, each a hole of its own, numbered in document order. `None` when there is
    /// none: they are not alike (a node of one has another element than the same node of another,
    /// other children, or other properties, whatever their values), there are none of them, or it
    /// would be past `limits`.
    pub fn of<'d>(descs: impl IntoIterator<Item = &'d Desc>, limits: &Limits) -> Option<Self> {
        let mut flats = Vec::new();
        for desc in descs {
            flats.push(Flat::of(desc, limits.max_template_nodes)?);
        }
        let shape = &flats.first()?.shape;
        if flats.iter().any(|flat| flat.shape != *shape) {
            return None;
        }
        let given: Vec<_> = flats.iter().map(|flat| flat.given.as_slice()).collect();
        Self::of_alike(shape, &given, None, limits)
    }

    /// The template of what has the shape `shape` and is given `given`: a hole for what differs from
    /// one of them to another, or from what `known`, a template of the same shape, says, and for
    /// each hole that one has. `None` when there are none, or past `limits`.
    pub(crate) fn of_alike(
        shape: &[u32],
        given: &[&[Given<'_>]],
        known: Option<&Self>,
        limits: &Limits,
    ) -> Option<Self> {
        let (one, others) = given.split_first()?;
        let mut slots = known.map(Self::slots);
        let mut holes = 0;
        // The hole of the place `i`, if it is one.
        let mut hole = |i: usize| {
            let known = match slots.as_mut().and_then(Iterator::next) {
                Some(Slot::Fixed(fixed)) => fixed == one[i],
                Some(Slot::Hole(_) | Slot::Later) => false,
                None => true,
            };
            let fixed = known && others.iter().all(|other| other[i] == one[i]);
            (!fixed).then(|| {
                holes += 1;
                holes
            })
        };
        let mut nodes = Vec::new();
        let (mut left, mut at) = (shape, 0);
        while let [depth, element, fallback, count, rest @ ..] = left {
            let (tags, rest) = rest.split_at_checked(*count as usize)?;
            left = rest;
            let text = match (hole(at), one[at]) {
                (Some(hole), _) => Some(TextSlot::Hole(hole)),
                (None, Given::Text(text)) if !text.is_empty() => {
                    Some(TextSlot::Fixed(text.to_owned()))
                }
                _ => None,
            };
            at += 1;
            let mut props = Vec::with_capacity(tags.len());
            for &tag in tags {
                props.push(match (hole(at), one[at]) {
                    (Some(hole), _) => PropSlot::Hole { tag, hole },
                    (None, Given::Value(value)) => {
                        PropSlot::Fixed(PropEntry::Value(Prop::from_tag(tag)?, value.clone()))
                    }
                    (None, Given::Text(_)) => return None,
                });
                at += 1;
            }
            nodes.push(TemplateNode {
                depth: *depth,
                element: *element,
                fallback: *fallback,
                text,
                props,
            });
        }
        let template = Self::new(nodes).ok()?;
        // Whatever id it gets.
        let widest = TemplateId(NonZeroU32::MAX);
        template.within(widest, limits).is_ok().then_some(template)
    }

    /// What a use fills the holes with to be `desc`. `None` when no use of it is, within `limits`:
    /// `desc` is not like the template, or has something else where that is the same in every use.
    pub fn values(&self, desc: &Desc, limits: &Limits) -> Option<Vec<HoleValue>> {
        let flat = Flat::of(desc, self.nodes().len())?;
        (flat.shape == self.shape()).then_some(())?;
        self.values_of(&flat.given, limits)
    }

    /// [`Template::values`] of what has its shape and is given `given`.
    pub(crate) fn values_of(&self, given: &[Given<'_>], limits: &Limits) -> Option<Vec<HoleValue>> {
        let mut values: Vec<Option<HoleValue>> = vec![None; self.holes().len()];
        for (slot, given) in self.slots().zip(given) {
            match slot {
                Slot::Fixed(fixed) if fixed == *given => {}
                Slot::Fixed(_) | Slot::Later => return None,
                Slot::Hole(hole) => {
                    let value = HoleValue::from(*given);
                    let filled = values.get_mut((hole as usize).checked_sub(1)?)?;
                    // A hole that is in several places takes one value.
                    if value.len() > limits.max_hole_bytes
                        || filled.as_ref().is_some_and(|v| *v != value)
                    {
                        return None;
                    }
                    *filled = Some(value);
                }
            }
        }
        values.into_iter().collect()
    }
}

// ---- writing a batch out plainly ---------------------------------------------------------------

/// The templates a tree keeps.
pub(crate) type Templates = BTreeMap<TemplateId, Template>;

/// No templates: what a snapshot starts with.
pub(crate) static NONE: Templates = BTreeMap::new();

/// A batch with every use of a template written out: the one form of it that is applied.
#[derive(Debug)]
pub(crate) struct Plain<'a> {
    /// The operations, with no template and no use among them.
    pub(crate) ops: Cow<'a, [Op]>,
    /// The offset in the batch of the record each comes from; `None` for operations in memory,
    /// where it is counted when it is asked for.
    offsets: Option<Vec<usize>>,
    /// The batch's length.
    pub(crate) total: usize,
    /// The templates it declares.
    pub(crate) declared: Templates,
}

impl<'a> Plain<'a> {
    /// The batch of the operations `located`, read with their offsets from `total` bytes, for a
    /// tree that has the templates `known`.
    pub(crate) fn read(
        known: &Templates,
        located: Vec<(usize, Op)>,
        total: usize,
        limits: &Limits,
    ) -> Result<Plain<'static>, Error> {
        if !located.iter().any(|(_, op)| of_templates(op)) {
            let (offsets, ops): (_, Vec<Op>) = located.into_iter().unzip();
            return Ok(Plain {
                ops: Cow::Owned(ops),
                offsets: Some(offsets),
                total,
                declared: Templates::new(),
            });
        }
        // A record ends where the next one starts.
        let starts = located.iter().map(|(at, _)| *at);
        let ends: Vec<usize> = starts.skip(1).chain([total]).collect();
        let ops = located.into_iter().zip(ends);
        let ops = ops.map(|((at, op), end)| (at, end - at, Cow::Owned(op)));
        Writing::new(known, limits).batch(ops, total)
    }

    /// The batch of the operations `ops`, whose bytes would be `total`.
    pub(crate) fn of_ops(
        known: &Templates,
        ops: &'a [Op],
        total: usize,
        limits: &Limits,
    ) -> Result<Self, Error> {
        if !ops.iter().any(of_templates) {
            return Ok(Self::of_plain(ops, total));
        }
        let mut next = 0;
        let ops = ops.iter().map(|op| {
            let (at, len) = (next, op.encoded_len());
            next += len;
            (at, len, Cow::Borrowed(op))
        });
        Writing::new(known, limits).batch(ops, total)
    }

    /// The batch of the operations `ops`, whose bytes would be `total`, with no template and no use
    /// among them.
    pub(crate) fn of_plain(ops: &'a [Op], total: usize) -> Self {
        Self {
            ops: Cow::Borrowed(ops),
            offsets: None,
            total,
            declared: Templates::new(),
        }
    }

    /// The offset in the batch of the record operation `i` comes from.
    pub(crate) fn offset(&self, i: usize) -> usize {
        match &self.offsets {
            Some(offsets) => offsets[i],
            None => self.ops[..i].iter().map(Op::encoded_len).sum(),
        }
    }
}

/// Whether `op` is about a template.
fn of_templates(op: &Op) -> bool {
    matches!(op, Op::Template { .. } | Op::UseTemplate(_))
}

/// A batch being written out.
struct Writing<'t> {
    /// The templates of the batches before.
    known: &'t Templates,
    declared: Templates,
    limits: &'t Limits,
    ops: Vec<Op>,
    /// The bytes of `ops`.
    bytes: usize,
}

impl<'t> Writing<'t> {
    fn new(known: &'t Templates, limits: &'t Limits) -> Self {
        Self {
            known,
            declared: Templates::new(),
            limits,
            ops: Vec::new(),
            bytes: 0,
        }
    }

    /// Writes out `located`: each operation with the offset and the length of its record.
    fn batch<'a>(
        mut self,
        located: impl Iterator<Item = (usize, usize, Cow<'a, Op>)>,
        total: usize,
    ) -> Result<Plain<'static>, Error> {
        let mut offsets = Vec::new();
        for (offset, len, op) in located {
            match op.as_ref() {
                Op::Template { id, template } => self.declare(*id, template),
                Op::UseTemplate(u) => self.write(u),
                _ => self.push_sized(op.into_owned(), len),
            }
            .map_err(|kind| Error { offset, kind })?;
            offsets.resize(self.ops.len(), offset);
        }
        Ok(Plain {
            ops: Cow::Owned(self.ops),
            offsets: Some(offsets),
            total,
            declared: self.declared,
        })
    }

    fn declare(&mut self, id: TemplateId, template: &Template) -> Result<(), ErrorKind> {
        template.within(id, self.limits)?;
        if self.known.contains_key(&id) || self.declared.contains_key(&id) {
            return Err(ErrorKind::TemplateExists(id));
        }
        if self.known.len() + self.declared.len() >= self.limits.max_templates {
            return Err(ErrorKind::TooManyTemplates {
                limit: self.limits.max_templates,
            });
        }
        self.declared.insert(id, template.clone());
        Ok(())
    }

    /// Whether `more` bytes still fit.
    fn room(&self, more: usize) -> Result<(), ErrorKind> {
        let (bytes, limit) = (self.bytes + more, self.limits.max_batch_bytes);
        if bytes > limit {
            return Err(ErrorKind::BatchTooLarge { bytes, limit });
        }
        Ok(())
    }

    fn push(&mut self, op: Op) -> Result<(), ErrorKind> {
        let len = op.encoded_len();
        self.push_sized(op, len)
    }

    /// Adds `op`, whose record takes `len` bytes: with the properties that this reader does not know,
    /// which `op` may be without.
    fn push_sized(&mut self, op: Op, len: usize) -> Result<(), ErrorKind> {
        if self.ops.len() >= self.limits.max_ops {
            return Err(ErrorKind::TooManyOps {
                limit: self.limits.max_ops,
            });
        }
        self.room(len)?;
        self.bytes += len;
        self.ops.push(op);
        Ok(())
    }

    /// Writes out `u`: for each node of its template, in document order, the operations of a
    /// snapshot (`docs/VIEW.md`, section 7).
    fn write(&mut self, u: &TemplateUse) -> Result<(), ErrorKind> {
        let template = self
            .declared
            .get(&u.template)
            .or_else(|| self.known.get(&u.template))
            .ok_or(ErrorKind::NoSuchTemplate(u.template))?
            .clone();
        let Parts {
            nodes,
            places,
            holes,
        } = &*template.0;
        if u.values.len() != holes.len() {
            return Err(ErrorKind::HoleCount {
                values: u.values.len(),
                holes: holes.len(),
            });
        }
        for (i, (value, ty)) in u.values.iter().zip(holes).enumerate() {
            if let Some(ty) = ty.filter(|ty| *ty != value.ty()) {
                return Err(ErrorKind::HoleMistyped {
                    hole: len_u32(i + 1),
                    ty,
                    given: value.ty(),
                });
            }
            if value.len() > self.limits.max_hole_bytes {
                return Err(ErrorKind::HoleTooLong {
                    bytes: value.len(),
                    limit: self.limits.max_hole_bytes,
                });
            }
        }
        let last = u.first.get().checked_add(len_u32(nodes.len() - 1));
        if last.is_none() {
            return Err(ErrorKind::IntegerTooLarge);
        }
        let id = |place: u32| NodeId::new(u.first.get() + place).ok_or(ErrorKind::ZeroId);
        // Every hole's number is one of the template's, and every one of those has a value.
        let value = |hole: u32| &u.values[hole as usize - 1];
        for (i, (node, (parent, index))) in nodes.iter().zip(places).enumerate() {
            let place = len_u32(i);
            let id_here = id(place)?;
            self.push(Op::Create {
                id: id_here,
                element: node.element,
                fallback: node.fallback,
            })?;
            let mut props = Vec::new();
            // The bytes of all the values, and those of the properties that are skipped.
            let (mut bytes, mut skipped) = (0, 0);
            for slot in &node.props {
                let len = match slot {
                    PropSlot::Fixed(p) => p.payload_len(),
                    PropSlot::Hole { hole, .. } => value(*hole).len(),
                };
                bytes += len;
                self.room(bytes)?;
                if Prop::from_tag(slot.tag()).is_none() {
                    skipped += uleb_len(slot.tag()) + sized(len);
                    continue;
                }
                props.push(match slot {
                    PropSlot::Fixed(p) => p.clone(),
                    PropSlot::Hole { tag, hole } => value(*hole).entry(*tag),
                });
            }
            if !node.props.is_empty() {
                let set = Op::Set { id: id_here, props };
                let len = set.encoded_len_with(skipped);
                self.push_sized(set, len)?;
            }
            let text = match &node.text {
                None => "",
                Some(TextSlot::Fixed(text)) => text,
                Some(TextSlot::Hole(hole)) => match value(*hole) {
                    HoleValue::String(text) => text,
                    // Not reached: the hole is of a text, so it takes a string.
                    _ => "",
                },
            };
            if !text.is_empty() {
                self.push(Op::Text {
                    id: id_here,
                    text: text.to_owned(),
                })?;
            }
            let attach = match i {
                0 => u.attach,
                _ => Attach::Under {
                    parent: id(*parent)?,
                    index: *index,
                },
            };
            self.push(attach.op(id_here))?;
        }
        Ok(())
    }
}

// ---- bytes -------------------------------------------------------------------------------------

/// How many bytes `len` bytes take after their number.
fn sized(len: usize) -> usize {
    uleb_len(len_u32(len)) + len
}

fn node_len(node: &TemplateNode) -> usize {
    let text = match &node.text {
        None => 0,
        Some(TextSlot::Fixed(text)) => uleb_len(TEXT) + uleb_len(0) + sized(text.len()),
        Some(TextSlot::Hole(hole)) => uleb_len(TEXT) + uleb_len(*hole),
    };
    let props = node.props.iter().map(|slot| match slot {
        PropSlot::Fixed(p) => uleb_len(p.tag()) + uleb_len(0) + sized(p.payload_len()),
        PropSlot::Hole { tag, hole } => uleb_len(*tag) + uleb_len(*hole),
    });
    uleb_len(node.depth)
        + uleb_len(node.element)
        + uleb_len(node.fallback)
        + text
        + props.sum::<usize>()
}

/// How many bytes the payload of the record that declares `template` as `id` has.
pub(crate) fn payload_len(id: TemplateId, template: &Template) -> usize {
    let nodes = template.nodes().iter().map(|n| sized(node_len(n)));
    uleb_len(id.get()) + uleb_len(len_u32(template.holes().len())) + nodes.sum::<usize>()
}

/// Appends that payload to `out`.
pub(crate) fn put_payload(out: &mut Vec<u8>, id: TemplateId, template: &Template) {
    put_uleb(out, id.get());
    put_uleb(out, len_u32(template.holes().len()));
    for node in template.nodes() {
        put_uleb(out, len_u32(node_len(node)));
        put_uleb(out, node.depth);
        put_uleb(out, node.element);
        put_uleb(out, node.fallback);
        match &node.text {
            None => {}
            Some(TextSlot::Fixed(text)) => {
                put_uleb(out, TEXT);
                put_uleb(out, 0);
                put_uleb(out, len_u32(text.len()));
                out.extend_from_slice(text.as_bytes());
            }
            Some(TextSlot::Hole(hole)) => {
                put_uleb(out, TEXT);
                put_uleb(out, *hole);
            }
        }
        for slot in &node.props {
            put_uleb(out, slot.tag());
            match slot {
                PropSlot::Fixed(p) => {
                    put_uleb(out, 0);
                    put_uleb(out, len_u32(p.payload_len()));
                    p.put_payload(out);
                }
                PropSlot::Hole { hole, .. } => put_uleb(out, *hole),
            }
        }
    }
}

fn read_id(r: &mut Reader<'_>) -> Result<TemplateId, Error> {
    let offset = r.offset();
    TemplateId::new(r.uleb()?).ok_or(Error {
        offset,
        kind: ErrorKind::ZeroId,
    })
}

/// The template declared by payload `r`, read to its end, and its id. Nothing is allocated by a
/// number it declares.
pub(crate) fn read(r: &mut Reader<'_>, limits: &Limits) -> Result<(TemplateId, Template), Error> {
    let at = |offset: usize| move |kind: ErrorKind| Error { offset, kind };
    if r.left() > limits.max_template_bytes {
        return Err(r.error(ErrorKind::TemplateTooLarge {
            bytes: r.left(),
            limit: limits.max_template_bytes,
        }));
    }
    let id = read_id(r)?;
    let holes_at = r.offset();
    let holes = r.uleb()?;
    if holes as usize > limits.max_template_holes {
        return Err(at(holes_at)(ErrorKind::TooManyHoles {
            limit: limits.max_template_holes,
        }));
    }
    let mut shape = Shape::default();
    let mut nodes = Vec::new();
    while !r.is_empty() {
        if nodes.len() >= limits.max_template_nodes {
            return Err(r.error(ErrorKind::TooManyTemplateNodes {
                limit: limits.max_template_nodes,
            }));
        }
        let mut n = r.sized()?;
        let depth_at = n.offset();
        let depth = n.uleb()?;
        shape.node(depth).map_err(at(depth_at))?;
        let element_at = n.offset();
        let element = n.uleb()?;
        if element == 0 {
            return Err(at(element_at)(ErrorKind::ZeroElement));
        }
        let fallback = n.uleb()?;
        let (mut text, mut props) = (None, Vec::new());
        let mut last = None;
        while !n.is_empty() {
            let tag_at = n.offset();
            let tag = n.uleb()?;
            if last.is_some_and(|l| tag <= l) {
                return Err(at(tag_at)(ErrorKind::PropertiesOutOfOrder { tag }));
            }
            last = Some(tag);
            if tag != TEXT && Prop::from_tag(tag).is_none() && !skippable(tag) {
                return Err(at(tag_at)(ErrorKind::UnknownProperty { tag }));
            }
            let hole_at = n.offset();
            let hole = n.uleb()?;
            if hole > holes {
                return Err(at(hole_at)(ErrorKind::HoleOutOfRange { hole, holes }));
            }
            match (tag, hole) {
                (TEXT, 0) => text = Some(TextSlot::Fixed(read_text(&mut n.sized()?, limits)?)),
                (_, 0) => props.push(PropSlot::Fixed(read_entry(tag, n.sized()?, limits)?)),
                (_, _) => {
                    shape.hole(hole, type_in(tag)).map_err(at(hole_at))?;
                    if tag == TEXT {
                        text = Some(TextSlot::Hole(hole));
                    } else {
                        props.push(PropSlot::Hole { tag, hole });
                    }
                }
            }
        }
        nodes.push(TemplateNode {
            depth,
            element,
            fallback,
            text,
            props,
        });
    }
    let template = shape.template(nodes, holes).map_err(at(r.offset()))?;
    Ok((id, template))
}

impl TemplateUse {
    /// How many bytes the payload of its record has.
    pub(crate) fn payload_len(&self) -> usize {
        let attach = match self.attach {
            Attach::Root => uleb_len(0),
            Attach::Under { parent, index } => uleb_len(parent.get()) + uleb_len(index),
        };
        let values = self.values.iter().map(|v| {
            1 + if v.is_sized() {
                sized(v.len())
            } else {
                v.len()
            }
        });
        uleb_len(self.template.get()) + uleb_len(self.first.get()) + attach + values.sum::<usize>()
    }

    /// Appends that payload to `out`.
    pub(crate) fn put_payload(&self, out: &mut Vec<u8>) {
        put_uleb(out, self.template.get());
        put_uleb(out, self.first.get());
        match self.attach {
            Attach::Root => put_uleb(out, 0),
            Attach::Under { parent, index } => {
                put_uleb(out, parent.get());
                put_uleb(out, index);
            }
        }
        for v in &self.values {
            out.push(v.ty().byte());
            if v.is_sized() {
                put_uleb(out, len_u32(v.len()));
            }
            v.put(out);
        }
    }

    /// The use of payload `r`, read to its end.
    pub(crate) fn read(r: &mut Reader<'_>, limits: &Limits) -> Result<Self, Error> {
        let template = read_id(r)?;
        let first = crate::op::id(r)?;
        let attach = match NodeId::new(r.uleb()?) {
            None => Attach::Root,
            Some(parent) => Attach::Under {
                parent,
                index: r.uleb()?,
            },
        };
        let mut values = Vec::new();
        while !r.is_empty() {
            if values.len() >= limits.max_template_holes {
                return Err(r.error(ErrorKind::TooManyHoles {
                    limit: limits.max_template_holes,
                }));
            }
            values.push(read_value(r, limits)?);
        }
        Ok(Self {
            template,
            first,
            attach,
            values,
        })
    }
}

/// One value of a use: its type's byte, then as many bytes as that says.
fn read_value(r: &mut Reader<'_>, limits: &Limits) -> Result<HoleValue, Error> {
    let none = r.error(ErrorKind::BadHoleValue { ty: None });
    let ty = HoleType::from_byte(r.byte()?).ok_or(none)?;
    let offset = r.offset();
    let bad = |kind| Error { offset, kind };
    let not_a = || bad(ErrorKind::BadHoleValue { ty: Some(ty) });
    Ok(match ty {
        HoleType::Bool => match r.byte()? {
            0 => HoleValue::Bool(false),
            1 => HoleValue::Bool(true),
            _ => return Err(not_a()),
        },
        HoleType::Length => {
            let mut bytes = [0; 5];
            bytes.copy_from_slice(r.take(5)?);
            let [unit, a, b, c, d] = bytes;
            let number = f32::from_le_bytes([a, b, c, d]);
            if number.is_sign_negative() || !number.is_finite() {
                return Err(not_a());
            }
            match Unit::from_value(u32::from(unit)) {
                Some(unit) => HoleValue::Length(Length::new(unit, number).ok_or_else(not_a)?),
                None => HoleValue::LaterLength(bytes),
            }
        }
        HoleType::Color => {
            let mut bytes = [0; 4];
            bytes.copy_from_slice(r.take(4)?);
            let [r, g, b, a] = bytes;
            HoleValue::Color(Color { r, g, b, a })
        }
        HoleType::String | HoleType::Url => {
            let mut payload = r.sized()?;
            let offset = payload.offset();
            let bad = |kind| Error { offset, kind };
            let bytes = payload.rest();
            if bytes.len() > limits.max_hole_bytes {
                return Err(bad(ErrorKind::HoleTooLong {
                    bytes: bytes.len(),
                    limit: limits.max_hole_bytes,
                }));
            }
            let text = std::str::from_utf8(bytes).map_err(|_| bad(ErrorKind::InvalidUtf8))?;
            if ty == HoleType::String {
                HoleValue::String(text.to_owned())
            } else {
                let not_a = |_| bad(ErrorKind::BadHoleValue { ty: Some(ty) });
                HoleValue::Url(Url::new(text).map_err(not_a)?)
            }
        }
        HoleType::Enum => HoleValue::Enum(r.uleb()?),
        HoleType::Count => HoleValue::Count(r.uleb()?),
    })
}

// ---- text --------------------------------------------------------------------------------------

/// Writes `template 1 2 0:row row_index=$1 1:text $2`: the id, how many holes, then each node, as
/// its depth and element, its text and its properties; `$1` is hole 1.
pub(crate) fn write_text(out: &mut String, id: TemplateId, template: &Template) {
    out.push_str(&format!("template {id} {}", template.holes().len()));
    for node in template.nodes() {
        out.push_str(&format!(" {}:", node.depth));
        write_element(out, node.element, node.fallback);
        match &node.text {
            None => {}
            Some(TextSlot::Fixed(text)) => {
                out.push(' ');
                write_quoted(out, text);
            }
            Some(TextSlot::Hole(hole)) => out.push_str(&format!(" ${hole}")),
        }
        for slot in &node.props {
            out.push(' ');
            match slot {
                PropSlot::Fixed(p) => write_entry(out, p),
                PropSlot::Hole { tag, hole } => {
                    out.push_str(&format!("{}=${hole}", prop_text(*tag)));
                }
            }
        }
    }
}

/// The template [`write_text`] wrote as `tokens`, after the word `template`.
pub(crate) fn parse_text(tokens: &[&str]) -> Option<(TemplateId, Template)> {
    let (id, rest) = tokens.split_first()?;
    let (holes, rest) = rest.split_first()?;
    let id = TemplateId::new(parse_number(id)?)?;
    let hole = |token: &str| token.strip_prefix('$').map(parse_number);
    let mut nodes: Vec<TemplateNode> = Vec::new();
    for token in rest {
        // A node starts with its depth, which nothing else does.
        if let Some((depth, element)) = token
            .split_once(':')
            .filter(|(d, _)| d.bytes().all(|b| b.is_ascii_digit()))
        {
            nodes.push(TemplateNode {
                depth: parse_number(depth)?,
                element: parse_element(element)?,
                fallback: 0,
                text: None,
                props: Vec::new(),
            });
            continue;
        }
        let node = nodes.last_mut()?;
        let new = node.fallback == 0 && node.text.is_none() && node.props.is_empty();
        if let Some(fallback) = token.strip_prefix("fallback=") {
            new.then_some(())?;
            node.fallback = parse_element(fallback)?;
        } else if token.starts_with(['"', '$']) {
            (node.text.is_none() && node.props.is_empty()).then_some(())?;
            node.text = Some(match hole(token) {
                Some(hole) => TextSlot::Hole(hole?),
                None => TextSlot::Fixed(read_quoted(token)?),
            });
        } else {
            let (name, value) = token.split_once('=')?;
            node.props.push(match hole(value) {
                Some(hole) => PropSlot::Hole {
                    tag: parse_prop(name)?,
                    hole: hole?,
                },
                None => PropSlot::Fixed(parse_entry(token)?),
            });
        }
    }
    let template = Template::new(nodes).ok()?;
    (template.holes().len() == parse_number(holes)? as usize).then_some((id, template))
}

impl TemplateUse {
    /// Writes `use_template 1 7 3 0 "a" 5`: the template, the first node's id, where that goes (its
    /// parent and index, or `root`), then the values, each as its type is written; a URL as
    /// `url:"/a"`, an enumerated value as `enum:1`, a length in a unit this crate does not know as
    /// `length:x"0900000041"`.
    pub(crate) fn write_text(&self, out: &mut String) {
        out.push_str(&format!("use_template {} {}", self.template, self.first));
        match self.attach {
            Attach::Root => out.push_str(" root"),
            Attach::Under { parent, index } => out.push_str(&format!(" {parent} {index}")),
        }
        for value in &self.values {
            out.push(' ');
            match value {
                HoleValue::Bool(b) => out.push_str(&b.to_string()),
                HoleValue::Length(l) => out.push_str(&l.to_string()),
                HoleValue::LaterLength(bytes) => {
                    out.push_str("length:");
                    write_hex(out, bytes);
                }
                HoleValue::Color(c) => out.push_str(&c.to_string()),
                HoleValue::String(s) => write_quoted(out, s),
                HoleValue::Url(u) => {
                    out.push_str("url:");
                    write_quoted(out, u.as_str());
                }
                HoleValue::Enum(n) => out.push_str(&format!("enum:{n}")),
                HoleValue::Count(n) => out.push_str(&n.to_string()),
            }
        }
    }

    /// The use [`TemplateUse::write_text`] wrote as `tokens`, after the word `use_template`.
    pub(crate) fn parse_text(tokens: &[&str]) -> Option<Self> {
        let [template, first, attach, rest @ ..] = tokens else {
            return None;
        };
        let (attach, values) = if *attach == "root" {
            (Attach::Root, rest)
        } else {
            let (index, values) = rest.split_first()?;
            let (parent, index) = (parse_id(attach)?, parse_number(index)?);
            (Attach::Under { parent, index }, values)
        };
        Some(Self {
            template: TemplateId::new(parse_number(template)?)?,
            first: parse_id(first)?,
            attach,
            values: values
                .iter()
                .map(|t| parse_value(t))
                .collect::<Option<_>>()?,
        })
    }
}

fn parse_value(token: &str) -> Option<HoleValue> {
    if let Some(url) = token.strip_prefix("url:") {
        return Some(HoleValue::Url(Url::new(read_quoted(url)?).ok()?));
    }
    if let Some(number) = token.strip_prefix("enum:") {
        return parse_number(number).map(HoleValue::Enum);
    }
    if let Some(bytes) = token.strip_prefix("length:") {
        return Some(HoleValue::LaterLength(read_hex(bytes)?.try_into().ok()?));
    }
    let of = |prop: Prop| {
        crate::value::read_value_text(prop, token).map(|value| HoleValue::from(&value))
    };
    // Each is written as no other type is, so the property only names the type.
    match token.as_bytes().first()? {
        b't' | b'f' => of(Prop::Bold),
        b'#' => of(Prop::Background),
        b'"' => of(Prop::Key),
        _ => parse_number(token)
            .map(HoleValue::Count)
            .or_else(|| of(Prop::Gap)),
    }
}
