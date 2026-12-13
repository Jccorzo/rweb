//! Where a link or a `Navigator.go(..)` call may take a tab: one resolver for both.
//!
//! A target is either a path on the page's own origin (`/orders/2`, `orders/2` relative to the
//! current path, `?page=2`), or an absolute URL. An absolute URL must be `https://`, or
//! `http://` to a loopback host (`localhost`, `127.0.0.0/8`, `[::1]`) for development; every
//! other scheme (`javascript:`, `file:`, `data:` ...) and plain HTTP to any other host is
//! refused. Hostile text (control characters, backslashes, userinfo, bad ports, overlong
//! input) is an error, never a panic.
//!
//! Page code's navigation requests are recorded with the page that made them
//! ([`NavigationRequest`]); [`crate::tab::TabHandle::take_navigation_requests`] hands the
//! embedder only those of the page the tab still shows, so a request made by a page the user
//! already left (a task finishing late) is dropped, never followed.

use std::fmt;

use crate::bridge::PageId;

/// The longest target accepted, in bytes.
pub const MAX_TARGET_BYTES: usize = 8192;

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

/// A navigation page code asked for, with the page that asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationRequest {
    /// The page whose code asked.
    pub page: Option<PageId>,
    /// Where to, as page code wrote it (resolved against that page when taken).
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
    let shown: String = target.chars().take(80).collect();
    NavError(format!("`{shown}` {why}"))
}

/// A parsed absolute URL: its origin and its path with query (the fragment dropped).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUrl {
    /// `https` or `http`.
    pub scheme: &'static str,
    /// The host, lowercase (IPv6 in brackets).
    pub host: String,
    /// The port, when it is not the scheme's default.
    pub port: Option<u16>,
    /// The path and query (`/` at least).
    pub path: String,
}

impl ParsedUrl {
    /// `scheme://host[:port]`.
    pub fn origin(&self) -> String {
        match self.port {
            Some(p) => format!("{}://{}:{p}", self.scheme, self.host),
            None => format!("{}://{}", self.scheme, self.host),
        }
    }

    /// Whether the host is loopback (`localhost`, `127.0.0.0/8`, `[::1]`).
    pub fn is_loopback(&self) -> bool {
        is_loopback_host(&self.host)
    }
}

/// Whether `host` is `localhost`, an address in `127.0.0.0/8`, or `[::1]`.
pub fn is_loopback_host(host: &str) -> bool {
    if host == "localhost" || host == "[::1]" {
        return true;
    }
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts[0] == "127"
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 3 && p.bytes().all(|b| b.is_ascii_digit()))
        && parts
            .iter()
            .all(|p| p.parse::<u16>().is_ok_and(|n| n <= 255))
}

fn clean(target: &str) -> Result<(), NavError> {
    if target.is_empty() {
        return Err(err(target, "is empty"));
    }
    if target.len() > MAX_TARGET_BYTES {
        return Err(err(target, "is too long"));
    }
    if target
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return Err(err(
            target,
            "holds a space, a control character or a backslash",
        ));
    }
    Ok(())
}

/// Parses an absolute `http(s)` URL strictly. Any other scheme is an error.
pub fn parse_url(url: &str) -> Result<ParsedUrl, NavError> {
    clean(url)?;
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    let (scheme, rest) = if lower.starts_with("https://") {
        ("https", &url[8..])
    } else if lower.starts_with("http://") {
        ("http", &url[7..])
    } else {
        return Err(err(url, "is not an http(s) URL"));
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    if authority.is_empty() {
        return Err(err(url, "has no host"));
    }
    if authority.contains('@') {
        return Err(err(url, "carries a user name or password"));
    }
    let (host, port) = if let Some(after) = authority.strip_prefix('[') {
        let close = after
            .find(']')
            .ok_or_else(|| err(url, "has an unclosed IPv6 address"))?;
        let inside = &after[..close];
        if inside.is_empty() || !inside.chars().all(|c| c.is_ascii_hexdigit() || c == ':') {
            return Err(err(url, "has a malformed IPv6 address"));
        }
        let host = format!("[{}]", inside.to_ascii_lowercase());
        match &after[close + 1..] {
            "" => (host, None),
            p => (
                host,
                Some(
                    p.strip_prefix(':')
                        .ok_or_else(|| err(url, "has text after its host"))?,
                ),
            ),
        }
    } else {
        match authority.split_once(':') {
            Some((h, p)) => (h.to_ascii_lowercase(), Some(p)),
            None => (authority.to_ascii_lowercase(), None),
        }
    };
    if host.is_empty()
        || !host.starts_with('[')
            && !host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
    {
        return Err(err(url, "has a host that is not a name or an address"));
    }
    let port = match port {
        None => None,
        Some(p) => {
            if p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()) {
                return Err(err(url, "has a bad port"));
            }
            let n: u16 = p.parse().map_err(|_| err(url, "has a bad port"))?;
            if n == 0 {
                return Err(err(url, "has a bad port"));
            }
            let default = if scheme == "https" { 443 } else { 80 };
            (n != default).then_some(n)
        }
    };
    let tail = tail.split('#').next().unwrap_or("");
    let path = if tail.is_empty() {
        "/".to_owned()
    } else if tail.starts_with('?') {
        format!("/{tail}")
    } else {
        tail.to_owned()
    };
    Ok(ParsedUrl {
        scheme,
        host,
        port,
        path,
    })
}

/// Resolves `target` (a link's `href`, or what page code passed to `Navigator.go`) for a tab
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
                    "is plain HTTP; only https, or http to this machine for development, may be opened",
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

    #[test]
    fn loopback_hosts() {
        for h in ["localhost", "127.0.0.1", "127.255.0.9", "[::1]"] {
            assert!(is_loopback_host(h), "{h}");
        }
        for h in [
            "128.0.0.1",
            "127.0.0",
            "127.0.0.256",
            "localhost.evil",
            "[::2]",
        ] {
            assert!(!is_loopback_host(h), "{h}");
        }
    }
}
