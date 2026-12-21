//! The rweb server.
//!
//! An rweb app is Rust source: its pages run on the client's bytecode VM, its server functions
//! and loaders on the server. This crate is the server half:
//!
//! - the build step ([`build`]): reads the app's sources, projects the client's view of them
//!   ([`projector`]), computes every server function's schema hash once for both sides, checks
//!   `manifest!`, slices the client source per route ([`slicer`]), and binds the result to the
//!   running binary's registrations as an immutable [`AppBundle`];
//! - the HTTP server ([`http`], feature `http`): one URL per page in three representations
//!   (HTML, Markdown and frame streams, all from one loader result), the symbol endpoint, and
//!   server functions with schema checks;
//! - the wasm shell's files ([`shell`]), served immutable and loaded by every page's HTML when
//!   the server has them;
//! - the app's guest module ([`guest`]): its pages compiled to WebAssembly, checked once at
//!   startup from its self-description, served immutable and announced in the pages' frame
//!   streams. The server reads the module's bytes only; it never compiles or runs them;
//! - interactive pages' first frames ([`first_frame`], feature `http`): rendered natively once
//!   the loader has finished, and sent in the page's frame stream as data.
//!
//! `docs/SERVER.md` in the repository describes the rules; `docs/PROTOCOL.md` the wire format.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod build;
mod cfg;
pub mod diag;
#[cfg(feature = "http")]
pub mod first_frame;
mod graph;
pub mod guest;
#[cfg(feature = "http")]
pub mod http;
pub mod projector;
pub mod render;
pub mod shell;
pub mod slicer;
mod source;

pub use build::{AppBundle, ClientBuild};
pub use diag::{BuildError, Diagnostic, Location, Stage};
pub use projector::BuildConfig;
pub use source::{SourceFile, SourceSet};

/// The sources [`build::prepare`] embedded, as a [`SourceSet`]. Use it in the app crate whose
/// build script called `prepare`.
#[macro_export]
macro_rules! sources {
    () => {
        include!(concat!(env!("OUT_DIR"), "/rweb_sources.rs"))
    };
}
