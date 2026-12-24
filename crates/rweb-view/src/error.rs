//! Why a batch was refused: one error type, with the byte offset it was found at.

use std::fmt;

use crate::behaviour::{ShortcutError, ToggleError};
use crate::op::NodeId;
use crate::overlay::OverlayError;
use crate::template::{HoleType, TemplateError, TemplateId};
use crate::url::UrlError;
use crate::vocab::Prop;

/// A refused batch (or event sequence): what was wrong, and where.
///
/// `offset` is a byte offset into the batch: of the malformed byte for a decoding error, of
/// the operation's record for an operation the tree refuses, and the batch's length for a
/// check made once the whole batch is applied (an unattached node, a bound on the whole tree).
/// For an operation a use of a template stands for it is the offset of the use's record.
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
    /// A URL a page may not lead to or load.
    BadUrl {
        /// The property.
        prop: Prop,
        /// What is wrong with it.
        why: UrlError,
    },
    /// A number outside the range its property takes: a heading's level, an image's width or
    /// height (at most [`crate::Limits::max_image_side`]), or a list's total and its rows'
    /// height (at most [`crate::Limits::max_total_rows`] and
    /// [`crate::Limits::max_row_height`]).
    OutOfRange {
        /// The property.
        prop: Prop,
        /// The number.
        value: u32,
        /// The least it may be.
        min: u32,
        /// The most it may be.
        max: u32,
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
    /// The batch has more bytes than the limit, or would have with its uses of templates written
    /// out.
    BatchTooLarge {
        /// Its size.
        bytes: usize,
        /// The limit.
        limit: usize,
    },
    /// The batch has more records than the limit, or would have with its uses of templates written
    /// out.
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
    /// A text input's value longer than the limit.
    InputTooLong {
        /// Its size.
        bytes: usize,
        /// The limit.
        limit: usize,
    },
    /// A select or radio group would hold more options than the limit.
    TooManyOptions {
        /// The select or radio group.
        node: NodeId,
        /// The limit.
        limit: usize,
    },
    /// A control state in an event that is none of the states (`docs/VIEW.md`, section 14).
    BadState,
    /// A submit event with more bytes than the limit.
    SubmitTooLarge {
        /// Its payload's size.
        bytes: usize,
        /// The limit.
        limit: usize,
    },
    /// A form would hold more named controls than the limit.
    TooManyControls {
        /// The form.
        form: NodeId,
        /// The limit.
        limit: usize,
    },
    /// A URL longer than the limit.
    UrlTooLong {
        /// Its size.
        bytes: usize,
        /// The limit.
        limit: usize,
    },
    /// A paragraph or heading would hold more inline runs than the limit.
    TooManyRuns {
        /// The paragraph or heading.
        node: NodeId,
        /// The limit.
        limit: usize,
    },
    /// The tree would hold more images than the limit.
    TooManyImages {
        /// How many it would hold.
        images: usize,
        /// The limit.
        limit: usize,
    },
    /// The tree would declare more styles of states than the limit.
    TooManyStateStyles {
        /// How many it would declare.
        styles: usize,
        /// The limit.
        limit: usize,
    },
    /// The tree would hold more disclosures than the limit.
    TooManyDisclosures {
        /// How many it would hold.
        disclosures: usize,
        /// The limit.
        limit: usize,
    },
    /// A disclosure that names no node it can toggle.
    BadToggle {
        /// The disclosure.
        node: NodeId,
        /// What is wrong with the node it names.
        why: ToggleError,
    },
    /// A dialog, popover or menu that cannot be one.
    BadOverlay {
        /// The overlay.
        node: NodeId,
        /// What is wrong with it.
        why: OverlayError,
    },
    /// The page would have more dialogs, popovers and menus open than the limit.
    TooManyOpen {
        /// How many it would have open.
        open: usize,
        /// The limit.
        limit: usize,
    },
    /// A `shortcut` a page may not bind.
    BadShortcut {
        /// What is wrong with it.
        why: ShortcutError,
    },
    /// The tree would bind more keys than the limit.
    TooManyShortcuts {
        /// How many it would bind.
        shortcuts: usize,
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
    /// A node where its element may not be: an option outside a select or radio group,
    /// anything but an option in one, a form inside a form, a button, control or link inside
    /// a button, checkbox or switch, an inline run outside a paragraph or heading, anything
    /// but a run in one, something the user acts on inside a link, a row or a `list_rest`
    /// outside a list, or anything but rows and one `list_rest` after them in one, an item, a
    /// table's row or a cell outside what holds it, anything else in that, a header that is not
    /// its table's first row, anything in a rule, or anything the user acts on in an article.
    Misplaced(NodeId),
    /// A node without a property its element must have: a link without its `href`, a heading
    /// without its level, an image without its `src`, width or height, a list without its
    /// total or its rows' height, a row without its index.
    MissingProperty {
        /// The node.
        node: NodeId,
        /// The property.
        prop: Prop,
    },
    /// A control named like an earlier control of the same form.
    DuplicateName {
        /// The later control.
        node: NodeId,
        /// Its form.
        form: NodeId,
    },

    // ---- controls (a reader's, docs/VIEW.md section 14)
    /// A write to a control based on an edit count lower than one the producer already
    /// wrote for it: a count that goes backwards.
    EditsBackwards {
        /// The control.
        node: NodeId,
        /// The count written.
        edits: u32,
        /// The count the producer wrote before.
        before: u32,
    },
    /// A write to a control based on more edits than the user made: a count the producer
    /// cannot have seen.
    EditsAhead {
        /// The control.
        node: NodeId,
        /// The count written.
        edits: u32,
        /// The user's count.
        user: u32,
    },

    // ---- long lists (docs/VIEW.md section 16)
    /// A row whose index is not below its list's total.
    RowOutside {
        /// The row.
        node: NodeId,
        /// Its index.
        index: u32,
        /// How many rows its list says it has.
        total: u32,
    },
    /// A row whose index is not above the row's before it: two rows with one index, or rows
    /// out of order.
    RowOrder {
        /// The later row.
        node: NodeId,
        /// Its index.
        index: u32,
    },
    /// A list that holds more rows than [`crate::Limits::max_list_rows`].
    TooManyRows {
        /// The list.
        node: NodeId,
        /// The limit.
        limit: usize,
    },
    /// A list whose rows, at the height it says they have, are higher than
    /// [`crate::Limits::max_list_height`].
    ListTooHigh {
        /// The list.
        node: NodeId,
        /// Its height, in pixels.
        height: u64,
        /// The limit.
        limit: u32,
    },
    /// A list inside more lists than [`crate::Limits::max_list_depth`] allows.
    ListTooDeep {
        /// The inner list.
        node: NodeId,
        /// The limit.
        limit: usize,
    },
    /// A list that does not hold all its rows and has no `list_rest` to say so.
    MissingRest(NodeId),

    // ---- text to read (docs/VIEW.md section 19)
    /// A quote, item list, table or figure inside more of them than
    /// [`crate::Limits::max_block_depth`] allows.
    BlocksTooDeep {
        /// The inner one.
        node: NodeId,
        /// The limit.
        limit: usize,
    },
    /// A table that holds more rows than [`crate::Limits::max_table_rows`].
    TooManyTableRows {
        /// The table.
        node: NodeId,
        /// The limit.
        limit: usize,
    },
    /// A table's row that holds more cells than [`crate::Limits::max_table_columns`].
    TooManyColumns {
        /// The row.
        node: NodeId,
        /// The limit.
        limit: usize,
    },

    // ---- templates (docs/VIEW.md section 20)
    /// Nodes that are no template.
    BadTemplate {
        /// What is wrong with them.
        why: TemplateError,
    },
    /// A template that names a hole past the number of them it says it has.
    HoleOutOfRange {
        /// The hole.
        hole: u32,
        /// How many holes it says it has.
        holes: u32,
    },
    /// A template declared with an id a template of the tree has.
    TemplateExists(TemplateId),
    /// A use of a template the tree does not have.
    NoSuchTemplate(TemplateId),
    /// A use with more or fewer values than its template has holes.
    HoleCount {
        /// How many values it has.
        values: usize,
        /// How many holes the template has.
        holes: usize,
    },
    /// A value of another type than its hole takes.
    HoleMistyped {
        /// The hole.
        hole: u32,
        /// The type it takes.
        ty: HoleType,
        /// The type of the value.
        given: HoleType,
    },
    /// A value in a use of a template that is not of the type it says, or says none there is.
    BadHoleValue {
        /// The type it says.
        ty: Option<HoleType>,
    },
    /// The tree would have more templates than [`crate::Limits::max_templates`].
    TooManyTemplates {
        /// The limit.
        limit: usize,
    },
    /// A template whose record has more bytes than [`crate::Limits::max_template_bytes`].
    TemplateTooLarge {
        /// Its payload's size.
        bytes: usize,
        /// The limit.
        limit: usize,
    },
    /// A template of more nodes than [`crate::Limits::max_template_nodes`].
    TooManyTemplateNodes {
        /// The limit.
        limit: usize,
    },
    /// A template with more holes than [`crate::Limits::max_template_holes`], or a use with more
    /// values.
    TooManyHoles {
        /// The limit.
        limit: usize,
    },
    /// A value in a use of a template that is longer than [`crate::Limits::max_hole_bytes`].
    HoleTooLong {
        /// Its size.
        bytes: usize,
        /// The limit.
        limit: usize,
    },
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
            Self::BadUrl { .. } => "bad_url",
            Self::OutOfRange { .. } => "out_of_range",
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
            Self::InputTooLong { .. } => "input_too_long",
            Self::TooManyOptions { .. } => "too_many_options",
            Self::BadState => "bad_state",
            Self::SubmitTooLarge { .. } => "submit_too_large",
            Self::TooManyControls { .. } => "too_many_controls",
            Self::UrlTooLong { .. } => "url_too_long",
            Self::TooManyRuns { .. } => "too_many_runs",
            Self::TooManyImages { .. } => "too_many_images",
            Self::TooManyStateStyles { .. } => "too_many_state_styles",
            Self::TooManyDisclosures { .. } => "too_many_disclosures",
            Self::BadToggle { .. } => "bad_toggle",
            Self::BadOverlay { .. } => "bad_overlay",
            Self::TooManyOpen { .. } => "too_many_open",
            Self::BadShortcut { .. } => "bad_shortcut",
            Self::TooManyShortcuts { .. } => "too_many_shortcuts",
            Self::Misplaced(_) => "misplaced",
            Self::MissingProperty { .. } => "missing_property",
            Self::DuplicateName { .. } => "duplicate_name",
            Self::EditsBackwards { .. } => "edits_backwards",
            Self::EditsAhead { .. } => "edits_ahead",
            Self::RowOutside { .. } => "row_outside",
            Self::RowOrder { .. } => "row_order",
            Self::TooManyRows { .. } => "too_many_rows",
            Self::ListTooHigh { .. } => "list_too_high",
            Self::ListTooDeep { .. } => "list_too_deep",
            Self::MissingRest(_) => "missing_rest",
            Self::BlocksTooDeep { .. } => "blocks_too_deep",
            Self::TooManyTableRows { .. } => "too_many_table_rows",
            Self::TooManyColumns { .. } => "too_many_columns",
            Self::BadTemplate { .. } => "bad_template",
            Self::HoleOutOfRange { .. } => "hole_out_of_range",
            Self::TemplateExists(_) => "template_exists",
            Self::NoSuchTemplate(_) => "no_such_template",
            Self::HoleCount { .. } => "hole_count",
            Self::HoleMistyped { .. } => "hole_mistyped",
            Self::BadHoleValue { .. } => "bad_hole_value",
            Self::TooManyTemplates { .. } => "too_many_templates",
            Self::TemplateTooLarge { .. } => "template_too_large",
            Self::TooManyTemplateNodes { .. } => "too_many_template_nodes",
            Self::TooManyHoles { .. } => "too_many_holes",
            Self::HoleTooLong { .. } => "hole_too_long",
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
            Self::BadUrl { prop, why } => {
                write!(
                    f,
                    "property `{}` is not a URL it may be: {why}",
                    prop.name()
                )
            }
            Self::OutOfRange {
                prop,
                value,
                min,
                max,
            } => write!(
                f,
                "property `{}` is {value}, not {min} to {max}",
                prop.name()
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
            Self::InputTooLong { bytes, limit } => {
                write!(
                    f,
                    "a text input's value of {bytes} bytes is longer than {limit}"
                )
            }
            Self::TooManyOptions { node, limit } => {
                write!(f, "node {node} would hold more than {limit} options")
            }
            Self::BadState => f.write_str("a control state that is none of the states"),
            Self::SubmitTooLarge { bytes, limit } => {
                write!(f, "a submit of {bytes} bytes is larger than {limit}")
            }
            Self::TooManyControls { form, limit } => {
                write!(f, "form {form} would hold more than {limit} named controls")
            }
            Self::UrlTooLong { bytes, limit } => {
                write!(f, "a URL of {bytes} bytes is longer than {limit}")
            }
            Self::TooManyRuns { node, limit } => {
                write!(f, "node {node} would hold more than {limit} runs of text")
            }
            Self::TooManyImages { images, limit } => {
                write!(f, "the tree would have {images} images, more than {limit}")
            }
            Self::TooManyStateStyles { styles, limit } => {
                write!(
                    f,
                    "the tree would have {styles} styles of states, more than {limit}"
                )
            }
            Self::TooManyDisclosures { disclosures, limit } => {
                write!(
                    f,
                    "the tree would have {disclosures} disclosures, more than {limit}"
                )
            }
            Self::BadToggle { node, why } => {
                write!(f, "node {node} toggles no node it can: {why}")
            }
            Self::BadOverlay { node, why } => {
                write!(
                    f,
                    "node {node} is no dialog, popover or menu it can be: {why}"
                )
            }
            Self::TooManyOpen { open, limit } => {
                write!(
                    f,
                    "the tree would have {open} dialogs, popovers and menus open, more than {limit}"
                )
            }
            Self::BadShortcut { why } => {
                write!(f, "a page may not bind this `shortcut`: {why}")
            }
            Self::TooManyShortcuts { shortcuts, limit } => {
                write!(f, "the tree would bind {shortcuts} keys, more than {limit}")
            }
            Self::Misplaced(id) => write!(f, "node {id} is where its element may not be"),
            Self::MissingProperty { node, prop } => {
                write!(
                    f,
                    "node {node} has no `{}`, which it must have",
                    prop.name()
                )
            }
            Self::DuplicateName { node, form } => {
                write!(
                    f,
                    "node {node} is named like another control of form {form}"
                )
            }
            Self::EditsBackwards {
                node,
                edits,
                before,
            } => write!(
                f,
                "a write to node {node} is based on {edits} edits, fewer than the {before} written before"
            ),
            Self::EditsAhead { node, edits, user } => write!(
                f,
                "a write to node {node} is based on {edits} edits, more than the user's {user}"
            ),
            Self::RowOutside { node, index, total } => write!(
                f,
                "row {node} is row {index} of a list that has {total} rows, counted from 0"
            ),
            Self::RowOrder { node, index } => write!(
                f,
                "row {node} is row {index} of its list, not after the row before it"
            ),
            Self::TooManyRows { node, limit } => {
                write!(f, "list {node} would hold more than {limit} rows at once")
            }
            Self::ListTooHigh {
                node,
                height,
                limit,
            } => write!(
                f,
                "list {node} would be {height} pixels high, more than {limit}"
            ),
            Self::ListTooDeep { node, limit } => {
                write!(
                    f,
                    "list {node} is inside more than {limit} lists, itself counted"
                )
            }
            Self::MissingRest(node) => write!(
                f,
                "list {node} does not hold all its rows and does not say so"
            ),
            Self::BlocksTooDeep { node, limit } => write!(
                f,
                "node {node} is inside more than {limit} quotes, item lists, tables and figures, itself counted"
            ),
            Self::TooManyTableRows { node, limit } => {
                write!(f, "table {node} would hold more than {limit} rows")
            }
            Self::TooManyColumns { node, limit } => {
                write!(f, "table row {node} would hold more than {limit} cells")
            }
            Self::BadTemplate { why } => write!(f, "a template that is none: {why}"),
            Self::HoleOutOfRange { hole, holes } => {
                write!(f, "a template of {holes} holes, from 1, has no hole {hole}")
            }
            Self::TemplateExists(id) => write!(f, "template {id} already exists"),
            Self::NoSuchTemplate(id) => write!(f, "template {id} does not exist"),
            Self::HoleCount { values, holes } => {
                write!(f, "{values} values for a template of {holes} holes")
            }
            Self::HoleMistyped { hole, ty, given } => write!(
                f,
                "hole {hole} takes a {}, not a {}",
                ty.name(),
                given.name()
            ),
            Self::BadHoleValue { ty: Some(ty) } => {
                write!(f, "a value for a hole is not the {} it says", ty.name())
            }
            Self::BadHoleValue { ty: None } => f.write_str("a value for a hole is of no type"),
            Self::TooManyTemplates { limit } => {
                write!(f, "the tree would have more than {limit} templates")
            }
            Self::TemplateTooLarge { bytes, limit } => {
                write!(f, "a template of {bytes} bytes is larger than {limit}")
            }
            Self::TooManyTemplateNodes { limit } => {
                write!(f, "a template has more than {limit} nodes")
            }
            Self::TooManyHoles { limit } => {
                write!(
                    f,
                    "a template, or a use of one, has more than {limit} holes"
                )
            }
            Self::HoleTooLong { bytes, limit } => {
                write!(
                    f,
                    "a value of {bytes} bytes for a hole is longer than {limit}"
                )
            }
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "at byte {}: {}", self.offset, self.kind)
    }
}

impl std::error::Error for Error {}
