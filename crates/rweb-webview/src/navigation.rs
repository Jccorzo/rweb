//! The navigation rule: what a web surface does with a navigation it is about to make. Every
//! backend's navigation handler answers through [`judge_navigation`].
//!
//! - The load the browser asked for (`by_browser`) goes ahead: the browser decided it through
//!   the policy before asking.
//! - A top-frame navigation to a known Rust origin is cancelled and handed back to the Rust
//!   engine with the cookie context of its start (the sign-in callback case), in every mode.
//! - Any other top-frame navigation is judged by the policy as a
//!   [`RequestKind::SurfaceNavigation`]: it goes ahead, is handed back (a Rust-only address),
//!   is opened in the system browser, or is blocked with a reason.
//! - A frame inside the page is the page's business, as in any browser, except that a
//!   Rust-only address is never loaded in one in a restricted mode.
//!
//! A navigation whose frame the backend cannot tell is judged as a top-frame one, so the rule
//! fails closed.

use rweb_protocol::cookie::SiteContext;
use rweb_protocol::url::parse_url;

use crate::origins::KnownRustOrigins;
use crate::policy::{
    BlockReason, Decision, FallbackRequest, Initiator, RequestKind, WebFallbackPolicy,
};
use crate::surface::{Frame, NavigationRequest, NavigationResponse};

/// What a surface does with a navigation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavigationVerdict {
    /// Let the surface go there.
    Proceed,
    /// Cancel it and give the address to the Rust engine.
    HandBack {
        /// The address (as parsed: the fragment dropped).
        url: String,
        /// The cookie context of the request the Rust engine makes.
        site: SiteContext,
    },
    /// Cancel it and open the address in the system browser.
    OpenExternally {
        /// The address.
        url: String,
    },
    /// Cancel it; the tab shows why.
    Block {
        /// The address, as the surface gave it.
        url: String,
        /// Why.
        reason: BlockReason,
    },
    /// Cancel this frame's load only; the page stays.
    RefuseFrame {
        /// Why.
        reason: BlockReason,
    },
}

impl NavigationVerdict {
    /// The answer for the platform: allow only [`NavigationVerdict::Proceed`].
    pub fn response(&self) -> NavigationResponse {
        match self {
            Self::Proceed => NavigationResponse::Allow,
            _ => NavigationResponse::Cancel,
        }
    }
}

/// The verdict on `request` under `policy`, given the `known` Rust origins. See the module
/// documentation.
pub fn judge_navigation(
    policy: &WebFallbackPolicy,
    known: &KnownRustOrigins,
    request: &NavigationRequest,
) -> NavigationVerdict {
    let parsed = parse_url(&request.url);
    if request.frame == Frame::Sub {
        return match parsed {
            Ok(url) if policy.is_rust_only(&url) => NavigationVerdict::RefuseFrame {
                reason: BlockReason::UnexpectedHtmlDowngrade,
            },
            _ => NavigationVerdict::Proceed,
        };
    }
    if request.by_browser {
        return NavigationVerdict::Proceed;
    }
    let initiator = request
        .from
        .as_deref()
        .map_or(Initiator::Unknown, Initiator::Page);
    if let Ok(url) = &parsed
        && known.contains(url)
    {
        return NavigationVerdict::HandBack {
            url: url.to_string(),
            site: initiator.site_context(url),
        };
    }
    let decision = policy.decide(&FallbackRequest {
        url: &request.url,
        kind: RequestKind::SurfaceNavigation,
        initiator,
    });
    match decision {
        Decision::ShowInWebSurface => NavigationVerdict::Proceed,
        Decision::RustEngine { site } => NavigationVerdict::HandBack {
            url: parsed.map_or_else(|_| request.url.clone(), |u| u.to_string()),
            site,
        },
        Decision::OpenExternally => NavigationVerdict::OpenExternally {
            url: request.url.clone(),
        },
        Decision::Blocked(reason) => NavigationVerdict::Block {
            url: request.url.clone(),
            reason,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::origins::Origin;
    use crate::policy::{UnlistedHtml, WebFallbackMode};
    use crate::surface::SurfaceGeneration;

    fn nav(url: &str, frame: Frame, from: Option<&str>) -> NavigationRequest {
        NavigationRequest {
            generation: SurfaceGeneration::new(1),
            url: url.into(),
            frame,
            by_browser: false,
            from: from.map(str::to_owned),
        }
    }

    fn top(url: &str) -> NavigationRequest {
        nav(url, Frame::Top, Some("https://accounts.idp.example/signin"))
    }

    fn zero_trust(unlisted: UnlistedHtml) -> WebFallbackPolicy {
        WebFallbackPolicy::new(
            WebFallbackMode::EnterpriseZeroTrust {
                strict_rust_only_hosts: vec!["*.corp.internal".into()],
                allowed_html_hosts: vec!["accounts.idp.example".into()],
                unlisted,
            },
            ["https://app.example"],
        )
        .unwrap()
    }

    #[test]
    fn a_callback_to_a_known_rust_origin_is_handed_back() {
        let unrestricted = WebFallbackPolicy::unrestricted();
        let mut known = KnownRustOrigins::new(&unrestricted);
        let callback = top("https://app.example/auth/callback?code=ok#x");
        assert_eq!(
            judge_navigation(&unrestricted, &known, &callback),
            NavigationVerdict::Proceed
        );
        known.note_served_frames(&Origin::parse("https://app.example").unwrap());
        let verdict = judge_navigation(&unrestricted, &known, &callback);
        assert_eq!(
            verdict,
            NavigationVerdict::HandBack {
                url: "https://app.example/auth/callback?code=ok".into(),
                site: SiteContext::CrossSiteNavigation,
            }
        );
        assert_eq!(verdict.response(), NavigationResponse::Cancel);
        // From a page on the same site, the request is same-site.
        let same = nav(
            "https://app.example/next",
            Frame::Top,
            Some("https://app.example/legacy"),
        );
        assert_eq!(
            judge_navigation(&unrestricted, &known, &same),
            NavigationVerdict::HandBack {
                url: "https://app.example/next".into(),
                site: SiteContext::SameSite,
            }
        );
        // Listed by the policy: known from the start, in the restricted modes too.
        let policy = zero_trust(UnlistedHtml::Block);
        let known = KnownRustOrigins::new(&policy);
        assert!(matches!(
            judge_navigation(&policy, &known, &callback),
            NavigationVerdict::HandBack { .. }
        ));
        // A strict host is not an origin in the set, but is Rust-only: handed back too.
        assert_eq!(
            judge_navigation(&policy, &known, &top("https://tools.corp.internal/x")),
            NavigationVerdict::HandBack {
                url: "https://tools.corp.internal/x".into(),
                site: SiteContext::CrossSiteNavigation,
            }
        );
    }

    #[test]
    fn other_origins_go_ahead_when_unrestricted_and_by_the_allow_list_otherwise() {
        let unrestricted = WebFallbackPolicy::unrestricted();
        let known = KnownRustOrigins::new(&unrestricted);
        for url in ["https://anywhere.example/", "http://localhost:9/"] {
            assert_eq!(
                judge_navigation(&unrestricted, &known, &top(url)),
                NavigationVerdict::Proceed,
                "{url}"
            );
        }
        let policy = zero_trust(UnlistedHtml::Block);
        let known = KnownRustOrigins::new(&policy);
        assert_eq!(
            judge_navigation(&policy, &known, &top("https://accounts.idp.example/mfa")),
            NavigationVerdict::Proceed
        );
        assert_eq!(
            judge_navigation(&policy, &known, &top("https://anywhere.example/")),
            NavigationVerdict::Block {
                url: "https://anywhere.example/".into(),
                reason: BlockReason::HostNotAllowed,
            }
        );
        let policy = zero_trust(UnlistedHtml::OpenExternally);
        assert_eq!(
            judge_navigation(&policy, &known, &top("https://anywhere.example/")),
            NavigationVerdict::OpenExternally {
                url: "https://anywhere.example/".into()
            }
        );
    }

    #[test]
    fn other_schemes_are_never_shown() {
        for policy in [
            WebFallbackPolicy::unrestricted(),
            zero_trust(UnlistedHtml::OpenExternally),
        ] {
            let known = KnownRustOrigins::new(&policy);
            for (url, reason) in [
                ("javascript:alert(1)", BlockReason::UnsupportedScheme),
                ("file:///etc/passwd", BlockReason::UnsupportedScheme),
                ("data:text/html,<p>x", BlockReason::UnsupportedScheme),
                ("about:blank", BlockReason::UnsupportedScheme),
                ("http://plain.example/", BlockReason::InsecureScheme),
                ("https://u@app.example/", BlockReason::MalformedUrl),
            ] {
                for frame in [Frame::Top, Frame::Unknown] {
                    let verdict = judge_navigation(&policy, &known, &nav(url, frame, None));
                    assert_eq!(
                        verdict,
                        NavigationVerdict::Block {
                            url: url.into(),
                            reason
                        },
                        "{url} {frame:?}"
                    );
                    assert_eq!(verdict.response(), NavigationResponse::Cancel);
                }
            }
        }
    }

    #[test]
    fn the_browsers_own_load_goes_ahead() {
        let policy = WebFallbackPolicy::unrestricted();
        let mut known = KnownRustOrigins::new(&policy);
        known.note_served_frames(&Origin::parse("https://app.example").unwrap());
        let mut own = top("https://app.example/legacy-docs");
        assert!(matches!(
            judge_navigation(&policy, &known, &own),
            NavigationVerdict::HandBack { .. }
        ));
        own.by_browser = true;
        assert_eq!(
            judge_navigation(&policy, &known, &own),
            NavigationVerdict::Proceed
        );
        assert_eq!(
            NavigationVerdict::Proceed.response(),
            NavigationResponse::Allow
        );
    }

    #[test]
    fn frames_inside_a_page_are_the_pages_business_but_never_rust_only() {
        let policy = zero_trust(UnlistedHtml::Block);
        let mut known = KnownRustOrigins::new(&policy);
        known.note_served_frames(&Origin::parse("https://learned.example").unwrap());
        for url in [
            "https://widgets.other.example/frame",
            "about:blank",
            "https://learned.example/embed",
        ] {
            assert_eq!(
                judge_navigation(&policy, &known, &nav(url, Frame::Sub, None)),
                NavigationVerdict::Proceed,
                "{url}"
            );
        }
        for url in ["https://tools.corp.internal/", "https://app.example/"] {
            let verdict = judge_navigation(&policy, &known, &nav(url, Frame::Sub, None));
            assert_eq!(
                verdict,
                NavigationVerdict::RefuseFrame {
                    reason: BlockReason::UnexpectedHtmlDowngrade
                },
                "{url}"
            );
            assert_eq!(verdict.response(), NavigationResponse::Cancel);
        }
        // A frame the backend cannot place is judged as the top frame.
        assert!(matches!(
            judge_navigation(
                &policy,
                &known,
                &nav("https://widgets.other.example/frame", Frame::Unknown, None)
            ),
            NavigationVerdict::Block { .. }
        ));
    }
}
