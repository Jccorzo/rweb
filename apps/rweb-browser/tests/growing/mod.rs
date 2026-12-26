//! A document that arrives in parts, in the window: its first part is drawn while the server
//! still holds the rest, and what the user does in it (scroll, find, select) goes on as the rest
//! comes. Every stream here is held by the test, so a frame that shows a part was drawn before
//! anything after it was sent.

use rweb::doc::{DocBlock, Document};
use rweb_browser::urlbar::Progress;
use rweb_flow::selection::{DocPos, Granularity};
use rweb_flow::units::Lu;
use rweb_runtime::tab::TabError;

use super::*;

/// An article of about 100,000 words: `BLOCKS` paragraphs, some of them naming a parcel.
const BLOCKS: usize = 2_000;

fn article() -> Document {
    (0..BLOCKS).fold(Document::new().title("The long way"), |doc, i| {
        let first = if i % 100 == 50 { "Parcel" } else { "Box" };
        let words = " every step of the way is written down here".repeat(6);
        doc.block(DocBlock::text(format!("{first} {i}:{words}.")))
    })
}

/// How many blocks the document view shows of its document, and the blocks in view.
fn drawn(h: &Harness, cx: &mut TestAppContext) -> (usize, Vec<usize>) {
    h.frame(cx, |_, _| ());
    h.update(cx, |w, cx| {
        let flow = w.document_view().expect("a document").read(cx).flow();
        let seen = flow.visible_text().iter().map(|(b, _)| *b).collect();
        (flow.block_count(), seen)
    })
}

fn flow<R>(
    h: &Harness,
    cx: &mut TestAppContext,
    f: impl FnOnce(&mut rweb_flow::gpui::DocumentFlow) -> R,
) -> R {
    h.update(cx, |w, cx| {
        let view = w.document_view().expect("a document").clone();
        view.update(cx, |d, cx| {
            cx.notify();
            f(d)
        })
    })
}

/// Waits until `blocks` blocks of the article are in the document view.
async fn arrived(h: &Harness, cx: &mut TestAppContext, blocks: usize) {
    h.until(cx, "a part of the article", |w, cx| {
        w.document_view()
            .is_some_and(|d| d.read(cx).flow().block_count() == blocks)
    })
    .await;
}

/// Opens `/long`, whose parts the test sends.
fn open_held(
    cx: &mut TestAppContext,
    cuts: &[usize],
) -> (scripted::Server, Harness, scripted::Pipe, Vec<Vec<u8>>) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let (answer, pipe) = scripted::Answer::fed();
    server.answer("/long", answer);
    go(&h, cx, "/long");
    cx.run_until_parked();
    let parts = scripted::content_parts("/long", &article(), cuts);
    pipe.push(&parts[0]);
    (server, h, pipe, parts)
}

#[gpui_kit::test]
async fn the_first_part_of_a_long_article_is_drawn_while_the_rest_is_held(cx: &mut TestAppContext) {
    let (_, h, pipe, parts) = open_held(cx, &[40, 700]);
    pipe.push(&parts[1]);
    arrived(&h, cx, 40).await;
    let (blocks, seen) = drawn(&h, cx);
    assert_eq!((blocks, seen.first()), (40, Some(&0)));
    assert!(seen.len() > 1, "{seen:?}");
    assert_eq!(h.document_title(cx), "The long way");
    // The window says that the rest is on its way, and offers to stop it.
    let state = h.update(cx, |w, _| w.active().load_state());
    assert!(
        matches!(
            state,
            LoadState::Loading {
                progress: Progress::Rest,
                ..
            }
        ),
        "{state:?}"
    );

    pipe.push(&parts[2]);
    arrived(&h, cx, 700).await;
    pipe.push(&parts[3]);
    pipe.push(&parts[4]);
    h.ready(cx).await;
    assert_eq!(drawn(&h, cx).0, BLOCKS);
    let doc = flow(&h, cx, |d| d.document().clone());
    assert_eq!(doc, article());
}

#[gpui_kit::test]
async fn the_place_the_matches_and_the_selection_hold_while_an_article_grows(
    cx: &mut TestAppContext,
) {
    let (_, h, pipe, parts) = open_held(cx, &[120, 700]);
    pipe.push(&parts[1]);
    arrived(&h, cx, 120).await;

    // A match of the first part, a selection from its last block, and a scroll away from both.
    h.update(cx, |w, cx| w.find_text("Parcel", cx));
    assert_eq!(h.found(cx), (1, Some(0)));
    flow(&h, cx, |d| {
        let f = d.flow_mut();
        f.begin_selection(DocPos::new(119, 0), Granularity::Character);
        f.scroll_by(Lu::whole_px(900));
    });
    let (_, seen) = drawn(&h, cx);
    let place = flow(&h, cx, |d| d.flow().anchor());
    assert!(place.block > 0);

    pipe.push(&parts[2]);
    arrived(&h, cx, 700).await;
    assert_eq!(drawn(&h, cx), (700, seen.clone()), "nothing moved");
    assert_eq!(flow(&h, cx, |d| d.flow().anchor()), place);
    assert_eq!(h.found(cx), (7, Some(0)), "and the match is the same one");

    // The selection goes on over the end of the first part.
    let copied = flow(&h, cx, |d| {
        d.flow_mut().extend_selection(DocPos::new(121, 4));
        d.selected_text()
    });
    let line = |i: usize| rweb_flow::flat::FlatBlock::new(&article().blocks[i]).text;
    assert!(copied.starts_with(&line(119)), "{copied}");
    assert!(copied.contains(&line(120)), "{copied}");
    assert!(copied.ends_with("Box "), "{copied}");

    // So does find: the next match is in the second part.
    h.frame(cx, |w, cx| w.click("find-next", cx));
    assert_eq!(h.found(cx), (7, Some(1)));
    let (_, seen) = drawn(&h, cx);
    assert!(seen.contains(&150), "{seen:?}");

    let place = flow(&h, cx, |d| d.flow().anchor());
    pipe.push(&parts[3]);
    pipe.push(&parts[4]);
    h.ready(cx).await;
    assert_eq!(drawn(&h, cx), (BLOCKS, seen));
    assert_eq!(flow(&h, cx, |d| d.flow().anchor()), place);
    assert_eq!(h.found(cx), (BLOCKS / 100, Some(1)));
}

#[gpui_kit::test]
async fn an_article_whose_rest_does_not_come_stays_and_says_so(cx: &mut TestAppContext) {
    let (server, h, pipe, parts) = open_held(cx, &[40]);
    pipe.push(&parts[1]);
    pipe.close();
    h.until(cx, "the end of the stream", |w, _| {
        matches!(w.active().load_state(), LoadState::Failed { .. })
    })
    .await;
    assert_eq!(drawn(&h, cx).0, 40);
    let state = h.update(cx, |w, _| w.active().load_state());
    assert!(
        matches!(
            state,
            LoadState::Failed {
                error: TabError::Cut(_),
                last_good: true,
                ..
            }
        ),
        "{state:?}"
    );
    let says = h.frame(cx, |w, _| w.find("strip").label().map(str::to_owned));
    assert_eq!(
        says.as_deref(),
        Some("Only the first part of this page came.")
    );
    let label = h.frame(cx, |w, _| w.find("security").label().map(str::to_owned));
    assert_eq!(label.as_deref(), Some("Not complete"));
    // It is loaded again when the user says so.
    server.answer("/long", scripted::Answer::frames(&parts.concat()));
    h.frame(cx, |w, cx| w.click("strip-again", cx));
    h.ready(cx).await;
    assert_eq!(drawn(&h, cx).0, BLOCKS);
}

#[gpui_kit::test]
async fn going_back_to_an_article_waits_for_the_place_it_was_left_at(cx: &mut TestAppContext) {
    use rweb::doc::InlineSpan;
    use rweb_runtime::limits::MemoryLimits;
    let server = scripted::Server::default();
    // No page but the one shown is kept: going back loads it again.
    let limits = RuntimeLimits::DEFAULT.with_memory(MemoryLimits::new(1, 64 << 20));
    let h = open_limited(cx, Rc::new(server.clone()), limits);
    let mut doc = article();
    doc.blocks[0] = DocBlock::paragraph([InlineSpan::link("/b", "The next article")]);
    let parts = scripted::content_parts("/long", &doc, &[40, 700]);
    server.answer("/long", scripted::Answer::frames(&parts.concat()));
    go(&h, cx, "/long");
    h.ready(cx).await;
    let reads_on = |cx: &mut TestAppContext| {
        h.frame(cx, |_, _| ());
        let top = rweb_flow::fenwick::ScrollAlign::Top;
        flow(&h, cx, |d| {
            d.flow_mut().reveal(300, Lu::ZERO, Lu::ZERO, top)
        });
        h.frame(cx, |_, _| ());
    };
    reads_on(cx);
    server.answer("/b", scripted::Answer::frames(&doc_bytes("/b", "B")));
    h.update(cx, |w, cx| w.click_link("/b", cx));
    h.ready(cx).await;
    assert_eq!(h.document_title(cx), "B");

    for goes_on in [None, Some("scrolls"), Some("goes to a link")] {
        let (answer, pipe) = scripted::Answer::fed();
        server.answer("/long", answer);
        h.update(cx, |w, cx| w.back(cx));
        pipe.push(&parts[0]);
        pipe.push(&parts[1]);
        arrived(&h, cx, 40).await;
        assert_eq!(flow(&h, cx, |d| d.flow().anchor().block), 0, "not there");
        match goes_on {
            Some("scrolls") => flow(&h, cx, |d| d.flow_mut().scroll_by(Lu::whole_px(300))),
            Some(_) => {
                // It is in view, so nothing scrolls for it.
                h.press(cx, "tab", 1);
                let at = flow(&h, cx, |d| d.keyboard_link_target().map(str::to_owned));
                assert_eq!(at.as_deref(), Some("/b"));
            }
            None => {}
        }
        h.frame(cx, |_, _| ());
        let place = flow(&h, cx, |d| d.flow().anchor().block);
        for part in &parts[2..] {
            pipe.push(part);
        }
        h.ready(cx).await;
        h.frame(cx, |_, _| ());
        // Where it was left, unless the user is somewhere by now.
        let want = if goes_on.is_some() { place } else { 300 };
        assert_eq!(
            flow(&h, cx, |d| d.flow().anchor().block),
            want,
            "{goes_on:?}"
        );
        if goes_on != Some("goes to a link") {
            reads_on(cx);
            server.answer("/b", scripted::Answer::frames(&doc_bytes("/b", "B")));
            h.update(cx, |w, cx| w.forward(cx));
            h.until(cx, "the other page", |w, cx| {
                w.document_view()
                    .is_some_and(|d| d.read(cx).document().title.as_deref() == Some("B"))
            })
            .await;
            h.ready(cx).await;
        }
    }
}

/// Who goes to a match while the place an article was left at has not come yet is there from then on,
/// also where that match was in view already.
#[gpui_kit::test]
async fn the_rest_of_an_article_leaves_the_reader_at_the_match_gone_to(cx: &mut TestAppContext) {
    use rweb_runtime::limits::MemoryLimits;
    let server = scripted::Server::default();
    // No page but the one shown is kept: going back loads it again.
    let limits = RuntimeLimits::DEFAULT.with_memory(MemoryLimits::new(1, 64 << 20));
    let h = open_limited(cx, Rc::new(server.clone()), limits);
    let parts = scripted::content_parts("/long", &article(), &[40]);
    server.answer("/long", scripted::Answer::frames(&parts.concat()));
    go(&h, cx, "/long");
    h.ready(cx).await;
    let top = rweb_flow::fenwick::ScrollAlign::Top;
    flow(&h, cx, |d| {
        d.flow_mut().reveal(1500, Lu::ZERO, Lu::ZERO, top)
    });
    drawn(&h, cx);
    server.answer("/b", scripted::Answer::frames(&doc_bytes("/b", "B")));
    h.update(cx, |w, cx| w.click_link("/b", cx));
    h.ready(cx).await;
    let (answer, pipe) = scripted::Answer::fed();
    server.answer("/long", answer);
    h.update(cx, |w, cx| w.back(cx));
    pipe.push(&parts[0]);
    pipe.push(&parts[1]);
    arrived(&h, cx, 40).await;
    h.press(cx, "secondary-f", 1);
    h.types(cx, "box 2:");
    assert_eq!(h.found(cx), (1, Some(0)));
    let seen = drawn(&h, cx).1;
    assert!(seen.contains(&2));
    for part in &parts[2..] {
        pipe.push(part);
    }
    h.ready(cx).await;
    assert_eq!(h.found(cx), (1, Some(0)));
    assert_eq!(drawn(&h, cx).1, seen);
}
