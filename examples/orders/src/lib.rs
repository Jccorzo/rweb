//! An example rweb app: a list of orders, a page per order, and a long handbook page.
//!
//! Its pages and the types they share reach clients as source; its server functions reach
//! them as one-call stubs; its loader, its receipt signing and its database stay on the server.

pub mod article;
pub mod models;
pub mod orders;

#[cfg(feature = "ssr")]
mod db;

/// Every page and server function the server serves.
#[cfg(feature = "ssr")]
pub fn manifest() -> rweb::meta::AppManifest {
    rweb::manifest! {
        pages: [
            orders::order_list,
            orders::order_detail,
            orders::order_actions,
            article::handbook_page,
        ],
        server_fns: [orders::load_order, orders::cancel_order],
    }
}

/// The app's sources, as the build script embedded them.
#[cfg(feature = "ssr")]
pub fn sources() -> rweb_server::SourceSet {
    rweb_server::sources!()
}

/// The app, built from its sources and bound to this binary's pages and server functions.
#[cfg(feature = "ssr")]
pub fn bundle() -> Result<rweb_server::AppBundle, rweb_server::BuildError> {
    rweb_server::AppBundle::new(&sources(), &rweb_server::BuildConfig::default(), manifest())
}
