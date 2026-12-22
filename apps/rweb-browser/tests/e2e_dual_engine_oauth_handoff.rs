//! A sign-in that passes through HTML pages and ends in a Rust page with its session cookie,
//! headless, over real HTTP: the Rust engine through the browser's network thread and the
//! profile's jar, and a test web surface that fetches its HTML pages itself, with a cookie store
//! of its own, and follows `<meta http-equiv="refresh">` the way a web view follows a page's
//! own navigation (asking the browser first).
//!
//! 1. One server: `/dashboard` without a session redirects to an HTML sign-in page, which moves
//!    on to `/auth/callback`; the callback sets the session cookie (`HttpOnly`,
//!    `SameSite=Lax`) and redirects to `/dashboard`, a Rust page naming the user. The callback
//!    is asked for by the Rust engine, not the surface.
//! 2. Two origins (the app and a sign-in provider on another site): none of the app's cookies
//!    reach the provider, none of the provider's enter the Rust jar, the provider's `Strict`
//!    cookie goes with nothing, and the callback goes out as a cross-site navigation.
//! 3. Restricted policies: the provider is blocked or sent to the system browser as
//!    configured, and the app's own origin answering HTML is a downgrade no surface is made
//!    for.

mod sites;

use std::cell::RefCell;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::rc::Rc;
use std::time::Duration;

use rweb_browser::history::Engine;
use rweb_browser::tab::PageOutput;
use rweb_browser::tab::{BrowserTab, LoadState, NotShown, PageView, Slot};
use rweb_protocol::url::parse_url;
use rweb_webview::cookie_bridge::WebCookie;
use rweb_webview::scripted::{ScriptedFactory, ScriptedSurface};
use rweb_webview::surface::{
    Frame, NavigationResponse, SurfaceBounds, SurfaceConfig, SurfaceError, SurfaceGeneration,
    SurfaceListener, WebSurface, WebSurfaceFactory,
};
use rweb_webview::{BlockReason, UnlistedHtml, WebFallbackMode};
use sites::{Browser, Reply, Seen, Site, settle, visit};

// --- A web surface that loads its pages over HTTP ----------------------------------------

/// A scripted surface that fetches what it shows: each top-frame load (the browser's, a
/// redirect, a page moving on by itself) is asked of the browser first, through the same
/// listener a web view calls.
#[derive(Clone)]
struct HttpSurface {
    scripted: ScriptedSurface,
}

/// The longest chain of redirects and refreshes one load follows.
const MAX_HOPS: usize = 10;

struct Fetched {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Fetched {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

impl HttpSurface {
    /// Runs the browser's pending load, and whatever the page goes on to by itself, until a
    /// page stays or the browser stops a navigation.
    fn pump(&self) {
        let Some(pending) = self.scripted.pending() else {
            return;
        };
        // The platform asks before it loads; this surface then loads it itself.
        let asked = self.scripted.request_navigation(&pending.url, Frame::Top);
        let _ = WebSurface::stop(&mut self.scripted.clone());
        if asked == NavigationResponse::Allow {
            self.show(pending.url);
        }
    }

    fn show(&self, mut url: String) {
        for _ in 0..MAX_HOPS {
            let page = self.get(&url);
            let next = if let (300..=399, Some(location)) = (page.status, page.header("location")) {
                Some(resolve(&url, location))
            } else {
                self.scripted.load(&url);
                refresh_target(&page.body).map(|to| resolve(&url, &to))
            };
            let Some(next) = next else { return };
            if self.scripted.request_navigation(&next, Frame::Top) != NavigationResponse::Allow {
                return;
            }
            url = next;
        }
        panic!("more than {MAX_HOPS} hops from {url}");
    }

    /// A `GET` of `url` with this surface's cookies for it; the cookies it sets are stored.
    fn get(&self, url: &str) -> Fetched {
        let parsed = parse_url(url).unwrap();
        let cookies: Vec<String> = self
            .scripted
            .cookies_for_url(url)
            .unwrap()
            .iter()
            .map(|c| format!("{}={}", c.name, c.value))
            .collect();
        let port = parsed.port.unwrap_or(80);
        let mut tcp = TcpStream::connect(("127.0.0.1", port)).unwrap();
        // A deadlock guard only.
        tcp.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        let mut request = format!(
            "GET {} HTTP/1.1\r\nHost: {}:{port}\r\nAccept: text/html\r\nConnection: close\r\n",
            parsed.path, parsed.host
        );
        if !cookies.is_empty() {
            request.push_str(&format!("Cookie: {}\r\n", cookies.join("; ")));
        }
        request.push_str("\r\n");
        tcp.write_all(request.as_bytes()).unwrap();
        let mut raw = Vec::new();
        let read = tcp.read_to_end(&mut raw);
        read.unwrap_or_else(|e| panic!("{url}: {e} (deadlock guard: no read waits over 30 s)"));
        let raw = String::from_utf8(raw).unwrap();
        let (head, body) = raw.split_once("\r\n\r\n").unwrap();
        let mut lines = head.lines();
        let status = lines
            .next()
            .unwrap()
            .split(' ')
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        let headers: Vec<(String, String)> = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(n, v)| (n.trim().to_owned(), v.trim().to_owned()))
            .collect();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        for (_, set_cookie) in headers
            .iter()
            .filter(|(n, _)| n.eq_ignore_ascii_case("set-cookie"))
        {
            self.scripted
                .store_set_cookie(url, set_cookie, now)
                .unwrap();
        }
        Fetched {
            status,
            headers,
            body: body.to_owned(),
        }
    }
}

/// `to` (absolute, or a path) from the page at `from`.
fn resolve(from: &str, to: &str) -> String {
    if to.starts_with('/') {
        format!("{}{to}", parse_url(from).unwrap().origin())
    } else {
        to.to_owned()
    }
}

/// Where `<meta http-equiv="refresh" content="0; url=…">` sends the page, if it has one.
fn refresh_target(html: &str) -> Option<String> {
    let at = html.find("http-equiv=\"refresh\"")?;
    let rest = &html[at..];
    let url = rest.split("url=").nth(1)?;
    Some(url.split('"').next()?.to_owned())
}

impl WebSurface for HttpSurface {
    fn generation(&self) -> SurfaceGeneration {
        self.scripted.generation()
    }
    fn navigate(&mut self, url: &str) -> Result<(), SurfaceError> {
        self.scripted.navigate(url)
    }
    fn reload(&mut self) -> Result<(), SurfaceError> {
        self.scripted.reload()
    }
    fn stop(&mut self) -> Result<(), SurfaceError> {
        self.scripted.stop()
    }
    fn go_back(&mut self) -> Result<(), SurfaceError> {
        self.scripted.go_back()
    }
    fn go_forward(&mut self) -> Result<(), SurfaceError> {
        self.scripted.go_forward()
    }
    fn set_bounds(&mut self, bounds: SurfaceBounds) -> Result<(), SurfaceError> {
        self.scripted.set_bounds(bounds)
    }
    fn set_visible(&mut self, visible: bool) -> Result<(), SurfaceError> {
        self.scripted.set_visible(visible)
    }
    fn focus(&mut self) -> Result<(), SurfaceError> {
        self.scripted.focus()
    }
    fn cookies_for_url(&self, url: &str) -> Result<Vec<WebCookie>, SurfaceError> {
        self.scripted.cookies_for_url(url)
    }
    fn cookies(&self) -> Result<Vec<WebCookie>, SurfaceError> {
        self.scripted.cookies()
    }
    fn set_cookie(&mut self, cookie: &WebCookie) -> Result<(), SurfaceError> {
        self.scripted.set_cookie(cookie)
    }
    fn delete_cookie(&mut self, cookie: &WebCookie) -> Result<(), SurfaceError> {
        self.scripted.delete_cookie(cookie)
    }
    fn open_devtools(&mut self) -> Result<(), SurfaceError> {
        self.scripted.open_devtools()
    }
    fn close(&mut self) {
        self.scripted.close();
    }
}

/// Makes [`HttpSurface`]s, keeping a handle to each.
#[derive(Clone, Default)]
struct HttpFactory {
    scripted: ScriptedFactory,
    made: Rc<RefCell<Vec<HttpSurface>>>,
}

impl HttpFactory {
    fn last(&self) -> HttpSurface {
        self.made.borrow().last().cloned().expect("a surface")
    }

    fn count(&self) -> usize {
        self.made.borrow().len()
    }
}

impl WebSurfaceFactory for HttpFactory {
    type Surface = HttpSurface;

    fn create(
        &mut self,
        config: SurfaceConfig,
        listener: Rc<dyn SurfaceListener>,
    ) -> Result<HttpSurface, SurfaceError> {
        let surface = HttpSurface {
            scripted: self.scripted.create(config, listener)?,
        };
        self.made.borrow_mut().push(surface.clone());
        Ok(surface)
    }
}

// --- The sites ------------------------------------------------------------------------------

/// The app's routes: `/dashboard` (a Rust page naming the signed-in user, or a redirect to
/// `sign_in` without a session), `/auth/callback` (sets the session and goes to the dashboard)
/// and `/` (a Rust page setting a `Lax` and a `Strict` cookie of the app's own).
fn app_routes(app: &Site, sign_in: String) {
    app.answer(
        "/",
        Reply::frames(sites::document("/", "App", &[]))
            .set_cookie("app_lax=1; SameSite=Lax; Path=/")
            .set_cookie("app_strict=1; SameSite=Strict; Path=/"),
    );
    app.route("/dashboard", move |seen| {
        if seen.has_cookie("session") {
            Reply::frames(sites::signed_in_page("/dashboard", "alice"))
        } else {
            Reply::redirect(302, &sign_in)
        }
    });
    app.route("/auth/callback", |seen| {
        if seen.target.ends_with("?code=ok") {
            Reply::redirect(302, "/dashboard")
                .set_cookie("session=alice; HttpOnly; SameSite=Lax; Path=/")
        } else {
            Reply::not_found()
        }
    });
}

fn title(tab: &mut BrowserTab) -> String {
    match tab.render() {
        PageView::Page {
            output: PageOutput::Document(d),
            ..
        } => d.title.unwrap_or_default(),
        other => panic!("not a document page: {other:?}"),
    }
}

fn surface_requests(seen: &[Seen]) -> Vec<&Seen> {
    seen.iter().filter(|s| !s.by_rust_engine()).collect()
}

// --- 1. One server ----------------------------------------------------------------------------

#[test]
fn a_sign_in_through_html_on_one_server_ends_in_the_rust_page_with_its_session() {
    let app = Site::start("127.0.0.1");
    app_routes(&app, "/mock-oauth/authorize".into());
    app.answer(
        "/mock-oauth/authorize",
        Reply::html_moving_on("Sign in", "/auth/callback?code=ok"),
    );
    let factory = HttpFactory::default();
    // The app is known to serve frames from the start.
    let b = Browser::new(
        WebFallbackMode::UnrestrictedPublic,
        &[app.origin.as_str()],
        Some(factory.clone()),
        8,
        false,
    );
    let mut tab = b.tab();

    // The Rust engine asks for the dashboard, is sent to the sign-in page, which is HTML: a
    // surface shows it.
    let state = visit(&mut tab, |t| t.submit(&app.url("/dashboard")));
    assert!(matches!(state, LoadState::Loading { .. }), "{state:?}");
    assert_eq!(tab.engine(), Some(Engine::Web));
    assert_eq!(tab.address().unwrap().path, "/mock-oauth/authorize");
    assert_eq!(factory.count(), 1);

    // The surface loads it itself; the page moves on to the callback, which the browser
    // takes back for the Rust engine.
    let surface = factory.last();
    surface.pump();
    assert_eq!(
        surface.scripted.current_url(),
        Some(app.url("/mock-oauth/authorize"))
    );
    let nav = tab.serve_web().expect("the callback is handed back");
    assert!(surface.scripted.is_closed());
    settle(&mut tab, nav);
    assert_eq!(tab.engine(), Some(Engine::Rust));
    assert_eq!(title(&mut tab), "Signed in as alice");
    assert_eq!(tab.address().unwrap().path, "/dashboard");

    // Who asked for what.
    let callback = app.seen_at("/auth/callback");
    assert_eq!(callback.len(), 1);
    assert!(
        callback[0].by_rust_engine(),
        "the Rust engine asked for the callback"
    );
    let by_surface: Vec<String> = surface_requests(&app.seen())
        .iter()
        .map(|s| s.target.clone())
        .collect();
    assert_eq!(by_surface, ["/mock-oauth/authorize"]);
    let dashboards = app.seen_at("/dashboard");
    assert_eq!(dashboards.len(), 2);
    assert!(!dashboards[0].has_cookie("session") && dashboards[1].has_cookie("session"));
    // The session is the profile's, as the server set it.
    let session = b.jar.cookies_for_host("127.0.0.1");
    assert_eq!(session.len(), 1);
    assert!(session[0].name() == "session" && session[0].is_http_only());
    // The history: the sign-in page (HTML), then the dashboard (Rust).
    let engines: Vec<_> = tab
        .history()
        .entries()
        .iter()
        .map(|e| (e.address.path.clone(), e.engine()))
        .collect();
    assert_eq!(
        engines,
        [
            ("/mock-oauth/authorize".to_owned(), Some(Engine::Web)),
            ("/dashboard".to_owned(), Some(Engine::Rust)),
        ]
    );
}

// --- 2. Two origins ---------------------------------------------------------------------------

#[test]
fn a_sign_in_at_another_site_keeps_each_sites_cookies_to_itself() {
    let app = Site::start("127.0.0.1");
    let provider = Site::start("localhost");
    app_routes(&app, "/login".into());
    app.answer(
        "/login",
        Reply::redirect(302, &provider.url("/authorize?client=app")),
    );
    provider.answer(
        "/authorize",
        Reply::html_moving_on("Provider sign-in", &app.url("/auth/callback?code=ok"))
            .set_cookie("prov=1; Path=/")
            .set_cookie("prov_strict=1; SameSite=Strict; Path=/"),
    );
    let factory = HttpFactory::default();
    let b = Browser::new(
        WebFallbackMode::UnrestrictedPublic,
        &[],
        Some(factory.clone()),
        8,
        false,
    );
    let mut tab = b.tab();
    // The app serves frames (and its cookies): a known Rust origin from here on.
    visit(&mut tab, |t| t.submit(&app.url("/")));
    assert_eq!(b.profile.known_origins(), 1);

    // To the dashboard: the app sends the Rust engine to the provider, whose answer is HTML.
    let nav = tab.submit(&app.url("/dashboard")).unwrap();
    assert_eq!(
        settle(&mut tab, nav),
        2,
        "the redirect to the provider is a second hop"
    );
    assert_eq!(tab.engine(), Some(Engine::Web));
    let surface = factory.last();
    assert!(
        surface.scripted.config().cookies.is_empty(),
        "nothing of the jar goes to the provider's page"
    );
    surface.pump();
    let nav = tab.serve_web().expect("the callback is handed back");
    settle(&mut tab, nav);
    assert_eq!(title(&mut tab), "Signed in as alice");
    assert_eq!(tab.engine(), Some(Engine::Rust));

    // None of the app's cookies reached the provider.
    for seen in provider.seen() {
        for name in ["app_lax", "app_strict", "session"] {
            assert!(!seen.has_cookie(name), "{seen:?}");
        }
    }
    // The provider was asked by the Rust engine (frames first) and then by the surface.
    let asked: Vec<bool> = provider.seen().iter().map(Seen::by_rust_engine).collect();
    assert_eq!(asked, [true, false]);
    // None of the provider's cookies entered the Rust jar; they live in the surface's store.
    assert!(b.jar.cookies_for_host("localhost").is_empty());
    let store: Vec<String> = surface
        .scripted
        .cookie_store()
        .iter()
        .map(|c| c.name.clone())
        .collect();
    assert_eq!(store, ["prov", "prov_strict"]);
    // The provider's Strict cookie went with nothing.
    for seen in app.seen().iter().chain(provider.seen().iter()) {
        assert!(!seen.has_cookie("prov_strict"), "{seen:?}");
    }
    // The callback went out as a cross-site navigation, from the Rust engine: the app's Lax
    // cookie with it, its Strict one not.
    let callback = &app.seen_at("/auth/callback")[0];
    assert!(callback.by_rust_engine());
    assert!(callback.has_cookie("app_lax"), "{callback:?}");
    assert!(!callback.has_cookie("app_strict"), "{callback:?}");
    // The dashboard the callback redirected to carried the new session.
    assert!(
        app.seen_at("/dashboard")
            .last()
            .unwrap()
            .has_cookie("session")
    );
}

// --- 3. Restricted policies -------------------------------------------------------------------

fn restricted(app: &Site, unlisted: UnlistedHtml) -> WebFallbackMode {
    WebFallbackMode::BrandedAppShell {
        primary_rust_origin: app.origin.clone(),
        allowed_html_hosts: vec!["accounts.idp.test".into()],
        unlisted,
    }
}

#[test]
fn a_restricted_policy_blocks_or_sends_out_an_unlisted_provider_and_refuses_a_downgrade() {
    let app = Site::start("127.0.0.1");
    let provider = Site::start("localhost");
    app_routes(&app, "/login".into());
    app.answer(
        "/login",
        Reply::redirect(302, &provider.url("/authorize?client=app")),
    );
    app.answer("/legacy", Reply::html("<p>an old page</p>"));
    provider.answer(
        "/authorize",
        Reply::html_moving_on("Provider sign-in", &app.url("/auth/callback?code=ok")),
    );

    // Unlisted HTML is blocked: the provider is asked for frames, answers HTML, and the tab
    // says why. No surface is made.
    let factory = HttpFactory::default();
    let b = Browser::new(
        restricted(&app, UnlistedHtml::Block),
        &[],
        Some(factory.clone()),
        8,
        false,
    );
    let mut tab = b.tab();
    visit(&mut tab, |t| t.submit(&app.url("/")));
    let state = visit(&mut tab, |t| t.submit(&app.url("/dashboard")));
    assert!(
        matches!(
            &state,
            LoadState::Blocked { url, reason: NotShown::Policy(BlockReason::HostNotAllowed), .. }
                if *url == provider.url("/authorize?client=app")
        ),
        "{state:?}"
    );
    assert_eq!(factory.count(), 0);
    assert!(provider.seen().iter().all(Seen::by_rust_engine));

    // The app's own origin answering HTML is a downgrade: blocked, no surface.
    let state = visit(&mut tab, |t| t.submit(&app.url("/legacy")));
    assert!(
        matches!(
            &state,
            LoadState::Blocked {
                reason: NotShown::Policy(BlockReason::UnexpectedHtmlDowngrade),
                ..
            }
        ),
        "{state:?}"
    );
    assert!(matches!(tab.slot(), Slot::Blocked { .. }));
    assert_eq!(factory.count(), 0);
    assert_eq!(app.seen_at("/legacy").len(), 1);

    // Unlisted HTML goes to the system browser: the redirect is decided before the provider
    // is asked anything, and the tab stays on the app's page.
    let provider_asked = provider.seen().len();
    let factory = HttpFactory::default();
    let b = Browser::new(
        restricted(&app, UnlistedHtml::OpenExternally),
        &[],
        Some(factory.clone()),
        8,
        false,
    );
    let mut tab = b.tab();
    visit(&mut tab, |t| t.submit(&app.url("/")));
    let state = visit(&mut tab, |t| t.submit(&app.url("/dashboard")));
    assert!(matches!(state, LoadState::Ready { .. }), "{state:?}");
    assert_eq!(b.opened_outside(), [provider.url("/authorize?client=app")]);
    assert_eq!(provider.seen().len(), provider_asked);
    assert_eq!(title(&mut tab), "App");
    assert_eq!(tab.address().unwrap().url(), app.url("/"));
    assert_eq!(tab.history().entries().len(), 1);
    assert_eq!(factory.count(), 0);
    // Nothing of this is in the jar but the app's own cookies.
    assert!(b.jar.cookies_for_host("localhost").is_empty());
}
