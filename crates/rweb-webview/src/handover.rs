//! A web surface whose web view is built later, when a window is at hand.
//!
//! An OS web view is a child of a window, and [`WebSurfaceFactory::create`](crate::surface::WebSurfaceFactory::create) has no window to
//! give it: the browser's model makes surfaces while it handles a navigation, far from the
//! window. A backend that needs one hands the surface over explicitly. [`Handover`] is that
//! surface: it starts [`Attachment::Pending`], holding everything the browser asked of it,
//! and the window's next turn builds its web view ([`Handover::build`]), which then gets what
//! was asked, in order: the cookies first, then the bounds, the visibility and the zoom, then the
//! first page, then focus and developer tools.
//!
//! ```text
//!   Pending ──build ok──▶ Built ──close──▶ Closed
//!      │    ──build failed──▶ Failed ──close──▶ Closed
//!      └──────────close──────────────────────▶ Closed
//! ```
//!
//! [`Handover::build`] is the one place a surface moves out of `Pending`, and
//! [`WebSurface::close`] the one place it ends. Every [`WebSurface`] call is defined in every
//! state:
//!
//! | call | Pending | Built | Failed | Closed |
//! |---|---|---|---|---|
//! | navigate | the first page becomes this one | loaded (marked as the browser's) | the error | `Closed` |
//! | reload | nothing yet to reload: `Ok` | reloaded (marked) | the error | `Closed` |
//! | stop, back, forward | nothing loads yet, no history: `Ok` | the platform's answer | the error | `Closed` |
//! | bounds, visibility, focus | kept for the build | applied | the error | `Closed` |
//! | zoom | kept for the build (or `Unsupported` where the platform has none) | applied | the error | `Closed` |
//! | cookies | the cookies kept for the build | the platform's store | the error | `Closed` |
//! | developer tools | kept (or `Unsupported` when not allowed) | opened (or `Unsupported`) | the error | `Closed` |
//!
//! What the platform reports goes through [`Callbacks`], which the backend's platform
//! handlers share with the surface: it stamps the generation, tells the browser's own loads
//! from the page's ([`LoadMark`]), cuts titles, refuses new windows and goes silent once the
//! surface is closed. Everything here is plain Rust over [`NativeView`], so the moves are
//! tested without a web view.

use std::cell::RefCell;
use std::rc::Rc;

use rweb_protocol::cookie::CookieUrl;

use crate::cookie_bridge::WebCookie;
use crate::surface::{
    Frame, LoadMark, NO_ZOOM, NavigationRequest, NavigationResponse, PageTitle, SurfaceBounds,
    SurfaceConfig, SurfaceError, SurfaceEvent, SurfaceGeneration, SurfaceListener, WebSurface,
};

/// What a backend's built web view does: the platform calls under a [`WebSurface`], once the
/// view exists. Each answers [`SurfaceError::Unsupported`] where the platform cannot.
pub trait NativeView {
    /// Loads `url` in the top frame.
    fn load(&self, url: &str) -> Result<(), SurfaceError>;
    /// Loads the current page again.
    fn reload(&self) -> Result<(), SurfaceError>;
    /// Stops loading.
    fn stop(&self) -> Result<(), SurfaceError>;
    /// Goes back in its own history.
    fn go_back(&self) -> Result<(), SurfaceError>;
    /// Goes forward in its own history.
    fn go_forward(&self) -> Result<(), SurfaceError>;
    /// Moves and sizes it.
    fn set_bounds(&self, bounds: SurfaceBounds) -> Result<(), SurfaceError>;
    /// Shows or hides it.
    fn set_visible(&self, visible: bool) -> Result<(), SurfaceError>;
    /// Whether the platform's web views show their pages larger or smaller ([`NativeView::set_zoom`]): what
    /// is known before there is one.
    fn can_zoom() -> bool;
    /// Shows its pages this many times as large as they are by themselves, and the ones it goes to
    /// ([`WebSurface::set_zoom`]).
    fn set_zoom(&self, factor: f64) -> Result<(), SurfaceError>;
    /// Gives it the keyboard focus.
    fn focus(&self) -> Result<(), SurfaceError>;
    /// Every cookie its store holds.
    fn cookies(&self) -> Result<Vec<WebCookie>, SurfaceError>;
    /// Sets a cookie in its store.
    fn set_cookie(&self, cookie: &WebCookie) -> Result<(), SurfaceError>;
    /// Deletes a cookie from its store.
    fn delete_cookie(&self, cookie: &WebCookie) -> Result<(), SurfaceError>;
    /// Opens the developer tools.
    fn open_devtools(&self) -> Result<(), SurfaceError>;
}

/// What a surface waiting for its web view keeps of what the browser asked.
#[derive(Clone, Debug, PartialEq)]
pub struct Queued {
    /// The first page to load (the latest [`WebSurface::navigate`] replaces it).
    pub url: String,
    /// Whether it is to be shown.
    pub visible: bool,
    /// Where it is to sit.
    pub bounds: SurfaceBounds,
    /// How many times as large as they are by themselves it is to show its pages, if anybody said.
    pub zoom: Option<f64>,
    /// The cookies to put in its store before the first page.
    pub cookies: Vec<WebCookie>,
    /// Whether its storage must not outlive it.
    pub ephemeral: bool,
    /// Whether to give it the keyboard focus once built.
    pub focus: bool,
    /// Whether to open the developer tools once built.
    pub devtools: bool,
}

/// Where a [`Handover`] is in its life. See the module documentation.
#[derive(Debug)]
pub enum Attachment<V> {
    /// Waiting for the window's next turn; what it will be built with.
    Pending(Queued),
    /// Its web view exists.
    Built(V),
    /// The web view could not be made or prepared; every call answers this.
    Failed(SurfaceError),
    /// Closed; every call answers [`SurfaceError::Closed`].
    Closed,
}

impl<V> Attachment<V> {
    /// The state's name, for logs and tests.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Pending(_) => "pending",
            Self::Built(_) => "built",
            Self::Failed(_) => "failed",
            Self::Closed => "closed",
        }
    }
}

struct Shared {
    generation: SurfaceGeneration,
    listener: Rc<dyn SurfaceListener>,
    mark: LoadMark,
    /// The page the top frame last committed.
    committed: Option<String>,
    /// The page the browser last asked for (what a reload loads before anything committed).
    requested: Option<String>,
    open: bool,
}

/// What a surface's platform handlers share with it: every report from the platform goes
/// through here. Clones are handles to the same state. Each method takes its borrow and
/// drops it before calling the listener, so a handler that runs while the surface is in a
/// platform call never finds it borrowed.
#[derive(Clone)]
pub struct Callbacks {
    shared: Rc<RefCell<Shared>>,
}

impl std::fmt::Debug for Callbacks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = self.shared.borrow();
        f.debug_struct("Callbacks")
            .field("generation", &s.generation)
            .field("committed", &s.committed)
            .field("open", &s.open)
            .finish_non_exhaustive()
    }
}

impl Callbacks {
    /// The handlers of a surface of `generation`, reporting to `listener`.
    pub fn new(generation: SurfaceGeneration, listener: Rc<dyn SurfaceListener>) -> Self {
        Self {
            shared: Rc::new(RefCell::new(Shared {
                generation,
                listener,
                mark: LoadMark::default(),
                committed: None,
                requested: None,
                open: true,
            })),
        }
    }

    /// The platform asks whether a navigation to `url` in `frame` may happen: the listener
    /// answers, at once. A closed surface cancels it and asks nothing.
    pub fn navigation(&self, url: &str, frame: Frame) -> NavigationResponse {
        let (request, listener) = {
            let mut s = self.shared.borrow_mut();
            if !s.open {
                return NavigationResponse::Cancel;
            }
            let by_browser = s.mark.take(url, frame);
            let request = NavigationRequest {
                generation: s.generation,
                url: url.to_owned(),
                frame,
                by_browser,
                from: s.committed.clone(),
            };
            (request, s.listener.clone())
        };
        listener.navigation_requested(&request)
    }

    /// The top frame committed `url` (its content is arriving).
    pub fn load_started(&self, url: &str) {
        self.send(|s| {
            s.committed = Some(url.to_owned());
            SurfaceEvent::LoadStarted {
                generation: s.generation,
                url: url.to_owned(),
            }
        });
    }

    /// The top frame finished loading `url`.
    pub fn load_finished(&self, url: &str) {
        self.send(|s| SurfaceEvent::LoadFinished {
            generation: s.generation,
            url: url.to_owned(),
        });
    }

    /// The page set its title to `raw`.
    pub fn title_changed(&self, raw: &str) {
        let title = PageTitle::new(raw);
        self.send(|s| SurfaceEvent::TitleChanged {
            generation: s.generation,
            title,
        });
    }

    /// The page asked for a new window at `url`: reported, and the backend refuses it.
    pub fn new_window_requested(&self, url: &str) {
        self.send(|s| SurfaceEvent::NewWindowRequested {
            generation: s.generation,
            url: url.to_owned(),
        });
    }

    /// The process that ran the page ended.
    pub fn content_process_ended(&self) {
        self.send(|s| SurfaceEvent::ContentProcessEnded {
            generation: s.generation,
        });
    }

    /// The web view could not be made or prepared.
    fn failed(&self, error: SurfaceError) {
        self.send(|s| SurfaceEvent::Failed {
            generation: s.generation,
            error,
        });
    }

    /// The browser is about to load `url` itself.
    fn expect_load(&self, url: &str) {
        let mut s = self.shared.borrow_mut();
        s.mark.expect(url);
        s.requested = Some(url.to_owned());
    }

    /// The page a reload loads: the one committed, else the one last asked for.
    fn current(&self) -> Option<String> {
        let s = self.shared.borrow();
        s.committed.clone().or_else(|| s.requested.clone())
    }

    /// Nothing more is sent, and every navigation is cancelled.
    pub(crate) fn shut(&self) {
        self.shared.borrow_mut().open = false;
    }

    fn send(&self, f: impl FnOnce(&mut Shared) -> SurfaceEvent) {
        let (event, listener) = {
            let mut s = self.shared.borrow_mut();
            if !s.open {
                return;
            }
            (f(&mut s), s.listener.clone())
        };
        listener.event(event);
    }
}

/// A web surface whose web view a window builds later. See the module documentation.
#[derive(Debug)]
pub struct Handover<V> {
    generation: SurfaceGeneration,
    devtools_allowed: bool,
    callbacks: Callbacks,
    state: Attachment<V>,
}

impl<V: NativeView> Handover<V> {
    /// A pending surface for `config`, reporting to `listener`.
    pub fn new(config: SurfaceConfig, listener: Rc<dyn SurfaceListener>) -> Self {
        Self {
            generation: config.generation,
            devtools_allowed: config.devtools,
            callbacks: Callbacks::new(config.generation, listener),
            state: Attachment::Pending(Queued {
                url: config.url,
                visible: config.visible,
                bounds: config.bounds.sanitized(),
                zoom: None,
                cookies: config.cookies,
                ephemeral: config.ephemeral,
                focus: false,
                devtools: false,
            }),
        }
    }

    /// Where it is in its life.
    pub fn state(&self) -> &Attachment<V> {
        &self.state
    }

    /// What it waits to be built with, while pending.
    pub fn queued(&self) -> Option<&Queued> {
        match &self.state {
            Attachment::Pending(q) => Some(q),
            _ => None,
        }
    }

    /// Whether developer tools may open (the [`SurfaceConfig`]'s say).
    pub fn devtools_allowed(&self) -> bool {
        self.devtools_allowed
    }

    /// The handlers the backend gives the platform when it builds the web view.
    pub fn callbacks(&self) -> &Callbacks {
        &self.callbacks
    }

    /// The built web view, if there is one.
    pub fn view(&self) -> Option<&V> {
        match &self.state {
            Attachment::Built(v) => Some(v),
            _ => None,
        }
    }

    /// Builds the web view with `make`, given what was queued and the handlers, and prepares
    /// it: the cookies go into its store, then the bounds, the visibility and the zoom, then the
    /// first page loads as the browser's own, then focus and developer tools if they were asked for.
    /// The one move out of [`Attachment::Pending`]; a surface in any other state is left as it is
    /// (`Ok`). When `make` or a step fails, the web view is dropped, the surface is
    /// [`Attachment::Failed`], the listener hears [`SurfaceEvent::Failed`], and the error is
    /// returned. Only a zoom that fails is no reason for that: the page shows as large as it is.
    pub fn build(
        &mut self,
        make: impl FnOnce(&Queued, &Callbacks) -> Result<V, SurfaceError>,
    ) -> Result<(), SurfaceError> {
        let Attachment::Pending(queued) = &self.state else {
            return Ok(());
        };
        let queued = queued.clone();
        let result = make(&queued, &self.callbacks).and_then(|view| {
            self.prepare(&view, &queued)?;
            Ok(view)
        });
        match result {
            Ok(view) => {
                self.state = Attachment::Built(view);
                Ok(())
            }
            Err(e) => {
                self.state = Attachment::Failed(e.clone());
                self.callbacks.failed(e.clone());
                self.callbacks.shut();
                Err(e)
            }
        }
    }

    fn prepare(&self, view: &V, q: &Queued) -> Result<(), SurfaceError> {
        for c in &q.cookies {
            view.set_cookie(c)?;
        }
        view.set_bounds(q.bounds)?;
        view.set_visible(q.visible)?;
        if let Some(factor) = q.zoom {
            let _ = view.set_zoom(factor);
        }
        self.callbacks.expect_load(&q.url);
        view.load(&q.url)?;
        if q.focus {
            view.focus()?;
        }
        if q.devtools {
            view.open_devtools()?;
        }
        Ok(())
    }

    /// Runs `built` on the web view, or `pending` on what is queued; the error of a failed
    /// or closed surface otherwise.
    fn apply<R>(
        &mut self,
        pending: impl FnOnce(&mut Queued) -> Result<R, SurfaceError>,
        built: impl FnOnce(&V, &Callbacks) -> Result<R, SurfaceError>,
    ) -> Result<R, SurfaceError> {
        match &mut self.state {
            Attachment::Pending(q) => pending(q),
            Attachment::Built(v) => built(v, &self.callbacks),
            Attachment::Failed(e) => Err(e.clone()),
            Attachment::Closed => Err(SurfaceError::Closed),
        }
    }

    fn read<R>(
        &self,
        pending: impl FnOnce(&Queued) -> R,
        built: impl FnOnce(&V) -> Result<R, SurfaceError>,
    ) -> Result<R, SurfaceError> {
        match &self.state {
            Attachment::Pending(q) => Ok(pending(q)),
            Attachment::Built(v) => built(v),
            Attachment::Failed(e) => Err(e.clone()),
            Attachment::Closed => Err(SurfaceError::Closed),
        }
    }
}

impl<V: NativeView> WebSurface for Handover<V> {
    fn generation(&self) -> SurfaceGeneration {
        self.generation
    }

    fn navigate(&mut self, url: &str) -> Result<(), SurfaceError> {
        self.apply(
            |q| {
                q.url = url.to_owned();
                Ok(())
            },
            |v, cb| {
                cb.expect_load(url);
                v.load(url)
            },
        )
    }

    fn reload(&mut self) -> Result<(), SurfaceError> {
        self.apply(
            |_| Ok(()),
            |v, cb| {
                if let Some(url) = cb.current() {
                    cb.expect_load(&url);
                }
                v.reload()
            },
        )
    }

    fn stop(&mut self) -> Result<(), SurfaceError> {
        self.apply(|_| Ok(()), |v, _| v.stop())
    }

    fn go_back(&mut self) -> Result<(), SurfaceError> {
        self.apply(|_| Ok(()), |v, _| v.go_back())
    }

    fn go_forward(&mut self) -> Result<(), SurfaceError> {
        self.apply(|_| Ok(()), |v, _| v.go_forward())
    }

    fn set_bounds(&mut self, bounds: SurfaceBounds) -> Result<(), SurfaceError> {
        let bounds = bounds.sanitized();
        self.apply(
            |q| {
                q.bounds = bounds;
                Ok(())
            },
            |v, _| v.set_bounds(bounds),
        )
    }

    fn set_visible(&mut self, visible: bool) -> Result<(), SurfaceError> {
        self.apply(
            |q| {
                q.visible = visible;
                Ok(())
            },
            |v, _| v.set_visible(visible),
        )
    }

    fn can_zoom(&self) -> bool {
        V::can_zoom()
    }

    fn set_zoom(&mut self, factor: f64) -> Result<(), SurfaceError> {
        self.apply(
            |q| {
                if !V::can_zoom() {
                    return Err(SurfaceError::Unsupported(NO_ZOOM));
                }
                q.zoom = Some(factor);
                Ok(())
            },
            |v, _| v.set_zoom(factor),
        )
    }

    fn focus(&mut self) -> Result<(), SurfaceError> {
        self.apply(
            |q| {
                q.focus = true;
                Ok(())
            },
            |v, _| v.focus(),
        )
    }

    fn cookies_for_url(&self, url: &str) -> Result<Vec<WebCookie>, SurfaceError> {
        let target = CookieUrl::parse(url).map_err(|e| SurfaceError::Backend(e.to_string()))?;
        let all = self.cookies()?;
        Ok(all.into_iter().filter(|c| c.applies_to(&target)).collect())
    }

    fn cookies(&self) -> Result<Vec<WebCookie>, SurfaceError> {
        self.read(|q| q.cookies.clone(), V::cookies)
    }

    fn set_cookie(&mut self, cookie: &WebCookie) -> Result<(), SurfaceError> {
        self.apply(
            |q| {
                q.cookies.retain(|c| !c.same_identity(cookie));
                q.cookies.push(cookie.clone());
                Ok(())
            },
            |v, _| v.set_cookie(cookie),
        )
    }

    fn delete_cookie(&mut self, cookie: &WebCookie) -> Result<(), SurfaceError> {
        self.apply(
            |q| {
                q.cookies.retain(|c| !c.same_identity(cookie));
                Ok(())
            },
            |v, _| v.delete_cookie(cookie),
        )
    }

    fn open_devtools(&mut self) -> Result<(), SurfaceError> {
        let allowed = self.devtools_allowed;
        let refused = SurfaceError::Unsupported("open developer tools in this build");
        let refused2 = refused.clone();
        self.apply(
            |q| {
                if !allowed {
                    return Err(refused);
                }
                q.devtools = true;
                Ok(())
            },
            |v, _| {
                if !allowed {
                    return Err(refused2);
                }
                v.open_devtools()
            },
        )
    }

    fn close(&mut self) {
        self.callbacks.shut();
        // The web view, if any, is dropped here: the platform's view goes with it.
        self.state = Attachment::Closed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// A web view that records every platform call and can be told to fail one. One of `ZOOMS` shows its
    /// pages larger and smaller.
    #[derive(Default)]
    struct Fake<const ZOOMS: bool = true> {
        calls: Rc<RefCell<Vec<String>>>,
        store: RefCell<Vec<WebCookie>>,
        fail: Option<&'static str>,
    }

    impl<const ZOOMS: bool> Fake<ZOOMS> {
        fn call(&self, what: String) -> Result<(), SurfaceError> {
            let failed = self.fail.is_some_and(|f| what.starts_with(f));
            self.calls.borrow_mut().push(what);
            if failed {
                return Err(SurfaceError::Backend("refused".into()));
            }
            Ok(())
        }
    }

    impl<const ZOOMS: bool> NativeView for Fake<ZOOMS> {
        fn load(&self, url: &str) -> Result<(), SurfaceError> {
            self.call(format!("load {url}"))
        }
        fn reload(&self) -> Result<(), SurfaceError> {
            self.call("reload".into())
        }
        fn stop(&self) -> Result<(), SurfaceError> {
            Err(SurfaceError::Unsupported("stop loading"))
        }
        fn go_back(&self) -> Result<(), SurfaceError> {
            self.call("back".into())
        }
        fn go_forward(&self) -> Result<(), SurfaceError> {
            self.call("forward".into())
        }
        fn set_bounds(&self, b: SurfaceBounds) -> Result<(), SurfaceError> {
            self.call(format!("bounds {} {} {} {}", b.x, b.y, b.width, b.height))
        }
        fn set_visible(&self, visible: bool) -> Result<(), SurfaceError> {
            self.call(format!("visible {visible}"))
        }
        fn can_zoom() -> bool {
            ZOOMS
        }
        fn set_zoom(&self, factor: f64) -> Result<(), SurfaceError> {
            self.call(format!("zoom {factor}"))
        }
        fn focus(&self) -> Result<(), SurfaceError> {
            self.call("focus".into())
        }
        fn cookies(&self) -> Result<Vec<WebCookie>, SurfaceError> {
            Ok(self.store.borrow().clone())
        }
        fn set_cookie(&self, c: &WebCookie) -> Result<(), SurfaceError> {
            self.call(format!("set-cookie {}", c.name))?;
            self.store.borrow_mut().push(c.clone());
            Ok(())
        }
        fn delete_cookie(&self, c: &WebCookie) -> Result<(), SurfaceError> {
            self.call(format!("delete-cookie {}", c.name))?;
            self.store.borrow_mut().retain(|x| !x.same_identity(c));
            Ok(())
        }
        fn open_devtools(&self) -> Result<(), SurfaceError> {
            self.call("devtools".into())
        }
    }

    #[derive(Default)]
    struct Heard {
        asked: RefCell<Vec<NavigationRequest>>,
        events: RefCell<Vec<SurfaceEvent>>,
        answer: Cell<bool>,
    }

    impl SurfaceListener for Heard {
        fn navigation_requested(&self, request: &NavigationRequest) -> NavigationResponse {
            self.asked.borrow_mut().push(request.clone());
            if self.answer.get() || request.by_browser {
                NavigationResponse::Allow
            } else {
                NavigationResponse::Cancel
            }
        }
        fn event(&self, event: SurfaceEvent) {
            self.events.borrow_mut().push(event);
        }
    }

    fn cookie(name: &str, domain: &str, path: &str) -> WebCookie {
        WebCookie {
            name: name.into(),
            value: "1".into(),
            domain: domain.into(),
            host_only: true,
            path: path.into(),
            secure: false,
            http_only: true,
            same_site: None,
            expires: None,
        }
    }

    fn config(devtools: bool) -> SurfaceConfig {
        SurfaceConfig {
            generation: SurfaceGeneration::new(3),
            url: "https://app.example/signin".into(),
            scroll: Default::default(),
            visible: false,
            bounds: SurfaceBounds::default(),
            ephemeral: true,
            devtools,
            cookies: vec![cookie("a", "app.example", "/")],
        }
    }

    fn surface(devtools: bool) -> (Handover<Fake>, Rc<Heard>) {
        let heard = Rc::new(Heard::default());
        (Handover::new(config(devtools), heard.clone()), heard)
    }

    fn build(h: &mut Handover<Fake>) -> Rc<RefCell<Vec<String>>> {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let c = calls.clone();
        h.build(move |_, _| {
            Ok(Fake {
                calls: c,
                ..Fake::default()
            })
        })
        .unwrap();
        calls
    }

    #[test]
    fn calls_before_the_window_turn_are_kept_and_applied_in_order_when_built() {
        let (mut h, heard) = surface(true);
        assert_eq!(h.state().name(), "pending");
        let area = SurfaceBounds {
            x: 0.0,
            y: 80.0,
            width: 640.0,
            height: 400.0,
        };
        h.set_bounds(SurfaceBounds {
            width: 10.0,
            ..area
        })
        .unwrap();
        h.set_bounds(area).unwrap();
        h.set_visible(true).unwrap();
        h.navigate("https://app.example/other").unwrap();
        h.reload().unwrap();
        h.stop().unwrap();
        h.go_back().unwrap();
        h.focus().unwrap();
        h.open_devtools().unwrap();
        h.set_cookie(&cookie("b", "app.example", "/")).unwrap();
        h.delete_cookie(&cookie("a", "app.example", "/")).unwrap();
        // Read from what is kept.
        let names: Vec<_> = h.cookies().unwrap().into_iter().map(|c| c.name).collect();
        assert_eq!(names, ["b"]);
        assert_eq!(h.cookies_for_url("https://app.example/x").unwrap().len(), 1);
        assert!(
            h.cookies_for_url("https://other.example/")
                .unwrap()
                .is_empty()
        );
        assert!(heard.events.borrow().is_empty(), "nothing is sent before");

        let calls = build(&mut h);
        assert_eq!(h.state().name(), "built");
        assert_eq!(
            *calls.borrow(),
            [
                "set-cookie b",
                "bounds 0 80 640 400",
                "visible true",
                "load https://app.example/other",
                "focus",
                "devtools",
            ],
            "cookies before the first page, the latest of each kept value"
        );
        // The first page is the browser's own load; the page's next one is not.
        let cb = h.callbacks().clone();
        assert_eq!(
            cb.navigation("https://app.example/other", Frame::Unknown),
            NavigationResponse::Allow
        );
        assert_eq!(
            cb.navigation("https://app.example/other", Frame::Unknown),
            NavigationResponse::Cancel
        );
        let asked: Vec<bool> = heard.asked.borrow().iter().map(|r| r.by_browser).collect();
        assert_eq!(asked, [true, false]);

        // Building again changes nothing.
        let again = Rc::new(RefCell::new(Vec::new()));
        let a = again.clone();
        h.build(move |_, _| {
            Ok(Fake {
                calls: a,
                ..Fake::default()
            })
        })
        .unwrap();
        assert!(again.borrow().is_empty());
    }

    #[test]
    fn the_zoom_is_there_before_the_first_page_and_kept_from_a_platform_without_one() {
        let (mut h, _) = surface(false);
        assert!(h.can_zoom(), "before there is a web view");
        h.set_zoom(1.25).unwrap();
        h.set_zoom(1.5).unwrap();
        let calls = build(&mut h);
        assert_eq!(
            calls.borrow()[2..],
            [
                "visible false",
                "zoom 1.5",
                "load https://app.example/signin"
            ]
        );
        calls.borrow_mut().clear();
        h.set_zoom(0.9).unwrap();
        // The platform keeps it for the pages the web view goes to.
        h.navigate("https://app.example/next").unwrap();
        assert_eq!(
            *calls.borrow(),
            ["zoom 0.9", "load https://app.example/next"]
        );
        h.close();
        assert_eq!(h.set_zoom(1.0), Err(SurfaceError::Closed));

        // The platform refuses it: the page shows all the same.
        let (mut h, heard) = surface(false);
        h.set_zoom(2.0).unwrap();
        h.build(|_, _| {
            Ok(Fake {
                fail: Some("zoom"),
                ..Fake::default()
            })
        })
        .unwrap();
        assert_eq!(h.state().name(), "built");
        assert!(heard.events.borrow().is_empty());

        // A platform without it says so from the start, and is not asked.
        let mut h = Handover::<Fake<false>>::new(config(false), heard);
        let refused = SurfaceError::Unsupported("show its pages larger or smaller");
        assert!(!h.can_zoom());
        assert_eq!(h.set_zoom(1.25), Err(refused));
        assert_eq!(h.queued().unwrap().zoom, None);
    }

    #[test]
    fn a_built_surface_passes_calls_to_its_web_view_and_marks_the_browsers_loads() {
        let (mut h, heard) = surface(false);
        let calls = build(&mut h);
        calls.borrow_mut().clear();
        let cb = h.callbacks().clone();
        assert_eq!(
            cb.navigation("https://app.example/signin", Frame::Unknown),
            NavigationResponse::Allow
        );
        cb.load_started("https://app.example/signin");
        cb.title_changed("Sign\nin");
        cb.load_finished("https://app.example/signin");

        h.navigate("https://app.example/next").unwrap();
        assert_eq!(
            cb.navigation("https://app.example/next", Frame::Unknown),
            NavigationResponse::Allow,
            "the browser's own load"
        );
        h.set_visible(false).unwrap();
        h.go_forward().unwrap();
        assert_eq!(
            h.stop(),
            Err(SurfaceError::Unsupported("stop loading")),
            "the platform's answer"
        );
        assert_eq!(
            h.open_devtools(),
            Err(SurfaceError::Unsupported(
                "open developer tools in this build"
            ))
        );
        h.reload().unwrap();
        assert_eq!(
            *calls.borrow(),
            [
                "load https://app.example/next",
                "visible false",
                "forward",
                "reload"
            ]
        );
        // A reload is the browser's load of the page committed.
        assert_eq!(
            cb.navigation("https://app.example/signin", Frame::Unknown),
            NavigationResponse::Allow
        );
        // The page's own navigation says where it came from.
        assert_eq!(
            cb.navigation("https://app.example/cb", Frame::Unknown),
            NavigationResponse::Cancel
        );
        let last = heard.asked.borrow().last().cloned().unwrap();
        assert_eq!(last.from.as_deref(), Some("https://app.example/signin"));
        assert_eq!(last.generation, SurfaceGeneration::new(3));
        assert_eq!(last.frame, Frame::Unknown);
        let events = heard.events.borrow();
        assert!(matches!(
            &events[1],
            SurfaceEvent::TitleChanged { title, .. } if title.as_str() == "Sign in"
        ));
        assert_eq!(events.len(), 3);
    }

    #[test]
    fn a_web_view_that_cannot_be_made_or_prepared_fails_the_surface_and_says_so() {
        // The platform refuses the web view.
        let (mut h, heard) = surface(false);
        let e = h.build(|_, _| Err(SurfaceError::Backend("no window".into())));
        assert_eq!(e, Err(SurfaceError::Backend("no window".into())));
        assert_eq!(h.state().name(), "failed");
        assert_eq!(
            h.navigate("https://x.example/"),
            Err(SurfaceError::Backend("no window".into()))
        );
        assert!(h.cookies().is_err());
        assert!(matches!(
            heard.events.borrow().as_slice(),
            [SurfaceEvent::Failed { generation, .. }] if *generation == SurfaceGeneration::new(3)
        ));
        // Nothing more is sent, and navigations are cancelled.
        h.callbacks().load_started("https://x.example/");
        assert_eq!(heard.events.borrow().len(), 1);
        assert_eq!(
            h.callbacks().navigation("https://x.example/", Frame::Top),
            NavigationResponse::Cancel
        );
        h.close();
        assert_eq!(h.state().name(), "closed");

        // A cookie the store refuses: the first page never loads.
        let (mut h, heard) = surface(false);
        let calls = Rc::new(RefCell::new(Vec::new()));
        let c = calls.clone();
        let e = h.build(move |_, _| {
            Ok(Fake {
                calls: c,
                fail: Some("set-cookie"),
                ..Fake::default()
            })
        });
        assert!(e.is_err());
        assert_eq!(h.state().name(), "failed");
        assert_eq!(*calls.borrow(), ["set-cookie a"]);
        assert_eq!(heard.events.borrow().len(), 1);
    }

    #[test]
    fn a_closed_surface_refuses_every_call_and_sends_nothing() {
        // Closed before it was built: never built.
        let (mut h, heard) = surface(true);
        h.close();
        let made = Cell::new(false);
        h.build(|_, _| {
            made.set(true);
            Ok(Fake::default())
        })
        .unwrap();
        assert!(!made.get(), "a closed surface is never built");
        assert_eq!(h.navigate("https://a.example/"), Err(SurfaceError::Closed));
        assert_eq!(h.set_visible(true), Err(SurfaceError::Closed));
        assert_eq!(h.cookies(), Err(SurfaceError::Closed));
        assert_eq!(h.open_devtools(), Err(SurfaceError::Closed));
        h.close();
        assert!(heard.events.borrow().is_empty());

        // Closed after: the web view goes, the handlers go silent.
        let (mut h, heard) = surface(false);
        build(&mut h);
        let cb = h.callbacks().clone();
        h.close();
        assert!(h.view().is_none());
        cb.title_changed("late");
        cb.content_process_ended();
        assert_eq!(
            cb.navigation("https://app.example/signin", Frame::Unknown),
            NavigationResponse::Cancel
        );
        assert!(heard.events.borrow().is_empty());
        assert!(heard.asked.borrow().is_empty());
        assert_eq!(h.reload(), Err(SurfaceError::Closed));
    }
}
