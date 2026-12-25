//! Find in a page where several are on the screen: what it marks goes with its bar, and what another
//! square does leaves it alone.

use super::*;

/// A document of the scripted server, open in a square, whose text says `word` `times` times.
fn words(path: &str, word: &str, times: usize) -> Vec<u8> {
    use rweb::data::PageData;
    use rweb::doc::{DocBlock, Document, InlineSpan};
    let doc = (0..times).fold(Document::new().title(path), |doc, n| {
        let to_b = InlineSpan::link("/b", "on");
        let text = InlineSpan::text(format!("{word} {n}, and "));
        doc.block(DocBlock::paragraph([text, to_b]))
    });
    scripted::data_page(path, &PageData::Document(doc))
}

/// A window with a document in each of two squares, the first with `order` three times and the second
/// with it five times, the first active; and their tabs.
async fn articles(cx: &mut TestAppContext, server: &scripted::Server) -> (Harness, [TabKey; 2]) {
    let h = open(cx, Rc::new(server.clone()));
    for (path, times) in [("/three", 3), ("/five", 5)] {
        server.answer(path, scripted::Answer::frames(&words(path, "order", times)));
    }
    go(&h, cx, "/three");
    h.ready(cx).await;
    drawn(&h, cx);
    let one = active(&h, cx);
    let two = beside(&h, cx, "/five").await;
    stage(&h, cx, StageMove::Focus(one));
    (h, [one, two])
}

/// How many matches the document of `tab` has marked.
fn marks(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> usize {
    drawn(h, cx);
    h.update(cx, |w, cx| {
        let document = w.document_of(tab).unwrap().read(cx);
        document.flow().finder().matches().len()
    })
}

/// How many the bar says there are, if it is open.
fn bar(h: &Harness, cx: &mut TestAppContext) -> Option<usize> {
    h.update(cx, |w, _| match w.find_bar() {
        FindBar::Open { summary, .. } => Some(summary.matches),
        FindBar::Closed => None,
    })
}

#[gpui_kit::test]
async fn what_find_marked_goes_with_its_bar(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = articles(cx, &server).await;
    let find = |h: &Harness, cx: &mut TestAppContext| {
        h.press(cx, "secondary-f", 1);
        h.update(cx, |w, cx| w.find_text("order", cx));
        assert_eq!((bar(h, cx), marks(h, cx, one)), (Some(3), 3));
    };
    // The user presses the other square, or goes there with a key.
    find(&h, cx);
    let words = in_square(&h, cx, two, |s, _| s.find("page").bounds()).center();
    press_at(&h, cx, words);
    assert_eq!((active(&h, cx), bar(&h, cx)), (two, None));
    assert_eq!((marks(&h, cx, one), marks(&h, cx, two)), (0, 0));
    stage(&h, cx, StageMove::Focus(one));
    // Another tab, and back.
    find(&h, cx);
    h.press(cx, "secondary-t", 1);
    assert_eq!((bar(&h, cx), marks(&h, cx, one)), (None, 0));
    h.press(cx, "secondary-w", 1);
    stage(&h, cx, StageMove::Solo(one));
    assert_eq!((bar(&h, cx), marks(&h, cx, one)), (None, 0));
    // Its own square to the bar and back, and one closed beside it.
    find(&h, cx);
    stage(&h, cx, StageMove::DockToBar(one));
    stage(&h, cx, StageMove::Solo(one));
    assert_eq!((bar(&h, cx), marks(&h, cx, one)), (None, 0));
    find(&h, cx);
    let index = h.update(cx, |w, _| w.tabs().ids().position(|t| t == two));
    let close = |w: &mut gpui_kit::Window, cx: &mut App| {
        h.view
            .clone()
            .update(cx, |b, cx| b.close_tab(index.unwrap(), w, cx))
    };
    h.frame(cx, close);
    assert_eq!((bar(&h, cx), marks(&h, cx, one)), (None, 0));
}

#[gpui_kit::test]
async fn the_next_page_of_a_tab_is_not_searched(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, _]) = articles(cx, &server).await;
    h.update(cx, |w, cx| w.find_text("order", cx));
    assert_eq!(bar(&h, cx), Some(3));
    server.answer("/b", scripted::Answer::frames(&words("/b", "order", 7)));
    h.update(cx, |w, cx| w.click_link("/b", cx));
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "/b");
    assert_eq!((bar(&h, cx), marks(&h, cx, one)), (None, 0));
}

#[gpui_kit::test]
async fn what_another_square_does_leaves_the_bar_alone(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = articles(cx, &server).await;
    h.update(cx, |w, cx| w.find_text("order", cx));
    // Its document is searched, by whom ever, and its page is left.
    let other = h.update(cx, |w, _| w.document_of(two).cloned()).unwrap();
    let found = other.update(cx, |d, cx| d.find("order", Default::default(), cx));
    assert_eq!(found.matches, 5);
    cx.run_until_parked();
    assert_eq!(bar(&h, cx), Some(3));
    server.answer("/b", scripted::Answer::frames(&words("/b", "order", 7)));
    h.update(cx, |w, cx| {
        w.document_of(two).cloned().unwrap().update(cx, |_, cx| {
            cx.emit(DocumentFlowEvent::LinkClicked {
                href: "/b".into(),
                split: false,
            })
        })
    });
    h.until(cx, "the other's next page", |w, _| {
        let tab = w.tabs().tab(two).unwrap();
        tab.address().is_some_and(|a| a.path == "/b")
            && matches!(tab.load_state(), LoadState::Ready { .. })
    })
    .await;
    assert_eq!((active(&h, cx), bar(&h, cx)), (one, Some(3)));
    assert_eq!(marks(&h, cx, one), 3);
}
