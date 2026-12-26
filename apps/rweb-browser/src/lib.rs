//! The rweb desktop browser.
//!
//! A window with tabs, a URL bar, back, forward, reload and stop, permission prompts, find through
//! the pages on screen, web searches and conversations with AI services, and devtools, around the
//! client runtime (`rweb_runtime`). Every tab with a page loads it in a runtime tab
//! ([`rweb_runtime::TabHandle`]) and the browser draws what the page is:
//! an interactive page's view tree, which its guest module builds, through its own translation
//! ([`page`]), documents in `rweb_flow`'s
//! document view, scenes in `rweb_3d`'s scene view. See `docs/BROWSER.md`.
//!
//! A page whose frame stream announces a guest module runs that module (`rweb_runtime::guest`)
//! on the process's one engine, unless guest pages are switched off; see [`guest`].
//!
//! The model (addresses, the URL bar, history, tabs, desks and the stage, prompts, devtools, find,
//! searches and conversations with AI services, the network thread) has no windowing dependency and
//! is always compiled; the window is behind the `gpui` feature (module `gpui`).

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod about;
pub mod address;
pub mod ahead;
pub mod ai;
pub mod around;
pub mod bsp;
pub mod cli;
pub mod closed;
pub mod commands;
mod data_file;
pub mod desks;
pub mod devtools;
pub mod drag;
pub mod embedder;
pub mod find;
pub mod flight;
pub mod footer;
pub mod guest;
pub mod header;
pub mod history;
pub mod kept;
pub mod layers;
pub mod net;
pub mod offer;
pub mod page;
pub mod press;
pub mod providers;
pub mod quitting;
pub mod scroll;
pub mod session;
pub mod session_file;
pub mod site_icon;
pub mod strip;
pub mod synthesis;
pub mod tab;
pub mod tabs;
pub mod text_size;
pub mod tip;
pub mod tips;
pub mod title;
pub mod trouble;
pub mod urlbar;
pub mod web;
pub mod window_file;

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

// The engine keeps at least as many modules as the runtime calls ready. Each drops the one asked
// for longest ago by its own count, so a module that is ready has compiled, and is compiled again
// when the engine has let its code go.
const _: () =
    assert!(rweb_runtime::module_state::MAX_SETTLED_MODULES <= rweb_guest::DEFAULT_CACHE_CAPACITY);

/// The browser's runtime: over `fetcher` and `embedder` with `limits`, timing transfers from
/// now, and keeping the guest modules it fetched under `cache_dir` when given (else in memory).
/// Document and scene pages come as their data (the browser draws documents in `rweb_flow`'s
/// view and scenes in `rweb_3d`'s); an interactive page runs as a guest, on the engine the
/// caller gives it with [`Runtime::with_guest_engine`].
pub fn runtime(
    fetcher: Rc<dyn Fetcher>,
    embedder: Rc<dyn Embedder>,
    limits: RuntimeLimits,
    cache_dir: Option<std::path::PathBuf>,
) -> Runtime {
    let start = Instant::now();
    let rt = Runtime::new(fetcher, embedder, limits).with_clock(Rc::new(move || start.elapsed()));
    match cache_dir {
        Some(dir) => rt.with_cache_dir(dir),
        None => rt,
    }
}
