//! What cookies may cross between a web surface's cookie store and the Rust engine's jar, in
//! both directions. Pure functions: they return the list to apply; reading and writing the
//! stores is the backend's and the browser's.
//!
//! # Web surface to Rust engine
//!
//! When a web surface hands a navigation to origin A back to the Rust engine (a sign-in
//! callback), [`import_from_surface`] takes the cookies the surface holds and keeps only those
//! whose domain and path apply to the handed-back URL. Each one is written back as a
//! `Set-Cookie` value and read again by [`Cookie::parse`] against that URL, so nothing reaches
//! the jar that the storage rules refuse (a `Secure` cookie for an insecure URL, a domain
//! that is a public suffix, a broken prefix, a name or value too long ...). `HttpOnly`,
//! `Secure`, `SameSite`, the domain, the path and the expiry survive the trip. Expired
//! cookies, and fields holding `;` or control characters (which would read as another
//! attribute), are dropped. At most [`MAX_BRIDGED_COOKIES`] cross at a time.
//!
//! # Rust engine to web surface
//!
//! When origin A shows one of its own HTML pages in a web surface, [`export_to_surface`]
//! gives the surface A's cookies that a request to that page would carry, at most
//! [`MAX_BRIDGED_COOKIES`]. For any other origin it refuses: no cookie of A is ever given to
//! a surface showing B (a sign-in provider gets nothing). A domain cookie of A keeps its
//! domain, so the surface sends it where its server said it goes, as any browser would.
//!
//! # Afterwards
//!
//! An ephemeral surface (one that must not keep what it saw) drops what is not A's once the
//! handoff is done: [`purge_after_handoff`] lists those cookies.

use core::fmt;

use rweb_protocol::cookie::{
    Cookie, CookieDomain, CookieUrl, Expiry, MAX_AGE_SECONDS, SameSite, SetCookieError,
    SiteContext, domain_match, path_match,
};
use rweb_protocol::url::parse_url;

use crate::origins::Origin;

/// The most cookies one call moves in either direction (the RFC's minimum per domain).
pub const MAX_BRIDGED_COOKIES: usize = 50;

/// A cookie as a web view's cookie store holds it: what a backend reads from and writes to
/// the platform. Plain data; nothing here is trusted until [`import_from_surface`] has read
/// it again.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WebCookie {
    /// The name.
    pub name: String,
    /// The value.
    pub value: String,
    /// The host of a host-only cookie, or the domain of a domain cookie (a leading dot is
    /// ignored; any case).
    pub domain: String,
    /// Whether it goes only to the host `domain` names.
    pub host_only: bool,
    /// The path.
    pub path: String,
    /// Whether it goes only over secure connections.
    pub secure: bool,
    /// Whether scripts may not read it.
    pub http_only: bool,
    /// Its `SameSite` rule; `None` when the store does not say (read as `Lax`).
    pub same_site: Option<SameSite>,
    /// When it expires, in seconds since the Unix epoch; `None` for a session cookie.
    pub expires: Option<u64>,
}

impl WebCookie {
    /// `cookie` as a web view stores it.
    pub fn from_cookie(cookie: &Cookie) -> Self {
        let (domain, host_only) = match cookie.domain() {
            CookieDomain::HostOnly => (cookie.host().to_owned(), true),
            CookieDomain::Domain(d) => (d.clone(), false),
        };
        Self {
            name: cookie.name().to_owned(),
            value: cookie.value().to_owned(),
            domain,
            host_only,
            path: cookie.path().to_owned(),
            secure: cookie.is_secure(),
            http_only: cookie.is_http_only(),
            same_site: Some(cookie.same_site()),
            expires: match cookie.expiry() {
                Expiry::Session => None,
                Expiry::At(at) => Some(at),
            },
        }
    }

    /// The domain, lowercase, without a leading dot.
    fn domain_key(&self) -> String {
        self.domain
            .strip_prefix('.')
            .unwrap_or(&self.domain)
            .to_ascii_lowercase()
    }

    /// Whether it goes to `host` at all: the host itself for a host-only cookie, a host under
    /// the domain for a domain cookie.
    pub fn applies_to_host(&self, host: &str) -> bool {
        let domain = self.domain_key();
        if self.host_only {
            domain == host
        } else {
            domain_match(host, &domain)
        }
    }

    /// Whether a request to `url` carries it, as far as domain, path and `Secure` go.
    pub fn applies_to(&self, url: &CookieUrl) -> bool {
        self.applies_to_host(url.host())
            && path_match(url.path(), &self.path)
            && (!self.secure || url.is_secure())
    }

    /// Whether it and `other` are the same cookie for a store: the same name, domain and path.
    pub fn same_identity(&self, other: &WebCookie) -> bool {
        self.name == other.name
            && self.domain_key() == other.domain_key()
            && self.path == other.path
    }

    /// Whether it has expired at `now`.
    pub fn is_expired(&self, now: u64) -> bool {
        self.expires.is_some_and(|at| at <= now)
    }

    /// The `Set-Cookie` value that sets it, or why it cannot be written as one.
    /// `Expires` is capped at [`MAX_AGE_SECONDS`] after `now`, as the storage rules cap it.
    fn set_cookie_line(&self, now: u64) -> Result<String, DropReason> {
        let unsafe_text = |s: &str| s.bytes().any(|b| b == b';' || b < 0x20 || b == 0x7f);
        if self.name.is_empty()
            || self.name.contains('=')
            || unsafe_text(&self.name)
            || unsafe_text(&self.value)
            || unsafe_text(&self.domain)
            || unsafe_text(&self.path)
        {
            return Err(DropReason::Unwritable);
        }
        let mut line = format!("{}={}; Path={}", self.name, self.value, self.path);
        if !self.host_only {
            line.push_str("; Domain=");
            line.push_str(&self.domain);
        }
        if self.secure {
            line.push_str("; Secure");
        }
        if self.http_only {
            line.push_str("; HttpOnly");
        }
        if let Some(s) = self.same_site {
            line.push_str("; SameSite=");
            line.push_str(s.as_str());
        }
        if let Some(at) = self.expires {
            line.push_str("; Expires=");
            line.push_str(&http_date(at.min(now.saturating_add(MAX_AGE_SECONDS))));
        }
        Ok(line)
    }
}

/// Why a cookie did not cross.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropReason {
    /// Its domain or path does not apply to the URL.
    NotForUrl,
    /// It has expired.
    Expired,
    /// A field holds `;` or a control character, or the name is empty or holds `=`: it cannot
    /// be written as one `Set-Cookie` value.
    Unwritable,
    /// The storage rules refuse it.
    Refused(SetCookieError),
    /// More than [`MAX_BRIDGED_COOKIES`] would cross.
    TooMany,
}

/// A cookie that did not cross, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dropped {
    /// Its name.
    pub name: String,
    /// Why.
    pub reason: DropReason,
}

/// One cookie for the jar: the record the storage rules accepted, and the `Set-Cookie` value
/// the jar stores it from (it reads the value against [`Import::url`] again).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Imported {
    /// The cookie as the jar will hold it.
    pub cookie: Cookie,
    /// The `Set-Cookie` value that sets it.
    pub set_cookie: String,
}

/// What [`import_from_surface`] lets into the jar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Import {
    /// The URL the cookies are stored from (the handed-back URL).
    pub url: CookieUrl,
    /// The cookies to store, in the order given.
    pub cookies: Vec<Imported>,
    /// The ones left out, and why.
    pub dropped: Vec<Dropped>,
}

/// Why the bridge refused a call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BridgeError {
    /// A URL is not an `http(s)` URL cookies apply to.
    BadUrl(String),
    /// The page shown is not on the Rust origin whose cookies were offered.
    OtherOrigin {
        /// The Rust origin.
        from: String,
        /// The origin of the page shown.
        to: String,
    },
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadUrl(why) => write!(f, "cookies cannot apply: {why}"),
            Self::OtherOrigin { from, to } => {
                write!(f, "cookies of {from} are not given to a page on {to}")
            }
        }
    }
}

impl std::error::Error for BridgeError {}

/// The cookies of `surface_cookies` that may enter the jar on a handoff to `handoff_url`, at
/// `now` (seconds since the Unix epoch). See the module documentation.
pub fn import_from_surface(
    handoff_url: &str,
    surface_cookies: &[WebCookie],
    now: u64,
) -> Result<Import, BridgeError> {
    let url = CookieUrl::parse(handoff_url).map_err(|e| BridgeError::BadUrl(e.to_string()))?;
    let mut cookies = Vec::new();
    let mut dropped = Vec::new();
    for wc in surface_cookies {
        let verdict = if !wc.applies_to_host(url.host()) || !path_match(url.path(), &wc.path) {
            Err(DropReason::NotForUrl)
        } else if wc.is_expired(now) {
            Err(DropReason::Expired)
        } else if cookies.len() == MAX_BRIDGED_COOKIES {
            Err(DropReason::TooMany)
        } else {
            wc.set_cookie_line(now).and_then(|line| {
                Cookie::parse(&line, &url, now)
                    .map(|cookie| Imported {
                        cookie,
                        set_cookie: line,
                    })
                    .map_err(DropReason::Refused)
            })
        };
        match verdict {
            Ok(imported) => cookies.push(imported),
            Err(reason) => dropped.push(Dropped {
                name: wc.name.clone(),
                reason,
            }),
        }
    }
    Ok(Import {
        url,
        cookies,
        dropped,
    })
}

/// The cookies of `jar_cookies` (the Rust engine's, for `rust_origin`) to set in a web
/// surface about to show `page_url`, at `now`: those a same-site request to the page would
/// carry, at most [`MAX_BRIDGED_COOKIES`]. An error, and nothing given, when the page is not
/// on `rust_origin`.
pub fn export_to_surface(
    rust_origin: &str,
    page_url: &str,
    jar_cookies: &[Cookie],
    now: u64,
) -> Result<Vec<WebCookie>, BridgeError> {
    let from = Origin::parse(rust_origin).map_err(BridgeError::BadUrl)?;
    let page = parse_url(page_url).map_err(|e| BridgeError::BadUrl(e.to_string()))?;
    let to = Origin::of(&page);
    if from != to {
        return Err(BridgeError::OtherOrigin {
            from: from.to_string(),
            to: to.to_string(),
        });
    }
    let url = CookieUrl::parse(page_url).map_err(|e| BridgeError::BadUrl(e.to_string()))?;
    Ok(jar_cookies
        .iter()
        .filter(|c| c.matches(&url, SiteContext::SameSite, now))
        .take(MAX_BRIDGED_COOKIES)
        .map(WebCookie::from_cookie)
        .collect())
}

/// The cookies an ephemeral surface deletes once it has handed `handed_to` back: every one
/// of `surface_cookies` that does not go to `handed_to`'s host (the sign-in provider's, and
/// any other site's). Nothing for a surface that is not ephemeral.
pub fn purge_after_handoff(
    surface_cookies: &[WebCookie],
    handed_to: &str,
    ephemeral: bool,
) -> Result<Vec<WebCookie>, BridgeError> {
    let url = CookieUrl::parse(handed_to).map_err(|e| BridgeError::BadUrl(e.to_string()))?;
    if !ephemeral {
        return Ok(Vec::new());
    }
    Ok(surface_cookies
        .iter()
        .filter(|c| !c.applies_to_host(url.host()))
        .cloned()
        .collect())
}

/// `secs` (since the Unix epoch) as an HTTP date (`Sun, 06 Nov 1994 08:49:37 GMT`), which
/// [`rweb_protocol::cookie::parse_cookie_date`] reads back.
pub fn http_date(secs: u64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = secs / 86_400;
    let rest = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{}, {day:02} {} {year:04} {:02}:{:02}:{:02} GMT",
        DAYS[(days % 7) as usize],
        MONTHS[(month - 1) as usize],
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// The proleptic Gregorian date `days` after 1970-01-01 (H. Hinnant's algorithm).
fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z % 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rweb_protocol::cookie::parse_cookie_date;

    const NOW: u64 = 1_800_000_000;

    fn jar_cookie(set_cookie: &str, from: &str) -> Cookie {
        Cookie::parse(set_cookie, &CookieUrl::parse(from).unwrap(), NOW).unwrap()
    }

    fn web(name: &str, domain: &str, host_only: bool, path: &str) -> WebCookie {
        WebCookie {
            name: name.into(),
            value: "v".into(),
            domain: domain.into(),
            host_only,
            path: path.into(),
            secure: false,
            http_only: false,
            same_site: None,
            expires: None,
        }
    }

    fn names(cookies: &[Imported]) -> Vec<&str> {
        cookies.iter().map(|c| c.cookie.name()).collect()
    }

    fn reasons(import: &Import) -> Vec<(&str, &DropReason)> {
        import
            .dropped
            .iter()
            .map(|d| (d.name.as_str(), &d.reason))
            .collect()
    }

    #[test]
    fn nothing_of_a_reaches_b() {
        let jar = [
            jar_cookie("sid=1; Secure; HttpOnly; Path=/", "https://app.example/"),
            jar_cookie("wide=1; Domain=app.example", "https://app.example/"),
            jar_cookie("none=1; Secure; SameSite=None", "https://app.example/"),
        ];
        for page in [
            "https://accounts.idp.example/signin",
            "https://app.example.idp.example/",
            "https://evil.example/?app.example",
            "https://app.example:8443/",
            "http://app.example/",
        ] {
            assert!(
                matches!(
                    export_to_surface("https://app.example", page, &jar, NOW),
                    Err(BridgeError::OtherOrigin { .. })
                ),
                "{page}"
            );
        }
        // The jar's cookies of B never go to A's page either.
        let b = [jar_cookie("idp=1", "https://accounts.idp.example/")];
        assert_eq!(
            export_to_surface("https://app.example", "https://app.example/docs", &b, NOW),
            Ok(Vec::new())
        );
        assert!(matches!(
            export_to_surface("app.example", "https://app.example/", &jar, NOW),
            Err(BridgeError::BadUrl(_))
        ));
    }

    #[test]
    fn only_cookies_a_request_to_the_page_carries_go_to_the_surface() {
        let jar = [
            jar_cookie(
                "sid=1; Secure; HttpOnly; Path=/; SameSite=Strict",
                "https://app.example/",
            ),
            jar_cookie("docs=1; Path=/docs", "https://app.example/"),
            jar_cookie("admin=1; Path=/admin", "https://app.example/"),
            jar_cookie("short=1; Max-Age=10", "https://app.example/"),
            jar_cookie("sub=1", "https://www.app.example/"),
        ];
        let out = export_to_surface(
            "https://app.example",
            "https://app.example/docs/a",
            &jar,
            NOW,
        )
        .unwrap();
        let got: Vec<&str> = out.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(got, ["sid", "docs", "short"]);
        let later = export_to_surface(
            "https://app.example",
            "https://app.example/docs/a",
            &jar,
            NOW + 10,
        )
        .unwrap();
        assert_eq!(later.len(), 2, "expiry is decided when read");
        let sid = &out[0];
        assert_eq!(
            sid,
            &WebCookie {
                name: "sid".into(),
                value: "1".into(),
                domain: "app.example".into(),
                host_only: true,
                path: "/".into(),
                secure: true,
                http_only: true,
                same_site: Some(SameSite::Strict),
                expires: None,
            }
        );
        let many: Vec<Cookie> = (0..MAX_BRIDGED_COOKIES + 5)
            .map(|i| jar_cookie(&format!("c{i}=1"), "https://app.example/"))
            .collect();
        assert_eq!(
            export_to_surface("https://app.example", "https://app.example/", &many, NOW)
                .unwrap()
                .len(),
            MAX_BRIDGED_COOKIES
        );
    }

    #[test]
    fn only_cookies_for_the_handed_back_url_enter_the_jar() {
        let surface = [
            web("sid", "app.example", true, "/"),
            web("auth", "app.example", true, "/auth"),
            web("admin", "app.example", true, "/admin"),
            web("wide", ".APP.example", false, "/"),
            web("idp", "accounts.idp.example", true, "/"),
            web("idpwide", "idp.example", false, "/"),
            web("sibling", "www.app.example", true, "/"),
            web("lookalike", "evilapp.example", true, "/"),
        ];
        let import =
            import_from_surface("https://app.example/auth/callback?code=ok", &surface, NOW)
                .unwrap();
        assert_eq!(names(&import.cookies), ["sid", "auth", "wide"]);
        assert_eq!(
            reasons(&import),
            [
                ("admin", &DropReason::NotForUrl),
                ("idp", &DropReason::NotForUrl),
                ("idpwide", &DropReason::NotForUrl),
                ("sibling", &DropReason::NotForUrl),
                ("lookalike", &DropReason::NotForUrl),
            ]
        );
        assert_eq!(import.url.host(), "app.example");
        let wide = &import.cookies[2];
        assert_eq!(
            wide.cookie.domain(),
            &CookieDomain::Domain("app.example".into())
        );
        assert_eq!(wide.set_cookie, "wide=v; Path=/; Domain=.APP.example");
        // The jar reads the same value against the same URL to the same cookie.
        assert_eq!(
            Cookie::parse(&wide.set_cookie, &import.url, NOW).as_ref(),
            Ok(&wide.cookie)
        );
    }

    #[test]
    fn cookies_the_storage_rules_refuse_are_dropped() {
        let mut secure = web("sec", "app.example", true, "/");
        secure.secure = true;
        let mut public = web("ps", "example", false, "/");
        public.value = "1".into();
        let mut none = web("none", "app.example", true, "/");
        none.same_site = Some(SameSite::None);
        let mut prefixed = web("__Host-id", "app.example", true, "/x");
        prefixed.secure = true;
        let mut big = web("big", "app.example", true, "/");
        big.value = "x".repeat(5000);
        let mut expired = web("old", "app.example", true, "/");
        expired.expires = Some(NOW);
        let mut semicolon = web("inj", "app.example", true, "/");
        semicolon.value = "1; Domain=example".into();
        let mut newline = web("nl", "app.example", true, "/");
        newline.path = "/\nSet-Cookie: x=1".into();
        let mut eq = web("a=b", "app.example", true, "/");
        eq.value = "c".into();
        let empty = web("", "app.example", true, "/");
        let surface = [
            secure, public, none, prefixed, big, expired, semicolon, newline, eq, empty,
        ];
        // Plain http to a host that is not loopback: insecure.
        let import = import_from_surface("http://app.example/cb", &surface, NOW).unwrap();
        assert!(import.cookies.is_empty(), "{:?}", import.cookies);
        assert_eq!(
            reasons(&import),
            [
                (
                    "sec",
                    &DropReason::Refused(SetCookieError::SecureFromInsecure)
                ),
                (
                    "ps",
                    &DropReason::Refused(SetCookieError::PublicSuffix("example".into()))
                ),
                (
                    "none",
                    &DropReason::Refused(SetCookieError::SameSiteNoneNotSecure)
                ),
                ("__Host-id", &DropReason::NotForUrl),
                ("big", &DropReason::Refused(SetCookieError::TooLarge)),
                ("old", &DropReason::Expired),
                ("inj", &DropReason::Unwritable),
                ("nl", &DropReason::NotForUrl),
                ("a=b", &DropReason::Unwritable),
                ("", &DropReason::Unwritable),
            ]
        );
        // Over https the secure one passes and the prefix rule still holds.
        let import = import_from_surface("https://app.example/x/cb", &surface[..4], NOW).unwrap();
        assert_eq!(names(&import.cookies), ["sec"]);
        assert_eq!(
            reasons(&import)[2],
            (
                "__Host-id",
                &DropReason::Refused(SetCookieError::HostPrefix)
            )
        );
        assert!(matches!(
            import_from_surface("app.example/cb", &surface, NOW),
            Err(BridgeError::BadUrl(_))
        ));
    }

    #[test]
    fn attributes_survive_the_round_trip() {
        let from = "https://app.example/auth/callback";
        let jar = [
            jar_cookie(
                "sid=abc; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age=3600",
                from,
            ),
            jar_cookie(
                "pref=dark; Domain=app.example; Path=/auth; SameSite=None; Secure",
                from,
            ),
            jar_cookie("lax=1; Path=/", from),
        ];
        let exported = export_to_surface("https://app.example", from, &jar, NOW).unwrap();
        assert_eq!(exported.len(), 3);
        let import = import_from_surface(from, &exported, NOW).unwrap();
        assert!(import.dropped.is_empty(), "{:?}", import.dropped);
        for (back, original) in import.cookies.iter().map(|i| &i.cookie).zip(&jar) {
            assert_eq!(back.name(), original.name());
            assert_eq!(back.value(), original.value());
            assert_eq!(back.domain(), original.domain());
            assert_eq!(back.path(), original.path());
            assert_eq!(back.is_secure(), original.is_secure());
            assert_eq!(back.is_http_only(), original.is_http_only());
            assert_eq!(back.same_site(), original.same_site());
            assert_eq!(back.expiry(), original.expiry());
        }
        // An unspecified SameSite reads as Lax; a far expiry is capped as the rules cap it.
        let mut far = web("far", "app.example", true, "/");
        far.expires = Some(u64::MAX);
        let import = import_from_surface(from, &[far], NOW).unwrap();
        assert_eq!(import.cookies[0].cookie.same_site(), SameSite::Lax);
        assert_eq!(
            import.cookies[0].cookie.expiry(),
            Expiry::At(NOW + MAX_AGE_SECONDS)
        );
    }

    #[test]
    fn at_most_the_limit_crosses() {
        let surface: Vec<WebCookie> = (0..MAX_BRIDGED_COOKIES + 3)
            .map(|i| web(&format!("c{i}"), "app.example", true, "/"))
            .collect();
        let import = import_from_surface("https://app.example/", &surface, NOW).unwrap();
        assert_eq!(import.cookies.len(), MAX_BRIDGED_COOKIES);
        assert_eq!(import.dropped.len(), 3);
        assert!(
            import
                .dropped
                .iter()
                .all(|d| d.reason == DropReason::TooMany)
        );
    }

    #[test]
    fn an_ephemeral_surface_drops_what_is_not_the_handed_back_origins() {
        let surface = [
            web("sid", "app.example", true, "/"),
            web("wide", "app.example", false, "/"),
            web("idp", "accounts.idp.example", true, "/"),
            web("idpwide", "idp.example", false, "/"),
        ];
        let purge = purge_after_handoff(&surface, "https://app.example/cb", true).unwrap();
        let got: Vec<&str> = purge.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(got, ["idp", "idpwide"]);
        assert_eq!(
            purge_after_handoff(&surface, "https://app.example/cb", false),
            Ok(Vec::new())
        );
        assert!(purge_after_handoff(&surface, "nope", true).is_err());
    }

    #[test]
    fn web_cookies_match_and_compare_as_stores_do() {
        let a = web("a", ".App.Example", false, "/p");
        let url = |u: &str| CookieUrl::parse(u).unwrap();
        assert!(a.applies_to(&url("http://www.app.example/p/q")));
        assert!(!a.applies_to(&url("https://app.example/pq")));
        let mut s = web("s", "app.example", true, "/");
        s.secure = true;
        assert!(!s.applies_to(&url("http://app.example/")));
        assert!(s.applies_to(&url("https://app.example/")));
        assert!(a.same_identity(&web("a", "app.example", false, "/p")));
        assert!(!a.same_identity(&web("a", "app.example", false, "/")));
        assert!(!a.is_expired(NOW));
    }

    #[test]
    fn http_dates_read_back() {
        for t in [0, 784_111_777, 951_825_600, NOW, 253_402_300_799] {
            let text = http_date(t);
            assert_eq!(parse_cookie_date(&text), Some(t as i64), "{text}");
        }
        assert_eq!(http_date(784_111_777), "Sun, 06 Nov 1994 08:49:37 GMT");
    }
}
