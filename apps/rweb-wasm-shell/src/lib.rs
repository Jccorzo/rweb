//! The rweb wasm shell: the WebAssembly program that makes an rweb page interactive in an
//! ordinary browser.
//!
//! A page's HTML is complete without it. When the server is configured with the shell's files,
//! each page loads `boot.js`, which instantiates this module. The shell then
//!
//! 1. reads the page's boot data ([`boot`]): route, entry point, capabilities and props;
//! 2. fetches only the page's code (`X-Rweb-Mode: code`) and starts the page from those props
//!    on the client runtime's headless backend ([`shell`]);
//! 3. for an interactive (element) page, builds the content of `<main>` from the page's view
//!    batches and changes it in place on each render ([`dom`]), and runs clicks and tasks;
//!    document and 3D pages stay the server's HTML.
//!
//! Everything but the entry point is plain Rust tested natively; the entry point (`web`, on
//! wasm32 only) is the browser glue. `docs/WEB.md` in the repository describes the build, the
//! loader and what does not work on the web yet.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod boot;
pub mod dom;
pub mod mount;
pub mod shell;
#[cfg(target_arch = "wasm32")]
pub mod web;

pub use boot::{BootData, BootError};
pub use dom::DomNode;
pub use mount::Mount;
pub use shell::{Kept, Next, Shell, ShellState};
