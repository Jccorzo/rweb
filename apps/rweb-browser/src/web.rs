//! HTML pages in a browser tab: what the browser process shares about them ([`WebProfile`]:
//! the fallback policy, the known Rust origins, the cookie jar) and a window's web surfaces
//! ([`WebSurfaces`]).
//!
//! The rules live in `rweb_webview`; this module applies them. A tab never holds a web view
//! itself: it holds the [`SurfaceId`] of one in its slot (see [`crate::tab::Slot::Web`]), and
//! [`WebSurfaces`] owns the window's [`SurfacePool`] and the surfaces a backend made. Every
//! move goes through [`SurfacePool::apply`], and [`WebSurfaces`] carries out the effects it
//! returns in one place (create, navigate, show or hide, hibernate, destroy).
//!
//! # Which are shown, and where
//!
//! The window says which tabs are on the screen ([`WebSurfaces::set_shown`], up to
//! [`MAX_SHOWN_SURFACES`]; [`WebSurfaces::set_active`] says it of one), where each is ([`WebSurfaces::place_many`], or
//! [`WebSurfaces::place`] for one page area they all fill) and which of them moves on or off
//! the screen ([`WebSurfaces::set_in_flight`]). All of it is said of tabs, not of surfaces: a
//! tab whose page is still loading, or is not HTML, has no surface, and the one it opens later
//! starts as the tab is then.
//!
//! In a window that gives each tab a place of its own, the place of a tab that comes on the screen
//! is the one it had when it left, until the window has drawn it once more. A web view lies over all
//! that the window draws, so it shows when its tab was placed, not before. Only where one tab alone
//! comes for another that was alone does it show at once: it is where that one was.
//!
//! How large a surface shows its pages is said of that surface, by the tab that has it
//! ([`WebSurfaces::set_zoom`]), and holds for each web view that is made for it.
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
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::rc::Rc;

use rweb_protocol::url::{ParsedUrl, parse_url};
use rweb_runtime::cookies::CookieJar;
use rweb_webview::cookie_bridge::{
    Dropped, WebCookie, export_to_surface, import_from_surface, purge_after_handoff,
};
use rweb_webview::lifecycle::{
    DEFAULT_MAX_HIDDEN_LIVE, Effect, MAX_SHOWN_SURFACES, MoveError, SurfaceMove, Transition,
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
    /// The tabs on the screen, with a surface or without.
    shown: BTreeSet<TabKey>,
    /// The tabs that move on or off the screen, with a surface or without.
    in_flight: BTreeSet<TabKey>,
    /// The tabs that came on the screen, or landed there, and were not placed since.
    unplaced: BTreeSet<TabKey>,
    /// Whether the window gives each tab a place of its own.
    places_tabs: bool,
    /// Where the page area is: the web view of a tab without a place of its own sits there.
    page_area: Placement,
    /// Where each tab placed on its own is, while it is shown or has a surface.
    placements: BTreeMap<TabKey, Placement>,
    /// How many times as large as by themselves the surfaces show their pages that do not show them so.
    zooms: BTreeMap<SurfaceId, f64>,
    devtools: bool,
}

impl Backend {
    /// The surface tab `key` has.
    fn surface_of(&self, key: TabKey) -> Option<SurfaceId> {
        self.owners
            .iter()
            .find(|(_, owner)| **owner == key)
            .map(|(id, _)| *id)
    }

    /// Whether the web view of tab `key` waits, though the tab is on the screen: until the tab has
    /// landed, and was placed there.
    fn waits(&self, key: TabKey) -> bool {
        self.in_flight.contains(&key) || self.unplaced.contains(&key)
    }

    /// Where surface `id` sits: where its tab was last placed, else the page area.
    fn bounds_of(&self, id: SurfaceId) -> SurfaceBounds {
        self.owners
            .get(&id)
            .and_then(|key| self.placements.get(key))
            .unwrap_or(&self.page_area)
            .bounds()
            .unwrap_or_default()
    }

    /// Tab `key` is at `place`.
    fn put(&mut self, key: TabKey, place: Placement) {
        self.unplaced.remove(&key);
        if self.placements.insert(key, place) != Some(place)
            && let Some(bounds) = place.bounds()
            && let Some(s) = self.surface_of(key).and_then(|id| self.live.get_mut(&id))
        {
            // As in [`WebSurfaces::place`].
            let _ = s.set_bounds(bounds);
        }
    }

    /// Surface `id` is closed: no tab has it any more.
    fn disown(&mut self, id: SurfaceId) {
        self.owners.remove(&id);
        self.zooms.remove(&id);
        self.forget_places();
    }

    /// Drops the places of tabs that are neither shown nor have a surface.
    fn forget_places(&mut self) {
        let (shown, owners) = (&self.shown, &self.owners);
        self.placements
            .retain(|key, _| shown.contains(key) || owners.values().any(|owner| owner == key));
    }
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
            shown: BTreeSet::new(),
            in_flight: BTreeSet::new(),
            unplaced: BTreeSet::new(),
            places_tabs: false,
            page_area: Placement::default(),
            placements: BTreeMap::new(),
            zooms: BTreeMap::new(),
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

    /// The tab `key` is the only one on the screen (or none is): its surface is shown, any other
    /// hidden.
    pub fn set_active(&self, key: Option<TabKey>) {
        // A web view that cannot be made again is closed; there is nothing to show instead.
        let _ = self.set_shown(key.as_slice());
    }

    /// The tabs `keys` are the ones on the screen: their surfaces are shown, any other hidden.
    /// A tab without a surface counts too, and one it opens later is shown. Once the window has
    /// placed tabs ([`WebSurfaces::place_many`]), the surface of one that comes is shown when the
    /// window places it next, or at once where one tab alone comes for another. More than
    /// [`MAX_SHOWN_SURFACES`] tabs are refused, and nothing changes. A web view that could not
    /// be made or shown is an error too, once the others are; one not made is closed. Without
    /// a backend there is nothing to show, and that is `Ok`.
    pub fn set_shown(&self, keys: &[TabKey]) -> Result<(), WebError> {
        let keys: BTreeSet<TabKey> = keys.iter().copied().collect();
        if keys.len() > MAX_SHOWN_SURFACES {
            return Err(WebError::Move(MoveError::TooManyShown {
                count: keys.len(),
                max: MAX_SHOWN_SURFACES,
            }));
        }
        let (owned, waiting): (_, Vec<SurfaceId>) = {
            let mut guard = self.backend.borrow_mut();
            let Some(b) = guard.as_mut() else {
                return Ok(());
            };
            // As in the pool: a tab that is not on the screen has nowhere to land.
            b.in_flight.retain(|key| keys.contains(key));
            let came: Vec<TabKey> = keys.difference(&b.shown).copied().collect();
            if b.places_tabs {
                let alone =
                    |tabs: &BTreeSet<TabKey>| tabs.first().copied().filter(|_| tabs.len() == 1);
                let place = alone(&b.shown).filter(|from| !b.unplaced.contains(from));
                let place = place.and_then(|from| b.placements.get(&from).copied());
                b.unplaced.extend(&came);
                if let (Some(to), Some(place)) = (alone(&keys), place) {
                    b.put(to, place);
                }
            }
            b.unplaced.retain(|key| keys.contains(key));
            b.shown = keys;
            b.forget_places();
            let waiting = came.iter().filter(|key| b.waits(**key));
            let waiting = waiting.filter_map(|key| b.surface_of(*key)).collect();
            let owned = b.shown.iter().filter_map(|k| b.surface_of(*k)).collect();
            (owned, waiting)
        };
        for id in waiting {
            let _ = self.apply(SurfaceMove::SetInFlight { id, flying: true }, None);
        }
        self.apply(SurfaceMove::SetShown(owned), None).map(|_| ())
    }

    /// The tab `key` started moving on or off the screen, or across another one there, or landed. The
    /// window draws the tab while it moves, and a web view is above everything the window draws: its
    /// surface hides, alone, until it lands, and is placed where it landed if the window places tabs.
    /// A tab may start before it is shown; one that is not among those shown next has landed.
    pub fn set_in_flight(&self, key: TabKey, flying: bool) {
        let (owned, flying) = {
            let mut guard = self.backend.borrow_mut();
            let Some(b) = guard.as_mut() else { return };
            if flying {
                b.in_flight.insert(key);
            } else if b.in_flight.remove(&key) && b.places_tabs && b.shown.contains(&key) {
                b.unplaced.insert(key);
            }
            (b.surface_of(key), b.waits(key))
        };
        if let Some(id) = owned {
            let _ = self.apply(SurfaceMove::SetInFlight { id, flying }, None);
        }
    }

    /// Opens a surface for tab `key` at `url`, scrolled to `scroll` once loaded, with
    /// `cookies` in its store first; shown, beside any others, if the tab is on the screen, and
    /// in flight if the tab is.
    pub fn open(
        &self,
        key: TabKey,
        url: &str,
        scroll: Scroll,
        cookies: Vec<WebCookie>,
    ) -> Result<SurfaceId, WebError> {
        let url = url.to_owned();
        let (shown, flying) = {
            let guard = self.backend.borrow();
            let b = guard.as_ref().ok_or(WebError::NoBackend)?;
            (b.shown.contains(&key), b.waits(key))
        };
        let mv = if shown {
            SurfaceMove::OpenBeside {
                url,
                scroll,
                flying,
            }
        } else {
            SurfaceMove::Open {
                url,
                scroll,
                show: false,
            }
        };
        let t = self.apply(mv, Some((key, cookies)))?;
        let id = t.opened.ok_or(WebError::NoBackend)?;
        if flying {
            // Also for a tab not on the screen yet: it may be shown while it still moves.
            let _ = self.apply(SurfaceMove::SetInFlight { id, flying }, None);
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
            None,
        )
        .map(|_| ())
    }

    /// Whether surface `id` can show its pages larger or smaller ([`WebSurfaces::set_zoom`]). It is its web
    /// view that says so: while it has none, nothing can.
    pub fn can_zoom(&self, id: SurfaceId) -> bool {
        let guard = self.backend.borrow();
        let surface = guard.as_ref().and_then(|b| b.live.get(&id));
        surface.is_some_and(|s| s.can_zoom())
    }

    /// Surface `id` shows its pages `factor` times as large as they are by themselves from now on, whichever
    /// it goes to, and also in a web view that is made for it later. A web view is told once for each change.
    pub fn set_zoom(&self, id: SurfaceId, factor: f64) {
        let mut guard = self.backend.borrow_mut();
        let Some(b) = guard.as_mut().filter(|b| b.owners.contains_key(&id)) else {
            return;
        };
        let before = if factor == 1.0 {
            b.zooms.remove(&id)
        } else {
            b.zooms.insert(id, factor)
        };
        if before.unwrap_or(1.0) != factor
            && let Some(s) = b.live.get_mut(&id)
        {
            // One that cannot shows its pages as they are, and says so before anybody asks.
            let _ = s.set_zoom(factor);
        }
    }

    /// Closes surface `id` for good (its tab closed, or went back to the Rust engine).
    pub fn close(&self, id: SurfaceId) {
        let _ = self.apply(SurfaceMove::Close(id), None);
        if let Some(b) = self.backend.borrow_mut().as_mut() {
            b.disown(id);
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
        self.apply(mv, None).is_ok()
    }

    /// Surface `id`'s web view of `generation` reported its scroll offset; `false` when that
    /// web view is no longer the surface's.
    pub fn scrolled(&self, id: SurfaceId, generation: SurfaceGeneration, scroll: Scroll) -> bool {
        let mv = SurfaceMove::Scrolled {
            id,
            generation,
            scroll,
        };
        self.apply(mv, None).is_ok()
    }

    /// The number of overlays open over the page area (the window owns the count): no
    /// surface is visible while one is.
    pub fn set_overlays(&self, n: usize) {
        let _ = self.apply(SurfaceMove::Overlays(n), None);
    }

    /// The page area is at `bounds` (logical pixels from the window's top-left corner) on a
    /// display of `scale` device pixels per logical pixel: the window reports it every frame,
    /// and the web views move only when either changed (see [`Placement`]). Returns whether
    /// either did. It is where the page of the active tab is: a web view sits there unless
    /// [`WebSurfaces::place_many`] gave its tab a place of its own.
    pub fn place(&self, bounds: SurfaceBounds, scale: f64) -> bool {
        let mut guard = self.backend.borrow_mut();
        let Some(b) = guard.as_mut() else {
            return false;
        };
        let Some(bounds) = b.page_area.place(bounds, scale) else {
            return false;
        };
        for (id, s) in &mut b.live {
            let own = b.owners.get(id).and_then(|key| b.placements.get(key));
            if own.is_none() {
                // A web view that cannot move now is moved on the next change; its error is
                // the backend's to report.
                let _ = s.set_bounds(bounds);
            }
        }
        true
    }

    /// Each tab of `areas` has its page at the bounds beside it, on a display of `scale`: the
    /// window reports it every frame, and only the web views whose own bounds, or the scale,
    /// changed move. Returns how many moved. A tab keeps its place while it is shown or has a
    /// surface, so a web view made for it later (its page is still loading, or its surface
    /// sleeps) starts there; a tab of `areas` without a web view moves nothing. The web view of a
    /// tab that came on the screen since the last time shows now that it is in its place.
    pub fn place_many(&self, areas: &[(TabKey, SurfaceBounds)], scale: f64) -> usize {
        let mut guard = self.backend.borrow_mut();
        let Some(b) = guard.as_mut() else {
            return 0;
        };
        b.places_tabs = true;
        let mut moved = 0;
        let mut there = Vec::new();
        for (key, bounds) in areas {
            if b.unplaced.remove(key) && !b.waits(*key) {
                there.extend(b.surface_of(*key));
            }
            let placement = b.placements.entry(*key).or_default();
            let Some(bounds) = placement.place(*bounds, scale) else {
                continue;
            };
            let id = b.surface_of(*key);
            if let Some(s) = id.and_then(|id| b.live.get_mut(&id))
                && s.set_bounds(bounds).is_ok()
            {
                moved += 1;
            }
        }
        drop(guard);
        for id in there {
            let _ = self.apply(SurfaceMove::SetInFlight { id, flying: false }, None);
        }
        moved
    }

    /// Where the page area was last placed ([`WebSurfaces::place`]), if anywhere yet.
    pub fn bounds(&self) -> Option<SurfaceBounds> {
        self.backend.borrow().as_ref()?.page_area.bounds()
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

    /// Whether `id` is visible: live, its tab on the screen, in its place there and not in flight,
    /// no overlay open.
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
    /// sent somewhere, shown, hidden and closed. A surface the move opens is `opener`'s: its
    /// tab's, with the cookies that go into its store.
    fn apply(
        &self,
        mv: SurfaceMove,
        opener: Option<(TabKey, Vec<WebCookie>)>,
    ) -> Result<Transition, WebError> {
        let mut guard = self.backend.borrow_mut();
        let b = guard.as_mut().ok_or(WebError::NoBackend)?;
        let t = b.pool.apply(mv).map_err(WebError::Move)?;
        let mut cookies = Vec::new();
        if let (Some(id), Some((key, its))) = (t.opened, opener) {
            b.owners.insert(id, key);
            cookies = its;
        }
        let mut failure = None;
        // Web views that could not be made.
        let mut unmade = Vec::new();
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
                        bounds: b.bounds_of(*id),
                        ephemeral: self.profile.is_ephemeral(),
                        devtools: b.devtools,
                        cookies: if t.opened == Some(*id) {
                            std::mem::take(&mut cookies)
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
                        Ok(mut surface) => {
                            if let Some(factor) = b.zooms.get(id) {
                                // As in [`WebSurfaces::set_zoom`].
                                let _ = surface.set_zoom(*factor);
                            }
                            if let Some(mut old) = b.live.insert(*id, surface) {
                                old.close();
                            }
                            Ok(())
                        }
                        Err(e) => {
                            unmade.push(*id);
                            Err(e)
                        }
                    }
                }
                Effect::Navigate { id, url, .. } => match b.live.get_mut(id) {
                    Some(s) => s.navigate(url),
                    None => Ok(()),
                },
                Effect::SetVisible { id, visible, .. } => match b.live.get_mut(id) {
                    Some(s) => s.set_visible(*visible),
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
        // A web view that could not be made leaves nothing behind in the pool.
        for id in unmade {
            let _ = b.pool.apply(SurfaceMove::Close(id));
            b.disown(id);
        }
        match failure {
            None => Ok(t),
            Some(e) => Err(WebError::Surface(e)),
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
