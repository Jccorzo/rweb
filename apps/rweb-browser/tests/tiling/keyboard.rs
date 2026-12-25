//! What has the keyboard without a press of the pointer: a document as soon as it is there.

use gpui_kit::Focusable as _;
use gpui_kit::test::TestQueryExt as _;
use rweb_browser::gpui::ToggleMenu;

use super::commands::act;
use super::web_views::{generation, html_squares, native};
use super::*;

/// The buttons of the browser's whose focus is not told: one that has it has a strong border.
const BUTTONS: [&str; 18] = [
    "back",
    "forward",
    "reload",
    "stop",
    "engine-badge",
    "url",
    "lock",
    "solo",
    "dock",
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
            let here = if !is_page && (is_desk || BUTTONS.contains(&id)) {
                let borders = boxes_at(w, element.bounds());
                let border = borders.iter().map(|q| q.border_color.a).fold(0., f32::max);
                // One that leads nowhere is fainter, and shows only then.
                let least = match id {
                    "back" | "forward" => 0.3,
                    _ => 0.99,
                };
                border > least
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

/// What has the focus: the id of it, or "document", "url-field", "find-field" or "nothing".
fn ring(h: &Harness, cx: &mut TestAppContext) -> String {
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
fn rings<const N: usize>(h: &Harness, cx: &mut TestAppContext, keys: [&str; N]) -> [String; N] {
    keys.map(|key| {
        h.press(cx, key, 1);
        ring(h, cx)
    })
}

fn desk_id(desk: usize) -> String {
    ElementId::from(("desk", desk)).to_string()
}

fn serve_long(server: &scripted::Server, path: &str) {
    server.answer(path, scripted::Answer::frames(&long_document(path)));
}

/// How far the document of the active square is scrolled, in pixels.
fn read_to(h: &Harness, cx: &mut TestAppContext) -> i64 {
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
    let cases: [Case; 6] = [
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
    // Into the next square, and back over it: there is nothing in a document that Tab stops at.
    assert_eq!(rings(&h, cx, ["tab"]), ["draft"]);
    assert_eq!(active(&h, cx), form);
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
