//! The tabs a browser had when it was quit, in one that is started again, without a window
//! (`rweb_browser::tabs::Tabs::described` and `have_again`): the pages are asked for when their tabs are
//! told to load them and not before, and each is where it was left. What was left is kept also where a site
//! leads elsewhere by now, as to the page to sign in at, over any number of starts.

mod sites;

use std::rc::Rc;

use rweb_browser::address::Address;
use rweb_browser::ahead::{MayGo, NotAhead};
use rweb_browser::desks::StageMove;
use rweb_browser::history::{Entry, LeftAt, Place};
use rweb_browser::providers::{ProviderId, ProviderRegistry, vars};
use rweb_browser::session::{from_text, to_text};
use rweb_browser::tab::{BrowserTab, Finished, LoadState, PageOutput, PageView};
use rweb_browser::tabs::{AsksASearch, Holds, Tabs};
use rweb_browser::text_size::TextSize;
use rweb_flow::fenwick::ScrollAnchor;
use rweb_flow::units::Lu;
use rweb_runtime::transport::{FetchError, Fetcher, LocalFuture, Request, Response};
use rweb_runtime::{DefaultEmbedder, PageId, Runtime, RuntimeLimits};
use rweb_view::{Limits, Tree, encode, parse_ops};
use rweb_webview::scripted::{ScriptedFactory, ScriptedSurface};
use rweb_webview::surface::Scroll;
use rweb_webview::{UnlistedHtml, WebFallbackMode};
use sites::{Browser, Reply, Site, block_on, frames, visit};

fn anchor(block: usize) -> ScrollAnchor {
    ScrollAnchor {
        block,
        offset: Lu::whole_px(30),
    }
}

/// That place in a page, as the file has it.
fn document(block: usize) -> Place {
    Place::Document(anchor(block), TextSize::NORMAL)
}

/// The same as an entry of a history has it.
fn reader_at(block: usize) -> LeftAt {
    LeftAt {
        anchor: anchor(block),
        ..LeftAt::default()
    }
}

/// A site with document pages, each titled as its path, and an HTML page.
fn site() -> Site {
    let site = Site::start("127.0.0.1");
    for path in ["/1", "/2", "/3"] {
        site.answer(path, Reply::frames(sites::document(path, path, &[])));
    }
    site.answer("/html", Reply::html("<p>long</p>"));
    site
}

/// The page the tab shows, and its title.
fn shows(tab: &mut BrowserTab) -> (PageId, String) {
    match tab.render() {
        PageView::Page {
            page,
            output: PageOutput::Document(d),
            ..
        } => (page, d.title.unwrap_or_default()),
        other => panic!("not a document page: {other:?}"),
    }
}

fn places(tab: &BrowserTab) -> Vec<Option<Place>> {
    tab.history().entries().iter().map(Entry::place).collect()
}

#[test]
fn a_page_is_loaded_again_where_it_was_left_when_its_tab_is_told_to() {
    let site = site();
    let factory = ScriptedFactory::new();
    let first = Browser::scripted(&factory);
    let mut tabs = first.tabs();
    // It went from the first page to the third and back to the second, where the user reads on.
    visit(tabs.active_mut(), |t| t.submit(&site.url("/1")));
    let (page, _) = shows(tabs.active_mut());
    tabs.active_mut().note_scroll(page, reader_at(1));
    visit(tabs.active_mut(), |t| t.submit(&site.url("/2")));
    let (page, _) = shows(tabs.active_mut());
    tabs.active_mut().note_scroll(page, reader_at(2));
    visit(tabs.active_mut(), |t| t.submit(&site.url("/3")));
    visit(tabs.active_mut(), BrowserTab::back);
    let (reads, _) = shows(tabs.active_mut());
    // Beside it an HTML page, with a title of its own.
    tabs.apply(StageMove::Open { beside: None }).unwrap();
    visit(tabs.active_mut(), |t| t.submit(&site.url("/html")));
    let view = factory.last().unwrap();
    view.run_pending();
    view.set_title("Orders of today");
    let offset = Scroll { x: 0.0, y: 300.0 };
    tabs.active_mut().set_text_percent(150).unwrap();
    view.scroll_to(offset);
    view.run_pending();
    assert!(tabs.serve_web().is_empty());

    let now = |tab| (tab == 1).then_some((reads, document(9)));
    let described = tabs.described(&now);
    assert_eq!(tabs.described(&now), described, "nothing moved for that");
    let held: Vec<_> = described.tabs().map(|tab| tab.holds.clone()).collect();
    let [
        Holds::Page {
            history,
            now: Some((1, place)),
            title: Some(its_own),
        },
        Holds::Page {
            now: None,
            title: Some(title),
            ..
        },
    ] = &held[..]
    else {
        panic!("{held:?}");
    };
    assert_eq!(
        (history, *place, its_own.as_str()),
        (tabs.tab(1).unwrap().history(), document(9), "/2")
    );
    assert_eq!(title, "Orders of today");
    drop((tabs, first));

    // Another browser.
    let seen = site.seen().len();
    let factory = ScriptedFactory::new();
    let browser = Browser::scripted(&factory);
    let mut tabs = browser.tabs();
    tabs.have_again(described, &ProviderRegistry::default());
    let ids: Vec<_> = tabs.ids().collect();
    let documents = [1, 9].map(|block| Some(document(block)));
    assert_eq!(places(tabs.tab(ids[0]).unwrap())[..2], documents);
    assert_eq!(tabs.tab(ids[1]).unwrap().title(), "Orders of today");
    let typed = |tabs: &Tabs| tabs.may_go(MayGo::Typed(&site.url("/2"))).map(|_| ());
    assert_eq!(typed(&tabs), Err(NotAhead::NeverShown));
    assert_eq!((site.seen().len(), factory.surfaces().len()), (seen, 0));

    let tab = tabs.tab_mut(ids[0]).unwrap();
    visit(tab, BrowserTab::reopen);
    let (page, title) = shows(tab);
    assert_eq!((title.as_str(), tab.is_reached()), ("/2", true));
    assert_eq!(tab.take_scroll_restore(page), Some(reader_at(9)));
    assert_eq!(site.seen().len(), seen + 1);
    assert_eq!(site.seen().last().unwrap().path(), "/2");
    // The site was heard from now, and back leads where it led.
    assert_eq!(typed(&tabs), Ok(()));
    let tab = tabs.tab_mut(ids[0]).unwrap();
    visit(tab, BrowserTab::back);
    let (page, title) = shows(tab);
    assert_eq!(title, "/1");
    assert_eq!(tab.take_scroll_restore(page), Some(reader_at(1)));
    visit(tab, BrowserTab::forward);
    visit(tab, BrowserTab::forward);
    assert_eq!(shows(tab).1, "/3");
    assert!(!tab.history().can_go_forward());

    // The HTML page has the browser's name for it until it says its own again.
    let tab = tabs.tab_mut(ids[1]).unwrap();
    assert!(tab.waits());
    visit(tab, BrowserTab::reopen);
    let view = factory.last().unwrap();
    assert_eq!((factory.surfaces().len(), view.scroll()), (1, offset));
    assert_eq!(view.zoom(), 1.5, "as large as it was");
    assert_eq!(tab.title(), "Orders of today");
    view.run_pending();
    assert!(tab.serve_web().is_none());
    assert!(tab.title().starts_with("html"), "{}", tab.title());
}

/// A browser that starts with the tabs that `text` says, and what one says of its tabs.
fn started(browser: &Browser, text: &str) -> Tabs {
    let mut tabs = browser.tabs();
    let described = from_text(text.as_bytes()).unwrap();
    tabs.have_again(described, &ProviderRegistry::default());
    tabs
}

fn says(tabs: &Tabs) -> String {
    to_text(&tabs.described(&|_| None))
}

/// The text of a window with one tab that is at the last of `pages`.
fn left_at(pages: &str) -> String {
    let at = pages.matches("address").count() - 1;
    let tab = format!("{{\"at\":{at},\"pages\":[{pages}]}}");
    let desks = format!("{{\"active\":0,\"stage\":0,\"tabs\":[{tab}]}},{{}},{{}}");
    let text = format!("{{\"version\":1,\"desks\":[{desks}]}}");
    to_text(&from_text(text.as_bytes()).unwrap())
}

/// Whoever is signed in no more gets the page to sign in at, on the same site or on another.
#[test]
fn a_page_that_leads_to_a_sign_in_is_what_the_tab_was_left_at_over_any_number_of_starts() {
    let (site, idp) = (site(), Site::start("localhost"));
    let sign_in = || Reply::frames(sites::document("/login", "Sign in", &[]));
    site.answer("/login", sign_in());
    idp.answer("/login", sign_in());
    for to in [site.url("/login"), idp.url("/login")] {
        site.answer("/1", Reply::redirect(302, &to));
        let left = format!(
            r#"{{"address":"{}"}},{{"address":"{}","block":40,"offset":320}}"#,
            site.url("/3"),
            site.url("/1"),
        );
        let left = left_at(&left);
        for _ in 0..3 {
            let browser = Browser::scripted(&ScriptedFactory::new());
            let mut tabs = started(&browser, &left);
            visit(tabs.active_mut(), BrowserTab::reopen);
            let tab = tabs.active_mut();
            let (page, title) = shows(tab);
            // What is there is said, from its top.
            assert_eq!(
                (title.as_str(), tab.address().unwrap().url()),
                ("Sign in", to.clone())
            );
            assert_eq!(tab.take_scroll_restore(page), None);
            assert!(tab.title() == "Sign in" && tab.is_reached());
            assert_eq!(tab.history().entries().len(), 2, "back is no trap");
            // Wherever that is scrolled to.
            tab.note_scroll(page, reader_at(2));
            assert_eq!(says(&tabs), left);
            let now = to_text(&tabs.described(&|_| Some((page, document(3)))));
            assert_eq!(now, left);
            // Loaded again it is the page that was left, which leads there again.
            let asked = site.seen_at("/1").len();
            visit(tabs.active_mut(), BrowserTab::reload);
            visit(tabs.active_mut(), BrowserTab::back);
            assert_eq!(shows(tabs.active_mut()).1, "/3");
            assert_ne!(says(&tabs), left, "it is at the other page");
            visit(tabs.active_mut(), BrowserTab::forward);
            assert_eq!(site.seen_at("/1").len(), asked + 2);
            assert_eq!(says(&tabs), left);
        }

        // The user signs in, and the site leads to a page of its own. Back is what was left.
        let browser = Browser::scripted(&ScriptedFactory::new());
        let mut tabs = started(&browser, &left);
        let tab = tabs.active_mut();
        visit(tab, BrowserTab::reopen);
        site.answer("/1", Reply::frames(sites::document("/1", "/1", &[])));
        visit(tab, |t| t.submit(&site.url("/2")));
        assert_eq!(tab.history().entries()[1].address.url(), to);
        visit(tab, BrowserTab::back);
        let (page, title) = shows(tab);
        assert_eq!(title, "/1");
        assert_eq!(tab.take_scroll_restore(page).unwrap().anchor.block, 40);
        // It is a page as any other from then on: one that leads elsewhere is where that is.
        site.answer("/1", Reply::redirect(302, &to));
        visit(tab, BrowserTab::reload);
        assert_eq!(tab.address().unwrap().url(), to);
        assert!(!says(&tabs).contains(&site.url("/1")), "{}", says(&tabs));
    }
}

/// The site asks another one who the user is, and that leads back to it.
#[test]
fn a_page_that_comes_after_a_way_round_is_where_it_was_left() {
    let (site, idp) = (site(), Site::start("localhost"));
    let (away, back) = (idp.url("/who"), site.url("/back"));
    let page = Reply::frames(sites::document("/1", "/1", &[]));
    site.route("/1", {
        let is_known = std::sync::atomic::AtomicBool::new(false);
        move |_| match is_known.swap(true, std::sync::atomic::Ordering::SeqCst) {
            true => page.clone(),
            false => Reply::redirect(302, &away),
        }
    });
    idp.answer("/who", Reply::redirect(302, &back));
    site.answer("/back", Reply::redirect(302, "/1"));
    let left = format!(
        r#"{{"address":"{}","block":40,"offset":320}}"#,
        site.url("/1")
    );
    let browser = Browser::scripted(&ScriptedFactory::new());
    let mut tabs = started(&browser, &left_at(&left));
    let tab = tabs.active_mut();
    visit(tab, BrowserTab::reopen);
    let (page, title) = shows(tab);
    assert_eq!((title.as_str(), idp.seen().len()), ("/1", 1));
    assert_eq!(tab.take_scroll_restore(page).unwrap().anchor.block, 40);
    assert_eq!(tab.history().current().unwrap().left, None);
}

#[test]
fn a_page_that_comes_as_the_next_one_after_all_is_there_once() {
    let site = site();
    site.answer(
        "/login",
        Reply::frames(sites::document("/login", "Sign in", &[])),
    );
    site.answer("/1", Reply::redirect(302, "/login"));
    let browser = Browser::scripted(&ScriptedFactory::new());
    let one = |path: &str| format!(r#"{{"address":"{}"}}"#, site.url(path));
    let mut tabs = started(&browser, &left_at(&one("/1")));
    visit(tabs.active_mut(), BrowserTab::reopen);
    // Asked for once more it leads there again, and what was left stays.
    visit(tabs.active_mut(), |t| t.submit(&site.url("/1")));
    let there = left_at(&[one("/1"), one("/login")].join(","));
    assert_eq!(says(&tabs), called(&there, "Sign in"));
    site.answer("/1", Reply::frames(sites::document("/1", "/1", &[])));
    visit(tabs.active_mut(), |t| t.submit(&site.url("/1")));
    let there = ["/login", "/login", "/1"].map(one).join(",");
    assert_eq!(says(&tabs), called(&left_at(&there), "/1"));
}

/// A search is known by what it was asked, wherever its site has the results: no start asks it again by itself,
/// also when the browser has another search by then, and nothing is done ahead for what the results link to.
#[test]
fn a_search_that_led_elsewhere_is_one_after_any_start() {
    let (site, www) = (site(), Site::start("localhost"));
    let own = |url: String| {
        let of = move |name: &str| (name == vars::SEARCH_URL).then(|| url.clone());
        ProviderRegistry::configured(&of).unwrap()
    };
    let search = own(site.url("/find?q={q}"));
    let results = || Reply::frames(sites::document("/landed", "Found", &["/1"]));
    site.answer("/landed", results());
    www.answer("/find", results());
    for to in [site.url("/landed?for=tide"), www.url("/find?q=tide")] {
        site.answer("/find", Reply::redirect(302, &to));
        let browser = Browser::scripted(&ScriptedFactory::new());
        let mut tabs = browser.tabs();
        let tab = tabs.ids().next().unwrap();
        // The window notes it as the load begins.
        let mut nav = tabs.active_mut().submit(&site.url("/find?q=tide"));
        while let Some(on) = nav.take() {
            tabs.note_search(tab, &search);
            let result = block_on(on.future);
            nav = match tabs.active_mut().finished(on.generation, result) {
                Finished::Continue(next) => Some(next),
                _ => None,
            };
        }
        assert_eq!(tabs.active().address().unwrap().url(), to);
        assert_eq!(shows(tabs.active_mut()).1, "Found");
        let href = "/1";
        let to_link = MayGo::InView { tab, href };
        let ahead = tabs.may_go_with(to_link, &search).map(|_| ());
        assert_eq!(ahead, Err(NotAhead::OfResults));
        for registry in [&search, &ProviderRegistry::default(), &search] {
            let text = says(&tabs);
            assert!(text.contains(r#""search":"asked""#), "{text}");
            tabs = browser.tabs();
            tabs.have_again(from_text(text.as_bytes()).unwrap(), registry);
            let tab = tabs.ids().next().unwrap();
            let asks = tabs.asks_a_search(tab, registry);
            assert_eq!(asks, Some(AsksASearch::ForResults), "{to}");
        }
    }
}

/// The results an earlier run left are on another site by now, and nothing landed there: what the user opens there
/// then is of the same passage, and a search as they were.
#[test]
fn results_that_lead_elsewhere_without_landing_are_what_they_were() {
    let (site, www) = (site(), Site::start("localhost"));
    let there = www.url("/find?of=tide");
    site.answer("/find", Reply::redirect(302, &there));
    www.answer("/find", Reply::not_found());
    let results = format!(
        r#"{{"pages":[{{"address":"{}","search":"asked","text_of":[0]}}]}}"#,
        site.url("/find?q=tide")
    );
    let read = format!(r#"{{"pages":[{{"address":"{}"}}]}}"#, site.url("/1"));
    let text = format!(r#"{{"version":1,"desks":[{{"tabs":[{read},{results}]}}]}}"#);
    let browser = Browser::scripted(&ScriptedFactory::new());
    let mut tabs = started(&browser, &text);
    let [read, results] = tabs.ids().collect::<Vec<_>>()[..] else {
        panic!("two tabs")
    };
    let tab = tabs.tab_mut(results).unwrap();
    assert!(matches!(
        visit(tab, BrowserTab::reopen),
        LoadState::Failed { .. }
    ));
    assert_eq!(tab.address().unwrap().url(), site.url("/find?q=tide"));
    let page = Reply::frames(sites::document("/find", "Found", &[]));
    www.answer("/find", page);
    visit(tab, |t| t.submit(&there));
    assert_eq!(shows(tab).1, "Found");
    for _ in 0..2 {
        assert!(!tabs.is_off_limits(results));
        tabs.apply(StageMove::ToggleLock(read)).unwrap();
        assert!(tabs.is_off_limits(results));
        tabs.apply(StageMove::ToggleLock(read)).unwrap();
        let registry = ProviderRegistry::default();
        let asks = tabs.asks_a_search(results, &registry);
        assert_eq!(asks, Some(AsksASearch::ForResults));
        let text = says(&tabs);
        assert_eq!(text.matches(r#""search":"asked""#).count(), 2, "{text}");
        tabs = started(&browser, &text);
        assert!(tabs.ids().eq([read, results]));
    }
}

/// Whoever types an address that opens in the browser of the system stays where they were: at a search that
/// waits, and that nobody asked for.
#[test]
fn a_search_goes_on_waiting_when_what_was_typed_there_opens_elsewhere() {
    let (site, other) = (site(), Site::start("localhost"));
    let mode = WebFallbackMode::BrandedAppShell {
        primary_rust_origin: site.origin.clone(),
        allowed_html_hosts: vec![],
        unlisted: UnlistedHtml::OpenExternally,
    };
    other.answer("/html", Reply::html("<p>a page</p>"));
    let browser = Browser::new(mode, &[], Some(ScriptedFactory::new()), 8, false);
    let page = |path: &str| {
        let address = site.url(path);
        format!(r#"{{"address":"{address}","search":"asked","block":40,"offset":320}}"#)
    };
    let left = left_at(&[page("/1"), page("/find?q=tide")].join(","));
    let mut tabs = started(&browser, &left);
    let tab = tabs.active_mut();
    assert!(tab.waits());
    visit(tab, |t| t.submit(&other.url("/html")));
    assert_eq!(browser.opened_outside(), [other.url("/html")]);
    assert!(tab.waits());
    assert_eq!(says(&tabs), left);
    // Also when they go to another page of the tab that opens there by now.
    site.answer("/1", Reply::redirect(302, &other.url("/html")));
    visit(tabs.active_mut(), BrowserTab::back);
    assert_eq!(browser.opened_outside(), [other.url("/html")]);
    assert!(tabs.active().waits());
    assert_eq!(says(&tabs), left);
    assert!(site.seen_at("/find").is_empty());
    // It is there to be loaded still.
    site.answer(
        "/find",
        Reply::frames(sites::document("/find", "Found", &[])),
    );
    visit(tabs.active_mut(), BrowserTab::reload);
    assert_eq!(shows(tabs.active_mut()).1, "Found");
}

/// A web view goes to other pages by itself. Of each it is known whether its address is that of results, and one
/// that is at the same path as these is an ordinary page.
#[test]
fn a_search_in_a_web_view_is_one_and_an_article_beside_it_is_none() {
    let site = site();
    for path in ["/wiki", "/find"] {
        site.answer(path, Reply::html("<p>a page</p>"));
    }
    let own = |path: &str| {
        let url = site.url(path);
        let of = move |name: &str| (name == vars::SEARCH_URL).then(|| url.clone());
        ProviderRegistry::configured(&of).unwrap()
    };
    let factory = ScriptedFactory::new();
    let browser = Browser::scripted(&factory);
    for (search, first, on, is) in [
        (
            "/wiki?find={q}",
            "/wiki?find=tide",
            "/wiki?page=start",
            false,
        ),
        ("/find?q={q}", "/wiki", "/find?q=tide", true),
    ] {
        let search = own(search);
        let mut tabs = browser.tabs();
        let tab = tabs.ids().next().unwrap();
        visit(tabs.active_mut(), |t| t.submit(&site.url(first)));
        tabs.note_search(tab, &search);
        let view = factory.last().unwrap();
        view.run_pending();
        assert!(tabs.serve_web().is_empty());
        view.load(&site.url(on));
        view.run_pending();
        assert!(tabs.serve_web().is_empty());
        tabs.note_searches_in_web_views(&search);
        assert_eq!(tabs.active().address().unwrap().url(), site.url(on));
        let text = says(&tabs);
        for registry in [&search, &ProviderRegistry::default()] {
            let mut tabs = browser.tabs();
            tabs.have_again(from_text(text.as_bytes()).unwrap(), registry);
            let tab = tabs.ids().next().unwrap();
            let asks = tabs.asks_a_search(tab, registry);
            assert_eq!(asks, is.then_some(AsksASearch::ForResults), "{on}");
        }
    }
}

/// `left` with a tab that was called `name`.
fn called(left: &str, name: &str) -> String {
    let mut described = from_text(left.as_bytes()).unwrap();
    if let Holds::Page { title, .. } = &mut described.desks[0].tabs[0].holds {
        *title = Some(name.to_owned());
    }
    to_text(&described)
}

/// A tab that was left at an HTML page, 300 pixels down, which was called "Orders": how it says so.
fn left_at_html(url: &str) -> String {
    let left = left_at(&format!(r#"{{"address":"{url}","x":0.0,"y":300.0}}"#));
    called(&left, "Orders")
}

/// The view of the tab, once it loaded `url` and said what is there is called.
fn loads(
    factory: &ScriptedFactory,
    tab: &mut BrowserTab,
    url: &str,
    title: &str,
) -> ScriptedSurface {
    let view = factory.last().unwrap();
    view.load(url);
    view.set_title(title);
    assert!(tab.serve_web().is_none());
    view
}

#[test]
fn an_html_page_that_leads_elsewhere_keeps_its_address_its_place_and_its_title() {
    let site = site();
    let (html, login) = (site.url("/html"), site.url("/login"));
    site.answer("/login", Reply::html("<p>sign in</p>"));
    let left = left_at_html(&html);
    let start = || {
        let factory = ScriptedFactory::new();
        let browser = Browser::scripted(&factory);
        let mut tabs = started(&browser, &left);
        visit(tabs.active_mut(), BrowserTab::reopen);
        (factory, tabs)
    };
    let top = Scroll::default();

    // The site leads there when the browser asks it.
    site.answer("/html", Reply::redirect(302, "/login"));
    let (factory, mut tabs) = start();
    let config = factory.last().unwrap().config();
    assert_eq!((config.url, config.scroll), (login.clone(), top));
    assert!(tabs.active().title().starts_with("login"));
    assert_eq!(says(&tabs), left);
    let view = loads(&factory, tabs.active_mut(), &login, "Sign in");
    view.scroll_to(Scroll { x: 0.0, y: 40.0 });
    assert!(tabs.active_mut().serve_web().is_none());
    assert_eq!(tabs.active().title(), "Sign in");
    assert_eq!(says(&tabs), left);
    // Loaded again it is the other page again, and called that meanwhile.
    let nav = tabs.active_mut().reload().unwrap();
    assert_eq!(tabs.active().title(), "Orders");
    assert_eq!(tabs.active().address().unwrap().url(), html);
    sites::settle(tabs.active_mut(), nav);
    assert_eq!(factory.last().unwrap().config().url, login);
    assert_eq!(says(&tabs), left);

    // Or only when the web view does, whose cookies are its own.
    site.answer("/html", Reply::html("<p>long</p>"));
    let (factory, mut tabs) = start();
    let config = factory.last().unwrap().config();
    assert_eq!((config.url, config.scroll.y), (html.clone(), 300.0));
    assert_eq!(says(&tabs), left);
    loads(&factory, tabs.active_mut(), &login, "Sign in");
    assert_eq!(tabs.active().address().unwrap().url(), login);
    assert_eq!(tabs.active().history().current().unwrap().web_scroll(), top);
    assert_eq!(tabs.active().title(), "Sign in");
    assert_eq!(says(&tabs), left);
    // Signed in, the page there leads back by itself.
    loads(&factory, tabs.active_mut(), &html, "Orders of today");
    let there = says(&tabs);
    assert!(
        there.contains("Orders of today") && !there.contains("300.0"),
        "{there}"
    );
    assert_eq!(tabs.active().history().entries().len(), 2);

    // The other way round: the web view has what the browser has not.
    site.answer("/html", Reply::redirect(302, "/login"));
    let (factory, mut tabs) = start();
    loads(&factory, tabs.active_mut(), &html, "Orders of today");
    assert_eq!(tabs.active().title(), "Orders of today");
    assert_eq!(tabs.active().history().entries().len(), 1);
    assert_eq!(tabs.active().history().current().unwrap().left, None);
}

/// While the page that was left is asked for once more, the one the site led to can still be there: the tab is
/// called as what it shows.
#[test]
fn the_page_that_is_still_there_is_not_called_as_the_one_that_was_left() {
    let site = site();
    site.answer(
        "/login",
        Reply::frames(sites::document("/login", "Sign in", &[])),
    );
    site.answer("/html", Reply::redirect(302, "/login"));
    let browser = Browser::scripted(&ScriptedFactory::new());
    let mut tabs = started(&browser, &left_at_html(&site.url("/html")));
    visit(tabs.active_mut(), BrowserTab::reopen);
    let services = ProviderRegistry::default();
    let service = services.get(ProviderId::Local).unwrap().ai().unwrap();
    assert!(tabs.select(0));
    let there = tabs.ids().next().unwrap();
    let talk = tabs.open_ai_beside(Some(there), service).unwrap().opens[0].0;
    // It does not come before this is over.
    let _held = site.answer_later("/html", Reply::redirect(302, "/login"));
    let tab = tabs.tab_mut(there).unwrap();
    let _nav = tab.reload().unwrap();
    assert_eq!(tab.title(), "Sign in");
    assert_eq!(shows(tab).1, "Sign in");
    assert_eq!(tab.kept_title().as_deref(), Some("Orders"));
    let chip = &tabs.chips(talk, &[])[0];
    assert_eq!(chip.title, "Sign in");
}

/// What the site led to goes on out of the browser: the tab is where it was, which is what was left.
#[test]
fn a_tab_that_stays_where_it_was_asks_for_the_page_that_was_left() {
    let (site, idp) = (site(), Site::start("localhost"));
    idp.answer(
        "/login",
        Reply::frames(sites::document("/login", "Sign in", &[])),
    );
    site.answer("/1", Reply::redirect(302, &idp.url("/login")));
    let shell = WebFallbackMode::BrandedAppShell {
        primary_rust_origin: site.origin.clone(),
        allowed_html_hosts: Vec::new(),
        unlisted: UnlistedHtml::OpenExternally,
    };
    let factory = Some(ScriptedFactory::new());
    let browser = Browser::new(shell, &[&idp.origin], factory, 8, false);
    let left = left_at(&format!(r#"{{"address":"{}"}}"#, site.url("/1")));
    let mut tabs = started(&browser, &left);
    visit(tabs.active_mut(), BrowserTab::reopen);
    let asked = site.seen_at("/1").len();
    let other = Site::start("localhost");
    other.answer("/form", Reply::html("<form></form>"));
    visit(tabs.active_mut(), |t| t.submit(&other.url("/form")));
    assert_eq!(browser.opened_outside(), [other.url("/form")]);
    assert_eq!(shows(tabs.active_mut()).1, "Sign in");
    assert_eq!(site.seen_at("/1").len(), asked + 1);
    assert_eq!(says(&tabs), left);
}

#[test]
fn a_page_is_called_as_it_was_until_it_is_there() {
    let site = site();
    let html = site.url("/html");
    let left = left_at_html(&html);
    let start = || {
        let factory = ScriptedFactory::new();
        let browser = Browser::scripted(&factory);
        let tabs = started(&browser, &left);
        (factory, browser, tabs)
    };
    let (factory, _browser, mut tabs) = start();
    let is_called = |tabs: &Tabs, title: &str| {
        assert_eq!(tabs.active().title(), title);
        assert_eq!(says(tabs), left, "{title}");
    };
    is_called(&tabs, "Orders");
    let nav = tabs.active_mut().reopen().unwrap();
    is_called(&tabs, "Orders");
    sites::settle(tabs.active_mut(), nav);
    is_called(&tabs, "Orders");
    // The page is there, and has none of its own.
    let view = factory.last().unwrap();
    view.run_pending();
    assert!(tabs.active_mut().serve_web().is_none());
    assert!(tabs.active().title().starts_with("html"));
    assert!(!says(&tabs).contains("Orders"));
    // Nor is it called that again when it is loaded once more.
    let _nav = tabs.active_mut().reload().unwrap();
    assert!(tabs.active().title().starts_with("html"));

    // It does not come: the server has none, the user stops it, or nobody is there.
    let (_factory, _browser, mut tabs) = start();
    site.answer("/html", Reply::not_found());
    for load in [BrowserTab::reopen, BrowserTab::reload] {
        let state = visit(tabs.active_mut(), load);
        assert!(matches!(state, LoadState::Failed { .. }), "{state:?}");
        is_called(&tabs, "Orders");
        let _nav = load(tabs.active_mut());
        tabs.active_mut().stop();
        is_called(&tabs, "Orders");
    }
    // A document came in its place, which calls itself something else.
    let now = "What is open today";
    site.answer("/html", Reply::frames(sites::document("/html", now, &[])));
    let nav = tabs.active_mut().reload().unwrap();
    let result = block_on(nav.future);
    assert_eq!(tabs.active().title(), now, "before its load reported back");
    assert!(tabs.active_mut().finished(nav.generation, result).taken());
    assert!(says(&tabs).contains(now) && !says(&tabs).contains("Orders"));
    let _nav = tabs.active_mut().reload().unwrap();
    assert_eq!(tabs.active().title(), now);
}

/// The runtime tab has another page of the same site, which is not the one to load.
#[test]
fn a_page_that_did_not_come_is_loaded_again_and_not_the_one_before_it() {
    let site = site();
    let browser = Browser::scripted(&ScriptedFactory::new());
    let mut tab = browser.tab();
    visit(&mut tab, |t| t.submit(&site.url("/1")));
    let state = visit(&mut tab, |t| t.submit(&site.url("/4")));
    assert!(matches!(state, LoadState::Failed { .. }), "{state:?}");
    site.answer("/4", Reply::frames(sites::document("/4", "/4", &[])));
    visit(&mut tab, BrowserTab::reload);
    assert_eq!(shows(&mut tab).1, "/4");
    assert_eq!(tab.address().unwrap().url(), site.url("/4"));
    assert_eq!(site.seen_at("/1").len(), 1);
}

/// The page `/app` is answered from another address, as where a server leads there.
struct LedTo(frames::Server, &'static str);

impl Fetcher for LedTo {
    fn fetch(&self, mut request: Request) -> LocalFuture<Result<Response, FetchError>> {
        if request.url.ends_with("/app") {
            request.url = format!("{}{}", frames::ORIGIN, self.1);
        }
        self.0.fetch(request)
    }
}

/// The first frame of an interactive page is there before the browser knows where its load ended.
#[test]
fn the_first_frame_of_another_page_is_not_scrolled_to_the_place_that_was_left() {
    let mut tree = Tree::new();
    let ops = parse_ops("create 1 box\nset 1 key=\"first\"\nroot 1").unwrap();
    tree.apply_snapshot(&encode(&ops), &Limits::DEFAULT)
        .unwrap();
    let page = frames::GuestSpec::page("/app").frame(&tree.snapshot());
    let page = page.encode();
    // Whether the module is still on its way, or there is none: then the frame is all there is of the page.
    let module = rweb_protocol::http::guest_path(&frames::MODULE);
    let all = [("/app", true), ("/login", true), ("/login", false)];
    let all = [true, false]
        .into_iter()
        .flat_map(|has| all.map(|one| (has, one)));
    for (has_module, (led_to, scrolled)) in all {
        let server = frames::Server::default();
        if has_module {
            server.answer(&module, frames::Answer::fed().0);
        }
        let (answer, pipe) = frames::Answer::fed();
        server.answer(led_to, answer);
        let (net, embedder) = (Rc::new(LedTo(server, led_to)), Rc::new(DefaultEmbedder));
        let runtime = Runtime::new(net, embedder, RuntimeLimits::DEFAULT);
        let engine = rweb_guest::WasmtimeEngine::with_time_held().unwrap();
        let runtime = runtime.with_guest_engine(Rc::new(engine));
        let place = scrolled.then(|| document(3));
        let at = Address {
            origin: frames::ORIGIN.into(),
            path: "/app".into(),
        };
        let history = rweb_browser::history::History::earlier([(at, place)], 0);
        let mut tab = BrowserTab::new(Rc::new(runtime)).with_history(history);
        let mut nav = tab.reopen().unwrap();
        pipe.push(&page.head);
        pipe.push(&page.frame);
        assert!(frames::poll_on(&mut nav.future).is_none());
        // Without a place there is nothing to wait for.
        let shown = |tab: &mut BrowserTab| match tab.render() {
            PageView::Page { page, .. } => Some(page),
            PageView::Blank => None,
            other => panic!("{other:?}"),
        };
        assert_eq!(shown(&mut tab).is_none(), scrolled, "{led_to}");
        assert_eq!(tab.page_node("first").is_none(), scrolled);
        pipe.push(&page.input);
        assert_eq!(frames::poll_on(&mut nav.future).is_none(), has_module);
        let page = shown(&mut tab).expect("its first frame");
        let expected = (led_to == "/app").then(|| reader_at(3));
        assert_eq!(tab.take_scroll_restore(page), expected, "{led_to}");
    }
}

#[test]
fn the_entry_a_page_is_of_is_known_as_soon_as_the_page_is_there() {
    let site = site();
    let browser = Browser::scripted(&ScriptedFactory::new());
    let mut tab = browser.tab();
    assert_eq!(tab.entry_shown(PageId(1)), None);
    visit(&mut tab, |t| t.submit(&site.url("/1")));
    let (one, _) = shows(&mut tab);
    assert_eq!(tab.entry_shown(one), Some(0));

    // While the next one is on its way, the one before is still there.
    let page = Reply::frames(sites::document("/2", "/2", &[]));
    let answer = site.answer_later("/2", page);
    let nav = tab.submit(&site.url("/2")).unwrap();
    assert_eq!(tab.history().cursor(), Some(1));
    assert_eq!((shows(&mut tab).0, tab.entry_shown(one)), (one, Some(0)));
    // It is there, and its load did not report back yet: nothing is noted, by asking neither.
    drop(answer);
    let result = block_on(nav.future);
    let before = tab.history().clone();
    let (two, title) = shows(&mut tab);
    assert_eq!((title.as_str(), before.entries()[1].page()), ("/2", None));
    assert_eq!(
        (tab.entry_shown(two), tab.entry_shown(one)),
        (Some(1), Some(0))
    );
    assert_eq!(*tab.history(), before);
    // What is noted then is for the same entries.
    tab.note_scroll(two, reader_at(2));
    tab.note_scroll(one, reader_at(1));
    let documents = [1, 2].map(|block| Some(document(block)));
    assert_eq!(places(&tab), documents);
    assert!(tab.finished(nav.generation, result).taken());
    assert_eq!(
        (tab.entry_shown(two), tab.entry_shown(one)),
        (Some(1), Some(0))
    );

    // A page that is gone is of none.
    visit(&mut tab, |t| t.back());
    visit(&mut tab, |t| t.submit(&site.url("/3")));
    assert_eq!(
        (tab.entry_shown(two), tab.entry_shown(one)),
        (None, Some(0))
    );
    tab.close();
    assert_eq!(tab.entry_shown(one), None);
}

/// A load that was stopped leaves the page before it on screen, in the same runtime tab.
#[test]
fn a_page_that_was_stopped_has_no_place_of_the_one_that_is_still_there() {
    let site = site();
    let browser = Browser::scripted(&ScriptedFactory::new());
    let mut tabs = browser.tabs();
    visit(tabs.active_mut(), |t| t.submit(&site.url("/1")));
    let (one, _) = shows(tabs.active_mut());
    let page = || Reply::frames(sites::document("/2", "/2", &[]));
    let held = site.answer_later("/2", page());
    let nav = tabs.active_mut().submit(&site.url("/2")).unwrap();
    tabs.active_mut().stop();
    drop((nav, held));
    assert_eq!(shows(tabs.active_mut()).0, one);
    let now = |_| Some((one, document(5)));
    let kept = |tabs: &Tabs| {
        let described = from_text(to_text(&tabs.described(&now)).as_bytes()).unwrap();
        let tab = described.tabs().next().unwrap().holds.clone();
        let Holds::Page { history, title, .. } = tab else {
            panic!("{tab:?}")
        };
        let pages = history.entries().iter();
        let pages = pages.map(|e| (e.address.path.clone(), e.place()));
        (pages.collect::<Vec<_>>(), title)
    };
    let first = ("/1".to_owned(), Some(document(5)));
    let expected = (vec![first, ("/2".to_owned(), None)], None);
    assert_eq!(kept(&tabs), expected);
    // Nor once the window noted where the one that is there was scrolled to, as it does before all that
    // leaves it. What is loaded again is what was stopped.
    let tab = tabs.active_mut();
    tab.note_scroll(one, reader_at(5));
    assert_eq!(tab.entry_shown(one), Some(0));
    assert_eq!(tab.address().unwrap().path, "/2");
    assert_eq!(kept(&tabs), expected);
    site.answer("/2", page());
    visit(tabs.active_mut(), BrowserTab::reload);
    let (two, title) = shows(tabs.active_mut());
    assert_eq!(
        (title.as_str(), tabs.active().entry_shown(two)),
        ("/2", Some(1))
    );
    assert_eq!(kept(&tabs).1.as_deref(), Some("/2"));
}

/// The first frame of an interactive page at `/app`, which calls itself `title`.
fn frame_called(title: &str) -> frames::GuestBytesParts {
    let ops = format!(
        "create 1 box\ncreate 2 heading\nset 2 heading_level=1\ncreate 3 text\ntext 3 \"{title}\"\n\
         insert 2 0 3\ninsert 1 0 2\nroot 1"
    );
    let mut tree = Tree::new();
    tree.apply_snapshot(&encode(&parse_ops(&ops).unwrap()), &Limits::DEFAULT)
        .unwrap();
    let page = frames::GuestSpec::page("/app").frame(&tree.snapshot());
    page.encode()
}

/// A tab of a browser that runs interactive pages, whose modules are on their way for ever.
fn tab_with_guests(net: Rc<dyn Fetcher>, server: &frames::Server) -> BrowserTab {
    let module = rweb_protocol::http::guest_path(&frames::MODULE);
    for _ in 0..3 {
        server.answer(&module, frames::Answer::fed().0);
    }
    let runtime = Runtime::new(net, Rc::new(DefaultEmbedder), RuntimeLimits::DEFAULT);
    let engine = rweb_guest::WasmtimeEngine::with_time_held().unwrap();
    BrowserTab::new(Rc::new(runtime.with_guest_engine(Rc::new(engine))))
}

fn on_frames(path: &str) -> Address {
    Address {
        origin: frames::ORIGIN.into(),
        path: path.into(),
    }
}

/// The first frame of the page to sign in at is there before the browser knows that the site led there.
#[test]
fn a_page_that_was_left_does_not_get_the_title_of_the_one_the_site_leads_to() {
    let page = frame_called("Sign in");
    let mut title = Some("Report".to_owned());
    for quits_early in [true, false, true, false] {
        let server = frames::Server::default();
        let (answer, pipe) = frames::Answer::fed();
        server.answer("/login", answer);
        let tab = tab_with_guests(Rc::new(LedTo(server.clone(), "/login")), &server);
        let history = rweb_browser::history::History::earlier([(on_frames("/app"), None)], 0);
        let mut tab = tab.with_history(history.called(title));
        assert_eq!(tab.title(), "Report");
        let mut nav = tab.reopen().unwrap();
        pipe.push(&page.head);
        pipe.push(&page.frame);
        assert!(frames::poll_on(&mut nav.future).is_none());
        // It shows, so the tab is called by it.
        assert_eq!(tab.title(), "Sign in");
        assert_eq!(tab.kept_title().as_deref(), Some("Report"));
        if !quits_early {
            pipe.push(&page.input);
            pipe.push(&page.tail);
            pipe.close();
            let _ = frames::poll_on(&mut nav.future);
            assert_eq!(tab.title(), "Sign in");
        }
        title = tab.kept_title();
        assert_eq!(title.as_deref(), Some("Report"));
    }
}

/// Back at an interactive page that was scrolled its first frame waits, and the page before it still shows.
#[test]
fn a_frame_that_does_not_show_yet_does_not_say_what_the_tab_is_called() {
    let page = frame_called("Orders");
    let server = frames::Server::default();
    let (answer, pipe) = frames::Answer::fed();
    server.answer("/app", answer);
    let document = frames::Answer::frames(&sites::document("/doc", "Doc", &[]));
    server.answer("/doc", document);
    let mut tab = tab_with_guests(Rc::new(server.clone()), &server);
    let mut nav = tab.open(on_frames("/app"));
    for part in [&page.head, &page.frame, &page.input, &page.tail] {
        pipe.push(part);
    }
    pipe.close();
    let _ = frames::poll_on(&mut nav.future);
    let PageView::Page { page: app, .. } = tab.render() else {
        panic!("its first frame")
    };
    tab.note_scroll(app, reader_at(3));
    let mut nav = tab.open(on_frames("/doc"));
    let done = frames::poll_on(&mut nav.future).unwrap();
    assert!(tab.finished(nav.generation, done).taken());
    let (answer, pipe) = frames::Answer::fed();
    server.answer("/app", answer);
    let mut nav = tab.back().unwrap();
    pipe.push(&page.head);
    pipe.push(&page.frame);
    assert!(frames::poll_on(&mut nav.future).is_none());
    assert_eq!(shows(&mut tab).1, "Doc");
    assert_eq!(tab.title(), "Doc");
    pipe.push(&page.input);
    let _ = frames::poll_on(&mut nav.future);
    assert_eq!(tab.title(), "Orders");
}

/// The user goes on from the page to sign in at, and comes back to what was left.
#[test]
fn what_was_left_has_its_title_when_the_user_comes_back_to_it() {
    let site = site();
    let login = || Reply::frames(sites::document("/login", "Sign in", &["/2"]));
    site.answer("/login", login());
    site.answer("/1", Reply::redirect(302, "/login"));
    let page = format!(
        r#"{{"address":"{}","block":9,"offset":64}}"#,
        site.url("/1")
    );
    let left = called(&left_at(&page), "Report");
    let browser = Browser::scripted(&ScriptedFactory::new());
    let mut tabs = started(&browser, &left);
    visit(tabs.active_mut(), BrowserTab::reopen);
    assert_eq!(says(&tabs), left);
    visit(tabs.active_mut(), |t| t.follow_link("/2").ok());
    visit(tabs.active_mut(), BrowserTab::back);
    let tab = tabs.active();
    assert_eq!(tab.title(), "Sign in");
    assert_eq!(tab.kept_title().as_deref(), Some("Report"));
    let (at, place) = tab.history().current().unwrap().kept(None);
    assert_eq!(at.url(), site.url("/1"));
    assert!(matches!(place, Some(Place::Document(at, _)) if at.block == 9));
}

/// A page whose program does not come shows its first frame. To load it again is to go on with it there.
#[test]
fn a_page_whose_program_did_not_come_is_loaded_again_where_it_is_read() {
    let page = frame_called("Orders");
    let module = rweb_protocol::http::guest_path(&frames::MODULE);
    let server = frames::Server::default();
    let has_page = || {
        let parts = [&page.head, &page.frame, &page.input, &page.tail];
        let all: Vec<u8> = parts.into_iter().flatten().copied().collect();
        server.answer("/app", frames::Answer::frames(&all));
        server.answer(&module, frames::Answer::full(404, "text/plain", b""));
    };
    let runtime = Runtime::new(
        Rc::new(server.clone()),
        Rc::new(DefaultEmbedder),
        RuntimeLimits::DEFAULT,
    );
    let engine = rweb_guest::WasmtimeEngine::with_time_held().unwrap();
    let mut tab = BrowserTab::new(Rc::new(runtime.with_guest_engine(Rc::new(engine))));
    let loads = |tab: &mut BrowserTab, mut nav: rweb_browser::tab::Nav| {
        let done = frames::poll_on(&mut nav.future).expect("it ends");
        assert!(tab.finished(nav.generation, done).taken());
        assert!(matches!(tab.load_state(), LoadState::Failed { .. }));
        match tab.render() {
            PageView::Page { page, .. } => page,
            other => panic!("not its first frame: {other:?}"),
        }
    };
    has_page();
    let nav = tab.open(on_frames("/app"));
    let app = loads(&mut tab, nav);
    assert_eq!(tab.take_scroll_restore(app), None);
    for _ in 0..2 {
        tab.note_scroll(app, reader_at(3));
        has_page();
        let nav = tab.reload().unwrap();
        let app = loads(&mut tab, nav);
        assert_eq!(tab.take_scroll_restore(app), Some(reader_at(3)));
    }
}
