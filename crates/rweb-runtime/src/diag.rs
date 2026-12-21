//! One diagnostic type for everything the runtime reports about a page: where, and what.
//!
//! The type lives in crate `rweb-host` (guest pages and the wasm shell report in it too) and is
//! re-exported here.

pub use rweb_host::diag::Diagnostic;
