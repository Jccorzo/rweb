//! The links of a document with the keyboard: Tab goes through them and on, to the browser's own
//! buttons and into the next square, and Enter follows the one with the ring.

use gpui_kit::Focusable as _;
use gpui_kit::test::TestEventExt as _;

use super::*;

/// An article of the scripted server, called as its path: a line with a link to each of `links`, the
/// same in all of them, then lines without one, some with `order` in them.
fn article(path: &str, links: &[&str]) -> Vec<u8> {
    use rweb::data::PageData;
    use rweb::doc::{DocBlock, Document, InlineSpan};
    let mut line = vec![InlineSpan::text("See ")];
    for link in links {
        line.push(InlineSpan::link(*link, format!("the page {link}")));
        line.push(InlineSpan::text(", "));
    }
    let doc = Document::new().title(path).block(DocBlock::paragraph(line));
    let lines = (0..80).map(|n| match n % 10 {
        2 => DocBlock::text(format!("Order {n} of {path}")),
        _ => DocBlock::text(format!("Row {n} of {path}")),
    });
    scripted::data_page(path, &PageData::Document(doc.blocks(lines)))
}

/// Serves an [`article`] at each of `paths`, all with the same links.
fn serve_articles(server: &scripted::Server, paths: &[&str], links: &[&str]) {
    for path in paths {
        server.answer(path, scripted::Answer::frames(&article(path, links)));
    }
}

/// Where the link leads that has the ring in the document of `tab`: one has it while the document has
/// the focus, and the ring is drawn.
fn ringed(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Option<String> {
    drawn(h, cx);
    let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
    h.frame(cx, |w, cx| {
        let view = view.read(cx);
        let link = view.keyboard_link_target().map(str::to_owned);
        let link = link.filter(|_| view.focus_handle(cx).is_focused(w));
        let square = w.within(("square", tab)).find("page").bounds();
        let ring = gpui_kit::Hsla::from(gpui_kit::rgba(view.flow().theme().colors.link_ring.0));
        let quads = w.painted_quads();
        let scale = w.scale_factor();
        let in_it = |q: &gpui_kit::Quad| square.scale(scale).contains(&q.bounds.center());
        let drawn = quads.iter().filter(|q| q.background == ring.into());
        assert_eq!(
            drawn.filter(|q| in_it(q)).count(),
            usize::from(link.is_some())
        );
        link
    })
}

/// Presses `key` until the link to `link` in the document of `tab` has the ring: how often that took.
fn press_to(h: &Harness, cx: &mut TestAppContext, key: &str, tab: TabKey, link: &str) -> usize {
    for presses in 1..60 {
        h.press(cx, key, 1);
        if ringed(h, cx, tab).as_deref() == Some(link) {
            return presses;
        }
    }
    panic!("{key} never came to {link}");
}

/// Presses the mouse on a line of the document of `tab` that has no link.
fn press_in(h: &Harness, cx: &mut TestAppContext, tab: TabKey) {
    let at = in_square(h, cx, tab, |s, _| s.find("page").bounds().center());
    press_at(h, cx, at);
}

/// The document `tab` shows.
fn title(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Option<String> {
    h.update(cx, |w, cx| {
        w.document_of(tab)?.read(cx).document().title.clone()
    })
}

#[gpui_kit::test]
async fn tab_goes_through_the_links_of_an_article_and_round_by_the_browser_s_buttons(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    serve_articles(&server, &["/one"], &["/a", "/b", "/c"]);
    go(&h, cx, "/one");
    h.ready(cx).await;
    let tab = active(&h, cx);
    assert_eq!(ringed(&h, cx, tab), None);
    for link in ["/a", "/b", "/c"] {
        h.press(cx, "tab", 1);
        assert_eq!(ringed(&h, cx, tab).as_deref(), Some(link));
    }
    // On to the browser's own, and round.
    h.press(cx, "tab", 1);
    assert_eq!(ringed(&h, cx, tab), None);
    let view = h.update(cx, |w, _| w.document_view().cloned()).unwrap();
    let in_article = h.frame(cx, |w, cx| view.read(cx).focus_handle(cx).is_focused(w));
    assert!(!in_article);
    let round = press_to(&h, cx, "tab", tab, "/a");
    assert!(round > 2, "{round}: there are buttons in between");
    // And the same way back.
    h.press(cx, "shift-tab", 1);
    assert_eq!(ringed(&h, cx, tab), None);
    assert_eq!(press_to(&h, cx, "shift-tab", tab, "/c"), round);
    h.press(cx, "shift-tab", 1);
    assert_eq!(ringed(&h, cx, tab).as_deref(), Some("/b"));
}

#[gpui_kit::test]
async fn enter_opens_the_link_with_the_ring_in_the_same_tab(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    serve_articles(&server, &["/one", "/two"], &["/one", "/two"]);
    go(&h, cx, "/one");
    h.ready(cx).await;
    let tab = active(&h, cx);
    h.press(cx, "tab", 2);
    assert_eq!(ringed(&h, cx, tab).as_deref(), Some("/two"));
    h.press(cx, "enter", 1);
    h.until(cx, "the other article", |w, cx| {
        let shown = w.document_of(tab).unwrap().read(cx).document();
        shown.title.as_deref() == Some("/two")
    })
    .await;
    assert_eq!(
        (active(&h, cx), h.update(cx, |w, _| w.tabs().len())),
        (tab, 1)
    );
    // Its first line is that of the page before, and it begins at its beginning.
    assert_eq!(ringed(&h, cx, tab), None);
    h.press(cx, "tab", 1);
    assert_eq!(ringed(&h, cx, tab).as_deref(), Some("/one"));
    h.press(cx, "alt-left", 1);
    h.ready(cx).await;
    assert_eq!(title(&h, cx, tab).as_deref(), Some("/one"));
}

#[gpui_kit::test]
async fn enter_held_down_at_a_link_opens_it_once(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    serve_articles(&server, &["/one"], &["/slow"]);
    // A page that takes its time, so that the link stays where it is.
    let (answer, _pipe) = scripted::Answer::fed();
    server.answer("/slow", answer);
    go(&h, cx, "/one");
    h.ready(cx).await;
    let tab = active(&h, cx);
    h.press(cx, "tab", 1);
    assert_eq!(ringed(&h, cx, tab).as_deref(), Some("/slow"));
    for is_held in [false, true, true, true] {
        h.frame(cx, |w, cx| w.key_down("enter", is_held, cx));
        cx.run_until_parked();
    }
    assert_eq!(server.requests_to("/slow"), 1);
    // Another press asks once more.
    h.frame(cx, |w, cx| w.key_up("enter", cx));
    h.press(cx, "enter", 1);
    cx.run_until_parked();
    assert_eq!(server.requests_to("/slow"), 2);
}

#[gpui_kit::test]
async fn tab_goes_on_from_what_was_found_and_not_from_a_link_far_away(cx: &mut TestAppContext) {
    use rweb::data::PageData;
    use rweb::doc::{DocBlock, Document, InlineSpan};
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let line = |n: usize| match n {
        0 | 1 | 61 => DocBlock::paragraph([InlineSpan::link(format!("/{n}"), format!("Link {n}"))]),
        60 => DocBlock::text("What is searched for"),
        _ => DocBlock::text(format!("Line {n}")),
    };
    let doc = Document::new().title("Long").blocks((0..120).map(line));
    let page = scripted::data_page("/long", &PageData::Document(doc));
    server.answer("/long", scripted::Answer::frames(&page));
    go(&h, cx, "/long");
    h.ready(cx).await;
    let tab = active(&h, cx);
    let place = |cx: &mut TestAppContext| {
        h.update(cx, |w, cx| {
            w.document_of(tab).unwrap().read(cx).flow().scroll_offset()
        })
    };
    // Through the buttons of the row into the document, or back to it when the row closes. The first link
    // of all is there still, but the reader is not.
    for closes in [false, true] {
        h.press(cx, "tab", 1);
        assert_eq!(ringed(&h, cx, tab).as_deref(), Some("/0"));
        h.press(cx, "secondary-f", 1);
        h.types(cx, "searched");
        assert_eq!(h.found(cx), (1, Some(0)));
        let found = place(cx);
        if closes {
            h.press(cx, "escape", 1);
            assert_eq!(ringed(&h, cx, tab), None);
        }
        press_to(&h, cx, "tab", tab, "/61");
        assert_eq!(place(cx), found);
        press_in(&h, cx, tab);
        h.press(cx, "home", 1);
    }
}

#[gpui_kit::test]
async fn enter_in_a_document_is_for_the_ring_and_then_for_the_matches(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    serve_articles(&server, &["/one", "/two"], &["/two"]);
    go(&h, cx, "/one");
    h.ready(cx).await;
    let tab = active(&h, cx);
    h.press(cx, "secondary-f", 1);
    h.types(cx, "order");
    assert_eq!(h.found(cx), (8, Some(0)));
    // The focus goes from the field to the document.
    press_in(&h, cx, tab);
    h.press(cx, "enter", 1);
    assert_eq!(
        (h.found(cx), title(&h, cx, tab).as_deref()),
        ((8, Some(1)), Some("/one"))
    );
    h.press(cx, "home", 1);
    h.press(cx, "tab", 1);
    assert_eq!(ringed(&h, cx, tab).as_deref(), Some("/two"));
    h.press(cx, "enter", 1);
    h.until(cx, "the other article", |w, cx| {
        let shown = w.document_of(tab).unwrap().read(cx).document();
        shown.title.as_deref() == Some("/two")
    })
    .await;
    assert_eq!(h.found(cx).0, 8, "what was searched for is found here too");
}

#[gpui_kit::test]
async fn tab_goes_from_the_last_link_of_a_square_into_the_next(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    serve_articles(&server, &["/one", "/two"], &["/a", "/b"]);
    go(&h, cx, "/one");
    h.ready(cx).await;
    let one = active(&h, cx);
    let two = beside(&h, cx, "/two").await;
    stage(&h, cx, StageMove::Focus(one));
    let at = |h: &Harness, cx: &mut TestAppContext| {
        (active(h, cx), [one, two].map(|tab| ringed(h, cx, tab)))
    };
    let link = |link: &str| Some(link.to_owned());
    h.press(cx, "tab", 1);
    assert_eq!(at(&h, cx), (one, [link("/a"), None]));
    h.press(cx, "tab", 1);
    assert_eq!(at(&h, cx), (one, [link("/b"), None]));
    h.press(cx, "tab", 1);
    assert_eq!(at(&h, cx), (two, [None, link("/a")]));
    // And back, to the last one there.
    h.press(cx, "shift-tab", 1);
    assert_eq!(at(&h, cx), (one, [link("/b"), None]));
}
