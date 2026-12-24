//! The rweb server.
//!
//! An rweb app is one Rust crate: its server build runs loaders and server functions, and its
//! guest module (the same crate compiled to WebAssembly) runs its interactive pages in the
//! browser. This crate is the server half:
//!
//! - the app ([`build`]): the running binary's pages and server functions, checked once and
//!   held as an immutable [`AppBundle`], and the schema hash of each server function;
//! - the HTTP server ([`http`], feature `http`): one URL per page in three representations
//!   (HTML, Markdown and frame streams, all from one loader result), and server functions with
//!   schema checks;
//! - the wasm shell's files ([`shell`]), served immutable and loaded by every page's HTML when
//!   the server has them;
//! - the app's guest modules ([`guest`]; one for most apps): its pages compiled to WebAssembly,
//!   checked once at startup from each module's self-description, served immutable and announced
//!   in the pages' frame streams. The server reads a module's bytes only; it never compiles or
//!   runs them;
//! - interactive pages' first frames ([`first_frame`], feature `http`): rendered natively once
//!   the loader has finished, and sent in the page's frame stream as data.
//!
//! `docs/SERVER.md` in the repository describes the rules; `docs/PROTOCOL.md` the wire format.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod build;
#[cfg(feature = "http")]
pub mod content;
#[cfg(feature = "http")]
pub mod first_frame;
pub mod guest;
#[cfg(feature = "http")]
mod html_body;
#[cfg(feature = "http")]
pub mod http;
#[cfg(feature = "http")]
pub mod pages;
pub mod render;
pub mod shell;

pub use build::{AppBundle, BuildError, Diagnostic, Location};
