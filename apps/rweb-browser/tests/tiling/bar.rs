//! The header of a square and the rows below it: what a header shows in the room it has, what its
//! buttons do and to which square, and that what a page asks for can be read and answered in the
//! smallest one. The bar with the desks and the tabs: where it is, what a press on what is in it
//! does, and what it says of tabs that are not on screen. And what moves: the squares on the stage and
//! the tabs between it and the bar, on a clock that the tests turn.

use gpui_kit::{Hsla, Modifiers, ModifiersChangedEvent, Quad, ScrollDelta, point, rgba};
use rweb_browser::bsp::{STAGE_PAD_PX, TileRect};
use rweb_browser::desks::{DockEdge, MobileStageMode};
use rweb_browser::gpui::Look;
use rweb_webview::scripted::ScriptedSurface;

use super::*;

/// The parts of a header that can be told by their ids, from the left.
const PARTS: [&str; 13] = [
    "back",
    "forward",
    "reload",
    "engine-badge",
    "security",
    "url-host",
    "url-path",
    "handle",
    "find",
    "devtools-toggle",
    "lock",
    "solo",
    "dock",
];

fn resize(h: &Harness, cx: &mut TestAppContext, width: f32, height: f32) {
    cx.simulate_window_resize(h.window, size(px(width), px(height)));
    cx.run_until_parked();
    drawn(h, cx);
}

/// Gives the first half of the split at `path` this much of its room.
fn split(h: &Harness, cx: &mut TestAppContext, path: &[bool], ratio: f32) {
    let path = path.to_vec();
    stage(h, cx, StageMove::Resize { path, ratio });
}

fn on_screen(h: &Harness, cx: &mut TestAppContext) -> Vec<TabKey> {
    h.update(cx, |w, _| w.tabs().desks().on_screen())
}

fn is_locked(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> bool {
    h.update(cx, |w, _| w.tabs().desks().is_locked(tab))
}

fn is_typing(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> bool {
    h.update(cx, |w, _| w.tabs().tab(tab).unwrap().typing().is_text())
}

/// Where element `id` of square `tab` is, if it is there.
fn at(
    h: &Harness,
    cx: &mut TestAppContext,
    tab: TabKey,
    id: &'static str,
) -> Option<Bounds<Pixels>> {
    in_square(h, cx, tab, |s, _| s.try_find(id).map(|e| e.bounds()))
}

fn label(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) -> String {
    in_square(h, cx, tab, |s, _| {
        s.find(id).label().unwrap_or_default().to_owned()
    })
}

/// Clicks button `id` of the browser's in square `tab`, as a user does, and waits for what comes of it.
fn push(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) {
    in_square(h, cx, tab, |s, cx| s.click(id, cx));
    rest(h, cx);
}

/// How strong the border around button `id` of square `tab` is: 1 while the keyboard has it.
fn border(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) -> f32 {
    drawn(h, cx);
    h.frame(cx, |w, _| {
        let at = w.within(("square", tab)).find(id).bounds();
        let borders = boxes_at(w, at);
        borders.iter().map(|q| q.border_color.a).fold(0., f32::max)
    })
}

/// Goes on with Tab until button `id` of square `tab` has the keyboard.
fn tab_to(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) {
    for _ in 0..80 {
        h.press(cx, "tab", 1);
        if border(h, cx, tab, id) > 0.99 {
            return;
        }
    }
    panic!("Tab does not come to {id}");
}

#[gpui_kit::test]
async fn a_header_is_there_however_small_the_square(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let small = tabs[0];
    // How wide the window is, how much of it the square has, and what goes in its header when there is
    // that little room.
    let sizes: [(f32, f32, &[&str]); 9] = [
        (1400., 0.5, &[]),
        (1000., 0.5, &["find", "devtools-toggle"]),
        (1000., 0.48, &["dock"]),
        (1000., 0.45, &["solo"]),
        // The room to take hold of it is not kept any more.
        (1000., 0.41, &[]),
        (1000., 0.36, &["url-path"]),
        (1000., 0.3, &["back", "forward", "reload"]),
        (1000., 0.18, &["security"]),
        (800., 0.18, &[]),
    ];
    let mut gone = Vec::new();
    for (width, ratio, goes) in sizes {
        gone.extend(goes);
        resize(&h, cx, width, 700.);
        split(&h, cx, &[], ratio);
        let case = format!("{ratio} of {width}");
        in_square(&h, cx, small, |s, _| {
            let (header, page) = (s.find("header").bounds(), s.find("page").bounds());
            assert_eq!(header.size.height, px(34.), "{case}");
            assert_eq!((header.left(), header.right()), (page.left(), page.right()));
            assert_eq!(header.bottom(), page.top());
            let mut from = header.left();
            for id in PARTS {
                let part = s.try_find(id).map(|part| part.bounds());
                assert_eq!(part.is_none(), gone.contains(&id), "{id} at {case}");
                let Some(part) = part else { continue };
                assert!(part.left() >= from, "{id} at {case}");
                assert!(part.right() <= header.right(), "{id} at {case}");
                assert!((part.center().y - header.center().y).abs() <= px(1.));
                from = part.right();
            }
            assert!(s.find("url-host").bounds().size.width > px(20.), "{case}");
            if s.try_find("solo").is_some() {
                assert!(s.find("handle").bounds().size.width >= px(40.), "{case}");
            }
        });
    }
    // Nor does one go where the square is low.
    resize(&h, cx, 1000., 130.);
    assert_eq!(at(&h, cx, small, "header").unwrap().size.height, px(34.));

    // Alone on the stage it has all of its width.
    stage(&h, cx, StageMove::Solo(small));
    for (width, has_tools) in [(1000., true), (500., false)] {
        resize(&h, cx, width, 700.);
        assert_eq!(at(&h, cx, small, "find").is_some(), has_tools);
        assert_eq!(at(&h, cx, small, "header").unwrap().size.width, px(width));
    }
}

#[gpui_kit::test]
async fn a_load_moves_nothing_in_a_header(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let tab = tabs[1];
    let slow = format!("/slow{}", "/and/slow".repeat(20));
    for (ratio, stands_for_reload) in [(0.5, true), (0.82, false)] {
        split(&h, cx, &[], ratio);
        let lefts = |h: &Harness, cx: &mut TestAppContext| {
            ["engine-badge", "url-host", "lock"].map(|id| at(h, cx, tab, id).unwrap().left())
        };
        let (was, reload) = (lefts(&h, cx), at(&h, cx, tab, "reload"));
        assert!(at(&h, cx, tab, "stop").is_none());
        let (answer, _body) = scripted::Answer::fed();
        server.answer(&slow, answer);
        go(&h, cx, &slow);
        cx.run_until_parked();
        assert_eq!(lefts(&h, cx), was);
        // A long path does not take the room there is to take hold of the square.
        let handle = at(&h, cx, tab, "handle").unwrap().size.width;
        assert_eq!(handle >= px(40.), stands_for_reload, "{handle:?}");
        let stop = at(&h, cx, tab, "stop").expect("a button that stops it");
        assert!(at(&h, cx, tab, "reload").is_none());
        match stands_for_reload {
            true => assert_eq!(Some(stop), reload),
            false => assert!(stop.left() > was[1] && stop.right() < was[2]),
        }
        // A line along the lower edge says how far it has come.
        assert_eq!(label(&h, cx, tab, "url-progress"), "connecting");
        let header = at(&h, cx, tab, "header").unwrap();
        let line = at(&h, cx, tab, "url-progress").unwrap();
        assert_eq!(line.size.height, px(2.));
        assert_eq!((line.left(), line.right()), (header.left(), header.right()));
        assert_eq!(line.bottom(), header.bottom() - px(1.));
        push(&h, cx, tab, "stop");
        assert!(at(&h, cx, tab, "stop").is_none());
        assert!(at(&h, cx, tab, "url-progress").is_none());
    }
}

#[gpui_kit::test]
async fn what_went_wrong_stands_where_the_path_was(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let tab = tabs[1];
    let host = at(&h, cx, tab, "url-host").unwrap();
    assert!(at(&h, cx, tab, "url-path").is_some());
    let address = format!("ftp://{}", "never-heard-of".repeat(40));
    let error = h.update(cx, |w, cx| {
        w.submit(&address, cx);
        match w.active().url_bar() {
            rweb_browser::urlbar::UrlBar::Failed { error } => error,
            bar => panic!("{bar:?}"),
        }
    });
    // All of it for who cannot see it, and on the line as much as there is room for.
    assert!(error.len() > 100, "{error}");
    assert_eq!(label(&h, cx, tab, "url-error"), error);
    assert!(at(&h, cx, tab, "url-path").is_none());
    assert_eq!(at(&h, cx, tab, "url-host"), Some(host));
    let line = at(&h, cx, tab, "url-error").unwrap();
    let lock = at(&h, cx, tab, "lock").unwrap();
    assert!(line.left() >= host.right() && line.right() < lock.left());
    assert!(line.size.width > px(40.) && line.size.height < px(24.));
    assert!(at(&h, cx, tab, "retry").is_none(), "nothing to try again");
}

#[gpui_kit::test]
async fn the_history_shows_for_the_pointer_and_for_the_keyboard(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let tab = tabs[0];
    // How strong what the pointer makes of a button is.
    let ground = |h: &Harness, cx: &mut TestAppContext, id: &'static str| {
        in_square(h, cx, tab, |s, cx| s.hover(id, cx));
        drawn(h, cx);
        h.frame(cx, |w, _| {
            let at = w.within(("square", tab)).find(id).bounds();
            let bounds = at.scale(w.scale_factor());
            let quads = w.painted_quads().into_iter();
            let quads = quads.filter(|q| q.bounds == bounds);
            let ground = quads.filter_map(|q| q.background.as_solid());
            ground.map(|color| color.a).fold(0., f32::max)
        })
    };
    let whole = ground(&h, cx, "lock");
    assert!(whole > 0.);
    assert_eq!(ground(&h, cx, "reload"), whole);
    // One that leads nowhere is fainter, and says so to the keyboard too.
    let faint = ground(&h, cx, "back");
    assert!(faint > 0. && faint < whole / 2., "{faint} of {whole}");
    tab_to(&h, cx, tab, "reload");
    h.press(cx, "shift-tab", 2);
    let faint = border(&h, cx, tab, "back");
    assert!(faint > 0. && faint < 0.5, "{faint}");
    // And one that leads somewhere is not.
    fixture::serve_page(&server, "/tall", "/tall", CapabilityMask::EMPTY);
    go(&h, cx, "/tall");
    h.ready(cx).await;
    tab_to(&h, cx, tab, "back");
    fixture::serve_page(&server, "/draft", "/draft", CapabilityMask::EMPTY);
    h.press(cx, "enter", 1);
    h.ready(cx).await;
    let path = h.update(cx, |w, _| w.active().address().map(|a| a.path.clone()));
    assert_eq!(path.as_deref(), Some("/draft"));
}

/// Two rows of two squares, the first of them with the least of the room both ways and its page asking
/// for `asks`; and their tabs. That page has a field, with the caret in it.
async fn asked_in_a_corner(cx: &mut TestAppContext, asks: &[Capability]) -> (Harness, Vec<TabKey>) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let asks = asks
        .iter()
        .fold(CapabilityMask::EMPTY, |all, ask| all.with(*ask));
    fixture::serve(&server, "/draft", "/draft", asks);
    go(&h, cx, "/draft");
    h.ready(cx).await;
    drawn(&h, cx);
    let mut tabs = vec![active(&h, cx)];
    click(&h, cx, tabs[0], "draft");
    for _ in 0..3 {
        fixture::serve_page(&server, "/tall", "/tall", CapabilityMask::EMPTY);
        tabs.push(beside(&h, cx, "/tall").await);
    }
    stage(&h, cx, StageMove::ResetBalancedGrid);
    split(&h, cx, &[], 0.18);
    split(&h, cx, &[false], 0.18);
    (h, tabs)
}

/// Whether all of `id` shows in the prompt of square `tab`.
fn in_sight(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) -> bool {
    in_square(h, cx, tab, |s, _| {
        let square = s.find("header").bounds();
        let (prompt, part) = (s.find("prompt").bounds(), s.find(id).bounds());
        assert!(prompt.top() >= square.bottom());
        part.top() >= prompt.top() && part.bottom() <= prompt.bottom()
    })
}

/// Turns the wheel over the prompt of `tab`: down for less than nothing.
fn wheel(h: &Harness, cx: &mut TestAppContext, tab: TabKey, y: f32) {
    let by = ScrollDelta::Pixels(point(px(0.), px(y)));
    in_square(h, cx, tab, |s, cx| s.scroll("prompt", by, cx));
    drawn(h, cx);
}

const ANSWERS: [&str; 3] = ["prompt-deny", "prompt-allow-page", "prompt-allow-session"];

#[gpui_kit::test]
async fn a_prompt_can_be_read_and_answered_in_the_smallest_square(cx: &mut TestAppContext) {
    for (answer, leaves) in ANSWERS
        .into_iter()
        .zip([None, Some("Page"), Some("Session")])
    {
        let (h, tabs) = asked_in_a_corner(cx, &[Capability::ClipboardRead]).await;
        let corner = tabs[0];
        // Its page has nothing left, and what it asks for all that the header leaves.
        in_square(&h, cx, corner, |s, _| {
            let (header, prompt) = (s.find("header").bounds(), s.find("prompt").bounds());
            assert_eq!(
                (header.size.height, prompt.top()),
                (px(34.), header.bottom())
            );
            assert!(prompt.size.height > px(40.));
            assert_eq!(s.find("page").bounds().size.height, px(0.));
        });
        let square = h.frame(cx, |w, _| w.find(("square", corner)).bounds());
        let prompt = at(&h, cx, corner, "prompt").unwrap();
        assert!(prompt.bottom() <= square.bottom() && prompt.right() <= square.right());
        // The wheel brings the text and each of the answers into sight, one after the other.
        assert!(in_sight(&h, cx, corner, "prompt-text"));
        assert!(!in_sight(&h, cx, corner, "prompt-allow-session"));
        for id in ANSWERS {
            let mut turns = 0;
            while !in_sight(&h, cx, corner, id) {
                wheel(&h, cx, corner, -4.);
                turns += 1;
                assert!(turns < 100, "{id} does not come into sight");
            }
            if id == answer {
                break;
            }
        }
        push(&h, cx, corner, answer);
        assert!(at(&h, cx, corner, "prompt").is_none());
        let pill = in_square(&h, cx, corner, |s, _| {
            let pill = s.try_find("pill-0");
            pill.map(|p| p.label().unwrap_or_default().to_owned())
        });
        assert_eq!(pill.is_some(), leaves.is_some());
        assert!(pill.is_none_or(|pill| pill.contains(leaves.unwrap())));
    }
}

#[gpui_kit::test]
async fn the_keyboard_goes_through_a_prompt_and_back_to_the_page(cx: &mut TestAppContext) {
    let (h, tabs) = asked_in_a_corner(cx, &[Capability::ClipboardRead]).await;
    let corner = tabs[0];
    let view = h.view.clone();
    let to_the_prompt = |h: &Harness, cx: &mut TestAppContext| {
        h.frame(cx, |w, cx| view.update(cx, |b, cx| b.focus_prompt(w, cx)));
        drawn(h, cx);
    };
    let has_it = |h: &Harness, cx: &mut TestAppContext| {
        in_square(h, cx, corner, |s, _| {
            ANSWERS.map(|id| s.find(id).focused() == Some(true))
        })
    };
    // The active square asks for nothing: nothing happens.
    assert_eq!(active(&h, cx), tabs[3]);
    h.frame(cx, |w, cx| {
        let was = w.focused(cx);
        view.update(cx, |b, cx| b.focus_prompt(w, cx));
        assert_eq!(w.focused(cx), was);
    });

    stage(&h, cx, StageMove::Focus(corner));
    let field = field_with_focus(&h, cx);
    to_the_prompt(&h, cx);
    for (i, id) in ANSWERS.into_iter().enumerate() {
        if i > 0 {
            h.press(cx, "tab", 1);
        }
        assert!(has_it(&h, cx)[i], "{id}");
        assert!(in_sight(&h, cx, corner, id), "{id}");
    }
    // It is shown once: who scrolls on can read what is above.
    wheel(&h, cx, corner, 500.);
    drawn(&h, cx);
    assert!(in_sight(&h, cx, corner, "prompt-text"));
    assert!(!in_sight(&h, cx, corner, ANSWERS[2]));
    h.press(cx, "shift-tab", 2);
    assert!(has_it(&h, cx)[0] && in_sight(&h, cx, corner, ANSWERS[0]));
    h.press(cx, "enter", 1);
    assert!(at(&h, cx, corner, "prompt").is_none());
    assert!(at(&h, cx, corner, "pill-0").is_none(), "it was refused");
    assert_eq!(field_with_focus(&h, cx), field, "where the user was");
}

#[gpui_kit::test]
async fn the_next_prompt_begins_anew(cx: &mut TestAppContext) {
    let asks = [
        Capability::ClipboardRead,
        Capability::FilePickerRead,
        Capability::ClipboardWrite,
    ];
    let (h, tabs) = asked_in_a_corner(cx, &asks).await;
    let corner = tabs[0];
    stage(&h, cx, StageMove::Focus(corner));
    let field = field_with_focus(&h, cx);
    let first = label(&h, cx, corner, "prompt");
    let room = at(&h, cx, corner, "prompt").unwrap();
    let view = h.view.clone();
    let to_allow = |h: &Harness, cx: &mut TestAppContext| {
        h.frame(cx, |w, cx| view.update(cx, |b, cx| b.focus_prompt(w, cx)));
        h.press(cx, "tab", 1);
        assert!(!in_sight(h, cx, corner, "prompt-text"));
    };
    to_allow(&h, cx);
    h.press(cx, "enter", 1);
    // Another one is there at once: what allowed the first is not pressed for it too.
    assert_ne!(label(&h, cx, corner, "prompt"), first);
    assert!(
        in_sight(&h, cx, corner, "prompt-text"),
        "from its beginning"
    );
    assert_eq!(field_with_focus(&h, cx), field);
    h.press(cx, "enter", 1);
    assert!(at(&h, cx, corner, "pill-1").is_none());
    // The room is its own before what was granted has any.
    assert_eq!(at(&h, cx, corner, "prompt").unwrap(), room);
    in_square(&h, cx, corner, |s, _| assert!(!s.find("pill-0").visible()));
    // Nor when it is answered in another way while the keyboard is on an answer: that has "Deny" then.
    let second = label(&h, cx, corner, "prompt");
    to_allow(&h, cx);
    h.update(cx, |w, cx| {
        w.answer_prompt(rweb_runtime::caps::Answer::Deny, cx);
    });
    drawn(&h, cx);
    assert_ne!(label(&h, cx, corner, "prompt"), second);
    in_square(&h, cx, corner, |s, _| {
        assert_eq!(s.find("prompt-deny").focused(), Some(true));
    });
    assert!(in_sight(&h, cx, corner, "prompt-deny"));
}

#[gpui_kit::test]
async fn a_prompt_that_was_not_drawn_yet_shows_the_answer_that_has_the_focus(
    cx: &mut TestAppContext,
) {
    let (h, tabs) = asked_in_a_corner(cx, &[Capability::ClipboardRead]).await;
    let corner = tabs[0];
    // It comes back from the bar to another place that is as narrow, and gets the focus before a frame
    // shows it there.
    split(&h, cx, &[true], 0.82);
    stage(&h, cx, StageMove::DockToBar(corner));
    let view = h.view.clone();
    h.frame(cx, |w, cx| {
        view.update(cx, |b, cx| {
            let desks = b.tabs().desks();
            let last = *desks.on_screen().last().unwrap();
            let back = StageMove::PullToStage {
                tab: corner,
                drop: Some((last, DropAction::Split(SplitSide::Bottom))),
                ratio: Some(0.82),
            };
            b.apply_stage(back, cx).unwrap();
            b.focus_prompt(w, cx);
        });
    });
    h.frame(cx, |w, cx| w.simulate_next_frame(cx));
    assert!(!in_sight(&h, cx, corner, "prompt-text"));
    assert!(!in_sight(&h, cx, corner, ANSWERS[2]));
    assert!(in_sight(&h, cx, corner, ANSWERS[0]));
}

#[gpui_kit::test]
async fn a_prompt_can_be_answered_in_a_window_too_low_for_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    fixture::serve(&server, "/p", "/clipboard", clipboard);
    go(&h, cx, "/p");
    h.ready(cx).await;
    let tab = active(&h, cx);
    let view = h.view.clone();
    // The devtools drawer has given way to it before that.
    h.frame(cx, |w, cx| {
        view.update(cx, |b, cx| b.toggle_devtools(w, cx))
    });
    resize(&h, cx, 500., 115.);
    h.frame(cx, |w, _| {
        assert!(w.find("stage").bounds().bottom() <= px(115.));
        assert!(w.find("prompt").bounds().bottom() <= px(115.));
    });
    assert!(!in_sight(&h, cx, tab, ANSWERS[2]));
    h.frame(cx, |w, cx| view.update(cx, |b, cx| b.focus_prompt(w, cx)));
    h.press(cx, "tab", 2);
    assert!(in_sight(&h, cx, tab, ANSWERS[2]));
    h.press(cx, "enter", 1);
    // What it was granted shows, and the drawer has what is left.
    h.frame(cx, |w, _| {
        let (pill, page) = (w.find("pill-0"), w.find("page"));
        assert!(pill.visible() && pill.bounds().bottom() <= page.bounds().top());
        assert!(w.find("devtools").bounds().top() < px(115.));
    });
}

#[gpui_kit::test]
async fn a_button_of_the_chrome_leaves_the_focus_where_it_was(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let tab = tabs[1];
    resize(&h, cx, 1400., 700.);
    let buttons = ["lock", "engine-badge", "engine-badge", "devtools-toggle"];
    click(&h, cx, tab, "draft");
    h.press(cx, "home", 1);
    h.press(cx, "right", 2);
    let field = field_with_focus(&h, cx);
    let caret = in_field(&h, cx, &field);
    assert_eq!(caret.2, 2..2);
    for id in buttons {
        push(&h, cx, tab, id);
        assert_eq!(field_with_focus(&h, cx), field, "{id}");
        assert_eq!(in_field(&h, cx, &field), caret, "{id}");
    }
    h.types(cx, "x");
    assert_eq!(in_field(&h, cx, &field).0, "fixrst");

    // In the find field too.
    h.press(cx, "secondary-f", 1);
    let query = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, _| match w.find_bar() {
            FindBar::Open { query, .. } => Some(query.clone()),
            FindBar::Closed => None,
        })
    };
    h.types(cx, "a");
    for id in buttons {
        push(&h, cx, tab, id);
    }
    h.types(cx, "b");
    assert_eq!(query(&h, cx).as_deref(), Some("ab"));

    // An address being typed is left.
    push(&h, cx, tab, "url");
    assert!(is_typing(&h, cx, tab));
    push(&h, cx, tab, "lock");
    assert!(!is_typing(&h, cx, tab));
}

#[gpui_kit::test]
async fn a_header_pressed_gives_its_square_what_had_the_focus_in_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"; 2]).await;
    let [one, two] = tabs[..] else { panic!() };
    click(&h, cx, one, "draft");
    h.press(cx, "home", 1);
    h.press(cx, "right", 2);
    let field = field_with_focus(&h, cx);
    let caret = in_field(&h, cx, &field);
    click(&h, cx, two, "draft");
    assert_ne!(field_with_focus(&h, cx), field);
    // What is left of a header has nothing on it, and an address is no place for the focus until it is
    // clicked.
    for id in ["handle", "lock"] {
        push(&h, cx, one, id);
        assert_eq!(active(&h, cx), one);
        assert_eq!(field_with_focus(&h, cx), field);
        assert_eq!(in_field(&h, cx, &field), caret);
        click(&h, cx, two, "draft");
    }
}

#[gpui_kit::test]
async fn the_buttons_of_a_header_do_what_they_say(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let one = tabs[0];
    assert!(at(&h, cx, one, "solo").is_none(), "it is alone already");
    fixture::serve_page(&server, "/tall", "/tall", CapabilityMask::EMPTY);
    let two = beside(&h, cx, "/tall").await;
    resize(&h, cx, 1400., 700.);
    let by_mouse: fn(&Harness, &mut TestAppContext, TabKey, &'static str) = push;
    let by_keyboard = |h: &Harness, cx: &mut TestAppContext, tab, id| {
        tab_to(h, cx, tab, id);
        h.press(cx, "enter", 1);
        rest(h, cx);
    };
    for push in [by_mouse, by_keyboard] {
        stage(&h, cx, StageMove::Focus(two));
        assert!(label(&h, cx, one, "lock").starts_with("Lock this page"));
        push(&h, cx, one, "lock");
        assert!(is_locked(&h, cx, one) && !is_locked(&h, cx, two));
        assert_eq!(label(&h, cx, one, "lock"), "Unlock this page");
        push(&h, cx, one, "lock");
        assert!(!is_locked(&h, cx, one));

        stage(&h, cx, StageMove::Focus(two));
        assert_eq!(label(&h, cx, one, "solo"), "Show this square alone");
        push(&h, cx, one, "solo");
        assert_eq!((on_screen(&h, cx), active(&h, cx)), (vec![one], one));
        assert!(label(&h, cx, one, "solo").starts_with("Spread"));
        push(&h, cx, one, "solo");
        assert_eq!(on_screen(&h, cx).len(), 2);

        push(&h, cx, one, "dock");
        assert_eq!((on_screen(&h, cx), active(&h, cx)), (vec![two], two));
        stage(&h, cx, StageMove::Spread);
        assert_eq!(on_screen(&h, cx).len(), 2);
    }
    // The bar may be at any edge, and the button that goes there stays where it is in the header.
    let dock = |h: &Harness, cx: &mut TestAppContext| {
        let header = at(h, cx, one, "header").unwrap();
        at(h, cx, one, "dock").unwrap().origin - header.origin
    };
    let was = dock(&h, cx);
    stage(&h, cx, StageMove::SetDockEdge(DockEdge::Bottom));
    assert_eq!(dock(&h, cx), was);
}

#[gpui_kit::test]
async fn a_button_of_a_header_acts_for_its_own_square(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    resize(&h, cx, 1400., 700.);
    let press = |h: &Harness, cx: &mut TestAppContext, id: &'static str| {
        let button = at(h, cx, one, id).unwrap().center();
        click_while_active_goes_to(h, cx, button, two);
    };
    press(&h, cx, "lock");
    assert!(is_locked(&h, cx, one) && !is_locked(&h, cx, two));
    fixture::serve_page(&server, "/draft", "/draft", CapabilityMask::EMPTY);
    press(&h, cx, "reload");
    cx.run_until_parked();
    let asked = ["/draft", "/tall"].map(|path| server.requests_to(path));
    assert_eq!(asked, [2, 1]);
    press(&h, cx, "engine-badge");
    assert!(at(&h, cx, one, "engine-info").is_some());
    push(&h, cx, one, "engine-info-close");
    // These two are about the active square: theirs is, then.
    press(&h, cx, "devtools-toggle");
    assert_eq!(active(&h, cx), one);
    assert!(h.update(cx, |w, _| w.devtools().is_open()));
    let find_is_open = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, _| matches!(w.find_bar(), FindBar::Open { .. }))
    };
    press(&h, cx, "find");
    assert_eq!(active(&h, cx), one);
    assert!(find_is_open(&h, cx));
    // Also when the keyboard comes to it from another square.
    stage(&h, cx, StageMove::Focus(two));
    assert!(!find_is_open(&h, cx));
    tab_to(&h, cx, one, "find");
    assert_eq!(active(&h, cx), two);
    h.press(cx, "enter", 1);
    assert_eq!(active(&h, cx), one);
    h.types(cx, "x");
    let query = h.update(cx, |w, _| match w.find_bar() {
        FindBar::Open { query, .. } => Some(query.clone()),
        FindBar::Closed => None,
    });
    assert_eq!(query.as_deref(), Some("x"), "and its field has the focus");

    press(&h, cx, "solo");
    assert_eq!(on_screen(&h, cx), [one]);
    stage(&h, cx, StageMove::Spread);
    press(&h, cx, "dock");
    assert_eq!(on_screen(&h, cx), [two]);
}

#[gpui_kit::test]
async fn the_text_of_a_document_is_a_column_in_a_wide_square(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    server.answer("/long", scripted::Answer::frames(&long_document("/long")));
    go(&h, cx, "/long");
    h.ready(cx).await;
    let column = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.update(cx, |w, cx| {
            let document = w.document_view().unwrap().read(cx);
            document.flow().column_width().floor_px()
        })
    };
    resize(&h, cx, 1400., 700.);
    assert_eq!(column(&h, cx), 820);
    resize(&h, cx, 600., 700.);
    assert!(column(&h, cx) < 600);
}

// --- The bar ---------------------------------------------------------------------------------

const EDGES: [DockEdge; 4] = [
    DockEdge::Top,
    DockEdge::Left,
    DockEdge::Right,
    DockEdge::Bottom,
];

/// Clicks `id` of the bar, as a user does.
fn click_on(h: &Harness, cx: &mut TestAppContext, id: impl Into<ElementId>) {
    let id = id.into();
    h.frame(cx, |w, cx| w.click(id, cx));
    rest(h, cx);
}

/// Goes on with Tab until `id` of the bar has the keyboard.
fn tab_on_to(h: &Harness, cx: &mut TestAppContext, id: impl Into<ElementId>) {
    let id = id.into();
    for _ in 0..80 {
        h.press(cx, "tab", 1);
        drawn(h, cx);
        let border = h.frame(cx, |w, _| {
            let at = w.find(id.clone()).bounds();
            let borders = boxes_at(w, at);
            borders.iter().map(|q| q.border_color.a).fold(0., f32::max)
        });
        if border > 0.99 {
            return;
        }
    }
    panic!("Tab does not come to {id:?}");
}

/// Whether the bar has `id`.
fn bar_has(h: &Harness, cx: &mut TestAppContext, id: &'static str) -> bool {
    drawn(h, cx);
    h.frame(cx, |w, _| w.try_find(id).is_some())
}

fn label_on(h: &Harness, cx: &mut TestAppContext, id: impl Into<ElementId>) -> String {
    let id = id.into();
    drawn(h, cx);
    h.frame(cx, |w, _| w.find(id).label().unwrap_or_default().to_owned())
}

/// What the pill of `tab` has for `id`: how it is called, if it is there.
fn on_pill(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) -> Option<String> {
    drawn(h, cx);
    h.frame(cx, |w, _| {
        let found = w.within(("pill", tab)).try_find(id);
        found.map(|e| e.label().unwrap_or_default().to_owned())
    })
}

fn tile(bounds: Bounds<Pixels>) -> TileRect {
    let (at, size) = (bounds.origin, bounds.size);
    TileRect::new(
        at.x.into(),
        at.y.into(),
        size.width.into(),
        size.height.into(),
    )
}

/// Whether two are the same: what is drawn begins and ends at whole pixels of the screen.
fn same(a: TileRect, b: TileRect) -> bool {
    let off = [
        a.x - b.x,
        a.y - b.y,
        a.x + a.w - b.x - b.w,
        a.y + a.h - b.y - b.h,
    ];
    off.into_iter().all(|by| by.abs() < 1.)
}

/// `n` more empty tabs, each opened alone on the stage; and their keys.
fn open_tabs(h: &Harness, cx: &mut TestAppContext, n: usize) -> Vec<TabKey> {
    let mut open = || {
        stage(h, cx, StageMove::OpenGroup(1));
        active(h, cx)
    };
    (0..n).map(|_| open()).collect()
}

#[gpui_kit::test]
async fn the_stage_is_where_the_window_says_it_is(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let view = h.view.clone();
    let mut cases = Vec::new();
    for edge in EDGES {
        for size in [(1000., 700.), (900., 330.)] {
            cases.extend(
                [(false, false), (true, false), (true, true), (false, true)]
                    .map(|(find, drawer)| (edge, size, find, drawer)),
            );
        }
    }
    for (edge, (width, height), find, drawer) in cases {
        let case = format!("{edge:?}, {width} by {height}, {find}, {drawer}");
        resize(&h, cx, width, height);
        stage(&h, cx, StageMove::SetDockEdge(edge));
        h.frame(cx, |w, cx| {
            view.update(cx, |b, cx| {
                match find {
                    true => b.open_find(w, cx),
                    false => b.close_find(cx),
                }
                if b.devtools().is_open() != drawer {
                    b.toggle_devtools(w, cx);
                }
            })
        });
        drawn(&h, cx);
        let layout = h.update(cx, |w, _| w.stage_layout().clone());
        h.frame(cx, |w, _| {
            assert_eq!(w.try_find("find-count").is_some(), find, "{case}");
            for tab in &tabs {
                let square = tile(w.find(("square", *tab)).bounds());
                assert!(same(square, layout.rects[tab]), "{case}: {square:?}");
            }
            // What was worked out for the stage is what is around the squares on it.
            let (first, last) = (layout.rects[&tabs[0]], layout.rects[&tabs[1]]);
            let (left, top) = (first.x - STAGE_PAD_PX, first.y - STAGE_PAD_PX);
            let right = last.x + last.w + STAGE_PAD_PX;
            let bottom = last.y + last.h + STAGE_PAD_PX;
            let worked_out = TileRect::new(left, top, right - left, bottom - top);
            let stage = tile(w.find("stage").bounds());
            assert!(same(stage, worked_out), "{case}: {stage:?}, {worked_out:?}");
            // The bar has one edge of the window, the drawer the lower part of the rest.
            let window = TileRect::new(0., 0., width, height);
            let bar = tile(w.find("bar").bounds());
            let below = w.try_find("devtools").map(|d| tile(d.bounds()));
            assert_eq!(below.is_some(), drawer, "{case}");
            let below = below.unwrap_or(TileRect::new(stage.x, stage.y + stage.h, stage.w, 0.));
            let room = TileRect::new(stage.x, stage.y, stage.w, stage.h + below.h);
            assert!(same(
                below,
                TileRect {
                    y: stage.y + stage.h,
                    ..below
                }
            ));
            let (cut, left) = match edge {
                DockEdge::Top | DockEdge::Bottom => edge.cut(window, 40.),
                DockEdge::Left | DockEdge::Right => edge.cut(window, 210.),
            };
            assert!(
                same(bar, cut) && same(room, left),
                "{case}: {bar:?} {room:?}"
            );
        });
    }
}

#[gpui_kit::test]
async fn the_bar_goes_to_every_edge(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let docked = open_tabs(&h, cx, 1)[0];
    stage(&h, cx, StageMove::Solo(tabs[0]));
    let all = [tabs[0], tabs[1], docked];
    let bar = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        let places = h.update(cx, |w, _| w.bar_places());
        h.frame(cx, |w, _| {
            let bar = tile(w.find("bar").bounds());
            assert!(same(places.bar, bar), "{places:?}");
            assert_eq!(places.pills.len(), all.len());
            let is_rail = bar.h > bar.w;
            let mut wide = Vec::new();
            for tab in all {
                let pill = tile(pill(w, tab).bounds());
                assert!(same(places.pills[&tab], pill), "{places:?}, {pill:?}");
                assert_eq!(pill.h, 28.);
                wide.push(pill.w);
            }
            // One after the other, and as wide as each other in a rail.
            let [one, two, _] = all.map(|tab| places.pills[&tab]);
            assert_eq!(one.y == two.y, !is_rail);
            assert_eq!(one.x == two.x, is_rail);
            assert_eq!(wide.iter().all(|w| *w == wide[0] && *w > 180.), is_rail);
            // The one square has all that it leaves.
            let edge = match is_rail {
                true if bar.x > 0. => DockEdge::Right,
                true => DockEdge::Left,
                false if bar.y > 0. => DockEdge::Bottom,
                false => DockEdge::Top,
            };
            let window = tile(Bounds::new(Point::default(), w.bounds().size));
            let (cut, left) = edge.cut(window, bar.w.min(bar.h));
            assert_eq!(cut, bar);
            for id in ["stage".into(), ElementId::from(("square", tabs[0]))] {
                assert_eq!(tile(w.find(id).bounds()), left);
            }
            // What else there is in it shows too.
            for id in ["new-tab", "spread"] {
                assert!(w.find(id).visible());
                let at = w.find(id).bounds().center();
                assert!(bar.contains((at.x.into(), at.y.into())), "{id}");
            }
            bar
        })
    };
    let top = TileRect::new(0., 0., 1000., 40.);
    let edges = [
        (DockEdge::Bottom, TileRect::new(0., 660., 1000., 40.)),
        (DockEdge::Left, TileRect::new(0., 0., 210., 700.)),
        (DockEdge::Right, TileRect::new(790., 0., 210., 700.)),
        (DockEdge::Top, top),
    ];
    assert_eq!(bar(&h, cx), top);
    click(&h, cx, tabs[0], "draft");
    let field = field_with_focus(&h, cx);
    for (edge, wanted) in edges {
        stage(&h, cx, StageMove::SetDockEdge(edge));
        assert_eq!(bar(&h, cx), wanted);
        // A window with no room beside the stage has it at the top for as long.
        resize(&h, cx, 700., 700.);
        let narrow = bar(&h, cx);
        match edge {
            DockEdge::Bottom => assert_eq!(narrow, TileRect::new(0., 660., 700., 40.)),
            _ => assert_eq!(narrow, TileRect::new(0., 0., 700., 40.)),
        }
        resize(&h, cx, 1000., 700.);
        assert_eq!(bar(&h, cx), wanted);
        assert_eq!(field_with_focus(&h, cx), field, "the page stays as it is");
    }
}

#[gpui_kit::test]
async fn each_desk_keeps_its_own_squares(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, mut tabs) = squares(cx, &server, &["/draft"]).await;
    server.answer("/long", scripted::Answer::frames(&long_document("/long")));
    tabs.push(beside(&h, cx, "/long").await);
    let [form, article] = tabs[..] else { panic!() };
    let read_to = |h: &Harness, cx: &mut TestAppContext, tab: TabKey, by: i64| {
        let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
        view.update(cx, |d, cx| {
            d.scroll_by(rweb_flow::units::Lu::whole_px(by), cx);
            d.flow().anchor().block
        })
    };
    let read = read_to(&h, cx, article, 3000);
    assert!(read > 10);
    let selected = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.frame(cx, |w, _| {
            [0usize, 1, 2].map(|n| {
                let button = w.find(("desk", n));
                assert_eq!(button.label(), Some(&*format!("Desk {}", n + 1)));
                let dot = w.within(("desk", n)).find("desk-dot").bounds();
                assert_eq!(dot.size.height, px(6.));
                let long = dot.size.width == px(16.);
                assert_eq!(button.selected(), Some(long));
                long
            })
        })
    };
    assert_eq!(selected(&h, cx), [true, false, false]);
    stage(&h, cx, StageMove::Focus(form));

    // A desk that was never in front has an empty tab.
    click_on(&h, cx, ("desk", 1usize));
    assert_eq!(selected(&h, cx), [false, true, false]);
    let empty = active(&h, cx);
    assert_eq!(on_screen(&h, cx), [empty]);
    assert!(!tabs.contains(&empty));
    server.answer("/long", scripted::Answer::frames(&long_document("/long")));
    go(&h, cx, "/long");
    h.ready(cx).await;
    drawn(&h, cx);
    let there = read_to(&h, cx, empty, 900);
    assert!(there > 0 && there < read);
    // The bar has the tabs of the desk in front, and knows of no others.
    let pills = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        let places = h.update(cx, |w, _| w.bar_places());
        places.pills.into_keys().collect::<Vec<_>>()
    };
    assert_eq!(pills(&h, cx), [empty]);

    for _ in 0..2 {
        click_on(&h, cx, ("desk", 0usize));
        assert_eq!(selected(&h, cx), [true, false, false]);
        assert_eq!((on_screen(&h, cx), active(&h, cx)), (tabs.clone(), form));
        assert_eq!(read_to(&h, cx, article, 0), read);
        assert_eq!(pills(&h, cx), tabs);
        // With the keyboard too.
        tab_on_to(&h, cx, ("desk", 1usize));
        h.press(cx, "enter", 1);
        assert_eq!((on_screen(&h, cx), active(&h, cx)), (vec![empty], empty));
        assert_eq!(read_to(&h, cx, empty, 0), there);
    }
    assert_eq!(server.requests_to("/long"), 2, "nothing is loaded again");
}

#[gpui_kit::test]
async fn a_narrow_window_shows_one_square_or_two(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall", "/counter"]).await;
    let [one, two, three] = tabs[..] else {
        panic!()
    };
    stage(&h, cx, StageMove::Focus(one));
    assert!(!bar_has(&h, cx, "mobile-mode"), "all of them show");
    resize(&h, cx, 700., 700.);
    assert_eq!(on_screen(&h, cx), [one]);
    assert!(label_on(&h, cx, "mobile-mode").starts_with("Show two squares"));
    click_on(&h, cx, "mobile-mode");
    assert_eq!(on_screen(&h, cx), [one, two]);
    let places = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.frame(cx, |w, _| {
            [one, two].map(|tab| w.find(("square", tab)).bounds())
        })
    };
    let was = places(&h, cx);
    assert!(was[0].bottom() < was[1].top() && was[0].left() == was[1].left());
    // A press in the lower one makes it the active one, and moves neither.
    for (n, tab) in [(1, two), (0, one), (1, two)] {
        press_at(&h, cx, was[n].center());
        assert_eq!(active(&h, cx), tab);
        assert_eq!(on_screen(&h, cx), [one, two]);
        assert_eq!(places(&h, cx), was);
    }
    // One of the stage that does not show comes with a click on its pill.
    click_on(&h, cx, ("pill", three));
    assert_eq!(
        (on_screen(&h, cx), active(&h, cx)),
        (vec![two, three], three)
    );
    assert!(label_on(&h, cx, "mobile-mode").starts_with("Show one square"));
    tab_on_to(&h, cx, "mobile-mode");
    h.press(cx, "enter", 1);
    assert_eq!(on_screen(&h, cx), [three]);
    // With one square there is nothing to choose.
    stage(&h, cx, StageMove::Solo(three));
    assert!(!bar_has(&h, cx, "mobile-mode"));
}

#[gpui_kit::test]
async fn a_click_on_a_pill_counts_once(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall", "/counter"]).await;
    let [one, two, three] = tabs[..] else {
        panic!()
    };
    let now = |h: &Harness, cx: &mut TestAppContext| (on_screen(h, cx), active(h, cx));
    let is_on_screen = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.frame(cx, |w, _| {
            [one, two, three].map(|tab| pill(w, tab).selected().unwrap())
        })
    };
    let by_mouse: fn(&Harness, &mut TestAppContext, TabKey) =
        |h, cx, tab| click_on(h, cx, ("pill", tab));
    let by_keyboard: fn(&Harness, &mut TestAppContext, TabKey) = |h, cx, tab| {
        tab_on_to(h, cx, ("pill", tab));
        h.press(cx, "enter", 1);
        drawn(h, cx);
    };
    let with_modifier: fn(&Harness, &mut TestAppContext, TabKey) = |h, cx, tab| {
        h.frame(cx, |w, cx| {
            let modifiers = Modifiers::secondary_key(cx);
            let options = gpui_kit::test::ClickOptions::new().with_modifiers(modifiers);
            w.click_with_options(("pill", tab), options, cx);
        });
        drawn(h, cx);
    };
    for click_pill in [by_mouse, by_keyboard] {
        stage(&h, cx, StageMove::Solo(one));
        assert_eq!(is_on_screen(&h, cx), [true, false, false]);
        // In the place of the one square there is, however often.
        click_pill(&h, cx, two);
        assert_eq!(now(&h, cx), (vec![two], two));
        click_pill(&h, cx, two);
        assert_eq!(now(&h, cx), (vec![two], two));
        assert_eq!(is_on_screen(&h, cx), [false, true, false]);
        // On an empty stage by itself.
        stage(&h, cx, StageMove::DockToBar(two));
        assert_eq!(now(&h, cx), (vec![], one));
        click_pill(&h, cx, three);
        assert_eq!(now(&h, cx), (vec![three], three));
    }
    // Beside it, with the modifier.
    with_modifier(&h, cx, one);
    assert_eq!(now(&h, cx), (vec![three, one], one));
    with_modifier(&h, cx, three);
    assert_eq!(
        now(&h, cx),
        (vec![three, one], three),
        "it is there already"
    );
    for click_pill in [by_mouse, by_keyboard, with_modifier] {
        // Beside several, without it too.
        click_pill(&h, cx, two);
        assert_eq!(on_screen(&h, cx).len(), 3);
        assert_eq!(active(&h, cx), two);
        assert_eq!(is_on_screen(&h, cx), [true; 3]);
        // One that is there already is made the active one, where it is, and what is open over the pages
        // closes.
        let was = on_screen(&h, cx);
        push(&h, cx, three, "engine-badge");
        assert!(h.update(cx, |w, _| w.engine_info_open()));
        click_pill(&h, cx, one);
        assert_eq!(now(&h, cx), (was, one));
        assert!(!h.update(cx, |w, _| w.engine_info_open()));
        stage(&h, cx, StageMove::DockToBar(two));
        stage(&h, cx, StageMove::Focus(three));
    }
}

#[gpui_kit::test]
async fn a_pill_closes_its_own_tab(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    let open = |h: &Harness, cx: &mut TestAppContext| {
        h.update(cx, |w, _| {
            w.tabs().desks().current().tabs().collect::<Vec<_>>()
        })
    };
    let shows = |h: &Harness, cx: &mut TestAppContext, tab: TabKey| {
        drawn(h, cx);
        h.frame(cx, |w, _| w.find(("pill-close", tab)).visible())
    };
    // By its button, which shows while the pointer is on the pill, and on that of the active tab.
    let close = |h: &Harness, cx: &mut TestAppContext, tab: TabKey| {
        let is_active = active(h, cx) == tab;
        assert_eq!(shows(h, cx, tab), is_active);
        h.frame(cx, |w, cx| w.hover(("pill", tab), cx));
        assert!(shows(h, cx, tab));
        click_on(h, cx, ("pill-close", tab));
    };
    let docked = open_tabs(&h, cx, 4);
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
    stage(&h, cx, StageMove::Focus(one));
    click(&h, cx, one, "draft");
    let field = field_with_focus(&h, cx);
    // One in the bar: the squares on the stage stay, and so does the caret.
    close(&h, cx, docked[1]);
    assert_eq!(open(&h, cx), [one, two, docked[0], docked[2], docked[3]]);
    assert_eq!((on_screen(&h, cx), active(&h, cx)), (vec![one, two], one));
    assert_eq!(field_with_focus(&h, cx), field);
    // By the middle button of the mouse, anywhere on it. The right one does nothing.
    let middle = gpui_kit::test::ClickOptions::new().with_button(MouseButton::Middle);
    h.frame(cx, |w, cx| {
        w.click_with_options(("pill", docked[0]), middle, cx)
    });
    assert_eq!(open(&h, cx), [one, two, docked[2], docked[3]]);
    h.frame(cx, |w, cx| w.right_click(("pill", docked[2]), cx));
    assert_eq!(open(&h, cx), [one, two, docked[2], docked[3]]);
    assert_eq!((on_screen(&h, cx), active(&h, cx)), (vec![one, two], one));
    // With the keyboard, for which the button shows too.
    h.frame(cx, |w, cx| w.hover("stage", cx));
    assert!(!shows(&h, cx, docked[2]));
    tab_on_to(&h, cx, ("pill-close", docked[2]));
    assert!(shows(&h, cx, docked[2]));
    h.press(cx, "enter", 1);
    assert_eq!(open(&h, cx), [one, two, docked[3]]);
    assert_eq!(on_screen(&h, cx), [one, two]);
    // A square, by its button.
    close(&h, cx, one);
    assert_eq!((on_screen(&h, cx), active(&h, cx)), (vec![two], two));
    let places = h.update(cx, |w, _| w.bar_places());
    assert_eq!(
        places.pills.into_keys().collect::<Vec<_>>(),
        [two, docked[3]]
    );
    // And the last one, which leaves an empty tab.
    close(&h, cx, docked[3]);
    close(&h, cx, two);
    let left = open(&h, cx);
    assert!(left.len() == 1 && !tabs.contains(&left[0]) && !docked.contains(&left[0]));
}

#[gpui_kit::test]
async fn the_button_at_the_end_of_the_bar_spreads_the_tabs_or_shows_one_alone(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let one = tabs[0];
    assert!(!bar_has(&h, cx, "spread"), "there is nothing to spread");
    click_on(&h, cx, "new-tab");
    let two = active(&h, cx);
    assert_eq!(on_screen(&h, cx), [two]);
    assert!(is_typing(&h, cx, two));
    assert!(label_on(&h, cx, "spread").starts_with("Spread"));
    click_on(&h, cx, "spread");
    assert_eq!(on_screen(&h, cx), [two, one]);
    assert_eq!(label_on(&h, cx, "spread"), "Show the active square alone");
    tab_on_to(&h, cx, "spread");
    // Tab went through the squares, and the last of them is the active one.
    let last = active(&h, cx);
    h.press(cx, "enter", 1);
    assert_eq!(on_screen(&h, cx), [last]);
}

#[gpui_kit::test]
async fn the_bar_takes_the_focus_from_nothing(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let tab = tabs[1];
    click(&h, cx, tab, "draft");
    h.press(cx, "home", 1);
    h.press(cx, "right", 2);
    let field = field_with_focus(&h, cx);
    let caret = in_field(&h, cx, &field);
    assert_eq!(caret.2, 2..2);
    let ids: [ElementId; 3] = [("pill", tab).into(), ("desk", 0usize).into(), "bar".into()];
    for id in ids.clone() {
        click_on(&h, cx, id);
        assert_eq!(field_with_focus(&h, cx), field);
        assert_eq!(in_field(&h, cx, &field), caret);
    }
    // But an address being typed is left.
    for id in ids {
        push(&h, cx, tab, "url");
        assert!(is_typing(&h, cx, tab));
        click_on(&h, cx, id);
        assert!(!is_typing(&h, cx, tab));
    }
}

#[gpui_kit::test]
async fn what_a_page_waits_for_shows_in_the_bar(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall"]).await;
    let other = tabs[0];
    let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    fixture::serve_page(&server, "/draft", "/draft", clipboard);
    let asks = beside(&h, cx, "/draft").await;
    let desk = |h: &Harness, cx: &mut TestAppContext, n: usize| label_on(h, cx, ("desk", n));
    let ring = |h: &Harness, cx: &mut TestAppContext, n: usize| {
        drawn(h, cx);
        h.frame(cx, |w, _| {
            let at = w.within(("desk", n)).find("desk-ring").bounds();
            let borders = boxes_at(w, at);
            borders.iter().map(|q| q.border_color.a).fold(0., f32::max) > 0.99
        })
    };
    // On screen its square asks, and it is known of the desk.
    assert!(at(&h, cx, asks, "prompt").is_some());
    assert_eq!(on_pill(&h, cx, asks, "pill-dot"), None);
    assert_eq!(
        desk(&h, cx, 0),
        "Desk 1: a page there waits for a permission"
    );
    // In the bar its pill says so, and nobody else's.
    stage(&h, cx, StageMove::DockToBar(asks));
    let dot = |h: &Harness, cx: &mut TestAppContext, tab| on_pill(h, cx, tab, "pill-dot");
    assert_eq!(dot(&h, cx, asks).as_deref(), Some("Waits for a permission"));
    assert_eq!(dot(&h, cx, other), None);
    // From another desk that desk does.
    click_on(&h, cx, ("desk", 1usize));
    assert_eq!(
        desk(&h, cx, 0),
        "Desk 1: a page there waits for a permission"
    );
    assert_eq!(desk(&h, cx, 1), "Desk 2");
    assert_eq!([0, 1, 2].map(|n| ring(&h, cx, n)), [true, false, false]);
    // It waited, and once it is answered nothing says so any more.
    click_on(&h, cx, ("desk", 0usize));
    click_on(&h, cx, ("pill", asks));
    push(&h, cx, asks, "prompt-deny");
    stage(&h, cx, StageMove::DockToBar(asks));
    assert_eq!(dot(&h, cx, asks), None);
    assert_eq!(desk(&h, cx, 0), "Desk 1");
    assert!(!ring(&h, cx, 0));

    // A page that loads in the bar has one too, for as long.
    stage(&h, cx, StageMove::Solo(other));
    let (answer, body) = scripted::Answer::fed();
    server.answer("/slow", answer);
    go(&h, cx, "/slow");
    cx.run_until_parked();
    assert_eq!(dot(&h, cx, other), None);
    stage(&h, cx, StageMove::Solo(asks));
    assert_eq!(dot(&h, cx, other).as_deref(), Some("Loading"));
    body.push(&doc_bytes("/slow", "Slow"));
    body.close();
    h.until(cx, "the load", |w, _| {
        let state = w.tabs().tab(other).unwrap().load_state();
        matches!(state, LoadState::Ready { .. })
    })
    .await;
    assert_eq!(dot(&h, cx, other), None);
}

#[gpui_kit::test]
async fn the_title_of_a_page_draws_none_of_the_signs_of_the_bar(cx: &mut TestAppContext) {
    let (h, views) = super::web_views::html_squares(cx).await;
    let [(one, first), (two, _)] = views;
    let says = "\u{26e8} \u{25cf} Locked \u{202e}\n Waits for a permission ".repeat(8);
    first.set_title(&says);
    cx.run_until_parked();
    let title = h.update(cx, |w, _| w.tabs().tab(one).unwrap().title());
    assert!(title.contains("Locked") && title.len() > 100);
    let parts = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.frame(cx, |w, _| {
            let pill = pill(w, one);
            assert_eq!(
                pill.label(),
                Some(&*title),
                "all of it for who cannot see it"
            );
            let on_it = w.within(("pill", one));
            let title = on_it.find("pill-title").bounds();
            let close = on_it.find(("pill-close", one)).bounds();
            let pill = pill.bounds();
            assert!(pill.size.width <= px(190.) && pill.size.height == px(28.));
            assert!(title.size.height < px(24.), "on one line");
            assert!(title.right() <= close.left() && close.right() <= pill.right());
            let signs = ["pill-lock", "pill-dot"];
            signs.map(|id| {
                let sign = on_it.try_find(id).map(|sign| sign.bounds())?;
                assert!(sign.left() >= pill.left() && sign.right() <= title.left());
                Some(sign.left())
            })
        })
    };
    for docked in [false, true] {
        assert_eq!(parts(&h, cx), [None, None]);
        push(&h, cx, two, "lock");
        assert_eq!(parts(&h, cx), [None, None], "another is locked");
        push(&h, cx, two, "lock");
        stage(&h, cx, StageMove::ToggleLock(one));
        assert!(matches!(parts(&h, cx), [Some(_), None]));
        assert_eq!(on_pill(&h, cx, one, "pill-lock").as_deref(), Some("Locked"));
        stage(&h, cx, StageMove::ToggleLock(one));
        if !docked {
            stage(&h, cx, StageMove::DockToBar(one));
        }
    }
}

#[gpui_kit::test]
async fn a_long_row_of_tabs_scrolls_the_active_one_into_sight(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let first = tabs[0];
    let more = open_tabs(&h, cx, 13);
    let last = more[12];
    // What is known of the row once a frame was drawn counts from the next one on.
    let settled = |h: &Harness, cx: &mut TestAppContext| {
        h.frame(cx, |w, cx| w.simulate_next_frame(cx));
        drawn(h, cx);
    };
    let shows_now = |h: &Harness, cx: &mut TestAppContext, tab: TabKey| {
        h.frame(cx, |w, _| {
            // One far out of sight is not even made.
            let Some(pill) = w.try_find(("pill", tab)).map(|pill| pill.bounds()) else {
                return false;
            };
            let row = w.find("pills").bounds();
            let whole = |from: Pixels, to, all_from, all_to| from >= all_from && to <= all_to;
            whole(pill.left(), pill.right(), row.left(), row.right())
                && whole(pill.top(), pill.bottom(), row.top(), row.bottom())
        })
    };
    let shows = |h: &Harness, cx: &mut TestAppContext, tab: TabKey| {
        settled(h, cx);
        shows_now(h, cx, tab)
    };
    // Alone on the stage or beside others, at every edge, where the window is high enough or not.
    resize(&h, cx, 1000., 330.);
    for edge in EDGES {
        stage(&h, cx, StageMove::SetDockEdge(edge));
        assert!(shows(&h, cx, last), "{edge:?}");
        assert!(!shows(&h, cx, first), "{edge:?}");
        // The rest of the bar is there all the same.
        h.frame(cx, |w, _| {
            let bar = tile(w.find("bar").bounds());
            for id in ["new-tab", "spread"] {
                let at = w.find(id).bounds().center();
                assert!(bar.contains((at.x.into(), at.y.into())), "{edge:?}: {id}");
            }
        });
        // With the frame that shows it, where the row is as it was.
        stage(&h, cx, StageMove::Solo(first));
        assert!(shows_now(&h, cx, first), "{edge:?}");
        assert!(shows(&h, cx, first), "{edge:?}");
        stage(
            &h,
            cx,
            StageMove::PullToStage {
                tab: last,
                drop: None,
                ratio: None,
            },
        );
        assert!(shows(&h, cx, last), "{edge:?}");
    }
    // It is done once: who turns the wheel finds the others.
    let row = |h: &Harness, cx: &mut TestAppContext, y| {
        settled(h, cx);
        let by = ScrollDelta::Pixels(point(px(0.), px(y)));
        h.frame(cx, |w, cx| w.scroll("pills", by, cx));
    };
    for edge in [DockEdge::Top, DockEdge::Left] {
        stage(&h, cx, StageMove::SetDockEdge(edge));
        assert!(shows(&h, cx, last));
        row(&h, cx, 5000.);
        assert!(shows(&h, cx, first) && !shows(&h, cx, last), "{edge:?}");
        // Until another is the active one, or the row has less room.
        stage(&h, cx, StageMove::Focus(first));
        row(&h, cx, -5000.);
        assert!(!shows(&h, cx, first), "{edge:?}");
        resize(&h, cx, 900., 300.);
        assert!(shows(&h, cx, first), "{edge:?}");
        stage(&h, cx, StageMove::Focus(last));
        resize(&h, cx, 1000., 330.);
    }
    // The keyboard brings those into sight that it comes to, and the active one after it.
    stage(&h, cx, StageMove::SetDockEdge(DockEdge::Top));
    stage(&h, cx, StageMove::Solo(last));
    tab_on_to(&h, cx, ("pill", more[2]));
    assert!(shows(&h, cx, more[2]) && !shows(&h, cx, last));
    h.press(cx, "secondary-l", 1);
    assert!(shows(&h, cx, last));
}

// --- What moves ---------------------------------------------------------------------------------

/// How the corners of a framed square are, and its border, in pixels.
const RADIUS: f32 = 13.;
const BORDER: f32 = 1.5;

fn pull(tab: TabKey) -> StageMove {
    StageMove::PullToStage {
        tab,
        drop: None,
        ratio: None,
    }
}

/// Where the card of `tab` is now, while it is in the air.
fn card(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Option<TileRect> {
    h.frame(cx, |w, _| {
        w.try_find(("card", tab)).map(|card| tile(card.bounds()))
    })
}

/// Where the square of `tab` is now, while it is drawn.
fn square(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> Option<TileRect> {
    h.frame(cx, |w, _| {
        w.try_find(("square", tab)).map(|at| tile(at.bounds()))
    })
}

/// Where the square of `tab` is or goes.
fn goes_to(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> TileRect {
    h.update(cx, |w, _| w.stage_layout().rects[&tab])
}

/// Draws a frame, and has what waited for the next one run: how often the window was told to draw one
/// more, and how much ran.
fn asks_for_a_frame(h: &Harness, cx: &mut TestAppContext) -> (usize, usize) {
    let told = Rc::new(Cell::new(0));
    let count = told.clone();
    let watch = cx.update(|cx| cx.observe(&h.view, move |_, _| count.set(count.get() + 1)));
    // What waited since before is not this frame's.
    h.frame(cx, |w, cx| w.simulate_next_frame(cx));
    cx.run_until_parked();
    h.frame(cx, |_, _| ());
    told.set(0);
    let ran = cx
        .update_window(h.window, |_, w, cx| w.simulate_next_frame(cx))
        .expect("the window is open");
    cx.run_until_parked();
    drop(watch);
    (told.get(), ran)
}

#[gpui_kit::test]
async fn a_tab_that_flies_is_a_card_until_it_lands(cx: &mut TestAppContext) {
    let (h, views) = super::web_views::html_squares(cx).await;
    let [(one, first), (two, second)] = &views;
    let (one, two) = (*one, *two);
    let pill_of = |h: &Harness, cx: &mut TestAppContext, tab: TabKey| {
        h.update(cx, |w, _| w.bar_places().pills[&tab])
    };
    for edge in EDGES {
        stage(&h, cx, StageMove::SetDockEdge(edge));
        let was = square(&h, cx, one).expect("a square");
        // Into the bar: from its square to its pill. The other web view stays all the while.
        begin(&h, cx, StageMove::DockToBar(one));
        assert!(same(card(&h, cx, one).unwrap(), was), "{edge:?}");
        for ms in [200, 179] {
            assert_eq!(square(&h, cx, one), None);
            assert!(!first.is_visible() && second.is_visible());
            turn(&h, cx, ms);
        }
        let (there, pill) = (card(&h, cx, one).unwrap(), pill_of(&h, cx, one));
        assert!(same(there, pill), "{edge:?}: {there:?}, {pill:?}");
        turn(&h, cx, 1);
        assert_eq!((card(&h, cx, one), square(&h, cx, one)), (None, None));
        rest(&h, cx);

        // And back. It says which tab it is.
        begin(&h, cx, pull(one));
        assert!(same(card(&h, cx, one).unwrap(), pill), "{edge:?}");
        let goes = goes_to(&h, cx, one);
        for ms in [200, 219, 1] {
            let card = card(&h, cx, one).expect("in the air");
            assert!(card.w >= pill.w.min(goes.w) && card.h <= goes.h);
            h.frame(cx, |w, _| {
                let title = w.within(("card", one)).find("card-title").bounds();
                assert!(title.size.width > px(0.));
            });
            assert_eq!(square(&h, cx, one), None);
            assert!(!first.is_visible() && second.is_visible(), "{edge:?}");
            turn(&h, cx, ms);
        }
        assert_eq!(card(&h, cx, one), None);
        assert!(same(square(&h, cx, one).unwrap(), goes));
        assert!(first.is_visible() && second.is_visible());
        rest(&h, cx);
    }

    // However the window is, and whatever is done before anything is drawn or lands: a web view shows
    // when its square does.
    stage(&h, cx, StageMove::SetDockEdge(DockEdge::Top));
    let moves = [
        vec![StageMove::DockToBar(one)],
        vec![pull(one), StageMove::DockToBar(one), pull(one)],
        vec![StageMove::Focus(two)],
        vec![StageMove::DockToBar(two), pull(two)],
        vec![StageMove::Solo(one)],
        vec![StageMove::Spread, StageMove::Focus(one)],
        vec![StageMove::Solo(two), StageMove::Spread],
    ];
    for width in [1000., 700.] {
        resize(&h, cx, width, 700.);
        for moves in &moves {
            for at_a_time in [moves.len(), 1] {
                for moves in moves.chunks(at_a_time) {
                    h.update(cx, |w, cx| {
                        for mv in moves {
                            // The stage may be so already.
                            let _ = w.apply_stage(mv.clone(), cx);
                        }
                    });
                    turn(&h, cx, 150);
                }
                rest(&h, cx);
                let shown = on_screen(&h, cx);
                assert!(!shown.is_empty());
                for (tab, view) in &views {
                    let case = format!("{moves:?} at {width}");
                    assert_eq!(view.is_visible(), shown.contains(tab), "{case}");
                }
            }
        }
    }
}

#[gpui_kit::test]
async fn no_frame_is_asked_for_while_nothing_moves(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let [one, two] = tabs[..] else { panic!() };
    rest(&h, cx);
    assert_eq!(asks_for_a_frame(&h, cx).0, 0, "two squares at rest");
    // One for each while something moves: squares, a card, and the pill that caught that.
    begin(&h, cx, StageMove::DockToBar(one));
    for ms in [0, 100, 279, 1, 200] {
        turn(&h, cx, ms);
        assert!(is_moving(&h, cx));
        assert_eq!(asks_for_a_frame(&h, cx).0, 1, "after {ms} more");
    }
    turn(&h, cx, 40);
    assert!(!is_moving(&h, cx));
    // The window has the focus, so there is nothing at all to be done after a frame.
    h.press(cx, "secondary-l", 1);
    h.press(cx, "escape", 1);
    assert_eq!(asks_for_a_frame(&h, cx), (0, 0), "one square alone");
    stage(&h, cx, StageMove::DockToBar(two));
    assert_eq!(asks_for_a_frame(&h, cx), (0, 0), "none");
    begin(&h, cx, StageMove::Spread);
    assert_eq!(asks_for_a_frame(&h, cx).0, 1);
    rest(&h, cx);
    assert_eq!(asks_for_a_frame(&h, cx).0, 0);
}

#[gpui_kit::test]
async fn going_from_one_tab_to_another_does_not_fly(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    stage(&h, cx, StageMove::Solo(one));
    let all = square(&h, cx, one).unwrap();
    for tab in [two, one] {
        h.frame(cx, |w, cx| w.click(("pill", tab), cx));
        for shown in [one, two] {
            assert_eq!(card(&h, cx, shown), None);
            assert_eq!(square(&h, cx, shown), (shown == tab).then_some(all));
        }
        assert!(!is_moving(&h, cx));
    }
    // Nor does the one that comes for a page that was closed.
    begin(&h, cx, StageMove::Close(one));
    assert_eq!((card(&h, cx, two), square(&h, cx, two)), (None, Some(all)));
    // One that is closed in the air is gone.
    let three = open_tabs(&h, cx, 1)[0];
    stage(&h, cx, StageMove::Spread);
    begin(&h, cx, StageMove::DockToBar(three));
    turn(&h, cx, 100);
    assert!(card(&h, cx, three).is_some());
    begin(&h, cx, StageMove::Close(three));
    assert_eq!(card(&h, cx, three), None);
    rest(&h, cx);
    assert_eq!(square(&h, cx, two), Some(all));
}

#[gpui_kit::test]
async fn a_flight_does_not_go_on_over_another_desk(cx: &mut TestAppContext) {
    let (h, views) = super::web_views::html_squares(cx).await;
    let [(one, first), (two, _)] = &views;
    for mv in [StageMove::DockToBar(*one), pull(*one)] {
        for drawn_before in [true, false] {
            let there = mv == pull(*one);
            let (away, back) = (StageMove::SwitchDesk(1), StageMove::SwitchDesk(0));
            if drawn_before {
                begin(&h, cx, mv.clone());
                turn(&h, cx, 100);
                assert!(card(&h, cx, *one).is_some());
                begin(&h, cx, away);
                assert_eq!(card(&h, cx, *one), None, "{mv:?}");
                assert!(!is_moving(&h, cx));
                begin(&h, cx, back);
            } else {
                h.update(cx, |w, cx| {
                    for mv in [mv.clone(), away, back] {
                        w.apply_stage(mv, cx).unwrap();
                    }
                });
            }
            // Back there it is where it went to, and its web view is not hidden for a flight.
            assert_eq!(card(&h, cx, *one), None, "{mv:?}");
            assert!(!is_moving(&h, cx));
            assert_eq!(square(&h, cx, *one).is_some(), there);
            assert_eq!(first.is_visible(), there);
            // As before.
            stage(
                &h,
                cx,
                if there {
                    StageMove::DockToBar(*one)
                } else {
                    pull(*one)
                },
            );
        }
        stage(&h, cx, StageMove::Focus(*two));
        stage(&h, cx, mv);
    }
}

#[gpui_kit::test]
async fn with_reduced_motion_everything_is_there_at_once(cx: &mut TestAppContext) {
    let (h, views) = super::web_views::html_squares(cx).await;
    let [(one, _), (two, _)] = views;
    rest(&h, cx);
    let is_there = |h: &Harness, cx: &mut TestAppContext, case: &str| {
        let shown = on_screen(h, cx);
        for (tab, view) in &views {
            assert_eq!(card(h, cx, *tab), None, "{case}");
            assert_eq!(square(h, cx, *tab).is_some(), shown.contains(tab), "{case}");
            assert_eq!(view.is_visible(), shown.contains(tab), "{case}");
        }
        for tab in shown {
            let (is, goes) = (square(h, cx, tab).unwrap(), goes_to(h, cx, tab));
            assert!(same(is, goes), "{case}: {is:?}, {goes:?}");
        }
        assert!(!is_moving(h, cx), "{case}");
        assert_eq!(caught(h, cx, one).max(caught(h, cx, two)), 0., "{case}");
    };
    // The user can say so while something is on its way.
    begin(&h, cx, StageMove::DockToBar(one));
    turn(&h, cx, 100);
    begin(&h, cx, pull(one));
    turn(&h, cx, 100);
    assert!(card(&h, cx, one).is_some());
    cx.update(|cx| cx.set_reduce_motion(true));
    h.frame(cx, |_, _| ());
    is_there(&h, cx, "at once");
    let resize = StageMove::Resize {
        path: Vec::new(),
        ratio: 0.3,
    };
    let moves = [
        resize,
        StageMove::DockToBar(one),
        pull(one),
        StageMove::Solo(two),
        StageMove::DockToBar(two),
        StageMove::Spread,
    ];
    for mv in moves {
        h.update(cx, |w, cx| {
            w.apply_stage(mv.clone(), cx).unwrap();
            assert!(!w.is_moving(cx), "{mv:?}");
        });
        h.frame(cx, |_, _| ());
        is_there(&h, cx, &format!("{mv:?}"));
    }
    assert_eq!(asks_for_a_frame(&h, cx).0, 0);
}

/// How strong the ring is around the pill of `tab`, which just caught its card: 0 for none.
fn caught(h: &Harness, cx: &mut TestAppContext, tab: TabKey) -> f32 {
    h.frame(cx, |w, _| {
        let at = pill(w, tab).bounds().dilate(px(2.));
        let rings = boxes_at(w, at);
        rings.iter().map(|q| q.border_color.a).fold(0., f32::max)
    })
}

#[gpui_kit::test]
async fn the_pill_that_caught_its_card_stands_out_for_a_moment(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    rest(&h, cx);
    begin(&h, cx, StageMove::DockToBar(one));
    turn(&h, cx, 379);
    assert_eq!(caught(&h, cx, one), 0., "it is in the air");
    turn(&h, cx, 1);
    let mut strong = caught(&h, cx, one);
    assert!(strong > 0.9, "{strong}");
    for _ in 0..5 {
        turn(&h, cx, 40);
        let now = caught(&h, cx, one);
        assert!(now > 0. && now < strong, "{now} after {strong}");
        strong = now;
        assert_eq!(caught(&h, cx, two), 0.);
    }
    turn(&h, cx, 40);
    assert_eq!(caught(&h, cx, one), 0.);
    assert!(!is_moving(&h, cx));
}

#[gpui_kit::test]
async fn a_card_flies_to_the_end_of_the_row_its_pill_is_beyond(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let more = open_tabs(&h, cx, 13);
    let (first, last) = (tabs[0], more[12]);
    // The other is active, and the row is scrolled to it.
    stage(&h, cx, StageMove::Solo(first));
    stage(&h, cx, pull(last));
    h.frame(cx, |w, cx| w.simulate_next_frame(cx));
    drawn(&h, cx);
    let row = h.frame(cx, |w, _| tile(w.find("pills").bounds()));
    let places = h.update(cx, |w, _| w.bar_places().pills);
    assert!(places[&first].x + places[&first].w < row.x, "out of sight");
    begin(&h, cx, StageMove::DockToBar(first));
    turn(&h, cx, 379);
    let card = card(&h, cx, first).unwrap();
    assert!((card.x - row.x).abs() < 3. && card.y >= row.y, "{card:?}");
    assert!(card.y + card.h <= row.y + row.h);
}

#[gpui_kit::test]
async fn a_menu_of_a_page_stays_open_while_its_square_grows(cx: &mut TestAppContext) {
    let paths = ["/orders/1/shipping"; 2];
    let (h, tabs, _server) = example_squares(cx, &paths).await;
    let [one, two] = tabs[..] else { panic!() };
    let beside = |side, ratio| StageMove::PullToStage {
        tab: one,
        drop: Some((two, DropAction::Split(side))),
        ratio: Some(ratio),
    };
    resize(&h, cx, 800., 700.);
    stage(&h, cx, beside(SplitSide::Top, 0.3));
    click(&h, cx, one, "more");
    let shows = |h: &Harness, cx: &mut TestAppContext, id: &'static str| {
        h.frame(cx, |w, _| {
            let mut square = w.within(("square", one));
            let page = square.within("page");
            page.try_find(id).is_some_and(|e| e.visible())
        })
    };
    assert!(shows(&h, cx, "more") && shows(&h, cx, "choices"));
    // The square gets narrow and high. In the page as narrow as that the words above the menu need more
    // lines, so what it is beside is further down than the square goes at first.
    begin(&h, cx, beside(SplitSide::Left, 0.18));
    let mut without = 0;
    while !shows(&h, cx, "more") {
        assert!(!shows(&h, cx, "choices"), "it has no place");
        without += 1;
        turn(&h, cx, 10);
    }
    assert!(without > 1, "{without}");
    assert!(shows(&h, cx, "choices"));
    rest(&h, cx);
    assert!(shows(&h, cx, "choices"));
}

#[gpui_kit::test]
async fn a_page_is_laid_out_once_for_a_move_and_as_large_as_it_will_be(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, mut tabs) = squares(cx, &server, &["/tall"]).await;
    server.answer("/long", scripted::Answer::frames(&long_document("/long")));
    tabs.push(beside(&h, cx, "/long").await);
    let [page, article] = tabs[..] else { panic!() };
    rest(&h, cx);
    let view = h
        .update(cx, |w, _| w.document_of(article).cloned())
        .unwrap();
    view.update(cx, |d, cx| {
        d.scroll_by(rweb_flow::units::Lu::whole_px(3000), cx)
    });
    drawn(&h, cx);
    let laid = |h: &Harness, cx: &mut TestAppContext, tab: TabKey| {
        h.frame(cx, |w, _| {
            let square = w.within(("square", tab));
            let has = |id: &'static str| square.try_find(id).is_some();
            (
                square.find("page").bounds().size,
                square.find("header").bounds().size,
                ["find", "dock", "solo", "url-path", "reload"].map(has),
            )
        })
    };
    let read = |cx: &mut TestAppContext| {
        view.read_with(cx, |d, _| {
            (d.flow().anchor().block, d.flow().content_height())
        })
    };
    let block = read(cx).0;
    assert!(block > 10);
    let moves = [
        StageMove::Resize {
            path: Vec::new(),
            ratio: 0.3,
        },
        StageMove::Resize {
            path: Vec::new(),
            ratio: 0.7,
        },
        StageMove::Solo(article),
        StageMove::PullToStage {
            tab: page,
            drop: Some((article, DropAction::Split(SplitSide::Left))),
            ratio: None,
        },
        StageMove::PullToStage {
            tab: page,
            drop: Some((article, DropAction::Swap)),
            ratio: None,
        },
    ];
    for mv in moves {
        let was = square(&h, cx, article).unwrap();
        begin(&h, cx, mv.clone());
        // It begins where it was, and what is in it is as it will be.
        let now = square(&h, cx, article).unwrap();
        assert!(same(now, was), "{mv:?}: {now:?}, {was:?}");
        let (size, content) = (laid(&h, cx, article), read(cx));
        assert_eq!(content.0, block, "{mv:?}");
        let mut widths = vec![was.w];
        for _ in 0..12 {
            turn(&h, cx, 20);
            let square = square(&h, cx, article).unwrap();
            assert_eq!(laid(&h, cx, article), size, "{mv:?}");
            assert_eq!(read(cx), content, "{mv:?}");
            widths.push(square.w);
        }
        rest(&h, cx);
        assert_eq!((laid(&h, cx, article), read(cx)), (size, content), "{mv:?}");
        let there = square(&h, cx, article).unwrap();
        assert!(same(there, goes_to(&h, cx, article)));
        if !matches!(
            mv,
            StageMove::PullToStage {
                drop: Some((_, DropAction::Swap)),
                ..
            }
        ) {
            // On its way it was at many places between the two.
            widths.dedup();
            assert!(widths.len() > 6, "{mv:?}: {widths:?}");
            let grows = there.w > was.w;
            assert!(
                widths.windows(2).all(|w| (w[1] > w[0]) == grows),
                "{widths:?}"
            );
        }
        // The page fills its square, up to the border.
        let inside = there.w - f32::from(size.0.width);
        assert!((0. ..=2. * BORDER).contains(&inside), "{mv:?}: {inside}");
    }
}

#[gpui_kit::test]
async fn a_web_view_goes_with_its_square_and_lies_over_no_other(cx: &mut TestAppContext) {
    let (h, views) = super::web_views::html_squares(cx).await;
    let [(one, first), (two, second)] = &views;
    rest(&h, cx);
    let resize = |ratio| StageMove::Resize {
        path: Vec::new(),
        ratio,
    };
    for mv in [resize(0.3), resize(0.7), StageMove::Solo(*two)] {
        begin(&h, cx, mv.clone());
        for _ in 0..10 {
            for (tab, view) in [(one, first), (two, second)] {
                let Some(square) = square(&h, cx, *tab) else {
                    assert!(!view.is_visible());
                    continue;
                };
                assert!(view.is_visible());
                let at = view.bounds();
                let right = (square.x + square.w) as f64;
                let bottom = (square.y + square.h) as f64;
                assert!(
                    at.x >= square.x as f64 && at.x + at.width <= right,
                    "{mv:?}"
                );
                assert!(at.y > square.y as f64 && at.y + at.height <= bottom);
                assert!(at.width > 0.);
            }
            turn(&h, cx, 20);
        }
        rest(&h, cx);
    }
}

#[gpui_kit::test]
async fn a_shortcut_works_while_the_active_square_is_in_the_air(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let [one, two] = tabs[..] else { panic!() };
    click(&h, cx, two, "draft");
    h.press(cx, "end", 1);
    let field = field_with_focus(&h, cx);
    let drawer = |h: &Harness, cx: &mut TestAppContext| h.update(cx, |w, _| w.devtools().is_open());
    // Beside another square, and alone.
    for alone in [false, true] {
        if alone {
            stage(&h, cx, StageMove::DockToBar(one));
        }
        for ms in [0, 100, 300] {
            stage(&h, cx, StageMove::DockToBar(two));
            begin(&h, cx, pull(two));
            turn(&h, cx, ms);
            // One that changes nothing on the stage leaves the tab in the air.
            h.press(cx, "secondary-c", 1);
            assert!(card(&h, cx, two).is_some());
            let was = drawer(&h, cx);
            h.press(cx, "secondary-alt-i", 1);
            assert_ne!(drawer(&h, cx), was, "alone: {alone}");
            rest(&h, cx);
            assert_eq!(field_with_focus(&h, cx), field, "alone: {alone}");
            assert_eq!(in_field(&h, cx, &field).0, "first");
        }
    }
    stage(&h, cx, StageMove::Spread);

    // Unless the user went elsewhere meanwhile: into the other square, or with the keyboard.
    stage(&h, cx, StageMove::Focus(two));
    let in_the_air = |h: &Harness, cx: &mut TestAppContext| {
        stage(h, cx, StageMove::DockToBar(two));
        begin(h, cx, pull(two));
        turn(h, cx, 100);
    };
    in_the_air(&h, cx);
    h.frame(cx, |w, cx| {
        w.within(("square", one)).within("page").click("field", cx)
    });
    rest(&h, cx);
    assert_eq!(active(&h, cx), one);
    assert!(focused(&h, cx, one, "field"));
    // To a pill, as a screen reader does it: with no key.
    let has_it = |h: &Harness, cx: &mut TestAppContext| h.frame(cx, |w, cx| w.focused(cx));
    tab_on_to(&h, cx, ("pill", one));
    let button = has_it(&h, cx).expect("the pill");
    in_the_air(&h, cx);
    assert_ne!(has_it(&h, cx).as_ref(), Some(&button));
    h.frame(cx, |w, cx| w.focus(&button, cx));
    rest(&h, cx);
    assert_eq!((has_it(&h, cx), active(&h, cx)), (Some(button), two));
    in_the_air(&h, cx);
    h.press(cx, "secondary-f", 1);
    h.types(cx, "ab");
    rest(&h, cx);
    h.types(cx, "c");
    assert_eq!(active(&h, cx), two);
    h.update(cx, |w, _| match w.find_bar() {
        FindBar::Open { query, .. } => assert_eq!(query, "abc"),
        FindBar::Closed => panic!("find is open"),
    });
    h.press(cx, "escape", 1);
    // An address is typed in its square, which is there at once.
    in_the_air(&h, cx);
    h.press(cx, "secondary-l", 1);
    assert_eq!(card(&h, cx, two), None);
    h.types(cx, "example");
    let typed = field_with_focus(&h, cx);
    assert!(in_field(&h, cx, &typed).0.ends_with("example"));
    rest(&h, cx);
    h.types(cx, ".com");
    assert!(in_field(&h, cx, &typed).0.ends_with("example.com"));
}

/// Clicks the pill of `tab`, with the key held that has it come beside what is there, or without; and draws
/// the first frame of what that does.
fn call(h: &Harness, cx: &mut TestAppContext, tab: TabKey, beside: bool) {
    h.frame(cx, |w, cx| {
        let held = match beside {
            true => Modifiers::secondary_key(cx),
            false => Modifiers::default(),
        };
        w.click_with_modifiers(("pill", tab), held, cx);
    });
    h.frame(cx, |_, _| ());
}

#[gpui_kit::test]
async fn what_is_typed_right_after_a_click_on_a_pill_reaches_the_page_that_was_called(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let [one, two] = tabs[..] else { panic!() };
    click(&h, cx, one, "field");
    let other = field_with_focus(&h, cx);
    click(&h, cx, two, "draft");
    h.press(cx, "end", 1);
    let field = field_with_focus(&h, cx);
    for alone in [false, true] {
        if alone {
            stage(&h, cx, StageMove::DockToBar(one));
        }
        for ms in [0, 100, 400] {
            let case = format!("alone: {alone}, after {ms}");
            stage(&h, cx, StageMove::DockToBar(two));
            call(&h, cx, two, !alone);
            turn(&h, cx, ms);
            // The key it was called with is let go: that is nothing for the page.
            h.frame(cx, |w, cx| {
                for modifiers in [Modifiers::secondary_key(cx), Modifiers::default()] {
                    let held = ModifiersChangedEvent {
                        modifiers,
                        ..Default::default()
                    };
                    w.dispatch_event(held.to_platform_input(), cx);
                }
            });
            assert!(card(&h, cx, two).is_some(), "{case}");
            h.types(cx, "xy");
            assert_eq!(card(&h, cx, two), None, "{case}: it is there at once");
            assert!(square(&h, cx, two).is_some());
            assert_eq!(in_field(&h, cx, &field), ("firstxy".into(), None, 7..7));
            h.press(cx, "backspace", 2);
            rest(&h, cx);
            assert_eq!(field_with_focus(&h, cx), field, "{case}");

            // Tab goes on from what had the focus there.
            stage(&h, cx, StageMove::DockToBar(two));
            call(&h, cx, two, !alone);
            turn(&h, cx, ms);
            h.press(cx, "tab", 1);
            assert!(focused(&h, cx, two, "upper"), "{case}");
            assert_eq!(active(&h, cx), two, "{case}");
            h.press(cx, "shift-tab", 1);
            assert_eq!(field_with_focus(&h, cx), field, "{case}");
            h.press(cx, "end", 1);
        }
    }
    assert_eq!(
        in_field(&h, cx, &other).0,
        "",
        "nothing went to the other page"
    );
}

#[gpui_kit::test]
async fn a_key_does_in_a_page_what_it_does_once_that_is_there(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/keys", "/tall"]).await;
    let [keys, tall] = tabs[..] else { panic!() };
    let state = |w: &mut BrowserWindow| {
        let down = w.page_scroll_of(tall).unwrap().offset.floor_px();
        (text_in(w, keys, "told"), down)
    };
    for alone in [false, true] {
        if alone {
            stage(&h, cx, StageMove::DockToBar(keys));
            stage(&h, cx, StageMove::DockToBar(tall));
        }
        // One that the page has for itself, and one that scrolls it: with the key held that a shortcut has,
        // and without. The first kind leaves the tab in the air, where there is nothing of a page.
        for (tab, key, back) in [
            (keys, "secondary-enter", None),
            (keys, "b", None),
            (tall, "secondary-down", Some("home")),
            (tall, "pagedown", Some("home")),
        ] {
            let case = format!("{key}, alone: {alone}");
            if on_screen(&h, cx).contains(&tab) {
                stage(&h, cx, StageMove::DockToBar(tab));
            }
            let was = h.update(cx, |w, _| state(w));
            begin(&h, cx, pull(tab));
            turn(&h, cx, 100);
            if key.starts_with("secondary") {
                h.press(cx, key, 1);
                cx.run_until_parked();
                assert!(card(&h, cx, tab).is_some(), "{case}");
                rest(&h, cx);
                assert_eq!(h.update(cx, |w, _| state(w)), was, "{case}");
            }
            h.press(cx, key, 1);
            assert_eq!(card(&h, cx, tab), None, "{case}");
            h.until(cx, &case, |w, _| state(w) != was).await;
            if let Some(back) = back {
                h.press(cx, back, 1);
            }
            rest(&h, cx);
            if alone {
                stage(&h, cx, StageMove::DockToBar(tab));
            }
        }
    }
}

#[gpui_kit::test]
async fn a_prompt_can_be_reached_while_its_square_is_in_the_air(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/tall"]).await;
    let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    fixture::serve_page(&server, "/draft", "/draft", clipboard);
    let asks = beside(&h, cx, "/draft").await;
    stage(&h, cx, StageMove::DockToBar(asks));
    begin(&h, cx, pull(asks));
    turn(&h, cx, 100);
    let view = h.view.clone();
    h.frame(cx, |w, cx| view.update(cx, |b, cx| b.focus_prompt(w, cx)));
    assert_eq!(card(&h, cx, asks), None);
    let on_deny = |h: &Harness, cx: &mut TestAppContext| {
        in_square(h, cx, asks, |s, _| s.find("prompt-deny").focused())
    };
    assert_eq!(on_deny(&h, cx), Some(true));
    rest(&h, cx);
    assert_eq!(on_deny(&h, cx), Some(true));
}

#[gpui_kit::test]
async fn a_half_typed_address_survives_the_flight_of_its_square(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let [one, two] = tabs[..] else { panic!() };
    rest(&h, cx);
    h.press(cx, "secondary-l", 1);
    h.types(cx, "example");
    let field = field_with_focus(&h, cx);
    let typed = in_field(&h, cx, &field).0;
    assert!(typed.ends_with("example"), "{typed}");
    for alone in [false, true] {
        if alone {
            stage(&h, cx, StageMove::DockToBar(one));
        }
        // To the bar and back, both on its way and after it, with what waits for a frame run.
        for ms in [100, 500] {
            for mv in [StageMove::DockToBar(two), pull(two)] {
                begin(&h, cx, mv.clone());
                for _ in 0..2 {
                    turn(&h, cx, ms / 2);
                    h.frame(cx, |w, cx| w.simulate_next_frame(cx));
                    cx.run_until_parked();
                    assert!(is_typing(&h, cx, two), "{mv:?} for {ms}, alone: {alone}");
                }
            }
        }
        // And there and back before a frame is drawn: the field hears of it only then.
        rest(&h, cx);
        h.update(cx, |w, cx| {
            w.apply_stage(StageMove::DockToBar(two), cx).unwrap();
            w.apply_stage(pull(two), cx).unwrap();
        });
        turn(&h, cx, 100);
        assert!(card(&h, cx, two).is_some() && is_typing(&h, cx, two));
        rest(&h, cx);
        assert_eq!(field_with_focus(&h, cx), field);
        assert_eq!(in_field(&h, cx, &field).0, typed);
        h.types(cx, "!");
        h.press(cx, "backspace", 1);
        assert_eq!(in_field(&h, cx, &field).0, typed);
    }
}

#[gpui_kit::test]
async fn squares_have_their_places_on_another_stage_at_once(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    rest(&h, cx);
    let view = h.view.clone();
    let there = |h: &Harness, cx: &mut TestAppContext, case: &str| {
        for tab in &tabs {
            let (is, goes) = (square(h, cx, *tab).unwrap(), goes_to(h, cx, *tab));
            assert!(same(is, goes), "{case}: {is:?}, {goes:?}");
        }
        assert!(!is_moving(h, cx), "{case}");
    };
    // Also while they are on their way on the one before.
    for under_way in [false, true] {
        for (what, ratio) in ["window", "drawer", "bar"].into_iter().zip([0.3, 0.6, 0.4]) {
            if under_way {
                let path = Vec::new();
                begin(&h, cx, StageMove::Resize { path, ratio });
                turn(&h, cx, 50);
                assert!(is_moving(&h, cx));
            }
            let was = goes_to(&h, cx, tabs[0]);
            match what {
                "window" => {
                    let width = if under_way { 1000. } else { 1200. };
                    cx.simulate_window_resize(h.window, size(px(width), px(650.)));
                }
                "drawer" => h.frame(cx, |w, cx| {
                    view.update(cx, |b, cx| b.toggle_devtools(w, cx))
                }),
                _ => {
                    let edge = if under_way {
                        DockEdge::Top
                    } else {
                        DockEdge::Left
                    };
                    h.update(cx, |w, cx| w.apply_stage(StageMove::SetDockEdge(edge), cx))
                        .unwrap();
                }
            }
            h.frame(cx, |_, _| ());
            assert_ne!(goes_to(&h, cx, tabs[0]), was);
            there(&h, cx, what);
        }
    }
}

#[gpui_kit::test]
async fn a_tab_called_back_before_its_card_landed_is_there_at_once(cx: &mut TestAppContext) {
    // One page alone comes for another, so nothing flies to the stage: with a click on its pill, and when
    // the other is closed.
    let (h, views) = super::web_views::html_squares(cx).await;
    let [(one, first), (two, second)] = &views;
    let (one, two) = (*one, *two);
    let all =
        |h: &Harness, cx: &mut TestAppContext| h.update(cx, |w, _| w.stage_layout().rects.clone());
    for closes in [false, true] {
        begin(&h, cx, StageMove::DockToBar(one));
        turn(&h, cx, 60);
        assert!(card(&h, cx, one).is_some());
        match closes {
            true => begin(&h, cx, StageMove::Close(two)),
            false => call(&h, cx, one, false),
        }
        for ms in [0, 100, 219, 1, 100] {
            turn(&h, cx, ms);
            assert_eq!(card(&h, cx, one), None, "closes: {closes}");
            let at = square(&h, cx, one).expect("a square");
            assert!(same(at, all(&h, cx)[&one]), "{at:?}");
            assert!(first.is_visible() && !second.is_visible());
            assert!(first.bounds().width > 900.);
            assert_eq!(caught(&h, cx, one), 0., "nothing came to its pill");
        }
        assert!(!is_moving(&h, cx));
        if !closes {
            stage(&h, cx, pull(two));
        }
    }

    // And it has the focus where it was in it.
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let [one, two] = tabs[..] else { panic!() };
    for closes in [false, true] {
        click(&h, cx, two, "draft");
        let field = field_with_focus(&h, cx);
        begin(&h, cx, StageMove::DockToBar(two));
        turn(&h, cx, 100);
        match closes {
            true => begin(&h, cx, StageMove::Close(one)),
            false => call(&h, cx, two, false),
        }
        assert_eq!(field_with_focus(&h, cx), field, "closes: {closes}");
        rest(&h, cx);
        assert_eq!(field_with_focus(&h, cx), field, "closes: {closes}");
        if !closes {
            stage(&h, cx, pull(one));
        }
    }
}

/// Where element `id` in the square of `tab` is in the frame that was drawn last, while that is drawn.
fn part(
    h: &Harness,
    cx: &mut TestAppContext,
    tab: TabKey,
    id: &'static str,
) -> Option<Point<Pixels>> {
    h.frame(cx, |w, _| {
        w.try_find(("square", tab))?;
        let found = w.within(("square", tab)).try_find(id)?;
        Some(found.bounds().center())
    })
}

fn is_in(at: TileRect, point: Point<Pixels>) -> bool {
    at.contains((point.x.into(), point.y.into()))
}

#[gpui_kit::test]
async fn a_press_on_a_card_is_for_nothing_that_is_under_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/counter"]).await;
    let [two, one] = tabs[..] else { panic!() };
    click(&h, cx, two, "draft");
    let field = field_with_focus(&h, cx);
    let stage_top = h.frame(cx, |w, _| w.find("stage").bounds().top());
    let state = |h: &Harness, cx: &mut TestAppContext| {
        let squares = on_screen(h, cx);
        (text(h, cx, one, "n"), is_locked(h, cx, one), squares)
    };
    // One that comes to the stage is there at once, and has the focus.
    let mut pressed = Vec::new();
    for ms in [40, 60, 80, 100, 150, 200] {
        for id in ["inc", "url", "lock", "solo", "dock"] {
            stage(&h, cx, StageMove::DockToBar(two));
            begin(&h, cx, pull(two));
            turn(&h, cx, ms);
            let (over, under) = (card(&h, cx, two).unwrap(), part(&h, cx, one, id));
            let at = under.filter(|at| is_in(over, *at) && at.y > stage_top);
            if let Some(at) = at {
                let case = format!("{id} after {ms}");
                let was = state(&h, cx);
                press_at(&h, cx, at);
                cx.run_until_parked();
                assert_eq!(state(&h, cx), was, "{case}");
                assert!(!is_typing(&h, cx, one), "{case}");
                assert_eq!(card(&h, cx, two), None, "{case}");
                assert_eq!(active(&h, cx), two, "{case}");
                assert_eq!(field_with_focus(&h, cx), field, "{case}");
                pressed.push(id);
            }
            rest(&h, cx);
        }
    }
    eprintln!("DBG {pressed:?}");
    assert!(pressed.contains(&"inc"), "{pressed:?}");
    assert!(pressed.iter().any(|id| *id != "inc"), "{pressed:?}");

    // One that goes to the bar goes on, and nothing else happens.
    let swap = StageMove::PullToStage {
        tab: two,
        drop: Some((one, DropAction::Swap)),
        ratio: None,
    };
    let mut pressed = 0;
    for ms in [20, 40, 60, 80, 100] {
        begin(&h, cx, StageMove::DockToBar(two));
        turn(&h, cx, ms);
        let (over, at) = (
            card(&h, cx, two).unwrap(),
            part(&h, cx, one, "inc").unwrap(),
        );
        if is_in(over, at) && at.y > stage_top {
            let was = state(&h, cx);
            press_at(&h, cx, at);
            cx.run_until_parked();
            assert_eq!(state(&h, cx), was, "after {ms}");
            assert_eq!(card(&h, cx, two), Some(over), "after {ms}");
            pressed += 1;
        }
        stage(&h, cx, pull(two));
        if ms == 20 {
            // On the side its card crosses the other from.
            stage(&h, cx, swap.clone());
        }
    }
    assert!(pressed > 0);

    // Of several that come, the one that is pressed is there and is the active one, and the others go on.
    let more = open_tabs(&h, cx, 1)[0];
    stage(&h, cx, StageMove::Solo(one));
    begin(&h, cx, StageMove::Spread);
    turn(&h, cx, 200);
    let at = card(&h, cx, two).unwrap().center();
    press_at(&h, cx, point(px(at.0), px(at.1)));
    assert_eq!(card(&h, cx, two), None);
    assert_eq!(active(&h, cx), two);
    assert!(card(&h, cx, more).is_some());
    assert_eq!(field_with_focus(&h, cx), field);
}

#[gpui_kit::test]
async fn a_click_where_squares_cross_counts_in_the_upper_one(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/counter", "/counter"]).await;
    let [one, two] = tabs[..] else { panic!() };
    let count = |h: &Harness, cx: &mut TestAppContext| {
        [one, two].map(|tab| text(h, cx, tab, "n").parse::<u32>().unwrap())
    };
    let mut clicked = 0;
    for ms in [40, 60, 76, 80, 100, 120] {
        let swap = StageMove::PullToStage {
            tab: two,
            drop: Some((one, DropAction::Swap)),
            ratio: None,
        };
        begin(&h, cx, swap);
        turn(&h, cx, ms);
        // The one drawn after the other is above that.
        let shown = on_screen(&h, cx);
        let (lower, upper) = (shown[0], shown[1]);
        let at = part(&h, cx, upper, "inc").unwrap();
        if is_in(square(&h, cx, lower).unwrap(), at) {
            let was = count(&h, cx);
            press_at(&h, cx, at);
            cx.run_until_parked();
            let clicks = [one, two].map(|tab| u32::from(tab == upper));
            let now = [was[0] + clicks[0], was[1] + clicks[1]];
            assert_eq!(count(&h, cx), now, "after {ms}");
            assert_eq!(active(&h, cx), upper);
            clicked += 1;
        }
        rest(&h, cx);
    }
    assert!(clicked > 1, "{clicked}");

    // What a page asks for is not granted with a click on the square that lies over it.
    let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    fixture::serve_page(&server, "/draft", "/draft", clipboard);
    let asks = beside(&h, cx, "/draft").await;
    fixture::serve_page(&server, "/tall", "/tall", CapabilityMask::EMPTY);
    let last = beside(&h, cx, "/tall").await;
    resize(&h, cx, 700., 700.);
    let two_up = StageMove::SetMobileMode(MobileStageMode::TwoUpSplit);
    stage(&h, cx, two_up);
    let mut clicked = 0;
    for ms in [0, 20, 40] {
        for id in ["prompt-deny", "prompt-allow-page", "prompt-allow-session"] {
            stage(&h, cx, StageMove::Focus(two));
            assert_eq!(on_screen(&h, cx), [two, asks]);
            begin(&h, cx, StageMove::Focus(last));
            turn(&h, cx, ms);
            assert_eq!(on_screen(&h, cx), [asks, last]);
            let at = part(&h, cx, asks, id).unwrap();
            if is_in(square(&h, cx, last).unwrap(), at) {
                press_at(&h, cx, at);
                cx.run_until_parked();
                let waits = h.update(cx, |w, _| w.tabs().tab(asks).unwrap().prompt().is_some());
                assert!(waits, "{id} after {ms}");
                assert_eq!(active(&h, cx), last);
                clicked += 1;
            }
            rest(&h, cx);
        }
    }
    assert!(clicked > 2, "{clicked}");
}

/// Where web view `view` is, whether it shows or not.
fn is_at(view: &ScriptedSurface) -> TileRect {
    let at = view.bounds();
    let [x, y, w, h] = [at.x, at.y, at.width, at.height].map(|v| v as f32);
    TileRect::new(x, y, w, h)
}

/// Whether web view `view` shows just as it should: with square `n` of `squares`, in it, and only while that
/// is over no other and under none. What the elements say is rounded to pixels. One whose square has only
/// room for its header is as wide or as high as nothing.
fn shows_in_its_square(view: &ScriptedSurface, squares: &[Option<TileRect>], n: usize) -> bool {
    let Some(at) = squares[n] else {
        return !view.is_visible();
    };
    let grown =
        |at: TileRect, by: f32| TileRect::new(at.x - by, at.y - by, at.w + 2. * by, at.h + 2. * by);
    let crosses = |by: f32| {
        let others = squares.iter().enumerate().filter(|(other, _)| *other != n);
        let mut others = others.filter_map(|(_, there)| *there);
        others.any(|there| grown(at, by).common(there).is_some())
    };
    let page = is_at(view);
    let is_inside = page.w == 0. || page.h == 0. || page.common(grown(at, 1.)) == Some(page);
    match view.is_visible() {
        true => !crosses(-1.) && is_inside,
        false => crosses(1.),
    }
}

#[gpui_kit::test]
async fn a_web_view_hides_while_its_square_crosses_another(cx: &mut TestAppContext) {
    let (h, views) = super::web_views::html_tabs::<4>(cx).await;
    let tabs: Vec<TabKey> = views.iter().map(|(tab, _)| *tab).collect();
    let swap = StageMove::PullToStage {
        tab: tabs[3],
        drop: Some((tabs[0], DropAction::Swap)),
        ratio: None,
    };
    // Makes a move, and says whether any web view hid for it whose square was drawn.
    let watch = |cx: &mut TestAppContext, mv: StageMove| {
        begin(&h, cx, mv.clone());
        let mut hid = false;
        for ms in [0, 20, 20, 20, 20, 20, 50, 50, 100, 100] {
            turn(&h, cx, ms);
            let shown: Vec<_> = tabs.iter().map(|tab| square(&h, cx, *tab)).collect();
            for (n, (tab, view)) in views.iter().enumerate() {
                let case = format!("{mv:?}: {tab} of {shown:?}");
                assert!(shows_in_its_square(view, &shown, n), "{case}");
                hid |= shown[n].is_some() && !view.is_visible();
            }
        }
        rest(&h, cx);
        // Once they are apart each is where its page is.
        for tab in on_screen(&h, cx) {
            let (_, view) = views.iter().find(|(t, _)| *t == tab).unwrap();
            let page = in_square(&h, cx, tab, |s, _| tile(s.find("page").bounds()));
            assert!(view.is_visible(), "{mv:?}: {tab}");
            assert!(same(is_at(view), page), "{mv:?}: {tab}");
        }
        hid
    };
    assert!(watch(cx, swap));
    assert!(
        !watch(cx, StageMove::DockToBar(tabs[3])),
        "none is in its way"
    );
    assert!(watch(cx, StageMove::Spread));
    // In a narrow window that shows two of them, one goes up while the next one is there at once.
    resize(&h, cx, 700., 700.);
    let two_up = StageMove::SetMobileMode(MobileStageMode::TwoUpSplit);
    stage(&h, cx, two_up);
    let focus = tabs.iter().map(|tab| StageMove::Focus(*tab));
    let hid: Vec<bool> = focus.map(|mv| watch(cx, mv)).collect();
    assert!(hid.contains(&true), "{hid:?}");
}

#[gpui_kit::test]
async fn what_is_in_the_air_is_there_at_once_on_another_stage(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall", "/draft"]).await;
    let [one, two] = tabs[..] else { panic!() };
    click(&h, cx, two, "draft");
    let field = field_with_focus(&h, cx);
    let view = h.view.clone();
    for what in ["narrow", "low", "left", "bottom", "drawer", "still"] {
        for comes in [true, false] {
            let case = format!("{what}, comes: {comes}");
            resize(&h, cx, 1000., 700.);
            stage(&h, cx, StageMove::SetDockEdge(DockEdge::Top));
            if on_screen(&h, cx).contains(&two) == comes {
                let first = if comes {
                    StageMove::DockToBar(two)
                } else {
                    pull(two)
                };
                stage(&h, cx, first);
            }
            begin(
                &h,
                cx,
                if comes {
                    pull(two)
                } else {
                    StageMove::DockToBar(two)
                },
            );
            turn(&h, cx, 100);
            assert!(card(&h, cx, two).is_some(), "{case}");
            match what {
                "narrow" => cx.simulate_window_resize(h.window, size(px(600.), px(700.))),
                "low" => cx.simulate_window_resize(h.window, size(px(1000.), px(400.))),
                // The same stage, for a user who wants nothing to move from now on.
                "still" => cx.update(|cx| cx.set_reduce_motion(true)),
                "drawer" => h.frame(cx, |w, cx| {
                    view.update(cx, |b, cx| b.toggle_devtools(w, cx))
                }),
                edge => {
                    let edge = match edge {
                        "left" => DockEdge::Left,
                        _ => DockEdge::Bottom,
                    };
                    h.update(cx, |w, cx| w.apply_stage(StageMove::SetDockEdge(edge), cx))
                        .unwrap();
                }
            }
            h.frame(cx, |_, _| ());
            assert_eq!(card(&h, cx, two), None, "{case}");
            assert!(!is_moving(&h, cx), "{case}");
            assert_eq!(caught(&h, cx, two), 0., "{case}");
            for tab in on_screen(&h, cx) {
                let (is, goes) = (square(&h, cx, tab).unwrap(), goes_to(&h, cx, tab));
                assert!(same(is, goes), "{case}: {is:?}, {goes:?}");
            }
            if comes {
                assert_eq!(field_with_focus(&h, cx), field, "{case}");
            } else {
                assert_eq!(on_screen(&h, cx), [one], "{case}");
            }
            cx.update(|cx| cx.set_reduce_motion(false));
            if what == "drawer" {
                h.frame(cx, |w, cx| {
                    view.update(cx, |b, cx| b.toggle_devtools(w, cx))
                });
            }
        }
    }
}

#[gpui_kit::test]
async fn nothing_moves_any_more_for_a_tab_that_was_closed(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall"]).await;
    // With its card on the way, and with the ring around the pill it came to.
    for ms in [370, 400] {
        let more = open_tabs(&h, cx, 1)[0];
        stage(&h, cx, StageMove::Spread);
        begin(&h, cx, StageMove::DockToBar(more));
        turn(&h, cx, ms);
        assert!(is_moving(&h, cx), "after {ms}");
        begin(&h, cx, StageMove::Close(more));
        assert_eq!(on_screen(&h, cx), tabs);
        // The square that is left is in its place by then, and a ring would still show.
        turn(&h, cx, 100);
        assert!(!is_moving(&h, cx), "after {ms}");
        assert_eq!(asks_for_a_frame(&h, cx).0, 0, "after {ms}");
    }
}

/// The colours that boxes are painted with at a point of the window, their border or their ground: from the
/// last one down to the first that lets nothing through.
fn colors_at(w: &gpui_kit::Window, quads: &[Quad], (x, y): (f32, f32)) -> Vec<Hsla> {
    let at = point(px(x), px(y)).scale(w.scale_factor());
    let mut colors = Vec::new();
    for q in quads.iter().rev() {
        if !q.bounds.contains(&at) || !q.content_mask.bounds.contains(&at) {
            continue;
        }
        let (from, to) = (at - q.bounds.origin, q.bounds.bottom_right() - at);
        let within = from.x.min(to.x).min(from.y).min(to.y);
        let color = match within < q.border_widths.left {
            true => Some(q.border_color),
            false => q.background.as_solid(),
        };
        colors.extend(color.filter(|color| color.a > 0.));
        if color.is_some_and(|color| color.a == 1.) {
            break;
        }
    }
    colors
}

/// Checks what is painted of the square of `tab` where neither its page nor its header is by now. Right of
/// the page, and over the paper it has at that side, there is its `ground`: beside its first line, and beside
/// its middle. Beside the header there is what that stands on. How many places there were: also left of the
/// header while the border is not there yet.
fn beside_page(
    h: &Harness,
    cx: &mut TestAppContext,
    tab: TabKey,
    ground: [Hsla; 2],
    case: &str,
) -> usize {
    let at = square(h, cx, tab).unwrap();
    h.frame(cx, |w, _| {
        let quads = w.painted_quads();
        let border = border_of(w, tab);
        let (page, header) = {
            let square = w.within(("square", tab));
            let bounds = |id: &'static str| tile(square.find(id).bounds());
            (bounds("page"), bounds("header"))
        };
        let color = |x, y| {
            let colors = colors_at(w, &quads, (x, y));
            *colors.last().expect("a colour")
        };
        let chrome = color(header.x + 2., header.y + header.h - 3.);
        let (end, last) = (page.x + page.w, at.x + at.w - 12.);
        let mut places = 0;
        for x in [end - 1., end + 2., last] {
            if (end - 1. ..=last).contains(&x) {
                let beside = [page.y + 14., page.y + page.h / 2.].map(|y| color(x, y));
                assert_eq!(beside, ground, "{case} at {x}");
                assert_eq!(color(x, header.y + 10.), chrome, "{case} at {x}");
                places += 1;
            }
        }
        let left = at.x + border + 0.25;
        if left < page.x {
            assert_eq!(color(left, header.y + 10.), chrome, "{case} at {left}");
            places += 1;
        }
        places
    })
}

#[gpui_kit::test]
async fn what_is_beside_a_page_on_its_way_is_as_the_page_is(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall"]).await;
    let tall = tabs[0];
    // Two whose root has a background: one of more lines than a window shows, and one of a single line.
    let mut open = Vec::new();
    for (path, lines) in [("/dark", 80), ("/short", 1)] {
        let mut ops = "create 1 box\nset 1 background=#336699ff\nroot 1".to_owned();
        for n in 0..lines {
            let (line, text) = (2 * n + 2, 2 * n + 3);
            ops += &format!("\ncreate {line} box\ninsert 1 {n} {line}");
            ops += &format!("\ncreate {text} text\ntext {text} \"Line\"\ninsert {line} 0 {text}");
        }
        let page = crate::blocks::module(path, &ops);
        let stream = fixture::stream_of(&page, path, CapabilityMask::EMPTY);
        server.answer(path, scripted::Answer::frames(&stream));
        fixture::serve_bytes(&server, &page);
        open.push(beside(&h, cx, path).await);
    }
    let (dark, short) = (open[0], open[1]);
    let (blue, white) = (rgba(0x3366_99ff).into(), rgba(0xffff_ffff).into());
    for look in [Look::Dark, Look::Light] {
        h.update(cx, |w, cx| w.set_look(look, cx));
        for (tab, other, ground) in [
            (dark, tall, [blue, blue]),
            (short, tall, [blue, white]),
            (tall, dark, [white, white]),
        ] {
            // It gets smaller.
            stage(&h, cx, StageMove::Solo(tab));
            begin(&h, cx, pull(other));
            let mut places = 0;
            for ms in [0, 20, 40, 60] {
                turn(&h, cx, ms);
                let case = format!("{look:?}, {tab} after {ms}");
                places += beside_page(&h, cx, tab, ground, &case);
            }
            assert!(places > 4, "{places}");
            // It gets its border again while it still gets larger.
            rest(&h, cx);
            split(&h, cx, &[], 0.3);
            begin(&h, cx, StageMove::Solo(tab));
            turn(&h, cx, 60);
            h.update(cx, |w, cx| {
                let path = Vec::new();
                w.apply_stage(pull(other), cx).unwrap();
                w.apply_stage(StageMove::Resize { path, ratio: 0.7 }, cx)
                    .unwrap();
            });
            h.frame(cx, |_, _| ());
            let (is, goes) = (square(&h, cx, tab).unwrap(), goes_to(&h, cx, tab));
            assert!(is.w < goes.w, "{is:?}, {goes:?}");
            let case = format!("{look:?}, {tab} as it turns");
            assert_eq!(beside_page(&h, cx, tab, ground, &case), 1);
        }
    }
}

/// How wide the border of the square of `tab` is: none while its corners are not round.
fn border_of(w: &mut gpui_kit::Window, tab: TabKey) -> f32 {
    let at = w.find(("square", tab)).bounds();
    let scale = w.scale_factor();
    let found = boxes_at(w, at).into_iter().next();
    found.map_or(0., |q| q.border_widths.left.0 / scale)
}

#[gpui_kit::test]
async fn a_card_looks_as_its_pill_does_at_that_end(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let looks = |h: &Harness, cx: &mut TestAppContext| {
        h.frame(cx, |w, _| {
            let (at, scale) = (w.find(("card", tabs[0])).bounds(), w.scale_factor());
            let mut found = w.painted_quads().into_iter().filter_map(|q| {
                let color = q.background.as_solid().filter(|color| color.a > 0.)?;
                let radius = q.corner_radii.top_left.0 / scale;
                (q.bounds == at.scale(scale)).then_some((color.a, radius))
            });
            found.next_back().expect("a card")
        })
    };
    begin(&h, cx, StageMove::DockToBar(tabs[0]));
    assert_eq!(looks(&h, cx), (1., RADIUS));
    let mut was = 1.;
    for ms in [100, 100, 100, 79] {
        turn(&h, cx, ms);
        let (opacity, _) = looks(&h, cx);
        assert!(opacity < was, "{opacity} after {was}");
        was = opacity;
    }
    let (opacity, radius) = looks(&h, cx);
    // Half as high as a pill.
    assert!(
        opacity < 0.36 && (radius - 14.).abs() < 0.1,
        "{opacity}, {radius}"
    );
}

#[gpui_kit::test]
async fn cards_land_on_their_own_pills_when_the_row_is_scrolled_for_another(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let more = open_tabs(&h, cx, 13);
    let next = |h: &Harness, cx: &mut TestAppContext| {
        h.frame(cx, |w, cx| w.simulate_next_frame(cx));
        cx.run_until_parked();
        drawn(h, cx);
    };
    for edge in EDGES {
        stage(&h, cx, StageMove::SetDockEdge(edge));
        // Low enough for a rail to scroll too.
        resize(&h, cx, 1000., 330.);
        stage(&h, cx, StageMove::Solo(more[0]));
        for tab in &more[1..4] {
            stage(&h, cx, pull(*tab));
        }
        next(&h, cx);
        // The new tab is the last in the row, which goes there.
        h.frame(cx, |w, cx| w.click("new-tab", cx));
        next(&h, cx);
        turn(&h, cx, 379);
        let places = h.update(cx, |w, _| w.bar_places().pills);
        let row = h.frame(cx, |w, _| tile(w.find("pills").bounds()));
        for tab in &more[..4] {
            let (card, pill) = (card(&h, cx, *tab).unwrap(), places[tab]);
            assert!(row.common(pill).is_none(), "{edge:?}: out of sight by now");
            let end = pill.kept_in(row);
            assert!(same(card, end), "{edge:?}: {card:?}, {end:?}");
        }
        rest(&h, cx);
        let new = active(&h, cx);
        stage(&h, cx, StageMove::Close(new));
        assert_eq!(h.update(cx, |w, _| w.tabs().len()), tabs.len() + more.len());
    }
}

#[gpui_kit::test]
async fn only_the_pills_that_show_soon_are_made(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    let first = tabs[0];
    h.update(cx, |w, cx| {
        for _ in 0..80 {
            w.apply_stage(StageMove::OpenGroup(1), cx).unwrap();
        }
    });
    rest(&h, cx);
    let all: Vec<TabKey> = h.update(cx, |w, _| w.tabs().desks().current().tabs().collect());
    let last = *all.last().unwrap();
    let next = |h: &Harness, cx: &mut TestAppContext| {
        h.frame(cx, |w, cx| w.simulate_next_frame(cx));
        cx.run_until_parked();
    };
    // Which are made; and every one that shows is, with the frame it shows in.
    let made = |h: &Harness, cx: &mut TestAppContext| -> Vec<TabKey> {
        let places = h.update(cx, |w, _| w.bar_places().pills);
        assert_eq!(places.len(), all.len());
        h.frame(cx, |w, _| {
            let row = tile(w.find("pills").bounds());
            let made = all
                .iter()
                .filter(|tab| w.try_find(("pill", **tab)).is_some());
            let made: Vec<TabKey> = made.copied().collect();
            for (tab, at) in places {
                assert!(
                    made.contains(&tab) || row.common(at).is_none(),
                    "{tab} at {at:?}"
                );
            }
            made
        })
    };
    let scroll = |h: &Harness, cx: &mut TestAppContext, y: f32| {
        let by = ScrollDelta::Pixels(point(px(0.), px(y)));
        h.frame(cx, |w, cx| w.scroll("pills", by, cx));
        h.frame(cx, |_, _| ());
    };
    // How often the wheel is turned a little first, and how far it then is at once, in a row and in a rail.
    for (edge, times, far) in [(DockEdge::Top, 8, 2000.), (DockEdge::Left, 3, 1000.)] {
        resize(&h, cx, 1000., 500.);
        stage(&h, cx, StageMove::SetDockEdge(edge));
        stage(&h, cx, StageMove::Focus(last));
        next(&h, cx);
        rest(&h, cx);
        let few = made(&h, cx);
        assert!(few.contains(&last) && !few.contains(&first));
        assert!(few.len() < all.len() / 2, "{edge:?}: {}", few.len());
        // Each has as much room as when it was made, so they are where they would be.
        let lengths = |h: &Harness, cx: &mut TestAppContext| -> Vec<(f32, f32)> {
            let places = h.update(cx, |w, _| w.bar_places().pills);
            let sizes = all.iter().map(|tab| (places[tab].w, places[tab].h));
            sizes.collect()
        };
        let was = lengths(&h, cx);
        // Turning the wheel, the ones in sight are always there, and so is the active one.
        for _ in 0..times {
            scroll(&h, cx, 350.);
            assert!(made(&h, cx).contains(&last), "{edge:?}");
        }
        // Turned far at once there are some that were not made: the window asks for one more frame.
        let told = Rc::new(Cell::new(0));
        let count = told.clone();
        let watch = cx.update(|cx| cx.observe(&h.view, move |_, _| count.set(count.get() + 1)));
        scroll(&h, cx, far);
        told.set(0);
        cx.update_window(h.window, |_, w, cx| w.simulate_next_frame(cx))
            .unwrap();
        assert!(told.get() > 0, "{edge:?}");
        drop(watch);
        made(&h, cx);
        scroll(&h, cx, 50_000.);
        next(&h, cx);
        assert!(made(&h, cx).contains(&first), "{edge:?}");
        assert_eq!(lengths(&h, cx), was, "{edge:?}");
        // The row goes to the tab that is called, with the pills beside it.
        stage(&h, cx, StageMove::Solo(first));
        begin(&h, cx, StageMove::Solo(last));
        assert!(made(&h, cx).contains(&all[all.len() - 2]), "{edge:?}");
        next(&h, cx);
        assert_eq!(made(&h, cx), few, "{edge:?}");
    }
    // What the keyboard is on is made, wherever the row was scrolled to since, and what is beside it.
    resize(&h, cx, 1000., 500.);
    stage(&h, cx, StageMove::SetDockEdge(DockEdge::Top));
    stage(&h, cx, StageMove::Solo(last));
    tab_on_to(&h, cx, ("pill", all[1]));
    next(&h, cx);
    scroll(&h, cx, -50_000.);
    next(&h, cx);
    let few = made(&h, cx);
    assert!(
        [all[0], all[1], all[2], last]
            .iter()
            .all(|tab| few.contains(tab))
    );
}

#[gpui_kit::test]
async fn what_is_beside_something_out_of_sight_closes_once_its_square_rests(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/middle", "/draft"]).await;
    let [one, two] = tabs[..] else { panic!() };
    let shows = |h: &Harness, cx: &mut TestAppContext, id: &'static str| {
        h.frame(cx, |w, _| {
            let mut square = w.within(("square", one));
            let page = square.within("page");
            page.try_find(id).is_some_and(|e| e.visible())
        })
    };
    split(&h, cx, &[], 0.3);
    click(&h, cx, one, "more");
    assert!(shows(&h, cx, "choices"));
    // In the middle of the page as wide as it will be, it is beyond the square at first.
    begin(&h, cx, StageMove::Solo(one));
    let mut without = 0;
    while !shows(&h, cx, "more") {
        assert!(!shows(&h, cx, "choices"), "it has no place");
        without += 1;
        turn(&h, cx, 10);
        cx.run_until_parked();
    }
    assert!(without > 1, "{without}");
    rest(&h, cx);
    assert!(shows(&h, cx, "choices"));
    // At rest it closes when what it is beside is scrolled out of sight, and stays closed.
    let wheel = |y| ScrollDelta::Pixels(point(px(0.), px(y)));
    in_square(&h, cx, one, |s, cx| s.scroll("page", wheel(-900.), cx));
    drawn(&h, cx);
    cx.run_until_parked();
    assert!(!shows(&h, cx, "more"));
    in_square(&h, cx, one, |s, cx| s.scroll("page", wheel(900.), cx));
    drawn(&h, cx);
    assert!(shows(&h, cx, "more") && !shows(&h, cx, "choices"));
    let _ = two;
}

/// Numbers that look as if they had been drawn, and are the same in every run.
struct Dice(u64);

impl Dice {
    /// One of the first `n` numbers.
    fn roll(&mut self, n: usize) -> usize {
        let next = self.0.wrapping_mul(6_364_136_223_846_793_005);
        self.0 = next.wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % n
    }

    fn one_of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.roll(all.len())]
    }
}

/// One of all moves a user can make of the tabs there are, most often one for which something flies.
fn any_move(dice: &mut Dice, h: &Harness, cx: &mut TestAppContext) -> StageMove {
    let tabs: Vec<TabKey> = h.update(cx, |w, _| w.tabs().desks().current().tabs().collect());
    let (tab, other) = (dice.one_of(&tabs), dice.one_of(&tabs));
    let dropped = |action| StageMove::PullToStage {
        tab,
        drop: Some((other, action)),
        ratio: None,
    };
    let sides = [
        SplitSide::Left,
        SplitSide::Right,
        SplitSide::Top,
        SplitSide::Bottom,
    ];
    match dice.roll(22) {
        0..=3 => StageMove::DockToBar(tab),
        4..=6 => pull(tab),
        7 | 8 => h.update(cx, |w, _| w.tabs().desks().to_show(tab)),
        9 | 10 => StageMove::Solo(tab),
        11 | 12 => StageMove::Spread,
        13 => StageMove::Focus(tab),
        14 => dropped(DropAction::Split(dice.one_of(&sides))),
        15 => dropped(DropAction::Swap),
        16 => StageMove::SwitchDesk(dice.roll(2)),
        17 => StageMove::SetDockEdge(dice.one_of(&EDGES)),
        18 => {
            let modes = [MobileStageMode::OneUp, MobileStageMode::TwoUpSplit];
            StageMove::SetMobileMode(dice.one_of(&modes))
        }
        19 => StageMove::Resize {
            path: Vec::new(),
            ratio: dice.one_of(&[0.3, 0.5, 0.7]),
        },
        20 => StageMove::ResetBalancedGrid,
        _ => StageMove::SwitchDesk(0),
    }
}

/// A few moves at any time of what those before them have under way, in windows of several sizes, each
/// followed by `look`; and what was done, for a failure to say.
fn a_few_moves(
    dice: &mut Dice,
    h: &Harness,
    cx: &mut TestAppContext,
    mut look: impl FnMut(&mut TestAppContext, &str),
) -> String {
    let mut done = Vec::new();
    for _ in 0..=dice.roll(4) {
        match dice.roll(24) {
            0 | 1 => {
                let (w, h_) = dice.one_of(&[(1000., 700.), (700., 700.), (1300., 500.)]);
                done.push(format!("a window of {w} by {h_}"));
                cx.simulate_window_resize(h.window, size(px(w), px(h_)));
            }
            2 => {
                done.push("the drawer".to_owned());
                let view = h.view.clone();
                let toggled = cx.update_window(h.window, |_, w, cx| {
                    view.update(cx, |b, cx| b.toggle_devtools(w, cx))
                });
                toggled.unwrap();
            }
            _ => {
                let mv = any_move(dice, h, cx);
                // The stage may be so already, or have no room.
                if h.update(cx, |w, cx| w.apply_stage(mv.clone(), cx)).is_ok() {
                    done.push(format!("{mv:?}"));
                }
            }
        }
        // Sometimes the next one comes before a frame was drawn.
        if dice.roll(4) > 0 {
            let ms = dice.one_of(&[0, 20, 60, 100, 200, 400]);
            done.push(format!("{ms} ms"));
            turn(h, cx, ms);
            look(cx, &done.join(", "));
        }
        if dice.roll(3) == 0 {
            h.frame(cx, |w, cx| w.simulate_next_frame(cx));
        }
    }
    rest(h, cx);
    done.join(", ")
}

/// How often the walks below rest, and what their moves are drawn from.
fn walk() -> (usize, Dice) {
    let number = |name: &str| std::env::var(name).ok()?.parse().ok();
    (
        number("RESTS").unwrap_or(40),
        Dice(number("SEED").unwrap_or(18) as u64),
    )
}

#[gpui_kit::test]
async fn whatever_is_done_a_web_view_shows_with_its_square_and_no_other_is_there(
    cx: &mut TestAppContext,
) {
    let (h, views) = super::web_views::html_tabs::<4>(cx).await;
    let (rests, mut dice) = walk();
    for n in 0..rests {
        let done = a_few_moves(&mut dice, &h, cx, |cx, done| {
            let shown = on_screen(&h, cx);
            let squares: Vec<_> = views.iter().map(|(tab, _)| square(&h, cx, *tab)).collect();
            for (n, (tab, view)) in views.iter().enumerate() {
                let card = card(&h, cx, *tab);
                let case = format!("{tab} of {squares:?}, {card:?} after {done}");
                assert!(shows_in_its_square(view, &squares, n), "{case}");
                // What is on screen is there, or on its way.
                let there = squares[n].is_some() || card.is_some();
                assert!(there || !shown.contains(tab), "{case}");
                assert!(squares[n].is_none() || card.is_none(), "{case}");
            }
            let context = h.frame(cx, |w, _| w.context_stack().len());
            assert!(context > 0, "nothing drawn has the focus after {done}");
        });
        let shown = on_screen(&h, cx);
        for (tab, view) in &views {
            assert_eq!(view.is_visible(), shown.contains(tab), "{tab} after {done}");
            assert_eq!(card(&h, cx, *tab), None, "{tab} after {done}");
            if shown.contains(tab) {
                let page = in_square(&h, cx, *tab, |s, _| tile(s.find("page").bounds()));
                let at = is_at(view);
                assert!(same(at, page), "{at:?}, {page:?}: {tab} after {done}");
            }
        }
        // The shortcuts work.
        let drawer =
            |h: &Harness, cx: &mut TestAppContext| h.update(cx, |w, _| w.devtools().is_open());
        let was = drawer(&h, cx);
        h.press(cx, "secondary-alt-i", 1);
        assert_ne!(drawer(&h, cx), was, "after {done}");
        h.press(cx, "secondary-alt-i", 1);
        rest(&h, cx);
        if n % 10 == 0 {
            assert_eq!(asks_for_a_frame(&h, cx).0, 0, "after {done}");
        }
    }
}

#[gpui_kit::test]
async fn whatever_is_done_a_page_is_as_it_was_and_the_active_one_has_its_focus(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall", "/layers"]).await;
    let [form, tall, layers] = tabs[..] else {
        panic!()
    };
    server.answer("/long", scripted::Answer::frames(&long_document("/long")));
    let article = beside(&h, cx, "/long").await;
    let view = h.update(cx, |w, _| w.document_of(article).cloned());
    let view = view.expect("a document");
    view.update(cx, |d, cx| {
        d.scroll_by(rweb_flow::units::Lu::whole_px(3000), cx);
        d.select_all(cx);
    });
    // Each page has its focus in a field, with the caret in the middle of what was typed. One is in a dialog.
    click(&h, cx, layers, "ask");
    let mut fields = Vec::new();
    for (tab, id) in [(form, "draft"), (tall, "field"), (layers, "name")] {
        click(&h, cx, tab, id);
        h.types(cx, "abc");
        h.press(cx, "left", 1);
        fields.push((tab, field_with_focus(&h, cx)));
    }
    let wheel = ScrollDelta::Pixels(point(px(0.), px(-900.)));
    in_square(&h, cx, tall, |s, cx| s.scroll("page", wheel, cx));
    drawn(&h, cx);
    let state = |h: &Harness, cx: &mut TestAppContext| {
        let typed: Vec<_> = fields.iter().map(|(_, f)| in_field(h, cx, f)).collect();
        let read = view.read_with(cx, |d, _| {
            (d.flow().anchor().block, d.selected_text().len())
        });
        let down = h.update(cx, |w, _| w.page_scroll_of(tall));
        (typed, read, down)
    };
    let was = state(&h, cx);
    assert!(was.1.0 > 10, "{was:?}");
    let (rests, mut dice) = walk();
    for _ in 0..rests {
        let done = a_few_moves(&mut dice, &h, cx, |_, _| ());
        assert_eq!(state(&h, cx), was, "after {done}");
        let shown = on_screen(&h, cx);
        if shown.contains(&layers) {
            assert!(draws(&h, cx, layers, "sheet"), "after {done}");
        }
        let front = Some(active(&h, cx)).filter(|tab| shown.contains(tab));
        if let Some((_, field)) = fields.iter().find(|(tab, _)| Some(*tab) == front) {
            assert_eq!(&field_with_focus(&h, cx), field, "after {done}");
        }
        let context = h.frame(cx, |w, _| w.context_stack().len());
        assert!(context > 0, "nothing drawn has the focus after {done}");
    }
}

#[gpui_kit::test]
async fn a_square_has_round_corners_and_a_border_that_says_which_is_active(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    // What is painted around a square, by how far out it goes: how round it is there, how wide, and in
    // what colour.
    let around = |h: &Harness, cx: &mut TestAppContext, tab: TabKey, by: f32| {
        h.frame(cx, |w, _| {
            let at = w.find(("square", tab)).bounds().dilate(px(by));
            let scale = w.scale_factor();
            let found = boxes_at(w, at).into_iter().next()?;
            let (radius, width) = (found.corner_radii.top_left.0, found.border_widths.left.0);
            Some((radius / scale, width / scale, found.border_color))
        })
    };
    for active in [one, two] {
        stage(&h, cx, StageMove::Focus(active));
        for tab in [one, two] {
            let (radius, width, color) = around(&h, cx, tab, 0.).expect("a border");
            assert_eq!((radius, width), (RADIUS, BORDER));
            assert_eq!(color.a > 0.3, tab == active, "{color:?}");
            // The corners outside of it are the stage's, and so is all that is near.
            let (radius, width, color) = around(&h, cx, tab, 6.).expect("a ring");
            assert_eq!((radius, width, color.a), (RADIUS + 6., BORDER + 6., 1.));
        }
    }
    // They come and go with the frame.
    begin(&h, cx, StageMove::Solo(one));
    let mut was = RADIUS;
    for _ in 0..4 {
        turn(&h, cx, 40);
        let (radius, ..) = around(&h, cx, one, 0.).expect("a border on its way");
        assert!(radius > 0. && radius < was, "{radius} after {was}");
        was = radius;
    }
    rest(&h, cx);
    for by in [0., 6.] {
        assert!(around(&h, cx, one, by).is_none());
    }
}

#[gpui_kit::test]
async fn the_ground_of_the_stage_has_dots_where_no_square_is(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    // What is painted there, from below: where, and in what colour.
    type Quads = Vec<(TileRect, gpui_kit::Hsla)>;
    let ground = |h: &Harness, cx: &mut TestAppContext| -> (TileRect, Quads) {
        h.frame(cx, |w, _| {
            let scale = w.scale_factor();
            let stage = tile(w.find("stage").bounds());
            let quads = w.painted_quads().into_iter().filter_map(|q| {
                let shown = q.bounds.intersect(&q.content_mask.bounds);
                let at = shown.map(|v| px(v.0 / scale));
                Some((tile(at), q.background.as_solid()?))
            });
            (stage, quads.collect())
        })
    };
    let color_at = |quads: &Quads, x: f32, y: f32| {
        let mut over = quads.iter().rev();
        let found = over.find(|(rect, color)| color.a > 0. && rect.contains((x, y)));
        found.map(|(_, color)| color.a)
    };
    resize(&h, cx, 2560., 1440.);
    for tab in &tabs {
        stage(&h, cx, StageMove::DockToBar(*tab));
    }
    let (stage_at, quads) = ground(&h, cx);
    assert!(quads.len() < 400, "{}", quads.len());
    let mut dots = Vec::new();
    for x in 0..200 {
        for y in 0..200 {
            let (x, y) = (x as f32, y as f32);
            let a = color_at(&quads, stage_at.x + x + 0.5, stage_at.y + y + 0.5).unwrap();
            if a < 1. {
                dots.push((x, y));
            }
        }
    }
    let first = dots[0];
    assert_eq!(dots.len(), 100, "{dots:?}");
    let wanted = |n: usize| {
        (
            first.0 + 20. * (n / 10) as f32,
            first.1 + 20. * (n % 10) as f32,
        )
    };
    assert!(
        dots.iter().enumerate().all(|(n, dot)| *dot == wanted(n)),
        "{dots:?}"
    );

    // None under a square on its way or near one, and all the others.
    let one = tabs[0];
    stage(&h, cx, StageMove::Spread);
    begin(&h, cx, StageMove::Solo(one));
    let (mut shown, mut covered, mut beside) = (0, 0, 0);
    for _ in 0..8 {
        turn(&h, cx, 20);
        let (_, quads) = ground(&h, cx);
        let at = square(&h, cx, one).unwrap();
        let near = TileRect::new(at.x - 6., at.y - 6., at.w + 12., at.h + 12.);
        let mut x = stage_at.x + first.0 + 0.5;
        while x < stage_at.x + stage_at.w - 11. {
            let mut y = stage_at.y + first.1 + 0.5;
            while y < stage_at.y + stage_at.h - 11. {
                let dot = color_at(&quads, x, y).is_some_and(|a| a < 0.2);
                if near.contains((x, y)) {
                    assert!(!dot, "{x}, {y} of {at:?}");
                    covered += 1;
                    beside += usize::from(!at.contains((x, y)));
                } else {
                    shown += usize::from(dot);
                }
                y += 20.;
            }
            x += 20.;
        }
    }
    assert!(
        shown > 1000 && covered > 1000 && beside > 50,
        "{shown}, {covered}, {beside}"
    );
    // And none in one that is alone.
    rest(&h, cx);
    let (stage_at, quads) = ground(&h, cx);
    let dots = quads.iter().filter(|(at, color)| {
        at.h == 1. && at.w == stage_at.w && at.y > stage_at.y + 34. && color.a < 0.2
    });
    assert_eq!(dots.count(), 0);
}

#[gpui_kit::test]
async fn one_square_alone_has_a_frame_only_on_its_way(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    let view = h.view.clone();
    fixture::serve_page(&server, "/draft", "/draft", clipboard);
    stage(&h, cx, StageMove::Solo(one));
    go(&h, cx, "/draft");
    h.ready(cx).await;
    // A window too low for the drawer and what the square has to show above its page.
    resize(&h, cx, 1000., 240.);
    h.frame(cx, |w, cx| {
        view.update(cx, |b, cx| b.toggle_devtools(w, cx))
    });
    let fits = |h: &Harness, cx: &mut TestAppContext| {
        h.frame(cx, |w, _| {
            let deny = w.within(("square", one)).find("prompt-deny").bounds();
            let (stage, drawer) = (w.find("stage").bounds(), w.find("devtools").bounds());
            assert_eq!(stage.bottom(), drawer.top());
            (deny.bottom() <= drawer.top(), drawer.size.height)
        })
    };
    let (seen, drawer) = fits(&h, cx);
    assert!(seen);
    // Beside another the drawer has half of the room, on the way too, and again what is left once the
    // square is there.
    begin(&h, cx, pull(two));
    assert_eq!(fits(&h, cx).1, px(100.));
    rest(&h, cx);
    begin(&h, cx, StageMove::Solo(one));
    turn(&h, cx, 100);
    assert_eq!(fits(&h, cx).1, px(100.));
    rest(&h, cx);
    assert_eq!(fits(&h, cx), (true, drawer));
}
