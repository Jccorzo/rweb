//! Serves the example app on loopback: `127.0.0.1:3000`, or the address in `RWEB_ADDR`.
//! Ctrl-C stops it gracefully.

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
    let server = rweb_server::http::Server::new(bundle, rweb_server::http::ServerConfig::default());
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
