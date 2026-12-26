//! The short ways of the keyboard through the window: a document that has it as soon as it is there, the
//! key that goes from part to part, the keys of the bar, and the way back to the page.

use gpui_kit::Focusable as _;
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _};
use rweb_browser::desks::DockEdge;
use rweb_browser::gpui::{ToggleMenu, ToggleShortcuts};
use rweb_webview::scripted::Call;

use super::bar::{ANSWERS, asked_in_a_corner};
use super::commands::{PLACES, Places, act, is_drawn};
use super::gestures::{finds, in_overlay, press_at_once, typing};
use super::web_views::{generation, html_squares, native};
use super::*;

/// The buttons of the browser's whose focus is not told: one that has it has a strong border.
const BUTTONS: [&str; 21] = [
    "back",
    "forward",
    "reload",
    "stop",
    "engine-badge",
    "url",
    "lock",
    "solo",
    "dock",
    "close",
    "strip-again",
    "devtools-close",
    "find-previous",
    "find-next",
    "find-close",
    "notice-dismiss",
    "pill-0",
    "new-tab",
    "mobile-mode",
    "spread",
    "menu-button",
];

/// Those over a page: at what is selected in it, and in the place of one.
const OVER_PAGE: [&str; 3] = ["offer-ask", "offer-search", "blank-compose"];

/// The ids around what has the focus, from the window's on: of a button of the browser's or of an element
/// of a page. `None` while nothing has it, or a document.
fn place_of_ring(h: &Harness, cx: &mut TestAppContext) -> Option<Vec<String>> {
    drawn(h, cx);
    h.frame(cx, |w, _| {
        let ids = |e: &ElementSnapshot| -> Vec<String> {
            e.path().iter().map(ToString::to_string).collect()
        };
        let mut has = None;
        for element in w.elements() {
            let ids = ids(&element);
            let id = ids.last().map(String::as_str).unwrap_or_default();
            let is_page = ids.iter().any(|id| id == "page");
            // The button on a pill never has it.
            if id.starts_with("pill-close") {
                continue;
            }
            let is_desk = id
                .strip_prefix("desk-")
                .is_some_and(|n| n.parse::<usize>().is_ok());
            let is_browsers = is_desk || BUTTONS.contains(&id);
            let here = if !is_page && is_browsers || OVER_PAGE.contains(&id) {
                let borders = boxes_at(w, element.bounds());
                let border = borders.iter().map(|q| q.border_color.a).fold(0., f32::max);
                border > 0.99
            } else {
                element.focused() == Some(true)
            };
            if here {
                has = Some(ids);
            }
        }
        has
    })
}

/// What has the focus once nothing moves any more: the id of it, or "document", "url-field", "find-field" or
/// "nothing".
pub(super) fn ring(h: &Harness, cx: &mut TestAppContext) -> String {
    rest(h, cx);
    let view = h.view.clone();
    let in_document = h.frame(cx, |w, cx| {
        let browser = view.read(cx);
        browser.tabs().ids().any(|tab| {
            let document = browser.document_of(tab);
            document.is_some_and(|d| d.focus_handle(cx).is_focused(w))
        })
    });
    if in_document {
        return "document".to_owned();
    }
    let Some(ids) = place_of_ring(h, cx) else {
        return "nothing".to_owned();
    };
    let last = ids.last().cloned().unwrap_or_default();
    let is_in = |id: &str| last != id && ids.iter().any(|i| i == id);
    if is_in("url-editing") {
        return "url-field".to_owned();
    }
    if is_in("find-bar") && !last.starts_with("find-") {
        return "find-field".to_owned();
    }
    // What is inside of a field has the same focus.
    let inside = |id: &String| id.contains("input") || id.starts_with("view-");
    ids.into_iter().rfind(|id| !inside(id)).unwrap_or_default()
}

/// Where the ring is after each of `keys`.
pub(super) fn rings<const N: usize>(
    h: &Harness,
    cx: &mut TestAppContext,
    keys: [&str; N],
) -> [String; N] {
    keys.map(|key| {
        h.press(cx, key, 1);
        ring(h, cx)
    })
}

pub(super) fn pill_id(tab: TabKey) -> String {
    ElementId::from(("pill", tab)).to_string()
}

pub(super) fn desk_id(desk: usize) -> String {
    ElementId::from(("desk", desk)).to_string()
}

/// Goes to the pill of `tab` with the keyboard: to the bar, and along it.
pub(super) fn ring_on_pill(h: &Harness, cx: &mut TestAppContext, tab: TabKey) {
    for _ in 0..5 {
        if ring(h, cx).starts_with("pill-") {
            break;
        }
        h.press(cx, "f6", 1);
    }
    along_to(h, cx, &pill_id(tab));
}

/// Goes to desk `desk` in the same way.
pub(super) fn ring_on_desk(h: &Harness, cx: &mut TestAppContext, desk: usize) {
    let tab = active(h, cx);
    ring_on_pill(h, cx, tab);
    h.press(cx, "shift-tab", 1);
    along_to(h, cx, &desk_id(desk));
}

fn along_to(h: &Harness, cx: &mut TestAppContext, id: &str) {
    for _ in 0..40 {
        if ring(h, cx) == id {
            return;
        }
        h.press(cx, "right", 1);
    }
    panic!("the arrow does not come to {id}, it is at {}", ring(h, cx));
}

pub(super) fn serve_long(server: &scripted::Server, path: &str) {
    server.answer(path, scripted::Answer::frames(&long_document(path)));
}

/// How far the document of the active square is scrolled, in pixels.
pub(super) fn read_to(h: &Harness, cx: &mut TestAppContext) -> i64 {
    drawn(h, cx);
    h.update(cx, |w, cx| {
        let document = w.document_view().expect("a document").read(cx);
        document.flow().scroll_offset().floor_px()
    })
}

/// The path of the page of the active square.
fn path(h: &Harness, cx: &mut TestAppContext) -> String {
    let path = h.update(cx, |w, _| w.active().address().map(|a| a.path.clone()));
    path.unwrap_or_default()
}

fn asks() -> CapabilityMask {
    CapabilityMask::EMPTY.with(Capability::ClipboardRead)
}

// --- A document ----------------------------------------------------------------------------------

#[gpui_kit::test]
async fn a_document_scrolls_with_the_keyboard_as_soon_as_it_is_there(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let scrolls = |h: &Harness, cx: &mut TestAppContext, what: &str| {
        for key in ["pagedown", "space", "down"] {
            let was = read_to(h, cx);
            h.press(cx, key, 1);
            assert!(read_to(h, cx) > was, "{what}: {key}");
        }
        h.press(cx, "home", 1);
    };
    // At the start.
    serve_long(&server, "/long");
    go(&h, cx, "/long");
    h.ready(cx).await;
    scrolls(&h, cx, "at the start");
    // An address that is typed, in this tab and in a new one.
    for (keys, address, to) in [
        ("secondary-l", "localhost:4000/longer", "/longer"),
        ("secondary-t", "localhost:4000/longest", "/longest"),
    ] {
        let page = scripted::Answer::frames(&long_document(to));
        server.answer_url(&format!("http://{address}"), page);
        h.press(cx, keys, 1);
        h.press(cx, "secondary-a", 1);
        h.types(cx, address);
        h.press(cx, "enter", 1);
        h.ready(cx).await;
        assert_eq!(path(&h, cx), to);
        scrolls(&h, cx, to);
    }
    // One that is given up.
    h.press(cx, "secondary-l", 1);
    h.press(cx, "escape", 1);
    scrolls(&h, cx, "after an address");
    // All of it is selected, and Escape clears that and does nothing else.
    let selected = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, cx| {
            w.document_view().unwrap().read(cx).selected_text()
        })
    };
    h.press(cx, "pagedown", 1);
    let was = read_to(&h, cx);
    h.press(cx, "secondary-a", 1);
    assert!(selected(&h, cx).contains("number 299"));
    h.press(cx, "escape", 1);
    assert_eq!(selected(&h, cx), "");
    assert_eq!((read_to(&h, cx), ring(&h, cx).as_str()), (was, "document"));
    // One that comes back with its square, or whose square is the active one by a key.
    let tab = active(&h, cx);
    fixture::serve(&server, "/draft", "/draft", CapabilityMask::EMPTY);
    stage(&h, cx, StageMove::Solo(tab));
    beside(&h, cx, "/draft").await;
    h.press(cx, "secondary-alt-left", 1);
    assert_eq!(active(&h, cx), tab);
    scrolls(&h, cx, "in another square");
}

#[gpui_kit::test]
async fn a_document_that_comes_late_takes_the_focus_from_nothing(cx: &mut TestAppContext) {
    /// Where the focus is while it loads, and once it is there.
    type Case = (
        &'static str,
        fn(&Harness, &mut TestAppContext),
        &'static str,
    );
    let cases: [Case; 7] = [
        ("nothing", |_, _| (), "document"),
        (
            "its address",
            |h, cx| h.press(cx, "secondary-l", 1),
            "url-field",
        ),
        (
            "the find field",
            |h, cx| h.press(cx, "secondary-f", 1),
            "find-field",
        ),
        ("a button", |h, cx| h.press(cx, "f6", 1), "url"),
        (
            "a menu of the browser's",
            |h, cx| {
                act(h, cx, Box::new(ToggleMenu));
                h.press(cx, "down", 1);
            },
            "command-",
        ),
        (
            "a field of the other page",
            |h, cx| {
                h.press(cx, "secondary-alt-left", 1);
                h.press(cx, "tab", 1);
            },
            "draft",
        ),
        (
            "what is dragged",
            |h, cx| {
                let tab = active(h, cx);
                let from = in_square(h, cx, tab, |s, _| s.find("handle").bounds()).center();
                mouse(h, cx, from, MouseButton::Left, true);
                h.frame(cx, |w, cx| {
                    let to = MouseMoveEvent {
                        position: from + gpui_kit::point(px(0.), px(200.)),
                        pressed_button: Some(MouseButton::Left),
                        ..Default::default()
                    };
                    w.dispatch_event(to.to_platform_input(), cx);
                });
            },
            "square",
        ),
    ];
    for (what, goes, has) in cases {
        let server = scripted::Server::default();
        let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
        let [form, late] = tabs[..] else { panic!() };
        let (answer, body) = scripted::Answer::fed();
        server.answer("/long", answer);
        go(&h, cx, "/long");
        assert_eq!(ring(&h, cx), format!("square-{late}"), "nothing has it");
        goes(&h, cx);
        body.push(&long_document("/long"));
        body.close();
        h.until(cx, "the load", |w, _| {
            let tab = w.tabs().tab(late).unwrap();
            matches!(tab.load_state(), LoadState::Ready { .. })
        })
        .await;
        let now = ring(&h, cx);
        assert!(now.starts_with(has), "{what}: {now}");
        // Once that is over the document has it.
        h.press(cx, "escape", 1);
        stage(&h, cx, StageMove::Focus(late));
        h.press(cx, "escape", 1);
        assert_eq!(ring(&h, cx), "document", "{what}");
        assert_eq!(text(&h, cx, form, "held"), "first");
    }
}

#[gpui_kit::test]
async fn a_page_in_the_place_of_a_document_has_the_keys(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    serve_long(&server, "/long");
    go(&h, cx, "/long");
    h.ready(cx).await;
    assert_eq!(ring(&h, cx), "document");
    // In no frame has something the focus that is not drawn: no key would do anything then.
    let lost = Rc::new(Cell::new(false));
    let (view, is_lost) = (h.view.clone(), lost.clone());
    let _heard = h.frame(cx, |w, cx| {
        view.update(cx, |_, cx| {
            cx.on_focus_lost(w, move |_, _, _| is_lost.set(true))
        })
    });
    fixture::serve(&server, "/keys", "/keys", CapabilityMask::EMPTY);
    // In its place, and as the first page of a tab.
    for first in [false, true] {
        if first {
            stage(&h, cx, StageMove::Open { beside: None });
            fixture::serve_page(&server, "/keys", "/keys", CapabilityMask::EMPTY);
        }
        go(&h, cx, "/keys");
        h.ready(cx).await;
        let tab = active(&h, cx);
        h.press(cx, "b", 1);
        h.until(cx, "its own key", |w, _| text_in(w, tab, "told") == "box ")
            .await;
        assert!(!lost.get(), "first: {first}");
    }
}

#[gpui_kit::test]
async fn tab_goes_from_a_document_to_what_comes_after_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall"]).await;
    let one = tabs[0];
    serve_long(&server, "/long");
    let article = beside(&h, cx, "/long").await;
    fixture::serve_page(&server, "/draft", "/draft", CapabilityMask::EMPTY);
    let form = beside(&h, cx, "/draft").await;
    stage(&h, cx, StageMove::Focus(article));
    // Into the next square, and back to it: it is a stop of Tab, for its links are.
    assert_eq!(rings(&h, cx, ["tab"]), ["draft"]);
    assert_eq!(active(&h, cx), form);
    assert_eq!(rings(&h, cx, ["shift-tab"]), ["document"]);
    assert_eq!(active(&h, cx), article);
    h.press(cx, "shift-tab", 1);
    assert_eq!(active(&h, cx), one);
    // Alone, to what is the browser's.
    stage(&h, cx, StageMove::Solo(article));
    assert_eq!(ring(&h, cx), "document");
    assert_eq!(rings(&h, cx, ["tab"]), [desk_id(0)]);
}

#[gpui_kit::test]
async fn a_document_leaves_the_keyboard_to_a_web_view(cx: &mut TestAppContext) {
    // One of which the window knows no square.
    let (other, views) = html_squares(cx).await;
    let of_another = generation(&other, cx, views[1].0);
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/draft"]).await;
    let web = native(&h, cx);
    web.generation.set(of_another);
    serve_long(&server, "/long");
    go(&h, cx, "/long");
    h.ready(cx).await;
    assert_eq!(ring(&h, cx), "nothing");
    web.generation.set(None);
    assert_eq!(ring(&h, cx), "document");
}

// --- Where the ring is ---------------------------------------------------------------------------

#[gpui_kit::test]
async fn a_command_is_for_the_square_whose_button_has_the_keyboard(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    fixture::serve(&server, "/draft", "/draft", asks());
    go(&h, cx, "/draft");
    h.ready(cx).await;
    let one = active(&h, cx);
    fixture::serve_page(&server, "/tall", "/tall", asks());
    let two = beside(&h, cx, "/tall").await;
    // Whether something of the browser's in the square of `tab` has it.
    let has = |h: &Harness, cx: &mut TestAppContext, tab: TabKey| {
        let square = ElementId::from(("square", tab)).to_string();
        let ids = place_of_ring(h, cx).unwrap_or_default();
        ids.contains(&square) && !ids.contains(&"page".to_owned())
    };
    // Tab goes through what is in the squares: the one it is in is the active one, and it stays on what it
    // came to.
    let mut seen = [Vec::new(), Vec::new()];
    for _ in 0..40 {
        h.press(cx, "tab", 1);
        let at = ring(&h, cx);
        for (n, tab) in [one, two].into_iter().enumerate() {
            if has(&h, cx, tab) {
                assert_eq!(active(&h, cx), tab, "{at}");
                seen[n].push(at.clone());
            }
        }
    }
    for seen in &seen {
        for id in ["reload", "engine-badge", "url", "lock", "dock"]
            .into_iter()
            .chain(ANSWERS)
        {
            assert!(seen.iter().any(|at| at == id), "{id} in {seen:?}");
        }
    }
    // So a command is for that square: with nothing between Tab and its key.
    for (tab, other) in [(one, two), (two, one)] {
        stage(&h, cx, StageMove::Focus(other));
        for _ in 0..40 {
            if has(&h, cx, tab) {
                break;
            }
            h.press(cx, "tab", 1);
        }
        press_at_once(&h, cx, "secondary-d");
        drawn(&h, cx);
        let on_screen = h.update(cx, |w, _| w.tabs().desks().on_screen());
        assert_eq!(on_screen, [other]);
        stage(&h, cx, StageMove::Spread);
    }
}

// --- From part to part ---------------------------------------------------------------------------

#[gpui_kit::test]
async fn a_key_goes_round_the_parts_of_the_window(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall"]).await;
    let form = {
        fixture::serve_page(&server, "/draft", "/draft", asks());
        beside(&h, cx, "/draft").await
    };
    click(&h, cx, form, "draft");
    let field = field_with_focus(&h, cx);
    let pill = pill_id(form);
    let edges = [
        DockEdge::Top,
        DockEdge::Left,
        DockEdge::Bottom,
        DockEdge::Right,
    ];
    for edge in edges {
        stage(&h, cx, StageMove::SetDockEdge(edge));
        // There, and back.
        let round = ["prompt-deny", "url", &pill, "draft", "prompt-deny"];
        assert_eq!(rings(&h, cx, ["f6"; 5]), round, "{edge:?}");
        let round = ["draft", pill.as_str(), "url", "prompt-deny", "draft"];
        assert_eq!(rings(&h, cx, ["shift-f6"; 5]), round, "{edge:?}");
        assert_eq!(field_with_focus(&h, cx), field);
        assert_eq!(active(&h, cx), form);
    }
    // Find is one more while it is open, above the headers.
    h.press(cx, "secondary-f", 1);
    let round = [&pill, "draft", "prompt-deny", "url", "find-field"];
    for edge in edges {
        stage(&h, cx, StageMove::SetDockEdge(edge));
        assert_eq!(rings(&h, cx, ["f6"; 5]), round, "{edge:?}");
        let back = ["url", "prompt-deny", "draft", &pill, "find-field"];
        assert_eq!(rings(&h, cx, ["shift-f6"; 5]), back, "{edge:?}");
        // It goes up the window, from the page on.
        let of_square = in_square(&h, cx, form, |s, _| {
            ["draft", "prompt-deny", "url"].map(|id| s.find(id).bounds().center().y)
        });
        let find = h.frame(cx, |w, _| w.find("find-field").bounds().center().y);
        let up = [of_square[0], of_square[1], of_square[2], find];
        assert!(up.is_sorted_by(|a, b| a > b), "{up:?}");
    }
    // From what is beside those it goes on as from them.
    for (keys, on, back) in [
        (&["tab"][..], &*pill, "url"),
        (&["f6", "tab"], "draft", "find-field"),
        (&["f6", "f6", "f6", "tab"], "url", "draft"),
        (
            &["f6", "f6", "f6", "f6", "tab"],
            "find-field",
            "prompt-deny",
        ),
    ] {
        for (key, to) in [("f6", on), ("shift-f6", back)] {
            for key in keys {
                h.press(cx, key, 1);
            }
            assert!(!round.contains(&ring(&h, cx).as_str()), "{keys:?}");
            h.press(cx, key, 1);
            assert_eq!(ring(&h, cx), to, "{keys:?} {key}");
            while ring(&h, cx) != "find-field" {
                h.press(cx, "f6", 1);
            }
        }
    }
    h.press(cx, "escape", 1);
    // An address that is typed is where the address is, and is typed no more once the page has the keyboard.
    h.press(cx, "secondary-l", 1);
    h.types(cx, "x");
    assert_eq!(rings(&h, cx, ["f6", "shift-f6"]), [&pill, "url-field"]);
    assert!(typing(&h, cx, form));
    assert_eq!(rings(&h, cx, ["f6", "f6"]), [&pill, "draft"]);
    assert!(!typing(&h, cx, form));
    // With nothing on the stage there is the bar.
    stage(&h, cx, StageMove::DockToBar(form));
    stage(&h, cx, StageMove::DockToBar(tabs[0]));
    let only = pill_id(active(&h, cx));
    let only = only.as_str();
    assert_eq!(rings(&h, cx, ["f6", "f6", "shift-f6"]), [only; 3]);
}

#[gpui_kit::test]
async fn that_key_leaves_whatever_has_the_focus(cx: &mut TestAppContext) {
    let places = Places::new(cx).await;
    let h = &places.h;
    for place in PLACES {
        let (what, _, _) = place;
        for (key, overlay) in [
            ("f6", false),
            ("shift-f6", false),
            ("f6", true),
            ("shift-f6", true),
        ] {
            let tab = places.go(cx, place);
            let pill = pill_id(tab);
            let to = match (what, key) {
                ("find" | "an address", "f6") => &pill,
                ("find", _) => "url",
                ("an address", _) => "draft",
                (_, "f6") => "url",
                _ => &pill,
            };
            // Under an overlay it closes that, as a command does, and goes on from where the focus was.
            if overlay {
                act(h, cx, Box::new(ToggleShortcuts));
                assert!(in_overlay(h, cx));
            }
            h.press(cx, key, 1);
            assert!(!in_overlay(h, cx), "{what}");
            assert_eq!(ring(h, cx), to, "{what}: {key}, {overlay}");
            assert_eq!(active(h, cx), tab, "{what}");
            // Back to the page, and out of what is open beside it.
            let open = what == "find" || what == "an address";
            h.press(cx, "escape", if open { 3 } else { 1 });
        }
    }
    let nothing = text(h, cx, places.tabs[0], "held");
    assert_eq!(nothing, "first");
}

/// There is no page in an empty tab: its address is asked for in the place of one.
#[gpui_kit::test]
async fn that_key_goes_round_an_empty_tab_too(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/tall"]).await;
    stage(&h, cx, StageMove::Open { beside: None });
    assert_eq!(ring(&h, cx), "url-field");
    let pill = pill_id(active(&h, cx));
    for key in ["f6", "shift-f6"] {
        let round = [&*pill, "url-field", &*pill, "url-field"];
        assert_eq!(rings(&h, cx, [key; 4]), round, "{key}");
    }
    // From a button beside it as well.
    for key in ["f6", "shift-f6"] {
        assert_eq!(rings(&h, cx, ["tab", key]), ["lock", &*pill], "{key}");
        h.press(cx, "f6", 1);
    }
    h.press(cx, "secondary-f", 1);
    let round = [&*pill, "url-field", "find-field"];
    assert_eq!(rings(&h, cx, ["f6"; 3]), round);
    let back = ["url-field", &*pill, "find-field"];
    assert_eq!(rings(&h, cx, ["shift-f6"; 3]), back);
    // What is typed there stays so, wherever the user comes back from.
    h.press(cx, "shift-f6", 1);
    h.types(cx, "exam");
    for keys in [
        ["f6", "shift-f6"],
        ["shift-f6", "f6"],
        ["secondary-f", "shift-f6"],
    ] {
        assert_eq!(rings(&h, cx, keys)[1], "url-field", "{keys:?}");
        let typed = h.update(cx, |w, _| w.active().typing().text().map(str::to_owned));
        assert_eq!(typed.as_deref(), Some("exam"), "{keys:?}");
    }
}

// --- The way back --------------------------------------------------------------------------------

#[gpui_kit::test]
async fn escape_on_a_button_gives_the_page_the_keyboard_back(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/tall"]).await;
    fixture::serve_page(&server, "/draft", "/draft", asks());
    let form = beside(&h, cx, "/draft").await;
    click(&h, cx, form, "draft");
    let field = field_with_focus(&h, cx);
    // On the way round, on the button after each stop, and on a desk.
    for keys in [
        &["f6"][..],
        &["f6", "tab"],
        &["f6", "f6"],
        &["f6", "f6", "tab"],
        &["f6", "f6", "f6"],
        &["f6", "f6", "f6", "right"],
        &["f6", "f6", "f6", "tab"],
        &["f6", "f6", "f6", "shift-tab"],
    ] {
        for key in keys {
            h.press(cx, key, 1);
        }
        let from = ring(&h, cx);
        assert_ne!(from, "draft");
        h.press(cx, "escape", 1);
        assert_eq!(field_with_focus(&h, cx), field, "from {from}");
        assert!(is_drawn(&h, cx, "prompt"), "nothing was answered on {from}");
        assert_eq!(active(&h, cx), form, "from {from}");
    }
    // After what is open.
    h.press(cx, "secondary-f", 1);
    h.press(cx, "shift-f6", 1);
    h.press(cx, "escape", 1);
    assert_eq!((finds(&h, cx), ring(&h, cx).as_str()), (false, "url"));
    h.press(cx, "secondary-l", 1);
    h.press(cx, "tab", 1);
    let button = ring(&h, cx);
    h.press(cx, "escape", 1);
    assert_eq!((typing(&h, cx, form), ring(&h, cx)), (false, button));
    h.press(cx, "escape", 1);
    assert_eq!(field_with_focus(&h, cx), field);
    // A button beside the field of find goes with it.
    for key in ["escape", "enter"] {
        h.press(cx, "secondary-f", 1);
        h.press(cx, "tab", 1);
        assert_eq!(ring(&h, cx), "find-close");
        h.press(cx, key, 1);
        assert!(!finds(&h, cx));
        assert_eq!(field_with_focus(&h, cx), field, "{key}");
    }
    // With nothing on the stage nothing has it.
    for tab in h.update(cx, |w, _| w.tabs().desks().on_screen()) {
        stage(&h, cx, StageMove::DockToBar(tab));
    }
    h.press(cx, "f6", 1);
    assert!(ring(&h, cx).starts_with("pill-"));
    h.press(cx, "escape", 1);
    assert_eq!(ring(&h, cx), "nothing");
}

#[gpui_kit::test]
async fn a_web_view_has_the_keyboard_when_the_page_gets_it(cx: &mut TestAppContext) {
    let (h, views) = html_squares(cx).await;
    let native = native(&h, cx);
    let [(one, first), (two, second)] = &views;
    let (of_first, of_second) = (generation(&h, cx, *one), generation(&h, cx, *two));
    for (keys, back) in [
        ("f6", "escape"),
        ("f6", "shift-f6"),
        ("shift-f6", "f6"),
        ("shift-f6", "escape"),
    ] {
        native.generation.set(of_second);
        h.press(cx, keys, 1);
        assert_eq!(native.generation.get(), None, "{keys}");
        assert_ne!(ring(&h, cx), "nothing", "{keys}");
        second.take_calls();
        h.press(cx, back, 1);
        assert!(second.take_calls().contains(&Call::Focus), "{keys}, {back}");
        assert!(!first.take_calls().contains(&Call::Focus));
        assert_eq!(active(&h, cx), *two);
    }
    // From an overlay it goes on too, and the web view has it no more.
    native.generation.set(of_second);
    h.press(cx, "secondary-?", 1);
    second.take_calls();
    assert_eq!(rings(&h, cx, ["f6"]), ["url"]);
    assert!(!in_overlay(&h, cx) && !second.take_calls().contains(&Call::Focus));

    // The user clicked in it, which the window is not told of: it goes on from there, whatever field of the
    // window's had the focus, and in the square of that web view.
    h.press(cx, "secondary-l", 1);
    native.generation.set(of_second);
    assert_eq!(rings(&h, cx, ["f6"]), ["url-field"]);
    native.generation.set(of_first);
    assert_eq!(rings(&h, cx, ["f6"]), ["url"]);
    assert_eq!(active(&h, cx), *one);
}

// --- What a page asks for ------------------------------------------------------------------------

#[gpui_kit::test]
async fn tab_goes_to_a_prompt_only_while_nothing_has_the_focus(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    // Where Tab goes from each of the controls of the page, with a prompt and with none.
    let mut ways = Vec::new();
    for mask in [CapabilityMask::EMPTY, asks()] {
        fixture::serve(&server, "/tall", "/tall", mask);
        go(&h, cx, "/tall");
        h.ready(cx).await;
        let tab = active(&h, cx);
        assert_eq!(is_drawn(&h, cx, "prompt"), mask == asks());
        // The last one goes down the page.
        let steps = [("first", "tab"), ("field", "shift-tab"), ("field", "tab")];
        let way = steps.map(|(id, key)| {
            click(&h, cx, tab, id);
            h.press(cx, key, 1);
            ring(&h, cx)
        });
        ways.push(way);
    }
    assert_eq!(ways, [["field", "first", "middle"]; 2]);

    // While nothing has the focus it goes there, once for each question.
    for _ in 0..2 {
        fixture::serve_page(&server, "/tall", "/tall", asks());
        go(&h, cx, "/tall");
        h.ready(cx).await;
        assert_eq!(
            rings(&h, cx, ["tab", "tab", "escape"])[..2],
            ["prompt-deny", "prompt-allow-page"]
        );
        assert_eq!(rings(&h, cx, ["tab"]), ["first"]);
        assert!(is_drawn(&h, cx, "prompt"));
    }
}

#[gpui_kit::test]
async fn shift_and_tab_go_to_what_is_last_in_the_window_and_not_to_deny(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    fixture::serve(&server, "/tall", "/tall", asks());
    go(&h, cx, "/tall");
    h.ready(cx).await;
    assert_eq!(ring(&h, cx), "nothing");
    assert_eq!(rings(&h, cx, ["shift-tab"]), [ANSWERS[2]]);
}

// --- The bar -------------------------------------------------------------------------------------

#[gpui_kit::test]
async fn the_desks_are_one_stop_and_the_tabs_another(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall", "/counter"]).await;
    let [one, two, three] = tabs[..] else {
        panic!()
    };
    let (pills, desks) = ([one, two, three].map(pill_id), [0, 1, 2].map(desk_id));
    let [a, b, c] = pills.each_ref().map(String::as_str);
    let [first, second, third] = desks.each_ref().map(String::as_str);
    // The active ones.
    stage(&h, cx, StageMove::Focus(two));
    while !ring(&h, cx).starts_with("desk-") {
        h.press(cx, "tab", 1);
    }
    assert_eq!(ring(&h, cx), first);
    h.press(cx, "tab", 1);
    let of_active = pill_id(active(&h, cx));
    assert_eq!(ring(&h, cx), of_active);
    for edge in [DockEdge::Top, DockEdge::Right] {
        stage(&h, cx, StageMove::SetDockEdge(edge));
        stage(&h, cx, StageMove::Solo(one));
        stage(
            &h,
            cx,
            StageMove::PullToStage {
                tab: two,
                drop: None,
                ratio: None,
            },
        );
        ring_on_pill(&h, cx, two);
        // Both pairs of arrows, round at the ends.
        for [back, on] in [["left", "right"], ["up", "down"]] {
            let went = rings(&h, cx, [on, on, on, back, back, back]);
            assert_eq!(went, [c, a, b, a, c, b], "{edge:?}");
        }
        let went = rings(&h, cx, ["end", "home", "end"]);
        assert_eq!(went, [c, a, c]);
        // Nothing else happens of that: no tab is shown, and no page scrolls.
        assert_eq!(active(&h, cx), two);
        // With a modifier they are other keys.
        assert_eq!(rings(&h, cx, ["shift-home", "secondary-right"]), [c, c]);
        // One step of Tab is past them, and one back is at the active one again.
        assert_eq!(rings(&h, cx, ["tab", "shift-tab"]), ["new-tab", b]);
        assert_eq!(rings(&h, cx, ["shift-tab", "tab"]), [first, b]);
        h.press(cx, "shift-tab", 1);
        assert_eq!(
            rings(&h, cx, ["down", "right", "right", "left", "up"]),
            [second, third, first, third, second]
        );
        assert_eq!(
            rings(&h, cx, ["end", "home", "right"]),
            [third, first, second]
        );
        assert_eq!(rings(&h, cx, ["tab", "shift-tab"]), [b, first]);
        assert_eq!(h.update(cx, |w, _| w.tabs().desks().current_index()), 0);
        // The way round goes to the active tab.
        while ring(&h, cx) != b {
            h.press(cx, "f6", 1);
            assert_ne!(ring(&h, cx), c);
        }
        // Not where it was before.
        h.press(cx, "home", 1);
        ring_on_desk(&h, cx, 0);
        h.press(cx, "escape", 1);
    }
}

/// Whatever became of the tab that the keyboard was on last.
#[gpui_kit::test]
async fn the_active_tab_is_a_stop_once_the_one_with_the_keyboard_is_gone(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall", "/counter"]).await;
    let [one, two, three] = tabs[..] else {
        panic!()
    };
    let moves = StageMove::MoveToDesk { tab: one, desk: 1 };
    for (tab, goes) in [(one, moves), (two, StageMove::Close(two))] {
        ring_on_pill(&h, cx, tab);
        stage(&h, cx, goes);
        assert_eq!(active(&h, cx), three);
        // All the way round.
        let mut stops = Vec::new();
        while stops.iter().filter(|at| *at == "new-tab").count() < 2 {
            h.press(cx, "tab", 1);
            stops.push(ring(&h, cx));
            assert!(stops.len() < 80, "{stops:?}");
        }
        stops.retain(|at| at.starts_with("pill-"));
        stops.dedup();
        assert_eq!(stops, [pill_id(three)]);
    }
}

#[gpui_kit::test]
async fn the_keys_of_a_tab_show_it_and_close_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let paths = ["/draft", "/tall", "/counter", "/layers"];
    let (h, tabs) = squares(cx, &server, &paths).await;
    let [one, two, three, four] = tabs[..] else {
        panic!()
    };
    let on_screen =
        |h: &Harness, cx: &mut TestAppContext| h.update(cx, |w, _| w.tabs().desks().on_screen());
    let open = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, _| {
            w.tabs().desks().current().tabs().collect::<Vec<_>>()
        })
    };
    stage(&h, cx, StageMove::Solo(one));
    // In the place of the active one, or beside it; and the page has the keyboard then.
    ring_on_pill(&h, cx, two);
    h.press(cx, "enter", 1);
    assert_eq!((on_screen(&h, cx), active(&h, cx)), (vec![two], two));
    assert!(!ring(&h, cx).starts_with("pill"));
    ring_on_pill(&h, cx, three);
    h.press(cx, "secondary-enter", 1);
    assert_eq!(
        (on_screen(&h, cx), active(&h, cx)),
        (vec![two, three], three)
    );
    assert!(!ring(&h, cx).starts_with("pill"));
    // Desks come to the front.
    ring_on_desk(&h, cx, 1);
    h.press(cx, "enter", 1);
    assert_eq!(h.update(cx, |w, _| w.tabs().desks().current_index()), 1);
    h.press(cx, "secondary-1", 1);

    // Delete closes the tab with the ring, which goes to the next one; and to the one before the last.
    ring_on_pill(&h, cx, one);
    h.press(cx, "delete", 1);
    assert_eq!(open(&h, cx), [two, three, four]);
    assert_eq!(
        (on_screen(&h, cx), active(&h, cx)),
        (vec![two, three], three)
    );
    assert_eq!(ring(&h, cx), pill_id(two));
    // Also when that is a square, or the only one, and another page comes on the stage.
    h.press(cx, "right", 1);
    press_at_once(&h, cx, "delete");
    press_at_once(&h, cx, "delete");
    assert_eq!(open(&h, cx), [two]);
    assert_eq!(ring(&h, cx), pill_id(two));
    h.press(cx, "delete", 1);
    let left = open(&h, cx);
    assert!(left.len() == 1 && left[0] != two);
    // The user is asked what is to be there now, and if they do not say, its address is there to be typed.
    leave_composer(&h, cx);
    assert_eq!(ring(&h, cx), "url-field");
    h.press(cx, "escape", 1);
    ring_on_pill(&h, cx, left[0]);
    // With a modifier it is another key.
    h.press(cx, "shift-delete", 1);
    h.press(cx, "secondary-right", 1);
    assert_eq!(open(&h, cx), left);
}

/// Where a platform says of no repetition that it is one, too: there no release comes before it.
#[gpui_kit::test]
async fn delete_held_down_on_a_tab_closes_that_one_alone(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let paths = ["/draft", "/tall", "/counter", "/keys"];
    let (h, tabs) = squares(cx, &server, &paths).await;
    ring_on_pill(&h, cx, tabs[0]);
    for left in [&tabs[1..], &tabs[2..]] {
        for n in 0..6 {
            let is_held = cfg!(target_os = "macos") && n > 0;
            h.frame(cx, |w, cx| w.key_down("delete", is_held, cx));
            drawn(&h, cx);
        }
        let open = h.update(cx, |w, _| {
            let desk = w.tabs().desks().current();
            desk.tabs().collect::<Vec<_>>()
        });
        assert_eq!(open, left);
        assert_eq!(ring(&h, cx), pill_id(left[0]));
        // Another press closes the next one.
        h.frame(cx, |w, cx| w.key_up("delete", cx));
    }
}

// --- Beside a field ------------------------------------------------------------------------------

#[gpui_kit::test]
async fn tab_goes_from_a_field_of_the_browser_s_to_the_buttons_beside_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let [one, two] = tabs[..] else { panic!() };
    for (tab, first) in [(one, "first"), (two, "draft")] {
        stage(&h, cx, StageMove::Focus(tab));
        h.press(cx, "secondary-l", 1);
        h.types(cx, "x");
        let field = field_with_focus(&h, cx);
        assert_eq!(
            rings(&h, cx, ["tab", "tab", "tab"]),
            ["lock", "solo", "dock"]
        );
        // It is typed meanwhile, and the user can go back to it.
        assert!(typing(&h, cx, tab));
        h.press(cx, "shift-tab", 3);
        assert_eq!(field_with_focus(&h, cx), field);
        assert!(in_field(&h, cx, &field).0.ends_with('x'));
        // Those before it: there is nowhere to go back to, nor forward.
        let before = rings(&h, cx, ["shift-tab"; 2]);
        assert_eq!(before, ["engine-badge", "reload"]);
        h.press(cx, "tab", 2);
        // After them comes its own page, and it is typed no more.
        assert_eq!(rings(&h, cx, ["tab"; 5])[3..], ["close", first]);
        assert!(!typing(&h, cx, tab));

        stage(&h, cx, StageMove::Focus(tab));
        // After the row of find come the squares, from the first one on.
        h.press(cx, "secondary-f", 1);
        h.types(cx, "first");
        assert_eq!(
            rings(&h, cx, ["tab"; 4]),
            ["find-previous", "find-next", "find-close", "first"]
        );
        h.press(cx, "escape", 1);
        // Without a hit the two that go to one are no stops.
        stage(&h, cx, StageMove::Focus(tab));
        h.press(cx, "secondary-f", 1);
        h.types(cx, "nowhere");
        assert_eq!(rings(&h, cx, ["tab"; 2]), ["find-close", "first"]);
        h.press(cx, "escape", 1);
    }
}

/// Find is no part of the window while a prompt has the room of its row: F6 goes past it both ways.
#[gpui_kit::test]
async fn a_key_goes_round_past_find_while_it_has_no_row(cx: &mut TestAppContext) {
    let (h, tabs) = asked_in_a_corner(cx, &[Capability::ClipboardRead]).await;
    let corner = tabs[0];
    // The caret is in the field of its page.
    stage(&h, cx, StageMove::Focus(corner));
    h.update(cx, |w, cx| w.find_text("e", cx));
    super::commands::resize(&h, cx, 1000., 430.);
    h.frame(cx, |w, _| assert!(w.try_find("find-bar").is_none()));
    let pill = pill_id(corner);
    let round = ["prompt-deny", "url", &pill, "draft", "prompt-deny"];
    assert_eq!(rings(&h, cx, ["f6"; 5]), round);
    let round = ["draft", &pill, "url", "prompt-deny", "draft"];
    assert_eq!(rings(&h, cx, ["shift-f6"; 5]), round);
}

/// F6 has the square down that it goes to something of, as the other keys do.
#[gpui_kit::test]
async fn a_key_goes_round_while_the_active_square_is_in_the_air(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let two = tabs[1];
    stage(&h, cx, StageMove::DockToBar(two));
    begin(&h, cx, StageMove::BringBack(two));
    turn(&h, cx, 100);
    let flies = |h: &Harness, cx: &mut TestAppContext| {
        h.frame(cx, |w, _| w.try_find(("card", two)).is_some())
    };
    assert!(flies(&h, cx));
    h.press(cx, "f6", 1);
    assert!(!flies(&h, cx));
    assert_eq!(ring(&h, cx), "url");
}

/// Enter that ends what an input method composes in a line of a page does no more than that: the page has the
/// text then, and the next one is its own.
#[gpui_kit::test]
async fn enter_ends_what_is_composed_in_a_page(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    fixture::serve(&server, "/keys", "/keys", CapabilityMask::EMPTY);
    go(&h, cx, "/keys");
    h.ready(cx).await;
    let keys = active(&h, cx);
    for enter in ["enter", "secondary-enter"] {
        let before = h.update(cx, |w, _| text_in(w, keys, "told"));
        click(&h, cx, keys, "words");
        h.press(cx, "end", 1);
        let field = field_with_focus(&h, cx);
        let was = in_field(&h, cx, &field).0;
        h.frame(cx, |w, cx| {
            TestInput::new(handler(&field), w).compose_text(None, "now", None, cx);
        });
        h.press(cx, enter, 1);
        cx.run_until_parked();
        let composed = in_field(&h, cx, &field);
        assert_eq!((composed.0, composed.1), (format!("{was}now"), None));
        let told = h.update(cx, |w, _| text_in(w, keys, "told"));
        assert_eq!(told, before, "{enter} is no key of the page's");
        h.press(cx, "enter", 1);
        h.until(cx, "the submit", |w, _| {
            let told = text_in(w, keys, "told");
            told == format!("{before}submit ")
        })
        .await;
    }
}
