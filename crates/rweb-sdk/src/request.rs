//! The request a loader or a server function runs for, on the server: its headers and
//! cookies, and a way to refuse the user now.
//!
//! The server enters the request's context for every poll of the work it runs for that
//! request: a page's loader, a server function called over HTTP, and each step of a
//! server-driven page's instance while it handles an events request (`docs/SERVER.md`,
//! "Server-driven pages"). Authority is re-checked there, on every request: a function that
//! finds the user may no longer do what it is asked calls [`refuse`], and
//!
//! - a page load is answered `403` with the message;
//! - a server function call over HTTP is answered `403` with the message;
//! - a server-driven page ends, its last frame stays in the browser with the message.
//!
//! ```ignore
//! #[server]
//! async fn cancel_order(id: u64) -> Result<Order, AppError> {
//!     if rweb::request::cookie("session").as_deref() != Some(expected()) {
//!         rweb::request::refuse("You are signed out.");
//!         return Err(AppError::SignedOut);
//!     }
//!     ...
//! }
//! ```
//!
//! Outside a request (a guest in the browser, a test calling the function directly) there is
//! no context: [`header`] and [`cookie`] give `None`, and [`refuse`] does nothing.

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

/// The most headers a context keeps; the rest are dropped.
pub const MAX_HEADERS: usize = 64;
/// The most bytes of one header value a context keeps; a longer one is dropped.
pub const MAX_HEADER_BYTES: usize = 8 * 1024;

/// One request's context: see the module documentation. Shared by the work run for it.
///
/// Its `Debug` form shows header names only: their values hold cookies.
#[derive(Default)]
pub struct RequestContext {
    /// Header names in lowercase, with their values, in the order they came.
    headers: Vec<(String, String)>,
    refused: Mutex<Option<String>>,
}

impl std::fmt::Debug for RequestContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(n, _)| n.as_str()).collect();
        f.debug_struct("RequestContext")
            .field("headers", &names)
            .finish_non_exhaustive()
    }
}

impl RequestContext {
    /// A context holding `headers` (names in any case), within [`MAX_HEADERS`] and
    /// [`MAX_HEADER_BYTES`].
    pub fn new<'a>(headers: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        Self {
            headers: headers
                .into_iter()
                .filter(|(_, v)| v.len() <= MAX_HEADER_BYTES)
                .take(MAX_HEADERS)
                .map(|(n, v)| (n.to_ascii_lowercase(), v.to_owned()))
                .collect(),
            refused: Mutex::new(None),
        }
    }

    /// The first value of header `name` (any case).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// The value of cookie `name` in the request's `Cookie` headers.
    pub fn cookie(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .filter(|(n, _)| n == "cookie")
            .flat_map(|(_, v)| v.split(';'))
            .filter_map(|pair| pair.trim().split_once('='))
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v)
    }

    /// Why the work run for this request refused the user, if it did (the first reason).
    pub fn refused(&self) -> Option<String> {
        self.refused
            .lock()
            .map(|r| r.clone())
            .unwrap_or_else(|e| e.into_inner().clone())
    }

    fn refuse(&self, message: String) {
        let mut slot = self.refused.lock().unwrap_or_else(|e| e.into_inner());
        slot.get_or_insert(message);
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<RequestContext>>> = const { RefCell::new(None) };
}

/// The context entered on this thread, if any.
pub fn current() -> Option<Arc<RequestContext>> {
    CURRENT.with(|c| c.borrow().clone())
}

/// The first value of header `name` of the request this runs for.
pub fn header(name: &str) -> Option<String> {
    current().and_then(|c| c.header(name).map(str::to_owned))
}

/// The value of cookie `name` of the request this runs for.
pub fn cookie(name: &str) -> Option<String> {
    current().and_then(|c| c.cookie(name).map(str::to_owned))
}

/// Refuses the user of the request this runs for, saying `message` (see the module
/// documentation). The first refusal of a request is the one kept.
pub fn refuse(message: impl Into<String>) {
    if let Some(c) = current() {
        c.refuse(message.into());
    }
}

/// Enters `ctx` on this thread until the guard drops (then what was entered before comes
/// back): for a server, around each step of work it runs for a request.
pub fn enter(ctx: Arc<RequestContext>) -> Entered {
    Entered(CURRENT.with(|c| c.replace(Some(ctx))))
}

/// The guard of [`enter`].
#[derive(Debug)]
#[must_use = "the context is left when the guard drops"]
pub struct Entered(Option<Arc<RequestContext>>);

impl Drop for Entered {
    fn drop(&mut self) {
        let previous = self.0.take();
        CURRENT.with(|c| *c.borrow_mut() = previous);
    }
}

/// `future`, with `ctx` entered for each of its polls: for a server, the work it runs for a
/// request (a loader, a server function).
pub fn scope<F: Future>(ctx: Arc<RequestContext>, future: F) -> Scoped<F> {
    Scoped {
        ctx,
        future: Box::pin(future),
    }
}

/// The future of [`scope`].
#[derive(Debug)]
pub struct Scoped<F> {
    ctx: Arc<RequestContext>,
    future: Pin<Box<F>>,
}

impl<F: Future> Future for Scoped<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let _entered = enter(self.ctx.clone());
        self.future.as_mut().poll(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_context_is_there_only_while_it_is_entered_and_keeps_the_first_refusal() {
        assert!(current().is_none());
        refuse("nobody hears this");
        let ctx = Arc::new(RequestContext::new([
            ("Cookie", "a=1; session=s1"),
            ("X-Other", "v"),
            ("cookie", "b=2"),
        ]));
        {
            let _e = enter(ctx.clone());
            assert_eq!(cookie("session").as_deref(), Some("s1"));
            assert_eq!(cookie("b").as_deref(), Some("2"));
            assert_eq!(cookie("c"), None);
            assert_eq!(header("x-other").as_deref(), Some("v"));
            let inner = Arc::new(RequestContext::default());
            {
                let _e = enter(inner.clone());
                assert_eq!(cookie("session"), None);
                refuse("inner");
            }
            assert_eq!(inner.refused().as_deref(), Some("inner"));
            refuse("first");
            refuse("second");
        }
        assert!(current().is_none());
        assert_eq!(ctx.refused().as_deref(), Some("first"));
    }

    #[test]
    fn a_context_s_debug_form_shows_no_header_s_value() {
        let ctx = RequestContext::new([("Cookie", "session=s1")]);
        let shown = format!("{ctx:?}");
        assert!(shown.contains("cookie") && !shown.contains("s1"), "{shown}");
    }

    #[test]
    fn a_context_drops_what_is_over_its_bounds() {
        let long = "x".repeat(MAX_HEADER_BYTES + 1);
        let ctx = RequestContext::new([("cookie", long.as_str()), ("a", "1")]);
        assert_eq!(ctx.header("cookie"), None);
        let many: Vec<(String, String)> = (0..MAX_HEADERS + 5)
            .map(|i| (format!("h{i}"), "v".to_owned()))
            .collect();
        let ctx = RequestContext::new(many.iter().map(|(n, v)| (n.as_str(), v.as_str())));
        assert_eq!(ctx.headers.len(), MAX_HEADERS);
    }
}
