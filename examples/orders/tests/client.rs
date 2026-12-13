//! The client runtime against the example's server over loopback: pages load, compile and
//! render; the code compiles while the loader still runs; a warm cache shrinks the transfer;
//! a digest false positive is repaired from the symbol endpoint; page code calls both server
//! functions from click handlers; a server built from changed types upgrades the page in
//! place; a late response of an older navigation is dropped; the 3D showroom's scene is the
//! one the page builds natively, and its models load.

use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use rweb::doc::Document;
use rweb::meta::{
    AppManifest, BoxFuture, HandlerError, LoadError, Loaded, PageMeta, ServerFnMeta, Wants,
};
use rweb::rpc::DecodeLimits;
use rweb_example_orders::models::{Order, OrderLine, OrderList, OrderStatus, OrderSummary};
use rweb_example_orders::orders;
use rweb_protocol::cuckoo::CacheDigest;
use rweb_protocol::http;
use rweb_protocol::route::RouteParams;
use rweb_runtime::native::NativeFetcher;
use rweb_runtime::tab::{Notice, PageOutput, View};
use rweb_runtime::transport::{FetchError, Fetcher, LocalFuture, Request, Response};
use rweb_runtime::tree::{TreeElement, TreeTab};
use rweb_runtime::{DefaultEmbedder, Runtime, RuntimeLimits};
use rweb_server::http::{Server, ServerConfig};
use rweb_server::{AppBundle, BuildConfig, SourceFile, SourceSet};
use serde::{Deserialize, Serialize};
use tower::ServiceExt;

/// A server on an ephemeral loopback port whose app can be swapped while it runs.
struct Running {
    addr: SocketAddr,
    current: Arc<Mutex<axum::Router>>,
}

impl Running {
    async fn start(server: Server) -> Running {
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

    fn origin(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Serves `server` from the next request on.
    fn swap(&self, server: Server) {
        *self.current.lock().unwrap() = rweb_example_orders::router(&server);
    }
}

fn server() -> Server {
    Server::new(
        rweb_example_orders::bundle().unwrap(),
        ServerConfig::default(),
    )
}

fn runtime(fetcher: Rc<dyn Fetcher>) -> Runtime {
    Runtime::new(fetcher, Rc::new(DefaultEmbedder), RuntimeLimits::DEFAULT)
}

fn document(view: &View<TreeElement>) -> Document {
    match view {
        View::Page {
            output: PageOutput::Document(d),
            banner: None,
            ..
        } => d.clone(),
        other => panic!("not a clean document page: {other:?}"),
    }
}

fn element(view: &View<TreeElement>) -> &TreeElement {
    match view {
        View::Page {
            output: PageOutput::Element(e),
            banner: None,
            ..
        } => e,
        other => panic!("not a clean element page: {other:?}"),
    }
}

fn status(t: &mut TreeTab) -> String {
    element(&t.render()).find("status").unwrap().text()
}

fn click(t: &mut TreeTab, id: &str) {
    let view = t.render();
    t.click(&view, id).unwrap();
}

async fn order(id: u64) -> Order {
    orders::load_order(id).await.unwrap()
}

fn bytes(t: &TreeTab) -> (u64, u64) {
    let stats = &t.handle().context().stats;
    (stats.bytes_received(), stats.requests())
}

#[tokio::test]
async fn pages_render_the_server_data_and_a_warm_cache_shrinks_the_transfer() {
    let running = Running::start(server()).await;
    let rt = runtime(Rc::new(NativeFetcher::default()));
    let mut t = rt.open_tree_tab(&running.origin()).unwrap();

    t.handle().navigate("/orders").await;
    let mut summaries = Vec::new();
    for id in 1..=3 {
        let o = order(id).await;
        summaries.push(OrderSummary {
            id: o.id,
            customer: o.customer.clone(),
            total_cents: o.total_cents(),
            open: o.status == OrderStatus::Open,
        });
    }
    let list = OrderList { orders: summaries };
    assert_eq!(document(&t.render()), orders::order_list(&list));
    let (list_bytes, _) = bytes(&t);

    // The first detail page: the list's code shares little with it.
    t.handle().navigate("/orders/2").await;
    assert_eq!(document(&t.render()), orders::order_detail(&order(2).await));
    let (after_cold, _) = bytes(&t);
    let cold = after_cold - list_bytes;

    // The second: its code is all in the cache, so only the header and the props come.
    t.handle().navigate("/orders/1").await;
    assert_eq!(document(&t.render()), orders::order_detail(&order(1).await));
    let (after_warm, requests) = bytes(&t);
    let warm = after_warm - after_cold;
    eprintln!(
        "transfer: list {list_bytes} bytes, detail cold {cold} bytes, detail warm {warm} bytes"
    );
    assert!(warm * 2 < cold, "warm {warm} bytes, cold {cold} bytes");
    assert_eq!(requests, 3, "no symbol fetches");
}

/// Wraps the native fetcher, claiming a cache digest of its own on page requests: what a
/// client sends after its cache lost items the digest still lists.
struct ClaimingFetcher {
    claim: String,
}

impl Fetcher for ClaimingFetcher {
    fn fetch(&self, mut request: Request) -> LocalFuture<Result<Response, FetchError>> {
        for (name, value) in &mut request.headers {
            if name.eq_ignore_ascii_case(http::HEADER_CACHE) {
                *value = self.claim.clone();
            }
        }
        NativeFetcher::default().fetch(request)
    }
}

#[tokio::test]
async fn a_digest_false_positive_is_repaired_from_the_symbol_endpoint() {
    let running = Running::start(server()).await;
    let primer = runtime(Rc::new(NativeFetcher::default()));
    let tab = primer.open_tree_tab(&running.origin()).unwrap();
    tab.handle().navigate("/orders/1").await;
    let digest: CacheDigest = primer.cache(&running.origin()).borrow().digest();
    let held = primer.cache(&running.origin()).borrow().len();

    let rt = runtime(Rc::new(ClaimingFetcher {
        claim: digest.to_header(),
    }));
    let mut t = rt.open_tree_tab(&running.origin()).unwrap();
    t.handle().navigate("/orders/1").await;
    assert_eq!(document(&t.render()), orders::order_detail(&order(1).await));
    let (_, requests) = bytes(&t);
    assert_eq!(
        requests,
        1 + held as u64,
        "one page request, then one symbol request per item the digest falsely claimed"
    );
}

static RELEASE: tokio::sync::Notify = tokio::sync::Notify::const_new();
static STARTED: tokio::sync::Notify = tokio::sync::Notify::const_new();

fn detail_page() -> PageMeta {
    *rweb_example_orders::manifest()
        .pages()
        .iter()
        .find(|p| p.function == "order_detail")
        .unwrap()
}

fn held_load(params: RouteParams, wants: Wants) -> BoxFuture<Result<Loaded, LoadError>> {
    Box::pin(async move {
        STARTED.notify_one();
        RELEASE.notified().await;
        (detail_page().load)(params, wants).await
    })
}

#[tokio::test]
async fn the_code_compiles_while_the_loader_runs_and_a_late_response_is_dropped() {
    let held = PageMeta {
        load: held_load,
        ..detail_page()
    };
    let bundle = rweb_example_orders::bundle().unwrap().with_page(held);
    let running = Running::start(Server::new(bundle, ServerConfig::default())).await;
    let rt = runtime(Rc::new(NativeFetcher::default()));
    let mut t = rt.open_tree_tab(&running.origin()).unwrap();

    let handle = t.handle().clone();
    let mut nav = Box::pin(async move { handle.navigate("/orders/2").await });
    tokio::select! {
        biased;
        _ = &mut nav => panic!("the navigation finished while the loader was held"),
        _ = t.handle().wait_until(|s| s.name() == "awaiting-props") => {}
    }
    STARTED.notified().await;
    assert_eq!(
        t.handle().state_name(),
        "awaiting-props",
        "compiled, props still held"
    );

    // Another navigation starts; then the first one's props arrive, late.
    let list = t.handle().clone();
    let mut second = Box::pin(async move { list.navigate("/orders").await });
    tokio::select! {
        biased;
        _ = &mut second => {}
        _ = t.handle().wait_until(|s| s.name() == "never") => unreachable!(),
    }
    RELEASE.notify_one();
    nav.await;
    assert_eq!(document(&t.render()).title.as_deref(), Some("Orders"));
    let history: Vec<String> = t
        .handle()
        .borrow()
        .history()
        .0
        .iter()
        .map(|e| e.path.clone())
        .collect();
    assert_eq!(history, vec!["/orders".to_owned()]);
}

#[tokio::test]
async fn page_code_calls_both_server_functions_from_click_handlers() {
    let running = Running::start(server()).await;
    let rt = runtime(Rc::new(NativeFetcher::default()));
    let mut t = rt.open_tree_tab(&running.origin()).unwrap();
    t.handle().navigate("/orders/3/actions").await;
    assert_eq!(status(&mut t), "Order #3");

    click(&mut t, "refresh");
    assert!(t.run_tasks().await.is_empty());
    let o = order(3).await;
    assert_eq!(
        status(&mut t),
        format!(
            "Edsger: 2 for {}",
            rweb_example_orders::models::money(o.total_cents())
        )
    );

    // The write guard: the second click finds the first cancel in flight and does nothing.
    let (_, before) = bytes(&t);
    click(&mut t, "cancel");
    click(&mut t, "cancel");
    assert!(t.run_tasks().await.is_empty());
    let (_, after) = bytes(&t);
    assert_eq!(after - before, 1, "one cancel request");
    assert_eq!(status(&mut t), "Order #3 cancelled");
    assert_eq!(order(3).await.status, OrderStatus::Cancelled);

    // Cancelling again reaches the server's guard: its error is the function's `Err`.
    click(&mut t, "cancel");
    assert!(t.run_tasks().await.is_empty());
    let text = status(&mut t);
    assert!(text.contains("not open"), "{text}");
}

/// The next version's `Order`: it gained a note.
#[derive(Serialize, Deserialize)]
struct OrderV2 {
    id: u64,
    customer: String,
    status: OrderStatus,
    lines: Vec<OrderLine>,
    note: String,
}

fn load_order_v2(body: Vec<u8>, limits: DecodeLimits) -> BoxFuture<Result<Vec<u8>, HandlerError>> {
    Box::pin(async move {
        let (id,): (u64,) = rweb::__private::decode_args(&body, limits)?;
        let result = orders::load_order(id).await.map(|o| OrderV2 {
            id: o.id,
            customer: o.customer,
            status: o.status,
            lines: o.lines,
            note: "Leave it at the door".to_owned(),
        });
        rweb::__private::encode_result(&result)
    })
}

/// The app built from sources whose `Order` gained `note`, with a `load_order` that sends it.
fn v2_server() -> Server {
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
                handler: load_order_v2,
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

#[tokio::test]
async fn a_server_built_from_changed_types_upgrades_the_page_in_place() {
    let running = Running::start(server()).await;
    let rt = runtime(Rc::new(NativeFetcher::default()));
    let mut t = rt.open_tree_tab(&running.origin()).unwrap();
    // Order 2 has shipped: a cancel that reached the server would change nothing.
    t.handle().navigate("/orders/2/actions").await;
    click(&mut t, "refresh");
    assert!(t.run_tasks().await.is_empty());
    let loaded = status(&mut t);
    assert_eq!(loaded, "Grace: 1 for $39.99");
    let page = t.handle().borrow().state().shown().unwrap();
    let before = t.keyed_state(page, "actions").unwrap();
    assert!(!format!("{before:?}").contains("note"));

    running.swap(v2_server());
    let (_, requests_before) = bytes(&t);
    click(&mut t, "refresh");
    assert!(t.run_tasks().await.is_empty());
    let (_, requests_after) = bytes(&t);
    // The call (409 with the new code), then the call again with the new schema.
    assert_eq!(requests_after - requests_before, 2);
    let notices = t.handle().borrow_mut().take_notices();
    assert_eq!(notices, vec![Notice::Updated]);
    // The page kept running: same page, its keyed state carried over, and the order it holds
    // now has the new field.
    assert_eq!(t.handle().borrow().state().shown(), Some(page));
    assert_eq!(status(&mut t), loaded);
    let after = format!("{:?}", t.keyed_state(page, "actions").unwrap());
    assert!(after.contains("Leave it at the door"), "{after}");
    let models = t.handle().with_page(page, |tab| {
        tab.page(page)
            .unwrap()
            .program
            .modules
            .iter()
            .find(|m| m.name == "models")
            .unwrap()
            .source
            .clone()
    });
    assert!(models.contains("pub note: String"), "{models}");

    // The other function's stub still has the old schema: its conflict is not repeated (it
    // is not idempotent) and resolves to the error.
    let (_, requests_before) = bytes(&t);
    click(&mut t, "cancel");
    assert!(t.run_tasks().await.is_empty());
    let (_, requests_after) = bytes(&t);
    assert_eq!(requests_after - requests_before, 1);
    let text = status(&mut t);
    assert!(
        text.starts_with("Could not cancel: SchemaConflict"),
        "{text}"
    );
    let notices = t.handle().borrow_mut().take_notices();
    assert_eq!(
        notices,
        vec![
            Notice::Updated,
            Notice::UpdatedNotRetried {
                function: "orders::cancel_order".into()
            }
        ]
    );
}

#[tokio::test]
async fn the_long_handbook_page_renders_in_the_client() {
    let running = Running::start(server()).await;
    let rt = runtime(Rc::new(NativeFetcher::default()));
    let mut t = rt.open_tree_tab(&running.origin()).unwrap();
    t.handle().navigate("/handbook").await;
    let doc = document(&t.render());
    let expected = rweb_example_orders::article::handbook_page(
        &rweb_example_orders::article::handbook(25_000),
    );
    assert_eq!(doc, expected);
    let words: usize = rweb::doc::markdown::markdown(&doc)
        .split_whitespace()
        .count();
    assert!(words >= 25_000, "{words} words");
    assert!(doc.blocks.len() > 400, "{} blocks", doc.blocks.len());
}

#[tokio::test]
async fn the_showroom_scene_renders_in_the_client_and_its_models_load() {
    use rweb_3d::loader::{GltfLimits, ImageState, load};
    use rweb_3d::quota::GpuAccount;
    use rweb_3d::wgsl_guard::{ShaderPolicy, guard};

    let running = Running::start(server()).await;
    let rt = runtime(Rc::new(NativeFetcher::default()));
    let mut t = rt.open_tree_tab(&running.origin()).unwrap();
    t.handle().navigate("/showroom").await;
    let scene = match t.render() {
        View::Page {
            output: PageOutput::Scene(s),
            banner: None,
            ..
        } => s,
        other => panic!("not a clean scene page: {other:?}"),
    };
    // The sandboxed page builds what the page builds natively.
    assert_eq!(*scene, rweb_example_orders::showroom::showroom_page());
    assert_eq!(scene.models.len(), 6);
    let shader = scene.shader.as_ref().unwrap();
    let guarded = guard(&shader.source, &ShaderPolicy::DEFAULT).unwrap();
    assert!(guarded.reads_time());

    let ctx = t.handle().context();
    let account = GpuAccount::standalone(64 << 20);
    for src in ["/models/floor.glb", "/models/parcel.glb"] {
        let bytes = rweb_runtime::transport::fetch_asset(
            &NativeFetcher::default(),
            &ctx.origin,
            src,
            RuntimeLimits::DEFAULT.max_model_bytes,
            &ctx.stats,
        )
        .await
        .unwrap();
        let mut model = load(&bytes, &GltfLimits::DEFAULT, &account).unwrap();
        while model.decode_next_image(&GltfLimits::DEFAULT, &account) {}
        assert!(
            model
                .images
                .iter()
                .all(|i| matches!(i, ImageState::Decoded(_)))
        );
        assert_eq!(model.triangle_count(), 12);
    }
}
