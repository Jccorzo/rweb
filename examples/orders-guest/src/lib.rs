//! The orders example's interactive page (`/orders/{id}/actions`) as a guest page
//! (`docs/GUEST.md`): the example's client build, compiled for `wasm32-unknown-unknown`.
//!
//! ```text
//! cargo run -p rweb-guest-build -- rweb-example-orders-guest
//! ```
//!
//! The declaration lives in a crate of its own because the example's source is also what the
//! server projects for the code bundles its streams carry, and the projector refuses item
//! macros. Natively (in a workspace build, where the example has its `ssr` feature) this crate
//! is empty.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

#[cfg(target_arch = "wasm32")]
rweb::guest_pages!(rweb_example_orders::orders::order_actions);
