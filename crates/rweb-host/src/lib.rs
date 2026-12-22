//! The core of an rweb guest page's host (`docs/GUEST.md`): everything about running a page
//! whose logic is a WebAssembly module except the engine that runs it and the platform that
//! carries out its requests.
//!
//! - [`guest`]: a module's identity ([`guest::ModuleHash`], [`guest::VerifiedModule`]), the
//!   interface check, the engine traits ([`guest::GuestEngine`], [`guest::GuestModule`],
//!   [`guest::GuestInstance`]), the limits ([`guest::GuestLimits`]), the one lifecycle
//!   ([`guest::GuestState`] and its one mover) and the driver ([`guest::GuestDriver`]) that
//!   calls a guest, checks what it hands back and keeps its view;
//! - [`module`]: a module's interface read from its bytes, for a host whose engine cannot
//!   say it (the web platform's);
//! - [`server_page`]: a page driven by its server, whose instance is remote: how its events go
//!   up and its answers come down, over whatever carries the bytes
//!   ([`server_page::ServerLink`]);
//! - [`stream`]: a page stream's compressed frames, decompressed within their bounds;
//! - [`view`]: the drawing side of a page's view batches ([`view::ViewReader`]);
//! - [`diag`]: the one diagnostic type a page's failures are reported in.
//!
//! The client runtime (crate `rweb-runtime`) builds its guest pages on this and carries out
//! their requests with its fetcher, grants and store; the wasm shell does the same on the web
//! platform. The crate reads no clock, starts no thread and links no engine or network stack,
//! and builds for `wasm32-unknown-unknown`.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::future::Future;
use std::pin::Pin;

pub mod diag;
pub mod guest;
pub mod module;
mod queue;
pub mod server_page;
pub mod stream;
pub mod view;

pub use diag::Diagnostic;

/// A future that need not be `Send`: the host is single-threaded (one page, one event loop).
pub type LocalFuture<T> = Pin<Box<dyn Future<Output = T>>>;

/// A page instance's id, unique in its tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PageId(pub u64);
