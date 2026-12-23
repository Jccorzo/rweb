//! What a page shows over itself (`docs/VIEW.md`, section 18) and its timers (`docs/GUEST.md`,
//! section 4) in the window: the example's page of an order's shipping, run by its guest and driven
//! by its server, and a page of the fixture's of what does not fit.

use gpui_kit::{Pixels, Role, ScrollDelta, point};
use rweb_browser::tip::REST;
use rweb_example_orders::orders::{SAID, TICK};
use rweb_view::overlay::OverlayKind;

use super::*;

/// Opens the page of an order's shipping, running, on a clock the test turns.
async fn open_shipping(cx: &mut TestAppContext, on: On) -> (Harness, tokio::runtime::Runtime) {
    let (server, origin) = serve_on(on);
    let h = open_clocked(cx, network());
    h.update(cx, |w, cx| {
        w.submit(&format!("{origin}/orders/1/shipping"), cx)
    });
    h.ready(cx).await;
    (h, server)
}

/// The keys of what is open, in the order it was opened, by the page's controls.
fn open_now(h: &Harness, cx: &mut TestAppContext) -> Vec<String> {
    h.update(cx, |w, _| match w.active_mut().render() {
        PageView::Page {
            output: PageOutput::Element(f),
            ..
        } => (f.controls().open_overlays())
            .map(|id| f.tree().get(id).unwrap().props().key().unwrap().to_owned())
            .collect(),
        _ => panic!("no page"),
    })
}

/// Of `ids`, those the page area draws.
fn drawn<'a>(h: &Harness, cx: &mut TestAppContext, ids: &[&'a str]) -> Vec<&'a str> {
    h.frame(cx, |_, _| ());
    h.frame(cx, |w, _| {
        let page = w.within("page");
        let mut ids = ids.to_vec();
        ids.retain(|id| {
            page.try_find(gpui_kit::ElementId::from(id.to_string()))
                .is_some()
        });
        ids
    })
}

/// Whether the page's element `id` has the keyboard focus, and is drawn.
fn focused(h: &Harness, cx: &mut TestAppContext, id: &'static str) -> bool {
    h.frame(cx, |_, _| ());
    h.frame(cx, |w, _| {
        let found = w.within("page").try_find(id);
        found.is_some_and(|e| e.focused() == Some(true))
    })
}

/// Where the page's element `id` is.
fn at(h: &Harness, cx: &mut TestAppContext, id: &'static str) -> Bounds<Pixels> {
    h.frame(cx, |_, _| ());
    h.frame(cx, |w, _| w.within("page").find(id).bounds())
}

/// Whether two lengths are the same but for the rounding to the display's pixels.
fn near(a: Pixels, b: Pixels) -> bool {
    (a - b).abs() <= px(1.)
}

/// Presses the mouse in the middle of the page's element `id`, whatever is over it there.
fn press_at(h: &Harness, cx: &mut TestAppContext, id: &'static str) {
    use gpui_kit::{InputEvent as _, MouseButton, MouseDownEvent, MouseUpEvent};
    let position = at(h, cx, id).center();
    h.frame(cx, |w, cx| {
        let down = MouseDownEvent {
            button: MouseButton::Left,
            position,
            click_count: 1,
            ..Default::default()
        };
        w.dispatch_event(down.to_platform_input(), cx);
    });
    h.frame(cx, |w, cx| {
        let up = MouseUpEvent {
            button: MouseButton::Left,
            position,
            click_count: 1,
            ..Default::default()
        };
        w.dispatch_event(up.to_platform_input(), cx);
    });
    h.frame(cx, |_, _| ());
}

const OVER: [&str; 3] = ["choices", "carrier", "sure"];

#[gpui_kit::test]
async fn a_menu_is_walked_with_the_keys_and_closes_with_no_call_of_the_page(
    cx: &mut TestAppContext,
) {
    for on in On::BOTH {
        let (h, _server) = open_shipping(cx, on).await;
        let start = calls(&h, cx);
        assert!(drawn(&h, cx, &OVER).is_empty(), "nothing is open");
        h.click(cx, "more");
        assert_eq!(drawn(&h, cx, &OVER), ["choices"]);
        assert!(focused(&h, cx, "hold"), "its first item has it");
        // Below what opened it, and over what is there.
        let (opener, menu) = (at(&h, cx, "more"), at(&h, cx, "choices"));
        assert!(near(menu.left(), opener.left()) && near(menu.top(), opener.bottom()));
        h.frame(cx, |w, _| {
            let page = w.within("page");
            assert_eq!(page.find("choices").role(), Some(Role::Menu));
            assert_eq!(
                page.find("choices").label(),
                Some("What to do with the parcel")
            );
            for (id, role) in [
                ("hold", Role::MenuItem),
                ("return", Role::MenuItem),
                ("tell", Role::MenuItemCheckBox),
                ("order", Role::MenuItem),
            ] {
                assert_eq!(page.find(id).role(), Some(role), "{id}");
            }
            assert_eq!(page.find("more").expanded(), Some(true));
        });
        for (key, to) in [
            ("up", "order"),
            ("down", "hold"),
            ("end", "order"),
            ("home", "hold"),
            ("s", "return"),
            ("s", "order"),
            ("t", "tell"),
        ] {
            h.press(cx, key, 1);
            assert!(focused(&h, cx, to), "{key} goes to {to}");
        }
        h.press(cx, "escape", 1);
        assert!(drawn(&h, cx, &OVER).is_empty());
        assert!(focused(&h, cx, "more"), "where it was");
        // Its button closes it too, and so does a press anywhere else.
        h.click(cx, "more");
        h.click(cx, "more");
        assert!(drawn(&h, cx, &OVER).is_empty());
        h.click(cx, "more");
        assert_eq!(drawn(&h, cx, &OVER), ["choices"]);
        press_at(&h, cx, "title");
        assert!(drawn(&h, cx, &OVER).is_empty());
        assert_eq!(calls(&h, cx), start);

        // Its items do what they do anywhere: a checkbox stays the browser's, a button clicks.
        h.click(cx, "more");
        h.press(cx, "t", 1);
        h.press(cx, "space", 1);
        h.until(cx, "it is on", |w, _| {
            shown(w, "tell") == Some(rweb_view::ControlValue::Checked(true))
        })
        .await;
        assert!(open_now(&h, cx).is_empty(), "it closed");
        h.click(cx, "more");
        h.press(cx, "enter", 1);
        h.until(cx, "it is held", |w, _| {
            button(w, "place") == "It is held at the river depot."
        })
        .await;
        assert!(drawn(&h, cx, &OVER).is_empty());
        assert!(focused(&h, cx, "more"));
    }
}

#[gpui_kit::test]
async fn a_dialog_takes_every_press_and_key_and_gives_the_focus_back(cx: &mut TestAppContext) {
    for on in On::BOTH {
        let (h, _server) = open_shipping(cx, on).await;
        let start = calls(&h, cx);
        h.click(cx, "more");
        h.click(cx, "return");
        assert_eq!(drawn(&h, cx, &OVER), ["sure"], "the menu closed");
        assert!(focused(&h, cx, "keep"));
        // In the middle of the page area, and inside it.
        let dialog = at(&h, cx, "sure");
        let area = h.frame(cx, |w, _| w.find("page").bounds());
        assert!(near(dialog.center().x, area.center().x));
        assert!(near(dialog.center().y, area.center().y));
        h.frame(cx, |w, _| {
            let found = w.within("page").find("sure");
            assert_eq!(found.role(), Some(Role::Dialog));
            assert_eq!(found.label(), Some("Send the parcel back?"));
        });
        // What is behind it takes no press, and Tab stays in it.
        press_at(&h, cx, "follow");
        assert_eq!(
            open_now(&h, cx),
            ["sure"],
            "a press beside it does not close it"
        );
        for (key, to) in [
            ("tab", "back"),
            ("tab", "keep"),
            ("shift-tab", "back"),
            ("shift-tab", "keep"),
        ] {
            h.press(cx, key, 1);
            assert!(focused(&h, cx, to), "{key} goes to {to}");
        }
        h.press(cx, "escape", 1);
        assert!(drawn(&h, cx, &OVER).is_empty());
        assert!(focused(&h, cx, "more"), "what opened the menu it was in");
        assert_eq!(calls(&h, cx), start);
        assert_eq!(h.update(cx, |w, _| button(w, "follow")), "Follow it");

        // With the keyboard alone; and the button that says yes tells the page.
        h.press(cx, "enter", 1);
        h.press(cx, "down", 1);
        h.press(cx, "enter", 1);
        assert!(focused(&h, cx, "keep"));
        h.press(cx, "enter", 1);
        assert!(drawn(&h, cx, &OVER).is_empty());
        assert_eq!(calls(&h, cx), start);
        h.press(cx, "enter", 1);
        h.press(cx, "down", 1);
        h.press(cx, "enter", 1);
        h.press(cx, "tab", 1);
        h.press(cx, "space", 1);
        h.until(cx, "it goes back", |w, _| {
            button(w, "place") == "It is on its way back."
        })
        .await;
        assert!(drawn(&h, cx, &OVER).is_empty());
        assert!(focused(&h, cx, "more"));
    }
}

#[gpui_kit::test]
async fn a_popover_is_beside_its_anchor_and_leaves_the_focus(cx: &mut TestAppContext) {
    let (h, _server) = open_shipping(cx, On::Guest).await;
    let start = calls(&h, cx);
    h.click(cx, "who");
    assert_eq!(drawn(&h, cx, &OVER), ["carrier"]);
    assert!(focused(&h, cx, "who"));
    let (opener, words) = (at(&h, cx, "who"), at(&h, cx, "carrier"));
    assert!(near(words.left(), opener.right()) && near(words.top(), opener.top()));
    // A press in it leaves it, one on its button closes it, and so does one outside.
    press_at(&h, cx, "carrier");
    assert_eq!(open_now(&h, cx), ["carrier"]);
    h.click(cx, "who");
    assert!(open_now(&h, cx).is_empty());
    h.click(cx, "who");
    press_at(&h, cx, "title");
    assert!(open_now(&h, cx).is_empty());
    // Opening a menu closes it.
    h.click(cx, "who");
    h.click(cx, "more");
    assert_eq!(drawn(&h, cx, &OVER), ["choices"]);
    assert_eq!(calls(&h, cx), start);
}

#[gpui_kit::test]
async fn what_shows_over_a_page_is_cut_by_the_page_area_alone(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    fixture::serve(&server, "/over", "/over", CapabilityMask::EMPTY);
    go(&h, cx, "/over");
    h.ready(cx).await;
    let start = calls(&h, cx);
    let area = h.frame(cx, |w, _| w.find("page").bounds());

    // Declared in a container that scrolls, it is beside its anchor and not cut by the container.
    h.click(cx, "open");
    let (around, opener, words) = (at(&h, cx, "box"), at(&h, cx, "open"), at(&h, cx, "words"));
    assert!(near(words.top(), opener.bottom()));
    assert!(words.bottom() > around.bottom() + px(100.));
    // It goes with its anchor, and closes when that is out of sight.
    let turn = |h: &Harness, cx: &mut TestAppContext, down: f32| {
        h.frame(cx, |w, cx| {
            let by = ScrollDelta::Pixels(point(px(0.), px(-down)));
            w.within("page").scroll("ask", by, cx);
        });
        h.frame(cx, |_, _| ());
    };
    turn(&h, cx, 10.);
    let (opener, moved) = (at(&h, cx, "open"), at(&h, cx, "words"));
    assert!(
        near(moved.top(), words.top() - px(10.)),
        "{moved:?} {words:?}"
    );
    assert!(near(moved.top(), opener.bottom()));
    turn(&h, cx, -10.);
    h.press(cx, "end", 1);
    cx.run_until_parked();
    assert!(open_now(&h, cx).is_empty(), "its anchor is out of sight");
    h.press(cx, "home", 1);

    // A dialog larger than the page area is as large as that, and scrolls.
    h.click(cx, "ask");
    let kinds = h.update(cx, |w, _| match w.active_mut().render() {
        PageView::Page {
            output: PageOutput::Element(f),
            ..
        } => (f.controls().open_overlays())
            .filter_map(|id| Some(f.tree().overlay(id)?.kind))
            .collect::<Vec<_>>(),
        _ => Vec::new(),
    });
    assert_eq!(kinds, [OverlayKind::Dialog]);
    let dialog = at(&h, cx, "must");
    assert!(dialog.top() >= area.top() && dialog.bottom() <= area.bottom());
    assert!(near(dialog.size.height, area.size.height));
    h.frame(cx, |w, _| assert!(field_focused(w, "name"), "its first"));
    h.types(cx, "a");
    // Escape does not close it. The browser's own keys still do what they do.
    h.press(cx, "escape", 1);
    assert_eq!(open_now(&h, cx), ["must"]);
    h.press(cx, "secondary-l", 1);
    h.frame(cx, |w, _| assert!(!field_focused(w, "name")));
    h.press(cx, "escape", 1);
    let yes = at(&h, cx, "yes");
    assert!(yes.top() > area.bottom(), "further down");
    h.press(cx, "end", 1);
    let yes = at(&h, cx, "yes");
    assert!(yes.bottom() <= area.bottom(), "{yes:?} in {area:?}");
    assert_eq!(calls(&h, cx), start, "the page was told of nothing");
    h.click(cx, "yes");
    h.until(cx, "the answer", |w, _| button(w, "n") == "1")
        .await;
    assert!(open_now(&h, cx).is_empty());
    assert!(focused(&h, cx, "ask"));
}

#[gpui_kit::test]
async fn a_timer_calls_the_page_while_its_tab_is_in_front(cx: &mut TestAppContext) {
    let step = Duration::from_millis(1);
    for on in On::BOTH {
        let (h, _server) = open_shipping(cx, on).await;
        let followed =
            |w: &mut BrowserWindow, n: u32| button(w, "followed") == format!("Followed for {n} s.");
        h.click(cx, "follow");
        h.until(cx, "it follows", |w, _| {
            button(w, "follow") == "Stop following it" && w.active().next_due().is_some()
        })
        .await;
        for n in 1..=2 {
            // The executor's clock also goes on by itself while it waits for the page's answer.
            let left = h.update(cx, |w, _| w.active().next_due()).unwrap();
            assert!(step < left && left <= TICK, "{left:?}");
            cx.executor().advance_clock(left - step);
            cx.run_until_parked();
            h.update(cx, |w, _| assert!(followed(w, n - 1)));
            cx.executor().advance_clock(step);
            h.until(cx, "a second more", |w, _| followed(w, n)).await;
        }
        // Behind another tab it is not called, and once for all that passed when it is in front.
        let start = calls(&h, cx);
        cx.update_window(h.window, |_, window, cx| {
            h.view.update(cx, |w, cx| w.new_tab(window, cx));
        })
        .unwrap();
        h.frame(cx, |_, _| ());
        cx.executor().advance_clock(TICK * 5);
        cx.run_until_parked();
        h.update(cx, |w, cx| w.select_tab(0, cx));
        h.until(cx, "the call that waited", |w, _| followed(w, 3))
            .await;
        assert_eq!(calls(&h, cx), start + 1);
        h.click(cx, "follow");
        h.until(cx, "it stopped", |w, _| button(w, "follow") == "Follow it")
            .await;
        // One that calls once takes away what the page said.
        h.click(cx, "more");
        h.press(cx, "enter", 1);
        h.until(cx, "it says so", |w, _| {
            !button(w, "said").is_empty() && w.active().next_due() == Some(SAID)
        })
        .await;
        cx.executor().advance_clock(SAID);
        h.until(cx, "it is gone", |w, _| button(w, "said").is_empty())
            .await;
        h.update(cx, |w, _| assert_eq!(w.active().next_due(), None));
    }
}

/// What the tooltip in sight says, if one is.
fn tip(h: &Harness, cx: &mut TestAppContext) -> Option<String> {
    h.frame(cx, |_, _| ());
    h.frame(cx, |w, _| {
        let found = w.within("page").try_find("rweb-tooltip")?;
        assert_eq!(found.role(), Some(Role::Tooltip));
        Some(found.label().unwrap_or_default().to_owned())
    })
}

/// Moves the pointer to `position`.
fn point_at(h: &Harness, cx: &mut TestAppContext, position: gpui_kit::Point<Pixels>) {
    use gpui_kit::{InputEvent as _, MouseMoveEvent};
    h.frame(cx, |w, cx| {
        let to = MouseMoveEvent {
            position,
            ..Default::default()
        };
        w.dispatch_event(to.to_platform_input(), cx);
    });
    h.frame(cx, |_, _| ());
}

#[gpui_kit::test]
async fn a_tooltip_shows_where_the_pointer_rests_or_the_keyboard_is(cx: &mut TestAppContext) {
    const FOLLOW: &str = "It counts the seconds until you stop it.";
    let (h, _server) = open_shipping(cx, On::Guest).await;
    let start = calls(&h, cx);
    let step = Duration::from_millis(1);
    let button = at(&h, cx, "follow");
    let beside = at(&h, cx, "title").center();
    // Once the pointer rested on it, below it; and gone as the pointer goes.
    point_at(&h, cx, button.center());
    cx.executor().advance_clock(REST - step);
    cx.run_until_parked();
    assert_eq!(tip(&h, cx), None);
    cx.executor().advance_clock(step);
    cx.run_until_parked();
    assert_eq!(tip(&h, cx).as_deref(), Some(FOLLOW));
    let text = at(&h, cx, "rweb-tooltip");
    assert!(text.top() >= button.bottom() && text.top() < button.bottom() + px(10.));
    assert!(near(text.left(), button.left()));
    // The pointer goes through it: what is under it is not the tooltip's.
    point_at(&h, cx, text.center());
    assert_eq!(tip(&h, cx), None);
    // A press sends it away, until the pointer comes again.
    point_at(&h, cx, button.center());
    cx.executor().advance_clock(REST);
    cx.run_until_parked();
    assert!(tip(&h, cx).is_some());
    h.press(cx, "escape", 1);
    assert_eq!(tip(&h, cx), None);
    cx.executor().advance_clock(REST * 2);
    cx.run_until_parked();
    assert_eq!(tip(&h, cx), None);
    point_at(&h, cx, beside);

    // At once where the keyboard goes, in a menu too.
    h.click(cx, "who");
    h.press(cx, "escape", 1);
    h.press(cx, "tab", 1);
    assert!(focused(&h, cx, "follow"));
    assert_eq!(tip(&h, cx).as_deref(), Some(FOLLOW));
    h.press(cx, "shift-tab", 1);
    assert_eq!(tip(&h, cx), None);
    h.press(cx, "shift-tab", 1);
    h.press(cx, "enter", 1);
    assert!(focused(&h, cx, "hold"));
    assert_eq!(tip(&h, cx).as_deref(), Some("For a week, and for free."));
    h.press(cx, "down", 1);
    assert_eq!(tip(&h, cx), None);
    assert_eq!(calls(&h, cx), start, "the page heard of none of it");
}

#[gpui_kit::test]
async fn what_shows_over_a_page_stays_beside_the_browser_s_own_controls(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    fixture::serve(&server, "/over", "/over", CapabilityMask::EMPTY);
    go(&h, cx, "/over");
    h.ready(cx).await;
    // With the drawer below it, the page area is too short for the popover under its anchor: it is
    // moved up until all of it shows.
    let toggle = |h: &Harness, cx: &mut TestAppContext| {
        h.frame(cx, |w, cx| w.click("devtools-toggle", cx));
        h.frame(cx, |_, _| ());
    };
    toggle(&h, cx);
    let area = h.frame(cx, |w, _| w.find("page").bounds());
    h.click(cx, "open");
    let (opener, words) = (at(&h, cx, "open"), at(&h, cx, "words"));
    assert!(opener.bottom() + words.size.height > area.bottom() + px(10.));
    assert!(
        words.top() >= area.top() - px(1.) && near(words.bottom(), area.bottom()),
        "{words:?} in {area:?}"
    );
    h.press(cx, "escape", 1);
    assert!(open_now(&h, cx).is_empty());

    // A dialog ends where the page does too, and what is beside the page is used as ever.
    h.click(cx, "ask");
    assert_eq!(open_now(&h, cx), ["must"]);
    let dialog = at(&h, cx, "must");
    assert!(dialog.top() >= area.top() && dialog.bottom() <= area.bottom());
    let stats = |h: &Harness, cx: &mut TestAppContext| {
        h.frame(cx, |_, _| ());
        h.frame(cx, |w, _| w.find("devtools-stats").bounds())
    };
    let before = stats(&h, cx);
    assert!(before.top() >= area.bottom());
    h.frame(cx, |w, cx| {
        let by = ScrollDelta::Pixels(point(px(0.), px(-20.)));
        w.scroll("devtools-stats", by, cx);
    });
    let after = stats(&h, cx);
    assert!(
        near(after.top(), before.top() - px(20.)),
        "{after:?} {before:?}"
    );
    toggle(&h, cx);
    h.frame(cx, |w, _| assert!(w.try_find("devtools-stats").is_none()));
    assert_eq!(open_now(&h, cx), ["must"], "the page heard of none of it");
}
