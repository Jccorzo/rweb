//! Serves the example app on loopback: `127.0.0.1:3000`, or the address in `RWEB_ADDR`.
//! With `RWEB_SHELL_DIR` set to a directory holding a built wasm shell (`boot.js` and the
//! files it loads; see `docs/WEB.md`), pages load it. Ctrl-C stops it gracefully.
//!
//! The guest modules (`docs/GUEST.md`), of which the app has two: the files `RWEB_GUEST_MODULE`
//! lists, separated as in `PATH` (empty: none), or else those that
//! `cargo run -p rweb-guest-build -- rweb-example-orders-guest` and
//! `cargo run -p rweb-guest-build -- rweb-example-orders-fulfillment-guest` wrote into the same
//! target directory as this binary, as far as they are there. The app's interactive pages run as
//! guests, so without the module of each the server does not start: it says so, and names the
//! command that builds what is missing. A module the server refuses stops it with the reason too,
//! and so does a page in two modules: it then names the command of each.
//!
//! With `RWEB_SERVER_DRIVEN=1` the six interactive pages (an order's actions, its delivery form,
//! the page about it, its items and its shipping, and the archive) are driven by the server
//! instead: from the same source, their logic runs here and clients are sent no module for them, so
//! none is needed (`docs/SERVER.md`, "Server-driven pages"). With `RWEB_LIVE_PAGES=1` as well, each
//! line on standard input is answered on standard output with how many such pages are live now
//! (`live pages: 2`): how the check in Chrome counts them. A line `move 42` first moves the parcel
//! of order 42 one step on.
//!
//! The page of an order's parcel (`/orders/42/parcel`) always runs here, and changes when the
//! parcel moves on: every 4 seconds while somebody looks, or as many milliseconds as
//! `RWEB_PARCELS_MS` says (0: only when a button on the page is pressed).

use std::path::{Path, PathBuf};
use std::time::Duration;

use rweb_example_orders::GUESTS;

/// The files the guest modules are in: those `RWEB_GUEST_MODULE` lists, or else those built
/// beside this binary.
fn guest_module_paths() -> Vec<PathBuf> {
    if let Some(paths) = std::env::var_os("RWEB_GUEST_MODULE") {
        return std::env::split_paths(&paths)
            .filter(|path| !path.as_os_str().is_empty())
            .collect();
    }
    // `<target>/<profile>/rweb-example-orders` → `<target>/wasm32-unknown-unknown/guest/..`.
    let exe = std::env::current_exe().unwrap_or_default();
    let Some(target) = exe.parent().and_then(Path::parent) else {
        return Vec::new();
    };
    let built = target.join("wasm32-unknown-unknown/guest");
    GUESTS
        .iter()
        .map(|guest| built.join(guest.file_name()))
        .filter(|path| path.is_file())
        .collect()
}

/// How often the parcels somebody looks at move on; `None` when they do not by themselves.
fn parcels_move_every() -> Option<Duration> {
    let millis = match std::env::var("RWEB_PARCELS_MS") {
        Err(_) => 4000,
        Ok(text) => text.parse().unwrap_or_else(|_| {
            eprintln!("RWEB_PARCELS_MS must be a whole number, not `{text}`");
            std::process::exit(2);
        }),
    };
    (millis > 0).then(|| Duration::from_millis(millis))
}

#[tokio::main]
async fn main() {
    let parcels_move_every = parcels_move_every();
    let bundle = match rweb_example_orders::bundle() {
        Ok(bundle) => bundle,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let mut config = rweb_server::http::ServerConfig::default();
    if let Some(dir) = std::env::var_os("RWEB_SHELL_DIR") {
        match rweb_server::shell::ShellAssets::from_dir(&dir) {
            Ok(shell) => {
                println!(
                    "serving the wasm shell from {} as /_rweb/shell/{}/",
                    std::path::Path::new(&dir).display(),
                    shell.hash()
                );
                config = config.with_shell(shell);
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }
    if std::env::var_os("RWEB_SERVER_DRIVEN").is_some_and(|v| v == "1") {
        let routes: Vec<&str> = GUESTS.iter().flat_map(|g| g.routes).copied().collect();
        println!("driving {} from the server", routes.join(", "));
        config = rweb_example_orders::driven_by_server(config);
    }
    for path in guest_module_paths() {
        match rweb_server::guest::GuestModule::from_path(&path, &bundle) {
            Ok(module) => {
                println!(
                    "offering {} as guest pages: module {} ({} bytes, from {})",
                    module.description().routes.join(", "),
                    module.hash_hex(),
                    module.bytes().len(),
                    path.display()
                );
                config = config.with_guest(module);
            }
            Err(e) => {
                eprintln!("{}: {e}", path.display());
                if let Some(guest) = GUESTS.iter().find(|g| path.ends_with(g.file_name())) {
                    eprintln!("it is built with `{}`", guest.build_command());
                }
                std::process::exit(1);
            }
        }
    }
    let server = match rweb_server::http::Server::new(bundle, config) {
        Ok(server) => server,
        Err(e) => {
            eprintln!("{e}");
            for guest in rweb_example_orders::guests_of(&e) {
                eprintln!(
                    "the module of {} is built with `{}`",
                    guest.routes.join(", "),
                    guest.build_command()
                );
            }
            std::process::exit(1);
        }
    };
    let addr = std::env::var("RWEB_ADDR").unwrap_or_else(|_| "127.0.0.1:3000".to_owned());
    let listener = match tokio::net::TcpListener::bind(&addr).await {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("cannot listen on {addr}: {e}");
            std::process::exit(1);
        }
    };
    match listener.local_addr() {
        Ok(local) => println!("serving the orders example on http://{local}/orders"),
        Err(_) => println!("serving the orders example on http://{addr}/orders"),
    }
    if std::env::var_os("RWEB_LIVE_PAGES").is_some_and(|v| v == "1") {
        let (server, runtime) = (server.clone(), tokio::runtime::Handle::current());
        std::thread::spawn(move || {
            for line in std::io::stdin().lines().map_while(Result::ok) {
                if let Some(id) = line.strip_prefix("move ").and_then(|id| id.parse().ok()) {
                    rweb_example_orders::db::move_parcel(id);
                }
                println!("live pages: {}", runtime.block_on(server.live_pages()));
            }
        });
    }
    if let Some(every) = parcels_move_every {
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                rweb_example_orders::db::move_watched_parcels();
            }
        });
    }
    let router = rweb_example_orders::router(&server);
    let shutdown = async move {
        let _ = tokio::signal::ctrl_c().await;
        server.stopping();
    };
    if let Err(e) = axum::serve(listener, router)
        .with_graceful_shutdown(shutdown)
        .await
    {
        eprintln!("server error: {e}");
        std::process::exit(1);
    }
}
