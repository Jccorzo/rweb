//! The rweb desktop browser.
//!
//! A window with tabs, a URL bar, back, forward, reload and stop, permission prompts, find in
//! page and devtools, around the client runtime (`rweb_runtime`). Every tab runs its page in
//! a headless runtime tab ([`rweb_runtime::tree`]) and the browser draws what the page built:
//! element trees through its own translation ([`page`]), documents in `rweb_flow`'s
//! document view, scenes in `rweb_3d`'s scene view. See `docs/BROWSER.md`.
//!
//! A page whose frame stream announces a guest module runs that module (`rweb_runtime::guest`)
//! on the process's one engine, unless guest pages are switched off; see [`guest`].
//!
//! The model (addresses, the URL bar, history, tabs, prompts, devtools, find, the network
//! thread) has no windowing dependency and is always compiled; the window is behind the
//! `gpui` feature (module `gpui`).

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod address;
pub mod cli;
pub mod devtools;
pub mod embedder;
pub mod find;
pub mod guest;
pub mod history;
pub mod net;
pub mod page;
pub mod tab;
pub mod tabs;
pub mod urlbar;
pub mod web;

#[cfg(feature = "gpui")]
pub mod gpui;

use std::rc::Rc;
use std::time::Instant;

use rweb_runtime::{Embedder, Fetcher, Runtime, RuntimeLimits};

/// The process's guest engine (Wasmtime, crate `rweb-guest`): made once and shared by every
/// tab through the runtime ([`Runtime::with_guest_engine`]), so a module compiled for one tab
/// is not compiled again for another.
pub fn guest_engine() -> Result<Rc<dyn rweb_runtime::guest::GuestEngine>, String> {
    Ok(Rc::new(rweb_guest::WasmtimeEngine::new()?))
}

/// The browser's runtime: over `fetcher` and `embedder` with `limits`, timing transfers from
/// now, asking for document and scene pages as their data (the browser draws documents in
/// `rweb_flow`'s view and scenes in `rweb_3d`'s, with no page code run for them), never
/// interpreting a page's code (an interactive page runs only as a guest, on the engine the
/// caller gives it with [`Runtime::with_guest_engine`]), and keeping the guest modules it
/// fetched under `cache_dir` when given (else in memory).
pub fn runtime(
    fetcher: Rc<dyn Fetcher>,
    embedder: Rc<dyn Embedder>,
    limits: RuntimeLimits,
    cache_dir: Option<std::path::PathBuf>,
) -> Runtime {
    let start = Instant::now();
    let rt = Runtime::new(fetcher, embedder, limits)
        .with_clock(Rc::new(move || start.elapsed()))
        .with_page_data(rweb_protocol::http::DataKinds::ALL)
        .without_interpreter();
    match cache_dir {
        Some(dir) => rt.with_cache_dir(dir),
        None => rt,
    }
}
