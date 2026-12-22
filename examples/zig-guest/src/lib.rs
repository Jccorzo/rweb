//! An example rweb app whose interactive page is a guest written in Zig: `page/counter.zig`,
//! built with the Zig SDK in `sdk/zig` against the guest contract alone (`docs/GUEST.md`).
//!
//! The Rust side only declares the page, so the server knows its route and the capability it
//! is granted, and offers the module for it. The page has no Rust body: the server renders no
//! first frame for it, and a client shows it once the module's first snapshot comes.

#![forbid(unsafe_code)]

use rweb::prelude::*;

/// The page's route.
pub const ROUTE: &str = "/counter";

/// The module `zig build update` writes (in this crate's folder), served by default.
pub const MODULE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/counter.wasm");

/// The command that builds [`MODULE`] again from its source.
pub const BUILD_COMMAND: &str = "cd examples/zig-guest && zig build update";

/// A counter and a list, run as the Zig guest; it keeps the count in the origin's store.
#[page("/counter")]
pub fn counter(_store: OriginKvStore) {}

/// Every page the server serves, registered without a build identity.
///
/// `#[page]` gives a page the identity of this crate's Rust source, and a server refuses a
/// module that does not carry it (`docs/SERVER.md`, section 2). The module here is built from
/// `page/counter.zig`, which that identity does not cover, so it says no build it belongs to
/// and the page asks for none. What ties the module to its source is `zig build check`.
#[cfg(feature = "ssr")]
pub fn manifest() -> rweb::meta::AppManifest {
    use rweb::meta::{AppManifest, PageMeta};
    let declared = rweb::manifest! {
        pages: [counter],
        server_fns: [],
    };
    declared
        .pages()
        .iter()
        .fold(AppManifest::new(), |manifest, page| {
            manifest.page(PageMeta {
                build: None,
                ..*page
            })
        })
}

/// The app, checked.
#[cfg(feature = "ssr")]
pub fn bundle() -> Result<rweb_server::AppBundle, rweb_server::BuildError> {
    rweb_server::AppBundle::new(manifest())
}
