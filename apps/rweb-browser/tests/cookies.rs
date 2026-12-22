//! Cookies end to end: the orders example's real server on a loopback port, behind a gate that
//! answers `401` to any request without a session cookie, and browser tabs over the browser's
//! network thread with one cookie jar for the profile.
//!
//! `/login` sets an `HttpOnly; SameSite=Lax` session cookie and redirects to the order list:
//! the redirect hop that the network thread follows already carries it. A later navigation's
//! page request, the fetch of the page's guest module and the server function call its guest
//! makes all carry it too. Page code never holds it: no request the runtime makes has a
//! `Cookie` header and no response it receives has `Set-Cookie` (the jar, on the network
//! thread, does both), and devtools list the cookie without its value.

#[allow(dead_code)]
#[path = "../../../examples/orders/tests/support/mod.rs"]
mod support;

use std::cell::RefCell;
use std::future::Future;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use rweb_browser::devtools::Snapshot;
use rweb_browser::embedder::BrowserEmbedder;
use rweb_browser::net::ThreadedFetcher;
use rweb_browser::page::PageFrame;
use rweb_browser::tab::PageOutput;
use rweb_browser::tab::{BrowserTab, LoadState, Nav, PageView};
use rweb_protocol::http;
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::native::NativeConfig;
use rweb_runtime::transport::{FetchError, Fetcher, LocalFuture, Request, Response};
use rweb_runtime::{Runtime, RuntimeLimits};
use rweb_server::http::ServerConfig;
use tower::ServiceExt;

/// The session the server hands out.
const SESSION: &str = "session=s3cret";

/// Drives `f` on this thread, parking between wakes. The deadline is a deadlock guard only.
fn block_on<F: Future>(f: F) -> F::Output {
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut f = std::pin::pin!(f);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        assert!(
            Instant::now() < deadline,
            "deadlock guard: the server never answered"
        );
        std::thread::park_timeout(Duration::from_secs(1));
    }
}

/// One request as the server saw it: its path and its `Cookie` header.
#[derive(Clone, Debug)]
struct Seen {
    path: String,
    cookie: Option<String>,
}

/// What the gate shares with the test.
#[derive(Clone, Default)]
struct Gate {
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Gate {
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

struct Served {
    _rt: tokio::runtime::Runtime,
    origin: String,
}

/// The example's server behind the gate: `/login` sets the session and redirects to the order
/// list; every other request needs the session (`401` without it) and gets it
/// refreshed in its response.
fn serve(gate: Gate) -> Served {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let listener = rt
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    // The guest module only at its address, so a tab fetches it.
    let server = support::server_with(ServerConfig::default().with_module_in_stream_limit(0));
    let router = rweb_example_orders::router(&server);
    rt.spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (router, gate) = (router.clone(), gate.clone());
            let service = hyper::service::service_fn(move |req: hyper::Request<Incoming>| {
                let (router, gate) = (router.clone(), gate.clone());
                async move {
                    let cookie = req
                        .headers()
                        .get("cookie")
                        .map(|v| v.to_str().unwrap().to_owned());
                    let path = req.uri().path().to_owned();
                    gate.seen.lock().unwrap().push(Seen {
                        path: path.clone(),
                        cookie: cookie.clone(),
                    });
                    let set = format!("{SESSION}; HttpOnly; SameSite=Lax; Path=/");
                    if path == "/login" {
                        return Ok::<_, std::convert::Infallible>(
                            hyper::Response::builder()
                                .status(303)
                                .header("set-cookie", set)
                                .header("location", "/orders")
                                .body(axum::body::Body::empty())
                                .unwrap(),
                        );
                    }
                    if cookie.as_deref() != Some(SESSION) {
                        return Ok(hyper::Response::builder()
                            .status(401)
                            .body(axum::body::Body::from("sign in first"))
                            .unwrap());
                    }
                    let mut response = router
                        .oneshot(req.map(axum::body::Body::new))
                        .await
                        .unwrap();
                    response
                        .headers_mut()
                        .append("set-cookie", set.parse().unwrap());
                    Ok(response)
                }
            });
            tokio::spawn(
                hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service),
            );
        }
    });
    Served { _rt: rt, origin }
}

/// The header lists of each request or response, in order.
type HeaderLog = Rc<RefCell<Vec<Vec<(String, String)>>>>;

/// The browser's fetcher as the runtime sees it, recording each request's headers and each
/// response's headers on the runtime's side of the network thread.
struct Observed {
    inner: ThreadedFetcher,
    requests: HeaderLog,
    responses: HeaderLog,
}

impl Fetcher for Observed {
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
        self.requests.borrow_mut().push(request.headers.clone());
        let responses = self.responses.clone();
        let response = self.inner.fetch(request);
        Box::pin(async move {
            let response = response.await?;
            responses.borrow_mut().push(response.headers.clone());
            Ok(response)
        })
    }
}

/// Runs `nav` to its end, then the page's tasks (its guest's fetch, compile and start), as the
/// window does.
fn drive(tab: &mut BrowserTab, nav: Option<Nav>) {
    let nav = nav.expect("a navigation");
    let result = block_on(nav.future);
    assert!(tab.finished(nav.generation, result).taken());
    run_tasks(tab);
    let state = tab.load_state();
    assert!(matches!(state, LoadState::Ready { .. }), "{state:?}");
}

/// Runs the page's tasks until it has none.
fn run_tasks(tab: &mut BrowserTab) {
    while tab.has_tasks() {
        let tasks = tab.tasks();
        let result = block_on(tasks.future);
        assert!(tab.tasks_done(tasks.tab, result).is_none());
    }
}

fn element(tab: &mut BrowserTab) -> PageFrame {
    match tab.render() {
        PageView::Page {
            output: PageOutput::Element(root),
            banner: None,
            ..
        } => root,
        other => panic!("not a clean element page: {other:?}"),
    }
}

fn status(tab: &mut BrowserTab) -> String {
    element(tab).find("status").expect("a status").text()
}

/// A runtime as the browser makes it, with a guest engine of its own.
fn runtime(fetcher: Rc<dyn Fetcher>) -> Rc<Runtime> {
    Rc::new(
        rweb_browser::runtime(
            fetcher,
            Rc::new(BrowserEmbedder::new()),
            RuntimeLimits::DEFAULT,
            None,
        )
        .with_guest_engine(Rc::new(
            rweb_guest::WasmtimeEngine::with_time_held().unwrap(),
        )),
    )
}

#[test]
fn a_session_cookie_goes_with_every_request_and_never_reaches_the_page() {
    let gate = Gate::default();
    let served = serve(gate.clone());
    let jar = CookieJar::default();
    let observed = Rc::new(Observed {
        inner: ThreadedFetcher::native(NativeConfig::default(), jar.clone()).unwrap(),
        requests: Rc::default(),
        responses: Rc::default(),
    });

    // Signing in: the redirect hop the network thread follows already carries the cookie.
    let first = runtime(observed.clone());
    let mut tab = BrowserTab::new(first);
    let nav = tab.submit(&format!("{}/login", served.origin));
    drive(&mut tab, nav);
    let PageView::Page {
        output: PageOutput::Document(list),
        ..
    } = tab.render()
    else {
        panic!("the order list is a document")
    };
    assert!(list.title.unwrap_or_default().contains("Order"));
    let seen = gate.seen();
    assert_eq!(seen[0].path, "/login");
    assert_eq!(seen[0].cookie, None);
    assert_eq!(seen[1].path, "/orders");
    assert_eq!(seen[1].cookie.as_deref(), Some(SESSION));
    let nav = tab.follow_link("/orders/1/actions").ok();
    drive(&mut tab, nav);
    assert_eq!(status(&mut tab), "Order #1");

    // A cold runtime in the same profile (one jar), which holds no module: the next
    // navigation's page request and the module's fetch carry the cookie, and so does the
    // server function call a click makes.
    let second = runtime(observed.clone());
    let mut tab = BrowserTab::new(second);
    let before = gate.seen().len();
    let nav = tab.submit(&format!("{}/orders/1/actions", served.origin));
    drive(&mut tab, nav);
    assert_eq!(status(&mut tab), "Order #1");
    tab.render();
    let tasks = tab.click("refresh").unwrap();
    let result = block_on(tasks.future);
    assert!(tab.tasks_done(tasks.tab, result).is_none());
    run_tasks(&mut tab);
    let refreshed = status(&mut tab);
    assert!(
        refreshed.contains(" for ") && !refreshed.starts_with("Could not"),
        "{refreshed}"
    );
    let seen = &gate.seen()[before..];
    let page = seen
        .iter()
        .filter(|s| s.path == "/orders/1/actions")
        .count();
    let modules = seen
        .iter()
        .filter(|s| s.path.starts_with(http::GUEST_PATH_PREFIX))
        .count();
    let calls = seen
        .iter()
        .filter(|s| s.path.starts_with(http::RPC_PATH_PREFIX))
        .count();
    assert_eq!((page, modules, calls), (1, 1, 1), "{seen:?}");
    assert_eq!(page + modules + calls, seen.len(), "{seen:?}");
    for s in seen {
        assert_eq!(s.cookie.as_deref(), Some(SESSION), "{}", s.path);
    }

    // The runtime, and so page code, never holds the cookie: it sent no `Cookie` header and
    // received no `Set-Cookie` (every authenticated response set one).
    let headers = |list: &HeaderLog, name: &str| {
        list.borrow()
            .iter()
            .flatten()
            .filter(|(n, _)| n.eq_ignore_ascii_case(name))
            .count()
    };
    assert!(observed.responses.borrow().len() >= 3);
    assert_eq!(headers(&observed.requests, "cookie"), 0);
    assert_eq!(headers(&observed.responses, "set-cookie"), 0);

    // Devtools list it for the page's host, without its value.
    let snapshot = Snapshot::of(&tab).with_cookies(&jar);
    assert_eq!(
        snapshot.cookie_lines(),
        ["session (value hidden)  host-only  path=/  HttpOnly  SameSite=Lax  session"]
    );
    assert!(!format!("{snapshot:?}").contains("s3cret"));
}
