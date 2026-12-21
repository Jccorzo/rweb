//! Serves the example app on loopback: `127.0.0.1:3000`, or the address in `RWEB_ADDR`.
//! With `RWEB_SHELL_DIR` set to a directory holding a built wasm shell (`boot.js` and the
//! files it loads; see `docs/WEB.md`), pages load it. Ctrl-C stops it gracefully.
//!
//! The guest module (`docs/GUEST.md`): the file in `RWEB_GUEST_MODULE` (empty: none), or else
//! the one `cargo run -p rweb-guest-build -- rweb-example-orders-guest` wrote into the same
//! target directory as this binary, when it is there. The startup lines say whether pages are
//! offered as guests; a module the server refuses stops it with the reason.

use std::path::PathBuf;

/// Where the guest module comes from, if anywhere.
fn guest_module_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("RWEB_GUEST_MODULE") {
        return (!path.is_empty()).then(|| PathBuf::from(path));
    }
    // `<target>/<profile>/rweb-example-orders` → `<target>/wasm32-unknown-unknown/guest/..`.
    let exe = std::env::current_exe().ok()?;
    let target = exe.parent()?.parent()?;
    let built = target.join("wasm32-unknown-unknown/guest/rweb_example_orders_guest.wasm");
    built.is_file().then_some(built)
}

#[tokio::main]
async fn main() {
    let bundle = match rweb_example_orders::bundle() {
        Ok(bundle) => bundle,
        Err(e) => {
            eprintln!("{e}");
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
    match guest_module_path() {
        Some(path) => match rweb_server::guest::GuestModule::from_path(&path, &bundle) {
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
                eprintln!("{e}");
                std::process::exit(1);
            }
        },
        None => println!(
            "no guest module: pages are offered interpreted only (build one with `cargo run -p rweb-guest-build -- rweb-example-orders-guest`)"
        ),
    }
    let server = rweb_server::http::Server::new(bundle, config);
    let shutdown = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    let router = rweb_example_orders::router(&server);
    if let Err(e) = axum::serve(listener, router)
        .with_graceful_shutdown(shutdown)
        .await
    {
        eprintln!("server error: {e}");
        std::process::exit(1);
    }
}
