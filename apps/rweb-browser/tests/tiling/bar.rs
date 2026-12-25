//! The header of a square and the rows below it: what a header shows in the room it has, what its
//! buttons do and to which square, and that what a page asks for can be read and answered in the
//! smallest one. And the bar with the desks and the tabs: where it is, what a press on what is in it
//! does, and what it says of tabs that are not on screen.

use gpui_kit::{Modifiers, ScrollDelta, point};
use rweb_browser::bsp::{STAGE_PAD_PX, TileRect};
use rweb_browser::desks::DockEdge;

use super::find::{query, said};
use super::gestures::popover;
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

/// Clicks button `id` of the browser's in square `tab`, as a user does.
fn push(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: &'static str) {
    in_square(h, cx, tab, |s, cx| s.click(id, cx));
    drawn(h, cx);
}

/// How strong the border around button `id` of square `tab` is: 1 while the keyboard has it.
fn border(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: impl Into<ElementId>) -> f32 {
    drawn(h, cx);
    h.frame(cx, |w, _| {
        let at = w.within(("square", tab)).find(id).bounds();
        let borders = boxes_at(w, at);
        borders.iter().map(|q| q.border_color.a).fold(0., f32::max)
    })
}

/// Goes on with Tab until button `id` of square `tab` has the keyboard.
pub(super) fn tab_to(h: &Harness, cx: &mut TestAppContext, tab: TabKey, id: impl Into<ElementId>) {
    let id = id.into();
    for _ in 0..80 {
        h.press(cx, "tab", 1);
        if border(h, cx, tab, id.clone()) > 0.99 {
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
async fn the_path_gives_way_to_how_much_was_found(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let path = "/orders/of/this/week/and/of/all/the/weeks/before/it";
    server.answer(path, scripted::Answer::frames(&long_document(path)));
    go(&h, cx, path);
    h.ready(cx).await;
    let one = active(&h, cx);
    fixture::serve(&server, "/tall", "/tall", CapabilityMask::EMPTY);
    beside(&h, cx, "/tall").await;
    // Half of the window, the least that has a path, whose room is not enough, and less than that.
    let cases = [
        (0.5, true, true),
        (0.41, true, false),
        (0.36, false, false),
        (0.18, false, false),
    ];
    for (ratio, has_path, has_room) in cases {
        split(&h, cx, &[], ratio);
        let always = |h: &Harness, cx: &mut TestAppContext| {
            ["engine-badge", "url-host", "lock"].map(|id| at(h, cx, one, id).unwrap())
        };
        let before = always(&h, cx);
        let path = at(&h, cx, one, "url-path");
        assert_eq!(path.is_some(), has_path, "{ratio}");
        assert!(at(&h, cx, one, "hits").is_none());
        h.update(cx, |w, cx| w.find_text("number", cx));
        // The badge, the host and the lock stay as they are.
        for (was, is) in before.iter().zip(always(&h, cx)) {
            assert!((is.left() - was.left()).abs() < px(1.), "{ratio}");
            assert!((is.size.width - was.size.width).abs() < px(1.), "{ratio}");
        }
        let hits = at(&h, cx, one, "hits");
        assert_eq!(hits.is_some(), has_path, "{ratio}");
        if let Some((hits, was)) = hits.zip(path) {
            assert_eq!(said(&h, cx, one).as_deref(), Some("300 hits"));
            let path = at(&h, cx, one, "url-path").unwrap();
            let in_sight = hits.bottom() <= at(&h, cx, one, "header").unwrap().bottom();
            assert_eq!(in_sight, has_room, "{ratio}");
            assert_eq!(path.size.width < was.size.width, has_room, "{ratio}");
            if has_room {
                assert!(path.right() <= hits.left(), "{ratio}");
                assert!(hits.right() <= before[2].left(), "{ratio}");
            }
        }
        h.update(cx, |w, cx| w.close_find(cx));
    }
}

/// The host says whose page it is, however long it is: how much was found has the room the path had, and
/// none of the host's.
#[gpui_kit::test]
async fn how_much_was_found_takes_nothing_from_a_host(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let origin = "https://orders.of-this-week.shop.test";
    let path = "/orders/of/this/week";
    server.answer_url(
        &format!("{origin}{path}"),
        scripted::Answer::frames(&long_document(path)),
    );
    h.update(cx, |w, cx| w.open_address(origin, path, cx));
    h.ready(cx).await;
    let one = active(&h, cx);
    fixture::serve(&server, "/tall", "/tall", CapabilityMask::EMPTY);
    beside(&h, cx, "/tall").await;
    let mut shown = Vec::new();
    for width in [
        900., 950., 1000., 1050., 1100., 1150., 1200., 1300., 1400., 1800.,
    ] {
        cx.simulate_window_resize(h.window, size(px(width), px(700.)));
        drawn(&h, cx);
        let all = |h: &Harness, cx: &mut TestAppContext| {
            ["url-host", "handle", "lock"].map(|id| at(h, cx, one, id).unwrap())
        };
        let before = all(&h, cx);
        h.update(cx, |w, cx| w.find_text("number", cx));
        let after = all(&h, cx);
        for (was, is) in before.iter().zip(&after).step_by(2) {
            assert!((is.left() - was.left()).abs() < px(1.), "{width}");
            assert!(
                (is.size.width - was.size.width).abs() < px(1.),
                "{width}: {was:?} {is:?}"
            );
        }
        let taken = after[1].size.width;
        assert!(
            taken >= px(rweb_browser::header::HANDLE_PX) - px(1.),
            "{width}"
        );
        // It is there whole and in the room between, or it is out of sight.
        let header = at(&h, cx, one, "header").unwrap();
        let hits = at(&h, cx, one, "hits").unwrap();
        assert_eq!(said(&h, cx, one).as_deref(), Some("300 hits"));
        let in_sight = hits.bottom() <= header.bottom();
        if in_sight {
            assert!(after[0].right() <= hits.left() && hits.right() <= after[2].left());
        }
        assert!(
            in_sight || hits.top() >= header.bottom() - px(1.),
            "{width}"
        );
        // The path is there where nothing takes its room.
        let path = at(&h, cx, one, "url-path").unwrap().size.width;
        h.update(cx, |w, cx| w.close_find(cx));
        let whole = at(&h, cx, one, "url-path").unwrap().size.width;
        assert!(
            in_sight || (path - whole).abs() < px(1.),
            "{width}: {path} {whole}"
        );
        shown.push(in_sight);
    }
    assert_eq!((shown[0], shown.last()), (false, Some(&true)), "{shown:?}");
    assert!(shown.is_sorted(), "{shown:?}");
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
        let (answer, _body) = scripted::Answer::awaited();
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
    let nowhere = format!("/{}", "never-heard-of".repeat(40));
    go(&h, cx, &nowhere);
    h.until(cx, "the load to fail", |w, _| {
        matches!(w.active().load_state(), LoadState::Failed { .. })
    })
    .await;
    let error = h.update(cx, |w, _| match w.active().url_bar() {
        rweb_browser::urlbar::UrlBar::Failed { error } => error,
        bar => panic!("{bar:?}"),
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
pub(super) async fn asked_in_a_corner(
    cx: &mut TestAppContext,
    asks: &[Capability],
) -> (Harness, Vec<TabKey>) {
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
pub(super) fn in_sight(
    h: &Harness,
    cx: &mut TestAppContext,
    tab: TabKey,
    id: &'static str,
) -> bool {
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
    // The find row takes its height from what there is for it.
    for (height, finding) in [(151., true), (115., false)] {
        resize(&h, cx, 500., height);
        h.update(cx, |w, cx| match finding {
            true => w.find_text("", cx),
            false => w.close_find(cx),
        });
        drawn(&h, cx);
        h.frame(cx, |w, _| {
            assert_eq!(w.try_find("find-bar").is_some(), finding);
            assert!(w.find("stage").bounds().bottom() <= px(height));
            assert!(w.find("prompt").bounds().bottom() <= px(height));
        });
    }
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
    let buttons = ["lock", "devtools-toggle"];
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
    // What the badge opens has it, until it is closed.
    push(&h, cx, tab, "engine-badge");
    assert!(popover(&h, cx));
    h.press(cx, "escape", 1);
    assert!(!popover(&h, cx));
    assert_eq!(field_with_focus(&h, cx), field);
    assert_eq!(in_field(&h, cx, &field), caret);
    h.types(cx, "x");
    assert_eq!(in_field(&h, cx, &field).0, "fixrst");

    // In the find field too.
    h.press(cx, "secondary-f", 1);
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
        drawn(h, cx);
    };
    for push in [by_mouse, by_keyboard] {
        stage(&h, cx, StageMove::Focus(two));
        assert_eq!(label(&h, cx, one, "lock"), "Lock Square");
        push(&h, cx, one, "lock");
        assert!(is_locked(&h, cx, one) && !is_locked(&h, cx, two));
        assert_eq!(label(&h, cx, one, "lock"), "Unlock Square");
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
    assert!(popover(&h, cx));
    // It says what is known of the page of that square, and is below its header.
    let popover = h.frame(cx, |w, _| w.find("engine-info").bounds());
    let of_one = at(&h, cx, one, "header").unwrap();
    assert!(of_one.left() <= popover.left() && popover.left() < of_one.right());
    h.frame(cx, |w, cx| w.click("engine-info-close", cx));
    // These two are about the active square: theirs is, then.
    press(&h, cx, "devtools-toggle");
    assert_eq!(active(&h, cx), one);
    assert!(h.update(cx, |w, _| w.devtools().is_open()));
    press(&h, cx, "find");
    assert_eq!(active(&h, cx), one);
    assert!(query(&h, cx).is_some());
    // Also when the keyboard comes to it from another square.
    h.press(cx, "escape", 1);
    stage(&h, cx, StageMove::Focus(two));
    assert_eq!(query(&h, cx), None);
    tab_to(&h, cx, one, "find");
    assert_eq!(active(&h, cx), two);
    h.press(cx, "enter", 1);
    assert_eq!(active(&h, cx), one);
    h.types(cx, "x");
    let typed = query(&h, cx);
    assert_eq!(typed.as_deref(), Some("x"), "and its field has the focus");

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
    drawn(h, cx);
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
            // The bar has one edge of the window, the find row the upper part of the rest and the
            // drawer the lower one.
            let window = TileRect::new(0., 0., width, height);
            let bar = tile(w.find("bar").bounds());
            let below = w.try_find("devtools").map(|d| tile(d.bounds()));
            assert_eq!(below.is_some(), drawer, "{case}");
            let below = below.unwrap_or(TileRect::new(stage.x, stage.y + stage.h, stage.w, 0.));
            let row = w.try_find("find-bar").map(|f| tile(f.bounds()));
            assert_eq!(row.is_some(), find, "{case}");
            let row = row.unwrap_or(TileRect::new(stage.x, stage.y, stage.w, 0.));
            assert!(same(
                row,
                TileRect::new(stage.x, stage.y - row.h, stage.w, row.h)
            ));
            assert_eq!(row.h, if find { 36. } else { 0. }, "{case}");
            let room = TileRect::new(stage.x, row.y, stage.w, row.h + stage.h + below.h);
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
    leave_composer(&h, cx);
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

    for was_active in [form, article] {
        click_on(&h, cx, ("desk", 0usize));
        assert_eq!(selected(&h, cx), [true, false, false]);
        assert_eq!(
            (on_screen(&h, cx), active(&h, cx)),
            (tabs.clone(), was_active)
        );
        assert_eq!(read_to(&h, cx, article, 0), read);
        assert_eq!(pills(&h, cx), tabs);
        // With the keyboard too, which comes through the article on its way to the bar.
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
        // While something is open over all of it a click closes that, and does nothing else.
        let was = on_screen(&h, cx);
        push(&h, cx, three, "engine-badge");
        assert!(popover(&h, cx));
        by_mouse(&h, cx, one);
        assert_eq!(now(&h, cx), (was.clone(), three));
        assert!(!popover(&h, cx));
        // One that is there already is made the active one, where it is.
        click_pill(&h, cx, one);
        assert_eq!(now(&h, cx), (was, one));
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
    h.new_tab(cx);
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
    leave_composer(&h, cx);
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
            let (row, pill) = (w.find("pills").bounds(), pill(w, tab).bounds());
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
