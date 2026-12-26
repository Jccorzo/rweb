//! The engine seam: what the browser asks of a web surface ([`WebSurface`]), how one is made
//! ([`WebSurfaceFactory`]), and what a surface tells the browser ([`SurfaceListener`],
//! [`SurfaceEvent`]).
//!
//! A backend (an OS web view, or the scripted surface of feature `test-support` in
//! tests) implements the traits; the browser's model talks only to them, so it stays
//! windowless and testable. Nothing here names a GUI type: bounds are plain numbers in the
//! window's logical pixels.
//!
//! The shape follows what an OS web view offers (wry 0.58 was read for it): the platform asks
//! whether a navigation may happen and wants the answer before the callback returns, so
//! [`SurfaceListener::navigation_requested`] answers synchronously; loads, titles and window
//! requests arrive afterwards as [`SurfaceEvent`]s. There is no stop call and no scroll query
//! in every backend, so [`WebSurface::stop`] may answer [`SurfaceError::Unsupported`], and the
//! scroll position arrives as an event when a backend can observe it. Not every platform shows a page
//! larger or smaller either: [`WebSurface::can_zoom`] says so before anybody asks for it.
//!
//! Every event and every navigation request carries the [`SurfaceGeneration`] of the surface
//! that sent it. A tab's surface gets a new generation whenever it is created (and again when
//! it wakes from hibernation), so the model drops whatever an older surface sends late.

use core::fmt;
use std::rc::Rc;

use rweb_protocol::url::{MAX_URL_BYTES, parse_url};

use crate::cookie_bridge::WebCookie;

/// Which surface an event comes from: a counter the model assigns at each creation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SurfaceGeneration(u64);

impl SurfaceGeneration {
    /// Generation `n`.
    pub const fn new(n: u64) -> Self {
        Self(n)
    }

    /// The number.
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Where a surface sits, in the window's logical pixels from the top-left corner of its
/// content.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SurfaceBounds {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

impl SurfaceBounds {
    /// The same bounds with a negative or non-finite size read as zero, so a backend is never
    /// asked for a size the platform refuses.
    pub fn sanitized(self) -> Self {
        let size = |v: f64| if v.is_finite() && v > 0.0 { v } else { 0.0 };
        let pos = |v: f64| if v.is_finite() { v } else { 0.0 };
        Self {
            x: pos(self.x),
            y: pos(self.y),
            width: size(self.width),
            height: size(self.height),
        }
    }
}

/// Where a page area was last placed (a window's, or one tab's of several on the screen), and
/// the rule for when the web views there move: only when the bounds or the window's scale factor
/// changed since the last placement. A window reports its page areas on every frame it draws;
/// this keeps the platform calls (a native view moved, a window server round trip) to the frames
/// where something moved.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Placement {
    last: Option<(SurfaceBounds, f64)>,
}

impl Placement {
    /// The page area is at `bounds` at `scale` (device pixels per logical pixel) this frame:
    /// the bounds to apply when they or the scale changed, else `None`.
    pub fn place(&mut self, bounds: SurfaceBounds, scale: f64) -> Option<SurfaceBounds> {
        let bounds = bounds.sanitized();
        let now = (bounds, scale);
        if self.last == Some(now) {
            return None;
        }
        self.last = Some(now);
        Some(bounds)
    }

    /// The bounds last placed, if any.
    pub fn bounds(&self) -> Option<SurfaceBounds> {
        self.last.map(|(b, _)| b)
    }
}

/// A page's scroll offset in CSS pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scroll {
    /// Horizontal offset.
    pub x: f64,
    /// Vertical offset.
    pub y: f64,
}

/// How to make a surface.
#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceConfig {
    /// Stamped on everything the surface sends.
    pub generation: SurfaceGeneration,
    /// The first page to load (a navigation the browser asked for).
    pub url: String,
    /// Where to scroll once that page has loaded (zero for the top).
    pub scroll: Scroll,
    /// Whether it starts visible.
    pub visible: bool,
    /// Where it starts.
    pub bounds: SurfaceBounds,
    /// Whether its cookies and storage must not outlive it (a non-persistent data store).
    pub ephemeral: bool,
    /// Whether the developer tools may be opened.
    pub devtools: bool,
    /// Cookies to put in its store before the first page loads (what
    /// [`export_to_surface`](crate::cookie_bridge::export_to_surface) gives when a Rust
    /// origin shows one of its own HTML pages; empty otherwise).
    pub cookies: Vec<WebCookie>,
}

/// Which frame a navigation is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Frame {
    /// The top frame: what the tab shows.
    Top,
    /// A frame inside the page.
    Sub,
    /// The backend cannot tell (some platform callbacks do not say). Judged as
    /// [`Frame::Top`], so the policy fails closed.
    Unknown,
}

/// A navigation a surface is about to make, asked before it happens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationRequest {
    /// The surface asking.
    pub generation: SurfaceGeneration,
    /// Where to.
    pub url: String,
    /// Which frame.
    pub frame: Frame,
    /// Whether this is the load the browser itself asked for ([`WebSurface::navigate`],
    /// [`WebSurface::reload`] or the first page): the browser has decided it already. See
    /// [`LoadMark`].
    pub by_browser: bool,
    /// The top frame's page when the navigation started, if the backend knows it.
    pub from: Option<String>,
}

/// The answer to a [`NavigationRequest`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NavigationResponse {
    /// Let the surface go there.
    Allow,
    /// Stop it; the surface stays where it was.
    Cancel,
}

/// The longest page title kept, in bytes.
pub const MAX_TITLE_BYTES: usize = 1024;

/// A page title, as the chrome may show it: control characters become spaces and it is cut
/// to [`MAX_TITLE_BYTES`] at a character boundary. Made only by [`PageTitle::new`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PageTitle(String);

impl PageTitle {
    /// `raw` (what the page set), made safe to show.
    pub fn new(raw: &str) -> Self {
        let mut title = String::with_capacity(raw.len().min(MAX_TITLE_BYTES));
        for c in raw.chars() {
            let c = if c.is_control() { ' ' } else { c };
            if title.len() + c.len_utf8() > MAX_TITLE_BYTES {
                break;
            }
            title.push(c);
        }
        Self(title)
    }

    /// The text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a surface reports after the fact.
#[derive(Clone, Debug, PartialEq)]
pub enum SurfaceEvent {
    /// The top frame started loading `url` (its content is committed).
    LoadStarted {
        /// The surface.
        generation: SurfaceGeneration,
        /// The page.
        url: String,
    },
    /// The top frame finished loading `url`.
    LoadFinished {
        /// The surface.
        generation: SurfaceGeneration,
        /// The page.
        url: String,
    },
    /// The page's title changed.
    TitleChanged {
        /// The surface.
        generation: SurfaceGeneration,
        /// The new title.
        title: PageTitle,
    },
    /// The page asked for a new window (`window.open`, a link with a target). The backend
    /// never opens one; the browser decides what to do with the address.
    NewWindowRequested {
        /// The surface.
        generation: SurfaceGeneration,
        /// The address asked for.
        url: String,
    },
    /// The page scrolled (sent by backends that can observe it).
    Scrolled {
        /// The surface.
        generation: SurfaceGeneration,
        /// The new offset.
        scroll: Scroll,
    },
    /// The process that ran the page ended; the surface shows nothing until it navigates.
    ContentProcessEnded {
        /// The surface.
        generation: SurfaceGeneration,
    },
    /// The web view could not be made or prepared after the surface was (a backend that
    /// builds its web view later, when a window is at hand): it shows nothing and sends
    /// nothing more.
    Failed {
        /// The surface.
        generation: SurfaceGeneration,
        /// Why.
        error: SurfaceError,
    },
}

impl SurfaceEvent {
    /// The surface that sent it.
    pub fn generation(&self) -> SurfaceGeneration {
        match self {
            Self::LoadStarted { generation, .. }
            | Self::LoadFinished { generation, .. }
            | Self::TitleChanged { generation, .. }
            | Self::NewWindowRequested { generation, .. }
            | Self::Scrolled { generation, .. }
            | Self::ContentProcessEnded { generation }
            | Self::Failed { generation, .. } => *generation,
        }
    }
}

/// Where a surface sends what happens in it. Called on the thread the surface lives on, from
/// inside platform callbacks: an implementation must not call back into the surface.
pub trait SurfaceListener {
    /// The surface is about to navigate; answer now. The browser's implementation applies
    /// [`judge_navigation`](crate::navigation::judge_navigation) and keeps any verdict other
    /// than "go" for its model.
    fn navigation_requested(&self, request: &NavigationRequest) -> NavigationResponse;

    /// Something happened.
    fn event(&self, event: SurfaceEvent);
}

/// Why a surface call failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SurfaceError {
    /// The backend cannot do this (named).
    Unsupported(&'static str),
    /// The surface was closed.
    Closed,
    /// The platform refused, with its message.
    Backend(String),
}

impl fmt::Display for SurfaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(what) => write!(f, "this web view cannot {what}"),
            Self::Closed => f.write_str("the web view was closed"),
            Self::Backend(why) => write!(f, "the web view failed: {why}"),
        }
    }
}

impl std::error::Error for SurfaceError {}

/// What a web view cannot do that [has no zoom](WebSurface::can_zoom).
pub(crate) const NO_ZOOM: &str = "show its pages larger or smaller";

/// A web surface: one isolated HTML page area. See the module documentation.
pub trait WebSurface {
    /// The generation stamped on everything it sends.
    fn generation(&self) -> SurfaceGeneration;

    /// Loads `url` in the top frame (a navigation the browser asked for).
    fn navigate(&mut self, url: &str) -> Result<(), SurfaceError>;

    /// Loads the current page again.
    fn reload(&mut self) -> Result<(), SurfaceError>;

    /// Stops loading.
    fn stop(&mut self) -> Result<(), SurfaceError>;

    /// Goes back in the surface's own history.
    fn go_back(&mut self) -> Result<(), SurfaceError>;

    /// Goes forward in the surface's own history.
    fn go_forward(&mut self) -> Result<(), SurfaceError>;

    /// Moves and sizes it.
    fn set_bounds(&mut self, bounds: SurfaceBounds) -> Result<(), SurfaceError>;

    /// Shows or hides it (a hidden surface takes no input and is not drawn, and keeps its
    /// page).
    fn set_visible(&mut self, visible: bool) -> Result<(), SurfaceError>;

    /// Whether it can show its pages larger or smaller ([`WebSurface::set_zoom`]). It says so from the
    /// start, also while its web view is still to be made.
    fn can_zoom(&self) -> bool {
        false
    }

    /// Shows its pages `factor` times as large as they are by themselves, which is 1: the one it shows, and
    /// each that it goes to, until it is given another factor. A backend whose platform forgets the factor
    /// with a navigation sets it again by itself.
    fn set_zoom(&mut self, factor: f64) -> Result<(), SurfaceError> {
        let _ = factor;
        Err(SurfaceError::Unsupported(NO_ZOOM))
    }

    /// Gives it the keyboard focus.
    fn focus(&mut self) -> Result<(), SurfaceError>;

    /// The cookies its store would send to `url`.
    fn cookies_for_url(&self, url: &str) -> Result<Vec<WebCookie>, SurfaceError>;

    /// Every cookie its store holds.
    fn cookies(&self) -> Result<Vec<WebCookie>, SurfaceError>;

    /// Sets a cookie in its store (replacing the one with the same name, domain and path).
    fn set_cookie(&mut self, cookie: &WebCookie) -> Result<(), SurfaceError>;

    /// Deletes the cookie with the same name, domain and path from its store.
    fn delete_cookie(&mut self, cookie: &WebCookie) -> Result<(), SurfaceError>;

    /// Opens the developer tools.
    fn open_devtools(&mut self) -> Result<(), SurfaceError>;

    /// Closes it: the page goes, nothing more is sent, and every later call answers
    /// [`SurfaceError::Closed`]. Closing twice is harmless.
    fn close(&mut self);
}

/// Makes surfaces.
pub trait WebSurfaceFactory {
    /// The surfaces it makes.
    type Surface: WebSurface;

    /// A surface for `config`, sending to `listener`, with `config.cookies` in its store. It
    /// starts loading `config.url` (marked as the browser's own load) once they are there.
    fn create(
        &mut self,
        config: SurfaceConfig,
        listener: Rc<dyn SurfaceListener>,
    ) -> Result<Self::Surface, SurfaceError>;
}

/// Tells the browser's own loads from the page's: a backend sets it when the browser asks
/// for a load ([`WebSurface::navigate`], [`WebSurface::reload`], the first page) and checks it
/// when the platform asks about a top-frame navigation. The mark is cleared by the first
/// top-frame (or unknown-frame) navigation, whatever its address, so it vouches for one
/// navigation at most and a stale mark never lets a later one through.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoadMark {
    expected: Option<String>,
}

impl LoadMark {
    /// The browser is about to load `url`.
    pub fn expect(&mut self, url: &str) {
        self.expected = (url.len() <= MAX_URL_BYTES).then(|| url.to_owned());
    }

    /// Whether a navigation to `url` in `frame` is the load the browser asked for. A
    /// sub-frame navigation leaves the mark alone; any other clears it. Addresses compare as
    /// parsed URLs (so `https://a.test` is `https://a.test/`), the fragment ignored.
    pub fn take(&mut self, url: &str, frame: Frame) -> bool {
        if frame == Frame::Sub {
            return false;
        }
        let Some(expected) = self.expected.take() else {
            return false;
        };
        match (parse_url(&expected), parse_url(url)) {
            (Ok(a), Ok(b)) => a == b,
            _ => expected == url,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_load_mark_vouches_for_one_top_frame_navigation() {
        let mut mark = LoadMark::default();
        assert!(!mark.take("https://a.test/", Frame::Top), "no mark");
        mark.expect("https://a.test");
        assert!(
            !mark.take("https://a.test/", Frame::Sub),
            "a frame leaves it"
        );
        assert!(
            mark.take("https://A.test/#top", Frame::Top),
            "parsed, fragment ignored"
        );
        assert!(!mark.take("https://a.test/", Frame::Top), "used up");

        mark.expect("https://a.test/x");
        assert!(
            !mark.take("https://evil.test/x", Frame::Unknown),
            "another address"
        );
        assert!(
            !mark.take("https://a.test/x", Frame::Top),
            "cleared by that one"
        );

        mark.expect("about:blank");
        assert!(
            mark.take("about:blank", Frame::Top),
            "compared as text when not a URL"
        );
        mark.expect(&format!("https://a.test/{}", "a".repeat(MAX_URL_BYTES)));
        assert!(
            !mark.take("https://a.test/", Frame::Top),
            "an overlong address is no mark"
        );
    }

    #[test]
    fn web_views_move_only_when_the_page_area_or_the_scale_changed() {
        let at = |x, y, width, height| SurfaceBounds {
            x,
            y,
            width,
            height,
        };
        let mut placement = Placement::default();
        assert_eq!(placement.bounds(), None);
        let area = at(0.0, 80.0, 800.0, 600.0);
        assert_eq!(placement.place(area, 2.0), Some(area), "the first frame");
        assert_eq!(placement.place(area, 2.0), None, "an idle frame");
        assert_eq!(placement.place(area, 2.0), None);
        let resized = at(0.0, 80.0, 900.0, 600.0);
        assert_eq!(placement.place(resized, 2.0), Some(resized), "a resize");
        let moved = at(0.0, 120.0, 900.0, 560.0);
        assert_eq!(
            placement.place(moved, 2.0),
            Some(moved),
            "the find bar opened"
        );
        assert_eq!(
            placement.place(moved, 1.0),
            Some(moved),
            "another display's scale"
        );
        assert_eq!(placement.place(moved, 1.0), None);
        assert_eq!(placement.bounds(), Some(moved));
        // A size the platform would refuse reads as zero.
        assert_eq!(
            placement.place(at(f64::NAN, 10.0, -5.0, f64::INFINITY), 1.0),
            Some(at(0.0, 10.0, 0.0, 0.0))
        );
    }

    #[test]
    fn titles_are_bounded_and_without_control_characters() {
        assert_eq!(PageTitle::new("Sign in\n\tnow").as_str(), "Sign in  now");
        let long = "\u{e9}".repeat(MAX_TITLE_BYTES);
        let t = PageTitle::new(&long);
        assert!(t.as_str().len() <= MAX_TITLE_BYTES);
        assert_eq!(
            t.as_str().len(),
            MAX_TITLE_BYTES,
            "cut at a character boundary"
        );
        assert_eq!(PageTitle::new("").as_str(), "");
    }

    /// A backend that says nothing of a zoom.
    struct Plain;

    impl WebSurface for Plain {
        fn generation(&self) -> SurfaceGeneration {
            SurfaceGeneration::new(1)
        }
        fn navigate(&mut self, _: &str) -> Result<(), SurfaceError> {
            Ok(())
        }
        fn reload(&mut self) -> Result<(), SurfaceError> {
            Ok(())
        }
        fn stop(&mut self) -> Result<(), SurfaceError> {
            Ok(())
        }
        fn go_back(&mut self) -> Result<(), SurfaceError> {
            Ok(())
        }
        fn go_forward(&mut self) -> Result<(), SurfaceError> {
            Ok(())
        }
        fn set_bounds(&mut self, _: SurfaceBounds) -> Result<(), SurfaceError> {
            Ok(())
        }
        fn set_visible(&mut self, _: bool) -> Result<(), SurfaceError> {
            Ok(())
        }
        fn focus(&mut self) -> Result<(), SurfaceError> {
            Ok(())
        }
        fn cookies_for_url(&self, _: &str) -> Result<Vec<WebCookie>, SurfaceError> {
            Ok(Vec::new())
        }
        fn cookies(&self) -> Result<Vec<WebCookie>, SurfaceError> {
            Ok(Vec::new())
        }
        fn set_cookie(&mut self, _: &WebCookie) -> Result<(), SurfaceError> {
            Ok(())
        }
        fn delete_cookie(&mut self, _: &WebCookie) -> Result<(), SurfaceError> {
            Ok(())
        }
        fn open_devtools(&mut self) -> Result<(), SurfaceError> {
            Ok(())
        }
        fn close(&mut self) {}
    }

    #[test]
    fn a_backend_that_says_nothing_of_a_zoom_has_none() {
        let mut surface = Plain;
        assert!(!surface.can_zoom());
        let refused = SurfaceError::Unsupported("show its pages larger or smaller");
        assert_eq!(surface.set_zoom(1.5), Err(refused));
    }

    #[test]
    fn events_name_their_surface_and_errors_say_why() {
        let g = SurfaceGeneration::new(7);
        assert_eq!(g.get(), 7);
        for e in [
            SurfaceEvent::LoadStarted {
                generation: g,
                url: "u".into(),
            },
            SurfaceEvent::LoadFinished {
                generation: g,
                url: "u".into(),
            },
            SurfaceEvent::TitleChanged {
                generation: g,
                title: PageTitle::new("t"),
            },
            SurfaceEvent::NewWindowRequested {
                generation: g,
                url: "u".into(),
            },
            SurfaceEvent::Scrolled {
                generation: g,
                scroll: Scroll::default(),
            },
            SurfaceEvent::ContentProcessEnded { generation: g },
            SurfaceEvent::Failed {
                generation: g,
                error: SurfaceError::Closed,
            },
        ] {
            assert_eq!(e.generation(), g);
        }
        for e in [
            SurfaceError::Unsupported("stop"),
            SurfaceError::Closed,
            SurfaceError::Backend("x".into()),
        ] {
            assert!(!e.to_string().is_empty());
        }
    }
}
