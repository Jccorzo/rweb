//! HTML pages in a browser tab: what the browser process shares about them ([`WebProfile`]:
//! the fallback policy, the known Rust origins, the cookie jar) and a window's web surfaces
//! ([`WebSurfaces`]).
//!
//! The rules live in `rweb_webview`; this module applies them. A tab never holds a web view
//! itself: it holds the [`SurfaceId`] of one in its slot (see [`crate::tab::Slot::Web`]), and
//! [`WebSurfaces`] owns the window's [`SurfacePool`] and the surfaces a backend made. Every
//! move goes through [`SurfacePool::apply`], and [`WebSurfaces`] carries out the effects it
//! returns in one place (create, navigate, show or hide, hibernate, destroy). The tab list
//! says which tab is in front ([`WebSurfaces::set_active`]); the surface of that tab is the
//! one shown.
//!
//! # What surfaces send
//!
//! A surface calls its listener from inside platform callbacks, where the tab may be borrowed.
//! So the listener (`Relay`) never touches a tab: it answers a navigation at once with the
//! navigation rule ([`rweb_webview::judge_navigation`]), queues any verdict other than "go"
//! and every event in an inbox ([`Inbound`]), and wakes the window (the embedder's
//! [`Signal`](crate::embedder::Signal)). The window hands the queue to the tabs on its next
//! turn ([`crate::tabs::Tabs::serve_web`], [`crate::tab::BrowserTab::serve_web`]). Everything
//! queued carries the generation of the web view that sent it; a tab drops what does not come
//! from its surface's current web view.
//!
//! # Without a backend
//!
//! A build or an embedder without a web view backend makes [`WebSurfaces`] without a factory:
//! an HTML page the policy would show is then a distinct state of the tab
//! ([`crate::tab::NotShown::NoWebView`]), never a panic and never the generic error.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::rc::Rc;

use rweb_protocol::url::{ParsedUrl, parse_url};
use rweb_runtime::cookies::CookieJar;
use rweb_webview::cookie_bridge::{
    Dropped, WebCookie, export_to_surface, import_from_surface, purge_after_handoff,
};
use rweb_webview::lifecycle::{
    DEFAULT_MAX_HIDDEN_LIVE, Effect, MoveError, SurfaceMove, Transition,
};
use rweb_webview::surface::{
    NavigationRequest, NavigationResponse, Scroll, SurfaceBounds, SurfaceConfig, SurfaceError,
    SurfaceEvent, SurfaceGeneration, SurfaceListener, WebSurface, WebSurfaceFactory,
};
use rweb_webview::{
    Decision, FallbackRequest, KnownRustOrigins, NavigationVerdict, Origin, Placement, PolicyError,
    SurfaceId, SurfacePool, SurfaceState, WebFallbackMode, WebFallbackPolicy, judge_navigation,
};

use crate::embedder::BrowserEmbedder;

/// The most items a window's inbox holds; past it, what surfaces send is dropped (a page
/// flooding scroll or title events cannot grow memory).
pub const MAX_INBOX: usize = 256;

/// What the browser process shares about HTML pages: the policy, the one set of known Rust
/// origins, the one cookie jar (the profile's, which the network thread applies), and whether
/// web surfaces keep anything after a sign-in is handed back.
pub struct WebProfile {
    mode: WebFallbackMode,
    policy: WebFallbackPolicy,
    known: RefCell<KnownRustOrigins>,
    jar: CookieJar,
    ephemeral: bool,
}

impl fmt::Debug for WebProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebProfile")
            .field("mode", &self.mode_name())
            .field("known", &self.known_origins())
            .field("ephemeral", &self.ephemeral)
            .finish_non_exhaustive()
    }
}

impl Default for WebProfile {
    /// [`WebFallbackMode::UnrestrictedPublic`], no native origins, a jar of its own.
    fn default() -> Self {
        Self::new(
            WebFallbackMode::UnrestrictedPublic,
            [] as [&str; 0],
            CookieJar::default(),
        )
        .unwrap_or_else(|_| unreachable!("the unrestricted mode has nothing to refuse"))
    }
}

impl WebProfile {
    /// The profile for `mode` and `native_origins` (validated by
    /// [`WebFallbackPolicy::new`]), over `jar`.
    pub fn new<S: AsRef<str>>(
        mode: WebFallbackMode,
        native_origins: impl IntoIterator<Item = S>,
        jar: CookieJar,
    ) -> Result<Self, PolicyError> {
        let policy = WebFallbackPolicy::new(mode.clone(), native_origins)?;
        Ok(Self {
            known: RefCell::new(KnownRustOrigins::new(&policy)),
            mode,
            policy,
            jar,
            ephemeral: false,
        })
    }

    /// The same profile whose web surfaces keep nothing: their storage does not outlive them,
    /// and a surface that hands a sign-in back deletes every cookie not for the origin it
    /// handed back to.
    #[must_use]
    pub fn ephemeral(mut self, ephemeral: bool) -> Self {
        self.ephemeral = ephemeral;
        self
    }

    /// The policy.
    pub fn policy(&self) -> &WebFallbackPolicy {
        &self.policy
    }

    /// The mode's name, as devtools show it.
    pub fn mode_name(&self) -> &'static str {
        match self.mode {
            WebFallbackMode::UnrestrictedPublic => "UnrestrictedPublic",
            WebFallbackMode::BrandedAppShell { .. } => "BrandedAppShell",
            WebFallbackMode::EnterpriseZeroTrust { .. } => "EnterpriseZeroTrust",
        }
    }

    /// The cookie jar.
    pub fn jar(&self) -> &CookieJar {
        &self.jar
    }

    /// Whether web surfaces keep nothing (see [`WebProfile::ephemeral`]).
    pub fn is_ephemeral(&self) -> bool {
        self.ephemeral
    }

    /// How many origins are known to serve rweb frames.
    pub fn known_origins(&self) -> usize {
        self.known.borrow().len()
    }

    /// Whether `url` is on a known Rust origin.
    pub fn is_known(&self, url: &ParsedUrl) -> bool {
        self.known.borrow().contains(url)
    }

    /// `origin` (`scheme://host[:port]`) has just served rweb frames.
    pub fn note_served_frames(&self, origin: &str) {
        if let Ok(o) = Origin::parse(origin) {
            self.known.borrow_mut().note_served_frames(&o);
        }
    }

    /// The policy's decision on `request`.
    pub fn decide(&self, request: &FallbackRequest<'_>) -> Decision {
        self.policy.decide(request)
    }

    /// The navigation rule's verdict on what a surface is about to do.
    pub fn judge(&self, request: &NavigationRequest) -> NavigationVerdict {
        judge_navigation(&self.policy, &self.known.borrow(), request)
    }

    /// The jar's cookies for a web surface about to show `url`: when `url` is on a known Rust
    /// origin (one of its own HTML pages), that origin's cookies a same-site request to the
    /// page carries; for any other origin, none.
    pub fn cookies_for_surface(&self, url: &str) -> Vec<WebCookie> {
        let Ok(parsed) = parse_url(url) else {
            return Vec::new();
        };
        if !self.is_known(&parsed) {
            return Vec::new();
        }
        let origin = Origin::of(&parsed);
        let cookies = self.jar.cookies_for_host(origin.host());
        export_to_surface(origin.as_str(), url, &cookies, self.jar.now()).unwrap_or_default()
    }
}

/// A tab's key with its window's surfaces: which tab a surface belongs to.
pub type TabKey = u64;

/// What a surface sent, waiting for its tab.
#[derive(Clone, Debug, PartialEq)]
pub enum Inbound {
    /// The navigation rule cancelled a top-frame navigation with this verdict: the tab acts on
    /// it (hand it back to the Rust engine, open it outside, block it).
    Intercepted {
        /// The web view that asked.
        generation: SurfaceGeneration,
        /// The verdict (never [`NavigationVerdict::Proceed`]).
        verdict: NavigationVerdict,
    },
    /// Something happened in the page.
    Event(SurfaceEvent),
}

impl Inbound {
    /// The web view that sent it.
    pub fn generation(&self) -> SurfaceGeneration {
        match self {
            Self::Intercepted { generation, .. } => *generation,
            Self::Event(e) => e.generation(),
        }
    }
}

type Inbox = Rc<RefCell<VecDeque<(SurfaceId, Inbound)>>>;

/// A surface's listener. See the module documentation.
struct Relay {
    id: SurfaceId,
    profile: Rc<WebProfile>,
    inbox: Inbox,
    embedder: Rc<BrowserEmbedder>,
}

impl Relay {
    fn queue(&self, item: Inbound) {
        let mut inbox = self.inbox.borrow_mut();
        if inbox.len() < MAX_INBOX {
            inbox.push_back((self.id, item));
        }
        drop(inbox);
        self.embedder.wake();
    }
}

impl SurfaceListener for Relay {
    fn navigation_requested(&self, request: &NavigationRequest) -> NavigationResponse {
        let verdict = self.profile.judge(request);
        let response = verdict.response();
        if verdict != NavigationVerdict::Proceed {
            self.queue(Inbound::Intercepted {
                generation: request.generation,
                verdict,
            });
        }
        response
    }

    fn event(&self, event: SurfaceEvent) {
        self.queue(Inbound::Event(event));
    }
}

/// Makes web surfaces for [`WebSurfaces`]: any [`WebSurfaceFactory`].
pub trait SurfaceMaker {
    /// A surface for `config`, sending to `listener`.
    fn make(
        &mut self,
        config: SurfaceConfig,
        listener: Rc<dyn SurfaceListener>,
    ) -> Result<Box<dyn WebSurface>, SurfaceError>;
}

impl<F> SurfaceMaker for F
where
    F: WebSurfaceFactory,
    F::Surface: 'static,
{
    fn make(
        &mut self,
        config: SurfaceConfig,
        listener: Rc<dyn SurfaceListener>,
    ) -> Result<Box<dyn WebSurface>, SurfaceError> {
        Ok(Box::new(self.create(config, listener)?))
    }
}

/// Why a web surface could not be opened or moved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebError {
    /// This build or embedder has no web view backend.
    NoBackend,
    /// The backend failed.
    Surface(SurfaceError),
    /// The pool refused the move.
    Move(MoveError),
}

impl fmt::Display for WebError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoBackend => f.write_str("this build has no web view to show HTML pages"),
            Self::Surface(e) => write!(f, "{e}"),
            Self::Move(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for WebError {}

/// What crossed when a surface handed a navigation back. See
/// [`WebSurfaces::bring_cookies_back`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CookiesBack {
    /// How many cookies entered the jar.
    pub stored: usize,
    /// Those left out, and why.
    pub dropped: Vec<Dropped>,
    /// How many the surface deleted afterwards (an ephemeral profile).
    pub purged: usize,
}

struct Backend {
    maker: Box<dyn SurfaceMaker>,
    pool: SurfacePool,
    live: BTreeMap<SurfaceId, Box<dyn WebSurface>>,
    owners: BTreeMap<SurfaceId, TabKey>,
    active: Option<TabKey>,
    /// Where the page area is: every web view sits there.
    placement: Placement,
    devtools: bool,
}

/// One window's web surfaces. See the module documentation.
pub struct WebSurfaces {
    profile: Rc<WebProfile>,
    embedder: Rc<BrowserEmbedder>,
    inbox: Inbox,
    next_key: Cell<TabKey>,
    backend: RefCell<Option<Backend>>,
}

impl fmt::Debug for WebSurfaces {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebSurfaces")
            .field("profile", &self.profile)
            .field("backend", &self.has_backend())
            .field("inbox", &self.inbox.borrow().len())
            .finish_non_exhaustive()
    }
}

impl WebSurfaces {
    /// A window's surfaces under `profile`, waking the window and queueing addresses for the
    /// system browser through `embedder`, without a backend (see
    /// [`WebSurfaces::with_backend`]).
    pub fn new(profile: Rc<WebProfile>, embedder: Rc<BrowserEmbedder>) -> Self {
        Self {
            profile,
            embedder,
            inbox: Rc::default(),
            next_key: Cell::new(0),
            backend: RefCell::new(None),
        }
    }

    /// The same, making surfaces with `factory`, keeping at most
    /// [`DEFAULT_MAX_HIDDEN_LIVE`] hidden ones live.
    #[must_use]
    pub fn with_backend(self, factory: impl SurfaceMaker + 'static) -> Self {
        self.with_backend_and_cap(factory, DEFAULT_MAX_HIDDEN_LIVE)
    }

    /// The same, making surfaces with `factory`, keeping at most `max_hidden_live` hidden
    /// ones live (the least recently used beyond it are hibernated).
    #[must_use]
    pub fn with_backend_and_cap(
        self,
        factory: impl SurfaceMaker + 'static,
        max_hidden_live: usize,
    ) -> Self {
        *self.backend.borrow_mut() = Some(Backend {
            maker: Box::new(factory),
            pool: SurfacePool::new(max_hidden_live),
            live: BTreeMap::new(),
            owners: BTreeMap::new(),
            active: None,
            placement: Placement::default(),
            devtools: cfg!(debug_assertions),
        });
        self
    }

    /// The profile.
    pub fn profile(&self) -> &Rc<WebProfile> {
        &self.profile
    }

    /// Whether a backend makes surfaces.
    pub fn has_backend(&self) -> bool {
        self.backend.borrow().is_some()
    }

    /// A key for a new tab.
    pub fn register(&self) -> TabKey {
        let key = self.next_key.get() + 1;
        self.next_key.set(key);
        key
    }

    /// The tab `key` is the one in front (or none is): its surface is shown, any other
    /// hidden. The tab list calls this on every select, new tab and close.
    pub fn set_active(&self, key: Option<TabKey>) {
        let target = {
            let mut guard = self.backend.borrow_mut();
            let Some(b) = guard.as_mut() else { return };
            b.active = key;
            let owned = key.and_then(|k| {
                b.owners
                    .iter()
                    .find(|(_, owner)| **owner == k)
                    .map(|(id, _)| *id)
            });
            match owned {
                Some(id) => Some(SurfaceMove::Show(id)),
                None => b.pool.shown().map(SurfaceMove::Hide),
            }
        };
        if let Some(mv) = target {
            let _ = self.apply(mv, Vec::new());
        }
    }

    /// Opens a surface for tab `key` at `url`, scrolled to `scroll` once loaded, with
    /// `cookies` in its store first; shown if the tab is in front.
    pub fn open(
        &self,
        key: TabKey,
        url: &str,
        scroll: Scroll,
        cookies: Vec<WebCookie>,
    ) -> Result<SurfaceId, WebError> {
        let show = self
            .backend
            .borrow()
            .as_ref()
            .ok_or(WebError::NoBackend)?
            .active
            == Some(key);
        let t = self.apply(
            SurfaceMove::Open {
                url: url.to_owned(),
                scroll,
                show,
            },
            cookies,
        )?;
        let id = t.opened.ok_or(WebError::NoBackend)?;
        if let Some(b) = self.backend.borrow_mut().as_mut() {
            b.owners.insert(id, key);
        }
        Ok(id)
    }

    /// Sends surface `id` to `url` (the browser's own load).
    pub fn navigate(&self, id: SurfaceId, url: &str) -> Result<(), WebError> {
        self.apply(
            SurfaceMove::Navigate {
                id,
                url: url.to_owned(),
            },
            Vec::new(),
        )
        .map(|_| ())
    }

    /// Closes surface `id` for good (its tab closed, or went back to the Rust engine).
    pub fn close(&self, id: SurfaceId) {
        let _ = self.apply(SurfaceMove::Close(id), Vec::new());
        if let Some(b) = self.backend.borrow_mut().as_mut() {
            b.owners.remove(&id);
        }
    }

    /// Surface `id`'s web view of `generation` reported that it shows `url`; `false` (and
    /// nothing changed) when that web view is no longer the surface's.
    pub fn committed(&self, id: SurfaceId, generation: SurfaceGeneration, url: &str) -> bool {
        let mv = SurfaceMove::Committed {
            id,
            generation,
            url: url.to_owned(),
        };
        self.apply(mv, Vec::new()).is_ok()
    }

    /// Surface `id`'s web view of `generation` reported its scroll offset; `false` when that
    /// web view is no longer the surface's.
    pub fn scrolled(&self, id: SurfaceId, generation: SurfaceGeneration, scroll: Scroll) -> bool {
        let mv = SurfaceMove::Scrolled {
            id,
            generation,
            scroll,
        };
        self.apply(mv, Vec::new()).is_ok()
    }

    /// The number of overlays open over the page area (the window owns the count): no
    /// surface is visible while one is.
    pub fn set_overlays(&self, n: usize) {
        let _ = self.apply(SurfaceMove::Overlays(n), Vec::new());
    }

    /// The page area is at `bounds` (logical pixels from the window's top-left corner) on a
    /// display of `scale` device pixels per logical pixel: the window reports it every frame,
    /// and the web views move only when either changed (see [`Placement`]). Returns whether
    /// they moved.
    pub fn place(&self, bounds: SurfaceBounds, scale: f64) -> bool {
        let mut guard = self.backend.borrow_mut();
        let Some(b) = guard.as_mut() else {
            return false;
        };
        let Some(bounds) = b.placement.place(bounds, scale) else {
            return false;
        };
        for s in b.live.values_mut() {
            // A web view that cannot move now is moved on the next change; its error is the
            // backend's to report.
            let _ = s.set_bounds(bounds);
        }
        true
    }

    /// Where the web views were last placed, if anywhere yet.
    pub fn bounds(&self) -> Option<SurfaceBounds> {
        self.backend.borrow().as_ref()?.placement.bounds()
    }

    /// The generation of `id`'s web view, if it is live.
    pub fn generation(&self, id: SurfaceId) -> Option<SurfaceGeneration> {
        self.backend.borrow().as_ref()?.pool.generation(id)
    }

    /// Where `id` is in its life.
    pub fn state(&self, id: SurfaceId) -> SurfaceState {
        self.backend
            .borrow()
            .as_ref()
            .map_or(SurfaceState::Closed, |b| b.pool.state(id))
    }

    /// Whether `id` is visible: live, its tab in front, no overlay open.
    pub fn is_visible(&self, id: SurfaceId) -> bool {
        self.backend
            .borrow()
            .as_ref()
            .is_some_and(|b| b.pool.is_visible(id))
    }

    /// How many surfaces are live (a web view exists).
    pub fn live(&self) -> usize {
        self.backend.borrow().as_ref().map_or(0, |b| b.live.len())
    }

    /// Runs `f` on `id`'s web view, if it is live. `f` must not reach the tabs.
    pub fn with_surface<R>(
        &self,
        id: SurfaceId,
        f: impl FnOnce(&mut dyn WebSurface) -> R,
    ) -> Option<R> {
        let mut guard = self.backend.borrow_mut();
        let surface = guard.as_mut()?.live.get_mut(&id)?;
        Some(f(surface.as_mut()))
    }

    /// The cookie bridge on a hand-back from surface `id` to `url`: the surface's cookies
    /// that apply to `url` enter the jar (each read again by the storage rules), and in an
    /// ephemeral profile the surface then deletes every cookie that is not for `url`'s host.
    pub fn bring_cookies_back(&self, id: SurfaceId, url: &str) -> Result<CookiesBack, String> {
        let cookies = self
            .with_surface(id, |s| s.cookies())
            .ok_or("the web view is gone")?
            .map_err(|e| e.to_string())?;
        let jar = self.profile.jar();
        let import = import_from_surface(url, &cookies, jar.now()).map_err(|e| e.to_string())?;
        let mut back = CookiesBack {
            dropped: import.dropped,
            ..CookiesBack::default()
        };
        for c in &import.cookies {
            if jar.store(&import.url, &c.set_cookie).is_ok() {
                back.stored += 1;
            }
        }
        let purge = purge_after_handoff(&cookies, url, self.profile.is_ephemeral())
            .map_err(|e| e.to_string())?;
        for c in &purge {
            if self.with_surface(id, |s| s.delete_cookie(c)) == Some(Ok(())) {
                back.purged += 1;
            }
        }
        Ok(back)
    }

    /// Queues `url` for the system browser (the window opens it).
    pub fn open_externally(&self, url: &str) -> Result<(), String> {
        self.embedder.open_externally(url)
    }

    /// The oldest item surface `id` sent that nobody took yet.
    pub fn take_next(&self, id: SurfaceId) -> Option<Inbound> {
        let mut inbox = self.inbox.borrow_mut();
        let at = inbox.iter().position(|(i, _)| *i == id)?;
        inbox.remove(at).map(|(_, item)| item)
    }

    /// Drops what surfaces no tab holds sent.
    pub fn discard_unclaimed(&self, held: impl Fn(SurfaceId) -> bool) {
        self.inbox.borrow_mut().retain(|(id, _)| held(*id));
    }

    /// How many items wait in the inbox.
    pub fn pending(&self) -> usize {
        self.inbox.borrow().len()
    }

    /// Applies `mv` to the pool and carries out its effects: the one place surfaces are made,
    /// sent somewhere, shown, hidden and closed. `cookies` go into the store of the surface
    /// the move opens.
    fn apply(&self, mv: SurfaceMove, cookies: Vec<WebCookie>) -> Result<Transition, WebError> {
        let mut guard = self.backend.borrow_mut();
        let b = guard.as_mut().ok_or(WebError::NoBackend)?;
        let t = b.pool.apply(mv).map_err(WebError::Move)?;
        let mut failure = None;
        let mut cookies = Some(cookies);
        for effect in &t.effects {
            let result = match effect {
                Effect::Create {
                    id,
                    generation,
                    url,
                    scroll,
                    visible,
                } => {
                    let config = SurfaceConfig {
                        generation: *generation,
                        url: url.clone(),
                        scroll: *scroll,
                        visible: *visible,
                        bounds: b.placement.bounds().unwrap_or_default(),
                        ephemeral: self.profile.is_ephemeral(),
                        devtools: b.devtools,
                        cookies: if t.opened == Some(*id) {
                            cookies.take().unwrap_or_default()
                        } else {
                            Vec::new()
                        },
                    };
                    let relay = Rc::new(Relay {
                        id: *id,
                        profile: self.profile.clone(),
                        inbox: self.inbox.clone(),
                        embedder: self.embedder.clone(),
                    });
                    match b.maker.make(config, relay) {
                        Ok(surface) => {
                            if let Some(mut old) = b.live.insert(*id, surface) {
                                old.close();
                            }
                            Ok(())
                        }
                        Err(e) => Err((Some(*id), e)),
                    }
                }
                Effect::Navigate { id, url, .. } => match b.live.get_mut(id) {
                    Some(s) => s.navigate(url).map_err(|e| (None, e)),
                    None => Ok(()),
                },
                Effect::SetVisible { id, visible, .. } => match b.live.get_mut(id) {
                    Some(s) => s.set_visible(*visible).map_err(|e| (None, e)),
                    None => Ok(()),
                },
                Effect::Hibernate { id, .. } | Effect::Destroy { id, .. } => {
                    if let Some(mut s) = b.live.remove(id) {
                        s.close();
                    }
                    Ok(())
                }
            };
            if let Err(e) = result
                && failure.is_none()
            {
                failure = Some(e);
            }
        }
        match failure {
            None => Ok(t),
            Some((made, e)) => {
                // A web view that could not be made leaves nothing behind in the pool.
                if let Some(id) = made {
                    let _ = b.pool.apply(SurfaceMove::Close(id));
                    b.owners.remove(&id);
                }
                Err(WebError::Surface(e))
            }
        }
    }
}

impl Drop for WebSurfaces {
    fn drop(&mut self) {
        if let Some(b) = self.backend.get_mut().as_mut() {
            for (_, mut s) in std::mem::take(&mut b.live) {
                s.close();
            }
        }
    }
}
