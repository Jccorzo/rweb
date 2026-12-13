//! What the client tests share: the example's server on a loopback port with an app that can be
//! swapped while it runs, a runtime over a fetcher, and the next version of the app, built from
//! sources whose `Order` gained a field.
//!
//! `client.rs` includes it as `mod support;`, and the server crate's end-to-end gate
//! (`crates/rweb-server/tests/e2e_fullstack_negotiation.rs`) by path.

use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use rweb::meta::{AppManifest, BoxFuture, HandlerError, RpcHandlerFn, ServerFnMeta};
use rweb::rpc::DecodeLimits;
use rweb_example_orders::models::{Order, OrderLine, OrderStatus};
use rweb_example_orders::orders;
use rweb_runtime::transport::Fetcher;
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use rweb_server::http::{Server, ServerConfig};
use rweb_server::{AppBundle, BuildConfig, SourceFile, SourceSet};
use serde::{Deserialize, Serialize};
use tower::ServiceExt;

/// A server on an ephemeral loopback port whose app can be swapped while it runs.
pub struct Running {
    /// The address it listens on.
    pub addr: SocketAddr,
    current: Arc<Mutex<axum::Router>>,
}

impl Running {
    /// Serves `server` (through the example's router, models included) on `127.0.0.1:0`.
    pub async fn start(server: Server) -> Running {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let current = Arc::new(Mutex::new(rweb_example_orders::router(&server)));
        let shared = current.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let shared = shared.clone();
                let service = hyper::service::service_fn(move |req: hyper::Request<Incoming>| {
                    let router = shared.lock().unwrap().clone();
                    async move { router.oneshot(req.map(axum::body::Body::new)).await }
                });
                tokio::spawn(
                    hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service),
                );
            }
        });
        Running { addr, current }
    }

    /// `http://127.0.0.1:port`.
    pub fn origin(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Serves `server` from the next request on.
    pub fn swap(&self, server: Server) {
        *self.current.lock().unwrap() = rweb_example_orders::router(&server);
    }
}

/// The example's server, as its binary builds it.
pub fn server() -> Server {
    Server::new(
        rweb_example_orders::bundle().unwrap(),
        ServerConfig::default(),
    )
}

/// A runtime over `fetcher` with the default embedder and limits.
pub fn runtime(fetcher: Rc<dyn Fetcher>) -> Runtime {
    Runtime::new(fetcher, Rc::new(DefaultEmbedder), RuntimeLimits::DEFAULT)
}

/// The note every order has in the next version.
pub const NOTE: &str = "Leave it at the door";

/// The next version's `Order`: it gained a note.
#[derive(Serialize, Deserialize)]
pub struct OrderV2 {
    id: u64,
    customer: String,
    status: OrderStatus,
    lines: Vec<OrderLine>,
    note: String,
}

impl From<Order> for OrderV2 {
    fn from(o: Order) -> Self {
        OrderV2 {
            id: o.id,
            customer: o.customer,
            status: o.status,
            lines: o.lines,
            note: NOTE.to_owned(),
        }
    }
}

/// The next version's `load_order` handler: the order, with its note.
pub fn load_order_v2(
    body: Vec<u8>,
    limits: DecodeLimits,
) -> BoxFuture<Result<Vec<u8>, HandlerError>> {
    Box::pin(async move {
        let (id,): (u64,) = rweb::__private::decode_args(&body, limits)?;
        let result = orders::load_order(id).await.map(OrderV2::from);
        rweb::__private::encode_result(&result)
    })
}

/// The app built from sources whose `Order` gained `note`, with `load_order` served by
/// `load_order` (such as [`load_order_v2`]).
pub fn v2_server(load_order: RpcHandlerFn) -> Server {
    let sources = rweb_example_orders::sources();
    let files = sources.files().map(|f| {
        if f.path == "src/models.rs" {
            let text = f.text.replace(
                "    /// What was ordered.\n    pub lines: Vec<OrderLine>,\n",
                "    /// What was ordered.\n    pub lines: Vec<OrderLine>,\n    /// A note for the courier.\n    pub note: String,\n",
            );
            assert_ne!(text, f.text);
            SourceFile::new(f.path.to_string(), text)
        } else {
            f.clone()
        }
    });
    let v1 = rweb_example_orders::manifest();
    let mut manifest = AppManifest::new();
    for page in v1.pages() {
        manifest = manifest.page(*page);
    }
    for f in v1.server_fns() {
        manifest = manifest.server_fn(if f.function == "load_order" {
            ServerFnMeta {
                handler: load_order,
                ..*f
            }
        } else {
            *f
        });
    }
    let bundle = AppBundle::new(
        &SourceSet::new(sources.root(), files.collect::<Vec<_>>()),
        &BuildConfig::default(),
        manifest,
    )
    .unwrap();
    Server::new(bundle, ServerConfig::default())
}
