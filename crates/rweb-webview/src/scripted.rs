//! A web surface without a web view, for tests (feature `test-support`).
//!
//! [`ScriptedSurface`] implements [`WebSurface`]: it records every call, keeps its own cookie
//! store, and does nothing on its own. The test plays the platform: it asks the listener about
//! a navigation ([`ScriptedSurface::request_navigation`]), lets a page load
//! ([`ScriptedSurface::load`]), sets a title, scrolls, asks for a window, or stores a cookie a
//! response set ([`ScriptedSurface::store_set_cookie`]). Like a real web view it never calls
//! the listener from inside a [`WebSurface`] method: the browser's own loads wait in
//! [`ScriptedSurface::pending`] until the test runs them ([`ScriptedSurface::run_pending`]).
//!
//! [`ScriptedFactory`] makes them and keeps a handle to each, so a test can drive the surfaces
//! the code under test made. [`RecordingListener`] answers navigations with a function (or
//! with the navigation rule) and records everything it hears.

use std::cell::{Ref, RefCell};
use std::rc::Rc;

use rweb_protocol::cookie::{BadCookieUrl, Cookie, CookieUrl, SetCookieError};

use crate::cookie_bridge::WebCookie;
use crate::navigation::{NavigationVerdict, judge_navigation};
use crate::origins::KnownRustOrigins;
use crate::policy::WebFallbackPolicy;
use crate::surface::{
    Frame, LoadMark, NO_ZOOM, NavigationRequest, NavigationResponse, PageTitle, Scroll,
    SurfaceBounds, SurfaceConfig, SurfaceError, SurfaceEvent, SurfaceGeneration, SurfaceListener,
    WebSurface, WebSurfaceFactory,
};

/// A call made on a [`ScriptedSurface`].
#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    /// [`WebSurface::navigate`].
    Navigate(String),
    /// [`WebSurface::reload`].
    Reload,
    /// [`WebSurface::stop`].
    Stop,
    /// [`WebSurface::go_back`].
    GoBack,
    /// [`WebSurface::go_forward`].
    GoForward,
    /// [`WebSurface::set_bounds`].
    SetBounds(SurfaceBounds),
    /// [`WebSurface::set_visible`].
    SetVisible(bool),
    /// [`WebSurface::set_zoom`].
    SetZoom(f64),
    /// [`WebSurface::focus`].
    Focus,
    /// [`WebSurface::cookies_for_url`].
    CookiesForUrl(String),
    /// [`WebSurface::cookies`].
    Cookies,
    /// [`WebSurface::set_cookie`].
    SetCookie(WebCookie),
    /// [`WebSurface::delete_cookie`].
    DeleteCookie(WebCookie),
    /// [`WebSurface::open_devtools`].
    OpenDevtools,
    /// [`WebSurface::close`].
    Close,
}

/// Why [`ScriptedSurface::store_set_cookie`] stored nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreCookieError {
    /// The URL is not one cookies apply to.
    BadUrl(BadCookieUrl),
    /// The storage rules refuse the cookie.
    Refused(SetCookieError),
}

/// A navigation the surface would start next, waiting for the test to run it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    /// Where to.
    pub url: String,
    /// Whether the browser asked for it.
    pub by_browser: bool,
}

struct Inner {
    config: SurfaceConfig,
    listener: Rc<dyn SurfaceListener>,
    calls: Vec<Call>,
    cookies: Vec<WebCookie>,
    mark: LoadMark,
    /// The next navigation, and the history entry it goes to when it is a step.
    pending: Option<(Pending, Option<usize>)>,
    current: Option<String>,
    history: Vec<String>,
    /// Index of the current entry in `history`.
    at: usize,
    visible: bool,
    /// How large it shows its pages; `None` when it has no zoom.
    zoom: Option<f64>,
    bounds: SurfaceBounds,
    title: Option<PageTitle>,
    scroll: Scroll,
    closed: bool,
}

/// A scripted web surface. Clones are handles to the same surface. See the module
/// documentation.
#[derive(Clone)]
pub struct ScriptedSurface {
    inner: Rc<RefCell<Inner>>,
}

impl std::fmt::Debug for ScriptedSurface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.inner.borrow();
        f.debug_struct("ScriptedSurface")
            .field("generation", &inner.config.generation)
            .field("current", &inner.current)
            .field("closed", &inner.closed)
            .finish_non_exhaustive()
    }
}

impl ScriptedSurface {
    /// A surface for `config` sending to `listener`, with `config.cookies` in its store and
    /// the first page pending as the browser's own load.
    pub fn new(config: SurfaceConfig, listener: Rc<dyn SurfaceListener>) -> Self {
        let mut mark = LoadMark::default();
        mark.expect(&config.url);
        let pending = Some((
            Pending {
                url: config.url.clone(),
                by_browser: true,
            },
            None,
        ));
        Self {
            inner: Rc::new(RefCell::new(Inner {
                visible: config.visible,
                zoom: Some(1.0),
                bounds: config.bounds,
                scroll: config.scroll,
                cookies: config.cookies.clone(),
                config,
                listener,
                calls: Vec::new(),
                mark,
                pending,
                current: None,
                history: Vec::new(),
                at: 0,
                title: None,
                closed: false,
            })),
        }
    }

    /// How it was made.
    pub fn config(&self) -> SurfaceConfig {
        self.inner.borrow().config.clone()
    }

    /// Every call made on it so far, in order.
    pub fn calls(&self) -> Vec<Call> {
        self.inner.borrow().calls.clone()
    }

    /// The calls made so far, forgetting them.
    pub fn take_calls(&self) -> Vec<Call> {
        std::mem::take(&mut self.inner.borrow_mut().calls)
    }

    /// The navigation it would start next.
    pub fn pending(&self) -> Option<Pending> {
        self.inner.borrow().pending.clone().map(|(p, _)| p)
    }

    /// The page its top frame shows.
    pub fn current_url(&self) -> Option<String> {
        self.inner.borrow().current.clone()
    }

    /// The last title the page set.
    pub fn title(&self) -> Option<PageTitle> {
        self.inner.borrow().title.clone()
    }

    /// The scroll offset (from the config, then from [`ScriptedSurface::scroll_to`]).
    pub fn scroll(&self) -> Scroll {
        self.inner.borrow().scroll
    }

    /// Whether it is shown.
    pub fn is_visible(&self) -> bool {
        self.inner.borrow().visible
    }

    /// How many times as large as they are by themselves it shows its pages.
    pub fn zoom(&self) -> f64 {
        self.inner.borrow().zoom.unwrap_or(1.0)
    }

    /// Where it is.
    pub fn bounds(&self) -> SurfaceBounds {
        self.inner.borrow().bounds
    }

    /// Whether it was closed.
    pub fn is_closed(&self) -> bool {
        self.inner.borrow().closed
    }

    /// Its cookie store.
    pub fn cookie_store(&self) -> Vec<WebCookie> {
        self.inner.borrow().cookies.clone()
    }

    /// Asks the listener about a navigation to `url` in `frame`, as the platform would before
    /// making it, and answers what the listener said. `by_browser` comes from the surface's
    /// [`LoadMark`] and `from` is the page shown. A closed surface asks nothing and cancels.
    pub fn request_navigation(&self, url: &str, frame: Frame) -> NavigationResponse {
        let (request, listener) = {
            let mut inner = self.inner.borrow_mut();
            if inner.closed {
                return NavigationResponse::Cancel;
            }
            let by_browser = inner.mark.take(url, frame);
            let request = NavigationRequest {
                generation: inner.config.generation,
                url: url.to_owned(),
                frame,
                by_browser,
                from: inner.current.clone(),
            };
            (request, inner.listener.clone())
        };
        listener.navigation_requested(&request)
    }

    /// The top frame loads `url`: it becomes the page shown (a new history entry) and the
    /// listener hears [`SurfaceEvent::LoadStarted`] and [`SurfaceEvent::LoadFinished`].
    /// Nothing happens on a closed surface.
    pub fn load(&self, url: &str) {
        self.commit(url, None);
    }

    /// Shows `url`: as a new history entry, or as the entry at `step`.
    fn commit(&self, url: &str, step: Option<usize>) {
        let (generation, listener) = {
            let mut inner = self.inner.borrow_mut();
            if inner.closed {
                return;
            }
            inner.current = Some(url.to_owned());
            if let Some(at) = step {
                inner.at = at;
            } else {
                let keep = if inner.history.is_empty() {
                    0
                } else {
                    inner.at + 1
                };
                inner.history.truncate(keep);
                inner.history.push(url.to_owned());
                inner.at = inner.history.len() - 1;
            }
            (inner.config.generation, inner.listener.clone())
        };
        listener.event(SurfaceEvent::LoadStarted {
            generation,
            url: url.to_owned(),
        });
        listener.event(SurfaceEvent::LoadFinished {
            generation,
            url: url.to_owned(),
        });
    }

    /// A top-frame navigation to `url` started by the page: asks the listener, and loads it
    /// when allowed. Answers what the listener said.
    pub fn follow(&self, url: &str) -> NavigationResponse {
        let response = self.request_navigation(url, Frame::Top);
        if response == NavigationResponse::Allow {
            self.load(url);
        }
        response
    }

    /// Runs the pending navigation (the browser's load, or a step in the history): asks the
    /// listener and loads it when allowed. `None` when nothing is pending.
    pub fn run_pending(&self) -> Option<NavigationResponse> {
        let (pending, step) = self.inner.borrow_mut().pending.take()?;
        let response = self.request_navigation(&pending.url, Frame::Top);
        if response == NavigationResponse::Allow {
            self.commit(&pending.url, step);
        }
        Some(response)
    }

    /// The page sets its title.
    pub fn set_title(&self, title: &str) {
        let title = PageTitle::new(title);
        self.send(|inner, generation| {
            inner.title = Some(title.clone());
            SurfaceEvent::TitleChanged { generation, title }
        });
    }

    /// The page scrolls to `scroll`.
    pub fn scroll_to(&self, scroll: Scroll) {
        self.send(|inner, generation| {
            inner.scroll = scroll;
            SurfaceEvent::Scrolled { generation, scroll }
        });
    }

    /// The page asks for a new window at `url`.
    pub fn request_new_window(&self, url: &str) {
        let url = url.to_owned();
        self.send(|_, generation| SurfaceEvent::NewWindowRequested { generation, url });
    }

    /// The process running the page ends.
    pub fn end_content_process(&self) {
        self.send(|inner, generation| {
            inner.current = None;
            SurfaceEvent::ContentProcessEnded { generation }
        });
    }

    /// The web view turns out not to be made (as a backend that builds it later reports): the
    /// listener hears [`SurfaceEvent::Failed`] with `error`.
    pub fn fail(&self, error: SurfaceError) {
        self.send(|inner, generation| {
            inner.current = None;
            SurfaceEvent::Failed { generation, error }
        });
    }

    fn send(&self, make: impl FnOnce(&mut Inner, SurfaceGeneration) -> SurfaceEvent) {
        let (event, listener) = {
            let mut inner = self.inner.borrow_mut();
            if inner.closed {
                return;
            }
            let generation = inner.config.generation;
            (make(&mut inner, generation), inner.listener.clone())
        };
        listener.event(event);
    }

    /// A response from `url` set `set_cookie` at `now`: the store keeps it as a web view
    /// would (by the storage rules; an expired cookie deletes its match).
    pub fn store_set_cookie(
        &self,
        url: &str,
        set_cookie: &str,
        now: u64,
    ) -> Result<(), StoreCookieError> {
        let from = CookieUrl::parse(url).map_err(StoreCookieError::BadUrl)?;
        let cookie = Cookie::parse(set_cookie, &from, now).map_err(StoreCookieError::Refused)?;
        let expired = cookie.is_expired(now);
        let web = WebCookie::from_cookie(&cookie);
        let mut inner = self.inner.borrow_mut();
        inner.cookies.retain(|c| !c.same_identity(&web));
        if !expired {
            inner.cookies.push(web);
        }
        Ok(())
    }

    /// Records `call`; `Err(Closed)` once closed.
    fn call(&self, call: Call) -> Result<std::cell::RefMut<'_, Inner>, SurfaceError> {
        let mut inner = self.inner.borrow_mut();
        inner.calls.push(call);
        if inner.closed {
            Err(SurfaceError::Closed)
        } else {
            Ok(inner)
        }
    }

    fn step(&self, call: Call, delta: isize) -> Result<(), SurfaceError> {
        let mut inner = self.call(call)?;
        let Some(at) = inner.at.checked_add_signed(delta) else {
            return Ok(());
        };
        if let Some(url) = inner.history.get(at).cloned() {
            inner.pending = Some((
                Pending {
                    url,
                    by_browser: false,
                },
                Some(at),
            ));
        }
        Ok(())
    }
}

impl WebSurface for ScriptedSurface {
    fn generation(&self) -> SurfaceGeneration {
        self.inner.borrow().config.generation
    }

    fn navigate(&mut self, url: &str) -> Result<(), SurfaceError> {
        let mut inner = self.call(Call::Navigate(url.to_owned()))?;
        inner.mark.expect(url);
        inner.pending = Some((
            Pending {
                url: url.to_owned(),
                by_browser: true,
            },
            None,
        ));
        Ok(())
    }

    fn reload(&mut self) -> Result<(), SurfaceError> {
        let mut inner = self.call(Call::Reload)?;
        if let Some(url) = inner.current.clone() {
            inner.mark.expect(&url);
            let step = Some(inner.at);
            inner.pending = Some((
                Pending {
                    url,
                    by_browser: true,
                },
                step,
            ));
        }
        Ok(())
    }

    fn stop(&mut self) -> Result<(), SurfaceError> {
        let mut inner = self.call(Call::Stop)?;
        inner.pending = None;
        Ok(())
    }

    fn go_back(&mut self) -> Result<(), SurfaceError> {
        self.step(Call::GoBack, -1)
    }

    fn go_forward(&mut self) -> Result<(), SurfaceError> {
        self.step(Call::GoForward, 1)
    }

    fn set_bounds(&mut self, bounds: SurfaceBounds) -> Result<(), SurfaceError> {
        self.call(Call::SetBounds(bounds))?.bounds = bounds;
        Ok(())
    }

    fn set_visible(&mut self, visible: bool) -> Result<(), SurfaceError> {
        self.call(Call::SetVisible(visible))?.visible = visible;
        Ok(())
    }

    fn can_zoom(&self) -> bool {
        self.inner.borrow().zoom.is_some()
    }

    fn set_zoom(&mut self, factor: f64) -> Result<(), SurfaceError> {
        match &mut self.call(Call::SetZoom(factor))?.zoom {
            Some(zoom) => *zoom = factor,
            None => return Err(SurfaceError::Unsupported(NO_ZOOM)),
        }
        Ok(())
    }

    fn focus(&mut self) -> Result<(), SurfaceError> {
        self.call(Call::Focus).map(|_| ())
    }

    fn cookies_for_url(&self, url: &str) -> Result<Vec<WebCookie>, SurfaceError> {
        let inner = self.call(Call::CookiesForUrl(url.to_owned()))?;
        let url = CookieUrl::parse(url).map_err(|e| SurfaceError::Backend(e.to_string()))?;
        Ok(inner
            .cookies
            .iter()
            .filter(|c| c.applies_to(&url))
            .cloned()
            .collect())
    }

    fn cookies(&self) -> Result<Vec<WebCookie>, SurfaceError> {
        Ok(self.call(Call::Cookies)?.cookies.clone())
    }

    fn set_cookie(&mut self, cookie: &WebCookie) -> Result<(), SurfaceError> {
        let mut inner = self.call(Call::SetCookie(cookie.clone()))?;
        inner.cookies.retain(|c| !c.same_identity(cookie));
        inner.cookies.push(cookie.clone());
        Ok(())
    }

    fn delete_cookie(&mut self, cookie: &WebCookie) -> Result<(), SurfaceError> {
        let mut inner = self.call(Call::DeleteCookie(cookie.clone()))?;
        inner.cookies.retain(|c| !c.same_identity(cookie));
        Ok(())
    }

    fn open_devtools(&mut self) -> Result<(), SurfaceError> {
        let inner = self.call(Call::OpenDevtools)?;
        if inner.config.devtools {
            Ok(())
        } else {
            Err(SurfaceError::Unsupported("open the developer tools here"))
        }
    }

    fn close(&mut self) {
        let mut inner = self.inner.borrow_mut();
        inner.calls.push(Call::Close);
        inner.closed = true;
        inner.pending = None;
        inner.visible = false;
    }
}

/// Makes [`ScriptedSurface`]s and keeps a handle to each. Clones share the list.
#[derive(Clone, Debug, Default)]
pub struct ScriptedFactory {
    made: Rc<RefCell<Vec<ScriptedSurface>>>,
    no_zoom: bool,
}

impl ScriptedFactory {
    /// A factory that has made nothing.
    pub fn new() -> Self {
        Self::default()
    }

    /// The same, for a platform whose web views have no zoom: its surfaces say so, and refuse one.
    #[must_use]
    pub fn without_zoom(mut self) -> Self {
        self.no_zoom = true;
        self
    }

    /// Every surface made so far, in order.
    pub fn surfaces(&self) -> Vec<ScriptedSurface> {
        self.made.borrow().clone()
    }

    /// The surface made last.
    pub fn last(&self) -> Option<ScriptedSurface> {
        self.made.borrow().last().cloned()
    }
}

impl WebSurfaceFactory for ScriptedFactory {
    type Surface = ScriptedSurface;

    fn create(
        &mut self,
        config: SurfaceConfig,
        listener: Rc<dyn SurfaceListener>,
    ) -> Result<ScriptedSurface, SurfaceError> {
        let surface = ScriptedSurface::new(config, listener);
        if self.no_zoom {
            surface.inner.borrow_mut().zoom = None;
        }
        self.made.borrow_mut().push(surface.clone());
        Ok(surface)
    }
}

type Answer = Box<dyn Fn(&NavigationRequest) -> NavigationVerdict>;

/// A [`SurfaceListener`] that answers with a function and records what it hears.
pub struct RecordingListener {
    answer: Answer,
    requests: RefCell<Vec<(NavigationRequest, NavigationVerdict)>>,
    events: RefCell<Vec<SurfaceEvent>>,
}

impl std::fmt::Debug for RecordingListener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecordingListener")
            .field("requests", &self.requests.borrow().len())
            .field("events", &self.events.borrow().len())
            .finish_non_exhaustive()
    }
}

impl RecordingListener {
    /// Answers every navigation with `answer`'s verdict.
    pub fn new(answer: impl Fn(&NavigationRequest) -> NavigationVerdict + 'static) -> Self {
        Self {
            answer: Box::new(answer),
            requests: RefCell::new(Vec::new()),
            events: RefCell::new(Vec::new()),
        }
    }

    /// Lets every navigation go ahead.
    pub fn allowing() -> Self {
        Self::new(|_| NavigationVerdict::Proceed)
    }

    /// Answers with the navigation rule over `policy` and the shared `known` origins.
    pub fn with_rule(policy: WebFallbackPolicy, known: Rc<RefCell<KnownRustOrigins>>) -> Self {
        Self::new(move |request| judge_navigation(&policy, &known.borrow(), request))
    }

    /// Every navigation asked about, with the verdict given.
    pub fn requests(&self) -> Ref<'_, Vec<(NavigationRequest, NavigationVerdict)>> {
        self.requests.borrow()
    }

    /// Every event heard.
    pub fn events(&self) -> Ref<'_, Vec<SurfaceEvent>> {
        self.events.borrow()
    }

    /// The verdicts other than "go", forgetting them: what the browser's model acts on.
    pub fn take_interceptions(&self) -> Vec<NavigationVerdict> {
        let mut requests = self.requests.borrow_mut();
        let out = requests
            .iter()
            .filter(|(_, v)| *v != NavigationVerdict::Proceed)
            .map(|(_, v)| v.clone())
            .collect();
        requests.clear();
        out
    }
}

impl SurfaceListener for RecordingListener {
    fn navigation_requested(&self, request: &NavigationRequest) -> NavigationResponse {
        let verdict = (self.answer)(request);
        let response = verdict.response();
        self.requests.borrow_mut().push((request.clone(), verdict));
        response
    }

    fn event(&self, event: SurfaceEvent) {
        self.events.borrow_mut().push(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cookie_bridge::{import_from_surface, purge_after_handoff};
    use crate::origins::Origin;
    use crate::policy::{BlockReason, UnlistedHtml, WebFallbackMode};
    use rweb_protocol::cookie::SiteContext;

    const NOW: u64 = 1_800_000_000;

    fn config(url: &str) -> SurfaceConfig {
        SurfaceConfig {
            generation: SurfaceGeneration::new(3),
            url: url.into(),
            scroll: Scroll::default(),
            visible: true,
            bounds: SurfaceBounds {
                x: 0.0,
                y: 80.0,
                width: 800.0,
                height: 520.0,
            },
            ephemeral: true,
            devtools: false,
            cookies: Vec::new(),
        }
    }

    #[test]
    fn the_cookies_of_its_config_are_in_its_store_before_the_first_load() {
        let url = CookieUrl::parse("https://app.example/legacy").unwrap();
        let session = Cookie::parse("session=s; Path=/; HttpOnly", &url, NOW).unwrap();
        let mut c = config("https://app.example/legacy");
        c.cookies = vec![WebCookie::from_cookie(&session)];
        let surface = ScriptedSurface::new(c, Rc::new(RecordingListener::allowing()));
        assert_eq!(surface.cookie_store().len(), 1);
        assert_eq!(surface.cookie_store()[0].name, "session");
        assert!(surface.calls().is_empty(), "no call was needed");
        assert!(surface.current_url().is_none(), "nothing loaded yet");
    }

    #[test]
    fn a_sign_in_through_html_is_handed_back_with_its_cookie() {
        let policy = WebFallbackPolicy::new(
            WebFallbackMode::BrandedAppShell {
                primary_rust_origin: "https://app.example".into(),
                allowed_html_hosts: vec!["accounts.idp.example".into()],
                unlisted: UnlistedHtml::Block,
            },
            [] as [&str; 0],
        )
        .unwrap();
        let known = Rc::new(RefCell::new(KnownRustOrigins::new(&policy)));
        let listener = Rc::new(RecordingListener::with_rule(policy, known));
        let mut factory = ScriptedFactory::new();
        let mut surface = factory
            .create(
                config("https://accounts.idp.example/authorize?client=app"),
                listener.clone(),
            )
            .unwrap();
        assert_eq!(factory.surfaces().len(), 1);
        let driven = factory.last().unwrap();

        // The browser's own first load goes ahead.
        assert_eq!(driven.run_pending(), Some(NavigationResponse::Allow));
        assert_eq!(
            driven.current_url().as_deref(),
            Some("https://accounts.idp.example/authorize?client=app")
        );
        driven.set_title("Sign in");
        // The provider's pages, and a frame from elsewhere, go ahead.
        assert_eq!(
            driven.follow("https://accounts.idp.example/mfa"),
            NavigationResponse::Allow
        );
        assert_eq!(
            driven.request_navigation("https://captcha.other.example/frame", Frame::Sub),
            NavigationResponse::Allow
        );
        // A page off the allow-list does not.
        assert_eq!(
            driven.follow("https://ads.other.example/"),
            NavigationResponse::Cancel
        );
        // The callback sets the session in the surface's store, then lands on the app.
        driven
            .store_set_cookie(
                "https://app.example/auth/callback?code=ok",
                "session=s3cr3t; Secure; HttpOnly; SameSite=Lax; Path=/",
                NOW,
            )
            .unwrap();
        driven
            .store_set_cookie("https://accounts.idp.example/", "idp=1; Secure", NOW)
            .unwrap();
        assert_eq!(
            driven.follow("https://app.example/auth/callback?code=ok"),
            NavigationResponse::Cancel
        );
        assert_eq!(
            driven.current_url().as_deref(),
            Some("https://accounts.idp.example/mfa"),
            "the surface did not go there"
        );
        assert_eq!(
            listener.take_interceptions(),
            [
                NavigationVerdict::Block {
                    url: "https://ads.other.example/".into(),
                    reason: BlockReason::HostNotAllowed,
                },
                NavigationVerdict::HandBack {
                    url: "https://app.example/auth/callback?code=ok".into(),
                    site: SiteContext::CrossSiteNavigation,
                },
            ]
        );

        // The browser reads what the surface would send to the callback and imports it.
        let callback = "https://app.example/auth/callback?code=ok";
        let offered = surface.cookies_for_url(callback).unwrap();
        let import = import_from_surface(callback, &offered, NOW).unwrap();
        assert_eq!(import.cookies.len(), 1);
        let session = &import.cookies[0].cookie;
        assert_eq!((session.name(), session.value()), ("session", "s3cr3t"));
        assert!(session.is_http_only() && session.is_secure());
        // An ephemeral surface then forgets the provider's cookies.
        for cookie in purge_after_handoff(&surface.cookies().unwrap(), callback, true).unwrap() {
            surface.delete_cookie(&cookie).unwrap();
        }
        let left: Vec<String> = driven.cookie_store().into_iter().map(|c| c.name).collect();
        assert_eq!(left, ["session"]);

        // Every event came from this surface's generation.
        let events = listener.events();
        assert!(
            events
                .iter()
                .all(|e| e.generation() == SurfaceGeneration::new(3))
        );
        assert!(events.contains(&SurfaceEvent::TitleChanged {
            generation: SurfaceGeneration::new(3),
            title: PageTitle::new("Sign in"),
        }));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, SurfaceEvent::LoadFinished { .. }))
                .count(),
            2
        );
    }

    #[test]
    fn every_call_is_recorded_and_a_closed_surface_refuses() {
        let listener = Rc::new(RecordingListener::allowing());
        let mut s = ScriptedSurface::new(config("https://a.test/"), listener.clone());
        assert_eq!(s.generation(), SurfaceGeneration::new(3));
        s.run_pending();
        s.navigate("https://a.test/2").unwrap();
        assert_eq!(
            s.pending(),
            Some(Pending {
                url: "https://a.test/2".into(),
                by_browser: true
            })
        );
        assert_eq!(s.run_pending(), Some(NavigationResponse::Allow));
        assert!(listener.requests().iter().all(|(r, _)| r.by_browser));
        assert_eq!(
            listener.requests()[1].0.from.as_deref(),
            Some("https://a.test/")
        );
        s.go_back().unwrap();
        assert_eq!(
            s.pending(),
            Some(Pending {
                url: "https://a.test/".into(),
                by_browser: false
            })
        );
        s.run_pending();
        assert_eq!(s.current_url().as_deref(), Some("https://a.test/"));
        s.go_forward().unwrap();
        s.run_pending();
        assert_eq!(s.current_url().as_deref(), Some("https://a.test/2"));
        s.go_forward().unwrap();
        assert_eq!(s.pending(), None, "nothing further");
        s.reload().unwrap();
        assert!(s.pending().unwrap().by_browser);
        s.stop().unwrap();
        assert_eq!(s.pending(), None);
        let bounds = SurfaceBounds {
            x: 1.0,
            y: 2.0,
            width: 3.0,
            height: 4.0,
        };
        s.set_bounds(bounds).unwrap();
        s.set_visible(false).unwrap();
        s.focus().unwrap();
        assert_eq!(
            s.open_devtools(),
            Err(SurfaceError::Unsupported("open the developer tools here"))
        );
        let cookie = WebCookie {
            name: "a".into(),
            value: "1".into(),
            domain: "a.test".into(),
            host_only: true,
            path: "/".into(),
            secure: false,
            http_only: false,
            same_site: None,
            expires: None,
        };
        s.set_cookie(&cookie).unwrap();
        s.set_cookie(&WebCookie {
            value: "2".into(),
            ..cookie.clone()
        })
        .unwrap();
        assert_eq!(s.cookies().unwrap().len(), 1, "replaced, not added");
        assert_eq!(s.cookies_for_url("https://b.test/").unwrap(), []);
        s.delete_cookie(&cookie).unwrap();
        assert_eq!(s.cookies().unwrap(), []);
        assert_eq!((s.bounds(), s.is_visible()), (bounds, false));
        assert_eq!(
            s.take_calls(),
            [
                Call::Navigate("https://a.test/2".into()),
                Call::GoBack,
                Call::GoForward,
                Call::GoForward,
                Call::Reload,
                Call::Stop,
                Call::SetBounds(bounds),
                Call::SetVisible(false),
                Call::Focus,
                Call::OpenDevtools,
                Call::SetCookie(cookie.clone()),
                Call::SetCookie(WebCookie {
                    value: "2".into(),
                    ..cookie.clone()
                }),
                Call::Cookies,
                Call::CookiesForUrl("https://b.test/".into()),
                Call::DeleteCookie(cookie.clone()),
                Call::Cookies,
            ]
        );

        s.close();
        s.close();
        assert!(s.is_closed());
        assert_eq!(s.navigate("https://a.test/"), Err(SurfaceError::Closed));
        assert_eq!(s.cookies(), Err(SurfaceError::Closed));
        assert_eq!(
            s.calls(),
            [
                Call::Close,
                Call::Close,
                Call::Navigate("https://a.test/".into()),
                Call::Cookies
            ]
        );
        let heard = listener.events().len();
        s.set_title("late");
        s.load("https://a.test/late");
        assert_eq!(
            s.request_navigation("https://a.test/x", Frame::Top),
            NavigationResponse::Cancel
        );
        assert_eq!(listener.events().len(), heard, "nothing more is sent");
    }

    #[test]
    fn a_zoom_is_the_surface_s_and_stays_when_it_goes_on_or_is_refused() {
        let listener = Rc::new(RecordingListener::allowing());
        let mut factory = ScriptedFactory::new();
        let page = || config("https://a.test/");
        let mut s = factory.create(page(), listener.clone()).unwrap();
        assert!(s.can_zoom() && s.zoom() == 1.0);
        s.set_zoom(1.25).unwrap();
        s.run_pending();
        s.follow("https://a.test/next");
        assert_eq!(s.zoom(), 1.25);
        assert_eq!(s.calls(), [Call::SetZoom(1.25)]);

        let mut factory = factory.without_zoom();
        let mut s = factory.create(page(), listener).unwrap();
        assert!(!s.can_zoom());
        assert_eq!(s.set_zoom(1.25), Err(SurfaceError::Unsupported(NO_ZOOM)));
        assert_eq!(s.zoom(), 1.0);
        s.close();
        assert_eq!(s.set_zoom(1.25), Err(SurfaceError::Closed));
    }

    #[test]
    fn the_browsers_load_of_a_known_origin_is_not_handed_back() {
        let policy = WebFallbackPolicy::unrestricted();
        let known = Rc::new(RefCell::new(KnownRustOrigins::new(&policy)));
        known
            .borrow_mut()
            .note_served_frames(&Origin::parse("https://app.example").unwrap());
        let listener = Rc::new(RecordingListener::with_rule(policy, known));
        let s = ScriptedSurface::new(config("https://app.example/legacy-docs"), listener.clone());
        assert_eq!(s.run_pending(), Some(NavigationResponse::Allow));
        // A link in that page to the same origin goes back to the Rust engine.
        assert_eq!(
            s.follow("https://app.example/orders"),
            NavigationResponse::Cancel
        );
        assert_eq!(
            listener.take_interceptions(),
            [NavigationVerdict::HandBack {
                url: "https://app.example/orders".into(),
                site: SiteContext::SameSite,
            }]
        );
        s.scroll_to(Scroll { x: 0.0, y: 10.0 });
        s.request_new_window("https://elsewhere.example/");
        s.end_content_process();
        assert_eq!(s.current_url(), None);
        assert_eq!(s.scroll(), Scroll { x: 0.0, y: 10.0 });
        assert!(matches!(
            listener.events().last(),
            Some(SurfaceEvent::ContentProcessEnded { .. })
        ));
        assert!(matches!(
            s.store_set_cookie("nope", "a=1", NOW),
            Err(StoreCookieError::BadUrl(_))
        ));
        assert!(matches!(
            s.store_set_cookie("http://app.example/", "a=1; Secure", NOW),
            Err(StoreCookieError::Refused(
                SetCookieError::SecureFromInsecure
            ))
        ));
        s.store_set_cookie("https://app.example/", "a=1", NOW)
            .unwrap();
        s.store_set_cookie("https://app.example/", "a=1; Max-Age=0", NOW)
            .unwrap();
        assert!(
            s.cookie_store().is_empty(),
            "an expired cookie deletes its match"
        );
    }
}
