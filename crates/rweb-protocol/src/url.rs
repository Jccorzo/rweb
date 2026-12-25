//! Absolute `http(s)` URLs as every part of rweb reads them: the one parser for origins, hosts
//! and paths that the runtime's navigation resolver, the browser's URL bar and the web
//! fallback share.
//!
//! [`parse_url`] reads an absolute `http` or `https` URL strictly: any other scheme, a host
//! that is not an ASCII name or an address, or is longer than a name can be
//! ([`MAX_HOST_BYTES`]), user information, a bad port, a space, a control character, a backslash or
//! more than [`MAX_URL_BYTES`] is an error, never a panic.
//! International host names are not converted: they are refused, and a `xn--` name is an
//! ordinary ASCII name. Which schemes may be opened where (plain `http` only to loopback) is
//! the caller's rule; [`ParsedUrl::is_loopback`] is what it asks.
//!
//! Two URLs are on the same origin when their [`ParsedUrl::origin`] strings are equal.
//! [`ParsedUrl::same_site`] is the conservative reading of "same site" available without a
//! public suffix list: the same scheme and the same host.

use core::fmt;
use std::net::Ipv6Addr;

/// The longest URL accepted, in bytes.
pub const MAX_URL_BYTES: usize = 8192;

/// The longest host, in bytes: the longest name the DNS has.
pub const MAX_HOST_BYTES: usize = 253;

/// The longest part of a host between two dots, in bytes.
pub const MAX_HOST_PART_BYTES: usize = 63;

/// Why a URL was refused: the URL (shortened) and the reason, as one sentence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UrlError(pub String);

impl fmt::Display for UrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UrlError {}

/// An error naming `text` (its first 80 characters) and `why`.
pub fn url_error(text: &str, why: &str) -> UrlError {
    let shown: String = text.chars().take(80).collect();
    UrlError(format!("`{shown}` {why}"))
}

/// A parsed absolute URL: its origin and its path with query (the fragment dropped).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ParsedUrl {
    /// `https` or `http`.
    pub scheme: &'static str,
    /// The host, lowercase: a name, a dotted-quad IPv4 address, or an IPv6 address in brackets
    /// (in its canonical form).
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

    /// Whether `other` is on the same site, as far as can be told without a public suffix
    /// list: the same scheme and the same host (one trailing dot ignored). Two hosts under one
    /// registrable domain (`a.example.com`, `b.example.com`) count as different sites, so a
    /// caller using this to pick cookies may withhold a `SameSite=Strict` cookie a browser
    /// with the list would send, but never sends one a browser would withhold.
    pub fn same_site(&self, other: &ParsedUrl) -> bool {
        self.scheme == other.scheme && self.host_without_dot() == other.host_without_dot()
    }

    /// The host with one trailing dot removed (`example.com.` is `example.com`).
    pub fn host_without_dot(&self) -> &str {
        self.host.strip_suffix('.').unwrap_or(&self.host)
    }
}

impl fmt::Display for ParsedUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.origin(), self.path)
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

/// Checks text that names a place (a URL, or a link target): not empty, at most
/// [`MAX_URL_BYTES`], and no space, control character or backslash.
pub fn check_url_text(text: &str) -> Result<(), UrlError> {
    if text.is_empty() {
        return Err(url_error(text, "is empty"));
    }
    if text.len() > MAX_URL_BYTES {
        return Err(url_error(text, "is too long"));
    }
    if text
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return Err(url_error(
            text,
            "holds a space, a control character or a backslash",
        ));
    }
    Ok(())
}

/// Whether `text` is a path on the origin of the page that names it, which is where a page's models
/// and images load from (`/models/a.glb`): it starts with one `/` (`//` names another host), and is
/// text that names a place ([`check_url_text`]). Another origin, a scheme and a relative path are
/// not.
pub fn is_origin_path(text: &str) -> bool {
    text.starts_with('/') && !text.starts_with("//") && check_url_text(text).is_ok()
}

/// Whether `host` is no longer than a name in the DNS can be, nor any part of it between two dots. A
/// longer one names no server, and it is a page's to choose where a browser asks the user about it.
fn is_host_length(host: &str) -> bool {
    // The dot that may end a name is the root's, and no part of its length.
    let name = host.strip_suffix('.').unwrap_or(host);
    name.len() <= MAX_HOST_BYTES
        && name
            .split('.')
            .all(|part| part.len() <= MAX_HOST_PART_BYTES)
}

/// Parses an absolute `http(s)` URL strictly. Any other scheme is an error.
pub fn parse_url(url: &str) -> Result<ParsedUrl, UrlError> {
    check_url_text(url)?;
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    let (scheme, rest) = if lower.starts_with("https://") {
        ("https", &url[8..])
    } else if lower.starts_with("http://") {
        ("http", &url[7..])
    } else {
        return Err(url_error(url, "is not an http(s) URL"));
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    if authority.is_empty() {
        return Err(url_error(url, "has no host"));
    }
    if authority.contains('@') {
        return Err(url_error(url, "carries a user name or password"));
    }
    let (host, port) = if let Some(after) = authority.strip_prefix('[') {
        let close = after
            .find(']')
            .ok_or_else(|| url_error(url, "has an unclosed IPv6 address"))?;
        let inside = &after[..close];
        let ip: Ipv6Addr = inside
            .parse()
            .map_err(|_| url_error(url, "has a malformed IPv6 address"))?;
        let host = format!("[{ip}]");
        match &after[close + 1..] {
            "" => (host, None),
            p => (
                host,
                Some(
                    p.strip_prefix(':')
                        .ok_or_else(|| url_error(url, "has text after its host"))?,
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
        return Err(url_error(
            url,
            "has a host that is not a name or an address",
        ));
    }
    if !is_host_length(&host) {
        return Err(url_error(url, "has a host longer than a name can be"));
    }
    let port = match port {
        None => None,
        Some(p) => {
            if p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()) {
                return Err(url_error(url, "has a bad port"));
            }
            let n: u16 = p.parse().map_err(|_| url_error(url, "has a bad port"))?;
            if n == 0 {
                return Err(url_error(url, "has a bad port"));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_parse_into_origin_and_path() {
        let u = parse_url("HTTPS://Shop.Test:443/a/b?q=1#frag").unwrap();
        assert_eq!(
            (u.scheme, u.host.as_str(), u.port, u.path.as_str()),
            ("https", "shop.test", None, "/a/b?q=1")
        );
        assert_eq!(u.origin(), "https://shop.test");
        assert_eq!(u.to_string(), "https://shop.test/a/b?q=1");
        let u = parse_url("http://127.0.0.1:3000?x").unwrap();
        assert_eq!(
            (u.origin().as_str(), u.path.as_str()),
            ("http://127.0.0.1:3000", "/?x")
        );
        assert!(u.is_loopback());
        assert_eq!(parse_url("http://[0:0::1]:8/").unwrap().host, "[::1]");
        assert!(parse_url("http://[0:0::1]/").unwrap().is_loopback());
        for bad in [
            "",
            "ftp://a/",
            "https://",
            "https://u@a/",
            "https://[::1/",
            "https://[1:2]/",
            "https://[::1]x/",
            "https://a:0/",
            "https://a:99999/",
            "https://a b/",
            "https://a\\b/",
            "https://exa_mple.com/",
            "https://h\u{e9}.test/",
        ] {
            assert!(parse_url(bad).is_err(), "{bad}");
        }
        let long = format!("https://a.test/{}", "a".repeat(MAX_URL_BYTES));
        assert!(parse_url(&long).is_err());
    }

    #[test]
    fn a_host_is_no_longer_than_a_name_can_be() {
        let part = "a".repeat(MAX_HOST_PART_BYTES);
        let long = format!("{part}.{part}.{part}.{}", "b".repeat(61));
        assert_eq!(long.len(), MAX_HOST_BYTES);
        for host in [part.clone(), long.clone(), format!("{long}.")] {
            let url = parse_url(&format!("https://{host}:8443/x")).unwrap();
            assert_eq!(url.host, host);
        }
        for host in [
            format!("{part}a"),
            format!("a.{part}a.test"),
            format!("{long}b"),
        ] {
            let refused = parse_url(&format!("https://{host}/x")).unwrap_err();
            let says = refused.to_string();
            assert!(says.contains("longer than a name can be"), "{says}");
        }
    }

    #[test]
    fn a_path_on_the_page_s_origin_names_no_other_place() {
        let longest = format!("/{}", "a".repeat(MAX_URL_BYTES - 1));
        for path in [
            "/",
            "/models/a.glb",
            "/models/a.glb?v=2#lid",
            "/a//b",
            "/\u{e9}.glb",
            &longest,
        ] {
            assert!(is_origin_path(path), "{path}");
        }
        let longer = format!("{longest}a");
        for text in [
            "",
            "a.glb",
            "./a.glb",
            "//elsewhere.test/a.glb",
            "https://elsewhere.test/a.glb",
            "data:model/gltf-binary;base64,AA==",
            "/a b.glb",
            "/a\u{a0}b.glb",
            "/a\tb.glb",
            "/a\u{0}b.glb",
            "/\\elsewhere.test/a.glb",
            &longer,
        ] {
            assert!(!is_origin_path(text), "{text}");
        }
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

    #[test]
    fn same_site_is_scheme_and_host() {
        let u = |s| parse_url(s).unwrap();
        assert!(u("https://a.test/x").same_site(&u("https://a.test:8443/y")));
        assert!(u("https://a.test/").same_site(&u("https://a.test./")));
        assert!(!u("https://a.test/").same_site(&u("http://a.test/")));
        assert!(!u("https://a.example.com/").same_site(&u("https://b.example.com/")));
    }
}
