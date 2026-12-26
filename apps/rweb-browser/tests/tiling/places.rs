//! Where a page is scrolled to that was left in an earlier run of the browser, or gone back to: it is there
//! again, whatever comes late (the size of the window, the rest of a document, the content of a page), and
//! it is kept as it was until the user is somewhere else.

use rweb::doc::{DocBlock, Document};
use rweb_browser::window_file::WRITE_AFTER;
use rweb_flow::fenwick::ScrollAnchor;
use rweb_flow::units::Lu;

use super::bar::resize;
use super::closed::place_of;
use super::focus::read_on;
use super::session::*;
use super::*;

/// Paragraphs of many lines, so that how wide a page is says where in one of them a line is.
fn paragraphs() -> Document {
    let words = " every step of the way is written down here, one after the other".repeat(30);
    (0..40).fold(Document::new().title("The long way"), |doc, n| {
        doc.block(DocBlock::text(format!("Paragraph {n}:{words}.")))
    })
}

/// Answers `path` once with these.
fn has_paragraphs(on: &Computer, path: &str) {
    let parts = scripted::content_parts(path, &paragraphs(), &[]);
    on.answers(path, scripted::Answer::frames(&parts.concat()));
}

/// Scrolls the document of `tab` by `by` pixels.
fn scroll(h: &Harness, cx: &mut TestAppContext, tab: TabKey, by: i64) {
    let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
    view.update(cx, |d, cx| d.scroll_by(Lu::whole_px(by), cx));
    drawn(h, cx);
}

/// The same but for what is lost where a share of a height is rounded.
#[track_caller]
fn is_near(now: ScrollAnchor, was: ScrollAnchor) {
    let off = (now.offset - was.offset).0.abs();
    assert!(now.block == was.block && off <= 2, "{now:?}, not {was:?}");
}

/// The system may say how large a window is only once that is open, as it does with one that fills the screen.
#[gpui_kit::test]
async fn a_place_is_the_same_over_any_number_of_starts_in_a_window_that_grows(
    test: &mut TestAppContext,
) {
    let (small, large) = ((1000., 700.), (1400., 900.));
    let left = one_desk(&[tab_at("/read", 0), tab_at("/beside", 0)], 2);
    let mut on = Computer::new(Folder::new("grows").with(&left));
    on.size = large;
    let pages = |on: &Computer| {
        has_paragraphs(on, "/read");
        on.has_long("/beside");
    };
    pages(&on);
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let [read, _] = all_tabs(&h, cx)[..] else {
        panic!()
    };
    comes(&h, cx, read).await;
    scroll(&h, cx, read, 4_400);
    let was = place_of(&h, cx, read);
    assert!(was.block > 3 && was.offset > Lu::whole_px(150), "{was:?}");
    quit(now, h);
    assert_eq!(kept_place(&on, 0, 0), Some(was));

    // It is large before the page came, or after that, or not at all.
    on.size = small;
    for grows in [Some(false), Some(true), None, Some(true), Some(true)] {
        pages(&on);
        let (mut now, h) = on.start(test);
        let cx = &mut now;
        let [read, _] = all_tabs(&h, cx)[..] else {
            panic!()
        };
        if grows == Some(false) {
            resize(&h, cx, large.0, large.1);
        }
        comes(&h, cx, read).await;
        settle(&h, cx);
        if grows == Some(true) {
            assert_eq!(place_of(&h, cx, read), was, "as many pixels down");
            // On the way it may have any size.
            for size in [(1100., 700.), (1390., 900.), large] {
                resize(&h, cx, size.0, size.1);
            }
        }
        assert_eq!(place_of(&h, cx, read), was, "{grows:?}");
        pass(cx, WRITE_AFTER);
        assert_eq!(kept_place(&on, 0, 0), Some(was), "{grows:?}");
        quit(now, h);
        assert_eq!(kept_place(&on, 0, 0), Some(was), "{grows:?}");
    }

    // In a window that is wider than it was then the place can be past the end of its paragraph. The line
    // that is found is another one then, and what is kept is still the place.
    for by in ["scrolls", "has it wider", "has it wider at once"] {
        let far = tab_at("/read", 5).replace("320", &Lu::whole_px(900).0.to_string());
        on.folder.write(&one_desk(&[far, tab_at("/beside", 0)], 2));
        let kept = at(5, 900);
        on.size = large;
        pages(&on);
        let (mut now, h) = on.run(test);
        let cx = &mut now;
        let [read, beside] = all_tabs(&h, cx)[..] else {
            panic!()
        };
        comes(&h, cx, read).await;
        assert_eq!(place_of(&h, cx, read).block, 6);
        pass(cx, WRITE_AFTER);
        assert_eq!(kept_place(&on, 0, 0), Some(kept));
        if by == "has it wider at once" {
            // They read what they have there.
            stage(&h, cx, StageMove::Close(beside));
            pass(cx, WRITE_AFTER);
            let now_at = place_of(&h, cx, read);
            assert_eq!(now_at.block, 6);
            assert_eq!(kept_place(&on, 0, 0), Some(now_at));
            quit(now, h);
            continue;
        }
        resize(&h, cx, 760., 700.);
        assert_eq!(place_of(&h, cx, read), kept, "it has as many lines again");
        // From then on it is where the user has it: the line that is read stays.
        match by {
            "scrolls" => {
                scroll(&h, cx, read, -30);
                let now = place_of(&h, cx, read);
                assert_eq!(now, at(5, 870));
                resize(&h, cx, 1000., 700.);
                assert_ne!(place_of(&h, cx, read), now);
                resize(&h, cx, 760., 700.);
                is_near(place_of(&h, cx, read), now);
            }
            _ => {
                stage(&h, cx, StageMove::Close(beside));
                let alone = place_of(&h, cx, read);
                assert!(
                    alone.block == 5 && alone.offset < Lu::whole_px(600),
                    "{alone:?}"
                );
                resize(&h, cx, 761., 700.);
                is_near(place_of(&h, cx, read), alone);
            }
        }
        let now_at = place_of(&h, cx, read);
        quit(now, h);
        assert_eq!(kept_place(&on, 0, 0), Some(now_at), "{by}");
    }
}

/// The size of the text is the tab's, over any number of starts, and a place is one at the size it was left at.
#[gpui_kit::test]
async fn a_page_with_larger_text_is_as_large_again_and_where_it_was_left(
    test: &mut TestAppContext,
) {
    let (small, large) = ((1000., 700.), (1400., 900.));
    let left = one_desk(&[tab_at("/read", 0), tab_at("/beside", 0)], 2);
    let mut on = Computer::new(Folder::new("larger").with(&left));
    on.size = large;
    let pages = |on: &Computer| {
        on.has_long("/read");
        on.has_page("/rows", CapabilityMask::EMPTY);
    };
    let percent_of = |h: &Harness, cx: &mut TestAppContext, tab: TabKey| {
        h.update(cx, |w, _| w.text_size(tab).percent())
    };
    pages(&on);
    on.has_long("/beside");
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let [read, beside] = all_tabs(&h, cx)[..] else {
        panic!()
    };
    comes(&h, cx, read).await;
    // The document at a size, then further on, and the interactive page beside it at another.
    larger::set(&h, cx, read, 150);
    scroll(&h, cx, read, 7_400);
    stage(&h, cx, StageMove::Focus(beside));
    visit(&h, cx, "/rows").await;
    larger::set(&h, cx, beside, 67);
    read_on(&h, cx, beside, 9_000.);
    for _ in 0..5 {
        settle(&h, cx);
    }
    let was = [read, beside].map(|tab| place_of(&h, cx, tab));
    assert!(was[0].block > 100 && was[1].block > 100, "{was:?}");
    let first = larger::first_block(&h, cx, read);
    quit(now, h);
    let kept = |on: &Computer| [0, 1].map(|n| kept_place(on, 0, n).unwrap());
    assert_eq!(kept(&on), was);

    on.size = small;
    for grows in [true, false, true] {
        pages(&on);
        let (mut now, h) = on.start(test);
        let cx = &mut now;
        let [read, beside] = all_tabs(&h, cx)[..] else {
            panic!()
        };
        if !grows {
            resize(&h, cx, large.0, large.1);
        }
        for (tab, percent) in [(read, 150), (beside, 67)] {
            comes(&h, cx, tab).await;
            assert_eq!(percent_of(&h, cx, tab), percent);
        }
        assert_eq!(larger::measures(&h, cx, read), larger::large(150));
        if grows {
            resize(&h, cx, large.0, large.1);
        }
        for _ in 0..5 {
            settle(&h, cx);
        }
        assert_eq!([read, beside].map(|tab| place_of(&h, cx, tab)), was);
        assert_eq!(larger::first_block(&h, cx, read), first, "the same line");
        quit(now, h);
        assert_eq!(kept(&on), was, "{grows}");
    }

    // The tab gets another size. What is behind its page was left at the one before, and has its line still.
    pages(&on);
    on.size = large;
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let [read, _] = all_tabs(&h, cx)[..] else {
        panic!()
    };
    comes(&h, cx, read).await;
    stage(&h, cx, StageMove::Focus(read));
    on.has_long("/next");
    visit(&h, cx, "/next").await;
    larger::set(&h, cx, read, 80);
    quit(now, h);
    assert!(on.folder.text().unwrap().contains(r#""text_size":80"#));
    on.has_long("/next");
    on.has_page("/rows", CapabilityMask::EMPTY);
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let read = active(&h, cx);
    comes(&h, cx, read).await;
    on.has_long("/read");
    h.press(cx, "secondary-[", 1);
    comes(&h, cx, read).await;
    settle(&h, cx);
    assert_eq!(percent_of(&h, cx, read), 80);
    let view = larger::view_of(&h, cx, read);
    let below = view.read_with(cx, |d, _| larger::below(d, first.0));
    assert_eq!(below, first.1, "where that line was");
    quit(now, h);
}

/// The place is awaited until as much is below it as the view is high.
#[gpui_kit::test]
async fn a_document_that_comes_in_parts_ends_where_it_was_left(test: &mut TestAppContext) {
    let doc = (0..300).fold(Document::new(), |doc, n| {
        doc.block(DocBlock::text(format!("Paragraph {n}.")))
    });
    let left = one_desk(&[tab_at("/read", 40)], 1);
    for part in [35, 40, 41, 42, 45, 60] {
        let on = Computer::new(Folder::new(&format!("parts-{part}")).with(&left));
        for ends in [
            None,
            Some("the browser quits"),
            Some("the user scrolls"),
            Some("a square comes beside it"),
        ] {
            on.folder.write(&left);
            let (answer, body) = scripted::Answer::fed();
            on.answers("/read", answer);
            let (mut now, h) = on.run(test);
            let cx = &mut now;
            let read = active(&h, cx);
            let parts = scripted::content_parts("/read", &doc, &[20, part, part + 2]);
            let arrived = async |cx: &mut TestAppContext, blocks: usize| {
                h.until(cx, "a part of it", |w, cx| {
                    let view = w.document_of(read);
                    view.is_some_and(|d| d.read(cx).flow().block_count() == blocks)
                })
                .await;
                drawn(&h, cx);
                h.update(cx, |w, cx| {
                    let flow = w.document_of(read).unwrap().read(cx).flow();
                    (flow.anchor(), flow.visible_blocks())
                })
            };
            body.push(&parts[0]);
            body.push(&parts[1]);
            // Nothing jumps before it is there.
            assert_eq!(arrived(cx, 20).await.0, at(0, 0));
            let mut before = 0;
            for (part, blocks) in parts[2..].iter().zip([part, part + 2]) {
                body.push(part);
                let (now, seen) = arrived(cx, blocks).await;
                match blocks {
                    ..=40 => assert_eq!(now, at(0, 0), "not there yet"),
                    // It is in view, and the text goes one way.
                    _ => assert!(seen.contains(&40) && now.block >= before, "{seen:?}"),
                }
                before = now.block;
                pass(cx, WRITE_AFTER);
                assert_eq!(kept_place(&on, 0, 0), Some(at(40, 5)), "{part:?}");
            }
            if ends == Some("the browser quits") {
                quit(now, h);
                assert_eq!(kept_place(&on, 0, 0), Some(at(40, 5)));
                continue;
            }
            let mut want = at(40, 5);
            match ends {
                Some("the user scrolls") => {
                    scroll(&h, cx, read, if before == 0 { 30 } else { -30 });
                    want = place_of(&h, cx, read);
                }
                // It is as far from its place as before.
                Some(_) => stage(&h, cx, StageMove::Open { beside: None }),
                None => {}
            }
            for part in &parts[4..] {
                body.push(part);
            }
            body.close();
            comes(&h, cx, read).await;
            assert_eq!(place_of(&h, cx, read), want, "{part}, {ends:?}");
            quit(now, h);
            assert_eq!(kept_place(&on, 0, 0), Some(want), "{part}, {ends:?}");
        }
    }
}

/// So it is for a page that the user goes back to, also one that they leave before all of it is there.
#[gpui_kit::test]
async fn a_document_gone_back_to_ends_where_it_was_left(test: &mut TestAppContext) {
    let pages = [("/read", 40), ("/next", 0)].map(|(path, block)| {
        format!(r#"{{"address":"{SITE}{path}","block":{block},"offset":320}}"#)
    });
    let left = format!(r#"{{"at":1,"pages":[{}]}}"#, pages.join(","));
    let on = Computer::new(Folder::new("back").with(&one_desk(&[left], 1)));
    on.has_long("/next");
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let tab = active(&h, cx);
    comes(&h, cx, tab).await;
    let lines = (0..300).map(|n| DocBlock::text(format!("Paragraph {n}.")));
    let doc = lines.fold(Document::new(), Document::block);
    let parts = scripted::content_parts("/read", &doc, &[42]);
    for leaves in [true, false] {
        let (answer, body) = scripted::Answer::fed();
        on.answers("/read", answer);
        h.press(cx, "secondary-[", 1);
        body.push(&parts[0]);
        body.push(&parts[1]);
        h.until(cx, "a part of it", |w, cx| {
            let view = w.document_of(tab);
            view.is_some_and(|d| d.read(cx).flow().block_count() == 42)
        })
        .await;
        drawn(&h, cx);
        assert!((20..40).contains(&place_of(&h, cx, tab).block));
        if leaves {
            on.has_long("/next");
            h.press(cx, "secondary-]", 1);
            comes(&h, cx, tab).await;
            continue;
        }
        for part in &parts[2..] {
            body.push(part);
        }
        body.close();
        comes(&h, cx, tab).await;
        assert_eq!(place_of(&h, cx, tab), at(40, 5));
    }
    quit(now, h);
}

/// A page with fields, which had more to it.
#[gpui_kit::test]
async fn an_interactive_page_that_is_filled_in_stays_where_it_is(test: &mut TestAppContext) {
    use rweb_view::Action;
    let left = one_desk(&[tab_at("/draft", 0).replace("320", "99999999")], 1);
    let on = Computer::new(Folder::new("filled").with(&left));
    for what in ["types", "chooses", "finds"] {
        on.folder.write(&left);
        on.has_page("/draft", CapabilityMask::EMPTY);
        let (mut now, h) = on.run(test);
        let cx = &mut now;
        let tab = active(&h, cx);
        comes(&h, cx, tab).await;
        settle(&h, cx);
        // The focus is nothing yet, for the browser gives it too.
        let [draft, size] = ["draft", "size"].map(|id| {
            h.update(cx, |w, _| {
                let page = w.tabs().tab(tab).unwrap().guest_page().expect("it runs");
                let tree = page.tree();
                let mut nodes = tree.walk();
                let node = nodes.find(|(_, n, _)| n.props().key() == Some(id));
                node.expect("a field").0
            })
        });
        click(&h, cx, tab, "draft");
        h.update(cx, |w, cx| w.act_page(tab, Action::Focus(size), cx));
        h.update(cx, |w, cx| w.act_page(tab, Action::Focus(draft), cx));
        drawn(&h, cx);
        assert_eq!(place_of(&h, cx, tab).offset, Lu(99_999_999));
        match what {
            "types" => h.types(cx, "x"),
            // What is found is in view already.
            "finds" => {
                h.press(cx, "secondary-f", 1);
                h.types(cx, "Upper");
                pass(cx, TYPING_RESTS);
                h.press(cx, "enter", 1);
                settle(&h, cx);
                let found = h.update(cx, |w, _| w.tabs().found_in(tab));
                assert_eq!(found.map(|found| found.matches), Some(1));
            }
            _ => {
                let value = "l".to_owned();
                let chooses = Action::Choose { node: size, value };
                h.update(cx, |w, cx| w.act_page(tab, chooses, cx));
            }
        }
        drawn(&h, cx);
        assert_eq!(place_of(&h, cx, tab), at(0, 0), "{what}");
        quit(now, h);
        assert_eq!(kept_place(&on, 0, 0), Some(at(0, 0)), "{what}");
    }
}

/// A page that has less to it than when it was left, and is held to a place that is not there.
#[gpui_kit::test]
async fn the_next_page_begins_at_its_top_whatever_the_one_before_was_held_to(
    test: &mut TestAppContext,
) {
    let on = Computer::new(Folder::new("next").with(&one_desk(&[tab_at("/short", 200)], 1)));
    // Both begin with the same words, as pages of one site do.
    let page = |lines: usize| {
        let lines = (0..lines).map(|n| DocBlock::text(format!("Paragraph {n}.")));
        lines.fold(Document::new(), Document::block)
    };
    let has = |path: &str, lines: usize| {
        let parts = scripted::content_parts(path, &page(lines), &[]);
        on.answers(path, scripted::Answer::frames(&parts.concat()));
    };
    has("/short", 3);
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let tab = active(&h, cx);
    comes(&h, cx, tab).await;
    pass(cx, WRITE_AFTER);
    assert_eq!(kept_place(&on, 0, 0), Some(at(200, 5)));
    has("/long", 300);
    visit(&h, cx, "/long").await;
    settle(&h, cx);
    assert_eq!(place_of(&h, cx, tab), at(0, 0));
    quit(now, h);
}

/// What the user does with a part of a document has it stay where that is.
#[gpui_kit::test]
async fn a_document_goes_nowhere_under_the_hand_of_the_user(test: &mut TestAppContext) {
    use rweb::doc::InlineSpan;
    let doc = (0..300).fold(Document::new(), |doc, n| {
        let link = InlineSpan::link(format!("/{n}"), format!("Paragraph {n}."));
        doc.block(DocBlock::paragraph([link]))
    });
    let left = one_desk(&[tab_at("/read", 40)], 1);
    for what in ["goes to a link", "presses in it", "goes to a match"] {
        let on = Computer::new(Folder::new("hand").with(&left));
        let (answer, body) = scripted::Answer::fed();
        on.answers("/read", answer);
        let (mut now, h) = on.run(test);
        let cx = &mut now;
        let read = active(&h, cx);
        let parts = scripted::content_parts("/read", &doc, &[45]);
        body.push(&parts[0]);
        body.push(&parts[1]);
        h.until(cx, "a part of it", |w, cx| {
            let view = w.document_of(read);
            view.is_some_and(|d| d.read(cx).flow().block_count() == 45)
        })
        .await;
        drawn(&h, cx);
        let was = place_of(&h, cx, read);
        assert!(was.block > 20 && was.block < 40, "{was:?}");
        match what {
            "goes to a link" => h.press(cx, "tab", 1),
            "presses in it" => {
                let page = in_square(&h, cx, read, |s, _| s.find("page").bounds());
                mouse(&h, cx, page.center(), MouseButton::Left, true);
            }
            _ => {
                h.press(cx, "secondary-f", 1);
                h.types(cx, "paragraph 43");
                h.press(cx, "enter", 1);
            }
        }
        drawn(&h, cx);
        let was = place_of(&h, cx, read);
        for part in &parts[2..] {
            body.push(part);
        }
        body.close();
        comes(&h, cx, read).await;
        assert_eq!(place_of(&h, cx, read), was, "{what}");
        quit(now, h);
    }
}

#[gpui_kit::test]
async fn an_interactive_page_is_in_the_row_it_was_left_in(test: &mut TestAppContext) {
    let left = one_desk(&["{}".to_owned()], 1);
    let on = Computer::new(Folder::new("row").with(&left));
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    leave_composer(&h, cx);
    on.has_page("/rows", CapabilityMask::EMPTY);
    let tab = visit(&h, cx, "/rows").await;
    // Far down in a row that is higher than its list says.
    let height = |h: &Harness, cx: &mut TestAppContext, row: usize| {
        let row = gpui_kit::SharedString::from(format!("row-{row}"));
        in_square(h, cx, tab, move |s, _| {
            Some(s.try_find(row)?.bounds().size.height)
        })
    };
    read_on(&h, cx, tab, 30_000.);
    for _ in 0..5 {
        settle(&h, cx);
    }
    let at = place_of(&h, cx, tab);
    let row = (at.block + 1..).find(|block| block % 3 == 0).unwrap();
    let high = height(&h, cx, row - 1).expect("it is drawn");
    assert!(high > px(60.), "{high:?}");
    // To the top of that row, and into it.
    while place_of(&h, cx, tab).block < row {
        read_on(&h, cx, tab, 5.);
    }
    let into = place_of(&h, cx, tab).offset;
    read_on(&h, cx, tab, 52. - into.to_px());
    let was = place_of(&h, cx, tab);
    assert_eq!((was.block, was.offset.floor_px()), (row, 52));
    quit(now, h);
    for _ in 0..3 {
        assert_eq!(kept_place(&on, 0, 0), Some(was));
        on.has_page("/rows", CapabilityMask::EMPTY);
        let (mut now, h) = on.run(test);
        let cx = &mut now;
        let tab = active(&h, cx);
        comes(&h, cx, tab).await;
        h.until(cx, "its row", |w, _| {
            let page = w.tabs().tab(tab).unwrap().guest_page().expect("it runs");
            let tree = page.tree();
            let mut nodes = tree.walk();
            nodes.any(|(_, n, _)| n.props().row_index() == Some(row as u32 - 1))
        })
        .await;
        settle(&h, cx);
        let row = gpui_kit::SharedString::from(format!("row-{}", row - 1));
        let (page, row) = in_square(&h, cx, tab, |s, _| {
            (s.find("page").bounds(), s.find(row).bounds())
        });
        let down = f32::from(page.top() - row.top());
        assert!((down - was.offset.to_px()).abs() <= 1., "{down} pixels");
        pass(cx, WRITE_AFTER);
        quit(now, h);
    }
    assert_eq!(kept_place(&on, 0, 0), Some(was));
}

#[gpui_kit::test]
async fn an_interactive_page_that_is_shorter_now_waits_until_the_user_does_something(
    test: &mut TestAppContext,
) {
    let far = format!(r#"{{"pages":[{{"address":"{SITE}/closed","block":0,"offset":99999999}}]}}"#);
    let left = one_desk(&[far], 1);
    let kept = ScrollAnchor {
        block: 0,
        offset: Lu(99_999_999),
    };
    let on = Computer::new(Folder::new("shorter").with(&left));
    for what in ["nothing", "opens the list", "scrolls"] {
        on.folder.write(&left);
        on.has_page("/closed", CapabilityMask::EMPTY);
        let (mut now, h) = on.run(test);
        let cx = &mut now;
        let tab = active(&h, cx);
        comes(&h, cx, tab).await;
        for _ in 0..3 {
            settle(&h, cx);
        }
        assert_eq!(place_of(&h, cx, tab), kept);
        match what {
            "opens the list" => h.press(cx, "o", 1),
            "scrolls" => h.press(cx, "up", 1),
            _ => {}
        }
        for _ in 0..3 {
            settle(&h, cx);
        }
        pass(cx, WRITE_AFTER);
        let now_at = place_of(&h, cx, tab);
        match what {
            "nothing" => assert_eq!(now_at, kept),
            // It is among the first rows, though there is as much now as it was left at.
            "opens the list" => assert!((1..100).contains(&now_at.block), "{now_at:?}"),
            _ => assert!(now_at.block == 0 && now_at.offset < Lu::whole_px(3_000)),
        }
        quit(now, h);
        assert_eq!(kept_place(&on, 0, 0), Some(now_at), "{what}");
    }
}

/// The page came as far as a part of it, which is not whole: to load it again is to go on waiting for the rest.
#[gpui_kit::test]
async fn a_page_that_came_in_part_is_loaded_again_where_it_was_left(test: &mut TestAppContext) {
    let left = one_desk(&[tab_at("/read", 40)], 1);
    let lines = (0..300).map(|n| DocBlock::text(format!("Paragraph {n}.")));
    let doc = lines.fold(Document::new(), Document::block);
    let parts = scripted::content_parts("/read", &doc, &[20]);
    let on = Computer::new(Folder::new("cut").with(&left));
    let (answer, body) = scripted::Answer::fed();
    on.answers("/read", answer);
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    let read = active(&h, cx);
    body.push(&parts[0]);
    body.push(&parts[1]);
    body.close();
    for _ in 0..2 {
        h.until(cx, "the end of it", |w, _| {
            matches!(w.active().load_state(), LoadState::Failed { .. })
        })
        .await;
        drawn(&h, cx);
        pass(cx, WRITE_AFTER);
        assert_eq!(kept_place(&on, 0, 0), Some(at(40, 5)));
        // And once more in the same way.
        let (answer, body) = scripted::Answer::fed();
        on.answers("/read", answer);
        h.press(cx, "secondary-r", 1);
        body.push(&parts[0]);
        body.push(&parts[1]);
        body.close();
    }
    h.until(cx, "the end of it", |w, _| {
        matches!(w.active().load_state(), LoadState::Failed { .. })
    })
    .await;
    on.answers("/read", scripted::Answer::frames(&parts.concat()));
    h.press(cx, "secondary-r", 1);
    comes(&h, cx, read).await;
    assert_eq!(place_of(&h, cx, read), at(40, 5));
    // Whole, it is loaded again from its top, as ever.
    on.answers("/read", scripted::Answer::frames(&parts.concat()));
    h.press(cx, "secondary-r", 1);
    comes(&h, cx, read).await;
    assert_eq!(place_of(&h, cx, read), at(0, 0));
    quit(now, h);
}

/// The window gets another width: whether the user scrolled to the line they read or went back to it, that
/// stays at the top.
#[gpui_kit::test]
async fn a_document_gone_back_to_keeps_its_line_in_another_width(test: &mut TestAppContext) {
    let on = Computer::new(Folder::new("wider").with(&one_desk(&["{}".to_owned()], 1)));
    let mut lines = Vec::new();
    for goes_back in [false, true] {
        on.folder.write(&one_desk(&["{}".to_owned()], 1));
        let (mut now, h) = on.run(test);
        let cx = &mut now;
        leave_composer(&h, cx);
        has_paragraphs(&on, "/read");
        let read = visit(&h, cx, "/read").await;
        scroll(&h, cx, read, 4_400);
        let was = place_of(&h, cx, read);
        assert!(was.offset > Lu::whole_px(150), "{was:?}");
        if goes_back {
            on.has_long("/next");
            visit(&h, cx, "/next").await;
            h.press(cx, "secondary-[", 1);
            comes(&h, cx, read).await;
            assert_eq!(place_of(&h, cx, read), was);
        }
        for width in [700., 1300., 560.] {
            resize(&h, cx, width, 700.);
            lines.push(place_of(&h, cx, read));
        }
        quit(now, h);
    }
    let (scrolled, back) = lines.split_at(3);
    for (back, scrolled) in back.iter().zip(scrolled) {
        is_near(*back, *scrolled);
    }
}

/// `lines` paragraphs, each of one line.
fn lines(lines: usize) -> Document {
    let text = |n| DocBlock::text(format!("Paragraph {n}."));
    Document::new().blocks((0..lines).map(text))
}

/// How far below the top of its view block `block` of the document in `tab` begins.
fn below(h: &Harness, cx: &mut TestAppContext, tab: TabKey, block: usize) -> Lu {
    larger::view_of(h, cx, tab).read_with(cx, |d, _| larger::below(d, block))
}

/// A tab comes back at one size, and was left at a place of another, or gets another while it waits: the line
/// that was read is where it was, once there is enough below it.
#[gpui_kit::test]
async fn a_document_that_comes_in_parts_ends_at_its_line_at_another_size(
    test: &mut TestAppContext,
) {
    let parts = scripted::content_parts("/read", &lines(300), &[42]);
    let mut there = None;
    for (n, (size, steps, is_cut)) in [
        (100, &[][..], false),
        (150, &[], false),
        (67, &[], false),
        (100, &[110], false),
        (150, &[175, 100, 125], false),
        (100, &[110, 100], false),
        (150, &[], true),
        (100, &[110], true),
    ]
    .into_iter()
    .enumerate()
    {
        let what = format!("{size} {steps:?} {is_cut}");
        let tab = tab_at("/read", 40).replacen('{', &format!(r#"{{"text_size":{size},"#), 1);
        let on = Computer::new(Folder::new(&format!("sized-{n}")).with(&one_desk(&[tab], 1)));
        let (answer, body) = scripted::Answer::fed();
        on.answers("/read", answer);
        let (mut now, h) = on.run(test);
        let cx = &mut now;
        let read = active(&h, cx);
        body.push(&parts[0]);
        body.push(&parts[1]);
        h.until(cx, "a part of it", |w, cx| {
            let view = w.document_of(read);
            view.is_some_and(|d| d.read(cx).flow().block_count() == 42)
        })
        .await;
        drawn(&h, cx);
        for percent in steps {
            larger::set(&h, cx, read, *percent);
        }
        pass(cx, WRITE_AFTER);
        assert_eq!(kept_place(&on, 0, 0), Some(at(40, 5)), "{what}");
        if is_cut {
            // It ends there, and is loaded again.
            body.close();
            h.until(cx, "the end of it", |w, _| {
                matches!(w.active().load_state(), LoadState::Failed { .. })
            })
            .await;
            drawn(&h, cx);
            on.answers("/read", scripted::Answer::frames(&parts.concat()));
            h.press(cx, "secondary-r", 1);
        } else {
            for part in &parts[2..] {
                body.push(part);
            }
            body.close();
        }
        comes(&h, cx, read).await;
        settle(&h, cx);
        // The first line that is not cut there.
        let y = below(&h, cx, read, 41);
        assert_eq!(y, *there.get_or_insert(y), "{what}");
        // It is the place itself at the size that is of.
        larger::set(&h, cx, read, 100);
        let view = larger::view_of(&h, cx, read);
        let anchor = view.read_with(cx, |d, _| d.flow().anchor());
        assert_eq!(anchor, at(40, 5), "{what}");
        quit(now, h);
        assert_eq!(kept_place(&on, 0, 0), Some(at(40, 5)), "{what}");
    }
}

/// The window gets its real width only once it is open, and the place is of another size than the tab has.
#[gpui_kit::test]
async fn a_place_of_another_size_is_the_same_in_a_window_that_grows(test: &mut TestAppContext) {
    let mut seen = Vec::new();
    for grows in [false, true] {
        let read = tab_at("/read", 8).replace("320", &Lu::whole_px(150).0.to_string());
        let read = read.replacen('{', r#"{"text_size":125,"#, 1);
        let left = one_desk(&[read, tab_at("/beside", 0)], 2);
        let folder = Folder::new(if grows { "grows-larger" } else { "wide-larger" });
        let mut on = Computer::new(folder.with(&left));
        on.size = if grows { (1000., 700.) } else { (1400., 900.) };
        has_paragraphs(&on, "/read");
        on.has_long("/beside");
        let (mut now, h) = on.run(test);
        let cx = &mut now;
        let tab = active(&h, cx);
        comes(&h, cx, tab).await;
        settle(&h, cx);
        resize(&h, cx, 1400., 900.);
        settle(&h, cx);
        seen.push(below(&h, cx, tab, 9));
        quit(now, h);
        assert_eq!(kept_place(&on, 0, 0), Some(at(8, 150)));
    }
    assert_eq!(seen[0], seen[1]);
}

/// The next page is no place of the one before, also where that was held at a line while all of it showed.
#[gpui_kit::test]
async fn a_page_at_its_top_stays_there_when_its_text_gets_larger(test: &mut TestAppContext) {
    let on = Computer::new(Folder::new("top").with(&one_desk(&["{}".to_owned()], 1)));
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    leave_composer(&h, cx);
    let has = |path: &str| {
        let parts = scripted::content_parts(path, &lines(30), &[]);
        on.answers(path, scripted::Answer::frames(&parts.concat()));
    };
    has("/short");
    let tab = visit(&h, cx, "/short").await;
    for next in ["/short", "/other"] {
        larger::set(&h, cx, tab, 100);
        scroll(&h, cx, tab, 300);
        assert_ne!(place_of(&h, cx, tab), at(0, 0));
        larger::set(&h, cx, tab, 50);
        has(next);
        if next == "/short" {
            h.press(cx, "secondary-r", 1);
            comes(&h, cx, tab).await;
        } else {
            visit(&h, cx, next).await;
        }
        settle(&h, cx);
        assert_eq!(place_of(&h, cx, tab), at(0, 0), "{next}");
        larger::set(&h, cx, tab, 100);
        assert_eq!(place_of(&h, cx, tab), at(0, 0), "{next}");
    }
    quit(now, h);
}

/// A line that begins elsewhere at another size is found from the letter it began with. From start to start
/// that goes up by what is before that in its line once, and not again each time.
#[gpui_kit::test]
async fn sizes_that_come_back_over_starts_show_the_same_line(test: &mut TestAppContext) {
    let mut on = Computer::new(Folder::new("creeps").with(&one_desk(&["{}".to_owned()], 1)));
    on.size = (700., 600.);
    let (mut now, mut h) = on.run(test);
    leave_composer(&h, &mut now);
    has_paragraphs(&on, "/read");
    let mut tab = visit(&h, &mut now, "/read").await;
    scroll(&h, &mut now, tab, 4_400);
    let mut seen = Vec::new();
    let mut files = Vec::new();
    for percent in [125, 100, 125, 100, 90, 100, 90, 100, 150, 100] {
        larger::set(&h, &mut now, tab, percent);
        quit(now, h);
        files.push(kept_place(&on, 0, 0));
        has_paragraphs(&on, "/read");
        (now, h) = on.run(test);
        tab = active(&h, &mut now);
        comes(&h, &mut now, tab).await;
        settle(&h, &mut now);
        if percent == 100 {
            let view = larger::view_of(&h, &mut now, tab);
            seen.push(view.read_with(&now, |d, _| d.flow().anchor()));
        }
    }
    assert!(seen.iter().all(|at| at == &seen[0]), "{seen:?}");
    assert!(files.iter().all(|at| at == &files[0]), "{files:?}");
    quit(now, h);
}

/// Each word of the page `/late` in `tab` that begins in the page area, and how far below its top.
fn words_in(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Vec<(usize, f32)> {
    in_square(h, cx, tab, |s, _| {
        let area = s.find("page").bounds();
        let page = s.within("page");
        let elements = page.elements();
        let words = elements.iter().filter_map(|e| {
            let Some(gpui_kit::ElementId::Name(name)) = e.path().last() else {
                return None;
            };
            let n = name.strip_prefix("w-")?.parse().ok()?;
            let y = f32::from(e.bounds().top() - area.top());
            (y >= -1. && y < f32::from(area.size.height)).then_some((n, y))
        });
        words.collect()
    })
}

/// How far below the top of the page area word `n` is, where it is in that.
fn word_at(h: &Harness, cx: &mut TestAppContext, tab: TabKey, n: usize) -> Option<f32> {
    let words = words_in(h, cx, tab);
    words.iter().find(|(word, _)| *word == n).map(|(_, y)| *y)
}

/// The rest of the page `/late` comes.
fn all_comes(h: &Harness, cx: &mut TestAppContext) {
    for _ in 0..2 {
        pass(cx, rweb_fixture_guest::LATE);
        settle(h, cx);
    }
}

/// A page is gone back to at another size, and its line is not there at once: the text comes later, or the page
/// ends too soon for it until its text is larger again.
#[gpui_kit::test]
async fn an_interactive_page_goes_on_to_its_line_at_another_size(test: &mut TestAppContext) {
    for (from, to, then) in [(100, 150, 125), (150, 80, 150), (100, 50, 200)] {
        for far in [2_500., 1e6] {
            let what = format!("{from} to {to} at {far}");
            let on =
                Computer::with_clock(Folder::new("line").with(&one_desk(&["{}".to_owned()], 1)));
            let (mut now, h) = on.run(test);
            let cx = &mut now;
            leave_composer(&h, cx);
            on.has_page("/late", CapabilityMask::EMPTY);
            let tab = visit(&h, cx, "/late").await;
            all_comes(&h, cx);
            larger::set(&h, cx, tab, from);
            read_on(&h, cx, tab, far);
            // Not the very end, where it could be at the top at no size.
            read_on(&h, cx, tab, -100.);
            settle(&h, cx);
            let left = place_of(&h, cx, tab);
            let (word, y) = words_in(&h, cx, tab)[0];
            on.has_long("/next");
            visit(&h, cx, "/next").await;
            larger::set(&h, cx, tab, to);
            on.has_page("/late", CapabilityMask::EMPTY);
            h.press(cx, "secondary-[", 1);
            comes(&h, cx, tab).await;
            settle(&h, cx);
            assert_eq!(
                word_at(&h, cx, tab, word),
                None,
                "{what}: it is not there yet"
            );
            // Until it is there the place is the one it was left at, also for who goes away and back again.
            assert_eq!(place_of(&h, cx, tab), left, "{what}");
            on.has_long("/next");
            h.press(cx, "secondary-]", 1);
            comes(&h, cx, tab).await;
            on.has_page("/late", CapabilityMask::EMPTY);
            h.press(cx, "secondary-[", 1);
            comes(&h, cx, tab).await;
            settle(&h, cx);
            assert_eq!(place_of(&h, cx, tab), left, "{what}");
            // Nor does it give that up for one size after another.
            for size in [then, 175, to] {
                larger::set(&h, cx, tab, size);
                settle(&h, cx);
                assert_eq!(place_of(&h, cx, tab), left, "{what} by {size}");
            }
            all_comes(&h, cx);
            let is_there = |cx: &mut TestAppContext| {
                let now = word_at(&h, cx, tab, word);
                now.is_some_and(|now| (now - y).abs() < 1.)
            };
            // Smaller, the page can end too soon for it, and shows its end.
            let is_short = !is_there(cx);
            assert_eq!(place_of(&h, cx, tab) == left, is_short, "{what}");
            assert!(!is_short || word_at(&h, cx, tab, 1_199).is_some(), "{what}");
            assert!(is_short == (to < from) || far < 1e6, "{what}");
            larger::set(&h, cx, tab, then);
            settle(&h, cx);
            assert!(is_there(cx), "{what} and {then}");
            quit(now, h);
        }
    }
}

/// What is at the node of the line it was left at says something else now: that is no line of the reader's.
#[gpui_kit::test]
async fn an_interactive_page_that_is_another_one_now_goes_to_no_line(test: &mut TestAppContext) {
    let on = Computer::new(Folder::new("other").with(&one_desk(&["{}".to_owned()], 1)));
    let (mut now, h) = on.run(test);
    let cx = &mut now;
    leave_composer(&h, cx);
    on.has_page("/rows", CapabilityMask::EMPTY);
    let tab = visit(&h, cx, "/rows").await;
    // The first line in view is that of the button "Open".
    read_on(&h, cx, tab, 10.);
    settle(&h, cx);
    let left = place_of(&h, cx, tab);
    assert_eq!(left, at(0, 10));
    on.has_long("/next");
    visit(&h, cx, "/next").await;
    larger::set(&h, cx, tab, 150);
    // It has another button at that node now.
    let other = fixture::page_stream("/tall", CapabilityMask::EMPTY);
    on.answers("/rows", scripted::Answer::frames(&other));
    h.press(cx, "secondary-[", 1);
    comes(&h, cx, tab).await;
    settle(&h, cx);
    assert_eq!(place_of(&h, cx, tab), left);
    // It is as far down as it was, in the page's own lengths.
    let below_top = |cx: &mut TestAppContext| {
        let button = in_square(&h, cx, tab, |s, _| {
            let page = s.find("page").bounds();
            s.within("page").find("first").bounds().top() - page.top()
        });
        f32::from(button)
    };
    let larger = below_top(cx);
    larger::set(&h, cx, tab, 100);
    let by_itself = below_top(cx);
    assert!(
        (larger - by_itself * 1.5).abs() < 1.,
        "{larger} {by_itself}"
    );
    quit(now, h);
}

/// Who goes to a link with the keyboard reads on from there, though it is in view already.
#[gpui_kit::test]
async fn a_link_the_keyboard_goes_to_is_not_scrolled_away(test: &mut TestAppContext) {
    let far = Lu::whole_px(2_500).0.to_string();
    let left = one_desk(&[tab_at("/late", 0).replace("320", &far)], 1);
    let on = Computer::with_clock(Folder::new("ring").with(&left));
    for tabs in [false, true] {
        on.folder.write(&left);
        on.has_page("/late", CapabilityMask::EMPTY);
        let (mut now, h) = on.run(test);
        let cx = &mut now;
        let tab = active(&h, cx);
        comes(&h, cx, tab).await;
        settle(&h, cx);
        let early = words_in(&h, cx, tab)[0];
        let has_link = |cx: &mut TestAppContext| {
            in_square(&h, cx, tab, |s, _| {
                let page = s.within("page");
                let elements = page.elements();
                elements.iter().any(|e| {
                    let is_word = matches!(e.path().last(), Some(gpui_kit::ElementId::Name(name)) if name.starts_with("w-"));
                    is_word && e.focused() == Some(true)
                })
            })
        };
        if tabs {
            for _ in 0..12 {
                if has_link(cx) {
                    break;
                }
                h.press(cx, "shift-tab", 1);
                settle(&h, cx);
            }
            assert!(has_link(cx));
        }
        let was = words_in(&h, cx, tab)[0];
        assert!(tabs || was == early);
        all_comes(&h, cx);
        assert_eq!(words_in(&h, cx, tab)[0] == was, tabs);
        assert_eq!(place_of(&h, cx, tab).offset == Lu::whole_px(2_500), !tabs);
        quit(now, h);
    }
}
