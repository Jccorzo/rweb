//! The rweb wasm shell: the small host that makes an rweb page interactive in an ordinary
//! browser: by running the page's guest module (`docs/GUEST.md`) with the browser's own
//! WebAssembly, or by exchanging events and view batches with the server that runs the page.
//!
//! A page's HTML is complete without it. The server loads the shell only on an interactive page
//! something runs (a guest whose module it serves, or the server itself); the page's head
//! preloads the shell and the module, if there is one, and `boot.js` starts the shell. The shell
//! then
//!
//! 1. reads the page's boot data ([`boot`]): the route, the capabilities, the first frame's
//!    exact bytes and what runs the page (for a guest its module, size, contract and levels, and
//!    input);
//! 2. takes over the first frame the server wrote into `<main>` ([`dom::adoption`]): each node
//!    id is bound to the DOM node already there, and nothing is rebuilt; clicks made meanwhile
//!    wait;
//! 3. compiles the module from its address with the browser's streaming compile, and runs it in
//!    a dedicated worker, one call at a time, each bounded in time (the worker is ended when a
//!    call runs too long) and checked for memory after it (`web`, on wasm32);
//!    A page that runs on its server has neither: the shell asks for the page's frame stream,
//!    which makes its instance there, and the instance is the guest, its calls carried by
//!    requests, by the rules every client shares (`rweb_host::server_page`);
//! 4. drives the guest with the host core every rweb host shares (`rweb_host::guest`): the same
//!    lifecycle, limits and output checks as the client runtime; takes the page over by the
//!    rweb browser's rules ([`shell`]); replays its view batches on the DOM ([`dom`]); keeps
//!    room for the rows of a long list it does not hold ([`lists`]); shows its open dialogs,
//!    popovers and menus over it ([`overlays`]); carries out its requests on the web
//!    ([`commands`]); and gives the browser its thread back between two turns of a long answer of
//!    the page's server (`turns`).
//!
//! Everything but the browser glue (`web`, on wasm32 only, and the
//! two scripts in `js/`) is plain Rust tested natively, with the real example guest on the
//! native engine. `docs/WEB.md` in the repository describes the build, the files and the
//! limits.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod again;
pub mod boot;
pub mod commands;
pub mod dom;
pub mod lists;
pub mod mount;
pub mod overlays;
pub mod platform;
pub mod shell;
mod turns;
#[cfg(target_arch = "wasm32")]
pub mod web;

pub use again::{Again, Entered, Handover, HandoverError};
pub use boot::{BootData, BootError, BootGuest, BootRuns};
pub use dom::DomNode;
pub use lists::Layout;
pub use mount::Mount;
pub use overlays::Stage;
pub use platform::{Method, Platform, WebRequest, WebResponse};
pub use shell::{Kept, Running, Shell, ShellEvent, ShellState, Stopped, Takeover, Waiting};
