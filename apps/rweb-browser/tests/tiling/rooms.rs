//! How much room the squares have: below the bar, above the devtools drawer, in a window of any size.

use super::*;

/// Makes the window `width` by `height` and draws what that leaves.
fn resize(h: &Harness, cx: &mut TestAppContext, width: f32, height: f32) {
    cx.simulate_window_resize(h.window, size(px(width), px(height)));
    cx.run_until_parked();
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
    for (height, open) in [(700., false), (700., true), (330., true), (90., true)] {
        resize(&h, cx, 1000., height);
        if h.update(cx, |w, _| w.devtools().is_open()) != open {
            drawer(&h, cx);
        }
        h.frame(cx, |w, _| {
            let window = w.bounds().size;
            let stage = w.find("stage").bounds();
            assert!(pill(w, tabs[0]).bounds().bottom() <= stage.top());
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
            heights.push((bottom, window, below.map(|d| d.size.height)));
        });
    }
    assert_eq!(
        heights[1].2,
        Some(px(300.)),
        "all of it where there is room"
    );
    assert!(heights[2].2 < Some(px(150.)));
}

/// The rows above a page keep their height, and the drawer gives way: what is asked can be answered,
/// and the drawer closed again.
#[gpui_kit::test]
async fn the_drawer_leaves_the_toolbar_and_the_prompt_of_a_page_in_sight(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let clipboard = CapabilityMask::EMPTY.with(Capability::ClipboardRead);
    fixture::serve(&server, "/p", "/clipboard", clipboard);
    go(&h, cx, "/p");
    h.ready(cx).await;
    drawer(&h, cx);
    for height in [700., 600., 420., 380., 360., 340.] {
        resize(&h, cx, 1000., height);
        h.frame(cx, |w, _| {
            for id in ["url", "prompt", "prompt-allow-page"] {
                let found = w.find(id);
                assert!(found.visible(), "{id} in a window {height} high");
                let drawer = w.find("devtools").bounds();
                assert!(found.bounds().bottom() <= drawer.top(), "{id} at {height}");
            }
        });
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
