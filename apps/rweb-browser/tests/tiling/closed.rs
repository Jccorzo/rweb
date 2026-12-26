//! A tab that was closed and is had again: what it has then, where it is, and what is loaded for it.

use gpui_kit::{ElementId, SharedString};
use rweb_browser::closed::MAX_CLOSED;
use rweb_browser::desks::{ContextRefused, Desks};
use rweb_browser::gpui::ToggleMenu;
use rweb_flow::fenwick::ScrollAnchor;
use rweb_flow::units::Lu;
use rweb_runtime::caps::Answer as Choice;

use crate::service::{CHAT_END, NoKeys, Service, chat};

use super::asking::{answered, said, shows, window_with};
use super::commands::{act, called};
use super::talk::{Standing, stands};
use super::*;

const AGAIN: &str = "secondary-shift-t";

fn desks(h: &Harness, cx: &mut TestAppContext) -> Desks {
    h.update(cx, |w, _| w.tabs().desks().clone())
}

/// How many closed tabs can be had again.
fn kept(h: &Harness, cx: &mut TestAppContext) -> usize {
    h.update(cx, |w, _| w.tabs().closed().len())
}

fn path(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> String {
    let path = h.update(cx, |w, _| {
        let address = w.tabs().tab(tab)?.address()?;
        Some(address.path.clone())
    });
    path.expect("a tab with an address")
}

/// Has `server` answer `path` with a document of that title, or a long one.
fn serve_doc(server: &scripted::Server, path: &str) {
    let page = match path {
        "/long" => long_document(path),
        _ => doc_bytes(path, path),
    };
    server.answer(path, scripted::Answer::frames(&page));
}

/// Opens document `path` in the active tab.
async fn visit(h: &Harness, cx: &mut TestAppContext, server: &scripted::Server, path: &str) {
    serve_doc(server, path);
    go(h, cx, path);
    h.ready(cx).await;
    drawn(h, cx);
}

/// Where the page of `tab` is scrolled to.
pub(super) fn place_of(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> ScrollAnchor {
    h.update(cx, |w, cx| match w.page_scroll_of(tab) {
        Some(place) => place,
        None => w.document_of(tab).unwrap().read(cx).flow().anchor(),
    })
}

/// Clicks what `id` names in the bar with `button`.
fn click_bar(h: &Harness, cx: &mut TestAppContext, id: impl Into<ElementId>, button: MouseButton) {
    drawn(h, cx);
    let at = h.frame(cx, |w, _| w.find(id).bounds()).center();
    mouse(h, cx, at, button, true);
    mouse(h, cx, at, button, false);
    drawn(h, cx);
}

/// A way to close a tab.
type Closes = fn(&Harness, &mut TestAppContext, TabKey);

const WAYS: [(&str, Closes); 5] = [
    ("its key", |h, cx, tab| {
        stage(h, cx, StageMove::Focus(tab));
        h.press(cx, "secondary-w", 1);
    }),
    ("the button on its pill", |h, cx, tab| {
        click_bar(h, cx, ("pill-close", tab), MouseButton::Left);
    }),
    ("the middle button", |h, cx, tab| {
        click_bar(h, cx, ("pill", tab), MouseButton::Middle);
    }),
    ("a menu", |h, cx, tab| {
        stage(h, cx, StageMove::Focus(tab));
        act(h, cx, (called("Close Tab").action)());
    }),
    ("the middle button in the bar", |h, cx, tab| {
        stage(h, cx, StageMove::DockToBar(tab));
        click_bar(h, cx, ("pill", tab), MouseButton::Middle);
    }),
];

#[gpui_kit::test]
async fn a_tab_comes_back_with_its_history_and_its_place_however_it_was_closed(
    cx: &mut TestAppContext,
) {
    for (what, closes) in WAYS {
        let server = scripted::Server::default();
        let h = open(cx, Rc::new(server.clone()));
        visit(&h, cx, &server, "/first").await;
        visit(&h, cx, &server, "/long").await;
        let tab = active(&h, cx);
        // Where it is read, and where the entry before it was left.
        let scroll = |h: &Harness, cx: &mut TestAppContext, by| {
            let view = h.update(cx, |w, _| w.document_view().cloned()).unwrap();
            view.update(cx, |d, cx| d.scroll_by(Lu::whole_px(by), cx));
            drawn(h, cx);
        };
        scroll(&h, cx, 3000);
        visit(&h, cx, &server, "/last").await;
        serve_doc(&server, "/long");
        h.press(cx, "secondary-[", 1);
        h.ready(cx).await;
        drawn(&h, cx);
        scroll(&h, cx, 500);
        let read = place_of(&h, cx, tab);
        assert!(read.block > 40 && read.offset != Lu::ZERO, "{read:?}");
        stage(&h, cx, StageMove::Open { beside: None });
        visit(&h, cx, &server, "/other").await;
        let other = active(&h, cx);
        stage(&h, cx, StageMove::ToggleLock(other));

        closes(&h, cx, tab);
        assert_eq!(desks(&h, cx).find(tab), None, "{what}");
        assert_eq!(kept(&h, cx), 1, "{what}");
        let asked = server.requests.borrow().len();
        serve_doc(&server, "/long");
        h.press(cx, AGAIN, 1);
        let back = active(&h, cx);
        assert!(back != tab && back != other);
        h.ready(cx).await;
        drawn(&h, cx);
        // It is first in the bar again, on the stage, and where it was read.
        let bar: Vec<TabKey> = desks(&h, cx).current().tabs().collect();
        assert_eq!(bar, [back, other], "{what}");
        assert!(desks(&h, cx).is_on_screen(back));
        assert_eq!(path(&h, cx, back), "/long");
        assert_eq!(place_of(&h, cx, back), read, "{what}");
        assert_eq!(server.requests.borrow().len(), asked + 1, "{what}");
        assert!(desks(&h, cx).is_locked(other) && !desks(&h, cx).is_locked(back));
        // Back and forward go where they went.
        for (keys, to) in [
            ("secondary-[", "/first"),
            ("secondary-]", "/long"),
            ("secondary-]", "/last"),
        ] {
            serve_doc(&server, to);
            h.press(cx, keys, 1);
            h.ready(cx).await;
            drawn(&h, cx);
            assert_eq!(path(&h, cx, back), to, "{what}");
            if to == "/long" {
                assert_eq!(place_of(&h, cx, back), read, "{what}");
            }
        }
        // It is had again once.
        assert_eq!(kept(&h, cx), 0);
        let was = desks(&h, cx);
        h.press(cx, AGAIN, 1);
        assert_eq!(desks(&h, cx), was);
    }
}

#[gpui_kit::test]
async fn a_locked_tab_is_locked_before_its_page_loads_again(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let [one, two] = tabs[..] else { panic!() };
    stage(&h, cx, StageMove::ToggleLock(two));
    stage(&h, cx, StageMove::Close(two));
    let (answer, body) = scripted::Answer::fed();
    server.answer("/draft", answer);
    // At once, before there is a frame.
    let back = h.update(cx, |w, cx| {
        w.reopen_tab(cx);
        let desks = w.tabs().desks();
        let back = desks.current().active().expect("a tab");
        assert!(desks.is_locked(back));
        assert_eq!(
            desks.may_read(Some(one), back),
            Err(ContextRefused::SquareLocked)
        );
        back
    });
    cx.run_until_parked();
    assert!(body.wanted(), "its page is on its way");
    drawn(&h, cx);
    h.frame(cx, |w, _| {
        assert!(w.within(("pill", back)).try_find("pill-lock").is_some());
        let says = pill(w, back).description().unwrap_or_default().to_owned();
        assert!(says.contains("Locked"), "{says}");
    });
    body.push(&fixture::page_stream("/draft", CapabilityMask::EMPTY));
    body.close();
    h.ready(cx).await;
    assert!(desks(&h, cx).is_locked(back));
    // The key of the closed one stays locked: what was read of it before can still be held.
    assert!(desks(&h, cx).is_locked(two));
}

#[gpui_kit::test]
async fn the_last_ten_come_back_and_nothing_is_loaded_for_the_others(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let paths: Vec<String> = (0..=MAX_CLOSED).map(|n| format!("/{n}")).collect();
    visit(&h, cx, &server, "/stays").await;
    for path in &paths {
        h.new_tab(cx);
        visit(&h, cx, &server, path).await;
    }
    for _ in &paths {
        h.press(cx, "secondary-w", 1);
    }
    // One that shows nothing is not kept.
    h.new_tab(cx);
    h.press(cx, "secondary-w", 1);
    assert_eq!((kept(&h, cx), desks(&h, cx).current().len()), (10, 1));
    cx.run_until_parked();
    let asked = |server: &scripted::Server, path: &str| server.requests_to(path);
    assert!(paths.iter().all(|path| asked(&server, path) == 1));
    // The newest first, which was the first tab after the one that stays.
    for (n, path) in paths[..MAX_CLOSED].iter().enumerate() {
        serve_doc(&server, path);
        h.press(cx, AGAIN, 1);
        h.ready(cx).await;
        let back = active(&h, cx);
        assert_eq!(self::path(&h, cx, back), *path);
        assert_eq!(kept(&h, cx), MAX_CLOSED - 1 - n);
        for (at, path) in paths.iter().enumerate() {
            assert_eq!(asked(&server, path), 1 + usize::from(at <= n), "{path}");
        }
    }
    let was = desks(&h, cx);
    h.press(cx, AGAIN, 1);
    assert_eq!(desks(&h, cx), was, "the first one closed is gone");
}

#[gpui_kit::test]
async fn a_tab_closed_on_another_desk_comes_back_there(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    visit(&h, cx, &server, "/0").await;
    h.press(cx, "secondary-2", 1);
    visit(&h, cx, &server, "/1").await;
    for path in ["/2", "/3"] {
        stage(&h, cx, StageMove::Open { beside: None });
        visit(&h, cx, &server, path).await;
    }
    let bar = |h: &Harness, cx: &mut TestAppContext| {
        let tabs: Vec<TabKey> = desks(h, cx).current().tabs().collect();
        let paths = tabs.into_iter().map(|tab| path(h, cx, tab));
        paths.collect::<Vec<String>>()
    };
    let middle = desks(&h, cx).current().tabs().nth(1).unwrap();
    click_bar(&h, cx, ("pill", middle), MouseButton::Middle);
    assert_eq!(bar(&h, cx), ["/1", "/3"]);
    h.press(cx, "secondary-1", 1);
    assert_eq!(desks(&h, cx).current_index(), 0);
    serve_doc(&server, "/2");
    // From a row of the menu, which can be pressed only while there is one.
    act(&h, cx, Box::new(ToggleMenu));
    let row = SharedString::from("command-reopen-closed-tab");
    drawn(&h, cx);
    h.frame(cx, |w, cx| w.click(row.clone(), cx));
    h.ready(cx).await;
    assert_eq!(desks(&h, cx).current_index(), 1);
    assert_eq!(bar(&h, cx), ["/1", "/2", "/3"]);
    let back = active(&h, cx);
    assert_eq!(path(&h, cx, back), "/2");
    assert_eq!(desks(&h, cx).on_screen().len(), 3);
    act(&h, cx, Box::new(ToggleMenu));
    drawn(&h, cx);
    assert!(h.frame(cx, |w, _| w.try_find("menu").is_some()));
    let says = h.frame(cx, |w, _| w.find(row).label().map(str::to_owned));
    assert!(says.unwrap().ends_with("not available now"));
}

/// An interactive page is where it was left as well, though its view is a new one and its code starts anew.
#[gpui_kit::test]
async fn an_interactive_page_is_where_it_was_left(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall"]).await;
    click(&h, cx, tabs[0], "root");
    h.press(cx, "pagedown", 1);
    h.press(cx, "down", 2);
    let read = place_of(&h, cx, tabs[0]);
    assert!(read.offset > Lu::whole_px(100), "{read:?}");
    h.press(cx, "secondary-w", 1);
    fixture::serve_page(&server, "/tall", "/tall", CapabilityMask::EMPTY);
    h.press(cx, AGAIN, 1);
    h.ready(cx).await;
    drawn(&h, cx);
    let back = active(&h, cx);
    assert_eq!(place_of(&h, cx, back), read);
}

/// A conversation is there as it was left, at what was asked last, and its service hears nothing of it.
#[gpui_kit::test]
async fn a_conversation_comes_back_as_it_was_and_goes_on(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let long = "Low water is at six.\n\n".repeat(60);
    let (talk, part) = answered(&h, cx, &service, "When is low water?", &long).await;
    part.send(CHAT_END);
    stands(&h, cx, talk, Standing::Settled).await;
    let part = service.answers(200);
    h.types(cx, "And high?");
    h.press(cx, "enter", 1);
    part.send(&chat("At"));
    shows(&h, cx, talk, "At").await;
    let (was, asked) = (said(&h, cx, talk), service.asked().len());

    h.press(cx, "secondary-w", 1);
    assert_eq!(kept(&h, cx), 1);
    // The composer is over the empty tab, and the key is the browser's there too.
    h.press(cx, AGAIN, 1);
    drawn(&h, cx);
    let back = active(&h, cx);
    assert_ne!(back, talk);
    assert_eq!(said(&h, cx, back), was);
    // What was asked last is in sight: as far up as what is below it lets it.
    let is_at_end = h.update(cx, |w, cx| {
        let flow = w.document_of(back).unwrap().read(cx).flow();
        let end = flow.virtualizer().max_scroll();
        end > Lu::ZERO && flow.scroll_offset() >= end
    });
    assert!(is_at_end);
    stands(&h, cx, back, Standing::Stopped).await;
    // What it was going to say has nowhere to go, and nothing was asked for its coming back.
    part.send(&chat(" noon."));
    part.send(CHAT_END);
    cx.run_until_parked();
    assert_eq!((said(&h, cx, back), service.asked().len()), (was, asked));
    // The keyboard is in its field, and the next question has all that was said before.
    service.says(200, &format!("{}{CHAT_END}", chat("Yes.")));
    h.types(cx, "Sure?");
    h.press(cx, "enter", 1);
    shows(&h, cx, back, "Yes.").await;
    let sent = service.asked().last().unwrap().body.to_string();
    assert!(sent.contains("When is low water?") && sent.contains("Sure?"));
}

/// What a page was allowed goes with it: it asks again.
#[gpui_kit::test]
async fn a_page_that_comes_back_asks_again(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    fixture::serve(&server, "/p", "/clipboard", clipboard);
    go(&h, cx, "/p");
    h.ready(cx).await;
    let asks = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, _| {
            (w.active().prompt().is_some(), w.active().grants().len())
        })
    };
    assert_eq!(asks(&h, cx), (true, 0));
    h.update(cx, |w, cx| w.answer_prompt(Choice::AllowPage, cx));
    cx.run_until_parked();
    assert_eq!(asks(&h, cx), (false, 1));
    h.press(cx, "secondary-w", 1);
    fixture::serve_page(&server, "/p", "/clipboard", clipboard);
    h.press(cx, AGAIN, 1);
    h.ready(cx).await;
    assert_eq!(asks(&h, cx), (true, 0));
}
