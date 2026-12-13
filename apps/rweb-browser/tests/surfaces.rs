//! A tab's web surface over real HTTP, with scripted surfaces standing for the web view: what
//! the surface sends (dropped when an older web view sent it), a page handed back to the Rust
//! engine with its cookies, navigations the policy stops, new windows, a content process that
//! ends, late answers of overtaken navigations for each pair of engines, history across the
//! engines, and the window's pool driven by the tab list.

mod sites;

use rweb_browser::history::Engine;
use rweb_browser::tab::{BrowserTab, Finished, LoadState, NotShown, Slot, WebPhase};
use rweb_browser::urlbar::Progress;
use rweb_runtime::tab::PageOutput;
use rweb_webview::scripted::{Call, Pending, ScriptedFactory, ScriptedSurface};
use rweb_webview::surface::{Frame, NavigationResponse, Scroll, SurfaceBounds, SurfaceError};
use rweb_webview::{SurfaceState, UnlistedHtml, WebFallbackMode};
use sites::{Browser, Reply, Site, block_on, settle, visit};

fn page(target: &str, title: &str) -> Reply {
    Reply::frames(sites::document(target, title, &[]))
}

fn title(tab: &mut BrowserTab) -> String {
    match tab.render() {
        rweb_browser::tab::PageView::Page {
            output: PageOutput::Document(d),
            ..
        } => d.title.unwrap_or_default(),
        other => panic!("not a document page: {other:?}"),
    }
}

/// Opens `url` (an HTML page) in `tab` and lets its surface load it.
fn open_html(tab: &mut BrowserTab, factory: &ScriptedFactory, url: &str) -> ScriptedSurface {
    visit(tab, |t| t.submit(url));
    let surface = factory.last().expect("a surface");
    assert_eq!(surface.run_pending(), Some(NavigationResponse::Allow));
    assert!(tab.serve_web().is_none());
    assert!(matches!(tab.load_state(), LoadState::Ready { .. }));
    surface
}

/// A site with an HTML page at `/doc`, `/doc2` and `/doc3`.
fn html_site(host: &str) -> Site {
    let site = Site::start(host);
    for p in ["/doc", "/doc2", "/doc3"] {
        site.answer(p, Reply::html("<p>doc</p>"));
    }
    site
}

#[test]
fn what_an_older_web_view_sent_is_dropped() {
    let other = html_site("localhost");
    let factory = ScriptedFactory::new();
    // No hidden surface stays live: hiding one hibernates it.
    let b = Browser::new(
        WebFallbackMode::UnrestrictedPublic,
        &[],
        Some(factory.clone()),
        0,
        false,
    );
    let mut tabs = b.tabs();
    let nav = tabs.active_mut().submit(&other.url("/doc")).unwrap();
    settle(tabs.active_mut(), nav);
    let first = factory.last().unwrap();
    // It loads and sets a title, but the tab has not heard yet …
    first.run_pending();
    first.set_title("old");
    // … when another tab comes to the front: the surface sleeps, and wakes as a new web view.
    tabs.new_tab();
    assert!(first.is_closed());
    tabs.select(0);
    let woken = factory.last().unwrap();
    assert_eq!(factory.surfaces().len(), 2);
    assert!(woken.config().generation > first.config().generation);
    assert!(tabs.serve_web().is_empty());
    let tab = tabs.active_mut();
    assert_eq!(tab.title(), format!("localhost:{}/doc", port(&other)));
    assert!(matches!(
        tab.slot(),
        Slot::Web(w) if w.phase == WebPhase::Opening
    ));
    assert_eq!(b.web.pending(), 0, "the old items are gone");
    // What the new one sends counts.
    woken.run_pending();
    woken.set_title("new");
    assert!(tabs.serve_web().is_empty());
    assert_eq!(tabs.active().title(), "new");
}

fn port(site: &Site) -> &str {
    site.origin.rsplit(':').next().unwrap()
}

#[test]
fn a_hand_back_brings_that_origins_cookies_and_an_ephemeral_surface_forgets_the_rest() {
    let app = Site::start("127.0.0.1");
    let idp = html_site("localhost");
    app.answer("/", page("/", "Home"));
    app.answer("/home", page("/home", "Signed in"));
    let factory = ScriptedFactory::new();
    let b = Browser::new(
        WebFallbackMode::UnrestrictedPublic,
        &[],
        Some(factory.clone()),
        8,
        true,
    );
    let mut tab = b.tab();
    visit(&mut tab, |t| t.submit(&app.url("/")));
    let surface = open_html(&mut tab, &factory, &idp.url("/doc"));
    let now = b.jar.now();
    for (url, cookie) in [
        (app.url("/"), "session=s1; Path=/; HttpOnly; SameSite=Lax"),
        (idp.url("/"), "idp=1; Path=/"),
        ("https://third.test/".to_owned(), "t=1; Path=/"),
    ] {
        surface.store_set_cookie(&url, cookie, now).unwrap();
    }
    // The page goes to the app (a known Rust origin): the surface is told to stop, and the tab
    // hands it to the Rust engine on its next turn.
    assert_eq!(
        surface.follow(&app.url("/home")),
        NavigationResponse::Cancel
    );
    let nav = tab.serve_web().expect("the hand-back");
    settle(&mut tab, nav);
    assert_eq!(title(&mut tab), "Signed in");
    assert_eq!(tab.engine(), Some(Engine::Rust));
    let home = &app.seen_at("/home")[0];
    assert!(
        home.by_rust_engine() && home.has_cookie("session"),
        "{home:?}"
    );
    // Only the app's cookie entered the jar.
    let names: Vec<String> = b
        .jar
        .cookies_for_host("127.0.0.1")
        .iter()
        .map(|c| c.name().to_owned())
        .collect();
    assert_eq!(names, ["session"]);
    assert!(b.jar.cookies_for_host("localhost").is_empty());
    assert!(b.jar.cookies_for_host("third.test").is_empty());
    // The ephemeral surface deleted the others, then closed.
    let deleted: Vec<String> = surface
        .calls()
        .into_iter()
        .filter_map(|c| match c {
            Call::DeleteCookie(c) => Some(c.name),
            _ => None,
        })
        .collect();
    assert_eq!(deleted, ["idp", "t"]);
    assert!(surface.is_closed());
}

#[test]
fn a_navigation_the_policy_stops_in_a_surface_is_cancelled_and_said() {
    let app = Site::start("127.0.0.1");
    let idp = html_site("localhost");
    let factory = ScriptedFactory::new();
    let b = Browser::new(
        WebFallbackMode::BrandedAppShell {
            primary_rust_origin: app.origin.clone(),
            allowed_html_hosts: vec!["localhost".into()],
            unlisted: UnlistedHtml::Block,
        },
        &[],
        Some(factory.clone()),
        8,
        false,
    );
    let mut tab = b.tab();
    let surface = open_html(&mut tab, &factory, &idp.url("/doc"));
    assert_eq!(
        surface.follow("https://unlisted.test/x"),
        NavigationResponse::Cancel
    );
    assert!(tab.serve_web().is_none());
    assert!(
        tab.notice().unwrap().contains("does not allow HTML pages"),
        "{:?}",
        tab.notice()
    );
    assert_eq!(surface.current_url(), Some(idp.url("/doc")));
    assert!(!surface.is_closed());
    // A frame of the app's own origin inside the page is refused; the page stays.
    assert_eq!(
        surface.request_navigation(&app.url("/embed"), Frame::Sub),
        NavigationResponse::Cancel
    );
    assert!(tab.serve_web().is_none());
    assert!(tab.notice().unwrap().contains("A frame"));
    assert_eq!(tab.engine(), Some(Engine::Web));
    assert!(app.seen().is_empty());
}

#[test]
fn a_new_window_opens_in_the_same_tab_outside_or_not_at_all() {
    let app = Site::start("127.0.0.1");
    let idp = html_site("localhost");
    app.answer("/", page("/", "Home"));
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let mut tab = b.tab();
    visit(&mut tab, |t| t.submit(&app.url("/")));
    let surface = open_html(&mut tab, &factory, &idp.url("/doc"));
    let entries = tab.history().entries().len();

    // Another HTML page: this surface goes there, as a new entry.
    surface.request_new_window(&idp.url("/doc2"));
    assert!(tab.serve_web().is_none());
    assert_eq!(
        surface.pending(),
        Some(Pending {
            url: idp.url("/doc2"),
            by_browser: true
        })
    );
    assert_eq!(surface.run_pending(), Some(NavigationResponse::Allow));
    assert!(tab.serve_web().is_none());
    assert_eq!(tab.history().entries().len(), entries + 1);
    assert_eq!(tab.address().unwrap().url(), idp.url("/doc2"));
    // An address no window may open: refused, said.
    surface.request_new_window("ftp://files.test/x");
    assert!(tab.serve_web().is_none());
    assert!(tab.notice().unwrap().contains("another scheme"));
    assert_eq!(surface.pending(), None);
    // A Rust origin's page: handed back.
    surface.request_new_window(&app.url("/"));
    let nav = tab.serve_web().expect("handed back");
    settle(&mut tab, nav);
    assert_eq!(title(&mut tab), "Home");

    // Under a policy that sends unlisted hosts outside, the window goes outside.
    let factory = ScriptedFactory::new();
    let b = Browser::new(
        WebFallbackMode::BrandedAppShell {
            primary_rust_origin: app.origin.clone(),
            allowed_html_hosts: vec!["localhost".into()],
            unlisted: UnlistedHtml::OpenExternally,
        },
        &[],
        Some(factory.clone()),
        8,
        false,
    );
    let mut tab = b.tab();
    let surface = open_html(&mut tab, &factory, &idp.url("/doc"));
    surface.request_new_window("https://elsewhere.test/");
    assert!(tab.serve_web().is_none());
    assert_eq!(b.opened_outside(), ["https://elsewhere.test/"]);
    assert_eq!(tab.engine(), Some(Engine::Web));
}

#[test]
fn a_content_process_that_ends_crashes_the_tab_and_reload_recovers() {
    let idp = html_site("localhost");
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let mut tab = b.tab();
    let surface = open_html(&mut tab, &factory, &idp.url("/doc"));
    surface.end_content_process();
    assert!(tab.serve_web().is_none());
    assert!(
        matches!(tab.load_state(), LoadState::Crashed { reason, .. } if reason.contains("content process")),
        "{:?}",
        tab.load_state()
    );
    assert!(surface.is_closed());
    assert_eq!(b.web.live(), 0);
    let state = visit(&mut tab, BrowserTab::reload);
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
    assert_eq!(factory.surfaces().len(), 2);
    factory.last().unwrap().run_pending();
    assert!(tab.serve_web().is_none());
    assert!(matches!(tab.load_state(), LoadState::Ready { .. }));
}

#[test]
fn web_views_sit_over_the_page_area_and_move_only_when_it_or_the_scale_changes() {
    let idp = html_site("localhost");
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let area = SurfaceBounds {
        x: 0.0,
        y: 90.0,
        width: 800.0,
        height: 600.0,
    };
    // Placed before any page: the first web view is made there.
    assert!(b.web.place(area, 2.0));
    let mut tab = b.tab();
    let surface = open_html(&mut tab, &factory, &idp.url("/doc"));
    assert_eq!(surface.config().bounds, area);
    let moves = |s: &ScriptedSurface| {
        s.calls()
            .into_iter()
            .filter(|c| matches!(c, Call::SetBounds(_)))
            .count()
    };
    // Every frame reports the area; nothing moves while it stays.
    for _ in 0..3 {
        assert!(!b.web.place(area, 2.0));
    }
    assert_eq!(moves(&surface), 0);
    // A resize (the devtools drawer opening, the window shrinking) moves it once.
    let smaller = SurfaceBounds {
        height: 300.0,
        ..area
    };
    assert!(b.web.place(smaller, 2.0));
    assert!(!b.web.place(smaller, 2.0));
    assert_eq!(surface.calls().last(), Some(&Call::SetBounds(smaller)));
    // The window moving to a display of another scale moves it again.
    assert!(b.web.place(smaller, 1.0));
    assert_eq!(moves(&surface), 2);
    assert_eq!(b.web.bounds(), Some(smaller));
}

#[test]
fn a_web_view_that_could_not_be_made_later_blocks_the_page_and_reload_tries_again() {
    let idp = html_site("localhost");
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let mut tab = b.tab();
    visit(&mut tab, |t| t.submit(&idp.url("/doc")));
    // The backend made the surface, then could not build its web view.
    let surface = factory.last().unwrap();
    surface.fail(SurfaceError::Backend("no window".into()));
    assert!(tab.serve_web().is_none());
    let state = tab.load_state();
    assert!(
        matches!(
            &state,
            LoadState::Blocked { url, reason: NotShown::WebViewFailed(why), .. }
                if url == &idp.url("/doc") && why.contains("no window")
        ),
        "{state:?}"
    );
    assert!(surface.is_closed());
    assert_eq!(b.web.live(), 0);
    // Reload decides again and makes a new surface.
    visit(&mut tab, BrowserTab::reload);
    assert_eq!(factory.surfaces().len(), 2);
    factory.last().unwrap().run_pending();
    assert!(tab.serve_web().is_none());
    assert!(matches!(tab.load_state(), LoadState::Ready { .. }));
}

#[test]
fn a_late_answer_of_an_overtaken_navigation_changes_nothing_for_any_pair_of_engines() {
    let app = Site::start("127.0.0.1");
    let idp = html_site("localhost");
    app.answer("/1", page("/1", "One"));
    app.answer("/2", page("/2", "Two"));
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let mut tab = b.tab();
    // Each case: the first navigation, the one that overtakes it, and what must show.
    let cases: [(&str, &str, Engine); 4] = [
        ("/1", "/2", Engine::Rust),     // Rust, then Rust
        ("/doc", "/1", Engine::Rust),   // HTML, then Rust
        ("/2", "/doc2", Engine::Web),   // Rust, then HTML
        ("/doc", "/doc3", Engine::Web), // HTML, then HTML
    ];
    for (first, second, engine) in cases {
        let url = |p: &str| {
            if p.starts_with("/doc") {
                idp.url(p)
            } else {
                app.url(p)
            }
        };
        let made = factory.surfaces().len();
        let old = tab.submit(&url(first)).unwrap();
        let new = tab.submit(&url(second)).unwrap();
        settle(&mut tab, new);
        let result = block_on(old.future);
        assert!(
            matches!(tab.finished(old.generation, result), Finished::Overtaken),
            "{first} then {second}"
        );
        assert_eq!(tab.engine(), Some(engine), "{first} then {second}");
        assert_eq!(tab.address().unwrap().url(), url(second));
        let surfaces = factory.surfaces().len() - made;
        assert_eq!(
            surfaces,
            usize::from(engine == Engine::Web),
            "{first} then {second}: only the second may make a surface"
        );
    }

    // A web page's events after the tab left it: never acted on, and dropped by the list.
    let mut tabs = b.tabs();
    let nav = tabs.active_mut().submit(&idp.url("/doc")).unwrap();
    settle(tabs.active_mut(), nav);
    let surface = factory.last().unwrap();
    surface.run_pending();
    surface.set_title("late");
    let nav = tabs.active_mut().submit(&app.url("/1")).unwrap();
    settle(tabs.active_mut(), nav);
    assert!(b.web.pending() > 0);
    assert!(tabs.serve_web().is_empty());
    assert_eq!(b.web.pending(), 0);
    assert_eq!(title(tabs.active_mut()), "One");
}

#[test]
fn back_and_forward_across_engines_decide_the_engine_again() {
    let app = Site::start("127.0.0.1");
    let idp = html_site("localhost");
    app.answer("/", page("/", "Home"));
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let mut tab = b.tab();
    visit(&mut tab, |t| t.submit(&app.url("/")));
    let first = open_html(&mut tab, &factory, &idp.url("/doc"));
    let offset = Scroll { x: 0.0, y: 420.0 };
    first.scroll_to(offset);
    assert!(tab.serve_web().is_none());
    assert_eq!(tab.history().current().unwrap().web_scroll(), offset);
    visit(&mut tab, |t| t.submit(&app.url("/")));
    assert!(first.is_closed());
    let engines: Vec<_> = tab.history().entries().iter().map(|e| e.engine()).collect();
    assert_eq!(
        engines,
        [Some(Engine::Rust), Some(Engine::Web), Some(Engine::Rust)]
    );

    // Back to the HTML page: asked again, shown again where it was scrolled.
    visit(&mut tab, BrowserTab::back);
    assert_eq!(tab.engine(), Some(Engine::Web));
    let again = factory.last().unwrap();
    assert_eq!(factory.surfaces().len(), 2);
    assert_eq!(again.config().scroll, offset);
    assert_eq!(idp.seen_at("/doc").len(), 2);
    // Forward and back to the Rust pages.
    visit(&mut tab, BrowserTab::forward);
    assert_eq!(title(&mut tab), "Home");
    assert!(again.is_closed());
    visit(&mut tab, BrowserTab::back);
    visit(&mut tab, BrowserTab::back);
    assert_eq!(title(&mut tab), "Home");
    assert_eq!(tab.history().cursor(), Some(0));

    // The server now serves the page as frames: the same entry is a Rust page.
    idp.answer("/doc", page("/doc", "Rewritten"));
    visit(&mut tab, BrowserTab::forward);
    assert_eq!(tab.engine(), Some(Engine::Rust));
    assert_eq!(title(&mut tab), "Rewritten");
    assert_eq!(
        tab.history().current().unwrap().engine(),
        Some(Engine::Rust)
    );
    assert_eq!(factory.surfaces().len(), 3);
}

#[test]
fn the_tab_list_shows_hides_hibernates_and_closes_surfaces() {
    let idp = html_site("localhost");
    let factory = ScriptedFactory::new();
    // One hidden surface stays live.
    let b = Browser::new(
        WebFallbackMode::UnrestrictedPublic,
        &[],
        Some(factory.clone()),
        1,
        false,
    );
    let mut tabs = b.tabs();
    let open = |tabs: &mut rweb_browser::tabs::Tabs, path: &str| {
        let nav = tabs.active_mut().submit(&idp.url(path)).unwrap();
        settle(tabs.active_mut(), nav);
        let s = factory.last().unwrap();
        s.run_pending();
        assert!(tabs.serve_web().is_empty());
        s
    };
    let s0 = open(&mut tabs, "/doc");
    assert!(s0.is_visible());
    tabs.new_tab();
    assert!(!s0.is_visible() && !s0.is_closed());
    let s1 = open(&mut tabs, "/doc2");
    assert!(s1.is_visible());
    tabs.new_tab();
    assert!(!s1.is_visible());
    let s2 = open(&mut tabs, "/doc3");
    // Two hidden, one kept live: the least recently used sleeps.
    assert_eq!(b.web.live(), 2);
    assert!(s0.is_closed() && !s1.is_closed());
    let id0 = match tabs.all()[0].slot() {
        Slot::Web(w) => w.surface,
        _ => panic!("tab 0 shows its HTML page"),
    };
    assert!(matches!(b.web.state(id0), SurfaceState::Hibernated { .. }));

    // Back to the first tab: it wakes, at its page, shown; the others are hidden and the
    // oldest of them sleeps.
    tabs.select(0);
    let woken = factory.last().unwrap();
    assert_eq!(factory.surfaces().len(), 4);
    assert_eq!(woken.config().url, idp.url("/doc"));
    assert!(woken.is_visible());
    assert!(!s2.is_visible());
    assert!(s1.is_closed());
    assert_eq!(b.web.live(), 2);

    // Closing a tab closes its surface.
    tabs.close(0);
    assert!(woken.is_closed());
    assert!(matches!(b.web.state(id0), SurfaceState::Closed));
    // The tab to its right is in front now: its sleeping surface wakes, shown.
    let front = factory.last().unwrap();
    assert_eq!(factory.surfaces().len(), 5);
    assert_eq!(front.config().url, idp.url("/doc2"));
    assert!(front.is_visible() && !s2.is_visible());
    tabs.close(0);
    tabs.close(0);
    assert_eq!(b.web.live(), 0);
}
