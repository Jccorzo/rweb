//! The tabs a browser had when it was quit, in one that is started again, without a window
//! (`rweb_browser::tabs::Tabs::described` and `have_again`): the pages are asked for when their tabs are
//! told to load them and not before, and each is where it was left.

mod sites;

use rweb_browser::ahead::{MayGo, NotAhead};
use rweb_browser::desks::StageMove;
use rweb_browser::history::{Entry, Place};
use rweb_browser::providers::ProviderRegistry;
use rweb_browser::tab::{BrowserTab, PageOutput, PageView};
use rweb_browser::tabs::{Holds, Tabs};
use rweb_flow::fenwick::ScrollAnchor;
use rweb_flow::units::Lu;
use rweb_runtime::PageId;
use rweb_webview::scripted::ScriptedFactory;
use rweb_webview::surface::Scroll;
use sites::{Browser, Reply, Site, block_on, visit};

fn anchor(block: usize) -> ScrollAnchor {
    ScrollAnchor {
        block,
        offset: Lu::whole_px(30),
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
    tabs.active_mut().note_scroll(page, anchor(1));
    visit(tabs.active_mut(), |t| t.submit(&site.url("/2")));
    let (page, _) = shows(tabs.active_mut());
    tabs.active_mut().note_scroll(page, anchor(2));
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
    view.scroll_to(offset);
    view.run_pending();
    assert!(tabs.serve_web().is_empty());

    let now = |tab| (tab == 1).then_some((reads, anchor(9)));
    let described = tabs.described(&now);
    assert_eq!(tabs.described(&now), described, "nothing moved for that");
    let held: Vec<_> = described.tabs().map(|tab| tab.holds.clone()).collect();
    let [
        Holds::Page {
            history,
            now: Some((1, place)),
            title: None,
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
        (history, *place),
        (tabs.tab(1).unwrap().history(), anchor(9))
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
    let documents = [1, 9].map(|block| Some(Place::Document(anchor(block))));
    assert_eq!(places(tabs.tab(ids[0]).unwrap())[..2], documents);
    assert_eq!(tabs.tab(ids[1]).unwrap().title(), "Orders of today");
    let typed = |tabs: &Tabs| tabs.may_go(MayGo::Typed(&site.url("/2"))).map(|_| ());
    assert_eq!(typed(&tabs), Err(NotAhead::NeverShown));
    assert_eq!((site.seen().len(), factory.surfaces().len()), (seen, 0));

    let tab = tabs.tab_mut(ids[0]).unwrap();
    visit(tab, BrowserTab::reopen);
    let (page, title) = shows(tab);
    assert_eq!((title.as_str(), tab.is_reached()), ("/2", true));
    assert_eq!(tab.take_scroll_restore(page), Some(anchor(9)));
    assert_eq!(site.seen().len(), seen + 1);
    assert_eq!(site.seen().last().unwrap().path(), "/2");
    // The site was heard from now, and back leads where it led.
    assert_eq!(typed(&tabs), Ok(()));
    let tab = tabs.tab_mut(ids[0]).unwrap();
    visit(tab, BrowserTab::back);
    let (page, title) = shows(tab);
    assert_eq!(title, "/1");
    assert_eq!(tab.take_scroll_restore(page), Some(anchor(1)));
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
    assert!(tab.title().ends_with("/html"), "{}", tab.title());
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
    tab.note_scroll(two, anchor(2));
    tab.note_scroll(one, anchor(1));
    let documents = [1, 2].map(|block| Some(Place::Document(anchor(block))));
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
