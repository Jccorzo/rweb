//! An example rweb app: a list of orders, a page per order, an archive of very many, a long
//! handbook page, and a 3D showroom.
//!
//! Its document and scene pages reach clients as data, rendered on the server; its interactive
//! pages (an order's actions, the form with its delivery details, the page about it, its items to
//! find and pack, its shipping, and the archive) reach them as its guest module (the crate
//! `rweb-example-orders-guest`, compiled to WebAssembly) and call its server functions by name; its
//! loader, its receipt signing and
//! its database stay on the server. So does the logic of the page of an order's parcel, which shows
//! what changes there as it changes.

pub mod archive;
pub mod article;
pub mod models;
pub mod orders;
pub mod showroom;

#[cfg(feature = "ssr")]
pub mod assets;

#[cfg(feature = "ssr")]
pub mod db;

/// Every page and server function the server serves.
#[cfg(feature = "ssr")]
pub fn manifest() -> rweb::meta::AppManifest {
    rweb::manifest! {
        pages: [
            orders::order_list,
            orders::order_detail,
            orders::order_actions,
            orders::delivery_form,
            orders::order_about,
            orders::order_items,
            orders::order_parcel,
            orders::order_shipping,
            archive::archive,
            archive::archived_order,
            archive::archive_page,
            article::handbook_page,
            showroom::showroom_page,
        ],
        server_fns: [orders::load_order, orders::cancel_order, orders::save_delivery],
    }
}

/// The app's router: its pages, server functions, models and picture.
#[cfg(feature = "ssr")]
pub fn router(server: &rweb_server::http::Server) -> axum::Router {
    assets::with_files(server.router())
}

/// The routes of the app's interactive pages that clients run, unless the server is told to
/// ([`driven_by_server`]). The page of an order's parcel always runs on the server.
#[cfg(feature = "ssr")]
pub const INTERACTIVE: [&str; 6] = [
    "/orders/{id}/actions",
    "/orders/{id}/delivery",
    "/orders/{id}/about",
    "/orders/{id}/items",
    "/orders/{id}/shipping",
    "/archive",
];

/// `config` with the app's interactive pages driven by the server: from the same source, their
/// logic runs there, and clients are sent no module for them.
#[cfg(feature = "ssr")]
pub fn driven_by_server(
    config: rweb_server::http::ServerConfig,
) -> rweb_server::http::ServerConfig {
    INTERACTIVE.iter().fold(config, |config, route| {
        config.with_page_runs(*route, rweb::meta::Runs::Server)
    })
}

/// The app: this binary's pages and server functions, checked.
#[cfg(feature = "ssr")]
pub fn bundle() -> Result<rweb_server::AppBundle, rweb_server::BuildError> {
    rweb_server::AppBundle::new(manifest())
}
