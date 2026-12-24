//! What the client tests share: the example's two guest modules (built once per test process by the
//! build tool), the example's server offering them on a loopback port with an app that can be
//! swapped while it runs, a runtime over a fetcher, and the next version of the app, whose
//! `Order` gained a field and whose modules were built again (so every server function's schema
//! hash moved on, and the new version's server answers a call of an old module `stale`); and
//! where an interactive page's logic runs, so one test body runs it as a guest and driven by
//! its server.
//!
//! `client.rs` includes it as `mod support;`, and the server crate's end-to-end gate
//! (`crates/rweb-server/tests/e2e_fullstack_negotiation.rs`) by path.

use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use rweb::doc::Document;
use rweb::doc::content::{Content, ContentReader};
use rweb::meta::{AppManifest, BoxFuture, HandlerError, RpcHandlerFn, ServerFnMeta};
use rweb::rpc::DecodeLimits;
use rweb_example_orders::models::{Order, OrderLine, OrderStatus};
use rweb_example_orders::{GUESTS, orders};
use rweb_runtime::guest::{
    GuestEngine, GuestModule, GuestPage, GuestPageInfo, GuestState, ModuleHash, StopReason,
    VerifiedModule,
};
use rweb_runtime::server_page::ServerPageStart;
use rweb_runtime::tab::{HeldRuns, TabState};
use rweb_runtime::transport::{Fetcher, LocalFuture, TransferEvent};
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use rweb_server::AppBundle;
use rweb_server::guest::GuestModule as ModuleFile;
use rweb_server::http::{Server, ServerConfig};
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
        self.swap_router(rweb_example_orders::router(&server));
    }

    /// Answers with `router` from the next request on.
    pub fn swap_router(&self, router: axum::Router) {
        *self.current.lock().unwrap() = router;
    }
}

/// `router` as a server that does not know the written form of a scene reads its requests: what a
/// client says of that form is nothing to it.
pub fn without_written_scenes(router: axum::Router) -> axum::Router {
    router.layer(axum::middleware::map_request(
        async |mut req: axum::extract::Request| {
            let accept = req.headers().get("accept").and_then(|v| v.to_str().ok());
            if let Some(accept) = accept.map(|a| a.replace(";scene=", ";unknown=")) {
                req.headers_mut().insert("accept", accept.parse().unwrap());
            }
            req
        },
    ))
}

/// The example's guest modules, in the order of [`GUESTS`]: built once per test process by the
/// build tool, never by several tests at once.
pub fn example_modules() -> [Vec<u8>; 2] {
    static MODULES: std::sync::OnceLock<[Vec<u8>; 2]> = std::sync::OnceLock::new();
    MODULES
        .get_or_init(|| {
            let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            GUESTS.map(|guest| {
                rweb_guest_build::build(guest.package, &workspace)
                    .unwrap_or_else(|e| panic!("{e}"))
                    .bytes
            })
        })
        .clone()
}

/// The guest module of the example's pages for working on an order (`examples/orders-guest`): its
/// actions, the page about it and its items.
pub fn orders_module() -> Vec<u8> {
    let [orders, _] = example_modules();
    orders
}

/// The guest module of its pages about getting orders delivered
/// (`examples/orders-fulfillment-guest`): the delivery form, the shipping and the archive.
pub fn fulfillment_module() -> Vec<u8> {
    let [_, fulfillment] = example_modules();
    fulfillment
}

/// The guest module that runs the interactive page `route`.
pub fn module_of(route: &str) -> Vec<u8> {
    let at = GUESTS.iter().position(|g| g.routes.contains(&route));
    let at = at.unwrap_or_else(|| panic!("no guest module of the example runs `{route}`"));
    example_modules()[at].clone()
}

/// Version `version` of `module`, as if it had been built again. Its pages are the same; its
/// bytes, and so its hash, differ (a custom section the engine ignores says which version it is).
pub fn built_again(mut module: Vec<u8>, version: u8) -> Vec<u8> {
    let name = b"rweb.example.version";
    let payload = [b'0' + version];
    let size = 1 + name.len() + payload.len();
    module.push(0);
    module.push(u8::try_from(size).unwrap());
    module.push(u8::try_from(name.len()).unwrap());
    module.extend_from_slice(name);
    module.extend_from_slice(&payload);
    module
}

/// The next version's guest modules: the example's, both built again, since both are compiled
/// from the crate that changed.
pub fn next_modules() -> [Vec<u8>; 2] {
    example_modules().map(|module| built_again(module, 2))
}

/// `config` offering `modules` for `bundle`'s app.
pub fn offering<const N: usize>(
    config: ServerConfig,
    bundle: &AppBundle,
    modules: [Vec<u8>; N],
) -> ServerConfig {
    config.with_guests(modules.map(|m| ModuleFile::from_bytes(m, bundle).unwrap()))
}

/// `config` offering the example's guest modules for `bundle`'s app.
pub fn with_modules(config: ServerConfig, bundle: &AppBundle) -> ServerConfig {
    offering(config, bundle, example_modules())
}

/// The example's server, as its binary builds it: with its guest modules.
pub fn server() -> Server {
    server_with(ServerConfig::default())
}

/// The example's server with `config` and its guest modules.
pub fn server_with(config: ServerConfig) -> Server {
    let bundle = rweb_example_orders::bundle().unwrap();
    let config = with_modules(config, &bundle);
    Server::new(bundle, config).unwrap()
}

/// Where the logic of the example's interactive pages runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum On {
    /// In the client, as a guest: its module's code.
    Guest,
    /// On its server, its events sent up.
    Server,
}

impl On {
    /// Both, for a test body that runs once on each.
    pub const BOTH: [On; 2] = [On::Guest, On::Server];

    /// `config` with the example's interactive pages run there.
    pub fn config(self, config: ServerConfig) -> ServerConfig {
        match self {
            On::Guest => config,
            On::Server => rweb_example_orders::driven_by_server(config),
        }
    }
}

/// A runtime over `fetcher` with the default embedder and limits, as the browser makes it:
/// pages with data come as their data, and an interactive page is held for its guest.
pub fn runtime(fetcher: Rc<dyn Fetcher>) -> Runtime {
    Runtime::new(fetcher, Rc::new(DefaultEmbedder), RuntimeLimits::DEFAULT)
}

/// The interactive page `route`'s input as the first version's server gives it: no props, and the
/// schema of each server function, as pages of its module call it.
pub fn page_input(route: &str) -> Vec<u8> {
    let server = server();
    let schemas = [
        "orders::load_order",
        "orders::cancel_order",
        "orders::save_delivery",
    ]
    .into_iter()
    .map(|n| {
        let schema = server
            .page_schema(route, &rweb_protocol::RpcName::parse(n).unwrap())
            .unwrap();
        (n.to_owned(), schema.as_u64())
    })
    .collect();
    postcard::to_allocvec(&rweb::guest::PageInput {
        props: Vec::new(),
        schemas,
    })
    .unwrap()
}

/// The actions page of order `id` as a guest page; see [`order_guest`].
pub async fn actions_guest(rt: &Runtime, origin: &str, id: u64) -> GuestPage {
    order_guest(rt, origin, "/orders/{id}/actions", id).await
}

/// The interactive page `route` of order `id` as a guest page of `rt` for `origin`: the
/// page's module on the Wasmtime engine, started and settled.
pub async fn order_guest(rt: &Runtime, origin: &str, route: &str, id: u64) -> GuestPage {
    let engine = Rc::new(rweb_guest::WasmtimeEngine::with_time_held().unwrap());
    order_guest_in(rt, engine, origin, route, id).await
}

/// [`order_guest`], in `engine`.
pub async fn order_guest_in(
    rt: &Runtime,
    engine: Rc<dyn GuestEngine>,
    origin: &str,
    route: &str,
    id: u64,
) -> GuestPage {
    let bytes = module_of(route);
    // The archive is of no order.
    let params = match route.contains("{id}") {
        true => vec![("id".into(), id.to_string())],
        false => Vec::new(),
    };
    let module = VerifiedModule::verify(ModuleHash::of(&bytes), bytes, 16 << 20).unwrap();
    let page = rt
        .open_guest_page(
            origin,
            engine,
            module,
            GuestPageInfo {
                route: route.into(),
                path: route.replace("{id}", &id.to_string()),
                params,
                capabilities: Vec::new(),
                input: page_input(route),
            },
        )
        .unwrap();
    page.settle().await;
    assert_eq!(page.state(), GuestState::Idle, "{:?}", page.banner());
    page
}

/// An engine for a client that runs guests, which a page driven by its server never asks.
pub struct Untouched;

impl GuestEngine for Untouched {
    fn compile(&self, _: VerifiedModule) -> LocalFuture<Result<Rc<dyn GuestModule>, StopReason>> {
        panic!("a module was compiled for a page driven by its server")
    }
}

/// Loads the interactive page `route` of order `id` in a tab, as the browser does, and opens
/// it as its stream says: driven by its server. Also what the tab's load transferred.
pub async fn server_driven(
    rt: &Runtime,
    origin: &str,
    route: &str,
    id: u64,
) -> (GuestPage, Vec<TransferEvent>) {
    let t = rt.open_tab(origin).unwrap();
    t.navigate(&route.replace("{id}", &id.to_string())).await;
    let log = t.context().stats.log();
    let page = open(rt, origin, t.borrow().state());
    page.settle().await;
    (page, log)
}

/// The page a tab in `state` holds, driven by its server.
fn open(rt: &Runtime, origin: &str, state: &TabState) -> GuestPage {
    let TabState::Held { held, .. } = state else {
        panic!("not held: {state:?}")
    };
    let HeldRuns::Server(server) = &held.runs else {
        panic!("not driven by its server: {:?}", held.runs)
    };
    rt.open_server_page(
        origin,
        GuestPageInfo {
            route: held.header.target.clone(),
            path: held.path.clone(),
            params: held.route.clone(),
            capabilities: held.header.capabilities.iter().collect(),
            input: Vec::new(),
        },
        ServerPageStart {
            token: server.token.clone(),
            frame: held.frame.as_ref().unwrap().bytes.to_vec(),
            busy: server.busy,
        },
    )
    .unwrap()
}

/// The interactive page `route` of order `id`, over `fetcher` from a server at `origin` whose
/// pages' logic runs `on`: started and settled.
pub async fn page_on(
    on: On,
    fetcher: Rc<dyn Fetcher>,
    origin: &str,
    route: &str,
    id: u64,
) -> GuestPage {
    page_in(on, runtime(fetcher), origin, route, id).await
}

/// [`page_on`], in the runtime `rt`.
pub async fn page_in(on: On, rt: Runtime, origin: &str, route: &str, id: u64) -> GuestPage {
    match on {
        On::Guest => order_guest(&rt, origin, route, id).await,
        On::Server => {
            let rt = rt.with_guest_engine(Rc::new(Untouched));
            server_driven(&rt, origin, route, id).await.0
        }
    }
}

/// Clicks `node` of `page` and waits until the guest has nothing left to do.
pub async fn guest_click(page: &GuestPage, node: rweb_view::NodeId) {
    assert!(page.click(node), "the click was not taken");
    page.settle().await;
}

/// The node of `tree` whose `key` property is `key`.
pub fn keyed(tree: &rweb_view::Tree, key: &str) -> rweb_view::NodeId {
    tree.walk()
        .find(|(_, n, _)| n.props().key() == Some(key))
        .map(|(id, _, _)| id)
        .unwrap_or_else(|| panic!("no `{key}` in\n{}", tree.dump()))
}

/// The text of the node keyed `key` in `page`'s tree.
pub fn guest_text(page: &GuestPage, key: &str) -> String {
    let tree = page.tree();
    let mut out = String::new();
    let mut stack = vec![keyed(&tree, key)];
    while let Some(id) = stack.pop() {
        let node = tree.get(id).unwrap();
        out.push_str(node.text().unwrap_or_default());
        stack.extend(node.children().iter().rev());
    }
    out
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

/// The next version of the app: its `Order` gained `note`, `load_order` is served by
/// `load_order` (such as [`load_order_v2`]), and it offers [`next_modules`].
pub fn v2_server(load_order: RpcHandlerFn) -> Server {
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
    let bundle = AppBundle::new(manifest).unwrap();
    let config = offering(ServerConfig::default(), &bundle, next_modules());
    Server::new(bundle, config).unwrap()
}

/// `doc` as a client has it from the server's content: the same texts and styles, with runs of
/// one style next to each other joined.
pub fn as_content(doc: &Document) -> Document {
    let content = Content::new(doc).unwrap();
    let (_, read) = ContentReader::first(content.first(content.blocks())).unwrap();
    assert_eq!(
        rweb::doc::markdown::markdown(&read),
        rweb::doc::markdown::markdown(doc)
    );
    read
}
