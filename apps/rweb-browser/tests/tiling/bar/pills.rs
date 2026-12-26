//! What the pills of the bar and the desks show: how wide the pills are, what stands on one and where, and
//! what a desk looks like that is in front, in use or empty.

use super::*;

/// The pills of the desk in front as they are drawn, in the order of the row.
fn row(h: &Harness, cx: &mut TestAppContext) -> Vec<TileRect> {
    drawn(h, cx);
    let tabs = in_the_bar(h, cx);
    let places = h.update(cx, |w, _| w.bar_places());
    tabs.iter().map(|tab| places.pills[tab]).collect()
}

/// Where `id` on the pill of `tab` is, if it is there.
fn on(
    h: &Harness,
    cx: &mut TestAppContext,
    tab: TabKey,
    id: impl Into<ElementId>,
) -> Option<Bounds<Pixels>> {
    let id = id.into();
    drawn(h, cx);
    h.frame(cx, |w, _| {
        let pill = w.within(("pill", tab)).try_find(id);
        pill.map(|part| part.bounds())
    })
}

/// Puts the pointer in the middle of `id`.
fn point_at(h: &Harness, cx: &mut TestAppContext, id: impl Into<ElementId>) {
    let id = id.into();
    h.frame(cx, |w, cx| w.hover(id, cx));
    drawn(h, cx);
}

#[gpui_kit::test]
async fn all_pills_of_a_bar_have_one_width(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/draft"]).await;
    let mut last = f32::MAX;
    let mut widths = Vec::new();
    for n in 1..14 {
        let row = row(&h, cx);
        assert_eq!(row.len(), n);
        let (least, most) = row.iter().fold((f32::MAX, 0f32), |(least, most), pill| {
            (least.min(pill.w), most.max(pill.w))
        });
        assert!(most - least < 1., "{row:?}");
        assert!(least > 89. && most < 191. && most < last + 1., "{row:?}");
        // They are as wide as there is room for: only where that is the least does one not fit.
        let room = h.frame(cx, |w, _| tile(w.find("pills").bounds()));
        let ends = row[n - 1].x + row[n - 1].w;
        let begins = row[0].x;
        let fits = begins >= room.x && ends <= room.x + room.w;
        assert!(fits || most < 91., "{n}: {row:?} in {room:?}");
        widths.push(most);
        last = most;
        open_tabs(&h, cx, 1);
    }
    assert!(widths[0] > 189. && *widths.last().unwrap() < 91.);
    assert!(
        widths.iter().any(|w| (100. ..180.).contains(w)),
        "{widths:?}"
    );
    // In a rail they are as wide as that has room for, however many.
    stage(&h, cx, StageMove::SetDockEdge(DockEdge::Left));
    assert!(row(&h, cx).iter().all(|pill| pill.w == 190.));
}

#[gpui_kit::test]
async fn the_next_tab_comes_to_the_button_that_closed_one(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    open_tabs(&h, cx, 8);
    stage(&h, cx, StageMove::Solo(tabs[0]));
    let was = row(&h, cx);
    assert!(was[0].w < 160., "{was:?}");
    let all = in_the_bar(&h, cx);
    // Where the button of the third one is once the pointer is on that.
    point_at(&h, cx, ("pill", all[2]));
    let button = on(&h, cx, all[2], ("pill-close", all[2])).unwrap().center();
    for n in 1..=4 {
        press_at(&h, cx, button);
        rest(&h, cx);
        let mut left = all.clone();
        left.drain(2..2 + n);
        assert_eq!(in_the_bar(&h, cx), left);
        assert!(
            row(&h, cx)
                .iter()
                .all(|pill| (pill.w - was[0].w).abs() < 1.)
        );
    }
    // Those of another desk are as wide as they are there.
    let held = row(&h, cx)[0].w;
    click_on(&h, cx, ("desk", 1usize));
    assert!(row(&h, cx)[0].w > 189.);
    click_on(&h, cx, ("desk", 0usize));
    press_at(&h, cx, button);
    rest(&h, cx);
    // They have all the room again once the pointer has left the bar.
    point_at(&h, cx, "stage");
    assert!(row(&h, cx)[0].w > held + 10.);
    // By any other way than in the bar they have it at once.
    let wide = row(&h, cx)[0].w;
    h.press(cx, "secondary-w", 1);
    rest(&h, cx);
    assert!(row(&h, cx)[0].w > wide || wide > 189.);
}

#[gpui_kit::test]
async fn an_end_of_the_row_fades_that_hides_something(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    // What is painted over the ends of the row that is of more than one colour.
    let fades = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.frame(cx, |w, cx| w.simulate_next_frame(cx));
        drawn(h, cx);
        h.frame(cx, |w, _| {
            let row = tile(w.find("pills").bounds());
            let scale = w.scale_factor();
            let quads = w.painted_quads().into_iter();
            let fades = quads.filter(|q| q.background.as_solid().is_none());
            let at: Vec<TileRect> = fades
                .map(|q| tile(q.bounds.map(|v| px(v.0 / scale))))
                .filter(|at| at.w == 24. && at.h == row.h)
                .collect();
            let left = at.iter().any(|at| at.x == row.x);
            let right = at
                .iter()
                .any(|at| (at.x + at.w - row.x - row.w).abs() < 0.1);
            assert_eq!(at.len(), usize::from(left) + usize::from(right), "{at:?}");
            (left, right)
        })
    };
    assert_eq!(fades(&h, cx), (false, false));
    open_tabs(&h, cx, 5);
    assert_eq!(fades(&h, cx), (false, false), "all of it is there");
    open_tabs(&h, cx, 12);
    assert_eq!(fades(&h, cx), (true, false));
    let scroll = |h: &Harness, cx: &mut TestAppContext, by: f32| {
        let by = ScrollDelta::Pixels(point(px(0.), px(by)));
        h.frame(cx, |w, cx| w.scroll("pills", by, cx));
    };
    scroll(&h, cx, 100.);
    assert_eq!(fades(&h, cx), (true, true));
    scroll(&h, cx, 5000.);
    assert_eq!(fades(&h, cx), (false, true));
}

#[gpui_kit::test]
async fn in_a_narrow_pill_the_button_of_a_docked_tab_has_no_room_until_it_is_wanted(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let first = active(&h, cx);
    let more = open_tabs(&h, cx, 2);
    let button = |h: &Harness, cx: &mut TestAppContext, tab: TabKey| {
        on(h, cx, tab, ("pill-close", tab)).unwrap().size
    };
    let whole = size(px(24.), px(24.));
    // There is room for it here, so nothing moves when it shows.
    for tab in [first, more[1]] {
        assert_eq!(button(&h, cx, tab), whole);
    }
    open_tabs(&h, cx, 11);
    let last = active(&h, cx);
    let beside = *in_the_bar(&h, cx).iter().rev().nth(1).unwrap();
    assert!(row(&h, cx)[0].w < 110.);
    assert_eq!(
        button(&h, cx, last),
        whole,
        "that of the active one is there"
    );
    assert!(button(&h, cx, beside).width <= px(2.));
    point_at(&h, cx, ("pill", beside));
    assert_eq!(button(&h, cx, beside), whole);
    point_at(&h, cx, "stage");
    assert!(button(&h, cx, beside).width <= px(2.));
    go_to_pill(&h, cx, beside);
    assert_eq!(button(&h, cx, beside), whole);
}

#[gpui_kit::test]
async fn before_a_title_stands_whose_page_it_is(cx: &mut TestAppContext) {
    let written = Written::default();
    let cx = &mut written.program(cx);
    let server = scripted::Server::default();
    let h = open(cx, Rc::new(server.clone()));
    let tab = active(&h, cx);
    let icon = |h: &Harness, cx: &mut TestAppContext| on(h, cx, tab, "pill-place");
    assert_eq!(icon(&h, cx), None, "a blank tab is nobody's");
    for (origin, letter) in [
        ("https://www.shop.test", "S"),
        ("https://wwwide.test", "W"),
        ("http://127.0.0.1:4000", "1"),
    ] {
        let page = scripted::Answer::frames(&doc_bytes("/", "Hats"));
        server.answer_url(&format!("{origin}/"), page);
        written.new_lines();
        h.update(cx, |w, cx| w.open_address(origin, "/", cx));
        h.ready(cx).await;
        assert_eq!(icon(&h, cx).unwrap().size, size(px(16.), px(16.)));
        let lines = written.new_lines();
        assert!(
            lines.iter().any(|line| line == letter),
            "{origin}: {lines:?}"
        );
    }
    cx.quit();
}

/// Each says it by its form too, and not by its colour alone.
#[gpui_kit::test]
async fn the_signs_of_what_goes_on_have_forms_of_their_own(cx: &mut TestAppContext) {
    let written = Written::default();
    let cx = &mut written.program(cx);
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/tall"]).await;
    let other = tabs[0];
    let clipboard = asking(&[Capability::ClipboardRead]);
    fixture::serve_page(&server, "/draft", "/draft", clipboard);
    let asks = beside(&h, cx, "/draft").await;
    // How large the sign is, and whether it is a ring.
    let sign = |h: &Harness, cx: &mut TestAppContext, tab: TabKey| {
        let at = on(h, cx, tab, "pill-dot")?;
        let ring = h.frame(cx, |w, _| !boxes_at(w, at).is_empty());
        Some((f32::from(at.size.width), ring))
    };
    stage(&h, cx, StageMove::DockToBar(asks));
    assert_eq!(sign(&h, cx, asks), Some((8., false)));
    // It loads, comes, and is seen.
    let (answer, body) = scripted::Answer::fed();
    server.answer("/slow", answer);
    go(&h, cx, "/slow");
    cx.run_until_parked();
    stage(&h, cx, StageMove::Solo(asks));
    assert_eq!(sign(&h, cx, other), Some((8., true)));
    body.push(&doc_bytes("/slow", "Slow"));
    body.close();
    h.until(cx, "the load", |w, _| {
        let state = w.tabs().tab(other).unwrap().load_state();
        matches!(state, LoadState::Ready { .. })
    })
    .await;
    assert_eq!(sign(&h, cx, other), Some((5., false)));
    stage(&h, cx, StageMove::Solo(other));
    assert_eq!(sign(&h, cx, other), None);
    // One that fails.
    let (answer, body) = scripted::Answer::fed();
    server.answer("/gone", answer);
    go(&h, cx, "/gone");
    cx.run_until_parked();
    stage(&h, cx, StageMove::Solo(asks));
    written.new_lines();
    body.push(&failing("no"));
    body.close();
    h.until(cx, "the failure", |w, _| {
        let state = w.tabs().tab(other).unwrap().load_state();
        matches!(state, LoadState::Failed { .. })
    })
    .await;
    assert!(sign(&h, cx, other).is_some());
    assert!(written.new_lines().iter().any(|line| line == "!"));
    let says = on_pill(&h, cx, other, "pill-dot");
    assert_eq!(says.as_deref(), Some("Something went wrong"));
    cx.quit();
}

#[gpui_kit::test]
async fn the_square_of_the_pill_that_is_pointed_at_has_the_strongest_frame(
    cx: &mut TestAppContext,
) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft", "/tall"]).await;
    let [one, two] = tabs[..] else { panic!() };
    let frame = |h: &Harness, cx: &mut TestAppContext, tab: TabKey| {
        drawn(h, cx);
        h.frame(cx, |w, _| {
            let at = w.find(("square", tab)).bounds();
            boxes_at(w, at)[0].border_color
        })
    };
    let (beside, active) = (frame(&h, cx, one), frame(&h, cx, two));
    assert!(beside.a < active.a && active.a < 1.);
    point_at(&h, cx, ("pill", one));
    assert_eq!(frame(&h, cx, one).a, 1.);
    assert_eq!(frame(&h, cx, two), active);
    point_at(&h, cx, "stage");
    assert_eq!(frame(&h, cx, one), beside);
    // With the keyboard too.
    go_to_pill(&h, cx, one);
    assert_eq!(frame(&h, cx, one).a, 1.);
}

#[gpui_kit::test]
async fn a_desk_shows_by_its_form_whether_it_is_in_front_in_use_or_empty(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &["/draft"]).await;
    // How wide the dot of a desk is, and whether it is no more than a ring.
    let dot = |h: &Harness, cx: &mut TestAppContext, desk: usize| {
        drawn(h, cx);
        h.frame(cx, |w, _| {
            let button = w.find(("desk", desk)).bounds();
            assert_eq!(button.size, size(px(24.), px(24.)));
            let at = w.within(("desk", desk)).find("desk-dot").bounds();
            assert_eq!(at.size.height, px(6.));
            assert!((at.center().x - button.center().x).abs() < px(1.));
            (f32::from(at.size.width), !boxes_at(w, at).is_empty())
        })
    };
    let dots = |h: &Harness, cx: &mut TestAppContext| [0, 1, 2].map(|desk| dot(h, cx, desk));
    let (front, used, empty) = ((16., false), (6., false), (6., true));
    assert_eq!(dots(&h, cx), [front, empty, empty]);
    stage(&h, cx, StageMove::SwitchDesk(1));
    assert_eq!(dots(&h, cx), [used, front, empty]);
    // One that was looked at and has no more than an empty tab is not in use.
    stage(&h, cx, StageMove::SwitchDesk(2));
    assert_eq!(dots(&h, cx), [used, empty, front]);
    let (desk, pill) = h.frame(cx, |w, _| {
        let desk = w.find(("desk", 2usize)).bounds();
        (desk, w.find("pills").bounds())
    });
    // An address field that has the focus and nothing in it is no use of one either.
    h.press(cx, "secondary-l", 1);
    assert_eq!(dots(&h, cx), [used, empty, front]);
    stage(&h, cx, StageMove::SwitchDesk(1));
    assert_eq!(dots(&h, cx), [used, front, empty]);
    // The first pill begins behind the room for a line around it.
    assert_eq!(pill.left() + px(2.) - desk.right(), px(14.));
}
