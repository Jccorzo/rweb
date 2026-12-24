//! Batches: operations as records, their encoder, the bounded decoder, and a line-based text
//! form (what the conformance vectors are written in).

use std::fmt;
use std::num::NonZeroU32;

use crate::error::{Error, ErrorKind};
use crate::limits::Limits;
use crate::template::{Template, TemplateId, TemplateUse};
use crate::value::{read_hex, read_value, read_value_text, value_len, write_hex, write_value};
use crate::vocab::{Element, Prop, Value, op};
use crate::wire::{Reader, len_u32, put_uleb, skippable, uleb_len};

/// A node's id: non-zero, chosen by the producer, unique in a page instance and never reused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(NonZeroU32);

impl NodeId {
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

    /// Its number, which is not zero.
    pub(crate) const fn number(self) -> NonZeroU32 {
        self.0
    }

    /// The id numbered after `last`, or the first one.
    pub fn after(last: Option<Self>) -> Self {
        Self(last.map_or(NonZeroU32::MIN, |n| n.0.saturating_add(1)))
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// One property record of a [`Op::Set`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PropEntry {
    /// A known property and its value.
    Value(Prop, Value),
    /// A property this reader does not know (skippable, so it is ignored), or a known property
    /// whose value names an enumerated value or unit this reader does not know (so the property
    /// is cleared): kept as bytes.
    Raw {
        /// The property tag.
        tag: u32,
        /// The value's bytes.
        payload: Vec<u8>,
    },
}

impl PropEntry {
    /// Its property tag.
    pub fn tag(&self) -> u32 {
        match self {
            Self::Value(p, _) => p.tag(),
            Self::Raw { tag, .. } => *tag,
        }
    }

    /// How many bytes its value takes.
    pub(crate) fn payload_len(&self) -> usize {
        match self {
            Self::Value(_, v) => value_len(v),
            Self::Raw { payload, .. } => payload.len(),
        }
    }

    /// Appends its value's bytes to `out`.
    pub(crate) fn put_payload(&self, out: &mut Vec<u8>) {
        match self {
            Self::Value(_, v) => crate::value::put_value(out, v),
            Self::Raw { payload, .. } => out.extend_from_slice(payload),
        }
    }
}

/// One operation of a batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    /// Creates a detached node.
    Create {
        /// The new node's id.
        id: NodeId,
        /// Its element tag (not zero).
        element: u32,
        /// The element tag to draw instead when the reader does not know `element`; 0 for none.
        fallback: u32,
    },
    /// Sets properties, in ascending tag order.
    Set {
        /// The node.
        id: NodeId,
        /// The properties.
        props: Vec<PropEntry>,
    },
    /// Clears properties, in ascending tag order.
    Clear {
        /// The node.
        id: NodeId,
        /// The property tags.
        tags: Vec<u32>,
    },
    /// Sets the text of a text node.
    Text {
        /// The node.
        id: NodeId,
        /// The text.
        text: String,
    },
    /// Inserts `child` into `parent` at `index`, first taking it from its parent if it has one
    /// (`index` counts the children after that).
    Insert {
        /// The parent.
        parent: NodeId,
        /// Where among its children.
        index: u32,
        /// The child.
        child: NodeId,
    },
    /// Removes a node and its subtree.
    Remove {
        /// The node.
        id: NodeId,
    },
    /// Makes a node without a parent the root.
    Root {
        /// The node.
        id: NodeId,
    },
    /// Declares a template, for the uses of it in this batch and in later ones. It draws nothing.
    /// None is among the operations a tree applied ([`crate::Applied::ops`]).
    Template {
        /// Its id, which no template of the tree has yet.
        id: TemplateId,
        /// The template.
        template: Template,
    },
    /// Creates the nodes of a template and attaches them. A tree applies the plain operations it
    /// stands for, and has those in its place among what it applied ([`crate::Applied::ops`]).
    UseTemplate(Box<TemplateUse>),
    /// A record this reader does not know whose tag says it may be skipped: kept, and ignored
    /// when applied.
    Unknown {
        /// Its tag (odd).
        tag: u32,
        /// Its payload.
        payload: Vec<u8>,
    },
}

impl Op {
    /// Creates node `id` of a known element, with no fallback.
    pub fn create(id: NodeId, element: Element) -> Self {
        Self::Create {
            id,
            element: element.tag(),
            fallback: 0,
        }
    }

    /// Its record tag.
    pub fn tag(&self) -> u32 {
        match self {
            Self::Create { .. } => op::CREATE,
            Self::Set { .. } => op::SET,
            Self::Clear { .. } => op::CLEAR,
            Self::Text { .. } => op::TEXT,
            Self::Insert { .. } => op::INSERT,
            Self::Remove { .. } => op::REMOVE,
            Self::Root { .. } => op::ROOT,
            Self::Template { .. } => op::TEMPLATE,
            Self::UseTemplate(_) => op::USE_TEMPLATE,
            Self::Unknown { tag, .. } => *tag,
        }
    }

    fn payload_len(&self) -> usize {
        let id = |id: &NodeId| uleb_len(id.get());
        match self {
            Self::Create {
                id: n,
                element,
                fallback,
            } => id(n) + uleb_len(*element) + uleb_len(*fallback),
            Self::Set { id: n, props } => {
                id(n)
                    + props
                        .iter()
                        .map(|p| {
                            let len = p.payload_len();
                            uleb_len(p.tag()) + uleb_len(len_u32(len)) + len
                        })
                        .sum::<usize>()
            }
            Self::Clear { id: n, tags } => id(n) + tags.iter().map(|t| uleb_len(*t)).sum::<usize>(),
            Self::Text { id: n, text } => id(n) + text.len(),
            Self::Insert {
                parent,
                index,
                child,
            } => id(parent) + uleb_len(*index) + id(child),
            Self::Remove { id: n } | Self::Root { id: n } => id(n),
            Self::Template { id, template } => crate::template::payload_len(*id, template),
            Self::UseTemplate(u) => u.payload_len(),
            Self::Unknown { payload, .. } => payload.len(),
        }
    }

    /// How many bytes its record takes.
    pub fn encoded_len(&self) -> usize {
        self.encoded_len_with(0)
    }

    /// How many bytes its record would take with `more` in its payload.
    pub(crate) fn encoded_len_with(&self, more: usize) -> usize {
        let len = self.payload_len() + more;
        uleb_len(self.tag()) + uleb_len(len_u32(len)) + len
    }

    /// Appends its record to `out`.
    pub fn encode_into(&self, out: &mut Vec<u8>) {
        put_uleb(out, self.tag());
        put_uleb(out, len_u32(self.payload_len()));
        match self {
            Self::Create {
                id,
                element,
                fallback,
            } => {
                put_uleb(out, id.get());
                put_uleb(out, *element);
                put_uleb(out, *fallback);
            }
            Self::Set { id, props } => {
                put_uleb(out, id.get());
                for p in props {
                    put_uleb(out, p.tag());
                    put_uleb(out, len_u32(p.payload_len()));
                    p.put_payload(out);
                }
            }
            Self::Clear { id, tags } => {
                put_uleb(out, id.get());
                for t in tags {
                    put_uleb(out, *t);
                }
            }
            Self::Text { id, text } => {
                put_uleb(out, id.get());
                out.extend_from_slice(text.as_bytes());
            }
            Self::Insert {
                parent,
                index,
                child,
            } => {
                put_uleb(out, parent.get());
                put_uleb(out, *index);
                put_uleb(out, child.get());
            }
            Self::Remove { id } | Self::Root { id } => put_uleb(out, id.get()),
            Self::Template { id, template } => crate::template::put_payload(out, *id, template),
            Self::UseTemplate(u) => u.put_payload(out),
            Self::Unknown { payload, .. } => out.extend_from_slice(payload),
        }
    }
}

/// The bytes of `ops`, in order.
pub fn encode(ops: &[Op]) -> Vec<u8> {
    let mut out = Vec::with_capacity(ops.iter().map(Op::encoded_len).sum());
    for op in ops {
        op.encode_into(&mut out);
    }
    out
}

/// Appends the bytes of `ops` to `out` after their length (unsigned LEB128): one batch of a payload
/// that holds several ([`batches`]).
pub fn encode_sized(ops: &[Op], out: &mut Vec<u8>) {
    put_uleb(out, len_u32(ops.iter().map(Op::encoded_len).sum()));
    for op in ops {
        op.encode_into(out);
    }
}

/// The batches in a payload that holds several one after another, each after its length
/// ([`encode_sized`]), with the offset where each starts. Nothing in them is read. A length that is
/// none, or goes past the end, is the last item.
pub fn batches(bytes: &[u8]) -> impl Iterator<Item = Result<(usize, &[u8]), Error>> {
    let mut left = Reader::new(bytes, 0);
    std::iter::from_fn(move || {
        if left.is_empty() {
            return None;
        }
        let batch = left.sized().map(|mut b| (b.offset(), b.rest()));
        if batch.is_err() {
            left.rest();
        }
        Some(batch)
    })
}

/// What becomes of the properties that a batch sets or clears and this reader does not know, all of
/// which may be skipped. (A template always keeps those it has: a use counts them.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unknown {
    /// They are kept as they are: for who wants the batch.
    Kept,
    /// They are read past, and nothing is kept for them: for who applies it. A batch has room for
    /// millions, and each would take many times what it takes there.
    Skipped,
}

/// The operations in `bytes`, checked against `limits` before anything is allocated for them.
pub fn decode(bytes: &[u8], limits: &Limits) -> Result<Vec<Op>, Error> {
    Ok(decode_located(bytes, limits, Unknown::Kept)?
        .into_iter()
        .map(|(_, op)| op)
        .collect())
}

/// Each operation with the offset of its record.
pub(crate) fn decode_located(
    bytes: &[u8],
    limits: &Limits,
    unknown: Unknown,
) -> Result<Vec<(usize, Op)>, Error> {
    if bytes.len() > limits.max_batch_bytes {
        return Err(Error {
            offset: 0,
            kind: ErrorKind::BatchTooLarge {
                bytes: bytes.len(),
                limit: limits.max_batch_bytes,
            },
        });
    }
    let mut r = Reader::new(bytes, 0);
    let mut out = Vec::new();
    while !r.is_empty() {
        if out.len() >= limits.max_ops {
            return Err(r.error(ErrorKind::TooManyOps {
                limit: limits.max_ops,
            }));
        }
        let rec = r.record()?;
        let op = read_op(rec.tag, rec.payload, limits, unknown).map_err(|mut e| {
            // An unknown record is refused at its tag, and one that is too large.
            if matches!(
                e.kind,
                ErrorKind::UnknownRecord { .. } | ErrorKind::TemplateTooLarge { .. }
            ) {
                e.offset = rec.offset;
            }
            e
        })?;
        out.push((rec.offset, op));
    }
    Ok(out)
}

/// A node's id.
pub(crate) fn id(r: &mut Reader<'_>) -> Result<NodeId, Error> {
    let at = r.offset();
    let v = r.uleb()?;
    NodeId::new(v).ok_or(Error {
        offset: at,
        kind: ErrorKind::ZeroId,
    })
}

fn end(r: &Reader<'_>) -> Result<(), Error> {
    if r.is_empty() {
        Ok(())
    } else {
        Err(r.error(ErrorKind::TrailingBytes))
    }
}

/// The value `payload` of property `tag`, which is known or skippable: its bytes when this reader
/// does not know the property, or the value.
pub(crate) fn read_entry(
    tag: u32,
    mut payload: Reader<'_>,
    limits: &Limits,
) -> Result<PropEntry, Error> {
    if let Some(prop) = Prop::from_tag(tag)
        && let Some(v) = read_value(prop, payload, limits)?
    {
        return Ok(PropEntry::Value(prop, v));
    }
    Ok(PropEntry::Raw {
        tag,
        payload: payload.rest().to_vec(),
    })
}

/// The text that is the rest of `r`.
pub(crate) fn read_text(r: &mut Reader<'_>, limits: &Limits) -> Result<String, Error> {
    let at = r.offset();
    let bytes = r.rest();
    if bytes.len() > limits.max_text_bytes {
        return Err(Error {
            offset: at,
            kind: ErrorKind::TextTooLong {
                bytes: bytes.len(),
                limit: limits.max_text_bytes,
            },
        });
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Error {
        offset: at,
        kind: ErrorKind::InvalidUtf8,
    })?;
    Ok(text.to_owned())
}

fn read_op(tag: u32, mut r: Reader<'_>, limits: &Limits, unknown: Unknown) -> Result<Op, Error> {
    let op = match tag {
        op::CREATE => {
            let id = id(&mut r)?;
            let at = r.offset();
            let element = r.uleb()?;
            if element == 0 {
                return Err(Error {
                    offset: at,
                    kind: ErrorKind::ZeroElement,
                });
            }
            let fallback = r.uleb()?;
            Op::Create {
                id,
                element,
                fallback,
            }
        }
        op::SET => {
            let id = id(&mut r)?;
            let mut props = Vec::new();
            let mut last = None;
            while !r.is_empty() {
                let rec = r.record()?;
                if last.is_some_and(|l| rec.tag <= l) {
                    return Err(Error {
                        offset: rec.offset,
                        kind: ErrorKind::PropertiesOutOfOrder { tag: rec.tag },
                    });
                }
                last = Some(rec.tag);
                if Prop::from_tag(rec.tag).is_none() {
                    if !skippable(rec.tag) {
                        return Err(Error {
                            offset: rec.offset,
                            kind: ErrorKind::UnknownProperty { tag: rec.tag },
                        });
                    }
                    if unknown == Unknown::Skipped {
                        continue;
                    }
                }
                props.push(read_entry(rec.tag, rec.payload, limits)?);
            }
            Op::Set { id, props }
        }
        op::CLEAR => {
            let id = id(&mut r)?;
            let mut tags = Vec::new();
            let mut last = None;
            while !r.is_empty() {
                let at = r.offset();
                let t = r.uleb()?;
                if last.is_some_and(|l| t <= l) {
                    return Err(Error {
                        offset: at,
                        kind: ErrorKind::PropertiesOutOfOrder { tag: t },
                    });
                }
                last = Some(t);
                if Prop::from_tag(t).is_none() {
                    if !skippable(t) {
                        return Err(Error {
                            offset: at,
                            kind: ErrorKind::UnknownProperty { tag: t },
                        });
                    }
                    if unknown == Unknown::Skipped {
                        continue;
                    }
                }
                tags.push(t);
            }
            Op::Clear { id, tags }
        }
        op::TEXT => {
            let id = id(&mut r)?;
            Op::Text {
                id,
                text: read_text(&mut r, limits)?,
            }
        }
        op::INSERT => {
            let parent = id(&mut r)?;
            let index = r.uleb()?;
            let child = id(&mut r)?;
            Op::Insert {
                parent,
                index,
                child,
            }
        }
        op::REMOVE => Op::Remove { id: id(&mut r)? },
        op::ROOT => Op::Root { id: id(&mut r)? },
        op::TEMPLATE => {
            let (id, template) = crate::template::read(&mut r, limits)?;
            Op::Template { id, template }
        }
        op::USE_TEMPLATE => TemplateUse::read(&mut r, limits)?.into(),
        tag if skippable(tag) => Op::Unknown {
            tag,
            payload: r.rest().to_vec(),
        },
        tag => {
            return Err(Error {
                offset: r.offset(),
                kind: ErrorKind::UnknownRecord { tag },
            });
        }
    };
    end(&r)?;
    Ok(op)
}

// ---- text -----------------------------------------------------------------------------------

/// A line of the text form that does not parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextError {
    /// The line, counted from 1.
    pub line: usize,
    /// What is wrong.
    pub message: String,
}

impl fmt::Display for TextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for TextError {}

/// An element tag as text: its name, or `?tag`.
pub(crate) fn element_text(tag: u32) -> String {
    Element::from_tag(tag).map_or_else(|| format!("?{tag}"), |e| e.name().to_owned())
}

/// Writes an element and, if there is one, its fallback.
pub(crate) fn write_element(out: &mut String, element: u32, fallback: u32) {
    out.push_str(&element_text(element));
    if fallback != 0 {
        out.push_str(" fallback=");
        out.push_str(&element_text(fallback));
    }
}

/// A property tag as text: its name, or `?tag`.
pub(crate) fn prop_text(tag: u32) -> String {
    Prop::from_tag(tag).map_or_else(|| format!("?{tag}"), |p| p.name().to_owned())
}

/// Writes a property entry as `name=value`.
pub(crate) fn write_entry(out: &mut String, p: &PropEntry) {
    out.push_str(&prop_text(p.tag()));
    out.push('=');
    match p {
        PropEntry::Value(_, v) => write_value(out, v),
        PropEntry::Raw { payload, .. } => write_hex(out, payload),
    }
}

impl fmt::Display for Op {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let out = match self {
            Self::Create {
                id,
                element,
                fallback,
            } => {
                let mut out = format!("create {id} ");
                write_element(&mut out, *element, *fallback);
                out
            }
            Self::Set { id, props } => {
                let mut out = format!("set {id}");
                for p in props {
                    out.push(' ');
                    write_entry(&mut out, p);
                }
                out
            }
            Self::Clear { id, tags } => {
                let mut out = format!("clear {id}");
                for t in tags {
                    out.push(' ');
                    out.push_str(&prop_text(*t));
                }
                out
            }
            Self::Text { id, text } => {
                let mut out = format!("text {id} ");
                crate::value::write_quoted(&mut out, text);
                out
            }
            Self::Insert {
                parent,
                index,
                child,
            } => format!("insert {parent} {index} {child}"),
            Self::Remove { id } => format!("remove {id}"),
            Self::Root { id } => format!("root {id}"),
            Self::Template { id, template } => {
                let mut out = String::new();
                crate::template::write_text(&mut out, *id, template);
                out
            }
            Self::UseTemplate(u) => {
                let mut out = String::new();
                u.write_text(&mut out);
                out
            }
            Self::Unknown { tag, payload } => {
                let mut out = format!("?{tag} ");
                write_hex(&mut out, payload);
                out
            }
        };
        f.write_str(&out)
    }
}

/// Splits a line into tokens at spaces outside double quotes.
pub(crate) fn tokens(line: &str) -> Option<Vec<&str>> {
    let mut out = Vec::new();
    let mut start = None;
    let mut quoted = false;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        if quoted {
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => quoted = false,
                _ => {}
            }
            continue;
        }
        match c {
            ' ' | '\t' => {
                if let Some(s) = start.take() {
                    out.push(&line[s..i]);
                }
            }
            c => {
                if start.is_none() {
                    start = Some(i);
                }
                if c == '"' {
                    quoted = true;
                }
            }
        }
    }
    if quoted {
        return None;
    }
    if let Some(s) = start {
        out.push(&line[s..]);
    }
    Some(out)
}

/// A tag written as a name (looked up with `by_name`) or as `?tag` for a tag `by_name`'s
/// table does not hold. A known tag must be written by name, so each has one spelling.
pub(crate) fn parse_tag(
    token: &str,
    by_name: impl Fn(&str) -> Option<u32>,
    known: impl Fn(u32) -> bool,
) -> Option<u32> {
    match token.strip_prefix('?') {
        Some(n) => {
            let t: u32 = n.parse().ok()?;
            (t != 0 && t.to_string() == n && !known(t)).then_some(t)
        }
        None => by_name(token),
    }
}

/// A number in its one spelling: decimal digits, no sign, no leading zero.
pub(crate) fn parse_number(token: &str) -> Option<u32> {
    let n: u32 = token.parse().ok()?;
    (n.to_string() == token).then_some(n)
}

pub(crate) fn parse_id(token: &str) -> Option<NodeId> {
    NodeId::new(parse_number(token)?)
}

pub(crate) fn parse_element(token: &str) -> Option<u32> {
    parse_tag(
        token,
        |n| Element::from_name(n).map(Element::tag),
        |t| Element::from_tag(t).is_some(),
    )
}

pub(crate) fn parse_prop(token: &str) -> Option<u32> {
    parse_tag(
        token,
        |n| Prop::from_name(n).map(Prop::tag),
        |t| Prop::from_tag(t).is_some(),
    )
}

/// A property entry written as `name=value`, or `name=x"…"` / `?tag=x"…"` for raw bytes.
pub(crate) fn parse_entry(token: &str) -> Option<PropEntry> {
    let (name, value) = token.split_once('=')?;
    let tag = parse_prop(name)?;
    if let Some(payload) = read_hex(value) {
        return Some(PropEntry::Raw { tag, payload });
    }
    let prop = Prop::from_tag(tag)?;
    Some(PropEntry::Value(prop, read_value_text(prop, value)?))
}

impl Op {
    /// The operation written as `line` in the text form `Display` writes.
    pub fn parse(line: &str) -> Result<Self, String> {
        let toks = tokens(line).ok_or("an unterminated string")?;
        let bad = || format!("cannot read `{line}`");
        let (&first, rest) = toks.split_first().ok_or("an empty line")?;
        let arg = |i: usize| rest.get(i).copied().ok_or_else(bad);
        let n_args = |n: usize| {
            if rest.len() == n { Ok(()) } else { Err(bad()) }
        };
        let op = match first {
            "create" => {
                let id = parse_id(arg(0)?).ok_or_else(bad)?;
                let element = parse_element(arg(1)?).ok_or_else(bad)?;
                let fallback = match rest.get(2) {
                    None => 0,
                    Some(t) => {
                        n_args(3)?;
                        parse_element(t.strip_prefix("fallback=").ok_or_else(bad)?)
                            .ok_or_else(bad)?
                    }
                };
                Self::Create {
                    id,
                    element,
                    fallback,
                }
            }
            "set" => Self::Set {
                id: parse_id(arg(0)?).ok_or_else(bad)?,
                props: rest[1..]
                    .iter()
                    .map(|t| parse_entry(t).ok_or_else(bad))
                    .collect::<Result<_, _>>()?,
            },
            "clear" => Self::Clear {
                id: parse_id(arg(0)?).ok_or_else(bad)?,
                tags: rest[1..]
                    .iter()
                    .map(|t| parse_prop(t).ok_or_else(bad))
                    .collect::<Result<_, _>>()?,
            },
            "text" => {
                n_args(2)?;
                Self::Text {
                    id: parse_id(arg(0)?).ok_or_else(bad)?,
                    text: crate::value::read_quoted(arg(1)?).ok_or_else(bad)?,
                }
            }
            "insert" => {
                n_args(3)?;
                Self::Insert {
                    parent: parse_id(arg(0)?).ok_or_else(bad)?,
                    index: parse_number(arg(1)?).ok_or_else(bad)?,
                    child: parse_id(arg(2)?).ok_or_else(bad)?,
                }
            }
            "remove" => {
                n_args(1)?;
                Self::Remove {
                    id: parse_id(arg(0)?).ok_or_else(bad)?,
                }
            }
            "root" => {
                n_args(1)?;
                Self::Root {
                    id: parse_id(arg(0)?).ok_or_else(bad)?,
                }
            }
            "template" => {
                let (id, template) = crate::template::parse_text(rest).ok_or_else(bad)?;
                Self::Template { id, template }
            }
            "use_template" => TemplateUse::parse_text(rest).ok_or_else(bad)?.into(),
            unknown => {
                n_args(1)?;
                let tag = parse_tag(unknown, |_| None, is_op_tag).ok_or_else(bad)?;
                Self::Unknown {
                    tag,
                    payload: read_hex(arg(0)?).ok_or_else(bad)?,
                }
            }
        };
        Ok(op)
    }
}

fn is_op_tag(t: u32) -> bool {
    matches!(
        t,
        op::CREATE
            | op::SET
            | op::CLEAR
            | op::TEXT
            | op::INSERT
            | op::REMOVE
            | op::ROOT
            | op::TEMPLATE
            | op::USE_TEMPLATE
    )
}

/// The operations written in `text`, one per line; blank lines and lines starting with `#`
/// are left out.
pub fn parse_ops(text: &str) -> Result<Vec<Op>, TextError> {
    text.lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .map(|(i, l)| {
            Op::parse(l.trim()).map_err(|message| TextError {
                line: i + 1,
                message,
            })
        })
        .collect()
}
