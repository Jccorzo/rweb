//! Why a batch was refused: one error type, with the byte offset it was found at.

use std::fmt;

use crate::op::NodeId;
use crate::vocab::Prop;

/// A refused batch (or event sequence): what was wrong, and where.
///
/// `offset` is a byte offset into the batch: of the malformed byte for a decoding error, of
/// the operation's record for an operation the tree refuses, and the batch's length for a
/// check made once the whole batch is applied (an unattached node, a bound on the whole tree).
/// For operations applied without bytes ([`crate::Tree::apply_patch_ops`]) it is the offset
/// the operation would have in their encoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    /// The byte offset.
    pub offset: usize,
    /// What was wrong.
    pub kind: ErrorKind,
}

/// What was wrong with a batch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    // ---- bytes
    /// The bytes end inside an integer, a record or a value.
    UnexpectedEnd,
    /// An integer in a longer form than it needs.
    OverlongInteger,
    /// An integer past 32 bits.
    IntegerTooLarge,
    /// A record's length runs past the bytes left.
    LengthPastEnd {
        /// The declared length.
        length: u32,
    },
    /// Bytes left over in a payload of fixed shape.
    TrailingBytes,
    /// A string that is not UTF-8.
    InvalidUtf8,
    /// A property value that is not of its property's type.
    BadValue {
        /// The property.
        prop: Prop,
    },
    /// A record with a tag this reader does not know and may not skip.
    UnknownRecord {
        /// The tag.
        tag: u32,
    },
    /// A property with a tag this reader does not know and may not skip.
    UnknownProperty {
        /// The tag.
        tag: u32,
    },
    /// Property tags in one operation not in strictly ascending order.
    PropertiesOutOfOrder {
        /// The tag out of order.
        tag: u32,
    },
    /// A node id of zero.
    ZeroId,
    /// An element tag of zero.
    ZeroElement,

    // ---- limits
    /// The batch has more bytes than the limit.
    BatchTooLarge {
        /// Its size.
        bytes: usize,
        /// The limit.
        limit: usize,
    },
    /// The batch has more records than the limit.
    TooManyOps {
        /// The limit.
        limit: usize,
    },
    /// A text longer than the limit.
    TextTooLong {
        /// Its size.
        bytes: usize,
        /// The limit.
        limit: usize,
    },
    /// A string value longer than the limit.
    ValueTooLong {
        /// Its size.
        bytes: usize,
        /// The limit.
        limit: usize,
    },
    /// The tree would hold more nodes than the limit.
    TooManyNodes {
        /// How many it would hold.
        nodes: usize,
        /// The limit.
        limit: usize,
    },
    /// A node would be deeper than the limit.
    TooDeep {
        /// The node.
        node: NodeId,
        /// The limit.
        limit: usize,
    },
    /// The tree would hold more bytes of text and string values than the limit.
    TreeTooLarge {
        /// How many it would hold.
        bytes: usize,
        /// The limit.
        limit: usize,
    },

    // ---- the tree
    /// A create names a node that exists.
    IdInUse(NodeId),
    /// A create names a node the same batch already created or removed.
    IdReused(NodeId),
    /// An operation names a node that does not exist.
    NoSuchNode(NodeId),
    /// A text operation on a node that does not hold text.
    NotText(NodeId),
    /// An insert under a node that does not hold children.
    NotContainer(NodeId),
    /// An insert that would make a node its own ancestor.
    Cycle {
        /// The parent.
        parent: NodeId,
        /// The child.
        child: NodeId,
    },
    /// An insert of the root as a child.
    RootAsChild(NodeId),
    /// A root operation on a node that has a parent.
    HasParent(NodeId),
    /// An insert past the end of the parent's children.
    IndexOutOfRange {
        /// The parent.
        parent: NodeId,
        /// The index.
        index: u32,
        /// How many children it has.
        len: usize,
    },
    /// A node left outside the tree at the end of the batch.
    Unattached(NodeId),
}

impl ErrorKind {
    /// Its name in `docs/VIEW.md` and in the conformance vectors.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::UnexpectedEnd => "unexpected_end",
            Self::OverlongInteger => "overlong_integer",
            Self::IntegerTooLarge => "integer_too_large",
            Self::LengthPastEnd { .. } => "length_past_end",
            Self::TrailingBytes => "trailing_bytes",
            Self::InvalidUtf8 => "invalid_utf8",
            Self::BadValue { .. } => "bad_value",
            Self::UnknownRecord { .. } => "unknown_record",
            Self::UnknownProperty { .. } => "unknown_property",
            Self::PropertiesOutOfOrder { .. } => "properties_out_of_order",
            Self::ZeroId => "zero_id",
            Self::ZeroElement => "zero_element",
            Self::BatchTooLarge { .. } => "batch_too_large",
            Self::TooManyOps { .. } => "too_many_ops",
            Self::TextTooLong { .. } => "text_too_long",
            Self::ValueTooLong { .. } => "value_too_long",
            Self::TooManyNodes { .. } => "too_many_nodes",
            Self::TooDeep { .. } => "too_deep",
            Self::TreeTooLarge { .. } => "tree_too_large",
            Self::IdInUse(_) => "id_in_use",
            Self::IdReused(_) => "id_reused",
            Self::NoSuchNode(_) => "no_such_node",
            Self::NotText(_) => "not_text",
            Self::NotContainer(_) => "not_container",
            Self::Cycle { .. } => "cycle",
            Self::RootAsChild(_) => "root_as_child",
            Self::HasParent(_) => "has_parent",
            Self::IndexOutOfRange { .. } => "index_out_of_range",
            Self::Unattached(_) => "unattached",
        }
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedEnd => f.write_str("the bytes end too early"),
            Self::OverlongInteger => f.write_str("an integer is not in its shortest form"),
            Self::IntegerTooLarge => f.write_str("an integer is larger than 32 bits"),
            Self::LengthPastEnd { length } => {
                write!(f, "a record of {length} bytes runs past the end")
            }
            Self::TrailingBytes => f.write_str("a payload has bytes left over"),
            Self::InvalidUtf8 => f.write_str("a string is not UTF-8"),
            Self::BadValue { prop } => write!(
                f,
                "property `{}` does not hold a {}",
                prop.name(),
                prop.ty().name()
            ),
            Self::UnknownRecord { tag } => write!(f, "record {tag} is unknown and not skippable"),
            Self::UnknownProperty { tag } => {
                write!(f, "property {tag} is unknown and not skippable")
            }
            Self::PropertiesOutOfOrder { tag } => {
                write!(f, "property {tag} is out of ascending order")
            }
            Self::ZeroId => f.write_str("a node id is zero"),
            Self::ZeroElement => f.write_str("an element tag is zero"),
            Self::BatchTooLarge { bytes, limit } => {
                write!(f, "the batch has {bytes} bytes, more than {limit}")
            }
            Self::TooManyOps { limit } => write!(f, "the batch has more than {limit} records"),
            Self::TextTooLong { bytes, limit } => {
                write!(f, "a text of {bytes} bytes is longer than {limit}")
            }
            Self::ValueTooLong { bytes, limit } => {
                write!(f, "a value of {bytes} bytes is longer than {limit}")
            }
            Self::TooManyNodes { nodes, limit } => {
                write!(f, "the tree would have {nodes} nodes, more than {limit}")
            }
            Self::TooDeep { node, limit } => {
                write!(f, "node {node} would be deeper than {limit} levels")
            }
            Self::TreeTooLarge { bytes, limit } => write!(
                f,
                "the tree would hold {bytes} bytes of text and strings, more than {limit}"
            ),
            Self::IdInUse(id) => write!(f, "node {id} already exists"),
            Self::IdReused(id) => write!(f, "node {id} was already used in this batch"),
            Self::NoSuchNode(id) => write!(f, "node {id} does not exist"),
            Self::NotText(id) => write!(f, "node {id} does not hold text"),
            Self::NotContainer(id) => write!(f, "node {id} does not hold children"),
            Self::Cycle { parent, child } => {
                write!(
                    f,
                    "node {child} cannot go under its own descendant {parent}"
                )
            }
            Self::RootAsChild(id) => write!(f, "node {id} is the root"),
            Self::HasParent(id) => write!(f, "node {id} has a parent"),
            Self::IndexOutOfRange { parent, index, len } => write!(
                f,
                "index {index} is past the {len} children of node {parent}"
            ),
            Self::Unattached(id) => write!(f, "node {id} is not in the tree"),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "at byte {}: {}", self.offset, self.kind)
    }
}

impl std::error::Error for Error {}
