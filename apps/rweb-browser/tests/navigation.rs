//! Where a navigation ends and who started it, over real HTTP through the browser's network
//! thread and its cookie jar.
//!
//! - A same-origin redirect the network thread follows ends the navigation at the redirect's
//!   target: the route values, the address, the history entry and the base links resolve
//!   against all come from where it ended, not from what was requested.
//! - A navigation the user started (typed, reloaded) is same-site and carries the site's
//!   `SameSite=Strict` cookies; a link on another site's page is a cross-site top-level
//!   navigation and carries only `Lax` and `None` ones.

mod sites;

use std::rc::Rc;

use rweb_browser::embedder::BrowserEmbedder;
use rweb_browser::net::ThreadedFetcher;
use rweb_browser::tab::{BrowserTab, LoadState, Nav, PageView};
use rweb_runtime::RuntimeLimits;
use rweb_runtime::cookies::CookieJar;
use rweb_runtime::native::NativeConfig;
use rweb_runtime::tab::PageOutput;
use sites::{Reply, Site, block_on};

fn tab(jar: &CookieJar) -> BrowserTab {
    let fetcher = ThreadedFetcher::native(NativeConfig::default(), jar.clone()).unwrap();
    let runtime = rweb_browser::runtime(
        Rc::new(fetcher),
        Rc::new(BrowserEmbedder::new()),
        RuntimeLimits::DEFAULT,
        None,
    );
    BrowserTab::new(Rc::new(runtime))
}

fn step(tab: &mut BrowserTab, f: impl FnOnce(&mut BrowserTab) -> Option<Nav>) {
    let nav = f(tab).expect("a navigation");
    let result = block_on(nav.future);
    assert!(tab.finished(nav.generation, result).taken());
    let state = tab.load_state();
    assert!(matches!(state, LoadState::Ready { .. }), "{state:?}");
}

fn title(tab: &mut BrowserTab) -> String {
    match tab.render() {
        PageView::Page {
            output: PageOutput::Document(d),
            banner: None,
            ..
        } => d.title.unwrap_or_default(),
        other => panic!("not a clean document page: {other:?}"),
    }
}

#[test]
fn a_followed_redirect_ends_the_navigation_where_it_went() {
    let site = Site::start("127.0.0.1");
    site.answer("/login", Reply::redirect(303, "/orders/7"));
    site.answer(
        "/orders/7",
        Reply::frames(sites::order_page("/orders/{id}", "8")),
    );
    site.answer(
        "/orders/8",
        Reply::frames(sites::order_page("/orders/{id}", "9")),
    );
    let mut tab = tab(&CookieJar::default());

    step(&mut tab, |t| t.submit(&site.url("/login")));
    // The route value comes from where the redirect went.
    assert_eq!(title(&mut tab), "Order 7");
    // So do the address and the history entry.
    let address = tab.address().unwrap().clone();
    assert_eq!(address.url(), site.url("/orders/7"));
    assert_eq!(tab.history().entries().len(), 1);
    assert_eq!(tab.history().current().unwrap().address, address);
    // And the base a relative link resolves against.
    step(&mut tab, |t| t.follow_link("8").ok());
    assert_eq!(title(&mut tab), "Order 8");
    let paths: Vec<_> = site.seen().iter().map(|s| s.target.clone()).collect();
    assert_eq!(paths, ["/login", "/orders/7", "/orders/8"]);
    // Reload asks for where the page is, not for the redirect.
    step(&mut tab, |t| t.back());
    step(&mut tab, |t| t.reload());
    assert_eq!(title(&mut tab), "Order 7");
    assert_eq!(site.seen().last().unwrap().target, "/orders/7");
}

#[test]
fn a_link_on_another_sites_page_withholds_strict_cookies() {
    // Two sites: the same machine by two names.
    let app = Site::start("127.0.0.1");
    let other = Site::start("localhost");
    other.route("/visit", |_| {
        Reply::frames(sites::document("/visit", "Visit", &[]))
            .set_cookie("strict=1; SameSite=Strict; Path=/")
            .set_cookie("lax=1; SameSite=Lax; Path=/")
    });
    other.answer(
        "/landing",
        Reply::frames(sites::document("/landing", "Landing", &[])),
    );
    let landing = other.url("/landing");
    app.answer(
        "/",
        Reply::frames(sites::document("/", "App", &[landing.as_str(), "/self"])),
    );
    app.answer(
        "/self",
        Reply::frames(sites::document("/self", "Self", &[])),
    );
    let jar = CookieJar::default();
    let mut tab = tab(&jar);

    // Typed by the user: same-site.
    step(&mut tab, |t| t.submit(&other.url("/visit")));
    step(&mut tab, |t| t.submit(&landing));
    let typed = other.seen_at("/landing").pop().unwrap();
    assert!(
        typed.has_cookie("strict") && typed.has_cookie("lax"),
        "{typed:?}"
    );
    step(&mut tab, |t| t.reload());
    let reloaded = other.seen_at("/landing").pop().unwrap();
    assert!(reloaded.has_cookie("strict"), "{reloaded:?}");

    // A link on the app's page to the other site: a cross-site navigation.
    step(&mut tab, |t| t.submit(&app.url("/")));
    step(&mut tab, |t| t.follow_link(&landing).ok());
    assert_eq!(title(&mut tab), "Landing");
    let linked = other.seen_at("/landing").pop().unwrap();
    assert!(linked.has_cookie("lax"), "{linked:?}");
    assert!(!linked.has_cookie("strict"), "{linked:?}");

    // Back to the app and a link on its own site: same-site again for that site.
    step(&mut tab, |t| t.back());
    step(&mut tab, |t| t.follow_link("/self").ok());
    assert_eq!(title(&mut tab), "Self");
    // Back and forward are the user's, and so is a typed address: same-site again.
    step(&mut tab, |t| t.back());
    step(&mut tab, |t| t.forward());
    assert_eq!(title(&mut tab), "Self");
    step(&mut tab, |t| t.submit(&landing));
    assert!(
        other
            .seen_at("/landing")
            .pop()
            .unwrap()
            .has_cookie("strict")
    );
}
