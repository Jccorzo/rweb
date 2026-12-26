//! The GPUI element in a headless window. Runs with `cargo test --features gpui-test`.

#![cfg(feature = "gpui-test")]

use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Context, Entity, FocusHandle, Focusable as _,
    InputEvent as _, InteractiveElement as _, IntoElement, KeyBinding, KeyDownEvent, LayoutId,
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _,
    Pixels, Point, Render, ScrollDelta, ScrollEvent, Styled as _, TestAppContext, TouchPhase,
    Window, WindowBounds, WindowHandle, WindowOptions, canvas, div, point, px, size,
};
use rweb::doc::{DocBlock, Document, InlineSpan, TableBlock};
use rweb_flow::fenwick::ScrollAnchor;
use rweb_flow::find::FindOptions;
use rweb_flow::flow::{BlockHeight, FindSummary, Painter};
use rweb_flow::gpui::{
    DocumentFlow, DocumentFlowEvent, DragState, LaidText, OpenLink, TextView, TextViews,
    init as bind_keys,
};
use rweb_flow::paragraph::Glyph;
use rweb_flow::selection::{DocPos, Granularity, SelectionRange};
use rweb_flow::testing::article;
use rweb_flow::theme::{Color, Theme};
use rweb_flow::units::{Lu, Rect};

struct Harness {
    view: Entity<DocumentFlow>,
    events: Vec<DocumentFlowEvent>,
    /// How much of the window is around the view.
    around: Pixels,
    /// How many keys the view let go on to what is around it.
    keys: usize,
}

impl Render for Harness {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p(self.around)
            .on_key_down(cx.listener(|h, _, _, _| h.keys += 1))
            .child(self.view.clone())
    }
}

const W: f32 = 800.;
const H: f32 = 600.;

fn open(cx: &mut TestAppContext, doc: Document) -> (WindowHandle<Harness>, Entity<DocumentFlow>) {
    cx.update(bind_keys);
    let handle = cx.open_window(size(px(W), px(H)), |window, cx| {
        let view = cx.new(|cx| DocumentFlow::new(window, cx));
        view.update(cx, |v, cx| {
            v.set_document(doc, cx);
        });
        cx.subscribe(&view, |h: &mut Harness, _, ev: &DocumentFlowEvent, _| {
            h.events.push(ev.clone());
        })
        .detach();
        let focus = view.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        Harness {
            view,
            events: Vec::new(),
            around: px(0.),
            keys: 0,
        }
    });
    let view = cx.read(|cx| handle.read(cx).unwrap().view.clone());
    frame(cx, handle);
    (handle, view)
}

fn any(handle: WindowHandle<Harness>) -> AnyWindowHandle {
    handle.into()
}

fn frame(cx: &mut TestAppContext, handle: WindowHandle<Harness>) {
    cx.update_window(any(handle), |_, window, cx| window.render_frame(cx))
        .unwrap();
}

/// The window point at the middle of `range`'s first rectangle.
fn point_of(
    cx: &mut TestAppContext,
    view: &Entity<DocumentFlow>,
    range: SelectionRange,
) -> Point<Pixels> {
    view.update(cx, |v, _| {
        let f = v.flow_mut();
        let r = f.range_rects(range)[0];
        let x = r.x + f.column_x() + r.w / 2;
        let y = r.y + r.h / 2 - f.scroll_offset();
        point(px(x.to_px()), px(y.to_px()))
    })
}

#[derive(Default)]
struct Recorder(Vec<(Rect, Color)>);

impl Painter for Recorder {
    fn quad(&mut self, rect: Rect, color: Color) {
        self.0.push((rect, color));
    }
    fn glyph(&mut self, _: Lu, _: Lu, _: &Glyph, _: Lu, _: Color) {}
    fn image(&mut self, _: Rect, _: &str) {}
}

#[gpui_kit::test]
fn a_long_document_lays_out_and_paints(cx: &mut TestAppContext) {
    let (_, view) = open(cx, article(25_000));
    view.read_with(cx, |v, _| {
        let f = v.flow();
        let s = f.stats();
        assert!(f.block_count() > 400);
        assert!(s.retained_layouts > 0 && s.retained_layouts < 40, "{s:?}");
        for b in f.visible_blocks() {
            assert_eq!(f.block_height_state(b), Some(BlockHeight::Exact));
        }
        assert!(s.cache.shaped_entries > 0);
    });
}

#[gpui_kit::test]
fn scrolling_far_keeps_the_laid_out_blocks_bounded(cx: &mut TestAppContext) {
    let (handle, view) = open(cx, article(25_000));
    let mut most = 0;
    for _ in 0..150 {
        cx.update_window(any(handle), |_, window, cx| {
            window.dispatch_event(
                ScrollEvent {
                    position: point(px(W / 2.), px(H / 2.)),
                    delta: ScrollDelta::Pixels(point(px(0.), px(-800.))),
                    modifiers: Default::default(),
                    touch_phase: TouchPhase::Moved,
                    ..Default::default()
                }
                .to_platform_input(),
                cx,
            );
            window.render_frame(cx);
        })
        .unwrap();
        most = most.max(view.read_with(cx, |v, _| v.flow().stats().retained_layouts));
    }
    view.read_with(cx, |v, _| {
        let f = v.flow();
        assert!(
            f.scroll_offset() > Lu::whole_px(50_000),
            "{:?}",
            f.scroll_offset()
        );
        assert_eq!(
            f.scroll_offset(),
            f.virtualizer().max_scroll(),
            "at the end"
        );
        assert!(most < 40, "{most} layouts retained");
    });
}

#[gpui_kit::test]
fn a_resize_reuses_shaped_paragraphs(cx: &mut TestAppContext) {
    let (handle, view) = open(cx, article(5_000));
    let before = view.read_with(cx, |v, _| v.flow().stats().cache);
    cx.simulate_window_resize(any(handle), size(px(520.), px(H)));
    frame(cx, handle);
    let after = view.read_with(cx, |v, _| v.flow().stats().cache);
    assert!(view.read_with(cx, |v, _| v.flow().column_width()) < Lu::whole_px(500));
    assert!(
        after.shaped_hits > before.shaped_hits,
        "{before:?} -> {after:?}"
    );
    assert_eq!(
        after.shaped_misses, before.shaped_misses,
        "{before:?} -> {after:?}"
    );
    assert!(after.lines_misses > before.lines_misses);
}

/// Shows `v` at `place`, one of the theme it has.
fn show(v: &mut DocumentFlow, place: ScrollAnchor, cx: &mut Context<DocumentFlow>) {
    let theme = v.flow().theme().clone();
    v.show_at(place, theme, cx);
}

#[gpui_kit::test]
fn a_view_is_shown_at_a_place_whatever_width_it_had_before(cx: &mut TestAppContext) {
    let (handle, view) = open(cx, article(5_000));
    // Places far down in blocks that have a line less where they are wider.
    let anchor = |v: &DocumentFlow| v.flow().anchor();
    let mut shorter = 0;
    for down in (100..6_000).step_by(90) {
        view.update(cx, |v, _| v.flow_mut().scroll_to(Lu::whole_px(down)));
        frame(cx, handle);
        let was = view.read_with(cx, |v, _| anchor(v));
        view.update(cx, |v, cx| {
            let flow = v.flow_mut();
            flow.scroll_to(Lu::ZERO);
            flow.set_viewport(Lu::whole_px(W as i64 + 60), Lu::whole_px(H as i64));
            show(v, was, cx);
            shorter += usize::from(anchor(v).block != was.block);
        });
        frame(cx, handle);
        assert_eq!(view.read_with(cx, |v, _| anchor(v)), was, "{down}");
        // It stays there, and goes where the user goes before that frame.
        frame(cx, handle);
        assert_eq!(view.read_with(cx, |v, _| anchor(v)), was);
        view.update(cx, |v, cx| {
            show(v, was, cx);
            v.scroll_by(Lu::whole_px(300), cx);
        });
        let there = view.read_with(cx, |v, _| anchor(v));
        frame(cx, handle);
        assert_eq!(view.read_with(cx, |v, _| anchor(v)), there);
        assert_ne!(there, was);
    }
    assert!(shorter > 0, "none was past the end of its block");
}

#[gpui_kit::test]
fn a_view_is_held_to_a_place_until_the_reader_goes_on(cx: &mut TestAppContext) {
    let (handle, view) = open(cx, article(5_000));
    let at = |cx: &mut TestAppContext| view.read_with(cx, |v, _| (v.flow().anchor(), v.place().0));
    let wide = |cx: &mut TestAppContext, width: f32| {
        cx.simulate_window_resize(any(handle), size(px(width), px(H)));
        frame(cx, handle);
    };
    // Far down in a block that is higher where it is narrower, so that this is another line there, and lower
    // where it is wider, so that it ends before that.
    wide(cx, 500.);
    let was = view.update(cx, |v, _| {
        let flow = v.flow_mut();
        let long = (0..flow.block_count()).max_by_key(|b| flow.layout(*b).height);
        let block = long.unwrap();
        let offset = flow.layout(block).height - Lu::whole_px(20);
        ScrollAnchor { block, offset }
    });
    assert!(was.offset > Lu::whole_px(60), "{was:?}");
    let show_again = |cx: &mut TestAppContext| {
        wide(cx, 500.);
        view.update(cx, |v, cx| show(v, was, cx));
        frame(cx, handle);
        assert_eq!(at(cx), (was, was));
    };
    show_again(cx);
    for (width, is_past) in [(400., false), (900., true), (330., false), (900., true)] {
        wide(cx, width);
        let (now, place) = at(cx);
        assert_eq!((now.block > was.block, place), (is_past, was), "{width}");
    }
    wide(cx, 500.);
    assert_eq!(at(cx), (was, was));
    // There is nothing to move under who does something where it is.
    view.update(cx, |v, cx| {
        let found = v.find("e", FindOptions::default(), cx);
        assert!(found.current.is_some());
    });
    for width in [400., 330., 500.] {
        wide(cx, width);
        assert_eq!(at(cx), (was, was), "{width}");
    }
    view.update(cx, |v, cx| v.clear_find(cx));

    // A reader who goes on takes the line with them, however little they scrolled, and so does one whose
    // embedder says that they do.
    for scrolls in [true, false] {
        show_again(cx);
        view.update(cx, |v, cx| match scrolls {
            true => v.scroll_by(-Lu::whole_px(1), cx),
            false => v.stay(),
        });
        let from = at(cx).0;
        assert_eq!(at(cx).1, from);
        wide(cx, 900.);
        let (now, place) = at(cx);
        assert_eq!((now.block, place), (was.block, now), "the same line");
        wide(cx, 500.);
        let off = (at(cx).0.offset - from.offset).0;
        assert!(off.abs() <= 2, "{off}");
    }
    // Another document begins at its top.
    show_again(cx);
    view.update(cx, |v, cx| {
        v.set_document(Document::new().block(DocBlock::text("Short.")), cx);
    });
    assert_eq!(at(cx), (ScrollAnchor::default(), ScrollAnchor::default()));
    view.update(cx, |v, cx| show(v, was, cx));
    assert_eq!(at(cx), (ScrollAnchor::default(), was), "all of it shows");
    view.update(cx, |v, cx| {
        v.set_document(article(5_000), cx);
    });
    frame(cx, handle);
    assert_eq!(at(cx), (ScrollAnchor::default(), ScrollAnchor::default()));
}

#[gpui_kit::test]
fn a_view_goes_on_to_its_place_as_the_document_arrives(cx: &mut TestAppContext) {
    let blocks: Vec<DocBlock> = (0..200)
        .map(|n| DocBlock::paragraph([InlineSpan::link(format!("/{n}"), format!("Line {n}"))]))
        .collect();
    let part = |range: std::ops::Range<usize>| blocks[range].to_vec();
    let place = ScrollAnchor {
        block: 40,
        offset: Lu::whole_px(5),
    };
    let doing: [fn(&mut DocumentFlow, &mut Context<DocumentFlow>); 4] = [
        |_, _| (),
        // These are in view already, so nothing scrolls.
        |v, _| {
            v.flow_mut().come_to_link(false);
            assert!(v.keyboard_link_target().is_some());
        },
        |v, cx| {
            let found = v.find("Line 41", FindOptions::default(), cx);
            assert_eq!(found.current, Some(0));
        },
        |v, cx| v.scroll_by(-Lu::whole_px(1), cx),
    ];
    let (handle, view) = open(cx, Document::new());
    let at = |cx: &mut TestAppContext| {
        frame(cx, handle);
        view.read_with(cx, |v, _| (v.flow().anchor(), v.place().0))
    };
    for (n, does) in doing.into_iter().enumerate() {
        view.update(cx, |v, cx| {
            v.clear_find(cx);
            v.leave_link(cx);
            v.set_document(Document::new(), cx);
            v.append(part(0..42), cx);
            show(v, place, cx);
        });
        let (near, kept) = at(cx);
        assert!(near.block < 40, "{near:?}");
        assert_eq!(kept, place);
        view.update(cx, does);
        let (was, kept) = at(cx);
        assert_eq!((kept == place, was == near), (n == 0, n < 3), "{n}");
        view.update(cx, |v, cx| v.append(part(42..46), cx));
        let (nearer, _) = at(cx);
        assert_eq!(nearer.block > was.block, n == 0, "{n}");
        view.update(cx, |v, cx| v.append(part(46..200), cx));
        assert_eq!(at(cx).0, if n == 0 { place } else { was }, "{n}");
    }
}

/// How far below the top of the view the line begins that has the letter at `at`.
fn line_y(v: &mut DocumentFlow, at: DocPos) -> Lu {
    let flow = v.flow_mut();
    let line = flow.line_rect(DocPos::new(at.block, at.offset + 1));
    line.expect("a line").y - flow.scroll_offset()
}

/// The first letter of the first line that begins in the view, and how far below its top that is.
fn first_line(v: &mut DocumentFlow) -> (DocPos, Lu) {
    let blocks = v.flow().visible_blocks();
    let at = blocks.flat_map(|block| {
        let text = v.flow().index().blocks[block].text.clone();
        let letters = text.char_indices().filter(|(_, c)| c.is_alphabetic());
        let letters = letters.map(|(at, _)| DocPos::new(block, at as u32));
        letters.collect::<Vec<_>>()
    });
    let lines = at.collect::<Vec<_>>().into_iter();
    let mut lines = lines.map(|at| (at, line_y(v, at)));
    lines.find(|(_, y)| *y >= Lu::ZERO).expect("a line in view")
}

/// A place is kept with the size it is of. At another one the view goes on to the line that was read there,
/// whatever comes first: the rest of the document, a third size, or the width the view had.
#[gpui_kit::test]
fn a_view_goes_on_to_a_place_of_another_size(cx: &mut TestAppContext) {
    let at_size = |percent| Theme::default().scaled(percent, 100);
    let words = " of so many words that it has another line at each size".repeat(5);
    let blocks: Vec<DocBlock> = (0..120)
        .map(|n| DocBlock::text(format!("Paragraph {n}{words}")))
        .collect();
    let part = |range: std::ops::Range<usize>| blocks[range].to_vec();
    let (handle, view) = open(cx, Document::new());
    let wide = |cx: &mut TestAppContext, width: f32| {
        cx.simulate_window_resize(any(handle), size(px(width), px(H)));
        frame(cx, handle);
    };
    let place = ScrollAnchor {
        block: 40,
        offset: Lu::whole_px(30),
    };
    for (left, now) in [(100, 150), (100, 67), (150, 80)] {
        // What is read there, in all of it.
        view.update(cx, |v, cx| {
            v.set_document(Document::new(), cx);
            v.set_theme(at_size(left), cx);
            v.append(part(0..120), cx);
            v.show_at(place, at_size(left), cx);
        });
        wide(cx, W);
        assert_eq!(view.read_with(cx, |v, _| v.flow().anchor()), place);
        let (line, y) = view.update(cx, |v, _| first_line(v));
        for (narrow, steps) in [
            (false, &[][..]),
            (true, &[]),
            (false, &[110]),
            (true, &[110, now]),
            (false, &[left]),
        ] {
            let what = format!("{left} at {now}, narrow {narrow}, {steps:?}");
            if narrow {
                wide(cx, W - 180.);
            }
            view.update(cx, |v, cx| {
                v.set_document(Document::new(), cx);
                v.set_theme(at_size(now), cx);
                v.append(part(0..42), cx);
                v.show_at(place, at_size(left), cx);
                assert!(v.is_on_its_way(), "{what}");
            });
            frame(cx, handle);
            for percent in steps {
                view.update(cx, |v, cx| v.set_theme(at_size(*percent), cx));
                frame(cx, handle);
            }
            let kept = |cx: &mut TestAppContext| {
                view.read_with(cx, |v, _| {
                    let (at, theme) = v.place();
                    assert_eq!((at, theme), (place, &at_size(left)), "{what}");
                    (v.flow().anchor(), v.is_on_its_way())
                })
            };
            assert!(kept(cx).1, "{what}");
            view.update(cx, |v, _| assert!(line_y(v, line) > y, "{what}"));
            // Frames without anything new lay nothing out.
            let laid = |cx: &mut TestAppContext| {
                view.read_with(cx, |v, _| v.flow().stats().blocks_laid_out)
            };
            let before = laid(cx);
            frame(cx, handle);
            assert_eq!(laid(cx), before, "{what}");
            view.update(cx, |v, cx| v.append(part(42..44), cx));
            frame(cx, handle);
            kept(cx);
            view.update(cx, |v, cx| v.append(part(44..120), cx));
            wide(cx, W);
            assert!(!kept(cx).1, "{what}");
            view.update(cx, |v, _| assert_eq!(line_y(v, line), y, "{what}"));
            // It is there, and what comes later costs no more than elsewhere.
            let before = laid(cx);
            view.update(cx, |v, cx| v.append(part(0..40), cx));
            frame(cx, handle);
            assert_eq!(laid(cx), before, "{what}");
            // At the size it is of it is the place itself.
            view.update(cx, |v, cx| v.set_theme(at_size(left), cx));
            frame(cx, handle);
            assert_eq!(kept(cx).0, place, "{what}");
            // Who scrolls is where they are, at the size there is.
            view.update(cx, |v, cx| {
                v.set_theme(at_size(now), cx);
                v.scroll_by(Lu::whole_px(-50), cx);
                let is_at = (v.flow().anchor(), v.flow().theme());
                assert_eq!(v.place(), is_at, "{what}");
            });
        }
    }
}

/// Where a reader was held is nothing to who begins another page, or the same one again.
#[gpui_kit::test]
fn a_page_that_begins_at_its_top_stays_there_at_another_size(cx: &mut TestAppContext) {
    let at_size = |percent| Theme::default().scaled(percent, 100);
    let lines = |says: &str| {
        let line = |n| DocBlock::text(format!("{says} {n}"));
        Document::new().blocks((0..16).map(line))
    };
    let (handle, view) = open(cx, lines("Order"));
    for next in ["Order", "Parcel"] {
        view.update(cx, |v, cx| {
            v.set_document(lines("Order"), cx);
            v.set_theme(at_size(200), cx);
            v.scroll_by(Lu::whole_px(150), cx);
        });
        frame(cx, handle);
        view.update(cx, |v, cx| {
            assert!(v.flow().scroll_offset() > Lu::ZERO);
            v.set_theme(at_size(50), cx);
        });
        frame(cx, handle);
        view.update(cx, |v, cx| {
            assert_eq!(v.flow().scroll_offset(), Lu::ZERO, "all of it shows");
            v.set_document(lines(next), cx);
            show(v, ScrollAnchor::default(), cx);
        });
        frame(cx, handle);
        view.update(cx, |v, cx| v.set_theme(at_size(200), cx));
        frame(cx, handle);
        let at = view.read_with(cx, |v, _| (v.flow().anchor(), v.place().0));
        assert_eq!(at, Default::default(), "{next}");
    }
}

#[gpui_kit::test]
fn a_view_goes_nowhere_under_a_button_that_is_held(cx: &mut TestAppContext) {
    let text = |range: std::ops::Range<usize>| {
        let line = |n| DocBlock::text(format!("Line {n} of many"));
        range.map(line).collect::<Vec<_>>()
    };
    let (handle, view) = open(cx, Document::new());
    view.update(cx, |v, cx| {
        v.append(text(0..42), cx);
        let place = ScrollAnchor {
            block: 40,
            offset: Lu::ZERO,
        };
        show(v, place, cx);
    });
    frame(cx, handle);
    let was = view.read_with(cx, |v, _| v.flow().anchor());
    let press = MouseDownEvent {
        button: MouseButton::Left,
        position: point(px(60.), px(200.)),
        click_count: 1,
        ..Default::default()
    };
    cx.update_window(any(handle), |_, w, cx| {
        w.dispatch_event(press.clone().to_platform_input(), cx);
    })
    .unwrap();
    frame(cx, handle);
    view.update(cx, |v, cx| v.append(text(42..200), cx));
    frame(cx, handle);
    assert_eq!(view.read_with(cx, |v, _| v.flow().anchor()), was);
    // Nor once it is let go.
    view.update(cx, |v, cx| v.end_drag(cx));
    frame(cx, handle);
    assert_eq!(view.read_with(cx, |v, _| v.place().0), was);

    // What is selected past the edge scrolls, and then it is there.
    let place = ScrollAnchor {
        block: 60,
        offset: Lu::ZERO,
    };
    view.update(cx, |v, cx| show(v, place, cx));
    frame(cx, handle);
    let drag = MouseMoveEvent {
        position: point(px(60.), px(H + 40.)),
        pressed_button: Some(MouseButton::Left),
        ..Default::default()
    };
    cx.update_window(any(handle), |_, w, cx| {
        w.dispatch_event(press.to_platform_input(), cx);
        w.dispatch_event(drag.to_platform_input(), cx);
    })
    .unwrap();
    // One frame was drawn for that.
    let there = view.read_with(cx, |v, _| v.flow().anchor());
    assert_ne!(there, place);
    view.update(cx, |v, cx| v.end_drag(cx));
    frame(cx, handle);
    assert_eq!(view.read_with(cx, |v, _| v.flow().anchor()), there);
}

#[gpui_kit::test]
fn drag_selecting_then_copying_puts_the_text_on_the_clipboard(cx: &mut TestAppContext) {
    let doc = Document::new()
        .block(DocBlock::heading(1, "Orders"))
        .block(DocBlock::text("The first card ships today."))
        .block(DocBlock::text("The theme ships tomorrow."));
    let (handle, view) = open(cx, doc);
    let from = point_of(
        cx,
        &view,
        SelectionRange::new(DocPos::new(1, 4), DocPos::new(1, 5)),
    );
    let to = point_of(
        cx,
        &view,
        SelectionRange::new(DocPos::new(2, 8), DocPos::new(2, 9)),
    );
    // From the left half of "f" to the left half of the last "e" of "theme".
    let from = point(from.x - px(2.), from.y);
    let to = point(to.x - px(2.), to.y);
    cx.update_window(any(handle), |_, window, cx| {
        window.drag(from, to, cx);
        window.press("secondary-c", cx);
    })
    .unwrap();
    let copied = cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(
        copied.as_deref(),
        Some("first card ships today.\n\nThe them")
    );
}

#[gpui_kit::test]
fn dragging_past_the_bottom_scrolls_and_extends(cx: &mut TestAppContext) {
    let (handle, view) = open(cx, article(5_000));
    let from = point(px(200.), px(100.));
    let to = point(px(200.), px(H + 40.));
    cx.update_window(any(handle), |_, window, cx| {
        window.dispatch_event(
            MouseDownEvent {
                button: MouseButton::Left,
                position: from,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.dispatch_event(
            gpui_kit::MouseMoveEvent {
                position: to,
                pressed_button: Some(MouseButton::Left),
                modifiers: Default::default(),
            }
            .to_platform_input(),
            cx,
        );
        // Each frame is one autoscroll tick.
        for _ in 0..20 {
            window.render_frame(cx);
        }
    })
    .unwrap();
    view.read_with(cx, |v, _| {
        let f = v.flow();
        assert!(
            f.scroll_offset() > Lu::whole_px(200),
            "{:?}",
            f.scroll_offset()
        );
        let r = f.selection().range().unwrap();
        assert!(r.end().block > f.visible_blocks().start, "{r:?}");
    });
    let scrolled = view.read_with(cx, |v, _| v.flow().scroll_offset());
    cx.update_window(any(handle), |_, window, cx| {
        window.dispatch_event(
            MouseUpEvent {
                button: MouseButton::Left,
                position: to,
                modifiers: Default::default(),
                click_count: 1,
            }
            .to_platform_input(),
            cx,
        );
        for _ in 0..5 {
            window.render_frame(cx);
        }
    })
    .unwrap();
    // Released: no more scrolling.
    assert_eq!(
        view.read_with(cx, |v, _| v.flow().scroll_offset()),
        scrolled
    );
}

#[gpui_kit::test]
fn a_drag_that_is_ended_follows_no_link_and_scrolls_no_more(cx: &mut TestAppContext) {
    let mut doc = article(5_000);
    let link = InlineSpan::link("/card", "the card");
    doc.blocks
        .insert(0, DocBlock::paragraph([InlineSpan::text("See "), link]));
    let (handle, view) = open(cx, doc);
    let press = |cx: &mut TestAppContext, at: Point<Pixels>, to: Point<Pixels>| {
        cx.update_window(any(handle), |_, window, cx| {
            let down = MouseDownEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            };
            window.dispatch_event(down.to_platform_input(), cx);
            if to != at {
                let moved = MouseMoveEvent {
                    position: to,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Default::default(),
                };
                window.dispatch_event(moved.to_platform_input(), cx);
            }
            for _ in 0..3 {
                window.render_frame(cx);
            }
        })
        .unwrap();
    };
    let release = |cx: &mut TestAppContext, at: Point<Pixels>| {
        cx.update_window(any(handle), |_, window, cx| {
            let up = MouseUpEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Default::default(),
                click_count: 1,
            };
            window.dispatch_event(up.to_platform_input(), cx);
            window.render_frame(cx);
        })
        .unwrap();
    };
    // Pressed on a link: the release that comes after the end is no click on it.
    let on_link = SelectionRange::new(DocPos::new(0, 5), DocPos::new(0, 8));
    let on_link = point_of(cx, &view, on_link);
    press(cx, on_link, on_link);
    assert!(view.read_with(cx, |v, _| matches!(
        v.drag_state(),
        DragState::PressedLink { .. }
    )));
    view.update(cx, |v, cx| v.end_drag(cx));
    release(cx, on_link);
    let events = cx.read(|cx| handle.read(cx).unwrap().events.clone());
    assert!(
        !(events.iter()).any(|e| matches!(e, DocumentFlowEvent::LinkClicked { .. })),
        "{events:?}"
    );
    // Selecting past the bottom edge, which scrolls with every frame.
    let past = point(px(200.), px(H + 40.));
    press(cx, point(px(200.), px(100.)), past);
    let at = |cx: &mut TestAppContext| {
        view.read_with(cx, |v, _| {
            (v.flow().scroll_offset(), v.flow().selection().range())
        })
    };
    let before = at(cx);
    assert!(before.0 > Lu::ZERO && before.1.is_some_and(|r| !r.is_collapsed()));
    view.update(cx, |v, cx| v.end_drag(cx));
    cx.update_window(any(handle), |_, window, cx| {
        // The button is still held, and moves: that selects nothing more either.
        let moved = MouseMoveEvent {
            position: past - point(px(60.), px(0.)),
            pressed_button: Some(MouseButton::Left),
            modifiers: Default::default(),
        };
        window.dispatch_event(moved.to_platform_input(), cx);
        for _ in 0..5 {
            window.render_frame(cx);
        }
    })
    .unwrap();
    assert_eq!(at(cx), before);
}

#[gpui_kit::test]
fn a_drag_goes_on_from_the_same_words_at_another_size(cx: &mut TestAppContext) {
    let link = InlineSpan::link("/card", "the card that was ordered");
    let mut doc = article(3_000);
    let line = DocBlock::paragraph([InlineSpan::text("See "), link]);
    doc.blocks.insert(3, line);
    let (handle, view) = open(cx, doc);
    let frames = std::rc::Rc::<std::cell::Cell<usize>>::default();
    let asked = frames.clone();
    cx.update(|cx| cx.observe(&view, move |_, _| asked.set(asked.get() + 1)))
        .detach();
    let pointer = |cx: &mut TestAppContext, event: gpui_kit::PlatformInput| {
        cx.update_window(any(handle), |_, window, cx| {
            window.dispatch_event(event, cx);
            window.render_frame(cx);
        })
        .unwrap();
    };
    let (button, modifiers) = (MouseButton::Left, Modifiers::default());
    let down = |position| MouseDownEvent {
        button,
        position,
        modifiers,
        click_count: 1,
        first_mouse: false,
    };
    let moved = |position| MouseMoveEvent {
        position,
        pressed_button: Some(button),
        modifiers,
    };
    let up = |position| MouseUpEvent {
        button,
        position,
        modifiers,
        click_count: 1,
    };
    let resize = |cx: &mut TestAppContext, percent: i64| {
        let theme = Theme::default().scaled(percent, 100);
        view.update(cx, |v, cx| v.set_theme(theme, cx));
        frame(cx, handle);
    };
    let anchor = |cx: &mut TestAppContext| {
        view.read_with(cx, |v, _| v.flow().selection().range().map(|r| r.anchor))
    };
    let clicks = |cx: &mut TestAppContext| {
        let events = cx.read(|cx| handle.read(cx).unwrap().events.clone());
        let is_click = |e: &&DocumentFlowEvent| matches!(e, DocumentFlowEvent::LinkClicked { .. });
        events.iter().filter(is_click).count()
    };
    view.update(cx, |v, cx| v.scroll_by(Lu::whole_px(40), cx));
    frame(cx, handle);
    let on_link = SelectionRange::new(DocPos::new(3, 8), DocPos::new(3, 9));
    let at = point_of(cx, &view, on_link) - point(px(2.), px(0.));
    // Pressed on a link, the text gets larger, and the pointer selects from the letter that was pressed.
    pointer(cx, down(at).to_platform_input());
    resize(cx, 150);
    let held = view.read_with(cx, |v, _| v.drag_state().clone());
    assert!(matches!(held, DragState::PressedLink { .. }), "{held:?}");
    let to = at + point(px(-90.), px(60.));
    pointer(cx, moved(to).to_platform_input());
    assert_eq!(anchor(cx), Some(DocPos::new(3, 8)));
    // It goes on in the text of yet another size, to where the pointer is.
    resize(cx, 67);
    assert_eq!(anchor(cx), Some(DocPos::new(3, 8)));
    let held = view.read_with(cx, |v, _| v.drag_state().clone());
    assert_eq!(held, DragState::Selecting { pointer: to });
    let to = to + point(px(5.), px(5.));
    pointer(cx, moved(to).to_platform_input());
    let (range, under) = view.update(cx, |v, _| {
        let flow = v.flow_mut();
        let under = flow.hit_test(Lu::px(f32::from(to.x)), Lu::px(f32::from(to.y)));
        (flow.selection().range().unwrap(), under.unwrap().pos)
    });
    assert_eq!(range, SelectionRange::new(DocPos::new(3, 8), under));
    pointer(cx, up(to).to_platform_input());
    assert_eq!(clicks(cx), 0);
    // A press that does not move is a click, whatever is under the pointer now.
    resize(cx, 100);
    let at = point_of(cx, &view, on_link);
    pointer(cx, down(at).to_platform_input());
    resize(cx, 200);
    pointer(cx, up(at).to_platform_input());
    assert_eq!(clicks(cx), 1);
    // A theme asks for a frame when it is another one.
    let before = frames.get();
    resize(cx, 200);
    assert_eq!(frames.get(), before);
    resize(cx, 100);
    assert_eq!(frames.get(), before + 1);
}

#[gpui_kit::test]
fn find_jumps_to_a_far_match_and_highlights_it(cx: &mut TestAppContext) {
    let mut doc = article(25_000);
    doc.blocks.push(DocBlock::text("the last needle"));
    let (handle, view) = open(cx, doc);
    let s = view.update(cx, |v, cx| {
        v.find("last needle", FindOptions::default(), cx)
    });
    assert_eq!(s.matches, 1);
    frame(cx, handle);
    view.read_with(cx, |v, _| {
        let f = v.flow();
        let m = f.current_match().unwrap().clone();
        assert!(f.visible_blocks().contains(&m.block));
        let mut r = Recorder::default();
        f.paint(&mut r, false);
        let current = Theme::default().colors.find_current;
        let hl: Vec<Rect> =
            r.0.iter()
                .filter(|(_, c)| *c == current)
                .map(|(r, _)| *r)
                .collect();
        assert!(!hl.is_empty());
        // On screen.
        assert!(
            hl.iter()
                .all(|r| r.y >= Lu::ZERO && r.bottom() <= f.viewport_height())
        );
    });
    let events = cx.read(|cx| handle.read(cx).unwrap().events.clone());
    assert!(
        events
            .iter()
            .any(|e| matches!(e, DocumentFlowEvent::FindUpdated(s) if s.matches == 1))
    );
}

#[gpui_kit::test]
fn a_find_that_answers_its_caller_sends_no_event(cx: &mut TestAppContext) {
    let (handle, view) = open(cx, article(5_000));
    let told = std::rc::Rc::<std::cell::Cell<u32>>::default();
    let count = told.clone();
    cx.update(|cx| {
        let counted = cx.observe(&view, move |_, _| count.set(count.get() + 1));
        counted.detach();
    });
    // What the view does, and whether it asks for a frame.
    type Find = fn(&mut DocumentFlow, &mut Context<DocumentFlow>) -> FindSummary;
    let does = |cx: &mut TestAppContext, find: Find| {
        told.set(0);
        let s = view.update(cx, find);
        (s.current, told.get() > 0)
    };
    let mark: Find = |v, cx| v.mark_find("the", FindOptions::default(), cx);
    assert_eq!(does(cx, mark), (None, true));
    assert!(view.read_with(cx, |v, _| v.flow().find_summary().matches) > 4);
    assert_eq!(does(cx, mark), (None, false), "it has that query");
    assert_eq!(does(cx, |v, cx| v.find_from_here(cx)), (Some(0), true));
    assert_eq!(does(cx, mark), (Some(0), false));
    let fourth: Find = |v, cx| v.find_to(Some(3), cx);
    assert_eq!(does(cx, fourth), (Some(3), true));
    assert_eq!(does(cx, fourth), (Some(3), false), "it is there");
    // Scrolled away from it: the match is the same, and it comes into view again.
    view.update(cx, |v, cx| v.scroll_by(Lu::whole_px(2_000), cx));
    assert_eq!(does(cx, fourth), (Some(3), true));
    let none: Find = |v, cx| v.find_to(None, cx);
    assert_eq!(does(cx, none), (None, true));
    assert_eq!(does(cx, none), (None, false));
    let clear: Find = |v, cx| v.mark_find("", FindOptions::default(), cx);
    assert_eq!(does(cx, clear), (None, true));
    assert_eq!(does(cx, clear), (None, false));
    let events = |cx: &mut TestAppContext| cx.read(|cx| handle.read(cx).unwrap().events.clone());
    assert_eq!(events(cx), []);
    // The view's own do send theirs.
    let own: Find = |v, cx| {
        v.flow_mut().scroll_to(Lu::ZERO);
        v.find("the", FindOptions::default(), cx)
    };
    assert_eq!(does(cx, own), (Some(0), true));
    let sent = events(cx);
    assert!(
        matches!(sent[..], [DocumentFlowEvent::FindUpdated(s)] if s.current == Some(0)),
        "{sent:?}"
    );
}

#[gpui_kit::test]
fn clicking_a_link_emits_it(cx: &mut TestAppContext) {
    let doc = Document::new().block(DocBlock::paragraph([
        InlineSpan::text("See "),
        InlineSpan::link("https://example.com/card", "the card"),
        InlineSpan::text(" now."),
    ]));
    let (handle, view) = open(cx, doc);
    let at = point_of(
        cx,
        &view,
        SelectionRange::new(DocPos::new(0, 5), DocPos::new(0, 8)),
    );
    cx.update_window(any(handle), |_, window, cx| window.click_at_point(at, cx))
        .unwrap();
    let events = cx.read(|cx| handle.read(cx).unwrap().events.clone());
    assert!(
        events.contains(&DocumentFlowEvent::LinkClicked {
            href: "https://example.com/card".into(),
            split: false,
        }),
        "{events:?}"
    );
    // A click on plain text emits no link.
    let plain = point_of(
        cx,
        &view,
        SelectionRange::new(DocPos::new(0, 0), DocPos::new(0, 2)),
    );
    cx.update_window(any(handle), |_, window, cx| {
        window.click_at_point(plain, cx)
    })
    .unwrap();
    let links = cx.read(|cx| {
        handle
            .read(cx)
            .unwrap()
            .events
            .iter()
            .filter(|e| matches!(e, DocumentFlowEvent::LinkClicked { .. }))
            .count()
    });
    assert_eq!(links, 1);
}

#[gpui_kit::test]
fn the_middle_button_and_the_modifier_open_a_link_beside(cx: &mut TestAppContext) {
    let doc = Document::new()
        .block(DocBlock::paragraph([
            InlineSpan::text("See "),
            InlineSpan::link("/card", "the card"),
            InlineSpan::text(" and "),
            InlineSpan::link("/theme", "the theme"),
        ]))
        .block(DocBlock::text("The theme ships tomorrow."));
    let (handle, view) = open(cx, doc);
    let at = |cx: &mut TestAppContext, block: usize, offset: u32| {
        let (from, to) = (DocPos::new(block, offset), DocPos::new(block, offset + 2));
        point_of(cx, &view, SelectionRange::new(from, to))
    };
    let (card, theme, plain) = (at(cx, 0, 5), at(cx, 0, 19), at(cx, 1, 4));
    let secondary = cx.update(|cx| Modifiers::secondary_key(cx));
    // Presses `button` at `from`, moves to `to` and releases it there: the links clicked.
    let click = |cx: &mut TestAppContext, button, modifiers, from, to| {
        cx.update_window(any(handle), |_, window, cx| {
            let down = MouseDownEvent {
                button,
                position: from,
                modifiers,
                click_count: 1,
                first_mouse: false,
            };
            let moved = MouseMoveEvent {
                position: to,
                pressed_button: Some(button),
                modifiers,
            };
            let up = MouseUpEvent {
                button,
                position: to,
                modifiers,
                click_count: 1,
            };
            for event in [
                down.to_platform_input(),
                moved.to_platform_input(),
                up.to_platform_input(),
            ] {
                window.dispatch_event(event, cx);
                window.render_frame(cx);
            }
        })
        .unwrap();
        let events = handle.update(cx, |h, _, _| std::mem::take(&mut h.events));
        let clicked = events.unwrap().into_iter().filter_map(|e| match e {
            DocumentFlowEvent::LinkClicked { href, split } => Some((href, split)),
            _ => None,
        });
        clicked.collect::<Vec<_>>()
    };
    use MouseButton::{Left, Middle, Right};
    let none = Modifiers::default();
    let beside = [("/card".to_owned(), true)];
    let card_too = card + point(px(9.), px(0.));
    assert_eq!(click(cx, Left, none, card, card), [("/card".into(), false)]);
    assert_eq!(click(cx, Left, secondary, card, card), beside);
    assert_eq!(click(cx, Middle, none, card, card), beside);
    assert_eq!(click(cx, Middle, none, card, card_too), beside);
    // Released elsewhere, pressed beside a link, or with the button that opens menus.
    assert_eq!(click(cx, Middle, none, card, theme), []);
    assert_eq!(click(cx, Middle, none, card, plain), []);
    assert_eq!(click(cx, Middle, none, plain, card), []);
    assert_eq!(click(cx, Right, none, card, card), []);
    // It selects nothing, and leaves a selection as it is, also one that is being made.
    let selected = |cx: &mut TestAppContext| view.read_with(cx, |v, _| v.selected_text());
    assert_eq!(selected(cx), "");
    view.update(cx, |v, cx| v.select_all(cx));
    let all = selected(cx);
    click(cx, Middle, none, plain, card);
    assert_eq!(selected(cx), all);
    cx.update_window(any(handle), |_, window, cx| {
        let down = MouseDownEvent {
            button: Left,
            position: plain,
            modifiers: none,
            click_count: 2,
            first_mouse: false,
        };
        window.dispatch_event(down.to_platform_input(), cx);
    })
    .unwrap();
    assert_eq!(click(cx, Middle, none, card, card), []);
    assert_eq!(selected(cx), "theme");
    view.read_with(cx, |v, _| {
        assert!(matches!(v.drag_state(), DragState::Selecting { .. }))
    });
}

#[gpui_kit::test]
fn a_menu_is_asked_for_where_the_user_is_and_the_selection_stays(cx: &mut TestAppContext) {
    let mut doc = article(5_000);
    let see = [
        InlineSpan::text("See "),
        InlineSpan::link("/card", "the card"),
        InlineSpan::text(" now."),
    ];
    doc.blocks.insert(0, DocBlock::paragraph(see));
    let (handle, view) = open(cx, doc);
    let at = |cx: &mut TestAppContext, from: u32| {
        let range = SelectionRange::new(DocPos::new(0, from), DocPos::new(0, from + 2));
        point_of(cx, &view, range)
    };
    let (plain, card) = (at(cx, 0), at(cx, 5));
    let asked = |cx: &mut TestAppContext| {
        let events = handle.update(cx, |h, _, _| std::mem::take(&mut h.events));
        let changed = |e: &DocumentFlowEvent| matches!(e, DocumentFlowEvent::SelectionChanged);
        let events = events.unwrap();
        assert!(!events.iter().any(changed), "{events:?}");
        let asked = events.into_iter().filter_map(|e| match e {
            DocumentFlowEvent::MenuAsked { position, link } => Some((position, link)),
            _ => None,
        });
        asked.collect::<Vec<_>>()
    };
    let right = |cx: &mut TestAppContext, position| {
        cx.update_window(any(handle), |_, window, cx| {
            let button = MouseButton::Right;
            let down = MouseDownEvent {
                button,
                position,
                ..Default::default()
            };
            let up = MouseUpEvent {
                button,
                position,
                ..Default::default()
            };
            for event in [down.to_platform_input(), up.to_platform_input()] {
                window.dispatch_event(event, cx);
                window.render_frame(cx);
            }
        })
        .unwrap();
        asked(cx)
    };
    let key = |cx: &mut TestAppContext| {
        cx.update_window(any(handle), |_, w, cx| w.press("shift-f10", cx))
            .unwrap();
        asked(cx)
    };
    // The pointer: on a link and beside one. It selects nothing.
    assert_eq!(right(cx, card), [(card, Some("/card".into()))]);
    assert_eq!(right(cx, plain), [(plain, None)]);
    let selected = |cx: &mut TestAppContext| view.read_with(cx, |v, _| v.selected_text());
    assert_eq!(selected(cx), "");
    // The key without a selection: at the top of the text.
    let left = view.read_with(cx, |v, _| px(v.flow().column_x().to_px()));
    assert_eq!(key(cx), [(point(left, px(0.)), None)]);

    // With one, below the line it was extended to. It stays, pressed in it or beside it.
    view.update(cx, |v, _| {
        let f = v.flow_mut();
        f.begin_selection(DocPos::new(0, 0), Granularity::Character);
        f.extend_selection(DocPos::new(0, 3));
    });
    assert_eq!(right(cx, plain), [(plain, None)]);
    assert_eq!(right(cx, card), [(card, Some("/card".into()))]);
    assert_eq!(selected(cx), "See");
    let below = view.update(cx, |v, _| {
        let f = v.flow_mut();
        let line = f.range_rects(SelectionRange::new(DocPos::new(0, 0), DocPos::new(0, 3)))[0];
        point(
            px((f.column_x() + line.x).to_px()),
            px((line.bottom() - f.scroll_offset()).to_px()),
        )
    });
    assert_eq!(key(cx), [(below, None)]);
    // Scrolled away: at the edge of the view it is beyond.
    view.update(cx, |v, cx| v.scroll_by(Lu::whole_px(900), cx));
    frame(cx, handle);
    assert_eq!(key(cx), [(point(below.x, px(0.)), None)]);
    assert_eq!(selected(cx), "See");

    // The place is one in the window, wherever the view is in that.
    view.update(cx, |v, cx| {
        v.flow_mut().scroll_to(Lu::ZERO);
        cx.notify();
    });
    let around = px(30.);
    handle
        .update(cx, |h, _, cx| (h.around = around, cx.notify()))
        .unwrap();
    frame(cx, handle);
    let left = view.read_with(cx, |v, _| px(v.flow().column_x().to_px()));
    assert_eq!(key(cx), [(point(around + left, around + below.y), None)]);
    let plain = at(cx, 0) + point(around, around);
    assert_eq!(right(cx, plain), [(plain, None)]);

    // While the left button selects the right one asks for nothing.
    cx.update_window(any(handle), |_, window, cx| {
        let down = MouseDownEvent {
            button: MouseButton::Left,
            position: plain,
            click_count: 1,
            ..Default::default()
        };
        window.dispatch_event(down.to_platform_input(), cx);
    })
    .unwrap();
    handle.update(cx, |h, _, _| h.events.clear()).unwrap();
    assert_eq!(right(cx, plain), []);
}

#[gpui_kit::test]
fn resting_on_a_link_emits_it_once_and_leaving_it_emits_none(cx: &mut TestAppContext) {
    let doc = Document::new().block(DocBlock::paragraph([
        InlineSpan::text("See "),
        InlineSpan::link("/card", "the card"),
        InlineSpan::text(" now."),
    ]));
    let (handle, view) = open(cx, doc);
    let on_link = point_of(
        cx,
        &view,
        SelectionRange::new(DocPos::new(0, 5), DocPos::new(0, 8)),
    );
    let beside = point_of(
        cx,
        &view,
        SelectionRange::new(DocPos::new(0, 0), DocPos::new(0, 2)),
    );
    let move_to = |cx: &mut TestAppContext, at: Point<Pixels>| {
        cx.update_window(any(handle), |_, window, cx| {
            let ev = MouseMoveEvent {
                position: at,
                pressed_button: None,
                modifiers: Default::default(),
            };
            window.dispatch_event(ev.to_platform_input(), cx);
            window.render_frame(cx);
        })
        .unwrap();
    };
    // Twice on the link (the second move changes nothing), then beside it.
    move_to(cx, on_link);
    move_to(cx, on_link + point(px(1.), px(0.)));
    move_to(cx, beside);
    let hovers: Vec<_> = cx.read(|cx| {
        handle
            .read(cx)
            .unwrap()
            .events
            .iter()
            .filter(|e| matches!(e, DocumentFlowEvent::LinkHovered { .. }))
            .cloned()
            .collect()
    });
    assert_eq!(
        hovers,
        [
            DocumentFlowEvent::LinkHovered {
                href: Some("/card".into())
            },
            DocumentFlowEvent::LinkHovered { href: None },
        ]
    );
    assert_eq!(view.read_with(cx, |v, _| v.visible_links(4)), ["/card"]);
}

#[gpui_kit::test]
fn replacing_the_document_lays_out_only_the_changed_block(cx: &mut TestAppContext) {
    let doc = article(2_000);
    let (handle, view) = open(cx, doc.clone());
    let (laid, n_visible) = view.read_with(cx, |v, _| {
        (
            v.flow().stats().blocks_laid_out,
            v.flow().visible_blocks().len(),
        )
    });
    assert!(n_visible > 2);
    let mut changed = doc;
    changed.blocks[2] = DocBlock::text("A replaced paragraph.");
    let update = view.update(cx, |v, cx| v.set_document(changed, cx));
    assert_eq!(update.replaced, 2..3);
    frame(cx, handle);
    assert_eq!(
        view.read_with(cx, |v, _| v.flow().stats().blocks_laid_out),
        laid + 1
    );
}

trait ClickAtPoint {
    fn click_at_point(&mut self, at: Point<Pixels>, cx: &mut gpui_kit::App);
}

impl ClickAtPoint for Window {
    fn click_at_point(&mut self, at: Point<Pixels>, cx: &mut gpui_kit::App) {
        for ev in [
            MouseDownEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            }
            .to_platform_input(),
            MouseUpEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Default::default(),
                click_count: 1,
            }
            .to_platform_input(),
        ] {
            self.dispatch_event(ev, cx);
            self.render_frame(cx);
        }
    }
}

#[gpui_kit::test]
fn keys_scroll_select_and_copy_markdown(cx: &mut TestAppContext) {
    let (handle, view) = open(cx, article(5_000));
    let offset = |cx: &mut TestAppContext| view.read_with(cx, |v, _| v.flow().scroll_offset());
    cx.update_window(any(handle), |_, window, cx| window.press("pagedown", cx))
        .unwrap();
    let paged = offset(cx);
    assert!(paged > Lu::whole_px(400), "{paged:?}");
    cx.update_window(any(handle), |_, window, cx| window.press("down", cx))
        .unwrap();
    assert!(offset(cx) > paged);
    cx.update_window(any(handle), |_, window, cx| window.press("end", cx))
        .unwrap();
    assert_eq!(
        offset(cx),
        view.read_with(cx, |v, _| v.flow().virtualizer().max_scroll())
    );
    cx.update_window(any(handle), |_, window, cx| window.press("home", cx))
        .unwrap();
    assert_eq!(offset(cx), Lu::ZERO);
    cx.update_window(any(handle), |_, window, cx| {
        window.press("secondary-a", cx);
        window.press("secondary-shift-c", cx);
    })
    .unwrap();
    let copied = cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert!(
        copied.starts_with("# A long article\n\n## Section 1"),
        "{}",
        &copied[..80]
    );
    cx.update_window(any(handle), |_, window, cx| window.press("escape", cx))
        .unwrap();
    assert!(view.read_with(cx, |v, _| v.flow().selection().range().is_none()));
}

/// Escape takes the selection away, and is for who shows the view where there is none.
#[gpui_kit::test]
fn escape_goes_on_where_nothing_is_selected(cx: &mut TestAppContext) {
    let (handle, view) = open(cx, article(5_000));
    let mut escape = |selected: Option<(u32, u32)>| {
        view.update(cx, |v, _| {
            let flow = v.flow_mut();
            flow.clear_selection();
            if let Some((from, to)) = selected {
                flow.begin_selection(DocPos::new(1, from), Granularity::Character);
                flow.extend_selection(DocPos::new(1, to));
            }
        });
        let before = handle.read_with(cx, |h, _| h.keys).unwrap();
        cx.update_window(any(handle), |_, window, cx| window.press("escape", cx))
            .unwrap();
        assert_eq!(view.read_with(cx, |v, _| v.flow().selected_text()), "");
        handle.read_with(cx, |h, _| h.keys).unwrap() - before
    };
    // Nor is anything where the user only clicked.
    let on = [None, Some((3, 9)), Some((3, 3))].map(&mut escape);
    assert_eq!(on, [1, 0, 1]);
}

// --- Links with the keyboard -----------------------------------------------------------------

gpui_kit::actions!(
    around_the_view,
    [
        /// Gives the view the focus.
        ShowView,
    ]
);

/// The view with something before and after it that takes the focus, in a window of the toolkit, which
/// has a Tab of its own; and the keys that went on from all of that. How often the view asked to be
/// drawn again is counted.
struct Between {
    view: Entity<DocumentFlow>,
    stops: [FocusHandle; 2],
    events: Vec<DocumentFlowEvent>,
    went_on: Vec<String>,
    asked: usize,
    height: Pixels,
}

impl Render for Between {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stop = |n: usize| {
            let stop = div().id(("stop", n)).track_focus(&self.stops[n]);
            stop.size(px(10.))
        };
        div()
            .size_full()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                let with = &ev.keystroke.modifiers;
                let secondary = if with.secondary(cx) { "secondary-" } else { "" };
                let shift = if with.shift { "shift-" } else { "" };
                let key = &ev.keystroke.key;
                this.went_on.push(format!("{secondary}{shift}{key}"));
            }))
            .on_action(cx.listener(|this, _: &ShowView, window, cx| {
                window.focus(&this.view.read(cx).focus_handle(cx), cx);
            }))
            .child(stop(0))
            .child(div().h(self.height).child(self.view.clone()))
            .child(stop(1))
    }
}

struct Keys {
    window: AnyWindowHandle,
    between: Entity<Between>,
    view: Entity<DocumentFlow>,
}

/// What has the focus.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Has {
    Before,
    View,
    After,
}

impl Keys {
    /// A window with `doc`, the focus on what is before it.
    fn open(cx: &mut TestAppContext, doc: Document) -> Self {
        let (window, between) = cx.update(|cx| {
            gpui_kit::init(cx);
            bind_keys(cx);
            cx.bind_keys([KeyBinding::new("ctrl-tab", ShowView, None)]);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Point::default(),
                    size: size(px(W), px(H)),
                })),
                ..Default::default()
            };
            let opened = gpui_kit::open_window(options, cx, |window, cx| {
                let view = cx.new(|cx| DocumentFlow::new(window, cx));
                view.update(cx, |v, cx| v.set_document(doc, cx));
                cx.new(|cx| {
                    let events =
                        |b: &mut Between, _, ev: &DocumentFlowEvent, _: &mut Context<_>| {
                            b.events.push(ev.clone());
                        };
                    cx.subscribe(&view, events).detach();
                    cx.observe(&view, |b, _, _| b.asked += 1).detach();
                    Between {
                        view,
                        stops: [(); 2].map(|()| cx.focus_handle().tab_stop(true)),
                        events: Vec::new(),
                        went_on: Vec::new(),
                        asked: 0,
                        height: px(400.),
                    }
                })
            });
            opened.expect("the window opens")
        });
        let view = between.read_with(cx, |b, _| b.view.clone());
        let keys = Self {
            window,
            between,
            view,
        };
        keys.frame(cx, |w, _| w.activate_window());
        cx.run_until_parked();
        keys.focus(cx, Has::Before);
        keys
    }

    /// Draws a frame, runs `f` on the window, and draws what came of it.
    fn frame<R>(
        &self,
        cx: &mut TestAppContext,
        f: impl FnOnce(&mut Window, &mut gpui_kit::App) -> R,
    ) -> R {
        let done = cx.update_window(self.window, |_, w, cx| {
            w.render_frame(cx);
            let done = f(w, cx);
            w.render_frame(cx);
            done
        });
        done.expect("the window is open")
    }

    fn focus(&self, cx: &mut TestAppContext, on: Has) {
        let to = self.between.read_with(cx, |b, cx| match on {
            Has::Before => b.stops[0].clone(),
            Has::View => b.view.read(cx).focus_handle(cx),
            Has::After => b.stops[1].clone(),
        });
        self.frame(cx, |w, cx| w.focus(&to, cx));
    }

    /// What has the focus once `key` was pressed, and where the link the keyboard is at leads.
    fn press(&self, cx: &mut TestAppContext, key: &str) -> (Has, Option<String>) {
        let (between, view) = (self.between.clone(), self.view.clone());
        self.frame(cx, |w, cx| {
            w.press(key, cx);
            let stops = &between.read(cx).stops;
            let has = match () {
                () if stops[0].is_focused(w) => Has::Before,
                () if stops[1].is_focused(w) => Has::After,
                () => Has::View,
            };
            let view = view.read(cx);
            assert_eq!(view.focus_handle(cx).is_focused(w), has == Has::View);
            (has, view.keyboard_link_target().map(str::to_owned))
        })
    }

    /// What the view told since this was asked last, and the keys that went on from it.
    fn told(&self, cx: &mut TestAppContext) -> (Vec<DocumentFlowEvent>, Vec<String>) {
        self.between.update(cx, |b, _| {
            (
                std::mem::take(&mut b.events),
                std::mem::take(&mut b.went_on),
            )
        })
    }

    /// Presses the keys, and whether the view asked to be drawn again, which it may do more than once.
    fn draws(&self, cx: &mut TestAppContext, key: &str) -> bool {
        let asked = |cx: &mut TestAppContext| self.between.read_with(cx, |b, _| b.asked);
        let before = asked(cx);
        self.press(cx, key);
        asked(cx) > before
    }

    fn scroll(&self, cx: &mut TestAppContext, lines: i64) {
        (self.view).update(cx, |v, cx| v.scroll_by(Lu::whole_px(38 * lines), cx));
    }

    /// The rings and the grounds a frame shows.
    fn rings(&self, cx: &mut TestAppContext) -> [usize; 2] {
        let colors = Theme::default().colors;
        self.frame(cx, |w, cx| {
            w.render_frame(cx);
            let quads = w.painted_quads();
            [colors.link_ring, colors.link_ground].map(|c| {
                let c = gpui_kit::Hsla::from(gpui_kit::rgba(c.0));
                let of_it = quads.iter().filter(|q| q.background.as_solid() == Some(c));
                of_it.count()
            })
        })
    }
}

fn link_line(href: &str) -> DocBlock {
    let spans = [InlineSpan::text("Go to "), InlineSpan::link(href, "this")];
    DocBlock::paragraph(spans)
}

/// Three links at the top, one far below, and one at the end.
fn with_links() -> Document {
    let lines = (0..60).map(|n| match n {
        1..4 | 40 | 59 => link_line(&format!("/{n}")),
        _ => DocBlock::text(format!("Line {n}")),
    });
    Document::new().blocks(lines)
}

fn clicked(href: &str, split: bool) -> DocumentFlowEvent {
    let href = href.to_owned();
    DocumentFlowEvent::LinkClicked { href, split }
}

#[gpui_kit::test]
fn tab_goes_from_link_to_link_and_then_on(cx: &mut TestAppContext) {
    let keys = Keys::open(cx, with_links());
    let at = |has: Has, link: &str| (has, Some(link.to_owned()));
    let scrolled = |cx: &mut TestAppContext| {
        (keys.view).read_with(cx, |v, _| v.flow().scroll_offset() > Lu::ZERO)
    };
    // It comes to the view with the first link in view, and goes on to what is after the view.
    for link in ["/1", "/2", "/3"] {
        assert_eq!(keys.press(cx, "tab"), at(Has::View, link));
        assert!(!scrolled(cx));
    }
    assert_eq!(keys.press(cx, "tab"), at(Has::View, "/40"));
    assert!(scrolled(cx));
    assert_eq!(keys.press(cx, "tab"), at(Has::View, "/59"));
    assert_eq!(keys.press(cx, "tab"), (Has::After, None));
    // And back again, from the last one in view.
    for link in ["/59", "/40", "/3", "/2", "/1"] {
        assert_eq!(keys.press(cx, "shift-tab"), at(Has::View, link));
    }
    assert_eq!(keys.press(cx, "shift-tab"), (Has::Before, None));
    // In view is what the reader scrolled to: here nothing with a link.
    let lines =
        |v: &mut DocumentFlow, cx: &mut Context<_>, n: i64| v.scroll_by(Lu::whole_px(38 * n), cx);
    keys.view.update(cx, |v, cx| lines(v, cx, 10));
    assert_eq!(keys.press(cx, "tab"), at(Has::View, "/40"));
    // A view that got the focus in another way begins with the next key.
    for (key, link) in [("tab", "/1"), ("shift-tab", "/3")] {
        keys.view.update(cx, |v, cx| {
            v.leave_link(cx);
            lines(v, cx, -60);
        });
        keys.focus(cx, Has::Before);
        keys.focus(cx, Has::View);
        assert_eq!(
            keys.view
                .read_with(cx, |v, _| v.flow().keyboard_link().cloned()),
            None
        );
        assert_eq!(keys.press(cx, key), at(Has::View, link));
    }
    keys.view.update(cx, |v, cx| v.leave_link(cx));
    keys.focus(cx, Has::Before);
    assert_eq!(keys.press(cx, "ctrl-tab"), (Has::View, None));
    // And one that shift-tab comes to with the last in view, wherever its first is.
    keys.view.update(cx, |v, cx| v.leave_link(cx));
    keys.focus(cx, Has::After);
    assert_eq!(keys.press(cx, "shift-tab"), at(Has::View, "/3"));
    // None of this is anybody's business but the view's, and it took every key it did something for.
    assert_eq!(keys.told(cx), (vec![], vec![]));
    // A document without links is a stop like any other, for its other keys.
    keys.view.update(cx, |v, cx| {
        v.set_document(Document::new().block(DocBlock::text("No link.")), cx)
    });
    keys.focus(cx, Has::Before);
    for key in ["tab", "shift-tab"] {
        assert_eq!(
            keys.press(cx, key).0,
            if key == "tab" { Has::View } else { Has::Before }
        );
    }
    keys.focus(cx, Has::View);
    assert_eq!(keys.press(cx, "tab"), (Has::After, None));
}

#[gpui_kit::test]
fn a_tab_that_comes_back_to_the_view_shows_where_the_keyboard_is(cx: &mut TestAppContext) {
    let keys = Keys::open(cx, with_links());
    for (key, from) in [("tab", Has::Before), ("shift-tab", Has::After)] {
        keys.view.update(cx, |v, cx| v.leave_link(cx));
        keys.scroll(cx, -60);
        keys.focus(cx, Has::Before);
        assert_eq!(keys.press(cx, "tab"), (Has::View, Some("/1".into())));
        // Something else takes the focus, and the reader goes on to another place meanwhile: with the
        // wheel, or to what they searched for.
        keys.focus(cx, from);
        keys.scroll(cx, 30);
        assert_eq!(keys.press(cx, key), (Has::View, Some("/40".into())));
        assert_eq!(keys.rings(cx), [1, 1], "{key}");
    }
    // The same when the focus comes back in another way: a link that is out of sight is none for Enter,
    // and the next Tab stays where the reader is.
    keys.focus(cx, Has::Before);
    keys.scroll(cx, -60);
    keys.focus(cx, Has::View);
    assert_eq!(keys.press(cx, "enter"), (Has::View, None));
    assert_eq!(keys.told(cx), (vec![], vec!["enter".to_owned()]));
    keys.scroll(cx, 30);
    assert_eq!(keys.press(cx, "tab"), (Has::View, Some("/40".into())));
    // Where every link is the other way there is nothing to show: it has the focus, and the next key
    // goes on.
    let lines = (0..60).map(|n| match n {
        20 | 40 => link_line(&format!("/{n}")),
        _ => DocBlock::text(format!("Line {n}")),
    });
    let keys = Keys::open(cx, Document::new().blocks(lines));
    keys.focus(cx, Has::After);
    assert_eq!(keys.press(cx, "shift-tab"), (Has::View, None));
    assert_eq!(keys.press(cx, "shift-tab"), (Has::Before, None));
    keys.scroll(cx, 60);
    assert_eq!(keys.press(cx, "tab"), (Has::View, None));
    assert_eq!(keys.press(cx, "tab"), (Has::After, None));
    // A view with no room to show anything has none in view either, and the keyboard goes through it.
    keys.between.update(cx, |b, cx| {
        b.height = px(0.);
        cx.notify();
    });
    keys.scroll(cx, -60);
    keys.focus(cx, Has::Before);
    for (key, link) in [
        ("tab", "/20"),
        ("tab", "/40"),
        ("shift-tab", "/20"),
        ("tab", "/40"),
    ] {
        assert_eq!(keys.press(cx, key), (Has::View, Some(link.into())));
    }
    assert_eq!(keys.press(cx, "tab"), (Has::After, None));
}

#[gpui_kit::test]
fn a_step_asks_for_a_frame_and_a_key_that_does_nothing_does_not(cx: &mut TestAppContext) {
    let keys = Keys::open(cx, with_links());
    keys.focus(cx, Has::View);
    // To the first link, to the next, and away from it.
    assert!(!keys.draws(cx, "secondary-enter"));
    assert!(keys.draws(cx, "tab"));
    assert!(keys.draws(cx, "tab"));
    assert!(!keys.draws(cx, "secondary-enter"));
    assert!(keys.draws(cx, "shift-tab"));
    assert_eq!(keys.press(cx, "shift-tab"), (Has::Before, None));
    let leaves = |cx: &mut TestAppContext| {
        let asked = |cx: &mut TestAppContext| keys.between.read_with(cx, |b, _| b.asked);
        let before = asked(cx);
        keys.view.update(cx, |v, cx| v.leave_link(cx));
        asked(cx) - before
    };
    assert_eq!(leaves(cx), 0);
    keys.press(cx, "tab");
    assert_eq!(leaves(cx), 1);
    // Past the last one it asks for the frame without a ring.
    let doc = Document::new().block(link_line("/only"));
    keys.view.update(cx, |v, cx| v.set_document(doc, cx));
    keys.focus(cx, Has::View);
    assert_eq!(keys.press(cx, "tab").1.as_deref(), Some("/only"));
    assert!(keys.draws(cx, "tab"));
}

#[gpui_kit::test]
fn keys_that_are_bound_twice_do_what_they_do_once(cx: &mut TestAppContext) {
    let keys = Keys::open(cx, with_links());
    cx.update(bind_keys);
    keys.scroll(cx, 60);
    assert_eq!(keys.press(cx, "tab"), (Has::View, Some("/59".into())));
    // The last link lets the key go on, and it does not begin again with the first in view.
    assert_eq!(keys.press(cx, "tab"), (Has::After, None));
    // Keys that somebody cleared are bound again.
    cx.update(|cx| {
        cx.clear_key_bindings();
        bind_keys(cx);
    });
    keys.focus(cx, Has::View);
    assert_eq!(keys.press(cx, "tab"), (Has::View, Some("/59".into())));
}

#[gpui_kit::test]
fn a_tab_that_nothing_takes_leaves_the_view_without_a_ring(cx: &mut TestAppContext) {
    // A window with nothing but the view, and no Tab of its own.
    let (handle, view) = open(
        cx,
        Document::new().blocks([link_line("/one"), link_line("/two")]),
    );
    let mut press = |key: &str| {
        cx.update_window(any(handle), |_, w, cx| w.press(key, cx))
            .unwrap();
        view.read_with(cx, |v, _| v.keyboard_link_target().map(str::to_owned))
    };
    for _ in 0..2 {
        assert_eq!(press("tab").as_deref(), Some("/one"));
        assert_eq!(press("tab").as_deref(), Some("/two"));
        assert_eq!(press("tab"), None);
    }
    assert_eq!(press("shift-tab").as_deref(), Some("/two"));
}

#[gpui_kit::test]
fn the_ring_shows_while_the_view_has_the_focus(cx: &mut TestAppContext) {
    let keys = Keys::open(cx, with_links());
    assert_eq!(keys.rings(cx), [0, 0]);
    keys.press(cx, "tab");
    assert_eq!(keys.press(cx, "tab").1.as_deref(), Some("/2"));
    assert_eq!(keys.rings(cx), [1, 1]);
    // It is what has the focus that assistive technology is told is the document.
    let document = keys.frame(cx, |w, _| w.find("document-flow"));
    assert_eq!(document.role(), Some(gpui_kit::Role::Document));
    assert_eq!(document.label(), Some("Document"));
    assert_eq!(document.focused(), Some(true));
    keys.view.update(cx, |v, cx| v.set_name("Two links", cx));
    let document = keys.frame(cx, |w, _| w.find("document-flow"));
    assert_eq!(document.label(), Some("Two links"));
    // Something else takes the focus: the keyboard is at that link still, when it is back.
    keys.focus(cx, Has::After);
    assert_eq!(keys.rings(cx), [0, 0]);
    let link = |cx: &mut TestAppContext| {
        (keys.view).read_with(cx, |v, _| v.keyboard_link_target().map(str::to_owned))
    };
    assert_eq!(link(cx).as_deref(), Some("/2"));
    keys.focus(cx, Has::View);
    assert_eq!(keys.rings(cx), [1, 1]);
    // Also with Tab.
    keys.focus(cx, Has::Before);
    assert_eq!(keys.press(cx, "tab"), (Has::View, Some("/2".into())));
    assert_eq!(keys.press(cx, "tab"), (Has::View, Some("/3".into())));
}

#[gpui_kit::test]
fn enter_follows_the_link_with_the_ring_else_goes_to_the_next_match(cx: &mut TestAppContext) {
    let keys = Keys::open(cx, with_links());
    // Nothing to do for the view: each of the keys goes on.
    keys.focus(cx, Has::View);
    let idle = [
        "enter",
        "shift-enter",
        "secondary-enter",
        "secondary-g",
        "secondary-shift-g",
    ];
    for key in idle {
        assert_eq!(keys.press(cx, key), (Has::View, None));
        assert_eq!(keys.told(cx), (vec![], vec![key.to_owned()]));
    }
    // A link has the ring: it is followed, and keeps it.
    let two = || (Has::View, Some("/2".to_owned()));
    keys.press(cx, "tab");
    assert_eq!(keys.press(cx, "tab"), two());
    assert_eq!(keys.press(cx, "enter"), two());
    assert_eq!(keys.told(cx), (vec![clicked("/2", false)], vec![]));
    assert_eq!(keys.press(cx, "secondary-enter"), two());
    assert_eq!(keys.told(cx), (vec![clicked("/2", true)], vec![]));
    // The same while something is searched for.
    let find = FindOptions::default();
    keys.view.update(cx, |v, cx| v.mark_find("Line", find, cx));
    let current = |cx: &mut TestAppContext| {
        keys.view
            .read_with(cx, |v, _| v.flow().find_summary().current)
    };
    assert_eq!(keys.press(cx, "enter"), two());
    assert_eq!(keys.told(cx), (vec![clicked("/2", false)], vec![]));
    assert_eq!(current(cx), None);
    // And without a ring Enter is for the matches.
    keys.view.update(cx, |v, cx| v.leave_link(cx));
    for (key, match_) in [
        ("enter", 0),
        ("enter", 1),
        ("shift-enter", 0),
        ("secondary-g", 1),
    ] {
        assert_eq!(keys.press(cx, key), (Has::View, None));
        assert_eq!(current(cx), Some(match_), "{key}");
        let (events, went_on) = keys.told(cx);
        assert!(
            matches!(events[..], [DocumentFlowEvent::FindUpdated(_)]),
            "{events:?}"
        );
        assert!(went_on.is_empty(), "{went_on:?}");
    }
    keys.press(cx, "secondary-enter");
    assert_eq!(keys.told(cx), (vec![], vec!["secondary-enter".to_owned()]));
}

#[gpui_kit::test]
fn a_link_is_followed_once_while_its_key_is_down(cx: &mut TestAppContext) {
    let keys = Keys::open(cx, with_links());
    // Each time it comes, `held` says whether the system tells that it is held: not all do.
    let hold = |cx: &mut TestAppContext, key: &str, held: bool| {
        keys.frame(cx, |w, cx| {
            w.key_down(key, false, cx);
            for _ in 0..3 {
                w.key_down(key, held, cx);
            }
        });
        keys.told(cx)
    };
    let release = |cx: &mut TestAppContext, key: &str| keys.frame(cx, |w, cx| w.key_up(key, cx));
    keys.press(cx, "tab");
    for (key, split) in [("enter", false), ("secondary-enter", true)] {
        for held in [true, false] {
            assert_eq!(hold(cx, key, held), (vec![clicked("/1", split)], vec![]));
            release(cx, key);
        }
    }
    // Where the key goes up unheard: macOS does not tell it while command is held, and what else takes
    // the focus hears of it.
    assert_eq!(hold(cx, "secondary-enter", true).0, [clicked("/1", true)]);
    keys.frame(cx, |w, cx| w.change_modifiers(Modifiers::shift(), cx));
    keys.frame(cx, |w, cx| w.change_modifiers(Modifiers::default(), cx));
    assert_eq!(hold(cx, "enter", true).0, [clicked("/1", false)]);
    keys.focus(cx, Has::After);
    release(cx, "enter");
    keys.focus(cx, Has::View);
    assert_eq!(hold(cx, "enter", true).0, [clicked("/1", false)]);
    release(cx, "enter");
    // Without a key, as from a menu, each time counts.
    for _ in 0..2 {
        keys.frame(cx, |w, cx| w.dispatch_action(Box::new(OpenLink), cx));
        assert_eq!(keys.told(cx).0, [clicked("/1", false)]);
    }
    // For the next match it goes on.
    keys.view.update(cx, |v, cx| {
        v.leave_link(cx);
        v.mark_find("Line", FindOptions::default(), cx);
    });
    hold(cx, "enter", true);
    let found = keys.view.read_with(cx, |v, _| v.flow().find_summary());
    assert_eq!(found.current, Some(3));
}

#[gpui_kit::test]
fn a_press_and_escape_take_the_ring_away_and_nothing_else_does(cx: &mut TestAppContext) {
    let keys = Keys::open(cx, with_links());
    // On the text of line 6, which is no link, 10 px below the top of the window.
    let plain = point(px(W / 2.), px(10. + 38. * 6. + 12.));
    keys.view.update(cx, |v, cx| v.select_all(cx));
    keys.told(cx);
    let press = |cx: &mut TestAppContext, button| {
        keys.frame(cx, |w, cx| {
            let down = MouseDownEvent {
                button,
                position: plain,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            };
            w.dispatch_event(down.to_platform_input(), cx);
            let up = MouseUpEvent {
                button,
                position: plain,
                modifiers: Modifiers::default(),
                click_count: 1,
            };
            w.dispatch_event(up.to_platform_input(), cx);
        });
        keys.view
            .read_with(cx, |v, _| v.flow().keyboard_link().is_some())
    };
    for button in [MouseButton::Right, MouseButton::Middle, MouseButton::Left] {
        // Going to a link says nothing of the selection, and is not told.
        let selected = keys.view.read_with(cx, |v, _| v.selected_text());
        assert!(selected.ends_with("Go to this"));
        keys.focus(cx, Has::View);
        assert_eq!(keys.press(cx, "tab").1.as_deref(), Some("/1"));
        assert_eq!(keys.told(cx), (vec![], vec![]));
        assert_eq!(keys.view.read_with(cx, |v, _| v.selected_text()), selected);
        assert!(!press(cx, button), "{button:?}");
        // Only the right one is told: it asks for a menu.
        let (told, _) = keys.told(cx);
        let menu = |e: &DocumentFlowEvent| matches!(e, DocumentFlowEvent::MenuAsked { .. });
        let menus = told.iter().filter(|e| menu(e)).count();
        assert_eq!(menus, usize::from(button == MouseButton::Right), "{told:?}");
    }
    assert_eq!(keys.press(cx, "tab").1.as_deref(), Some("/1"));
    // Keys that scroll and select leave it where it is.
    for key in ["down", "pagedown", "home", "secondary-a", "secondary-c"] {
        assert_eq!(keys.press(cx, key).1.as_deref(), Some("/1"), "{key}");
    }
    assert_eq!(keys.press(cx, "escape"), (Has::View, None));
    assert_eq!(keys.rings(cx), [0, 0]);
    assert_eq!(keys.view.read_with(cx, |v, _| v.selected_text()), "");
    // It takes the ring away also where nothing is selected, and without either it is for who is around.
    assert_eq!(keys.press(cx, "tab").1.as_deref(), Some("/1"));
    keys.told(cx);
    assert_eq!(keys.press(cx, "escape"), (Has::View, None));
    assert_eq!(keys.told(cx), (vec![], vec![]));
    keys.press(cx, "escape");
    assert_eq!(keys.told(cx), (vec![], vec!["escape".to_owned()]));
}

/// The key for a menu is about the link with the ring, whatever is selected, and the menu opens below its
/// last line.
#[gpui_kit::test]
fn a_menu_asked_for_with_the_key_is_about_the_link_with_the_ring(cx: &mut TestAppContext) {
    let long = "a link of so many words that it goes on ".repeat(8);
    let spans = [InlineSpan::text("Go to "), InlineSpan::link("/long", &long)];
    let doc = Document::new().blocks([link_line("/one"), DocBlock::paragraph(spans)]);
    let keys = Keys::open(cx, doc);
    keys.view.update(cx, |v, _| {
        let flow = v.flow_mut();
        flow.begin_selection(DocPos::new(0, 0), Granularity::Character);
        flow.extend_selection(DocPos::new(0, 3));
    });
    let mut menus = Vec::new();
    for (key, link) in [("tab", "/one"), ("tab", "/long")] {
        assert_eq!(keys.press(cx, key).1.as_deref(), Some(link));
        assert_eq!(keys.press(cx, "shift-f10").1.as_deref(), Some(link));
        // Where the ground of its last line ends, on the left.
        let ground = gpui_kit::Hsla::from(gpui_kit::rgba(Theme::default().colors.link_ground.0));
        let corner = keys.frame(cx, |w, _| {
            let scale = w.scale_factor();
            let quads = w.painted_quads();
            let mut lines = quads
                .iter()
                .filter(|q| q.background.as_solid() == Some(ground));
            let last = lines.next_back().expect("it has the ring").bounds;
            last.bottom_left().map(|at| px(at.as_f32() / scale))
        });
        let (told, _) = keys.told(cx);
        let [DocumentFlowEvent::MenuAsked { position, link: of }] = &told[..] else {
            panic!("{told:?}");
        };
        assert_eq!(of.as_deref(), Some(link));
        assert!(
            (position.x - corner.x).abs() < px(1.),
            "{position:?}, {corner:?}"
        );
        assert!(
            (position.y - corner.y).abs() < px(1.),
            "{position:?}, {corner:?}"
        );
        menus.push(*position);
    }
    // The long one begins where the short one does, and its last line at the column's left.
    assert!(menus[1].x < menus[0].x && menus[1].y > menus[0].y + px(60.));
    assert_eq!(keys.view.read_with(cx, |v, _| v.selected_text()), "Go ");
}

// --- A text outside a document ---------------------------------------------------------------

/// A paragraph `width` wide in a column, its link covered by a box that counts its clicks.
struct Texts {
    views: TextViews,
    width: f32,
    clicks: std::rc::Rc<std::cell::Cell<u32>>,
}

impl Render for Texts {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::{StatefulInteractiveElement as _, TestSupportExt as _};
        use rweb_flow::flat::style::{LINK, STRONG};
        let clicks = self.clicks.clone();
        let boxed = |id: &'static str, t: TextView| div().id(id).test_support().child(t);
        div()
            .w(px(self.width))
            .flex()
            .flex_col()
            .text_size(px(10.))
            .line_height(px(15.))
            .child(boxed(
                "plain",
                TextView::new(&self.views, None, [("one line", 0)]),
            ))
            .child(boxed(
                "mixed",
                TextView::new(
                    &self.views,
                    None,
                    [
                        ("Some text that is ", 0),
                        ("strong", STRONG),
                        (" and then ", 0),
                        ("a link of several words", LINK),
                        (" to the end.", 0),
                    ],
                )
                .over(3, move |i, s| {
                    let clicks = clicks.clone();
                    div()
                        .id(("part", i))
                        .test_support()
                        .w(s.width)
                        .h(s.height)
                        .on_click(move |_, _, _| clicks.set(clicks.get() + 1))
                        .into_any_element()
                }),
            ))
            .child(boxed(
                "heading",
                TextView::new(&self.views, Some(1), [("Title", 0)]),
            ))
            .child(boxed(
                "sized",
                TextView::new(&self.views, Some(1), [("Title", 0)]).sized(true),
            ))
    }
}

#[gpui_kit::test]
fn a_text_wraps_in_its_column_and_its_link_is_where_its_words_are(cx: &mut TestAppContext) {
    let clicks = std::rc::Rc::<std::cell::Cell<u32>>::default();
    let c = clicks.clone();
    let handle = cx.open_window(size(px(W), px(H)), move |window, _| Texts {
        views: TextViews::new(window),
        width: 700.,
        clicks: c,
    });
    let any: AnyWindowHandle = handle.into();
    let draw = |cx: &mut TestAppContext, width: f32| {
        handle
            .update(cx, |t, _, cx| {
                t.width = width;
                cx.notify();
            })
            .unwrap();
        cx.update_window(any, |_, w, cx| {
            w.render_frame(cx);
            let of = |id: &'static str| w.find(id).bounds();
            let parts: Vec<_> = (0..4usize)
                .filter_map(|i| w.try_find(("part", i)))
                .map(|p| p.bounds())
                .collect();
            (of("plain"), of("mixed"), of("heading"), of("sized"), parts)
        })
        .unwrap()
    };
    // Wide: every text is one line, a heading at twice the size, and the link in the middle.
    let (plain, mixed, heading, sized, parts) = draw(cx, 700.);
    assert_eq!(plain.size.height, px(15.));
    assert_eq!(mixed.size.height, px(15.));
    assert_eq!((heading.size.height, sized.size.height), (px(30.), px(15.)));
    assert_eq!(parts.len(), 1);
    assert!(parts[0].left() > mixed.left() && parts[0].right() < mixed.right());
    // Narrow, ending a little past the middle of the link: the runs wrap as one text, so the
    // link begins on the line the words before it end, and goes on at the start of the next.
    let narrow = parts[0].left() - mixed.left() + parts[0].size.width * 0.6;
    let (_, mixed, _, _, parts) = draw(cx, f32::from(narrow));
    let lines = (f32::from(mixed.size.height) / 15.).round() as usize;
    assert!(lines >= 2, "{mixed:?}");
    assert_eq!(parts.len(), 2, "{parts:?}");
    assert!(parts[0].left() > mixed.left(), "after the words before it");
    assert_eq!(parts[1].left(), mixed.left(), "at the start of a line");
    assert_eq!(parts[1].top() - parts[0].top(), px(15.));
    // Both parts are the link; the words before it are not.
    cx.update_window(any, |_, w, cx| {
        w.click(("part", 0usize), cx);
        w.click(("part", 1usize), cx);
        w.click_at("mixed", point(px(5.), px(5.)), cx);
    })
    .unwrap();
    assert_eq!(clicks.get(), 2);
}

/// A text on two lines, code and a red box over a link in it, with what is marked in it.
struct Marked {
    views: TextViews,
    /// Where each mark starts and ends.
    marks: Vec<(u32, u32)>,
    current: Option<usize>,
    /// Where the current mark is, by where the text said to be.
    told: std::rc::Rc<std::cell::RefCell<Vec<Bounds<Pixels>>>>,
}

const RED: u32 = 0xff0000ff;

impl Render for Marked {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::TestSupportExt as _;
        use rweb_flow::flat::style::{CODE, LINK};
        let told = self.told.clone();
        let current = self.current.and_then(|c| self.marks.get(c)).copied();
        let to_px = |l: Lu| px(l.to_px());
        let runs = [("One ", 0), ("code", CODE), ("\n", 0), ("link", LINK)];
        let text = TextView::new(&self.views, None, runs)
            .over(3, |_, s| {
                let red = div().w(s.width).h(s.height).bg(gpui_kit::rgba(RED));
                red.into_any_element()
            })
            .marks(self.marks.iter().map(|m| m.0..m.1), self.current)
            .on_placed(move |text, at| {
                let (text, at) = (text.in_width(at.size.width), at.origin);
                let first = current.and_then(|(from, to)| text.rects(from..to).first().copied());
                told.borrow_mut().extend(first.map(|r| {
                    let place = at + point(to_px(r.x), to_px(r.y));
                    Bounds::new(place, size(to_px(r.w), to_px(r.h)))
                }));
            });
        let text = div().id("text").test_support().child(text);
        div().p(px(20.)).flex().child(text)
    }
}

#[gpui_kit::test]
fn a_text_shows_its_marks_and_says_where_the_current_one_is(cx: &mut TestAppContext) {
    let told = std::rc::Rc::<std::cell::RefCell<Vec<Bounds<Pixels>>>>::default();
    let t = told.clone();
    let handle = cx.open_window(size(px(W), px(H)), move |window, _| Marked {
        views: TextViews::new(window),
        marks: Vec::new(),
        current: None,
        told: t,
    });
    let any: AnyWindowHandle = handle.into();
    let colors = Theme::default().colors;
    // Where the text is, its boxes from back to front, and where the current mark was said to be.
    let draw = |cx: &mut TestAppContext, marks: &[(u32, u32)], current| {
        let marks = marks.to_vec();
        let set = handle.update(cx, |m, _, cx| {
            (m.marks, m.current) = (marks, current);
            cx.notify();
        });
        set.unwrap();
        cx.update_window(any, |_, w, cx| {
            told.borrow_mut().clear();
            w.render_frame(cx);
            let scale = w.scale_factor();
            let quads: Vec<_> = (w.painted_quads().into_iter())
                .filter_map(|q| Some((q.background.as_solid()?, q.bounds)))
                .collect();
            let last = told.borrow().last().map(|at| at.scale(scale));
            (w.find("text").bounds(), quads, last)
        })
        .unwrap()
    };
    let hsla = |c: Color| gpui_kit::Hsla::from(gpui_kit::rgba(c.0));
    let of = |quads: &[(gpui_kit::Hsla, _)]| quads.iter().map(|(c, _)| *c).collect::<Vec<_>>();
    let (unmarked, quads, at) = draw(cx, &[], Some(0));
    let (red, code) = (gpui_kit::rgba(RED).into(), hsla(colors.code_background));
    let (current, other) = (hsla(colors.find_current), hsla(colors.find_match));
    let line = hsla(colors.link);
    assert_eq!((of(&quads), at), (vec![red, code, line], None));
    // From the code on the first line over the end of it, and the link: over the backgrounds and
    // what lies over the text, and nothing moves.
    let marks = [(4, 9), (9, 13)];
    let (marked, quads, at) = draw(cx, &marks, Some(1));
    assert_eq!(marked, unmarked);
    assert_eq!(of(&quads), [red, code, other, current, line]);
    let bounds = |c| quads.iter().find(|q| q.0 == c).unwrap().1;
    assert_eq!(
        (bounds(code), bounds(red)),
        (bounds(other), bounds(current))
    );
    // It is told in the window, whatever the text is in (boxes are drawn at whole pixels).
    let is_at = |at: Option<Bounds<gpui_kit::ScaledPixels>>, drawn: Bounds<_>| {
        let at = at.unwrap();
        let near = |a: Point<gpui_kit::ScaledPixels>, b: Point<_>| {
            (a.x - b.x).0.abs() <= 1. && (a.y - b.y).0.abs() <= 1.
        };
        assert!(near(at.origin, drawn.origin), "{at:?} {drawn:?}");
        assert!(
            near(at.bottom_right(), drawn.bottom_right()),
            "{at:?} {drawn:?}"
        );
    };
    is_at(at, bounds(current));
    assert!(bounds(current).top() > bounds(other).top());
    // One on two lines is where it begins.
    let (_, quads, at) = draw(cx, &[(0, 13)], Some(0));
    let first = quads.iter().find(|q| q.0 == current).unwrap().1;
    assert_eq!(of(&quads).iter().filter(|c| **c == current).count(), 2);
    is_at(at, first);
    // Nothing is told without a current mark, or of one that the text does not have.
    for current in [None, Some(2)] {
        let (_, quads, at) = draw(cx, &marks, current);
        let expected = [red, code, other, other, line];
        assert_eq!((of(&quads), at), (expected.to_vec(), None));
    }
    for past in [(10, 14), (40, 50)] {
        let (_, quads, at) = draw(cx, &[past], Some(0));
        assert_eq!((of(&quads), at), (vec![red, code, line], None), "{past:?}");
    }
}

/// A text with a tab and a link in it at the size of the element around it.
struct AtSize {
    views: TextViews,
    size: f32,
    /// How high its lines are.
    line: gpui_kit::DefiniteLength,
    /// Where its tab, its link and all of it are.
    told: std::rc::Rc<std::cell::RefCell<Vec<Rect>>>,
}

impl Render for AtSize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        use rweb_flow::flat::style::{CODE, LINK};
        let told = self.told.clone();
        let runs = [("a\t", CODE), ("link\n", LINK), ("struck", 0)];
        let text = TextView::new(&self.views, None, runs).on_placed(move |text, at| {
            let text = text.in_width(at.size.width);
            let all = Rect::new(Lu::ZERO, Lu::ZERO, text.width(), text.height());
            *told.borrow_mut() = [text.rects(1..2), text.rects(2..6), vec![all]].concat();
        });
        let around = div().text_size(px(self.size)).line_height(self.line);
        div().flex().child(around.child(text))
    }
}

#[gpui_kit::test]
fn all_of_a_text_is_as_large_as_the_text_around_it(cx: &mut TestAppContext) {
    let told = std::rc::Rc::<std::cell::RefCell<Vec<Rect>>>::default();
    let t = told.clone();
    let handle = cx.open_window(size(px(W), px(H)), move |window, _| AtSize {
        views: TextViews::new(window),
        size: 64.,
        line: px(102.4).into(),
        told: t,
    });
    let line = gpui_kit::Hsla::from(gpui_kit::rgba(Theme::default().colors.link.0));
    // Where its parts are, and the line under the link.
    let draw = |cx: &mut TestAppContext, size: f32, line_height: gpui_kit::DefiniteLength| {
        let set = handle.update(cx, |s, _, cx| {
            (s.size, s.line) = (size, line_height);
            cx.notify();
        });
        set.unwrap();
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            let scale = w.scale_factor();
            let quads = w.painted_quads();
            let under = quads
                .iter()
                .find(|q| q.background.as_solid() == Some(line))
                .unwrap();
            let y = under.bounds.origin.y.0 / scale;
            (told.borrow().clone(), y, under.bounds.size.height.0 / scale)
        })
        .unwrap()
    };
    let (parts, below, thick) = draw(cx, 64., px(102.4).into());
    assert_eq!((parts.len(), thick), (3, 4.), "{parts:?}");
    // Its share of that, also where a line of it is no whole number of pixels high.
    for size in [48, 24, 20, 16, 12, 9] {
        let (there, y, line) = draw(cx, size as f32, px(1.6 * size as f32).into());
        for (a, b) in parts.iter().zip(&there) {
            let near = |a: Lu, b: Lu| (a.scale(size, 64) - b).0.abs() <= 8;
            let is_its_share = near(a.x, b.x) && near(a.y, b.y) && near(a.w, b.w) && near(a.h, b.h);
            assert!(is_its_share, "{a:?} {b:?} at {size}");
        }
        // Boxes are drawn at whole pixels of the display, and a line is never thinner than one of the page.
        let share = |of: f32| of * size as f32 / 64.;
        assert!((y - share(below)).abs() <= 0.5, "{y} at {size}");
        assert_eq!(line, share(thick).round().max(1.), "at {size}");
    }
    // As a share of the text's size it is what the toolkit's own texts make of that, a whole number. The
    // theme has it in whole percents of the size.
    let (parts, ..) = draw(cx, 15., gpui_kit::relative(1.7));
    let off = parts[2].h - Lu::whole_px(26) * 2;
    assert!(off.0.abs() <= 10, "{off:?}");
}

/// Where a line falls between the pixels of the display makes none thicker than the others.
#[gpui_kit::test]
fn the_lines_of_a_document_are_equally_thick_at_every_size(cx: &mut TestAppContext) {
    let mut table = TableBlock::new(["One", "Another"]);
    for _ in 0..5 {
        table = table.row(["its row", "its other cell"]);
    }
    let mut doc = Document::new().block(DocBlock::Table(table));
    for _ in 0..5 {
        doc = doc.block(DocBlock::Rule).block(link_line("/a"));
    }
    let (h, view) = open(cx, doc);
    let colors = Theme::default().colors;
    let colors = [colors.rule, colors.link].map(|c| gpui_kit::Hsla::from(gpui_kit::rgba(c.0)));
    for percent in [100, 110, 125, 150, 175, 200, 67] {
        let theme = Theme::default().scaled(percent, 100);
        view.update(cx, |v, cx| v.set_theme(theme, cx));
        frame(cx, h);
        let thick = cx.update_window(any(h), |_, w, _| {
            let scale = w.scale_factor();
            let quads = w.painted_quads().into_iter();
            let lines =
                quads.filter(|q| q.background.as_solid().is_some_and(|c| colors.contains(&c)));
            let thick = lines.map(|q| q.bounds.size.width.0.min(q.bounds.size.height.0) / scale);
            thick.collect::<Vec<_>>()
        });
        let thick = thick.unwrap();
        assert!(thick.len() > 10, "{percent}: {thick:?}");
        let expected = (percent as f32 / 100.).round().max(1.);
        assert!(
            thick.iter().all(|line| *line == expected),
            "{percent}: {thick:?}"
        );
    }
}

/// Where a text is, and how high its lines are together.
type Placed = (Bounds<Pixels>, Lu);

/// Something and below it a text, which is told of while the layout is asked for.
struct Told {
    views: TextViews,
    /// The text, and the id its box has in the window's layout.
    laid: std::rc::Rc<std::cell::RefCell<Option<(LaidText, LayoutId)>>>,
    /// As the box above it finds it, and as the text says it of itself.
    seen: std::rc::Rc<std::cell::RefCell<Vec<Placed>>>,
}

impl Render for Told {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (laid, found) = (self.laid.clone(), self.seen.clone());
        let above = canvas(
            move |_, window, _| {
                let (text, id) = laid.borrow_mut().take().expect("the text was laid out");
                let at = window.layout_bounds(id);
                let height = text.in_width(at.size.width).height();
                found.borrow_mut().push((at, height));
            },
            |_, _, _, _| {},
        );
        let (laid, said) = (self.laid.clone(), self.seen.clone());
        let words = "one two three four five six seven eight";
        let text = TextView::new(&self.views, None, [(words, 0)])
            .on_laid(move |text, id| *laid.borrow_mut() = Some((text.clone(), id)))
            .on_placed(move |text, at| {
                let height = text.in_width(at.size.width).height();
                said.borrow_mut().push((at, height));
            });
        let column = div().p(px(11.)).w(px(120.)).flex().flex_col();
        column.child(above.h(px(30.))).child(text)
    }
}

/// Who is drawn before a text can go by its lines: where these will be is known as soon as all is laid out.
#[gpui_kit::test]
fn a_text_is_told_of_before_anything_is_placed(cx: &mut TestAppContext) {
    let seen = std::rc::Rc::<std::cell::RefCell<Vec<_>>>::default();
    let told = seen.clone();
    let handle = cx.open_window(size(px(W), px(H)), move |window, _| Told {
        views: TextViews::new(window),
        laid: Default::default(),
        seen: told,
    });
    cx.update_window(handle.into(), |_, w, cx| {
        seen.borrow_mut().clear();
        w.render_frame(cx);
    })
    .unwrap();
    let seen = seen.borrow();
    let [(found, height), said] = seen[..] else {
        panic!("{seen:?}");
    };
    assert_eq!((found, height), said);
    assert_eq!(found.origin, point(px(11.), px(41.)));
    assert!((found.size.height - px(height.to_px())).abs() <= px(1.));
    assert!(found.size.height > px(40.), "on several lines: {found:?}");
}
