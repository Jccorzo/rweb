//! A window's desks and stage without a window (`rweb_browser::tabs::Tabs` over
//! `rweb_browser::desks`): pages that stay when their squares are docked, results of a search in
//! one square with its history and the cookies of a link, squares that are read for others or
//! locked, what is done ahead where several squares show, the web surfaces of what is on screen,
//! and a find through all of it.

mod sites;

mod fixture;

use std::collections::BTreeMap;
use std::rc::Rc;

use rweb::data::PageData;
use rweb::doc::{DocBlock, Document, InlineSpan};
use rweb_browser::address::Address;
use rweb_browser::ahead::{Ahead, MayGo, NotAhead};
use rweb_browser::bsp::{DropAction, MAX_STAGE_TILES, SplitSide, TileRect};
use rweb_browser::closed::{Kept, MAX_CLOSED};
use rweb_browser::desks::{
    ContextRefused, MobileStageMode, NARROW_PX, StageEffect, StageMove, StageRefused,
};
use rweb_browser::embedder::BrowserEmbedder;
use rweb_browser::find::{
    NotSearched, STAGE_FIND, Searched, StageFind, StageFindEvent, StageSearch, StepTo, find_in_page,
};
use rweb_browser::flight::FlightDir;
use rweb_browser::history::LeftAt;
use rweb_browser::tab::{BrowserTab, PageOutput, PageView, Slot};
use rweb_browser::tabs::{Meanwhile, Tabs};
use rweb_browser::text_size::{NoSuchSize, TextSize};
use rweb_browser::urlbar::TypingEvent;
use rweb_browser::web::TabKey;
use rweb_flow::fenwick::ScrollAnchor;
use rweb_flow::find::{FindTicket, search as search_in};
use rweb_flow::flat::DocIndex;
use rweb_flow::flow::FindSummary;
use rweb_flow::units::Lu;
use rweb_protocol::{Capability, CapabilityMask};
use rweb_runtime::PageId;
use rweb_runtime::ahead::NotFetched;
use rweb_runtime::caps::Answer as Choice;
use rweb_view::{Limits, Tree, encode, parse_ops};
use rweb_webview::scripted::{Call, ScriptedFactory, ScriptedSurface};
use rweb_webview::surface::{Scroll, SurfaceGeneration};
use sites::frames::{self as support, Answer, ORIGIN, Server};
use sites::{Browser, Reply, Site, settle, visit};

/// A site with the document pages `paths`, each titled as its path and linking to `/next`.
fn site(host: &str, paths: &[&str]) -> Site {
    let site = Site::start(host);
    for path in paths {
        let page = sites::document(path, path, &["/next"]);
        site.answer(path, Reply::frames(page));
    }
    site
}

fn title(tab: &mut BrowserTab) -> String {
    match tab.render() {
        PageView::Page {
            output: PageOutput::Document(d),
            ..
        } => d.title.unwrap_or_default(),
        other => panic!("not a document page: {other:?}"),
    }
}

fn path(tab: &BrowserTab) -> &str {
    tab.address().map_or("", |a| a.path.as_str())
}

/// Makes a move, and carries out what it has a tab load.
fn go(tabs: &mut Tabs, mv: StageMove) -> Vec<StageEffect> {
    let effects = tabs.apply(mv).expect("a move that is made");
    for effect in &effects {
        if let StageEffect::Navigate { tab, link } = effect {
            let page = tabs.tab_mut(*tab).expect("the tab it names");
            let nav = page.open_link(link.clone());
            settle(page, nav);
        }
    }
    effects
}

/// A stage of one square for each of `paths` of `site`, tabs 1, 2, ..., the last one active.
fn stage_of(browser: &Browser, site: &Site, paths: &[&str]) -> Tabs {
    let mut tabs = browser.tabs();
    for (i, path) in paths.iter().enumerate() {
        if i > 0 {
            go(&mut tabs, StageMove::Open { beside: None });
        }
        visit(tabs.active_mut(), |t| t.submit(&site.url(path)));
    }
    tabs
}

fn active(tabs: &Tabs) -> TabKey {
    tabs.desks().current().active().unwrap()
}

#[test]
fn a_square_docked_for_a_fifth_keeps_its_page() {
    let paths = ["/1", "/2", "/3", "/4"];
    let site = site("127.0.0.1", &paths);
    let b = Browser::scripted(&ScriptedFactory::new());
    let mut tabs = stage_of(&b, &site, &paths);
    let effects = go(&mut tabs, StageMove::Open { beside: None });
    let expected = [StageEffect::AutoDocked(1), StageEffect::Opened(5)];
    assert_eq!(effects, expected);
    assert_eq!((tabs.len(), active(&tabs)), (5, 5));
    assert!(!tabs.desks().is_on_screen(1));
    assert_eq!(title(tabs.tab_mut(1).unwrap()), "/1");
    // Back on the stage, it is the page it was: nothing is asked for again.
    go(&mut tabs, StageMove::Close(5));
    let pull = StageMove::PullToStage {
        tab: 1,
        drop: Some((3, DropAction::Split(SplitSide::Left))),
        ratio: None,
    };
    assert_eq!(go(&mut tabs, pull), [StageEffect::FlyToStage(1)]);
    assert_eq!(title(tabs.active_mut()), "/1");
    assert_eq!(site.seen_at("/1").len(), 1);
}

#[test]
fn results_open_in_one_square_with_its_history_and_the_cookies_of_a_link() {
    let search = Site::start("127.0.0.1");
    let found = Site::start("localhost");
    for path in ["/a", "/b", "/c"] {
        let page = Reply::frames(sites::document(path, path, &[]));
        let page = page.set_cookie("strict=1; SameSite=Strict; Path=/");
        found.answer(path, page.set_cookie("lax=1; SameSite=Lax; Path=/"));
    }
    let results = [found.url("/a"), found.url("/b"), found.url("/c")];
    let links: Vec<&str> = results.iter().map(String::as_str).collect();
    let page = sites::document("/search", "Results", &links);
    search.answer("/search", Reply::frames(page));
    let b = Browser::scripted(&ScriptedFactory::new());
    let mut tabs = stage_of(&b, &search, &["/search"]);

    let open = |tabs: &mut Tabs, href: &str, force_split| {
        let link = tabs.tab_mut(1).unwrap().read_link(href).unwrap();
        let mv = StageMove::OpenSearchResult {
            search: 1,
            link,
            force_split,
        };
        go(tabs, mv).len()
    };
    assert_eq!(open(&mut tabs, links[0], false), 2);
    assert_eq!(open(&mut tabs, links[1], false), 1, "nothing new opened");
    assert_eq!(tabs.len(), 2);
    assert_eq!(title(tabs.tab_mut(2).unwrap()), "/b");
    // The search is where it was, and active.
    assert_eq!((active(&tabs), path(tabs.active())), (1, "/search"));
    assert_eq!(search.seen().len(), 1);
    // The second result was asked for as a link of another site's page is.
    let seen = found.seen_at("/b");
    assert!(seen[0].has_cookie("lax") && !seen[0].has_cookie("strict"));

    // One in a square of its own leaves the companion, and what it went through, alone.
    assert_eq!(open(&mut tabs, links[2], true), 2);
    assert_eq!(path(tabs.tab(3).unwrap()), "/c");
    let companion = tabs.tab_mut(2).unwrap();
    assert_eq!(path(companion), "/b");
    visit(companion, BrowserTab::back);
    assert_eq!(title(companion), "/a");
    assert!(!companion.history().can_go_back());

    // A link that is none goes nowhere, and says so.
    let refused = tabs.active_mut().read_link("javascript:alert(1)");
    assert!(refused.is_err());
}

#[test]
fn a_locked_square_is_never_handed_out() {
    let site = site("127.0.0.1", &["/1", "/2"]);
    let b = Browser::scripted(&ScriptedFactory::new());
    let mut tabs = stage_of(&b, &site, &["/1", "/2"]);
    let read = |tabs: &mut Tabs, reader| tabs.read_square(reader, 1).map(title);
    assert_eq!(read(&mut tabs, Some(2)), Ok("/1".into()));
    assert_eq!(read(&mut tabs, None), Ok("/1".into()));
    go(&mut tabs, StageMove::ToggleLock(1));
    for reader in [Some(2), None] {
        assert_eq!(read(&mut tabs, reader), Err(ContextRefused::SquareLocked));
    }
    // The user sees and uses it as before.
    assert!(tabs.desks().is_on_screen(1));
    assert_eq!(title(tabs.tab_mut(1).unwrap()), "/1");
    go(&mut tabs, StageMove::ToggleLock(1));
    go(&mut tabs, StageMove::DockToBar(1));
    assert_eq!(read(&mut tabs, None), Err(ContextRefused::NotOnScreen));
}

#[test]
fn the_pointer_fetches_ahead_in_any_square_and_links_in_view_in_the_active_one() {
    let site = site("127.0.0.1", &["/1", "/2", "/next"]);
    let b = Browser::scripted(&ScriptedFactory::new());
    let mut tabs = stage_of(&b, &site, &["/1", "/2"]);
    let href = "/next";
    let link = |tab| MayGo::Link { tab, href };
    let in_view = |tab| MayGo::InView { tab, href };
    // Nothing is fetched until what is returned is polled.
    let why = |tabs: &Tabs, to| tabs.may_go(to).err();
    assert_eq!(why(&tabs, in_view(1)), Some(NotAhead::NotActive));
    assert!(matches!(tabs.may_go(link(1)), Ok(Ahead::Page(_))));
    assert!(matches!(tabs.may_go(in_view(2)), Ok(Ahead::Page(_))));
    // A link that leaves the origin is connected to when the user points at it, not in view.
    let href = "http://localhost:9/";
    let away = MayGo::InView { tab: 2, href };
    let other = NotAhead::NotFetched(NotFetched::OtherOrigin);
    assert_eq!(why(&tabs, away), Some(other));

    go(&mut tabs, StageMove::Focus(1));
    assert_eq!(why(&tabs, in_view(2)), Some(NotAhead::NotActive));
    assert_ne!(why(&tabs, in_view(1)), Some(NotAhead::NotActive));
    // Not from the bar, nor from another desk, nor from a tab there is not.
    go(&mut tabs, StageMove::DockToBar(2));
    assert_eq!(why(&tabs, link(2)), Some(NotAhead::Hidden));
    go(&mut tabs, StageMove::SwitchDesk(1));
    assert_eq!(why(&tabs, link(1)), Some(NotAhead::Hidden));
    assert_eq!(why(&tabs, in_view(1)), Some(NotAhead::Hidden));
    assert_eq!(why(&tabs, link(99)), Some(NotAhead::NotShowing));
    // An address the user was at is one on whatever desk that was.
    let typed = MayGo::Typed(&site.origin);
    assert!(matches!(tabs.may_go(typed), Ok(Ahead::Connection(_))));
}

#[test]
fn the_web_surfaces_follow_what_is_on_screen() {
    let html = Site::start("localhost");
    for path in ["/1", "/2"] {
        html.answer(path, Reply::html("<p>a page</p>"));
    }
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let mut tabs = b.tabs();
    let open = |tabs: &mut Tabs, path: &str| {
        let nav = tabs.active_mut().submit(&html.url(path)).unwrap();
        settle(tabs.active_mut(), nav);
        let surface = factory.last().unwrap();
        surface.run_pending();
        assert!(tabs.serve_web().is_empty());
        surface
    };
    let one = open(&mut tabs, "/1");
    go(&mut tabs, StageMove::Open { beside: None });
    let two = open(&mut tabs, "/2");
    let keys = |tabs: &Tabs, ids: &[TabKey]| {
        let keys = ids.iter().map(|id| tabs.tab(*id).unwrap().web_key());
        keys.collect::<Vec<_>>()
    };
    // Both are on screen, and both show, whichever is active.
    assert_eq!(tabs.web_on_screen(), keys(&tabs, &[2, 1]));
    assert!(two.is_visible() && one.is_visible());
    go(&mut tabs, StageMove::Focus(1));
    assert_eq!(tabs.web_on_screen(), keys(&tabs, &[1, 2]));
    assert!(one.is_visible() && two.is_visible());

    // None of the desk left behind, or of an empty stage; closed with its tab.
    go(&mut tabs, StageMove::SwitchDesk(1));
    assert!(!one.is_visible() && !two.is_visible() && !one.is_closed());
    go(&mut tabs, StageMove::SwitchDesk(0));
    assert!(one.is_visible() && two.is_visible());
    go(&mut tabs, StageMove::DockToBar(1));
    assert!(!one.is_visible() && two.is_visible());
    go(&mut tabs, StageMove::DockToBar(2));
    assert!(!one.is_visible() && !two.is_visible());
    assert!(tabs.web_on_screen().is_empty());
    go(&mut tabs, StageMove::Close(2));
    assert!(two.is_closed() && !one.is_closed());

    // What a surface sends reaches its tab on whatever desk that is.
    let rust = site("127.0.0.1", &["/app"]);
    go(&mut tabs, StageMove::Solo(1));
    let page = Reply::html_moving_on("moving", &rust.url("/app"));
    html.answer("/3", page);
    visit(tabs.active_mut(), |t| t.submit(&html.url("/3")));
    go(&mut tabs, StageMove::SwitchDesk(1));
    factory.last().unwrap().run_pending();
    for (tab, nav) in tabs.serve_web() {
        assert_eq!(tab, 1);
        settle(tabs.tab_mut(tab).unwrap(), nav);
    }
    assert!(matches!(
        tabs.tab(1).unwrap().load_state(),
        rweb_browser::tab::LoadState::Ready { .. }
    ));
}

#[test]
fn a_web_view_is_never_visible_before_its_tab_landed() {
    let html = Site::start("localhost");
    for path in ["/1", "/2", "/3"] {
        html.answer(path, Reply::html("<p>a page</p>"));
    }
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let mut tabs = b.tabs();
    for (i, path) in ["/1", "/2", "/3"].iter().enumerate() {
        if i > 0 {
            go(&mut tabs, StageMove::Open { beside: None });
        }
        visit(tabs.active_mut(), |t| t.submit(&html.url(path)));
        factory.last().unwrap().run_pending();
        assert!(tabs.serve_web().is_empty());
    }
    let [one, two, three] = factory.surfaces().try_into().expect("three web views");
    let make = |tabs: &mut Tabs, mv: StageMove, dropped| {
        let moved = tabs.apply_flying(mv, dropped);
        moved.expect("it is made").flights
    };
    let fly = |tabs: &mut Tabs, mv: StageMove| make(tabs, mv, false);
    let shows = |of: &ScriptedSurface| {
        let calls = of.take_calls().into_iter();
        let told: Vec<_> = calls.filter(|c| matches!(c, Call::SetVisible(_))).collect();
        (told, of.is_visible())
    };
    let nothing = (Vec::new(), true);
    for surface in [&one, &two, &three] {
        surface.take_calls();
    }

    // It goes at once, for its card is drawn from then on; the others stay as they are.
    let flights = fly(&mut tabs, StageMove::DockToBar(1));
    assert_eq!(flights, [(1, FlightDir::ToBar)]);
    assert_eq!(shows(&one), (vec![Call::SetVisible(false)], false));
    tabs.landed(1);
    assert_eq!(shows(&one), (vec![], false));
    // It comes back only once it landed, whatever happens on the stage meanwhile.
    let pull = StageMove::PullToStage {
        tab: 1,
        drop: None,
        ratio: None,
    };
    assert_eq!(fly(&mut tabs, pull.clone()), [(1, FlightDir::ToStage)]);
    assert_eq!(fly(&mut tabs, StageMove::Focus(2)), []);
    assert_eq!(fly(&mut tabs, StageMove::ResetBalancedGrid), []);
    assert_eq!(shows(&one), (vec![], false));
    tabs.landed(1);
    assert_eq!(shows(&one), (vec![Call::SetVisible(true)], true));
    assert_eq!(
        (shows(&two), shows(&three)),
        (nothing.clone(), nothing.clone())
    );

    // One that turns round in the air is not left hidden when it is back.
    fly(&mut tabs, StageMove::DockToBar(1));
    fly(&mut tabs, pull.clone());
    fly(&mut tabs, StageMove::DockToBar(1));
    fly(&mut tabs, pull);
    tabs.landed(1);
    assert!(one.is_visible());
    // From tab to tab nothing flies, and the page is there at once.
    fly(&mut tabs, StageMove::Solo(2));
    assert_eq!(fly(&mut tabs, StageMove::Solo(3)), []);
    assert!(!two.is_visible() && three.is_visible());
    // Unless the user dropped it there: that is not told by the kind of the move.
    let swap = |tab, with| StageMove::PullToStage {
        tab,
        drop: Some((with, DropAction::Swap)),
        ratio: None,
    };
    assert_eq!(make(&mut tabs, swap(2, 3), false), []);
    let both = [(2, FlightDir::ToBar), (3, FlightDir::ToStage)];
    assert_eq!(make(&mut tabs, swap(3, 2), true), both);
    tabs.landed(3);
    // A move that is refused leaves everything as it is.
    assert!(tabs.apply_flying(StageMove::DockToBar(2), false).is_err());
    assert!(three.is_visible());
}

#[test]
fn the_tab_of_a_surface_is_found_on_any_desk() {
    let html = Site::start("localhost");
    html.answer("/1", Reply::html("<p>a page</p>"));
    let b = Browser::scripted(&ScriptedFactory::new());
    let mut tabs = b.tabs();
    // One that shows a page of the Rust engine first, and the HTML page behind it.
    let rust = site("127.0.0.1", &["/app"]);
    visit(tabs.active_mut(), |t| t.submit(&rust.url("/app")));
    go(&mut tabs, StageMove::OpenGroup(1));
    visit(tabs.active_mut(), |t| t.submit(&html.url("/1")));
    let Slot::Web(page) = tabs.tab(2).unwrap().slot() else {
        panic!("an HTML page")
    };
    let generation = b.web.generation(page.surface).unwrap();
    assert_eq!(tabs.tab_of_surface(generation), Some(2));
    go(&mut tabs, StageMove::SwitchDesk(1));
    assert_eq!(tabs.tab_of_surface(generation), Some(2));
    let next = SurfaceGeneration::new(generation.get() + 1);
    assert_eq!(tabs.tab_of_surface(next), None);
    // None once the page is gone.
    go(&mut tabs, StageMove::SwitchDesk(0));
    go(&mut tabs, StageMove::Close(2));
    assert_eq!(tabs.tab_of_surface(generation), None);
}

#[test]
fn a_tab_is_hidden_exactly_while_it_is_not_on_screen() {
    let mut tabs = Browser::scripted(&ScriptedFactory::new()).tabs();
    let hidden = |tabs: &Tabs| {
        let ids: Vec<TabKey> = tabs.ids().collect();
        let mut hidden = ids.clone();
        hidden.retain(|id| tabs.tab(*id).unwrap().is_hidden());
        (ids, hidden)
    };
    assert_eq!(hidden(&tabs), (vec![1], vec![]));
    go(&mut tabs, StageMove::Open { beside: None });
    assert_eq!(hidden(&tabs), (vec![1, 2], vec![]));
    go(&mut tabs, StageMove::DockToBar(1));
    assert_eq!(hidden(&tabs), (vec![1, 2], vec![1]));
    // All of a desk that is not in front, and what was docked there stays so.
    go(&mut tabs, StageMove::SwitchDesk(1));
    assert_eq!(hidden(&tabs), (vec![1, 2, 3], vec![1, 2]));
    go(&mut tabs, StageMove::SwitchDesk(0));
    assert_eq!(hidden(&tabs), (vec![1, 2, 3], vec![1, 3]));
    go(&mut tabs, StageMove::Spread);
    assert_eq!(hidden(&tabs), (vec![1, 2, 3], vec![3]));
    // A square a narrow window does not show.
    go(&mut tabs, StageMove::Resized(NARROW_PX));
    assert_eq!(hidden(&tabs), (vec![1, 2, 3], vec![1, 3]));
    go(&mut tabs, StageMove::Focus(1));
    assert_eq!(hidden(&tabs), (vec![1, 2, 3], vec![2, 3]));
    let effects = go(&mut tabs, StageMove::Solo(2));
    assert_eq!(effects, [StageEffect::FlyToBar(1)]);
    assert_eq!(hidden(&tabs), (vec![1, 2, 3], vec![1, 3]));
}

#[test]
fn a_window_without_a_stage_shows_one_tab_at_a_time() {
    let mut tabs = Browser::scripted(&ScriptedFactory::new()).tabs();
    assert_eq!(
        (tabs.len(), tabs.active_index(), tabs.id(0)),
        (1, 0, Some(1))
    );
    assert_eq!(tabs.new_tab(), 1);
    assert_eq!(tabs.new_tab(), 2);
    assert_eq!(tabs.desks().on_screen(), [3]);
    assert!(tabs.select(0));
    assert_eq!(
        (tabs.active_index(), tabs.desks().on_screen()),
        (0, vec![1])
    );
    assert!(!tabs.select(7) && !tabs.close(7));
    // On a stage of several, one of its squares is brought forward in its place.
    let effects = tabs.apply(StageMove::Spread).unwrap();
    assert_eq!(effects.len(), 2);
    assert!(tabs.select(2));
    assert_eq!(
        (tabs.active_index(), tabs.desks().on_screen().len()),
        (2, 3)
    );
    // The tabs by index are those of the desk in front.
    tabs.apply(StageMove::SwitchDesk(1)).unwrap();
    assert_eq!((tabs.len(), tabs.id(0)), (1, Some(4)));
    assert_eq!((tabs.index_of(4), tabs.index_of(1)), (Some(0), None));
    assert!(tabs.tab(1).is_some() && tabs.tab(9).is_none());
    assert!(tabs.close(0));
    assert_eq!((tabs.len(), tabs.id(0)), (1, Some(5)));
}

#[test]
fn a_desk_that_is_added_has_a_page_of_its_own() {
    let mut tabs = Browser::scripted(&ScriptedFactory::new()).tabs();
    let desks = tabs.desks().all().len();
    let effects = go(&mut tabs, StageMove::AddDesk);
    assert_eq!(effects, [StageEffect::Opened(2)]);
    assert_eq!(tabs.desks().current_index(), desks);
    assert_eq!((tabs.len(), tabs.id(0)), (1, Some(2)));
    assert!(tabs.active().address().is_none());
    assert_ne!(
        tabs.active().web_key(),
        tabs.tab(1).unwrap().web_key(),
        "a page of its own"
    );
}

#[test]
fn a_desk_that_was_added_goes_once_nothing_is_left_on_it() {
    let mut tabs = Browser::scripted(&ScriptedFactory::new()).tabs();
    let count = |tabs: &Tabs| tabs.desks().all().len();
    let first = count(&tabs);
    // Not one of the first ones, nor one whose tab was used, or has company.
    go(&mut tabs, StageMove::SwitchDesk(1));
    go(&mut tabs, StageMove::AddDesk);
    let used = tabs.desks().current().active().unwrap();
    let typed = |tab: &mut BrowserTab, text: &str| {
        let current = String::new();
        tab.type_event(TypingEvent::Focus { current });
        tab.type_event(TypingEvent::Edit(text.into()));
    };
    typed(tabs.active_mut(), "half");
    go(&mut tabs, StageMove::AddDesk);
    go(&mut tabs, StageMove::OpenGroup(1));
    go(&mut tabs, StageMove::AddDesk);
    // One that goes as another is added is another one, though it has the same place.
    let at = tabs.desks().current_index();
    assert!(tabs.apply_at_once(StageMove::AddDesk).unwrap().to_desk);
    assert_eq!(tabs.desks().current_index(), at);
    let empty = tabs.desks().current().active().unwrap();
    assert_eq!(count(&tabs), first + 3);
    // The last one goes as it is left, with its tab, and the window is told of that.
    let effects = go(&mut tabs, StageMove::SwitchDesk(first));
    let gone = |tab| StageEffect::Closed { tab, index: 0 };
    assert_eq!(effects, [gone(empty)]);
    assert_eq!(count(&tabs), first + 2);
    assert!(tabs.tab(empty).is_none() && tabs.tab(used).is_some());
    // The one in front keeps its place when one before it goes.
    tabs.active_mut().type_event(TypingEvent::Escape);
    assert_eq!(
        go(&mut tabs, StageMove::SwitchDesk(first + 1)),
        [gone(used)]
    );
    assert_eq!(
        (count(&tabs), tabs.desks().current_index()),
        (first + 1, first)
    );
    assert_eq!(tabs.len(), 2);
}

/// The page tab `id` shows.
fn page_of(tabs: &mut Tabs, id: TabKey) -> PageId {
    match tabs.tab_mut(id).expect("the tab").render() {
        PageView::Page { page, .. } => page,
        other => panic!("no page: {other:?}"),
    }
}

#[test]
fn a_closed_tab_is_had_again_with_its_history_its_places_and_its_lock() {
    let site = site("127.0.0.1", &["/1", "/2", "/3", "/beside"]);
    let b = Browser::scripted(&ScriptedFactory::new());
    let mut tabs = stage_of(&b, &site, &["/1", "/beside"]);
    let left_at = |block| LeftAt {
        anchor: ScrollAnchor {
            block,
            offset: Lu::whole_px(30),
        },
        text_size: TextSize::NORMAL.smaller(),
        line: None,
    };
    for (n, next) in ["/2", "/3"].into_iter().enumerate() {
        let page = page_of(&mut tabs, 1);
        let tab = tabs.tab_mut(1).unwrap();
        tab.note_scroll(page, left_at(n));
        visit(tab, |t| t.submit(&site.url(next)));
    }
    visit(tabs.tab_mut(1).unwrap(), BrowserTab::back);
    let ran = tabs.tab(1).unwrap().runtime_tab().unwrap().context().tab;
    go(&mut tabs, StageMove::ToggleLock(1));
    assert!(tabs.closed().is_empty() && tabs.to_reopen().is_none());
    let seen = site.seen().len();

    go(&mut tabs, StageMove::Close(1));
    assert_eq!(tabs.closed().len(), 1);
    // Nothing of what ran is kept: only where it went.
    let Kept::History(kept) = &tabs.closed().last().unwrap().kept else {
        panic!("{:?}", tabs.closed())
    };
    assert!(kept.entries().iter().all(|e| e.page().is_none()));
    let mv = tabs.to_reopen().expect("it can be had again");
    let effects = tabs.apply(mv.clone()).unwrap();
    let came = [
        StageEffect::Reopened { tab: 3, index: 0 },
        StageEffect::FlyToBar(2),
        StageEffect::FlyToStage(3),
    ];
    assert_eq!(effects, came);
    // It is locked before anything is asked for.
    assert!(tabs.desks().is_locked(3));
    let read = tabs.read_square(Some(2), 3).map(|_| ());
    assert_eq!(read, Err(ContextRefused::SquareLocked));
    assert_eq!(site.seen().len(), seen);
    assert_eq!(path(tabs.active()), "/2");
    let paths = |tabs: &Tabs| {
        let entries = tabs.tab(3).unwrap().history().entries().to_vec();
        entries.into_iter().map(|e| e.address.path)
    };
    assert!(paths(&tabs).eq(["/1", "/2", "/3"]));

    // The page is loaded, and is where it was left.
    let tab = tabs.tab_mut(3).unwrap();
    visit(tab, BrowserTab::reopen);
    assert_eq!(title(tab), "/2");
    assert_ne!(tab.runtime_tab().unwrap().context().tab, ran);
    assert_eq!(site.seen().len(), seen + 1);
    let page = page_of(&mut tabs, 3);
    let tab = tabs.tab_mut(3).unwrap();
    assert_eq!(tab.take_scroll_restore(page), Some(left_at(1)));
    visit(tab, BrowserTab::back);
    assert_eq!(title(tab), "/1");
    let page = page_of(&mut tabs, 3);
    let tab = tabs.tab_mut(3).unwrap();
    assert_eq!(tab.take_scroll_restore(page), Some(left_at(0)));
    assert!(!tab.history().can_go_back());
    visit(tab, BrowserTab::forward);
    visit(tab, BrowserTab::forward);
    assert_eq!(title(tab), "/3");

    // It is had again once. Another tab than the one closed last never comes in its place.
    assert!(tabs.closed().is_empty());
    let before = tabs.desks().clone();
    assert_eq!(tabs.apply(mv.clone()), Err(StageRefused::NothingToReopen));
    go(&mut tabs, StageMove::Close(2));
    assert_eq!(tabs.apply(mv), Err(StageRefused::NothingToReopen));
    assert_eq!(tabs.closed().len(), 1);
    assert_ne!(*tabs.desks(), before);
}

#[test]
fn the_tabs_closed_last_come_back_one_by_one_each_on_its_desk() {
    let paths = ["/1", "/2", "/3"];
    let site = site("127.0.0.1", &paths);
    let b = Browser::scripted(&ScriptedFactory::new());
    let mut tabs = stage_of(&b, &site, &paths);
    go(&mut tabs, StageMove::Close(2));
    go(&mut tabs, StageMove::SwitchDesk(1));
    visit(tabs.active_mut(), |t| t.submit(&site.url("/2")));
    go(&mut tabs, StageMove::Close(4));
    // The empty tab in its place shows nothing, and is not kept when it is closed.
    go(&mut tabs, StageMove::Close(5));
    go(&mut tabs, StageMove::SwitchDesk(2));
    assert_eq!(tabs.closed().len(), 2);
    let seen = site.seen().len();
    let back = |tabs: &mut Tabs| {
        let mv = tabs.to_reopen().unwrap();
        tabs.apply(mv).unwrap();
        visit(tabs.active_mut(), BrowserTab::reopen);
        let desk = tabs.desks().current_index();
        (desk, tabs.active_index(), title(tabs.active_mut()))
    };
    assert_eq!(back(&mut tabs), (1, 0, "/2".into()));
    assert_eq!(back(&mut tabs), (0, 1, "/2".into()));
    assert!(tabs.to_reopen().is_none());
    // Only what came back was asked for.
    assert_eq!(site.seen().len(), seen + 2);
    let there: Vec<&str> = tabs.all().iter().map(path).collect();
    assert_eq!(there, paths);
}

#[test]
fn an_html_page_is_had_again_in_another_web_view_where_it_was_left() {
    let site = Site::start("127.0.0.1");
    site.answer("/html", Reply::html("<p>long</p>"));
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let mut tabs = stage_of(&b, &site, &["/html"]);
    let view = factory.last().unwrap();
    view.run_pending();
    assert!(tabs.serve_web().is_empty());
    let offset = Scroll { x: 0.0, y: 300.0 };
    view.scroll_to(offset);
    view.run_pending();
    assert!(tabs.serve_web().is_empty());
    let made = factory.surfaces().len();
    go(&mut tabs, StageMove::Close(1));
    assert!(view.is_closed() && b.web.live() == 0, "its web view went");
    assert_eq!(factory.surfaces().len(), made);
    let mv = tabs.to_reopen().unwrap();
    tabs.apply(mv).unwrap();
    visit(tabs.active_mut(), BrowserTab::reopen);
    assert_eq!(factory.surfaces().len(), made + 1);
    assert_eq!(factory.last().unwrap().scroll(), offset);
}

/// How large the texts of tab `id` are, in percent.
fn percent(tabs: &Tabs, id: TabKey) -> u16 {
    tabs.tab(id).expect("a tab").text_size().percent()
}

/// Opens a tab with `mv`: how large its texts are, in percent.
fn opens_at(tabs: &mut Tabs, mv: StageMove) -> u16 {
    let effects = go(tabs, mv);
    let opened = effects.iter().find_map(|effect| match effect {
        StageEffect::Opened(tab) | StageEffect::OpenedInBar(tab) => Some(*tab),
        _ => None,
    });
    percent(tabs, opened.expect("a tab was opened"))
}

#[test]
fn a_tab_opened_from_another_one_has_its_size_and_every_other_the_usual_one() {
    let site = site("127.0.0.1", &["/1", "/2", "/next"]);
    let b = Browser::scripted(&ScriptedFactory::new());
    // Not the active one, whose size is another one and must not matter.
    let two = || {
        let mut tabs = stage_of(&b, &site, &["/1", "/2"]);
        tabs.tab_mut(1).unwrap().set_text_percent(150).unwrap();
        tabs.tab_mut(2).unwrap().set_text_percent(80).unwrap();
        tabs
    };
    let link = two().tab_mut(1).unwrap().read_link("/next").unwrap();
    let from = |docked| StageMove::OpenLink {
        from: 1,
        link: link.clone(),
        docked,
    };
    let result = StageMove::OpenSearchResult {
        search: 1,
        link: link.clone(),
        force_split: false,
    };
    for mv in [
        StageMove::Open { beside: Some(1) },
        from(false),
        from(true),
        result.clone(),
    ] {
        assert_eq!(opens_at(&mut two(), mv.clone()), 150, "{mv:?}");
    }
    for mv in [
        StageMove::Open { beside: None },
        StageMove::OpenGroup(1),
        StageMove::OpenGroup(3),
        StageMove::SwitchDesk(1),
        StageMove::AddDesk,
    ] {
        assert_eq!(opens_at(&mut two(), mv.clone()), 100, "{mv:?}");
    }
    // The last tab leaves an empty one, whether it was closed or went to another desk.
    let mut tabs = two();
    go(&mut tabs, StageMove::Close(2));
    assert_eq!(opens_at(&mut tabs, StageMove::Close(1)), 100);
    let mut tabs = two();
    go(&mut tabs, StageMove::Close(2));
    let away = StageMove::MoveToDesk { tab: 1, desk: 1 };
    assert_eq!(opens_at(&mut tabs, away), 100);
    assert_eq!(percent(&tabs, 1), 150);

    // The next result opens in the tab of the last one, which has a size of its own by now.
    let mut tabs = two();
    go(&mut tabs, result.clone());
    tabs.tab_mut(3).unwrap().set_text_percent(110).unwrap();
    tabs.tab_mut(1).unwrap().set_text_percent(200).unwrap();
    go(&mut tabs, result);
    assert_eq!((tabs.len(), percent(&tabs, 3)), (3, 110));
}

#[test]
fn a_tab_has_its_size_whatever_page_it_goes_to_and_wherever_it_is() {
    let paths = ["/1", "/2", "/next"];
    let site = site("127.0.0.1", &paths);
    let b = Browser::scripted(&ScriptedFactory::new());
    let mut tabs = stage_of(&b, &site, &["/1", "/2"]);
    assert_eq!([1, 2].map(|id| percent(&tabs, id)), [100, 100]);
    assert!(
        tabs.tab_mut(1)
            .unwrap()
            .set_text_size(TextSize::NORMAL.larger())
    );
    let sizes = |tabs: &Tabs| [1, 2].map(|id| percent(tabs, id));
    assert_eq!(sizes(&tabs), [110, 100], "the other one stays as it is");
    let page = tabs.tab_mut(1).unwrap();
    visit(page, |t| t.follow_link("/next").ok());
    visit(page, |t| t.submit(&site.url("/2")));
    for goes in [BrowserTab::back, BrowserTab::reload, BrowserTab::forward] {
        visit(page, goes);
        assert_eq!(page.text_size().percent(), 110);
    }
    for mv in [
        StageMove::DockToBar(1),
        StageMove::Solo(1),
        StageMove::Spread,
        StageMove::MoveToDesk { tab: 1, desk: 1 },
        StageMove::SwitchDesk(1),
        StageMove::SwitchDesk(0),
    ] {
        go(&mut tabs, mv.clone());
        assert_eq!(sizes(&tabs), [110, 100], "{mv:?}");
    }
}

#[test]
fn the_size_of_a_tab_is_a_step_and_what_is_none_is_refused() {
    let b = Browser::scripted(&ScriptedFactory::new());
    let mut tab = b.tab();
    for size in TextSize::all() {
        assert_eq!(tab.set_text_percent(size.percent()), Ok(()));
        assert_eq!(tab.text_size(), size);
        assert!(!tab.set_text_size(size), "it is that large already");
    }
    tab.set_text_percent(67).unwrap();
    for percent in [0, 66, 120, 201, u16::MAX] {
        let refused = Err(NoSuchSize { percent });
        assert_eq!(tab.set_text_percent(percent), refused);
        assert_eq!(tab.text_size().percent(), 67);
    }
}

#[test]
fn a_tab_that_was_closed_has_its_size_again() {
    let paths = ["/1", "/2", "/3"];
    let site = site("127.0.0.1", &paths);
    let b = Browser::scripted(&ScriptedFactory::new());
    let mut tabs = stage_of(&b, &site, &paths);
    for (id, percent) in [(1, 200), (2, 67)] {
        let tab = tabs.tab_mut(id).unwrap();
        tab.set_text_percent(percent).unwrap();
    }
    for id in 1..=3 {
        go(&mut tabs, StageMove::Close(id));
    }
    let mut back = || {
        let mv = tabs.to_reopen().unwrap();
        go(&mut tabs, mv);
        percent(&tabs, active(&tabs))
    };
    assert_eq!([back(), back(), back()], [100, 67, 200]);
}

/// The pages follow the desks whatever is done: each tab keeps the page it was opened with, on its
/// desk and in its place, until it is closed.
#[test]
fn every_tab_keeps_its_page_whatever_moves_are_made() {
    let mut tabs = Browser::scripted(&ScriptedFactory::new()).tabs();
    let mut pages: BTreeMap<TabKey, TabKey> = BTreeMap::new();
    let mut most_closed = 0;
    let mut state = 7u64;
    let mut any = |n: u64| {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) % n
    };
    for _ in 0..2000 {
        let tab = tabs.id(any(tabs.len() as u64) as usize).unwrap();
        let other = tabs.id(any(tabs.len() as u64) as usize).unwrap();
        let mv = match any(13) {
            0 | 1 => StageMove::Open { beside: None },
            2 => StageMove::OpenGroup(1 + any(4) as usize),
            3 | 4 => StageMove::Close(tab),
            5 => match tabs.to_reopen() {
                Some(mv) => mv,
                None => StageMove::Close(tab),
            },
            6 => StageMove::PullToStage {
                tab,
                drop: Some((other, DropAction::Swap)),
                ratio: None,
            },
            7 => StageMove::DockToBar(tab),
            8 => StageMove::Solo(tab),
            9 => StageMove::Spread,
            10 => StageMove::SwitchDesk(any(5) as usize),
            11 => StageMove::BringBack(tab),
            _ => StageMove::Focus(tab),
        };
        let _ = tabs.apply(mv);
        if any(4) == 0 {
            // It goes somewhere, so it is kept when it is closed.
            let _ = tabs.active_mut().open(Address {
                origin: ORIGIN.into(),
                path: "/".into(),
            });
        }
        most_closed = most_closed.max(tabs.closed().len());
        let desks = tabs.desks();
        assert_eq!(tabs.len(), desks.current().len());
        assert_eq!(tabs.id(tabs.active_index()), desks.current().active());
        let there: Vec<TabKey> = desks.all().iter().flat_map(|d| d.tabs()).collect();
        for id in &there {
            let page = tabs.tab(*id).unwrap().web_key();
            assert_eq!(*pages.entry(*id).or_insert(page), page, "tab {id}");
        }
        pages.retain(|id, _| there.contains(id));
        assert!(desks.current().squares().len() <= MAX_STAGE_TILES);
        let shown: Vec<TabKey> = desks.on_screen().iter().map(|id| pages[id]).collect();
        assert!(shown.iter().all(|key| tabs.web_on_screen().contains(key)));
    }
    assert_eq!(most_closed, MAX_CLOSED);
}

/// Searches a square, as the window does: a document through its find, a view tree here, and
/// nothing else.
fn searched(tabs: &mut Tabs, search: StageSearch) -> StageFindEvent {
    let query = &search.query;
    let matches = match tabs.tab_mut(search.tab).unwrap().render() {
        PageView::Page {
            output: PageOutput::Element(page),
            ..
        } => Some(find_in_page(&page, query).len()),
        PageView::Page {
            output: PageOutput::Document(d),
            ..
        } => {
            let ticket = FindTicket {
                query: query.clone(),
                options: STAGE_FIND,
                generation: 0,
                document: 0,
                refine: None,
            };
            Some(search_in(&DocIndex::new(&d.blocks), &ticket).matches.len())
        }
        PageView::Web { .. } => None,
        _ => {
            return StageFindEvent::Summary {
                search,
                searched: Searched::NoPage,
            };
        }
    };
    let left_out = Searched::LeftOut(NotSearched::HtmlPage);
    let searched = matches.map_or(left_out, |matches| {
        Searched::Found(FindSummary {
            matches,
            current: None,
        })
    });
    StageFindEvent::Summary { search, searched }
}

/// Searches every square that is still to be searched; the squares, in order.
fn search_all(tabs: &mut Tabs) -> Vec<TabKey> {
    let mut asked = Vec::new();
    while let Some(search) = tabs.to_search().into_iter().next() {
        asked.push(search.tab);
        let event = searched(tabs, search);
        tabs.apply_find(event);
    }
    asked
}

fn to_search(tabs: &Tabs) -> Vec<TabKey> {
    tabs.to_search().into_iter().map(|s| s.tab).collect()
}

fn find(tabs: &mut Tabs, query: &str) {
    tabs.apply_find(StageFindEvent::Open);
    tabs.apply_find(StageFindEvent::Query(query.into()));
}

#[test]
fn a_find_goes_through_every_square_on_screen() {
    let server = Server::default();
    let serve = |path: &str, text: &str| {
        let doc = Document::new().block(DocBlock::paragraph([InlineSpan::text(text)]));
        let page = support::data_page(path, &PageData::Document(doc));
        server.answer(path, Answer::frames(&page));
    };
    serve("/doc", "Page after PAGE");
    serve("/none", "nothing of it");
    serve("/docked", "a page in the bar");
    // The fixture's page of links: "next page" in a paragraph, across its runs.
    fixture::serve(&server, "/links", "/links", CapabilityMask::EMPTY);
    let runtime = fixture::runtime(&server, Rc::new(BrowserEmbedder::new()));
    let mut tabs = Tabs::new(runtime);
    for (i, path) in ["/docked", "/doc", "/none", "/links"].iter().enumerate() {
        if i > 0 {
            go(&mut tabs, StageMove::Open { beside: None });
        }
        let nav = tabs.active_mut().open(Address {
            origin: ORIGIN.into(),
            path: (*path).into(),
        });
        fixture::drive(tabs.active_mut(), nav);
    }
    go(&mut tabs, StageMove::DockToBar(1));

    tabs.apply_find(StageFindEvent::Open);
    assert!(tabs.to_search().is_empty());
    tabs.apply_find(StageFindEvent::Query("pAgE".into()));
    assert_eq!(to_search(&tabs), tabs.desks().on_screen());
    let late = tabs.to_search().into_iter().find(|s| s.tab == 2).unwrap();
    assert_eq!(search_all(&mut tabs), tabs.desks().on_screen());
    assert_eq!(tabs.find_label(), "3 hits · 2 squares");
    assert_eq!(tabs.found_in(4).unwrap().matches, 1);
    // The next match is in the active square, until one was gone to.
    assert_eq!(tabs.find_step(true), Some((4, StepTo::FromHere)));
    go(&mut tabs, StageMove::Focus(2));
    assert_eq!(tabs.find_step(false), Some((2, StepTo::FromHere)));
    let mut gone_to = late.clone();
    gone_to.revision = tabs.tab(2).unwrap().revision();
    tabs.apply_find(StageFindEvent::Summary {
        search: gone_to,
        searched: Searched::Found(FindSummary {
            matches: 2,
            current: Some(0),
        }),
    });
    assert_eq!(tabs.find_step(true), Some((2, StepTo::Match(1))));
    assert_eq!(tabs.find_step(false), Some((4, StepTo::Match(0))));

    // One that comes on the screen is searched, one that goes does not count.
    let pull = StageMove::PullToStage {
        tab: 1,
        drop: Some((2, DropAction::Swap)),
        ratio: None,
    };
    go(&mut tabs, pull);
    assert_eq!(tabs.find_label(), "1 hit · 1 square");
    assert_eq!(search_all(&mut tabs), [1]);
    assert_eq!(tabs.find_label(), "2 hits · 2 squares");
    // What comes late of one that is gone neither.
    let event = searched(&mut tabs, late);
    tabs.apply_find(event);
    assert_eq!(tabs.found_in(2), None);
    // A narrow window shows the active one alone.
    go(&mut tabs, StageMove::Focus(4));
    go(&mut tabs, StageMove::Resized(NARROW_PX));
    assert_eq!(tabs.find_label(), "1 hit");
    go(
        &mut tabs,
        StageMove::SetMobileMode(MobileStageMode::TwoUpSplit),
    );
    // The one that shows beside it again shows what was searched.
    assert_eq!(tabs.find_label(), "1 hit · 1 square");
    assert_eq!(tabs.desks().on_screen(), [3, 4]);
    assert!(to_search(&tabs).is_empty());
    tabs.apply_find(StageFindEvent::Close);
    assert_eq!(*tabs.stage_find(), StageFind::Closed);
}

#[test]
fn a_square_that_shows_another_page_is_searched_again() {
    let site = Site::start("127.0.0.1");
    let html = Site::start("localhost");
    let to_html = html.url("/html");
    // "two" is in the texts of their links: once, twice and once.
    for (path, links) in [
        ("/search", &["/one", "/two", to_html.as_str()][..]),
        ("/one", &["/two", "/two"]),
        ("/two", &["/two"]),
    ] {
        site.answer(path, Reply::frames(sites::document(path, path, links)));
    }
    html.answer("/html", Reply::html("<p>two</p>"));
    let factory = ScriptedFactory::new();
    let b = Browser::scripted(&factory);
    let mut tabs = stage_of(&b, &site, &["/search"]);
    let open = |tabs: &mut Tabs, href: &str| {
        let link = tabs.tab_mut(1).unwrap().read_link(href).unwrap();
        let mv = StageMove::OpenSearchResult {
            search: 1,
            link,
            force_split: false,
        };
        go(tabs, mv);
    };
    open(&mut tabs, "/one");
    find(&mut tabs, "two");
    let late = tabs.to_search().pop().unwrap();
    assert_eq!(search_all(&mut tabs), [1, 2]);
    let (once, twice) = (tabs.found_in(1), tabs.found_in(2));
    assert_eq!(tabs.find_label(), "3 hits · 2 squares");
    assert_eq!(twice.unwrap().matches, 2);

    // The next result opens in the same square: what was found in the one before counts no more,
    // and neither does a search of it that ends only now.
    open(&mut tabs, "/two");
    let event = StageFindEvent::Summary {
        search: late,
        searched: Searched::Found(twice.unwrap()),
    };
    for _ in 0..2 {
        assert_eq!((tabs.found_in(2), to_search(&tabs)), (None, vec![2]));
        tabs.apply_find(event.clone());
    }
    assert_eq!(search_all(&mut tabs), [2]);
    assert_eq!(tabs.found_in(2), once);
    let page = tabs.tab_mut(2).unwrap();
    visit(page, BrowserTab::back);
    assert_eq!(search_all(&mut tabs), [2]);
    assert_eq!(tabs.found_in(2), twice);

    // An HTML page is not searched: it is asked once, and counts for nothing.
    open(&mut tabs, &to_html);
    factory.last().unwrap().run_pending();
    assert!(tabs.serve_web().is_empty());
    let page = tabs.tab_mut(2).unwrap().render();
    assert!(matches!(page, PageView::Web { .. }), "{page:?}");
    assert_eq!(search_all(&mut tabs), [2]);
    assert_eq!(tabs.found_in(2), None);
    go(&mut tabs, StageMove::Solo(2));
    assert_eq!(
        (tabs.find_label(), to_search(&tabs)),
        ("This page cannot be searched.".into(), vec![])
    );
    // It has no links to read either, and says that rather than that nothing is open.
    let why = tabs.active_mut().read_link("/one").unwrap_err();
    assert!(why.contains("links"), "{why}");
}

#[test]
fn a_page_that_comes_in_parts_is_searched_as_it_comes() {
    let server = Server::default();
    let mut tabs = Tabs::new(fixture::runtime(&server, Rc::new(BrowserEmbedder::new())));
    find(&mut tabs, "part");
    let open = |tabs: &mut Tabs, path: &str| {
        let (answer, pipe) = Answer::fed();
        server.answer(path, answer);
        let nav = tabs.active_mut().open(Address {
            origin: ORIGIN.into(),
            path: path.into(),
        });
        (nav, pipe)
    };
    let label = |tabs: &mut Tabs| {
        assert_eq!(search_all(tabs), [1]);
        tabs.find_label()
    };
    // A document, each block of which is one.
    let doc = Document::new();
    let doc = (0..3).fold(doc, |doc, _| doc.block(DocBlock::text("a part")));
    let parts = support::content_parts("/doc", &doc, &[1]);
    let (mut nav, pipe) = open(&mut tabs, "/doc");
    for (part, found) in [(0, "No page to search."), (1, "1 hit"), (2, "3 hits")] {
        pipe.push(&parts[part]);
        assert!(support::poll_on(&mut nav.future).is_none());
        assert_eq!(label(&mut tabs), found);
    }
    // An interactive page, whose first frame comes before the module that runs it.
    let mut tree = Tree::new();
    let ops = parse_ops("create 1 text\ntext 1 \"its first part\"\nroot 1").unwrap();
    tree.apply_snapshot(&encode(&ops), &Limits::DEFAULT)
        .unwrap();
    let page = support::GuestSpec::page("/app").frame(&tree.snapshot());
    let page = page.encode();
    let (mut nav, pipe) = open(&mut tabs, "/app");
    pipe.push(&page.head);
    assert!(support::poll_on(&mut nav.future).is_none());
    label(&mut tabs);
    pipe.push(&page.frame);
    assert!(support::poll_on(&mut nav.future).is_none());
    assert_eq!(label(&mut tabs), "1 hit");
}

#[test]
fn an_interactive_page_is_searched_again_when_it_changes() {
    let server = Server::default();
    fixture::serve(&server, "/keys", "/keys", CapabilityMask::EMPTY);
    let mut tabs = Tabs::new(fixture::runtime(&server, Rc::new(BrowserEmbedder::new())));
    let nav = tabs.active_mut().open(Address {
        origin: ORIGIN.into(),
        path: "/keys".into(),
    });
    fixture::drive(tabs.active_mut(), nav);
    find(&mut tabs, "box");
    assert_eq!(search_all(&mut tabs), [1]);
    assert_eq!(tabs.find_label(), "1 hit");
    // It draws what it was told.
    assert!(fixture::click(tabs.active_mut(), "box").is_none());
    assert_eq!(search_all(&mut tabs), [1]);
    assert_eq!(tabs.find_label(), "2 hits");
    // The user opens a part of it, which it is not told.
    find(&mut tabs, "more");
    assert_eq!(search_all(&mut tabs), [1]);
    assert_eq!(tabs.find_label(), "1 hit");
    assert!(fixture::click(tabs.active_mut(), "open").is_none());
    assert_eq!(search_all(&mut tabs), [1]);
    assert_eq!(tabs.find_label(), "2 hits");
}

/// The find row gives its height up only where a page asks for something that can be answered without the
/// row and can not with it.
#[test]
fn the_find_row_gives_way_where_a_prompt_needs_its_room() {
    let server = Server::default();
    let runtime = fixture::runtime(&server, Rc::new(BrowserEmbedder::new()));
    let mut tabs = Tabs::new(runtime.clone());
    let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    fixture::serve(&server, "/p", "/clipboard", clipboard);
    let at = Address {
        origin: ORIGIN.into(),
        path: "/p".into(),
    };
    let nav = tabs.active_mut().open(at);
    fixture::drive(tabs.active_mut(), nav);
    // A row 40 high, for a square that has to be 60.
    let gives_way = |tabs: &Tabs, h: f32| {
        let stage = |h| TileRect::new(0.0, 0.0, 1000.0, h);
        tabs.find_gives_way(stage(h - 40.0), stage(h), 60.0)
    };
    let expected = [(59.0, false), (60.0, true), (99.0, true), (100.0, false)];
    for (h, gives) in expected {
        assert_eq!(gives_way(&tabs, h), gives, "{h}");
    }
    // The upper one of two squares, with the room at the stage's edges and between them.
    let pull = |tab, drop| StageMove::PullToStage {
        tab,
        drop,
        ratio: None,
    };
    go(&mut tabs, StageMove::Open { beside: None });
    go(&mut tabs, StageMove::DockToBar(2));
    let below = Some((1, DropAction::Split(SplitSide::Bottom)));
    go(&mut tabs, pull(2, below));
    let expected = [(149.0, false), (150.0, true), (189.0, true), (190.0, false)];
    for (h, gives) in expected {
        assert_eq!(gives_way(&tabs, h), gives, "{h}");
    }
    // Not for one that is not on screen, nor once it was answered.
    let prompt = tabs.tab(1).unwrap().prompt().expect("a prompt");
    go(&mut tabs, StageMove::DockToBar(1));
    assert!(!gives_way(&tabs, 70.0));
    go(&mut tabs, StageMove::Close(2));
    go(&mut tabs, pull(1, None));
    assert!(gives_way(&tabs, 70.0));
    assert!(runtime.answer_prompt(prompt.id, Choice::Deny));
    assert!(!gives_way(&tabs, 70.0));
}

#[test]
fn a_refused_move_leaves_the_tabs_as_they_were() {
    let mut tabs = Browser::scripted(&ScriptedFactory::new()).tabs();
    let refused = tabs.apply(StageMove::Close(9));
    assert_eq!(refused, Err(StageRefused::NoSuchTab(9)));
    let refused = tabs.apply(StageMove::OpenGroup(5));
    assert_eq!(refused, Err(StageRefused::GroupSize(5)));
    assert_eq!((tabs.len(), tabs.desks().on_screen()), (1, vec![1]));
}

#[test]
fn what_goes_on_in_a_tab_that_is_not_on_screen_is_known() {
    let server = Server::default();
    let runtime = fixture::runtime(&server, Rc::new(BrowserEmbedder::new()));
    let mut tabs = Tabs::new(runtime.clone());
    let at = |path: &str| Address {
        origin: ORIGIN.into(),
        path: path.into(),
    };
    let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    fixture::serve(&server, "/p", "/clipboard", clipboard);
    let nav = tabs.active_mut().open(at("/p"));
    fixture::drive(tabs.active_mut(), nav);
    let prompt = tabs.active().prompt().expect("a prompt");
    // On screen its square shows it, and its desk is known to have it wherever it is.
    assert_eq!((tabs.meanwhile(1), tabs.asks_on(0)), (None, true));
    go(&mut tabs, StageMove::Open { beside: None });
    go(&mut tabs, StageMove::DockToBar(1));
    assert_eq!(tabs.meanwhile(1), Some(Meanwhile::Asks));
    go(&mut tabs, StageMove::SwitchDesk(1));
    assert_eq!(tabs.meanwhile(1), Some(Meanwhile::Asks));
    let asks = [0, 1, 2, 3].map(|desk| tabs.asks_on(desk));
    assert_eq!(asks, [true, false, false, false]);
    assert!(runtime.answer_prompt(prompt.id, Choice::Deny));
    assert_eq!((tabs.meanwhile(1), tabs.asks_on(0)), (None, false));

    // Its next page is on its way, and then there.
    let (answer, pipe) = Answer::fed();
    server.answer("/q", answer);
    let mut nav = tabs.tab_mut(1).unwrap().open(at("/q"));
    assert!(support::poll_on(&mut nav.future).is_none());
    assert_eq!(tabs.meanwhile(1), Some(Meanwhile::Loads));
    go(&mut tabs, StageMove::SwitchDesk(0));
    go(&mut tabs, StageMove::Solo(1));
    assert_eq!(tabs.meanwhile(1), None);
    go(&mut tabs, StageMove::DockToBar(1));
    pipe.push(&support::content_parts("/q", &Document::new(), &[]).concat());
    pipe.close();
    fixture::drive(tabs.tab_mut(1).unwrap(), nav);
    // It came while nobody saw it, which they do once it is on screen.
    assert_eq!(tabs.meanwhile(1), Some(Meanwhile::Done));
    go(&mut tabs, StageMove::SwitchDesk(1));
    assert_eq!(tabs.meanwhile(1), Some(Meanwhile::Done));
    go(&mut tabs, StageMove::SwitchDesk(0));
    go(&mut tabs, StageMove::Solo(1));
    go(&mut tabs, StageMove::DockToBar(1));
    assert_eq!(tabs.meanwhile(1), None);
    // One that does not come says so for as long as it is so.
    let nav = tabs.tab_mut(1).unwrap().open(at("/not-there"));
    fixture::drive(tabs.tab_mut(1).unwrap(), nav);
    assert_eq!(tabs.meanwhile(1), Some(Meanwhile::Failed));
    go(&mut tabs, StageMove::Solo(1));
    go(&mut tabs, StageMove::DockToBar(1));
    assert_eq!(tabs.meanwhile(1), Some(Meanwhile::Failed));
    assert_eq!(tabs.meanwhile(99), None);
}
