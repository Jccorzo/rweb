//! The web view backend on macOS (feature `os-webview`): WebKit's `WKWebView` through
//! [wry](https://docs.rs/wry), as a child view of the browser window.
//!
//! [`MacWebViews`] is the [`WebSurfaceFactory`]. A surface it makes ([`MacSurface`]) is a
//! [`Handover`]: it starts pending, because making a child web view needs the window and the
//! factory has none, and the window builds every pending web view on its next turn with
//! [`MacWebViews::attach_pending`], given anything that has a window handle (GPUI's `Window`
//! does). [`MacWebViews::on_pending`] tells the window that a surface waits. Everything the
//! browser asked of a pending surface is applied when it is built: the cookies first, then the
//! bounds, the visibility and the zoom, then the first page.
//!
//! Several may be visible at once, each with a frame of its own. At most one has the keyboard
//! focus, and [`MacWebViews::has_focus`] and [`MacWebViews::release_focus`] look at all of them.
//!
//! # What the platform gives, through wry
//!
//! - **Navigations** are asked of the listener synchronously from wry's navigation handler
//!   (WebKit's `decidePolicyForNavigationAction`), and its answer is obeyed. wry does not say
//!   which frame a navigation is for, and WebKit asks about frames inside the page too, so
//!   every navigation is reported as [`Frame::Unknown`] and judged as a top-frame one (see
//!   `docs/WEBVIEW.md` for what that means for frames).
//! - **Loads** are reported when the top frame commits (`LoadStarted`, with the committed
//!   address) and finishes; **titles** as they change; a page asking for a **new window** is
//!   always refused and reported; the end of the **content process** is reported.
//! - **Cookies** are read and written through the web view's `WKHTTPCookieStore`. wry waits
//!   for each answer by running the main run loop, so the browser calls
//!   them only from its own foreground tasks, never while it draws. wry hands the domain over
//!   without its leading dot, so a cookie read here is taken as host-only, and wry reports an
//!   unspecified `SameSite` as `None`, which is read here as unspecified (`Lax`): both narrow,
//!   never widen, what crosses the bridge.
//! - **Zoom** is the web view's own (`pageZoom`), which macOS has from version 11 on: an older one
//!   says that its web views have none. It is the web view's and not the page's, so it stays when the
//!   web view goes to another page, and nothing has to be set again.
//! - **Storage**: an ephemeral surface uses a non-persistent data store of its own; any other
//!   uses the platform's default store for this program.
//! - **Not offered**: stopping a load (wry has no call for it), the page's scroll offset, a
//!   snapshot of the page, downloads (no download handler is set, so WebKit cancels them) and
//!   permission requests (camera, microphone: always denied).
//! - **Developer tools** open only where the [`SurfaceConfig`] allows them (the browser allows
//!   them in debug builds).
//!
//! Nothing here uses `unsafe`: wry's API and the safe parts of the AppKit bindings are
//! enough.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSMenu, NSResponder, NSView};
use rweb_protocol::cookie::SameSite;
use wry::cookie::{self, Expiration, time::OffsetDateTime};
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::raw_window_handle::HasWindowHandle;
use wry::{
    NewWindowResponse, PageLoadEvent, PermissionResponse, Rect, WebViewBuilder,
    WebViewBuilderExtDarwin, WebViewExtMacOS,
};

use crate::cookie_bridge::WebCookie;
use crate::handover::{Callbacks, Handover, NativeView, Queued};
use crate::surface::{
    Frame, NO_ZOOM, NavigationResponse, SurfaceBounds, SurfaceConfig, SurfaceError,
    SurfaceGeneration, SurfaceListener, WebSurface, WebSurfaceFactory,
};

fn backend(e: wry::Error) -> SurfaceError {
    SurfaceError::Backend(e.to_string())
}

fn rect(b: SurfaceBounds) -> Rect {
    Rect {
        position: LogicalPosition::new(b.x, b.y).into(),
        size: LogicalSize::new(b.width, b.height).into(),
    }
}

/// `c` as wry hands it to the platform's cookie store.
fn to_platform(c: &WebCookie) -> cookie::Cookie<'static> {
    let domain = c.domain.strip_prefix('.').unwrap_or(&c.domain).to_owned();
    let mut b = cookie::Cookie::build((c.name.clone(), c.value.clone()))
        .domain(domain)
        .path(c.path.clone())
        .secure(c.secure)
        .http_only(c.http_only);
    if let Some(s) = c.same_site {
        b = b.same_site(match s {
            SameSite::Strict => cookie::SameSite::Strict,
            SameSite::Lax => cookie::SameSite::Lax,
            SameSite::None => cookie::SameSite::None,
        });
    }
    let expires = c
        .expires
        .and_then(|at| i64::try_from(at).ok())
        .and_then(|at| OffsetDateTime::from_unix_timestamp(at).ok());
    b = b.expires(match expires {
        Some(at) => Expiration::DateTime(at),
        None => Expiration::Session,
    });
    b.build()
}

/// A cookie wry read from the platform's store. See the module documentation for what wry
/// loses (a domain cookie's dot, an unspecified `SameSite`) and how that is read.
fn from_platform(c: &cookie::Cookie<'_>) -> WebCookie {
    WebCookie {
        name: c.name().to_owned(),
        value: c.value().to_owned(),
        domain: c.domain().unwrap_or_default().to_owned(),
        host_only: true,
        path: c.path().unwrap_or("/").to_owned(),
        secure: c.secure().unwrap_or(false),
        http_only: c.http_only().unwrap_or(false),
        same_site: match c.same_site() {
            Some(cookie::SameSite::Strict) => Some(SameSite::Strict),
            Some(cookie::SameSite::Lax) => Some(SameSite::Lax),
            _ => None,
        },
        expires: c
            .expires_datetime()
            .map(|at| u64::try_from(at.unix_timestamp()).unwrap_or(0)),
    }
}

/// A built web view.
pub struct WryView {
    webview: wry::WebView,
}

impl std::fmt::Debug for WryView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WryView").finish_non_exhaustive()
    }
}

/// What the platform says about a built web view, read from AppKit (for tests and
/// diagnostics).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NativeState {
    /// Whether the view is hidden.
    pub hidden: bool,
    /// Where it is, in logical pixels from the top-left corner of the window's content view.
    pub frame: SurfaceBounds,
    /// Whether it has the window's keyboard focus (is its first responder).
    pub focused: bool,
    /// The window's number, as the window server knows it (what `screencapture -l` takes).
    pub window_number: isize,
}

impl WryView {
    /// wry's calls that move or focus a child web view need its window (they fail hard
    /// without one): a web view whose window went answers a typed error instead.
    fn in_window(&self) -> Result<(), SurfaceError> {
        match self.webview.webview().window() {
            Some(_) => Ok(()),
            None => Err(SurfaceError::Backend("the web view has no window".into())),
        }
    }

    /// Whether the web view is the window's first responder.
    fn is_focused(&self) -> bool {
        let view = self.webview.webview();
        let responder: &NSResponder = &view;
        view.window()
            .and_then(|w| w.firstResponder())
            .is_some_and(|first| std::ptr::eq(&*first, responder))
    }

    fn native_state(&self) -> Option<NativeState> {
        let view = self.webview.webview();
        let ns: &NSView = &view;
        let window = ns.window()?;
        let content = window.contentView()?;
        let r = ns.convertRect_toView(ns.bounds(), Some(&content));
        let y = if content.isFlipped() {
            r.origin.y
        } else {
            content.frame().size.height - r.origin.y - r.size.height
        };
        Some(NativeState {
            hidden: ns.isHidden(),
            frame: SurfaceBounds {
                x: r.origin.x,
                y,
                width: r.size.width,
                height: r.size.height,
            },
            focused: self.is_focused(),
            window_number: window.windowNumber(),
        })
    }
}

impl NativeView for WryView {
    fn load(&self, url: &str) -> Result<(), SurfaceError> {
        self.webview.load_url(url).map_err(backend)
    }

    fn reload(&self) -> Result<(), SurfaceError> {
        self.webview.reload().map_err(backend)
    }

    fn stop(&self) -> Result<(), SurfaceError> {
        Err(SurfaceError::Unsupported("stop loading"))
    }

    fn go_back(&self) -> Result<(), SurfaceError> {
        self.webview.go_back().map_err(backend)
    }

    fn go_forward(&self) -> Result<(), SurfaceError> {
        self.webview.go_forward().map_err(backend)
    }

    fn set_bounds(&self, bounds: SurfaceBounds) -> Result<(), SurfaceError> {
        self.in_window()?;
        self.webview.set_bounds(rect(bounds)).map_err(backend)
    }

    fn set_visible(&self, visible: bool) -> Result<(), SurfaceError> {
        // A hidden view keeps no keyboard focus: the window gets it back, before the view hides,
        // or AppKit would pass it on to the next view that takes keys (another web view).
        if !visible && self.is_focused() {
            self.webview.focus_parent().map_err(backend)?;
        }
        self.webview.set_visible(visible).map_err(backend)
    }

    fn can_zoom() -> bool {
        objc2::available!(macos = 11.0)
    }

    fn set_zoom(&self, factor: f64) -> Result<(), SurfaceError> {
        // Without this an older macOS would be sent a message its web views do not know.
        if !Self::can_zoom() {
            return Err(SurfaceError::Unsupported(NO_ZOOM));
        }
        self.webview.zoom(factor).map_err(backend)
    }

    fn focus(&self) -> Result<(), SurfaceError> {
        self.in_window()?;
        self.webview.focus().map_err(backend)
    }

    fn cookies(&self) -> Result<Vec<WebCookie>, SurfaceError> {
        let all = self.webview.cookies().map_err(backend)?;
        Ok(all.iter().map(from_platform).collect())
    }

    fn set_cookie(&self, cookie: &WebCookie) -> Result<(), SurfaceError> {
        self.webview
            .set_cookie(&to_platform(cookie))
            .map_err(backend)
    }

    fn delete_cookie(&self, cookie: &WebCookie) -> Result<(), SurfaceError> {
        self.webview
            .delete_cookie(&to_platform(cookie))
            .map_err(backend)
    }

    fn open_devtools(&self) -> Result<(), SurfaceError> {
        self.webview.open_devtools();
        Ok(())
    }
}

type Shared = Rc<RefCell<Handover<WryView>>>;

fn busy() -> SurfaceError {
    SurfaceError::Backend("the web view is in the middle of a platform call".into())
}

/// A surface on macOS: a handle to its [`Handover`] (the factory keeps another, to build it).
pub struct MacSurface {
    generation: SurfaceGeneration,
    callbacks: Callbacks,
    inner: Shared,
}

impl std::fmt::Debug for MacSurface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacSurface")
            .field("generation", &self.generation)
            .field("state", &self.state_name())
            .finish()
    }
}

impl MacSurface {
    /// Where it is in its life (`pending`, `built`, `failed`, `closed`).
    pub fn state_name(&self) -> &'static str {
        self.inner.try_borrow().map_or("busy", |h| h.state().name())
    }

    /// What AppKit says about its web view, once built.
    pub fn native_state(&self) -> Option<NativeState> {
        self.inner.try_borrow().ok()?.view()?.native_state()
    }

    fn with<R>(
        &self,
        f: impl FnOnce(&mut Handover<WryView>) -> Result<R, SurfaceError>,
    ) -> Result<R, SurfaceError> {
        let mut h = self.inner.try_borrow_mut().map_err(|_| busy())?;
        f(&mut h)
    }

    fn read<R>(
        &self,
        f: impl FnOnce(&Handover<WryView>) -> Result<R, SurfaceError>,
    ) -> Result<R, SurfaceError> {
        let h = self.inner.try_borrow().map_err(|_| busy())?;
        f(&h)
    }
}

impl WebSurface for MacSurface {
    fn generation(&self) -> SurfaceGeneration {
        self.generation
    }
    fn navigate(&mut self, url: &str) -> Result<(), SurfaceError> {
        self.with(|h| h.navigate(url))
    }
    fn reload(&mut self) -> Result<(), SurfaceError> {
        self.with(Handover::reload)
    }
    fn stop(&mut self) -> Result<(), SurfaceError> {
        self.with(Handover::stop)
    }
    fn go_back(&mut self) -> Result<(), SurfaceError> {
        self.with(Handover::go_back)
    }
    fn go_forward(&mut self) -> Result<(), SurfaceError> {
        self.with(Handover::go_forward)
    }
    fn set_bounds(&mut self, bounds: SurfaceBounds) -> Result<(), SurfaceError> {
        self.with(|h| h.set_bounds(bounds))
    }
    fn set_visible(&mut self, visible: bool) -> Result<(), SurfaceError> {
        self.with(|h| h.set_visible(visible))
    }
    fn can_zoom(&self) -> bool {
        WryView::can_zoom()
    }
    fn set_zoom(&mut self, factor: f64) -> Result<(), SurfaceError> {
        self.with(|h| h.set_zoom(factor))
    }
    fn focus(&mut self) -> Result<(), SurfaceError> {
        self.with(Handover::focus)
    }
    fn cookies_for_url(&self, url: &str) -> Result<Vec<WebCookie>, SurfaceError> {
        self.read(|h| h.cookies_for_url(url))
    }
    fn cookies(&self) -> Result<Vec<WebCookie>, SurfaceError> {
        self.read(Handover::cookies)
    }
    fn set_cookie(&mut self, cookie: &WebCookie) -> Result<(), SurfaceError> {
        self.with(|h| h.set_cookie(cookie))
    }
    fn delete_cookie(&mut self, cookie: &WebCookie) -> Result<(), SurfaceError> {
        self.with(|h| h.delete_cookie(cookie))
    }
    fn open_devtools(&mut self) -> Result<(), SurfaceError> {
        self.with(Handover::open_devtools)
    }
    fn close(&mut self) {
        // Closing is never refused. If a platform call holds the surface, its handlers go
        // silent now and its web view goes when the last handle does.
        match self.inner.try_borrow_mut() {
            Ok(mut h) => h.close(),
            Err(_) => self.callbacks.shut(),
        }
    }
}

impl Drop for MacSurface {
    fn drop(&mut self) {
        self.close();
    }
}

/// What [`MacWebViews::attach_pending`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attached {
    /// Web views built and prepared.
    pub built: usize,
    /// Surfaces whose web view could not be made or prepared (each told its listener).
    pub failed: usize,
}

#[derive(Default)]
struct Views {
    surfaces: Vec<Weak<RefCell<Handover<WryView>>>>,
    wake: Option<Rc<dyn Fn()>>,
}

/// The macOS web views of one window. Clones share them. See the module documentation.
#[derive(Clone, Default)]
pub struct MacWebViews {
    views: Rc<RefCell<Views>>,
}

impl std::fmt::Debug for MacWebViews {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacWebViews")
            .field("surfaces", &self.surfaces().len())
            .finish_non_exhaustive()
    }
}

impl MacWebViews {
    /// No web views yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Calls `wake` whenever a surface is made and waits for the window's next turn (the
    /// window then calls [`MacWebViews::attach_pending`]).
    #[must_use]
    pub fn on_pending(self, wake: impl Fn() + 'static) -> Self {
        self.views.borrow_mut().wake = Some(Rc::new(wake));
        self
    }

    /// Handles to the surfaces not closed yet, oldest first.
    pub fn surfaces(&self) -> Vec<MacSurfaceRef> {
        let mut views = self.views.borrow_mut();
        views.surfaces.retain(|w| {
            w.upgrade().is_some_and(|h| {
                h.try_borrow()
                    .map_or(true, |h| h.state().name() != "closed")
            })
        });
        views
            .surfaces
            .iter()
            .filter_map(Weak::upgrade)
            .map(|inner| MacSurfaceRef { inner })
            .collect()
    }

    /// How many surfaces wait for their web view.
    pub fn pending(&self) -> usize {
        self.surfaces()
            .iter()
            .filter(|s| s.state_name() == "pending")
            .count()
    }

    /// Builds the web view of every pending surface as a child of `window`, and prepares it.
    /// Call it on the window's turn, from a foreground task rather than while drawing (it
    /// puts cookies into the web views' stores, which runs the main run loop).
    pub fn attach_pending(&self, window: &impl HasWindowHandle) -> Attached {
        let mut done = Attached::default();
        for s in self.surfaces() {
            let Ok(mut h) = s.inner.try_borrow_mut() else {
                continue;
            };
            if h.queued().is_none() {
                continue;
            }
            let devtools = h.devtools_allowed();
            match h.build(|q, cb| make_view(window, q, cb, devtools)) {
                Ok(()) => done.built += 1,
                Err(_) => done.failed += 1,
            }
        }
        done
    }

    /// Whether one of these web views has the window's keyboard focus.
    pub fn has_focus(&self) -> bool {
        self.surfaces().iter().any(|s| {
            s.inner
                .try_borrow()
                .ok()
                .and_then(|h| h.view().map(WryView::is_focused))
                .unwrap_or(false)
        })
    }

    /// Gives the keyboard focus back to the window from whichever web view has it (the
    /// window calls it when the user clicks its own chrome, or moves focus there).
    pub fn release_focus(&self) {
        for s in self.surfaces() {
            if let Ok(h) = s.inner.try_borrow()
                && let Some(v) = h.view()
                && v.is_focused()
            {
                let _ = v.webview.focus_parent();
            }
        }
    }
}

/// Chooses the application menu's item `item` in its menu `menu` (both by title), as a click
/// on it would: AppKit sends the item's action to whichever view has the keyboard focus (an
/// edit command such as Copy reaches the web view that has it), or to the application. `false`
/// when there is no such item, or this is not the main thread.
pub fn perform_menu_item(menu: &str, item: &str) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(main) = NSApplication::sharedApplication(mtm).mainMenu() else {
        return false;
    };
    let Some(sub) = find_item(&main, menu).and_then(|i| main.itemAtIndex(i)?.submenu()) else {
        return false;
    };
    match find_item(&sub, item) {
        Some(i) => {
            sub.performActionForItemAtIndex(i);
            true
        }
        None => false,
    }
}

fn find_item(menu: &NSMenu, title: &str) -> Option<isize> {
    (0..menu.numberOfItems()).find(|i| {
        menu.itemAtIndex(*i)
            .is_some_and(|it| it.title().to_string() == title)
    })
}

/// A handle to a surface the factory made, for the window and for tests: its state and what
/// AppKit says about its web view.
#[derive(Clone)]
pub struct MacSurfaceRef {
    inner: Shared,
}

impl std::fmt::Debug for MacSurfaceRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacSurfaceRef")
            .field("state", &self.state_name())
            .finish()
    }
}

impl MacSurfaceRef {
    /// Where it is in its life (`pending`, `built`, `failed`, `closed`).
    pub fn state_name(&self) -> &'static str {
        self.inner.try_borrow().map_or("busy", |h| h.state().name())
    }

    /// Its generation.
    pub fn generation(&self) -> Option<SurfaceGeneration> {
        self.inner.try_borrow().ok().map(|h| h.generation())
    }

    /// What AppKit says about its web view, once built.
    pub fn native_state(&self) -> Option<NativeState> {
        self.inner.try_borrow().ok()?.view()?.native_state()
    }

    /// Gives its web view the keyboard focus (as a click in the page would).
    pub fn focus(&self) -> Result<(), SurfaceError> {
        self.inner.try_borrow_mut().map_err(|_| busy())?.focus()
    }
}

fn make_view(
    window: &impl HasWindowHandle,
    q: &Queued,
    cb: &Callbacks,
    devtools: bool,
) -> Result<WryView, SurfaceError> {
    let (nav, page, title, new_window, ended) =
        (cb.clone(), cb.clone(), cb.clone(), cb.clone(), cb.clone());
    let webview = WebViewBuilder::new()
        .with_bounds(rect(q.bounds))
        .with_visible(q.visible)
        .with_incognito(q.ephemeral)
        .with_devtools(devtools)
        .with_back_forward_navigation_gestures(false)
        .with_navigation_handler(move |url| {
            nav.navigation(&url, Frame::Unknown) == NavigationResponse::Allow
        })
        .with_on_page_load_handler(move |event, url| match event {
            PageLoadEvent::Started => page.load_started(&url),
            PageLoadEvent::Finished => page.load_finished(&url),
        })
        .with_document_title_changed_handler(move |t| title.title_changed(&t))
        .with_new_window_req_handler(move |url, _| {
            new_window.new_window_requested(&url);
            NewWindowResponse::Deny
        })
        .with_permission_handler(|_| PermissionResponse::Deny)
        .with_on_web_content_process_terminate_handler(move || ended.content_process_ended())
        .build_as_child(window)
        .map_err(backend)?;
    Ok(WryView { webview })
}

impl WebSurfaceFactory for MacWebViews {
    type Surface = MacSurface;

    fn create(
        &mut self,
        config: SurfaceConfig,
        listener: Rc<dyn SurfaceListener>,
    ) -> Result<MacSurface, SurfaceError> {
        let generation = config.generation;
        let handover = Handover::new(config, listener);
        let callbacks = handover.callbacks().clone();
        let inner = Rc::new(RefCell::new(handover));
        let wake = {
            let mut views = self.views.borrow_mut();
            views.surfaces.push(Rc::downgrade(&inner));
            views.wake.clone()
        };
        if let Some(wake) = wake {
            wake();
        }
        Ok(MacSurface {
            generation,
            callbacks,
            inner,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookies_cross_wry_without_widening() {
        let c = WebCookie {
            name: "session".into(),
            value: "alice".into(),
            domain: ".app.example".into(),
            host_only: false,
            path: "/".into(),
            secure: true,
            http_only: true,
            same_site: Some(SameSite::Lax),
            expires: Some(2_000_000_000),
        };
        let platform = to_platform(&c);
        assert_eq!(platform.domain(), Some("app.example"));
        assert_eq!(platform.same_site(), Some(cookie::SameSite::Lax));
        let back = from_platform(&platform);
        assert_eq!(
            back,
            WebCookie {
                domain: "app.example".into(),
                host_only: true,
                ..c.clone()
            },
            "a domain cookie comes back host-only"
        );
        // wry's `None` may be an unspecified policy: read as unspecified (Lax), not `None`.
        let none = to_platform(&WebCookie {
            same_site: Some(SameSite::None),
            expires: None,
            ..c
        });
        let back = from_platform(&none);
        assert_eq!(back.same_site, None);
        assert_eq!(back.expires, None, "a session cookie");
    }
}
