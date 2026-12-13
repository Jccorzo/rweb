//! HTTP cookies (RFC 6265): the cookie record, `Set-Cookie` parsing with the storage rules,
//! which stored cookies a request carries, and the `Cookie` header they make.
//!
//! Everything here is a pure function of its inputs. Time is a plain number the caller passes
//! in (seconds since the Unix epoch); nothing reads a clock, so an expiry is decided when a
//! cookie is read, against the time the caller gives then. Where the cookies live (a jar with
//! its limits and eviction) is the client's business; the rules a jar applies are all here.
//!
//! # Parsing and storage
//!
//! [`Cookie::parse`] reads one `Set-Cookie` value as RFC 6265 section 5.2 says, tolerant
//! where the RFC is (unknown attributes, a bad `Expires` or `Max-Age`, an empty `Domain` are
//! ignored, the last of an attribute wins), and applies the storage rules of section 5.3 with
//! the stricter ones of its successor draft (RFC 6265bis): a rejected cookie is an error
//! naming why ([`SetCookieError`]), and the caller drops it.
//!
//! - `Max-Age` wins over `Expires`; with neither the cookie lasts for the session. A
//!   `Max-Age` of zero or less, or an `Expires` in the past, gives an expired cookie, which
//!   deletes the stored one it replaces. Expiry is capped at [`MAX_AGE_SECONDS`] from now.
//! - `Domain` must domain-match the request host. Without a public suffix list, a domain of a
//!   single label (`com`, `localhost`) is accepted only as the exact host, and then makes a
//!   host-only cookie; an IP address host never gets a domain cookie (a `Domain` equal to it
//!   makes a host-only cookie, any other is refused).
//! - `Secure` is accepted only from a secure request ([`CookieUrl::is_secure`]: `https`, or
//!   plain `http` to a loopback host, as browsers treat it).
//! - `SameSite=None` must be `Secure`. An absent or unknown `SameSite` is `Lax`.
//! - `__Secure-` names need `Secure`; `__Host-` names need `Secure`, no `Domain` and
//!   `Path=/` (matched without regard to case).
//! - The path defaults to the request path's directory (section 5.1.4).
//! - Sizes: the whole value at most [`MAX_SET_COOKIE_BYTES`], name and value together at
//!   most [`MAX_NAME_VALUE_BYTES`], an attribute value at most
//!   [`MAX_ATTRIBUTE_VALUE_BYTES`] (a longer one is ignored). Control characters other than
//!   tab refuse the cookie.
//!
//! # Matching
//!
//! [`Cookie::matches`] is section 5.4: the host (identical for a host-only cookie,
//! domain-matching for a domain cookie), the path, `Secure` against the request, expiry
//! against the time given, and `SameSite` against the request's [`SiteContext`]: a
//! same-site request carries every cookie, a cross-site top-level navigation with a safe
//! method carries `Lax` and `None` cookies, any other cross-site request only `None` ones.
//! [`cookie_header`] orders the matches as 5.4 says (longer paths first, then earlier
//! creation) and joins them.

use core::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

/// The longest `Set-Cookie` value read, in bytes; a longer one is refused whole.
pub const MAX_SET_COOKIE_BYTES: usize = 8192;

/// The most bytes a cookie's name and value may have together (RFC 6265bis).
pub const MAX_NAME_VALUE_BYTES: usize = 4096;

/// The longest attribute value read, in bytes; a longer attribute is ignored (RFC 6265bis).
pub const MAX_ATTRIBUTE_VALUE_BYTES: usize = 1024;

/// The furthest into the future an expiry may be: 400 days (RFC 6265bis).
pub const MAX_AGE_SECONDS: u64 = 400 * 24 * 60 * 60;

/// A cookie's `SameSite` attribute.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SameSite {
    /// Sent only on same-site requests.
    Strict,
    /// Sent on same-site requests and cross-site top-level navigations with a safe method
    /// (also what an absent or unknown attribute means).
    Lax,
    /// Sent on every request (the cookie must be `Secure`).
    None,
}

impl SameSite {
    /// `Strict`, `Lax` or `None`, as the attribute is written.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Strict => "Strict",
            Self::Lax => "Lax",
            Self::None => "None",
        }
    }
}

/// Which hosts a cookie goes to.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CookieDomain {
    /// Only the host that set it (no `Domain` attribute, or one the rules made host-only).
    HostOnly,
    /// This domain and every host under it (lowercase, no leading dot).
    Domain(String),
}

/// When a cookie expires.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Expiry {
    /// At the end of the session (neither `Max-Age` nor `Expires`).
    Session,
    /// At this time, in seconds since the Unix epoch (`0` for "already").
    At(u64),
}

/// What kind of request a cookie is matched against, for `SameSite`. The caller decides it:
/// the rules here know nothing of sites.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SiteContext {
    /// A request to the site of the page that makes it, or one the user asked for directly.
    SameSite,
    /// A cross-site top-level navigation with a safe method (`GET`): `Lax` and `None`
    /// cookies go.
    CrossSiteNavigation,
    /// Any other cross-site request: only `SameSite=None` cookies go.
    CrossSite,
}

/// A URL as cookies see it: whether it is secure, its host and its path.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CookieUrl {
    secure: bool,
    host: String,
    ip: bool,
    path: String,
}

/// A URL [`CookieUrl::parse`] does not accept, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadCookieUrl(pub String);

impl fmt::Display for BadCookieUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "not a URL cookies apply to: {}", self.0)
    }
}

impl std::error::Error for BadCookieUrl {}

impl CookieUrl {
    /// Reads an absolute `http` or `https` URL: the host (lowercase; an IPv6 address in
    /// brackets) and the path (without the query or fragment; `/` when empty). The port and
    /// the scheme beyond "secure or not" do not matter to cookies.
    pub fn parse(url: &str) -> Result<Self, BadCookieUrl> {
        let bad = |why: &str| BadCookieUrl(why.to_owned());
        let (scheme, rest) = url
            .split_once("://")
            .ok_or_else(|| bad("it is not an absolute URL"))?;
        let https = match scheme.to_ascii_lowercase().as_str() {
            "https" => true,
            "http" => false,
            _ => return Err(bad("the scheme is not http or https")),
        };
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, tail) = rest.split_at(end);
        if authority.contains('@') {
            return Err(bad("it has user information"));
        }
        let (host, ip) = if let Some(inside) = authority.strip_prefix('[') {
            let (inside, _) = inside
                .split_once(']')
                .ok_or_else(|| bad("an IPv6 address is missing its `]`"))?;
            let ip: Ipv6Addr = inside
                .parse()
                .map_err(|_| bad("the host is not an IPv6 address"))?;
            (format!("[{ip}]"), true)
        } else {
            let name = authority.split(':').next().unwrap_or("");
            if let Ok(ip) = name.parse::<Ipv4Addr>() {
                (ip.to_string(), true)
            } else {
                let name = name.to_ascii_lowercase();
                if !valid_domain(&name) {
                    return Err(bad("the host is not a host name"));
                }
                (name, false)
            }
        };
        let path = tail.split(['?', '#']).next().unwrap_or("");
        let path = if path.is_empty() { "/" } else { path };
        let secure = https || is_loopback(&host);
        Ok(Self {
            secure,
            host,
            ip,
            path: path.to_owned(),
        })
    }

    /// Whether requests to it are secure: `https`, or plain `http` to `localhost`,
    /// `127.0.0.0/8` or `[::1]` (traffic that never leaves the machine).
    pub fn is_secure(&self) -> bool {
        self.secure
    }

    /// The host: a lowercase name, a dotted-quad IPv4 address, or an IPv6 address in brackets.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The path, starting with `/`.
    pub fn path(&self) -> &str {
        &self.path
    }
}

/// `localhost`, `127.0.0.0/8` or `[::1]`.
fn is_loopback(host: &str) -> bool {
    host == "localhost"
        || host.parse::<Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
        || host == "[::1]"
}

/// Lowercase ASCII letters, digits, `-`, `.` and `_`, with no empty label (a trailing dot is
/// allowed).
fn valid_domain(name: &str) -> bool {
    let trimmed = name.strip_suffix('.').unwrap_or(name);
    !trimmed.is_empty()
        && name.len() <= 253
        && name.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.' | b'_')
        })
        && trimmed.split('.').all(|label| !label.is_empty())
}

/// Whether `host` is an IP address (dotted-quad IPv4, or IPv6 in brackets).
fn is_ip(host: &str) -> bool {
    host.starts_with('[') || host.parse::<Ipv4Addr>().is_ok()
}

/// Why a `Set-Cookie` value was refused. The cookie is dropped whole (RFC 6265: "ignore the
/// cookie entirely").
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SetCookieError {
    /// The value is longer than [`MAX_SET_COOKIE_BYTES`].
    TooLong,
    /// It contains a control character other than tab.
    ControlCharacter,
    /// It has no `name=value` pair, or the name is empty.
    NoName,
    /// The name and value are longer than [`MAX_NAME_VALUE_BYTES`] together.
    TooLarge,
    /// `Domain` is not a host name (characters other than ASCII letters, digits, `-`, `.`
    /// and `_`; international names are not converted).
    BadDomain(String),
    /// `Domain` does not domain-match the request host.
    DomainMismatch(String),
    /// `Domain` is a single label other than the request host (taken for a public suffix).
    PublicSuffix(String),
    /// `Domain` names another host than the IP address the request went to.
    IpDomain(String),
    /// `Secure` came from a request that is not secure.
    SecureFromInsecure,
    /// `SameSite=None` without `Secure`.
    SameSiteNoneNotSecure,
    /// A `__Secure-` name without `Secure`.
    SecurePrefix,
    /// A `__Host-` name without `Secure`, with `Domain`, or without `Path=/`.
    HostPrefix,
    /// A cookie from an insecure request would replace or shadow a `Secure` one of the same
    /// name (RFC 6265bis, section 5.7 step 16): the jar refuses it.
    ShadowsSecure,
}

impl fmt::Display for SetCookieError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong => write!(f, "the value is longer than {MAX_SET_COOKIE_BYTES} bytes"),
            Self::ControlCharacter => f.write_str("it contains a control character"),
            Self::NoName => f.write_str("it has no `name=value` pair"),
            Self::TooLarge => write!(
                f,
                "its name and value are longer than {MAX_NAME_VALUE_BYTES} bytes"
            ),
            Self::BadDomain(d) => write!(f, "`Domain={d}` is not a host name"),
            Self::DomainMismatch(d) => write!(f, "`Domain={d}` does not match the host"),
            Self::PublicSuffix(d) => write!(f, "`Domain={d}` is a public suffix"),
            Self::IpDomain(d) => {
                write!(f, "`Domain={d}` is not the IP address the request went to")
            }
            Self::SecureFromInsecure => f.write_str("`Secure` from an insecure request"),
            Self::SameSiteNoneNotSecure => f.write_str("`SameSite=None` without `Secure`"),
            Self::SecurePrefix => f.write_str("a `__Secure-` cookie without `Secure`"),
            Self::HostPrefix => {
                f.write_str("a `__Host-` cookie without `Secure` and `Path=/`, or with `Domain`")
            }
            Self::ShadowsSecure => {
                f.write_str("an insecure request may not replace a `Secure` cookie")
            }
        }
    }
}

impl std::error::Error for SetCookieError {}

/// One stored cookie (RFC 6265, section 5.3). Made only by [`Cookie::parse`], so every
/// cookie obeys the storage rules: a domain cookie's domain matches the host that set it, a
/// `Secure` one came from a secure request, and so on.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Cookie {
    name: String,
    value: String,
    host: String,
    domain: CookieDomain,
    path: String,
    secure: bool,
    http_only: bool,
    same_site: SameSite,
    expiry: Expiry,
    creation: u64,
}

/// The attributes as read, before the storage rules.
#[derive(Default)]
struct Attributes {
    expires: Option<i64>,
    max_age: Option<MaxAge>,
    domain: Option<String>,
    path: Option<String>,
    secure: bool,
    http_only: bool,
    same_site: Option<SameSite>,
}

/// A `Max-Age` value.
#[derive(Clone, Copy)]
enum MaxAge {
    /// Zero or less: expired now.
    Expired,
    /// This many seconds (capped).
    Seconds(u64),
}

impl Cookie {
    /// Reads `set_cookie`, one `Set-Cookie` header value, received from `url` at `now`
    /// (seconds since the Unix epoch). See the module documentation for the rules. An
    /// expired result (`Max-Age=0`, a past `Expires`) is a deletion for the jar to apply.
    pub fn parse(set_cookie: &str, url: &CookieUrl, now: u64) -> Result<Self, SetCookieError> {
        if set_cookie.len() > MAX_SET_COOKIE_BYTES {
            return Err(SetCookieError::TooLong);
        }
        if set_cookie
            .bytes()
            .any(|b| (b < 0x20 && b != b'\t') || b == 0x7f)
        {
            return Err(SetCookieError::ControlCharacter);
        }
        let (pair, attributes) = match set_cookie.split_once(';') {
            Some((pair, rest)) => (pair, rest),
            None => (set_cookie, ""),
        };
        let (name, value) = pair.split_once('=').ok_or(SetCookieError::NoName)?;
        let (name, value) = (trim_wsp(name), trim_wsp(value));
        if name.is_empty() {
            return Err(SetCookieError::NoName);
        }
        if name.len() + value.len() > MAX_NAME_VALUE_BYTES {
            return Err(SetCookieError::TooLarge);
        }
        let attrs = Attributes::read(attributes);

        let expiry = match (attrs.max_age, attrs.expires) {
            (Some(MaxAge::Expired), _) => Expiry::At(0),
            (Some(MaxAge::Seconds(s)), _) => Expiry::At(now.saturating_add(s)),
            (None, Some(at)) => {
                let at = u64::try_from(at).unwrap_or(0);
                Expiry::At(at.min(now.saturating_add(MAX_AGE_SECONDS)))
            }
            (None, None) => Expiry::Session,
        };

        let domain = match attrs.domain.as_deref() {
            None => CookieDomain::HostOnly,
            Some(d) => storage_domain(d, url)?,
        };

        let path = match attrs.path.as_deref() {
            Some(p) if p.starts_with('/') => p.to_owned(),
            _ => default_path(url.path()).to_owned(),
        };

        if attrs.secure && !url.is_secure() {
            return Err(SetCookieError::SecureFromInsecure);
        }
        let same_site = attrs.same_site.unwrap_or(SameSite::Lax);
        if same_site == SameSite::None && !attrs.secure {
            return Err(SetCookieError::SameSiteNoneNotSecure);
        }
        if starts_with_ignore_case(name, "__Secure-") && !attrs.secure {
            return Err(SetCookieError::SecurePrefix);
        }
        if starts_with_ignore_case(name, "__Host-")
            && !(attrs.secure && attrs.domain.is_none() && attrs.path.as_deref() == Some("/"))
        {
            return Err(SetCookieError::HostPrefix);
        }

        Ok(Self {
            name: name.to_owned(),
            value: value.to_owned(),
            host: url.host().to_owned(),
            domain,
            path,
            secure: attrs.secure,
            http_only: attrs.http_only,
            same_site,
            expiry,
            creation: now,
        })
    }

    /// The name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The value.
    pub fn value(&self) -> &str {
        &self.value
    }

    /// The host of the request that set it.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Host-only, or the domain it covers.
    pub fn domain(&self) -> &CookieDomain {
        &self.domain
    }

    /// The RFC's "domain" field: the host for a host-only cookie, else the domain. With the
    /// name and the path it is the cookie's identity in a jar.
    pub fn domain_value(&self) -> &str {
        match &self.domain {
            CookieDomain::HostOnly => &self.host,
            CookieDomain::Domain(d) => d,
        }
    }

    /// The path.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Whether it goes only on secure requests.
    pub fn is_secure(&self) -> bool {
        self.secure
    }

    /// Whether it is `HttpOnly` (nothing but HTTP requests may see it).
    pub fn is_http_only(&self) -> bool {
        self.http_only
    }

    /// Its `SameSite` rule.
    pub fn same_site(&self) -> SameSite {
        self.same_site
    }

    /// When it expires.
    pub fn expiry(&self) -> Expiry {
        self.expiry
    }

    /// When it was first stored (a replacement keeps the time of the cookie it replaced; see
    /// [`Cookie::replacing`]).
    pub fn creation(&self) -> u64 {
        self.creation
    }

    /// Whether it has expired at `now`.
    pub fn is_expired(&self, now: u64) -> bool {
        matches!(self.expiry, Expiry::At(at) if at <= now)
    }

    /// Whether it and `other` are the same cookie for a jar: the same name, domain field and
    /// path (RFC 6265, section 5.3 step 11).
    pub fn same_identity(&self, other: &Cookie) -> bool {
        self.name == other.name
            && self.domain_value() == other.domain_value()
            && self.path == other.path
    }

    /// This cookie taking the place of `old` (the same identity): it keeps `old`'s creation
    /// time, as section 5.3 step 11 says.
    pub fn replacing(mut self, old: &Cookie) -> Self {
        self.creation = old.creation;
        self
    }

    /// Whether this cookie, set from `from`, would replace or shadow `existing` against the
    /// rules: `from` is insecure, `existing` is a `Secure` cookie of the same name, their
    /// domains match one way or the other and this path path-matches its path (RFC 6265bis,
    /// section 5.7 step 16). A jar refuses it ([`SetCookieError::ShadowsSecure`]).
    pub fn shadows_secure(&self, from: &CookieUrl, existing: &Cookie) -> bool {
        !from.is_secure()
            && existing.secure
            && self.name == existing.name
            && (domain_match(self.domain_value(), existing.domain_value())
                || domain_match(existing.domain_value(), self.domain_value()))
            && path_match(&self.path, &existing.path)
    }

    /// Whether it goes to `host` at all, whatever the path and the request: the host-only
    /// host, or a host under its domain.
    pub fn applies_to_host(&self, host: &str) -> bool {
        match &self.domain {
            CookieDomain::HostOnly => self.host == host,
            CookieDomain::Domain(d) => domain_match(host, d),
        }
    }

    /// Whether a request to `url` of kind `site` at `now` carries it (RFC 6265, section 5.4,
    /// with `SameSite`; see the module documentation).
    pub fn matches(&self, url: &CookieUrl, site: SiteContext, now: u64) -> bool {
        let same_site = match site {
            SiteContext::SameSite => true,
            SiteContext::CrossSiteNavigation => self.same_site != SameSite::Strict,
            SiteContext::CrossSite => self.same_site == SameSite::None,
        };
        same_site
            && !self.is_expired(now)
            && self.applies_to_host(url.host())
            && path_match(url.path(), &self.path)
            && (!self.secure || url.is_secure())
    }
}

/// The `Domain` attribute after the storage rules: host-only, a domain cookie, or a refusal.
fn storage_domain(domain: &str, url: &CookieUrl) -> Result<CookieDomain, SetCookieError> {
    let host = url.host();
    if url.ip {
        // An IP address gets no domain cookie: the same address is host-only, any other is
        // refused. Compare without brackets as well, which is how a Domain would write it.
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        let given = domain.trim_start_matches('[').trim_end_matches(']');
        let same = given == bare
            || given
                .parse::<Ipv6Addr>()
                .ok()
                .zip(bare.parse::<Ipv6Addr>().ok())
                .is_some_and(|(a, b)| a == b);
        return if same {
            Ok(CookieDomain::HostOnly)
        } else {
            Err(SetCookieError::IpDomain(domain.to_owned()))
        };
    }
    if !valid_domain(domain) {
        return Err(SetCookieError::BadDomain(domain.to_owned()));
    }
    if !domain.contains('.') || domain.strip_suffix('.').is_some_and(|d| !d.contains('.')) {
        // A single label: a public suffix as far as can be told without the list.
        return if domain == host {
            Ok(CookieDomain::HostOnly)
        } else {
            Err(SetCookieError::PublicSuffix(domain.to_owned()))
        };
    }
    if !domain_match(host, domain) {
        return Err(SetCookieError::DomainMismatch(domain.to_owned()));
    }
    Ok(CookieDomain::Domain(domain.to_owned()))
}

impl Attributes {
    /// Reads the attributes after the first `;` (section 5.2, steps 1 to 6 for each).
    fn read(mut rest: &str) -> Self {
        let mut attrs = Self::default();
        while !rest.is_empty() {
            let (av, next) = rest.split_once(';').unwrap_or((rest, ""));
            rest = next;
            let (name, value) = match av.split_once('=') {
                Some((n, v)) => (trim_wsp(n), trim_wsp(v)),
                None => (trim_wsp(av), ""),
            };
            if value.len() > MAX_ATTRIBUTE_VALUE_BYTES {
                continue;
            }
            match name.to_ascii_lowercase().as_str() {
                "expires" => {
                    if let Some(at) = parse_cookie_date(value) {
                        attrs.expires = Some(at);
                    }
                }
                "max-age" => {
                    if let Some(age) = parse_max_age(value) {
                        attrs.max_age = Some(age);
                    }
                }
                "domain" => {
                    // An empty Domain is ignored (RFC 6265bis); a leading dot is dropped.
                    if !value.is_empty() {
                        let d = value.strip_prefix('.').unwrap_or(value);
                        attrs.domain = Some(d.to_ascii_lowercase());
                    }
                }
                "path" => attrs.path = Some(value.to_owned()),
                "secure" => attrs.secure = true,
                "httponly" => attrs.http_only = true,
                "samesite" => {
                    attrs.same_site = Some(match value.to_ascii_lowercase().as_str() {
                        "strict" => SameSite::Strict,
                        "none" => SameSite::None,
                        // `Lax`, and any value the draft does not know.
                        _ => SameSite::Lax,
                    });
                }
                _ => {}
            }
        }
        attrs
    }
}

/// A `Max-Age` value (section 5.2.2): an optional `-` and digits; anything else is ignored.
fn parse_max_age(value: &str) -> Option<MaxAge> {
    let (negative, digits) = match value.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, value),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let seconds = digits.parse::<u64>().unwrap_or(u64::MAX);
    if negative || seconds == 0 {
        Some(MaxAge::Expired)
    } else {
        Some(MaxAge::Seconds(seconds.min(MAX_AGE_SECONDS)))
    }
}

fn trim_wsp(s: &str) -> &str {
    s.trim_matches([' ', '\t'])
}

fn starts_with_ignore_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// Whether `host` domain-matches `domain` (RFC 6265, section 5.1.3): they are the same, or
/// `domain` is a suffix of `host` after a `.` and `host` is not an IP address. Both lowercase.
pub fn domain_match(host: &str, domain: &str) -> bool {
    if host == domain {
        return true;
    }
    !is_ip(host)
        && host.len() > domain.len()
        && host.ends_with(domain)
        && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
}

/// Whether `request_path` path-matches `cookie_path` (RFC 6265, section 5.1.4): the same, or
/// `cookie_path` is a prefix of it that ends in `/` or is followed in it by `/`. So `/a`
/// matches `/a` and `/a/b` but not `/ab`.
pub fn path_match(request_path: &str, cookie_path: &str) -> bool {
    match request_path.strip_prefix(cookie_path) {
        None => false,
        Some(rest) => rest.is_empty() || cookie_path.ends_with('/') || rest.starts_with('/'),
    }
}

/// The default path of a cookie set from `request_path` (RFC 6265, section 5.1.4): up to, not
/// including, its last `/`, or `/`.
pub fn default_path(request_path: &str) -> &str {
    if !request_path.starts_with('/') {
        return "/";
    }
    match request_path.rfind('/') {
        Some(0) | None => "/",
        Some(i) => &request_path[..i],
    }
}

/// The `Cookie` header value for `cookies` (RFC 6265, section 5.4): longer paths first, then
/// earlier creation times, ties kept in the order given; `None` when there are none.
pub fn cookie_header(cookies: &[&Cookie]) -> Option<String> {
    if cookies.is_empty() {
        return None;
    }
    let mut sorted = cookies.to_vec();
    sort_for_header(&mut sorted);
    let pairs: Vec<String> = sorted
        .iter()
        .map(|c| format!("{}={}", c.name, c.value))
        .collect();
    Some(pairs.join("; "))
}

/// Orders `cookies` as the `Cookie` header lists them (see [`cookie_header`]); the sort is
/// stable.
pub fn sort_for_header(cookies: &mut [&Cookie]) {
    cookies.sort_by(|a, b| {
        b.path
            .len()
            .cmp(&a.path.len())
            .then(a.creation.cmp(&b.creation))
    });
}

/// Reads a cookie date (RFC 6265, section 5.1.1) into seconds since the Unix epoch. The
/// algorithm is tolerant by design and reads the three formats HTTP dates come in: RFC 1123
/// (`Sun, 06 Nov 1994 08:49:37 GMT`), RFC 850 (`Sunday, 06-Nov-94 08:49:37 GMT`) and C's
/// `asctime` (`Sun Nov  6 08:49:37 1994`). Two-digit years 70 to 99 are 19xx, 00 to 69 are
/// 20xx. A missing part, a value out of range, a date that does not exist (30 February) or a
/// year before 1601 is `None`.
pub fn parse_cookie_date(input: &str) -> Option<i64> {
    let delimiter = |b: u8| {
        b == 0x09
            || (0x20..=0x2f).contains(&b)
            || (0x3b..=0x40).contains(&b)
            || (0x5b..=0x60).contains(&b)
            || (0x7b..=0x7e).contains(&b)
    };
    let mut time = None;
    let mut day = None;
    let mut month = None;
    let mut year = None;
    for token in input
        .as_bytes()
        .split(|b| delimiter(*b))
        .filter(|t| !t.is_empty())
    {
        if time.is_none()
            && let Some(t) = date_time(token)
        {
            time = Some(t);
        } else if day.is_none()
            && let Some(d) = leading_digits(token, 1, 2)
        {
            day = Some(d);
        } else if month.is_none()
            && let Some(m) = date_month(token)
        {
            month = Some(m);
        } else if year.is_none()
            && let Some(y) = leading_digits(token, 2, 4)
        {
            year = Some(y);
        }
    }
    let ((hour, minute, second), day, month, mut year) = (time?, day?, month?, year?);
    if (70..=99).contains(&year) {
        year += 1900;
    } else if year <= 69 {
        year += 2000;
    }
    if !(1..=31).contains(&day)
        || year < 1601
        || hour > 23
        || minute > 59
        || second > 59
        || day > days_in_month(year, month)
    {
        return None;
    }
    let days = days_from_civil(i64::from(year), month, day);
    Some(days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second))
}

/// `min` to `max` digits at the start of `token`, not followed by another digit.
fn leading_digits(token: &[u8], min: usize, max: usize) -> Option<u32> {
    let n = token.iter().take_while(|b| b.is_ascii_digit()).count();
    if n < min || n > max {
        return None;
    }
    token[..n]
        .iter()
        .try_fold(0u32, |acc, b| Some(acc * 10 + u32::from(b - b'0')))
}

/// `hh:mm:ss` (each one or two digits) at the start of `token`, not followed by a digit.
fn date_time(token: &[u8]) -> Option<(u32, u32, u32)> {
    let mut fields = [0u32; 3];
    let mut rest = token;
    for (i, field) in fields.iter_mut().enumerate() {
        let n = rest.iter().take_while(|b| b.is_ascii_digit()).count();
        if !(1..=2).contains(&n) {
            return None;
        }
        *field = leading_digits(rest, 1, 2)?;
        rest = &rest[n..];
        if i < 2 {
            rest = rest.strip_prefix(b":")?;
        }
    }
    if rest.first().is_some_and(u8::is_ascii_digit) {
        return None;
    }
    Some((fields[0], fields[1], fields[2]))
}

/// The month a token starts with (`jan` to `dec`, any case), 1 to 12.
fn date_month(token: &[u8]) -> Option<u32> {
    const MONTHS: [&[u8; 3]; 12] = [
        b"jan", b"feb", b"mar", b"apr", b"may", b"jun", b"jul", b"aug", b"sep", b"oct", b"nov",
        b"dec",
    ];
    let head = token.get(..3)?;
    MONTHS
        .iter()
        .position(|m| head.eq_ignore_ascii_case(&m[..]))
        .map(|i| i as u32 + 1)
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        2 if (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400) => {
            29
        }
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days from 1970-01-01 to the given proleptic Gregorian date (H. Hinnant's algorithm).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let mp = i64::from((month + 9) % 12);
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    fn url(u: &str) -> CookieUrl {
        CookieUrl::parse(u).unwrap()
    }

    fn parse(header: &str, from: &str) -> Result<Cookie, SetCookieError> {
        Cookie::parse(header, &url(from), NOW)
    }

    fn ok(header: &str, from: &str) -> Cookie {
        parse(header, from).unwrap_or_else(|e| panic!("{header:?} from {from}: {e}"))
    }

    #[test]
    fn urls_read_as_cookies_see_them() {
        let u = url("https://Shop.Example.COM:8443/a/b?q=1#f");
        assert_eq!(
            (u.host(), u.path(), u.is_secure()),
            ("shop.example.com", "/a/b", true)
        );
        let u = url("http://example.com");
        assert_eq!(
            (u.host(), u.path(), u.is_secure()),
            ("example.com", "/", false)
        );
        assert_eq!(url("http://example.com?x").path(), "/");
        for loopback in [
            "http://localhost:3000/",
            "http://127.0.0.1/",
            "http://127.9.0.1/",
            "http://[::1]:8/",
        ] {
            assert!(url(loopback).is_secure(), "{loopback}");
        }
        assert_eq!(url("http://[0:0::1]/").host(), "[::1]");
        assert!(!url("http://10.0.0.1/").is_secure());
        for bad in [
            "example.com/",
            "ftp://a/",
            "https://u@a/",
            "https://[::1/",
            "https://h\u{e9}/",
            "https:///x",
        ] {
            assert!(CookieUrl::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn every_attribute_is_read() {
        let c = ok(
            "sid = abc ; Domain=.Example.com; Path=/app; Secure; HttpOnly; SameSite=Strict; \
             Max-Age=60; Unknown=1; Expires=Sun, 06 Nov 1994 08:49:37 GMT",
            "https://www.example.com/app/page",
        );
        assert_eq!((c.name(), c.value()), ("sid", "abc"));
        assert_eq!(c.host(), "www.example.com");
        assert_eq!(c.domain(), &CookieDomain::Domain("example.com".into()));
        assert_eq!(c.domain_value(), "example.com");
        assert_eq!(c.path(), "/app");
        assert!(c.is_secure() && c.is_http_only());
        assert_eq!(c.same_site(), SameSite::Strict);
        // Max-Age wins over Expires, whatever the order.
        assert_eq!(c.expiry(), Expiry::At(NOW + 60));
        assert_eq!(c.creation(), NOW);

        // Defaults: host-only, the default path, not secure, Lax, a session cookie.
        let c = ok("a=1", "http://example.com/x/y/z");
        assert_eq!(c.domain(), &CookieDomain::HostOnly);
        assert_eq!(c.domain_value(), "example.com");
        assert_eq!(c.path(), "/x/y");
        assert!(!c.is_secure() && !c.is_http_only());
        assert_eq!(c.same_site(), SameSite::Lax);
        assert_eq!(c.expiry(), Expiry::Session);

        // The last of an attribute wins; unknown and malformed ones are ignored.
        let c = ok(
            "a=1; SameSite=None; samesite=lax; Max-Age=x; max-age=10; Expires=garbage; path=nope",
            "https://example.com/p/q",
        );
        assert_eq!(c.same_site(), SameSite::Lax);
        assert_eq!(c.expiry(), Expiry::At(NOW + 10));
        assert_eq!(c.path(), "/p", "a path not starting with / is the default");
        assert_eq!(
            ok("a=1; SameSite=bogus", "http://e.com/").same_site(),
            SameSite::Lax
        );
        assert_eq!(
            ok("a=1; Domain=", "http://e.com/").domain(),
            &CookieDomain::HostOnly
        );
        // Expires alone, and an empty value, and `=` in the value.
        let c = ok("a=; Expires=Wed, 09 Jun 2027 10:18:14 GMT", "http://e.com/");
        assert_eq!(c.value(), "");
        assert_eq!(c.expiry(), Expiry::At(1_812_536_294));
        assert_eq!(ok("a=b=c", "http://e.com/").value(), "b=c");
        // An over-long attribute value is ignored, not the cookie.
        let long = format!("a=1; Path=/{}", "x".repeat(MAX_ATTRIBUTE_VALUE_BYTES));
        assert_eq!(ok(&long, "http://e.com/d/e").path(), "/d");
    }

    #[test]
    fn malformed_and_oversized_values_are_refused() {
        for (header, why) in [
            ("novalue", SetCookieError::NoName),
            ("=v", SetCookieError::NoName),
            ("  =v; Path=/", SetCookieError::NoName),
            ("a=b\u{0}c", SetCookieError::ControlCharacter),
            ("a=b\nSet-Cookie: c=d", SetCookieError::ControlCharacter),
            ("a=b\u{7f}", SetCookieError::ControlCharacter),
        ] {
            assert_eq!(parse(header, "http://e.com/"), Err(why), "{header:?}");
        }
        assert!(parse("a=b\tc", "http://e.com/").is_ok(), "a tab is allowed");
        let big = format!("a={}", "v".repeat(MAX_NAME_VALUE_BYTES - 1));
        assert!(parse(&big, "http://e.com/").is_ok());
        let bigger = format!("a={}", "v".repeat(MAX_NAME_VALUE_BYTES));
        assert_eq!(
            parse(&bigger, "http://e.com/"),
            Err(SetCookieError::TooLarge)
        );
        let long = format!("a=1; X={}", "x".repeat(MAX_SET_COOKIE_BYTES));
        assert_eq!(parse(&long, "http://e.com/"), Err(SetCookieError::TooLong));
    }

    #[test]
    fn domains_must_match_and_not_be_public_suffixes_or_addresses() {
        let from = "https://a.shop.example.com/";
        for ok_domain in [
            "shop.example.com",
            "example.com",
            ".example.com",
            "A.SHOP.example.com",
        ] {
            let c = ok(&format!("x=1; Domain={ok_domain}"), from);
            assert!(matches!(c.domain(), CookieDomain::Domain(_)), "{ok_domain}");
        }
        for (domain, why) in [
            (
                "other.com",
                SetCookieError::DomainMismatch("other.com".into()),
            ),
            (
                "b.shop.example.com",
                SetCookieError::DomainMismatch("b.shop.example.com".into()),
            ),
            (
                "hop.example.com",
                SetCookieError::DomainMismatch("hop.example.com".into()),
            ),
            ("com", SetCookieError::PublicSuffix("com".into())),
            ("com.", SetCookieError::PublicSuffix("com.".into())),
            (
                "ex ample.com",
                SetCookieError::BadDomain("ex ample.com".into()),
            ),
            ("bücher.com", SetCookieError::BadDomain("bücher.com".into())),
        ] {
            assert_eq!(
                parse(&format!("x=1; Domain={domain}"), from),
                Err(why),
                "{domain}"
            );
        }
        // A single-label host may name itself: the cookie is host-only.
        let c = ok("x=1; Domain=localhost", "http://localhost:3000/");
        assert_eq!(c.domain(), &CookieDomain::HostOnly);
        // An IP address: itself is host-only, anything else is refused.
        let c = ok("x=1; Domain=127.0.0.1", "http://127.0.0.1:3000/");
        assert_eq!(c.domain(), &CookieDomain::HostOnly);
        let c = ok("x=1; Domain=::1", "http://[::1]:3000/");
        assert_eq!(c.domain(), &CookieDomain::HostOnly);
        assert_eq!(
            parse("x=1; Domain=0.0.1", "http://127.0.0.1/"),
            Err(SetCookieError::IpDomain("0.0.1".into()))
        );
        assert_eq!(
            parse("x=1; Domain=1.2.3.4", "https://example.com/"),
            Err(SetCookieError::DomainMismatch("1.2.3.4".into()))
        );
    }

    #[test]
    fn secure_samesite_and_the_prefixes() {
        assert_eq!(
            parse("a=1; Secure", "http://example.com/"),
            Err(SetCookieError::SecureFromInsecure)
        );
        assert!(ok("a=1; Secure", "https://example.com/").is_secure());
        assert!(
            ok("a=1; Secure", "http://localhost:3000/").is_secure(),
            "loopback is secure"
        );
        assert_eq!(
            parse("a=1; SameSite=None", "https://example.com/"),
            Err(SetCookieError::SameSiteNoneNotSecure)
        );
        assert_eq!(
            ok("a=1; SameSite=None; Secure", "https://e.com/").same_site(),
            SameSite::None
        );

        assert_eq!(
            parse("__Secure-a=1", "https://e.com/"),
            Err(SetCookieError::SecurePrefix)
        );
        assert_eq!(
            parse("__SECURE-a=1", "https://e.com/"),
            Err(SetCookieError::SecurePrefix)
        );
        assert!(parse("__Secure-a=1; Secure; Domain=e.com", "https://e.com/").is_ok());
        assert_eq!(
            parse("__Secure-a=1; Secure", "http://e.com/"),
            Err(SetCookieError::SecureFromInsecure)
        );

        let host = ok("__Host-a=1; Secure; Path=/", "https://e.com/x/y");
        assert_eq!((host.domain(), host.path()), (&CookieDomain::HostOnly, "/"));
        for bad in [
            "__Host-a=1; Path=/",
            "__Host-a=1; Secure",
            "__Host-a=1; Secure; Path=/x",
            "__Host-a=1; Secure; Path=/; Domain=e.com",
            "__host-a=1; Secure",
        ] {
            assert_eq!(
                parse(bad, "https://e.com/"),
                Err(SetCookieError::HostPrefix),
                "{bad}"
            );
        }
    }

    #[test]
    fn max_age_and_expires_set_or_end_the_expiry() {
        let at = |h: &str| ok(h, "http://e.com/").expiry();
        assert_eq!(at("a=1; Max-Age=0"), Expiry::At(0));
        assert_eq!(at("a=1; Max-Age=-5"), Expiry::At(0));
        assert_eq!(at("a=1; Max-Age=-"), Expiry::Session, "no digits: ignored");
        assert_eq!(
            at("a=1; Max-Age=+5"),
            Expiry::Session,
            "a sign other than -: ignored"
        );
        assert_eq!(
            at("a=1; Max-Age=99999999999999999999999"),
            Expiry::At(NOW + MAX_AGE_SECONDS)
        );
        assert_eq!(
            at("a=1; Expires=Thu, 01 Jan 1970 00:00:00 GMT"),
            Expiry::At(0)
        );
        assert_eq!(
            at("a=1; Expires=Sun, 06 Nov 1994 08:49:37 GMT"),
            Expiry::At(784_111_777)
        );
        assert_eq!(
            at("a=1; Expires=Fri, 01 Jan 2100 00:00:00 GMT"),
            Expiry::At(NOW + MAX_AGE_SECONDS)
        );
        // Max-Age=0 wins over a future Expires: a deletion.
        let c = ok(
            "a=1; Expires=Fri, 01 Jan 2100 00:00:00 GMT; Max-Age=0",
            "http://e.com/",
        );
        assert!(c.is_expired(NOW));
        assert!(c.is_expired(0));
        let c = ok("a=1; Max-Age=10", "http://e.com/");
        assert!(!c.is_expired(NOW + 9));
        assert!(c.is_expired(NOW + 10));
        assert!(!ok("a=1", "http://e.com/").is_expired(u64::MAX));
    }

    #[test]
    fn the_three_date_formats_and_the_tolerant_rules() {
        let t = 784_111_777;
        assert_eq!(parse_cookie_date("Sun, 06 Nov 1994 08:49:37 GMT"), Some(t));
        assert_eq!(parse_cookie_date("Sunday, 06-Nov-94 08:49:37 GMT"), Some(t));
        assert_eq!(parse_cookie_date("Sun Nov  6 08:49:37 1994"), Some(t));
        // Any order, any case, odd delimiters, trailing garbage on the tokens.
        assert_eq!(parse_cookie_date("1994 nOvember 6, 8:49:37"), Some(t));
        assert_eq!(
            parse_cookie_date("06/Nov/1994:08:49:37x"),
            None,
            "the time is glued to the year"
        );
        assert_eq!(parse_cookie_date("6 Nov 1994 08:49:37GMT"), Some(t));
        assert_eq!(parse_cookie_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(parse_cookie_date("Wed, 31 Dec 1969 23:59:59 GMT"), Some(-1));
        assert_eq!(
            parse_cookie_date("Tue, 29 Feb 2000 12:00:00 GMT"),
            Some(951_825_600)
        );
        assert_eq!(
            parse_cookie_date("01 Jan 69 00:00:00"),
            Some(3_124_224_000),
            "69 is 2069"
        );
        assert_eq!(
            parse_cookie_date("01 Jan 70 00:00:00"),
            Some(0),
            "70 is 1970"
        );
        for bad in [
            "",
            "Sun, 06 Nov 1994",
            "Sun, 06 1994 08:49:37",
            "Sun, Nov 1994 08:49:37",
            "Sun, 32 Nov 1994 08:49:37 GMT",
            "Sun, 00 Nov 1994 08:49:37 GMT",
            "Sun, 06 Nov 1994 24:00:00 GMT",
            "Sun, 06 Nov 1994 08:60:00 GMT",
            "Sun, 06 Nov 1994 08:49:60 GMT",
            "Sun, 06 Nov 1600 08:49:37 GMT",
            "Sun, 30 Feb 1994 08:49:37 GMT",
            "Sun, 29 Feb 1900 08:49:37 GMT",
            "Sun, 06 Nov 19945 08:49:37 GMT",
            "Sun, 06 Nov 1994 008:49:37 GMT",
        ] {
            assert_eq!(parse_cookie_date(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn domain_and_path_matching() {
        assert!(domain_match("example.com", "example.com"));
        assert!(domain_match("a.example.com", "example.com"));
        assert!(!domain_match("aexample.com", "example.com"));
        assert!(!domain_match("example.com", "a.example.com"));
        assert!(
            !domain_match("1.2.3.4", "2.3.4"),
            "never a suffix of an address"
        );
        assert!(domain_match("1.2.3.4", "1.2.3.4"));

        assert!(path_match("/a", "/a"));
        assert!(path_match("/a/b", "/a"));
        assert!(!path_match("/ab", "/a"));
        assert!(path_match("/a/", "/a/"));
        assert!(path_match("/a/b", "/a/"));
        assert!(
            !path_match("/a", "/a/"),
            "a trailing slash does not match the bare path"
        );
        assert!(path_match("/anything", "/"));
        assert!(!path_match("/b", "/a"));

        assert_eq!(default_path("/"), "/");
        assert_eq!(default_path("/a"), "/");
        assert_eq!(default_path("/a/"), "/a");
        assert_eq!(default_path("/a/b/c"), "/a/b");
        assert_eq!(default_path(""), "/");
        assert_eq!(default_path("x/y"), "/");
    }

    #[test]
    fn host_only_and_domain_cookies_match_their_hosts() {
        let host_only = ok("a=1", "https://example.com/");
        let domain = ok("b=1; Domain=example.com", "https://example.com/");
        for (to, a, b) in [
            ("https://example.com/", true, true),
            ("https://www.example.com/", false, true),
            ("https://example.org/", false, false),
            ("https://notexample.com/", false, false),
        ] {
            let u = url(to);
            assert_eq!(host_only.matches(&u, SiteContext::SameSite, NOW), a, "{to}");
            assert_eq!(domain.matches(&u, SiteContext::SameSite, NOW), b, "{to}");
        }
        // Port and scheme do not isolate cookies.
        assert!(host_only.matches(&url("http://example.com:8080/"), SiteContext::SameSite, NOW));
    }

    #[test]
    fn path_secure_and_expiry_decide_a_match() {
        let c = ok("a=1; Path=/a", "https://e.com/");
        let at = |u: &str| c.matches(&url(u), SiteContext::SameSite, NOW);
        assert!(at("https://e.com/a"));
        assert!(at("https://e.com/a/b"));
        assert!(!at("https://e.com/ab"));
        assert!(!at("https://e.com/"));
        let slash = ok("a=1; Path=/a/", "https://e.com/");
        assert!(slash.matches(&url("https://e.com/a/x"), SiteContext::SameSite, NOW));
        assert!(!slash.matches(&url("https://e.com/a"), SiteContext::SameSite, NOW));

        let secure = ok("s=1; Secure", "https://e.com/");
        assert!(secure.matches(&url("https://e.com/"), SiteContext::SameSite, NOW));
        assert!(!secure.matches(&url("http://e.com/"), SiteContext::SameSite, NOW));

        let short = ok("t=1; Max-Age=5", "https://e.com/");
        assert!(short.matches(&url("https://e.com/"), SiteContext::SameSite, NOW + 4));
        assert!(!short.matches(&url("https://e.com/"), SiteContext::SameSite, NOW + 5));
    }

    #[test]
    fn samesite_on_the_three_request_kinds() {
        let to = url("https://e.com/");
        let strict = ok("a=1; SameSite=Strict", "https://e.com/");
        let lax = ok("a=1; SameSite=Lax", "https://e.com/");
        let default = ok("a=1", "https://e.com/");
        let none = ok("a=1; SameSite=None; Secure", "https://e.com/");
        for (site, s, l, n) in [
            (SiteContext::SameSite, true, true, true),
            (SiteContext::CrossSiteNavigation, false, true, true),
            (SiteContext::CrossSite, false, false, true),
        ] {
            assert_eq!(strict.matches(&to, site, NOW), s, "{site:?}");
            assert_eq!(lax.matches(&to, site, NOW), l, "{site:?}");
            assert_eq!(default.matches(&to, site, NOW), l, "{site:?}");
            assert_eq!(none.matches(&to, site, NOW), n, "{site:?}");
        }
    }

    #[test]
    fn the_header_orders_by_path_then_creation() {
        let from = url("https://e.com/a/b/c");
        let c = |h: &str, at: u64| Cookie::parse(h, &from, at).unwrap();
        let root_old = c("r1=1; Path=/", 1);
        let deep = c("d=1; Path=/a/b", 3);
        let root_new = c("r2=1; Path=/", 2);
        let mid = c("m=1; Path=/a", 4);
        let tie_a = c("ta=1; Path=/a", 4);
        assert_eq!(
            cookie_header(&[&root_new, &mid, &root_old, &deep, &tie_a]).unwrap(),
            "d=1; m=1; ta=1; r1=1; r2=1"
        );
        assert_eq!(cookie_header(&[]), None);
    }

    #[test]
    fn identity_replacement_and_secure_shadowing() {
        let a = ok("a=1; Path=/p", "https://e.com/");
        let b = ok("a=2; Path=/p; HttpOnly", "https://e.com/");
        assert!(a.same_identity(&b));
        assert!(!a.same_identity(&ok("a=1; Path=/q", "https://e.com/")));
        assert!(!a.same_identity(&ok("b=1; Path=/p", "https://e.com/")));
        // The RFC's identity is the domain field: host-only `e.com` is `Domain=e.com`.
        assert!(a.same_identity(&ok("a=3; Path=/p; Domain=e.com", "https://e.com/")));
        let later = Cookie::parse("a=9; Path=/p", &url("https://e.com/"), NOW + 100).unwrap();
        assert_eq!(later.replacing(&a).creation(), NOW);

        let insecure = url("http://e.com/");
        let secure = ok("id=1; Secure; Path=/", "https://e.com/");
        let plain = ok("id=2; Path=/x", "http://e.com/");
        assert!(plain.shadows_secure(&insecure, &secure));
        assert!(
            !plain.shadows_secure(&url("https://e.com/"), &secure),
            "a secure request may replace it"
        );
        let sub = ok("id=2", "http://www.e.com/");
        let wide = ok("id=1; Secure; Domain=e.com", "https://e.com/");
        assert!(sub.shadows_secure(&url("http://www.e.com/"), &wide));
        assert!(!ok("other=2", "http://e.com/").shadows_secure(&insecure, &secure));
        assert!(!ok("id=2", "http://f.com/").shadows_secure(&url("http://f.com/"), &secure));
        let deep_secure = ok("id=1; Secure; Path=/deep", "https://e.com/");
        assert!(!ok("id=2; Path=/", "http://e.com/").shadows_secure(&insecure, &deep_secure));
    }
}
