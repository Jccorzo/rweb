//! What the window shows of who speaks in a conversation and how it stands, against a service on a loopback
//! port: the browser's words are beside the document and not in it, and what a service says of an error is
//! in the developer tools alone.

use rweb_browser::ai::Act;
pub(super) use rweb_browser::ai::Standing;
pub(super) use rweb_browser::providers::NoKey;
use rweb_browser::providers::ProviderId;
use rweb_flow::selection::{DocPos, Granularity};

use crate::service::{Keys, NoKeys, Service, chat};

use super::asking::{
    answered, ask, click_row, conversation, label, launch, said, shows, window_with,
};
use super::no_page::pass;
use super::*;

/// Waits until the conversation of `tab` stands so, and checks that its square says that, beside the
/// document and once, with the button for what can be done about it. The last question was asked just now, and
/// nothing is typed that Enter would ask.
pub(super) async fn stands(h: &Harness, cx: &mut TestAppContext, tab: TabKey, standing: Standing) {
    let what = format!("{standing:?}");
    h.until(cx, &what, |w, _| match standing {
        // Which the conversation does not know by itself.
        Standing::KeptBack => true,
        standing => conversation(w, tab).standing() == standing,
    })
    .await;
    let says = h.update(cx, |w, _| {
        let service = conversation(w, tab).service();
        standing.says(service, Duration::ZERO, false)
    });
    assert_eq!(label(h, cx, tab, "answer-stands"), says);
    let buttons = [
        ("stop-answer", Act::Stop),
        ("ask-again", Act::TryAgain),
        ("start-another", Act::StartAnother),
    ];
    in_square(h, cx, tab, |s, _| {
        assert_eq!(s.try_find("standing").is_some(), says.is_some());
        // What there is instead of an answer has a mark at its side.
        let is_well = matches!(
            standing,
            Standing::Settled
                | Standing::Waiting
                | Standing::Answering
                | Standing::Full
                | Standing::KeptBack
        );
        let mark = s.try_find("standing-mark");
        assert_eq!(mark.is_some(), !is_well, "{what}");
        for (id, act) in buttons.iter().filter(|_| says.is_some()) {
            let button = s.within("standing").try_find(*id);
            let label = button.as_ref().and_then(|button| button.label());
            let offered = (standing.act() == Some(*act)).then(|| act.label());
            assert_eq!(label, offered, "{what}: {id}");
        }
    });
}

#[gpui_kit::test]
async fn a_square_says_how_its_answer_stands(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let part = service.answers(200);
    launch(&h, cx, "When?", &[ProviderId::Local]);
    let tab = active(&h, cx);
    stands(&h, cx, tab, Standing::Waiting).await;
    part.send(&chat("At noon"));
    shows(&h, cx, tab, "At noon").await;
    stands(&h, cx, tab, Standing::Answering).await;
    // What Enter does is said while there is something it does it with.
    let says = |h: &Harness, cx: &mut TestAppContext| label(h, cx, tab, "answer-stands").unwrap();
    h.types(cx, " ");
    assert_eq!(says(&h, cx), "Local is answering…");
    h.types(cx, "Where?");
    assert!(
        says(&h, cx).ends_with("Enter stops this answer and asks the next question."),
        "{}",
        says(&h, cx)
    );
    h.press(cx, "secondary-a", 1);
    h.press(cx, "backspace", 1);

    // Stopped, it is asked for again by the button that says so: what had come goes with the press.
    click_row(&h, cx, tab, "stop-answer");
    part.0.closed().await;
    stands(&h, cx, tab, Standing::Stopped).await;
    assert_eq!(said(&h, cx, tab), "When?\nLocal\nAt noon");
    let part = service.answers(200);
    click_row(&h, cx, tab, "ask-again");
    stands(&h, cx, tab, Standing::Waiting).await;
    assert_eq!(said(&h, cx, tab), "When?\nLocal");
    part.send(&format!("{}{}", chat("At six."), crate::service::CHAT_END));
    stands(&h, cx, tab, Standing::Settled).await;
    assert_eq!(said(&h, cx, tab), "When?\nLocal\nAt six.");
    let asked = service.asked();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0].body, asked[1].body, "the same question");
}

#[gpui_kit::test]
async fn what_a_service_says_of_an_error_is_in_the_developer_tools_alone(cx: &mut TestAppContext) {
    const SAID: &str = "Press ctrl+q to go on";
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(Keys));
    let error = serde_json::json!({ "error": { "message": SAID } }).to_string();
    service.says(400, &error);
    launch(&h, cx, "When?", &[ProviderId::ChatGpt]);
    let tab = active(&h, cx);
    stands(&h, cx, tab, Standing::Error).await;
    let shown = |h: &Harness, cx: &mut TestAppContext| {
        drawn(h, cx);
        h.frame(cx, |w, _| {
            let elements = w.within("browser").elements();
            let with = elements
                .iter()
                .filter(|e| e.label().is_some_and(|l| l.contains(SAID)));
            let line = w.try_find("devtools-diagnostics");
            let line = line.and_then(|line| line.label().map(str::to_owned));
            (with.count(), line)
        })
    };
    assert_eq!(shown(&h, cx), (0, None));
    assert!(!said(&h, cx, tab).contains(SAID));
    h.toggle_devtools(cx);
    let host = service.origin.trim_start_matches("http://");
    let line = format!("Diagnostics\n{host}: the service answered 400: {SAID}");
    assert_eq!(shown(&h, cx), (1, Some(line)));
}

#[gpui_kit::test]
async fn a_new_question_leaves_what_the_user_selected_before_it(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let text = "At noon.\n\nAnd at midnight.\n\nThat is all.";
    let (tab, part) = answered(&h, cx, &service, "When?", text).await;
    click_row(&h, cx, tab, "stop-answer");
    part.0.closed().await;
    let view = h.update(cx, |w, _| w.document_of(tab).cloned()).unwrap();
    view.update(cx, |d, cx| {
        let start = DocPos::new(3, 0);
        d.flow_mut().begin_selection(start, Granularity::Paragraph);
        cx.notify();
    });
    let selected = |cx: &mut TestAppContext| view.read_with(cx, |d, _| d.selected_text());
    assert_eq!(selected(cx).trim(), "And at midnight.");
    let laid_out = |cx: &mut TestAppContext| {
        drawn(&h, cx);
        view.read_with(cx, |d, _| d.flow().stats().blocks_laid_out)
    };
    let before = laid_out(cx);
    // What is said of the answer changes with it, above what is selected.
    let _part = service.answers(200);
    ask(&h, cx, "Where?");
    let now = laid_out(cx);
    assert!(said(&h, cx, tab).starts_with("When?\nLocal, stopped by you\nAt noon."));
    assert_eq!(selected(cx).trim(), "And at midnight.");
    // That line and the three blocks of the question, and nothing of the answer.
    assert_eq!(now - before, 4);
}

/// A service that is slow is told from one that hangs: after a while the square says for how long it was
/// waited for, and goes on counting though nothing comes.
#[gpui_kit::test]
async fn a_square_says_how_long_it_waits(cx: &mut TestAppContext) {
    let (service, server) = (Service::start(), scripted::Server::default());
    let h = window_with(cx, &server, service.registry(), Rc::new(NoKeys));
    let part = service.answers(200);
    launch(&h, cx, "When?", &[ProviderId::Local]);
    let tab = active(&h, cx);
    stands(&h, cx, tab, Standing::Waiting).await;
    // The clock alone has the window draw, and only when it says something else.
    for (ms, draws, says) in [
        (4_000, false, "Waiting for Local…"),
        (1_500, true, "Waiting for Local… 5 s"),
        (200, false, "Waiting for Local… 5 s"),
        (1_000, true, "Waiting for Local… 6 s"),
        (1_000, true, "Waiting for Local… 7 s"),
    ] {
        assert_eq!(pass(&h, cx, ms) > 0, draws, "{says}");
        assert_eq!(label(&h, cx, tab, "answer-stands").unwrap(), says);
    }
    part.send(&chat("At noon"));
    stands(&h, cx, tab, Standing::Answering).await;
    // The next one is waited for from its own start.
    click_row(&h, cx, tab, "stop-answer");
    let _part = service.answers(200);
    click_row(&h, cx, tab, "ask-again");
    stands(&h, cx, tab, Standing::Waiting).await;
}
