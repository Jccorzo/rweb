//! A page's frames as the view format (`docs/VIEW.md`): the reader that keeps the retained
//! [`rweb_view::Tree`] a guest's batches build and decides what is shown when a batch cannot
//! be. It lives in crate `rweb-host`, which guest pages and the wasm shell share, and is
//! re-exported here.

pub use rweb_host::view::{Shown, ViewBatch, ViewReader};
