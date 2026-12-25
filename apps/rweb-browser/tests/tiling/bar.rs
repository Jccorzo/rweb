//! The header of a square and the rows below it: what a header shows in the room it has, what its
//! buttons do and to which square, and that what a page asks for can be read and answered in the
//! smallest one.

use gpui_kit::{ScrollDelta, point};
use rweb_browser::desks::DockEdge;

use super::find::query;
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
    // Half of the window, the least that has a path, and less than that.
    for (ratio, has_path) in [(0.5, true), (0.41, true), (0.36, false), (0.18, false)] {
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
            assert_eq!(label(&h, cx, one, "hits"), "300 hits");
            let path = at(&h, cx, one, "url-path").unwrap();
            assert!(path.size.width < was.size.width, "{ratio}");
            assert!(path.right() <= hits.left(), "{ratio}");
            assert!(hits.right() <= before[2].left(), "{ratio}");
        }
        h.update(cx, |w, cx| w.close_find(cx));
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
    // The bar may be at any edge, and the button that goes there stays where it is.
    let dock = at(&h, cx, one, "dock");
    stage(&h, cx, StageMove::SetDockEdge(DockEdge::Bottom));
    assert_eq!(at(&h, cx, one, "dock"), dock);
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
