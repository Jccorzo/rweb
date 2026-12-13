//! Small HTTP sites for the browser's end-to-end tests: a server on a loopback port whose
//! routes a test writes as functions of the request, a log of every request it received (path,
//! `Cookie` and `Accept` headers), and builders for the answers (rweb frames, HTML, redirects,
//! `Set-Cookie`).
//!
//! A site is reached by the host name it was started with: `127.0.0.1` or `localhost` (both
//! loopback, so plain HTTP is allowed), which are two different hosts for cookies and two
//! different sites, while each port is its own origin.

#![allow(dead_code)]

#[path = "../../../../crates/rweb-runtime/tests/support/mod.rs"]
pub mod frames;

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use rweb_protocol::http;

/// Drives `f` on this thread, parking between wakes. The deadline is a deadlock guard only.
pub fn block_on<F: Future>(f: F) -> F::Output {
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

/// One request as a site saw it.
#[derive(Clone, Debug)]
pub struct Seen {
    /// The path and query.
    pub target: String,
    /// The `Cookie` header.
    pub cookie: Option<String>,
    /// The `Accept` header.
    pub accept: Option<String>,
}

impl Seen {
    /// The path without the query.
    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or("")
    }

    /// Whether the `Cookie` header carries a cookie named `name`.
    pub fn has_cookie(&self, name: &str) -> bool {
        self.cookie.as_deref().is_some_and(|c| {
            c.split(';')
                .any(|pair| pair.trim().split('=').next() == Some(name))
        })
    }

    /// Whether the Rust engine sent it (it asks for frames).
    pub fn by_rust_engine(&self) -> bool {
        self.accept
            .as_deref()
            .is_some_and(|a| a.contains(http::MEDIA_FRAME))
    }
}

/// An answer.
#[derive(Clone, Debug)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Reply {
    /// A `200` frame stream.
    pub fn frames(bytes: Vec<u8>) -> Self {
        Self {
            status: 200,
            headers: vec![("content-type".into(), http::MEDIA_FRAME.into())],
            body: bytes,
        }
    }

    /// A `200` HTML page.
    pub fn html(text: &str) -> Self {
        Self {
            status: 200,
            headers: vec![("content-type".into(), "text/html; charset=utf-8".into())],
            body: text.as_bytes().to_vec(),
        }
    }

    /// An HTML page that moves on to `next` by itself (a `<meta http-equiv="refresh">`, what
    /// the test web surface follows).
    pub fn html_moving_on(title: &str, next: &str) -> Self {
        Self::html(&format!(
            "<!doctype html><html><head><title>{title}</title>\
             <meta http-equiv=\"refresh\" content=\"0; url={next}\"></head>\
             <body><p>{title}</p></body></html>"
        ))
    }

    /// An HTML page whose own script moves it on to `next` (`location.assign`), once the
    /// page's `gate` path on its site answers `go`: the script asks it again until then, so
    /// a test holds the page on screen as long as it needs to and then lets it go, with no
    /// clock in the test. After its second animation frame it asks `<gate>?painted` once (a
    /// page draws frames only while it is shown). What a real web view runs.
    pub fn html_moving_on_by_script(title: &str, heading: &str, next: &str, gate: &str) -> Self {
        Self::html(&format!(
            "<!doctype html><html><head><title>{title}</title>\
             <style>body{{font:16px -apple-system,sans-serif;margin:32px;color:#18181b}}\
             .card{{border:1px solid #d4d4d8;border-radius:8px;padding:24px;max-width:360px}}\
             </style></head>\
             <body><div class=card><h1>{heading}</h1>\
             <p id=state>Waiting to continue to the app.</p></div>\
             <script>\
             function ask() {{\
               fetch('{gate}', {{cache: 'no-store'}})\
                 .then(function (r) {{ return r.text(); }})\
                 .then(function (t) {{\
                   if (t === 'go') {{\
                     document.getElementById('state').textContent = 'Continuing.';\
                     location.assign('{next}');\
                   }} else {{ setTimeout(ask, 50); }}\
                 }}, function () {{ setTimeout(ask, 50); }});\
             }}\
             ask();\
             requestAnimationFrame(function () {{ requestAnimationFrame(function () {{\
               fetch('{gate}?painted', {{cache: 'no-store'}});\
             }}); }});\
             </script></body></html>"
        ))
    }

    /// A `200` plain text answer.
    pub fn text(text: &str) -> Self {
        Self {
            status: 200,
            headers: vec![
                ("content-type".into(), "text/plain".into()),
                ("cache-control".into(), "no-store".into()),
            ],
            body: text.as_bytes().to_vec(),
        }
    }

    /// A redirect to `location`.
    pub fn redirect(status: u16, location: &str) -> Self {
        Self {
            status,
            headers: vec![("location".into(), location.into())],
            body: Vec::new(),
        }
    }

    /// A `404`.
    pub fn not_found() -> Self {
        Self {
            status: 404,
            headers: vec![("content-type".into(), "text/plain".into())],
            body: b"not found".to_vec(),
        }
    }

    /// The same answer, setting a cookie.
    pub fn set_cookie(mut self, value: &str) -> Self {
        self.headers.push(("set-cookie".into(), value.into()));
        self
    }
}

type Route = Arc<dyn Fn(&Seen) -> Reply + Send + Sync>;

/// A site on a loopback port. Dropping it stops it.
pub struct Site {
    _rt: tokio::runtime::Runtime,
    /// `http://<host>:<port>`.
    pub origin: String,
    log: Arc<Mutex<Vec<Seen>>>,
    routes: Arc<Mutex<HashMap<String, Route>>>,
}

impl Site {
    /// A site listening on `127.0.0.1`, reached as `http://<host>:<port>` (`host` is
    /// `127.0.0.1` or `localhost`). Paths without a route answer `404`.
    pub fn start(host: &str) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let listener = rt
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let log: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let routes: Arc<Mutex<HashMap<String, Route>>> = Arc::default();
        let (l, r) = (log.clone(), routes.clone());
        rt.spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (log, routes) = (l.clone(), r.clone());
                let service = hyper::service::service_fn(move |req: hyper::Request<Incoming>| {
                    let header = |name: &str| {
                        req.headers()
                            .get(name)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_owned)
                    };
                    let seen = Seen {
                        target: req
                            .uri()
                            .path_and_query()
                            .map_or("/".to_owned(), |p| p.as_str().to_owned()),
                        cookie: header("cookie"),
                        accept: header("accept"),
                    };
                    log.lock().unwrap().push(seen.clone());
                    let route = routes.lock().unwrap().get(seen.path()).cloned();
                    let reply = route.map_or_else(Reply::not_found, |r| r(&seen));
                    async move {
                        let mut b = hyper::Response::builder().status(reply.status);
                        for (n, v) in &reply.headers {
                            b = b.header(n, v);
                        }
                        Ok::<_, std::convert::Infallible>(
                            b.body(axum::body::Body::from(reply.body)).unwrap(),
                        )
                    }
                });
                tokio::spawn(
                    hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service),
                );
            }
        });
        Self {
            _rt: rt,
            origin: format!("http://{host}:{port}"),
            log,
            routes,
        }
    }

    /// Answers `path` (without query) with `route`.
    pub fn route(&self, path: &str, route: impl Fn(&Seen) -> Reply + Send + Sync + 'static) {
        self.routes
            .lock()
            .unwrap()
            .insert(path.to_owned(), Arc::new(route));
    }

    /// Answers `path` with the same `reply` every time.
    pub fn answer(&self, path: &str, reply: Reply) {
        self.route(path, move |_| reply.clone());
    }

    /// `origin` + `target`.
    pub fn url(&self, target: &str) -> String {
        format!("{}{target}", self.origin)
    }

    /// Every request so far, oldest first.
    pub fn seen(&self) -> Vec<Seen> {
        self.log.lock().unwrap().clone()
    }

    /// The requests for `path` (without query).
    pub fn seen_at(&self, path: &str) -> Vec<Seen> {
        self.seen()
            .into_iter()
            .filter(|s| s.path() == path)
            .collect()
    }
}

/// A document page for route `target` titled `title`, linking to each of `links`.
pub fn document(target: &str, title: &str, links: &[&str]) -> Vec<u8> {
    let spans: Vec<String> = links
        .iter()
        .map(|l| format!("InlineSpan::link(\"{l}\", \"{l}\")"))
        .collect();
    let source = format!(
        "use rweb::prelude::*;
pub fn page() -> Document {{
    Document::new()
        .title(\"{title}\")
        .block(DocBlock::paragraph([InlineSpan::text(\"see \"), {}]))
}}",
        if spans.is_empty() {
            "InlineSpan::text(\"nothing\")".to_owned()
        } else {
            spans.join(", ")
        }
    );
    frames::PageSpec::page(target, ("m", "page"), &[("m", &source)])
        .props(vec![])
        .encode()
        .all()
}

/// A document page for route `target` (with one `{id}` value) titled `Order <id>`, linking to
/// `next` relative to the page.
pub fn order_page(target: &str, next: &str) -> Vec<u8> {
    let source = format!(
        "use rweb::prelude::*;
pub fn page(id: u64) -> Document {{
    Document::new()
        .title(format!(\"Order {{}}\", id))
        .block(DocBlock::paragraph([InlineSpan::link(\"{next}\", \"next\")]))
}}"
    );
    frames::PageSpec::page(target, ("m", "page"), &[("m", &source)])
        .props(vec![])
        .encode()
        .all()
}

/// A document page for route `target` whose props name the signed-in user: titled
/// `Signed in as <user>`.
pub fn signed_in_page(target: &str, user: &str) -> Vec<u8> {
    let source = "use rweb::prelude::*;
pub struct Session { pub user: String }
// item
pub fn page(session: &Session) -> Document {
    Document::new()
        .title(format!(\"Signed in as {}\", session.user))
        .block(DocBlock::paragraph([InlineSpan::text(format!(\"Signed in as {}\", session.user))]))
}";
    #[derive(serde::Serialize)]
    struct Session {
        user: String,
    }
    frames::PageSpec::page(target, ("m", "page"), &[("m", source)])
        .props(
            postcard::to_allocvec(&Session {
                user: user.to_owned(),
            })
            .unwrap(),
        )
        .encode()
        .all()
}

// --- A browser over these sites -------------------------------------------------------------

use std::rc::Rc;

use rweb_browser::embedder::{BrowserEmbedder, ServiceRequest};
use rweb_browser::net::ThreadedFetcher;
use rweb_browser::tab::{BrowserTab, Finished, LoadState, Nav};
use rweb_browser::tabs::Tabs;
use rweb_browser::web::{SurfaceMaker, WebProfile, WebSurfaces};
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::native::NativeConfig;
use rweb_runtime::{Runtime, RuntimeLimits};
use rweb_webview::WebFallbackMode;
use rweb_webview::scripted::ScriptedFactory;

/// What a browser window holds for its tabs, over real HTTP: the profile's jar (applied by
/// the network thread), one embedder, the web profile and the window's surfaces.
pub struct Browser {
    /// The profile's cookies.
    pub jar: CookieJar,
    /// The embedder (queues addresses for the system browser).
    pub embedder: Rc<BrowserEmbedder>,
    /// The policy and the known Rust origins.
    pub profile: Rc<WebProfile>,
    /// The window's surfaces.
    pub web: Rc<WebSurfaces>,
    /// The runtime.
    pub runtime: Rc<Runtime>,
}

impl Browser {
    /// The unrestricted policy with scripted surfaces made by `factory`.
    pub fn scripted(factory: &ScriptedFactory) -> Self {
        Self::new(
            WebFallbackMode::UnrestrictedPublic,
            &[],
            Some(factory.clone()),
            8,
            false,
        )
    }

    /// A browser under `mode` (with `native` origins known from the start), making surfaces
    /// with `maker` (none: no web view), keeping at most `cap` hidden surfaces live.
    pub fn new(
        mode: WebFallbackMode,
        native: &[&str],
        maker: Option<impl SurfaceMaker + 'static>,
        cap: usize,
        ephemeral: bool,
    ) -> Self {
        let jar = CookieJar::default();
        let embedder = Rc::new(BrowserEmbedder::new());
        let fetcher = ThreadedFetcher::native(NativeConfig::default(), jar.clone()).unwrap();
        let runtime = Rc::new(rweb_browser::runtime(
            Rc::new(fetcher),
            embedder.clone(),
            RuntimeLimits::DEFAULT,
            None,
        ));
        let profile = Rc::new(
            WebProfile::new(mode, native, jar.clone())
                .unwrap()
                .ephemeral(ephemeral),
        );
        let mut web = WebSurfaces::new(profile.clone(), embedder.clone());
        if let Some(maker) = maker {
            web = web.with_backend_and_cap(maker, cap);
        }
        Self {
            jar,
            embedder,
            profile,
            web: Rc::new(web),
            runtime,
        }
    }

    /// A tab, in front.
    pub fn tab(&self) -> BrowserTab {
        let tab = BrowserTab::with_web(self.runtime.clone(), self.web.clone());
        self.web.set_active(Some(tab.web_key()));
        tab
    }

    /// A tab list.
    pub fn tabs(&self) -> Tabs {
        Tabs::with_web(self.runtime.clone(), self.web.clone())
    }

    /// The addresses queued for the system browser since the last call.
    pub fn opened_outside(&self) -> Vec<String> {
        self.embedder
            .take_requests()
            .into_iter()
            .filter_map(|r| match r {
                ServiceRequest::OpenExternally(url) => Some(url),
                _ => None,
            })
            .collect()
    }
}

/// Runs `nav` and every navigation it continues as (redirects to other origins, the page to
/// go back to) to the end; how many ran. Panics if one was overtaken.
pub fn settle(tab: &mut BrowserTab, nav: Nav) -> usize {
    let mut next = Some(nav);
    let mut ran = 0;
    while let Some(nav) = next.take() {
        ran += 1;
        let result = block_on(nav.future);
        match tab.finished(nav.generation, result) {
            Finished::Overtaken => panic!("an overtaken navigation"),
            Finished::Taken => {}
            Finished::Continue(n) => next = Some(n),
        }
    }
    ran
}

/// Starts a navigation with `f`, settles it, and returns the load state.
pub fn visit(tab: &mut BrowserTab, f: impl FnOnce(&mut BrowserTab) -> Option<Nav>) -> LoadState {
    let nav = f(tab).expect("a navigation");
    settle(tab, nav);
    tab.load_state()
}
