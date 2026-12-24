//! The rweb view format: a UI tree as bytes, defined once.
//!
//! A producer describes its whole UI each render; a reader keeps the tree. Between them go
//! batches of operations: a snapshot builds the tree from empty, a patch changes it by node
//! id. Events go the other way. Every reader treats its input as hostile: lengths are checked
//! before anything is allocated, limits are always on, a batch is applied whole or not at
//! all, and nothing recurses on the input's depth.
//!
//! - [`vocab`]: the vocabulary (elements, properties, enumerated values, record tags),
//!   generated from the crate's `vocabulary.json`;
//! - [`Op`], [`encode`], [`decode`]: batches as bytes, and their line-based text form
//!   ([`parse_ops`]);
//! - [`Tree`]: the retained tree, [`Tree::apply_snapshot`] and [`Tree::apply_patch`], the
//!   canonical snapshot ([`Tree::snapshot`]) and text dump ([`Tree::dump`]);
//! - [`Producer`]: turns a described tree ([`Desc`]) into a snapshot, then patches;
//! - [`Event`], [`encode_events`], [`decode_events`]: events;
//! - [`waiting`]: which of the events that wait take the place of an older one;
//! - [`style::box_props`]: today's box kinds and style methods as properties;
//! - [`html`]: what a node is in HTML, shared by the wasm shell's DOM and a server's HTML;
//! - [`list`]: the rows of a long list, where each is and which to ask the page for;
//! - [`behaviour`]: what a page declares and the browser carries out by itself;
//! - [`template`]: subtrees declared once and used many times, with what differs filled in;
//! - [`text`]: the text of a paragraph as a reader shows it;
//! - [`overlay`]: the dialogs, popovers and menus a page shows over itself;
//! - [`url`]: which URLs a page or document may lead to or load;
//! - [`guest`]: the records a guest page (a WebAssembly module, `docs/GUEST.md`) and its host
//!   exchange: its input (start, events, responses, resync) and its output (one batch and
//!   requests, the vocabulary's commands);
//! - [`Limits`] and [`Error`].
//!
//! Nothing in rweb produces or consumes the format yet. The byte-level description, enough to
//! write an encoder in another language, is `docs/VIEW.md` in the repository, with the
//! conformance vectors in the crate's `vectors/` folder.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod behaviour;
pub mod control;
mod error;
mod event;
pub mod guest;
pub mod html;
mod limits;
pub mod list;
mod op;
mod order;
pub mod overlay;
mod produce;
mod rows;
pub mod style;
pub mod template;
pub mod text;
mod tree;
pub mod url;
mod value;
#[rustfmt::skip]
pub mod vocab;
pub mod waiting;
mod wire;

pub use control::{
    Action, ControlError, ControlKind, ControlValue, Controls, Field, Focus, Left, Phase,
    Restarted, Write,
};
pub use error::{Error, ErrorKind};
pub use event::{Event, decode_events, encode_events};
pub use limits::Limits;
pub use list::RowRange;
pub use op::{NodeId, Op, PropEntry, TextError, batches, decode, encode, encode_sized, parse_ops};
pub use produce::{BatchKind, Desc, DescContent, ProduceError, Produced, Producer};
pub use template::{Attach, HoleValue, Template, TemplateId, TemplateUse};
pub use tree::{Applied, Node, NodeContent, NodeKind, Tree, Walk};
pub use value::{Color, Content, Length, Props, WrongType};
pub use vocab::{Element, Prop, Value, ValueType};
