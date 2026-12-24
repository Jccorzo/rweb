//! The orders example's pages about getting orders delivered (`/orders/{id}/delivery`,
//! `/orders/{id}/shipping` and `/archive`) as guest pages (`docs/GUEST.md`): a module of their
//! own, compiled from the example's client build for `wasm32-unknown-unknown`.
//!
//! ```text
//! cargo run -p rweb-guest-build -- rweb-example-orders-fulfillment-guest
//! ```
//!
//! The example's other interactive pages are in `rweb-example-orders-guest`, which also says why a
//! declaration has a crate of its own. A visitor has the module of the page they open, and the
//! other one once they open a page of it: `/orders/{id}/about` there links to
//! `/orders/{id}/delivery` here (`docs/SERVER.md`, section 5, "Several guest modules").

#![forbid(unsafe_code)]
#![deny(missing_docs)]

#[cfg(target_arch = "wasm32")]
rweb::guest_pages!(
    rweb_example_orders::orders::delivery_form,
    rweb_example_orders::orders::order_shipping,
    rweb_example_orders::archive::archive
);
