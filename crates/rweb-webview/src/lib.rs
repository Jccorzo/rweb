//! The rweb browser's HTML fallback: its rules, which need no window, and the web view backend.
//!
//! When a server answers the Rust engine with an ordinary HTML page instead of rweb frames,
//! the browser can show that page in an isolated web surface (the operating system's web
//! view), and a sign-in or payment that passes through HTML pages can land back in the
//! Rust page with its session cookie. This crate holds every rule of that which needs no
//! window and no web view:
//!
//! - [`policy`]: [`WebFallbackPolicy`], which addresses may ever be shown as HTML, with its
//!   three modes, host patterns, downgrade protection and one decision function;
//! - [`origins`]: [`KnownRustOrigins`], the origins known to serve rweb frames;
//! - [`surface`]: the engine seam, [`WebSurface`] and the events a surface sends;
//! - [`navigation`]: [`judge_navigation`], what a surface does with a navigation it is about
//!   to make (go ahead, hand back to the Rust engine, open in the system browser, block);
//! - [`cookie_bridge`]: which cookies may cross between a surface and the Rust engine's jar,
//!   in both directions;
//! - [`lifecycle`]: [`SurfacePool`], the live, hibernated and closed surfaces of a window and
//!   which of them are visible;
//! - [`handover`]: a surface whose web view is built later, when a window is at hand, with
//!   every call defined while it waits;
//! - `os` (feature `os-webview`, macOS): the web view backend, WebKit through wry;
//! - `scripted` (feature `test-support`): a web surface without a web view for tests.
//!
//! Everything but `os` is plain data and pure functions: no I/O, no clock, no threads. The
//! browser's tab model applies these rules (which engine shows a page, the hand-back, the
//! surfaces of a window). It does not depend on the runtime, and the runtime does not depend
//! on it. See `docs/WEBVIEW.md` in the repository.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod cookie_bridge;
pub mod handover;
pub mod lifecycle;
pub mod navigation;
pub mod origins;
#[cfg(all(feature = "os-webview", target_os = "macos"))]
pub mod os;
pub mod policy;
#[cfg(any(test, feature = "test-support"))]
pub mod scripted;
pub mod surface;

pub use cookie_bridge::WebCookie;
pub use lifecycle::{SurfaceId, SurfacePool, SurfaceState};
pub use navigation::{NavigationVerdict, judge_navigation};
pub use origins::{KnownRustOrigins, Origin};
pub use policy::{
    BlockReason, Decision, FallbackRequest, HostPattern, Initiator, PolicyError, RequestKind,
    UnlistedHtml, WebFallbackMode, WebFallbackPolicy,
};
pub use surface::{
    Frame, NavigationRequest, NavigationResponse, Placement, SurfaceEvent, SurfaceGeneration,
    SurfaceListener, WebSurface, WebSurfaceFactory,
};
