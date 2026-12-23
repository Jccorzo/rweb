//! The orders example's interactive pages (`/orders/{id}/actions`, `/orders/{id}/delivery`,
//! `/orders/{id}/about`, `/orders/{id}/items`, `/orders/{id}/shipping` and `/archive`) as guest pages (`docs/GUEST.md`): the
//! example's client build, compiled for `wasm32-unknown-unknown`.
//!
//! ```text
//! cargo run -p rweb-guest-build -- rweb-example-orders-guest
//! ```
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
    rweb_example_orders::orders::delivery_form,
    rweb_example_orders::orders::order_about,
    rweb_example_orders::orders::order_items,
    rweb_example_orders::orders::order_shipping,
    rweb_example_orders::archive::archive
);
