//! Which addresses may ever be shown as HTML, and what happens to the others.
//!
//! A [`WebFallbackPolicy`] is built once from plain data ([`WebFallbackMode`] and a list of
//! origins known to serve rweb frames) and validated then: a bad host pattern, an empty or
//! malformed primary origin, or a host that is both Rust-only and allowed as HTML is a
//! [`PolicyError`], never a policy that means something else. After that it is plain data
//! with one decision function, [`WebFallbackPolicy::decide`]: no I/O and no clock.
//!
//! # The rules
//!
//! In every mode:
//!
//! - only `https` is shown, and plain `http` to a loopback host (`localhost`, `127.0.0.0/8`,
//!   `[::1]`), as the runtime's fetcher has it; plain `http` to any other host is
//!   [`BlockReason::InsecureScheme`]; any other scheme is never shown in a web surface
//!   ([`BlockReason::UnsupportedScheme`]); text that is not a URL is
//!   [`BlockReason::MalformedUrl`].
//!
//! [`WebFallbackMode::UnrestrictedPublic`] shows any such page.
//!
//! In the two restricted modes ([`WebFallbackMode::BrandedAppShell`] and
//! [`WebFallbackMode::EnterpriseZeroTrust`]):
//!
//! - an address that is Rust-only (on the primary origin, on a host matching a strict
//!   pattern, or on an origin the policy lists as native) answering with HTML is
//!   [`BlockReason::UnexpectedHtmlDowngrade`], always, whoever started the navigation; it is
//!   never opened anywhere else either. A web surface about to go to such an address, or a
//!   link to one, is handed to the Rust engine instead;
//! - other HTML is shown only on a host matching the allow-list; anything else is
//!   [`BlockReason::HostNotAllowed`], or opened in the system browser when the mode's
//!   [`UnlistedHtml`] says so.
//!
//! # Host patterns
//!
//! A [`HostPattern`] is an exact host (`checkout.example`, `10.0.0.5`, `[::1]`) or
//! `*.suffix`, which matches every host under `suffix` but never `suffix` itself (list it as
//! well to allow it). Matching is ASCII and case-insensitive, ignores the port and one
//! trailing dot of the host. International names are not converted: a pattern with a non-ASCII
//! character is refused, and `xn--` names are matched as written. A wildcard needs at least two
//! labels after `*.` (`*.example` is refused as too broad) and cannot cover an IP address.

use core::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

use rweb_protocol::cookie::{SiteContext, domain_match};
use rweb_protocol::url::{ParsedUrl, parse_url};

use crate::origins::Origin;

/// The most entries any one list of a policy may have.
pub const MAX_POLICY_ENTRIES: usize = 1024;

/// What a restricted mode does with HTML from a host that is not on its allow-list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnlistedHtml {
    /// Block it: the tab shows why ([`BlockReason::HostNotAllowed`]).
    Block,
    /// Open it in the system browser, outside rweb, and leave the tab where it was.
    OpenExternally,
}

/// The three modes, as plain data (what a command line or a configuration file gives).
/// [`WebFallbackPolicy::new`] validates them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebFallbackMode {
    /// Any `https` page (and plain `http` to loopback) may be shown as HTML.
    UnrestrictedPublic,
    /// One application: its own origin is served only as rweb frames, and HTML is shown only
    /// for the hosts listed (a sign-in or payment provider, for example).
    BrandedAppShell {
        /// The application's origin (`https://app.example`): Rust-only.
        primary_rust_origin: String,
        /// Host patterns whose HTML may be shown.
        allowed_html_hosts: Vec<String>,
        /// What happens to HTML from any other host.
        unlisted: UnlistedHtml,
    },
    /// A managed set of hosts: those matching a strict pattern are served only as rweb
    /// frames, HTML is shown only for the hosts listed (an identity provider, for example).
    EnterpriseZeroTrust {
        /// Host patterns that are Rust-only.
        strict_rust_only_hosts: Vec<String>,
        /// Host patterns whose HTML may be shown.
        allowed_html_hosts: Vec<String>,
        /// What happens to HTML from any other host.
        unlisted: UnlistedHtml,
    },
}

/// Why a policy could not be built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PolicyError {
    /// A host pattern is empty.
    EmptyPattern,
    /// A host pattern has a non-ASCII character (international names are not converted;
    /// write the `xn--` form).
    NonAsciiPattern(String),
    /// A host pattern is not a host name, an IP address or `*.` and a name.
    BadPattern {
        /// The pattern as given.
        pattern: String,
        /// What is wrong with it.
        why: &'static str,
    },
    /// A wildcard covers a single label (`*.example`): too broad to mean one organization.
    WildcardTooBroad(String),
    /// The primary origin of the app-shell mode is empty.
    EmptyPrimaryOrigin,
    /// An origin (the primary one, or one listed as native) is not an `https` origin or an
    /// `http` origin on loopback, or has a path.
    BadOrigin {
        /// The origin as given.
        origin: String,
        /// What is wrong with it.
        why: String,
    },
    /// A host is both Rust-only and allowed as HTML.
    Conflict {
        /// The Rust-only entry.
        rust_only: String,
        /// The HTML allow-list entry that covers some of the same hosts.
        html: String,
    },
    /// A list is longer than [`MAX_POLICY_ENTRIES`].
    TooManyEntries,
}

impl fmt::Display for PolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyPattern => f.write_str("a host pattern is empty"),
            Self::NonAsciiPattern(p) => write!(
                f,
                "the host pattern `{p}` is not ASCII; write an international name in its xn-- form"
            ),
            Self::BadPattern { pattern, why } => {
                write!(f, "the host pattern `{pattern}` {why}")
            }
            Self::WildcardTooBroad(p) => write!(
                f,
                "the host pattern `{p}` covers a whole top-level name; name a domain under it"
            ),
            Self::EmptyPrimaryOrigin => f.write_str("the primary Rust origin is empty"),
            Self::BadOrigin { origin, why } => write!(f, "the origin `{origin}` {why}"),
            Self::Conflict { rust_only, html } => write!(
                f,
                "`{rust_only}` is Rust-only, but the HTML allow-list entry `{html}` covers it too"
            ),
            Self::TooManyEntries => {
                write!(f, "a list has more than {MAX_POLICY_ENTRIES} entries")
            }
        }
    }
}

impl std::error::Error for PolicyError {}

/// An exact host or every host under a domain. See the module documentation.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum HostPattern {
    /// Exactly this host: a lowercase name without a trailing dot, a dotted-quad IPv4
    /// address, or an IPv6 address in brackets in canonical form.
    Exact(String),
    /// Every host under this domain (lowercase, no trailing dot), but not the domain itself.
    Subdomains(String),
}

impl HostPattern {
    /// Reads `host`, `*.domain`, an IPv4 address or an IPv6 address in brackets.
    pub fn parse(pattern: &str) -> Result<Self, PolicyError> {
        let bad = |why| PolicyError::BadPattern {
            pattern: pattern.to_owned(),
            why,
        };
        if pattern.is_empty() {
            return Err(PolicyError::EmptyPattern);
        }
        if !pattern.is_ascii() {
            return Err(PolicyError::NonAsciiPattern(pattern.to_owned()));
        }
        let lower = pattern.to_ascii_lowercase();
        if let Some(inside) = lower.strip_prefix('[') {
            let ip: Ipv6Addr = inside
                .strip_suffix(']')
                .and_then(|i| i.parse().ok())
                .ok_or_else(|| bad("is not an IPv6 address in brackets"))?;
            return Ok(Self::Exact(format!("[{ip}]")));
        }
        if lower.contains(':') {
            return Err(bad("has a port or a scheme; write the host alone"));
        }
        let (wildcard, name) = match lower.strip_prefix("*.") {
            Some(rest) => (true, rest),
            None => (false, lower.as_str()),
        };
        if name.contains('*') {
            return Err(bad("has a `*` other than a leading `*.`"));
        }
        if !wildcard && let Ok(ip) = name.parse::<Ipv4Addr>() {
            return Ok(Self::Exact(ip.to_string()));
        }
        let name = name.strip_suffix('.').unwrap_or(name);
        if name.is_empty()
            || name.len() > 253
            || !name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.'))
            || name.split('.').any(|l| l.is_empty() || l.len() > 63)
        {
            return Err(bad(
                "is not a host name (letters, digits, `-` and non-empty labels)",
            ));
        }
        if name
            .rsplit('.')
            .next()
            .is_some_and(|tld| tld.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(bad("ends in a number but is not an IPv4 address"));
        }
        if wildcard {
            if !name.contains('.') {
                return Err(PolicyError::WildcardTooBroad(pattern.to_owned()));
            }
            Ok(Self::Subdomains(name.to_owned()))
        } else {
            Ok(Self::Exact(name.to_owned()))
        }
    }

    /// Whether `host` (as [`ParsedUrl::host`] gives it: lowercase, IPv6 in brackets) matches.
    /// One trailing dot of `host` is ignored.
    pub fn matches(&self, host: &str) -> bool {
        let host = host.strip_suffix('.').unwrap_or(host);
        match self {
            Self::Exact(h) => host == h,
            Self::Subdomains(domain) => host != domain && domain_match(host, domain),
        }
    }

    /// Whether some host matches both.
    fn overlaps(&self, other: &HostPattern) -> bool {
        match (self, other) {
            (Self::Exact(a), Self::Exact(b)) => a == b,
            (Self::Exact(h), wild @ Self::Subdomains(_))
            | (wild @ Self::Subdomains(_), Self::Exact(h)) => wild.matches(h),
            (Self::Subdomains(a), Self::Subdomains(b)) => domain_match(a, b) || domain_match(b, a),
        }
    }
}

impl fmt::Display for HostPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exact(h) => f.write_str(h),
            Self::Subdomains(d) => write!(f, "*.{d}"),
        }
    }
}

/// What asked for a decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RequestKind {
    /// The Rust engine asked for the address and the server answered with HTML instead of
    /// rweb frames.
    HtmlAnswer,
    /// A web surface is about to take its top frame to the address (a link, a form, a script
    /// or a redirect in an HTML page).
    SurfaceNavigation,
    /// A page in the Rust engine links (or navigates by code) to another origin; nothing has
    /// been requested yet.
    LinkOut,
}

/// Who started a navigation: it decides the cookie context of a request handed to the Rust
/// engine ([`Decision::RustEngine`]), and nothing else.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Initiator<'a> {
    /// The user, from the URL bar, a bookmark or the history: same-site, as RFC 6265bis treats
    /// a navigation the user asked for directly.
    User,
    /// A page at this URL (a link, a form, a script or a redirect in it).
    Page(&'a str),
    /// Not known: treated as another site.
    Unknown,
}

impl Initiator<'_> {
    /// The cookie context of a top-level `GET` navigation to `to` started this way: same-site
    /// for the user or a page on the same site ([`ParsedUrl::same_site`]), else a cross-site
    /// navigation (which carries `Lax` and `None` cookies, never `Strict` ones).
    pub fn site_context(&self, to: &ParsedUrl) -> SiteContext {
        let same = match self {
            Self::User => true,
            Self::Page(from) => parse_url(from).is_ok_and(|from| from.same_site(to)),
            Self::Unknown => false,
        };
        if same {
            SiteContext::SameSite
        } else {
            SiteContext::CrossSiteNavigation
        }
    }
}

/// A question for [`WebFallbackPolicy::decide`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FallbackRequest<'a> {
    /// The address, as the engine or the web view has it.
    pub url: &'a str,
    /// What asked.
    pub kind: RequestKind,
    /// Who started it.
    pub initiator: Initiator<'a>,
}

/// Why an address may not be shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BlockReason {
    /// The text is not a URL rweb reads.
    MalformedUrl,
    /// A scheme other than `http` and `https` (`javascript:`, `file:`, `data:`, `about:` ...).
    UnsupportedScheme,
    /// Plain `http` to a host that is not loopback.
    InsecureScheme,
    /// A Rust-only address answered (or would be shown) as HTML.
    UnexpectedHtmlDowngrade,
    /// The host is not on the HTML allow-list.
    HostNotAllowed,
}

impl BlockReason {
    /// One sentence for the page the tab shows.
    pub fn explain(self) -> &'static str {
        match self {
            Self::MalformedUrl => "The address is not a URL this browser opens.",
            Self::UnsupportedScheme => {
                "Only https addresses (and http to this computer) are opened; this one uses \
                 another scheme."
            }
            Self::InsecureScheme => {
                "The address is plain http to another computer; only https, or http to this \
                 computer, is opened."
            }
            Self::UnexpectedHtmlDowngrade => {
                "This site is served only as rweb pages, but it answered with an HTML page. \
                 The HTML page is not shown."
            }
            Self::HostNotAllowed => "The policy does not allow HTML pages from this site.",
        }
    }
}

impl fmt::Display for BlockReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.explain())
    }
}

/// What to do with an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Decision {
    /// Show it in a web surface.
    ShowInWebSurface,
    /// Open it in the system browser; the tab stays where it was.
    OpenExternally,
    /// Give it to the Rust engine, which asks for rweb frames (an HTML answer then comes back
    /// as [`RequestKind::HtmlAnswer`]), with cookies chosen for this context.
    RustEngine {
        /// The cookie context of the request.
        site: SiteContext,
    },
    /// Do not show it; the tab says why.
    Blocked(BlockReason),
}

/// The validated rules of a mode.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Rules {
    Unrestricted,
    Restricted {
        /// Host patterns that are Rust-only (the strict hosts of the zero-trust mode).
        rust_only_hosts: Vec<HostPattern>,
        html_hosts: Vec<HostPattern>,
        unlisted: UnlistedHtml,
    },
}

/// A validated fallback policy. See the module documentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebFallbackPolicy {
    rules: Rules,
    /// Origins listed as serving rweb frames (with the primary origin, when there is one):
    /// known Rust origins from the start, and Rust-only in the restricted modes.
    native: Vec<Origin>,
}

impl Default for WebFallbackPolicy {
    /// [`WebFallbackPolicy::unrestricted`].
    fn default() -> Self {
        Self::unrestricted()
    }
}

fn patterns(list: &[String]) -> Result<Vec<HostPattern>, PolicyError> {
    if list.len() > MAX_POLICY_ENTRIES {
        return Err(PolicyError::TooManyEntries);
    }
    list.iter().map(|p| HostPattern::parse(p)).collect()
}

fn origin(text: &str) -> Result<Origin, PolicyError> {
    Origin::parse(text).map_err(|why| PolicyError::BadOrigin {
        origin: text.to_owned(),
        why,
    })
}

impl WebFallbackPolicy {
    /// [`WebFallbackMode::UnrestrictedPublic`] with no native origins.
    pub fn unrestricted() -> Self {
        Self {
            rules: Rules::Unrestricted,
            native: Vec::new(),
        }
    }

    /// Validates `mode` and `native_origins` (origins known to serve rweb frames: never
    /// forgotten as known Rust origins, and Rust-only in the restricted modes).
    pub fn new<S: AsRef<str>>(
        mode: WebFallbackMode,
        native_origins: impl IntoIterator<Item = S>,
    ) -> Result<Self, PolicyError> {
        let mut native = Vec::new();
        for o in native_origins {
            if native.len() == MAX_POLICY_ENTRIES {
                return Err(PolicyError::TooManyEntries);
            }
            let o = origin(o.as_ref())?;
            if !native.contains(&o) {
                native.push(o);
            }
        }
        let rules = match mode {
            WebFallbackMode::UnrestrictedPublic => Rules::Unrestricted,
            WebFallbackMode::BrandedAppShell {
                primary_rust_origin,
                allowed_html_hosts,
                unlisted,
            } => {
                if primary_rust_origin.trim().is_empty() {
                    return Err(PolicyError::EmptyPrimaryOrigin);
                }
                let primary = origin(&primary_rust_origin)?;
                if let Some(i) = native.iter().position(|o| *o == primary) {
                    native.remove(i);
                }
                native.insert(0, primary);
                Rules::Restricted {
                    rust_only_hosts: Vec::new(),
                    html_hosts: patterns(&allowed_html_hosts)?,
                    unlisted,
                }
            }
            WebFallbackMode::EnterpriseZeroTrust {
                strict_rust_only_hosts,
                allowed_html_hosts,
                unlisted,
            } => Rules::Restricted {
                rust_only_hosts: patterns(&strict_rust_only_hosts)?,
                html_hosts: patterns(&allowed_html_hosts)?,
                unlisted,
            },
        };
        if let Rules::Restricted {
            rust_only_hosts,
            html_hosts,
            ..
        } = &rules
        {
            // The primary origin is in `native`; every Rust-only host, as a pattern.
            let rust_only = native
                .iter()
                .map(|o| (o.to_string(), HostPattern::Exact(o.host().to_owned())))
                .chain(rust_only_hosts.iter().map(|p| (p.to_string(), p.clone())));
            for (shown, rust) in rust_only {
                if let Some(html) = html_hosts.iter().find(|h| h.overlaps(&rust)) {
                    return Err(PolicyError::Conflict {
                        rust_only: shown,
                        html: html.to_string(),
                    });
                }
            }
        }
        Ok(Self { rules, native })
    }

    /// Whether a restricted mode is in force (downgrade protection and an allow-list).
    pub fn is_restricted(&self) -> bool {
        matches!(self.rules, Rules::Restricted { .. })
    }

    /// The origins the policy lists as serving rweb frames, the primary origin first when
    /// there is one: what [`KnownRustOrigins`](crate::KnownRustOrigins) starts with and never
    /// forgets.
    pub fn native_origins(&self) -> &[Origin] {
        &self.native
    }

    /// Whether `url` may only ever be served as rweb frames: in a restricted mode, its origin
    /// is listed (the primary origin, a native origin) or its host matches a strict pattern.
    /// Never in the unrestricted mode.
    pub fn is_rust_only(&self, url: &ParsedUrl) -> bool {
        match &self.rules {
            Rules::Unrestricted => false,
            Rules::Restricted {
                rust_only_hosts, ..
            } => {
                self.native.contains(&Origin::of(url))
                    || rust_only_hosts.iter().any(|p| p.matches(&url.host))
            }
        }
    }

    /// The decision for `request`. See the module documentation for the rules.
    pub fn decide(&self, request: &FallbackRequest<'_>) -> Decision {
        let url = match parse_url(request.url) {
            Ok(url) => url,
            Err(_) if has_other_scheme(request.url) => {
                return Decision::Blocked(BlockReason::UnsupportedScheme);
            }
            Err(_) => return Decision::Blocked(BlockReason::MalformedUrl),
        };
        if url.scheme == "http" && !url.is_loopback() {
            return Decision::Blocked(BlockReason::InsecureScheme);
        }
        let rust_engine = Decision::RustEngine {
            site: request.initiator.site_context(&url),
        };
        let Rules::Restricted {
            html_hosts,
            unlisted,
            ..
        } = &self.rules
        else {
            return match request.kind {
                RequestKind::HtmlAnswer | RequestKind::SurfaceNavigation => {
                    Decision::ShowInWebSurface
                }
                RequestKind::LinkOut => rust_engine,
            };
        };
        if self.is_rust_only(&url) {
            return match request.kind {
                RequestKind::HtmlAnswer => Decision::Blocked(BlockReason::UnexpectedHtmlDowngrade),
                RequestKind::SurfaceNavigation | RequestKind::LinkOut => rust_engine,
            };
        }
        let listed = html_hosts.iter().any(|p| p.matches(&url.host));
        match (request.kind, listed, unlisted) {
            (RequestKind::HtmlAnswer | RequestKind::SurfaceNavigation, true, _) => {
                Decision::ShowInWebSurface
            }
            // A listed host may still serve frames: the Rust engine asks first.
            (RequestKind::LinkOut, true, _) => rust_engine,
            (_, false, UnlistedHtml::OpenExternally) => Decision::OpenExternally,
            // An unlisted host may still serve frames; its HTML answer is blocked then.
            (RequestKind::LinkOut, false, UnlistedHtml::Block) => rust_engine,
            (_, false, UnlistedHtml::Block) => Decision::Blocked(BlockReason::HostNotAllowed),
        }
    }
}

/// Whether `text` starts with a URL scheme (RFC 3986: a letter, then letters, digits, `+`,
/// `-` or `.`, then `:`) other than `http` and `https`.
fn has_other_scheme(text: &str) -> bool {
    let Some((scheme, _)) = text.split_once(':') else {
        return false;
    };
    scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        && !scheme.eq_ignore_ascii_case("http")
        && !scheme.eq_ignore_ascii_case("https")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    fn app_shell(unlisted: UnlistedHtml) -> WebFallbackPolicy {
        WebFallbackPolicy::new(
            WebFallbackMode::BrandedAppShell {
                primary_rust_origin: "https://app.example".into(),
                allowed_html_hosts: strings(&["checkout.pay.example", "accounts.idp.example"]),
                unlisted,
            },
            [] as [&str; 0],
        )
        .unwrap()
    }

    fn zero_trust(unlisted: UnlistedHtml) -> WebFallbackPolicy {
        WebFallbackPolicy::new(
            WebFallbackMode::EnterpriseZeroTrust {
                strict_rust_only_hosts: strings(&["*.corp.internal", "corp.internal"]),
                allowed_html_hosts: strings(&["*.idp.example", "login.sso.example"]),
                unlisted,
            },
            ["https://reports.example"],
        )
        .unwrap()
    }

    fn decide(policy: &WebFallbackPolicy, kind: RequestKind, url: &str) -> Decision {
        policy.decide(&FallbackRequest {
            url,
            kind,
            initiator: Initiator::User,
        })
    }

    fn html(policy: &WebFallbackPolicy, url: &str) -> Decision {
        decide(policy, RequestKind::HtmlAnswer, url)
    }

    const SHOW: Decision = Decision::ShowInWebSurface;
    const BLOCKED_HOST: Decision = Decision::Blocked(BlockReason::HostNotAllowed);
    const DOWNGRADE: Decision = Decision::Blocked(BlockReason::UnexpectedHtmlDowngrade);

    #[test]
    fn unrestricted_shows_any_https_html_and_loopback_http() {
        let p = WebFallbackPolicy::unrestricted();
        for url in [
            "https://anything.example/a?b#c",
            "https://10.1.2.3:8443/",
            "http://localhost:3000/login",
            "http://127.0.0.1/",
            "http://[::1]:8080/",
        ] {
            assert_eq!(html(&p, url), SHOW, "{url}");
            assert_eq!(
                decide(&p, RequestKind::SurfaceNavigation, url),
                SHOW,
                "{url}"
            );
        }
        assert_eq!(
            html(&p, "http://anything.example/"),
            Decision::Blocked(BlockReason::InsecureScheme)
        );
        for url in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,x",
            "about:blank",
            "ftp://files.example/",
        ] {
            assert_eq!(
                html(&p, url),
                Decision::Blocked(BlockReason::UnsupportedScheme),
                "{url}"
            );
        }
        for url in ["", "not a url", "//host/x", "https://"] {
            assert_eq!(
                html(&p, url),
                Decision::Blocked(BlockReason::MalformedUrl),
                "{url}"
            );
        }
        assert!(!p.is_restricted());
        assert_eq!(p, WebFallbackPolicy::default());
    }

    #[test]
    fn app_shell_shows_listed_hosts_and_refuses_the_rest() {
        let p = app_shell(UnlistedHtml::Block);
        assert_eq!(html(&p, "https://checkout.pay.example/session/1"), SHOW);
        assert_eq!(html(&p, "https://accounts.idp.example/signin"), SHOW);
        assert_eq!(html(&p, "https://docs.example/guide"), BLOCKED_HOST);
        assert_eq!(
            decide(&p, RequestKind::SurfaceNavigation, "https://docs.example/"),
            BLOCKED_HOST
        );
        // Configured to open the rest outside.
        let p = app_shell(UnlistedHtml::OpenExternally);
        assert_eq!(
            html(&p, "https://docs.example/guide"),
            Decision::OpenExternally
        );
        assert_eq!(
            decide(&p, RequestKind::LinkOut, "https://docs.example/"),
            Decision::OpenExternally
        );
        assert_eq!(html(&p, "https://checkout.pay.example/"), SHOW);
    }

    #[test]
    fn app_shell_rejects_html_from_its_primary_origin_whoever_started_it() {
        for unlisted in [UnlistedHtml::Block, UnlistedHtml::OpenExternally] {
            let p = app_shell(unlisted);
            for initiator in [
                Initiator::User,
                Initiator::Page("https://app.example/"),
                Initiator::Page("https://accounts.idp.example/"),
                Initiator::Unknown,
            ] {
                for url in [
                    "https://app.example/",
                    "https://APP.example/legacy?x=1",
                    "https://app.example./trailing-dot",
                    "https://app.example:443/",
                ] {
                    let d = p.decide(&FallbackRequest {
                        url,
                        kind: RequestKind::HtmlAnswer,
                        initiator,
                    });
                    assert_eq!(d, DOWNGRADE, "{url} from {initiator:?} ({unlisted:?})");
                }
            }
            // A navigation or a link to it goes to the Rust engine instead.
            assert!(matches!(
                decide(
                    &p,
                    RequestKind::SurfaceNavigation,
                    "https://app.example/auth/cb"
                ),
                Decision::RustEngine { .. }
            ));
            assert!(matches!(
                decide(&p, RequestKind::LinkOut, "https://app.example/x"),
                Decision::RustEngine { .. }
            ));
        }
        assert!(app_shell(UnlistedHtml::Block).is_restricted());
    }

    #[test]
    fn zero_trust_blocks_unlisted_and_downgrades_on_strict_hosts() {
        let p = zero_trust(UnlistedHtml::Block);
        assert_eq!(html(&p, "https://tools.corp.internal/"), DOWNGRADE);
        assert_eq!(html(&p, "https://a.b.corp.internal/x"), DOWNGRADE);
        assert_eq!(html(&p, "https://corp.internal/"), DOWNGRADE, "listed bare");
        assert_eq!(html(&p, "https://reports.example/"), DOWNGRADE, "native");
        assert_eq!(html(&p, "https://wiki.other.example/"), BLOCKED_HOST);
        assert_eq!(html(&p, "https://evilcorp.internal/"), BLOCKED_HOST);
        assert_eq!(html(&p, "https://tenant.idp.example/login"), SHOW);
        assert_eq!(html(&p, "https://login.sso.example/"), SHOW);
        assert_eq!(
            html(&p, "https://idp.example/"),
            BLOCKED_HOST,
            "bare suffix"
        );
        let p = zero_trust(UnlistedHtml::OpenExternally);
        assert_eq!(
            html(&p, "https://wiki.other.example/"),
            Decision::OpenExternally
        );
        assert_eq!(html(&p, "https://tools.corp.internal/"), DOWNGRADE);
    }

    #[test]
    fn links_out_of_rust_pages_ask_the_rust_engine_first() {
        let p = WebFallbackPolicy::unrestricted();
        assert_eq!(
            decide(&p, RequestKind::LinkOut, "https://other.example/"),
            Decision::RustEngine {
                site: SiteContext::SameSite
            }
        );
        let p = zero_trust(UnlistedHtml::Block);
        for url in [
            "https://tools.corp.internal/",
            "https://tenant.idp.example/",
            "https://unlisted.example/",
        ] {
            assert!(
                matches!(
                    decide(&p, RequestKind::LinkOut, url),
                    Decision::RustEngine { .. }
                ),
                "{url}"
            );
        }
        assert_eq!(
            decide(&p, RequestKind::LinkOut, "http://unlisted.example/"),
            Decision::Blocked(BlockReason::InsecureScheme)
        );
    }

    #[test]
    fn the_initiator_decides_the_cookie_context() {
        let to = parse_url("https://app.example/auth/callback?code=1").unwrap();
        assert_eq!(Initiator::User.site_context(&to), SiteContext::SameSite);
        assert_eq!(
            Initiator::Page("https://app.example:8443/x").site_context(&to),
            SiteContext::SameSite
        );
        for from in [
            Initiator::Page("https://accounts.idp.example/"),
            Initiator::Page("http://app.example/"),
            Initiator::Page("not a url"),
            Initiator::Unknown,
        ] {
            assert_eq!(
                from.site_context(&to),
                SiteContext::CrossSiteNavigation,
                "{from:?}"
            );
        }
        let p = app_shell(UnlistedHtml::Block);
        assert_eq!(
            p.decide(&FallbackRequest {
                url: "https://app.example/auth/callback",
                kind: RequestKind::SurfaceNavigation,
                initiator: Initiator::Page("https://accounts.idp.example/signin"),
            }),
            Decision::RustEngine {
                site: SiteContext::CrossSiteNavigation
            }
        );
    }

    fn matches(pattern: &str, url: &str) -> bool {
        let host = parse_url(url).unwrap().host;
        HostPattern::parse(pattern).unwrap().matches(&host)
    }

    #[test]
    fn the_matcher_at_its_edges() {
        // Wildcard against the bare suffix.
        assert!(matches("*.corp.internal", "https://a.corp.internal/"));
        assert!(matches("*.corp.internal", "https://a.b.corp.internal/"));
        assert!(!matches("*.corp.internal", "https://corp.internal/"));
        assert!(matches("corp.internal", "https://corp.internal/"));
        assert!(!matches("corp.internal", "https://a.corp.internal/"));
        // A look-alike suffix.
        assert!(!matches("*.corp.internal", "https://evilcorp.internal/"));
        assert!(!matches(
            "*.corp.internal",
            "https://corp.internal.evil.example/"
        ));
        // Case, on both sides.
        assert!(matches("*.Corp.INTERNAL", "HTTPS://APP.corp.Internal/"));
        assert!(matches(
            "Checkout.Pay.Example",
            "https://checkout.pay.example/"
        ));
        // A trailing dot, on both sides.
        assert!(matches("*.corp.internal", "https://a.corp.internal./"));
        assert!(matches("corp.internal.", "https://corp.internal/"));
        assert!(matches("*.corp.internal.", "https://a.corp.internal/"));
        // The port does not matter.
        assert!(matches(
            "checkout.pay.example",
            "https://checkout.pay.example:8443/"
        ));
        // IP addresses: exactly, never under a wildcard.
        assert!(matches("10.0.0.5", "https://10.0.0.5/"));
        assert!(!matches("10.0.0.5", "https://10.0.0.6/"));
        assert!(matches("[::1]", "http://[0:0::1]:3000/"));
        assert!(matches("[0:0::1]", "http://[::1]/"));
        assert!(!matches("*.corp.internal", "https://10.0.0.5/"));
        // `xn--` names are ordinary ASCII names.
        assert!(matches(
            "*.xn--bcher-kva.example",
            "https://a.xn--bcher-kva.example/"
        ));
    }

    #[test]
    fn urls_that_are_not_what_they_look_like_are_never_shown() {
        let p = app_shell(UnlistedHtml::OpenExternally);
        for url in [
            // User information: the host is after the `@`.
            "https://checkout.pay.example@evil.example/",
            "https://user:pw@checkout.pay.example/",
            // A non-ASCII host (not converted).
            "https://checkout.p\u{e4}y.example/",
            "https://b\u{fc}cher.example/",
            "https://checkout.pay.example\\@evil.example/",
        ] {
            for kind in [
                RequestKind::HtmlAnswer,
                RequestKind::SurfaceNavigation,
                RequestKind::LinkOut,
            ] {
                assert_eq!(
                    decide(&p, kind, url),
                    Decision::Blocked(BlockReason::MalformedUrl),
                    "{url}"
                );
            }
        }
    }

    #[test]
    fn bad_patterns_are_refused_with_a_reason() {
        assert_eq!(HostPattern::parse(""), Err(PolicyError::EmptyPattern));
        assert_eq!(
            HostPattern::parse("b\u{fc}cher.example"),
            Err(PolicyError::NonAsciiPattern("b\u{fc}cher.example".into()))
        );
        assert_eq!(
            HostPattern::parse("*.example"),
            Err(PolicyError::WildcardTooBroad("*.example".into()))
        );
        assert_eq!(
            HostPattern::parse("*.example."),
            Err(PolicyError::WildcardTooBroad("*.example.".into()))
        );
        for bad in [
            "*",
            "*.",
            "**.a.example",
            "a.*.example",
            "*a.example",
            "host.example:443",
            "https://host.example",
            "host.example/path",
            "exa_mple.com",
            "a..example",
            ".example",
            "a b.example",
            "[::1",
            "[not-v6]",
            "*.0.0.5",
            "1.2.3.4.5",
            "*.10.0.0.5",
        ] {
            assert!(
                matches!(HostPattern::parse(bad), Err(PolicyError::BadPattern { .. })),
                "{bad}: {:?}",
                HostPattern::parse(bad)
            );
        }
        assert_eq!(HostPattern::parse("[0:0::1]").unwrap().to_string(), "[::1]");
        assert_eq!(
            HostPattern::parse("*.Corp.Internal.").unwrap().to_string(),
            "*.corp.internal"
        );
    }

    #[test]
    fn construction_validates_origins_and_conflicts() {
        let shell = |primary: &str, allowed: &[&str]| {
            WebFallbackPolicy::new(
                WebFallbackMode::BrandedAppShell {
                    primary_rust_origin: primary.into(),
                    allowed_html_hosts: strings(allowed),
                    unlisted: UnlistedHtml::Block,
                },
                [] as [&str; 0],
            )
        };
        assert_eq!(shell("", &[]), Err(PolicyError::EmptyPrimaryOrigin));
        assert_eq!(shell("  ", &[]), Err(PolicyError::EmptyPrimaryOrigin));
        for bad in [
            "app.example",
            "https://app.example/path",
            "https://app.example/?q",
            "https://app.example/#f",
            "http://app.example",
            "ftp://app.example",
            "https://u@app.example",
        ] {
            assert!(
                matches!(shell(bad, &[]), Err(PolicyError::BadOrigin { .. })),
                "{bad}"
            );
        }
        assert!(shell("https://app.example/", &[]).is_ok());
        assert!(shell("http://localhost:3000", &["localhost.idp.example"]).is_ok());
        assert_eq!(
            shell("https://app.example", &["app.example"]),
            Err(PolicyError::Conflict {
                rust_only: "https://app.example".into(),
                html: "app.example".into()
            })
        );
        assert!(matches!(
            shell("https://app.example", &["*.example.test", "*.example"]),
            Err(PolicyError::WildcardTooBroad(_))
        ));
        assert!(matches!(
            shell("https://app.example.test", &["*.example.test"]),
            Err(PolicyError::Conflict { .. })
        ));

        let zt = |strict: &[&str], allowed: &[&str], native: &[&str]| {
            WebFallbackPolicy::new(
                WebFallbackMode::EnterpriseZeroTrust {
                    strict_rust_only_hosts: strings(strict),
                    allowed_html_hosts: strings(allowed),
                    unlisted: UnlistedHtml::Block,
                },
                native.iter().copied(),
            )
        };
        for (strict, allowed, native) in [
            (
                &["*.corp.internal"][..],
                &["sso.corp.internal"][..],
                &[][..],
            ),
            (
                &["sso.corp.internal"][..],
                &["*.corp.internal"][..],
                &[][..],
            ),
            (
                &["*.corp.internal"][..],
                &["*.a.corp.internal"][..],
                &[][..],
            ),
            (
                &["*.a.corp.internal"][..],
                &["*.corp.internal"][..],
                &[][..],
            ),
            (&["x.corp.internal"][..], &["X.Corp.Internal."][..], &[][..]),
            (
                &[][..],
                &["*.example.test"][..],
                &["https://app.example.test"][..],
            ),
        ] {
            assert!(
                matches!(
                    zt(strict, allowed, native),
                    Err(PolicyError::Conflict { .. })
                ),
                "{strict:?} {allowed:?} {native:?}"
            );
        }
        assert!(zt(&["*.corp.internal"], &["*.idp.example"], &[]).is_ok());
        assert!(matches!(
            zt(&[], &[], &["https://reports.example/x"]),
            Err(PolicyError::BadOrigin { .. })
        ));
        let many: Vec<String> = (0..=MAX_POLICY_ENTRIES)
            .map(|i| format!("h{i}.example.test"))
            .collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert_eq!(zt(&many, &[], &[]), Err(PolicyError::TooManyEntries));
        assert_eq!(
            WebFallbackPolicy::new(
                WebFallbackMode::UnrestrictedPublic,
                many.iter().map(|h| format!("https://{h}"))
            ),
            Err(PolicyError::TooManyEntries)
        );
        // Unrestricted has no allow-list, so nothing conflicts; native origins are listed.
        let p = WebFallbackPolicy::new(
            WebFallbackMode::UnrestrictedPublic,
            ["https://app.example", "https://APP.example/"],
        )
        .unwrap();
        assert_eq!(p.native_origins().len(), 1);
        // The primary origin comes first among the native ones.
        let p = WebFallbackPolicy::new(
            WebFallbackMode::BrandedAppShell {
                primary_rust_origin: "https://app.example".into(),
                allowed_html_hosts: Vec::new(),
                unlisted: UnlistedHtml::Block,
            },
            ["https://api.example", "https://app.example"],
        )
        .unwrap();
        let listed: Vec<&str> = p.native_origins().iter().map(Origin::as_str).collect();
        assert_eq!(listed, ["https://app.example", "https://api.example"]);
    }

    #[test]
    fn errors_say_what_is_wrong() {
        for e in [
            PolicyError::EmptyPattern,
            PolicyError::NonAsciiPattern("x".into()),
            PolicyError::WildcardTooBroad("*.x".into()),
            PolicyError::EmptyPrimaryOrigin,
            PolicyError::TooManyEntries,
        ] {
            assert!(!e.to_string().is_empty());
        }
        for r in [
            BlockReason::MalformedUrl,
            BlockReason::UnsupportedScheme,
            BlockReason::InsecureScheme,
            BlockReason::UnexpectedHtmlDowngrade,
            BlockReason::HostNotAllowed,
        ] {
            assert!(r.to_string().ends_with('.'));
        }
    }
}
