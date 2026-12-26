//! Find through the squares on the stage: it marks each of them and goes from one to the next, goes on
//! through whatever comes on the stage, and all it marked goes when the user closes it. In a document
//! and in an interactive page alike.

use gpui_kit::{Focusable as _, ScrollDelta, point};
use rweb_browser::ahead::MayGo;
use rweb_browser::find::{StageFind, TYPING_RESTS};
use rweb_flow::find::MAX_MATCHES;
use rweb_flow::units::Lu;

use super::bar::{asked_in_a_corner, in_sight};
use super::*;

/// What a page is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Document,
    Interactive,
}

use Kind::{Document, Interactive};

/// The paragraphs of a page much longer than a square, with `order` in those `at` and in no other.
fn paragraphs(path: &str, at: &[usize]) -> impl Iterator<Item = String> {
    (0..200).map(move |n| {
        let what = if at.contains(&n) { "Order" } else { "Row" };
        format!("{what} {n} of {path}")
    })
}

/// A document of the scripted server with these [`paragraphs`].
fn orders(path: &str, at: &[usize]) -> Vec<u8> {
    use rweb::data::PageData;
    use rweb::doc::{DocBlock, InlineSpan};
    let doc = rweb::doc::Document::new().title(path);
    let doc = paragraphs(path, at).fold(doc, |doc, text| {
        doc.block(DocBlock::paragraph([InlineSpan::text(text)]))
    });
    scripted::data_page(path, &PageData::Document(doc))
}

/// A page of `kind` of the scripted server with these [`paragraphs`].
fn orders_in(kind: Kind, path: &str, at: &[usize]) -> Vec<u8> {
    if kind == Document {
        return orders(path, at);
    }
    interactive_page(path, &orders_ops(path, at))
}

/// The operations of an interactive page with these [`paragraphs`]: number `n` has the id `p{n}`, and is
/// node `2 * n + 2`, and its text the node after it.
fn orders_ops(path: &str, at: &[usize]) -> String {
    let mut ops = String::from("create 1 box\nroot 1");
    for (n, text) in paragraphs(path, at).enumerate() {
        let (p, t) = (2 * n + 2, 2 * n + 3);
        ops += &format!(
            "\ncreate {p} paragraph\nset {p} key=\"p{n}\"\ninsert 1 {n} {p}\n\
             create {t} text\ntext {t} \"{text}\"\ninsert {p} 0 {t}"
        );
    }
    ops
}

const ONE: [usize; 3] = [2, 90, 150];
const TWO: [usize; 5] = [5, 60, 100, 140, 180];

/// [`pages`], both documents.
async fn articles(cx: &mut TestAppContext, server: &scripted::Server) -> (Harness, [TabKey; 2]) {
    pages(cx, server, [Document; 2]).await
}

/// A window with a page of each of the two `kinds` in a square of its own, with `order` in the
/// paragraphs `ONE` of the first and `TWO` of the second, the first active; and their tabs.
async fn pages(
    cx: &mut TestAppContext,
    server: &scripted::Server,
    kinds: [Kind; 2],
) -> (Harness, [TabKey; 2]) {
    let h = open(cx, Rc::new(server.clone()));
    for (kind, path, at) in [(kinds[0], "/one", &ONE[..]), (kinds[1], "/two", &TWO)] {
        let page = orders_in(kind, path, at);
        server.answer(path, scripted::Answer::frames(&page));
    }
    go(&h, cx, "/one");
    h.ready(cx).await;
    drawn(&h, cx);
    let one = active(&h, cx);
    let two = beside(&h, cx, "/two").await;
    stage(&h, cx, StageMove::Focus(one));
    (h, [one, two])
}

/// What the document of `tab` has marked, on whatever desk: how many matches, and the current one.
pub(super) fn marks(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> (usize, Option<usize>) {
    drawn(h, cx);
    h.update(cx, |w, cx| {
        let found = w.document_of(tab).unwrap().read(cx).flow().find_summary();
        (found.matches, found.current)
    })
}

/// What find knows of square `tab`, if it was searched and can be.
fn known(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Option<(usize, Option<usize>)> {
    let found = h.update(cx, |w, _| w.tabs().found_in(tab))?;
    Some((found.matches, found.current))
}

/// What is searched for, while find is open.
pub(super) fn query(h: &Harness, cx: &mut TestAppContext) -> Option<String> {
    h.update(cx, |w, _| w.tabs().stage_find().query().map(str::to_owned))
}

/// What the find row says was found, if there is a row: what is read out once the user has stopped typing.
fn row(h: &Harness, cx: &mut TestAppContext) -> Option<String> {
    cx.executor().advance_clock(TYPING_RESTS);
    drawn(h, cx);
    let says = told(h, cx)?;
    let label = h.update(cx, |w, _| w.tabs().find_label());
    assert_eq!(says, label);
    Some(says)
}

/// What assistive technology is told of what was found, if there is a row.
fn told(h: &Harness, cx: &mut TestAppContext) -> Option<String> {
    h.frame(cx, |w, _| {
        w.try_find("find-bar")?;
        let count = w.find("find-count");
        assert_eq!(count.label(), count.value());
        Some(count.label().unwrap_or_default().to_owned())
    })
}

/// What the row of square `tab` says was found in it. For who cannot see it that is a label, which has
/// its value for a name.
pub(super) fn said(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Option<String> {
    in_square(h, cx, tab, |s, _| {
        let hits = s.try_find("hits")?;
        assert_eq!(hits.role(), Some(gpui_kit::accesskit::Role::Label));
        hits.value().map(str::to_owned)
    })
}

/// Whether square `tab` shows an interactive page.
fn is_interactive(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> bool {
    h.update(cx, |w, _| w.tabs().tab(tab).unwrap().guest_page().is_some())
}

/// The paragraphs of the page of `tab` that are in view.
fn in_view(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Vec<usize> {
    if is_interactive(h, cx, tab) {
        return in_square(h, cx, tab, |s, _| {
            let view = s.find("page").bounds();
            let place = |n: usize| s.find(format!("p{n}")).bounds();
            let seen = (0..200).filter(|n| !place(*n).intersect(&view).is_empty());
            seen.collect()
        });
    }
    drawn(h, cx);
    h.update(cx, |w, cx| {
        let flow = w.document_of(tab).unwrap().read(cx).flow();
        flow.visible_text().iter().map(|(n, _)| *n).collect()
    })
}

/// Scrolls the page of `tab` to paragraph `n`.
fn read_at(h: &Harness, cx: &mut TestAppContext, tab: TabKey, n: usize) {
    use rweb_flow::fenwick::ScrollAlign;
    if is_interactive(h, cx, tab) {
        let by = in_square(h, cx, tab, |s, _| {
            s.find("page").bounds().top() - s.find(format!("p{n}")).bounds().top()
        });
        return wheel(h, cx, tab, by);
    }
    h.update(cx, |w, cx| {
        w.document_of(tab).cloned().unwrap().update(cx, |d, cx| {
            let top = ScrollAlign::Top;
            d.flow_mut().reveal(n, Lu::ZERO, Lu::ZERO, top);
            cx.notify();
        })
    });
}

/// Turns the wheel over the page of square `tab`: down for less than nothing.
fn wheel(h: &Harness, cx: &mut TestAppContext, tab: TabKey, y: Pixels) {
    let by = ScrollDelta::Pixels(point(px(0.), y));
    in_square(h, cx, tab, |s, cx| s.scroll("page", by, cx));
    drawn(h, cx);
}

/// Where square `tab` shows a mark: the current match, and the others; no more of each than is seen.
fn marks_seen(
    h: &Harness,
    cx: &mut TestAppContext,
    tab: TabKey,
) -> (Vec<Bounds<Pixels>>, Vec<Bounds<Pixels>>) {
    drawn(h, cx);
    h.frame(cx, |w, _| marks_drawn(w, tab))
}

/// [`marks_seen`], in the frame that `w` drew last.
fn marks_drawn(
    w: &mut gpui_kit::Window,
    tab: TabKey,
) -> (Vec<Bounds<Pixels>>, Vec<Bounds<Pixels>>) {
    let view = w.within(("square", tab)).find("page").bounds();
    let colors = rweb_flow::Theme::default().colors;
    let scale = w.scale_factor();
    let quads = w.painted_quads();
    [colors.find_current, colors.find_match]
        .map(|color| {
            let color = gpui_kit::Hsla::from(gpui_kit::rgba(color.0));
            let of_color = quads.iter().filter(|q| q.background == color.into());
            let seen = of_color.map(|q| q.bounds.intersect(&q.content_mask.bounds));
            seen.map(|b| b.map(|p| px(p.0 / scale)))
                .filter(|b| !b.is_empty() && view.contains(&b.center()))
                .collect()
        })
        .into()
}

fn pull(h: &Harness, cx: &mut TestAppContext, tab: TabKey) {
    let mv = StageMove::PullToStage {
        tab,
        drop: None,
        ratio: None,
    };
    stage(h, cx, mv);
}

#[gpui_kit::test]
async fn what_find_marked_goes_with_its_bar(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = articles(cx, &server).await;
    server.answer(
        "/docked",
        scripted::Answer::frames(&orders("/docked", &[7])),
    );
    let docked = beside(&h, cx, "/docked").await;
    let all = |h: &Harness, cx: &mut TestAppContext| [one, two, docked].map(|t| marks(h, cx, t).0);
    for close in ["escape", "find-close"] {
        h.press(cx, "secondary-f", 1);
        h.types(cx, "order");
        assert_eq!(all(&h, cx), [3, 5, 1]);
        // It stays while a square goes to the bar, and while another desk is in front.
        stage(&h, cx, StageMove::DockToBar(docked));
        stage(&h, cx, StageMove::AddDesk);
        assert_eq!(all(&h, cx), [3, 5, 1]);
        assert_eq!(query(&h, cx).as_deref(), Some("order"));
        if close == "escape" {
            h.press(cx, close, 1);
        } else {
            h.frame(cx, |w, cx| w.click(close, cx));
        }
        assert_eq!((query(&h, cx), row(&h, cx)), (None, None), "{close}");
        assert_eq!(all(&h, cx), [0, 0, 0], "{close}");
        // Nor is there anything when they are back.
        stage(&h, cx, StageMove::SwitchDesk(0));
        pull(&h, cx, docked);
        assert_eq!(all(&h, cx), [0, 0, 0]);
        assert_eq!(said(&h, cx, docked), None);
    }
    // Nothing is marked for an empty query either, and find stays open.
    h.update(cx, |w, cx| w.find_text("order", cx));
    stage(&h, cx, StageMove::DockToBar(docked));
    assert_eq!(all(&h, cx), [3, 5, 1]);
    h.update(cx, |w, cx| w.find_text("", cx));
    assert_eq!(all(&h, cx), [0, 0, 0]);
    assert_eq!(row(&h, cx).as_deref(), Some(""));
    assert_eq!(said(&h, cx, one), None);
}

#[gpui_kit::test]
async fn find_marks_every_square_and_steps_through_them(cx: &mut TestAppContext) {
    find_steps_through(cx, [Document, Interactive]).await;
}

#[gpui_kit::test]
async fn find_begins_in_an_interactive_page_as_in_a_document(cx: &mut TestAppContext) {
    find_steps_through(cx, [Interactive, Document]).await;
}

#[gpui_kit::test]
async fn find_steps_through_documents(cx: &mut TestAppContext) {
    find_steps_through(cx, [Document, Document]).await;
}

/// Types a query with a page of each of `kinds` on the stage, and goes through all that is found.
async fn find_steps_through(cx: &mut TestAppContext, kinds: [Kind; 2]) {
    let server = scripted::Server::default();
    let (h, [one, two]) = pages(cx, &server, kinds).await;
    // The reader is somewhere in each.
    read_at(&h, cx, one, 70);
    read_at(&h, cx, two, 20);
    h.press(cx, "secondary-f", 1);
    let there = in_view(&h, cx, two);
    assert_eq!(there[0], 20);
    for letter in ["o", "r", "d", "e", "r"] {
        h.types(cx, letter);
        assert_eq!(in_view(&h, cx, two), there, "only the active one scrolls");
    }
    // The active one is at its first match from there, whatever the case, and the other is marked.
    let mut current = (one, 1);
    let check = |h: &Harness, cx: &mut TestAppContext, (tab, n): (TabKey, usize)| {
        for (id, at) in [(one, &ONE[..]), (two, &TWO)] {
            let expected = (at.len(), (id == tab).then_some(n));
            let case = format!("{id} at {tab} {n}, {kinds:?}");
            if !is_interactive(h, cx, id) {
                assert_eq!(marks(h, cx, id), expected, "{case}");
            }
            assert_eq!(known(h, cx, id), Some(expected), "{case}");
            // Each match in view is marked, and the current one is.
            let seen = in_view(h, cx, id);
            let (current, others) = marks_seen(h, cx, id);
            let matches = at.iter().filter(|m| seen.contains(m)).count();
            assert_eq!(current.len(), usize::from(id == tab), "{case}");
            assert_eq!(current.len() + others.len(), matches, "{case}");
            if id == tab {
                assert!(seen.contains(&at[n]), "{case}");
            }
        }
        // The row counts the place through both squares, and each header its own.
        let place = n + 1 + if tab == one { 0 } else { 3 };
        let says = format!("{place} of 8 hits · 2 squares");
        assert_eq!(row(h, cx).as_deref(), Some(&*says));
        for (id, all) in [(one, 3), (two, 5)] {
            let says = match id == tab {
                true => format!("{} of {all}", n + 1),
                false => format!("{all} hits"),
            };
            assert_eq!(said(h, cx, id).as_deref(), Some(&*says));
        }
        assert_eq!(active(h, cx), one, "the user types there");
    };
    check(&h, cx, current);
    // Enter goes on from the field, which keeps the focus: through the first, the second and round.
    let mut order: Vec<_> = (0..3).map(|n| (one, n)).collect();
    order.extend((0..5).map(|n| (two, n)));
    for _ in 0..8 {
        let next = order.iter().position(|m| *m == current).unwrap() + 1;
        let (from, was) = (current.0, in_view(&h, cx, current.0));
        current = order[next % 8];
        h.press(cx, "enter", 1);
        check(&h, cx, current);
        if current.0 != from {
            assert_eq!(in_view(&h, cx, from), was, "that one stays");
        }
    }
    h.press(cx, "shift-enter", 2);
    check(&h, cx, (two, 4));
    h.frame(cx, |w, cx| w.click("find-next", cx));
    check(&h, cx, (one, 0));
    h.frame(cx, |w, cx| w.click("find-previous", cx));
    check(&h, cx, (two, 4));
}

/// What square `tab` shows at its top: how far its page is scrolled.
fn scrolled(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Lu {
    drawn(h, cx);
    let interactive = is_interactive(h, cx, tab);
    h.update(cx, |w, cx| match interactive {
        true => w.page_scroll_of(tab).unwrap().offset,
        false => w.document_of(tab).unwrap().read(cx).flow().scroll_offset(),
    })
}

/// Who types a word stays where its first letters were found, with every letter more or less, and when
/// find is opened again.
#[gpui_kit::test]
async fn typing_a_word_goes_on_from_where_its_first_letters_are(cx: &mut TestAppContext) {
    for kind in [Document, Interactive] {
        let server = scripted::Server::default();
        let (h, [one, _]) = pages(cx, &server, [kind, Document]).await;
        read_at(&h, cx, one, 100);
        let here = scrolled(&h, cx, one);
        h.press(cx, "secondary-f", 1);
        let at = |h: &Harness, cx: &mut TestAppContext, case: &str| {
            let (current, _) = marks_seen(h, cx, one);
            assert_eq!(current.len(), 1, "{case}, {kind:?}");
            // Each paragraph is a line of its own.
            let mark = current[0].center();
            let line = in_square(h, cx, one, |s, _| mark.y - s.find("page").bounds().top());
            (line, scrolled(h, cx, one))
        };
        h.types(cx, "r");
        let first = at(&h, cx, "r");
        assert_eq!(first.1, here, "{kind:?}: it is in view");
        for letter in ["o", "w", " "] {
            h.types(cx, letter);
            assert_eq!(at(&h, cx, letter), first, "{kind:?}");
        }
        for _ in 0..3 {
            h.press(cx, "backspace", 1);
            assert_eq!(at(&h, cx, "backspace"), first, "{kind:?}");
        }
        h.press(cx, "escape", 1);
        h.press(cx, "secondary-f", 1);
        assert_eq!(at(&h, cx, "again"), first, "{kind:?}");
        // One that was stepped to is where typing goes on from as well.
        for _ in 0..3 {
            h.update(cx, |w, cx| w.find_step(true, cx));
        }
        let there = at(&h, cx, "step");
        assert_ne!(there.0, first.0);
        h.types(cx, "ro");
        assert_eq!(at(&h, cx, "ro"), there, "{kind:?}");
        h.press(cx, "escape", 1);
        h.press(cx, "secondary-f", 1);
        assert_eq!(at(&h, cx, "again"), there, "{kind:?}");
        // The reader has gone on since.
        read_at(&h, cx, one, 50);
        let here = scrolled(&h, cx, one);
        h.types(cx, "ro");
        assert_eq!(at(&h, cx, "on").1, here, "{kind:?}");
    }
}

/// Who types where as many hits as are kept are all before them stays where they read: there may be others.
/// The next is the first of those that are kept, and the one before is the last.
#[gpui_kit::test]
async fn typing_after_all_hits_that_are_kept_goes_nowhere(cx: &mut TestAppContext) {
    use rweb::data::PageData;
    use rweb::doc::DocBlock;
    let many = "s ".repeat(MAX_MATCHES);
    for kind in [Document, Interactive] {
        let page = match kind {
            Document => {
                let doc = rweb::doc::Document::new().title("/page");
                let doc = doc.block(DocBlock::text(many.clone()));
                let rows = paragraphs("/page", &[150]).map(DocBlock::text);
                let doc = doc.blocks(rows).block(DocBlock::text("seven swans"));
                scripted::data_page("/page", &PageData::Document(doc))
            }
            Interactive => {
                let ops = orders_ops("/page", &[150]);
                let ops = ops.replacen("Row 0 of", &format!("{many} of"), 1);
                interactive_page(
                    "/page",
                    &(ops + "\ncreate 900 text\ntext 900 \"seven swans\"\ninsert 1 200 900"),
                )
            }
        };
        let server = scripted::Server::default();
        server.answer("/page", scripted::Answer::frames(&page));
        let h = open(cx, Rc::new(server));
        go(&h, cx, "/page");
        h.ready(cx).await;
        let tab = active(&h, cx);
        // Almost at the end, past them all.
        wheel(&h, cx, tab, px(-10_000_000.));
        wheel(&h, cx, tab, px(500.));
        let here = scrolled(&h, cx, tab);
        h.press(cx, "secondary-f", 1);
        h.types(cx, "s");
        assert_eq!(known(&h, cx, tab), Some((MAX_MATCHES, None)), "{kind:?}");
        assert_eq!(scrolled(&h, cx, tab), here, "{kind:?}");
        assert_eq!(row(&h, cx), Some(format!("{MAX_MATCHES}+ hits")));
        // The next letter finds it further down.
        h.types(cx, "e");
        assert_eq!(known(&h, cx, tab), Some((1, Some(0))), "{kind:?}");
        assert!(scrolled(&h, cx, tab) >= here, "{kind:?}");
        h.press(cx, "backspace", 1);
        assert_eq!(known(&h, cx, tab), Some((MAX_MATCHES, None)), "{kind:?}");
        assert!(scrolled(&h, cx, tab) >= here, "{kind:?}");
        h.update(cx, |w, cx| w.find_step(true, cx));
        assert_eq!(known(&h, cx, tab).unwrap().1, Some(0), "{kind:?}");
        h.update(cx, |w, cx| w.find_step(false, cx));
        assert_eq!(
            known(&h, cx, tab).unwrap().1,
            Some(MAX_MATCHES - 1),
            "{kind:?}"
        );
    }
}

/// Where typing would go on from in a page is nothing any more once the user went to a match in another.
#[gpui_kit::test]
async fn typing_goes_on_in_a_page_only_from_the_last_match_there_was(cx: &mut TestAppContext) {
    for kind in [Document, Interactive] {
        let server = scripted::Server::default();
        let (h, [one, two]) = pages(cx, &server, [Document, kind]).await;
        read_at(&h, cx, one, 160);
        h.update(cx, |w, cx| w.find_text("order 1", cx));
        // From the last in the first page into the second one.
        h.update(cx, |w, cx| w.find_step(true, cx));
        h.update(cx, |w, cx| w.find_step(true, cx));
        assert!(known(&h, cx, two).unwrap().1.is_some(), "{kind:?}");
        assert!(scrolled(&h, cx, two) > Lu::ZERO);
        h.update(cx, |w, cx| w.find_text("row", cx));
        assert!(known(&h, cx, one).unwrap().1.is_some());
        stage(&h, cx, StageMove::Focus(two));
        h.update(cx, |w, cx| w.find_text("ro", cx));
        let (current, others) = marks_seen(&h, cx, two);
        assert_eq!(current.len(), 1, "{kind:?}");
        let above = others.iter().filter(|m| m.top() < current[0].top());
        // But for one on a line that is cut at the top.
        assert!(above.count() <= 1, "{kind:?}");
    }
}

/// The operations of an interactive page with one text of a `kind`: a paragraph or a box around it, or
/// code.
fn one_text(kind: &str, text: &str) -> String {
    let text = text.replace('\n', "\\n");
    let words = match kind {
        "code_block" => format!("text 2 \"{text}\""),
        _ => format!("create 3 text\ntext 3 \"{text}\"\ninsert 2 0 3"),
    };
    format!("create 1 box\nroot 1\ncreate 2 {kind}\nset 2 key=\"t\"\ninsert 1 0 2\n{words}")
}

/// Who reads the middle of a long text goes to a match there, not back to where the text begins.
#[gpui_kit::test]
async fn the_first_match_in_a_long_text_is_from_the_line_the_reader_is_at(cx: &mut TestAppContext) {
    use rweb::data::PageData;
    use rweb::doc::{CodeBlock, DocBlock};
    let lines: String = (0..1000)
        .map(|n| format!("line {n} of a long text\n"))
        .collect();
    let code = DocBlock::Code(CodeBlock::new(lines.clone()));
    let doc = rweb::doc::Document::new().title("/page").block(code);
    let mut all = vec![scripted::data_page("/page", &PageData::Document(doc))];
    for kind in ["code_block", "paragraph", "box"] {
        all.push(interactive_page("/page", &one_text(kind, &lines)));
    }
    for (n, page) in all.iter().enumerate() {
        let server = scripted::Server::default();
        server.answer("/page", scripted::Answer::frames(page));
        let h = open(cx, Rc::new(server));
        go(&h, cx, "/page");
        h.ready(cx).await;
        let tab = active(&h, cx);
        wheel(&h, cx, tab, px(-3_000.));
        let before = scrolled(&h, cx, tab);
        assert_eq!(before, Lu::whole_px(3_000), "{n}");
        // It is on every line, so also on those in view.
        h.update(cx, |w, cx| w.find_text("line", cx));
        let first = known(&h, cx, tab).unwrap().1.unwrap();
        assert!(first > 100, "{n}: {first}");
        assert_eq!(scrolled(&h, cx, tab), before, "{n}");
        let (current, _) = marks_seen(&h, cx, tab);
        assert_eq!(current.len(), 1, "{n}");
        // The one before it is on the line above, which is not in view.
        h.update(cx, |w, cx| w.find_step(false, cx));
        assert_eq!(known(&h, cx, tab).unwrap().1, Some(first - 1), "{n}");
        assert!(scrolled(&h, cx, tab) < before, "{n}");
    }
}

/// While no match is the current one, as in a page gone back to, the next one and the one before are so
/// from where the reader is.
#[gpui_kit::test]
async fn a_step_without_a_current_match_is_from_where_the_reader_is(cx: &mut TestAppContext) {
    for (kind, forward) in [
        (Document, true),
        (Document, false),
        (Interactive, true),
        (Interactive, false),
    ] {
        let server = scripted::Server::default();
        let (h, [one, _]) = pages(cx, &server, [kind, Document]).await;
        h.press(cx, "secondary-f", 1);
        h.types(cx, "order");
        read_at(&h, cx, one, 120);
        let next = scripted::Answer::frames(&orders("/next", &[3]));
        server.answer("/next", next);
        let again = scripted::Answer::frames(&orders_in(kind, "/one", &ONE));
        server.answer("/one", again);
        h.update(cx, |w, cx| w.click_link("/next", cx));
        h.ready(cx).await;
        h.update(cx, |w, cx| w.back(cx));
        h.ready(cx).await;
        assert_eq!(in_view(&h, cx, one)[0], 120, "where it was left");
        assert_eq!(known(&h, cx, one), Some((3, None)));
        h.update(cx, |w, cx| w.find_step(forward, cx));
        // Paragraph 150, or 90.
        let expected = if forward { 2 } else { 1 };
        assert_eq!(known(&h, cx, one), Some((3, Some(expected))), "{kind:?}");
        assert_eq!(marks_seen(&h, cx, one).0.len(), 1, "{kind:?}");
    }
}

/// The row with the current match goes as the reader scrolls on in a long list. The next one is where
/// they are, not at the top of the page.
#[gpui_kit::test]
async fn the_next_match_in_a_long_list_is_where_the_reader_is(cx: &mut TestAppContext) {
    let (h, tabs, _server) = example_squares(cx, &["/archive"]).await;
    let tab = tabs[0];
    h.update(cx, |w, cx| w.find_text("order", cx));
    for _ in 0..5 {
        h.update(cx, |w, cx| w.find_step(true, cx));
    }
    assert_eq!(known(&h, cx, tab).unwrap().1, Some(5));
    wheel(&h, cx, tab, px(-100_000.));
    h.until(cx, "the rows there", |w, _| {
        let found = w.tabs().found_in(tab);
        found.is_some_and(|f| f.current.is_none() && f.matches > 10)
    })
    .await;
    drawn(&h, cx);
    let at = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        let at = h.update(cx, |w, _| w.page_scroll()).unwrap();
        (at.block, at.offset)
    };
    let was = at(&h, cx);
    h.update(cx, |w, cx| w.find_step(true, cx));
    assert!(at(&h, cx) >= was, "{:?}", row(&h, cx));
    assert_eq!(marks_seen(&h, cx, tab).0.len(), 1);
}

/// The button for the next match is let go of while a page changed and is not drawn yet, as with every
/// part of one that comes in parts: it goes to the match after the current one all the same.
#[gpui_kit::test]
async fn a_step_while_a_page_changed_goes_to_the_next_match(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tab) = page_of(cx, &server, TEXTS).await;
    resize(&h, cx, 1000., 1600.);
    server.answer("/two", scripted::Answer::frames(&orders("/two", &TWO)));
    for several in [false, true] {
        if several {
            beside(&h, cx, "/two").await;
            stage(&h, cx, StageMove::Focus(tab));
        }
        h.update(cx, |w, cx| w.find_text("nothing", cx));
        h.update(cx, |w, cx| w.find_text("order", cx));
        h.update(cx, |w, cx| w.find_step(true, cx));
        let current = known(&h, cx, tab).unwrap().1.unwrap();
        let opens = h.update(cx, |w, _| w.tabs().tab(tab).unwrap().page_node("opens"));
        let next = h.frame(cx, |w, _| w.find("find-next").bounds()).center();
        mouse(&h, cx, next, MouseButton::Left, true);
        let view = h.view.clone();
        let both = cx.update_window(h.window, |_, w, cx| {
            // A part of the page opens (or closes), after everything that is found before it.
            view.update(cx, |b, cx| b.click_page(tab, opens.unwrap(), cx));
            let released = MouseUpEvent {
                button: MouseButton::Left,
                position: next,
                click_count: 1,
                ..Default::default()
            };
            w.dispatch_event(released.to_platform_input(), cx);
        });
        both.expect("the window is open");
        let found = known(&h, cx, tab).unwrap();
        assert_eq!(found.1, Some(current + 1), "{several}: {:?}", row(&h, cx));
    }
}

/// What find waits for a frame with goes with its query, and with the square it is about.
#[gpui_kit::test]
async fn what_find_waits_for_goes_with_its_query(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = pages(cx, &server, [Interactive, Document]).await;
    let here = scrolled(&h, cx, one);
    // The query is cleared before that frame, or find is closed; with a step to go too, or not. The second
    // time find knows already where the texts are, and has gone there but for the scrolling.
    for (close, step) in [(false, false), (false, true), (true, false), (true, true)] {
        h.update(cx, |w, cx| {
            w.find_text("order 150", cx);
            if step {
                w.find_step(true, cx);
            }
            match close {
                true => w.close_find(cx),
                false => w.find_text("", cx),
            }
        });
        assert_eq!((said(&h, cx, one), known(&h, cx, one)), (None, None));
        assert_eq!(scrolled(&h, cx, one), here, "{close}, {step}");
    }
    // Nor does who types two queries at once go on from where the first was found, which nobody saw.
    h.update(cx, |w, cx| w.find_text("row", cx));
    assert_eq!(known(&h, cx, one), Some((197, Some(0))));
    h.update(cx, |w, cx| {
        w.find_text("order 150", cx);
        w.find_text("row", cx);
    });
    assert_eq!(known(&h, cx, one), Some((197, Some(0))));
    assert_eq!(scrolled(&h, cx, one), here);
    h.update(cx, |w, cx| w.close_find(cx));
    drawn(&h, cx);
    // A step that was for the query before is not made for the next one: no square scrolls for it.
    let beside = scrolled(&h, cx, two);
    h.update(cx, |w, cx| {
        w.find_text("row", cx);
        w.find_step(false, cx);
        w.find_step(false, cx);
        w.find_text("order", cx);
    });
    assert_eq!(known(&h, cx, one), Some((3, Some(0))));
    assert_eq!(scrolled(&h, cx, two), beside);
    h.update(cx, |w, cx| w.close_find(cx));
    drawn(&h, cx);
    // The square goes to the bar: when it is back nothing was gone to in it.
    let dock = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, cx| {
            w.find_text("order", cx);
            w.apply_stage(StageMove::DockToBar(one), cx).unwrap();
        });
        drawn(h, cx);
    };
    dock(&h, cx);
    pull(&h, cx, one);
    assert_eq!(known(&h, cx, one), Some((3, None)));
    let (current, others) = marks_seen(&h, cx, one);
    assert_eq!((current.len(), others.len()), (0, 1));
    // Nor does it take the current match from where the user went to one since.
    h.update(cx, |w, cx| w.close_find(cx));
    stage(&h, cx, StageMove::Focus(one));
    dock(&h, cx);
    h.update(cx, |w, cx| w.find_step(true, cx));
    assert_eq!(known(&h, cx, two), Some((5, Some(0))));
    pull(&h, cx, one);
    let current = [one, two].map(|tab| known(&h, cx, tab).unwrap().1);
    assert_eq!(current, [None, Some(0)]);
}

/// A step into a square whose page was not drawn since find opened brings the match there into view too.
/// What the user does before a frame comes goes to the match it would with a frame after each.
#[gpui_kit::test]
async fn a_step_goes_on_from_what_was_typed_before_it(cx: &mut TestAppContext) {
    for with_frames in [true, false] {
        let server = scripted::Server::default();
        let (h, [one, two]) = pages(cx, &server, [Interactive, Document]).await;
        // Of the first page nothing is known before a frame is drawn with find open.
        let types = |w: &mut BrowserWindow, cx: &mut Context<BrowserWindow>| {
            w.find_text("order", cx);
        };
        let steps = |w: &mut BrowserWindow, cx: &mut Context<BrowserWindow>| {
            w.apply_stage(StageMove::Focus(two), cx).unwrap();
            w.find_step(true, cx);
        };
        if with_frames {
            h.update(cx, types);
            drawn(&h, cx);
            h.update(cx, steps);
        } else {
            h.update(cx, |w, cx| {
                types(w, cx);
                steps(w, cx);
            });
        }
        drawn(&h, cx);
        let found = [one, two].map(|tab| known(&h, cx, tab));
        let expected = [Some((3, Some(1))), Some((5, None))];
        assert_eq!(found, expected, "with frames: {with_frames}");
    }
}

#[gpui_kit::test]
async fn a_step_goes_into_a_page_not_drawn_since_find_opened(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = pages(cx, &server, [Document, Interactive]).await;
    h.update(cx, |w, cx| {
        w.find_text("order", cx);
        w.find_step(false, cx);
    });
    let current = [one, two].map(|tab| known(&h, cx, tab).unwrap().1);
    assert_eq!(current, [None, Some(4)]);
    assert_eq!(marks_seen(&h, cx, two).0.len(), 1);
}

/// Of a match gone to that is not in the page any more once a frame is drawn nothing is brought into view:
/// not where it was before.
#[gpui_kit::test]
async fn a_match_that_went_before_its_frame_scrolls_nothing(cx: &mut TestAppContext) {
    let ops = "create 1 box\nroot 1\n\
         create 2 disclosure fallback=box\nset 2 key=\"opens\" checked=true toggles=\"more\"\ninsert 1 0 2\n\
         create 3 text\ntext 3 \"More\"\ninsert 2 0 3\n\
         create 4 image fallback=text\nset 4 src=\"/none.png\" image_width=60 image_height=3000\n\
         insert 1 1 4\n\
         create 5 box\nset 5 key=\"more\"\ninsert 1 2 5\n\
         create 6 text\ntext 6 \"An order\"\ninsert 5 0 6\n\
         create 7 image fallback=text\nset 7 src=\"/none.png\" image_width=60 image_height=3000\n\
         insert 1 3 7";
    let (h, tab) = page_of(cx, &scripted::Server::default(), ops).await;
    h.update(cx, |w, cx| w.find_text("order", cx));
    assert!(scrolled(&h, cx, tab) > Lu::whole_px(1_000));
    wheel(&h, cx, tab, px(10_000.));
    h.update(cx, |w, cx| {
        w.find_step(true, cx);
        let opens = w.active().page_node("opens").unwrap();
        w.click_page(tab, opens, cx);
    });
    assert_eq!(known(&h, cx, tab), Some((0, None)));
    assert_eq!(scrolled(&h, cx, tab), Lu::ZERO);
}

/// Where the same frame has a match that was gone to and something new with the focus, it is the match that
/// comes into view: that is what was asked for last.
#[gpui_kit::test]
async fn a_match_gone_to_comes_into_view_before_what_got_the_focus(cx: &mut TestAppContext) {
    let ops = "create 1 box\nroot 1\n\
         create 2 text\ntext 2 \"An order\"\ninsert 1 0 2\n\
         create 3 image fallback=text\nset 3 src=\"/none.png\" image_width=60 image_height=3000\n\
         insert 1 1 3\n\
         create 4 button fallback=box\nset 4 key=\"low\"\ninsert 1 2 4\n\
         create 5 text\ntext 5 \"Go\"\ninsert 4 0 5";
    let (h, tab) = page_of(cx, &scripted::Server::default(), ops).await;
    h.update(cx, |w, cx| w.find_text("order", cx));
    drawn(&h, cx);
    let there = place(&h, cx, tab, "low");
    assert!(there.top() > px(2_000.));
    let page = in_square(&h, cx, tab, |s, _| s.find("page").bounds());
    press_at(&h, cx, page.center());
    // The keyboard is what the user uses.
    h.press(cx, "x", 1);
    let view = h.view.clone();
    let both = cx.update_window(h.window, |_, w, cx| {
        w.focus_next(cx);
        view.update(cx, |b, cx| b.find_step(true, cx));
    });
    both.expect("the window is open");
    assert!(focused(&h, cx, tab, "low"));
    assert_eq!(scrolled(&h, cx, tab), Lu::ZERO);
    assert_eq!(marks_seen(&h, cx, tab).0.len(), 1);
}

/// A document's own key goes to a match while its square changed and is not drawn yet, or as it leaves the
/// stage: the current match of the page beside it is none any more, and is not one again.
#[gpui_kit::test]
async fn a_match_gone_to_in_a_page_that_changed_is_the_only_one(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    for leaves in [false, true] {
        let (h, [one, two]) = pages(cx, &server, [Interactive, Document]).await;
        h.update(cx, |w, cx| w.find_text("order", cx));
        assert_eq!(known(&h, cx, one), Some((3, Some(0))));
        let (answer, _body) = scripted::Answer::fed();
        server.answer("/next", answer);
        h.update(cx, |w, cx| {
            let document = w.document_of(two).cloned().unwrap();
            document.update(cx, |d, cx| d.find_next(cx));
            if leaves {
                w.apply_stage(StageMove::DockToBar(two), cx).unwrap();
            } else {
                w.apply_stage(StageMove::Focus(two), cx).unwrap();
                w.click_link("/next", cx);
            }
        });
        assert_eq!(marks(&h, cx, two), (5, Some(0)));
        assert_eq!(known(&h, cx, one), Some((3, None)), "{leaves}");
        assert_eq!(marks_seen(&h, cx, one).0, [], "{leaves}");
    }
}

/// A match of a page that is left is none of the next one, also where both end with the same words.
#[gpui_kit::test]
async fn a_page_gone_to_has_no_current_match(cx: &mut TestAppContext) {
    use rweb::data::PageData;
    use rweb::doc::{DocBlock, Document as Doc};
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let page = |path: &str| {
        let texts = (0..50).map(|n| DocBlock::text(format!("An order, number {n} of {path}")));
        let doc = Doc::new().title(path).blocks(texts);
        let doc = doc.block(DocBlock::text("Order at the foot of every page"));
        scripted::Answer::frames(&scripted::data_page(path, &PageData::Document(doc)))
    };
    for path in ["/one", "/next", "/beside"] {
        server.answer(path, page(path));
    }
    go(&h, cx, "/one");
    h.ready(cx).await;
    let one = active(&h, cx);
    let two = beside(&h, cx, "/beside").await;
    stage(&h, cx, StageMove::Focus(one));
    h.press(cx, "secondary-f", 1);
    h.types(cx, "order");
    // To the last match of the page, at its foot.
    h.press(cx, "enter", 50);
    assert_eq!(known(&h, cx, one), Some((51, Some(50))));
    h.update(cx, |w, cx| w.click_link("/next", cx));
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "/next");
    // It is read from its top, and its first match is the next.
    assert_eq!(in_view(&h, cx, one)[0], 0);
    assert_eq!(known(&h, cx, one), Some((51, None)));
    assert_eq!(row(&h, cx).as_deref(), Some("102 hits · 2 squares"));
    h.press(cx, "enter", 1);
    assert_eq!(known(&h, cx, one), Some((51, Some(0))));
    assert_eq!(known(&h, cx, two), Some((51, None)));
}

/// The document a match was gone to in is not the only one that can have the current match: there are its
/// keys, and squares that come and go.
#[gpui_kit::test]
async fn one_match_is_the_current_one_whoever_goes_to_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = articles(cx, &server).await;
    h.update(cx, |w, cx| w.find_text("order", cx));
    assert_eq!(marks(&h, cx, one), (3, Some(0)));
    // The next match with the document's own key, in the other square.
    let there = in_square(&h, cx, two, |s, _| s.find("page").bounds()).center();
    press_at(&h, cx, there);
    h.press(cx, "secondary-g", 2);
    assert_eq!(marks(&h, cx, two), (5, Some(1)));
    assert_eq!(marks(&h, cx, one), (3, None));
    assert_eq!(known(&h, cx, two), Some((5, Some(1))));
    assert_eq!(known(&h, cx, one), Some((3, None)));
    // Find goes on from there.
    let next = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, cx| w.find_step(true, cx));
        [marks(h, cx, one).1, marks(h, cx, two).1]
    };
    assert_eq!(next(&h, cx), [None, Some(2)]);
    // With a square alone the row says which it is.
    stage(&h, cx, StageMove::Solo(two));
    assert_eq!(row(&h, cx).as_deref(), Some("3 of 5"));
    // It is in the bar while the user goes to one elsewhere, and has none when it is back.
    stage(&h, cx, StageMove::Solo(one));
    assert_eq!(row(&h, cx).as_deref(), Some("3 hits"));
    assert_eq!(marks(&h, cx, two), (5, Some(2)));
    assert_eq!(next(&h, cx), [Some(0), None]);
    assert_eq!(row(&h, cx).as_deref(), Some("1 of 3"));
    stage(&h, cx, StageMove::Solo(two));
    assert_eq!(row(&h, cx).as_deref(), Some("5 hits"));
    // Nor one on another desk. The reader is there still where that one is.
    assert_eq!(next(&h, cx), [None, Some(2)]);
    stage(&h, cx, StageMove::AddDesk);
    server.answer("/three", scripted::Answer::frames(&orders("/three", &[9])));
    go(&h, cx, "/three");
    h.ready(cx).await;
    assert_eq!(row(&h, cx).as_deref(), Some("1 hit"));
    assert_eq!(next(&h, cx), [None, None]);
    assert_eq!(row(&h, cx).as_deref(), Some("1 of 1"));
    // A document that is searched for something else by itself is none of find's.
    stage(&h, cx, StageMove::SwitchDesk(0));
    let other = h.update(cx, |w, _| w.document_of(two).cloned()).unwrap();
    other.update(cx, |d, cx| d.find("Row", Default::default(), cx));
    cx.run_until_parked();
    assert_eq!(known(&h, cx, two), Some((5, None)));
}

#[gpui_kit::test]
async fn find_goes_on_when_a_page_is_left(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = articles(cx, &server).await;
    h.update(cx, |w, cx| w.find_text("order", cx));
    read_at(&h, cx, one, 100);
    // Another page of the tab: at its top, with what is there marked and none gone to.
    server.answer(
        "/next",
        scripted::Answer::frames(&orders("/next", &[50, 60])),
    );
    h.update(cx, |w, cx| w.click_link("/next", cx));
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "/next");
    assert_eq!(marks(&h, cx, one), (2, None));
    assert_eq!(in_view(&h, cx, one)[0], 0);
    assert_eq!(row(&h, cx).as_deref(), Some("7 hits · 2 squares"));
    // What is typed before the frame that shows the load is about the page still there.
    let (answer, body) = scripted::Answer::fed();
    server.answer("/one", answer);
    h.update(cx, |w, cx| {
        w.click_link("/one", cx);
        w.find_text("ORDER", cx)
    });
    assert_eq!(marks(&h, cx, one), (2, Some(0)));
    assert_eq!(known(&h, cx, one), Some((2, Some(0))));
    body.push(&orders("/one", &ONE));
    body.close();
    h.ready(cx).await;
    assert_eq!(marks(&h, cx, one), (3, None));
    // An interactive one, which says how much is in it.
    fixture::serve(&server, "/links", "/links", CapabilityMask::EMPTY);
    h.update(cx, |w, cx| w.find_text("next page", cx));
    assert_eq!(row(&h, cx).as_deref(), Some("No hits"));
    h.update(cx, |w, cx| w.click_link("/links", cx));
    h.ready(cx).await;
    assert_eq!(row(&h, cx).as_deref(), Some("1 hit · 1 square"));
    assert_eq!(said(&h, cx, one).as_deref(), Some("1 hit"));
    assert_eq!(said(&h, cx, two).as_deref(), Some("No hits"));
    // An empty tab, in which nothing can be searched, and the tab before again.
    h.update(cx, |w, cx| w.find_text("order", cx));
    stage(&h, cx, StageMove::Focus(two));
    h.new_tab(cx);
    let empty = active(&h, cx);
    assert_eq!(query(&h, cx).as_deref(), Some("order"));
    assert_eq!(row(&h, cx).as_deref(), Some("No page to search."));
    assert_eq!(said(&h, cx, empty), None);
    let index = h.update(cx, |w, _| w.tabs().index_of(two)).unwrap();
    h.update(cx, |w, cx| w.select_tab(index, cx));
    assert_eq!(row(&h, cx).as_deref(), Some("5 hits"));
    // Another desk.
    stage(&h, cx, StageMove::AddDesk);
    assert_eq!(row(&h, cx).as_deref(), Some("No page to search."));
    server.answer("/there", scripted::Answer::frames(&orders("/there", &[1])));
    go(&h, cx, "/there");
    h.ready(cx).await;
    assert_eq!(row(&h, cx).as_deref(), Some("1 hit"));
    // One that is searched for something else meanwhile is searched for that when it is back.
    h.update(cx, |w, cx| w.find_text("row 1", cx));
    stage(&h, cx, StageMove::SwitchDesk(0));
    let rows = (0..200).filter(|n| n.to_string().starts_with('1')).count();
    let rows = rows
        - TWO
            .iter()
            .filter(|n| n.to_string().starts_with('1'))
            .count();
    assert_eq!(marks(&h, cx, two), (rows, None));
    // Closing the tab beside leaves find open too.
    h.update(cx, |w, cx| w.find_text("order", cx));
    let index = h.update(cx, |w, _| w.tabs().index_of(empty)).unwrap();
    let view = h.view.clone();
    h.frame(cx, |w, cx| {
        view.update(cx, |b, cx| b.close_tab(index, w, cx))
    });
    assert_eq!(marks(&h, cx, two).0, 5);
    assert_eq!(query(&h, cx).as_deref(), Some("order"));
}

/// The frame that shows what the load brought in place of the page fetched ahead changes what the tab
/// shows by itself, and nothing draws after it.
#[gpui_kit::test]
async fn a_page_fetched_ahead_is_searched_again_as_its_load_takes_over(cx: &mut TestAppContext) {
    use rweb_browser::guest::FramePhase;
    use rweb_protocol::frame::StreamFlags;
    use rweb_runtime::ahead::AheadLimits;
    // The same page, and one that changed meanwhile.
    for (loaded, matches) in [("An order", 1), ("An order of orders", 2)] {
        let server = scripted::Server::default();
        let page = |flags, title| data_stream(flags, "/b", title, None);
        let first = data_stream(StreamFlags::PAGE_DATA, "/a", "A", Some("/b"));
        server.answer("/a", scripted::Answer::frames(&first));
        let ahead = page(StreamFlags::FRAME_ONLY, "An order");
        server.answer("/b", scripted::Answer::frames(&ahead));
        let (load, body) = scripted::Answer::fed();
        server.answer("/b", load);
        // Nothing held here expires by time.
        let limits = RuntimeLimits::DEFAULT
            .with_ahead(AheadLimits::DEFAULT.with_lifetime(Duration::from_secs(86_400)));
        let h = open_limited(cx, Rc::new(server.clone()), limits);
        go(&h, cx, "/a");
        h.ready(cx).await;
        let one = active(&h, cx);
        h.update(cx, |w, cx| w.find_text("order", cx));
        let fetch = h.update(cx, |w, _| {
            let link = MayGo::InView {
                tab: one,
                href: "/b",
            };
            w.tabs().may_go(link).expect("it is fetched ahead")
        });
        fetch.done().await;
        h.update(cx, |w, cx| w.click_link("/b", cx));
        assert_eq!(marks(&h, cx, one), (1, None));
        assert_eq!(known(&h, cx, one), Some((1, None)));

        body.push(&page(StreamFlags::PAGE_DATA, loaded));
        body.close();
        // Only what the window draws by itself.
        cx.run_until_parked();
        let taken_over = h.update(cx, |w, _| {
            matches!(w.active().frame_phase(), Some(FramePhase::TakenOver(_)))
        });
        assert!(taken_over);
        assert_eq!(known(&h, cx, one), Some((matches, None)));
        let said = cx.update_window(h.window, |_, w, _| {
            w.find("hits").value().map(str::to_owned)
        });
        assert_eq!(
            said.unwrap(),
            Some(match matches {
                1 => "1 hit".to_owned(),
                n => format!("{n} hits"),
            })
        );
    }
}

#[gpui_kit::test]
async fn the_find_field_keeps_the_focus_when_the_stage_moves(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    click(&h, cx, one, "draft");
    h.press(cx, "secondary-f", 1);
    // Another square, another desk, the only one of that closed.
    h.types(cx, "a");
    stage(&h, cx, StageMove::Focus(two));
    h.types(cx, "b");
    stage(&h, cx, StageMove::AddDesk);
    h.types(cx, "c");
    stage(&h, cx, StageMove::SwitchDesk(0));
    h.types(cx, "d");
    // Nothing on the stage at all.
    stage(&h, cx, StageMove::DockToBar(two));
    stage(&h, cx, StageMove::DockToBar(one));
    h.types(cx, "e");
    pull(&h, cx, two);
    pull(&h, cx, one);
    h.types(cx, "f");
    assert_eq!(query(&h, cx).as_deref(), Some("abcdef"));
    assert_eq!(active(&h, cx), one);

    // Closed, what had the focus in the active square has it again: also where the window looks for
    // the focus once more after the frame before.
    h.press(cx, "escape", 1);
    assert_eq!(query(&h, cx), None);
    assert!(focused(&h, cx, one, "draft"));
    h.press(cx, "secondary-f", 1);
    let view = h.view.clone();
    let closed = cx.update_window(h.window, |_, w, cx| {
        view.update(cx, |b, cx| b.close_find(cx));
        w.simulate_next_frame(cx);
    });
    closed.expect("the window is open");
    assert!(focused(&h, cx, one, "draft"));
    // Closing it while the focus is elsewhere moves nothing.
    h.press(cx, "secondary-f", 1);
    click(&h, cx, one, "draft");
    h.frame(cx, |w, cx| w.click("find-close", cx));
    assert!(focused(&h, cx, one, "draft"));

    // A press in a square takes the focus there.
    h.press(cx, "secondary-f", 1);
    h.types(cx, "x");
    let there = in_square(&h, cx, two, |s, _| s.find("page").bounds()).center();
    press_at(&h, cx, there);
    h.types(cx, "y");
    assert_eq!(query(&h, cx).as_deref(), Some("x"));
    assert_eq!(active(&h, cx), two);
}

#[gpui_kit::test]
async fn escape_in_the_find_field_leaves_an_address_half_typed(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    let typing = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, _| match w.tabs().tab(two).unwrap().typing() {
            rweb_browser::urlbar::Typing::Text { text } => Some(text.clone()),
            _ => None,
        })
    };
    h.press(cx, "secondary-l", 1);
    h.types(cx, "half");
    // Its square goes and comes back while the user types in the find field.
    stage(&h, cx, StageMove::DockToBar(two));
    assert_eq!(active(&h, cx), one);
    h.press(cx, "secondary-f", 1);
    pull(&h, cx, two);
    h.types(cx, "x");
    assert_eq!(query(&h, cx).as_deref(), Some("x"));
    assert!(typing(&h, cx).is_some());
    h.press(cx, "escape", 1);
    assert_eq!(query(&h, cx), None);
    let half = typing(&h, cx).expect("it is still being typed");
    // And has the focus again.
    drawn(&h, cx);
    h.types(cx, "z");
    let more = typing(&h, cx).unwrap();
    assert_eq!(more.replacen('z', "", 1), half);
}

#[gpui_kit::test]
async fn find_opened_again_searches_for_what_its_field_holds(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = articles(cx, &server).await;
    h.press(cx, "secondary-f", 1);
    assert_eq!(row(&h, cx).as_deref(), Some(""));
    h.types(cx, "order");
    h.press(cx, "escape", 1);
    assert_eq!(
        h.update(cx, |w, _| w.tabs().stage_find().clone()),
        StageFind::Closed
    );
    read_at(&h, cx, one, 70);
    h.press(cx, "secondary-f", 1);
    assert_eq!(marks(&h, cx, one), (3, Some(1)));
    assert_eq!(marks(&h, cx, two), (5, None));
    // The shortcut while it is open gives the field the focus, and leaves the place.
    h.press(cx, "enter", 1);
    let there = in_square(&h, cx, one, |s, _| s.find("page").bounds()).center();
    press_at(&h, cx, there);
    read_at(&h, cx, one, 0);
    h.press(cx, "secondary-f", 1);
    assert_eq!(marks(&h, cx, one), (3, Some(2)));
    // What is typed takes the place of what the field held.
    h.types(cx, "row 15");
    assert_eq!(query(&h, cx).as_deref(), Some("row 15"));
}

/// Searching asks for no frame of its own: a page that loads while find is open draws the window as often
/// as one that loads while there is nothing to find.
#[gpui_kit::test]
async fn a_page_that_is_searched_draws_the_window_no_more_often(cx: &mut TestAppContext) {
    let mut drawn = Vec::new();
    for query in ["", "order"] {
        let server = scripted::Server::default();
        let (h, [one, _]) = articles(cx, &server).await;
        h.update(cx, |w, cx| w.find_text(query, cx));
        cx.run_until_parked();
        server.answer("/next", scripted::Answer::frames(&orders("/next", &[50])));
        let mut notes = pin!(cx.notifications(&h.view));
        h.update(cx, |w, cx| w.click_link("/next", cx));
        h.ready(cx).await;
        for _ in 0..5 {
            h.frame(cx, |_, _| ());
            cx.run_until_parked();
        }
        assert_eq!(h.document_title(cx), "/next");
        let found = (query == "order").then_some((1, None));
        assert_eq!(known(&h, cx, one), found);
        let mut asked = 0;
        while std::future::poll_fn(|c| Poll::Ready(notes.as_mut().poll_next(c).is_ready())).await {
            asked += 1;
        }
        drawn.push(asked);
    }
    assert!(drawn[0] > 0);
    assert_eq!(drawn[0], drawn[1]);
}

/// A page with a text of every kind there is, `order` in each, and what holds it and is no text that the
/// page shows.
const TEXTS: &str = r#"create 1 box
root 1
create 2 heading fallback=box
set 2 key="heading" heading_level=2
insert 1 0 2
create 3 text
text 3 "An order"
insert 2 0 3
create 4 paragraph
set 4 key="runs"
insert 1 1 4
create 5 text
text 5 "Two or"
insert 4 0 5
create 6 strong
text 6 "ders, and "
insert 4 1 6
create 7 link
set 7 href="/orders"
text 7 "a link to an order"
insert 4 2 7
create 8 code_block
set 8 key="code"
text 8 "let order = 1;\nlet other = order;"
insert 1 2 8
create 9 box
set 9 key="alone"
insert 1 3 9
create 10 text
text 10 "Order after order"
insert 9 0 10
create 11 button fallback=box
set 11 key="button"
insert 1 4 11
create 12 text
text 12 "Order"
insert 11 0 12
create 13 checkbox fallback=box
set 13 key="check"
insert 1 5 13
create 14 text
text 14 "In order"
insert 13 0 14
create 15 select fallback=box
set 15 key="select"
insert 1 6 15
create 16 option fallback=text
set 16 value="a"
text 16 "By order"
insert 15 0 16
create 17 radio_group fallback=box
set 17 key="radio"
insert 1 7 17
create 18 option fallback=text
set 18 value="b"
text 18 "By order"
insert 17 0 18
create 19 item_list fallback=box
set 19 key="items"
insert 1 8 19
create 20 item fallback=box
insert 19 0 20
create 21 text
text 21 "The first order"
insert 20 0 21
create 22 quote fallback=box
set 22 key="quote"
insert 1 9 22
create 23 text
text 23 "Order!"
insert 22 0 23
create 24 table fallback=box
set 24 key="table"
insert 1 10 24
create 25 table_row fallback=box
insert 24 0 25
create 26 table_cell fallback=box
insert 25 0 26
create 27 text
text 27 "order"
insert 26 0 27
create 28 link_box fallback=box
set 28 key="card" flow=row href="/orders/1"
insert 1 11 28
create 29 text
text 29 "This order"
insert 28 0 29
create 40 box
set 40 key="beside"
insert 28 1 40
create 41 text
text 41 ", and more"
insert 40 0 41
create 30 picture
set 30 key="picture"
text 30 "An order without a picture"
insert 1 12 30
create 31 scroll fallback=box
set 31 key="scroll" max_height=60px
insert 1 13 31
create 32 text
text 32 "A long order"
insert 31 0 32
create 33 list fallback=box
set 33 key="list" total_rows=1 row_height=20
insert 1 14 33
create 34 row fallback=box
set 34 row_index=0
insert 33 0 34
create 35 text
text 35 "Order in a row"
insert 34 0 35
create 36 disclosure fallback=box
set 36 key="opens" toggles="over"
insert 1 15 36
create 37 text
text 37 "More"
insert 36 0 37
create 38 popover fallback=box
set 38 key="over" anchor="opens"
insert 1 16 38
create 39 text
text 39 "An order over the page"
insert 38 0 39
create 50 image fallback=text
set 50 key="image" src="/none.png" image_width=200 image_height=20
text 50 "order"
insert 1 17 50
create 51 picture
set 51 key="none" src="/none.png"
text 51 "order"
insert 1 18 51
create 52 text_input fallback=text
set 52 key="field" placeholder="order"
text 52 "order"
insert 1 19 52
create 53 box
set 53 key="label" label="order"
insert 1 20 53"#;

/// How many matches of `order` there are in each part of [`TEXTS`], in order. The last is there once it
/// is opened.
const IN_TEXTS: [(&str, usize); 16] = [
    ("heading", 1),
    ("runs", 2),
    ("code", 2),
    ("alone", 2),
    ("button", 1),
    ("check", 1),
    ("select", 1),
    ("radio", 1),
    ("items", 1),
    ("quote", 1),
    ("table", 1),
    ("card", 1),
    ("picture", 1),
    ("scroll", 1),
    ("list", 1),
    ("over", 1),
];

/// A window with an interactive page that shows what the operations `view` make, and its tab.
async fn page_of(
    cx: &mut TestAppContext,
    server: &scripted::Server,
    view: &str,
) -> (Harness, TabKey) {
    let h = open(cx, Rc::new(server.clone()));
    server.answer(
        "/page",
        scripted::Answer::frames(&interactive_page("/page", view)),
    );
    go(&h, cx, "/page");
    h.ready(cx).await;
    drawn(&h, cx);
    let tab = active(&h, cx);
    (h, tab)
}

fn resize(h: &Harness, cx: &mut TestAppContext, width: f32, height: f32) {
    cx.simulate_window_resize(h.window, size(px(width), px(height)));
    cx.run_until_parked();
    drawn(h, cx);
}

#[gpui_kit::test]
async fn what_is_counted_in_a_page_is_what_is_marked(cx: &mut TestAppContext) {
    let (h, tab) = page_of(cx, &scripted::Server::default(), TEXTS).await;
    resize(&h, cx, 1000., 1600.);
    for open in [false, true] {
        if open {
            click(&h, cx, tab, "opens");
        }
        let parts = &IN_TEXTS[..if open { 16 } else { 15 }];
        let matches: usize = parts.iter().map(|(_, n)| n).sum();
        h.update(cx, |w, cx| w.find_text("order", cx));
        let mut gone_to = Vec::new();
        for n in 0..matches {
            assert_eq!(known(&h, cx, tab), Some((matches, Some(n))));
            let (current, others) = marks_seen(&h, cx, tab);
            assert_eq!((current.len(), others.len()), (1, matches - 1), "{n}");
            for (id, count) in parts {
                let at = place(&h, cx, tab, id);
                let marks = current.iter().chain(&others);
                let inside = marks.filter(|m| at.contains(&m.center()));
                assert_eq!(inside.count(), *count, "{id}");
            }
            gone_to.extend(current);
            h.update(cx, |w, cx| w.find_step(true, cx));
        }
        // Each was the current one once, and they are in the order they are counted in.
        assert_eq!(known(&h, cx, tab), Some((matches, Some(0))));
        let expected = parts.iter().flat_map(|(id, n)| [*id].repeat(*n));
        for (mark, id) in gone_to.iter().zip(expected) {
            assert!(place(&h, cx, tab, id).contains(&mark.center()), "{id}");
        }
        h.update(cx, |w, cx| w.close_find(cx));
        assert_eq!(marks_seen(&h, cx, tab), (vec![], vec![]));
    }
}

#[gpui_kit::test]
async fn marks_move_nothing_in_a_page(cx: &mut TestAppContext) {
    let (h, tab) = page_of(cx, &scripted::Server::default(), TEXTS).await;
    resize(&h, cx, 400., 1600.);
    let places = |h: &Harness, cx: &mut TestAppContext| {
        in_square(h, cx, tab, |s, _| {
            let top = s.find("page").bounds().origin;
            let all = s.within("page").elements();
            let places = all.iter().map(|e| {
                let at = e.bounds();
                (e.path().to_vec(), at.origin - top, at.size)
            });
            places.collect::<Vec<_>>()
        })
    };
    let before = places(&h, cx);
    assert!(before.len() > 20);
    for query in ["", "order", "e", "an order"] {
        h.update(cx, |w, cx| w.find_text(query, cx));
        // The one that it goes to is in view already.
        assert_eq!(places(&h, cx), before, "{query}");
    }
}

/// A text without runs of its own is the toolkit's, whose lines are found by where its letters are.
#[gpui_kit::test]
async fn a_match_is_marked_on_every_line_it_is_on(cx: &mut TestAppContext) {
    let words = "tea ".repeat(200);
    let ops = format!(
        "create 1 box\nroot 1\ncreate 2 box\nset 2 key=\"alone\"\ninsert 1 0 2\n\
         create 3 text\ntext 3 \"{words}\\nlast\"\ninsert 2 0 3"
    );
    let (h, tab) = page_of(cx, &scripted::Server::default(), &ops).await;
    let at = place(&h, cx, tab, "alone");
    let count = |h: &Harness, cx: &mut TestAppContext, query: &str| {
        h.update(cx, |w, cx| w.find_text(query, cx));
        let at = place(h, cx, tab, "alone");
        let (current, others) = marks_seen(h, cx, tab);
        let all: Vec<_> = current.into_iter().chain(others).collect();
        // None is outside of the text, and none is on two lines.
        for mark in &all {
            assert!(at.left() <= mark.left() && mark.right() <= at.right() + px(1.));
            assert!(at.top() <= mark.top() && mark.bottom() <= at.bottom());
        }
        all
    };
    // One word on one line each, wherever the lines begin.
    let words = count(&h, cx, "tea");
    assert_eq!(words.len(), 200);
    let line = words[0].size.height;
    let wide = words[0].size.width;
    assert!(words.iter().all(|m| (m.size.width - wide).abs() < px(1.)));
    let starts = |marks: &[Bounds<Pixels>]| {
        let left = marks.iter().filter(|m| m.left() == at.left());
        left.map(|m| m.top()).collect::<Vec<_>>()
    };
    let lines = starts(&words);
    assert!(lines.len() > 3);
    for (n, top) in lines.iter().enumerate() {
        assert!((*top - lines[0] - line * n as f32).abs() < px(1.));
    }
    // One of two words has a part on each of two lines where the second begins a line. They overlap, so
    // every word is in one of them.
    let pairs = count(&h, cx, "tea tea");
    assert_eq!(known(&h, cx, tab).unwrap().0, 199);
    assert_eq!(starts(&pairs), lines);
    assert!(words.iter().all(|word| {
        let mut on_line = pairs.iter().filter(|m| m.top() == word.top());
        on_line.any(|m| m.left() <= word.left() && word.right() <= m.right())
    }));
    // After a break of the text's own.
    let last = count(&h, cx, "last");
    assert_eq!(last.len(), 1);
    assert_eq!(last[0].left(), at.left());
    assert!((last[0].top() - lines[0] - line * lines.len() as f32).abs() < px(1.));
}

/// The places a match can be out of sight in: below the view, at the end of a text longer than that,
/// in a container that scrolls, and in one from side to side.
fn hidden_places() -> String {
    let long = "tea ".repeat(8000);
    let space = |id: u32, at: (u32, u32), width: u32, height: u32| {
        format!(
            "\ncreate {id} image fallback=text\n\
             set {id} src=\"/none.png\" image_width={width} image_height={height}\n\
             insert {} {} {id}",
            at.0, at.1
        )
    };
    let text = |id: u32, at: (u32, u32), key: &str, kind: &str, text: &str| {
        let inside = id + 1;
        format!(
            "\ncreate {id} {kind}\nset {id} key=\"{key}\"\ninsert {} {} {id}\n\
             create {inside} text\ntext {inside} \"{text}\"\ninsert {id} 0 {inside}",
            at.0, at.1
        )
    };
    [
        "create 1 box\nroot 1".to_owned(),
        text(10, (1, 0), "alone", "box", &format!("{long}order")),
        text(12, (1, 1), "words", "paragraph", &format!("{long}order")),
        "\ncreate 20 scroll fallback=box\nset 20 key=\"down\" max_height=100px\ninsert 1 2 20".into(),
        space(21, (20, 0), 60, 900),
        text(22, (20, 1), "inside", "paragraph", "one order"),
        space(24, (20, 2), 60, 900),
        "\ncreate 30 scroll fallback=box\nset 30 key=\"side\" scroll_axis=horizontal\ninsert 1 3 30"
            .into(),
        space(31, (30, 0), 3000, 20),
        text(32, (30, 1), "end", "box", "order"),
        space(34, (1, 4), 60, 3000),
    ]
    .concat()
}

#[gpui_kit::test]
async fn a_match_gone_to_comes_into_view_once(cx: &mut TestAppContext) {
    let (h, tab) = page_of(cx, &scripted::Server::default(), &hidden_places()).await;
    let scrolled = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.update(cx, |w, _| w.page_scroll()).unwrap().offset
    };
    let seen = |h: &Harness, cx: &mut TestAppContext| marks_seen(h, cx, tab).0;
    // The first of them as soon as it is typed.
    h.press(cx, "secondary-f", 1);
    assert_eq!(scrolled(&h, cx), Lu::ZERO);
    h.types(cx, "order");
    let mut last = Lu::ZERO;
    for (n, id) in ["alone", "words", "inside", "end"].iter().enumerate() {
        assert_eq!(known(&h, cx, tab), Some((4, Some(n))), "{id}");
        // All of it is seen, in everything it is in.
        let current = seen(&h, cx);
        assert_eq!(current.len(), 1, "{id}");
        assert!(current[0].size.width > px(40.), "{id}: {current:?}");
        assert!(current[0].size.height > px(15.), "{id}: {current:?}");
        assert!(place(&h, cx, tab, id).contains(&current[0].center()));
        let now = scrolled(&h, cx);
        assert!(now > last, "{id}");
        last = now;
        // Whoever scrolls away from it is left there, whatever is drawn.
        wheel(&h, cx, tab, px(1_000_000.));
        assert_eq!(scrolled(&h, cx), Lu::ZERO);
        h.update(cx, |_, cx| cx.notify());
        assert_eq!(scrolled(&h, cx), Lu::ZERO);
        assert_eq!(seen(&h, cx), []);
        // With the pointer or with the keyboard.
        match n % 2 {
            0 => h.frame(cx, |w, cx| w.click("find-next", cx)),
            _ => h.press(cx, "enter", 1),
        }
    }
    // Round to the first; and to it again when it is the only one.
    assert_eq!(known(&h, cx, tab), Some((4, Some(0))));
    h.update(cx, |w, cx| w.find_text("one order", cx));
    for _ in 0..2 {
        assert_eq!(known(&h, cx, tab), Some((1, Some(0))));
        assert_eq!(seen(&h, cx).len(), 1);
        wheel(&h, cx, tab, px(1_000_000.));
        assert_eq!(seen(&h, cx), []);
        h.press(cx, "enter", 1);
    }
}

#[gpui_kit::test]
async fn a_page_that_changes_keeps_its_current_match(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    // Its server changes the page whenever the key is pressed.
    let button =
        "\ncreate 900 box\nset 900 key=\"go\" clickable=true shortcut=\"b\"\ninsert 1 0 900";
    let mut ops = orders_ops("/one", &ONE);
    ops += button;
    server.answer(
        "/one",
        scripted::Answer::frames(&interactive_page("/one", &ops)),
    );
    let id = |n: usize| 2 * n + 2;
    for patch in [
        // One more match, above the others.
        "create 901 text\ntext 901 \"An order more\"\ninsert 900 0 901".to_owned(),
        // Other words before the current one, which is in the same text.
        format!("text {} \"The Order\"", id(ONE[1]) + 1),
        // The paragraph after it goes.
        format!("remove {}", id(ONE[2])),
    ] {
        let answer = scripted::Answer::full(200, MEDIA_OUTPUT, &answer_of([patch]));
        server.answer(PAGE_PATH, answer);
    }
    go(&h, cx, "/one");
    h.ready(cx).await;
    let tab = active(&h, cx);
    h.update(cx, |w, cx| w.find_text("order", cx));
    h.update(cx, |w, cx| w.find_step(true, cx));
    assert_eq!(known(&h, cx, tab), Some((3, Some(1))));
    assert!(in_view(&h, cx, tab).contains(&ONE[1]));
    // The reader goes on, and stays there.
    read_at(&h, cx, tab, 170);
    let place = h.update(cx, |w, _| w.page_scroll());
    for found in [(4, Some(2)), (4, None), (3, None)] {
        h.press(cx, "b", 1);
        h.until(cx, "the page to change", |w, _| {
            let found_now = w.tabs().found_in(tab);
            found_now.map(|f| (f.matches, f.current)) == Some(found)
        })
        .await;
        drawn(&h, cx);
        assert_eq!(h.update(cx, |w, _| w.page_scroll()), place);
        let label = row(&h, cx).unwrap();
        match found.1 {
            Some(n) => assert_eq!(label, format!("{} of {}", n + 1, found.0)),
            None => assert_eq!(label, format!("{} hits", found.0)),
        }
    }
    // The one that had words put before it is a match like any other.
    read_at(&h, cx, tab, ONE[1]);
    let (current, others) = marks_seen(&h, cx, tab);
    assert_eq!((current.len(), others.len()), (0, 1));
}

/// Every node of a page that its server started again is another one: the current match does not go to
/// whatever has its number by then.
#[gpui_kit::test]
async fn a_page_started_again_does_not_move_its_current_match(cx: &mut TestAppContext) {
    let (_rt, server, _clock) = serve_driving();
    let h = open_delivery(cx, &server.origin(), 1).await;
    resize(&h, cx, 1000., 1000.);
    let tab = active(&h, cx);
    // The `e` of the button that says "Save".
    h.update(cx, |w, cx| w.find_text("e", cx));
    let in_save = |h: &Harness, cx: &mut TestAppContext| {
        let (current, _) = marks_seen(h, cx, tab);
        let save = place(h, cx, tab, "save");
        current.first().map(|mark| save.contains(&mark.center()))
    };
    for _ in 0..known(&h, cx, tab).unwrap().0 {
        if in_save(&h, cx) == Some(true) {
            break;
        }
        h.update(cx, |w, cx| w.find_step(true, cx));
    }
    assert_eq!(in_save(&h, cx), Some(true));
    server.swap(next_version());
    h.update(cx, |w, cx| {
        let gift = w.active().page_node("gift").unwrap();
        w.click_page(tab, gift, cx);
    });
    h.until(cx, "the page started again", |w, _| {
        w.active().notice() == Some(rweb_runtime::guest::STARTED_AGAIN)
            && matches!(w.active().load_state(), LoadState::Ready { .. })
    })
    .await;
    assert_eq!(in_save(&h, cx), None, "{:?}", row(&h, cx));
}

/// The first frame that shows what came has its marks.
#[gpui_kit::test]
async fn a_page_that_changes_is_drawn_with_its_marks(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let ops = "create 1 box\nroot 1\n\
               create 2 box\nset 2 key=\"go\" clickable=true shortcut=\"b\"\ninsert 1 0 2\n\
               create 3 text\ntext 3 \"0\"\ninsert 1 1 3";
    let answer = answer_of(["text 3 \"An order\"".to_owned()]);
    server.answer(
        PAGE_PATH,
        scripted::Answer::full(200, MEDIA_OUTPUT, &answer),
    );
    let (h, tab) = page_of(cx, &server, ops).await;
    h.update(cx, |w, cx| w.find_text("order", cx));
    assert_eq!(known(&h, cx, tab), Some((0, None)));
    h.frame(cx, |w, cx| w.press("b", cx));
    // Whenever the window has the thread, by what it drew itself.
    let mut found = 0;
    while cx.executor().tick() {
        found = known(&h, cx, tab).unwrap().0;
        let marks = cx.update_window(h.window, |_, w, _| marks_drawn(w, tab));
        assert_eq!(marks.unwrap().1.len(), found);
    }
    assert_eq!(found, 1);
}

/// Where the reader is in a page is noted while find is open, so it is not known when that opens, nor in
/// a page that changed since it was drawn.
#[gpui_kit::test]
async fn find_goes_on_from_the_reader_in_a_page_not_drawn_since(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = pages(cx, &server, [Interactive, Document]).await;
    read_at(&h, cx, one, 70);
    h.press(cx, "secondary-f", 1);
    h.types(cx, "order");
    assert_eq!(known(&h, cx, one), Some((3, Some(1))));
    h.press(cx, "escape", 1);
    read_at(&h, cx, one, 100);
    // Opened again it searches for what its field holds.
    h.press(cx, "secondary-f", 1);
    assert_eq!(known(&h, cx, one), Some((3, Some(2))));
    assert_eq!(marks_seen(&h, cx, one).0.len(), 1);
    assert_eq!(known(&h, cx, two), Some((5, None)));
    // Nothing of it is left in the page after it, not where the same text is in the same place.
    let next = orders_in(Interactive, "/next", &[0, 1, 150]);
    server.answer("/next", scripted::Answer::frames(&next));
    h.update(cx, |w, cx| w.click_link("/next", cx));
    h.ready(cx).await;
    assert_eq!(known(&h, cx, one), Some((3, None)));
    assert_eq!(in_view(&h, cx, one)[0], 0);
    let (current, others) = marks_seen(&h, cx, one);
    assert_eq!((current.len(), others.len()), (0, 2));

    // Typed before the frame that shows what the user opened: about what they see then.
    let (h, tab) = page_of(cx, &server, TEXTS).await;
    resize(&h, cx, 1000., 1600.);
    h.update(cx, |w, cx| w.find_text("nothing", cx));
    drawn(&h, cx);
    let opens = place(&h, cx, tab, "opens").center();
    mouse(&h, cx, opens, MouseButton::Left, true);
    let view = h.view.clone();
    h.frame(cx, |w, cx| {
        let released = MouseUpEvent {
            button: MouseButton::Left,
            position: opens,
            click_count: 1,
            ..Default::default()
        };
        w.dispatch_event(released.to_platform_input(), cx);
        view.update(cx, |b, cx| b.find_text("over the page", cx));
    });
    assert_eq!(known(&h, cx, tab), Some((1, Some(0))));
    assert_eq!(marks_seen(&h, cx, tab).0.len(), 1);
}

#[gpui_kit::test]
async fn a_page_has_no_current_match_once_one_is_elsewhere(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = pages(cx, &server, [Interactive, Document]).await;
    let current = |h: &Harness, cx: &mut TestAppContext, tab: TabKey| {
        let marked = !marks_seen(h, cx, tab).0.is_empty();
        let known = known(h, cx, tab).unwrap().1;
        assert_eq!(marked, known.is_some());
        known
    };
    h.update(cx, |w, cx| w.find_text("order", cx));
    assert_eq!(current(&h, cx, one), Some(0));
    // The document's own key.
    let there = in_square(&h, cx, two, |s, _| s.find("page").bounds()).center();
    press_at(&h, cx, there);
    h.press(cx, "secondary-g", 1);
    assert_eq!([one, two].map(|tab| current(&h, cx, tab)), [None, Some(0)]);
    h.update(cx, |w, cx| w.find_step(false, cx));
    assert_eq!([one, two].map(|tab| current(&h, cx, tab)), [Some(2), None]);
    // Also one that is not on the stage meanwhile.
    stage(&h, cx, StageMove::Solo(two));
    h.update(cx, |w, cx| w.find_step(true, cx));
    assert_eq!(current(&h, cx, two), Some(0));
    stage(&h, cx, StageMove::Solo(one));
    assert_eq!(current(&h, cx, one), None);
    assert_eq!(row(&h, cx).as_deref(), Some("3 hits"));
    assert_eq!(
        marks_seen(&h, cx, one).1.len(),
        1,
        "the last, in view still"
    );
}

#[gpui_kit::test]
async fn what_find_marked_in_a_page_goes_with_its_query(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = pages(cx, &server, [Interactive, Document]).await;
    let seen = |h: &Harness, cx: &mut TestAppContext| {
        let (current, others) = marks_seen(h, cx, one);
        (current.len(), others.len())
    };
    h.update(cx, |w, cx| w.find_text("order", cx));
    assert_eq!(seen(&h, cx), (1, 0));
    // Another query while its square is in the bar: it is searched for that when it is back.
    stage(&h, cx, StageMove::DockToBar(one));
    h.update(cx, |w, cx| w.find_text("order 2", cx));
    pull(&h, cx, one);
    assert_eq!(known(&h, cx, one), Some((1, None)));
    assert_eq!(seen(&h, cx), (0, 1));
    // And one that was gone to is so for its query alone, also when that means the same.
    h.update(cx, |w, cx| w.find_text("order 90 of", cx));
    assert_eq!(known(&h, cx, one), Some((1, Some(0))));
    stage(&h, cx, StageMove::Focus(two));
    h.update(cx, |w, cx| w.find_text("ORDER 90 OF", cx));
    assert_eq!(known(&h, cx, one), Some((1, None)));
    assert_eq!(seen(&h, cx), (0, 1));
    stage(&h, cx, StageMove::Focus(one));
    for close in [false, true] {
        h.update(cx, |w, cx| w.find_text("order", cx));
        h.update(cx, |w, cx| match close {
            true => w.close_find(cx),
            false => w.find_text("", cx),
        });
        assert_eq!(seen(&h, cx), (0, 0));
        assert_eq!(said(&h, cx, one), None);
    }
    assert_eq!(marks(&h, cx, two), (0, None));
}

#[gpui_kit::test]
async fn find_says_what_it_did_not_search(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, views) = super::web_views::html_squares_of(cx, &server).await;
    stage(&h, cx, StageMove::Open { beside: None });
    let empty = active(&h, cx);
    let left_out = [views[0].0, views[1].0];
    h.press(cx, "secondary-f", 1);
    h.types(cx, "page");
    let says = "These pages cannot be searched.";
    assert_eq!(row(&h, cx).as_deref(), Some(says));
    h.press(cx, "enter", 1);
    // A page beside them is found in, and they are named.
    let page = scripted::Answer::frames(&orders_in(Interactive, "/page", &ONE));
    server.answer("/page", page);
    let page = beside(&h, cx, "/page").await;
    h.press(cx, "enter", 1);
    let says = "1 of 200 hits · 1 square · 2 web pages not searched";
    assert_eq!(row(&h, cx).as_deref(), Some(says));
    assert_eq!(known(&h, cx, page), Some((200, Some(0))));
    for tab in left_out {
        let says = Some("not searched".to_owned());
        assert_eq!((known(&h, cx, tab), said(&h, cx, tab)), (None, says));
    }
    // The tab without a page is none that was left out. A scene is no web page.
    assert_eq!((known(&h, cx, empty), said(&h, cx, empty)), (None, None));
    stage(&h, cx, StageMove::Focus(empty));
    let camera =
        rweb::scene::Camera3d::perspective(45.0).orbit(rweb::scene::OrbitControls::default());
    let scene = rweb::data::PageData::Scene(Box::new(rweb::scene::Scene3dDesc::new(camera)));
    let scene = scripted::Answer::frames(&scripted::data_page("/scene", &scene));
    server.answer("/scene", scene);
    go(&h, cx, "/scene");
    h.ready(cx).await;
    let says = "1 of 200 hits · 1 square · 3 pages not searched";
    assert_eq!(row(&h, cx).as_deref(), Some(says));
    // Its header has room to say so once it is wide enough.
    stage(&h, cx, StageMove::Solo(empty));
    let says = "This page cannot be searched.";
    assert_eq!(row(&h, cx).as_deref(), Some(says));
    assert_eq!(said(&h, cx, empty).as_deref(), Some("not searched"));
}

/// Where the current hit is, the header of its square stands out; and what cannot be done looks so.
#[gpui_kit::test]
async fn find_shows_where_the_user_is_and_what_can_be_done(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = articles(cx, &server).await;
    // The empty field says what is searched.
    let hint = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.update(cx, |w, cx| {
            let field = w.find_field().read(cx).presentation();
            field.placeholder().to_string()
        })
    };
    h.press(cx, "secondary-f", 1);
    assert_eq!(hint(&h, cx), "Find in these pages");
    stage(&h, cx, StageMove::Solo(one));
    assert_eq!(hint(&h, cx), "Find in this page");
    pull(&h, cx, two);
    assert_eq!(hint(&h, cx), "Find in these pages");

    // The count in the header of a square has a ground while the current hit is in it.
    let ground = |h: &Harness, cx: &mut TestAppContext, tab: TabKey| {
        let at = in_square(h, cx, tab, |s, _| s.find("hits").bounds());
        h.frame(cx, |w, _| {
            let at = at.scale(w.scale_factor());
            let mut quads = w.painted_quads().into_iter();
            quads.any(|q| q.bounds == at && !q.background.is_transparent())
        })
    };
    let steps = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.frame(cx, |w, _| {
            ["find-previous", "find-next"].map(|id| w.find(id).label().map(str::to_owned))
        })
    };
    h.update(cx, |w, cx| w.find_text("order", cx));
    let on = |h: &Harness, cx: &mut TestAppContext| [one, two].map(|tab| ground(h, cx, tab));
    let first = active(&h, cx);
    assert_eq!(on(&h, cx), [first == one, first == two]);
    h.press(cx, "shift-enter", 1);
    assert_ne!(on(&h, cx), [first == one, first == two]);
    let says = ["Previous hit (Shift+Enter)", "Next hit (Enter)"];
    assert_eq!(steps(&h, cx), says.map(|says| Some(says.to_owned())));

    // Tab goes from the field to the buttons that do something: all three, or the last alone.
    let stops = |h: &Harness, cx: &mut TestAppContext| {
        h.press(cx, "secondary-f", 1);
        let mut stops = Vec::new();
        for _ in 0..40 {
            h.press(cx, "tab", 1);
            drawn(h, cx);
            stops.extend(h.frame(cx, |w, _| {
                let mut buttons = ["find-previous", "find-next", "find-close"].into_iter();
                // The one the keyboard is at has a border, a faint one where the button is faint.
                buttons.find(|id| {
                    let at = w.find(*id).bounds();
                    boxes_at(w, at).iter().any(|q| q.border_color.a > 0.2)
                })
            }));
            if stops.last() == Some(&"find-close") {
                break;
            }
        }
        stops
    };
    assert_eq!(stops(&h, cx), ["find-previous", "find-next", "find-close"]);
    h.update(cx, |w, cx| w.find_text("no such word", cx));
    assert_eq!(row(&h, cx).as_deref(), Some("No hits"));
    assert_eq!(on(&h, cx), [false, false]);
    assert_eq!(stops(&h, cx), ["find-close"]);
}

/// Find's row takes from the squares the height it has. Where that is what a prompt can be answered with,
/// the row goes, and is there again once it was answered: find stays open all the while.
#[gpui_kit::test]
async fn the_find_row_gives_way_to_a_prompt(cx: &mut TestAppContext) {
    let (h, tabs) = asked_in_a_corner(cx, &[Capability::ClipboardRead]).await;
    let corner = tabs[0];
    stage(&h, cx, StageMove::Focus(corner));
    let has_row = |h: &Harness, cx: &mut TestAppContext| {
        assert_eq!(query(h, cx).as_deref(), Some("e"));
        h.frame(cx, |w, _| w.try_find("find-bar").is_some())
    };
    h.update(cx, |w, cx| w.find_text("e", cx));
    resize(&h, cx, 1000., 700.);
    assert!(has_row(&h, cx));
    resize(&h, cx, 1000., 420.);
    assert!(!has_row(&h, cx));
    // The question is read a line at a time to its end, and "Deny" comes into sight whole.
    let step = ScrollDelta::Pixels(point(px(0.), px(-2.)));
    let mut read = px(0.);
    let mut turns = 0;
    while !in_sight(&h, cx, corner, "prompt-deny") {
        let (prompt, text) = in_square(&h, cx, corner, |s, _| {
            let text = s.find("prompt-text").bounds();
            (s.find("prompt").bounds(), text)
        });
        let line = text.size.height / 3.;
        if prompt.top() - text.top() <= read && prompt.size.height >= line {
            read = text.size.height.min(prompt.bottom() - text.top());
        }
        in_square(&h, cx, corner, |s, cx| s.scroll("prompt", step, cx));
        drawn(&h, cx);
        turns += 1;
        assert!(turns < 100, "\"Deny\" does not come into sight");
    }
    let text = in_square(&h, cx, corner, |s, _| s.find("prompt-text").bounds());
    assert_eq!(read, text.size.height);
    // What is typed for find goes into no page now, nor does that of who asks for find only now.
    let view = h.view.clone();
    let types_in = |h: &Harness, cx: &mut TestAppContext| {
        h.press(cx, "x", 1);
        h.frame(cx, |w, cx| {
            let view = view.read(cx);
            let of_find = view.find_field().focus_handle(cx).is_focused(w);
            (view.field_with_focus(w, cx).is_some(), of_find)
        })
    };
    assert_eq!(types_in(&h, cx), (true, false), "in the field of its page");
    h.press(cx, "secondary-f", 1);
    assert_eq!(types_in(&h, cx), (false, false));
    resize(&h, cx, 1000., 700.);
    h.press(cx, "secondary-f", 1);
    drawn(&h, cx);
    assert_eq!(types_in(&h, cx), (false, true));
    h.update(cx, |w, cx| w.find_text("e", cx));
    resize(&h, cx, 1000., 420.);
    assert_eq!(types_in(&h, cx), (false, false));
    assert!(!has_row(&h, cx));
    h.update(cx, |w, cx| {
        w.answer_prompt(rweb_runtime::caps::Answer::Deny, cx);
    });
    drawn(&h, cx);
    assert!(has_row(&h, cx));
}

#[gpui_kit::test]
async fn escape_closes_find_while_its_row_gives_way(cx: &mut TestAppContext) {
    let (h, tabs) = asked_in_a_corner(cx, &[Capability::ClipboardRead]).await;
    stage(&h, cx, StageMove::Focus(tabs[0]));
    resize(&h, cx, 1000., 420.);
    h.press(cx, "secondary-f", 1);
    drawn(&h, cx);
    assert!(query(&h, cx).is_some());
    assert!(h.frame(cx, |w, _| w.try_find("find-bar").is_none()));
    h.press(cx, "escape", 1);
    assert_eq!(query(&h, cx), None);
}

/// Has an input method compose `text` in the find field.
fn compose(h: &Harness, cx: &mut TestAppContext, text: &str) {
    let field = h.update(cx, |w, _| w.find_field().clone());
    h.frame(cx, |w, cx| {
        TestInput::new(handler(&field), w).compose_text(None, text, None, cx);
    });
}

/// Who closes find while they compose text in its field has closed it.
#[gpui_kit::test]
async fn find_closed_while_text_is_composed_stays_closed(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = articles(cx, &server).await;
    for close in ["escape", "find-close"] {
        h.press(cx, "secondary-f", 1);
        h.types(cx, "or");
        compose(&h, cx, "der");
        match close {
            "escape" => h.press(cx, close, 1),
            _ => h.frame(cx, |w, cx| w.click(close, cx)),
        }
        assert_eq!((query(&h, cx), row(&h, cx)), (None, None), "{close}");
        assert_eq!([one, two].map(|t| marks(&h, cx, t).0), [0, 0], "{close}");
    }
}

/// What was being composed stands as it is when the field loses the focus, however it does, and is
/// searched for.
#[gpui_kit::test]
async fn what_was_composed_for_find_stands_and_is_searched(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two]) = articles(cx, &server).await;
    let field = h.update(cx, |w, _| w.find_field().clone());
    // In the page of the active square, in the other one, and with the keyboard.
    for leave in [Some(one), Some(two), None] {
        h.press(cx, "secondary-f", 1);
        h.types(cx, "or");
        compose(&h, cx, "der");
        match leave {
            Some(tab) => {
                let there = in_square(&h, cx, tab, |s, _| s.find("page").bounds()).center();
                press_at(&h, cx, there);
            }
            None => h.press(cx, "tab", 1),
        }
        let composed = in_field(&h, cx, &field);
        assert_eq!((&*composed.0, composed.1), ("order", None), "{leave:?}");
        assert_eq!(query(&h, cx).as_deref(), Some("order"), "{leave:?}");
        assert_eq!(known(&h, cx, two).unwrap().0, 5, "{leave:?}");
    }
}

/// Who clicks a link while they compose text for find follows it: what is composed is searched for then,
/// and the page does not go from under the pointer.
#[gpui_kit::test]
async fn a_click_while_text_is_composed_for_find_is_on_what_was_under_it(cx: &mut TestAppContext) {
    // In the page the text was typed for, and in the one beside it.
    for in_other in [false, true] {
        let server = scripted::Server::default();
        for path in ["/one", "/two"] {
            // A link in the first paragraph, and the only `order` far below.
            let ops = orders_ops(path, &[150])
                + "\ncreate 900 link\nset 900 key=\"next\" href=\"/next\"\ntext 900 \" On\"\n\
                   insert 2 1 900";
            let page = interactive_page(path, &ops);
            server.answer(path, scripted::Answer::frames(&page));
        }
        let next = scripted::Answer::frames(&orders("/next", &[3]));
        server.answer("/next", next);
        let h = open(cx, Rc::new(server.clone()));
        go(&h, cx, "/one");
        h.ready(cx).await;
        let one = active(&h, cx);
        let two = beside(&h, cx, "/two").await;
        stage(&h, cx, StageMove::Focus(one));
        let (pressed, other) = if in_other { (two, one) } else { (one, two) };
        h.press(cx, "secondary-f", 1);
        compose(&h, cx, "order");
        // The link is on the first line of the page.
        let line = place(&h, cx, pressed, "p0").origin;
        press_at(&h, cx, line + point(px(125.), px(10.)));
        cx.run_until_parked();
        let address = h.update(cx, |w, _| {
            let address = w.tabs().tab(pressed).unwrap().address();
            address.map(|a| a.path.clone())
        });
        assert_eq!(address.as_deref(), Some("/next"), "{in_other}");
        assert_eq!(query(&h, cx).as_deref(), Some("order"));
        assert_eq!(known(&h, cx, other), Some((1, None)), "it is marked there");
        assert_eq!(scrolled(&h, cx, other), Lu::ZERO);
    }
}

/// Nor does a page scroll under a press in it.
#[gpui_kit::test]
async fn a_press_while_text_is_composed_for_find_scrolls_nothing(cx: &mut TestAppContext) {
    for (kind, in_other) in [
        (Document, false),
        (Document, true),
        (Interactive, false),
        (Interactive, true),
    ] {
        let server = scripted::Server::default();
        let (h, tabs) = pages(cx, &server, [kind; 2]).await;
        let pressed = tabs[usize::from(in_other)];
        read_at(&h, cx, pressed, 20);
        let was = tabs.map(|tab| scrolled(&h, cx, tab));
        h.press(cx, "secondary-f", 1);
        compose(&h, cx, "order");
        let there = in_square(&h, cx, pressed, |s, _| s.find("page").bounds()).center();
        press_at(&h, cx, there);
        let found = tabs.map(|tab| known(&h, cx, tab));
        assert_eq!(found, [Some((3, None)), Some((5, None))], "{kind:?}");
        assert_eq!(tabs.map(|tab| scrolled(&h, cx, tab)), was, "{kind:?}");
        // The next is one from where the reader is then, in the page that was pressed.
        h.update(cx, |w, cx| w.find_step(true, cx));
        assert_eq!(known(&h, cx, pressed).unwrap().1, Some(1), "{kind:?}");
    }
}

/// Escape closes what is open first, find too, and then clears a selection.
#[gpui_kit::test]
async fn escape_closes_find_from_wherever_the_user_is(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, _]) = articles(cx, &server).await;
    let shows_engine = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.frame(cx, |w, _| w.try_find("engine-info").is_some())
    };
    h.press(cx, "secondary-f", 1);
    h.types(cx, "order");
    h.update(cx, |w, cx| w.toggle_engine_info(cx));
    assert!(shows_engine(&h, cx));
    h.press(cx, "escape", 1);
    assert_eq!(
        (shows_engine(&h, cx), query(&h, cx).is_some()),
        (false, true)
    );
    // Reading on where the match is.
    let there = in_square(&h, cx, one, |s, _| s.find("page").bounds()).center();
    press_at(&h, cx, there);
    let selected = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, cx| {
            w.document_of(one).unwrap().read(cx).selected_text()
        })
    };
    h.press(cx, "secondary-a", 1);
    assert_ne!(selected(&h, cx), "");
    h.press(cx, "escape", 1);
    assert_eq!(query(&h, cx), None);
    assert_ne!(selected(&h, cx), "");
    h.press(cx, "escape", 1);
    assert_eq!(selected(&h, cx), "");
}

/// Who cannot see the row is told what was found as it changes, and what its buttons are.
#[gpui_kit::test]
async fn find_says_what_it_is_to_who_cannot_see_it(cx: &mut TestAppContext) {
    use gpui_kit::accesskit::Role;
    let server = scripted::Server::default();
    let (h, [one, _]) = articles(cx, &server).await;
    h.press(cx, "secondary-f", 1);
    for query in ["order", "no such word"] {
        h.update(cx, |w, cx| w.find_text(query, cx));
        drawn(&h, cx);
        let roles = h.frame(cx, |w, _| {
            let hits = w.within(("square", one)).find("hits").role();
            let ids = ["find-count", "find-previous", "find-next", "find-close"];
            (hits, ids.map(|id| w.find(id).role()))
        });
        let button = Some(Role::Button);
        let expected = [Some(Role::Status), button, button, button];
        assert_eq!(roles, (Some(Role::Label), expected), "{query}");
    }
}

/// Who cannot see the row is told what was found once they have stopped typing, and at once by a step.
#[gpui_kit::test]
async fn what_was_found_is_told_when_the_typing_rests(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = articles(cx, &server).await;
    let says = |h: &Harness, cx: &mut TestAppContext| told(h, cx).unwrap();
    h.press(cx, "secondary-f", 1);
    for letter in ["o", "r", "d"] {
        h.types(cx, letter);
        cx.executor().advance_clock(TYPING_RESTS / 2);
        drawn(&h, cx);
        assert_eq!(says(&h, cx), "", "{letter}");
    }
    // The window draws that by itself.
    cx.executor().advance_clock(TYPING_RESTS / 2);
    cx.run_until_parked();
    let count = |w: &mut gpui_kit::Window| w.find("find-count").label().map(str::to_owned);
    let drawn_by_itself = cx.update_window(h.window, |_, w, _| count(w)).unwrap();
    assert_eq!(drawn_by_itself.as_deref(), Some("1 of 8 hits · 2 squares"));
    h.press(cx, "enter", 1);
    assert_eq!(says(&h, cx), "2 of 8 hits · 2 squares");
    // While they type again it is what it was, and nothing in a row that was closed.
    h.types(cx, "x");
    assert_eq!(says(&h, cx), "2 of 8 hits · 2 squares");
    h.press(cx, "escape", 1);
    h.press(cx, "secondary-f", 1);
    assert_eq!(says(&h, cx), "");
    assert_eq!(row(&h, cx).as_deref(), Some("No hits"));
}

/// What find went to once a frame said where the reader is shows by itself: no other frame has to come.
#[gpui_kit::test]
async fn a_match_gone_to_after_a_frame_is_drawn_by_itself(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, _]) = pages(cx, &server, [Interactive, Document]).await;
    cx.run_until_parked();
    h.update(cx, |w, cx| w.find_text("order 90", cx));
    // Only what the window draws by itself.
    cx.run_until_parked();
    let (current, _) = cx
        .update_window(h.window, |_, w, _| marks_drawn(w, one))
        .expect("the window is open");
    assert_eq!(current.len(), 1);
}

/// A letter too many finds nothing: without it find is where it was, not at the first match in view.
#[gpui_kit::test]
async fn a_letter_too_many_leaves_the_place(cx: &mut TestAppContext) {
    for kind in [Document, Interactive] {
        let server = scripted::Server::default();
        let (h, [one, _]) = pages(cx, &server, [kind, Document]).await;
        read_at(&h, cx, one, 100);
        h.update(cx, |w, cx| w.find_text("row", cx));
        for _ in 0..4 {
            h.update(cx, |w, cx| w.find_step(true, cx));
        }
        let was = known(&h, cx, one);
        h.update(cx, |w, cx| w.find_text("rowx", cx));
        assert_eq!(known(&h, cx, one), Some((0, None)));
        h.update(cx, |w, cx| w.find_text("row", cx));
        assert_eq!(known(&h, cx, one), was, "{kind:?}");
    }
}

// --- The marks of a text by itself, which the toolkit draws ------------------------------------

/// Lays text out as a system does that shapes it: Hebrew from right to left, and `fi` as one glyph. The
/// glyphs are in the order they are seen in, from the left, but from the right in a text that begins with
/// Hebrew; and each has the number of its letter.
struct Scripts(gpui_kit::NoopTextSystem, std::sync::Mutex<Vec<u32>>);

impl Scripts {
    fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self(gpui_kit::NoopTextSystem, Default::default()))
    }

    /// Whether a frame painted `letter` since this was asked last.
    fn painted(&self, letter: char) -> bool {
        std::mem::take(&mut *self.1.lock().unwrap()).contains(&u32::from(letter))
    }
}

impl gpui_kit::PlatformTextSystem for Scripts {
    fn add_fonts(&self, fonts: Vec<std::borrow::Cow<'static, [u8]>>) -> gpui_kit::Result<()> {
        self.0.add_fonts(fonts)
    }
    fn all_font_names(&self) -> Vec<String> {
        self.0.all_font_names()
    }
    fn font_id(&self, font: &gpui_kit::Font) -> gpui_kit::Result<gpui_kit::FontId> {
        self.0.font_id(font)
    }
    fn font_metrics(&self, id: gpui_kit::FontId) -> gpui_kit::FontMetrics {
        self.0.font_metrics(id)
    }
    fn typographic_bounds(
        &self,
        id: gpui_kit::FontId,
        glyph: gpui_kit::GlyphId,
    ) -> gpui_kit::Result<Bounds<f32>> {
        self.0.typographic_bounds(id, glyph)
    }
    fn advance(
        &self,
        id: gpui_kit::FontId,
        glyph: gpui_kit::GlyphId,
    ) -> gpui_kit::Result<gpui_kit::Size<f32>> {
        self.0.advance(id, glyph)
    }
    fn glyph_for_char(&self, id: gpui_kit::FontId, ch: char) -> Option<gpui_kit::GlyphId> {
        self.0.glyph_for_char(id, ch)
    }
    fn glyph_raster_bounds(
        &self,
        params: &gpui_kit::RenderGlyphParams,
    ) -> gpui_kit::Result<Bounds<gpui_kit::DevicePixels>> {
        self.1.lock().unwrap().push(params.glyph_id.0);
        self.0.glyph_raster_bounds(params)
    }
    fn rasterize_glyph(
        &self,
        params: &gpui_kit::RenderGlyphParams,
        bounds: Bounds<gpui_kit::DevicePixels>,
    ) -> gpui_kit::Result<(gpui_kit::Size<gpui_kit::DevicePixels>, Vec<u8>)> {
        self.0.rasterize_glyph(params, bounds)
    }
    fn layout_line(
        &self,
        text: &str,
        size: Pixels,
        runs: &[gpui_kit::FontRun],
    ) -> gpui_kit::LineLayout {
        let mut line = self.0.layout_line(text, size, runs);
        for run in &mut line.runs {
            // Every letter is as wide as any other one, and so is a ligature.
            let second = |at: usize| text[..at].ends_with('f') && text[at..].starts_with('i');
            run.glyphs.retain(|g| !second(g.index));
            let hebrew = |g: &gpui_kit::ShapedGlyph| {
                text[g.index..].starts_with(|c| ('\u{590}'..='\u{5ff}').contains(&c))
            };
            let from = run.glyphs.iter().position(hebrew);
            let to = run.glyphs.iter().rposition(hebrew);
            if let Some((from, to)) = from.zip(to) {
                let turned = &mut run.glyphs[from..=to];
                let mut at: Vec<_> = turned.iter().map(|g| g.index).collect();
                at.reverse();
                for (g, index) in turned.iter_mut().zip(at) {
                    g.index = index;
                }
            }
            for (n, g) in run.glyphs.iter_mut().enumerate() {
                g.position.x = size * 0.6 * n as f32;
                g.id.0 = text[g.index..].chars().next().map_or(0, u32::from);
            }
            line.width = size * 0.6 * run.glyphs.len() as f32;
            if run.glyphs.last().is_some_and(|g| g.index == 0 && hebrew(g)) {
                run.glyphs.reverse();
            }
        }
        line
    }
    fn recommended_rendering_mode(
        &self,
        id: gpui_kit::FontId,
        size: Pixels,
    ) -> gpui_kit::TextRenderingMode {
        self.0.recommended_rendering_mode(id, size)
    }
}

/// Marks are where the letters are, and a match is gone to, in a text by itself as in a paragraph: also
/// where it is read from right to left, and where one glyph is two letters.
#[gpui_kit::test]
async fn a_match_is_marked_where_its_letters_are(cx: &mut TestAppContext) {
    let scripts = Scripts::new();
    let mut app = TestAppContext::build_with_text_system(cx.dispatcher.clone(), None, scripts);
    let cx = &mut app;
    let one = px(14. * 0.6);
    let page = |text: &str| {
        format!(
            "create 1 box\nroot 1\n\
             create 9 image fallback=text\nset 9 src=\"/none.png\" image_width=60 image_height=3000\n\
             insert 1 0 9\n\
             create 2 box\nset 2 key=\"alone\"\ninsert 1 1 2\n\
             create 3 text\ntext 3 \"{text}\"\ninsert 2 0 3"
        )
    };
    // The words are `ab `, seven letters of which the first is at the right, ` cd, a `, and `file` in
    // three glyphs.
    let mixed = [
        ("\u{5e9}\u{5dc}", 8..10),
        ("\u{5e2}", 4..5),
        ("b", 1..2),
        ("cd", 11..13),
        ("i", 17..18),
        ("f", 17..18),
        ("fi", 17..18),
        ("il", 17..19),
        ("e", 19..20),
    ];
    let turned = [
        ("\u{5e9}\u{5dc}", 5..7),
        ("\u{5dd} \u{5e2}", 1..4),
        ("\u{5d5}", 4..5),
        ("\u{5e2}\u{5d3}", 0..2),
    ];
    let words = "\u{5e9}\u{5dc}\u{5d5}\u{5dd} \u{5e2}";
    for (text, finds) in [
        (format!("ab {words}\u{5d5} cd, a file"), &mixed[..]),
        (format!("{words}\u{5d3}"), &turned[..]),
    ] {
        let (h, tab) = page_of(cx, &scripted::Server::default(), &page(&text)).await;
        for (query, at) in finds {
            h.update(cx, |w, cx| w.close_find(cx));
            wheel(&h, cx, tab, px(10_000.));
            h.update(cx, |w, cx| w.find_text(query, cx));
            assert_eq!(known(&h, cx, tab), Some((1, Some(0))), "{query}");
            assert!(scrolled(&h, cx, tab) > Lu::whole_px(1_000), "{query}");
            let (current, others) = marks_seen(&h, cx, tab);
            assert_eq!((current.len(), others.len()), (1, 0), "{query}");
            let text = place(&h, cx, tab, "alone");
            let marked = [current[0].left(), current[0].right()].map(|x| (x - text.left()) / one);
            let expected = [at.start as f32, at.end as f32];
            let near = |(a, b): (f32, f32)| (a - b).abs() < 0.1;
            assert!(
                marked.into_iter().zip(expected).all(near),
                "{query}: {marked:?}"
            );
        }
    }
    cx.quit();
}

/// Of a long paragraph and of code no more is painted than is in view, marks or not.
#[gpui_kit::test]
async fn what_is_out_of_view_of_a_long_text_is_not_painted(cx: &mut TestAppContext) {
    let scripts = Scripts::new();
    let mut app =
        TestAppContext::build_with_text_system(cx.dispatcher.clone(), None, scripts.clone());
    let cx = &mut app;
    for kind in ["paragraph", "code_block"] {
        let text = format!("A row{}\nZ", "\ntea and tea and more tea".repeat(1_000));
        let page = one_text(kind, &text);
        let (h, tab) = page_of(cx, &scripted::Server::default(), &page).await;
        h.update(cx, |w, cx| w.find_text("e", cx));
        drawn(&h, cx);
        scripts.painted('Z');
        h.update(cx, |_, cx| cx.notify());
        drawn(&h, cx);
        assert!(!scripts.painted('Z'), "{kind}");
        wheel(&h, cx, tab, px(-1_000_000.));
        assert!(scripts.painted('Z'), "{kind}");
    }
    cx.quit();
}

/// The current match is seen whole, also where the next one begins inside of it.
#[gpui_kit::test]
async fn the_current_match_is_seen_whole(cx: &mut TestAppContext) {
    for kind in ["box", "paragraph", "code_block"] {
        let page = one_text(kind, "total 1000000");
        let (h, tab) = page_of(cx, &scripted::Server::default(), &page).await;
        h.update(cx, |w, cx| w.find_text("000", cx));
        assert_eq!(known(&h, cx, tab), Some((4, Some(0))));
        drawn(&h, cx);
        let quads = h.frame(cx, |w, _| w.painted_quads());
        let colors = rweb_flow::Theme::default().colors;
        let color = gpui_kit::Hsla::from(gpui_kit::rgba(colors.find_current.0));
        let current = quads.iter().position(|q| q.background == color.into());
        let current = current.unwrap();
        // Nothing that is painted after it lies over it.
        let over = quads[current + 1..].iter();
        let mut over = over.filter(|q| !q.bounds.intersect(&quads[current].bounds).is_empty());
        assert!(over.next().is_none(), "{kind}");
    }
}

/// While a prompt has the room of find's row, what is typed for find goes nowhere: it presses no button of a
/// page and scrolls none. The field has the keyboard again with its row, and Escape gives that to the page.
#[gpui_kit::test]
async fn without_its_row_find_keeps_the_keys_from_the_page(cx: &mut TestAppContext) {
    let (h, tabs) = asked_in_a_corner(cx, &[Capability::ClipboardRead]).await;
    let (corner, tall) = (tabs[0], tabs[3]);
    stage(&h, cx, StageMove::Focus(tall));
    let field = h.update(cx, |w, _| w.find_field().clone());
    let has_field = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.frame(cx, |w, cx| field.focus_handle(cx).is_focused(w))
    };
    let has_row = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.frame(cx, |w, _| w.try_find("find-bar").is_some())
    };
    resize(&h, cx, 1000., 700.);
    h.press(cx, "secondary-f", 1);
    h.types(cx, "or");
    assert!(has_row(&h, cx) && has_field(&h, cx));
    resize(&h, cx, 1000., 420.);
    let was = scrolled(&h, cx, tall);
    for again in [false, true] {
        if again {
            // Who asks for find only now has the same.
            h.press(cx, "secondary-f", 1);
        }
        assert!(!has_row(&h, cx));
        for key in ["space", "down", "pagedown", "end", "x"] {
            h.press(cx, key, 1);
            drawn(&h, cx);
        }
        assert_eq!(scrolled(&h, cx, tall), was, "{again}");
        assert_eq!(query(&h, cx).as_deref(), Some("or"));
    }
    resize(&h, cx, 1000., 700.);
    assert!(has_row(&h, cx) && has_field(&h, cx));
    // A press in a page is another thing: it has the keys then.
    resize(&h, cx, 1000., 420.);
    let at = in_square(&h, cx, tall, |s, _| s.find("page").bounds()).center();
    press_at(&h, cx, at);
    h.press(cx, "space", 1);
    drawn(&h, cx);
    let down = scrolled(&h, cx, tall);
    assert_ne!(down, was);
    // Closed, it leaves them to the page.
    h.press(cx, "secondary-f", 1);
    drawn(&h, cx);
    h.press(cx, "escape", 1);
    assert_eq!(query(&h, cx), None);
    h.press(cx, "home", 1);
    drawn(&h, cx);
    assert_eq!(scrolled(&h, cx, tall), was);
    // Tab goes from there to what the page asks for.
    stage(&h, cx, StageMove::Focus(corner));
    h.press(cx, "secondary-f", 1);
    h.press(cx, "tab", 1);
    assert_eq!(super::keyboard::ring(&h, cx), "prompt-deny");
}

/// What lies over the window has the keys while it is there, and find has them back after it, whether its row
/// came or went meanwhile: in its field where there is a row, and nowhere else where there is none.
#[gpui_kit::test]
async fn find_has_the_keys_after_an_overlay_though_its_row_came_or_went(cx: &mut TestAppContext) {
    let (h, tabs) = asked_in_a_corner(cx, &[Capability::ClipboardRead]).await;
    let (corner, tall) = (tabs[0], tabs[3]);
    let field = h.update(cx, |w, _| w.find_field().clone());
    let has_row = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.frame(cx, |w, _| w.try_find("find-bar").is_some())
    };
    let draft =
        |h: &Harness, cx: &mut TestAppContext| h.update(cx, |w, _| text_in(w, corner, "held"));
    for active in [tall, corner] {
        let heights = [(420., 700.), (700., 420.), (700., 700.), (420., 420.)];
        for ((before, after), key) in heights.into_iter().zip(["i", "j", "k", "l"]) {
            let case = format!("{active}: {before} {after}");
            resize(&h, cx, 1000., before);
            stage(&h, cx, StageMove::Focus(active));
            h.press(cx, "secondary-f", 1);
            assert_eq!(has_row(&h, cx), before == 700., "{case}");
            let held = draft(&h, cx);
            h.press(cx, "secondary-?", 1);
            resize(&h, cx, 1000., after);
            drawn(&h, cx);
            // With no more frames than there are for that: another one can put right what this one left.
            super::gestures::press_at_once(&h, cx, "escape");
            cx.run_until_parked();
            let has_field =
                cx.update_window(h.window, |_, w, cx| field.focus_handle(cx).is_focused(w));
            assert_eq!(has_field.unwrap(), after == 700., "{case}");
            let was = query(&h, cx).unwrap();
            h.press(cx, key, 1);
            drawn(&h, cx);
            assert_eq!(draft(&h, cx), held, "{case}: it went into a page");
            let now = query(&h, cx).unwrap();
            assert_eq!(now != was, after == 700., "{case}: {now}");
            resize(&h, cx, 1000., 700.);
            h.frame(cx, |w, cx| assert!(field.focus_handle(cx).is_focused(w)));
            h.press(cx, "escape", 1);
            assert_eq!(query(&h, cx), None, "{case}");
        }
    }
}

/// A key of its own in a page is no shortcut of who types for find.
#[gpui_kit::test]
async fn without_its_row_find_presses_no_button_of_a_page(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let asks = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    fixture::serve(&server, "/keys", "/keys", asks);
    go(&h, cx, "/keys");
    h.ready(cx).await;
    let keys = active(&h, cx);
    for _ in 0..3 {
        fixture::serve_page(&server, "/tall", "/tall", CapabilityMask::EMPTY);
        beside(&h, cx, "/tall").await;
    }
    stage(&h, cx, StageMove::ResetBalancedGrid);
    for path in [vec![], vec![false]] {
        stage(&h, cx, StageMove::Resize { path, ratio: 0.18 });
    }
    stage(&h, cx, StageMove::Focus(keys));
    h.press(cx, "secondary-f", 1);
    h.types(cx, "ta");
    resize(&h, cx, 1000., 420.);
    h.press(cx, "b", 1);
    h.press(cx, "escape", 1);
    // What the page hears of comes in order: that one was not among it.
    h.press(cx, "x", 1);
    h.until(cx, "its own key", |w, _| {
        let told = text_in(w, keys, "told");
        assert!(told.is_empty() || told == "mark ", "{told}");
        told == "mark "
    })
    .await;
}

/// Enter that ends what an input method composes is no step: what was composed is searched for.
#[gpui_kit::test]
async fn enter_ends_what_is_composed_for_find(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, _]) = articles(cx, &server).await;
    for key in ["enter", "shift-enter"] {
        let field = h.update(cx, |w, _| w.find_field().clone());
        h.press(cx, "secondary-f", 1);
        h.types(cx, "or");
        let was = marks(&h, cx, one).1;
        compose(&h, cx, "der");
        h.press(cx, key, 1);
        let composed = in_field(&h, cx, &field);
        assert_eq!((&*composed.0, composed.1), ("order", None), "{key}");
        assert_eq!(query(&h, cx).as_deref(), Some("order"), "{key}");
        assert_eq!(marks(&h, cx, one).1, was, "{key}");
        h.press(cx, "escape", 1);
    }
}
