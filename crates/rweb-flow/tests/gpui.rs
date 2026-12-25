//! The GPUI element in a headless window. Runs with `cargo test --features gpui-test`.

#![cfg(feature = "gpui-test")]

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Context, Entity, Focusable as _, InputEvent as _,
    InteractiveElement as _, IntoElement, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement as _, Pixels, Point, Render, ScrollDelta, ScrollEvent, Styled as _,
    TestAppContext, TouchPhase, Window, WindowHandle, div, point, px, size,
};
use rweb::doc::{DocBlock, Document, InlineSpan};
use rweb_flow::find::FindOptions;
use rweb_flow::flow::{BlockHeight, FindSummary, Painter};
use rweb_flow::gpui::{DocumentFlow, DocumentFlowEvent, DragState, TextView, TextViews};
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
    cx.update(rweb_flow::gpui::init);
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
        f.paint(&mut r);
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
            .on_placed(move |text, at, _, _| {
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
