//! The menus of the right button and of its key: which there are, that each row acts on what was pressed and
//! on nothing else, and that a page has no part in any of it.

use gpui_kit::{SharedString, point};
use rweb_browser::desks::{Desks, DockEdge};
use rweb_browser::gpui::ToggleMenu;
use rweb_browser::tab::Slot;
use rweb_flow::selection::{DocPos, SelectionRange};
use rweb_runtime::transport::{FetchError, Request, Response};

use super::commands::{act, all_rows, is_drawn, row_with_focus, rows};
use super::find::query;
use super::gestures::{in_overlay, typing};
use super::keyboard::ring_on_pill;
use super::web_views::{generation, html_squares, html_window, native};
use super::*;

const NOT_NOW: &str = ", not available now";

/// Presses the right button at `at` and lets it go.
pub(super) fn right(h: &Harness, cx: &mut TestAppContext, at: Point<Pixels>) {
    mouse(h, cx, at, MouseButton::Right, true);
    mouse(h, cx, at, MouseButton::Right, false);
    drawn(h, cx);
}

pub(super) fn on_pill(h: &Harness, cx: &mut TestAppContext, tab: TabKey) {
    drawn(h, cx);
    let at = h.frame(cx, |w, _| pill(w, tab).bounds()).center();
    right(h, cx, at);
}

/// On the ground of the page of `tab`, where nothing of the page is.
pub(super) fn on_page(h: &Harness, cx: &mut TestAppContext, tab: TabKey) {
    let page = in_square(h, cx, tab, |s, _| s.find("page").bounds());
    right(h, cx, page.bottom_right() - point(px(30.), px(6.)));
}

/// On element `id` of the page of `tab`.
fn on(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) {
    let at = place(h, cx, tab, id).center();
    right(h, cx, at);
}

/// Whether such a menu is open. It is the only overlay then, and has the keyboard.
pub(super) fn is_open(h: &Harness, cx: &mut TestAppContext) -> bool {
    let is_open = is_drawn(h, cx, "about");
    assert_eq!(in_overlay(h, cx), is_open);
    assert_eq!(h.update(cx, |w, _| w.overlays()), usize::from(is_open));
    is_open
}

/// Clicks the row called `title`.
pub(super) fn choose(h: &Harness, cx: &mut TestAppContext, title: &str) {
    assert!(is_open(h, cx));
    let id = format!("about-{}", title.to_lowercase().replace(' ', "-"));
    h.frame(cx, |w, cx| w.click(SharedString::from(id), cx));
    drawn(h, cx);
}

fn desks(h: &Harness, cx: &mut TestAppContext) -> Desks {
    h.update(cx, |w, _| w.tabs().desks().clone())
}

fn url(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Option<String> {
    h.update(cx, |w, _| w.tabs().tab(tab)?.address().map(|a| a.url()))
}

pub(super) fn copied(cx: &mut TestAppContext) -> Option<String> {
    cx.read_from_clipboard().and_then(|c| c.text())
}

/// What is known of `tab` that no row about another one may change.
fn facts(h: &Harness, cx: &mut TestAppContext, server: &scripted::Server, tab: TabKey) -> String {
    let desks = desks(h, cx);
    let url = url(h, cx, tab);
    let asked = url.as_ref().and_then(|url| url.strip_prefix(ORIGIN));
    let asked = asked.map(|path| server.requests_to(path));
    format!(
        "{:?} {} {url:?} {asked:?}",
        desks.find(tab).map(|(desk, _)| desk),
        desks.is_locked(tab)
    )
}

/// Each row of the menu of a tab, on a square that is not the active one and on a tab in the bar, while
/// the active square is locked.
#[gpui_kit::test]
async fn each_row_of_a_tab_acts_on_that_tab_alone(cx: &mut TestAppContext) {
    let titles = |docked: bool| {
        [
            if docked { "Show Beside" } else { "Put in Bar" },
            "Show Only This",
            "Lock",
            "Move to Desk 1",
            "Move to Desk 2",
            "Move to Desk 3",
            "Close",
        ]
    };
    for docked in [false, true] {
        for title in titles(docked) {
            let case = format!("{title}, docked: {docked}");
            let server = scripted::Server::default();
            let (h, tabs) = squares(cx, &server, &["/draft", "/tall", "/layers"]).await;
            let [one, two, three] = tabs[..] else {
                panic!()
            };
            stage(&h, cx, StageMove::DockToBar(three));
            stage(&h, cx, StageMove::Focus(two));
            stage(&h, cx, StageMove::ToggleLock(two));
            let (tab, other) = if docked { (three, one) } else { (one, three) };
            cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
            let was = desks(&h, cx);
            let untouched = [other, two].map(|tab| facts(&h, cx, &server, tab));
            on_pill(&h, cx, tab);
            assert_eq!(desks(&h, cx), was, "the press changes nothing");
            let shown = titles(docked).map(|title| match title {
                "Move to Desk 1" => format!("{title}{NOT_NOW}"),
                title => title.to_owned(),
            });
            assert_eq!(all_rows(&h, cx), shown, "{case}");
            choose(&h, cx, title);
            let now = desks(&h, cx);
            let is_done = match title {
                "Show Beside" => now.on_screen().len() == 3 && now.is_on_screen(tab),
                "Put in Bar" => now.on_screen() == [two],
                "Show Only This" => now.on_screen() == [tab],
                "Lock" => now.is_locked(tab),
                "Move to Desk 1" => now == was && is_open(&h, cx),
                "Move to Desk 2" => now.find(tab) == Some((1, 0)),
                "Move to Desk 3" => now.find(tab) == Some((2, 0)),
                _ => now.find(tab).is_none(),
            };
            assert!(is_done, "{case}: {now:?}");
            assert_eq!(now.current_index(), 0, "{case}");
            // The page went along with its tab.
            if title != "Close" {
                let path = if docked { "/layers" } else { "/draft" };
                assert_eq!(url(&h, cx, tab), Some(address(path)), "{case}");
                assert_eq!(server.requests_to(path), 1, "{case}");
            }
            let after = [other, two].map(|tab| facts(&h, cx, &server, tab));
            assert_eq!(after, untouched, "{case}");
            assert_eq!(copied(cx).as_deref(), Some("before"), "{case}");
        }
    }
}

/// The rows of a page are about that page also when another square is the active one by then.
#[gpui_kit::test]
async fn each_row_of_a_page_acts_on_that_page_alone(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    stage(&h, cx, StageMove::ToggleLock(two));
    // Each has a page before the one it shows.
    for (tab, path) in [(one, "/layers"), (two, "/counter")] {
        stage(&h, cx, StageMove::Focus(tab));
        fixture::serve_page(&server, path, path, CapabilityMask::EMPTY);
        go(&h, cx, path);
        h.ready(cx).await;
    }
    let first = [
        "Back".to_owned(),
        format!("Forward{NOT_NOW}"),
        "Reload".to_owned(),
        "Copy Address".to_owned(),
    ];
    on_page(&h, cx, one);
    assert_eq!(active(&h, cx), one, "as any press in it");
    assert_eq!(all_rows(&h, cx), first);
    h.press(cx, "escape", 1);
    let untouched = facts(&h, cx, &server, two);
    cx.write_to_clipboard(ClipboardItem::new_string("before".into()));
    for (title, path) in [
        ("Copy Address", "/layers"),
        ("Reload", "/layers"),
        ("Back", "/draft"),
        ("Forward", "/layers"),
    ] {
        fixture::serve_page(&server, path, path, CapabilityMask::EMPTY);
        let asked = server.requests_to(path);
        on_page(&h, cx, one);
        stage(&h, cx, StageMove::Focus(two));
        choose(&h, cx, title);
        assert!(!is_open(&h, cx), "{title}");
        h.ready(cx).await;
        assert_eq!(url(&h, cx, one), Some(address(path)), "{title}");
        let loads = usize::from(title != "Copy Address");
        assert_eq!(server.requests_to(path), asked + loads, "{title}");
        assert_eq!(facts(&h, cx, &server, two), untouched, "{title}");
        assert_eq!(copied(cx), Some(address("/layers")), "{title}");
    }
}

/// How often the logic of the page of `tab` was called.
fn calls(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> usize {
    let page = h.update(cx, |w, _| w.tabs().tab(tab).unwrap().guest_page());
    page.unwrap().driver().calls() as usize
}

/// A page has no part in the right button: what it does with a click is not done, it cannot keep the menu
/// from opening, with a dialog of its own neither, and it is told nothing.
#[gpui_kit::test]
async fn a_page_hears_nothing_of_the_right_button(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/links", "/layers"]).await;
    let [links, layers] = tabs[..] else { panic!() };
    let was = [links, layers].map(|tab| (tab, calls(&h, cx, tab)));
    let of_link = ["Open Beside", "Open in the Bar", "Copy Link"];
    for (tab, id, expected) in [
        // A box that counts its clicks, a link in it, a card that is a link, a picture.
        (links, "text", "Reload"),
        (links, "next", of_link[0]),
        (links, "card", of_link[0]),
        (links, "dot", "Reload"),
        // A button, and one that opens a dialog.
        (layers, "inc", "Reload"),
        (layers, "ask", "Reload"),
    ] {
        on(&h, cx, tab, id);
        assert!(is_open(&h, cx), "{id}");
        assert!(rows(&h, cx).iter().any(|says| says == expected), "{id}");
        h.press(cx, "escape", 1);
        assert_eq!(text(&h, cx, tab, "n"), "0", "{id}");
    }
    assert!(!draws(&h, cx, layers, "sheet"));
    assert_eq!(url(&h, cx, links), Some(address("/links")));
    // Its dialog lies over all of it.
    click(&h, cx, layers, "ask");
    let opened = calls(&h, cx, layers);
    for id in ["title", "inc"] {
        on(&h, cx, layers, id);
        assert!(is_open(&h, cx), "{id}");
        h.press(cx, "escape", 1);
        assert!(draws(&h, cx, layers, "sheet"), "{id}");
    }
    assert_eq!(calls(&h, cx, layers), opened);
    assert_eq!(calls(&h, cx, links), was[0].1);
    // A page that failed is none, and can be loaded again from the same menu.
    stage(&h, cx, StageMove::Open { beside: None });
    go(&h, cx, "/nowhere");
    h.until(cx, "the failure", |w, _| {
        matches!(w.active().load_state(), LoadState::Failed { .. })
    })
    .await;
    let failed = active(&h, cx);
    fixture::serve_page(&server, "/nowhere", "/draft", CapabilityMask::EMPTY);
    on_page(&h, cx, failed);
    choose(&h, cx, "Reload");
    h.ready(cx).await;
    assert!(draws(&h, cx, failed, "draft"));
    // A text field has a menu of its own.
    on(&h, cx, layers, "name");
    assert!(!is_drawn(&h, cx, "about"));
    assert_eq!(h.update(cx, |w, _| w.overlays()), 0);
}

/// A text field has a menu of its own on its text, which is as high as the field. On the rim beside that the
/// page's opens. The component library draws the one of a field where the platform has none of its own.
#[cfg(target_os = "linux")]
#[gpui_kit::test]
async fn a_text_field_has_a_menu_wherever_it_is_pressed(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let field = place(&h, cx, tabs[0], "draft");
    let page = in_square(&h, cx, tabs[0], |s, _| s.find("page").bounds());
    let beside_it = page.bottom_right() - point(px(30.), px(6.));
    let (wide, high) = (field.size.width, field.size.height);
    // Whether the field had the keyboard before that or not.
    for before in [beside_it, field.center()] {
        let mut press = |x: Pixels, y: Pixels| {
            press_at(&h, cx, before);
            right(&h, cx, field.origin + point(x, y));
            let opened = ["popup-menu", "about"].map(|id| is_drawn(&h, cx, id));
            h.press(cx, "escape", 1);
            assert_ne!(opened[0], opened[1], "one of them at {x}, {y}");
            opened[0]
        };
        for y in [2., 5., 16., 26., 29.] {
            assert!(press(wide / 2., px(y)), "its own at {y}");
            for x in [px(3.), wide - px(3.)] {
                assert!(!press(x, px(y)), "the page's at {x}, {y}");
            }
        }
        for y in [px(0.5), high - px(0.5)] {
            press(wide / 2., y);
        }
    }
}

#[gpui_kit::test]
async fn a_link_opens_beside_or_in_the_bar_as_locked_as_its_square(cx: &mut TestAppContext) {
    for (title, locked) in [
        ("Open Beside", false),
        ("Open Beside", true),
        ("Open in the Bar", false),
        ("Open in the Bar", true),
    ] {
        let case = format!("{title}, locked: {locked}");
        let server = scripted::Server::default();
        let (h, tabs) = squares(cx, &server, &["/links", "/draft"]).await;
        let [links, draft] = tabs[..] else { panic!() };
        if locked {
            stage(&h, cx, StageMove::ToggleLock(links));
        }
        // It loads for as long as the test wants.
        let (answer, _body) = scripted::Answer::fed();
        server.answer("/b", answer);
        on(&h, cx, links, "next");
        let was = desks(&h, cx);
        choose(&h, cx, title);
        let now = desks(&h, cx);
        let new = now.current().tabs().last().unwrap();
        assert!(was.find(new).is_none(), "{case}");
        // Before anything of it is here.
        let loads = h.update(cx, |w, _| {
            let tab = w.tabs().tab(new).unwrap();
            matches!(tab.load_state(), LoadState::Loading { .. })
        });
        assert!(loads, "{case}");
        assert_eq!(server.requests_to("/b"), 1, "{case}");
        assert_eq!(now.is_locked(new), locked, "{case}");
        assert!(!now.is_locked(draft), "{case}");
        if title == "Open Beside" {
            assert_eq!(now.on_screen().len(), 3, "{case}");
            assert_eq!(active(&h, cx), new, "{case}");
        } else {
            assert_eq!(now.current().tree(), was.current().tree(), "{case}");
            assert_eq!(active(&h, cx), links, "{case}");
        }
        // The page with the link stays, and nothing of it is anywhere else.
        assert_eq!(url(&h, cx, links), Some(address("/links")), "{case}");
        assert_eq!(copied(cx), None, "{case}");
    }
}

/// What is copied is where a link leads, whole, and one that leads nowhere a browser goes opens nothing.
#[gpui_kit::test]
async fn the_address_of_a_link_is_copied_whole(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/links"]).await;
    let links = tabs[0];
    for (id, leads) in [
        ("next", address("/b")),
        ("away", "https://elsewhere.test/".to_owned()),
    ] {
        on(&h, cx, links, id);
        choose(&h, cx, "Copy Link");
        assert_eq!(copied(cx), Some(leads));
    }
    // A click on the box adds one to an address for letters.
    click(&h, cx, links, "text");
    h.until(cx, "the page", |w, _| text_in(w, links, "n") == "1")
        .await;
    on(&h, cx, links, "write");
    assert!(is_open(&h, cx) && rows(&h, cx).is_empty());
    let was = desks(&h, cx);
    let expected = ["Open Beside", "Open in the Bar", "Copy Link"];
    assert_eq!(all_rows(&h, cx), expected.map(|t| format!("{t}{NOT_NOW}")));
    for title in expected {
        choose(&h, cx, title);
        assert!(is_open(&h, cx), "{title}");
    }
    assert_eq!(desks(&h, cx), was);
    assert_eq!(copied(cx).as_deref(), Some("https://elsewhere.test/"));
}

/// A document with a link in its first line.
pub(super) fn article(path: &str) -> Vec<u8> {
    use rweb::data::PageData;
    use rweb::doc::{DocBlock, Document, InlineSpan};
    let doc = Document::new().title("Article").block(DocBlock::paragraph([
        InlineSpan::link("/next", "The next one"),
        InlineSpan::text(" comes after this, and nothing after that."),
    ]));
    scripted::data_page(path, &PageData::Document(doc))
}

/// Where that link is in the square of `page`, which shows an [`article`].
pub(super) fn link_of_article(h: &Harness, cx: &mut TestAppContext, page: TabKey) -> Point<Pixels> {
    let body = in_square(h, cx, page, |s, _| s.find("page").bounds());
    let view = h.update(cx, |w, _| w.document_of(page).cloned());
    view.expect("a document").update(cx, |d, _| {
        let words = SelectionRange::new(DocPos::new(0, 0), DocPos::new(0, 3));
        let line = d.flow_mut().range_rects(words)[0];
        let x = d.flow().column_x() + line.x;
        body.origin + point(px(x.to_px()) + px(2.), px(line.bottom().to_px()) - px(4.))
    })
}

#[gpui_kit::test]
async fn a_text_page_has_the_same_menus(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    server.answer("/article", scripted::Answer::frames(&article("/article")));
    let page = beside(&h, cx, "/article").await;
    let view = h
        .update(cx, |w, _| w.document_of(page).cloned())
        .expect("a document");
    let body = in_square(&h, cx, page, |s, _| s.find("page").bounds());
    let link = link_of_article(&h, cx, page);
    right(&h, cx, link);
    assert_eq!(
        all_rows(&h, cx),
        ["Open Beside", "Open in the Bar", "Copy Link"]
    );
    choose(&h, cx, "Copy Link");
    assert_eq!(copied(cx), Some(address("/next")));
    // Beside it, with nothing selected and with something.
    let beside_it = body.center();
    right(&h, cx, beside_it);
    let of_page = ["Back", "Forward", "Reload", "Copy Address"];
    let says = all_rows(&h, cx).join(" ");
    assert!(of_page.iter().all(|title| says.contains(title)), "{says}");
    choose(&h, cx, "Copy Address");
    assert_eq!(copied(cx), Some(address("/article")));
    view.update(cx, |d, cx| d.select_all(cx));
    right(&h, cx, beside_it);
    assert_eq!(all_rows(&h, cx), ["Copy"]);
    // Of that page, whichever is the active one.
    stage(&h, cx, StageMove::Focus(tabs[0]));
    choose(&h, cx, "Copy");
    assert!(copied(cx).unwrap().contains("nothing after that"));
    // Its key asks where the selection is.
    stage(&h, cx, StageMove::Focus(page));
    h.press(cx, "shift-f10", 1);
    assert_eq!(all_rows(&h, cx), ["Copy"]);
    let menu = h.frame(cx, |w, _| w.find("about").bounds());
    assert!(body.contains(&menu.origin), "{menu:?}");
    assert!(menu.top() > link.y, "below what is selected: {menu:?}");
    h.press(cx, "escape", 1);
    // While it selects with the left button the other one is nothing.
    mouse(&h, cx, link, MouseButton::Left, true);
    right(&h, cx, beside_it);
    assert!(!is_open(&h, cx));
    mouse(&h, cx, link, MouseButton::Left, false);
}

/// In a 3D scene the button moves that, and no menu is in the way of it.
#[gpui_kit::test]
async fn the_right_button_moves_a_scene(cx: &mut TestAppContext) {
    use rweb::data::PageData;
    use rweb::scene::{Camera3d, OrbitControls, Scene3dDesc};
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/draft"]).await;
    let camera = Camera3d::perspective(45.0).orbit(OrbitControls::default());
    let page = PageData::Scene(Box::new(Scene3dDesc::new(camera)));
    let page = scripted::data_page("/scene", &page);
    server.answer("/scene", scripted::Answer::frames(&page));
    let scene = beside(&h, cx, "/scene").await;
    let view = h.update(cx, |w, _| w.scene_view().cloned()).unwrap();
    let eye = |cx: &mut TestAppContext| {
        view.read_with(cx, |s, _| {
            s.viewport().orbit().expect("it can be moved").eye()
        })
    };
    let still = eye(cx);
    let at = in_square(&h, cx, scene, |s, _| s.find("page").bounds()).center();
    mouse(&h, cx, at, MouseButton::Right, true);
    drawn(&h, cx);
    assert!(!is_open(&h, cx));
    let to = at + point(px(60.), px(40.));
    let moves = MouseMoveEvent {
        position: to,
        pressed_button: Some(MouseButton::Right),
        ..Default::default()
    };
    h.frame(cx, |w, cx| w.dispatch_event(moves.to_platform_input(), cx));
    assert_ne!(eye(cx), still);
    mouse(&h, cx, to, MouseButton::Right, false);
    drawn(&h, cx);
    assert!(!is_open(&h, cx));
}

/// A tab that was asked for nothing has nothing to load again, nor an address.
#[gpui_kit::test]
async fn the_menu_of_an_empty_tab_can_do_nothing(cx: &mut TestAppContext) {
    let h = open(cx, Rc::new(scripted::Server::default()));
    let tab = active(&h, cx);
    on_page(&h, cx, tab);
    assert!(is_open(&h, cx));
    let of_page = ["Back", "Forward", "Reload", "Copy Address"];
    assert_eq!(all_rows(&h, cx), of_page.map(|t| format!("{t}{NOT_NOW}")));
}

/// On an HTML page the button and the key are the web view's.
#[gpui_kit::test]
async fn an_html_page_keeps_its_own_menu(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let [_, (two, _)] = views;
    let native = native(&h, cx);
    on_page(&h, cx, two);
    assert!(!is_open(&h, cx));
    h.press(cx, "shift-f10", 1);
    assert!(!is_open(&h, cx));
    // The key goes on to a web view that has the keyboard.
    native.generation.set(generation(&h, cx, two));
    let taken = h.frame(cx, |w, cx| {
        let key = gpui_kit::Keystroke::parse_with_os("shift-f10", cx.platform_info().os);
        w.dispatch_keystroke(key.unwrap(), cx)
    });
    assert!(!taken && !is_open(&h, cx));
    // Its tab has the menu every tab has.
    on_pill(&h, cx, two);
    choose(&h, cx, "Lock");
    assert!(desks(&h, cx).is_locked(two));
}

#[gpui_kit::test]
async fn the_key_is_about_what_has_the_keyboard(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/links"]).await;
    let [draft, links] = tabs[..] else { panic!() };
    // Nothing of the page has it: the menu stands at the top of the page.
    h.press(cx, "shift-f10", 1);
    assert!(rows(&h, cx).contains(&"Copy Address".to_owned()));
    let menu = h.frame(cx, |w, _| w.find("about").bounds());
    let page = in_square(&h, cx, links, |s, _| s.find("page").bounds());
    assert!(page.contains(&menu.origin), "{menu:?} {page:?}");
    h.press(cx, "escape", 1);
    // While an overlay is open it is nothing: a menu has no menu.
    act(&h, cx, Box::new(ToggleMenu));
    h.press(cx, "shift-f10", 1);
    assert!(is_drawn(&h, cx, "menu") && !is_drawn(&h, cx, "about"));
    h.press(cx, "escape", 1);
    on_pill(&h, cx, draft);
    let of_pill = all_rows(&h, cx);
    h.press(cx, "shift-f10", 1);
    assert_eq!(all_rows(&h, cx), of_pill);
    h.press(cx, "escape", 1);
    h.press(cx, "shift-f10", 1);
    choose(&h, cx, "Copy Address");
    assert_eq!(copied(cx), Some(address("/links")));
    // A link has it: its own menu, right below it.
    while !focused(&h, cx, links, "next") {
        h.press(cx, "tab", 1);
    }
    h.press(cx, "shift-f10", 1);
    let menu = h.frame(cx, |w, _| w.find("about").bounds());
    let link = place(&h, cx, links, "next");
    assert!((menu.top() - link.bottom()).abs() <= px(1.), "{menu:?}");
    choose(&h, cx, "Copy Link");
    assert_eq!(copied(cx), Some(address("/b")));
    assert!(focused(&h, cx, links, "next"), "it has the keyboard again");
    // A pill, to which the arrows go. It is not that of the active tab for that.
    for (edge, title) in [(DockEdge::Top, "Lock"), (DockEdge::Bottom, "Unlock")] {
        stage(&h, cx, StageMove::SetDockEdge(edge));
        ring_on_pill(&h, cx, draft);
        h.press(cx, "shift-f10", 1);
        let (menu, pill) = h.frame(cx, |w, _| {
            (w.find("about").bounds(), pill(w, draft).bounds())
        });
        assert!(!menu.intersects(&pill), "{edge:?}: {menu:?} {pill:?}");
        assert!((menu.left() - pill.left()).abs() <= px(1.));
        choose(&h, cx, title);
        assert_eq!(desks(&h, cx).is_locked(draft), title == "Lock");
        assert!(!desks(&h, cx).is_locked(links));
    }
    // Nothing is on an empty stage.
    for tab in tabs {
        stage(&h, cx, StageMove::DockToBar(tab));
    }
    h.press(cx, "shift-f10", 1);
    assert!(!is_open(&h, cx));
}

/// It is walked and closed as the browser's own menu is, and gives the keyboard back.
#[gpui_kit::test]
async fn a_menu_is_walked_and_closed_like_the_other_one(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    click(&h, cx, one, "draft");
    on_pill(&h, cx, two);
    let can = rows(&h, cx);
    assert!(can.len() > 4);
    let at = |h: &Harness, cx: &mut TestAppContext| row_with_focus(h, cx);
    assert_eq!(at(&h, cx), None);
    for (keys, row) in [
        ("down", 0),
        ("down", 1),
        ("up", 0),
        ("up", can.len() - 1),
        ("home", 0),
        ("end", can.len() - 1),
        ("tab", 0),
    ] {
        h.press(cx, keys, 1);
        assert_eq!(at(&h, cx).as_ref(), Some(&can[row]), "{keys}");
    }
    h.press(cx, "end", 1);
    h.press(cx, "up", 1);
    assert_eq!(at(&h, cx).as_deref(), Some("Move to Desk 3"));
    h.press(cx, "enter", 1);
    assert_eq!(desks(&h, cx).find(two), Some((2, 0)));
    assert!(!is_open(&h, cx) && focused(&h, cx, one, "draft"));

    // Closed without anything done.
    fixture::serve_page(&server, "/layers", "/layers", CapabilityMask::EMPTY);
    let back = beside(&h, cx, "/layers").await;
    stage(&h, cx, StageMove::Focus(one));
    let was = desks(&h, cx);
    let page = in_square(&h, cx, one, |s, _| s.find("page").bounds()).center();
    let field = place(&h, cx, one, "draft").center();
    type Step = Box<dyn Fn(&Harness, &mut TestAppContext)>;
    let closes: [(&str, Step); 5] = [
        ("escape", Box::new(|h, cx| h.press(cx, "escape", 1))),
        (
            "a click beside it",
            Box::new(move |h, cx| press_at(h, cx, page)),
        ),
        ("another button", Box::new(move |h, cx| right(h, cx, page))),
        (
            "a click on a field",
            Box::new(move |h, cx| press_at(h, cx, field)),
        ),
        (
            "another overlay",
            Box::new(|h, cx| {
                act(h, cx, Box::new(ToggleMenu));
                assert!(is_drawn(h, cx, "menu"));
                act(h, cx, Box::new(ToggleMenu));
            }),
        ),
    ];
    for (what, close) in closes {
        on_pill(&h, cx, back);
        assert!(is_open(&h, cx), "{what}");
        close(&h, cx);
        assert!(!is_open(&h, cx), "{what}");
        assert_eq!(desks(&h, cx), was, "{what}");
        assert!(focused(&h, cx, one, "draft"), "{what}");
    }
}

/// What it is about takes it along, wherever that goes and whoever has it go.
#[gpui_kit::test]
async fn a_menu_goes_with_what_it_is_about(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/links", "/draft", "/tall"]).await;
    let [links, draft, tall] = tabs[..] else {
        panic!()
    };
    type Ask = fn(&Harness, &mut TestAppContext, TabKey);
    let asks: [(&str, Ask); 3] = [
        ("tab", on_pill),
        ("page", on_page),
        ("link", |h, cx, tab| on(h, cx, tab, "next")),
    ];
    let moves = [
        ("another square", StageMove::DockToBar(draft), true, true),
        ("another tab", StageMove::Close(tall), true, true),
        ("its own square", StageMove::DockToBar(links), true, false),
        ("a desk", StageMove::SwitchDesk(1), false, false),
        ("its tab", StageMove::Close(links), false, false),
    ];
    let whole = desks(&h, cx);
    for (what, ask) in asks {
        for (goes, mv, tab_stays, page_stays) in &moves {
            // The last one ends it for the others.
            if matches!(mv, StageMove::Close(tab) if *tab == tall || what != "link") {
                continue;
            }
            ask(&h, cx, links);
            assert!(is_open(&h, cx), "{what}, {goes}");
            stage(&h, cx, mv.clone());
            let stays = if what == "tab" { tab_stays } else { page_stays };
            assert_eq!(is_open(&h, cx), *stays, "{what}, {goes}");
            h.press(cx, "escape", 1);
            if desks(&h, cx).find(links).is_none() {
                return;
            }
            stage(&h, cx, StageMove::SwitchDesk(0));
            stage(&h, cx, StageMove::Solo(links));
            for tab in [draft, tall] {
                let drop = Some((links, DropAction::Split(SplitSide::Right)));
                let ratio = None;
                stage(&h, cx, StageMove::PullToStage { tab, drop, ratio });
            }
            assert_eq!(on_screen_of(&whole), on_screen_of(&desks(&h, cx)));
        }
    }
}

fn on_screen_of(desks: &Desks) -> usize {
    desks.on_screen().len()
}

/// Another page takes the place of the one that was pressed: a link of it is no link of that.
#[gpui_kit::test]
async fn a_menu_goes_with_the_page_it_is_about(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/links", "/draft"]).await;
    let links = tabs[0];
    for id in ["next", "dot"] {
        on(&h, cx, links, id);
        assert!(is_open(&h, cx));
        let (answer, pipe) = scripted::Answer::fed();
        server.answer("/tall", answer);
        go(&h, cx, "/tall");
        cx.run_until_parked();
        assert!(is_open(&h, cx), "it is there while the other one loads");
        pipe.push(&fixture::page_stream("/tall", CapabilityMask::EMPTY));
        pipe.close();
        h.ready(cx).await;
        assert!(!is_open(&h, cx), "{id}");
        fixture::serve_page(&server, "/links", "/links", CapabilityMask::EMPTY);
        go(&h, cx, "/links");
        h.ready(cx).await;
        drawn(&h, cx);
    }

    // That of another site is another page from the start: nothing shows of the one it was.
    for redirected in [false, true] {
        for id in ["next", "dot"] {
            on(&h, cx, links, id);
            assert!(is_open(&h, cx));
            let (answer, pipe) = scripted::Answer::fed();
            let other = "http://localhost:4000";
            server.answer_url(&format!("{other}/slow"), answer);
            if redirected {
                let (mut first, sends_on) = scripted::Answer::awaited();
                first.status = 302;
                server.answer("/go", first.header("location", &format!("{other}/slow")));
                go(&h, cx, "/go");
                cx.run_until_parked();
                assert!(is_open(&h, cx), "it is there while the other one loads");
                sends_on.close();
            } else {
                h.update(cx, |w, cx| w.open_address(other, "/slow", cx));
            }
            cx.run_until_parked();
            drawn(&h, cx);
            assert!(!is_open(&h, cx), "{id}, {redirected}");
            drop(pipe);
            fixture::serve_page(&server, "/links", "/links", CapabilityMask::EMPTY);
            go(&h, cx, "/links");
            h.ready(cx).await;
            drawn(&h, cx);
        }
    }
}

/// The scripted server, but that it falls over when it is asked for `/falls`.
struct Falls(scripted::Server);

impl Fetcher for Falls {
    fn fetch(&self, request: Request) -> LocalFuture<Result<Response, FetchError>> {
        assert!(!request.url.ends_with("/falls"), "the fetcher fell over");
        self.0.fetch(request)
    }
}

/// What comes need not be a page, and what goes neither: the rows would act on what came.
#[gpui_kit::test]
async fn a_menu_goes_with_whatever_its_page_gives_way_to(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = html_window(cx, Rc::new(Falls(server.clone())));
    fixture::serve_module(&server);
    let tab = active(&h, cx);
    let serve_links = || fixture::serve_page(&server, "/links", "/links", CapabilityMask::EMPTY);
    let html = || scripted::Answer::full(200, "text/html", b"<p>a page</p>");
    let fails = || scripted::Answer::full(500, "text/plain", b"down");
    for (what, origin, path) in [
        ("a document", ORIGIN, "/article"),
        ("a failure", ORIGIN, "/down"),
        ("a crash", ORIGIN, "/falls"),
        ("one that is not opened", ORIGIN, "/html"),
        ("an HTML page", "http://localhost:4000", "/html"),
    ] {
        for id in ["next", "dot"] {
            serve_links();
            go(&h, cx, "/links");
            h.ready(cx).await;
            on(&h, cx, tab, id);
            assert!(is_open(&h, cx), "{what}, {id}");
            server.answer("/down", fails());
            server.answer("/article", scripted::Answer::frames(&article("/article")));
            server.answer_url(&format!("{origin}/html"), html());
            h.update(cx, |w, cx| w.open_address(origin, path, cx));
            h.until(cx, what, |w, _| {
                let loads = matches!(w.active().load_state(), LoadState::Loading { .. });
                !loads || matches!(w.active().slot(), Slot::Web(_))
            })
            .await;
            assert!(!is_open(&h, cx), "{what}, {id}");
        }
    }

    let fail = async |cx: &mut TestAppContext, what: &str| {
        server.answer("/down", fails());
        go(&h, cx, "/down");
        h.until(cx, what, |w, _| {
            matches!(w.active().load_state(), LoadState::Failed { .. })
        })
        .await;
    };

    // A text page stays when the next load fails, but the tab is not at its address any more.
    server.answer("/article", scripted::Answer::frames(&article("/article")));
    go(&h, cx, "/article");
    h.ready(cx).await;
    on_page(&h, cx, tab);
    assert!(is_open(&h, cx));
    fail(cx, "a failure over the last good page").await;
    assert!(is_drawn(&h, cx, "strip"));
    assert!(!is_open(&h, cx));

    // One whose rest does not come is at its address still, and nothing took its place.
    let lines = (0..80).map(|n| rweb::doc::DocBlock::text(format!("Row {n}")));
    let page = rweb::doc::Document::new().title("Rows").blocks(lines);
    let (answer, pipe) = scripted::Answer::fed();
    server.answer("/rows", answer);
    go(&h, cx, "/rows");
    for part in &scripted::content_parts("/rows", &page, &[40])[..2] {
        pipe.push(part);
    }
    h.until(cx, "the first part", |w, cx| {
        let document = w.document_view().map(|d| d.read(cx).flow().block_count());
        document == Some(40)
    })
    .await;
    on_page(&h, cx, tab);
    assert!(is_open(&h, cx));
    pipe.close();
    h.until(cx, "the end of what came", |w, _| {
        matches!(w.active().load_state(), LoadState::Failed { .. })
    })
    .await;
    assert!(is_drawn(&h, cx, "strip"));
    assert!(is_open(&h, cx), "the page is there");
    h.press(cx, "escape", 1);

    // Another failure, when it was tried again.
    serve_links();
    go(&h, cx, "/links");
    h.ready(cx).await;
    fail(cx, "a failure").await;
    on_page(&h, cx, tab);
    assert!(is_open(&h, cx));
    fail(cx, "another one").await;
    assert!(!is_open(&h, cx));
    // An overlay that is opened in the moment in which something comes is not about that, and stays.
    let (answer, _pipe) = scripted::Answer::fed();
    server.answer("/links", answer);
    go(&h, cx, "/links");
    on_page(&h, cx, tab);
    assert!(is_open(&h, cx));
    cx.update_window(h.window, |_, window, cx| {
        h.view.update(cx, |w, cx| w.stop(cx));
        window.render_frame(cx);
        h.view.update(cx, |w, cx| w.toggle_engine_info(cx));
    })
    .unwrap();
    assert!(!is_drawn(&h, cx, "about"));
    assert!(h.update(cx, |w, _| w.engine_info_open()));
}

/// Wherever it is asked for it is all in the window, and not under the pointer where there is room.
#[gpui_kit::test]
async fn a_menu_stays_in_the_window(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/layers", "/tall"]).await;
    for (width, height) in [(1000., 700.), (500., 400.), (230., 160.)] {
        cx.simulate_window_resize(h.window, size(px(width), px(height)));
        drawn(&h, cx);
        let window = Bounds::new(Point::default(), size(px(width), px(height)));
        for tab in &tabs {
            stage(&h, cx, StageMove::Focus(*tab));
            let page = in_square(&h, cx, *tab, |s, _| s.find("page").bounds());
            let (near, far) = (point(px(3.), px(3.)), page.bottom_right() - page.origin);
            for at in [
                page.origin + near,
                page.origin + point(far.x - px(3.), px(3.)),
                page.origin + point(px(3.), far.y - px(3.)),
                page.bottom_right() - near,
            ] {
                right(&h, cx, at);
                assert!(is_open(&h, cx), "{width}: {at:?}");
                let menu = h.frame(cx, |w, _| w.find("about").bounds());
                assert_eq!(menu, menu.intersect(&window), "{width}: {at:?}");
                if width > 400. {
                    let inside = menu.contains(&(at + point(px(1.), px(1.))))
                        && menu.contains(&(at - point(px(1.), px(1.))));
                    assert!(!inside, "{width}: {at:?} {menu:?}");
                }
                h.press(cx, "escape", 1);
            }
        }
    }
    // The longest one, in a window that is lower than it: its last row is reached.
    let (width, height) = (500., 160.);
    cx.simulate_window_resize(h.window, size(px(width), px(height)));
    let window = Bounds::new(Point::default(), size(px(width), px(height)));
    on_pill(&h, cx, tabs[1]);
    h.press(cx, "end", 1);
    assert_eq!(row_with_focus(&h, cx).as_deref(), Some("Close"));
    let (menu, row) = h.frame(cx, |w, _| {
        (w.find("about").bounds(), w.find("about-close").bounds())
    });
    for part in [menu, row] {
        assert_eq!(part, part.intersect(&window));
    }
}

/// The right button on a pill opens an overlay, as the menu's button does: what is typed goes on after it.
#[gpui_kit::test]
async fn the_menu_of_a_tab_leaves_what_is_typed(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    for tab in [one, two] {
        // On the button that closes it, too.
        for id in ["pill", "pill-close"] {
            h.press(cx, "secondary-l", 1);
            h.types(cx, "example");
            let field = field_with_focus(&h, cx);
            drawn(&h, cx);
            let at = h.frame(cx, |w, _| w.find((id, tab)).bounds()).center();
            right(&h, cx, at);
            assert!(is_open(&h, cx) && typing(&h, cx, two), "{id}");
            h.press(cx, "escape", 1);
            assert_eq!(field_with_focus(&h, cx), field);
            assert!(in_field(&h, cx, &field).0.ends_with("example"));
            h.press(cx, "escape", 1);
        }
    }
    assert_eq!(desks(&h, cx).current().len(), 2);
    // And find.
    h.press(cx, "secondary-f", 1);
    h.types(cx, "a");
    on_pill(&h, cx, one);
    h.press(cx, "escape", 1);
    h.types(cx, "b");
    assert_eq!(query(&h, cx).as_deref(), Some("ab"));
    // On the page it is a press beside the address.
    h.press(cx, "escape", 1);
    h.press(cx, "secondary-l", 1);
    on_page(&h, cx, two);
    assert!(is_open(&h, cx) && !typing(&h, cx, two));
}
