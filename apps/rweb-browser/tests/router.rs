//! Which engine shows a page, decided by what the server answers, over real HTTP through the
//! browser's network thread and its cookie jar, with scripted web surfaces.
//!
//! - Frames stay with the Rust engine, and their origin becomes a known Rust origin.
//! - An HTML answer goes through the fallback policy: a web surface (a known Rust origin's own
//!   page gets that origin's cookies, any other none), the system browser (the tab stays where
//!   it was), or a blocked page (the surface is never made).
//! - Any other media type is the error page; without a web view an HTML page says so.
//! - A redirect to another origin is a new navigation there, cross-site, bounded and loop
//!   free.

mod sites;

use std::rc::Rc;

use rweb_browser::history::Engine;
use rweb_browser::tab::PageOutput;
use rweb_browser::tab::{
    BrowserTab, LoadState, MAX_CROSS_ORIGIN_REDIRECTS, NotShown, PageView, Slot,
};
use rweb_browser::trouble::Trouble;
use rweb_browser::urlbar::{Progress, UrlBar};
use rweb_protocol::frame::StreamFlags;
use rweb_protocol::payload::{RouteHeader, ServerError};
use rweb_protocol::url::parse_url;
use rweb_protocol::{CapabilityMask, Frame, FrameEncoder};
use rweb_runtime::tab::TabError;
use rweb_runtime::transport::LocalFuture;
use rweb_webview::scripted::ScriptedFactory;
use rweb_webview::surface::NavigationResponse;
use rweb_webview::{BlockReason, UnlistedHtml, WebFallbackMode};
use sites::{Browser, Reply, Site, visit};

fn title(tab: &mut BrowserTab) -> String {
    match tab.render() {
        PageView::Page {
            output: PageOutput::Document(d),
            ..
        } => d.title.unwrap_or_default(),
        other => panic!("not a document page: {other:?}"),
    }
}

fn page(target: &str, title: &str) -> Reply {
    Reply::frames(sites::document(target, title, &[]))
}

fn app_shell(primary: &str, unlisted: UnlistedHtml) -> WebFallbackMode {
    WebFallbackMode::BrandedAppShell {
        primary_rust_origin: primary.into(),
        allowed_html_hosts: vec!["idp.test".into()],
        unlisted,
    }
}

#[test]
fn frames_stay_with_the_rust_engine_and_make_their_origin_known() {
    let site = Site::start("127.0.0.1");
    site.answer("/", page("/", "Home"));
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let mut tab = b.tab();
    assert_eq!(b.profile.known_origins(), 0);
    let state = visit(&mut tab, |t| t.submit(&site.url("/")));
    assert!(matches!(state, LoadState::Ready { .. }), "{state:?}");
    assert_eq!(tab.engine(), Some(Engine::Rust));
    assert_eq!(title(&mut tab), "Home");
    assert_eq!(b.profile.known_origins(), 1);
    assert!(b.profile.is_known(&parse_url(&site.url("/other")).unwrap()));
    assert_eq!(
        tab.history().current().unwrap().engine(),
        Some(Engine::Rust)
    );
    assert!(factory.surfaces().is_empty());
}

#[test]
fn an_html_answer_opens_a_web_surface_with_only_its_own_origins_cookies() {
    let app = Site::start("127.0.0.1");
    let other = Site::start("localhost");
    app.answer(
        "/",
        page("/", "Home").set_cookie("sid=1; Path=/; HttpOnly; SameSite=Lax"),
    );
    app.answer("/legacy", Reply::html("<p>old</p>"));
    other.answer("/doc", Reply::html("<p>doc</p>").set_cookie("o=1; Path=/"));
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let mut tab = b.tab();

    // An origin not known to serve frames: a surface, with none of the jar's cookies.
    let state = visit(&mut tab, |t| t.submit(&other.url("/doc")));
    assert!(
        matches!(
            state,
            LoadState::Loading {
                progress: Progress::WebPage,
                ..
            }
        ),
        "{state:?}"
    );
    assert_eq!(tab.engine(), Some(Engine::Web));
    let surface = factory.last().expect("a surface");
    let config = surface.config();
    assert_eq!(config.url, other.url("/doc"));
    assert!(config.cookies.is_empty());
    assert!(surface.is_visible(), "the tab is in front");
    // The Rust engine asked once, for frames; the HTML answer's cookie stayed out of the jar.
    let asked = other.seen_at("/doc");
    assert_eq!(asked.len(), 1);
    assert!(asked[0].by_rust_engine());
    assert!(b.jar.cookies_for_host("localhost").is_empty());

    // The surface loads it; the tab follows its events.
    assert_eq!(surface.run_pending(), Some(NavigationResponse::Allow));
    surface.set_title("Docs");
    assert!(tab.serve_web().is_none());
    assert!(matches!(tab.load_state(), LoadState::Ready { .. }));
    assert_eq!(tab.title(), "Docs");
    assert!(matches!(
        tab.render(),
        PageView::Web { url, loading: false, .. } if url == other.url("/doc")
    ));
    assert_eq!(tab.history().current().unwrap().engine(), Some(Engine::Web));

    // A known Rust origin's own HTML page gets that origin's cookies, and only those.
    visit(&mut tab, |t| t.submit(&app.url("/")));
    assert!(surface.is_closed(), "leaving the page closes its surface");
    visit(&mut tab, |t| t.submit(&app.url("/legacy")));
    assert_eq!(factory.surfaces().len(), 2);
    let names: Vec<String> = factory
        .last()
        .unwrap()
        .config()
        .cookies
        .iter()
        .map(|c| c.name.clone())
        .collect();
    assert_eq!(names, ["sid"]);

    // Cookies are kept per host, not per port: another origin on the same host, not known to
    // serve frames, gets none of them for its HTML page.
    let neighbour = Site::start("127.0.0.1");
    neighbour.answer("/doc", Reply::html("<p>next door</p>"));
    visit(&mut tab, |t| t.submit(&neighbour.url("/doc")));
    assert_eq!(factory.surfaces().len(), 3);
    assert!(factory.last().unwrap().config().cookies.is_empty());
}

#[test]
fn html_the_policy_blocks_is_never_shown_and_its_body_never_asked_for() {
    let app = Site::start("127.0.0.1");
    let other = Site::start("localhost");
    app.answer("/", page("/", "Home"));
    app.answer("/old", Reply::html("<p>old</p>"));
    other.answer("/login", Reply::html("<form></form>"));
    let factory = ScriptedFactory::new();
    let b = Browser::new(
        app_shell(&app.origin, UnlistedHtml::Block),
        &[],
        Some(factory.clone()),
        8,
        false,
    );
    let mut tab = b.tab();
    visit(&mut tab, |t| t.submit(&app.url("/")));

    // The app's own origin is Rust only: HTML there is a downgrade.
    let state = visit(&mut tab, |t| t.submit(&app.url("/old")));
    assert_eq!(
        state,
        LoadState::Blocked {
            address: tab.address().unwrap().clone(),
            url: app.url("/old"),
            reason: NotShown::Policy(BlockReason::UnexpectedHtmlDowngrade),
        }
    );
    assert!(matches!(
        tab.render(),
        PageView::Blocked {
            reason: NotShown::Policy(BlockReason::UnexpectedHtmlDowngrade),
            ..
        }
    ));
    assert!(tab.runtime_tab().is_none(), "the runtime tab went");
    // An unlisted host's HTML page is blocked.
    let state = visit(&mut tab, |t| t.submit(&other.url("/login")));
    assert!(
        matches!(
            &state,
            LoadState::Blocked {
                reason: NotShown::Policy(BlockReason::HostNotAllowed),
                ..
            }
        ),
        "{state:?}"
    );
    assert_eq!(UrlBar::of(tab.typing(), &state), UrlBar::Failed);
    // A reload decides again (and is blocked again).
    let state = visit(&mut tab, BrowserTab::reload);
    assert!(matches!(state, LoadState::Blocked { .. }), "{state:?}");

    assert!(factory.surfaces().is_empty(), "no surface was made");
    for (site, path, times) in [(&app, "/old", 1), (&other, "/login", 2)] {
        let asked = site.seen_at(path);
        assert_eq!(asked.len(), times, "{path}");
        assert!(asked.iter().all(sites::Seen::by_rust_engine), "{path}");
    }
}

#[test]
fn a_closed_tab_whose_page_goes_outside_by_now_says_so_and_sends_it_once() {
    let app = Site::start("127.0.0.1");
    let other = Site::start("localhost");
    other.answer("/form", page("/form", "Form"));
    let b = Browser::new(
        app_shell(&app.origin, UnlistedHtml::OpenExternally),
        &[],
        Some(ScriptedFactory::new()),
        8,
        false,
    );
    let mut tab = b.tab();
    visit(&mut tab, |t| t.submit(&other.url("/form")));
    let history = tab.history().without_pages();
    tab.close();
    other.answer("/form", Reply::html("<form></form>"));
    let mut tab = b.tab().with_history(history);
    let state = visit(&mut tab, BrowserTab::reopen);
    let is_out = matches!(
        state,
        LoadState::Blocked {
            reason: NotShown::OpenedExternally,
            ..
        }
    );
    assert!(is_out, "{state:?}");
    assert_eq!(b.opened_outside(), [other.url("/form")]);
    assert_eq!(tab.address().unwrap().url(), other.url("/form"));
}

#[test]
fn html_the_policy_sends_outside_leaves_the_tab_where_it_was() {
    let app = Site::start("127.0.0.1");
    let other = Site::start("localhost");
    let away = other.url("/page");
    app.answer(
        "/",
        Reply::frames(sites::document("/", "Home", &[away.as_str()])),
    );
    other.answer("/", page("/", "Other home"));
    other.answer("/form", Reply::html("<form></form>"));
    let factory = ScriptedFactory::new();
    let b = Browser::new(
        app_shell(&app.origin, UnlistedHtml::OpenExternally),
        &[],
        Some(factory.clone()),
        8,
        false,
    );
    let mut tab = b.tab();
    visit(&mut tab, |t| t.submit(&app.url("/")));

    // A link to an unlisted host goes outside before anything is asked of it.
    let e = tab.follow_link(&away).unwrap_err();
    assert!(e.contains("system browser"), "{e}");
    assert_eq!(b.opened_outside(), [away.as_str()]);
    assert!(other.seen().is_empty());
    assert_eq!(tab.history().entries().len(), 1);
    assert_eq!(title(&mut tab), "Home");

    // An empty tab that was led there on the way out is as empty as before.
    app.answer("/signin", Reply::redirect(302, &other.url("/form")));
    let mut empty = b.tab();
    visit(&mut empty, |t| t.submit(&app.url("/signin")));
    assert_eq!(b.opened_outside(), [other.url("/form")]);
    assert!(empty.is_empty() && empty.asked().is_none());
    assert_eq!(empty.title(), "New tab");
    // So is one that was led to the app's own site first.
    other.answer("/start", Reply::redirect(302, &app.url("/signin")));
    visit(&mut empty, |t| t.submit(&other.url("/start")));
    assert_eq!(b.opened_outside(), [other.url("/form")]);
    assert!(empty.is_empty() && empty.asked().is_none());
    assert_eq!(empty.title(), "New tab");

    // Typed, it is asked for frames, which it serves.
    visit(&mut tab, |t| t.submit(&other.url("/")));
    assert_eq!(title(&mut tab), "Other home");
    // Its HTML page goes outside; the same origin's page stays.
    let state = visit(&mut tab, |t| t.submit(&other.url("/form")));
    assert!(matches!(state, LoadState::Ready { .. }), "{state:?}");
    assert_eq!(b.opened_outside(), [other.url("/form")]);
    assert_eq!(title(&mut tab), "Other home");
    assert_eq!(
        other.seen_at("/").len(),
        1,
        "the page it stayed on was kept, not asked again"
    );
    assert_eq!(tab.history().entries().len(), 2);
    let notice = tab.notice().unwrap();
    assert!(
        notice.starts_with("Opened in the system browser: "),
        "{notice}"
    );

    // One that is asked for frames there, for that origin serves some, is as empty after its HTML went outside.
    let mut empty = b.tab();
    visit(&mut empty, |t| t.submit(&app.url("/signin")));
    assert_eq!(b.opened_outside(), [other.url("/form")]);
    assert!(empty.is_empty() && empty.asked().is_none());

    // From another origin's page (whose runtime tab the navigation closed), the page before
    // is loaded again.
    visit(&mut tab, BrowserTab::back);
    let nav = tab.submit(&other.url("/form")).unwrap();
    assert_eq!(sites::settle(&mut tab, nav), 2);
    assert_eq!(b.opened_outside(), [other.url("/form")]);
    assert_eq!(title(&mut tab), "Home");
    assert_eq!(tab.address().unwrap().url(), app.url("/"));
    assert_eq!(tab.history().entries().len(), 1);
    assert!(factory.surfaces().is_empty());
}

#[test]
fn another_media_type_is_the_error_page() {
    let site = Site::start("127.0.0.1");
    site.answer(
        "/data",
        Reply {
            status: 200,
            headers: vec![("content-type".into(), "application/json".into())],
            body: b"{}".to_vec(),
        },
    );
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let mut tab = b.tab();
    let state = visit(&mut tab, |t| t.submit(&site.url("/data")));
    assert!(
        matches!(
            &state,
            LoadState::Failed { error: TabError::NotFrames { content_type, .. }, .. }
                if content_type == "application/json"
        ),
        "{state:?}"
    );
    assert!(matches!(tab.render(), PageView::Error(_)));
    assert!(factory.surfaces().is_empty());
}

#[test]
fn without_a_web_view_an_html_page_says_this_build_cannot_show_it() {
    let site = Site::start("127.0.0.1");
    site.answer("/doc", Reply::html("<p>doc</p>"));
    let b = Browser::new(
        WebFallbackMode::UnrestrictedPublic,
        &[],
        None::<ScriptedFactory>,
        8,
        false,
    );
    let mut tab = b.tab();
    let state = visit(&mut tab, |t| t.submit(&site.url("/doc")));
    assert!(
        matches!(
            &state,
            LoadState::Blocked {
                reason: NotShown::NoWebView,
                ..
            }
        ),
        "{state:?}"
    );
    assert_eq!(UrlBar::of(tab.typing(), &state), UrlBar::Failed);
    assert!(matches!(tab.slot(), Slot::Blocked { .. }));
    assert_eq!(site.seen_at("/doc").len(), 1);
}

#[test]
fn a_redirect_to_another_origin_goes_there_as_a_cross_site_navigation() {
    let app = Site::start("127.0.0.1");
    let other = Site::start("localhost");
    other.answer(
        "/visit",
        page("/visit", "Visit")
            .set_cookie("strict=1; SameSite=Strict; Path=/")
            .set_cookie("lax=1; SameSite=Lax; Path=/"),
    );
    other.answer("/land", page("/land", "Landed"));
    app.answer("/go", Reply::redirect(302, &other.url("/land")));
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let mut tab = b.tab();
    visit(&mut tab, |t| t.submit(&other.url("/visit")));

    let nav = tab.submit(&app.url("/go")).unwrap();
    assert_eq!(sites::settle(&mut tab, nav), 2, "two hops");
    assert_eq!(title(&mut tab), "Landed");
    // The entry is where it ended; nothing was pushed for the hop.
    assert_eq!(tab.address().unwrap().url(), other.url("/land"));
    assert_eq!(tab.history().entries().len(), 2);
    let landed = &other.seen_at("/land")[0];
    assert!(landed.by_rust_engine());
    assert!(
        landed.has_cookie("lax") && !landed.has_cookie("strict"),
        "{landed:?}"
    );
    // Reloaded, it is the user's navigation: same-site.
    visit(&mut tab, BrowserTab::reload);
    assert!(other.seen_at("/land")[1].has_cookie("strict"));
}

/// A page chooses where its links and its redirects lead, and no name in the DNS is as long as this one: nobody
/// is asked about it.
#[test]
fn a_host_that_is_longer_than_a_name_can_be_is_gone_to_by_no_way() {
    let site = Site::start("127.0.0.1");
    let long = format!("https://{}.test/", "a".repeat(64));
    site.answer("/here", page("/here", "Here"));
    site.answer("/away", Reply::redirect(302, &long));
    let factory = ScriptedFactory::new();
    let browser = Browser::scripted(&factory);
    let mut tab = browser.tab();
    visit(&mut tab, |t| t.submit(&site.url("/here")));
    assert!(tab.follow_link(&long).is_err());
    assert!(tab.submit(&long).is_none());
    assert_eq!(title(&mut tab), "Here");
    let state = visit(&mut tab, |t| t.submit(&site.url("/away")));
    assert!(
        matches!(state, LoadState::Failed { .. } | LoadState::Blocked { .. }),
        "{state:?}"
    );
    assert_eq!(tab.address().unwrap().url(), site.url("/away"));
    assert!(factory.last().is_none(), "and no web view was made for it");
}

/// The entry stays where the user went, for loading it again; what went wrong is about where that led.
#[test]
fn what_fails_after_a_redirect_is_said_of_the_address_it_led_to() {
    let app = Site::start("127.0.0.1");
    let other = Site::start("localhost");
    let gone = other.url("/gone");
    app.answer("/go", Reply::redirect(302, &gone));
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let mut tab = b.tab();
    let state = visit(&mut tab, |t| t.submit(&app.url("/go")));
    assert!(matches!(state, LoadState::Failed { .. }), "{state:?}");
    assert_eq!(tab.address().unwrap().url(), app.url("/go"));
    assert_eq!(tab.asked().unwrap().url(), gone);
    // Loaded again it goes the whole way again. The entry is where that ends, and so is what is asked.
    other.answer("/gone", Reply::redirect(302, "/found"));
    other.answer("/found", page("/found", "Found"));
    visit(&mut tab, BrowserTab::reload);
    assert_eq!(title(&mut tab), "Found");
    assert_eq!(app.seen_at("/go").len(), 2);
    assert_eq!(tab.address().unwrap().url(), other.url("/found"));
    assert_eq!(tab.asked(), tab.address());
    // A load that nothing sent elsewhere asks where the user went.
    app.answer("/go", Reply::redirect(302, &other.url("/nowhere")));
    visit(&mut tab, |t| t.submit(&app.url("/go")));
    assert_ne!(tab.asked(), tab.address());
    visit(&mut tab, |t| t.submit(&app.url("/nowhere")));
    assert_eq!(tab.asked(), tab.address());
    // An HTML page is a place to land as well.
    app.answer("/go", Reply::redirect(302, &other.url("/doc")));
    other.answer("/doc", Reply::redirect(302, "/doc/2"));
    other.answer("/doc/2", Reply::html("<p>doc</p>"));
    visit(&mut tab, |t| t.submit(&app.url("/go")));
    assert_eq!(tab.engine(), Some(Engine::Web));
    assert_eq!(tab.address().unwrap().url(), other.url("/doc/2"));
    assert_eq!(tab.asked(), tab.address());
}

/// What the page area says of the page of `site` at `path`, which does not load.
fn words(site: &Site, path: &str) -> Trouble {
    let b = Browser::scripted(&ScriptedFactory::new());
    // What the server says of it comes in time, however long that is.
    let never = |_| -> LocalFuture<()> { Box::pin(std::future::pending()) };
    b.runtime.set_timer(Rc::new(never));
    let mut tab = b.tab();
    visit(&mut tab, |t| t.submit(&site.url(path)));
    let asked = tab.asked().cloned().expect("an address");
    match tab.render() {
        PageView::Error(error) => Trouble::failed(&asked, &error),
        PageView::Blocked { url, reason } => Trouble::blocked(&url, &reason),
        other => panic!("not an error: {other:?}"),
    }
}

/// A redirect that stays on the site is followed below the browser. What does not exist is where it leads,
/// whether the server says so with the status or in the page's stream.
#[test]
fn a_missing_page_is_named_by_the_address_that_has_none() {
    let app = Site::start("127.0.0.1");
    let host = app.origin.strip_prefix("http://").unwrap();
    app.answer("/orders/new", Reply::redirect(302, "/orders/7"));
    let header = Frame::RouteHeader(RouteHeader {
        target: "/orders/{id}".into(),
        capabilities: CapabilityMask::EMPTY,
    });
    let error = Frame::ServerError(ServerError {
        status: 404,
        message: "no order 7".into(),
    });
    let frames = |flags, frames: &[&Frame]| {
        let mut enc = FrameEncoder::new(flags);
        for frame in frames {
            enc.push(frame).unwrap();
        }
        Reply::frames(enc.finish().unwrap())
    };
    let with_the_status = Reply {
        status: 404,
        ..frames(StreamFlags::NONE, &[&error])
    };
    let in_the_stream = frames(StreamFlags::PAGE_DATA, &[&header, &error]);
    for (gone, server_says) in [
        (Reply::not_found(), None),
        (with_the_status, Some("no order 7")),
        (in_the_stream, Some("no order 7")),
    ] {
        app.answer("/orders/7", gone);
        let says = words(&app, "/orders/new");
        assert_eq!(says.title, "This page does not exist");
        assert_eq!(says.sentence, format!("{host} has nothing at /orders/7"));
        assert_eq!(says.server_said.as_deref(), server_says);
    }
}

#[test]
fn an_answer_that_is_no_error_is_not_called_one() {
    let app = Site::start("127.0.0.1");
    let unreadable = "https://b\u{fc}cher.test/";
    app.answer("/302", Reply::redirect(302, unreadable));
    for status in [202, 204, 300, 304] {
        let empty = Reply::text("");
        app.answer(&format!("/{status}"), Reply { status, ..empty });
    }
    for status in [202, 204, 300, 302, 304] {
        let says = words(&app, &format!("/{status}"));
        let no_page = "did not answer with a page this browser can show.";
        assert!(
            says.sentence.ends_with(no_page),
            "{status}: {}",
            says.sentence
        );
        assert_eq!(says.try_again, status == 202, "{status}");
    }
}

/// Whoever finds it out, the network thread within a site or the tab between two.
#[test]
fn a_way_that_leads_nowhere_is_not_to_be_tried_again() {
    let app = Site::start("127.0.0.1");
    let other = Site::start("localhost");
    app.answer("/round", Reply::redirect(302, "/round"));
    app.answer("/http", Reply::redirect(302, "http://shop.test/x"));
    app.answer("/ftp", Reply::redirect(302, "ftp://shop.test/x"));
    app.answer("/there", Reply::redirect(302, &other.url("/back")));
    other.answer("/back", Reply::redirect(302, &app.url("/there")));
    let way = "The site sends this browser on, but never to a page it can open.";
    for (path, sentence) in [
        ("/round", way),
        ("/http", way),
        ("/ftp", way),
        ("/there", "The way to it goes round in a circle."),
    ] {
        let says = words(&app, path);
        assert_eq!(says.title, "This page was not opened", "{path}");
        assert_eq!(
            (&*says.sentence, says.try_again),
            (sentence, false),
            "{path}"
        );
    }
}

#[test]
fn redirects_across_origins_are_bounded_and_a_loop_is_refused() {
    let a = Site::start("127.0.0.1");
    let b_site = Site::start("localhost");
    // a /hop/0 → b /hop/1 → a /hop/2 → … every hop to the other origin.
    for n in 0..=MAX_CROSS_ORIGIN_REDIRECTS + 2 {
        let (here, there) = if n % 2 == 0 {
            (&a, &b_site)
        } else {
            (&b_site, &a)
        };
        here.answer(
            &format!("/hop/{n}"),
            Reply::redirect(302, &there.url(&format!("/hop/{}", n + 1))),
        );
    }
    a.answer("/loop", Reply::redirect(302, &b_site.url("/loop")));
    b_site.answer("/loop", Reply::redirect(302, &a.url("/loop")));
    let factory = ScriptedFactory::new();
    let browser = Browser::scripted(&factory);
    let mut tab = browser.tab();

    let state = visit(&mut tab, |t| t.submit(&a.url("/hop/0")));
    assert!(
        matches!(
            &state,
            LoadState::Blocked {
                reason: NotShown::TooManyRedirects,
                ..
            }
        ),
        "{state:?}"
    );
    let asked = a.seen().len() + b_site.seen().len();
    assert_eq!(asked, MAX_CROSS_ORIGIN_REDIRECTS + 1);

    let state = visit(&mut tab, |t| t.submit(&a.url("/loop")));
    assert!(
        matches!(
            &state,
            LoadState::Blocked { url, reason: NotShown::RedirectLoop, .. } if *url == a.url("/loop")
        ),
        "{state:?}"
    );
    assert_eq!(a.seen_at("/loop").len(), 1);
    assert_eq!(b_site.seen_at("/loop").len(), 1);
}
