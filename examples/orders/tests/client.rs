//! The client runtime, as the browser makes it, against the example's server over loopback:
//! pages with data render from their data alone; a late response of an
//! older navigation is dropped; the actions page, as its guest module, calls its server
//! functions from click handlers, and the delivery form is typed in and submitted; a server built from changed types answers the guest's calls
//! `stale` and never runs them twice; the 3D showroom's scene is the one the page builds
//! natively, and its models load; the actions page compiled natively and run as its guest
//! produce the same trees.

// Only part of it is used here; the rest serves the other client tests.
#[allow(dead_code)]
mod support;

use std::rc::Rc;

use rweb::data::PageData;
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
use rweb_runtime::{TabHandle, View};
use rweb_server::http::{Server, ServerConfig};
use rweb_view::{Action, BatchKind, ControlValue, Limits};
use support::{
    On, Running, actions_guest, guest_click, guest_text, keyed, load_order_v2, page_on, runtime,
    server, server_with, v2_server, with_modules,
};

/// The example's order store is one per process, and these tests run at once: a test that
/// changes an order holds this while it does, and a test that reads every order holds it
/// while it compares, so the list never shows a cancel made between its load and its check.
static STORE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn document(view: &View) -> Document {
    match view {
        View::Page {
            data: PageData::Document(d),
            banner: None,
            ..
        } => d.clone(),
        other => panic!("not a clean document page: {other:?}"),
    }
}

async fn order(id: u64) -> Order {
    orders::load_order(id).await.unwrap()
}

fn bytes(t: &TabHandle) -> (u64, u64) {
    let stats = &t.context().stats;
    (stats.bytes_received(), stats.requests())
}

/// The requests `page` made.
fn requests(page: &GuestPage) -> u64 {
    page.context().stats.requests()
}

#[tokio::test]
async fn pages_render_the_server_data_alone() {
    let _store = STORE.lock().await;
    let running = Running::start(server()).await;
    let rt = runtime(Rc::new(NativeFetcher::default()));
    let t = rt.open_tab(&running.origin()).unwrap();

    t.navigate("/orders").await;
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
    assert_eq!(document(&t.view()), orders::order_list(&list));

    t.navigate("/orders/2").await;
    assert_eq!(document(&t.view()), orders::order_detail(&order(2).await));
    t.navigate("/orders/1").await;
    assert_eq!(document(&t.view()), orders::order_detail(&order(1).await));
    // One request per page: its data.
    let (_, requests) = bytes(&t);
    assert_eq!(requests, 3, "one request per page");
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
    let config = with_modules(ServerConfig::default(), &bundle);
    let running = Running::start(Server::new(bundle, config).unwrap()).await;
    let rt = runtime(Rc::new(NativeFetcher::default()));
    let t = rt.open_tab(&running.origin()).unwrap();

    // The detail page's loader is held: its data has not come.
    let handle = t.clone();
    let mut nav = Box::pin(async move { handle.navigate("/orders/2").await });
    tokio::select! {
        biased;
        _ = &mut nav => panic!("the navigation finished while the loader was held"),
        _ = STARTED.notified() => {}
    }

    // Another navigation starts and finishes.
    let list = t.clone();
    let mut second = Box::pin(async move { list.navigate("/orders").await });
    tokio::select! {
        biased;
        _ = &mut second => {}
        _ = t.wait_until(|s| s.name() == "never") => unreachable!(),
    }
    // Then the first one's data arrives, late.
    RELEASE.notify_one();
    nav.await;
    assert_eq!(document(&t.view()).title.as_deref(), Some("Orders"));
    let history: Vec<String> = t
        .borrow()
        .history()
        .0
        .iter()
        .map(|e| e.path.clone())
        .collect();
    assert_eq!(history, vec!["/orders".to_owned()]);
}

#[tokio::test]
async fn the_guest_calls_its_server_functions_from_click_handlers() {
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
async fn the_delivery_form_is_typed_in_checked_by_the_server_and_saved() {
    for on in On::BOTH {
        fills_and_saves(on).await;
    }
}

/// The delivery form filled in and saved, its logic running `on`.
async fn fills_and_saves(on: On) {
    let running = Running::start(server_with(on.config(ServerConfig::default()))).await;
    let network = Rc::new(NativeFetcher::default());
    let page = page_on(on, network, &running.origin(), "/orders/{id}/delivery", 1).await;
    let tree = page.tree();
    let at = |key: &str| keyed(&tree, key);
    let driver = page.driver();
    let edit = |key: &str, text: &str| {
        let node = at(key);
        driver
            .act(Action::Edit {
                node,
                text: text.to_owned(),
            })
            .unwrap()
    };

    // Submitted with nothing in it: the server names what is missing, and the page shows it.
    guest_click(&page, at("save")).await;
    assert_eq!(
        guest_text(&page, "outcome"),
        "Say who receives the order. Choose a delivery window."
    );

    // The recipient is reported when the field is left, the note only with the submit.
    let before = page.calls();
    driver.act(Action::Focus(at("recipient"))).unwrap();
    assert!(edit("recipient", "Ada"));
    assert!(edit("recipient", "Ada Lovelace"));
    page.settle().await;
    assert_eq!(page.calls(), before, "typing alone reached the page");
    driver.act(Action::Blur).unwrap();
    page.settle().await;
    assert_eq!(page.calls(), before + 1);
    assert!(edit("note", "Ring twice\nthen wait"));
    assert!(page.click(at("gift")));
    assert!(
        driver
            .act(Action::Choose {
                node: at("window"),
                value: "evening".to_owned(),
            })
            .unwrap()
    );

    // Enter in the recipient's field submits; the page's writes that follow keep what the
    // user entered.
    driver.act(Action::Focus(at("recipient"))).unwrap();
    assert!(driver.act(Action::Enter(at("recipient"))).unwrap());
    page.settle().await;
    assert_eq!(guest_text(&page, "outcome"), "Saved.");
    for (key, value) in [
        ("recipient", ControlValue::Text("Ada Lovelace".to_owned())),
        (
            "note",
            ControlValue::Text("Ring twice\nthen wait".to_owned()),
        ),
        ("gift", ControlValue::Checked(true)),
        ("window", ControlValue::Chosen(Some("evening".to_owned()))),
    ] {
        assert_eq!(driver.shown(at(key)), Some(value), "{key}");
    }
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
    let t = rt.open_tab(&running.origin()).unwrap();
    t.navigate("/handbook").await;
    let doc = document(&t.view());
    let expected = rweb_example_orders::article::handbook_page(
        &rweb_example_orders::article::handbook(25_000),
    );
    assert_eq!(doc, support::as_content(&expected));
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
    let t = rt.open_tab(&running.origin()).unwrap();
    t.navigate("/showroom").await;
    let scene = match t.view() {
        View::Page {
            data: PageData::Scene(s),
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

    let ctx = t.context();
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
