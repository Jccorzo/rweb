//! The cookie jar of a native client (feature `native`; on the web the host browser keeps the
//! cookies).
//!
//! A [`CookieJar`] holds cookies in memory, by the rules of `rweb_protocol::cookie`
//! (RFC 6265): it stores what a response's `Set-Cookie` headers set, and lists what a request
//! carries. Clones share one store, behind a lock, so one jar serves a whole browser profile:
//! the network thread applies it to requests while the window reads it for devtools.
//!
//! Time comes from one injected clock ([`CookieClock`], seconds since the Unix epoch), read
//! at every access: an expiry is evaluated when the jar is read, never decided when the
//! cookie was stored, and every read first removes what has expired by then.
//!
//! # Limits and eviction
//!
//! [`CookieLimits`] bounds the cookies per domain (the RFC's "domain" field: the host of a
//! host-only cookie, else its `Domain`) and in all. Storing past a bound evicts as RFC 6265
//! section 5.3 suggests: expired cookies first (they are gone at every read), then the least
//! recently used cookie of a domain over its bound, then the least recently used of all. A
//! cookie is used when it is stored and when a request carries it; ties go to the older one.
//!
//! # Where it applies
//!
//! The native fetcher, given a jar (`NativeFetcher::with_cookies`), consults it at every hop
//! of the redirects it follows, as the request's [`Credentials`](crate::transport::Credentials)
//! say. A page never reaches it: nothing a guest can ask for reads or writes cookies, and the
//! fetcher removes `Set-Cookie` from the responses it hands back.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use rweb_protocol::cookie::{
    Cookie, CookieUrl, SetCookieError, SiteContext, cookie_header, sort_for_header,
};

/// The clock a jar reads: seconds since the Unix epoch.
pub type CookieClock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// The system clock, as a [`CookieClock`] (`0` before the epoch).
pub fn system_clock() -> CookieClock {
    Arc::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    })
}

/// A jar's bounds. Start from [`CookieLimits::DEFAULT`] and change fields with the `with_*`
/// methods; fields may be added in later versions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct CookieLimits {
    /// Most cookies with one domain field.
    pub max_per_domain: usize,
    /// Most cookies in all.
    pub max_total: usize,
}

impl CookieLimits {
    /// The RFC's minimums (section 6.1): 50 cookies per domain, 3000 in all.
    pub const DEFAULT: Self = Self {
        max_per_domain: 50,
        max_total: 3000,
    };

    /// With a different bound per domain (at least 1).
    #[must_use]
    pub const fn with_max_per_domain(mut self, n: usize) -> Self {
        self.max_per_domain = if n == 0 { 1 } else { n };
        self
    }

    /// With a different bound in all (at least 1).
    #[must_use]
    pub const fn with_max_total(mut self, n: usize) -> Self {
        self.max_total = if n == 0 { 1 } else { n };
        self
    }
}

impl Default for CookieLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// What else keeps something of a site's, and forgets it when the site's cookies are cleared:
/// the native fetcher, its TLS sessions and connections.
pub(crate) trait SiteData: Send + Sync {
    /// The data of `host` (as [`CookieUrl::host`] writes it) was cleared; of every host, for
    /// `None`.
    fn forget(&self, host: Option<&str>);
}

/// An in-memory cookie jar. See the module documentation. Clones share the store.
#[derive(Clone)]
pub struct CookieJar {
    store: Arc<Mutex<Store>>,
    /// Told when cookies are cleared.
    attached: Arc<Mutex<Vec<Weak<dyn SiteData>>>>,
    clock: CookieClock,
    limits: CookieLimits,
}

impl fmt::Debug for CookieJar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CookieJar")
            .field("cookies", &lock(&self.store).cookies.len())
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl Default for CookieJar {
    /// An empty jar on the system clock with the default limits.
    fn default() -> Self {
        Self::new(system_clock())
    }
}

/// A stored cookie and what eviction needs.
struct Stored {
    cookie: Cookie,
    /// When a request last carried it (or it was stored).
    last_access: u64,
    /// Order of first storage: the tie-breaker, oldest first.
    seq: u64,
}

/// The cookies, in order of first storage (a replacement keeps its place). Changed only by
/// [`Store::apply`].
#[derive(Default)]
struct Store {
    cookies: Vec<Stored>,
    next_seq: u64,
}

/// A change to the store.
enum Move<'a> {
    /// Drop what has expired at this time.
    Expire(u64),
    /// Store a parsed cookie set from `from` at `now` (an expired one deletes its match).
    Set {
        cookie: Cookie,
        from: &'a CookieUrl,
        now: u64,
    },
    /// Mark the cookies at these indices used at this time.
    Touch(&'a [usize], u64),
    /// Drop the cookies that go to this host.
    ClearHost(&'a str),
    /// Drop everything.
    Clear,
}

fn lock(store: &Mutex<Store>) -> MutexGuard<'_, Store> {
    store.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Store {
    /// The one place the store changes. Returns how many cookies left it, or why a cookie was
    /// refused.
    fn apply(&mut self, change: Move<'_>, limits: &CookieLimits) -> Result<usize, SetCookieError> {
        let before = self.cookies.len();
        match change {
            Move::Expire(now) => self.cookies.retain(|s| !s.cookie.is_expired(now)),
            Move::Set { cookie, from, now } => {
                if self
                    .cookies
                    .iter()
                    .any(|s| cookie.shadows_secure(from, &s.cookie))
                {
                    return Err(SetCookieError::ShadowsSecure);
                }
                let old = self
                    .cookies
                    .iter()
                    .position(|s| s.cookie.same_identity(&cookie));
                match (old, cookie.is_expired(now)) {
                    (Some(i), true) => {
                        self.cookies.remove(i);
                    }
                    (None, true) => {}
                    (Some(i), false) => {
                        let slot = &mut self.cookies[i];
                        slot.cookie = cookie.replacing(&slot.cookie);
                        slot.last_access = now;
                    }
                    (None, false) => {
                        let domain = cookie.domain_value().to_owned();
                        self.cookies.push(Stored {
                            cookie,
                            last_access: now,
                            seq: self.next_seq,
                        });
                        self.next_seq += 1;
                        self.evict(&domain, limits);
                    }
                }
            }
            Move::Touch(indices, now) => {
                for &i in indices {
                    if let Some(s) = self.cookies.get_mut(i) {
                        s.last_access = now;
                    }
                }
            }
            Move::ClearHost(host) => self.cookies.retain(|s| !s.cookie.applies_to_host(host)),
            Move::Clear => self.cookies.clear(),
        }
        Ok(before.saturating_sub(self.cookies.len()))
    }

    /// Brings `domain` and the whole store back within the limits, least recently used first.
    fn evict(&mut self, domain: &str, limits: &CookieLimits) {
        loop {
            let of_domain = self
                .cookies
                .iter()
                .filter(|s| s.cookie.domain_value() == domain)
                .count();
            let victim = if of_domain > limits.max_per_domain {
                self.least_recent(|s| s.cookie.domain_value() == domain)
            } else if self.cookies.len() > limits.max_total {
                self.least_recent(|_| true)
            } else {
                return;
            };
            match victim {
                Some(i) => {
                    self.cookies.remove(i);
                }
                None => return,
            }
        }
    }

    fn least_recent(&self, pick: impl Fn(&Stored) -> bool) -> Option<usize> {
        self.cookies
            .iter()
            .enumerate()
            .filter(|(_, s)| pick(s))
            .min_by_key(|(_, s)| (s.last_access, s.seq))
            .map(|(i, _)| i)
    }
}

impl CookieJar {
    /// An empty jar reading `clock`, with the default limits.
    pub fn new(clock: CookieClock) -> Self {
        Self {
            store: Arc::new(Mutex::new(Store::default())),
            attached: Arc::default(),
            clock,
            limits: CookieLimits::DEFAULT,
        }
    }

    /// The same jar with `limits` (set it before sharing the jar: clones made earlier keep
    /// theirs).
    #[must_use]
    pub fn with_limits(mut self, limits: CookieLimits) -> Self {
        self.limits = limits;
        self
    }

    /// The bounds.
    pub fn limits(&self) -> CookieLimits {
        self.limits
    }

    /// Now, by the jar's clock (seconds since the Unix epoch): the time anything moving
    /// cookies in or out of it reads, so there is one clock.
    pub fn now(&self) -> u64 {
        (self.clock)()
    }

    /// The store, with what has expired by now removed, and now.
    fn read(&self) -> (MutexGuard<'_, Store>, u64) {
        let now = (self.clock)();
        let mut store = lock(&self.store);
        let _ = store.apply(Move::Expire(now), &self.limits);
        (store, now)
    }

    /// Stores what one `Set-Cookie` value received from `url` sets: a new cookie, a
    /// replacement of the one with the same name, domain and path (keeping its creation
    /// time), or, for an expired cookie, the removal of that one. A refused cookie changes
    /// nothing and says why.
    pub fn store(&self, url: &CookieUrl, set_cookie: &str) -> Result<(), SetCookieError> {
        let (mut store, now) = self.read();
        let cookie = Cookie::parse(set_cookie, url, now)?;
        store
            .apply(
                Move::Set {
                    cookie,
                    from: url,
                    now,
                },
                &self.limits,
            )
            .map(|_| ())
    }

    /// Stores every `Set-Cookie` header in `headers` (names in any case), received from `url`;
    /// returns the refusals.
    pub fn store_response(
        &self,
        url: &CookieUrl,
        headers: &[(String, String)],
    ) -> Vec<SetCookieError> {
        headers
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
            .filter_map(|(_, value)| self.store(url, value).err())
            .collect()
    }

    /// The cookies a request to `url` of kind `site` carries, in `Cookie` header order, each
    /// marked used.
    pub fn for_request(&self, url: &CookieUrl, site: SiteContext) -> Vec<Cookie> {
        let (mut store, now) = self.read();
        let indices: Vec<usize> = store
            .cookies
            .iter()
            .enumerate()
            .filter(|(_, s)| s.cookie.matches(url, site, now))
            .map(|(i, _)| i)
            .collect();
        let _ = store.apply(Move::Touch(&indices, now), &self.limits);
        let mut matched: Vec<&Cookie> = indices.iter().map(|&i| &store.cookies[i].cookie).collect();
        sort_for_header(&mut matched);
        matched.into_iter().cloned().collect()
    }

    /// The `Cookie` header value for a request to `url` of kind `site`, if any cookie goes.
    pub fn header(&self, url: &CookieUrl, site: SiteContext) -> Option<String> {
        let cookies = self.for_request(url, site);
        cookie_header(&cookies.iter().collect::<Vec<_>>())
    }

    /// Every live cookie that goes to `host` on some request, whatever its path, `Secure` or
    /// `SameSite`, in storage order, without marking any used: what devtools list.
    pub fn cookies_for_host(&self, host: &str) -> Vec<Cookie> {
        let (store, _) = self.read();
        store
            .cookies
            .iter()
            .filter(|s| s.cookie.applies_to_host(host))
            .map(|s| s.cookie.clone())
            .collect()
    }

    /// How many live cookies the jar holds.
    pub fn len(&self) -> usize {
        self.read().0.cookies.len()
    }

    /// Whether it holds no live cookie.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// From now on, clearing a site's cookies clears what `data` keeps for it.
    pub(crate) fn attach(&self, data: Weak<dyn SiteData>) {
        let mut attached = self.attached();
        attached.retain(|other| other.strong_count() > 0 && !other.ptr_eq(&data));
        attached.push(data);
    }

    fn attached(&self) -> MutexGuard<'_, Vec<Weak<dyn SiteData>>> {
        self.attached.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Clears the rest of `host`'s data, its cookies being gone: a request made in between
    /// carries none of them, and what it leaves goes here.
    fn forget_rest(&self, host: Option<&str>) {
        let attached: Vec<_> = self.attached().iter().filter_map(Weak::upgrade).collect();
        for data in attached {
            data.forget(host);
        }
    }

    /// Removes every cookie, and what the fetchers applying this jar keep: their TLS sessions
    /// and open connections.
    pub fn clear(&self) {
        let _ = lock(&self.store).apply(Move::Clear, &self.limits);
        self.forget_rest(None);
    }

    /// Removes every cookie that goes to `origin`'s host (`https://host[:port]`): its
    /// host-only cookies and the domain cookies covering it. Cookies are not separated by
    /// scheme or port, so neither is this. What the fetchers applying this jar keep for the
    /// host (TLS sessions, open connections) goes too. Returns how many cookies went, or
    /// `None` when `origin` is not an `http(s)` origin.
    pub fn clear_origin(&self, origin: &str) -> Option<usize> {
        let url = CookieUrl::parse(origin).ok()?;
        let cleared = {
            let (mut store, _) = self.read();
            store.apply(Move::ClearHost(url.host()), &self.limits)
        };
        self.forget_rest(Some(url.host()));
        cleared.ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    const T0: u64 = 1_800_000_000;

    struct Clock(Arc<AtomicU64>);

    impl Clock {
        fn set(&self, t: u64) {
            self.0.store(t, Ordering::SeqCst);
        }
    }

    fn jar() -> (CookieJar, Clock) {
        let now = Arc::new(AtomicU64::new(T0));
        let read = now.clone();
        (
            CookieJar::new(Arc::new(move || read.load(Ordering::SeqCst))),
            Clock(now),
        )
    }

    fn url(u: &str) -> CookieUrl {
        CookieUrl::parse(u).unwrap()
    }

    fn header(jar: &CookieJar, u: &str) -> Option<String> {
        jar.header(&url(u), SiteContext::SameSite)
    }

    #[test]
    fn a_cookie_is_stored_replaced_and_deleted() {
        let (jar, clock) = jar();
        let from = url("https://e.com/");
        jar.store(&from, "a=1").unwrap();
        clock.set(T0 + 5);
        jar.store(&from, "a=2; HttpOnly").unwrap();
        assert_eq!(jar.len(), 1);
        let c = &jar.cookies_for_host("e.com")[0];
        assert_eq!((c.value(), c.is_http_only(), c.creation()), ("2", true, T0));
        assert_eq!(header(&jar, "https://e.com/"), Some("a=2".into()));

        jar.store(&from, "a=gone; Max-Age=0").unwrap();
        assert_eq!(header(&jar, "https://e.com/"), None);
        jar.store(&from, "b=1").unwrap();
        jar.store(&from, "b=x; Expires=Thu, 01 Jan 1970 00:00:00 GMT")
            .unwrap();
        assert!(jar.is_empty());
        // An expired cookie with nothing to delete is not stored.
        jar.store(&from, "c=1; Max-Age=0").unwrap();
        assert!(jar.is_empty());
    }

    #[test]
    fn expiry_is_decided_when_the_jar_is_read() {
        let (jar, clock) = jar();
        jar.store(&url("https://e.com/"), "s=1; Max-Age=60")
            .unwrap();
        jar.store(&url("https://e.com/"), "keep=1").unwrap();
        clock.set(T0 + 59);
        assert_eq!(header(&jar, "https://e.com/"), Some("s=1; keep=1".into()));
        clock.set(T0 + 60);
        assert_eq!(header(&jar, "https://e.com/"), Some("keep=1".into()));
        assert_eq!(jar.len(), 1, "the expired cookie is gone from the store");
        // The clock going back does not bring it back.
        clock.set(T0);
        assert_eq!(header(&jar, "https://e.com/"), Some("keep=1".into()));
    }

    #[test]
    fn refusals_change_nothing_and_say_why() {
        let (jar, _) = jar();
        let plain = url("http://e.com/");
        assert_eq!(
            jar.store(&plain, "a=1; Secure"),
            Err(SetCookieError::SecureFromInsecure)
        );
        jar.store(&url("https://e.com/"), "id=1; Secure").unwrap();
        assert_eq!(
            jar.store(&plain, "id=2"),
            Err(SetCookieError::ShadowsSecure)
        );
        assert_eq!(
            jar.cookies_for_host("e.com")[0].value(),
            "1",
            "the secure cookie is untouched"
        );
        let refused = jar.store_response(
            &url("https://e.com/"),
            &[
                ("Set-Cookie".into(), "x=1; Domain=other.com".into()),
                ("content-type".into(), "text/plain".into()),
                ("set-cookie".into(), "y=1".into()),
            ],
        );
        assert_eq!(
            refused,
            vec![SetCookieError::DomainMismatch("other.com".into())]
        );
        assert_eq!(jar.len(), 2);
    }

    #[test]
    fn two_hosts_never_see_each_others_cookies() {
        let (jar, _) = jar();
        jar.store(&url("https://a.example/"), "a=1").unwrap();
        jar.store(&url("https://b.example/"), "b=1").unwrap();
        jar.store(&url("http://127.0.0.1:3000/"), "ip=1").unwrap();
        jar.store(&url("http://localhost:3000/"), "local=1")
            .unwrap();
        assert_eq!(header(&jar, "https://a.example/"), Some("a=1".into()));
        assert_eq!(header(&jar, "https://b.example/"), Some("b=1".into()));
        assert_eq!(header(&jar, "http://127.0.0.1:4000/"), Some("ip=1".into()));
        assert_eq!(header(&jar, "http://localhost/"), Some("local=1".into()));
        assert_eq!(header(&jar, "https://c.example/"), None);
        assert_eq!(header(&jar, "https://x.a.example/"), None, "host-only");
        assert_eq!(
            jar.cookies_for_host("a.example")
                .iter()
                .map(|c| c.name().to_owned())
                .collect::<Vec<_>>(),
            ["a"]
        );
    }

    #[test]
    fn the_request_kind_and_url_pick_the_cookies_in_header_order() {
        let (jar, clock) = jar();
        let from = url("https://e.com/a/b");
        jar.store(&from, "root=1; Path=/; SameSite=Strict").unwrap();
        clock.set(T0 + 1);
        jar.store(&from, "deep=1; Path=/a; SameSite=None; Secure")
            .unwrap();
        jar.store(&from, "lax=1; Path=/").unwrap();
        let to = url("https://e.com/a/x");
        let names = |site| {
            jar.for_request(&to, site)
                .iter()
                .map(|c| c.name().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(SiteContext::SameSite), ["deep", "root", "lax"]);
        assert_eq!(names(SiteContext::CrossSiteNavigation), ["deep", "lax"]);
        assert_eq!(names(SiteContext::CrossSite), ["deep"]);
        assert_eq!(
            header(&jar, "http://e.com/a/x"),
            Some("root=1; lax=1".into()),
            "no secure cookie over plain http"
        );
    }

    #[test]
    fn limits_evict_the_least_recently_used() {
        let (jar, clock) = jar();
        let jar = jar.with_limits(
            CookieLimits::DEFAULT
                .with_max_per_domain(3)
                .with_max_total(5),
        );
        let a = url("https://a.example/");
        for (i, name) in ["a1", "a2", "a3"].iter().enumerate() {
            clock.set(T0 + i as u64);
            jar.store(&a, &format!("{name}=1")).unwrap();
        }
        // A request uses all three; then `a1` alone is used again, so `a2` is the oldest use.
        clock.set(T0 + 10);
        assert!(header(&jar, "https://a.example/").is_some());
        clock.set(T0 + 11);
        jar.store(&a, "a1=again").unwrap();
        clock.set(T0 + 12);
        jar.store(&a, "a4=1").unwrap();
        let names = |host: &str| {
            jar.cookies_for_host(host)
                .iter()
                .map(|c| c.name().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names("a.example"),
            ["a1", "a3", "a4"],
            "a2 left: the least recent"
        );

        // The total bound evicts across domains.
        let b = url("https://b.example/");
        clock.set(T0 + 13);
        jar.store(&b, "b1=1").unwrap();
        jar.store(&b, "b2=1").unwrap();
        assert_eq!(jar.len(), 5);
        clock.set(T0 + 14);
        jar.store(&b, "b3=1").unwrap();
        assert_eq!(jar.len(), 5);
        assert_eq!(
            names("a.example"),
            ["a1", "a4"],
            "a3: used least recently of all"
        );
        assert_eq!(names("b.example"), ["b1", "b2", "b3"]);
    }

    #[test]
    fn clearing_everything_or_one_origin() {
        let (jar, _) = jar();
        jar.store(&url("https://www.e.com/"), "wide=1; Domain=e.com")
            .unwrap();
        jar.store(&url("https://www.e.com/"), "own=1").unwrap();
        jar.store(&url("https://other.e.com/"), "sibling=1")
            .unwrap();
        jar.store(&url("https://f.com/"), "f=1").unwrap();
        assert_eq!(jar.clear_origin("https://www.e.com:8443"), Some(2));
        assert_eq!(
            header(&jar, "https://other.e.com/"),
            Some("sibling=1".into())
        );
        assert_eq!(header(&jar, "https://f.com/"), Some("f=1".into()));
        assert_eq!(jar.clear_origin("not an origin"), None);
        jar.clear();
        assert!(jar.is_empty());
    }

    #[test]
    fn clones_share_the_store_across_threads() {
        let (jar, _) = jar();
        let other = jar.clone();
        std::thread::spawn(move || {
            other.store(&url("https://e.com/"), "t=1").unwrap();
        })
        .join()
        .unwrap();
        assert_eq!(header(&jar, "https://e.com/"), Some("t=1".into()));
    }
}
