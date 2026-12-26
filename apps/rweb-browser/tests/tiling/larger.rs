//! What the window draws of a page whose text is larger or smaller than usual: documents and answers, and
//! where their readers are then.

use rweb_browser::text_size::TextSize;
use rweb_flow::fenwick::ScrollAnchor;
use rweb_flow::gpui::DocumentFlow;
use rweb_flow::units::Lu;

use crate::service::{NoKeys, Service, chat};

use super::asking::{answered, ask, shows, window_with};
use super::*;

pub(super) fn step(percent: u16) -> TextSize {
    TextSize::of_percent(percent).expect("a step")
}

/// Has the texts of `tab` be `percent` large, and draws them.
pub(super) fn set(h: &Harness, cx: &mut TestAppContext, tab: TabKey, percent: u16) {
    h.update(cx, |w, cx| w.set_text_size(tab, step(percent), cx));
    drawn(h, cx);
}

/// All the steps, up to the last, down to the first and back to the usual size.
pub(super) fn there_and_back() -> impl Iterator<Item = u16> {
    let all = || TextSize::all().map(TextSize::percent);
    let up = all().skip_while(|p| *p <= 100);
    let down = all().rev().skip(1);
    up.chain(down)
        .chain(all().skip(1).take_while(|p| *p <= 100))
}

pub(super) fn view_of(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Entity<DocumentFlow> {
    let view = h.update(cx, |w, _| w.document_of(tab).cloned());
    view.expect("it was drawn")
}

/// How large the text of the document in `tab` is, and how wide its column at most.
pub(super) fn measures(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> [Lu; 2] {
    view_of(h, cx, tab).read_with(cx, |d, _| {
        let theme = d.flow().theme();
        let column = theme.max_content_width.expect("a widest");
        [theme.body_size, column]
    })
}

/// What [`measures`] says where the text is `percent` large.
pub(super) fn large(percent: u16) -> [Lu; 2] {
    [16, 820].map(|px| Lu::whole_px(px).scale(percent.into(), 100))
}

fn anchor(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> ScrollAnchor {
    view_of(h, cx, tab).read_with(cx, |d, _| d.flow().anchor())
}

/// The first block of the document in `tab` that begins in view, but for a part of a pixel, and how far below
/// the top of it.
pub(super) fn first_block(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> (usize, Lu) {
    view_of(h, cx, tab).read_with(cx, |d, _| {
        let flow = d.flow();
        let mut blocks = flow.visible_blocks();
        let first = blocks.find(|b| below(d, *b) >= -Lu::whole_px(1));
        let first = first.expect("one begins in view");
        (first, below(d, first))
    })
}

/// How far block `block` begins below the top of the view.
pub(super) fn below(d: &DocumentFlow, block: usize) -> Lu {
    d.flow().virtualizer().block_top(block) - d.flow().scroll_offset()
}

fn scroll_by(h: &Harness, cx: &mut TestAppContext, tab: TabKey, by: i64) {
    let view = view_of(h, cx, tab);
    view.update(cx, |d, cx| d.scroll_by(Lu::whole_px(by), cx));
    drawn(h, cx);
}

/// A window with a long document in two squares.
async fn two_long(cx: &mut TestAppContext, server: &scripted::Server) -> (Harness, [TabKey; 2]) {
    let h = open(cx, Rc::new(server.clone()));
    let long = || scripted::Answer::frames(&long_document("/long"));
    server.answer("/long", long());
    go(&h, cx, "/long");
    h.ready(cx).await;
    drawn(&h, cx);
    let one = active(&h, cx);
    server.answer("/long", long());
    let two = beside(&h, cx, "/long").await;
    (h, [one, two])
}

#[gpui_kit::test]
async fn a_document_is_as_large_as_its_own_tab_says_and_its_reader_stays(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = two_long(cx, &server).await;
    for (tab, by) in [(one, 1234), (two, 2345)] {
        scroll_by(&h, cx, tab, by);
    }
    let was = [one, two].map(|tab| anchor(&h, cx, tab));
    let (reads, y) = first_block(&h, cx, two);
    let holds = |h: &Harness, cx: &mut TestAppContext, what: &str| {
        let now = view_of(h, cx, two).read_with(cx, |d, _| below(d, reads));
        assert_eq!(now, y, "{what}");
    };
    for percent in there_and_back() {
        set(&h, cx, two, percent);
        assert_eq!(measures(&h, cx, two), large(percent));
        holds(&h, cx, &format!("{percent}"));
        // The other square is as it was.
        assert_eq!(measures(&h, cx, one), large(100));
        assert_eq!(anchor(&h, cx, one), was[0]);
    }
    assert_eq!(anchor(&h, cx, two), was[1]);
    // Several steps before a frame, and the usual size at once.
    h.update(cx, |w, cx| {
        for percent in [50, 200, 150] {
            w.set_text_size(two, step(percent), cx);
        }
    });
    drawn(&h, cx);
    holds(&h, cx, "several");
    set(&h, cx, two, 100);
    assert_eq!(anchor(&h, cx, two), was[1]);
    // In the bar it takes another size too, and shows it when it is back.
    stage(&h, cx, StageMove::DockToBar(two));
    set(&h, cx, two, 150);
    stage(&h, cx, StageMove::Solo(two));
    assert_eq!(measures(&h, cx, two), large(150));
}

#[gpui_kit::test]
async fn a_document_left_at_another_size_is_gone_back_to_at_the_line_it_was_left_at(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    server.answer("/long", scripted::Answer::frames(&long_document("/long")));
    go(&h, cx, "/long");
    h.ready(cx).await;
    drawn(&h, cx);
    let tab = active(&h, cx);
    for (from, to) in [(100, 175), (175, 67), (67, 67), (67, 100)] {
        set(&h, cx, tab, from);
        scroll_by(&h, cx, tab, 1234);
        let was = first_block(&h, cx, tab);
        server.answer("/b", scripted::Answer::frames(&doc_bytes("/b", "B")));
        go(&h, cx, "/b");
        h.ready(cx).await;
        // While another page shows.
        set(&h, cx, tab, to);
        h.press(cx, "secondary-[", 1);
        h.ready(cx).await;
        drawn(&h, cx);
        assert_eq!(h.document_title(cx), "Long");
        assert_eq!(measures(&h, cx, tab), large(to));
        let now = view_of(&h, cx, tab).read_with(cx, |d, _| below(d, was.0));
        assert_eq!(now, was.1, "{from} to {to}");
    }
    // One that is closed and had again is as large as it was, and where it was.
    set(&h, cx, tab, 150);
    let was = anchor(&h, cx, tab);
    stage(&h, cx, StageMove::Close(tab));
    server.answer("/long", scripted::Answer::frames(&long_document("/long")));
    h.press(cx, "secondary-shift-t", 1);
    h.ready(cx).await;
    drawn(&h, cx);
    let back = active(&h, cx);
    assert_eq!(measures(&h, cx, back), large(150));
    assert_eq!(anchor(&h, cx, back), was);
}

/// The mark that says that an answer goes on is of its text.
#[gpui_kit::test]
async fn the_mark_behind_an_answer_that_comes_goes_with_the_size(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let (tab, _part) = answered(&h, cx, &service, "When?", "At noon").await;
    let mark = |h: &Harness, cx: &mut TestAppContext| {
        in_square(h, cx, tab, |s, _| s.find("answer-goes-on").bounds().size)
    };
    let was = mark(&h, cx);
    for percent in [50, 200, 100] {
        set(&h, cx, tab, percent);
        let factor = f32::from(percent) / 100.;
        assert_eq!(mark(&h, cx), was.map(|side| side * factor), "{percent}");
    }
}

/// A question on its way to the top of the view gets there, though the text gets another size on the way.
#[gpui_kit::test]
async fn an_answer_is_followed_on_at_another_size(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let paragraphs = |range: Range<usize>| -> String {
        let line = |n| format!("This is number {n} of them, and says no more than that.\n\n");
        range.map(line).collect()
    };
    let (tab, part) = answered(&h, cx, &service, "How many?", &paragraphs(0..60)).await;
    part.send(&format!("{}{}", chat("Done."), crate::service::CHAT_END));
    h.until(cx, "its end", |w, _| !w.active().answering()).await;
    set(&h, cx, tab, 80);
    let part = service.answers(200);
    let asked = view_of(&h, cx, tab).read_with(cx, |d, _| d.flow().block_count());
    ask(&h, cx, "And then?");
    part.send(&chat(&paragraphs(200..202)));
    shows(&h, cx, tab, "number 201 ").await;
    drawn(&h, cx);
    assert!(
        anchor(&h, cx, tab).block < asked,
        "there is too little below it"
    );
    set(&h, cx, tab, 150);
    part.send(&chat(&paragraphs(202..240)));
    shows(&h, cx, tab, "number 239 ").await;
    drawn(&h, cx);
    let top = ScrollAnchor {
        block: asked,
        offset: Lu::ZERO,
    };
    assert_eq!(anchor(&h, cx, tab), top);
    assert_eq!(measures(&h, cx, tab), large(150));
    part.send(crate::service::CHAT_END);
    h.until(cx, "its end", |w, _| !w.active().answering()).await;
    // Who scrolls while the next one is on its way stays where they read.
    let part = service.answers(200);
    ask(&h, cx, "Is that all?");
    scroll_by(&h, cx, tab, -300);
    let was = first_block(&h, cx, tab);
    set(&h, cx, tab, 110);
    part.send(&chat(&paragraphs(240..300)));
    shows(&h, cx, tab, "number 299 ").await;
    drawn(&h, cx);
    let now = view_of(&h, cx, tab).read_with(cx, |d, _| below(d, was.0));
    assert_eq!(now, was.1);
}
