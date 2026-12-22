//! Serves the Zig guest example on loopback: `127.0.0.1:3000`, or the address in `RWEB_ADDR`.
//! With `RWEB_SHELL_DIR` set to a directory holding a built wasm shell (`docs/WEB.md`), the
//! page loads it. Ctrl-C stops it gracefully.
//!
//! The guest module: the file in `RWEB_GUEST_MODULE`, or else `counter.wasm` in this crate's
//! folder, which `zig build update` writes and which is committed. A module the server refuses
//! stops it with the reason.

use std::path::PathBuf;

#[tokio::main]
async fn main() {
    let bundle = match rweb_example_zig_guest::bundle() {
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
    let path = std::env::var_os("RWEB_GUEST_MODULE")
        .filter(|p| !p.is_empty())
        .map_or_else(
            || PathBuf::from(rweb_example_zig_guest::MODULE),
            PathBuf::from,
        );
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
            eprintln!("{e}");
            eprintln!(
                "the module is built with `{}`",
                rweb_example_zig_guest::BUILD_COMMAND
            );
            std::process::exit(1);
        }
    }
    let server = match rweb_server::http::Server::new(bundle, config) {
        Ok(server) => server,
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
    let shown = listener
        .local_addr()
        .map_or_else(|_| addr.clone(), |a| a.to_string());
    println!(
        "serving the zig guest example on http://{shown}{}",
        rweb_example_zig_guest::ROUTE
    );
    let shutdown = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    if let Err(e) = axum::serve(listener, server.router())
        .with_graceful_shutdown(shutdown)
        .await
    {
        eprintln!("server error: {e}");
        std::process::exit(1);
    }
}
