//! A document view for rweb: lays out, virtualizes, selects and searches long documents.
//!
//! The core (everything but the `gpui` module) has no window and no clock: [`flow::Flow`] holds
//! the state and [`flow::Painter`] receives what to paint. [`text::TextFlow`] lays out one
//! paragraph or heading outside a document, with the same shaping, line breaking and painting:
//! what an interactive page's text is drawn with. See `docs/FLOW.md` in the
//! repository for the design.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod fenwick;
pub mod find;
pub mod flat;
pub mod flow;
pub mod layout;
pub mod links;
pub mod paragraph;
pub mod selection;
pub mod shaper;
pub mod text;
pub mod theme;
pub mod units;

pub use flow::Flow;
pub use theme::Theme;

#[cfg(feature = "testing")]
pub mod testing;

#[cfg(feature = "gpui")]
pub mod gpui;
