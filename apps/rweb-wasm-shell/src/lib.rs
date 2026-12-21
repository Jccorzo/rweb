//! The rweb wasm shell: the small host that makes an rweb page interactive in an ordinary
//! browser by running the page's guest module (`docs/GUEST.md`) with the browser's own
//! WebAssembly.
//!
//! A page's HTML is complete without it. The server loads the shell only on a page a guest runs
//! (an interactive page whose module it serves); the page's head preloads the shell and the
//! module, and `boot.js` starts the shell. The shell then
//!
//! 1. reads the page's boot data ([`boot`]): the route, the capabilities, the first frame's
//!    exact bytes and the guest (its module, size, contract and levels, and input);
//! 2. takes over the first frame the server wrote into `<main>` ([`dom::adoption`]): each node
//!    id is bound to the DOM node already there, and nothing is rebuilt; clicks made meanwhile
//!    wait;
//! 3. compiles the module from its address with the browser's streaming compile, and runs it in
//!    a dedicated worker, one call at a time, each bounded in time (the worker is ended when a
//!    call runs too long) and checked for memory after it (`web`, on wasm32);
//! 4. drives the guest with the host core every rweb host shares (`rweb_host::guest`): the same
//!    lifecycle, limits and output checks as the client runtime; takes the page over by the
//!    rweb browser's rules ([`shell`]); replays its view batches on the DOM ([`dom`]); and
//!    carries out its requests on the web ([`commands`]).
//!
//! It links no interpreter. Everything but the browser glue (`web`, on wasm32 only, and the
//! two scripts in `js/`) is plain Rust tested natively, with the real example guest on the
//! native engine. `docs/WEB.md` in the repository describes the build, the files and the
//! limits.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod boot;
pub mod commands;
pub mod dom;
pub mod mount;
pub mod platform;
pub mod shell;
#[cfg(target_arch = "wasm32")]
pub mod web;

pub use boot::{BootData, BootError, BootGuest};
pub use dom::DomNode;
pub use mount::Mount;
pub use platform::{Method, Platform, WebRequest, WebResponse};
pub use shell::{Kept, Shell, ShellEvent, ShellState, Stopped, Takeover, Waiting};
