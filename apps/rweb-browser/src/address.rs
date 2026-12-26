//! What the user typed into the URL bar, as a place the browser may open, and how secure it is.
//!
//! The browser opens `https://` URLs, and plain `http://` only to this computer (`localhost`,
//! `127.0.0.0/8`, `[::1]`) for development: the same rule as the runtime's navigation
//! resolver and its native fetcher, through the same parser
//! ([`rweb_protocol::url::parse_url`]). Text without a scheme gets one: `http://` for a
//! loopback host, `https://` for any other. Every other scheme, plain HTTP to another host and
//! malformed text are refused, each with words of its own for the user ([`Refused`]).

use std::fmt;

use rweb_runtime::nav::{NavTarget, parse_url};

/// The longest name of a scheme that is told to the user, in bytes.
const MAX_SCHEME_BYTES: usize = 20;

/// How much of the path of an address stands in a sentence of the browser's, in characters.
pub(crate) const PATH_CHARS: usize = 240;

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
    /// Plain HTTP to this computer, for development: nothing leaves it.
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
pub enum Refused {
    /// There is no text.
    Empty,
    /// It is plain HTTP to another computer: the same address over HTTPS.
    PlainHttp(Address),
    /// It has another scheme than those of the web: its name.
    Scheme(String),
    /// It is no URL.
    Malformed,
}

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("Type an address to open."),
            Self::PlainHttp(https) => write!(
                f,
                "rweb opens http only from this computer. Try {} instead.",
                https.cut_to(PATH_CHARS)
            ),
            Self::Scheme(scheme) => {
                write!(f, "rweb opens web addresses only, not {scheme}: addresses.")
            }
            Self::Malformed => f.write_str("That is not an address rweb can open."),
        }
    }
}

impl std::error::Error for Refused {}

impl Address {
    /// The address of `text` as typed into the URL bar. See the module documentation.
    pub fn parse(text: &str) -> Result<Self, Refused> {
        let text = text.trim();
        if text.is_empty() {
            return Err(Refused::Empty);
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
        let Ok(url) = parse_url(&full) else {
            return Err(other_scheme(&full).map_or(Refused::Malformed, Refused::Scheme));
        };
        let origin = url.origin();
        let path = url.path.clone();
        if url.scheme == "http" && !url.is_loopback() {
            let origin = origin.replacen("http:", "https:", 1);
            return Err(Refused::PlainHttp(Self { origin, path }));
        }
        Ok(Self { origin, path })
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

    /// The host alone, without a port: the name a site is looked up by.
    pub fn name(&self) -> &str {
        let host = self.host();
        match host.rsplit_once(':') {
            // The colons of an IPv6 address are in brackets.
            Some((name, _)) if !host.ends_with(']') => name,
            _ => host,
        }
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.origin, self.path)
    }
}

/// The host and the path of the page at `url`: what a service is told that it is called, and what the user
/// reads of it in a line of the browser's. What the address asks for is not in it, for that can hold what
/// signs the user in.
pub(crate) fn host_and_path(url: &str) -> &str {
    let from_host = url.split_once("://").map_or(url, |(_, rest)| rest);
    from_host.split(['?', '#']).next().unwrap_or("")
}

/// The scheme of `url`, when it has one that is not of the web.
fn other_scheme(url: &str) -> Option<String> {
    let scheme = url.split_once(':')?.0.to_ascii_lowercase();
    let of_scheme = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.');
    let is_one = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.len() <= MAX_SCHEME_BYTES
        && scheme.chars().all(of_scheme);
    (is_one && scheme != "http" && scheme != "https").then_some(scheme)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(text: &str) -> Address {
        Address::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"))
    }

    #[test]
    fn a_page_is_called_by_its_host_and_its_path() {
        for (url, is) in [
            ("https://shop.test/orders/1?x=2#top", "shop.test/orders/1"),
            ("http://127.0.0.1:3000/orders#top?", "127.0.0.1:3000/orders"),
            ("https://shop.test/?to=https://bank.test/", "shop.test/"),
            ("", ""),
        ] {
            assert_eq!(host_and_path(url), is);
        }
    }

    #[test]
    fn https_and_loopback_http_open() {
        let a = ok("https://Shop.test/orders/1?x=2#top");
        assert_eq!(a.origin, "https://shop.test");
        assert_eq!(a.path, "/orders/1?x=2");
        assert_eq!(a.security(), Security::Https);
        assert_eq!((a.host(), a.name()), ("shop.test", "shop.test"));

        let a = ok("http://127.0.0.1:3000/orders");
        assert_eq!(a.origin, "http://127.0.0.1:3000");
        assert_eq!(a.security(), Security::LoopbackHttp);
        assert_eq!((a.host(), a.name()), ("127.0.0.1:3000", "127.0.0.1"));
        assert_eq!(a.url(), "http://127.0.0.1:3000/orders");

        assert_eq!(ok("https://shop.test:443").origin, "https://shop.test");
        assert_eq!(ok("https://shop.test").path, "/");
        assert_eq!(ok("http://[::1]:8080/x").origin, "http://[::1]:8080");
        for with_or_without_a_port in ["http://[::1]:8080/x", "http://[::1]"] {
            assert_eq!(ok(with_or_without_a_port).name(), "[::1]");
        }
    }

    #[test]
    fn an_address_that_is_cut_says_all_of_its_site() {
        let a = ok("shop.test/orders/1?x=2");
        assert_eq!(a.cut_to(13), "https://shop.test/orders/1?x=2");
        assert_eq!(a.cut_to(12), "https://shop.test/orders/1?x=…");
        assert_eq!(a.cut_to(0), "https://shop.test…");
        let labels = ["a".repeat(60), "a".repeat(60), "a".repeat(60)].join(".");
        let host = format!("bank.test.{labels}.elsewhere.test:8443");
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
            Address::parse(bad).expect_err(bad);
        }
        let long = format!("https://shop.test/{}", "a".repeat(10_000));
        assert_eq!(Address::parse(&long), Err(Refused::Malformed));
    }

    #[test]
    fn what_is_refused_says_what_to_do_or_what_it_is() {
        let says = |text: &str| Address::parse(text).expect_err(text).to_string();
        for (text, https) in [
            ("http://example.com/news", "https://example.com/news"),
            // The port of plain HTTP is none for HTTPS.
            ("HTTP://Example.com:80", "https://example.com/"),
            (
                "http://example.com:8080/a?b",
                "https://example.com:8080/a?b",
            ),
        ] {
            let only = "rweb opens http only from this computer. Try";
            assert_eq!(says(text), format!("{only} {https} instead."));
            let refused = Address::parse(text).expect_err(text);
            assert_eq!(refused, Refused::PlainHttp(ok(https)));
        }
        let long = says(&format!("http://example.com/{}", "a".repeat(5000)));
        assert!(long.ends_with("a… instead.") && long.len() < 400, "{long}");
        for (text, scheme) in [
            ("file:///etc/passwd", "file"),
            ("javascript:alert(1)", "javascript"),
            ("About:blank", "about"),
            ("web+x.y-1://z", "web+x.y-1"),
        ] {
            let only = format!("rweb opens web addresses only, not {scheme}: addresses.");
            assert_eq!(says(text), only);
        }
        for text in [
            "http:shop",
            "https://user:pw@shop.test/",
            "https://a b/",
            "shop test",
            "\u{202e}elif://shop.test",
            "a-scheme-that-nobody-ever-heard-of://shop.test",
        ] {
            let not_one = "That is not an address rweb can open.";
            assert_eq!(says(text), not_one, "{text}");
        }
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
