//! Document and scene pages as data, against the example's server over loopback: for every such
//! page, what the runtime shows equals the page called natively on the same loader result (a
//! document as its content says it), and loading it makes one request, for the page. A page that
//! does not load ends as a failure the reader can tell.

#[allow(dead_code)]
mod support;

use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use rweb::data::{DataKind, PageData};
use rweb::scene::wire;
use rweb_3d::draw::CleanScene;
use rweb_example_orders::archive::{ArchivePage, Archived, PER_PAGE};
use rweb_example_orders::models::{OrderList, OrderStatus, OrderSummary};
use rweb_example_orders::{archive, article, orders, showroom};
use rweb_protocol::http;
use rweb_runtime::native::NativeFetcher;
use rweb_runtime::tab::{NoGuest, TabError, TabState, View};
use support::{as_content, runtime, server, without_written_scenes};
use tower::ServiceExt;

/// One request as the server saw it.
#[derive(Clone, Debug)]
struct Seen {
    path: String,
    mode: Option<String>,
    accept: Option<String>,
}

/// The page builds its scene as it always did; the bytes are for a client that reads that form.
#[test]
fn the_showroom_s_scene_has_a_form_that_any_language_can_write() {
    let scene = showroom::showroom_page();
    let bytes = wire::encode(&scene).unwrap();
    assert_eq!(wire::decode(&bytes).unwrap(), scene);
}

/// The example's server on a loopback port, logging every request it answers.
struct Logged {
    addr: SocketAddr,
    log: Arc<Mutex<Vec<Seen>>>,
}

impl Logged {
    async fn start() -> Logged {
        Self::serving(rweb_example_orders::router(&server())).await
    }

    async fn serving(router: axum::Router) -> Logged {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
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
                    let header = |name| {
                        let value = req.headers().get(name)?;
                        Some(value.to_str().unwrap().to_owned())
                    };
                    log.lock().unwrap().push(Seen {
                        path: req.uri().path().to_owned(),
                        mode: header(http::HEADER_MODE),
                        accept: header("accept"),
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
fn shown(view: View) -> PageData {
    match view {
        View::Page {
            data, banner: None, ..
        } => data,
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
        "/archive/9" => PageData::Document(archive::archived_order(&Archived::new(9))),
        "/archive/pages/2" => PageData::Document(archive::archive_page(&ArchivePage {
            page: 2,
            orders: (PER_PAGE..2 * PER_PAGE).map(Archived::at).collect(),
        })),
        _ => {
            let id = path.rsplit('/').next().unwrap().parse().unwrap();
            PageData::Document(orders::order_detail(&orders::load_order(id).await.unwrap()))
        }
    }
}

/// Every document and scene page of the example, by the path compared at.
const PAGES: [&str; 7] = [
    "/orders",
    "/orders/1",
    "/orders/2",
    "/archive/9",
    "/archive/pages/2",
    "/handbook",
    "/showroom",
];

#[tokio::test]
async fn every_document_and_scene_page_shows_from_data_what_it_shows_natively() {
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
            ("/archive/{number}", Some(DataKind::Document)),
            ("/archive/pages/{page}", Some(DataKind::Document)),
            ("/handbook", Some(DataKind::Document)),
            ("/showroom", Some(DataKind::Scene)),
        ]
    );

    let logged = Logged::start().await;
    let origin = logged.origin();
    let from_data = runtime(Rc::new(NativeFetcher::default()));
    let new = from_data.open_tab(&origin).unwrap();
    for path in PAGES {
        new.navigate(path).await;
        let view = new.view();
        let View::Page { page, .. } = &view else {
            panic!("{path}: {view:?}")
        };
        let page = *page;
        let is = shown(view);
        let native = match native(path).await {
            PageData::Document(d) => PageData::Document(as_content(&d)),
            scene => scene,
        };
        assert_eq!(is, native, "{path}");

        // One request, for the page: no module, nothing else.
        let seen = logged.take();
        assert_eq!(seen.len(), 1, "{path}: {seen:?}");
        assert_eq!(seen[0].path, path);
        assert_eq!(seen[0].mode.as_deref(), Some("full"));
        // The runtime kept the value as it came.
        let tab = new.borrow();
        assert_eq!(tab.data_page(page).unwrap().data, is, "{path}");
    }
    // The interactive page runs only as its guest: this runtime has no engine for it, so it
    // fails.
    new.navigate("/orders/1/actions").await;
    assert_eq!(new.state_name(), "failed");
    assert!(
        matches!(
            new.borrow().state(),
            TabState::Failed {
                error: TabError::NoGuest(NoGuest::NoEngine),
                ..
            }
        ),
        "{:?}",
        new.borrow().state()
    );
}

#[tokio::test]
async fn what_is_drawn_of_the_showroom_is_the_same_in_either_form() {
    let scene = showroom::showroom_page();
    let value = PageData::Scene(Box::new(scene.clone())).encode().unwrap();
    let written = wire::encode(&scene).unwrap();
    assert_ne!(value.len(), written.len(), "the size tells the forms apart");
    let router = rweb_example_orders::router(&server());
    let older = without_written_scenes(router.clone());
    let mut drawn = Vec::new();
    for (router, came) in [(router, written.len()), (older, value.len())] {
        let logged = Logged::serving(router).await;
        let rt = runtime(Rc::new(NativeFetcher::default()));
        let t = rt.open_tab(&logged.origin()).unwrap();
        t.navigate("/showroom").await;
        // The client says the same to both.
        let seen = logged.take();
        assert_eq!(seen.len(), 1, "{seen:?}");
        let accept = seen[0].accept.as_deref();
        assert_eq!(http::asked_scene(accept), Some(wire::FORMAT_VERSION));
        let view = t.view();
        let View::Page { page, .. } = &view else {
            panic!("{view:?}")
        };
        assert_eq!(t.borrow().data_page(*page).unwrap().bytes, came);
        let PageData::Scene(shown) = shown(view) else {
            panic!("not a scene")
        };
        assert_eq!(*shown, scene);
        drawn.push(CleanScene::new(&shown));
    }
    // The scene the renderer starts from, with nothing in it mended or left out.
    assert_eq!(drawn[0], drawn[1]);
    assert_eq!(drawn[0], CleanScene::new(&scene));
    assert_eq!(drawn[0].warnings, Vec::<String>::new());
    assert_eq!(drawn[0].models.len(), 6);
    assert!(drawn[0].shader.is_some());
}

#[tokio::test]
async fn a_repeat_load_of_a_data_page_asks_for_it_again() {
    let logged = Logged::start().await;
    let rt = runtime(Rc::new(NativeFetcher::default()));
    let t = rt.open_tab(&logged.origin()).unwrap();
    for _ in 0..2 {
        t.navigate("/orders/2").await;
        assert_eq!(shown(t.view()), native("/orders/2").await);
    }
    t.reload().await;
    assert_eq!(shown(t.view()), native("/orders/2").await);
    let seen = logged.take();
    assert_eq!(
        seen.iter().map(|s| s.path.as_str()).collect::<Vec<_>>(),
        ["/orders/2"; 3]
    );
}

/// What a tab shows when its page failed.
fn failure(view: View) -> String {
    match view {
        View::Error(e) => format!("{e:?}"),
        View::Page {
            banner: Some(e), ..
        } => format!("banner {e:?}"),
        other => panic!("not a failure: {other:?}"),
    }
}

#[tokio::test]
async fn a_page_that_does_not_load_ends_as_a_failure() {
    let logged = Logged::start().await;
    let origin = logged.origin();
    let from_data = runtime(Rc::new(NativeFetcher::default()));
    for (path, says) in [("/orders/99", "404"), ("/orders/abc", "404")] {
        let new = from_data.open_tab(&origin).unwrap();
        new.navigate(path).await;
        assert_eq!(new.state_name(), "failed", "{path}");
        let text = failure(new.view());
        assert!(text.contains(says), "{path}: {text}");
    }
}
