//! Several squares on the stage at once: each page keeps its place, its focus and what runs in it
//! wherever its square goes, two pages do not mix, and a press or a key goes to one of them.

mod asking;
mod bar;
mod closed;
mod commands;
mod composer;
mod deepest;
mod find;
mod focus;
mod gestures;
mod given_back;
mod icons;
mod keeping;
mod keyboard;
mod larger;
mod larger_pages;
mod links;
mod menu_keys;
mod menus;
mod no_page;
mod places;
mod pointer;
mod presses;
mod quitting;
mod remembers;
mod rooms;
mod session;
mod talk;
mod text_size;
mod tips;
mod told;
mod web_views;

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::input::{InputState, TextareaState};
use gpui_kit::test::{ElementSnapshot, ScopedWindow, TestInput};
use gpui_kit::{
    App, ElementId, ElementInputHandler, EntityInputHandler, InputEvent as _, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
};
use rweb_browser::bsp::{DropAction, SplitSide};
use rweb_browser::desks::StageMove;
use rweb_browser::web::TabKey;
use rweb_example_orders::orders::TICK;

use super::*;

/// Makes a move of the stage and draws what it leaves, once nothing moves any more: of a desk that was empty
/// its empty tab.
fn stage(h: &Harness, cx: &mut TestAppContext, mv: StageMove) {
    begin(h, cx, mv);
    rest(h, cx);
    if h.update(cx, |w, _| w.composer_open()) {
        leave_composer(h, cx);
    }
}

/// Empties the stage of a desk whose only tab is `tab`, which is in the bar then. It does not go there while it
/// is the only one: so another is opened for that, and closed there.
fn empty_stage(h: &Harness, cx: &mut TestAppContext, tab: TabKey) {
    h.update(cx, |w, cx| w.apply_stage(StageMove::OpenGroup(1), cx))
        .expect("a move that is made");
    let other = active(h, cx);
    for mv in [
        StageMove::Solo(tab),
        StageMove::DockToBar(tab),
        StageMove::Close(other),
    ] {
        h.update(cx, |w, cx| w.apply_stage(mv, cx))
            .expect("a move that is made");
    }
    rest(h, cx);
    let desks = h.update(cx, |w, _| w.tabs().desks().clone());
    assert_eq!((active(h, cx), desks.on_screen()), (tab, vec![]));
}

/// Makes a move of the stage and draws its first frame: what moves is where it was before.
fn begin(h: &Harness, cx: &mut TestAppContext, mv: StageMove) {
    h.update(cx, |w, cx| w.apply_stage(mv, cx))
        .expect("a move that is made");
    h.frame(cx, |_, _| ());
}

/// Turns the clock of the window by `ms` milliseconds and draws what is where by then.
fn turn(h: &Harness, cx: &mut TestAppContext, ms: u64) {
    cx.executor().advance_clock(Duration::from_millis(ms));
    cx.run_until_parked();
    h.frame(cx, |_, _| ());
}

fn is_moving(h: &Harness, cx: &mut TestAppContext) -> bool {
    h.update(cx, |w, cx| w.is_moving(cx))
}

/// Turns the clock until nothing on the stage moves any more.
fn rest(h: &Harness, cx: &mut TestAppContext) {
    drawn(h, cx);
    let mut turns = 0;
    while is_moving(h, cx) {
        turn(h, cx, 100);
        turns += 1;
        assert!(turns < 30, "it never rests");
    }
    drawn(h, cx);
}

/// Closes the composer, which is open.
fn leave_composer(h: &Harness, cx: &mut TestAppContext) {
    let open = |w: &mut BrowserWindow, _: &mut Context<BrowserWindow>| w.composer_open();
    assert!(h.update(cx, open));
    h.press(cx, "escape", 1);
    assert!(!h.update(cx, open));
    drawn(h, cx);
}

/// Draws until what the focus made of a frame is drawn too.
fn drawn(h: &Harness, cx: &mut TestAppContext) {
    for _ in 0..3 {
        h.frame(cx, |_, _| ());
    }
}

fn active(h: &Harness, cx: &mut TestAppContext) -> TabKey {
    h.update(cx, |w, _| w.tabs().desks().current().active())
        .expect("a tab")
}

/// The pill of `tab` in the bar.
fn pill(w: &gpui_kit::Window, tab: TabKey) -> ElementSnapshot {
    w.find(("pill", tab))
}

/// Runs `f` on what the square of `tab` shows, as last drawn.
fn in_square<R>(
    h: &Harness,
    cx: &mut TestAppContext,
    tab: TabKey,
    f: impl FnOnce(&mut ScopedWindow<'_>, &mut App) -> R,
) -> R {
    drawn(h, cx);
    h.frame(cx, |w, cx| f(&mut w.within(("square", tab)), cx))
}

/// Opens an empty square beside the active one, and the scripted page `path` in it.
async fn beside(h: &Harness, cx: &mut TestAppContext, path: &str) -> TabKey {
    stage(h, cx, StageMove::Open { beside: None });
    go(h, cx, path);
    h.ready(cx).await;
    drawn(h, cx);
    active(h, cx)
}

/// A window with a square for each of the fixture's pages `routes`, the last one active; and their
/// tabs.
async fn squares(
    cx: &mut TestAppContext,
    server: &scripted::Server,
    routes: &[&str],
) -> (Harness, Vec<TabKey>) {
    let h = open(cx, Rc::new(server.clone()));
    fixture::serve_module(server);
    let mut tabs = Vec::new();
    for (i, route) in routes.iter().enumerate() {
        fixture::serve_page(server, route, route, CapabilityMask::EMPTY);
        if i == 0 {
            go(&h, cx, route);
            h.ready(cx).await;
            drawn(&h, cx);
            tabs.push(active(&h, cx));
        } else {
            tabs.push(beside(&h, cx, route).await);
        }
    }
    (h, tabs)
}

/// A window with a square for each of `paths` of the example, on a clock the test turns, the last
/// one active; and their tabs.
async fn example_squares(
    cx: &mut TestAppContext,
    paths: &[&str],
) -> (Harness, Vec<TabKey>, tokio::runtime::Runtime) {
    let (server, origin) = serve_guest_example();
    let h = open_clocked(cx, network());
    let mut tabs = Vec::new();
    for (i, path) in paths.iter().enumerate() {
        if i > 0 {
            stage(&h, cx, StageMove::Open { beside: None });
        }
        h.update(cx, |w, cx| w.submit(&format!("{origin}{path}"), cx));
        h.ready(cx).await;
        drawn(&h, cx);
        tabs.push(active(&h, cx));
    }
    (h, tabs, server)
}

/// Clicks element `id` of the page of `tab`, as a user does.
fn click(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) {
    in_square(h, cx, tab, |s, cx| s.within("page").click(id, cx));
    drawn(h, cx);
}

/// Whether the page of `tab` draws element `id`.
fn draws(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) -> bool {
    in_square(h, cx, tab, |s, _| s.within("page").try_find(id).is_some())
}

/// Where element `id` of the page of `tab` is.
fn place(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) -> Bounds<Pixels> {
    in_square(h, cx, tab, |s, _| s.within("page").find(id).bounds())
}

/// Whether element `id` of the page of `tab`, or something in it, has the keyboard focus.
fn focused(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) -> bool {
    in_square(h, cx, tab, |s, _| {
        let page = s.within("page");
        let mut elements = page.elements().into_iter();
        elements.any(|e| e.path().contains(&ElementId::from(id)) && e.focused() == Some(true))
    })
}

/// The text of element `id` of the page tab `tab` shows, on whatever desk.
fn text(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &str) -> String {
    h.update(cx, |w, _| text_in(w, tab, id))
}

fn text_in(w: &mut BrowserWindow, tab: TabKey, id: &str) -> String {
    fn read(tree: &rweb_view::Tree, node: rweb_view::NodeId, out: &mut String) {
        let node = tree.get(node).expect("a node of the page");
        out.push_str(node.text().unwrap_or_default());
        for child in node.children().iter() {
            read(tree, *child, out);
        }
    }
    let page = w.tabs().tab(tab).and_then(|t| t.guest_page());
    let page = page.expect("a page that runs");
    let tree = page.tree();
    let found = tree.walk().find(|(_, n, _)| n.props().key() == Some(id));
    let (node, _, _) = found.unwrap_or_else(|| panic!("no element {id}"));
    let mut text = String::new();
    read(&tree, node, &mut text);
    text
}

/// Presses or releases the mouse at `position`.
fn mouse(
    h: &Harness,
    cx: &mut TestAppContext,
    position: Point<Pixels>,
    button: MouseButton,
    down: bool,
) {
    h.frame(cx, |w, cx| {
        let event = if down {
            MouseDownEvent {
                button,
                position,
                click_count: 1,
                ..Default::default()
            }
            .to_platform_input()
        } else {
            MouseUpEvent {
                button,
                position,
                click_count: 1,
                ..Default::default()
            }
            .to_platform_input()
        };
        w.dispatch_event(event, cx);
    });
}

/// Presses the mouse at `position` and lets it go, whatever is there.
fn press_at(h: &Harness, cx: &mut TestAppContext, position: Point<Pixels>) {
    mouse(h, cx, position, MouseButton::Left, true);
    mouse(h, cx, position, MouseButton::Left, false);
    drawn(h, cx);
}

/// Clicks at `at`, with square `to` made the active one before the button is let go: what is clicked
/// acts for its own square, not for the active one.
fn click_while_active_goes_to(h: &Harness, cx: &mut TestAppContext, at: Point<Pixels>, to: TabKey) {
    mouse(h, cx, at, MouseButton::Left, true);
    stage(h, cx, StageMove::Focus(to));
    mouse(h, cx, at, MouseButton::Left, false);
    drawn(h, cx);
}

/// Puts square `tab` on the bar, and back beside square `at`.
fn dock_and_pull(h: &Harness, cx: &mut TestAppContext, tab: TabKey, at: TabKey) {
    stage(h, cx, StageMove::DockToBar(tab));
    let back = StageMove::PullToStage {
        tab,
        drop: Some((at, DropAction::Split(SplitSide::Right))),
        ratio: None,
    };
    stage(h, cx, back);
}

/// A document longer than any window.
fn long_document(path: &str) -> Vec<u8> {
    use rweb::data::PageData;
    use rweb::doc::{DocBlock, Document, InlineSpan};
    let mut doc = Document::new().title("Long");
    for n in 0..300 {
        let text = InlineSpan::text(format!("Paragraph {n} says that it is number {n}."));
        doc = doc.block(DocBlock::paragraph([text]));
    }
    scripted::data_page(path, &PageData::Document(doc))
}

/// A text field, of one line or of several.
trait Field: EntityInputHandler {
    fn text(&self) -> String;
}

impl Field for InputState {
    fn text(&self) -> String {
        self.value().to_string()
    }
}

impl Field for TextareaState {
    fn text(&self) -> String {
        self.value().to_string()
    }
}

/// What an input method and the caret are at in `field`: its text, the text being composed, and the
/// selection.
fn in_field<F: Field>(
    h: &Harness,
    cx: &mut TestAppContext,
    field: &Entity<F>,
) -> (String, Option<Range<usize>>, Range<usize>) {
    h.frame(cx, |w, cx| {
        let text = Field::text(field.read(cx));
        let mut input = TestInput::new(handler(field), w);
        let selected = input.selected_text_range(cx).expect("a caret").range;
        (text, input.marked_text_range(cx), selected)
    })
}

fn handler<F: Field>(field: &Entity<F>) -> ElementInputHandler<F> {
    ElementInputHandler::new(Bounds::default(), field.clone())
}

/// The field with the focus.
#[track_caller]
fn field_with_focus(h: &Harness, cx: &mut TestAppContext) -> Entity<InputState> {
    drawn(h, cx);
    let view = h.view.clone();
    h.frame(cx, |w, cx| view.read(cx).field_with_focus(w, cx))
        .expect("a field with the focus")
}

#[gpui_kit::test]
async fn a_page_keeps_its_place_through_split_swap_resize_dock_and_a_change_of_desk(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    server.answer("/long", scripted::Answer::frames(&long_document("/long")));
    go(&h, cx, "/long");
    h.ready(cx).await;
    drawn(&h, cx);
    let article = active(&h, cx);
    let view = h.update(cx, |w, _| w.document_view().cloned()).unwrap();
    view.update(cx, |d, cx| {
        d.scroll_by(rweb_flow::units::Lu::whole_px(3000), cx);
        d.select_all(cx);
    });
    drawn(&h, cx);
    let read = |cx: &mut TestAppContext| {
        view.read_with(cx, |d, _| (d.flow().anchor().block, d.selected_text()))
    };
    let was = read(cx);
    assert!(was.0 > 10 && was.1.contains("number 299"), "{was:?}");

    // A page beside it, whose field has its caret in the middle, and text being composed there.
    fixture::serve(&server, "/draft", "/draft", CapabilityMask::EMPTY);
    let form = beside(&h, cx, "/draft").await;
    assert_eq!(read(cx), was, "split");
    click(&h, cx, form, "draft");
    let field = field_with_focus(&h, cx);
    h.press(cx, "home", 1);
    h.press(cx, "right", 2);
    h.frame(cx, |w, cx| {
        TestInput::new(handler(&field), w).compose_text(None, "ab", Some(1..1), cx);
    });
    let composing = ("fiabrst".to_owned(), Some(2..4), 3..3);
    assert_eq!(in_field(&h, cx, &field), composing);

    let swap = StageMove::PullToStage {
        tab: form,
        drop: Some((article, DropAction::Swap)),
        ratio: None,
    };
    let resize = StageMove::Resize {
        path: Vec::new(),
        ratio: 0.3,
    };
    for mv in [swap, resize] {
        let left = place(&h, cx, form, "draft").left();
        stage(&h, cx, mv);
        let right = place(&h, cx, form, "draft").right();
        assert!(right != left, "it moved");
        assert_eq!(in_field(&h, cx, &field), composing);
        assert_eq!(read(cx), was);
    }
    assert!(in_square(&h, cx, form, |s, _| s.find("page").bounds().size.width) < px(320.));

    // In the bar and back: what was composed stands, and what is typed next comes behind the caret.
    dock_and_pull(&h, cx, form, article);
    let stands = |text: &str, caret: usize| (text.to_owned(), None, caret..caret);
    assert_eq!(in_field(&h, cx, &field), stands("fiabrst", 3));
    assert_eq!(
        field_with_focus(&h, cx),
        field,
        "the same field, with the focus"
    );
    h.types(cx, "x");
    assert_eq!(in_field(&h, cx, &field), stands("fiaxbrst", 4));

    // Behind another desk and back.
    stage(&h, cx, StageMove::AddDesk);
    assert_ne!(active(&h, cx), form);
    stage(&h, cx, StageMove::SwitchDesk(0));
    assert_eq!(field_with_focus(&h, cx), field);
    h.types(cx, "y");
    assert_eq!(in_field(&h, cx, &field), stands("fiaxybrst", 5));
    h.until(cx, "the page to hear of it", |w, _| {
        text_in(w, form, "held") == "fiaxybrst"
    })
    .await;
    assert_eq!(read(cx), was);
    stage(&h, cx, StageMove::Focus(article));
    let shown = h.update(cx, |w, _| w.document_view().cloned());
    assert_eq!(shown, Some(view), "the same view of the same document");
}

#[gpui_kit::test]
async fn a_guest_and_a_scene_go_on_where_they_were(cx: &mut TestAppContext) {
    use rweb::data::PageData;
    use rweb_3d::camera::OrbitInput;
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/counter"]).await;
    let counter = tabs[0];
    click(&h, cx, counter, "inc");
    h.until(cx, "the count", |w, _| text_in(w, counter, "n") == "1")
        .await;
    let camera =
        rweb::scene::Camera3d::perspective(45.0).orbit(rweb::scene::OrbitControls::default());
    let scene = rweb::scene::Scene3dDesc::new(camera);
    let scene = PageData::Scene(Box::new(scene));
    server.answer(
        "/scene",
        scripted::Answer::frames(&scripted::data_page("/scene", &scene)),
    );
    let scene = beside(&h, cx, "/scene").await;
    let view = h.update(cx, |w, _| w.scene_view().cloned()).unwrap();
    let camera = |cx: &mut TestAppContext| {
        view.read_with(cx, |s, _| s.viewport().orbit().unwrap().distance())
    };
    let before = camera(cx);
    view.update(cx, |s, cx| s.orbit(OrbitInput::Scroll { lines: 3. }, cx));
    let was = camera(cx);
    assert_ne!(was, before);

    let page = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, _| {
            w.tabs().tab(counter).unwrap().guest_page().unwrap()
        })
    };
    let runs = page(&h, cx);
    stage(&h, cx, StageMove::Solo(counter));
    stage(&h, cx, StageMove::AddDesk);
    stage(&h, cx, StageMove::SwitchDesk(0));
    stage(&h, cx, StageMove::Spread);
    assert!(Rc::ptr_eq(&page(&h, cx), &runs));
    click(&h, cx, counter, "inc");
    h.until(cx, "one more", |w, _| text_in(w, counter, "n") == "2")
        .await;
    stage(&h, cx, StageMove::Focus(scene));
    assert_eq!(
        h.update(cx, |w, _| w.scene_view().cloned()),
        Some(view.clone())
    );
    assert_eq!(camera(cx), was);
}

#[gpui_kit::test]
async fn two_pages_with_the_same_ids_do_not_mix(cx: &mut TestAppContext) {
    use rweb_browser::tip::REST;
    // One page twice, its menus, tooltips and buttons all with the same ids.
    let paths = ["/orders/1/shipping"; 2];
    let (h, tabs, _server) = example_squares(cx, &paths).await;
    let [one, two] = tabs[..] else { panic!() };
    click(&h, cx, one, "more");
    assert!(draws(&h, cx, one, "choices") && !draws(&h, cx, two, "choices"));
    let (menu, opener) = (place(&h, cx, one, "choices"), place(&h, cx, one, "more"));
    assert!((menu.left() - opener.left()).abs() <= px(1.));
    h.press(cx, "enter", 1);
    h.until(cx, "it is held", |w, _| {
        text_in(w, one, "place") == "It is held at the river depot."
    })
    .await;
    assert_eq!(text(&h, cx, two, "place"), "It is on its way to you.");

    // The pointer rests on a button of the other: its tooltip shows there alone.
    let button = place(&h, cx, two, "follow").center();
    h.frame(cx, |w, cx| {
        let to = MouseMoveEvent {
            position: button,
            ..Default::default()
        };
        w.dispatch_event(to.to_platform_input(), cx);
    });
    drawn(&h, cx);
    cx.executor().advance_clock(REST);
    cx.run_until_parked();
    assert!(draws(&h, cx, two, "rweb-tooltip") && !draws(&h, cx, one, "rweb-tooltip"));

    // And what is typed in a field goes to the page it is in.
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"; 2]).await;
    click(&h, cx, tabs[0], "draft");
    h.press(cx, "end", 1);
    h.types(cx, "!");
    h.until(cx, "it is held", |w, _| {
        text_in(w, tabs[0], "held") == "first!"
    })
    .await;
    assert_eq!(text(&h, cx, tabs[1], "held"), "first");
    assert!(!focused(&h, cx, tabs[1], "draft"));
}

#[gpui_kit::test]
async fn a_load_that_ends_on_another_desk_is_there_when_it_comes_back(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let tab = tabs[0];
    let (answer, body) = scripted::Answer::fed();
    server.answer("/slow", answer);
    go(&h, cx, "/slow");
    cx.run_until_parked();
    stage(&h, cx, StageMove::AddDesk);
    body.push(&doc_bytes("/slow", "Slow"));
    body.close();
    h.until(cx, "the load", |w, _| {
        matches!(
            w.tabs().tab(tab).unwrap().load_state(),
            LoadState::Ready { .. }
        )
    })
    .await;
    assert_ne!(active(&h, cx), tab);
    stage(&h, cx, StageMove::SwitchDesk(0));
    assert_eq!(h.document_title(cx), "Slow");
}

#[gpui_kit::test]
async fn a_tab_that_was_closed_loads_nothing_more(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let (answer, body) = scripted::Answer::fed();
    server.answer("/slow", answer);
    go(&h, cx, "/slow");
    cx.run_until_parked();
    assert!(body.wanted());
    stage(&h, cx, StageMove::Close(tabs[1]));
    cx.run_until_parked();
    assert!(!body.wanted());
}

#[gpui_kit::test]
async fn going_back_to_a_tab_fetches_nothing_ahead_again(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    fixture::serve(&server, "/links", "/links", CapabilityMask::EMPTY);
    let h = open_clocked(cx, Rc::new(server.clone()));
    go(&h, cx, "/links");
    h.ready(cx).await;
    drawn(&h, cx);
    let wait = |cx: &mut TestAppContext, ms| {
        cx.executor().advance_clock(Duration::from_millis(ms));
        cx.run_until_parked();
    };
    wait(cx, 600);
    assert_eq!(asked_ahead(&server), ["/b", "/c"]);
    for _ in 0..3 {
        h.new_tab(cx);
        // What was held is let go of meanwhile.
        wait(cx, 60_000);
        h.press(cx, "secondary-w", 1);
        drawn(&h, cx);
        wait(cx, 1_000);
        drawn(&h, cx);
    }
    assert_eq!(asked_ahead(&server), ["/b", "/c"]);
}

#[gpui_kit::test]
async fn a_result_loads_though_its_square_was_never_drawn_before(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/links"]).await;
    // It is not there at once, so the load goes on after the move.
    let (answer, body) = scripted::Answer::fed();
    server.answer("/b", answer);
    let search = tabs[0];
    let companion = h.update(cx, |w, cx| {
        let link = w.active_mut().read_link("/b").unwrap();
        let result = StageMove::OpenSearchResult {
            search,
            link,
            force_split: false,
        };
        w.apply_stage(result, cx).unwrap();
        let desks = w.tabs().desks();
        assert_eq!(desks.current().active(), Some(search));
        desks.on_screen().into_iter().find(|t| *t != search)
    });
    let companion = companion.expect("a square for the result");
    cx.run_until_parked();
    body.push(&doc_bytes("/b", "B"));
    body.close();
    h.until(cx, "the result", |w, _| {
        matches!(
            w.tabs().tab(companion).unwrap().load_state(),
            LoadState::Ready { .. }
        )
    })
    .await;
    assert_eq!(server.requests_to("/b"), 1);
}

#[gpui_kit::test]
async fn a_page_s_timers_run_while_it_is_on_screen_and_wait_while_it_is_not(
    cx: &mut TestAppContext,
) {
    let paths = ["/orders/1/shipping"; 2];
    let (h, tabs, _server) = example_squares(cx, &paths).await;
    let [one, two] = tabs[..] else { panic!() };
    let followed = |h: &Harness, cx: &mut TestAppContext, tab| {
        let text = text(h, cx, tab, "followed");
        let digits = text.trim_matches(|c: char| !c.is_ascii_digit());
        digits.parse::<u32>().unwrap()
    };
    let due = |w: &BrowserWindow, tab| w.tabs().tab(tab).unwrap().next_due();
    for tab in [one, two] {
        click(&h, cx, tab, "follow");
        h.until(cx, "it follows", |w, _| {
            text_in(w, tab, "follow") == "Stop following it" && due(w, tab).is_some()
        })
        .await;
    }
    // Both count, and only one of them is active.
    async fn count(h: &Harness, cx: &mut TestAppContext, tab: TabKey, n: u32) {
        h.until(cx, "a second more", |w, _| {
            text_in(w, tab, "followed") == format!("Followed for {n} s.")
        })
        .await;
    }
    cx.executor().advance_clock(TICK);
    count(&h, cx, one, 1).await;
    count(&h, cx, two, 1).await;
    // In the bar it is not called, and the other goes on.
    stage(&h, cx, StageMove::DockToBar(two));
    let calls = |h: &Harness, cx: &mut TestAppContext, tab| {
        let page = h.update(cx, |w, _| w.tabs().tab(tab).unwrap().guest_page());
        page.unwrap().driver().calls()
    };
    let was = calls(&h, cx, two);
    cx.executor().advance_clock(TICK);
    count(&h, cx, one, 2).await;
    assert_eq!((followed(&h, cx, two), calls(&h, cx, two)), (1, was));
    // Nor is one behind another desk.
    stage(&h, cx, StageMove::AddDesk);
    let hidden = calls(&h, cx, one);
    cx.executor().advance_clock(TICK * 5);
    cx.run_until_parked();
    drawn(&h, cx);
    assert_eq!((followed(&h, cx, one), calls(&h, cx, one)), (2, hidden));
    // Once for all that passed, when each is on screen again.
    stage(&h, cx, StageMove::SwitchDesk(0));
    count(&h, cx, one, 3).await;
    assert_eq!(calls(&h, cx, one), hidden + 1);
    assert_eq!(calls(&h, cx, two), was);
    stage(&h, cx, StageMove::Spread);
    count(&h, cx, two, 2).await;
    assert_eq!(calls(&h, cx, two), was + 1);
}

#[gpui_kit::test]
async fn a_press_makes_its_square_the_active_one_and_does_what_it_is_on(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/layers"; 2]).await;
    let [one, two] = tabs[..] else { panic!() };
    // A button: the press counts, and its square is active.
    click(&h, cx, one, "inc");
    assert_eq!(active(&h, cx), one);
    h.until(cx, "the count", |w, _| text_in(w, one, "n") == "1")
        .await;
    // The page's ground, with any button of the mouse.
    let ground = place(&h, cx, two, "root").bottom_left() + gpui_kit::point(px(20.), px(-20.));
    mouse(&h, cx, ground, MouseButton::Right, true);
    mouse(&h, cx, ground, MouseButton::Right, false);
    assert_eq!(active(&h, cx), two);
    // The right one has a menu.
    h.press(cx, "escape", 1);
    // A document stops the press that it selects by.
    server.answer("/long", scripted::Answer::frames(&long_document("/long")));
    let article = beside(&h, cx, "/long").await;
    stage(&h, cx, StageMove::Focus(two));
    let words = in_square(&h, cx, article, |s, _| s.find("page").bounds()).center();
    press_at(&h, cx, words);
    assert_eq!(active(&h, cx), article);
    // The dialog of a square, what is behind it, a menu in it.
    click(&h, cx, one, "ask");
    assert_eq!(active(&h, cx), one);
    stage(&h, cx, StageMove::Focus(two));
    let backdrop = place(&h, cx, one, "inc").center();
    press_at(&h, cx, backdrop);
    assert_eq!(active(&h, cx), one);
    click(&h, cx, one, "ask");
    stage(&h, cx, StageMove::Focus(two));
    click(&h, cx, one, "more");
    assert_eq!(active(&h, cx), one);
    assert!(draws(&h, cx, one, "choices"), "the press opened its menu");
    assert_eq!(text(&h, cx, one, "n"), "1", "nothing behind it was pressed");
}

#[gpui_kit::test]
async fn a_press_in_one_square_closes_the_menu_of_another(cx: &mut TestAppContext) {
    let paths = ["/orders/1/shipping"; 2];
    let (h, tabs, _server) = example_squares(cx, &paths).await;
    let [one, two] = tabs[..] else { panic!() };
    click(&h, cx, one, "more");
    assert!(draws(&h, cx, one, "choices"));
    let title = place(&h, cx, two, "title").center();
    press_at(&h, cx, title);
    assert!(!draws(&h, cx, one, "choices"));
    assert_eq!(active(&h, cx), two);
    // One whose words lie over their page: a press on them is one on their square, and leaves them.
    click(&h, cx, one, "who");
    stage(&h, cx, StageMove::Focus(two));
    let words = place(&h, cx, one, "carrier");
    press_at(&h, cx, words.origin + gpui_kit::point(px(4.), px(4.)));
    assert_eq!(active(&h, cx), one);
    assert!(draws(&h, cx, one, "carrier"));
}

#[gpui_kit::test]
async fn a_press_in_a_dialog_closes_the_menu_open_in_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/layers"]).await;
    let tab = tabs[0];
    click(&h, cx, tab, "ask");
    click(&h, cx, tab, "more");
    assert!(draws(&h, cx, tab, "choices"));
    let title = place(&h, cx, tab, "title").center();
    press_at(&h, cx, title);
    assert!(!draws(&h, cx, tab, "choices"));
    assert!(draws(&h, cx, tab, "sheet"), "and leaves the dialog");
}

#[gpui_kit::test]
async fn a_link_in_a_menu_closes_the_menu_of_its_own_square(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/menu", "/counter"]).await;
    let [one, two] = tabs[..] else { panic!() };
    click(&h, cx, one, "more");
    assert!(draws(&h, cx, one, "choices"));
    let link = place(&h, cx, one, "on").center();
    click_while_active_goes_to(&h, cx, link, two);
    // The browser opens no such address, so the page stays.
    assert!(draws(&h, cx, one, "more") && !draws(&h, cx, one, "choices"));
}

#[gpui_kit::test]
async fn a_prompt_is_in_the_square_that_asked_and_its_answer_goes_there(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    fixture::serve(&server, "/p", "/clipboard", clipboard);
    go(&h, cx, "/p");
    h.ready(cx).await;
    let one = active(&h, cx);
    fixture::serve_page(&server, "/draft", "/draft", clipboard);
    let two = beside(&h, cx, "/draft").await;
    cx.simulate_window_resize(h.window, size(px(1600.), px(700.)));
    let label = |s: &mut ScopedWindow<'_>| s.find("prompt").label().map(str::to_owned);
    for tab in [one, two] {
        in_square(&h, cx, tab, |s, _| {
            let label = label(s).unwrap();
            assert_eq!(label, "app.test wants to read your clipboard");
            let (prompt, page) = (s.find("prompt").bounds(), s.find("page").bounds());
            assert!(prompt.bottom() <= page.top());
        });
    }
    // The answer is that of the square's own prompt, and the caret of the other stays.
    click(&h, cx, two, "draft");
    h.press(cx, "home", 1);
    h.press(cx, "right", 2);
    let field = field_with_focus(&h, cx);
    let caret = in_field(&h, cx, &field);
    assert_eq!(caret.2, 2..2);
    h.read_prompts(cx);
    let deny = in_square(&h, cx, one, |s, _| s.find("prompt-deny").bounds()).center();
    click_while_active_goes_to(&h, cx, deny, two);
    in_square(&h, cx, one, |s, _| assert!(s.try_find("prompt").is_none()));
    in_square(&h, cx, two, |s, _| assert!(s.try_find("prompt").is_some()));
    in_square(&h, cx, two, |s, cx| s.click("prompt-allow-page", cx));
    drawn(&h, cx);
    in_square(&h, cx, two, |s, _| {
        assert!(s.try_find("prompt").is_none());
        let stop = s.find("pill-0");
        assert!(stop.description().unwrap().contains("clipboard"));
    });
    in_square(&h, cx, one, |s, _| assert!(s.try_find("pill-0").is_none()));
    assert_eq!(in_field(&h, cx, &field), caret);
}

#[gpui_kit::test]
async fn one_square_is_the_window_below_the_bar(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/counter"]).await;
    for width in [1000., 700.] {
        cx.simulate_window_resize(h.window, size(px(width), px(700.)));
        cx.run_until_parked();
        drawn(&h, cx);
        h.frame(cx, |w, _| {
            let all = w.find("stage").bounds();
            let square = w.find(("square", tabs[0])).bounds();
            let page = w.find("page").bounds();
            assert_eq!(square, all, "no room is left about it, and no frame");
            assert_eq!(page.left(), all.left());
            assert_eq!(page.right(), all.right());
            assert_eq!(page.bottom(), all.bottom());
            assert!(pill(w, tabs[0]).bounds().bottom() <= all.top());
            assert!((f32::from(all.size.width) - width).abs() < 60., "{all:?}");
            assert!(boxes_at(w, square).is_empty(), "no border");
        });
    }
}

/// The borders drawn around exactly `bounds`.
fn boxes_at(w: &mut gpui_kit::Window, bounds: Bounds<Pixels>) -> Vec<gpui_kit::Quad> {
    let scale = w.scale_factor();
    let quads = w.painted_quads();
    let wide = |q: &gpui_kit::Quad| q.border_widths.top.0 > 0. && q.border_widths.left.0 > 0.;
    quads
        .into_iter()
        .filter(|q| q.bounds == bounds.scale(scale) && wide(q))
        .collect()
}
