//! An example rweb app: a list of orders, a page per order, an archive of very many, a long
//! handbook page, and a 3D showroom.
//!
//! Its document and scene pages reach clients as data, rendered on the server; its interactive
//! pages (an order's actions, the form with its delivery details, the page about it, its items to
//! find and pack, its shipping, and the archive) reach them as its two guest modules (the crates
//! `rweb-example-orders-guest` and `rweb-example-orders-fulfillment-guest`, compiled to WebAssembly)
//! and call its server functions by name; its loader, its receipt signing and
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

/// One of the app's guest crates: some of its interactive pages, compiled into one guest module.
#[cfg(feature = "ssr")]
#[derive(Clone, Copy, Debug)]
pub struct GuestCrate {
    /// Its package.
    pub package: &'static str,
    /// The routes of the pages it declares.
    pub routes: &'static [&'static str],
}

#[cfg(feature = "ssr")]
impl GuestCrate {
    /// The command that builds its module.
    pub fn build_command(&self) -> String {
        format!("cargo run -p rweb-guest-build -- {}", self.package)
    }

    /// The name of the file that command writes.
    pub fn file_name(&self) -> String {
        format!("{}.wasm", self.package.replace('-', "_"))
    }
}

/// The app's guest crates. Their pages are the ones clients run, unless the server is told to
/// ([`driven_by_server`]); the page of an order's parcel always runs on the server.
#[cfg(feature = "ssr")]
pub const GUESTS: [GuestCrate; 2] = [
    GuestCrate {
        package: "rweb-example-orders-guest",
        routes: &[
            "/orders/{id}/actions",
            "/orders/{id}/about",
            "/orders/{id}/items",
        ],
    },
    GuestCrate {
        package: "rweb-example-orders-fulfillment-guest",
        routes: &["/orders/{id}/delivery", "/orders/{id}/shipping", "/archive"],
    },
];

/// The guest crates whose modules to build, when the server does not start with the modules it was
/// given: those of the pages `error` names, and all of them when a page is in two modules, since
/// the one that is out of date can be any crate's (a page that moved is still in the module of the
/// crate it was in before).
#[cfg(feature = "ssr")]
pub fn guests_of(error: &rweb_server::http::StartError) -> Vec<GuestCrate> {
    use rweb_server::http::StartError;
    let named: Vec<&str> = match error {
        StartError::UnservedPages { routes, .. } | StartError::OtherSource { routes, .. } => {
            routes.iter().map(String::as_str).collect()
        }
        StartError::DuplicatePages { .. } => return GUESTS.to_vec(),
        _ => Vec::new(),
    };
    let names_one_of = |g: &GuestCrate| g.routes.iter().any(|r| named.contains(r));
    GUESTS.into_iter().filter(names_one_of).collect()
}

/// `config` with the app's interactive pages driven by the server: from the same source, their
/// logic runs there, and clients are sent no module for them.
#[cfg(feature = "ssr")]
pub fn driven_by_server(
    config: rweb_server::http::ServerConfig,
) -> rweb_server::http::ServerConfig {
    let routes = GUESTS.iter().flat_map(|g| g.routes);
    routes.fold(config, |config, route| {
        config.with_page_runs(*route, rweb::meta::Runs::Server)
    })
}

/// The app: this binary's pages and server functions, checked.
#[cfg(feature = "ssr")]
pub fn bundle() -> Result<rweb_server::AppBundle, rweb_server::BuildError> {
    rweb_server::AppBundle::new(manifest())
}
