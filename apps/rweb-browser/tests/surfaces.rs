//! A tab's web surface over real HTTP, with scripted surfaces standing for the web view: what
//! the surface sends (dropped when an older web view sent it), a page handed back to the Rust
//! engine with its cookies, navigations the policy stops, new windows, a content process that
//! ends, late answers of overtaken navigations for each pair of engines, history across the
//! engines, the window's pool driven by the tab list, and several tabs on the screen at once,
//! each web view in a place of its own.

mod sites;

use std::cell::Cell;
use std::rc::Rc;

use rweb_browser::history::Engine;
use rweb_browser::tab::PageOutput;
use rweb_browser::tab::{BrowserTab, Finished, LoadState, NotShown, Slot, WebPhase};
use rweb_browser::urlbar::Progress;
use rweb_browser::web::WebError;
use rweb_webview::lifecycle::MoveError;
use rweb_webview::scripted::{Call, Pending, ScriptedFactory, ScriptedSurface};
use rweb_webview::surface::{
    Frame, NavigationResponse, Scroll, SurfaceBounds, SurfaceConfig, SurfaceError, SurfaceListener,
    WebSurfaceFactory,
};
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
    assert_eq!(tab.title(), format!("doc · localhost:{}", port(&other)));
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

#[test]
fn a_title_is_one_line_and_turns_no_text_round() {
    let site = html_site("localhost");
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let mut tab = b.tab();
    let surface = open_html(&mut tab, &factory, &site.url("/doc"));
    let mut shown = |title: &str| {
        surface.set_title(title);
        assert!(tab.serve_web().is_none());
        tab.title()
    };
    assert_eq!(
        shown("  Orders \u{2028}\n of\u{a0}\u{3000}today "),
        "Orders of today"
    );
    // What turns the text round, and what does not show, is left out; what joins letters is not.
    assert_eq!(
        shown("a\u{202e}b\u{2066}c\u{200f}d\u{61c}e"),
        "abcde",
        "nothing after it reads the other way"
    );
    assert_eq!(shown("pay\u{200b}\u{feff}\u{2060}pal\u{ad}s"), "paypals");
    assert_eq!(shown("a\u{e0041}\u{e007f}b\u{7}\u{fe0f}\u{180e}c"), "ab c");
    assert_eq!(
        shown("👩\u{200d}🌾 می\u{200c}خواهم"),
        "👩\u{200d}🌾 می\u{200c}خواهم"
    );
    // One of nothing that shows is none.
    let address = format!("doc · localhost:{}", port(&site));
    assert_eq!(shown("\u{202e} \u{200b}\n"), address);
    let blank = [
        "\u{200d}\u{200c}",
        "\u{fe0f}",
        "\u{3164}",
        "\u{2800}\u{115f}",
        "\u{ffa0}\u{34f}",
        "\u{fff9}\u{fffb}",
        "\u{1d173}\u{e0041}",
    ];
    for title in blank {
        assert_eq!(shown(title), address, "{title:?}");
    }
    assert_eq!(shown("❤\u{fe0f}"), "❤\u{fe0f}");
    let long = shown(&"é ".repeat(400));
    assert!(long.len() <= 200 && long.starts_with("é é") && long.ends_with('é'));
    // An address may be long, too.
    let long = format!("/{}", "a".repeat(400));
    tab.stop();
    let _ = tab.submit(&site.url(&long));
    let title = tab.title();
    assert!(title.starts_with("aaa") && title.ends_with(&format!("… · localhost:{}", port(&site))));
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
    // The browser's words come first: the site may have chosen an address as long as the row.
    let notice = tab.notice().unwrap();
    assert!(notice.starts_with("Not opened: "), "{notice}");
    assert!(notice.contains("does not allow HTML pages"), "{notice}");
    assert!(notice.ends_with("https://unlisted.test/x"), "{notice}");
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
    // The tab that was in front before it is again: its surface was live, and shows.
    assert_eq!(factory.surfaces().len(), 4);
    assert!(s2.is_visible());
    // So is the one before that, once this is closed: its sleeping surface wakes, shown.
    tabs.close(1);
    assert!(s2.is_closed());
    let front = factory.last().unwrap();
    assert_eq!(factory.surfaces().len(), 5);
    assert_eq!(front.config().url, idp.url("/doc2"));
    assert!(front.is_visible());
    tabs.close(0);
    assert_eq!(b.web.live(), 0);
}

fn at(x: f64, width: f64) -> SurfaceBounds {
    SurfaceBounds {
        x,
        y: 40.0,
        width,
        height: 500.0,
    }
}

fn moves(s: &ScriptedSurface) -> usize {
    let calls = s.calls().into_iter();
    calls.filter(|c| matches!(c, Call::SetBounds(_))).count()
}

/// A browser that keeps at most `cap` hidden surfaces live.
fn keeping(factory: &ScriptedFactory, cap: usize) -> Browser {
    let mode = WebFallbackMode::UnrestrictedPublic;
    Browser::new(mode, &[], Some(factory.clone()), cap, false)
}

/// `n` tabs, each showing its own HTML page in a surface; none on the screen.
fn html_tabs(
    b: &Browser,
    factory: &ScriptedFactory,
    site: &Site,
    n: usize,
) -> Vec<(BrowserTab, ScriptedSurface)> {
    let tabs = (0..n)
        .map(|_| {
            let mut tab = b.tab();
            let surface = open_html(&mut tab, factory, &site.url("/doc"));
            surface.take_calls();
            (tab, surface)
        })
        .collect();
    b.web.set_active(None);
    tabs
}

fn keys<'a>(tabs: impl IntoIterator<Item = &'a (BrowserTab, ScriptedSurface)>) -> Vec<u64> {
    tabs.into_iter().map(|(t, _)| t.web_key()).collect()
}

fn surface_of(tab: &BrowserTab) -> rweb_webview::SurfaceId {
    match tab.slot() {
        Slot::Web(w) => w.surface,
        _ => panic!("the tab shows its HTML page"),
    }
}

/// The zooms web view `s` was told since it was asked last.
fn zooms(s: &ScriptedSurface) -> Vec<f64> {
    let told = s.take_calls().into_iter().filter_map(|call| match call {
        Call::SetZoom(factor) => Some(factor),
        _ => None,
    });
    told.collect()
}

#[test]
fn a_web_view_is_told_the_size_of_its_tab_once_and_each_that_is_made_for_it() {
    let idp = html_site("localhost");
    let factory = ScriptedFactory::new();
    // No hidden one stays live.
    let b = keeping(&factory, 0);
    let mut tab = b.tab();
    let mut other = b.tab();
    b.web.set_shown(&[tab.web_key(), other.web_key()]).unwrap();
    let first = open_html(&mut tab, &factory, &idp.url("/doc"));
    let beside = open_html(&mut other, &factory, &idp.url("/doc2"));
    assert!(zooms(&first).is_empty(), "it is as large as by itself");
    assert!(tab.follows_text_size());

    // One of the two, and that one once.
    tab.set_text_percent(125).unwrap();
    tab.set_text_percent(125).unwrap();
    assert_eq!((zooms(&first), first.zoom()), (vec![1.25], 1.25));
    // It keeps it on the pages it goes to by itself.
    first.follow(&idp.url("/doc3"));
    assert!(tab.serve_web().is_none());
    assert!(zooms(&first).is_empty());
    other.set_text_percent(80).unwrap();
    assert_eq!((zooms(&beside), zooms(&first)), (vec![0.8], vec![]));

    // Another one is made when the page is loaded again: it is told before that has a page.
    visit(&mut tab, BrowserTab::reload);
    let second = factory.last().unwrap();
    assert!(first.is_closed() && second.current_url().is_none());
    assert_eq!(zooms(&second), [1.25]);
    second.run_pending();
    assert!(tab.serve_web().is_none());

    // And when one that slept wakes. What was said meanwhile counts.
    for percent in [125, 150] {
        let slept = factory.last().unwrap();
        b.web.set_shown(&[other.web_key()]).unwrap();
        assert!(slept.is_closed() && !tab.follows_text_size());
        tab.set_text_percent(percent).unwrap();
        b.web.set_shown(&[tab.web_key(), other.web_key()]).unwrap();
        let woken = factory.last().unwrap();
        assert_eq!(zooms(&woken), [f64::from(percent) / 100.0]);
    }

    // Back to the usual size it is told so, and one that is made after that has nothing to be told.
    let last = factory.last().unwrap();
    tab.set_text_percent(100).unwrap();
    assert_eq!(zooms(&last), [1.0]);
    visit(&mut tab, BrowserTab::reload);
    let new = factory.last().unwrap();
    assert!(last.is_closed() && !new.is_closed());
    assert!(zooms(&new).is_empty());
}

#[test]
fn a_page_whose_web_view_has_no_zoom_follows_no_size_and_the_tab_keeps_it() {
    let idp = html_site("localhost");
    let factory = ScriptedFactory::new().without_zoom();
    let b = Browser::scripted(&factory);
    let mut tab = b.tab();
    tab.set_text_percent(150).unwrap();
    let page = open_html(&mut tab, &factory, &idp.url("/doc"));
    assert!(!tab.follows_text_size());
    assert_eq!((page.zoom(), tab.text_size().percent()), (1.0, 150));
}

#[test]
fn tabs_on_the_screen_together_show_their_pages_and_send_what_happens_in_them() {
    let idp = html_site("localhost");
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let mut tabs = html_tabs(&b, &factory, &idp, 3);
    let keys = keys(&tabs);
    let visible = |tabs: &[(BrowserTab, ScriptedSurface)]| {
        let shown: Vec<_> = tabs.iter().map(|(_, s)| s.is_visible()).collect();
        let model: Vec<_> = tabs
            .iter()
            .map(|(t, _)| b.web.is_visible(surface_of(t)))
            .collect();
        assert_eq!(shown, model, "the web views are as the pool says");
        shown
    };
    assert_eq!(visible(&tabs), [false, false, false]);
    b.web.set_shown(&keys[..2]).unwrap();
    assert_eq!(visible(&tabs), [true, true, false]);
    // One gives way to another; the one that stays is not touched.
    tabs[0].1.take_calls();
    b.web.set_shown(&[keys[2], keys[0]]).unwrap();
    assert_eq!(visible(&tabs), [true, false, true]);
    assert_eq!(tabs[0].1.calls(), []);
    // An overlay hides them all, and gives them all back.
    b.web.set_overlays(1);
    assert_eq!(visible(&tabs), [false, false, false]);
    b.web.set_overlays(0);
    assert_eq!(visible(&tabs), [true, false, true]);
    // Each tab hears its own page.
    tabs[0].1.set_title("left");
    tabs[2].1.set_title("right");
    for (tab, _) in &mut tabs {
        assert!(tab.serve_web().is_none());
    }
    assert_eq!(
        (tabs[0].0.title(), tabs[2].0.title()),
        ("left".into(), "right".into())
    );
    // A page that opens in a tab on the screen shows beside the others.
    let mut new = b.tab();
    b.web.set_shown(&[keys[0], keys[2], new.web_key()]).unwrap();
    let opened = open_html(&mut new, &factory, &idp.url("/doc2"));
    assert!(opened.config().visible && opened.is_visible());
    assert_eq!(visible(&tabs), [true, false, true]);
    // The tab list's way: one tab in front.
    b.web.set_active(Some(keys[1]));
    assert_eq!(visible(&tabs), [false, true, false]);
    assert!(!opened.is_visible());
}

#[test]
fn more_tabs_on_the_screen_than_may_be_are_refused_and_nothing_changes() {
    let idp = html_site("localhost");
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let tabs = html_tabs(&b, &factory, &idp, 2);
    let shown = keys(&tabs);
    b.web.set_shown(&shown).unwrap();
    // Tabs without a surface count: each may open one.
    let empty: Vec<_> = (0..4).map(|_| b.web.register()).collect();
    let five = [shown[0], empty[0], empty[1], empty[2], empty[3]];
    let refused = b.web.set_shown(&five).unwrap_err();
    assert_eq!(
        refused,
        WebError::Move(MoveError::TooManyShown { count: 5, max: 4 })
    );
    assert!(tabs.iter().all(|(_, s)| s.is_visible()));
    // The same tab said twice is one.
    let twice = [shown[0], shown[0], empty[0], empty[1], empty[2]];
    b.web.set_shown(&twice).unwrap();
    assert!(tabs[0].1.is_visible() && !tabs[1].1.is_visible());
    // A window without a web view has nothing to show.
    let none = Browser::new(
        WebFallbackMode::UnrestrictedPublic,
        &[],
        None::<ScriptedFactory>,
        8,
        false,
    );
    assert_eq!(none.web.set_shown(&[1]), Ok(()));
    assert_eq!(none.web.place_many(&[(1, at(0.0, 10.0))], 1.0), 0);
}

#[test]
fn each_web_view_has_a_place_of_its_own_and_moves_only_when_that_changes() {
    let idp = html_site("localhost");
    let factory = ScriptedFactory::new();
    let b = keeping(&factory, 0);
    let mut tabs = html_tabs(&b, &factory, &idp, 2);
    let keys = keys(&tabs);
    b.web.set_shown(&keys).unwrap();
    // Both slept with no place yet; they are placed once awake.
    let (left, right) = {
        let all = factory.surfaces();
        (all[2].clone(), all[3].clone())
    };
    let (l, r) = (at(0.0, 400.0), at(410.0, 390.0));
    let split = [(keys[0], l), (keys[1], r)];
    assert_eq!(b.web.place_many(&split, 2.0), 2);
    assert_eq!((left.bounds(), right.bounds()), (l, r));
    for _ in 0..3 {
        assert_eq!(b.web.place_many(&split, 2.0), 0, "an idle frame");
    }
    assert_eq!((moves(&left), moves(&right)), (1, 1));
    // Only the one that changed moves; another scale moves both.
    let narrow = at(500.0, 300.0);
    let split = [(keys[0], l), (keys[1], narrow)];
    assert_eq!(b.web.place_many(&split, 2.0), 1);
    assert_eq!((moves(&left), moves(&right)), (1, 2));
    assert_eq!(b.web.place_many(&split, 1.0), 2);
    // The page area is for tabs without a place of their own.
    assert!(b.web.place(at(0.0, 800.0), 1.0));
    assert_eq!((left.bounds(), right.bounds()), (l, narrow));

    // A surface that sleeps wakes where its tab was last placed, also when that changed
    // meanwhile.
    b.web.set_shown(&keys[..1]).unwrap();
    assert!(right.is_closed());
    let wide = at(200.0, 600.0);
    assert_eq!(b.web.place_many(&[(keys[1], wide)], 1.0), 0, "none to move");
    b.web.set_shown(&keys).unwrap();
    let woken = factory.last().unwrap();
    assert_eq!(woken.config().bounds, wide);
    assert_eq!(
        b.web.place_many(&[(keys[1], wide)], 1.0),
        0,
        "there already"
    );

    // Another page in the same tab starts there too, and so does the first page of a tab
    // that was placed before it had one.
    let again = open_html(&mut tabs[1].0, &factory, &idp.url("/doc2"));
    assert!(woken.is_closed());
    assert_eq!(again.config().bounds, wide);
    let mut new = b.tab();
    b.web.set_shown(&[keys[0], new.web_key()]).unwrap();
    assert_eq!(b.web.place_many(&[(new.web_key(), r)], 1.0), 0);
    let opened = open_html(&mut new, &factory, &idp.url("/doc3"));
    assert_eq!(opened.config().bounds, r);

    // A tab that is gone from the screen and has no surface any more keeps no place, whichever
    // went first.
    let key = new.web_key();
    let opens_over_the_page_area = || {
        let url = idp.url("/doc");
        let id = b
            .web
            .open(key, &url, Scroll::default(), Vec::new())
            .unwrap();
        b.web.set_shown(&[keys[0], key]).unwrap();
        assert_eq!(factory.last().unwrap().config().bounds, at(0.0, 800.0));
        id
    };
    b.web.close(surface_of(&new));
    b.web.set_shown(&keys[..1]).unwrap();
    let id = opens_over_the_page_area();
    assert_eq!(b.web.place_many(&[(key, r)], 1.0), 1);
    b.web.set_shown(&keys[..1]).unwrap();
    b.web.close(id);
    opens_over_the_page_area();
}

#[test]
fn a_page_that_comes_on_the_screen_shows_once_its_tab_is_placed() {
    let idp = html_site("localhost");
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let tabs = html_tabs(&b, &factory, &idp, 3);
    let keys = keys(&tabs);
    let [one, two, three] = [&tabs[0].1, &tabs[1].1, &tabs[2].1];
    let (all, half) = (at(0.0, 800.0), at(410.0, 390.0));
    b.web.set_shown(&keys[..1]).unwrap();
    assert!(one.is_visible(), "a window that places no tab");
    b.web.place_many(&[(keys[0], all)], 1.0);

    // It has no place yet, and the one that stays is left alone.
    one.take_calls();
    two.take_calls();
    b.web.set_shown(&keys[..2]).unwrap();
    assert!(!two.is_visible());
    assert_eq!(b.web.place_many(&[(keys[1], half)], 1.0), 1);
    let (moved, shown) = (Call::SetBounds(half), Call::SetVisible(true));
    assert_eq!(two.take_calls(), [moved.clone(), shown.clone()]);
    assert_eq!(one.take_calls(), []);
    // It left and is back, before the window drew it once.
    b.web.set_shown(&keys[..1]).unwrap();
    b.web.set_shown(&keys[..2]).unwrap();
    b.web.place_many(&[(keys[0], all)], 1.0);
    assert!(!two.is_visible(), "another was placed");
    b.web.place_many(&[(keys[1], half)], 1.0);
    assert!(two.is_visible(), "also where it was");
    // Under an overlay it is placed too, and does not show for that.
    b.web.set_shown(&keys[..1]).unwrap();
    b.web.set_overlays(1);
    b.web.set_shown(&keys[..2]).unwrap();
    b.web.place_many(&[(keys[1], half)], 1.0);
    assert!(!two.is_visible());
    b.web.set_overlays(0);
    assert!(two.is_visible());

    // On its way it is placed wherever it is drawn; what counts is where it lands.
    b.web.set_in_flight(keys[1], true);
    b.web.place_many(&[(keys[1], all)], 1.0);
    b.web.set_in_flight(keys[1], false);
    assert!(!two.is_visible());
    b.web.place_many(&[(keys[1], half)], 1.0);
    assert!(two.is_visible() && two.bounds() == half);

    // One tab alone for another has its place, at once.
    b.web.set_shown(&keys[..1]).unwrap();
    three.take_calls();
    b.web.set_shown(&keys[2..]).unwrap();
    assert_eq!(three.take_calls(), [Call::SetBounds(all), shown]);
    // Unless that one had none itself.
    b.web.set_active(None);
    b.web.set_shown(&keys[1..2]).unwrap();
    b.web.set_shown(&keys[..1]).unwrap();
    assert!(!one.is_visible() && !two.is_visible());

    // A page that opens meanwhile waits as well.
    let mut new = b.tab();
    b.web.set_shown(&[keys[0], new.web_key()]).unwrap();
    let opened = open_html(&mut new, &factory, &idp.url("/doc2"));
    assert!(!opened.config().visible && !opened.is_visible());
    b.web.place_many(&[(new.web_key(), half)], 1.0);
    assert!(opened.is_visible() && opened.bounds() == half);
}

#[test]
fn a_tab_in_flight_hides_its_page_alone_until_it_lands() {
    let idp = html_site("localhost");
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let tabs = html_tabs(&b, &factory, &idp, 2);
    let keys = keys(&tabs);
    let (still, flyer) = (&tabs[0].1, &tabs[1].1);
    b.web.set_shown(&keys).unwrap();
    still.take_calls();
    b.web.set_in_flight(keys[1], true);
    assert!(still.is_visible() && !flyer.is_visible());
    b.web.set_in_flight(keys[1], false);
    assert!(flyer.is_visible());
    assert_eq!(still.calls(), [], "the other page is left alone");

    // Its page may open on the way: it is not seen before the tab lands. The tab takes off
    // before it is on the screen.
    let mut new = b.tab();
    b.web.set_active(None);
    b.web.set_in_flight(new.web_key(), true);
    b.web.set_shown(&[keys[0], new.web_key()]).unwrap();
    let opened = open_html(&mut new, &factory, &idp.url("/doc2"));
    assert!(!opened.config().visible && !opened.is_visible());
    let again = open_html(&mut new, &factory, &idp.url("/doc3"));
    assert!(!again.config().visible, "nor is the page after it");
    b.web.set_in_flight(new.web_key(), false);
    assert!(again.is_visible());
    let next = open_html(&mut new, &factory, &idp.url("/doc"));
    assert!(next.is_visible(), "the tab has landed");

    // A tab that leaves the screen on its way has landed: a page it opens is seen when the tab
    // is back.
    let mut late = b.tab();
    b.web.set_shown(&[late.web_key()]).unwrap();
    b.web.set_in_flight(late.web_key(), true);
    b.web.set_shown(&keys[..1]).unwrap();
    b.web.set_shown(&[late.web_key()]).unwrap();
    let opened = open_html(&mut late, &factory, &idp.url("/doc"));
    assert!(opened.is_visible());
}

#[test]
fn a_page_that_opens_in_a_tab_in_flight_before_the_tab_is_shown_waits_for_the_landing() {
    let idp = html_site("localhost");
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let mut tab = b.tab();
    b.web.set_active(None);
    b.web.set_in_flight(tab.web_key(), true);
    // The second page is in a surface of its own; the tab is still on its way.
    for page in ["/doc", "/doc2"] {
        let opened = open_html(&mut tab, &factory, &idp.url(page));
        assert!(!opened.is_visible());
    }
    let opened = factory.last().unwrap();
    b.web.set_shown(&[tab.web_key()]).unwrap();
    assert!(!opened.is_visible(), "the tab still moves");
    b.web.set_in_flight(tab.web_key(), false);
    assert!(opened.is_visible());
}

/// Makes surfaces with `factory` until `broken` is set.
struct Breaking {
    factory: ScriptedFactory,
    broken: Rc<Cell<bool>>,
}

impl WebSurfaceFactory for Breaking {
    type Surface = ScriptedSurface;

    fn create(
        &mut self,
        config: SurfaceConfig,
        listener: Rc<dyn SurfaceListener>,
    ) -> Result<ScriptedSurface, SurfaceError> {
        if self.broken.get() {
            return Err(SurfaceError::Backend("no web view".into()));
        }
        self.factory.create(config, listener)
    }
}

#[test]
fn web_views_that_cannot_wake_leave_no_surface_behind() {
    let idp = html_site("localhost");
    let factory = ScriptedFactory::new();
    let broken = Rc::new(Cell::new(false));
    let b = Browser::new(
        WebFallbackMode::UnrestrictedPublic,
        &[],
        Some(Breaking {
            factory: factory.clone(),
            broken: broken.clone(),
        }),
        0,
        false,
    );
    let tabs = html_tabs(&b, &factory, &idp, 3);
    let keys = keys(&tabs);
    broken.set(true);
    assert_eq!(
        b.web.set_shown(&keys[..2]),
        Err(WebError::Surface(SurfaceError::Backend(
            "no web view".into()
        )))
    );
    for (tab, _) in &tabs[..2] {
        assert_eq!(b.web.state(surface_of(tab)), SurfaceState::Closed);
    }
    assert_eq!(b.web.live(), 0);
    // Their tabs have none any more, and may be on the screen beside one that has.
    broken.set(false);
    assert_eq!(b.web.set_shown(&keys), Ok(()));
    assert!(b.web.is_visible(surface_of(&tabs[2].0)));
    assert_eq!(b.web.live(), 1);
}
