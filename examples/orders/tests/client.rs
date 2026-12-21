//! The client runtime, as the browser makes it, against the example's server over loopback:
//! pages with data render from their data alone, with no code fetched; a late response of an
//! older navigation is dropped; the interactive page, as its guest module, calls both server
//! functions from click handlers; a server built from changed types answers the guest's calls
//! `stale` and never runs them twice; the 3D showroom's scene is the one the page builds
//! natively, and its models load; the actions page compiled natively and run as its guest
//! produce the same trees.

mod support;

use std::rc::Rc;

use rweb::doc::Document;
use rweb::meta::{BoxFuture, LoadError, Loaded, PageMeta, Wants};
use rweb::ui::{App, Window};
use rweb::view::NativeView;
use rweb_example_orders::models::{Order, OrderList, OrderStatus, OrderSummary};
use rweb_example_orders::orders;
use rweb_protocol::route::RouteParams;
use rweb_runtime::RuntimeLimits;
use rweb_runtime::guest::GuestPage;
use rweb_runtime::native::NativeFetcher;
use rweb_runtime::tab::{PageOutput, View};
use rweb_runtime::tree::{TreeElement, TreeTab};
use rweb_server::http::{Server, ServerConfig};
use rweb_view::{BatchKind, Limits};
use support::{
    Running, actions_guest, guest_click, guest_text, keyed, load_order_v2, runtime, server,
    v2_server, with_module,
};

/// The example's order store is one per process, and these tests run at once: a test that
/// changes an order holds this while it does, and a test that reads every order holds it
/// while it compares, so the list never shows a cancel made between its load and its check.
static STORE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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

async fn order(id: u64) -> Order {
    orders::load_order(id).await.unwrap()
}

fn bytes(t: &TreeTab) -> (u64, u64) {
    let stats = &t.handle().context().stats;
    (stats.bytes_received(), stats.requests())
}

/// The requests `page` made.
fn requests(page: &GuestPage) -> u64 {
    page.context().stats.requests()
}

#[tokio::test]
async fn pages_render_the_server_data_alone_with_no_code_fetched() {
    let _store = STORE.lock().await;
    let running = Running::start(server()).await;
    let rt = runtime(Rc::new(NativeFetcher::default()));
    let mut t = rt.open_tree_tab(&running.origin()).unwrap();

    t.handle().navigate("/orders").await;
    let mut summaries = Vec::new();
    for id in [1, 2, 3, 42] {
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

    t.handle().navigate("/orders/2").await;
    assert_eq!(document(&t.render()), orders::order_detail(&order(2).await));
    t.handle().navigate("/orders/1").await;
    assert_eq!(document(&t.render()), orders::order_detail(&order(1).await));
    // One request per page: its data. No code is asked for, and none is held.
    let (_, requests) = bytes(&t);
    assert_eq!(requests, 3, "one request per page");
    let memory = t.handle().borrow().memory();
    assert_eq!((memory.code, memory.cache), (0, 0), "no code held");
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
async fn a_late_response_of_an_older_navigation_is_dropped() {
    let held = PageMeta {
        load: held_load,
        ..detail_page()
    };
    let bundle = rweb_example_orders::bundle().unwrap().with_page(held);
    let config = with_module(ServerConfig::default(), &bundle);
    let running = Running::start(Server::new(bundle, config).unwrap()).await;
    let rt = runtime(Rc::new(NativeFetcher::default()));
    let mut t = rt.open_tree_tab(&running.origin()).unwrap();

    // The detail page's loader is held: its data has not come.
    let handle = t.handle().clone();
    let mut nav = Box::pin(async move { handle.navigate("/orders/2").await });
    tokio::select! {
        biased;
        _ = &mut nav => panic!("the navigation finished while the loader was held"),
        _ = STARTED.notified() => {}
    }

    // Another navigation starts and finishes.
    let list = t.handle().clone();
    let mut second = Box::pin(async move { list.navigate("/orders").await });
    tokio::select! {
        biased;
        _ = &mut second => {}
        _ = t.handle().wait_until(|s| s.name() == "never") => unreachable!(),
    }
    // Then the first one's data arrives, late.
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
async fn the_guest_calls_both_server_functions_from_click_handlers() {
    let _store = STORE.lock().await;
    let running = Running::start(server()).await;
    let rt = runtime(Rc::new(NativeFetcher::default()));
    let page = actions_guest(&rt, &running.origin(), 3).await;
    assert_eq!(guest_text(&page, "status"), "Order #3");

    let tree = page.tree();
    let (refresh, cancel) = (keyed(&tree, "refresh"), keyed(&tree, "cancel"));
    guest_click(&page, refresh).await;
    let o = order(3).await;
    assert_eq!(
        guest_text(&page, "status"),
        format!(
            "Edsger: 2 for {}",
            rweb_example_orders::models::money(o.total_cents())
        )
    );

    // The write guard: the second click finds the first cancel in flight and does nothing.
    let before = requests(&page);
    assert!(page.click(cancel));
    assert!(page.click(cancel));
    page.settle().await;
    assert_eq!(requests(&page) - before, 1, "one cancel request");
    assert_eq!(guest_text(&page, "status"), "Order #3 cancelled");
    assert_eq!(order(3).await.status, OrderStatus::Cancelled);

    // Cancelling again reaches the server's guard: its error is the function's `Err`.
    guest_click(&page, cancel).await;
    let text = guest_text(&page, "status");
    assert!(text.contains("not open"), "{text}");
    assert_eq!(page.stale_answers(), 0);
}

#[tokio::test]
async fn a_server_built_from_changed_types_answers_the_guest_stale_and_nothing_runs_twice() {
    let running = Running::start(server()).await;
    let rt = runtime(Rc::new(NativeFetcher::default()));
    // Order 2 has shipped: a cancel that reached the server would change nothing.
    let page = actions_guest(&rt, &running.origin(), 2).await;
    let tree = page.tree();
    let (refresh, cancel) = (keyed(&tree, "refresh"), keyed(&tree, "cancel"));
    guest_click(&page, refresh).await;
    assert_eq!(guest_text(&page, "status"), "Grace: 1 for $39.99");

    // The server is updated under the page: each call is answered `stale` (409), once, and
    // never sent again with another schema. Reloading the page is the browser's move.
    running.swap(v2_server(load_order_v2));
    for (n, node) in [(1, refresh), (2, cancel)] {
        let before = requests(&page);
        guest_click(&page, node).await;
        assert_eq!(requests(&page) - before, 1, "one request, not retried");
        assert_eq!(page.stale_answers(), n);
    }
    let text = guest_text(&page, "status");
    assert!(text.contains("SchemaConflict"), "{text}");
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

#[tokio::test]
async fn the_actions_page_gives_the_same_trees_natively_and_as_its_guest() {
    let _store = STORE.lock().await;
    let running = Running::start(server()).await;
    let rt = runtime(Rc::new(NativeFetcher::default()));
    let page = actions_guest(&rt, &running.origin(), 1).await;

    // Natively.
    let (mut window, mut cx) = (Window::new(), App::new());
    let mut native = NativeView::new(Limits::DEFAULT);
    let produced = native
        .render(&orders::order_actions(1, &mut window, &mut cx))
        .unwrap();
    assert_eq!(produced.kind, BatchKind::Snapshot);
    assert_eq!(
        produced.encode(),
        page.tree().snapshot(),
        "the first frames differ:\nnative\n{}\nguest\n{}",
        native.tree().dump(),
        page.tree().dump()
    );

    // The same click on both: a refresh, which loads the order and shows it.
    let refresh = keyed(&page.tree(), "refresh");
    assert_eq!(keyed(native.tree(), "refresh"), refresh);
    guest_click(&page, refresh).await;
    native.click(refresh, &mut window, &mut cx).unwrap();
    for task in cx.take_spawned() {
        task.await;
    }
    let patch = native
        .render(&orders::order_actions(1, &mut window, &mut cx))
        .unwrap();
    assert_eq!(patch.kind, BatchKind::Patch);
    assert_eq!(
        native.tree().snapshot(),
        page.tree().snapshot(),
        "the trees differ:\nnative\n{}\nguest\n{}",
        native.tree().dump(),
        page.tree().dump()
    );
    assert!(page.tree().dump().contains("Ada"), "{}", page.tree().dump());
}
