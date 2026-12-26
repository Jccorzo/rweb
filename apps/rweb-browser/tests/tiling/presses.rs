//! What the pointer presses is what the user saw there. A press that follows another at the same place, or
//! that comes as soon as a button does, asks no service and does nothing to what came there.

use gpui_kit::point;
use rweb_browser::desks::MobileStageMode;
use rweb_browser::providers::ProviderId::{Claude, Local};
use rweb_browser::synthesis::ConsensusState;

use crate::service::{Keys, NoKeys, Service, chat};

use super::asking::{
    TIDE, answered, answering, answers, asks, chip, click_row, document, field_with_focus,
    in_a_moment, offered, said, select, selected, shows, state, talk, waits, window_away_with,
    window_with, with_claude, words,
};
use super::talk::{Standing, stands};
use super::*;

/// Presses the button at `at` for the `count`th time in a row, whatever is there then, and lets it go.
fn press_again(h: &Harness, cx: &mut TestAppContext, at: Point<Pixels>, count: usize) {
    for down in [true, false] {
        h.frame(cx, |w, cx| {
            let (button, position) = (MouseButton::Left, at);
            let event = match down {
                true => MouseDownEvent {
                    button,
                    position,
                    click_count: count,
                    ..Default::default()
                }
                .to_platform_input(),
                false => MouseUpEvent {
                    button,
                    position,
                    click_count: count,
                    ..Default::default()
                }
                .to_platform_input(),
            };
            w.dispatch_event(event, cx);
        });
    }
    drawn(h, cx);
}

/// Presses twice in a row, as slow as that can be and still count as one double click.
fn double_click(h: &Harness, cx: &mut TestAppContext, at: Point<Pixels>) {
    press_again(h, cx, at, 1);
    in_a_moment(h, cx);
    press_again(h, cx, at, 2);
}

/// The middle of element `id` of the browser's in the square of `tab`.
fn middle(
    h: &Harness,
    cx: &mut TestAppContext,
    tab: TabKey,
    id: impl Into<ElementId>,
) -> Point<Pixels> {
    let id = id.into();
    drawn(h, cx);
    in_square(h, cx, tab, |s, _| s.find(id).bounds().center())
}

#[gpui_kit::test]
async fn who_opens_the_comparison_has_no_service_asked(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let registry = with_claude(&service.registry_away());
    let h = window_away_with(cx, &server, &service, registry);
    commands::resize(&h, cx, 1400., 900.);
    // The service on this computer is told of the page without the user picking it.
    document(&h, cx, &server, "/bank", &["Balance 4711 EUR"]).await;
    let first = talk(&h, cx, Local);
    asks(&h, cx, &service, first, TIDE, "At noon, and 4711 EUR.").await;
    let second = answers(&h, cx, &service, Claude, TIDE, "At noon.").await;
    let asked = service.asked().len();
    let is_own = |h: &Harness, cx: &mut TestAppContext| {
        let is_open = matches!(state(h, cx), ConsensusState::Open { .. });
        is_open && service.asked().len() == asked
    };
    // Where the button that opens it was is not the one that asks a service, in a narrow window too, and
    // the second press of a double click is for the first.
    for (width, mode) in [(1400., None), (400., Some(MobileStageMode::TwoUpSplit))] {
        commands::resize(&h, cx, width, 900.);
        if let Some(mode) = mode {
            stage(&h, cx, StageMove::SetMobileMode(mode));
        }
        let strip = h.frame(cx, |w, _| w.within("comparison").find("compare").bounds());
        double_click(&h, cx, strip.center());
        assert!(is_own(&h, cx), "{width}");
        let ask = h.frame(cx, |w, _| w.find("ask-to-compare").bounds());
        assert!(!ask.intersects(&strip), "{width}: {ask:?} {strip:?}");
        h.press(cx, "escape", 1);
    }
    commands::resize(&h, cx, 1400., 900.);
    let button = middle(&h, cx, second, "compare-open");
    double_click(&h, cx, button);
    assert!(is_own(&h, cx));

    // Wherever that button is: what the service gets has to have been there to read.
    let part = service.answers(200);
    h.press(cx, "escape", 1);
    click_row(&h, cx, second, "compare-open");
    let at = h.frame(cx, |w, _| {
        let ask = w.find("ask-to-compare").bounds();
        point(ask.right() - px(8.), ask.center().y)
    });
    press_again(&h, cx, at, 1);
    assert!(is_own(&h, cx), "it says so only since the last frame");
    in_a_moment(&h, cx);
    press_again(&h, cx, at, 1);
    assert!(matches!(state(&h, cx), ConsensusState::Loading { .. }));
    // The button that stops it is there now. What it asked for goes on.
    press_again(&h, cx, at, 2);
    assert!(matches!(state(&h, cx), ConsensusState::Loading { .. }));
    part.send("");
    h.until(cx, "the request", |_, _| service.asked().len() > asked)
        .await;
    // And who stops that asks for no other.
    let stop = h.frame(cx, |w, _| w.find("stop-comparing").bounds().center());
    double_click(&h, cx, stop);
    assert!(matches!(state(&h, cx), ConsensusState::Open { .. }));
    assert_eq!(service.asked().len(), asked + 1);
    // Nor does the second of two presses ask one where the first closed what lay over the button.
    let ask = h.frame(cx, |w, _| w.find("ask-to-compare").bounds().center());
    h.press(cx, "shift-f10", 1);
    assert!(menus::is_open(&h, cx));
    double_click(&h, cx, ask);
    assert!(!menus::is_open(&h, cx));
    assert!(matches!(state(&h, cx), ConsensusState::Open { .. }));
    assert_eq!(service.asked().len(), asked + 1);
    // Where the button is that closes it a square is again.
    stage(&h, cx, StageMove::Focus(first));
    let close = h.frame(cx, |w, _| w.find("comparison-close").bounds().center());
    double_click(&h, cx, close);
    assert!(matches!(state(&h, cx), ConsensusState::Ready { .. }));
    assert_eq!(active(&h, cx), first);
}

#[gpui_kit::test]
async fn who_stops_an_answer_does_not_ask_again(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    for button in ["stop-answer", "stop"] {
        let asked = service.asked().len();
        let (tab, part) = answered(&h, cx, &service, "When?", "At noon it says").await;
        let at = middle(&h, cx, tab, button);
        double_click(&h, cx, at);
        assert!(!answering(&h, cx, tab), "{button}");
        stands(&h, cx, tab, Standing::Stopped).await;
        assert!(said(&h, cx, tab).ends_with("At noon it says"));
        part.0.closed().await;

        // One that ends by itself just before the press: the button is another by then.
        let part = service.answers(200);
        let again = ["ask-again", "reload"][usize::from(button == "stop")];
        let at_again = middle(&h, cx, tab, again);
        in_a_moment(&h, cx);
        press_again(&h, cx, at_again, 1);
        assert!(answering(&h, cx, tab), "that one is meant");
        // Nor is the answer stopped that was just asked for.
        press_again(&h, cx, at_again, 2);
        assert!(answering(&h, cx, tab));
        part.send(&chat("At six"));
        shows(&h, cx, tab, "At six").await;
        drop(part);
        stands(&h, cx, tab, Standing::Cut).await;
        press_again(&h, cx, at, 1);
        stands(&h, cx, tab, Standing::Cut).await;
        // Nor by the second press of who wanted to stop it: that one is no more for this button.
        press_again(&h, cx, at, 1);
        in_a_moment(&h, cx);
        press_again(&h, cx, at, 2);
        stands(&h, cx, tab, Standing::Cut).await;
        // Nor by the second of two where the first one closed what lay over it.
        in_a_moment(&h, cx);
        let at_again = middle(&h, cx, tab, again);
        h.press(cx, "secondary-t", 1);
        assert!(h.update(cx, |w, _| w.composer_open()));
        double_click(&h, cx, at_again);
        assert!(!h.update(cx, |w, _| w.composer_open()));
        stands(&h, cx, tab, Standing::Cut).await;
        assert!(said(&h, cx, tab).ends_with("At six"));
        assert_eq!(service.asked().len(), asked + 2);
        stage(&h, cx, StageMove::Close(tab));
    }
}

#[gpui_kit::test]
async fn what_opens_under_the_pointer_hears_no_press_that_follows(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    commands::resize(&h, cx, 1200., 800.);
    // The composer lies over the button that opens it, and a press beside its box closes it.
    let page = document(
        &h,
        cx,
        &server,
        "/hats",
        &["Above.", "A felt hat keeps rain out."],
    )
    .await;
    let plus = h.frame(cx, |w, _| w.within("bar").find("new-tab").bounds().center());
    double_click(&h, cx, plus);
    assert!(h.update(cx, |w, _| w.composer_open()));
    leave_composer(&h, cx);

    // The buttons at a selected text go with the press, and the text is there again.
    select(&h, cx, page, "keeps rain");
    assert!(!offered(&h, cx, page).is_empty());
    let ask = middle(&h, cx, page, "offer-ask");
    double_click(&h, cx, ask);
    let conversation = active(&h, cx);
    assert_ne!(conversation, page);
    h.types(cx, "Why?");
    let field = field_with_focus(&h, cx);
    assert_eq!(in_field(&h, cx, &field).0, "Why?");

    // So it is where a conversation is beside the page already, and with the search for it.
    select(&h, cx, page, "keeps rain");
    let ask = middle(&h, cx, page, "offer-ask");
    double_click(&h, cx, ask);
    assert_eq!(active(&h, cx), conversation);
    select(&h, cx, page, "keeps rain");
    let search = middle(&h, cx, page, "offer-search");
    double_click(&h, cx, search);
    let results = active(&h, cx);
    assert!(![page, conversation].contains(&results));
    stage(&h, cx, StageMove::Close(results));

    // Once the chip of the passage is gone that of the page is where it was.
    let along = chip(&h, cx, conversation, page);
    let of = |h: &Harness, cx: &mut TestAppContext, id: ElementId| {
        in_square(h, cx, conversation, |s, _| s.find(id).bounds())
    };
    let passage = of(&h, cx, "chip-passage".into());
    click_row(&h, cx, conversation, "chip-passage");
    let there = of(&h, cx, ("chip", page).into()).intersect(&passage);
    assert!(there.size.height > px(1.) && there.size.width > px(1.));
    select(&h, cx, page, "keeps rain");
    click_row(&h, cx, page, "offer-ask");
    assert!(waits(&h, cx, conversation).is_some());
    double_click(&h, cx, there.center());
    assert_eq!(waits(&h, cx, conversation), None);
    assert_eq!(chip(&h, cx, conversation, page), along);

    // In a text two presses still select a word, and three a paragraph.
    let word = words(&h, cx, page, "keeps").center();
    double_click(&h, cx, word);
    assert_eq!(selected(&h, cx, page), "keeps");
    assert_eq!(service.asked().len(), 0);
}
