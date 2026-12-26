//! What puts squares away and what brings them back: the stage is as it was then, and so is all that the
//! user left in the pages.

use rweb_browser::bsp::StageLayout;
use rweb_browser::desks::{DockEdge, RAIL_PX, WIDE_PX};

use super::bar::{click_on, label, label_on, push, resize};
use super::focus::{down, read_on};
use super::*;

/// What the user has on the stage: three squares of different sizes, the first scrolled, the second active
/// with its caret in what was typed there, and a fourth tab in the bar.
struct Left {
    tabs: Vec<TabKey>,
    field: Entity<InputState>,
    layout: StageLayout,
}

impl Left {
    async fn on(h: &Harness, cx: &mut TestAppContext, tabs: Vec<TabKey>) -> Self {
        let sizes = [(vec![], 0.6), (vec![true], 0.3)];
        for (path, ratio) in sizes {
            stage(h, cx, StageMove::Resize { path, ratio });
        }
        stage(h, cx, StageMove::DockToBar(tabs[3]));
        read_on(h, cx, tabs[0], 900.);
        click(h, cx, tabs[1], "draft");
        h.press(cx, "home", 1);
        h.press(cx, "right", 2);
        h.types(cx, "x");
        let left = Self {
            field: field_with_focus(h, cx),
            layout: layout(h, cx),
            tabs,
        };
        left.is_there(h, cx, "from the start");
        left
    }

    /// The stage is as it was, and the pages are.
    fn is_there(&self, h: &Harness, cx: &mut TestAppContext, after: &str) {
        rest(h, cx);
        assert_eq!(layout(h, cx), self.layout, "{after}");
        assert_eq!(active(h, cx), self.tabs[1], "{after}");
        assert_eq!(down(h, cx, self.tabs[0]), 900, "{after}");
        assert_eq!(field_with_focus(h, cx), self.field, "{after}");
        let typed = ("fixrst".to_owned(), None, 3..3);
        assert_eq!(in_field(h, cx, &self.field), typed, "{after}");
    }
}

/// Where the squares and the gutters are.
fn layout(h: &Harness, cx: &mut TestAppContext) -> StageLayout {
    drawn(h, cx);
    h.update(cx, |w, _| w.stage_layout().clone())
}

fn on_stage(h: &Harness, cx: &mut TestAppContext) -> Vec<TabKey> {
    h.update(cx, |w, _| w.tabs().desks().current().squares())
}

const PAGES: [&str; 4] = ["/tall", "/draft", "/counter", "/layers"];

/// Puts squares away and brings them back.
type There = fn(&Harness, &mut TestAppContext, &Left);

#[gpui_kit::test]
async fn whatever_puts_squares_away_the_stage_is_as_it_was_after_it(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &PAGES).await;
    let left = Left::on(&h, cx, tabs).await;
    let ways: [(&str, There); 8] = [
        ("a new tab, closed again", |h, cx, left| {
            h.new_tab(cx);
            assert_eq!(on_stage(h, cx).len(), 1);
            assert!(!left.tabs.contains(&active(h, cx)));
            h.types(cx, "app.test/coun");
            h.press(cx, "secondary-w", 1);
        }),
        ("the same with the pointer", |h, cx, _| {
            h.new_tab(cx);
            let new = active(h, cx);
            assert_eq!(on_stage(h, cx), [new]);
            click_on(h, cx, ("pill-close", new));
        }),
        ("another tab meanwhile", |h, cx, left| {
            h.new_tab(cx);
            let new = active(h, cx);
            click_on(h, cx, ("pill", left.tabs[3]));
            assert_eq!(on_stage(h, cx), [left.tabs[3]]);
            click_on(h, cx, "spread");
            stage(h, cx, StageMove::Close(new));
        }),
        ("one square alone, and back", |h, cx, left| {
            h.press(cx, "secondary-alt-enter", 1);
            assert_eq!(on_stage(h, cx), [left.tabs[1]]);
            h.press(cx, "secondary-alt-enter", 1);
        }),
        ("a square put away and back", |h, cx, left| {
            h.press(cx, "secondary-d", 1);
            assert_eq!(on_stage(h, cx), [left.tabs[0], left.tabs[2]]);
            h.press(cx, "secondary-shift-d", 1);
        }),
        ("two of them, and the last one stays", |h, cx, left| {
            stage(h, cx, StageMove::DockToBar(left.tabs[2]));
            h.press(cx, "secondary-d", 1);
            assert_eq!(on_stage(h, cx), [left.tabs[0]]);
            // The key brings the one back that it put away, and then puts one away again.
            h.press(cx, "secondary-d", 1);
            assert_eq!(on_stage(h, cx), left.tabs[..2]);
            h.press(cx, "secondary-shift-d", 1);
            assert_eq!(on_stage(h, cx), left.tabs[..3]);
            stage(h, cx, StageMove::Focus(left.tabs[1]));
        }),
        ("another in its place, by a click", |h, cx, left| {
            let was = left.layout.rects[&left.tabs[1]];
            click_on(h, cx, ("pill", left.tabs[3]));
            assert_eq!(active(h, cx), left.tabs[3]);
            let now = layout(h, cx);
            assert_eq!(
                now.rects[&left.tabs[3]], was,
                "it has the place of the active one"
            );
            assert_eq!(now.gutters, left.layout.gutters);
            click_on(h, cx, ("pill", left.tabs[1]));
        }),
        ("another desk", |h, cx, _| {
            h.new_tab(cx);
            h.press(cx, "secondary-2", 1);
            h.press(cx, "secondary-1", 1);
            h.press(cx, "secondary-w", 1);
        }),
    ];
    for (what, there) in ways {
        there(&h, cx, &left);
        left.is_there(&h, cx, what);
    }
}

#[gpui_kit::test]
async fn the_buttons_say_what_the_stage_goes_back_to(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &PAGES).await;
    let all = |h: &Harness, cx: &mut TestAppContext| label_on(h, cx, "spread");
    let its = |h: &Harness, cx: &mut TestAppContext| {
        let tab = active(h, cx);
        label(h, cx, tab, "solo")
    };
    resize(&h, cx, 1600., 700.);
    stage(&h, cx, StageMove::Focus(tabs[0]));
    assert_eq!(label(&h, cx, tabs[0], "dock"), "Put Square in Bar");
    assert_eq!((all(&h, cx), its(&h, cx)), {
        let one = "Show Only This Square".to_owned();
        (one.clone(), one)
    });
    // One is in the bar: it can come too.
    stage(&h, cx, StageMove::DockToBar(tabs[3]));
    assert_eq!(all(&h, cx), "Show Tabs Side by Side");
    let as_it_was = layout(&h, cx);
    for way in ["the button", "a double click"] {
        push(&h, cx, tabs[0], "solo");
        assert_eq!(all(&h, cx), "Back to your 3 squares");
        // Its header has no button for that: the one square there is has the bar's.
        assert!(super::bar::at(&h, cx, tabs[0], "solo").is_none());
        match way {
            "the button" => click_on(&h, cx, "spread"),
            _ => {
                let handle = super::bar::at(&h, cx, tabs[0], "handle").unwrap();
                super::bar::double_click_at(&h, cx, handle.center());
                rest(&h, cx);
            }
        }
        assert_eq!(layout(&h, cx), as_it_was, "{way}");
    }
    // As many as there are by now.
    stage(&h, cx, StageMove::Solo(tabs[0]));
    stage(&h, cx, StageMove::Close(tabs[1]));
    assert_eq!(all(&h, cx), "Back to your 2 squares");
    stage(&h, cx, StageMove::Close(tabs[2]));
    assert_eq!(all(&h, cx), "Show Tabs Side by Side");
}

/// A page alone in the window stays there: the key of the bar does nothing with it, and the button on its
/// header does what it says.
#[gpui_kit::test]
async fn the_only_page_is_put_away_by_the_pointer_alone(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, tabs) = squares(cx, &server, &["/draft"]).await;
    click(&h, cx, tabs[0], "draft");
    for keys in ["secondary-d", "secondary-shift-d"] {
        h.press(cx, keys, 1);
        assert_eq!(on_stage(&h, cx), tabs, "{keys}");
    }
    assert!(focused(&h, cx, tabs[0], "draft"));
    for keys in ["secondary-d", "secondary-shift-d"] {
        let handle = super::bar::at(&h, cx, tabs[0], "handle").unwrap().center();
        let bar = super::pointer::bar(&h, cx);
        super::pointer::drag(&h, cx, handle, bar);
        rest(&h, cx);
        assert!(on_stage(&h, cx).is_empty());
        h.press(cx, keys, 1);
        rest(&h, cx);
        assert_eq!(on_stage(&h, cx), tabs, "{keys}");
        assert!(focused(&h, cx, tabs[0], "draft"));
    }
}

#[gpui_kit::test]
async fn a_wide_window_has_three_columns(cx: &mut TestAppContext) {
    let server = scripted::Server::default();
    let (h, _) = squares(cx, &server, &PAGES[..2]).await;
    let are_wide = |h: &Harness, cx: &mut TestAppContext, wide: f32| {
        for rect in layout(h, cx).rects.values() {
            assert!((rect.w - wide).abs() <= 5., "{rect:?}, not {wide}");
        }
    };
    // Beside a rail the stage is less wide than the window.
    for (edge, rail) in [(DockEdge::Top, 0.), (DockEdge::Right, RAIL_PX)] {
        stage(&h, cx, StageMove::SetDockEdge(edge));
        for (less, wide) in [(0., 700.), (1., 1055.)] {
            resize(&h, cx, WIDE_PX + rail - less, 900.);
            stage(&h, cx, StageMove::ResetBalancedGrid);
            stage(&h, cx, StageMove::Open { beside: None });
            are_wide(&h, cx, wide);
            if less == 0. {
                // They are so too when they are made equal again.
                let path = Vec::new();
                stage(&h, cx, StageMove::Resize { path, ratio: 0.4 });
                stage(&h, cx, StageMove::ResetBalancedGrid);
                are_wide(&h, cx, wide);
            }
            h.press(cx, "secondary-w", 1);
            assert_eq!(on_stage(&h, cx).len(), 2);
        }
    }
}
