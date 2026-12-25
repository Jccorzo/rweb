//! What the user typed into the URL bar, as a place the browser may open, and how secure it is.
//!
//! The browser opens `https://` URLs, and plain `http://` only to this machine (`localhost`,
//! `127.0.0.0/8`, `[::1]`) for development: the same rule as the runtime's navigation
//! resolver and its native fetcher, through the same parser
//! ([`rweb_protocol::url::parse_url`]). Text without a scheme gets one: `http://` for a
//! loopback host, `https://` for any other. Every other scheme, plain HTTP to another host and
//! malformed text are refused with a reason, never a panic.

use std::fmt;

use rweb_runtime::nav::{NavTarget, parse_url};

/// A place the browser may open: an origin and a path (with query) on it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Address {
    /// `https://host[:port]` or `http://<loopback>[:port]`, lowercase, default port left out.
    pub origin: String,
    /// The path and query (`/` at least).
    pub path: String,
}

/// How a page's connection is protected, as the URL bar shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Security {
    /// HTTPS: the server's certificate was checked by the operating system.
    Https,
    /// Plain HTTP to this machine, for development: nothing leaves the computer.
    LoopbackHttp,
}

impl Security {
    /// The short label the URL bar shows.
    pub fn label(self) -> &'static str {
        match self {
            Self::Https => "https",
            Self::LoopbackHttp => "dev http",
        }
    }
}

/// Why typed text cannot be opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused(pub String);

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

impl Address {
    /// The address of `text` as typed into the URL bar. See the module documentation.
    pub fn parse(text: &str) -> Result<Self, Refused> {
        let text = text.trim();
        if text.is_empty() {
            return Err(Refused("type an address to open".into()));
        }
        // `scheme:...` (but not `host:port`): parsed as written, so any scheme but http(s) is
        // refused by the parser.
        let has_scheme = text.contains("://")
            || text.split_once(':').is_some_and(|(before, after)| {
                !before.is_empty()
                    && !before.contains(['.', '/', '?', '#', '['])
                    && !after.starts_with(|c: char| c.is_ascii_digit())
            });
        let full = if has_scheme {
            text.to_owned()
        } else {
            let authority = text.split(['/', '?', '#']).next().unwrap_or("");
            let host = match authority.rsplit_once(':') {
                Some((h, _)) if !authority.ends_with(']') => h,
                _ => authority,
            };
            let scheme = if rweb_runtime::nav::is_loopback_host(&host.to_ascii_lowercase()) {
                "http"
            } else {
                "https"
            };
            format!("{scheme}://{text}")
        };
        let url = parse_url(&full).map_err(|e| Refused(e.to_string()))?;
        if url.scheme == "http" && !url.is_loopback() {
            return Err(Refused(format!(
                "`{}` is plain HTTP to another computer; only https, or http to this machine \
                 for development, may be opened",
                shorten(&full)
            )));
        }
        Ok(Self {
            origin: url.origin(),
            path: url.path,
        })
    }

    /// The address a resolved navigation target leads to from a page on `origin`.
    pub fn of_target(origin: &str, target: &NavTarget) -> Self {
        match target {
            NavTarget::Path(path) => Self {
                origin: origin.to_owned(),
                path: path.clone(),
            },
            NavTarget::External { origin, path } => Self {
                origin: origin.clone(),
                path: path.clone(),
            },
        }
    }

    /// The whole URL.
    pub fn url(&self) -> String {
        format!("{}{}", self.origin, self.path)
    }

    /// The URL on one line of its own, for the user to read before it opens: which site it is of in full,
    /// and of the path as much as `most` characters, with an ellipsis for the rest. What shows nothing or
    /// turns the direction of the text is left out of the path; there is none in a host.
    pub fn cut_to(&self, most: usize) -> String {
        let path = crate::ai::seen(&self.path);
        let more = path.chars().nth(most).map(|_| "…");
        let path: String = path.chars().take(most).collect();
        format!("{}{path}{}", self.origin, more.unwrap_or_default())
    }

    /// The scheme's security state.
    pub fn security(&self) -> Security {
        if self.origin.starts_with("https://") {
            Security::Https
        } else {
            Security::LoopbackHttp
        }
    }

    /// The host, with its port when it is not the scheme's default: what the URL bar shows in
    /// bold.
    pub fn host(&self) -> &str {
        self.origin
            .split_once("://")
            .map_or(self.origin.as_str(), |(_, h)| h)
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.origin, self.path)
    }
}

fn shorten(s: &str) -> String {
    s.chars().take(80).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(text: &str) -> Address {
        Address::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    #[test]
    fn https_and_loopback_http_open() {
        let a = ok("https://Shop.test/orders/1?x=2#top");
        assert_eq!(a.origin, "https://shop.test");
        assert_eq!(a.path, "/orders/1?x=2");
        assert_eq!(a.security(), Security::Https);
        assert_eq!(a.host(), "shop.test");

        let a = ok("http://127.0.0.1:3000/orders");
        assert_eq!(a.origin, "http://127.0.0.1:3000");
        assert_eq!(a.security(), Security::LoopbackHttp);
        assert_eq!(a.host(), "127.0.0.1:3000");
        assert_eq!(a.url(), "http://127.0.0.1:3000/orders");

        assert_eq!(ok("https://shop.test:443").origin, "https://shop.test");
        assert_eq!(ok("https://shop.test").path, "/");
        assert_eq!(ok("http://[::1]:8080/x").origin, "http://[::1]:8080");
    }

    #[test]
    fn an_address_that_is_cut_says_all_of_its_site() {
        let a = ok("shop.test/orders/1?x=2");
        assert_eq!(a.cut_to(13), "https://shop.test/orders/1?x=2");
        assert_eq!(a.cut_to(12), "https://shop.test/orders/1?x=…");
        assert_eq!(a.cut_to(0), "https://shop.test…");
        let host = format!("bank.test.{}.elsewhere.test:8443", "a".repeat(300));
        let long = ok(&format!("https://{host}/ä/{}", "b".repeat(5000)));
        assert_eq!(long.cut_to(4), format!("https://{host}/ä/b…"));
        let turned = ok("https://shop.test/a\u{202e}b\u{200b}c");
        assert_eq!(turned.cut_to(20), "https://shop.test/abc");
    }

    #[test]
    fn text_without_a_scheme_gets_one() {
        assert_eq!(
            ok("localhost:3000/orders").url(),
            "http://localhost:3000/orders"
        );
        assert_eq!(ok("127.0.0.1:3000").url(), "http://127.0.0.1:3000/");
        assert_eq!(
            ok("  shop.test/handbook ").url(),
            "https://shop.test/handbook"
        );
        assert_eq!(ok("shop.test:8443").url(), "https://shop.test:8443/");
    }

    #[test]
    fn everything_else_is_refused_with_a_reason() {
        for bad in [
            "",
            "   ",
            "http://example.com/",
            "HTTP://example.com",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,x",
            "ftp://shop.test/",
            "about:blank",
            "https://user:pw@shop.test/",
            "https://shop.test:99999/",
            "https://a b/",
            "https://exa_mple.com/",
            "shop test",
            "\u{0}",
        ] {
            let err = Address::parse(bad).expect_err(bad);
            assert!(!err.0.is_empty(), "{bad}");
        }
        let long = format!("https://shop.test/{}", "a".repeat(10_000));
        assert!(Address::parse(&long).is_err());
        assert!(
            Address::parse("http://example.com")
                .unwrap_err()
                .0
                .contains("plain HTTP")
        );
    }

    #[test]
    fn targets_become_addresses() {
        assert_eq!(
            Address::of_target("https://a.test", &NavTarget::Path("/x".into())).url(),
            "https://a.test/x"
        );
        assert_eq!(
            Address::of_target(
                "https://a.test",
                &NavTarget::External {
                    origin: "https://b.test".into(),
                    path: "/y".into()
                }
            )
            .url(),
            "https://b.test/y"
        );
    }
}
