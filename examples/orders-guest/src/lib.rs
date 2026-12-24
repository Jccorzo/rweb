//! The orders example's pages for working on an order (`/orders/{id}/actions`,
//! `/orders/{id}/about` and `/orders/{id}/items`) as guest pages (`docs/GUEST.md`): the
//! example's client build, compiled for `wasm32-unknown-unknown`.
//!
//! ```text
//! cargo run -p rweb-guest-build -- rweb-example-orders-guest
//! ```
//!
//! The example's other interactive pages, those about getting orders delivered, are a module of
//! their own (`rweb-example-orders-fulfillment-guest`): an app of six such pages has no need of
//! two, but the example shows how it is done, and `/orders/{id}/about` links from one to the
//! other (`docs/SERVER.md`, section 5, "Several guest modules").
//!
//! The declaration lives in a crate of its own: the example's library is the same in every
//! build, and this crate, which depends on it without its `ssr` feature (the server build), is
//! what the guest build compiles. Natively (in a workspace build, where the example has its
//! `ssr` feature) this crate is empty.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

#[cfg(target_arch = "wasm32")]
rweb::guest_pages!(
    rweb_example_orders::orders::order_actions,
    rweb_example_orders::orders::order_about,
    rweb_example_orders::orders::order_items
);
