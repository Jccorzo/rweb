//! Document and scene pages as data, against the example's server over loopback: for every such
//! page, what a runtime that draws data shows equals what the interpreted page shows from the
//! same loader result, and equals the page called natively; loading it makes one request, for
//! the page, and the runtime keeps no code and compiles nothing for it.

#[allow(dead_code)]
mod support;

use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use rweb::data::{DataKind, PageData};
use rweb_example_orders::models::{OrderList, OrderStatus, OrderSummary};
use rweb_example_orders::{article, orders, showroom};
use rweb_protocol::http::{self, DataKinds};
use rweb_runtime::native::NativeFetcher;
use rweb_runtime::tab::{PageOutput, View};
use rweb_runtime::tree::{TreeElement, TreeTab};
use support::{runtime, server};
use tower::ServiceExt;

/// One request as the server saw it.
#[derive(Clone, Debug)]
struct Seen {
    path: String,
    data: Option<String>,
}

/// The example's server on a loopback port, logging every request it answers.
struct Logged {
    addr: SocketAddr,
    log: Arc<Mutex<Vec<Seen>>>,
}

impl Logged {
    async fn start() -> Logged {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = rweb_example_orders::router(&server());
        let log = Arc::new(Mutex::new(Vec::new()));
        let shared = log.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let router = router.clone();
                let log = shared.clone();
                let service = hyper::service::service_fn(move |req: hyper::Request<Incoming>| {
                    log.lock().unwrap().push(Seen {
                        path: req.uri().path().to_owned(),
                        data: req
                            .headers()
                            .get(http::HEADER_DATA)
                            .map(|v| v.to_str().unwrap().to_owned()),
                    });
                    let router = router.clone();
                    async move { router.oneshot(req.map(axum::body::Body::new)).await }
                });
                tokio::spawn(
                    hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service),
                );
            }
        });
        Logged { addr, log }
    }

    fn origin(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn take(&self) -> Vec<Seen> {
        std::mem::take(&mut self.log.lock().unwrap())
    }
}

/// The page a tab shows, as a value.
fn shown(view: View<TreeElement>) -> PageData {
    match view {
        View::Page {
            output: PageOutput::Document(d),
            banner: None,
            ..
        } => PageData::Document(d),
        View::Page {
            output: PageOutput::Scene(s),
            banner: None,
            ..
        } => PageData::Scene(s),
        other => panic!("not a clean document or scene page: {other:?}"),
    }
}

/// The value each page gives when called natively on its loader's result.
async fn native(path: &str) -> PageData {
    match path {
        "/orders" => {
            let mut summaries = Vec::new();
            for id in [1, 2, 3, 42] {
                let o = orders::load_order(id).await.unwrap();
                summaries.push(OrderSummary {
                    id: o.id,
                    customer: o.customer.clone(),
                    total_cents: o.total_cents(),
                    open: o.status == OrderStatus::Open,
                });
            }
            PageData::Document(orders::order_list(&OrderList { orders: summaries }))
        }
        "/handbook" => PageData::Document(article::handbook_page(&article::handbook(25_000))),
        "/showroom" => PageData::Scene(Box::new(showroom::showroom_page())),
        _ => {
            let id = path.rsplit('/').next().unwrap().parse().unwrap();
            PageData::Document(orders::order_detail(&orders::load_order(id).await.unwrap()))
        }
    }
}

/// Every document and scene page of the example, by the path compared at.
const PAGES: [&str; 5] = [
    "/orders",
    "/orders/1",
    "/orders/2",
    "/handbook",
    "/showroom",
];

#[tokio::test]
async fn every_document_and_scene_page_shows_the_same_from_data_and_interpreted() {
    // A new document or scene page fails here until it is added.
    let routes: Vec<(&str, Option<DataKind>)> = rweb_example_orders::manifest()
        .pages()
        .iter()
        .filter(|p| p.data.is_some())
        .map(|p| (p.route, p.data))
        .collect();
    assert_eq!(
        routes,
        [
            ("/orders", Some(DataKind::Document)),
            ("/orders/{id}", Some(DataKind::Document)),
            ("/handbook", Some(DataKind::Document)),
            ("/showroom", Some(DataKind::Scene)),
        ]
    );

    let logged = Logged::start().await;
    let origin = logged.origin();
    let interpreted = runtime(Rc::new(NativeFetcher::default()));
    let from_data = runtime(Rc::new(NativeFetcher::default())).with_page_data(DataKinds::ALL);
    let mut old: TreeTab = interpreted.open_tree_tab(&origin).unwrap();
    let mut new: TreeTab = from_data.open_tree_tab(&origin).unwrap();
    for path in PAGES {
        old.handle().navigate(path).await;
        let was = shown(old.render());
        let before = logged.take();
        assert!(
            before.iter().all(|s| s.data.is_none()),
            "{path}: {before:?}"
        );

        new.handle().navigate(path).await;
        let view = new.render();
        let View::Page { page, .. } = &view else {
            panic!("{path}: {view:?}")
        };
        let page = *page;
        let is = shown(view);
        assert_eq!(is, was, "{path}: drawn from data and interpreted differ");
        assert_eq!(is, native(path).await, "{path}");

        // One request, for the page, saying the runtime draws data: no symbol fetch, no
        // module, nothing else.
        let seen = logged.take();
        assert_eq!(seen.len(), 1, "{path}: {seen:?}");
        assert_eq!(seen[0].path, path);
        assert_eq!(seen[0].data.as_deref(), Some("document, scene"));
        // The runtime kept the value and nothing to run: no loaded (compiled) page, no code
        // item in its cache.
        let tab = new.handle().borrow();
        assert!(tab.page(page).is_none(), "{path}: a compiled page");
        assert_eq!(tab.data_page(page).unwrap().data, is, "{path}");
        assert_eq!(tab.cache().borrow().len(), 0, "{path}: code was cached");
    }
    // The interactive page still comes with its code.
    new.handle().navigate("/orders/1/actions").await;
    assert!(matches!(
        new.render(),
        View::Page {
            output: PageOutput::Element(_),
            banner: None,
            ..
        }
    ));
    assert!(!new.handle().borrow().cache().borrow().is_empty());
}

#[tokio::test]
async fn a_repeat_load_of_a_data_page_asks_for_it_again_and_compiles_nothing() {
    let logged = Logged::start().await;
    let rt = runtime(Rc::new(NativeFetcher::default())).with_page_data(DataKinds::ALL);
    let mut t = rt.open_tree_tab(&logged.origin()).unwrap();
    for _ in 0..2 {
        t.handle().navigate("/orders/2").await;
        assert_eq!(shown(t.render()), native("/orders/2").await);
    }
    t.handle().reload().await;
    assert_eq!(shown(t.render()), native("/orders/2").await);
    let seen = logged.take();
    assert_eq!(
        seen.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(),
        ["/orders/2"; 3]
    );
    assert_eq!(t.handle().borrow().cache().borrow().len(), 0);
}

/// What a tab shows when its page failed.
fn failure(view: View<TreeElement>) -> String {
    match view {
        View::Error(e) => format!("{e:?}"),
        View::Page {
            banner: Some(e), ..
        } => format!("banner {e:?}"),
        other => panic!("not a failure: {other:?}"),
    }
}

#[tokio::test]
async fn a_page_that_does_not_load_ends_as_it_did() {
    let logged = Logged::start().await;
    let origin = logged.origin();
    let interpreted = runtime(Rc::new(NativeFetcher::default()));
    let from_data = runtime(Rc::new(NativeFetcher::default())).with_page_data(DataKinds::ALL);
    for path in ["/orders/99", "/orders/abc"] {
        let mut old = interpreted.open_tree_tab(&origin).unwrap();
        let mut new = from_data.open_tree_tab(&origin).unwrap();
        old.handle().navigate(path).await;
        new.handle().navigate(path).await;
        assert_eq!(
            new.handle().state_name(),
            old.handle().state_name(),
            "{path}"
        );
        assert_eq!(failure(new.render()), failure(old.render()), "{path}");
    }
}
