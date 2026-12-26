//! The icons of the sites in the pills of their tabs: when one is asked for and when not, what stands in
//! a pill when a site answers with something else, and how one is drawn.

use std::sync::Arc;

use gpui_kit::{RenderImage, rgb};
use rweb_browser::gpui::Look;
use rweb_browser::site_icon::{MAX_SITES, PATH, SIDE, has_come, site_of};
use rweb_browser::tab::Slot;
use rweb_browser::web::{WebProfile, WebSurfaces};
use rweb_protocol::cookie::SiteContext;
use rweb_runtime::transport::Credentials;
use rweb_webview::policy::WebFallbackMode;
use rweb_webview::scripted::ScriptedFactory;

use super::*;

const RED: [u8; 4] = [220, 40, 30, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];
const WHITE: [u8; 4] = [255; 4];

/// An icon of one colour, and an answer with one.
fn png(colour: [u8; 4]) -> Vec<u8> {
    rweb_3d::glb::png(SIDE, SIDE, &colour.repeat((SIDE * SIDE) as usize))
}

fn icon(colour: [u8; 4]) -> scripted::Answer {
    scripted::Answer::full(200, "image/x-icon", &png(colour))
}

/// A window as the browser opens one for a user, on `server`.
fn open_with_icons(cx: &mut TestAppContext, server: &scripted::Server) -> Harness {
    open_made(
        cx,
        Rc::new(server.clone()),
        RuntimeLimits::DEFAULT,
        |rt| rt,
        |w, _| w.with_site_icons(),
    )
}

/// Has the active tab go to the page `/` of `origin`, whose title is `title`.
fn go_to(
    h: &Harness,
    cx: &mut TestAppContext,
    server: &scripted::Server,
    origin: &str,
    title: &str,
) {
    let page = scripted::Answer::frames(&doc_bytes("/", title));
    server.answer_url(&format!("{origin}/"), page);
    h.update(cx, |w, cx| w.open_address(origin, "/", cx));
}

/// Draws until all that can be answered was, and is drawn.
fn settle(h: &Harness, cx: &mut TestAppContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        h.frame(cx, |_, _| ());
    }
}

/// How often the icon of `origin` was asked for.
fn asked(server: &scripted::Server, origin: &str) -> usize {
    let url = format!("{origin}{PATH}");
    let requests = server.requests.borrow();
    requests.iter().filter(|r| r.url == url).count()
}

/// How often any was.
fn asked_any(server: &scripted::Server) -> usize {
    let requests = server.requests.borrow();
    requests
        .iter()
        .filter(|r| r.url.contains("favicon"))
        .count()
}

/// With which cookies the icon of `origin` was asked for last.
fn credentials(server: &scripted::Server, origin: &str) -> Credentials {
    let url = format!("{origin}{PATH}");
    let requests = server.requests.borrow();
    let last = requests.iter().rev().find(|r| r.url == url);
    last.expect("a request for the icon").credentials
}

/// The icon in the pill of `tab`, as drawn.
fn in_pill(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Option<Bounds<Pixels>> {
    let icon = |w: &mut gpui_kit::Window| {
        let icon = w.within(("pill", tab)).try_find("pill-icon")?;
        Some(icon.bounds())
    };
    h.frame(cx, |w, _| icon(w))
}

fn picture(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Option<Arc<RenderImage>> {
    h.update(cx, |w, _| w.site_icon_drawn(tab))
}

fn title(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> String {
    h.frame(cx, |w, _| {
        pill(w, tab).label().unwrap_or_default().to_owned()
    })
}

/// What the developer tools say of the page and of what belongs to it.
fn stats(h: &Harness, cx: &mut TestAppContext) -> String {
    h.toggle_devtools(cx);
    let stats = h.frame(cx, |w, _| {
        w.find("devtools-stats").label().unwrap_or("").to_owned()
    });
    h.toggle_devtools(cx);
    stats
}

#[gpui_kit::test]
async fn the_icon_of_a_site_stands_in_its_pill_and_nowhere_else(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open_with_icons(cx, &server);
    let tab = active(&h, cx);
    settle(&h, cx);
    assert_eq!(asked_any(&server), 0, "an empty tab shows no site");

    // Its page is on its way: nothing is asked for that nobody may come to see.
    let (page, body) = scripted::Answer::fed();
    server.answer("/a", page);
    let (answer, bytes) = scripted::Answer::fed();
    server.answer(PATH, answer);
    go(&h, cx, "/a");
    settle(&h, cx);
    assert_eq!(asked_any(&server), 0);
    body.push(&doc_bytes("/a", "A"));
    body.close();
    h.ready(cx).await;
    settle(&h, cx);
    assert_eq!(asked(&server, ORIGIN), 1);
    let with_cookies = Credentials::Include(SiteContext::SameSite);
    assert_eq!(
        credentials(&server, ORIGIN),
        with_cookies,
        "as for an image"
    );
    // It waits for its icon, and everything else goes on.
    assert_eq!(in_pill(&h, cx, tab), None);
    assert_eq!(h.document_title(cx), "A");
    let named = title(&h, cx, tab);
    let received = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, _| {
            let page = w.active().page_context().expect("a page");
            page.stats.bytes_received()
        })
    };
    let before = received(&h, cx);
    let png = png(RED);
    let mut drawn_again = pin!(cx.notifications(&h.view));
    bytes.push(&png);
    bytes.close();
    // It is read away from the window's thread: before that was done there is none.
    let executor = cx.executor();
    let work = executor.dispatcher().as_test().unwrap();
    while !work.tick(true) {
        assert!(picture(&h, cx, tab).is_none() && work.tick(false));
    }
    cx.run_until_parked();
    let again = std::future::poll_fn(|c| Poll::Ready(drawn_again.as_mut().poll_next(c))).await;
    assert!(matches!(again, Poll::Ready(Some(_))), "it is drawn at once");
    settle(&h, cx);
    // The page's other requests are counted so too, for the developer tools.
    assert_eq!(received(&h, cx), before + png.len() as u64);

    // Before the title, as large as all are, and nothing is said of it.
    let at = in_pill(&h, cx, tab).expect("an icon");
    assert_eq!(at.size, size(px(16.), px(16.)));
    h.frame(cx, |w, _| {
        let title = w.within(("pill", tab)).find("pill-title").bounds();
        assert!(at.right() <= title.left());
    });
    assert_eq!(title(&h, cx, tab), named);
    let drawn = picture(&h, cx, tab).unwrap();
    // In its colours: the window has blue first.
    let [r, g, b, a] = RED;
    let pixels = drawn.as_bytes(0).unwrap().as_chunks::<4>().0;
    assert_eq!(pixels.len() as u32, SIDE * SIDE);
    assert!(pixels.iter().all(|pixel| *pixel == [b, g, r, a]));
    h.frame(cx, |w, _| {
        assert!(w.has_image_atlas_entry(&drawn));
        assert_eq!(w.find_all("pill-icon").len(), 1);
        let square = w.within(("square", tab));
        assert!(square.try_find("pill-icon").is_none());
    });

    // Another tab of the site has the same one, with no other request.
    server.answer("/b", scripted::Answer::frames(&doc_bytes("/b", "B")));
    let other = beside(&h, cx, "/b").await;
    settle(&h, cx);
    assert!(in_pill(&h, cx, other).is_some());
    assert!(Arc::ptr_eq(&picture(&h, cx, other).unwrap(), &drawn));
    assert_eq!(asked_any(&server), 1);
}

/// Where the title of the active tab begins in its pill, and how wide that is.
fn title_at(h: &Harness, cx: &mut TestAppContext) -> (Pixels, Pixels) {
    let tab = active(h, cx);
    h.frame(cx, |w, _| {
        let title = w.within(("pill", tab)).find("pill-title").bounds();
        let pill = pill(w, tab).bounds();
        (title.left() - pill.left(), pill.size.width)
    })
}

#[gpui_kit::test]
async fn no_title_moves_when_an_icon_comes_or_when_there_is_none(cx: &mut TestAppContext) {
    let png = png(RED);
    for (status, answer) in [(200, png.as_slice()), (404, b"not here")] {
        let server = scripted::Server::default();
        let h = open_with_icons(cx, &server);
        let (empty, _) = title_at(&h, cx);
        server.answer("/a", scripted::Answer::frames(&doc_bytes("/a", "A")));
        let (page, bytes) = scripted::Answer::fed();
        server.answer(PATH, scripted::Answer { status, ..page });
        go(&h, cx, "/a");
        h.ready(cx).await;
        settle(&h, cx);
        let waiting = title_at(&h, cx);
        assert_eq!(waiting.0, empty + px(16. + 5.), "there is room for one");
        bytes.push(answer);
        bytes.close();
        settle(&h, cx);
        let tab = active(&h, cx);
        assert_eq!(in_pill(&h, cx, tab).is_some(), status == 200);
        assert_eq!(title_at(&h, cx), waiting);
    }
    // Nor in a window that asks for none.
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let (empty, _) = title_at(&h, cx);
    server.answer("/a", scripted::Answer::frames(&doc_bytes("/a", "A")));
    go(&h, cx, "/a");
    h.ready(cx).await;
    settle(&h, cx);
    assert_eq!(title_at(&h, cx).0, empty + px(16. + 5.));
}

#[gpui_kit::test]
async fn an_icon_is_asked_for_only_in_a_window_that_asks_and_for_a_page_that_came(
    cx: &mut TestAppContext,
) {
    // A window that was not told to.
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    server.answer("/a", scripted::Answer::frames(&doc_bytes("/a", "A")));
    server.answer(PATH, icon(RED));
    go(&h, cx, "/a");
    h.ready(cx).await;
    settle(&h, cx);
    let tab = active(&h, cx);
    assert_eq!(in_pill(&h, cx, tab), None);
    assert_eq!(asked_any(&server), 0);

    // A page that failed, and then came.
    let h = open_with_icons(cx, &server);
    let tab = active(&h, cx);
    server.answer("/x", scripted::Answer::full(500, "text/plain", b"down"));
    go(&h, cx, "/x");
    h.until(cx, "the failure", |w, _| {
        matches!(w.active().load_state(), LoadState::Failed { .. })
    })
    .await;
    settle(&h, cx);
    assert_eq!(asked_any(&server), 0);
    server.answer("/x", scripted::Answer::frames(&doc_bytes("/x", "Up again")));
    h.frame(cx, |w, cx| w.click("page-retry", cx));
    h.ready(cx).await;
    settle(&h, cx);
    assert_eq!(asked(&server, ORIGIN), 1);
    assert!(in_pill(&h, cx, tab).is_some());
}

#[gpui_kit::test]
async fn a_smoke_run_asks_for_no_icon(cx: &mut TestAppContext) {
    use rweb_browser::cli::SmokeLoads;
    let server = scripted::Server::default();
    let h = open_with_icons(cx, &server);
    let page = scripted::Answer::frames(&doc_bytes("/a", "A"));
    server.answer_url("http://localhost:4000/a", page);
    let lines = Rc::new(Cell::new(0));
    let sink = lines.clone();
    h.update(cx, |w, cx| {
        let urls = vec!["localhost:4000/a".into()];
        let wait = Duration::from_secs(30);
        let count = Box::new(move |_: &_| sink.set(sink.get() + 1));
        w.smoke(urls, SmokeLoads::Typed, None, wait, count, cx)
    });
    h.ready(cx).await;
    settle(&h, cx);
    assert_eq!(lines.get(), 1);
    assert_eq!(asked_any(&server), 0);
}

#[gpui_kit::test]
async fn an_icon_is_asked_for_after_what_the_page_shows(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    fixture::serve(&server, "/links", "/links", CapabilityMask::EMPTY);
    let (dot, body) = scripted::Answer::fed();
    server.answer("/dot.png", dot);
    server.answer(PATH, icon(RED));
    let h = open_with_icons(cx, &server);
    go(&h, cx, "/links");
    h.ready(cx).await;
    settle(&h, cx);
    assert_eq!(server.requests_to("/dot.png"), 1);
    assert_eq!(asked_any(&server), 0);
    body.push(&rweb_3d::glb::png(6, 4, &[200; 6 * 4 * 4]));
    body.close();
    settle(&h, cx);
    assert_eq!(asked(&server, ORIGIN), 1);

    // The models of a scene as well.
    use rweb::data::PageData;
    use rweb::scene::{Camera3d, Model3d, Scene3dDesc};
    let origin = "http://scene.test";
    let scene = Scene3dDesc::new(Camera3d::perspective(45.0));
    let scene = scene.model(Model3d::new("parcel", "/parcel.glb"));
    let page = scripted::data_page("/", &PageData::Scene(Box::new(scene)));
    server.answer_url(&format!("{origin}/"), scripted::Answer::frames(&page));
    let (model, body) = scripted::Answer::fed();
    server.answer_url(&format!("{origin}/parcel.glb"), model);
    server.answer_url(&format!("{origin}{PATH}"), icon(RED));
    h.update(cx, |w, cx| w.open_address(origin, "/", cx));
    h.ready(cx).await;
    settle(&h, cx);
    let last = |server: &scripted::Server| server.requests.borrow().last().unwrap().url.clone();
    assert_eq!(last(&server), format!("{origin}/parcel.glb"));
    body.close();
    settle(&h, cx);
    assert_eq!(last(&server), format!("{origin}{PATH}"));
}

#[gpui_kit::test]
async fn a_site_whose_answer_is_no_icon_has_none_until_the_user_has_its_page_loaded_again(
    cx: &mut TestAppContext,
) {
    let elsewhere = format!("http://elsewhere.test{PATH}");
    let mut last = 1u32;
    let mut any = || {
        last = last.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        last.to_le_bytes()[3]
    };
    let noise: Vec<u8> = (0..256 * 256 * 4).map(|_| any()).collect();
    let noise = rweb_3d::glb::png(256, 256, &noise);
    assert!(noise.len() > rweb_browser::site_icon::MAX_BYTES);
    let html = b"<!doctype html><title>Not found</title>";
    let cases = [
        (scripted::Answer::full(404, "text/html", html), "404"),
        (
            scripted::Answer::full(200, "text/html", html),
            "it is not an ICO, PNG or JPEG image",
        ),
        // The fetcher follows one to the origin itself, and hands over what leads elsewhere.
        (
            scripted::Answer::full(302, "text/plain", b"").header("location", &elsewhere),
            "302",
        ),
        // An icon, of too many bytes.
        (
            scripted::Answer::full(200, "image/png", &noise),
            "is larger than",
        ),
    ];
    for (answer, why) in cases {
        let server = scripted::Server::default();
        let h = open_with_icons(cx, &server);
        let tab = active(&h, cx);
        server.answer(PATH, answer);
        for (visit, title) in ["A", "B", "A"].into_iter().enumerate() {
            let path = format!("/{title}");
            server.answer(&path, scripted::Answer::frames(&doc_bytes(&path, title)));
            // Back at the first one, at the end.
            match visit {
                2 => h.update(cx, |w, cx| w.back(cx)),
                _ => go(&h, cx, &path),
            }
            h.ready(cx).await;
            settle(&h, cx);
            assert_eq!(in_pill(&h, cx, tab), None);
            assert_eq!(asked_any(&server), 1, "once, for however many pages");
        }
        let said = stats(&h, cx);
        let line = said
            .lines()
            .find(|l| l.starts_with("icon /favicon.ico: not shown: "));
        assert!(line.is_some_and(|l| l.contains(why)), "{said}");
        let asked_elsewhere = |r: &rweb_runtime::transport::Request| !r.url.starts_with(ORIGIN);
        assert!(!server.requests.borrow().iter().any(asked_elsewhere));

        // Loaded again by the user: it has one now.
        server.answer(PATH, icon(RED));
        server.answer("/A", scripted::Answer::frames(&doc_bytes("/A", "A")));
        h.press(cx, "secondary-r", 1);
        h.ready(cx).await;
        settle(&h, cx);
        assert_eq!(asked(&server, ORIGIN), 2);
        assert!(in_pill(&h, cx, tab).is_some());
        assert!(!stats(&h, cx).contains("icon /favicon.ico"));
        // And with one, it is not asked again.
        server.answer("/A", scripted::Answer::frames(&doc_bytes("/A", "A")));
        h.press(cx, "secondary-r", 1);
        h.ready(cx).await;
        settle(&h, cx);
        assert_eq!(asked_any(&server), 2);
    }
}

/// It is loaded for the first time, and not again: the site is known to have none.
#[gpui_kit::test]
async fn a_tab_that_is_had_again_asks_for_no_icon_that_is_not_there(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open_with_icons(cx, &server);
    server.answer(PATH, scripted::Answer::full(404, "text/html", b"none"));
    let has_page = || server.answer("/A", scripted::Answer::frames(&doc_bytes("/A", "A")));
    has_page();
    go(&h, cx, "/A");
    h.ready(cx).await;
    settle(&h, cx);
    assert_eq!(asked(&server, ORIGIN), 1);
    let tab = active(&h, cx);
    stage(&h, cx, StageMove::Close(tab));
    has_page();
    h.press(cx, "secondary-shift-t", 1);
    h.ready(cx).await;
    settle(&h, cx);
    let back = active(&h, cx);
    assert!(back != tab && title(&h, cx, back) == "A");
    assert_eq!(asked(&server, ORIGIN), 1);
    has_page();
    h.press(cx, "secondary-r", 1);
    h.ready(cx).await;
    settle(&h, cx);
    assert_eq!(asked(&server, ORIGIN), 2, "they have it loaded again");
}

#[gpui_kit::test]
async fn a_tab_that_moves_to_another_site_never_has_the_icon_of_the_last_one(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let h = open_with_icons(cx, &server);
    let tab = active(&h, cx);
    let (one, other) = ("http://one.test", "http://other.test");
    server.answer_url(&format!("{one}{PATH}"), icon(RED));
    go_to(&h, cx, &server, one, "One");
    h.ready(cx).await;
    settle(&h, cx);
    let first = picture(&h, cx, tab).expect("its icon");
    assert!(in_pill(&h, cx, tab).is_some());

    // On its way the tab has the name of the other site already, and no icon beside it.
    let (page, body) = scripted::Answer::fed();
    server.answer_url(&format!("{other}/"), page);
    let (answer, bytes) = scripted::Answer::fed();
    server.answer_url(&format!("{other}{PATH}"), answer);
    h.update(cx, |w, cx| w.open_address(other, "/", cx));
    settle(&h, cx);
    assert!(title(&h, cx, tab).contains("other.test"));
    assert_eq!(in_pill(&h, cx, tab), None);
    body.push(&doc_bytes("/", "Other"));
    body.close();
    h.ready(cx).await;
    settle(&h, cx);
    assert_eq!(title(&h, cx, tab), "Other");
    assert_eq!(in_pill(&h, cx, tab), None);
    bytes.push(&png(WHITE));
    bytes.close();
    settle(&h, cx);
    assert!(in_pill(&h, cx, tab).is_some());
    assert!(!Arc::ptr_eq(&picture(&h, cx, tab).unwrap(), &first));

    // Back at the first one its icon is there, and was asked for once.
    go_to(&h, cx, &server, one, "One");
    h.ready(cx).await;
    settle(&h, cx);
    assert!(Arc::ptr_eq(&picture(&h, cx, tab).unwrap(), &first));
    assert_eq!((asked(&server, one), asked(&server, other)), (1, 1));
}

#[gpui_kit::test]
async fn a_request_for_an_icon_ends_with_the_last_tab_that_shows_its_site(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open_with_icons(cx, &server);
    let (one, other) = ("http://one.test", "http://other.test");
    let (answer, bytes) = scripted::Answer::fed();
    server.answer_url(&format!("{one}{PATH}"), answer);
    server.answer_url(&format!("{other}{PATH}"), icon(WHITE));
    go_to(&h, cx, &server, one, "One");
    h.ready(cx).await;
    stage(&h, cx, StageMove::Open { beside: None });
    go_to(&h, cx, &server, one, "One again");
    h.ready(cx).await;
    // It drips, and is waited for while a tab is at its site.
    bytes.push(&png(RED)[..20]);
    settle(&h, cx);
    h.press(cx, "secondary-w", 1);
    settle(&h, cx);
    assert!(bytes.wanted());
    // The other tab goes elsewhere: the site hears no more of this window.
    go_to(&h, cx, &server, other, "Other");
    settle(&h, cx);
    assert!(!bytes.wanted());
    assert_eq!((asked(&server, one), asked(&server, other)), (1, 1));

    // Back at it, it is asked again, and heard as soon as it answers.
    server.answer_url(&format!("{one}{PATH}"), icon(RED));
    go_to(&h, cx, &server, one, "One");
    h.ready(cx).await;
    settle(&h, cx);
    assert_eq!((asked(&server, one), asked(&server, other)), (2, 1));
    let tab = active(&h, cx);
    assert!(in_pill(&h, cx, tab).is_some());
}

#[gpui_kit::test]
async fn a_site_that_only_sends_the_user_on_is_not_asked_for_an_icon(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open_with_icons(cx, &server);
    let (one, other) = ("http://localhost:4001", "http://localhost:4002");
    let on = scripted::Answer::full(302, "text/plain", b"");
    let on = on.header("location", &format!("{other}/"));
    server.answer_url(&format!("{one}/"), on);
    let page = scripted::Answer::frames(&doc_bytes("/", "Other"));
    server.answer_url(&format!("{other}/"), page);
    server.answer_url(&format!("{other}{PATH}"), icon(RED));
    h.update(cx, |w, cx| w.open_address(one, "/", cx));
    let mut frames_between = 0;
    while cx.executor().tick() {
        h.frame(cx, |_, _| ());
        h.update(cx, |w, _| {
            let tab = w.active();
            let shown = tab.runtime_tab().map(|tab| tab.context().origin.clone());
            let ready = matches!(tab.load_state(), LoadState::Ready { .. });
            // The page is here already, and the entry of the history is still the one that led to it. The place
            // in the pill is that of the page.
            let entry = tab.address().map(|address| &*address.origin);
            if ready && shown.as_deref() != entry {
                assert_eq!((entry, site_of(tab)), (Some(one), Some(other)));
                assert!(!has_come(tab));
                frames_between += 1;
            }
        });
    }
    assert!(frames_between > 0);
    h.update(cx, |w, _| assert!(has_come(w.active())));
    settle(&h, cx);
    assert_eq!((asked(&server, one), asked(&server, other)), (0, 1));
}

#[gpui_kit::test]
async fn the_texture_of_an_icon_that_had_to_go_is_given_back(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open_with_icons(cx, &server);
    let tab = active(&h, cx);
    let holds = |cx: &mut TestAppContext, icon: &Arc<RenderImage>| {
        h.frame(cx, |w, _| w.has_image_atlas_entry(icon))
    };
    let mut pictures = Vec::new();
    for n in 0..=MAX_SITES {
        let origin = format!("http://{n}.test");
        server.answer_url(&format!("{origin}{PATH}"), icon(RED));
        go_to(&h, cx, &server, &origin, "A site");
        h.ready(cx).await;
        settle(&h, cx);
        pictures.push(picture(&h, cx, tab).expect("its icon"));
        assert!(holds(cx, &pictures[n]));
        assert_eq!(holds(cx, &pictures[0]), n < MAX_SITES, "{n}");
    }
    assert!(pictures[1..].iter().all(|icon| holds(cx, icon)));
}

/// The plate under the icon in the pill of `tab`, if it lies on one.
fn plate(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Option<gpui_kit::Background> {
    let at = in_pill(h, cx, tab).expect("an icon");
    h.frame(cx, |w, _| {
        let at = at.scale(w.scale_factor());
        let quads = w.painted_quads().into_iter();
        let mut filled = quads.filter(|q| q.bounds == at && !q.background.is_transparent());
        let plate = filled.next()?;
        // Its corners are round.
        assert!(plate.corner_radii.top_left > px(0.).scale(1.));
        Some(plate.background)
    })
}

#[gpui_kit::test]
async fn an_icon_that_could_not_be_told_from_its_pill_lies_on_a_plate(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open_with_icons(cx, &server);
    let mut tabs = Vec::new();
    for (name, colour) in [("black", BLACK), ("white", WHITE), ("red", RED)] {
        if !tabs.is_empty() {
            stage(&h, cx, StageMove::Open { beside: None });
        }
        let origin = format!("http://{name}.test");
        server.answer_url(&format!("{origin}{PATH}"), icon(colour));
        go_to(&h, cx, &server, &origin, name);
        h.ready(cx).await;
        settle(&h, cx);
        tabs.push(active(&h, cx));
    }
    let (dark, light) = (0x101013, 0xffffff);
    for (look, own, other) in [(Look::Dark, dark, light), (Look::Light, light, dark)] {
        h.update(cx, |w, cx| w.set_look(look, cx));
        // In the bar a pill has the colour of the chrome, and on screen that of the other look. The
        // plate is what the ground is not.
        for (on_screen, ground, plate_colour) in [(true, other, own), (false, own, other)] {
            for (tab, icon) in tabs.iter().zip([dark, light, 0xdc281e]) {
                let mv = match on_screen {
                    true => StageMove::Focus(*tab),
                    false => StageMove::DockToBar(*tab),
                };
                stage(&h, cx, mv);
                // What stands for the site is fainter in the bar, as the title is.
                let strong = if on_screen { 1. } else { 0.75 };
                let expected = (icon == ground).then(|| {
                    gpui_kit::Hsla::from(rgb(plate_colour))
                        .opacity(strong)
                        .into()
                });
                let case = format!("{icon:x} on {ground:x}, {look:?}");
                assert_eq!(plate(&h, cx, *tab), expected, "{case}");
                // With one or without, it takes the same room, and the plate shows around it.
                let room = in_pill(&h, cx, *tab).unwrap();
                assert_eq!(room.size, size(px(16.), px(16.)));
                let picture = h.frame(cx, |w, _| {
                    let pill = w.within(("pill", *tab));
                    pill.find("pill-icon-picture").bounds()
                });
                let side = if expected.is_some() { 14. } else { 16. };
                assert_eq!(picture.size, size(px(side), px(side)), "{case}");
                assert_eq!(picture.center(), room.center());
            }
        }
        for tab in &tabs {
            let back = StageMove::PullToStage {
                tab: *tab,
                drop: None,
                ratio: None,
            };
            stage(&h, cx, back);
        }
    }
}

#[gpui_kit::test]
async fn on_the_grey_pill_of_a_square_beside_a_coloured_icon_needs_no_plate(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let h = open_with_icons(cx, &server);
    go_to(&h, cx, &server, "http://first.test", "First");
    h.ready(cx).await;
    let tab = active(&h, cx);
    stage(&h, cx, StageMove::Open { beside: None });
    let active_one = active(&h, cx);
    // The pill is a mix of the ground of the active one and of the bar's: a grey as bright as many
    // colours are.
    let cases = [(Look::Dark, 0x101013, 0xa1), (Look::Light, 0xffffff, 0x66)];
    for (n, (look, bar, grey)) in cases.into_iter().enumerate() {
        h.update(cx, |w, cx| w.set_look(look, cx));
        let icons = [
            ([grey, grey, grey, 255], true),
            (BLACK, false),
            (WHITE, false),
            // As bright as one of the two grounds each.
            (RED, false),
            ([247, 130, 30, 255], false),
            ([42, 160, 94, 255], false),
            ([36, 124, 240, 255], false),
        ];
        for (i, (colour, on_plate)) in icons.into_iter().enumerate() {
            let origin = format!("http://{n}-{i}.test");
            server.answer_url(&format!("{origin}{PATH}"), icon(colour));
            stage(&h, cx, StageMove::Focus(tab));
            go_to(&h, cx, &server, &origin, "A site");
            h.ready(cx).await;
            stage(&h, cx, StageMove::Focus(active_one));
            settle(&h, cx);
            let expected = on_plate.then(|| gpui_kit::Background::from(rgb(bar)));
            assert_eq!(plate(&h, cx, tab), expected, "{colour:?}, {look:?}");
        }
    }
}

#[gpui_kit::test]
async fn the_icon_of_an_html_page_s_site_is_asked_for_without_cookies(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let factory = ScriptedFactory::new();
    let maker = factory.clone();
    let h = open_made(
        cx,
        Rc::new(server.clone()),
        RuntimeLimits::DEFAULT,
        |rt| rt,
        move |w, embedder| {
            let mode = WebFallbackMode::UnrestrictedPublic;
            let profile = WebProfile::new::<&str>(mode, [], CookieJar::default()).unwrap();
            w.with_web(WebSurfaces::new(Rc::new(profile), embedder).with_backend(maker))
                .with_site_icons()
        },
    );
    let origin = "http://localhost:4000";
    let page = scripted::Answer::full(200, "text/html", b"<p>a page</p>");
    server.answer_url(&format!("{origin}/"), page);
    server.answer_url(&format!("{origin}{PATH}"), icon(RED));
    h.update(cx, |w, cx| w.submit("localhost:4000/", cx));
    h.until(cx, "the web view", |w, _| {
        matches!(w.active().slot(), Slot::Web(_))
    })
    .await;
    settle(&h, cx);
    assert_eq!(asked_any(&server), 0, "its web view loads it still");
    factory.last().unwrap().run_pending();
    settle(&h, cx);
    assert_eq!(asked(&server, origin), 1);
    let tab = active(&h, cx);
    assert!(in_pill(&h, cx, tab).is_some());
    // Its web view has its cookies, and the runtime's are no concern of the site's.
    assert_eq!(credentials(&server, origin), Credentials::Omit);

    // Nor of one that only the web view was at.
    let elsewhere = "http://localhost:5000";
    server.answer_url(&format!("{elsewhere}{PATH}"), icon(WHITE));
    factory
        .last()
        .unwrap()
        .follow(&format!("{elsewhere}/sign-in"));
    settle(&h, cx);
    factory.last().unwrap().run_pending();
    settle(&h, cx);
    assert_eq!(asked(&server, elsewhere), 1);
    assert_eq!(credentials(&server, elsewhere), Credentials::Omit);
}

#[gpui_kit::test]
async fn no_sign_of_the_browser_s_stands_where_an_icon_does(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open_with_icons(cx, &server);
    server.answer(PATH, icon(WHITE));
    serve_cap(&server, "/p", "/clipboard", Capability::ClipboardRead);
    go(&h, cx, "/p");
    h.ready(cx).await;
    settle(&h, cx);
    let tab = active(&h, cx);
    stage(&h, cx, StageMove::ToggleLock(tab));
    stage(&h, cx, StageMove::Open { beside: None });
    stage(&h, cx, StageMove::DockToBar(tab));
    settle(&h, cx);
    h.frame(cx, |w, _| {
        let on_it = w.within(("pill", tab));
        let at = |id: &'static str| on_it.find(id).bounds();
        let close = on_it.find(("pill-close", tab)).bounds();
        assert!(at("pill-icon").right() <= at("pill-title").left());
        for sign in ["pill-lock", "pill-dot"] {
            assert!(at("pill-title").right() <= at(sign).left(), "{sign}");
            assert!(at(sign).right() <= close.left(), "{sign}");
        }
    });
}

#[gpui_kit::test]
async fn a_prompt_has_no_icon_of_the_site_that_asks(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    server.answer(PATH, icon(RED));
    serve_cap(&server, "/p", "/clipboard", Capability::ClipboardRead);
    let h = open_with_icons(cx, &server);
    go(&h, cx, "/p");
    h.ready(cx).await;
    settle(&h, cx);
    let tab = active(&h, cx);
    assert!(in_pill(&h, cx, tab).is_some());
    h.frame(cx, |w, _| {
        assert!(w.try_find("prompt").is_some());
        let icons = w.find_all("pill-icon");
        assert_eq!(icons.len(), 1);
        assert!(icons[0].path().contains(&("pill", tab).into()));
    });
}
