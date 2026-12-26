//! What the pointer does with the stage: pills, headers, gutters and the bar dragged, clicks and double
//! clicks on them, and what the pages and the web views do meanwhile.

use gpui_kit::{
    Keystroke, Modifiers, NavigationDirection, PlatformInput, ScrollDelta, ScrollEvent, point,
};
use rweb_browser::bsp::{BspNode, StageLayout, TileRect};
use rweb_browser::desks::{Desks, DockEdge, MobileStageMode};
use rweb_browser::gpui::{COMMANDS, OnStage};
use rweb_flow::gpui::DragState;
use rweb_webview::scripted::Call;

use super::asking::click_with;
use super::commands::{act, called};
use super::gestures::{finds, in_overlay};
use super::keyboard::ring_on_pill;
use super::menus::on_pill;
use super::web_views::html_squares;
use super::*;

/// What a hand does with the left button.
#[derive(Clone, Copy, Debug)]
enum Hand {
    /// Presses it, for as many times in a row as the platform counts.
    Press(Point<Pixels>, usize),
    /// Goes there while it holds it.
    To(Point<Pixels>),
    /// Lets it go.
    Release(Point<Pixels>, usize),
}

use Hand::{Press, Release, To};

fn event(hand: Hand, modifiers: Modifiers) -> PlatformInput {
    let button = MouseButton::Left;
    match hand {
        Press(position, click_count) => MouseDownEvent {
            button,
            position,
            click_count,
            modifiers,
            ..Default::default()
        }
        .to_platform_input(),
        To(position) => MouseMoveEvent {
            position,
            pressed_button: Some(button),
            modifiers,
        }
        .to_platform_input(),
        Release(position, click_count) => MouseUpEvent {
            button,
            position,
            click_count,
            modifiers,
        }
        .to_platform_input(),
    }
}

/// Has the hand do `hands`, with no frame between them, and asks `then` before there is one.
fn at_once_and<R>(
    h: &Harness,
    cx: &mut TestAppContext,
    hands: &[Hand],
    then: impl FnOnce(&mut gpui_kit::Window, &mut App) -> R,
) -> R {
    let done = cx.update_window(h.window, |_, w, cx| {
        for hand in hands {
            w.dispatch_event(event(*hand, Modifiers::default()), cx);
        }
        then(w, cx)
    });
    done.expect("the window is open")
}

/// Has the hand do `hands`, with no frame between them.
fn at_once(h: &Harness, cx: &mut TestAppContext, hands: &[Hand]) {
    at_once_and(h, cx, hands, |_, _| ());
}

/// The same with frames after each until nothing moves any more, as a slow hand has them.
fn slowly(h: &Harness, cx: &mut TestAppContext, hands: &[Hand]) {
    rest(h, cx);
    for hand in hands {
        at_once(h, cx, &[*hand]);
        rest(h, cx);
    }
}

/// A drag from `from` that is held at `to`.
fn held(from: Point<Pixels>, to: Point<Pixels>) -> [Hand; 3] {
    let half = point((from.x + to.x) / 2., (from.y + to.y) / 2.);
    [Press(from, 1), To(half), To(to)]
}

/// Drags from `from` and lets go at `to`.
pub(super) fn drag(h: &Harness, cx: &mut TestAppContext, from: Point<Pixels>, to: Point<Pixels>) {
    slowly(h, cx, &held(from, to));
    slowly(h, cx, &[Release(to, 1)]);
}

/// The pointer goes to `to` with no button held.
pub(super) fn passes(h: &Harness, cx: &mut TestAppContext, to: Point<Pixels>) {
    let passes = MouseMoveEvent {
        position: to,
        ..Default::default()
    };
    h.frame(cx, |w, cx| {
        w.dispatch_event(passes.to_platform_input(), cx);
    });
    drawn(h, cx);
}

/// Where element `id` of the window is, once nothing moves any more.
fn bounds(h: &Harness, cx: &mut TestAppContext, id: impl Into<ElementId>) -> Bounds<Pixels> {
    try_bounds(h, cx, id).expect("it is drawn")
}

fn try_bounds(
    h: &Harness,
    cx: &mut TestAppContext,
    id: impl Into<ElementId>,
) -> Option<Bounds<Pixels>> {
    rest(h, cx);
    h.frame(cx, |w, _| w.try_find(id).map(|e| e.bounds()))
}

fn square(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Bounds<Pixels> {
    bounds(h, cx, ("square", tab))
}

/// The point of `bounds` at this share of its width and of its height.
pub(super) fn spot(bounds: Bounds<Pixels>, x: f32, y: f32) -> Point<Pixels> {
    bounds.origin + point(bounds.size.width * x, bounds.size.height * y)
}

/// Where the header of square `tab` is taken hold of.
fn header(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Point<Pixels> {
    rest(h, cx);
    in_square(h, cx, tab, |s, _| s.find("handle").bounds()).center()
}

/// The pill of `tab` in the bar, in the middle of what is seen of it.
pub(super) fn pill(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Point<Pixels> {
    let seen = bounds(h, cx, ("pill", tab)).intersect(&bounds(h, cx, "pills"));
    assert!(
        seen.size.width > px(8.) && seen.size.height > px(8.),
        "{seen:?}"
    );
    seen.center()
}

/// The bar, where nothing else is on it.
pub(super) fn bar(h: &Harness, cx: &mut TestAppContext) -> Point<Pixels> {
    let last = bounds(h, cx, "new-tab").center();
    last + match desks(h, cx).bar_edge().is_side() {
        true => point(px(0.), px(40.)),
        false => point(px(40.), px(0.)),
    }
}

fn desks(h: &Harness, cx: &mut TestAppContext) -> Desks {
    h.update(cx, |w, _| w.tabs().desks().clone())
}

fn on_stage(h: &Harness, cx: &mut TestAppContext) -> Vec<TabKey> {
    desks(h, cx).current().squares()
}

/// How much of the stage the first half of its outermost split has.
fn ratio(h: &Harness, cx: &mut TestAppContext) -> f32 {
    match desks(h, cx).current().tree() {
        Some(BspNode::Split { ratio, .. }) => *ratio,
        other => panic!("no split: {other:?}"),
    }
}

fn is_typing(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> bool {
    h.update(cx, |w, _| w.tabs().tab(tab).unwrap().typing().is_text())
}

/// Whether something is drawn as dragged. The window counts what lies over the web views by itself.
fn drags(h: &Harness, cx: &mut TestAppContext) -> bool {
    try_bounds(h, cx, "drag").is_some()
}

/// Whether `a` is where `b` is, but for a part of a pixel.
fn same(a: Bounds<Pixels>, b: Bounds<Pixels>) -> bool {
    let near = |a: Pixels, b: Pixels| (a - b).abs() < px(0.6);
    near(a.left(), b.left())
        && near(a.top(), b.top())
        && near(a.right(), b.right())
        && near(a.bottom(), b.bottom())
}

/// Squares with the fixture's pages `routes`, and the last `docked` of them in the bar.
async fn with_docked(
    cx: &mut TestAppContext,
    server: &scripted::Server,
    routes: &[&str],
    docked: usize,
) -> (Harness, Vec<TabKey>) {
    let (h, tabs) = squares(cx, server, routes).await;
    for tab in &tabs[tabs.len() - docked..] {
        stage(&h, cx, StageMove::DockToBar(*tab));
    }
    (h, tabs)
}

#[gpui_kit::test]
async fn a_pill_pulled_to_an_edge_splits_and_to_the_middle_swaps(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = with_docked(cx, &server, &["/draft", "/tall", "/counter"], 1).await;
    let [one, two, three] = tabs[..] else {
        panic!()
    };
    // Out of a rail and of a bar below as well.
    for edge in [
        DockEdge::Bottom,
        DockEdge::Left,
        DockEdge::Right,
        DockEdge::Top,
    ] {
        if on_stage(&h, cx).contains(&three) {
            stage(&h, cx, StageMove::DockToBar(three));
        }
        stage(&h, cx, StageMove::SetDockEdge(edge));
        assert_eq!(on_stage(&h, cx), [one, two]);
        let from = pill(&h, cx, three);
        let left = square(&h, cx, two);
        drag(&h, cx, from, spot(left, 0.1, 0.5));
        assert_eq!(on_stage(&h, cx), [one, three, two], "{edge:?}");
        assert_eq!(active(&h, cx), three);
        let (three_at, two_at) = (square(&h, cx, three), square(&h, cx, two));
        assert!(three_at.right() < two_at.left() && three_at.left() >= left.left());
        // Over the bar nothing comes of it, nor when it goes along that.
        let was = desks(&h, cx);
        for to in [bar(&h, cx), pill(&h, cx, one)] {
            let from = pill(&h, cx, three);
            slowly(&h, cx, &held(from, to));
            assert!(drags(&h, cx) && try_bounds(&h, cx, "drop-preview").is_none());
            slowly(&h, cx, &[Release(to, 1)]);
            assert_eq!(desks(&h, cx), was, "{edge:?}");
        }
    }

    // It is a square now, whose pill takes it along.
    let (from, to) = (pill(&h, cx, three), square(&h, cx, one).center());
    slowly(&h, cx, &held(from, to));
    h.frame(cx, |w, _| {
        let card = w.find("drag-card");
        assert_eq!(card.label(), Some("counter · app.test"));
        let card = card.bounds();
        assert!(card.left() > to.x && card.left() < to.x + px(40.));
        assert_eq!(w.find("drop-preview").label(), Some("Swap"));
    });
    slowly(&h, cx, &[Release(to, 1)]);
    assert_eq!(on_stage(&h, cx), [three, one, two]);
    assert!(!drags(&h, cx));

    // The square that is dragged stays where it is, faint.
    let border = |h: &Harness, cx: &mut TestAppContext| {
        let at = square(h, cx, one);
        h.frame(cx, |w, _| boxes_at(w, at)[0].border_color.a)
    };
    let clear = border(&h, cx);
    let (from, to) = (pill(&h, cx, one), square(&h, cx, two).center());
    slowly(&h, cx, &held(from, to));
    assert!(border(&h, cx) < clear / 2.);
    h.press(cx, "escape", 1);
    slowly(&h, cx, &[Release(to, 1)]);
    assert_eq!(border(&h, cx), clear);

    // The one square there is gets a frame meanwhile, to show where the tab can go.
    stage(&h, cx, StageMove::Solo(one));
    let all = bounds(&h, cx, "stage");
    assert_eq!(square(&h, cx, one), all);
    let from = pill(&h, cx, two);
    slowly(&h, cx, &held(from, spot(all, 0.5, 0.9)));
    let framed = square(&h, cx, one);
    assert!(framed.left() > all.left() && framed.bottom() < all.bottom());
    h.press(cx, "escape", 1);
    assert_eq!(square(&h, cx, one), all);
    slowly(&h, cx, &[Release(spot(all, 0.5, 0.9), 1)]);
    assert_eq!(on_stage(&h, cx), [one]);
    drag(&h, cx, from, spot(all, 0.5, 0.9));
    assert_eq!(on_stage(&h, cx), [one, two]);
    assert!(square(&h, cx, one).bottom() < square(&h, cx, two).top());
}

#[gpui_kit::test]
async fn a_square_dropped_on_the_bar_is_docked(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    // Wherever that is, and whatever is there on it.
    for edge in [
        DockEdge::Bottom,
        DockEdge::Left,
        DockEdge::Right,
        DockEdge::Top,
    ] {
        stage(&h, cx, StageMove::SetDockEdge(edge));
        for to in [bar(&h, cx), pill(&h, cx, two)] {
            if on_stage(&h, cx).len() < 2 {
                stage(&h, cx, StageMove::Spread);
            }
            let from = header(&h, cx, one);
            drag(&h, cx, from, to);
            assert_eq!(on_stage(&h, cx), [two], "{edge:?}");
        }
    }
    let to = bar(&h, cx);
    // The only one too, and then the stage is empty.
    let from = header(&h, cx, two);
    drag(&h, cx, from, to);
    assert!(on_stage(&h, cx).is_empty());
    let all = bounds(&h, cx, "stage");
    // A tab that is dropped there has it alone.
    let from = pill(&h, cx, one);
    slowly(&h, cx, &held(from, spot(all, 0.3, 0.3)));
    assert_eq!(bounds(&h, cx, "drop-preview"), all);
    slowly(&h, cx, &[Release(spot(all, 0.3, 0.3), 1)]);
    assert_eq!(on_stage(&h, cx), [one]);
    assert_eq!(square(&h, cx, one), all);
}

/// What letting go does is written in the middle of where the tab goes, on the bar too, and the card by the
/// pointer lies over none of it.
#[gpui_kit::test]
async fn what_a_drop_does_is_there_to_be_read(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let routes = ["/draft", "/tall", "/counter"];
    let (h, tabs) = with_docked(cx, &server, &routes, 1).await;
    let [one, two, three] = tabs[..] else {
        panic!()
    };
    let check = |h: &Harness, cx: &mut TestAppContext, to: Point<Pixels>| {
        h.frame(cx, |w, _| {
            let window = Bounds::new(Point::default(), w.bounds().size);
            let marks = ["drop-preview", "bar-mark"].into_iter();
            let mut marks = marks.filter_map(|id| w.try_find(id));
            let mark = marks.next()?;
            assert!(marks.next().is_none());
            let said = w.within(mark.path().last().unwrap().clone()).find("said");
            let (said, at) = (said.bounds(), mark.bounds());
            assert_eq!(said.size.height, px(28.), "{to:?}");
            let off = said.center() - at.center();
            assert!(
                off.x.abs() <= px(1.) && off.y.abs() <= px(1.),
                "{to:?}: {off:?}"
            );
            let card = w.find("drag-card").bounds();
            assert!(!card.intersects(&said), "{to:?}: {card:?} {said:?}");
            assert_eq!(card, card.intersect(&window), "{to:?}");
            mark.label().map(str::to_owned)
        })
    };
    for (width, height) in [(1000., 700.), (800., 380.)] {
        cx.simulate_window_resize(h.window, size(px(width), px(height)));
        for edge in [
            DockEdge::Bottom,
            DockEdge::Left,
            DockEdge::Right,
            DockEdge::Top,
        ] {
            stage(&h, cx, StageMove::SetDockEdge(edge));
            // Out of the bar, and a square, wherever the pointer is over the window.
            for tab in [three, one] {
                let from = match tab == three {
                    true => pill(&h, cx, tab),
                    false => {
                        stage(&h, cx, StageMove::Focus(tab));
                        header(&h, cx, tab)
                    }
                };
                let mut said = Vec::new();
                slowly(&h, cx, &held(from, point(px(width / 2.), px(height / 2.))));
                for x in 0..=12 {
                    for y in 0..=8 {
                        let share = |n: i32, of: f32| ((of - 1.) * n as f32).round();
                        let to = point(px(share(x, width) / 12.), px(share(y, height) / 8.));
                        at_once(&h, cx, &[To(to)]);
                        said.extend(check(&h, cx, to));
                    }
                }
                h.press(cx, "escape", 1);
                slowly(&h, cx, &[Release(from, 1)]);
                said.sort();
                said.dedup();
                let expected = match tab == three {
                    true => ["Above", "Below", "Left", "Right", "Take its place"],
                    // It is on the left already.
                    false => ["Above", "Below", "Goes to the bar", "Right", "Swap"],
                };
                assert_eq!(said, expected, "{edge:?}");
            }
        }
    }
    cx.simulate_window_resize(h.window, size(px(1000.), px(700.)));
    // The mark is as large as the bar, and that takes the square.
    let from = header(&h, cx, one);
    let to = bar(&h, cx);
    slowly(&h, cx, &held(from, to));
    assert_eq!(bounds(&h, cx, "bar-mark"), bounds(&h, cx, "bar"));
    slowly(&h, cx, &[Release(to, 1)]);
    assert_eq!(on_stage(&h, cx), [two]);
    // The card says what shows the page before it says what the page is called.
    let from = pill(&h, cx, three);
    let to = square(&h, cx, two).center();
    slowly(&h, cx, &held(from, to));
    h.frame(cx, |w, _| {
        let card = w.within("drag-card");
        let badge = card.find("drag-badge");
        assert_eq!(badge.label(), Some("Rust page, shown by the Rust engine"));
        let title = w.find("drag-card");
        assert_eq!(title.label(), Some("counter · app.test"));
        let (badge, card) = (badge.bounds(), title.bounds());
        assert!(badge.left() - card.left() < px(20.) && badge.right() < card.right());
        assert_eq!(card.size.height, px(30.));
    });
    h.press(cx, "escape", 1);
    slowly(&h, cx, &[Release(to, 1)]);
    // Before its site was heard from it says no more than its header does.
    let (answer, _body) = scripted::Answer::awaited();
    server.answer_url("https://slow.test/", answer);
    h.update(cx, |w, cx| w.open_address("https://slow.test", "/", cx));
    let tab = active(&h, cx);
    let from = pill(&h, cx, tab);
    slowly(&h, cx, &held(from, to));
    let says = h.frame(cx, |w, _| {
        let badge = w.within("drag-card").find("drag-badge");
        badge.label().map(str::to_owned)
    });
    assert_eq!(says.as_deref(), Some("No page yet"));
    h.press(cx, "escape", 1);
}

/// On a full stage a square goes to the bar for the newcomer: which one is said on that one, which is
/// faint, before the button is let go.
#[gpui_kit::test]
async fn the_square_that_goes_for_a_newcomer_says_so(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let routes = ["/draft", "/tall", "/counter", "/layers", "/menu"];
    let (h, tabs) = squares(cx, &server, &routes).await;
    let [one, two, three, four, five] = tabs[..] else {
        panic!()
    };
    assert_eq!(on_stage(&h, cx).len(), 4);
    let strong = |h: &Harness, cx: &mut TestAppContext, tab| {
        let at = square(h, cx, tab);
        h.frame(cx, |w, _| boxes_at(w, at)[0].border_color.a)
    };
    let others = [three, four, five];
    let was = strong(&h, cx, two);
    let were = others.map(|tab| strong(&h, cx, tab));
    let into = square(&h, cx, five);
    let from = pill(&h, cx, one);
    let to = spot(into, 0.9, 0.5);
    slowly(&h, cx, &held(from, to));
    let going = bounds(&h, cx, "goes-to-bar");
    assert_eq!(going, square(&h, cx, two));
    assert_eq!(label(&h, cx, "goes-to-bar"), "Goes to the bar");
    assert_eq!(label(&h, cx, "drop-preview"), "Right");
    let share = strong(&h, cx, two) / was;
    assert!((share - 0.45).abs() < 0.03, "{share}");
    for (tab, was) in others.into_iter().zip(were) {
        assert!((strong(&h, cx, tab) - was).abs() < 0.01);
    }
    // Two things are said then, and nothing is over either.
    for x in 1..10 {
        for y in 1..10 {
            let to = point(px(100. * x as f32), px(70. * y as f32));
            at_once(&h, cx, &[To(to)]);
            h.frame(cx, |w, _| {
                let card = w.find("drag-card").bounds();
                let said = ["drop-preview", "goes-to-bar"].map(|mark| {
                    w.try_find(mark)?;
                    let said = w.within(mark).find("said").bounds();
                    assert!(!card.intersects(&said), "{to:?}: {mark}");
                    Some(said)
                });
                if let [Some(goes), Some(going)] = said {
                    assert!(!goes.intersects(&going), "{to:?}: {goes:?} {going:?}");
                }
            });
        }
    }
    // Nor where it would be, a little to the left of that square.
    let mut near = false;
    for x in 1..10 {
        let to = point(going.left() - px(3. * x as f32), going.center().y - px(20.));
        at_once(&h, cx, &[To(to)]);
        h.frame(cx, |w, _| {
            let card = w.find("drag-card").bounds();
            let said = w.within("goes-to-bar").find("said").bounds();
            assert!(!card.intersects(&said), "{to:?}");
            near |= card.left() < said.right() && said.left() < card.right();
        });
    }
    assert!(near);
    slowly(&h, cx, &[To(to), Release(to, 1)]);
    assert!(!on_stage(&h, cx).contains(&two) && on_stage(&h, cx).contains(&one));
    // In the place of a square, or with a square that is there already, none goes for want of room.
    let from = pill(&h, cx, two);
    let to = square(&h, cx, five).center();
    slowly(&h, cx, &held(from, to));
    assert!(try_bounds(&h, cx, "goes-to-bar").is_none());
    h.press(cx, "escape", 1);
    slowly(&h, cx, &[Release(to, 1)]);
    let from = header(&h, cx, four);
    slowly(&h, cx, &held(from, spot(into, 0.9, 0.5)));
    assert!(try_bounds(&h, cx, "goes-to-bar").is_none());
    h.press(cx, "escape", 1);
    slowly(&h, cx, &[Release(from, 1)]);
}

/// The only page of a desk is not dropped in the bar, and nothing says that it would be.
#[gpui_kit::test]
async fn the_only_page_stays_where_its_header_is_dropped_on_the_bar(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let (from, to) = (header(&h, cx, tabs[0]), bar(&h, cx));
    slowly(&h, cx, &held(from, to));
    assert!(try_bounds(&h, cx, "drag-card").is_some());
    assert!(try_bounds(&h, cx, "bar-mark").is_none());
    slowly(&h, cx, &[Release(to, 1)]);
    assert_eq!(on_stage(&h, cx), tabs);
    // Another tab in the bar is something to look at.
    stage(&h, cx, StageMove::Open { beside: None });
    stage(&h, cx, StageMove::Solo(tabs[0]));
    let from = header(&h, cx, tabs[0]);
    slowly(&h, cx, &held(from, to));
    assert!(try_bounds(&h, cx, "bar-mark").is_some());
    slowly(&h, cx, &[Release(to, 1)]);
    assert!(on_stage(&h, cx).is_empty());
}

/// A narrow window shows no square beside another: where a tab is seen is said, and not on which side it is.
#[gpui_kit::test]
async fn a_narrow_window_says_where_a_tab_will_be_seen(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = with_docked(cx, &server, &["/draft", "/tall", "/counter"], 1).await;
    let [one, two, three] = tabs[..] else {
        panic!()
    };
    cx.simulate_window_resize(h.window, size(px(700.), px(500.)));
    stage(&h, cx, StageMove::Focus(one));
    let from = pill(&h, cx, three);
    for (mode, on, x, says, shows) in [
        (
            MobileStageMode::OneUp,
            one,
            0.1,
            "Take its place",
            vec![three],
        ),
        (
            MobileStageMode::TwoUpSplit,
            one,
            0.1,
            "Above",
            vec![three, one],
        ),
        (
            MobileStageMode::TwoUpSplit,
            one,
            0.9,
            "Below",
            vec![one, three],
        ),
        (
            MobileStageMode::TwoUpSplit,
            two,
            0.1,
            "Take its place",
            vec![one, three],
        ),
    ] {
        stage(&h, cx, StageMove::SetMobileMode(mode));
        let to = spot(square(&h, cx, on), x, 0.5);
        slowly(&h, cx, &held(from, to));
        assert_eq!(label(&h, cx, "drop-preview"), says);
        let preview = bounds(&h, cx, "drop-preview");
        slowly(&h, cx, &[Release(to, 1)]);
        assert_eq!(desks(&h, cx).on_screen(), shows, "{says}");
        assert!(same(square(&h, cx, three), preview), "{says}");
        stage(&h, cx, StageMove::DockToBar(three));
        stage(&h, cx, StageMove::Focus(one));
        assert_eq!(on_stage(&h, cx), [one, two]);
    }
}

/// Two by two, a tab can come in the very place that another one leaves for it: each is said all the same.
#[gpui_kit::test]
async fn what_comes_and_what_goes_in_one_place_can_both_be_read(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let routes = ["/draft", "/tall", "/counter", "/layers", "/menu"];
    let (h, tabs) = squares(cx, &server, &routes).await;
    stage(&h, cx, StageMove::ResetBalancedGrid);
    let (docked, places) = (tabs[0], [&tabs[1..]].concat());
    let places: Vec<_> = places.iter().map(|tab| square(&h, cx, *tab)).collect();
    let from = pill(&h, cx, docked);
    slowly(&h, cx, &held(from, places[3].center()));
    let mut in_one_place = 0;
    for place in places {
        for (x, y) in [(0.02, 0.5), (0.98, 0.5), (0.5, 0.05), (0.5, 0.95)] {
            let to = spot(place, x, y);
            at_once(&h, cx, &[To(to)]);
            h.frame(cx, |w, _| {
                let marks = ["drop-preview", "goes-to-bar"];
                let [comes, goes] = marks.map(|mark| w.find(mark).bounds());
                let [first, second] = marks.map(|mark| w.within(mark).find("said").bounds());
                assert!(!first.intersects(&second), "{to:?}: {first:?} {second:?}");
                assert_eq!(second, second.intersect(&goes), "{to:?}");
                in_one_place += usize::from(comes == goes);
            });
        }
    }
    assert!(in_one_place > 0);
    h.press(cx, "escape", 1);
}

fn label(h: &Harness, cx: &mut TestAppContext, id: &'static str) -> String {
    h.frame(cx, |w, _| w.find(id).label().unwrap_or_default().to_owned())
}

#[gpui_kit::test]
async fn a_square_goes_beside_another_by_its_header(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    // By the address in it too, which is what a narrow header has most of.
    for id in ["handle", "url"] {
        let from = in_square(&h, cx, one, |s, _| s.find(id).bounds()).center();
        let to = spot(square(&h, cx, two), 0.5, 0.9);
        drag(&h, cx, from, to);
        assert_eq!(on_stage(&h, cx), [two, one], "{id}");
        assert!(!is_typing(&h, cx, one));
        assert!(square(&h, cx, two).bottom() < square(&h, cx, one).top());
        // Back beside it.
        let from = header(&h, cx, one);
        let to = spot(square(&h, cx, two), 0.1, 0.5);
        drag(&h, cx, from, to);
        assert_eq!(on_stage(&h, cx), [one, two]);
    }
    // On itself it stays.
    let from = header(&h, cx, two);
    let to = square(&h, cx, two).center();
    slowly(&h, cx, &held(from, to));
    assert!(drags(&h, cx) && try_bounds(&h, cx, "drop-preview").is_none());
    slowly(&h, cx, &[Release(to, 1)]);
    assert_eq!(on_stage(&h, cx), [one, two]);
    assert!((ratio(&h, cx) - 0.5).abs() < 0.001);
}

#[gpui_kit::test]
async fn the_preview_is_where_the_square_is_after_the_drop(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let routes = ["/draft", "/tall", "/counter", "/layers", "/menu"];
    let (h, tabs) = squares(cx, &server, &routes).await;
    let [one, two, three, four, five] = tabs[..] else {
        panic!()
    };
    // The first of them made room for the fifth.
    assert_eq!(on_stage(&h, cx).len(), 4);
    let sides = [
        (0.1, 0.5, "Left"),
        (0.9, 0.5, "Right"),
        (0.5, 0.1, "Above"),
        (0.5, 0.9, "Below"),
        (0.5, 0.5, "Swap"),
    ];
    let check = |h: &Harness, cx: &mut TestAppContext, tab, target, by_header: bool| {
        let was = desks(h, cx);
        for (x, y, says) in sides {
            let case = format!("{tab} on {target} at {x}, {y}");
            let says = match says {
                // It shows one square: the other one is not seen beside it any more.
                _ if was.is_narrow() => "Take its place",
                "Swap" if !was.is_on_screen(tab) => "Take its place",
                says => says,
            };
            let from = match by_header {
                true => header(h, cx, tab),
                false => pill(h, cx, tab),
            };
            let to = spot(square(h, cx, target), x, y);
            slowly(h, cx, &held(from, to));
            // With the stage framed for it, the pointer may be over another part than before.
            let preview = h.frame(cx, |w, _| {
                let preview = w.find("drop-preview");
                let says = preview.label().unwrap_or_default().to_owned();
                (preview.bounds(), says)
            });
            assert_eq!(preview.1, says, "{case}");
            slowly(h, cx, &[Release(to, 1)]);
            let at = square(h, cx, tab);
            assert!(same(at, preview.0), "{case}: {at:?}, {:?}", preview.0);
            assert_ne!(desks(h, cx), was, "{case}");
            // As it was, for the next one.
            h.update(cx, |w, cx| back_to(w, &was, cx));
            assert_eq!(on_stage(h, cx), was.current().squares(), "{case}");
        }
    };
    check(&h, cx, one, three, false);
    check(&h, cx, two, five, true);
    check(&h, cx, four, two, false);
    stage(&h, cx, StageMove::Solo(three));
    check(&h, cx, four, three, false);
    // The drawer takes of the stage's room.
    h.toggle_devtools(cx);
    check(&h, cx, four, three, false);
    check(&h, cx, one, three, false);
    h.toggle_devtools(cx);
    cx.simulate_window_resize(h.window, size(px(700.), px(700.)));
    drawn(&h, cx);
    check(&h, cx, four, three, false);
}

#[gpui_kit::test]
async fn a_tab_thrown_to_the_edge_of_the_window_is_dropped_there(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = with_docked(cx, &server, &["/draft", "/tall"], 1).await;
    let [one, two] = tabs[..] else { panic!() };
    let from = pill(&h, cx, two);
    let all = bounds(&h, cx, "stage");
    let right_end = all.right() - px(1.);
    let last = all.bottom() - px(1.);
    let middle = all.center();
    for (to, on, says) in [
        (point(px(0.), middle.y), [two, one], "Left"),
        (point(right_end, middle.y), [one, two], "Right"),
        (point(middle.x, all.top()), [two, one], "Above"),
        (point(middle.x, last), [one, two], "Below"),
    ] {
        slowly(&h, cx, &held(from, to));
        let preview = h.frame(cx, |w, _| {
            let preview = w.find("drop-preview");
            assert_eq!(preview.label(), Some(says), "{to:?}");
            preview.bounds()
        });
        slowly(&h, cx, &[Release(to, 1)]);
        assert_eq!(on_stage(&h, cx), on, "{to:?}");
        assert!(same(square(&h, cx, two), preview), "{to:?}");
        stage(&h, cx, StageMove::DockToBar(two));
    }
}

/// Has the stage of `w` hold the squares that `was` had, in as many moves as that takes.
fn back_to(w: &mut BrowserWindow, was: &Desks, cx: &mut Context<BrowserWindow>) {
    let squares = was.current().squares();
    w.apply_stage(StageMove::Solo(squares[0]), cx).unwrap();
    for pair in squares.windows(2) {
        let beside = StageMove::PullToStage {
            tab: pair[1],
            drop: Some((pair[0], DropAction::Split(SplitSide::Right))),
            ratio: None,
        };
        w.apply_stage(beside, cx).unwrap();
    }
}

#[gpui_kit::test]
async fn a_gutter_follows_the_pointer_and_escape_puts_it_back(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    server.answer("/long", scripted::Answer::frames(&long_document("/long")));
    let article = beside(&h, cx, "/long").await;
    let view = h.update(cx, |w, _| w.document_view().cloned()).unwrap();
    view.update(cx, |d, cx| {
        d.scroll_by(rweb_flow::units::Lu::whole_px(3000), cx)
    });
    in_square(&h, cx, tabs[0], |s, cx| {
        s.scroll("page", ScrollDelta::Pixels(point(px(0.), px(-900.))), cx)
    });
    let read = |h: &Harness, cx: &mut TestAppContext| {
        let down = h.update(cx, |w, _| w.page_scroll_of(tabs[0]));
        (down, view.read_with(cx, |d, _| d.flow().anchor().block))
    };
    let was_read = read(&h, cx);
    assert!(was_read.0.is_some_and(|a| a.offset.floor_px() > 800) && was_read.1 > 10);
    let all = [tabs[0], tabs[1], article];
    let places = |h: &Harness, cx: &mut TestAppContext| all.map(|tab| square(h, cx, tab));
    let was = places(&h, cx);
    for n in 0..2 {
        let gutter = bounds(&h, cx, ("gutter", n as usize));
        let stands = gutter.size.width < gutter.size.height;
        assert_eq!(stands, n == 0, "one is in the half of the other");
        // Taken hold of beside its middle, it stays there.
        let from = gutter.center() + point(px(2.), px(2.));
        let along = |by: f32| match stands {
            true => from + point(px(by), px(5.)),
            false => from + point(px(5.), px(by)),
        };
        slowly(&h, cx, &[Press(from, 1)]);
        for by in [-20., -90., 60.] {
            // The squares do not go there: they are there with the next frame.
            at_once(&h, cx, &[To(along(by))]);
            drawn(&h, cx);
            assert!(!is_moving(&h, cx), "{n} by {by}");
            let now = bounds(&h, cx, ("gutter", n as usize));
            let moved = match stands {
                true => now.center().x - gutter.center().x,
                false => now.center().y - gutter.center().y,
            };
            assert!((moved - px(by)).abs() < px(0.6), "{n} by {by}: {moved:?}");
            // Nothing lies over the web views, and there is no card.
            assert_eq!(h.update(cx, |w, _| w.overlays()), 0);
            assert!(drags(&h, cx) && try_bounds(&h, cx, "drag-card").is_none());
        }
        h.press(cx, "escape", 1);
        assert!(!drags(&h, cx));
        let back = places(&h, cx);
        assert!((0..3).all(|i| same(back[i], was[i])), "{n}: {back:?}");
        assert_eq!(read(&h, cx), was_read, "{n}");
        // The rest of that drag moves nothing.
        slowly(&h, cx, &[To(along(-50.)), Release(along(-50.), 1)]);
        assert!((0..3).all(|i| same(square(&h, cx, all[i]), was[i])));
    }
    // Let go of, it stays.
    let from = bounds(&h, cx, ("gutter", 0_usize)).center();
    drag(&h, cx, from, from - point(px(100.), px(0.)));
    let now = bounds(&h, cx, ("gutter", 0_usize)).center();
    assert!((from.x - now.x - px(100.)).abs() < px(0.6));

    // A narrow window has none: its squares are not where the splits say.
    cx.simulate_window_resize(h.window, size(px(700.), px(700.)));
    drawn(&h, cx);
    assert!(try_bounds(&h, cx, ("gutter", 0_usize)).is_none());
}

#[gpui_kit::test]
async fn a_drag_whose_release_was_lost_ends(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = with_docked(cx, &server, &["/draft", "/tall", "/counter"], 1).await;
    let [one, two, three] = tabs[..] else {
        panic!()
    };
    let was = desks(&h, cx);
    let places = |h: &Harness, cx: &mut TestAppContext| [one, two].map(|tab| square(h, cx, tab));
    let squares_were = places(&h, cx);
    let (from, to) = (pill(&h, cx, three), spot(squares_were[0], 0.1, 0.5));
    let gutter = bounds(&h, cx, ("gutter", 0_usize)).center();
    for (from, to) in [(from, to), (gutter, to)] {
        // The button was let go outside of the window, which hears of it only by the next move.
        slowly(&h, cx, &held(from, to));
        assert!(drags(&h, cx));
        passes(&h, cx, to);
        assert!(!drags(&h, cx));
        let now = places(&h, cx);
        assert!((0..2).all(|i| same(now[i], squares_were[i])), "{now:?}");
        // Also what was only pressed: it is not dragged by what comes next.
        slowly(&h, cx, &[Press(from, 1)]);
        passes(&h, cx, to);
        slowly(&h, cx, &[To(to), Release(to, 1)]);
        // Nor does it wait where no move came before the next press.
        slowly(&h, cx, &held(from, to));
        slowly(&h, cx, &[Press(to, 1)]);
        assert!(!drags(&h, cx));
        slowly(&h, cx, &[Release(to, 1)]);
    }
    assert_eq!(on_stage(&h, cx), was.current().squares());
    assert!((ratio(&h, cx) - 0.5).abs() < 0.001);
    // And the next click counts.
    slowly(&h, cx, &held(gutter, to));
    passes(&h, cx, to);
    click(&h, cx, two, "first");
    h.until(cx, "the click", |w, _| text_in(w, two, "n") == "1")
        .await;
}

/// What a hand does with a window whose first two tabs are squares and whose third is docked.
type Gesture = fn(&Harness, &mut TestAppContext, &[TabKey]) -> Vec<Hand>;

#[gpui_kit::test]
async fn a_fast_hand_does_what_a_slow_one_does(cx: &mut TestAppContext) {
    fn all(from: Point<Pixels>, to: Point<Pixels>) -> Vec<Hand> {
        [&held(from, to)[..], &[Release(to, 1)]].concat()
    }
    fn twice(at: Point<Pixels>) -> Vec<Hand> {
        vec![Press(at, 1), Release(at, 1), Press(at, 2), Release(at, 2)]
    }
    fn chip(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Point<Pixels> {
        in_square(h, cx, tab, |s, _| s.find("url").bounds()).center()
    }
    let gestures: [(&str, Gesture); 9] = [
        ("a pill to an edge", |h, cx, tabs| {
            let to = spot(square(h, cx, tabs[0]), 0.9, 0.5);
            all(pill(h, cx, tabs[2]), to)
        }),
        ("a header onto the bar", |h, cx, tabs| {
            all(header(h, cx, tabs[1]), bar(h, cx))
        }),
        ("a header to an edge", |h, cx, tabs| {
            let to = spot(square(h, cx, tabs[0]), 0.1, 0.5);
            all(header(h, cx, tabs[1]), to)
        }),
        ("a gutter", |h, cx, _| {
            let from = bounds(h, cx, ("gutter", 0_usize)).center();
            all(from, from + point(px(120.), px(0.)))
        }),
        ("the bar to an edge", |h, cx, _| {
            all(bar(h, cx), spot(bounds(h, cx, "stage"), 0.5, 0.95))
        }),
        ("a click on a pill", |h, cx, tabs| {
            let at = pill(h, cx, tabs[2]);
            vec![Press(at, 1), Release(at, 1)]
        }),
        ("a double click on a header", |h, cx, tabs| {
            twice(header(h, cx, tabs[1]))
        }),
        ("a click on an address", |h, cx, tabs| {
            let at = chip(h, cx, tabs[0]);
            vec![Press(at, 1), Release(at, 1)]
        }),
        ("a double click on an address", |h, cx, tabs| {
            twice(chip(h, cx, tabs[0]))
        }),
    ];
    for (what, gesture) in gestures {
        let mut done = Vec::new();
        for hand in [slowly, at_once] {
            let server = scripted::Server::default();
            let routes = ["/draft", "/tall", "/counter"];
            let (h, tabs) = with_docked(cx, &server, &routes, 1).await;
            let was = desks(&h, cx);
            let hands = gesture(&h, cx, &tabs);
            hand(&h, cx, &hands);
            drawn(&h, cx);
            assert!(!drags(&h, cx), "{what}");
            let types = tabs.iter().any(|tab| is_typing(&h, cx, *tab));
            assert_eq!(types, what.contains("address"), "{what}");
            let now = desks(&h, cx);
            if types {
                assert_eq!(on_stage(&h, cx), was.current().squares(), "{what}");
            } else {
                assert_ne!(now, was, "{what}");
            }
            done.push(now);
        }
        assert_eq!(done[0], done[1], "{what}");
    }
}

#[gpui_kit::test]
async fn a_click_on_a_pill_counts_once(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall", "/counter"]).await;
    let [one, two, three] = tabs[..] else {
        panic!()
    };
    let solo = |tab| vec![StageMove::Solo(tab)];
    let docked = |tab| vec![StageMove::DockToBar(tab)];
    let pull = |tab, drop| StageMove::PullToStage {
        tab,
        drop,
        ratio: None,
    };
    let beside = |tab| pull(tab, None);
    let in_place_of = |tab| Some((tab, DropAction::Swap));
    // What is on the stage, the pill, and what a click on it does.
    let cases = [
        (
            "in place of the only square",
            solo(one),
            two,
            StageMove::Solo(two),
        ),
        ("beside it, with the key held", solo(one), two, beside(two)),
        (
            "in place of the active one of several",
            docked(three),
            three,
            pull(three, in_place_of(two)),
        ),
        (
            "beside several, with the key held",
            docked(three),
            three,
            beside(three),
        ),
        ("a square", docked(three), one, StageMove::Focus(one)),
    ];
    let bars = [DockEdge::Top, DockEdge::Left];
    let ways = [(false, false), (true, false), (false, true)];
    for (edge, (by_key, secondary)) in bars.into_iter().flat_map(|b| ways.map(|way| (b, way))) {
        for (what, before, tab, does) in cases.clone() {
            if secondary != what.contains("held") {
                continue;
            }
            stage(&h, cx, StageMove::SetDockEdge(edge));
            let all = [StageMove::Solo(one), beside(two), beside(three)];
            for mv in all.into_iter().chain([StageMove::Focus(two)]) {
                stage(&h, cx, mv);
            }
            for mv in before {
                stage(&h, cx, mv);
            }
            let mut after = desks(&h, cx);
            let at = pill(&h, cx, tab);
            if by_key {
                ring_on_pill(&h, cx, tab);
                h.press(cx, "enter", 1);
            } else {
                for hand in [Press(at, 1), Release(at, 1)] {
                    h.frame(cx, |w, cx| {
                        let holds = match secondary {
                            true => Modifiers::secondary_key(cx),
                            false => Modifiers::default(),
                        };
                        w.dispatch_event(event(hand, holds), cx);
                    });
                    drawn(&h, cx);
                }
            }
            after.apply(does).unwrap();
            assert_eq!(desks(&h, cx), after, "{what}, {edge:?}, by key: {by_key}");
        }
    }
}

#[gpui_kit::test]
async fn a_double_click_on_a_header_is_solo_and_then_spread(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    let twice = |at| [Press(at, 1), Release(at, 1), Press(at, 2), Release(at, 2)];
    let at = header(&h, cx, one);
    slowly(&h, cx, &twice(at));
    assert_eq!(on_stage(&h, cx), [one]);
    // A third click after these is nothing more.
    let at = header(&h, cx, one);
    slowly(&h, cx, &[Press(at, 3), Release(at, 3)]);
    assert_eq!(on_stage(&h, cx), [one]);
    slowly(&h, cx, &twice(at));
    assert_eq!(on_stage(&h, cx).len(), 2);
    // Another button between two clicks parts them.
    let at = header(&h, cx, one);
    slowly(&h, cx, &twice(at)[..2]);
    mouse(&h, cx, at, MouseButton::Middle, true);
    mouse(&h, cx, at, MouseButton::Middle, false);
    slowly(&h, cx, &twice(at)[2..]);
    assert_eq!(on_stage(&h, cx).len(), 2);
    // Two clicks are none.
    let at = header(&h, cx, two);
    slowly(&h, cx, &[Press(at, 1), Release(at, 1)]);
    slowly(&h, cx, &[Press(at, 1), Release(at, 1)]);
    assert_eq!(on_stage(&h, cx), [one, two]);
    // A drag after one click is a drag.
    let to = spot(square(&h, cx, one), 0.1, 0.5);
    slowly(
        &h,
        cx,
        &[
            Press(at, 1),
            Release(at, 1),
            Press(at, 2),
            To(to),
            Release(to, 2),
        ],
    );
    assert_eq!(on_stage(&h, cx), [two, one]);

    // One on a button is that button's, twice, and one that began on it is none on the header.
    let lock = in_square(&h, cx, one, |s, _| s.find("lock").bounds()).center();
    let locked = |h: &Harness, cx: &mut TestAppContext| desks(h, cx).is_locked(one);
    slowly(&h, cx, &twice(lock)[..2]);
    assert!(locked(&h, cx));
    slowly(&h, cx, &twice(lock)[2..]);
    assert!(!locked(&h, cx));
    let at = header(&h, cx, one);
    slowly(&h, cx, &twice(at)[..2]);
    slowly(&h, cx, &[&twice(lock)[..2], &twice(at)[2..]].concat());
    assert!(locked(&h, cx));
    assert_eq!(on_stage(&h, cx), [two, one]);
    // Nor one that began on the header of another.
    let other = header(&h, cx, two);
    slowly(&h, cx, &[&twice(other)[..2], &twice(at)[2..]].concat());
    assert_eq!(on_stage(&h, cx), [two, one]);

    // An address opens at the first click, and is there for the second.
    let url = in_square(&h, cx, one, |s, _| s.find("url").bounds()).center();
    slowly(&h, cx, &twice(url)[..2]);
    assert!(is_typing(&h, cx, one));
    slowly(&h, cx, &twice(url)[2..]);
    assert!(is_typing(&h, cx, one));
    assert_eq!(on_stage(&h, cx), [two, one]);
}

#[gpui_kit::test]
async fn a_double_click_on_the_ground_spreads_the_squares(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    let resize = StageMove::Resize {
        path: Vec::new(),
        ratio: 0.3,
    };
    stage(&h, cx, resize.clone());
    let twice = |at| [Press(at, 1), Release(at, 1), Press(at, 2), Release(at, 2)];
    let ground = bounds(&h, cx, "stage").origin + point(px(4.), px(4.));
    // One on a square is not one on the ground, nor one whose first click was on a square.
    let page = square(&h, cx, one).center();
    slowly(&h, cx, &twice(page));
    slowly(&h, cx, &[&twice(page)[..2], &twice(ground)[2..]].concat());
    slowly(&h, cx, &[Press(ground, 1), Release(ground, 1)]);
    // Nor is one on a gutter, nor one of another button.
    let gutter = bounds(&h, cx, ("gutter", 0_usize)).center();
    slowly(&h, cx, &twice(gutter));
    for click_count in [1, 2] {
        let press = MouseDownEvent {
            button: MouseButton::Right,
            position: ground,
            click_count,
            ..Default::default()
        };
        h.frame(cx, |w, cx| {
            w.dispatch_event(press.to_platform_input(), cx);
        });
        mouse(&h, cx, ground, MouseButton::Right, false);
    }
    assert!((ratio(&h, cx) - 0.3).abs() < 0.001);
    slowly(&h, cx, &twice(ground));
    assert!((ratio(&h, cx) - 0.5).abs() < 0.001);
    // A narrow window shows its squares as high as each other anyway: the splits it does not show stay.
    stage(&h, cx, resize);
    cx.simulate_window_resize(h.window, size(px(500.), px(700.)));
    for mode in [MobileStageMode::TwoUpSplit, MobileStageMode::OneUp] {
        stage(&h, cx, StageMove::SetMobileMode(mode));
        let ground = bounds(&h, cx, "stage").origin + point(px(4.), px(4.));
        slowly(&h, cx, &twice(ground));
        assert!((ratio(&h, cx) - 0.3).abs() < 0.001, "{mode:?}");
    }
    cx.simulate_window_resize(h.window, size(px(1000.), px(700.)));
    // On an empty stage the tabs in the bar come.
    stage(&h, cx, StageMove::DockToBar(one));
    stage(&h, cx, StageMove::DockToBar(two));
    assert!(on_stage(&h, cx).is_empty());
    slowly(&h, cx, &twice(ground));
    assert_eq!(on_stage(&h, cx).len(), 2);
}

#[gpui_kit::test]
async fn the_bar_goes_to_the_edge_it_is_dragged_to(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/draft"]).await;
    let edge = |h: &Harness, cx: &mut TestAppContext| desks(h, cx).bar_edge();
    // It is pressed by accident more easily than what is on it.
    let from = bar(&h, cx);
    slowly(&h, cx, &[Press(from, 1), To(from + point(px(0.), px(20.)))]);
    assert!(!drags(&h, cx));
    slowly(&h, cx, &[Release(from, 1)]);
    let window = Bounds {
        origin: Point::default(),
        size: size(px(1000.), px(700.)),
    };
    let edges = [
        (DockEdge::Bottom, (0.5, 0.95)),
        (DockEdge::Left, (0.02, 0.5)),
        (DockEdge::Right, (0.98, 0.5)),
        (DockEdge::Top, (0.5, 0.05)),
    ];
    for (to_edge, (x, y)) in edges {
        let from = bar(&h, cx);
        slowly(&h, cx, &held(from, spot(window, x, y)));
        let guide = bounds(&h, cx, "edge-guide");
        let (w, h_) = (guide.size.width, guide.size.height);
        match to_edge {
            DockEdge::Top | DockEdge::Bottom => assert_eq!((w, h_), (px(1000.), px(40.))),
            DockEdge::Left | DockEdge::Right => assert_eq!((w, h_), (px(210.), px(700.))),
        }
        match to_edge {
            DockEdge::Top => assert_eq!(guide.top(), px(0.)),
            DockEdge::Bottom => assert_eq!(guide.bottom(), px(700.)),
            DockEdge::Left => assert_eq!(guide.left(), px(0.)),
            DockEdge::Right => assert_eq!(guide.right(), px(1000.)),
        }
        slowly(&h, cx, &[Release(spot(window, x, y), 1)]);
        assert_eq!(edge(&h, cx), to_edge);
        assert_eq!(bounds(&h, cx, "bar"), guide, "it is where that was");
    }
    // Nowhere near one, and nothing happens.
    let from = bar(&h, cx);
    slowly(&h, cx, &held(from, window.center()));
    assert!(drags(&h, cx) && try_bounds(&h, cx, "edge-guide").is_none());
    slowly(&h, cx, &[Release(window.center(), 1)]);
    assert_eq!(edge(&h, cx), DockEdge::Top);

    // A narrow window has no room for it at a side.
    cx.simulate_window_resize(h.window, size(px(700.), px(700.)));
    drawn(&h, cx);
    let window = Bounds {
        size: size(px(700.), px(700.)),
        ..window
    };
    let at_a_side = [(DockEdge::Bottom, 0.02), (DockEdge::Top, 0.98)];
    for (to_edge, x) in at_a_side {
        let was = edge(&h, cx);
        let from = bar(&h, cx);
        let to = spot(window, x, 0.5);
        slowly(&h, cx, &held(from, to));
        assert!(drags(&h, cx) && try_bounds(&h, cx, "edge-guide").is_none());
        slowly(&h, cx, &[Release(to, 1)]);
        assert_eq!(edge(&h, cx), was);
        // In the corner it goes above or below.
        let to = spot(
            window,
            x,
            if to_edge == DockEdge::Top { 0.03 } else { 0.97 },
        );
        slowly(&h, cx, &held(from, to));
        let guide = bounds(&h, cx, "edge-guide");
        slowly(&h, cx, &[Release(to, 1)]);
        assert_eq!(edge(&h, cx), to_edge);
        assert_eq!(bounds(&h, cx, "bar"), guide);
    }
}

#[gpui_kit::test]
async fn a_press_on_a_pill_is_one_on_what_is_seen_of_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let first = tabs[0];
    // More than the bar has room for.
    for _ in 0..12 {
        stage(&h, cx, StageMove::OpenGroup(1));
    }
    let last = active(&h, cx);
    cx.simulate_window_resize(h.window, size(px(1000.), px(400.)));
    let to = point(px(500.), px(300.));
    for edge in [DockEdge::Top, DockEdge::Left] {
        stage(&h, cx, StageMove::SetDockEdge(edge));
        stage(&h, cx, StageMove::Solo(last));
        let back = point(px(2000.), px(2000.));
        let on = match edge.is_side() {
            true => point(px(0.), px(-14.)),
            false => point(px(-40.), px(0.)),
        };
        for by in [back, on] {
            h.frame(cx, |w, cx| w.scroll("pills", ScrollDelta::Pixels(by), cx));
        }
        let pill = bounds(&h, cx, ("pill", first));
        let seen = pill.intersect(&bounds(&h, cx, "pills"));
        assert!(seen.left() > pill.left() || seen.top() > pill.top());
        // What is hidden of it is not pressed where it would be, beside the row.
        let hidden = match edge.is_side() {
            true => point(pill.center().x, (pill.top() + seen.top()) / 2.),
            false => point((pill.left() + seen.left()) / 2., pill.center().y),
        };
        slowly(&h, cx, &held(hidden, to));
        assert!(try_bounds(&h, cx, "drag-card").is_none(), "{edge:?}");
        h.press(cx, "escape", 1);
        slowly(&h, cx, &[Release(to, 1)]);
        assert_eq!(on_stage(&h, cx), [last]);
        // At the end of it is the button that closes it.
        let at = point(seen.left() + px(4.), seen.bottom() - px(4.));
        slowly(&h, cx, &held(at, to));
        assert!(try_bounds(&h, cx, "drag-card").is_some(), "{edge:?}");
        h.press(cx, "escape", 1);
        slowly(&h, cx, &[Release(to, 1)]);
        assert_eq!(on_stage(&h, cx), [last]);
        slowly(&h, cx, &[Press(at, 1), Release(at, 1)]);
        assert_eq!(on_stage(&h, cx), [first], "{edge:?}");
    }
}

#[gpui_kit::test]
async fn a_selection_ends_when_its_square_goes(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/draft"]).await;
    server.answer("/long", scripted::Answer::frames(&long_document("/long")));
    let article = beside(&h, cx, "/long").await;
    let view = h.update(cx, |w, _| w.document_view().cloned()).unwrap();
    let page = in_square(&h, cx, article, |s, _| s.find("page").bounds());
    slowly(&h, cx, &held(spot(page, 0.3, 0.2), spot(page, 0.5, 0.4)));
    let read = |cx: &mut TestAppContext| {
        view.read_with(cx, |d, _| (d.selected_text(), d.drag_state().clone()))
    };
    let (selected, state) = read(cx);
    assert!(!selected.is_empty() && matches!(state, DragState::Selecting { .. }));
    // It is docked by a key, and the button is let go of while it is not drawn.
    stage(&h, cx, StageMove::DockToBar(article));
    assert_eq!(read(cx), (selected.clone(), DragState::Idle));
    slowly(&h, cx, &[Release(spot(page, 0.5, 0.4), 1)]);
    stage(&h, cx, StageMove::Spread);
    let page = in_square(&h, cx, article, |s, _| s.find("page").bounds());
    slowly(&h, cx, &[To(spot(page, 0.5, 0.9))]);
    assert_eq!(read(cx).0, selected, "and nothing goes on with it");
}

#[gpui_kit::test]
async fn the_right_button_drags_nothing(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = with_docked(cx, &server, &["/draft", "/tall", "/counter"], 1).await;
    let [one, two, three] = tabs[..] else {
        panic!()
    };
    let was = desks(&h, cx);
    let to = spot(square(&h, cx, one), 0.1, 0.5);
    let right = MouseButton::Right;
    let handles = [
        pill(&h, cx, three),
        header(&h, cx, two),
        bounds(&h, cx, ("gutter", 0_usize)).center(),
        bar(&h, cx),
    ];
    for at in handles {
        mouse(&h, cx, at, right, true);
        let moves = MouseMoveEvent {
            position: to,
            pressed_button: Some(right),
            ..Default::default()
        };
        h.frame(cx, |w, cx| {
            w.dispatch_event(moves.to_platform_input(), cx);
        });
        assert!(!drags(&h, cx));
        mouse(&h, cx, to, right, false);
        assert_eq!(on_stage(&h, cx), was.current().squares());
    }
    // Nor does it end a drag of the left one.
    let from = pill(&h, cx, three);
    slowly(&h, cx, &held(from, to));
    mouse(&h, cx, to, right, true);
    // A platform that names the button pressed last says this one, though both are held.
    let moves = MouseMoveEvent {
        position: to + point(px(1.), px(0.)),
        pressed_button: Some(right),
        ..Default::default()
    };
    h.frame(cx, |w, cx| {
        w.dispatch_event(moves.to_platform_input(), cx);
    });
    assert!(drags(&h, cx));
    mouse(&h, cx, to, right, false);
    assert!(drags(&h, cx));
    slowly(&h, cx, &[Release(to, 1)]);
    assert_eq!(on_stage(&h, cx), [three, one, two]);
}

/// A platform may send the last move again and again while a button is held.
#[gpui_kit::test]
async fn a_drag_is_drawn_as_it_goes_and_not_while_it_rests(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let to = square(&h, cx, tabs[0]).center();
    let gutter = bounds(&h, cx, ("gutter", 0_usize)).center();
    let handles = [
        ("a header", header(&h, cx, tabs[1]), to),
        ("a pill", pill(&h, cx, tabs[1]), to),
        ("the bar", bar(&h, cx), to),
        ("a gutter", gutter, gutter + point(px(30.), px(0.))),
    ];
    let told = Rc::new(Cell::new(0));
    let counted = told.clone();
    let _told = cx.update(|cx| cx.observe(&h.view, move |_, _| counted.set(counted.get() + 1)));
    let asks = |cx: &mut TestAppContext, hand: Hand| {
        cx.run_until_parked();
        told.set(0);
        at_once(&h, cx, &[hand]);
        cx.run_until_parked();
        told.get()
    };
    for (what, from, to) in handles {
        slowly(&h, cx, &[Press(from, 1)]);
        assert!(asks(cx, To(to)) > 0, "{what} is dragged");
        let on = to + point(px(9.), px(9.));
        assert!(asks(cx, To(on)) > 0, "{what} goes on");
        for _ in 0..3 {
            assert_eq!(asks(cx, To(on)), 0, "{what} rests");
        }
        assert!(asks(cx, Release(on, 1)) > 0, "{what} is let go of");
        drawn(&h, cx);
    }
}

/// The square the pointer was turning something in goes, and the button is let go of where it is not
/// drawn.
#[gpui_kit::test]
async fn a_scene_turns_no_further_once_its_square_went(cx: &mut TestAppContext) {
    use rweb::data::PageData;
    use rweb::scene::{Camera3d, OrbitControls, Scene3dDesc};
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let camera = Camera3d::perspective(45.0).orbit(OrbitControls::default());
    let page = PageData::Scene(Box::new(Scene3dDesc::new(camera)));
    let page = scripted::data_page("/scene", &page);
    server.answer("/scene", scripted::Answer::frames(&page));
    let scene = beside(&h, cx, "/scene").await;
    let view = h.update(cx, |w, _| w.scene_view().cloned()).unwrap();
    let angles =
        |cx: &mut TestAppContext| view.read_with(cx, |s, _| s.viewport().orbit().unwrap().angles());
    let at = in_square(&h, cx, scene, |s, _| s.find("page").bounds());
    let (still, to) = (angles(cx), spot(at, 0.6, 0.6));
    slowly(&h, cx, &held(spot(at, 0.4, 0.4), to));
    let turned = angles(cx);
    assert_ne!(turned, still);
    h.press(cx, "secondary-d", 1);
    assert_eq!(on_stage(&h, cx), [tabs[0]]);
    slowly(&h, cx, &[Release(to, 1)]);
    stage(&h, cx, StageMove::Spread);
    // Something else is dragged over, in the page beside it.
    let other = in_square(&h, cx, tabs[0], |s, _| s.find("page").bounds());
    slowly(&h, cx, &held(spot(other, 0.5, 0.8), spot(other, 0.8, 0.95)));
    assert_eq!(angles(cx), turned);
}

#[gpui_kit::test]
async fn a_button_is_no_handle(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let to = square(&h, cx, tabs[1]).center();
    let lock = in_square(&h, cx, tabs[0], |s, _| s.find("lock").bounds());
    let in_the_bar: [ElementId; 5] = [
        ("desk", 1_usize).into(),
        ("pill-close", tabs[0]).into(),
        "new-tab".into(),
        "spread".into(),
        "menu-button".into(),
    ];
    let mut buttons = vec![lock];
    buttons.extend(in_the_bar.map(|id| bounds(&h, cx, id)));
    for button in buttons {
        slowly(&h, cx, &held(button.center(), to));
        assert!(!drags(&h, cx));
        slowly(&h, cx, &[Release(to, 1)]);
        assert_eq!(on_stage(&h, cx), tabs);
    }
    // Nor is a field, whose text is selected by it.
    stage(&h, cx, StageMove::Focus(tabs[1]));
    h.press(cx, "secondary-l", 1);
    let field = in_square(&h, cx, tabs[1], |s, _| s.find("url-editing").bounds());
    let to = square(&h, cx, tabs[0]).center();
    slowly(&h, cx, &held(field.center(), to));
    assert!(!drags(&h, cx) && is_typing(&h, cx, tabs[1]));
}

#[gpui_kit::test]
async fn a_drag_hides_every_web_view_and_a_gutter_none(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let [(one, first), (two, second)] = &views;
    let shown = || (first.is_visible(), second.is_visible());
    let (all, none) = ((true, true), (false, false));
    let middle = bounds(&h, cx, "stage").center();
    let handles = [header(&h, cx, *one), pill(&h, cx, *two), bar(&h, cx)];
    for from in handles {
        // At once, not with the next frame: a web view would be drawn over the card, and have the
        // pointer's moves.
        let pressed = at_once_and(&h, cx, &[Press(from, 1)], |_, _| shown());
        assert_eq!(pressed, all, "only pressed");
        let moves = at_once_and(&h, cx, &[To(middle)], |_, _| shown());
        assert_eq!(moves, none);
        drawn(&h, cx);
        assert_eq!(shown(), none);
        let given_up = at_once_and(&h, cx, &[], |w, cx| {
            let escape = Keystroke::parse("escape").expect("a key");
            w.dispatch_keystroke(escape, cx);
            shown()
        });
        assert_eq!(given_up, all);
        slowly(&h, cx, &[Release(middle, 1)]);
        // Let go of where nothing happens, or lost.
        at_once(&h, cx, &[Press(from, 1), To(middle), To(from)]);
        assert_eq!(shown(), none);
        let let_go = at_once_and(&h, cx, &[Release(from, 1)], |_, _| shown());
        assert_eq!(let_go, all);
        at_once(&h, cx, &[Press(from, 1), To(middle)]);
        passes(&h, cx, middle);
        assert_eq!(shown(), all);
    }
    let gutter = bounds(&h, cx, ("gutter", 0_usize)).center();
    let wide = first.bounds().width;
    slowly(&h, cx, &held(gutter, gutter - point(px(100.), px(0.))));
    assert_eq!(shown(), all);
    assert!(first.bounds().width < wide - 90., "and they follow");
    slowly(&h, cx, &[Release(gutter - point(px(100.), px(0.)), 1)]);
    assert_eq!(shown(), all);
}

/// A web view lies over all the window draws: where its square was before a drop there is something else
/// now, or will be with the next frame.
#[gpui_kit::test]
async fn a_web_view_shows_in_its_new_place_after_a_drop(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let [(one, first), (two, second)] = &views;
    // What was dragged, or chosen, is done by `last`: none of `views` shows before it is where it goes.
    let check = |cx: &mut TestAppContext,
                 what: &str,
                 last: &[Hand],
                 views: &[&rweb_webview::scripted::ScriptedSurface]| {
        let bounds = || views.iter().map(|v| v.bounds()).collect::<Vec<_>>();
        let hidden = || views.iter().all(|v| !v.is_visible());
        assert!(hidden(), "{what}");
        for view in views {
            view.take_calls();
        }
        let was = bounds();
        assert!(at_once_and(&h, cx, last, |_, _| hidden()), "{what}");
        rest(&h, cx);
        assert_ne!(bounds(), was, "{what}");
        for view in views {
            assert!(view.is_visible(), "{what}");
            // It shows once, on its way or there, and not where it was.
            let mut calls = view.take_calls();
            let shown = calls.iter().position(|c| *c == Call::SetVisible(true));
            assert!(shown > Some(0), "{what}: {calls:?}");
            calls.retain(|c| matches!(c, Call::SetVisible(_)));
            assert_eq!(calls.len(), 1, "{what}: {calls:?}");
        }
    };
    let both = [first, second];
    // On the other, and below it.
    for (x, y) in [(0.5, 0.5), (0.5, 0.9)] {
        let from = header(&h, cx, *one);
        let to = spot(square(&h, cx, *two), x, y);
        slowly(&h, cx, &held(from, to));
        check(cx, "a square", &[Release(to, 1)], &both);
    }
    // The bar to a side.
    let from = bar(&h, cx);
    let to = point(px(20.), px(350.));
    slowly(&h, cx, &held(from, to));
    check(cx, "the bar", &[Release(to, 1)], &both);
    // A row of the sheet that moves a square.
    act(&h, cx, (called("Keyboard Shortcuts").action)());
    let row = bounds(&h, cx, "command-move-square-up").center();
    check(cx, "a row", &[Press(row, 1), Release(row, 1)], &both);
    // A row of the menu of a tab that leaves all the room to one of them.
    for (tab, id) in [(*two, "about-put-in-bar"), (*one, "about-show-only-this")] {
        on_pill(&h, cx, tab);
        let row = bounds(&h, cx, id).center();
        check(cx, id, &[Press(row, 1), Release(row, 1)], &[first]);
        assert_eq!(on_stage(&h, cx), [*one]);
        assert!(!second.is_visible());
        stage(&h, cx, StageMove::BringBack(*two));
    }
    // One from the bar beside the one there is.
    stage(&h, cx, StageMove::Solo(*one));
    let from = pill(&h, cx, *two);
    let to = spot(square(&h, cx, *one), 0.9, 0.5);
    slowly(&h, cx, &held(from, to));
    check(cx, "a pill", &[Release(to, 1)], &both);
    // And a row that leaves all the room to the other.
    act(&h, cx, (called("Keyboard Shortcuts").action)());
    let row = bounds(&h, cx, "command-close-tab").center();
    check(
        cx,
        "a tab goes",
        &[Press(row, 1), Release(row, 1)],
        &[first],
    );
    assert!(second.is_closed());
}

#[gpui_kit::test]
async fn no_page_hears_the_pointer_while_something_is_dragged(cx: &mut TestAppContext) {
    use rweb_browser::tip::REST;
    let paths = ["/orders/1/shipping"; 2];
    let (h, tabs, _server) = example_squares(cx, &paths).await;
    let [one, _] = tabs[..] else { panic!() };
    // What has a tooltip, in the middle of the window where no edge is meant.
    let button = place(&h, cx, one, "follow").center();
    let rests = |h: &Harness, cx: &mut TestAppContext| {
        cx.executor().advance_clock(REST);
        cx.run_until_parked();
        draws(h, cx, one, "rweb-tooltip")
    };
    let from = bar(&h, cx);
    for hand in [slowly, at_once] {
        hand(&h, cx, &[Press(from, 1), To(button)]);
        assert!(drags(&h, cx));
        assert!(!rests(&h, cx));
        h.press(cx, "escape", 1);
        hand(&h, cx, &[Release(button, 1)]);
    }
    passes(&h, cx, button + point(px(1.), px(0.)));
    assert!(rests(&h, cx), "it does when nothing is dragged");

    // Nor the wheel.
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall"; 2]).await;
    let page = square(&h, cx, tabs[0]).center();
    let wheel = |h: &Harness, cx: &mut TestAppContext| {
        let turned = ScrollEvent {
            position: page,
            delta: ScrollDelta::Pixels(point(px(0.), px(-300.))),
            ..Default::default()
        };
        h.frame(cx, |w, cx| {
            w.dispatch_event(turned.to_platform_input(), cx);
        });
        drawn(h, cx);
        let anchor = h.update(cx, |w, _| w.page_scroll_of(tabs[0]));
        anchor.expect("a page").offset.floor_px()
    };
    let from = bar(&h, cx);
    slowly(&h, cx, &held(from, page));
    assert_eq!(wheel(&h, cx), 0);
    slowly(&h, cx, &[Release(page, 1)]);
    assert_eq!(wheel(&h, cx), 300);
}

#[gpui_kit::test]
async fn no_page_hears_a_key_while_something_is_dragged(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/keys"]).await;
    let [_, keys] = tabs[..] else { panic!() };
    let gutter = bounds(&h, cx, ("gutter", 0_usize)).center();
    let middle = square(&h, cx, keys).center();
    let bar = bar(&h, cx);
    for (from, to) in [(gutter, gutter + point(px(40.), px(0.))), (bar, middle)] {
        slowly(&h, cx, &held(from, to));
        // What the page bound.
        for key in ["b", "secondary-enter"] {
            h.press(cx, key, 1);
        }
        cx.run_until_parked();
        assert_eq!(text(&h, cx, keys, "told"), "");
        slowly(&h, cx, &[Release(to, 1)]);
    }
    h.press(cx, "b", 1);
    h.until(cx, "the key", |w, _| text_in(w, keys, "told") == "box ")
        .await;
}

#[gpui_kit::test]
async fn a_dialog_that_opens_under_a_drag_has_the_focus_after_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/layers"]).await;
    let page = tabs[1];
    let gutter = bounds(&h, cx, ("gutter", 0_usize)).center();
    let to = gutter + point(px(40.), px(0.));
    slowly(&h, cx, &held(gutter, to));
    h.update(cx, |w, cx| w.click_active_page("ask", cx));
    drawn(&h, cx);
    assert!(draws(&h, cx, page, "sheet") && !focused(&h, cx, page, "sheet"));
    slowly(&h, cx, &[Release(to, 1)]);
    assert!(focused(&h, cx, page, "sheet"));
}

#[gpui_kit::test]
async fn what_is_pressed_in_the_chrome_leaves_the_focus_where_it_was(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let form = tabs[1];
    h.toggle_devtools(cx);
    click(&h, cx, form, "draft");
    h.press(cx, "home", 1);
    h.press(cx, "right", 2);
    let field = field_with_focus(&h, cx);
    let caret = in_field(&h, cx, &field);
    let handles = [
        ("the drawer", bounds(&h, cx, "devtools").center()),
        ("a header", header(&h, cx, form)),
        ("its own pill", pill(&h, cx, form)),
        ("the bar", bar(&h, cx)),
        ("a gutter", bounds(&h, cx, ("gutter", 0_usize)).center()),
        (
            "the ground",
            bounds(&h, cx, "stage").origin + point(px(4.), px(4.)),
        ),
    ];
    for button in [MouseButton::Left, MouseButton::Right] {
        for (what, at) in handles {
            mouse(&h, cx, at, button, true);
            if button == MouseButton::Left {
                drawn(&h, cx);
                assert_eq!(field_with_focus(&h, cx), field, "{what}");
            }
            mouse(&h, cx, at, button, false);
            // The right button has a menu there, which gives the keyboard back.
            if (what, button) == ("its own pill", MouseButton::Right) {
                assert!(in_overlay(&h, cx));
                h.press(cx, "escape", 1);
            }
            assert_eq!(field_with_focus(&h, cx), field, "{what}");
            assert_eq!(in_field(&h, cx, &field), caret, "{what}");
        }
    }
    // And an address that is being typed is left by it.
    for (what, at) in handles {
        h.press(cx, "secondary-l", 1);
        assert!(is_typing(&h, cx, form));
        press_at(&h, cx, at);
        assert!(!is_typing(&h, cx, form), "{what}");
    }
}

#[gpui_kit::test]
async fn what_was_dragged_is_not_clicked(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let tab = tabs[0];
    let url = in_square(&h, cx, tab, |s, _| s.find("url").bounds());
    let (from, to) = (spot(url, 0.2, 0.5), spot(url, 0.8, 0.5));
    // Let go of where it was pressed, with a move or none; and given up there.
    let gives_up = |h: &Harness, cx: &mut TestAppContext| h.press(cx, "escape", 1);
    let loses = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, cx| w.toggle_engine_info(cx));
        h.update(cx, |w, cx| w.toggle_engine_info(cx));
    };
    let goes_on = |_: &Harness, _: &mut TestAppContext| ();
    for meanwhile in [
        &goes_on as &dyn Fn(&Harness, &mut TestAppContext),
        &gives_up,
        &loses,
    ] {
        slowly(&h, cx, &[Press(from, 1), To(to)]);
        assert!(drags(&h, cx));
        meanwhile(&h, cx);
        slowly(&h, cx, &[Release(to, 1)]);
        assert!(!drags(&h, cx) && !is_typing(&h, cx, tab));
    }
    at_once(&h, cx, &[Press(from, 1), Release(to, 1)]);
    assert!(!is_typing(&h, cx, tab));
    // A hand that shakes clicks.
    let shaken = from + point(px(3.), px(1.));
    slowly(&h, cx, &[Press(from, 1), To(shaken), Release(shaken, 1)]);
    assert!(is_typing(&h, cx, tab));
}

/// The menu that the component library draws for a text field, where the platform has none of its own,
/// lies over all that hears of the pointer for the browser.
#[cfg(target_os = "linux")]
#[gpui_kit::test]
async fn a_drag_whose_release_was_lost_swallows_no_click_on_a_menu(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let field = place(&h, cx, tabs[0], "draft").center();
    let from = header(&h, cx, tabs[1]);
    let to = square(&h, cx, tabs[0]).center();
    slowly(&h, cx, &held(from, to));
    passes(&h, cx, field);
    assert!(!drags(&h, cx));
    mouse(&h, cx, field, MouseButton::Right, true);
    mouse(&h, cx, field, MouseButton::Right, false);
    let menu = bounds(&h, cx, "popup-menu");
    // Its last item.
    let last = point(menu.center().x, menu.bottom() - px(17.));
    press_at(&h, cx, last);
    assert!(try_bounds(&h, cx, "popup-menu").is_none());
    let field = field_with_focus(&h, cx);
    assert_eq!(in_field(&h, cx, &field).2, 0.."first".len());
}

/// The first of two quick clicks can bring a button under the pointer: here the one that closes the tab
/// whose pill it scrolled into sight.
#[gpui_kit::test]
async fn a_second_click_closes_no_tab_the_first_one_was_not_on(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    // More than the bar has room for.
    for _ in 0..12 {
        stage(&h, cx, StageMove::OpenGroup(1));
    }
    cx.simulate_window_resize(h.window, size(px(950.), px(700.)));
    stage(&h, cx, StageMove::Solo(tabs[0]));
    let row = bounds(&h, cx, "pills");
    let all: Vec<TabKey> = desks(&h, cx).current().tabs().collect();
    let is_there = |h: &Harness, cx: &mut TestAppContext, tab| desks(h, cx).find(tab).is_some();
    // The last pill in sight, of which only a part is.
    let cut = all.iter().copied().find(|tab| {
        let pill = bounds(&h, cx, ("pill", *tab));
        pill.left() < row.right() - px(12.) && pill.right() > row.right()
    });
    let cut = cut.expect("the row ends in the middle of one");
    let at = point(row.right() - px(8.), row.center().y);
    slowly(&h, cx, &[Press(at, 1), Release(at, 1)]);
    assert_eq!(active(&h, cx), cut);
    assert!(bounds(&h, cx, ("pill-close", cut)).contains(&at));
    slowly(&h, cx, &[Press(at, 2), Release(at, 2)]);
    assert!(is_there(&h, cx, cut));
    // Whose first press was on the button closes it, wherever that was let go of.
    let away = point(px(400.), px(400.));
    slowly(&h, cx, &[Press(at, 1), Release(away, 1)]);
    assert!(is_there(&h, cx, cut));
    slowly(&h, cx, &[Press(at, 2), Release(at, 2)]);
    assert!(!is_there(&h, cx, cut));
    // And a single click, and the keyboard after a click that did nothing.
    let next = active(&h, cx);
    let close = bounds(&h, cx, ("pill-close", next)).center();
    slowly(&h, cx, &[Press(close, 2), Release(close, 2)]);
    assert!(is_there(&h, cx, next));
    ring_on_pill(&h, cx, next);
    h.press(cx, "delete", 1);
    assert!(!is_there(&h, cx, next));
    // The pill of the one that shows now may be out of sight. That of another one:
    stage(&h, cx, StageMove::Solo(all[1]));
    let next = active(&h, cx);
    let close = bounds(&h, cx, ("pill-close", next)).center();
    slowly(&h, cx, &[Press(close, 1), Release(close, 1)]);
    assert!(!is_there(&h, cx, next));
}

/// The next square comes where the first one was, with its header and all buttons in it.
#[gpui_kit::test]
async fn a_double_click_puts_one_square_in_the_bar(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall", "/draft"]).await;
    let [one, two, three] = tabs[..] else {
        panic!()
    };
    rest(&h, cx);
    let dock = |h: &Harness, cx: &mut TestAppContext, tab| {
        in_square(h, cx, tab, |s, _| s.find("dock").bounds())
    };
    let at = dock(&h, cx, two).center();
    let twice = [Press(at, 1), Release(at, 1), Press(at, 2), Release(at, 2)];
    slowly(&h, cx, &twice);
    assert_eq!(on_stage(&h, cx), [one, three]);
    assert!(dock(&h, cx, three).contains(&at), "it came there");
}

/// The square that is left has fewer buttons in its header: the one that locks it comes where the other was
/// closed. The second click of a double click there is not meant for that.
#[gpui_kit::test]
async fn a_double_click_that_closes_a_square_locks_none(cx: &mut TestAppContext) {
    for locked in [true, false] {
        let server = scripted::Server::default();
        let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
        let [one, two] = tabs[..] else { panic!() };
        if locked {
            stage(&h, cx, StageMove::ToggleLock(one));
        }
        rest(&h, cx);
        let close = in_square(&h, cx, two, |s, _| s.find("close").bounds());
        let at = close.top_right() + point(px(-6.), px(6.));
        let twice = [Press(at, 1), Release(at, 1), Press(at, 2), Release(at, 2)];
        slowly(&h, cx, &twice);
        assert_eq!(on_stage(&h, cx), [one]);
        let lock = in_square(&h, cx, one, |s, _| s.find("lock").bounds());
        assert!(lock.contains(&at), "{lock:?} is not at {at:?}");
        assert_eq!(desks(&h, cx).is_locked(one), locked);
        // The next one is.
        slowly(&h, cx, &[Press(at, 1), Release(at, 1)]);
        assert_ne!(desks(&h, cx).is_locked(one), locked);
        // So is the second of two when the first was beside it, and closed nothing.
        let beside = lock.origin + point(px(-6.), px(12.));
        let twice = [
            Press(beside, 1),
            Release(beside, 1),
            Press(at, 2),
            Release(at, 2),
        ];
        slowly(&h, cx, &twice);
        assert_eq!(desks(&h, cx).is_locked(one), locked);
    }
}

/// Nor is it when the first click was on a menu, or on a row that went with it.
#[gpui_kit::test]
async fn a_double_click_on_what_goes_locks_no_square_behind_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let [one, two] = tabs[..] else { panic!() };
    let lock = |h: &Harness, cx: &mut TestAppContext, tab| {
        in_square(h, cx, tab, |s, _| s.find("lock").bounds())
    };
    let is_locked = |h: &Harness, cx: &mut TestAppContext, tab| desks(h, cx).is_locked(tab);
    let twice = |h: &Harness, cx: &mut TestAppContext, at| {
        let twice = [Press(at, 1), Release(at, 1), Press(at, 2), Release(at, 2)];
        slowly(h, cx, &twice);
    };
    // One below the other: the menu of the upper page hangs over the header of the lower one.
    stage(&h, cx, StageMove::DockToBar(two));
    let drop = Some((one, DropAction::Split(SplitSide::Bottom)));
    let (tab, ratio) = (two, None);
    stage(&h, cx, StageMove::PullToStage { tab, drop, ratio });
    let at = lock(&h, cx, two).center();
    let menu = |h: &Harness, cx: &mut TestAppContext, from| {
        click_with(h, cx, from, MouseButton::Right, Modifiers::none());
        bounds(h, cx, "about-reload")
    };
    let from = at - point(px(110.), px(120.));
    let row = menu(&h, cx, from);
    h.press(cx, "escape", 1);
    let from = from + point(px(0.), at.y - row.center().y);
    for locked in [false, true] {
        let row = menu(&h, cx, from);
        assert!(
            row.contains(&at),
            "{locked}: {row:?} from {from:?}, not over {at:?}"
        );
        twice(&h, cx, at);
        assert!(!in_overlay(&h, cx));
        assert_eq!(is_locked(&h, cx, two), locked, "a menu");
        stage(&h, cx, StageMove::ToggleLock(two));
    }
    // The row of find is above a square that is alone.
    stage(&h, cx, StageMove::Solo(one));
    for locked in [false, true] {
        h.press(cx, "secondary-f", 1);
        rest(&h, cx);
        let at = bounds(&h, cx, "find-close").center();
        twice(&h, cx, at);
        let lock = lock(&h, cx, one);
        assert!(lock.contains(&at), "{lock:?} came to {at:?}");
        assert_eq!(is_locked(&h, cx, one), locked, "find");
        stage(&h, cx, StageMove::ToggleLock(one));
    }
}

/// A double click closes one tab. Who clicks on where the buttons come one after the other closes them all.
#[gpui_kit::test]
async fn quick_clicks_close_one_tab_after_the_other_but_the_second_one(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/draft"]).await;
    for _ in 0..6 {
        stage(&h, cx, StageMove::OpenGroup(1));
    }
    let count = |h: &Harness, cx: &mut TestAppContext| desks(h, cx).current().len();
    let first = desks(&h, cx).current().tabs().next().unwrap();
    let at = bounds(&h, cx, ("pill-close", first)).center();
    let before = count(&h, cx);
    let mut left = Vec::new();
    for click in 1..=5 {
        slowly(&h, cx, &[Press(at, click), Release(at, click)]);
        left.push(before - count(&h, cx));
    }
    assert_eq!(left, [1, 1, 2, 3, 4]);
}

#[gpui_kit::test]
async fn nothing_is_dragged_under_an_overlay(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let was = desks(&h, cx);
    let from = header(&h, cx, tabs[0]);
    let to = spot(square(&h, cx, tabs[1]), 0.9, 0.5);
    let toggle = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, cx| w.toggle_engine_info(cx));
        drawn(h, cx);
    };
    toggle(&h, cx);
    slowly(&h, cx, &held(from, to));
    assert!(!drags(&h, cx));
    slowly(&h, cx, &[Release(to, 1)]);
    // One that opens under what is dragged, or only pressed, ends that.
    for hands in [&held(from, to)[..], &held(from, to)[..1]] {
        h.press(cx, "escape", 1);
        slowly(&h, cx, hands);
        toggle(&h, cx);
        assert_eq!(h.update(cx, |w, _| w.overlays()), 1);
        slowly(&h, cx, &[To(to)]);
        assert!(!drags(&h, cx));
        slowly(&h, cx, &[Release(to, 1)]);
    }
    assert_eq!(on_stage(&h, cx), was.current().squares());
}

#[gpui_kit::test]
async fn a_tab_that_is_closed_while_its_pill_is_dragged_ends_the_drag(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall", "/counter"]).await;
    let [one, two, three] = tabs[..] else {
        panic!()
    };
    assert_eq!(active(&h, cx), three);
    let (from, to) = (pill(&h, cx, three), square(&h, cx, one).center());
    slowly(&h, cx, &held(from, to));
    assert_eq!(h.update(cx, |w, _| w.overlays()), 1);
    h.press(cx, "secondary-w", 1);
    assert_eq!(on_stage(&h, cx), [one, two]);
    assert!(!drags(&h, cx));
    assert_eq!(h.update(cx, |w, _| w.overlays()), 0);
    let was = desks(&h, cx);
    slowly(&h, cx, &[To(to), Release(to, 1)]);
    assert_eq!(desks(&h, cx), was);
    // What stays on the desk stays in the hand, and goes where the squares are now.
    let from = header(&h, cx, two);
    let to = spot(square(&h, cx, one), 0.1, 0.3);
    slowly(&h, cx, &held(from, to));
    let was = bounds(&h, cx, "drop-preview");
    stage(&h, cx, StageMove::Open { beside: Some(one) });
    let now = bounds(&h, cx, "drop-preview");
    assert!(!same(was, now), "also under a hand that does not move");
    let to = spot(square(&h, cx, one), 0.5, 0.1);
    slowly(&h, cx, &[To(to), Release(to, 1)]);
    let (one_at, two_at) = (square(&h, cx, one), square(&h, cx, two));
    assert!(two_at.bottom() < one_at.top() && two_at.left() == one_at.left());
}

/// Presses the button of the mouse that goes back, or the one that goes forward, at `at`.
fn history_button(h: &Harness, cx: &mut TestAppContext, at: Point<Pixels>, back: bool) {
    let direction = match back {
        true => NavigationDirection::Back,
        false => NavigationDirection::Forward,
    };
    let button = MouseButton::Navigate(direction);
    mouse(h, cx, at, button, true);
    mouse(h, cx, at, button, false);
    drawn(h, cx);
}

#[gpui_kit::test]
async fn the_mouse_goes_back_and_forward_in_the_square_it_is_on(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let visit = async |h: &Harness, cx: &mut TestAppContext, path: &str| {
        server.answer(path, scripted::Answer::frames(&doc_bytes(path, path)));
        go(h, cx, path);
        h.ready(cx).await;
        drawn(h, cx);
        active(h, cx)
    };
    // Two squares, each gone from one page to the next, and one that has only its first.
    let mut tabs = Vec::new();
    for paths in [&["/1", "/2"][..], &["/3", "/4"], &["/5"]] {
        if !tabs.is_empty() {
            stage(&h, cx, StageMove::Open { beside: None });
        }
        for path in paths {
            visit(&h, cx, path).await;
        }
        tabs.push(active(&h, cx));
    }
    let [one, two, three] = tabs[..] else {
        panic!()
    };
    let paths = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, _| {
            let path = |tab| w.tabs().tab(tab).unwrap().address().unwrap().path.clone();
            [one, two, three].map(path).join(" ")
        })
    };
    assert_eq!(paths(&h, cx), "/2 /4 /5");
    // The square under the pointer, which is not the active one before; on its page and on its header.
    let page = in_square(&h, cx, one, |s, _| s.find("page").bounds()).center();
    let on_header = header(&h, cx, two);
    for (at, tab, there, back) in [
        (page, one, "/1 /4 /5", "/2 /4 /5"),
        (on_header, two, "/2 /3 /5", "/2 /4 /5"),
    ] {
        for (goes_back, now) in [(true, there), (false, back)] {
            stage(&h, cx, StageMove::Focus(three));
            history_button(&h, cx, at, goes_back);
            assert_eq!(active(&h, cx), tab, "as any press makes it");
            h.ready(cx).await;
            assert_eq!(paths(&h, cx), now);
        }
    }

    // There is nowhere to go: nothing at all, but that its square is the active one.
    h.press(cx, "secondary-f", 1);
    history_button(&h, cx, page, false);
    assert_eq!((active(&h, cx), finds(&h, cx)), (one, true));
    assert_eq!(paths(&h, cx), "/2 /4 /5");
    h.press(cx, "escape", 1);

    // On the bar, on a pill, on a gutter and beside the squares it is for none.
    let was = desks(&h, cx);
    let gutter = bounds(&h, cx, ("gutter", 0_usize)).center();
    let beside = bounds(&h, cx, "stage").origin + point(px(4.), px(4.));
    for at in [bar(&h, cx), pill(&h, cx, two), gutter, beside] {
        history_button(&h, cx, at, true);
        assert_eq!(
            (desks(&h, cx), paths(&h, cx)),
            (was.clone(), "/2 /4 /5".into())
        );
    }
    // Nor under an overlay, or while something is dragged.
    act(&h, cx, (called("Keyboard Shortcuts").action)());
    history_button(&h, cx, page, true);
    assert_eq!(
        (desks(&h, cx), paths(&h, cx)),
        (was.clone(), "/2 /4 /5".into())
    );
    h.press(cx, "escape", 1);
    slowly(&h, cx, &held(on_header, page));
    assert!(drags(&h, cx));
    history_button(&h, cx, page, true);
    assert!(drags(&h, cx));
    assert_eq!(paths(&h, cx), "/2 /4 /5");
    h.press(cx, "escape", 1);
    history_button(&h, cx, page, true);
    h.ready(cx).await;
    assert_eq!(paths(&h, cx), "/1 /4 /5");
}

/// The commands work while something is dragged, and the step along the bar is one on every platform.
#[gpui_kit::test]
async fn a_step_along_the_bar_leaves_what_is_dragged(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let routes = ["/draft", "/tall", "/counter"];
    let (h, tabs) = with_docked(cx, &server, &routes, 1).await;
    let [one, two, three] = tabs[..] else {
        panic!()
    };
    let to = spot(square(&h, cx, one), 0.5, 0.95);
    let from = header(&h, cx, two);
    for keys in [&["ctrl-shift-tab"][..], &["ctrl-pageup", "ctrl-pagedown"]] {
        slowly(&h, cx, &held(from, to));
        // It was pressed, and is the active one.
        assert_eq!((active(&h, cx), drags(&h, cx)), (two, true));
        for keys in keys {
            h.press(cx, keys, 1);
        }
        let last = if keys.len() == 1 { one } else { two };
        assert_eq!((active(&h, cx), drags(&h, cx)), (last, true));
        // It is dropped where it is let go of all the same.
        slowly(&h, cx, &[Release(to, 1)]);
        assert_eq!((active(&h, cx), drags(&h, cx)), (two, false));
        let below = square(&h, cx, two).top() > square(&h, cx, one).top();
        assert!(below);
        stage(&h, cx, StageMove::Solo(one));
        let beside = StageMove::PullToStage {
            tab: two,
            drop: Some((one, DropAction::Split(SplitSide::Right))),
            ratio: None,
        };
        stage(&h, cx, beside);
    }
    // One that takes its place on the stage ends it, as whatever else docks it does.
    slowly(&h, cx, &held(from, to));
    h.press(cx, "ctrl-tab", 1);
    assert_eq!(on_stage(&h, cx), [one, three]);
    assert!(!drags(&h, cx));
    slowly(&h, cx, &[Release(to, 1)]);
    assert_eq!(on_stage(&h, cx), [one, three]);
}

/// What the user sees of the desks: the edge the bar is at, which desk is in front, its active tab, its
/// squares and which of them are locked.
type Seen = (DockEdge, usize, Option<TabKey>, Vec<TabKey>, Vec<bool>);

fn seen(h: &Harness, cx: &mut TestAppContext) -> (Seen, StageLayout) {
    drawn(h, cx);
    let layout = h.update(cx, |w, _| w.stage_layout().clone());
    let desks = desks(h, cx);
    let squares = desks.on_screen();
    let locked = squares.iter().map(|tab| desks.is_locked(*tab)).collect();
    let active = desks.current().active();
    let seen = (
        desks.bar_edge(),
        desks.current_index(),
        active,
        squares,
        locked,
    );
    (seen, layout)
}

/// The middle of `rect`, as a point of the window.
fn middle(rect: TileRect) -> Point<Pixels> {
    let (x, y) = rect.center();
    point(px(x), px(y))
}

/// Something the pointer does, and the command that does it too.
struct Does {
    command: &'static str,
    /// What is done to one square on the left of two, one above the other, with a fourth tab in the bar.
    first: Vec<StageMove>,
    /// How wide the window is.
    width: f32,
    /// What the hand does then. It is told where everything is after the command.
    hand: fn(&Harness, &mut TestAppContext, &[TabKey], &StageLayout) -> Vec<Hand>,
}

#[gpui_kit::test]
async fn everything_the_pointer_does_is_a_command(cx: &mut TestAppContext) {
    fn drops(from: Point<Pixels>, to: Point<Pixels>) -> Vec<Hand> {
        [&held(from, to)[..], &[Release(to, 1)]].concat()
    }
    fn clicks(at: Point<Pixels>) -> Vec<Hand> {
        vec![Press(at, 1), Release(at, 1)]
    }
    fn twice(at: Point<Pixels>) -> Vec<Hand> {
        vec![Press(at, 1), Release(at, 1), Press(at, 2), Release(at, 2)]
    }
    /// Beside the squares.
    fn ground(h: &Harness, cx: &mut TestAppContext) -> Point<Pixels> {
        bounds(h, cx, "stage").origin + point(px(4.), px(4.))
    }
    /// Gutter `n` to where it is after the command.
    fn gutter(h: &Harness, cx: &mut TestAppContext, n: usize, after: &StageLayout) -> Vec<Hand> {
        let from = bounds(h, cx, ("gutter", n)).center();
        drops(from, middle(after.gutters[n].rect))
    }
    fn swaps(h: &Harness, cx: &mut TestAppContext, tab: TabKey, with: TabKey) -> Vec<Hand> {
        let from = header(h, cx, tab);
        drops(from, square(h, cx, with).center())
    }
    /// The bar to this place in the window.
    fn bar_to(h: &Harness, cx: &mut TestAppContext, x: f32, y: f32) -> Vec<Hand> {
        let from = bar(h, cx);
        drops(from, point(px(1000. * x), px(700. * y)))
    }
    fn lock(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Vec<Hand> {
        clicks(in_square(h, cx, tab, |s, _| s.find("lock").bounds()).center())
    }
    fn button(h: &Harness, cx: &mut TestAppContext, id: impl Into<ElementId>) -> Vec<Hand> {
        clicks(bounds(h, cx, id).center())
    }

    let server = scripted::Server::default();
    let routes = ["/draft", "/tall", "/counter", "/layers"];
    let (h, tabs) = squares(cx, &server, &routes).await;
    let [one, two, three, four] = tabs[..] else {
        panic!()
    };
    let does = |command, first: &[StageMove], hand| Does {
        command,
        first: first.to_vec(),
        width: 1000.,
        hand,
    };
    let on = StageMove::Focus;
    let resized = StageMove::Resize {
        path: Vec::new(),
        ratio: 0.3,
    };
    let docked = |tabs: &[TabKey]| -> Vec<StageMove> {
        tabs.iter().map(|tab| StageMove::DockToBar(*tab)).collect()
    };
    let bar_at = |edge| [StageMove::SetDockEdge(edge)];
    let narrow = |command, mode| Does {
        width: 700.,
        ..does(command, &[StageMove::SetMobileMode(mode)], |h, cx, _, _| {
            button(h, cx, "mobile-mode")
        })
    };
    let all = [
        // A square to the middle of its neighbour, or to an edge where it has none.
        does("Move Square Left", &[on(two)], |h, cx, tabs, _| {
            swaps(h, cx, tabs[1], tabs[0])
        }),
        does("Move Square Right", &[on(one)], |h, cx, tabs, _| {
            swaps(h, cx, tabs[0], tabs[1])
        }),
        does("Move Square Up", &[on(three)], |h, cx, tabs, _| {
            swaps(h, cx, tabs[2], tabs[1])
        }),
        does("Move Square Down", &[on(two)], |h, cx, tabs, _| {
            swaps(h, cx, tabs[1], tabs[2])
        }),
        does("Move Square Right", &[on(two)], |h, cx, tabs, _| {
            let to = spot(square(h, cx, tabs[2]), 0.9, 0.5);
            drops(header(h, cx, tabs[1]), to)
        }),
        does("Make Square Wider", &[on(one)], |h, cx, _, after| {
            gutter(h, cx, 0, after)
        }),
        does("Make Square Narrower", &[on(one)], |h, cx, _, after| {
            gutter(h, cx, 0, after)
        }),
        does("Make Square Taller", &[on(two)], |h, cx, _, after| {
            gutter(h, cx, 1, after)
        }),
        does("Make Square Shorter", &[on(two)], |h, cx, _, after| {
            gutter(h, cx, 1, after)
        }),
        does("Make Squares Equal", &[resized], |h, cx, _, _| {
            twice(ground(h, cx))
        }),
        // By its header onto the bar, and by the button on that.
        does("Put Square in Bar", &[on(two)], |h, cx, tabs, _| {
            let from = header(h, cx, tabs[1]);
            drops(from, bar(h, cx))
        }),
        does("Put Square in Bar", &[on(two)], |h, cx, tabs, _| {
            let dock = in_square(h, cx, tabs[1], |s, _| s.find("dock").bounds());
            clicks(dock.center())
        }),
        // Where it was: below the other.
        does(
            "Bring Back Last Square",
            &docked(&[three]),
            |h, cx, tabs, _| {
                let to = spot(square(h, cx, tabs[1]), 0.5, 0.9);
                drops(pill(h, cx, tabs[2]), to)
            },
        ),
        does("Show Only This Square", &[on(two)], |h, cx, tabs, _| {
            twice(header(h, cx, tabs[1]))
        }),
        does(
            "Show Tabs Side by Side",
            &[StageMove::Solo(two)],
            |h, cx, tabs, _| twice(header(h, cx, tabs[1])),
        ),
        does(
            "This Square Alone, and Back",
            &[on(two)],
            |h, cx, tabs, _| twice(header(h, cx, tabs[1])),
        ),
        does(
            "Show Tabs Side by Side",
            &[StageMove::Solo(two)],
            |h, cx, _, _| button(h, cx, "spread"),
        ),
        does(
            "Show Tabs Side by Side",
            &docked(&[one, two, three]),
            |h, cx, _, _| twice(ground(h, cx)),
        ),
        does("Next Square", &[on(one)], |h, cx, tabs, _| {
            clicks(square(h, cx, tabs[1]).center())
        }),
        does(
            "Go to the Square on the Right",
            &[on(one)],
            |h, cx, tabs, _| clicks(square(h, cx, tabs[1]).center()),
        ),
        does(
            "Go to the Square on the Left",
            &[on(two)],
            |h, cx, tabs, _| clicks(square(h, cx, tabs[0]).center()),
        ),
        does("Go to the Square Below", &[on(two)], |h, cx, tabs, _| {
            clicks(square(h, cx, tabs[2]).center())
        }),
        does("Go to the Square Above", &[on(three)], |h, cx, tabs, _| {
            clicks(square(h, cx, tabs[1]).center())
        }),
        does("Next Square", &[on(three)], |h, cx, tabs, _| {
            clicks(pill(h, cx, tabs[0]))
        }),
        // The pill of the next square; and one in the bar, pulled to the middle of the active square.
        does("Next Tab", &[on(one)], |h, cx, tabs, _| {
            clicks(pill(h, cx, tabs[1]))
        }),
        does("Next Tab", &[on(three)], |h, cx, tabs, _| {
            clicks(pill(h, cx, tabs[3]))
        }),
        does("Next Tab", &[on(three)], |h, cx, tabs, _| {
            drops(pill(h, cx, tabs[3]), square(h, cx, tabs[2]).center())
        }),
        does("Previous Tab", &[on(three)], |h, cx, tabs, _| {
            clicks(pill(h, cx, tabs[1]))
        }),
        does("Previous Tab", &[on(one)], |h, cx, tabs, _| {
            drops(pill(h, cx, tabs[3]), square(h, cx, tabs[0]).center())
        }),
        does("Lock Square", &[on(two)], |h, cx, tabs, _| {
            lock(h, cx, tabs[1])
        }),
        does(
            "Unlock Square",
            &[on(two), StageMove::ToggleLock(two)],
            |h, cx, tabs, _| lock(h, cx, tabs[1]),
        ),
        does("Bar at Left", &[], |h, cx, _, _| bar_to(h, cx, 0.02, 0.5)),
        does("Bar at Bottom", &[], |h, cx, _, _| bar_to(h, cx, 0.5, 0.97)),
        does("Bar at Right", &bar_at(DockEdge::Left), |h, cx, _, _| {
            bar_to(h, cx, 0.98, 0.5)
        }),
        does("Bar at Top", &bar_at(DockEdge::Bottom), |h, cx, _, _| {
            bar_to(h, cx, 0.5, 0.03)
        }),
        narrow("1 Square", MobileStageMode::TwoUpSplit),
        narrow("2 Squares", MobileStageMode::OneUp),
        does("Desk 2", &[], |h, cx, _, _| {
            button(h, cx, ("desk", 1_usize))
        }),
        does("Desk 1", &[StageMove::SwitchDesk(2)], |h, cx, _, _| {
            button(h, cx, ("desk", 0_usize))
        }),
    ];
    // As it is before each: one beside two of half the height, and four in the bar.
    let begin = |h: &Harness, cx: &mut TestAppContext, does: &Does| {
        let under = |tab, at, side| StageMove::PullToStage {
            tab,
            drop: Some((at, DropAction::Split(side))),
            ratio: None,
        };
        cx.simulate_window_resize(h.window, size(px(does.width), px(700.)));
        let desks = desks(h, cx);
        stage(h, cx, StageMove::SwitchDesk(0));
        for tab in desks
            .on_screen()
            .into_iter()
            .filter(|t| desks.is_locked(*t))
        {
            stage(h, cx, StageMove::ToggleLock(tab));
        }
        let first = [
            StageMove::SetDockEdge(DockEdge::Top),
            StageMove::Solo(one),
            under(two, one, SplitSide::Right),
            under(three, two, SplitSide::Bottom),
        ];
        for mv in first.into_iter().chain(does.first.clone()) {
            stage(h, cx, mv);
        }
        assert!(!self::desks(h, cx).is_on_screen(four));
    };
    for does in &all {
        let what = does.command;
        begin(&h, cx, does);
        let before = seen(&h, cx);
        act(&h, cx, (called(what).action)());
        let (after, places) = seen(&h, cx);
        assert_ne!((&after, &places), (&before.0, &before.1), "{what}");
        begin(&h, cx, does);
        assert_eq!(seen(&h, cx), before, "{what}: as it was");
        let hands = (does.hand)(&h, cx, &tabs, &places);
        slowly(&h, cx, &hands);
        let (by_hand, at) = seen(&h, cx);
        assert_eq!(by_hand, after, "{what}");
        for (tab, place) in &places.rects {
            let at = at.rects[tab];
            let off = [
                at.x - place.x,
                at.y - place.y,
                at.w - place.w,
                at.h - place.h,
            ];
            // A pointer is on whole pixels.
            assert!(off.iter().all(|by| by.abs() <= 1.), "{what}: {off:?}");
        }
    }
    // Every command for the stage is one of these, but for a desk more, which no gesture makes.
    let of_desks = |title: &str| title.starts_with("Desk ");
    for command in COMMANDS {
        let of_stage = (command.action)().as_any().is::<OnStage>();
        let by_hand = all.iter().any(|does| does.command == command.title);
        let is_one = by_hand || of_desks(command.title) || command.title == "New Desk";
        assert_eq!(is_one, of_stage, "{}", command.title);
    }
}
