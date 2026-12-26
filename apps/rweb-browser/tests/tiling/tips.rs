//! The tips of the browser's own buttons: what each says, when it shows and when it goes, and that none
//! lies over a page.

use gpui_kit::component::kbd::Kbd;
use gpui_kit::test::TestQueryExt as _;
use gpui_kit::{
    Keystroke, MouseExitEvent, NavigationDirection, PlatformInput, Role, ScrollDelta, ScrollEvent,
    VisualTestContext, point,
};
use rweb_browser::bsp::TileRect;
use rweb_browser::desks::{DockEdge, MobileStageMode};
use rweb_browser::gpui::{COMMANDS, Command, CompareAnswers, TipDrawn, ToggleMenu};
use rweb_browser::providers::ProviderId;
use rweb_browser::tip::REST;
use rweb_browser::tips::{AGAIN, HIGH_PX, Tip};
use rweb_webview::scripted::ScriptedSurface;

use crate::service::{CHAT_END, Keys, Service, chat};

use super::asking::{answered, ask, launch, window_with};
use super::bar::{NOTHING, Written, asks_for_a_frame, resize, until_it_failed, untold};
use super::commands::act;
use super::no_page::no_such_page;
use super::web_views::html_tabs;
use super::*;

const EDGES: [DockEdge; 4] = [
    DockEdge::Top,
    DockEdge::Left,
    DockEdge::Bottom,
    DockEdge::Right,
];

/// Where a tip is: the square whose header or notice has the button, or none for the window's own, and the id
/// of the button there.
type At = (Option<TabKey>, ElementId);

fn window(id: impl Into<ElementId>) -> At {
    (None, id.into())
}

fn header(tab: TabKey, id: &'static str) -> At {
    (Some(tab), id.into())
}

/// The button that has the tip `tip`.
fn button_of(tip: Tip) -> At {
    match tip {
        Tip::Desk(desk) => window(("desk", desk)),
        Tip::Pill(tab) => window(("pill", tab)),
        Tip::Close(tab) => window(("pill-close", tab)),
        Tip::NewTab => window("new-tab"),
        Tip::Spread => window("spread"),
        Tip::Menu => window("menu-button"),
        Tip::Back(tab) => header(tab, "back"),
        Tip::Forward(tab) => header(tab, "forward"),
        Tip::Reload(tab) => header(tab, "reload"),
        Tip::Stop(tab) => header(tab, "stop"),
        Tip::Badge(tab) => header(tab, "engine-badge"),
        Tip::TextSize(tab) => header(tab, "text-size"),
        Tip::Lock(tab) => header(tab, "lock"),
        Tip::Solo(tab) => header(tab, "solo"),
        Tip::Dock(tab) => header(tab, "dock"),
        Tip::CloseSquare(tab) => header(tab, "close"),
        Tip::Dismiss(tab) => header(tab, "notice-dismiss"),
        Tip::FindPrevious => window("find-previous"),
        Tip::FindNext => window("find-next"),
        Tip::FindClose => window("find-close"),
        Tip::CloseDevtools => window("devtools-close"),
        Tip::CloseBadge => window("engine-info-close"),
        Tip::BarAt(edge) => window(format!("command-bar-at-{edge:?}").to_lowercase()),
        Tip::Service(id) => window(format!("composer-add-{}", id.name().to_lowercase())),
    }
}

/// Everything that can have a tip in a window with these `tabs` in the bar, but what is in an overlay.
fn all_tips(tabs: &[TabKey]) -> Vec<Tip> {
    let mut all: Vec<Tip> = (0..3).map(Tip::Desk).collect();
    all.extend([Tip::NewTab, Tip::Spread, Tip::Menu]);
    all.extend([Tip::FindPrevious, Tip::FindNext, Tip::FindClose]);
    all.push(Tip::CloseDevtools);
    let of_tab: [fn(TabKey) -> Tip; 13] = [
        Tip::Pill,
        Tip::Close,
        Tip::Back,
        Tip::Forward,
        Tip::Reload,
        Tip::Stop,
        Tip::Badge,
        Tip::TextSize,
        Tip::Lock,
        Tip::Solo,
        Tip::Dock,
        Tip::CloseSquare,
        Tip::Dismiss,
    ];
    all.extend(tabs.iter().flat_map(|tab| of_tab.map(|tip| tip(*tab))));
    all
}

/// What the button of `tip` is called, and where what can be seen of it is, if anything.
fn find(h: &Harness, cx: &mut TestAppContext, tip: Tip) -> Option<(String, Bounds<Pixels>)> {
    let (tab, id) = button_of(tip);
    h.frame(cx, |w, _| {
        let found = match tab {
            Some(tab) => {
                w.try_find(("square", tab))?;
                w.within(("square", tab)).try_find(id)
            }
            None => w.try_find(id),
        }?;
        let mut seen = found.bounds();
        if matches!(tip, Tip::Pill(_) | Tip::Close(_)) {
            seen = seen.intersect(&w.find("pills").bounds());
        }
        // Some show only once the pointer is near. The end of a pill is where the button that closes it comes.
        let least = match tip {
            Tip::Pill(_) => px(30.),
            _ => px(4.),
        };
        let is_seen = seen.size.width > least && seen.size.height > px(4.);
        is_seen.then(|| (found.label().unwrap_or_default().to_owned(), seen))
    })
}

/// Where the pointer is on the button of `tip` and on nothing that is in that.
fn on(h: &Harness, cx: &mut TestAppContext, tip: Tip) -> Point<Pixels> {
    let (_, seen) = find(h, cx, tip).unwrap_or_else(|| panic!("no button of {tip:?}"));
    match tip {
        Tip::Pill(_) => seen.origin + point(px(3.), seen.size.height / 2.),
        _ => seen.center(),
    }
}

/// The pointer goes to `at`, with this button of it held.
fn goes_with(
    h: &Harness,
    cx: &mut TestAppContext,
    at: Point<Pixels>,
    pressed_button: Option<MouseButton>,
) {
    let event = MouseMoveEvent {
        position: at,
        pressed_button,
        ..Default::default()
    };
    h.frame(cx, |w, cx| {
        w.dispatch_event(event.to_platform_input(), cx);
    });
    h.frame(cx, |_, _| ());
}

fn goes(h: &Harness, cx: &mut TestAppContext, at: Point<Pixels>) {
    goes_with(h, cx, at, None);
}

fn sends(h: &Harness, cx: &mut TestAppContext, event: PlatformInput) {
    h.frame(cx, |w, cx| {
        w.dispatch_event(event, cx);
    });
}

/// The pointer leaves the window.
fn leaves(h: &Harness, cx: &mut TestAppContext) {
    sends(h, cx, MouseExitEvent::default().to_platform_input());
}

/// The wheel is turned with the pointer at `at`.
fn turns_wheel(h: &Harness, cx: &mut TestAppContext, at: Point<Pixels>) {
    let event = ScrollEvent {
        position: at,
        delta: ScrollDelta::Pixels(point(px(0.), px(-20.))),
        ..Default::default()
    };
    sends(h, cx, event.to_platform_input());
}

/// Turns the clock, with a frame only if the window asks for one.
fn waits(h: &Harness, cx: &mut TestAppContext, time: Duration) {
    cx.executor().advance_clock(time);
    cx.run_until_parked();
    h.frame(cx, |_, _| ());
}

/// The tip in the last frame.
fn drawn_tip(h: &Harness, cx: &mut TestAppContext) -> Option<TipDrawn> {
    h.update(cx, |w, _| w.tip_drawn())
}

/// What the last frame has a tip of.
fn shows(h: &Harness, cx: &mut TestAppContext) -> Option<Tip> {
    drawn_tip(h, cx).map(|tip| tip.tip)
}

/// The pointer comes to the button of `tip` and rests there.
pub(super) fn rests_on(h: &Harness, cx: &mut TestAppContext, tip: Tip) -> TipDrawn {
    leaves(h, cx);
    waits(h, cx, AGAIN);
    let at = on(h, cx, tip);
    goes(h, cx, at);
    waits(h, cx, REST);
    drawn_tip(h, cx).unwrap_or_else(|| panic!("no tip of {tip:?}"))
}

/// What the tip of `tip` says, and its key.
fn says(h: &Harness, cx: &mut TestAppContext, tip: Tip) -> (String, Option<String>) {
    let drawn = rests_on(h, cx, tip);
    assert_eq!(drawn.tip, tip);
    (drawn.says.to_string(), drawn.key.map(|key| key.to_string()))
}

fn rect(bounds: Bounds<Pixels>) -> TileRect {
    TileRect::new(
        bounds.left().into(),
        bounds.top().into(),
        bounds.size.width.into(),
        bounds.size.height.into(),
    )
}

/// Whether `inner` is in `outer`, but for a part of a pixel.
fn is_in(inner: TileRect, outer: TileRect) -> bool {
    let kept = inner.kept_in(outer);
    let near = |a: f32, b: f32| (a - b).abs() < 0.6;
    near(kept.x, inner.x) && near(kept.y, inner.y) && near(kept.w, inner.w) && near(kept.h, inner.h)
}

/// Two squares with all that a header can have, the second active, and a tab in the bar.
async fn two_and_one(cx: &mut TestAppContext, server: &scripted::Server) -> (Harness, [TabKey; 3]) {
    let (h, tabs) = squares(cx, server, &["/tall", "/draft", "/counter"]).await;
    let [docked, one, two] = tabs[..] else {
        panic!()
    };
    stage(&h, cx, StageMove::DockToBar(docked));
    stage(&h, cx, StageMove::Focus(two));
    resize(&h, cx, 1400., 700.);
    (h, [one, two, docked])
}

// --- When ----------------------------------------------------------------------------------------

#[gpui_kit::test]
async fn a_tip_shows_once_the_pointer_rested_and_at_once_on_the_next_button(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let (h, [_, two, _]) = two_and_one(cx, &server).await;
    let (reload, lock) = (Tip::Reload(two), Tip::Lock(two));
    let (at_reload, at_lock) = (on(&h, cx, reload), on(&h, cx, lock));
    goes(&h, cx, at_reload);
    assert_eq!(shows(&h, cx), None);
    waits(&h, cx, REST - Duration::from_millis(1));
    // It goes about on it meanwhile, which is still resting.
    goes(&h, cx, at_reload + point(px(3.), px(2.)));
    assert_eq!(shows(&h, cx), None);
    waits(&h, cx, Duration::from_millis(1));
    assert_eq!(shows(&h, cx), Some(reload));
    goes(&h, cx, at_lock);
    assert_eq!(shows(&h, cx), Some(lock));
    // Over what has none it goes, and for a moment the next one is there at once.
    let beside = in_square(&h, cx, two, |s, _| s.find("handle").bounds()).center();
    goes(&h, cx, beside);
    assert_eq!(shows(&h, cx), None);
    waits(&h, cx, AGAIN - Duration::from_millis(1));
    goes(&h, cx, at_reload);
    assert_eq!(shows(&h, cx), Some(reload));
    goes(&h, cx, beside);
    waits(&h, cx, AGAIN);
    goes(&h, cx, at_lock);
    assert_eq!(shows(&h, cx), None);
    waits(&h, cx, REST);
    assert_eq!(shows(&h, cx), Some(lock));
    leaves(&h, cx);
    h.frame(cx, |_, _| ());
    assert_eq!(shows(&h, cx), None, "the pointer left the window");
}

#[gpui_kit::test]
async fn no_frame_is_asked_for_while_a_tip_stands(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [_, two, _]) = two_and_one(cx, &server).await;
    rest(&h, cx);
    let at = on(&h, cx, Tip::Reload(two));
    goes(&h, cx, at);
    assert_eq!(asks_for_a_frame(&h, cx).0, 0, "before it shows");
    waits(&h, cx, REST);
    assert_eq!(shows(&h, cx), Some(Tip::Reload(two)));
    assert_eq!(asks_for_a_frame(&h, cx).0, 0);
    waits(&h, cx, Duration::from_secs(60));
    assert_eq!(asks_for_a_frame(&h, cx).0, 0);
    assert_eq!(shows(&h, cx), Some(Tip::Reload(two)));
    // The window is told to draw it, and nothing after that.
    let told = Rc::new(Cell::new(0));
    let count = told.clone();
    let watch = cx.update(|cx| cx.observe(&h.view, move |_, _| count.set(count.get() + 1)));
    let [past, at] = [Tip::Reload(two), Tip::Lock(two)].map(|tip| on(&h, cx, tip));
    leaves(&h, cx);
    waits(&h, cx, AGAIN);
    // Past another one, which it does not rest on.
    goes(&h, cx, past);
    goes(&h, cx, at);
    told.set(0);
    cx.executor().advance_clock(Duration::from_secs(60));
    cx.run_until_parked();
    assert_eq!(told.get(), 1);
    // And that it goes, also where nothing else changes for that.
    turns_wheel(&h, cx, at);
    assert_eq!(told.get(), 2);
    turns_wheel(&h, cx, at);
    assert_eq!(told.get(), 2);
    drop(watch);
}

/// Something the user does, by its name.
type Does = (
    &'static str,
    fn(&Harness, &mut TestAppContext, Point<Pixels>),
);

#[gpui_kit::test]
async fn a_tip_goes_with_what_the_user_does_and_does_not_come_back(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [_, two, _]) = two_and_one(cx, &server).await;
    let does: [Does; 6] = [
        ("a press of a hand that is not still", |h, cx, at| {
            let held = Some(MouseButton::Left);
            mouse(h, cx, at, MouseButton::Left, true);
            goes_with(h, cx, at + point(px(1.), px(0.)), held);
            mouse(h, cx, at, MouseButton::Left, false);
        }),
        ("a press of another button", |h, cx, at| {
            mouse(h, cx, at, MouseButton::Middle, true);
            mouse(h, cx, at, MouseButton::Middle, false);
        }),
        ("a button that goes back", |h, cx, at| {
            let back = MouseButton::Navigate(NavigationDirection::Back);
            mouse(h, cx, at, back, true);
            mouse(h, cx, at, back, false);
        }),
        ("a key", |h, cx, _| h.press(cx, "x", 1)),
        ("the wheel", turns_wheel),
        ("an overlay that came by itself", |h, cx, _| {
            h.update(cx, |w, cx| w.open_composer(cx));
            drawn(h, cx);
            h.update(cx, |w, cx| w.toggle_engine_info(cx));
            h.update(cx, |w, cx| w.toggle_engine_info(cx));
            drawn(h, cx);
        }),
    ];
    for tip in [Tip::Badge(two), Tip::NewTab] {
        for (what, act) in &does {
            let case = format!("{what} on {tip:?}");
            for shown in [true, false] {
                if !shown && *what == "the wheel" {
                    // It can be the glide of what was scrolled before the pointer came here.
                    continue;
                }
                let at = on(&h, cx, tip);
                leaves(&h, cx);
                waits(&h, cx, AGAIN);
                goes(&h, cx, at);
                waits(&h, cx, if shown { REST } else { REST / 2 });
                assert_eq!(shows(&h, cx), shown.then_some(tip), "{case}");
                act(&h, cx, at);
                h.frame(cx, |_, _| ());
                assert_eq!(shows(&h, cx), None, "{case}");
                // What the click opened.
                if h.update(cx, |w, _| w.overlays() > 0) {
                    h.press(cx, "escape", 1);
                }
                waits(&h, cx, REST * 2);
                assert_eq!(shows(&h, cx), None, "{case}");
                // The pointer moves there, and it is still the one it was sent away from.
                goes(&h, cx, at + point(px(1.), px(1.)));
                goes(&h, cx, at);
                waits(&h, cx, REST * 2);
                assert_eq!(shows(&h, cx), None, "{case}");
                leaves(&h, cx);
                goes(&h, cx, at);
                waits(&h, cx, REST);
                assert_eq!(shows(&h, cx), Some(tip), "{case}");
            }
        }
    }
}

/// What a pad scrolled glides on while the pointer is on its way to a button, and rests there already.
#[gpui_kit::test]
async fn a_tip_comes_once_what_was_scrolled_stands(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = two_and_one(cx, &server).await;
    let at = on(&h, cx, Tip::NewTab);
    leaves(&h, cx);
    waits(&h, cx, AGAIN);
    goes(&h, cx, at);
    for _ in 0..4 {
        waits(&h, cx, REST * 3 / 4);
        assert_eq!(shows(&h, cx), None);
        turns_wheel(&h, cx, at);
    }
    waits(&h, cx, REST);
    assert_eq!(shows(&h, cx), Some(Tip::NewTab));
    // One that a press sent away is not brought back by it.
    h.press(cx, "x", 1);
    turns_wheel(&h, cx, at);
    waits(&h, cx, REST * 2);
    assert_eq!(shows(&h, cx), None);
}

#[gpui_kit::test]
async fn a_tip_goes_while_something_is_dragged(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two, docked]) = two_and_one(cx, &server).await;
    for tip in [Tip::Pill(docked), Tip::Pill(two)] {
        rests_on(&h, cx, tip);
        let at = on(&h, cx, tip);
        let over = on(&h, cx, Tip::Lock(one));
        mouse(&h, cx, at, MouseButton::Left, true);
        for to in [at + point(px(20.), px(10.)), over] {
            goes_with(&h, cx, to, Some(MouseButton::Left));
            waits(&h, cx, REST * 2);
            assert_eq!(shows(&h, cx), None, "{tip:?}");
        }
        h.press(cx, "escape", 1);
        mouse(&h, cx, over, MouseButton::Left, false);
        waits(&h, cx, REST * 2);
        assert_eq!(shows(&h, cx), None, "{tip:?}");
        rest(&h, cx);
    }
    // A button that is held and dragged off, which is no handle, brings none on the way either.
    let (from, to) = (on(&h, cx, Tip::Menu), on(&h, cx, Tip::Spread));
    mouse(&h, cx, from, MouseButton::Left, true);
    goes_with(&h, cx, to, Some(MouseButton::Left));
    waits(&h, cx, REST * 2);
    assert_eq!(shows(&h, cx), None);
    mouse(&h, cx, to, MouseButton::Left, false);
    goes(&h, cx, to);
    waits(&h, cx, REST);
    assert_eq!(shows(&h, cx), Some(Tip::Spread));
}

#[gpui_kit::test]
async fn a_tip_goes_with_its_button(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two, _]) = two_and_one(cx, &server).await;
    // A load ends under the pointer: what stops it is there no more.
    let (answer, body) = scripted::Answer::fed();
    server.answer("/slow", answer);
    go(&h, cx, "/slow");
    cx.run_until_parked();
    let was = rests_on(&h, cx, Tip::Stop(two));
    assert_eq!(was.says, "Stop");
    body.push(&doc_bytes("/slow", "Slow"));
    body.close();
    h.ready(cx).await;
    assert_eq!(shows(&h, cx), None);
    waits(&h, cx, REST * 2);
    // The button in its place was not pointed at yet.
    assert_eq!(shows(&h, cx), None);
    let at = on(&h, cx, Tip::Reload(two));
    goes(&h, cx, at);
    waits(&h, cx, REST);
    assert_eq!(shows(&h, cx), Some(Tip::Reload(two)));

    // The square goes, by a move that no hand made, and comes back under the pointer.
    rests_on(&h, cx, Tip::Lock(one));
    stage(&h, cx, StageMove::Solo(two));
    assert_eq!(shows(&h, cx), None);
    stage(&h, cx, StageMove::Spread);
    waits(&h, cx, REST * 2);
    assert_eq!(shows(&h, cx), None);
    // And one that was only waited for.
    let at = on(&h, cx, Tip::Lock(one));
    leaves(&h, cx);
    waits(&h, cx, AGAIN);
    goes(&h, cx, at);
    stage(&h, cx, StageMove::Solo(two));
    stage(&h, cx, StageMove::Spread);
    waits(&h, cx, REST * 2);
    assert_eq!(shows(&h, cx), None);
}

#[gpui_kit::test]
async fn a_tip_stays_away_though_another_button_was_in_the_place_of_its_own(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let (h, [_, two, _]) = two_and_one(cx, &server).await;
    serve_document(&server, "/a");
    go(&h, cx, "/a");
    h.ready(cx).await;
    let reload = Tip::Reload(two);
    let does: [Does; 2] = [
        ("a press", press_at),
        ("its key", |h, cx, _| h.press(cx, "secondary-r", 1)),
    ];
    let cases = does.iter().flat_map(|does| [(does, false), (does, true)]);
    for ((what, act), moves) in cases {
        let case = format!("{what}, and the pointer moves meanwhile: {moves}");
        let (answer, body) = scripted::Answer::fed();
        server.answer("/a", answer);
        rests_on(&h, cx, reload);
        let at = on(&h, cx, reload);
        act(&h, cx, at);
        cx.run_until_parked();
        assert!(find(&h, cx, Tip::Stop(two)).is_some(), "{case}");
        assert!(find(&h, cx, reload).is_none(), "{case}");
        if moves {
            goes(&h, cx, at + point(px(0.), px(1.)));
            waits(&h, cx, REST * 2);
            assert_eq!(shows(&h, cx), None, "{case}");
        }
        body.push(&doc_bytes("/a", "/a"));
        body.close();
        h.ready(cx).await;
        rest(&h, cx);
        goes(&h, cx, at + point(px(1.), px(0.)));
        waits(&h, cx, REST * 2);
        assert_eq!(shows(&h, cx), None, "{case}");
        leaves(&h, cx);
        goes(&h, cx, at);
        waits(&h, cx, REST);
        assert_eq!(shows(&h, cx), Some(reload), "{case}");
    }
}

/// A narrow pill has the button that closes it only while the pointer is there: it comes under one that came in
/// at that end.
#[gpui_kit::test]
async fn a_tip_goes_when_something_else_comes_over_what_it_is_of(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft", "/counter", "/links"]).await;
    for tab in &tabs[..3] {
        stage(&h, cx, StageMove::DockToBar(*tab));
    }
    resize(&h, cx, 500., 400.);
    let pill = Tip::Pill(tabs[1]);
    let (_, seen) = find(&h, cx, pill).expect("a pill");
    let at = point(seen.right() - px(10.), seen.center().y);
    assert_eq!(find(&h, cx, Tip::Close(tabs[1])), None);
    goes(&h, cx, at);
    let (_, closes) = find(&h, cx, Tip::Close(tabs[1])).expect("it came");
    assert!(closes.contains(&at));
    waits(&h, cx, REST);
    assert_eq!(shows(&h, cx), None);
    // The next move is on that button.
    goes(&h, cx, at + point(px(1.), px(0.)));
    waits(&h, cx, REST);
    assert_eq!(shows(&h, cx), Some(Tip::Close(tabs[1])));
    // At the other end it is of the pill.
    assert_eq!(rests_on(&h, cx, pill).tip, pill);
}

#[gpui_kit::test]
async fn a_tip_goes_when_another_window_comes_to_the_front(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [_, two, _]) = two_and_one(cx, &server).await;
    let reload = Tip::Reload(two);
    let at = on(&h, cx, reload);
    for shown in [true, false] {
        leaves(&h, cx);
        waits(&h, cx, AGAIN);
        goes(&h, cx, at);
        waits(&h, cx, if shown { REST } else { REST / 2 });
        assert_eq!(shows(&h, cx), shown.then_some(reload));
        VisualTestContext::from_window(h.window, cx).deactivate_window();
        waits(&h, cx, REST * 2);
        assert_eq!(shows(&h, cx), None);
        // The platform of a test says that the pointer is in the corner then. It never left the button.
        goes(&h, cx, at);
        waits(&h, cx, REST * 2);
        assert_eq!(shows(&h, cx), None, "it had shown: {shown}");
        cx.update_window(h.window, |_, w, _| w.activate_window())
            .unwrap();
        cx.run_until_parked();
        goes(&h, cx, at);
        waits(&h, cx, REST * 2);
        assert_eq!(shows(&h, cx), None, "it had shown: {shown}");
    }
}

#[gpui_kit::test]
async fn a_tip_is_at_its_button_in_the_frame_that_moves_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, ..]) = two_and_one(cx, &server).await;
    let lock = Tip::Lock(one);
    let gives = |ratio| StageMove::Resize {
        path: Vec::new(),
        ratio,
    };
    // Side by side.
    stage(&h, cx, StageMove::ResetBalancedGrid);
    stage(&h, cx, gives(0.6));
    let (_, button) = find(&h, cx, lock).unwrap();
    // Where the pointer is on it before and after.
    goes(&h, cx, button.origin + point(px(22.), px(12.)));
    waits(&h, cx, REST);
    let before = drawn_tip(&h, cx).expect("a tip").place;
    // Its square becomes a little wider, and it is at the end of the header.
    stage(&h, cx, gives(0.61));
    let tip = h.frame(cx, |w, _| w.find("tip").bounds());
    let (_, now) = find(&h, cx, lock).unwrap();
    assert!(now.left() > button.left(), "it moved");
    let by = f32::from(now.left() - button.left());
    assert!((f32::from(tip.left()) - before.x - by).abs() <= 1.);
    assert_eq!(rect(tip), drawn_tip(&h, cx).unwrap().place);
    // Once it is not under the pointer any more there is no tip.
    stage(&h, cx, gives(0.7));
    assert_eq!(shows(&h, cx), None);
    assert!(find(&h, cx, lock).is_some());
}

// --- What ----------------------------------------------------------------------------------------

/// Goes along every button that has a tip now, and sees that the tip says what the button is called. Whatever
/// else is a button outside of the pages is one of `have_words`: it shows a word, or an address. Those with a
/// tip are of `have` from now on.
fn signs_have_tips(
    h: &Harness,
    cx: &mut TestAppContext,
    have_words: &[&'static str],
    have: &mut Vec<ElementId>,
) {
    let tabs: Vec<TabKey> = h.update(cx, |w, _| w.tabs().ids().collect());
    for tip in all_tips(&tabs) {
        let Some((called, _)) = find(h, cx, tip) else {
            continue;
        };
        let (mut says, _) = says(h, cx, tip);
        assert!(!called.is_empty());
        if let (Tip::Pill(_), "", Some([origin, path])) =
            (tip, &*says, drawn_tip(h, cx).unwrap().address)
        {
            // A page without a title is called by its address.
            let host = origin.strip_prefix("http://").unwrap();
            says = format!("{} · {host}", path.trim_start_matches('/'));
        }
        // The words of some have the key in them, which stands apart here.
        let words = called.split(" (").next().unwrap();
        assert!(says.starts_with(words), "{tip:?}: {says}, called {called}");
        have.push(button_of(tip).1);
    }
    drawn(h, cx);
    let buttons = h.frame(cx, |w, _| {
        let mut all = w.elements();
        all.retain(|e| {
            let is_page = e.path().contains(&"page".into());
            matches!(e.role(), Some(Role::Button | Role::Tab)) && !is_page
        });
        all
    });
    for button in buttons {
        let id = button.path().last().unwrap().clone();
        let has_words = have_words.iter().any(|with| id == ElementId::from(*with));
        assert!(has_words != have.contains(&id), "{id:?}");
    }
}

#[gpui_kit::test]
async fn whatever_shows_only_a_sign_says_what_it_is_called(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two, _]) = two_and_one(cx, &server).await;
    h.update(cx, |w, cx| {
        w.active_mut().set_notice("The site was updated.".into());
        w.find_text("first", cx);
    });
    let (answer, _body) = scripted::Answer::fed();
    server.answer("/slow", answer);
    stage(&h, cx, StageMove::Focus(one));
    go(&h, cx, "/slow");
    cx.run_until_parked();
    stage(&h, cx, StageMove::Focus(two));
    let mut have = Vec::new();
    for width in [1400., 700.] {
        resize(&h, cx, width, 700.);
        signs_have_tips(&h, cx, &["url", "mobile-mode"], &mut have);
    }
    // Both ways of one, in one place.
    assert!(have.contains(&"stop".into()) && have.contains(&"reload".into()));
}

#[gpui_kit::test]
async fn what_the_rows_of_a_page_and_the_drawer_have_says_what_it_is(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let asks = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    let asks = asks.with(Capability::ClipboardWrite);
    fixture::serve_module(&server);
    fixture::serve(&server, "/p", "/clipboard", asks);
    go(&h, cx, "/p");
    h.ready(cx).await;
    drawn(&h, cx);
    h.read_prompts(cx);
    let one = active(&h, cx);
    in_square(&h, cx, one, |s, cx| s.click("prompt-allow-page", cx));
    // Beside it a page that shows still, for the next one did not come.
    serve_document(&server, "/a");
    let two = beside(&h, cx, "/a").await;
    server.answer("/b", no_such_page(503, "Later"));
    go(&h, cx, "/b");
    until_it_failed(&h, cx).await;
    h.toggle_devtools(cx);
    resize(&h, cx, 1400., 700.);
    let strip = in_square(&h, cx, two, |s, _| s.try_find("strip-again"));
    assert!(strip.is_some());
    let mut have = Vec::new();
    let words = [
        "url",
        "prompt-deny",
        "prompt-allow-page",
        "prompt-allow-session",
        "pill-0",
        "strip-again",
    ];
    signs_have_tips(&h, cx, &words, &mut have);
    assert!(have.contains(&"devtools-close".into()) && have.contains(&"close".into()));
}

#[gpui_kit::test]
async fn what_asks_and_what_compares_has_words_on_it(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 2400., 900.);
    let (stopped, _part) = answered(&h, cx, &service, "When?", "At noon.").await;
    in_square(&h, cx, stopped, |s, cx| s.click("stop-answer", cx));
    for id in [ProviderId::Local, ProviderId::ChatGpt] {
        let asks = |cx: &mut TestAppContext| launch(&h, cx, "And then?", &[id]);
        answers(&h, cx, &service, "At one.", asks).await;
    }
    act(&h, cx, Box::new(CompareAnswers));
    let there = ["ask-again", "compare-open", "comparison-close"];
    let there = [&there[..], &["ask-to-compare"]].concat();
    drawn(&h, cx);
    h.frame(cx, |w, _| {
        let all = w.elements();
        let is_there = |id: &str| all.iter().any(|e| e.path().contains(&id.to_owned().into()));
        for id in &there {
            assert!(is_there(id), "{id}");
        }
    });
    let words = [&there[..], &["url"]].concat();
    signs_have_tips(&h, cx, &words, &mut Vec::new());
}

#[gpui_kit::test]
async fn a_tip_says_what_a_sign_can_not(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    let (h, [one, two, docked]) = two_and_one(cx, &server).await;
    let say = |cx: &mut TestAppContext, tip| says(&h, cx, tip).0;
    assert_eq!(
        say(cx, Tip::Lock(one)),
        "Lock Square: send nothing new to AI services"
    );
    stage(&h, cx, StageMove::ToggleLock(one));
    assert_eq!(
        say(cx, Tip::Lock(one)),
        "Unlock Square: all of it may go to AI services"
    );
    assert!(say(cx, Tip::Lock(two)).starts_with("Lock"));
    assert_eq!(say(cx, Tip::Spread), "Show Tabs Side by Side");
    assert_eq!(say(cx, Tip::Solo(one)), "Show Only This Square");
    assert_eq!(say(cx, Tip::Dock(one)), "Put Square in Bar");
    assert!(say(cx, Tip::Badge(one)).starts_with("About This Page: "));
    // How many tabs a desk has.
    assert_eq!(say(cx, Tip::Desk(0)), "Desk 1 · 3 tabs");
    assert_eq!(say(cx, Tip::Desk(1)), "Desk 2 · no tabs");
    stage(&h, cx, StageMove::SwitchDesk(1));
    assert_eq!(say(cx, Tip::Desk(1)), "Desk 2 · 1 tab");
    fixture::serve(&server, "/p", "/clipboard", clipboard);
    go(&h, cx, "/p");
    h.ready(cx).await;
    drawn(&h, cx);
    stage(&h, cx, StageMove::SwitchDesk(0));
    assert_eq!(
        say(cx, Tip::Desk(1)),
        "Desk 2: a page there waits for a permission · 1 tab"
    );
    // Where the page of a pill is from, which has no title of its own.
    let tip = rests_on(&h, cx, Tip::Pill(docked));
    assert_eq!((&*tip.says, tip.key), ("", None));
    let address = tip.address.map(|parts| parts.map(|part| part.to_string()));
    assert_eq!(address, Some([ORIGIN.to_owned(), "/tall".to_owned()]));
    // One that was asked for nothing has no address.
    stage(&h, cx, StageMove::OpenGroup(1));
    let empty = active(&h, cx);
    let tip = rests_on(&h, cx, Tip::Pill(empty));
    let title = h.update(cx, |w, _| w.tabs().tab(empty).unwrap().title());
    assert_eq!((&*tip.says, tip.address), (&*title, None));
}

#[gpui_kit::test]
async fn a_tip_is_for_who_sees_it_and_the_pointer_goes_through_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [_, two, _]) = two_and_one(cx, &server).await;
    let serve = |path: &str| fixture::serve_page(&server, path, path, CapabilityMask::EMPTY);
    serve("/tall");
    go(&h, cx, "/tall");
    h.ready(cx).await;
    drawn(&h, cx);
    let tip = rests_on(&h, cx, Tip::Back(two)).place;
    h.frame(cx, |w, _| {
        let all = w.elements().into_iter();
        let of_tip = all.filter(|e| e.path().contains(&"tip".into()));
        let of_tip: Vec<ElementSnapshot> = of_tip.collect();
        assert!(!of_tip.is_empty());
        for part in of_tip {
            let told = (part.role(), part.label(), part.value(), part.description());
            assert_eq!(told, (None, None, None, None));
        }
    });
    assert_eq!(untold(&h, cx), NOTHING);

    // It lies over the next button, and what is done there is done with that.
    let next = on(&h, cx, Tip::Forward(two));
    assert!(tip.contains((next.x.into(), next.y.into())));
    goes(&h, cx, next);
    assert_eq!(shows(&h, cx), Some(Tip::Forward(two)));
    let path =
        |cx: &mut TestAppContext| h.update(cx, |w, _| w.active().address().unwrap().path.clone());
    serve("/counter");
    let back = on(&h, cx, Tip::Back(two));
    press_at(&h, cx, back);
    h.ready(cx).await;
    assert_eq!(path(cx), "/counter");
    serve("/tall");
    rests_on(&h, cx, Tip::Back(two));
    press_at(&h, cx, next);
    h.ready(cx).await;
    assert_eq!(path(cx), "/tall");
}

// --- The key -------------------------------------------------------------------------------------

/// A window with a history in each of two squares, the second one active and between two entries of its own,
/// a tab in the bar, and two more desks. All of it is documents, which `server` answers again.
async fn with_history(
    cx: &mut TestAppContext,
    server: &scripted::Server,
) -> (Harness, [TabKey; 3]) {
    let h = open(cx, Rc::new(server.clone()));
    let mut tabs = Vec::new();
    for n in 0..3 {
        if n > 0 {
            stage(&h, cx, StageMove::Open { beside: None });
        }
        for path in ["/a", "/b", "/c"] {
            serve_document(server, path);
            go(&h, cx, path);
            h.ready(cx).await;
        }
        serve_document(server, "/b");
        h.update(cx, |w, cx| w.back(cx));
        h.ready(cx).await;
        tabs.push(active(&h, cx));
    }
    let [docked, one, two] = tabs[..] else {
        panic!()
    };
    stage(&h, cx, StageMove::DockToBar(docked));
    stage(&h, cx, StageMove::Focus(two));
    resize(&h, cx, 1400., 700.);
    (h, [one, two, docked])
}

fn serve_document(server: &scripted::Server, path: &str) {
    let page = scripted::Answer::frames(&doc_bytes(path, path));
    server.answer(path, page);
}

/// What there is in the window that a button or a key can change.
fn all_there_is(h: &Harness, cx: &mut TestAppContext) -> String {
    h.update(cx, |w, _| {
        let of_tab = |tab: TabKey| {
            let tab = w.tabs().tab(tab).unwrap();
            let history = tab.history();
            let goes = (history.can_go_back(), history.can_go_forward());
            let path = tab.address().map(|a| a.path.clone());
            (path, goes, tab.text_size())
        };
        let of_tabs: Vec<_> = w.tabs().ids().map(of_tab).collect();
        let desks = w.tabs().desks();
        let open = (w.composer_open(), w.devtools().is_open());
        format!("{desks:?}, {of_tabs:?}, {open:?}")
    })
}

/// The command whose first key is written like this.
fn with_key(key: &str, cx: &mut TestAppContext) -> &'static Command {
    let os = cx.update(|cx| cx.platform_info().os);
    let written = |keys: &str| Kbd::format(&Keystroke::parse_with_os(keys, os).unwrap());
    let mut all = COMMANDS.iter();
    all.find(|c| c.keys.first().is_some_and(|keys| written(keys) == key))
        .unwrap_or_else(|| panic!("no command has {key}"))
}

/// Which of the tabs of [`with_history`] a button is of, and which button.
type Of = fn([TabKey; 3]) -> Tip;

/// A way to have the stage before that.
type First = fn([TabKey; 3]) -> Option<StageMove>;

const AS_IT_IS: First = |_| None;
const ALONE: First = |[_, two, _]| Some(StageMove::Solo(two));
const ALL: First = |_| Some(StageMove::Spread);

#[gpui_kit::test]
async fn the_key_on_a_tip_does_what_a_click_there_does(cx: &mut TestAppContext) {
    let cases: [(Of, First, &str); 14] = [
        (|[_, two, _]| Tip::Back(two), AS_IT_IS, "Back"),
        (|[_, two, _]| Tip::Forward(two), AS_IT_IS, "Forward"),
        (|[_, two, _]| Tip::Reload(two), AS_IT_IS, "Reload"),
        (|[_, two, _]| Tip::Stop(two), AS_IT_IS, "Stop"),
        (|[_, two, _]| Tip::Close(two), AS_IT_IS, "Close Tab"),
        (|[_, two, _]| Tip::Dock(two), AS_IT_IS, "Put Square in Bar"),
        (
            |[_, two, _]| Tip::Solo(two),
            AS_IT_IS,
            "This Square Alone, and Back",
        ),
        (|[_, two, _]| Tip::CloseSquare(two), AS_IT_IS, "Close Tab"),
        (|_| Tip::Spread, ALL, "This Square Alone, and Back"),
        (|_| Tip::Spread, ALONE, "This Square Alone, and Back"),
        (|_| Tip::NewTab, AS_IT_IS, "Search or Ask"),
        (|_| Tip::Desk(1), AS_IT_IS, "Desk 2"),
        (|_| Tip::CloseDevtools, AS_IT_IS, "Developer Tools"),
        (|[_, two, _]| Tip::TextSize(two), AS_IT_IS, "Normal Size"),
    ];
    for (tip, first, title) in cases {
        let mut done = Vec::new();
        for by_key in [false, true] {
            let server = scripted::Server::default();
            let (h, tabs) = with_history(cx, &server).await;
            let tip = tip(tabs);
            let case = format!("{tip:?}, by its key: {by_key}");
            if let Some(mv) = first(tabs) {
                stage(&h, cx, mv);
            }
            for path in ["/a", "/b", "/c"] {
                serve_document(&server, path);
            }
            if tip == Tip::CloseDevtools {
                h.toggle_devtools(cx);
            }
            if let Tip::TextSize(tab) = tip {
                larger::set(&h, cx, tab, 125);
            }
            let mut slow = None;
            if matches!(tip, Tip::Stop(_)) {
                let (answer, body) = scripted::Answer::fed();
                server.answer("/slow", answer);
                go(&h, cx, "/slow");
                slow = Some(body);
                cx.run_until_parked();
            }
            let (_, key) = says(&h, cx, tip);
            let command = with_key(&key.unwrap_or_else(|| panic!("no key: {case}")), cx);
            assert_eq!(command.title, title, "{case}");
            let busy = |h: &Harness, cx: &mut TestAppContext| {
                let busy = slow.is_some() && h.update(cx, |w, _| w.active().is_busy());
                (all_there_is(h, cx), busy, server.requests_to("/b"))
            };
            let before = busy(&h, cx);
            if by_key {
                h.press(cx, command.keys[0], 1);
            } else {
                let at = on(&h, cx, tip);
                press_at(&h, cx, at);
            }
            cx.run_until_parked();
            let after = busy(&h, cx);
            assert_ne!(before, after, "{case}");
            assert_eq!(shows(&h, cx), None, "{case}");
            done.push(after);
        }
        assert_eq!(done[0], done[1], "{title}");
    }
}

#[gpui_kit::test]
async fn a_tip_has_no_key_that_would_do_something_else(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = with_history(cx, &server).await;
    let [one, two, docked] = tabs;
    let key = |cx: &mut TestAppContext, tip| says(&h, cx, tip).1;
    // Those of a square that is not the active one, and of another tab than the active one.
    for tab in [one, two] {
        larger::set(&h, cx, tab, 125);
    }
    let of_other: [fn(TabKey) -> Tip; 8] = [
        Tip::TextSize,
        Tip::Back,
        Tip::Forward,
        Tip::Reload,
        Tip::Solo,
        Tip::Dock,
        Tip::Close,
        Tip::CloseSquare,
    ];
    for tip in of_other {
        assert_eq!(key(cx, tip(one)), None, "{:?}", tip(one));
        assert!(key(cx, tip(two)).is_some(), "{:?}", tip(two));
    }
    assert_eq!(key(cx, Tip::Close(docked)), None);
    // It has the tab in the bar come too, and the key gives the active square all of the stage.
    assert_eq!(key(cx, Tip::Spread), None);
    // This desk is in front.
    assert_eq!(key(cx, Tip::Desk(0)), None);
    for tip in [Tip::Pill(two), Tip::Lock(two), Tip::Badge(two), Tip::Menu] {
        assert_eq!(key(cx, tip), None, "{tip:?}");
    }
    // Nor is there one where a button leads nowhere.
    for path in ["/a", "/c"] {
        serve_document(&server, path);
    }
    h.update(cx, |w, cx| w.back(cx));
    h.ready(cx).await;
    assert_eq!(key(cx, Tip::Back(two)), None);
    assert!(key(cx, Tip::Forward(two)).is_some());
    // The buttons in the row of find are called by their keys. Those of the arrows go to a hit where the
    // user types what is looked for, and only if there is one.
    for (query, in_field) in [("b", true), ("b", false), ("no such words", true)] {
        h.press(cx, "secondary-f", 1);
        h.update(cx, |w, cx| w.find_text(query, cx));
        if !in_field {
            h.frame(cx, |w, cx| w.blur(cx));
        }
        let goes = query == "b" && in_field;
        for (tip, words, by) in [
            (
                Tip::FindPrevious,
                "Previous hit",
                goes.then_some("Shift+Enter"),
            ),
            (Tip::FindNext, "Next hit", goes.then_some("Enter")),
            (Tip::FindClose, "Close find", Some("Esc")),
        ] {
            let (says, key) = says(&h, cx, tip);
            assert_eq!((&*says, key.as_deref()), (words, by), "{query}, {in_field}");
        }
    }
    // So is the one that closes a square, but its key closes the active one.
    for (tab, is_front) in [(one, false), (two, true)] {
        let (called, _) = find(&h, cx, Tip::CloseSquare(tab)).unwrap();
        let (words, by) = called.split_once(" (").unwrap();
        let by = by.strip_suffix(')').filter(|_| is_front);
        let (says, key) = says(&h, cx, Tip::CloseSquare(tab));
        assert_eq!((&*says, key.as_deref()), (words, by));
    }
}

#[gpui_kit::test]
async fn a_conversation_has_tips_of_its_own(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 1400., 700.);
    let (tab, part) = answered(&h, cx, &service, "When?", "At noon.").await;
    assert_eq!(says(&h, cx, Tip::Stop(tab)).0, "Stop");
    drop(part);
    h.until(cx, "the end", |w, _| {
        !w.tabs().tab(tab).unwrap().answering()
    })
    .await;
    let (words, key) = says(&h, cx, Tip::Reload(tab));
    let command = with_key(&key.expect("a key"), cx);
    assert_eq!((&*words, command.title), ("Try again", "Reload"));
    // The shield keeps it from others. Its own service gets it also when it is locked, as is seen below.
    let lock = |cx: &mut TestAppContext| says(&h, cx, Tip::Lock(tab)).0;
    let open = "Lock Square: send nothing new to other conversations";
    assert_eq!(lock(cx), open);
    stage(&h, cx, StageMove::ToggleLock(tab));
    let locked = "Unlock Square: all of it may go to other conversations";
    assert_eq!(lock(cx), locked);
    // That asks again, as the button does.
    let _part = service.answers(200);
    let asked = service.asked().len();
    h.press(cx, command.keys[0], 1);
    h.until(cx, "the question", |_, _| service.asked().len() > asked)
        .await;
    // It has no address.
    let tip = rests_on(&h, cx, Tip::Pill(tab));
    assert_eq!((&*tip.says, tip.address), ("When?", None));
}

/// What the shield of a square says of the lock: to who cannot see it, and in its tip.
fn lock_says(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> (String, String) {
    let told = in_square(h, cx, tab, |s, _| {
        s.find("lock").description().unwrap_or_default().to_owned()
    });
    (told, says(h, cx, Tip::Lock(tab)).0)
}

/// Has `service` answer what `asks` asks it in the active square, or in a new one, with all of `says`.
async fn answers(
    h: &Harness,
    cx: &mut TestAppContext,
    service: &Service,
    says: &str,
    asks: impl FnOnce(&mut TestAppContext),
) {
    let asked = service.asked().len();
    service.says(200, &format!("{}{CHAT_END}", chat(says)));
    asks(cx);
    h.until(cx, "the answer", |w, _| {
        service.asked().len() > asked && !w.active().answering()
    })
    .await;
}

/// Asks once more in the active square, and has `service` answer `says`: all that it was sent with that.
async fn sent_with_one_more(
    h: &Harness,
    cx: &mut TestAppContext,
    service: &Service,
    says: &str,
) -> String {
    answers(h, cx, service, says, |cx| ask(h, cx, "And then?")).await;
    format!("{:?}", service.asked().last().unwrap())
}

/// A window with a page that says "Swordfish", and beside it a conversation that was told of that and said
/// "At noon.".
async fn page_and_talk(
    cx: &mut TestAppContext,
    server: &scripted::Server,
    service: &Service,
) -> (Harness, TabKey, TabKey) {
    let h = window_with(cx, server, service.registry(), Rc::new(Keys));
    resize(&h, cx, 2000., 700.);
    let page = scripted::Answer::frames(&doc_bytes("/a", "Swordfish"));
    server.answer("/a", page);
    go(&h, cx, "/a");
    h.ready(cx).await;
    let page = active(&h, cx);
    begins(&h, cx, service).await;
    let sent = sent_with_one_more(&h, cx, service, "At noon.").await;
    assert!(sent.contains("Swordfish"), "{sent}");
    let talk = active(&h, cx);
    (h, page, talk)
}

/// Begins a conversation with the service on this computer, in a square of its own.
async fn begins(h: &Harness, cx: &mut TestAppContext, service: &Service) {
    let begins = |cx: &mut TestAppContext| launch(h, cx, "When?", &[ProviderId::Local]);
    answers(h, cx, service, "At sea.", begins).await;
}

#[gpui_kit::test]
async fn what_is_said_of_the_lock_of_a_page_is_so(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let (h, page, talk) = page_and_talk(cx, &server, &service).await;
    let told = "Nothing new of a locked square goes to a service";
    let (says, tip) = lock_says(&h, cx, page);
    let locks = "Lock Square: send nothing new to AI services";
    assert_eq!((&*says, &*tip), (told, locks));
    stage(&h, cx, StageMove::ToggleLock(page));
    let (says, tip) = lock_says(&h, cx, page);
    let unlocks = "Unlock Square: all of it may go to AI services";
    assert_eq!((&*says, &*tip), (told, unlocks));
    // The conversation keeps what it was told before, and is told nothing of what the square shows next.
    let next = scripted::Answer::frames(&doc_bytes("/b", "Marlin"));
    server.answer("/b", next);
    stage(&h, cx, StageMove::Focus(page));
    go(&h, cx, "/b");
    h.ready(cx).await;
    stage(&h, cx, StageMove::Focus(talk));
    let sent = sent_with_one_more(&h, cx, &service, "At sea.").await;
    assert!(sent.contains("Swordfish"), "{sent}");
    assert!(!sent.contains("Marlin"), "{sent}");
    // Another one is told nothing at all of it, until it is unlocked.
    begins(&h, cx, &service).await;
    let sent = sent_with_one_more(&h, cx, &service, "At sea.").await;
    assert!(!sent.contains("Swordfish") && !sent.contains("Marlin"));
    stage(&h, cx, StageMove::ToggleLock(page));
    let sent = sent_with_one_more(&h, cx, &service, "At sea.").await;
    assert!(sent.contains("Marlin"), "{sent}");
}

#[gpui_kit::test]
async fn what_is_said_of_the_lock_is_so(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let (h, _, first) = page_and_talk(cx, &server, &service).await;
    let told = "Nothing new of a locked conversation goes to another conversation";
    let (says, tip) = lock_says(&h, cx, first);
    let locks = "Lock Square: send nothing new to other conversations";
    assert_eq!((&*says, &*tip), (told, locks));
    stage(&h, cx, StageMove::ToggleLock(first));
    let (says, tip) = lock_says(&h, cx, first);
    let unlocks = "Unlock Square: all of it may go to other conversations";
    assert_eq!((&*says, &*tip), (told, unlocks));
    // Its own service has it, and another conversation is told of it only once it is unlocked.
    let sent = sent_with_one_more(&h, cx, &service, "At sea.").await;
    assert!(sent.contains("At noon."), "{sent}");
    begins(&h, cx, &service).await;
    let second = active(&h, cx);
    for locked in [true, false] {
        if !locked {
            stage(&h, cx, StageMove::ToggleLock(first));
        }
        let sent = sent_with_one_more(&h, cx, &service, "At sea.").await;
        assert_eq!(sent.contains("At noon."), !locked, "{sent}");
    }
    // That keeps what it was told, and is told nothing new once the first one is locked again.
    stage(&h, cx, StageMove::ToggleLock(first));
    stage(&h, cx, StageMove::Focus(first));
    sent_with_one_more(&h, cx, &service, "At dusk.").await;
    stage(&h, cx, StageMove::Focus(second));
    let sent = sent_with_one_more(&h, cx, &service, "At sea.").await;
    assert!(sent.contains("At noon."), "{sent}");
    assert!(!sent.contains("At dusk."), "{sent}");
}

#[gpui_kit::test]
async fn the_tip_of_a_shield_promises_nothing_while_another_lock_holds_the_square_back(
    cx: &mut TestAppContext,
) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let (h, page, first) = page_and_talk(cx, &server, &service).await;
    let tip = |cx: &mut TestAppContext| lock_says(&h, cx, first).1;
    let locks = "Lock Square: send nothing new to other conversations";
    assert_eq!(tip(cx), locks);
    // The first one was told of the page: whatever its own lock is, nothing of it goes to others now.
    stage(&h, cx, StageMove::ToggleLock(page));
    assert_eq!(tip(cx), "Lock Square");
    stage(&h, cx, StageMove::ToggleLock(first));
    assert_eq!(tip(cx), "Unlock Square");
    stage(&h, cx, StageMove::ToggleLock(first));
    begins(&h, cx, &service).await;
    let sent = sent_with_one_more(&h, cx, &service, "At sea.").await;
    assert!(!sent.contains("At noon."), "{sent}");
    // The lock of the page itself is what does something.
    let of_page = lock_says(&h, cx, page).1;
    assert!(of_page.starts_with("Unlock Square: "), "{of_page}");
    stage(&h, cx, StageMove::ToggleLock(page));
    assert_eq!(tip(cx), locks);
    let sent = sent_with_one_more(&h, cx, &service, "At sea.").await;
    assert!(sent.contains("At noon."), "{sent}");
}

// --- Where ---------------------------------------------------------------------------------------

/// Goes along all that has a tip now, which are all of `seen` from now on, and looks at where each is.
fn goes_along(
    h: &Harness,
    cx: &mut TestAppContext,
    views: &[(TabKey, ScriptedSurface)],
    seen: &mut Vec<Tip>,
    case: &str,
) {
    let tabs: Vec<TabKey> = views.iter().map(|(tab, _)| *tab).collect();
    let on_screen = h.update(cx, |w, _| w.tabs().desks().on_screen());
    let mut pages = Vec::new();
    for (tab, view) in views.iter().filter(|(tab, _)| on_screen.contains(tab)) {
        assert!(view.is_visible(), "{case}");
        let at = view.bounds();
        let size = [at.x, at.y, at.width, at.height].map(|v| v as f32);
        pages.push(TileRect::new(size[0], size[1], size[2], size[3]));
        pages.push(rect(in_square(h, cx, *tab, |s, _| s.find("page").bounds())));
    }
    let bar = h.update(cx, |w, _| w.bar_places().bar);
    let edge = h.update(cx, |w, _| w.tabs().desks().bar_edge());
    let all = h.frame(cx, |w, _| w.viewport_size());
    let window = TileRect::new(0., 0., all.width.into(), all.height.into());
    leaves(h, cx);
    waits(h, cx, AGAIN);
    let mut is_first = true;
    for tip in all_tips(&tabs) {
        let Some((_, button)) = find(h, cx, tip) else {
            continue;
        };
        let at = on(h, cx, tip);
        goes(h, cx, at);
        if std::mem::take(&mut is_first) {
            waits(h, cx, REST);
        }
        let case = format!("{tip:?}, {case}");
        let drawn = drawn_tip(h, cx).unwrap_or_else(|| panic!("no tip: {case}"));
        assert_eq!(drawn.tip, tip, "{case}");
        let place = drawn.place;
        assert_eq!(place.h, HIGH_PX, "{case}");
        assert!(is_in(place, window), "{place:?}, {case}");
        assert_eq!(place.common(rect(button)), None, "over its button: {case}");
        for page in &pages {
            assert_eq!(place.common(*page), None, "over a page: {case}");
        }
        let (tab, _) = button_of(tip);
        let row = match (tip, tab) {
            (Tip::FindPrevious | Tip::FindNext | Tip::FindClose, _) => "find-bar",
            (Tip::CloseDevtools, _) => "devtools",
            (Tip::Dismiss(_), _) => "notice",
            (_, Some(_)) => "header",
            _ => "bar",
        };
        let row = match tab {
            Some(tab) => in_square(h, cx, tab, |s, _| s.find(row).bounds()),
            None => h.frame(cx, |w, _| w.find(row).bounds()),
        };
        match (
            edge,
            tab.is_none() && row.origin == Point::new(px(bar.x), px(bar.y)),
        ) {
            // Below that, in what lies there.
            (DockEdge::Top, true) => {
                assert!(place.y >= bar.y + bar.h, "{case}");
                assert!(place.x >= 8. && place.x + place.w <= window.w - 8.);
                let middle = f32::from(button.center().x);
                let (from, to) = (8. + place.w / 2., window.w - 8. - place.w / 2.);
                if (from..to).contains(&middle) {
                    assert!((place.center().0 - middle).abs() <= 1., "{case}");
                }
            }
            _ => assert!(is_in(place, rect(row)), "{place:?} in {row:?}, {case}"),
        }
        for (tab, view) in views {
            assert_eq!(view.is_visible(), on_screen.contains(tab), "{case}");
        }
        if !seen.contains(&tip) {
            seen.push(tip);
        }
    }
}

#[gpui_kit::test]
async fn no_tip_lies_over_a_page(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, views) = html_tabs::<4>(cx, &server).await;
    let tabs = views.clone().map(|(tab, _)| tab);
    // The browser has something to say above one of the pages, and one is not known to end.
    let (last, view) = &views[3];
    let _ = view.follow("x-app:something");
    larger::set(&h, cx, *last, 125);
    cx.run_until_parked();
    let mut seen = Vec::new();
    for squares in [4, 2, 1] {
        for tab in &tabs[..4 - squares] {
            if h.update(cx, |w, _| w.tabs().desks().is_on_screen(*tab)) {
                stage(&h, cx, StageMove::DockToBar(*tab));
            }
        }
        stage(&h, cx, StageMove::Focus(*last));
        for (width, height) in [(1000., 700.), (500., 400.)] {
            resize(&h, cx, width, height);
            for edge in EDGES {
                if width < 740. && edge.is_side() {
                    // It is at the top then.
                    continue;
                }
                stage(&h, cx, StageMove::SetDockEdge(edge));
                for finds in [false, true] {
                    if finds {
                        h.update(cx, |w, cx| w.find_text("page", cx));
                    } else {
                        h.update(cx, |w, cx| w.close_find(cx));
                    }
                    // The drawer is open while find is not.
                    if h.update(cx, |w, _| w.devtools().is_open()) == finds {
                        h.toggle_devtools(cx);
                    }
                    rest(&h, cx);
                    let case = format!(
                        "{squares} squares, bar at {edge:?}, {width}x{height}, find open: {finds}"
                    );
                    goes_along(&h, cx, &views, &mut seen, &case);
                }
            }
        }
        resize(&h, cx, 1000., 700.);
        stage(&h, cx, StageMove::SetDockEdge(DockEdge::Top));
        stage(&h, cx, StageMove::Focus(*last));
    }
    // Two of several, one above the other.
    stage(&h, cx, StageMove::Spread);
    resize(&h, cx, 500., 400.);
    stage(
        &h,
        cx,
        StageMove::SetMobileMode(MobileStageMode::TwoUpSplit),
    );
    goes_along(&h, cx, &views, &mut seen, "two in a narrow window");
    // Every kind was looked at, but for what stops a load.
    let wanted = all_tips(&[*last]);
    let wanted = wanted.iter().filter(|tip| !matches!(tip, Tip::Stop(_)));
    let left: Vec<&Tip> = wanted.filter(|tip| !seen.contains(tip)).collect();
    assert!(left.is_empty(), "{left:?}");
}

/// An overlay by the id of its panel, a way to open it, and what has a tip in it.
type Opens = (&'static str, fn(&Harness, &mut TestAppContext), Vec<Tip>);

#[gpui_kit::test]
async fn the_tip_of_a_sign_in_an_overlay_is_over_that_and_stays_in_it(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let services = service.registry();
    let services: Vec<Tip> = services.specs().map(|s| Tip::Service(s.id())).collect();
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    serve_document(&server, "/a");
    go(&h, cx, "/a");
    h.ready(cx).await;
    assert!(services.len() > 3);
    let opens: [Opens; 3] = [
        (
            "engine-info",
            |h, cx| h.update(cx, |w, cx| w.toggle_engine_info(cx)),
            vec![Tip::CloseBadge],
        ),
        (
            "menu",
            |h, cx| act(h, cx, Box::new(ToggleMenu)),
            EDGES.map(Tip::BarAt).to_vec(),
        ),
        (
            "composer",
            |h, cx| h.update(cx, |w, cx| w.open_composer(cx)),
            services,
        ),
    ];
    for (width, height) in [(1000., 700.), (500., 400.)] {
        resize(&h, cx, width, height);
        for (panel, open, tips) in &opens {
            open(&h, cx);
            drawn(&h, cx);
            let mut seen = 0;
            for tip in tips {
                let case = format!("{tip:?}, {width}x{height}");
                let Some((called, button)) = find(&h, cx, *tip) else {
                    // The one service that is asked has no such button.
                    continue;
                };
                let drawn = rests_on(&h, cx, *tip);
                let says = (drawn.tip, &*drawn.says, drawn.key);
                assert_eq!(says, (*tip, &*called, None), "{case}");
                let panel = h.frame(cx, |w, _| w.find(*panel).bounds());
                assert!(is_in(drawn.place, rect(panel)), "{panel:?}, {case}");
                assert_eq!(drawn.place.common(rect(button)), None, "{case}");
                seen += 1;
            }
            assert!(seen > 0 && seen + 1 >= tips.len(), "{panel}: {seen}");
            h.press(cx, "escape", 1);
            assert_eq!(shows(&h, cx), None, "{panel}");
        }
    }
    // What a press makes of a button, its tip says when the pointer comes again.
    h.update(cx, |w, cx| w.open_composer(cx));
    let tip = Tip::Service(ProviderId::ChatGpt);
    assert_eq!(says(&h, cx, tip).0, "Add ChatGPT");
    let at = on(&h, cx, tip);
    press_at(&h, cx, at);
    waits(&h, cx, REST * 2);
    assert_eq!(shows(&h, cx), None);
    assert_eq!(says(&h, cx, tip).0, "Take ChatGPT out");
}

#[gpui_kit::test]
async fn a_tip_is_in_its_header_while_the_square_moves(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [one, two, _]) = two_and_one(cx, &server).await;
    stage(&h, cx, StageMove::Solo(one));
    rests_on(&h, cx, Tip::Back(one));
    // The header is as wide as it will be from the first frame on, and the square is not yet.
    let beside = StageMove::PullToStage {
        tab: two,
        drop: Some((one, DropAction::Split(SplitSide::Right))),
        ratio: None,
    };
    begin(&h, cx, beside);
    let lock = Tip::Lock(one);
    let at = on(&h, cx, lock);
    goes(&h, cx, at);
    let mut wider = 0;
    while is_moving(&h, cx) {
        let (square, header) = h.frame(cx, |w, _| {
            let square = w.find(("square", one)).bounds();
            (square, w.within(("square", one)).find("header").bounds())
        });
        let tip = drawn_tip(&h, cx).expect("a tip");
        assert_eq!(tip.tip, lock);
        assert!(is_in(tip.place, rect(header)), "{tip:?}, {header:?}");
        if square.size.width > header.size.width + px(100.) {
            wider += 1;
        }
        turn(&h, cx, 16);
    }
    assert!(wider > 3, "{wider}");
}

#[gpui_kit::test]
async fn a_key_is_read_where_the_words_before_it_are_cut(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [_, two, _]) = two_and_one(cx, &server).await;
    stage(&h, cx, StageMove::Solo(two));
    let mut widths = |edge: DockEdge| {
        stage(&h, cx, StageMove::SetDockEdge(edge));
        assert!(rests_on(&h, cx, Tip::Spread).key.is_some());
        h.frame(cx, |w, _| {
            let tip = w.find("tip").bounds();
            let [says, key] = ["tip-says", "tip-key"].map(|id| w.find(id).bounds());
            assert!(says.right() <= key.left() && key.right() <= tip.right());
            (says.size.width, key.size.width)
        })
    };
    let (whole, in_a_rail) = (widths(DockEdge::Top), widths(DockEdge::Left));
    assert!(in_a_rail.0 < whole.0, "{in_a_rail:?}, {whole:?}");
    assert_eq!(in_a_rail.1, whole.1);
}

#[gpui_kit::test]
async fn what_a_page_calls_itself_leaves_its_address_to_be_read(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [(one, view), _]) = html_tabs::<2>(cx, &server).await;
    let origin = |h: &Harness, cx: &mut TestAppContext| {
        h.frame(cx, |w, _| {
            let tip = w.find("tip").bounds();
            let origin = w.find("tip-origin").bounds();
            assert!(origin.left() >= tip.left() && origin.right() <= tip.right());
            assert_eq!(tip.size.height, px(HIGH_PX));
            for part in ["tip-says", "tip-origin", "tip-path"] {
                let part = w.find(part).bounds();
                assert!(part.top() >= tip.top() && part.bottom() <= tip.bottom());
            }
            origin.size.width
        })
    };
    let name = |cx: &mut TestAppContext, title: &str| {
        view.set_title(title);
        cx.run_until_parked();
        drawn(&h, cx);
        rests_on(&h, cx, Tip::Pill(one))
    };
    name(cx, "A page");
    let whole = origin(&h, cx);
    assert!(whole > px(100.));
    // One that says nothing is called by its address, which is said once, and all of it.
    let address = |tip: TipDrawn| tip.address.unwrap().map(|part| part.to_string());
    for title in ["", "\u{200b} "] {
        let tip = name(cx, title);
        assert_eq!(&*tip.says, "");
        assert_eq!(address(tip), ["http://localhost:4000", "/1"]);
        h.frame(cx, |w, _| {
            assert!(w.try_find("tip-says").is_none());
            assert_eq!(w.find("tip-origin").bounds().size.width, whole);
            assert!(w.find("tip-path").bounds().size.width > px(8.));
        });
    }
    // No other title is taken for it.
    assert_eq!(&*name(cx, "localhost").says, "localhost");
    let long = "Your bank ".repeat(500);
    for edge in EDGES {
        stage(&h, cx, StageMove::SetDockEdge(edge));
        for (title, says) in [
            ("A\npage\u{2028}of\r\nlines", "A page of lines"),
            ("x\u{202e}knab\u{2066}y", "xknaby"),
            ("a\u{200b}\u{200d}\u{feff}b\u{2800}c", ""),
            (&*long, "Your bank Your bank"),
        ] {
            let tip = name(cx, title);
            let case = format!("{title:.20}, bar at {edge:?}");
            assert!(tip.says.starts_with(says), "{:?}, {case}", tip.says);
            let is_plain = |c: char| {
                let turns = matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
                let unseen = matches!(c, '\u{200b}' | '\u{feff}' | '\u{2800}' | '\u{2028}');
                !turns && !unseen && !c.is_control()
            };
            assert!(tip.says.chars().all(is_plain), "{:?}, {case}", tip.says);
            assert_eq!(address(tip), ["http://localhost:4000", "/1"], "{case}");
            assert_eq!(origin(&h, cx), whole, "{case}");
        }
    }
}

#[gpui_kit::test]
async fn a_tip_calls_a_tab_as_its_pill_does_and_says_where_it_is(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, [(one, view), (two, other)]) = html_tabs::<2>(cx, &server).await;
    let tip = |cx: &mut TestAppContext, tab| {
        let (called, _) = find(&h, cx, Tip::Pill(tab)).unwrap();
        let tip = rests_on(&h, cx, Tip::Pill(tab));
        let address = tip.address.unwrap().map(|part| part.to_string());
        (called, tip.says.to_string(), address.concat())
    };
    // Two of one name are told apart, on the pill as in the tip.
    for view in [&view, &other] {
        view.set_title("Orders");
    }
    cx.run_until_parked();
    let is = |called: &str, says: &str, address: &str| {
        (called.to_owned(), says.to_owned(), address.to_owned())
    };
    for (tab, says, address) in [
        (one, "Orders · 1", "http://localhost:4000/1"),
        (two, "Orders · 2", "http://localhost:4000/2"),
    ] {
        assert_eq!(tip(cx, tab), is(says, says, address));
    }
    // So are two at one address that say nothing of themselves: that address is said once in each tip.
    stage(&h, cx, StageMove::Focus(two));
    let page = scripted::Answer::full(200, "text/html", b"<p>a page</p>");
    server.answer_url("http://localhost:4000/1", page);
    h.update(cx, |w, cx| w.submit("localhost:4000/1", cx));
    cx.run_until_parked();
    view.set_title("");
    cx.run_until_parked();
    let (called, says, address) = tip(cx, one);
    assert_eq!(called, "1 · localhost:4000 · 1");
    assert_eq!((&*says, &*address), ("", "http://localhost:4000/1"));
    // Where another site was led to, it is that one's: what comes is not the first one's.
    let away = "http://localhost:4000/away";
    let (answer, _body) = scripted::Answer::awaited();
    server.answer_url(away, answer);
    let moved = scripted::Answer::full(302, "text/plain", b"").header("location", away);
    server.answer("/moved", moved);
    go(&h, cx, "/moved");
    cx.run_until_parked();
    let (_, says, address) = tip(cx, two);
    assert_eq!((&*says, &*address), ("", away));
}

#[gpui_kit::test]
async fn a_host_with_no_room_for_all_of_it_shows_its_end(cx: &mut TestAppContext) {
    let written = Written::default();
    let cx = &mut written.program(cx);
    let h = open(cx, Rc::new(scripted::Server::default()));
    let origin = "https://login.example.com.accounts.evil-host.test:8443";
    // Whether anything comes of it does not matter: it is where the tab is.
    h.update(cx, |w, cx| w.open_address(origin, "/signin", cx));
    stage(&h, cx, StageMove::SetDockEdge(DockEdge::Left));
    let tab = active(&h, cx);
    let at = on(&h, cx, Tip::Pill(tab));
    goes(&h, cx, at);
    written.new_lines();
    waits(&h, cx, REST);
    let tip = drawn_tip(&h, cx).expect("a tip");
    // The pill is called by the end of its host, which is not said beside all of it.
    let (called, _) = find(&h, cx, Tip::Pill(tab)).unwrap();
    assert!(called.starts_with("signin · …") && called.ends_with("evil-host.test:8443"));
    assert_eq!(&*tip.says, "");
    let address = tip.address.unwrap().map(|part| part.to_string());
    assert_eq!(address, [origin, "/signin"]);
    h.frame(cx, |w, _| {
        let (tip, origin) = (w.find("tip").bounds(), w.find("tip-origin").bounds());
        assert!(origin.left() >= tip.left() && origin.right() <= tip.right());
        assert!(origin.size.width > px(150.));
    });
    // It is laid out in less room too, to find out how much it needs.
    let lines = written.new_lines();
    let cut = lines.iter().filter_map(|line| line.strip_prefix('…'));
    let longest = cut.max_by_key(|end| end.len()).expect("a line that is cut");
    assert!(origin.ends_with(longest), "{lines:?}");
    assert!(longest.ends_with("evil-host.test:8443"), "{lines:?}");
    cx.quit();
}
