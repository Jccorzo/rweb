//! Where a link or a `Navigator.go(..)` call may take a tab: one resolver for both.
//!
//! A target is either a path on the page's own origin (`/orders/2`, `orders/2` relative to the
//! current path, `?page=2`), or an absolute URL. An absolute URL must be `https://`, or
//! `http://` to a loopback host (`localhost`, `127.0.0.0/8`, `[::1]`) for development; every
//! other scheme (`javascript:`, `file:`, `data:` ...) and plain HTTP to any other host is
//! refused. Hostile text (control characters, backslashes, userinfo, bad ports, overlong
//! input) is an error, never a panic.
//!
//! A guest's navigation requests (`Navigator.go`) are recorded with the page that made them
//! ([`NavigationRequest`]) in that page's own context, and handed to the embedder by
//! [`crate::guest::GuestPage::take_navigation_requests`]: a page the user left takes its
//! context, and its requests, with it.

use std::fmt;

/// Absolute URLs are read by the protocol crate's one parser, shared with the browser and the
/// web fallback.
pub use rweb_protocol::url::{ParsedUrl, is_loopback_host, parse_url};
use rweb_protocol::url::{UrlError, check_url_text, url_error};

use crate::context::PageId;

/// The longest target accepted, in bytes.
pub const MAX_TARGET_BYTES: usize = rweb_protocol::url::MAX_URL_BYTES;

/// Where a navigation goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavTarget {
    /// A path (with query) on the tab's own origin: the tab loads it.
    Path(String),
    /// Another origin: the embedder decides (a browser moves the tab to that origin).
    External {
        /// The origin (`https://example.com`, lowercase, default port left out).
        origin: String,
        /// The path and query on it.
        path: String,
    },
}

impl NavTarget {
    /// The target as a URL, given the tab's own origin.
    pub fn url(&self, origin: &str) -> String {
        match self {
            Self::Path(p) => format!("{origin}{p}"),
            Self::External { origin, path } => format!("{origin}{path}"),
        }
    }
}

/// A navigation a page asked for, with the page that asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationRequest {
    /// The page that asked.
    pub page: Option<PageId>,
    /// Where to, as the page wrote it (resolved against that page when taken).
    pub target: String,
}

/// Why a target was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavError(pub String);

impl fmt::Display for NavError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NavError {}

fn err(target: &str, why: &str) -> NavError {
    NavError::from(url_error(target, why))
}

impl From<UrlError> for NavError {
    fn from(e: UrlError) -> Self {
        Self(e.0)
    }
}

fn clean(target: &str) -> Result<(), NavError> {
    Ok(check_url_text(target)?)
}

/// Resolves `target` (a link's `href`, or what a page passed to `Navigator.go`) for a tab
/// on `origin` showing `current` (its path and query). See the module documentation.
pub fn resolve(origin: &str, current: &str, target: &str) -> Result<NavTarget, NavError> {
    clean(target)?;
    if target.starts_with("//") {
        return Err(err(target, "is a scheme-relative URL; write the scheme"));
    }
    if let Some(colon) = target.find(':') {
        let before = &target[..colon];
        let is_scheme = !before.is_empty()
            && !before.contains(['/', '?', '#'])
            && before
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
        if is_scheme {
            let url = parse_url(target)?;
            if url.scheme == "http" && !url.is_loopback() {
                return Err(err(
                    target,
                    "is plain HTTP; only https, or http to this computer for development, may be opened",
                ));
            }
            let other = url.origin();
            return Ok(if other.eq_ignore_ascii_case(origin) {
                NavTarget::Path(url.path)
            } else {
                NavTarget::External {
                    origin: other,
                    path: url.path,
                }
            });
        }
    }
    let target = target.split('#').next().unwrap_or("");
    let base = current.split(['?', '#']).next().unwrap_or("/");
    let joined = if target.is_empty() {
        current.split('#').next().unwrap_or("/").to_owned()
    } else if target.starts_with('/') {
        target.to_owned()
    } else if target.starts_with('?') {
        format!("{base}{target}")
    } else {
        let dir = match base.rfind('/') {
            Some(i) => &base[..=i],
            None => "/",
        };
        format!("{dir}{target}")
    };
    Ok(NavTarget::Path(normalize(&joined)))
}

/// Removes `.` and `..` segments from a path (keeping its query).
fn normalize(path: &str) -> String {
    let (p, q) = match path.find('?') {
        Some(i) => (&path[..i], &path[i..]),
        None => (path, ""),
    };
    let mut out: Vec<&str> = Vec::new();
    let trailing = p.ends_with('/') || p.ends_with("/.") || p.ends_with("/..");
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    let mut s = String::from("/");
    s.push_str(&out.join("/"));
    if trailing && !out.is_empty() {
        s.push('/');
    }
    s.push_str(q);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const O: &str = "https://shop.test";

    #[test]
    fn the_longest_url_a_page_may_name_is_one_that_is_followed() {
        let limits = rweb_view::Limits::DEFAULT;
        assert_eq!(limits.max_url_bytes, MAX_TARGET_BYTES);
        let longest = format!("/{}", "a".repeat(limits.max_url_bytes - 1));
        assert_eq!(
            resolve(O, "/", &longest),
            Ok(NavTarget::Path(longest.clone()))
        );
        assert_eq!(
            crate::transport::asset_url(O, &longest),
            Ok(format!("{O}{longest}"))
        );
    }

    #[test]
    fn paths_resolve_against_the_current_page() {
        let r = |t| resolve(O, "/orders/2?x=1", t).unwrap();
        assert_eq!(r("/orders/3"), NavTarget::Path("/orders/3".into()));
        assert_eq!(r("3"), NavTarget::Path("/orders/3".into()));
        assert_eq!(r("../handbook"), NavTarget::Path("/handbook".into()));
        assert_eq!(r("?page=2"), NavTarget::Path("/orders/2?page=2".into()));
        assert_eq!(r("/a/../../b#top"), NavTarget::Path("/b".into()));
        assert_eq!(
            r("https://SHOP.test:443/x"),
            NavTarget::Path("/x".into()),
            "its own origin is a path"
        );
    }

    #[test]
    fn other_origins_must_be_https_or_loopback() {
        assert_eq!(
            resolve(O, "/", "https://Example.com/a?b").unwrap(),
            NavTarget::External {
                origin: "https://example.com".into(),
                path: "/a?b".into()
            }
        );
        assert_eq!(
            resolve(O, "/", "http://127.0.0.1:3000").unwrap(),
            NavTarget::External {
                origin: "http://127.0.0.1:3000".into(),
                path: "/".into()
            }
        );
        for bad in [
            "http://example.com/",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,x",
            "//evil.test/x",
            "https://user:pw@evil.test/",
            "https://evil.test:99999/",
            "https://evil.test:0/",
            "https://[::1/",
            "https://a b/",
            "https://a\\b/",
            "",
            "https://",
            "https://exa_mple.com/",
        ] {
            assert!(resolve(O, "/", bad).is_err(), "{bad} should be refused");
        }
        let long = format!("/{}", "a".repeat(MAX_TARGET_BYTES));
        assert!(resolve(O, "/", &long).is_err());
    }
}
