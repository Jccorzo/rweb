//! Origins known to serve rweb frames: where a web surface hands a navigation back to the
//! Rust engine (the sign-in callback case).
//!
//! [`KnownRustOrigins`] is one set with two ways in and one query:
//!
//! - the origins the policy lists ([`WebFallbackPolicy::native_origins`], the primary origin
//!   among them), present from the start and never evicted;
//! - [`KnownRustOrigins::note_served_frames`], which the browser calls when an origin has just
//!   served rweb frames. These are bounded: past the cap (by default
//!   [`DEFAULT_LEARNED_CAP`]), the origin noted least recently is forgotten.
//!
//! [`KnownRustOrigins::contains`] is the query. Nothing else adds to the set: a response
//! header, a link or a page cannot.
//!
//! Origins compare as [`Origin`]s: scheme, host and port, with one trailing dot of the host
//! ignored (`https://app.example.` is `https://app.example`), so a trailing dot cannot step
//! around the set or the policy.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use rweb_protocol::url::{ParsedUrl, parse_url};

use crate::policy::WebFallbackPolicy;

/// How many learned origins a [`KnownRustOrigins`] keeps by default.
pub const DEFAULT_LEARNED_CAP: usize = 1024;

/// An origin: `scheme://host[:port]`, lowercase, the default port left out, one trailing dot
/// of the host removed. Made from a [`ParsedUrl`], so it is always one the protocol crate's
/// parser accepts.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Origin {
    text: String,
    /// Where the host starts in `text`.
    host_start: usize,
    /// Where the host ends in `text`.
    host_end: usize,
}

impl Origin {
    /// The origin of `url`.
    pub fn of(url: &ParsedUrl) -> Self {
        let host = url.host_without_dot();
        let host_start = url.scheme.len() + 3;
        let text = match url.port {
            Some(p) => format!("{}://{host}:{p}", url.scheme),
            None => format!("{}://{host}", url.scheme),
        };
        Self {
            host_start,
            host_end: host_start + host.len(),
            text,
        }
    }

    /// Reads an origin (`https://app.example`, `http://localhost:3000`; a trailing `/` is
    /// allowed). Plain `http` is accepted only to loopback, as everywhere in rweb; a path, a
    /// query or anything [`parse_url`] refuses is an error naming why.
    pub fn parse(text: &str) -> Result<Self, String> {
        let url = parse_url(text).map_err(|e| e.to_string())?;
        if url.path != "/" || text.ends_with('?') || text.contains('#') {
            return Err("has a path, a query or a fragment; write the origin alone".into());
        }
        if url.scheme == "http" && !url.is_loopback() {
            return Err("is plain http to a host that is not loopback; use https".into());
        }
        Ok(Self::of(&url))
    }

    /// The host (lowercase, no trailing dot; IPv6 in brackets).
    pub fn host(&self) -> &str {
        &self.text[self.host_start..self.host_end]
    }

    /// `scheme://host[:port]`.
    pub fn as_str(&self) -> &str {
        &self.text
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// The set of known Rust origins. See the module documentation.
#[derive(Clone, Debug)]
pub struct KnownRustOrigins {
    /// From the policy: never evicted.
    listed: HashSet<Origin>,
    /// Learned origin → the tick it was last noted.
    learned: HashMap<Origin, u64>,
    /// Tick → learned origin: the eviction order (oldest first).
    order: BTreeMap<u64, Origin>,
    next_tick: u64,
    cap: usize,
}

impl KnownRustOrigins {
    /// The set for `policy`, keeping up to [`DEFAULT_LEARNED_CAP`] learned origins.
    pub fn new(policy: &WebFallbackPolicy) -> Self {
        Self::with_cap(policy, DEFAULT_LEARNED_CAP)
    }

    /// The set for `policy`, keeping up to `cap` learned origins (at least 1).
    pub fn with_cap(policy: &WebFallbackPolicy, cap: usize) -> Self {
        Self {
            listed: policy.native_origins().iter().cloned().collect(),
            learned: HashMap::new(),
            order: BTreeMap::new(),
            next_tick: 0,
            cap: cap.max(1),
        }
    }

    /// `origin` has just served rweb frames: it is known from now on, as the most recently
    /// noted, until it is the least recently noted of more than the cap. An origin the policy
    /// lists is known already and takes no room.
    pub fn note_served_frames(&mut self, origin: &Origin) {
        if self.listed.contains(origin) {
            return;
        }
        let tick = self.next_tick;
        self.next_tick += 1;
        if let Some(old) = self.learned.insert(origin.clone(), tick) {
            self.order.remove(&old);
        }
        self.order.insert(tick, origin.clone());
        while self.learned.len() > self.cap {
            let Some((_, oldest)) = self.order.pop_first() else {
                break;
            };
            self.learned.remove(&oldest);
        }
    }

    /// Whether `url` is on a known Rust origin.
    pub fn contains(&self, url: &ParsedUrl) -> bool {
        let origin = Origin::of(url);
        self.listed.contains(&origin) || self.learned.contains_key(&origin)
    }

    /// How many origins are known (listed and learned).
    pub fn len(&self) -> usize {
        self.listed.len() + self.learned.len()
    }

    /// Whether no origin is known.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::{UnlistedHtml, WebFallbackMode};

    fn url(s: &str) -> ParsedUrl {
        parse_url(s).unwrap()
    }

    fn origin(s: &str) -> Origin {
        Origin::parse(s).unwrap()
    }

    fn listing(native: &[&str]) -> WebFallbackPolicy {
        WebFallbackPolicy::new(WebFallbackMode::UnrestrictedPublic, native.iter().copied()).unwrap()
    }

    #[test]
    fn origins_read_and_compare_as_scheme_host_and_port() {
        let o = origin("HTTPS://App.Example:443/");
        assert_eq!(
            (o.as_str(), o.host()),
            ("https://app.example", "app.example")
        );
        assert_eq!(
            origin("https://app.example."),
            o,
            "a trailing dot is ignored"
        );
        assert_eq!(Origin::of(&url("https://app.example./a?b")), o);
        assert_ne!(origin("https://app.example:8443"), o);
        assert_ne!(origin("http://localhost"), origin("https://localhost"));
        let v6 = origin("http://[0:0::1]:3000");
        assert_eq!((v6.as_str(), v6.host()), ("http://[::1]:3000", "[::1]"));
        assert_eq!(v6.to_string(), "http://[::1]:3000");
        for bad in [
            "app.example",
            "https://app.example/x",
            "https://app.example?q",
            "https://app.example#f",
            "http://app.example",
            "https://u@app.example",
        ] {
            assert!(Origin::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_the_policy_and_served_frames_make_an_origin_known() {
        let policy = WebFallbackPolicy::new(
            WebFallbackMode::BrandedAppShell {
                primary_rust_origin: "https://app.example".into(),
                allowed_html_hosts: vec!["accounts.idp.example".into()],
                unlisted: UnlistedHtml::Block,
            },
            ["https://api.example"],
        )
        .unwrap();
        let mut known = KnownRustOrigins::new(&policy);
        assert_eq!(known.len(), 2);
        assert!(known.contains(&url("https://app.example/auth/callback?code=1")));
        assert!(known.contains(&url("https://app.example./x")));
        assert!(known.contains(&url("https://api.example/")));
        assert!(!known.contains(&url("https://app.example:8443/")));
        assert!(!known.contains(&url("https://accounts.idp.example/")));
        assert!(!known.contains(&url("https://other.example/")));
        known.note_served_frames(&origin("https://other.example"));
        assert!(known.contains(&url("https://other.example/page")));
        assert!(!known.contains(&url("https://sub.other.example/")));
        assert_eq!(known.len(), 3);
        // Noting a listed origin takes no room.
        known.note_served_frames(&origin("https://app.example"));
        assert_eq!(known.len(), 3);
        assert!(
            !KnownRustOrigins::new(&WebFallbackPolicy::unrestricted())
                .contains(&url("https://app.example/"))
        );
        assert!(KnownRustOrigins::new(&WebFallbackPolicy::unrestricted()).is_empty());
    }

    #[test]
    fn learned_origins_are_capped_and_listed_ones_are_never_evicted() {
        let policy = listing(&["https://listed.example"]);
        let mut known = KnownRustOrigins::with_cap(&policy, 3);
        let o = |i: usize| origin(&format!("https://o{i}.example"));
        for i in 0..3 {
            known.note_served_frames(&o(i));
        }
        assert_eq!(known.len(), 4);
        // Noting o0 again makes it the most recent: o1 goes first.
        known.note_served_frames(&o(0));
        known.note_served_frames(&o(3));
        assert_eq!(known.len(), 4);
        assert!(!known.contains(&url("https://o1.example/")));
        for i in [0, 2, 3] {
            assert!(
                known.contains(&url(&format!("https://o{i}.example/"))),
                "o{i}"
            );
        }
        for i in 4..100 {
            known.note_served_frames(&o(i));
        }
        assert_eq!(known.len(), 4);
        assert!(known.contains(&url("https://listed.example/")));
        for i in 97..100 {
            assert!(
                known.contains(&url(&format!("https://o{i}.example/"))),
                "o{i}"
            );
        }
        assert!(!known.contains(&url("https://o96.example/")));
        // A cap of zero keeps one.
        let mut one = KnownRustOrigins::with_cap(&WebFallbackPolicy::unrestricted(), 0);
        one.note_served_frames(&o(1));
        one.note_served_frames(&o(2));
        assert_eq!(one.len(), 1);
        assert!(one.contains(&url("https://o2.example/")));
        assert_eq!(
            KnownRustOrigins::new(&policy).cap,
            DEFAULT_LEARNED_CAP,
            "the stated default"
        );
    }
}
