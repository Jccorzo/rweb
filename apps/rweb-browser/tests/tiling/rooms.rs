//! How much room the squares have: below the bar, above the devtools drawer, in a window of any size.

use gpui_kit::{ScrollDelta, SharedString, point};
use rweb_browser::desks::{DockEdge, MobileStageMode};

use super::*;

/// Makes the window `width` by `height` and draws what that leaves.
fn resize(h: &Harness, cx: &mut TestAppContext, width: f32, height: f32) {
    cx.simulate_window_resize(h.window, size(px(width), px(height)));
    cx.run_until_parked();
    drawn(h, cx);
}

/// Opens or closes find.
fn finding(h: &Harness, cx: &mut TestAppContext, open: bool) {
    match open {
        true => h.update(cx, |w, cx| w.find_text("", cx)),
        false => h.update(cx, |w, cx| w.close_find(cx)),
    }
    drawn(h, cx);
}

/// Opens or closes the devtools drawer.
fn drawer(h: &Harness, cx: &mut TestAppContext) {
    let view = h.view.clone();
    h.frame(cx, |w, cx| {
        view.update(cx, |b, cx| b.toggle_devtools(w, cx))
    });
    drawn(h, cx);
}

#[gpui_kit::test]
async fn a_narrow_window_shows_one_of_its_squares(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let on_screen = |h: &Harness, cx: &mut TestAppContext| {
        let ids = h.update(cx, |w, _| w.tabs().desks().on_screen());
        h.frame(cx, |w, _| {
            for tab in &tabs {
                let square = w.try_find(("square", *tab));
                assert_eq!(square.is_some(), ids.contains(tab));
            }
        });
        ids
    };
    resize(&h, cx, 700., 700.);
    assert_eq!(on_screen(&h, cx), [tabs[1]]);
    resize(&h, cx, 1000., 700.);
    assert_eq!(on_screen(&h, cx), tabs);
}

#[gpui_kit::test]
async fn squares_fill_the_room_between_the_bar_and_the_drawer(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let mut heights = Vec::new();
    let sizes = [(700., false), (700., true), (330., true), (90., true)];
    let sizes = [false, true].map(|row| sizes.map(|(height, open)| (height, open, row)));
    for (height, open, row) in sizes.into_iter().flatten() {
        // The find row takes its height, and leaves the rest as it is without it.
        resize(&h, cx, 1000., height + if row { 36. } else { 0. });
        finding(&h, cx, row);
        if h.update(cx, |w, _| w.devtools().is_open()) != open {
            drawer(&h, cx);
        }
        h.frame(cx, |w, _| {
            let window = w.bounds().size;
            let stage = w.find("stage").bounds();
            assert!(pill(w, tabs[0]).bounds().bottom() <= stage.top());
            // The find row is between the bar and the stage, over all of the window's width.
            let find = w.try_find("find-bar").map(|f| f.bounds());
            assert_eq!(find.is_some(), row);
            if let Some(find) = find {
                assert_eq!(
                    (find.bottom(), find.size.width),
                    (stage.top(), window.width)
                );
                assert_eq!(find.top(), px(40.), "right below the bar");
                assert_eq!(find.size.height, px(36.));
            }
            let below = w.try_find("devtools").map(|d| d.bounds());
            assert_eq!(below.is_some(), open);
            assert_eq!(stage.bottom(), below.map_or(stage.bottom(), |d| d.top()));
            let bottom = below.map_or(stage.bottom(), |d| d.bottom());
            for tab in &tabs {
                let square = w.find(("square", *tab)).bounds();
                // As much room below them as above.
                let room = square.top() - stage.top();
                // What is drawn begins and ends at whole pixels of the screen.
                let below = stage.bottom() - square.bottom();
                assert!(room > px(0.) && (below - room).abs() < px(1.));
                assert!(!boxes_at(w, square).is_empty(), "a thin frame");
                if height > 300. {
                    let square = w.within(("square", *tab));
                    assert!(square.find("url").visible() && square.find("page").visible());
                }
            }
            if let Some(drawer) = below.filter(|_| height < 700.) {
                // Half of what is left is the squares'.
                let more = drawer.size.height - stage.size.height;
                assert!(more.abs() <= px(1.), "{more:?} at {height}");
            }
            heights.push((bottom, window, below.map(|d| d.size.height)));
        });
    }
    assert_eq!(
        heights[1].2,
        Some(px(300.)),
        "all of it where there is room"
    );
    assert!(heights[2].2 < Some(px(150.)));
    for (without, with) in heights[..4].iter().zip(&heights[4..]) {
        assert_eq!(with.2, without.2);
    }
}

/// The field stays where it is while it is typed in, whatever is found, and gives way in a window that is
/// too narrow for the row: its buttons are there to press.
#[gpui_kit::test]
async fn the_find_row_is_at_the_end_and_can_be_closed_in_any_window(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/draft"]).await;
    let mut fields = Vec::new();
    for width in [1000., 420., 240.] {
        resize(&h, cx, width, 700.);
        let mut there = Vec::new();
        for query in ["", "nothing of the kind", "a"] {
            h.update(cx, |w, cx| w.find_text(query, cx));
            drawn(&h, cx);
            there.push(h.frame(cx, |w, _| {
                let row = w.find("find-bar").bounds();
                let mut from = w.find("find-field").bounds().right();
                for id in ["find-previous", "find-next", "find-close"] {
                    let button = w.find(id).bounds();
                    assert!(button.left() >= from, "{id} at {width}");
                    from = button.right();
                }
                assert!(
                    from <= row.right() && row.right() - from < px(10.),
                    "{width}"
                );
                let said = w.find("find-count").bounds();
                assert!(said.left() >= row.left(), "{width}");
                assert!(said.right() <= w.find("find-field").bounds().left());
                w.find("find-field").bounds()
            }));
        }
        assert!(there.iter().all(|at| *at == there[0]), "{there:?}");
        fields.push(there[0].size.width);
    }
    assert_eq!(fields[..2], [px(240.); 2]);
    assert!(fields[2] >= px(60.) && fields[2] < px(240.), "{fields:?}");
    // The smallest one can still be closed with the pointer.
    h.frame(cx, |w, cx| w.click("find-close", cx));
    drawn(&h, cx);
    assert!(h.frame(cx, |w, _| w.try_find("find-bar").is_none()));
}

/// What was found is whole as long as the field can give way to it, and what of it there is no room for then is
/// its end.
#[gpui_kit::test]
async fn the_field_of_find_gives_way_before_what_was_found_is_cut(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/draft"]).await;
    server.answer("/long", scripted::Answer::frames(&long_document("/long")));
    beside(&h, cx, "/long").await;
    let row = |h: &Harness, cx: &mut TestAppContext| {
        h.frame(cx, |w, _| {
            ["find-count", "find-said", "find-field", "find-close"].map(|id| w.find(id).bounds())
        })
    };
    let mut cut = Vec::new();
    for (mode, says) in [
        (MobileStageMode::OneUp, "1 of 300"),
        (MobileStageMode::TwoUpSplit, "1 of 300 hits · 1 square"),
    ] {
        stage(&h, cx, StageMove::SetMobileMode(mode));
        for width in [700., 420., 375., 300., 260., 240.] {
            resize(&h, cx, width, 700.);
            h.update(cx, |w, cx| w.find_text("number", cx));
            drawn(&h, cx);
            let found = h.update(cx, |w, _| w.tabs().find_label());
            assert_eq!(found, says);
            let [count, said, field, close] = row(&h, cx);
            assert!(said.left() >= count.left(), "{width}: {said:?} {count:?}");
            assert!(count.right() <= field.left() && field.right() <= close.left());
            assert!(close.right() <= px(width), "{width}");
            let is_cut = said.right() > count.right() + px(0.5);
            if is_cut {
                assert_eq!(field.size.width, px(60.), "{width}");
            } else {
                // It stands right before the field.
                assert!((count.right() - said.right()).abs() < px(1.), "{width}");
            }
            cut.push((width, is_cut));
        }
    }
    let of_one = &cut[..6];
    assert!(of_one.iter().all(|(_, is_cut)| !is_cut), "{of_one:?}");
    let of_two: Vec<bool> = cut[6..].iter().map(|(_, is_cut)| *is_cut).collect();
    assert!(!of_two[2] && of_two[5], "{of_two:?}");
}

/// The rows above a page keep their height, and the drawer gives way: what is asked can be answered.
#[gpui_kit::test]
async fn the_drawer_leaves_the_toolbar_and_the_prompt_of_a_page_in_sight(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    fixture::serve(&server, "/p", "/clipboard", clipboard);
    go(&h, cx, "/p");
    h.ready(cx).await;
    drawer(&h, cx);
    for row in [true, false] {
        finding(&h, cx, row);
        for height in [700., 600., 420., 380., 360., 340.] {
            resize(&h, cx, 1000., height + if row { 36. } else { 0. });
            h.frame(cx, |w, _| {
                let find = w.try_find("find-bar").map(|f| f.bounds().size.height);
                assert_eq!(find, row.then_some(px(36.)));
                for id in ["url", "prompt", "prompt-allow-page"] {
                    let found = w.find(id);
                    assert!(found.visible(), "{id} in a window {height} high");
                    let drawer = w.find("devtools").bounds();
                    assert!(found.bounds().bottom() <= drawer.top(), "{id} at {height}");
                }
            });
        }
    }
    // A long page does not push the drawer out.
    for path in ["/tall", "/long"] {
        fixture::serve_page(&server, "/tall", "/tall", CapabilityMask::EMPTY);
        server.answer("/long", scripted::Answer::frames(&long_document("/long")));
        go(&h, cx, path);
        h.ready(cx).await;
        for height in [340., 700.] {
            resize(&h, cx, 1000., height);
            h.frame(cx, |w, _| {
                let (page, drawer) = (w.find("page").bounds(), w.find("devtools").bounds());
                assert_eq!(page.bottom(), drawer.top());
                assert!(drawer.top() < px(height), "{path} at {height}: {drawer:?}");
                assert!(height < 700. || drawer.size.height == px(300.));
            });
        }
    }
}

/// Its first row says which page all of it is about, and closes it.
#[gpui_kit::test]
async fn the_drawer_has_three_columns_where_there_is_room_for_them(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/tall"]).await;
    drawer(&h, cx);
    let lists = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.frame(cx, |w, _| {
            let ids = ["devtools-stats", "devtools-network", "devtools-console"];
            ids.map(|id| w.find(id).bounds())
        })
    };
    let [page, network, console] = lists(&h, cx);
    assert!(page.top() == network.top() && network.top() == console.top());
    assert!(page.right() < network.left() && network.right() < console.left());
    let widths = [page, network, console].map(|list| f32::from(list.size.width));
    assert!(
        widths.iter().all(|w| (w - widths[0]).abs() < 1.),
        "{widths:?}"
    );
    h.frame(cx, |w, _| {
        let drawer = w.find("devtools").bounds();
        let (host, path) = (
            w.find("devtools-host").bounds(),
            w.find("devtools-path").bounds(),
        );
        let close = w.find("devtools-close").bounds();
        assert!(host.right() <= path.left() && path.right() < close.left());
        assert!(close.bottom() - drawer.top() <= px(29.) && page.top() - drawer.top() >= px(28.));
        // A list with nothing in it says so.
        let cookies = w
            .find("devtools-cookies")
            .label()
            .unwrap_or_default()
            .to_owned();
        assert_eq!(cookies, "Cookies\nNone");
    });
    // In a narrow window they are below each other.
    resize(&h, cx, 739., 700.);
    let [page, network, console] = lists(&h, cx);
    assert!(page.bottom() < network.top() && network.bottom() < console.top());
    assert!(page.left() == network.left() && network.left() == console.left());
    h.frame(cx, |w, cx| w.click("devtools-close", cx));
    h.frame(cx, |w, _| assert!(w.try_find("devtools").is_none()));
}

/// However long a line in them is, the lists of the developer tools are in the drawer. Where they are below
/// each other they scroll as one.
#[gpui_kit::test]
async fn every_list_of_the_drawer_can_be_read(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/draft"]).await;
    drawer(&h, cx);
    for (width, height, edge, beside) in [
        (1000., 700., DockEdge::Top, true),
        // A rail takes room from it.
        (1000., 700., DockEdge::Left, true),
        (900., 700., DockEdge::Right, false),
        (500., 400., DockEdge::Top, false),
        (300., 300., DockEdge::Top, false),
    ] {
        resize(&h, cx, width, height);
        stage(&h, cx, StageMove::SetDockEdge(edge));
        let groups = |h: &Harness, cx: &mut TestAppContext| {
            let ids = ["", "-stats", "-network", "-cookies", "-diagnostics"];
            let ids = ids.map(|id| SharedString::from(format!("devtools{id}")));
            h.frame(cx, |w, _| ids.map(|id| w.find(id).bounds()))
        };
        let scroll = |h: &Harness, cx: &mut TestAppContext, by: f32| {
            let by = ScrollDelta::Pixels(point(px(0.), px(by)));
            h.frame(cx, |w, cx| w.scroll("devtools-columns", by, cx));
            drawn(h, cx);
        };
        let [all, stats, network, cookies, diagnostics] = groups(&h, cx);
        for group in [stats, network, cookies, diagnostics] {
            assert!(
                group.left() >= all.left() && group.right() <= all.right(),
                "{width}: {group:?}"
            );
        }
        if beside {
            assert!(stats.right() < network.left() && stats.top() == network.top());
            assert!(network.right() < cookies.left());
            continue;
        }
        assert!(stats.top() < all.bottom() && stats.bottom() < network.top());
        assert!(network.bottom() < cookies.top());
        scroll(&h, cx, -5000.);
        let [.., last] = groups(&h, cx);
        assert!(
            last.top() >= all.top() && last.bottom() <= all.bottom(),
            "{width}: {last:?}"
        );
        scroll(&h, cx, 5000.);
    }
}
